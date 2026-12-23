use std::{
    collections::{BTreeMap, HashSet},
    str::FromStr,
};

use bencher_valid::{Expression, MetricName, ParameterKey, ResourceName, VariableName};
#[cfg(feature = "schema")]
use schemars::JsonSchema;
use serde::{Deserialize, Deserializer, Serialize, de};

use crate::{MeasureUuid, project::perf::MAX_DIMENSION_ENTRIES};

/// A calculation on a plot, as input.
///
/// An unknown field is refused, so a formula from a newer client never draws as something else.
#[typeshare::typeshare]
#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct JsonNewFormula {
    /// The name of the formula.
    /// If not set, the formula is titled by its expression, or by its measure when it is only that measure.
    /// Maximum length is 64 characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<ResourceName>,
    /// The expression of the formula over its variables, such as `1e9 * input_bytes / latency`.
    /// It holds numbers, variables, `+`, `-`, `*`, `/`, and parentheses.
    /// Maximum length is 256 characters.
    pub expression: Expression,
    /// What each variable of the expression reads.
    /// A variable left out reads the measure with that slug, or else the parameter with that key,
    /// where any character that a variable cannot hold is written as `_`.
    /// An entry that the expression does not use is dropped.
    /// At most 8 entries may be specified.
    #[serde(default, skip_serializing_if = "FormulaVariablesInput::is_empty")]
    pub variables: FormulaVariablesInput,
    /// The units of the values that the formula calculates.
    /// Required, except when the formula is only a measure, which has units of its own.
    /// Maximum length is 64 characters.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub units: Option<ResourceName>,
}

impl FromStr for JsonNewFormula {
    type Err = serde_json::Error;

    fn from_str(formula: &str) -> Result<Self, Self::Err> {
        serde_json::from_str(formula)
    }
}

/// A calculation on a plot, with every variable bound.
// Only `JsonNewFormula` validates, never a read: a stored formula that the grammar or a limit
// refuses must not fail the list of plots it is in.
#[typeshare::typeshare]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
pub struct JsonFormula {
    /// The name of the formula.
    /// Absent when it has none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<ResourceName>,
    /// The expression of the formula over its variables.
    pub expression: String,
    /// What each variable of the expression reads.
    #[typeshare(typescript(
        type = "Record<string, { measure: Uuid; metric?: string } | { parameter: string }>"
    ))]
    pub variables: BTreeMap<String, FormulaBinding>,
    /// The units of the values that the formula calculates.
    /// Absent when the formula is only a measure, which has units of its own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub units: Option<ResourceName>,
}

impl JsonFormula {
    /// The formula that is only `measure`, or only its metric named `metric`.
    pub fn of_measure(measure: MeasureUuid, metric: Option<MetricName>) -> Self {
        Self {
            name: None,
            expression: "m".to_owned(),
            variables: BTreeMap::from([(
                "m".to_owned(),
                FormulaBinding::Measure { measure, metric },
            )]),
            units: None,
        }
    }

    /// The formulas of a plot: each of `measures` as a formula, then `formulas`, whose variables
    /// are all bound by now.
    ///
    /// The same calculation twice is 1 formula, the first, whatever the name and units of the
    /// second. The limits count what is left.
    pub fn plot(
        measures: &[MeasureUuid],
        formulas: Vec<JsonNewFormula>,
    ) -> Result<Vec<Self>, PlotFormulasError> {
        let measures = Self::distinct_measures(measures)?
            .into_iter()
            .map(|measure| Ok(Self::of_measure(measure, None)));
        let formulas = formulas.into_iter().zip(1..).map(|(formula, place)| {
            Self::try_from(formula).map_err(|error| PlotFormulasError::Formula(place, error))
        });
        Self::distinct(measures.chain(formulas))
    }

    /// Each of `measures` once, in order, unless they are more than a plot may have.
    pub fn distinct_measures(
        measures: &[MeasureUuid],
    ) -> Result<Vec<MeasureUuid>, PlotFormulasError> {
        distinct(measures.iter().copied().map(Ok), |measure| Some(*measure))
    }

    /// The formulas of a plot of `formulas` with `measures` in place of its plain measures: each of
    /// `measures`, then every other formula. A measure that another formula draws is that formula.
    pub fn with_measures(
        formulas: &[Self],
        measures: &[MeasureUuid],
    ) -> Result<Vec<Self>, PlotFormulasError> {
        let others = formulas
            .iter()
            .filter(|formula| formula.plain_measure().is_none())
            .collect::<Vec<_>>();
        let drawn = others
            .iter()
            .filter_map(|formula| formula.whole_measure())
            .collect::<HashSet<_>>();
        let measures = measures
            .iter()
            .filter(|measure| !drawn.contains(measure))
            .map(|measure| Self::of_measure(*measure, None));
        Self::distinct(measures.chain(others.into_iter().cloned()).map(Ok))
    }

    /// Each calculation once, within the limits of a plot.
    fn distinct<I>(formulas: I) -> Result<Vec<Self>, PlotFormulasError>
    where
        I: IntoIterator<Item = Result<Self, PlotFormulasError>>,
    {
        let plot = distinct(formulas, Self::calculation)?;
        if plot.is_empty() {
            return Err(PlotFormulasError::Empty);
        }
        let measures = plot.iter().flat_map(Self::measures).collect::<HashSet<_>>();
        if measures.len() > MAX_DIMENSION_ENTRIES {
            return Err(PlotFormulasError::Measures);
        }
        Ok(plot)
    }

    /// The measures that the formula reads, one for each variable that reads one.
    pub fn measures(&self) -> impl Iterator<Item = MeasureUuid> {
        self.variables.values().filter_map(|binding| {
            if let FormulaBinding::Measure { measure, .. } = binding {
                Some(*measure)
            } else {
                None
            }
        })
    }

    /// The measure that the formula is, whatever its metric and its name.
    pub fn only_measure(&self) -> Option<MeasureUuid> {
        if let FormulaBinding::Measure { measure, .. } = self.identity()? {
            Some(*measure)
        } else {
            None
        }
    }

    /// The measure that the formula is, when it has no metric and no name of its own.
    pub fn plain_measure(&self) -> Option<MeasureUuid> {
        self.whole_measure().filter(|_| self.name.is_none())
    }

    /// The measure that the formula is, with every metric and whatever its name.
    fn whole_measure(&self) -> Option<MeasureUuid> {
        if let FormulaBinding::Measure {
            measure,
            metric: None,
        } = self.identity()?
        {
            Some(*measure)
        } else {
            None
        }
    }

    /// What the formula draws, unless this grammar cannot read it.
    fn calculation(&self) -> Option<Calculation> {
        let expression = self.parsed()?;
        let only = expression
            .identity()
            .and_then(|variable| self.variables.get(variable.as_ref()))
            .cloned();
        Some(match only {
            Some(binding) => Calculation::Only(binding),
            None => Calculation::Of(expression, self.variables.clone()),
        })
    }

    /// What the formula reads, when that is all of it.
    fn identity(&self) -> Option<&FormulaBinding> {
        self.variables.get(self.parsed()?.identity()?.as_ref())
    }

    fn parsed(&self) -> Option<Expression> {
        self.expression.parse().ok()
    }
}

/// What a formula draws, which its name and units do not decide.
#[derive(PartialEq)]
enum Calculation {
    /// What its 1 variable reads.
    Only(FormulaBinding),
    Of(Expression, BTreeMap<String, FormulaBinding>),
}

/// The first item of each key, and every item with no key, unless they are more than a plot may have.
///
/// Each key is made once and compared only with those that are kept: a request may repeat an item
/// as often as its body has room for.
fn distinct<T, K, I, F>(items: I, key: F) -> Result<Vec<T>, PlotFormulasError>
where
    K: PartialEq,
    I: IntoIterator<Item = Result<T, PlotFormulasError>>,
    F: Fn(&T) -> Option<K>,
{
    let mut kept = Vec::new();
    for item in items {
        let item = item?;
        let key = key(&item);
        if key.is_some() && kept.iter().any(|(other, _)| *other == key) {
            continue;
        }
        if kept.len() == MAX_DIMENSION_ENTRIES {
            return Err(PlotFormulasError::Formulas);
        }
        kept.push((key, item));
    }
    Ok(kept.into_iter().map(|(_, item)| item).collect())
}

/// Why the formulas of a plot are not ones to draw.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum PlotFormulasError {
    /// The formula at a place in the list, counting from 1.
    #[error("Formula {0}: {1}")]
    Formula(usize, FormulaError),
    #[error("A plot must have at least one measure or formula")]
    Empty,
    #[error("A plot may have at most {MAX_DIMENSION_ENTRIES} measures and formulas")]
    Formulas,
    #[error("The formulas of a plot may read at most {MAX_DIMENSION_ENTRIES} measures")]
    Measures,
    #[error("A formula that is only a measure has the units of that measure, `{0}`")]
    Units(ResourceName),
}

/// Why a formula that parses is not one to draw, in a few words.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FormulaError {
    #[error("{0} is not bound")]
    Unbound(VariableName),
    #[error("no measure")]
    NoMeasure,
    #[error("no units")]
    NoUnits,
}

/// Every variable of the expression must be bound by now, and no other binding is kept.
impl TryFrom<JsonNewFormula> for JsonFormula {
    type Error = FormulaError;

    fn try_from(formula: JsonNewFormula) -> Result<Self, Self::Error> {
        let JsonNewFormula {
            name,
            expression,
            mut variables,
            units,
        } = formula;
        let variables = expression
            .variables()
            .iter()
            .map(|variable| {
                variables
                    .0
                    .remove(variable)
                    .map(|binding| (variable.clone().into(), binding.into()))
                    .ok_or_else(|| FormulaError::Unbound(variable.clone()))
            })
            .collect::<Result<BTreeMap<_, _>, _>>()?;
        if !variables
            .values()
            .any(|binding| matches!(binding, FormulaBinding::Measure { .. }))
        {
            return Err(FormulaError::NoMeasure);
        }
        if units.is_none() && expression.identity().is_none() {
            return Err(FormulaError::NoUnits);
        }
        Ok(Self {
            name,
            expression: expression.into(),
            variables,
            units,
        })
    }
}

/// What a variable of a formula reads.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "schema", derive(JsonSchema))]
#[serde(untagged)]
pub enum FormulaBinding {
    /// A metric of a measure, in the same report, iteration, branch, testbed, and variant.
    Measure {
        /// The UUID of the measure.
        measure: MeasureUuid,
        /// The name of the metric.
        /// If not set, the formula draws a line for each metric name,
        /// and every variable without one reads that same name.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        metric: Option<MetricName>,
    },
    /// The value of a parameter of the variant.
    Parameter {
        /// The key of the parameter.
        parameter: ParameterKey,
    },
}

/// What a variable of a formula reads, as input, which refuses an unknown field and both kinds at once.
#[derive(Debug, Clone, Serialize)]
pub struct FormulaBindingInput(FormulaBinding);

impl From<FormulaBinding> for FormulaBindingInput {
    fn from(binding: FormulaBinding) -> Self {
        Self(binding)
    }
}

impl From<FormulaBindingInput> for FormulaBinding {
    fn from(input: FormulaBindingInput) -> Self {
        input.0
    }
}

impl<'de> Deserialize<'de> for FormulaBindingInput {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        #[derive(Deserialize)]
        #[serde(deny_unknown_fields)]
        struct Fields {
            measure: Option<MeasureUuid>,
            metric: Option<MetricName>,
            parameter: Option<ParameterKey>,
        }

        let Fields {
            measure,
            metric,
            parameter,
        } = Fields::deserialize(deserializer)?;
        match (measure, metric, parameter) {
            (Some(measure), metric, None) => Ok(Self(FormulaBinding::Measure { measure, metric })),
            (None, None, Some(parameter)) => Ok(Self(FormulaBinding::Parameter { parameter })),
            (Some(_), _, Some(_)) => Err(de::Error::custom(
                "a variable is bound to a `measure` or to a `parameter`, not to both",
            )),
            (None, Some(_), _) => Err(de::Error::custom("a `metric` needs its `measure`")),
            (None, None, None) => Err(de::Error::custom(
                "a variable is bound to a `measure` or to a `parameter`, and this one to neither",
            )),
        }
    }
}

/// What each variable of a formula reads, as input, which refuses more than
/// [`Expression::MAX_VARIABLES`] entries.
#[derive(Debug, Clone, Default, Serialize)]
pub struct FormulaVariablesInput(pub BTreeMap<VariableName, FormulaBindingInput>);

impl FormulaVariablesInput {
    fn is_empty(&self) -> bool {
        self.0.is_empty()
    }
}

impl<'de> Deserialize<'de> for FormulaVariablesInput {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        // The cap bounds what was written, before the unused entries are dropped.
        let variables = BTreeMap::deserialize(deserializer)?;
        if variables.len() > Expression::MAX_VARIABLES {
            return Err(de::Error::custom(format!(
                "A formula may bind at most {} variables, found {}",
                Expression::MAX_VARIABLES,
                variables.len()
            )));
        }
        Ok(Self(variables))
    }
}

#[cfg(feature = "schema")]
mod schema {
    use bencher_valid::Expression;
    use schemars::{
        JsonSchema,
        r#gen::SchemaGenerator,
        schema::{InstanceType, ObjectValidation, Schema, SchemaObject},
    };

    use super::{FormulaBinding, FormulaBindingInput, FormulaVariablesInput};

    impl JsonSchema for FormulaVariablesInput {
        fn schema_name() -> String {
            "FormulaVariablesInput".to_owned()
        }

        fn json_schema(generator: &mut SchemaGenerator) -> Schema {
            SchemaObject {
                instance_type: Some(InstanceType::Object.into()),
                object: Some(Box::new(ObjectValidation {
                    max_properties: u32::try_from(Expression::MAX_VARIABLES).ok(),
                    additional_properties: Some(Box::new(
                        generator.subschema_for::<FormulaBindingInput>(),
                    )),
                    ..Default::default()
                })),
                ..Default::default()
            }
            .into()
        }
    }

    /// The schema of [`FormulaBinding`], with no other field in either kind.
    impl JsonSchema for FormulaBindingInput {
        fn schema_name() -> String {
            "FormulaBindingInput".to_owned()
        }

        fn json_schema(generator: &mut SchemaGenerator) -> Schema {
            let mut schema = FormulaBinding::json_schema(generator).into_object();
            for kind in schema.subschemas().any_of.iter_mut().flatten() {
                if let Schema::Object(kind) = kind {
                    kind.object().additional_properties = Some(Box::new(Schema::Bool(false)));
                }
            }
            schema.into()
        }
    }
}
#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use serde_json::{Value, json};

    use super::{FormulaBinding, JsonFormula, JsonNewFormula, PlotFormulasError};
    use crate::MeasureUuid;

    const LATENCY: &str = "11111111-1111-1111-1111-111111111111";

    fn read(formula: Value) -> Result<JsonNewFormula, serde_json::Error> {
        serde_json::from_value(formula)
    }

    /// `t` bound to `binding`, whatever it is.
    fn bound(binding: &Value) -> Result<JsonNewFormula, serde_json::Error> {
        read(json!({ "expression": "t", "variables": { "t": binding } }))
    }

    #[test]
    fn a_binding_is_a_measure_or_a_parameter() {
        for binding in [
            json!({ "measure": LATENCY }),
            json!({ "measure": LATENCY, "metric": "p99" }),
            json!({ "parameter": "Input Bytes" }),
        ] {
            let formula = bound(&binding).unwrap();
            assert_eq!(
                serde_json::to_value(formula).unwrap(),
                json!({ "expression": "t", "variables": { "t": binding } })
            );
        }
    }

    #[test]
    fn a_binding_that_is_not_says_why() {
        for (binding, error) in [
            (
                json!({ "measure": LATENCY, "parameter": "n" }),
                "a variable is bound to a `measure` or to a `parameter`, not to both",
            ),
            (
                json!({ "measure": LATENCY, "metric": "p99", "parameter": "n" }),
                "a variable is bound to a `measure` or to a `parameter`, not to both",
            ),
            (
                json!({}),
                "a variable is bound to a `measure` or to a `parameter`, and this one to neither",
            ),
            (json!({ "metric": "p99" }), "a `metric` needs its `measure`"),
            (
                json!({ "metric": "p99", "parameter": "n" }),
                "a `metric` needs its `measure`",
            ),
            (
                json!({ "measure": LATENCY, "parameters": { "threads": 1 } }),
                "unknown field `parameters`, expected one of `measure`, `metric`, `parameter`",
            ),
        ] {
            assert_eq!(bound(&binding).unwrap_err().to_string(), error, "{binding}");
        }
        for binding in [
            json!({ "measure": "latency" }),
            json!({ "measure": LATENCY, "metric": "" }),
            json!({ "parameter": 1 }),
            json!(LATENCY),
        ] {
            bound(&binding).unwrap_err();
        }
    }

    #[test]
    fn a_formula_that_is_not_one_is_refused() {
        for formula in [
            json!({ "variables": {} }),
            json!({ "expression": "log(t)" }),
            json!({ "expression": "t", "unit": "seconds (s)" }),
            json!({ "expression": "t", "name": "n".repeat(65) }),
            json!({ "expression": "t", "units": "u".repeat(65) }),
            json!({ "expression": "t", "variables": { "T": { "parameter": "t" } } }),
        ] {
            read(formula.clone()).expect_err(&formula.to_string());
        }
        assert_eq!(
            read(json!({ "expression": "1 / (t" }))
                .unwrap_err()
                .to_string(),
            "Failed to validate expression: unexpected end"
        );
    }

    #[test]
    fn at_most_8_variables_are_bound_used_or_not() {
        let formula = |count: usize| {
            let variables = (0..count)
                .map(|index| (format!("v{index}"), json!({ "measure": LATENCY })))
                .collect::<serde_json::Map<_, _>>();
            read(json!({ "expression": "v0", "variables": variables }))
        };
        formula(8).unwrap();
        assert_eq!(
            formula(9).unwrap_err().to_string(),
            "A formula may bind at most 8 variables, found 9"
        );
    }

    #[test]
    fn a_bound_formula_keeps_only_what_it_uses() {
        let formula = read(json!({
            "name": "Throughput",
            "expression": "1e9 * input_bytes / latency",
            "variables": {
                "input_bytes": { "parameter": "input_bytes" },
                "latency": { "measure": LATENCY },
                "size": { "measure": "22222222-2222-2222-2222-222222222222" },
            },
            "units": "bytes / second (B/s)",
        }))
        .unwrap();
        let formula = JsonFormula::try_from(formula).unwrap();
        assert_eq!(
            serde_json::to_value(formula).unwrap(),
            json!({
                "name": "Throughput",
                "expression": "1e9 * input_bytes / latency",
                "variables": {
                    "input_bytes": { "parameter": "input_bytes" },
                    "latency": { "measure": LATENCY },
                },
                "units": "bytes / second (B/s)",
            })
        );
    }

    #[test]
    fn a_formula_needs_its_bindings_a_measure_and_units() {
        let measure = json!({ "measure": LATENCY });
        let parameter = json!({ "parameter": "n" });
        for (formula, error) in [
            (
                json!({ "expression": "n / t", "units": "x" }),
                "n is not bound",
            ),
            (
                json!({ "expression": "n / t", "variables": { "n": parameter }, "units": "x" }),
                "t is not bound",
            ),
            (json!({ "expression": "1 + 2", "units": "x" }), "no measure"),
            (
                json!({ "expression": "n", "variables": { "n": parameter } }),
                "no measure",
            ),
            // A measure that the expression does not use is no measure.
            (
                json!({
                    "expression": "2 * n",
                    "variables": { "n": parameter, "t": measure },
                    "units": "x",
                }),
                "no measure",
            ),
            (
                json!({ "expression": "1 / t", "variables": { "t": measure } }),
                "no units",
            ),
        ] {
            let refused = JsonFormula::try_from(read(formula.clone()).unwrap()).unwrap_err();
            assert_eq!(refused.to_string(), error, "{formula}");
        }
        let measure = read(json!({ "expression": "(t)", "variables": { "t": measure } })).unwrap();
        JsonFormula::try_from(measure).unwrap();
    }

    #[test]
    fn a_variable_left_out_can_be_bound_later() {
        let mut formula = read(json!({ "expression": "t" })).unwrap();
        let binding = FormulaBinding::Measure {
            measure: LATENCY.parse().unwrap(),
            metric: None,
        };
        formula
            .variables
            .0
            .insert("t".parse().unwrap(), binding.clone().into());
        let formula = JsonFormula::try_from(formula).unwrap();
        assert_eq!(
            formula.variables,
            BTreeMap::from([("t".to_owned(), binding)])
        );
    }

    fn measures(count: usize) -> Vec<MeasureUuid> {
        std::iter::repeat_with(MeasureUuid::new)
            .take(count)
            .collect()
    }

    fn formulas(formulas: Value) -> Vec<JsonNewFormula> {
        serde_json::from_value(formulas).unwrap()
    }

    fn expressions(plot: &[JsonFormula]) -> Vec<&str> {
        plot.iter()
            .map(|formula| formula.expression.as_str())
            .collect()
    }

    #[test]
    fn a_plot_draws_its_measures_then_its_formulas_each_once() {
        let measures = measures(2);
        let [latency, size] = [measures[0], measures[1]];
        let t = json!({ "t": { "measure": latency } });
        let plot = JsonFormula::plot(
            &[latency, size, latency],
            formulas(json!([
                { "expression": "1 / t", "variables": t, "units": "a", "name": "First" },
                // The same tree and bindings.
                { "expression": "(1/(t))", "variables": t, "units": "b", "name": "Second" },
                // Only a measure that is there already, under another name.
                { "expression": "t", "variables": t, "name": "Latency" },
                // Not the same: another metric, another binding, another tree.
                { "expression": "t", "variables": { "t": { "measure": latency, "metric": "p99" } } },
                { "expression": "1 / t", "variables": { "t": { "measure": size } }, "units": "a" },
                { "expression": "2 / t", "variables": t, "units": "a" },
            ])),
        )
        .unwrap();
        assert_eq!(
            expressions(&plot),
            ["m", "m", "1 / t", "t", "1 / t", "2 / t"]
        );
        assert_eq!(
            plot[2].name.as_ref().map(AsRef::as_ref),
            Some("First"),
            "the first of two is kept"
        );
        assert_eq!(
            plot.iter()
                .map(JsonFormula::plain_measure)
                .collect::<Vec<_>>(),
            [Some(latency), Some(size), None, None, None, None]
        );
    }

    #[test]
    fn a_plot_of_formulas_past_a_limit_is_refused() {
        let error = |measures: &[MeasureUuid], list: Value| {
            JsonFormula::plot(measures, formulas(list))
                .unwrap_err()
                .to_string()
        };
        let one = json!({ "expression": "1 / t", "variables": { "t": { "measure": LATENCY } }, "units": "x" });
        let again = Value::Array(vec![one.clone(); 9]);

        assert_eq!(
            error(&[], json!([])),
            "A plot must have at least one measure or formula"
        );
        assert_eq!(
            error(&measures(8), json!([one])),
            "A plot may have at most 8 measures and formulas"
        );
        // The limit counts what is left once duplicates collapse.
        let eight = JsonFormula::plot(&measures(7), formulas(again)).unwrap();
        assert_eq!(eight.len(), 8);

        let reads = |measures: &[MeasureUuid]| {
            let variables = measures
                .iter()
                .enumerate()
                .map(|(index, measure)| (format!("v{index}"), json!({ "measure": measure })))
                .collect::<serde_json::Map<_, _>>();
            let sum = variables.keys().cloned().collect::<Vec<_>>().join(" + ");
            json!({ "expression": sum, "variables": variables, "units": "x" })
        };
        let nine = measures(9);
        JsonFormula::plot(&nine[..1], formulas(json!([reads(&nine[..8])]))).unwrap();
        assert_eq!(
            error(&nine[..1], json!([reads(&nine[1..])])),
            "The formulas of a plot may read at most 8 measures"
        );
        assert_eq!(
            error(&[], json!([one, { "expression": "n / t", "units": "x" }])),
            "Formula 2: n is not bound"
        );
    }

    // Kills: another formula that goes with the measures, or that a measure it draws replaces, a
    // measure placed after it, a formula with a name or a metric taken for a plain measure, and
    // 2 formulas that this grammar cannot read taken for the same one.
    #[test]
    fn measures_replace_only_the_plain_measures() {
        let measures = measures(9);
        let [latency, size, ..] = measures[..] else {
            panic!("9 measures");
        };
        let saved = serde_json::from_value::<Vec<JsonFormula>>(json!([
            { "expression": "1 / t", "variables": { "t": { "measure": latency } }, "units": "x" },
            { "expression": "(t)", "variables": { "t": { "measure": latency } } },
            { "expression": "t", "variables": { "t": { "measure": latency, "metric": "p99" } } },
            { "expression": "c", "variables": { "c": { "measure": size } }, "name": "Clock" },
            { "expression": "log2(t)", "variables": { "t": { "measure": latency } }, "units": "x" },
            { "expression": "abs(t)", "variables": { "t": { "measure": latency } }, "units": "x" },
        ]))
        .unwrap();
        let other = measures[2];
        let plot = JsonFormula::with_measures(&saved, &[other, size, latency]).unwrap();
        assert_eq!(
            expressions(&plot),
            ["m", "m", "1 / t", "t", "c", "log2(t)", "abs(t)"]
        );
        assert_eq!(plot[0].plain_measure(), Some(other));
        assert_eq!(plot[1].plain_measure(), Some(latency));
        assert_eq!(plot[2..], [&saved[..1], &saved[2..]].concat());

        let plain = [JsonFormula::of_measure(latency, None)];
        let error = |formulas: &[JsonFormula], measures: &[MeasureUuid]| {
            JsonFormula::with_measures(formulas, measures).unwrap_err()
        };
        assert_eq!(error(&plain, &[]), PlotFormulasError::Empty);
        assert_eq!(error(&plain, &measures), PlotFormulasError::Formulas);
        assert_eq!(error(&saved, &measures[2..6]), PlotFormulasError::Formulas);
    }

    // Kills a read that validates, which would fail every plot of a project for 1 formula.
    #[test]
    fn reads_what_input_refuses() {
        let variables = (0..9)
            .map(|index| (format!("V{index}"), json!({ "parameter": "n" })))
            .collect::<serde_json::Map<_, _>>();
        let formula = json!({ "expression": "log2(".repeat(100), "variables": variables });
        read(formula.clone()).unwrap_err();
        let stored = serde_json::from_value::<JsonFormula>(formula.clone()).unwrap();
        assert_eq!(serde_json::to_value(stored).unwrap(), formula);

        let newer = json!({
            "expression": "t",
            "variables": { "t": { "measure": LATENCY, "parameters": { "threads": 1 } } },
            "scale": 1,
        });
        serde_json::from_value::<JsonFormula>(newer).unwrap();
    }

    // The published limits are the ones that the input enforces, and an input binding takes no
    // other field.
    #[cfg(feature = "schema")]
    #[test]
    fn the_input_schema_states_its_limits() {
        let schema = serde_json::to_value(schemars::schema_for!(JsonNewFormula)).unwrap();
        let at = |pointer: &str| schema.pointer(pointer).cloned();
        assert_eq!(at("/required"), Some(json!(["expression"])));
        assert_eq!(at("/definitions/Expression/maxLength"), Some(json!(256)));
        assert_eq!(
            at("/definitions/FormulaVariablesInput/maxProperties"),
            Some(json!(8))
        );
        for kind in 0..2 {
            assert_eq!(
                at(&format!(
                    "/definitions/FormulaBindingInput/anyOf/{kind}/additionalProperties"
                )),
                Some(json!(false))
            );
        }
    }
}

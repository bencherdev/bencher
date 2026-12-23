use std::collections::HashMap;

use bencher_json::{
    Expression, FormulaBinding, JsonFormula, MetricName, ParameterKey, ParameterSet, Scale,
    VariableName,
    project::{console::JsonConsoleFormula, report::Iteration},
};
use bencher_schema::{
    context::DbConnection,
    model::project::{QueryProject, measure::MeasureId, report::ReportId},
    schema,
};
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};

use super::{MEASURE_COLUMNS, MeasureRow, unique};

/// A formula of a plot, with the measures it reads.
pub(super) struct Formula {
    pub json: JsonConsoleFormula,
    pub draws: Draws,
}

/// What a formula draws in each series.
pub(super) enum Draws {
    /// The lines of a measure, or only the line of `metric`.
    Stored {
        measure: MeasureRow,
        metric: Option<MetricName>,
    },
    Derived(Derived),
}

/// A calculation over the metrics of each report.
pub(super) struct Derived {
    expression: Expression,
    /// What each variable of the expression reads.
    inputs: Vec<(VariableName, Input)>,
}

enum Input {
    /// A metric of a measure, or the metric that names the line.
    Metric(MeasureId, Option<MetricName>),
    Parameter(ParameterKey),
}

/// A report and iteration.
pub(super) type Point = (ReportId, Iteration);

/// The formulas as the plot draws them. One that reads a measure the project does not have is left
/// out, and so is a stored one that is no formula to draw.
pub(super) fn formula_rows(
    conn: &mut DbConnection,
    project: &QueryProject,
    formulas: &[JsonFormula],
) -> diesel::QueryResult<Vec<Formula>> {
    let measures = schema::measure::table
        .filter(schema::measure::project_id.eq(project.id))
        .filter(
            schema::measure::uuid.eq_any(unique(formulas.iter().flat_map(JsonFormula::measures))),
        )
        .select(MEASURE_COLUMNS)
        .load::<MeasureRow>(conn)?;
    Ok(formulas
        .iter()
        .filter_map(|formula| Formula::new(formula, &measures))
        .collect())
}

impl Formula {
    fn new(formula: &JsonFormula, measures: &[MeasureRow]) -> Option<Self> {
        let expression = formula.expression.parse::<Expression>().ok()?;
        let measure_of = |uuid| measures.iter().find(|(_, measure, ..)| *measure == uuid);

        if let Some(variable) = expression.identity()
            && let FormulaBinding::Measure { measure, metric } =
                formula.variables.get(variable.as_ref())?
        {
            return Some(Self::stored(
                formula,
                measure_of(*measure)?.clone(),
                metric.clone(),
            ));
        }

        let inputs = expression
            .variables()
            .iter()
            .map(|variable| {
                let input = match formula.variables.get(variable.as_ref())? {
                    FormulaBinding::Measure { measure, metric } => {
                        let (id, ..) = measure_of(*measure)?;
                        Input::Metric(*id, metric.clone())
                    },
                    FormulaBinding::Parameter { parameter } => Input::Parameter(parameter.clone()),
                };
                Some((variable.clone(), input))
            })
            .collect::<Option<Vec<_>>>()?;
        let derived = Derived { expression, inputs };
        derived.measures().next()?;
        let units = formula.units.clone()?;
        Some(Self {
            json: JsonConsoleFormula {
                name: formula.name.clone(),
                expression: formula.expression.clone(),
                variables: formula.variables.clone(),
                scale: Scale::for_units(&units),
                units,
            },
            draws: Draws::Derived(derived),
        })
    }

    /// The formula that is only `measure`, or only its metric named `metric`.
    fn stored(formula: &JsonFormula, measure: MeasureRow, metric: Option<MetricName>) -> Self {
        let (_, _, _, _, units, _, scale) = &measure;
        Self {
            json: JsonConsoleFormula {
                name: formula.name.clone(),
                expression: formula.expression.clone(),
                variables: formula.variables.clone(),
                units: units.clone(),
                scale: scale.clone(),
            },
            draws: Draws::Stored { measure, metric },
        }
    }

    /// The one line of `measure` that is named `metric`.
    pub fn line(measure: MeasureRow, metric: MetricName) -> Self {
        let (_, uuid, ..) = measure;
        let formula = JsonFormula::of_measure(uuid, Some(metric.clone()));
        Self::stored(&formula, measure, Some(metric))
    }
}

impl Derived {
    /// The measures that the variables read.
    pub fn measures(&self) -> impl Iterator<Item = MeasureId> {
        self.inputs.iter().filter_map(|(_, input)| match input {
            Input::Metric(measure_id, _) => Some(*measure_id),
            Input::Parameter(_) => None,
        })
    }

    /// The metric name of each line of a variant with `parameters`, where `reported` is every name
    /// a measure reported there in the window: the names of the plot that every variable with no
    /// metric of its own reported, or else the one that every variable reads, if it is one.
    ///
    /// There is no line where a variable can have no value.
    pub fn names<'a, F>(
        &'a self,
        parameters: &ParameterSet,
        named: Option<&'a [MetricName]>,
        reported: F,
    ) -> Vec<Option<&'a MetricName>>
    where
        F: Fn(MeasureId) -> &'a [MetricName],
    {
        let mut paired = Vec::new();
        let mut own = Vec::new();
        for (_, input) in &self.inputs {
            let has_value = match input {
                Input::Metric(measure_id, None) => {
                    paired.push(reported(*measure_id));
                    true
                },
                Input::Metric(measure_id, Some(metric)) => {
                    own.push(metric);
                    reported(*measure_id).contains(metric)
                },
                Input::Parameter(key) => parameters.number(key).is_some(),
            };
            if !has_value {
                return Vec::new();
            }
        }
        if let Some(first) = paired.first() {
            named
                .unwrap_or(first)
                .iter()
                .filter(|name| paired.iter().all(|names| names.contains(name)))
                .map(Some)
                .collect()
        } else {
            own.dedup();
            vec![own.first().copied().filter(|_| own.len() == 1)]
        }
    }

    /// Each metric that the line named `metric` reads.
    pub fn reads<'a>(
        &'a self,
        metric: Option<&'a MetricName>,
    ) -> impl Iterator<Item = (MeasureId, &'a MetricName)> {
        self.inputs
            .iter()
            .filter_map(move |(_, input)| match input {
                Input::Metric(measure_id, own) => Some((*measure_id, own.as_ref().or(metric)?)),
                Input::Parameter(_) => None,
            })
    }

    /// The points where the line named `metric` of a variant with `parameters` has a value, where
    /// `values` holds those of each metric that it reads.
    pub fn points<'a, F>(
        &self,
        parameters: &ParameterSet,
        metric: Option<&MetricName>,
        values: F,
    ) -> Vec<(Point, f64)>
    where
        F: Fn(MeasureId, &MetricName) -> Option<&'a HashMap<Point, f64>>,
    {
        let Some(inputs) = self
            .inputs
            .iter()
            .map(|(variable, input)| {
                let value = match input {
                    Input::Metric(measure_id, own) => {
                        Value::Metric(values(*measure_id, own.as_ref().or(metric)?)?)
                    },
                    Input::Parameter(key) => Value::Number(parameters.number(key)?),
                };
                Some((variable, value))
            })
            .collect::<Option<Vec<_>>>()
        else {
            return Vec::new();
        };
        // A point needs every metric, so those of any one of them are all there can be.
        let points = inputs.iter().find_map(|(_, value)| match value {
            Value::Metric(points) => Some(points.keys()),
            Value::Number(_) => None,
        });
        points
            .into_iter()
            .flatten()
            .filter_map(|point| {
                let value = self.expression.evaluate(|variable| {
                    match inputs.iter().find(|(name, _)| *name == variable)? {
                        (_, Value::Metric(points)) => points.get(point).copied(),
                        (_, Value::Number(number)) => Some(*number),
                    }
                })?;
                Some((*point, value))
            })
            .collect()
    }
}

/// What a variable reads on 1 line.
enum Value<'a> {
    Metric(&'a HashMap<Point, f64>),
    Number(f64),
}

use bencher_json::{
    Expression, FormulaBinding, JsonFormula, MetricName, ParameterKey, ParameterSet, Scale,
    VariableName, project::console::JsonConsoleFormula,
};
use bencher_schema::{
    context::DbConnection,
    model::project::{QueryProject, measure::MeasureId},
    schema,
};
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};

use super::{MEASURE_COLUMNS, MeasureRow, readings::Reading, unique};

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

    pub fn reads_parameters(&self) -> bool {
        match &self.draws {
            Draws::Stored { .. } => false,
            Draws::Derived(derived) => derived.parameters().next().is_some(),
        }
    }

    /// Whether a variant with `parameters` has a number for every parameter that the formula reads.
    pub fn has_numbers(&self, parameters: &ParameterSet) -> bool {
        match &self.draws {
            Draws::Stored { .. } => true,
            Draws::Derived(derived) => derived
                .parameters()
                .all(|key| parameters.number(key).is_some()),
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

    fn parameters(&self) -> impl Iterator<Item = &ParameterKey> {
        self.inputs.iter().filter_map(|(_, input)| match input {
            Input::Metric(..) => None,
            Input::Parameter(key) => Some(key),
        })
    }

    /// Each metric of its own that a variable reads.
    pub fn own(&self) -> impl Iterator<Item = (MeasureId, &MetricName)> {
        self.inputs.iter().filter_map(|(_, input)| match input {
            Input::Metric(measure_id, metric) => Some((*measure_id, metric.as_ref()?)),
            Input::Parameter(_) => None,
        })
    }

    /// The measures of the variables with no metric of their own, which read the one that names the
    /// line. With none of them, there is one line for each variant.
    pub fn paired(&self) -> impl Iterator<Item = MeasureId> {
        self.inputs.iter().filter_map(|(_, input)| match input {
            Input::Metric(measure_id, None) => Some(*measure_id),
            Input::Metric(_, Some(_)) | Input::Parameter(_) => None,
        })
    }

    /// The one metric that the variables with a metric of their own read, if it is one.
    pub fn own_name(&self) -> Option<&MetricName> {
        let mut own = self.own().map(|(_, metric)| metric);
        let first = own.next()?;
        own.all(|metric| metric == first).then_some(first)
    }

    /// The calculation of the line named `metric` of a variant with `parameters`, unless one of its
    /// variables can have no value.
    pub fn calculation(
        &self,
        parameters: &ParameterSet,
        metric: Option<&MetricName>,
    ) -> Option<Calculation> {
        let mut metrics = Vec::new();
        let variables = self
            .inputs
            .iter()
            .map(|(variable, input)| {
                let value = match input {
                    Input::Metric(measure_id, own) => {
                        let read = (*measure_id, own.as_ref().or(metric)?.clone());
                        let known = metrics.iter().position(|metric| *metric == read);
                        Value::Metric(known.unwrap_or_else(|| {
                            metrics.push(read);
                            metrics.len() - 1
                        }))
                    },
                    Input::Parameter(key) => Value::Number(parameters.number(key)?),
                };
                Some((variable.clone(), value))
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Calculation {
            expression: self.expression.clone(),
            metrics,
            variables,
        })
    }
}

/// What a line draws at each point.
pub(super) enum LineValue {
    /// A metric of a measure.
    Metric(MeasureId, MetricName),
    Calculated(Calculation),
}

impl LineValue {
    /// Each metric that the line reads, once.
    pub fn metrics(&self) -> impl Iterator<Item = (MeasureId, &MetricName)> {
        let (metric, metrics) = match self {
            Self::Metric(measure_id, name) => (Some((*measure_id, name)), &[][..]),
            Self::Calculated(calculation) => (None, calculation.metrics.as_slice()),
        };
        metric
            .into_iter()
            .chain(metrics.iter().map(|(measure_id, name)| (*measure_id, name)))
    }
}

/// How the value of a derived line is calculated from the metrics of one report and iteration.
pub(super) struct Calculation {
    expression: Expression,
    metrics: Vec<(MeasureId, MetricName)>,
    variables: Vec<(VariableName, Value)>,
}

/// What a variable of a derived line reads.
enum Value {
    /// A metric, by its place among those that the line reads.
    Metric(usize),
    Number(f64),
}

impl Calculation {
    /// The place of a metric among those that the line reads.
    pub fn place(&self, measure_id: MeasureId, name: &MetricName) -> Option<usize> {
        self.metrics
            .iter()
            .position(|(measure, metric)| *measure == measure_id && metric == name)
    }

    /// The value at each point that has every metric, if it is finite. Each reading comes with the
    /// place of its metric.
    pub fn readings(&self, mut read: Vec<(usize, Reading)>) -> Vec<Reading> {
        let point = |(_, reading): &(usize, Reading)| (reading.report, reading.iteration.0);
        read.sort_unstable_by_key(point);
        let mut metrics = vec![None; self.metrics.len()];
        read.chunk_by(|reading, next| point(reading) == point(next))
            .filter_map(|readings| {
                metrics.fill(None);
                for (place, reading) in readings {
                    if let Some(metric) = metrics.get_mut(*place) {
                        *metric = Some(reading.value);
                    }
                }
                let value = self.expression.evaluate(|variable| {
                    match self.variables.iter().find(|(name, _)| name == variable)? {
                        (_, Value::Metric(place)) => metrics.get(*place).copied().flatten(),
                        (_, Value::Number(number)) => Some(*number),
                    }
                })?;
                let (_, reading) = readings.first()?;
                Some(Reading {
                    value,
                    // No threshold checks a derived line.
                    check: None,
                    ..*reading
                })
            })
            .collect()
    }
}

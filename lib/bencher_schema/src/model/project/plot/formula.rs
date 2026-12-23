use std::collections::{HashMap, HashSet};

use bencher_json::{
    BenchmarkUuid, FormulaBinding, JsonFormula, JsonNewFormula, MeasureSlug, MeasureUuid,
    ParameterSet, PlotFormulasError, ResourceName, VariableName, project::plot::PlotFormulas,
};
use diesel::{
    ExpressionMethods as _, JoinOnDsl as _, OptionalExtension as _, QueryDsl as _, RunQueryDsl as _,
};
use dropshot::HttpError;

use crate::{
    context::DbConnection,
    error::{
        BencherResource, ErrorCode, api_error, resource_not_found_err, resource_not_found_error,
    },
    model::project::{ProjectId, QueryProject},
    schema,
};

use super::PlotId;

/// The formulas to save on a plot, as [`bind_formulas`] binds them.
///
/// A measure that the project does not have is refused, unless one of `saved`, which the plot has
/// now, reads it too: a plot whose measure is gone can still be saved.
pub(super) fn plot_formulas(
    conn: &mut DbConnection,
    query_project: &QueryProject,
    benchmarks: &[BenchmarkUuid],
    measures: &[MeasureUuid],
    formulas: Vec<JsonNewFormula>,
    saved: &[JsonFormula],
) -> Result<Vec<JsonFormula>, HttpError> {
    let formulas = bind_formulas(
        conn,
        query_project,
        benchmarks,
        measures,
        formulas,
        ErrorCode::PlotInvalid,
    )?;
    check_measures(conn, query_project, &formulas, saved)?;
    Ok(formulas)
}

/// Each of `measures` once, refused when they are more than a plot may have.
pub(super) fn plot_measures(measures: &[MeasureUuid]) -> Result<Vec<MeasureUuid>, HttpError> {
    JsonFormula::distinct_measures(measures)
        .map_err(|error| api_error(ErrorCode::PlotInvalid, error))
}

/// The formulas that the plot has now with `measures` in place of its plain measures, or as they
/// are when those are the measures that it reads with.
///
/// This runs in a write transaction: `measures` are as [`plot_measures`] bounds them.
pub(super) fn with_measures(
    conn: &mut DbConnection,
    query_project: &QueryProject,
    plot_id: PlotId,
    measures: &[MeasureUuid],
) -> Result<Vec<JsonFormula>, HttpError> {
    let PlotFormulas(saved) = schema::plot::table
        .filter(schema::plot::id.eq(plot_id))
        .select(schema::plot::formulas)
        .first(conn)
        .map_err(resource_not_found_err!(Plot, plot_id))?;
    let known = known_measures(conn, query_project.id, &saved)
        .map_err(resource_not_found_err!(Measure, query_project))?;
    if plain_measures(&saved, &known).eq(measures.iter().copied()) {
        return Ok(saved);
    }
    let formulas = JsonFormula::with_measures(&saved, measures)
        .map_err(|error| api_error(ErrorCode::PlotInvalid, error))?;
    check_measures(conn, query_project, &formulas, &saved)?;
    Ok(formulas)
}

/// The measures that `formulas` read, of those that the project has.
pub fn known_measures<'f, I>(
    conn: &mut DbConnection,
    project_id: ProjectId,
    formulas: I,
) -> diesel::QueryResult<HashSet<MeasureUuid>>
where
    I: IntoIterator<Item = &'f JsonFormula>,
{
    let measures = formulas
        .into_iter()
        .flat_map(JsonFormula::measures)
        .collect::<HashSet<_>>();
    Ok(schema::measure::table
        .filter(schema::measure::project_id.eq(project_id))
        .filter(schema::measure::uuid.eq_any(measures))
        .select(schema::measure::uuid)
        .load(conn)?
        .into_iter()
        .collect())
}

/// The plain measures among `formulas`, of those that are `known`.
pub(super) fn plain_measures(
    formulas: &[JsonFormula],
    known: &HashSet<MeasureUuid>,
) -> impl Iterator<Item = MeasureUuid> {
    formulas
        .iter()
        .filter_map(JsonFormula::plain_measure)
        .filter(|measure| known.contains(measure))
}

fn check_measures(
    conn: &mut DbConnection,
    query_project: &QueryProject,
    formulas: &[JsonFormula],
    saved: &[JsonFormula],
) -> Result<(), HttpError> {
    let mut known = known_measures(conn, query_project.id, formulas)
        .map_err(resource_not_found_err!(Measure, query_project))?;
    known.extend(saved.iter().flat_map(JsonFormula::measures));
    if let Some(measure) = formulas
        .iter()
        .flat_map(JsonFormula::measures)
        .find(|measure| !known.contains(measure))
    {
        return Err(resource_not_found_error(
            BencherResource::Measure,
            (query_project.id, measure),
            diesel::result::Error::NotFound,
        ));
    }
    Ok(())
}

/// The formulas of a plot of `benchmarks`: each of `measures`, then `formulas` with every variable
/// bound, each calculation once.
///
/// A variable with no binding reads the measure whose slug it spells, or else the parameter whose
/// key it spells on any variant of the benchmarks. What the formulas get wrong is refused with
/// `code`. A binding to a measure that the project does not have is kept.
pub fn bind_formulas(
    conn: &mut DbConnection,
    query_project: &QueryProject,
    benchmarks: &[BenchmarkUuid],
    measures: &[MeasureUuid],
    mut formulas: Vec<JsonNewFormula>,
    code: ErrorCode,
) -> Result<Vec<JsonFormula>, HttpError> {
    let mut unbound = unbound_variables(&formulas);
    if !unbound.is_empty() {
        let measures = spelled_measures(conn, query_project.id)
            .map_err(resource_not_found_err!(Measure, query_project))?;
        bind(&mut formulas, &measures);
        unbound.retain(|variable| !measures.contains_key(variable.as_ref()));
    }
    if !unbound.is_empty() {
        let parameters = spelled_parameters(conn, query_project.id, benchmarks)
            .map_err(resource_not_found_err!(Variant, query_project))?;
        bind(&mut formulas, &parameters);
    }

    let mut formulas =
        JsonFormula::plot(measures, formulas).map_err(|error| api_error(code, error))?;
    for formula in &mut formulas {
        if let Some(measure) = formula.only_measure()
            && let Some(units) = formula.units.take()
        {
            let measure_units = schema::measure::table
                .filter(schema::measure::project_id.eq(query_project.id))
                .filter(schema::measure::uuid.eq(measure))
                .select(schema::measure::units)
                .first::<ResourceName>(conn)
                .optional()
                .map_err(resource_not_found_err!(Measure, (query_project, measure)))?;
            if let Some(measure_units) = measure_units
                && measure_units != units
            {
                return Err(api_error(code, PlotFormulasError::Units(measure_units)));
            }
        }
    }
    Ok(formulas)
}

fn unbound_variables(formulas: &[JsonNewFormula]) -> HashSet<VariableName> {
    formulas
        .iter()
        .flat_map(|formula| {
            formula
                .expression
                .variables()
                .iter()
                .filter(|variable| !formula.variables.0.contains_key(*variable))
        })
        .cloned()
        .collect()
}

/// Bind each variable that has no binding and that `spelled` has one for.
fn bind(formulas: &mut [JsonNewFormula], spelled: &HashMap<String, FormulaBinding>) {
    for formula in formulas {
        for variable in formula.expression.variables() {
            if let Some(binding) = spelled.get(variable.as_ref()) {
                formula
                    .variables
                    .0
                    .entry(variable.clone())
                    .or_insert_with(|| binding.clone().into());
            }
        }
    }
}

fn spelled_measures(
    conn: &mut DbConnection,
    project_id: ProjectId,
) -> diesel::QueryResult<HashMap<String, FormulaBinding>> {
    Ok(spelled(
        schema::measure::table
            .filter(schema::measure::project_id.eq(project_id))
            .order(schema::measure::id)
            .select((schema::measure::slug, schema::measure::uuid))
            .load::<(MeasureSlug, MeasureUuid)>(conn)?
            .into_iter()
            .map(|(slug, measure)| {
                let metric = None;
                (slug, FormulaBinding::Measure { measure, metric })
            }),
    ))
}

fn spelled_parameters(
    conn: &mut DbConnection,
    project_id: ProjectId,
    benchmarks: &[BenchmarkUuid],
) -> diesel::QueryResult<HashMap<String, FormulaBinding>> {
    // The project is checked on the rows: filtered in SQL, it would draw SQLite
    // onto the project's index and through every benchmark the project has.
    let variants = schema::variant::table
        .inner_join(
            schema::benchmark::table.on(schema::benchmark::id.eq(schema::variant::benchmark_id)),
        )
        .filter(schema::benchmark::uuid.eq_any(benchmarks))
        .order(schema::variant::id)
        .select((schema::benchmark::project_id, schema::variant::parameters))
        .load::<(ProjectId, ParameterSet)>(conn)?;
    Ok(spelled(
        variants
            .iter()
            .filter(|(variant_project_id, _)| *variant_project_id == project_id)
            .flat_map(|(_, parameters)| parameters.keys())
            .map(|key| {
                let parameter = key.clone();
                (key, FormulaBinding::Parameter { parameter })
            }),
    ))
}

/// Each binding by how a formula spells its text. Of those spelled alike, one that is spelled as
/// it is wins, and then the first.
fn spelled<T, I>(bindings: I) -> HashMap<String, FormulaBinding>
where
    T: AsRef<str>,
    I: IntoIterator<Item = (T, FormulaBinding)>,
{
    let mut spelled = HashMap::new();
    for (text, binding) in bindings {
        let text = text.as_ref();
        let spelling = VariableName::spelling(text);
        if spelling == text || !spelled.contains_key(&spelling) {
            spelled.insert(spelling, binding);
        }
    }
    spelled
}

#[cfg(test)]
mod tests {
    use bencher_json::{BenchmarkUuid, DateTime, JsonFormula, JsonNewFormula, MeasureUuid};
    use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _, SqliteConnection};
    use dropshot::HttpError;
    use pretty_assertions::assert_eq;
    use serde_json::{Value, json};

    use super::bind_formulas;
    use crate::{
        error::ErrorCode,
        macros::sql::last_insert_rowid,
        model::project::{ProjectId, QueryProject},
        schema,
        test_util::{
            create_base_entities, create_benchmark, create_measure, create_variant, setup_test_db,
        },
    };

    const TIME: &str = "00000000-0000-0000-0000-0000000000a1";
    const FIRST: &str = "00000000-0000-0000-0000-0000000000a2";
    const SECOND: &str = "00000000-0000-0000-0000-0000000000a3";
    const THEIRS: &str = "00000000-0000-0000-0000-0000000000a4";
    const HERE: &str = "00000000-0000-0000-0000-0000000000b1";
    const THERE: &str = "00000000-0000-0000-0000-0000000000b2";

    /// A project with 3 measures and a benchmark, and another project with one of each.
    fn setup() -> (SqliteConnection, QueryProject) {
        let mut conn = setup_test_db();
        let ids = create_base_entities(&mut conn);
        for (uuid, slug) in [(TIME, "build-time"), (FIRST, "2xx"), (SECOND, "3xx")] {
            create_measure(&mut conn, ids.project_id, uuid, slug, slug);
        }
        let here = create_benchmark(&mut conn, ids.project_id, HERE, "here", "here");
        for parameters in [
            r#"{"build_time":1,"size-mb":1}"#,
            r#"{"size_mb":1,"size mb":1}"#,
        ] {
            create_variant(&mut conn, here, &parameters.parse().unwrap());
        }

        diesel::insert_into(schema::project::table)
            .values((
                schema::project::uuid.eq("00000000-0000-0000-0000-000000000003"),
                schema::project::organization_id.eq(ids.organization_id),
                schema::project::name.eq("Other Project"),
                schema::project::slug.eq("other-project"),
                schema::project::visibility.eq(1),
                schema::project::created.eq(DateTime::TEST),
                schema::project::modified.eq(DateTime::TEST),
            ))
            .execute(&mut conn)
            .unwrap();
        let other: ProjectId = diesel::select(last_insert_rowid())
            .get_result(&mut conn)
            .unwrap();
        create_measure(&mut conn, other, THEIRS, "secret", "secret");
        let there = create_benchmark(&mut conn, other, THERE, "there", "there");
        create_variant(&mut conn, there, &r#"{"secret":1}"#.parse().unwrap());

        let project = schema::project::table
            .filter(schema::project::id.eq(ids.project_id))
            .first(&mut conn)
            .unwrap();
        (conn, project)
    }

    fn formula(formula: Value) -> JsonNewFormula {
        serde_json::from_value(formula).unwrap()
    }

    /// `formula` over the benchmarks of both projects.
    fn bind(formula: JsonNewFormula) -> Result<JsonFormula, HttpError> {
        let (mut conn, project) = setup();
        let benchmarks = [HERE, THERE].map(|uuid| uuid.parse::<BenchmarkUuid>().expect("a UUID"));
        bind_formulas(
            &mut conn,
            &project,
            &benchmarks,
            &[],
            vec![formula],
            ErrorCode::PlotInvalid,
        )
        .map(|mut formulas| formulas.remove(0))
    }

    /// What the error says, above the line that links its code's docs page.
    fn message(error: &HttpError) -> &str {
        error.external_message.lines().next().unwrap_or_default()
    }

    fn bindings(value: Value) -> Value {
        serde_json::to_value(bind(formula(value)).unwrap().variables).unwrap()
    }

    // Kills: a parameter that wins over a measure, a later one of 2 that are spelled alike, and a
    // key that is spelled as it is losing to one that is not.
    #[test]
    fn a_name_binds_to_the_measure_then_the_parameter_it_spells() {
        assert_eq!(
            bindings(json!({ "expression": "build_time * _xx * size_mb", "units": "x" })),
            json!({
                "build_time": { "measure": TIME },
                "_xx": { "measure": FIRST },
                "size_mb": { "parameter": "size_mb" },
            })
        );
    }

    #[test]
    fn a_binding_that_is_given_is_kept() {
        let gone = json!({ "measure": MeasureUuid::new() });
        let variables = json!({ "build_time": { "parameter": "build_time" }, "_xx": gone });
        assert_eq!(
            bindings(json!({
                "expression": "build_time * _xx",
                "variables": variables,
                "units": "x",
            })),
            variables
        );
        // A measure that is gone, or that another project has, has no units to differ from.
        for measure in [gone, json!({ "measure": THEIRS })] {
            let only = json!({ "_xx": measure });
            assert_eq!(
                bindings(json!({ "expression": "_xx", "variables": only, "units": "x" })),
                only
            );
        }
    }

    // Kills: a name that binds to a measure or a parameter of another project.
    #[test]
    fn a_name_of_another_project_is_not_bound() {
        let secret = formula(json!({ "expression": "secret * build_time", "units": "x" }));
        let error = bind(secret).unwrap_err();
        assert_eq!(message(&error), "Formula 1: secret is not bound");
        assert_eq!(error.error_code.as_deref(), Some("plot_invalid"));
    }

    #[test]
    fn a_formula_that_is_only_a_measure_drops_units_that_are_its_own() {
        let only = |units: &str| {
            bind(formula(
                json!({ "expression": "build_time", "units": units }),
            ))
        };
        assert_eq!(only("ns").unwrap().units, None);
        assert_eq!(
            message(&only("ms").unwrap_err()),
            "A formula that is only a measure has the units of that measure, `ns`"
        );
    }
}

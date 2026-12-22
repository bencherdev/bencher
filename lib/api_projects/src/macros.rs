/// Filter `query` to the rows of `table` that `name_id` names in the project, as
/// `find_name_id` resolves it: a slug that no row of the project holds is matched as a name.
macro_rules! filter_name_id {
    ($query:ident, $table:ident, $name_id:ident, $project_id:expr) => {
        match $name_id {
            bencher_json::NameId::Uuid(uuid) => {
                $query = $query.filter(bencher_schema::schema::$table::uuid.eq(uuid.to_string()));
            },
            bencher_json::NameId::Slug(slug) => {
                use diesel::BoolExpressionMethods as _;
                let slug_held = bencher_schema::schema::$table::table
                    .filter(bencher_schema::schema::$table::project_id.eq($project_id))
                    .filter(bencher_schema::schema::$table::slug.eq(slug.to_string()))
                    .select(bencher_schema::schema::$table::id)
                    .into_boxed();
                $query = $query.filter(
                    bencher_schema::schema::$table::slug
                        .eq(slug.to_string())
                        .or(bencher_schema::schema::$table::name
                            .eq(slug.to_string())
                            .and(diesel::dsl::not(diesel::dsl::exists(slug_held)))),
                );
            },
            bencher_json::NameId::Name(name) => {
                $query = $query.filter(bencher_schema::schema::$table::name.eq(name.to_string()));
            },
        }
    };
}

pub(crate) use filter_name_id;

macro_rules! filter_branch_name_id {
    ($query:ident, $name_id:ident, $project_id:expr) => {
        crate::macros::filter_name_id!($query, branch, $name_id, $project_id)
    };
}

pub(crate) use filter_branch_name_id;

macro_rules! filter_testbed_name_id {
    ($query:ident, $name_id:ident, $project_id:expr) => {
        crate::macros::filter_name_id!($query, testbed, $name_id, $project_id)
    };
}

pub(crate) use filter_testbed_name_id;

macro_rules! filter_measure_name_id {
    ($query:ident, $name_id:ident, $project_id:expr) => {
        crate::macros::filter_name_id!($query, measure, $name_id, $project_id)
    };
}

pub(crate) use filter_measure_name_id;

#[cfg(feature = "plus")]
macro_rules! filter_benchmark_name_id {
    ($query:ident, $name_id:ident, $project_id:expr) => {
        crate::macros::filter_name_id!($query, benchmark, $name_id, $project_id)
    };
}

#[cfg(feature = "plus")]
pub(crate) use filter_benchmark_name_id;

#[cfg(test)]
mod tests {
    use bencher_json::TestbedNameId;
    use bencher_schema::{
        context::DbConnection,
        model::project::{ProjectId, testbed::QueryTestbed},
        schema,
    };
    use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
    use hegel::{TestCase, generators as gs};

    use crate::test_db::{self, Projects};

    /// A slug as long as a slug may be, and a name of that length that is also a slug.
    const LONG_SLUG: &str = "tttttttttttttttttttttttttttttttttttttttttttttttttttttttttttttttt";
    const LONG_NAME: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    /// The slugs a testbed may hold.
    const SLUGS: [&str; 3] = ["x", "y", LONG_SLUG];
    /// The names a testbed may hold: one of `SLUGS`, another slug, or a name that is no slug.
    /// A lookup by index reads these first, in this order.
    const NAMES: [&str; 6] = ["x", "y", LONG_SLUG, LONG_NAME, "Name X", "Name Y"];

    #[derive(Debug, Clone)]
    struct Row {
        slug: &'static str,
        name: &'static str,
    }

    /// A project's testbeds: any of `SLUGS`, each with its own name from `NAMES`.
    #[hegel::composite]
    fn testbeds(tc: &TestCase) -> Vec<Row> {
        let names = tc.draw_named("names", gs::permutations(NAMES.to_vec()));
        let held = tc.draw_named(
            "held",
            gs::vecs(gs::booleans())
                .min_size(SLUGS.len())
                .max_size(SLUGS.len()),
        );
        SLUGS
            .iter()
            .zip(held)
            .zip(names)
            .filter(|((_, held), _)| *held)
            .map(|((slug, _), name)| Row { slug, name })
            .collect()
    }

    /// What the documented rule finds among `rows`, each with its uuid: a uuid is that row; a
    /// slug is the row that holds it, else the row named by it; a name is the row named by it.
    fn resolve<'r>(rows: &'r [(String, Row)], name_id: &TestbedNameId) -> Option<&'r String> {
        let named = |name: &str| rows.iter().find(|(_, row)| row.name == name);
        let found = match name_id {
            bencher_json::NameId::Uuid(uuid) => rows
                .iter()
                .find(|(row_uuid, _)| *row_uuid == uuid.to_string()),
            bencher_json::NameId::Slug(slug) => {
                let slug = slug.to_string();
                rows.iter()
                    .find(|(_, row)| row.slug == slug)
                    .or_else(|| named(&slug))
            },
            bencher_json::NameId::Name(name) => named(name.as_ref()),
        };
        found.map(|(uuid, _)| uuid)
    }

    /// A project holding `rows`, each with a new uuid.
    fn holding(
        conn: &mut DbConnection,
        projects: &mut Projects,
        rows: Vec<Row>,
    ) -> (ProjectId, Vec<(String, Row)>) {
        let project_id = projects.project(conn);
        let rows = rows
            .into_iter()
            .map(|row| {
                let uuid = uuid::Uuid::new_v4().to_string();
                test_db::testbed(conn, project_id, &uuid, row.name, row.slug, false);
                (uuid, row)
            })
            .collect();
        (project_id, rows)
    }

    const fn row(slug: &'static str, name: &'static str) -> Row {
        Row { slug, name }
    }

    // A name that is also a slug finds its testbed, a slug wins over a name, and another
    // project's testbed is never found, nor does its slug hide a name here.
    #[hegel::standalone_function]
    #[hegel::explicit_test_case(rows = vec![row(LONG_SLUG, LONG_NAME)], elsewhere = Vec::<Row>::new(), lookup = 3_usize)]
    #[hegel::explicit_test_case(rows = vec![row("x", "y"), row("y", "Name X")], elsewhere = Vec::<Row>::new(), lookup = 1_usize)]
    #[hegel::explicit_test_case(rows = Vec::<Row>::new(), elsewhere = vec![row("x", "x")], lookup = 0_usize)]
    #[hegel::explicit_test_case(rows = vec![row("y", "x")], elsewhere = vec![row("x", "Name X")], lookup = 0_usize)]
    fn resolves_as_documented(tc: TestCase, conn: &mut DbConnection, projects: &mut Projects) {
        let rows = tc.draw(testbeds());
        let elsewhere = tc.draw(testbeds());
        let (project_id, rows) = holding(conn, projects, rows);
        let (_, elsewhere) = holding(conn, projects, elsewhere);
        // A slug or a name, the uuid of a testbed here or in the other project, or no testbed's.
        let candidates = NAMES
            .iter()
            .map(ToString::to_string)
            .chain(rows.iter().chain(&elsewhere).map(|(uuid, _)| uuid.clone()))
            .chain(std::iter::once(uuid::Uuid::nil().to_string()))
            .collect::<Vec<_>>();
        let lookup = tc.draw(gs::integers::<usize>().max_value(candidates.len() - 1));
        let looked_up = &candidates[lookup];
        let name_id: TestbedNameId = looked_up.parse().unwrap();
        let expected = resolve(&rows, &name_id).cloned();

        let found = QueryTestbed::from_name_id(conn, project_id, &name_id)
            .ok()
            .map(|testbed| testbed.uuid.to_string());
        assert_eq!(found, expected, "{looked_up} in {rows:?}");

        let mut query = schema::testbed::table
            .filter(schema::testbed::project_id.eq(project_id))
            .select(schema::testbed::uuid)
            .into_boxed();
        crate::macros::filter_testbed_name_id!(query, name_id, project_id);
        let filtered = query.load::<String>(conn).unwrap();
        assert_eq!(
            filtered,
            Vec::from_iter(expected),
            "{looked_up} in {rows:?}"
        );
    }

    // A uuid finds its testbed, a slug the testbed that holds it or else the one named by it,
    // and a name the testbed named by it, all only within the project.
    #[test]
    fn property_name_id_finds_a_slug_before_a_name() {
        let (mut conn, mut projects) = Projects::new();
        resolves_as_documented(&mut conn, &mut projects);
    }
}

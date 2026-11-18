use bencher_json::Slug;

use crate::{context::DbConnection, model::project::ProjectId};

pub type SlugExistsFn = dyn Fn(&mut DbConnection, Option<ProjectId>, &str) -> bool;

pub fn validate_slug<N, S>(
    conn: &mut DbConnection,
    project_id: Option<ProjectId>,
    name: N,
    slug: Option<S>,
    exists: &SlugExistsFn,
) -> S
where
    N: AsRef<str> + std::fmt::Display,
    S: Into<Slug> + From<Slug>,
{
    Slug::new_unique(name, slug.map(Into::into), |slug| {
        exists(conn, project_id, slug)
    })
    .into()
}

macro_rules! ok_slug {
    ($conn:expr, $name:expr, $slug:expr, $table:ident, $query:ident) => {
        $crate::macros::slug::validate_slug(
            $conn,
            None,
            $name,
            $slug,
            // Intentionally includes soft-deleted records to prevent slug collisions
            // with sentinel slugs (deleted-{uuid})
            &|conn, _project_id, slug| {
                schema::$table::table
                    .filter(schema::$table::slug.eq(slug))
                    .first::<$query>(conn)
                    .is_ok()
            },
        )
    };
    ($conn:expr, $project_id:expr, $name:expr, $slug:expr, $table:ident, $query:ident) => {
        $crate::macros::slug::validate_slug(
            $conn,
            Some($project_id),
            $name,
            $slug,
            &|conn, project_id, slug| {
                schema::$table::table
                    .filter(schema::$table::project_id.eq(project_id.expect("Missing Project ID")))
                    .filter(schema::$table::slug.eq(slug))
                    .first::<$query>(conn)
                    .is_ok()
            },
        )
    };
}

pub(crate) use ok_slug;

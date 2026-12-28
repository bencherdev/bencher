use std::string::ToString as _;

use bencher_json::{
    Architecture, Cpu, DateTime, Disk, JsonNewSpec, JsonSpec, JsonUpdateSpec, Memory,
    OperatingSystem, ResourceName, Sandbox, SpecResourceId, SpecSlug, SpecUuid,
};
use diesel::{
    ExpressionMethods as _, OptionalExtension as _, QueryDsl as _, RunQueryDsl as _, dsl::exists,
    result::QueryResult,
};
use dropshot::HttpError;

use super::SpecId;
use crate::{
    context::DbConnection,
    error::{issue_error, resource_not_found_err},
    macros::{
        fn_get::{fn_from_uuid, fn_get, fn_get_uuid},
        resource_id::{fn_eq_resource_id, fn_from_resource_id},
        slug::ok_slug,
    },
    schema::{self, spec as spec_table},
};

#[derive(Debug, Clone, diesel::Queryable, diesel::Identifiable, diesel::Selectable)]
#[diesel(table_name = spec_table)]
pub struct QuerySpec {
    pub id: SpecId,
    pub uuid: SpecUuid,
    pub name: ResourceName,
    pub slug: SpecSlug,
    pub os: OperatingSystem,
    pub architecture: Architecture,
    pub sandbox: Option<Sandbox>,
    pub cpu: Cpu,
    pub memory: Memory,
    pub disk: Disk,
    pub network: bool,
    pub fallback: Option<DateTime>,
    pub created: DateTime,
    pub modified: DateTime,
    pub archived: Option<DateTime>,
}

impl QuerySpec {
    fn_get!(spec, SpecId);
    fn_get_uuid!(spec, SpecId, SpecUuid);
    fn_from_uuid!(spec, SpecUuid, Spec);
    fn_eq_resource_id!(spec, SpecResourceId);
    fn_from_resource_id!(spec, Spec, SpecResourceId);

    pub fn into_json(self) -> JsonSpec {
        let Self {
            id: _,
            uuid,
            name,
            slug,
            os,
            architecture,
            sandbox,
            cpu,
            memory,
            disk,
            network,
            fallback,
            created,
            modified,
            archived,
        } = self;
        JsonSpec {
            uuid,
            name,
            slug,
            os,
            architecture,
            sandbox,
            cpu,
            memory,
            disk,
            network,
            fallback,
            created,
            modified,
            archived,
        }
    }

    /// Like `from_resource_id` but excludes archived specs.
    pub fn from_active_resource_id(
        conn: &mut DbConnection,
        resource_id: &SpecResourceId,
    ) -> Result<Self, HttpError> {
        schema::spec::table
            .filter(Self::eq_resource_id(resource_id))
            .filter(schema::spec::archived.is_null())
            .first::<Self>(conn)
            .map_err(resource_not_found_err!(Spec, resource_id))
    }

    /// Get the current fallback spec (where `fallback IS NOT NULL` and not archived).
    pub fn get_fallback(conn: &mut DbConnection) -> Result<Option<Self>, HttpError> {
        schema::spec::table
            .filter(schema::spec::fallback.is_not_null())
            .filter(schema::spec::archived.is_null())
            .first::<Self>(conn)
            .optional()
            .map_err(|e| {
                let message = "Failed to query spec table for fallback";
                issue_error(message, message, e)
            })
    }

    /// Whether a runner that is not archived takes the jobs of this spec.
    pub fn has_runner(&self, conn: &mut DbConnection) -> QueryResult<bool> {
        diesel::select(exists(
            schema::runner_spec::table
                .inner_join(schema::runner::table)
                .filter(schema::runner_spec::spec_id.eq(self.id))
                .filter(schema::runner::archived.is_null()),
        ))
        .get_result(conn)
    }

    /// Clear fallback on all specs (set `fallback = NULL` where IS NOT NULL).
    pub fn clear_fallback(conn: &mut DbConnection) -> QueryResult<()> {
        diesel::update(schema::spec::table.filter(schema::spec::fallback.is_not_null()))
            .set(schema::spec::fallback.eq(None::<DateTime>))
            .execute(conn)?;
        Ok(())
    }
}

#[derive(Debug, diesel::Insertable)]
#[diesel(table_name = spec_table)]
pub struct InsertSpec {
    pub uuid: SpecUuid,
    pub name: ResourceName,
    pub slug: SpecSlug,
    pub os: OperatingSystem,
    pub architecture: Architecture,
    pub sandbox: Option<Sandbox>,
    pub cpu: Cpu,
    pub memory: Memory,
    pub disk: Disk,
    pub network: bool,
    pub fallback: Option<DateTime>,
    pub created: DateTime,
    pub modified: DateTime,
}

impl InsertSpec {
    pub fn new(conn: &mut DbConnection, json: &JsonNewSpec, now: DateTime) -> Self {
        let slug = ok_slug!(conn, &json.name, json.slug.clone(), spec, QuerySpec);
        Self {
            uuid: SpecUuid::new(),
            name: json.name.clone(),
            slug,
            os: json.os,
            architecture: json.architecture,
            sandbox: json.sandbox,
            cpu: json.cpu,
            memory: json.memory,
            disk: json.disk,
            network: json.network,
            fallback: json.fallback.then_some(now),
            created: now,
            modified: now,
        }
    }
}

#[derive(Debug, Default, diesel::AsChangeset)]
#[diesel(table_name = spec_table)]
pub struct UpdateSpec {
    pub name: Option<ResourceName>,
    pub slug: Option<SpecSlug>,
    pub fallback: Option<Option<DateTime>>,
    pub modified: Option<DateTime>,
    pub archived: Option<Option<DateTime>>,
}

impl UpdateSpec {
    pub fn new(update: JsonUpdateSpec, now: DateTime) -> Self {
        let JsonUpdateSpec {
            name,
            slug,
            fallback,
            archived,
        } = update;
        let is_archiving = archived == Some(true);
        let fallback = if is_archiving {
            Some(None) // Archiving always clears fallback
        } else {
            fallback.map(|f| f.then_some(now))
        };
        let archived = archived.map(|archived| archived.then_some(now));
        Self {
            name,
            slug,
            fallback,
            archived,
            modified: Some(now),
        }
    }
}

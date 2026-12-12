//! A migrated in-memory database for unit tests of the queries the endpoints build.

use bencher_json::DateTime;
use bencher_schema::{
    context::DbConnection,
    model::{organization::OrganizationId, project::ProjectId},
    run_migrations, schema,
};
use diesel::{Connection as _, ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};

/// Projects of one organization, made as a test asks for them.
pub struct Projects {
    organization: OrganizationId,
    made: u32,
}

impl Projects {
    /// A new database with one organization.
    pub fn new() -> (DbConnection, Self) {
        let mut conn = DbConnection::establish(":memory:").unwrap();
        run_migrations(&mut conn).unwrap();
        diesel::insert_into(schema::organization::table)
            .values((
                schema::organization::uuid.eq(uuid::Uuid::new_v4().to_string()),
                schema::organization::name.eq("Organization"),
                schema::organization::slug.eq("organization"),
                schema::organization::created.eq(DateTime::TEST),
                schema::organization::modified.eq(DateTime::TEST),
            ))
            .execute(&mut conn)
            .unwrap();
        let organization = schema::organization::table
            .select(schema::organization::id)
            .first(&mut conn)
            .unwrap();
        (
            conn,
            Self {
                organization,
                made: 0,
            },
        )
    }

    /// A new, empty project.
    pub fn project(&mut self, conn: &mut DbConnection) -> ProjectId {
        self.made += 1;
        let slug = format!("project-{}", self.made);
        diesel::insert_into(schema::project::table)
            .values((
                schema::project::uuid.eq(uuid::Uuid::new_v4().to_string()),
                schema::project::organization_id.eq(self.organization),
                schema::project::name.eq(&slug),
                schema::project::slug.eq(&slug),
                schema::project::visibility.eq(0),
                schema::project::created.eq(DateTime::TEST),
                schema::project::modified.eq(DateTime::TEST),
            ))
            .execute(conn)
            .unwrap();
        schema::project::table
            .filter(schema::project::slug.eq(&slug))
            .select(schema::project::id)
            .first(conn)
            .unwrap()
    }
}

/// A testbed of `project_id`.
pub fn testbed(
    conn: &mut DbConnection,
    project_id: ProjectId,
    uuid: &str,
    name: &str,
    slug: &str,
    archived: bool,
) {
    diesel::insert_into(schema::testbed::table)
        .values((
            schema::testbed::uuid.eq(uuid),
            schema::testbed::project_id.eq(project_id),
            schema::testbed::name.eq(name),
            schema::testbed::slug.eq(slug),
            schema::testbed::created.eq(DateTime::TEST),
            schema::testbed::modified.eq(DateTime::TEST),
            schema::testbed::archived.eq(archived.then_some(DateTime::TEST)),
        ))
        .execute(conn)
        .unwrap();
}

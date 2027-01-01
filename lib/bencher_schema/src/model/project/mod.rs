use std::{collections::HashSet, string::ToString as _};

use bencher_json::{
    BmfVersion, DateTime, JsonNewProject, JsonProject, ProjectResourceId, ProjectSlug, ProjectUuid,
    ResourceName, Url,
    project::{JsonProjectPatch, JsonProjectPatchNull, JsonUpdateProject, ProjectRole, Visibility},
};
use bencher_rbac::{Organization, Project, project::Permission};
use diesel::{
    BoolExpressionMethods as _, ExpressionMethods as _, OptionalExtension as _, QueryDsl as _,
    RunQueryDsl as _,
};
use dropshot::HttpError;
use project_role::InsertProjectRole;
use slog::Logger;

use crate::{
    ApiContext, auth_conn,
    context::{DbConnection, Rbac},
    error::{
        BencherResource, ErrorCode, InsertRefusal, ProjectAuthState, api_error, assert_parentage,
        issue_error, resource_conflict_err, resource_conflict_error, resource_not_found_err,
        resource_not_found_error, resource_write_err, touched,
    },
    macros::{
        fn_get::{fn_from_uuid, fn_get, fn_get_uuid},
        resource_id::{fn_eq_resource_id, fn_from_resource_id},
        slug::ok_slug,
        sql::last_insert_rowid,
    },
    model::{
        organization::{
            GetOrInsertOrganization, QueryOrganization, organization_role::QueryOrganizationRole,
        },
        user::{UserId, actor::ApiActor, auth::AuthUser, public::PublicUser},
    },
    schema::{self, project as project_table},
    write_transaction,
};

use super::organization::OrganizationId;
use github_link::{GitHubLink, GitHubLinking};

#[cfg(feature = "plus")]
pub mod artifact;
pub mod benchmark;
pub mod branch;
pub mod ci_access;
pub mod commit;
pub mod github_link;
pub mod key;
#[cfg(feature = "plus")]
pub mod linked_repository;
pub mod measure;
pub mod metric;
pub mod plot;
#[cfg(feature = "plus")]
pub mod profile;
pub mod project_role;
#[cfg(feature = "plus")]
pub mod project_setup;
#[cfg(feature = "plus")]
pub mod registry;
pub mod report;
pub mod series;
#[cfg(feature = "plus")]
pub mod setup_steps;
pub mod testbed;
pub mod threshold;
pub mod variant;

crate::macros::typed_id::typed_id!(ProjectId);

#[derive(
    Debug, Clone, diesel::Queryable, diesel::Identifiable, diesel::Associations, diesel::Selectable,
)]
#[diesel(table_name = project_table)]
#[diesel(belongs_to(QueryOrganization, foreign_key = organization_id))]
pub struct QueryProject {
    pub id: ProjectId,
    pub uuid: ProjectUuid,
    pub organization_id: OrganizationId,
    pub name: ResourceName,
    pub slug: ProjectSlug,
    pub url: Option<Url>,
    pub visibility: Visibility,
    pub bmf_version: BmfVersion,
    pub created: DateTime,
    pub modified: DateTime,
    pub deleted: Option<DateTime>,
}

impl QueryProject {
    fn_eq_resource_id!(project, ProjectResourceId);
    fn_from_resource_id!(project, Project, ProjectResourceId, not_deleted);

    pub fn matches_resource_id(&self, resource_id: &ProjectResourceId) -> bool {
        match resource_id {
            ProjectResourceId::Slug(slug) => self.slug == *slug,
            ProjectResourceId::Uuid(uuid) => self.uuid == *uuid,
        }
    }

    fn_get!(project, ProjectId, not_deleted);
    fn_get_uuid!(project, ProjectId, ProjectUuid, not_deleted);
    fn_from_uuid!(
        organization_id,
        OrganizationId,
        project,
        ProjectUuid,
        Project,
        not_deleted
    );

    fn from_slug(conn: &mut DbConnection, slug: &ProjectSlug) -> Result<Self, HttpError> {
        schema::project::table
            .filter(schema::project::slug.eq(slug))
            .filter(schema::project::deleted.is_null())
            .first(conn)
            .map_err(resource_not_found_err!(Project, slug.clone()))
    }

    /// The answer for a project that does not exist, and for a private one that refuses the caller.
    pub fn not_found(project: &ProjectResourceId) -> HttpError {
        resource_not_found_error(
            BencherResource::Project,
            project,
            diesel::result::Error::NotFound,
        )
    }

    /// The project, or a new one if no project has the slug.
    /// A private project that refuses the user answers as a missing one, unless a missing one would
    /// be created: then the project is returned, and the caller refuses the user.
    pub async fn get_or_create<NameFn>(
        log: &Logger,
        context: &ApiContext,
        public_user: &PublicUser,
        project: &ProjectResourceId,
        project_name_fn: NameFn,
    ) -> Result<Self, HttpError>
    where
        NameFn: FnOnce() -> Result<ResourceName, HttpError>,
    {
        let query_project = Self::from_resource_id(auth_conn!(context), project);
        let is_open = Self::is_public_or_permitted(
            query_project.as_ref().ok(),
            &context.rbac,
            public_user.auth_user(),
            Permission::Create,
        );
        match (query_project, project) {
            (Ok(query_project), _) if is_open => Ok(query_project),
            (Ok(_), ProjectResourceId::Uuid(_)) => Err(Self::not_found(project)),
            (Ok(query_project), ProjectResourceId::Slug(_)) => {
                project_name_fn()?;
                Ok(query_project)
            },
            (Err(http_error), ProjectResourceId::Uuid(_)) => Err(http_error),
            (Err(_), ProjectResourceId::Slug(slug)) => {
                Self::get_or_create_inner(log, context, public_user, project_name_fn, slug.clone())
                    .await
            },
        }
    }

    pub async fn get_or_create_from_context<NameFn, SlugFn>(
        log: &Logger,
        context: &ApiContext,
        public_user: &PublicUser,
        project_name_fn: NameFn,
        project_slug_fn: SlugFn,
    ) -> Result<Self, HttpError>
    where
        NameFn: FnOnce() -> Result<ResourceName, HttpError>,
        SlugFn: FnOnce() -> Result<ProjectSlug, HttpError>,
    {
        let project_slug = project_slug_fn()?;
        if let Ok(query_project) = Self::from_slug(auth_conn!(context), &project_slug) {
            return Ok(query_project);
        }

        Self::get_or_create_inner(log, context, public_user, project_name_fn, project_slug).await
    }

    async fn get_or_create_inner<NameFn>(
        log: &Logger,
        context: &ApiContext,
        public_user: &PublicUser,
        project_name_fn: NameFn,
        project_slug: ProjectSlug,
    ) -> Result<Self, HttpError>
    where
        NameFn: FnOnce() -> Result<ResourceName, HttpError>,
    {
        let project_name = project_name_fn()?;
        match public_user {
            PublicUser::Public(remote_ip) => {
                slog::info!(log, "Creating on-the-fly project for public user"; "project_slug" => %project_slug, "remote_ip" => ?remote_ip);
                let (result, organization_inserted) = write_transaction!(context, |conn| {
                    Self::get_or_insert_unclaimed(
                        conn,
                        #[cfg(feature = "plus")]
                        &context.rate_limiting,
                        project_name,
                        &project_slug,
                    )
                })
                .map_err(|refusal| {
                    refusal.into_http_error(BencherResource::Project, &project_slug)
                })?;

                #[cfg(feature = "otel")]
                if organization_inserted {
                    bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::OrganizationCreate);
                }
                #[cfg(not(feature = "otel"))]
                let _ = organization_inserted;

                match result {
                    GetOrCreateProject::Existing(query_project) => Ok(query_project),
                    GetOrCreateProject::Inserted(query_project) => {
                        slog::debug!(log, "Created project: {query_project:?}");
                        #[cfg(feature = "plus")]
                        context.update_index(log, &query_project).await;
                        Ok(query_project)
                    },
                }
            },
            PublicUser::Auth(auth_user) => {
                let query_organization =
                    QueryOrganization::get_or_create_from_user(context, auth_user).await?;
                // If the user is authenticated, then we may have created a new personal organization for them.
                // If so then we need to reload the permissions.
                // This is unlikely to be the case going forward, but it is needed for backwards compatibility.
                let auth_user = auth_user.reload(auth_conn!(context))?;
                Self::get_or_create_with_slug(
                    log,
                    context,
                    &auth_user,
                    &query_organization,
                    project_name,
                    project_slug,
                )
                .await
            },
        }
    }

    /// The refusal of a run that comes without a credential. The log of a CI job prints it before
    /// anybody reads the docs, so it names each way in.
    pub fn claimed_error(project_slug: &ProjectSlug) -> HttpError {
        const CI_ACCESS: &str = if cfg!(feature = "plus") {
            " In GitHub Actions, the project can give the repository CI access, with the CLI v0.6.25 or later. The job then needs the permission `id-token: write`. Run none of your code in that job: run the benchmarks in another one."
        } else {
            ""
        };
        api_error(
            ErrorCode::AuthenticationRequired,
            format!(
                "This project ({project_slug}) has already been claimed. Provide an API key with `--key` or `BENCHER_API_KEY`, or sign in with `bencher auth login`.{CI_ACCESS}"
            ),
        )
    }

    /// Find the project with the slug, or insert it along with its unclaimed organization.
    /// The check and the inserts share one write transaction, so a request that loses the race
    /// to create the project gets the winner's and leaves no row behind.
    fn get_or_insert_unclaimed(
        conn: &mut DbConnection,
        #[cfg(feature = "plus")] rate_limiting: &crate::context::RateLimiting,
        project_name: ResourceName,
        project_slug: &ProjectSlug,
    ) -> Result<(GetOrCreateProject, bool), InsertRefusal> {
        let existing = Self::find_slug(conn, project_slug).map_err(|e| {
            InsertRefusal::Refused(resource_conflict_error(
                BencherResource::Project,
                project_slug,
                e,
            ))
        })?;
        if let Some(existing) = existing {
            return Ok((GetOrCreateProject::Existing(existing), false));
        }
        let organization =
            QueryOrganization::get_or_insert_for_project(conn, &project_name, project_slug)
                .map_err(|e| {
                    InsertRefusal::Refused(resource_conflict_error(
                        BencherResource::Organization,
                        project_slug,
                        e,
                    ))
                })?;
        let (query_organization, organization_inserted) = match organization {
            GetOrInsertOrganization::Unclaimed(query_organization) => (query_organization, false),
            GetOrInsertOrganization::Inserted(query_organization) => (query_organization, true),
            GetOrInsertOrganization::Claimed => {
                return Err(InsertRefusal::Refused(Self::claimed_error(project_slug)));
            },
        };
        #[cfg(feature = "plus")]
        InsertProject::rate_limit_conn(conn, rate_limiting, &query_organization)
            .map_err(InsertRefusal::Refused)?;
        // The organization and project share the same UUID so that
        // on-the-fly unclaimed projects are easy to identify after claiming.
        let insert_project = InsertProject::from_organization(
            &query_organization,
            project_name,
            project_slug.clone(),
        );
        let id = Self::insert(conn, &insert_project).map_err(|e| {
            InsertRefusal::Refused(resource_conflict_error(
                BencherResource::Project,
                &insert_project,
                e,
            ))
        })?;
        Ok((
            GetOrCreateProject::Inserted(insert_project.into_query(id)),
            organization_inserted,
        ))
    }

    /// The project name if it is free in the organization, else the name with a number: `name (1)`.
    /// This runs in the write transaction that inserts the project,
    /// so no other project can take the name first.
    fn unique_name(
        conn: &mut DbConnection,
        organization_id: OrganizationId,
        project_name: ResourceName,
    ) -> Result<ResourceName, InsertRefusal> {
        let base = numbered_name_base(&project_name);
        // Every name that starts with `{base} (`, since `)` is the character after `(`.
        // Include soft-deleted projects to avoid name collisions if they are restored.
        let taken = schema::project::table
            .filter(schema::project::organization_id.eq(organization_id))
            .filter(
                schema::project::name
                    .eq(&project_name)
                    .or(schema::project::name
                        .ge(format!("{base} ("))
                        .and(schema::project::name.lt(format!("{base} )")))),
            )
            .select(schema::project::name)
            .load::<ResourceName>(conn)?
            .into_iter()
            .collect::<HashSet<_>>();

        let mut name = project_name;
        let mut number: usize = 0;
        while taken.contains(&name) {
            number += 1;
            let numbered_name = format!("{base} ({number})");
            name = numbered_name.parse().map_err(|e| {
                InsertRefusal::Refused(issue_error(
                    "Failed to create new project name",
                    &format!("Failed to create new project name ({numbered_name})"),
                    e,
                ))
            })?;
        }
        Ok(name)
    }

    pub async fn create(
        log: &Logger,
        context: &ApiContext,
        auth_user: &AuthUser,
        query_organization: &QueryOrganization,
        insert_project: InsertProject,
    ) -> Result<Self, HttpError> {
        Self::is_allowed_create(context, auth_user, query_organization)?;

        let user_id = auth_user.id();
        let query_project = write_transaction!(context, |conn| {
            Self::insert_with_maintainer(conn, &insert_project, user_id)
        })
        .map_err(resource_conflict_err!(Project, &insert_project))
        .map(|id| insert_project.into_query(id))?;

        Self::created(log, context, &query_project).await;
        Ok(query_project)
    }

    /// [`Self::create`], unless a project with the slug already exists, which it returns instead.
    /// The check and the insert share one write transaction,
    /// so a request that loses the race to create the project gets the winner's.
    async fn get_or_create_with_slug(
        log: &Logger,
        context: &ApiContext,
        auth_user: &AuthUser,
        query_organization: &QueryOrganization,
        project_name: ResourceName,
        project_slug: ProjectSlug,
    ) -> Result<Self, HttpError> {
        Self::is_allowed_create(context, auth_user, query_organization)?;

        // The slug check, the creation limit, and the insert share one write transaction,
        // so only the request that creates the project counts toward the limit.
        let user_id = auth_user.id();
        let result = write_transaction!(context, |conn| {
            if let Some(existing) = Self::find_slug(conn, &project_slug)? {
                return Ok(GetOrCreateProject::Existing(existing));
            }
            #[cfg(feature = "plus")]
            InsertProject::rate_limit_conn(conn, &context.rate_limiting, query_organization)
                .map_err(InsertRefusal::Refused)?;
            // The choice was either to relax the schema constraint to allow duplicate project names
            // or to append a number to the project name to ensure uniqueness.
            let name = Self::unique_name(conn, query_organization.id, project_name)?;
            let insert_project = InsertProject::new(
                query_organization.id,
                name,
                project_slug.clone(),
                None,
                None,
            );
            let id = Self::insert_with_maintainer(conn, &insert_project, user_id).map_err(|e| {
                InsertRefusal::Refused(resource_conflict_error(
                    BencherResource::Project,
                    &insert_project,
                    e,
                ))
            })?;
            Ok::<_, InsertRefusal>(GetOrCreateProject::Inserted(insert_project.into_query(id)))
        })
        .map_err(|refusal| refusal.into_http_error(BencherResource::Project, &project_slug))?;

        match result {
            GetOrCreateProject::Existing(query_project) => Ok(query_project),
            GetOrCreateProject::Inserted(query_project) => {
                Self::created(log, context, &query_project).await;
                Ok(query_project)
            },
        }
    }

    /// Insert the project, and connect the user to it as a `Maintainer`. A name that is taken gets a
    /// number.
    /// This runs in its caller's write transaction, which has judged the user and the limit. Once
    /// that commits, the caller owes a [`Self::created`].
    #[cfg(feature = "plus")]
    pub fn insert_numbered(
        conn: &mut DbConnection,
        query_organization: &QueryOrganization,
        project: JsonNewProject,
        user_id: UserId,
    ) -> Result<Self, InsertRefusal> {
        let name = Self::unique_name(conn, query_organization.id, project.name)?;
        let project = JsonNewProject { name, ..project };
        let insert_project = InsertProject::from_json(conn, query_organization, project);
        let id = Self::insert_with_maintainer(conn, &insert_project, user_id)?;
        Ok(insert_project.into_query(id))
    }

    fn is_allowed_create(
        context: &ApiContext,
        auth_user: &AuthUser,
        query_organization: &QueryOrganization,
    ) -> Result<(), HttpError> {
        // Check to see if user has permission to create a project within the organization
        context
            .rbac
            .is_allowed_organization(
                auth_user,
                bencher_rbac::organization::Permission::Create,
                query_organization,
            )
            .map_err(|e| api_error(ErrorCode::PermissionDenied, e))
    }

    /// Insert the project, and connect the user to it as a `Maintainer`, unless they do not belong
    /// to its organization, such as a server admin: a project role alone grants its project.
    fn insert_with_maintainer(
        conn: &mut DbConnection,
        insert_project: &InsertProject,
        user_id: UserId,
    ) -> diesel::QueryResult<ProjectId> {
        let id = Self::insert(conn, insert_project)?;
        if !QueryOrganizationRole::exists(conn, user_id, insert_project.organization_id)? {
            return Ok(id);
        }
        let timestamp = DateTime::now();
        let insert_proj_role = InsertProjectRole {
            user_id,
            project_id: id,
            role: ProjectRole::Maintainer,
            created: timestamp,
            modified: timestamp,
        };
        diesel::insert_into(schema::project_role::table)
            .values(&insert_proj_role)
            .execute(conn)?;
        Ok(id)
    }

    /// Tell the rest of the server of a project whose transaction has committed.
    pub async fn created(log: &Logger, context: &ApiContext, query_project: &Self) {
        slog::debug!(log, "Created project: {query_project:?}");

        #[cfg(feature = "plus")]
        context.update_index(log, query_project).await;
        #[cfg(not(feature = "plus"))]
        let _ = context;

        #[cfg(feature = "otel")]
        bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::ProjectCreate);
    }

    fn find_slug(conn: &mut DbConnection, slug: &ProjectSlug) -> diesel::QueryResult<Option<Self>> {
        schema::project::table
            .filter(schema::project::slug.eq(slug))
            .filter(schema::project::deleted.is_null())
            .first(conn)
            .optional()
    }

    fn insert(
        conn: &mut DbConnection,
        insert_project: &InsertProject,
    ) -> diesel::QueryResult<ProjectId> {
        diesel::insert_into(project_table::table)
            .values(insert_project)
            .execute(conn)?;
        diesel::select(last_insert_rowid()).get_result(conn)
    }

    pub fn organization(&self, conn: &mut DbConnection) -> Result<QueryOrganization, HttpError> {
        QueryOrganization::get(conn, self.organization_id)
    }

    pub fn is_public(&self) -> bool {
        self.visibility.is_public()
    }

    /// Access-denial state for a given actor against this project.
    pub fn auth_state(&self, api_actor: &ApiActor) -> ProjectAuthState {
        ProjectAuthState::new(self.is_public(), api_actor.is_auth())
    }

    #[cfg(not(feature = "plus"))]
    pub fn is_visibility_public(visibility: Visibility) -> Result<(), HttpError> {
        visibility
            .is_public()
            .then_some(())
            .ok_or(api_error(
                ErrorCode::PlanRequired,
                "Private projects are only available with the an active Bencher Plus plan. Please upgrade your plan at: https://bencher.dev/pricing".to_owned(),
            ))
    }

    pub fn is_web_url(url: Option<&Url>) -> Result<(), HttpError> {
        if let Some(url) = url
            && !url.is_web()
        {
            return Err(api_error(
                ErrorCode::ProjectUrlInvalid,
                "A project URL must use http or https",
            ));
        }
        Ok(())
    }

    pub fn is_allowed(
        conn: &mut DbConnection,
        rbac: &Rbac,
        project: &ProjectResourceId,
        auth_user: &AuthUser,
        permission: Permission,
    ) -> Result<Self, HttpError> {
        Self::find_allowed(conn, project, permission, true, |query_project| {
            Self::is_permitted(query_project, rbac, auth_user, permission)
        })
    }

    /// The project, if it is public or the user may view it.
    pub fn is_allowed_view(
        conn: &mut DbConnection,
        rbac: &Rbac,
        project: &ProjectResourceId,
        auth_user: &AuthUser,
    ) -> Result<Self, HttpError> {
        let permission = Permission::View;
        Self::find_allowed(conn, project, permission, true, |query_project| {
            Self::is_public_or_permitted(query_project, rbac, Some(auth_user), permission)
        })
    }

    /// The project, if `is_allowed` lets the caller at it.
    ///
    /// `is_allowed` judges a missing project too, so that a private project which refuses the
    /// caller and a missing one get the same answer for the same work.
    fn find_allowed<F>(
        conn: &mut DbConnection,
        project: &ProjectResourceId,
        permission: Permission,
        is_authenticated: bool,
        is_allowed: F,
    ) -> Result<Self, HttpError>
    where
        F: FnOnce(Option<&Self>) -> bool,
    {
        let query_project = Self::from_resource_id(conn, project);
        let is_allowed = is_allowed(query_project.as_ref().ok());
        let query_project = query_project?;
        if is_allowed {
            Ok(query_project)
        } else {
            Err(
                ProjectAuthState::new(query_project.is_public(), is_authenticated)
                    .auth_error(project, permission),
            )
        }
    }

    /// Whether the project is public, or the roles of the user, if any, permit this on it.
    pub fn is_public_or_permitted(
        project: Option<&Self>,
        rbac: &Rbac,
        auth_user: Option<&AuthUser>,
        permission: Permission,
    ) -> bool {
        project.is_some_and(Self::is_public)
            || auth_user
                .is_some_and(|auth_user| Self::is_permitted(project, rbac, auth_user, permission))
    }

    /// Whether the user's roles permit this on the project. For a missing project, they are checked
    /// against one that no row has, which takes the work of a private project.
    pub fn is_permitted(
        project: Option<&Self>,
        rbac: &Rbac,
        auth_user: &AuthUser,
        permission: Permission,
    ) -> bool {
        let project = project.map_or_else(
            || Project {
                id: ProjectId::default().to_string(),
                organization_id: OrganizationId::default().to_string(),
            },
            Project::from,
        );
        rbac.is_allowed_unwrap(auth_user, permission, project)
    }

    pub fn is_allowed_actor_pub(
        conn: &mut DbConnection,
        rbac: &Rbac,
        #[cfg(feature = "plus")] rate_limiting: &crate::context::RateLimiting,
        project: &ProjectResourceId,
        api_actor: &ApiActor,
    ) -> Result<Self, HttpError> {
        let permission = Permission::View;
        let is_auth = api_actor.is_auth();
        let query_project = Self::find_allowed(
            conn,
            project,
            permission,
            is_auth,
            |query_project| match api_actor {
                ApiActor::Public(public_user) => Self::is_public_or_permitted(
                    query_project,
                    rbac,
                    public_user.auth_user(),
                    permission,
                ),
                ApiActor::ProjectKey(project_key_actor) => project_key_actor.is_of(query_project),
                #[cfg(feature = "plus")]
                ApiActor::Ci(ci_actor) => ci_actor.is_of(query_project),
            },
        )?;
        #[cfg(feature = "plus")]
        if let ApiActor::ProjectKey(_) | ApiActor::Ci(_) = api_actor {
            rate_limiting.project_request(query_project.uuid)?;
        }
        Ok(query_project)
    }

    pub fn is_allowed_actor_auth(
        conn: &mut DbConnection,
        rbac: &Rbac,
        #[cfg(feature = "plus")] rate_limiting: &crate::context::RateLimiting,
        project: &ProjectResourceId,
        api_actor: &ApiActor,
        permission: Permission,
    ) -> Result<Self, HttpError> {
        let is_auth = api_actor.is_auth();
        let query_project = Self::find_allowed(
            conn,
            project,
            permission,
            is_auth,
            |query_project| match api_actor {
                ApiActor::Public(public_user) => public_user.auth_user().is_some_and(|auth_user| {
                    Self::is_permitted(query_project, rbac, auth_user, permission)
                }),
                ApiActor::ProjectKey(project_key_actor) => project_key_actor.is_of(query_project),
                // A job has no permission. An endpoint that takes its token judges what it does.
                #[cfg(feature = "plus")]
                ApiActor::Ci(_) => false,
            },
        )?;
        #[cfg(feature = "plus")]
        if let ApiActor::ProjectKey(_) = api_actor {
            rate_limiting.project_request(query_project.uuid)?;
        }
        Ok(query_project)
    }

    pub fn try_allowed(
        &self,
        rbac: &Rbac,
        auth_user: &AuthUser,
        permission: Permission,
    ) -> Result<(), HttpError> {
        rbac.is_allowed_project(auth_user, permission, self)
            .map_err(|e| api_error(ErrorCode::PermissionDenied, e))
    }

    #[cfg(feature = "plus")]
    pub fn perf_url(&self, console_url: &url::Url) -> Result<Option<url::Url>, HttpError> {
        if !self.is_public() {
            return Ok(None);
        }
        let path = format!("/perf/{}", self.slug);
        console_url
            .join(&path)
            .map_err(|e| {
                issue_error(
                    "Failed to create new perf URL.",
                    &format!("Failed to create new perf URL for {console_url} at {path}"),
                    e,
                )
            })
            .map(Some)
    }

    /// Soft-delete this project: set the `deleted` timestamp and replace
    /// the name/slug with valid `Deleted {uuid}` / `deleted-{uuid}` sentinels
    /// to free the UNIQUE constraints for reuse.
    /// The slug gets a suffix if another project has it.
    /// Also cleans up the search index (Plus feature).
    pub async fn soft_delete(
        &self,
        context: &ApiContext,
        log: &Logger,
        now: DateTime,
    ) -> Result<(), HttpError> {
        slog::info!(log, "Soft-deleting project: {}", self.uuid);
        let deleted_name: ResourceName = format!("Deleted {}", self.uuid).parse().map_err(|e| {
            issue_error(
                "Failed to create deleted project name",
                &format!("Project: {}", self.uuid),
                e,
            )
        })?;
        let deleted_slug: ProjectSlug = format!("deleted-{}", self.uuid).parse().map_err(|e| {
            issue_error(
                "Failed to create deleted project slug",
                &format!("Project: {}", self.uuid),
                e,
            )
        })?;
        // The project's artifacts are evicted with it, so its rows hold no bytes.
        write_transaction!(context, |conn| {
            let deleted_slug = ok_slug!(
                conn,
                &deleted_name,
                Some(deleted_slug),
                project,
                QueryProject
            );
            diesel::update(schema::project::table.filter(schema::project::id.eq(self.id)))
                .set((
                    schema::project::deleted.eq(now),
                    schema::project::modified.eq(now),
                    schema::project::name.eq(&deleted_name),
                    schema::project::slug.eq(&deleted_slug),
                ))
                .execute(conn)
                .and_then(touched)?;
            #[cfg(feature = "plus")]
            artifact::evict_project(conn, self.id, now)?;
            diesel::QueryResult::Ok(())
        })
        .map_err(resource_write_err!(Project, self))?;

        #[cfg(feature = "plus")]
        artifact::release_projects(log, context, &[self.uuid]).await;
        #[cfg(feature = "plus")]
        context.delete_index(log, self).await;

        Ok(())
    }

    pub fn into_json(
        self,
        conn: &mut DbConnection,
        github: GitHubLinking,
    ) -> Result<JsonProject, HttpError> {
        let query_organization = self.organization(conn)?;
        self.into_json_for_organization(conn, &query_organization, github)
    }

    pub fn into_json_for_organization(
        self,
        conn: &mut DbConnection,
        query_organization: &QueryOrganization,
        github: GitHubLinking,
    ) -> Result<JsonProject, HttpError> {
        let github_link = GitHubLink::get(conn, github, self.id)?;
        Ok(self.into_json_with_github_link(conn, query_organization, &github_link))
    }

    /// The project, with the link to GitHub that the caller has read for it.
    pub fn into_json_with_github_link(
        self,
        conn: &mut DbConnection,
        query_organization: &QueryOrganization,
        github_link: &GitHubLink,
    ) -> JsonProject {
        let Self {
            uuid,
            organization_id,
            name,
            slug,
            url,
            visibility,
            bmf_version,
            created,
            modified,
            ..
        } = self;
        assert_parentage(
            BencherResource::Organization,
            query_organization.id,
            BencherResource::Project,
            organization_id,
        );
        let claimed = query_organization.claimed_at(conn).ok();
        JsonProject {
            uuid,
            organization: query_organization.uuid,
            name,
            slug,
            url,
            github_link: github_link.status(),
            visibility,
            bmf_version,
            created,
            modified,
            claimed,
        }
    }
}

enum GetOrCreateProject {
    Existing(QueryProject),
    Inserted(QueryProject),
}

/// What comes before the number in a numbered name, cut so that any number fits after it.
fn numbered_name_base(project_name: &ResourceName) -> String {
    const ELLIPSIS: &str = "...";
    let number_len = usize::MAX.to_string().len() + " ()".len();
    let max_len = ResourceName::MAX_LEN - number_len;

    let name = project_name.as_ref();
    if name.len() <= max_len {
        return name.to_owned();
    }
    let (cut, _) = name.split_at(name.floor_char_boundary(max_len - ELLIPSIS.len()));
    format!("{cut}{ELLIPSIS}")
}

#[derive(Debug, Clone, diesel::Insertable)]
#[diesel(table_name = project_table)]
pub struct InsertProject {
    pub uuid: ProjectUuid,
    pub organization_id: OrganizationId,
    pub name: ResourceName,
    pub slug: ProjectSlug,
    pub url: Option<Url>,
    pub visibility: Visibility,
    pub bmf_version: BmfVersion,
    pub created: DateTime,
    pub modified: DateTime,
}

impl InsertProject {
    #[cfg(feature = "plus")]
    pub async fn rate_limit(
        context: &ApiContext,
        query_organization: &QueryOrganization,
    ) -> Result<(), HttpError> {
        Self::rate_limit_conn(
            auth_conn!(context),
            &context.rate_limiting,
            query_organization,
        )
    }

    #[cfg(feature = "plus")]
    pub fn rate_limit_conn(
        conn: &mut DbConnection,
        rate_limiting: &crate::context::RateLimiting,
        query_organization: &QueryOrganization,
    ) -> Result<(), HttpError> {
        use crate::context::RateLimitingError;

        let is_claimed = query_organization.is_claimed(conn)?;

        let resource = BencherResource::Project;
        let (start_time, end_time) = rate_limiting.window();
        // Include soft-deleted projects to prevent gaming rate limits via delete and recreate.
        let window_usage: u32 = schema::project::table
                .filter(schema::project::organization_id.eq(query_organization.id))
                .filter(schema::project::created.ge(start_time))
                .filter(schema::project::created.le(end_time))
                .count()
                .get_result::<i64>(conn)
                .map_err(resource_not_found_err!(Project, (query_organization, start_time, end_time)))?
                .try_into()
                .map_err(|e| {
                    issue_error(
                        "Failed to count creation",
                        &format!("Failed to count {resource} creation for organization ({uuid}) between {start_time} and {end_time}.", uuid = query_organization.uuid),
                    e
                    )}
                )?;

        rate_limiting.check_claimable_limit(
            is_claimed,
            window_usage,
            |rate_limit| RateLimitingError::Organization {
                organization: query_organization.clone(),
                resource,
                rate_limit,
            },
            |rate_limit| RateLimitingError::Organization {
                organization: query_organization.clone(),
                resource,
                rate_limit,
            },
        )
    }

    pub fn new(
        organization_id: OrganizationId,
        name: ResourceName,
        slug: ProjectSlug,
        url: Option<Url>,
        visibility: Option<Visibility>,
    ) -> Self {
        Self::new_inner(
            ProjectUuid::new(),
            organization_id,
            name,
            slug,
            url,
            visibility,
        )
    }

    fn new_inner(
        uuid: ProjectUuid,
        organization_id: OrganizationId,
        name: ResourceName,
        slug: ProjectSlug,
        url: Option<Url>,
        visibility: Option<Visibility>,
    ) -> Self {
        let timestamp = DateTime::now();
        Self {
            uuid,
            organization_id,
            name,
            slug,
            url,
            visibility: visibility.unwrap_or_default(),
            // Only a new project starts at version 1: `BmfVersion::default()` stays 0 for stored
            // job configs that predate the version.
            bmf_version: BmfVersion::V1,
            created: timestamp,
            modified: timestamp,
        }
    }

    pub fn into_query(self, id: ProjectId) -> QueryProject {
        let Self {
            uuid,
            organization_id,
            name,
            slug,
            url,
            visibility,
            bmf_version,
            created,
            modified,
        } = self;
        QueryProject {
            id,
            uuid,
            organization_id,
            name,
            slug,
            url,
            visibility,
            bmf_version,
            created,
            modified,
            deleted: None,
        }
    }

    pub fn from_json(
        conn: &mut DbConnection,
        organization: &QueryOrganization,
        project: JsonNewProject,
    ) -> Self {
        let JsonNewProject {
            name,
            slug,
            url,
            visibility,
        } = project;
        let slug = ok_slug!(conn, &name, slug, project, QueryProject);
        Self::new(organization.id, name, slug, url, visibility)
    }

    fn from_organization(
        query_organization: &QueryOrganization,
        name: ResourceName,
        slug: ProjectSlug,
    ) -> Self {
        Self::new_inner(
            query_organization.uuid.into(),
            query_organization.id,
            name,
            slug,
            None,
            None,
        )
    }
}

#[derive(Debug, Clone, diesel::AsChangeset)]
#[diesel(table_name = project_table)]
pub struct UpdateProject {
    pub name: Option<ResourceName>,
    pub slug: Option<ProjectSlug>,
    pub url: Option<Option<Url>>,
    pub visibility: Option<Visibility>,
    pub bmf_version: Option<BmfVersion>,
    pub modified: DateTime,
}

impl From<JsonUpdateProject> for UpdateProject {
    fn from(update: JsonUpdateProject) -> Self {
        match update {
            JsonUpdateProject::Patch(patch) => {
                let JsonProjectPatch {
                    name,
                    slug,
                    url,
                    visibility,
                    bmf_version,
                } = patch;
                Self {
                    name,
                    slug,
                    url: url.map(Some),
                    visibility,
                    bmf_version,
                    modified: DateTime::now(),
                }
            },
            JsonUpdateProject::Null(patch_url) => {
                let JsonProjectPatchNull {
                    name,
                    slug,
                    url: (),
                    visibility,
                    bmf_version,
                } = patch_url;
                Self {
                    name,
                    slug,
                    url: Some(None),
                    visibility,
                    bmf_version,
                    modified: DateTime::now(),
                }
            },
        }
    }
}

impl From<&InsertProject> for Organization {
    fn from(project: &InsertProject) -> Self {
        Self {
            id: project.organization_id.to_string(),
        }
    }
}

impl From<&QueryProject> for Organization {
    fn from(project: &QueryProject) -> Self {
        Self {
            id: project.organization_id.to_string(),
        }
    }
}

impl From<&QueryProject> for Project {
    fn from(project: &QueryProject) -> Self {
        Self {
            id: project.id.to_string(),
            organization_id: project.organization_id.to_string(),
        }
    }
}

#[cfg(test)]
mod tests {
    use diesel::{
        ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _, connection::SimpleConnection as _,
    };
    use diesel_migrations::MigrationHarness as _;

    use bencher_json::DateTime;

    use super::{ProjectId, QueryProject};
    use crate::{
        context::DbConnection,
        macros::sql::last_insert_rowid,
        schema,
        test_util::{create_base_entities, setup_test_db},
    };

    const URL_LENGTH_MIGRATION: &str = "20261223120000";

    // Kills a migration that keeps a URL too long to read, that counts its characters rather than
    // its bytes, or that clears the longest URL that reads.
    #[test]
    fn url_length_migration_clears_only_a_url_too_long_to_read() {
        let mut conn = setup_test_db();
        let base = create_base_entities(&mut conn);
        let project = schema::project::table.filter(schema::project::id.eq(base.project_id));

        let url = |path: String| format!("https://example.com/{path}");
        let path_len = bencher_json::Url::MAX_LEN - url(String::new()).len();
        for (stored, kept) in [
            (Some(url("a".repeat(path_len))), true),
            (Some(url("a".repeat(path_len + 1))), false),
            (Some(url("é".repeat(path_len))), false),
            (None, true),
        ] {
            revert_to_before_the_url_length_migration(&mut conn);
            diesel::update(project)
                .set(schema::project::url.eq(&stored))
                .execute(&mut conn)
                .unwrap();

            crate::run_migrations(&mut conn).unwrap();

            let read = project
                .select(schema::project::url)
                .first::<Option<bencher_json::Url>>(&mut conn)
                .unwrap()
                .map(String::from);
            assert_eq!(read, stored.filter(|_| kept));
        }
    }

    fn revert_to_before_the_url_length_migration(conn: &mut DbConnection) {
        conn.batch_execute("PRAGMA foreign_keys = OFF").unwrap();
        loop {
            let version = conn.revert_last_migration(crate::MIGRATIONS).unwrap();
            if version.to_string() == URL_LENGTH_MIGRATION {
                break;
            }
        }
        conn.batch_execute("PRAGMA foreign_keys = ON").unwrap();
    }

    // Kills a project URL check that lets a scheme other than http or https through, or that
    // refuses a web URL or no URL at all.
    #[test]
    fn is_web_url_takes_only_http_and_https() {
        QueryProject::is_web_url(None).expect("No URL is refused");
        for url in ["http://example.com", "https://example.com/path"] {
            let url: bencher_json::Url = url.parse().expect("Invalid URL");
            assert!(QueryProject::is_web_url(Some(&url)).is_ok(), "{url}");
        }
        for url in [
            "javascript:alert(document.domain)",
            "data:text/html,<script>alert(document.domain)</script>",
            "ftp://example.com",
            "file:///etc/passwd",
        ] {
            let url: bencher_json::Url = url.parse().expect("Invalid URL");
            let err = QueryProject::is_web_url(Some(&url)).expect_err("A non-web URL is accepted");
            assert_eq!(
                err.status_code,
                dropshot::ClientErrorStatusCode::BAD_REQUEST,
                "{url}"
            );
        }
    }

    #[test]
    fn last_insert_rowid_returns_project_id() {
        let mut conn = setup_test_db();
        let base = create_base_entities(&mut conn);
        let uuid = "00000000-0000-0000-0000-000000000010";

        let (rowid, select_id) = conn
            .immediate_transaction(|conn| {
                diesel::insert_into(schema::project::table)
                    .values((
                        schema::project::uuid.eq(uuid),
                        schema::project::organization_id.eq(base.organization_id),
                        schema::project::name.eq("Project 1"),
                        schema::project::slug.eq("project-1"),
                        schema::project::visibility.eq(0),
                        schema::project::created.eq(DateTime::TEST),
                        schema::project::modified.eq(DateTime::TEST),
                    ))
                    .execute(conn)?;

                let rowid = diesel::select(last_insert_rowid()).get_result::<ProjectId>(conn)?;
                let select_id: ProjectId = schema::project::table
                    .filter(schema::project::uuid.eq(uuid))
                    .select(schema::project::id)
                    .first(conn)?;

                diesel::QueryResult::Ok((rowid, select_id))
            })
            .expect("Transaction failed");

        assert_eq!(rowid, select_id);
    }

    #[test]
    fn last_insert_rowid_matches_second_project() {
        let mut conn = setup_test_db();
        let base = create_base_entities(&mut conn);

        // Insert first
        diesel::insert_into(schema::project::table)
            .values((
                schema::project::uuid.eq("00000000-0000-0000-0000-000000000010"),
                schema::project::organization_id.eq(base.organization_id),
                schema::project::name.eq("Project 1"),
                schema::project::slug.eq("project-1"),
                schema::project::visibility.eq(0),
                schema::project::created.eq(DateTime::TEST),
                schema::project::modified.eq(DateTime::TEST),
            ))
            .execute(&mut conn)
            .expect("Failed to insert first project");

        // Insert second + verify
        let second_uuid = "00000000-0000-0000-0000-000000000011";
        let (rowid, select_id) = conn
            .immediate_transaction(|conn| {
                diesel::insert_into(schema::project::table)
                    .values((
                        schema::project::uuid.eq(second_uuid),
                        schema::project::organization_id.eq(base.organization_id),
                        schema::project::name.eq("Project 2"),
                        schema::project::slug.eq("project-2"),
                        schema::project::visibility.eq(0),
                        schema::project::created.eq(DateTime::TEST),
                        schema::project::modified.eq(DateTime::TEST),
                    ))
                    .execute(conn)?;

                let rowid = diesel::select(last_insert_rowid()).get_result::<ProjectId>(conn)?;
                let select_id: ProjectId = schema::project::table
                    .filter(schema::project::uuid.eq(second_uuid))
                    .select(schema::project::id)
                    .first(conn)?;

                diesel::QueryResult::Ok((rowid, select_id))
            })
            .expect("Transaction failed");

        assert_eq!(rowid, select_id);

        let first_id: ProjectId = schema::project::table
            .filter(schema::project::uuid.eq("00000000-0000-0000-0000-000000000010"))
            .select(schema::project::id)
            .first(&mut conn)
            .expect("Failed to get first project id");
        assert_ne!(rowid, first_id);
    }

    /// The name of a project that a run makes.
    mod unique_name {
        use std::collections::HashSet;

        use bencher_json::{DateTime, ResourceName};
        use diesel::{ExpressionMethods as _, RunQueryDsl as _};
        use hegel::{Generator as _, TestCase, generators as gs};

        use crate::{
            context::DbConnection,
            macros::sql::last_insert_rowid,
            model::{organization::OrganizationId, project::QueryProject},
            schema,
            test_util::{create_base_entities, setup_test_db},
        };

        /// The most bytes a character boundary can cost a cut name.
        const MAX_CHAR_LEN: usize = 4;

        fn create_organization(conn: &mut DbConnection) -> OrganizationId {
            diesel::insert_into(schema::organization::table)
                .values((
                    schema::organization::uuid.eq(uuid()),
                    schema::organization::name.eq("Other Org"),
                    schema::organization::slug.eq("other-org"),
                    schema::organization::created.eq(DateTime::TEST),
                    schema::organization::modified.eq(DateTime::TEST),
                ))
                .execute(conn)
                .expect("Failed to insert organization");
            diesel::select(last_insert_rowid())
                .get_result(conn)
                .expect("Failed to get organization id")
        }

        fn create_project(
            conn: &mut DbConnection,
            organization_id: OrganizationId,
            name: &ResourceName,
            deleted: bool,
        ) {
            diesel::insert_into(schema::project::table)
                .values((
                    schema::project::uuid.eq(uuid()),
                    schema::project::organization_id.eq(organization_id),
                    schema::project::name.eq(name),
                    schema::project::slug.eq(uuid()),
                    schema::project::visibility.eq(0),
                    schema::project::created.eq(DateTime::TEST),
                    schema::project::modified.eq(DateTime::TEST),
                    schema::project::deleted.eq(deleted.then_some(DateTime::TEST)),
                ))
                .execute(conn)
                .expect("Failed to insert project");
        }

        fn uuid() -> String {
            uuid::Uuid::new_v4().to_string()
        }

        /// Short names that collide, names around the length that is cut, and names of
        /// characters that take 2 and 3 bytes.
        fn repositories() -> impl gs::PrintableGenerator<String> {
            hegel::one_of!(
                gs::from_regex(r"[xX][_% ]?[yY]?( \((old|0?[0-9]|1[0-2])\))?").fullmatch(true),
                gs::from_regex("[a(][a_%.() ]{36,62}[a)]").fullmatch(true),
                gs::from_regex("[a\u{e9}\u{57fa}]{10,32}").fullmatch(true),
            )
            .filter(|name| name.parse::<ResourceName>().is_ok())
        }

        /// Names that other projects hold: mostly the repository's, with something after it.
        fn neighbors(repository: &str) -> impl gs::PrintableGenerator<String> {
            const SUFFIXES: [&str; 8] = [
                "", " (old)", " (0)", " (01)", " ()", " (1) (1)", "(1)", MAX_NUMBER,
            ];
            let numbered = repository.to_owned();
            let suffixed = repository.to_owned();
            hegel::one_of!(
                gs::integers::<usize>()
                    .min_value(1)
                    .max_value(12)
                    .map(move |number| format!("{numbered} ({number})")),
                gs::sampled_from(SUFFIXES.to_vec())
                    .map(move |suffix| format!("{suffixed}{suffix}")),
                repositories(),
            )
            .filter(|name| name.parse::<ResourceName>().is_ok())
        }

        const MAX_NUMBER: &str = " (18446744073709551615)";

        // The cases are, in order: more than 9 numbered names; names that a `LIKE` pattern
        // would take as wildcards; a bracketed word; a name that is cut, in ASCII and where the
        // cut is inside a character; a free name whose numbered name is taken; the highest number
        // there is; and a deleted project.
        #[hegel::standalone_function]
        #[hegel::explicit_test_case(repository = "x".to_owned(), others = Vec::<String>::new(), deleted = false, runs = 12_usize)]
        #[hegel::explicit_test_case(repository = "x_y".to_owned(), others = Vec::<String>::new(), deleted = false, runs = 3_usize)]
        #[hegel::explicit_test_case(repository = "x%".to_owned(), others = Vec::<String>::new(), deleted = false, runs = 3_usize)]
        #[hegel::explicit_test_case(repository = "x".to_owned(), others = vec!["x".to_owned(), "x (old)".to_owned()], deleted = false, runs = 1_usize)]
        #[hegel::explicit_test_case(repository = "a".repeat(42), others = Vec::<String>::new(), deleted = false, runs = 3_usize)]
        #[hegel::explicit_test_case(repository = "a".repeat(64), others = Vec::<String>::new(), deleted = false, runs = 3_usize)]
        #[hegel::explicit_test_case(repository = "\u{57fa}".repeat(21), others = Vec::<String>::new(), deleted = false, runs = 3_usize)]
        #[hegel::explicit_test_case(repository = "x".to_owned(), others = vec!["x (1)".to_owned()], deleted = false, runs = 1_usize)]
        #[hegel::explicit_test_case(repository = "x".to_owned(), others = vec!["x".to_owned(), format!("x{MAX_NUMBER}")], deleted = false, runs = 1_usize)]
        #[hegel::explicit_test_case(repository = "x".to_owned(), others = vec!["x".to_owned()], deleted = true, runs = 1_usize)]
        fn names_each_run_s_project(
            tc: TestCase,
            conn: &mut DbConnection,
            organization_id: OrganizationId,
            elsewhere: OrganizationId,
        ) {
            let repository = tc.draw(repositories());
            let others = tc.draw(gs::vecs(neighbors(&repository)).max_size(12));
            let deleted = tc.draw(gs::booleans());
            let runs = tc.draw(gs::integers::<usize>().min_value(1).max_value(12));

            diesel::delete(schema::project::table)
                .execute(conn)
                .expect("Failed to delete the projects");
            let repository: ResourceName = repository.parse().expect("Invalid name");
            create_project(conn, elsewhere, &repository, false);
            let mut held = HashSet::new();
            for other in others {
                let other: ResourceName = other.parse().expect("Invalid name");
                if held.insert(other.clone()) {
                    create_project(conn, organization_id, &other, deleted);
                }
            }

            for _ in 0..runs {
                let name = QueryProject::unique_name(conn, organization_id, repository.clone())
                    .unwrap_or_else(|e| panic!("No name for {repository} beside {held:?}: {e:?}"));
                assert!(!held.contains(&name), "{name} is taken: {held:?}");
                if held.contains(&repository) {
                    assert_numbered(&name, &repository, &held);
                } else {
                    assert_eq!(name, repository);
                }
                create_project(conn, organization_id, &name, false);
                held.insert(name);
            }
        }

        /// The name is the repository's, cut only as far as a number needs, with the first
        /// number that is free.
        fn assert_numbered(
            name: &ResourceName,
            repository: &ResourceName,
            held: &HashSet<ResourceName>,
        ) {
            let (base, number) = name
                .as_ref()
                .strip_suffix(')')
                .and_then(|name| name.rsplit_once(" ("))
                .unwrap_or_else(|| panic!("{name} has no number"));
            let number: usize = number.parse().expect("Invalid number");
            for earlier in 1..number {
                let earlier = format!("{base} ({earlier})").parse().expect("Invalid name");
                assert!(held.contains(&earlier), "{earlier} is free, not {name}");
            }

            if base != repository.as_ref() {
                let cut = base
                    .strip_suffix("...")
                    .unwrap_or_else(|| panic!("{name} is not of {repository}"));
                assert!(repository.as_ref().starts_with(cut), "{name}");
                let longest = format!("{base} ({})", usize::MAX);
                assert!(
                    longest.len() + MAX_CHAR_LEN > ResourceName::MAX_LEN,
                    "{name} is cut too short"
                );
            }
        }

        #[test]
        fn property_each_run_s_project_gets_a_free_name() {
            let mut conn = setup_test_db();
            let organization_id = create_base_entities(&mut conn).organization_id;
            let elsewhere = create_organization(&mut conn);
            names_each_run_s_project(&mut conn, organization_id, elsewhere);
        }
    }

    /// Who may reach a project, and the status of each refusal, against the documented rules.
    #[cfg(feature = "plus")]
    mod access {
        use std::sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        };

        use bencher_json::{DateTime, ProjectUuid, ResourceId, project::Visibility};
        use bencher_rbac::{
            init_rbac,
            organization::Role as OrgRole,
            project::{Permission, Role as ProjRole},
        };
        use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};
        use dropshot::{ClientErrorStatusCode, ErrorStatusCode, HttpError};
        use hegel::{TestCase, generators as gs};
        use oso::{Oso, PolarClass};

        use crate::{
            context::{DbConnection, RateLimiting, Rbac},
            macros::sql::last_insert_rowid,
            model::{
                organization::OrganizationId,
                project::{ProjectId, QueryProject, ci_access::CiAccessId, key::ProjectKeyId},
                user::{
                    QueryUser, UserId,
                    actor::{ApiActor, CiActor, ProjectKeyActor},
                    auth::AuthUser,
                    public::PublicUser,
                },
            },
            schema,
            test_util::setup_test_db,
        };

        const PERMISSIONS: [Permission; 9] = [
            Permission::View,
            Permission::Create,
            Permission::Edit,
            Permission::Delete,
            Permission::Manage,
            Permission::ViewRole,
            Permission::CreateRole,
            Permission::EditRole,
            Permission::DeleteRole,
        ];

        /// Organization `A` owns a public and a private project; organization `B` owns one
        /// more, whose key is the key of another project.
        struct World {
            rbac: Rbac,
            rate_limiting: RateLimiting,
            organizations: [OrganizationId; 2],
            /// The public and the private project of `A`, then `B`'s.
            projects: [(ProjectId, ProjectUuid); 3],
            users: u32,
        }

        #[derive(Debug, Clone)]
        enum Actor {
            Anonymous,
            User(Standing),
            /// A project key, for the project asked about or for another.
            Key {
                own: bool,
            },
            /// A job in CI, whose access is to the project asked about or to another.
            Ci {
                own: bool,
            },
        }

        /// A user's roles: in `A`, in each of `A`'s projects, and the leader of `B` or not.
        #[derive(Debug, Clone)]
        struct Standing {
            admin: bool,
            organization: Option<OrgRole>,
            projects: [Option<ProjRole>; 2],
            leads_b: bool,
        }

        /// How a project is reached: by any actor for a permission, by any actor to view it
        /// as the public may, or by a signed-in user for a permission.
        #[derive(Debug, Clone, Copy)]
        enum Entry {
            Actor(Permission),
            Public,
            User(Permission),
        }

        #[derive(Debug, PartialEq, Eq)]
        enum Outcome {
            Allowed,
            Refused(ErrorStatusCode),
        }

        impl Standing {
            /// A user with no role anywhere.
            const NONE: Self = Self {
                admin: false,
                organization: None,
                projects: [None, None],
                leads_b: false,
            };

            /// The project rules, restated from `bencher.polar`, which is their spec (the
            /// Viewer and Developer roles cannot be assigned through the API yet): an admin or
            /// the leader of the owning organization may do anything; otherwise a viewer views
            /// the project and its roles, a developer also creates, edits, and deletes, and a
            /// maintainer also manages the project and its roles.
            fn may(&self, project: usize, permission: Permission) -> bool {
                let rank = |role: ProjRole| match role {
                    ProjRole::Viewer => 1,
                    ProjRole::Developer => 2,
                    ProjRole::Maintainer => 3,
                };
                let needed = match permission {
                    Permission::View | Permission::ViewRole => 1,
                    Permission::Create | Permission::Edit | Permission::Delete => 2,
                    Permission::Manage
                    | Permission::CreateRole
                    | Permission::EditRole
                    | Permission::DeleteRole => 3,
                };
                self.admin
                    || matches!(self.organization, Some(OrgRole::Leader))
                    || self.projects[project].is_some_and(|role| rank(role) >= needed)
            }
        }

        /// What the rules answer: a user may do what `Standing::may` allows; a project key
        /// passes any permission on its own project and none on another (the endpoints that need
        /// Manage take a signed-in user, so a key never reaches them); a job in CI reaches its own
        /// project alone, where the public may view it, and has no permission on any; the public
        /// may only view a public project. A refusal is 404 for a private project, so its existence stays
        /// hidden, 401 for a public one asked anonymously, and 403 otherwise.
        fn expected(actor: &Actor, entry: Entry, project: usize) -> Outcome {
            let public = project == 0;
            let allowed = match (actor, entry) {
                (Actor::Anonymous | Actor::Ci { .. }, Entry::Actor(_) | Entry::User(_)) => false,
                (Actor::Anonymous, Entry::Public) => public,
                (Actor::User(standing), Entry::Actor(permission) | Entry::User(permission)) => {
                    standing.may(project, permission)
                },
                (Actor::User(standing), Entry::Public) => {
                    public || standing.may(project, Permission::View)
                },
                (Actor::Key { own }, _) | (Actor::Ci { own }, Entry::Public) => *own,
            };
            if allowed {
                Outcome::Allowed
            } else if !public {
                Outcome::Refused(ClientErrorStatusCode::NOT_FOUND.into())
            } else if matches!(actor, Actor::Anonymous) {
                Outcome::Refused(ClientErrorStatusCode::UNAUTHORIZED.into())
            } else {
                Outcome::Refused(ClientErrorStatusCode::FORBIDDEN.into())
            }
        }

        impl World {
            fn new(conn: &mut DbConnection) -> Self {
                let organizations = ["a", "b"].map(|slug| {
                    diesel::insert_into(schema::organization::table)
                        .values((
                            schema::organization::uuid.eq(uuid()),
                            schema::organization::name.eq(slug),
                            schema::organization::slug.eq(slug),
                            schema::organization::created.eq(DateTime::TEST),
                            schema::organization::modified.eq(DateTime::TEST),
                        ))
                        .execute(conn)
                        .unwrap();
                    diesel::select(last_insert_rowid())
                        .get_result::<OrganizationId>(conn)
                        .unwrap()
                });
                let projects = [
                    ("a-public", organizations[0], Visibility::Public),
                    ("a-private", organizations[0], Visibility::Private),
                    ("b-public", organizations[1], Visibility::Public),
                ]
                .map(|(slug, organization_id, visibility)| {
                    let project_uuid = uuid();
                    diesel::insert_into(schema::project::table)
                        .values((
                            schema::project::uuid.eq(&project_uuid),
                            schema::project::organization_id.eq(organization_id),
                            schema::project::name.eq(slug),
                            schema::project::slug.eq(slug),
                            schema::project::visibility.eq(visibility),
                            schema::project::created.eq(DateTime::TEST),
                            schema::project::modified.eq(DateTime::TEST),
                        ))
                        .execute(conn)
                        .unwrap();
                    let id = diesel::select(last_insert_rowid())
                        .get_result::<ProjectId>(conn)
                        .unwrap();
                    (id, project_uuid.parse().unwrap())
                });
                Self {
                    rbac: init_rbac().unwrap().into(),
                    rate_limiting: RateLimiting::max(),
                    organizations,
                    projects,
                    users: 0,
                }
            }

            /// A signed-in user with `standing`, loaded as a request would load them.
            fn user(&mut self, conn: &mut DbConnection, standing: &Standing) -> AuthUser {
                self.users += 1;
                let n = self.users;
                diesel::insert_into(schema::user::table)
                    .values((
                        schema::user::uuid.eq(uuid()),
                        schema::user::name.eq(format!("User {n}")),
                        schema::user::slug.eq(format!("user-{n}")),
                        schema::user::email.eq(format!("user-{n}@example.com")),
                        schema::user::time_zone.eq("UTC"),
                        schema::user::digest.eq(0),
                        schema::user::digest_hour.eq(0),
                        schema::user::digest_through.eq(0i64),
                        schema::user::usage_alert.eq(0),
                        schema::user::admin.eq(standing.admin),
                        schema::user::locked.eq(false),
                        schema::user::created.eq(DateTime::TEST),
                        schema::user::modified.eq(DateTime::TEST),
                    ))
                    .execute(conn)
                    .unwrap();
                let user_id = diesel::select(last_insert_rowid())
                    .get_result::<UserId>(conn)
                    .unwrap();
                let organization_roles = [
                    (self.organizations[0], standing.organization),
                    (
                        self.organizations[1],
                        standing.leads_b.then_some(OrgRole::Leader),
                    ),
                ];
                for (organization_id, role) in organization_roles {
                    if let Some(role) = role {
                        diesel::insert_into(schema::organization_role::table)
                            .values((
                                schema::organization_role::user_id.eq(user_id),
                                schema::organization_role::organization_id.eq(organization_id),
                                schema::organization_role::role.eq(role.to_string()),
                                schema::organization_role::created.eq(DateTime::TEST),
                                schema::organization_role::modified.eq(DateTime::TEST),
                            ))
                            .execute(conn)
                            .unwrap();
                    }
                }
                for ((project_id, _), role) in self.projects.iter().zip(standing.projects) {
                    if let Some(role) = role {
                        diesel::insert_into(schema::project_role::table)
                            .values((
                                schema::project_role::user_id.eq(user_id),
                                schema::project_role::project_id.eq(project_id),
                                schema::project_role::role.eq(role.to_string()),
                                schema::project_role::created.eq(DateTime::TEST),
                                schema::project_role::modified.eq(DateTime::TEST),
                            ))
                            .execute(conn)
                            .unwrap();
                    }
                }
                let query_user = schema::user::table
                    .filter(schema::user::id.eq(user_id))
                    .first::<QueryUser>(conn)
                    .unwrap();
                AuthUser::load(conn, query_user).unwrap()
            }

            /// What `entry` to `project` answers `actor`.
            fn reach(
                &mut self,
                conn: &mut DbConnection,
                actor: &Actor,
                entry: Entry,
                project: usize,
            ) -> Outcome {
                let (project_id, project_uuid) = self.projects[project];
                let auth_user = match actor {
                    Actor::User(standing) => Some(self.user(conn, standing)),
                    Actor::Anonymous | Actor::Key { .. } | Actor::Ci { .. } => None,
                };
                let api_actor = match (actor, &auth_user) {
                    (Actor::User(_), Some(auth_user)) => {
                        ApiActor::Public(PublicUser::Auth(Box::new(auth_user.clone())))
                    },
                    (Actor::Key { own }, _) => ApiActor::ProjectKey(ProjectKeyActor {
                        key_id: ProjectKeyId::default(),
                        project_id: if *own { project_id } else { self.projects[2].0 },
                    }),
                    (Actor::Ci { own }, _) => ApiActor::Ci(CiActor {
                        access_id: CiAccessId::default(),
                        project_id: if *own { project_id } else { self.projects[2].0 },
                        repository: "octo-cat/hello-world".parse().unwrap(),
                        pull_request: None,
                    }),
                    _ => ApiActor::Public(PublicUser::Public(None)),
                };
                match self.ask(conn, project_uuid, &api_actor, auth_user.as_ref(), entry) {
                    Ok(query_project) => {
                        assert_eq!(query_project.id, project_id);
                        Outcome::Allowed
                    },
                    Err(HttpError { status_code, .. }) => Outcome::Refused(status_code),
                }
            }

            fn ask(
                &self,
                conn: &mut DbConnection,
                project: ProjectUuid,
                api_actor: &ApiActor,
                auth_user: Option<&AuthUser>,
                entry: Entry,
            ) -> Result<QueryProject, HttpError> {
                let resource = ResourceId::Uuid(project);
                match entry {
                    Entry::Actor(permission) => QueryProject::is_allowed_actor_auth(
                        conn,
                        &self.rbac,
                        &self.rate_limiting,
                        &resource,
                        api_actor,
                        permission,
                    ),
                    Entry::Public => QueryProject::is_allowed_actor_pub(
                        conn,
                        &self.rbac,
                        &self.rate_limiting,
                        &resource,
                        api_actor,
                    ),
                    Entry::User(permission) => QueryProject::is_allowed(
                        conn,
                        &self.rbac,
                        &resource,
                        auth_user.unwrap(),
                        permission,
                    ),
                }
            }
        }

        fn uuid() -> String {
            uuid::Uuid::new_v4().to_string()
        }

        /// Counts the checks of a user's roles, each of which it refuses.
        #[derive(Clone, Default)]
        struct Checks(Arc<AtomicUsize>);

        impl PolarClass for Checks {}

        impl Checks {
            fn rbac(&self) -> Rbac {
                let mut oso = Oso::new();
                oso.register_class(
                    Self::get_polar_class_builder()
                        .add_method("refuse", |checks: &Self| {
                            checks.0.fetch_add(1, Ordering::Relaxed);
                            false
                        })
                        .build(),
                )
                .unwrap();
                oso.register_constant(self.clone(), "checks").unwrap();
                oso.load_str("allow(_actor, _action, _resource) if checks.refuse();")
                    .unwrap();
                oso.into()
            }

            fn take(&self) -> usize {
                self.0.swap(0, Ordering::Relaxed)
            }
        }

        // Kills a lookup that answers for a missing project before it checks the user's roles,
        // since the time that the check takes then tells a private project from a missing one.
        #[test]
        fn a_missing_project_takes_the_role_checks_of_a_private_one() {
            let mut conn = setup_test_db();
            let mut world = World::new(&mut conn);
            let auth_user = world.user(&mut conn, &Standing::NONE);
            let api_actor = ApiActor::from(auth_user.clone());
            let checks = Checks::default();
            world.rbac = checks.rbac();
            let (_, private) = world.projects[1];

            for project in [private, ProjectUuid::new()] {
                for entry in [
                    Entry::Actor(Permission::Edit),
                    Entry::Public,
                    Entry::User(Permission::Edit),
                ] {
                    world
                        .ask(&mut conn, project, &api_actor, Some(&auth_user), entry)
                        .unwrap_err();
                    assert_eq!(checks.take(), 1, "{entry:?} to {project}");
                }
                QueryProject::is_allowed_view(
                    &mut conn,
                    &world.rbac,
                    &ResourceId::Uuid(project),
                    &auth_user,
                )
                .unwrap_err();
                assert_eq!(checks.take(), 1, "a view of {project}");
            }
        }

        #[hegel::composite]
        fn actors(tc: &TestCase) -> Actor {
            let org_role = gs::optional(gs::sampled_from(vec![OrgRole::Member, OrgRole::Leader]));
            let proj_role = || {
                gs::optional(gs::sampled_from(vec![
                    ProjRole::Viewer,
                    ProjRole::Developer,
                    ProjRole::Maintainer,
                ]))
            };
            match tc.draw_named("kind", gs::integers::<u8>().max_value(3)) {
                0 => Actor::Anonymous,
                1 => Actor::User(Standing {
                    admin: tc.draw_named("admin", gs::booleans()),
                    organization: tc.draw_named("organization", org_role),
                    projects: [
                        tc.draw_named("public_role", proj_role()),
                        tc.draw_named("private_role", proj_role()),
                    ],
                    leads_b: tc.draw_named("leads_b", gs::booleans()),
                }),
                2 => Actor::Key {
                    own: tc.draw_named("own", gs::booleans()),
                },
                _ => Actor::Ci {
                    own: tc.draw_named("own", gs::booleans()),
                },
            }
        }

        #[hegel::composite]
        fn entries(tc: &TestCase, actor: Actor) -> Entry {
            let permission = tc.draw_named("permission", gs::sampled_from(PERMISSIONS.to_vec()));
            let signed_in = matches!(actor, Actor::User(_));
            match tc.draw_named("entry", gs::integers::<u8>().max_value(2)) {
                0 => Entry::Actor(permission),
                1 => Entry::Public,
                _ if signed_in => Entry::User(permission),
                _ => Entry::Actor(permission),
            }
        }

        // The cells HTTP tests pinned: another project's key, or a user with no role, reading,
        // creating, or editing in a public project is forbidden, and in a private one finds
        // nothing; the public reads a public project and is asked to sign in for more; a user
        // with no role reads a public project as the public does and finds no private one. A job in
        // CI reads its own project, changes nothing there, and reads no other, also a public one.
        #[hegel::standalone_function]
        #[hegel::explicit_test_case(actor = Actor::Ci { own: true }, entry = Entry::Public, project = 1_usize)]
        #[hegel::explicit_test_case(actor = Actor::Ci { own: true }, entry = Entry::Actor(Permission::View), project = 0_usize)]
        #[hegel::explicit_test_case(actor = Actor::Ci { own: true }, entry = Entry::Actor(Permission::Create), project = 1_usize)]
        #[hegel::explicit_test_case(actor = Actor::Ci { own: false }, entry = Entry::Public, project = 0_usize)]
        #[hegel::explicit_test_case(actor = Actor::Ci { own: false }, entry = Entry::Public, project = 1_usize)]
        #[hegel::explicit_test_case(actor = Actor::Key { own: false }, entry = Entry::Public, project = 0_usize)]
        #[hegel::explicit_test_case(actor = Actor::Key { own: false }, entry = Entry::Public, project = 1_usize)]
        #[hegel::explicit_test_case(actor = Actor::Key { own: false }, entry = Entry::Actor(Permission::Create), project = 0_usize)]
        #[hegel::explicit_test_case(actor = Actor::Key { own: false }, entry = Entry::Actor(Permission::Create), project = 1_usize)]
        #[hegel::explicit_test_case(actor = Actor::Anonymous, entry = Entry::Actor(Permission::View), project = 0_usize)]
        #[hegel::explicit_test_case(actor = Actor::Anonymous, entry = Entry::Public, project = 1_usize)]
        #[hegel::explicit_test_case(actor = Actor::User(Standing::NONE), entry = Entry::User(Permission::Edit), project = 0_usize)]
        #[hegel::explicit_test_case(actor = Actor::User(Standing::NONE), entry = Entry::User(Permission::Edit), project = 1_usize)]
        #[hegel::explicit_test_case(actor = Actor::User(Standing::NONE), entry = Entry::Actor(Permission::Create), project = 0_usize)]
        #[hegel::explicit_test_case(actor = Actor::User(Standing::NONE), entry = Entry::Actor(Permission::Create), project = 1_usize)]
        #[hegel::explicit_test_case(actor = Actor::User(Standing::NONE), entry = Entry::Public, project = 0_usize)]
        #[hegel::explicit_test_case(actor = Actor::User(Standing::NONE), entry = Entry::Public, project = 1_usize)]
        fn reaches_as_documented(tc: TestCase, conn: &mut DbConnection, world: &mut World) {
            let actor = tc.draw(actors());
            let entry = tc.draw(entries(actor.clone()));
            let project = tc.draw(gs::integers::<usize>().max_value(1));
            assert_eq!(
                world.reach(conn, &actor, entry, project),
                expected(&actor, entry, project),
                "{entry:?} to project {project} as {actor:?}"
            );
        }

        #[test]
        fn property_project_access_answers_as_documented() {
            let mut conn = setup_test_db();
            let mut world = World::new(&mut conn);
            reaches_as_documented(&mut conn, &mut world);
        }
    }
}

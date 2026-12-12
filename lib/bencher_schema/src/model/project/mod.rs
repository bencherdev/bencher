use std::{string::ToString as _, sync::LazyLock};

use bencher_json::{
    BmfVersion, DateTime, JsonNewProject, JsonProject, ProjectResourceId, ProjectSlug, ProjectUuid,
    ResourceName, Url,
    project::{JsonProjectPatch, JsonProjectPatchNull, JsonUpdateProject, ProjectRole, Visibility},
};
use bencher_rbac::{Organization, Project, project::Permission};
use diesel::{
    BoolExpressionMethods as _, ExpressionMethods as _, OptionalExtension as _, QueryDsl as _,
    RunQueryDsl as _, TextExpressionMethods as _,
};
use dropshot::HttpError;
use project_role::InsertProjectRole;
use regex::Regex;
use slog::Logger;

use crate::{
    ApiContext, auth_conn,
    context::{DbConnection, Rbac},
    error::{
        BencherResource, InsertRefusal, ProjectAuthState, assert_parentage, bad_request_error,
        forbidden_error, issue_error, resource_conflict_err, resource_conflict_error,
        resource_not_found_err, unauthorized_error,
    },
    macros::{
        fn_get::{fn_from_uuid, fn_get, fn_get_uuid},
        resource_id::{fn_eq_resource_id, fn_from_resource_id},
        slug::ok_slug,
        sql::last_insert_rowid,
    },
    model::{
        organization::{GetOrInsertOrganization, QueryOrganization},
        user::{UserId, actor::ApiActor, auth::AuthUser, public::PublicUser},
    },
    schema::{self, project as project_table},
    write_conn, write_transaction,
};

use super::organization::OrganizationId;
use github_link::{GitHubLink, GitHubLinking};

pub mod benchmark;
pub mod branch;
pub mod commit;
pub mod github_link;
pub mod key;
#[cfg(feature = "plus")]
pub mod linked_repository;
pub mod measure;
pub mod metric;
pub mod plot;
pub mod project_role;
pub mod report;
pub mod series;
pub mod testbed;
pub mod threshold;
pub mod variant;

crate::macros::typed_id::typed_id!(ProjectId);

#[expect(clippy::expect_used, reason = "valid constant regex")]
static UNIQUE_SUFFIX: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\((\d+)\)$").expect("Failed to create regex for unique project suffix")
});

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

        let http_error = match query_project {
            Ok(project) => return Ok(project),
            Err(e) => e,
        };

        let project_slug = match project.clone() {
            ProjectResourceId::Uuid(_) => return Err(http_error),
            ProjectResourceId::Slug(slug) => slug,
        };

        Self::get_or_create_inner(log, context, public_user, project_name_fn, project_slug).await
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
                // The choice was either to relax the schema constraint to allow duplicate project names
                // or to append a number to the project name to ensure uniqueness.
                let name =
                    Self::unique_name(log, context, &query_organization, project_name).await?;
                let insert_project =
                    InsertProject::new(query_organization.id, name, project_slug, None, None);
                // If the user is authenticated, then we may have created a new personal organization for them.
                // If so then we need to reload the permissions.
                // This is unlikely to be the case going forward, but it is needed for backwards compatibility.
                let auth_user = auth_user.reload(auth_conn!(context))?;
                Self::get_or_create_with_slug(
                    log,
                    context,
                    &auth_user,
                    &query_organization,
                    insert_project,
                )
                .await
            },
        }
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
                return Err(InsertRefusal::Refused(unauthorized_error(format!(
                    "This project ({project_slug}) has already been claimed. Provide a valid API token (`--token`) or project key (`--key`) to authenticate."
                ))));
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

    async fn unique_name(
        log: &Logger,
        context: &ApiContext,
        query_organization: &QueryOrganization,
        project_name: ResourceName,
    ) -> Result<ResourceName, HttpError> {
        // ` (_)`
        const SPACE_PAREN_LEN: usize = 3;
        let max_name_len = ResourceName::MAX_LEN - usize::MAX.to_string().len() - SPACE_PAREN_LEN;

        // This needs to happen before we escape the project name
        // so we check the possibly truncated name for originality
        let name_str = if project_name.as_ref().len() > max_name_len {
            const ELLIPSES_LEN: usize = 3;
            // The max length for a `usize` is 20 characters,
            // so we don't have to worry about the number suffix being too long.
            let name = project_name
                .as_ref()
                .chars()
                .take(max_name_len - ELLIPSES_LEN)
                .chain(".".repeat(ELLIPSES_LEN).chars())
                .collect::<String>();
            slog::debug!(log, "Truncated project name: {name}");
            name
        } else {
            project_name.to_string()
        };

        // Escape the project name for use in a LIKE pattern
        // https://www.sqlite.org/lang_expr.html#the_like_glob_regexp_match_and_extract_operators
        let escaped_name = name_str.replace('%', r"\%").replace('_', r"\_");
        // Create a regex pattern to match the original project name or any subsequent projects with the same name
        let pattern = format!("{escaped_name} (%)");
        slog::debug!(log, "LIKE pattern: {pattern}");

        // Include soft-deleted projects to avoid name collisions if they are restored.
        let Ok(highest_name) = schema::project::table
            .filter(schema::project::organization_id.eq(query_organization.id))
            .filter(
                schema::project::name
                    .eq(&project_name)
                    .or(schema::project::name.like(&pattern)),
            )
            .select(schema::project::name)
            .order(schema::project::name.desc())
            .first::<ResourceName>(auth_conn!(context))
        else {
            // The project name is already unique
            slog::debug!(log, "Project name is unique: {project_name}");
            return Ok(project_name);
        };

        let next_number = if highest_name == project_name {
            slog::debug!(log, "First project name duplicate: {highest_name}");
            1
        } else if let Some(caps) = UNIQUE_SUFFIX.captures(highest_name.as_ref()) {
            let last_number: usize = caps
                .get(1)
                .and_then(|m| m.as_str().parse().ok())
                .ok_or_else(|| {
                    issue_error(
                        "Failed to parse project number",
                        &format!("Failed to parse number from project ({highest_name})"),
                        highest_name,
                    )
                })?;
            slog::debug!(log, "Multiple project name duplicates: {last_number}");
            last_number + 1
        } else {
            return Err(issue_error(
                "Failed to create new project number",
                &format!(
                    "Failed to create new number for project ({project_name}) with highest project ({highest_name})"
                ),
                highest_name,
            ));
        };

        let name_with_suffix = format!("{name_str} ({next_number})");
        slog::debug!(log, "Unique project name: {name_with_suffix}");
        name_with_suffix.parse().map_err(|e| {
            issue_error(
                "Failed to create new project name",
                &format!("Failed to create new project name ({name_with_suffix})"),
                e,
            )
        })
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
        insert_project: InsertProject,
    ) -> Result<Self, HttpError> {
        Self::is_allowed_create(context, auth_user, query_organization)?;

        // The slug check, the creation limit, and the insert share one write transaction,
        // so only the request that creates the project counts toward the limit.
        let user_id = auth_user.id();
        let result = write_transaction!(context, |conn| {
            if let Some(existing) = Self::find_slug(conn, &insert_project.slug)? {
                return Ok(GetOrCreateProject::Existing(existing));
            }
            #[cfg(feature = "plus")]
            InsertProject::rate_limit_conn(conn, &context.rate_limiting, query_organization)
                .map_err(InsertRefusal::Refused)?;
            let id = Self::insert_with_maintainer(conn, &insert_project, user_id).map_err(|e| {
                InsertRefusal::Refused(resource_conflict_error(
                    BencherResource::Project,
                    &insert_project,
                    e,
                ))
            })?;
            Ok::<_, InsertRefusal>(GetOrCreateProject::Inserted(
                insert_project.clone().into_query(id),
            ))
        })
        .map_err(|refusal| refusal.into_http_error(BencherResource::Project, &insert_project))?;

        match result {
            GetOrCreateProject::Existing(query_project) => Ok(query_project),
            GetOrCreateProject::Inserted(query_project) => {
                Self::created(log, context, &query_project).await;
                Ok(query_project)
            },
        }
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
            .map_err(forbidden_error)
    }

    /// Insert the project, and connect the user to it as a `Maintainer`.
    fn insert_with_maintainer(
        conn: &mut DbConnection,
        insert_project: &InsertProject,
        user_id: UserId,
    ) -> diesel::QueryResult<ProjectId> {
        let id = Self::insert(conn, insert_project)?;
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

    async fn created(log: &Logger, context: &ApiContext, query_project: &Self) {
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

    /// Access-denial state for paths that already require authentication
    /// (no `ApiActor` in scope, the principal is always an authenticated user).
    pub fn auth_state_authenticated(&self) -> ProjectAuthState {
        ProjectAuthState::new(self.is_public(), true)
    }

    #[cfg(not(feature = "plus"))]
    pub fn is_visibility_public(visibility: Visibility) -> Result<(), HttpError> {
        visibility
            .is_public()
            .then_some(())
            .ok_or(crate::error::payment_required_error(
                "Private projects are only available with the an active Bencher Plus plan. Please upgrade your plan at: https://bencher.dev/pricing".to_owned()
            ))
    }

    pub fn is_web_url(url: Option<&Url>) -> Result<(), HttpError> {
        if let Some(url) = url
            && !url.is_web()
        {
            return Err(bad_request_error("A project URL must use http or https"));
        }
        Ok(())
    }

    pub fn is_allowed(
        conn: &mut DbConnection,
        rbac: &Rbac,
        #[cfg(feature = "plus")] rate_limiting: &crate::context::RateLimiting,
        project: &ProjectResourceId,
        auth_user: &AuthUser,
        permission: Permission,
    ) -> Result<Self, HttpError> {
        let query_project = Self::from_resource_id(conn, project)?;
        query_project
            .try_allowed(rbac, auth_user, permission)
            .map_err(|_e| {
                query_project
                    .auth_state_authenticated()
                    .auth_error(project, permission)
            })?;
        #[cfg(feature = "plus")]
        rate_limiting.project_request(query_project.uuid)?;
        Ok(query_project)
    }

    fn is_allowed_public(&self, rbac: &Rbac, public_user: &PublicUser) -> Result<(), HttpError> {
        // Check to see if the project is public
        // If so, anyone can access it
        if self.is_public() {
            Ok(())
        } else if let PublicUser::Auth(auth_user) = public_user {
            // If there is an `AuthUser` then validate access
            // Verify that the user is allowed
            self.try_allowed(rbac, auth_user, Permission::View)
        } else {
            // Private project + anonymous: outer caller wraps to info-hiding 404
            Err(unauthorized_error(self.uuid))
        }
    }

    pub fn is_allowed_actor_pub(
        conn: &mut DbConnection,
        rbac: &Rbac,
        #[cfg(feature = "plus")] rate_limiting: &crate::context::RateLimiting,
        project: &ProjectResourceId,
        api_actor: &ApiActor,
    ) -> Result<Self, HttpError> {
        let query_project = Self::from_resource_id(conn, project)?;
        query_project
            .is_allowed_actor_inner(rbac, api_actor)
            .map_err(|_e| {
                query_project
                    .auth_state(api_actor)
                    .auth_error(project, Permission::View)
            })?;
        #[cfg(feature = "plus")]
        if api_actor.is_auth() {
            rate_limiting.project_request(query_project.uuid)?;
        }
        Ok(query_project)
    }

    fn is_allowed_actor_inner(&self, rbac: &Rbac, api_actor: &ApiActor) -> Result<(), HttpError> {
        match api_actor {
            ApiActor::Public(public_user) => self.is_allowed_public(rbac, public_user),
            ApiActor::ProjectKey(project_key_actor) => project_key_actor.verify_project(self.id),
        }
    }

    pub fn is_allowed_actor_auth(
        conn: &mut DbConnection,
        rbac: &Rbac,
        #[cfg(feature = "plus")] rate_limiting: &crate::context::RateLimiting,
        project: &ProjectResourceId,
        api_actor: &ApiActor,
        permission: Permission,
    ) -> Result<Self, HttpError> {
        let query_project = Self::from_resource_id(conn, project)?;
        let auth_error = || {
            query_project
                .auth_state(api_actor)
                .auth_error(project, permission)
        };
        match api_actor {
            // Anonymous on public → 401; anonymous on private → 404 info-hide
            // (same as nonexistent, so callers cannot distinguish).
            ApiActor::Public(PublicUser::Public(_)) => return Err(auth_error()),
            ApiActor::Public(PublicUser::Auth(auth_user)) => {
                query_project
                    .try_allowed(rbac, auth_user, permission)
                    .map_err(|_e| auth_error())?;
            },
            ApiActor::ProjectKey(project_key_actor) => {
                project_key_actor
                    .verify_project(query_project.id)
                    .map_err(|_e| auth_error())?;
            },
        }
        #[cfg(feature = "plus")]
        rate_limiting.project_request(query_project.uuid)?;
        Ok(query_project)
    }

    pub fn try_allowed(
        &self,
        rbac: &Rbac,
        auth_user: &AuthUser,
        permission: Permission,
    ) -> Result<(), HttpError> {
        rbac.is_allowed_project(auth_user, permission, self)
            .map_err(forbidden_error)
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
        diesel::update(schema::project::table.filter(schema::project::id.eq(self.id)))
            .set((
                schema::project::deleted.eq(now),
                schema::project::modified.eq(now),
                schema::project::name.eq(deleted_name),
                schema::project::slug.eq(deleted_slug),
            ))
            .execute(write_conn!(context))
            .map_err(resource_conflict_err!(Project, self))?;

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
    fn rate_limit_conn(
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
    use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _};

    use bencher_json::DateTime;

    use super::{ProjectId, QueryProject};
    use crate::{
        macros::sql::last_insert_rowid,
        schema,
        test_util::{create_base_entities, setup_test_db},
    };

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
}

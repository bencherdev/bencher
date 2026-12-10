use bencher_json::{
    BranchName, BranchNameId, BranchSlug, BranchUuid, DateTime, HeadIdempotencyKey, JsonBranch,
    JsonNewBranch, NameId,
    project::branch::{JsonUpdateBranch, JsonUpdateStartPoint},
};
use diesel::{
    ExpressionMethods as _, JoinOnDsl as _, QueryDsl as _, RunQueryDsl as _, SelectableHelper as _,
};
use dropshot::HttpError;
use slog::Logger;
use version::{QueryVersion, VersionId};

use super::{ProjectId, QueryProject, report::warning::ReportWarnings, threshold::InsertThreshold};
use crate::{
    auth_conn,
    context::{ApiContext, DbConnection},
    error::{
        BencherResource, assert_parentage, is_not_found, issue_error, resource_conflict_err,
        resource_not_found_err,
    },
    macros::{
        fn_get::{fn_from_uuid, fn_get, fn_get_id, fn_get_uuid},
        name_id::{fn_eq_name_id, fn_from_name_id},
        resource_id::{fn_eq_resource_id, fn_from_resource_id},
        slug::ok_slug,
        sql::last_insert_rowid,
    },
    schema::{self, branch as branch_table},
    write_conn, write_transaction,
};

pub mod head;
pub mod head_version;
pub mod start_point;
pub mod version;

use head::{HeadId, InsertHead, QueryHead};
use head_version::{InsertHeadVersion, QueryHeadVersion};
use start_point::StartPoint;

crate::macros::typed_id::typed_id!(BranchId);

#[derive(
    Debug, Clone, diesel::Queryable, diesel::Identifiable, diesel::Associations, diesel::Selectable,
)]
#[diesel(table_name = branch_table)]
#[diesel(belongs_to(QueryProject, foreign_key = project_id))]
pub struct QueryBranch {
    pub id: BranchId,
    pub uuid: BranchUuid,
    pub project_id: ProjectId,
    pub name: BranchName,
    pub slug: BranchSlug,
    pub head_id: Option<HeadId>,
    pub created: DateTime,
    pub modified: DateTime,
    pub archived: Option<DateTime>,
}

impl QueryBranch {
    fn_eq_resource_id!(branch, BranchResourceId);
    fn_from_resource_id!(project_id, ProjectId, branch, Branch, BranchResourceId);

    fn_eq_name_id!(BranchName, branch, BranchNameId);
    fn_from_name_id!(branch, Branch, BranchNameId);

    fn_get!(branch, BranchId);
    fn_get_id!(branch, BranchId, BranchUuid);
    fn_get_uuid!(branch, BranchId, BranchUuid);
    fn_from_uuid!(project_id, ProjectId, branch, BranchUuid, Branch);

    pub fn head_id(&self) -> Result<HeadId, HttpError> {
        self.head_id.ok_or_else(|| {
            // A branch should always have a head
            let err = issue_error(
                "Failed to find branch head",
                &format!("No branch head: {}/{}", self.project_id, self.uuid),
                "branch head is null",
            );
            debug_assert!(false, "{err}");
            #[cfg(feature = "sentry")]
            sentry::capture_error(&err);
            err
        })
    }

    pub fn head(&self, conn: &mut DbConnection) -> Result<QueryHead, HttpError> {
        QueryHead::get(conn, self.head_id()?)
    }

    pub async fn get_or_create(
        log: &Logger,
        context: &ApiContext,
        project_id: ProjectId,
        branch: &BranchNameId,
        start_point: Option<&JsonUpdateStartPoint>,
        warnings: &mut ReportWarnings,
    ) -> Result<(BranchId, HeadId), HttpError> {
        let (mut query_branch, query_head) =
            Self::get_or_create_inner(log, context, project_id, branch, start_point, warnings)
                .await?;

        if query_branch.archived.is_some() {
            let update_branch = UpdateBranch::unarchive();
            diesel::update(schema::branch::table.filter(schema::branch::id.eq(query_branch.id)))
                .set(&update_branch)
                .execute(write_conn!(context))
                .map_err(resource_conflict_err!(Branch, &query_branch))?;
            query_branch.archived = None;
        }

        Ok((query_branch.id, query_head.id))
    }

    async fn get_or_create_inner(
        log: &Logger,
        context: &ApiContext,
        project_id: ProjectId,
        branch: &BranchNameId,
        start_point: Option<&JsonUpdateStartPoint>,
        warnings: &mut ReportWarnings,
    ) -> Result<(Self, QueryHead), HttpError> {
        let query_branch = Self::from_name_id(auth_conn!(context), project_id, branch);

        let http_error = match query_branch {
            Ok(branch) => {
                return branch
                    .update_start_point_if_changed(log, context, project_id, start_point, warnings)
                    .await;
            },
            Err(e) => e,
        };

        let json_branch = match branch.clone() {
            NameId::Uuid(_) => return Err(http_error),
            NameId::Slug(slug) => JsonNewBranch {
                name: slug.clone().into(),
                slug: Some(slug),
                start_point: start_point.cloned().and_then(Into::into),
            },
            NameId::Name(name) => JsonNewBranch {
                name,
                slug: None,
                start_point: start_point.cloned().and_then(Into::into),
            },
        };
        // The first head of a new branch holds the key of its reset,
        // so a concurrent reset that loses the race to create the branch finds that head.
        let idempotency_key = reset_idempotency_key(start_point);
        match Self::create_with_head(
            log,
            context,
            project_id,
            json_branch,
            idempotency_key,
            warnings,
        )
        .await
        {
            Ok(result) => Ok(result),
            Err(e) if crate::error::is_conflict(&e) => {
                // Another concurrent request created this branch — re-lookup
                let query_branch = Self::from_name_id(auth_conn!(context), project_id, branch)
                    .map_err(|_lookup_err| e)?;
                query_branch
                    .update_start_point_if_changed(log, context, project_id, start_point, warnings)
                    .await
            },
            Err(e) => Err(e),
        }
    }

    /// A branch created through the API has no report, so what its clone skips is only logged
    /// and counted.
    pub async fn create(
        log: &Logger,
        context: &ApiContext,
        project_id: ProjectId,
        json_branch: JsonNewBranch,
    ) -> Result<Self, HttpError> {
        let mut warnings = ReportWarnings::default();
        Ok(
            Self::create_with_head(log, context, project_id, json_branch, None, &mut warnings)
                .await?
                .0,
        )
    }

    async fn create_with_head(
        log: &Logger,
        context: &ApiContext,
        project_id: ProjectId,
        json_branch: JsonNewBranch,
        idempotency_key: Option<HeadIdempotencyKey>,
        warnings: &mut ReportWarnings,
    ) -> Result<(Self, QueryHead), HttpError> {
        #[cfg(feature = "plus")]
        InsertBranch::rate_limit(context, project_id).await?;
        InsertBranch::from_json(
            log,
            context,
            project_id,
            json_branch,
            idempotency_key,
            warnings,
        )
        .await
    }

    pub async fn update_start_point_if_changed(
        self,
        log: &Logger,
        context: &ApiContext,
        project_id: ProjectId,
        start_point: Option<&JsonUpdateStartPoint>,
        warnings: &mut ReportWarnings,
    ) -> Result<(Self, QueryHead), HttpError> {
        // Self-heal legacy rows that pre-date f5516cc. Before that fix, a branch
        // row could exist with head_id = NULL due to a non-atomic insert race
        // (#800). Every subsequent request hitting QueryBranch::head_id() would
        // 500. Detect the legacy shape here and create a head via the same path
        // used for "new head for existing branch" elsewhere in this fn.
        if self.head_id.is_none() {
            slog::warn!(
                log,
                "Self-healing branch with NULL head_id";
                "project_id" => ?self.project_id,
                "branch_id" => ?self.id,
                "branch_uuid" => ?self.uuid,
            );
            let new_start_point =
                StartPoint::from_update_json(context, project_id, start_point).await?;
            return InsertHead::for_branch_with_idempotency_key(
                log,
                context,
                self,
                new_start_point.as_ref(),
                reset_idempotency_key(start_point),
                warnings,
            )
            .await;
        }
        // Get the current start point, if one exists.
        let current_start_point = self.get_start_point(context).await?;
        // Get the new start point, if there is one specified.
        let new_start_point =
            StartPoint::from_update_json(context, project_id, start_point).await?;

        // If reset is set then the branch head needs to be reset,
        // unless a head of the branch already holds the idempotency key of the reset.
        if let Some(JsonUpdateStartPoint {
            reset: Some(true),
            idempotency_key,
            ..
        }) = start_point
        {
            return InsertHead::for_branch_with_idempotency_key(
                log,
                context,
                self,
                new_start_point.as_ref(),
                *idempotency_key,
                warnings,
            )
            .await;
        }

        // Compare the current start point against the new start point.
        match (&current_start_point, &new_start_point) {
            // If there is both a current and new start point, then they need to be compared.
            (Some(current), Some(new)) => {
                // Check if the current and new branches match.
                if current.branch.uuid == new.branch.uuid {
                    // If the current and new start point branches match, then check the hashes.
                    match (&current.version.hash, &new.version.hash) {
                        (Some(current_hash), Some(hash)) => {
                            // If the hashes match, then there is nothing to do.
                            if current_hash == hash {
                                self.into_branch_and_head(context).await
                            } else {
                                // If the hashes do not match, create a new branch head.
                                InsertHead::for_branch(
                                    log,
                                    context,
                                    self,
                                    new_start_point.as_ref(),
                                    warnings,
                                )
                                .await
                            }
                        },
                        // If there is no current start point hash and the new start point has a start point hash,
                        // then the branch head needs to be recreated from the new start point.
                        // This should only rarely happen going forward, as most branches with a start point will have a hash.
                        (None, Some(_)) => {
                            InsertHead::for_branch(
                                log,
                                context,
                                self,
                                new_start_point.as_ref(),
                                warnings,
                            )
                            .await
                        },
                        // If a start point hash is not specified, then there is nothing to check.
                        // Even if the current branch head has a start point hash, it does not need to always be specified.
                        // That is, setting the start point hash is not required on every run.
                        // Requiring it on every run would be a breaking change
                        // for users who have already specified a start point without a hash.
                        (_, None) => self.into_branch_and_head(context).await,
                    }
                } else {
                    // If the current start point branch does not match the new start point branch,
                    // then the branch head needs to be recreated from the new start point.
                    InsertHead::for_branch(log, context, self, new_start_point.as_ref(), warnings)
                        .await
                }
            },
            // If the current branch does not have a start point and one is specified,
            // then the branch head needs to be recreated from the new start point.
            (None, Some(_)) => {
                InsertHead::for_branch(log, context, self, new_start_point.as_ref(), warnings).await
            },
            // If a start point is not specified, then there is nothing to check.
            // Even if the current branch has a start point, it does not need to always be specified.
            // That is, setting the start point is not required on every run.
            (_, None) => self.into_branch_and_head(context).await,
        }
    }

    async fn get_start_point(&self, context: &ApiContext) -> Result<Option<StartPoint>, HttpError> {
        // Get the head for the branch.
        let head = self.head(auth_conn!(context))?;
        // Check to see if the head has a start point.
        let Some(start_point_id) = head.start_point_id else {
            return Ok(None);
        };
        // If the head has a start point, then get the head version for the start point.
        let start_point_head_version = QueryHeadVersion::get(auth_conn!(context), start_point_id)?;
        // Get the branch for the start point head version.
        let start_point_branch = schema::branch::table
            .inner_join(schema::head::table.on(schema::head::branch_id.eq(schema::branch::id)))
            .filter(schema::head::id.eq(start_point_head_version.head_id))
            .select(Self::as_select())
            .first::<Self>(auth_conn!(context))
            .map_err(resource_not_found_err!(
                HeadVersion,
                &start_point_head_version
            ))?;
        // Create the branch start point for the branch and head version.
        StartPoint::new(
            context,
            start_point_branch,
            start_point_head_version,
            None,
            None,
        )
        .await
        .map(Some)
    }

    pub async fn into_branch_and_head(
        self,
        context: &ApiContext,
    ) -> Result<(Self, QueryHead), HttpError> {
        let head = self.head(auth_conn!(context))?;
        Ok((self, head))
    }

    pub fn into_json_for_project(
        self,
        conn: &mut DbConnection,
        project: &QueryProject,
    ) -> Result<JsonBranch, HttpError> {
        let head = self.head(conn)?;
        self.into_json_for_head(conn, project, &head, None)
    }

    pub fn get_json_for_report(
        conn: &mut DbConnection,
        project: &QueryProject,
        head_id: HeadId,
        version_id: VersionId,
    ) -> Result<JsonBranch, HttpError> {
        let head = QueryHead::get(conn, head_id)?;
        let version = QueryVersion::get(conn, version_id)?;
        let branch = Self::get(conn, head.branch_id)?;
        branch.into_json_for_head(conn, project, &head, Some(version))
    }

    pub fn into_json_for_head(
        self,
        conn: &mut DbConnection,
        project: &QueryProject,
        head: &QueryHead,
        version: Option<QueryVersion>,
    ) -> Result<JsonBranch, HttpError> {
        let Self {
            uuid,
            project_id,
            name,
            slug,
            created,
            modified,
            archived,
            ..
        } = self;
        assert_parentage(
            BencherResource::Project,
            project.id,
            BencherResource::Branch,
            project_id,
        );
        assert_parentage(
            BencherResource::Branch,
            self.id,
            BencherResource::Head,
            head.branch_id,
        );
        let head = QueryHead::get_head_json(conn, head.id, version)?;
        Ok(JsonBranch {
            uuid,
            project: project.uuid,
            name,
            slug,
            head,
            created,
            modified,
            archived,
        })
    }
}

#[derive(Debug, diesel::Insertable)]
#[diesel(table_name = branch_table)]
pub struct InsertBranch {
    pub uuid: BranchUuid,
    pub project_id: ProjectId,
    pub name: BranchName,
    pub slug: BranchSlug,
    pub head_id: Option<HeadId>,
    pub created: DateTime,
    pub modified: DateTime,
    pub archived: Option<DateTime>,
}

impl InsertBranch {
    #[cfg(feature = "plus")]
    crate::macros::rate_limit::fn_rate_limit!(branch, Branch);

    async fn from_json(
        log: &Logger,
        context: &ApiContext,
        project_id: ProjectId,
        branch: JsonNewBranch,
        idempotency_key: Option<HeadIdempotencyKey>,
        warnings: &mut ReportWarnings,
    ) -> Result<(QueryBranch, QueryHead), HttpError> {
        let JsonNewBranch {
            name,
            slug,
            start_point,
        } = branch;

        // Resolve the start point BEFORE creating the branch.
        // This reads from the source branch, not the new one being created.
        let branch_start_point = if let Some(start_point) = start_point {
            // It is okay if the start point does not exist.
            // This prevents a race condition when creating both the branch and start point in CI.
            match StartPoint::from_new_json(context, project_id, start_point).await {
                Ok(start_point) => Some(start_point),
                Err(err) if is_not_found(&err) => None,
                Err(err) => return Err(err),
            }
        } else {
            None
        };
        slog::debug!(log, "Using start point {branch_start_point:?}");

        let insert_branch = Self::from_json_inner(auth_conn!(context), project_id, name, slug);
        let start_point_id = branch_start_point.as_ref().map(StartPoint::head_version_id);

        // Atomically create branch + head in a single transaction
        // so the branch never exists in the DB without a head.
        let (branch_id, head_id) = write_transaction!(context, |conn| {
            diesel::insert_into(schema::branch::table)
                .values(&insert_branch)
                .execute(conn)?;
            let branch_id: BranchId = diesel::select(last_insert_rowid()).get_result(conn)?;

            let insert_head =
                InsertHead::new_with_idempotency_key(branch_id, start_point_id, idempotency_key);
            diesel::insert_into(schema::head::table)
                .values(&insert_head)
                .execute(conn)?;
            let head_id: HeadId = diesel::select(last_insert_rowid()).get_result(conn)?;
            let version_ids = if let Some(start_point) = &branch_start_point {
                start_point.version_ids(conn)?
            } else {
                Vec::new()
            };
            InsertHeadVersion::insert_all(conn, head_id, &version_ids)?;

            diesel::update(schema::branch::table.filter(schema::branch::id.eq(branch_id)))
                .set(schema::branch::head_id.eq(head_id))
                .execute(conn)?;

            diesel::QueryResult::Ok((branch_id, head_id))
        })
        .map_err(resource_conflict_err!(Branch, &insert_branch))?;

        let query_branch = QueryBranch::get(auth_conn!(context), branch_id)?;
        let query_head = QueryHead::get(auth_conn!(context), head_id)?;
        slog::debug!(
            log,
            "Created branch {query_branch:?} with head {query_head:?}"
        );

        if let Some(start_point) = &branch_start_point {
            InsertThreshold::from_start_point(log, context, &query_branch, start_point, warnings)
                .await?;
        }

        Ok((query_branch, query_head))
    }

    fn from_json_inner(
        conn: &mut DbConnection,
        project_id: ProjectId,
        name: BranchName,
        slug: Option<BranchSlug>,
    ) -> Self {
        let slug = ok_slug!(conn, project_id, &name, slug, branch, QueryBranch);
        let timestamp = DateTime::now();
        Self {
            uuid: BranchUuid::new(),
            project_id,
            name,
            slug,
            head_id: None,
            created: timestamp,
            modified: timestamp,
            archived: None,
        }
    }

    pub async fn main(
        log: &Logger,
        context: &ApiContext,
        project_id: ProjectId,
    ) -> Result<QueryBranch, HttpError> {
        Self::from_json(
            log,
            context,
            project_id,
            JsonNewBranch::main(),
            None,
            &mut ReportWarnings::default(),
        )
        .await
        .map(|(branch, _)| branch)
    }
}

#[derive(Debug, Clone, diesel::AsChangeset)]
#[diesel(table_name = branch_table)]
pub struct UpdateBranch {
    pub name: Option<BranchName>,
    pub slug: Option<BranchSlug>,
    pub modified: DateTime,
    pub archived: Option<Option<DateTime>>,
}

impl From<JsonUpdateBranch> for UpdateBranch {
    fn from(update: JsonUpdateBranch) -> Self {
        let JsonUpdateBranch {
            name,
            slug,
            start_point: _,
            archived,
        } = update;
        let modified = DateTime::now();
        let archived = archived.map(|archived| archived.then_some(modified));
        Self {
            name,
            slug,
            modified,
            archived,
        }
    }
}

impl UpdateBranch {
    pub fn unarchive() -> Self {
        JsonUpdateBranch {
            name: None,
            slug: None,
            start_point: None,
            archived: Some(false),
        }
        .into()
    }
}

/// The idempotency key of a reset, since a key without a reset has no effect.
fn reset_idempotency_key(start_point: Option<&JsonUpdateStartPoint>) -> Option<HeadIdempotencyKey> {
    start_point
        .filter(|start_point| start_point.reset == Some(true))
        .and_then(|start_point| start_point.idempotency_key)
}

#[cfg(test)]
mod tests {
    use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _, SelectableHelper as _};

    use bencher_json::DateTime;

    use super::BranchId;
    use crate::{
        macros::sql::last_insert_rowid,
        schema,
        test_util::{create_base_entities, setup_test_db},
    };

    #[test]
    fn last_insert_rowid_returns_branch_id() {
        let mut conn = setup_test_db();
        let base = create_base_entities(&mut conn);
        let uuid = "00000000-0000-0000-0000-000000000010";

        let (rowid, select_id) = conn
            .immediate_transaction(|conn| {
                diesel::insert_into(schema::branch::table)
                    .values((
                        schema::branch::uuid.eq(uuid),
                        schema::branch::project_id.eq(base.project_id),
                        schema::branch::name.eq("Branch 1"),
                        schema::branch::slug.eq("branch-1"),
                        schema::branch::created.eq(DateTime::TEST),
                        schema::branch::modified.eq(DateTime::TEST),
                    ))
                    .execute(conn)?;

                let rowid = diesel::select(last_insert_rowid()).get_result::<BranchId>(conn)?;
                let select_id: BranchId = schema::branch::table
                    .filter(schema::branch::uuid.eq(uuid))
                    .select(schema::branch::id)
                    .first(conn)?;

                diesel::QueryResult::Ok((rowid, select_id))
            })
            .expect("Transaction failed");

        assert_eq!(rowid, select_id);
    }

    #[test]
    fn last_insert_rowid_matches_second_branch() {
        let mut conn = setup_test_db();
        let base = create_base_entities(&mut conn);

        // Insert first
        diesel::insert_into(schema::branch::table)
            .values((
                schema::branch::uuid.eq("00000000-0000-0000-0000-000000000010"),
                schema::branch::project_id.eq(base.project_id),
                schema::branch::name.eq("Branch 1"),
                schema::branch::slug.eq("branch-1"),
                schema::branch::created.eq(DateTime::TEST),
                schema::branch::modified.eq(DateTime::TEST),
            ))
            .execute(&mut conn)
            .expect("Failed to insert first branch");

        // Insert second + verify
        let second_uuid = "00000000-0000-0000-0000-000000000011";
        let (rowid, select_id) = conn
            .immediate_transaction(|conn| {
                diesel::insert_into(schema::branch::table)
                    .values((
                        schema::branch::uuid.eq(second_uuid),
                        schema::branch::project_id.eq(base.project_id),
                        schema::branch::name.eq("Branch 2"),
                        schema::branch::slug.eq("branch-2"),
                        schema::branch::created.eq(DateTime::TEST),
                        schema::branch::modified.eq(DateTime::TEST),
                    ))
                    .execute(conn)?;

                let rowid = diesel::select(last_insert_rowid()).get_result::<BranchId>(conn)?;
                let select_id: BranchId = schema::branch::table
                    .filter(schema::branch::uuid.eq(second_uuid))
                    .select(schema::branch::id)
                    .first(conn)?;

                diesel::QueryResult::Ok((rowid, select_id))
            })
            .expect("Transaction failed");

        assert_eq!(rowid, select_id);

        let first_id: BranchId = schema::branch::table
            .filter(schema::branch::uuid.eq("00000000-0000-0000-0000-000000000010"))
            .select(schema::branch::id)
            .first(&mut conn)
            .expect("Failed to get first branch id");
        assert_ne!(rowid, first_id);
    }

    #[test]
    fn head_id_returns_error_when_none() {
        let mut conn = setup_test_db();
        let base = create_base_entities(&mut conn);

        // Create a branch WITHOUT a head (head_id is None)
        diesel::insert_into(schema::branch::table)
            .values((
                schema::branch::uuid.eq("00000000-0000-0000-0000-000000000010"),
                schema::branch::project_id.eq(base.project_id),
                schema::branch::name.eq("headless-branch"),
                schema::branch::slug.eq("headless-branch"),
                schema::branch::created.eq(DateTime::TEST),
                schema::branch::modified.eq(DateTime::TEST),
            ))
            .execute(&mut conn)
            .expect("Failed to insert branch");

        let branch_id: BranchId = {
            diesel::select(last_insert_rowid())
                .get_result(&mut conn)
                .expect("Failed to get branch id")
        };

        let query_branch: super::QueryBranch = schema::branch::table
            .filter(schema::branch::id.eq(branch_id))
            .select(super::QueryBranch::as_select())
            .first(&mut conn)
            .expect("Failed to get branch");

        // head_id is None (head_id() would return Err and debug_assert panic)
        assert!(query_branch.head_id.is_none());

        // Create a head for the branch
        let new_head_id = conn
            .immediate_transaction(|conn| {
                let insert_head = super::head::InsertHead::new(branch_id, None);
                diesel::insert_into(schema::head::table)
                    .values(&insert_head)
                    .execute(conn)?;
                let new_head_id: super::head::HeadId =
                    diesel::select(last_insert_rowid()).get_result(conn)?;

                diesel::update(schema::branch::table.filter(schema::branch::id.eq(branch_id)))
                    .set(schema::branch::head_id.eq(new_head_id))
                    .execute(conn)?;

                diesel::QueryResult::Ok(new_head_id)
            })
            .expect("Transaction failed");

        // Re-read the branch and verify head_id() now succeeds
        let query_branch: super::QueryBranch = schema::branch::table
            .filter(schema::branch::id.eq(branch_id))
            .select(super::QueryBranch::as_select())
            .first(&mut conn)
            .expect("Failed to get branch");

        assert_eq!(query_branch.head_id().unwrap(), new_head_id);
    }

    /// Exercises the DB-level invariants of the self-heal short-circuit in
    /// [`super::QueryBranch::update_start_point_if_changed`] for a legacy
    /// branch row whose `head_id` is `NULL` (issue #800).
    ///
    /// Full coverage of `update_start_point_if_changed` requires an
    /// `ApiContext`, which this unit-test harness doesn't wire up; the
    /// transaction here mirrors the body of `InsertHead::for_branch` when
    /// `old_head_id = None` and `branch_start_point = None` — i.e. the case
    /// the short-circuit produces for `start_point = None`.
    #[test]
    fn self_heal_null_head_branch() {
        let mut conn = setup_test_db();
        let base = create_base_entities(&mut conn);

        diesel::insert_into(schema::branch::table)
            .values((
                schema::branch::uuid.eq("00000000-0000-0000-0000-000000000010"),
                schema::branch::project_id.eq(base.project_id),
                schema::branch::name.eq("legacy-null-head"),
                schema::branch::slug.eq("legacy-null-head"),
                schema::branch::created.eq(DateTime::TEST),
                schema::branch::modified.eq(DateTime::TEST),
            ))
            .execute(&mut conn)
            .expect("Failed to insert branch");
        let branch_id: BranchId = diesel::select(last_insert_rowid())
            .get_result(&mut conn)
            .expect("Failed to get branch id");

        let pre_heal: super::QueryBranch = schema::branch::table
            .filter(schema::branch::id.eq(branch_id))
            .select(super::QueryBranch::as_select())
            .first(&mut conn)
            .expect("Failed to get branch");
        assert!(pre_heal.head_id.is_none());

        // Self-heal: atomically insert a head with no start point and point the
        // branch at it.
        let new_head_id = conn
            .immediate_transaction(|conn| {
                let insert_head = super::head::InsertHead::new(branch_id, None);
                diesel::insert_into(schema::head::table)
                    .values(&insert_head)
                    .execute(conn)?;
                let new_head_id: super::head::HeadId =
                    diesel::select(last_insert_rowid()).get_result(conn)?;
                diesel::update(schema::branch::table.filter(schema::branch::id.eq(branch_id)))
                    .set(schema::branch::head_id.eq(new_head_id))
                    .execute(conn)?;
                diesel::QueryResult::Ok(new_head_id)
            })
            .expect("Transaction failed");

        let post_heal: super::QueryBranch = schema::branch::table
            .filter(schema::branch::id.eq(branch_id))
            .select(super::QueryBranch::as_select())
            .first(&mut conn)
            .expect("Failed to get branch");
        assert_eq!(post_heal.head_id().unwrap(), new_head_id);

        let healed_head: super::head::QueryHead = schema::head::table
            .filter(schema::head::id.eq(new_head_id))
            .select(super::head::QueryHead::as_select())
            .first(&mut conn)
            .expect("Failed to get head");
        assert_eq!(healed_head.branch_id, branch_id);
        assert!(
            healed_head.start_point_id.is_none(),
            "self-heal with start_point = None must not invent a start point"
        );
        assert!(healed_head.replaced.is_none());
    }
}

#![cfg(feature = "plus")]

use std::num::NonZeroU32;

use bencher_json::DateTime;
use diesel::QueryResult;
use dropshot::HttpError;

use crate::{
    auth_conn,
    context::{ApiContext, DbConnection, RateLimiting, RateLimitingError},
    error::{BencherResource, issue_error, resource_not_found_error},
    model::project::{ProjectId, QueryProject},
};

#[macro_export]
macro_rules! fn_rate_limit {
    ($table:ident, $resource:ident) => {
        pub async fn rate_limit(
            context: &ApiContext,
            project_id: ProjectId,
        ) -> Result<(), HttpError> {
            Self::rate_limit_with_count(context, project_id, ::std::num::NonZeroU32::MIN).await
        }

        pub async fn rate_limit_with_count(
            context: &ApiContext,
            project_id: ProjectId,
            count: ::std::num::NonZeroU32,
        ) -> Result<(), HttpError> {
            Self::creation_usage(context, project_id)
                .await?
                .check(&context.rate_limiting, count)
        }

        /// What the project created of this resource in the rate limit window, counted now.
        pub async fn creation_usage(
            context: &ApiContext,
            project_id: ProjectId,
        ) -> Result<$crate::macros::rate_limit::CreationUsage, HttpError> {
            $crate::macros::rate_limit::CreationUsage::count(
                context,
                project_id,
                $crate::error::BencherResource::$resource,
                |conn, start_time, end_time| {
                    $crate::schema::$table::table
                        .filter($crate::schema::$table::project_id.eq(project_id))
                        .filter($crate::schema::$table::created.ge(start_time))
                        .filter($crate::schema::$table::created.le(end_time))
                        .count()
                        .get_result(conn)
                },
            )
            .await
        }
    };
}

pub(crate) use fn_rate_limit;

/// What a project created of one resource in the rate limit window, which its daily limit holds.
pub struct CreationUsage {
    query_project: QueryProject,
    is_claimed: bool,
    resource: BencherResource,
    window_usage: u32,
}

impl CreationUsage {
    /// Count the creations with `count`, which gets the start and the end of the window.
    pub async fn count<F>(
        context: &ApiContext,
        project_id: ProjectId,
        resource: BencherResource,
        count: F,
    ) -> Result<Self, HttpError>
    where
        F: FnOnce(&mut DbConnection, DateTime, DateTime) -> QueryResult<i64>,
    {
        let query_project = QueryProject::get(auth_conn!(context), project_id)?;
        let query_organization = query_project.organization(auth_conn!(context))?;
        let is_claimed = query_organization.is_claimed(auth_conn!(context))?;

        let (start_time, end_time) = context.rate_limiting.window();
        let window_usage = count(auth_conn!(context), start_time, end_time)
            .map_err(|e| resource_not_found_error(resource, (project_id, start_time, end_time), e))?
            .try_into()
            .map_err(|e| {
                issue_error(
                    "Failed to count creation",
                    &format!("Failed to count {resource} creation for project ({project_id}) between {start_time} and {end_time}."),
                    e,
                )
            })?;

        Ok(Self {
            query_project,
            is_claimed,
            resource,
            window_usage,
        })
    }

    /// Hold `count` more creations to the project's daily limit.
    pub fn check(&self, rate_limiting: &RateLimiting, count: NonZeroU32) -> Result<(), HttpError> {
        let Self {
            query_project,
            is_claimed,
            resource,
            window_usage,
        } = self;
        rate_limiting.check_claimable_limit_with_count(
            *is_claimed,
            *window_usage,
            count,
            |rate_limit| RateLimitingError::UnclaimedProject {
                project: query_project.clone(),
                resource: *resource,
                rate_limit,
            },
            |rate_limit| RateLimitingError::ClaimedProject {
                project: query_project.clone(),
                resource: *resource,
                rate_limit,
            },
        )
    }

    /// Whether the limit leaves room for no other creation.
    pub fn is_full(&self, rate_limiting: &RateLimiting) -> bool {
        self.window_usage >= rate_limiting.claimable_limit(self.is_claimed)
    }

    /// Add a creation made since the count.
    pub fn add(&mut self) {
        self.window_usage = self.window_usage.saturating_add(1);
    }

    #[cfg(test)]
    pub fn of(
        query_project: QueryProject,
        is_claimed: bool,
        resource: BencherResource,
        window_usage: u32,
    ) -> Self {
        Self {
            query_project,
            is_claimed,
            resource,
            window_usage,
        }
    }
}

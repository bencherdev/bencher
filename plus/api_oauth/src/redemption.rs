use bencher_json::{
    DateTime, JsonNewProject, JsonSetupChoice, JsonSetupRemote, OrganizationUuid, ProjectUuid,
    RepositoryUrl, Url, project::ci::JsonNewCiAccess,
};
use bencher_schema::{
    auth_conn,
    context::{ApiContext, DbConnection},
    error::{InsertRefusal, issue_error},
    model::{
        project::{
            QueryProject,
            ci_access::{CiGrant, CiGrantRead, OtherRepository, QueryCiAccess},
            linked_repository::QueryLinkedRepository,
            project_setup::{
                ApprovedRepository, QueryProjectSetup, SetupApproval, SetupBefore, github_name,
                github_url,
            },
        },
        stored_json::StoredJson,
        user::{
            InsertUser, QueryUser, auth::AuthUser, oauth::QueryOAuthGrant,
            oauth_setup::QueryOAuthSetup,
        },
    },
    resource_not_found_err,
};
use dropshot::HttpError;
use slog::Logger;

use crate::{
    judge::{Judged, SetupPlace, SetupRefusal, judge, limited, place},
    setup::{Home, chosen_remote, is_public},
};

/// What the exchange of a setup's code asks Stripe and GitHub before its transaction.
pub(crate) struct Redemption {
    organization: Option<OrganizationUuid>,
    repository: Option<ApprovedRepository>,
    /// None if the server can give the repository no CI access, whose CI then uses a key.
    grant: Option<CiGrant>,
    /// The URL of a new project.
    url: Option<Url>,
}

/// Whose setup an exchange makes, with the sign-in that comes with it.
pub(crate) struct Approval<'a> {
    pub query_user: &'a QueryUser,
    pub query_setup: &'a QueryOAuthSetup,
    pub query_grant: &'a QueryOAuthGrant,
    /// When it is written.
    pub now: DateTime,
}

impl Redemption {
    pub(crate) async fn read(
        context: &ApiContext,
        query_user: &QueryUser,
        query_setup: &QueryOAuthSetup,
        choice: &JsonSetupChoice,
        now: DateTime,
    ) -> Result<Result<Self, SetupRefusal>, HttpError> {
        let auth_user = AuthUser::load(auth_conn!(context), query_user.clone())?;
        let Judged {
            place,
            organization,
            private: _,
            subscription: _,
        } = match place(context, &auth_user, query_setup, choice, now).await? {
            Ok(judged) => judged,
            Err(refusal) => return Ok(Err(refusal)),
        };
        let Some(chosen) = &choice.repository else {
            return Ok(Ok(Self {
                organization,
                repository: None,
                grant: None,
                url: None,
            }));
        };

        let host = context.github_actions.host();
        let StoredJson(proposal) = &query_setup.proposal;
        // The press has checked that the repository is one of the options. If GitHub cannot tell now
        // how the proposal leads to it, nothing but its name is known.
        let remote = chosen_remote(context, query_user.uuid, proposal, chosen, now)
            .await
            .ok()
            .flatten();
        let claim = remote.and_then(|JsonSetupRemote { github, .. }| github);
        let name = github_name(host, chosen);
        let push = claim.as_ref().and_then(|claim| claim.push);
        let ids = claim
            .filter(|_| name.is_some())
            .map(|claim| (claim.id, claim.owner_id));
        let project_id = match &place {
            SetupPlace::Existing(query_project) => Some(query_project.id),
            SetupPlace::New { .. } => None,
        };
        let read = if let Some(repository) = name {
            let (repository_id, owner_id) = ids.unzip();
            let approved = JsonNewCiAccess {
                repository,
                repository_id,
                owner_id,
                replace: false,
            };
            CiGrant::read(context, project_id, query_user, &approved)
                .await?
                .ok()
        } else {
            None
        };
        let is_answered = read.as_ref().is_some_and(|read| read.is_answered);
        let grant = read.map(|CiGrantRead { grant, .. }| grant);
        // A repository that was renamed under its owner has the access by its new name. With no
        // access, the GitHub App has kept the name of a linked one up to date, and git has not.
        let linked = if let (None, Some(project_id)) = (&grant, project_id) {
            QueryLinkedRepository::get_connected(auth_conn!(context), project_id)
                .map_err(resource_not_found_err!(LinkedRepository, project_id))?
                .filter(|link| ids.is_some_and(|(id, _)| link.repository_id == id))
        } else {
            None
        };
        let url = grant
            .as_ref()
            .map(|grant| &grant.full_name)
            .or(linked.as_ref().map(|link| &link.full_name))
            .and_then(|full_name| github_url(host, full_name))
            .unwrap_or_else(|| chosen.clone());
        let shows_url = match &place {
            SetupPlace::Existing(_) => false,
            SetupPlace::New { visibility, .. } => {
                !visibility.is_public() || is_public(context, query_user.uuid, &url, now).await
            },
        };
        let (id, owner_id) = grant
            .as_ref()
            .map(|grant| (grant.repository_id, grant.owner_id))
            .or(ids)
            .unzip();
        Ok(Ok(Self {
            organization,
            url: shows_url.then(|| web_url(&url)).flatten(),
            repository: Some(ApprovedRepository {
                approved: chosen.key(),
                url,
                id,
                owner_id,
                push,
                is_answered,
            }),
            grant,
        }))
    }

    /// Judge the setup again, as it stands at `now`. This writes nothing, and comes before the
    /// transaction's first write, because a refusal commits it.
    pub(crate) fn judge(
        &self,
        conn: &mut DbConnection,
        context: &ApiContext,
        query_user: &QueryUser,
        query_setup: &QueryOAuthSetup,
        choice: &JsonSetupChoice,
        now: DateTime,
    ) -> Result<Result<SetupPlace, SetupRefusal>, HttpError> {
        let reader = AuthUser::load(conn, query_user.clone())?.without_admin(conn)?;
        // A person with no organization may have one since, as from another setup.
        let organization = if self.organization.is_some() {
            self.organization
        } else {
            Home::first(conn, context, &reader, now)?
        };
        let place = judge(conn, context, &reader, query_setup, choice, organization)?;
        if let Ok(SetupPlace::New {
            organization: None, ..
        }) = &place
        {
            let limit = context.rate_limiting.create_organization(query_user.uuid);
            if let Err(refusal) = limited(limit)? {
                return Ok(Err(refusal));
            }
        }
        Ok(place)
    }

    /// Make the setup at `place`, all in the transaction of the sign-in that it comes with.
    pub(crate) fn set_up(
        &self,
        conn: &mut DbConnection,
        context: &ApiContext,
        approval: &Approval<'_>,
        place: SetupPlace,
    ) -> Result<SetUp, InsertRefusal> {
        let Approval {
            query_user,
            query_setup,
            query_grant,
            now,
        } = *approval;
        let set_up = self.project(conn, query_user, place)?;
        let project_id = set_up.query_project.id;
        // The access that this gives can end the one that knows the ID of the setup's repository
        let actions = &context.github_actions;
        let (host, issuer) = (actions.host(), actions.issuer());
        let before = SetupBefore::read(conn, host, issuer, project_id, now)?;
        if let Some(grant) = &self.grant {
            // Another repository that holds the project keeps it, and the approved one then waits
            QueryCiAccess::grant(conn, project_id, grant, OtherRepository::Keep, now).map(drop)?;
        }

        let StoredJson(proposal) = &query_setup.proposal;
        let approval = SetupApproval {
            repository: self.repository.clone(),
            default_branch: proposal.default_branch.clone(),
            directory: proposal.directory.clone(),
            agent: proposal.agent.clone(),
            user_id: query_user.id,
            grant_id: Some(query_grant.id),
        };
        QueryProjectSetup::approve(conn, host, issuer, project_id, approval, before, now)?;
        QueryOAuthSetup::redeem(conn, query_setup.authorization, project_id, now)?.map_err(
            |end| {
                InsertRefusal::Refused(issue_error(
                    "Failed to finish a setup",
                    "A request that was open is not:",
                    format!("{end:?}"),
                ))
            },
        )?;
        Ok(set_up)
    }

    fn project(
        &self,
        conn: &mut DbConnection,
        query_user: &QueryUser,
        place: SetupPlace,
    ) -> Result<SetUp, InsertRefusal> {
        let (organization, name, visibility) = match place {
            SetupPlace::Existing(query_project) => {
                return Ok(SetUp {
                    query_project,
                    is_new_project: false,
                    is_new_organization: false,
                });
            },
            SetupPlace::New {
                organization,
                name,
                visibility,
            } => (organization, name, visibility),
        };
        let is_new_organization = organization.is_none();
        let query_organization = if let Some(query_organization) = organization {
            query_organization
        } else {
            InsertUser::personal_organization(conn, query_user).map_err(InsertRefusal::Refused)?
        };
        let project = JsonNewProject {
            name,
            slug: None,
            url: self.url.clone(),
            visibility: Some(visibility),
        };
        Ok(SetUp {
            query_project: QueryProject::insert_numbered(
                conn,
                &query_organization,
                project,
                query_user.id,
            )?,
            is_new_project: true,
            is_new_organization,
        })
    }
}

/// What the exchange of a setup's code made.
pub(crate) struct SetUp {
    query_project: QueryProject,
    is_new_project: bool,
    is_new_organization: bool,
}

impl SetUp {
    pub(crate) fn project(&self) -> ProjectUuid {
        self.query_project.uuid
    }

    /// Tell the rest of the server of it, once the transaction has committed.
    pub(crate) async fn committed(&self, log: &Logger, context: &ApiContext) {
        #[cfg(feature = "otel")]
        if self.is_new_organization {
            bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::OrganizationCreate);
        }
        if self.is_new_project {
            QueryProject::created(log, context, &self.query_project).await;
        }
    }
}

fn web_url(repository: &RepositoryUrl) -> Option<Url> {
    repository.as_ref().parse().ok()
}

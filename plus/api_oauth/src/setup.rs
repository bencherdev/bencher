use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet, VecDeque},
};

use bencher_billing::PlanId;
use bencher_endpoint::{CorsResponse, Endpoint, Get, ResponseOk};
use bencher_github_client::{GitHubHost, GitHubRepositoryRead};
use bencher_json::{
    DateTime, GitHubActionsIssuer, GitHubRepositoryId, GitHubRepositoryName, JsonSetupChoice,
    JsonSetupNext, JsonSetupOptions, JsonSetupOrganization, JsonSetupProject, JsonSetupProposal,
    JsonSetupRemote, JsonSetupRepository, OAuthAuthorizationUuid, OrganizationUuid, PlanLevel,
    ProjectResourceId, ProjectUuid, RepositoryKey, RepositoryUrl, RepositoryVisibility, ResourceId,
    ResourceName, SetupMatch, SetupPrivate, UserUuid,
    project::{Visibility, ci::JsonNewCiAccess},
};
use bencher_rbac::organization;
use bencher_schema::{
    auth_conn,
    context::{ApiContext, DbConnection},
    error::{ErrorCode, api_error, issue_error},
    model::{
        organization::{
            OrganizationId, QueryOrganization,
            license::OrganizationLicense,
            plan::{QueryPlan, billing_unavailable, in_time},
        },
        project::{
            ProjectId, QueryProject,
            ci_access::{CiGrant, CiHolds, QueryCiAccess},
            project_setup::{
                ApprovedRepository, ManagedProjects, ProjectRepository, SetupApproval, github_name,
                github_url, read_repository,
            },
            setup_steps::SetupStepsReader,
        },
        stored_json::StoredJson,
        user::{
            auth::{AuthUser, BearerToken},
            oauth_setup::{OAuthSetupCheckout, QueryOAuthSetup},
        },
    },
    schema,
};
use diesel::{
    ExpressionMethods as _, JoinOnDsl as _, OptionalExtension as _, QueryDsl as _,
    RunQueryDsl as _, SelectableHelper as _, dsl::max,
};
use dropshot::{HttpError, Path, RequestContext, endpoint};
use futures_concurrency::future::{Join as _, TryJoin as _};

use crate::{
    authorization::{NOT_FOUND, OAuthAuthorizationParams, with_setup},
    checkout::{Checkout, offered, sessions},
    judge::{SetupPlace, judge},
};

const NEEDS_A_SESSION: &str =
    "Only a browser session can see what a setup can be for. Sign in to see it.";
const PROJECT: &str = "Failed to view a project that a setup names";
const HOLDS: &str = "Failed to view what holds the CI access of a project";
/// The git remote that leads to the repository that a fork is of.
const UPSTREAM: &str = "upstream";

#[endpoint {
    method = OPTIONS,
    path = "/v0/oauth/authorizations/{authorization}/setup",
    unpublished = true,
}]
pub async fn oauth_setup_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<OAuthAuthorizationParams>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into()]))
}

/// View what a proposed setup can be for
///
/// View the repositories, organizations, and projects that the user of the session can choose from
/// for the setup that the Bencher CLI proposes, and what is selected at first.
/// Only a browser session can view them. Once a user has approved the request, nobody else can.
#[endpoint {
    method = GET,
    path = "/v0/oauth/authorizations/{authorization}/setup",
    unpublished = true,
}]
pub async fn oauth_setup_get(
    rqctx: RequestContext<ApiContext>,
    bearer_token: BearerToken,
    path_params: Path<OAuthAuthorizationParams>,
) -> Result<ResponseOk<JsonSetupOptions>, HttpError> {
    let context = rqctx.context();
    let auth_user = AuthUser::from_token(context, bearer_token).await?;
    if !auth_user.is_session() {
        return Err(api_error(ErrorCode::SessionRequired, NEEDS_A_SESSION));
    }
    let OAuthAuthorizationParams { authorization } = path_params.into_inner();
    let json = get_inner(context, authorization, &auth_user).await?;
    Ok(Get::auth_response_ok(json))
}

async fn get_inner(
    context: &ApiContext,
    authorization: OAuthAuthorizationUuid,
    auth_user: &AuthUser,
) -> Result<JsonSetupOptions, HttpError> {
    let now = context.clock.now();
    let not_found = || api_error(ErrorCode::OAuthRequestNotFound, NOT_FOUND);
    let (query_authorization, query_setup, _) = with_setup(context, authorization).await?;
    let query_setup = query_setup.ok_or_else(not_found)?;
    let is_open = query_setup.is_open(&query_authorization, now);
    let is_readers = query_setup
        .user_id
        .map_or(is_open, |user_id| user_id == auth_user.id);
    if !is_readers {
        return Err(not_found());
    }
    let StoredJson(proposal) = &query_setup.proposal;
    let plans = context.biller.is_some();
    if !is_open {
        let stored = stored_checkouts(auth_conn!(context), auth_user, &query_setup, now)?;
        let checkouts = Checkout::read(context, auth_user, stored, now).await?;
        return Ok(JsonSetupOptions {
            repositories: Vec::new(),
            organizations: Vec::new(),
            projects: Vec::new(),
            no_access: Vec::new(),
            new_name: proposal.name.clone(),
            selected: nothing(None),
            next: None,
            checkout: offered(checkouts, authorization),
            plans,
        });
    }

    let issuer = CiGrant::issuer(context).await?.ok();
    let remotes = proposal.repositories.clone();
    let (repositories, is_given) = (
        Repository::list(context, auth_user.uuid, remotes, now),
        ServerAccess::is_given(context, &proposal.repositories, now),
    )
        .join()
        .await;
    let repositories = repositories?;
    let access = ServerAccess {
        issuer: issuer.as_ref(),
        is_given: is_given?,
    };
    let Rows {
        matches,
        projects,
        organizations,
        chosen,
        checkouts,
    } = auth_conn!(context, |conn| Rows::read(
        conn,
        context,
        auth_user,
        &query_setup,
        &repositories,
        access,
        now,
    ))?;
    let (organizations, sessions) = in_time(
        (
            with_plans(context, auth_user, organizations),
            sessions(context, checkouts),
        )
            .try_join(),
    )
    .await?;
    let checkouts = Checkout::list(sessions, &organizations);

    let new_name = new_name(proposal, &matches);
    let selected = chosen.unwrap_or_else(|| {
        first_choice(
            repositories.first(),
            &matches.selected,
            &new_name,
            &organizations,
        )
    });
    let forecast = Forecast {
        context,
        auth_user,
        query_setup: &query_setup,
        access,
        now,
    };
    let next = forecast.next(auth_conn!(context), &repositories)?;
    Ok(JsonSetupOptions {
        repositories: repositories
            .into_iter()
            .map(|repository| repository.into_json(access))
            .collect(),
        organizations,
        projects,
        no_access: matches.no_access,
        new_name,
        selected,
        next,
        checkout: offered(checkouts, authorization),
        plans,
    })
}

/// The checkouts that can matter to the reader: the one of this setup, which nobody else has pressed
/// Approve for, and those of their other setups.
fn stored_checkouts(
    conn: &mut DbConnection,
    reader: &AuthUser,
    query_setup: &QueryOAuthSetup,
    now: DateTime,
) -> Result<Vec<OAuthSetupCheckout>, HttpError> {
    let others = QueryOAuthSetup::checkouts(conn, reader.id, None, now)
        .map_err(failed("Failed to list the checkouts of a user"))?
        .into_iter()
        .filter(|checkout| checkout.authorization != query_setup.authorization);
    Ok(query_setup
        .to_checkout()
        .into_iter()
        .chain(others)
        .collect())
}

/// What is selected for the first `repository` when the reader has chosen nothing yet.
fn first_choice(
    repository: Option<&Repository>,
    selected: &Selected,
    new_name: &ResourceName,
    organizations: &[JsonSetupOrganization],
) -> JsonSetupChoice {
    let nothing = nothing(repository.map(|repository| repository.remote.repository.clone()));
    match selected {
        Selected::Existing(project) => JsonSetupChoice {
            project: Some(*project),
            ..nothing
        },
        Selected::New => {
            let is_public = repository
                .is_some_and(|repository| repository.visibility() == RepositoryVisibility::Public);
            new_project(nothing, new_name.clone(), organizations, is_public)
        },
        Selected::Nothing => nothing,
    }
}

/// The choice of `repository`, with no project.
fn nothing(repository: Option<RepositoryUrl>) -> JsonSetupChoice {
    JsonSetupChoice {
        repository,
        project: None,
        organization: None,
        name: None,
        visibility: None,
        pro: false,
    }
}

/// The choice of a new project: public only for a repository that the server read as public, and
/// else private, where the organization has a plan or the reader can buy one.
fn new_project(
    choice: JsonSetupChoice,
    name: ResourceName,
    organizations: &[JsonSetupOrganization],
    is_public: bool,
) -> JsonSetupChoice {
    let organization = home(organizations, !is_public);
    let private = organization.map(|organization| organization.private);
    let pro = !is_public && private == Some(SetupPrivate::Upgrade);
    JsonSetupChoice {
        organization: organization.and_then(|organization| organization.uuid),
        name: Some(name),
        visibility: if is_public {
            Some(Visibility::Public)
        } else {
            (pro || private == Some(SetupPrivate::Available)).then_some(Visibility::Private)
        },
        pro,
        ..choice
    }
}

/// The organization for a new project: the first one that has a plan or else can buy one, if the
/// project needs it.
fn home(
    organizations: &[JsonSetupOrganization],
    needs_plan: bool,
) -> Option<&JsonSetupOrganization> {
    let first = |private: Option<SetupPrivate>| {
        organizations.iter().find(|organization| {
            organization.create && private.is_none_or(|private| organization.private == private)
        })
    };
    needs_plan
        .then(|| {
            first(Some(SetupPrivate::Available)).or_else(|| first(Some(SetupPrivate::Upgrade)))
        })
        .flatten()
        .or_else(|| first(None))
}

/// Where a new project goes.
#[derive(Debug)]
pub(crate) struct Home {
    /// None for the personal organization that the setup makes.
    pub organization: Option<OrganizationUuid>,
    /// Whether it has the plan that the project needs, if it needs one.
    pub private: SetupPrivate,
    /// The subscription that this was judged by, if the project needs a plan. One that has ended
    /// counts too.
    pub subscription: Option<PlanId>,
}

impl Default for Home {
    /// The home of a project that needs no plan.
    fn default() -> Self {
        Self {
            organization: None,
            private: SetupPrivate::Available,
            subscription: None,
        }
    }
}

impl Home {
    /// The `chosen` organization, or else the one that the options would select, since a person who
    /// had none may have got one. Its plan is judged as the options judge it, so what the page
    /// offers is what a press can have.
    pub(crate) async fn read(
        context: &ApiContext,
        auth_user: &AuthUser,
        chosen: Option<OrganizationUuid>,
        needs_plan: bool,
        now: DateTime,
    ) -> Result<Self, HttpError> {
        let organizations = auth_conn!(context, |conn| {
            let reader = auth_user.without_admin(conn)?;
            Organization::read(conn, context, &reader, &[], now)
        })?
        .into_iter()
        .filter(|Organization { json, plan: _ }| chosen.is_none() || json.uuid == chosen)
        .collect::<Vec<_>>();
        if !needs_plan {
            return Ok(Self {
                organization: chosen.or_else(|| first_uuid(organizations)),
                ..Self::default()
            });
        }
        let mut subscriptions = organizations
            .iter()
            .filter_map(|Organization { json, plan }| {
                Some((json.uuid?, plan.as_ref()?.subscription()?))
            })
            .collect::<HashMap<_, _>>();
        let organizations = in_time(with_plan(context, organizations)).await?;
        let home = home(&organizations, needs_plan);
        let organization = chosen.or_else(|| home.and_then(|home| home.uuid));
        Ok(Self {
            organization,
            private: home.map_or(SetupPrivate::Unavailable, |home| home.private),
            subscription: organization.and_then(|uuid| subscriptions.remove(&uuid)),
        })
    }

    /// The organization for a new project that needs no plan.
    pub(crate) fn first(
        conn: &mut DbConnection,
        context: &ApiContext,
        reader: &AuthUser,
        now: DateTime,
    ) -> Result<Option<OrganizationUuid>, HttpError> {
        Organization::read(conn, context, reader, &[], now).map(first_uuid)
    }
}

fn first_uuid(organizations: Vec<Organization>) -> Option<OrganizationUuid> {
    organizations
        .into_iter()
        .next()
        .and_then(|Organization { json, plan: _ }| json.uuid)
}

/// The subscription of the organization as the server stores it.
pub(crate) fn subscription(
    conn: &mut DbConnection,
    organization: OrganizationUuid,
) -> diesel::QueryResult<Option<PlanId>> {
    let plan = schema::plan::table
        .inner_join(
            schema::organization::table
                .on(schema::plan::organization_id.eq(schema::organization::id)),
        )
        .filter(schema::organization::uuid.eq(organization))
        .select(QueryPlan::as_select())
        .first(conn)
        .optional()?;
    Ok(plan.as_ref().and_then(QueryPlan::subscription))
}

/// The repository that the person chose, with what the CLI says of it, if it is one that the
/// options name. GitHub is asked only for one that the proposal does not have.
pub(crate) async fn chosen_remote(
    context: &ApiContext,
    reader: UserUuid,
    proposal: &JsonSetupProposal,
    chosen: &RepositoryUrl,
    now: DateTime,
) -> Result<Option<JsonSetupRemote>, HttpError> {
    let is_chosen = |remote: &JsonSetupRemote| remote.repository == *chosen;
    let remotes = &proposal.repositories;
    if let Some(remote) = remotes.iter().find(|remote| is_chosen(remote)) {
        return Ok(Some(remote.clone()));
    }
    let repositories = Repository::list(context, reader, remotes.clone(), now).await?;
    Ok(repositories
        .into_iter()
        .map(|repository| repository.remote)
        .find(is_chosen))
}

/// Whether the server itself reads the repository as public.
pub(crate) async fn is_public(
    context: &ApiContext,
    reader: UserUuid,
    repository: &RepositoryUrl,
    now: DateTime,
) -> bool {
    let remote = JsonSetupRemote {
        repository: repository.clone(),
        remotes: Vec::new(),
        github: None,
    };
    Repository::read(context, reader, remote, now)
        .await
        .is_ok_and(|repository| repository.visibility() == RepositoryVisibility::Public)
}

/// The name for a new project: the slug that the command names, if it is no project of the reader,
/// or else the proposed one, with its directory if the repository has a project.
fn new_name(proposal: &JsonSetupProposal, matches: &Matches) -> ResourceName {
    let JsonSetupProposal {
        name,
        directory,
        project,
        ..
    } = proposal;
    if let Some(project @ ResourceId::Slug(slug)) = project
        && matches.no_access.contains(project)
    {
        return slug.clone().into();
    }
    directory
        .as_ref()
        .filter(|_| matches.has_project)
        .and_then(|directory| directory.as_ref().rsplit('/').next())
        .and_then(|directory| format!("{name}-{directory}").parse().ok())
        .unwrap_or_else(|| name.clone())
}

/// A repository that the reader can choose.
#[derive(Debug, Clone)]
struct Repository {
    /// The repository, with what the CLI says of it. All of that is a claim.
    remote: JsonSetupRemote,
    /// Its name, if it is on the server's one GitHub.
    name: Option<GitHubRepositoryName>,
    /// What GitHub shows to anyone at that name.
    read: Option<GitHubRepositoryRead>,
}

impl Repository {
    /// The proposed repositories, and those that GitHub leads to from there.
    async fn list(
        context: &ApiContext,
        reader: UserUuid,
        remotes: Vec<JsonSetupRemote>,
        now: DateTime,
    ) -> Result<Vec<Self>, HttpError> {
        let host = context.github_actions.host();
        let proposed = remotes
            .into_iter()
            .map(|remote| Self::read(context, reader, remote, now))
            .collect::<Vec<_>>()
            .join()
            .await
            .into_iter()
            .collect::<Result<Vec<_>, _>>()?;
        let keys = proposed.iter().map(Self::key).collect::<HashSet<_>>();
        let parents = proposed
            .iter()
            .filter_map(|repository| repository.parent(host))
            .map(|parent| (parent.key(), parent))
            .filter(|(key, _)| !keys.contains(key))
            .collect::<HashMap<_, _>>()
            .into_values()
            .map(|repository| {
                let remote = JsonSetupRemote {
                    repository,
                    remotes: Vec::new(),
                    github: None,
                };
                Self::read(context, reader, remote, now)
            })
            .collect::<Vec<_>>()
            .join()
            .await
            .into_iter()
            .collect::<Result<Vec<_>, _>>()?;
        Ok(arrange(host, proposed, parents))
    }

    /// GitHub is asked only for a repository that it can have.
    async fn read(
        context: &ApiContext,
        reader: UserUuid,
        remote: JsonSetupRemote,
        now: DateTime,
    ) -> Result<Self, HttpError> {
        let name = github_name(context.github_actions.host(), &remote.repository);
        let read = if let Some(name) = &name {
            read_repository(context, reader, name, now).await?
        } else {
            None
        };
        Ok(Self { remote, name, read })
    }

    fn key(&self) -> RepositoryKey {
        self.remote.repository.key()
    }

    fn is_upstream(&self) -> bool {
        self.remote
            .remotes
            .iter()
            .any(|remote| remote.as_ref() == UPSTREAM)
    }

    /// The parent of a fork that a git remote leads to.
    fn parent(&self, host: &GitHubHost) -> Option<RepositoryUrl> {
        if self.remote.remotes.is_empty() {
            return None;
        }
        github_url(host, self.read.as_ref()?.parent.as_ref()?)
    }

    /// The name that the repository has now, if it belongs to another owner.
    fn moved(&self) -> Option<&GitHubRepositoryName> {
        let name = self.name.as_ref()?;
        self.read
            .as_ref()
            .map(|read| &read.full_name)
            .filter(|full_name| !full_name.has_owner_of(name))
    }

    /// The same repository by its new name, which no git remote has.
    fn at_new_owner(&self, host: &GitHubHost) -> Option<Self> {
        let name = self.moved()?;
        Some(Self {
            remote: JsonSetupRemote {
                repository: github_url(host, name)?,
                remotes: Vec::new(),
                github: self.remote.github.clone(),
            },
            name: Some(name.clone()),
            read: self.read.clone(),
        })
    }

    /// Its ID on the server's one GitHub, which only the CLI knows for one that GitHub does not
    /// show.
    fn id(&self) -> Option<GitHubRepositoryId> {
        self.name.as_ref()?;
        self.read
            .as_ref()
            .map(|read| read.id)
            .or_else(|| self.remote.github.as_ref().map(|github| github.id))
    }

    fn visibility(&self) -> RepositoryVisibility {
        match &self.read {
            Some(read) if read.private => RepositoryVisibility::Private,
            Some(_) => RepositoryVisibility::Public,
            None => RepositoryVisibility::Unknown,
        }
    }

    fn to_project_repository(&self) -> ProjectRepository {
        ProjectRepository {
            url: self.remote.repository.clone(),
            id: self.id(),
        }
    }

    /// What the approval of this repository says of it to [`CiGrant::read`], if it can have CI access.
    /// While GitHub does not answer, the claims count as they do for a private repository: it can
    /// answer again by the exchange.
    fn to_approval(&self) -> Option<JsonNewCiAccess> {
        let (repository_id, owner_id) = self
            .remote
            .github
            .as_ref()
            .map(|github| (github.id, github.owner_id))
            .unzip();
        Some(JsonNewCiAccess {
            repository: self.name.clone()?,
            repository_id,
            owner_id,
            replace: false,
        })
    }

    /// What the exchange says of this repository, whose ID is `known` if the server can tell it.
    fn to_approved(
        &self,
        host: &GitHubHost,
        known: Option<GitHubRepositoryId>,
    ) -> ApprovedRepository {
        let Self { remote, name, read } = self;
        let claimed = remote.github.as_ref().filter(|_| name.is_some());
        let newest = read.as_ref().filter(|_| known.is_some());
        let newest = newest.and_then(|read| github_url(host, &read.full_name));
        ApprovedRepository {
            approved: remote.repository.key(),
            is_answered: newest.is_some(),
            url: newest.unwrap_or_else(|| remote.repository.clone()),
            id: known.or(claimed.map(|github| github.id)),
            owner_id: None,
            push: claimed.and_then(|github| github.push),
        }
    }

    fn into_json(self, access: ServerAccess<'_>) -> JsonSetupRepository {
        let is_given = access.is_given
            && self.to_approval().is_some_and(|approved| {
                CiGrant::repository(&approved, None, self.read.as_ref()).is_some()
            });
        JsonSetupRepository {
            github: self.name.is_some(),
            visibility: self.visibility(),
            ci: is_given,
            repository: self.remote.repository,
            remotes: self.remote.remotes,
        }
    }
}

/// The repositories, each once and in the order of the proposal, but for 2 rules. The parent of a
/// fork comes before the fork, and never before `upstream`. A repository that moved to another
/// owner comes by its new name before its old one.
/// `parents` are those that the proposal does not have.
fn arrange(
    host: &GitHubHost,
    proposed: Vec<Repository>,
    parents: Vec<Repository>,
) -> Vec<Repository> {
    let mut pending = proposed.into_iter().chain(parents).collect::<VecDeque<_>>();
    let mut listed = Vec::new();
    while let Some(repository) = pending.pop_front() {
        place(host, repository, &mut pending, &mut listed);
    }
    listed
}

/// List the repository, and with it each pending one that goes beside it.
fn place(
    host: &GitHubHost,
    repository: Repository,
    pending: &mut VecDeque<Repository>,
    listed: &mut Vec<Repository>,
) {
    let mut take = |url: &RepositoryUrl| {
        let key = url.key();
        let at = pending.iter().position(|pending| pending.key() == key)?;
        pending.remove(at)
    };
    let mut parent = repository.parent(host).and_then(|parent| take(&parent));
    let moved = repository
        .at_new_owner(host)
        .map(|moved| take(&moved.remote.repository).unwrap_or(moved))
        .filter(|moved| listed.iter().all(|listed| listed.key() != moved.key()));
    if !repository.is_upstream()
        && let Some(parent) = parent.take()
    {
        place(host, parent, pending, listed);
    }
    listed.extend(moved);
    listed.push(repository);
    if let Some(parent) = parent {
        place(host, parent, pending, listed);
    }
}

/// The CI access that this server gives.
#[derive(Clone, Copy)]
struct ServerAccess<'i> {
    /// Whose tokens the server takes, if it gives any repository access.
    issuer: Option<&'i GitHubActionsIssuer>,
    /// Whether an approval gives access now, for which the server has to reach GitHub too.
    is_given: bool,
}

impl ServerAccess<'_> {
    /// Whether an approval of one of `remotes` can give access now. GitHub is asked for its keys only
    /// for a repository that it can have.
    async fn is_given(
        context: &ApiContext,
        remotes: &[JsonSetupRemote],
        now: DateTime,
    ) -> Result<bool, HttpError> {
        let host = context.github_actions.host();
        let is_on_github = remotes
            .iter()
            .any(|remote| github_name(host, &remote.repository).is_some());
        Ok(is_on_github && CiGrant::usable_issuer(context, now).await?.is_ok())
    }
}

/// What the exchange of an approval's code would do now.
struct Forecast<'f> {
    context: &'f ApiContext,
    auth_user: &'f AuthUser,
    query_setup: &'f QueryOAuthSetup,
    access: ServerAccess<'f>,
    now: DateTime,
}

impl Forecast<'_> {
    /// What comes once the code of the setup that the reader chose is used, if the exchange would take
    /// it. It asks the GitHub App nothing, it expects that GitHub answers at the exchange, and the
    /// exchange judges again.
    fn next(
        &self,
        conn: &mut DbConnection,
        repositories: &[Repository],
    ) -> Result<Option<JsonSetupNext>, HttpError> {
        let Self {
            context,
            auth_user,
            query_setup,
            access,
            now,
        } = *self;
        let Some(StoredJson(chosen)) = &query_setup.choice else {
            return Ok(None);
        };
        let listed = chosen.repository.as_ref().map(|chosen| {
            let is_chosen = |repository: &&Repository| repository.remote.repository == *chosen;
            repositories.iter().find(is_chosen)
        });
        if matches!(listed, Some(None)) {
            return Ok(None);
        }
        let repository = listed.flatten();
        let reader = auth_user.without_admin(conn)?;
        let organization = chosen.organization;
        let place = judge(conn, context, &reader, query_setup, chosen, organization)?;
        let query_project = match place {
            Ok(SetupPlace::Existing(query_project)) => Some(query_project),
            Ok(SetupPlace::New { .. }) => None,
            Err(_) => return Ok(None),
        };
        let holds = if let Some(query_project) = &query_project {
            CiHolds::read(conn, query_project.id).map_err(failed(HOLDS))?
        } else {
            CiHolds::default()
        };

        let issuer = access.issuer.filter(|_| access.is_given);
        let approved = repository.zip(issuer).and_then(|(repository, issuer)| {
            let approved = repository.to_approval()?;
            let read = repository.read.as_ref();
            let known = holds.repository(context, &approved, read)?;
            Some((known, holds.allow(context, issuer, &approved, read, now)))
        });
        let (known, is_given) = approved.unzip();
        let host = context.github_actions.host();
        let approval = SetupApproval {
            repository: repository.map(|repository| repository.to_approved(host, known)),
            default_branch: None,
            directory: None,
            agent: None,
            user_id: reader.user.id,
            grant_id: None,
        };
        let steps = SetupStepsReader {
            github: &context.github_actions,
            issuer: access.issuer,
            linking: context.github_linking(conn)?,
            manages: true,
            now,
        };
        steps
            .after(
                conn,
                query_project.as_ref(),
                approval,
                is_given == Some(true),
            )
            .map(Some)
    }
}

/// What the server stores that a setup can be for.
struct Rows {
    matches: Matches,
    projects: Vec<JsonSetupProject>,
    organizations: Vec<Organization>,
    /// What the reader chose before, as long as they still can: on this request, or else for the
    /// same repository in a setup that waits for a payment.
    chosen: Option<JsonSetupChoice>,
    checkouts: Vec<OAuthSetupCheckout>,
}

impl Rows {
    fn read(
        conn: &mut DbConnection,
        context: &ApiContext,
        auth_user: &AuthUser,
        query_setup: &QueryOAuthSetup,
        repositories: &[Repository],
        access: ServerAccess<'_>,
        now: DateTime,
    ) -> Result<Self, HttpError> {
        // The sign-in of the Bencher CLI that the setup makes has no server admin.
        let reader = &auth_user.without_admin(conn)?;
        let managed = &ManagedProjects::new(&context.rbac, reader);
        let StoredJson(proposal) = &query_setup.proposal;
        let matches = Matches::read(conn, context, managed, proposal, repositories, now)?;
        let organizations = Organization::read(conn, context, reader, &matches.projects, now)?;
        let repository = repositories.first();
        let recorded = query_setup.choice.clone().map(|StoredJson(choice)| choice);
        let recorded = still_possible(conn, managed, &organizations, recorded)?;
        let chosen = if let (None, Some(repository)) = (&recorded, repository) {
            let unfinished = QueryOAuthSetup::unfinished_choice(conn, reader.id, &repository.key())
                .map_err(failed("Failed to view the unfinished setup of a user"))?;
            still_possible(conn, managed, &organizations, unfinished)?
        } else {
            recorded
        };
        let projects = matches
            .projects
            .iter()
            .map(|(project, matched)| {
                project_json(conn, context, project, *matched, repositories, access, now)
            })
            .collect::<Result<_, _>>()?;
        Ok(Self {
            matches,
            projects,
            organizations,
            chosen,
            checkouts: stored_checkouts(conn, reader, query_setup, now)?,
        })
    }
}

/// The projects that the proposal leads to.
struct Matches {
    /// Those that the reader can manage, the best match first.
    projects: Vec<(QueryProject, SetupMatch)>,
    /// Those that the proposal names and that the reader cannot manage. Nothing says whether such
    /// a project exists.
    no_access: Vec<ProjectResourceId>,
    /// Whether a project of the reader names the proposed repository.
    has_project: bool,
    selected: Selected,
}

/// The project that is selected at first.
enum Selected {
    Existing(ProjectUuid),
    New,
    Nothing,
}

impl Matches {
    fn read(
        conn: &mut DbConnection,
        context: &ApiContext,
        managed: &ManagedProjects,
        proposal: &JsonSetupProposal,
        repositories: &[Repository],
        now: DateTime,
    ) -> Result<Self, HttpError> {
        let mut no_access = Vec::new();
        let mut find = |conn: &mut DbConnection, id: &ProjectResourceId| {
            let project = managed.find(conn, id).map_err(failed(PROJECT))?;
            if project.is_none() && !no_access.contains(id) {
                no_access.push(id.clone());
            }
            Ok::<_, HttpError>(project)
        };
        let flag = proposal
            .project
            .as_ref()
            .and_then(|id| find(conn, id).transpose())
            .transpose()?;
        let workflows = proposal
            .workflow_projects
            .iter()
            .filter_map(|id| find(conn, id).transpose())
            .collect::<Result<Vec<_>, _>>()?;
        let github = &context.github_actions;
        let named = repositories
            .iter()
            .map(|repository| {
                repository
                    .to_project_repository()
                    .projects(conn, github.host(), github.issuer(), managed, now)
                    .map_err(failed("Failed to list the projects of a repository"))
            })
            .collect::<Result<Vec<_>, _>>()?;

        let proposed = named.first().map_or(&[][..], Vec::as_slice);
        let selected = if proposal.project.is_some() {
            flag.as_ref().map_or(Selected::Nothing, |project| {
                Selected::Existing(project.uuid)
            })
        } else if let [project] = proposed {
            Selected::Existing(project.uuid)
        } else if proposed.is_empty() && proposal.workflow_projects.is_empty() {
            Selected::New
        } else {
            // The word of a workflow counts only between projects that name the repository, since
            // the checkout can be a stranger's.
            let mut both = proposed
                .iter()
                .filter(|project| workflows.iter().any(|named| named.id == project.id));
            match (both.next(), both.next()) {
                (Some(project), None) => Selected::Existing(project.uuid),
                _ => Selected::Nothing,
            }
        };
        let has_project = !proposed.is_empty();

        let mut listed = HashSet::new();
        let projects = flag
            .into_iter()
            .map(|project| (project, SetupMatch::Flag))
            .chain(
                named
                    .into_iter()
                    .flatten()
                    .map(|project| (project, SetupMatch::Repository)),
            )
            .chain(
                workflows
                    .into_iter()
                    .map(|project| (project, SetupMatch::Workflow)),
            )
            .filter(|(project, _)| listed.insert(project.id))
            .collect();
        Ok(Self {
            projects,
            no_access,
            has_project,
            selected,
        })
    }
}

/// The repositories whose CI gets access to the project, if an approval is for both. This is a
/// forecast: the exchange judges again.
fn ci_repositories(
    conn: &mut DbConnection,
    context: &ApiContext,
    project_id: ProjectId,
    repositories: &[Repository],
    access: ServerAccess<'_>,
    now: DateTime,
) -> Result<Vec<RepositoryUrl>, HttpError> {
    let Some(issuer) = access.issuer.filter(|_| access.is_given) else {
        return Ok(Vec::new());
    };
    let holds = CiHolds::read(conn, project_id).map_err(failed(HOLDS))?;
    Ok(repositories
        .iter()
        .filter(|repository| {
            repository.to_approval().is_some_and(|approved| {
                holds.allow(context, issuer, &approved, repository.read.as_ref(), now)
            })
        })
        .map(|repository| repository.remote.repository.clone())
        .collect())
}

fn project_json(
    conn: &mut DbConnection,
    context: &ApiContext,
    query_project: &QueryProject,
    matched: SetupMatch,
    repositories: &[Repository],
    access: ServerAccess<'_>,
    now: DateTime,
) -> Result<JsonSetupProject, HttpError> {
    let github = &context.github_actions;
    let linking = context.github_linking(conn)?;
    let project_id = query_project.id;
    let own = repositories
        .first()
        .map(|repository| {
            repository.to_project_repository().known_to(
                conn,
                github.host(),
                github.issuer(),
                project_id,
                now,
            )
        })
        .transpose()
        .map_err(failed("Failed to view the repository of a project"))?
        .and_then(|own| own.to_setup_repository(github.host()));
    Ok(JsonSetupProject {
        uuid: query_project.uuid,
        name: query_project.name.clone(),
        slug: query_project.slug.clone(),
        organization: query_project.organization(conn)?.uuid,
        visibility: query_project.visibility,
        repository: ProjectRepository::of(conn, github.host(), github.issuer(), project_id, now)
            .map_err(failed("Failed to view the repository of a project"))?
            .map(|repository| repository.url),
        matched,
        ci: QueryCiAccess::setup(conn, project_id, own.as_ref(), access.issuer, linking, now)?,
        ci_repositories: Some(ci_repositories(
            conn,
            context,
            project_id,
            repositories,
            access,
            now,
        )?),
    })
}

/// What the reader chose before, unless its project is deleted or they have lost the role that it
/// needs.
fn still_possible(
    conn: &mut DbConnection,
    managed: &ManagedProjects,
    organizations: &[Organization],
    choice: Option<JsonSetupChoice>,
) -> Result<Option<JsonSetupChoice>, HttpError> {
    let Some(choice) = choice else {
        return Ok(None);
    };
    let is_possible = if let Some(project) = choice.project {
        managed
            .find(conn, &ResourceId::Uuid(project))
            .map_err(failed(PROJECT))?
            .is_some()
    } else {
        organizations
            .iter()
            .any(|Organization { json, plan: _ }| json.create && json.uuid == choice.organization)
    };
    Ok(is_possible.then_some(choice))
}

/// An organization, and its plan as the server stores it.
struct Organization {
    json: JsonSetupOrganization,
    plan: Option<QueryPlan>,
}

impl Organization {
    /// The organizations where the reader can make a project: the one with the newest report first,
    /// then the reader's own, then by name. Those of `projects` where they cannot come after.
    /// A reader who can make a project in none gets the personal organization that a setup makes.
    fn read(
        conn: &mut DbConnection,
        context: &ApiContext,
        reader: &AuthUser,
        projects: &[(QueryProject, SetupMatch)],
        now: DateTime,
    ) -> Result<Vec<Self>, HttpError> {
        let create = reader
            .organizations(&context.rbac, organization::Permission::Create)
            .into_iter()
            .collect::<HashSet<_>>();
        let ids = projects
            .iter()
            .map(|(project, _)| project.organization_id)
            .chain(create.iter().copied())
            .collect::<HashSet<_>>();
        let mut query_organizations = schema::organization::table
            .filter(schema::organization::id.eq_any(&ids))
            .filter(schema::organization::deleted.is_null())
            .load::<QueryOrganization>(conn)
            .map_err(failed("Failed to list the organizations of a user"))?;
        let mut plans = if context.biller.is_some() {
            schema::plan::table
                .filter(schema::plan::organization_id.eq_any(&ids))
                .load::<QueryPlan>(conn)
                .map_err(failed("Failed to list the plans of a user"))?
                .into_iter()
                .map(|plan| (plan.organization_id, plan))
                .collect()
        } else {
            HashMap::new()
        };
        let newest_reports = newest_reports(conn, &create)?;
        query_organizations.sort_by_cached_key(|organization| {
            (
                !create.contains(&organization.id),
                Reverse(newest_reports.get(&organization.id).copied()),
                organization.uuid != reader.uuid.into(),
                organization.name.clone(),
            )
        });

        let personal = create.is_empty().then(|| Self {
            json: JsonSetupOrganization {
                uuid: None,
                name: reader.name.clone().into(),
                slug: None,
                create: true,
                plan: None,
                private: SetupPrivate::Unavailable,
                trial: false,
            },
            plan: None,
        });
        Ok(personal
            .into_iter()
            .chain(query_organizations.into_iter().map(|organization| {
                let license = OrganizationLicense::get_valid(&context.licensor, &organization, now);
                Self {
                    plan: plans.remove(&organization.id),
                    json: JsonSetupOrganization {
                        create: create.contains(&organization.id),
                        uuid: Some(organization.uuid),
                        name: organization.name,
                        slug: Some(organization.slug),
                        plan: None,
                        private: if license.is_some() {
                            SetupPrivate::Available
                        } else {
                            SetupPrivate::Unavailable
                        },
                        trial: false,
                    },
                }
            }))
            .collect())
    }

    /// The organization with its plan as Stripe has it now, on a server that sells plans.
    async fn with_plan(self, context: &ApiContext) -> Result<JsonSetupOrganization, HttpError> {
        let Self { json, plan } = self;
        let Some(biller) = &context.biller else {
            return Ok(json);
        };
        let live = if let Some(plan) = &plan {
            plan.live(biller)
                .await
                .map_err(|e| billing_unavailable(&e))?
        } else {
            None
        };
        // The plan of a Self-Hosted deal is for the organization of another server.
        let is_metered = plan.is_some_and(|plan| plan.metered_plan.is_some());
        Ok(JsonSetupOrganization {
            plan: Some(live.map_or(PlanLevel::Free, |(level, _)| level)),
            private: match live {
                Some((_, status)) if !status.is_active() => SetupPrivate::Inactive,
                Some(_) if is_metered => SetupPrivate::Available,
                None if json.create => SetupPrivate::Upgrade,
                Some(_) | None => SetupPrivate::Unavailable,
            },
            ..json
        })
    }
}

/// When the newest report of each organization that has one was made. One seek for each project.
fn newest_reports(
    conn: &mut DbConnection,
    organizations: &HashSet<OrganizationId>,
) -> Result<HashMap<OrganizationId, i64>, HttpError> {
    let newest_report = schema::report::table
        .filter(schema::report::project_id.eq(schema::project::id))
        .select(max(schema::report::created))
        .single_value();
    let projects = schema::project::table
        .filter(schema::project::organization_id.eq_any(organizations))
        .filter(schema::project::deleted.is_null())
        .select((schema::project::organization_id, newest_report))
        .load::<(OrganizationId, Option<DateTime>)>(conn)
        .map_err(failed("Failed to list the newest reports of a user"))?;
    let mut newest = HashMap::new();
    for (organization_id, created) in projects {
        if let Some(created) = created.map(|created| created.timestamp()) {
            let entry = newest.entry(organization_id).or_insert(created);
            *entry = created.max(*entry);
        }
    }
    Ok(newest)
}

/// Those of the organizations where the reader can buy a plan, with the plans that they have now.
pub(crate) async fn buyers(
    context: &ApiContext,
    auth_user: &AuthUser,
    uuids: HashSet<OrganizationUuid>,
    now: DateTime,
) -> Result<Vec<JsonSetupOrganization>, HttpError> {
    let organizations = auth_conn!(context, |conn| {
        let reader = auth_user.without_admin(conn)?;
        Organization::read(conn, context, &reader, &[], now)
    })?
    .into_iter()
    .filter(|Organization { json, plan: _ }| json.uuid.is_some_and(|uuid| uuids.contains(&uuid)))
    .collect();
    with_plan(context, organizations).await
}

async fn with_plan(
    context: &ApiContext,
    organizations: Vec<Organization>,
) -> Result<Vec<JsonSetupOrganization>, HttpError> {
    organizations
        .into_iter()
        .map(|organization| organization.with_plan(context))
        .collect::<Vec<_>>()
        .try_join()
        .await
}

/// The organizations with their plans, and with the trial that a plan would start with.
async fn with_plans(
    context: &ApiContext,
    auth_user: &AuthUser,
    organizations: Vec<Organization>,
) -> Result<Vec<JsonSetupOrganization>, HttpError> {
    let mut organizations = with_plan(context, organizations).await?;
    // The trial is of the user who buys, whichever organization it is for.
    if let Some(biller) = &context.biller
        && organizations
            .iter()
            .any(|organization| organization.private == SetupPrivate::Upgrade)
        && biller
            .starts_trial(&auth_user.email)
            .await
            .map_err(|e| billing_unavailable(&e))?
    {
        for organization in &mut organizations {
            organization.trial = organization.private == SetupPrivate::Upgrade;
        }
    }
    Ok(organizations)
}

fn failed(message: &'static str) -> impl Fn(diesel::result::Error) -> HttpError {
    move |error| issue_error(message, message, error)
}

#[cfg(test)]
mod tests {
    use bencher_github_client::{GitHubHost, GitHubRepositoryRead};
    use bencher_json::{GitHubRepositoryName, JsonSetupGitHub, JsonSetupRemote};

    use super::{Repository, arrange, github_url};

    /// The ID of each parent, and of each fork.
    const PARENT: u64 = 1;
    const FORK: u64 = 2;

    fn name(name: &str) -> GitHubRepositoryName {
        name.parse().unwrap()
    }

    /// The repository at `full_name`, which the git remote `remote` leads to and which GitHub
    /// answers as `now`, a fork of `parent`.
    fn repository(
        full_name: &str,
        remote: Option<&str>,
        now: Option<&str>,
        parent: Option<&str>,
    ) -> Repository {
        let id = if parent.is_some() { FORK } else { PARENT };
        Repository {
            remote: JsonSetupRemote {
                repository: github_url(&GitHubHost::default(), &name(full_name)).unwrap(),
                remotes: remote
                    .into_iter()
                    .map(|remote| remote.parse().unwrap())
                    .collect(),
                github: None,
            },
            name: Some(name(full_name)),
            read: now.map(|now| GitHubRepositoryRead {
                id: id.try_into().unwrap(),
                owner_id: 9.try_into().unwrap(),
                full_name: name(now),
                private: false,
                parent: parent.map(name),
            }),
        }
    }

    /// The same, with what the GitHub CLI said of it.
    fn claimed(repository: Repository, push: Option<bool>) -> Repository {
        Repository {
            remote: JsonSetupRemote {
                github: Some(JsonSetupGitHub {
                    id: PARENT.try_into().unwrap(),
                    owner_id: 9.try_into().unwrap(),
                    private: false,
                    fork_of: None,
                    push,
                }),
                ..repository.remote
            },
            ..repository
        }
    }

    /// The names of the repositories in their order, each with its claim that the person can push.
    fn listed(proposed: Vec<Repository>, parents: Vec<Repository>) -> Vec<(String, Option<bool>)> {
        arrange(&GitHubHost::default(), proposed, parents)
            .into_iter()
            .map(|repository| {
                let push = repository.remote.github.and_then(|github| github.push);
                (repository.name.unwrap().to_string(), push)
            })
            .collect()
    }

    fn names(proposed: Vec<Repository>, parents: Vec<Repository>) -> Vec<String> {
        listed(proposed, parents)
            .into_iter()
            .map(|(name, _)| name)
            .collect()
    }

    fn plain(full_name: &str, remote: &str) -> Repository {
        repository(full_name, Some(remote), Some(full_name), None)
    }

    fn fork(full_name: &str, remote: &str, parent: &str) -> Repository {
        repository(full_name, Some(remote), Some(full_name), Some(parent))
    }

    /// A parent that the server found.
    fn found(full_name: &str) -> Repository {
        repository(full_name, None, Some(full_name), None)
    }

    // Kills a push claim that the server makes up, or that it drops.
    #[test]
    fn only_the_cli_says_whether_the_person_can_push() {
        let parent = "acme/widgets";
        let own = claimed(fork("ada/widgets", "origin", parent), Some(true));
        let own_push = ("ada/widgets".to_owned(), Some(true));
        assert_eq!(
            listed(vec![own.clone()], vec![found(parent)]),
            [(parent.to_owned(), None), own_push.clone()]
        );
        for push in [Some(false), None] {
            assert_eq!(
                listed(vec![claimed(found(parent), push), own.clone()], Vec::new()),
                [(parent.to_owned(), push), own_push.clone()]
            );
        }
        // The CLI followed the same redirect, so what it said is of the new name too
        let moved = repository("ada/old", Some("origin"), Some("acme/new"), None);
        assert_eq!(
            listed(vec![claimed(moved, Some(false))], Vec::new()),
            [
                ("acme/new".to_owned(), Some(false)),
                ("ada/old".to_owned(), Some(false))
            ]
        );
    }

    // Kills a parent before `upstream`, one before a repository that is no fork of it, one listed
    // twice, and one that is lost.
    #[test]
    fn a_parent_comes_before_its_fork_and_never_before_upstream() {
        for (case, proposed, parents, expected) in [
            (
                "beside others",
                vec![
                    plain("acme/first", "a"),
                    fork("ada/widgets", "origin", "acme/widgets"),
                    plain("acme/last", "z"),
                ],
                vec![found("acme/widgets")],
                vec!["acme/first", "acme/widgets", "ada/widgets", "acme/last"],
            ),
            (
                "below upstream",
                vec![fork("bob/widgets", "upstream", "acme/widgets")],
                vec![found("acme/widgets")],
                vec!["bob/widgets", "acme/widgets"],
            ),
            (
                "of 2 forks",
                vec![
                    fork("ada/widgets", "origin", "acme/widgets"),
                    fork("bob/widgets", "bob", "Acme/Widgets"),
                ],
                vec![found("acme/widgets")],
                vec!["acme/widgets", "ada/widgets", "bob/widgets"],
            ),
            (
                "a remote that the CLI listed later",
                vec![
                    fork("ada/widgets", "origin", "acme/widgets"),
                    plain("acme/widgets", "source"),
                ],
                vec![],
                vec!["acme/widgets", "ada/widgets"],
            ),
            (
                "that is a fork too",
                vec![
                    fork("ada/widgets", "origin", "bob/widgets"),
                    fork("bob/widgets", "bob", "acme/widgets"),
                ],
                vec![found("acme/widgets")],
                vec!["acme/widgets", "bob/widgets", "ada/widgets"],
            ),
            (
                // The CLI added this one alone, so its own parent stays in its place
                "of a parent that is no remote",
                vec![
                    repository(
                        "bob/widgets",
                        None,
                        Some("bob/widgets"),
                        Some("acme/widgets"),
                    ),
                    fork("ada/widgets", "origin", "bob/widgets"),
                    plain("acme/widgets", "source"),
                ],
                vec![],
                vec!["bob/widgets", "ada/widgets", "acme/widgets"],
            ),
        ] {
            assert_eq!(names(proposed, parents), expected, "{case}");
        }
    }

    // Kills a moved repository that comes after its old name, that is listed twice, or that loses
    // the git remotes that lead to it.
    #[test]
    fn a_moved_repository_comes_before_its_old_name() {
        let moved = || repository("ada/old", Some("origin"), Some("acme/new"), None);
        let new = || plain("Acme/New", "other");
        for (case, proposed, expected) in [
            (
                "alone",
                vec![plain("acme/first", "a"), moved()],
                vec!["acme/first", "acme/new", "ada/old"],
            ),
            (
                "with the new name later",
                vec![moved(), new()],
                vec!["Acme/New", "ada/old"],
            ),
            (
                "with the new name before",
                vec![new(), moved()],
                vec!["Acme/New", "ada/old"],
            ),
            (
                "renamed under its owner",
                vec![repository(
                    "acme/old",
                    Some("origin"),
                    Some("Acme/new"),
                    None,
                )],
                vec!["acme/old"],
            ),
        ] {
            assert_eq!(names(proposed, Vec::new()), expected, "{case}");
        }
        let listed = arrange(&GitHubHost::default(), vec![moved(), new()], Vec::new());
        assert_eq!(listed[0].remote.remotes[0].as_ref(), "other");
        // A fork that moved has its parent before both of its names
        let fork = repository(
            "ada/old",
            Some("origin"),
            Some("bob/new"),
            Some("acme/widgets"),
        );
        assert_eq!(
            names(vec![fork], vec![found("acme/widgets")]),
            ["acme/widgets", "bob/new", "ada/old"]
        );
    }
}

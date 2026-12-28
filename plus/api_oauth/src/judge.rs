use bencher_billing::PlanId;
use bencher_json::{
    DateTime, JsonSetupChoice, OrganizationUuid, ProjectSlug, ProjectUuid, ResourceId,
    ResourceName, SetupPrivate, SetupRefusalReason, SetupTarget, project::Visibility,
};
use bencher_rbac::organization;
use bencher_schema::{
    auth_conn,
    context::{ApiContext, DbConnection},
    error::{BencherResource, ErrorCode, api_error, issue_error, resource_not_found_error},
    model::{
        organization::QueryOrganization,
        project::{InsertProject, QueryProject, project_setup::ManagedProjects},
        user::{auth::AuthUser, oauth_setup::QueryOAuthSetup},
    },
    schema,
};
use diesel::{ExpressionMethods as _, QueryDsl as _, RunQueryDsl as _, dsl::exists};
use dropshot::{ClientErrorStatusCode, HttpError};

use crate::setup::Home;

const GONE: &str = "it does not exist or was deleted";
const ROLE_LOST: &str = "You do not have the role that this setup needs: an organization's Leader can make a new project in it, and a project's Maintainer can set it up";
const LICENSE: &str = "The organization has no valid Bencher Plus license, which this setup needs for a private project";
const PLAN: &str = "The organization has no Bencher Plus plan, which this setup needs. Approve it with Pro, or choose a public project with Free.";
const INACTIVE: &str = "The organization's Bencher Plus plan is not active, so it cannot have a private project now. Repair the payment under Billing in the Bencher Console, and approve the setup again.";

/// Where a setup goes.
#[derive(Debug)]
pub(crate) enum SetupPlace {
    /// The project that the person chose, or that another approval of the same setup made.
    Existing(QueryProject),
    New {
        /// None for the personal organization that the setup makes.
        organization: Option<QueryOrganization>,
        name: ResourceName,
        visibility: Visibility,
    },
}

/// Why a setup cannot go where the person chose.
#[derive(Debug)]
pub(crate) enum SetupRefusal {
    ProjectGone(ProjectUuid),
    OrganizationGone(OrganizationUuid),
    RoleLost,
    /// The answer of the limit.
    CreationLimit(HttpError),
    /// Another approval of the same setup made this project, with this visibility.
    OtherVisibility(ProjectSlug, Visibility),
    /// The organization has no plan that the setup needs.
    PlanEnded(SetupPrivate),
}

impl SetupRefusal {
    pub(crate) fn reason(&self) -> SetupRefusalReason {
        match self {
            Self::ProjectGone(_) => SetupRefusalReason::ProjectGone,
            Self::OrganizationGone(_) => SetupRefusalReason::OrganizationGone,
            Self::RoleLost => SetupRefusalReason::RoleLost,
            Self::CreationLimit(_) => SetupRefusalReason::CreationLimit,
            Self::OtherVisibility(_, _) => SetupRefusalReason::OtherVisibility,
            Self::PlanEnded(_) => SetupRefusalReason::PlanEnded,
        }
    }

    /// The refusal as the person reads it on the consent page.
    pub(crate) fn into_http_error(self, context: &ApiContext) -> HttpError {
        match self {
            Self::ProjectGone(project) => {
                resource_not_found_error(BencherResource::Project, project, GONE)
            },
            Self::OrganizationGone(organization) => {
                resource_not_found_error(BencherResource::Organization, organization, GONE)
            },
            Self::RoleLost => api_error(ErrorCode::PermissionDenied, ROLE_LOST),
            Self::CreationLimit(error) => error,
            Self::OtherVisibility(project, visibility) => {
                let visibility = if visibility.is_public() {
                    "public"
                } else {
                    "private"
                };
                api_error(
                    ErrorCode::SetupRefused,
                    format!(
                        "Another approval of this setup already made the {visibility} project ({project}). Choose that project, or give the new one another name."
                    ),
                )
            },
            Self::PlanEnded(_) if context.biller.is_none() => {
                api_error(ErrorCode::LicenseInvalid, LICENSE)
            },
            Self::PlanEnded(SetupPrivate::Inactive) => api_error(ErrorCode::PlanRequired, INACTIVE),
            Self::PlanEnded(_) => api_error(ErrorCode::PlanRequired, PLAN),
        }
    }
}

/// A place that the choice can go to now.
#[derive(Debug)]
pub(crate) struct Judged {
    pub place: SetupPlace,
    /// The organization of a new project, for a later [`judge`]. None if the person has none.
    pub organization: Option<OrganizationUuid>,
    /// Whether the organization has the plan that the setup needs, if it needs one.
    pub private: SetupPrivate,
    /// The subscription that `private` was judged by.
    pub subscription: Option<PlanId>,
}

impl Judged {
    /// The organization whose plan the setup needs, if it needs one, and has.
    pub fn paying(&self) -> Option<OrganizationUuid> {
        self.organization
            .filter(|_| self.private == SetupPrivate::Available && self.subscription.is_some())
    }
}

/// Where the choice goes, unless its organization lacks a plan that the setup needs.
pub(crate) async fn place(
    context: &ApiContext,
    auth_user: &AuthUser,
    query_setup: &QueryOAuthSetup,
    choice: &JsonSetupChoice,
    now: DateTime,
) -> Result<Result<Judged, SetupRefusal>, HttpError> {
    let judged = place_with_plan(context, auth_user, query_setup, choice, now).await?;
    Ok(judged.and_then(|judged| {
        if judged.private == SetupPrivate::Available {
            Ok(judged)
        } else {
            Err(SetupRefusal::PlanEnded(judged.private))
        }
    }))
}

/// Where the choice goes, with the plan of its organization as Stripe has it now, so no transaction
/// may hold this.
pub(crate) async fn place_with_plan(
    context: &ApiContext,
    auth_user: &AuthUser,
    query_setup: &QueryOAuthSetup,
    choice: &JsonSetupChoice,
    now: DateTime,
) -> Result<Result<Judged, SetupRefusal>, HttpError> {
    let Home {
        organization,
        private,
        subscription,
    } = match target(choice)? {
        SetupTarget::Existing(_) => Home::default(),
        SetupTarget::New {
            organization,
            name: _,
            visibility,
        } => {
            let needs_plan = choice.pro || !visibility.is_public();
            Home::read(context, auth_user, organization, needs_plan, now).await?
        },
    };
    let judged = auth_conn!(context, |conn| {
        let reader = auth_user.without_admin(conn)?;
        judge(conn, context, &reader, query_setup, choice, organization)
    })?;
    Ok(judged.map(|place| Judged {
        place,
        organization,
        private,
        subscription,
    }))
}

/// Where the choice goes, from stored rows alone and without a look at the plan. A new project goes
/// to `organization`, or else to the personal one that the setup makes.
///
/// `reader` has no server admin, as the sign-in of the Bencher CLI that the setup makes has none.
pub(crate) fn judge(
    conn: &mut DbConnection,
    context: &ApiContext,
    reader: &AuthUser,
    query_setup: &QueryOAuthSetup,
    choice: &JsonSetupChoice,
    organization: Option<OrganizationUuid>,
) -> Result<Result<SetupPlace, SetupRefusal>, HttpError> {
    let (name, visibility) = match target(choice)? {
        SetupTarget::Existing(project) => return existing(conn, context, reader, project),
        SetupTarget::New {
            organization: _,
            name,
            visibility,
        } => (name, visibility),
    };
    let Some(organization) = organization else {
        return Ok(Ok(SetupPlace::New {
            organization: None,
            name,
            visibility,
        }));
    };
    let found = QueryOrganization::find(conn, organization).map_err(failed)?;
    let Some(query_organization) = found else {
        return Ok(Err(SetupRefusal::OrganizationGone(organization)));
    };
    let can_create = reader
        .organizations(&context.rbac, organization::Permission::Create)
        .contains(&query_organization.id);
    if !can_create {
        return Ok(Err(SetupRefusal::RoleLost));
    }
    let twin = query_setup
        .twin(
            conn,
            query_organization.id,
            choice.repository.as_ref(),
            &name,
        )
        .map_err(failed)?;
    if let Some(twin) = twin {
        return Ok(if twin.visibility == visibility {
            Ok(SetupPlace::Existing(twin))
        } else {
            Err(SetupRefusal::OtherVisibility(twin.slug, twin.visibility))
        });
    }
    let limit = InsertProject::rate_limit_conn(conn, &context.rate_limiting, &query_organization);
    limited(limit).map(|limited| {
        limited.map(|()| SetupPlace::New {
            organization: Some(query_organization),
            name,
            visibility,
        })
    })
}

fn existing(
    conn: &mut DbConnection,
    context: &ApiContext,
    reader: &AuthUser,
    project: ProjectUuid,
) -> Result<Result<SetupPlace, SetupRefusal>, HttpError> {
    let managed = ManagedProjects::new(&context.rbac, reader)
        .find(conn, &ResourceId::Uuid(project))
        .map_err(failed)?;
    if let Some(query_project) = managed {
        return Ok(Ok(SetupPlace::Existing(query_project)));
    }
    // A private project that refuses the person is answered as one that does not exist
    let is_seen = diesel::select(exists(
        schema::project::table
            .filter(schema::project::uuid.eq(project))
            .filter(schema::project::visibility.eq(Visibility::Public))
            .filter(schema::project::deleted.is_null()),
    ))
    .get_result(conn)
    .map_err(failed)?;
    Ok(Err(if is_seen {
        SetupRefusal::RoleLost
    } else {
        SetupRefusal::ProjectGone(project)
    }))
}

/// The refusal of a limit, apart from any other error.
pub(crate) fn limited(limit: Result<(), HttpError>) -> Result<Result<(), SetupRefusal>, HttpError> {
    match limit {
        Ok(()) => Ok(Ok(())),
        Err(error) if error.status_code == ClientErrorStatusCode::TOO_MANY_REQUESTS => {
            Ok(Err(SetupRefusal::CreationLimit(error)))
        },
        Err(error) => Err(error),
    }
}

/// The project of a choice. A choice that was recorded has one.
pub(crate) fn target(choice: &JsonSetupChoice) -> Result<SetupTarget, HttpError> {
    choice
        .target()
        .map_err(|error| api_error(ErrorCode::InvalidBody, error))
}

fn failed(error: diesel::result::Error) -> HttpError {
    const JUDGE: &str = "Failed to judge the choice of a setup";
    issue_error(JUDGE, JUDGE, error)
}

use bencher_json::{DateTime, JsonSetupChoice, OAuthCode, OAuthCodeHash, SetupPrivate};
use bencher_schema::{
    context::ApiContext,
    error::{ErrorCode, api_error},
    model::{
        stored_json::StoredJson,
        user::{
            UserId,
            auth::{AuthCredential, AuthSession, AuthUser},
            oauth_authorization::QueryOAuthAuthorization,
            oauth_setup::QueryOAuthSetup,
        },
    },
    write_transaction,
};
use dropshot::{Body, HttpError};
use http::Response;

use crate::{
    authorization::{ANSWERED, CLI_NEEDS_A_SESSION, answer, cli_approver, ended, not_recorded},
    judge::{SetupRefusal, place, target},
    setup::chosen_remote,
};

const NEEDS_ITS_CHOICES: &str =
    "This request proposes a setup, so it cannot be approved without the choices for it";
const OTHER_REPOSITORY: &str = "The repository is not one that this setup can be for";
const NOT_FOR_SALE: &str = "This server sells no plans, so a setup cannot have Pro. A valid Bencher Plus license of the organization allows private projects.";
const NOTHING_TO_BUY: &str = "Nobody can buy Pro for this organization here";

/// Record what the person chose for a setup, and send the CLI a code for it. Nothing is made yet:
/// the exchange of the code makes all of it.
///
/// Only a browser session that was signed in to lately can press, and once a user has, nobody else.
pub(crate) async fn press(
    context: &ApiContext,
    pending: &QueryOAuthAuthorization,
    query_setup: &QueryOAuthSetup,
    auth_user: &AuthUser,
    choice: Option<JsonSetupChoice>,
    now: DateTime,
) -> Result<Response<Body>, HttpError> {
    let authorization = pending.uuid;
    if let Some(end) = query_setup.end(pending, now) {
        return Err(ended(end));
    }
    if is_somebody_elses(query_setup, auth_user.id) {
        return Err(api_error(ErrorCode::OAuthRequestAnswered, ANSWERED));
    }
    cli_approver(context, auth_user, pending)?;
    let AuthCredential::Session(AuthSession {
        proved: auth_time, ..
    }) = auth_user.credential
    else {
        return Err(api_error(ErrorCode::SessionRequired, CLI_NEEDS_A_SESSION));
    };
    let choice =
        choice.ok_or_else(|| api_error(ErrorCode::SetupChoiceMissing, NEEDS_ITS_CHOICES))?;
    target(&choice)?;
    check_repository(context, auth_user, query_setup, &choice, now).await?;

    let code = match place(context, auth_user, query_setup, &choice, now).await? {
        Ok(_) => Ok(OAuthCode::generate()),
        // The plan comes first, and the choice is kept for it
        Err(refusal @ SetupRefusal::PlanEnded(SetupPrivate::Upgrade)) if choice.pro => Err(refusal),
        Err(SetupRefusal::PlanEnded(SetupPrivate::Unavailable)) if choice.pro => {
            return Err(if context.biller.is_some() {
                api_error(ErrorCode::PermissionDenied, NOTHING_TO_BUY)
            } else {
                api_error(ErrorCode::BencherCloudOnly, NOT_FOR_SALE)
            });
        },
        Err(refusal) => return Err(refusal.into_http_error(context)),
    };
    let code_hash = code.as_ref().ok().map(OAuthCodeHash::from);
    let pressed = write_transaction!(context, |conn| {
        // The request can have ended while the press waited for Stripe, GitHub, and the writer
        let now = context.clock.now();
        let query_setup = QueryOAuthSetup::from_authorization(conn, authorization)?;
        if is_somebody_elses(&query_setup, auth_user.id) {
            return Ok(Err(api_error(ErrorCode::OAuthRequestAnswered, ANSWERED)));
        }
        let pressed =
            QueryOAuthSetup::press(conn, authorization, auth_user.id, auth_time, choice, now)?;
        if let Err(end) = pressed {
            return Ok(Err(ended(end)));
        }
        if let Some(code_hash) = &code_hash
            && let Err(end) = QueryOAuthSetup::code(conn, authorization, code_hash, now)?
        {
            return Ok(Err(ended(end)));
        }
        QueryOAuthAuthorization::with_setup(conn, authorization).map(Ok)
    });
    let (query_authorization, query_setup, _) = pressed.map_err(not_recorded)??;
    let code = code.map_err(|refusal| refusal.into_http_error(context))?;
    #[cfg(feature = "otel")]
    bencher_otel::ApiMeter::increment(bencher_otel::ApiCounter::OAuthConsent(
        bencher_otel::OAuthConsentKind::ApproveSession,
    ));
    answer(
        context,
        &query_authorization,
        query_setup.as_ref(),
        &[("code", code.as_ref())],
        now,
    )
}

/// Whether another user than `user_id` pressed Approve.
fn is_somebody_elses(query_setup: &QueryOAuthSetup, user_id: UserId) -> bool {
    query_setup
        .user_id
        .is_some_and(|presser| presser != user_id)
}

/// Refuse a choice whose repository is none of those that the options name, and one with none for a
/// checkout that has a remote.
async fn check_repository(
    context: &ApiContext,
    auth_user: &AuthUser,
    query_setup: &QueryOAuthSetup,
    choice: &JsonSetupChoice,
    now: DateTime,
) -> Result<(), HttpError> {
    let StoredJson(proposal) = &query_setup.proposal;
    let is_named = if let Some(repository) = &choice.repository {
        chosen_remote(context, auth_user.uuid, proposal, repository, now)
            .await?
            .is_some()
    } else {
        proposal.repositories.is_empty()
    };
    if is_named {
        Ok(())
    } else {
        Err(api_error(ErrorCode::InvalidBody, OTHER_REPOSITORY))
    }
}

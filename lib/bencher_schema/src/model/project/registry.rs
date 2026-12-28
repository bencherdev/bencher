//! The credential with which Docker signs in to the registry. It is for one project, and works no
//! longer than its parent, the credential that it was made with.

use bencher_json::JsonRegistryCredential;
use bencher_token::RegistryParent;
use dropshot::HttpError;

use crate::{
    context::{ApiContext, DbConnection},
    error::{ErrorCode, api_error, invalid_credential, issue_error, resource_not_found_err},
    model::{
        project::{QueryProject, ci_access::QueryCiAccess, key::QueryProjectKey},
        user::{
            actor::ApiActor,
            auth::{AuthCredential, AuthUser},
            key::QueryUserKey,
            public::PublicUser,
        },
    },
};

/// How long Docker can get registry tokens with a credential, in seconds. The upload of a large
/// image outlives one token, and Docker then asks for another with the same password.
const CREDENTIAL_TTL: u32 = 30 * 60;

/// Make a registry credential for the project. A caller has judged the request that `parent` sent.
pub fn credential(
    context: &ApiContext,
    query_project: QueryProject,
    parent: RegistryParent,
) -> Result<JsonRegistryCredential, HttpError> {
    let registry = context.registry_host()?;
    let creation = context.clock.now();
    let password = context
        .token_key
        .new_registry_credential(creation, CREDENTIAL_TTL, query_project.uuid, parent)
        .map_err(|e| {
            issue_error(
                "Failed to create a registry credential",
                "Failed to create a registry credential:",
                e,
            )
        })?;
    Ok(JsonRegistryCredential {
        registry,
        username: query_project.slug,
        password,
        creation,
        expiration: creation + chrono::Duration::seconds(i64::from(CREDENTIAL_TTL)),
    })
}

/// The credential of the request, as the parent of a registry credential.
pub fn parent(conn: &mut DbConnection, api_actor: &ApiActor) -> Result<RegistryParent, HttpError> {
    let auth_user = match api_actor {
        ApiActor::Public(PublicUser::Public(_)) => {
            return Err(api_error(
                ErrorCode::AuthenticationRequired,
                "A registry credential needs a credential to make it with. Send an API key, or the Bencher CLI's sign-in.",
            ));
        },
        ApiActor::Public(PublicUser::Auth(auth_user)) => auth_user,
        ApiActor::ProjectKey(project_key_actor) => {
            return QueryProjectKey::get(conn, project_key_actor.key_id)
                .map(|query_key| RegistryParent::ProjectKey(query_key.uuid));
        },
        ApiActor::Ci(ci_actor) => {
            return ci_actor
                .access_id
                .get_pub_json(conn)
                .map(|access| RegistryParent::CiAccess(access.uuid))
                .map_err(resource_not_found_err!(CiAccess, ci_actor.access_id));
        },
    };
    match auth_user.credential {
        AuthCredential::CliGrant(uuid) => Ok(RegistryParent::CliGrant(uuid)),
        AuthCredential::UserKey(user_key_id) => QueryUserKey::get(conn, user_key_id)
            .map(|query_key| RegistryParent::UserKey(query_key.uuid)),
        AuthCredential::Session(_) | AuthCredential::OAuthGrant { .. } => Err(api_error(
            ErrorCode::TokenNotAccepted,
            "Only an API key, the Bencher CLI's sign-in, or a CI token can make a registry credential.",
        )),
        AuthCredential::ApiToken => Err(api_error(
            ErrorCode::ApiTokenNotAllowed,
            "A user API token cannot make a registry credential. Use a user API key.",
        )),
    }
}

/// Authenticate by the parent of a registry credential for the project, as the parent itself would:
/// the person whom it still acts for, or nobody when it is the project's own.
pub fn authenticate(
    context: &ApiContext,
    conn: &mut DbConnection,
    query_project: &QueryProject,
    parent: RegistryParent,
) -> Result<Option<AuthUser>, HttpError> {
    let now = context.clock.now();
    let is_live = match parent {
        RegistryParent::CliGrant(uuid) => {
            return AuthUser::from_cli_grant(context, conn, uuid).map(Some);
        },
        RegistryParent::UserKey(uuid) => {
            return AuthUser::from_user_key(context, conn, uuid).map(Some);
        },
        RegistryParent::ProjectKey(uuid) => {
            QueryProjectKey::get_project_key(conn, query_project.id, uuid)?.is_live(now)
        },
        RegistryParent::CiAccess(uuid) => QueryCiAccess::from_uuid(conn, query_project.id, uuid)
            .map_err(resource_not_found_err!(CiAccess, (query_project, uuid)))?
            .is_live(now),
    };
    if is_live {
        Ok(None)
    } else {
        Err(invalid_credential())
    }
}

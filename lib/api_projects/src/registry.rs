#![cfg(feature = "plus")]

use bencher_endpoint::{CorsResponse, Endpoint, Post, ResponseCreated};
use bencher_json::{JsonRegistryCredential, ProjectResourceId};
use bencher_rbac::project::Permission;
use bencher_schema::{
    actor_conn,
    context::ApiContext,
    error::with_token_hint,
    model::{
        project::{
            QueryProject,
            project_setup::{QueryProjectSetup, SetupSender},
            registry,
        },
        user::actor::{ApiActor, PubCiBearerToken},
    },
};
use dropshot::{HttpError, Path, RequestContext, endpoint};
use schemars::JsonSchema;
use serde::Deserialize;

#[derive(Deserialize, JsonSchema)]
pub struct ProjRegistryCredentialsParams {
    /// The slug or UUID for a project.
    pub project: ProjectResourceId,
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/projects/{project}/registry/credentials",
    tags = ["ci"]
}]
pub async fn proj_registry_credentials_options(
    _rqctx: RequestContext<ApiContext>,
    _path_params: Path<ProjRegistryCredentialsParams>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Post.into()]))
}

/// Create a registry credential for a project
///
/// Create a username and a password with which Docker pushes images to the project's repositories.
/// The password works for 30 minutes, and stops at once when the credential that made it does.
/// It does not pull an image alone or delete one, and no other endpoint takes it.
/// The user must have `create` permissions for the project, with a user API key or a sign-in of the
/// Bencher CLI. A project API key and a CI token work for their own project.
#[endpoint {
    method = POST,
    path =  "/v0/projects/{project}/registry/credentials",
    tags = ["ci"]
}]
pub async fn proj_registry_credential_post(
    rqctx: RequestContext<ApiContext>,
    bearer_token: PubCiBearerToken,
    path_params: Path<ProjRegistryCredentialsParams>,
) -> Result<ResponseCreated<JsonRegistryCredential>, HttpError> {
    let context = rqctx.context();
    let api_actor =
        ApiActor::from_ci_token(&rqctx.log, context, rqctx.request.headers(), bearer_token).await?;
    let json = post_inner(context, path_params.into_inner(), &api_actor)
        .await
        .map_err(with_token_hint)?;
    Ok(Post::auth_response_created(json))
}

async fn post_inner(
    context: &ApiContext,
    path_params: ProjRegistryCredentialsParams,
    api_actor: &ApiActor,
) -> Result<JsonRegistryCredential, HttpError> {
    let ProjRegistryCredentialsParams { project } = path_params;
    let (query_project, parent) = actor_conn!(context, api_actor, |conn| {
        let parent = registry::parent(conn, api_actor)?;
        let query_project = match api_actor {
            // A job has no permission, and pushes to its own project alone.
            ApiActor::Ci(_) => QueryProject::is_allowed_actor_pub(
                conn,
                &context.rbac,
                &context.rate_limiting,
                &project,
                api_actor,
            )?,
            ApiActor::Public(_) | ApiActor::ProjectKey(_) => QueryProject::is_allowed_actor_auth(
                conn,
                &context.rbac,
                &context.rate_limiting,
                &project,
                api_actor,
                Permission::Create,
            )?,
        };
        (query_project, parent)
    });

    QueryProjectSetup::note(context, query_project.id, SetupSender::of(api_actor)).await;
    registry::credential(context, query_project, parent)
}

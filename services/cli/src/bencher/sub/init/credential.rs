//! The credential of this environment. Every other command sends it in place of the stored sign-in,
//! so one that cannot send runs to the project stops a setup that is ready otherwise.

use std::{env, ffi::OsStr, str::FromStr};

use bencher_client::{BencherClient, ClientError, types::ProjectPermission};
use bencher_json::{BencherKey, JsonAllowed, JsonProject, Jwt, ProjectResourceId, ProjectSlug};
use serde::Serialize;

use super::error::InitError;
use crate::{bencher::BackendError, code::refusal};

const KEY: &str = "BENCHER_API_KEY";
const TOKEN: &str = "BENCHER_API_TOKEN";
const REFUSALS: [u16; 3] = [401, 403, 404];

/// What the other commands sign in with.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum Credential {
    SignIn,
    ProjectKey { variable: &'static str },
    UserKey { variable: &'static str },
    Token { variable: &'static str },
}

/// Why no other command can send runs. It names the variable, and never what it holds.
#[derive(Debug, thiserror::Error)]
pub enum CannotRun {
    #[error(
        "{KEY} and {TOKEN} are both set, and every other command takes only 1 of them. Unset {TOKEN}"
    )]
    Both,
    #[error(
        "{variable} holds a {what} that cannot send runs to the project {project}. Unset {variable}"
    )]
    Refused {
        variable: &'static str,
        what: &'static str,
        project: ProjectSlug,
    },
}

/// The credential of this environment, once the server has said that it can send runs to the
/// project. `command` goes on with the setup.
pub async fn check(
    client: &BencherClient,
    project: &JsonProject,
    command: String,
) -> Result<Credential, InitError> {
    let cannot_run = |why| InitError::CannotRun { why, command };
    let client = client.clone().into_builder();
    let id = ProjectResourceId::Uuid(project.uuid);
    let (variable, what, credential) = match (env::var_os(KEY), env::var_os(TOKEN)) {
        (None, None) => return Ok(Credential::SignIn),
        (Some(_), Some(_)) => return Err(cannot_run(CannotRun::Both)),
        (Some(key), None) => {
            let credential = match parse(&key) {
                // It is of 1 project, and reads no other one, also when that is public
                Some(key @ BencherKey::Project(_)) => can_view(&client.key(key).build(), id)
                    .await?
                    .then_some(Credential::ProjectKey { variable: KEY }),
                // Anyone can read a public project
                Some(key @ BencherKey::User(_)) => can_create(&client.key(key).build(), id)
                    .await?
                    .then_some(Credential::UserKey { variable: KEY }),
                None => None,
            };
            (KEY, "key", credential)
        },
        (None, Some(token)) => {
            let credential = match parse::<Jwt>(&token) {
                Some(token) => can_create(&client.token(token).build(), id)
                    .await?
                    .then_some(Credential::Token { variable: TOKEN }),
                None => None,
            };
            (TOKEN, "token", credential)
        },
    };
    credential.ok_or_else(|| {
        cannot_run(CannotRun::Refused {
            variable,
            what,
            project: project.slug.clone(),
        })
    })
}

/// A credential in the form that the other commands take.
fn parse<T>(value: &OsStr) -> Option<T>
where
    T: FromStr,
{
    value.to_str()?.parse().ok()
}

async fn can_view(client: &BencherClient, project: ProjectResourceId) -> Result<bool, InitError> {
    let viewed: Result<JsonProject, _> = client
        .send_with(|client| {
            let project = project.clone();
            async move { client.project_get().project(project).send().await }
        })
        .await;
    unless_refused(viewed.map(|_project| true))
}

async fn can_create(client: &BencherClient, project: ProjectResourceId) -> Result<bool, InitError> {
    let allowed: Result<JsonAllowed, _> = client
        .send_with(|client| {
            let project = project.clone();
            async move {
                client
                    .proj_allowed_get()
                    .project(project)
                    .permission(ProjectPermission::Create)
                    .send()
                    .await
            }
        })
        .await;
    unless_refused(allowed.map(|JsonAllowed { allowed }| allowed))
}

/// False if the server refuses the credential. A server that does not answer, or that asks to wait,
/// says nothing of it.
fn unless_refused(answer: Result<bool, ClientError>) -> Result<bool, InitError> {
    match answer {
        Err(err) if refusal(&err).is_some_and(|status| REFUSALS.contains(&status)) => Ok(false),
        answer => answer.map_err(|err| BackendError::from(err).into()),
    }
}

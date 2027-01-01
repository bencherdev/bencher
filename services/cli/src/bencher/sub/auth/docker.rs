use std::{
    fs::File,
    io::ErrorKind,
    path::PathBuf,
    process::{ExitStatus, Stdio},
};

use bencher_client::ClientError;
use bencher_json::{CliErrorCode, JsonRegistryCredential, ProjectResourceId};
use reqwest::StatusCode;
use tokio::{io::AsyncWriteExt as _, process::Command};

use crate::{
    CLI_VERSION, CliError,
    auth::{
        AuthError,
        answer::{AnswerStatus, answer, post},
    },
    bencher::{
        backend::{AuthBackend, BackendError},
        sub::{CI_ACCESS_VERSION, SubCmd, is_at_least},
    },
    cli_eprintln,
    code::{CliCode, client_code},
    parser::auth::CliAuthDocker,
};

#[derive(Debug)]
pub struct Docker {
    project: ProjectResourceId,
    backend: AuthBackend,
}

impl TryFrom<CliAuthDocker> for Docker {
    type Error = CliError;

    fn try_from(docker: CliAuthDocker) -> Result<Self, Self::Error> {
        let CliAuthDocker { project, backend } = docker;
        // The backend logs what it receives, which is a password here.
        let backend = AuthBackend::for_job(backend, &project)?
            .log(false)
            .log_attempts(true);
        Ok(Self { project, backend })
    }
}

impl SubCmd for Docker {
    async fn exec(&self) -> Result<(), CliError> {
        let credential = self.credential().await?;
        check_config().await?;
        login(&credential).await?;
        let JsonRegistryCredential {
            registry,
            username,
            expiration,
            ..
        } = credential;
        cli_eprintln!(
            "Docker is signed in to {registry} for {username} until {} UTC.",
            expiration.into_inner().format("%H:%M")
        );
        Ok(())
    }
}

impl Docker {
    async fn credential(&self) -> Result<JsonRegistryCredential, CliError> {
        let server_version = self
            .backend
            .check_version()
            .await?
            .map_or_else(|| CLI_VERSION.to_owned(), |mismatch| mismatch.api_version);
        if !is_at_least(&server_version, &CI_ACCESS_VERSION) {
            return Err(AuthError::RegistryNeedsServer(server_version).into());
        }
        let path = &format!("/v0/projects/{}/registry/credentials", self.project);
        let status = &AnswerStatus::default();
        let sent = self
            .backend
            .send_with(|client| async move {
                answer::<JsonRegistryCredential>(post(&client, path), status)
                    .await
                    .map_err(|err| *err)
            })
            .await;
        let err = match sent {
            Ok(credential) => return Ok(credential),
            Err(err) => err,
        };
        // A key or a sign-in would not help.
        if matches!(err, BackendError::NoCredential) && self.backend.has_no_exchange().await {
            return Err(AuthError::RegistryNeedsPlus(server_version).into());
        }
        Err(credential_error(
            err,
            &self.project,
            status.get(),
            server_version,
        ))
    }
}

fn credential_error(
    err: BackendError,
    project: &ProjectResourceId,
    status: Option<StatusCode>,
    server_version: String,
) -> CliError {
    let (BackendError::Client(client_err)
    | BackendError::ClientMismatch {
        err: client_err, ..
    }) = &err
    else {
        return err.into();
    };
    if has_no_endpoint(client_err) {
        AuthError::RegistryNeedsPlus(server_version).into()
    } else if client_code(client_err) == CliCode::Cli(CliErrorCode::ApiResponseInvalid) {
        AuthError::RegistryAnswer {
            project: project.clone(),
            status,
        }
        .into()
    } else {
        err.into()
    }
}

/// Whether the server has no such endpoint, as one without Bencher Plus: a path that a server does
/// not have is refused without a code.
fn has_no_endpoint(err: &ClientError) -> bool {
    matches!(err, ClientError::ErrorResponse(response)
        if response.status == StatusCode::NOT_FOUND && response.error_code.is_none())
}

/// Refuses a config that Docker cannot read: `docker login` signs in all the same, and writes a new
/// one over it, without its other sign-ins.
async fn check_config() -> Result<(), AuthError> {
    // Some releases of Docker do not warn about a file that they cannot open.
    if let Some(path) = config_path()
        && let Err(err) = File::open(&path)
        && err.kind() != ErrorKind::NotFound
    {
        return Err(AuthError::DockerConfigRead { path, err });
    }
    // This reads the config and changes nothing. Docker 19.03 and later warn about a config that they
    // cannot parse, also when they do not know the command. An older one says nothing of it.
    let output = Command::new("docker")
        .args(["context", "show"])
        .stdin(Stdio::null())
        .output()
        .await
        .map_err(AuthError::DockerRun)?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    let warning = stderr
        .lines()
        .filter_map(|line| line.strip_prefix("WARNING: "))
        .find(|warning| warning.starts_with("Error ") && warning.contains(" config file"));
    warning.map_or(Ok(()), |warning| {
        Err(AuthError::DockerConfig(warning.to_owned()))
    })
}

/// Where Docker keeps its config.
fn config_path() -> Option<PathBuf> {
    std::env::var_os("DOCKER_CONFIG")
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::home_dir().map(|home| home.join(".docker")))
        .map(|dir| dir.join("config.json"))
}

/// Signs Docker in with the credential, whose password is on no command line.
async fn login(credential: &JsonRegistryCredential) -> Result<(), AuthError> {
    let mut child = Command::new("docker")
        .args(["login", "--username", credential.username.as_ref()])
        // The server names the registry, which is never an option.
        .args(["--password-stdin", "--", credential.registry.as_ref()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(AuthError::DockerRun)?;
    let written = match child.stdin.take() {
        Some(mut stdin) => {
            stdin
                .write_all(credential.password.as_ref().as_bytes())
                .await
        },
        None => Ok(()),
    };
    let output = child
        .wait_with_output()
        .await
        .map_err(AuthError::DockerRun)?;
    // A Docker that fails before it reads the password says why itself.
    if output.status.success() {
        written.map_err(AuthError::DockerStdin)
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(login_error(output.status, &stderr, credential))
    }
}

/// Why `docker login` failed, without the password. Docker shows what a credential helper printed,
/// which can be the password in another form, so an error of a helper is only Docker's own part.
fn login_error(status: ExitStatus, stderr: &str, credential: &JsonRegistryCredential) -> AuthError {
    let helper = stderr.split_once(" credentials - err: ");
    if helper.is_none() && !stderr.to_lowercase().contains("saving credentials") {
        let stderr = stderr
            .trim()
            .replace(credential.password.as_ref(), "<password>");
        return AuthError::DockerLogin { status, stderr };
    }
    let err = helper
        .and_then(|(_, rest)| rest.split_once(", out: "))
        .map(|(err, _printed)| err.to_owned());
    AuthError::DockerStore { status, err }
}

#[cfg(test)]
mod tests {
    use bencher_client::ErrorResponse;

    use super::*;
    use crate::bencher::backend::VersionMismatch;

    fn refusal(status: u16, error_code: Option<&str>) -> ClientError {
        ClientError::ErrorResponse(Box::new(ErrorResponse {
            status: status.try_into().unwrap(),
            headers: reqwest::header::HeaderMap::new(),
            request_id: "request".to_owned(),
            error_code: error_code.map(ToOwned::to_owned),
            message: "Not Found".to_owned(),
        }))
    }

    fn unreadable() -> ClientError {
        ClientError::InvalidResponsePayload(serde_json::from_str::<u8>("\"secret\"").unwrap_err())
    }

    // Kills an error that is read only from a server of another version than the CLI's, or only from
    // one of the same.
    #[test]
    fn a_server_of_any_version_is_read_the_same() {
        let project = "project".parse().unwrap();
        for (refused, code) in [
            (Some((404, None)), "registry_login_needs_newer_server"),
            (Some((404, Some("project_not_found"))), "project_not_found"),
            (Some((400, None)), "api_refused"),
            (None, "api_response_invalid"),
        ] {
            let client_err = || {
                refused.map_or_else(unreadable, |(status, error_code)| {
                    refusal(status, error_code)
                })
            };
            let mismatch = Box::new(VersionMismatch {
                host: "http://localhost:6610".parse().unwrap(),
                api_version: "0.0.1".to_owned(),
                cli_version: CLI_VERSION.to_owned(),
            });
            for err in [
                BackendError::Client(client_err()),
                BackendError::ClientMismatch {
                    mismatch,
                    err: client_err(),
                },
            ] {
                let status = Some(StatusCode::BAD_GATEWAY);
                let err = credential_error(err, &project, status, CLI_VERSION.to_owned());
                assert_eq!(err.code().to_string(), code);
                assert_eq!(err.to_string().contains("(502"), refused.is_none(), "{err}");
                assert!(!err.to_string().contains("secret"), "{err}");
            }
        }
    }
}

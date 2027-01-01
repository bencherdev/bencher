//! The stable code of each error the CLI prints.

use std::fmt;

use bencher_client::ClientError;
use bencher_json::{CliErrorCode, ErrorCode};

/// The code of an error: the API's, for an error the API answered with, or the CLI's own.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliCode {
    /// The code the API's error body carried, which the catalog lists.
    Api(String),
    Cli(CliErrorCode),
}

impl CliCode {
    /// The line that names the code, which ends the error.
    pub fn line(&self) -> String {
        format!("Error Code: {self}")
    }

    /// The line that names the code's page: its cause and its fix.
    pub fn docs_line(&self) -> String {
        bencher_json::error::docs_line(&self.to_string())
    }
}

/// What the CLI prints for an error: its message, its code, and its code's page, which an API
/// error's message names already.
pub fn report(message: &str, code: &CliCode) -> String {
    let docs = code.docs_line();
    if message.contains(&docs) {
        format!("{message}\n{}", code.line())
    } else {
        format!("{message}\n{}\n{docs}", code.line())
    }
}

impl fmt::Display for CliCode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Api(code) => f.write_str(code),
            Self::Cli(code) => f.write_str(&code.code()),
        }
    }
}

/// The code of a request to the API that failed: the API's own, when it answered with one.
pub fn client_code(err: &ClientError) -> CliCode {
    match err {
        // A code the catalog does not list, such as the framework's own, is no code to relay.
        ClientError::ErrorResponse(response) => response
            .error_code
            .as_deref()
            .and_then(ErrorCode::from_code)
            .map_or(CliCode::Cli(CliErrorCode::ApiRefused), |code| {
                CliCode::Api(code.code())
            }),
        ClientError::SendTimeout(_) | ClientError::ProxyResponse { .. } => {
            CliCode::Cli(CliErrorCode::ApiUnreachable)
        },
        ClientError::InvalidRequest(_) => CliCode::Cli(CliErrorCode::ArgumentsInvalid),
        ClientError::DeserializeResponse(_)
        | ClientError::InvalidUpgrade(_)
        | ClientError::ResponseBodyError(_)
        | ClientError::InvalidResponsePayloadStrict(..)
        | ClientError::InvalidResponsePayload(_)
        | ClientError::UnexpectedResponseOkStrict(_)
        | ClientError::UnexpectedResponseOk(_)
        | ClientError::UnexpectedResponseErr(_)
        | ClientError::ProxyRefusal(_) => CliCode::Cli(CliErrorCode::ApiResponseInvalid),
        ClientError::NoHost
        | ClientError::HeaderValue(_)
        | ClientError::BuildClient(_)
        | ClientError::SerializeResponse(_)
        | ClientError::Custom(_) => CliCode::Cli(CliErrorCode::CliInternalError),
    }
}

/// The status that the server refused a request with.
#[cfg(feature = "plus")]
pub fn refusal(err: &ClientError) -> Option<u16> {
    if let ClientError::ErrorResponse(response) = err {
        Some(response.status.as_u16())
    } else {
        None
    }
}

/// Whether the server has no such endpoint, as an older one or one without Bencher Plus: a path that
/// a server does not have is refused without a code.
#[cfg(feature = "plus")]
pub fn has_no_endpoint(err: &ClientError) -> bool {
    matches!(err, ClientError::ErrorResponse(response)
        if response.status == reqwest::StatusCode::NOT_FOUND && response.error_code.is_none())
}

/// The code of a failed noise measurement.
pub fn noise_code(err: &bencher_noise::NoiseError) -> CliCode {
    use bencher_noise::NoiseError;
    CliCode::Cli(match err {
        NoiseError::Io(_) => CliErrorCode::NoiseFailed,
        NoiseError::ParseBenchmarkName(_)
        | NoiseError::ParseMeasureName(_)
        | NoiseError::ParseMetricName(_) => CliErrorCode::NameInvalid,
        NoiseError::SerializeResults(_) => CliErrorCode::CliInternalError,
    })
}

#[cfg(test)]
mod tests {
    use bencher_client::{ClientError, ErrorResponse};
    use bencher_json::CliErrorCode;
    use clap::Parser as _;

    use super::{CliCode, client_code, report};
    #[cfg(feature = "plus")]
    use crate::auth::AuthError;
    use crate::{BackendError, CliError, RunError, parser::CliBencher};

    fn response(error_code: Option<&str>) -> ClientError {
        ClientError::ErrorResponse(Box::new(ErrorResponse {
            status: reqwest::StatusCode::NOT_FOUND,
            headers: reqwest::header::HeaderMap::new(),
            request_id: "request".to_owned(),
            error_code: error_code.map(ToOwned::to_owned),
            message: "Project (\"game\") not found".to_owned(),
        }))
    }

    // Kills an API error whose code the CLI drops or replaces, and an API error with no code
    // that the CLI leaves with none.
    #[test]
    fn api_errors_relay_the_api_code() {
        assert_eq!(
            client_code(&response(Some("project_not_found"))),
            CliCode::Api("project_not_found".to_owned())
        );
        assert_eq!(
            client_code(&response(None)),
            CliCode::Cli(CliErrorCode::ApiRefused)
        );
        assert_eq!(
            client_code(&response(Some("Internal"))),
            CliCode::Cli(CliErrorCode::ApiRefused)
        );
        assert_eq!(
            client_code(&ClientError::SendTimeout(3)),
            CliCode::Cli(CliErrorCode::ApiUnreachable)
        );
        assert_eq!(
            client_code(&ClientError::ProxyResponse {
                attempts: 3,
                status: reqwest::StatusCode::BAD_GATEWAY,
            }),
            CliCode::Cli(CliErrorCode::ApiUnreachable)
        );
        assert_eq!(
            client_code(&ClientError::ProxyRefusal(reqwest::StatusCode::FORBIDDEN)),
            CliCode::Cli(CliErrorCode::ApiResponseInvalid)
        );
    }

    // Kills a wrapping error that loses the code of the error it wraps.
    #[test]
    fn nested_errors_keep_their_code() {
        let err = CliError::Run(RunError::SendReport(BackendError::Client(response(Some(
            "branch_not_found",
        )))));
        assert_eq!(err.code(), CliCode::Api("branch_not_found".to_owned()));
        assert_eq!(err.code().line(), "Error Code: branch_not_found");

        let err = CliError::Run(RunError::Alerts(2));
        assert_eq!(err.code(), CliCode::Cli(CliErrorCode::AlertsDetected));
        assert_eq!(err.code().line(), "Error Code: alerts_detected");
        assert_eq!(
            CliError::Backend(BackendError::NoCredential).code(),
            CliCode::Cli(CliErrorCode::CredentialMissing)
        );
    }

    // Kills a server that writes into the person's terminal through what an error quotes of its answer.
    #[cfg(feature = "plus")]
    #[test]
    fn a_message_has_nothing_of_a_server_that_a_terminal_acts_on() {
        let version = "0.6.0\u{1b}[31m".to_owned();
        for (err, message) in [
            (
                CliError::Auth(AuthError::RegistryNeedsPlus(version)),
                "this server (v0.6.0[31m)",
            ),
            (
                CliError::Run(RunError::ImagePullRefused("\u{1b}[2J404\r".to_owned())),
                "Remote job failed: [2J404",
            ),
        ] {
            let printed = err.message();
            assert!(printed.contains(message), "{printed}");
            assert!(!printed.contains(char::is_control), "{printed}");
        }
    }

    // Kills an error that does not name its page, and an API error that names it twice.
    #[test]
    fn errors_end_with_their_page() {
        let code = CliCode::Cli(CliErrorCode::AlertsDetected);
        assert_eq!(
            report("2 alerts", &code),
            "2 alerts\nError Code: alerts_detected\nDocs: https://bencher.dev/docs/reference/errors/alerts_detected/"
        );
        let code = CliCode::Api("project_not_found".to_owned());
        let message =
            "Project not found\nDocs: https://bencher.dev/docs/reference/errors/project_not_found/";
        assert_eq!(
            report(message, &code),
            format!("{message}\nError Code: project_not_found")
        );
    }

    // Kills an argument error with no code.
    #[test]
    fn argument_errors_carry_their_code() {
        let err = CliBencher::try_parse_from(["bencher", "branch", "list", "--no-such-flag"])
            .map(drop)
            .map_err(CliError::from)
            .unwrap_err();
        assert_eq!(err.code(), CliCode::Cli(CliErrorCode::ArgumentsInvalid));
    }
}

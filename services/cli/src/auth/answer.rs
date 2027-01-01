//! The answer to a request for a secret. The generated client drops the HTTP status of an answer
//! that it cannot read, so these requests keep it: an error can then name the status and nothing of the
//! body, which may hold the secret.

use std::sync::atomic::{AtomicU16, Ordering};

use bencher_client::{Client, Error, api_answer, types};
use progenitor_client::{ClientInfo as _, ResponseValue};
use reqwest::{RequestBuilder, StatusCode};
use serde::de::DeserializeOwned;

/// The HTTP status of the newest answer, if there was one.
#[derive(Debug, Default)]
pub struct AnswerStatus(AtomicU16);

impl AnswerStatus {
    pub fn get(&self) -> Option<StatusCode> {
        StatusCode::from_u16(self.0.load(Ordering::Relaxed)).ok()
    }

    fn set(&self, status: Option<StatusCode>) {
        let status = status.map_or_default(|status| status.as_u16());
        self.0.store(status, Ordering::Relaxed);
    }
}

/// A `POST` to a path of the API, with the client's credential.
pub fn post(client: &Client, path: &str) -> RequestBuilder {
    client.client().post(format!("{}{path}", client.baseurl()))
}

/// Sends the request as the generated client does, also when a proxy answers in place of the API, and
/// keeps the status of its answer.
pub async fn answer<T>(
    request: RequestBuilder,
    status: &AnswerStatus,
) -> Result<ResponseValue<T>, Box<Error<types::Error>>>
where
    T: DeserializeOwned,
{
    status.set(None);
    let response = request.send().await.map_err(|err| Box::new(err.into()))?;
    let answered = response.status();
    status.set(Some(answered));
    let response = api_answer(response)
        .await
        .map_err(|err| Box::new(err.into()))?;
    if answered.is_success() {
        ResponseValue::from_response(response)
            .await
            .map_err(Box::new)
    } else if answered.is_client_error() || answered.is_server_error() {
        let refusal = ResponseValue::from_response(response)
            .await
            .map_err(Box::new)?;
        Err(Box::new(Error::ErrorResponse(refusal)))
    } else {
        Err(Box::new(Error::UnexpectedResponse(response)))
    }
}

/// How an error names the status, if there is one.
pub fn named(status: Option<StatusCode>) -> String {
    status.map_or_default(|status| format!(" ({status})"))
}

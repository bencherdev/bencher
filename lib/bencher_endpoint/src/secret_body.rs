use async_trait::async_trait;
use dropshot::{
    ApiEndpointBodyContentType, Body, ExclusiveExtractor, ExtractorMetadata, HttpError,
    RequestContext, ServerContext, TypedBody,
};
use http::Request;
use schemars::JsonSchema;
use serde::de::DeserializeOwned;

use crate::Unquoted;

/// The body of a request that takes a secret: a [`TypedBody`] whose refusal, in the answer and in
/// the log, says where the body is wrong and what was expected there, and quotes none of it.
pub struct SecretBody<T>(T);

impl<T> SecretBody<T> {
    pub fn into_inner(self) -> T {
        self.0
    }
}

#[async_trait]
impl<T> ExclusiveExtractor for SecretBody<T>
where
    T: JsonSchema + DeserializeOwned + Send + Sync + 'static,
{
    async fn from_request<Context: ServerContext>(
        rqctx: &RequestContext<Context>,
        request: Request<Body>,
    ) -> Result<Self, HttpError> {
        TypedBody::<Unquoted<T>>::from_request(rqctx, request)
            .await
            .map(|body| Self(body.into_inner().0))
            .map_err(|mut e| {
                for message in [&mut e.external_message, &mut e.internal_message] {
                    if let Some(unnamed) = without_unknown_field(message) {
                        *message = unnamed;
                    }
                }
                e
            })
    }

    fn metadata(body_content_type: ApiEndpointBodyContentType) -> ExtractorMetadata {
        TypedBody::<T>::metadata(body_content_type)
    }
}

/// The refusal of a field that `T` does not know, without the path to it, which ends with the name
/// of the field as it was sent. The line and the column still say where it is.
fn without_unknown_field(refusal: &str) -> Option<String> {
    let (unable, _) = refusal.split_once(": ")?;
    let unknown = refusal.get(refusal.rfind("unknown field, ")?..)?;
    Some(format!("{unable}: {unknown}"))
}

#[cfg(test)]
mod tests {
    use pretty_assertions::assert_eq;

    use super::without_unknown_field;

    // Fails if a refusal names a field that the type does not know, whatever the name holds, or if
    // another refusal loses its path.
    #[test]
    fn a_refusal_names_no_unknown_field() {
        for (refusal, unnamed) in [
            (
                "unable to parse JSON body: s3cret: unknown field, expected `a` or `b` at line 1 column 9",
                Some(
                    "unable to parse JSON body: unknown field, expected `a` or `b` at line 1 column 9",
                ),
            ),
            (
                "unable to parse JSON body: a.b: s3cret.unknown field, s3cret: unknown field, there are no fields",
                Some("unable to parse JSON body: unknown field, there are no fields"),
            ),
            (
                "unable to parse JSON body: a.b: invalid type: integer, expected a string at line 1 column 9",
                None,
            ),
        ] {
            assert_eq!(
                without_unknown_field(refusal).as_deref(),
                unnamed,
                "{refusal}"
            );
        }
    }
}

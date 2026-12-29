#![expect(
    clippy::disallowed_types,
    reason = "Dropshot's own body types are read here, and nowhere else"
)]

use std::marker::PhantomData;

use async_trait::async_trait;
use bencher_schema::context::ApiContext;
use dropshot::{
    ApiEndpointBodyContentType, Body, ExclusiveExtractor, ExtractorMetadata, HttpError,
    RequestContext, ServerContext,
};
use http::Request;

mod secret;

use secret::SecretContent;

/// The body of a request that no one has read yet.
///
/// Only `read` gives an endpoint its content, as Dropshot's type `B` reads it, so every body is read
/// in 1 place, which knows the [`ApiContext`].
pub struct RequestBody<B> {
    request: Request<Body>,
    read_as: PhantomData<fn() -> B>,
}

pub type TypedBody<T> = RequestBody<dropshot::TypedBody<T>>;
/// The body of a request that takes a secret: a [`TypedBody`] whose refusal, in the answer and in
/// the log, says where the body is wrong and what was expected there, and quotes none of it.
pub type SecretBody<T> = RequestBody<SecretContent<T>>;
pub type UntypedBody = RequestBody<dropshot::UntypedBody>;
pub type MultipartBody = RequestBody<dropshot::MultipartBody>;
pub type StreamingBody = RequestBody<dropshot::StreamingBody>;

#[async_trait]
impl<B> ExclusiveExtractor for RequestBody<B>
where
    B: ExclusiveExtractor,
{
    async fn from_request<Context: ServerContext>(
        _rqctx: &RequestContext<Context>,
        request: Request<Body>,
    ) -> Result<Self, HttpError> {
        Ok(Self {
            request,
            read_as: PhantomData,
        })
    }

    fn metadata(body_content_type: ApiEndpointBodyContentType) -> ExtractorMetadata {
        B::metadata(body_content_type)
    }
}

impl<B> RequestBody<B>
where
    B: ExclusiveExtractor,
{
    /// Reads the body, as Dropshot does.
    pub async fn read(self, rqctx: &RequestContext<ApiContext>) -> Result<B, HttpError> {
        B::from_request(rqctx, self.request).await
    }
}

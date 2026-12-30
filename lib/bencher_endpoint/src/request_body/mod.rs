#![expect(
    clippy::disallowed_types,
    reason = "Dropshot's own body types are read here, and nowhere else"
)]

use std::marker::PhantomData;

use async_trait::async_trait;
use bencher_schema::context::{ApiContext, BodyEnd};
use bytes::Bytes;
use dropshot::{
    ApiEndpointBodyContentType, Body, ExclusiveExtractor, ExtractorMetadata, HttpError,
    RequestContext, ServerContext,
};
use futures_util::{Stream, TryStreamExt as _};
use http::Request;
use schemars::JsonSchema;
use serde::de::DeserializeOwned;

mod secret;

use secret::SecretContent;

/// The body of a request that no one has read yet.
///
/// Only `read` gives an endpoint its content, as Dropshot's type `B` reads it, so every body keeps
/// the rules of [`RequestBodies`](bencher_schema::context::RequestBodies).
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
    B: Content,
{
    /// Reads the body, as Dropshot does.
    pub async fn read(self, rqctx: &RequestContext<ApiContext>) -> Result<B, HttpError> {
        self.start(rqctx).await.map(|(content, _end)| content)
    }
}

impl RequestBody<dropshot::StreamingBody> {
    /// Starts to read the body, whose stream gives the rest.
    pub async fn read(self, rqctx: &RequestContext<ApiContext>) -> Result<BodyStream, HttpError> {
        let (body, end) = self.start(rqctx).await?;
        Ok(BodyStream { body, end })
    }
}

impl<B> RequestBody<B>
where
    B: ExclusiveExtractor,
{
    async fn start(self, rqctx: &RequestContext<ApiContext>) -> Result<(B, BodyEnd), HttpError> {
        let context = rqctx.context();
        let peer = rqctx.request.remote_addr();
        let (request, end) = context
            .request_bodies
            .watch(&context.relay, peer, self.request);
        match B::from_request(rqctx, request).await {
            Ok(body) => Ok((body, end)),
            Err(error) => Err(end.error(error)),
        }
    }
}

/// A body that an endpoint gets as Dropshot gives it.
///
/// A stream is none, and neither is a multipart body: Dropshot reads both after `read`, so what
/// `read` gives of them has to turn their errors with [`BodyEnd`], as [`BodyStream`] does.
pub trait Content: ExclusiveExtractor {}

impl<T> Content for dropshot::TypedBody<T> where
    T: JsonSchema + DeserializeOwned + Send + Sync + 'static
{
}
impl<T> Content for SecretContent<T> where T: JsonSchema + DeserializeOwned + Send + Sync + 'static {}
impl Content for dropshot::UntypedBody {}

/// The body of a request, which an endpoint reads as it arrives.
pub struct BodyStream {
    body: dropshot::StreamingBody,
    end: BodyEnd,
}

impl BodyStream {
    pub fn into_stream(self) -> impl Stream<Item = Result<Bytes, HttpError>> + Send {
        let Self { body, end } = self;
        body.into_stream().map_err(move |error| end.error(error))
    }
}

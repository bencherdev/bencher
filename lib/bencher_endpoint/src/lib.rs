use dropshot::{
    HttpResponseAccepted, HttpResponseCreated, HttpResponseDeleted, HttpResponseHeaders,
    HttpResponseOk,
};

mod endpoint;
mod headers;
mod registrar;
mod request_body;
mod tags;
mod total_count;
mod unquoted;

pub use endpoint::{Delete, Endpoint, Get, Patch, Post, Put};
pub use headers::CorsHeaders;
pub use registrar::Registrar;
pub use request_body::{MultipartBody, SecretBody, StreamingBody, TypedBody, UntypedBody};
pub use tags::{API_GROUPS, ApiGroup, LEFT_OUT, LeftOut, tag_config};
pub use total_count::TotalCount;
pub use unquoted::Unquoted;

pub type CorsResponse = HttpResponseHeaders<HttpResponseOk<()>, CorsHeaders>;
pub type ResponseOk<T> = HttpResponseHeaders<HttpResponseOk<T>, CorsHeaders>;
pub type ResponseCreated<T> = HttpResponseHeaders<HttpResponseCreated<T>, CorsHeaders>;
pub type ResponseAccepted<T> = HttpResponseHeaders<HttpResponseAccepted<T>, CorsHeaders>;
pub type ResponseDeleted = HttpResponseHeaders<HttpResponseDeleted, CorsHeaders>;

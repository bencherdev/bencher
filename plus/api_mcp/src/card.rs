use bencher_schema::{
    context::ApiContext,
    error::{ErrorCode, api_error},
};
use dropshot::{Body, HttpError, RequestContext, endpoint};
use http::{HeaderMap, HeaderValue, Response, StatusCode, header};
use serde_json::json;

const SERVER_CARD_JSON: &str = "application/mcp-server-card+json";
const SERVER_CARD_SCHEMA: &str =
    "https://static.modelcontextprotocol.io/schemas/v1/server-card.schema.json";
const CACHE_CONTROL: &str = "public, max-age=3600";
/// A server without OAuth has no public URL of its own to name.
const NOT_CONFIGURED: &str = "No OAuth is configured, so the MCP server has no public URL";

#[endpoint {
    method = OPTIONS,
    path = "/mcp/server-card",
    unpublished = true,
}]
pub async fn server_card_options(
    _rqctx: RequestContext<ApiContext>,
) -> Result<Response<Body>, HttpError> {
    let mut response = Response::new(Body::empty());
    *response.status_mut() = StatusCode::NO_CONTENT;
    insert_cors_headers(response.headers_mut());
    Ok(response)
}

/// The MCP server card (SEP-2127), at the location reserved for it under the MCP endpoint
#[endpoint {
    method = GET,
    path = "/mcp/server-card",
    unpublished = true,
}]
pub async fn server_card_get(
    rqctx: RequestContext<ApiContext>,
) -> Result<Response<Body>, HttpError> {
    let context = rqctx.context();
    let Some(oauth) = &context.oauth else {
        return Err(api_error(ErrorCode::OAuthNotConfigured, NOT_CONFIGURED));
    };
    let url = oauth.resource_at(rqctx.request.headers(), rqctx.request.uri());
    let origin = context.console_url.origin().ascii_serialization();
    let card = json!({
        "$schema": SERVER_CARD_SCHEMA,
        "name": "dev.bencher/bencher",
        "title": "Bencher",
        "description": "Query benchmark results, explain alerts, and submit benchmark runs to Bencher.",
        "version": env!("CARGO_PKG_VERSION"),
        "websiteUrl": format!("{origin}/docs/"),
        "remotes": [{"type": "streamable-http", "url": url}],
    });
    let mut response = Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, SERVER_CARD_JSON)
        .header(header::CACHE_CONTROL, CACHE_CONTROL)
        .body(card.to_string().into())?;
    insert_cors_headers(response.headers_mut());
    Ok(response)
}

/// The CORS headers that the extension requires of a hosted card.
fn insert_cors_headers(headers: &mut HeaderMap) {
    for (name, value) in [
        (header::ACCESS_CONTROL_ALLOW_ORIGIN, "*"),
        (header::ACCESS_CONTROL_ALLOW_METHODS, "GET"),
        (
            header::ACCESS_CONTROL_ALLOW_HEADERS,
            "Content-Type, If-None-Match",
        ),
        (header::ACCESS_CONTROL_EXPOSE_HEADERS, "ETag"),
    ] {
        headers.insert(name, HeaderValue::from_static(value));
    }
}

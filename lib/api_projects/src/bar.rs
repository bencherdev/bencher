use bencher_comment::{BAR_VERSION, Bar, better_from_key};
use bencher_endpoint::{CorsResponse, Endpoint, Get};
use bencher_schema::{
    context::ApiContext,
    error::{ErrorCode, api_error},
};
use dropshot::{Body, HttpError, Query, RequestContext, endpoint};
use http::{Response, StatusCode, header};
use schemars::JsonSchema;
use serde::Deserialize;

/// A bar is drawn from its query alone, so it never changes and any cache may keep it.
const IMMUTABLE_CACHE_CONTROL: &str = "public, max-age=31536000, immutable";

#[derive(Deserialize, JsonSchema)]
pub struct BarQuery {
    /// The version of the drawing. Only version 1 is drawn, and a missing version is read as 1.
    pub v: Option<u8>,
    /// The change from the baseline, as a percent of the baseline.
    pub c: f64,
    /// The lower limit, as a percent change from the baseline.
    pub l: Option<f64>,
    /// The upper limit, as a percent change from the baseline.
    pub u: Option<f64>,
    /// The direction of the measure that is better, `l` for lower or `h` for higher,
    /// which colors the sides of zero.
    pub d: Option<String>,
    /// `1` when the change has an alert, which draws the bar red past its limit.
    pub a: Option<u8>,
}

#[endpoint {
    method = OPTIONS,
    path =  "/v0/bar",
    tags = ["bar"]
}]
pub async fn bar_options(
    _rqctx: RequestContext<ApiContext>,
    _query_params: Query<BarQuery>,
) -> Result<CorsResponse, HttpError> {
    Ok(Endpoint::cors(&[Get.into()]))
}

/// View a change bar
///
/// View an SVG bar of a change against its threshold's limits, as a pull request comment shows it.
/// The bar is an arrow from zero that points the way the change moved, over tinted zones:
/// with an upper limit alone, green below zero, amber from zero to the limit, and red past it;
/// with a lower limit alone, the same zones mirrored;
/// with both limits, amber between them and red outside;
/// and with neither, no zones and a blue bar on dotted guides.
/// With a direction that is better, the side of zero toward it is green and the other side amber,
/// and a limit still makes the track red past it.
/// The bar takes the color of the zone its tip ends in, and an alert draws it red past its limit.
/// The numbers are rounded, so bars that look the same have the same URL.
/// The bar is drawn from the query alone, so the user does not need to be authenticated.
#[endpoint {
    method = GET,
    path =  "/v0/bar",
    tags = ["bar"]
}]
pub async fn bar_get(
    _rqctx: RequestContext<ApiContext>,
    query_params: Query<BarQuery>,
) -> Result<Response<Body>, HttpError> {
    let BarQuery { v, c, l, u, d, a } = query_params.into_inner();
    if let Some(v) = v.filter(|v| *v != BAR_VERSION) {
        return Err(api_error(
            ErrorCode::InvalidQuery,
            format!("Unknown bar version: {v}"),
        ));
    }
    let alert = match a {
        None => false,
        Some(1) => true,
        Some(a) => {
            return Err(api_error(
                ErrorCode::InvalidQuery,
                format!("Unknown bar alert: {a}"),
            ));
        },
    };
    let better = d
        .map(|d| {
            better_from_key(&d).ok_or_else(|| {
                api_error(
                    ErrorCode::InvalidQuery,
                    format!("Unknown bar direction: {d}"),
                )
            })
        })
        .transpose()?;
    let bar = Bar::new(c, l, u, alert)
        .ok_or_else(|| {
            api_error(
                ErrorCode::InvalidQuery,
                "The change and its limits must be finite numbers",
            )
        })?
        .toward(better);
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "image/svg+xml")
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .header(header::CACHE_CONTROL, IMMUTABLE_CACHE_CONTROL)
        .body(bar.svg().into())
        .map_err(Into::into)
}

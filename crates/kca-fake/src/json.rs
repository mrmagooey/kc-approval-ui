//! Request extractors and error bodies matching upstream's `StrictJson` / `StrictQuery` (admin/strict.rs, admin/envelope.rs):
//! fixed message text, a field name only when serde reports one, never the offending value.

use axum::extract::{FromRequest, Request};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde_json::{json, Value};

/// An admin error body: `{code, message, state?, field?}`.
pub fn err(status: StatusCode, code: &str, message: &str, extra: Value) -> Response {
    let mut b = json!({"code": code, "message": message});
    if let (Some(o), Some(x)) = (b.as_object_mut(), extra.as_object()) {
        o.extend(x.clone());
    }
    (status, Json(b)).into_response()
}

/// `429 too_many_streams` with `Retry-After: 5`, as core answers a caller at its stream cap.
pub fn too_many_streams(what: &str) -> Response {
    let mut r = err(
        StatusCode::TOO_MANY_REQUESTS,
        "too_many_streams",
        &format!("too many {what} event streams are open"),
        json!({}),
    );
    r.headers_mut()
        .insert(header::RETRY_AFTER, header::HeaderValue::from_static("5"));
    r
}

pub fn bad(code: &str, message: &str, field: &str) -> Response {
    err(
        StatusCode::BAD_REQUEST,
        code,
        message,
        json!({"field": field}),
    )
}

pub fn invalid_body() -> Response {
    err(
        StatusCode::BAD_REQUEST,
        "invalid_body",
        "the request body could not be read",
        json!({}),
    )
}

/// Whether the headers announce a JSON body (`application/json` or any `+json` type), as core's `is_json`.
pub fn is_json(headers: &HeaderMap) -> bool {
    headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.split(';').next())
        .map(|m| m.trim().to_ascii_lowercase())
        .is_some_and(|m| m == "application/json" || m.ends_with("+json"))
}

/// A name fit to echo: the parameter or field name the caller sent, capped, never a value.
fn echoable(name: &str) -> String {
    name.chars().take(64).collect()
}

pub fn invalid_content_type() -> Response {
    err(
        StatusCode::BAD_REQUEST,
        "invalid_content_type",
        "the request needs a `Content-Type: application/json` header",
        json!({}),
    )
}

/// The name in the first backtick pair of a serde message (`unknown field `x`, expected ...`).
fn quoted(msg: &str) -> Option<&str> {
    msg.split_once('`')?.1.split_once('`').map(|(n, _)| n)
}

/// The 400 for a body that does not parse into the route's struct (which carries `deny_unknown_fields`): `invalid_json`,
/// `unknown_field`, `missing_field`, else `invalid_body`.
pub fn body_error(e: &serde_json::Error) -> Response {
    if e.is_syntax() || e.is_eof() {
        return err(
            StatusCode::BAD_REQUEST,
            "invalid_json",
            "the request body is not valid JSON",
            json!({}),
        );
    }
    let msg = e.to_string();
    let name = quoted(&msg).map(echoable);
    match (name, msg.as_str()) {
        (Some(n), m) if m.starts_with("unknown field") => bad(
            "unknown_field",
            &format!("`{n}` is not a field of this request"),
            &n,
        ),
        (Some(n), m) if m.starts_with("missing field") => {
            bad("missing_field", &format!("the field `{n}` is required"), &n)
        }
        _ => err(
            StatusCode::BAD_REQUEST,
            "invalid_body",
            "the request body does not match the expected shape",
            json!({}),
        ),
    }
}

/// A body checked and parsed as core's `StrictJson` does (content type, then JSON, then shape).
#[allow(clippy::result_large_err)]
pub fn parse_json<T: serde::de::DeserializeOwned>(
    headers: &HeaderMap,
    bytes: &[u8],
) -> Result<T, Response> {
    if !is_json(headers) {
        return Err(invalid_content_type());
    }
    serde_json::from_slice(bytes).map_err(|e| body_error(&e))
}

/// `StrictJson<T>`: `T` must carry `#[serde(deny_unknown_fields)]`.
pub struct AdminJson<T>(pub T);

#[axum::async_trait]
impl<T: serde::de::DeserializeOwned, S: Send + Sync> FromRequest<S> for AdminJson<T> {
    type Rejection = Response;

    async fn from_request(req: Request, state: &S) -> Result<Self, Response> {
        let headers = req.headers().clone();
        if !is_json(&headers) {
            return Err(invalid_content_type());
        }
        let bytes = axum::body::Bytes::from_request(req, state)
            .await
            .map_err(|_| invalid_body())?;
        parse_json(&headers, &bytes).map(Self)
    }
}

/// The query of a strict route: every parameter must be one of `allowed`, none may repeat (`400 unknown_parameter`,
/// `400 duplicate_parameter`, each with `field`); the values come back in order.
#[allow(clippy::result_large_err)]
pub fn strict_query(
    raw: Option<&str>,
    allowed: &[&str],
) -> Result<Vec<(String, String)>, Response> {
    let mut seen: Vec<(String, String)> = Vec::new();
    for (k, v) in url::form_urlencoded::parse(raw.unwrap_or("").as_bytes()) {
        if !allowed.contains(&k.as_ref()) {
            return Err(bad(
                "unknown_parameter",
                "that is not a parameter of this route",
                &echoable(&k),
            ));
        }
        if seen.iter().any(|(n, _)| *n == k) {
            return Err(bad(
                "duplicate_parameter",
                "a parameter was given more than once",
                &k,
            ));
        }
        seen.push((k.into_owned(), v.into_owned()));
    }
    Ok(seen)
}

pub fn param<'a>(q: &'a [(String, String)], name: &str) -> Option<&'a str> {
    q.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

/// `limit` of a strict query: a number in `1..=max`, else `400 invalid_limit` (core parses it as `u32`, so a non-number is the
/// same code).
#[allow(clippy::result_large_err)]
pub fn limit_param(q: &[(String, String)], default: usize, max: usize) -> Result<usize, Response> {
    match param(q, "limit") {
        None => Ok(default),
        Some(v) => match v.parse::<usize>() {
            Ok(n) if (1..=max).contains(&n) => Ok(n),
            _ => Err(bad(
                "invalid_limit",
                &format!("limit must be between 1 and {max}"),
                "limit",
            )),
        },
    }
}

/// The router's net (core's `envelope::seal`) for what axum answers without a body: `405` becomes the JSON envelope, keeping
/// `Allow`. (A bodiless 404 or 403 a handler chose, to simulate an older core, is left as it is.)
pub async fn seal_405(req: Request, next: axum::middleware::Next) -> Response {
    let resp = next.run(req).await;
    if resp.status() != StatusCode::METHOD_NOT_ALLOWED
        || resp.headers().contains_key(header::CONTENT_TYPE)
    {
        return resp;
    }
    let mut out = err(
        StatusCode::METHOD_NOT_ALLOWED,
        "method_not_allowed",
        "this route does not take that method",
        json!({}),
    );
    if let Some(a) = resp.headers().get(header::ALLOW) {
        out.headers_mut().insert(header::ALLOW, a.clone());
    }
    out
}

/// The fallback for an unknown path: `404 not_found` as JSON.
pub async fn fallback() -> Response {
    err(
        StatusCode::NOT_FOUND,
        "not_found",
        "no such route",
        json!({}),
    )
}

//! Request extractors and error bodies matching upstream's `AdminJson` / `AdminQuery` (admin/mod.rs, pagination.rs):
//! fixed message text, a field name only when serde reports one, never the offending value.

use axum::extract::rejection::JsonRejection;
use axum::extract::{FromRequest, FromRequestParts, Request};
use axum::http::request::Parts;
use axum::http::StatusCode;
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

/// `Json<T>` with upstream's rejection mapping.
pub struct AdminJson<T>(pub T);

#[axum::async_trait]
impl<T: serde::de::DeserializeOwned, S: Send + Sync> FromRequest<S> for AdminJson<T> {
    type Rejection = Response;

    async fn from_request(req: Request, state: &S) -> Result<Self, Response> {
        match Json::<T>::from_request(req, state).await {
            Ok(Json(v)) => Ok(Self(v)),
            Err(rej) => Err(match &rej {
                JsonRejection::JsonDataError(_) => match field_from_serde_text(&rej.body_text()) {
                    Some(f) => err(
                        StatusCode::BAD_REQUEST,
                        "invalid_body",
                        &format!("the request body has a missing or invalid `{f}` field"),
                        json!({"field": f}),
                    ),
                    None => err(
                        StatusCode::BAD_REQUEST,
                        "invalid_body",
                        "the request body does not match the expected shape",
                        json!({}),
                    ),
                },
                JsonRejection::JsonSyntaxError(_) => err(
                    StatusCode::BAD_REQUEST,
                    "invalid_json",
                    "the request body is not valid JSON",
                    json!({}),
                ),
                JsonRejection::MissingJsonContentType(_) => err(
                    StatusCode::BAD_REQUEST,
                    "invalid_content_type",
                    "the request needs a `Content-Type: application/json` header",
                    json!({}),
                ),
                _ => invalid_body(),
            }),
        }
    }
}

fn field_from_serde_text(text: &str) -> Option<String> {
    let rest = text.split_once("target type: ").map(|(_, r)| r)?;
    let ident = |s: &str| {
        !s.is_empty()
            && s.chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '[' | ']' | '-'))
    };
    for marker in ["missing field `", "unknown field `"] {
        if let Some((_, after)) = rest.split_once(marker) {
            if let Some((name, _)) = after.split_once('`') {
                if ident(name) {
                    return Some(name.to_string());
                }
            }
        }
    }
    let (path, _) = rest.split_once(": ")?;
    (ident(path) && path != ".").then(|| path.to_string())
}

/// `Query<T>` that rejects with `400 invalid_query`.
pub struct AdminQuery<T>(pub T);

#[axum::async_trait]
impl<T: serde::de::DeserializeOwned, S: Send + Sync> FromRequestParts<S> for AdminQuery<T> {
    type Rejection = Response;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Response> {
        axum::extract::Query::<T>::try_from_uri(&parts.uri)
            .map(|q| AdminQuery(q.0))
            .map_err(|_| {
                err(
                    StatusCode::BAD_REQUEST,
                    "invalid_query",
                    "a query parameter is missing or invalid",
                    json!({}),
                )
            })
    }
}

//! The browser-facing API (spec 4.5): a thin, whitelisting proxy to the coordinator plus the
//! event stream. Request and response bodies are never logged.

use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::sse::Sse;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde_json::{json, Value};
use uuid::Uuid;

use crate::auth::AuthedSession;
use crate::errors::ApiError;
use crate::http::AppState;
use crate::upstream::UpstreamError;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/me", get(me))
        .route("/api/approvals", get(list))
        .route("/api/approvals/:id", get(get_one))
        .route("/api/approvals/:id/decision", post(decide))
        .route("/api/events", get(events))
}

fn not_found() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "not_found", "no such approval")
}

fn bad_request(message: &str) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, "bad_request", message)
}

pub(crate) fn forbidden() -> ApiError {
    ApiError::new(
        StatusCode::FORBIDDEN,
        "forbidden",
        "not an event stream request",
    )
}

/// The signed-in user. `is_operator`, `can_read_tools`, `can_edit_tools`, `can_read_tasks` and `can_read_agent_runs`
/// are booleans computed from the coordinator's session object, or `null` when it did not say (the browser then asks
/// the coordinator, as it did before the object existed); the raw permission list is not sent.
/// `features` holds the boolean members of the object's `features`.
async fn me(s: AuthedSession) -> Json<Value> {
    let m = &s.session.meta;
    Json(json!({
        "username": s.session.username,
        "session_expires_at": s.session.expires_at_unix,
        "is_operator": m.is_operator,
        "can_read_tools": m.can_read_tools,
        "can_edit_tools": m.can_edit_tools,
        "can_read_tasks": m.can_read_tasks,
        "can_read_agent_runs": m.can_read_agent_runs,
        "features": m.features,
        "version": m.version,
    }))
}

/// Turns an upstream answer into the browser's: 2xx bodies pass through (they must be JSON),
/// error bodies are reduced to the whitelisted fields, 401 ends the session, an unreadable
/// upstream is 502.
pub(crate) fn proxied(
    st: &AppState,
    s: &AuthedSession,
    r: Result<(StatusCode, Bytes), UpstreamError>,
) -> Response {
    let (status, body) = match r {
        Ok(x) => x,
        Err(_) => return ApiError::upstream_unavailable().into_response(),
    };
    if status == StatusCode::UNAUTHORIZED {
        st.sessions.remove(&s.id);
        return ApiError::session_expired().into_response();
    }
    if status.is_success() {
        if serde_json::from_slice::<Value>(&body).is_err() {
            return ApiError::upstream_unavailable().into_response();
        }
        return (
            status,
            [(
                header::CONTENT_TYPE,
                HeaderValue::from_static("application/json"),
            )],
            body,
        )
            .into_response();
    }
    ApiError::from_upstream(status, &body).into_response()
}

/// Only `status`, `limit` and `cursor` reach upstream, each at most once, re-encoded.
fn list_query(raw: Option<&str>) -> String {
    let mut out = url::form_urlencoded::Serializer::new(String::new());
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(raw.unwrap_or("").as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    for key in ["status", "limit", "cursor"] {
        if let Some((_, v)) = pairs.iter().find(|(k, _)| k == key) {
            out.append_pair(key, v);
        }
    }
    out.finish()
}

async fn list(State(st): State<AppState>, s: AuthedSession, RawQuery(q): RawQuery) -> Response {
    let q = list_query(q.as_deref());
    let path = if q.is_empty() {
        "/v1/approvals".to_string()
    } else {
        format!("/v1/approvals?{q}")
    };
    let r = st.upstream.get_json(&s.session.token, &path).await;
    proxied(&st, &s, r)
}

async fn get_one(State(st): State<AppState>, s: AuthedSession, Path(id): Path<String>) -> Response {
    let Ok(id) = id.parse::<Uuid>() else {
        return not_found().into_response();
    };
    let r = st
        .upstream
        .get_json(&s.session.token, &format!("/v1/approvals/{id}"))
        .await;
    proxied(&st, &s, r)
}

async fn decide(
    State(st): State<AppState>,
    s: AuthedSession,
    Path(id): Path<String>,
    body: Bytes,
) -> Response {
    let Ok(id) = id.parse::<Uuid>() else {
        return not_found().into_response();
    };
    let parsed: Option<Value> = serde_json::from_slice(&body).ok();
    let field = |k: &str| {
        parsed
            .as_ref()
            .and_then(|v| v.get(k))
            .and_then(Value::as_str)
            .map(str::to_owned)
    };
    let (Some(decision), Some(digest)) = (field("decision"), field("arguments_sha256")) else {
        return bad_request("decision and arguments_sha256 are required").into_response();
    };
    let r = st
        .upstream
        .post_json(
            &s.session.token,
            &format!("/v1/approvals/{id}/decision"),
            &json!({"decision": decision, "arguments_sha256": digest}),
        )
        .await;
    proxied(&st, &s, r)
}

/// A browser event-stream request: `Accept: text/event-stream` and, when `Sec-Fetch-Site` is sent,
/// exactly one of them with the value `same-origin`.
pub(crate) fn stream_request_ok(headers: &HeaderMap) -> bool {
    let accepts = headers
        .get_all(header::ACCEPT)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .any(|v| v.to_ascii_lowercase().contains("text/event-stream"));
    let mut sites = headers.get_all("sec-fetch-site").iter();
    let site_ok = match (sites.next(), sites.next()) {
        (None, _) => true,
        (Some(v), None) => v.to_str().is_ok_and(|v| v == "same-origin"),
        _ => false,
    };
    accepts && site_ok
}

async fn events(State(st): State<AppState>, s: AuthedSession, headers: HeaderMap) -> Response {
    if !stream_request_ok(&headers) {
        return forbidden().into_response();
    }
    // A `Last-Event-ID` that is present but not a single short token is as good as an unknown one: the hub answers it with `reset`.
    let last = {
        let mut all = headers.get_all("last-event-id").iter();
        match (all.next(), all.next()) {
            (None, _) => None,
            (Some(v), None) => Some(
                v.to_str()
                    .ok()
                    .filter(|v| v.len() <= 128)
                    .unwrap_or("?")
                    .to_string(),
            ),
            _ => Some("?".to_string()),
        }
    };
    let tab = match st.hubs.subscribe(s.session.principal, s.id, last).await {
        Ok(t) => t,
        Err(e) => return e.into_response(),
    };
    let mut r = Sse::new(tab.into_events()).into_response();
    let h = r.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert("x-accel-buffering", HeaderValue::from_static("no"));
    r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_query_keeps_only_known_keys_once_and_reencodes() {
        assert_eq!(list_query(None), "");
        assert_eq!(list_query(Some("evil=1&other=2")), "");
        assert_eq!(
            list_query(Some(
                "limit=5&status=pending&status=x&evil=1&cursor=a+b%26c%3Dd"
            )),
            "status=pending&limit=5&cursor=a+b%26c%3Dd"
        );
    }
}

//! The "acting for others" routes: whitelisting pass-throughs to kubeclaw-core's delegated-access API (`/v1/delegated/users`,
//! `/v1/delegated/approvals*`, `/v1/access-grants`) and the relay of the delegated approvals event stream. The caller is
//! always the signed-in user's own session: core decides what the user may see and decide, and the BFF adds no rule of its own.
//! Bodies, queries and event data are never logged.

use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use serde_json::Value;
use uuid::Uuid;

use crate::activity::relay;
use crate::api::{forbidden, proxied, stream_request_ok};
use crate::auth::AuthedSession;
use crate::errors::ApiError;
use crate::http::AppState;

/// The event stream's path, which the request timeout must not cut.
pub(crate) const EVENTS_PATH: &str = "/api/delegated/approval-events";

/// Every event name the relay forwards; anything else is dropped. Data frames keep core's `id:`; `reset` and `session_expired` have none.
pub(crate) const RELAYED: [&str; 5] = [
    "snapshot",
    "approval.created",
    "approval.resolved",
    "reset",
    "session_expired",
];

/// The longest `user` filter (a username) that is forwarded.
const MAX_USER_CHARS: usize = 256;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/delegated/users", get(users))
        .route("/api/delegated/approvals", get(list))
        .route(EVENTS_PATH, get(events))
        .route("/api/delegated/approvals/:id", get(get_one))
        .route("/api/delegated/approvals/:id/decision", post(decide))
        .route("/api/access-grants", get(grants))
}

fn not_found() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "not_found", "no such approval")
}

fn bad_request(code: &str, message: &str) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, code, message)
}

/// The query parameters a route forwards: only `keys`, each at most once, re-encoded, in the order of `keys`. Core refuses an
/// unknown parameter (`400 unknown_parameter`), so nothing else is sent. A `user` (a username of at most 256 characters without
/// control characters) that is empty or longer or has a control character is dropped.
fn filtered_query(raw: Option<&str>, keys: &[&str]) -> String {
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(raw.unwrap_or("").as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    let mut out = url::form_urlencoded::Serializer::new(String::new());
    for key in keys {
        let Some((_, v)) = pairs.iter().find(|(k, _)| k == key) else {
            continue;
        };
        if *key == "user"
            && (v.is_empty()
                || v.chars().count() > MAX_USER_CHARS
                || v.chars().any(char::is_control))
        {
            continue;
        }
        out.append_pair(key, v);
    }
    out.finish()
}

/// The approvals list: `user`, `status`, `limit` and `cursor` reach upstream (`state` was the old name and is no longer a parameter).
pub(crate) fn list_query(raw: Option<&str>) -> String {
    filtered_query(raw, &["user", "status", "limit", "cursor"])
}

/// The two paged lists without filters (`/v1/delegated/users`, `/v1/access-grants`): `limit` and `cursor`.
pub(crate) fn page_query(raw: Option<&str>) -> String {
    filtered_query(raw, &["limit", "cursor"])
}

fn with_query(path: &str, q: String) -> String {
    if q.is_empty() {
        path.to_string()
    } else {
        format!("{path}?{q}")
    }
}

async fn users(State(st): State<AppState>, s: AuthedSession, RawQuery(q): RawQuery) -> Response {
    let path = with_query("/v1/delegated/users", page_query(q.as_deref()));
    let r = st.upstream.get_json(&s.session.token, &path).await;
    proxied(&st, &s, r)
}

async fn grants(State(st): State<AppState>, s: AuthedSession, RawQuery(q): RawQuery) -> Response {
    let path = with_query("/v1/access-grants", page_query(q.as_deref()));
    let r = st.upstream.get_json(&s.session.token, &path).await;
    proxied(&st, &s, r)
}

async fn list(State(st): State<AppState>, s: AuthedSession, RawQuery(q): RawQuery) -> Response {
    let path = with_query("/v1/delegated/approvals", list_query(q.as_deref()));
    let r = st.upstream.get_json(&s.session.token, &path).await;
    proxied(&st, &s, r)
}

async fn get_one(State(st): State<AppState>, s: AuthedSession, Path(id): Path<String>) -> Response {
    let Ok(id) = id.parse::<Uuid>() else {
        return not_found().into_response();
    };
    let r = st
        .upstream
        .get_json(&s.session.token, &format!("/v1/delegated/approvals/{id}"))
        .await;
    proxied(&st, &s, r)
}

/// The body goes to core as it came (core answers `unknown_field`, `missing_field` and `invalid_body` itself); only what cannot be
/// forwarded is answered here, with core's codes: a content type that is not JSON and a body that is not JSON.
async fn decide(
    State(st): State<AppState>,
    s: AuthedSession,
    Path(id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let Ok(id) = id.parse::<Uuid>() else {
        return not_found().into_response();
    };
    let json_type = headers
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            let v = v.trim().to_ascii_lowercase();
            v == "application/json" || v.starts_with("application/json;")
        });
    if !json_type {
        return bad_request(
            "invalid_content_type",
            "the request needs a `Content-Type: application/json` header",
        )
        .into_response();
    }
    let Ok(parsed) = serde_json::from_slice::<Value>(&body) else {
        return bad_request("invalid_json", "the request body is not valid JSON").into_response();
    };
    let r = st
        .upstream
        .post_json(
            &s.session.token,
            &format!("/v1/delegated/approvals/{id}/decision"),
            &parsed,
        )
        .await;
    proxied(&st, &s, r)
}

async fn events(State(st): State<AppState>, s: AuthedSession, headers: HeaderMap) -> Response {
    if !stream_request_ok(&headers) {
        return forbidden().into_response();
    }
    relay(
        &st,
        &s,
        "/v1/delegated/approval-events",
        crate::activity::last_event_id(&headers).as_deref(),
        &RELAYED,
    )
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn list_query_keeps_only_known_keys_once_and_reencodes() {
        assert_eq!(list_query(None), "");
        assert_eq!(list_query(Some("evil=1&other=2")), "");
        // `state` is the pre-rename name: no route takes it any more.
        assert_eq!(list_query(Some("state=pending")), "");
        assert_eq!(
            list_query(Some(
                "limit=5&status=pending&user=bo%26b&user=x&status=x&state=x&evil=1&cursor=a+b%26c%3Dd"
            )),
            "user=bo%26b&status=pending&limit=5&cursor=a+b%26c%3Dd"
        );
    }

    #[test]
    fn page_query_keeps_limit_and_cursor_only() {
        assert_eq!(page_query(Some("user=a&status=x&evil=1")), "");
        assert_eq!(
            page_query(Some("cursor=a%3D&limit=7&limit=8&user=x")),
            "limit=7&cursor=a%3D"
        );
    }

    #[test]
    fn list_query_drops_a_bad_user_filter() {
        assert_eq!(list_query(Some("user=")), "");
        assert_eq!(list_query(Some("user=a%0Ab")), "");
        assert_eq!(list_query(Some(&format!("user={}", "a".repeat(257)))), "");
        let ok = "a".repeat(256);
        assert_eq!(
            list_query(Some(&format!("user={ok}"))),
            format!("user={ok}")
        );
    }

    #[test]
    fn only_the_documented_events_are_relayed() {
        assert!(RELAYED.contains(&"approval.created"));
        assert!(!RELAYED.contains(&"turn.started"));
    }

    #[test]
    fn data_frames_keep_their_id_and_control_frames_have_none() {
        for name in RELAYED {
            let want = (name != "reset" && name != "session_expired").then(|| "ab12-7".to_string());
            assert_eq!(
                crate::activity::relay_id(name, Some("ab12-7")),
                want,
                "{name}"
            );
        }
    }
}

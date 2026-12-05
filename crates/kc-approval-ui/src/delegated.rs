//! The "acting for others" routes: whitelisting pass-throughs to kubeclaw-core's delegated-access API (`/v1/delegated/users`,
//! `/v1/delegated/approvals*`, `/v1/access-grants/mine`) and the relay of the delegated approvals event stream. The caller is
//! always the signed-in user's own session: core decides what the user may see and decide, and the BFF adds no rule of its own.
//! Bodies, queries and event data are never logged.

use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::activity::relay;
use crate::api::{forbidden, proxied, stream_request_ok};
use crate::auth::AuthedSession;
use crate::errors::ApiError;
use crate::http::AppState;

/// The event stream's path, which the request timeout must not cut.
pub(crate) const EVENTS_PATH: &str = "/api/delegated/approvals/events";

/// Every event name the relay forwards; anything else is dropped. The stream has no ids, so nothing is numbered.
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
        .route("/api/access-grants/mine", get(mine))
}

fn not_found() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "not_found", "no such approval")
}

fn bad_request(message: &str) -> ApiError {
    ApiError::new(StatusCode::BAD_REQUEST, "bad_request", message)
}

/// Only `user` (a username of at most 256 characters without control characters, else dropped), `state`, `limit` and `cursor`
/// reach upstream, each at most once, re-encoded.
pub(crate) fn list_query(raw: Option<&str>) -> String {
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(raw.unwrap_or("").as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    let mut out = url::form_urlencoded::Serializer::new(String::new());
    for key in ["user", "state", "limit", "cursor"] {
        let Some((_, v)) = pairs.iter().find(|(k, _)| k == key) else {
            continue;
        };
        if key == "user"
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

async fn users(State(st): State<AppState>, s: AuthedSession) -> Response {
    let r = st
        .upstream
        .get_json(&s.session.token, "/v1/delegated/users")
        .await;
    proxied(&st, &s, r)
}

async fn mine(State(st): State<AppState>, s: AuthedSession) -> Response {
    let r = st
        .upstream
        .get_json(&s.session.token, "/v1/access-grants/mine")
        .await;
    proxied(&st, &s, r)
}

async fn list(State(st): State<AppState>, s: AuthedSession, RawQuery(q): RawQuery) -> Response {
    let q = list_query(q.as_deref());
    let path = if q.is_empty() {
        "/v1/delegated/approvals".to_string()
    } else {
        format!("/v1/delegated/approvals?{q}")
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
        .get_json(&s.session.token, &format!("/v1/delegated/approvals/{id}"))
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
            &format!("/v1/delegated/approvals/{id}/decision"),
            &json!({"decision": decision, "arguments_sha256": digest}),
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
        "/v1/delegated/approvals/events",
        None,
        &RELAYED,
        &[],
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
        assert_eq!(
            list_query(Some(
                "limit=5&state=pending&user=bo%26b&user=x&state=x&evil=1&cursor=a+b%26c%3Dd"
            )),
            "user=bo%26b&state=pending&limit=5&cursor=a+b%26c%3Dd"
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
    fn the_stream_has_no_stored_kinds_so_an_upstream_id_is_never_relayed() {
        // `relay(.., &[])`: no event name is numbered, whatever `id:` upstream sent.
        for name in RELAYED {
            assert_eq!(crate::activity::relay_id_in(&[], name, Some("ab12-7")), None, "{name}");
        }
    }
}

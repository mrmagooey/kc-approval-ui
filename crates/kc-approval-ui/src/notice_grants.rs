//! The notices page's BFF routes: the list and the two deletes over kubeclaw-core's notice grants API
//! (`GET /v1/notice-grants`, `DELETE /v1/notice-grants/:capability`, `DELETE /v1/notice-grants`). Core answers for the
//! signed-in user only and decides everything, so the BFF adds no authorization: it forwards no query and no body, lower-
//! cases and checks the capability segment (a bad one never reaches core), and passes a `204` through as an empty `204`.
//! Core's errors pass through the same whitelist as the other routes. Bodies are never logged.

use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;

use crate::api::proxied;
use crate::auth::AuthedSession;
use crate::errors::ApiError;
use crate::http::AppState;
use crate::upstream::UpstreamError;

/// The routes, under the ordinary body limit.
pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/notice-grants", get(list).delete(delete_all))
        .route(
            "/api/notice-grants/:capability",
            axum::routing::delete(delete_one),
        )
}

fn bad_capability() -> ApiError {
    let mut e = ApiError::new(
        StatusCode::BAD_REQUEST,
        "invalid_capability",
        "`capability` is not a capability name",
    );
    e.field = Some("capability".into());
    e
}

/// Core's capability-name rule (`agent_names::valid_capability_name`): lowercase letters and digits in non-empty parts
/// joined by single underscores, at most 61 bytes.
fn valid_capability(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 61
        && s.split('_').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
}

/// The decoded path segment, lower-cased and checked. `all` passes: core refuses it.
fn capability_segment(raw: &str) -> Result<String, ApiError> {
    let lower = raw.to_ascii_lowercase();
    if valid_capability(&lower) {
        Ok(lower)
    } else {
        Err(bad_capability())
    }
}

/// A delete's answer: `204` is an empty `204`; every other status goes through `proxied` (a `401` ends the session, an
/// error body is whitelisted, a 2xx that is not a `204` is an unreadable upstream).
fn deleted(
    st: &AppState,
    s: &AuthedSession,
    r: Result<(StatusCode, Bytes), UpstreamError>,
) -> Response {
    match r {
        Ok((StatusCode::NO_CONTENT, _)) => StatusCode::NO_CONTENT.into_response(),
        Ok((status, _)) if status.is_success() => ApiError::upstream_unavailable().into_response(),
        r => proxied(st, s, r),
    }
}

async fn list(State(st): State<AppState>, s: AuthedSession) -> Response {
    let r = st
        .upstream
        .get_json(&s.session.token, "/v1/notice-grants")
        .await;
    proxied(&st, &s, r)
}

async fn delete_one(
    State(st): State<AppState>,
    s: AuthedSession,
    Path(raw): Path<String>,
) -> Response {
    let cap = match capability_segment(&raw) {
        Ok(c) => c,
        Err(e) => return e.into_response(),
    };
    let r = st
        .upstream
        .delete(&s.session.token, &format!("/v1/notice-grants/{cap}"))
        .await;
    deleted(&st, &s, r)
}

async fn delete_all(State(st): State<AppState>, s: AuthedSession) -> Response {
    let r = st
        .upstream
        .delete(&s.session.token, "/v1/notice-grants")
        .await;
    deleted(&st, &s, r)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fault(raw: &str) -> Option<(String, Option<String>)> {
        capability_segment(raw).err().map(|e| (e.code, e.field))
    }

    #[test]
    fn capability_segment_table() {
        assert_eq!(capability_segment("scanner").unwrap(), "scanner");
        assert_eq!(capability_segment("Scanner").unwrap(), "scanner");
        assert_eq!(capability_segment("a_b2").unwrap(), "a_b2");
        assert_eq!(capability_segment("all").unwrap(), "all");
        assert_eq!(capability_segment(&"a".repeat(61)).unwrap().len(), 61);
        let bad = [
            "".to_string(),
            "__x".into(),
            "x__y".into(),
            "_x".into(),
            "x_".into(),
            "a".repeat(62),
            "x.y".into(),
            "x%2fy".into(),
            "x/y".into(),
            "caf\u{e9}".into(),
            "scanner\u{212a}".into(),
            "\u{212a}".into(),
        ];
        for b in bad {
            assert_eq!(
                fault(&b),
                Some(("invalid_capability".into(), Some("capability".into()))),
                "{b}"
            );
        }
    }

    #[tokio::test]
    async fn a_204_passes_through_empty_and_other_2xx_is_a_502() {
        let cfg = crate::config::Config::from_vars(|k| match k {
            "KCA_PUBLIC_ORIGIN" => Some("http://localhost:8080".to_string()),
            "KCA_COORDINATOR_ADMIN_URL" => Some("http://coordinator:9002".into()),
            _ => None,
        })
        .unwrap();
        let st = AppState::new(std::sync::Arc::new(cfg)).unwrap();
        let (id, _) = st.sessions.create(
            uuid::Uuid::new_v4(),
            "alice",
            crate::secret::SecretString::new("t"),
        );
        let s = AuthedSession {
            session: st.sessions.get(&id).unwrap(),
            id,
        };
        let r = deleted(&st, &s, Ok((StatusCode::NO_CONTENT, Bytes::new())));
        assert_eq!(r.status(), StatusCode::NO_CONTENT);
        assert!(r.headers().get(axum::http::header::CONTENT_TYPE).is_none());
        for code in [StatusCode::OK, StatusCode::ACCEPTED] {
            let r = deleted(&st, &s, Ok((code, Bytes::from_static(b"{}"))));
            assert_eq!(r.status(), StatusCode::BAD_GATEWAY, "{code}");
        }
    }
}

//! The tasks page's BFF routes (spec 5.1): the read side over kubeclaw-core's background task admin API
//! (`GET /admin/tasks`, `GET /admin/tasks/:id`, `GET /admin/tasks/:id/tree`). Core's grants decide: the BFF adds no
//! authorization of its own, it only validates and forwards a whitelist of query keys. Core's answers pass through the
//! same error whitelist as the other routes, except that `result_content` is stripped from every forwarded body: the page
//! never shows it (it can be large and is the owner's output), so the browser never receives it either. Bodies and
//! queries are never logged.

use axum::async_trait;
use axum::extract::{FromRequestParts, Path, RawQuery, State};
use axum::http::request::Parts;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use serde_json::Value;
use uuid::Uuid;

use crate::api::proxied;
use crate::auth::AuthedSession;
use crate::errors::ApiError;
use crate::http::AppState;
use crate::upstream::UpstreamError;

/// The read routes, under the ordinary body limit.
pub fn read_routes() -> Router<AppState> {
    Router::new()
        .route("/api/tasks", get(list))
        .route("/api/tasks/:id", get(detail))
        .route("/api/tasks/:id/tree", get(tree))
}

/// The member no forwarded body may carry.
const WITHHELD: &str = "result_content";

/// The `:id` path segment, a UUID. A segment that is not one, or that axum cannot percent-decode, is the same JSON
/// `not_found` (never axum's plain-text 400). The upstream path is built from the parsed value, never from the text.
pub(crate) struct TaskId(pub(crate) Uuid);

#[async_trait]
impl FromRequestParts<AppState> for TaskId {
    type Rejection = Response;

    async fn from_request_parts(p: &mut Parts, st: &AppState) -> Result<Self, Response> {
        match Path::<String>::from_request_parts(p, st).await {
            Ok(Path(s)) if is_uuid(&s) => {
                Ok(TaskId(s.parse().map_err(|_| not_found().into_response())?))
            }
            _ => Err(not_found().into_response()),
        }
    }
}

/// The hyphenated form only (8-4-4-4-12 hex digits); `Uuid::parse_str` also takes braced, simple and urn spellings.
fn is_uuid(s: &str) -> bool {
    s.len() == 36
        && s.bytes().enumerate().all(|(i, b)| match i {
            8 | 13 | 18 | 23 => b == b'-',
            _ => b.is_ascii_hexdigit(),
        })
}

pub(crate) fn not_found() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "not_found", "no such task")
}

fn bad_field(name: &str, message: &str) -> ApiError {
    let mut e = ApiError::new(StatusCode::BAD_REQUEST, &format!("invalid_{name}"), message);
    e.field = Some(name.into());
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

/// Core's username rule (`rbac::valid_username`): lowercase letters, digits, `_`, `-` and `.`, not empty. Core states no
/// length limit; at most 128 bytes are accepted here so a query stays small.
fn valid_user(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && s.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'_' | b'-' | b'.')
        })
}

const STATUSES: [&str; 5] = ["running", "completed", "failed", "cancelled", "timed_out"];
const SOURCES: [&str; 3] = ["capability", "job", "agent"];
const DEFAULT_LIMIT: u32 = 50;
const MAX_LIMIT: u32 = 200;

/// The first value of each whitelisted key, validated and re-encoded; every other key is dropped. A bad first value is a
/// 400 naming it (`invalid_<name>`, `field`), even when a later one would be fine. `limit` is always sent (default 50).
pub(crate) fn list_query(raw: Option<&str>) -> Result<String, ApiError> {
    let pairs: Vec<(String, String)> = url::form_urlencoded::parse(raw.unwrap_or("").as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    let first = |key: &str| {
        pairs
            .iter()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v.as_str())
    };
    let mut out = url::form_urlencoded::Serializer::new(String::new());
    if let Some(s) = first("status") {
        if !STATUSES.contains(&s) {
            return Err(bad_field("status", "status is not a task status"));
        }
        out.append_pair("status", s);
    }
    if let Some(s) = first("source") {
        if !SOURCES.contains(&s) {
            return Err(bad_field(
                "source",
                "source must be capability, job or agent",
            ));
        }
        out.append_pair("source", s);
    }
    if let Some(c) = first("capability") {
        if !valid_capability(c) {
            return Err(bad_field(
                "capability",
                "capability is not a capability name",
            ));
        }
        out.append_pair("capability", c);
    }
    if let Some(u) = first("user") {
        if !valid_user(u) {
            return Err(bad_field("user", "user is not a username"));
        }
        out.append_pair("user", u);
    }
    let limit = match first("limit") {
        None => DEFAULT_LIMIT,
        Some(l) => (!l.is_empty() && l.len() <= 4 && l.bytes().all(|b| b.is_ascii_digit()))
            .then(|| l.parse::<u32>().ok())
            .flatten()
            .filter(|n| (1..=MAX_LIMIT).contains(n))
            .ok_or_else(|| bad_field("limit", "limit must be between 1 and 200"))?,
    };
    out.append_pair("limit", &limit.to_string());
    if let Some(c) = first("cursor") {
        let ok = (1..=512).contains(&c.len())
            && c.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if !ok {
            return Err(bad_field("cursor", "invalid cursor"));
        }
        out.append_pair("cursor", c);
    }
    Ok(out.finish())
}

/// `body` without any `result_content` member, at any depth. A body that is not JSON is returned as it is (the caller
/// answers it as an unreadable upstream).
fn without_result_content(body: axum::body::Bytes) -> axum::body::Bytes {
    fn strip(v: &mut Value) {
        match v {
            Value::Object(m) => {
                m.remove(WITHHELD);
                m.values_mut().for_each(strip);
            }
            Value::Array(a) => a.iter_mut().for_each(strip),
            _ => {}
        }
    }
    match serde_json::from_slice::<Value>(&body) {
        Ok(mut v) => {
            strip(&mut v);
            serde_json::to_vec(&v).map_or(body, Into::into)
        }
        Err(_) => body,
    }
}

/// Core's answer to the browser: a 2xx body loses `result_content`; everything else is `proxied` as it is.
fn forwarded(
    st: &AppState,
    s: &AuthedSession,
    r: Result<(StatusCode, axum::body::Bytes), UpstreamError>,
) -> Response {
    let r = r.map(|(status, body)| {
        if status.is_success() {
            (status, without_result_content(body))
        } else {
            (status, body)
        }
    });
    proxied(st, s, r)
}

async fn list(State(st): State<AppState>, s: AuthedSession, RawQuery(q): RawQuery) -> Response {
    let q = match list_query(q.as_deref()) {
        Ok(q) => q,
        Err(e) => return e.into_response(),
    };
    let r = st
        .upstream
        .get_json(&s.session.token, &format!("/admin/tasks?{q}"))
        .await;
    forwarded(&st, &s, r)
}

async fn detail(State(st): State<AppState>, s: AuthedSession, TaskId(id): TaskId) -> Response {
    let r = st
        .upstream
        .get_json(
            &s.session.token,
            &format!("/admin/tasks/{}", id.hyphenated()),
        )
        .await;
    forwarded(&st, &s, r)
}

async fn tree(State(st): State<AppState>, s: AuthedSession, TaskId(id): TaskId) -> Response {
    let r = st
        .upstream
        .get_json(
            &s.session.token,
            &format!("/admin/tasks/{}/tree", id.hyphenated()),
        )
        .await;
    forwarded(&st, &s, r)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fault(raw: &str) -> Option<(String, Option<String>)> {
        list_query(Some(raw)).err().map(|e| (e.code, e.field))
    }

    #[test]
    fn the_whitelist_keeps_known_keys_once_and_reencodes() {
        assert_eq!(list_query(None).unwrap(), "limit=50");
        assert_eq!(list_query(Some("evil=1&other=2")).unwrap(), "limit=50");
        assert_eq!(
            list_query(Some(
                "cursor=a-b_c&limit=7&user=al.ice&capability=scanner_2&source=job&status=timed_out&status=x&evil=1"
            ))
            .unwrap(),
            "status=timed_out&source=job&capability=scanner_2&user=al.ice&limit=7&cursor=a-b_c"
        );
    }

    #[test]
    fn bad_values_name_their_field() {
        let long = "a".repeat(513);
        let cases: Vec<(String, &str)> = vec![
            ("status=weird".into(), "status"),
            ("status=".into(), "status"),
            ("status=Running".into(), "status"),
            ("source=usage".into(), "source"),
            ("capability=Bad".into(), "capability"),
            ("capability=a__b".into(), "capability"),
            ("capability=_a".into(), "capability"),
            ("capability=".into(), "capability"),
            (format!("capability={}", "a".repeat(62)), "capability"),
            ("user=Alice".into(), "user"),
            ("user=a%3Ab".into(), "user"),
            ("user=".into(), "user"),
            (format!("user={}", "a".repeat(129)), "user"),
            ("limit=0".into(), "limit"),
            ("limit=201".into(), "limit"),
            ("limit=abc".into(), "limit"),
            ("limit=-1".into(), "limit"),
            ("limit=".into(), "limit"),
            ("limit=00001".into(), "limit"),
            ("cursor=a%20b".into(), "cursor"),
            ("cursor=a.b".into(), "cursor"),
            ("cursor=".into(), "cursor"),
            (format!("cursor={long}"), "cursor"),
        ];
        for (q, field) in cases {
            assert_eq!(
                fault(&q),
                Some((format!("invalid_{field}"), Some(field.to_string()))),
                "{q}"
            );
        }
        assert!(list_query(Some(&format!("cursor={}", "a".repeat(512)))).is_ok());
        assert_eq!(list_query(Some("limit=200")).unwrap(), "limit=200");
        assert_eq!(list_query(Some("limit=1")).unwrap(), "limit=1");
        assert!(list_query(Some(&format!("capability={}", "a".repeat(61)))).is_ok());
    }

    #[test]
    fn the_id_is_the_hyphenated_uuid_only() {
        assert!(is_uuid("0b3f6a52-6f0e-4c3f-9a52-3a6f0e4c3f9a"));
        assert!(!is_uuid("0b3f6a526f0e4c3f9a523a6f0e4c3f9a"));
        assert!(!is_uuid("{0b3f6a52-6f0e-4c3f-9a52-3a6f0e4c3f9a}"));
        assert!(!is_uuid("urn:uuid:0b3f6a52-6f0e-4c3f-9a52-3a6f0e4c3f9a"));
        assert!(!is_uuid("0b3f6a52-6f0e-4c3f-9a52-3a6f0e4c3f9z"));
        assert!(!is_uuid(""));
    }

    #[test]
    fn result_content_is_stripped_at_every_depth() {
        let body = axum::body::Bytes::from(
            r#"{"items":[{"id":"a","result_content":"x"}],"task":{"result_content":{"big":1},"progress":"about result_content here"},"result_content":null,"children":[{"result_content":1}]}"#,
        );
        let v: Value = serde_json::from_slice(&without_result_content(body)).unwrap();
        assert!(!v.to_string().contains("\"result_content\""), "{v}");
        assert_eq!(
            v["task"]["progress"], "about result_content here",
            "values are untouched"
        );
        assert_eq!(v["items"][0]["id"], "a");
        let not_json = axum::body::Bytes::from_static(b"nope");
        assert_eq!(without_result_content(not_json.clone()), not_json);
    }
}

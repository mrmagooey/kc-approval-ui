//! The tools page's BFF routes (spec 4.1): the read side over kubeclaw-core's registry tools API.
//! Core's list answer passes through; the detail answer adds an etag, the SHA-256 of the exact
//! bytes core served. Bodies, queries, manifests and etags are never logged.

use axum::body::Bytes;
use axum::extract::{Path, RawQuery, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

use crate::api::proxied;
use crate::auth::AuthedSession;
use crate::errors::ApiError;
use crate::http::AppState;

/// The routes that live under the ordinary 16 KiB body limit.
pub fn read_routes() -> Router<AppState> {
    Router::new()
        .route("/api/tools", get(list))
        .route("/api/tools/:name", get(detail))
}

/// The routes that carry a manifest body (the wider limit); filled in with the write side.
pub fn write_routes() -> Router<AppState> {
    Router::new()
}

pub(crate) fn not_found() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "not_found", "no such tool")
}

/// `^[a-z0-9_]{1,64}$`, byte-wise.
pub(crate) fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// Lowercase hex SHA-256 of `bytes`.
pub(crate) fn etag_of(bytes: &[u8]) -> String {
    use std::fmt::Write;
    Sha256::digest(bytes)
        .iter()
        .fold(String::with_capacity(64), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// Exactly 64 of `[0-9a-f]`. Used by the write side.
#[allow(dead_code)]
pub(crate) fn valid_etag(s: &str) -> bool {
    s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn bad_field(code: &str, message: &str, field: &str) -> ApiError {
    let mut e = ApiError::new(StatusCode::BAD_REQUEST, code, message);
    e.field = Some(field.into());
    e
}

/// The first `limit` (1..=200) and the first `cursor` (1..=512 of `[A-Za-z0-9_-]`), re-encoded;
/// every other key is dropped. A bad first value is a 400 even when a later one would be fine.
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
    if let Some(l) = first("limit") {
        let n = (!l.is_empty() && l.len() <= 4 && l.bytes().all(|b| b.is_ascii_digit()))
            .then(|| l.parse::<u32>().ok())
            .flatten()
            .filter(|n| (1..=200).contains(n))
            .ok_or_else(|| {
                bad_field("invalid_limit", "limit must be between 1 and 200", "limit")
            })?;
        out.append_pair("limit", &n.to_string());
    }
    if let Some(c) = first("cursor") {
        let ok = (1..=512).contains(&c.len())
            && c.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        if !ok {
            return Err(bad_field("invalid_cursor", "invalid cursor", "cursor"));
        }
        out.append_pair("cursor", c);
    }
    Ok(out.finish())
}

/// One tool as core served it: the exact bytes (the etag is over these) and the parsed object.
pub(crate) struct Loaded {
    pub(crate) bytes: Bytes,
    pub(crate) manifest: Map<String, Value>,
}

/// Reads `name` from core. `Ok(None)` is a 404; a 401 ends the session; a 2xx that is not a JSON
/// object, or an unreachable core, is a 502; any other status is core's error, whitelisted.
#[allow(clippy::result_large_err)]
pub(crate) async fn load(
    st: &AppState,
    s: &AuthedSession,
    name: &str,
) -> Result<Option<Loaded>, Response> {
    let r = st
        .upstream
        .get_json(&s.session.token, &format!("/admin/registry/tools/{name}"))
        .await;
    let (status, bytes) = match r {
        Ok(x) => x,
        Err(_) => return Err(ApiError::upstream_unavailable().into_response()),
    };
    match status {
        StatusCode::OK => match serde_json::from_slice::<Value>(&bytes) {
            Ok(Value::Object(manifest)) => Ok(Some(Loaded { bytes, manifest })),
            _ => Err(ApiError::upstream_unavailable().into_response()),
        },
        StatusCode::NOT_FOUND => Ok(None),
        StatusCode::UNAUTHORIZED => {
            st.sessions.remove(&s.id);
            Err(ApiError::session_expired().into_response())
        }
        s if s.is_success() => Err(ApiError::upstream_unavailable().into_response()),
        s => Err(ApiError::from_upstream(s, &bytes).into_response()),
    }
}

async fn list(State(st): State<AppState>, s: AuthedSession, RawQuery(q): RawQuery) -> Response {
    let q = match list_query(q.as_deref()) {
        Ok(q) => q,
        Err(e) => return e.into_response(),
    };
    let path = if q.is_empty() {
        "/admin/registry/tools".to_string()
    } else {
        format!("/admin/registry/tools?{q}")
    };
    let r = st.upstream.get_json(&s.session.token, &path).await;
    proxied(&st, &s, r)
}

async fn detail(
    State(st): State<AppState>,
    s: AuthedSession,
    Path(name): Path<String>,
) -> Response {
    if !valid_name(&name) {
        return not_found().into_response();
    }
    match load(&st, &s, &name).await {
        Err(r) => r,
        Ok(None) => not_found().into_response(),
        Ok(Some(l)) => {
            Json(json!({"manifest": l.manifest, "etag": etag_of(&l.bytes)})).into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn etag_of_known_vectors() {
        assert_eq!(
            etag_of(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        let abc = etag_of(b"abc");
        assert_eq!(
            abc,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(abc.len(), 64);
        assert_eq!(abc, abc.to_lowercase());
    }

    #[test]
    fn valid_name_table() {
        let long = "a".repeat(64);
        for ok in ["a", "x_1", long.as_str()] {
            assert!(valid_name(ok), "{ok}");
        }
        let too_long = "a".repeat(65);
        for bad in [
            "",
            too_long.as_str(),
            "A",
            "a-b",
            "a.b",
            "a/b",
            "a%2fb",
            "a\0",
            "é",
        ] {
            assert!(!valid_name(bad), "{bad:?}");
        }
    }

    #[test]
    fn valid_etag_table() {
        assert!(valid_etag(&"a1".repeat(32)));
        assert!(valid_etag(&"0".repeat(64)));
        for bad in [
            "a".repeat(63),
            "a".repeat(65),
            "A".repeat(64),
            "g".repeat(64),
            String::new(),
        ] {
            assert!(!valid_etag(&bad), "{bad:?}");
        }
    }

    fn code(r: Result<String, ApiError>) -> (String, Option<String>) {
        let e = r.unwrap_err();
        assert_eq!(e.status, StatusCode::BAD_REQUEST);
        (e.code, e.field)
    }

    #[test]
    fn list_query_table() {
        assert_eq!(list_query(None).unwrap(), "");
        assert_eq!(list_query(Some("")).unwrap(), "");
        for (q, want) in [("limit=1", "limit=1"), ("limit=200", "limit=200")] {
            assert_eq!(list_query(Some(q)).unwrap(), want);
        }
        for q in [
            "limit=0",
            "limit=201",
            "limit=abc",
            "limit=-1",
            "limit=",
            "limit=%2B5",
            "limit=99999999999",
        ] {
            assert_eq!(
                code(list_query(Some(q))),
                ("invalid_limit".into(), Some("limit".into())),
                "{q}"
            );
        }
        assert_eq!(list_query(Some("limit=7&limit=9")).unwrap(), "limit=7");
        assert!(list_query(Some("limit=0&limit=5")).is_err());
        assert_eq!(list_query(Some("limit=5&limit=0")).unwrap(), "limit=5");

        let c512 = "a".repeat(512);
        assert_eq!(list_query(Some("cursor=a")).unwrap(), "cursor=a");
        assert_eq!(
            list_query(Some(&format!("cursor={c512}"))).unwrap(),
            format!("cursor={c512}")
        );
        assert_eq!(list_query(Some("cursor=A-_9")).unwrap(), "cursor=A-_9");
        for q in [
            "cursor=".to_string(),
            format!("cursor={}", "a".repeat(513)),
            "cursor=a%20b".into(),
            "cursor=a b".into(),
            "cursor=a%2Fb".into(),
            "cursor=a/b".into(),
            "cursor=a%2Bb".into(),
            "cursor=a+b".into(),
            "cursor=%3D".into(),
            "cursor==".into(),
        ] {
            assert_eq!(
                code(list_query(Some(&q))),
                ("invalid_cursor".into(), Some("cursor".into())),
                "{q}"
            );
        }
        assert!(list_query(Some("cursor=%20&cursor=ok")).is_err());
        assert_eq!(list_query(Some("cursor=a&cursor=%20")).unwrap(), "cursor=a");

        let out = list_query(Some("evil=1&cursor=ab&limit=3&q=x&evil=2")).unwrap();
        assert_eq!(out, "limit=3&cursor=ab");
        assert!(!out.contains("evil") && !out.contains("q="));
    }
}

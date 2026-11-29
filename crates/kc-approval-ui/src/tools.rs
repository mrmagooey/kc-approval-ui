//! The tools page's BFF routes (spec 4.1): the read side over kubeclaw-core's registry tools API.
//! Core's list answer passes through; the detail answer adds an etag, the SHA-256 of the exact
//! bytes core served. Bodies, queries, manifests and etags are never logged.

use axum::async_trait;
use axum::body::Body;
use axum::body::Bytes;
use axum::extract::{FromRequestParts, Path, RawQuery, State};
use axum::handler::Handler;
use axum::http::request::Parts;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, put};
use axum::{Json, Router};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use tower_http::limit::RequestBodyLimitLayer;

use crate::api::proxied;
use crate::auth::AuthedSession;
use crate::errors::ApiError;
use crate::http::{AppState, BODY_LIMIT, TOOLS_BODY_LIMIT};

/// The routes that live under the ordinary 16 KiB body limit.
pub fn read_routes() -> Router<AppState> {
    Router::new()
        .route("/api/tools", get(list))
        .route("/api/tools/:name", get(detail))
}

/// The routes that carry a manifest body (the wider limit): `PUT` and `DELETE` on one tool.
pub fn write_routes() -> Router<AppState> {
    // `wide` carries the 1 MiB limit for the whole router; DELETE has no body, so it is narrowed
    // back to the ordinary limit and only PUT stays wide.
    Router::new().route(
        "/api/tools/:name",
        put(put_tool).delete(delete_tool.layer(RequestBodyLimitLayer::new(BODY_LIMIT))),
    )
}

/// The `:name` path segment. A segment axum cannot percent-decode is the same JSON `not_found` as
/// any other name that is not a tool name, never axum's plain-text 400.
pub(crate) struct ToolName(pub(crate) String);

#[async_trait]
impl FromRequestParts<AppState> for ToolName {
    type Rejection = Response;

    async fn from_request_parts(p: &mut Parts, st: &AppState) -> Result<Self, Response> {
        match Path::<String>::from_request_parts(p, st).await {
            Ok(Path(n)) => Ok(ToolName(n)),
            Err(_) => Err(not_found().into_response()),
        }
    }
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

/// Exactly 64 of `[0-9a-f]`.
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
    // Defence in depth: no upstream path is ever built from an unvalidated name.
    if !valid_name(name) {
        return Ok(None);
    }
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
    ToolName(name): ToolName,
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

/// What the compare GET said about the tool against the etag the browser sent.
#[derive(Debug, PartialEq, Eq)]
enum Decision {
    Create,
    Edit,
    Exists,
    Gone,
    Conflict,
}

/// Spec 4.3: `current` is core's bytes (`None` = absent), `etag` the browser's (`None` = create).
fn decide(current: Option<&[u8]>, etag: Option<&str>) -> Decision {
    match (current, etag) {
        (None, None) => Decision::Create,
        (Some(_), None) => Decision::Exists,
        (None, Some(_)) => Decision::Gone,
        (Some(b), Some(e)) if etag_of(b) == e => Decision::Edit,
        (Some(_), Some(_)) => Decision::Conflict,
    }
}

struct PutBody {
    manifest: Map<String, Value>,
    etag: Option<String>,
}

fn parse_put_body(bytes: &[u8], name: &str) -> Result<PutBody, ApiError> {
    let bad = |m: &str| ApiError::new(StatusCode::BAD_REQUEST, "bad_request", m);
    let Ok(Value::Object(mut top)) = serde_json::from_slice::<Value>(bytes) else {
        return Err(bad("the body must be a JSON object"));
    };
    let Some(Value::Object(manifest)) = top.remove("manifest") else {
        return Err(bad_field(
            "bad_request",
            "manifest must be a JSON object",
            "manifest",
        ));
    };
    let etag = match top.remove("etag") {
        Some(Value::Null) => None,
        Some(Value::String(s)) if valid_etag(&s) => Some(s),
        _ => {
            return Err(bad_field(
                "bad_request",
                "etag must be null or 64 lowercase hex digits",
                "etag",
            ))
        }
    };
    if manifest.get("name").and_then(Value::as_str) != Some(name) {
        return Err(bad_field(
            "name_mismatch",
            "manifest.name must equal the name in the URL",
            "name",
        ));
    }
    Ok(PutBody { manifest, etag })
}

/// The one `etag` pair of a DELETE's query: 64 lowercase hex, exactly once; other keys dropped.
fn delete_etag(raw: Option<&str>) -> Result<String, ApiError> {
    let vals: Vec<String> = url::form_urlencoded::parse(raw.unwrap_or("").as_bytes())
        .filter(|(k, _)| k == "etag")
        .map(|(_, v)| v.into_owned())
        .collect();
    match vals.as_slice() {
        [v] if valid_etag(v) => Ok(v.clone()),
        _ => Err(bad_field(
            "bad_request",
            "etag must be given once, as 64 lowercase hex digits",
            "etag",
        )),
    }
}

/// Only string elements, at most 20, each clipped to 500 characters.
fn sanitize_warnings(v: Option<&Value>) -> Vec<String> {
    v.and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .take(20)
                .map(|s| s.chars().take(500).collect())
                .collect()
        })
        .unwrap_or_default()
}

fn conflict(code: &str, message: &str) -> Response {
    ApiError::new(StatusCode::CONFLICT, code, message).into_response()
}

fn too_large() -> Response {
    StatusCode::PAYLOAD_TOO_LARGE.into_response()
}

// The guard (spec 4.3): session, name, body, compare GET, decide, and only then the write. The
// compare and the write are two requests, so there is a residual race: another writer may land
// between our GET and our PUT/DELETE, and core's registry has no conditional write to close it.
// The follow-up GET that yields the returned etag likewise reports what core held right after
// the write, which may include another writer's change.
async fn put_tool(
    State(st): State<AppState>,
    s: AuthedSession,
    ToolName(name): ToolName,
    body: Body,
) -> Response {
    if !valid_name(&name) {
        return not_found().into_response();
    }
    let Ok(bytes) = axum::body::to_bytes(body, TOOLS_BODY_LIMIT).await else {
        return too_large();
    };
    let parsed = match parse_put_body(&bytes, &name) {
        Ok(p) => p,
        Err(e) => return e.into_response(),
    };
    let current = match load(&st, &s, &name).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    match decide(
        current.as_ref().map(|l| l.bytes.as_ref()),
        parsed.etag.as_deref(),
    ) {
        Decision::Create | Decision::Edit => {}
        Decision::Exists => {
            return conflict("exists", &format!("a tool named {name} already exists"))
        }
        Decision::Gone => return conflict("gone", "that tool no longer exists"),
        Decision::Conflict => {
            return conflict("edit_conflict", "the tool was changed by someone else")
        }
    }
    let r = st
        .upstream
        .put_json(
            &s.session.token,
            &format!("/admin/registry/tools/{name}"),
            &Value::Object(parsed.manifest),
        )
        .await;
    // From here the request may have reached core: a failure is "unknown outcome", never "nothing was saved".
    let (status, ubytes) = match r {
        Ok(x) => x,
        Err(_) => return ApiError::upstream_outcome_unknown().into_response(),
    };
    if status == StatusCode::UNAUTHORIZED {
        st.sessions.remove(&s.id);
        return ApiError::session_expired().into_response();
    }
    if status.is_server_error() {
        return ApiError::upstream_outcome_unknown().into_response();
    }
    if status.is_client_error() {
        return ApiError::from_upstream(status, &ubytes).into_response();
    }
    // Only 200/201 mean the write was applied; any other 1xx/2xx/3xx answer leaves the outcome unknown.
    let Some(Value::Object(mut obj)) = (status == StatusCode::OK || status == StatusCode::CREATED)
        .then(|| serde_json::from_slice::<Value>(&ubytes).ok())
        .flatten()
    else {
        return ApiError::upstream_outcome_unknown().into_response();
    };
    let warnings = sanitize_warnings(obj.remove("warnings").as_ref());
    let etag = match load(&st, &s, &name).await {
        Ok(Some(l)) => Some(etag_of(&l.bytes)),
        _ => None,
    };
    (
        status,
        Json(json!({"manifest": obj, "etag": etag, "warnings": warnings})),
    )
        .into_response()
}

async fn delete_tool(
    State(st): State<AppState>,
    s: AuthedSession,
    ToolName(name): ToolName,
    RawQuery(q): RawQuery,
) -> Response {
    if !valid_name(&name) {
        return not_found().into_response();
    }
    let etag = match delete_etag(q.as_deref()) {
        Ok(e) => e,
        Err(e) => return e.into_response(),
    };
    let current = match load(&st, &s, &name).await {
        Ok(c) => c,
        Err(r) => return r,
    };
    match decide(current.as_ref().map(|l| l.bytes.as_ref()), Some(&etag)) {
        Decision::Edit => {}
        Decision::Conflict => {
            return conflict("edit_conflict", "the tool was changed by someone else")
        }
        _ => return conflict("gone", "that tool no longer exists"),
    }
    match st
        .upstream
        .delete(&s.session.token, &format!("/admin/registry/tools/{name}"))
        .await
    {
        Err(_) => ApiError::upstream_outcome_unknown().into_response(),
        Ok((StatusCode::NO_CONTENT, _)) => StatusCode::NO_CONTENT.into_response(),
        Ok((StatusCode::UNAUTHORIZED, _)) => {
            st.sessions.remove(&s.id);
            ApiError::session_expired().into_response()
        }
        Ok((status, _)) if status.is_server_error() => {
            ApiError::upstream_outcome_unknown().into_response()
        }
        Ok((status, b)) if status.is_client_error() => {
            ApiError::from_upstream(status, &b).into_response()
        }
        // Any other answer (200, 202, 3xx...) is not the expected 204: the delete may or may not have happened.
        Ok(_) => ApiError::upstream_outcome_unknown().into_response(),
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

    const E1: &str = "a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1a1";

    #[test]
    fn decide_table() {
        let cur = b"{\"a\":1}".as_slice();
        let good = etag_of(cur);
        assert_eq!(decide(None, None), Decision::Create);
        assert_eq!(decide(Some(cur), None), Decision::Exists);
        assert_eq!(decide(None, Some(&good)), Decision::Gone);
        assert_eq!(decide(Some(cur), Some(&good)), Decision::Edit);
        assert_eq!(decide(Some(cur), Some(E1)), Decision::Conflict);
        assert_ne!(etag_of(b"{\"a\":1}"), etag_of(b"{\"a\": 1}"));
        assert_eq!(decide(Some(b"{\"a\": 1}"), Some(&good)), Decision::Conflict);
    }

    fn pb(v: Value) -> Result<PutBody, (String, Option<String>)> {
        parse_put_body(v.to_string().as_bytes(), "x").map_err(|e| (e.code, e.field))
    }

    fn err(code: &str, field: Option<&str>) -> Result<PutBody, (String, Option<String>)> {
        Err((code.into(), field.map(Into::into)))
    }

    #[test]
    fn parse_put_body_table() {
        let m = json!({"name": "x"});
        assert!(parse_put_body(b"nope", "x").is_err());
        assert_eq!(
            parse_put_body(b"[]", "x")
                .map_err(|e| (e.code, e.field))
                .err(),
            Some(("bad_request".into(), None))
        );
        assert_eq!(
            parse_put_body(b"nope", "x")
                .map_err(|e| (e.code, e.field))
                .err(),
            Some(("bad_request".into(), None))
        );
        for b in [
            json!({}),
            json!({"manifest": "s", "etag": null}),
            json!({"manifest": [1], "etag": null}),
        ] {
            assert_eq!(pb(b).err(), err("bad_request", Some("manifest")).err());
        }
        for b in [
            json!({"manifest": m}),
            json!({"manifest": m, "etag": 5}),
            json!({"manifest": m, "etag": E1.to_uppercase()}),
            json!({"manifest": m, "etag": &E1[..63]}),
        ] {
            assert_eq!(pb(b).err(), err("bad_request", Some("etag")).err());
        }
        assert!(pb(json!({"manifest": m, "etag": null}))
            .unwrap()
            .etag
            .is_none());
        let ok = pb(json!({"manifest": m, "etag": E1, "extra": 1})).unwrap();
        assert_eq!(ok.etag.as_deref(), Some(E1));
        assert_eq!(ok.manifest["name"], "x");
        for mm in [json!({}), json!({"name": 5}), json!({"name": "y"})] {
            assert_eq!(
                pb(json!({"manifest": mm, "etag": null})).err(),
                err("name_mismatch", Some("name")).err()
            );
        }
        // Shape errors come before the name check.
        assert_eq!(
            pb(json!({"manifest": {"name": "y"}, "etag": 5})).err(),
            err("bad_request", Some("etag")).err()
        );
    }

    #[test]
    fn delete_etag_table() {
        assert_eq!(delete_etag(Some(&format!("etag={E1}"))).unwrap(), E1);
        assert_eq!(
            delete_etag(Some(&format!("x=1&etag={E1}&y=2"))).unwrap(),
            E1
        );
        let up = E1.to_uppercase();
        for q in [
            None,
            Some(""),
            Some("etag="),
            Some("x=1"),
            Some(&format!("etag={E1}&etag={E1}")[..]),
            Some(&format!("etag={}", &E1[..63])[..]),
            Some(&format!("etag={E1}0")[..]),
            Some(&format!("etag={up}")[..]),
        ] {
            assert_eq!(
                code(delete_etag(q)),
                ("bad_request".into(), Some("etag".into())),
                "{q:?}"
            );
        }
    }

    #[test]
    fn sanitize_warnings_table() {
        assert!(sanitize_warnings(None).is_empty());
        assert!(sanitize_warnings(Some(&json!("x"))).is_empty());
        assert!(sanitize_warnings(Some(&json!({"a": "b"}))).is_empty());
        assert_eq!(
            sanitize_warnings(Some(&json!(["a", 1, null, "b", ["c"]]))),
            ["a", "b"]
        );
        let many: Vec<String> = (0..25).map(|i| i.to_string()).collect();
        let out = sanitize_warnings(Some(&json!(many)));
        assert_eq!(out.len(), 20);
        assert_eq!(out[0], "0");
        assert_eq!(out[19], "19");
        let big = "é".repeat(2000);
        let out = sanitize_warnings(Some(&json!([big])));
        assert_eq!(out[0].chars().count(), 500);
    }

    #[tokio::test]
    async fn load_refuses_an_invalid_name_without_an_upstream_call() {
        // A state pointing at a dead address: a request would be a 502, not Ok(None).
        let cfg = crate::config::Config::from_vars(|k| match k {
            "KCA_PUBLIC_ORIGIN" => Some("http://127.0.0.1:1".into()),
            "KCA_COORDINATOR_ADMIN_URL" => Some("http://127.0.0.1:1".into()),
            _ => None,
        })
        .unwrap();
        let st = AppState::new(std::sync::Arc::new(cfg)).unwrap();
        let (id, _) = st.sessions.create(
            uuid::Uuid::new_v4(),
            "u",
            crate::secret::SecretString::new("t"),
        );
        let session = st.sessions.get(&id).unwrap();
        let s = AuthedSession { id, session };
        for n in ["Bad", "", "../x", "a%2fb", "a/b"] {
            assert!(matches!(load(&st, &s, n).await, Ok(None)), "{n:?}");
        }
    }
}

//! The notice grants admin API: `GET /v1/notice-grants`, `DELETE /v1/notice-grants/:capability`,
//! `DELETE /v1/notice-grants`, and the control handlers that seed and inspect them.
//!
//! # Contract notes
//!
//! - **Authentication.** A live session bearer, or an API key minted with `notice_grants_mint_key` (a `kcak_` token),
//!   else `401`. A key without the `approvals` flag is `403 approvals_key_required`. Every answer is for the caller's
//!   own grants only.
//! - **List.** Strict query `limit cursor` (`400 unknown_parameter`, `400 duplicate_parameter`, each with `field`).
//!   Active rows only (`expires_at` in the future), in capability order, as `{items, next_cursor}`; an item has exactly
//!   `capability channel_instance conversation_ref created_at expires_at`, timestamps RFC 3339 UTC with milliseconds.
//! - **Deletes.** `204` with no body whether or not a row existed (an expired row is removed too). A capability name is
//!   lower-cased first; one that is not a capability name, `all` included, is `400 invalid_capability` with `field`
//!   and touches nothing. Any query is `400 unknown_parameter`.
//! - **Stats** count requests that passed authentication and the key flag, per route.
//! - **Hostile text** (`channel_instance`, `conversation_ref`) is stored and served verbatim.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::{DateTime, SecondsFormat, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::admin::{bearer, unauthorized};
use crate::json::{bad, err, limit_param, param, strict_query};
use crate::state::{Inner, Shared};

type S = State<Arc<Shared>>;

/// One stored grant.
#[derive(Clone)]
struct Row {
    capability: String,
    channel_instance: String,
    conversation_ref: String,
    created_at: DateTime<Utc>,
    expires_at: DateTime<Utc>,
}

/// The state of the notice grant routes.
#[derive(Default)]
pub struct NoticeGrantsState {
    /// Rows by user id.
    rows: HashMap<Uuid, Vec<Row>>,
    /// API keys: token to `(user id, approvals flag)`.
    keys: HashMap<String, (Uuid, bool)>,
    list: usize,
    delete_one: usize,
    delete_all: usize,
    last_deleted: Option<String>,
    /// The raw query and the announced body length of the last request that passed authentication.
    last_query: String,
    last_body_len: u64,
    /// `(remaining, status)` of the delete failures to deliver.
    fault: (usize, u16),
    /// `(remaining, status)` of the list failures to deliver.
    list_fault: (usize, u16),
}

fn rfc3339(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Core's `agent_names::valid_capability_name`: lowercase letters and digits in non-empty parts joined by single `_`, at
/// most 61 bytes.
fn valid_capability_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 61
        && name.split('_').all(|part| {
            !part.is_empty()
                && part
                    .bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        })
}

fn injected(status: u16) -> Response {
    err(
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        "injected",
        "an injected failure",
        json!({}),
    )
}

fn key_required() -> Response {
    err(
        StatusCode::FORBIDDEN,
        "approvals_key_required",
        "this API key cannot use the notice grants API; create one with \"approvals\": true",
        json!({}),
    )
}

/// The caller: a live session, or an API key with the flag. The rejection is the response to send.
#[allow(clippy::result_large_err)]
fn caller(g: &Inner, headers: &HeaderMap) -> Result<Uuid, Response> {
    let token = bearer(headers).ok_or_else(unauthorized)?;
    if let Some(u) = g.user_for_token(&token) {
        return Ok(u.id);
    }
    match g.notice_grants.keys.get(&token) {
        Some((id, true)) => Ok(*id),
        Some((_, false)) => Err(key_required()),
        None => Err(unauthorized()),
    }
}

/// Counts nothing; keeps what the last authenticated request carried.
fn note_request(g: &mut Inner, headers: &HeaderMap, uri: &Uri) {
    g.notice_grants.last_query = uri.query().unwrap_or("").to_string();
    g.notice_grants.last_body_len = headers
        .get("content-length")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
}

fn item(r: &Row) -> Value {
    json!({
        "capability": r.capability,
        "channel_instance": r.channel_instance,
        "conversation_ref": r.conversation_ref,
        "created_at": rfc3339(r.created_at),
        "expires_at": rfc3339(r.expires_at),
    })
}

fn encode_cursor(capability: &str) -> String {
    URL_SAFE_NO_PAD.encode(json!([capability]).to_string())
}

fn decode_cursor(c: &str) -> Option<String> {
    let bytes = URL_SAFE_NO_PAD.decode(c).ok()?;
    let parts: Vec<String> = serde_json::from_slice(&bytes).ok()?;
    let [cap] = <[String; 1]>::try_from(parts).ok()?;
    Some(cap)
}

pub async fn list(State(s): S, headers: HeaderMap, uri: Uri) -> Response {
    let mut g = s.lock();
    list_now(&mut g, &headers, &uri)
}

fn list_now(g: &mut Inner, headers: &HeaderMap, uri: &Uri) -> Response {
    let user = match caller(g, headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    g.notice_grants.list += 1;
    note_request(g, headers, uri);
    let f = &mut g.notice_grants.list_fault;
    if f.0 > 0 {
        f.0 -= 1;
        return injected(f.1);
    }
    let q = match strict_query(uri.query(), &["limit", "cursor"]) {
        Ok(q) => q,
        Err(r) => return r,
    };
    let limit = match limit_param(&q, 100, 500) {
        Ok(n) => n,
        Err(r) => return r,
    };
    let after = match param(&q, "cursor").map(decode_cursor) {
        None => None,
        Some(Some(c)) => Some(c),
        Some(None) => return bad("invalid_cursor", "the cursor is not valid", "cursor"),
    };
    let now = Utc::now();
    let mut rows: Vec<&Row> = g
        .notice_grants
        .rows
        .get(&user)
        .map(|v| v.iter().filter(|r| r.expires_at > now).collect())
        .unwrap_or_default();
    rows.sort_by(|a, b| a.capability.cmp(&b.capability));
    let rows: Vec<&Row> = rows
        .into_iter()
        .filter(|r| after.as_deref().is_none_or(|c| r.capability.as_str() > c))
        .take(limit + 1)
        .collect();
    let more = rows.len() > limit;
    let page = &rows[..rows.len().min(limit)];
    let next = more
        .then(|| page.last())
        .flatten()
        .map(|r| encode_cursor(&r.capability));
    let items: Vec<Value> = page.iter().map(|r| item(r)).collect();
    Json(json!({"items": items, "next_cursor": next})).into_response()
}

fn no_content() -> Response {
    StatusCode::NO_CONTENT.into_response()
}

/// The checks every delete shares after the capability: no query, then the queued failure.
#[allow(clippy::result_large_err)]
fn delete_prologue(g: &mut Inner, uri: &Uri) -> Result<(), Response> {
    strict_query(uri.query(), &[])?;
    let f = &mut g.notice_grants.fault;
    if f.0 > 0 {
        f.0 -= 1;
        return Err(injected(f.1));
    }
    Ok(())
}

pub async fn delete_one(
    State(s): S,
    headers: HeaderMap,
    Path(raw): Path<String>,
    uri: Uri,
) -> Response {
    let mut g = s.lock();
    let user = match caller(&g, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    g.notice_grants.delete_one += 1;
    note_request(&mut g, &headers, &uri);
    let capability = raw.to_ascii_lowercase();
    if capability == "all" || !valid_capability_name(&capability) {
        return bad(
            "invalid_capability",
            "`capability` is not a capability name",
            "capability",
        );
    }
    if let Err(r) = delete_prologue(&mut g, &uri) {
        return r;
    }
    if let Some(v) = g.notice_grants.rows.get_mut(&user) {
        v.retain(|r| r.capability != capability);
    }
    g.notice_grants.last_deleted = Some(capability);
    no_content()
}

pub async fn delete_all(State(s): S, headers: HeaderMap, uri: Uri) -> Response {
    let mut g = s.lock();
    let user = match caller(&g, &headers) {
        Ok(u) => u,
        Err(r) => return r,
    };
    g.notice_grants.delete_all += 1;
    note_request(&mut g, &headers, &uri);
    if let Err(r) = delete_prologue(&mut g, &uri) {
        return r;
    }
    g.notice_grants.rows.remove(&user);
    no_content()
}

// ---- controls ----

fn control_fail(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({"error": msg}))).into_response()
}

#[derive(Deserialize)]
pub struct MintKey {
    user: String,
    approvals: bool,
}

pub async fn mint_key(State(s): S, Json(b): Json<MintKey>) -> Response {
    let mut g = s.lock();
    let Some(id) = g.users.iter().find(|u| u.username == b.user).map(|u| u.id) else {
        return control_fail(StatusCode::NOT_FOUND, "unknown user");
    };
    let token = format!(
        "kcak_{}{}",
        Uuid::new_v4().simple(),
        Uuid::new_v4().simple()
    );
    g.notice_grants
        .keys
        .insert(token.clone(), (id, b.approvals));
    Json(json!({"token": token})).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedGrant {
    capability: String,
    channel_instance: String,
    conversation_ref: String,
    created_at: Option<String>,
    expires_at: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Seed {
    user: String,
    grants: Vec<SeedGrant>,
}

fn time(label: &str, v: &str) -> Result<DateTime<Utc>, String> {
    DateTime::parse_from_rfc3339(v)
        .map(|d| d.with_timezone(&Utc))
        .map_err(|_| format!("`{label}` is not an RFC 3339 time"))
}

fn seed_row(g: SeedGrant) -> Result<Row, String> {
    if g.capability == "all" || !valid_capability_name(&g.capability) {
        return Err("`capability` is not a capability name".into());
    }
    Ok(Row {
        created_at: match &g.created_at {
            Some(c) => time("created_at", c)?,
            None => Utc::now(),
        },
        expires_at: time("expires_at", &g.expires_at)?,
        capability: g.capability,
        channel_instance: g.channel_instance,
        conversation_ref: g.conversation_ref,
    })
}

pub async fn seed(State(s): S, Json(b): Json<Seed>) -> Response {
    let mut g = s.lock();
    let Some(id) = g.users.iter().find(|u| u.username == b.user).map(|u| u.id) else {
        return control_fail(StatusCode::NOT_FOUND, "unknown user");
    };
    let mut rows = Vec::with_capacity(b.grants.len());
    for grant in b.grants {
        match seed_row(grant) {
            Ok(r) => rows.push(r),
            Err(m) => return control_fail(StatusCode::BAD_REQUEST, &m),
        }
    }
    let stored = g.notice_grants.rows.entry(id).or_default();
    for r in rows {
        stored.retain(|x| x.capability != r.capability);
        stored.push(r);
    }
    Json(json!({})).into_response()
}

pub async fn stats(State(s): S) -> Response {
    let g = s.lock();
    let n = &g.notice_grants;
    Json(json!({
        "list": n.list,
        "delete_one": n.delete_one,
        "delete_all": n.delete_all,
        "last_deleted": n.last_deleted,
        "last_query": n.last_query,
        "last_body_len": n.last_body_len,
    }))
    .into_response()
}

#[derive(Deserialize)]
pub struct Fail {
    n: usize,
    status: u16,
    /// `"delete"` (the default, both deletes) or `"list"`.
    route: Option<String>,
}

pub async fn set_fail(State(s): S, Json(b): Json<Fail>) -> Response {
    if !(400..=599).contains(&b.status) {
        return control_fail(StatusCode::BAD_REQUEST, "status must be 400..=599");
    }
    let mut g = s.lock();
    match b.route.as_deref() {
        None | Some("delete") => g.notice_grants.fault = (b.n, b.status),
        Some("list") => g.notice_grants.list_fault = (b.n, b.status),
        Some(_) => return control_fail(StatusCode::BAD_REQUEST, "route must be delete or list"),
    }
    Json(json!({})).into_response()
}

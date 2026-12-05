//! Delegated access, as kubeclaw-core serves it (docs/specs/2026-12-05-v2-delegated-access.md): `/v1/delegated/users`,
//! `/v1/delegated/approvals` (list, one, events, decision) and `/v1/access-grants`, plus the control endpoints that make
//! grants. Only the approvals scopes have routes here; the other scopes are granted and listed but nothing serves them.
//!
//! The rules are core's: a grant is active until it is revoked or expires (or its delegate is an integration user);
//! `approvals_decide` implies `approvals_read`; an approval shows `arguments` and `arguments_sha256` only when `can_decide`
//! (pending, `approvals_decide` on its owner, and the delegate holds `invoke` on every resource the call needed: modelled here as
//! the tool, see `delegated_set_tool_grant`); an owner the delegate has no grant on is a plain 404, like a missing id. Input is
//! strict: an unknown query parameter is `400 unknown_parameter`, a decision body field `400 unknown_field`; lists page by keyset
//! (`limit` 1..500, default 100, `cursor`); timestamps are `YYYY-MM-DDTHH:MM:SS.mmmZ`.

#![allow(clippy::result_large_err)]

use std::collections::HashSet;
use std::convert::Infallible;
use std::sync::Arc;

use axum::extract::{Path, RawQuery, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::{DateTime, SecondsFormat, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::broadcast::error::RecvError;
use uuid::Uuid;

use crate::admin::{approver, bearer, decode_cursor, STATES};
use crate::json::{bad, err};
use crate::state::{Approval, Ev, Inner, Shared};

type S = State<Arc<Shared>>;

const SCOPES: [&str; 6] = [
    "approvals_read",
    "approvals_decide",
    "activity",
    "runs_read",
    "usage_read",
    "audit_read",
];

pub struct Grant {
    pub id: Uuid,
    pub delegate: Uuid,
    pub target: Uuid,
    pub scopes: Vec<String>,
    pub reason: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: Option<DateTime<Utc>>,
    pub revoked_at: Option<DateTime<Utc>>,
    pub delegate_integration: bool,
    pub target_integration: bool,
}

impl Grant {
    fn active(&self) -> bool {
        self.revoked_at.is_none()
            && self.expires_at.is_none_or(|e| e > Utc::now())
            && !self.delegate_integration
    }

    fn has(&self, scope: &str) -> bool {
        self.scopes.iter().any(|s| s == scope)
            || (scope == "approvals_read" && self.scopes.iter().any(|s| s == "approvals_decide"))
    }
}

#[derive(Default)]
pub struct DelegatedState {
    pub grants: Vec<Grant>,
    pub disabled: bool,
    /// `(delegate, tool)` pairs the delegate may NOT invoke.
    pub no_tool_grant: HashSet<(Uuid, String)>,
    pub decisions: Vec<Value>,
}

/// An instant in the one format of these routes: RFC 3339 UTC, millisecond precision, `Z`.
fn ms(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Rewrites the instants of an approval object into the format of these routes.
fn stamp(v: &mut Value) {
    for k in ["created_at", "expires_at", "decided_at"] {
        let t = v[k]
            .as_str()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
            .map(|t| ms(t.with_timezone(&Utc)));
        if let Some(t) = t {
            v[k] = json!(t);
        }
    }
}

/// The query of a strict route: every parameter must be one of `allowed`, none may repeat (`400 unknown_parameter`,
/// `400 duplicate_parameter`, each with `field`); the values come back by name.
fn strict_query(raw: Option<&str>, allowed: &[&str]) -> Result<Vec<(String, String)>, Response> {
    let mut seen: Vec<(String, String)> = Vec::new();
    for (k, v) in url::form_urlencoded::parse(raw.unwrap_or("").as_bytes()) {
        if !allowed.contains(&k.as_ref()) {
            return Err(err(
                StatusCode::BAD_REQUEST,
                "unknown_parameter",
                "that is not a parameter of this route",
                json!({"field": k.chars().take(64).collect::<String>()}),
            ));
        }
        if seen.iter().any(|(n, _)| *n == k) {
            return Err(err(
                StatusCode::BAD_REQUEST,
                "duplicate_parameter",
                "a parameter was given more than once",
                json!({"field": k.as_ref()}),
            ));
        }
        seen.push((k.into_owned(), v.into_owned()));
    }
    Ok(seen)
}

fn param<'a>(q: &'a [(String, String)], name: &str) -> Option<&'a str> {
    q.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

/// `limit` (1..=500, default 100) of a strict query.
fn limit_of(q: &[(String, String)]) -> Result<usize, Response> {
    match param(q, "limit") {
        None => Ok(100),
        Some(v) => match v.parse::<usize>() {
            Ok(n) if (1..=500).contains(&n) => Ok(n),
            _ => Err(bad(
                "invalid_limit",
                "limit must be between 1 and 500",
                "limit",
            )),
        },
    }
}

/// A cursor over `[a, b]` strings, as the fake issues them.
fn encode_pair(a: &str, b: &str) -> String {
    URL_SAFE_NO_PAD.encode(json!([a, b]).to_string())
}

fn decode_pair(c: &str) -> Option<(String, String)> {
    let bytes = URL_SAFE_NO_PAD.decode(c).ok()?;
    let parts: Vec<String> = serde_json::from_slice(&bytes).ok()?;
    let [a, b] = <[String; 2]>::try_from(parts).ok()?;
    Some((a, b))
}

fn cursor_of(q: &[(String, String)]) -> Result<Option<(String, String)>, Response> {
    match param(q, "cursor") {
        None => Ok(None),
        Some(c) => decode_pair(c)
            .map(Some)
            .ok_or_else(|| bad("invalid_cursor", "the cursor is not valid", "cursor")),
    }
}

fn name_of(g: &Inner, id: Uuid) -> String {
    g.users
        .iter()
        .find(|u| u.id == id)
        .map(|u| u.username.clone())
        .unwrap_or_default()
}

fn label(g: &Inner, grant: &Grant) -> Value {
    json!({"id": grant.target, "username": name_of(g, grant.target), "integration": grant.target_integration})
}

/// The active grant of `delegate` on `owner` that covers `scope`.
fn grant_on<'a>(g: &'a Inner, delegate: Uuid, owner: Uuid, scope: &str) -> Option<&'a Grant> {
    g.delegated
        .grants
        .iter()
        .find(|x| x.delegate == delegate && x.target == owner && x.active() && x.has(scope))
}

fn visible<'a>(
    g: &'a Inner,
    delegate: Uuid,
    scope: &'a str,
) -> impl Iterator<Item = &'a Grant> + 'a {
    g.delegated
        .grants
        .iter()
        .filter(move |x| x.delegate == delegate && x.active() && x.has(scope))
}

fn tool_ok(g: &Inner, delegate: Uuid, tool: &str) -> bool {
    !g.delegated
        .no_tool_grant
        .contains(&(delegate, tool.to_string()))
}

/// The object a delegate is served for `a`.
fn project(g: &Inner, delegate: Uuid, a: &Approval, grant: &Grant) -> Value {
    let mut v = a.view(false);
    if let Some(o) = v.as_object_mut() {
        o.remove("arguments_sha256");
    }
    let mine = a
        .decided_by
        .as_ref()
        .filter(|d| d["id"] == json!(delegate))
        .cloned();
    v["decided_by"] = mine.unwrap_or(Value::Null);
    stamp(&mut v);
    v["user"] = label(g, grant);
    v["can_decide"] = json!(false);
    if a.state == "pending" && grant.has("approvals_decide") && tool_ok(g, delegate, &a.tool) {
        v["can_decide"] = json!(true);
        v["arguments"] = a.arguments.clone();
        v["arguments_sha256"] = json!(a.digest);
    }
    v
}

/// The body text of `project`: when the arguments are shown and the approval has a verbatim text, that text is spliced in.
fn project_text(g: &Inner, delegate: Uuid, a: &Approval, grant: &Grant) -> String {
    let v = project(g, delegate, a, grant);
    match (&a.arguments_raw, v["can_decide"] == json!(true)) {
        (Some(raw), true) => {
            let mut v = v;
            v.as_object_mut().map(|o| o.remove("arguments"));
            let mut t = v.to_string();
            t.pop();
            format!("{t},\"arguments\":{raw}}}")
        }
        _ => v.to_string(),
    }
}

fn disabled(g: &Inner) -> bool {
    g.delegated.disabled
}

fn bare_404() -> Response {
    StatusCode::NOT_FOUND.into_response()
}

fn not_found(field: Option<&str>) -> Response {
    err(
        StatusCode::NOT_FOUND,
        "not_found",
        "no such approval",
        field.map_or(json!({}), |f| json!({"field": f})),
    )
}

pub async fn users(State(s): S, headers: HeaderMap, RawQuery(raw): RawQuery) -> Response {
    let g = s.lock();
    if disabled(&g) {
        return bare_404();
    }
    let me = match approver(&g, &headers) {
        Ok(me) => me,
        Err(r) => return r,
    };
    let q = match strict_query(raw.as_deref(), &["limit", "cursor"]) {
        Ok(q) => q,
        Err(r) => return r,
    };
    let limit = match limit_of(&q) {
        Ok(n) => n,
        Err(r) => return r,
    };
    let after = match cursor_of(&q) {
        Ok(a) => a,
        Err(r) => return r,
    };
    // One item per active grant, ordered by (username, grant id): the keyset.
    let mut items: Vec<((String, String), Value)> = g
        .delegated
        .grants
        .iter()
        .filter(|x| x.delegate == me && x.active())
        .map(|x| {
            (
                (name_of(&g, x.target), x.id.to_string()),
                json!({"user": label(&g, x), "grant_id": x.id, "scopes": x.scopes, "expires_at": x.expires_at.map(ms)}),
            )
        })
        .filter(|(k, _)| after.as_ref().is_none_or(|a| k > a))
        .collect();
    items.sort_by(|a, b| a.0.cmp(&b.0));
    let more = items.len() > limit;
    items.truncate(limit);
    let next = more
        .then(|| items.last())
        .flatten()
        .map(|(k, _)| encode_pair(&k.0, &k.1));
    let items: Vec<Value> = items.into_iter().map(|(_, v)| v).collect();
    Json(json!({"items": items, "next_cursor": next})).into_response()
}

/// `GET /v1/access-grants`: every grant, active and past, in which the caller is the target, newest first.
pub async fn grants(State(s): S, headers: HeaderMap, RawQuery(raw): RawQuery) -> Response {
    let g = s.lock();
    if disabled(&g) {
        return bare_404();
    }
    let me = match approver(&g, &headers) {
        Ok(me) => me,
        Err(r) => return r,
    };
    let q = match strict_query(raw.as_deref(), &["limit", "cursor"]) {
        Ok(q) => q,
        Err(r) => return r,
    };
    let limit = match limit_of(&q) {
        Ok(n) => n,
        Err(r) => return r,
    };
    let after = match cursor_of(&q) {
        Ok(a) => a,
        Err(r) => return r,
    };
    let key = |x: &Grant| {
        (
            x.created_at.timestamp_micros().to_string(),
            x.id.to_string(),
        )
    };
    let mut rows: Vec<&Grant> = g
        .delegated
        .grants
        .iter()
        .filter(|x| x.target == me)
        .filter(|x| {
            after.as_ref().is_none_or(|(t, id)| {
                let t = t.parse::<i64>().unwrap_or(i64::MAX);
                (x.created_at.timestamp_micros(), x.id.to_string()) < (t, id.clone())
            })
        })
        .collect();
    rows.sort_by_key(|x| std::cmp::Reverse((x.created_at.timestamp_micros(), x.id.to_string())));
    let more = rows.len() > limit;
    rows.truncate(limit);
    let next = more
        .then(|| rows.last())
        .flatten()
        .map(|x| encode_pair(&key(x).0, &key(x).1));
    let items: Vec<Value> = rows
        .iter()
        .map(|x| {
            json!({
                "id": x.id,
                "delegate": {"id": x.delegate, "username": name_of(&g, x.delegate), "integration": x.delegate_integration},
                "scopes": x.scopes,
                "reason": x.reason,
                "created_at": ms(x.created_at),
                "expires_at": x.expires_at.map(ms),
                "revoked_at": x.revoked_at.map(ms),
                "active": x.active(),
            })
        })
        .collect();
    Json(json!({"items": items, "next_cursor": next})).into_response()
}

pub async fn list(State(s): S, headers: HeaderMap, RawQuery(raw): RawQuery) -> Response {
    let g = s.lock();
    if disabled(&g) {
        return bare_404();
    }
    let me = match approver(&g, &headers) {
        Ok(me) => me,
        Err(r) => return r,
    };
    let q = match strict_query(raw.as_deref(), &["user", "status", "limit", "cursor"]) {
        Ok(q) => q,
        Err(r) => return r,
    };
    let status = param(&q, "status");
    if let Some(st) = status {
        if !STATES.contains(&st) {
            return bad(
                "invalid_status",
                "status must be one of pending, approved, denied, expired, cancelled",
                "status",
            );
        }
    }
    let limit = match limit_of(&q) {
        Ok(n) => n,
        Err(r) => return r,
    };
    let after = match param(&q, "cursor").map(decode_cursor) {
        None => None,
        Some(Some(k)) => Some(k),
        Some(None) => return bad("invalid_cursor", "the cursor is not valid", "cursor"),
    };
    let grants: Vec<&Grant> = visible(&g, me, "approvals_read").collect();
    let only = match param(&q, "user") {
        None => None,
        Some(name) => match grants.iter().find(|x| name_of(&g, x.target) == name) {
            Some(x) => Some(x.target),
            None => return not_found(Some("user")),
        },
    };
    let mut rows: Vec<(&Approval, &Grant)> = g
        .approvals
        .iter()
        .filter(|a| only.is_none_or(|o| a.owner == o))
        .filter(|a| status.is_none_or(|st| a.state == st))
        .filter(|a| after.is_none_or(|k| a.key() < k))
        .filter_map(|a| grants.iter().find(|x| x.target == a.owner).map(|x| (a, *x)))
        .collect();
    rows.sort_by_key(|(a, _)| std::cmp::Reverse(a.key()));
    let more = rows.len() > limit;
    rows.truncate(limit);
    let next = more.then(|| rows.last()).flatten().map(|(a, _)| {
        URL_SAFE_NO_PAD.encode(json!([a.key().0.to_string(), a.id.to_string()]).to_string())
    });
    let items: Vec<Value> = rows.iter().map(|(a, x)| project(&g, me, a, x)).collect();
    Json(json!({"items": items, "next_cursor": next})).into_response()
}

pub async fn get_one(
    State(s): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
) -> Response {
    let g = s.lock();
    if disabled(&g) {
        return bare_404();
    }
    let me = match approver(&g, &headers) {
        Ok(me) => me,
        Err(r) => return r,
    };
    if let Err(r) = strict_query(raw.as_deref(), &[]) {
        return r;
    }
    let found = id
        .parse::<Uuid>()
        .ok()
        .and_then(|id| g.approvals.iter().find(|a| a.id == id))
        .and_then(|a| grant_on(&g, me, a.owner, "approvals_read").map(|x| (a, x)));
    match found {
        Some((a, x)) => (
            [(header::CONTENT_TYPE, "application/json")],
            project_text(&g, me, a, x),
        )
            .into_response(),
        None => not_found(None),
    }
}

struct DecisionBody {
    decision: String,
    arguments_sha256: String,
}

/// The decision body, strict as core's: `invalid_content_type`, `invalid_json`, `invalid_body` (not an object or a wrong type),
/// `unknown_field` and `missing_field` (each with `field`).
fn decision_body(headers: &HeaderMap, body: &[u8]) -> Result<DecisionBody, Response> {
    let json_type = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            let v = v.trim().to_ascii_lowercase();
            v == "application/json" || v.starts_with("application/json;")
        });
    if !json_type {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "invalid_content_type",
            "the request needs a `Content-Type: application/json` header",
            json!({}),
        ));
    }
    let Ok(v) = serde_json::from_slice::<Value>(body) else {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "invalid_json",
            "the request body is not valid JSON",
            json!({}),
        ));
    };
    let Some(o) = v.as_object() else {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "invalid_body",
            "the request body does not match the expected shape",
            json!({}),
        ));
    };
    if let Some(k) = o
        .keys()
        .find(|k| !["decision", "arguments_sha256"].contains(&k.as_str()))
    {
        return Err(err(
            StatusCode::BAD_REQUEST,
            "unknown_field",
            "that is not a field of this request",
            json!({"field": k.chars().take(64).collect::<String>()}),
        ));
    }
    let take = |name: &str| -> Result<String, Response> {
        match o.get(name) {
            None => Err(bad("missing_field", "a required field is missing", name)),
            Some(Value::String(t)) => Ok(t.clone()),
            Some(_) => Err(bad("invalid_body", "the field has an invalid value", name)),
        }
    };
    Ok(DecisionBody {
        decision: take("decision")?,
        arguments_sha256: take("arguments_sha256")?,
    })
}

pub async fn decide(
    State(s): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
    body: axum::body::Bytes,
) -> Response {
    let mut g = s.lock();
    if disabled(&g) {
        return bare_404();
    }
    let me = match approver(&g, &headers) {
        Ok(me) => me,
        Err(r) => return r,
    };
    if let Err(r) = strict_query(raw.as_deref(), &[]) {
        return r;
    }
    // As core's extractors: the query and the body are checked before anything is looked up.
    let b = match decision_body(&headers, &body) {
        Ok(b) => b,
        Err(r) => return r,
    };
    let Some((owner, tool)) = id
        .parse::<Uuid>()
        .ok()
        .and_then(|id| g.approvals.iter().find(|a| a.id == id))
        .map(|a| (a.owner, a.tool.clone()))
    else {
        return not_found(None);
    };
    if grant_on(&g, me, owner, "approvals_decide").is_none() {
        return not_found(None);
    }
    if !tool_ok(&g, me, &tool) {
        return err(
            StatusCode::FORBIDDEN,
            "tool_grant_required",
            "deciding this approval needs your own grant to invoke every resource it uses; it is read-only for you",
            json!({}),
        );
    }
    let state = match b.decision.as_str() {
        "approve" => "approved",
        "deny" => "denied",
        _ => {
            return bad(
                "invalid_decision",
                "decision must be \"approve\" or \"deny\"",
                "decision",
            )
        }
    };
    let me_name = name_of(&g, me);
    let Ok(id) = id.parse::<Uuid>() else {
        return not_found(None);
    };
    let Some(a) = g.approvals.iter_mut().find(|a| a.id == id) else {
        return not_found(None);
    };
    if a.state != "pending" || a.deciding {
        return err(
            StatusCode::CONFLICT,
            "not_pending",
            "the approval is no longer pending",
            json!({"state": a.state}),
        );
    }
    if a.digest != b.arguments_sha256 {
        return err(
            StatusCode::CONFLICT,
            "arguments_mismatch",
            "arguments_sha256 does not match the approval's arguments",
            json!({"field": "arguments_sha256"}),
        );
    }
    a.decided_by = Some(json!({"id": me, "username": me_name, "integration": false}));
    s.resolve_locked(&mut g, id, state, "delegate");
    g.delegated.decisions.push(json!({
        "approval_id": id,
        "decision": b.decision,
        "arguments_sha256": b.arguments_sha256,
        "delegate": me_name,
    }));
    let a = g.approvals.iter().find(|a| a.id == id);
    match a.and_then(|a| grant_on(&g, me, a.owner, "approvals_read").map(|x| (a, x))) {
        Some((a, x)) => Json(project(&g, me, a, x)).into_response(),
        None => Json(json!({})).into_response(),
    }
}

fn sse(name: &str, data: &Value) -> Event {
    Event::default().event(name).data(data.to_string())
}

pub async fn events(State(s): S, headers: HeaderMap, RawQuery(raw): RawQuery) -> Response {
    let (me, keepalive, mut rx, snapshot) = {
        let g = s.lock();
        if disabled(&g) {
            return bare_404();
        }
        let me = match approver(&g, &headers) {
            Ok(me) => me,
            Err(r) => return r,
        };
        if let Err(r) = strict_query(raw.as_deref(), &[]) {
            return r;
        }
        let grants: Vec<&Grant> = visible(&g, me, "approvals_read").collect();
        let snapshot: Vec<Value> = g
            .approvals
            .iter()
            .filter(|a| a.state == "pending")
            .filter_map(|a| {
                grants
                    .iter()
                    .find(|x| x.target == a.owner)
                    .map(|x| project(&g, me, a, x))
            })
            .collect();
        // Subscribed under the lock that reads the snapshot, so nothing is missed or doubled.
        (me, g.keepalive, s.events.subscribe(), snapshot)
    };
    let token = bearer(&headers).unwrap_or_default();
    let shared = s.clone();
    let shutdown = s.shutdown.clone();
    let in_snapshot: HashSet<String> = snapshot
        .iter()
        .filter_map(|v| v["id"].as_str().map(str::to_string))
        .collect();
    let stream = async_stream::stream! {
        yield Ok::<_, Infallible>(sse("snapshot", &json!({"items": snapshot})));
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + keepalive, keepalive);
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
                ev = rx.recv() => match ev {
                    Ok(Ev::Created { view, .. }) => {
                        // The grant and the approval are read now, per frame, as core does.
                        let id = view["id"].as_str().unwrap_or_default().to_string();
                        if in_snapshot.contains(&id) { continue; }
                        let frame = frame(&shared, me, &id);
                        if let Some(v) = frame { yield Ok(sse("approval.created", &v)); }
                    }
                    Ok(Ev::Resolved { view, .. }) => {
                        let id = view["id"].as_str().unwrap_or_default().to_string();
                        let frame = frame(&shared, me, &id);
                        if let Some(v) = frame { yield Ok(sse("approval.resolved", &v)); }
                    }
                    Ok(Ev::Reset) | Err(RecvError::Lagged(_)) => {
                        yield Ok(sse("reset", &json!({})));
                        break;
                    }
                    Err(RecvError::Closed) => break,
                },
                _ = tick.tick() => {
                    let ok = shared.lock().user_for_token(&token).is_some();
                    if !ok { break; }
                    yield Ok(Event::default().comment("keepalive"));
                }
            }
        }
    };
    Sse::new(stream).into_response()
}

/// The frame object for approval `id` for `delegate`, when its owner is visible now.
fn frame(s: &Shared, delegate: Uuid, id: &str) -> Option<Value> {
    let g = s.lock();
    let a = g.approvals.iter().find(|a| a.id.to_string() == id)?;
    let x = grant_on(&g, delegate, a.owner, "approvals_read")?;
    Some(project(&g, delegate, a, x))
}

// ---- control -----------------------------------------------------------------------------------------------------------

fn fail(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({"error": msg}))).into_response()
}

#[derive(Deserialize)]
pub struct GrantBody {
    delegate: String,
    target: String,
    scopes: Vec<String>,
    reason: Option<String>,
    expires_at: Option<DateTime<Utc>>,
    created_at: Option<DateTime<Utc>>,
    #[serde(default)]
    revoked: bool,
    #[serde(default)]
    delegate_integration: bool,
    #[serde(default)]
    target_integration: bool,
}

pub async fn grant(State(s): S, Json(b): Json<GrantBody>) -> Response {
    if b.scopes.is_empty() || b.scopes.iter().any(|x| !SCOPES.contains(&x.as_str())) {
        return fail(StatusCode::BAD_REQUEST, "unknown or missing scopes");
    }
    let mut g = s.lock();
    let find = |g: &Inner, n: &str| g.users.iter().find(|u| u.username == n).map(|u| u.id);
    let (Some(delegate), Some(target)) = (find(&g, &b.delegate), find(&g, &b.target)) else {
        return fail(StatusCode::NOT_FOUND, "unknown user");
    };
    let id = Uuid::new_v4();
    let now = Utc::now();
    g.delegated.grants.push(Grant {
        id,
        delegate,
        target,
        scopes: b.scopes,
        reason: b.reason.unwrap_or_else(|| "e2e".into()),
        created_at: b.created_at.unwrap_or(now),
        expires_at: b.expires_at,
        revoked_at: b.revoked.then_some(now),
        delegate_integration: b.delegate_integration,
        target_integration: b.target_integration,
    });
    Json(json!({"grant_id": id})).into_response()
}

#[derive(Deserialize)]
pub struct RevokeBody {
    grant_id: Uuid,
}

pub async fn revoke(State(s): S, Json(b): Json<RevokeBody>) -> Response {
    let mut g = s.lock();
    let Some(x) = g.delegated.grants.iter_mut().find(|x| x.id == b.grant_id) else {
        return fail(StatusCode::NOT_FOUND, "unknown grant");
    };
    x.revoked_at.get_or_insert_with(Utc::now);
    Json(json!({})).into_response()
}

#[derive(Deserialize)]
pub struct DisabledBody {
    disabled: bool,
}

pub async fn set_disabled(State(s): S, Json(b): Json<DisabledBody>) -> Response {
    s.lock().delegated.disabled = b.disabled;
    Json(json!({})).into_response()
}

#[derive(Deserialize)]
pub struct ToolGrantBody {
    delegate: String,
    tool: String,
    allowed: bool,
}

pub async fn set_tool_grant(State(s): S, Json(b): Json<ToolGrantBody>) -> Response {
    let mut g = s.lock();
    let Some(id) = g
        .users
        .iter()
        .find(|u| u.username == b.delegate)
        .map(|u| u.id)
    else {
        return fail(StatusCode::NOT_FOUND, "unknown user");
    };
    if b.allowed {
        g.delegated.no_tool_grant.remove(&(id, b.tool));
    } else {
        g.delegated.no_tool_grant.insert((id, b.tool));
    }
    Json(json!({})).into_response()
}

pub async fn decisions(State(s): S) -> Response {
    let g = s.lock();
    Json(json!({"items": g.delegated.decisions})).into_response()
}

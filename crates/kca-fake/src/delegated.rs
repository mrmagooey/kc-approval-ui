//! Delegated access, as kubeclaw-core serves it (docs/specs/2026-12-05-v2-delegated-access.md): `/v1/delegated/users`,
//! `/v1/delegated/approvals` (list, one, events, decision) and `/v1/access-grants/mine`, plus the control endpoints that make
//! grants. Only the approvals scopes have routes here; the other scopes are granted and listed but nothing serves them.
//!
//! The rules are core's: a grant is active until it is revoked or expires; `approvals_decide` implies `approvals_read`; an
//! approval shows `arguments` and `arguments_sha256` only when `can_decide` (pending, `approvals_decide` on its owner, and the
//! delegate holds `invoke` on the tool); an owner the delegate has no grant on is a plain 404, like a missing id.

use std::collections::HashSet;
use std::convert::Infallible;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::broadcast::error::RecvError;
use uuid::Uuid;

use crate::admin::{approver, bearer, decode_cursor, STATES};
use crate::json::{bad, err, AdminJson, AdminQuery};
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
        self.revoked_at.is_none() && self.expires_at.is_none_or(|e| e > Utc::now())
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

pub async fn users(State(s): S, headers: HeaderMap) -> Response {
    let g = s.lock();
    if disabled(&g) {
        return bare_404();
    }
    let me = match approver(&g, &headers) {
        Ok(me) => me,
        Err(r) => return r,
    };
    let mut items: Vec<(String, Value)> = g
        .delegated
        .grants
        .iter()
        .filter(|x| x.delegate == me && x.active())
        .map(|x| {
            (
                name_of(&g, x.target),
                json!({"user": label(&g, x), "grant_id": x.id, "scopes": x.scopes, "expires_at": x.expires_at}),
            )
        })
        .collect();
    items.sort_by(|a, b| a.0.cmp(&b.0));
    let items: Vec<Value> = items.into_iter().map(|(_, v)| v).collect();
    Json(json!({"items": items, "next_cursor": null})).into_response()
}

pub async fn mine(State(s): S, headers: HeaderMap) -> Response {
    let g = s.lock();
    if disabled(&g) {
        return bare_404();
    }
    let me = match approver(&g, &headers) {
        Ok(me) => me,
        Err(r) => return r,
    };
    let mut rows: Vec<&Grant> = g
        .delegated
        .grants
        .iter()
        .filter(|x| x.target == me)
        .collect();
    rows.sort_by_key(|x| std::cmp::Reverse(x.created_at));
    let items: Vec<Value> = rows
        .iter()
        .map(|x| {
            json!({
                "id": x.id,
                "delegate": {"username": name_of(&g, x.delegate), "integration": x.delegate_integration},
                "scopes": x.scopes,
                "reason": x.reason,
                "granted_at": x.created_at,
                "expires_at": x.expires_at,
                "revoked_at": x.revoked_at,
                "active": x.active(),
            })
        })
        .collect();
    Json(json!({"items": items, "next_cursor": null})).into_response()
}

#[derive(Deserialize)]
pub struct ListQuery {
    user: Option<String>,
    state: Option<String>,
    limit: Option<u32>,
    cursor: Option<String>,
}

pub async fn list(
    State(s): S,
    headers: HeaderMap,
    AdminQuery(q): AdminQuery<ListQuery>,
) -> Response {
    let g = s.lock();
    if disabled(&g) {
        return bare_404();
    }
    let me = match approver(&g, &headers) {
        Ok(me) => me,
        Err(r) => return r,
    };
    if let Some(st) = &q.state {
        if !STATES.contains(&st.as_str()) {
            return bad(
                "invalid_state",
                "state must be one of pending, approved, denied, expired, cancelled",
                "state",
            );
        }
    }
    let limit = match q.limit {
        None => 100,
        Some(n) if (1..=500).contains(&n) => n as usize,
        Some(_) => return bad("invalid_limit", "limit must be between 1 and 500", "limit"),
    };
    let after = match q.cursor.as_deref().map(decode_cursor) {
        None => None,
        Some(Some(k)) => Some(k),
        Some(None) => return bad("invalid_cursor", "the cursor is not valid", "cursor"),
    };
    let grants: Vec<&Grant> = visible(&g, me, "approvals_read").collect();
    let only = match &q.user {
        None => None,
        Some(name) => match grants.iter().find(|x| &name_of(&g, x.target) == name) {
            Some(x) => Some(x.target),
            None => return not_found(Some("user")),
        },
    };
    let mut rows: Vec<(&Approval, &Grant)> = g
        .approvals
        .iter()
        .filter(|a| only.is_none_or(|o| a.owner == o))
        .filter(|a| q.state.as_ref().is_none_or(|st| &a.state == st))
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

pub async fn get_one(State(s): S, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let g = s.lock();
    if disabled(&g) {
        return bare_404();
    }
    let me = match approver(&g, &headers) {
        Ok(me) => me,
        Err(r) => return r,
    };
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

#[derive(Deserialize)]
pub struct DecisionBody {
    decision: String,
    arguments_sha256: String,
}

pub async fn decide(
    State(s): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    AdminJson(b): AdminJson<DecisionBody>,
) -> Response {
    let mut g = s.lock();
    if disabled(&g) {
        return bare_404();
    }
    let me = match approver(&g, &headers) {
        Ok(me) => me,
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
            "you need permission to use this tool yourself before you can decide",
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
    a.decided_by = Some(json!({"id": me, "username": me_name}));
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

pub async fn events(State(s): S, headers: HeaderMap) -> Response {
    let (me, keepalive, mut rx, snapshot) = {
        let g = s.lock();
        if disabled(&g) {
            return bare_404();
        }
        let me = match approver(&g, &headers) {
            Ok(me) => me,
            Err(r) => return r,
        };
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

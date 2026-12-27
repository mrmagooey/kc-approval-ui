//! The background task admin API: `GET /admin/tasks`, `GET /admin/tasks/:id`, `GET /admin/tasks/:id/tree`, and the control
//! handlers that seed and inspect them.
//!
//! # Contract notes
//!
//! Every shape below is copied from kubeclaw-core (`crates/coordinator/src/admin/task_routes.rs`, `pagination.rs`) and
//! docs/ADMIN-API.md "GET /admin/tasks".
//!
//! - **Grants.** A live bearer token (else 401), then `read` on `admin:tasks` (an `admin` grant implies it, `admin:*`
//!   covers it); a refusal is `403 {code: "forbidden", message, required_permission, required_verb}` (an empty body
//!   under `bare_403`). The tree route needs `read` on `admin:agent_runs` as well: it is checked after the id parse
//!   (`400 invalid_id` first) and before any row is read.
//! - **List.** Strict query `user status parent_task source capability limit cursor` (`400 unknown_parameter`,
//!   `400 duplicate_parameter`, each with `field`). Checked in core's order: `limit` (1..=500, default 100, else
//!   `invalid_limit`), `cursor` (`invalid_cursor`), `status` (`invalid_status`), `source` and `capability`
//!   (`invalid_source`, `invalid_capability`, `conflicting_parameters`; a capability implies `source=capability`),
//!   `user` (`404 not_found` for a username the fake does not know), `parent_task` (`invalid_id`). Newest first by
//!   `(created_at, id)`, keyset cursor = base64url (no padding) of the JSON array `[<created_at micros>, <id>]`. The
//!   status is the STORED one (a running row past its deadline stays `running`), and the scrubbed rows of an erased user
//!   are listed. The list never carries `result_content`. A direct tool call's row (`source: "agent"`, capability
//!   `kubeclaw-tool-call`) omits `description`, `result_preview`, `progress` and `progress_at`.
//! - **Detail.** The item plus `result_content` (`null` when none was seeded); none for a direct tool call. `404
//!   not_found` for an unknown id, `400 invalid_id` for a non-UUID.
//! - **Tree.** `{task, children, truncated}`; at most 256 children (oldest first), `truncated` when there were more.
//!   A child has `task_id run_id kind profile status run_status cancel_reason created_at ended_at` and, for an agent run
//!   only, `progress` and `progress_at`.
//! - **Stats** count requests after the grant checks (the tree: after the id parse and the second grant), per route,
//!   whether or not the query then fails validation; the keys and pairs of the last query are kept per route.
//! - **Hostile text** (progress, description, ...) is stored and served verbatim: the fake never sanitises.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::{DateTime, SecondsFormat, Utc};
use serde::Deserialize;
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::admin::{bearer, unauthorized};
use crate::json::{bad, err, limit_param, param, strict_query};
use crate::state::{Inner, Shared};
use crate::tools::{forbidden, Verb};

type S = State<Arc<Shared>>;

/// The reserved profile of a direct tool call's task.
const TOOL_CALL_PROFILE: &str = "kubeclaw-tool-call";
/// The most children a tree shows.
const TREE_CHILD_CAP: usize = 256;
const STATUSES: [&str; 5] = ["running", "completed", "failed", "cancelled", "timed_out"];

/// The members of core's `task_object`, and the one the detail adds.
const MEMBERS: [&str; 30] = [
    "id",
    "source",
    "capability",
    "external_id",
    "user",
    "channel_instance",
    "conversation_ref",
    "origin_turn_id",
    "description",
    "status",
    "delivery",
    "delivery_attempts",
    "delivery_reason",
    "created_at",
    "deadline_at",
    "ended_at",
    "delivered_at",
    "group",
    "cancelled_by",
    "cancel_reason",
    "progress",
    "progress_at",
    "result_is_error",
    "result_preview",
    "result_filtered",
    "result_pruned_at",
    "nested_calls",
    "parent_task",
    "budget",
    "spent",
];

/// What a direct tool call's task never shows an operator.
const TOOL_CALL_HIDDEN: [&str; 4] = ["description", "result_preview", "progress", "progress_at"];

const CHILD_MEMBERS: [&str; 11] = [
    "task_id",
    "run_id",
    "kind",
    "profile",
    "status",
    "run_status",
    "cancel_reason",
    "created_at",
    "ended_at",
    "progress",
    "progress_at",
];

/// The state of the task routes.
#[derive(Default)]
pub struct TasksState {
    /// The stored rows: every member of `MEMBERS`, plus `result_content` when seeded.
    rows: Vec<Map<String, Value>>,
    /// Children by task id (partial children are completed at seed time).
    children: HashMap<String, Vec<Map<String, Value>>>,
    /// Per route (`list`, `get`, `tree`): requests that passed the grant checks, and the last query's pairs.
    stats: BTreeMap<&'static str, RouteStats>,
    /// Per route (or `all`): `(remaining, status)` of the failures to deliver.
    faults: HashMap<String, (usize, u16)>,
    /// Per route (or `all`): `(remaining, delay)`.
    delays: HashMap<String, (usize, Duration)>,
    /// The last `created_at` handed out by default, in micros, so seeded rows are strictly ordered.
    last_micros: i64,
}

#[derive(Default, Clone)]
struct RouteStats {
    requests: usize,
    last_query: Vec<(String, String)>,
}

fn rfc3339(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn micros_of(row: &Map<String, Value>) -> i64 {
    row.get("created_at")
        .and_then(Value::as_str)
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .map_or(0, |d| d.timestamp_micros())
}

fn id_of(row: &Map<String, Value>) -> &str {
    row.get("id").and_then(Value::as_str).unwrap_or("")
}

/// The row as the list serves it: no `result_content`, and a direct tool call's row without its withheld members.
fn list_view(row: &Map<String, Value>) -> Value {
    let mut m = row.clone();
    m.remove("result_content");
    if is_tool_call(row) {
        for k in TOOL_CALL_HIDDEN {
            m.remove(k);
        }
    }
    Value::Object(m)
}

fn detail_view(row: &Map<String, Value>) -> Value {
    let mut v = list_view(row);
    if !is_tool_call(row) {
        v["result_content"] = row.get("result_content").cloned().unwrap_or(Value::Null);
    }
    v
}

fn is_tool_call(row: &Map<String, Value>) -> bool {
    row.get("source").and_then(Value::as_str) == Some("agent")
        && row.get("capability").and_then(Value::as_str) == Some(TOOL_CALL_PROFILE)
}

fn child_view(child: &Map<String, Value>) -> Value {
    let mut m = child.clone();
    if m.get("kind").and_then(Value::as_str) == Some("tool_call") {
        m.remove("progress");
        m.remove("progress_at");
    }
    Value::Object(m)
}

// ---- the gate and the shared request prologue ----

/// Authenticates the caller and checks a grant on `resource`; the rejection is the response to send.
#[allow(clippy::result_large_err)]
fn gate(g: &Inner, headers: &HeaderMap, resource: &str) -> Result<(), Response> {
    let user = bearer(headers)
        .and_then(|t| g.user_for_token(&t))
        .ok_or_else(unauthorized)?;
    if user.allows("read", resource) {
        Ok(())
    } else {
        Err(forbidden(g, resource, Verb::Read, None))
    }
}

fn invalid_id() -> Response {
    bad("invalid_id", "the id is not a valid UUID", "id")
}

/// Counts the request, keeps its query, and takes the fault and the delay queued for the route.
fn arrive(g: &mut Inner, route: &'static str, uri: &Uri) -> (Option<u16>, Duration) {
    let t = &mut g.tasks;
    let st = t.stats.entry(route).or_default();
    st.requests += 1;
    st.last_query = url::form_urlencoded::parse(uri.query().unwrap_or("").as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();
    let fault = take_queued(&mut t.faults, route);
    let delay = take_queued(&mut t.delays, route).unwrap_or(Duration::ZERO);
    (fault, delay)
}

/// The next queued entry for `route` (its own first, then `all`), counting it down.
fn take_queued<T: Copy>(m: &mut HashMap<String, (usize, T)>, route: &str) -> Option<T> {
    for key in [route, "all"] {
        if let Some(e) = m.get_mut(key) {
            if e.0 > 0 {
                e.0 -= 1;
                return Some(e.1);
            }
        }
    }
    None
}

fn injected(status: u16) -> Response {
    err(
        StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
        "injected",
        "an injected failure",
        json!({}),
    )
}

fn task_not_found(id: &str) -> Response {
    err(
        StatusCode::NOT_FOUND,
        "not_found",
        &format!("no task with id `{id}`"),
        json!({}),
    )
}

// ---- the list ----

fn encode_cursor(row: &Map<String, Value>) -> String {
    URL_SAFE_NO_PAD.encode(json!([micros_of(row).to_string(), id_of(row)]).to_string())
}

/// `(micros, id)` of a cursor; years 1..=9999 only, as core.
fn decode_cursor(c: &str) -> Option<(i64, Uuid)> {
    const MIN: i64 = -62_135_596_800_000_000;
    const MAX: i64 = 253_402_300_799_999_999;
    let bytes = URL_SAFE_NO_PAD.decode(c).ok()?;
    let parts: Vec<String> = serde_json::from_slice(&bytes).ok()?;
    let [micros, id] = <[String; 2]>::try_from(parts).ok()?;
    let micros: i64 = micros.parse().ok().filter(|m| (MIN..=MAX).contains(m))?;
    Some((micros, id.parse().ok()?))
}

/// The `source` value and capability name a list asks for, as core's `parse_source_filters`.
#[allow(clippy::result_large_err)]
fn source_filters(
    source: Option<&str>,
    capability: Option<&str>,
) -> Result<(Option<String>, Option<String>), Response> {
    let source = match source {
        None => None,
        Some(s @ ("capability" | "job" | "agent")) => Some(s.to_string()),
        Some(_) => {
            return Err(bad(
                "invalid_source",
                "`source` is not a task source",
                "source",
            ))
        }
    };
    let capability = match capability {
        None => None,
        Some(c) if valid_capability_name(c) => Some(c.to_string()),
        Some(_) => {
            return Err(bad(
                "invalid_capability",
                "`capability` is not a capability name",
                "capability",
            ))
        }
    };
    if capability.is_some() {
        if matches!(source.as_deref(), Some("job" | "agent")) {
            return Err(bad(
                "conflicting_parameters",
                "capability implies source=capability and conflicts with source=job and source=agent",
                "capability",
            ));
        }
        return Ok((Some("capability".into()), capability));
    }
    Ok((source, None))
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

pub async fn list(State(s): S, headers: HeaderMap, uri: Uri) -> Response {
    let (fault, delay) = {
        let mut g = s.lock();
        if let Err(r) = gate(&g, &headers, "admin:tasks") {
            return r;
        }
        arrive(&mut g, "list", &uri)
    };
    if let Some(status) = fault {
        return injected(status);
    }
    if !delay.is_zero() {
        tokio::time::sleep(delay).await;
    }
    let g = s.lock();
    let q = match strict_query(
        uri.query(),
        &[
            "user",
            "status",
            "parent_task",
            "source",
            "capability",
            "limit",
            "cursor",
        ],
    ) {
        Ok(q) => q,
        Err(r) => return r,
    };
    let limit = match limit_param(&q, 100, 500) {
        Ok(n) => n,
        Err(r) => return r,
    };
    let after = match param(&q, "cursor").map(decode_cursor) {
        None => None,
        Some(Some(k)) => Some(k),
        Some(None) => return bad("invalid_cursor", "the cursor is not valid", "cursor"),
    };
    let status = param(&q, "status");
    if status.is_some_and(|s| !STATUSES.contains(&s)) {
        return bad("invalid_status", "unknown status", "status");
    }
    let (source, capability) = match source_filters(param(&q, "source"), param(&q, "capability")) {
        Ok(f) => f,
        Err(r) => return r,
    };
    let username = param(&q, "user");
    if let Some(u) = username {
        if !g.users.iter().any(|x| x.username == u) {
            return err(
                StatusCode::NOT_FOUND,
                "not_found",
                "no such user",
                json!({"field": "user"}),
            );
        }
    }
    let parent = match param(&q, "parent_task").map(|p| p.parse::<Uuid>()) {
        None => None,
        Some(Ok(p)) => Some(p.to_string()),
        Some(Err(_)) => {
            return bad("invalid_id", "parent_task must be a UUID", "parent_task");
        }
    };
    let mut rows: Vec<&Map<String, Value>> = g
        .tasks
        .rows
        .iter()
        .filter(|r| {
            status.is_none_or(|s| r["status"] == s)
                && source.as_deref().is_none_or(|s| r["source"] == s)
                && capability.as_deref().is_none_or(|c| r["capability"] == c)
                && username.is_none_or(|u| r["user"]["username"] == u)
                && parent
                    .as_deref()
                    .is_none_or(|p| r["parent_task"]["id"] == p)
        })
        .collect();
    rows.sort_by(|a, b| (micros_of(b), id_of(b)).cmp(&(micros_of(a), id_of(a))));
    let rows: Vec<&Map<String, Value>> = rows
        .into_iter()
        .filter(|r| {
            after.is_none_or(|(m, id)| (micros_of(r), id_of(r).to_string()) < (m, id.to_string()))
        })
        .take(limit + 1)
        .collect();
    let more = rows.len() > limit;
    let page = &rows[..rows.len().min(limit)];
    let next = more
        .then(|| page.last())
        .flatten()
        .map(|r| encode_cursor(r));
    let items: Vec<Value> = page.iter().map(|r| list_view(r)).collect();
    Json(json!({"items": items, "next_cursor": next})).into_response()
}

// ---- one task and its tree ----

pub async fn get_one(
    State(s): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    uri: Uri,
) -> Response {
    {
        let g = s.lock();
        if let Err(r) = gate(&g, &headers, "admin:tasks") {
            return r;
        }
    }
    let Ok(parsed) = id.parse::<Uuid>() else {
        return invalid_id();
    };
    if let Err(r) = strict_query(uri.query(), &[]) {
        return r;
    }
    let (fault, delay) = arrive(&mut s.lock(), "get", &uri);
    if let Some(status) = fault {
        return injected(status);
    }
    if !delay.is_zero() {
        tokio::time::sleep(delay).await;
    }
    let g = s.lock();
    let id = parsed.to_string();
    match g.tasks.rows.iter().find(|r| id_of(r) == id) {
        Some(row) => Json(detail_view(row)).into_response(),
        None => task_not_found(&id),
    }
}

pub async fn tree(State(s): S, headers: HeaderMap, Path(id): Path<String>, uri: Uri) -> Response {
    {
        let g = s.lock();
        if let Err(r) = gate(&g, &headers, "admin:tasks") {
            return r;
        }
    }
    let Ok(parsed) = id.parse::<Uuid>() else {
        return invalid_id();
    };
    if let Err(r) = strict_query(uri.query(), &[]) {
        return r;
    }
    // The second resource: checked after the id parse and before any row is read.
    let (fault, delay) = {
        let mut g = s.lock();
        if let Err(r) = gate(&g, &headers, "admin:agent_runs") {
            return r;
        }
        arrive(&mut g, "tree", &uri)
    };
    if let Some(status) = fault {
        return injected(status);
    }
    if !delay.is_zero() {
        tokio::time::sleep(delay).await;
    }
    let g = s.lock();
    let id = parsed.to_string();
    let Some(row) = g.tasks.rows.iter().find(|r| id_of(r) == id) else {
        return task_not_found(&id);
    };
    let mut kids: Vec<&Map<String, Value>> = g
        .tasks
        .children
        .get(&id)
        .map(|c| c.iter().collect())
        .unwrap_or_default();
    kids.sort_by(|a, b| {
        let key = |c: &Map<String, Value>| {
            (
                c.get("created_at")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                c.get("task_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            )
        };
        key(a).cmp(&key(b))
    });
    let truncated = kids.len() > TREE_CHILD_CAP;
    kids.truncate(TREE_CHILD_CAP);
    Json(json!({
        "task": list_view(row),
        "children": kids.iter().map(|c| child_view(c)).collect::<Vec<_>>(),
        "truncated": truncated,
    }))
    .into_response()
}

// ---- controls (`/control/*`, see control.rs) ----

fn fail(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({"error": msg}))).into_response()
}

fn ok() -> Response {
    Json(json!({})).into_response()
}

/// A user reference as core serves it: `{id, username, integration}`.
fn user_ref(g: &Inner, v: Option<&Value>) -> Value {
    match v {
        Some(Value::Object(_)) => v.cloned().unwrap_or(Value::Null),
        Some(Value::String(name)) => {
            let id = g
                .users
                .iter()
                .find(|u| &u.username == name)
                .map_or_else(|| derived_uuid(name), |u| u.id);
            json!({"id": id, "username": name, "integration": false})
        }
        Some(Value::Null) => {
            json!({"id": derived_uuid("unreadable"), "username": null, "integration": false})
        }
        _ => json!({"id": derived_uuid("owner"), "username": "owner", "integration": false}),
    }
}

/// A stable id for a username the fake has no user for.
fn derived_uuid(name: &str) -> Uuid {
    let d = Sha256::digest(name.as_bytes());
    let mut b = [0u8; 16];
    b.copy_from_slice(&d[..16]);
    Uuid::from_bytes(b)
}

/// The next default `created_at`: now, and at least a millisecond after the previous default.
fn next_created(t: &mut TasksState) -> DateTime<Utc> {
    let micros = Utc::now().timestamp_micros().max(t.last_micros + 1000);
    t.last_micros = micros;
    DateTime::from_timestamp_micros(micros / 1000 * 1000).unwrap_or_else(Utc::now)
}

fn parse_time(v: &Value) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(v.as_str()?)
        .ok()
        .map(|d| d.with_timezone(&Utc))
}

/// A seeded row, completed with the defaults of a plain running capability task.
fn complete_row(
    g: &mut Inner,
    mut given: Map<String, Value>,
    n: usize,
) -> Result<Map<String, Value>, String> {
    if let Some(k) = given
        .keys()
        .find(|k| !MEMBERS.contains(&k.as_str()) && *k != "result_content")
    {
        return Err(format!("`{k}` is not a member of a task"));
    }
    let created = match given.get("created_at") {
        Some(v) => parse_time(v).ok_or("created_at must be an RFC 3339 time")?,
        None => next_created(&mut g.tasks),
    };
    let status = given
        .get("status")
        .and_then(Value::as_str)
        .unwrap_or("running")
        .to_string();
    if !STATUSES.contains(&status.as_str()) {
        return Err(format!("status `{status}` is not a task status"));
    }
    let user = user_ref(g, given.get("user"));
    let parent = match given.get("parent_task") {
        Some(Value::String(p)) => {
            let ext = g
                .tasks
                .rows
                .iter()
                .find(|r| id_of(r) == p)
                .and_then(|r| r.get("external_id").cloned());
            json!({"id": p, "external_id": ext})
        }
        Some(v) => v.clone(),
        None => Value::Null,
    };
    let ended = (status != "running").then(|| rfc3339(created + chrono::Duration::minutes(1)));
    let budget = given.get("budget").cloned().unwrap_or(Value::Null);
    let spent = match (&budget, given.get("spent")) {
        (_, Some(s)) => s.clone(),
        (Value::Null, None) => Value::Null,
        (_, None) => json!({"tokens": 0, "cost_microusd": 0}),
    };
    let defaults = json!({
        "id": Uuid::new_v4().to_string(),
        "source": "capability",
        "capability": "demo",
        "external_id": format!("task-{n}"),
        "channel_instance": "web",
        "conversation_ref": "conv-1",
        "origin_turn_id": null,
        "description": "a seeded task",
        "delivery": "none",
        "delivery_attempts": 0,
        "delivery_reason": null,
        "deadline_at": rfc3339(created + chrono::Duration::hours(1)),
        "ended_at": ended,
        "delivered_at": null,
        "group": null,
        "cancelled_by": null,
        "cancel_reason": null,
        "progress": null,
        "progress_at": null,
        "result_is_error": false,
        "result_preview": null,
        "result_filtered": "none",
        "result_pruned_at": null,
        "nested_calls": 0,
    });
    let mut row = Map::new();
    if let Some(d) = defaults.as_object() {
        row.extend(d.clone());
    }
    row.insert("created_at".into(), json!(rfc3339(created)));
    row.insert("status".into(), json!(status));
    row.insert("user".into(), user);
    row.insert("parent_task".into(), parent);
    row.insert("budget".into(), budget);
    row.insert("spent".into(), spent);
    given.remove("user");
    given.remove("parent_task");
    given.remove("budget");
    given.remove("spent");
    row.extend(given);
    Ok(row)
}

#[derive(Deserialize)]
pub struct Seed {
    tasks: Vec<Map<String, Value>>,
}

pub async fn seed(State(s): S, Json(b): Json<Seed>) -> Response {
    let mut g = s.lock();
    let before = g.tasks.rows.len();
    for t in b.tasks {
        let n = g.tasks.rows.len() + 1;
        match complete_row(&mut g, t, n) {
            // A later row may name an earlier one of the same call as its parent.
            Ok(r) => g.tasks.rows.push(r),
            Err(m) => {
                g.tasks.rows.truncate(before);
                return fail(StatusCode::BAD_REQUEST, &m);
            }
        }
    }
    let ids: Vec<&str> = g.tasks.rows[before..].iter().map(id_of).collect();
    Json(json!({"ids": ids})).into_response()
}

#[derive(Deserialize)]
pub struct Update {
    id: String,
    set: Map<String, Value>,
}

pub async fn update(State(s): S, Json(b): Json<Update>) -> Response {
    let mut g = s.lock();
    if let Some(k) = b
        .set
        .keys()
        .find(|k| !MEMBERS.contains(&k.as_str()) && *k != "result_content")
    {
        return fail(
            StatusCode::BAD_REQUEST,
            &format!("`{k}` is not a member of a task"),
        );
    }
    let Some(row) = g.tasks.rows.iter_mut().find(|r| id_of(r) == b.id) else {
        return fail(StatusCode::NOT_FOUND, "no such task");
    };
    row.extend(b.set);
    ok()
}

#[derive(Deserialize)]
pub struct Children {
    id: String,
    children: Vec<Map<String, Value>>,
}

pub async fn set_children(State(s): S, Json(b): Json<Children>) -> Response {
    let mut g = s.lock();
    if !g.tasks.rows.iter().any(|r| id_of(r) == b.id) {
        return fail(StatusCode::NOT_FOUND, "no such task");
    }
    let mut out = Vec::with_capacity(b.children.len());
    for c in b.children {
        match complete_child(&mut g.tasks, c) {
            Ok(c) => out.push(c),
            Err(m) => return fail(StatusCode::BAD_REQUEST, &m),
        }
    }
    g.tasks.children.insert(b.id, out);
    ok()
}

/// A seeded child, completed with the defaults of a running agent run. `kind` is derived from the profile (a seed may state
/// it as a shorthand: `tool_call` defaults the profile to the reserved one).
fn complete_child(
    t: &mut TasksState,
    given: Map<String, Value>,
) -> Result<Map<String, Value>, String> {
    if let Some(k) = given.keys().find(|k| !CHILD_MEMBERS.contains(&k.as_str())) {
        return Err(format!("`{k}` is not a member of a tree child"));
    }
    let stated = given.get("kind").and_then(Value::as_str);
    let profile = given
        .get("profile")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| {
            if stated == Some("tool_call") {
                TOOL_CALL_PROFILE.into()
            } else {
                "worker".into()
            }
        });
    let kind = if profile == TOOL_CALL_PROFILE {
        "tool_call"
    } else {
        "agent_run"
    };
    if stated.is_some_and(|k| k != kind) {
        return Err(format!(
            "kind `{}` does not match the profile `{profile}`",
            stated.unwrap_or("")
        ));
    }
    let created = match given.get("created_at") {
        Some(v) => parse_time(v).ok_or("created_at must be an RFC 3339 time")?,
        None => next_created(t),
    };
    let mut c = Map::new();
    c.insert("task_id".into(), json!(Uuid::new_v4().to_string()));
    c.insert("run_id".into(), json!(Uuid::new_v4().to_string()));
    c.insert("status".into(), json!("running"));
    c.insert("run_status".into(), json!("running"));
    c.insert("cancel_reason".into(), Value::Null);
    c.insert("ended_at".into(), Value::Null);
    c.insert("progress".into(), Value::Null);
    c.insert("progress_at".into(), Value::Null);
    c.extend(given);
    c.insert("kind".into(), json!(kind));
    c.insert("profile".into(), json!(profile));
    c.insert("created_at".into(), json!(rfc3339(created)));
    Ok(c)
}

pub async fn stats(State(s): S) -> Response {
    let g = s.lock();
    let mut out = Map::new();
    for route in ["list", "get", "tree"] {
        let st = g.tasks.stats.get(route).cloned().unwrap_or_default();
        out.insert(
            route.into(),
            json!({
                "requests": st.requests,
                "last_query": st.last_query.iter().map(|(k, _)| k).collect::<Vec<_>>(),
                "last_query_pairs": st.last_query.iter().map(|(k, v)| json!([k, v])).collect::<Vec<_>>(),
            }),
        );
    }
    Json(Value::Object(out)).into_response()
}

#[derive(Deserialize)]
pub struct Delay {
    route: String,
    #[serde(default = "one")]
    n: usize,
    ms: u64,
}

fn one() -> usize {
    1
}

fn known_route(r: &str) -> bool {
    ["list", "get", "tree", "all"].contains(&r)
}

/// The next `n` requests to `route` (`list`, `get`, `tree` or `all`) sleep `ms` after the grant checks.
pub async fn set_delay(State(s): State<Arc<Shared>>, Json(b): Json<Delay>) -> Response {
    if !known_route(&b.route) {
        return fail(
            StatusCode::BAD_REQUEST,
            "route must be list, get, tree or all",
        );
    }
    s.lock()
        .tasks
        .delays
        .insert(b.route, (b.n, Duration::from_millis(b.ms)));
    ok()
}

#[derive(Deserialize)]
pub struct Fail {
    route: String,
    n: usize,
    status: u16,
}

/// The next `n` requests to `route` answer `status` (`{code: "injected", message}`) after the grant checks; `n: 0` clears.
pub async fn set_fail(State(s): State<Arc<Shared>>, Json(b): Json<Fail>) -> Response {
    if !known_route(&b.route) {
        return fail(
            StatusCode::BAD_REQUEST,
            "route must be list, get, tree or all",
        );
    }
    if !(400..=599).contains(&b.status) {
        return fail(StatusCode::BAD_REQUEST, "status must be 400..=599");
    }
    s.lock().tasks.faults.insert(b.route, (b.n, b.status));
    ok()
}

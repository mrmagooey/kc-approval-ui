//! The activity hub API of the fake (core activity spec sections 5, 6 and 11): `GET /v1/activity/turns`,
//! `GET /v1/activity/turns/:turn_id` and the SSE `GET /v1/activity/events`, plus the publishing helper the
//! `/control/activity_*` endpoints use.
//!
//! The level rules live in one place ([`level_of`], [`project_event`], [`project_summary`], [`project`]).

use std::convert::Infallible;
use std::sync::Arc;

use axum::extract::{Path, RawQuery, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::{SecondsFormat, Utc};
use serde_json::{json, Value};
use tokio::sync::broadcast::error::RecvError;
use uuid::Uuid;

use crate::admin::{approver, bearer};
use crate::json::{bad, err, limit_param, param, strict_query, too_many_streams};
use crate::state::{ActEv, ActTurn, Inner, Shared, StoredEvent};

type S = State<Arc<Shared>>;

/// Fields present only at `detail` level.
pub const DETAIL_FIELDS: [&str; 5] = [
    "rationale",
    "arguments_json",
    "arguments_truncated",
    "result_text",
    "result_truncated",
];

fn disabled() -> Response {
    err(
        StatusCode::NOT_FOUND,
        "activity_disabled",
        "activity is not enabled on this coordinator",
        json!({}),
    )
}

fn not_found() -> Response {
    err(
        StatusCode::NOT_FOUND,
        "not_found",
        "no such turn",
        json!({}),
    )
}

/// The level `reader` has on `turn`: the owner has `detail` unless limited; anyone else only through a grant.
pub fn level_of(turn: &ActTurn, reader: Uuid) -> Option<&str> {
    let granted = turn.level_by_user.get(&reader).map(String::as_str);
    if reader == turn.owner {
        return Some(granted.unwrap_or("detail"));
    }
    granted.filter(|l| matches!(*l, "status" | "detail"))
}

/// The users who can see `turn` at all.
pub fn viewers(turn: &ActTurn) -> Vec<Uuid> {
    let mut v: Vec<Uuid> = turn
        .level_by_user
        .keys()
        .copied()
        .filter(|u| level_of(turn, *u).is_some())
        .collect();
    if !v.contains(&turn.owner) {
        v.push(turn.owner);
    }
    v
}

/// The turn summary as `level` sees it.
pub fn project_summary(turn: &ActTurn, level: &str) -> Value {
    let mut s = turn.summary.clone();
    s["level"] = json!(level);
    s["dropped"] = json!(turn.dropped);
    s
}

/// One stored event as `reader` (at `level`) sees it: `approval.id` only for the owner, detail fields only at
/// `detail`.
pub fn project_event(turn: &ActTurn, reader: Uuid, level: &str, ev: &Value) -> Value {
    let mut e = ev.clone();
    if let Some(o) = e.as_object_mut() {
        if reader != turn.owner {
            // The approval is nested under `approval`; its `id` is the owner's only.
            if let Some(a) = o.get_mut("approval").and_then(Value::as_object_mut) {
                a.remove("id");
            }
        }
        if level != "detail" {
            for f in DETAIL_FIELDS {
                o.remove(f);
            }
            // The refused destinations are detail too; the count, reason and source stay.
            if let Some(items) = o
                .get_mut("egress_denied")
                .and_then(|g| g.get_mut("items"))
                .and_then(Value::as_array_mut)
            {
                for it in items {
                    if let Some(i) = it.as_object_mut() {
                        i.remove("dest");
                    }
                }
            }
        }
    }
    if e["kind"] == "turn.started" {
        // The summary as it was when the turn opened, not the current one.
        let mut opened = turn.opened.clone();
        opened["level"] = json!(level);
        e["turn"] = opened;
    }
    e
}

/// A turn as its reader sees it: the summary and the events (seq, projected value, raw `data:` override).
pub struct Projected {
    pub summary: Value,
    pub events: Vec<(u64, Value, Option<String>)>,
}

pub fn project(turn: &ActTurn, reader: Uuid, level: &str) -> Projected {
    Projected {
        summary: project_summary(turn, level),
        events: turn
            .events
            .iter()
            .map(|e| {
                (
                    e.seq,
                    project_event(turn, reader, level, &e.value),
                    e.raw.clone(),
                )
            })
            .collect(),
    }
}

/// Visible turns, live first and then newest first.
fn visible(g: &Inner, me: Uuid, only: Option<Uuid>) -> Vec<(&ActTurn, &str)> {
    let mut v: Vec<(&ActTurn, &str)> = g
        .activity
        .turns
        .iter()
        .rev()
        .filter(|t| only.is_none_or(|o| t.id == o))
        .filter_map(|t| level_of(t, me).map(|l| (t, l)))
        .collect();
    v.sort_by_key(|(t, _)| order_key(t));
    v
}

/// The keyset position of a turn in the list order (live first, then newest first, then id), as core's `order_key`.
fn order_key(t: &ActTurn) -> Vec<String> {
    vec![
        u8::from(t.summary["status"] != "running").to_string(),
        format!("{:020}", u64::MAX - t.ord),
        t.id.to_string(),
    ]
}

fn decode_cursor(c: &str) -> Option<Vec<String>> {
    let bytes = URL_SAFE_NO_PAD.decode(c).ok()?;
    let parts: Vec<String> = serde_json::from_slice(&bytes).ok()?;
    (parts.len() == 3).then_some(parts)
}

pub async fn list(State(s): S, headers: HeaderMap, RawQuery(q): RawQuery) -> Response {
    let g = s.lock();
    if !g.activity.enabled {
        return disabled();
    }
    let me = match approver(&g, &headers) {
        Ok(me) => me,
        Err(r) => return r,
    };
    let q = match strict_query(q.as_deref(), &["limit", "conversation", "cursor"]) {
        Ok(q) => q,
        Err(r) => return r,
    };
    let limit = match limit_param(&q, 100, 500) {
        Ok(n) => n,
        Err(r) => return r,
    };
    let conv = match param(&q, "conversation") {
        None => None,
        Some(c) => match c.parse::<Uuid>() {
            Ok(u) => Some(u.to_string()),
            Err(_) => {
                return bad(
                    "invalid_conversation",
                    "conversation must be a UUID",
                    "conversation",
                )
            }
        },
    };
    let after = match param(&q, "cursor").map(decode_cursor) {
        None => None,
        Some(Some(k)) => Some(k),
        Some(None) => return bad("invalid_cursor", "the cursor is not valid", "cursor"),
    };
    let mut rows: Vec<(&ActTurn, &str)> = visible(&g, me, None)
        .into_iter()
        .filter(|(t, _)| {
            conv.as_ref()
                .is_none_or(|c| t.summary["conversation_id"] == *c)
        })
        .filter(|(t, _)| after.as_ref().is_none_or(|a| order_key(t) > *a))
        .collect();
    let more = rows.len() > limit;
    rows.truncate(limit);
    let next = more
        .then(|| rows.last())
        .flatten()
        .map(|(t, _)| URL_SAFE_NO_PAD.encode(json!(order_key(t)).to_string()));
    let items: Vec<Value> = rows.iter().map(|(t, l)| project_summary(t, l)).collect();
    Json(json!({"epoch": g.activity.epoch, "items": items, "next_cursor": next})).into_response()
}

pub async fn get_one(
    State(s): S,
    headers: HeaderMap,
    Path(turn_id): Path<String>,
    RawQuery(raw): RawQuery,
) -> Response {
    let g = s.lock();
    if !g.activity.enabled {
        return disabled();
    }
    let me = match approver(&g, &headers) {
        Ok(me) => me,
        Err(r) => return r,
    };
    if let Err(r) = strict_query(raw.as_deref(), &[]) {
        return r;
    }
    let Some(id) = turn_id.parse::<Uuid>().ok() else {
        return not_found();
    };
    let Some(&(t, level)) = visible(&g, me, Some(id)).first() else {
        return not_found();
    };
    let p = project(t, me, level);
    let events: Vec<Value> = p.events.into_iter().map(|e| e.1).collect();
    Json(json!({"epoch": g.activity.epoch, "turn": p.summary, "events": events, "dropped": t.dropped}))
        .into_response()
}

/// Stores `event` (`{kind, run_id?, ...fields}`) on a turn, assigns its id, updates the summary counters and
/// broadcasts it. `raw` replaces the SSE `data:` text (test-only). Returns the event id.
fn has_kind(events: &[StoredEvent], kind: &str) -> bool {
    events.iter().any(|e| e.value["kind"] == kind)
}

pub fn publish_locked(
    s: &Shared,
    g: &mut Inner,
    turn_id: Uuid,
    event: Value,
    raw: Option<String>,
) -> Result<String, &'static str> {
    let Some(mut env) = event.as_object().cloned() else {
        return Err("event must be an object");
    };
    let Some(kind) = env.get("kind").and_then(Value::as_str).map(str::to_string) else {
        return Err("event.kind is required");
    };
    let epoch = g.activity.epoch.clone();
    let seq = g.activity.next_seq;
    let Some(t) = g.activity.turns.iter_mut().find(|t| t.id == turn_id) else {
        return Err("unknown turn");
    };
    // Core erratum E8: an ended turn still in retention accepts only task.settled, approval.resolved and
    // tool.finished for a call still open in it; every other kind is dropped. (`turn.ended` itself is
    // published after the summary flips, so the first one passes.)
    if t.summary["status"] == "ended"
        && !(kind == "turn.ended" && !has_kind(&t.events, "turn.ended"))
    {
        let open_call = |call: Option<&str>| {
            let Some(call) = call else { return false };
            let has = |k: &str| {
                t.events
                    .iter()
                    .any(|e| e.value["kind"] == k && e.value["call_id"].as_str() == Some(call))
            };
            has("tool.started") && !has("tool.finished")
        };
        let ok = match kind.as_str() {
            "task.settled" | "approval.resolved" => true,
            "tool.finished" => open_call(env.get("call_id").and_then(Value::as_str)),
            _ => false,
        };
        if !ok {
            return Err("turn ended: event dropped");
        }
    }
    let id = format!("{epoch}-{seq}");
    // Core's tap tags run.started (and run.ended) with the run's OWN id; a run's nesting is `parent_run_id`.
    if kind == "run.started" {
        if let Some(own) = env.get("run").and_then(|r| r.get("id")).cloned() {
            env.insert("run_id".into(), own);
        }
    }
    env.insert("id".into(), json!(id));
    env.insert("turn_id".into(), json!(turn_id));
    env.insert(
        "at".into(),
        json!(Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)),
    );
    let bump = |sum: &mut Value, key: &str, by: i64| {
        let n = sum[key].as_i64().unwrap_or(0);
        sum[key] = json!((n + by).max(0));
    };
    match kind.as_str() {
        "model.finished" => {
            bump(&mut t.summary, "model_calls", 1);
            if let Some(n) = env.get("input_tokens").and_then(Value::as_i64) {
                bump(&mut t.summary, "input_tokens", n);
                t.summary["last_input_tokens"] = json!(n);
            }
            if let Some(n) = env.get("output_tokens").and_then(Value::as_i64) {
                bump(&mut t.summary, "output_tokens", n);
            }
        }
        "tool.started" => bump(&mut t.summary, "open_tools", 1),
        "tool.finished" => bump(&mut t.summary, "open_tools", -1),
        "approval.created" => bump(&mut t.summary, "pending_approvals", 1),
        "approval.resolved" => bump(&mut t.summary, "pending_approvals", -1),
        _ => {}
    }
    t.events.push(StoredEvent {
        seq,
        value: Value::Object(env),
        raw,
    });
    g.activity.next_seq += 1;
    let _ = s.activity_events.send(ActEv::Stored { turn_id, seq });
    Ok(id)
}

/// Frees an activity stream slot when the stream is dropped.
struct ActPermit {
    shared: Arc<Shared>,
    user: Uuid,
}

impl Drop for ActPermit {
    fn drop(&mut self) {
        let mut g = self.shared.lock();
        g.activity.stream_total = g.activity.stream_total.saturating_sub(1);
        if let Some(n) = g.activity.streams_by_user.get_mut(&self.user) {
            *n -= 1;
            if *n == 0 {
                g.activity.streams_by_user.remove(&self.user);
            }
        }
    }
}

/// A frame to send: control frames have no id.
struct Out {
    id: Option<String>,
    name: String,
    data: String,
}

impl Out {
    fn control(name: &str, data: Value) -> Out {
        Out {
            id: None,
            name: name.into(),
            data: data.to_string(),
        }
    }

    fn event(self) -> Event {
        let e = Event::default().event(self.name).data(self.data);
        match self.id {
            Some(id) => e.id(id),
            None => e,
        }
    }
}

/// The `snapshot` frame; its id is the newest seq it reflects.
fn snapshot(g: &Inner, me: Uuid, only: Option<Uuid>) -> Out {
    let items: Vec<Value> = visible(g, me, only)
        .into_iter()
        .map(|(t, l)| project_summary(t, l))
        .collect();
    Out {
        id: Some(format!("{}-{}", g.activity.epoch, g.activity.next_seq - 1)),
        name: "snapshot".into(),
        data: json!({"epoch": g.activity.epoch, "items": items}).to_string(),
    }
}

fn stored_out(t: &ActTurn, me: Uuid, level: &str, e: &StoredEvent) -> Out {
    let v = project_event(t, me, level, &e.value);
    Out {
        id: v["id"].as_str().map(str::to_string),
        name: v["kind"].as_str().unwrap_or("message").to_string(),
        data: e.raw.clone().unwrap_or_else(|| v.to_string()),
    }
}

/// `<epoch>-<decimal seq>`, split at the last `-`, as core does.
fn parse_last_id(h: &str) -> Option<(&str, u64)> {
    let (epoch, seq) = h.rsplit_once('-')?;
    let seq: u64 = seq.parse().ok()?;
    (!epoch.is_empty()).then_some((epoch, seq))
}

pub async fn events(State(s): S, headers: HeaderMap, RawQuery(q): RawQuery) -> Response {
    let enabled = {
        let mut g = s.lock();
        g.activity.stream_requests += 1;
        g.activity.enabled
    };
    if !enabled {
        return disabled();
    }
    // An unparsable `turn` behaves like an unknown one: an empty snapshot, no leak.
    let turn_param = {
        let g = s.lock();
        if let Err(r) = approver(&g, &headers) {
            return r;
        }
        match strict_query(q.as_deref(), &["turn"]) {
            Ok(q) => param(&q, "turn").map(str::to_string),
            Err(r) => return r,
        }
    };
    let only = turn_param
        .as_deref()
        .map(|t| t.parse::<Uuid>().unwrap_or(Uuid::nil()));
    let last_id = headers
        .get("last-event-id")
        .map(|v| v.to_str().map(str::to_string).unwrap_or_default());

    let (me, keepalive, mut rx, initial, mut high, permit) = {
        let mut g = s.lock();
        let me = match approver(&g, &headers) {
            Ok(me) => me,
            Err(r) => return r,
        };
        let mine = g.activity.streams_by_user.get(&me).copied().unwrap_or(0);
        if mine >= g.activity.stream_cap {
            return too_many_streams("activity");
        }
        g.activity.streams_by_user.insert(me, mine + 1);
        g.activity.stream_total += 1;
        let permit = ActPermit {
            shared: s.clone(),
            user: me,
        };
        // Subscribed under the lock that also reads the state, so no event is missed or doubled.
        let rx = s.activity_events.subscribe();
        let newest = g.activity.next_seq - 1;
        let mut initial: Vec<Out> = vec![];
        let reset = |reason: &str| Out::control("reset", json!({"reason": reason}));
        let mut replay_after = None;
        match last_id.as_deref().map(|h| (h, parse_last_id(h))) {
            None => {}
            Some((_, None)) => initial.push(reset("unknown_id")),
            Some((_, Some((epoch, _)))) if epoch != g.activity.epoch => {
                initial.push(reset("restart"))
            }
            Some((_, Some((_, seq)))) if seq > newest => initial.push(reset("unknown_id")),
            Some((_, Some((_, seq)))) if seq + 1 < g.activity.replay_floor => {
                initial.push(reset("expired"))
            }
            Some((_, Some((_, seq)))) => replay_after = Some(seq),
        }
        match replay_after {
            None => initial.push(snapshot(&g, me, only)),
            Some(after) => {
                let mut keyed: Vec<(u64, Out)> = vec![];
                for (t, level) in visible(&g, me, only) {
                    for e in t.events.iter().filter(|e| e.seq > after) {
                        keyed.push((e.seq, stored_out(t, me, level, e)));
                    }
                }
                keyed.sort_by_key(|(seq, _)| *seq);
                initial.extend(keyed.into_iter().map(|(_, o)| o));
            }
        }
        (me, g.keepalive, rx, initial, newest, permit)
    };
    let token = bearer(&headers).unwrap_or_default();
    let shared = s.clone();
    let shutdown = s.shutdown.clone();
    let stream = async_stream::stream! {
        let _permit = permit;
        for o in initial {
            yield Ok::<_, Infallible>(o.event());
        }
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + keepalive, keepalive);
        loop {
            let mut out: Vec<Out> = vec![];
            let mut stop = false;
            tokio::select! {
                _ = shutdown.cancelled() => break,
                ev = rx.recv() => match ev {
                    Ok(ActEv::Stored { turn_id, seq }) => {
                        if seq > high && only.is_none_or(|o| o == turn_id) {
                            let g = shared.lock();
                            if let Some(t) = g.activity.turns.iter().find(|t| t.id == turn_id) {
                                if let (Some(level), Some(e)) = (level_of(t, me), t.events.iter().find(|e| e.seq == seq)) {
                                    out.push(stored_out(t, me, level, e));
                                }
                            }
                        }
                        high = high.max(seq);
                    }
                    Ok(ActEv::Control { turn_id, name, id, data, viewers }) => {
                        if viewers.contains(&me) && only.is_none_or(|o| o == turn_id) {
                            out.push(Out { id: Some(id), name: name.into(), data: data.to_string() });
                        }
                    }
                    Ok(ActEv::Reset(reason)) => {
                        out.push(Out::control("reset", json!({"reason": reason})));
                        let g = shared.lock();
                        high = g.activity.next_seq - 1;
                        out.push(snapshot(&g, me, only));
                    }
                    Ok(ActEv::Close) | Err(RecvError::Closed) => stop = true,
                    Err(RecvError::Lagged(_)) => {
                        out.push(Out::control("reset", json!({"reason": "lagged"})));
                        let g = shared.lock();
                        high = g.activity.next_seq - 1;
                        out.push(snapshot(&g, me, only));
                    }
                },
                _ = tick.tick() => {
                    // The credential is re-checked at every keepalive.
                    if shared.lock().user_for_token(&token).is_none() {
                        yield Ok(Out::control("session_expired", json!({})).event());
                        break;
                    }
                    yield Ok(Event::default().comment("keepalive"));
                }
            }
            for o in out {
                yield Ok(o.event());
            }
            if stop {
                break;
            }
        }
    };
    Sse::new(stream).into_response()
}

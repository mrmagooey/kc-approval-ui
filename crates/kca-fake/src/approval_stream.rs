//! The approvals event streams (owner `/v1/approval-events` and delegated `/v1/delegated/approval-events`) on core's one stream
//! protocol (`docs/ADMIN-API.md` "Streams"): the first frame of a fresh stream is `snapshot`; every data frame carries
//! `id: <epoch>-<seq>`; `Last-Event-ID` resumes from the journal's ring, else `reset {reason}` and a `snapshot` and the stream
//! STAYS OPEN (so does a lag); `session_expired {}` precedes a close caused by the credential ending; `: keepalive` every keepalive
//! interval, which also re-checks the credential.

use std::convert::Infallible;
use std::sync::Arc;

use axum::http::HeaderMap;
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use serde_json::{json, Value};
use tokio::sync::broadcast::error::RecvError;

use crate::admin::bearer;
use crate::state::{ev_seq, Ev, Inner, Shared, Start};

/// The frame object an event has for this reader, or `None` when the reader may not see it. Called with the state locked.
pub type Project = Box<dyn Fn(&Inner, &Ev) -> Option<Value> + Send + Sync>;
/// The pending approvals this reader sees. Called with the state locked.
pub type Snapshot = Box<dyn Fn(&Inner) -> Vec<Value> + Send + Sync>;

pub fn data_frame(id: &str, name: &str, data: &Value) -> Event {
    Event::default().id(id).event(name).data(data.to_string())
}

pub fn control_frame(name: &str, data: &Value) -> Event {
    Event::default().event(name).data(data.to_string())
}

fn event_name(ev: &Ev) -> &'static str {
    match ev {
        Ev::Created { .. } => "approval.created",
        _ => "approval.resolved",
    }
}

/// The raw `Last-Event-ID` (an unreadable one is as good as an unknown one).
pub fn last_event_id(headers: &HeaderMap) -> Option<String> {
    headers
        .get("last-event-id")
        .map(|v| v.to_str().unwrap_or("?").to_string())
}

fn snapshot_frame(g: &Inner, snap: &Snapshot) -> (Event, u64) {
    let head = g.approvals_journal.seq;
    let items = snap(g);
    (
        data_frame(
            &g.approvals_journal.id(head),
            "snapshot",
            &json!({"items": items}),
        ),
        head,
    )
}

/// Serves one stream. `permit` is held for the stream's life (it frees a cap slot).
pub fn serve<P: Send + 'static>(
    s: Arc<Shared>,
    headers: &HeaderMap,
    permit: P,
    snapshot: Snapshot,
    project: Project,
    replay_limit: usize,
) -> Response {
    let last = last_event_id(headers);
    let token = bearer(headers).unwrap_or_default();
    // Subscribed under the lock that also reads the state, so no event is missed or doubled.
    let (keepalive, mut rx, initial, mut high) = {
        let g = s.lock();
        let rx = s.events.subscribe();
        let head = g.approvals_journal.seq;
        let mut initial: Vec<Event> = vec![];
        let mut high = head;
        match g.approvals_journal.decide(last.as_deref()) {
            Start::Fresh => {
                initial.push(snapshot_frame(&g, &snapshot).0);
            }
            Start::Reset(reason) => {
                initial.push(control_frame("reset", &json!({"reason": reason})));
                initial.push(snapshot_frame(&g, &snapshot).0);
            }
            Start::Replay(events) => {
                for ev in &events {
                    if let (Some(seq), Some(v)) = (ev_seq(ev), project(&g, ev)) {
                        initial.push(data_frame(&g.approvals_journal.id(seq), event_name(ev), &v));
                    }
                }
                // Core's delegated stream answers a replay of more than 256 relevant events with `reset expired` and a snapshot.
                if initial.len() > replay_limit {
                    initial.clear();
                    initial.push(control_frame("reset", &json!({"reason": "expired"})));
                    initial.push(snapshot_frame(&g, &snapshot).0);
                }
                high = head;
            }
        }
        (g.keepalive, rx, initial, high)
    };
    let shared = s.clone();
    let shutdown = s.shutdown.clone();
    let stream = async_stream::stream! {
        let _permit = permit;
        for f in initial {
            yield Ok::<_, Infallible>(f);
        }
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + keepalive, keepalive);
        loop {
            let mut reset: Option<&'static str> = None;
            tokio::select! {
                _ = shutdown.cancelled() => break,
                ev = rx.recv() => match ev {
                    Ok(e @ (Ev::Created { .. } | Ev::Resolved { .. })) => {
                        let seq = ev_seq(&e).unwrap_or(0);
                        if seq <= high { continue; }
                        high = seq;
                        let frame = {
                            let g = shared.lock();
                            project(&g, &e).map(|v| data_frame(&g.approvals_journal.id(seq), event_name(&e), &v))
                        };
                        if let Some(f) = frame { yield Ok(f); }
                    }
                    Ok(Ev::Reset(r)) => reset = Some(r),
                    Err(RecvError::Lagged(_)) => reset = Some("lagged"),
                    Ok(Ev::Close) | Err(RecvError::Closed) => break,
                },
                _ = tick.tick() => {
                    // The credential is re-checked at every keepalive.
                    let ok = shared.lock().user_for_token(&token).is_some();
                    if !ok {
                        yield Ok(control_frame("session_expired", &json!({})));
                        break;
                    }
                    yield Ok(Event::default().comment("keepalive"));
                }
            }
            if let Some(r) = reset {
                // The stream stays open: `reset`, then a snapshot of the state now.
                yield Ok(control_frame("reset", &json!({"reason": r})));
                let (f, head) = {
                    let g = shared.lock();
                    snapshot_frame(&g, &snapshot)
                };
                high = head;
                yield Ok(f);
            }
        }
    };
    Sse::new(stream).into_response()
}

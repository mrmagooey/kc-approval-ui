//! The activity view's BFF routes (spec 4.1, 4.2): two whitelisting JSON pass-throughs and one
//! per-tab event-stream relay over kubeclaw-core's activity API. Bodies, queries and event data
//! are never logged.

use std::convert::Infallible;
use std::time::Duration;

use axum::extract::{Path, RawQuery, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use futures::StreamExt;
use serde_json::Value;
use tokio::time::Instant;
use uuid::Uuid;

use crate::api::{forbidden, proxied, stream_request_ok};
use crate::auth::AuthedSession;
use crate::errors::ApiError;
use crate::http::AppState;
use crate::hub::{ended, sse};
use crate::upstream::{StreamItem, UpstreamError};

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/activity/turns", get(turns))
        .route("/api/activity/turns/:turn_id", get(turn))
        .route("/api/activity/events", get(events))
}

/// The event kinds core stores (and numbers): only these may carry an `id:`.
pub(crate) const STORED: [&str; 12] = [
    "turn.started",
    "turn.ended",
    "model.started",
    "model.finished",
    "tool.started",
    "tool.finished",
    "approval.pending",
    "approval.resolved",
    "run.started",
    "run.ended",
    "task.started",
    "task.settled",
];

/// Every event name the relay forwards: the stored kinds and the control events. Anything else is
/// dropped.
pub(crate) const RELAYED: [&str; 17] = [
    "turn.started",
    "turn.ended",
    "model.started",
    "model.finished",
    "tool.started",
    "tool.finished",
    "approval.pending",
    "approval.resolved",
    "run.started",
    "run.ended",
    "task.started",
    "task.settled",
    "snapshot",
    "reset",
    "dropped",
    "turn.evicted",
    "session_expired",
];

/// One relayed event's `data` may not exceed this.
const MAX_EVENT_DATA: usize = 1024 * 1024;

fn not_found() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "not_found", "no such turn")
}

/// The first value of `key`, if any (duplicates are ignored).
fn first<'a>(pairs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    pairs
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

fn pairs(raw: Option<&str>) -> Vec<(String, String)> {
    url::form_urlencoded::parse(raw.unwrap_or("").as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

/// `conversation` (a UUID, else 400), `limit` (1..=500, else dropped) and `cursor` (opaque, at most 1024 bytes, else dropped), each once, re-encoded.
pub(crate) fn turns_query(raw: Option<&str>) -> Result<String, ApiError> {
    let p = pairs(raw);
    let mut out = url::form_urlencoded::Serializer::new(String::new());
    if let Some(c) = first(&p, "conversation") {
        let id = c.parse::<Uuid>().map_err(|_| {
            ApiError::new(
                StatusCode::BAD_REQUEST,
                "invalid_conversation",
                "conversation must be a UUID",
            )
        })?;
        out.append_pair("conversation", &id.to_string());
    }
    if let Some(n) = first(&p, "limit")
        .and_then(|l| l.parse::<u32>().ok())
        .filter(|n| (1..=500).contains(n))
    {
        out.append_pair("limit", &n.to_string());
    }
    if let Some(c) = first(&p, "cursor").filter(|c| !c.is_empty() && c.len() <= 1024) {
        out.append_pair("cursor", c);
    }
    Ok(out.finish())
}

/// `turn=<uuid>` when given (a bad one is a 404 with no upstream request), else no query.
pub(crate) fn events_query(raw: Option<&str>) -> Result<Option<String>, ApiError> {
    let p = pairs(raw);
    match first(&p, "turn") {
        None => Ok(None),
        Some(t) => {
            let id = t.parse::<Uuid>().map_err(|_| not_found())?;
            Ok(Some(format!("turn={id}")))
        }
    }
}

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

/// The `Last-Event-ID` to forward: exactly one header of at most 64 bytes of `[0-9A-Za-z-]`.
pub(crate) fn last_event_id(headers: &HeaderMap) -> Option<String> {
    let mut all = headers.get_all("last-event-id").iter();
    let (v, None) = (all.next()?, all.next()) else {
        return None;
    };
    let v = v.to_str().ok()?;
    valid_id(v).then(|| v.to_string())
}

/// The `id:` to relay: only stored kinds carry one (the parser's id is sticky, so a control
/// event would otherwise inherit the previous event's), and only when it is well formed.
#[cfg(test)]
pub(crate) fn relay_id(name: &str, id: Option<&str>) -> Option<String> {
    relay_id_in(&STORED, name, id)
}

/// `relay_id` for a stream with its own set of stored (numbered) kinds; a stream with none carries no `id:` at all.
pub(crate) fn relay_id_in(stored: &[&str], name: &str, id: Option<&str>) -> Option<String> {
    let id = id?;
    (stored.contains(&name) && valid_id(id)).then(|| id.to_string())
}

async fn turns(State(st): State<AppState>, s: AuthedSession, RawQuery(q): RawQuery) -> Response {
    let q = match turns_query(q.as_deref()) {
        Ok(q) => q,
        Err(e) => return e.into_response(),
    };
    let path = if q.is_empty() {
        "/v1/activity/turns".to_string()
    } else {
        format!("/v1/activity/turns?{q}")
    };
    let r = st.upstream.get_json(&s.session.token, &path).await;
    proxied(&st, &s, r)
}

async fn turn(State(st): State<AppState>, s: AuthedSession, Path(id): Path<String>) -> Response {
    let Ok(id) = id.parse::<Uuid>() else {
        return not_found().into_response();
    };
    let r = st
        .upstream
        .get_json(&s.session.token, &format!("/v1/activity/turns/{id}"))
        .await;
    proxied(&st, &s, r)
}

/// An event with an optional `id:` line. `data` is the relayed text; text with a line break is
/// sent compacted so it stays one line.
fn event(name: &str, data: &str, parsed: &Value, id: Option<&str>) -> Event {
    let e = if data.contains(['\r', '\n']) {
        sse(name, &parsed.to_string())
    } else {
        sse(name, data)
    };
    match id {
        Some(id) => e.id(id),
        None => e,
    }
}

async fn events(
    State(st): State<AppState>,
    s: AuthedSession,
    RawQuery(q): RawQuery,
    headers: HeaderMap,
) -> Response {
    if !stream_request_ok(&headers) {
        return forbidden().into_response();
    }
    let q = match events_query(q.as_deref()) {
        Ok(q) => q,
        Err(e) => return e.into_response(),
    };
    let path = match q {
        Some(q) => format!("/v1/activity/events?{q}"),
        None => "/v1/activity/events".to_string(),
    };
    relay(
        &st,
        &s,
        &path,
        last_event_id(&headers).as_deref(),
        &RELAYED,
        &STORED,
    )
    .await
}

/// Relays the upstream event stream at `path` to one browser tab: only the events named in `relayed` are forwarded (an unknown
/// name is dropped), and only the `stored` kinds may carry an `id:`. The tab ends with the session, the idle watchdog or a
/// shutdown, and a 401 from upstream ends the session. Shared by the activity and the delegated approvals streams.
pub(crate) async fn relay(
    st: &AppState,
    s: &AuthedSession,
    path: &str,
    last: Option<&str>,
    relayed: &'static [&'static str],
    stored: &'static [&'static str],
) -> Response {
    let cfg = st.stream_cfg.clone();
    let connect = tokio::time::timeout(
        cfg.header_timeout,
        st.upstream.events_raw_at(&s.session.token, path, last),
    )
    .await;
    let mut up = match connect {
        Ok(Ok(up)) => up,
        Ok(Err(UpstreamError::Unauthorized)) => {
            st.sessions.remove(&s.id);
            return ApiError::session_expired().into_response();
        }
        Ok(Err(UpstreamError::Status(status, body))) => {
            return ApiError::from_upstream(status, &body).into_response();
        }
        _ => return ApiError::upstream_unavailable().into_response(),
    };
    let sessions = st.sessions.clone();
    let id = s.id.clone();
    let mut end = sessions.subscribe_end(&id);
    let shutdown = st.shutdown.clone();
    let (idle, keepalive): (Duration, Duration) = (cfg.idle_timeout, cfg.keepalive);
    let body = async_stream::stream! {
        yield Ok::<_, Infallible>(Event::default().comment("connected"));
        let mut tick = tokio::time::interval_at(Instant::now() + keepalive, keepalive);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut last_seen = Instant::now();
        loop {
            tokio::select! {
                biased;
                _ = shutdown.cancelled() => break,
                _ = ended(&mut end) => {
                    yield Ok(sse("session_expired", "{}"));
                    break;
                }
                _ = tokio::time::sleep_until(last_seen + idle) => break,
                item = up.next() => match item {
                    None => break,
                    Some(StreamItem::Activity) => last_seen = Instant::now(),
                    Some(StreamItem::Event(e)) => {
                        last_seen = Instant::now();
                        if !relayed.contains(&e.event.as_str()) {
                            continue;
                        }
                        if e.data.len() > MAX_EVENT_DATA {
                            break;
                        }
                        let Ok(parsed) = serde_json::from_str::<Value>(&e.data) else {
                            break;
                        };
                        if e.event == "session_expired" {
                            sessions.remove(&id);
                            yield Ok(sse("session_expired", "{}"));
                            break;
                        }
                        let rid = relay_id_in(stored, &e.event, e.id.as_deref());
                        yield Ok(event(&e.event, &e.data, &parsed, rid.as_deref()));
                    }
                },
                _ = tick.tick() => {
                    if sessions.get(&id).is_none() {
                        yield Ok(sse("session_expired", "{}"));
                        break;
                    }
                    yield Ok(Event::default().comment("keepalive"));
                }
            }
        }
    };
    let mut r = Sse::new(body).into_response();
    let h = r.headers_mut();
    h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    h.insert("x-accel-buffering", HeaderValue::from_static("no"));
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    const U: &str = "0A1B2C3D-0000-4000-8000-0123456789AB";
    const L: &str = "0a1b2c3d-0000-4000-8000-0123456789ab";

    #[test]
    fn turns_query_whitelists_reencodes_and_validates() {
        assert_eq!(turns_query(None).unwrap(), "");
        assert_eq!(turns_query(Some("evil=1")).unwrap(), "");
        assert_eq!(
            turns_query(Some(&format!("limit=5&conversation={U}&limit=9"))).unwrap(),
            format!("conversation={L}&limit=5")
        );
        for bad in ["limit=0", "limit=501", "limit=x"] {
            assert_eq!(turns_query(Some(bad)).unwrap(), "", "{bad}");
        }
        assert_eq!(turns_query(Some("limit=500")).unwrap(), "limit=500");
        assert_eq!(
            turns_query(Some("cursor=a+b%26c&cursor=x&limit=3")).unwrap(),
            "limit=3&cursor=a+b%26c"
        );
        assert_eq!(turns_query(Some("cursor=")).unwrap(), "");
        let e = turns_query(Some("conversation=zz")).unwrap_err();
        assert_eq!(e.status, StatusCode::BAD_REQUEST);
        assert_eq!(e.code, "invalid_conversation");
    }

    #[test]
    fn events_query_requires_uuid() {
        let e = events_query(Some("turn=zz")).unwrap_err();
        assert_eq!(
            (e.status, e.code.as_str()),
            (StatusCode::NOT_FOUND, "not_found")
        );
        assert_eq!(events_query(None).unwrap(), None);
        assert_eq!(events_query(Some("x=1")).unwrap(), None);
        assert_eq!(
            events_query(Some(&format!("turn={U}&turn=zz"))).unwrap(),
            Some(format!("turn={L}"))
        );
    }

    fn headers(vals: &[&[u8]]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for v in vals {
            h.append("last-event-id", HeaderValue::from_bytes(v).unwrap());
        }
        h
    }

    #[test]
    fn last_event_id_accepts_one_short_token() {
        assert_eq!(last_event_id(&HeaderMap::new()), None);
        assert_eq!(last_event_id(&headers(&[b"ab12-9", b"ab12-9"])), None);
        assert_eq!(last_event_id(&headers(&[&[b'a'; 65]])), None);
        assert_eq!(
            last_event_id(&headers(&[&[b'a'; 64]])),
            Some("a".repeat(64))
        );
        assert_eq!(last_event_id(&headers(&[b"ab12-9"])), Some("ab12-9".into()));
        assert_eq!(last_event_id(&headers(&[b"a b"])), None);
        assert_eq!(last_event_id(&headers(&[b"a\t"])), None);
        assert_eq!(last_event_id(&headers(&["é-1".as_bytes()])), None);
        assert_eq!(last_event_id(&headers(&[b""])), None);
    }

    #[test]
    fn relay_id_only_for_stored_kinds() {
        for n in [
            "snapshot",
            "reset",
            "dropped",
            "turn.evicted",
            "session_expired",
        ] {
            assert_eq!(relay_id(n, Some("ab-1")), None, "{n}");
        }
        for n in STORED {
            assert_eq!(relay_id(n, Some("ab12-7")), Some("ab12-7".into()), "{n}");
        }
        assert_eq!(relay_id("tool.started", Some("a b")), None);
        assert_eq!(relay_id("tool.started", Some("")), None);
        assert_eq!(relay_id("tool.started", None), None);
        assert_eq!(RELAYED.len(), 17);
        assert!(STORED.iter().all(|n| RELAYED.contains(n)));
    }
}

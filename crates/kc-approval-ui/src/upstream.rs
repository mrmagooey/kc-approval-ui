//! The typed client for kubeclaw's coordinator admin API. Upstream errors are logged with
//! `reqwest::Error::without_url()`; tokens, bodies and query strings are never logged.

use std::time::Duration;

use bytes::{Bytes, BytesMut};
use futures::stream::BoxStream;
use futures::StreamExt;
use reqwest::StatusCode;
use serde::Deserialize;
use uuid::Uuid;

use crate::config::Config;
use crate::permissions;
use crate::secret::SecretString;
use crate::session::SessionMeta;

pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// How long an idle pooled connection to the coordinator is kept. The coordinator's admin listener closes a
/// keep-alive connection that sends no request for 10 s (its header read timeout), and a request written just as
/// that close arrives fails with "connection closed before message completed" (a 502 on sign-in). Retiring idle
/// connections well before that leaves no such race; a port-forward in between widens it.
pub const POOL_IDLE_TIMEOUT: Duration = Duration::from_secs(4);
pub const TOTAL_TIMEOUT: Duration = Duration::from_secs(35);
/// Upstream bodies larger than this are treated as an unavailable upstream.
const MAX_BODY: usize = 4 * 1024 * 1024;
/// One SSE line or event larger than this ends the stream.
const MAX_SSE_BUFFER: usize = 1024 * 1024;
const DEFAULT_RETRY_AFTER: Duration = Duration::from_secs(60);
const MAX_RETRY_AFTER: Duration = Duration::from_secs(24 * 3600);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UpstreamError {
    /// 401: bad credentials, or an unknown, expired or revoked token.
    Unauthorized,
    /// 429 `login_throttled`.
    Throttled { retry_after: Duration },
    /// 501 `admin_oidc_disabled`.
    OidcDisabled,
    /// Any other unexpected status.
    Status(StatusCode, Bytes),
    /// Network failure, timeout or an unreadable response.
    Unavailable,
}

impl std::fmt::Display for UpstreamError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            UpstreamError::Unauthorized => f.write_str("unauthorized"),
            UpstreamError::Throttled { .. } => f.write_str("throttled"),
            UpstreamError::OidcDisabled => f.write_str("oidc disabled"),
            UpstreamError::Status(s, _) => write!(f, "unexpected status {s}"),
            UpstreamError::Unavailable => f.write_str("unavailable"),
        }
    }
}

impl std::error::Error for UpstreamError {}

/// The coordinator's session object (`GET /v1/session`, and the `session` member of the login response), reduced to what
/// the ui uses. Only the user is required; every other member may be missing (an unknown value is `None`, never a guess).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionInfo {
    pub user_id: Uuid,
    pub username: String,
    /// When the credential stops working, unix milliseconds. `None` when absent, `null` or not an RFC 3339 instant.
    pub expires_at_ms: Option<i64>,
    pub meta: SessionMeta,
}

impl SessionInfo {
    /// `None` when the user is missing or malformed.
    pub fn from_value(v: &serde_json::Value) -> Option<SessionInfo> {
        let user = v.get("user")?;
        let user_id = user.get("id")?.as_str()?.parse().ok()?;
        let username = user.get("username")?.as_str()?.to_string();
        let expires_at_ms = v
            .get("expires_at")
            .and_then(|e| e.as_str())
            .and_then(|e| chrono::DateTime::parse_from_rfc3339(e).ok())
            .map(|d| d.timestamp_millis());
        let grants = permissions::parse(v.get("permissions"));
        let is_operator = v
            .get("is_operator")
            .and_then(|b| b.as_bool())
            .or_else(|| grants.as_deref().map(permissions::is_operator));
        let can_on = |verb, resource: &str| {
            grants
                .as_deref()
                .map(|g| permissions::allows(g, verb, resource))
        };
        let can = |verb| can_on(verb, "admin:tools");
        // The booleans only; a client ignores the keys it does not know.
        let features = v
            .get("features")
            .and_then(|f| f.as_object())
            .map(|f| {
                f.iter()
                    .filter_map(|(k, b)| Some((k.clone(), b.as_bool()?)))
                    .collect()
            })
            .unwrap_or_default();
        Some(SessionInfo {
            user_id,
            username,
            expires_at_ms,
            meta: SessionMeta {
                is_operator,
                can_read_tools: can(permissions::Verb::Read),
                can_edit_tools: can(permissions::Verb::Admin),
                can_read_tasks: can_on(permissions::Verb::Read, "admin:tasks"),
                can_read_agent_runs: can_on(permissions::Verb::Read, "admin:agent_runs"),
                features,
                version: v
                    .get("version")
                    .and_then(|x| x.as_str())
                    .map(str::to_string),
            },
        })
    }
}

/// A successful login: the bearer token and the session object that came with it (`None` when it was missing or
/// unreadable, and the caller then asks `GET /v1/session`).
#[derive(Debug)]
pub struct Login {
    pub token: SecretString,
    pub info: Option<SessionInfo>,
}

/// One server-sent event as the upstream stream delivers it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SseEvent {
    /// The `event:` field, `message` when absent.
    pub event: String,
    pub data: String,
    pub id: Option<String>,
}

/// What the raw event stream yields: every received chunk counts as `Activity` (keepalive
/// comments included), so a caller can run an idle watchdog; completed events follow it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StreamItem {
    Activity,
    Event(SseEvent),
}

/// Core's owner approvals event stream.
pub const APPROVAL_EVENTS_PATH: &str = "/v1/approval-events";

#[derive(Clone)]
pub struct Upstream {
    base: String,
    http: reqwest::Client,
}

fn log_err(op: &str, e: reqwest::Error) -> UpstreamError {
    // The source chain tells a refused connect from a reset or a half-closed pooled connection.
    let e = e.without_url();
    let mut chain = e.to_string();
    let mut src = std::error::Error::source(&e);
    while let Some(s) = src {
        chain.push_str(": ");
        chain.push_str(&s.to_string());
        src = s.source();
    }
    tracing::warn!(op, error = %chain, connect = e.is_connect(), timeout = e.is_timeout(), "upstream request failed");
    UpstreamError::Unavailable
}

impl Upstream {
    pub fn new(config: &Config) -> Result<Upstream, String> {
        Self::with_pool_idle_timeout(config, POOL_IDLE_TIMEOUT)
    }

    pub fn with_pool_idle_timeout(config: &Config, idle: Duration) -> Result<Upstream, String> {
        let mut b = reqwest::Client::builder()
            .pool_idle_timeout(idle)
            .connect_timeout(CONNECT_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none());
        if let Some(path) = &config.coordinator_ca {
            let pem = std::fs::read(path)
                .map_err(|e| format!("KCA_COORDINATOR_CA_FILE cannot be read: {}", e.kind()))?;
            let certs = reqwest::Certificate::from_pem_bundle(&pem).map_err(|_| {
                "KCA_COORDINATOR_CA_FILE is not a valid PEM certificate".to_string()
            })?;
            if certs.is_empty() {
                return Err("KCA_COORDINATOR_CA_FILE contains no certificate".into());
            }
            for c in certs {
                b = b.add_root_certificate(c);
            }
        }
        let http = b
            .build()
            .map_err(|e| format!("cannot build the upstream client: {}", e.without_url()))?;
        Ok(Upstream {
            base: config
                .coordinator_admin_url
                .as_str()
                .trim_end_matches('/')
                .to_string(),
            http,
        })
    }

    /// The full URL for a path. A path that does not start with `/` could change the host of the
    /// URL (`@evil`, `.evil`), so it is refused and the bearer token can never leave the coordinator.
    fn url(&self, path: &str) -> Result<String, UpstreamError> {
        if !path.starts_with('/') {
            tracing::warn!("refused an upstream path that does not start with /");
            return Err(UpstreamError::Unavailable);
        }
        Ok(format!("{}{}", self.base, path))
    }

    fn req(
        &self,
        method: reqwest::Method,
        path: &str,
        token: &SecretString,
    ) -> Result<reqwest::RequestBuilder, UpstreamError> {
        Ok(self
            .http
            .request(method, self.url(path)?)
            .bearer_auth(token.expose())
            .timeout(TOTAL_TIMEOUT))
    }

    async fn authenticate(
        &self,
        op: &str,
        body: serde_json::Value,
    ) -> Result<Login, UpstreamError> {
        let resp = self
            .http
            .post(self.url("/v1/session")?)
            .timeout(TOTAL_TIMEOUT)
            .json(&body)
            .send()
            .await
            .map_err(|e| log_err(op, e))?;
        let status = resp.status();
        let retry_after = parse_retry_after(&resp);
        let bytes = read_capped(resp, op).await?;
        match status {
            StatusCode::CREATED => {
                #[derive(Deserialize)]
                struct T {
                    token: String,
                    session: Option<serde_json::Value>,
                }
                match serde_json::from_slice::<T>(&bytes) {
                    Ok(t) if !t.token.is_empty() => Ok(Login {
                        token: SecretString::new(t.token),
                        info: t.session.as_ref().and_then(SessionInfo::from_value),
                    }),
                    _ => Err(UpstreamError::Unavailable),
                }
            }
            StatusCode::UNAUTHORIZED => Err(UpstreamError::Unauthorized),
            StatusCode::TOO_MANY_REQUESTS => Err(UpstreamError::Throttled { retry_after }),
            StatusCode::NOT_IMPLEMENTED
                if error_code(&bytes).as_deref() == Some("admin_oidc_disabled") =>
            {
                Err(UpstreamError::OidcDisabled)
            }
            s => Err(UpstreamError::Status(s, bytes)),
        }
    }

    pub async fn authenticate_local(
        &self,
        user: &str,
        password: &SecretString,
    ) -> Result<Login, UpstreamError> {
        self.authenticate(
            "authenticate_local",
            serde_json::json!({"type": "local", "username": user, "password": password.expose()}),
        )
        .await
    }

    pub async fn authenticate_oidc(&self, id_token: &SecretString) -> Result<Login, UpstreamError> {
        self.authenticate(
            "authenticate_oidc",
            serde_json::json!({"type": "oidc", "id_token": id_token.expose()}),
        )
        .await
    }

    /// `GET /v1/session`: who the token is, until when it lives and what it may do.
    pub async fn session(&self, token: &SecretString) -> Result<SessionInfo, UpstreamError> {
        let (status, body) = self.get_json(token, "/v1/session").await?;
        match status {
            StatusCode::OK => serde_json::from_slice::<serde_json::Value>(&body)
                .ok()
                .and_then(|v| SessionInfo::from_value(&v))
                .ok_or(UpstreamError::Unavailable),
            StatusCode::UNAUTHORIZED => Err(UpstreamError::Unauthorized),
            s => Err(UpstreamError::Status(s, body)),
        }
    }

    /// Revokes the token upstream. Best effort: failures are logged and otherwise ignored.
    pub async fn logout(&self, token: &SecretString) {
        let Ok(req) = self.req(reqwest::Method::DELETE, "/v1/session", token) else {
            return;
        };
        match req.send().await {
            Ok(r) if r.status().is_success() || r.status() == StatusCode::UNAUTHORIZED => {}
            Ok(r) => tracing::warn!(status = %r.status(), "upstream logout refused"),
            Err(e) => {
                log_err("logout", e);
            }
        }
    }

    /// `path_and_query` must already be percent-encoded. Any upstream status is `Ok`; only a
    /// network failure or an unreadable response is an error (`Unavailable`).
    pub async fn get_json(
        &self,
        token: &SecretString,
        path_and_query: &str,
    ) -> Result<(StatusCode, Bytes), UpstreamError> {
        let resp = self
            .req(reqwest::Method::GET, path_and_query, token)?
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(|e| log_err("get", e))?;
        let status = resp.status();
        Ok((status, read_capped(resp, "get").await?))
    }

    /// Like `get_json`, for a POST with a JSON body.
    pub async fn post_json(
        &self,
        token: &SecretString,
        path: &str,
        body: &serde_json::Value,
    ) -> Result<(StatusCode, Bytes), UpstreamError> {
        let resp = self
            .req(reqwest::Method::POST, path, token)?
            .header(reqwest::header::ACCEPT, "application/json")
            .json(body)
            .send()
            .await
            .map_err(|e| log_err("post", e))?;
        let status = resp.status();
        Ok((status, read_capped(resp, "post").await?))
    }

    /// Like `post_json`, for a PUT.
    pub async fn put_json(
        &self,
        token: &SecretString,
        path: &str,
        body: &serde_json::Value,
    ) -> Result<(StatusCode, Bytes), UpstreamError> {
        let resp = self
            .req(reqwest::Method::PUT, path, token)?
            .header(reqwest::header::ACCEPT, "application/json")
            .json(body)
            .send()
            .await
            .map_err(|e| log_err("put", e))?;
        let status = resp.status();
        Ok((status, read_capped(resp, "put").await?))
    }

    /// Like `get_json`, for a DELETE. An empty 204 body is `Ok(empty)`.
    pub async fn delete(
        &self,
        token: &SecretString,
        path: &str,
    ) -> Result<(StatusCode, Bytes), UpstreamError> {
        let resp = self
            .req(reqwest::Method::DELETE, path, token)?
            .header(reqwest::header::ACCEPT, "application/json")
            .send()
            .await
            .map_err(|e| log_err("delete", e))?;
        let status = resp.status();
        Ok((status, read_capped(resp, "delete").await?))
    }

    /// Opens `GET /v1/approval-events`. Non-200 answers (401, 429 `too_many_streams`, ...) are
    /// errors; the stream ends at EOF, on a transport error or on an oversized event. There is no
    /// total timeout.
    pub async fn events(
        &self,
        token: &SecretString,
    ) -> Result<BoxStream<'static, SseEvent>, UpstreamError> {
        let raw = self.events_raw(token).await?;
        Ok(raw
            .filter_map(|i| async move {
                match i {
                    StreamItem::Event(e) => Some(e),
                    StreamItem::Activity => None,
                }
            })
            .boxed())
    }

    /// `events`, plus an `Activity` item for every chunk of bytes received.
    pub async fn events_raw(
        &self,
        token: &SecretString,
    ) -> Result<BoxStream<'static, StreamItem>, UpstreamError> {
        self.events_raw_at(token, APPROVAL_EVENTS_PATH, None).await
    }

    /// `events_raw` for any event-stream path (with its query), optionally resuming from a
    /// `Last-Event-ID`.
    pub async fn events_raw_at(
        &self,
        token: &SecretString,
        path_and_query: &str,
        last_event_id: Option<&str>,
    ) -> Result<BoxStream<'static, StreamItem>, UpstreamError> {
        let mut req = self
            .http
            .get(self.url(path_and_query)?)
            .bearer_auth(token.expose())
            .header(reqwest::header::ACCEPT, "text/event-stream");
        if let Some(id) = last_event_id {
            req = req.header("last-event-id", id);
        }
        let resp = req.send().await.map_err(|e| log_err("events", e))?;
        let status = resp.status();
        if status != StatusCode::OK {
            let body = read_capped(resp, "events").await?;
            return Err(match status {
                StatusCode::UNAUTHORIZED => UpstreamError::Unauthorized,
                s => UpstreamError::Status(s, body),
            });
        }
        let stream = futures::stream::unfold(
            (
                resp.bytes_stream().boxed(),
                SseParser::default(),
                std::collections::VecDeque::<StreamItem>::new(),
            ),
            |(mut bytes, mut parser, mut queue)| async move {
                loop {
                    if let Some(ev) = queue.pop_front() {
                        return Some((ev, (bytes, parser, queue)));
                    }
                    match bytes.next().await {
                        Some(Ok(chunk)) => match parser.push(&chunk) {
                            Some(events) => {
                                queue.push_back(StreamItem::Activity);
                                queue.extend(events.into_iter().map(StreamItem::Event));
                            }
                            None => {
                                tracing::debug!("upstream event stream ended (oversized input)");
                                return None;
                            }
                        },
                        Some(Err(e)) => {
                            log_err("events", e);
                            tracing::debug!("upstream event stream ended (error)");
                            return None;
                        }
                        None => {
                            tracing::debug!("upstream event stream ended");
                            return None;
                        }
                    }
                }
            },
        );
        Ok(stream.boxed())
    }
}

pub fn error_code(body: &[u8]) -> Option<String> {
    serde_json::from_slice::<serde_json::Value>(body)
        .ok()?
        .get("code")?
        .as_str()
        .map(str::to_owned)
}

fn parse_retry_after(resp: &reqwest::Response) -> Duration {
    resp.headers()
        .get(reqwest::header::RETRY_AFTER)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.trim().parse::<u64>().ok())
        .map(|s| Duration::from_secs(s.max(1)).min(MAX_RETRY_AFTER))
        .unwrap_or(DEFAULT_RETRY_AFTER)
}

pub(crate) async fn read_capped(
    mut resp: reqwest::Response,
    op: &str,
) -> Result<Bytes, UpstreamError> {
    let mut buf = BytesMut::new();
    loop {
        match resp.chunk().await {
            Ok(Some(c)) => {
                if buf.len() + c.len() > MAX_BODY {
                    tracing::warn!(op, "upstream body too large");
                    return Err(UpstreamError::Unavailable);
                }
                buf.extend_from_slice(&c);
            }
            Ok(None) => return Ok(buf.freeze()),
            Err(e) => return Err(log_err(op, e)),
        }
    }
}

/// An incremental `text/event-stream` parser.
#[derive(Default)]
pub struct SseParser {
    buf: Vec<u8>,
    event: Option<String>,
    data: Vec<String>,
    id: Option<String>,
    data_len: usize,
    started: bool,
}

impl SseParser {
    /// Feeds bytes and returns the events completed by them. `None` means the input is malformed
    /// beyond recovery (an oversized line) and the stream should end.
    pub fn push(&mut self, chunk: &[u8]) -> Option<Vec<SseEvent>> {
        self.buf.extend_from_slice(chunk);
        if !self.started {
            // A leading BOM is not part of the first field name.
            if self.buf.len() < 3 && b"\xEF\xBB\xBF".starts_with(&self.buf) {
                return Some(Vec::new());
            }
            self.started = true;
            if self.buf.starts_with(b"\xEF\xBB\xBF") {
                self.buf.drain(..3);
            }
        }
        let mut out = Vec::new();
        while let Some(pos) = self.buf.iter().position(|b| *b == b'\n' || *b == b'\r') {
            // A trailing CR may be the first half of CRLF: wait for the next byte.
            if self.buf[pos] == b'\r' && pos + 1 == self.buf.len() {
                break;
            }
            let skip = if self.buf[pos] == b'\r' && self.buf[pos + 1] == b'\n' {
                2
            } else {
                1
            };
            let line: Vec<u8> = self.buf.drain(..pos + skip).take(pos).collect();
            if !self.line(&String::from_utf8_lossy(&line), &mut out) {
                tracing::warn!("upstream event data over the cap; ending the stream");
                return None;
            }
        }
        if self.buf.len() > MAX_SSE_BUFFER {
            return None;
        }
        Some(out)
    }

    /// Handles one line. False when the event's data has outgrown the cap.
    fn line(&mut self, line: &str, out: &mut Vec<SseEvent>) -> bool {
        if line.is_empty() {
            // Only an event with data is dispatched.
            if !self.data.is_empty() {
                let event = self.event.take().filter(|e| !e.is_empty());
                out.push(SseEvent {
                    event: event.unwrap_or_else(|| "message".into()),
                    data: std::mem::take(&mut self.data).join("\n"),
                    id: self.id.clone(),
                });
            }
            self.event = None;
            self.data.clear();
            self.data_len = 0;
            return true;
        }
        if line.starts_with(':') {
            return true;
        }
        let (field, value) = match line.split_once(':') {
            Some((f, v)) => (f, v.strip_prefix(' ').unwrap_or(v)),
            None => (line, ""),
        };
        match field {
            "event" => self.event = Some(value.to_string()),
            "data" => {
                self.data_len += value.len() + 1;
                if self.data_len > MAX_SSE_BUFFER {
                    return false;
                }
                self.data.push(value.to_string());
            }
            "id" => self.id = Some(value.to_string()),
            _ => {}
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(event: &str, data: &str) -> SseEvent {
        SseEvent {
            event: event.into(),
            data: data.into(),
            id: None,
        }
    }

    #[test]
    fn parses_events_across_chunks_and_line_endings() {
        let mut p = SseParser::default();
        let mut all = vec![];
        for c in [
            &b": keepalive\n\nevent: snap"[..],
            b"shot\ndata: {\"a\":1}\n",
            b"\r\nevent: x\r\ndata: l1\r\ndata: l2\r",
            b"\n\r\ndata: plain\n\n",
        ] {
            all.extend(p.push(c).unwrap());
        }
        assert_eq!(
            all,
            vec![
                ev("snapshot", "{\"a\":1}"),
                ev("x", "l1\nl2"),
                ev("message", "plain")
            ]
        );
    }

    #[test]
    fn utf8_split_across_chunks_survives() {
        let mut p = SseParser::default();
        let s = "data: é\n\n".as_bytes();
        let mut all = p.push(&s[..7]).unwrap();
        all.extend(p.push(&s[7..]).unwrap());
        assert_eq!(all, vec![ev("message", "é")]);
    }

    #[test]
    fn oversized_input_ends_the_stream() {
        let mut p = SseParser::default();
        assert!(p.push(&vec![b'a'; MAX_SSE_BUFFER + 1]).is_none());
    }

    #[test]
    fn only_events_with_data_are_dispatched() {
        let mut p = SseParser::default();
        assert!(p.push(b"event: lonely\n\n: c\n\n").unwrap().is_empty());
        // The lonely event name does not leak into the next event.
        assert_eq!(p.push(b"data: x\n\n").unwrap(), vec![ev("message", "x")]);
    }

    #[test]
    fn empty_event_name_is_message() {
        let mut p = SseParser::default();
        assert_eq!(
            p.push(b"event:\ndata: x\n\n").unwrap(),
            vec![ev("message", "x")]
        );
    }

    #[test]
    fn data_over_the_cap_ends_the_stream() {
        let mut p = SseParser::default();
        let line = format!("data: {}\n", "a".repeat(100_000));
        let mut ended = false;
        for _ in 0..12 {
            if p.push(line.as_bytes()).is_none() {
                ended = true;
                break;
            }
        }
        assert!(ended, "1 MiB of data in one event must end the stream");
        let mut p = SseParser::default();
        for _ in 0..12 {
            // Dispatching resets the budget.
            assert!(p.push(format!("{line}\n").as_bytes()).is_some());
        }
    }

    #[test]
    fn a_leading_bom_is_stripped_even_when_split() {
        let mut p = SseParser::default();
        assert_eq!(
            p.push(b"\xEF\xBB\xBFevent: a\ndata: 1\n\n").unwrap(),
            vec![ev("a", "1")]
        );
        let mut p = SseParser::default();
        let mut all = p.push(b"\xEF\xBB").unwrap();
        all.extend(p.push(b"\xBFdata: 2\n\n").unwrap());
        assert_eq!(all, vec![ev("message", "2")]);
        // A BOM later in the stream is not special.
        let mut p = SseParser::default();
        assert!(p.push(b"data: 3\n\n").unwrap().len() == 1);
    }

    #[test]
    fn session_object_is_read_leniently() {
        let id = "6f1b0f0e-0000-4000-8000-000000000001";
        let full = serde_json::json!({
            "user": {"id": id, "username": "alice", "integration": false},
            "credential": {"kind": "session"},
            "expires_at": "2026-12-06T10:30:00.500Z",
            "permissions": [{"resource": "admin:*", "verb": "read"}],
            "is_operator": true,
            "features": {"activity": false, "extra": "not a bool", "delegated_access": true},
            "version": "0.1.0"
        });
        let i = SessionInfo::from_value(&full).unwrap();
        assert_eq!(i.username, "alice");
        assert_eq!(i.expires_at_ms, Some(1_796_553_000_500));
        assert_eq!(i.meta.is_operator, Some(true));
        assert_eq!(i.meta.can_read_tools, Some(true));
        assert_eq!(i.meta.can_edit_tools, Some(false));
        assert_eq!(i.meta.features.get("activity"), Some(&false));
        assert!(!i.meta.features.contains_key("extra"));

        // Only the user is required; the rest is unknown, not false.
        let thin = serde_json::json!({"user": {"id": id, "username": "bob"}, "expires_at": null});
        let i = SessionInfo::from_value(&thin).unwrap();
        assert_eq!(i.expires_at_ms, None);
        assert_eq!(i.meta, SessionMeta::default());
        // The operator flag falls back to the grants when it is not stated.
        let g = serde_json::json!({"user": {"id": id, "username": "b"}, "permissions": [{"resource": "admin:users", "verb": "read"}]});
        assert_eq!(
            SessionInfo::from_value(&g).unwrap().meta.is_operator,
            Some(true)
        );
        // A malformed user is no session; malformed grants are unknown.
        assert!(SessionInfo::from_value(
            &serde_json::json!({"user": {"id": "x", "username": "b"}})
        )
        .is_none());
        assert!(SessionInfo::from_value(&serde_json::json!({})).is_none());
        let bad = serde_json::json!({"user": {"id": id, "username": "b"}, "permissions": [{"resource": 3}]});
        assert_eq!(
            SessionInfo::from_value(&bad).unwrap().meta.can_read_tools,
            None
        );
    }
}

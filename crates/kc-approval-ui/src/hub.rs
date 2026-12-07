//! The per-principal event hub (spec 4.6). One tokio task per principal owns the single upstream
//! connection (a stream, or the polling fallback) and fans events out to that user's tabs.
//!
//! Payloads (approval views, snapshots) are never logged.

use std::collections::VecDeque;
use std::collections::{HashMap, HashSet};
use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::response::sse::Event;
use futures::stream::BoxStream;
use futures::{Stream, StreamExt};
use reqwest::StatusCode;
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot, watch};
use tokio::time::{sleep_until, Instant};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::errors::ApiError;
use crate::secret::SecretString;
use crate::session::{SessionId, Sessions};
use crate::upstream::{SseEvent, StreamItem, Upstream, UpstreamError, APPROVAL_EVENTS_PATH};

/// The reset reasons core uses; any other value from upstream is forwarded as `unknown_id`.
const RESET_REASONS: [&str; 4] = ["lagged", "unknown_id", "expired", "restart"];
/// Safety bound on one polling pass.
const MAX_POLL_PAGES: usize = 200;
/// Safety bound on the approvals fetched one by one after a poll.
const MAX_RESOLVE_LOOKUPS: usize = 500;

/// Timings and caps. `Default` is the production configuration; tests inject short durations.
#[derive(Clone, Debug)]
pub struct HubConfig {
    /// No upstream bytes for this long means the stream is dead.
    pub idle_timeout: Duration,
    /// Time allowed for upstream to answer the stream request.
    pub header_timeout: Duration,
    pub backoff_min: Duration,
    pub backoff_max: Duration,
    /// Polling fallback cadence.
    pub poll_interval: Duration,
    /// How often the stream is retried while polling.
    pub stream_retry: Duration,
    /// The hub closes this long after its last tab leaves.
    pub grace: Duration,
    /// `: keepalive` comment cadence on each tab (which also re-checks the tab's session).
    pub keepalive: Duration,
    pub max_tabs: usize,
    /// Per-tab queue. A tab that falls this far behind misses events: it is sent `reset {"reason":
    /// "lagged"}` and a fresh snapshot once it has drained its queue, and its stream stays open.
    pub tab_queue: usize,
    /// How many broadcast events the hub keeps so a reconnecting tab can resume with `Last-Event-ID`.
    pub ring_cap: usize,
}

impl Default for HubConfig {
    fn default() -> Self {
        HubConfig {
            idle_timeout: Duration::from_secs(45),
            header_timeout: Duration::from_secs(10),
            backoff_min: Duration::from_secs(1),
            backoff_max: Duration::from_secs(30),
            poll_interval: Duration::from_secs(5),
            stream_retry: Duration::from_secs(60),
            grace: Duration::from_secs(30),
            keepalive: Duration::from_secs(15),
            max_tabs: 16,
            tab_queue: 256,
            ring_cap: 1024,
        }
    }
}

/// `d` scaled by a random factor in 0.8..=1.2.
pub fn jitter(d: Duration) -> Duration {
    let mut b = [0u8; 4];
    if getrandom::fill(&mut b).is_err() {
        return d;
    }
    let unit = f64::from(u32::from_le_bytes(b)) / f64::from(u32::MAX);
    d.mul_f64(0.8 + 0.4 * unit)
}

/// Reconnect delay after `failures` consecutive failures: min, doubling, capped at max; jittered.
pub fn backoff(cfg: &HubConfig, failures: u32) -> Duration {
    let exp = failures.saturating_sub(1).min(16);
    let base = cfg
        .backoff_min
        .saturating_mul(1u32 << exp)
        .min(cfg.backoff_max);
    jitter(base)
}

#[derive(Clone)]
enum TabMsg {
    /// A frame; `id` is set on data frames (`snapshot`, `approval.*`) and never on `reset`.
    Event {
        id: Option<String>,
        name: &'static str,
        data: String,
    },
    SessionExpired,
}

enum Cmd {
    Join(Option<String>, oneshot::Sender<Result<Joined, ApiError>>),
    Leave(u64),
    /// A lagged tab has drained its queue and wants `reset` and a fresh snapshot.
    Resync(u64),
}

struct Joined {
    id: u64,
    rx: mpsc::Receiver<TabMsg>,
    lagged: Arc<AtomicBool>,
}

/// The hub's side of one tab.
struct Slot {
    tx: mpsc::Sender<TabMsg>,
    /// Set by the hub when the queue was full (the tab missed events); the hub sends it nothing more until it resyncs.
    lagged: Arc<AtomicBool>,
}

struct HubHandle {
    gen: u64,
    tx: mpsc::UnboundedSender<Cmd>,
}

struct HubsInner {
    sessions: Sessions,
    upstream: Upstream,
    cfg: HubConfig,
    shutdown: CancellationToken,
    map: Mutex<HashMap<Uuid, HubHandle>>,
    next_gen: std::sync::atomic::AtomicU64,
}

/// All hubs of the process, keyed by principal.
#[derive(Clone)]
pub struct Hubs {
    inner: Arc<HubsInner>,
}

impl Hubs {
    /// `shutdown` ends every hub and closes every tab stream.
    pub fn new(
        sessions: Sessions,
        upstream: Upstream,
        cfg: HubConfig,
        shutdown: CancellationToken,
    ) -> Hubs {
        Hubs {
            inner: Arc::new(HubsInner {
                sessions,
                upstream,
                cfg,
                shutdown,
                map: Mutex::new(HashMap::new()),
                next_gen: std::sync::atomic::AtomicU64::new(0),
            }),
        }
    }

    /// Opens a tab bound to `session_id`. Fails with `too_many_tabs` at the per-principal cap.
    ///
    /// `last_event_id` is the request's `Last-Event-ID`, if it had one: the tab resumes when the hub still holds the events after
    /// it, and otherwise gets `reset {reason}` and a `snapshot`.
    pub async fn subscribe(
        &self,
        principal: Uuid,
        session_id: SessionId,
        last_event_id: Option<String>,
    ) -> Result<TabStream, ApiError> {
        let inner = &self.inner;
        // A hub that is closing drops the request unanswered; the next try starts a new one.
        for _ in 0..5 {
            let tx = self.handle_for(principal);
            let (reply, answer) = oneshot::channel();
            if tx.send(Cmd::Join(last_event_id.clone(), reply)).is_err() {
                continue;
            }
            match answer.await {
                Ok(Ok(j)) => {
                    return Ok(TabStream {
                        rx: j.rx,
                        lagged: j.lagged,
                        leave: LeaveGuard { tx, id: j.id },
                        end: inner.sessions.subscribe_end(&session_id),
                        sessions: inner.sessions.clone(),
                        session_id,
                        keepalive: inner.cfg.keepalive,
                        shutdown: inner.shutdown.clone(),
                    });
                }
                Ok(Err(e)) => return Err(e),
                Err(_) => continue,
            }
        }
        Err(ApiError::upstream_unavailable())
    }

    fn handle_for(&self, principal: Uuid) -> mpsc::UnboundedSender<Cmd> {
        let inner = &self.inner;
        let gen;
        let tx;
        let rx;
        // Only the map entry is created under the lock (so two callers cannot both create one).
        // The Hub owns a `MapGuard`, which locks the map in `Drop`, so it is built after the lock
        // is released: no Hub can be dropped while the map is locked.
        {
            let mut map = inner.map.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(h) = map.get(&principal).filter(|h| !h.tx.is_closed()) {
                return h.tx.clone();
            }
            gen = inner
                .next_gen
                .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let (t, r) = mpsc::unbounded_channel();
            tx = t;
            rx = r;
            // Replacing a stale entry drops only a HubHandle (a sender), never a Hub.
            map.insert(
                principal,
                HubHandle {
                    gen,
                    tx: tx.clone(),
                },
            );
        }
        let hub = Hub {
            principal,
            owner: inner.clone(),
            rx,
            tabs: HashMap::new(),
            next_tab: 0,
            list: None,
            grace_at: Some(Instant::now() + inner.cfg.grace),
            epoch: new_epoch(),
            seq: 0,
            ring: VecDeque::new(),
            last_up_id: None,
            mode: Mode::Live,
            guard: Some(MapGuard {
                owner: inner.clone(),
                principal,
                gen,
            }),
        };
        tokio::spawn(hub.run());
        tx
    }

    /// Number of live hubs (tests).
    pub fn hub_count(&self) -> usize {
        self.inner
            .map
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }
}

struct LeaveGuard {
    tx: mpsc::UnboundedSender<Cmd>,
    id: u64,
}

impl Drop for LeaveGuard {
    fn drop(&mut self) {
        let _ = self.tx.send(Cmd::Leave(self.id));
    }
}

/// One browser tab's view of the hub.
pub struct TabStream {
    rx: mpsc::Receiver<TabMsg>,
    lagged: Arc<AtomicBool>,
    leave: LeaveGuard,
    end: watch::Receiver<bool>,
    sessions: Sessions,
    session_id: SessionId,
    keepalive: Duration,
    shutdown: CancellationToken,
}

/// Resolves once the session has ended. The watch guard is not `Send`, so it never leaves here.
pub(crate) async fn ended(end: &mut watch::Receiver<bool>) {
    let _ = end.wait_for(|v| *v).await;
}

pub(crate) fn sse(name: &str, data: &str) -> Event {
    Event::default().event(name).data(data)
}

fn new_epoch() -> String {
    let mut b = [0u8; 8];
    if getrandom::fill(&mut b).is_err() {
        // A time-derived epoch still differs between processes.
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos() as u64);
        b = t.to_le_bytes();
    }
    format!("{:016x}", u64::from_le_bytes(b))
}

impl TabStream {
    /// The SSE body. It ends with `session_expired` when the bound session ends (checked on the
    /// session's end signal and again at every keepalive), and silently on shutdown.
    pub fn into_events(self) -> impl Stream<Item = Result<Event, Infallible>> + Send + 'static {
        let TabStream {
            mut rx,
            lagged,
            leave,
            mut end,
            sessions,
            session_id,
            keepalive,
            shutdown,
        } = self;
        async_stream::stream! {
            let leave = leave;
            // Sends the response head at once, so the browser sees the stream open.
            yield Ok(Event::default().comment("connected"));
            let mut tick = tokio::time::interval_at(Instant::now() + keepalive, keepalive);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tokio::select! {
                    biased;
                    _ = shutdown.cancelled() => break,
                    _ = ended(&mut end) => {
                        yield Ok(sse("session_expired", "{}"));
                        break;
                    }
                    msg = rx.recv() => match msg {
                        Some(TabMsg::Event { id, name, data }) => {
                            let e = sse(name, &data);
                            yield Ok(match id { Some(id) => e.id(id), None => e });
                            // A lagged tab asks for `reset` and a snapshot once it has read what it was sent.
                            if lagged.load(Ordering::Acquire) && rx.is_empty() {
                                let _ = leave.tx.send(Cmd::Resync(leave.id));
                            }
                        }
                        Some(TabMsg::SessionExpired) => {
                            yield Ok(sse("session_expired", "{}"));
                            break;
                        }
                        None => break,
                    },
                    _ = tick.tick() => {
                        if sessions.get(&session_id).is_none() {
                            yield Ok(sse("session_expired", "{}"));
                            break;
                        }
                        yield Ok(Event::default().comment("keepalive"));
                    }
                }
            }
        }
    }
}

// ---- the hub task ----------------------------------------------------------------------------

struct Hub {
    principal: Uuid,
    owner: Arc<HubsInner>,
    rx: mpsc::UnboundedReceiver<Cmd>,
    tabs: HashMap<u64, Slot>,
    next_tab: u64,
    /// The pending approvals, once known.
    list: Option<Vec<Value>>,
    /// When set, the hub closes at this instant (no tabs).
    grace_at: Option<Instant>,
    /// The hub's own stream numbering toward the tabs: `id: <epoch>-<seq>`, `epoch` fresh per hub.
    epoch: String,
    seq: u64,
    /// The last `ring_cap` data events sent to the tabs, for `Last-Event-ID` resume.
    ring: VecDeque<(u64, &'static str, String)>,
    /// The id of the last upstream data frame: sent as `Last-Event-ID` when the upstream stream is reopened. Cleared when upstream
    /// said `reset` (the snapshot after it sets a new one) and while polling.
    last_up_id: Option<String>,
    mode: Mode,
    /// Removes the map entry when the hub ends, by whatever route.
    guard: Option<MapGuard>,
}

/// The session whose token the hub uses.
struct Cur {
    sid: SessionId,
    token: SecretString,
    end: watch::Receiver<bool>,
}

type ConnectFut = Pin<
    Box<
        dyn Future<
                Output = Result<
                    Result<BoxStream<'static, StreamItem>, UpstreamError>,
                    tokio::time::error::Elapsed,
                >,
            > + Send,
    >,
>;
type PollFut = Pin<Box<dyn Future<Output = Result<PollOutcome, PollErr>> + Send>>;

/// The upstream connection. In-flight work (a connect, a poll) lives in the state, so hub
/// commands never cancel it, and every deadline is absolute and set once.
enum Conn {
    /// A connection is wanted; the loop turns this into `Connecting`.
    Connect,
    Connecting(ConnectFut),
    Stream {
        s: BoxStream<'static, StreamItem>,
        last: Instant,
    },
    Backoff {
        until: Instant,
    },
    Poll {
        next_poll: Instant,
        retry_at: Instant,
        inflight: Option<PollFut>,
    },
}

enum Step {
    Connected(
        Result<Result<BoxStream<'static, StreamItem>, UpstreamError>, tokio::time::error::Elapsed>,
    ),
    Item(Option<StreamItem>),
    Idle,
    BackoffDone,
    Polled(Result<PollOutcome, PollErr>),
    RetryStream,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Live,
    Polling,
}

impl Mode {
    fn as_str(self) -> &'static str {
        match self {
            Mode::Live => "live",
            Mode::Polling => "polling",
        }
    }
}

struct PollOutcome {
    current: Vec<Value>,
    /// Approvals that left the pending list, with their real final state.
    resolved: Vec<Value>,
}

/// Why a poll failed.
enum PollErr {
    Upstream(UpstreamError),
    /// A safety bound was hit (the reason is a fixed string, never upstream data).
    Bound(&'static str),
}

impl From<UpstreamError> for PollErr {
    fn from(e: UpstreamError) -> Self {
        PollErr::Upstream(e)
    }
}

/// Removes the hub's map entry (by generation) when the task ends, however it ends.
struct MapGuard {
    owner: Arc<HubsInner>,
    principal: Uuid,
    gen: u64,
}

impl Drop for MapGuard {
    fn drop(&mut self) {
        let mut map = self
            .owner
            .map
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if map.get(&self.principal).is_some_and(|h| h.gen == self.gen) {
            map.remove(&self.principal);
        }
    }
}

enum Start {
    Fresh,
    Replay(Vec<(u64, &'static str, String)>),
    Reset(&'static str),
}

enum UpEv {
    Continue,
    /// Upstream sent `session_expired`: the credential of this connection ended.
    Expired,
}

fn event_id(epoch: &str, seq: u64) -> String {
    format!("{epoch}-{seq}")
}

/// An upstream `id:` worth sending back as `Last-Event-ID` (the same shape the relays accept).
fn valid_up_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
}

fn reset_msg(reason: &str) -> TabMsg {
    TabMsg::Event {
        id: None,
        name: "reset",
        data: json!({ "reason": reason }).to_string(),
    }
}

fn id_of(v: &Value) -> Option<Uuid> {
    v.get("id")?.as_str()?.parse().ok()
}

fn is_too_many_streams(status: StatusCode, body: &[u8]) -> bool {
    status == StatusCode::TOO_MANY_REQUESTS
        && serde_json::from_slice::<Value>(body)
            .ok()
            .and_then(|v| v.get("code")?.as_str().map(|c| c == "too_many_streams"))
            .unwrap_or(false)
}

/// Validates the cursor a page returned: a repeat, or one past the page bound, fails the poll.
fn next_cursor(
    seen: &mut HashSet<String>,
    cursor: Option<String>,
    page: usize,
) -> Result<Option<String>, &'static str> {
    let Some(c) = cursor else { return Ok(None) };
    if !seen.insert(c.clone()) {
        return Err("repeated cursor");
    }
    if page + 1 >= MAX_POLL_PAGES {
        return Err("too many pages");
    }
    Ok(Some(c))
}

impl Hub {
    async fn run(mut self) {
        let sessions = self.owner.sessions.clone();
        let upstream = self.owner.upstream.clone();
        let cfg = self.owner.cfg.clone();
        let shutdown = self.owner.shutdown.clone();
        let mut cur: Option<Cur> = None;
        let mut conn = Conn::Connect;
        let mut failures: u32 = 0;
        // Polling because upstream is at its stream cap; retries of the stream do not re-announce.
        let mut polling = false;
        let mut retry_at: Option<Instant> = None;
        tracing::debug!(principal = %self.principal, "hub started");

        loop {
            if cur.is_none() {
                let Some((sid, token)) = sessions.newest_for(self.principal) else {
                    tracing::debug!(principal = %self.principal, "hub has no live session");
                    self.close_expired();
                    break;
                };
                let end = sessions.subscribe_end(&sid);
                cur = Some(Cur { sid, token, end });
                conn = match retry_at.take() {
                    Some(until) => Conn::Backoff { until },
                    None => Conn::Connect,
                };
            }
            if matches!(conn, Conn::Connect) {
                let up = upstream.clone();
                let token = cur.as_ref().expect("set above").token.clone();
                let last = self.last_up_id.clone();
                let deadline = Instant::now() + cfg.header_timeout;
                conn = Conn::Connecting(Box::pin(async move {
                    tokio::time::timeout_at(
                        deadline,
                        up.events_raw_at(&token, APPROVAL_EVENTS_PATH, last.as_deref()),
                    )
                    .await
                }));
            }
            let Cur { sid, token, end } = cur.as_mut().expect("set above");

            let grace_at = self.grace_at;
            let step = {
                let up = &upstream;
                let cfg = &cfg;
                let token = &*token;
                let conn = &mut conn;
                let list = &self.list;
                async move {
                    match conn {
                        Conn::Connect => std::future::pending().await,
                        Conn::Connecting(f) => Step::Connected(f.as_mut().await),
                        Conn::Stream { s, last } => {
                            tokio::select! {
                                it = s.next() => Step::Item(it),
                                _ = sleep_until(*last + cfg.idle_timeout) => Step::Idle,
                            }
                        }
                        Conn::Backoff { until } => {
                            sleep_until(*until).await;
                            Step::BackoffDone
                        }
                        Conn::Poll {
                            next_poll,
                            retry_at,
                            inflight,
                        } => {
                            tokio::select! {
                                _ = sleep_until(*retry_at) => Step::RetryStream,
                                r = async {
                                    if inflight.is_none() {
                                        sleep_until(*next_poll).await;
                                        let known = list.clone();
                                        *inflight = Some(Box::pin(poll_pending(
                                            up.clone(),
                                            token.clone(),
                                            known,
                                        )));
                                    }
                                    inflight.as_mut().expect("set above").as_mut().await
                                } => Step::Polled(r),
                            }
                        }
                    }
                }
            };

            tokio::select! {
                _ = shutdown.cancelled() => break,
                cmd = self.rx.recv() => match cmd {
                    Some(c) => self.on_cmd(c),
                    None => break,
                },
                _ = async {
                    match grace_at {
                        Some(t) => sleep_until(t).await,
                        None => std::future::pending::<()>().await,
                    }
                } => break,
                _ = ended(end) => {
                    // The session ended: drop the old stream before any new connection.
                    conn = Conn::Connect;
                    cur = None;
                    failures = 0;
                    polling = false;
                    tracing::debug!(principal = %self.principal, "hub token switch");
                }
                step = step => {
                    let sid = sid.clone();
                    match step {
                        Step::Connected(Ok(Ok(s))) => {
                            conn = Conn::Stream { s, last: Instant::now() };
                            polling = false;
                            self.mode = Mode::Live;
                        }
                        Step::Connected(Ok(Err(UpstreamError::Unauthorized))) => {
                            // Its own token was refused: that session is over.
                            sessions.remove(&sid);
                            conn = Conn::Connect;
                            cur = None;
                            polling = false;
                        }
                        Step::Connected(Ok(Err(UpstreamError::Status(st, body))))
                            if is_too_many_streams(st, &body) =>
                        {
                            tracing::debug!(principal = %self.principal, "stream cap reached; polling");
                            let now = Instant::now();
                            conn = Conn::Poll {
                                next_poll: now,
                                retry_at: now + jitter(cfg.stream_retry),
                                inflight: None,
                            };
                            failures = 0;
                            if !polling {
                                self.mode = Mode::Polling;
                                // Polling replaces the list, so an old stream position is of no use later.
                                self.last_up_id = None;
                                // Tabs get the list again with the new mode.
                                self.broadcast_snapshot();
                            }
                            polling = true;
                        }
                        Step::Connected(_) if polling => {
                            // A periodic stream retry failed for some other reason than the
                            // cap: keep polling (and the list and the mode) and try the stream
                            // again later, rather than going stale in a backoff.
                            let now = Instant::now();
                            conn = Conn::Poll {
                                next_poll: now,
                                retry_at: now + jitter(cfg.stream_retry),
                                inflight: None,
                            };
                        }
                        Step::Connected(_) => {
                            failures += 1;
                            conn = Conn::Backoff { until: Instant::now() + backoff(&cfg, failures) };
                        }
                        Step::Item(Some(StreamItem::Activity)) => {
                            if let Conn::Stream { last, .. } = &mut conn {
                                *last = Instant::now();
                            }
                        }
                        Step::Item(Some(StreamItem::Event(ev))) => {
                            if let Conn::Stream { last, .. } = &mut conn {
                                *last = Instant::now();
                            }
                            failures = 0;
                            if matches!(self.on_upstream_event(ev), UpEv::Expired) {
                                // Core ended the credential this stream used: that session is over.
                                sessions.remove(&sid);
                                conn = Conn::Connect;
                                cur = None;
                                polling = false;
                            }
                        }
                        Step::Item(None) | Step::Idle => {
                            // Drop the stream, then pick the newest session again after a delay.
                            failures += 1;
                            retry_at = Some(Instant::now() + backoff(&cfg, failures));
                            conn = Conn::Connect;
                            cur = None;
                            polling = false;
                        }
                        Step::BackoffDone | Step::RetryStream => conn = Conn::Connect,
                        Step::Polled(Ok(out)) => {
                            self.apply_poll(out);
                            failures = 0;
                            reschedule_poll(&mut conn, jitter(cfg.poll_interval));
                        }
                        Step::Polled(Err(PollErr::Upstream(UpstreamError::Unauthorized))) => {
                            sessions.remove(&sid);
                            conn = Conn::Connect;
                            cur = None;
                            polling = false;
                        }
                        Step::Polled(Err(e)) => {
                            if let PollErr::Bound(reason) = e {
                                tracing::warn!(principal = %self.principal, reason, "poll failed");
                            }
                            failures += 1;
                            let delay = jitter(cfg.poll_interval).max(backoff(&cfg, failures));
                            reschedule_poll(&mut conn, delay);
                        }
                    }
                }
            }
        }
        self.finish();
    }

    fn on_cmd(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Join(last, reply) => {
                self.tabs.retain(|_, slot| !slot.tx.is_closed());
                if self.tabs.len() >= self.owner.cfg.max_tabs {
                    let _ = reply.send(Err(ApiError::too_many_tabs()));
                    return;
                }
                let cap = self.owner.cfg.tab_queue.max(2);
                let (tx, rx) = mpsc::channel(cap);
                let id = self.next_tab;
                self.next_tab += 1;
                let start = match last.as_deref() {
                    None => Start::Fresh,
                    Some(raw) => self.decide(raw, cap),
                };
                match start {
                    Start::Fresh => self.send_snapshot(&tx),
                    Start::Replay(items) => {
                        for (seq, name, data) in items {
                            let _ = tx.try_send(TabMsg::Event {
                                id: Some(event_id(&self.epoch, seq)),
                                name,
                                data,
                            });
                        }
                    }
                    Start::Reset(reason) => {
                        let _ = tx.try_send(reset_msg(reason));
                        self.send_snapshot(&tx);
                    }
                }
                let lagged = Arc::new(AtomicBool::new(false));
                if reply
                    .send(Ok(Joined {
                        id,
                        rx,
                        lagged: lagged.clone(),
                    }))
                    .is_ok()
                {
                    self.tabs.insert(id, Slot { tx, lagged });
                    self.grace_at = None;
                }
            }
            Cmd::Leave(id) => {
                self.tabs.remove(&id);
                self.note_tabs();
            }
            Cmd::Resync(id) => {
                let Some(slot) = self.tabs.get(&id) else {
                    return;
                };
                let tx = slot.tx.clone();
                let _ = tx.try_send(reset_msg("lagged"));
                self.send_snapshot(&tx);
                if tx.capacity() == 0 {
                    // Still no room (cannot happen after a drain): stay lagged and ask again.
                    return;
                }
                slot.lagged.store(false, Ordering::Release);
            }
        }
    }

    /// How a tab with this `Last-Event-ID` starts: the events after it when the ring holds them, else a reset.
    fn decide(&self, raw: &str, cap: usize) -> Start {
        let parsed = raw.rsplit_once('-').and_then(|(epoch, seq)| {
            let seq: u64 = seq.parse().ok()?;
            (!epoch.is_empty()).then_some((epoch, seq))
        });
        let Some((epoch, after)) = parsed else {
            return Start::Reset("unknown_id");
        };
        if epoch != self.epoch {
            return Start::Reset("restart");
        }
        if after > self.seq {
            return Start::Reset("unknown_id");
        }
        let first_held = self.seq + 1 - self.ring.len() as u64;
        if after + 1 < first_held {
            return Start::Reset("expired");
        }
        let items: Vec<_> = self
            .ring
            .iter()
            .filter(|(seq, _, _)| *seq > after)
            .cloned()
            .collect();
        if items.len() >= cap {
            // More than the tab's queue can take: it re-lists instead.
            return Start::Reset("expired");
        }
        Start::Replay(items)
    }

    /// The `snapshot` frame: the list, the mode, and the id of the stream position it reflects.
    fn snapshot_msg(&self, items: &[Value]) -> TabMsg {
        TabMsg::Event {
            id: Some(event_id(&self.epoch, self.seq)),
            name: "snapshot",
            data: json!({ "mode": self.mode.as_str(), "items": items }).to_string(),
        }
    }

    fn send_snapshot(&self, tx: &mpsc::Sender<TabMsg>) {
        if let Some(list) = &self.list {
            let _ = tx.try_send(self.snapshot_msg(list));
        }
    }

    fn broadcast_snapshot(&mut self) {
        if let Some(list) = &self.list {
            let msg = self.snapshot_msg(list);
            self.send_all(msg);
        }
    }

    fn note_tabs(&mut self) {
        self.tabs.retain(|_, slot| !slot.tx.is_closed());
        if self.tabs.is_empty() && self.grace_at.is_none() {
            self.grace_at = Some(Instant::now() + self.owner.cfg.grace);
        }
    }

    /// Sends `msg` to every tab. A tab whose queue is full missed it: it is marked lagged and gets nothing more until it
    /// resyncs (so it never sees a gap without a `reset`); a tab that is gone is dropped.
    fn send_all(&mut self, msg: TabMsg) {
        let mut dead = Vec::new();
        for (id, slot) in &self.tabs {
            if slot.lagged.load(Ordering::Acquire) {
                continue;
            }
            match slot.tx.try_send(msg.clone()) {
                Ok(()) => {}
                Err(mpsc::error::TrySendError::Full(_)) => {
                    slot.lagged.store(true, Ordering::Release);
                }
                Err(mpsc::error::TrySendError::Closed(_)) => dead.push(*id),
            }
        }
        for id in dead {
            self.tabs.remove(&id);
        }
        self.note_tabs();
    }

    /// A data event for the tabs: numbered, kept in the ring for resume, and sent.
    fn broadcast(&mut self, name: &'static str, data: String) {
        self.seq += 1;
        if self.ring.len() >= self.owner.cfg.ring_cap.max(1) {
            self.ring.pop_front();
        }
        self.ring.push_back((self.seq, name, data.clone()));
        let id = Some(event_id(&self.epoch, self.seq));
        self.send_all(TabMsg::Event { id, name, data });
    }

    fn on_upstream_event(&mut self, ev: SseEvent) -> UpEv {
        // The parser's id is sticky: only data frames move the position to resume from.
        let data_id = || ev.id.clone().filter(|i| valid_up_id(i));
        match ev.event.as_str() {
            "snapshot" => {
                let Some(items) = serde_json::from_str::<Value>(&ev.data)
                    .ok()
                    .and_then(|v| v.get("items").and_then(|i| i.as_array().cloned()))
                else {
                    return UpEv::Continue;
                };
                self.last_up_id = data_id();
                self.list = Some(items);
                self.broadcast_snapshot();
            }
            "approval.created" => {
                let Ok(v) = serde_json::from_str::<Value>(&ev.data) else {
                    return UpEv::Continue;
                };
                if let Some(i) = data_id() {
                    self.last_up_id = Some(i);
                }
                if let (Some(list), Some(id)) = (&mut self.list, id_of(&v)) {
                    if list.iter().any(|x| id_of(x) == Some(id)) {
                        return UpEv::Continue;
                    }
                    list.push(v.clone());
                }
                self.broadcast("approval.created", v.to_string());
            }
            "approval.resolved" => {
                let Ok(v) = serde_json::from_str::<Value>(&ev.data) else {
                    return UpEv::Continue;
                };
                if let Some(i) = data_id() {
                    self.last_up_id = Some(i);
                }
                if let (Some(list), Some(id)) = (&mut self.list, id_of(&v)) {
                    list.retain(|x| id_of(x) != Some(id));
                }
                self.broadcast("approval.resolved", v.to_string());
            }
            "reset" => {
                // Core could not resume (or the hub lagged): a `snapshot` follows on the same stream, which replaces the list.
                // The stream stays up, and so do the tabs'.
                self.last_up_id = None;
                let reason = serde_json::from_str::<Value>(&ev.data)
                    .ok()
                    .and_then(|v| v.get("reason").and_then(Value::as_str).map(str::to_owned))
                    .filter(|r| RESET_REASONS.contains(&r.as_str()))
                    .unwrap_or_else(|| "unknown_id".into());
                self.send_all(reset_msg(&reason));
            }
            "session_expired" => return UpEv::Expired,
            _ => {}
        }
        UpEv::Continue
    }

    fn apply_poll(&mut self, out: PollOutcome) {
        let PollOutcome { current, resolved } = out;
        match self.list.take() {
            None => {
                self.list = Some(current);
                self.broadcast_snapshot();
                return;
            }
            Some(old) => {
                for v in &current {
                    if !old.iter().any(|o| id_of(o) == id_of(v)) {
                        self.broadcast("approval.created", v.to_string());
                    }
                }
                for v in resolved {
                    self.broadcast("approval.resolved", v.to_string());
                }
            }
        }
        self.list = Some(current);
    }

    /// Ends every tab, telling them their session is gone.
    fn close_expired(&mut self) {
        for slot in self.tabs.values() {
            let _ = slot.tx.try_send(TabMsg::SessionExpired);
        }
        self.tabs.clear();
    }

    fn finish(mut self) {
        // Leave the map first, then fail any join that raced in: its reply is dropped, so the
        // subscriber starts a fresh hub.
        drop(self.guard.take());
        self.rx.close();
        while self.rx.try_recv().is_ok() {}
        tracing::debug!(principal = %self.principal, "hub closed");
    }
}

fn reschedule_poll(conn: &mut Conn, delay: Duration) {
    if let Conn::Poll {
        next_poll,
        inflight,
        ..
    } = conn
    {
        *inflight = None;
        *next_poll = Instant::now() + delay;
    }
}

/// Lists every pending approval (following `next_cursor`) and fetches the ones that left the
/// previous list (`known`), so the real final state is reported. A 404 means `cancelled`.
async fn poll_pending(
    up: Upstream,
    token: SecretString,
    known: Option<Vec<Value>>,
) -> Result<PollOutcome, PollErr> {
    let mut current: Vec<Value> = Vec::new();
    let mut cursor: Option<String> = None;
    let mut seen = HashSet::new();
    let mut page = 0;
    loop {
        let path = {
            let mut q = url::form_urlencoded::Serializer::new(String::new());
            q.append_pair("status", "pending");
            if let Some(c) = &cursor {
                q.append_pair("cursor", c);
            }
            format!("/v1/approvals?{}", q.finish())
        };
        let (status, body) = up.get_json(&token, &path).await?;
        match status {
            StatusCode::OK => {}
            StatusCode::UNAUTHORIZED => return Err(UpstreamError::Unauthorized.into()),
            s => return Err(UpstreamError::Status(s, body).into()),
        }
        let page_json: Value =
            serde_json::from_slice(&body).map_err(|_| UpstreamError::Unavailable)?;
        if let Some(items) = page_json.get("items").and_then(Value::as_array) {
            current.extend(items.iter().cloned());
        }
        let next = page_json
            .get("next_cursor")
            .and_then(Value::as_str)
            .map(str::to_owned);
        cursor = next_cursor(&mut seen, next, page).map_err(PollErr::Bound)?;
        if cursor.is_none() {
            break;
        }
        page += 1;
    }
    let mut resolved = Vec::new();
    if let Some(known) = &known {
        let gone: Vec<&Value> = known
            .iter()
            .filter(|k| id_of(k).is_some_and(|id| !current.iter().any(|c| id_of(c) == Some(id))))
            .collect();
        if gone.len() > MAX_RESOLVE_LOOKUPS {
            return Err(PollErr::Bound("too many disappeared approvals"));
        }
        for k in gone {
            let id = id_of(k).expect("filtered above");
            let (status, body) = up.get_json(&token, &format!("/v1/approvals/{id}")).await?;
            match status {
                StatusCode::OK => {
                    let v: Value =
                        serde_json::from_slice(&body).map_err(|_| UpstreamError::Unavailable)?;
                    if v.get("status").and_then(Value::as_str) == Some("pending") {
                        // Moved between the two calls: still pending, so keep it listed.
                        current.push(v);
                    } else {
                        resolved.push(v);
                    }
                }
                StatusCode::NOT_FOUND => {
                    let mut v = k.clone();
                    v["status"] = json!("cancelled");
                    resolved.push(v);
                }
                StatusCode::UNAUTHORIZED => return Err(UpstreamError::Unauthorized.into()),
                s => return Err(UpstreamError::Status(s, body).into()),
            }
        }
    }
    Ok(PollOutcome { current, resolved })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jitter_stays_within_twenty_percent() {
        let d = Duration::from_millis(1000);
        for _ in 0..200 {
            let j = jitter(d);
            assert!(
                j >= Duration::from_millis(800) && j <= Duration::from_millis(1200),
                "{j:?}"
            );
        }
    }

    #[test]
    fn backoff_doubles_and_is_capped() {
        let cfg = HubConfig::default();
        let in_range = |d: Duration, base: f64| {
            let s = d.as_secs_f64();
            s >= base * 0.8 - 1e-9 && s <= base * 1.2 + 1e-9
        };
        assert!(in_range(backoff(&cfg, 1), 1.0));
        assert!(in_range(backoff(&cfg, 2), 2.0));
        assert!(in_range(backoff(&cfg, 4), 8.0));
        assert!(in_range(backoff(&cfg, 6), 30.0));
        assert!(in_range(backoff(&cfg, 500), 30.0));
    }

    #[test]
    fn cursor_repeats_and_page_bound_fail_the_poll() {
        let mut seen = HashSet::new();
        assert_eq!(next_cursor(&mut seen, None, 0), Ok(None));
        assert_eq!(
            next_cursor(&mut seen, Some("a".into()), 0),
            Ok(Some("a".into()))
        );
        assert_eq!(
            next_cursor(&mut seen, Some("b".into()), 1),
            Ok(Some("b".into()))
        );
        assert_eq!(
            next_cursor(&mut seen, Some("a".into()), 2),
            Err("repeated cursor")
        );
        assert_eq!(
            next_cursor(&mut seen, Some("z".into()), MAX_POLL_PAGES - 1),
            Err("too many pages")
        );
    }

    #[test]
    fn too_many_streams_is_recognised_by_code() {
        let body = br#"{"code":"too_many_streams","message":"x"}"#;
        assert!(is_too_many_streams(StatusCode::TOO_MANY_REQUESTS, body));
        assert!(!is_too_many_streams(StatusCode::TOO_MANY_REQUESTS, b"{}"));
        assert!(!is_too_many_streams(StatusCode::BAD_REQUEST, body));
    }
}

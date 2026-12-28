//! Shared in-memory state of the fake: users, tokens, approvals, the event bus and the test knobs.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::broadcast;
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

pub const CLIENT_ID: &str = "kca-fake-client";
pub const IDP_SECRET: &str = "kca-fake-idp-secret-0123456789abcdef";
/// The coordinator's broadcast buffer holds 256 events; a slower reader gets `reset lagged` and a fresh snapshot (its stream stays open).
const EVENT_CAPACITY: usize = 256;

/// Compact JSON with object keys sorted at every level; a port of upstream `canonical_args`
/// (kubeclaw-core `turn/approval.rs`). Bidi controls and invisible format characters become lowercase `\uXXXX`
/// in keys and strings.
pub fn canonical_args(args: &Value) -> String {
    fn string_lit(s: &str, out: &mut String) {
        for c in serde_json::to_string(s).unwrap_or_default().chars() {
            if matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}' | '\u{200b}'..='\u{200f}'
                | '\u{061c}' | '\u{2060}' | '\u{feff}')
            {
                out.push_str(&format!("\\u{:04x}", c as u32));
            } else {
                out.push(c);
            }
        }
    }
    fn write(v: &Value, out: &mut String) {
        match v {
            Value::Array(a) => {
                out.push('[');
                for (i, x) in a.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    write(x, out);
                }
                out.push(']');
            }
            Value::Object(m) => {
                let mut keys: Vec<&String> = m.keys().collect();
                keys.sort();
                out.push('{');
                for (i, k) in keys.into_iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    string_lit(k, out);
                    out.push(':');
                    write(&m[k], out);
                }
                out.push('}');
            }
            Value::String(st) => string_lit(st, out),
            scalar => out.push_str(&serde_json::to_string(scalar).unwrap_or_default()),
        }
    }
    let mut out = String::new();
    write(args, &mut out);
    out
}

/// Lowercase hex SHA-256 of [`canonical_args`].
pub fn canonical_digest(v: &Value) -> String {
    Sha256::digest(canonical_args(v).as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A broadcast on the approvals bus. `Created` and `Resolved` are journaled (`seq` is their number in the epoch); `Reset` and
/// `Close` are control events of the test knobs.
#[derive(Clone, Debug)]
pub enum Ev {
    Created {
        seq: u64,
        owner: Uuid,
        view: Value,
    },
    Resolved {
        seq: u64,
        owner: Uuid,
        view: Value,
    },
    /// Every open approvals stream sends `reset {reason}` and a fresh `snapshot`, and stays open (what a lagged consumer gets).
    Reset(&'static str),
    /// Every open approvals stream ends (the process restarted).
    Close,
}

/// Events the approvals journal holds for `Last-Event-ID` resume (core: 1024).
pub const JOURNAL_CAP: usize = 1024;

/// The ring of the last approval events, numbered from 1 within one epoch (core's `Journal`). One for every user: a stream
/// replays the events it may see.
pub struct ApprovalJournal {
    pub epoch: String,
    pub seq: u64,
    pub held: std::collections::VecDeque<Ev>,
    pub cap: usize,
}

/// How a stream starts from the request's `Last-Event-ID`.
pub enum Start {
    /// No `Last-Event-ID`: `snapshot` first.
    Fresh,
    /// The held events after the id.
    Replay(Vec<Ev>),
    /// `reset {reason}` and then `snapshot`.
    Reset(&'static str),
}

impl ApprovalJournal {
    pub fn new() -> Self {
        ApprovalJournal {
            epoch: new_epoch(),
            seq: 0,
            held: Default::default(),
            cap: JOURNAL_CAP,
        }
    }

    /// The id of a data frame: `<epoch>-<seq>`.
    pub fn id(&self, seq: u64) -> String {
        format!("{}-{seq}", self.epoch)
    }

    /// Keeps only the newest `max` events.
    pub fn set_cap(&mut self, max: usize) {
        self.cap = max.max(1);
        while self.held.len() > self.cap {
            self.held.pop_front();
        }
    }

    /// Core's `decide`: `Last-Event-ID` absent starts fresh; unparsable or never issued is `unknown_id`, another epoch is
    /// `restart`, older than what is held is `expired`.
    pub fn decide(&self, last: Option<&str>) -> Start {
        let Some(raw) = last else {
            return Start::Fresh;
        };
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
        let first_held = self.seq + 1 - self.held.len() as u64;
        if after + 1 < first_held {
            return Start::Reset("expired");
        }
        Start::Replay(
            self.held
                .iter()
                .filter(|e| ev_seq(e).is_some_and(|q| q > after))
                .cloned()
                .collect(),
        )
    }
}

impl Default for ApprovalJournal {
    fn default() -> Self {
        Self::new()
    }
}

/// The journal number of an event (`None` for a control event).
pub fn ev_seq(e: &Ev) -> Option<u64> {
    match e {
        Ev::Created { seq, .. } | Ev::Resolved { seq, .. } => Some(*seq),
        _ => None,
    }
}

/// A broadcast on the activity bus. Stored events are looked up by `(turn_id, seq)` and projected per reader;
/// control events carry the users allowed to see them, decided when they were sent.
#[derive(Clone, Debug)]
pub enum ActEv {
    Stored {
        turn_id: Uuid,
        seq: u64,
    },
    Control {
        turn_id: Uuid,
        name: &'static str,
        /// `<epoch>-<seq of the newest stored event>` when it was published (notices are never replayed).
        id: String,
        data: Value,
        viewers: Vec<Uuid>,
    },
    /// Every open activity stream sends `reset {reason}` and a fresh `snapshot`, and stays open.
    Reset(&'static str),
    /// Every open activity stream ends (a new epoch).
    Close,
}

/// One stored event: the full envelope (all detail fields) and the optional test-only raw `data:` text.
pub struct StoredEvent {
    pub seq: u64,
    pub value: Value,
    pub raw: Option<String>,
}

pub struct ActTurn {
    pub id: Uuid,
    /// Creation order (the fake's `started_at` has millisecond precision): the list key's newest-first part.
    pub ord: u64,
    pub owner: Uuid,
    pub summary: Value,
    /// The summary as it was when the turn opened (what `turn.started` carries).
    pub opened: Value,
    pub events: Vec<StoredEvent>,
    pub dropped: u64,
    /// Level per user; the owner defaults to `detail`, anyone else without an entry cannot see the turn.
    pub level_by_user: HashMap<Uuid, String>,
}

pub struct ActivityState {
    pub enabled: bool,
    pub stream_cap: usize,
    pub epoch: String,
    pub next_seq: u64,
    /// The next turn's creation ordinal.
    pub next_ord: u64,
    /// The oldest seq a `Last-Event-ID` replay can still serve (a reconnect at `floor - 1` is current).
    pub replay_floor: u64,
    /// Oldest first.
    pub turns: Vec<ActTurn>,
    pub streams_by_user: HashMap<Uuid, usize>,
    pub stream_total: usize,
    pub stream_requests: usize,
}

pub fn new_epoch() -> String {
    Uuid::new_v4().simple().to_string()[..16].to_string()
}

pub struct User {
    pub id: Uuid,
    pub username: String,
    pub password: Option<String>,
    /// The OIDC `sub` that maps to this user.
    pub sub: Option<String>,
    /// The caller's grant on `admin:tools` (registry tools routes).
    pub tools_grant: crate::tools::ToolsGrant,
    /// Whether the caller holds `admin:volumes` (naming a new volume class in a tool manifest).
    pub volumes_admin: bool,
    /// Further grants as `(resource, verb)`, besides the ones `tools_grant` and `volumes_admin` stand for
    /// (`/control/set_permissions`). They can name any resource, `admin:*` included.
    pub perms: Vec<(String, String)>,
}

impl User {
    /// The user's effective grants as `GET /v1/session` lists them: sorted by resource, then verb, each once.
    pub fn permissions(&self) -> Vec<(String, String)> {
        let mut v = self.perms.clone();
        match self.tools_grant {
            crate::tools::ToolsGrant::None => {}
            crate::tools::ToolsGrant::Read => v.push(("admin:tools".into(), "read".into())),
            crate::tools::ToolsGrant::Admin => v.push(("admin:tools".into(), "admin".into())),
        }
        if self.volumes_admin {
            v.push(("admin:volumes".into(), "admin".into()));
        }
        v.sort();
        v.dedup();
        v
    }

    /// Core's rule for an `admin:` resource: a grant covers it when the kind is equal and its name is `*` or equal, and
    /// its verb is the one wanted or `admin` when `read` is wanted.
    pub fn allows(&self, verb: &str, resource: &str) -> bool {
        let name = |s: &str| {
            s.split_once(':')
                .map(|(k, n)| (k.to_string(), n.to_string()))
        };
        let Some((rk, rn)) = name(resource) else {
            return false;
        };
        self.permissions().iter().any(|(gr, gv)| {
            let verb_ok = gv == verb || (gv == "admin" && verb == "read");
            verb_ok && name(gr).is_some_and(|(gk, gn)| gk == rk && (gn == "*" || gn == rn))
        })
    }
}

pub struct Approval {
    pub id: Uuid,
    pub owner: Uuid,
    pub state: String,
    pub resolution: Option<String>,
    pub tool: String,
    pub source: Value,
    pub reasons: Value,
    pub rewritten_by: Option<String>,
    /// The model's stated reason. `None` omits the member (an older core); `Some(None)` is an
    /// explicit `null`.
    pub rationale: Option<Option<String>>,
    pub arguments: Value,
    /// Verbatim JSON text of the arguments, served as the `arguments` member of the single GET
    /// when set (number lexemes, member order and duplicate keys survive).
    pub arguments_raw: Option<String>,
    pub digest: String,
    pub turn_id: String,
    pub channel_instance: String,
    pub conversation_ref: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub decided_at: Option<DateTime<Utc>>,
    /// A delayed decision is in flight: still `pending`, but no other decision may start.
    pub deciding: bool,
    /// `{id, profile, mode}` of the subagent run the request was asked inside; `None` omits the member (a turn's own call).
    pub agent_run: Option<Value>,
    pub parked: bool,
    /// `"capability:<name>"` when a capability started the run; `null` in the JSON when `None`.
    pub started_via: Option<String>,
    /// `{id, external_id}` of the parent task; `null` in the JSON when `None`.
    pub parent_task: Option<Value>,
    /// Leave `started_via` and `parent_task` out of every JSON (an older core).
    pub omit_attribution: bool,
    /// The notice was delivered to the conversation.
    pub announced: bool,
    /// `{id, username, integration}` of the delegate who decided it (resolution `delegate`); `null` in the JSON when `None`.
    pub decided_by: Option<Value>,
}

/// An instant in the one wire format: RFC 3339 UTC, exactly three fractional digits, `Z`.
pub fn ms(t: DateTime<Utc>) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

impl Approval {
    pub fn key(&self) -> (i64, Uuid) {
        (self.created_at.timestamp_micros(), self.id)
    }

    /// The approval object; `arguments` only when asked (single GET while pending).
    pub fn view(&self, with_arguments: bool) -> Value {
        let mut v = json!({
            "id": self.id, "status": self.state, "resolution": self.resolution, "tool": self.tool,
            "source": self.source, "reasons": self.reasons, "rewritten_by": self.rewritten_by,
            "arguments_sha256": self.digest, "turn_id": self.turn_id,
            "channel_instance": self.channel_instance, "conversation_ref": self.conversation_ref,
            "created_at": ms(self.created_at), "expires_at": ms(self.expires_at),
            "decided_at": self.decided_at.map(ms), "announced": self.announced,
            "decided_by": self.decided_by,
        });
        if !self.omit_attribution {
            v["started_via"] = json!(self.started_via);
            v["parent_task"] = json!(self.parent_task);
        }
        if let Some(r) = &self.rationale {
            v["rationale"] = json!(r);
        }
        if let Some(run) = &self.agent_run {
            // Every key of a view is always present: `api_key` is `null` when no key started the run.
            let mut run = run.clone();
            if let Some(o) = run.as_object_mut() {
                o.entry("api_key").or_insert(Value::Null);
            }
            v["agent_run"] = run;
            v["parked"] = json!(self.parked);
        }
        if with_arguments && self.state == "pending" {
            v["arguments"] = self.arguments.clone();
        }
        v
    }

    /// The single-GET body as text. With `arguments_raw` the raw text is spliced in as the last
    /// member, byte for byte.
    pub fn view_text(&self) -> String {
        match (&self.arguments_raw, self.state == "pending") {
            (Some(raw), true) => {
                let mut t = self.view(false).to_string();
                t.pop(); // the closing brace
                format!("{t},\"arguments\":{raw}}}")
            }
            _ => self.view(true).to_string(),
        }
    }
}

pub struct TokenInfo {
    pub user: Uuid,
    pub expires: Instant,
    /// The same two moments as wall-clock time, for the session object's `credential.created_at` and `expires_at`.
    pub issued_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
}

pub struct CodeInfo {
    pub sub: String,
    pub nonce: Option<String>,
    pub challenge: String,
    pub redirect_uri: String,
}

#[derive(Default)]
pub struct IdpKnobs {
    /// `"authorize"`: the next /authorize redirects back with `error=access_denied`. `"token"`: the next /token
    /// answers `400 invalid_grant`. Both are one-shot.
    pub next_error: Option<String>,
    /// One-shot: the next id_token carries a wrong nonce.
    pub wrong_nonce: bool,
    /// The `sub` /authorize signs in when there is no `login_hint`.
    pub default_sub: String,
    /// Seconds from now the next id_tokens expire at (sticky; negative gives an already expired token).
    pub exp_in_secs: i64,
}

/// One failure queued by `/control/fail_next`.
pub struct Injected {
    pub status: u16,
    pub code: String,
    pub message: String,
    pub body: Option<Value>,
    pub retry_after: Option<u64>,
    pub bare: bool,
    /// Exact HTTP method this entry applies to; `None` matches any.
    pub method: Option<String>,
    /// Matching requests that pass before the failure is delivered.
    pub skip: usize,
}

/// Requests that reached the tools routes after the grant check, per kind.
#[derive(Default, Clone, Copy)]
pub struct ToolsStats {
    pub gets: usize,
    pub lists: usize,
    pub puts: usize,
    pub deletes: usize,
}

pub struct Inner {
    pub users: Vec<User>,
    /// Delegated access: grants, the switch that makes the routes unknown (an older core), the (delegate, tool) pairs whose
    /// delegate holds no `invoke` on the tool, and the decisions recorded through the delegated decision route.
    pub delegated: crate::delegated::DelegatedState,
    pub tokens: HashMap<String, TokenInfo>,
    pub approvals: Vec<Approval>,
    pub codes: HashMap<String, CodeInfo>,
    pub idp: IdpKnobs,
    pub token_ttl: Duration,
    /// Last `created_at` handed out, in micros, so approvals are strictly ordered.
    pub last_created_micros: i64,
    pub oidc_disabled: bool,
    /// `(after_failures, retry_after)`: this many consecutive failures per username throttle `POST /v1/session`.
    pub login_throttle: Option<(u32, Duration)>,
    /// Consecutive failed logins per username (`""` for OIDC) and the time of the latest.
    pub login_failures: HashMap<String, (u32, Instant)>,
    pub stream_cap: usize,
    pub streams_by_user: HashMap<Uuid, usize>,
    pub stream_total: usize,
    pub decision_delay: Duration,
    pub keepalive: Duration,
    /// Delay before an event stream answers (its headers), and how many were requested.
    pub stream_delay: Duration,
    pub stream_requests: usize,
    /// Failures delivered from the `fail_next` queues.
    pub injected_count: usize,
    pub fail_next: HashMap<String, Vec<Injected>>,
    pub logout_count: usize,
    /// Members of the session object left out (`/control/session_shape`), to see how a client copes with a thinner one.
    pub session_omit: Vec<String>,
    /// The login response carries no `session` member (an older shape): the client must ask `GET /v1/session`.
    pub login_without_session: bool,
    /// `features` members forced to a value (`/control/set_features`); the others follow the fake's real switches.
    pub feature_overrides: BTreeMap<String, bool>,
    pub activity: ActivityState,
    /// The approval events the owner and delegated approvals streams replay from.
    pub approvals_journal: ApprovalJournal,
    /// Registry tools by name, stored as seeded or PUT (the two booleans are added when served).
    pub tools: BTreeMap<String, Value>,
    /// Tools a `DELETE` refuses with 409 `conflict`.
    pub tools_referenced: HashSet<String>,
    pub tools_stats: ToolsStats,
    /// Every 403 of the tools routes has an empty body.
    pub bare_403: bool,
    /// A `PUT` sleeps this long (after the grant check and the stats) before it is processed.
    pub tools_put_delay: Duration,
    pub tools_get_delay: Duration,
    /// When set, every successful tools `PUT` answers exactly this `warnings` member (any JSON values).
    pub tools_warnings: Option<Vec<serde_json::Value>>,
    /// The background task admin routes' rows, children and request bookkeeping.
    pub tasks: crate::tasks::TasksState,
    /// The notice grant routes' rows, API keys and request counters.
    pub notice_grants: crate::notice_grants::NoticeGrantsState,
}

pub struct Shared {
    inner: Mutex<Inner>,
    pub events: broadcast::Sender<Ev>,
    pub activity_events: broadcast::Sender<ActEv>,
    pub idp_url: String,
    /// Cancelled when the `FakeHandle` drops: listeners, streams and delayed decisions all stop.
    pub shutdown: CancellationToken,
}

impl Shared {
    pub fn new(idp_url: String) -> Self {
        Shared {
            inner: Mutex::new(Inner {
                users: vec![],
                delegated: Default::default(),
                tokens: HashMap::new(),
                approvals: vec![],
                codes: HashMap::new(),
                idp: IdpKnobs {
                    default_sub: "default-user".into(),
                    exp_in_secs: 300,
                    ..Default::default()
                },
                token_ttl: Duration::from_secs(3600),
                last_created_micros: 0,
                oidc_disabled: false,
                login_throttle: None,
                login_failures: HashMap::new(),
                stream_cap: 4,
                streams_by_user: HashMap::new(),
                stream_total: 0,
                decision_delay: Duration::ZERO,
                keepalive: Duration::from_secs(15),
                stream_delay: Duration::ZERO,
                stream_requests: 0,
                injected_count: 0,
                fail_next: HashMap::new(),
                logout_count: 0,
                session_omit: vec![],
                login_without_session: false,
                feature_overrides: BTreeMap::new(),
                approvals_journal: ApprovalJournal::new(),
                activity: ActivityState {
                    enabled: true,
                    stream_cap: 4,
                    epoch: new_epoch(),
                    next_seq: 1,
                    next_ord: 1,
                    replay_floor: 1,
                    turns: vec![],
                    streams_by_user: HashMap::new(),
                    stream_total: 0,
                    stream_requests: 0,
                },
                tools: BTreeMap::new(),
                tools_referenced: HashSet::new(),
                tools_stats: ToolsStats::default(),
                bare_403: false,
                tools_put_delay: Duration::ZERO,
                tools_get_delay: Duration::ZERO,
                tools_warnings: None,
                tasks: Default::default(),
                notice_grants: Default::default(),
            }),
            events: broadcast::channel(EVENT_CAPACITY).0,
            activity_events: broadcast::channel(EVENT_CAPACITY).0,
            idp_url,
            shutdown: CancellationToken::new(),
        }
    }

    /// Locks the state after expiring approvals past their deadline, so every reader sees current states.
    pub fn lock(&self) -> MutexGuard<'_, Inner> {
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        self.sweep_locked(&mut g);
        g
    }

    pub fn sweep(&self) {
        drop(self.lock());
    }

    fn sweep_locked(&self, g: &mut Inner) {
        let now = Utc::now();
        let mut resolved = vec![];
        for a in g.approvals.iter_mut() {
            if a.state == "pending" && !a.deciding && a.expires_at <= now {
                a.state = "expired".into();
                a.resolution = Some("timeout".into());
                a.decided_at = Some(now);
                resolved.push((a.owner, a.view(false)));
            }
        }
        for (owner, view) in resolved {
            self.publish_approval(g, owner, view, false);
        }
    }

    /// Numbers an approval event, keeps it in the journal and broadcasts it.
    pub fn publish_approval(&self, g: &mut Inner, owner: Uuid, view: Value, created: bool) {
        let j = &mut g.approvals_journal;
        j.seq += 1;
        let seq = j.seq;
        let ev = if created {
            Ev::Created { seq, owner, view }
        } else {
            Ev::Resolved { seq, owner, view }
        };
        j.held.push_back(ev.clone());
        while j.held.len() > j.cap {
            j.held.pop_front();
        }
        let _ = self.events.send(ev);
    }

    /// Marks approval `id` resolved and broadcasts it. Returns the view, or `None` if it was not pending.
    pub fn resolve_locked(
        &self,
        g: &mut Inner,
        id: Uuid,
        state: &str,
        resolution: &str,
    ) -> Option<Value> {
        let a = g
            .approvals
            .iter_mut()
            .find(|a| a.id == id && a.state == "pending")?;
        a.state = state.into();
        a.resolution = Some(resolution.into());
        a.decided_at = Some(Utc::now());
        a.deciding = false;
        let view = a.view(false);
        let owner = a.owner;
        self.publish_approval(g, owner, view.clone(), false);
        Some(view)
    }
}

impl Inner {
    /// A `created_at` for a new approval: now, but strictly after the previous one.
    pub fn next_created_at(&mut self) -> DateTime<Utc> {
        let micros = Utc::now()
            .timestamp_micros()
            .max(self.last_created_micros + 1);
        self.last_created_micros = micros;
        DateTime::from_timestamp_micros(micros).unwrap_or_else(Utc::now)
    }

    /// The user a live token belongs to.
    pub fn user_for_token(&self, token: &str) -> Option<&User> {
        let t = self.tokens.get(token)?;
        if t.expires <= Instant::now() {
            return None;
        }
        self.users.iter().find(|u| u.id == t.user)
    }
}

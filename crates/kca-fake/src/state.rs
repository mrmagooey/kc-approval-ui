//! Shared in-memory state of the fake: users, tokens, approvals, the event bus and the test knobs.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use chrono::{DateTime, SecondsFormat, Utc};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use tokio::sync::broadcast;
use uuid::Uuid;

pub const CLIENT_ID: &str = "kca-fake-client";
pub const IDP_SECRET: &str = "kca-fake-idp-secret-0123456789abcdef";
/// The coordinator's broadcast buffer holds 256 events; a slower reader gets `reset`.
const EVENT_CAPACITY: usize = 256;

/// Lowercase hex SHA-256 of the compact JSON of `v` with object keys sorted recursively.
pub fn canonical_digest(v: &Value) -> String {
    let mut out = String::new();
    canonical(v, &mut out);
    Sha256::digest(out.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn canonical(v: &Value, out: &mut String) {
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            out.push('{');
            for (i, k) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String(k.clone()).to_string());
                out.push(':');
                canonical(&m[k], out);
            }
            out.push('}');
        }
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                canonical(x, out);
            }
            out.push(']');
        }
        other => out.push_str(&other.to_string()),
    }
}

#[derive(Clone, Debug)]
pub enum Ev {
    Created { owner: Uuid, view: Value },
    Resolved { owner: Uuid, view: Value },
    Reset,
}

pub struct User {
    pub id: Uuid,
    pub username: String,
    pub password: Option<String>,
    /// The OIDC `sub` that maps to this user.
    pub sub: Option<String>,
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
    pub arguments: Value,
    pub digest: String,
    pub turn_id: String,
    pub channel_instance: String,
    pub conversation_ref: String,
    pub created_at: DateTime<Utc>,
    pub expires_at: DateTime<Utc>,
    pub decided_at: Option<DateTime<Utc>>,
    /// A delayed decision is in flight: still `pending`, but no other decision may start.
    pub deciding: bool,
}

fn ts(t: &DateTime<Utc>) -> String {
    t.to_rfc3339_opts(SecondsFormat::Secs, true)
}

impl Approval {
    pub fn key(&self) -> (i64, Uuid) {
        (self.created_at.timestamp_micros(), self.id)
    }

    /// The approval object; `arguments` only when asked (single GET while pending).
    pub fn view(&self, with_arguments: bool) -> Value {
        let mut v = json!({
            "id": self.id, "state": self.state, "resolution": self.resolution, "tool": self.tool,
            "source": self.source, "reasons": self.reasons, "rewritten_by": self.rewritten_by,
            "arguments_sha256": self.digest, "turn_id": self.turn_id,
            "channel_instance": self.channel_instance, "conversation_ref": self.conversation_ref,
            "created_at": ts(&self.created_at), "expires_at": ts(&self.expires_at),
            "decided_at": self.decided_at.as_ref().map(ts),
        });
        if with_arguments && self.state == "pending" {
            v["arguments"] = self.arguments.clone();
        }
        v
    }
}

pub struct TokenInfo {
    pub user: Uuid,
    pub expires: Instant,
}

pub struct CodeInfo {
    pub sub: String,
    pub nonce: Option<String>,
    pub challenge: Option<String>,
    pub method: String,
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
}

pub struct Inner {
    pub users: Vec<User>,
    pub tokens: HashMap<String, TokenInfo>,
    pub approvals: Vec<Approval>,
    pub codes: HashMap<String, CodeInfo>,
    pub idp: IdpKnobs,
    pub token_ttl: Duration,
    pub stream_cap: usize,
    pub streams_by_user: HashMap<Uuid, usize>,
    pub stream_total: usize,
    pub decision_delay: Duration,
    pub keepalive: Duration,
    pub fail_next: HashMap<String, Vec<u16>>,
    pub logout_count: usize,
}

pub struct Shared {
    inner: Mutex<Inner>,
    pub events: broadcast::Sender<Ev>,
    pub idp_url: String,
}

impl Shared {
    pub fn new(idp_url: String) -> Self {
        Shared {
            inner: Mutex::new(Inner {
                users: vec![],
                tokens: HashMap::new(),
                approvals: vec![],
                codes: HashMap::new(),
                idp: IdpKnobs {
                    default_sub: "default-user".into(),
                    ..Default::default()
                },
                token_ttl: Duration::from_secs(3600),
                stream_cap: 4,
                streams_by_user: HashMap::new(),
                stream_total: 0,
                decision_delay: Duration::ZERO,
                keepalive: Duration::from_secs(15),
                fail_next: HashMap::new(),
                logout_count: 0,
            }),
            events: broadcast::channel(EVENT_CAPACITY).0,
            idp_url,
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
        for a in g.approvals.iter_mut() {
            if a.state == "pending" && !a.deciding && a.expires_at <= now {
                a.state = "expired".into();
                a.resolution = Some("timeout".into());
                a.decided_at = Some(now);
                let _ = self.events.send(Ev::Resolved {
                    owner: a.owner,
                    view: a.view(false),
                });
            }
        }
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
        let _ = self.events.send(Ev::Resolved {
            owner: a.owner,
            view: view.clone(),
        });
        Some(view)
    }
}

impl Inner {
    /// The user a live token belongs to.
    pub fn user_for_token(&self, token: &str) -> Option<&User> {
        let t = self.tokens.get(token)?;
        if t.expires <= Instant::now() {
            return None;
        }
        self.users.iter().find(|u| u.id == t.user)
    }
}

//! The in-memory session store: 256-bit random ids, a fixed lifetime from login (no sliding
//! renewal), at most five sessions per user, and an end signal for each session.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use tokio::sync::watch;
use tokio::time::Instant;
use uuid::Uuid;

use crate::secret::SecretString;

/// The session lifetime when the coordinator's session object does not say when it ends (it says so today: one hour).
pub const SESSION_TTL: Duration = Duration::from_secs(3600);
pub const MAX_SESSIONS_PER_USER: usize = 5;
pub const SWEEP_INTERVAL: Duration = Duration::from_secs(1);

/// 256 random bits, base64url. It is a credential: `Debug` is redacted.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct SessionId(String);

impl SessionId {
    pub fn generate() -> SessionId {
        SessionId(random_token())
    }

    /// Accepts only the exact shape `generate` produces; anything else is not a session id.
    pub fn parse(s: &str) -> Option<SessionId> {
        let ok = s.len() == 43
            && s.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
        ok.then(|| SessionId(s.to_string()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for SessionId {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SessionId([redacted])")
    }
}

/// 32 random bytes from the thread CSPRNG, base64url without padding.
pub fn random_token() -> String {
    let mut b = [0u8; 32];
    getrandom::fill(&mut b).expect("the OS random source is available");
    URL_SAFE_NO_PAD.encode(b)
}

/// What the coordinator's session object said about the user, kept for `/api/me`. `None` is "not stated", which is
/// different from `false`: the browser then asks the coordinator instead of deciding.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionMeta {
    pub is_operator: Option<bool>,
    /// The user's grants allow `read` on `admin:tools` (the tools list and detail routes).
    pub can_read_tools: Option<bool>,
    /// The user's grants allow `admin` on `admin:tools` (the tools write routes).
    pub can_edit_tools: Option<bool>,
    /// The user's grants allow `read` on `admin:tasks` (the tasks list and detail routes).
    pub can_read_tasks: Option<bool>,
    /// The user's grants allow `read` on `admin:agent_runs` (the children of a task).
    pub can_read_agent_runs: Option<bool>,
    /// The boolean members of the session object's `features`.
    pub features: std::collections::BTreeMap<String, bool>,
    pub version: Option<String>,
}

#[derive(Clone)]
pub struct Session {
    pub principal: Uuid,
    pub username: String,
    pub token: SecretString,
    pub expires_at: Instant,
    /// The same moment as unix seconds, for `/api/me`.
    pub expires_at_unix: u64,
    pub meta: SessionMeta,
}

impl Session {
    pub fn remaining(&self) -> Duration {
        self.expires_at.saturating_duration_since(Instant::now())
    }
}

struct Entry {
    session: Session,
    end: watch::Sender<bool>,
}

#[derive(Default)]
struct Inner {
    map: HashMap<SessionId, Entry>,
    /// Session ids per principal, oldest first.
    by_principal: HashMap<Uuid, VecDeque<SessionId>>,
}

impl Inner {
    fn take(&mut self, id: &SessionId) -> Option<Session> {
        let e = self.map.remove(id)?;
        if let Some(q) = self.by_principal.get_mut(&e.session.principal) {
            q.retain(|x| x != id);
            if q.is_empty() {
                self.by_principal.remove(&e.session.principal);
            }
        }
        e.end.send_replace(true);
        Some(e.session)
    }

    fn sweep(&mut self, now: Instant) -> usize {
        let expired: Vec<SessionId> = self
            .map
            .iter()
            .filter(|(_, e)| e.session.expires_at <= now)
            .map(|(k, _)| k.clone())
            .collect();
        for id in &expired {
            self.take(id);
        }
        expired.len()
    }
}

struct Shared {
    ttl: Duration,
    inner: Mutex<Inner>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Clone)]
pub struct Sessions {
    shared: Arc<Shared>,
}

impl Sessions {
    pub fn new(ttl: Duration) -> Sessions {
        Sessions {
            shared: Arc::new(Shared {
                ttl,
                inner: Mutex::new(Inner::default()),
            }),
        }
    }

    /// Creates a session. When the user already has five, the oldest are evicted (their end
    /// signal fires) and their upstream tokens are returned so the caller can log them out.
    pub fn create(
        &self,
        principal: Uuid,
        username: &str,
        token: SecretString,
    ) -> (SessionId, Vec<SecretString>) {
        self.create_with(principal, username, token, SessionMeta::default(), None)
    }

    /// Like `create`, with the coordinator's session object: the session ends when the coordinator's does
    /// (`expires_at_ms`, unix milliseconds; already past is an already ended session). Without it, the configured
    /// lifetime applies.
    pub fn create_with(
        &self,
        principal: Uuid,
        username: &str,
        token: SecretString,
        meta: SessionMeta,
        expires_at_ms: Option<i64>,
    ) -> (SessionId, Vec<SecretString>) {
        let now = Instant::now();
        let id = SessionId::generate();
        let wall_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as u64);
        let (life, unix) = match expires_at_ms {
            Some(e) => {
                let e = u64::try_from(e).unwrap_or(0);
                (Duration::from_millis(e.saturating_sub(wall_ms)), e / 1000)
            }
            None => (
                self.shared.ttl,
                (wall_ms + self.shared.ttl.as_millis() as u64) / 1000,
            ),
        };
        let session = Session {
            principal,
            username: username.to_string(),
            token,
            expires_at: now + life,
            expires_at_unix: unix,
            meta,
        };
        let mut g = self.shared.lock();
        g.sweep(now);
        let mut evicted = Vec::new();
        // The queue entry goes first, unconditionally, so the loop always makes progress.
        while let Some(oldest) = g
            .by_principal
            .get_mut(&principal)
            .filter(|q| q.len() >= MAX_SESSIONS_PER_USER)
            .and_then(|q| q.pop_front())
        {
            if let Some(s) = g.take(&oldest) {
                evicted.push(s.token);
            }
        }
        g.by_principal
            .entry(principal)
            .or_default()
            .push_back(id.clone());
        g.map.insert(
            id.clone(),
            Entry {
                session,
                end: watch::channel(false).0,
            },
        );
        (id, evicted)
    }

    /// The live session, or `None` once it has expired (which also ends it).
    pub fn get(&self, id: &SessionId) -> Option<Session> {
        let mut g = self.shared.lock();
        let expired = g.map.get(id)?.session.expires_at <= Instant::now();
        if expired {
            g.take(id);
            return None;
        }
        g.map.get(id).map(|e| e.session.clone())
    }

    pub fn remove(&self, id: &SessionId) -> Option<Session> {
        self.shared.lock().take(id)
    }

    /// The principal's most recently created live session.
    pub fn newest_for(&self, principal: Uuid) -> Option<(SessionId, SecretString)> {
        let mut g = self.shared.lock();
        g.sweep(Instant::now());
        let id = g.by_principal.get(&principal)?.back()?.clone();
        let token = g.map.get(&id)?.session.token.clone();
        Some((id, token))
    }

    /// `true` once the session has ended (expiry, logout or eviction). For a session that does
    /// not exist, it is already `true`.
    pub fn subscribe_end(&self, id: &SessionId) -> watch::Receiver<bool> {
        match self.shared.lock().map.get(id) {
            Some(e) => e.end.subscribe(),
            None => watch::channel(true).1,
        }
    }

    /// Ends every expired session now; returns how many.
    pub fn sweep(&self) -> usize {
        self.shared.lock().sweep(Instant::now())
    }

    /// Sweeps on an interval until the last `Sessions` handle is dropped.
    pub fn spawn_sweeper(&self, every: Duration) -> tokio::task::JoinHandle<()> {
        let weak = Arc::downgrade(&self.shared);
        tokio::spawn(async move {
            let mut t = tokio::time::interval(every);
            loop {
                t.tick().await;
                let Some(shared) = weak.upgrade() else { return };
                shared.lock().sweep(Instant::now());
            }
        })
    }

    #[cfg(test)]
    fn len(&self) -> usize {
        self.shared.lock().map.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tok(s: &str) -> SecretString {
        SecretString::new(s)
    }

    #[test]
    fn ids_are_256_bit_and_parse_back() {
        let a = SessionId::generate();
        let b = SessionId::generate();
        assert_ne!(a, b);
        assert_eq!(a.as_str().len(), 43);
        assert_eq!(SessionId::parse(a.as_str()), Some(a.clone()));
        assert!(SessionId::parse("short").is_none());
        assert!(SessionId::parse(&"a=".repeat(22)).is_none());
        assert!(!format!("{a:?}").contains(a.as_str()));
    }

    #[tokio::test(start_paused = true)]
    async fn create_get_remove() {
        let s = Sessions::new(Duration::from_secs(60));
        let p = Uuid::new_v4();
        let (id, ev) = s.create(p, "alice", tok("t1"));
        assert!(ev.is_empty());
        let got = s.get(&id).unwrap();
        assert_eq!((got.principal, got.username.as_str()), (p, "alice"));
        assert_eq!(got.token.expose(), "t1");
        let end = s.subscribe_end(&id);
        assert!(!*end.borrow());
        assert!(s.remove(&id).is_some());
        assert!(s.get(&id).is_none() && s.remove(&id).is_none());
        assert!(*end.borrow());
        assert!(*s.subscribe_end(&id).borrow());
    }

    #[tokio::test(start_paused = true)]
    async fn expires_without_renewal_and_signals() {
        let s = Sessions::new(Duration::from_secs(60));
        let (id, _) = s.create(Uuid::new_v4(), "a", tok("t"));
        let end = s.subscribe_end(&id);
        tokio::time::advance(Duration::from_secs(59)).await;
        assert!(s.get(&id).is_some(), "reads do not extend or end it early");
        assert!(s.get(&id).unwrap().remaining() <= Duration::from_secs(1));
        tokio::time::advance(Duration::from_secs(2)).await;
        assert!(s.get(&id).is_none());
        assert!(*end.borrow());
        assert_eq!(s.len(), 0);
    }

    #[tokio::test(start_paused = true)]
    async fn sweeper_ends_expired_sessions_and_stops_with_the_store() {
        let s = Sessions::new(Duration::from_secs(5));
        let h = s.spawn_sweeper(Duration::from_secs(1));
        let (id, _) = s.create(Uuid::new_v4(), "a", tok("t"));
        let mut end = s.subscribe_end(&id);
        tokio::time::timeout(Duration::from_secs(10), end.wait_for(|v| *v))
            .await
            .expect("end signal fired by the sweeper")
            .unwrap();
        assert_eq!(s.len(), 0);
        drop(s);
        tokio::time::advance(Duration::from_secs(2)).await;
        h.await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn sixth_session_evicts_the_oldest_only_for_that_user() {
        let s = Sessions::new(Duration::from_secs(600));
        let (p, other) = (Uuid::new_v4(), Uuid::new_v4());
        let (o, _) = s.create(other, "bob", tok("bob"));
        let mut ids = vec![];
        for i in 0..5 {
            let (id, ev) = s.create(p, "alice", tok(&format!("t{i}")));
            assert!(ev.is_empty());
            ids.push(id);
            tokio::time::advance(Duration::from_millis(10)).await;
        }
        let ends: Vec<_> = ids.iter().map(|i| s.subscribe_end(i)).collect();
        let (new, ev) = s.create(p, "alice", tok("t5"));
        assert_eq!(ev.len(), 1);
        assert_eq!(ev[0].expose(), "t0");
        assert!(*ends[0].borrow());
        assert!(ends[1..].iter().all(|e| !*e.borrow()));
        assert!(s.get(&ids[0]).is_none() && s.get(&new).is_some() && s.get(&o).is_some());
        assert_eq!(s.newest_for(p).unwrap().1.expose(), "t5");
        assert_eq!(s.newest_for(other).unwrap().0, o);
        assert!(s.newest_for(Uuid::new_v4()).is_none());
    }

    #[tokio::test(start_paused = true)]
    async fn newest_for_skips_expired_and_removed() {
        let s = Sessions::new(Duration::from_secs(60));
        let p = Uuid::new_v4();
        let (a, _) = s.create(p, "a", tok("a"));
        tokio::time::advance(Duration::from_secs(30)).await;
        let (b, _) = s.create(p, "a", tok("b"));
        assert_eq!(s.newest_for(p).unwrap().0, b);
        s.remove(&b);
        assert_eq!(s.newest_for(p).unwrap().0, a);
        tokio::time::advance(Duration::from_secs(40)).await;
        assert!(s.newest_for(p).is_none());
    }
}

//! The BFF's own sign-in limiters. Keys are the client IP (IPv6 per /64) and the username. Each
//! key gets three consecutive failures free, then an exponential backoff capped at 15 minutes.
//! Budget is reserved before the upstream call, so attempts in flight count against it.

use std::collections::{HashMap, VecDeque};
use std::hash::Hash;
use std::net::{IpAddr, Ipv6Addr};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::time::Instant;

pub const FREE_FAILURES: u32 = 3;
pub const BASE_DELAY: Duration = Duration::from_secs(15);
pub const MAX_DELAY: Duration = Duration::from_secs(15 * 60);
/// A key with no failure for this long (and nothing in flight) is forgotten.
pub const FORGET_AFTER: Duration = Duration::from_secs(30 * 60);
pub const MAX_KEYS: usize = 10_000;
pub const MAX_USERNAME_KEY: usize = 256;
/// What a caller is told to wait when the cause is concurrency, not backoff.
const BUSY_WAIT: Duration = Duration::from_secs(1);
/// The table is full of backed-off keys, so a new key cannot be tracked: deny.
const FULL_WAIT: Duration = Duration::from_secs(60);

pub const OIDC_START_PER_MINUTE: usize = 10;
const OIDC_WINDOW: Duration = Duration::from_secs(60);

/// Canonical IP key: IPv4-mapped IPv6 becomes IPv4, IPv6 counts per /64.
pub fn ip_key(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => {
            let mut m = [0u8; 16];
            m[..8].copy_from_slice(&v6.octets()[..8]);
            IpAddr::V6(Ipv6Addr::from(m))
        }
        v4 => v4,
    }
}

/// The wait after `failures` consecutive failures (zero while still within the free budget).
pub fn backoff(failures: u32) -> Duration {
    if failures < FREE_FAILURES {
        return Duration::ZERO;
    }
    let shift = (failures - FREE_FAILURES).min(16);
    BASE_DELAY.saturating_mul(1 << shift).min(MAX_DELAY)
}

struct Entry {
    failures: u32,
    last_failure: Option<Instant>,
    blocked_until: Option<Instant>,
    inflight: u32,
    /// Monotonic recency stamp; the smallest is evicted first.
    stamp: u64,
}

impl Entry {
    fn forgotten(&self, now: Instant) -> bool {
        self.inflight == 0
            && self
                .last_failure
                .is_none_or(|t| now.saturating_duration_since(t) >= FORGET_AFTER)
    }

    fn backed_off(&self, now: Instant) -> bool {
        self.blocked_until.is_some_and(|b| b > now)
    }
}

struct Table<K> {
    map: HashMap<K, Entry>,
}

impl<K: Hash + Eq + Clone> Table<K> {
    fn new() -> Self {
        Table {
            map: HashMap::new(),
        }
    }

    /// How long a new attempt for `k` must wait, if it must.
    fn wait(&mut self, k: &K, now: Instant) -> Option<Duration> {
        if self.map.get(k).is_some_and(|e| e.forgotten(now)) {
            self.map.remove(k);
        }
        match self.map.get(k) {
            Some(e) => {
                if let Some(b) = e.blocked_until.filter(|b| *b > now) {
                    return Some(b - now);
                }
                let allowed = if e.failures < FREE_FAILURES {
                    FREE_FAILURES - e.failures
                } else {
                    1
                };
                (e.inflight >= allowed).then_some(BUSY_WAIT)
            }
            None => {
                if self.map.len() >= MAX_KEYS && !self.make_room(now) {
                    return Some(FULL_WAIT);
                }
                None
            }
        }
    }

    /// Frees one slot: forgotten keys first, then the least recently used key that is neither
    /// backed off nor in flight. False when every key is protected.
    fn make_room(&mut self, now: Instant) -> bool {
        self.map.retain(|_, e| !e.forgotten(now));
        if self.map.len() < MAX_KEYS {
            return true;
        }
        let victim = self
            .map
            .iter()
            .filter(|(_, e)| e.inflight == 0 && !e.backed_off(now))
            .min_by_key(|(_, e)| e.stamp)
            .map(|(k, _)| k.clone());
        match victim {
            Some(k) => {
                self.map.remove(&k);
                true
            }
            None => false,
        }
    }

    fn reserve(&mut self, k: &K, stamp: u64) {
        let e = self.map.entry(k.clone()).or_insert(Entry {
            failures: 0,
            last_failure: None,
            blocked_until: None,
            inflight: 0,
            stamp,
        });
        e.inflight += 1;
        e.stamp = stamp;
    }

    fn unreserve(&mut self, k: &K) {
        if let Some(e) = self.map.get_mut(k) {
            e.inflight = e.inflight.saturating_sub(1);
            if e.inflight == 0 && e.failures == 0 {
                self.map.remove(k);
            }
        }
    }

    fn record_failure(&mut self, k: &K, now: Instant) {
        if let Some(e) = self.map.get_mut(k) {
            if e.last_failure
                .is_some_and(|t| now.saturating_duration_since(t) >= FORGET_AFTER)
            {
                e.failures = 0;
            }
            e.failures = e.failures.saturating_add(1);
            e.last_failure = Some(now);
            let d = backoff(e.failures);
            e.blocked_until = (!d.is_zero()).then(|| now + d);
        }
    }

    fn clear(&mut self, k: &K) {
        if let Some(e) = self.map.get_mut(k) {
            e.failures = 0;
            e.last_failure = None;
            e.blocked_until = None;
            if e.inflight == 0 {
                self.map.remove(k);
            }
        }
    }
}

struct Inner {
    ips: Table<IpAddr>,
    users: Table<String>,
    stamp: u64,
}

#[derive(Clone)]
pub struct LoginLimiter {
    inner: Arc<Mutex<Inner>>,
}

impl Default for LoginLimiter {
    fn default() -> Self {
        Self::new()
    }
}

fn user_key(username: &str) -> String {
    let mut end = username.len().min(MAX_USERNAME_KEY);
    while !username.is_char_boundary(end) {
        end -= 1;
    }
    username[..end].to_string()
}

impl LoginLimiter {
    pub fn new() -> Self {
        LoginLimiter {
            inner: Arc::new(Mutex::new(Inner {
                ips: Table::new(),
                users: Table::new(),
                stamp: 0,
            })),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Reserves one attempt for this IP and username, or says how long to wait. Resolve the
    /// reservation with `success`, `failure` or `release`; dropping it counts as a failure.
    pub fn reserve(&self, ip: IpAddr, username: &str) -> Result<Reservation, Duration> {
        let now = Instant::now();
        let (ip, user) = (ip_key(ip), user_key(username));
        let mut g = self.lock();
        let w_ip = g.ips.wait(&ip, now);
        let w_user = g.users.wait(&user, now);
        if let Some(w) = w_ip.into_iter().chain(w_user).max() {
            return Err(w);
        }
        g.stamp += 1;
        let stamp = g.stamp;
        g.ips.reserve(&ip, stamp);
        g.users.reserve(&user, stamp);
        Ok(Reservation {
            limiter: self.clone(),
            ip,
            user,
            done: false,
        })
    }

    #[cfg(test)]
    fn tracked(&self) -> (usize, usize) {
        let g = self.lock();
        (g.ips.map.len(), g.users.map.len())
    }
}

enum Outcome {
    Success,
    Failure,
    Release,
}

#[must_use = "resolve with success(), failure() or release()"]
pub struct Reservation {
    limiter: LoginLimiter,
    ip: IpAddr,
    user: String,
    done: bool,
}

impl Reservation {
    fn finish(&mut self, outcome: Outcome) {
        if std::mem::replace(&mut self.done, true) {
            return;
        }
        let now = Instant::now();
        let mut g = self.limiter.lock();
        // Recorded while the attempt is still counted in flight, so the entry cannot vanish
        // between the two steps.
        match outcome {
            Outcome::Failure => {
                g.ips.record_failure(&self.ip, now);
                g.users.record_failure(&self.user, now);
            }
            // A correct password clears the username's failures, never the IP's: someone with
            // an account of their own must not reset their budget for guessing others.
            Outcome::Success => g.users.clear(&self.user),
            Outcome::Release => {}
        }
        g.ips.unreserve(&self.ip);
        g.users.unreserve(&self.user);
    }

    /// Wrong credentials.
    pub fn failure(mut self) {
        self.finish(Outcome::Failure);
    }

    /// Right credentials.
    pub fn success(mut self) {
        self.finish(Outcome::Success);
    }

    /// Nothing was decided (upstream unavailable or throttled): no failure is counted.
    pub fn release(mut self) {
        self.finish(Outcome::Release);
    }
}

impl Drop for Reservation {
    /// An abandoned attempt (a cancelled handler) counts as a failure.
    fn drop(&mut self) {
        self.finish(Outcome::Failure);
    }
}

/// `GET /auth/oidc/start`: at most ten per minute per client IP.
#[derive(Clone, Default)]
pub struct OidcStartLimiter {
    inner: Arc<Mutex<HashMap<IpAddr, VecDeque<Instant>>>>,
}

impl OidcStartLimiter {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn check(&self, ip: IpAddr) -> Result<(), Duration> {
        let now = Instant::now();
        let ip = ip_key(ip);
        let mut g = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let live = |t: &Instant| now.saturating_duration_since(*t) < OIDC_WINDOW;
        if !g.contains_key(&ip) && g.len() >= MAX_KEYS {
            g.retain(|_, q| q.back().is_some_and(live));
            if g.len() >= MAX_KEYS {
                let oldest = g
                    .iter()
                    .min_by_key(|(_, q)| q.back().copied())
                    .map(|(k, _)| *k);
                if let Some(k) = oldest {
                    g.remove(&k);
                }
            }
        }
        let q = g.entry(ip).or_default();
        while q.front().is_some_and(|t| !live(t)) {
            q.pop_front();
        }
        if q.len() >= OIDC_START_PER_MINUTE {
            let first = *q.front().expect("non-empty");
            return Err((first + OIDC_WINDOW)
                .saturating_duration_since(now)
                .max(BUSY_WAIT));
        }
        q.push_back(now);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(n: u8) -> IpAddr {
        IpAddr::from([10, 0, 0, n])
    }

    async fn advance(d: Duration) {
        tokio::time::advance(d).await;
    }

    #[test]
    fn backoff_schedule() {
        assert_eq!(backoff(0), Duration::ZERO);
        assert_eq!(backoff(2), Duration::ZERO);
        assert_eq!(backoff(3), Duration::from_secs(15));
        assert_eq!(backoff(4), Duration::from_secs(30));
        assert_eq!(backoff(5), Duration::from_secs(60));
        assert_eq!(backoff(9), MAX_DELAY);
        assert_eq!(backoff(10_000), MAX_DELAY);
    }

    #[tokio::test(start_paused = true)]
    async fn three_failures_are_free_then_the_key_backs_off() {
        let l = LoginLimiter::new();
        for _ in 0..3 {
            l.reserve(ip(1), "alice").unwrap().failure();
        }
        let wait = l.reserve(ip(1), "alice").err().unwrap();
        assert_eq!(wait, Duration::from_secs(15));
        // Both keys are backed off independently: a new user on the same IP, and the same user
        // from a new IP, are refused too.
        assert!(l.reserve(ip(1), "bob").is_err());
        assert!(l.reserve(ip(2), "alice").is_err());
        assert!(l.reserve(ip(2), "bob").is_ok());
        advance(Duration::from_secs(16)).await;
        l.reserve(ip(1), "alice").unwrap().failure();
        assert_eq!(
            l.reserve(ip(1), "alice").err().unwrap(),
            Duration::from_secs(30)
        );
    }

    #[tokio::test(start_paused = true)]
    async fn success_clears_the_username_but_not_the_ip() {
        let l = LoginLimiter::new();
        l.reserve(ip(1), "alice").unwrap().failure();
        l.reserve(ip(1), "alice").unwrap().failure();
        l.reserve(ip(1), "alice").unwrap().success();
        l.reserve(ip(2), "alice").unwrap().failure();
        l.reserve(ip(2), "alice").unwrap().failure();
        // alice was cleared, so ip 2 has only its own two failures against alice's fresh count.
        assert!(l.reserve(ip(2), "alice").is_ok());
        // ip 1 still carries two failures: one more backs it off for every username.
        l.reserve(ip(1), "carol").unwrap().failure();
        assert!(l.reserve(ip(1), "dave").is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn in_flight_attempts_count_and_release_does_not() {
        let l = LoginLimiter::new();
        let held: Vec<_> = (0..3).map(|_| l.reserve(ip(1), "alice").unwrap()).collect();
        assert_eq!(l.reserve(ip(1), "alice").err(), Some(BUSY_WAIT));
        for r in held {
            r.release();
        }
        assert_eq!(l.tracked(), (0, 0), "released attempts leave no trace");
        assert!(l.reserve(ip(1), "alice").is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn concurrent_tasks_cannot_overshoot_the_budget() {
        let l = LoginLimiter::new();
        let mut tasks = vec![];
        for _ in 0..50 {
            let l = l.clone();
            tasks.push(tokio::spawn(async move {
                match l.reserve(ip(9), "victim") {
                    Ok(r) => {
                        tokio::task::yield_now().await;
                        r.failure();
                        true
                    }
                    Err(_) => false,
                }
            }));
        }
        let mut admitted = 0;
        for t in tasks {
            admitted += usize::from(t.await.unwrap());
        }
        assert_eq!(admitted, 3);
    }

    #[tokio::test(start_paused = true)]
    async fn dropping_a_reservation_counts_as_a_failure() {
        let l = LoginLimiter::new();
        for _ in 0..3 {
            drop(l.reserve(ip(1), "alice").unwrap());
        }
        assert!(l.reserve(ip(1), "alice").is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn idle_keys_are_forgotten() {
        let l = LoginLimiter::new();
        for _ in 0..3 {
            l.reserve(ip(1), "alice").unwrap().failure();
        }
        advance(FORGET_AFTER + Duration::from_secs(1)).await;
        let r = l.reserve(ip(1), "alice").unwrap();
        r.failure();
        // A fresh count: one failure only, so two more are still free.
        assert!(l.reserve(ip(1), "alice").is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn map_is_capped_and_idle_keys_go_first() {
        let l = LoginLimiter::new();
        // 10 000 distinct usernames with one failure each (from distinct IPs, so no backoff).
        for i in 0..MAX_KEYS {
            let a = IpAddr::from([10, (i >> 16) as u8, (i >> 8) as u8, i as u8]);
            l.reserve(a, &format!("u{i}")).unwrap().failure();
        }
        assert_eq!(l.tracked(), (MAX_KEYS, MAX_KEYS));
        // Another key makes room by evicting the least recently used one.
        l.reserve(ip(250), "newcomer").unwrap().failure();
        assert_eq!(l.tracked(), (MAX_KEYS, MAX_KEYS));
        assert!(l.lock().users.map.contains_key("newcomer"));
        assert!(!l.lock().users.map.contains_key("u0"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_table_full_of_backed_off_keys_denies_new_keys() {
        let l = LoginLimiter::new();
        for i in 0..MAX_KEYS {
            let u = format!("u{i}");
            for _ in 0..3 {
                let a = IpAddr::from([10, (i >> 16) as u8, (i >> 8) as u8, i as u8]);
                l.reserve(a, &u).unwrap().failure();
            }
        }
        assert_eq!(l.reserve(ip(250), "newcomer").err(), Some(FULL_WAIT));
        // Once the backoffs lift, the table makes room again.
        advance(Duration::from_secs(16)).await;
        assert!(l.reserve(ip(250), "newcomer").is_ok());
    }

    #[tokio::test(start_paused = true)]
    async fn long_usernames_share_one_bounded_key() {
        let l = LoginLimiter::new();
        let long = "é".repeat(5000);
        l.reserve(ip(1), &long).unwrap().failure();
        assert!(l
            .lock()
            .users
            .map
            .keys()
            .all(|k| k.len() <= MAX_USERNAME_KEY));
    }

    #[test]
    fn ipv6_counts_per_64() {
        let a: IpAddr = "2001:db8::1".parse().unwrap();
        let b: IpAddr = "2001:db8::ffff".parse().unwrap();
        let c: IpAddr = "2001:db8:0:1::1".parse().unwrap();
        assert_eq!(ip_key(a), ip_key(b));
        assert_ne!(ip_key(a), ip_key(c));
        let mapped: IpAddr = "::ffff:10.0.0.1".parse().unwrap();
        assert_eq!(ip_key(mapped), ip(1));
    }

    #[tokio::test(start_paused = true)]
    async fn oidc_start_is_ten_per_minute_per_ip() {
        let l = OidcStartLimiter::new();
        for _ in 0..10 {
            l.check(ip(1)).unwrap();
        }
        let wait = l.check(ip(1)).unwrap_err();
        assert!(wait <= OIDC_WINDOW && wait >= BUSY_WAIT);
        l.check(ip(2)).unwrap();
        advance(Duration::from_secs(61)).await;
        l.check(ip(1)).unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn oidc_start_map_is_capped() {
        let l = OidcStartLimiter::new();
        for i in 0..MAX_KEYS + 5 {
            l.check(IpAddr::from([10, (i >> 16) as u8, (i >> 8) as u8, i as u8]))
                .unwrap();
        }
        assert!(l.inner.lock().unwrap().len() <= MAX_KEYS);
    }
}

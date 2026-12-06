//! Sign-in routes: local login, OIDC start and callback (authorization code with PKCE S256),
//! logout and the login-method discovery. Also the session cookie helpers and the extractor
//! other routes use to require a session.
//!
//! Nothing here logs bodies, query strings, tokens, passwords or codes, and no IdP text is ever
//! shown to the browser.

use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::{Mutex, PoisonError};
use std::time::Duration;

use axum::extract::{ConnectInfo, FromRequestParts, State};
use axum::http::request::Parts;
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use bytes::Bytes;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use tokio::time::Instant;

use crate::checks::client_ip;
use crate::config::{Config, OidcConfig};
use crate::errors::ApiError;
use crate::http::AppState;
use crate::secret::SecretString;
use crate::session::{random_token, Session, SessionId};
use crate::upstream::{self, UpstreamError};

/// Login-state cookie name: `__Host-` on https origins (no sibling-subdomain cookie tossing).
pub fn login_cookie_name(config: &Config) -> &'static str {
    if config.secure {
        "__Host-kca_login"
    } else {
        "kca_login"
    }
}
pub const LOGIN_COOKIE_MAX_AGE: u64 = 600;
pub const PENDING_TTL: Duration = Duration::from_secs(600);
pub const MAX_PENDING: usize = 1_000;
const IDP_CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const IDP_TOTAL_TIMEOUT: Duration = Duration::from_secs(15);
/// The best-effort upstream logout of a user's own session must not hold the response long.
const LOGOUT_WAIT: Duration = Duration::from_secs(5);
/// Bound on the upstream logout of a token whose session object could not be read.
const DROP_TOKEN_WAIT: Duration = Duration::from_secs(3);

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/auth/methods", get(methods))
        .route("/auth/login", post(login))
        .route("/auth/logout", post(logout))
        .route("/auth/oidc/start", get(oidc_start))
        .route("/auth/oidc/callback", get(oidc_callback))
}

// ---- cookies and the session extractor -------------------------------------------------------

/// `__Host-kca_session` on https origins, `kca_session` otherwise.
pub fn session_cookie_name(config: &Config) -> &'static str {
    if config.secure {
        "__Host-kca_session"
    } else {
        "kca_session"
    }
}

fn cookie(config: &Config, name: &str, value: &str, max_age: u64) -> HeaderValue {
    let secure = if config.secure { "; Secure" } else { "" };
    HeaderValue::from_str(&format!(
        "{name}={value}; Path=/; Max-Age={max_age}; HttpOnly; SameSite=Lax{secure}"
    ))
    .expect("cookie values are base64url")
}

/// `Set-Cookie` for a new session; Max-Age is the time the session has left.
pub fn session_cookie(config: &Config, id: &SessionId, remaining: Duration) -> HeaderValue {
    let secs = remaining.as_secs() + u64::from(remaining.subsec_nanos() > 0);
    cookie(
        config,
        session_cookie_name(config),
        id.as_str(),
        secs.max(1),
    )
}

pub fn clear_session_cookie(config: &Config) -> HeaderValue {
    cookie(config, session_cookie_name(config), "", 0)
}

fn clear_login_cookie(config: &Config) -> HeaderValue {
    cookie(config, login_cookie_name(config), "", 0)
}

/// The value of the first cookie called `name`.
pub fn cookie_value<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .filter_map(|p| p.trim().split_once('='))
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v)
}

/// The session id the request carries, if it has one of the right shape.
pub fn session_id_from(headers: &HeaderMap, config: &Config) -> Option<SessionId> {
    cookie_value(headers, session_cookie_name(config)).and_then(SessionId::parse)
}

/// Requires a live session. Rejects with `401 session_expired`.
pub struct AuthedSession {
    pub id: SessionId,
    pub session: Session,
}

#[axum::async_trait]
impl FromRequestParts<AppState> for AuthedSession {
    type Rejection = ApiError;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let id =
            session_id_from(&parts.headers, &state.config).ok_or_else(ApiError::session_expired)?;
        let session = state
            .sessions
            .get(&id)
            .ok_or_else(ApiError::session_expired)?;
        Ok(AuthedSession { id, session })
    }
}

fn request_ip(headers: &HeaderMap, peer: Option<ConnectInfo<SocketAddr>>, hops: usize) -> IpAddr {
    let peer = peer.map_or_else(
        || {
            tracing::warn!("no peer address on the request; rate limits share one key");
            IpAddr::V4(Ipv4Addr::UNSPECIFIED)
        },
        |c| c.0.ip(),
    );
    client_ip(headers, peer, hops)
}

fn retry_after(w: Duration) -> HeaderValue {
    let secs = w.as_secs() + u64::from(w.subsec_nanos() > 0);
    HeaderValue::from(secs.max(1))
}

fn throttled(w: Duration) -> Response {
    let mut r = ApiError::login_throttled().into_response();
    r.headers_mut().insert(header::RETRY_AFTER, retry_after(w));
    r
}

// ---- finishing a sign-in ---------------------------------------------------------------------

/// Turns a fresh upstream token into a session. If the session object cannot be read the token is dropped (logged out
/// upstream, best effort) and no session exists.
///
/// A session the request already carried (`previous`) is replaced: it is removed just before the
/// new one is created (so it does not cost a slot) and logged out upstream in a spawned task.
/// What a failed upstream call looked like, for the log: the status and error code, never a body.
fn upstream_failure(e: &UpstreamError) -> String {
    match e {
        UpstreamError::Status(s, body) => format!(
            "status {} code {}",
            s.as_u16(),
            crate::upstream::error_code(body).unwrap_or_default()
        ),
        other => format!("{other:?}"),
    }
}

async fn establish(
    state: &AppState,
    login: upstream::Login,
    previous: Option<SessionId>,
) -> Result<(SessionId, Duration), ()> {
    let token = login.token;
    // The session object that came with the login; when it is missing or unreadable, ask for it.
    let who = match login.info {
        Some(w) => w,
        None => match state.upstream.session(&token).await {
            Ok(w) => w,
            Err(e) => {
                tracing::warn!(error = %upstream_failure(&e), "sign-in: the follow-up GET /v1/session failed");
                let _ = tokio::time::timeout(DROP_TOKEN_WAIT, state.upstream.logout(&token)).await;
                return Err(());
            }
        },
    };
    let replaced = previous.and_then(|p| state.sessions.remove(&p));
    let (id, mut evicted) = state.sessions.create_with(
        who.user_id,
        &who.username,
        token,
        who.meta,
        who.expires_at_ms,
    );
    evicted.extend(replaced.map(|s| s.token));
    for t in evicted {
        let up = state.upstream.clone();
        tokio::spawn(async move { up.logout(&t).await });
    }
    let remaining = state
        .sessions
        .get(&id)
        .map_or(Duration::ZERO, |s| s.remaining());
    Ok((id, remaining))
}

// ---- GET /auth/methods -----------------------------------------------------------------------

async fn methods(State(st): State<AppState>) -> Response {
    Json(serde_json::json!({"local": st.config.local_login, "oidc": st.config.oidc.is_some()}))
        .into_response()
}

// ---- POST /auth/login ------------------------------------------------------------------------

#[derive(Deserialize)]
struct LoginBody {
    username: String,
    password: String,
}

fn parse_login(headers: &HeaderMap, body: &[u8]) -> Result<LoginBody, ApiError> {
    let ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    let bad = || {
        ApiError::new(
            StatusCode::BAD_REQUEST,
            "bad_request",
            "username and password are required",
        )
    };
    match ct.as_str() {
        "application/json" => serde_json::from_slice(body).map_err(|_| bad()),
        "application/x-www-form-urlencoded" => {
            let mut m: HashMap<String, String> = HashMap::new();
            for (k, v) in url::form_urlencoded::parse(body) {
                m.entry(k.into_owned()).or_insert_with(|| v.into_owned());
            }
            match (m.remove("username"), m.remove("password")) {
                (Some(username), Some(password)) => Ok(LoginBody { username, password }),
                _ => Err(bad()),
            }
        }
        _ => Err(ApiError::new(
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "unsupported_media_type",
            "send JSON or a form",
        )),
    }
}

async fn login(
    State(st): State<AppState>,
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    if !st.config.local_login {
        return ApiError::new(
            StatusCode::FORBIDDEN,
            "local_login_disabled",
            "password sign-in is not enabled",
        )
        .into_response();
    }
    let creds = match parse_login(&headers, &body) {
        Ok(c) => c,
        Err(e) => return e.into_response(),
    };
    let password = SecretString::new(creds.password);
    let ip = request_ip(&headers, peer, st.config.trusted_proxy_hops);
    let reservation = match st.login_limiter.reserve(ip, &creds.username) {
        Ok(r) => r,
        Err(wait) => return throttled(wait),
    };
    match st
        .upstream
        .authenticate_local(&creds.username, &password)
        .await
    {
        Ok(login) => {
            reservation.success();
            match establish(&st, login, session_id_from(&headers, &st.config)).await {
                Ok((id, remaining)) => (
                    StatusCode::NO_CONTENT,
                    [(
                        header::SET_COOKIE,
                        session_cookie(&st.config, &id, remaining),
                    )],
                )
                    .into_response(),
                Err(()) => ApiError::upstream_unavailable().into_response(),
            }
        }
        Err(UpstreamError::Unauthorized) => {
            reservation.failure();
            ApiError::new(StatusCode::UNAUTHORIZED, "login_failed", "sign-in failed")
                .into_response()
        }
        Err(UpstreamError::Throttled { retry_after: w }) => {
            reservation.release();
            throttled(w)
        }
        Err(
            e @ (UpstreamError::OidcDisabled
            | UpstreamError::Status(..)
            | UpstreamError::Unavailable),
        ) => {
            tracing::warn!(error = %upstream_failure(&e), "sign-in: the coordinator's authenticate failed");
            reservation.release();
            ApiError::upstream_unavailable().into_response()
        }
    }
}

// ---- POST /auth/logout -----------------------------------------------------------------------

async fn logout(State(st): State<AppState>, headers: HeaderMap) -> Response {
    if let Some(s) = session_id_from(&headers, &st.config).and_then(|id| st.sessions.remove(&id)) {
        let _ = tokio::time::timeout(LOGOUT_WAIT, st.upstream.logout(&s.token)).await;
    }
    (
        StatusCode::NO_CONTENT,
        [(header::SET_COOKIE, clear_session_cookie(&st.config))],
    )
        .into_response()
}

// ---- OIDC ------------------------------------------------------------------------------------

struct PendingLogin {
    nonce: String,
    verifier: SecretString,
    created: Instant,
}

#[derive(Default)]
struct PendingInner {
    by_state: HashMap<String, (u64, PendingLogin)>,
    /// Insertion order, oldest first.
    order: BTreeMap<u64, String>,
    seq: u64,
}

/// Pending OIDC logins: single use, 10 minute TTL, at most 1 000 with the oldest evicted.
#[derive(Default)]
pub struct PendingLogins {
    inner: Mutex<PendingInner>,
}

impl PendingLogins {
    fn insert(&self, state: String, p: PendingLogin) {
        let mut g = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let now = Instant::now();
        while let Some((&seq, st)) = g.order.first_key_value() {
            let expired = g
                .by_state
                .get(st)
                .is_none_or(|(_, p)| now.saturating_duration_since(p.created) >= PENDING_TTL);
            if !expired {
                break;
            }
            let st = st.clone();
            g.order.remove(&seq);
            g.by_state.remove(&st);
        }
        while g.by_state.len() >= MAX_PENDING {
            let Some((_, oldest)) = g.order.pop_first() else {
                break;
            };
            g.by_state.remove(&oldest);
        }
        g.seq += 1;
        let seq = g.seq;
        g.order.insert(seq, state.clone());
        g.by_state.insert(state, (seq, p));
    }

    /// Removes and returns the login, unless it has expired.
    fn take(&self, state: &str) -> Option<PendingLogin> {
        let mut g = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        let (seq, p) = g.by_state.remove(state)?;
        g.order.remove(&seq);
        (Instant::now().saturating_duration_since(p.created) < PENDING_TTL).then_some(p)
    }

    pub fn len(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .by_state
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// The IdP-facing half of the OIDC flow.
pub struct Oidc {
    http: reqwest::Client,
    pub pending: PendingLogins,
}

impl Oidc {
    pub fn new() -> Result<Oidc, String> {
        let http = reqwest::Client::builder()
            .connect_timeout(IDP_CONNECT_TIMEOUT)
            .timeout(IDP_TOTAL_TIMEOUT)
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .map_err(|e| format!("cannot build the IdP client: {}", e.without_url()))?;
        Ok(Oidc {
            http,
            pending: PendingLogins::default(),
        })
    }

    async fn exchange(
        &self,
        cfg: &OidcConfig,
        redirect_uri: &str,
        code: &str,
        verifier: &SecretString,
    ) -> Option<SecretString> {
        let mut form = vec![
            ("grant_type", "authorization_code"),
            ("code", code),
            ("redirect_uri", redirect_uri),
            ("client_id", cfg.client_id.as_str()),
            ("code_verifier", verifier.expose()),
        ];
        if let Some(s) = &cfg.client_secret {
            form.push(("client_secret", s.expose()));
        }
        let resp = match self
            .http
            .post(cfg.token_url.clone())
            .form(&form)
            .send()
            .await
        {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(error = %e.without_url(), "oidc token request failed");
                return None;
            }
        };
        let status = resp.status();
        let body = upstream::read_capped(resp, "oidc_token").await.ok()?;
        if !status.is_success() {
            tracing::warn!(%status, "oidc token endpoint refused the code");
            return None;
        }
        #[derive(Deserialize)]
        struct T {
            id_token: String,
        }
        serde_json::from_slice::<T>(&body)
            .ok()
            .filter(|t| !t.id_token.is_empty())
            .map(|t| SecretString::new(t.id_token))
    }
}

/// The `nonce` claim of a JWT, read without verifying anything: kubeclaw verifies the signature,
/// issuer, audience and expiry. We only bind the token to this login.
fn id_token_nonce(id_token: &str) -> Option<String> {
    let payload = id_token.split('.').nth(1)?;
    let raw = URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    let v: serde_json::Value = serde_json::from_slice(&raw).ok()?;
    v.get("nonce")?.as_str().map(str::to_owned)
}

fn ct_eq(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

enum Failure {
    Generic,
    Throttled(Duration),
    Disabled,
}

/// The fixed page every OIDC failure gets. The text comes from this closed set, never from the IdP.
fn failure_page(config: &Config, f: Failure) -> Response {
    let (status, msg, wait) = match f {
        Failure::Generic => (StatusCode::BAD_REQUEST, "Sign-in failed.", None),
        Failure::Throttled(w) => (
            StatusCode::TOO_MANY_REQUESTS,
            "Too many sign-in attempts. Try again later.",
            Some(w),
        ),
        Failure::Disabled => (
            StatusCode::NOT_IMPLEMENTED,
            "OIDC sign-in is not enabled on this kubeclaw.",
            None,
        ),
    };
    let html = format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <title>Sign-in failed</title></head><body><h1>Sign-in failed</h1><p>{msg}</p>\
         <p><a href=\"/login\">Back to sign-in</a></p></body></html>"
    );
    let mut r = (
        status,
        [(header::CONTENT_TYPE, "text/html; charset=utf-8")],
        html,
    )
        .into_response();
    r.headers_mut()
        .append(header::SET_COOKIE, clear_login_cookie(config));
    if let Some(w) = wait {
        r.headers_mut().insert(header::RETRY_AFTER, retry_after(w));
    }
    r
}

pub fn code_challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

async fn oidc_start(
    State(st): State<AppState>,
    peer: Option<ConnectInfo<SocketAddr>>,
    headers: HeaderMap,
) -> Response {
    let (Some(cfg), Some(oidc)) = (&st.config.oidc, &st.oidc) else {
        return failure_page(&st.config, Failure::Disabled);
    };
    let ip = request_ip(&headers, peer, st.config.trusted_proxy_hops);
    if let Err(w) = st.oidc_start_limiter.check(ip) {
        return failure_page(&st.config, Failure::Throttled(w));
    }
    let (state, nonce, verifier) = (random_token(), random_token(), random_token());
    let mut url = cfg.authorize_url.clone();
    url.query_pairs_mut()
        .append_pair("response_type", "code")
        .append_pair("client_id", &cfg.client_id)
        .append_pair("redirect_uri", &redirect_uri(&st.config))
        .append_pair("scope", &cfg.scopes)
        .append_pair("state", &state)
        .append_pair("nonce", &nonce)
        .append_pair("code_challenge", &code_challenge(&verifier))
        .append_pair("code_challenge_method", "S256");
    oidc.pending.insert(
        state.clone(),
        PendingLogin {
            nonce,
            verifier: SecretString::new(verifier),
            created: Instant::now(),
        },
    );
    let mut r = (
        StatusCode::SEE_OTHER,
        [(header::LOCATION, url.as_str().to_string())],
    )
        .into_response();
    r.headers_mut().append(
        header::SET_COOKIE,
        cookie(
            &st.config,
            login_cookie_name(&st.config),
            &state,
            LOGIN_COOKIE_MAX_AGE,
        ),
    );
    r
}

fn redirect_uri(config: &Config) -> String {
    format!("{}/auth/oidc/callback", config.public_origin_str)
}

async fn oidc_callback(
    State(st): State<AppState>,
    uri: axum::http::Uri,
    headers: HeaderMap,
) -> Response {
    let (Some(cfg), Some(oidc)) = (&st.config.oidc, &st.oidc) else {
        return failure_page(&st.config, Failure::Disabled);
    };
    let generic = || failure_page(&st.config, Failure::Generic);
    let mut q: HashMap<String, String> = HashMap::new();
    for (k, v) in url::form_urlencoded::parse(uri.query().unwrap_or("").as_bytes()) {
        q.entry(k.into_owned()).or_insert_with(|| v.into_owned());
    }
    // The state must be the one this browser was given, and is single use.
    let (Some(state), Some(bound)) = (
        q.get("state"),
        cookie_value(&headers, login_cookie_name(&st.config)),
    ) else {
        return generic();
    };
    if !ct_eq(state, bound) {
        return generic();
    }
    let Some(pending) = oidc.pending.take(state) else {
        return generic();
    };
    let Some(code) = q.get("code").filter(|c| !c.is_empty()) else {
        return generic();
    };
    if q.contains_key("error") {
        return generic();
    }
    let Some(id_token) = oidc
        .exchange(cfg, &redirect_uri(&st.config), code, &pending.verifier)
        .await
    else {
        return generic();
    };
    if id_token_nonce(id_token.expose()).is_none_or(|n| !ct_eq(&n, &pending.nonce)) {
        tracing::warn!("oidc id_token nonce mismatch");
        return generic();
    }
    let login = match st.upstream.authenticate_oidc(&id_token).await {
        Ok(l) => l,
        Err(UpstreamError::Throttled { retry_after }) => {
            return failure_page(&st.config, Failure::Throttled(retry_after))
        }
        Err(UpstreamError::OidcDisabled) => return failure_page(&st.config, Failure::Disabled),
        Err(_) => return generic(),
    };
    let Ok((id, remaining)) = establish(&st, login, session_id_from(&headers, &st.config)).await
    else {
        return generic();
    };
    let mut r = (StatusCode::SEE_OTHER, [(header::LOCATION, "/")]).into_response();
    let h = r.headers_mut();
    h.append(
        header::SET_COOKIE,
        session_cookie(&st.config, &id, remaining),
    );
    h.append(header::SET_COOKIE, clear_login_cookie(&st.config));
    r
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn pending(created: Instant) -> PendingLogin {
        PendingLogin {
            nonce: "n".into(),
            verifier: SecretString::new("v"),
            created,
        }
    }

    #[test]
    fn code_challenge_known_vector() {
        // RFC 7636 appendix B.
        assert_eq!(
            code_challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn nonce_is_read_from_the_payload_only() {
        let p = URL_SAFE_NO_PAD.encode(br#"{"nonce":"abc","sub":"x"}"#);
        assert_eq!(id_token_nonce(&format!("h.{p}.s")).as_deref(), Some("abc"));
        assert_eq!(id_token_nonce(&format!("h.{p}=.")).as_deref(), Some("abc"));
        let none = URL_SAFE_NO_PAD.encode(br#"{"nonce":5}"#);
        assert!(id_token_nonce(&format!("h.{none}.s")).is_none());
        assert!(id_token_nonce("garbage").is_none());
        assert!(id_token_nonce("a.!!!.c").is_none());
    }

    #[test]
    fn cookie_lookup_takes_exact_names() {
        let mut h = HeaderMap::new();
        h.append(header::COOKIE, "a=1; kca_session=abc".parse().unwrap());
        h.append(
            header::COOKIE,
            "x_kca_session=zzz; kca_login=st".parse().unwrap(),
        );
        assert_eq!(cookie_value(&h, "kca_session"), Some("abc"));
        assert_eq!(cookie_value(&h, "kca_login"), Some("st"));
        assert_eq!(cookie_value(&h, "missing"), None);
    }

    #[tokio::test(start_paused = true)]
    async fn pending_is_single_use_and_expires() {
        let p = PendingLogins::default();
        p.insert("s1".into(), pending(Instant::now()));
        assert!(p.take("s1").is_some());
        assert!(p.take("s1").is_none(), "replay");
        p.insert("s2".into(), pending(Instant::now()));
        tokio::time::advance(PENDING_TTL + Duration::from_secs(1)).await;
        assert!(p.take("s2").is_none(), "expired");
        assert!(p.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn pending_is_capped_and_evicts_the_oldest() {
        let p = PendingLogins::default();
        for i in 0..MAX_PENDING + 10 {
            p.insert(format!("s{i}"), pending(Instant::now()));
            tokio::time::advance(Duration::from_millis(1)).await;
        }
        assert_eq!(p.len(), MAX_PENDING);
        assert!(p.take("s0").is_none() && p.take("s9").is_none());
        assert!(p.take("s10").is_some());
        assert!(p.take(&format!("s{}", MAX_PENDING + 9)).is_some());
    }

    #[tokio::test(start_paused = true)]
    async fn expired_pendings_are_purged_on_insert() {
        let p = PendingLogins::default();
        for i in 0..5 {
            p.insert(format!("s{i}"), pending(Instant::now()));
        }
        tokio::time::advance(PENDING_TTL + Duration::from_secs(1)).await;
        p.insert("fresh".into(), pending(Instant::now()));
        assert_eq!(p.len(), 1);
    }

    #[tokio::test]
    async fn the_extractor_needs_a_live_session() {
        use axum::body::Body;
        use axum::http::Request;
        use tower::ServiceExt;

        let cfg = Config::from_vars(|k| match k {
            "KCA_PUBLIC_ORIGIN" => Some("http://127.0.0.1:8080".into()),
            "KCA_COORDINATOR_ADMIN_URL" => Some("http://127.0.0.1:1".into()),
            _ => None,
        })
        .unwrap();
        let st = AppState::new(Arc::new(cfg)).unwrap();
        let (id, _) = st
            .sessions
            .create(uuid::Uuid::nil(), "alice", SecretString::new("t"));
        async fn h(s: AuthedSession) -> String {
            s.session.username
        }
        let app = Router::new().route("/x", get(h)).with_state(st.clone());
        let call = |cookie: Option<String>| {
            let app = app.clone();
            async move {
                let mut r = Request::get("/x");
                if let Some(c) = cookie {
                    r = r.header("cookie", c);
                }
                app.oneshot(r.body(Body::empty()).unwrap()).await.unwrap()
            }
        };
        let ok = call(Some(format!("kca_session={}", id.as_str()))).await;
        assert_eq!(ok.status(), StatusCode::OK);
        for bad in [
            None,
            Some("kca_session=nope".to_string()),
            Some(format!("__Host-kca_session={}", id.as_str())),
        ] {
            let r = call(bad).await;
            assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
            let b = axum::body::to_bytes(r.into_body(), 1024).await.unwrap();
            assert!(String::from_utf8_lossy(&b).contains("session_expired"));
        }
        st.sessions.remove(&id);
        assert_eq!(
            call(Some(format!("kca_session={}", id.as_str())))
                .await
                .status(),
            StatusCode::UNAUTHORIZED
        );
    }

    #[test]
    fn ct_eq_compares_whole_strings() {
        assert!(ct_eq("abc", "abc"));
        assert!(!ct_eq("abc", "abd") && !ct_eq("abc", "ab"));
    }
}

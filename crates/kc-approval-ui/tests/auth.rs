//! Sign-in against `kca-fake`: local login, the OIDC flow, sessions and logout, over real HTTP.

use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use kc_approval_ui::config::Config;
use kc_approval_ui::http::{router, AppState};
use kc_approval_ui::session::SessionId;
use kc_approval_ui::upstream::UpstreamError;
use kca_fake::{Fake, FakeHandle};
use reqwest::{Client, RequestBuilder, Response, StatusCode};
use serde_json::{json, Value};
use uuid::Uuid;

#[derive(Clone)]
struct Opts {
    https: bool,
    oidc: bool,
    ttl: Duration,
}

impl Default for Opts {
    fn default() -> Self {
        Opts {
            https: false,
            oidc: false,
            ttl: Duration::from_secs(3600),
        }
    }
}

struct Env {
    fake: FakeHandle,
    addr: SocketAddr,
    origin: String,
    http: Client,
    state: AppState,
}

async fn env(o: Opts) -> Env {
    let fake = Fake::start().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let origin = if o.https {
        "https://kca.example.com".to_string()
    } else {
        format!("http://{addr}")
    };
    let vars = {
        let mut m = std::collections::HashMap::new();
        m.insert("KCA_PUBLIC_ORIGIN", origin.clone());
        m.insert("KCA_COORDINATOR_ADMIN_URL", fake.admin_url.clone());
        if o.oidc {
            m.insert("KCA_OIDC_ISSUER_URL", fake.idp_url.clone());
            m.insert(
                "KCA_OIDC_AUTHORIZE_URL",
                format!("{}/authorize", fake.idp_url),
            );
            m.insert("KCA_OIDC_TOKEN_URL", format!("{}/token", fake.idp_url));
            m.insert("KCA_OIDC_CLIENT_ID", fake.idp_client_id.clone());
        }
        m
    };
    let config = Config::from_vars(|k| vars.get(k).cloned()).unwrap();
    let state = AppState::with_session_ttl(Arc::new(config), o.ttl).unwrap();
    let app = router(state.clone()).into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let http = Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    Env {
        fake,
        addr,
        origin,
        http,
        state,
    }
}

impl Env {
    fn url(&self, path: &str) -> String {
        format!("http://{}{}", self.addr, path)
    }

    fn post(&self, path: &str) -> RequestBuilder {
        self.http
            .post(self.url(path))
            .header("origin", &self.origin)
    }

    async fn ctl(&self, path: &str, body: Value) -> Value {
        let r = self
            .http
            .post(format!("{}/control/{path}", self.fake.control))
            .json(&body)
            .send()
            .await
            .unwrap();
        assert!(r.status().is_success(), "control {path}: {}", r.status());
        r.json().await.unwrap_or_default()
    }

    async fn add_user(&self, name: &str, pw: &str) -> Uuid {
        let v = self
            .ctl("add_user", json!({"username": name, "password": pw}))
            .await;
        v["user_id"].as_str().unwrap().parse().unwrap()
    }

    async fn logout_count(&self) -> u64 {
        let v: Value = self
            .http
            .get(format!("{}/control/logout_count", self.fake.control))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        v["count"].as_u64().unwrap()
    }

    async fn wait_logouts(&self, n: u64) {
        for _ in 0..100 {
            if self.logout_count().await == n {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(self.logout_count().await, n);
    }

    async fn login(&self, user: &str, pw: &str) -> Response {
        self.post("/auth/login")
            .json(&json!({"username": user, "password": pw}))
            .send()
            .await
            .unwrap()
    }

    /// Logs in and returns the `name=value` cookie and its session id.
    async fn login_ok(&self, user: &str, pw: &str) -> (String, SessionId) {
        let r = self.login(user, pw).await;
        assert_eq!(r.status(), StatusCode::NO_CONTENT);
        let c = set_cookies(&r)
            .into_iter()
            .find(|c| c.contains("kca_session="))
            .unwrap();
        let pair = c.split(';').next().unwrap().to_string();
        let id = SessionId::parse(pair.split_once('=').unwrap().1).unwrap();
        (pair, id)
    }
}

fn set_cookies(r: &Response) -> Vec<String> {
    r.headers()
        .get_all("set-cookie")
        .iter()
        .map(|v| v.to_str().unwrap().to_string())
        .collect()
}

fn cookie_named(r: &Response, name: &str) -> Option<String> {
    set_cookies(r)
        .into_iter()
        .find(|c| c.starts_with(&format!("{name}=")))
}

fn max_age(c: &str) -> u64 {
    c.split("; ")
        .find_map(|p| p.strip_prefix("Max-Age="))
        .unwrap()
        .parse()
        .unwrap()
}

fn header<'a>(r: &'a Response, k: &str) -> Option<&'a str> {
    r.headers().get(k).and_then(|v| v.to_str().ok())
}

// ---- local login -----------------------------------------------------------------------------

#[tokio::test]
async fn local_login_sets_the_http_cookie_and_a_session() {
    let e = env(Opts::default()).await;
    let uid = e.add_user("alice", "pw-alice").await;
    let r = e.login("alice", "pw-alice").await;
    assert_eq!(r.status(), StatusCode::NO_CONTENT);
    let c = cookie_named(&r, "kca_session").expect("session cookie");
    assert!(c.contains("; Path=/") && c.contains("; HttpOnly") && c.contains("; SameSite=Lax"));
    assert!(!c.contains("Secure") && !c.contains("Domain"), "{c}");
    let age = max_age(&c);
    assert!((3598..=3600).contains(&age), "Max-Age {age}");
    let id = SessionId::parse(c.split(';').next().unwrap().split_once('=').unwrap().1).unwrap();
    let s = e.state.sessions.get(&id).expect("session exists");
    assert_eq!((s.principal, s.username.as_str()), (uid, "alice"));
    assert!(s.token.expose().len() > 16);
    assert_eq!(header(&r, "cache-control"), Some("no-store"));
}

#[tokio::test]
async fn local_login_sets_the_host_prefixed_cookie_on_https_origins() {
    let e = env(Opts {
        https: true,
        ..Opts::default()
    })
    .await;
    e.add_user("alice", "pw").await;
    let r = e.login("alice", "pw").await;
    assert_eq!(r.status(), StatusCode::NO_CONTENT);
    let c = cookie_named(&r, "__Host-kca_session").expect("host cookie");
    assert!(c.contains("; Secure") && c.contains("; Path=/") && c.contains("; HttpOnly"));
    assert!(c.contains("; SameSite=Lax") && !c.contains("Domain"), "{c}");
    assert!(cookie_named(&r, "kca_session").is_none());
}

#[tokio::test]
async fn login_accepts_a_form_body() {
    let e = env(Opts::default()).await;
    e.add_user("alice", "p w&=").await;
    let r = e
        .post("/auth/login")
        .form(&[("username", "alice"), ("password", "p w&=")])
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::NO_CONTENT);
    assert!(cookie_named(&r, "kca_session").is_some());
    let r = e
        .post("/auth/login")
        .header("content-type", "text/plain")
        .body("x")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNSUPPORTED_MEDIA_TYPE);
    let r = e
        .post("/auth/login")
        .json(&json!({"username": "alice"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
}

#[tokio::test]
async fn wrong_credentials_are_login_failed_without_a_cookie() {
    let e = env(Opts::default()).await;
    e.add_user("alice", "pw").await;
    for (u, p) in [("alice", "nope"), ("ghost", "pw")] {
        let r = e.login(u, p).await;
        assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
        assert!(set_cookies(&r).is_empty());
        let b: Value = r.json().await.unwrap();
        assert_eq!(b["code"], "login_failed");
    }
}

#[tokio::test]
async fn the_bff_throttles_after_three_failures_without_calling_upstream() {
    let e = env(Opts::default()).await;
    e.add_user("alice", "pw").await;
    for _ in 0..3 {
        assert_eq!(e.login("alice", "bad").await.status(), 401);
    }
    // Even the right password is refused: nothing reaches upstream.
    let r = e.login("alice", "pw").await;
    assert_eq!(r.status(), StatusCode::TOO_MANY_REQUESTS);
    let wait: u64 = header(&r, "retry-after").unwrap().parse().unwrap();
    assert!((1..=15).contains(&wait));
    let b: Value = r.json().await.unwrap();
    assert_eq!(b["code"], "login_throttled");
}

#[tokio::test]
async fn an_upstream_429_passes_through_with_retry_after() {
    let e = env(Opts::default()).await;
    e.add_user("alice", "pw").await;
    e.ctl(
        "set_login_throttle",
        json!({"after_failures": 1, "retry_after_secs": 30}),
    )
    .await;
    assert_eq!(e.login("alice", "bad").await.status(), 401);
    let r = e.login("alice", "pw").await;
    assert_eq!(r.status(), StatusCode::TOO_MANY_REQUESTS);
    let wait: u64 = header(&r, "retry-after").unwrap().parse().unwrap();
    assert!((1..=30).contains(&wait));
    let b: Value = r.json().await.unwrap();
    assert_eq!(b["code"], "login_throttled");
}

#[tokio::test]
async fn upstream_failures_are_502_and_never_leave_a_session() {
    let e = env(Opts::default()).await;
    let uid = e.add_user("alice", "pw").await;
    e.ctl(
        "fail_next",
        json!({"path": "/v1/session", "status": 503, "bare": true}),
    )
    .await;
    let r = e.login("alice", "pw").await;
    assert_eq!(r.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(
        r.json::<Value>().await.unwrap()["code"],
        "upstream_unavailable"
    );
    // Not a failed login: the budget is untouched.
    for _ in 0..2 {
        assert_eq!(e.login("alice", "bad").await.status(), 401);
    }

    // The login carries no session object and the follow-up GET /v1/session fails: the token is logged out upstream.
    e.ctl("session_shape", json!({"login_without_session": true}))
        .await;
    e.ctl(
        "fail_next",
        json!({"path": "/v1/session", "method": "GET", "status": 500, "bare": true}),
    )
    .await;
    let r = e.login("alice", "pw").await;
    assert_eq!(r.status(), StatusCode::BAD_GATEWAY);
    assert!(set_cookies(&r).is_empty());
    assert_eq!(e.logout_count().await, 1);
    assert!(e.state.sessions.newest_for(uid).is_none());
}

#[tokio::test]
async fn methods_reports_what_is_enabled() {
    let e = env(Opts::default()).await;
    let v: Value = e
        .http
        .get(e.url("/auth/methods"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v, json!({"local": true, "oidc": false}));
    let e = env(Opts {
        oidc: true,
        ..Opts::default()
    })
    .await;
    let v: Value = e
        .http
        .get(e.url("/auth/methods"))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(v, json!({"local": true, "oidc": true}));
}

// ---- sessions and logout ---------------------------------------------------------------------

#[tokio::test]
async fn a_sixth_login_evicts_the_oldest_and_logs_it_out_upstream() {
    let e = env(Opts::default()).await;
    let uid = e.add_user("alice", "pw").await;
    let mut ids = vec![];
    for _ in 0..5 {
        ids.push(e.login_ok("alice", "pw").await.1);
    }
    let oldest = e.state.sessions.get(&ids[0]).unwrap().token;
    let second = e.state.sessions.get(&ids[1]).unwrap().token;
    assert_eq!(e.logout_count().await, 0);
    let (_, sixth) = e.login_ok("alice", "pw").await;
    e.wait_logouts(1).await;
    assert_eq!(
        e.state.upstream.session(&oldest).await.unwrap_err(),
        UpstreamError::Unauthorized
    );
    assert!(e.state.upstream.session(&second).await.is_ok());
    assert!(e.state.sessions.get(&ids[0]).is_none());
    for id in ids[1..].iter().chain([&sixth]) {
        assert!(e.state.sessions.get(id).is_some());
    }
    assert_eq!(e.state.sessions.newest_for(uid).unwrap().0, sixth);
}

#[tokio::test]
async fn logout_revokes_upstream_and_clears_the_cookie() {
    let e = env(Opts::default()).await;
    e.add_user("alice", "pw").await;
    let (cookie, id) = e.login_ok("alice", "pw").await;
    let end = e.state.sessions.subscribe_end(&id);
    let token = e.state.sessions.get(&id).unwrap().token;
    let r = e
        .post("/auth/logout")
        .header("cookie", &cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::NO_CONTENT);
    let c = cookie_named(&r, "kca_session").unwrap();
    assert_eq!(max_age(&c), 0);
    assert_eq!(e.logout_count().await, 1);
    assert_eq!(
        e.state.upstream.session(&token).await.unwrap_err(),
        UpstreamError::Unauthorized
    );
    assert!(e.state.sessions.get(&id).is_none());
    assert!(*end.borrow());
    // Without a session it is still a clean 204 and calls nothing upstream.
    let r = e.post("/auth/logout").send().await.unwrap();
    assert_eq!(r.status(), StatusCode::NO_CONTENT);
    assert_eq!(e.logout_count().await, 1);
}

#[tokio::test]
async fn a_session_past_its_ttl_is_rejected() {
    let e = env(Opts {
        ttl: Duration::from_secs(3600),
        ..Opts::default()
    })
    .await;
    e.add_user("alice", "pw").await;
    // The coordinator's `expires_at` decides, not the configured lifetime (which is only the fallback).
    e.ctl("set_token_ttl", json!({"ttl_ms": 1500})).await;
    let r = e.login("alice", "pw").await;
    assert!((1..=2).contains(&max_age(&cookie_named(&r, "kca_session").unwrap())));
    let c = cookie_named(&r, "kca_session").unwrap();
    let id = SessionId::parse(c.split(';').next().unwrap().split_once('=').unwrap().1).unwrap();
    let end = e.state.sessions.subscribe_end(&id);
    assert!(e.state.sessions.get(&id).is_some());
    tokio::time::sleep(Duration::from_millis(1600)).await;
    assert!(e.state.sessions.get(&id).is_none());
    assert!(*end.borrow());
}

// ---- OIDC ------------------------------------------------------------------------------------

/// Runs start and the IdP hop; returns the callback path+query and the `kca_login` cookie pair.
async fn oidc_to_callback(e: &Env) -> (String, String) {
    let r = e.http.get(e.url("/auth/oidc/start")).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::SEE_OTHER);
    let login = cookie_named(&r, "kca_login").unwrap();
    let pair = login.split(';').next().unwrap().to_string();
    let loc = header(&r, "location").unwrap().to_string();
    let r = e.http.get(&loc).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::FOUND);
    let back = url::Url::parse(header(&r, "location").unwrap()).unwrap();
    let pq = format!("{}?{}", back.path(), back.query().unwrap());
    (pq, pair)
}

async fn callback(e: &Env, pq: &str, cookie: Option<&str>) -> Response {
    let mut r = e.http.get(e.url(pq));
    if let Some(c) = cookie {
        r = r.header("cookie", c);
    }
    r.send().await.unwrap()
}

fn assert_generic_failure(body: &str) {
    assert!(body.contains("Sign-in failed"), "{body}");
    for leak in [
        "access_denied",
        "invalid_grant",
        "injected",
        "error_description",
    ] {
        assert!(!body.contains(leak), "leaked {leak}");
    }
}

async fn oidc_env() -> (Env, Uuid) {
    let e = env(Opts {
        oidc: true,
        ..Opts::default()
    })
    .await;
    let v = e.ctl("add_user", json!({"sub": "carol-sub"})).await;
    e.ctl("idp", json!({"default_sub": "carol-sub"})).await;
    let uid = v["user_id"].as_str().unwrap().parse().unwrap();
    (e, uid)
}

#[tokio::test]
async fn oidc_full_flow_creates_a_session() {
    let (e, uid) = oidc_env().await;
    let r = e.http.get(e.url("/auth/oidc/start")).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::SEE_OTHER);
    let login = cookie_named(&r, "kca_login").unwrap();
    assert!(login.contains("; HttpOnly") && login.contains("; SameSite=Lax"));
    assert_eq!(max_age(&login), 600);
    let loc = url::Url::parse(header(&r, "location").unwrap()).unwrap();
    assert_eq!(
        format!("{}{}", loc.origin().ascii_serialization(), loc.path()),
        format!("{}/authorize", e.fake.idp_url)
    );
    let q: std::collections::HashMap<_, _> = loc.query_pairs().into_owned().collect();
    assert_eq!(q["response_type"], "code");
    assert_eq!(q["client_id"], e.fake.idp_client_id);
    assert_eq!(
        q["redirect_uri"],
        format!("{}/auth/oidc/callback", e.origin)
    );
    assert_eq!(q["scope"], "openid");
    assert_eq!(q["code_challenge_method"], "S256");
    assert_eq!(q["code_challenge"].len(), 43);
    assert_eq!(q["state"].len(), 43);
    assert_eq!(q["nonce"].len(), 43);
    assert_eq!(
        login.split(';').next().unwrap(),
        format!("kca_login={}", q["state"])
    );
    assert!(!loc.as_str().contains("verifier"));

    let (pq, pair) = {
        let r = e.http.get(loc.as_str()).send().await.unwrap();
        let back = url::Url::parse(header(&r, "location").unwrap()).unwrap();
        (
            format!("{}?{}", back.path(), back.query().unwrap()),
            login.split(';').next().unwrap().to_string(),
        )
    };
    let r = callback(&e, &pq, Some(&pair)).await;
    assert_eq!(r.status(), StatusCode::SEE_OTHER);
    assert_eq!(header(&r, "location"), Some("/"));
    let cookies = set_cookies(&r);
    let s = cookies
        .iter()
        .find(|c| c.starts_with("kca_session="))
        .unwrap();
    assert!(s.contains("; HttpOnly") && s.contains("; SameSite=Lax"));
    let cleared = cookies
        .iter()
        .find(|c| c.starts_with("kca_login="))
        .unwrap();
    assert_eq!(max_age(cleared), 0);
    let id = SessionId::parse(s.split(';').next().unwrap().split_once('=').unwrap().1).unwrap();
    let sess = e.state.sessions.get(&id).unwrap();
    assert_eq!(sess.principal, uid);
    assert_eq!(sess.username, format!("oidc:{}:carol-sub", e.fake.idp_url));
}

#[tokio::test]
async fn oidc_callback_with_the_wrong_state_or_no_cookie_fails_generically() {
    let (e, uid) = oidc_env().await;
    let (pq, pair) = oidc_to_callback(&e).await;
    // No cookie.
    let r = callback(&e, &pq, None).await;
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    assert_generic_failure(&r.text().await.unwrap());
    // A cookie bound to some other state.
    let other = "kca_login=AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    let r = callback(&e, &pq, Some(other)).await;
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    // A forged state in the URL, matching a forged cookie.
    let r = callback(
        &e,
        "/auth/oidc/callback?code=x&state=forged",
        Some("kca_login=forged"),
    )
    .await;
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    // No state at all.
    let r = callback(&e, "/auth/oidc/callback?code=x", Some(&pair)).await;
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    assert!(e.state.sessions.newest_for(uid).is_none());
    // The real login is still intact (the failures above did not consume it).
    let r = callback(&e, &pq, Some(&pair)).await;
    assert_eq!(r.status(), StatusCode::SEE_OTHER);
}

#[tokio::test]
async fn a_replayed_callback_fails_and_creates_no_second_session() {
    let (e, uid) = oidc_env().await;
    let (pq, pair) = oidc_to_callback(&e).await;
    let r = callback(&e, &pq, Some(&pair)).await;
    assert_eq!(r.status(), StatusCode::SEE_OTHER);
    let first = e.state.sessions.newest_for(uid).unwrap().0;
    let r = callback(&e, &pq, Some(&pair)).await;
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    assert_generic_failure(&r.text().await.unwrap());
    assert_eq!(e.state.sessions.newest_for(uid).unwrap().0, first);
    assert_eq!(e.logout_count().await, 0);
}

#[tokio::test]
async fn a_nonce_mismatch_fails_and_creates_no_session() {
    let (e, uid) = oidc_env().await;
    e.ctl("idp", json!({"wrong_nonce": true})).await;
    let (pq, pair) = oidc_to_callback(&e).await;
    let r = callback(&e, &pq, Some(&pair)).await;
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    assert_generic_failure(&r.text().await.unwrap());
    assert!(e.state.sessions.newest_for(uid).is_none());
}

#[tokio::test]
async fn idp_errors_never_reach_the_page() {
    let (e, uid) = oidc_env().await;
    for kind in ["authorize", "token"] {
        e.ctl("idp", json!({"next_error": kind})).await;
        let (pq, pair) = oidc_to_callback(&e).await;
        let r = callback(&e, &pq, Some(&pair)).await;
        assert_eq!(r.status(), StatusCode::BAD_REQUEST, "{kind}");
        let cleared = cookie_named(&r, "kca_login").unwrap();
        assert_eq!(max_age(&cleared), 0);
        assert_generic_failure(&r.text().await.unwrap());
    }
    assert!(e.state.sessions.newest_for(uid).is_none());
}

#[tokio::test]
async fn an_unapproved_oidc_user_gets_the_generic_page() {
    let (e, _) = oidc_env().await;
    e.ctl("idp", json!({"default_sub": "stranger"})).await;
    let (pq, pair) = oidc_to_callback(&e).await;
    let r = callback(&e, &pq, Some(&pair)).await;
    assert_eq!(r.status(), StatusCode::BAD_REQUEST);
    assert_generic_failure(&r.text().await.unwrap());
}

#[tokio::test]
async fn upstream_oidc_disabled_is_a_501_page() {
    let (e, uid) = oidc_env().await;
    e.ctl("set_oidc_disabled", json!({"disabled": true})).await;
    let (pq, pair) = oidc_to_callback(&e).await;
    let r = callback(&e, &pq, Some(&pair)).await;
    assert_eq!(r.status(), StatusCode::NOT_IMPLEMENTED);
    assert_eq!(header(&r, "content-type"), Some("text/html; charset=utf-8"));
    let body = r.text().await.unwrap();
    assert!(
        body.contains("OIDC sign-in is not enabled on this kubeclaw"),
        "{body}"
    );
    assert!(e.state.sessions.newest_for(uid).is_none());
}

#[tokio::test]
async fn upstream_oidc_throttle_is_a_429_page_with_retry_after() {
    let (e, _) = oidc_env().await;
    e.ctl(
        "set_login_throttle",
        json!({"after_failures": 1, "retry_after_secs": 30}),
    )
    .await;
    // One failed OIDC login (an unknown sub) trips the fake's throttle for OIDC.
    e.ctl("idp", json!({"default_sub": "stranger"})).await;
    let (pq, pair) = oidc_to_callback(&e).await;
    assert_eq!(callback(&e, &pq, Some(&pair)).await.status(), 400);
    e.ctl("idp", json!({"default_sub": "carol-sub"})).await;
    let (pq, pair) = oidc_to_callback(&e).await;
    let r = callback(&e, &pq, Some(&pair)).await;
    assert_eq!(r.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(header(&r, "retry-after").unwrap().parse::<u64>().unwrap() <= 30);
}

#[tokio::test]
async fn oidc_start_is_rate_limited_per_ip() {
    let (e, _) = oidc_env().await;
    for _ in 0..10 {
        let r = e.http.get(e.url("/auth/oidc/start")).send().await.unwrap();
        assert_eq!(r.status(), StatusCode::SEE_OTHER);
    }
    let r = e.http.get(e.url("/auth/oidc/start")).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(header(&r, "retry-after").is_some());
    assert!(cookie_named(&r, "kca_login").is_some_and(|c| max_age(&c) == 0));
}

#[tokio::test]
async fn oidc_routes_without_oidc_configured_are_a_501_page() {
    let e = env(Opts::default()).await;
    for p in ["/auth/oidc/start", "/auth/oidc/callback?code=a&state=b"] {
        let r = e.http.get(e.url(p)).send().await.unwrap();
        assert_eq!(r.status(), StatusCode::NOT_IMPLEMENTED, "{p}");
    }
}

#[tokio::test]
async fn logging_in_again_from_the_same_jar_replaces_the_session() {
    let e = env(Opts::default()).await;
    let uid = e.add_user("alice", "pw").await;
    let (cookie, first) = e.login_ok("alice", "pw").await;
    let old = e.state.sessions.get(&first).unwrap().token;
    let r = e
        .post("/auth/login")
        .header("cookie", &cookie)
        .json(&json!({"username": "alice", "password": "pw"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::NO_CONTENT);
    let c = cookie_named(&r, "kca_session").unwrap();
    let second = SessionId::parse(c.split(';').next().unwrap().split_once('=').unwrap().1).unwrap();
    assert_ne!(first, second);
    e.wait_logouts(1).await;
    assert!(e.state.sessions.get(&first).is_none());
    assert_eq!(
        e.state.upstream.session(&old).await.unwrap_err(),
        UpstreamError::Unauthorized
    );
    assert_eq!(e.state.sessions.newest_for(uid).unwrap().0, second);
    // Only one slot is used: four more logins evict nothing.
    for _ in 0..4 {
        e.login_ok("alice", "pw").await;
    }
    assert!(e.state.sessions.get(&second).is_some());
    assert_eq!(e.logout_count().await, 1);
}

#[tokio::test]
async fn a_failed_login_keeps_the_existing_session() {
    let e = env(Opts::default()).await;
    e.add_user("alice", "pw").await;
    let (cookie, id) = e.login_ok("alice", "pw").await;
    let r = e
        .post("/auth/login")
        .header("cookie", &cookie)
        .json(&json!({"username": "alice", "password": "bad"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    assert!(e.state.sessions.get(&id).is_some());
    assert_eq!(e.logout_count().await, 0);
}

#[tokio::test]
async fn an_oidc_callback_with_a_session_cookie_replaces_that_session() {
    let (e, uid) = oidc_env().await;
    let (pq, pair) = oidc_to_callback(&e).await;
    let r = callback(&e, &pq, Some(&pair)).await;
    assert_eq!(r.status(), StatusCode::SEE_OTHER);
    let c = cookie_named(&r, "kca_session").unwrap();
    let session_pair = c.split(';').next().unwrap().to_string();
    let first = e.state.sessions.newest_for(uid).unwrap().0;
    let (pq, pair) = oidc_to_callback(&e).await;
    let r = callback(&e, &pq, Some(&format!("{pair}; {session_pair}"))).await;
    assert_eq!(r.status(), StatusCode::SEE_OTHER);
    e.wait_logouts(1).await;
    assert!(e.state.sessions.get(&first).is_none());
    assert_ne!(e.state.sessions.newest_for(uid).unwrap().0, first);
}

#[tokio::test]
async fn https_origins_use_the_host_prefixed_login_cookie() {
    let e = env(Opts {
        https: true,
        oidc: true,
        ..Opts::default()
    })
    .await;
    let r = e.http.get(e.url("/auth/oidc/start")).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::SEE_OTHER);
    let c = cookie_named(&r, "__Host-kca_login").expect("host-prefixed login cookie");
    assert!(c.contains("; Secure") && c.contains("; Path=/") && c.contains("; HttpOnly"));
    assert!(!c.contains("Domain"));
    assert!(cookie_named(&r, "kca_login").is_none());
}

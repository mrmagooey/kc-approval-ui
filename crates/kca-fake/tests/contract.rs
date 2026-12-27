//! Contract tests of the fake itself: each behaviour the later tasks rely on.

use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use futures::StreamExt;
use kca_fake::{canonical_args, canonical_digest, Fake, FakeHandle};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const VERIFIER: &str = "0123456789012345678901234567890123456789012345";
const REDIRECT: &str = "http://app.test/auth/callback";

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
}

/// Status and JSON body; an empty body is `Null`, anything else must parse.
async fn read(r: reqwest::Response) -> (u16, Value) {
    let status = r.status().as_u16();
    let text = r.text().await.unwrap();
    let body = if text.is_empty() {
        Value::Null
    } else {
        serde_json::from_str(&text).expect("JSON body")
    };
    (status, body)
}

async fn ctl_raw(f: &FakeHandle, path: &str, body: Value) -> (u16, Value) {
    read(
        client()
            .post(format!("{}/control/{path}", f.control))
            .json(&body)
            .send()
            .await
            .unwrap(),
    )
    .await
}

async fn ctl(f: &FakeHandle, path: &str, body: Value) -> Value {
    let (st, v) = ctl_raw(f, path, body).await;
    assert!((200..300).contains(&st), "control {path}: {st} {v}");
    v
}

async fn ctl_get(f: &FakeHandle, path: &str) -> usize {
    let r = client()
        .get(format!("{}/control/{path}", f.control))
        .send()
        .await
        .unwrap();
    read(r).await.1["count"].as_u64().unwrap() as usize
}

/// Polls `check` until it holds, failing after 5 s.
async fn eventually<F, Fut>(what: &str, mut check: F)
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = bool>,
{
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !check().await {
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for {what}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Starts a fake with user `alice` (password `pw`, oidc sub `sub-alice`) and returns her bearer token.
async fn setup() -> (FakeHandle, String) {
    let f = Fake::start().await;
    ctl(
        &f,
        "add_user",
        json!({"username": "alice", "password": "pw", "sub": "sub-alice"}),
    )
    .await;
    let t = login(&f, "alice", "pw").await;
    (f, t)
}

async fn login(f: &FakeHandle, user: &str, pw: &str) -> String {
    let r = client()
        .post(format!("{}/v1/session", f.admin_url))
        .json(&json!({"type": "local", "username": user, "password": pw}))
        .send()
        .await
        .unwrap();
    let (st, body) = read(r).await;
    assert_eq!(st, 201);
    body["token"].as_str().unwrap().to_string()
}

async fn get(f: &FakeHandle, tok: &str, path: &str) -> (u16, Value) {
    read(
        client()
            .get(format!("{}{path}", f.admin_url))
            .bearer_auth(tok)
            .send()
            .await
            .unwrap(),
    )
    .await
}

async fn decide(f: &FakeHandle, tok: &str, id: &str, body: Value) -> (u16, Value) {
    let r = client()
        .post(format!("{}/v1/approvals/{id}/decision", f.admin_url))
        .bearer_auth(tok)
        .json(&body)
        .send()
        .await
        .unwrap();
    read(r).await
}

async fn create(f: &FakeHandle, owner: &str, args: Value, ttl: u64) -> (String, String) {
    let v = ctl(
        f,
        "create_approval",
        json!({"owner": owner, "tool": "files__delete", "arguments": args, "ttl_secs": ttl,
               "reasons": [{"kind": "approval_tools"}], "source": {"kind": "capability", "capability": "files"}}),
    )
    .await;
    (
        v["id"].as_str().unwrap().into(),
        v["arguments_sha256"].as_str().unwrap().into(),
    )
}

async fn post_authenticate(f: &FakeHandle, content_type: Option<&str>, body: &str) -> (u16, Value) {
    let mut r = client()
        .post(format!("{}/v1/session", f.admin_url))
        .body(body.to_string());
    if let Some(ct) = content_type {
        r = r.header("content-type", ct);
    }
    read(r.send().await.unwrap()).await
}

// ---- /v1/session, whoami, logout -------------------------------------------------------------------------

#[tokio::test]
async fn authenticate_local_returns_token_and_failures_are_bare_401() {
    let (f, tok) = setup().await;
    assert!(tok.len() >= 32);
    for body in [
        r#"{"type":"local","username":"alice","password":"nope"}"#,
        r#"{"type":"local","username":"ghost","password":"pw"}"#,
    ] {
        let r = client()
            .post(format!("{}/v1/session", f.admin_url))
            .header("content-type", "application/json")
            .body(body)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 401);
        assert_eq!(
            r.bytes().await.unwrap().len(),
            0,
            "a credentials failure has no body"
        );
    }
}

#[tokio::test]
async fn authenticate_malformed_bodies_are_400_with_upstream_codes() {
    let (f, _) = setup().await;
    let ok = r#"{"type":"local","username":"alice","password":"pw"}"#;
    let (st, b) = post_authenticate(&f, None, ok).await;
    assert_eq!(
        (st, b["code"].as_str()),
        (400, Some("invalid_content_type"))
    );
    let (st, b) = post_authenticate(&f, Some("text/plain"), ok).await;
    assert_eq!(
        (st, b["code"].as_str()),
        (400, Some("invalid_content_type"))
    );
    let (st, b) = post_authenticate(&f, Some("application/json"), "{nope").await;
    assert_eq!((st, b["code"].as_str()), (400, Some("invalid_json")));
    let (st, b) = post_authenticate(&f, Some("application/json"), r#"{"type":"saml"}"#).await;
    assert_eq!((st, b["code"].as_str()), (400, Some("invalid_body")));
    let (st, b) = post_authenticate(
        &f,
        Some("application/json"),
        r#"{"type":"local","username":"alice"}"#,
    )
    .await;
    assert_eq!(
        (st, b["code"].as_str(), b["field"].as_str()),
        (400, Some("missing_field"), Some("password"))
    );
    let (st, b) = post_authenticate(&f, Some("application/json"), r#"{"type":"oidc"}"#).await;
    assert_eq!((st, b["field"].as_str()), (400, Some("id_token")));
}

#[tokio::test]
async fn session_describe_and_missing_credential() {
    let (f, tok) = setup().await;
    let (st, body) = get(&f, &tok, "/v1/session").await;
    assert_eq!(st, 200);
    assert_eq!(body["user"]["username"], "alice");
    assert_eq!(body["user"]["id"].as_str().unwrap().len(), 36);
    assert_eq!(body["user"]["integration"], false);
    assert_eq!(body["credential"]["kind"], "session");
    assert!(body["credential"]["created_at"].is_string());
    assert!(body["expires_at"].as_str().unwrap().ends_with('Z'));
    assert_eq!(body["permissions"], json!([]));
    assert_eq!(body["is_operator"], false);
    assert_eq!(body["version"], "0.1.0");
    for path in ["/v1/session", "/v1/approvals", "/v1/approval-events"] {
        let (st, b) = read(
            client()
                .get(format!("{}{path}", f.admin_url))
                .send()
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(
            (st, b["code"].as_str()),
            (401, Some("unauthorized")),
            "{path}"
        );
    }
    assert_eq!(get(&f, "bogus", "/v1/session").await.0, 401);
}

#[tokio::test]
async fn login_answers_201_with_the_token_and_the_session_object() {
    let (f, _) = setup().await;
    let r = client()
        .post(format!("{}/v1/session", f.admin_url))
        .json(&json!({"type": "local", "username": "alice", "password": "pw"}))
        .send()
        .await
        .unwrap();
    let (st, b) = read(r).await;
    assert_eq!(st, 201);
    let tok = b["token"].as_str().unwrap();
    // The object of the login is the object GET /v1/session serves for that token (the same instants).
    assert_eq!(get(&f, tok, "/v1/session").await.1, b["session"]);
    // The old paths are gone, with no alias.
    for (m, path) in [
        ("POST", "/authenticate"),
        ("GET", "/admin/whoami"),
        ("POST", "/admin/logout"),
    ] {
        let r = client()
            .request(m.parse().unwrap(), format!("{}{path}", f.admin_url))
            .bearer_auth(tok)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 404, "{m} {path}");
    }
}

#[tokio::test]
async fn session_permissions_operator_and_features_follow_the_controls() {
    let (f, tok) = setup().await;
    let session = |tok: String| {
        let f = &f;
        async move { get(f, &tok, "/v1/session").await.1 }
    };
    // tools_grant and volumes_admin stand for grants; admin implies nothing extra in the list.
    ctl(
        &f,
        "set_tools_grant",
        json!({"username": "alice", "grant": "read"}),
    )
    .await;
    let b = session(tok.clone()).await;
    assert_eq!(
        b["permissions"],
        json!([{"resource": "admin:tools", "verb": "read"}])
    );
    assert_eq!(b["is_operator"], true);
    ctl(
        &f,
        "set_permissions",
        json!({"username": "alice", "permissions": [
            {"resource": "tool:echo", "verb": "invoke"}, {"resource": "admin:*", "verb": "admin"}]}),
    )
    .await;
    let b = session(tok.clone()).await;
    assert_eq!(
        b["permissions"],
        json!([
            {"resource": "admin:*", "verb": "admin"},
            {"resource": "admin:tools", "verb": "read"},
            {"resource": "tool:echo", "verb": "invoke"}
        ])
    );
    // A wildcard grant opens the tools routes too, by core's rule.
    ctl(
        &f,
        "set_tools_grant",
        json!({"username": "alice", "grant": "none"}),
    )
    .await;
    assert_eq!(get(&f, &tok, "/admin/registry/tools").await.0, 200);
    ctl(
        &f,
        "set_permissions",
        json!({"username": "alice", "permissions": [{"resource": "tool:*", "verb": "admin"}]}),
    )
    .await;
    assert_eq!(get(&f, &tok, "/admin/registry/tools").await.0, 403);
    let b = session(tok.clone()).await;
    assert_eq!(b["is_operator"], false);
    let (st, _) = read(
        client()
            .post(format!("{}/control/set_permissions", f.control))
            .json(&json!({"username": "alice", "permissions": [{"resource": "x", "verb": "read"}]}))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(st, 400);

    // Features follow the real switches and can be forced.
    let feats = session(tok.clone()).await["features"].clone();
    assert_eq!(
        feats,
        json!({"agent_run_api": false, "tool_call_api": true, "activity": true,
               "delegated_access": true, "local_login": true, "oidc_login": true})
    );
    ctl(&f, "activity_set_disabled", json!({"disabled": true})).await;
    ctl(&f, "delegated_set_disabled", json!({"disabled": true})).await;
    ctl(&f, "set_oidc_disabled", json!({"disabled": true})).await;
    let feats = session(tok.clone()).await["features"].clone();
    assert_eq!(feats["activity"], false);
    assert_eq!(feats["delegated_access"], false);
    assert_eq!(feats["oidc_login"], false);
    ctl(
        &f,
        "set_features",
        json!({"features": {"activity": true, "extra": true}}),
    )
    .await;
    let feats = session(tok.clone()).await["features"].clone();
    assert_eq!(
        (&feats["activity"], &feats["extra"]),
        (&json!(true), &json!(true))
    );
    ctl(&f, "set_features", json!({"features": {"activity": null}})).await;
    assert_eq!(session(tok.clone()).await["features"]["activity"], false);

    // A thinner object.
    ctl(
        &f,
        "session_shape",
        json!({"omit": ["permissions", "features"]}),
    )
    .await;
    let b = session(tok.clone()).await;
    assert!(b.get("permissions").is_none() && b.get("features").is_none());
    assert!(b.get("user").is_some());
    ctl(&f, "session_shape", json!({"login_without_session": true})).await;
    let r = client()
        .post(format!("{}/v1/session", f.admin_url))
        .json(&json!({"type": "local", "username": "alice", "password": "pw"}))
        .send()
        .await
        .unwrap();
    let (st, b) = read(r).await;
    assert_eq!(st, 201);
    assert!(b.get("session").is_none() && b["token"].is_string());
}

#[tokio::test]
async fn expires_at_is_the_token_ttl_from_login() {
    let f = Fake::start().await;
    ctl(
        &f,
        "add_user",
        json!({"username": "alice", "password": "pw"}),
    )
    .await;
    ctl(&f, "set_token_ttl", json!({"ttl_ms": 120_000})).await;
    let tok = login(&f, "alice", "pw").await;
    let b = get(&f, &tok, "/v1/session").await.1;
    let at =
        |v: &serde_json::Value| chrono::DateTime::parse_from_rfc3339(v.as_str().unwrap()).unwrap();
    assert_eq!(
        (at(&b["expires_at"]) - at(&b["credential"]["created_at"])).num_seconds(),
        120
    );
}

#[tokio::test]
async fn logout_revokes_token_and_is_counted() {
    let (f, tok) = setup().await;
    assert_eq!(ctl_get(&f, "logout_count").await, 0);
    let r = client()
        .delete(format!("{}/v1/session", f.admin_url))
        .bearer_auth(&tok)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
    assert_eq!(get(&f, &tok, "/v1/session").await.0, 401);
    let r = client()
        .delete(format!("{}/v1/session", f.admin_url))
        .bearer_auth(&tok)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    assert_eq!(ctl_get(&f, "logout_count").await, 1);
}

#[tokio::test]
async fn token_ttl_and_expire_token() {
    let f = Fake::start().await;
    ctl(
        &f,
        "add_user",
        json!({"username": "alice", "password": "pw"}),
    )
    .await;
    ctl(&f, "set_token_ttl", json!({"ttl_ms": 0})).await;
    let dead = login(&f, "alice", "pw").await;
    assert_eq!(
        get(&f, &dead, "/v1/session").await.0,
        401,
        "a zero TTL token is already expired"
    );
    ctl(&f, "set_token_ttl", json!({"ttl_ms": 600_000})).await;
    let t = login(&f, "alice", "pw").await;
    assert_eq!(get(&f, &t, "/v1/session").await.0, 200);
    ctl(&f, "expire_token", json!({"token": t})).await;
    assert_eq!(get(&f, &t, "/v1/session").await.0, 401);
}

#[tokio::test]
async fn oidc_disabled_answers_501_before_anything_else() {
    let (f, _) = setup().await;
    ctl(&f, "set_oidc_disabled", json!({"disabled": true})).await;
    let (st, b) = post_authenticate(
        &f,
        Some("application/json"),
        r#"{"type":"oidc","id_token":"x"}"#,
    )
    .await;
    assert_eq!(st, 501);
    assert_eq!(
        b,
        json!({"code": "admin_oidc_disabled",
               "message": "admin OIDC login is not enabled on this coordinator (KUBECLAW_ADMIN_OIDC_AUDIENCE is not set)"})
    );
    // Local login is unaffected, and re-enabling restores the bare 401 for a bad token.
    login(&f, "alice", "pw").await;
    ctl(&f, "set_oidc_disabled", json!({"disabled": false})).await;
    let (st, _) = post_authenticate(
        &f,
        Some("application/json"),
        r#"{"type":"oidc","id_token":"x"}"#,
    )
    .await;
    assert_eq!(st, 401);
}

#[tokio::test]
async fn login_throttle_counts_consecutive_failures_and_a_success_clears() {
    let (f, _) = setup().await;
    ctl(
        &f,
        "set_login_throttle",
        json!({"after_failures": 2, "retry_after_secs": 120}),
    )
    .await;
    let bad = r#"{"type":"local","username":"alice","password":"nope"}"#;
    let good = r#"{"type":"local","username":"alice","password":"pw"}"#;
    for _ in 0..2 {
        assert_eq!(
            post_authenticate(&f, Some("application/json"), bad).await.0,
            401
        );
    }
    // Throttled even for the right password, with upstream's code and a Retry-After in whole seconds.
    let r = client()
        .post(format!("{}/v1/session", f.admin_url))
        .header("content-type", "application/json")
        .body(good)
        .send()
        .await
        .unwrap();
    let retry: u64 = r.headers()["retry-after"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((1..=120).contains(&retry));
    let (st, b) = read(r).await;
    assert_eq!(st, 429);
    assert_eq!(
        b,
        json!({"code": "login_throttled", "message": "too many failed login attempts; retry later"})
    );
    // Another username is not throttled, and a success below the threshold resets the count.
    ctl(&f, "add_user", json!({"username": "bob", "password": "pw"})).await;
    login(&f, "bob", "pw").await;
    ctl(
        &f,
        "set_login_throttle",
        json!({"after_failures": 2, "retry_after_secs": 120}),
    )
    .await;
    assert_eq!(
        post_authenticate(&f, Some("application/json"), bad).await.0,
        401
    );
    login(&f, "alice", "pw").await;
    assert_eq!(
        post_authenticate(&f, Some("application/json"), bad).await.0,
        401
    );
    login(&f, "alice", "pw").await;
}

// ---- IdP ---------------------------------------------------------------------------------------------------

fn challenge_of(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

fn full_params() -> Vec<(&'static str, String)> {
    vec![
        ("response_type", "code".into()),
        ("client_id", "kca-fake-client".into()),
        ("redirect_uri", REDIRECT.into()),
        ("state", "st-1".into()),
        ("nonce", "nonce-1".into()),
        ("code_challenge", challenge_of(VERIFIER)),
        ("code_challenge_method", "S256".into()),
    ]
}

async fn authorize(f: &FakeHandle, params: &[(&str, String)]) -> reqwest::Response {
    client()
        .get(format!("{}/authorize", f.idp_url))
        .query(params)
        .send()
        .await
        .unwrap()
}

/// The `code` an accepted /authorize redirect carries (its `state` must be echoed).
fn code_of(r: &reqwest::Response) -> String {
    assert_eq!(r.status(), 302);
    let loc = url::Url::parse(r.headers()["location"].to_str().unwrap()).unwrap();
    let p: std::collections::HashMap<_, _> = loc.query_pairs().into_owned().collect();
    assert_eq!(p["state"], "st-1");
    p["code"].clone()
}

fn token_form(code: &str) -> Vec<(&'static str, String)> {
    vec![
        ("grant_type", "authorization_code".into()),
        ("code", code.into()),
        ("redirect_uri", REDIRECT.into()),
        ("client_id", "kca-fake-client".into()),
        ("code_verifier", VERIFIER.into()),
    ]
}

async fn token(f: &FakeHandle, form: &[(&str, String)]) -> (u16, Value) {
    read(
        client()
            .post(format!("{}/token", f.idp_url))
            .form(form)
            .send()
            .await
            .unwrap(),
    )
    .await
}

/// Runs a valid authorize + token exchange (optionally with a `login_hint`) and returns the id_token.
async fn id_token_for(f: &FakeHandle, hint: Option<&str>) -> String {
    let mut p = full_params();
    if let Some(h) = hint {
        p.push(("login_hint", h.into()));
    }
    let code = code_of(&authorize(f, &p).await);
    let (st, b) = token(f, &token_form(&code)).await;
    assert_eq!(st, 200, "{b}");
    b["id_token"].as_str().unwrap().to_string()
}

fn claims(jwt: &str) -> Value {
    let payload = jwt.split('.').nth(1).unwrap();
    serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).unwrap()).unwrap()
}

async fn authenticate_oidc(f: &FakeHandle, id_token: &str) -> reqwest::Response {
    client()
        .post(format!("{}/v1/session", f.admin_url))
        .json(&json!({"type": "oidc", "id_token": id_token}))
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn oidc_flow_maps_sub_to_user() {
    let (f, _) = setup().await;
    let id_token = id_token_for(&f, Some("sub-alice")).await;
    let c = claims(&id_token);
    assert_eq!(c["iss"], f.idp_url.as_str());
    assert_eq!(c["aud"], f.idp_client_id.as_str());
    assert_eq!(c["sub"], "sub-alice");
    assert_eq!(c["nonce"], "nonce-1");
    assert!(c["exp"].as_i64().unwrap() > chrono_now());
    let (st, b) = read(authenticate_oidc(&f, &id_token).await).await;
    assert_eq!(st, 201);
    assert_eq!(
        get(&f, b["token"].as_str().unwrap(), "/v1/session").await.1["user"]["username"],
        "alice"
    );
}

#[tokio::test]
async fn oidc_rejects_unknown_sub_tampered_garbage_and_expired_tokens_with_bare_401() {
    let (f, _) = setup().await;
    let good = id_token_for(&f, Some("sub-alice")).await;
    let stranger = id_token_for(&f, Some("stranger")).await;
    ctl(&f, "idp", json!({"exp_in_secs": -10})).await;
    let expired = id_token_for(&f, Some("sub-alice")).await;
    for bad in [stranger, format!("{good}x"), "garbage".to_string(), expired] {
        let r = authenticate_oidc(&f, &bad).await;
        assert_eq!(r.status(), 401);
        assert_eq!(r.bytes().await.unwrap().len(), 0);
    }
}

#[tokio::test]
async fn oidc_user_without_explicit_username_is_named_after_issuer_and_sub() {
    let f = Fake::start().await;
    let v = ctl(&f, "add_user", json!({"sub": "abc"})).await;
    let want = format!("oidc:{}:abc", f.idp_url);
    assert_eq!(v["username"], want.as_str());
    let (_, b) = read(authenticate_oidc(&f, &id_token_for(&f, Some("abc")).await).await).await;
    assert_eq!(
        get(&f, b["token"].as_str().unwrap(), "/v1/session").await.1["user"]["username"],
        want.as_str()
    );
}

#[tokio::test]
async fn idp_signs_in_the_default_user_without_a_login_hint() {
    let (f, _) = setup().await;
    ctl(&f, "idp", json!({"default_sub": "sub-alice"})).await;
    assert_eq!(claims(&id_token_for(&f, None).await)["sub"], "sub-alice");
}

#[tokio::test]
async fn authorize_refuses_each_missing_or_wrong_parameter() {
    let (f, _) = setup().await;
    for drop in [
        "response_type",
        "client_id",
        "redirect_uri",
        "state",
        "code_challenge",
        "code_challenge_method",
    ] {
        let p: Vec<_> = full_params()
            .into_iter()
            .filter(|(k, _)| *k != drop)
            .collect();
        let (st, _) = read(authorize(&f, &p).await).await;
        assert_eq!(st, 400, "without {drop}");
    }
    for (k, v) in [
        ("code_challenge_method", "plain"),
        ("client_id", "other"),
        ("response_type", "token"),
    ] {
        let p: Vec<_> = full_params()
            .into_iter()
            .map(|(a, b)| if a == k { (a, v.to_string()) } else { (a, b) })
            .collect();
        assert_eq!(read(authorize(&f, &p).await).await.0, 400, "{k}={v}");
    }
}

#[tokio::test]
async fn token_refuses_each_missing_or_wrong_parameter_and_reused_codes() {
    let (f, _) = setup().await;
    for drop in [
        "grant_type",
        "code",
        "redirect_uri",
        "client_id",
        "code_verifier",
    ] {
        let code = code_of(&authorize(&f, &full_params()).await);
        let form: Vec<_> = token_form(&code)
            .into_iter()
            .filter(|(k, _)| *k != drop)
            .collect();
        assert_eq!(token(&f, &form).await.0, 400, "without {drop}");
    }
    for (k, v) in [
        ("code_verifier", "x".repeat(50)),
        ("redirect_uri", "http://evil.test/cb".into()),
    ] {
        let code = code_of(&authorize(&f, &full_params()).await);
        let form: Vec<_> = token_form(&code)
            .into_iter()
            .map(|(a, b)| if a == k { (a, v.clone()) } else { (a, b) })
            .collect();
        let (st, b) = token(&f, &form).await;
        assert_eq!(
            (st, b["error"].as_str()),
            (400, Some("invalid_grant")),
            "wrong {k}"
        );
        // The failed attempt burned the code.
        assert_eq!(token(&f, &token_form(&code)).await.0, 400);
    }
    let code = code_of(&authorize(&f, &full_params()).await);
    assert_eq!(token(&f, &token_form(&code)).await.0, 200);
    assert_eq!(
        token(&f, &token_form(&code)).await.0,
        400,
        "a code is single use"
    );
    assert_eq!(token(&f, &token_form("nonsense")).await.0, 400);
}

#[tokio::test]
async fn idp_wrong_nonce_affects_exactly_the_next_token() {
    let (f, _) = setup().await;
    ctl(&f, "idp", json!({"wrong_nonce": true})).await;
    assert_ne!(claims(&id_token_for(&f, None).await)["nonce"], "nonce-1");
    assert_eq!(claims(&id_token_for(&f, None).await)["nonce"], "nonce-1");
}

#[tokio::test]
async fn idp_next_error_token_fails_once() {
    let (f, _) = setup().await;
    ctl(&f, "idp", json!({"next_error": "token"})).await;
    let code = code_of(&authorize(&f, &full_params()).await);
    assert_eq!(token(&f, &token_form(&code)).await.0, 400);
    id_token_for(&f, None).await;
}

#[tokio::test]
async fn idp_next_error_authorize_redirects_back_with_error_and_state_once() {
    let (f, _) = setup().await;
    ctl(&f, "idp", json!({"next_error": "authorize"})).await;
    let r = authorize(&f, &full_params()).await;
    let loc = r.headers()["location"].to_str().unwrap().to_string();
    assert!(
        loc.contains("error=access_denied") && loc.contains("state=st-1") && !loc.contains("code="),
        "{loc}"
    );
    code_of(&authorize(&f, &full_params()).await);
}

#[tokio::test]
async fn control_rejects_invalid_values() {
    let (f, _) = setup().await;
    let (id, _) = create(&f, "alice", json!({}), 60).await;
    assert_eq!(
        ctl_raw(&f, "idp", json!({"next_error": "boom"})).await.0,
        400
    );
    for (state, resolution) in [("bogus", "api"), ("pending", "api"), ("denied", "bogus")] {
        let (st, _) = ctl_raw(
            &f,
            "resolve",
            json!({"id": id, "state": state, "resolution": resolution}),
        )
        .await;
        assert_eq!(st, 400, "{state}/{resolution}");
    }
    for status in [200, 302, 99, 600] {
        assert_eq!(
            ctl_raw(&f, "fail_next", json!({"path": "/x", "status": status}))
                .await
                .0,
            400,
            "{status}"
        );
    }
    assert_eq!(
        ctl_raw(&f, "add_user", json!({"password": "x"})).await.0,
        400
    );
}

fn chrono_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

// ---- canonical digest --------------------------------------------------------------------------------------

#[test]
fn canonical_args_matches_upstream_vectors() {
    // Vectors from kubeclaw-core turn/approval.rs tests.
    let v = json!({"b": 1, "a": {"z": [3, {"y": 1, "x": 2}], "c": "é€😀"}});
    assert_eq!(
        canonical_args(&v),
        r#"{"a":{"c":"é€😀","z":[3,{"x":2,"y":1}]},"b":1}"#
    );

    let v = json!({"k": "a\u{202e}b\u{200b}c\u{feff}", "\u{2066}key": "é€😀"});
    let text = canonical_args(&v);
    assert_eq!(
        text,
        "{\"k\":\"a\\u202eb\\u200bc\\ufeff\",\"\\u2066key\":\"é€😀\"}"
    );
    for c in ['\u{202e}', '\u{2066}', '\u{200b}', '\u{feff}'] {
        assert!(!text.contains(c));
    }
    assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), v);

    let all: String = ('\u{202a}'..='\u{202e}')
        .chain('\u{2066}'..='\u{2069}')
        .chain([
            '\u{200e}', '\u{200f}', '\u{61c}', '\u{200b}', '\u{200c}', '\u{200d}', '\u{2060}',
            '\u{feff}',
        ])
        .collect();
    let v2 = Value::String(all);
    let t2 = canonical_args(&v2);
    assert!(t2.is_ascii());
    assert_eq!(serde_json::from_str::<Value>(&t2).unwrap(), v2);
}

#[test]
fn canonical_digest_is_sha256_hex_of_the_canonical_text() {
    let v = json!({"k": "a\u{202e}b", "n": [1, 2]});
    let want: String = Sha256::digest(canonical_args(&v).as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(canonical_digest(&v), want);
    assert_eq!(
        canonical_digest(&json!({"b": 1, "a": 2})),
        canonical_digest(&json!({"a": 2, "b": 1}))
    );
}

// ---- approvals: list, get, decision ------------------------------------------------------------------------

#[tokio::test]
async fn list_is_owner_filtered_paged_and_never_has_arguments() {
    let (f, tok) = setup().await;
    ctl(&f, "add_user", json!({"username": "bob", "password": "pw"})).await;
    let mut ids = vec![];
    for i in 0..5 {
        ids.push(create(&f, "alice", json!({"n": i}), 600).await.0);
    }
    create(&f, "bob", json!({"n": 99}), 600).await;
    ctl(
        &f,
        "resolve",
        json!({"id": ids[0], "state": "denied", "resolution": "channel"}),
    )
    .await;

    let (st, p1) = get(&f, &tok, "/v1/approvals?limit=2").await;
    assert_eq!(st, 200);
    let got: Vec<&str> = p1["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap())
        .collect();
    assert_eq!(got, [ids[4].as_str(), ids[3].as_str()], "newest first");
    assert!(p1["items"]
        .as_array()
        .unwrap()
        .iter()
        .all(|i| i.get("arguments").is_none()));
    let cur = p1["next_cursor"].as_str().unwrap();
    let (_, p2) = get(&f, &tok, &format!("/v1/approvals?limit=2&cursor={cur}")).await;
    let (_, p3) = get(
        &f,
        &tok,
        &format!(
            "/v1/approvals?limit=2&cursor={}",
            p2["next_cursor"].as_str().unwrap()
        ),
    )
    .await;
    assert_eq!(p2["items"][0]["id"], ids[2].as_str());
    assert_eq!(
        p3["items"].as_array().unwrap().len(),
        1,
        "alice has 5, never bob's"
    );
    assert!(p3["next_cursor"].is_null());

    let (_, pending) = get(&f, &tok, "/v1/approvals?status=pending").await;
    assert_eq!(pending["items"].as_array().unwrap().len(), 4);
    let (_, denied) = get(&f, &tok, "/v1/approvals?status=denied").await;
    assert_eq!(denied["items"][0]["id"], ids[0].as_str());
    assert_eq!(denied["items"][0]["resolution"], "channel");
}

#[tokio::test]
async fn list_query_errors_use_upstream_codes() {
    let (f, tok) = setup().await;
    for (q, code) in [
        ("status=bogus", "invalid_status"),
        ("state=pending", "unknown_parameter"),
        ("limit=0", "invalid_limit"),
        ("limit=501", "invalid_limit"),
        ("cursor=%21", "invalid_cursor"),
        ("limit=abc", "invalid_limit"),
        ("limit=-1", "invalid_limit"),
    ] {
        let (st, b) = get(&f, &tok, &format!("/v1/approvals?{q}")).await;
        assert_eq!((st, b["code"].as_str()), (400, Some(code)), "{q}");
        if q.starts_with("limit") {
            assert_eq!(b["field"], "limit", "{q}");
        }
    }
}

#[tokio::test]
async fn timestamps_are_chrono_serde_rfc3339_with_fractional_seconds() {
    let (f, tok) = setup().await;
    let (id, _) = create(&f, "alice", json!({}), 600).await;
    let (_, v) = get(&f, &tok, &format!("/v1/approvals/{id}")).await;
    for k in ["created_at", "expires_at"] {
        let s = v[k].as_str().unwrap();
        assert!(s.ends_with('Z') && s.contains('.'), "{k}: {s}");
        chrono_parse(s);
    }
}

fn chrono_parse(s: &str) {
    // `YYYY-MM-DDTHH:MM:SS.ffffffZ`
    let b = s.as_bytes();
    assert!(
        b[4] == b'-' && b[10] == b'T' && b[13] == b':' && b[19] == b'.',
        "{s}"
    );
}

#[tokio::test]
async fn get_has_arguments_only_while_pending_and_foreign_equals_missing() {
    let (f, tok) = setup().await;
    ctl(&f, "add_user", json!({"username": "bob", "password": "pw"})).await;
    let (id, digest) = create(&f, "alice", json!({"path": "/x"}), 600).await;
    let (bob_id, _) = create(&f, "bob", json!({}), 600).await;

    let (st, v) = get(&f, &tok, &format!("/v1/approvals/{id}")).await;
    assert_eq!(st, 200);
    assert_eq!(v["arguments"], json!({"path": "/x"}));
    assert_eq!(v["arguments_sha256"], digest.as_str());
    assert_eq!(v["status"], "pending");
    assert!(v.get("state").is_none());
    assert!(v["decided_by"].is_null() && v.as_object().unwrap().contains_key("decided_by"));
    for k in ["created_at", "expires_at"] {
        let t = v[k].as_str().unwrap();
        // YYYY-MM-DDTHH:MM:SS.mmmZ
        assert!(
            t.len() == 24
                && t.ends_with('Z')
                && t.as_bytes()[19] == b'.'
                && t[20..23].bytes().all(|b| b.is_ascii_digit()),
            "{k}: {t}"
        );
    }
    assert_eq!(
        v["source"],
        json!({"kind": "capability", "capability": "files"})
    );
    for k in [
        "resolution",
        "rewritten_by",
        "turn_id",
        "channel_instance",
        "conversation_ref",
        "created_at",
        "expires_at",
        "decided_at",
    ] {
        assert!(v.get(k).is_some(), "missing {k}");
    }

    let foreign = get(&f, &tok, &format!("/v1/approvals/{bob_id}")).await;
    let missing = get(&f, &tok, &format!("/v1/approvals/{}", uuid::Uuid::new_v4())).await;
    let junk = get(&f, &tok, "/v1/approvals/not-a-uuid").await;
    assert_eq!(foreign, missing);
    assert_eq!(foreign, junk);
    assert_eq!(foreign.0, 404);
    assert_eq!(foreign.1["code"], "not_found");

    ctl(
        &f,
        "resolve",
        json!({"id": id, "state": "approved", "resolution": "channel"}),
    )
    .await;
    let (_, v) = get(&f, &tok, &format!("/v1/approvals/{id}")).await;
    assert_eq!(v["status"], "approved");
    assert!(
        v.get("arguments").is_none(),
        "arguments are gone once resolved"
    );
    assert!(v["decided_at"].is_string());
}

#[tokio::test]
async fn decision_answers_200_409_404_and_400() {
    let (f, tok) = setup().await;
    ctl(&f, "add_user", json!({"username": "bob", "password": "pw"})).await;
    let (id, digest) = create(&f, "alice", json!({"a": 1}), 600).await;
    let (bob_id, bob_digest) = create(&f, "bob", json!({}), 600).await;

    let (st, b) = decide(
        &f,
        &tok,
        &id,
        json!({"decision": "maybe", "arguments_sha256": digest}),
    )
    .await;
    assert_eq!(
        (st, b["code"].as_str(), b["field"].as_str()),
        (400, Some("invalid_decision"), Some("decision"))
    );
    let (st, b) = decide(&f, &tok, &id, json!({"nonsense": true})).await;
    assert_eq!(
        (st, b["code"].as_str(), b["field"].as_str()),
        (400, Some("unknown_field"), Some("nonsense"))
    );
    let (st, b) = decide(&f, &tok, &id, json!({"decision": "approve"})).await;
    assert_eq!(
        (st, b["code"].as_str(), b["field"].as_str()),
        (400, Some("missing_field"), Some("arguments_sha256"))
    );

    let (st, b) = decide(
        &f,
        &tok,
        &id,
        json!({"decision": "approve", "arguments_sha256": "0".repeat(64)}),
    )
    .await;
    assert_eq!((st, b["code"].as_str()), (409, Some("arguments_mismatch")));
    assert_eq!(
        get(&f, &tok, &format!("/v1/approvals/{id}")).await.1["status"],
        "pending"
    );

    // Foreign and missing are the same 404.
    let foreign = decide(
        &f,
        &tok,
        &bob_id,
        json!({"decision": "approve", "arguments_sha256": bob_digest}),
    )
    .await;
    let missing = decide(
        &f,
        &tok,
        &uuid::Uuid::new_v4().to_string(),
        json!({"decision": "approve", "arguments_sha256": digest}),
    )
    .await;
    assert_eq!(foreign, missing);
    assert_eq!(foreign.0, 404);

    let (st, b) = decide(
        &f,
        &tok,
        &id,
        json!({"decision": "approve", "arguments_sha256": digest}),
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(
        (b["status"].as_str(), b["resolution"].as_str()),
        (Some("approved"), Some("api"))
    );
    assert!(b.get("arguments").is_none());

    let (st, b) = decide(
        &f,
        &tok,
        &id,
        json!({"decision": "deny", "arguments_sha256": digest}),
    )
    .await;
    assert_eq!(
        (st, b["code"].as_str(), b["status"].as_str()),
        (409, Some("not_pending"), Some("approved"))
    );
}

#[tokio::test]
async fn decision_body_errors_precede_id_parsing_and_need_json_content_type() {
    let (f, tok) = setup().await;
    let url = format!("{}/v1/approvals/not-a-uuid/decision", f.admin_url);
    let good = r#"{"decision":"approve","arguments_sha256":"x"}"#;
    for (ct, body, code) in [
        (None, good, "invalid_content_type"),
        (Some("text/plain"), good, "invalid_content_type"),
        (Some("application/json"), "{nope", "invalid_json"),
    ] {
        let mut r = client().post(&url).bearer_auth(&tok).body(body.to_string());
        if let Some(ct) = ct {
            r = r.header("content-type", ct);
        }
        let (st, b) = read(r.send().await.unwrap()).await;
        assert_eq!((st, b["code"].as_str()), (400, Some(code)), "{ct:?} {body}");
    }
    // With a valid body, the bad id is the usual 404.
    let r = client()
        .post(&url)
        .bearer_auth(&tok)
        .header("content-type", "application/json")
        .body(good)
        .send()
        .await
        .unwrap();
    assert_eq!(read(r).await.0, 404);
}

#[tokio::test]
async fn decision_delay_answers_202_then_resolves() {
    let (f, tok) = setup().await;
    let (id, digest) = create(&f, "alice", json!({}), 600).await;
    ctl(&f, "set_decision_delay", json!({"ms": 300})).await;
    let (st, b) = decide(
        &f,
        &tok,
        &id,
        json!({"decision": "deny", "arguments_sha256": digest}),
    )
    .await;
    assert_eq!((st, b["status"].as_str()), (202, Some("pending")));
    // A second decision while one is in progress is 409 not_pending with state pending.
    let (st, b) = decide(
        &f,
        &tok,
        &id,
        json!({"decision": "approve", "arguments_sha256": digest}),
    )
    .await;
    assert_eq!((st, b["status"].as_str()), (409, Some("pending")));
    let path = format!("/v1/approvals/{id}");
    eventually("the delayed decision", || async {
        get(&f, &tok, &path).await.1["status"] == "denied"
    })
    .await;
    let (_, v) = get(&f, &tok, &path).await;
    assert_eq!(v["resolution"], "api");
}

#[tokio::test]
async fn approvals_expire_at_their_ttl() {
    let (f, tok) = setup().await;
    let (id, digest) = create(&f, "alice", json!({}), 0).await;
    let (_, v) = get(&f, &tok, &format!("/v1/approvals/{id}")).await;
    assert_eq!(
        (v["status"].as_str(), v["resolution"].as_str()),
        (Some("expired"), Some("timeout"))
    );
    let (st, b) = decide(
        &f,
        &tok,
        &id,
        json!({"decision": "approve", "arguments_sha256": digest}),
    )
    .await;
    assert_eq!((st, b["status"].as_str()), (409, Some("expired")));
}

// ---- fail_next ---------------------------------------------------------------------------------------------

#[tokio::test]
async fn fail_next_answers_queued_failures_in_order_then_recovers() {
    let (f, tok) = setup().await;
    ctl(
        &f,
        "fail_next",
        json!({"path": "/v1/approvals", "status": 503}),
    )
    .await;
    ctl(
        &f,
        "fail_next",
        json!({"path": "/v1/approvals", "status": 500, "code": "boom", "message": "m"}),
    )
    .await;
    let (st, b) = get(&f, &tok, "/v1/approvals").await;
    assert_eq!((st, b["code"].as_str()), (503, Some("injected_failure")));
    let (st, b) = get(&f, &tok, "/v1/approvals").await;
    assert_eq!((st, b), (500, json!({"code": "boom", "message": "m"})));
    assert_eq!(get(&f, &tok, "/v1/approvals").await.0, 200);
}

#[tokio::test]
async fn fail_next_supports_bare_body_and_retry_after() {
    let (f, tok) = setup().await;
    ctl(
        &f,
        "fail_next",
        json!({"path": "/v1/session", "status": 502, "bare": true}),
    )
    .await;
    let r = client()
        .get(format!("{}/v1/session", f.admin_url))
        .bearer_auth(&tok)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 502);
    assert_eq!(r.bytes().await.unwrap().len(), 0);

    ctl(
        &f,
        "fail_next",
        json!({"path": "/v1/approvals", "status": 429, "retry_after": 7,
                                  "body": {"code": "too_many_requests", "message": "slow down"}}),
    )
    .await;
    let r = client()
        .get(format!("{}/v1/approvals", f.admin_url))
        .bearer_auth(&tok)
        .send()
        .await
        .unwrap();
    assert_eq!(r.headers()["retry-after"], "7");
    assert_eq!(
        read(r).await,
        (
            429,
            json!({"code": "too_many_requests", "message": "slow down"})
        )
    );
}

// ---- SSE ---------------------------------------------------------------------------------------------------

/// Reads SSE frames off a response.
struct Sse {
    stream: std::pin::Pin<Box<dyn futures::Stream<Item = reqwest::Result<bytes::Bytes>> + Send>>,
    buf: String,
}

impl Sse {
    #[allow(clippy::result_large_err)]
    async fn open(f: &FakeHandle, tok: &str) -> Result<Sse, reqwest::Response> {
        Sse::open_at(f, tok, "/v1/approval-events", None).await
    }

    /// Opens any stream path, optionally resuming from a `Last-Event-ID`.
    #[allow(clippy::result_large_err)]
    async fn open_at(
        f: &FakeHandle,
        tok: &str,
        path: &str,
        last: Option<&str>,
    ) -> Result<Sse, reqwest::Response> {
        let mut req = client()
            .get(format!("{}{path}", f.admin_url))
            .bearer_auth(tok);
        if let Some(l) = last {
            req = req.header("last-event-id", l);
        }
        let r = req.send().await.unwrap();
        if r.status() != 200 {
            return Err(r);
        }
        Ok(Sse {
            stream: Box::pin(r.bytes_stream()),
            buf: String::new(),
        })
    }

    /// The next frame: `(event name or "" for a comment, data or comment text)`; `None` when the stream closed.
    async fn next(&mut self) -> Option<(String, String)> {
        self.next_full().await.map(|(e, _, d)| (e, d))
    }

    /// The next frame with its `id:` line (`None` when it has none): `(event, id, data)`.
    async fn next_full(&mut self) -> Option<(String, Option<String>, String)> {
        loop {
            if let Some(i) = self.buf.find("\n\n") {
                let frame: String = self.buf.drain(..i + 2).collect();
                let (mut ev, mut data, mut id) = (String::new(), String::new(), None);
                for line in frame.lines() {
                    if let Some(i) = line.strip_prefix("id:") {
                        id = Some(i.trim().to_string());
                    } else if let Some(c) = line.strip_prefix(':') {
                        data = c.trim().into();
                    } else if let Some(e) = line.strip_prefix("event:") {
                        ev = e.trim().into();
                    } else if let Some(d) = line.strip_prefix("data:") {
                        data = d.trim().into();
                    }
                }
                return Some((ev, id, data));
            }
            let chunk = tokio::time::timeout(Duration::from_secs(5), self.stream.next())
                .await
                .expect("sse timeout")?;
            self.buf
                .push_str(std::str::from_utf8(&chunk.unwrap()).unwrap());
        }
    }
}

async fn wait_stream_count(f: &FakeHandle, want: usize) {
    eventually(&format!("stream_count {want}"), || async {
        ctl_get(f, "stream_count").await == want
    })
    .await;
}

fn json_of(data: &str) -> Value {
    serde_json::from_str(data).unwrap()
}

#[tokio::test]
async fn sse_snapshot_then_created_and_resolved_for_the_owner_only() {
    let (f, tok) = setup().await;
    ctl(&f, "add_user", json!({"username": "bob", "password": "pw"})).await;
    let (first, _) = create(&f, "alice", json!({"secret": 1}), 600).await;
    create(&f, "bob", json!({}), 600).await;
    let mut sse = Sse::open(&f, &tok).await.unwrap_or_else(|_| panic!("open"));
    let (ev, data) = sse.next().await.unwrap();
    assert_eq!(ev, "snapshot");
    let snap = json_of(&data);
    assert_eq!(snap["items"].as_array().unwrap().len(), 1);
    assert_eq!(snap["items"][0]["id"], first.as_str());
    assert!(snap["items"][0].get("arguments").is_none());

    create(&f, "bob", json!({}), 600).await; // never delivered to alice
    let (second, _) = create(&f, "alice", json!({"secret": 2}), 600).await;
    let (ev, data) = sse.next().await.unwrap();
    let v = json_of(&data);
    assert_eq!(
        (ev.as_str(), v["id"].as_str()),
        ("approval.created", Some(second.as_str()))
    );
    assert!(v.get("arguments").is_none());

    ctl(
        &f,
        "resolve",
        json!({"id": second, "state": "denied", "resolution": "channel"}),
    )
    .await;
    let (ev, data) = sse.next().await.unwrap();
    let v = json_of(&data);
    assert_eq!(
        (ev.as_str(), v["status"].as_str(), v["resolution"].as_str()),
        ("approval.resolved", Some("denied"), Some("channel"))
    );
}

#[tokio::test]
async fn sse_snapshot_excludes_resolved_and_expired_approvals() {
    let (f, tok) = setup().await;
    let (a, _) = create(&f, "alice", json!({}), 600).await;
    let (b, _) = create(&f, "alice", json!({}), 600).await;
    create(&f, "alice", json!({}), 0).await;
    ctl(
        &f,
        "resolve",
        json!({"id": a, "state": "approved", "resolution": "channel"}),
    )
    .await;
    let mut sse = Sse::open(&f, &tok).await.unwrap_or_else(|_| panic!("open"));
    let (ev, data) = sse.next().await.unwrap();
    assert_eq!(ev, "snapshot");
    let items = json_of(&data)["items"].clone();
    assert_eq!(items.as_array().unwrap().len(), 1);
    assert_eq!(items[0]["id"], b.as_str());
}

#[tokio::test]
async fn sse_delivers_resolved_when_the_sweeper_expires_an_approval() {
    let (f, tok) = setup().await;
    let mut sse = Sse::open(&f, &tok).await.unwrap_or_else(|_| panic!("open"));
    assert_eq!(sse.next().await.unwrap().0, "snapshot");
    let (id, _) = create(&f, "alice", json!({}), 0).await;
    let (ev, data) = sse.next().await.unwrap();
    assert_eq!(
        (ev.as_str(), json_of(&data)["id"].as_str()),
        ("approval.created", Some(id.as_str()))
    );
    let (ev, data) = sse.next().await.unwrap();
    let v = json_of(&data);
    assert_eq!(
        (ev.as_str(), v["status"].as_str(), v["resolution"].as_str()),
        ("approval.resolved", Some("expired"), Some("timeout"))
    );
}

/// The next frame that is not a keepalive comment.
async fn next_frame(sse: &mut Sse) -> (String, Option<String>, String) {
    loop {
        let f = sse.next_full().await.expect("stream closed");
        if !f.0.is_empty() {
            return f;
        }
    }
}

#[tokio::test]
async fn sse_keepalive_comment_and_reset_keeps_the_stream_open() {
    let (f, tok) = setup().await;
    ctl(&f, "set_keepalive", json!({"ms": 100})).await;
    let mut sse = Sse::open(&f, &tok).await.unwrap_or_else(|_| panic!("open"));
    assert_eq!(sse.next().await.unwrap().0, "snapshot");
    assert_eq!(
        sse.next().await.unwrap(),
        (String::new(), "keepalive".to_string())
    );
    let (id, _) = create(&f, "alice", json!({}), 600).await;
    ctl(&f, "emit_reset", json!({"reason": "expired"})).await;
    let (ev, rid, data) = next_frame(&mut sse).await;
    assert_eq!(ev, "approval.created");
    assert!(rid.is_some());
    let (ev, rid, data2) = next_frame(&mut sse).await;
    assert_eq!(
        (ev.as_str(), rid, data2.as_str()),
        ("reset", None, r#"{"reason":"expired"}"#)
    );
    let _ = data;
    // The snapshot follows on the same stream, with the id of the position it reflects, and the stream stays open.
    let (ev, sid, data) = next_frame(&mut sse).await;
    assert_eq!(ev, "snapshot");
    assert!(sid.is_some());
    assert_eq!(json_of(&data)["items"][0]["id"], id.as_str());
    let (id2, _) = create(&f, "alice", json!({}), 600).await;
    let (ev, _, data) = next_frame(&mut sse).await;
    assert_eq!(
        (ev.as_str(), json_of(&data)["id"].as_str()),
        ("approval.created", Some(id2.as_str()))
    );
    // An unknown reason is refused.
    let (st, _) = ctl_raw(&f, "emit_reset", json!({"reason": "bogus"})).await;
    assert_eq!(st, 400);
}

#[tokio::test]
async fn sse_every_data_frame_has_an_id_and_last_event_id_resumes() {
    let (f, tok) = setup().await;
    let (a, _) = create(&f, "alice", json!({}), 600).await;
    let mut sse = Sse::open(&f, &tok).await.unwrap_or_else(|_| panic!("open"));
    let (ev, snap_id, _) = sse.next_full().await.unwrap();
    assert_eq!(ev, "snapshot");
    let snap_id = snap_id.expect("a snapshot carries an id");
    let epoch = snap_id.rsplit_once('-').unwrap().0.to_string();
    assert_eq!(snap_id, format!("{epoch}-1"));
    let (b, _) = create(&f, "alice", json!({}), 600).await;
    let (ev, id_b, _) = next_frame(&mut sse).await;
    assert_eq!(
        (ev.as_str(), id_b),
        ("approval.created", Some(format!("{epoch}-2")))
    );
    ctl(
        &f,
        "resolve",
        json!({"id": a, "state": "denied", "resolution": "channel"}),
    )
    .await;
    let (ev, id_r, _) = next_frame(&mut sse).await;
    assert_eq!(
        (ev.as_str(), id_r),
        ("approval.resolved", Some(format!("{epoch}-3")))
    );
    drop(sse);

    // Resuming from the snapshot's id replays exactly what came after it, with no snapshot.
    let mut again = Sse::open_at(&f, &tok, "/v1/approval-events", Some(&snap_id))
        .await
        .unwrap_or_else(|_| panic!("open"));
    let (ev, id, data) = again.next_full().await.unwrap();
    assert_eq!(
        (ev.as_str(), id, json_of(&data)["id"].as_str()),
        (
            "approval.created",
            Some(format!("{epoch}-2")),
            Some(b.as_str())
        )
    );
    let (ev, id, _) = again.next_full().await.unwrap();
    assert_eq!(
        (ev.as_str(), id),
        ("approval.resolved", Some(format!("{epoch}-3")))
    );
    // Another user's events are in the journal but are not replayed to alice.
    ctl(&f, "add_user", json!({"username": "bob", "password": "pw"})).await;
    create(&f, "bob", json!({}), 600).await;
    let (c, _) = create(&f, "alice", json!({}), 600).await;
    let (ev, id, data) = next_frame(&mut again).await;
    assert_eq!(
        (ev.as_str(), id, json_of(&data)["id"].as_str()),
        (
            "approval.created",
            Some(format!("{epoch}-5")),
            Some(c.as_str())
        )
    );
}

#[tokio::test]
async fn sse_resume_that_cannot_be_served_resets_and_stays_open() {
    let (f, tok) = setup().await;
    for _ in 0..3 {
        create(&f, "alice", json!({}), 600).await;
    }
    let j = ctl(&f, "approvals_journal", json!({})).await;
    let epoch = j["epoch"].as_str().unwrap().to_string();
    assert_eq!(j["seq"], 3);
    // Unparsable, never issued, and another process's epoch.
    for (hdr, reason) in [
        ("junk".to_string(), "unknown_id"),
        (format!("{epoch}-99"), "unknown_id"),
        ("0123456789abcdef-1".to_string(), "restart"),
    ] {
        let mut s = Sse::open_at(&f, &tok, "/v1/approval-events", Some(&hdr))
            .await
            .unwrap_or_else(|_| panic!("open"));
        let (ev, id, data) = s.next_full().await.unwrap();
        assert_eq!((ev.as_str(), id), ("reset", None), "{hdr}");
        assert_eq!(json_of(&data)["reason"], reason, "{hdr}");
        let (ev, id, data) = s.next_full().await.unwrap();
        assert_eq!(ev, "snapshot", "{hdr}");
        assert_eq!(id, Some(format!("{epoch}-3")));
        assert_eq!(json_of(&data)["items"].as_array().unwrap().len(), 3);
    }
    // The stream stays open after the reset and the snapshot: a live event arrives.
    let mut s = Sse::open_at(&f, &tok, "/v1/approval-events", Some("junk"))
        .await
        .unwrap_or_else(|_| panic!("open"));
    assert_eq!(s.next_full().await.unwrap().0, "reset");
    assert_eq!(s.next_full().await.unwrap().0, "snapshot");
    let (x, _) = create(&f, "alice", json!({}), 600).await;
    let (ev, id, data) = next_frame(&mut s).await;
    assert_eq!(
        (ev.as_str(), id, json_of(&data)["id"].as_str()),
        (
            "approval.created",
            Some(format!("{epoch}-4")),
            Some(x.as_str())
        )
    );
    // A journal that kept only the newest events cannot serve an older id.
    ctl(&f, "approvals_set_buffer", json!({"max": 1})).await;
    let mut s = Sse::open_at(&f, &tok, "/v1/approval-events", Some(&format!("{epoch}-1")))
        .await
        .unwrap_or_else(|_| panic!("open"));
    let (ev, _, data) = s.next_full().await.unwrap();
    assert_eq!(ev, "reset");
    assert_eq!(json_of(&data)["reason"], "expired");
    assert_eq!(s.next_full().await.unwrap().0, "snapshot");
}

#[tokio::test]
async fn sse_restarting_the_epoch_ends_streams_and_old_ids_get_reset_restart() {
    let (f, tok) = setup().await;
    create(&f, "alice", json!({}), 600).await;
    let mut sse = Sse::open(&f, &tok).await.unwrap_or_else(|_| panic!("open"));
    let (_, old, _) = sse.next_full().await.unwrap();
    let old = old.unwrap();
    ctl(&f, "approvals_set_epoch", json!({})).await;
    expect_close(&mut sse).await;
    let mut s = Sse::open_at(&f, &tok, "/v1/approval-events", Some(&old))
        .await
        .unwrap_or_else(|_| panic!("open"));
    let (ev, _, data) = s.next_full().await.unwrap();
    assert_eq!(ev, "reset");
    assert_eq!(json_of(&data)["reason"], "restart");
    let (ev, id, _) = s.next_full().await.unwrap();
    assert_eq!(ev, "snapshot");
    assert_ne!(
        id.unwrap().rsplit_once('-').unwrap().0,
        old.rsplit_once('-').unwrap().0
    );
}

/// Drains keepalives until the stream closes, failing if it stays open too long.
async fn expect_close(sse: &mut Sse) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(frame) = sse.next().await {
            assert!(
                frame.0.is_empty(),
                "only keepalives before the close: {frame:?}"
            );
        }
    })
    .await
    .expect("stream did not close");
}

/// Drains keepalives until `session_expired {}`, then expects the close.
async fn expect_session_expired(sse: &mut Sse) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let (ev, id, data) = sse
                .next_full()
                .await
                .expect("closed without session_expired");
            if ev.is_empty() {
                continue;
            }
            assert_eq!(
                (ev.as_str(), id, data.as_str()),
                ("session_expired", None, "{}")
            );
            break;
        }
        assert!(sse.next().await.is_none(), "closes after session_expired");
    })
    .await
    .expect("no session_expired");
}

#[tokio::test]
async fn sse_credential_is_rechecked_at_keepalive() {
    let (f, tok) = setup().await;
    ctl(&f, "set_keepalive", json!({"ms": 150})).await;
    let mut sse = Sse::open(&f, &tok).await.unwrap_or_else(|_| panic!("open"));
    assert_eq!(sse.next().await.unwrap().0, "snapshot");
    ctl(&f, "expire_token", json!({"token": tok})).await;
    expect_session_expired(&mut sse).await;
    wait_stream_count(&f, 0).await;
}

#[tokio::test]
async fn sse_logout_closes_the_stream() {
    let (f, tok) = setup().await;
    ctl(&f, "set_keepalive", json!({"ms": 150})).await;
    let mut sse = Sse::open(&f, &tok).await.unwrap_or_else(|_| panic!("open"));
    assert_eq!(sse.next().await.unwrap().0, "snapshot");
    let r = client()
        .delete(format!("{}/v1/session", f.admin_url))
        .bearer_auth(&tok)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
    expect_session_expired(&mut sse).await;
}

#[tokio::test]
async fn dropping_the_handle_ends_open_streams() {
    let (f, tok) = setup().await;
    let mut sse = Sse::open(&f, &tok).await.unwrap_or_else(|_| panic!("open"));
    assert_eq!(sse.next().await.unwrap().0, "snapshot");
    drop(f);
    let end = tokio::time::timeout(Duration::from_secs(5), sse.next())
        .await
        .expect("no EOF after drop");
    assert!(end.is_none(), "EOF expected, got {end:?}");
}

#[tokio::test]
async fn sse_per_principal_cap_answers_429_and_slots_free_on_close() {
    let (f, tok) = setup().await;
    let mut open = vec![];
    for _ in 0..4 {
        let mut s = Sse::open(&f, &tok).await.unwrap_or_else(|_| panic!("open"));
        assert_eq!(s.next().await.unwrap().0, "snapshot");
        open.push(s);
    }
    assert_eq!(ctl_get(&f, "stream_count").await, 4);
    let r = Sse::open(&f, &tok)
        .await
        .err()
        .expect("fifth stream refused");
    assert_eq!(r.status(), 429);
    assert_eq!(r.headers()["retry-after"], "5");
    assert_eq!(read(r).await.1["code"], "too_many_streams");
    // Another principal is unaffected.
    ctl(&f, "add_user", json!({"username": "bob", "password": "pw"})).await;
    let bob = login(&f, "bob", "pw").await;
    let _bob_stream = Sse::open(&f, &bob)
        .await
        .unwrap_or_else(|_| panic!("bob open"));
    // The cap is settable, and closing a stream frees a slot.
    open.pop();
    wait_stream_count(&f, 4).await; // 3 of alice + 1 of bob
    ctl(&f, "set_stream_cap", json!({"cap": 3})).await;
    assert_eq!(
        Sse::open(&f, &tok)
            .await
            .err()
            .expect("cap lowered")
            .status(),
        429
    );
    ctl(&f, "set_stream_cap", json!({"cap": 4})).await;
    let _again = Sse::open(&f, &tok)
        .await
        .unwrap_or_else(|_| panic!("reopen"));
}

#[tokio::test]
async fn arguments_raw_is_served_verbatim_and_digested_from_its_parsed_value() {
    let (f, tok) = setup().await;
    let raw = r#"{"2":"a","1":"b","1":"dup","n":9007199254740993,"p":1.10,"z":-0,"e":1E+2}"#;
    let v = ctl(
        &f,
        "create_approval",
        json!({"owner": "alice", "tool": "t", "arguments_raw": raw, "ttl_secs": 600}),
    )
    .await;
    let id = v["id"].as_str().unwrap();
    let r = client()
        .get(format!("{}/v1/approvals/{id}", f.admin_url))
        .bearer_auth(&tok)
        .send()
        .await
        .unwrap();
    assert_eq!(r.headers()["content-type"], "application/json");
    let text = r.text().await.unwrap();
    assert!(
        text.ends_with(&format!(",\"arguments\":{raw}}}")),
        "raw text spliced in verbatim: {text}"
    );
    // The body is valid JSON and the digest is that of the parsed value.
    let parsed: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(
        parsed["arguments_sha256"],
        canonical_digest(&serde_json::from_str::<Value>(raw).unwrap()).as_str()
    );
    assert_eq!(parsed["arguments_sha256"], v["arguments_sha256"]);
    // The list never has arguments, and once resolved the raw text is gone too.
    ctl(
        &f,
        "resolve",
        json!({"id": id, "state": "denied", "resolution": "api"}),
    )
    .await;
    let (_, v) = get(&f, &tok, &format!("/v1/approvals/{id}")).await;
    assert!(v.get("arguments").is_none());
    // Not JSON is refused.
    let (st, _) = ctl_raw(
        &f,
        "create_approval",
        json!({"owner": "alice", "tool": "t", "arguments_raw": "{nope", "ttl_secs": 60}),
    )
    .await;
    assert_eq!(st, 400);
}

#[tokio::test]
async fn set_arguments_changes_a_pending_approval_and_its_digest() {
    let (f, tok) = setup().await;
    let (id, old) = create(&f, "alice", json!({"path": "/x"}), 600).await;
    let v = ctl(
        &f,
        "set_arguments",
        json!({"id": id, "arguments": {"path": "/y"}}),
    )
    .await;
    let new = v["arguments_sha256"].as_str().unwrap().to_string();
    assert_ne!(new, old);
    let (_, g) = get(&f, &tok, &format!("/v1/approvals/{id}")).await;
    assert_eq!(g["arguments"], json!({"path": "/y"}));
    assert_eq!(g["arguments_sha256"], new.as_str());
    // The old digest no longer decides; the new one does.
    let (st, b) = decide(
        &f,
        &tok,
        &id,
        json!({"decision": "approve", "arguments_sha256": old}),
    )
    .await;
    assert_eq!((st, b["code"].as_str()), (409, Some("arguments_mismatch")));
    let (st, _) = decide(
        &f,
        &tok,
        &id,
        json!({"decision": "approve", "arguments_sha256": new}),
    )
    .await;
    assert_eq!(st, 200);
    // Raw text can be set too; resolved and unknown approvals are refused.
    let (st, _) = ctl_raw(&f, "set_arguments", json!({"id": id, "arguments": {}})).await;
    assert_eq!(st, 409);
    let (st, _) = ctl_raw(
        &f,
        "set_arguments",
        json!({"id": uuid::Uuid::new_v4(), "arguments": {}}),
    )
    .await;
    assert_eq!(st, 404);
    let (id2, _) = create(&f, "alice", json!({}), 600).await;
    let (st, _) = ctl_raw(
        &f,
        "set_arguments",
        json!({"id": id2, "arguments_raw": "[1.50]"}),
    )
    .await;
    assert_eq!(st, 200);
    let text = client()
        .get(format!("{}/v1/approvals/{id2}", f.admin_url))
        .bearer_auth(&tok)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(text.ends_with(",\"arguments\":[1.50]}"));
    let (st, _) = ctl_raw(
        &f,
        "set_arguments",
        json!({"id": id2, "arguments_raw": "x"}),
    )
    .await;
    assert_eq!(st, 400);
}

#[tokio::test]
async fn rationale_is_omitted_unless_given_and_null_is_explicit() {
    let (f, tok) = setup().await;
    let mk = |extra: Value| {
        let mut b = json!({"owner": "alice", "tool": "t", "arguments": {}, "ttl_secs": 600});
        b.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        b
    };
    let none = ctl(&f, "create_approval", mk(json!({}))).await;
    let null = ctl(&f, "create_approval", mk(json!({"rationale": null}))).await;
    let text = ctl(
        &f,
        "create_approval",
        mk(json!({"rationale": "to tidy up"})),
    )
    .await;
    let id = |v: &Value| v["id"].as_str().unwrap().to_string();

    let (_, d) = get(&f, &tok, &format!("/v1/approvals/{}", id(&none))).await;
    assert!(d.get("rationale").is_none());
    let (_, d) = get(&f, &tok, &format!("/v1/approvals/{}", id(&null))).await;
    assert_eq!(d.get("rationale"), Some(&Value::Null));
    let (_, d) = get(&f, &tok, &format!("/v1/approvals/{}", id(&text))).await;
    assert_eq!(d["rationale"], "to tidy up");

    let (_, l) = get(&f, &tok, "/v1/approvals").await;
    for it in l["items"].as_array().unwrap() {
        let present = it.get("rationale").is_some();
        assert_eq!(present, it["id"] != id(&none).as_str());
    }

    let digest = text["arguments_sha256"].as_str().unwrap();
    let (st, b) = decide(
        &f,
        &tok,
        &id(&text),
        json!({"decision": "approve", "arguments_sha256": digest}),
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(b["rationale"], "to tidy up");
}

#[tokio::test]
async fn set_rationale_changes_or_omits_it_and_answers_404_and_409() {
    let (f, tok) = setup().await;
    let (st, _) = ctl_raw(&f, "set_rationale", json!({"id": uuid::Uuid::new_v4()})).await;
    assert_eq!(st, 404);
    let (id, _) = create(&f, "alice", json!({}), 600).await;
    ctl(&f, "set_rationale", json!({"id": id, "rationale": "x"})).await;
    let (_, d) = get(&f, &tok, &format!("/v1/approvals/{id}")).await;
    assert_eq!(d["rationale"], "x");
    ctl(&f, "set_rationale", json!({"id": id})).await;
    let (_, d) = get(&f, &tok, &format!("/v1/approvals/{id}")).await;
    assert!(d.get("rationale").is_none());
    ctl(
        &f,
        "resolve",
        json!({"id": id, "state": "denied", "resolution": "api"}),
    )
    .await;
    let (st, _) = ctl_raw(&f, "set_rationale", json!({"id": id})).await;
    assert_eq!(st, 409);
}

#[tokio::test]
async fn announced_defaults_false_is_settable_at_create_and_later() {
    let (f, tok) = setup().await;
    let (id, _) = create(&f, "alice", json!({}), 600).await;
    let (_, d) = get(&f, &tok, &format!("/v1/approvals/{id}")).await;
    assert_eq!(d["announced"], false);
    let (st, _) = ctl_raw(
        &f,
        "set_announced",
        json!({"id": uuid::Uuid::new_v4(), "announced": true}),
    )
    .await;
    assert_eq!(st, 404);
    ctl(&f, "set_announced", json!({"id": id, "announced": true})).await;
    let (_, d) = get(&f, &tok, &format!("/v1/approvals/{id}")).await;
    assert_eq!(d["announced"], true);
    let v = ctl(
        &f,
        "create_approval",
        json!({"owner": "alice", "tool": "t", "announced": true}),
    )
    .await;
    let (_, d) = get(
        &f,
        &tok,
        &format!("/v1/approvals/{}", v["id"].as_str().unwrap()),
    )
    .await;
    assert_eq!(d["announced"], true);
}

// ---- the envelope of the router and strict input ----------------------------------------------------------

#[tokio::test]
async fn every_route_refuses_unknown_and_repeated_query_parameters() {
    let (f, tok) = setup().await;
    let (id, _) = create(&f, "alice", json!({}), 600).await;
    ctl(
        &f,
        "set_tools_grant",
        json!({"username": "alice", "grant": "admin"}),
    )
    .await;
    let uuid = "00000000-0000-0000-0000-000000000001";
    for path in [
        "/v1/session".to_string(),
        "/v1/approvals".to_string(),
        "/v1/approval-events".to_string(),
        format!("/v1/approvals/{id}"),
        "/v1/activity/turns".to_string(),
        format!("/v1/activity/turns/{uuid}"),
        "/v1/activity/events".to_string(),
        "/admin/registry/tools".to_string(),
        "/admin/registry/tools/a".to_string(),
        "/v1/delegated/users".to_string(),
        "/v1/access-grants".to_string(),
    ] {
        let (st, b) = get(&f, &tok, &format!("{path}?bogus=1")).await;
        assert_eq!(
            (st, b["code"].as_str(), b["field"].as_str()),
            (400, Some("unknown_parameter"), Some("bogus")),
            "{path}"
        );
    }
    let (st, b) = get(&f, &tok, "/v1/approvals?limit=1&limit=2").await;
    assert_eq!(
        (st, b["code"].as_str(), b["field"].as_str()),
        (400, Some("duplicate_parameter"), Some("limit"))
    );
    let (st, b) = get(&f, &tok, "/v1/activity/turns?limit=abc").await;
    assert_eq!(
        (st, b["code"].as_str(), b["field"].as_str()),
        (400, Some("invalid_limit"), Some("limit"))
    );
    // Authentication answers before the query is read.
    let (st, b) = get(&f, "nope", "/v1/approvals?bogus=1").await;
    assert_eq!((st, b["code"].as_str()), (401, Some("unauthorized")));
    // The decision and the login take no query either.
    let r = client()
        .post(format!("{}/v1/approvals/{id}/decision?x=1", f.admin_url))
        .bearer_auth(&tok)
        .json(&json!({"decision": "approve", "arguments_sha256": "0"}))
        .send()
        .await
        .unwrap();
    let (st, b) = read(r).await;
    assert_eq!((st, b["code"].as_str()), (400, Some("unknown_parameter")));
    let r = client()
        .post(format!("{}/v1/session?x=1", f.admin_url))
        .json(&json!({"type": "local", "username": "alice", "password": "pw"}))
        .send()
        .await
        .unwrap();
    let (st, b) = read(r).await;
    assert_eq!((st, b["code"].as_str()), (400, Some("unknown_parameter")));
}

#[tokio::test]
async fn unknown_paths_and_wrong_methods_answer_the_json_envelope() {
    let (f, tok) = setup().await;
    let (st, b) = get(&f, &tok, "/v1/nothing-here").await;
    assert_eq!((st, b["code"].as_str()), (404, Some("not_found")));
    assert!(b["message"].is_string());
    let r = client()
        .delete(format!("{}/v1/approvals", f.admin_url))
        .bearer_auth(&tok)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 405);
    let allow = r.headers()["allow"].to_str().unwrap().to_string();
    assert!(allow.contains("GET"), "{allow}");
    let (_, b) = read(r).await;
    assert_eq!(b["code"], "method_not_allowed");
}

#[tokio::test]
async fn create_approval_started_via_and_parent_task_round_trip() {
    let (f, tok) = setup().await;
    let mk = |extra: Value| {
        let mut b =
            json!({"owner": "alice", "tool": "files__delete", "arguments": {}, "ttl_secs": 60});
        b.as_object_mut()
            .unwrap()
            .extend(extra.as_object().unwrap().clone());
        b
    };
    let plain = ctl(&f, "create_approval", mk(json!({}))).await;
    let set = ctl(
        &f,
        "create_approval",
        mk(json!({"started_via": "capability:echo", "parent_task": {"id": "t-1", "external_id": "job-9"}})),
    )
    .await;
    let old = ctl(&f, "create_approval", mk(json!({"omit_attribution": true}))).await;
    let (pid, sid, oid) = (
        plain["id"].as_str().unwrap(),
        set["id"].as_str().unwrap(),
        old["id"].as_str().unwrap(),
    );

    let (_, d) = get(&f, &tok, &format!("/v1/approvals/{sid}")).await;
    assert_eq!(d["started_via"], "capability:echo");
    assert_eq!(
        d["parent_task"],
        json!({"id": "t-1", "external_id": "job-9"})
    );
    let (_, d) = get(&f, &tok, &format!("/v1/approvals/{pid}")).await;
    assert_eq!(d.get("started_via"), Some(&Value::Null));
    assert_eq!(d.get("parent_task"), Some(&Value::Null));
    let (_, d) = get(&f, &tok, &format!("/v1/approvals/{oid}")).await;
    assert!(d.get("started_via").is_none() && d.get("parent_task").is_none());

    let (_, list) = get(&f, &tok, "/v1/approvals?status=pending").await;
    for it in list["items"].as_array().unwrap() {
        let id = it["id"].as_str().unwrap();
        if id == sid {
            assert_eq!(it["started_via"], "capability:echo");
            assert_eq!(it["parent_task"]["external_id"], "job-9");
        } else if id == pid {
            assert!(it["started_via"].is_null() && it["parent_task"].is_null());
        } else {
            assert!(it.get("started_via").is_none() && it.get("parent_task").is_none());
        }
    }
}

/// The shapes of the task admin routes, written from core's examples (docs/ADMIN-API.md "GET /admin/tasks").
#[tokio::test]
async fn task_routes_pin_core_s_shapes() {
    let f = Fake::start().await;
    ctl(
        &f,
        "add_user",
        json!({"username": "op", "password": "pw", "permissions": [
            {"resource": "admin:tasks", "verb": "read"}, {"resource": "admin:agent_runs", "verb": "read"}]}),
    )
    .await;
    ctl(
        &f,
        "add_user",
        json!({"username": "plain", "password": "pw", "permissions": [{"resource": "admin:tasks", "verb": "read"}]}),
    )
    .await;
    let tok = login(&f, "op", "pw").await;
    let plain = login(&f, "plain", "pw").await;
    let id = ctl(&f, "tasks_seed", json!({"tasks": [{"user": "op"}]})).await["ids"][0]
        .as_str()
        .unwrap()
        .to_string();
    ctl(
        &f,
        "tasks_children",
        json!({"id": id, "children": [{"progress": "indexing 3 of 12"}]}),
    )
    .await;
    let keys = |v: &Value| {
        let mut k: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        k.sort_unstable();
        k.join(",")
    };

    let (st, page) = get(&f, &tok, "/admin/tasks").await;
    assert_eq!(st, 200);
    assert_eq!(keys(&page), "items,next_cursor");
    let item_keys = "budget,cancel_reason,cancelled_by,capability,channel_instance,conversation_ref,created_at,deadline_at,delivered_at,delivery,delivery_attempts,delivery_reason,description,ended_at,external_id,group,id,nested_calls,origin_turn_id,parent_task,progress,progress_at,result_filtered,result_is_error,result_preview,result_pruned_at,source,spent,status,user";
    assert_eq!(keys(&page["items"][0]), item_keys);
    let user = &page["items"][0]["user"];
    assert_eq!(keys(user), "id,integration,username");
    let at = page["items"][0]["created_at"].as_str().unwrap();
    assert!(
        at.ends_with('Z') && at.len() == 24,
        "RFC 3339 with milliseconds: {at}"
    );

    let (_, one) = get(&f, &tok, &format!("/admin/tasks/{id}")).await;
    assert_eq!(
        keys(&one),
        item_keys.replace("progress_at,", "progress_at,result_content,"),
        "the detail adds result_content"
    );

    let (_, tree) = get(&f, &tok, &format!("/admin/tasks/{id}/tree")).await;
    assert_eq!(keys(&tree), "children,task,truncated");
    assert_eq!(keys(&tree["task"]), item_keys);
    assert_eq!(
        keys(&tree["children"][0]),
        "cancel_reason,created_at,ended_at,kind,profile,progress,progress_at,run_id,run_status,status,task_id"
    );

    let (st, b) = get(&f, &plain, &format!("/admin/tasks/{id}/tree")).await;
    assert_eq!(st, 403);
    assert_eq!(keys(&b), "code,message,required_permission,required_verb");
    let (st, b) = get(&f, &tok, "/admin/tasks?limit=0").await;
    assert_eq!(st, 400);
    assert_eq!(keys(&b), "code,field,message");
    let (st, b) = get(&f, &tok, "/admin/tasks/nope").await;
    assert_eq!((st, keys(&b)), (400, "code,field,message".to_string()));
    let (st, b) = get(&f, &tok, &format!("/admin/tasks/{}", uuid::Uuid::new_v4())).await;
    assert_eq!((st, keys(&b)), (404, "code,message".to_string()));
}

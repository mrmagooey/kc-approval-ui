//! Contract tests of the fake itself: each behaviour the later tasks rely on.

use std::time::Duration;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use futures::StreamExt;
use kca_fake::{canonical_digest, Fake, FakeHandle};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
}

async fn ctl(f: &FakeHandle, path: &str, body: Value) -> Value {
    let r = client()
        .post(format!("{}/control/{path}", f.control))
        .json(&body)
        .send()
        .await
        .unwrap();
    assert!(r.status().is_success(), "control {path}: {}", r.status());
    r.json().await.unwrap()
}

async fn ctl_get(f: &FakeHandle, path: &str) -> usize {
    let r = client()
        .get(format!("{}/control/{path}", f.control))
        .send()
        .await
        .unwrap();
    r.json::<Value>().await.unwrap()["count"].as_u64().unwrap() as usize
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
        .post(format!("{}/authenticate", f.admin_url))
        .json(&json!({"type": "local", "username": user, "password": pw}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    r.json::<Value>().await.unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string()
}

async fn get(f: &FakeHandle, tok: &str, path: &str) -> (u16, Value) {
    let r = client()
        .get(format!("{}{path}", f.admin_url))
        .bearer_auth(tok)
        .send()
        .await
        .unwrap();
    (r.status().as_u16(), r.json().await.unwrap_or(Value::Null))
}

async fn decide(f: &FakeHandle, tok: &str, id: &str, body: Value) -> (u16, Value) {
    let r = client()
        .post(format!("{}/v1/approvals/{id}/decision", f.admin_url))
        .bearer_auth(tok)
        .json(&body)
        .send()
        .await
        .unwrap();
    (r.status().as_u16(), r.json().await.unwrap_or(Value::Null))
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

#[tokio::test]
async fn authenticate_local_returns_token_and_failures_are_bare_401() {
    let (f, tok) = setup().await;
    assert!(tok.len() >= 32);
    for body in [
        json!({"type": "local", "username": "alice", "password": "nope"}),
        json!({"type": "local", "username": "ghost", "password": "pw"}),
    ] {
        let r = client()
            .post(format!("{}/authenticate", f.admin_url))
            .json(&body)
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
async fn whoami_and_missing_credential() {
    let (f, tok) = setup().await;
    let (st, body) = get(&f, &tok, "/admin/whoami").await;
    assert_eq!(st, 200);
    assert_eq!(body["username"], "alice");
    assert!(body["user_id"].as_str().unwrap().len() == 36);
    for path in ["/admin/whoami", "/v1/approvals", "/v1/approvals/events"] {
        let r = client()
            .get(format!("{}{path}", f.admin_url))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 401, "{path}");
        assert_eq!(r.json::<Value>().await.unwrap()["code"], "unauthorized");
    }
    assert_eq!(get(&f, "bogus", "/admin/whoami").await.0, 401);
}

#[tokio::test]
async fn logout_revokes_token_and_is_counted() {
    let (f, tok) = setup().await;
    assert_eq!(ctl_get(&f, "logout_count").await, 0);
    let r = client()
        .post(format!("{}/admin/logout", f.admin_url))
        .bearer_auth(&tok)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
    assert_eq!(get(&f, &tok, "/admin/whoami").await.0, 401);
    let r = client()
        .post(format!("{}/admin/logout", f.admin_url))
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
    ctl(&f, "set_token_ttl", json!({"ttl_ms": 200})).await;
    let short = login(&f, "alice", "pw").await;
    assert_eq!(get(&f, &short, "/admin/whoami").await.0, 200);
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(
        get(&f, &short, "/admin/whoami").await.0,
        401,
        "token past its TTL"
    );
    ctl(&f, "set_token_ttl", json!({"ttl_ms": 60000})).await;
    let t = login(&f, "alice", "pw").await;
    ctl(&f, "expire_token", json!({"token": t})).await;
    assert_eq!(get(&f, &t, "/admin/whoami").await.0, 401);
}

/// Runs the authorize + token legs; returns `(id_token, nonce)`.
async fn oidc_login(
    f: &FakeHandle,
    hint: Option<&str>,
    verifier_for_token: &str,
) -> (reqwest::Response, String) {
    let verifier = "v".repeat(50);
    let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
    let mut q = vec![
        ("response_type", "code".to_string()),
        ("client_id", f.idp_client_id.clone()),
        ("redirect_uri", "http://app.test/auth/callback".into()),
        ("state", "st-1".into()),
        ("nonce", "nonce-1".into()),
        ("code_challenge", challenge),
        ("code_challenge_method", "S256".into()),
    ];
    if let Some(h) = hint {
        q.push(("login_hint", h.into()));
    }
    let r = client()
        .get(format!("{}/authorize", f.idp_url))
        .query(&q)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 302);
    let loc = url::Url::parse(r.headers()["location"].to_str().unwrap()).unwrap();
    let p: std::collections::HashMap<_, _> = loc.query_pairs().into_owned().collect();
    assert_eq!(p["state"], "st-1");
    let code = p.get("code").cloned().unwrap_or_default();
    let tr = client()
        .post(format!("{}/token", f.idp_url))
        .form(&[
            ("grant_type", "authorization_code"),
            ("code", code.as_str()),
            ("redirect_uri", "http://app.test/auth/callback"),
            ("client_id", f.idp_client_id.as_str()),
            ("code_verifier", verifier_for_token),
        ])
        .send()
        .await
        .unwrap();
    (tr, verifier)
}

fn claims(jwt: &str) -> Value {
    let payload = jwt.split('.').nth(1).unwrap();
    serde_json::from_slice(&URL_SAFE_NO_PAD.decode(payload).unwrap()).unwrap()
}

async fn authenticate_oidc(f: &FakeHandle, id_token: &str) -> reqwest::Response {
    client()
        .post(format!("{}/authenticate", f.admin_url))
        .json(&json!({"type": "oidc", "id_token": id_token}))
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn oidc_flow_maps_sub_to_user_and_rejects_other_tokens() {
    let (f, _) = setup().await;
    let (tr, _) = oidc_login(&f, Some("sub-alice"), &"v".repeat(50)).await;
    assert_eq!(tr.status(), 200);
    let id_token = tr.json::<Value>().await.unwrap()["id_token"]
        .as_str()
        .unwrap()
        .to_string();
    let c = claims(&id_token);
    assert_eq!(c["iss"], f.idp_url.as_str());
    assert_eq!(c["aud"], f.idp_client_id.as_str());
    assert_eq!(c["sub"], "sub-alice");
    assert_eq!(c["nonce"], "nonce-1");
    assert!(c["exp"].as_i64().unwrap() > chrono_now());

    let r = authenticate_oidc(&f, &id_token).await;
    assert_eq!(r.status(), 200);
    let tok = r.json::<Value>().await.unwrap()["token"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(get(&f, &tok, "/admin/whoami").await.1["username"], "alice");

    // An unknown sub, a tampered signature and garbage are each a bare 401.
    let (tr, _) = oidc_login(&f, Some("stranger"), &"v".repeat(50)).await;
    let stranger = tr.json::<Value>().await.unwrap()["id_token"]
        .as_str()
        .unwrap()
        .to_string();
    let tampered = format!("{}x", id_token);
    for bad in [stranger, tampered, "garbage".to_string()] {
        let r = authenticate_oidc(&f, &bad).await;
        assert_eq!(r.status(), 401);
        assert_eq!(r.bytes().await.unwrap().len(), 0);
    }
}

fn chrono_now() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs() as i64
}

#[tokio::test]
async fn idp_default_user_pkce_and_control_knobs() {
    let (f, _) = setup().await;
    // No login_hint: the default sub signs in.
    ctl(&f, "idp", json!({"default_sub": "sub-alice"})).await;
    let (tr, _) = oidc_login(&f, None, &"v".repeat(50)).await;
    assert_eq!(
        claims(
            tr.json::<Value>().await.unwrap()["id_token"]
                .as_str()
                .unwrap()
        )["sub"],
        "sub-alice"
    );
    // A wrong PKCE verifier is refused.
    let (tr, _) = oidc_login(&f, None, "wrong-verifier").await;
    assert_eq!(tr.status(), 400);
    // wrong_nonce affects exactly the next token.
    ctl(&f, "idp", json!({"wrong_nonce": true})).await;
    let (tr, _) = oidc_login(&f, None, &"v".repeat(50)).await;
    assert_ne!(
        claims(
            tr.json::<Value>().await.unwrap()["id_token"]
                .as_str()
                .unwrap()
        )["nonce"],
        "nonce-1"
    );
    let (tr, _) = oidc_login(&f, None, &"v".repeat(50)).await;
    assert_eq!(
        claims(
            tr.json::<Value>().await.unwrap()["id_token"]
                .as_str()
                .unwrap()
        )["nonce"],
        "nonce-1"
    );
    // next_error: token endpoint fails once.
    ctl(&f, "idp", json!({"next_error": "token"})).await;
    let (tr, _) = oidc_login(&f, None, &"v".repeat(50)).await;
    assert_eq!(tr.status(), 400);
    let (tr, _) = oidc_login(&f, None, &"v".repeat(50)).await;
    assert_eq!(tr.status(), 200);
    // next_error: authorize redirects back with an error and the state.
    ctl(&f, "idp", json!({"next_error": "authorize"})).await;
    let r = client()
        .get(format!("{}/authorize", f.idp_url))
        .query(&[("redirect_uri", "http://app.test/cb"), ("state", "s9")])
        .send()
        .await
        .unwrap();
    let loc = r.headers()["location"].to_str().unwrap().to_string();
    assert!(
        loc.contains("error=access_denied") && loc.contains("state=s9"),
        "{loc}"
    );
}

#[tokio::test]
async fn canonical_digest_sorts_keys_recursively_and_is_compact() {
    let v = json!({"b": 1, "a": {"d": 2, "c": [3, {"z": 1, "y": null}]}});
    let want: String = Sha256::digest(br#"{"a":{"c":[3,{"y":null,"z":1}],"d":2},"b":1}"#)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(canonical_digest(&v), want);
}

#[tokio::test]
async fn list_is_owner_filtered_paged_and_never_has_arguments() {
    let (f, tok) = setup().await;
    ctl(&f, "add_user", json!({"username": "bob", "password": "pw"})).await;
    let mut ids = vec![];
    for i in 0..5 {
        ids.push(create(&f, "alice", json!({"n": i}), 60).await.0);
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
    create(&f, "bob", json!({"n": 99}), 60).await;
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

    let (_, pending) = get(&f, &tok, "/v1/approvals?state=pending").await;
    assert_eq!(pending["items"].as_array().unwrap().len(), 4);
    let (_, denied) = get(&f, &tok, "/v1/approvals?state=denied").await;
    assert_eq!(denied["items"][0]["id"], ids[0].as_str());
    assert_eq!(denied["items"][0]["resolution"], "channel");

    for (q, code) in [
        ("state=bogus", "invalid_state"),
        ("limit=0", "invalid_limit"),
        ("cursor=%21", "invalid_cursor"),
    ] {
        let (st, b) = get(&f, &tok, &format!("/v1/approvals?{q}")).await;
        assert_eq!((st, b["code"].as_str()), (400, Some(code)));
    }
}

#[tokio::test]
async fn get_has_arguments_only_while_pending_and_foreign_equals_missing() {
    let (f, tok) = setup().await;
    ctl(&f, "add_user", json!({"username": "bob", "password": "pw"})).await;
    let (id, digest) = create(&f, "alice", json!({"path": "/x"}), 60).await;
    let (bob_id, _) = create(&f, "bob", json!({}), 60).await;

    let (st, v) = get(&f, &tok, &format!("/v1/approvals/{id}")).await;
    assert_eq!(st, 200);
    assert_eq!(v["arguments"], json!({"path": "/x"}));
    assert_eq!(v["arguments_sha256"], digest.as_str());
    assert_eq!(v["state"], "pending");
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
    assert_eq!(v["state"], "approved");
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
    let (id, digest) = create(&f, "alice", json!({"a": 1}), 60).await;
    let (bob_id, bob_digest) = create(&f, "bob", json!({}), 60).await;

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
    assert_eq!((st, b["code"].as_str()), (400, Some("invalid_body")));

    let (st, b) = decide(
        &f,
        &tok,
        &id,
        json!({"decision": "approve", "arguments_sha256": "0".repeat(64)}),
    )
    .await;
    assert_eq!((st, b["code"].as_str()), (409, Some("arguments_mismatch")));
    assert_eq!(
        get(&f, &tok, &format!("/v1/approvals/{id}")).await.1["state"],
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
        (b["state"].as_str(), b["resolution"].as_str()),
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
        (st, b["code"].as_str(), b["state"].as_str()),
        (409, Some("not_pending"), Some("approved"))
    );
}

#[tokio::test]
async fn decision_delay_answers_202_then_resolves() {
    let (f, tok) = setup().await;
    let (id, digest) = create(&f, "alice", json!({}), 60).await;
    ctl(&f, "set_decision_delay", json!({"ms": 300})).await;
    let (st, b) = decide(
        &f,
        &tok,
        &id,
        json!({"decision": "deny", "arguments_sha256": digest}),
    )
    .await;
    assert_eq!((st, b["state"].as_str()), (202, Some("pending")));
    // A second decision while one is in progress is 409 not_pending with state pending.
    let (st, b) = decide(
        &f,
        &tok,
        &id,
        json!({"decision": "approve", "arguments_sha256": digest}),
    )
    .await;
    assert_eq!((st, b["state"].as_str()), (409, Some("pending")));
    tokio::time::sleep(Duration::from_millis(500)).await;
    let (_, v) = get(&f, &tok, &format!("/v1/approvals/{id}")).await;
    assert_eq!(
        (v["state"].as_str(), v["resolution"].as_str()),
        (Some("denied"), Some("api"))
    );
}

#[tokio::test]
async fn approvals_expire_at_their_ttl() {
    let (f, tok) = setup().await;
    let (id, digest) = create(&f, "alice", json!({}), 1).await;
    tokio::time::sleep(Duration::from_millis(1300)).await;
    let (_, v) = get(&f, &tok, &format!("/v1/approvals/{id}")).await;
    assert_eq!(
        (v["state"].as_str(), v["resolution"].as_str()),
        (Some("expired"), Some("timeout"))
    );
    let (st, b) = decide(
        &f,
        &tok,
        &id,
        json!({"decision": "approve", "arguments_sha256": digest}),
    )
    .await;
    assert_eq!((st, b["state"].as_str()), (409, Some("expired")));
}

#[tokio::test]
async fn fail_next_answers_the_status_once() {
    let (f, tok) = setup().await;
    ctl(
        &f,
        "fail_next",
        json!({"path": "/v1/approvals", "status": 503}),
    )
    .await;
    assert_eq!(get(&f, &tok, "/v1/approvals").await.0, 503);
    assert_eq!(get(&f, &tok, "/v1/approvals").await.0, 200);
}

/// Reads SSE frames off a response.
struct Sse {
    stream: std::pin::Pin<Box<dyn futures::Stream<Item = reqwest::Result<bytes::Bytes>> + Send>>,
    buf: String,
}

impl Sse {
    #[allow(clippy::result_large_err)]
    async fn open(f: &FakeHandle, tok: &str) -> Result<Sse, reqwest::Response> {
        let r = client()
            .get(format!("{}/v1/approvals/events", f.admin_url))
            .bearer_auth(tok)
            .send()
            .await
            .unwrap();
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
        loop {
            if let Some(i) = self.buf.find("\n\n") {
                let frame: String = self.buf.drain(..i + 2).collect();
                let (mut ev, mut data) = (String::new(), String::new());
                for line in frame.lines() {
                    if let Some(c) = line.strip_prefix(':') {
                        data = c.trim().into();
                    } else if let Some(e) = line.strip_prefix("event:") {
                        ev = e.trim().into();
                    } else if let Some(d) = line.strip_prefix("data:") {
                        data = d.trim().into();
                    }
                }
                return Some((ev, data));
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
    for _ in 0..50 {
        if ctl_get(f, "stream_count").await == want {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!(
        "stream_count never reached {want}, is {}",
        ctl_get(f, "stream_count").await
    );
}

#[tokio::test]
async fn sse_snapshot_then_created_and_resolved_for_the_owner_only() {
    let (f, tok) = setup().await;
    ctl(&f, "add_user", json!({"username": "bob", "password": "pw"})).await;
    let (first, _) = create(&f, "alice", json!({"secret": 1}), 60).await;
    create(&f, "bob", json!({}), 60).await;
    let mut sse = Sse::open(&f, &tok).await.unwrap_or_else(|_| panic!("open"));
    let (ev, data) = sse.next().await.unwrap();
    assert_eq!(ev, "snapshot");
    let snap: Value = serde_json::from_str(&data).unwrap();
    assert_eq!(snap["items"].as_array().unwrap().len(), 1);
    assert_eq!(snap["items"][0]["id"], first.as_str());
    assert!(snap["items"][0].get("arguments").is_none());

    create(&f, "bob", json!({}), 60).await; // never delivered to alice
    let (second, _) = create(&f, "alice", json!({"secret": 2}), 60).await;
    let (ev, data) = sse.next().await.unwrap();
    let v: Value = serde_json::from_str(&data).unwrap();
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
    let v: Value = serde_json::from_str(&data).unwrap();
    assert_eq!(
        (ev.as_str(), v["state"].as_str(), v["resolution"].as_str()),
        ("approval.resolved", Some("denied"), Some("channel"))
    );
}

#[tokio::test]
async fn sse_keepalive_comment_and_reset_then_close() {
    let (f, tok) = setup().await;
    ctl(&f, "set_keepalive", json!({"ms": 100})).await;
    let mut sse = Sse::open(&f, &tok).await.unwrap_or_else(|_| panic!("open"));
    assert_eq!(sse.next().await.unwrap().0, "snapshot");
    assert_eq!(
        sse.next().await.unwrap(),
        (String::new(), "keepalive".to_string())
    );
    ctl(&f, "emit_reset", json!({})).await;
    let (ev, data) = loop {
        let f = sse.next().await.unwrap();
        if !f.0.is_empty() {
            break f;
        }
    };
    assert_eq!((ev.as_str(), data.as_str()), ("reset", "{}"));
    assert!(sse.next().await.is_none(), "the stream closes after reset");
}

#[tokio::test]
async fn sse_credential_is_rechecked_at_keepalive() {
    let (f, tok) = setup().await;
    ctl(&f, "set_keepalive", json!({"ms": 150})).await;
    let mut sse = Sse::open(&f, &tok).await.unwrap_or_else(|_| panic!("open"));
    assert_eq!(sse.next().await.unwrap().0, "snapshot");
    ctl(&f, "expire_token", json!({"token": tok})).await;
    loop {
        match sse.next().await {
            None => break,
            Some(frame) => assert!(
                frame.0.is_empty(),
                "only keepalives before the close: {frame:?}"
            ),
        }
    }
    wait_stream_count(&f, 0).await;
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
    assert_eq!(r.json::<Value>().await.unwrap()["code"], "too_many_streams");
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

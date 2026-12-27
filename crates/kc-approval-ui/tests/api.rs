//! The approvals proxy against `kca-fake`, over real HTTP.

mod common;

use std::time::{SystemTime, UNIX_EPOCH};

use common::*;
use reqwest::StatusCode;
use serde_json::{json, Value};

async fn body(r: reqwest::Response) -> Value {
    r.json().await.unwrap()
}

#[tokio::test]
async fn me_reports_username_and_expiry() {
    let e = env(Opts::default()).await;
    e.add_user("alice", "pw").await;
    let (c, _) = e.login("alice", "pw").await;
    let r = e.get("/api/me", &c).send().await.unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["cache-control"], "no-store");
    let j = body(r).await;
    assert_eq!(j["username"], "alice");
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let exp = j["session_expires_at"].as_u64().unwrap();
    assert!((now + 3590..=now + 3601).contains(&exp), "{exp} vs {now}");
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

#[tokio::test]
async fn me_serves_the_session_object_as_computed_booleans() {
    let e = env(Opts::default()).await;
    e.add_user("alice", "pw").await;
    let (c, _) = e.login("alice", "pw").await;
    let j = body(e.get("/api/me", &c).send().await.unwrap()).await;
    // A plain user: no grants at all.
    assert_eq!(j["is_operator"], false);
    assert_eq!(j["can_read_tools"], false);
    assert_eq!(j["can_edit_tools"], false);
    assert_eq!(j["version"], "0.1.0");
    assert_eq!(j["features"]["activity"], true);
    assert_eq!(j["features"]["delegated_access"], true);
    // The raw permission list is not sent.
    assert!(j.get("permissions").is_none());

    // Grants are read at login: each case logs in again.
    for (grants, operator, read, edit) in [
        (
            json!([{"resource": "admin:tools", "verb": "read"}]),
            true,
            true,
            false,
        ),
        (
            json!([{"resource": "admin:tools", "verb": "admin"}]),
            true,
            true,
            true,
        ),
        (
            json!([{"resource": "admin:*", "verb": "admin"}]),
            true,
            true,
            true,
        ),
        (
            json!([{"resource": "admin:*", "verb": "read"}]),
            true,
            true,
            false,
        ),
        (
            json!([{"resource": "admin:users", "verb": "admin"}]),
            true,
            false,
            false,
        ),
        (
            json!([{"resource": "tool:*", "verb": "admin"}]),
            false,
            false,
            false,
        ),
        (
            json!([{"resource": "admin:tools", "verb": "invoke"}]),
            true,
            false,
            false,
        ),
    ] {
        e.ctl(
            "set_permissions",
            json!({"username": "alice", "permissions": grants}),
        )
        .await;
        let (c, _) = e.login("alice", "pw").await;
        let j = body(e.get("/api/me", &c).send().await.unwrap()).await;
        assert_eq!(
            (
                &j["is_operator"],
                &j["can_read_tools"],
                &j["can_edit_tools"]
            ),
            (&json!(operator), &json!(read), &json!(edit)),
            "{grants}"
        );
    }
}

#[tokio::test]
async fn me_reports_can_read_tasks_and_can_read_agent_runs() {
    let e = env(Opts::default()).await;
    e.add_user("alice", "pw").await;
    // (grants, can_read_tasks, can_read_agent_runs)
    for (grants, tasks, runs) in [
        (json!([{"resource": "admin:*", "verb": "read"}]), true, true),
        (
            json!([{"resource": "admin:*", "verb": "admin"}]),
            true,
            true,
        ),
        (
            json!([{"resource": "admin:tasks", "verb": "read"}]),
            true,
            false,
        ),
        (
            json!([{"resource": "admin:tasks", "verb": "admin"}]),
            true,
            false,
        ),
        (
            json!([{"resource": "admin:agent_runs", "verb": "read"}]),
            false,
            true,
        ),
        (
            json!([{"resource": "admin:tasks", "verb": "read"}, {"resource": "admin:agent_runs", "verb": "read"}]),
            true,
            true,
        ),
        (
            json!([{"resource": "admin:tools", "verb": "admin"}]),
            false,
            false,
        ),
        (
            json!([{"resource": "admin:tasks", "verb": "invoke"}]),
            false,
            false,
        ),
        (json!([]), false, false),
    ] {
        e.ctl(
            "set_permissions",
            json!({"username": "alice", "permissions": grants}),
        )
        .await;
        let (c, _) = e.login("alice", "pw").await;
        let j = body(e.get("/api/me", &c).send().await.unwrap()).await;
        assert_eq!(
            (&j["can_read_tasks"], &j["can_read_agent_runs"]),
            (&json!(tasks), &json!(runs)),
            "{grants}"
        );
    }
    // A session object without a permissions list: neither is stated.
    e.ctl("session_shape", json!({"omit": ["permissions"]}))
        .await;
    let (c, _) = e.login("alice", "pw").await;
    let j = body(e.get("/api/me", &c).send().await.unwrap()).await;
    assert!(j["can_read_tasks"].is_null() && j["can_read_agent_runs"].is_null());
}

#[tokio::test]
async fn me_serves_features_and_says_null_for_what_the_object_left_out() {
    let e = env(Opts::default()).await;
    e.add_user("alice", "pw").await;
    e.ctl("activity_set_disabled", json!({"disabled": true}))
        .await;
    e.ctl("delegated_set_disabled", json!({"disabled": true}))
        .await;
    let (c, _) = e.login("alice", "pw").await;
    let j = body(e.get("/api/me", &c).send().await.unwrap()).await;
    assert_eq!(j["features"]["activity"], false);
    assert_eq!(j["features"]["delegated_access"], false);

    // An object without permissions, features and version: unknown, never a guess.
    e.ctl(
        "session_shape",
        json!({"omit": ["permissions", "features", "version", "is_operator"]}),
    )
    .await;
    let (c, _) = e.login("alice", "pw").await;
    let j = body(e.get("/api/me", &c).send().await.unwrap()).await;
    assert_eq!(j["username"], "alice");
    for k in [
        "is_operator",
        "can_read_tools",
        "can_edit_tools",
        "can_read_tasks",
        "can_read_agent_runs",
        "version",
    ] {
        assert!(j[k].is_null(), "{k}");
    }
    assert_eq!(j["features"], json!({}));
}

#[tokio::test]
async fn the_session_ends_when_the_coordinators_does() {
    let e = env(Opts::default()).await;
    e.add_user("alice", "pw").await;
    e.ctl("set_token_ttl", json!({"ttl_ms": 120_000})).await;
    let (c, _) = e.login("alice", "pw").await;
    let j = body(e.get("/api/me", &c).send().await.unwrap()).await;
    let exp = j["session_expires_at"].as_u64().unwrap();
    let now = now_secs();
    assert!((now + 115..=now + 121).contains(&exp), "{exp} vs {now}");

    // No `expires_at` in the object: the configured lifetime (one hour) applies.
    e.ctl("session_shape", json!({"omit": ["expires_at"]}))
        .await;
    let (c, _) = e.login("alice", "pw").await;
    let j = body(e.get("/api/me", &c).send().await.unwrap()).await;
    let exp = j["session_expires_at"].as_u64().unwrap();
    let now = now_secs();
    assert!((now + 3590..=now + 3601).contains(&exp), "{exp} vs {now}");
}

#[tokio::test]
async fn a_login_without_a_session_object_asks_for_it() {
    let e = env(Opts::default()).await;
    e.add_user("alice", "pw").await;
    e.ctl(
        "set_permissions",
        json!({"username": "alice", "permissions": [{"resource": "admin:tools", "verb": "read"}]}),
    )
    .await;
    e.ctl("session_shape", json!({"login_without_session": true}))
        .await;
    let (c, _) = e.login("alice", "pw").await;
    let j = body(e.get("/api/me", &c).send().await.unwrap()).await;
    assert_eq!(j["username"], "alice");
    assert_eq!(j["can_read_tools"], true);
}

#[tokio::test]
async fn every_route_needs_a_session() {
    let e = env(Opts::default()).await;
    let id = "00000000-0000-0000-0000-000000000000";
    for path in [
        "/api/me",
        "/api/approvals",
        &format!("/api/approvals/{id}"),
        "/api/events",
    ] {
        let r = e.http.get(e.url(path)).send().await.unwrap();
        assert_eq!(r.status(), 401, "{path}");
        assert_eq!(body(r).await["code"], "session_expired");
    }
    let r = e
        .http
        .post(e.url(&format!("/api/approvals/{id}/decision")))
        .header("origin", &e.origin)
        .json(&json!({"decision": "approve", "arguments_sha256": "x"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
}

#[tokio::test]
async fn list_passes_through_with_filters_and_paging() {
    let e = env(Opts::default()).await;
    e.add_user("alice", "pw").await;
    e.add_user("bob", "pw").await;
    let (c, _) = e.login("alice", "pw").await;
    let mut mine = vec![];
    for i in 0..3 {
        mine.push(e.approval("alice", "send", json!({"n": i})).await.0);
    }
    e.approval("bob", "send", json!({})).await;
    let (done, _) = e.approval("alice", "send", json!({"done": true})).await;
    e.ctl(
        "resolve",
        json!({"id": done, "state": "denied", "resolution": "channel"}),
    )
    .await;

    let r = e
        .get("/api/approvals?status=pending&limit=2", &c)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    assert_eq!(r.headers()["content-type"], "application/json");
    let page = body(r).await;
    assert_eq!(page["items"].as_array().unwrap().len(), 2);
    let cursor = page["next_cursor"].as_str().unwrap().to_string();
    let r = e
        .get("/api/approvals", &c)
        .query(&[("status", "pending"), ("limit", "2"), ("cursor", &cursor)])
        .send()
        .await
        .unwrap();
    let page2 = body(r).await;
    assert_eq!(page2["items"].as_array().unwrap().len(), 1);
    let mut got: Vec<String> = ids(&page);
    got.extend(ids(&page2));
    got.sort();
    mine.sort();
    assert_eq!(got, mine, "only alice's pending approvals");

    // Unknown parameters are not forwarded; upstream's own validation errors pass through.
    let r = e
        .get("/api/approvals?status=pending&evil=1&status=x", &c)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let r = e
        .get("/api/approvals?status=bogus", &c)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    let j = body(r).await;
    assert_eq!(
        (j["code"].as_str(), j["field"].as_str()),
        (Some("invalid_status"), Some("status"))
    );
}

#[tokio::test]
async fn get_one_and_not_found() {
    let e = env(Opts::default()).await;
    e.add_user("alice", "pw").await;
    e.add_user("bob", "pw").await;
    let (c, _) = e.login("alice", "pw").await;
    let (id, digest) = e.approval("alice", "send", json!({"to": "x"})).await;
    let r = e
        .get(&format!("/api/approvals/{id}"), &c)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let j = body(r).await;
    assert_eq!(j["arguments"], json!({"to": "x"}));
    assert_eq!(j["arguments_sha256"], digest.as_str());

    let (other, _) = e.approval("bob", "send", json!({})).await;
    for path in [
        format!("/api/approvals/{other}"),
        "/api/approvals/00000000-0000-0000-0000-000000000000".to_string(),
        "/api/approvals/not-a-uuid".to_string(),
        "/api/approvals/..%2F..%2Fv1%2Fsession".to_string(),
    ] {
        let r = e.get(&path, &c).send().await.unwrap();
        assert_eq!(r.status(), 404, "{path}");
        assert_eq!(body(r).await["code"], "not_found");
    }
}

#[tokio::test]
async fn decision_outcomes_pass_through() {
    let e = env(Opts::default()).await;
    e.add_user("alice", "pw").await;
    let (c, _) = e.login("alice", "pw").await;
    let decide = |id: String, d: Value| {
        let (e, c) = (&e, c.clone());
        async move {
            e.post(&format!("/api/approvals/{id}/decision"), &c)
                .json(&d)
                .send()
                .await
                .unwrap()
        }
    };

    // 200
    let (id, sha) = e.approval("alice", "t", json!({"a": 1})).await;
    let r = decide(
        id.clone(),
        json!({"decision": "approve", "arguments_sha256": sha}),
    )
    .await;
    assert_eq!(r.status(), 200);
    assert_eq!(body(r).await["status"], "approved");
    // 409 not_pending, with the state
    let r = decide(id, json!({"decision": "approve", "arguments_sha256": sha})).await;
    assert_eq!(r.status(), 409);
    let j = body(r).await;
    assert_eq!(
        (j["code"].as_str(), j["status"].as_str()),
        (Some("not_pending"), Some("approved"))
    );
    // 409 arguments_mismatch
    let (id, _) = e.approval("alice", "t", json!({"a": 2})).await;
    let r = decide(
        id.clone(),
        json!({"decision": "deny", "arguments_sha256": "0".repeat(64)}),
    )
    .await;
    assert_eq!(r.status(), 409);
    let j = body(r).await;
    assert_eq!(
        (j["code"].as_str(), j["field"].as_str()),
        (Some("arguments_mismatch"), Some("arguments_sha256"))
    );
    // 400 from upstream
    let r = decide(
        id.clone(),
        json!({"decision": "maybe", "arguments_sha256": "x"}),
    )
    .await;
    assert_eq!(r.status(), 400);
    assert_eq!(body(r).await["code"], "invalid_decision");
    // 400 from here: missing or non-string fields
    for bad in [
        json!({"decision": "approve"}),
        json!({"decision": 1, "arguments_sha256": "x"}),
        json!([]),
    ] {
        let r = decide(id.clone(), bad).await;
        assert_eq!(r.status(), 400);
        assert_eq!(body(r).await["code"], "bad_request");
    }
    // 404
    let r = decide(
        "00000000-0000-0000-0000-000000000000".into(),
        json!({"decision": "deny", "arguments_sha256": "x"}),
    )
    .await;
    assert_eq!(r.status(), 404);
    // 202
    e.ctl("set_decision_delay", json!({"ms": 150})).await;
    let (id, sha) = e.approval("alice", "t", json!({"a": 3})).await;
    let r = decide(id, json!({"decision": "approve", "arguments_sha256": sha})).await;
    assert_eq!(r.status(), 202);
    assert_eq!(body(r).await["status"], "pending");
}

#[tokio::test]
async fn upstream_errors_are_whitelisted_and_clamped() {
    let e = env(Opts::default()).await;
    e.add_user("alice", "pw").await;
    let (c, _) = e.login("alice", "pw").await;
    e.ctl(
        "fail_next",
        json!({"path": "/v1/approvals", "status": 409, "body": {
            "code": "not_pending", "message": "m", "status": "denied",
            "token": "SECRET-TOKEN", "detail": {"x": 1}}}),
    )
    .await;
    let r = e.get("/api/approvals", &c).send().await.unwrap();
    assert_eq!(r.status(), 409);
    let j = body(r).await;
    assert_eq!(
        j,
        json!({"code": "not_pending", "message": "m", "status": "denied"})
    );

    e.ctl("fail_next", json!({"path": "/v1/approvals", "status": 429, "code": "slow_down", "message": "later", "retry_after": 3})).await;
    let r = e.get("/api/approvals", &c).send().await.unwrap();
    assert_eq!(r.status(), 429);
    assert_eq!(body(r).await["code"], "slow_down");

    // A bare 500 or an HTML body gives the generic error, never the upstream text.
    e.ctl(
        "fail_next",
        json!({"path": "/v1/approvals", "status": 500, "bare": true}),
    )
    .await;
    let r = e.get("/api/approvals", &c).send().await.unwrap();
    assert_eq!(r.status(), 500);
    assert_eq!(body(r).await["code"], "upstream_error");
    e.ctl(
        "fail_next",
        json!({"path": "/v1/approvals", "status": 503, "body": "<html>SECRET-TOKEN</html>"}),
    )
    .await;
    let r = e.get("/api/approvals", &c).send().await.unwrap();
    assert_eq!(r.status(), 503);
    assert!(!r.text().await.unwrap().contains("SECRET"));
}

#[tokio::test]
async fn unreachable_upstream_is_502() {
    // Nothing listens on port 1.
    let e = env(Opts {
        admin_url: Some("http://127.0.0.1:1".into()),
        ..Opts::default()
    })
    .await;
    let (id, _) = e.state.sessions.create(
        uuid::Uuid::new_v4(),
        "alice",
        kc_approval_ui::secret::SecretString::new("t"),
    );
    let cookie = format!("kca_session={}", id.as_str());
    for path in [
        "/api/approvals",
        "/api/approvals/00000000-0000-0000-0000-000000000000",
    ] {
        let r = e.get(path, &cookie).send().await.unwrap();
        assert_eq!(r.status(), 502, "{path}");
        assert_eq!(body(r).await["code"], "upstream_unavailable");
    }
    let r = e
        .post(
            "/api/approvals/00000000-0000-0000-0000-000000000000/decision",
            &cookie,
        )
        .json(&json!({"decision": "deny", "arguments_sha256": "x"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 502);
    // The session is untouched by an outage.
    assert!(e.state.sessions.get(&id).is_some());
}

#[tokio::test]
async fn upstream_401_ends_the_session() {
    let e = env(Opts::default()).await;
    e.add_user("alice", "pw").await;
    let (c, id) = e.login("alice", "pw").await;
    let token = e
        .state
        .sessions
        .get(&id)
        .unwrap()
        .token
        .expose()
        .to_string();
    e.ctl("expire_token", json!({"token": token})).await;
    let r = e.get("/api/approvals", &c).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(body(r).await["code"], "session_expired");
    assert!(e.state.sessions.get(&id).is_none(), "the session is gone");
    let r = e.get("/api/me", &c).send().await.unwrap();
    assert_eq!(r.status(), 401);
}

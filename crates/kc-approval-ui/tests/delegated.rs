//! The delegated-access proxy routes and the delegated approvals stream relay against `kca-fake`, over real HTTP. Every wait is
//! bounded.

mod common;

use std::time::Duration;

use common::*;
use reqwest::StatusCode;
use serde_json::{json, Value};

const ZERO: &str = "00000000-0000-0000-0000-000000000000";

/// Owner `alice`, delegate `bob` with `scopes` on her, and bob's session cookie.
async fn setup(e: &Env, scopes: Value) -> (String, String) {
    e.add_user("alice", "pw").await;
    e.add_user("bob", "pw").await;
    e.ctl(
        "delegated_grant",
        json!({"delegate": "bob", "target": "alice", "scopes": scopes, "reason": "covering"}),
    )
    .await;
    let (c, _) = e.login("bob", "pw").await;
    let (a, _) = e.login("alice", "pw").await;
    (c, a)
}

async fn json_get(e: &Env, cookie: &str, path: &str) -> (u16, Value) {
    let r = e.get(path, cookie).send().await.unwrap();
    (r.status().as_u16(), r.json().await.unwrap_or_default())
}

async fn decide(e: &Env, cookie: &str, id: &str, body: Value) -> (u16, Value) {
    let r = e
        .post(&format!("/api/delegated/approvals/{id}/decision"), cookie)
        .json(&body)
        .send()
        .await
        .unwrap();
    (r.status().as_u16(), r.json().await.unwrap_or_default())
}

fn stream_request(e: &Env, cookie: &str) -> reqwest::RequestBuilder {
    e.get("/api/delegated/approval-events", cookie)
        .timeout(Duration::from_secs(60))
        .header("accept", "text/event-stream")
}

async fn open_stream(e: &Env, cookie: &str) -> Sse {
    let r = tokio::time::timeout(WAIT, stream_request(e, cookie).send())
        .await
        .expect("stream response")
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    Sse::new(r)
}

#[tokio::test]
async fn every_route_needs_a_session() {
    let e = env(Opts::default()).await;
    for path in [
        "/api/delegated/users",
        "/api/delegated/approvals",
        &format!("/api/delegated/approvals/{ZERO}"),
        "/api/delegated/approval-events",
        "/api/access-grants",
    ] {
        let r = e.http.get(e.url(path)).send().await.unwrap();
        assert_eq!(r.status(), 401, "{path}");
        let j: Value = r.json().await.unwrap();
        assert_eq!(j["code"], "session_expired", "{path}");
    }
    let r = e
        .http
        .post(e.url(&format!("/api/delegated/approvals/{ZERO}/decision")))
        .header("origin", &e.origin)
        .json(&json!({"decision": "approve", "arguments_sha256": "x"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
}

#[tokio::test]
async fn users_and_grants_pass_through() {
    let e = env(Opts::default()).await;
    let (bob, alice) = setup(&e, json!(["approvals_decide", "usage_read"])).await;
    let (st, v) = json_get(&e, &bob, "/api/delegated/users").await;
    assert_eq!(st, 200);
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
    assert_eq!(v["items"][0]["user"]["username"], "alice");
    assert_eq!(
        v["items"][0]["scopes"],
        json!(["approvals_decide", "usage_read"])
    );
    // Bob acts for nobody he has no grant for, and nobody has a grant on him.
    let (_, mine) = json_get(&e, &bob, "/api/access-grants").await;
    assert_eq!(mine["items"], json!([]));
    let (_, none) = json_get(&e, &alice, "/api/delegated/users").await;
    assert_eq!(none["items"], json!([]));
    let (st, mine) = json_get(&e, &alice, "/api/access-grants").await;
    assert_eq!(st, 200);
    assert_eq!(mine["items"][0]["delegate"]["username"], "bob");
    assert_eq!(mine["items"][0]["reason"], "covering");
    assert_eq!(mine["items"][0]["active"], true);
    // The grant object: `created_at` (millisecond UTC), the delegate as a user reference, a null cursor on the last page.
    let g = &mine["items"][0];
    assert_eq!(g["delegate"]["integration"], false);
    assert!(g["delegate"]["id"].is_string() && g.get("granted_at").is_none());
    assert!(g["created_at"].as_str().unwrap().ends_with('Z'));
    assert_eq!(g["created_at"].as_str().unwrap().len(), 24);
    assert_eq!(mine["next_cursor"], Value::Null);
}

#[tokio::test]
async fn the_paged_lists_follow_limit_and_cursor_and_refuse_what_core_refuses() {
    let e = env(Opts::default()).await;
    let (bob, alice) = setup(&e, json!(["approvals_read"])).await;
    e.add_user("carol", "pw").await;
    e.ctl(
        "delegated_grant",
        json!({"delegate": "bob", "target": "carol", "scopes": ["approvals_read"]}),
    )
    .await;
    e.ctl(
        "delegated_grant",
        json!({"delegate": "carol", "target": "alice", "scopes": ["usage_read"]}),
    )
    .await;
    // Users: two pages of one, ordered by username.
    let (st, p1) = json_get(&e, &bob, "/api/delegated/users?limit=1&evil=1").await;
    assert_eq!(st, 200, "{p1}");
    assert_eq!(p1["items"][0]["user"]["username"], "alice");
    let cur = p1["next_cursor"].as_str().expect("next page").to_string();
    let enc = url::form_urlencoded::byte_serialize(cur.as_bytes()).collect::<String>();
    let (_, p2) = json_get(
        &e,
        &bob,
        &format!("/api/delegated/users?limit=1&cursor={enc}"),
    )
    .await;
    assert_eq!(p2["items"][0]["user"]["username"], "carol");
    assert_eq!(p2["next_cursor"], Value::Null);
    // Grants of alice: newest first, paged.
    let (_, g1) = json_get(&e, &alice, "/api/access-grants?limit=1").await;
    assert_eq!(g1["items"].as_array().unwrap().len(), 1);
    assert_eq!(g1["items"][0]["delegate"]["username"], "carol");
    let cur = g1["next_cursor"].as_str().expect("next page").to_string();
    let enc = url::form_urlencoded::byte_serialize(cur.as_bytes()).collect::<String>();
    let (_, g2) = json_get(&e, &alice, &format!("/api/access-grants?cursor={enc}")).await;
    assert_eq!(g2["items"][0]["delegate"]["username"], "bob");
    assert_eq!(g2["next_cursor"], Value::Null);
    // Core's refusals pass through.
    let (st, v) = json_get(&e, &bob, "/api/delegated/users?limit=0").await;
    assert_eq!((st, v["code"].as_str()), (400, Some("invalid_limit")));
    let (st, v) = json_get(&e, &alice, "/api/access-grants?cursor=zz").await;
    assert_eq!((st, v["code"].as_str()), (400, Some("invalid_cursor")));
}

#[tokio::test]
async fn strict_input_is_core_s_and_the_bff_never_sends_what_core_refuses() {
    let e = env(Opts::default()).await;
    let (bob, _) = setup(&e, json!(["approvals_decide"])).await;
    let (id, _) = e.approval("alice", "files__delete", json!({"p": 1})).await;
    // `state=` is the pre-rename name: it is not forwarded (so not refused) and filters nothing.
    let (st, v) = json_get(&e, &bob, "/api/delegated/approvals?state=approved").await;
    assert_eq!((st, v["items"].as_array().map(Vec::len)), (200, Some(1)));
    let (st, v) = json_get(&e, &bob, "/api/delegated/approvals?status=approved").await;
    assert_eq!((st, v["items"].as_array().map(Vec::len)), (200, Some(0)));
    let (st, v) = json_get(&e, &bob, "/api/delegated/approvals?status=bogus").await;
    assert_eq!((st, v["code"].as_str()), (400, Some("invalid_status")));
    // Parameters the get route does not take are not forwarded either.
    let (st, _) = json_get(&e, &bob, &format!("/api/delegated/approvals/{id}?evil=1")).await;
    assert_eq!(st, 200);
}

#[tokio::test]
async fn list_and_get_whitelist_the_query_and_hide_arguments_unless_decidable() {
    let e = env(Opts::default()).await;
    let (bob, alice) = setup(&e, json!(["approvals_decide"])).await;
    let (id, sha) = e.approval("alice", "files__delete", json!({"p": 1})).await;
    // Alice has no grant on bob: she sees none of it, and her own approvals are not on this route.
    let (_, none) = json_get(&e, &alice, "/api/delegated/approvals?status=pending").await;
    assert_eq!(none["items"], json!([]));

    let (st, v) = json_get(
        &e,
        &bob,
        "/api/delegated/approvals?evil=1&status=pending&user=alice&user=x&limit=5",
    )
    .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
    let item = &v["items"][0];
    assert_eq!(item["id"], id);
    assert_eq!(item["user"]["username"], "alice");
    assert_eq!(item["can_decide"], true);
    assert_eq!(item["arguments"], json!({"p": 1}));
    assert_eq!(item["arguments_sha256"], sha);

    let (st, one) = json_get(&e, &bob, &format!("/api/delegated/approvals/{id}")).await;
    assert_eq!((st, one["can_decide"].clone()), (200, json!(true)));

    // A read-only grant: no arguments, no digest, `can_decide` false.
    e.add_user("carol", "pw").await;
    e.ctl(
        "delegated_grant",
        json!({"delegate": "carol", "target": "alice", "scopes": ["approvals_read"]}),
    )
    .await;
    let (carol, _) = e.login("carol", "pw").await;
    let (_, v) = json_get(&e, &carol, "/api/delegated/approvals?status=pending").await;
    let item = &v["items"][0];
    assert_eq!(item["can_decide"], false);
    assert!(item.get("arguments").is_none() && item.get("arguments_sha256").is_none());

    // An unknown user filter is core's 404; a malformed id never reaches core.
    let (st, v) = json_get(&e, &bob, "/api/delegated/approvals?user=nobody").await;
    assert_eq!((st, v["code"].as_str()), (404, Some("not_found")));
    let (st, v) = json_get(&e, &bob, "/api/delegated/approvals/not-a-uuid").await;
    assert_eq!((st, v["code"].as_str()), (404, Some("not_found")));
    let (st, _) = json_get(&e, &bob, &format!("/api/delegated/approvals/{ZERO}")).await;
    assert_eq!(st, 404);
}

#[tokio::test]
async fn decision_outcomes_pass_through_and_are_recorded_as_the_delegates() {
    let e = env(Opts::default()).await;
    let (bob, alice) = setup(&e, json!(["approvals_decide"])).await;
    let (id, sha) = e.approval("alice", "files__delete", json!({"p": 1})).await;

    // 400 from core (the body is forwarded as it came): missing, unknown, wrongly typed.
    for (bad, code) in [
        (json!({"decision": "approve"}), "missing_field"),
        (
            json!({"decision": "approve", "arguments_sha256": sha, "x": 1}),
            "unknown_field",
        ),
        (
            json!({"decision": 1, "arguments_sha256": "x"}),
            "invalid_body",
        ),
        (json!([]), "invalid_body"),
    ] {
        let (st, v) = decide(&e, &bob, &id, bad).await;
        assert_eq!((st, v["code"].as_str()), (400, Some(code)), "{v}");
    }
    // 400 from here: what cannot be forwarded.
    let r = e
        .post(&format!("/api/delegated/approvals/{id}/decision"), &bob)
        .header("content-type", "application/json")
        .body("{nope")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 400);
    assert_eq!(r.json::<Value>().await.unwrap()["code"], "invalid_json");
    let r = e
        .post(&format!("/api/delegated/approvals/{id}/decision"), &bob)
        .header("content-type", "text/plain")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(
        r.json::<Value>().await.unwrap()["code"],
        "invalid_content_type"
    );

    // 400 from core.
    let (st, v) = decide(
        &e,
        &bob,
        &id,
        json!({"decision": "maybe", "arguments_sha256": sha}),
    )
    .await;
    assert_eq!((st, v["code"].as_str()), (400, Some("invalid_decision")));
    // 409 arguments_mismatch.
    let (st, v) = decide(
        &e,
        &bob,
        &id,
        json!({"decision": "approve", "arguments_sha256": "0".repeat(64)}),
    )
    .await;
    assert_eq!((st, v["code"].as_str()), (409, Some("arguments_mismatch")));
    // 404: not a grant of this delegate's, a malformed id, an unknown id.
    let (st, _) = decide(
        &e,
        &alice,
        &id,
        json!({"decision": "approve", "arguments_sha256": sha}),
    )
    .await;
    assert_eq!(st, 404);
    let (st, _) = decide(
        &e,
        &bob,
        "nope",
        json!({"decision": "approve", "arguments_sha256": sha}),
    )
    .await;
    assert_eq!(st, 404);
    let (st, _) = decide(
        &e,
        &bob,
        ZERO,
        json!({"decision": "approve", "arguments_sha256": sha}),
    )
    .await;
    assert_eq!(st, 404);
    // 403 tool_grant_required, for approve and deny alike.
    e.ctl(
        "delegated_set_tool_grant",
        json!({"delegate": "bob", "tool": "files__delete", "allowed": false}),
    )
    .await;
    let (st, v) = decide(
        &e,
        &bob,
        &id,
        json!({"decision": "deny", "arguments_sha256": sha}),
    )
    .await;
    assert_eq!((st, v["code"].as_str()), (403, Some("tool_grant_required")));
    e.ctl(
        "delegated_set_tool_grant",
        json!({"delegate": "bob", "tool": "files__delete", "allowed": true}),
    )
    .await;
    // 200, with the digest the delegate was shown; then 409 not_pending with the state.
    let (st, v) = decide(
        &e,
        &bob,
        &id,
        json!({"decision": "approve", "arguments_sha256": sha}),
    )
    .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(
        (v["status"].as_str(), v["resolution"].as_str()),
        (Some("approved"), Some("delegate"))
    );
    assert_eq!(v["decided_by"]["username"], "bob");
    let (st, v) = decide(
        &e,
        &bob,
        &id,
        json!({"decision": "approve", "arguments_sha256": sha}),
    )
    .await;
    assert_eq!(
        (st, v["code"].as_str(), v["status"].as_str()),
        (409, Some("not_pending"), Some("approved"))
    );

    let seen = e
        .http
        .get(format!("{}/control/delegated_decisions", e.fake.control))
        .send()
        .await
        .unwrap()
        .json::<Value>()
        .await
        .unwrap();
    assert_eq!(
        seen["items"],
        json!([{"approval_id": id, "decision": "approve", "arguments_sha256": sha, "delegate": "bob"}])
    );
    // The owner's own list shows who decided.
    let (_, own) = json_get(&e, &alice, "/api/approvals").await;
    assert_eq!(own["items"][0]["resolution"], "delegate");
    assert_eq!(own["items"][0]["decided_by"]["username"], "bob");
}

#[tokio::test]
async fn a_core_without_the_routes_answers_404_for_each_of_them() {
    let e = env(Opts::default()).await;
    let (bob, _) = setup(&e, json!(["approvals_decide"])).await;
    e.ctl("delegated_set_disabled", json!({"disabled": true}))
        .await;
    for path in [
        "/api/delegated/users",
        "/api/delegated/approvals",
        &format!("/api/delegated/approvals/{ZERO}"),
        "/api/access-grants",
    ] {
        let (st, v) = json_get(&e, &bob, path).await;
        assert_eq!(st, 404, "{path}");
        assert_eq!(v["code"], "upstream_error", "{path}");
    }
    let r = stream_request(&e, &bob).send().await.unwrap();
    assert_eq!(r.status(), 404);
    let (st, _) = decide(
        &e,
        &bob,
        ZERO,
        json!({"decision": "approve", "arguments_sha256": "x"}),
    )
    .await;
    assert_eq!(st, 404);
    // The ordinary approvals of the signed-in user still work.
    let (st, _) = json_get(&e, &bob, "/api/approvals").await;
    assert_eq!(st, 200);
}

#[tokio::test]
async fn stream_checks_accept_and_fetch_site() {
    let e = env(Opts::default()).await;
    let (bob, _) = setup(&e, json!(["approvals_read"])).await;
    let r = e
        .get("/api/delegated/approval-events", &bob)
        .header("accept", "application/json")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
    let r = stream_request(&e, &bob)
        .header("sec-fetch-site", "cross-site")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 403);
}

#[tokio::test]
async fn stream_relays_snapshot_created_and_resolved_for_visible_owners_only() {
    let e = env(Opts::default()).await;
    let (bob, _) = setup(&e, json!(["approvals_decide"])).await;
    e.add_user("dave", "pw").await; // no grant for bob
    let (before, _) = e.approval("alice", "files__delete", json!({"p": 0})).await;
    e.approval("dave", "files__delete", json!({"p": 9})).await;

    let mut tab = open_stream(&e, &bob).await;
    let snap = tab.expect("snapshot").await;
    assert_eq!(ids(&snap), vec![before.clone()]);
    assert_eq!(snap["items"][0]["can_decide"], true);

    // Dave's approvals are never delivered; alice's are, with the digest the delegate may decide on.
    e.approval("dave", "files__delete", json!({"p": 8})).await;
    let (id, sha) = e.approval("alice", "mail__send", json!({"p": 1})).await;
    let created = tab.expect("approval.created").await;
    assert_eq!(created["id"], id);
    assert_eq!(created["user"]["username"], "alice");
    assert_eq!(created["arguments_sha256"], sha);

    let (st, _) = decide(
        &e,
        &bob,
        &id,
        json!({"decision": "deny", "arguments_sha256": sha}),
    )
    .await;
    assert_eq!(st, 200);
    let resolved = tab.expect("approval.resolved").await;
    assert_eq!(
        (resolved["id"].clone(), resolved["status"].clone()),
        (json!(id), json!("denied"))
    );
    // The delegate who decided sees it; `can_decide` is over.
    assert_eq!(resolved["decided_by"]["username"], "bob");
    assert_eq!(resolved["can_decide"], false);

    // A grant revoked while the stream is open stops delivery at once.
    let users = json_get(&e, &bob, "/api/delegated/users").await.1;
    let gid = users["items"][0]["grant_id"].as_str().unwrap().to_string();
    e.ctl("delegated_revoke", json!({"grant_id": gid})).await;
    e.approval("alice", "files__delete", json!({"p": 2})).await;
    tab.quiet_for(Duration::from_millis(400)).await;
}

#[tokio::test]
async fn stream_ends_with_the_session_and_relays_reset_without_closing() {
    let e = env(Opts::default()).await;
    let (bob, alice) = setup(&e, json!(["approvals_read"])).await;
    let _ = alice;
    let mut tab = open_stream(&e, &bob).await;
    let snap = tab.expect_event("snapshot").await;
    assert!(snap.id.is_some(), "the snapshot has an id");
    e.ctl("emit_reset", json!({"reason": "lagged"})).await;
    assert_eq!(tab.expect("reset").await, json!({"reason": "lagged"}));
    assert!(!tab
        .raw
        .split("\n\n")
        .any(|f| f.contains("event: reset") && f.contains("id:")));
    // The snapshot follows on the same stream, which stays open and live.
    tab.expect("snapshot").await;
    let (id, _) = e.approval("alice", "files__delete", json!({"p": 5})).await;
    let created = tab.expect_event("approval.created").await;
    assert!(created.id.is_some());
    assert_eq!(
        serde_json::from_str::<Value>(&created.data).unwrap()["id"],
        id.as_str()
    );

    // Signing out ends an open stream with `session_expired`.
    let mut tab = open_stream(&e, &bob).await;
    tab.expect("snapshot").await;
    let r = e.post("/auth/logout", &bob).send().await.unwrap();
    assert!(r.status().is_success(), "{}", r.status());
    let seen = tab.ends().await;
    assert!(
        seen.iter().any(|ev| ev.event == "session_expired"),
        "{seen:?}"
    );
}

#[tokio::test]
async fn last_event_id_is_forwarded_so_a_dropped_stream_resumes() {
    let e = env(Opts::default()).await;
    let (bob, _) = setup(&e, json!(["approvals_read"])).await;
    let mut tab = open_stream(&e, &bob).await;
    let snap = tab.expect_event("snapshot").await;
    let (first, _) = e.approval("alice", "files__delete", json!({"p": 1})).await;
    let created = tab.expect_event("approval.created").await;
    assert_eq!(
        serde_json::from_str::<Value>(&created.data).unwrap()["id"],
        first.as_str()
    );
    e.ctl("approvals_drop_streams", json!({})).await;
    tab.ends().await;
    let (second, _) = e.approval("alice", "files__delete", json!({"p": 2})).await;

    // What the browser does itself: it reconnects with the last id it saw, and only what it missed replays (no snapshot).
    let r = stream_request(&e, &bob)
        .header("last-event-id", created.id.as_deref().unwrap())
        .send()
        .await
        .unwrap();
    let mut again = Sse::new(r);
    let missed = again.expect_event("approval.created").await;
    assert_eq!(
        serde_json::from_str::<Value>(&missed.data).unwrap()["id"],
        second.as_str()
    );
    assert_ne!(missed.id, created.id);
    assert!(!again.raw.contains("event: snapshot"), "{:?}", again.raw);

    // An id core cannot resume from is answered with `reset` and a snapshot.
    let epoch = snap.id.unwrap().rsplit_once('-').unwrap().0.to_string();
    let r = stream_request(&e, &bob)
        .header("last-event-id", format!("{epoch}-9999"))
        .send()
        .await
        .unwrap();
    let mut reset = Sse::new(r);
    assert_eq!(reset.expect("reset").await, json!({"reason": "unknown_id"}));
    reset.expect("snapshot").await;
}

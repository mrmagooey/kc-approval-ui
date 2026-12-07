//! The activity pass-through routes and the per-tab stream relay against `kca-fake`. Every wait is
//! bounded.

mod common;

use std::net::SocketAddr;
use std::time::Duration;

use common::*;
use kc_approval_ui::http::router_with_timeout;
use reqwest::StatusCode;
use serde_json::{json, Value};
use tokio::task::JoinSet;
use uuid::Uuid;

async fn user(e: &Env, name: &str) -> (String, kc_approval_ui::session::SessionId) {
    e.add_user(name, "pw").await;
    e.login(name, "pw").await
}

fn token_of(e: &Env, id: &kc_approval_ui::session::SessionId) -> String {
    e.state.sessions.get(id).unwrap().token.expose().to_string()
}

async fn turn(e: &Env, body: Value) -> String {
    e.ctl("activity_create_turn", body).await["turn_id"]
        .as_str()
        .unwrap()
        .to_string()
}

async fn publish(e: &Env, turn_id: &str, event: Value) -> String {
    e.ctl(
        "activity_publish",
        json!({"turn_id": turn_id, "event": event}),
    )
    .await["id"]
        .as_str()
        .unwrap()
        .to_string()
}

fn tool_started(n: u32) -> Value {
    json!({"kind": "tool.started", "call_id": format!("c{n}"), "call_index": n, "tool": "files__read"})
}

/// The upstream answer to `path`, fetched directly from the fake with the session's token.
async fn direct(e: &Env, token: &str, path: &str) -> (u16, Value) {
    let r = e
        .http
        .get(format!("{}{path}", e.fake.admin_url))
        .bearer_auth(token)
        .send()
        .await
        .unwrap();
    (r.status().as_u16(), r.json().await.unwrap())
}

async fn json_get(e: &Env, cookie: &str, path: &str) -> (u16, Value) {
    let r = e.get(path, cookie).send().await.unwrap();
    (r.status().as_u16(), r.json().await.unwrap_or_default())
}

fn activity_request(
    e: &Env,
    cookie: &str,
    query: &str,
    last_id: Option<&str>,
) -> reqwest::RequestBuilder {
    let mut r = e
        .get(&format!("/api/activity/events{query}"), cookie)
        .timeout(Duration::from_secs(60))
        .header("accept", "text/event-stream");
    if let Some(id) = last_id {
        r = r.header("last-event-id", id);
    }
    r
}

async fn tab_activity(e: &Env, cookie: &str, query: &str, last_id: Option<&str>) -> Sse {
    let r = tokio::time::timeout(WAIT, activity_request(e, cookie, query, last_id).send())
        .await
        .expect("activity response")
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    Sse::new(r)
}

/// The raw text block of the first event named `name`.
fn block<'a>(raw: &'a str, name: &str) -> &'a str {
    let want = format!("event: {name}");
    raw.split("\n\n")
        .find(|b| b.lines().any(|l| l == want))
        .unwrap_or_else(|| panic!("no {name} block in {raw:?}"))
}

fn is_epoch_id(id: &str) -> bool {
    id.split_once('-').is_some_and(|(e, n)| {
        e.len() == 16
            && e.bytes().all(|b| b.is_ascii_hexdigit())
            && !n.is_empty()
            && n.bytes().all(|b| b.is_ascii_digit())
    })
}

// ---- the JSON routes --------------------------------------------------------------------------

#[tokio::test]
async fn turns_passthrough_and_whitelist() {
    let e = env(Opts::default()).await;
    let (c, sid) = user(&e, "alice").await;
    let tok = token_of(&e, &sid);
    let conv = Uuid::new_v4().to_string();
    turn(&e, json!({"owner": "alice", "conversation_id": conv})).await;
    turn(&e, json!({"owner": "alice", "conversation_id": conv})).await;
    turn(&e, json!({"owner": "alice"})).await;

    let (st, all) = json_get(&e, &c, "/api/activity/turns").await;
    assert_eq!(st, 200);
    assert_eq!(all, direct(&e, &tok, "/v1/activity/turns").await.1);
    assert_eq!(all["items"].as_array().unwrap().len(), 3);

    // `evil` and the bad `limit` (core would answer 400) never reach the fake.
    let upper = conv.to_uppercase();
    let (st, v) = json_get(
        &e,
        &c,
        &format!("/api/activity/turns?evil=1&limit=999&conversation={upper}"),
    )
    .await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["items"].as_array().unwrap().len(), 2);
    assert_eq!(
        v,
        direct(&e, &tok, &format!("/v1/activity/turns?conversation={conv}"))
            .await
            .1
    );
    let (st, v) = json_get(&e, &c, "/api/activity/turns?limit=1&limit=50").await;
    assert_eq!((st, v["items"].as_array().unwrap().len()), (200, 1));

    // The cursor is forwarded (first one wins, re-encoded) and the next page is core's.
    let first = v["next_cursor"]
        .as_str()
        .expect("a cursor with a second page")
        .to_string();
    let (st, p2) = json_get(
        &e,
        &c,
        &format!("/api/activity/turns?limit=1&cursor={first}&cursor=zz"),
    )
    .await;
    assert_eq!(st, 200, "{p2}");
    assert_eq!(p2["items"].as_array().unwrap().len(), 1);
    assert_eq!(
        p2,
        direct(
            &e,
            &tok,
            &format!("/v1/activity/turns?limit=1&cursor={first}")
        )
        .await
        .1
    );
    assert_ne!(p2["items"][0]["id"], v["items"][0]["id"]);
    // A turn summary names itself `id` and carries a `status` and a `user` reference (no `turn_id`, `state`, `owner`).
    assert!(all_keys_renamed(&all["items"][0]));
}

fn all_keys_renamed(s: &Value) -> bool {
    s["id"].is_string()
        && matches!(s["status"].as_str(), Some("running" | "ended"))
        && s["user"]["username"] == "alice"
        && ["turn_id", "state", "owner"]
            .iter()
            .all(|k| s.get(*k).is_none())
}

#[tokio::test]
async fn turn_get_passthrough_and_not_found() {
    let e = env(Opts::default()).await;
    let (c, sid) = user(&e, "alice").await;
    let tok = token_of(&e, &sid);
    let t = turn(&e, json!({"owner": "alice"})).await;
    publish(&e, &t, tool_started(1)).await;
    let (st, v) = json_get(&e, &c, &format!("/api/activity/turns/{t}")).await;
    assert_eq!(st, 200);
    assert_eq!(
        v,
        direct(&e, &tok, &format!("/v1/activity/turns/{t}")).await.1
    );
    assert_eq!(v["events"].as_array().unwrap().len(), 2);

    let (st, v) = json_get(&e, &c, &format!("/api/activity/turns/{}", Uuid::new_v4())).await;
    assert_eq!((st, v["code"].as_str()), (404, Some("not_found")));
    // Another user's turn is the same 404.
    let (cb, _) = user(&e, "bob").await;
    let (st, v) = json_get(&e, &cb, &format!("/api/activity/turns/{t}")).await;
    assert_eq!((st, v["code"].as_str()), (404, Some("not_found")));
}

#[tokio::test]
async fn bad_ids_make_no_upstream_request() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice").await;
    let before = e.count("activity_stream_requests").await;
    let (st, v) = json_get(&e, &c, "/api/activity/turns/zz").await;
    assert_eq!((st, v["code"].as_str()), (404, Some("not_found")));
    let r = activity_request(&e, &c, "?turn=zz", None)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::NOT_FOUND);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["code"], "not_found");
    let (st, v) = json_get(&e, &c, "/api/activity/turns?conversation=zz").await;
    assert_eq!(
        (st, v["code"].as_str()),
        (400, Some("invalid_conversation"))
    );
    assert_eq!(e.count("activity_stream_requests").await, before);
}

/// Forwards TCP to `to` until aborted; aborting also drops every open connection.
async fn forwarder(to: SocketAddr) -> (SocketAddr, tokio::task::JoinHandle<()>) {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let h = tokio::spawn(async move {
        let mut conns = JoinSet::new();
        loop {
            let (mut a, _) = l.accept().await.unwrap();
            conns.spawn(async move {
                if let Ok(mut b) = tokio::net::TcpStream::connect(to).await {
                    let _ = tokio::io::copy_bidirectional(&mut a, &mut b).await;
                }
            });
        }
    });
    (addr, h)
}

#[tokio::test]
async fn disabled_cap_and_unavailable_statuses() {
    let e = env(Opts::default()).await;
    let (c, sid) = user(&e, "alice").await;
    let t = turn(&e, json!({"owner": "alice"})).await;

    e.ctl("activity_set_disabled", json!({"disabled": true}))
        .await;
    let (st, v) = json_get(&e, &c, "/api/activity/turns").await;
    assert_eq!((st, v["code"].as_str()), (404, Some("activity_disabled")));
    let (st, v) = json_get(&e, &c, &format!("/api/activity/turns/{t}")).await;
    assert_eq!((st, v["code"].as_str()), (404, Some("activity_disabled")));
    let r = activity_request(&e, &c, "", None).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::NOT_FOUND);
    assert_eq!(
        r.json::<Value>().await.unwrap()["code"],
        "activity_disabled"
    );
    e.ctl("activity_set_disabled", json!({"disabled": false}))
        .await;

    e.ctl("activity_set_stream_cap", json!({"cap": 0})).await;
    let r = activity_request(&e, &c, "", None).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(r.json::<Value>().await.unwrap()["code"], "too_many_streams");
    e.ctl("activity_set_stream_cap", json!({"cap": 4})).await;

    // No cookie.
    let r = e
        .http
        .get(e.url("/api/activity/turns"))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(r.json::<Value>().await.unwrap()["code"], "session_expired");
    let r = e
        .http
        .get(e.url("/api/activity/events"))
        .header("accept", "text/event-stream")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);

    // A 401 from upstream ends the session.
    let tok = token_of(&e, &sid);
    e.ctl("expire_token", json!({"token": tok})).await;
    let (st, v) = json_get(&e, &c, "/api/activity/turns").await;
    assert_eq!((st, v["code"].as_str()), (401, Some("session_expired")));
    assert_eq!(e.get("/api/me", &c).send().await.unwrap().status(), 401);

    // And a stream refused with 401 does the same.
    let (c2, sid2) = e.login("alice", "pw").await;
    let tok2 = token_of(&e, &sid2);
    e.ctl("expire_token", json!({"token": tok2})).await;
    let r = activity_request(&e, &c2, "", None).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(e.get("/api/me", &c2).send().await.unwrap().status(), 401);
}

#[tokio::test]
async fn unreachable_upstream_is_502_upstream_unavailable() {
    let fake = kca_fake::Fake::start().await;
    let to: SocketAddr = fake
        .admin_url
        .trim_start_matches("http://")
        .parse()
        .unwrap();
    let (addr, fwd) = forwarder(to).await;
    let e = env(Opts {
        admin_url: Some(format!("http://{addr}")),
        ..Opts::default()
    })
    .await;
    // The harness's own fake is unused here; the forwarder points at a second one so the app can
    // log in, then goes away.
    e.http
        .post(format!("{}/control/add_user", fake.control))
        .json(&json!({"username": "alice", "password": "pw"}))
        .send()
        .await
        .unwrap();
    let (c, _) = e.login("alice", "pw").await;
    fwd.abort();
    let _ = fwd.await;
    tokio::time::sleep(Duration::from_millis(100)).await;
    let (st, v) = json_get(&e, &c, "/api/activity/turns").await;
    assert_eq!(
        (st, v["code"].as_str()),
        (502, Some("upstream_unavailable"))
    );
    let r = activity_request(&e, &c, "", None).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::BAD_GATEWAY);
    assert_eq!(
        r.json::<Value>().await.unwrap()["code"],
        "upstream_unavailable"
    );
}

#[tokio::test]
async fn oversized_turn_body_is_502_upstream_unavailable() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice").await;
    let t = turn(&e, json!({"owner": "alice"})).await;
    let big = "x".repeat(1_500_000);
    for n in 1..=3 {
        publish(
            &e,
            &t,
            json!({"kind": "tool.finished", "call_id": format!("c{n}"), "call_index": n, "tool": "files__read", "ok": true, "result_text": big}),
        )
        .await;
    }
    let (st, v) = json_get(&e, &c, &format!("/api/activity/turns/{t}")).await;
    assert_eq!(
        (st, v["code"].as_str()),
        (502, Some("upstream_unavailable"))
    );
}

// ---- the stream -------------------------------------------------------------------------------

#[tokio::test]
async fn stream_connects_and_relays_events_with_ids() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice").await;
    let t = turn(&e, json!({"owner": "alice"})).await;
    let r = activity_request(&e, &c, "", None).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let h = r.headers();
    assert!(h["content-type"]
        .to_str()
        .unwrap()
        .starts_with("text/event-stream"));
    assert_eq!(h["cache-control"], "no-store");
    assert_eq!(h["x-accel-buffering"], "no");
    let mut tab = Sse::new(r);
    let snap = tab.expect("snapshot").await;
    assert!(tab.raw.starts_with(": connected"), "{:?}", tab.raw);
    assert_eq!(snap["items"].as_array().unwrap().len(), 1);

    publish(&e, &t, tool_started(1)).await;
    let ev = tab.next().await.unwrap();
    assert_eq!(ev.event, "tool.started");
    assert!(is_epoch_id(ev.id.as_deref().unwrap()), "{:?}", ev.id);
    let body: Value = serde_json::from_str(&ev.data).unwrap();
    assert_eq!(body["turn_id"], t.as_str());
    assert_eq!(body["id"], ev.id.as_deref().unwrap());
    e.ctl(
        "activity_end_turn",
        json!({"turn_id": t, "outcome": "completed"}),
    )
    .await;
    let ev = tab.next().await.unwrap();
    assert_eq!(ev.event, "turn.ended");
    assert!(is_epoch_id(ev.id.as_deref().unwrap()));
    assert!(tab.raw.matches("\nid: ").count() >= 2);
}

#[tokio::test]
async fn notices_are_relayed_with_the_id_of_the_newest_stored_event() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice").await;
    let t = turn(&e, json!({"owner": "alice"})).await;
    let mut tab = tab_activity(&e, &c, "", None).await;
    tab.expect("snapshot").await;
    publish(&e, &t, tool_started(1)).await;
    let started = tab.next().await.unwrap();
    assert_eq!(started.event, "tool.started");
    e.ctl("activity_drop", json!({"turn_id": t})).await;
    let dropped = tab.next().await.unwrap();
    assert_eq!(dropped.event, "turn.dropped");
    assert_eq!(
        dropped.id, started.id,
        "a notice has the id of the newest stored event"
    );
    e.ctl("activity_evict", json!({"turn_id": t})).await;
    let evicted = tab.next().await.unwrap();
    assert_eq!(evicted.event, "turn.evicted");
    assert_eq!(evicted.id, started.id);
    for n in ["turn.dropped", "turn.evicted"] {
        assert!(block(&tab.raw, n).contains("id:"), "{n}");
    }
}

#[tokio::test]
async fn snapshot_has_an_id_and_reset_has_none() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice").await;
    let t = turn(&e, json!({"owner": "alice"})).await;
    publish(&e, &t, tool_started(1)).await;
    // A plain snapshot carries the id of the position it reflects.
    let mut tab = tab_activity(&e, &c, "", None).await;
    let snap = tab.expect_event("snapshot").await;
    assert!(is_epoch_id(snap.id.as_deref().unwrap()), "{:?}", tab.raw);
    let epoch = snap.id.unwrap().rsplit_once('-').unwrap().0.to_string();
    assert!(block(&tab.raw, "snapshot").contains("id:"), "{:?}", tab.raw);
    drop(tab);
    // An id of another process: core answers `reset restart` (no id) then a `snapshot` (with one), and the stream stays open.
    let mut tab = tab_activity(&e, &c, "", Some("0000000000000000-1")).await;
    assert_eq!(tab.expect("reset").await, json!({"reason": "restart"}));
    let snap = tab.expect_event("snapshot").await;
    assert!(snap.id.is_some());
    assert!(!block(&tab.raw, "reset").contains("id:"), "{:?}", tab.raw);
    publish(&e, &t, tool_started(2)).await;
    tab.expect("tool.started").await;
    // Unknown and never-issued ids.
    for (id, reason) in [
        (format!("{epoch}-99999"), "unknown_id"),
        ("x-y".to_string(), "unknown_id"),
    ] {
        let mut tab = tab_activity(&e, &c, "", Some(&id)).await;
        assert_eq!(tab.expect("reset").await, json!({"reason": reason}), "{id}");
        tab.expect("snapshot").await;
    }
    // A junk id (not a token the BFF forwards) is not forwarded, so core answers a plain snapshot.
    let mut tab = tab_activity(&e, &c, "", Some("junk id")).await;
    tab.expect("snapshot").await;
    assert!(!tab.raw.contains("event: reset"));
}

#[tokio::test]
async fn a_forced_reset_is_relayed_and_the_stream_stays_open() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice").await;
    let t = turn(&e, json!({"owner": "alice"})).await;
    let mut tab = tab_activity(&e, &c, "", None).await;
    tab.expect("snapshot").await;
    e.ctl("activity_emit_reset", json!({"reason": "lagged"}))
        .await;
    assert_eq!(tab.expect("reset").await, json!({"reason": "lagged"}));
    tab.expect("snapshot").await;
    publish(&e, &t, tool_started(1)).await;
    tab.expect("tool.started").await;
    assert_eq!(e.count("activity_stream_requests").await, 1, "no reconnect");
}

#[tokio::test]
async fn a_dropped_stream_resumes_from_the_last_id_the_browser_saw() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice").await;
    let t = turn(&e, json!({"owner": "alice"})).await;
    let mut tab = tab_activity(&e, &c, "", None).await;
    tab.expect("snapshot").await;
    publish(&e, &t, tool_started(1)).await;
    let first = tab.next().await.unwrap();
    e.ctl("activity_drop_streams", json!({})).await;
    assert!(tab.ends().await.is_empty());
    publish(&e, &t, tool_started(2)).await;
    // What the browser does on its own: reconnect with the last id it saw. Only the newer event replays, no snapshot.
    let mut again = tab_activity(&e, &c, "", first.id.as_deref()).await;
    let ev = again.next().await.unwrap();
    assert_eq!(ev.event, "tool.started");
    assert_ne!(ev.id, first.id);
    assert!(!again.raw.contains("event: snapshot"), "{:?}", again.raw);
}

#[tokio::test]
async fn unknown_event_names_dropped() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice").await;
    let t = turn(&e, json!({"owner": "alice"})).await;
    let mut tab = tab_activity(&e, &c, "", None).await;
    tab.expect("snapshot").await;
    publish(&e, &t, json!({"kind": "mystery", "x": 1})).await;
    publish(&e, &t, tool_started(1)).await;
    let ev = tab.next().await.unwrap();
    assert_eq!(ev.event, "tool.started");
    assert!(!tab.raw.contains("mystery"), "{:?}", tab.raw);
}

#[tokio::test]
async fn oversized_event_ends_stream() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice").await;
    let t = turn(&e, json!({"owner": "alice"})).await;
    let finished = |n: u32, len: usize| json!({"kind": "tool.finished", "call_id": format!("c{n}"), "call_index": n, "tool": "files__read", "ok": true, "result_text": "y".repeat(len)});
    let mut tab = tab_activity(&e, &c, "", None).await;
    tab.expect("snapshot").await;
    publish(&e, &t, tool_started(1)).await;
    tab.expect("tool.started").await;
    // Just under the 1 MiB cap is relayed.
    publish(&e, &t, finished(1, 1_040_000)).await;
    let ev = tab.next().await.unwrap();
    assert_eq!(ev.event, "tool.finished");
    assert!(ev.data.len() > 1_000_000 && ev.data.len() <= 1_048_576);
    // One byte over the cap in the text alone ends the stream, without a final event.
    publish(&e, &t, tool_started(2)).await;
    tab.expect("tool.started").await;
    publish(&e, &t, finished(2, 1_048_577)).await;
    assert!(tab.ends().await.is_empty());
    e.wait_count("activity_stream_count", 0).await;
}

#[tokio::test]
async fn non_json_data_ends_stream() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice").await;
    let t = turn(&e, json!({"owner": "alice"})).await;
    let mut tab = tab_activity(&e, &c, "", None).await;
    tab.expect("snapshot").await;
    publish(&e, &t, tool_started(1)).await;
    tab.expect("tool.started").await;
    e.ctl(
        "activity_publish",
        json!({"turn_id": t, "event": tool_started(2), "raw_data": "this is not json"}),
    )
    .await;
    assert!(tab.ends().await.is_empty());
    assert!(!tab.raw.contains("not json"));
}

#[tokio::test]
async fn last_event_id_forwarded_and_replayed() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice").await;
    let t = turn(&e, json!({"owner": "alice"})).await;
    let mut first = tab_activity(&e, &c, "", None).await;
    first.expect("snapshot").await;
    publish(&e, &t, tool_started(1)).await;
    let a = first.next().await.unwrap();
    publish(&e, &t, tool_started(2)).await;
    let b = first.next().await.unwrap();
    let (ida, idb) = (a.id.unwrap(), b.id.unwrap());

    let mut again = tab_activity(&e, &c, "", Some(&ida)).await;
    let ev = again.next().await.unwrap();
    assert_eq!(
        (ev.event.as_str(), ev.id.as_deref()),
        ("tool.started", Some(idb.as_str()))
    );
    publish(&e, &t, tool_started(3)).await;
    assert_eq!(again.next().await.unwrap().event, "tool.started");
    assert!(!again.raw.contains("event: snapshot"), "{:?}", again.raw);
    assert!(!again.raw.contains("event: reset"));
}

#[tokio::test]
async fn junk_last_event_id_not_forwarded() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice").await;
    let t = turn(&e, json!({"owner": "alice"})).await;
    publish(&e, &t, tool_started(1)).await;
    for junk in ["a".repeat(65), "a b".to_string(), "x\u{e9}".to_string()] {
        let r = activity_request(&e, &c, "", None)
            .header("last-event-id", junk.as_bytes())
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        let mut tab = Sse::new(r);
        tab.expect("snapshot").await;
        tab.quiet_for(Duration::from_millis(150)).await;
        assert!(!tab.raw.contains("event: reset"), "{junk}: {:?}", tab.raw);
    }
    // Two headers: not forwarded either.
    let r = activity_request(&e, &c, "", Some("0000000000000000-1"))
        .header("last-event-id", "0000000000000000-2")
        .send()
        .await
        .unwrap();
    let mut tab = Sse::new(r);
    tab.expect("snapshot").await;
    assert!(!tab.raw.contains("event: reset"));
}

#[tokio::test]
async fn turn_filter_reaches_core() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice").await;
    let t1 = turn(&e, json!({"owner": "alice"})).await;
    let t2 = turn(&e, json!({"owner": "alice"})).await;
    let mut tab = tab_activity(&e, &c, &format!("?turn={}&evil=1", t1.to_uppercase()), None).await;
    let snap = tab.expect("snapshot").await;
    assert_eq!(snap["items"].as_array().unwrap().len(), 1);
    publish(&e, &t2, tool_started(1)).await;
    publish(&e, &t1, tool_started(1)).await;
    let ev = tab.next().await.unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&ev.data).unwrap()["turn_id"],
        t1.as_str()
    );
}

#[tokio::test]
async fn missing_accept_and_cross_site_are_403() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice").await;
    let before = e.count("activity_stream_requests").await;
    let r = e.get("/api/activity/events", &c).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    assert_eq!(r.json::<Value>().await.unwrap()["code"], "forbidden");
    for site in ["cross-site", "same-site", "none"] {
        let r = activity_request(&e, &c, "", None)
            .header("sec-fetch-site", site)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::FORBIDDEN, "{site}");
    }
    let r = activity_request(&e, &c, "", None)
        .header("sec-fetch-site", "same-origin")
        .header("sec-fetch-site", "same-origin")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    assert_eq!(e.count("activity_stream_requests").await, before);
    let r = activity_request(&e, &c, "", None)
        .header("sec-fetch-site", "same-origin")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
}

#[tokio::test]
async fn logout_ends_stream_with_session_expired() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice").await;
    let mut tab = tab_activity(&e, &c, "", None).await;
    tab.expect("snapshot").await;
    assert_eq!(
        e.post("/auth/logout", &c).send().await.unwrap().status(),
        204
    );
    let seen = tab.ends().await;
    assert_eq!(seen.last().unwrap().event, "session_expired");
    assert!(!block(&tab.raw, "session_expired").contains("id:"));
    e.wait_count("activity_stream_count", 0).await;
}

#[tokio::test]
async fn expired_token_sends_session_expired_and_ends_session() {
    let e = env(Opts::default()).await;
    e.ctl("set_keepalive", json!({"ms": 50})).await;
    let (c, sid) = user(&e, "alice").await;
    let tok = token_of(&e, &sid);
    let mut tab = tab_activity(&e, &c, "", None).await;
    tab.expect("snapshot").await;
    e.ctl("expire_token", json!({"token": tok})).await;
    let seen = tab.ends().await;
    assert_eq!(seen.last().unwrap().event, "session_expired");
    assert_eq!(e.get("/api/me", &c).send().await.unwrap().status(), 401);
}

#[tokio::test]
async fn one_upstream_stream_per_browser_stream() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice").await;
    let mut a = tab_activity(&e, &c, "", None).await;
    a.expect("snapshot").await;
    assert_eq!(e.count("activity_stream_count").await, 1);
    let mut b = tab_activity(&e, &c, "", None).await;
    b.expect("snapshot").await;
    assert_eq!(e.count("activity_stream_count").await, 2);
    drop(a);
    e.wait_count("activity_stream_count", 1).await;
    drop(b);
    e.wait_count("activity_stream_count", 0).await;
    // The approvals hub is not involved.
    assert_eq!(e.count("stream_count").await, 0);
}

#[tokio::test]
async fn keepalive_is_bffs_own() {
    let e = env(Opts::default()).await;
    e.ctl("set_keepalive", json!({"ms": 600_000})).await;
    let (c, _) = user(&e, "alice").await;
    let mut tab = tab_activity(&e, &c, "", None).await;
    tab.expect("snapshot").await;
    tab.quiet_for(Duration::from_millis(450)).await;
    assert!(tab.raw.matches(": keepalive").count() >= 2, "{:?}", tab.raw);
}

#[tokio::test]
async fn stream_outlives_request_timeout() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice").await;
    let t = turn(&e, json!({"owner": "alice"})).await;
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let app = router_with_timeout(e.state.clone(), Duration::from_millis(200))
        .into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move {
        axum::serve(l, app).await.unwrap();
    });
    let r = e
        .http
        .get(format!("http://{addr}/api/activity/events"))
        .header("cookie", &c)
        .header("accept", "text/event-stream")
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let mut tab = Sse::new(r);
    tab.expect("snapshot").await;
    tab.quiet_for(Duration::from_millis(600)).await;
    publish(&e, &t, tool_started(1)).await;
    assert_eq!(tab.expect("tool.started").await["turn_id"], t.as_str());
}

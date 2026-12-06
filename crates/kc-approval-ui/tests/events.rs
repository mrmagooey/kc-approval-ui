//! The event hub against `kca-fake`: snapshots, live events, token switches, tab binding, the
//! polling fallback and the lifecycle. Every wait is bounded.

mod common;

use std::time::Duration;

use common::*;
use kc_approval_ui::hub::HubConfig;
use reqwest::StatusCode;
use serde_json::json;

const SHORT: Duration = Duration::from_millis(400);

async fn user(e: &Env, name: &str) -> (String, kc_approval_ui::session::SessionId) {
    e.add_user(name, "pw").await;
    e.login(name, "pw").await
}

#[tokio::test]
async fn snapshot_then_created_and_resolved() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice").await;
    let (first, _) = e.approval("alice", "t1", json!({"a": 1})).await;
    let mut tab = e.tab(&c).await;
    let snap = tab.expect("snapshot").await;
    assert_eq!(snap["mode"], "live");
    assert_eq!(ids(&snap), vec![first.clone()]);

    let (second, _) = e.approval("alice", "t2", json!({"b": 2})).await;
    let created = tab.expect("approval.created").await;
    assert_eq!(created["id"], second.as_str());
    assert_eq!(created["status"], "pending");

    e.ctl(
        "resolve",
        json!({"id": first, "state": "approved", "resolution": "channel"}),
    )
    .await;
    let resolved = tab.expect("approval.resolved").await;
    assert_eq!(
        (resolved["id"].as_str(), resolved["status"].as_str()),
        (Some(first.as_str()), Some("approved"))
    );

    // A second tab gets the hub's current list, not a second upstream stream.
    let mut tab2 = e.tab(&c).await;
    assert_eq!(ids(&tab2.expect("snapshot").await), vec![second]);
    assert_eq!(e.count("stream_count").await, 1);
}

#[tokio::test]
async fn other_users_events_never_arrive() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice").await;
    e.add_user("bob", "pw").await;
    let mut tab = e.tab(&c).await;
    tab.expect("snapshot").await;
    e.approval("bob", "secret-tool", json!({})).await;
    let (mine, _) = e.approval("alice", "t", json!({})).await;
    assert_eq!(tab.expect("approval.created").await["id"], mine.as_str());
}

#[tokio::test]
async fn upstream_reset_reaches_tabs_and_the_hub_reconnects() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice").await;
    let mut tab = e.tab(&c).await;
    tab.expect("snapshot").await;
    e.ctl("emit_reset", json!({})).await;
    tab.until("reset").await;
    // The hub reconnects (backoff), re-announces, and delivers a fresh snapshot.
    let snap = tab.until("snapshot").await;
    assert!(ids(&snap).is_empty());
    let (id, _) = e.approval("alice", "t", json!({})).await;
    assert_eq!(tab.until("approval.created").await["id"], id.as_str());
    assert_eq!(e.count("stream_count").await, 1);
}

#[tokio::test]
async fn events_checks_accept_and_fetch_site_and_sets_headers() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice").await;
    let r = e.get("/api/events", &c).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    let r = e
        .get("/api/events", &c)
        .header("accept", "application/json")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    let r = e
        .events_request(&c)
        .header("sec-fetch-site", "cross-site")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);
    let r = e
        .events_request(&c)
        .header("sec-fetch-site", "same-site")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FORBIDDEN);

    let r = e
        .events_request(&c)
        .header("sec-fetch-site", "same-origin")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    let h = r.headers();
    assert!(h["content-type"]
        .to_str()
        .unwrap()
        .starts_with("text/event-stream"));
    assert_eq!(h["cache-control"], "no-store");
    assert_eq!(h["x-accel-buffering"], "no");
    assert_eq!(h["x-content-type-options"], "nosniff");
    let mut tab = Sse::new(r);
    tab.expect("snapshot").await;
    // The keepalive comment (100 ms in this test) keeps the stream alive.
    tab.quiet_for(Duration::from_millis(450)).await;
    assert!(tab.raw.matches(": keepalive").count() >= 2, "{:?}", tab.raw);
}

#[tokio::test]
async fn one_sessions_expiry_ends_only_its_tabs() {
    let e = env(Opts::default()).await;
    e.add_user("alice", "pw").await;
    // The coordinator's session lasts 5 s; the ui's ends with it.
    e.ctl("set_token_ttl", json!({"ttl_ms": 5000})).await;
    let (ca, _) = e.login("alice", "pw").await;
    tokio::time::sleep(Duration::from_millis(2500)).await;
    let (cb, _) = e.login("alice", "pw").await;
    let mut tab_a = e.tab(&ca).await;
    let mut tab_a2 = e.tab(&ca).await;
    let mut tab_b = e.tab(&cb).await;
    tab_a.expect("snapshot").await;
    tab_a2.expect("snapshot").await;
    tab_b.expect("snapshot").await;

    // A's session ends at about t=5 s (2.5 s after the tabs opened); its tabs say so and close.
    let seen = tab_a.ends().await;
    assert_eq!(seen.last().unwrap().event, "session_expired");
    let seen = tab_a2.ends().await;
    assert_eq!(seen.last().unwrap().event, "session_expired");

    // B (valid until about t=7.5 s, 2.5 s more) is untouched and still live.
    let (id, _) = e.approval("alice", "t", json!({})).await;
    assert_eq!(tab_b.until("approval.created").await["id"], id.as_str());
    assert_eq!(e.count("stream_count").await, 1);
}

#[tokio::test]
async fn logout_of_the_newest_session_switches_token_and_drops_the_old_stream_first() {
    let e = env(Opts::default()).await;
    e.add_user("alice", "pw").await;
    let (ca, _) = e.login("alice", "pw").await;
    let (cb, _) = e.login("alice", "pw").await;
    // One stream per principal upstream: a second one before the first closed would be refused.
    e.ctl("set_stream_cap", json!({"cap": 1})).await;
    let mut tab_a = e.tab(&ca).await;
    let mut tab_b = e.tab(&cb).await;
    tab_a.expect("snapshot").await;
    tab_b.expect("snapshot").await;
    assert_eq!(e.count("stream_count").await, 1);

    let r = e.post("/auth/logout", &cb).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::NO_CONTENT);

    let seen = tab_b.ends().await;
    assert_eq!(seen.last().unwrap().event, "session_expired");
    // A stays open: reset, then the new stream's snapshot, then live events (not polling).
    tab_a.until("reset").await;
    tab_a.until("snapshot").await;
    let (id, _) = e.approval("alice", "t", json!({})).await;
    assert_eq!(tab_a.until("approval.created").await["id"], id.as_str());
    assert_eq!(e.count("stream_count").await, 1);
}

#[tokio::test]
async fn logout_of_an_older_session_does_not_touch_the_stream() {
    let e = env(Opts::default()).await;
    e.add_user("alice", "pw").await;
    let (ca, _) = e.login("alice", "pw").await;
    let (cb, _) = e.login("alice", "pw").await;
    let mut tab_a = e.tab(&ca).await;
    let mut tab_b = e.tab(&cb).await;
    tab_a.expect("snapshot").await;
    tab_b.expect("snapshot").await;
    e.post("/auth/logout", &ca).send().await.unwrap();
    tab_a.ends().await;
    // No reset reaches B: the next thing it sees is the live event.
    let (id, _) = e.approval("alice", "t", json!({})).await;
    assert_eq!(tab_b.expect("approval.created").await["id"], id.as_str());
}

#[tokio::test]
async fn upstream_401_on_the_hubs_token_ends_that_sessions_tabs() {
    let e = env(Opts::default()).await;
    let (c, id) = user(&e, "alice").await;
    e.ctl("set_keepalive", json!({"ms": 50})).await;
    let mut tab = e.tab(&c).await;
    tab.expect("snapshot").await;
    let token = e
        .state
        .sessions
        .get(&id)
        .unwrap()
        .token
        .expose()
        .to_string();
    e.ctl("expire_token", json!({"token": token})).await;
    // The fake ends the stream at its next keepalive; the hub reconnects, is refused with 401
    // and ends the session.
    let seen = tab.ends().await;
    assert_eq!(seen.last().unwrap().event, "session_expired");
    assert!(e.state.sessions.get(&id).is_none());
    e.wait_hubs(0).await;
}

#[tokio::test]
async fn the_seventeenth_tab_is_refused() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice").await;
    let mut tabs = vec![];
    for _ in 0..16 {
        tabs.push(e.tab(&c).await);
    }
    let r = e.events_request(&c).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(
        r.json::<serde_json::Value>().await.unwrap()["code"],
        "too_many_tabs"
    );
    // Another user is unaffected.
    let (c2, _) = user(&e, "bob").await;
    e.tab(&c2).await;
    // A freed slot can be used again.
    drop(tabs.pop());
    let mut again = None;
    for _ in 0..50 {
        let r = e.events_request(&c).send().await.unwrap();
        if r.status() == StatusCode::OK {
            again = Some(Sse::new(r));
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    again
        .expect("slot freed after a tab left")
        .expect("snapshot")
        .await;
}

#[tokio::test]
async fn the_hub_closes_after_its_grace_period() {
    // The grace period is 1 s in this test.
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice").await;
    let mut tab = e.tab(&c).await;
    tab.expect("snapshot").await;
    assert_eq!(e.state.hubs.hub_count(), 1);
    drop(tab);
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        e.state.hubs.hub_count(),
        1,
        "still open inside the grace period"
    );
    assert_eq!(e.count("stream_count").await, 1);
    e.wait_hubs(0).await;
    e.wait_count("stream_count", 0).await;
}

#[tokio::test]
async fn a_returning_tab_cancels_the_close() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice").await;
    let mut tab = e.tab(&c).await;
    tab.expect("snapshot").await;
    drop(tab);
    tokio::time::sleep(Duration::from_millis(200)).await;
    let mut tab = e.tab(&c).await;
    tab.expect("snapshot").await;
    // Well past the first tab's grace deadline (1 s after it left).
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(e.state.hubs.hub_count(), 1);
    let (id, _) = e.approval("alice", "t", json!({})).await;
    assert_eq!(tab.until("approval.created").await["id"], id.as_str());
    assert_eq!(
        e.count("stream_requests").await,
        1,
        "one upstream stream throughout"
    );
}

#[tokio::test]
async fn shutdown_closes_every_tab_and_hub() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice").await;
    let mut tab = e.tab(&c).await;
    tab.expect("snapshot").await;
    e.state.shutdown.cancel();
    assert!(tab
        .ends()
        .await
        .iter()
        .all(|x| x.event != "session_expired"));
    e.wait_hubs(0).await;
    e.wait_count("stream_count", 0).await;
}

#[tokio::test]
async fn idle_watchdog_reconnects_only_when_the_upstream_is_silent() {
    let hub = HubConfig {
        idle_timeout: Duration::from_secs(2),
        ..fast_hub()
    };
    // Keepalives every 100 ms count as activity: no reset within two idle periods.
    let e = env(Opts {
        hub: hub.clone(),
        ..Opts::default()
    })
    .await;
    let (c, _) = user(&e, "alice").await;
    e.ctl("set_keepalive", json!({"ms": 100})).await;
    let mut tab = e.tab(&c).await;
    tab.expect("snapshot").await;
    tab.quiet_for(Duration::from_millis(4500)).await;

    // A silent upstream (keepalive far apart) is declared dead and replaced.
    let e = env(Opts {
        hub,
        ..Opts::default()
    })
    .await;
    let (c, _) = user(&e, "alice").await;
    e.ctl("set_keepalive", json!({"ms": 60000})).await;
    let mut tab = e.tab(&c).await;
    tab.expect("snapshot").await;
    tab.until("reset").await;
    tab.until("snapshot").await;
}

#[tokio::test]
async fn polling_fallback_reports_real_final_states() {
    let hub = HubConfig {
        poll_interval: Duration::from_millis(80),
        stream_retry: Duration::from_millis(1200),
        ..fast_hub()
    };
    let e = env(Opts {
        hub,
        ..Opts::default()
    })
    .await;
    let (c, _) = user(&e, "alice").await;
    e.ctl("set_stream_cap", json!({"cap": 0})).await;
    let (p1, _) = e.approval("alice", "t1", json!({})).await;
    let (p2, _) = e.approval("alice", "t2", json!({})).await;
    let (p3, _) = e.approval("alice", "t3", json!({})).await;
    let mut tab = e.tab(&c).await;
    let first = tab.expect("snapshot").await;
    assert_eq!(first["mode"], "polling");
    let mut got = ids(&first);
    got.sort();
    let mut want = vec![p1.clone(), p2.clone(), p3.clone()];
    want.sort();
    assert_eq!(got, want, "the first poll is the snapshot");
    assert_eq!(e.count("stream_count").await, 0, "no stream is open");

    // p4 appears; p1 and p2 resolve for real; p3 vanishes (its GET answers 404).
    let (p4, _) = e.approval("alice", "t4", json!({})).await;
    e.ctl(
        "resolve",
        json!({"id": p1, "state": "approved", "resolution": "channel"}),
    )
    .await;
    e.ctl(
        "resolve",
        json!({"id": p2, "state": "denied", "resolution": "channel"}),
    )
    .await;
    e.ctl("fail_next", json!({"path": format!("/v1/approvals/{p3}"), "status": 404, "code": "not_found", "message": "gone"})).await;
    e.ctl(
        "resolve",
        json!({"id": p3, "state": "expired", "resolution": "timeout"}),
    )
    .await;

    let mut created = vec![];
    let mut resolved = std::collections::HashMap::new();
    while created.is_empty() || resolved.len() < 3 {
        let ev = tab.next().await.expect("open");
        let d: serde_json::Value = serde_json::from_str(&ev.data).unwrap();
        match ev.event.as_str() {
            "approval.created" => created.push(d["id"].as_str().unwrap().to_string()),
            "approval.resolved" => {
                resolved.insert(
                    d["id"].as_str().unwrap().to_string(),
                    d["status"].as_str().unwrap().to_string(),
                );
            }
            other => panic!("unexpected {other}"),
        }
    }
    assert_eq!(created, vec![p4.clone()]);
    assert_eq!(resolved[&p1], "approved");
    assert_eq!(resolved[&p2], "denied");
    assert_eq!(
        resolved[&p3], "cancelled",
        "a 404 on the final GET means cancelled"
    );

    // Capacity returns: the stream is retried, tabs re-list, and live events flow again.
    e.ctl("set_stream_cap", json!({"cap": 4})).await;
    tab.until("reset").await;
    let snap = tab.until("snapshot").await;
    assert_eq!(snap["mode"], "live");
    assert_eq!(ids(&snap), vec![p4]);
    let (p5, _) = e.approval("alice", "t5", json!({})).await;
    assert_eq!(tab.until("approval.created").await["id"], p5.as_str());
    assert_eq!(e.count("stream_count").await, 1);
}

#[tokio::test]
async fn polling_follows_next_cursor() {
    let hub = HubConfig {
        poll_interval: Duration::from_millis(80),
        ..fast_hub()
    };
    let e = env(Opts {
        hub,
        ..Opts::default()
    })
    .await;
    let (c, _) = user(&e, "alice").await;
    e.ctl("set_stream_cap", json!({"cap": 0})).await;
    // More than the default page of 100.
    let mut want = vec![];
    for i in 0..130 {
        want.push(e.approval("alice", "t", json!({"i": i})).await.0);
    }
    let mut tab = e.tab(&c).await;
    let mut got = ids(&tab.expect("snapshot").await);
    got.sort();
    want.sort();
    assert_eq!(got, want);
    tab.quiet_for(SHORT).await;
}

#[tokio::test]
async fn a_second_tab_joining_during_a_pending_connect_does_not_restart_it() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice").await;
    e.ctl("set_stream_delay", json!({"ms": 1000})).await;
    let first = tokio::spawn({
        let r = e.events_request(&c).send();
        async move { Sse::new(r.await.unwrap()) }
    });
    // The first tab's connect is in flight; more tabs join and one leaves meanwhile.
    tokio::time::sleep(Duration::from_millis(300)).await;
    let second = e.tab(&c).await;
    let third = e.tab(&c).await;
    drop(second);
    let mut first = first.await.unwrap();
    let mut third = third;
    assert_eq!(first.expect("snapshot").await["mode"], "live");
    assert_eq!(third.expect("snapshot").await["mode"], "live");
    assert_eq!(
        e.count("stream_requests").await,
        1,
        "the connect was not cancelled and redone"
    );
    assert_eq!(e.count("stream_count").await, 1);
}

#[tokio::test]
async fn switching_between_live_and_polling_resets_and_re_snapshots_with_the_mode() {
    let hub = HubConfig {
        poll_interval: Duration::from_millis(80),
        stream_retry: Duration::from_millis(600),
        ..fast_hub()
    };
    let e = env(Opts {
        hub,
        ..Opts::default()
    })
    .await;
    let (c, _) = user(&e, "alice").await;
    let (p1, _) = e.approval("alice", "t1", json!({})).await;
    let mut tab = e.tab(&c).await;
    let snap = tab.expect("snapshot").await;
    assert_eq!(
        (snap["mode"].as_str(), ids(&snap)),
        (Some("live"), vec![p1.clone()])
    );

    // No capacity: the upstream reset sends the hub to polling.
    e.ctl("set_stream_cap", json!({"cap": 0})).await;
    e.ctl("emit_reset", json!({})).await;
    tab.until("reset").await;
    let snap = tab.until("snapshot").await;
    assert_eq!(
        (snap["mode"].as_str(), ids(&snap)),
        (Some("polling"), vec![p1.clone()])
    );
    // A tab joining now gets the current mode.
    let mut late = e.tab(&c).await;
    assert_eq!(late.expect("snapshot").await["mode"], "polling");

    // Capacity returns: reset, then a live snapshot.
    e.ctl("set_stream_cap", json!({"cap": 4})).await;
    tab.until("reset").await;
    assert_eq!(tab.expect("snapshot").await["mode"], "live");
    assert_eq!(late.until("snapshot").await["mode"], "live");
}

#[tokio::test]
async fn a_failed_stream_retry_while_polling_keeps_polling() {
    // A long backoff makes the old behaviour (stop polling, sit in backoff) outlast every wait.
    let hub = HubConfig {
        poll_interval: Duration::from_millis(80),
        stream_retry: Duration::from_millis(300),
        backoff_min: Duration::from_secs(60),
        backoff_max: Duration::from_secs(60),
        ..fast_hub()
    };
    let e = env(Opts {
        hub,
        ..Opts::default()
    })
    .await;
    let (c, _) = user(&e, "alice").await;
    e.ctl("set_stream_cap", json!({"cap": 0})).await;
    let mut tab = e.tab(&c).await;
    let snap = tab.expect("snapshot").await;
    assert_eq!(snap["mode"], "polling");

    // The next stream retry fails with a 500 (not the cap).
    e.ctl(
        "fail_next",
        json!({"path": "/v1/approvals/events", "status": 500, "code": "boom", "message": "boom"}),
    )
    .await;
    // The retry (about 300 ms) must actually hit the injected failure, so the new arm is exercised.
    e.wait_count("injected_count", 1).await;
    // Give the hub a moment to act on it (it is now either polling on or in a 60 s backoff).
    tokio::time::sleep(Duration::from_millis(100)).await;

    let (p1, _) = e.approval("alice", "t1", json!({})).await;
    let got = tab.until("approval.created").await;
    assert_eq!(
        got["id"],
        p1.as_str(),
        "polling carried on after the failed retry"
    );
    assert_eq!(e.count("stream_count").await, 0, "still no stream");
}

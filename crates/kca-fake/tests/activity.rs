//! Contract tests of the fake's activity hub API (core activity spec sections 5, 6 and 11).

use std::time::Duration;

use futures::StreamExt;
use kca_fake::{Fake, FakeHandle};
use serde_json::{json, Value};

fn client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap()
}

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

async fn login(f: &FakeHandle, user: &str) -> String {
    let r = client()
        .post(format!("{}/v1/session", f.admin_url))
        .json(&json!({"type": "local", "username": user, "password": "pw"}))
        .send()
        .await
        .unwrap();
    let (st, body) = read(r).await;
    assert_eq!(st, 201);
    body["token"].as_str().unwrap().to_string()
}

/// A fake with users alice, bob and carol; returns their tokens.
async fn setup() -> (FakeHandle, String, String, String) {
    let f = Fake::start().await;
    for u in ["alice", "bob", "carol"] {
        ctl(&f, "add_user", json!({"username": u, "password": "pw"})).await;
    }
    let (a, b, c) = (
        login(&f, "alice").await,
        login(&f, "bob").await,
        login(&f, "carol").await,
    );
    (f, a, b, c)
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

async fn turn(f: &FakeHandle, body: Value) -> String {
    ctl(f, "activity_create_turn", body).await["turn_id"]
        .as_str()
        .unwrap()
        .to_string()
}

async fn publish(f: &FakeHandle, turn_id: &str, event: Value) -> String {
    ctl(
        f,
        "activity_publish",
        json!({"turn_id": turn_id, "event": event}),
    )
    .await["id"]
        .as_str()
        .unwrap()
        .to_string()
}

fn is_event_id(id: &str) -> Option<u64> {
    let (epoch, seq) = id.split_once('-')?;
    (epoch.len() == 16 && epoch.chars().all(|c| c.is_ascii_hexdigit()))
        .then(|| seq.parse().ok())
        .flatten()
}

/// One SSE frame as read off the wire.
#[derive(Debug)]
struct Frame {
    id: Option<String>,
    event: String,
    data: String,
    raw: String,
}

struct Sse {
    stream: std::pin::Pin<Box<dyn futures::Stream<Item = reqwest::Result<bytes::Bytes>> + Send>>,
    buf: String,
}

impl Sse {
    #[allow(clippy::result_large_err)]
    async fn open(
        f: &FakeHandle,
        tok: &str,
        turn: Option<&str>,
        last_id: Option<&str>,
    ) -> Result<Sse, reqwest::Response> {
        let mut url = format!("{}/v1/activity/events", f.admin_url);
        if let Some(t) = turn {
            url.push_str(&format!("?turn={t}"));
        }
        let mut rb = client().get(url).bearer_auth(tok);
        if let Some(l) = last_id {
            rb = rb.header("Last-Event-ID", l);
        }
        let r = rb.send().await.unwrap();
        if r.status() != 200 {
            return Err(r);
        }
        Ok(Sse {
            stream: Box::pin(r.bytes_stream()),
            buf: String::new(),
        })
    }

    async fn next(&mut self) -> Option<Frame> {
        loop {
            if let Some(i) = self.buf.find("\n\n") {
                let raw: String = self.buf.drain(..i + 2).collect();
                let mut fr = Frame {
                    id: None,
                    event: String::new(),
                    data: String::new(),
                    raw: raw.clone(),
                };
                for line in raw.lines() {
                    if let Some(c) = line.strip_prefix(':') {
                        fr.data = c.trim().into();
                    } else if let Some(e) = line.strip_prefix("event:") {
                        fr.event = e.trim().into();
                    } else if let Some(d) = line.strip_prefix("data:") {
                        fr.data = d.trim().into();
                    } else if let Some(d) = line.strip_prefix("id:") {
                        fr.id = Some(d.trim().into());
                    }
                }
                return Some(fr);
            }
            let chunk = tokio::time::timeout(Duration::from_secs(5), self.stream.next())
                .await
                .expect("sse timeout")?;
            self.buf
                .push_str(std::str::from_utf8(&chunk.unwrap()).unwrap());
        }
    }

    /// The next frame that is not a keepalive comment.
    async fn next_event(&mut self) -> Option<Frame> {
        loop {
            let f = self.next().await?;
            if !f.event.is_empty() {
                return Some(f);
            }
        }
    }
}

fn json_of(data: &str) -> Value {
    serde_json::from_str(data).unwrap()
}

fn no_id_line(fr: &Frame) {
    assert!(
        fr.id.is_none() && !fr.raw.contains("id:"),
        "control frame carries an id: {:?}",
        fr.raw
    );
}

#[tokio::test]
async fn list_pages_by_cursor_in_list_order() {
    let (f, a, _b, _c) = setup().await;
    let mut ts = vec![];
    for _ in 0..5 {
        ts.push(turn(&f, json!({"owner": "alice"})).await);
    }
    // The oldest turn ends: it moves behind the live ones.
    ctl(
        &f,
        "activity_end_turn",
        json!({"turn_id": ts[0], "outcome": "completed"}),
    )
    .await;
    let mut seen: Vec<String> = vec![];
    let mut path = "/v1/activity/turns?limit=2".to_string();
    let mut pages = 0;
    loop {
        let (st, v) = get(&f, &a, &path).await;
        assert_eq!(st, 200);
        assert!(v["epoch"].is_string());
        pages += 1;
        seen.extend(
            v["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| i["id"].as_str().unwrap().to_string()),
        );
        match v["next_cursor"].as_str() {
            Some(c) => path = format!("/v1/activity/turns?limit=2&cursor={c}"),
            None => break,
        }
    }
    assert_eq!(pages, 3);
    let want: Vec<String> = [4, 3, 2, 1, 0].iter().map(|i| ts[*i].clone()).collect();
    assert_eq!(seen, want);
    let (st, v) = get(&f, &a, "/v1/activity/turns?cursor=%25%25").await;
    assert_eq!(
        (st, v["code"].as_str(), v["field"].as_str()),
        (400, Some("invalid_cursor"), Some("cursor"))
    );
    let (st, v) = get(&f, &a, "/v1/activity/turns?limit=500").await;
    assert_eq!((st, v["items"].as_array().map(Vec::len)), (200, Some(5)));
}

#[tokio::test]
async fn list_is_live_first_and_filtered() {
    let (f, a, _b, _c) = setup().await;
    let conv = "11111111-1111-4111-8111-111111111111";
    let t1 = turn(&f, json!({"owner": "alice", "conversation_id": conv})).await;
    let t2 = turn(&f, json!({"owner": "alice"})).await;
    let t3 = turn(&f, json!({"owner": "alice", "conversation_id": conv})).await;
    ctl(
        &f,
        "activity_end_turn",
        json!({"turn_id": t3, "outcome": "completed"}),
    )
    .await;

    let (st, v) = get(&f, &a, "/v1/activity/turns").await;
    assert_eq!(st, 200);
    let epoch = v["epoch"].as_str().unwrap();
    assert_eq!(epoch.len(), 16);
    assert!(epoch.chars().all(|c| c.is_ascii_hexdigit()));
    let ids: Vec<&str> = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap())
        .collect();
    // Live first (newest first), then the ended one.
    assert_eq!(ids, [t2.as_str(), t1.as_str(), t3.as_str()]);
    assert_eq!(v["items"][2]["status"], "ended");
    assert!(v["items"][2].get("state").is_none() && v["items"][2].get("turn_id").is_none());
    assert_eq!(v["items"][0]["user"]["username"], "alice");
    assert_eq!(v["items"][0]["user"]["integration"], false);
    assert!(v["items"][0]["user"]["id"].is_string() && v["items"][0].get("owner").is_none());
    assert!(v["next_cursor"].is_null());
    assert_eq!(v["items"][2]["outcome"], "completed");
    assert_eq!(v["items"][0]["level"], "detail");

    let (_, v) = get(&f, &a, &format!("/v1/activity/turns?conversation={conv}")).await;
    let ids: Vec<&str> = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, [t1.as_str(), t3.as_str()]);

    let (_, v) = get(&f, &a, "/v1/activity/turns?limit=1").await;
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
    assert_eq!(v["items"][0]["id"], t2);
    assert!(v["next_cursor"].is_string());

    for bad in ["0", "501"] {
        let (st, v) = get(&f, &a, &format!("/v1/activity/turns?limit={bad}")).await;
        assert_eq!(st, 400, "{bad}");
        assert_eq!(v["code"], "invalid_limit");
        assert_eq!(v["field"], "limit");
    }
    let (st, v) = get(&f, &a, "/v1/activity/turns?conversation=zzz").await;
    assert_eq!(st, 400);
    assert_eq!(v["code"], "invalid_conversation");
    assert_eq!(v["field"], "conversation");

    let (st, _) = read(
        client()
            .get(format!("{}/v1/activity/turns", f.admin_url))
            .send()
            .await
            .unwrap(),
    )
    .await;
    assert_eq!(st, 401);
}

#[tokio::test]
async fn get_returns_ordered_events_with_epoch_ids() {
    let (f, a, _b, _c) = setup().await;
    let t = turn(&f, json!({"owner": "alice", "model": "m-1"})).await;
    publish(
        &f,
        &t,
        json!({"kind": "model.started", "model_call": 1, "model": "m-1"}),
    )
    .await;
    publish(
        &f,
        &t,
        json!({"kind": "model.finished", "model_call": 1, "input_tokens": 100, "output_tokens": 7, "stop_reason": "tool_use"}),
    )
    .await;
    publish(
        &f,
        &t,
        json!({"kind": "tool.started", "call_id": "c1", "call_index": 1, "tool": "files__read"}),
    )
    .await;
    publish(
        &f,
        &t,
        json!({"kind": "tool.started", "call_id": "c2", "call_index": 2, "tool": "files__write"}),
    )
    .await;
    let (_, v) = get(&f, &a, &format!("/v1/activity/turns/{t}")).await;
    let s = &v["turn"];
    assert_eq!(s["open_tools"], 2);
    publish(
        &f,
        &t,
        json!({"kind": "tool.finished", "call_id": "c1", "call_index": 1, "tool": "files__read", "ok": true}),
    )
    .await;
    publish(
        &f,
        &t,
        json!({"kind": "approval.created", "approval": {"id": "a-1", "tool": "files__write", "status": "pending", "expires_at": "2030-01-01T00:00:00Z", "parked": false}}),
    )
    .await;

    let (st, v) = get(&f, &a, &format!("/v1/activity/turns/{t}")).await;
    assert_eq!(st, 200);
    let epoch = v["epoch"].as_str().unwrap();
    let evs = v["events"].as_array().unwrap();
    assert_eq!(evs.len(), 7); // turn.started + six
    let seqs: Vec<u64> = evs
        .iter()
        .map(|e| {
            let id = e["id"].as_str().unwrap();
            assert!(id.starts_with(&format!("{epoch}-")), "{id}");
            is_event_id(id).expect("id shape")
        })
        .collect();
    assert!(seqs.windows(2).all(|w| w[0] < w[1]), "{seqs:?}");
    assert_eq!(evs[0]["kind"], "turn.started");
    assert_eq!(evs[0]["turn"]["id"], t);
    // turn.started carries the summary as it was at creation; the GET summary is current.
    assert_eq!(evs[0]["turn"]["model_calls"], 0);
    assert_eq!(evs[0]["turn"]["open_tools"], 0);
    assert_eq!(evs[0]["turn"]["level"], "detail");
    assert_eq!(evs[1]["turn_id"], t);
    assert!(evs[1]["at"].as_str().unwrap().ends_with('Z'));
    let s = &v["turn"];
    assert_eq!(s["model_calls"], 1);
    assert_eq!(s["input_tokens"], 100);
    assert_eq!(s["output_tokens"], 7);
    assert_eq!(s["last_input_tokens"], 100);
    assert_eq!(s["open_tools"], 1);
    assert_eq!(s["pending_approvals"], 1);
    assert_eq!(s["dropped"], 0);
    assert_eq!(v["dropped"], 0);

    publish(
        &f,
        &t,
        json!({"kind": "approval.resolved", "approval": {"tool": "files__write", "status": "approved", "resolution": "channel"}}),
    )
    .await;
    let (_, v) = get(&f, &a, &format!("/v1/activity/turns/{t}")).await;
    assert_eq!(v["turn"]["pending_approvals"], 0);
}

#[tokio::test]
async fn non_owner_sees_no_approval_id_or_detail() {
    let (f, a, b, c) = setup().await;
    let t = turn(&f, json!({"owner": "alice"})).await;
    publish(
        &f,
        &t,
        json!({"kind": "tool.started", "call_id": "c1", "call_index": 1, "tool": "t",
               "rationale": "because", "arguments_json": "{\"x\":1}", "arguments_truncated": false}),
    )
    .await;
    publish(
        &f,
        &t,
        json!({"kind": "tool.finished", "call_id": "c1", "call_index": 1, "tool": "t", "ok": true,
               "result_text": "done", "result_truncated": false}),
    )
    .await;
    publish(
        &f,
        &t,
        json!({"kind": "approval.created", "approval": {"id": "ap-1", "tool": "t", "status": "pending", "expires_at": "2030-01-01T00:00:00Z", "parked": false}}),
    )
    .await;
    let path = format!("/v1/activity/turns/{t}");

    let (st, v) = get(&f, &a, &path).await;
    assert_eq!(st, 200);
    let text = v.to_string();
    for needle in [
        "ap-1",
        "arguments_json",
        "result_text",
        "rationale",
        "result_truncated",
        "arguments_truncated",
    ] {
        assert!(text.contains(needle), "owner lacks {needle}");
    }

    ctl(
        &f,
        "activity_set_level",
        json!({"turn_id": t, "user": "bob", "level": "status"}),
    )
    .await;
    let (st, v) = get(&f, &b, &path).await;
    assert_eq!(st, 200);
    assert_eq!(v["turn"]["level"], "status");
    let text = v.to_string();
    for needle in [
        "ap-1",
        "arguments_json",
        "result_text",
        "rationale",
        "result_truncated",
        "arguments_truncated",
    ] {
        assert!(!text.contains(needle), "status reader sees {needle}");
    }
    // Bob also lists it; Carol, ungranted, does not.
    let (_, l) = get(&f, &b, "/v1/activity/turns").await;
    assert_eq!(l["items"].as_array().unwrap().len(), 1);
    let (_, l) = get(&f, &c, "/v1/activity/turns").await;
    assert_eq!(l["items"].as_array().unwrap().len(), 0);
    let (st, v) = get(&f, &c, &path).await;
    assert_eq!(st, 404);
    assert_eq!(v["code"], "not_found");

    // A detail grant gets detail fields but still no approval id.
    ctl(
        &f,
        "activity_set_level",
        json!({"turn_id": t, "user": "bob", "level": "detail"}),
    )
    .await;
    let text = get(&f, &b, &path).await.1.to_string();
    assert!(text.contains("arguments_json") && text.contains("result_text"));
    assert!(!text.contains("ap-1"));
}

#[tokio::test]
async fn status_reader_gets_egress_denied_without_dest() {
    let (f, a, b, _c) = setup().await;
    let t = turn(&f, json!({"owner": "alice"})).await;
    publish(
        &f,
        &t,
        json!({"kind": "tool.finished", "call_id": "c1", "call_index": 1, "tool": "t", "ok": false,
               "egress_denied": {"count": 2, "items": [{"dest": "evil.example:443", "reason": "not_admitted", "source": "broker"}]}}),
    )
    .await;
    let path = format!("/v1/activity/turns/{t}");
    let owner = get(&f, &a, &path).await.1.to_string();
    assert!(owner.contains("evil.example:443"));
    ctl(
        &f,
        "activity_set_level",
        json!({"turn_id": t, "user": "bob", "level": "status"}),
    )
    .await;
    let text = get(&f, &b, &path).await.1.to_string();
    assert!(!text.contains("evil.example"), "status reader sees dest");
    assert!(text.contains("not_admitted") && text.contains("\"count\":2"));
}

#[tokio::test]
async fn invisible_equals_unknown() {
    let (f, _a, _b, c) = setup().await;
    let t = turn(&f, json!({"owner": "alice"})).await;
    let mut seen = vec![];
    for id in [
        "22222222-2222-4222-8222-222222222222".to_string(),
        t,
        "not-a-uuid".to_string(),
    ] {
        let r = client()
            .get(format!("{}/v1/activity/turns/{id}", f.admin_url))
            .bearer_auth(&c)
            .send()
            .await
            .unwrap();
        let st = r.status().as_u16();
        seen.push((st, r.text().await.unwrap()));
    }
    assert_eq!(seen[0].0, 404);
    assert!(seen.iter().all(|s| *s == seen[0]), "{seen:?}");
}

#[tokio::test]
async fn stream_snapshot_replay_reset_cases() {
    let (f, a, _b, _c) = setup().await;
    let t = turn(&f, json!({"owner": "alice"})).await;
    publish(
        &f,
        &t,
        json!({"kind": "model.started", "model_call": 1, "model": "m"}),
    )
    .await;
    publish(&f, &t, json!({"kind": "model.finished", "model_call": 1})).await;
    publish(
        &f,
        &t,
        json!({"kind": "tool.started", "call_id": "c1", "call_index": 1, "tool": "t"}),
    )
    .await;
    let (_, l) = get(&f, &a, "/v1/activity/turns").await;
    let epoch = l["epoch"].as_str().unwrap().to_string();

    // No header: snapshot only.
    let mut s = Sse::open(&f, &a, None, None).await.unwrap();
    let fr = s.next().await.unwrap();
    assert_eq!(fr.event, "snapshot");
    // A snapshot carries the id of the position it reflects: the newest stored event.
    assert_eq!(fr.id.as_deref(), Some(format!("{epoch}-4").as_str()));
    let d = json_of(&fr.data);
    assert_eq!(d["epoch"], epoch);
    assert_eq!(d["items"][0]["id"], t);
    // A live event follows with an id: line.
    publish(
        &f,
        &t,
        json!({"kind": "model.started", "model_call": 2, "model": "m"}),
    )
    .await;
    let fr = s.next_event().await.unwrap();
    assert_eq!(fr.event, "model.started");
    assert_eq!(fr.id.as_deref(), Some(format!("{epoch}-5").as_str()));
    assert_eq!(json_of(&fr.data)["id"], format!("{epoch}-5"));
    drop(s);

    // Current epoch, seq 2: only the newer events replay, then live.
    let mut s = Sse::open(&f, &a, None, Some(&format!("{epoch}-2")))
        .await
        .unwrap();
    for want in [3, 4, 5] {
        let fr = s.next_event().await.unwrap();
        assert_ne!(fr.event, "snapshot");
        assert_eq!(fr.id.as_deref(), Some(format!("{epoch}-{want}").as_str()));
    }
    publish(&f, &t, json!({"kind": "model.finished", "model_call": 2})).await;
    let fr = s.next_event().await.unwrap();
    assert_eq!(fr.id.as_deref(), Some(format!("{epoch}-6").as_str()));
    drop(s);

    // Other epoch, junk, above newest: `reset {reason}` (no id) and a snapshot (with its id).
    for (hdr, reason) in [
        ("0123456789abcdef-1".to_string(), "restart"),
        ("junk".to_string(), "unknown_id"),
        (format!("{epoch}-999"), "unknown_id"),
    ] {
        let mut s = Sse::open(&f, &a, None, Some(&hdr)).await.unwrap();
        let r = s.next_event().await.unwrap();
        assert_eq!(r.event, "reset", "{hdr}");
        no_id_line(&r);
        assert_eq!(json_of(&r.data)["reason"], reason, "{hdr}");
        let sn = s.next_event().await.unwrap();
        assert_eq!(sn.event, "snapshot");
        assert_eq!(
            sn.id.as_deref(),
            Some(format!("{epoch}-6").as_str()),
            "{hdr}"
        );
    }

    // After shrinking the buffer, an old id is expired; a recent one still replays.
    ctl(&f, "activity_set_buffer", json!({"max": 1})).await;
    let mut s = Sse::open(&f, &a, None, Some(&format!("{epoch}-1")))
        .await
        .unwrap();
    let r = s.next_event().await.unwrap();
    assert_eq!(r.event, "reset");
    assert_eq!(json_of(&r.data)["reason"], "expired");
    assert_eq!(s.next_event().await.unwrap().event, "snapshot");
    drop(s);
    let mut s = Sse::open(&f, &a, None, Some(&format!("{epoch}-5")))
        .await
        .unwrap();
    let fr = s.next_event().await.unwrap();
    assert_eq!(fr.id.as_deref(), Some(format!("{epoch}-6").as_str()));
    drop(s);

    // The GET feed stays complete.
    let (_, v) = get(&f, &a, &format!("/v1/activity/turns/{t}")).await;
    assert_eq!(v["events"].as_array().unwrap().len(), 6);

    // `turn` limits the snapshot; unknown or invisible turn gives empty items.
    let mut s = Sse::open(&f, &a, Some(&t), None).await.unwrap();
    assert_eq!(
        json_of(&s.next_event().await.unwrap().data)["items"]
            .as_array()
            .unwrap()
            .len(),
        1
    );
    drop(s);
    for other in ["33333333-3333-4333-8333-333333333333", "nope"] {
        let mut s = Sse::open(&f, &a, Some(other), None).await.unwrap();
        let fr = s.next_event().await.unwrap();
        assert_eq!(fr.event, "snapshot");
        assert_eq!(json_of(&fr.data)["items"].as_array().unwrap().len(), 0);
    }
}

#[tokio::test]
async fn stream_cap_disabled_and_expiry() {
    let (f, a, _b, _c) = setup().await;
    ctl(&f, "activity_set_stream_cap", json!({"cap": 0})).await;
    let r = Sse::open(&f, &a, None, None).await.err().unwrap();
    let (st, v) = read(r).await;
    assert_eq!(st, 429);
    assert_eq!(v["code"], "too_many_streams");
    ctl(&f, "activity_set_stream_cap", json!({"cap": 4})).await;

    // Disabled answers 404 before auth.
    ctl(&f, "activity_set_disabled", json!({"disabled": true})).await;
    for path in [
        "/v1/activity/events",
        "/v1/activity/turns",
        "/v1/activity/turns/x",
    ] {
        let (st, v) = read(
            client()
                .get(format!("{}{path}", f.admin_url))
                .send()
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(st, 404, "{path}");
        assert_eq!(v["code"], "activity_disabled");
    }
    ctl(&f, "activity_set_disabled", json!({"disabled": false})).await;

    // Token expiry at a keepalive.
    ctl(&f, "set_keepalive", json!({"ms": 50})).await;
    let mut s = Sse::open(&f, &a, None, None).await.unwrap();
    assert_eq!(s.next_event().await.unwrap().event, "snapshot");
    assert_eq!(ctl_get(&f, "activity_stream_count").await, 1);
    assert_eq!(ctl_get(&f, "stream_count").await, 0);
    assert_eq!(ctl_get(&f, "stream_requests").await, 0);
    ctl(&f, "expire_token", json!({"token": a})).await;
    let fr = s.next_event().await.unwrap();
    assert_eq!(fr.event, "session_expired");
    no_id_line(&fr);
    assert_eq!(json_of(&fr.data), json!({}));
    assert!(s.next().await.is_none(), "stream closes");
    eventually("count back to 0", || async {
        ctl_get(&f, "activity_stream_count").await == 0
    })
    .await;
    // cap-refused + disabled + the one open (+ the unauthenticated disabled ones) were requests.
    assert!(ctl_get(&f, "activity_stream_requests").await >= 3);
}

#[tokio::test]
async fn drop_and_evict_events() {
    let (f, a, _b, _c) = setup().await;
    let t = turn(&f, json!({"owner": "alice"})).await;
    publish(
        &f,
        &t,
        json!({"kind": "tool.started", "call_id": "c1", "call_index": 1, "tool": "t",
               "rationale": "r", "arguments_json": "{}", "arguments_truncated": false}),
    )
    .await;
    let mut s = Sse::open(&f, &a, None, None).await.unwrap();
    assert_eq!(s.next_event().await.unwrap().event, "snapshot");

    ctl(&f, "activity_drop", json!({"turn_id": t})).await;
    let fr = s.next_event().await.unwrap();
    assert_eq!(fr.event, "turn.dropped");
    // A notice carries the seq of the newest stored event when it was published.
    assert!(fr.id.as_deref().and_then(is_event_id).is_some(), "{fr:?}");
    let d = json_of(&fr.data);
    assert_eq!(d["turn_id"], t);
    assert_eq!(d["count"], 1);
    let (_, v) = get(&f, &a, &format!("/v1/activity/turns/{t}")).await;
    let text = v.to_string();
    assert!(
        !text.contains("arguments_json") && !text.contains("rationale"),
        "{text}"
    );
    assert_eq!(v["dropped"], 1);
    assert_eq!(v["turn"]["dropped"], 1);

    ctl(&f, "activity_evict", json!({"turn_id": t})).await;
    let fr = s.next_event().await.unwrap();
    assert_eq!(fr.event, "turn.evicted");
    assert!(fr.id.as_deref().and_then(is_event_id).is_some(), "{fr:?}");
    assert_eq!(json_of(&fr.data)["turn_id"], t);
    let (st, v) = get(&f, &a, &format!("/v1/activity/turns/{t}")).await;
    assert_eq!(st, 404);
    assert_eq!(v["code"], "not_found");
}

#[tokio::test]
async fn set_epoch_closes_streams_and_rewrites_ids() {
    let (f, a, _b, _c) = setup().await;
    let t = turn(&f, json!({"owner": "alice"})).await;
    publish(
        &f,
        &t,
        json!({"kind": "model.started", "model_call": 1, "model": "m"}),
    )
    .await;
    let (_, v) = get(&f, &a, &format!("/v1/activity/turns/{t}")).await;
    let old = v["epoch"].as_str().unwrap().to_string();
    let old_ids: Vec<u64> = v["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| is_event_id(e["id"].as_str().unwrap()).unwrap())
        .collect();

    let mut s = Sse::open(&f, &a, None, None).await.unwrap();
    assert_eq!(s.next_event().await.unwrap().event, "snapshot");
    ctl(&f, "activity_set_epoch", json!({})).await;
    assert!(s.next_event().await.is_none(), "open streams are closed");
    eventually("streams gone", || async {
        ctl_get(&f, "activity_stream_count").await == 0
    })
    .await;

    let (_, v) = get(&f, &a, &format!("/v1/activity/turns/{t}")).await;
    let new = v["epoch"].as_str().unwrap().to_string();
    assert_ne!(old, new);
    let ids: Vec<&str> = v["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["id"].as_str().unwrap())
        .collect();
    for (id, seq) in ids.iter().zip(&old_ids) {
        assert_eq!(*id, format!("{new}-{seq}"));
    }
    // The old epoch's id is now a different-epoch reset.
    let mut s = Sse::open(&f, &a, None, Some(&format!("{old}-1")))
        .await
        .unwrap();
    let r = s.next_event().await.unwrap();
    assert_eq!(r.event, "reset");
    assert_eq!(json_of(&r.data)["reason"], "restart");
}

#[tokio::test]
async fn raw_data_is_sent_verbatim_on_the_stream() {
    let (f, a, _b, _c) = setup().await;
    let t = turn(&f, json!({"owner": "alice"})).await;
    let mut s = Sse::open(&f, &a, None, None).await.unwrap();
    assert_eq!(s.next_event().await.unwrap().event, "snapshot");
    ctl(
        &f,
        "activity_publish",
        json!({"turn_id": t, "event": {"kind": "model.started", "model_call": 1, "model": "m"}, "raw_data": "not json"}),
    )
    .await;
    let fr = s.next_event().await.unwrap();
    assert_eq!(fr.event, "model.started");
    assert_eq!(fr.data, "not json");
    assert!(fr.id.is_some());
}

#[tokio::test]
async fn conversation_kind_and_unowned_turns() {
    let (f, a, _b, _c) = setup().await;
    let t = turn(&f, json!({"owner": "alice", "conversation_kind": "group"})).await;
    let (_, v) = get(&f, &a, &format!("/v1/activity/turns/{t}")).await;
    assert_eq!(v["turn"]["conversation_kind"], "group");
    assert_eq!(v["events"][0]["turn"]["conversation_kind"], "group");
    let t2 = turn(&f, json!({"owner": "alice"})).await;
    let (_, v) = get(&f, &a, &format!("/v1/activity/turns/{t2}")).await;
    assert_eq!(v["turn"]["conversation_kind"], "unknown");
    let (st, _) = ctl_raw(
        &f,
        "activity_create_turn",
        json!({"owner": "alice", "conversation_kind": "dm"}),
    )
    .await;
    assert_eq!(st, 400);

    // owner: null is an unowned turn: invisible until a level is granted.
    let t3 = turn(&f, json!({"owner": null})).await;
    let (st, _) = get(&f, &a, &format!("/v1/activity/turns/{t3}")).await;
    assert_eq!(st, 404);
    ctl(
        &f,
        "activity_set_level",
        json!({"turn_id": t3, "user": "alice", "level": "status"}),
    )
    .await;
    let (st, v) = get(&f, &a, &format!("/v1/activity/turns/{t3}")).await;
    assert_eq!(st, 200);
    assert!(v["turn"]["user"].is_null());
}

#[tokio::test]
async fn run_events_are_tagged_with_the_runs_own_id() {
    let (f, a, _b, _c) = setup().await;
    let t = turn(&f, json!({"owner": "alice"})).await;
    let rid = "00000000-0000-4000-8000-000000000001";
    let other = "00000000-0000-4000-8000-000000000002";
    // The fake tags run.started with the run's own id whatever the caller sent (as core's tap does).
    publish(
        &f,
        &t,
        json!({"kind": "run.started", "run": {"id": rid, "profile": "p", "mode": "background"}, "parent_run_id": null}),
    )
    .await;
    publish(
        &f,
        &t,
        json!({"kind": "run.started", "run_id": other, "run": {"id": rid, "profile": "p", "mode": "background"}, "parent_run_id": null}),
    )
    .await;
    publish(
        &f,
        &t,
        json!({"kind": "model.started", "model_call": 1, "model": "m", "run_id": rid}),
    )
    .await;
    publish(
        &f,
        &t,
        json!({"kind": "run.ended", "run_id": rid, "status": "completed"}),
    )
    .await;
    let (_, v) = get(&f, &a, &format!("/v1/activity/turns/{t}")).await;
    let ev = v["events"].as_array().unwrap();
    let of = |k: &str| -> Vec<&Value> { ev.iter().filter(|e| e["kind"] == k).collect() };
    for e in of("run.started") {
        assert_eq!(e["run_id"], rid);
        assert_eq!(e["run"]["id"], rid);
        assert!(e["parent_run_id"].is_null());
    }
    assert_eq!(of("run.started").len(), 2);
    assert_eq!(of("run.ended")[0]["run_id"], rid);
}

#[tokio::test]
async fn ended_turn_accepts_only_late_task_approval_and_open_tool_events() {
    let (f, a, _b, _c) = setup().await;
    let t = turn(&f, json!({"owner": "alice"})).await;
    publish(
        &f,
        &t,
        json!({"kind": "tool.started", "call_id": "c1", "call_index": 1, "tool": "t"}),
    )
    .await;
    publish(
        &f,
        &t,
        json!({"kind": "approval.created", "approval": {"id": "a1", "tool": "t", "status": "pending"}}),
    )
    .await;
    ctl(
        &f,
        "activity_end_turn",
        json!({"turn_id": t, "outcome": "completed"}),
    )
    .await;
    let late = |ev: Value| {
        let f = &f;
        let t = &t;
        async move {
            ctl_raw(f, "activity_publish", json!({"turn_id": t, "event": ev}))
                .await
                .0
        }
    };
    // Dropped kinds.
    assert_eq!(
        late(json!({"kind": "model.started", "model_call": 1, "model": "m"})).await,
        409
    );
    assert_eq!(
        late(json!({"kind": "tool.started", "call_id": "c9", "call_index": 9, "tool": "t"})).await,
        409
    );
    // tool.finished for a call that was never open is dropped.
    assert_eq!(
        late(json!({"kind": "tool.finished", "call_id": "c9", "call_index": 9, "tool": "t", "ok": true})).await,
        409
    );
    // Accepted kinds.
    assert_eq!(
        late(json!({"kind": "tool.finished", "call_id": "c1", "call_index": 1, "tool": "t", "ok": true})).await,
        200
    );
    assert_eq!(
        late(json!({"kind": "approval.resolved", "approval": {"id": "a1", "tool": "t", "status": "approved"}}))
            .await,
        200
    );
    assert_eq!(
        late(json!({"kind": "task.settled", "task_id": "k1", "outcome": "succeeded"})).await,
        200
    );
    let (_, v) = get(&f, &a, &format!("/v1/activity/turns/{t}")).await;
    let kinds: Vec<&str> = v["events"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        [
            "turn.started",
            "tool.started",
            "approval.created",
            "turn.ended",
            "tool.finished",
            "approval.resolved",
            "task.settled"
        ]
    );
    assert_eq!(v["turn"]["status"], "ended");
}

#[tokio::test]
async fn forced_reset_sends_reset_and_a_fresh_snapshot_and_stays_open() {
    let (f, a, _b, _c) = setup().await;
    let t = turn(&f, json!({"owner": "alice"})).await;
    let mut s = Sse::open(&f, &a, None, None).await.unwrap();
    assert_eq!(s.next_event().await.unwrap().event, "snapshot");
    ctl(&f, "activity_emit_reset", json!({"reason": "expired"})).await;
    let r = s.next_event().await.unwrap();
    assert_eq!(r.event, "reset");
    no_id_line(&r);
    assert_eq!(json_of(&r.data)["reason"], "expired");
    let sn = s.next_event().await.unwrap();
    assert_eq!(sn.event, "snapshot");
    assert!(sn.id.as_deref().and_then(is_event_id).is_some());
    publish(
        &f,
        &t,
        json!({"kind": "model.started", "model_call": 1, "model": "m"}),
    )
    .await;
    assert_eq!(s.next_event().await.unwrap().event, "model.started");
}

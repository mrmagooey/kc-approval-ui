//! Log canary: over a full flow (login, list, get, decide, events, logout, upstream errors) with
//! every log level captured, the password, tokens, session id and argument text never appear.

mod common;

use std::io::Write;
use std::sync::{Arc, Mutex};

use common::*;
use serde_json::json;
use tracing_subscriber::fmt::MakeWriter;

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);

impl Write for Capture {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> MakeWriter<'a> for Capture {
    type Writer = Capture;
    fn make_writer(&'a self) -> Capture {
        self.clone()
    }
}

const PASSWORD: &str = "CANARY-PASSWORD-9d41c7";
const ARGUMENT: &str = "CANARY-ARGUMENT-5b0e2a";
const ACT_TOOL: &str = "CANARY-ACT-TOOL-71e2";
const ACT_ARGS: &str = "CANARY-ACT-ARGS-0b94";
const ACT_RESULT: &str = "CANARY-ACT-RESULT-c3d8";
const ACT_QUERY: &str = "CANARY-ACT-QUERY-52fa";
const TOOLS_DESC: &str = "CANARY-TOOLS-DESC-8e31";
const TOOLS_SCHEMA: &str = "CANARY-TOOLS-SCHEMA-4d7a";
const TOOLS_WARN: &str = "CANARY-TOOLS-WARN-6b02";
const ERROR_BODY: &str = "CANARY-UPSTREAM-ERROR-3c8f";

#[tokio::test]
async fn secrets_and_arguments_never_reach_the_logs() {
    let cap = Capture::default();
    tracing::subscriber::set_global_default(
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_ansi(false)
            .with_writer(cap.clone())
            .finish(),
    )
    .expect("this binary installs the only subscriber");

    let e = env(Opts::default()).await;
    e.add_user("alice", PASSWORD).await;
    let (cookie, id) = e.login("alice", PASSWORD).await;
    let token = e
        .state
        .sessions
        .get(&id)
        .unwrap()
        .token
        .expose()
        .to_string();
    let (appr, sha) = e
        .approval("alice", "send_email", json!({"body": ARGUMENT}))
        .await;
    let (other, other_sha) = e
        .approval("alice", "send_email", json!({"body": ARGUMENT}))
        .await;

    assert_eq!(
        e.get(
            "/api/approvals?status=pending&limit=77&token=CANARY-QUERY-8a1d",
            &cookie
        )
        .send()
        .await
        .unwrap()
        .status(),
        200
    );
    let r = e
        .get(&format!("/api/approvals/{appr}"), &cookie)
        .send()
        .await
        .unwrap();
    assert!(
        r.text().await.unwrap().contains(ARGUMENT),
        "the browser does get the arguments"
    );
    let r = e
        .post(&format!("/api/approvals/{appr}/decision"), &cookie)
        .json(&json!({"decision": "approve", "arguments_sha256": sha}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);

    // Error paths: an upstream error body and a refused decision.
    e.ctl("fail_next", json!({"path": "/v1/approvals", "status": 500, "body": {"code": "x", "message": ERROR_BODY, "token": token}})).await;
    assert_eq!(
        e.get("/api/approvals", &cookie)
            .send()
            .await
            .unwrap()
            .status(),
        500
    );
    let r = e
        .post(&format!("/api/approvals/{other}/decision"), &cookie)
        .json(&json!({"decision": "deny", "arguments_sha256": format!("{other_sha}0")}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 409);
    let bad = e
        .http
        .post(e.url("/auth/login"))
        .header("origin", &e.origin)
        .json(&json!({"username": "alice", "password": format!("{PASSWORD}-wrong")}))
        .send()
        .await
        .unwrap();
    assert_eq!(bad.status(), 401);

    // The event stream, live events and the polling path.
    let mut tab = e.tab(&cookie).await;
    tab.expect("snapshot").await;
    e.approval("alice", "t", json!({"body": ARGUMENT})).await;
    tab.expect("approval.created").await;
    e.ctl("emit_reset", json!({})).await;
    tab.until("reset").await;
    tab.until("snapshot").await;
    // Polling really runs: the hub reports its mode in the snapshot.
    e.ctl("set_stream_cap", json!({"cap": 0})).await;
    e.ctl("approvals_drop_streams", json!({})).await;
    let mut mode = String::new();
    while mode != "polling" {
        mode = tab.until("snapshot").await["mode"]
            .as_str()
            .unwrap()
            .to_string();
    }
    drop(tab);

    // The activity view: tool name, arguments and result are canaries, and so are query values.
    let turn = e
        .ctl("activity_create_turn", json!({"owner": "alice"}))
        .await["turn_id"]
        .as_str()
        .unwrap()
        .to_string();
    e.ctl(
        "activity_publish",
        json!({"turn_id": turn, "event": {
            "kind": "tool.finished", "call_id": "c1", "call_index": 1, "tool": ACT_TOOL, "ok": true,
            "arguments_json": ACT_ARGS, "result_text": ACT_RESULT}}),
    )
    .await;
    let r = e
        .get(
            &format!("/api/activity/turns?evil={ACT_QUERY}&limit=5"),
            &cookie,
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let r = e
        .get(&format!("/api/activity/turns/{turn}"), &cookie)
        .send()
        .await
        .unwrap();
    let text = r.text().await.unwrap();
    assert!(text.contains(ACT_RESULT) && text.contains(ACT_TOOL));
    let r = e
        .get(
            &format!("/api/activity/events?turn={turn}&evil={ACT_QUERY}"),
            &cookie,
        )
        .header("accept", "text/event-stream")
        .send()
        .await
        .unwrap();
    let mut atab = Sse::new(r);
    atab.expect("snapshot").await;
    e.ctl(
        "activity_publish",
        json!({"turn_id": turn, "event": {
            "kind": "tool.finished", "call_id": "c2", "call_index": 2, "tool": ACT_TOOL, "ok": true,
            "arguments_json": ACT_ARGS, "result_text": ACT_RESULT}}),
    )
    .await;
    atab.expect("tool.finished").await;
    drop(atab);

    // The tools page: a full create, edit, re-pin and delete flow with canaries in a description,
    // a schema property name and (through the fake's warning) a warning text.
    let tools_cookie = {
        e.add_user_with("tooler", PASSWORD, json!({"tools_grant": "admin"}))
            .await;
        e.login("tooler", PASSWORD).await.0
    };
    let digest = "a".repeat(64);
    let tool = |desc: &str| {
        json!({
            "name": "canary_tool",
            "image": format!("registry.invalid/canary@sha256:{digest}"),
            "description": desc,
            "args_json_schema": {"type": "object", "properties": {TOOLS_SCHEMA: {"type": "string", "description": TOOLS_WARN}}},
            "credentials": [],
            "timeout_seconds": 30,
            "needs_workspace": false,
            "requires_approval": true,
            "parallel_safe": true,
        })
    };
    let r = e
        .put("/api/tools/canary_tool", &tools_cookie)
        .json(&json!({"manifest": tool(TOOLS_DESC), "etag": null}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let created: serde_json::Value = r.json().await.unwrap();
    assert_eq!(created["warnings"].as_array().unwrap().len(), 1);
    let warning = created["warnings"][0].as_str().unwrap().to_string();
    let etag1 = created["etag"].as_str().unwrap().to_string();
    let r = e
        .put("/api/tools/canary_tool", &tools_cookie)
        .json(&json!({"manifest": tool(&format!("{TOOLS_DESC} edited")), "etag": etag1}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let etag2 = r.json::<serde_json::Value>().await.unwrap()["etag"]
        .as_str()
        .unwrap()
        .to_string();
    let r = e
        .get("/api/tools?evil=CANARY-TOOLS-QUERY-1f0c", &tools_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    let r = e
        .get("/api/tools/canary_tool", &tools_cookie)
        .send()
        .await
        .unwrap();
    let repinned = r.json::<serde_json::Value>().await.unwrap();
    assert_eq!(repinned["etag"], etag2);
    let r = e
        .delete(
            &format!("/api/tools/canary_tool?etag={etag2}"),
            &tools_cookie,
        )
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);

    assert_eq!(
        e.post("/auth/logout", &cookie)
            .send()
            .await
            .unwrap()
            .status(),
        204
    );
    e.wait_count("logout_count", 1).await;

    let logs = String::from_utf8_lossy(&cap.0.lock().unwrap()).to_string();
    assert!(logs.len() > 500, "the capture works ({} bytes)", logs.len());
    for (what, secret) in [
        ("password", PASSWORD),
        ("argument", ARGUMENT),
        ("upstream error body", ERROR_BODY),
        ("token", token.as_str()),
        ("session id", id.as_str()),
        ("arguments digest", sha.as_str()),
        ("activity tool name", ACT_TOOL),
        ("activity arguments", ACT_ARGS),
        ("activity result", ACT_RESULT),
        ("activity query value", ACT_QUERY),
        ("tools description", TOOLS_DESC),
        ("tools schema property", TOOLS_SCHEMA),
        ("tools warning", TOOLS_WARN),
        ("tools query value", "CANARY-TOOLS-QUERY-1f0c"),
        ("tools warning text", warning.as_str()),
        ("tools etag", etag1.as_str()),
        ("tools etag", etag2.as_str()),
    ] {
        assert!(!logs.contains(secret), "the {what} appears in the logs");
    }
    assert!(!logs.contains("limit=77"), "query strings are not logged");
    assert!(
        !logs.contains("CANARY-QUERY-8a1d"),
        "query strings are not logged"
    );
    // The access log: method, path, status and latency, one INFO line per request.
    for line in [
        "method=GET path=/api/approvals status=200",
        "method=POST path=/auth/login status=204",
        "method=GET path=/api/events status=200",
        "method=GET path=/api/activity/turns status=200",
        "method=GET path=/api/activity/events status=200",
        "method=POST path=/auth/logout status=204",
        "method=PUT path=/api/tools/canary_tool status=201",
        "method=PUT path=/api/tools/canary_tool status=200",
        "method=GET path=/api/tools status=200",
        "method=GET path=/api/tools/canary_tool status=200",
        "method=DELETE path=/api/tools/canary_tool status=204",
    ] {
        assert!(logs.contains(line), "missing access line: {line}");
    }
    let access = logs
        .lines()
        .find(|l| l.contains("path=/api/approvals status=200"))
        .unwrap();
    assert!(
        access.contains(" INFO ") && access.contains("ms="),
        "{access}"
    );
    assert!(!access.to_ascii_lowercase().contains("cookie"));
}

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
        e.get("/api/approvals?state=pending&limit=77", &cookie)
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
    drop(tab);
    e.ctl("set_stream_cap", json!({"cap": 0})).await;
    e.ctl("emit_reset", json!({})).await;
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;

    assert_eq!(
        e.post("/auth/logout", &cookie)
            .send()
            .await
            .unwrap()
            .status(),
        204
    );
    e.wait_count("logout_count", 1).await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    let logs = String::from_utf8_lossy(&cap.0.lock().unwrap()).to_string();
    assert!(logs.len() > 500, "the capture works ({} bytes)", logs.len());
    for (what, secret) in [
        ("password", PASSWORD),
        ("argument", ARGUMENT),
        ("upstream error body", ERROR_BODY),
        ("token", token.as_str()),
        ("session id", id.as_str()),
        ("arguments digest", sha.as_str()),
    ] {
        assert!(!logs.contains(secret), "the {what} appears in the logs");
    }
    assert!(!logs.contains("limit=77"), "query strings are not logged");
}

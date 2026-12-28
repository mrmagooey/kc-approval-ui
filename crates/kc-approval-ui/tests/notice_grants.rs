//! The notice grants BFF routes against `kca-fake`: the pass-through of the list, the empty `204` of the deletes, the
//! capability rule applied before any upstream call, the same-origin rule, error passthrough, a `401` ending the session,
//! an older core's `404` and `405`, and the logs.

mod common;

use std::io::Write;
use std::sync::{Arc, Mutex, OnceLock};

use common::*;
use serde_json::{json, Value};
use tracing_subscriber::fmt::MakeWriter;

const FUTURE: &str = "2099-01-01T00:00:00.000Z";

fn grant(cap: &str) -> Value {
    json!({"capability": cap, "channel_instance": "sig", "conversation_ref": format!("ref-{cap}"), "expires_at": FUTURE})
}

async fn user(e: &Env, name: &str) -> String {
    e.add_user(name, "pw").await;
    e.login(name, "pw").await.0
}

async fn seed(e: &Env, user: &str, grants: Vec<Value>) {
    e.ctl(
        "notice_grants_seed",
        json!({"user": user, "grants": grants}),
    )
    .await;
}

async fn stats(e: &Env) -> Value {
    e.http
        .get(format!("{}/control/notice_grants_stats", e.fake.control))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

async fn list(e: &Env, cookie: &str, path: &str) -> (u16, Value) {
    let r = e.get(path, cookie).send().await.unwrap();
    (r.status().as_u16(), r.json().await.unwrap_or_default())
}

fn caps(page: &Value) -> Vec<String> {
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["capability"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn list_passes_core_through() {
    let e = env(Opts::default()).await;
    let c = user(&e, "alice").await;
    seed(
        &e,
        "alice",
        vec![grant("beta"), grant("alpha"), json!({"capability": "gone", "channel_instance": "s", "conversation_ref": "r", "expires_at": "2001-01-01T00:00:00.000Z"})],
    )
    .await;
    let (st, page) = list(&e, &c, "/api/notice-grants?limit=1&cursor=zzz&evil=1").await;
    assert_eq!(st, 200, "{page}");
    // No query reaches core, so the whole (active) list comes back.
    assert_eq!(caps(&page), ["alpha", "beta"]);
    assert_eq!(page["next_cursor"], Value::Null);
    let item = page["items"][0].as_object().unwrap();
    let mut keys: Vec<&str> = item.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(
        keys,
        [
            "capability",
            "channel_instance",
            "conversation_ref",
            "created_at",
            "expires_at"
        ]
    );
    let s = stats(&e).await;
    assert_eq!(s["list"], 1);
    assert_eq!(s["last_query"], "");
}

#[tokio::test]
async fn delete_one_is_204_and_the_row_is_gone() {
    let e = env(Opts::default()).await;
    let c = user(&e, "alice").await;
    seed(&e, "alice", vec![grant("alpha"), grant("beta")]).await;
    let r = e
        .delete("/api/notice-grants/alpha", &c)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
    assert!(r.headers().get("content-type").is_none());
    assert!(r.bytes().await.unwrap().is_empty());
    assert_eq!(caps(&list(&e, &c, "/api/notice-grants").await.1), ["beta"]);
    // A row that is already gone is a 204 too.
    let r = e
        .delete("/api/notice-grants/alpha", &c)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
}

#[tokio::test]
async fn delete_all_is_204() {
    let e = env(Opts::default()).await;
    let c = user(&e, "alice").await;
    seed(&e, "alice", vec![grant("alpha"), grant("beta")]).await;
    let r = e.delete("/api/notice-grants", &c).send().await.unwrap();
    assert_eq!(r.status(), 204);
    assert!(r.headers().get("content-type").is_none());
    assert!(r.bytes().await.unwrap().is_empty());
    assert!(caps(&list(&e, &c, "/api/notice-grants").await.1).is_empty());
    assert_eq!(stats(&e).await["delete_all"], 1);
}

#[tokio::test]
async fn the_capability_is_lowercased_and_validated_without_an_upstream_call() {
    let e = env(Opts::default()).await;
    let c = user(&e, "alice").await;
    seed(&e, "alice", vec![grant("scanner")]).await;
    let r = e
        .delete("/api/notice-grants/Scanner", &c)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
    let s = stats(&e).await;
    assert_eq!(
        (s["delete_one"].as_u64(), s["last_deleted"].as_str()),
        (Some(1), Some("scanner"))
    );
    assert!(caps(&list(&e, &c, "/api/notice-grants").await.1).is_empty());

    let long = "a".repeat(62);
    for seg in [
        "__x",
        long.as_str(),
        "x.y",
        "x%2fy",
        "caf%C3%A9",
        "scanner%E2%84%AA",
        "%E2%84%AA",
        "_x",
        "x_",
    ] {
        let r = e
            .delete(&format!("/api/notice-grants/{seg}"), &c)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 400, "{seg}");
        let v: Value = r.json().await.unwrap();
        assert_eq!(v["code"], "invalid_capability", "{seg}");
        assert_eq!(v["field"], "capability", "{seg}");
        assert_eq!(
            v["message"], "`capability` is not a capability name",
            "{seg}"
        );
    }
    assert_eq!(
        stats(&e).await["delete_one"],
        1,
        "nothing else reached core"
    );
}

#[tokio::test]
async fn both_deletes_need_a_same_origin_post() {
    let e = env(Opts::default()).await;
    let c = user(&e, "alice").await;
    seed(&e, "alice", vec![grant("alpha")]).await;
    for path in ["/api/notice-grants/alpha", "/api/notice-grants"] {
        let mk = || e.http.delete(e.url(path)).header("cookie", &c);
        let variants = [
            mk(),
            mk().header("origin", "null"),
            mk().header("origin", "http://evil.example"),
            mk().header("origin", &e.origin)
                .header("sec-fetch-site", "cross-site"),
            mk().header("origin", &e.origin)
                .header("origin", "http://evil.example"),
        ];
        for r in variants {
            let r = r.send().await.unwrap();
            assert_eq!(r.status(), 403, "{path}");
            let v: Value = r.json().await.unwrap();
            assert_eq!(v["code"], "origin_mismatch", "{path}");
        }
    }
    let s = stats(&e).await;
    assert_eq!(
        (s["delete_one"].as_u64(), s["delete_all"].as_u64()),
        (Some(0), Some(0))
    );
    assert_eq!(caps(&list(&e, &c, "/api/notice-grants").await.1), ["alpha"]);
    // The right Origin passes.
    let r = e
        .http
        .delete(e.url("/api/notice-grants/alpha"))
        .header("cookie", &c)
        .header("origin", &e.origin)
        .header("sec-fetch-site", "same-origin")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
}

#[tokio::test]
async fn a_cancelled_body_or_query_on_a_delete_is_not_forwarded() {
    let e = env(Opts::default()).await;
    let c = user(&e, "alice").await;
    seed(&e, "alice", vec![grant("alpha"), grant("beta")]).await;
    let r = e
        .delete("/api/notice-grants/alpha?x=1&y=2", &c)
        .json(&json!({"capability": "beta", "all": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
    let s = stats(&e).await;
    assert_eq!(
        (s["last_query"].as_str(), s["last_body_len"].as_u64()),
        (Some(""), Some(0))
    );
    let r = e
        .delete("/api/notice-grants?x=1", &c)
        .json(&json!({"only": "alpha"}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
    let s = stats(&e).await;
    assert_eq!(
        (s["last_query"].as_str(), s["last_body_len"].as_u64()),
        (Some(""), Some(0))
    );
}

#[tokio::test]
async fn core_errors_pass_the_whitelist() {
    let e = env(Opts::default()).await;
    let c = user(&e, "alice").await;
    for status in [500u16, 403, 400] {
        e.ctl("notice_grants_fail", json!({"n": 1, "status": status}))
            .await;
        let r = e
            .delete("/api/notice-grants/alpha", &c)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), status);
        let v: Value = r.json().await.unwrap();
        assert_eq!(v["code"], "injected");
        let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["code", "message"], "{status}");
    }
    // Extra and non-string members of a core error body never reach the browser.
    let stub = stub(|| async {
        use axum::response::IntoResponse;
        (
            axum::http::StatusCode::FORBIDDEN,
            [("content-type", "application/json")],
            r#"{"code":"approvals_key_required","message":"m","field":"capability","token":"SECRET-1","detail":{"a":1}}"#,
        )
            .into_response()
    })
    .await;
    let e2 = env(Opts {
        admin_url: Some(stub),
        ..Opts::default()
    })
    .await;
    let c2 = forged_session(&e2);
    for r in [
        e2.delete("/api/notice-grants", &c2).send().await.unwrap(),
        e2.get("/api/notice-grants", &c2).send().await.unwrap(),
    ] {
        assert_eq!(r.status(), 403);
        let v: Value = r.json().await.unwrap();
        assert_eq!(
            v,
            json!({"code": "approvals_key_required", "message": "m", "field": "capability"})
        );
    }
}

#[tokio::test]
async fn a_401_ends_the_session() {
    let e = env(Opts::default()).await;
    let c = user(&e, "alice").await;
    seed(&e, "alice", vec![grant("alpha")]).await;
    e.ctl("expire_tokens", json!({"username": "alice"})).await;
    let (st, v) = list(&e, &c, "/api/notice-grants").await;
    assert_eq!((st, v["code"].as_str()), (401, Some("session_expired")));
    assert_eq!(e.get("/api/me", &c).send().await.unwrap().status(), 401);

    // The same on a delete.
    let c = user(&e, "bob").await;
    e.ctl("expire_tokens", json!({"username": "bob"})).await;
    let r = e.delete("/api/notice-grants", &c).send().await.unwrap();
    assert_eq!(r.status(), 401);
    let v: Value = r.json().await.unwrap();
    assert_eq!(v["code"], "session_expired");
    assert_eq!(e.get("/api/me", &c).send().await.unwrap().status(), 401);
}

#[tokio::test]
async fn an_older_core_404_and_405_pass_through() {
    for code in [404u16, 405] {
        let stub = stub(move || async move {
            use axum::response::IntoResponse;
            (
                axum::http::StatusCode::from_u16(code).unwrap(),
                [("content-type", "application/json")],
                r#"{"code":"not_found","message":"no such route"}"#,
            )
                .into_response()
        })
        .await;
        let e = env(Opts {
            admin_url: Some(stub),
            ..Opts::default()
        })
        .await;
        let c = forged_session(&e);
        let (st, v) = list(&e, &c, "/api/notice-grants").await;
        assert_eq!(st, code);
        assert_eq!(v["code"], "not_found");
        // The session survives it.
        assert_eq!(e.get("/api/me", &c).send().await.unwrap().status(), 200);
    }
}

#[tokio::test]
async fn a_2xx_other_than_204_on_a_delete_is_502() {
    let stub = stub(|| async {
        use axum::response::IntoResponse;
        ([("content-type", "application/json")], "{}").into_response()
    })
    .await;
    let e = env(Opts {
        admin_url: Some(stub),
        ..Opts::default()
    })
    .await;
    let c = forged_session(&e);
    for path in ["/api/notice-grants", "/api/notice-grants/alpha"] {
        let r = e.delete(path, &c).send().await.unwrap();
        assert_eq!(r.status(), 502, "{path}");
        let v: Value = r.json().await.unwrap();
        assert_eq!(v["code"], "upstream_unavailable");
    }
}

#[tokio::test]
async fn no_session_is_401() {
    let e = env(Opts::default()).await;
    for (m, path) in [
        (reqwest::Method::GET, "/api/notice-grants"),
        (reqwest::Method::DELETE, "/api/notice-grants"),
        (reqwest::Method::DELETE, "/api/notice-grants/alpha"),
        (reqwest::Method::DELETE, "/api/notice-grants/__x"),
    ] {
        let r = e
            .http
            .request(m, e.url(path))
            .header("origin", &e.origin)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 401, "{path}");
        let r = e.delete(path, "kca_session=garbage").send().await.unwrap();
        assert_eq!(r.status(), 401, "{path}");
    }
    let s = stats(&e).await;
    assert_eq!(
        (
            s["list"].as_u64(),
            s["delete_one"].as_u64(),
            s["delete_all"].as_u64()
        ),
        (Some(0), Some(0), Some(0))
    );
}

#[tokio::test]
async fn other_methods_are_405() {
    let e = env(Opts::default()).await;
    let c = user(&e, "alice").await;
    for m in [
        reqwest::Method::POST,
        reqwest::Method::PUT,
        reqwest::Method::PATCH,
    ] {
        for path in ["/api/notice-grants", "/api/notice-grants/alpha"] {
            let r = e
                .http
                .request(m.clone(), e.url(path))
                .header("origin", &e.origin)
                .header("cookie", &c)
                .send()
                .await
                .unwrap();
            assert_eq!(r.status(), 405, "{m} {path}");
        }
    }
}

/// A coordinator stand-in answering every request with `f`.
async fn stub<F, Fut>(f: F) -> String
where
    F: Fn() -> Fut + Clone + Send + Sync + 'static,
    Fut: std::future::Future<Output = axum::response::Response> + Send + 'static,
{
    let app = axum::Router::new().fallback(f);
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    url
}

/// A session the app holds without any login (the upstream is a stub).
fn forged_session(e: &Env) -> String {
    let (id, _) = e.state.sessions.create(
        uuid::Uuid::new_v4(),
        "alice",
        kc_approval_ui::secret::SecretString::new("t"),
    );
    format!("kca_session={}", id.as_str())
}

// ---- the logs ----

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

fn capture() -> Capture {
    static CAP: OnceLock<Capture> = OnceLock::new();
    CAP.get_or_init(|| {
        let cap = Capture::default();
        tracing::subscriber::set_global_default(
            tracing_subscriber::fmt()
                .with_max_level(tracing::Level::TRACE)
                .with_ansi(false)
                .with_writer(cap.clone())
                .finish(),
        )
        .expect("this binary installs the only subscriber");
        cap
    })
    .clone()
}

const LISTED_CAP: &str = "canarylisted9d41";
const LISTED_REF: &str = "CANARY-REF-5b0e2a";
const DELETED_CAP: &str = "canarydeleted71e2";
const BODY_TEXT: &str = "CANARY-BODY-c3d8";

#[tokio::test]
async fn bodies_and_capability_names_are_not_logged() {
    let cap = capture();
    let e = env(Opts::default()).await;
    let c = user(&e, "alice").await;
    seed(
        &e,
        "alice",
        vec![json!({"capability": LISTED_CAP, "channel_instance": "sig", "conversation_ref": LISTED_REF, "expires_at": FUTURE}), grant(DELETED_CAP)],
    )
    .await;
    let (st, page) = list(&e, &c, &format!("/api/notice-grants?evil={BODY_TEXT}")).await;
    assert_eq!(st, 200);
    assert!(
        page.to_string().contains(LISTED_REF),
        "the browser does get the rows"
    );
    let r = e
        .delete(
            &format!("/api/notice-grants/{DELETED_CAP}?q={BODY_TEXT}"),
            &c,
        )
        .json(&json!({"note": BODY_TEXT}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
    let r = e.delete("/api/notice-grants", &c).send().await.unwrap();
    assert_eq!(r.status(), 204);

    let logs = String::from_utf8(cap.0.lock().unwrap().clone()).unwrap();
    assert!(logs.len() > 200, "the capture works ({} bytes)", logs.len());
    for canary in [LISTED_CAP, LISTED_REF, BODY_TEXT] {
        assert!(!logs.contains(canary), "{canary} reached the logs");
    }
    // The deleted name is in the path, which the access log records, and nowhere else.
    let access_prefix = format!(
        " INFO kc_approval_ui::http: request method=DELETE path=/api/notice-grants/{DELETED_CAP} status="
    );
    assert!(
        logs.lines()
            .any(|l| l.contains(DELETED_CAP) && l.contains(&access_prefix)),
        "the access log line for the deleted name was captured"
    );
    for line in logs.lines().filter(|l| l.contains(DELETED_CAP)) {
        assert!(
            line.contains(&format!(
                " INFO kc_approval_ui::http: request method=DELETE path=/api/notice-grants/{DELETED_CAP} status="
            )),
            "only the access log carries the name: {line}"
        );
    }
}

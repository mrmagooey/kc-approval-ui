//! The tools read routes (list and detail) against `kca-fake`: query whitelisting, the etag over
//! the upstream bytes, error passthrough and the 502 cases. Every wait is bounded.

mod common;

use std::net::SocketAddr;

use axum::routing::{get, post};
use common::*;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};

const DIGEST_A: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

async fn user(e: &Env, name: &str, grant: &str) -> (String, kc_approval_ui::session::SessionId) {
    e.add_user_with(name, "pw", json!({"tools_grant": grant}))
        .await;
    e.login(name, "pw").await
}

fn manifest(name: &str) -> Value {
    json!({
        "name": name,
        "image": format!("registry.invalid/{name}@sha256:{DIGEST_A}"),
        "description": format!("the {name} tool"),
        "args_json_schema": {"type": "object"},
        "credentials": [],
        "timeout_seconds": 30,
        "needs_workspace": false,
    })
}

async fn seed(e: &Env, manifests: Vec<Value>) {
    e.ctl("tools_seed", json!({"manifests": manifests})).await;
}

fn token_of(e: &Env, id: &kc_approval_ui::session::SessionId) -> String {
    e.state.sessions.get(id).unwrap().token.expose().to_string()
}

async fn json_get(e: &Env, cookie: &str, path: &str) -> (u16, Value) {
    let r = e.get(path, cookie).send().await.unwrap();
    (r.status().as_u16(), r.json().await.unwrap_or_default())
}

fn names(v: &Value) -> Vec<String> {
    v["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["name"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn list_pages_reach_upstream_re_encoded_and_two_pages_cover_all() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice", "read").await;
    seed(&e, ["a", "b", "c", "d", "e"].map(manifest).to_vec()).await;

    let (st, p1) = json_get(&e, &c, "/api/tools?limit=3&evil=1").await;
    assert_eq!(st, 200);
    assert_eq!(names(&p1), ["a", "b", "c"]);
    let cursor = p1["next_cursor"].as_str().unwrap().to_string();
    let (st, p2) = json_get(
        &e,
        &c,
        &format!("/api/tools?cursor={cursor}&limit=3&other=2"),
    )
    .await;
    assert_eq!(st, 200);
    assert_eq!(names(&p2), ["d", "e"]);
    assert!(p2["next_cursor"].is_null());

    // An unknown key changes nothing, and the unfiltered list is the same as the paged one.
    let (_, all) = json_get(&e, &c, "/api/tools?evil=1").await;
    assert_eq!(names(&all), ["a", "b", "c", "d", "e"]);
    let (_, plain) = json_get(&e, &c, "/api/tools").await;
    assert_eq!(plain, all);
    assert_eq!(e.tools_stats().await["lists"], 4);
}

#[tokio::test]
async fn list_rejects_bad_limit_and_cursor_without_an_upstream_request() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice", "read").await;
    let long = "a".repeat(513);
    for (q, code, field) in [
        ("limit=0".to_string(), "invalid_limit", "limit"),
        ("limit=201".into(), "invalid_limit", "limit"),
        ("limit=x".into(), "invalid_limit", "limit"),
        ("cursor=a%20b".into(), "invalid_cursor", "cursor"),
        (format!("cursor={long}"), "invalid_cursor", "cursor"),
    ] {
        let (st, v) = json_get(&e, &c, &format!("/api/tools?{q}")).await;
        assert_eq!(st, 400, "{q}");
        assert_eq!(
            (v["code"].as_str(), v["field"].as_str()),
            (Some(code), Some(field))
        );
    }
    let (_, v) = json_get(&e, &c, "/api/tools?limit=0").await;
    assert_eq!(v["message"], "limit must be between 1 and 200");
    assert_eq!(e.tools_stats().await["lists"], 0);
}

/// The fake's GET body for `name`, fetched with the session's token.
async fn direct_bytes(e: &Env, token: &str, name: &str) -> Vec<u8> {
    let r = e
        .http
        .get(format!("{}/admin/registry/tools/{name}", e.fake.admin_url))
        .bearer_auth(token)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 200);
    r.bytes().await.unwrap().to_vec()
}

fn hex(b: &[u8]) -> String {
    Sha256::digest(b)
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}

#[tokio::test]
async fn get_returns_manifest_and_etag_of_the_upstream_bytes() {
    let e = env(Opts::default()).await;
    let (c, sid) = user(&e, "alice", "read").await;
    seed(&e, vec![manifest("alpha")]).await;
    let raw = direct_bytes(&e, &token_of(&e, &sid), "alpha").await;
    let (st, v) = json_get(&e, &c, "/api/tools/alpha").await;
    assert_eq!(st, 200);
    assert_eq!(v["etag"], hex(&raw));
    assert_eq!(
        v["manifest"],
        serde_json::from_slice::<Value>(&raw).unwrap()
    );
    assert_eq!(v.as_object().unwrap().len(), 2);
}

#[tokio::test]
async fn unchanged_tool_has_the_same_etag_and_a_change_a_new_one() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice", "read").await;
    seed(&e, vec![manifest("alpha")]).await;
    let (_, a) = json_get(&e, &c, "/api/tools/alpha").await;
    let (_, b) = json_get(&e, &c, "/api/tools/alpha").await;
    assert_eq!(a["etag"], b["etag"]);
    e.ctl(
        "tools_mutate",
        json!({"name": "alpha", "patch": {"description": "changed"}}),
    )
    .await;
    let (_, d) = json_get(&e, &c, "/api/tools/alpha").await;
    assert_ne!(a["etag"], d["etag"]);
    assert_eq!(d["manifest"]["description"], "changed");
}

#[tokio::test]
async fn get_404_passthrough_and_an_invalid_name_is_404_without_an_upstream_request() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice", "read").await;
    let (st, v) = json_get(&e, &c, "/api/tools/missing").await;
    assert_eq!(
        (st, v["code"].as_str(), v["message"].as_str()),
        (404, Some("not_found"), Some("no such tool"))
    );
    assert_eq!(e.tools_stats().await["gets"], 1);
    let long = "a".repeat(65);
    for n in ["Bad", long.as_str(), "a%2Fb", "a.b"] {
        let (st, v) = json_get(&e, &c, &format!("/api/tools/{n}")).await;
        assert_eq!((st, v["code"].as_str()), (404, Some("not_found")), "{n}");
    }
    assert_eq!(e.tools_stats().await["gets"], 1);
}

/// A coordinator stub: login works, and the tools routes answer with `body` verbatim.
async fn stub(body: Vec<u8>) -> String {
    let b2 = body.clone();
    let app = axum::Router::new()
        .route(
            "/authenticate",
            post(|| async { axum::Json(json!({"token": "t"})) }),
        )
        .route(
            "/admin/whoami",
            get(|| async {
                axum::Json(json!({"user_id": uuid::Uuid::new_v4(), "username": "alice"}))
            }),
        )
        .route(
            "/admin/registry/tools/x",
            get(move || {
                let b = body.clone();
                async move { ([("content-type", "application/json")], b) }
            }),
        )
        .route(
            "/admin/registry/tools",
            get(move || {
                let b = b2.clone();
                async move { ([("content-type", "application/json")], b) }
            }),
        );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    format!("http://{addr}")
}

#[tokio::test]
async fn a_2xx_upstream_body_that_is_not_an_object_is_502() {
    for body in [
        b"[1]".to_vec(),
        vec![b' '; 5 * 1024 * 1024],
        b"not json".to_vec(),
    ] {
        let e = env(Opts {
            admin_url: Some(stub(body).await),
            ..Opts::default()
        })
        .await;
        let (c, _) = e.login("alice", "pw").await;
        let (st, v) = json_get(&e, &c, "/api/tools/x").await;
        assert_eq!(
            (st, v["code"].as_str()),
            (502, Some("upstream_unavailable"))
        );
    }
    // A non-JSON 2xx on the list passthrough.
    let e = env(Opts {
        admin_url: Some(stub(b"not json".to_vec()).await),
        ..Opts::default()
    })
    .await;
    let (c, _) = e.login("alice", "pw").await;
    let (st, v) = json_get(&e, &c, "/api/tools").await;
    assert_eq!(
        (st, v["code"].as_str()),
        (502, Some("upstream_unavailable"))
    );
}

#[tokio::test]
async fn read_user_lists_and_gets_none_user_gets_403_and_a_bodiless_403_is_upstream_error() {
    let e = env(Opts::default()).await;
    let (cr, _) = user(&e, "reader", "read").await;
    let (cn, _) = user(&e, "nobody", "none").await;
    seed(&e, vec![manifest("a")]).await;
    assert_eq!(json_get(&e, &cr, "/api/tools").await.0, 200);
    assert_eq!(json_get(&e, &cr, "/api/tools/a").await.0, 200);

    let (st, v) = json_get(&e, &cn, "/api/tools").await;
    assert_eq!((st, v["code"].as_str()), (403, Some("forbidden")));
    assert!(v["message"].as_str().unwrap().contains("admin:tools"));
    let (st, v) = json_get(&e, &cn, "/api/tools/a").await;
    assert_eq!((st, v["code"].as_str()), (403, Some("forbidden")));

    e.ctl("set_bare_403", json!({"on": true})).await;
    let (st, v) = json_get(&e, &cn, "/api/tools").await;
    assert_eq!(
        (st, v["code"].as_str(), v["message"].as_str()),
        (403, Some("upstream_error"), Some("request failed"))
    );
}

#[tokio::test]
async fn upstream_401_on_list_and_get_ends_the_session() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice", "read").await;
    e.ctl(
        "fail_next",
        json!({"path": "/admin/registry/tools", "status": 401}),
    )
    .await;
    let (st, v) = json_get(&e, &c, "/api/tools").await;
    assert_eq!((st, v["code"].as_str()), (401, Some("session_expired")));
    assert_eq!(e.get("/api/me", &c).send().await.unwrap().status(), 401);

    let (c, _) = e.login("alice", "pw").await;
    e.ctl(
        "fail_next",
        json!({"path": "/admin/registry/tools/x", "method": "GET", "status": 401}),
    )
    .await;
    let (st, v) = json_get(&e, &c, "/api/tools/x").await;
    assert_eq!((st, v["code"].as_str()), (401, Some("session_expired")));
    assert_eq!(e.get("/api/me", &c).send().await.unwrap().status(), 401);
}

#[tokio::test]
async fn unauthenticated_tools_requests_are_401() {
    let e = env(Opts::default()).await;
    for p in ["/api/tools", "/api/tools/x"] {
        let r = e.http.get(e.url(p)).send().await.unwrap();
        assert_eq!(r.status(), 401, "{p}");
    }
}

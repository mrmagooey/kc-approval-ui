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
            "/v1/session",
            post(|| async {
                (
                    axum::http::StatusCode::CREATED,
                    axum::Json(json!({"token": "t"})),
                )
            }),
        )
        .route(
            "/v1/session",
            get(|| async {
                axum::Json(
                    json!({"user": {"id": uuid::Uuid::new_v4(), "username": "alice", "integration": false}}),
                )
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

// ---------------------------------------------------------------------------------------------
// The write side: compare-then-write PUT and DELETE.
// ---------------------------------------------------------------------------------------------

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

async fn stats(e: &Env) -> (u64, u64, u64) {
    let s = e.tools_stats().await;
    (
        s["gets"].as_u64().unwrap(),
        s["puts"].as_u64().unwrap(),
        s["deletes"].as_u64().unwrap(),
    )
}

async fn put_json(e: &Env, c: &str, name: &str, body: Value) -> (u16, Value) {
    let r = e
        .put(&format!("/api/tools/{name}"), c)
        .json(&body)
        .send()
        .await
        .unwrap();
    (r.status().as_u16(), r.json().await.unwrap_or_default())
}

async fn del(e: &Env, c: &str, name: &str, etag: &str) -> (u16, Value) {
    let r = e
        .delete(&format!("/api/tools/{name}?etag={etag}"), c)
        .send()
        .await
        .unwrap();
    (r.status().as_u16(), r.json().await.unwrap_or_default())
}

async fn etag(e: &Env, c: &str, name: &str) -> String {
    json_get(e, c, &format!("/api/tools/{name}")).await.1["etag"]
        .as_str()
        .unwrap()
        .to_string()
}

fn code_of(v: &Value) -> &str {
    v["code"].as_str().unwrap_or("")
}

#[tokio::test]
async fn create_with_null_etag_is_201_with_manifest_etag_and_warnings() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice", "admin").await;
    let (st, v) = put_json(
        &e,
        &c,
        "alpha",
        json!({"manifest": manifest("alpha"), "etag": null}),
    )
    .await;
    assert_eq!(st, 201);
    assert_eq!(v["manifest"]["name"], "alpha");
    assert_eq!(v["warnings"], json!([]));
    assert_eq!(v["etag"], etag(&e, &c, "alpha").await);
    assert_eq!(stats(&e).await.1, 1);
}

#[tokio::test]
async fn creating_an_existing_name_is_409_exists_and_never_puts() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice", "admin").await;
    seed(&e, vec![manifest("alpha")]).await;
    let (st, v) = put_json(
        &e,
        &c,
        "alpha",
        json!({"manifest": manifest("alpha"), "etag": null}),
    )
    .await;
    assert_eq!((st, code_of(&v)), (409, "exists"));
    assert_eq!(v["message"], "a tool named alpha already exists");
    assert_eq!(stats(&e).await, (1, 0, 0));
}

#[tokio::test]
async fn edit_with_the_matching_etag_is_200_and_a_new_etag() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice", "admin").await;
    seed(&e, vec![manifest("alpha")]).await;
    let old = etag(&e, &c, "alpha").await;
    let mut m = manifest("alpha");
    m["description"] = json!("edited");
    let (st, v) = put_json(&e, &c, "alpha", json!({"manifest": m, "etag": old})).await;
    assert_eq!(st, 200);
    assert_eq!(v["manifest"]["description"], "edited");
    assert_ne!(v["etag"], json!(old));
    assert_eq!(v["etag"], etag(&e, &c, "alpha").await);
}

#[tokio::test]
async fn edit_conflict_and_gone_never_write() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice", "admin").await;
    seed(&e, vec![manifest("alpha")]).await;
    let old = etag(&e, &c, "alpha").await;
    e.ctl(
        "tools_mutate",
        json!({"name": "alpha", "patch": {"description": "behind"}}),
    )
    .await;
    let (st, v) = put_json(
        &e,
        &c,
        "alpha",
        json!({"manifest": manifest("alpha"), "etag": old}),
    )
    .await;
    assert_eq!((st, code_of(&v)), (409, "edit_conflict"));
    assert_eq!(v["message"], "the tool was changed by someone else");
    assert_eq!(stats(&e).await.1, 0);

    let cur = etag(&e, &c, "alpha").await;
    e.ctl("tools_remove", json!({"name": "alpha"})).await;
    let (st, v) = put_json(
        &e,
        &c,
        "alpha",
        json!({"manifest": manifest("alpha"), "etag": cur}),
    )
    .await;
    assert_eq!((st, code_of(&v)), (409, "gone"));
    assert_eq!(v["message"], "that tool no longer exists");
    assert_eq!(stats(&e).await.1, 0);

    // An absent etag member never reaches upstream.
    let before = stats(&e).await;
    let (st, v) = put_json(&e, &c, "alpha", json!({"manifest": manifest("alpha")})).await;
    assert_eq!(
        (st, code_of(&v), v["field"].as_str()),
        (400, "bad_request", Some("etag"))
    );
    assert_eq!(stats(&e).await, before);
}

#[tokio::test]
async fn etag_is_hash_of_upstream_bytes() {
    let e = env(Opts::default()).await;
    let (c, sid) = user(&e, "alice", "admin").await;
    // Stored in an order and with whitespace-bearing strings unlike the fake's GET form.
    let mut m = serde_json::Map::new();
    for k in [
        "timeout_seconds",
        "needs_workspace",
        "name",
        "image",
        "description",
    ] {
        m.insert(k.into(), manifest("alpha")[k].clone());
    }
    m.insert("credentials".into(), json!([]));
    m.insert("args_json_schema".into(), json!({"type": "object"}));
    seed(&e, vec![Value::Object(m)]).await;
    let raw = direct_bytes(&e, &token_of(&e, &sid), "alpha").await;
    let want = hex(&raw);
    assert_eq!(etag(&e, &c, "alpha").await, want);
    let (st, v) = put_json(
        &e,
        &c,
        "alpha",
        json!({"manifest": manifest("alpha"), "etag": want}),
    )
    .await;
    assert_eq!(st, 200, "{v}");
}

/// A coordinator stub whose GET is pretty-printed, so the BFF's own re-serialisation differs from
/// core's bytes. Counts PUTs.
async fn pretty_stub(puts: Arc<AtomicUsize>) -> String {
    let body = "{\n  \"name\": \"x\",\n  \"image\": \"i\"\n}\n";
    let app = axum::Router::new()
        .route(
            "/v1/session",
            post(|| async {
                (
                    axum::http::StatusCode::CREATED,
                    axum::Json(json!({"token": "t"})),
                )
            }),
        )
        .route(
            "/v1/session",
            get(|| async {
                axum::Json(
                    json!({"user": {"id": uuid::Uuid::new_v4(), "username": "alice", "integration": false}}),
                )
            }),
        )
        .route(
            "/admin/registry/tools/x",
            get(move || async move { ([("content-type", "application/json")], body) }).put(
                move || {
                    let p = puts.clone();
                    async move {
                        p.fetch_add(1, Ordering::SeqCst);
                        axum::Json(json!({"name": "x", "image": "i"}))
                    }
                },
            ),
        );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    format!("http://{addr}")
}

#[tokio::test]
async fn an_etag_of_the_bffs_own_reserialisation_is_edit_conflict() {
    let puts = Arc::new(AtomicUsize::new(0));
    let e = env(Opts {
        admin_url: Some(pretty_stub(puts.clone()).await),
        ..Opts::default()
    })
    .await;
    let (c, _) = e.login("alice", "pw").await;
    let (_, v) = json_get(&e, &c, "/api/tools/x").await;
    let theirs = v["etag"].as_str().unwrap().to_string();
    let own = hex(serde_json::to_string(&v["manifest"]).unwrap().as_bytes());
    assert_eq!(
        theirs,
        hex("{\n  \"name\": \"x\",\n  \"image\": \"i\"\n}\n".as_bytes())
    );
    assert_ne!(theirs, own);
    let m = json!({"name": "x", "image": "i"});
    let (st, v) = put_json(&e, &c, "x", json!({"manifest": m, "etag": own})).await;
    assert_eq!((st, code_of(&v)), (409, "edit_conflict"));
    assert_eq!(puts.load(Ordering::SeqCst), 0);
    let (st, _) = put_json(&e, &c, "x", json!({"manifest": m, "etag": theirs})).await;
    assert_eq!(st, 200);
    assert_eq!(puts.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn warnings_ride_outside_the_manifest() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice", "admin").await;
    let mut m = manifest("alpha");
    m["requires_approval"] = json!(true);
    m["parallel_safe"] = json!(true);
    let (st, v) = put_json(&e, &c, "alpha", json!({"manifest": m, "etag": null})).await;
    assert_eq!(st, 201);
    assert_eq!(
        v["warnings"],
        json!(["parallel_safe has no effect while requires_approval is true (approval-gated calls run alone)"])
    );
    assert!(v["manifest"].get("warnings").is_none());
    assert_eq!(v["manifest"]["parallel_safe"], true);
}

#[tokio::test]
async fn name_mismatch_is_400_before_any_upstream_request() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice", "admin").await;
    let mut no_name = manifest("alpha");
    no_name.as_object_mut().unwrap().remove("name");
    for m in [manifest("beta"), no_name] {
        let (st, v) = put_json(&e, &c, "alpha", json!({"manifest": m, "etag": null})).await;
        assert_eq!(
            (st, code_of(&v), v["field"].as_str()),
            (400, "name_mismatch", Some("name"))
        );
    }
    assert_eq!(stats(&e).await, (0, 0, 0));
}

#[tokio::test]
async fn an_invalid_name_is_404_before_the_body_is_read() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice", "admin").await;
    let r = e
        .put("/api/tools/Bad", &c)
        .body("garbage, not json")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
    assert_eq!(code_of(&r.json::<Value>().await.unwrap()), "not_found");
    let r = e
        .delete("/api/tools/Bad?etag=nope", &c)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 404);
    assert_eq!(stats(&e).await, (0, 0, 0));
}

#[tokio::test]
async fn an_undecodable_name_segment_is_json_404_on_every_method() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice", "admin").await;
    for req in [
        e.get("/api/tools/%FF", &c),
        e.put("/api/tools/%FF", &c).body("{}"),
        e.delete("/api/tools/%FF?etag=x", &c),
    ] {
        let r = req.send().await.unwrap();
        assert_eq!(r.status(), 404);
        let v: Value = r.json().await.unwrap();
        assert_eq!(
            (code_of(&v), v["message"].as_str()),
            ("not_found", Some("no such tool"))
        );
    }
    assert_eq!(stats(&e).await, (0, 0, 0));
    // The session is still checked first.
    let r = e.http.get(e.url("/api/tools/%FF")).send().await.unwrap();
    assert_eq!(r.status(), 401);
}

#[tokio::test]
async fn core_400_passes_through_with_message_and_field() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice", "admin").await;
    let mut tag_only = manifest("alpha");
    tag_only["image"] = json!("registry.invalid/alpha:latest");
    let mut unknown = manifest("alpha");
    unknown["bogus"] = json!(1);
    for (name, m, code, field) in [
        ("alpha", tag_only, "invalid_manifest", "image"),
        ("alpha", unknown, "unknown_field", "bogus"),
        (
            "kubeclaw_x",
            manifest("kubeclaw_x"),
            "invalid_manifest",
            "name",
        ),
    ] {
        let (st, v) = put_json(&e, &c, name, json!({"manifest": m, "etag": null})).await;
        assert_eq!((st, code_of(&v)), (400, code), "{v}");
        assert!(v["message"].as_str().is_some_and(|m| !m.is_empty()));
        assert_eq!(v["field"], field, "{v}");
    }
    let mut tag_only = manifest("alpha");
    tag_only["image"] = json!("registry.invalid/alpha:latest");
    let (_, v) = put_json(&e, &c, "alpha", json!({"manifest": tag_only, "etag": null})).await;
    assert_eq!(v["field"], "image");
}

#[tokio::test]
async fn delete_with_the_matching_etag_is_204_and_empty() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice", "admin").await;
    seed(&e, vec![manifest("alpha")]).await;
    let et = etag(&e, &c, "alpha").await;
    let r = e
        .delete(&format!("/api/tools/alpha?etag={et}"), &c)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 204);
    assert!(r.bytes().await.unwrap().is_empty());
    assert_eq!(json_get(&e, &c, "/api/tools/alpha").await.0, 404);
}

#[tokio::test]
async fn delete_with_a_stale_etag_is_409_edit_conflict_and_the_tool_survives() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice", "admin").await;
    seed(&e, vec![manifest("alpha")]).await;
    let et = etag(&e, &c, "alpha").await;
    e.ctl(
        "tools_mutate",
        json!({"name": "alpha", "patch": {"description": "behind"}}),
    )
    .await;
    let (st, v) = del(&e, &c, "alpha", &et).await;
    assert_eq!((st, code_of(&v)), (409, "edit_conflict"));
    assert_eq!(stats(&e).await.2, 0);
    assert_eq!(json_get(&e, &c, "/api/tools/alpha").await.0, 200);
}

#[tokio::test]
async fn delete_of_a_tool_removed_behind_is_409_gone() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice", "admin").await;
    seed(&e, vec![manifest("alpha")]).await;
    let et = etag(&e, &c, "alpha").await;
    e.ctl("tools_remove", json!({"name": "alpha"})).await;
    let (st, v) = del(&e, &c, "alpha", &et).await;
    assert_eq!((st, code_of(&v)), (409, "gone"));
    assert_eq!(stats(&e).await.2, 0);
}

#[tokio::test]
async fn delete_etag_missing_repeated_or_malformed_is_400_without_upstream() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice", "admin").await;
    seed(&e, vec![manifest("alpha")]).await;
    let et = etag(&e, &c, "alpha").await;
    let before = stats(&e).await;
    let upper = et.to_uppercase();
    for q in [
        String::new(),
        "?etag=".into(),
        "?x=1".into(),
        format!("?etag={et}&etag={et}"),
        format!("?etag={}", &et[..63]),
        format!("?etag={upper}"),
    ] {
        let r = e
            .delete(&format!("/api/tools/alpha{q}"), &c)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), 400, "{q}");
        let v: Value = r.json().await.unwrap();
        assert_eq!(
            (code_of(&v), v["field"].as_str()),
            ("bad_request", Some("etag"))
        );
    }
    assert_eq!(stats(&e).await, before);
}

#[tokio::test]
async fn delete_of_a_referenced_tool_is_409_conflict_with_cores_message() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice", "admin").await;
    seed(&e, vec![manifest("alpha")]).await;
    e.ctl(
        "tools_set_referenced",
        json!({"name": "alpha", "referenced": true}),
    )
    .await;
    let et = etag(&e, &c, "alpha").await;
    let (st, v) = del(&e, &c, "alpha", &et).await;
    assert_eq!((st, code_of(&v)), (409, "conflict"));
    assert_eq!(
        v["message"],
        "the tool is still referenced and cannot be deleted"
    );
    assert_eq!(json_get(&e, &c, "/api/tools/alpha").await.0, 200);
}

#[tokio::test]
async fn delete_404_in_the_gap_passes_through() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice", "admin").await;
    seed(&e, vec![manifest("alpha")]).await;
    let et = etag(&e, &c, "alpha").await;
    e.ctl(
        "fail_next",
        json!({"path": "/admin/registry/tools/alpha", "method": "DELETE", "status": 404, "code": "not_found"}),
    )
    .await;
    let (st, v) = del(&e, &c, "alpha", &et).await;
    assert_eq!((st, code_of(&v)), (404, "not_found"));
}

#[tokio::test]
async fn read_user_cannot_write() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "reader", "read").await;
    seed(&e, vec![manifest("alpha")]).await;
    let (st, v) = put_json(
        &e,
        &c,
        "beta",
        json!({"manifest": manifest("beta"), "etag": null}),
    )
    .await;
    assert_eq!((st, code_of(&v)), (403, "forbidden"));
    let et = etag(&e, &c, "alpha").await;
    let (st, v) = del(&e, &c, "alpha", &et).await;
    assert_eq!((st, code_of(&v)), (403, "forbidden"));
    let s = e.tools_stats().await;
    assert_eq!(
        (s["puts"].as_u64(), s["deletes"].as_u64()),
        (Some(0), Some(0))
    );

    // An admin without volumes_admin widening volumes gets core's refusal text.
    let (ca, _) = user(&e, "admin", "admin").await;
    let mut m = manifest("gamma");
    m["volumes"] = json!([{"class": "data", "path": "/d"}]);
    let (st, v) = put_json(&e, &ca, "gamma", json!({"manifest": m, "etag": null})).await;
    assert_eq!((st, code_of(&v)), (403, "forbidden"));
    assert_eq!(
        v["message"],
        "this operation requires the `admin admin:volumes` permission"
    );
}

fn padded(name: &str, total: usize) -> Vec<u8> {
    let mut m = manifest(name);
    m["description"] = json!("");
    let base = json!({"manifest": m, "etag": null}).to_string().len();
    m["description"] = json!("d".repeat(total - base));
    let b = json!({"manifest": m, "etag": null})
        .to_string()
        .into_bytes();
    assert_eq!(b.len(), total);
    b
}

fn chunked(b: Vec<u8>) -> reqwest::Body {
    let chunks: Vec<Result<Vec<u8>, std::io::Error>> =
        b.chunks(8192).map(|c| Ok(c.to_vec())).collect();
    reqwest::Body::wrap_stream(futures::stream::iter(chunks))
}

#[tokio::test]
async fn put_limits_one_mib_only_here() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice", "admin").await;
    const MIB: usize = 1024 * 1024;
    let r = e
        .put("/api/tools/small", &c)
        .header("content-type", "application/json")
        .body(padded("small", 100 * 1024))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let r = e
        .put("/api/tools/exact", &c)
        .header("content-type", "application/json")
        .body(padded("exact", MIB))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    let r = e
        .put("/api/tools/over", &c)
        .body(padded("over", MIB + 1))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 413);
    let r = e
        .put("/api/tools/overc", &c)
        .body(chunked(padded("overc", MIB + 1)))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 413);
    let r = e
        .put("/api/tools/exactc", &c)
        .body(chunked(padded("exactc", MIB)))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 201);
    assert_eq!(stats(&e).await.1, 3);

    // Nothing else is widened.
    let big = vec![b'x'; 16 * 1024 + 1];
    let r = e
        .post(
            &format!("/api/approvals/{}/decision", uuid::Uuid::new_v4()),
            &c,
        )
        .body(big.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 413);
    let r = e.post("/auth/login", "").body(big).send().await.unwrap();
    assert_eq!(r.status(), 413);
    let et = etag(&e, &c, "small").await;
    let r = e
        .delete(&format!("/api/tools/small?etag={et}"), &c)
        .body(vec![b'x'; 17 * 1024])
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 413);
    assert_eq!(stats(&e).await.2, 0);
}

#[tokio::test]
async fn declared_oversize_is_413_before_session() {
    let e = env(Opts::default()).await;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    // No cookie, a declared 2 MiB body that is never sent: the layer answers 413 (Resolution R1).
    let mut sock = tokio::net::TcpStream::connect(e.addr).await.unwrap();
    let head = format!(
        "PUT /api/tools/x HTTP/1.1\r\nHost: {}\r\nOrigin: {}\r\nContent-Length: 2097152\r\n\r\n",
        e.addr, e.origin
    );
    sock.write_all(head.as_bytes()).await.unwrap();
    let mut buf = vec![0u8; 12];
    tokio::time::timeout(WAIT, sock.read_exact(&mut buf))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(&buf, b"HTTP/1.1 413");
}

#[tokio::test]
async fn put_and_delete_origin_matrix() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice", "admin").await;
    seed(&e, vec![manifest("alpha")]).await;
    let et = etag(&e, &c, "alpha").await;
    let before = stats(&e).await;
    for with_cookie in [true, false] {
        for method in ["PUT", "DELETE"] {
            let url = e.url(&format!("/api/tools/alpha?etag={et}"));
            let m = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
            let mk = || {
                let mut r = e
                    .http
                    .request(m.clone(), &url)
                    .body(json!({"manifest": manifest("alpha"), "etag": et}).to_string());
                if with_cookie {
                    r = r.header("cookie", &c);
                }
                r
            };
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
                assert_eq!(r.status(), 403, "{method} cookie={with_cookie}");
                let v: Value = r.json().await.unwrap();
                assert_eq!(code_of(&v), "origin_mismatch");
            }
        }
    }
    assert_eq!(stats(&e).await, before);
    // The right Origin passes.
    let (st, _) = put_json(
        &e,
        &c,
        "alpha",
        json!({"manifest": manifest("alpha"), "etag": et}),
    )
    .await;
    assert_eq!(st, 200);
}

#[tokio::test]
async fn upstream_401_ends_the_session_on_compare_put_and_delete() {
    let e = env(Opts::default()).await;
    user(&e, "alice", "admin").await;
    seed(&e, vec![manifest("alpha")]).await;
    let path = "/admin/registry/tools/alpha";
    let mut m = manifest("alpha");
    m["description"] = json!("changed");

    for method in ["GET", "PUT", "DELETE"] {
        let (c, _) = e.login("alice", "pw").await;
        let et = etag(&e, &c, "alpha").await;
        e.ctl(
            "fail_next",
            json!({"path": path, "method": method, "status": 401}),
        )
        .await;
        let (st, v) = if method == "DELETE" {
            del(&e, &c, "alpha", &et).await
        } else {
            put_json(&e, &c, "alpha", json!({"manifest": m, "etag": et})).await
        };
        assert_eq!((st, code_of(&v)), (401, "session_expired"), "{method}");
        assert_eq!(e.get("/api/me", &c).send().await.unwrap().status(), 401);
        // Nothing was written.
        let (c2, _) = e.login("alice", "pw").await;
        assert_eq!(
            json_get(&e, &c2, "/api/tools/alpha").await.1["manifest"]["description"],
            "the alpha tool",
            "{method}"
        );
    }
}

#[tokio::test]
async fn follow_up_get_failure_gives_null_etag() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice", "admin").await;
    seed(&e, vec![manifest("alpha")]).await;
    let et = etag(&e, &c, "alpha").await;
    e.ctl(
        "fail_next",
        json!({"path": "/admin/registry/tools/alpha", "method": "GET", "skip": 1, "status": 500}),
    )
    .await;
    let mut m = manifest("alpha");
    m["description"] = json!("written");
    let (st, v) = put_json(&e, &c, "alpha", json!({"manifest": m, "etag": et})).await;
    assert_eq!(st, 200);
    assert!(v["etag"].is_null());
    assert_eq!(v["manifest"]["description"], "written");
    assert_eq!(
        json_get(&e, &c, "/api/tools/alpha").await.1["manifest"]["description"],
        "written"
    );
}

#[tokio::test]
async fn follow_up_401_answers_200_with_null_etag_and_ends_the_session() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice", "admin").await;
    seed(&e, vec![manifest("alpha")]).await;
    let et = etag(&e, &c, "alpha").await;
    e.ctl(
        "fail_next",
        json!({"path": "/admin/registry/tools/alpha", "method": "GET", "skip": 1, "status": 401}),
    )
    .await;
    let (st, v) = put_json(
        &e,
        &c,
        "alpha",
        json!({"manifest": manifest("alpha"), "etag": et}),
    )
    .await;
    assert_eq!(st, 200);
    assert!(v["etag"].is_null());
    assert_eq!(e.get("/api/me", &c).send().await.unwrap().status(), 401);
}

#[tokio::test]
async fn a_stalled_put_is_408_request_timeout() {
    let e = env(Opts {
        request_timeout: Some(Duration::from_millis(300)),
        ..Opts::default()
    })
    .await;
    let (c, _) = user(&e, "alice", "admin").await;
    e.ctl("tools_set_put_delay", json!({"ms": 1500})).await;
    let (st, v) = put_json(
        &e,
        &c,
        "alpha",
        json!({"manifest": manifest("alpha"), "etag": null}),
    )
    .await;
    assert_eq!((st, code_of(&v)), (408, "request_timeout"));
}

#[tokio::test]
async fn detail_maps_an_upstream_5xx_and_an_unreachable_upstream() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice", "read").await;
    seed(&e, vec![manifest("alpha")]).await;
    e.ctl(
        "fail_next",
        json!({"path": "/admin/registry/tools/alpha", "method": "GET", "status": 503, "code": "unavailable"}),
    )
    .await;
    let (st, v) = json_get(&e, &c, "/api/tools/alpha").await;
    assert_eq!((st, code_of(&v)), (503, "unavailable"));

    let dead = env(Opts {
        admin_url: Some("http://127.0.0.1:1".into()),
        ..Opts::default()
    })
    .await;
    let (id, _) = dead.state.sessions.create(
        uuid::Uuid::new_v4(),
        "alice",
        kc_approval_ui::secret::SecretString::new("t"),
    );
    let cookie = format!("kca_session={}", id.as_str());
    let (st, v) = json_get(&dead, &cookie, "/api/tools/alpha").await;
    assert_eq!((st, code_of(&v)), (502, "upstream_unavailable"));
}

/// A coordinator stub whose GET is a fixed manifest and whose PUT and DELETE misbehave in the way `mode` names:
/// "garbage" (200 with a body that is not an object), "broken" (200 whose body stream fails mid-way, so the read
/// errors after the request was sent) or "503" (a core 5xx).
async fn write_stub(mode: &'static str) -> String {
    use axum::response::IntoResponse;
    let handler = move || async move {
        match mode {
            "garbage" => ([("content-type", "application/json")], "not json").into_response(),
            "503" => (
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                axum::Json(json!({"code": "unavailable", "message": "busy"})),
            )
                .into_response(),
            "200" | "202" | "302" => (
                axum::http::StatusCode::from_u16(mode.parse().unwrap()).unwrap(),
                axum::Json(json!({"name": "x", "image": "i"})),
            )
                .into_response(),
            _ => {
                let s = futures::stream::iter(vec![
                    Ok(bytes::Bytes::from_static(b"{\"na")),
                    Err(std::io::Error::other("cut")),
                ]);
                axum::http::Response::builder()
                    .header("content-type", "application/json")
                    .body(axum::body::Body::from_stream(s))
                    .unwrap()
            }
        }
    };
    let app = axum::Router::new()
        .route(
            "/v1/session",
            post(|| async {
                (
                    axum::http::StatusCode::CREATED,
                    axum::Json(json!({"token": "t"})),
                )
            }),
        )
        .route(
            "/v1/session",
            get(|| async {
                axum::Json(
                    json!({"user": {"id": uuid::Uuid::new_v4(), "username": "alice", "integration": false}}),
                )
            }),
        )
        .route(
            "/admin/registry/tools/x",
            get(|| async {
                (
                    [("content-type", "application/json")],
                    "{\"name\":\"x\",\"image\":\"i\"}",
                )
            })
            .put(handler)
            .delete(handler),
        );
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr: SocketAddr = l.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    format!("http://{addr}")
}

#[tokio::test]
async fn a_write_that_fails_after_it_was_sent_is_outcome_unknown_not_unavailable() {
    for mode in ["garbage", "broken", "503"] {
        let e = env(Opts {
            admin_url: Some(write_stub(mode).await),
            ..Opts::default()
        })
        .await;
        let (c, _) = e.login("alice", "pw").await;
        let tag = hex(b"{\"name\":\"x\",\"image\":\"i\"}");
        let m = json!({"name": "x", "image": "i"});
        let (st, v) = put_json(&e, &c, "x", json!({"manifest": m, "etag": tag})).await;
        assert_eq!(
            (st, code_of(&v)),
            (502, "upstream_outcome_unknown"),
            "put {mode}"
        );
        assert!(v["message"].as_str().unwrap().contains("may or may not"));
        if mode != "garbage" {
            let (st, v) = del(&e, &c, "x", &tag).await;
            assert_eq!(
                (st, code_of(&v)),
                (502, "upstream_outcome_unknown"),
                "delete {mode}"
            );
        }
    }
}

#[tokio::test]
async fn an_unexpected_success_or_redirect_status_to_a_write_is_outcome_unknown() {
    let tag = hex(b"{\"name\":\"x\",\"image\":\"i\"}");
    // (mode, put?) : PUT is applied only on 200/201, DELETE only on 204.
    for (mode, is_put) in [("202", true), ("302", true), ("200", false), ("202", false)] {
        let e = env(Opts {
            admin_url: Some(write_stub(mode).await),
            ..Opts::default()
        })
        .await;
        let (c, _) = e.login("alice", "pw").await;
        let (st, v) = if is_put {
            let m = json!({"name": "x", "image": "i"});
            put_json(&e, &c, "x", json!({"manifest": m, "etag": tag})).await
        } else {
            del(&e, &c, "x", &tag).await
        };
        assert_eq!(
            (st, code_of(&v)),
            (502, "upstream_outcome_unknown"),
            "{mode} put={is_put}"
        );
    }
}

#[tokio::test]
async fn a_failed_compare_get_blocks_the_write() {
    let e = env(Opts::default()).await;
    let (c, _) = user(&e, "alice", "admin").await;
    seed(&e, vec![manifest("alpha")]).await;
    let et = etag(&e, &c, "alpha").await;
    let before = stats(&e).await;
    let mut m = manifest("alpha");
    m["description"] = json!("changed");
    for is_put in [true, false] {
        e.ctl(
            "fail_next",
            json!({"path": "/admin/registry/tools/alpha", "method": "GET", "status": 500}),
        )
        .await;
        let (st, _) = if is_put {
            put_json(&e, &c, "alpha", json!({"manifest": m, "etag": et})).await
        } else {
            del(&e, &c, "alpha", &et).await
        };
        assert_eq!(st, 500, "put={is_put}");
        let (_, puts, deletes) = stats(&e).await;
        assert_eq!((puts, deletes), (before.1, before.2), "put={is_put}");
    }
    assert_eq!(
        json_get(&e, &c, "/api/tools/alpha").await.1["manifest"]["description"],
        "the alpha tool"
    );

    // An unreachable coordinator: the compare cannot happen, so the write is refused as unavailable.
    let dead = env(Opts {
        admin_url: Some("http://127.0.0.1:1".into()),
        ..Opts::default()
    })
    .await;
    let (id, _) = dead.state.sessions.create(
        uuid::Uuid::new_v4(),
        "alice",
        kc_approval_ui::secret::SecretString::new("t"),
    );
    let cookie = format!("kca_session={}", id.as_str());
    let (st, v) = put_json(&dead, &cookie, "alpha", json!({"manifest": m, "etag": et})).await;
    assert_eq!((st, code_of(&v)), (502, "upstream_unavailable"));
    let (st, v) = del(&dead, &cookie, "alpha", &et).await;
    assert_eq!((st, code_of(&v)), (502, "upstream_unavailable"));
}

#[tokio::test]
async fn unauthenticated_writes_are_401_and_touch_nothing() {
    let e = env(Opts::default()).await;
    seed(&e, vec![manifest("alpha")]).await;
    let before = e.tools_stats().await;
    let r = e
        .http
        .put(e.url("/api/tools/alpha"))
        .header("origin", &e.origin)
        .json(&json!({"manifest": manifest("alpha"), "etag": null}))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    let r = e
        .http
        .delete(e.url("/api/tools/alpha?etag=abc"))
        .header("origin", &e.origin)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
    assert_eq!(e.tools_stats().await, before);
}

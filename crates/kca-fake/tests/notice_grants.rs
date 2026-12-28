//! Contract tests of the fake's notice grants API (`/v1/notice-grants*`) and its controls.

use kca_fake::{Fake, FakeHandle};
use serde_json::{json, Value};

const KEYS: [&str; 5] = [
    "capability",
    "channel_instance",
    "conversation_ref",
    "created_at",
    "expires_at",
];
const FUTURE: &str = "2099-01-01T00:00:00.000Z";
const PAST: &str = "2001-01-01T00:00:00.000Z";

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

async fn stats(f: &FakeHandle) -> Value {
    read(
        client()
            .get(format!("{}/control/notice_grants_stats", f.control))
            .send()
            .await
            .unwrap(),
    )
    .await
    .1
}

async fn login(f: &FakeHandle, name: &str) -> String {
    ctl(f, "add_user", json!({"username": name, "password": "pw"})).await;
    let r = client()
        .post(format!("{}/v1/session", f.admin_url))
        .json(&json!({"type": "local", "username": name, "password": "pw"}))
        .send()
        .await
        .unwrap();
    let (st, body) = read(r).await;
    assert_eq!(st, 201);
    body["token"].as_str().unwrap().to_string()
}

/// A fake with user `u` signed in; returns the fake and the token.
async fn start() -> (FakeHandle, String) {
    let f = Fake::start().await;
    let t = login(&f, "u").await;
    (f, t)
}

fn grant(cap: &str, expires: &str) -> Value {
    json!({"capability": cap, "channel_instance": "sig", "conversation_ref": format!("ref-{cap}"), "expires_at": expires})
}

async fn seed(f: &FakeHandle, user: &str, grants: Vec<Value>) {
    ctl(
        f,
        "notice_grants_seed",
        json!({"user": user, "grants": grants}),
    )
    .await;
}

async fn call(
    f: &FakeHandle,
    method: reqwest::Method,
    tok: Option<&str>,
    path: &str,
) -> (u16, Value) {
    let mut r = client().request(method, format!("{}{path}", f.admin_url));
    if let Some(t) = tok {
        r = r.bearer_auth(t);
    }
    read(r.send().await.unwrap()).await
}

async fn get(f: &FakeHandle, tok: &str, path: &str) -> (u16, Value) {
    call(f, reqwest::Method::GET, Some(tok), path).await
}

async fn del(f: &FakeHandle, tok: &str, path: &str) -> (u16, Value) {
    call(f, reqwest::Method::DELETE, Some(tok), path).await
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
async fn list_serves_active_rows_in_capability_order_with_five_keys() {
    let (f, t) = start().await;
    seed(
        &f,
        "u",
        vec![
            grant("zeta", FUTURE),
            grant("alpha", FUTURE),
            grant("gone", PAST),
            grant("mid_2", FUTURE),
        ],
    )
    .await;
    let (st, page) = get(&f, &t, "/v1/notice-grants").await;
    assert_eq!(st, 200);
    assert_eq!(caps(&page), ["alpha", "mid_2", "zeta"]);
    assert_eq!(page["next_cursor"], Value::Null);
    let first = page["items"][0].as_object().unwrap();
    let mut keys: Vec<&str> = first.keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, KEYS);
    assert_eq!(first["expires_at"], FUTURE);
    let created = first["created_at"].as_str().unwrap();
    assert!(created.ends_with('Z') && created.len() == 24, "{created}");
}

#[tokio::test]
async fn pages_use_a_cursor() {
    let (f, t) = start().await;
    seed(
        &f,
        "u",
        vec![grant("a", FUTURE), grant("b", FUTURE), grant("c", FUTURE)],
    )
    .await;
    let (_, p1) = get(&f, &t, "/v1/notice-grants?limit=2").await;
    assert_eq!(caps(&p1), ["a", "b"]);
    let cur = p1["next_cursor"].as_str().unwrap();
    let (st, p2) = get(&f, &t, &format!("/v1/notice-grants?limit=2&cursor={cur}")).await;
    assert_eq!(st, 200);
    assert_eq!(caps(&p2), ["c"]);
    assert_eq!(p2["next_cursor"], Value::Null);
    let (st, v) = get(&f, &t, "/v1/notice-grants?cursor=garbage").await;
    assert_eq!((st, v["code"].as_str()), (400, Some("invalid_cursor")));
    let (st, v) = get(&f, &t, "/v1/notice-grants?limit=0").await;
    assert_eq!((st, v["code"].as_str()), (400, Some("invalid_limit")));
}

#[tokio::test]
async fn an_unknown_query_is_refused_on_all_three_routes() {
    let (f, t) = start().await;
    seed(&f, "u", vec![grant("a", FUTURE)]).await;
    for (m, path) in [
        (reqwest::Method::GET, "/v1/notice-grants?x=1"),
        (reqwest::Method::DELETE, "/v1/notice-grants/a?x=1"),
        (reqwest::Method::DELETE, "/v1/notice-grants?x=1"),
    ] {
        let (st, v) = call(&f, m, Some(&t), path).await;
        assert_eq!(
            (st, v["code"].as_str(), v["field"].as_str()),
            (400, Some("unknown_parameter"), Some("x")),
            "{path}"
        );
    }
    assert_eq!(caps(&get(&f, &t, "/v1/notice-grants").await.1), ["a"]);
}

#[tokio::test]
async fn deletes_are_204_with_or_without_a_row_and_remove_an_expired_one() {
    let (f, t) = start().await;
    seed(
        &f,
        "u",
        vec![grant("a", FUTURE), grant("b", FUTURE), grant("old", PAST)],
    )
    .await;
    let (st, body) = del(&f, &t, "/v1/notice-grants/a").await;
    assert_eq!((st, body), (204, Value::Null));
    assert_eq!(del(&f, &t, "/v1/notice-grants/a").await.0, 204);
    assert_eq!(del(&f, &t, "/v1/notice-grants/never").await.0, 204);
    assert_eq!(del(&f, &t, "/v1/notice-grants/old").await.0, 204);
    assert_eq!(caps(&get(&f, &t, "/v1/notice-grants").await.1), ["b"]);
    // The expired row is gone for good: seeding nothing new, a later grant of the name starts clean.
    assert_eq!(del(&f, &t, "/v1/notice-grants/B").await.0, 204);
    assert!(caps(&get(&f, &t, "/v1/notice-grants").await.1).is_empty());
    seed(&f, "u", vec![grant("x", FUTURE), grant("y", FUTURE)]).await;
    let (st, body) = del(&f, &t, "/v1/notice-grants").await;
    assert_eq!((st, body), (204, Value::Null));
    assert_eq!(del(&f, &t, "/v1/notice-grants").await.0, 204);
    assert!(caps(&get(&f, &t, "/v1/notice-grants").await.1).is_empty());
}

#[tokio::test]
async fn rows_belong_to_their_owner() {
    let (f, t) = start().await;
    let other = login(&f, "v").await;
    seed(&f, "u", vec![grant("a", FUTURE)]).await;
    seed(&f, "v", vec![grant("b", FUTURE)]).await;
    assert_eq!(caps(&get(&f, &t, "/v1/notice-grants").await.1), ["a"]);
    assert_eq!(caps(&get(&f, &other, "/v1/notice-grants").await.1), ["b"]);
    assert_eq!(del(&f, &other, "/v1/notice-grants/a").await.0, 204);
    assert_eq!(caps(&get(&f, &t, "/v1/notice-grants").await.1), ["a"]);
    assert_eq!(del(&f, &other, "/v1/notice-grants").await.0, 204);
    assert_eq!(caps(&get(&f, &t, "/v1/notice-grants").await.1), ["a"]);
    assert!(caps(&get(&f, &other, "/v1/notice-grants").await.1).is_empty());
}

#[tokio::test]
async fn a_bad_capability_name_is_400_and_touches_nothing() {
    let (f, t) = start().await;
    seed(&f, "u", vec![grant("a", FUTURE), grant("all_2", FUTURE)]).await;
    for seg in [
        "all",
        "ALL",
        "__x",
        &"a".repeat(62),
        "x.y",
        "scanner%E2%84%AA",
    ] {
        let (st, v) = del(&f, &t, &format!("/v1/notice-grants/{seg}")).await;
        assert_eq!(
            (st, v["code"].as_str(), v["field"].as_str()),
            (400, Some("invalid_capability"), Some("capability")),
            "{seg}"
        );
        assert_eq!(
            v["message"], "`capability` is not a capability name",
            "{seg}"
        );
    }
    assert_eq!(
        caps(&get(&f, &t, "/v1/notice-grants").await.1),
        ["a", "all_2"]
    );
}

#[tokio::test]
async fn no_live_bearer_is_401() {
    let (f, _t) = start().await;
    for (m, p) in [
        (reqwest::Method::GET, "/v1/notice-grants"),
        (reqwest::Method::DELETE, "/v1/notice-grants"),
        (reqwest::Method::DELETE, "/v1/notice-grants/a"),
    ] {
        let (st, v) = call(&f, m.clone(), None, p).await;
        assert_eq!((st, v["code"].as_str()), (401, Some("unauthorized")), "{p}");
        let (st, _) = call(&f, m, Some("junk"), p).await;
        assert_eq!(st, 401, "{p}");
    }
    let s = stats(&f).await;
    assert_eq!(s["list"], 0);
    assert_eq!(s["delete_one"], 0);
    assert_eq!(s["delete_all"], 0);
}

#[tokio::test]
async fn api_keys_need_the_approvals_flag() {
    let (f, _t) = start().await;
    seed(&f, "u", vec![grant("a", FUTURE)]).await;
    let plain = ctl(
        &f,
        "notice_grants_mint_key",
        json!({"user": "u", "approvals": false}),
    )
    .await["token"]
        .as_str()
        .unwrap()
        .to_string();
    let flagged = ctl(
        &f,
        "notice_grants_mint_key",
        json!({"user": "u", "approvals": true}),
    )
    .await["token"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(plain.starts_with("kcak_") && flagged.starts_with("kcak_"));
    for (m, p) in [
        (reqwest::Method::GET, "/v1/notice-grants"),
        (reqwest::Method::DELETE, "/v1/notice-grants"),
        (reqwest::Method::DELETE, "/v1/notice-grants/a"),
    ] {
        let (st, v) = call(&f, m, Some(&plain), p).await;
        assert_eq!(
            (st, v["code"].as_str()),
            (403, Some("approvals_key_required")),
            "{p}"
        );
        assert_eq!(
            v["message"],
            "this API key cannot use the notice grants API; create one with \"approvals\": true"
        );
    }
    let (st, page) = get(&f, &flagged, "/v1/notice-grants").await;
    assert_eq!((st, caps(&page)), (200, vec!["a".to_string()]));
    // The key is only for these routes: other routes do not know it.
    assert_eq!(get(&f, &flagged, "/v1/approvals").await.0, 401);
    let (st, _) = ctl_raw(
        &f,
        "notice_grants_mint_key",
        json!({"user": "nobody", "approvals": true}),
    )
    .await;
    assert_eq!(st, 404);
}

#[tokio::test]
async fn other_methods_are_405() {
    let (f, t) = start().await;
    for (m, p) in [
        (reqwest::Method::POST, "/v1/notice-grants"),
        (reqwest::Method::PUT, "/v1/notice-grants"),
        (reqwest::Method::PATCH, "/v1/notice-grants"),
        (reqwest::Method::POST, "/v1/notice-grants/a"),
        (reqwest::Method::PUT, "/v1/notice-grants/a"),
        (reqwest::Method::PATCH, "/v1/notice-grants/a"),
        (reqwest::Method::GET, "/v1/notice-grants/a"),
    ] {
        let (st, v) = call(&f, m.clone(), Some(&t), p).await;
        assert_eq!(
            (st, v["code"].as_str()),
            (405, Some("method_not_allowed")),
            "{m} {p}"
        );
    }
}

#[tokio::test]
async fn an_injected_failure_hits_the_next_deletes_and_recovers() {
    let (f, t) = start().await;
    seed(&f, "u", vec![grant("a", FUTURE)]).await;
    ctl(&f, "notice_grants_fail", json!({"n": 2, "status": 503})).await;
    for p in ["/v1/notice-grants/a", "/v1/notice-grants"] {
        let (st, v) = del(&f, &t, p).await;
        assert_eq!((st, v["code"].as_str()), (503, Some("injected")), "{p}");
    }
    assert_eq!(caps(&get(&f, &t, "/v1/notice-grants").await.1), ["a"]);
    assert_eq!(del(&f, &t, "/v1/notice-grants/a").await.0, 204);
    ctl(&f, "notice_grants_fail", json!({"n": 5, "status": 500})).await;
    ctl(&f, "notice_grants_fail", json!({"n": 0, "status": 500})).await;
    assert_eq!(del(&f, &t, "/v1/notice-grants").await.0, 204);
    let (st, _) = ctl_raw(&f, "notice_grants_fail", json!({"n": 1, "status": 200})).await;
    assert_eq!(st, 400);
}

#[tokio::test]
async fn a_list_failure_is_queued_per_route() {
    let (f, t) = start().await;
    seed(&f, "u", vec![grant("a", FUTURE)]).await;
    ctl(
        &f,
        "notice_grants_fail",
        json!({"n": 1, "status": 404, "route": "list"}),
    )
    .await;
    assert_eq!(
        del(&f, &t, "/v1/notice-grants/a").await.0,
        204,
        "deletes are not hit"
    );
    assert_eq!(get(&f, &t, "/v1/notice-grants").await.0, 404);
    assert_eq!(get(&f, &t, "/v1/notice-grants").await.0, 200);
    let (st, _) = ctl_raw(
        &f,
        "notice_grants_fail",
        json!({"n": 1, "status": 500, "route": "nope"}),
    )
    .await;
    assert_eq!(st, 400);
}

#[tokio::test]
async fn stats_count_authenticated_requests_and_the_last_deletion() {
    let (f, t) = start().await;
    get(&f, &t, "/v1/notice-grants").await;
    get(&f, &t, "/v1/notice-grants").await;
    del(&f, &t, "/v1/notice-grants/Scanner").await;
    del(&f, &t, "/v1/notice-grants/__x").await;
    del(&f, &t, "/v1/notice-grants").await;
    call(&f, reqwest::Method::GET, None, "/v1/notice-grants").await;
    let s = stats(&f).await;
    assert_eq!(
        s,
        json!({"list": 2, "delete_one": 2, "delete_all": 1, "last_deleted": "scanner", "last_query": "", "last_body_len": 0})
    );
}

#[tokio::test]
async fn a_bad_seed_is_400_and_stores_nothing() {
    let (f, t) = start().await;
    let bad = [
        json!({"user": "u", "grants": [grant("a", FUTURE), grant("Bad", FUTURE)]}),
        json!({"user": "u", "grants": [grant("a", FUTURE), grant("all", FUTURE)]}),
        json!({"user": "u", "grants": [grant("a", FUTURE), grant("b", "not a time")]}),
        json!({"user": "u", "grants": [{"capability": "b", "channel_instance": "s", "conversation_ref": "r", "created_at": "x", "expires_at": FUTURE}]}),
    ];
    for b in bad {
        let (st, _) = ctl_raw(&f, "notice_grants_seed", b).await;
        assert_eq!(st, 400);
    }
    let (st, _) = ctl_raw(
        &f,
        "notice_grants_seed",
        json!({"user": "nobody", "grants": []}),
    )
    .await;
    assert_eq!(st, 404);
    assert!(caps(&get(&f, &t, "/v1/notice-grants").await.1).is_empty());
}

#[tokio::test]
async fn hostile_text_is_served_verbatim() {
    let (f, t) = start().await;
    let hostile = "<img src=x onerror=alert(1)>\u{202e}".to_string() + &"x".repeat(10_000);
    seed(
        &f,
        "u",
        vec![json!({"capability": "a", "channel_instance": "", "conversation_ref": hostile, "expires_at": FUTURE})],
    )
    .await;
    let (_, page) = get(&f, &t, "/v1/notice-grants").await;
    assert_eq!(page["items"][0]["conversation_ref"], hostile);
    assert_eq!(page["items"][0]["channel_instance"], "");
}

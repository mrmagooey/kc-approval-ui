//! The tasks BFF routes against `kca-fake`: the query whitelist, the id rule, error passthrough, the withheld
//! `result_content` and the grants core reports. Every wait is bounded by the harness.

mod common;

use common::*;
use serde_json::{json, Value};

const OP: [(&str, &str); 2] = [("admin:tasks", "read"), ("admin:agent_runs", "read")];

fn grants(g: &[(&str, &str)]) -> Value {
    json!({"permissions": g.iter().map(|(r, v)| json!({"resource": r, "verb": v})).collect::<Vec<_>>()})
}

/// An app with a signed-in user holding `g`; returns the cookie.
async fn user(e: &Env, name: &str, g: &[(&str, &str)]) -> String {
    e.add_user_with(name, "pw", grants(g)).await;
    e.login(name, "pw").await.0
}

async fn json_get(e: &Env, cookie: &str, path: &str) -> (u16, Value) {
    let r = e.get(path, cookie).send().await.unwrap();
    (r.status().as_u16(), r.json().await.unwrap_or_default())
}

async fn stats(e: &Env) -> Value {
    e.http
        .get(format!("{}/control/tasks_stats", e.fake.control))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap()
}

async fn seed(e: &Env, tasks: Value) -> Vec<String> {
    let v = e.ctl("tasks_seed", json!({"tasks": tasks})).await;
    v["ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i.as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn the_query_whitelist_forwards_only_known_keys() {
    let e = env(Opts::default()).await;
    let c = user(&e, "alice", &OP).await;
    seed(&e, json!([{"user": "alice", "capability": "scanner"}, {"user": "alice", "capability": "scanner"}])).await;

    // A first page for a real cursor.
    let (st, p1) = json_get(&e, &c, "/api/tasks?limit=1").await;
    assert_eq!(st, 200);
    let cursor = p1["next_cursor"].as_str().unwrap().to_string();

    let (st, p2) = json_get(
        &e,
        &c,
        &format!("/api/tasks?cursor={cursor}&limit=5&user=alice&capability=scanner&source=capability&status=running&evil=1&token=x&status=failed&parent_task=zzz"),
    )
    .await;
    assert_eq!(st, 200, "{p2}");
    assert_eq!(p2["items"].as_array().unwrap().len(), 1);
    let s = stats(&e).await;
    assert_eq!(
        s["list"]["last_query_pairs"],
        json!([
            ["status", "running"],
            ["source", "capability"],
            ["capability", "scanner"],
            ["user", "alice"],
            ["limit", "5"],
            ["cursor", cursor]
        ])
    );
    assert_eq!(s["list"]["last_query"].as_array().unwrap().len(), 6);

    // Only the unknown keys: nothing but the default limit reaches core.
    let (st, _) = json_get(&e, &c, "/api/tasks?evil=1&parent_task=x").await;
    assert_eq!(st, 200);
    assert_eq!(
        stats(&e).await["list"]["last_query_pairs"],
        json!([["limit", "50"]])
    );
}

#[tokio::test]
async fn bad_values_are_the_bffs_own_400_before_any_upstream_call() {
    let e = env(Opts::default()).await;
    let c = user(&e, "alice", &OP).await;
    let long = "a".repeat(513);
    let cases = [
        ("status=weird", "status"),
        ("status=", "status"),
        ("source=usage", "source"),
        ("capability=Bad%20Name", "capability"),
        ("capability=a__b", "capability"),
        ("user=Alice", "user"),
        ("user=a%2Fb", "user"),
        ("limit=0", "limit"),
        ("limit=201", "limit"),
        ("limit=abc", "limit"),
        ("limit=", "limit"),
        ("cursor=a%20b", "cursor"),
        ("cursor=a.b", "cursor"),
        (&format!("cursor={long}"), "cursor"),
    ];
    for (q, field) in cases {
        let (st, v) = json_get(&e, &c, &format!("/api/tasks?{q}")).await;
        assert_eq!(
            (st, v["code"].as_str(), v["field"].as_str()),
            (400, Some(format!("invalid_{field}").as_str()), Some(field)),
            "{q}"
        );
        assert!(v["message"].is_string());
    }
    let s = stats(&e).await;
    assert_eq!(s["list"]["requests"], 0, "no request reached core");
}

#[tokio::test]
async fn limit_defaults_to_50_and_is_capped_at_200() {
    let e = env(Opts::default()).await;
    let c = user(&e, "alice", &OP).await;
    assert_eq!(json_get(&e, &c, "/api/tasks").await.0, 200);
    assert_eq!(
        stats(&e).await["list"]["last_query_pairs"],
        json!([["limit", "50"]])
    );
    assert_eq!(json_get(&e, &c, "/api/tasks?limit=200").await.0, 200);
    assert_eq!(
        stats(&e).await["list"]["last_query_pairs"],
        json!([["limit", "200"]])
    );
    assert_eq!(json_get(&e, &c, "/api/tasks?limit=1").await.0, 200);
    assert_eq!(
        stats(&e).await["list"]["last_query_pairs"],
        json!([["limit", "1"]])
    );
    assert_eq!(json_get(&e, &c, "/api/tasks?limit=201").await.0, 400);
    assert_eq!(json_get(&e, &c, "/api/tasks?limit=500").await.0, 400);
    // 50 rows of 60 come back on the default page.
    let many: Vec<Value> = (0..60).map(|_| json!({})).collect();
    seed(&e, Value::Array(many)).await;
    let (_, v) = json_get(&e, &c, "/api/tasks").await;
    assert_eq!(v["items"].as_array().unwrap().len(), 50);
    assert!(v["next_cursor"].is_string());
}

#[tokio::test]
async fn the_id_must_be_a_uuid() {
    let e = env(Opts::default()).await;
    let c = user(&e, "alice", &OP).await;
    let id = seed(&e, json!([{}])).await.remove(0);
    let simple = id.replace('-', "");
    for bad in [
        "not-a-uuid".to_string(),
        "%ff".to_string(),
        "%zz".to_string(),
        simple,
        format!("%7B{id}%7D"),
        format!("{id}x"),
        "1".to_string(),
    ] {
        for suffix in ["", "/tree"] {
            let (st, v) = json_get(&e, &c, &format!("/api/tasks/{bad}{suffix}")).await;
            assert_eq!(
                (st, v["code"].as_str()),
                (404, Some("not_found")),
                "{bad}{suffix}"
            );
        }
    }
    let s = stats(&e).await;
    assert_eq!(
        (s["get"]["requests"].clone(), s["tree"]["requests"].clone()),
        (json!(0), json!(0))
    );
    // The uppercase spelling of a real id is still a UUID; core answers for it.
    let (st, v) = json_get(&e, &c, &format!("/api/tasks/{}", id.to_uppercase())).await;
    assert_eq!((st, v["id"].as_str()), (200, Some(id.as_str())));
}

#[tokio::test]
async fn core_errors_pass_through_with_code_message_and_field() {
    let e = env(Opts::default()).await;
    let c = user(&e, "alice", &OP).await;
    // A well-formed user core does not know: core's 404 names the field.
    let (st, v) = json_get(&e, &c, "/api/tasks?user=nobody").await;
    assert_eq!(
        (st, v["code"].as_str(), v["field"].as_str()),
        (404, Some("not_found"), Some("user"))
    );
    assert!(v["message"].is_string());
    // An unknown task.
    let (st, v) = json_get(&e, &c, &format!("/api/tasks/{}", uuid::Uuid::new_v4())).await;
    assert_eq!((st, v["code"].as_str()), (404, Some("not_found")));
    // A core failure: status, code and message pass; nothing else does.
    e.ctl(
        "tasks_fail",
        json!({"route": "list", "n": 1, "status": 503}),
    )
    .await;
    let (st, v) = json_get(&e, &c, "/api/tasks").await;
    assert_eq!(
        (st, v["code"].as_str(), v["message"].as_str()),
        (503, Some("injected"), Some("an injected failure"))
    );
    // A body with more members is reduced to the whitelist.
    e.ctl(
        "fail_next",
        json!({"path": "/admin/tasks", "status": 400, "body": {"code": "invalid_status", "message": "m", "field": "status", "secret": "S"}}),
    )
    .await;
    let (st, v) = json_get(&e, &c, "/api/tasks").await;
    assert_eq!(st, 400);
    assert_eq!(
        v,
        json!({"code": "invalid_status", "message": "m", "field": "status"})
    );
    // A 401 from core ends the session.
    e.ctl(
        "tasks_fail",
        json!({"route": "list", "n": 1, "status": 401}),
    )
    .await;
    let (st, v) = json_get(&e, &c, "/api/tasks").await;
    assert_eq!((st, v["code"].as_str()), (401, Some("session_expired")));
    assert_eq!(e.get("/api/me", &c).send().await.unwrap().status(), 401);
}

#[tokio::test]
async fn core_grants_decide_and_the_message_is_core_s() {
    let e = env(Opts::default()).await;
    let none = user(&e, "plain", &[]).await;
    let (st, v) = json_get(&e, &none, "/api/tasks").await;
    assert_eq!((st, v["code"].as_str()), (403, Some("forbidden")));
    assert!(v["message"].as_str().unwrap().contains("admin:tasks"));
    let id = seed(&e, json!([{}])).await.remove(0);
    assert_eq!(
        json_get(&e, &none, &format!("/api/tasks/{id}")).await.0,
        403
    );
    // The 403 body is the whitelist: no required_* members.
    assert_eq!(v.as_object().unwrap().len(), 2);
}

#[tokio::test]
async fn the_tree_403_passes_through_with_the_missing_grant_named() {
    let e = env(Opts::default()).await;
    let c = user(&e, "alice", &[("admin:tasks", "read")]).await;
    let id = seed(&e, json!([{}])).await.remove(0);
    assert_eq!(json_get(&e, &c, &format!("/api/tasks/{id}")).await.0, 200);
    assert_eq!(json_get(&e, &c, "/api/tasks").await.0, 200);
    let (st, v) = json_get(&e, &c, &format!("/api/tasks/{id}/tree")).await;
    assert_eq!((st, v["code"].as_str()), (403, Some("forbidden")));
    assert!(
        v["message"].as_str().unwrap().contains("admin:agent_runs"),
        "{v}"
    );
}

#[tokio::test]
async fn the_tree_and_the_detail_pass_core_s_answer_through() {
    let e = env(Opts::default()).await;
    let c = user(&e, "alice", &OP).await;
    let id = seed(
        &e,
        json!([{"user": "alice", "progress": "indexing", "capability": "scanner"}]),
    )
    .await
    .remove(0);
    e.ctl(
        "tasks_children",
        json!({"id": id, "children": [{"profile": "worker", "progress": "p"}, {"kind": "tool_call"}]}),
    )
    .await;
    let (st, d) = json_get(&e, &c, &format!("/api/tasks/{id}")).await;
    assert_eq!(st, 200);
    assert_eq!(
        (
            d["id"].as_str(),
            d["capability"].as_str(),
            d["progress"].as_str()
        ),
        (Some(id.as_str()), Some("scanner"), Some("indexing"))
    );
    assert_eq!(d["user"]["username"], "alice");
    let (st, t) = json_get(&e, &c, &format!("/api/tasks/{id}/tree")).await;
    assert_eq!(st, 200);
    assert_eq!(t["task"]["id"], id.as_str());
    assert_eq!(t["children"].as_array().unwrap().len(), 2);
    assert_eq!(t["truncated"], false);
    // The upstream path is the canonical one.
    assert_eq!(stats(&e).await["get"]["requests"], 1);
    assert_eq!(stats(&e).await["tree"]["requests"], 1);
}

#[tokio::test]
async fn result_content_never_reaches_the_browser() {
    const SECRET: &str = "CANARY-RESULT-CONTENT-77";
    let e = env(Opts::default()).await;
    let c = user(&e, "alice", &OP).await;
    let id = seed(&e, json!([{"result_content": {"text": SECRET}}]))
        .await
        .remove(0);
    // Core's detail does carry it (the fake serves it as core does).
    let token = e
        .state
        .sessions
        .get(&e.login("alice", "pw").await.1)
        .unwrap()
        .token
        .expose()
        .to_string();
    let direct: Value = e
        .http
        .get(format!("{}/admin/tasks/{id}", e.fake.admin_url))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    assert!(
        direct.to_string().contains(SECRET),
        "the premise: core serves result_content"
    );

    for path in [
        format!("/api/tasks/{id}"),
        "/api/tasks".to_string(),
        format!("/api/tasks/{id}/tree"),
    ] {
        let r = e.get(&path, &c).send().await.unwrap();
        assert_eq!(r.status(), 200, "{path}");
        let text = r.text().await.unwrap();
        assert!(!text.contains(SECRET), "{path}: {text}");
        assert!(!text.contains("result_content"), "{path}: {text}");
    }
    // Only the member is stripped: text that mentions its name is untouched (the unit tests cover every depth).
    e.ctl(
        "tasks_update",
        json!({"id": id, "set": {"progress": "result_content stays as text"}}),
    )
    .await;
    let (_, d) = json_get(&e, &c, &format!("/api/tasks/{id}")).await;
    assert_eq!(d["progress"], "result_content stays as text");
    assert!(d.get("result_content").is_none());
}

#[tokio::test]
async fn no_session_is_401() {
    let e = env(Opts::default()).await;
    let id = uuid::Uuid::new_v4();
    for path in [
        "/api/tasks".to_string(),
        format!("/api/tasks/{id}"),
        format!("/api/tasks/{id}/tree"),
        "/api/tasks/not-a-uuid".to_string(),
        "/api/tasks?limit=0".to_string(),
    ] {
        let r = e.http.get(e.url(&path)).send().await.unwrap();
        assert_eq!(r.status(), 401, "{path}");
    }
    assert_eq!(stats(&e).await["list"]["requests"], 0);
    let r = e
        .get("/api/tasks", "kca_session=garbage")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), 401);
}

#[tokio::test]
async fn an_unreachable_upstream_is_502() {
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
    let one = uuid::Uuid::new_v4();
    for path in [
        "/api/tasks".to_string(),
        format!("/api/tasks/{one}"),
        format!("/api/tasks/{one}/tree"),
    ] {
        let (st, v) = json_get(&dead, &cookie, &path).await;
        assert_eq!(
            (st, v["code"].as_str()),
            (502, Some("upstream_unavailable")),
            "{path}"
        );
    }
}

#[tokio::test]
async fn a_2xx_body_that_is_not_json_is_502() {
    use axum::response::IntoResponse;
    let stub = async {
        let app = axum::Router::new().fallback(|| async {
            ([("content-type", "application/json")], "not json").into_response()
        });
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", l.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
        url
    }
    .await;
    let e = env(Opts {
        admin_url: Some(stub),
        ..Opts::default()
    })
    .await;
    let (id, _) = e.state.sessions.create(
        uuid::Uuid::new_v4(),
        "alice",
        kc_approval_ui::secret::SecretString::new("t"),
    );
    let cookie = format!("kca_session={}", id.as_str());
    let (st, v) = json_get(&e, &cookie, "/api/tasks").await;
    assert_eq!(
        (st, v["code"].as_str()),
        (502, Some("upstream_unavailable"))
    );
}

//! Contract tests of the fake's background task admin API (`/admin/tasks*`) and its controls.

use std::time::{Duration, Instant};

use kca_fake::{Fake, FakeHandle};
use serde_json::{json, Value};

const MEMBERS: [&str; 30] = [
    "id",
    "source",
    "capability",
    "external_id",
    "user",
    "channel_instance",
    "conversation_ref",
    "origin_turn_id",
    "description",
    "status",
    "delivery",
    "delivery_attempts",
    "delivery_reason",
    "created_at",
    "deadline_at",
    "ended_at",
    "delivered_at",
    "group",
    "cancelled_by",
    "cancel_reason",
    "progress",
    "progress_at",
    "result_is_error",
    "result_preview",
    "result_filtered",
    "result_pruned_at",
    "nested_calls",
    "parent_task",
    "budget",
    "spent",
];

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
    let r = client()
        .get(format!("{}/control/tasks_stats", f.control))
        .send()
        .await
        .unwrap();
    read(r).await.1
}

/// A fake with a user holding the given `(resource, verb)` grants; returns the fake and the user's token.
async fn with_grants(grants: &[(&str, &str)]) -> (FakeHandle, String) {
    let f = Fake::start().await;
    let perms: Vec<Value> = grants
        .iter()
        .map(|(r, v)| json!({"resource": r, "verb": v}))
        .collect();
    ctl(
        &f,
        "add_user",
        json!({"username": "u", "password": "pw", "permissions": perms}),
    )
    .await;
    let r = client()
        .post(format!("{}/v1/session", f.admin_url))
        .json(&json!({"type": "local", "username": "u", "password": "pw"}))
        .send()
        .await
        .unwrap();
    let (st, body) = read(r).await;
    assert_eq!(st, 201);
    let t = body["token"].as_str().unwrap().to_string();
    (f, t)
}

async fn operator() -> (FakeHandle, String) {
    with_grants(&[("admin:tasks", "read"), ("admin:agent_runs", "read")]).await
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

async fn seed(f: &FakeHandle, tasks: Value) -> Vec<String> {
    let v = ctl(f, "tasks_seed", json!({"tasks": tasks})).await;
    v["ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i.as_str().unwrap().to_string())
        .collect()
}

fn ids(page: &Value) -> Vec<String> {
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap().to_string())
        .collect()
}

#[tokio::test]
async fn list_is_newest_first_with_a_keyset_cursor() {
    let (f, t) = operator().await;
    let all = seed(&f, json!([{}, {}, {}, {}, {}])).await;
    let newest_first: Vec<String> = all.iter().rev().cloned().collect();

    let (st, page) = get(&f, &t, "/admin/tasks").await;
    assert_eq!(st, 200);
    assert_eq!(ids(&page), newest_first);
    assert_eq!(page["next_cursor"], Value::Null);

    let (_, p1) = get(&f, &t, "/admin/tasks?limit=2").await;
    assert_eq!(ids(&p1), newest_first[..2]);
    let c1 = p1["next_cursor"].as_str().unwrap();
    let (_, p2) = get(&f, &t, &format!("/admin/tasks?limit=2&cursor={c1}")).await;
    assert_eq!(ids(&p2), newest_first[2..4]);
    let c2 = p2["next_cursor"].as_str().unwrap();
    let (_, p3) = get(&f, &t, &format!("/admin/tasks?limit=2&cursor={c2}")).await;
    assert_eq!(ids(&p3), newest_first[4..]);
    assert_eq!(p3["next_cursor"], Value::Null);

    // The same creation time orders by id, descending.
    let same = "2026-01-01T00:00:00.000Z";
    let tied = seed(
        &f,
        json!([{"created_at": same}, {"created_at": same}, {"created_at": same}]),
    )
    .await;
    let mut want = tied.clone();
    want.sort();
    want.reverse();
    let (_, page) = get(&f, &t, "/admin/tasks?limit=500").await;
    assert_eq!(ids(&page)[5..], want, "ties break by id, descending");

    // The cursor is base64url of [micros, id].
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine;
    let raw = URL_SAFE_NO_PAD.decode(c1).unwrap();
    let parts: Vec<String> = serde_json::from_slice(&raw).unwrap();
    assert_eq!(parts.len(), 2);
    assert!(parts[0].parse::<i64>().is_ok());
    assert_eq!(parts[1], newest_first[1]);
}

#[tokio::test]
async fn limit_and_cursor_are_validated() {
    let (f, t) = operator().await;
    for bad in ["0", "501", "abc", "-1", ""] {
        let (st, b) = get(&f, &t, &format!("/admin/tasks?limit={bad}")).await;
        assert_eq!(
            (st, b["code"].as_str(), b["field"].as_str()),
            (400, Some("invalid_limit"), Some("limit")),
            "{bad:?}"
        );
    }
    for bad in ["!!", "e30", "WzEsMl0"] {
        let (st, b) = get(&f, &t, &format!("/admin/tasks?cursor={bad}")).await;
        assert_eq!(
            (st, b["code"].as_str(), b["field"].as_str()),
            (400, Some("invalid_cursor"), Some("cursor")),
            "{bad:?}"
        );
    }
    assert_eq!(get(&f, &t, "/admin/tasks?limit=500").await.0, 200);
}

#[tokio::test]
async fn source_and_capability_filters_follow_core() {
    let (f, t) = operator().await;
    let ids_seeded = seed(
        &f,
        json!([
            {"source": "capability", "capability": "scanner"},
            {"source": "capability", "capability": "mailer"},
            {"source": "job", "capability": "echo"},
            {"source": "agent", "capability": "worker"},
        ]),
    )
    .await;
    let q = |s: &str| format!("/admin/tasks?{s}");
    let (_, p) = get(&f, &t, &q("source=capability")).await;
    assert_eq!(ids(&p).len(), 2);
    let (_, p) = get(&f, &t, &q("source=job")).await;
    assert_eq!(ids(&p), [ids_seeded[2].clone()]);
    let (_, p) = get(&f, &t, &q("source=agent")).await;
    assert_eq!(ids(&p), [ids_seeded[3].clone()]);
    let (_, p) = get(&f, &t, &q("capability=scanner")).await;
    assert_eq!(ids(&p), [ids_seeded[0].clone()]);
    let (_, p) = get(&f, &t, &q("capability=scanner&source=capability")).await;
    assert_eq!(ids(&p), [ids_seeded[0].clone()]);
    // `capability` implies the source: a job row named like a capability is not matched.
    let (_, p) = get(&f, &t, &q("capability=echo")).await;
    assert_eq!(
        ids(&p),
        Vec::<String>::new(),
        "capability implies source=capability"
    );
    // An unknown, well-formed name is an empty page.
    let (st, p) = get(&f, &t, &q("capability=nosuch")).await;
    assert_eq!(
        (st, ids(&p), p["next_cursor"].clone()),
        (200, vec![], Value::Null)
    );

    for (query, code, field) in [
        ("source=usage", "invalid_source", "source"),
        ("source=", "invalid_source", "source"),
        ("capability=Bad%20Name", "invalid_capability", "capability"),
        ("capability=a__b", "invalid_capability", "capability"),
        ("capability=", "invalid_capability", "capability"),
        (
            "capability=echo&source=job",
            "conflicting_parameters",
            "capability",
        ),
        (
            "capability=echo&source=agent",
            "conflicting_parameters",
            "capability",
        ),
        ("status=weird", "invalid_status", "status"),
        ("parent_task=nope", "invalid_id", "parent_task"),
    ] {
        let (st, b) = get(&f, &t, &q(query)).await;
        assert_eq!(
            (st, b["code"].as_str(), b["field"].as_str()),
            (400, Some(code), Some(field)),
            "{query}"
        );
    }
    let long = "a".repeat(62);
    let (st, b) = get(&f, &t, &q(&format!("capability={long}"))).await;
    assert_eq!((st, b["code"].as_str()), (400, Some("invalid_capability")));
}

#[tokio::test]
async fn the_user_and_parent_filters() {
    let (f, t) = operator().await;
    ctl(
        &f,
        "add_user",
        json!({"username": "alice", "password": "x"}),
    )
    .await;
    ctl(&f, "add_user", json!({"username": "bob", "password": "x"})).await;
    let parent = seed(&f, json!([{"user": "alice", "external_id": "root"}])).await;
    let kids = seed(
        &f,
        json!([{"user": "alice", "parent_task": parent[0]}, {"user": "bob"}]),
    )
    .await;
    let (_, p) = get(&f, &t, "/admin/tasks?user=bob").await;
    assert_eq!(ids(&p), [kids[1].clone()]);
    let (_, p) = get(&f, &t, &format!("/admin/tasks?parent_task={}", parent[0])).await;
    assert_eq!(ids(&p), [kids[0].clone()]);
    assert_eq!(
        p["items"][0]["parent_task"],
        json!({"id": parent[0], "external_id": "root"})
    );
    let (st, b) = get(&f, &t, "/admin/tasks?user=nobody").await;
    assert_eq!(
        (st, b["code"].as_str(), b["field"].as_str()),
        (404, Some("not_found"), Some("user"))
    );
    assert_eq!(p["items"][0]["user"]["username"], "alice");
}

#[tokio::test]
async fn status_is_the_stored_status() {
    let (f, t) = operator().await;
    let id = seed(
        &f,
        json!([{"status": "running", "deadline_at": "2020-01-01T00:00:00.000Z"}]),
    )
    .await;
    let (_, p) = get(&f, &t, "/admin/tasks").await;
    assert_eq!(p["items"][0]["status"], "running", "no effective status");
    let (_, p) = get(&f, &t, "/admin/tasks?status=running").await;
    assert_eq!(ids(&p), id);
    let (_, p) = get(&f, &t, "/admin/tasks?status=timed_out").await;
    assert_eq!(ids(&p), Vec::<String>::new());
    let (_, one) = get(&f, &t, &format!("/admin/tasks/{}", id[0])).await;
    assert_eq!(one["status"], "running");
}

#[tokio::test]
async fn scrubbed_erased_rows_are_listed() {
    let (f, t) = operator().await;
    let id = seed(
        &f,
        json!([{"conversation_ref": "erased:principal", "description": null, "user": null, "status": "cancelled", "cancelled_by": null}]),
    )
    .await;
    let (_, p) = get(&f, &t, "/admin/tasks").await;
    assert_eq!(ids(&p), id);
    assert_eq!(p["items"][0]["conversation_ref"], "erased:principal");
    assert_eq!(
        p["items"][0]["user"]["username"],
        Value::Null,
        "an unreadable user is a reference with a null name"
    );
    let (st, one) = get(&f, &t, &format!("/admin/tasks/{}", id[0])).await;
    assert_eq!(st, 200);
    assert_eq!(one["conversation_ref"], "erased:principal");
}

#[tokio::test]
async fn the_grant_model() {
    // No grant: 403 in core's shape, and nothing is counted.
    let (f, t) = with_grants(&[]).await;
    let id = seed(&f, json!([{}])).await.remove(0);
    for path in [
        "/admin/tasks".to_string(),
        format!("/admin/tasks/{id}"),
        format!("/admin/tasks/{id}/tree"),
    ] {
        let (st, b) = get(&f, &t, &path).await;
        assert_eq!(st, 403, "{path}");
        assert_eq!(b["code"], "forbidden");
        assert!(b["message"].is_string());
        assert_eq!(b["required_permission"], "admin:tasks");
        assert_eq!(b["required_verb"], "read");
    }
    let s = stats(&f).await;
    assert_eq!(
        (
            s["list"]["requests"].clone(),
            s["get"]["requests"].clone(),
            s["tree"]["requests"].clone()
        ),
        (json!(0), json!(0), json!(0)),
        "refusals are not counted"
    );
    // No token: 401.
    let r = client()
        .get(format!("{}/admin/tasks", f.admin_url))
        .send()
        .await
        .unwrap();
    assert_eq!(read(r).await.0, 401);

    // admin:tasks read lists and reads one; the tree needs agent_runs too, and names it.
    let (f, t) = with_grants(&[("admin:tasks", "read")]).await;
    let id = seed(&f, json!([{}])).await.remove(0);
    assert_eq!(get(&f, &t, "/admin/tasks").await.0, 200);
    assert_eq!(get(&f, &t, &format!("/admin/tasks/{id}")).await.0, 200);
    let (st, b) = get(&f, &t, &format!("/admin/tasks/{id}/tree")).await;
    assert_eq!(st, 403);
    assert_eq!(
        (
            b["required_permission"].as_str(),
            b["required_verb"].as_str()
        ),
        (Some("admin:agent_runs"), Some("read"))
    );
    assert!(b["message"].as_str().unwrap().contains("admin:agent_runs"));
    // The id parse comes first: a bad id is 400 even without the second grant.
    let (st, b) = get(&f, &t, "/admin/tasks/not-a-uuid/tree").await;
    assert_eq!(
        (st, b["code"].as_str(), b["field"].as_str()),
        (400, Some("invalid_id"), Some("id"))
    );
    // The second grant is checked before any row is read: an unknown id is 403, not 404.
    let (st, _) = get(
        &f,
        &t,
        &format!("/admin/tasks/{}/tree", uuid::Uuid::new_v4()),
    )
    .await;
    assert_eq!(st, 403);
    assert_eq!(stats(&f).await["tree"]["requests"], 0);

    // Only agent_runs: the list is refused.
    let (f, t) = with_grants(&[("admin:agent_runs", "read")]).await;
    assert_eq!(get(&f, &t, "/admin/tasks").await.0, 403);

    // admin:* read, and admin implying read, pass everything.
    for grants in [
        vec![("admin:*", "read")],
        vec![("admin:tasks", "admin"), ("admin:agent_runs", "admin")],
    ] {
        let (f, t) = with_grants(&grants).await;
        let id = seed(&f, json!([{}])).await.remove(0);
        assert_eq!(get(&f, &t, "/admin/tasks").await.0, 200, "{grants:?}");
        assert_eq!(
            get(&f, &t, &format!("/admin/tasks/{id}/tree")).await.0,
            200,
            "{grants:?}"
        );
    }
    // invoke is not read.
    let (f, t) = with_grants(&[("admin:tasks", "invoke")]).await;
    assert_eq!(get(&f, &t, "/admin/tasks").await.0, 403);

    // bare_403: the same refusals with an empty body.
    let (f, t) = with_grants(&[]).await;
    ctl(&f, "set_bare_403", json!({"on": true})).await;
    let r = client()
        .get(format!("{}/admin/tasks", f.admin_url))
        .bearer_auth(&t)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 403);
    assert!(r.text().await.unwrap().is_empty());
}

#[tokio::test]
async fn detail_and_tree_errors() {
    let (f, t) = operator().await;
    let (st, b) = get(&f, &t, "/admin/tasks/zzz").await;
    assert_eq!(
        (st, b["code"].as_str(), b["field"].as_str()),
        (400, Some("invalid_id"), Some("id"))
    );
    let (st, b) = get(&f, &t, &format!("/admin/tasks/{}", uuid::Uuid::new_v4())).await;
    assert_eq!((st, b["code"].as_str()), (404, Some("not_found")));
    let (st, b) = get(
        &f,
        &t,
        &format!("/admin/tasks/{}/tree", uuid::Uuid::new_v4()),
    )
    .await;
    assert_eq!((st, b["code"].as_str()), (404, Some("not_found")));
    let (st, b) = get(&f, &t, "/admin/tasks/zzz/tree").await;
    assert_eq!((st, b["code"].as_str()), (400, Some("invalid_id")));
}

#[tokio::test]
async fn strict_query() {
    let (f, t) = operator().await;
    let id = seed(&f, json!([{}])).await.remove(0);
    for path in [
        "/admin/tasks?evil=1".to_string(),
        format!("/admin/tasks/{id}?limit=1"),
        format!("/admin/tasks/{id}/tree?x=1"),
    ] {
        let (st, b) = get(&f, &t, &path).await;
        assert_eq!(
            (st, b["code"].as_str()),
            (400, Some("unknown_parameter")),
            "{path}"
        );
        assert!(b["field"].is_string());
    }
    for key in [
        "status",
        "limit",
        "cursor",
        "user",
        "source",
        "capability",
        "parent_task",
    ] {
        let (st, b) = get(&f, &t, &format!("/admin/tasks?{key}=1&{key}=2")).await;
        assert_eq!(
            (st, b["code"].as_str(), b["field"].as_str()),
            (400, Some("duplicate_parameter"), Some(key))
        );
    }
}

#[tokio::test]
async fn the_item_has_exactly_the_members_of_core() {
    let (f, t) = operator().await;
    let id = seed(
        &f,
        json!([{"result_content": {"big": "x"}, "budget": {"tokens": 10, "cost_microusd": null}}]),
    )
    .await
    .remove(0);
    let (_, p) = get(&f, &t, "/admin/tasks").await;
    let mut keys: Vec<&str> = p["items"][0]
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    let mut want = MEMBERS.to_vec();
    want.sort_unstable();
    assert_eq!(keys, want);
    assert_eq!(
        p["items"][0]["spent"],
        json!({"tokens": 0, "cost_microusd": 0})
    );
    assert!(
        p["items"][0].get("result_content").is_none(),
        "the list has no result_content"
    );
    let (_, one) = get(&f, &t, &format!("/admin/tasks/{id}")).await;
    let mut keys: Vec<&str> = one
        .as_object()
        .unwrap()
        .keys()
        .map(String::as_str)
        .collect();
    keys.sort_unstable();
    want.push("result_content");
    want.sort_unstable();
    assert_eq!(keys, want);
    assert_eq!(one["result_content"], json!({"big": "x"}));
}

#[tokio::test]
async fn a_direct_tool_call_row_omits_description_result_and_progress() {
    let (f, t) = operator().await;
    let tool = seed(
        &f,
        json!([{"source": "agent", "capability": "kubeclaw-tool-call", "description": "SECRET args", "result_preview": "SECRET out", "progress": "SECRET", "progress_at": "2026-01-01T00:00:00.000Z", "result_content": "SECRET"}]),
    )
    .await
    .remove(0);
    let (_, p) = get(&f, &t, "/admin/tasks").await;
    let item = p["items"][0].as_object().unwrap();
    for k in ["description", "result_preview", "progress", "progress_at"] {
        assert!(!item.contains_key(k), "{k}");
    }
    assert_eq!(item["cancel_reason"], Value::Null, "cancel_reason stays");
    assert_eq!(item.len(), MEMBERS.len() - 4);
    let (_, one) = get(&f, &t, &format!("/admin/tasks/{tool}")).await;
    assert!(one.get("result_content").is_none());
    assert!(!one.to_string().contains("SECRET"));
    let (_, tr) = get(&f, &t, &format!("/admin/tasks/{tool}/tree")).await;
    assert!(!tr["task"].as_object().unwrap().contains_key("progress"));
    assert!(!tr.to_string().contains("SECRET"));
}

#[tokio::test]
async fn the_tree_serves_children_oldest_first_with_core_s_members() {
    let (f, t) = operator().await;
    let root = seed(&f, json!([{}])).await.remove(0);
    ctl(
        &f,
        "tasks_children",
        json!({"id": root, "children": [
            {"profile": "worker", "progress": "indexing", "progress_at": "2026-01-01T00:00:00.000Z", "created_at": "2026-01-01T00:00:02.000Z"},
            {"kind": "tool_call", "progress": "SECRET", "created_at": "2026-01-01T00:00:01.000Z"},
        ]}),
    )
    .await;
    let (st, tr) = get(&f, &t, &format!("/admin/tasks/{root}/tree")).await;
    assert_eq!(st, 200);
    assert_eq!(tr["truncated"], false);
    assert_eq!(tr["task"]["id"], root);
    let kids = tr["children"].as_array().unwrap();
    assert_eq!(kids.len(), 2);
    assert_eq!(kids[0]["kind"], "tool_call");
    assert_eq!(kids[1]["kind"], "agent_run");
    let keys = |c: &Value| {
        let mut k: Vec<String> = c.as_object().unwrap().keys().cloned().collect();
        k.sort();
        k
    };
    assert_eq!(
        keys(&kids[1]),
        [
            "cancel_reason",
            "created_at",
            "ended_at",
            "kind",
            "profile",
            "progress",
            "progress_at",
            "run_id",
            "run_status",
            "status",
            "task_id"
        ]
    );
    assert_eq!(
        keys(&kids[0]),
        [
            "cancel_reason",
            "created_at",
            "ended_at",
            "kind",
            "profile",
            "run_id",
            "run_status",
            "status",
            "task_id"
        ]
    );
    assert_eq!(kids[0]["profile"], "kubeclaw-tool-call");
    // A root with no children, and a bad child, are explicit.
    let other = seed(&f, json!([{}])).await.remove(0);
    let (_, tr) = get(&f, &t, &format!("/admin/tasks/{other}/tree")).await;
    assert_eq!(
        (tr["children"].clone(), tr["truncated"].clone()),
        (json!([]), json!(false))
    );
    let (st, _) = ctl_raw(
        &f,
        "tasks_children",
        json!({"id": root, "children": [{"kind": "tool_call", "profile": "worker"}]}),
    )
    .await;
    assert_eq!(st, 400);
    let (st, _) = ctl_raw(
        &f,
        "tasks_children",
        json!({"id": uuid::Uuid::new_v4(), "children": []}),
    )
    .await;
    assert_eq!(st, 404);
}

#[tokio::test]
async fn the_tree_truncates_at_256() {
    let (f, t) = operator().await;
    let root = seed(&f, json!([{}])).await.remove(0);
    let kids: Vec<Value> = (0..300).map(|_| json!({})).collect();
    ctl(&f, "tasks_children", json!({"id": root, "children": kids})).await;
    let (_, tr) = get(&f, &t, &format!("/admin/tasks/{root}/tree")).await;
    assert_eq!(tr["children"].as_array().unwrap().len(), 256);
    assert_eq!(tr["truncated"], true);
    let kids: Vec<Value> = (0..256).map(|_| json!({})).collect();
    ctl(&f, "tasks_children", json!({"id": root, "children": kids})).await;
    let (_, tr) = get(&f, &t, &format!("/admin/tasks/{root}/tree")).await;
    assert_eq!(
        (
            tr["children"].as_array().unwrap().len(),
            tr["truncated"].clone()
        ),
        (256, json!(false))
    );
}

#[tokio::test]
async fn hostile_fixtures_are_stored_verbatim() {
    let (f, t) = operator().await;
    let hostile = "<img src=x onerror=alert(1)> \u{202e}evil\u{2066} \u{0007}bell \u{0085}nel";
    let id = seed(
        &f,
        json!([{"progress": hostile, "description": hostile, "result_preview": hostile, "cancel_reason": hostile, "external_id": hostile, "capability": hostile}]),
    )
    .await
    .remove(0);
    let (_, p) = get(&f, &t, "/admin/tasks").await;
    for k in [
        "progress",
        "description",
        "result_preview",
        "cancel_reason",
        "external_id",
        "capability",
    ] {
        assert_eq!(p["items"][0][k], hostile, "{k}");
    }
    let (_, one) = get(&f, &t, &format!("/admin/tasks/{id}")).await;
    assert_eq!(one["progress"], hostile);
    ctl(
        &f,
        "tasks_children",
        json!({"id": id, "children": [{"progress": hostile, "profile": hostile}]}),
    )
    .await;
    let (_, tr) = get(&f, &t, &format!("/admin/tasks/{id}/tree")).await;
    assert_eq!(tr["children"][0]["progress"], hostile);
    assert_eq!(tr["children"][0]["profile"], hostile);
}

#[tokio::test]
async fn seed_and_update_controls() {
    let (f, t) = operator().await;
    let (st, _) = ctl_raw(&f, "tasks_seed", json!({"tasks": [{}, {"nope": 1}]})).await;
    assert_eq!(st, 400);
    let (_, p) = get(&f, &t, "/admin/tasks").await;
    assert_eq!(ids(&p).len(), 0, "a rejected seed stores nothing");
    for bad in [
        json!({"status": "weird"}),
        json!({"created_at": "yesterday"}),
    ] {
        assert_eq!(
            ctl_raw(&f, "tasks_seed", json!({"tasks": [bad]})).await.0,
            400
        );
    }
    let id = seed(&f, json!([{"progress": "one"}])).await.remove(0);
    ctl(&f, "tasks_update", json!({"id": id, "set": {"status": "completed", "progress": "two", "ended_at": "2026-01-01T00:00:00.000Z"}})).await;
    let (_, one) = get(&f, &t, &format!("/admin/tasks/{id}")).await;
    assert_eq!(
        (one["status"].clone(), one["progress"].clone()),
        (json!("completed"), json!("two"))
    );
    assert_eq!(
        ctl_raw(&f, "tasks_update", json!({"id": id, "set": {"zzz": 1}}))
            .await
            .0,
        400
    );
    assert_eq!(
        ctl_raw(
            &f,
            "tasks_update",
            json!({"id": uuid::Uuid::new_v4(), "set": {}})
        )
        .await
        .0,
        404
    );
}

#[tokio::test]
async fn controls_fail_and_delay_the_next_requests() {
    let (f, t) = operator().await;
    let id = seed(&f, json!([{}])).await.remove(0);
    ctl(
        &f,
        "tasks_fail",
        json!({"route": "list", "n": 2, "status": 503}),
    )
    .await;
    for _ in 0..2 {
        let (st, b) = get(&f, &t, "/admin/tasks").await;
        assert_eq!((st, b["code"].as_str()), (503, Some("injected")));
    }
    assert_eq!(
        get(&f, &t, "/admin/tasks").await.0,
        200,
        "the third request passes"
    );
    assert_eq!(
        get(&f, &t, &format!("/admin/tasks/{id}")).await.0,
        200,
        "other routes are untouched"
    );
    ctl(
        &f,
        "tasks_fail",
        json!({"route": "all", "n": 1, "status": 429}),
    )
    .await;
    assert_eq!(get(&f, &t, &format!("/admin/tasks/{id}")).await.0, 429);
    assert_eq!(get(&f, &t, &format!("/admin/tasks/{id}")).await.0, 200);
    ctl(
        &f,
        "tasks_fail",
        json!({"route": "tree", "n": 5, "status": 500}),
    )
    .await;
    ctl(
        &f,
        "tasks_fail",
        json!({"route": "tree", "n": 0, "status": 500}),
    )
    .await;
    assert_eq!(
        get(&f, &t, &format!("/admin/tasks/{id}/tree")).await.0,
        200,
        "n=0 clears"
    );
    assert_eq!(
        ctl_raw(
            &f,
            "tasks_fail",
            json!({"route": "x", "n": 1, "status": 500})
        )
        .await
        .0,
        400
    );
    assert_eq!(
        ctl_raw(
            &f,
            "tasks_fail",
            json!({"route": "list", "n": 1, "status": 200})
        )
        .await
        .0,
        400
    );

    ctl(&f, "tasks_delay", json!({"route": "list", "ms": 300})).await;
    let t0 = Instant::now();
    assert_eq!(get(&f, &t, "/admin/tasks").await.0, 200);
    assert!(
        t0.elapsed() >= Duration::from_millis(280),
        "{:?}",
        t0.elapsed()
    );
    let t0 = Instant::now();
    assert_eq!(get(&f, &t, "/admin/tasks").await.0, 200);
    assert!(
        t0.elapsed() < Duration::from_millis(250),
        "only the next request is delayed"
    );
}

#[tokio::test]
async fn stats_count_requests_and_keep_the_last_query() {
    let (f, t) = operator().await;
    let id = seed(&f, json!([{}])).await.remove(0);
    get(&f, &t, "/admin/tasks?status=running&limit=7").await;
    get(&f, &t, "/admin/tasks?capability=demo").await;
    get(&f, &t, &format!("/admin/tasks/{id}")).await;
    get(&f, &t, &format!("/admin/tasks/{id}/tree")).await;
    let s = stats(&f).await;
    assert_eq!(s["list"]["requests"], 2);
    assert_eq!(s["list"]["last_query"], json!(["capability"]));
    assert_eq!(
        s["list"]["last_query_pairs"],
        json!([["capability", "demo"]])
    );
    assert_eq!(s["get"]["requests"], 1);
    assert_eq!(s["tree"]["requests"], 1);
    assert_eq!(s["get"]["last_query"], json!([]));
}

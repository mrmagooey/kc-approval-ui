//! Contract tests of the fake's registry tools API (`/admin/registry/tools*`) and its controls.

use std::time::{Duration, Instant};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use kca_fake::{Fake, FakeHandle};
use serde_json::{json, Value};

const DIGEST: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";
const WARN: &str =
    "parallel_safe has no effect while requires_approval is true (approval-gated calls run alone)";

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

async fn ctl_get(f: &FakeHandle, path: &str) -> Value {
    let r = client()
        .get(format!("{}/control/{path}", f.control))
        .send()
        .await
        .unwrap();
    let (st, v) = read(r).await;
    assert_eq!(st, 200, "{path}: {v}");
    v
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

/// A fake with one user of the given grant; returns its token.
async fn with_user(grant: &str, volumes_admin: bool) -> (FakeHandle, String) {
    let f = Fake::start().await;
    ctl(
        &f,
        "add_user",
        json!({"username": "u", "password": "pw", "tools_grant": grant, "volumes_admin": volumes_admin}),
    )
    .await;
    let t = login(&f, "u").await;
    (f, t)
}

async fn send(
    f: &FakeHandle,
    tok: &str,
    method: &str,
    path: &str,
    body: Option<Value>,
) -> (u16, Value) {
    let m = reqwest::Method::from_bytes(method.as_bytes()).unwrap();
    let mut rb = client()
        .request(m, format!("{}{path}", f.admin_url))
        .bearer_auth(tok);
    if let Some(b) = body {
        rb = rb.json(&b);
    }
    read(rb.send().await.unwrap()).await
}

async fn raw_text(f: &FakeHandle, tok: &str, path: &str) -> String {
    client()
        .get(format!("{}{path}", f.admin_url))
        .bearer_auth(tok)
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap()
}

fn manifest(name: &str) -> Value {
    json!({
        "name": name,
        "image": format!("registry.example/tool@sha256:{DIGEST}"),
        "description": "A tool.",
        "args_json_schema": {"type": "object", "properties": {}},
        "credentials": [],
        "timeout_seconds": 30,
        "needs_workspace": false,
    })
}

async fn put(f: &FakeHandle, tok: &str, name: &str, body: Value) -> (u16, Value) {
    send(
        f,
        tok,
        "PUT",
        &format!("/admin/registry/tools/{name}"),
        Some(body),
    )
    .await
}

async fn stats(f: &FakeHandle) -> Value {
    ctl_get(f, "tools_stats").await
}

fn with(mut m: Value, k: &str, v: Value) -> Value {
    m[k] = v;
    m
}

fn without(mut m: Value, k: &str) -> Value {
    m.as_object_mut().unwrap().remove(k);
    m
}

#[tokio::test]
async fn grants_gate_every_route() {
    let (f, t) = with_user("none", false).await;
    ctl(&f, "tools_seed", json!({"manifests": [manifest("a")]})).await;
    let calls: [(&str, &str, Option<Value>, &str); 4] = [
        ("GET", "/admin/registry/tools", None, "read"),
        ("GET", "/admin/registry/tools/a", None, "read"),
        (
            "PUT",
            "/admin/registry/tools/a",
            Some(manifest("a")),
            "admin",
        ),
        ("DELETE", "/admin/registry/tools/a", None, "admin"),
    ];
    for (m, p, b, verb) in &calls {
        let (st, body) = send(&f, &t, m, p, b.clone()).await;
        assert_eq!(st, 403, "{m} {p}");
        assert_eq!(body["code"], "forbidden");
        assert!(body["message"].is_string());
        assert_eq!(body["required_permission"], "admin:tools");
        assert_eq!(body["required_verb"], *verb, "{m} {p}");
    }
    assert_eq!(
        stats(&f).await,
        json!({"gets": 0, "lists": 0, "puts": 0, "deletes": 0}),
        "403s are not counted"
    );

    ctl(
        &f,
        "set_tools_grant",
        json!({"username": "u", "grant": "read"}),
    )
    .await;
    assert_eq!(
        send(&f, &t, "GET", "/admin/registry/tools", None).await.0,
        200
    );
    assert_eq!(
        send(&f, &t, "GET", "/admin/registry/tools/a", None).await.0,
        200
    );
    for (m, p, b, _) in &calls[2..] {
        assert_eq!(send(&f, &t, m, p, b.clone()).await.0, 403, "{m}");
    }

    ctl(
        &f,
        "set_tools_grant",
        json!({"username": "u", "grant": "admin"}),
    )
    .await;
    assert_eq!(put(&f, &t, "a", manifest("a")).await.0, 200);
    assert_eq!(
        send(&f, &t, "DELETE", "/admin/registry/tools/a", None)
            .await
            .0,
        204
    );

    ctl(
        &f,
        "set_tools_grant",
        json!({"username": "u", "grant": "none"}),
    )
    .await;
    ctl(&f, "set_bare_403", json!({"on": true})).await;
    for (m, p, b, _) in &calls {
        let r = client()
            .request(
                reqwest::Method::from_bytes(m.as_bytes()).unwrap(),
                format!("{}{p}", f.admin_url),
            )
            .bearer_auth(&t)
            .json(&b.clone().unwrap_or(Value::Null))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 403);
        assert_eq!(r.text().await.unwrap(), "", "bare 403 has no body");
    }

    let (st, v) = ctl_raw(
        &f,
        "set_tools_grant",
        json!({"username": "u", "grant": "root"}),
    )
    .await;
    assert_eq!(st, 400, "{v}");
    let (st, _) = ctl_raw(
        &f,
        "set_tools_grant",
        json!({"username": "nobody", "grant": "read"}),
    )
    .await;
    assert_eq!(st, 404);
    let (st, _) = ctl_raw(
        &f,
        "add_user",
        json!({"username": "z", "tools_grant": "bogus"}),
    )
    .await;
    assert_eq!(st, 400);
}

#[tokio::test]
async fn routes_need_a_live_token() {
    let (f, _t) = with_user("admin", true).await;
    let (st, body) = send(&f, "nope", "GET", "/admin/registry/tools", None).await;
    assert_eq!((st, body["code"].as_str()), (401, Some("unauthorized")));
    let r = client()
        .get(format!("{}/admin/registry/tools/a", f.admin_url))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 401);
}

#[tokio::test]
async fn list_pages_by_name_with_a_base64url_cursor() {
    let (f, t) = with_user("read", false).await;
    let ms: Vec<Value> = ["e", "b", "d", "a", "c"]
        .iter()
        .map(|n| manifest(n))
        .collect();
    ctl(&f, "tools_seed", json!({"manifests": ms})).await;
    let (st, all) = send(&f, &t, "GET", "/admin/registry/tools", None).await;
    assert_eq!(st, 200);
    let names: Vec<&str> = all["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["a", "b", "c", "d", "e"]);
    assert_eq!(all["next_cursor"], Value::Null);

    for bad in ["0", "501", "abc"] {
        let (st, b) = send(
            &f,
            &t,
            "GET",
            &format!("/admin/registry/tools?limit={bad}"),
            None,
        )
        .await;
        assert_eq!(st, 400, "{bad}");
        assert_eq!(b["code"], "invalid_limit");
        assert_eq!(b["field"], "limit");
    }
    for ok in ["1", "500"] {
        let (st, _) = send(
            &f,
            &t,
            "GET",
            &format!("/admin/registry/tools?limit={ok}"),
            None,
        )
        .await;
        assert_eq!(st, 200, "{ok}");
    }
    for bad in [
        "!!!",
        "bm90LWpzb24",
        &URL_SAFE_NO_PAD.encode("[]"),
        &URL_SAFE_NO_PAD.encode("a"),
    ] {
        let (st, b) = send(
            &f,
            &t,
            "GET",
            &format!("/admin/registry/tools?cursor={bad}"),
            None,
        )
        .await;
        assert_eq!(st, 400, "{bad}");
        assert_eq!(b["code"], "invalid_cursor");
        assert_eq!(b["field"], "cursor");
    }

    // An unknown key is refused, never ignored (core's `StrictQuery`).
    let (st, b) = send(&f, &t, "GET", "/admin/registry/tools?junk=1", None).await;
    assert_eq!(
        (st, b["code"].as_str(), b["field"].as_str()),
        (400, Some("unknown_parameter"), Some("junk"))
    );

    let mut seen = vec![];
    let mut cursor: Option<String> = None;
    let mut pages = 0;
    loop {
        let q = match &cursor {
            Some(c) => format!("?limit=2&cursor={c}"),
            None => "?limit=2".to_string(),
        };
        let (st, p) = send(&f, &t, "GET", &format!("/admin/registry/tools{q}"), None).await;
        assert_eq!(st, 200);
        pages += 1;
        for m in p["items"].as_array().unwrap() {
            seen.push(m["name"].as_str().unwrap().to_string());
        }
        match p["next_cursor"].as_str() {
            Some(c) => {
                // The cursor is core's: base64url without padding of a JSON array holding the last name.
                let last = seen.last().unwrap();
                assert_eq!(
                    URL_SAFE_NO_PAD.decode(c).unwrap(),
                    serde_json::to_vec(&json!([last])).unwrap()
                );
                cursor = Some(c.to_string());
            }
            None => break,
        }
    }
    assert_eq!(pages, 3);
    assert_eq!(seen, ["a", "b", "c", "d", "e"]);
}

#[tokio::test]
async fn get_is_deterministic_and_always_has_the_two_booleans() {
    let (f, t) = with_user("read", false).await;
    let mut m = manifest("a");
    m["resources"] = json!({"zeta": 1, "alpha": {"y": 1, "x": 2}});
    ctl(&f, "tools_seed", json!({"manifests": [m]})).await;
    let (st, body) = send(&f, &t, "GET", "/admin/registry/tools/a", None).await;
    assert_eq!(st, 200);
    assert_eq!(body["requires_approval"], false);
    assert_eq!(body["parallel_safe"], false);
    let one = raw_text(&f, &t, "/admin/registry/tools/a").await;
    let two = raw_text(&f, &t, "/admin/registry/tools/a").await;
    assert_eq!(one, two);
    let pos = |k: &str| {
        one.find(&format!("\"{k}\":"))
            .unwrap_or_else(|| panic!("{k}"))
    };
    assert!(pos("args_json_schema") < pos("credentials"));
    assert!(pos("credentials") < pos("description"));
    assert!(pos("description") < pos("image"));
    assert!(pos("image") < pos("name"));
    assert!(pos("parallel_safe") < pos("requires_approval"));
    assert!(pos("alpha") < pos("zeta"));
    assert!(one.find("\"x\":").unwrap() < one.find("\"y\":").unwrap());
    // The list has the booleans too.
    let (_, list) = send(&f, &t, "GET", "/admin/registry/tools", None).await;
    assert_eq!(list["items"][0]["parallel_safe"], false);

    let (st, e) = send(&f, &t, "GET", "/admin/registry/tools/missing", None).await;
    assert_eq!(st, 404);
    assert_eq!(e["code"], "not_found");
    assert_eq!(e["message"], "no tool named `missing`");
}

#[tokio::test]
async fn put_creates_201_then_updates_200_and_adds_warnings_only_when_any() {
    let (f, t) = with_user("admin", false).await;
    let m = manifest("a");
    let (st, body) = put(&f, &t, "a", m.clone()).await;
    assert_eq!(st, 201);
    let (_, got) = send(&f, &t, "GET", "/admin/registry/tools/a", None).await;
    assert_eq!(body, got, "the body is the stored manifest");
    assert!(body.get("warnings").is_none());
    let (st, body) = put(&f, &t, "a", m.clone()).await;
    assert_eq!(st, 200);
    assert!(body.get("warnings").is_none());

    let mut w = m.clone();
    w["requires_approval"] = json!(true);
    w["parallel_safe"] = json!(true);
    let (st, body) = put(&f, &t, "a", w).await;
    assert_eq!(st, 200);
    assert_eq!(body["warnings"], json!([WARN]));
    let (_, got) = send(&f, &t, "GET", "/admin/registry/tools/a", None).await;
    assert!(got.get("warnings").is_none(), "warnings are never stored");
    assert_eq!(got["requires_approval"], true);

    let mut one = m;
    one["requires_approval"] = json!(true);
    let (_, body) = put(&f, &t, "a", one).await;
    assert!(body.get("warnings").is_none());
}

async fn expect_bad(f: &FakeHandle, t: &str, name: &str, body: Value, field: &str, what: &str) {
    let (st, b) = put(f, t, name, body).await;
    assert_eq!(st, 400, "{what}: {b}");
    assert_eq!(b["code"], "invalid_manifest", "{what}");
    assert_eq!(b["field"], field, "{what}");
    assert!(
        b["message"].as_str().unwrap().contains(field),
        "{what}: {b}"
    );
}

#[tokio::test]
async fn put_validation_is_core_shaped() {
    let (f, t) = with_user("admin", false).await;
    let base = manifest("a");
    for k in [
        "name",
        "image",
        "description",
        "args_json_schema",
        "credentials",
        "timeout_seconds",
        "needs_workspace",
    ] {
        // A failure at the root of the document names no field (core: `schema_error` with an empty pointer).
        let (st, b) = put(&f, &t, "a", without(base.clone(), k)).await;
        assert_eq!(st, 400, "missing {k}");
        assert_eq!(b["code"], "invalid_manifest", "missing {k}");
        assert!(b.get("field").is_none(), "missing {k}: {b}");
        assert!(b["message"].as_str().unwrap().contains(k), "missing {k}");
    }
    let (st, b) = put(&f, &t, "a", with(base.clone(), "bogus", json!(1))).await;
    assert_eq!(
        (st, b["code"].as_str(), b["field"].as_str()),
        (400, Some("unknown_field"), Some("bogus"))
    );
    for (v, what) in [
        (json!(0), "0"),
        (json!(3601), "3601"),
        (json!("5"), "string"),
        (json!(1.5), "float"),
    ] {
        expect_bad(
            &f,
            &t,
            "a",
            with(base.clone(), "timeout_seconds", v),
            "timeout_seconds",
            what,
        )
        .await;
    }
    for (v, what) in [(json!("x"), "string"), (json!([1]), "non-string item")] {
        expect_bad(
            &f,
            &t,
            "a",
            with(base.clone(), "credentials", v),
            "credentials",
            what,
        )
        .await;
    }
    expect_bad(
        &f,
        &t,
        "a",
        with(base.clone(), "needs_workspace", json!("no")),
        "needs_workspace",
        "ws",
    )
    .await;
    expect_bad(
        &f,
        &t,
        "a",
        with(base.clone(), "requires_approval", json!(1)),
        "requires_approval",
        "ra",
    )
    .await;
    expect_bad(
        &f,
        &t,
        "a",
        with(base.clone(), "description", json!("")),
        "description",
        "empty description",
    )
    .await;
    expect_bad(
        &f,
        &t,
        "a",
        with(base.clone(), "args_json_schema", json!([])),
        "args_json_schema",
        "schema",
    )
    .await;

    let named = |n: &str| with(base.clone(), "name", json!(n));
    expect_bad(
        &f,
        &t,
        "Bad-Name",
        named("Bad-Name"),
        "name",
        "name pattern",
    )
    .await;
    expect_bad(&f, &t, "x", named(""), "name", "empty name").await;
    for n in ["kubeclaw", "kubeclaw_x", "kubeclaw-x"] {
        let (st, b) = put(&f, &t, n, named(n)).await;
        assert_eq!(st, 400, "{n}");
        assert_eq!(b["code"], "invalid_manifest");
        assert_eq!(b["field"], "name");
        assert_eq!(
            b["message"],
            format!("\"{n}\" uses the reserved 'kubeclaw' namespace")
        );
    }
    // `kubeclawx` has no separator: it is an ordinary name.
    assert_eq!(put(&f, &t, "kubeclawx", named("kubeclawx")).await.0, 201);

    let bad_images = [
        ("tag only", "reg.example/x:latest".to_string()),
        ("63 hex", format!("r/x@sha256:{}", &DIGEST[..63])),
        ("65 hex", format!("r/x@sha256:{DIGEST}0")),
        (
            "uppercase hex",
            format!("r/x@sha256:{}", DIGEST.to_uppercase()),
        ),
        ("whitespace", format!("r/ x@sha256:{DIGEST}")),
        ("trailing whitespace", format!("r/x@sha256:{DIGEST} ")),
        ("empty repo", format!("@sha256:{DIGEST}")),
        ("empty", String::new()),
    ];
    for (what, img) in bad_images {
        expect_bad(
            &f,
            &t,
            "a",
            with(base.clone(), "image", json!(img)),
            "image",
            what,
        )
        .await;
    }
    expect_bad(
        &f,
        &t,
        "a",
        with(base.clone(), "image", json!(5)),
        "image",
        "image type",
    )
    .await;

    let (st, b) = put(&f, &t, "other", base.clone()).await;
    assert_eq!(st, 400);
    assert_eq!(b["code"], "name_mismatch");
    assert_eq!(b["field"], "name");
    assert!(b["message"].as_str().unwrap().contains("other"));

    // A body that is not JSON (core's `invalid_json`), and ones that are not objects.
    let r = client()
        .put(format!("{}/admin/registry/tools/a", f.admin_url))
        .bearer_auth(&t)
        .header("content-type", "application/json")
        .body("{nope")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 400);
    assert_eq!(read(r).await.1["code"], "invalid_json");
    for v in [json!([1]), json!("s"), json!(null), json!(5)] {
        let (st, b) = put(&f, &t, "a", v).await;
        assert_eq!(st, 400);
        assert_eq!(b["code"], "invalid_manifest");
        assert!(b.get("field").is_none(), "{b}");
    }
    assert_eq!(
        ctl_get(&f, "tools").await["tools"]
            .as_array()
            .unwrap()
            .len(),
        1,
        "only kubeclawx was stored"
    );
}

#[tokio::test]
async fn volumes_widening_needs_volumes_admin() {
    let (f, t) = with_user("admin", false).await;
    let vols = |classes: &[&str]| {
        Value::Array(
            classes
                .iter()
                .map(|c| json!({"class": c, "path": format!("/mnt/{c}")}))
                .collect(),
        )
    };
    let stored = with(manifest("a"), "volumes", vols(&["data"]));
    ctl(&f, "tools_seed", json!({"manifests": [stored.clone()]})).await;

    let wider = with(manifest("a"), "volumes", vols(&["data", "cache"]));
    let (st, b) = put(&f, &t, "a", wider.clone()).await;
    assert_eq!(st, 403, "{b}");
    assert_eq!(b["code"], "forbidden");
    assert_eq!(
        b["message"],
        "this operation requires the `admin admin:volumes` permission"
    );
    assert_eq!(b["required_permission"], "admin:volumes");
    assert_eq!(b["required_verb"], "admin");
    // A new tool naming a class is also widening.
    let fresh = with(manifest("b"), "volumes", vols(&["data"]));
    assert_eq!(put(&f, &t, "b", fresh).await.0, 403);
    // The same classes, fewer classes, or none pass.
    assert_eq!(put(&f, &t, "a", stored).await.0, 200);
    assert_eq!(
        put(&f, &t, "a", with(manifest("a"), "volumes", vols(&[])))
            .await
            .0,
        200
    );

    let (f2, t2) = with_user("admin", true).await;
    let (st, _) = put(&f2, &t2, "a", wider).await;
    assert_eq!(st, 201);
}

#[tokio::test]
async fn delete_is_204_repeatable_and_409_while_referenced() {
    let (f, t) = with_user("admin", false).await;
    ctl(
        &f,
        "tools_seed",
        json!({"manifests": [manifest("a"), manifest("b")]}),
    )
    .await;
    let p = "/admin/registry/tools/a";
    ctl(
        &f,
        "tools_set_referenced",
        json!({"name": "a", "referenced": true}),
    )
    .await;
    let (st, b) = send(&f, &t, "DELETE", p, None).await;
    assert_eq!(st, 409);
    assert_eq!(b["code"], "conflict");
    assert!(b["message"].is_string());
    assert_eq!(
        send(&f, &t, "GET", p, None).await.0,
        200,
        "the tool survives"
    );
    ctl(
        &f,
        "tools_set_referenced",
        json!({"name": "a", "referenced": false}),
    )
    .await;
    let r = client()
        .delete(format!("{}{p}", f.admin_url))
        .bearer_auth(&t)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 204);
    assert_eq!(r.text().await.unwrap(), "");
    // Repeatable, like core: a tool that is gone (or never was) is 204 too.
    for path in [p, "/admin/registry/tools/never-was"] {
        let r = client()
            .delete(format!("{}{path}", f.admin_url))
            .bearer_auth(&t)
            .send()
            .await
            .unwrap();
        assert_eq!(r.status().as_u16(), 204, "{path}");
        assert_eq!(r.text().await.unwrap(), "");
    }
}

#[tokio::test]
async fn controls_seed_mutate_remove_and_stats() {
    let (f, t) = with_user("admin", false).await;
    let long = "x".repeat(70);
    let mut bad = manifest("bad");
    bad["image"] = json!("not-pinned");
    ctl(
        &f,
        "tools_seed",
        json!({"manifests": [bad.clone(), manifest(&long)]}),
    )
    .await;
    let stored = ctl_get(&f, "tools").await;
    let names: Vec<&str> = stored["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["bad", long.as_str()]);
    assert_eq!(stored["tools"][0]["image"], "not-pinned");
    // Upsert by name.
    ctl(
        &f,
        "tools_seed",
        json!({"manifests": [with(bad, "description", json!("d2"))]}),
    )
    .await;
    assert_eq!(
        ctl_get(&f, "tools").await["tools"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        send(&f, &t, "GET", "/admin/registry/tools/bad", None)
            .await
            .1["description"],
        "d2"
    );
    let (st, _) = ctl_raw(&f, "tools_seed", json!({"manifests": [{"image": "x"}]})).await;
    assert_eq!(st, 400, "a manifest without a name cannot be keyed");

    let before = raw_text(&f, &t, "/admin/registry/tools/bad").await;
    ctl(
        &f,
        "tools_mutate",
        json!({"name": "bad", "patch": {"description": "d3", "needs_workspace": null, "extra": 1}}),
    )
    .await;
    let after = raw_text(&f, &t, "/admin/registry/tools/bad").await;
    assert_ne!(before, after);
    let v: Value = serde_json::from_str(&after).unwrap();
    assert_eq!(v["description"], "d3");
    assert_eq!(v["extra"], 1);
    assert!(v.get("needs_workspace").is_none(), "null removes a member");
    let (st, _) = ctl_raw(&f, "tools_mutate", json!({"name": "nope", "patch": {}})).await;
    assert_eq!(st, 404);

    ctl(&f, "tools_remove", json!({"name": "bad"})).await;
    assert_eq!(
        send(&f, &t, "GET", "/admin/registry/tools/bad", None)
            .await
            .0,
        404
    );
    let (st, _) = ctl_raw(&f, "tools_remove", json!({"name": "bad"})).await;
    assert_eq!(st, 404);

    // Counts per kind, after the grant check, whether or not a PUT then fails.
    assert_eq!(
        stats(&f).await,
        json!({"gets": 4, "lists": 0, "puts": 0, "deletes": 0})
    );
    send(&f, &t, "GET", "/admin/registry/tools", None).await;
    put(&f, &t, "z", manifest("z")).await;
    put(&f, &t, "z", json!({})).await;
    send(&f, &t, "DELETE", "/admin/registry/tools/z", None).await;
    send(&f, &t, "DELETE", "/admin/registry/tools/z", None).await;
    assert_eq!(
        stats(&f).await,
        json!({"gets": 4, "lists": 1, "puts": 2, "deletes": 2})
    );
}

#[tokio::test]
async fn fail_next_method_and_skip() {
    let (f, t) = with_user("admin", false).await;
    ctl(&f, "tools_seed", json!({"manifests": [manifest("a")]})).await;
    let p = "/admin/registry/tools/a";
    ctl(
        &f,
        "fail_next",
        json!({"path": p, "method": "GET", "skip": 1, "status": 500}),
    )
    .await;
    assert_eq!(
        send(&f, &t, "GET", p, None).await.0,
        200,
        "first GET passes"
    );
    assert_eq!(
        put(&f, &t, "a", manifest("a")).await.0,
        200,
        "a PUT is ignored by a GET entry"
    );
    assert_eq!(
        send(&f, &t, "GET", p, None).await.0,
        500,
        "second GET fails"
    );
    assert_eq!(send(&f, &t, "GET", p, None).await.0, 200, "one-shot");
    assert_eq!(ctl_get(&f, "injected_count").await["count"], 1);

    ctl(
        &f,
        "fail_next",
        json!({"path": p, "method": "PUT", "status": 401}),
    )
    .await;
    assert_eq!(send(&f, &t, "GET", p, None).await.0, 200);
    assert_eq!(put(&f, &t, "a", manifest("a")).await.0, 401);
    assert_eq!(put(&f, &t, "a", manifest("a")).await.0, 200);

    // Without a method any request matches.
    ctl(&f, "fail_next", json!({"path": p, "status": 503})).await;
    assert_eq!(send(&f, &t, "DELETE", p, None).await.0, 503);
    assert_eq!(send(&f, &t, "DELETE", p, None).await.0, 204);
}

#[tokio::test]
async fn put_delay_stalls_only_the_put() {
    let (f, t) = with_user("admin", false).await;
    ctl(&f, "tools_set_put_delay", json!({"ms": 300})).await;
    let s = Instant::now();
    assert_eq!(
        send(&f, &t, "GET", "/admin/registry/tools", None).await.0,
        200
    );
    assert!(s.elapsed() < Duration::from_millis(250));
    let s = Instant::now();
    assert_eq!(put(&f, &t, "a", manifest("a")).await.0, 201);
    assert!(s.elapsed() >= Duration::from_millis(300));
}

#[tokio::test]
async fn args_schema_and_run_as_follow_core() {
    let (f, t) = with_user("admin", false).await;
    let base = manifest("a");
    for (v, what) in [
        (json!({}), "no type"),
        (json!({"type": "string"}), "not object type"),
        (json!({"properties": {}}), "properties only"),
    ] {
        expect_bad(
            &f,
            &t,
            "a",
            with(base.clone(), "args_json_schema", v),
            "args_json_schema",
            what,
        )
        .await;
    }
    for (v, what) in [
        (json!({"uid": 0, "gid": 1}), "uid 0"),
        (json!({"uid": 1, "gid": 2147483648u64}), "gid too big"),
        (json!({"uid": 1}), "gid missing"),
        (json!({"uid": "1", "gid": 1}), "uid string"),
        (json!({"uid": 1, "gid": 1, "x": 1}), "unknown member"),
    ] {
        expect_bad(&f, &t, "a", with(base.clone(), "run_as", v), "run_as", what).await;
    }
    let ok = with(base, "run_as", json!({"uid": 1, "gid": 2147483647}));
    assert_eq!(put(&f, &t, "a", ok).await.0, 201);
}

#[tokio::test]
async fn served_manifests_get_core_defaults_and_round_trip_byte_identically() {
    let (f, t) = with_user("admin", false).await;
    let (st, body) = put(&f, &t, "a", manifest("a")).await;
    assert_eq!(st, 201);
    assert_eq!(body["resources"], json!({}));
    assert_eq!(body["credentials"], json!([]));
    assert_eq!(body["uses"], json!({"capabilities": [], "llm": false}));
    assert!(body.get("user_services").is_none());
    assert!(body.get("volumes").is_none());
    // Stored bytes stay verbatim.
    let stored = ctl_get(&f, "tools").await;
    assert!(stored["tools"][0].get("resources").is_none());

    // Members core omits at their default are dropped when served; flags stay when true.
    let mut m = manifest("b");
    m["user_services"] = json!(false);
    m["volumes"] = json!([]);
    m["uses"] = json!({"chat": false, "embeddings": true});
    ctl(&f, "tools_seed", json!({"manifests": [m]})).await;
    let (_, b) = send(&f, &t, "GET", "/admin/registry/tools/b", None).await;
    assert!(b.get("user_services").is_none() && b.get("volumes").is_none());
    assert_eq!(
        b["uses"],
        json!({"capabilities": [], "embeddings": true, "llm": false})
    );
    let (_, list) = send(&f, &t, "GET", "/admin/registry/tools", None).await;
    assert_eq!(list["items"][1], b);

    // GET -> PUT -> GET is byte-identical.
    let one = raw_text(&f, &t, "/admin/registry/tools/b").await;
    let (st, _) = put(&f, &t, "b", serde_json::from_str(&one).unwrap()).await;
    assert_eq!(st, 200);
    assert_eq!(raw_text(&f, &t, "/admin/registry/tools/b").await, one);
}

#[tokio::test]
async fn nested_members_are_normalised_like_cores_structs() {
    let (f, t) = with_user("admin", false).await;
    let mut m = manifest("n");
    m["identity_claims"] = json!({"conversation_kind": false, "groups": null});
    m["background"] = json!({"deadline_seconds": 60, "reporting": false});
    m["volumes"] = json!([
        {"class": "data", "path": "/a", "read_only": null},
        {"class": "logs", "path": "/b", "read_only": false},
        {"class": "ref", "path": "/c", "read_only": true},
    ]);
    ctl(&f, "tools_seed", json!({"manifests": [m.clone()]})).await;
    let (_, g) = send(&f, &t, "GET", "/admin/registry/tools/n", None).await;
    assert_eq!(
        g["identity_claims"],
        json!({"email": false, "username": false})
    );
    assert_eq!(g["background"], json!({"deadline_seconds": 60}));
    assert_eq!(
        g["volumes"],
        json!([
            {"class": "data", "path": "/a"},
            {"class": "logs", "path": "/b", "read_only": false},
            {"class": "ref", "path": "/c", "read_only": true},
        ])
    );
    // Opted-in members stay; the list serves the same shape; the stored bytes stay verbatim.
    ctl(
        &f,
        "tools_mutate",
        json!({"name": "n", "patch": {
            "identity_claims": {"email": true, "conversation_kind": true, "groups": true},
            "background": {"deadline_seconds": 60, "reporting": true}}}),
    )
    .await;
    let (_, g) = send(&f, &t, "GET", "/admin/registry/tools/n", None).await;
    assert_eq!(
        g["identity_claims"],
        json!({"username": false, "email": true, "conversation_kind": true, "groups": true})
    );
    assert_eq!(g["background"]["reporting"], true);
    let (_, list) = send(&f, &t, "GET", "/admin/registry/tools", None).await;
    assert_eq!(list["items"][0], g);
    assert_eq!(
        ctl_get(&f, "tools").await["tools"][0]["volumes"][0]["read_only"],
        Value::Null
    );
}

#[tokio::test]
async fn set_warnings_replaces_the_put_warnings_verbatim_until_cleared() {
    let (f, t) = with_user("admin", false).await;
    ctl(
        &f,
        "tools_set_warnings",
        json!({"warnings": ["a", 5, null]}),
    )
    .await;
    let (st, v) = put(&f, &t, "a", manifest("a")).await;
    assert_eq!(st, 201);
    assert_eq!(v["warnings"], json!(["a", 5, null]));
    ctl(&f, "tools_set_warnings", json!({})).await;
    let (_, v) = put(&f, &t, "a", manifest("a")).await;
    assert!(v.get("warnings").is_none());
}

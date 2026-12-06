//! The upstream client against `kca-fake`.

use std::time::Duration;

use futures::StreamExt;
use kc_approval_ui::config::Config;
use kc_approval_ui::secret::SecretString;
use kc_approval_ui::upstream::{Upstream, UpstreamError};
use kca_fake::Fake;
use reqwest::StatusCode;
use serde_json::{json, Value};

async fn ctl(f: &kca_fake::FakeHandle, path: &str, body: Value) -> Value {
    reqwest::Client::new()
        .post(format!("{}/control/{path}", f.control))
        .json(&body)
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap_or_default()
}

async fn setup() -> (kca_fake::FakeHandle, Upstream) {
    let f = Fake::start().await;
    let url = f.admin_url.clone();
    let cfg = Config::from_vars(|k| match k {
        "KCA_PUBLIC_ORIGIN" => Some("http://127.0.0.1:1".into()),
        "KCA_COORDINATOR_ADMIN_URL" => Some(url.clone()),
        _ => None,
    })
    .unwrap();
    (f, Upstream::new(&cfg).unwrap())
}

fn pw(s: &str) -> SecretString {
    SecretString::new(s)
}

#[tokio::test]
async fn login_session_and_logout() {
    let (f, up) = setup().await;
    let v = ctl(
        &f,
        "add_user",
        json!({"username": "alice", "password": "pw"}),
    )
    .await;
    let login = up.authenticate_local("alice", &pw("pw")).await.unwrap();
    let t = login.token;
    // The session object came with the login, and GET /v1/session says the same.
    let from_login = login.info.unwrap();
    assert_eq!(
        from_login.user_id.to_string(),
        v["user_id"].as_str().unwrap()
    );
    assert_eq!(from_login.username, "alice");
    assert!(from_login.expires_at_ms.is_some());
    assert_eq!(up.session(&t).await.unwrap(), from_login);
    assert_eq!(
        up.authenticate_local("alice", &pw("bad"))
            .await
            .unwrap_err(),
        UpstreamError::Unauthorized
    );
    up.logout(&t).await;
    assert_eq!(
        up.session(&t).await.unwrap_err(),
        UpstreamError::Unauthorized
    );
    // Logging out a dead token is harmless.
    up.logout(&t).await;
}

#[tokio::test]
async fn throttle_oidc_disabled_and_unavailable_are_typed() {
    let (f, up) = setup().await;
    ctl(
        &f,
        "add_user",
        json!({"username": "alice", "password": "pw"}),
    )
    .await;
    ctl(
        &f,
        "set_login_throttle",
        json!({"after_failures": 1, "retry_after_secs": 20}),
    )
    .await;
    up.authenticate_local("alice", &pw("bad"))
        .await
        .unwrap_err();
    match up.authenticate_local("alice", &pw("pw")).await.unwrap_err() {
        UpstreamError::Throttled { retry_after } => {
            assert!(retry_after >= Duration::from_secs(1) && retry_after <= Duration::from_secs(20))
        }
        e => panic!("{e:?}"),
    }
    ctl(&f, "set_oidc_disabled", json!({"disabled": true})).await;
    assert_eq!(
        up.authenticate_oidc(&pw("a.b.c")).await.unwrap_err(),
        UpstreamError::OidcDisabled
    );
    ctl(
        &f,
        "fail_next",
        json!({"path": "/v1/session", "status": 500, "code": "boom"}),
    )
    .await;
    assert!(matches!(
        up.authenticate_local("alice", &pw("pw")).await.unwrap_err(),
        UpstreamError::Status(StatusCode::INTERNAL_SERVER_ERROR, _)
    ));

    // Nothing listens: Unavailable, whatever the method.
    let dead = Config::from_vars(|k| match k {
        "KCA_PUBLIC_ORIGIN" => Some("http://127.0.0.1:1".into()),
        "KCA_COORDINATOR_ADMIN_URL" => Some("http://127.0.0.1:1".into()),
        _ => None,
    })
    .unwrap();
    let dead = Upstream::new(&dead).unwrap();
    assert_eq!(
        dead.authenticate_local("a", &pw("b")).await.unwrap_err(),
        UpstreamError::Unavailable
    );
    assert_eq!(
        dead.get_json(&pw("t"), "/v1/approvals").await.unwrap_err(),
        UpstreamError::Unavailable
    );
}

#[tokio::test]
async fn get_and_post_pass_every_status_through() {
    let (f, up) = setup().await;
    ctl(
        &f,
        "add_user",
        json!({"username": "alice", "password": "pw"}),
    )
    .await;
    let t = up
        .authenticate_local("alice", &pw("pw"))
        .await
        .unwrap()
        .token;
    let made = ctl(
        &f,
        "create_approval",
        json!({"owner": "alice", "tool": "t", "arguments": {"a": 1}}),
    )
    .await;
    let id = made["id"].as_str().unwrap();

    let (s, b) = up
        .get_json(&t, "/v1/approvals?state=pending")
        .await
        .unwrap();
    assert_eq!(s, StatusCode::OK);
    assert!(String::from_utf8_lossy(&b).contains(id));
    let (s, _) = up
        .get_json(&t, &format!("/v1/approvals/{}", uuid::Uuid::new_v4()))
        .await
        .unwrap();
    assert_eq!(s, StatusCode::NOT_FOUND);
    let (s, _) = up.get_json(&pw("dead"), "/v1/approvals").await.unwrap();
    assert_eq!(s, StatusCode::UNAUTHORIZED);

    let path = format!("/v1/approvals/{id}/decision");
    let (s, _) = up
        .post_json(
            &t,
            &path,
            &json!({"decision": "approve", "arguments_sha256": "0".repeat(64)}),
        )
        .await
        .unwrap();
    assert!(s.is_client_error(), "{s}");
    let (s, _) = up
        .post_json(
            &t,
            &path,
            &json!({"decision": "approve", "arguments_sha256": made["arguments_sha256"]}),
        )
        .await
        .unwrap();
    assert_eq!(s, StatusCode::OK);
}

#[tokio::test]
async fn put_json_and_delete_pass_every_status_through() {
    let (f, up) = setup().await;
    ctl(
        &f,
        "add_user",
        json!({"username": "alice", "password": "pw", "tools_grant": "admin"}),
    )
    .await;
    ctl(
        &f,
        "add_user",
        json!({"username": "bob", "password": "pw", "tools_grant": "none"}),
    )
    .await;
    let t = up
        .authenticate_local("alice", &pw("pw"))
        .await
        .unwrap()
        .token;
    let bob = up.authenticate_local("bob", &pw("pw")).await.unwrap().token;
    let manifest = json!({
        "name": "x",
        "image": format!("registry.example/tool@sha256:{}", "a".repeat(64)),
        "description": "d",
        "args_json_schema": {"type": "object"},
        "credentials": [],
        "timeout_seconds": 30,
        "needs_workspace": false,
    });
    let path = "/admin/registry/tools/x";

    let (s, b) = up.put_json(&t, path, &manifest).await.unwrap();
    assert_eq!(s, StatusCode::CREATED);
    let got: Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(got["name"], "x");
    let (s, _) = up.put_json(&t, path, &manifest).await.unwrap();
    assert_eq!(s, StatusCode::OK);

    let (s, _) = up.put_json(&bob, path, &manifest).await.unwrap();
    assert_eq!(s, StatusCode::FORBIDDEN);
    let (s, _) = up.delete(&bob, path).await.unwrap();
    assert_eq!(s, StatusCode::FORBIDDEN);

    let (s, b) = up.delete(&t, path).await.unwrap();
    assert_eq!(s, StatusCode::NO_CONTENT);
    assert!(b.is_empty());
    let (s, b) = up.delete(&t, path).await.unwrap();
    assert_eq!(s, StatusCode::NOT_FOUND);
    let j: Value = serde_json::from_slice(&b).unwrap();
    assert!(j.get("code").is_some(), "core's body passes raw: {j}");

    ctl(
        &f,
        "fail_next",
        json!({"path": path, "status": 500, "body": {"code": "boom", "message": "raw"}, "method": "PUT"}),
    )
    .await;
    let (s, b) = up.put_json(&t, path, &manifest).await.unwrap();
    assert_eq!(s, StatusCode::INTERNAL_SERVER_ERROR);
    let j: Value = serde_json::from_slice(&b).unwrap();
    assert_eq!(j["code"], "boom");

    let cfg = Config::from_vars(|k| match k {
        "KCA_PUBLIC_ORIGIN" => Some("http://127.0.0.1:1".into()),
        "KCA_COORDINATOR_ADMIN_URL" => Some("http://127.0.0.1:1".into()),
        _ => None,
    })
    .unwrap();
    let dead = Upstream::new(&cfg).unwrap();
    assert_eq!(
        dead.put_json(&t, path, &manifest).await.unwrap_err(),
        UpstreamError::Unavailable
    );
    assert_eq!(
        dead.delete(&t, path).await.unwrap_err(),
        UpstreamError::Unavailable
    );
}

#[tokio::test]
async fn events_stream_snapshot_then_live_events_and_typed_refusals() {
    let (f, up) = setup().await;
    ctl(
        &f,
        "add_user",
        json!({"username": "alice", "password": "pw"}),
    )
    .await;
    let t = up
        .authenticate_local("alice", &pw("pw"))
        .await
        .unwrap()
        .token;
    let mut s = up.events(&t).await.unwrap();
    let first = tokio::time::timeout(Duration::from_secs(5), s.next())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first.event, "snapshot");
    assert_eq!(
        serde_json::from_str::<Value>(&first.data).unwrap(),
        json!({"items": []})
    );
    ctl(
        &f,
        "create_approval",
        json!({"owner": "alice", "tool": "t", "arguments": {}}),
    )
    .await;
    let ev = tokio::time::timeout(Duration::from_secs(5), s.next())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ev.event, "approval.created");
    assert!(serde_json::from_str::<Value>(&ev.data).unwrap()["id"].is_string());

    ctl(&f, "set_stream_cap", json!({"cap": 1})).await;
    match up.events(&t).await.err().unwrap() {
        UpstreamError::Status(StatusCode::TOO_MANY_REQUESTS, b) => {
            assert!(String::from_utf8_lossy(&b).contains("too_many_streams"))
        }
        e => panic!("{e:?}"),
    }
    assert_eq!(
        up.events(&pw("dead")).await.err().unwrap(),
        UpstreamError::Unauthorized
    );
    // The stream ends (rather than hanging) when the fake shuts down.
    drop(f);
    let end = tokio::time::timeout(Duration::from_secs(5), async {
        while s.next().await.is_some() {}
    })
    .await;
    assert!(end.is_ok());
}

#[tokio::test]
async fn paths_that_could_change_the_host_are_refused() {
    let (f, up) = setup().await;
    ctl(
        &f,
        "add_user",
        json!({"username": "alice", "password": "pw"}),
    )
    .await;
    let t = up
        .authenticate_local("alice", &pw("pw"))
        .await
        .unwrap()
        .token;
    for bad in [
        "@evil.example",
        ".evil.example/x",
        "v1/approvals",
        "",
        "http://evil.example/",
    ] {
        assert_eq!(
            up.get_json(&t, bad).await.unwrap_err(),
            UpstreamError::Unavailable,
            "{bad:?}"
        );
        assert_eq!(
            up.post_json(&t, bad, &json!({})).await.unwrap_err(),
            UpstreamError::Unavailable,
            "{bad:?}"
        );
    }
    assert!(up.get_json(&t, "/v1/approvals").await.is_ok());
}

fn cfg_with_ca(path: &std::path::Path) -> Config {
    let p = path.to_str().unwrap().to_string();
    Config::from_vars(|k| match k {
        "KCA_PUBLIC_ORIGIN" => Some("http://127.0.0.1:1".into()),
        "KCA_COORDINATOR_ADMIN_URL" => Some("https://coordinator.example:9002".into()),
        "KCA_COORDINATOR_CA_FILE" => Some(p.clone()),
        _ => None,
    })
    .unwrap()
}

// A public root CA certificate (Amazon Root CA 3); it is only parsed, never used for traffic.
const CA_PEM: &str = "-----BEGIN CERTIFICATE-----
MIIBtjCCAVugAwIBAgITBmyf1XSXNmY/Owua2eiedgPySjAKBggqhkjOPQQDAjA5
MQswCQYDVQQGEwJVUzEPMA0GA1UEChMGQW1hem9uMRkwFwYDVQQDExBBbWF6b24g
Um9vdCBDQSAzMB4XDTE1MDUyNjAwMDAwMFoXDTQwMDUyNjAwMDAwMFowOTELMAkG
A1UEBhMCVVMxDzANBgNVBAoTBkFtYXpvbjEZMBcGA1UEAxMQQW1hem9uIFJvb3Qg
Q0EgMzBZMBMGByqGSM49AgEGCCqGSM49AwEHA0IABCmXp8ZBf8ANm+gBG1bG8lKl
ui2yEujSLtf6ycXYqm0fc4E7O5hrOXwzpcVOho6AF2hiRVd9RFgdszflZwjrZt6j
QjBAMA8GA1UdEwEB/wQFMAMBAf8wDgYDVR0PAQH/BAQDAgGGMB0GA1UdDgQWBBSr
ttvXBp43rDCGB5Fwx5zEGbF4wDAKBggqhkjOPQQDAgNJADBGAiEA4IWSoxe3jfkr
BqWTrBqYaGFy+uGh0PsceGCmQ5nFuMQCIQCcAu/xlJyzlvnrxir4tiz+OpAUFteM
YyRIHN8wfdVoOw==
-----END CERTIFICATE-----
";

#[test]
fn the_coordinator_ca_file_is_loaded_and_validated() {
    let dir = tempfile::tempdir().unwrap();
    let good = dir.path().join("ca.pem");
    // A bundle of two certificates loads.
    std::fs::write(&good, format!("{CA_PEM}{CA_PEM}")).unwrap();
    assert!(Upstream::new(&cfg_with_ca(&good)).is_ok());

    let junk = dir.path().join("junk.pem");
    std::fs::write(&junk, "not a certificate").unwrap();
    let e = Upstream::new(&cfg_with_ca(&junk)).err().unwrap();
    assert!(e.contains("KCA_COORDINATOR_CA_FILE"), "{e}");

    let missing = dir.path().join("missing.pem");
    let e = Upstream::new(&cfg_with_ca(&missing)).err().unwrap();
    assert!(e.contains("cannot be read"), "{e}");
}

/// A coordinator that closes a keep-alive connection after 300 ms without a request (as its 10 s header read timeout
/// does): a client that keeps idle connections longer sometimes writes into the close and fails. With the pool
/// retiring idle connections first, every request after the pause opens a fresh connection and succeeds.
#[tokio::test]
async fn idle_pooled_connections_are_retired_before_the_server_closes_them() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = listener.accept().await.unwrap();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                loop {
                    match tokio::time::timeout(Duration::from_millis(300), s.read(&mut buf)).await {
                        Ok(Ok(n)) if n > 0 => {
                            let body = r#"{"user_id":"11111111-1111-1111-1111-111111111111","username":"u"}"#;
                            let resp = format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\n\r\n{body}", body.len());
                            if s.write_all(resp.as_bytes()).await.is_err() {
                                return;
                            }
                        }
                        _ => return,
                    }
                }
            });
        }
    });
    let cfg = Config::from_vars(|k| match k {
        "KCA_PUBLIC_ORIGIN" => Some("http://127.0.0.1:1".into()),
        "KCA_COORDINATOR_ADMIN_URL" => Some(format!("http://{addr}")),
        _ => None,
    })
    .unwrap();
    let up = Upstream::with_pool_idle_timeout(&cfg, Duration::from_millis(100)).unwrap();
    let t = pw("t");
    for _ in 0..8 {
        assert!(up.get_json(&t, "/v1/session").await.is_ok());
        // Past the pool's retirement, around the server's close.
        tokio::time::sleep(Duration::from_millis(290)).await;
    }
}

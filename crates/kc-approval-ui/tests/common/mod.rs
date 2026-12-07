//! Shared harness: the app and a `kca-fake` coordinator over real HTTP, and an SSE test client.
#![allow(dead_code)]

use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use bytes::Bytes;
use futures::stream::BoxStream;
use futures::StreamExt;
use kc_approval_ui::config::Config;
use kc_approval_ui::http::{router, router_with_timeout, AppState};
use kc_approval_ui::hub::HubConfig;
use kc_approval_ui::session::SessionId;
use kc_approval_ui::upstream::{SseEvent, SseParser};
use kca_fake::{Fake, FakeHandle};
use reqwest::{Client, RequestBuilder, Response, StatusCode};
use serde_json::{json, Value};
use uuid::Uuid;

/// Every wait in the tests is bounded by this.
pub const WAIT: Duration = Duration::from_secs(8);

/// Short durations so no test waits long; the idle watchdog is off unless a test asks for it.
pub fn fast_hub() -> HubConfig {
    HubConfig {
        idle_timeout: Duration::from_secs(30),
        header_timeout: Duration::from_secs(5),
        backoff_min: Duration::from_millis(30),
        backoff_max: Duration::from_millis(200),
        poll_interval: Duration::from_secs(30),
        stream_retry: Duration::from_secs(30),
        grace: Duration::from_millis(1000),
        keepalive: Duration::from_millis(100),
        max_tabs: 16,
        tab_queue: 256,
        ring_cap: 1024,
    }
}

pub struct Opts {
    pub ttl: Duration,
    pub hub: HubConfig,
    /// Point the app at this coordinator URL instead of the fake.
    pub admin_url: Option<String>,
    /// Serve through `router_with_timeout` with this request timeout.
    pub request_timeout: Option<Duration>,
}

impl Default for Opts {
    fn default() -> Self {
        Opts {
            ttl: Duration::from_secs(3600),
            hub: fast_hub(),
            admin_url: None,
            request_timeout: None,
        }
    }
}

pub struct Env {
    pub fake: FakeHandle,
    pub addr: SocketAddr,
    pub origin: String,
    pub http: Client,
    pub state: AppState,
}

pub async fn env(o: Opts) -> Env {
    let fake = Fake::start().await;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let origin = format!("http://{addr}");
    let admin = o.admin_url.unwrap_or_else(|| fake.admin_url.clone());
    let config = Config::from_vars(|k| match k {
        "KCA_PUBLIC_ORIGIN" => Some(origin.clone()),
        "KCA_COORDINATOR_ADMIN_URL" => Some(admin.clone()),
        _ => None,
    })
    .unwrap();
    let state = AppState::with_options(Arc::new(config), o.ttl, o.hub).unwrap();
    let app = match o.request_timeout {
        Some(t) => router_with_timeout(state.clone(), t),
        None => router(state.clone()),
    }
    .into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    Env {
        fake,
        addr,
        origin,
        http: Client::builder()
            .timeout(Duration::from_secs(10))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .unwrap(),
        state,
    }
}

impl Env {
    pub fn url(&self, path: &str) -> String {
        format!("http://{}{}", self.addr, path)
    }

    pub fn get(&self, path: &str, cookie: &str) -> RequestBuilder {
        self.http.get(self.url(path)).header("cookie", cookie)
    }

    pub fn post(&self, path: &str, cookie: &str) -> RequestBuilder {
        self.http
            .post(self.url(path))
            .header("origin", &self.origin)
            .header("cookie", cookie)
    }

    pub fn put(&self, path: &str, cookie: &str) -> RequestBuilder {
        self.http
            .put(self.url(path))
            .header("origin", &self.origin)
            .header("cookie", cookie)
    }

    pub fn delete(&self, path: &str, cookie: &str) -> RequestBuilder {
        self.http
            .delete(self.url(path))
            .header("origin", &self.origin)
            .header("cookie", cookie)
    }

    pub async fn ctl(&self, path: &str, body: Value) -> Value {
        let r = self
            .http
            .post(format!("{}/control/{path}", self.fake.control))
            .json(&body)
            .send()
            .await
            .unwrap();
        assert!(r.status().is_success(), "control {path}: {}", r.status());
        r.json().await.unwrap_or_default()
    }

    pub async fn count(&self, what: &str) -> u64 {
        let v: Value = self
            .http
            .get(format!("{}/control/{what}", self.fake.control))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        v["count"].as_u64().unwrap()
    }

    pub async fn wait_count(&self, what: &str, n: u64) {
        let end = tokio::time::Instant::now() + WAIT;
        while tokio::time::Instant::now() < end {
            if self.count(what).await == n {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(self.count(what).await, n, "{what}");
    }

    pub async fn wait_hubs(&self, n: usize) {
        let end = tokio::time::Instant::now() + WAIT;
        while tokio::time::Instant::now() < end {
            if self.state.hubs.hub_count() == n {
                return;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(self.state.hubs.hub_count(), n, "hub count");
    }

    pub async fn add_user(&self, name: &str, pw: &str) -> Uuid {
        let v = self
            .ctl("add_user", json!({"username": name, "password": pw}))
            .await;
        v["id"].as_str().unwrap().parse().unwrap()
    }

    /// `add_user` with extra control members merged in (`tools_grant`, `volumes_admin`, ...).
    pub async fn add_user_with(&self, name: &str, pw: &str, extra: Value) -> Uuid {
        let mut body = json!({"username": name, "password": pw});
        if let (Some(b), Some(x)) = (body.as_object_mut(), extra.as_object()) {
            for (k, v) in x {
                b.insert(k.clone(), v.clone());
            }
        }
        let v = self.ctl("add_user", body).await;
        v["id"].as_str().unwrap().parse().unwrap()
    }

    /// The fake's `{gets, lists, puts, deletes}` counters.
    pub async fn tools_stats(&self) -> Value {
        self.http
            .get(format!("{}/control/tools_stats", self.fake.control))
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap()
    }

    /// Logs in and returns the `name=value` cookie and the session id.
    pub async fn login(&self, user: &str, pw: &str) -> (String, SessionId) {
        let r = self
            .post("/auth/login", "")
            .json(&json!({"username": user, "password": pw}))
            .send()
            .await
            .unwrap();
        assert_eq!(r.status(), StatusCode::NO_CONTENT);
        let c = r
            .headers()
            .get_all("set-cookie")
            .iter()
            .map(|v| v.to_str().unwrap().to_string())
            .find(|c| c.starts_with("kca_session="))
            .unwrap();
        let pair = c.split(';').next().unwrap().to_string();
        let id = SessionId::parse(pair.split_once('=').unwrap().1).unwrap();
        (pair, id)
    }

    pub async fn approval(&self, owner: &str, tool: &str, args: Value) -> (String, String) {
        let v = self
            .ctl(
                "create_approval",
                json!({"owner": owner, "tool": tool, "arguments": args, "ttl_secs": 300}),
            )
            .await;
        (
            v["id"].as_str().unwrap().to_string(),
            v["arguments_sha256"].as_str().unwrap().to_string(),
        )
    }

    pub fn events_request(&self, cookie: &str) -> RequestBuilder {
        // Streams outlive the client's default request timeout.
        self.get("/api/events", cookie)
            .timeout(Duration::from_secs(60))
            .header("accept", "text/event-stream")
    }

    /// Opens a tab that resumes from `last_event_id`.
    pub async fn tab_resuming(&self, cookie: &str, last_event_id: &str) -> Sse {
        let r = tokio::time::timeout(
            WAIT,
            self.events_request(cookie)
                .header("last-event-id", last_event_id)
                .send(),
        )
        .await
        .expect("events response")
        .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        Sse::new(r)
    }

    /// Opens a tab and checks the response head.
    pub async fn tab(&self, cookie: &str) -> Sse {
        let r = tokio::time::timeout(WAIT, self.events_request(cookie).send())
            .await
            .expect("events response")
            .unwrap();
        assert_eq!(r.status(), StatusCode::OK);
        Sse::new(r)
    }
}

pub struct Sse {
    bytes: BoxStream<'static, reqwest::Result<Bytes>>,
    parser: SseParser,
    queue: VecDeque<SseEvent>,
    /// Everything received, comments included.
    pub raw: String,
}

impl Sse {
    pub fn new(r: Response) -> Sse {
        Sse {
            bytes: r.bytes_stream().boxed(),
            parser: SseParser::default(),
            queue: VecDeque::new(),
            raw: String::new(),
        }
    }

    /// The next event, or `None` when the stream has ended. Panics after `d`.
    pub async fn next_within(&mut self, d: Duration) -> Option<SseEvent> {
        let deadline = tokio::time::Instant::now() + d;
        loop {
            if let Some(e) = self.queue.pop_front() {
                return Some(e);
            }
            match tokio::time::timeout_at(deadline, self.bytes.next()).await {
                Err(_) => panic!(
                    "timed out waiting for an event; received so far: {:?}",
                    self.raw
                ),
                Ok(None) | Ok(Some(Err(_))) => return None,
                Ok(Some(Ok(b))) => {
                    self.raw.push_str(&String::from_utf8_lossy(&b));
                    self.queue.extend(self.parser.push(&b).expect("parseable"));
                }
            }
        }
    }

    pub async fn next(&mut self) -> Option<SseEvent> {
        self.next_within(WAIT).await
    }

    /// The next event, which must be `name`; returns its JSON data.
    pub async fn expect(&mut self, name: &str) -> Value {
        let e = self
            .next()
            .await
            .unwrap_or_else(|| panic!("stream ended while waiting for {name}"));
        assert_eq!(e.event, name, "data: {}", e.data);
        serde_json::from_str(&e.data).unwrap()
    }

    /// The next event, which must be `name`; returns the whole event (its `id` too).
    pub async fn expect_event(&mut self, name: &str) -> SseEvent {
        let e = self
            .next()
            .await
            .unwrap_or_else(|| panic!("stream ended while waiting for {name}"));
        assert_eq!(e.event, name, "data: {}", e.data);
        e
    }

    /// Skips events until `name` arrives.
    pub async fn until(&mut self, name: &str) -> Value {
        loop {
            let e = self
                .next()
                .await
                .unwrap_or_else(|| panic!("stream ended while waiting for {name}"));
            if e.event == name {
                return serde_json::from_str(&e.data).unwrap();
            }
        }
    }

    /// Asserts the stream ends (events before the end are returned).
    pub async fn ends(&mut self) -> Vec<SseEvent> {
        let mut seen = vec![];
        while let Some(e) = self.next().await {
            seen.push(e);
        }
        seen
    }

    /// No event arrives within `d`; the stream stays open.
    pub async fn quiet_for(&mut self, d: Duration) {
        let deadline = tokio::time::Instant::now() + d;
        loop {
            if let Some(e) = self.queue.pop_front() {
                panic!("unexpected event {} {}", e.event, e.data);
            }
            match tokio::time::timeout_at(deadline, self.bytes.next()).await {
                Err(_) => return,
                Ok(None) | Ok(Some(Err(_))) => panic!("stream ended"),
                Ok(Some(Ok(b))) => {
                    self.raw.push_str(&String::from_utf8_lossy(&b));
                    self.queue.extend(self.parser.push(&b).expect("parseable"));
                }
            }
        }
    }
}

pub fn ids(items: &Value) -> Vec<String> {
    items["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["id"].as_str().unwrap().to_string())
        .collect()
}

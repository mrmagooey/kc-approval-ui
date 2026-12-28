//! Router, security headers, timeouts and the embedded UI.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;
use tokio_util::sync::CancellationToken;
use tower_http::limit::RequestBodyLimitLayer;

use crate::auth::{self, Oidc};
use crate::checks::require_same_origin_post;
use crate::config::Config;
use crate::errors::ApiError;
use crate::hub::{HubConfig, Hubs};
use crate::limiter::{LoginLimiter, OidcStartLimiter};
use crate::session::{Sessions, SESSION_TTL, SWEEP_INTERVAL};
use crate::upstream::Upstream;
use crate::{activity, api, delegated, notice_grants, tasks, tools};

pub const BODY_LIMIT: usize = 16 * 1024;
/// The body limit of the tools registry write routes (a manifest may carry a large schema).
pub const TOOLS_BODY_LIMIT: usize = 1024 * 1024;
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const CSP: &str = "default-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'";

const INDEX_HTML: &str = include_str!("../ui/index.html");
const LOGIN_HTML: &str = include_str!("../ui/login.html");
const APP_JS: &str = include_str!("../ui/app.js");
const LOGIN_JS: &str = include_str!("../ui/login.js");
const RENDER_JS: &str = include_str!("../ui/render.js");
const RELIST_JS: &str = include_str!("../ui/relist.js");
const STREAM_JS: &str = include_str!("../ui/stream.js");
const ACTIVITY_STATIONS_JS: &str = include_str!("../ui/activity-stations.js");
const ACTIVITY_BOARD_JS: &str = include_str!("../ui/activity-board.js");
const ACTIVITY_FEED_JS: &str = include_str!("../ui/activity-feed.js");
const ACTIVITY_MAP_JS: &str = include_str!("../ui/activity-map.js");
const ACTIVITY_JS: &str = include_str!("../ui/activity.js");
const TOOLS_DIFF_JS: &str = include_str!("../ui/tools-diff.js");
const TOOLS_JS: &str = include_str!("../ui/tools.js");
const SANITIZE_JS: &str = include_str!("../ui/sanitize.js");
const TASKS_FORMAT_JS: &str = include_str!("../ui/tasks-format.js");
const TASKS_MERGE_JS: &str = include_str!("../ui/tasks-merge.js");
const POLL_POLICY_JS: &str = include_str!("../ui/poll-policy.js");
const TASKS_JS: &str = include_str!("../ui/tasks.js");
const NOTICES_FORMAT_JS: &str = include_str!("../ui/notices-format.js");
const NOTICES_JS: &str = include_str!("../ui/notices.js");
const DELEGATED_JS: &str = include_str!("../ui/delegated.js");
const STYLE_CSS: &str = include_str!("../ui/style.css");

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub upstream: Upstream,
    pub sessions: Sessions,
    pub login_limiter: LoginLimiter,
    pub oidc_start_limiter: OidcStartLimiter,
    /// Present when OIDC is configured.
    pub oidc: Option<Arc<Oidc>>,
    pub hubs: Hubs,
    /// The timings of the per-tab activity streams (the same value the hubs use).
    pub stream_cfg: HubConfig,
    /// Cancelled on process shutdown: ends every hub and closes every event stream.
    pub shutdown: CancellationToken,
}

impl AppState {
    /// Production state: one-hour sessions. Starts the session expiry sweeper, so it must run
    /// inside a tokio runtime.
    pub fn new(config: Arc<Config>) -> Result<AppState, String> {
        Self::with_session_ttl(config, SESSION_TTL)
    }

    pub fn with_session_ttl(config: Arc<Config>, ttl: Duration) -> Result<AppState, String> {
        Self::with_options(config, ttl, HubConfig::default())
    }

    pub fn with_options(
        config: Arc<Config>,
        ttl: Duration,
        hub: HubConfig,
    ) -> Result<AppState, String> {
        let sessions = Sessions::new(ttl);
        sessions.spawn_sweeper(SWEEP_INTERVAL);
        let upstream = Upstream::new(&config)?;
        let shutdown = CancellationToken::new();
        Ok(AppState {
            hubs: Hubs::new(
                sessions.clone(),
                upstream.clone(),
                hub.clone(),
                shutdown.clone(),
            ),
            stream_cfg: hub,
            shutdown,
            upstream,
            oidc: config
                .oidc
                .as_ref()
                .map(|_| Oidc::new().map(Arc::new))
                .transpose()?,
            sessions,
            login_limiter: LoginLimiter::new(),
            oidc_start_limiter: OidcStartLimiter::new(),
            config,
        })
    }
}

/// Sets the headers every response carries. `no-store` goes on HTML and `/api/*`; HSTS only on
/// https origins. No CORS headers are ever added.
pub async fn security_headers(State(secure): State<bool>, req: Request, next: Next) -> Response {
    let path = req.uri().path();
    let api = path == "/api" || path.starts_with("/api/");
    let auth = path == "/auth" || path.starts_with("/auth/");
    let mut r = next.run(req).await;
    let html = r
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("text/html"));
    let h = r.headers_mut();
    h.insert(
        header::CONTENT_SECURITY_POLICY,
        HeaderValue::from_static(CSP),
    );
    h.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
    if secure {
        h.insert(
            header::STRICT_TRANSPORT_SECURITY,
            HeaderValue::from_static("max-age=31536000"),
        );
    }
    if html || api || auth {
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    r
}

/// One INFO line per request: method, path (never the query), status and latency. Headers,
/// cookies and bodies are not logged. For `/api/events` it is logged when the response starts.
async fn access_log(req: Request, next: Next) -> Response {
    let method = req.method().clone();
    let path = req.uri().path().to_string();
    let start = std::time::Instant::now();
    let r = next.run(req).await;
    tracing::info!(
        method = %method,
        path = %path,
        status = r.status().as_u16(),
        ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX),
        "request"
    );
    r
}

/// A per-request timeout, except the long-lived event stream. `/api` paths answer with the JSON
/// error body.
async fn timeout(State(limit): State<Duration>, req: Request, next: Next) -> Response {
    let path = req.uri().path();
    if matches!(
        path,
        "/api/events" | "/api/activity/events" | delegated::EVENTS_PATH
    ) {
        return next.run(req).await;
    }
    let api = path == "/api" || path.starts_with("/api/");
    match tokio::time::timeout(limit, next.run(req)).await {
        Ok(r) => r,
        Err(_) if api => ApiError::request_timeout().into_response(),
        Err(_) => StatusCode::REQUEST_TIMEOUT.into_response(),
    }
}

fn html(text: &'static str) -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], text)
}

fn asset(content_type: &'static str, text: &'static str) -> impl IntoResponse {
    ([(header::CONTENT_TYPE, content_type)], text)
}

const JS: &str = "text/javascript; charset=utf-8";

pub fn router(state: AppState) -> Router {
    router_with_timeout(state, REQUEST_TIMEOUT)
}

/// `router` with a chosen request timeout (a test seam; the event streams stay exempt).
pub fn router_with_timeout(state: AppState, limit: Duration) -> Router {
    build(
        state,
        auth::routes()
            .merge(api::routes())
            .merge(activity::routes())
            .merge(delegated::routes())
            .merge(tools::read_routes())
            .merge(tasks::read_routes())
            .merge(notice_grants::routes()),
        tools::write_routes(),
        limit,
    )
}

/// The router with extra routes merged in and an explicit timeout. The 16 KiB body limit wraps the
/// request body itself and covers every static route and `extra`, so it holds whichever extractor
/// a handler uses. `wide` carries its own 1 MiB limit; each router keeps its own layer through the
/// merge, so a GET in `extra` and a PUT in `wide` may share a path. The shared layers (timeout,
/// origin, headers, access log) wrap both, and the origin check runs before either limit.
pub(crate) fn build(
    state: AppState,
    extra: Router<AppState>,
    wide: Router<AppState>,
    limit: Duration,
) -> Router {
    let origin: Arc<str> = Arc::from(state.config.public_origin_str.as_str());
    let secure = state.config.secure;
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/", get(|| async { html(INDEX_HTML) }))
        .route("/login", get(|| async { html(LOGIN_HTML) }))
        .route("/app.js", get(|| async { asset(JS, APP_JS) }))
        .route("/login.js", get(|| async { asset(JS, LOGIN_JS) }))
        .route("/render.js", get(|| async { asset(JS, RENDER_JS) }))
        .route("/relist.js", get(|| async { asset(JS, RELIST_JS) }))
        .route("/stream.js", get(|| async { asset(JS, STREAM_JS) }))
        .route(
            "/activity-stations.js",
            get(|| async { asset(JS, ACTIVITY_STATIONS_JS) }),
        )
        .route(
            "/activity-board.js",
            get(|| async { asset(JS, ACTIVITY_BOARD_JS) }),
        )
        .route(
            "/activity-feed.js",
            get(|| async { asset(JS, ACTIVITY_FEED_JS) }),
        )
        .route(
            "/activity-map.js",
            get(|| async { asset(JS, ACTIVITY_MAP_JS) }),
        )
        .route("/activity.js", get(|| async { asset(JS, ACTIVITY_JS) }))
        .route("/tools-diff.js", get(|| async { asset(JS, TOOLS_DIFF_JS) }))
        .route("/tools.js", get(|| async { asset(JS, TOOLS_JS) }))
        .route("/sanitize.js", get(|| async { asset(JS, SANITIZE_JS) }))
        .route(
            "/tasks-format.js",
            get(|| async { asset(JS, TASKS_FORMAT_JS) }),
        )
        .route(
            "/tasks-merge.js",
            get(|| async { asset(JS, TASKS_MERGE_JS) }),
        )
        .route(
            "/poll-policy.js",
            get(|| async { asset(JS, POLL_POLICY_JS) }),
        )
        .route("/tasks.js", get(|| async { asset(JS, TASKS_JS) }))
        .route("/delegated.js", get(|| async { asset(JS, DELEGATED_JS) }))
        .route(
            "/notices-format.js",
            get(|| async { asset(JS, NOTICES_FORMAT_JS) }),
        )
        .route("/notices.js", get(|| async { asset(JS, NOTICES_JS) }))
        .route(
            "/style.css",
            get(|| async { asset("text/css; charset=utf-8", STYLE_CSS) }),
        )
        .merge(extra)
        .layer(RequestBodyLimitLayer::new(BODY_LIMIT))
        .merge(wide.layer(RequestBodyLimitLayer::new(TOOLS_BODY_LIMIT)))
        .layer(middleware::from_fn_with_state(limit, timeout))
        .layer(middleware::from_fn_with_state(
            origin,
            require_same_origin_post,
        ))
        .layer(middleware::from_fn_with_state(secure, security_headers))
        .layer(middleware::from_fn(access_log))
        .with_state(state)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request as HttpRequest;
    use tower::ServiceExt;

    fn state(origin: &str) -> AppState {
        let cfg = Config::from_vars(|k| match k {
            "KCA_PUBLIC_ORIGIN" => Some(origin.to_string()),
            "KCA_COORDINATOR_ADMIN_URL" => Some("http://coordinator:9002".into()),
            _ => None,
        })
        .unwrap();
        AppState::new(Arc::new(cfg)).unwrap()
    }

    async fn get_path(origin: &str, path: &str) -> Response {
        router(state(origin))
            .oneshot(HttpRequest::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    fn hv<'a>(r: &'a Response, k: &str) -> Option<&'a str> {
        r.headers().get(k).and_then(|v| v.to_str().ok())
    }

    #[tokio::test]
    async fn headers_present_on_html_and_hsts_only_when_secure() {
        let r = get_path("https://a.example.com", "/").await;
        assert_eq!(r.status(), 200);
        assert_eq!(hv(&r, "content-security-policy"), Some(CSP));
        assert_eq!(hv(&r, "x-frame-options"), Some("DENY"));
        assert_eq!(hv(&r, "x-content-type-options"), Some("nosniff"));
        assert_eq!(hv(&r, "referrer-policy"), Some("no-referrer"));
        assert_eq!(hv(&r, "cache-control"), Some("no-store"));
        assert_eq!(
            hv(&r, "strict-transport-security"),
            Some("max-age=31536000")
        );
        assert!(hv(&r, "access-control-allow-origin").is_none());

        let r = get_path("http://127.0.0.1:8090", "/login").await;
        assert_eq!(r.status(), 200);
        assert_eq!(hv(&r, "cache-control"), Some("no-store"));
        assert!(hv(&r, "strict-transport-security").is_none());
        assert_eq!(hv(&r, "x-frame-options"), Some("DENY"));
    }

    #[tokio::test]
    async fn static_assets_have_content_types_csp_and_no_inline_script() {
        for (path, ct) in [
            ("/app.js", JS),
            ("/login.js", JS),
            ("/render.js", JS),
            ("/relist.js", JS),
            ("/stream.js", JS),
            ("/activity-stations.js", JS),
            ("/activity-board.js", JS),
            ("/activity-feed.js", JS),
            ("/activity-map.js", JS),
            ("/activity.js", JS),
            ("/tools-diff.js", JS),
            ("/tools.js", JS),
            ("/sanitize.js", JS),
            ("/tasks-format.js", JS),
            ("/tasks-merge.js", JS),
            ("/poll-policy.js", JS),
            ("/tasks.js", JS),
            ("/delegated.js", JS),
            ("/notices-format.js", JS),
            ("/notices.js", JS),
            ("/style.css", "text/css; charset=utf-8"),
            ("/", "text/html; charset=utf-8"),
            ("/login", "text/html; charset=utf-8"),
        ] {
            let r = get_path("http://127.0.0.1:8090", path).await;
            assert_eq!(r.status(), 200, "{path}");
            assert_eq!(hv(&r, "content-type"), Some(ct), "{path}");
            assert_eq!(hv(&r, "content-security-policy"), Some(CSP), "{path}");
            assert_eq!(hv(&r, "x-content-type-options"), Some("nosniff"), "{path}");
        }
    }

    #[test]
    fn pages_have_no_inline_script_style_or_handlers() {
        for page in [INDEX_HTML, LOGIN_HTML] {
            let l = page.to_ascii_lowercase();
            assert!(!l.contains("<style"));
            assert!(!l.contains(" style="));
            assert!(!l.contains("javascript:"));
            assert!(
                !l.contains(" onclick=") && !l.contains(" onload=") && !l.contains(" onerror=")
            );
            for tag in l.split("<script").skip(1) {
                let open = tag.split('>').next().unwrap();
                assert!(open.contains("src=\"/"), "inline script: {open}");
            }
        }
        for js in served_js() {
            assert!(!js.contains("innerHTML") && !js.contains("outerHTML"));
            assert!(!js.contains("insertAdjacentHTML") && !js.contains("document.write"));
            assert!(!js.contains("eval(") && !js.contains("new Function"));
            assert!(!js.contains("setAttribute('style'") && !js.contains("setAttribute(\"style\""));
        }
    }

    fn served_js() -> [&'static str; 18] {
        [
            APP_JS,
            LOGIN_JS,
            RENDER_JS,
            RELIST_JS,
            STREAM_JS,
            ACTIVITY_STATIONS_JS,
            ACTIVITY_BOARD_JS,
            ACTIVITY_FEED_JS,
            ACTIVITY_MAP_JS,
            ACTIVITY_JS,
            TOOLS_DIFF_JS,
            TOOLS_JS,
            SANITIZE_JS,
            TASKS_FORMAT_JS,
            TASKS_MERGE_JS,
            POLL_POLICY_JS,
            TASKS_JS,
            DELEGATED_JS,
        ]
    }

    #[test]
    fn ports_carry_the_mit_header() {
        const HEADER: &str = "Ported from lot-map (MIT, Copyright Aleksei Volodin)";
        for js in [ACTIVITY_MAP_JS, ACTIVITY_FEED_JS] {
            let head: String = js.chars().take(400).collect();
            assert!(head.contains(HEADER), "port lacks the header");
        }
        for js in [
            ACTIVITY_BOARD_JS,
            ACTIVITY_STATIONS_JS,
            TOOLS_DIFF_JS,
            TOOLS_JS,
            SANITIZE_JS,
            TASKS_FORMAT_JS,
            TASKS_MERGE_JS,
            POLL_POLICY_JS,
            TASKS_JS,
            DELEGATED_JS,
        ] {
            let head: String = js.chars().take(400).collect();
            assert!(!head.contains(HEADER), "original file claims to be a port");
        }
    }

    #[test]
    fn index_loads_the_activity_scripts_in_order() {
        let order = [
            "/relist.js",
            "/stream.js",
            "/activity-stations.js",
            "/activity-board.js",
            "/activity-feed.js",
            "/activity-map.js",
            "/activity.js",
            "/tools-diff.js",
            "/tools.js",
            "/sanitize.js",
            "/tasks-format.js",
            "/tasks-merge.js",
            "/poll-policy.js",
            "/tasks.js",
            "/delegated.js",
            "/notices-format.js",
            "/notices.js",
            "/app.js",
        ];
        let mut at = INDEX_HTML.find("src=\"/render.js\"").expect("render.js");
        for p in order {
            let tag = format!("src=\"{p}\"");
            let i = INDEX_HTML
                .find(&tag)
                .unwrap_or_else(|| panic!("{p} missing"));
            assert!(i > at, "{p} out of order");
            at = i;
        }
    }

    #[tokio::test]
    async fn no_store_on_api_paths_even_for_errors_but_not_healthz() {
        let r = get_path("https://a.example.com", "/api/nothing").await;
        assert_eq!(r.status(), 404);
        assert_eq!(hv(&r, "cache-control"), Some("no-store"));
        assert_eq!(hv(&r, "x-content-type-options"), Some("nosniff"));
        let r = get_path("https://a.example.com", "/healthz").await;
        assert_eq!(r.status(), 200);
        assert!(hv(&r, "cache-control").is_none());
    }

    #[tokio::test]
    async fn router_refuses_cross_site_post() {
        let r = router(state("https://a.example.com"))
            .oneshot(
                HttpRequest::post("/auth/logout")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), 403);
        assert_eq!(hv(&r, "x-frame-options"), Some("DENY"));
    }

    fn extra() -> Router<AppState> {
        use axum::routing::post;
        async fn raw(req: Request) -> StatusCode {
            match axum::body::to_bytes(req.into_body(), usize::MAX).await {
                Ok(_) => StatusCode::OK,
                Err(_) => StatusCode::PAYLOAD_TOO_LARGE,
            }
        }
        async fn bytes(_b: axum::body::Bytes) -> StatusCode {
            StatusCode::OK
        }
        async fn slow() -> &'static str {
            tokio::time::sleep(Duration::from_millis(300)).await;
            "late"
        }
        Router::new()
            .route("/api/raw", post(raw))
            .route("/api/bytes", post(bytes))
            .route("/auth/raw", post(raw))
            .route("/api/slow", get(slow))
            .route("/api/events", get(slow))
            .route("/api/activity/events", get(slow))
            .route("/api/activity/events/x", get(slow))
            .route("/api/delegated/approval-events", get(slow))
            .route("/api/delegated/approval-events/x", get(slow))
            .route("/slow", get(slow))
            .route("/auth/slow", get(slow))
            .route("/api/shared/:n", get(|| async { "got" }))
    }

    fn wide() -> Router<AppState> {
        use axum::routing::{post, put};
        async fn raw(req: Request) -> StatusCode {
            match axum::body::to_bytes(req.into_body(), usize::MAX).await {
                Ok(_) => StatusCode::OK,
                Err(_) => StatusCode::PAYLOAD_TOO_LARGE,
            }
        }
        Router::new()
            .route("/api/wide", post(raw))
            .route("/api/shared/:n", put(raw).delete(raw))
    }

    fn test_router(limit: Duration) -> Router {
        build(state("https://a.example.com"), extra(), wide(), limit)
    }

    async fn post_body(path: &str, n: usize, chunked: bool) -> StatusCode {
        send_body("POST", path, n, chunked, Some("https://a.example.com")).await
    }

    async fn send_body(
        method: &str,
        path: &str,
        n: usize,
        chunked: bool,
        origin: Option<&str>,
    ) -> StatusCode {
        let body = if chunked {
            let half = Ok::<_, std::io::Error>(axum::body::Bytes::from(vec![b'a'; n / 2]));
            let rest = Ok::<_, std::io::Error>(axum::body::Bytes::from(vec![b'a'; n - n / 2]));
            Body::from_stream(futures_util::stream::iter([half, rest]))
        } else {
            Body::from(vec![b'a'; n])
        };
        let mut b = HttpRequest::builder().method(method).uri(path);
        if let Some(o) = origin {
            b = b.header("origin", o);
        }
        test_router(REQUEST_TIMEOUT)
            .oneshot(b.body(body).unwrap())
            .await
            .unwrap()
            .status()
    }

    #[tokio::test]
    async fn wide_route_takes_one_mib_and_the_rest_stay_at_16_kib() {
        for chunked in [false, true] {
            assert_eq!(
                post_body("/api/wide", TOOLS_BODY_LIMIT, chunked).await,
                200,
                "wide at limit, chunked={chunked}"
            );
            assert_eq!(
                post_body("/api/wide", TOOLS_BODY_LIMIT + 1, chunked).await,
                413,
                "wide over limit, chunked={chunked}"
            );
            for path in ["/api/raw", "/api/bytes"] {
                assert_eq!(
                    post_body(path, BODY_LIMIT + 1, chunked).await,
                    413,
                    "{path} chunked={chunked}"
                );
            }
        }
    }

    #[tokio::test]
    async fn shared_path_merges_get_and_put_with_their_own_limits() {
        let o = Some("https://a.example.com");
        let r = test_router(REQUEST_TIMEOUT)
            .oneshot(
                HttpRequest::get("/api/shared/x")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), 200);
        assert_eq!(
            send_body("PUT", "/api/shared/x", 17 * 1024, false, o).await,
            200
        );
        assert_eq!(
            send_body("DELETE", "/api/shared/x", 17 * 1024, true, o).await,
            200
        );
        assert_eq!(
            send_body("PUT", "/api/shared/x", TOOLS_BODY_LIMIT + 1, false, o).await,
            413
        );
        assert_eq!(
            send_body("PUT", "/api/shared/x", TOOLS_BODY_LIMIT + 1, true, o).await,
            413
        );
        assert_eq!(post_body("/api/raw", 17 * 1024, false).await, 413);
    }

    #[tokio::test]
    async fn origin_is_checked_before_the_body_limit() {
        let r = test_router(REQUEST_TIMEOUT)
            .oneshot(
                HttpRequest::put("/api/shared/x")
                    .header("content-length", (2 * TOOLS_BODY_LIMIT).to_string())
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), 403);
        let b = axum::body::to_bytes(r.into_body(), 4096).await.unwrap();
        assert!(String::from_utf8_lossy(&b).contains("origin_mismatch"));
    }

    #[tokio::test]
    async fn oversize_body_is_rejected_for_every_reader_through_the_real_layers() {
        for path in ["/api/raw", "/api/bytes", "/auth/raw"] {
            assert_eq!(
                post_body(path, BODY_LIMIT, false).await,
                200,
                "{path} at limit"
            );
            assert_eq!(
                post_body(path, BODY_LIMIT + 1, false).await,
                413,
                "{path} over limit"
            );
        }
        // No Content-Length: the wrapped body must still stop at the limit.
        assert_eq!(post_body("/api/raw", BODY_LIMIT + 1, true).await, 413);
        assert_eq!(post_body("/api/raw", BODY_LIMIT, true).await, 200);
    }

    async fn timed(path: &str) -> Response {
        test_router(Duration::from_millis(50))
            .oneshot(HttpRequest::get(path).body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn api_timeout_is_json_and_keeps_headers() {
        let r = timed("/api/slow").await;
        assert_eq!(r.status(), 408);
        assert_eq!(hv(&r, "x-frame-options"), Some("DENY"));
        assert_eq!(hv(&r, "cache-control"), Some("no-store"));
        let b = axum::body::to_bytes(r.into_body(), 4096).await.unwrap();
        let j: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(j["code"], "request_timeout");
        let r = timed("/slow").await;
        assert_eq!(r.status(), 408);
        assert_eq!(hv(&r, "x-frame-options"), Some("DENY"));
    }

    #[tokio::test]
    async fn events_path_is_exempt_from_the_timeout() {
        let r = timed("/api/events").await;
        assert_eq!(r.status(), 200);
        // Only the exact path is exempt.
        assert_eq!(timed("/api/events/x").await.status(), 404);
        assert_eq!(timed("/api/activity/events").await.status(), 200);
        assert_eq!(timed("/api/activity/events/x").await.status(), 408);
        assert_eq!(timed("/api/delegated/approval-events").await.status(), 200);
        assert_eq!(
            timed("/api/delegated/approval-events/x").await.status(),
            408
        );
        assert_eq!(timed("/api/slow").await.status(), 408);
    }

    #[tokio::test]
    async fn no_store_on_auth_and_bare_api() {
        let r = timed("/auth/slow").await;
        assert_eq!(hv(&r, "cache-control"), Some("no-store"));
        let r = get_path("https://a.example.com", "/api").await;
        assert_eq!(hv(&r, "cache-control"), Some("no-store"));
        let r = get_path("https://a.example.com", "/auth/nothing").await;
        assert_eq!(hv(&r, "cache-control"), Some("no-store"));
    }
}

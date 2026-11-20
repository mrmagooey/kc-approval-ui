//! Router, security headers, timeouts and the embedded UI.

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{DefaultBodyLimit, Request, State};
use axum::http::{header, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::Router;

use crate::checks::require_same_origin_post;
use crate::config::Config;

pub const BODY_LIMIT: usize = 16 * 1024;
pub const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const CSP: &str = "default-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'";

const INDEX_HTML: &str = include_str!("../ui/index.html");
const LOGIN_HTML: &str = include_str!("../ui/login.html");

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
}

/// Sets the headers every response carries. `no-store` goes on HTML and `/api/*`; HSTS only on
/// https origins. No CORS headers are ever added.
pub async fn security_headers(State(secure): State<bool>, req: Request, next: Next) -> Response {
    let api = req.uri().path().starts_with("/api/");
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
    if html || api {
        h.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    r
}

/// 30 s per request, except the long-lived event stream.
async fn timeout(req: Request, next: Next) -> Response {
    if req.uri().path() == "/api/events" {
        return next.run(req).await;
    }
    match tokio::time::timeout(REQUEST_TIMEOUT, next.run(req)).await {
        Ok(r) => r,
        Err(_) => StatusCode::REQUEST_TIMEOUT.into_response(),
    }
}

fn html(text: &'static str) -> impl IntoResponse {
    ([(header::CONTENT_TYPE, "text/html; charset=utf-8")], text)
}

pub fn router(state: AppState) -> Router {
    let origin: Arc<str> = Arc::from(state.config.public_origin_str.as_str());
    let secure = state.config.secure;
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/", get(|| async { html(INDEX_HTML) }))
        .route("/login", get(|| async { html(LOGIN_HTML) }))
        .layer(DefaultBodyLimit::max(BODY_LIMIT))
        .layer(middleware::from_fn(timeout))
        .layer(middleware::from_fn_with_state(
            origin,
            require_same_origin_post,
        ))
        .layer(middleware::from_fn_with_state(secure, security_headers))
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
        AppState {
            config: Arc::new(cfg),
        }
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

    #[tokio::test]
    async fn oversize_body_is_rejected() {
        async fn echo(_body: axum::body::Bytes) -> StatusCode {
            StatusCode::OK
        }
        let app = Router::new()
            .route("/api/x", axum::routing::post(echo))
            .layer(DefaultBodyLimit::max(BODY_LIMIT));
        let r = app
            .oneshot(
                HttpRequest::post("/api/x")
                    .body(Body::from(vec![b'a'; BODY_LIMIT + 1]))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(r.status(), 413);
    }
}

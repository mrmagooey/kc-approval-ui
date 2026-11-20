//! The embedded UI over real HTTP: routes, content types and headers. No session is needed to
//! fetch the page or its assets, and nothing here is cacheable except the assets' lack of
//! `no-store` (HTML is `no-store`).

mod common;

use common::*;

const CSP: &str = "default-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'";

#[tokio::test]
async fn pages_and_assets_are_served_without_a_session_with_types_and_csp() {
    let e = env(Opts::default()).await;
    for (path, ct, needle) in [
        ("/", "text/html; charset=utf-8", "/app.js"),
        ("/login", "text/html; charset=utf-8", "/login.js"),
        ("/app.js", "text/javascript; charset=utf-8", "EventSource"),
        ("/login.js", "text/javascript; charset=utf-8", "/auth/login"),
        ("/render.js", "text/javascript; charset=utf-8", "KCARender"),
        (
            "/style.css",
            "text/css; charset=utf-8",
            "prefers-color-scheme",
        ),
    ] {
        let r = e.http.get(e.url(path)).send().await.unwrap();
        assert_eq!(r.status(), 200, "{path}");
        let h = r.headers().clone();
        assert_eq!(h["content-type"], ct, "{path}");
        assert_eq!(h["content-security-policy"], CSP, "{path}");
        assert_eq!(h["x-content-type-options"], "nosniff", "{path}");
        assert_eq!(h["x-frame-options"], "DENY", "{path}");
        assert!(h.get("access-control-allow-origin").is_none(), "{path}");
        let body = r.text().await.unwrap();
        assert!(body.contains(needle), "{path} lacks {needle}");
        if ct.starts_with("text/html") {
            assert_eq!(h["cache-control"], "no-store", "{path}");
        }
    }
}

#[tokio::test]
async fn unknown_static_paths_and_methods_are_refused() {
    let e = env(Opts::default()).await;
    for path in ["/app.css", "/ui/app.js", "/index.html", "/render.test.js"] {
        let r = e.http.get(e.url(path)).send().await.unwrap();
        assert_eq!(r.status(), 404, "{path}");
        assert_eq!(r.headers()["content-security-policy"], CSP, "{path}");
    }
    let r = e.post("/app.js", "").send().await.unwrap();
    assert_eq!(r.status(), 405);
}

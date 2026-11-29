//! Request checks: same-origin for state-changing methods, and the client IP.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;

use axum::extract::{Request, State};
use axum::http::{header, HeaderMap, Method};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use crate::errors::ApiError;

/// Spec 4.3: a state-changing request needs `Origin` exactly equal to the public origin (a missing
/// or `null` Origin is refused), and `Sec-Fetch-Site`, when present, must be `same-origin`.
pub async fn require_same_origin_post(
    State(origin): State<Arc<str>>,
    req: Request,
    next: Next,
) -> Response {
    if matches!(*req.method(), Method::GET | Method::HEAD | Method::OPTIONS) {
        return next.run(req).await;
    }
    let h = req.headers();
    // Exactly one Origin, and at most one Sec-Fetch-Site: duplicates are refused, not picked from.
    let mut origins = h.get_all(header::ORIGIN).iter();
    let origin_ok = match (origins.next(), origins.next()) {
        (Some(o), None) => o.to_str().is_ok_and(|o| o == &*origin),
        _ => false,
    };
    let mut sites = h.get_all("sec-fetch-site").iter();
    let site_ok = match (sites.next(), sites.next()) {
        (None, _) => true,
        (Some(s), None) => s.to_str().is_ok_and(|s| s == "same-origin"),
        (Some(_), Some(_)) => false,
    };
    if origin_ok && site_ok {
        next.run(req).await
    } else {
        ApiError::origin_mismatch().into_response()
    }
}

/// The socket peer, or with `hops = n > 0` the n-th `X-Forwarded-For` entry from the right.
/// A missing, short or malformed header yields the peer. Multiple header lines are joined.
pub fn client_ip(headers: &HeaderMap, peer: IpAddr, hops: usize) -> IpAddr {
    if hops == 0 {
        return peer;
    }
    let xff = headers
        .get_all("x-forwarded-for")
        .iter()
        .filter_map(|v| v.to_str().ok())
        .collect::<Vec<_>>()
        .join(",");
    xff.split(',')
        .rev()
        .nth(hops - 1)
        .and_then(|e| parse_ip(e.trim()))
        .unwrap_or(peer)
}

fn parse_ip(s: &str) -> Option<IpAddr> {
    if let Ok(ip) = s.parse::<IpAddr>() {
        return Some(ip);
    }
    if let Ok(sa) = s.parse::<SocketAddr>() {
        return Some(sa.ip());
    }
    s.strip_prefix('[')
        .and_then(|r| r.strip_suffix(']'))
        .and_then(|r| r.parse::<IpAddr>().ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request as HttpRequest, StatusCode};
    use axum::routing::{get, post};
    use axum::Router;
    use tower::ServiceExt;

    const ORIGIN: &str = "https://approve.example.com";

    fn app() -> Router {
        Router::new()
            .route("/auth/logout", post(|| async { "ok" }))
            .route("/api/approvals/x/decision", post(|| async { "ok" }))
            .route("/api/me", get(|| async { "ok" }))
            .route(
                "/api/tools/x",
                get(|| async { "ok" })
                    .put(|| async { "ok" })
                    .delete(|| async { "ok" }),
            )
            .layer(axum::middleware::from_fn_with_state(
                Arc::<str>::from(ORIGIN),
                require_same_origin_post,
            ))
    }

    async fn status(method: &str, uri: &str, hdrs: &[(&str, &str)]) -> StatusCode {
        let mut b = HttpRequest::builder().method(method).uri(uri);
        for (k, v) in hdrs {
            b = b.header(*k, *v);
        }
        app()
            .oneshot(b.body(Body::empty()).unwrap())
            .await
            .unwrap()
            .status()
    }

    #[tokio::test]
    async fn post_origin_rules() {
        for uri in ["/auth/logout", "/api/approvals/x/decision"] {
            assert_eq!(status("POST", uri, &[]).await, 403, "missing");
            assert_eq!(status("POST", uri, &[("origin", "null")]).await, 403);
            assert_eq!(
                status("POST", uri, &[("origin", "https://evil.example")]).await,
                403
            );
            assert_eq!(
                status(
                    "POST",
                    uri,
                    &[("origin", "https://approve.example.com:8443")]
                )
                .await,
                403
            );
            assert_eq!(status("POST", uri, &[("origin", ORIGIN)]).await, 200);
        }
    }

    #[tokio::test]
    async fn put_and_delete_origin_rules() {
        let u = "/api/tools/x";
        for m in ["PUT", "DELETE"] {
            assert_eq!(status(m, u, &[]).await, 403, "{m} missing");
            assert_eq!(status(m, u, &[("origin", "null")]).await, 403, "{m}");
            assert_eq!(
                status(m, u, &[("origin", "https://evil.example")]).await,
                403,
                "{m}"
            );
            assert_eq!(
                status(m, u, &[("origin", "https://approve.example.com:8443")]).await,
                403,
                "{m}"
            );
            assert_eq!(status(m, u, &[("origin", ORIGIN)]).await, 200, "{m}");
            let with = |s: &'static str| [("origin", ORIGIN), ("sec-fetch-site", s)];
            assert_eq!(status(m, u, &with("same-origin")).await, 200, "{m}");
            for s in ["cross-site", "same-site", "none"] {
                assert_eq!(status(m, u, &with(s)).await, 403, "{m} {s}");
            }
            assert_eq!(
                status(m, u, &[("origin", ORIGIN), ("origin", ORIGIN)]).await,
                403,
                "{m} dup origin"
            );
            assert_eq!(
                status(
                    m,
                    u,
                    &[
                        ("origin", ORIGIN),
                        ("sec-fetch-site", "same-origin"),
                        ("sec-fetch-site", "same-origin")
                    ]
                )
                .await,
                403,
                "{m} dup sec-fetch-site"
            );
        }
        assert_eq!(status("GET", u, &[]).await, 200);
    }

    #[tokio::test]
    async fn forbidden_body_is_origin_mismatch() {
        let r = app()
            .oneshot(
                HttpRequest::post("/auth/logout")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let b = axum::body::to_bytes(r.into_body(), 4096).await.unwrap();
        assert!(String::from_utf8_lossy(&b).contains("origin_mismatch"));
    }

    #[tokio::test]
    async fn sec_fetch_site_must_be_same_origin_when_present() {
        let u = "/auth/logout";
        let ok = |s: &'static str| [("origin", ORIGIN), ("sec-fetch-site", s)];
        assert_eq!(status("POST", u, &ok("same-origin")).await, 200);
        for s in ["cross-site", "same-site", "none"] {
            assert_eq!(status("POST", u, &ok(s)).await, 403, "{s}");
        }
    }

    #[tokio::test]
    async fn duplicate_headers_are_refused() {
        let u = "/auth/logout";
        assert_eq!(
            status("POST", u, &[("origin", ORIGIN), ("origin", ORIGIN)]).await,
            403
        );
        assert_eq!(
            status(
                "POST",
                u,
                &[("origin", ORIGIN), ("origin", "https://evil.example")]
            )
            .await,
            403
        );
        assert_eq!(
            status(
                "POST",
                u,
                &[
                    ("origin", ORIGIN),
                    ("sec-fetch-site", "same-origin"),
                    ("sec-fetch-site", "same-origin")
                ]
            )
            .await,
            403
        );
    }

    #[tokio::test]
    async fn other_methods_are_checked_and_get_is_not() {
        assert_eq!(status("GET", "/api/me", &[]).await, 200);
        // The check is a layer on the routed paths, so a DELETE there is refused too.
        assert_eq!(status("DELETE", "/auth/logout", &[]).await, 403);
    }

    fn xff(v: &[&str]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for x in v {
            h.append("x-forwarded-for", x.parse().unwrap());
        }
        h
    }

    #[test]
    fn client_ip_hops() {
        let peer: IpAddr = "10.0.0.9".parse().unwrap();
        let h = xff(&["1.1.1.1, 2.2.2.2, 3.3.3.3"]);
        assert_eq!(client_ip(&h, peer, 0), peer);
        assert_eq!(client_ip(&h, peer, 1), "3.3.3.3".parse::<IpAddr>().unwrap());
        assert_eq!(client_ip(&h, peer, 2), "2.2.2.2".parse::<IpAddr>().unwrap());
        assert_eq!(client_ip(&h, peer, 3), "1.1.1.1".parse::<IpAddr>().unwrap());
        assert_eq!(client_ip(&h, peer, 4), peer, "short header");
        assert_eq!(client_ip(&HeaderMap::new(), peer, 1), peer);
        assert_eq!(client_ip(&xff(&["junk"]), peer, 1), peer);
        // Malformed at the trusted position: peer, never a neighbouring entry.
        let h = xff(&["1.1.1.1, junk, 3.3.3.3"]);
        assert_eq!(client_ip(&h, peer, 2), peer);
        assert_eq!(client_ip(&xff(&["1.1.1.1,"]), peer, 1), peer);
    }

    #[test]
    fn client_ip_joins_lines_and_parses_ports_and_v6() {
        let peer: IpAddr = "10.0.0.9".parse().unwrap();
        let h = xff(&["1.1.1.1", "[2001:db8::1]:443"]);
        assert_eq!(
            client_ip(&h, peer, 1),
            "2001:db8::1".parse::<IpAddr>().unwrap()
        );
        assert_eq!(client_ip(&h, peer, 2), "1.1.1.1".parse::<IpAddr>().unwrap());
        assert_eq!(
            client_ip(&xff(&["[2001:db8::2]"]), peer, 1),
            "2001:db8::2".parse::<IpAddr>().unwrap()
        );
    }
}

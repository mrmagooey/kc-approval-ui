//! Browser-facing error bodies: `{code, message, status?, field?}`.

use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::Serialize;

const MAX_MESSAGE_CHARS: usize = 500;

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(into = "Body")]
pub struct ApiError {
    pub status: StatusCode,
    pub code: String,
    pub message: String,
    /// The approval's status on a `409 not_pending` (the body key is `status`).
    pub approval_status: Option<String>,
    pub field: Option<String>,
}

#[derive(Serialize)]
struct Body {
    code: String,
    message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    status: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    field: Option<String>,
}

impl From<ApiError> for Body {
    fn from(e: ApiError) -> Body {
        Body {
            code: e.code,
            message: e.message,
            status: e.approval_status,
            field: e.field,
        }
    }
}

impl ApiError {
    pub fn new(status: StatusCode, code: &str, message: &str) -> Self {
        ApiError {
            status,
            code: code.into(),
            message: message.into(),
            approval_status: None,
            field: None,
        }
    }

    pub fn upstream_unavailable() -> Self {
        Self::new(
            StatusCode::BAD_GATEWAY,
            "upstream_unavailable",
            "kubeclaw is unavailable",
        )
    }

    /// A write whose outcome is not known: the request may have reached core before it failed or its answer was
    /// unusable. Unlike `upstream_unavailable`, it does not promise that nothing was stored.
    pub fn upstream_outcome_unknown() -> Self {
        Self::new(
            StatusCode::BAD_GATEWAY,
            "upstream_outcome_unknown",
            "kubeclaw did not give a usable answer; the change may or may not have been applied",
        )
    }

    pub fn session_expired() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            "session_expired",
            "your session has ended",
        )
    }

    pub fn too_many_tabs() -> Self {
        Self::new(
            StatusCode::TOO_MANY_REQUESTS,
            "too_many_tabs",
            "too many open tabs",
        )
    }

    pub fn request_timeout() -> Self {
        Self::new(
            StatusCode::REQUEST_TIMEOUT,
            "request_timeout",
            "the request took too long",
        )
    }

    pub fn origin_mismatch() -> Self {
        Self::new(
            StatusCode::FORBIDDEN,
            "origin_mismatch",
            "cross-origin request refused",
        )
    }

    pub fn login_throttled() -> Self {
        Self::new(
            StatusCode::TOO_MANY_REQUESTS,
            "login_throttled",
            "too many sign-in attempts",
        )
    }

    /// Keeps the upstream status and only the whitelisted string fields of its JSON body.
    /// Anything else (extra fields, non-string values, non-JSON bodies) is dropped.
    pub fn from_upstream(status: StatusCode, body: &[u8]) -> Self {
        let v: serde_json::Value = serde_json::from_slice(body).unwrap_or_default();
        let field = |k: &str| v.get(k).and_then(|x| x.as_str()).map(str::to_owned);
        // A 2xx or 3xx here would make the browser treat an error body as success.
        let status = if status.is_client_error() || status.is_server_error() {
            status
        } else {
            StatusCode::BAD_GATEWAY
        };
        ApiError {
            status,
            code: field("code").unwrap_or_else(|| "upstream_error".into()),
            message: field("message")
                .map(|m| m.chars().take(MAX_MESSAGE_CHARS).collect())
                .unwrap_or_else(|| "request failed".into()),
            approval_status: field("status"),
            field: field("field"),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(self)).into_response()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upstream_body_is_whitelisted() {
        let body = br#"{"code":"not_pending","message":"nope","status":"approved","field":"x",
            "token":"SECRET","detail":{"a":1}}"#;
        let e = ApiError::from_upstream(StatusCode::CONFLICT, body);
        assert_eq!(e.status, StatusCode::CONFLICT);
        let j = serde_json::to_value(&e).unwrap();
        assert_eq!(
            j,
            serde_json::json!({"code":"not_pending","message":"nope","status":"approved","field":"x"})
        );
    }

    #[test]
    fn non_json_and_non_string_values_are_dropped() {
        let e = ApiError::from_upstream(StatusCode::BAD_REQUEST, b"<html>secret</html>");
        let j = serde_json::to_value(&e).unwrap();
        assert_eq!(j["code"], "upstream_error");
        assert!(!j.to_string().contains("secret"));
        assert!(j.get("status").is_none() && j.get("field").is_none());
        let e = ApiError::from_upstream(StatusCode::BAD_REQUEST, br#"{"code":5,"status":{"x":1}}"#);
        assert_eq!(e.code, "upstream_error");
        assert_eq!(e.approval_status, None);
    }

    #[test]
    fn status_is_clamped_and_message_truncated() {
        for s in [StatusCode::OK, StatusCode::ACCEPTED, StatusCode::FOUND] {
            assert_eq!(
                ApiError::from_upstream(s, b"{}").status,
                StatusCode::BAD_GATEWAY
            );
        }
        for s in [
            StatusCode::CONFLICT,
            StatusCode::TOO_MANY_REQUESTS,
            StatusCode::BAD_GATEWAY,
        ] {
            assert_eq!(ApiError::from_upstream(s, b"{}").status, s);
        }
        let long = format!(r#"{{"message":"{}"}}"#, "é".repeat(2000));
        let e = ApiError::from_upstream(StatusCode::BAD_REQUEST, long.as_bytes());
        assert_eq!(e.message.chars().count(), 500);
    }

    #[test]
    fn request_timeout_constructor() {
        let e = ApiError::request_timeout();
        assert_eq!(
            (e.status, e.code.as_str()),
            (StatusCode::REQUEST_TIMEOUT, "request_timeout")
        );
    }

    #[tokio::test]
    async fn into_response_is_json_with_status() {
        let r = ApiError::too_many_tabs().into_response();
        assert_eq!(r.status(), StatusCode::TOO_MANY_REQUESTS);
        let b = axum::body::to_bytes(r.into_body(), 4096).await.unwrap();
        let j: serde_json::Value = serde_json::from_slice(&b).unwrap();
        assert_eq!(j["code"], "too_many_tabs");
    }
}

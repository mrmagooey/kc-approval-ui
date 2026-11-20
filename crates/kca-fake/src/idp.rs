//! The fake OIDC IdP: `/authorize` (auto-approving, PKCE), `/token`, and minimal discovery. id_tokens are HS256 JWTs
//! signed with `FakeHandle::idp_secret`, carrying `iss`, `aud`, `sub`, `nonce` and `exp`.

use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Form, Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use jsonwebtoken::{Algorithm, EncodingKey, Header};
use serde_json::json;
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::state::{CodeInfo, Shared, CLIENT_ID, IDP_SECRET};

type S = State<Arc<Shared>>;

pub fn router(shared: Arc<Shared>) -> Router {
    Router::new()
        .route("/authorize", get(authorize))
        .route("/token", post(token))
        .route("/.well-known/openid-configuration", get(discovery))
        .with_state(shared)
}

async fn discovery(State(s): S) -> Response {
    let i = &s.idp_url;
    Json(json!({
        "issuer": i, "authorization_endpoint": format!("{i}/authorize"), "token_endpoint": format!("{i}/token"),
        "response_types_supported": ["code"], "subject_types_supported": ["public"],
        "id_token_signing_alg_values_supported": ["HS256"], "code_challenge_methods_supported": ["S256"],
    }))
    .into_response()
}

fn redirect(to: &str) -> Response {
    (StatusCode::FOUND, [(header::LOCATION, to.to_string())]).into_response()
}

fn oauth_error(status: StatusCode, code: &str, description: &str) -> Response {
    (
        status,
        Json(json!({"error": code, "error_description": description})),
    )
        .into_response()
}

fn invalid_request(description: &str) -> Response {
    oauth_error(StatusCode::BAD_REQUEST, "invalid_request", description)
}

/// Authorization endpoint. PKCE (`S256`), `client_id`, `redirect_uri` and `state` are all required.
async fn authorize(State(s): S, Query(q): Query<HashMap<String, String>>) -> Response {
    let get = |k: &str| q.get(k).filter(|v| !v.is_empty());
    if get("response_type").map(String::as_str) != Some("code") {
        return invalid_request("response_type must be code");
    }
    if get("client_id").map(String::as_str) != Some(CLIENT_ID) {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_client",
            "unknown client_id",
        );
    }
    let Some(redirect_uri) = get("redirect_uri") else {
        return invalid_request("redirect_uri is required");
    };
    let Ok(mut back) = url::Url::parse(redirect_uri) else {
        return invalid_request("redirect_uri is not a URL");
    };
    let Some(state) = get("state") else {
        return invalid_request("state is required");
    };
    let Some(challenge) = get("code_challenge") else {
        return invalid_request("code_challenge is required");
    };
    if get("code_challenge_method").map(String::as_str) != Some("S256") {
        return invalid_request("code_challenge_method must be S256");
    }
    let mut g = s.lock();
    {
        let mut pairs = back.query_pairs_mut();
        if g.idp.next_error.as_deref() == Some("authorize") {
            g.idp.next_error = None;
            pairs.append_pair("error", "access_denied");
        } else {
            let code = Uuid::new_v4().simple().to_string();
            let sub = get("login_hint")
                .cloned()
                .unwrap_or_else(|| g.idp.default_sub.clone());
            g.codes.insert(
                code.clone(),
                CodeInfo {
                    sub,
                    nonce: q.get("nonce").cloned(),
                    challenge: challenge.clone(),
                    redirect_uri: redirect_uri.clone(),
                },
            );
            pairs.append_pair("code", &code);
        }
        pairs.append_pair("state", state);
    }
    redirect(back.as_str())
}

/// Token endpoint. `code_verifier`, `client_id` and the same `redirect_uri` are required; a code is single use.
async fn token(State(s): S, Form(f): Form<HashMap<String, String>>) -> Response {
    let mut g = s.lock();
    if g.idp.next_error.as_deref() == Some("token") {
        g.idp.next_error = None;
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_grant",
            "injected by /control/idp",
        );
    }
    let get = |k: &str| f.get(k).filter(|v| !v.is_empty());
    if get("grant_type").map(String::as_str) != Some("authorization_code") {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "unsupported_grant_type",
            "grant_type must be authorization_code",
        );
    }
    if get("client_id").map(String::as_str) != Some(CLIENT_ID) {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_client",
            "unknown client_id",
        );
    }
    let (Some(code), Some(verifier), Some(redirect_uri)) =
        (get("code"), get("code_verifier"), get("redirect_uri"))
    else {
        return invalid_request("code, code_verifier and redirect_uri are required");
    };
    // A code is single use, whatever the rest of the request holds.
    let Some(info) = g.codes.remove(code) else {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_grant",
            "unknown or used code",
        );
    };
    if *redirect_uri != info.redirect_uri {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_grant",
            "redirect_uri does not match",
        );
    }
    if URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes())) != info.challenge {
        return oauth_error(
            StatusCode::BAD_REQUEST,
            "invalid_grant",
            "PKCE verification failed",
        );
    }
    let nonce = if std::mem::take(&mut g.idp.wrong_nonce) {
        Some("wrong-nonce".to_string())
    } else {
        info.nonce
    };
    let exp = chrono::Utc::now().timestamp() + g.idp.exp_in_secs;
    let mut claims = json!({"iss": s.idp_url, "aud": CLIENT_ID, "sub": info.sub, "exp": exp});
    if let Some(n) = nonce {
        claims["nonce"] = n.into();
    }
    let Ok(id_token) = jsonwebtoken::encode(
        &Header::new(Algorithm::HS256),
        &claims,
        &EncodingKey::from_secret(IDP_SECRET.as_bytes()),
    ) else {
        return oauth_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            "server_error",
            "could not sign the id_token",
        );
    };
    Json(json!({
        "access_token": Uuid::new_v4().simple().to_string(), "token_type": "Bearer", "expires_in": 300,
        "id_token": id_token,
    }))
    .into_response()
}

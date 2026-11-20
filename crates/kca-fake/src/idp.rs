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

async fn authorize(State(s): S, Query(q): Query<HashMap<String, String>>) -> Response {
    let Some(redirect_uri) = q.get("redirect_uri") else {
        return (StatusCode::BAD_REQUEST, "missing redirect_uri").into_response();
    };
    if q.get("client_id").is_some_and(|c| c != CLIENT_ID) {
        return (StatusCode::BAD_REQUEST, "unknown client_id").into_response();
    }
    let Ok(mut back) = url::Url::parse(redirect_uri) else {
        return (StatusCode::BAD_REQUEST, "bad redirect_uri").into_response();
    };
    let mut g = s.lock();
    {
        let mut pairs = back.query_pairs_mut();
        if g.idp.next_error.as_deref() == Some("authorize") {
            g.idp.next_error = None;
            pairs.append_pair("error", "access_denied");
        } else {
            let code = Uuid::new_v4().simple().to_string();
            let sub = q
                .get("login_hint")
                .filter(|h| !h.is_empty())
                .cloned()
                .unwrap_or(g.idp.default_sub.clone());
            g.codes.insert(
                code.clone(),
                CodeInfo {
                    sub,
                    nonce: q.get("nonce").cloned(),
                    challenge: q.get("code_challenge").cloned(),
                    method: q
                        .get("code_challenge_method")
                        .cloned()
                        .unwrap_or_else(|| "plain".into()),
                    redirect_uri: redirect_uri.clone(),
                },
            );
            pairs.append_pair("code", &code);
        }
        if let Some(st) = q.get("state") {
            pairs.append_pair("state", st);
        }
    }
    redirect(back.as_str())
}

fn oauth_error(code: &str) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({"error": code}))).into_response()
}

async fn token(State(s): S, Form(f): Form<HashMap<String, String>>) -> Response {
    let mut g = s.lock();
    if g.idp.next_error.as_deref() == Some("token") {
        g.idp.next_error = None;
        return oauth_error("invalid_grant");
    }
    if f.get("grant_type").map(String::as_str) != Some("authorization_code") {
        return oauth_error("unsupported_grant_type");
    }
    if f.get("client_id").is_some_and(|c| c != CLIENT_ID) {
        return oauth_error("invalid_client");
    }
    // A code is single use, whatever the rest of the request holds.
    let Some(info) = f.get("code").and_then(|c| g.codes.remove(c)) else {
        return oauth_error("invalid_grant");
    };
    if f.get("redirect_uri")
        .is_some_and(|r| *r != info.redirect_uri)
    {
        return oauth_error("invalid_grant");
    }
    if let Some(challenge) = &info.challenge {
        let Some(verifier) = f.get("code_verifier") else {
            return oauth_error("invalid_grant");
        };
        let computed = if info.method == "S256" {
            URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
        } else {
            verifier.clone()
        };
        if &computed != challenge {
            return oauth_error("invalid_grant");
        }
    }
    let nonce = if std::mem::take(&mut g.idp.wrong_nonce) {
        Some("wrong-nonce".to_string())
    } else {
        info.nonce
    };
    let exp = chrono::Utc::now().timestamp() + 300;
    let mut claims = json!({"iss": s.idp_url, "aud": CLIENT_ID, "sub": info.sub, "exp": exp});
    if let Some(n) = nonce {
        claims["nonce"] = n.into();
    }
    let id_token = jsonwebtoken::encode(
        &Header::new(Algorithm::HS256),
        &claims,
        &EncodingKey::from_secret(IDP_SECRET.as_bytes()),
    )
    .unwrap_or_default();
    Json(json!({
        "access_token": Uuid::new_v4().simple().to_string(), "token_type": "Bearer", "expires_in": 300,
        "id_token": id_token,
    }))
    .into_response()
}

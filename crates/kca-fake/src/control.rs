//! The JSON control surface (`FakeHandle::control`). Everything is `POST` with a JSON body except the two counters.
//!
//! | endpoint | body | answers |
//! |---|---|---|
//! | `POST /control/add_user` | `{username, password?, sub?}` (`sub` is the OIDC subject mapping to this user) | `{user_id}` |
//! | `POST /control/create_approval` | `{owner: username, tool, arguments, ttl_secs, reasons?, source?, rewritten_by?, turn_id?, channel_instance?, conversation_ref?}` | `{id, arguments_sha256}` |
//! | `POST /control/resolve` | `{id, state, resolution}` | `{}` (409 if not pending) |
//! | `POST /control/expire_token` | `{token}` | `{}` |
//! | `POST /control/set_token_ttl` | `{ttl_ms}` for tokens issued from now on (default 1 h) | `{}` |
//! | `POST /control/set_stream_cap` | `{cap}` per principal (default 4) | `{}` |
//! | `POST /control/set_decision_delay` | `{ms}`; above 0, decisions answer 202 and resolve after the delay | `{}` |
//! | `POST /control/set_keepalive` | `{ms}` for streams opened from now on (default 15000) | `{}` |
//! | `POST /control/fail_next` | `{path, status}`: the next request to that exact path answers `status` | `{}` |
//! | `POST /control/emit_reset` | `{}`: every open stream sends `reset` and closes | `{}` |
//! | `GET /control/stream_count` | | `{count}` open streams |
//! | `GET /control/logout_count` | | `{count}` successful `/admin/logout` calls |
//! | `POST /control/idp` | `{next_error?: "authorize"\|"token", wrong_nonce?: bool, default_sub?}`; one-shot errors | `{}` |

use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::state::{canonical_digest, Approval, Ev, Shared, User};

type S = State<Arc<Shared>>;

pub fn router(shared: Arc<Shared>) -> Router {
    Router::new()
        .route("/control/add_user", post(add_user))
        .route("/control/create_approval", post(create_approval))
        .route("/control/resolve", post(resolve))
        .route("/control/expire_token", post(expire_token))
        .route("/control/set_token_ttl", post(set_token_ttl))
        .route("/control/set_stream_cap", post(set_stream_cap))
        .route("/control/set_decision_delay", post(set_decision_delay))
        .route("/control/set_keepalive", post(set_keepalive))
        .route("/control/fail_next", post(fail_next))
        .route("/control/emit_reset", post(emit_reset))
        .route("/control/stream_count", get(stream_count))
        .route("/control/logout_count", get(logout_count))
        .route("/control/idp", post(idp))
        .with_state(shared)
}

fn ok() -> Response {
    Json(json!({})).into_response()
}

fn fail(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({"error": msg}))).into_response()
}

#[derive(Deserialize)]
struct AddUser {
    username: String,
    password: Option<String>,
    sub: Option<String>,
}

async fn add_user(State(s): S, Json(b): Json<AddUser>) -> Response {
    let mut g = s.lock();
    let id = Uuid::new_v4();
    g.users.retain(|u| u.username != b.username);
    g.users.push(User {
        id,
        username: b.username,
        password: b.password,
        sub: b.sub,
    });
    Json(json!({"user_id": id})).into_response()
}

#[derive(Deserialize)]
struct CreateApproval {
    owner: String,
    tool: String,
    arguments: Value,
    ttl_secs: Option<u64>,
    reasons: Option<Value>,
    source: Option<Value>,
    rewritten_by: Option<String>,
    turn_id: Option<String>,
    channel_instance: Option<String>,
    conversation_ref: Option<String>,
}

async fn create_approval(State(s): S, Json(b): Json<CreateApproval>) -> Response {
    let mut g = s.lock();
    let Some(owner) = g.users.iter().find(|u| u.username == b.owner).map(|u| u.id) else {
        return fail(StatusCode::NOT_FOUND, "unknown owner");
    };
    let now = Utc::now();
    let ttl = chrono::Duration::seconds(b.ttl_secs.unwrap_or(120) as i64);
    let digest = canonical_digest(&b.arguments);
    let a = Approval {
        id: Uuid::new_v4(),
        owner,
        state: "pending".into(),
        resolution: None,
        tool: b.tool,
        source: b.source.unwrap_or_else(|| json!({"kind": "registry"})),
        reasons: b
            .reasons
            .unwrap_or_else(|| json!([{"kind": "requires_approval"}])),
        rewritten_by: b.rewritten_by,
        arguments: b.arguments,
        digest: digest.clone(),
        turn_id: b.turn_id.unwrap_or_else(|| Uuid::new_v4().to_string()),
        channel_instance: b.channel_instance.unwrap_or_else(|| "web-1".into()),
        conversation_ref: b.conversation_ref.unwrap_or_else(|| "room-1".into()),
        created_at: now,
        expires_at: now + ttl,
        decided_at: None,
        deciding: false,
    };
    let (id, view) = (a.id, a.view(false));
    g.approvals.push(a);
    let _ = s.events.send(Ev::Created { owner, view });
    Json(json!({"id": id, "arguments_sha256": digest})).into_response()
}

#[derive(Deserialize)]
struct Resolve {
    id: Uuid,
    state: String,
    resolution: String,
}

async fn resolve(State(s): S, Json(b): Json<Resolve>) -> Response {
    let mut g = s.lock();
    if !g.approvals.iter().any(|a| a.id == b.id) {
        return fail(StatusCode::NOT_FOUND, "unknown approval");
    }
    match s.resolve_locked(&mut g, b.id, &b.state, &b.resolution) {
        Some(_) => ok(),
        None => fail(StatusCode::CONFLICT, "not pending"),
    }
}

#[derive(Deserialize)]
struct Token {
    token: String,
}

async fn expire_token(State(s): S, Json(b): Json<Token>) -> Response {
    s.lock().tokens.remove(&b.token);
    ok()
}

#[derive(Deserialize)]
struct Ms {
    #[serde(alias = "ttl_ms")]
    ms: u64,
}

async fn set_token_ttl(State(s): S, Json(b): Json<Ms>) -> Response {
    s.lock().token_ttl = Duration::from_millis(b.ms);
    ok()
}

async fn set_decision_delay(State(s): S, Json(b): Json<Ms>) -> Response {
    s.lock().decision_delay = Duration::from_millis(b.ms);
    ok()
}

async fn set_keepalive(State(s): S, Json(b): Json<Ms>) -> Response {
    s.lock().keepalive = Duration::from_millis(b.ms.max(1));
    ok()
}

#[derive(Deserialize)]
struct Cap {
    cap: usize,
}

async fn set_stream_cap(State(s): S, Json(b): Json<Cap>) -> Response {
    s.lock().stream_cap = b.cap;
    ok()
}

#[derive(Deserialize)]
struct FailNext {
    path: String,
    status: u16,
}

async fn fail_next(State(s): S, Json(b): Json<FailNext>) -> Response {
    s.lock().fail_next.entry(b.path).or_default().push(b.status);
    ok()
}

async fn emit_reset(State(s): S) -> Response {
    let _ = s.events.send(Ev::Reset);
    ok()
}

async fn stream_count(State(s): S) -> Response {
    Json(json!({"count": s.lock().stream_total})).into_response()
}

async fn logout_count(State(s): S) -> Response {
    Json(json!({"count": s.lock().logout_count})).into_response()
}

#[derive(Deserialize)]
struct Idp {
    next_error: Option<String>,
    wrong_nonce: Option<bool>,
    default_sub: Option<String>,
}

async fn idp(State(s): S, Json(b): Json<Idp>) -> Response {
    let mut g = s.lock();
    if b.next_error.is_some() {
        g.idp.next_error = b.next_error.filter(|e| !e.is_empty());
    }
    if let Some(w) = b.wrong_nonce {
        g.idp.wrong_nonce = w;
    }
    if let Some(d) = b.default_sub {
        g.idp.default_sub = d;
    }
    ok()
}

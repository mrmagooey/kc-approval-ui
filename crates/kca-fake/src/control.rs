//! The JSON control surface (`FakeHandle::control`). Everything is `POST` with a JSON body except the two counters.
//!
//! | endpoint | body | answers |
//! |---|---|---|
//! | `POST /control/add_user` | `{username?, password?, sub?}`: `sub` is the OIDC subject mapping to this user; without `username`, a `sub` user is named `oidc:<idp_url>:<sub>` | `{user_id, username}` |
//! | `POST /control/create_approval` | `{owner: username, tool, arguments?, arguments_raw?, ttl_secs, reasons?, source?, rewritten_by?, rationale?, announced?, turn_id?, channel_instance?, conversation_ref?, agent_run?, parked?}`; `agent_run` is `{id, profile, mode}` and, with `parked`, is served as `agent_run` and `parked` (left out when absent, like a turn's own call); `rationale` is a string or an explicit `null`, and is left out of every JSON when not given (an older core); `arguments_raw` is JSON text served verbatim as the `arguments` member of `GET /v1/approvals/:id`, its digest is that of its parsed value | `{id, arguments_sha256}` |
//! | `POST /control/set_announced` | `{id, announced}`: sets the `announced` member (every approval JSON has it, default false; `create_approval` also takes an optional `announced`); 404 unknown. Sends a reset event so clients re-list | `{}` |
//! | `POST /control/set_rationale` | `{id, rationale?}`: replaces a pending approval's rationale as `create_approval` takes it (a string, an explicit `null`, or absent to omit the member from every later JSON, like an older core); 404 unknown, 409 not pending. Events are not sent; follow with `emit_reset` to make clients re-list | `{}` |
//! | `POST /control/set_arguments` | `{id, arguments?, arguments_raw?}`: replaces a pending approval's arguments (as `create_approval` takes them) and recomputes its digest; 404 unknown, 409 not pending, 400 invalid | `{arguments_sha256}` |
//! | `POST /control/resolve` | `{id, state, resolution}`: state one of approved, denied, expired, cancelled; resolution one of channel, api, admin, timeout, turn_cancelled, record_failed, coordinator_restart (else 400) | `{}` (409 if not pending) |
//! | `POST /control/expire_token` | `{token}` | `{}` |
//! | `POST /control/set_token_ttl` | `{ttl_ms}` for tokens issued from now on (default 1 h) | `{}` |
//! | `POST /control/set_stream_cap` | `{cap}` per principal (default 4) | `{}` |
//! | `POST /control/set_decision_delay` | `{ms}`; above 0, decisions answer 202 and resolve after the delay | `{}` |
//! | `POST /control/set_keepalive` | `{ms}` for streams opened from now on (default 15000) | `{}` |
//! | `POST /control/set_stream_delay` | `{ms}`: event stream requests answer after this delay (default 0) | `{}` |
//! | `GET /control/stream_requests` | | `{count}` event stream requests received, answered or not |
//! | `POST /control/fail_next` | `{path, status, code?, message?, body?, retry_after?, bare?}`: queues one failure (FIFO per path) for the next request to that exact path. `status` is 400..=599. `bare` gives an empty body; `body` replaces the JSON body; else `{code (default injected_failure), message}`; `retry_after` (secs) sets `Retry-After` | `{}` |
//! | `GET /control/injected_count` | | `{count}` failures delivered from the `fail_next` queues |
//! | `POST /control/set_oidc_disabled` | `{disabled: bool}`: `type: oidc` then answers 501 `admin_oidc_disabled` | `{}` |
//! | `POST /control/set_login_throttle` | `{after_failures, retry_after_secs}`: after that many consecutive failed logins for a username, `/authenticate` answers 429 `login_throttled` + `Retry-After` until the window passes; a success clears the count; `after_failures: 0` turns it off | `{}` |
//! | `POST /control/emit_reset` | `{}`: every open stream sends `reset` and closes | `{}` |
//! | `GET /control/stream_count` | | `{count}` open streams |
//! | `GET /control/logout_count` | | `{count}` successful `/admin/logout` calls |
//! | `POST /control/idp` | `{next_error?: "authorize"\|"token"\|"", wrong_nonce?: bool, default_sub?, exp_in_secs?: i64}`; `next_error` and `wrong_nonce` are one-shot; `exp_in_secs` (default 300, may be negative) is sticky | `{}` |

use std::sync::Arc;
use std::time::Duration;

use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::state::{canonical_digest, Approval, Ev, Injected, Shared, User};

type S = State<Arc<Shared>>;

pub fn router(shared: Arc<Shared>) -> Router {
    Router::new()
        .route("/control/add_user", post(add_user))
        .route("/control/create_approval", post(create_approval))
        .route("/control/set_rationale", post(set_rationale))
        .route("/control/set_announced", post(set_announced))
        .route("/control/set_arguments", post(set_arguments))
        .route("/control/resolve", post(resolve))
        .route("/control/expire_token", post(expire_token))
        .route("/control/set_token_ttl", post(set_token_ttl))
        .route("/control/set_stream_cap", post(set_stream_cap))
        .route("/control/set_decision_delay", post(set_decision_delay))
        .route("/control/set_keepalive", post(set_keepalive))
        .route("/control/set_stream_delay", post(set_stream_delay))
        .route("/control/stream_requests", get(stream_requests))
        .route("/control/injected_count", get(injected_count))
        .route("/control/fail_next", post(fail_next))
        .route("/control/set_oidc_disabled", post(set_oidc_disabled))
        .route("/control/set_login_throttle", post(set_login_throttle))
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
    username: Option<String>,
    password: Option<String>,
    sub: Option<String>,
}

async fn add_user(State(s): S, Json(b): Json<AddUser>) -> Response {
    let username = match (b.username, &b.sub) {
        (Some(u), _) => u,
        (None, Some(sub)) => format!("oidc:{}:{sub}", s.idp_url),
        (None, None) => return fail(StatusCode::BAD_REQUEST, "username or sub is required"),
    };
    let mut g = s.lock();
    let id = Uuid::new_v4();
    g.users.retain(|u| u.username != username);
    g.users.push(User {
        id,
        username: username.clone(),
        password: b.password,
        sub: b.sub,
    });
    Json(json!({"user_id": id, "username": username})).into_response()
}

/// Tells an absent member (`None`) from an explicit `null` (`Some(None)`).
fn present<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Option<Option<String>>, D::Error> {
    Option::<String>::deserialize(d).map(Some)
}

#[derive(Deserialize)]
struct CreateApproval {
    owner: String,
    tool: String,
    #[serde(default)]
    arguments: Value,
    arguments_raw: Option<String>,
    ttl_secs: Option<u64>,
    reasons: Option<Value>,
    source: Option<Value>,
    rewritten_by: Option<String>,
    #[serde(default, deserialize_with = "present")]
    rationale: Option<Option<String>>,
    turn_id: Option<String>,
    channel_instance: Option<String>,
    conversation_ref: Option<String>,
    agent_run: Option<Value>,
    #[serde(default)]
    parked: bool,
    #[serde(default)]
    announced: bool,
}

async fn create_approval(State(s): S, Json(b): Json<CreateApproval>) -> Response {
    let (arguments, raw) = match parse_arguments(b.arguments, b.arguments_raw) {
        Ok(x) => x,
        Err(r) => return *r,
    };
    let mut g = s.lock();
    let Some(owner) = g.users.iter().find(|u| u.username == b.owner).map(|u| u.id) else {
        return fail(StatusCode::NOT_FOUND, "unknown owner");
    };
    let now = g.next_created_at();
    let ttl = chrono::Duration::seconds(b.ttl_secs.unwrap_or(120) as i64);
    let digest = canonical_digest(&arguments);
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
        rationale: b.rationale,
        arguments,
        arguments_raw: raw,
        digest: digest.clone(),
        turn_id: b.turn_id.unwrap_or_else(|| Uuid::new_v4().to_string()),
        channel_instance: b.channel_instance.unwrap_or_else(|| "web-1".into()),
        conversation_ref: b.conversation_ref.unwrap_or_else(|| "room-1".into()),
        created_at: now,
        expires_at: now + ttl,
        decided_at: None,
        deciding: false,
        agent_run: b.agent_run,
        parked: b.parked,
        announced: b.announced,
    };
    let (id, view) = (a.id, a.view(false));
    g.approvals.push(a);
    let _ = s.events.send(Ev::Created { owner, view });
    Json(json!({"id": id, "arguments_sha256": digest})).into_response()
}

/// The parsed arguments and the raw text to serve, from `arguments` / `arguments_raw`.
fn parse_arguments(
    args: Value,
    raw: Option<String>,
) -> Result<(Value, Option<String>), Box<Response>> {
    match raw {
        None => Ok((args, None)),
        Some(r) => match serde_json::from_str::<Value>(&r) {
            Ok(v) => Ok((v, Some(r))),
            Err(_) => Err(Box::new(fail(
                StatusCode::BAD_REQUEST,
                "arguments_raw is not JSON",
            ))),
        },
    }
}

#[derive(Deserialize)]
struct SetRationale {
    id: Uuid,
    #[serde(default, deserialize_with = "present")]
    rationale: Option<Option<String>>,
}

async fn set_rationale(State(s): S, Json(b): Json<SetRationale>) -> Response {
    let mut g = s.lock();
    let Some(a) = g.approvals.iter_mut().find(|a| a.id == b.id) else {
        return fail(StatusCode::NOT_FOUND, "unknown approval");
    };
    if a.state != "pending" {
        return fail(StatusCode::CONFLICT, "not pending");
    }
    a.rationale = b.rationale;
    ok()
}

#[derive(Deserialize)]
struct SetAnnounced {
    id: Uuid,
    announced: bool,
}

async fn set_announced(State(s): S, Json(b): Json<SetAnnounced>) -> Response {
    let mut g = s.lock();
    let Some(a) = g.approvals.iter_mut().find(|a| a.id == b.id) else {
        return fail(StatusCode::NOT_FOUND, "unknown approval");
    };
    a.announced = b.announced;
    drop(g);
    let _ = s.events.send(Ev::Reset);
    ok()
}

#[derive(Deserialize)]
struct SetArguments {
    id: Uuid,
    #[serde(default)]
    arguments: Value,
    arguments_raw: Option<String>,
}

async fn set_arguments(State(s): S, Json(b): Json<SetArguments>) -> Response {
    let (arguments, raw) = match parse_arguments(b.arguments, b.arguments_raw) {
        Ok(x) => x,
        Err(r) => return *r,
    };
    let mut g = s.lock();
    let Some(a) = g.approvals.iter_mut().find(|a| a.id == b.id) else {
        return fail(StatusCode::NOT_FOUND, "unknown approval");
    };
    if a.state != "pending" {
        return fail(StatusCode::CONFLICT, "not pending");
    }
    a.digest = canonical_digest(&arguments);
    a.arguments = arguments;
    a.arguments_raw = raw;
    Json(json!({"arguments_sha256": a.digest})).into_response()
}

#[derive(Deserialize)]
struct Resolve {
    id: Uuid,
    state: String,
    resolution: String,
}

async fn resolve(State(s): S, Json(b): Json<Resolve>) -> Response {
    const STATES: [&str; 4] = ["approved", "denied", "expired", "cancelled"];
    const RESOLUTIONS: [&str; 7] = [
        "channel",
        "api",
        "admin",
        "timeout",
        "turn_cancelled",
        "record_failed",
        "coordinator_restart",
    ];
    if !STATES.contains(&b.state.as_str()) || !RESOLUTIONS.contains(&b.resolution.as_str()) {
        return fail(StatusCode::BAD_REQUEST, "invalid state or resolution");
    }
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

async fn set_stream_delay(State(s): S, Json(b): Json<Ms>) -> Response {
    s.lock().stream_delay = Duration::from_millis(b.ms);
    ok()
}

async fn stream_requests(State(s): S) -> Response {
    Json(json!({"count": s.lock().stream_requests})).into_response()
}

async fn injected_count(State(s): S) -> Response {
    Json(json!({"count": s.lock().injected_count})).into_response()
}

async fn set_stream_cap(State(s): S, Json(b): Json<Cap>) -> Response {
    s.lock().stream_cap = b.cap;
    ok()
}

#[derive(Deserialize)]
struct FailNext {
    path: String,
    status: u16,
    code: Option<String>,
    message: Option<String>,
    body: Option<Value>,
    retry_after: Option<u64>,
    #[serde(default)]
    bare: bool,
}

async fn fail_next(State(s): S, Json(b): Json<FailNext>) -> Response {
    if !(400..=599).contains(&b.status) {
        return fail(StatusCode::BAD_REQUEST, "status must be 400..=599");
    }
    s.lock()
        .fail_next
        .entry(b.path)
        .or_default()
        .push(Injected {
            status: b.status,
            code: b.code.unwrap_or_else(|| "injected_failure".into()),
            message: b
                .message
                .unwrap_or_else(|| "failure injected by /control/fail_next".into()),
            body: b.body,
            retry_after: b.retry_after,
            bare: b.bare,
        });
    ok()
}

#[derive(Deserialize)]
struct OidcDisabled {
    disabled: bool,
}

async fn set_oidc_disabled(State(s): S, Json(b): Json<OidcDisabled>) -> Response {
    s.lock().oidc_disabled = b.disabled;
    ok()
}

#[derive(Deserialize)]
struct LoginThrottle {
    after_failures: u32,
    retry_after_secs: u64,
}

async fn set_login_throttle(State(s): S, Json(b): Json<LoginThrottle>) -> Response {
    let mut g = s.lock();
    g.login_throttle =
        (b.after_failures > 0).then(|| (b.after_failures, Duration::from_secs(b.retry_after_secs)));
    g.login_failures.clear();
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
    exp_in_secs: Option<i64>,
}

async fn idp(State(s): S, Json(b): Json<Idp>) -> Response {
    if b.next_error
        .as_deref()
        .is_some_and(|e| !matches!(e, "" | "authorize" | "token"))
    {
        return fail(
            StatusCode::BAD_REQUEST,
            "next_error must be authorize, token or empty",
        );
    }
    let mut g = s.lock();
    if b.next_error.is_some() {
        g.idp.next_error = b.next_error.filter(|e| !e.is_empty());
    }
    if let Some(e) = b.exp_in_secs {
        g.idp.exp_in_secs = e;
    }
    if let Some(w) = b.wrong_nonce {
        g.idp.wrong_nonce = w;
    }
    if let Some(d) = b.default_sub {
        g.idp.default_sub = d;
    }
    ok()
}

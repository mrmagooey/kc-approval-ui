//! The fake coordinator admin API. Statuses, codes and shapes follow kubeclaw-core's docs/ADMIN-API.md.

use std::convert::Infallible;
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Path, Query, Request, State};
use axum::http::{HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use jsonwebtoken::{Algorithm, DecodingKey, Validation};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::broadcast::error::RecvError;
use uuid::Uuid;

use crate::state::{Ev, Shared, TokenInfo, CLIENT_ID, IDP_SECRET};

type S = State<Arc<Shared>>;

/// An admin error body: `{code, message, state?, field?}`.
fn err(status: StatusCode, code: &str, message: &str, extra: Value) -> Response {
    let mut b = json!({"code": code, "message": message});
    if let (Some(o), Some(x)) = (b.as_object_mut(), extra.as_object()) {
        o.extend(x.clone());
    }
    (status, Json(b)).into_response()
}

fn unauthorized() -> Response {
    err(
        StatusCode::UNAUTHORIZED,
        "unauthorized",
        "missing, unknown, expired or revoked credentials",
        json!({}),
    )
}

fn not_found() -> Response {
    err(
        StatusCode::NOT_FOUND,
        "not_found",
        "no such approval",
        json!({}),
    )
}

fn bad(code: &str, message: &str, field: &str) -> Response {
    err(
        StatusCode::BAD_REQUEST,
        code,
        message,
        json!({"field": field}),
    )
}

fn bearer(headers: &HeaderMap) -> Option<String> {
    let v = headers.get("authorization")?.to_str().ok()?;
    let (scheme, tok) = v.split_once(' ')?;
    (scheme.eq_ignore_ascii_case("bearer") && !tok.trim().is_empty())
        .then(|| tok.trim().to_string())
}

pub fn router(shared: Arc<Shared>) -> Router {
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route("/authenticate", post(authenticate))
        .route("/admin/whoami", get(whoami))
        .route("/admin/logout", post(logout))
        .route("/v1/approvals", get(list))
        .route("/v1/approvals/events", get(events))
        .route("/v1/approvals/:id", get(get_one))
        .route("/v1/approvals/:id/decision", post(decide))
        .layer(middleware::from_fn_with_state(shared.clone(), fail_next))
        .with_state(shared)
}

/// `/control/fail_next`: the next request to that exact path answers the given status instead.
async fn fail_next(State(s): S, req: Request, next: Next) -> Response {
    let hit = {
        let mut g = s.lock();
        g.fail_next
            .get_mut(req.uri().path())
            .and_then(|q| (!q.is_empty()).then(|| q.remove(0)))
    };
    match hit {
        Some(code) => err(
            StatusCode::from_u16(code).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
            "injected_failure",
            "failure injected by /control/fail_next",
            json!({}),
        ),
        None => next.run(req).await,
    }
}

#[derive(Deserialize)]
struct AuthBody {
    #[serde(rename = "type")]
    kind: String,
    username: Option<String>,
    password: Option<String>,
    id_token: Option<String>,
}

fn verify_id_token(s: &Shared, token: &str) -> Option<String> {
    let mut v = Validation::new(Algorithm::HS256);
    v.set_audience(&[CLIENT_ID]);
    v.set_issuer(&[s.idp_url.as_str()]);
    v.leeway = 0;
    v.set_required_spec_claims(&["exp", "iss", "aud", "sub"]);
    let data =
        jsonwebtoken::decode::<Value>(token, &DecodingKey::from_secret(IDP_SECRET.as_bytes()), &v)
            .ok()?;
    data.claims.get("sub")?.as_str().map(str::to_string)
}

async fn authenticate(State(s): S, body: Bytes) -> Response {
    let Ok(b) = serde_json::from_slice::<AuthBody>(&body) else {
        return err(
            StatusCode::BAD_REQUEST,
            "invalid_body",
            "the request body is not valid",
            json!({}),
        );
    };
    let sub = if b.kind == "oidc" {
        b.id_token.as_deref().and_then(|t| verify_id_token(&s, t))
    } else {
        None
    };
    let mut g = s.lock();
    let user = match b.kind.as_str() {
        "local" => g.users.iter().find(|u| {
            Some(&u.username) == b.username.as_ref()
                && u.password.is_some()
                && u.password == b.password
        }),
        "oidc" => sub.and_then(|sub| {
            g.users
                .iter()
                .find(|u| u.sub.as_deref() == Some(sub.as_str()))
        }),
        _ => None,
    };
    let Some(user) = user else {
        return StatusCode::UNAUTHORIZED.into_response();
    };
    let user = user.id;
    let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let expires = std::time::Instant::now() + g.token_ttl;
    g.tokens.insert(token.clone(), TokenInfo { user, expires });
    Json(json!({"token": token})).into_response()
}

async fn whoami(State(s): S, headers: HeaderMap) -> Response {
    let g = s.lock();
    match bearer(&headers).and_then(|t| g.user_for_token(&t)) {
        Some(u) => Json(json!({"user_id": u.id, "username": u.username})).into_response(),
        None => unauthorized(),
    }
}

async fn logout(State(s): S, headers: HeaderMap) -> Response {
    let mut g = s.lock();
    let Some(tok) = bearer(&headers) else {
        return unauthorized();
    };
    if g.user_for_token(&tok).is_none() {
        return unauthorized();
    }
    g.tokens.remove(&tok);
    g.logout_count += 1;
    StatusCode::NO_CONTENT.into_response()
}

/// Authenticates for the approvals routes: the caller's user id.
#[allow(clippy::result_large_err)]
fn approver(g: &crate::state::Inner, headers: &HeaderMap) -> Result<Uuid, Response> {
    bearer(headers)
        .and_then(|t| g.user_for_token(&t))
        .map(|u| u.id)
        .ok_or_else(unauthorized)
}

#[derive(Deserialize)]
struct ListQuery {
    state: Option<String>,
    limit: Option<String>,
    cursor: Option<String>,
}

const STATES: [&str; 5] = ["pending", "approved", "denied", "expired", "cancelled"];

fn decode_cursor(c: &str) -> Option<(i64, Uuid)> {
    let bytes = URL_SAFE_NO_PAD.decode(c).ok()?;
    let parts: Vec<String> = serde_json::from_slice(&bytes).ok()?;
    let [ts, id] = <[String; 2]>::try_from(parts).ok()?;
    Some((ts.parse().ok()?, id.parse().ok()?))
}

async fn list(State(s): S, headers: HeaderMap, Query(q): Query<ListQuery>) -> Response {
    let g = s.lock();
    let me = match approver(&g, &headers) {
        Ok(me) => me,
        Err(r) => return r,
    };
    if let Some(st) = &q.state {
        if !STATES.contains(&st.as_str()) {
            return bad(
                "invalid_state",
                "state must be one of pending, approved, denied, expired, cancelled",
                "state",
            );
        }
    }
    let limit = match q.limit.as_deref().map(str::parse::<u32>) {
        None => 100,
        Some(Ok(n)) if (1..=500).contains(&n) => n as usize,
        Some(_) => return bad("invalid_limit", "limit must be between 1 and 500", "limit"),
    };
    let after = match q.cursor.as_deref().map(decode_cursor) {
        None => None,
        Some(Some(k)) => Some(k),
        Some(None) => return bad("invalid_cursor", "the cursor is not valid", "cursor"),
    };
    let mut rows: Vec<&crate::state::Approval> = g
        .approvals
        .iter()
        .filter(|a| a.owner == me && q.state.as_ref().is_none_or(|st| &a.state == st))
        .filter(|a| after.is_none_or(|k| a.key() < k))
        .collect();
    rows.sort_by_key(|a| std::cmp::Reverse(a.key()));
    let more = rows.len() > limit;
    rows.truncate(limit);
    let next = more.then(|| rows.last()).flatten().map(|a| {
        URL_SAFE_NO_PAD.encode(json!([a.key().0.to_string(), a.id.to_string()]).to_string())
    });
    let items: Vec<Value> = rows.iter().map(|a| a.view(false)).collect();
    Json(json!({"items": items, "next_cursor": next})).into_response()
}

async fn get_one(State(s): S, headers: HeaderMap, Path(id): Path<String>) -> Response {
    let g = s.lock();
    let me = match approver(&g, &headers) {
        Ok(me) => me,
        Err(r) => return r,
    };
    let found = id
        .parse::<Uuid>()
        .ok()
        .and_then(|id| g.approvals.iter().find(|a| a.id == id && a.owner == me));
    match found {
        Some(a) => Json(a.view(true)).into_response(),
        None => not_found(),
    }
}

#[derive(Deserialize)]
struct DecisionBody {
    decision: String,
    arguments_sha256: String,
}

async fn decide(State(s): S, headers: HeaderMap, Path(id): Path<String>, body: Bytes) -> Response {
    let mut g = s.lock();
    let me = match approver(&g, &headers) {
        Ok(me) => me,
        Err(r) => return r,
    };
    let Ok(id) = id.parse::<Uuid>() else {
        return not_found();
    };
    let Ok(b) = serde_json::from_slice::<DecisionBody>(&body) else {
        return err(
            StatusCode::BAD_REQUEST,
            "invalid_body",
            "the request body is not valid",
            json!({}),
        );
    };
    let state = match b.decision.as_str() {
        "approve" => "approved",
        "deny" => "denied",
        _ => {
            return bad(
                "invalid_decision",
                "decision must be \"approve\" or \"deny\"",
                "decision",
            )
        }
    };
    let delay = g.decision_delay;
    let Some(a) = g.approvals.iter_mut().find(|a| a.id == id && a.owner == me) else {
        return not_found();
    };
    if a.state != "pending" || a.deciding {
        return err(
            StatusCode::CONFLICT,
            "not_pending",
            "the approval is no longer pending",
            json!({"state": a.state}),
        );
    }
    if a.digest != b.arguments_sha256 {
        return err(
            StatusCode::CONFLICT,
            "arguments_mismatch",
            "arguments_sha256 does not match the approval's arguments",
            json!({"field": "arguments_sha256"}),
        );
    }
    if delay.is_zero() {
        let v = s
            .resolve_locked(&mut g, id, state, "api")
            .unwrap_or(Value::Null);
        return Json(v).into_response();
    }
    a.deciding = true;
    let view = a.view(false);
    let shared = s.clone();
    tokio::spawn(async move {
        tokio::time::sleep(delay).await;
        let mut g = shared.lock();
        shared.resolve_locked(&mut g, id, state, "api");
    });
    (StatusCode::ACCEPTED, Json(view)).into_response()
}

/// Frees a stream slot when the stream is dropped.
struct StreamPermit {
    shared: Arc<Shared>,
    user: Uuid,
}

impl Drop for StreamPermit {
    fn drop(&mut self) {
        let mut g = self.shared.lock();
        g.stream_total = g.stream_total.saturating_sub(1);
        if let Some(n) = g.streams_by_user.get_mut(&self.user) {
            *n -= 1;
            if *n == 0 {
                g.streams_by_user.remove(&self.user);
            }
        }
    }
}

fn sse(name: &str, data: &Value) -> Event {
    Event::default().event(name).data(data.to_string())
}

async fn events(State(s): S, headers: HeaderMap) -> Response {
    let (me, keepalive, mut rx, snapshot, permit) = {
        let mut g = s.lock();
        let me = match approver(&g, &headers) {
            Ok(me) => me,
            Err(r) => return r,
        };
        let mine = g.streams_by_user.get(&me).copied().unwrap_or(0);
        if mine >= g.stream_cap {
            return err(
                StatusCode::TOO_MANY_REQUESTS,
                "too_many_streams",
                "too many approval event streams are open",
                json!({}),
            );
        }
        g.streams_by_user.insert(me, mine + 1);
        g.stream_total += 1;
        // Subscribed under the lock that also reads the snapshot, so no event is missed or doubled.
        let snapshot: Vec<Value> = g
            .approvals
            .iter()
            .filter(|a| a.owner == me && a.state == "pending")
            .map(|a| a.view(false))
            .collect();
        (
            me,
            g.keepalive,
            s.events.subscribe(),
            snapshot,
            StreamPermit {
                shared: s.clone(),
                user: me,
            },
        )
    };
    let token = bearer(&headers).unwrap_or_default();
    let shared = s.clone();
    let stream = async_stream::stream! {
        let _permit = permit;
        yield Ok::<_, Infallible>(sse("snapshot", &json!({"items": snapshot})));
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + keepalive, keepalive);
        loop {
            tokio::select! {
                ev = rx.recv() => match ev {
                    Ok(Ev::Created { owner, view }) if owner == me => yield Ok(sse("approval.created", &view)),
                    Ok(Ev::Resolved { owner, view }) if owner == me => yield Ok(sse("approval.resolved", &view)),
                    Ok(Ev::Reset) | Err(RecvError::Lagged(_)) => {
                        yield Ok(sse("reset", &json!({})));
                        break;
                    }
                    Ok(_) => {}
                    Err(RecvError::Closed) => break,
                },
                _ = tick.tick() => {
                    // The credential is re-checked at every keepalive; the stream ends when it fails.
                    let ok = shared.lock().user_for_token(&token).is_some();
                    if !ok {
                        break;
                    }
                    yield Ok(Event::default().comment("keepalive"));
                }
            }
        }
    };
    Sse::new(stream).into_response()
}

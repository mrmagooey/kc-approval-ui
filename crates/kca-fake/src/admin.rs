use std::convert::Infallible;
use std::sync::Arc;
use std::time::Instant;

use axum::extract::{Path, RawQuery, Request, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::middleware::{self, Next};
use axum::response::sse::{Event, Sse};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::Utc;
use jsonwebtoken::{Algorithm, DecodingKey, Validation};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::sync::broadcast::error::RecvError;
use uuid::Uuid;

use crate::json::{bad, err, limit_param, param, strict_query, AdminJson};
use crate::state::{Ev, Shared, TokenInfo, CLIENT_ID, IDP_SECRET};

type S = State<Arc<Shared>>;

pub(crate) fn unauthorized() -> Response {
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

pub(crate) fn bearer(headers: &HeaderMap) -> Option<String> {
    let v = headers.get("authorization")?.to_str().ok()?;
    let (scheme, tok) = v.split_once(' ')?;
    (scheme.eq_ignore_ascii_case("bearer") && !tok.trim().is_empty())
        .then(|| tok.trim().to_string())
}

pub fn router(shared: Arc<Shared>) -> Router {
    Router::new()
        .route("/healthz", get(|| async { "ok" }))
        .route(
            "/v1/session",
            post(authenticate).get(describe).delete(logout),
        )
        .route("/v1/approvals", get(list))
        .route("/v1/approvals/events", get(events))
        .route("/v1/approvals/:id", get(get_one))
        .route("/v1/approvals/:id/decision", post(decide))
        .route("/v1/activity/turns", get(crate::activity::list))
        .route("/v1/activity/turns/:turn_id", get(crate::activity::get_one))
        .route("/v1/activity/events", get(crate::activity::events))
        .route("/admin/registry/tools", get(crate::tools::list))
        .route(
            "/admin/registry/tools/:name",
            get(crate::tools::get_one)
                .put(crate::tools::put)
                .delete(crate::tools::delete),
        )
        .route("/v1/delegated/users", get(crate::delegated::users))
        .route("/v1/delegated/approvals", get(crate::delegated::list))
        .route(
            "/v1/delegated/approvals/events",
            get(crate::delegated::events),
        )
        .route(
            "/v1/delegated/approvals/:id",
            get(crate::delegated::get_one),
        )
        .route(
            "/v1/delegated/approvals/:id/decision",
            post(crate::delegated::decide),
        )
        .route("/v1/access-grants", get(crate::delegated::grants))
        .fallback(crate::json::fallback)
        .layer(middleware::from_fn_with_state(shared.clone(), fail_next))
        .layer(middleware::from_fn(crate::json::seal_405))
        .with_state(shared)
}

/// `/control/fail_next`: the next request to that exact path (and method, when the entry names one) answers the queued
/// failure instead. Per path, the first entry whose method matches is the one considered; while its `skip` is above
/// zero a matching request passes through and the entry's `skip` drops by one.
async fn fail_next(State(s): S, req: Request, next: Next) -> Response {
    let hit = {
        let mut g = s.lock();
        let method = req.method().as_str().to_string();
        let taken = g.fail_next.get_mut(req.uri().path()).and_then(|q| {
            let i = q.iter().position(|f| {
                f.method
                    .as_deref()
                    .is_none_or(|m| m.eq_ignore_ascii_case(&method))
            })?;
            if q[i].skip > 0 {
                q[i].skip -= 1;
                return None;
            }
            Some(q.remove(i))
        });
        if taken.is_some() {
            g.injected_count += 1;
        }
        taken
    };
    let Some(f) = hit else {
        return next.run(req).await;
    };
    let status = StatusCode::from_u16(f.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    let mut resp = if f.bare {
        status.into_response()
    } else if let Some(body) = f.body {
        (status, Json(body)).into_response()
    } else {
        err(status, &f.code, &f.message, json!({}))
    };
    if let Some(v) = f
        .retry_after
        .and_then(|s| HeaderValue::from_str(&s.to_string()).ok())
    {
        resp.headers_mut().insert(header::RETRY_AFTER, v);
    }
    resp
}

/// The body of `POST /v1/session`, as upstream's `Credentials`.
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
enum Credentials {
    Local { username: String, password: String },
    Oidc { id_token: String },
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

async fn authenticate(
    State(s): S,
    RawQuery(raw): RawQuery,
    AdminJson(creds): AdminJson<Credentials>,
) -> Response {
    if let Err(r) = strict_query(raw.as_deref(), &[]) {
        return r;
    }
    let key = match &creds {
        Credentials::Local { username, .. } => username.clone(),
        Credentials::Oidc { .. } => String::new(),
    };
    let sub = match &creds {
        Credentials::Oidc { id_token } => verify_id_token(&s, id_token),
        Credentials::Local { .. } => None,
    };
    let mut g = s.lock();
    // Decided before the throttle, so a disabled feature is not counted as a failed login.
    if matches!(creds, Credentials::Oidc { .. }) && g.oidc_disabled {
        return err(
            StatusCode::NOT_IMPLEMENTED,
            "admin_oidc_disabled",
            "admin OIDC login is not enabled on this coordinator (KUBECLAW_ADMIN_OIDC_AUDIENCE is not set)",
            json!({}),
        );
    }
    if let (Some((after, retry)), Some((count, last))) =
        (g.login_throttle, g.login_failures.get(&key))
    {
        let elapsed = last.elapsed();
        if *count >= after && elapsed < retry {
            let secs = (retry - elapsed).as_millis().div_ceil(1000).max(1);
            let mut resp = err(
                StatusCode::TOO_MANY_REQUESTS,
                "login_throttled",
                "too many failed login attempts; retry later",
                json!({}),
            );
            if let Ok(v) = HeaderValue::from_str(&secs.to_string()) {
                resp.headers_mut().insert(header::RETRY_AFTER, v);
            }
            return resp;
        }
    }
    let user = match &creds {
        Credentials::Local { username, password } => g
            .users
            .iter()
            .find(|u| &u.username == username && u.password.as_ref() == Some(password)),
        Credentials::Oidc { .. } => sub.and_then(|sub| {
            g.users
                .iter()
                .find(|u| u.sub.as_deref() == Some(sub.as_str()))
        }),
    };
    let Some(user) = user.map(|u| u.id) else {
        let e = g.login_failures.entry(key).or_insert((0, Instant::now()));
        *e = (e.0 + 1, Instant::now());
        return StatusCode::UNAUTHORIZED.into_response();
    };
    g.login_failures.remove(&key);
    let token = format!("{}{}", Uuid::new_v4().simple(), Uuid::new_v4().simple());
    let expires = Instant::now() + g.token_ttl;
    let issued_at = Utc::now();
    let expires_at = issued_at + chrono::Duration::from_std(g.token_ttl).unwrap_or_default();
    g.tokens.insert(
        token.clone(),
        TokenInfo {
            user,
            expires,
            issued_at,
            expires_at,
        },
    );
    let body = if g.login_without_session {
        json!({"token": token})
    } else {
        json!({"token": token, "session": session_view(&g, &token)})
    };
    (StatusCode::CREATED, Json(body)).into_response()
}

fn rfc3339(t: chrono::DateTime<Utc>) -> String {
    t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)
}

/// The session object of `GET /v1/session` (and of the login response) for a live token: the user, the credential,
/// `expires_at`, the effective grants, `is_operator`, `features` and `version`. The members named by
/// `/control/session_shape` are left out.
fn session_view(g: &crate::state::Inner, token: &str) -> Value {
    let (Some(u), Some(t)) = (g.user_for_token(token), g.tokens.get(token)) else {
        return Value::Null;
    };
    let perms = u.permissions();
    let mut features = json!({
        "agent_run_api": false,
        "tool_call_api": true,
        "activity": g.activity.enabled,
        "delegated_access": !g.delegated.disabled,
        "local_login": true,
        "oidc_login": !g.oidc_disabled,
    });
    for (k, v) in &g.feature_overrides {
        features[k] = json!(v);
    }
    let mut v = json!({
        "user": {"id": u.id, "username": u.username, "integration": false},
        "credential": {"kind": "session", "created_at": rfc3339(t.issued_at)},
        "expires_at": rfc3339(t.expires_at),
        "permissions": perms.iter().map(|(r, v)| json!({"resource": r, "verb": v})).collect::<Vec<_>>(),
        "is_operator": perms.iter().any(|(r, _)| r.starts_with("admin:")),
        "features": features,
        "version": "0.1.0",
    });
    if let Some(m) = v.as_object_mut() {
        for k in &g.session_omit {
            m.remove(k);
        }
    }
    v
}

async fn describe(State(s): S, headers: HeaderMap, RawQuery(raw): RawQuery) -> Response {
    let g = s.lock();
    let Some(tok) = bearer(&headers).filter(|t| g.user_for_token(t).is_some()) else {
        return unauthorized();
    };
    if let Err(r) = strict_query(raw.as_deref(), &[]) {
        return r;
    }
    Json(session_view(&g, &tok)).into_response()
}

async fn logout(State(s): S, headers: HeaderMap, RawQuery(raw): RawQuery) -> Response {
    let mut g = s.lock();
    let Some(tok) = bearer(&headers) else {
        return unauthorized();
    };
    if g.user_for_token(&tok).is_none() {
        return unauthorized();
    }
    if let Err(r) = strict_query(raw.as_deref(), &[]) {
        return r;
    }
    g.tokens.remove(&tok);
    g.logout_count += 1;
    StatusCode::NO_CONTENT.into_response()
}

/// Authenticates for the approvals routes: the caller's user id.
#[allow(clippy::result_large_err)]
pub(crate) fn approver(g: &crate::state::Inner, headers: &HeaderMap) -> Result<Uuid, Response> {
    bearer(headers)
        .and_then(|t| g.user_for_token(&t))
        .map(|u| u.id)
        .ok_or_else(unauthorized)
}

pub(crate) const STATES: [&str; 5] = ["pending", "approved", "denied", "expired", "cancelled"];

pub(crate) fn decode_cursor(c: &str) -> Option<(i64, Uuid)> {
    let bytes = URL_SAFE_NO_PAD.decode(c).ok()?;
    let parts: Vec<String> = serde_json::from_slice(&bytes).ok()?;
    let [ts, id] = <[String; 2]>::try_from(parts).ok()?;
    Some((ts.parse().ok()?, id.parse().ok()?))
}

async fn list(State(s): S, headers: HeaderMap, RawQuery(raw): RawQuery) -> Response {
    let g = s.lock();
    let me = match approver(&g, &headers) {
        Ok(me) => me,
        Err(r) => return r,
    };
    let q = match strict_query(raw.as_deref(), &["status", "limit", "cursor"]) {
        Ok(q) => q,
        Err(r) => return r,
    };
    let limit = match limit_param(&q, 100, 500) {
        Ok(n) => n,
        Err(r) => return r,
    };
    let state_q = param(&q, "status").map(str::to_string);
    if let Some(st) = &state_q {
        if !STATES.contains(&st.as_str()) {
            return bad(
                "invalid_status",
                "status must be one of pending, approved, denied, expired, cancelled",
                "status",
            );
        }
    }
    let after = match param(&q, "cursor").map(decode_cursor) {
        None => None,
        Some(Some(k)) => Some(k),
        Some(None) => return bad("invalid_cursor", "the cursor is not valid", "cursor"),
    };
    let mut rows: Vec<&crate::state::Approval> = g
        .approvals
        .iter()
        .filter(|a| a.owner == me && state_q.as_ref().is_none_or(|st| &a.state == st))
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

async fn get_one(
    State(s): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
) -> Response {
    let g = s.lock();
    let me = match approver(&g, &headers) {
        Ok(me) => me,
        Err(r) => return r,
    };
    if let Err(r) = strict_query(raw.as_deref(), &[]) {
        return r;
    }
    let found = id
        .parse::<Uuid>()
        .ok()
        .and_then(|id| g.approvals.iter().find(|a| a.id == id && a.owner == me));
    match found {
        Some(a) => ([(header::CONTENT_TYPE, "application/json")], a.view_text()).into_response(),
        None => not_found(),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DecisionBody {
    decision: String,
    arguments_sha256: String,
}

async fn decide(
    State(s): S,
    headers: HeaderMap,
    Path(id): Path<String>,
    RawQuery(raw): RawQuery,
    AdminJson(b): AdminJson<DecisionBody>,
) -> Response {
    let mut g = s.lock();
    let me = match approver(&g, &headers) {
        Ok(me) => me,
        Err(r) => return r,
    };
    if let Err(r) = strict_query(raw.as_deref(), &[]) {
        return r;
    }
    let Ok(id) = id.parse::<Uuid>() else {
        return not_found();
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
            json!({"status": a.state}),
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
        tokio::select! {
            _ = shared.shutdown.cancelled() => {}
            _ = tokio::time::sleep(delay) => {
                let mut g = shared.lock();
                shared.resolve_locked(&mut g, id, state, "api");
            }
        }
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

async fn events(State(s): S, headers: HeaderMap, RawQuery(raw): RawQuery) -> Response {
    let delay = {
        let mut g = s.lock();
        g.stream_requests += 1;
        g.stream_delay
    };
    if !delay.is_zero() {
        tokio::time::sleep(delay).await;
    }
    let (me, keepalive, mut rx, snapshot, permit) = {
        let mut g = s.lock();
        let me = match approver(&g, &headers) {
            Ok(me) => me,
            Err(r) => return r,
        };
        if let Err(r) = strict_query(raw.as_deref(), &[]) {
            return r;
        }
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
    let shutdown = s.shutdown.clone();
    let stream = async_stream::stream! {
        let _permit = permit;
        yield Ok::<_, Infallible>(sse("snapshot", &json!({"items": snapshot})));
        let mut tick = tokio::time::interval_at(tokio::time::Instant::now() + keepalive, keepalive);
        loop {
            tokio::select! {
                _ = shutdown.cancelled() => break,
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

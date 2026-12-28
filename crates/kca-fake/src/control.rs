//! The JSON control surface (`FakeHandle::control`). Everything is `POST` with a JSON body except the two counters.
//!
//! | endpoint | body | answers |
//! |---|---|---|
//! | `POST /control/add_user` | `{username?, password?, sub?, tools_grant?, volumes_admin?, permissions?}`: `permissions` is a list of `{resource, verb}` (verb `invoke`, `read` or `admin`) besides what `tools_grant` and `volumes_admin` stand for, any resource (`admin:*` too); every grant counts for the `admin:tools` routes by core's rule (kind equal, name `*` or equal, `admin` implies `read`); `sub` is the OIDC subject mapping to this user; without `username`, a `sub` user is named `oidc:<idp_url>:<sub>`; `tools_grant` is the user's grant on `admin:tools`, `"none"` (default), `"read"` or `"admin"` (else 400); `volumes_admin` (default false) is whether the user holds `admin:volumes` | `{id, username}` |
//! | `POST /control/create_approval` | `{owner: username, tool, arguments?, arguments_raw?, ttl_secs, reasons?, source?, rewritten_by?, rationale?, announced?, turn_id?, channel_instance?, conversation_ref?, agent_run?, parked?, started_via?, parent_task?, omit_attribution?}`; `started_via` (`"capability:<name>"`) and `parent_task` (`{id, external_id}`) are served as given and as `null` by default; `omit_attribution: true` leaves both out of every JSON, like a core that predates them; `agent_run` is `{id, profile, mode}` and, with `parked`, is served as `agent_run` and `parked` (left out when absent, like a turn's own call); `rationale` is a string or an explicit `null`, and is left out of every JSON when not given (an older core); `arguments_raw` is JSON text served verbatim as the `arguments` member of `GET /v1/approvals/:id`, its digest is that of its parsed value | `{id, arguments_sha256}` |
//! | `POST /control/set_announced` | `{id, announced}`: sets the `announced` member (every approval JSON has it, default false; `create_approval` also takes an optional `announced`); 404 unknown. Sends `reset lagged` and a fresh snapshot to every open approvals stream, so clients re-list | `{}` |
//! | `POST /control/set_rationale` | `{id, rationale?}`: replaces a pending approval's rationale as `create_approval` takes it (a string, an explicit `null`, or absent to omit the member from every later JSON, like an older core); 404 unknown, 409 not pending. Events are not sent; follow with `emit_reset` to make streams send a fresh snapshot | `{}` |
//! | `POST /control/set_arguments` | `{id, arguments?, arguments_raw?}`: replaces a pending approval's arguments (as `create_approval` takes them) and recomputes its digest; 404 unknown, 409 not pending, 400 invalid | `{arguments_sha256}` |
//! | `POST /control/resolve` | `{id, state, resolution}`: state one of approved, denied, expired, cancelled; resolution one of channel, api, admin, timeout, turn_cancelled, record_failed, coordinator_restart (else 400) | `{}` (409 if not pending) |
//! | `POST /control/delegated_grant` | `{delegate: username, target: username, scopes: [..], reason?, expires_at?: RFC 3339, created_at?: RFC 3339, revoked?: bool, delegate_integration?: bool, target_integration?: bool}`: an access grant (scopes among approvals_read, approvals_decide, activity, runs_read, usage_read, audit_read, else 400; 404 unknown user; default reason "e2e"). It is active until revoked or expired (and never when `delegate_integration`) and serves `/v1/delegated/*` for the delegate and `/v1/access-grants` for the target | `{grant_id}` |
//! | `POST /control/delegated_revoke` | `{grant_id}`: revokes it now (404 unknown); a delegated stream stops delivering the target's approvals at once | `{}` |
//! | `POST /control/delegated_set_disabled` | `{disabled: bool}`: every `/v1/delegated/*` route and `/v1/access-grants` answers a bare 404, like a core without delegated access | `{}` |
//! | `POST /control/delegated_set_tool_grant` | `{delegate: username, tool, allowed: bool}`: whether the delegate's own grants cover `invoke` on every resource the call needs, modelled by the tool's name (default true for every tool); with false, `can_decide` is false for it and a decision is `403 tool_grant_required` | `{}` |
//! | `GET /control/delegated_decisions` | | `{items: [{approval_id, decision, arguments_sha256, delegate}]}` every decision the delegated decision route recorded, oldest first |
//! | `POST /control/resolve` with `resolution: "delegate"` and `decided_by: username` | | records the delegate's name on the approval (the owner's `decided_by`) |
//! | `POST /control/expire_token` | `{token}` | `{}` |
//! | `POST /control/expire_tokens` | `{username}`: expires every live token of that user (404 unknown user); open streams of those tokens send `session_expired {}` at their next keepalive and close | `{}` |
//! | `POST /control/set_token_ttl` | `{ttl_ms}` for tokens issued from now on (default 1 h) | `{}` |
//! | `POST /control/set_stream_cap` | `{cap}` per principal (default 4) | `{}` |
//! | `POST /control/set_decision_delay` | `{ms}`; above 0, decisions answer 202 and resolve after the delay | `{}` |
//! | `POST /control/set_keepalive` | `{ms}` for streams opened from now on (default 15000) | `{}` |
//! | `POST /control/set_stream_delay` | `{ms}`: event stream requests answer after this delay (default 0) | `{}` |
//! | `GET /control/stream_requests` | | `{count}` event stream requests received, answered or not |
//! | `POST /control/fail_next` | `{path, status, code?, message?, body?, retry_after?, bare?, method?, skip?}`: queues one failure (FIFO per path) for the next request to that exact path. `method` (exact HTTP method; absent = any) restricts the entry to that method: per path the first entry whose method matches is the one considered, other methods pass untouched. `skip` (default 0) is how many matching requests pass before the failure is delivered. `status` is 400..=599. `bare` gives an empty body; `body` replaces the JSON body; else `{code (default injected_failure), message}`; `retry_after` (secs) sets `Retry-After` | `{}` |
//! | `GET /control/injected_count` | | `{count}` failures delivered from the `fail_next` queues |
//! | `POST /control/set_permissions` | `{username, permissions: [{resource, verb}]}`: replaces the user's extra grants (see `add_user`), live; 404 unknown user, 400 bad entry | `{}` |
//! | `POST /control/set_features` | `{features: {name: bool or null}}`: forces members of the session object's `features` (`null` removes the override); without one, `activity` follows `activity_set_disabled`, `delegated_access` follows `delegated_set_disabled`, `oidc_login` follows `set_oidc_disabled`, `local_login`, `tool_call_api` are true and `agent_run_api` is false | `{}` |
//! | `POST /control/session_shape` | `{omit?: [member], login_without_session?: bool}`: the session object (login response and `GET /v1/session`) leaves out these top-level members (`permissions`, `is_operator`, `features`, `expires_at`, `version`, or `user`), to see how a client copes with a thinner one; `login_without_session` drops the `session` member of the login response; both default to off, so `{}` restores everything | `{}` |
//! | `POST /control/set_tools_grant` | `{username, grant: "none"\|"read"\|"admin"}`: the user's grant on `admin:tools`, live; 404 unknown user, 400 bad grant | `{}` |
//! | `POST /control/set_bare_403` | `{on: bool}`: every 403 of the tools and task routes (grant and volumes refusals) has an empty body | `{}` |
//! | `POST /control/tools_seed` | `{manifests: [..]}`: stores each manifest verbatim (no validation, so invalid images or long names can be seeded), upsert by its string `name`; 400 when one has none | `{}` |
//! | `GET /control/tools` | | `{tools: [..]}` the stored manifests as seeded or PUT (not normalised), sorted by name |
//! | `POST /control/tools_set_referenced` | `{name, referenced: bool}`: while referenced, `DELETE` of that tool answers 409 `conflict` (the name need not exist) | `{}` |
//! | `GET /control/tools_stats` | | `{gets, lists, puts, deletes}` requests that passed the grant check, per route kind (a 403 does not count; a PUT counts whether or not validation then fails) |
//! | `POST /control/tools_mutate` | `{name, patch}`: shallow merge of the patch members into the stored manifest, a `null` member removes it; 404 unknown | `{}` |
//! | `POST /control/tools_remove` | `{name}`: removes the stored tool; 404 unknown | `{}` |
//! | `POST /control/tools_set_get_delay` | `{ms}`: a tools list or detail `GET` sleeps this long after the grant check and the stats, before it reads the store (default 0) | `{}` |
//! | `POST /control/tools_set_put_delay` | `{ms}`: a tools `PUT` sleeps this long after the grant check and the stats, before it is processed (default 0) | `{}` |
//! | `POST /control/tools_set_warnings` | `{warnings?: [..]}`: every successful tools `PUT` answers exactly this `warnings` member (any JSON values, no clipping, so hostile or oversized text can be tested); absent or `null` restores the default | `{}` |
//! | `POST /control/set_oidc_disabled` | `{disabled: bool}`: `type: oidc` then answers 501 `admin_oidc_disabled` | `{}` |
//! | `POST /control/set_login_throttle` | `{after_failures, retry_after_secs}`: after that many consecutive failed logins for a username, `POST /v1/session` answers 429 `login_throttled` + `Retry-After` until the window passes; a success clears the count; `after_failures: 0` turns it off | `{}` |
//! | `POST /control/emit_reset` | `{reason?}` (`lagged` (default), `unknown_id`, `expired` or `restart`): every open approvals stream (owner and delegated) sends `reset {reason}` and a fresh `snapshot` and STAYS OPEN, as core does for a consumer that lagged. Nothing is journaled | `{}` |
//! | `POST /control/approvals_set_epoch` | `{}`: the approvals journal restarts (a new epoch, no held events) and every open approvals stream ends, as when the coordinator restarts; a reconnect with an old `Last-Event-ID` gets `reset restart` and a `snapshot` | `{}` |
//! | `POST /control/approvals_drop_streams` | `{}`: every open approvals stream ends at once (the connection drops) and the journal is untouched, so a reconnect with its last id resumes | `{}` |
//! | `POST /control/activity_drop_streams` | `{}`: like `approvals_drop_streams` for the activity streams | `{}` |
//! | `POST /control/approvals_set_buffer` | `{max}`: the approvals journal keeps only the newest `max` events (default 1024), so an older `Last-Event-ID` gets `reset expired` and a `snapshot` | `{}` |
//! | `POST /control/approvals_journal` | `{}`: `{epoch, seq, held}` of the approvals journal | `{epoch, seq, held}` |
//! | `POST /control/activity_emit_reset` | `{reason?}` as `emit_reset`: every open activity stream sends `reset {reason}` and a fresh `snapshot` and stays open | `{}` |
//! | `POST /control/expire_token` | see above: an open stream of that token sends `session_expired {}` at its next keepalive and closes (`set_keepalive` shortens it) | `{}` |
//! | `GET /control/stream_count` | | `{count}` open streams |
//! | `GET /control/logout_count` | | `{count}` successful `DELETE /v1/session` calls |
//! | `POST /control/idp` | `{next_error?: "authorize"\|"token"\|"", wrong_nonce?: bool, default_sub?, exp_in_secs?: i64}`; `next_error` and `wrong_nonce` are one-shot; `exp_in_secs` (default 300, may be negative) is sticky | `{}` |
//! | `POST /control/tasks_seed` | `{tasks: [..]}`: stores each task row, completed with the defaults of a running capability task (`source` `capability`, capability `demo`, `description` "a seeded task", `created_at` now and strictly increasing, `deadline_at` an hour later, `ended_at` set one minute after creation unless `running`). A row may set any member of core's task object (`id`, `user` (a username or a reference object), `conversation_ref`, `status`, `deadline_at`, `parent_task` (an id or `{id, external_id}`), `source`, `capability`, `progress`, `description`, `budget`, ...) and `result_content`; hostile strings are stored and served verbatim; an unknown member or a bad status or time is 400 and nothing is stored. A row with `source` `agent` and capability `kubeclaw-tool-call` is a direct tool call's | `{ids}` |
//! | `POST /control/tasks_update` | `{id, set}`: merges the members of `set` into the stored row (live changes of a status, a progress note, ...); 404 unknown id, 400 unknown member | `{}` |
//! | `POST /control/tasks_children` | `{id, children: [..]}`: replaces the children of a task (served by its tree, oldest first); a child may set `task_id`, `run_id`, `kind` (`agent_run` or `tool_call`, derived from `profile`; `tool_call` defaults the profile to `kubeclaw-tool-call`), `profile`, `status`, `run_status`, `cancel_reason`, `created_at`, `ended_at`, `progress`, `progress_at`; 404 unknown id | `{}` |
//! | `GET /control/tasks_stats` | | `{list, get, tree}`, each `{requests, last_query, last_query_pairs}`: requests that passed the grant checks (the tree: after the id parse and the second grant; counted whether or not the query then fails validation), the keys of the last query, and its `[key, value]` pairs |
//! | `POST /control/tasks_delay` | `{route: "list"\|"get"\|"tree"\|"all", ms, n?}`: the next `n` (default 1) requests to the route sleep `ms` after the grant checks | `{}` |
//! | `POST /control/tasks_fail` | `{route, n, status}`: the next `n` requests to the route answer `status` (400..=599, body `{code: "injected", message}`) after the grant checks; `n: 0` clears | `{}` |
//! | `POST /control/notice_grants_mint_key` | `{user, approvals}`: an API key (`kcak_` token) for that user, usable only on `/v1/notice-grants*`; without `approvals` those routes answer it `403 approvals_key_required`; 404 unknown user | `{token}` |
//! | `POST /control/notice_grants_seed` | `{user, grants: [{capability, channel_instance, conversation_ref, created_at?, expires_at}]}`: stores each grant for the user (replacing one of the same capability); `expires_at` may be in the past, strings are stored verbatim; a bad capability name (`all` too) or time is 400 and nothing is stored, 404 unknown user | `{}` |
//! | `GET /control/notice_grants_stats` | | `{list, delete_one, delete_all, last_deleted, last_query, last_body_len}`: requests that passed authentication, the last capability a single delete removed (lower-cased), and the raw query string and announced body length of the last such request |
//! | `POST /control/notice_grants_fail` | `{n, status, route?: "delete"\|"list"}`: the next `n` requests to the route (default `delete`: both deletes) answer `status` (400..=599, body `{code: "injected", message}`) after authentication; `n: 0` clears | `{}` |
//! | `POST /control/activity_create_turn` | `{owner: username\|null, kind?, conversation_kind?: "direct"\|"group"\|"unknown" (default unknown), channel_instance?, conversation_ref?, conversation_id?: uuid, parent_turn_id?, run?: {id, profile, mode}, level?: "status"\|"detail", window?, model?}`: opens an activity turn (running) and publishes `turn.started`, which carries the summary as it was at creation (the GET and snapshot summaries stay current); `owner: null` makes an unowned turn only a granted user (`activity_set_level`) can see; `level` is the owner's level (default detail), `window` is `context_window_tokens` (default 200000), `conversation_id` defaults to a fresh UUID | `{turn_id}` |
//! | `POST /control/activity_publish` | `{turn_id, event: {kind, run_id?, ...fields}, raw_data?}`: stores (a `run.started` is tagged with its own `run.id` as `run_id`, like core; give `run.ended` its run's id as `run_id`) and broadcasts an event; the fake adds `id` (`<epoch>-<seq>`), `turn_id`, `at` and updates the summary (`model.finished` adds `model_calls`/tokens/`last_input_tokens`, `tool.started`/`tool.finished` move `open_tools`, `approval.created`/`approval.resolved` move `pending_approvals`). On an ended turn only `task.settled`, `approval.resolved` and `tool.finished` for a still-open call are accepted (core erratum E8); every other kind is dropped with 409. `raw_data` (test-only) is sent as the SSE `data:` instead of the JSON, to exercise non-JSON relay; 404 unknown turn, 400 bad event | `{id}` |
//! | `POST /control/activity_end_turn` | `{turn_id, outcome}`: outcome one of completed, failed, refused, cancelled, timed_out; publishes `turn.ended`; 409 when already ended | `{}` |
//! | `POST /control/activity_evict` | `{turn_id}`: removes the turn and broadcasts `turn.evicted` (with the newest stored event's `id`) to everyone who could see it | `{}` |
//! | `POST /control/activity_drop` | `{turn_id}`: strips every stored detail field (events gain `detail_dropped`), counts one dropped and broadcasts `turn.dropped {turn_id, count}` (its `id` is the newest stored event's) | `{}` |
//! | `POST /control/activity_set_disabled` | `{disabled: bool}`: activity routes answer 404 `activity_disabled` before authentication | `{}` |
//! | `POST /control/activity_set_stream_cap` | `{cap}` activity streams per principal (default 4; the approvals cap is separate) | `{}` |
//! | `POST /control/activity_set_epoch` | `{}`: a new epoch; stored ids are rewritten to it (same seqs) and open activity streams close (a reconnect with an old id gets `reset restart`) | `{}` |
//! | `POST /control/activity_set_buffer` | `{max}`: only moves the replay floor so the newest `max` events stay replayable (older `Last-Event-ID` gets `reset expired` and a `snapshot`); GET turns stay complete | `{}` |
//! | `POST /control/activity_set_level` | `{turn_id, user: username, level: "status"\|"detail"}`: the user's level on the turn (the owner's too); a user with none cannot see the turn | `{}` |
//! | `GET /control/activity_stream_count` | | `{count}` open activity streams |
//! | `GET /control/activity_stream_requests` | | `{count}` activity stream requests received, answered or not |

use std::collections::BTreeMap;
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

use crate::activity::{publish_locked, viewers, DETAIL_FIELDS};
use crate::state::{
    canonical_digest, new_epoch, ActEv, ActTurn, Approval, ApprovalJournal, Ev, Injected, Shared,
    User,
};
use crate::tools::ToolsGrant;

type S = State<Arc<Shared>>;

pub fn router(shared: Arc<Shared>) -> Router {
    Router::new()
        .route("/control/add_user", post(add_user))
        .route("/control/create_approval", post(create_approval))
        .route("/control/set_rationale", post(set_rationale))
        .route("/control/set_announced", post(set_announced))
        .route("/control/set_arguments", post(set_arguments))
        .route("/control/resolve", post(resolve))
        .route("/control/delegated_grant", post(crate::delegated::grant))
        .route("/control/delegated_revoke", post(crate::delegated::revoke))
        .route(
            "/control/delegated_set_disabled",
            post(crate::delegated::set_disabled),
        )
        .route(
            "/control/delegated_set_tool_grant",
            post(crate::delegated::set_tool_grant),
        )
        .route(
            "/control/delegated_decisions",
            get(crate::delegated::decisions),
        )
        .route("/control/expire_token", post(expire_token))
        .route("/control/expire_tokens", post(expire_tokens))
        .route("/control/set_token_ttl", post(set_token_ttl))
        .route("/control/set_stream_cap", post(set_stream_cap))
        .route("/control/set_decision_delay", post(set_decision_delay))
        .route("/control/set_keepalive", post(set_keepalive))
        .route("/control/set_stream_delay", post(set_stream_delay))
        .route("/control/stream_requests", get(stream_requests))
        .route("/control/injected_count", get(injected_count))
        .route("/control/fail_next", post(fail_next))
        .route("/control/set_tools_grant", post(crate::tools::set_grant))
        .route("/control/set_permissions", post(set_permissions))
        .route("/control/set_features", post(set_features))
        .route("/control/session_shape", post(session_shape))
        .route("/control/set_bare_403", post(crate::tools::set_bare_403))
        .route("/control/tools_seed", post(crate::tools::seed))
        .route("/control/tools", get(crate::tools::stored))
        .route(
            "/control/tools_set_referenced",
            post(crate::tools::set_referenced),
        )
        .route("/control/tools_stats", get(crate::tools::stats))
        .route("/control/tools_mutate", post(crate::tools::mutate))
        .route("/control/tools_remove", post(crate::tools::remove))
        .route(
            "/control/tools_set_get_delay",
            post(crate::tools::set_get_delay),
        )
        .route(
            "/control/tools_set_put_delay",
            post(crate::tools::set_put_delay),
        )
        .route(
            "/control/tools_set_warnings",
            post(crate::tools::set_warnings),
        )
        .route("/control/tasks_seed", post(crate::tasks::seed))
        .route("/control/tasks_update", post(crate::tasks::update))
        .route("/control/tasks_children", post(crate::tasks::set_children))
        .route("/control/tasks_stats", get(crate::tasks::stats))
        .route("/control/tasks_delay", post(crate::tasks::set_delay))
        .route("/control/tasks_fail", post(crate::tasks::set_fail))
        .route(
            "/control/notice_grants_mint_key",
            post(crate::notice_grants::mint_key),
        )
        .route(
            "/control/notice_grants_seed",
            post(crate::notice_grants::seed),
        )
        .route(
            "/control/notice_grants_stats",
            get(crate::notice_grants::stats),
        )
        .route(
            "/control/notice_grants_fail",
            post(crate::notice_grants::set_fail),
        )
        .route("/control/set_oidc_disabled", post(set_oidc_disabled))
        .route("/control/set_login_throttle", post(set_login_throttle))
        .route("/control/emit_reset", post(emit_reset))
        .route("/control/approvals_set_epoch", post(approvals_set_epoch))
        .route(
            "/control/approvals_drop_streams",
            post(approvals_drop_streams),
        )
        .route("/control/activity_drop_streams", post(act_drop_streams))
        .route("/control/approvals_set_buffer", post(approvals_set_buffer))
        .route("/control/approvals_journal", post(approvals_journal))
        .route("/control/activity_emit_reset", post(act_emit_reset))
        .route("/control/stream_count", get(stream_count))
        .route("/control/logout_count", get(logout_count))
        .route("/control/idp", post(idp))
        .route("/control/activity_create_turn", post(act_create_turn))
        .route("/control/activity_publish", post(act_publish))
        .route("/control/activity_end_turn", post(act_end_turn))
        .route("/control/activity_evict", post(act_evict))
        .route("/control/activity_drop", post(act_drop))
        .route("/control/activity_set_disabled", post(act_set_disabled))
        .route("/control/activity_set_stream_cap", post(act_set_stream_cap))
        .route("/control/activity_set_epoch", post(act_set_epoch))
        .route("/control/activity_set_buffer", post(act_set_buffer))
        .route("/control/activity_set_level", post(act_set_level))
        .route("/control/activity_stream_count", get(act_stream_count))
        .route(
            "/control/activity_stream_requests",
            get(act_stream_requests),
        )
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
    tools_grant: Option<String>,
    #[serde(default)]
    volumes_admin: bool,
    #[serde(default)]
    permissions: Vec<PermissionBody>,
}

#[derive(Deserialize)]
struct PermissionBody {
    resource: String,
    verb: String,
}

#[allow(clippy::result_large_err)]
fn perms_of(p: Vec<PermissionBody>) -> Result<Vec<(String, String)>, Response> {
    p.into_iter()
        .map(|g| match g.verb.as_str() {
            "invoke" | "read" | "admin" if g.resource.contains(':') => Ok((g.resource, g.verb)),
            _ => Err(fail(
                StatusCode::BAD_REQUEST,
                "a permission is {resource: \"kind:name\", verb: invoke|read|admin}",
            )),
        })
        .collect()
}

#[derive(Deserialize)]
struct SetPermissions {
    username: String,
    permissions: Vec<PermissionBody>,
}

async fn set_permissions(State(s): S, Json(b): Json<SetPermissions>) -> Response {
    let perms = match perms_of(b.permissions) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let mut g = s.lock();
    let Some(u) = g.users.iter_mut().find(|u| u.username == b.username) else {
        return fail(StatusCode::NOT_FOUND, "no such user");
    };
    u.perms = perms;
    Json(json!({})).into_response()
}

#[derive(Deserialize)]
struct SetFeatures {
    /// Member name to forced value; `null` removes the override.
    features: BTreeMap<String, Option<bool>>,
}

async fn set_features(State(s): S, Json(b): Json<SetFeatures>) -> Response {
    let mut g = s.lock();
    for (k, v) in b.features {
        match v {
            Some(v) => g.feature_overrides.insert(k, v),
            None => g.feature_overrides.remove(&k),
        };
    }
    Json(json!({})).into_response()
}

#[derive(Deserialize)]
struct SessionShape {
    #[serde(default)]
    omit: Vec<String>,
    #[serde(default)]
    login_without_session: bool,
}

async fn session_shape(State(s): S, Json(b): Json<SessionShape>) -> Response {
    let mut g = s.lock();
    g.session_omit = b.omit;
    g.login_without_session = b.login_without_session;
    drop(g);
    Json(json!({})).into_response()
}

async fn add_user(State(s): S, Json(b): Json<AddUser>) -> Response {
    let username = match (b.username, &b.sub) {
        (Some(u), _) => u,
        (None, Some(sub)) => format!("oidc:{}:{sub}", s.idp_url),
        (None, None) => return fail(StatusCode::BAD_REQUEST, "username or sub is required"),
    };
    let Some(tools_grant) = b
        .tools_grant
        .as_deref()
        .map_or(Some(ToolsGrant::None), ToolsGrant::parse)
    else {
        return fail(
            StatusCode::BAD_REQUEST,
            "tools_grant must be none, read or admin",
        );
    };
    let perms = match perms_of(b.permissions) {
        Ok(p) => p,
        Err(r) => return r,
    };
    let mut g = s.lock();
    let id = Uuid::new_v4();
    g.users.retain(|u| u.username != username);
    g.users.push(User {
        id,
        username: username.clone(),
        password: b.password,
        sub: b.sub,
        tools_grant,
        volumes_admin: b.volumes_admin,
        perms,
    });
    Json(json!({"id": id, "username": username})).into_response()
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
    started_via: Option<String>,
    parent_task: Option<Value>,
    #[serde(default)]
    omit_attribution: bool,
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
        started_via: b.started_via,
        parent_task: b.parent_task,
        omit_attribution: b.omit_attribution,
        announced: b.announced,
        decided_by: None,
    };
    let (id, view) = (a.id, a.view(false));
    g.approvals.push(a);
    s.publish_approval(&mut g, owner, view, true);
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
    let _ = s.events.send(Ev::Reset("lagged"));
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
    /// With resolution `delegate`: the username of the delegate who decided (shown as `decided_by` to the owner).
    decided_by: Option<String>,
}

async fn resolve(State(s): S, Json(b): Json<Resolve>) -> Response {
    const STATES: [&str; 4] = ["approved", "denied", "expired", "cancelled"];
    const RESOLUTIONS: [&str; 8] = [
        "channel",
        "api",
        "admin",
        "timeout",
        "turn_cancelled",
        "record_failed",
        "coordinator_restart",
        "delegate",
    ];
    if !STATES.contains(&b.state.as_str()) || !RESOLUTIONS.contains(&b.resolution.as_str()) {
        return fail(StatusCode::BAD_REQUEST, "invalid state or resolution");
    }
    let mut g = s.lock();
    if !g.approvals.iter().any(|a| a.id == b.id) {
        return fail(StatusCode::NOT_FOUND, "unknown approval");
    }
    if let Some(name) = &b.decided_by {
        let Some(by) = g
            .users
            .iter()
            .find(|u| &u.username == name)
            .map(|u| json!({"id": u.id, "username": u.username, "integration": false}))
        else {
            return fail(StatusCode::NOT_FOUND, "unknown decided_by user");
        };
        if let Some(a) = g
            .approvals
            .iter_mut()
            .find(|a| a.id == b.id && a.state == "pending")
        {
            a.decided_by = Some(by);
        }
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

#[derive(Deserialize)]
struct Username {
    username: String,
}

async fn expire_tokens(State(s): S, Json(b): Json<Username>) -> Response {
    let mut g = s.lock();
    let Some(id) = g
        .users
        .iter()
        .find(|u| u.username == b.username)
        .map(|u| u.id)
    else {
        return fail(StatusCode::NOT_FOUND, "unknown user");
    };
    g.tokens.retain(|_, t| t.user != id);
    ok()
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
    method: Option<String>,
    #[serde(default)]
    skip: usize,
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
            method: b.method,
            skip: b.skip,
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

#[derive(Deserialize, Default)]
struct ResetBody {
    reason: Option<String>,
}

/// The reset reasons of the stream protocol.
fn reset_reason(b: Option<Json<ResetBody>>) -> Result<&'static str, Box<Response>> {
    let reason = b.and_then(|b| b.0.reason);
    match reason.as_deref() {
        None | Some("lagged") => Ok("lagged"),
        Some("unknown_id") => Ok("unknown_id"),
        Some("expired") => Ok("expired"),
        Some("restart") => Ok("restart"),
        Some(_) => Err(Box::new(fail(
            StatusCode::BAD_REQUEST,
            "reason must be lagged, unknown_id, expired or restart",
        ))),
    }
}

async fn emit_reset(State(s): S, b: Option<Json<ResetBody>>) -> Response {
    match reset_reason(b) {
        Ok(r) => {
            let _ = s.events.send(Ev::Reset(r));
            ok()
        }
        Err(r) => *r,
    }
}

async fn act_emit_reset(State(s): S, b: Option<Json<ResetBody>>) -> Response {
    match reset_reason(b) {
        Ok(r) => {
            let _ = s.activity_events.send(ActEv::Reset(r));
            ok()
        }
        Err(r) => *r,
    }
}

async fn approvals_set_epoch(State(s): S) -> Response {
    let mut g = s.lock();
    let cap = g.approvals_journal.cap;
    g.approvals_journal = ApprovalJournal::new();
    g.approvals_journal.cap = cap;
    let _ = s.events.send(Ev::Close);
    ok()
}

async fn approvals_drop_streams(State(s): S) -> Response {
    let _ = s.events.send(Ev::Close);
    ok()
}

async fn act_drop_streams(State(s): S) -> Response {
    let _ = s.activity_events.send(ActEv::Close);
    ok()
}

#[derive(Deserialize)]
struct ApprovalsBuffer {
    max: usize,
}

async fn approvals_set_buffer(State(s): S, Json(b): Json<ApprovalsBuffer>) -> Response {
    s.lock().approvals_journal.set_cap(b.max);
    ok()
}

async fn approvals_journal(State(s): S) -> Response {
    let g = s.lock();
    let j = &g.approvals_journal;
    Json(json!({"epoch": j.epoch, "seq": j.seq, "held": j.held.len()})).into_response()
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

// ---- activity ---------------------------------------------------------------------------------------------

fn level_ok(l: &str) -> bool {
    matches!(l, "status" | "detail")
}

#[derive(Deserialize)]
struct ActCreate {
    owner: Option<String>,
    kind: Option<String>,
    conversation_kind: Option<String>,
    channel_instance: Option<String>,
    conversation_ref: Option<String>,
    conversation_id: Option<String>,
    parent_turn_id: Option<String>,
    run: Option<Value>,
    level: Option<String>,
    window: Option<u64>,
    model: Option<String>,
}

async fn act_create_turn(State(s): S, Json(b): Json<ActCreate>) -> Response {
    if b.level.as_deref().is_some_and(|l| !level_ok(l)) {
        return fail(StatusCode::BAD_REQUEST, "level must be status or detail");
    }
    let conv = match b.conversation_id.as_deref().map(str::parse::<Uuid>) {
        None => Uuid::new_v4(),
        Some(Ok(u)) => u,
        Some(Err(_)) => return fail(StatusCode::BAD_REQUEST, "conversation_id is not a UUID"),
    };
    if b.parent_turn_id
        .as_deref()
        .is_some_and(|p| p.parse::<Uuid>().is_err())
    {
        return fail(StatusCode::BAD_REQUEST, "parent_turn_id is not a UUID");
    }
    let ckind = b.conversation_kind.unwrap_or_else(|| "unknown".into());
    if !matches!(ckind.as_str(), "direct" | "group" | "unknown") {
        return fail(
            StatusCode::BAD_REQUEST,
            "conversation_kind must be direct, group or unknown",
        );
    }
    let mut g = s.lock();
    // `owner: null` is a turn nobody owns (only users granted a level see it).
    let owner = match &b.owner {
        None => Uuid::nil(),
        Some(name) => match g.users.iter().find(|u| &u.username == name) {
            Some(u) => u.id,
            None => return fail(StatusCode::NOT_FOUND, "unknown owner"),
        },
    };
    let id = Uuid::new_v4();
    let level = b.level.unwrap_or_else(|| "detail".into());
    let summary = json!({
        "id": id, "kind": b.kind.unwrap_or_else(|| "inbound".into()),
        "parent_turn_id": b.parent_turn_id, "run": b.run,
        "channel_instance": b.channel_instance.unwrap_or_else(|| "web-1".into()),
        "conversation_id": conv, "conversation_ref": b.conversation_ref.unwrap_or_else(|| "room-1".into()),
        "conversation_kind": ckind,
        "user": b.owner.as_ref().map(|name| json!({"id": owner, "username": name, "integration": false})),
        "model": b.model.unwrap_or_else(|| "fake-model".into()),
        "status": "running", "outcome": null,
        "started_at": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        "ended_at": null, "model_calls": 0, "input_tokens": 0, "output_tokens": 0,
        "context_window_tokens": b.window.unwrap_or(200_000), "last_input_tokens": null,
        "open_tools": 0, "pending_approvals": 0, "dropped": 0, "level": level,
    });
    let b_levels = if b.owner.is_some() {
        [(owner, level)].into()
    } else {
        Default::default()
    };
    let ord = g.activity.next_ord;
    g.activity.next_ord += 1;
    g.activity.turns.push(ActTurn {
        id,
        ord,
        owner,
        summary: summary.clone(),
        opened: summary.clone(),
        events: vec![],
        dropped: 0,
        level_by_user: b_levels,
    });
    match publish_locked(
        &s,
        &mut g,
        id,
        json!({"kind": "turn.started", "turn": summary}),
        None,
    ) {
        Ok(_) => Json(json!({"turn_id": id})).into_response(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
struct ActPublish {
    turn_id: Uuid,
    event: Value,
    raw_data: Option<String>,
}

async fn act_publish(State(s): S, Json(b): Json<ActPublish>) -> Response {
    let mut g = s.lock();
    match publish_locked(&s, &mut g, b.turn_id, b.event, b.raw_data) {
        Ok(id) => Json(json!({"id": id})).into_response(),
        Err("unknown turn") => fail(StatusCode::NOT_FOUND, "unknown turn"),
        Err(e) if e.starts_with("turn ended") => fail(StatusCode::CONFLICT, e),
        Err(e) => fail(StatusCode::BAD_REQUEST, e),
    }
}

#[derive(Deserialize)]
struct ActEnd {
    turn_id: Uuid,
    outcome: String,
}

async fn act_end_turn(State(s): S, Json(b): Json<ActEnd>) -> Response {
    const OUTCOMES: [&str; 5] = ["completed", "failed", "refused", "cancelled", "timed_out"];
    if !OUTCOMES.contains(&b.outcome.as_str()) {
        return fail(StatusCode::BAD_REQUEST, "invalid outcome");
    }
    let mut g = s.lock();
    let Some(t) = g.activity.turns.iter_mut().find(|t| t.id == b.turn_id) else {
        return fail(StatusCode::NOT_FOUND, "unknown turn");
    };
    if t.summary["status"] != "running" {
        return fail(StatusCode::CONFLICT, "already ended");
    }
    let ended_at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    t.summary["status"] = json!("ended");
    t.summary["outcome"] = json!(b.outcome);
    t.summary["ended_at"] = json!(ended_at);
    let ev = json!({
        "kind": "turn.ended", "outcome": b.outcome, "ended_at": ended_at,
        "model_calls": t.summary["model_calls"], "input_tokens": t.summary["input_tokens"],
        "output_tokens": t.summary["output_tokens"],
    });
    match publish_locked(&s, &mut g, b.turn_id, ev, None) {
        Ok(_) => ok(),
        Err(e) => fail(StatusCode::INTERNAL_SERVER_ERROR, e),
    }
}

#[derive(Deserialize)]
struct ActTurnId {
    turn_id: Uuid,
}

async fn act_evict(State(s): S, Json(b): Json<ActTurnId>) -> Response {
    let mut g = s.lock();
    let Some(i) = g.activity.turns.iter().position(|t| t.id == b.turn_id) else {
        return fail(StatusCode::NOT_FOUND, "unknown turn");
    };
    let t = g.activity.turns.remove(i);
    let id = format!("{}-{}", g.activity.epoch, g.activity.next_seq - 1);
    let _ = s.activity_events.send(ActEv::Control {
        turn_id: t.id,
        name: "turn.evicted",
        id,
        data: json!({"turn_id": t.id}),
        viewers: viewers(&t),
    });
    ok()
}

async fn act_drop(State(s): S, Json(b): Json<ActTurnId>) -> Response {
    let mut g = s.lock();
    let id = format!("{}-{}", g.activity.epoch, g.activity.next_seq - 1);
    let Some(t) = g.activity.turns.iter_mut().find(|t| t.id == b.turn_id) else {
        return fail(StatusCode::NOT_FOUND, "unknown turn");
    };
    for e in t.events.iter_mut() {
        if let Some(o) = e.value.as_object_mut() {
            let mut had = false;
            for f in DETAIL_FIELDS {
                had |= o.remove(f).is_some();
            }
            if had {
                o.insert("detail_dropped".into(), json!(true));
            }
        }
    }
    t.dropped += 1;
    let _ = s.activity_events.send(ActEv::Control {
        turn_id: t.id,
        name: "turn.dropped",
        id,
        data: json!({"turn_id": t.id, "count": t.dropped}),
        viewers: viewers(t),
    });
    ok()
}

async fn act_set_disabled(State(s): S, Json(b): Json<OidcDisabled>) -> Response {
    s.lock().activity.enabled = !b.disabled;
    ok()
}

async fn act_set_stream_cap(State(s): S, Json(b): Json<Cap>) -> Response {
    s.lock().activity.stream_cap = b.cap;
    ok()
}

async fn act_set_epoch(State(s): S) -> Response {
    let mut g = s.lock();
    let mut epoch = new_epoch();
    while epoch == g.activity.epoch {
        epoch = new_epoch();
    }
    for t in g.activity.turns.iter_mut() {
        for e in t.events.iter_mut() {
            e.value["id"] = json!(format!("{epoch}-{}", e.seq));
        }
    }
    g.activity.epoch = epoch;
    let _ = s.activity_events.send(ActEv::Close);
    ok()
}

#[derive(Deserialize)]
struct ActBuffer {
    max: u64,
}

async fn act_set_buffer(State(s): S, Json(b): Json<ActBuffer>) -> Response {
    let mut g = s.lock();
    let newest = g.activity.next_seq - 1;
    let floor = newest.saturating_sub(b.max) + 1;
    g.activity.replay_floor = g.activity.replay_floor.max(floor);
    ok()
}

#[derive(Deserialize)]
struct ActLevel {
    turn_id: Uuid,
    user: String,
    level: String,
}

async fn act_set_level(State(s): S, Json(b): Json<ActLevel>) -> Response {
    if !level_ok(&b.level) {
        return fail(StatusCode::BAD_REQUEST, "level must be status or detail");
    }
    let mut g = s.lock();
    let Some(user) = g.users.iter().find(|u| u.username == b.user).map(|u| u.id) else {
        return fail(StatusCode::NOT_FOUND, "unknown user");
    };
    let Some(t) = g.activity.turns.iter_mut().find(|t| t.id == b.turn_id) else {
        return fail(StatusCode::NOT_FOUND, "unknown turn");
    };
    t.level_by_user.insert(user, b.level);
    ok()
}

async fn act_stream_count(State(s): S) -> Response {
    Json(json!({"count": s.lock().activity.stream_total})).into_response()
}

async fn act_stream_requests(State(s): S) -> Response {
    Json(json!({"count": s.lock().activity.stream_requests})).into_response()
}

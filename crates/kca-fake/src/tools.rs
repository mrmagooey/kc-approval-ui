//! The registry tools API: `GET /admin/registry/tools`, `GET|PUT|DELETE /admin/registry/tools/:name`, and the control
//! handlers that seed and inspect it.
//!
//! # Contract notes
//!
//! Every shape below is copied from kubeclaw-core (`crates/coordinator/src/admin/registry_routes.rs` unless a file is
//! named) and docs/ADMIN-API.md "Registry". Where a test of this crate pins something core does not do, it is called out.
//!
//! - **Grants.** Every route needs a live bearer token (else 401 `unauthorized`, like the other routes), then a grant on
//!   `admin:tools`: the verb `read` for the two GETs, `admin` for PUT and DELETE (`require_admin_grant`). The query is
//!   checked after the grant (`StrictQuery`): on every route an unknown key is 400 `unknown_parameter`, a repeated one
//!   `duplicate_parameter` (both with `field`). A refusal is
//!   `403 {code: "forbidden", message, required_permission: "admin:tools", required_verb}` (`AdminError::forbidden`
//!   in `error.rs`). `bare_403` turns every 403 into an empty body, the shape of a proxy or an older core.
//! - **List.** `{items, next_cursor}` sorted by name (`Page::from_all`, `pagination.rs`); `limit` 1..=500, default 100,
//!   else 400 `invalid_limit` with `field: "limit"` (also for a non-numeric one, core parses it as `u32`); the cursor is the base64url (no padding) of the JSON array holding
//!   the last name of the page (`encode_cursor`), a malformed one is 400 `invalid_cursor` with `field: "cursor"`.
//! - **GET one.** The manifest, with `requires_approval` and `parallel_safe` always present (core serialises its
//!   `ToolManifest` with both booleans defaulted to `false`); object members sorted at every level (`serde_json`
//!   without `preserve_order`), so two GETs are byte-identical. A missing tool is 404 `not_found`
//!   "no tool named `<name>`".
//! - **PUT.** Upsert: 201 when created, 200 when updated; the body is what a GET would return, plus `warnings` only when
//!   there are any (`put_response`). The only warning simulated is `parallel_safe` with `requires_approval`, with core's
//!   exact text (`validation::parallel_safe_warnings`). Validation failures are `400 invalid_manifest` with
//!   `field` naming the member (core: the dotted path of the schema error, none for a failure at the root; the fake adds it
//!   for the reserved-name rule too), except an unknown member, which is `400 unknown_field` with `field` = the member
//!   (`manifest_error.rs`; the fake only knows top-level members), and a URL name that differs from the manifest's,
//!   `400 name_mismatch` with `field: "name"`, checked last as core does. Checks, in order: the body is a JSON object; the
//!   required members (`name image description args_json_schema credentials timeout_seconds needs_workspace`) and the
//!   allowed members (`crates/proto/schemas/manifest-tool.schema.json` `properties`, `additionalProperties: false`) and
//!   each member's type and range; `name` is not reserved (`kubeclaw`, `kubeclaw_*`, `kubeclaw-*`; `validation::is_reserved_name`; the fake checks
//!   it before the name pattern so `kubeclaw-x` gets the reserved message, where core's schema would answer first);
//!   `name` matches `^[a-z0-9_]+$`; `image` matches `^[^\s]+@sha256:[a-f0-9]{64}$`; the volumes rule below; the URL name.
//!   A body that is not JSON is `400 invalid_json`, one without a JSON content type `400 invalid_content_type` (core's
//!   `StrictJson`), both after the grant and the query check.
//! - **Volumes (`admin:volumes`).** A manifest naming a volume class the stored manifest did not name (any class, for a
//!   new tool) needs `admin` on `admin:volumes`, else 403 `forbidden` with core's text "this operation requires the
//!   `admin admin:volumes` permission" and the two `required_*` members (core: `PutToolError::NeedsVolumesAdmin`).
//! - **DELETE.** 204 with no body, or 404 `not_found` "no tool named `<name>`". **409 `conflict` while referenced is
//!   documented, unverified: core's handler has no such path** (docs/ADMIN-API.md says "`DELETE` is `204`, or `409`
//!   while something still references the resource", `delete_tool_route` only knows 204 and 404). The fake offers it
//!   through `tools_set_referenced` so the UI's reading of a 409 can be tested.
//! - **Stats** count requests after the grant check, per kind: list, get, put (whether or not validation then fails),
//!   delete.
//!
//! - **Validation fidelity warning (downstream tests).** Core's reserved-name `invalid_manifest` carries NO `field` member
//!   (a schema failure carries the dotted path); this fake adds `field` and a message naming the member for convenience. Tests of other components
//!   must not rely on `field`, and must not assert that a message contains the member name or any validation message text
//!   (reserved, name mismatch, pattern, type): the check order here also differs from core's (see the PUT paragraph), so
//!   only the status and `code` are contract. A test that wants core's exact shape can use `fail_next {path, method:
//!   "PUT", status: 400, body: {code: "invalid_manifest", message}}`.
//! - **Serving.** Every served manifest (GET one, list items, PUT response) is normalised as core re-serialises it (see
//!   `view`): `credentials`, `resources`, `uses` (`llm` and `capabilities` always; `embeddings`/`chat`/`attachments` only
//!   when true), the two booleans always; `user_services` false and empty `volumes` omitted. `/control/tools` and the
//!   seeded or PUT bytes stay verbatim. `args_json_schema` needs a top-level `"type": "object"` and `run_as` needs integer
//!   `uid` and `gid` in 1..=2147483647 and nothing else (core's `validate_args_json_schema` and `RunAs`).
//!
//! # Not simulated
//!
//! Rules core's `validate_tool_manifest` and the PUT route enforce that the fake accepts silently: `args_json_schema` being
//! a compilable JSON Schema; `background` needing `deadline_seconds` (and a background tool not mounting volumes); `uses`
//! allowing known members only, with the right member types, and `uses.capabilities` matching `^[a-z0-9_]+$`, being unique
//! and naming registered capabilities (`uses_name_errors`); the `identity_claims` shape; `user_services: true` needing
//! `args_json_schema.properties.service.type == "string"`; the exec template validator (`exec_template::validate`; `exec`
//! is accepted as any object); volume class and path distinctness, path normalisation and the reserved mount paths
//! (`volume_routes::check_decls`; paths are only checked as strings); an unknown volume class (400 `invalid_volume`); the
//! resolution of a deployment-class volume to `read_only: true`, which core stores and serves (the fake serves what was
//! sent); the broker-catalog credential checks (unknown ids, tunnel or verify-only entries, base-url env collisions);
//! and the other advisory warnings (background, scratch, shm, egress profile, identity claims).
//!
//! Key order: the fake serves object members sorted by key at every level; core serialises its struct order. Consumers
//! must not compare bytes across the fake and a real core (an etag over fake bytes is only stable against the fake).

use std::sync::Arc;
use std::time::Duration;

use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::Deserialize;
use serde_json::{json, Map, Value};

use crate::admin::{bearer, unauthorized};
use crate::json::{bad, err, limit_param, param, parse_json, strict_query};
use crate::state::{Inner, Shared};

type S = State<Arc<Shared>>;

/// A user's grant on `admin:tools`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ToolsGrant {
    #[default]
    None,
    Read,
    Admin,
}

/// The verb a route needs.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Verb {
    Read,
    Admin,
}

impl Verb {
    fn word(self) -> &'static str {
        match self {
            Verb::Read => "read",
            Verb::Admin => "admin",
        }
    }
}

impl ToolsGrant {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "none" => Some(Self::None),
            "read" => Some(Self::Read),
            "admin" => Some(Self::Admin),
            _ => None,
        }
    }

    pub fn allows(self, verb: Verb) -> bool {
        match verb {
            Verb::Read => matches!(self, Self::Read | Self::Admin),
            Verb::Admin => self == Self::Admin,
        }
    }
}

const REQUIRED: [&str; 7] = [
    "name",
    "image",
    "description",
    "args_json_schema",
    "credentials",
    "timeout_seconds",
    "needs_workspace",
];

const ALLOWED: [&str; 19] = [
    "name",
    "image",
    "description",
    "args_json_schema",
    "credentials",
    "resources",
    "timeout_seconds",
    "needs_workspace",
    "scratch_mib",
    "run_as",
    "shm_mib",
    "volumes",
    "exec",
    "user_services",
    "requires_approval",
    "parallel_safe",
    "background",
    "identity_claims",
    "uses",
];

const WARN_PARALLEL_APPROVAL: &str =
    "parallel_safe has no effect while requires_approval is true (approval-gated calls run alone)";

fn forbidden(s: &Inner, permission: &str, verb: Verb, message: Option<&str>) -> Response {
    if s.bare_403 {
        return StatusCode::FORBIDDEN.into_response();
    }
    let default = format!(
        "this operation requires the `{} {permission}` permission",
        verb.word()
    );
    err(
        StatusCode::FORBIDDEN,
        "forbidden",
        message.unwrap_or(&default),
        json!({"required_permission": permission, "required_verb": verb.word()}),
    )
}

fn tool_not_found(name: &str) -> Response {
    err(
        StatusCode::NOT_FOUND,
        "not_found",
        &format!("no tool named `{name}`"),
        json!({}),
    )
}

/// Authenticates the caller and checks the `admin:tools` grant; the rejection is the response to send.
#[allow(clippy::result_large_err)]
fn gate(g: &Inner, headers: &HeaderMap, verb: Verb) -> Result<(), Response> {
    let user = bearer(headers)
        .and_then(|t| g.user_for_token(&t))
        .ok_or_else(unauthorized)?;
    if user.tools_grant.allows(verb) {
        Ok(())
    } else {
        Err(forbidden(g, "admin:tools", verb, None))
    }
}

/// What the routes serve: the stored manifest as core re-serialises its `ToolManifest` after a re-read. `requires_approval`,
/// `parallel_safe`, `credentials` (`[]`) and `resources` (`{}`) are always present; `uses` always has `llm` and `capabilities`
/// and the flags `embeddings`, `chat`, `attachments` only when true (`Uses` serde attributes in `store/registry.rs`);
/// `user_services` is dropped when false and `volumes` when empty. Nested: `identity_claims` always has `username` and
/// `email` and drops `conversation_kind` when false and `groups` when null; `background` drops `reporting` when false; a
/// volume drops a null `read_only`.
fn view(stored: &Value) -> Value {
    let mut v = stored.clone();
    if let Some(o) = v.as_object_mut() {
        for k in ["requires_approval", "parallel_safe"] {
            o.entry(k).or_insert(Value::Bool(false));
        }
        o.entry("credentials").or_insert_with(|| json!([]));
        o.entry("resources").or_insert_with(|| json!({}));
        if o.get("user_services") == Some(&Value::Bool(false)) {
            o.remove("user_services");
        }
        if o.get("volumes")
            .and_then(Value::as_array)
            .is_some_and(Vec::is_empty)
        {
            o.remove("volumes");
        }
        if let Some(ic) = o.get_mut("identity_claims").and_then(Value::as_object_mut) {
            ic.entry("username").or_insert(Value::Bool(false));
            ic.entry("email").or_insert(Value::Bool(false));
            if ic.get("conversation_kind") == Some(&Value::Bool(false)) {
                ic.remove("conversation_kind");
            }
            if ic.get("groups") == Some(&Value::Null) {
                ic.remove("groups");
            }
        }
        if let Some(bg) = o.get_mut("background").and_then(Value::as_object_mut) {
            if bg.get("reporting") == Some(&Value::Bool(false)) {
                bg.remove("reporting");
            }
        }
        for vol in o
            .get_mut("volumes")
            .and_then(Value::as_array_mut)
            .into_iter()
            .flatten()
            .filter_map(Value::as_object_mut)
        {
            if vol.get("read_only") == Some(&Value::Null) {
                vol.remove("read_only");
            }
        }
        let uses = o.entry("uses").or_insert_with(|| json!({}));
        if let Some(u) = uses.as_object_mut() {
            u.entry("llm").or_insert(Value::Bool(false));
            u.entry("capabilities").or_insert_with(|| json!([]));
            for k in ["embeddings", "chat", "attachments"] {
                if u.get(k) == Some(&Value::Bool(false)) {
                    u.remove(k);
                }
            }
        }
    }
    v
}

fn decode_cursor(c: &str) -> Option<String> {
    let bytes = URL_SAFE_NO_PAD.decode(c).ok()?;
    let parts: Vec<String> = serde_json::from_slice(&bytes).ok()?;
    let [name] = <[String; 1]>::try_from(parts).ok()?;
    Some(name)
}

pub async fn list(State(s): S, headers: HeaderMap, uri: Uri) -> Response {
    let delay = {
        let mut g = s.lock();
        if let Err(r) = gate(&g, &headers, Verb::Read) {
            return r;
        }
        g.tools_stats.lists += 1;
        g.tools_get_delay
    };
    if !delay.is_zero() {
        tokio::time::sleep(delay).await;
    }
    let g = s.lock();
    let q = match strict_query(uri.query(), &["limit", "cursor"]) {
        Ok(q) => q,
        Err(r) => return r,
    };
    let limit = match limit_param(&q, 100, 500) {
        Ok(n) => n,
        Err(r) => return r,
    };
    let after = match param(&q, "cursor").map(decode_cursor) {
        None => None,
        Some(Some(n)) => Some(n),
        Some(None) => return bad("invalid_cursor", "the cursor is not valid", "cursor"),
    };
    let mut rows: Vec<(&String, &Value)> = g
        .tools
        .iter()
        .filter(|(n, _)| after.as_ref().is_none_or(|a| *n > a))
        .take(limit + 1)
        .collect();
    let more = rows.len() > limit;
    rows.truncate(limit);
    let next = more
        .then(|| rows.last())
        .flatten()
        .map(|(n, _)| URL_SAFE_NO_PAD.encode(json!([n]).to_string()));
    let items: Vec<Value> = rows.iter().map(|(_, v)| view(v)).collect();
    Json(json!({"items": items, "next_cursor": next})).into_response()
}

pub async fn get_one(
    State(s): S,
    headers: HeaderMap,
    Path(name): Path<String>,
    uri: Uri,
) -> Response {
    let delay = {
        let mut g = s.lock();
        if let Err(r) = gate(&g, &headers, Verb::Read) {
            return r;
        }
        if let Err(r) = strict_query(uri.query(), &[]) {
            return r;
        }
        g.tools_stats.gets += 1;
        g.tools_get_delay
    };
    if !delay.is_zero() {
        tokio::time::sleep(delay).await;
    }
    let g = s.lock();
    match g.tools.get(&name) {
        Some(v) => Json(view(v)).into_response(),
        None => tool_not_found(&name),
    }
}

pub async fn delete(
    State(s): S,
    headers: HeaderMap,
    Path(name): Path<String>,
    uri: Uri,
) -> Response {
    let mut g = s.lock();
    if let Err(r) = gate(&g, &headers, Verb::Admin) {
        return r;
    }
    if let Err(r) = strict_query(uri.query(), &[]) {
        return r;
    }
    g.tools_stats.deletes += 1;
    if !g.tools.contains_key(&name) {
        return tool_not_found(&name);
    }
    if g.tools_referenced.contains(&name) {
        return err(
            StatusCode::CONFLICT,
            "conflict",
            "the tool is still referenced and cannot be deleted",
            json!({}),
        );
    }
    g.tools.remove(&name);
    StatusCode::NO_CONTENT.into_response()
}

pub async fn put(
    State(s): S,
    headers: HeaderMap,
    Path(name): Path<String>,
    uri: Uri,
    raw: axum::body::Bytes,
) -> Response {
    let delay = {
        let mut g = s.lock();
        if let Err(r) = gate(&g, &headers, Verb::Admin) {
            return r;
        }
        g.tools_stats.puts += 1;
        g.tools_put_delay
    };
    // As core's extractors, after the grant: the query, then the body (content type, JSON).
    if let Err(r) = strict_query(uri.query(), &[]) {
        return r;
    }
    let body: Value = match parse_json(&headers, &raw) {
        Ok(b) => b,
        Err(r) => return r,
    };
    if !delay.is_zero() {
        tokio::time::sleep(delay).await;
    }
    let manifest = match validate(&name, &body) {
        Ok(m) => m,
        Err(r) => return r,
    };
    let mut g = s.lock();
    let stored = g.tools.get(&name);
    let widens = classes(&manifest).iter().any(|c| {
        !stored.is_some_and(|m| classes(m.as_object().unwrap_or(&Map::new())).contains(c))
    });
    let volumes_admin = bearer(&headers)
        .and_then(|t| g.user_for_token(&t))
        .is_some_and(|u| u.volumes_admin);
    if widens && !volumes_admin {
        return forbidden(&g, "admin:volumes", Verb::Admin, None);
    }
    let created = !g.tools.contains_key(&name);
    let stored = Value::Object(manifest);
    let mut out = view(&stored);
    g.tools.insert(name, stored);
    let both = ["requires_approval", "parallel_safe"]
        .iter()
        .all(|k| out[*k] == Value::Bool(true));
    if both {
        out["warnings"] = json!([WARN_PARALLEL_APPROVAL]);
    }
    if let Some(w) = &g.tools_warnings {
        out["warnings"] = Value::Array(w.clone());
    }
    (
        if created {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        },
        Json(out),
    )
        .into_response()
}

/// The volume classes a manifest names.
fn classes(m: &Map<String, Value>) -> Vec<String> {
    m.get("volumes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|v| v.get("class").and_then(Value::as_str))
        .map(str::to_string)
        .collect()
}

/// `400 invalid_manifest` with the member (a dotted path) in `field`.
fn invalid(field: &str, message: String) -> Response {
    bad("invalid_manifest", &message, field)
}

/// `400 invalid_manifest` without `field`: core has none for a failure at the root of the document.
fn invalid_root(message: &str) -> Response {
    err(
        StatusCode::BAD_REQUEST,
        "invalid_manifest",
        message,
        json!({}),
    )
}

fn is_int_in(v: &Value, lo: i64, hi: i64) -> bool {
    v.as_i64().is_some_and(|n| (lo..=hi).contains(&n))
}

fn name_pattern(s: &str) -> bool {
    !s.is_empty()
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// `^[^\s]+@sha256:[a-f0-9]{64}$`
fn image_pattern(s: &str) -> bool {
    let Some(i) = s.len().checked_sub(64 + "@sha256:".len()) else {
        return false;
    };
    let (repo, tail) = s.split_at_checked(i).unwrap_or(("", ""));
    let Some(hex) = tail.strip_prefix("@sha256:") else {
        return false;
    };
    !repo.is_empty()
        && !repo.chars().any(char::is_whitespace)
        && hex.bytes().all(|b| matches!(b, b'a'..=b'f' | b'0'..=b'9'))
}

/// `^[a-z0-9]([a-z0-9_-]{0,38}[a-z0-9])?$`
fn class_pattern(s: &str) -> bool {
    let b = s.as_bytes();
    let alnum = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit();
    (1..=40).contains(&b.len())
        && alnum(b[0])
        && alnum(b[b.len() - 1])
        && b.iter().all(|&c| alnum(c) || c == b'_' || c == b'-')
}

/// Schema checks, URL name, reserved names, name and image patterns. The volumes rule is the caller's.
#[allow(clippy::result_large_err)]
fn validate(url_name: &str, body: &Value) -> Result<Map<String, Value>, Response> {
    let Some(m) = body.as_object() else {
        return Err(invalid_root("the manifest must be a JSON object"));
    };
    for k in REQUIRED {
        if !m.contains_key(k) {
            return Err(invalid_root(&format!("\"{k}\" is a required property")));
        }
    }
    if let Some(k) = m.keys().find(|k| !ALLOWED.contains(&k.as_str())) {
        return Err(bad(
            "unknown_field",
            &format!("`{k}` is not a field of this request"),
            k,
        ));
    }
    let ty = |k: &str, ok: bool, what: &str| -> Result<(), Response> {
        if ok {
            Ok(())
        } else {
            Err(invalid(k, format!("\"{k}\" must be {what}")))
        }
    };
    for (k, v) in m {
        match k.as_str() {
            "name" | "image" => ty(k, v.is_string(), "a string")?,
            "description" => ty(
                k,
                v.as_str().is_some_and(|s| !s.is_empty()),
                "a non-empty string",
            )?,
            "args_json_schema" => ty(
                k,
                v.get("type").and_then(Value::as_str) == Some("object"),
                "an object declaring a top-level \"type\": \"object\"",
            )?,
            "run_as" => ty(
                k,
                v.as_object().is_some_and(|o| {
                    o.len() == 2
                        && ["uid", "gid"]
                            .iter()
                            .all(|k| o.get(*k).is_some_and(|n| is_int_in(n, 1, 2_147_483_647)))
                }),
                "an object {uid, gid} of integers from 1 to 2147483647",
            )?,
            "resources" | "exec" | "background" | "identity_claims" | "uses" => {
                ty(k, v.is_object(), "an object")?
            }
            "credentials" => ty(
                k,
                v.as_array().is_some_and(|a| a.iter().all(Value::is_string)),
                "an array of strings",
            )?,
            "timeout_seconds" => ty(k, is_int_in(v, 1, 3600), "an integer from 1 to 3600")?,
            "scratch_mib" | "shm_mib" => {
                ty(k, is_int_in(v, 1, 65536), "an integer from 1 to 65536")?
            }
            "needs_workspace" | "user_services" | "requires_approval" | "parallel_safe" => {
                ty(k, v.is_boolean(), "a boolean")?
            }
            "volumes" => volumes_shape(v)?,
            _ => {}
        }
    }
    let name = m["name"].as_str().unwrap_or_default();
    if name == "kubeclaw" || name.starts_with("kubeclaw_") || name.starts_with("kubeclaw-") {
        return Err(invalid(
            "name",
            format!("{name:?} uses the reserved 'kubeclaw' namespace"),
        ));
    }
    if !name_pattern(name) {
        return Err(invalid(
            "name",
            "\"name\" must match ^[a-z0-9_]+$".to_string(),
        ));
    }
    if !image_pattern(m["image"].as_str().unwrap_or_default()) {
        return Err(invalid(
            "image",
            "\"image\" must match ^[^\\s]+@sha256:[a-f0-9]{64}$".to_string(),
        ));
    }
    // Core checks the URL name last, once the manifest is otherwise valid.
    if name != url_name {
        return Err(bad(
            "name_mismatch",
            &format!("the URL value {url_name:?} does not match the body's `name` {name:?}"),
            "name",
        ));
    }
    Ok(m.clone())
}

#[allow(clippy::result_large_err)]
fn volumes_shape(v: &Value) -> Result<(), Response> {
    let f = "volumes";
    let Some(a) = v.as_array().filter(|a| a.len() <= 4) else {
        return Err(invalid(
            f,
            "\"volumes\" must be an array of at most 4 items".into(),
        ));
    };
    for item in a {
        let ok = item.as_object().is_some_and(|o| {
            o.keys()
                .all(|k| matches!(k.as_str(), "class" | "path" | "read_only"))
                && o.get("class")
                    .and_then(Value::as_str)
                    .is_some_and(class_pattern)
                && o.get("path")
                    .and_then(Value::as_str)
                    .is_some_and(|p| (1..=255).contains(&p.len()))
                && o.get("read_only").is_none_or(Value::is_boolean)
        });
        if !ok {
            return Err(invalid(
                f,
                "\"volumes\" items must be {class, path, read_only?} with a valid class and path"
                    .into(),
            ));
        }
    }
    Ok(())
}

// ---- controls (`/control/*`, see control.rs) ----

fn fail(status: StatusCode, msg: &str) -> Response {
    (status, Json(json!({"error": msg}))).into_response()
}

fn ok() -> Response {
    Json(json!({})).into_response()
}

#[derive(Deserialize)]
pub struct SetGrant {
    username: String,
    grant: String,
}

pub async fn set_grant(State(s): S, Json(b): Json<SetGrant>) -> Response {
    let Some(grant) = ToolsGrant::parse(&b.grant) else {
        return fail(StatusCode::BAD_REQUEST, "grant must be none, read or admin");
    };
    let mut g = s.lock();
    let Some(u) = g.users.iter_mut().find(|u| u.username == b.username) else {
        return fail(StatusCode::NOT_FOUND, "no such user");
    };
    u.tools_grant = grant;
    ok()
}

#[derive(Deserialize)]
pub struct On {
    on: bool,
}

pub async fn set_bare_403(State(s): S, Json(b): Json<On>) -> Response {
    s.lock().bare_403 = b.on;
    ok()
}

#[derive(Deserialize)]
pub struct Seed {
    manifests: Vec<Value>,
}

pub async fn seed(State(s): S, Json(b): Json<Seed>) -> Response {
    let mut named = Vec::with_capacity(b.manifests.len());
    for m in b.manifests {
        let Some(name) = m.get("name").and_then(Value::as_str).map(str::to_string) else {
            return fail(
                StatusCode::BAD_REQUEST,
                "every manifest needs a string name",
            );
        };
        named.push((name, m));
    }
    s.lock().tools.extend(named);
    ok()
}

pub async fn stored(State(s): S) -> Response {
    let g = s.lock();
    let tools: Vec<&Value> = g.tools.values().collect();
    Json(json!({"tools": tools})).into_response()
}

#[derive(Deserialize)]
pub struct Referenced {
    name: String,
    referenced: bool,
}

pub async fn set_referenced(State(s): S, Json(b): Json<Referenced>) -> Response {
    let mut g = s.lock();
    if b.referenced {
        g.tools_referenced.insert(b.name);
    } else {
        g.tools_referenced.remove(&b.name);
    }
    ok()
}

pub async fn stats(State(s): S) -> Response {
    let t = s.lock().tools_stats;
    Json(json!({"gets": t.gets, "lists": t.lists, "puts": t.puts, "deletes": t.deletes}))
        .into_response()
}

#[derive(Deserialize)]
pub struct Mutate {
    name: String,
    patch: Map<String, Value>,
}

pub async fn mutate(State(s): S, Json(b): Json<Mutate>) -> Response {
    let mut g = s.lock();
    let Some(m) = g.tools.get_mut(&b.name).and_then(Value::as_object_mut) else {
        return fail(StatusCode::NOT_FOUND, "no such tool");
    };
    for (k, v) in b.patch {
        if v.is_null() {
            m.remove(&k);
        } else {
            m.insert(k, v);
        }
    }
    ok()
}

#[derive(Deserialize)]
pub struct Named {
    name: String,
}

pub async fn remove(State(s): S, Json(b): Json<Named>) -> Response {
    match s.lock().tools.remove(&b.name) {
        Some(_) => ok(),
        None => fail(StatusCode::NOT_FOUND, "no such tool"),
    }
}

#[derive(Deserialize)]
pub struct Ms {
    ms: u64,
}

pub async fn set_get_delay(State(s): S, Json(b): Json<Ms>) -> Response {
    s.lock().tools_get_delay = Duration::from_millis(b.ms);
    Json(json!({})).into_response()
}

pub async fn set_put_delay(State(s): S, Json(b): Json<Ms>) -> Response {
    s.lock().tools_put_delay = Duration::from_millis(b.ms);
    ok()
}

#[derive(Deserialize)]
pub struct Warnings {
    #[serde(default)]
    warnings: Option<Vec<Value>>,
}

pub async fn set_warnings(State(s): S, Json(b): Json<Warnings>) -> Response {
    s.lock().tools_warnings = b.warnings;
    ok()
}

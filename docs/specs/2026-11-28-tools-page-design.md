# kc-approval-ui tools page design (a fourth tab, "Tools")

Status: draft for review. Date 2026-11-28.
Targets the kubeclaw-core admin registry as documented in `docs/ADMIN-API.md` "Registry (tools, capabilities, channel
types)" (`GET/PUT/DELETE /admin/registry/tools[/:name]`, handlers in `coordinator/src/admin/registry_routes.rs`, manifest
schema `proto/schemas/manifest-tool.schema.json`). No core change is needed: every route used already exists on core
main. Structure mirrors `2026-11-27-activity-view-design.md`; anything not restated here (sessions, cookies, request
checks, logs, limiter, the error envelope, the activity and approval tabs) is unchanged and defined in
`2026-11-20-approval-ui-design.md`.

## 1. Problem and request

The user asked: "Is it currently possible to build an interface that manages the approved tool container images, or is
it only the admin that can change those via yaml config?" It is possible: kubeclaw-core keeps tools in a registry that
admins with the `admin:tools` grant read and write over the same admin API, and sessions of signed-in users are accepted
there (the approval UI already relies on that). Then: "Use auto-develop to add a tools page to kc-approval-ui".

So the UI gains a fourth tab, "Tools", where a person with the right grant sees the registered tools, re-pins a tool's
container image to a new digest, edits or creates a manifest, and deletes a tool. Core enforces who may do what; the UI
adds review and concurrency protection around a write that is otherwise an unconditional upsert.

## 2. Goals and non-goals

Goals:
- List the registered tools (paginated), show one tool's manifest, create, edit, re-pin the image, and delete.
- "Re-pin image" is the primary, structured action; a raw JSON manifest editor is the secondary action ("Edit manifest").
- Every save (edit, re-pin, create) goes through a review step that shows a semantic diff and needs an explicit
  acknowledgement; security-relevant fields are shown in full, old and new.
- Lost updates are prevented by an etag the BFF owns, with the residual race stated openly.
- Authorization is core's, through the user's own token; the UI hides the tab only when core says 403 on read.
- No new JS dependency, no build step, no inline script or style, CSP unchanged.

Non-goals: capabilities, sandboxes, channel types, volume classes, secrets and services (later cycles on the same
pattern); a structured full-manifest form (the README says so); resolving a tag to a digest or verifying that an image
exists or is pullable; a "who changed this" history or an audit viewer; bulk operations; import or export of manifests;
any change in core; a UI-side permission model (core's grants are the only authority); translations.

## 3. Architecture

The BFF gains a thin, whitelisting module for four routes, like `activity.rs`. The new thing compared with the existing
pass-throughs is that the BFF is not a pure proxy on writes: it holds the concurrency check (4.3).

| Unit | Responsibility |
|---|---|
| `src/tools.rs` (new) | the four routes, query and name validation, etag, the compare-then-write sequence, warnings sanitising, error mapping |
| `upstream.rs` | `get_json` reused; `put_json` and `delete` added beside `post_json` (same timeouts, same 4 MiB read cap, statuses returned raw so the caller sees 401, 404, 409) |
| `http.rs` | restructured body limits (4.4), new static routes, self-check tests (7.1) |
| `checks.rs` | unchanged code; tests extended to PUT and DELETE (8.2) |
| `ui/tools-diff.js` (new) | pure, no DOM: semantic diff, sensitive-field listing, advisory image and name checks, the create skeleton, canonical display text (5.5, 5.6) |
| `ui/tools.js` (new) | the tab's DOM wiring: probe, list, detail, re-pin form, JSON editor, review, delete, save outcomes |
| `ui/render.js` | gains `toolsLinkId(hash)` (same accepted set as `login.js`, 5.1) |
| `ui/app.js`, `ui/index.html`, `ui/style.css`, `ui/login.js` | fourth tab, routes, deep-link regex, styles |
| `crates/kca-fake` | `/admin/registry/tools` with grant simulation and controls (7.2) |

Both new JS files use the UMD wrapper of `render.js` (globals `KCAToolsDiff`, `KCATools`; `module.exports` under node) so
`node:test` can require `tools-diff.js`. They are original code: no MIT header.

Data flow: `tools.js` calls `fetch` (through the same `api()` helper pattern as `app.js`, 401 means the login page), keeps
the loaded manifest and its etag as plain state, feeds `tools-diff.js` for every review, and builds DOM only with
`textContent` and `createElement`.

## 4. Behaviour (BFF)

### 4.1 Browser API

All routes need a session (401 `session_expired` otherwise, as everywhere). `PUT` and `DELETE` also pass the Origin rule
of 4.3 of the base spec, unchanged: `require_same_origin_post` already refuses every method except GET, HEAD and OPTIONS,
so no new check is written; tests prove it (8.2). Upstream means the coordinator admin listener, authenticated with the
session's own token.

| Route | Upstream | Request | Success body |
|---|---|---|---|
| `GET /api/tools?limit=&cursor=` | `GET /admin/registry/tools` | query whitelist (4.2) | core's `{items, next_cursor}` unchanged, status 200 |
| `GET /api/tools/:name` | `GET /admin/registry/tools/:name` | name validated | `200 {manifest, etag}` |
| `PUT /api/tools/:name` | GET (compare), `PUT`, GET (follow-up) | JSON `{manifest, etag}` | `201` or `200` (core's) `{manifest, etag, warnings}` |
| `DELETE /api/tools/:name?etag=` | GET (compare), `DELETE` | `etag` query, required | `204`, empty body |

Status and code table (BFF-originated codes in bold; everything else is core's status passed through
`ApiError::from_upstream`, which keeps only `{code, message, state?, field?}` as in the base spec):

| Status | Code | When |
|---|---|---|
| 400 | **`invalid_limit`** (`field: limit`), **`invalid_cursor`** (`field: cursor`) | list query rules (4.2) |
| 400 | **`bad_request`** (`field` `etag` or `manifest` where it applies) | body is not `{manifest: object, etag: string\|null}`, `etag` member absent or not 64 lowercase hex, DELETE `etag` missing, repeated or malformed |
| 400 | **`name_mismatch`** (`field: name`) | `manifest.name` is not a string equal to the URL name; checked before any upstream call |
| 400 | core's (`bad_request`, `invalid_volume`, `invalid_name`, ...) with core's `message` and `field` | core refused the manifest |
| 401 | `session_expired` | no session, or upstream 401 (ends the session, as for every route) |
| 403 | core's `forbidden` (often without a body, which maps to `upstream_error`), or `origin_mismatch` | missing grant (including `admin:volumes` for a widened `volumes`), or the Origin rule |
| 404 | **`not_found`** | the name does not match `^[a-z0-9_]{1,64}$` (no upstream call), or core says no such tool on GET |
| 409 | **`edit_conflict`** | a string etag was sent and the stored manifest's hash differs |
| 409 | **`gone`** | a string etag was sent and the tool no longer exists (PUT and DELETE) |
| 409 | **`exists`** | `etag: null` (create) and the tool exists |
| 409 | core's `conflict` | DELETE of a tool core says is still referenced; core's message passes through |
| 413 | none (the body limit layer answers; the UI reads only the status) | PUT body over 1 MiB (4.4); any other route over 16 KiB |
| 502 | `upstream_unavailable` | upstream unreachable, or a 2xx body that is not the JSON shape needed, before any write was sent |
| 502 | **`upstream_outcome_unknown`** | PUT or DELETE sent, then the call failed, core answered 5xx, or its 2xx body was unusable: the write may have happened |

A BFF-originated 404 `not_found` carries the message "no such tool".

### 4.2 Validation, in order

For every route: session first, then the Origin layer, then:

1. **Name** (`:name`): must match `^[a-z0-9_]{1,64}$`, else 404 `not_found` with no upstream call. The pattern is core's
   manifest `name` pattern. Core bounds a tool name by pattern only (the schema has no `maxLength`); 64 is the model
   tool-name limit core's own validators use, so the BFF applies it as a safety bound and a longer stored name is not
   manageable here (5.2). Validation happens before the name is ever put into an upstream path, so no encoding is needed.
2. **List query** (`GET /api/tools`): only `limit` and `cursor` are read; every other key is dropped and a repeated key
   keeps its first value. `limit` must be an integer in `1..=200`, else 400 `invalid_limit` (core allows 500; the BFF is
   narrower so a page of large manifests stays far below the 4 MiB upstream read cap). `cursor` is opaque: 1 to 512
   characters of `[A-Za-z0-9_-]` (core's cursors are base64url without padding), else 400 `invalid_cursor`. Both are
   re-encoded into the upstream query; the raw query is never forwarded. Nothing else reaches upstream.
3. **PUT body**: JSON, at most 1 MiB (4.4). The shape is `{"manifest": {...}, "etag": null | "<64 lowercase hex>"}`.
   Both members must be present (an absent `etag` is a 400 so that "create" is always spelled out). Any other top-level
   member is ignored. `manifest.name` must equal the URL name (`name_mismatch`). The manifest is otherwise not inspected:
   core validates it and its 400 is authoritative.
4. **DELETE query**: exactly one `etag` value of 64 lowercase hex. Other keys are dropped.

### 4.3 Concurrency: the etag and the compare-then-write sequence

Core has no conditional writes (`PUT` is an unconditional upsert), so the BFF supplies an optimistic check.

**Etag.** The etag of a tool is the lowercase hex SHA-256 of the exact bytes of core's `GET /admin/registry/tools/:name`
response body. Core's serialisation of a stored manifest is deterministic (`requires_approval` and `parallel_safe` are
always present, there are no server-only fields), so two reads of an unchanged tool give the same etag. The BFF never
hashes anything it built itself. `fn etag_of(bytes: &[u8]) -> String` is a pure function with unit tests.

**GET `/api/tools/:name`.** Upstream GET; on 200 the body must parse as a JSON object, else 502 `upstream_unavailable`.
Answer `{"manifest": <parsed object>, "etag": etag_of(bytes)}`. The manifest is re-serialised by the BFF (member order is
not significant: core parses it and serialises its own deterministic form). Numbers outside the u64 or f64 range are not
preserved (the BFF does not enable arbitrary-precision numbers); no manifest field needs them.

**PUT `/api/tools/:name`**, after 4.2:

1. Upstream `GET /admin/registry/tools/:name`. 401 ends the session. Any other non-200, non-404 status (403, 5xx) is
   returned as that error (via `from_upstream`); 404 means "absent".
2. Decide with the pure function `decide(current: Option<&[u8]>, etag: Option<&str>) -> Decision`:

   | `etag` in body | current | Decision |
   |---|---|---|
   | `null` | absent | proceed (create) |
   | `null` | present | 409 `exists` |
   | string | absent | 409 `gone` |
   | string | present, `etag_of(current) == etag` | proceed (edit) |
   | string | present, differs | 409 `edit_conflict` |

3. Upstream `PUT /admin/registry/tools/:name` with the body `manifest` (re-serialised; at most 1 MiB, below core's 2 MiB
   default body limit). Non-2xx goes through `from_upstream` (401 ends the session). A 2xx body must be a JSON object, else
   502.
4. `warnings`: taken from the PUT response if it is an array; only string elements are kept, at most 20, each at most
   500 characters (char-safe clip); the member is removed from the manifest object. Absent means `[]`.
5. Follow-up upstream `GET`. On 200: `etag = etag_of(bytes)`. On anything else (non-200, error, timeout, unparsable): `etag
   = null`. A 401 here also ends the session (the rule is "an upstream 401 ends the session") but the write already
   happened, so the response is still the success body below with `etag: null`; the next request gets 401.
6. Answer with core's PUT status (201 or 200) and `{"manifest": <core's PUT response without warnings>, "etag": <hex or
   null>, "warnings": [...]}`. The UI reloads through `GET /api/tools/:name` when `etag` is null.

**DELETE `/api/tools/:name?etag=<hex>`**, after 4.2: upstream GET (as above); absent gives 409 `gone`, a hash mismatch
409 `edit_conflict`; on a match upstream `DELETE`. Core's 204 is answered 204 with an empty body. Core's 404 (deleted in
the gap), 403 and 409 (`conflict`: still referenced) are passed through `from_upstream`.

**Residual race, stated in the README and in the review copy.** Between the BFF's compare GET and its PUT or DELETE there
is a window in which another writer's change is overwritten (or a tool they just deleted is recreated); core offers no
conditional write to close it. The follow-up GET after a PUT can likewise reflect another writer's save, so the etag
returned with a successful save is "the hash of what core held right after", which is not guaranteed to be our own write.
The window is the latency of two admin calls. The UI never claims more than "checked when you save".

### 4.4 Body limits: restructuring `http.rs::build`

Today one `RequestBodyLimitLayer(16 KiB)` wraps the whole router in `build`. A tool manifest (an `args_json_schema` can be
large) needs more, so the layers are restructured, not loosened:

- `BODY_LIMIT` stays 16 KiB and applies to every existing route.
- A new `TOOLS_BODY_LIMIT = 1024 * 1024` (1 MiB) applies to `PUT /api/tools/:name` only.
- `build(state, extra, wide, limit)`: the static routes and `extra` are assembled into one router and wrapped in the
  16 KiB layer; `wide` (the tools write routes, `tools::write_routes()`) is wrapped in its own 1 MiB layer; then the two are
  merged and the shared layers (timeout, origin check, security headers, access log) wrap the result exactly as today.
  `tools::read_routes()` (the two GETs) join `extra` with the 16 KiB layer. `DELETE` has no body and lives with `PUT` in
  `write_routes()`.
- Both groups register the path `/api/tools/:name` with disjoint methods (GET in one, PUT and DELETE in the other). axum
  0.7 merges method routers for the same path when the methods do not overlap; if the build panics on the shared path, the
  implementation puts the `GET /api/tools/:name` handler in `write_routes()` too (a GET has no body, the handler never
  reads one). Either way the tests in 8.2 and 7.1 pin the behaviour.
- The 30 s request timeout still wraps the whole handler, which makes up to three sequential upstream calls. A timeout
  after the upstream PUT has been sent leaves the outcome unknown; the browser gets 408 `request_timeout` and the UI says
  so (6).
- A 413 comes from the limit layer when the handler reads the body; the UI reads only the status. A request for an
  invalid name answers 404 before reading the body.

### 4.5 Logs

Unchanged: one INFO line per request with method, path (never the query) and status. The path contains the tool name, which
is not a secret (as an approval id is not). Manifests, descriptions, schemas, etags, tokens and upstream bodies are never
logged. The log canary test is extended (8.2).

## 5. Behaviour (UI)

### 5.1 Tab, probe, routes, deep link

- `index.html` gets a fourth `role="tab"` button `tab-tools` (`data-testid="tab-tools"`, initially `hidden`) after Activity
  and a `role="tabpanel"` section `tools-view`. `app.js` `VIEWS` gains `'tools'`; the arrow-key rotation walks only the
  visible tabs (a hidden tab is skipped). `tools.js` is told through `KCATools.show(route)` and `hide()`; `hide()` aborts
  in-flight requests and discards unsaved editor state.
- **Probe.** After `/api/me` succeeds, `app.js` calls `KCATools.probe()`: `GET /api/tools?limit=1`, result discarded.
  - 200: show the tab.
  - 403: keep the tab hidden for the life of the page; no banner.
  - 401: the login page, as everywhere.
  - Any other result (network error, 5xx, 429, 408): show the tab; opening it shows the retryable error state (6.1). The
    tab never stays hidden because of a transient failure.
  The probe does not preload the list: the list is fetched when the panel is shown.
- Hash routes: `#tools` (list) and `#tool=<name>` (detail, name matching `^[a-z0-9_]{1,64}$`). Editors, the re-pin form,
  review and delete confirmation are panel states under the detail route and are not routed: a reload drops them (an
  unsaved draft is lost, said in the editor's footer: "Unsaved changes are lost if you leave this page."). Selecting the
  tab sets `#tools`. The row action "Re-pin image" navigates to `#tool=<name>` with an in-memory intent `repin` that the
  detail view consumes once it has loaded the manifest.
- A tools route while the probe has not finished shows "Loading tools..."; if the probe ends 403 the page shows Pending and
  the notice "You do not have access to tools." (the existing `deeplink-notice` element). A bad name in `#tool=` is handled
  as not found without a request.
- Deep link across login: the accepted fragment regex in `login.js` becomes
  `/^#(?:approval=[A-Za-z0-9_-]{1,128}|activity|turn=<uuid>|tools|tool=[a-z0-9_]{1,64})$/` (the existing alternatives
  unchanged), and `render.js` gains `toolsLinkId(hash)` returning `{view:'list'}`, `{view:'tool', name}` or null with the
  same accepted set. The existing sync unit test is extended over a corpus (valid and invalid: uppercase, hyphen, 65
  characters, trailing text, double fragments).

### 5.2 Tool list (`#tools`)

On show: `GET /api/tools?limit=50`. Items are shown in core's order (by name). Each row (`data-testid="tool-row"`, a `<li>`):
- the name, a link `href="#tool=<name>"` (`tool-name`); the name is validated against the pattern first, otherwise the row
  is shown as text with the note "name not manageable here" and no buttons;
- the image as "<repository> @ <first 12 hex of the digest>" (`tool-image`): the part before `@sha256:` is the repository
  (shown in full, clipped at 120 characters with an ellipsis, never title-attributed), the 12 hex are the digest's first
  twelve characters. An image that does not match the pattern is shown whole (clipped, escaped), so a malformed stored
  value is visible;
- badges (`tool-badge-*`), each only when it applies: "needs approval" (`requires_approval === true`), "exec" (an `exec`
  object is present), "background" (a `background` object is present), "N volumes" (`volumes` array length above 0),
  "N credentials" (`credentials` array length above 0);
- a button "Re-pin image" (`tool-repin`).

A "New tool" button (`tool-new`) is in the panel header. Below the list: "Load more" (`tools-more`) when `next_cursor` is
a string; it requests `?limit=50&cursor=<next_cursor>` and appends (a name already shown is skipped). A "Refresh" button
reloads the first page. Row text never shows more than the badges list above; the full manifest is the detail's job.
Every server string goes through `escapeInvisible` and `textContent`.

### 5.3 Tool detail (`#tool=<name>`)

On show: `GET /api/tools/:name`. The view shows the name as a heading and the manifest pretty-printed (2-space indent,
members sorted by key at every level, as the BFF returns them) in one `<pre data-testid="tool-json">` focusable region
(`role="region"`, labelled), set as a single text node through `escapeInvisible` (no `innerHTML`, no markup). Beneath it
the buttons: "Re-pin image" (primary), "Edit manifest", "Delete tool", and a link "All tools". The loaded `{manifest, etag}`
is the base for every action on this page; it is replaced only by a successful load.

### 5.4 The re-pin form

Fields: the current image (read-only text), and `New image (digest-pinned)` (`tool-image-input`, single-line). Help text:
"Use name@sha256: followed by 64 lowercase hex digits. A tag alone is not accepted by kubeclaw." **Advisory check**:
while the input is not empty and does not match `^[^\s]+@sha256:[a-f0-9]{64}$` (core's exact pattern, in
`tools-diff.js` `imageLooksPinned`), an inline warning (`tool-image-warning`, `role="status"`) says "This does not look like
a digest-pinned image (name@sha256:<64 hex>). kubeclaw will refuse it if it is not." It never disables the button: core's
400 is authoritative, and the pattern is advisory because JavaScript's `\s` and Rust's differ at the edges. No tag-to-digest
resolution exists anywhere. "Review changes" is enabled when the input is non-empty and different from the current image,
and builds the new manifest as a deep copy of the loaded manifest with only `image` replaced.

### 5.5 The JSON editor ("Edit manifest" and "New tool")

A `<textarea data-testid="tool-json-input">` (monospace, `spellcheck=false`, `aria-label`) holds the manifest text.
- **Edit manifest**: initial text is the detail's pretty-printed JSON.
- **New tool**: initial text is the skeleton from `tools-diff.js` `SKELETON` (the schema's required fields, the others left
  out): `{"name": "", "image": "", "description": "", "args_json_schema": {"type": "object", "properties": {}},
  "credentials": [], "timeout_seconds": 60, "needs_workspace": false}`, pretty-printed.
- "Review changes" parses the text and refuses, inline (`tool-json-error`, `role="alert"`, text only), on: invalid JSON
  ("Not valid JSON: <engine message>"), a top-level value that is not an object, a duplicate member name at any depth
  (found with `KCARender.rawParse`, which keeps duplicates; "Duplicate key "x". Remove one."), a missing or non-string
  `name`, and in edit mode a `name` different from the tool being edited ("A tool's name cannot be changed here. Use New
  tool to create one under another name."). Advisory notes (non-blocking, `tool-json-note`) for create: a name not matching
  `^[a-z0-9_]{1,64}$` or starting `kubeclaw`/`kubeclaw_`/`kubeclaw-` (core refuses the reserved ones), and an `image` that
  fails the 5.4 check. Core's 400 is authoritative for everything else.
- The footer carries "Unsaved changes are lost if you leave this page." and, for edit, a note that the save is checked
  against the version you loaded.

### 5.6 Review step (before every save)

`tools-diff.js` exposes `diffManifests(oldManifest | null, newManifest)` returning
`{sensitive: [{field, old, new}], other: [{field, change: 'added'|'removed'|'changed'}], changed: boolean}`:

- **Semantic.** Both sides are parsed JSON values; the diff is a deep equality on those values (object member order and
  whitespace never count; array order does). The comparison is per top-level member. `requires_approval` and
  `parallel_safe` are normalised first: absent is treated as `false` (core's documented default and what its GET always
  returns), so deleting `"requires_approval": false` from the text is not a change.
- **Sensitive fields**: `image`, `credentials`, `exec`, `requires_approval`, `volumes`, `run_as`, `user_services`, `uses`,
  `background`, `identity_claims`. A changed sensitive field is listed with its old and new value, each as compact JSON
  with keys sorted at every level (`canonicalJson`), shown in full (never truncated) in a scrollable, focusable `<pre>`,
  through `escapeInvisible` and `textContent`. An absent side is shown as "(not set)".
- **Other changed fields** (`description`, `args_json_schema`, `timeout_seconds`, `needs_workspace`, `resources`,
  `scratch_mib`, `shm_mib`, `parallel_safe`, and any other member) are listed by name with "added", "removed" or
  "changed", without values.
- **Create** (`old = null`): every sensitive field that is set is listed with its new value; every other present member
  is listed by name as "added"; `requires_approval` is always listed, as its value or "(not set: defaults to false, calls
  are not held for approval)", because a new tool that is not gated is the thing a reviewer must see.
- **No changes**: "No changes to save." and Save disabled (edit and re-pin only).

The review panel (`data-testid="tool-review"`) has the heading "Review changes" ("Review new tool" for create), the
sensitive section "Security-relevant changes", the other-changes list, a checkbox "I reviewed these changes"
(`tool-ack`, unchecked on every entry to the step, including coming back from the editor), "Save" (`tool-save`, enabled
only while the box is ticked and there is something to save, disabled while a request is in flight) and "Back" (returns
to the editor or form with the draft intact). Beneath Save: "kubeclaw checks that nobody else changed this tool when you
save. A change made at the very same moment can still be overwritten." Focus moves to the review heading when the step opens.

### 5.7 Save outcomes

The save sends `PUT /api/tools/<name>` with `{manifest, etag}`, `etag` being the loaded etag for edit and re-pin, `null` for
create. Outcomes (copy in 6.3):

| Response | Behaviour |
|---|---|
| 200 / 201 | toast "Saved <name>." or "Created <name>."; the detail view shows the returned manifest; when the returned `etag` is a string it is the new base, when null the view reloads through `GET /api/tools/:name`; `warnings` (if any) are listed in `tool-warnings` under the heading "kubeclaw warnings" until dismissed; the list is marked stale (reloaded on next show) |
| 400 | back to the editor or form, message and `field` shown inline (`tool-save-error`), draft intact |
| 403 | inline: core's message when it is a real message, else "You can view tools but not change them."; a code `upstream_error` (a bodiless 403) always uses the fallback; code `origin_mismatch` says "Request refused. Reload the page." |
| 409 `edit_conflict` | banner "This tool was changed by someone else after you opened it."; buttons "Reload latest" (re-fetch `{manifest, etag}`, show the detail with the latest manifest) and the draft stays available in a collapsed `<details>` "Your draft" (read-only text) so it can be copied |
| 409 `gone` | banner "This tool was deleted after you opened it."; buttons "Recreate it" (opens the JSON editor on the draft in create mode, `etag` null, review as for create) and "Back to tools" (list reload) |
| 409 `exists` | banner "A tool named <name> already exists."; button "Open it" (`#tool=<name>`) |
| 413 | "Manifest too large (max 1 MiB)" |
| 408, network error, 502 `upstream_outcome_unknown` | "kubeclaw did not answer in time. The change may or may not have been saved; reload the tool to check." The BFF answers 502 `upstream_outcome_unknown` whenever the PUT or DELETE may have reached core: the upstream call failed after it was sent, core answered 5xx, or a 2xx body was unusable. The browser's 408 and a network error read the same |
| 502 `upstream_unavailable` | "kubeclaw is unavailable. Nothing was saved." (only the pre-write calls fail this way: nothing was sent) |
| 401 | login page |

### 5.8 Delete

"Delete tool" opens an inline confirmation (`tool-delete-panel`): "Deleting <name> removes it from kubeclaw. Type the tool
name to confirm.", an input (`tool-delete-input`, label "Tool name") and "Delete tool" (`tool-delete-confirm`), enabled
only when the input equals the name exactly; "Cancel" closes it. No review diff is shown. The request is
`DELETE /api/tools/<name>?etag=<loaded etag>`.

| Response | Behaviour |
|---|---|
| 204 | toast "Deleted <name>."; the list view, reloaded |
| 409 `edit_conflict` | "This tool changed after you opened it. Reload and check before deleting." with "Reload latest" |
| 409 `gone`, 404 | "That tool was already deleted." with "Back to tools" |
| 409 core `conflict` | core's message (escaped, at most 500 characters), e.g. a tool still referenced |
| 403 | same rule as saves: core's message, else "You can view tools but not change them." |
| 408, network, 502 | as for saves, wording "deleted" for "saved" |

## 6. Views, states and copy

### 6.1 States

| Situation | Copy and behaviour |
|---|---|
| Loading (list or detail) | "Loading tools..." / "Loading tool..." |
| Empty list | "No tools are registered." (`tools-empty`) |
| List or detail load failed (network, 5xx, 429, 408) | "Tools are unavailable right now." and a "Try again" button (`tools-retry`); no fabricated data. A failed "Load more" keeps what is shown and shows "Could not load more tools." with the button still available |
| Detail 404 | "That tool was not found. It may have been deleted." with a link "All tools" |
| Bad name in the hash | handled as not found, no request |
| Tab hidden (probe 403) | no tab, no copy; a tools deep link shows Pending and "You do not have access to tools." |
| Panel introduction | "Tools registered in kubeclaw, each run from a digest-pinned image. Saving changes kubeclaw's registry immediately." |
| 401 on any call | the existing login redirect and banner |

### 6.2 Layout

Same tokens and card style as the other tabs (`style.css` additions: `.tool-row`, `.badge` reuse, `.tool-json` with
`max-height: 28em; overflow: auto`, review blocks with the existing quoted-text and warning tokens). Mobile width has no
horizontal page scroll (long images and JSON scroll inside their own region). Light and dark follow the page's existing
`prefers-color-scheme` tokens; text contrast is not weaker than the other tabs'.

### 6.3 Fixed copy not listed above

"Re-pin image" (button), "Edit manifest", "New tool", "Delete tool", "Review changes", "Back", "Save", "Reload latest",
"Load more", "Refresh", "Try again", toast texts "Saved <name>.", "Created <name>.", "Deleted <name>.". Accessibility:
errors and conflict banners are `role="alert"`, the advisory image warning and notes are `role="status"`, the panel has no
other live region, focus moves to the heading of each new step (detail, review, delete panel), and every control is a
real button, input or link.

## 7. Security

- CSP unchanged. The new scripts are served files (`/tools-diff.js`, `/tools.js`), no inline script or style, no `style`
  attribute created from JS, no `eval`, `new Function`, `innerHTML`, `outerHTML`, `insertAdjacentHTML`, `document.write`.
- Every string from the API (names, images, descriptions, schemas, warnings, core's error messages) is untrusted:
  `escapeInvisible` then `textContent`. Manifest JSON is displayed as one text node; names used in a hash or `href` are
  validated with the name pattern first. Nothing is rendered as HTML.
- Authorization is core's: the UI sends the user's own token and core enforces `admin:tools` read for GETs and admin for
  PUT and DELETE (plus `admin:volumes` for a widened `volumes`). The BFF adds no permission check and no cache;
  `Cache-Control: no-store` applies to `/api/*`. A read-only user sees the edit controls (the UI cannot know the verb
  without a write attempt); core's 403 is shown on save. The README says so.
- CSRF: the existing rule covers `PUT` and `DELETE`; tests prove it (8.2). The 1 MiB limit exists only on the one write
  route; all other routes, including the other state-changing ones, keep 16 KiB.
- The BFF forwards only the whitelisted queries, a validated name and the parsed manifest; no header from the browser
  (cookies, Origin) goes upstream; the session token never reaches page JavaScript.
- The BFF never logs bodies or queries. An upstream 401 on any call ends the session as elsewhere.
- Review integrity: the diff is computed in the page from the loaded manifest and the parsed draft, and the manifest sent
  is the same parsed object the review showed (not a re-parse of the text), so what was reviewed is what is sent.
- An image reference is advisory-checked only; the UI does not claim the image exists, is pullable or is trusted.

### 7.1 Self-check tests (`http.rs`)

The static asset list gains `/tools-diff.js` and `/tools.js` (`JS` content type, CSP, nosniff). `served_js()` and the
banned-pattern list (`innerHTML`, `outerHTML`, `insertAdjacentHTML`, `document.write`, `eval(`, `new Function`,
`setAttribute('style'`, `setAttribute("style"`) gain both files. The MIT-header test lists them among the original files
(no port header). The script-order test requires `/tools-diff.js` and `/tools.js` after `/activity.js` and before
`/app.js`. The HTML checks (no `<style`, ` style=`, inline scripts) already cover `index.html`. The body-limit test
(`oversize_body_is_rejected_for_every_reader_through_the_real_layers`) keeps its 16 KiB cases and gains a wide test route
(`POST /api/wide` registered in the `wide` router of the test `build` call): exactly 1 MiB is 200, 1 MiB + 1 is 413, with and
without a content length, while `/api/raw` and `/api/bytes` still stop at 16 KiB in the same router.

### 7.2 `kca-fake`

New file `crates/kca-fake/src/tools.rs`, routed from `admin.rs`:

| Route | Behaviour |
|---|---|
| `GET /admin/registry/tools` | grant read; `{items, next_cursor}` sorted by name; `limit` 1..=500 (default 100, else 400 `invalid_limit` with `field`), `cursor` the base64url (no padding) of the last name (else 400 `invalid_cursor`); an unknown query key is ignored |
| `GET /admin/registry/tools/:name` | grant read; the stored manifest, always with `requires_approval` and `parallel_safe` (false when stored absent), members in sorted order (deterministic bytes); 404 `not_found` |
| `PUT /admin/registry/tools/:name` | grant admin; validation below; `201` created or `200` updated, body the stored manifest plus `warnings` when any |
| `DELETE /admin/registry/tools/:name` | grant admin; `204`, `404 not_found`, `409 conflict` while the tool is flagged referenced |

- **Grants.** Per user: `tools_grant` in `none | read | admin` (`admin` implies read). The default is `none`, so existing
  specs, which never touch tools, are unaffected (the fake answers 403 on every tools route for them, which is also how the
  Tools tab stays hidden for them). `add_user` accepts `tools_grant` and `volumes_admin` (bool, default false);
  `POST /control/set_tools_grant {username, grant}` changes it. 403 body as core's: `{code: "forbidden", message,
  required_permission: "admin:tools", required_verb}`; `POST /control/set_bare_403 {on}` makes the 403 bodiless to test
  the fallback copy.
- **PUT validation (400, `bad_request`, a message naming the field, `field` set when known).** Required members `name`,
  `image`, `description`, `args_json_schema` (object), `credentials` (array of strings), `timeout_seconds` (integer
  1..=3600), `needs_workspace` (boolean); only the schema's members are allowed (an unknown member is a 400, as the schema's
  `additionalProperties: false`); `name` matches `^[a-z0-9_]+$` and is not reserved (`kubeclaw`, `kubeclaw_*`,
  `kubeclaw-*`); `image` matches `^[^\s]+@sha256:[a-f0-9]{64}$`; `requires_approval` and `parallel_safe`, when present, are
  booleans; the URL name must equal the manifest name (400). `volumes`: a class not in the stored manifest needs
  `volumes_admin`, else 403 `forbidden` with the message "naming a volume class the stored manifest did not name needs
  admin:volumes". Warning copy as core's: when both are true, "parallel_safe has no effect while requires_approval is true
  (approval-gated calls run alone)".
- **Controls.** `POST /control/tools_seed {manifests: [...]}` stores manifests without validation (bulk fixtures, including
  images that fail the pattern and long names); `GET /control/tools` returns the stored manifests; `POST
  /control/tools_set_referenced {name, referenced}`; `GET /control/tools_stats` returns `{gets, lists, puts, deletes}`
  counters of requests that reached the tools routes (so "no upstream request was made" is assertable); `POST
  /control/tools_mutate {name, patch}` applies a shallow member patch behind the BFF's back (a concurrent writer, for conflict
  tests); `POST /control/tools_remove {name}` deletes behind its back. `POST /control/fail_next` gains two optional members:
  `method` (an exact HTTP method; absent matches any, as today) and `skip` (how many matching requests pass before the
  failure is delivered; default 0). That makes "the follow-up GET fails" expressible without touching the BFF:
  `{path: "/admin/registry/tools/x", method: "GET", skip: 1}` (the compare GET passes, the follow-up fails), and a 401 on
  the PUT itself `{path, method: "PUT", status: 401}`.
- **Contract notes.** The top of `tools.rs` carries a comment "contract notes" listing every shape copied from core and the
  core file it comes from: the `Page` envelope and cursor encoding (`pagination.rs`), the `AdminError` body and its 403
  extras, the status of PUT (201/200, `warnings` member only when non-empty), GET always including the two booleans, DELETE
  204/404 and the documented 409, the schema's required and allowed members, the name and image patterns, the reserved
  names, the warning texts, and the `admin:volumes` rule. Anything the fake simplifies (it does not validate `exec`,
  `volumes` details, `uses` or credentials against a catalog) is listed as "not simulated".
- The control table in `control.rs` and the README of the fake gain the rows; the crate doc comment lists `/admin/registry/tools*`.

## 8. Tests

### 8.1 Node unit tests (`e2e/unit/tools-diff.test.js`, `npm run unit`)

- Semantic diff: member order and whitespace never produce a change (same JSON, shuffled keys at several levels, array order
  does count); each sensitive field changed alone is listed with old and new canonical JSON; every other field is listed by
  name and kind; absent and `false` for `requires_approval` and `parallel_safe` are equal; added and removed members;
  nested change inside `exec`, `volumes`, `uses`; a no-change case reports `changed: false`.
- Create listing: every set sensitive field is listed with its new value; `requires_approval` is listed even when absent; other
  fields listed as "added"; an empty skeleton.
- `imageLooksPinned`: accepts `repo@sha256:<64 hex>`, `registry.local:5000/team/img@sha256:<64 hex>`, `ghcr.io/o/i:tag@sha256:<64 hex>`;
  rejects a tag alone, 63 and 65 hex, uppercase hex, whitespace anywhere, a missing repository part, trailing text, empty.
- Name advisory: pattern, 64-character bound, reserved prefixes.
- `canonicalJson` sorts keys at every level; display text for control and bidi characters goes through `escapeInvisible`.
- `toolsLinkId` and the `login.js` regex agree over the corpus (the existing sync test, extended).

### 8.2 Rust unit and integration

Unit (`tools.rs`, `checks.rs`): `etag_of` known vectors (empty input `e3b0c442...`, `abc` `ba7816bf...`) and lowercase
hex; `decide` over the whole 5-row table; name validation (valid, empty, 65 characters, uppercase, hyphen, dot, slash,
percent-encoded, NUL); list query validation (limit 0, 1, 200, 201, text, repeated; cursor empty, 512, 513, bad characters;
unknown keys dropped); warnings sanitising (non-strings dropped, 20 cap, 500-character clip); the request-origin tests in
`checks.rs` add `PUT` and `DELETE` on `/api/tools/x` with the missing, `null`, wrong, cross-site and duplicate headers.

Integration (`crates/kc-approval-ui/tests/tools.rs`, in-process against `kca-fake`, through the real router):
- list paging: `limit` and `cursor` reach upstream; `limit` 0, 201 and a bad cursor are 400 with no upstream request
  (`tools_stats` flat); unknown keys dropped; two pages cover all tools with no duplicate;
- get: `{manifest, etag}`; the etag equals SHA-256 of the fake's GET bytes (computed in the test); unchanged tool, same etag;
  404 passthrough; invalid name gives 404 `not_found` and no upstream request;
- create: `etag: null` gives 201 and `{manifest, etag, warnings}`; creating an existing name gives 409 `exists` and no PUT
  (`tools_stats.puts` flat);
- edit: a matching etag gives 200 and a new etag; mutating the tool behind the BFF's back (`tools_mutate`) gives 409
  `edit_conflict` and no PUT; removing it (`tools_remove`) gives 409 `gone`; an absent `etag` member is 400;
- warnings: a manifest with `requires_approval` and `parallel_safe` both true returns core's warning text in `warnings` and
  not in `manifest`;
- name mismatch: URL name different from `manifest.name` gives 400 `name_mismatch` and no upstream request; a body without a
  name too;
- core's 400 (bad image, unknown member, reserved name) is passed through with `message` and `field`;
- delete: matching etag 204 with an empty body, a following GET 404; mismatched etag 409 `edit_conflict` and the tool still
  exists; deleted behind its back 409 `gone`; the `etag` query missing, repeated or malformed is 400; a tool flagged
  referenced answers 409 with core's message;
- grants: a `read` user lists and gets, and gets 403 on PUT and DELETE (and `stats` shows no write reached the fake); a
  `none` user gets 403 on the list; the bodiless 403 maps to code `upstream_error`;
- limits: a PUT body of about 100 KiB (a long `description`) succeeds, a body of exactly 1 MiB passes the limit layer, 1 MiB
  + 1 is 413; `POST /api/approvals/:id/decision` and `POST /auth/login` with 16 KiB + 1 still 413;
- Origin: `PUT` and `DELETE` on `/api/tools/:name` with no Origin, `null`, a wrong Origin, `Sec-Fetch-Site: cross-site` and
  a duplicated Origin are 403 `origin_mismatch` and no upstream request; the right Origin passes;
- upstream 401: on the list, the compare GET, the PUT itself and the DELETE itself (`fail_next` with `method`), the answer is
  401 `session_expired` and the session is gone (a later `/api/me` is 401);
- follow-up GET failure (`fail_next` `{method: GET, skip: 1}`): the PUT answers 200 with `etag: null` and the manifest;
  a follow-up 401 answers 200 with `etag: null` and ends the session;
- timeouts: with the shortened test timeout, an upstream stall in the PUT gives 408 `request_timeout`;
- log canary: a canary string in a manifest `description`, `args_json_schema` and in the etag never appears in logs over a full
  create, edit, re-pin and delete flow.

### 8.3 Playwright (`e2e/tests/tools.spec.js`, project `fake`; `playwright.config.js` `testMatch` gains the file)

Each test starts its own fake and UI; users are added with `tools_grant`.
- Tab hidden for a `none` user (no tab in the DOM flow, rotation skips it, `#tools` deep link lands on Pending with the
  notice); visible for `read` and `admin`; the keyboard rotation covers four tabs when visible and three when hidden.
- Retry state: `fail_next` on the list path for the probe leaves the tab visible; opening it shows "Tools are unavailable
  right now." and "Try again" recovers.
- List with more than one page: rows show name, repository, the first 12 hex, the right badges; "Load more" appends the
  rest and then disappears; a seeded name over 64 characters or malformed image is rendered inert ("name not manageable
  here", full malformed image shown).
- Re-pin: from a list row, the form, the advisory warning for a tag-only value (Review still enabled), a valid digest, the
  review shows image old and new, Save is disabled until the box is ticked, then Saved and the detail shows the new
  image; going Back and editing resets the box.
- JSON edit: change `timeout_seconds` (listed by name, no values) and `requires_approval` (listed old and new); reorder keys
  only (review says "No changes to save." and Save is disabled); a core 400 (a bad image through the editor) shows inline
  with its field and keeps the draft; a duplicate key and invalid JSON are refused inline with no request.
- Create: skeleton shown; a filled manifest with credentials and exec lists every set sensitive field in the review;
  creating an existing name shows the `exists` banner and "Open it"; reserved name advisory then core's 400.
- Conflict: `tools_mutate` after opening, then Save: banner, "Reload latest" shows the new manifest, and the draft is in
  "Your draft".
- Gone: `tools_remove` after opening, then Save: banner, "Recreate it" opens create mode with the draft and a create review.
- Delete: the confirm button stays disabled until the exact name is typed; delete works and the list no longer has the tool;
  a conflict (`tools_mutate` first) shows the conflict copy; a referenced tool (`tools_set_referenced`) shows core's message.
- Read-only: a `read` user sees the controls; Save shows core's 403 message; with `set_bare_403` it shows "You can view
  tools but not change them.".
- Warnings: a save with both booleans true shows the warning under "kubeclaw warnings".
- 413: a draft over 1 MiB shows "Manifest too large (max 1 MiB)".
- Hostile content: a seeded tool whose name, image, description and warning text contain script tags and bidi characters
  stays inert (rendered as text, escapes visible); a CSP `securitypolicyviolation` listener and console-error collection
  show zero violations across the spec.
- Mobile width without horizontal page scroll; the pretty JSON region is keyboard focusable.

### 8.4 Real-cluster smoke

`deploy/e2e-cluster/smoke.sh` gains a tools scenario after the approval scenario (before the logout-revocation check), driven
through the UI's own BFF with `curl` and a cookie jar (login at `/auth/login`, requests carry `Origin: $UI_ORIGIN`), so
the real chain browser-API, BFF and coordinator is exercised. It needs no core feature beyond the registry, so it runs on
every core the smoke already supports. Steps, each asserted with the script's `die`/`log` helpers:
1. an admin (the seeded `approval-admin`, which holds the grants) signs in through the UI;
2. creates a throwaway tool `kca_smoke_<random>` with a digest-pinned image (`registry.invalid/kca-smoke@sha256:` plus the
   SHA-256 of the string `kca-smoke`): `PUT` with `etag: null` answers 201;
3. `GET /api/tools/<name>` returns the manifest and etag E1; **round trip:** `PUT` of that same manifest with E1 answers 200
   and a following GET returns the same etag E1 (so the BFF's re-serialisation and core's deterministic form agree);
4. re-pin: `PUT` with the image changed to another digest and E1 answers 200; GET shows the new image and a new etag; a
   `PUT` with the stale E1 answers 409 `edit_conflict`;
5. a second fixture user with only `admin:tools` read (created the way the smoke creates its fixture user, the grant inserted
   as core's test helper `grant` does, through the script's `psql_scalar`; the plan reads that helper) signs in through the
   UI: `GET /api/tools` answers 200 and the throwaway tool is listed; `PUT` of the same manifest answers 403;
6. `DELETE /api/tools/<name>?etag=<current>` answers 204; `GET /api/tools/<name>` answers 404;
7. the cleanup trap deletes the throwaway tool and the read-only fixture user's grant if the scenario died early (through
   the admin API with the admin token the script already holds).
The scenario skips with a message when the profile's coordinator answers 404 for `/admin/registry/tools` without a token
(a core without the registry), as the activity part does for its hub. The header comment of `smoke.sh`, its "WARNING"
paragraph and README's smoke section list the new rows it writes and removes.

## 9. Documentation and release notes

- `README.md`: a "Tools tab" section: what it manages (the tool registry: image digests and manifests, tools only), that
  authorization is core's (`admin:tools` read to see, admin to write, `admin:volumes` for widened volumes), that a user
  without read access does not see the tab, that **read-only users still see the edit controls** and get core's 403 on save;
  that Re-pin image is the structured action, the JSON editor is the secondary one, and **a structured full-manifest form is
  deliberately not provided**; the review step and acknowledgement; the etag and its **residual race** (a change by another
  writer in the instant between the BFF's check and its write is overwritten, core has no conditional write, and the etag
  returned after a save may reflect another writer's save); image digests are advisory-checked only (no tag resolution, no
  pull check); the 1 MiB limit on manifests; the list page size (50); names over 64 characters are listed but not manageable;
  kubeclaw logs admin writes against the signing-in account. Browser API table rows for the four routes and the error codes
  (`invalid_limit`, `invalid_cursor`, `name_mismatch`, `edit_conflict`, `gone`, `exists`). Limits: body limits (16 KiB
  everywhere, 1 MiB for one route). Tests section: the new unit and Playwright files, the smoke scenario and its writes.
- `CHANGELOG.md` (Unreleased): "Tools tab: list, view, re-pin image, edit manifest (JSON), create and delete tools through
  kubeclaw's admin registry with the user's own grants, a reviewed save with a semantic diff, an etag-based lost-update
  check, BFF routes `/api/tools*` (1 MiB body limit on the write route only), `kca-fake` registry endpoints and controls."

## 10. Files

New: `crates/kc-approval-ui/src/tools.rs`; `crates/kc-approval-ui/ui/tools-diff.js`, `tools.js`;
`crates/kc-approval-ui/tests/tools.rs`; `crates/kca-fake/src/tools.rs`; `e2e/unit/tools-diff.test.js`;
`e2e/tests/tools.spec.js`.
Changed: `crates/kc-approval-ui/src/http.rs` (`TOOLS_BODY_LIMIT`, `build` signature and layering, `include_str!`, routes,
self-checks), `lib.rs` (module), `upstream.rs` (`put_json`, `delete`), `checks.rs` (tests), `ui/index.html`, `ui/app.js`
(`VIEWS`, visible-tab rotation, hash routes, probe call), `ui/login.js` (regex), `ui/render.js` (`toolsLinkId`),
`ui/style.css`, `crates/kca-fake/src/{lib.rs,admin.rs,control.rs,state.rs}` (module, routes, grants, `fail_next` members,
controls), `e2e/playwright.config.js`, `e2e/unit/render.test.js` (sync test), `deploy/e2e-cluster/smoke.sh`, `README.md`,
`CHANGELOG.md`. `e2e/tests/stack.js` needs no change (`stack.control(path, body)` already reaches every control).
`sha2` is already a dependency of `kc-approval-ui`.

## 11. Decision log

Approved decisions (binding; recorded so the spec's reasons are visible):

| Id | Question | Chosen | Why | Confidence |
|---|---|---|---|---|
| D1 | Scope | tools only | capabilities, sandboxes and channel types come later on the same pattern | high |
| D2 | Operations | list (paged), detail, create, edit, re-pin, delete | the registry's whole tool surface | high |
| D3 | Editor | structured re-pin primary, raw JSON secondary, no structured full form | the image is the common change; a full form is a lot of surface for rare edits | high |
| D4 | Authorization | core's, with the user's token; 403 on a probe hides the tab; read-only users see controls | no UI-side permission model to drift from core | high |
| D5 | Concurrency | BFF etag = SHA-256 of core's GET bytes; compare, then write; follow-up GET for the new etag; residual race documented | core has no conditional writes | medium |
| D6 | Review before every save | semantic diff, sensitive fields in full, acknowledgement | a write here changes what runs with credentials | high |
| D7 | Delete | type the name, etag guard | irreversible | high |
| D8 | Image check | advisory client check with core's pattern, core authoritative, no tag resolution | no network lookups, no false confidence | high |
| D9 | CSRF | existing non-GET Origin rule, tests for PUT and DELETE | the rule already covers them | high |
| D10 | Body | 1 MiB on the tool write route only | manifests with schemas exceed 16 KiB; everything else keeps 16 KiB | high |
| D11 | Pagination input | only `limit` (1..=200) and `cursor` (opaque, 512, URL-safe) | nothing else reaches upstream | high |
| D12 | Name in URL | `^[a-z0-9_]+$`, at most 64, else 404 | validated before any upstream call | high |
| D13 | 401, logs, warnings | 401 ends the session; no bodies logged; core's `warnings` shown after save | as elsewhere | high |
| D14 | List and detail content | rows: name, repository plus 12 hex, badges; detail: pretty JSON as DOM text | enough to decide without opening each | medium |
| D15 | Tests | node unit, Rust unit and integration, fake Playwright, real smoke | the repo's levels | high |
| D16 | Core | no changes | everything needed exists | high |

### Spec choices

Where the decisions left a detail open, the spec chose the option closest to the existing code:

- **S1 Codes.** BFF-originated codes are `edit_conflict` (changed), `gone` (deleted meanwhile; also the delete guard) and `exists`
  (create over an existing name), all 409, plus `invalid_limit` and `invalid_cursor` (core's own code names, 400 with `field`),
  `name_mismatch` and `bad_request` (400). The error envelope is the existing one.
- **S2 Strict shapes.** The PUT body must carry the `etag` member (null for create); a missing member is a 400, so a create
  can never happen by omission. Etags are 64 lowercase hex everywhere; malformed ones are 400, never compared.
- **S3 Probe.** `GET /api/tools?limit=1`, result discarded; the list is fetched when the panel is shown. A transient failure
  never hides the tab.
- **S4 Page size.** The UI asks for 50 per page; the BFF sends no default `limit` when none is given. The BFF cap is 200
  (core's is 500) to stay far below the 4 MiB upstream read cap.
- **S5 Routes.** `#tools` and `#tool=<name>` only. Editors, review and delete are not routed (a reload drops the draft, and
  the editor says so); "Re-pin image" on a list row opens the detail with an in-memory intent. Deep links across login use the
  existing `sessionStorage` mechanism and one regex extension.
- **S6 Diff details.** `requires_approval` and `parallel_safe` absent equal `false`; comparison per top-level member;
  values canonical-JSON with sorted keys and never truncated; non-sensitive changes are named without values; a create
  always shows `requires_approval`, even when unset.
- **S7 Editor rules.** Duplicate member names at any depth are refused (using `rawParse`, which keeps duplicates, because
  `JSON.parse` silently keeps the last one); renaming in edit mode is refused in the client with `name_mismatch` as the
  authoritative server rule; the skeleton holds the schema's seven required members with `timeout_seconds` 60.
- **S8 Name bound.** Core bounds tool names by pattern only; the BFF's 64 is a safety bound taken from core's model tool-name
  limit. A stored name above it, or not matching the pattern, is listed but not manageable.
- **S9 Follow-up GET.** A failed, non-200 or 401 follow-up GET yields `etag: null` and the PUT's success; a 401 there also ends
  the session. The follow-up is not compared with the PUT's response (the residual race is documented, not narrowed).
- **S10 Warnings.** Sanitised by the BFF: strings only, at most 20, each at most 500 characters.
- **S11 Conflict handling.** On `edit_conflict` the draft is kept in a collapsed read-only "Your draft" and the page reloads
  the latest manifest; on `gone` "Recreate it" re-enters create mode with the draft and a full create review.
- **S12 403 copy.** Core's message is shown unless the code is `upstream_error` (a bodiless 403), which uses "You can view
  tools but not change them."; `origin_mismatch` has its own text.
- **S13 Unknown outcome.** A BFF 408, a network error or an unparsable PUT success reads "may or may not have been saved;
  reload to check", because the sequence has up to three upstream calls inside the 30 s request timeout.
- **S14 Body-limit layout.** `build` takes a second router (`wide`) with its own layer; `GET /api/tools/:name` joins the 16
  KiB group, with a stated fallback if axum rejects the shared path.
- **S15 kca-fake.** Default `tools_grant` is `none` so existing specs and their tab counts are unchanged; `fail_next` gains
  `method` and `skip` rather than a tools-only control; extra controls `tools_seed`, `tools_mutate`, `tools_remove`,
  `tools_set_referenced`, `set_bare_403`, `tools_stats`; the 409-while-referenced behaviour is simulated from core's
  documentation (the handler's code path was not found in core, so the contract note marks it "documented, unverified").
- **S16 Smoke transport.** The tools scenario uses `curl` through the UI's BFF (login, Origin header, cookie jar), not a
  browser, and a deterministic throwaway image digest; the read-only user's grant is created with the helper core's own tests
  use, found by the plan.
- **S17 Review wording.** The review step states the residual race in one sentence beside Save; "Back" keeps the draft and
  unticks the acknowledgement.

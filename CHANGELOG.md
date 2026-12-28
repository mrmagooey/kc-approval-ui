# Changelog

## Unreleased / 0.1.0

- A **Notices** tab: every signed-in user lists the capabilities they allowed to message them (capability, the channel instance and conversation the notices arrive in, when granted and when it ends, with a "soon" marker within 7 days) and turns one or all of them off, after a confirmation in the page. Browser routes `GET /api/notice-grants`, `DELETE /api/notice-grants/:capability` and `DELETE /api/notice-grants` over core's notice grants API with the user's own session; the capability segment is lower-cased (ASCII only) and checked before any request (`400 invalid_capability` with `field`), a delete answers `204` with no body whether or not a row existed, no query or body is forwarded, and the same-origin check covers both deletes. `GET /api/me` gains no flag: the tab is shown for everyone, and a core that does not serve the routes (`404` or `405` on the first read) makes the page say "This coordinator does not serve notice grants. Upgrade kubeclaw-core." The page cannot turn a notice on (that is a chat command), never polls (it reads when shown, after a delete and on Refresh), and sets every server string as text only, sanitised and clamped at 128 characters. `kca-fake` serves the three routes with core's rules and gains the controls `notice_grants_seed`, `notice_grants_stats`, `notice_grants_fail` (`route` `delete` or `list`) and `notice_grants_mint_key`. New files: `notices-format.js`, `notices.js`, `e2e/unit/notices-format.test.js`, `e2e/tests/notices.spec.js`, and one read-only step in `deploy/e2e-cluster/smoke.sh`. Design: `docs/specs/2026-12-28-notices-tab-design.md`.

- A read-only **Tasks** tab: the list of background tasks (capability tasks by default, newest first, 50 per page, at most 500 rows kept, filters for status, source, capability and user kept in the URL fragment) and one task's detail at `#task=<id>` with its parent link, progress note and children. Core's grants decide: `admin:tasks` read for the tab and `admin:agent_runs` read as well for the children (`GET /api/me` gains `can_read_tasks` and `can_read_agent_runs`; without a permission list one `GET /api/tasks?limit=1` decides). A stored-running task past its deadline by the browser's clock is marked overdue (approximate), a row whose `conversation_ref` is `erased:principal` is labelled erased and shows no user or text, and a key core omits reads "withheld by core". Every server string is set as text only, with control and bidirectional characters replaced by U+FFFD and then clamped, and `result_content` never reaches the browser. The page polls only while the tab is selected and the document is visible (list every 10 s, an open task every 5 s, 60 s with "live updates paused" after three failures in a row). It needs a core whose `GET /admin/tasks` takes the `capability` and `source` filters; against an older one the page shows core's `unknown_parameter` message and source "any" still lists. New files: `sanitize.js`, `tasks-format.js`, `tasks-merge.js`, `poll-policy.js` and `tasks.js`, the Node unit tests of the first four and of the query helpers, `e2e/tests/tasks.spec.js`, and one read-only step in `deploy/e2e-cluster/smoke.sh`. Design: `docs/specs/2026-12-27-tasks-tab-design.md`.

- Approval cards name the capability that started a background run: core adds `started_via` and `parent_task` to every approval view, and the card shows "Started by" and "Parent task" rows while history rows (own and delegated) say "started by capability <name>". Both values are capability-chosen and shown as escaped text. `kca-fake` emits both (null by default; `omit_attribution: true` leaves them out, like an older core). Nothing is rendered when the fields are missing.

- Approval cards name the calling capability for tool calls made through the gateway (`source.kind` `gateway`: "capability X, called by capability:Y").

- Core's cycle E (kubeclaw-core `api/cycle-e`, main 64030176, `docs/ADMIN-API.md` "Streams"): every SSE stream speaks one protocol and two paths and
  some event names were renamed with no alias, so a UI built from this needs that core. Old -> new:
  - Core paths the BFF calls: `/v1/approvals/events` -> `/v1/approval-events`; `/v1/delegated/approvals/events` -> `/v1/delegated/approval-events`.
  - Browser-facing path: `GET /api/delegated/approvals/events` -> `GET /api/delegated/approval-events` (the only browser path that changed; `/api/events` and `/api/activity/events` keep theirs).
  - Events and reasons: the activity stream's `approval.pending` -> `approval.created` and `dropped` -> `turn.dropped` (the UI's board, list and station map follow; the notices `turn.dropped` and `turn.evicted` now carry an `id`); reset reasons `malformed` -> `unknown_id` and `epoch` -> `restart`, and `reset` always has a `reason`.
  - Protocol: the first frame is `snapshot`; every data frame (the snapshot too) has `id: <epoch>-<seq>`; `Last-Event-ID` resumes; when the server cannot resume (or the consumer lagged) it sends `reset {reason}` then `snapshot` and the stream STAYS OPEN (the approvals streams used to send `reset {}` and close); `session_expired {}` precedes a close for an ended credential; `429 too_many_streams` has `Retry-After`.
  - BFF owner hub (`hub.rs`): remembers the last upstream event id and reopens the stream with `Last-Event-ID` (a dropped connection resumes; a fresh stream is opened after polling); an upstream `reset` is forwarded to the tabs with its reason and the snapshot after it replaces the list, with no teardown; an upstream `session_expired` ends the session like a 401; the 429 polling fallback is unchanged. Toward the tabs the hub now speaks the same protocol: ids (`<hub epoch>-<seq>`, snapshots carry the position they reflect), a ring of the last 1024 events (`HubConfig.ring_cap`) for `Last-Event-ID` resume, `reset {reason}` plus snapshot when it cannot resume (`unknown_id`, `restart` for another hub, `expired`), and a tab whose queue overflows (`tab_queue`) is sent `reset {"reason": "lagged"}` and a fresh snapshot instead of being closed. The hub no longer announces `reset {}` on every upstream reconnect.
  - Core's later cycle E changes: the activity events `approval.created` and `approval.resolved` (stream and `GET /api/activity/turns/:turn_id`) nest the approval as a restricted view, `approval: {id? (owner only), tool, status, expires_at, parked | resolution}`, and the top-level `tool`, `expires_at`, `parked`, `status`, `resolution`, `approval_id` are gone; the board reads them from `approval` (the card link uses `approval.id`) and the fake projects the same way. A delegated reconnect that would replay more than 256 events is answered `reset expired` + snapshot (the fake does it; the generic reset path handles it). A client that does not read for 60 s is disconnected and streams close on shutdown without `session_expired`: both are an ordinary drop (hub: reconnect with `Last-Event-ID`; relays end, the browser reconnects itself). Upstream ids are opaque to the BFF (`[A-Za-z0-9-]`, 64 bytes at most; `run-<epoch>-<n>` would pass); only the hub parses its own `<epoch>-<seq>`.
  - Relays (`/api/activity/events`, `/api/delegated/approval-events`): forward `Last-Event-ID` (the delegated relay did not), keep core's `id` on every data frame (snapshot, `turn.dropped`, `turn.evicted` included) and none on `reset` and `session_expired`.
  - UI: one stream client, `stream.js` (`KCAStream`), used by the Pending, Acting for others and Activity pages: `snapshot` replaces, `reset` (any reason) waits for the snapshot on the same stream with no reconnect and no re-list, `session_expired` goes to sign-in, the browser's own reconnect carries `Last-Event-ID`. Removed with it: the re-list loop (`makeRelister`, `listAll`, the "failed re-list" path) and the per-page probe copies. `relist.js` keeps only `planApply`.
  - `kca-fake` implements the protocol as core does (`approval_stream.rs`: a journal of the last 1024 approval events with an epoch, ids, resume, `reset {reason}` + `snapshot` with the stream staying open, `session_expired` at the next keepalive, `429` with `Retry-After: 5`) on the renamed routes. New controls: `emit_reset {reason?}` (now keeps streams open), `activity_emit_reset {reason?}`, `approvals_drop_streams`, `activity_drop_streams`, `approvals_set_epoch`, `approvals_set_buffer {max}`, `approvals_journal`, `expire_tokens {username}`. The activity fake's snapshot and notices carry ids.
  - Tests: fake contract and activity tests, BFF hub/relay tests (resume, reset, lag, restart, session end), `stream.test.js`, and Playwright cases on the approvals, delegated and activity pages: a forced upstream reset updates the page with one EventSource and no re-list, a dropped connection resumes with `Last-Event-ID` with no duplicate frames, `session_expired` goes to sign-in.

- Core's cycle D (kubeclaw-core `api/cycle-d`, main bf088f2e, `docs/ADMIN-API.md`, `CHANGELOG.md` 0.1.0 "API"): keys, filters and some shapes were
  renamed with no alias, so a UI built from this needs that core. The browser-facing API uses the backend's names, nothing is
  translated in between:
  - Approvals (owner and delegated routes, both streams): `state` -> `status` on the object, in the list filter (`?status=`, code
    `invalid_status`) and in the `409 not_pending` body (the BFF's error body carries `status` too); `decided_by` is
    `{id, username, integration}` or `null`; instants are `YYYY-MM-DDTHH:MM:SS.mmmZ`.
  - Activity: a turn summary has `id` (was `turn_id`), `status` (was `state`) and a `user` reference (was `owner`); the list is
    `{epoch, items, next_cursor}` with `limit` 1 to 500 (default 100) and `cursor`, which the BFF forwards and the page follows
    (`fetchPages`, at most 10 pages); `approval.resolved` events carry `status`. SSE frames keep `turn_id` for their turn. The
    board's own entry field `state` (the decision word shown in the feed) keeps its name: it is not a wire key.
  - Tools: `DELETE` of a tool that is gone is `204` (the BFF already checked the etag first, so its `409 gone` is unchanged); `PUT`
    `201`/`200` and the paging (`limit`/`cursor`) are as before.
  - `kca-fake` mirrors all of it (`status`, `integration` on `decided_by` which is always present, ms instants, `invalid_status`,
    activity cursor paging by core's list order, `user` on turns, repeatable tool delete, `/control/add_user` answers `{id,
    username}`). Its other `/control/*` inputs keep their names (`/control/resolve {state}`).
  - Tests: approval and activity fixtures, the unit tests, the cluster fixture's run helpers (`terminal` and `kind` instead of a status list).

- Core's session API (kubeclaw-core `api/cycle-c`, main b92514a7, `docs/ADMIN-API.md` "Session"): the routes moved with no alias. Login is
  `POST /v1/session` (`201 {token, session}`; a failed login is still a bodiless 401, throttling a 429 with `Retry-After`),
  whoami is `GET /v1/session` and logout `DELETE /v1/session`, so a UI built from this needs that core (an older core answers
  404 and sign-in fails; there is no compatibility mode). The BFF now takes the session object that comes with the login (and asks `GET /v1/session` only when
  it is missing) and uses it instead of probing:
  - the session lasts until the object's `expires_at` (the one-hour constant is only the fallback when it is absent or
    unreadable); the cookie's `Max-Age` follows the same moment;
  - `GET /api/me` also serves `is_operator`, `can_read_tools`, `can_edit_tools` (computed in the BFF from the object's
    `permissions` by core's own matching rule for `admin:` resources: the kind must be equal, the name `*` or equal, `admin` implies
    `read`; the raw list is not sent), the boolean `features` and `version`. A value the object did not state is `null`;
  - the Tools tab shows from `can_read_tools` with no request (the old `GET /api/tools?limit=1` probe remains only as the fallback
    for a `null`); the "Acting for others" tab hides on `features.delegated_access === false` (its two-route 404 probe is gone);
    the Activity tab shows its "off" notice on `features.activity === false` without any request.
  `kca-fake` mirrors the routes and the object (grants as `/control/set_permissions` or `add_user.permissions`, `/control/set_features`,
  `/control/session_shape` for a thinner object) and its tools routes check grants by core's rule. The old paths answer 404 there too.

- Core's error and strictness changes (kubeclaw-core `api/cycle-b`, main fccf3c26, `docs/ADMIN-API.md` "Errors"): every error is one JSON envelope
  (`code`, `message`, `field?`), unknown query parameters and body fields are refused on every route, and generic codes became
  specific ones. The BFF needed no change (it forwards only the keys core accepts and passes `code`/`message`/`field` through);
  what shows in the UI: in the Tools editor an unknown manifest property is `unknown_field` (shown as "kubeclaw does not accept the
  property "limits.zzz". Remove it from the manifest and save again."), any other manifest failure is `invalid_manifest` (core's
  message, plus "(field: path)" when core names the member; `bad_request` is gone), a body that names another tool is
  `name_mismatch`. `kca-fake` mirrors this: `unknown_parameter`/`duplicate_parameter`/`invalid_<name>` (e.g. `limit=abc` is
  `invalid_limit`, not `invalid_query`) on every route, `unknown_field`/`missing_field` for login and decision bodies, tools
  `invalid_manifest`/`unknown_field`/`name_mismatch`, and JSON `not_found` / `method_not_allowed` (with `Allow`) for unknown paths and
  wrong methods. Needs a kubeclaw-core with these changes for the fake and the real backend to agree; an older core still works
  (the UI reads only `code`, `message` and `field`).
- Acting for others tab (needs kubeclaw-core with delegated access, `feat/delegated-access`, main 5c8413fe): the people the signed-in user
  acts for and what each grant allows; their pending approvals live, grouped by person, on the user's own card layout with a
  line saying whose request it is, arguments and Approve/Deny only where core says `can_decide`, otherwise one line saying why
  ("You can see this request but not decide it." / "You need every permission this call uses before you can decide.");
  a short history ("Decided by you"); and a "Who can see you" panel from `/v1/access-grants` (ended grants apart; every page of the
  list is followed). Follows core's API conventions: the list filter is `status` (not `state`), strict query input (the BFF forwards
  only the keys core accepts), `limit`/`cursor` paging on the people and grants lists, grants carry `created_at` (not
  `granted_at`), and the decision body's errors are core's (`unknown_field`, `missing_field`, `invalid_json`, `invalid_content_type`). The tab
  is hidden on a core without the routes. The user's own History says "Approved by <name>" / "Declined by <name>" for a request
  a delegate decided. BFF routes `/api/delegated/*` and `/api/access-grants` (the stream relay of the activity route is
  shared), `kca-fake` delegated-access routes and controls, a real-cluster test in the two-UI suite.
- Tools tab: list, view, re-pin image, edit manifest (JSON), create and delete tools through kubeclaw's admin registry with the user's own grants, a reviewed save with a semantic diff, an etag-based lost-update check, BFF routes `/api/tools*` (1 MiB body limit on the write route only), `kca-fake` registry endpoints and controls.
- Activity tab: a station map and feed of turns from kubeclaw-core's activity hub (needs core with `/v1/activity/*`), BFF
  pass-through routes `/api/activity/*`, lot-map port under MIT (see THIRD_PARTY_NOTICES.md), `kca-fake` activity endpoints.
- Parked approval announcements: a pending card whose request was announced in the conversation (`announced: true`)
  says "Announced in the conversation". History shows how a request was decided (`resolution`): "decided in the channel",
  "decided in the approval UI", "decided by an operator", "expired", "cancelled"; any other value stays "by <value>"
  (escaped). A link `/#approval=<id>` scrolls to and highlights that card; an id that is not listed is fetched once and
  shown if still pending, otherwise "That request was already decided." / "That request was not found.". The fragment
  survives the sign-in redirect (kept in `sessionStorage`). `kca-fake` gains `announced` (on `create_approval` and
  `/control/set_announced`).
- Subagent approvals show the files passed to the run: a `source` of kind `agent` with `attachments`
  (`[{name, mime, size}]`) is labelled "subagent <profile> with N file(s): a, b, c, …" (at most 3 names, the mime when a
  file has no name, all escaped). A missing or malformed `attachments` is ignored, so older cores keep the plain label.
- Subagent approvals: a `source` of kind `agent` (a `run_agent` / `start_agent` call that a guard asked on) is labelled
  "subagent <profile>" (profile escaped; just "subagent" when absent). Unknown kinds keep the generic label.
  `sourceText` moved into `render.js` so it is unit tested.
- Tool-call rationale: shows the model's stated reason (`rationale`, string or null, absent on older cores) on pending
  cards and in history, labelled unverified and escaped like all other server text. A later event without the field keeps
  a reason already shown; an explicit null clears it. `kca-fake` gains an optional `rationale` and `/control/set_rationale`.

First release.

- Backend-for-frontend `kc-approval-ui` (Rust, axum 0.7) with an embedded vanilla-JS UI: pending approvals live, full
  arguments, one-click approve and deny, history with a state filter.
- Local password and OIDC (authorization code with PKCE S256) sign-in against KubeClaw's `/authenticate`; in-memory
  sessions (fixed 1 h, at most 5 per user); a login limiter keyed by client IP and username.
- A per-principal event hub: one upstream SSE per user fanned out to at most 16 tabs, token switching, and a polling
  fallback when KubeClaw answers `429 too_many_streams`.
- Request checks (Origin, Sec-Fetch-Site, Accept), security headers, body and time limits, access logs without query
  strings or secrets.
- `deploy/`: a pinned multi-stage Dockerfile (static musl binary on distroless, non-root), a kustomize base for the
  coordinator's namespace, an optional NetworkPolicy component and an example Ingress.
- `kca-fake`: a contract-faithful fake coordinator admin API and OIDC IdP for tests.
- Fix: a failed periodic stream retry while polling keeps polling instead of going stale in backoff.

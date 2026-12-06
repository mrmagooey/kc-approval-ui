# Changelog

## Unreleased / 0.1.0

- Core's cycle D (kubeclaw-core `api/cycle-d`, `docs/ADMIN-API.md`, `CHANGELOG.md` 0.1.0 "API"): keys, filters and some shapes were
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

- Core's session API (kubeclaw-core `api/cycle-c`, `docs/ADMIN-API.md` "Session"): the routes moved with no alias. Login is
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

- Core's error and strictness changes (kubeclaw-core `api/cycle-b`, `docs/ADMIN-API.md` "Errors"): every error is one JSON envelope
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
- Acting for others tab (needs kubeclaw-core with delegated access, `feat/delegated-access`): the people the signed-in user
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
  coordinator's namespace, an optional NetworkPolicy component, an example Ingress, and opt-in kubeclaw-local scripts.
- `kca-fake`: a contract-faithful fake coordinator admin API and OIDC IdP for tests.
- Fix: a failed periodic stream retry while polling keeps polling instead of going stale in backoff.

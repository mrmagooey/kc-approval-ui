# Browser API and backend compatibility

## Browser API

All routes need a session. `GET /api/me`, `GET /api/approvals?status=&limit=&cursor=`, `GET /api/approvals/:id`,
`POST /api/approvals/:id/decision` and `GET /api/events` (Server-Sent Events, the stream protocol under "Backend compatibility" below: `snapshot` first, then `approval.created` and `approval.resolved`, every frame with an `id`; the snapshot also carries the hub's `mode`, `live` or `polling`; the BFF keeps a ring of the last 1024 events per user so a tab that reconnects with `Last-Event-ID` gets what it missed, and otherwise `reset {reason}` and a `snapshot`; a tab that reads too slowly is sent `reset {"reason": "lagged"}` and a fresh snapshot, never closed); the activity hub passes through at
`GET /api/activity/turns?conversation=&limit=&cursor=` (`{epoch, items, next_cursor}`; the UI follows `next_cursor`), `GET /api/activity/turns/:turn_id` and `GET /api/activity/events?turn=`
(SSE, relayed per tab with core's ids and `Last-Event-ID`: the data events are `turn.*`, `model.*`, `tool.*`, `approval.created`, `approval.resolved`, `run.*`, `task.*`, the notices `turn.dropped` and `turn.evicted`, and `snapshot`; ids must be UUIDs, else 400 `invalid_conversation` or 404 `not_found`). The tool registry is reached through
`GET /api/tools?limit=&cursor=`, `GET /api/tools/:name` (the manifest plus its `etag`), `PUT /api/tools/:name` (body
`{manifest, etag}`; `etag: null` creates, 201; 200 on update) and `DELETE /api/tools/:name?etag=` (204). Their own codes are
`invalid_limit`, `invalid_cursor`, `not_found`, `name_mismatch`, `edit_conflict`, `gone`, `exists` and `bad_request`; a write whose
outcome is unknown is a 502 `upstream_outcome_unknown` ("the change may or may not have been applied"), an ended session a
401 `session_expired`, and an oversize `PUT` body a 413 with an empty body; core's 403 and validation errors pass through.
Upstream statuses (200, 201, 404, 409, 400, 403,
429) pass through (204 only for a delete); error bodies are reduced to `{code, message, status?, field?}` (`status` only on a `409 not_pending`: the approval's status); an unreachable coordinator is a 502
`upstream_unavailable`. `GET /healthz` is unauthenticated and used by the probes.

The Acting for others tab adds `GET /api/delegated/users?limit=&cursor=`, `GET /api/delegated/approvals?user=&status=&limit=&cursor=`,
`GET /api/delegated/approvals/:id`, `POST /api/delegated/approvals/:id/decision` (body `{decision, arguments_sha256}`, as
the own route), `GET /api/delegated/approval-events` (was `/api/delegated/approvals/events`; an event stream relayed per tab with core's ids and `Last-Event-ID`: `snapshot`, `approval.created`,
`approval.resolved`, `reset`, `session_expired`) and `GET /api/access-grants?limit=&cursor=`. Each is core's route of the same
shape, called with the signed-in user's own session; core refuses any other query parameter (`400 unknown_parameter`), so the BFF
forwards only the keys above (`state=` is the old name on every route and is dropped; the filter is `status=`) and none on the single
approval, the stream and the decision. The two lists page by keyset: the page follows `next_cursor` to the end (largest page, 500),
so an older active grant is never missed, and sorts grants itself (active first, newest first). The decision body goes to core
as it came, so its `unknown_field`, `missing_field` and `invalid_body` answers pass through; a body that is not JSON or not sent
as `application/json` is answered here with core's `invalid_json` / `invalid_content_type`. Error bodies carry the same
fields. Core's answers pass through (404 for a person or request you cannot see, 403 `tool_grant_required`, 409
`not_pending`).

The Tasks tab reads core's task admin API through `GET /api/tasks`, `GET /api/tasks/:id` and `GET /api/tasks/:id/tree`, with
the user's own session (core's `admin:tasks` read, and `admin:agent_runs` read as well for the tree). The list forwards only
`status` (`running`, `completed`, `failed`, `cancelled`, `timed_out`), `source` (`capability`, `job`, `agent`), `capability`
(a capability name), `user` (a username; a service principal such as `svc:x` is not one), `limit` (1 to 200, default 50) and
`cursor` (`[A-Za-z0-9_-]{1,512}`); every other key is dropped. A bad value is the BFF's own `400` with the code `invalid_status`,
`invalid_source`, `invalid_capability`, `invalid_user`, `invalid_limit` or `invalid_cursor` and a `field`, before any request to
core. `:id` must be a UUID, else `404 not_found`. Core's answers pass through the error whitelist (`{code, message, field?}`),
so a `403` (a missing grant, including the tree's second grant) and a `400 unknown_parameter` from a core that predates the
`capability` and `source` filters reach the page as core said them. `result_content` is removed from every forwarded body, at
any depth: the page never shows it. `GET /api/me` adds `can_read_tasks` and `can_read_agent_runs` (booleans from the session
object's permissions, `null` when it carried none; the page then probes `GET /api/tasks?limit=1`).

The Notices tab reads and turns off the signed-in user's own capability notices through `GET /api/notice-grants`,
`DELETE /api/notice-grants/:capability` and `DELETE /api/notice-grants`, with the user's session (core answers for that user
only). No query and no body is forwarded. The list is core's page, `{items, next_cursor}`, each item with exactly `capability`,
`channel_instance`, `conversation_ref`, `created_at` and `expires_at`; the page reads the first page. The capability segment is
lower-cased (ASCII only) and checked in the BFF (non-empty parts of lowercase letters and digits joined by single underscores,
at most 61 bytes): anything else is the BFF's own `400 invalid_capability` with `field: capability`, before any request to core,
and core refuses the word `all` with the same code. Both deletes answer `204` with no body and no `Content-Type` whether or not a
row existed (an expired row is removed too); any other success status from core is a `502`. Both are `DELETE`, so the
same-origin check applies to them. Core's errors pass through the usual whitelist (`{code, message, field?}`), a `401` ends the
session, and a core that does not serve the routes answers `404` or `405`, which the page shows as an upgrade message.
`GET /api/me` has no new flag: every signed-in user has a Notices tab.

## Backend compatibility

**Required backend since API cycle E (kubeclaw-core main 64030176 or later): every event stream speaks one protocol and two paths and some event names were renamed, with no alias.** The BFF consumes core's `GET /v1/approval-events` (was `/v1/approvals/events`) and `GET /v1/delegated/approval-events` (was `/v1/delegated/approvals/events`), and the activity stream's `approval.created` (was `approval.pending`) and `turn.dropped` (was `dropped`); a core from before cycle E answers 404 on the new paths and live updates stay unavailable. The protocol (core's `docs/ADMIN-API.md` "Streams") and what the UI does with it: the first frame of a fresh stream is `snapshot`; every data frame carries `id: <epoch>-<seq>`, and a browser that reconnects sends it back as `Last-Event-ID`, so a dropped connection resumes with exactly the events it missed; when the server cannot resume (or a client fell behind) it sends `reset {"reason": "lagged"|"unknown_id"|"expired"|"restart"}` (no id) followed by a fresh `snapshot` on the same stream, which the page applies as a replacement of its list (no re-list request, no new connection); `session_expired {}` precedes the close of a stream whose credential ended and sends the user to sign in; a stream at its cap answers `429 too_many_streams` with `Retry-After`.

**Required backend since API cycle C (kubeclaw-core main b92514a7 or later): the session routes moved and the old ones are gone, with no alias.** The UI logs in with `POST /v1/session` (`201 {token, session}`), reads `GET /v1/session` and logs out with `DELETE /v1/session`; a core that still serves `POST /authenticate`, `GET /admin/whoami` and `POST /admin/logout` does not work with this UI (the sign-in answers "Cannot reach the coordinator"). There is no compatibility mode. Everything else the UI asks of the session object (`permissions`, `features`, `expires_at`) is optional: a member that is missing is treated as unknown, never as a refusal.

**Required backend since API cycle D (kubeclaw-core main bf088f2e or later): keys, filters and shapes were renamed with no alias, and the browser-facing `/api/*` uses the backend's names unchanged (nothing is translated in the BFF).** An approval's lifecycle key is `status` (was `state`; the list filter is `status=`, the code `invalid_status`, and the `409 not_pending` body carries `status`), `decided_by` is `{id, username, integration}` or `null`, a user reference is `{id, username, integration}`, and every instant is `YYYY-MM-DDTHH:MM:SS.mmmZ`. An activity turn summary has `id` (was `turn_id`), `status` (`running` or `ended`; was `state`) and a `user` reference (was the `owner` string), the list answers `{epoch, items, next_cursor}` with `limit` 1 to 500 (default 100) and `cursor`, and `approval.resolved` events carry `status`; the SSE frames keep `turn_id` for the turn they belong to. `DELETE` of a tool that is gone is `204`. A core of cycle C or older shows empty or wrong pages (`status=` is refused there with `400 unknown_parameter`); there is no compatibility mode.

**Unified error envelope and strict input since API cycle B (kubeclaw-core main fccf3c26 or later):** `unknown_field`,
`invalid_manifest`, `name_mismatch`, `unknown_parameter` and `invalid_<name>` (see the [CHANGELOG](../CHANGELOG.md)).
`kca-fake` mirrors that behaviour.

Approval objects (list, single, stream, and the delegated views) pass core's JSON through unchanged, including `started_via` (a string such as `capability:echo`, or `null`) and `parent_task` (`{id, external_id}` or `null`); the UI treats both as optional and untrusted text.

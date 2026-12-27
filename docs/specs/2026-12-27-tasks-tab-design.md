# kc-approval-ui tasks tab design (a "Tasks" tab)

Status: implemented. Date 2026-12-27.
Targets kubeclaw-core's task admin API (`GET /admin/tasks`, `GET /admin/tasks/:id`, `GET /admin/tasks/:id/tree`) with the
`capability` and `source` filters on the list. Everything not restated here (sessions, cookies, request checks, logs, the limiter,
the error envelope, the other tabs) is unchanged and defined in `2026-11-20-approval-ui-design.md`.

## 1. Request

Operators need to see what the platform's background tasks are doing: which capability started which task, whether it is still
running or late, what its progress note says, and which agent runs and tool calls hang under it. Core already serves all of
that to a user with the right grants. The UI adds a read-only tab and nothing else: no cancel, no extend, no result download.

## 2. Authorization

Core decides. `admin:tasks` read allows the list and one task; the tree route also needs `admin:agent_runs` read. The BFF adds no
permission check. `GET /api/me` reports `can_read_tasks` and `can_read_agent_runs` (booleans from the session object's
permissions, `null` when it carries none). The tab is shown when `can_read_tasks` is true and hidden when it is false; when it
is `null` one `GET /api/tasks?limit=1` decides (200 shows the tab, 403 hides it, anything else leaves it shown). A link to
`#tasks` or `#task=<id>` without access lands on Pending with "You do not have access to tasks." A 403 on a later read hides
the tab the way the probe would.

## 3. Browser API

Three read routes, `GET /api/tasks`, `GET /api/tasks/:id` and `GET /api/tasks/:id/tree`, forward a whitelist (`status`,
`source`, `capability`, `user`, `limit` 1 to 200 with default 50, `cursor`). A bad value is the BFF's own `400 invalid_<name>`
with `field`; every other key is dropped; `:id` must be a UUID. Core's errors pass through the usual whitelist, so a 403 and an
old core's `400 unknown_parameter` reach the page unchanged. `result_content` is removed from every forwarded body.

## 4. The list

- **Default.** `source=capability`, newest first, 50 per page. "Load more" follows `next_cursor`. At most 500 rows are kept; at
  500 with more available the page says so and suggests narrower filters.
- **Filters.** Status (core's stored status), source (capability, job, agent, any), capability and user. A change reloads from
  the top and is written into the URL fragment (`#tasks?status=running&capability=scanner`) without a navigation. "Any" sends no
  `source`, the request an older core still answers. The user filter is not offered for a service principal (`svc:...`), which
  is not a username under core's rule, neither as a row action nor as typed text.
- **Markers.** A stored-`running` task whose `deadline_at` is past by the browser's clock carries an overdue marker labelled
  approximate, with a tooltip saying the task's own read already reports it as timed out and the coordinator has not yet recorded
  the end. A row whose `conversation_ref` is `erased:principal` carries an erased label and shows no user, description or
  progress; no other field makes a row erased. A key core omits for a direct tool call reads "withheld by core".
- **Clock.** Relative times and the overdue marker follow the browser clock between reads without a request.

## 5. The detail and the tree

`#task=<id>` shows the task's fields, its parent as a link built from the parent's UUID, the progress note with "written <age>
ago" and a label that the capability wrote it, `description` and `result_preview` in collapsible blocks, and the children from
the tree route in one table (kind, profile, status, run status, created, ended, cancel reason, progress). A child's row links
to its own task. A banner says "Showing the first 256 children." when core truncated the tree. Without `admin:agent_runs` read
(known from `/api/me`, or from the tree's 403) the page says "The children need the agent runs permission." and, in the first
case, does not ask. "No children." for a task with none.

## 6. Untrusted text

All task text is written by someone else. Every node is built with `createElement` and `textContent`; every server string goes
through `sanitize.js` first (control characters, U+007F and the bidirectional override and isolate characters become U+FFFD, one for
one; the line feed survives only in a collapsible block) and is clamped by characters: 200 for progress and cancel reasons, 500
for the description, 1,000 for the result preview, 128 for external ids, capabilities, profiles and names. "Show more" reveals the
rest under the same rules. No link or image is built from server text. The security document has the full table.

## 7. Polling

There is no stream for tasks, so the page polls, bounded: only while the tab is selected and the document is visible
(`visibilitychange`; becoming visible reads at once), page 1 every 10 s merged by `id` (updated in place, new rows on top,
nothing dropped), an open task and its tree every 5 s while the task or a listed child is running. Three consecutive failures
back the interval off to 60 s with "live updates paused"; one success restores it. The manual Refresh reloads the loaded pages
(at most 5) from the top. The admin listener has no concurrency pool, so these bounds are what limits a tab's cost.

## 8. Structure

Four pure modules, each a UMD file testable under `node --test`: `sanitize.js` (`KCASanitize`), `tasks-format.js`
(`KCATasksFormat`), `tasks-merge.js` (`KCATasksMerge`, with the filter, query and fragment helpers as `KCATasksQuery`) and
`poll-policy.js` (`KCAPollPolicy`). `tasks.js` (`KCATasks`) is the page: DOM wiring only, with the same shape as the Tools page
(`init`, `probe`, `loading`, `show`, `hide`) and a generation counter that drops a late answer. `app.js` registers the tab,
routes `#tasks` and `#task=<id>`, runs the probe and keeps a deep link across sign-in.

## 9. Not built

Cancel, extend, a result view, a filter on creation time, root or external id, a live stream, a view of one's own tasks.

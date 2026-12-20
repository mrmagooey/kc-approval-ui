# kc-approval-ui activity view design (programme "activity viewer", cycle C2)

Status: draft for review. Date 2026-11-27.
Targets kubeclaw-core branch `activity` (a separate checkout of it), spec
`docs/specs/2026-11-27-v2-activity.md` sections 5, 6 and 11. That branch is unmerged: this cycle is built and tested
against `kca-fake`, and the real-cluster smoke needs `KCA_CORE_DIR` pointing at that checkout. Structure mirrors
`2026-11-20-approval-ui-design.md`; anything not restated here (sessions, cookies, request checks, logs, limiter) is
unchanged.

## 1. Problem and request

Core's activity hub (C1) exposes what a turn is doing: model calls, tool calls, approvals, subagent runs and background
tasks, as a list of turns, one turn's stored events, and an SSE stream. Nothing presents it to a person. The user asked
for a third tab, "Activity", in kc-approval-ui: a station map in the style of the MIT-licensed `lot-map` (by Aleksei
Volodin) above a feed of rows, English only.

## 2. Goals and non-goals

Goals:
- A signed-in user sees the turns they may see, grouped by conversation, live ones first, updating live.
- A turn view shows a map of where the work is going (stations, spokes, pulses, context ring) above a feed of rows.
- Subagent runs and background tasks are shown honestly, including what the API does not tell us.
- Detail (arguments, results, rationale), when core sends it, is shown behind an expand control with the same
  strictness as the approval card.
- An owner's pending approval links to `#approval=<id>`.
- No new JS dependency, no build step, no inline script or style, CSP unchanged.

Non-goals: thinking; a roster or member UI beyond showing the turns the API returns; translations; a settings UI; any
write action (the tab is read-only); history beyond core's in-memory entries (a restart empties it, shown as the
normal empty state); more than one open turn per tab.

## 3. Architecture

The BFF gains a pass-through module, not a hub: the activity stream is per browser tab (one upstream SSE per tab with
that session's own token), because levels and visibility are per reader (core 6.1) and cannot be shared between users.
A tab of the same user could share, but the permit cost (4 per principal upstream) is spent on the approvals hub
already, so each tab holds at most one activity stream, opened only while the Activity tab is shown.

| Unit | Responsibility |
|---|---|
| `src/activity.rs` (new) | three routes, query whitelists, the per-tab SSE pass-through, error mapping |
| `upstream.rs` | `get_json` reused; `events_raw` reused with a path and an optional `Last-Event-ID` |
| `session.rs` | `subscribe_end` reused to close a stream with the browser session |
| `http.rs` | routes the new files; the self-check tests cover them (7.1) |
| `ui/activity-board.js` | pure reducer: core events to a Board (5.3) |
| `ui/activity-stations.js` | pure kubeclaw station mapping (5.2) |
| `ui/activity-feed.js` | pure row folding and event-to-row text (5.4) |
| `ui/activity-map.js` | builds the SVG with `createElementNS` (5.5) |
| `ui/activity.js` | the tab's DOM wiring, stream and fetch lifecycle, routes |
| `ui/render.js` | gains `activityLinkId(hash)` and a thin `analyzeText(text)` over `rawParse`/`analyzeRaw` |
| `crates/kca-fake` | activity fixtures and control endpoints (7.2) |

All new JS files use the UMD wrapper of `render.js` and `relist.js` (global `KCAActivityBoard` etc., `module.exports`
under node) so `node:test` can require them. Each ported file starts with a header comment: ported from lot-map
(MIT, Copyright Aleksei Volodin), file name, what changed. `THIRD_PARTY_NOTICES.md` at the repo root carries lot-map's
LICENSE text verbatim; the README links it.

Data flow: `fetch` (list or turn) and the SSE both deliver plain JSON; `activity.js` feeds `activity-board.js`
(`reduce(board, event)`), then calls `activity-map.js` (`draw(board, now, opts)` returns an SVG element) and
`activity-feed.js` (`foldRows(board.entries)` then DOM rows). Nothing but `activity.js` touches the DOM except the map
module, which only creates SVG nodes.

## 4. Behaviour (BFF)

### 4.1 Browser API

All routes need a session (401 otherwise, as everywhere). Unknown query keys are dropped, duplicates keep the first.

| Route | Upstream | Notes |
|---|---|---|
| `GET /api/activity/turns?conversation=&limit=` | `GET /v1/activity/turns` | `conversation` must parse as a UUID, else 400 `invalid_conversation` from the BFF; `limit` integer 1..=100, else dropped. Re-encoded, never forwarded raw. |
| `GET /api/activity/turns/:turn_id` | `GET /v1/activity/turns/:turn_id` | `turn_id` must parse as a UUID, else 404 `not_found` without an upstream call. |
| `GET /api/activity/events?turn=` | `GET /v1/activity/events` (SSE) | `turn` must parse as a UUID, else 404 `not_found`. |

Success bodies pass through unchanged (they are core's JSON; the UI treats every string as untrusted). Upstream errors
go through `ApiError::from_upstream` (`{code, message, state?, field?}` whitelist). Statuses that matter: 404
`activity_disabled` (core's hub is off), 404 `not_found`, 400 `invalid_conversation`, 401 (ends the session as today),
403 `session_required`, 429 `too_many_streams`, 502 `upstream_unavailable`. `403 session_required` cannot happen for
a BFF session (it holds a session token, not an API key); it is passed through if it does.

Body of `GET .../turns/:id` is bounded by the existing upstream read cap (`read_capped`); an oversized body is 502
`upstream_error`.

### 4.2 The per-tab stream

`GET /api/activity/events` applies the same checks as `/api/events`: `Accept: text/event-stream` required and
`Sec-Fetch-Site` = `same-origin` when present (single header only); failure is 403. Then:

1. Open the upstream stream with this session's token, with `Last-Event-ID` forwarded only when the browser sent exactly
   one header of at most 64 bytes of `[0-9A-Za-z-]` (core treats anything else as `malformed`; the BFF drops it rather
   than forwarding junk). Upstream status errors before the stream starts are returned as the JSON error with that
   status (so the page learns about 429/404 from the response, see 6.3).
2. Send `: connected` immediately, then relay each upstream event: the event `name` must be in the whitelist
   `turn.started turn.ended model.started model.finished tool.started tool.finished approval.pending approval.resolved
   run.started run.ended task.started task.settled snapshot reset dropped turn.evicted session_expired`; others are
   dropped silently. The `data:` must be valid JSON (single line as core sends it) and at most 1 MiB, else the stream is
   ended (the browser reconnects with its last id and core replays or snapshots). Core's `id:` is forwarded verbatim (after the same 64-byte check; an event with an
   invalid id is relayed without one). `snapshot` and `reset` carry no id, so the browser's last id is never cleared.
3. Core keepalive comments are not relayed; the BFF emits its own `: keepalive` every 15 s (so a stalled upstream is
   visible as no data, and the existing session re-check runs at the same moment).
4. The stream ends when the session ends (`subscribe_end`, same watch the approvals tab stream uses), sending
   `session_expired` first. An upstream 401 (core re-authenticates at each of its keepalives and sends its own
   `session_expired` before closing) also ends this session as for any upstream 401 and sends `session_expired`.
   Upstream EOF or error closes the browser stream without a final event: `EventSource` reconnects by itself with
   `Last-Event-ID`.
5. The route is exempt from the 30 s request timeout exactly like `/api/events`, the body limit is irrelevant (GET), and
   the access log line is written at response start without the query string (the `turn` id is not logged).
6. Headers: `Cache-Control: no-store`, `X-Accel-Buffering: no`, as `/api/events`.

There is no per-principal tab cap in the BFF for this route: core's own caps (64 per process, 4 per principal) are the
limit and arrive as 429.

## 5. Behaviour (UI)

### 5.1 Tab, routes, deep link

- `index.html` gets a third `role="tab"` button `tab-activity` (`data-testid="tab-activity"`) and a
  `role="tabpanel"` section `activity-view`. `showView(name)` in `app.js` accepts `'activity'`, the arrow-key rotation
  covers three tabs, and `activity.js` is told through `KCAActivity.show()` / `hide()`; `hide()` closes the stream and
  cancels timers and polling. The pending count in the tab title is unchanged.
- Hash routes: `#activity` (list) and `#turn=<uuid>` (turn view; UUID in the canonical 36-character form, any case, the
  page lowercases it). `#approval=<id>` keeps its meaning and shows the Pending tab. Selecting a tab sets the hash
  (`#activity`, or clears it for Pending and History as today); `hashchange` drives the view.
- Deep link across login: `app.js` stores `#activity` or `#turn=<uuid>` in `sessionStorage` `kca.deeplink` exactly as it
  does `#approval=`. The accepted fragment is one regex in `login.js`:
  `/^#(?:approval=[A-Za-z0-9_-]{1,128}|activity|turn=[0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12})$/`
  and `render.js` gains `activityLinkId(hash)` returning `{view:'list'}`, `{view:'turn', id}` or null with the same
  accepted set (`deepLinkId` stays as is). The existing sync unit test is extended to compare both regexes over a
  corpus (valid and invalid examples, case, trailing characters, double fragments).
- The approval link from a row is a plain anchor `href="#approval=<id>"` (id validated by `deepLinkId` before the anchor
  is created, otherwise no link).

### 5.2 Station mapping (`activity-stations.js`)

Stations, in ring order starting at the top: `you`, `model`, `memory`, `files`, `shell`, `network`, `agents`, `hooks`
(eight; lot-map has ten). The layout is lot-map's fixed ring with 8 places; no `you-bottom` option, no overrides.
Display names: You, Model, Memory, Files, Shell, Network, Agents, Hooks.

`stationOf(tool)` takes the event's `tool` string (the visible, sanitized name) and tests the rows in order, first
match wins. Builtins are `kubeclaw/<name>` (constants in `coordinator/src/turn/*`, `schedule/*`, `task/tools.rs`,
`secrets/user_services.rs`, `identity_link.rs`); capability tools are `<capability>__<tool>` (the separator is `__`,
`gateway/mcp.rs` `resolve_tool_name`; capability names cannot contain `__`, `admin/validation.rs`).

| # | Tool name | Station | Source |
|---|---|---|---|
| 1 | `kubeclaw/read_attachment`, `kubeclaw/list_attachments`, `kubeclaw/read_message` | files | `turn/attachment_tools.rs`, `turn/read_message.rs` |
| 2 | `kubeclaw/sandbox_exec` | shell | `turn/sandbox.rs` |
| 3 | `kubeclaw/start_agent`, `kubeclaw/run_agent` | agents | `turn/agent/mod.rs` |
| 4 | `kubeclaw/list_tasks`, `kubeclaw/cancel_task`, `kubeclaw/join_tasks`, `kubeclaw/task_result` | agents | `task/tools.rs`, `task/mod.rs` |
| 5 | `kubeclaw/schedule_turn`, `kubeclaw/list_schedules`, `kubeclaw/cancel_schedule` | agents | `schedule/*` |
| 6 | name starts with `rag__` | memory | capability `rag` |
| 7 | anything else, including `kubeclaw/services_list`, `kubeclaw/service_add`, `kubeclaw/service_remove`, `kubeclaw/link_device`, `kubeclaw/unknown_tool`, other `<cap>__<tool>` | network | default |

There are no volume builtins in kubeclaw (managed volumes are reached only through capability tools, which fall under
rows 6 or 7), so Files has only rows 1. Row 5 follows the "agents" reading of delegated work: a schedule is work
delegated to a later turn. Event-driven placement (not by name):

| Event | Station |
|---|---|
| `turn.started`, `turn.ended`, `approval.pending`, `approval.resolved` | you |
| `model.started`, `model.finished` | model |
| `run.started`, `run.ended`, `task.started` with `source: agent` | agents |
| `tool.started`/`tool.finished` | `stationOf(tool)`; a `tool.finished` with `refused_by: "guard"` moves the entry to hooks |
| `task.started` with source `capability` or `job` | `stationOf(tool)` when `tool` is a string, else network |
| any event with `run_id` | its own station, but `from` is `agents` (the pulse leaves the Agents station, as lot-map's subagent calls do) |

The tables are the single source: `activity-stations.js` exports `STATIONS` (id, name, icon path), `stationOf(tool)` and
the pattern table, and a unit test asserts every `kubeclaw/` constant listed above maps as the table says and that an
unknown builtin falls to network.

### 5.3 The reducer (`activity-board.js`)

`reduce(board, event)` is pure: it returns the same object mutated in place only through `apply`, and a test checks
that feeding the same events from a snapshot (GET) and then live gives identical boards. `createBoard(turnSummary)`
and `ingest(board, events)` (sorted by id seq, dedup by id) wrap it. Time comes from `event.at` (ms since epoch), never
from the clock.

State shape (one board per turn):

```
Board = {
  turn: Summary,                    // core 5.2; replaced by turn.started.turn, patched by turn.ended
  lastId: string|null,              // last applied event id, "<epoch>-<seq>"
  entries: Entry[],                 // oldest first, capped at 500 (older dropped, board.trimmed = true)
  counts: {station: n},             // calls started per station
  faults: {station: n},             // err + block entries per station (approval rows excluded)
  agents: string[],                 // run ids of foreground and background runs still running
  runs: {run_id: {profile, mode, status|null}},
  tasks: {task_id: {startedAt, source, tool, station, settled: status|null, settledAt}},
  context: number|undefined,        // 0..100, last model.finished input_tokens / turn.context_window_tokens
  model: string|undefined,          // turn.model
  tokens: {in, out},                // sums from model.finished (rows keep their own)
  dropped: boolean,                 // a `dropped` event arrived: detail was discarded for this turn
  evicted: boolean,                 // turn.evicted arrived
  outcome: string|null, endedAt: number|null,
  parked: boolean                   // last approval.pending had parked: true
}
Entry = {
  id: string,                       // call_id | "m<model_call>" | "a:<approval_id|n>" | "r:<run id>" | "t:<task_id>" | "turn"
  kind: 'turn'|'model'|'tool'|'approval'|'run'|'task',
  station, from: 'core'|'agents'|'inbound',
  tool?: string, label: string,     // label is built from event fields only, escaped at render time
  startedAt: number, endedAt?: number,
  status: 'run'|'ok'|'err'|'block'|'wait'|'open',   // wait: approval pending; open: a task with no settle
  mark?: 'done',
  agentId?: string,                 // run_id of the event, if any
  tokens?: {in: number|null, out: number|null}, // model rows only
  code?: string|null, refusedBy?: string|null,
  approvalId?: string,              // owner only, validated by deepLinkId
  expiresAt?: number, parked?: boolean,
  taskStatus?: string,
  detail?: {rationale, argumentsJson, argumentsTruncated, resultText, resultTruncated}, // only fields present
  detailDropped?: boolean
}
```

Event handling (lot-map semantics kept, kubeclaw fields):

| Event | Effect |
|---|---|
| `turn.started` | `board.turn = turn`; reset faults; entry `turn` at You, `from: inbound`, status ok, label by `turn.kind` ("Message", "Scheduled turn", "Task result", "Subagent run") |
| `model.started` | entry `m<n>` run at Model; `counts.model++` |
| `model.finished` | close entry ok, set `tokens` from fields (null stays null); update `context` = `input_tokens / turn.context_window_tokens * 100` when both are positive |
| `tool.started` | entry by `call_id`, station via 5.2, `from` core (agents when `run_id`), status run, `counts++`; copy detail fields present |
| `tool.finished` | match by `call_id` (create the entry already closed when its start is missing, e.g. trimmed); `ok` true: ok; false: err when `refused_by` null, else block; copy `code`, `refused_by`, detail; guard refusal moves the entry to Hooks (adjust counts); `faults[station]++` for err and block |
| `approval.pending` | entry at You, status wait, `approvalId` when the field is present, `expiresAt`, `parked`; label "Waiting for approval: <tool>" |
| `approval.resolved` | match by `approval_id`, else the oldest waiting entry with the same `tool`; close: `state` approved gives ok, any other state block; no fault count |
| `run.started` | `runs[id]`, `agents.push(id)`, entry at Agents status run, label "<profile> (<mode>)" |
| `run.ended` | remove from `agents`; entry ok for `completed`/`waiting`, block for `cancelled`/`max_iterations`/`context_exhausted`/`timed_out`, err for `failed`; fault count for err and block |
| `task.started` | `tasks[id]`, entry status `open` (never `run`) |
| `task.settled` | `tasks[id].settled`; entry closed: ok for `completed`, err for `failed`/`timed_out`, block for `cancelled`; fault for err and block |
| `turn.ended` | `outcome`, `endedAt`, close every still-`run` model/tool entry of this turn as `block`-free "interrupted" (status ok, label suffix "(no result recorded)", no fault); outcome `completed`: entry at You with `mark: 'done'`; `failed`/`refused`/`timed_out`: err entry at You, fault++; `cancelled`: ok entry "Cancelled" |
| `dropped` | `board.dropped = true`; every entry's `detail` is deleted and `detailDropped = true` |
| `turn.evicted` | `board.evicted = true` |
| `snapshot`, `reset`, `session_expired` | not reducer input; handled by `activity.js` (6.2) |

Unknown `kind` values and unknown fields are ignored (forward compatibility); a missing `call_id` makes the event a
standalone closed entry. Numeric fields are coerced with `Number.isFinite` checks. Duplicates (same event id) are
skipped by `lastId` comparison within one epoch; a different epoch means the caller must replace the board.

### 5.4 Feed (`activity-feed.js`)

`foldRows(entries, max = 16, apart = false)` is lot-map's `foldRows` (newest first; consecutive plain finished entries at
the same station with the same `from` fold into one row with `times`, the sum of durations; running entries are held
past the end, at most half the rows, `+N` for the rest). "Plain" means `status === 'ok'` and no mark, no detail, no
approval link, and no task. `apart` is true in the turn view (calls of two runs never fold together). The turn view
shows 16 rows with a "Show 16 more" button (up to the stored entries); there is no row virtualisation.

Row text (always `textContent`; every server string through `escapeInvisible`, tools clipped to 120 characters with an
ellipsis, `title` attribute not used):

| Entry | Row |
|---|---|
| turn | "<station>: <Message \| Scheduled turn \| Task result \| Subagent run>" |
| model | "Model: <model>  in <n> out <n>" (tokens only here; `n/a` for null; `<model>` from `turn.model`) |
| tool, running | "<Station>: <tool> ..." with a clock glyph |
| tool, ok | "<Station>: <tool>" with the duration |
| tool, err | "<Station>: <tool> failed (<code>)" ("failed" alone when code null) |
| tool, block | "<Station>: <tool> refused by <guard \| policy \| approval>" ("refused" if null) |
| approval, wait | "You: waiting for approval: <tool>"; an owner row with `approvalId` has the link "Review approval" (`href=#approval=<id>`); a non-owner row has no link; with `parked` the row adds "parked: the conversation will continue after the decision" |
| approval, resolved | "You: approval <state>: <tool>" |
| run | "Agents: <profile> (<mode>) <status word>" |
| task, open | "<Station>: task started <age> ago · outcome not reported here" (age is relative, recomputed every 10 s) |
| task, settled | "<Station>: task <completed \| failed \| cancelled \| timed out>" |
| turn end | "You: answer sent" (completed), "You: turn <failed \| refused \| timed out>", "You: turn cancelled" |
| folded | the newest row's text plus "+N" |

Rows with `agentId` are indented and prefixed with the run profile ("<profile> > ..."); `detailDropped` rows show a muted
"detail removed to save memory" in place of the expand control. Duration is `endedAt - startedAt`, shown as ms, s or
min; none for `open`, `wait`, or entries without an end.

Detail expand: a row whose entry has a `detail` with at least one field gets a button "Details"
(`aria-expanded`, `aria-controls`); closed by default, one open at a time per feed (as lot-map). The panel shows, in
order, only what is present:
- "Assistant's stated reason (unverified)": the rationale as text, in the same quoted style as the approval card
  (existing CSS tokens), `textContent`;
- "Arguments": `arguments_json` rendered with the existing `render.js` tree (`analyzeText` over `rawParse`, never
  `JSON.parse` for display), using the existing collapse (4 KiB), depth and node limits; `arguments_truncated: true`
  shows "Arguments were cut at 4 KiB and are not shown." and no tree; an empty string without the flag shows nothing;
- "Result": `result_text` as `textContent` of a `<pre>` (class `activity-result`, `white-space: pre-wrap`, max height
  16em, scrollable, focusable with `role="region"` and a label); `result_truncated` adds "Result was cut at 4 KiB.".

### 5.5 The map (`activity-map.js`)

`draw(board, now, {still}) -> SVGSVGElement`. Ported from lot-map `draw.ts` with these changes: no string-built
markup; every node is made with `document.createElementNS('http://www.w3.org/2000/svg', tag)` and
`setAttribute` with presentation attributes (`cx`, `r`, `d`, `stroke-width`, `opacity`, `transform`, `pathLength`,
`stroke-dasharray`, `font-size`, `text-anchor`); text through `textContent`; SMIL (`animate`, `animateMotion`,
`animateTransform`) elements allowed, with `begin` offsets computed as in lot-map (negative = already in progress).
No `style` attribute and no `style=` anywhere. A helper `el(tag, attrs, children)` is the only constructor.

Colours: elements carry classes (`am-ground`, `am-line`, `am-spoke`, `am-accent`, `am-hot`, `am-red`, `am-ash`,
`am-dim`, `am-bone`, `am-raised`, `am-trail`, `am-fill-*`, `am-stroke-*`) defined in `style.css` with `fill`/`stroke`
from custom properties; the properties have light values on `:root`, dark values in `@media (prefers-color-scheme: dark)`,
following the page's existing tokens (there is no `data-theme` switch in this UI). Colours in SMIL `values` are never
needed (only opacity, `r`, offsets and transforms animate). The palette module is therefore CSS, not JS: `palette.ts`
is ported as a block of custom properties (ground, raised, line, spoke, accent, hot, red, ash, dim, bone, trail), each
checked for 4.5:1 text contrast in both modes by an e2e assertion (computed colours of the labels).

Geometry: lot-map's 460x430 viewBox, ellipse ring, `NODE` 22, `CORE` 40, with 8 stations at `2*pi*i/8`. The SVG has
`viewBox`, `role="img"`, an `aria-label` built from the board ("Activity map: <n> calls, <m> running, <k> faults,
context <p>%") and a `<title>`; width 100% with a max width of 460 px (CSS class). Station labels are SVG `<text>`.

Kept: spokes worn by use (`log2(1+count)/7`), pulses out on start and in on finish (from the core, or from the Agents
station when `agentId`; `inbound` entries come in at You), ripple at the landing station, the `×N` badge for several
running calls at a station, the red fault dot with count (99+) which stays until the next `turn.started` (so per
turn view: for the life of the board), two clock hands for running tool and model calls, the context ring (grey, accent
at 70 %, red at 90 %, percentage above the core), subagent dots circling Agents (one per id in `board.agents`, at most
6), the answer ring at `turn.ended` completed, the route trail (last 7 stations of the main loop, Model and `agentId`
entries left out; 40 s hold then 20 s fade), station glow and cooling, the breathing core.
Dropped: the model switch ring and `switchedAt`, memory's second colour and "hollow pushed" pulses (inbound pulses at You
stay hollow), zoom, terminal and braille output, `contextCost` sums. The core shows the text "KUBECLAW" shrunk like
lot-map's `coreSize` and, below it, `turn.model` shortened (`shortModel` is not ported; the string is shown clipped to
18 characters).
Tasks never light a station: an `open` entry draws nothing and keeps no clock hands (it is not running as far as the API
can say). `wait` entries make You glow in the accent colour with the `wait` ring but no clock hands.

Motion: `still = matchMedia('(prefers-reduced-motion: reduce)').matches`, re-read on its `change` event; it equals
lot-map's `motion: 'reduced'` (no flights, no ripples, no beat; spokes flash by opacity only; the clock hands stay;
subagent dots stand still; the core does not breathe). A static map is rebuilt by `draw` when the board changes, at
most once per 250 ms while events arrive, and once per second while a call is running (the SMIL offsets keep motion
continuous across rebuilds); a finished turn is drawn once.

## 6. Views, states and copy

### 6.1 Turn list (`#activity`)

On show: `GET /api/activity/turns?limit=100`, then open the list stream (no `turn`). Items are grouped by
(`channel_instance`, `conversation_ref`), groups ordered by their newest live turn first, then newest `started_at`;
inside a group live turns first, then by `started_at` descending. A group header shows the channel instance, the
conversation ref (escaped, clipped to 60 characters) and the conversation kind (direct, group, unknown). Each turn row
(a link `href="#turn=<id>"`) shows: state dot (live: pulsing accent unless reduced motion; ended: outcome word), "<kind
word> started <age> ago", model, "<model_calls> model calls · <open_tools> open tools", "<pending_approvals> waiting for
approval" when above 0, "details hidden" when `level` is `status`.

Nesting: a turn with `parent_turn_id` whose parent is in the same list is rendered indented under the parent, after the
parent's own row, and the row says "Subagent <profile>" (from `run`). When the parent is not in the list (not visible to
this viewer, evicted, beyond the 100 limit) the turn is a normal standalone row in its own conversation group and the
parent link is omitted: nothing says that a parent exists. Foreground runs do not appear in the list at all; they are
events inside their turn.

The list reducer (`activity.js`, tiny, on summaries only) updates by events: `turn.started` inserts the summary,
`turn.ended` sets state ended and outcome, `model.finished` increments `model_calls`, `tool.started`/`finished` adjust
`open_tools`, `approval.pending`/`resolved` adjust `pending_approvals`, `turn.evicted` removes. It is a display
approximation; every `snapshot` and a 60 s timer-free re-GET on `reset` replace it.

### 6.2 Turn view (`#turn=<uuid>`)

Order: header (back link "All activity" to `#activity`, conversation line, state, outcome, started time, `level`
note), the map, a "Now" line (as lot-map's `describeNow`: the newest running row or "Idle", plus context % and model),
the feed, then, when children exist, "Background runs" listing child turns (found with
`GET /api/activity/turns?conversation=<conversation_id>` once on open and on `reset`, filtered by `parent_turn_id`
equal to this turn) as links, and, when this turn has `parent_turn_id` and the parent appears in that same list, a link
"Started by <parent kind word>"; otherwise no parent link.

Load sequence (no gap, no duplicate): (1) set the board to "loading"; (2) if the turn may be live, open
`/api/activity/events?turn=<id>` first and buffer its events; (3) `GET /api/activity/turns/:id`; (4) build the board
from `turn` and `events`, then apply buffered events whose id is newer than `lastId` (same epoch; a different epoch
discards the board and refetches once); (5) from then on events are applied directly. A `snapshot` received after
the first (a reconnect past the replay window) or a `reset` makes the page refetch the turn (steps 3 to 4) and replace
the board. An ended turn (`state: "ended"`) opens no stream. Events whose `turn_id` differs from the open turn are
ignored. `dropped` shows the banner "Some detail was removed to save memory." and strips detail; `turn.evicted` shows
"This turn was removed from memory." and closes the stream, keeping what is on screen. When the stream ends with
`session_expired` the page goes to login with the existing banner.

### 6.3 Fixed copy

| Situation | Copy and behaviour |
|---|---|
| Disabled (`404 activity_disabled`) | Panel text "Activity is off on this deployment" (`data-testid=activity-disabled`), no banner, no retry, no stream |
| Empty list | "No recent turns. Turns appear here while they run and are kept in memory for a short while." |
| Turn not found (`404 not_found`) | "That turn was not found. It may have ended and been removed, or you may not be allowed to see it." with a link to `#activity` |
| Bad turn id in the hash | handled as not found without a request |
| Level `status` | note on the turn: "Details are not available for this turn." |
| Loading | "Loading activity..." |
| Stream connecting / live / reconnecting | status chip "connecting", "live", "reconnecting" (the existing chip style), only on the Activity panel |
| `429 too_many_streams` | the page does not open the stream; it polls `GET /api/activity/turns` (list view) or `GET /api/activity/turns/:id` (turn view) every 3 s, applying the response as a fresh board/list, and shows "live updates paused (too many open tabs)"; it retries the stream every 60 s (+-20 %). Polling replaces the board, so animations are rebuilt; a poll of a turn view with an unchanged `lastId` changes nothing |
| `502 upstream_unavailable`, network error | notice "Activity is unavailable right now. Retrying." and a 5 s retry (capped backoff 30 s); no fabricated data |
| `session_expired`, or 401 on a fetch | existing login redirect and banner |
| `detail_dropped` row | "detail removed to save memory" |
| Open task | "task started <age> ago · outcome not reported here" |
| `turn.evicted` | see 6.2 |

The Activity panel has its own `aria-live="polite"` region for these notices; feed rows are not live regions (screen
readers would flood); the "Now" line is `aria-live="off"` with the map labelled as above.

## 7. Security

- CSP is unchanged (`default-src 'self'; ...`): all scripts are `/activity-*.js` files, no inline script, no inline
  style, no `style` attribute created from JS. SMIL and presentation attributes are not governed by `style-src`; colours
  come from CSS classes in `style.css`. No `eval`, no `new Function`, no `innerHTML`, `outerHTML`, `insertAdjacentHTML`,
  `document.write`, and now no `setAttribute('style'` / `setAttribute("style"` in any served JS.
- Every string from the API (tool names, model, labels, rationale, results, profile, conversation ref, channel instance)
  is untrusted: `escapeInvisible` then `textContent`, also for SVG `<text>`. Ids used in `href` or `id` attributes are
  validated first (UUID or `deepLinkId`).
- Arguments use the existing wire-faithful analyzer; results are one `<pre>`; the tab renders nothing as HTML.
- The BFF never forwards unknown query keys, never relays unknown event names, caps one event at 1 MiB, and does not log
  query strings.
- Visibility is core's (levels 6.1): the BFF adds no filter and no cache; `Cache-Control: no-store` on `/api/*`. The tab
  never combines responses of two sessions.
- Resource limits in the page: at most 500 entries per board, at most 100 listed turns, one stream per tab, timers
  cleared on `hide()`.

### 7.1 Self-check tests (`http.rs`)

The static asset list gains `/activity-board.js`, `/activity-stations.js`, `/activity-map.js`, `/activity-feed.js`,
`/activity.js` (all `JS` content type, CSP, nosniff). The banned-pattern list over the JS files gains the five new
files and the two patterns `setAttribute('style'` and `setAttribute("style"`; the HTML check (no `<style`, ` style=`)
already covers `index.html`. Source files use single quotes for `setAttribute` by convention; the check lowercases
nothing, so both quote forms are listed. A new Rust test asserts each of the five files starts with the MIT header
comment when it is a port (board/stations are original and only reference lot-map's types in a comment).

### 7.2 `kca-fake`

Same contract as core 5 and 6, built on the fake's existing principal and token model:
- state: `activity_enabled` (default true), `activity_stream_cap` (default 4 per principal), turns with ordered events
  (`<epoch>-<seq>` ids, epoch fixed per fake start and changeable), per-turn `owner`, `level_by_user`.
- `GET /v1/activity/turns` (`conversation`, `limit`, 400 `invalid_conversation`), `GET /v1/activity/turns/:id`
  (404 `not_found` for invisible and unknown alike), `GET /v1/activity/events?turn=` as SSE: snapshot, or replay when
  `Last-Event-ID` is current-epoch and not older than the buffer; `reset {"reason"}` for epoch/expired/malformed; core
  keepalive; `session_expired` and close on an expired token at keepalive; 429 `too_many_streams` over the cap;
  `activity_disabled` 404 before auth. `approval_id` is present only when the reader is the turn's owner; detail fields
  only at `level: detail`.
- Control endpoints (`POST /control/...`): `activity_create_turn {owner, kind?, channel_instance?, conversation_ref?,
  conversation_id?, parent_turn_id?, run?, level?, window?}` returns `{turn_id}`; `activity_publish {turn_id, event}`
  (kind plus fields, the fake adds `id`, `turn_id`, `at` and updates the summary); `activity_end_turn {turn_id, outcome}`;
  `activity_evict {turn_id}`; `activity_drop {turn_id}` (the `dropped` event); `activity_set_disabled {disabled}`;
  `activity_set_stream_cap {cap}`; `activity_set_epoch {}`; `activity_set_buffer {max}` (to force a snapshot on
  reconnect). `expire_token` (existing) covers expiry. The control table in `control.rs` and the README of the fake gain
  the rows.

## 8. Tests

### 8.1 Node unit tests (`e2e/unit/*.test.js`, `npm run unit`)

- `activity-board.test.js`: every row of 5.3 including tool without start, guard refusal moves to Hooks, approval
  matching with and without `approval_id`, task open then settled, `turn.ended` closing open entries, dedup and epoch
  rules, 500-entry cap, `dropped` stripping detail, context percent, fault counting, GET-then-live equals live-only.
- `activity-stations.test.js`: the 5.2 table row by row (all constants), `rag__x`, `a__b__c`, empty and non-string input,
  a lookalike `kubeclaw/read_attachments`, and that capability names never match builtin rows.
- `activity-feed.test.js`: folding (neighbour rules, `apart`, held running rows, `+N`), row text per 5.4 including
  clipping, escaping of invisible characters, open task wording ("running" never appears), approval link only with a
  valid `approvalId`.
- `deeplink.test.js` (or the extended `render.test.js` case): `login.js` and `render.js` regexes agree on a corpus
  (read from the source files with a regex over the file text as the existing test does).
- `activity-map.test.js`: map structure, see below.

Map structure without jsdom: `activity-map.js` receives the document factory as a parameter (`draw(board, now, opts,
doc = document)`), and the test passes a ~60-line shim (`createElementNS`, `setAttribute`, `appendChild`,
`textContent`, `tagName`, children) kept in `e2e/unit/dom-shim.js`. Why: the structure assertions (eight station groups
with the right text, spoke count and width growth, `×N` badge, fault dot text, context ring dash and class at 69/70/90
percent, subagent dot count, answer ring present only after a completed `turn.ended`, route legs, reduced motion has no
`animateMotion`), and the policy assertions (no `style` attribute is ever set, no element named `foreignObject` or
`script`, every attribute value free of `<`) need only an element tree. jsdom is a new dependency with a heavy tree and
a larger supply-chain surface; real rendering, CSS colours and SMIL timing are covered by Playwright.

### 8.2 Rust integration (`crates/kc-approval-ui/tests/activity.rs`, in-process against `kca-fake`)

Pass-through of each route and status (200, 400 `invalid_conversation`, 404 `not_found`, 404 `activity_disabled`, 429
`too_many_streams`, 502); query whitelist (unknown key dropped, bad `limit` dropped, bad UUID refused without an
upstream request: `stream_requests` stays flat); stream: `: connected`, relayed events and ids, event-name whitelist
(an injected unknown name is dropped), oversized event (over 1 MiB) ends the stream, `Last-Event-ID` forwarded and
replay observed, junk `Last-Event-ID` not forwarded, `snapshot` and `reset` carry no id, no `Accept` gives 403, wrong
`Sec-Fetch-Site` gives 403, logout ends the stream with `session_expired`, an expired token (`expire_token`) gives
`session_expired` and ends the session, no request timeout (a stream held past 30 s with a shortened test timeout via
the existing test hook), one upstream stream per browser stream and none left after the browser disconnects
(`stream_count`), and the log canary test is extended: tool names and arguments from activity events never appear in
logs.

### 8.3 Playwright (`e2e/tests/activity.spec.js`, project `fake`)

Tab appears and keyboard rotation covers three tabs; list grouped with live first; nested background run under its
visible parent and standalone (no parent link) when the parent is hidden; deep link `#turn=<uuid>` through login;
turn view: map draws eight stations, a published `tool.started`/`tool.finished` lights Network, a `rag__query` lights
Memory, `kubeclaw/read_attachment` Files, a guard refusal marks Hooks with a fault count that persists; clock hands
while a call runs; context ring turns amber and red; detail expand (arguments tree, rationale text, result `<pre>`, a
hostile result with script tags and bidi characters stays inert; `arguments_truncated`; `dropped` shows "detail
removed to save memory"); approval row link goes to the Pending card for an owner and has no link for a non-owner;
open task wording; `prefers-reduced-motion: reduce` (emulated media) leaves no `animateMotion`; CSP: a `securitypolicyviolation`
listener and console-error collection show zero violations across the whole spec; polling fallback on 429
(`set_stream_cap 0`: notice text, 3 s polling visible through request counts, recovery after the cap is lifted and the
60 s retry shortened through the D14 timing override, one test); disabled state copy with no error banner; session expiry returns to login; reconnect with replay and with forced
snapshot (`activity_set_buffer`) both end with the same feed; light and dark screenshots compared only structurally
(computed colour contrast), mobile width without horizontal scroll.

### 8.4 Real-cluster smoke

`deploy/e2e-cluster/smoke.sh` gains, inside its existing approval scenario (step 10): requires `KCA_CORE_DIR` at a
checkout containing the activity hub (the script checks that `kubeclaw-coordinator` serves `/v1/activity/turns` without
404 and otherwise skips the activity part with a message, so the older smoke still passes); after the card arrives, the
Playwright `real` project opens `#activity` and asserts the turn row, opens the turn, asserts a tool row for `http_get`
with the approval row and its link, clicks Approve on the Pending tab, and asserts the `http_get` row reaches ok and the
turn ends "answer sent". Operators must build the images from that checkout for this part.

## 9. Documentation and release notes

- `README.md`: a "Activity tab" section (what is shown, levels, `status` versus `detail`, that history is core's memory
  only, `activity_disabled`, the station table, privacy: tool names and, where core allows it, arguments and results are
  visible to the viewer), Browser API table rows, limits (one stream per tab; core's 4-per-principal cap; background
  tasks are not tracked after start), the lot-map credit with a link to `THIRD_PARTY_NOTICES.md`, and the smoke
  prerequisite.
- `CHANGELOG.md` (Unreleased): "Activity tab: a station map and feed of turns from kubeclaw-core's activity hub (needs
  core with `/v1/activity/*`), BFF pass-through routes `/api/activity/*`, lot-map port under MIT (see
  THIRD_PARTY_NOTICES.md), `kca-fake` activity endpoints."
- `THIRD_PARTY_NOTICES.md` (new).

## 10. Files

New: `crates/kc-approval-ui/src/activity.rs`; `ui/activity-board.js`, `activity-stations.js`, `activity-feed.js`,
`activity-map.js`, `activity.js`; `crates/kc-approval-ui/tests/activity.rs`; `crates/kca-fake/src/activity.rs`;
`e2e/unit/activity-board.test.js`, `activity-stations.test.js`, `activity-feed.test.js`, `activity-map.test.js`,
`dom-shim.js`; `e2e/tests/activity.spec.js`; `THIRD_PARTY_NOTICES.md`.
Changed: `index.html`, `app.js` (`showView`, hash handling, deep-link storage), `login.js` (regex), `render.js`
(`activityLinkId`, `analyzeText`), `style.css` (tab, panel, map classes and tokens), `http.rs` (`include_str!`, routes,
self-checks), `api.rs`/`lib.rs` (route mounting), `upstream.rs` (events path parameter), `kca-fake` (`lib.rs`, `state.rs`,
`control.rs`), `e2e/tests/stack.js` if the fixture needs the new control calls, `e2e/unit/render.test.js` (sync test),
`deploy/e2e-cluster/smoke.sh`, `e2e/tests/real.spec.js`, `README.md`, `CHANGELOG.md`.

## 11. Decision log

| Id | Question | Chosen | Why | Confidence |
|---|---|---|---|---|
| D1 | Other builtins (tasks, schedules, services) | task and schedule tools to Agents; services, link_device, unknown to Network | the brief fixes only some rows; delegated work belongs with Agents, the rest is the default | medium |
| D2 | Map time base | event `at` for entries, client clock for `now`, skew-corrected: `skew` = min over the last 5 live events of `Date.now() - Date.parse(at)`, bounded to +-60 s | a wrong client clock would age pulses wrongly or never play them | medium |
| D3 | List and turn streams | one stream per tab at a time; list and turn view each open their own and close on switch | core allows 4 per principal; the approvals hub uses one | high |
| D4 | Turn view bootstrap | open stream first, buffer, then GET, merge by id | the snapshot of a `?turn=` stream carries only the summary, so the GET is the only event source; this order has no gap | high |
| D5 | Ended turns | no stream, GET only | saves permits; nothing can change except `turn.evicted` | medium |
| D6 | Approval rows and faults | approval rows never count as faults; the following `tool.finished` with `refused_by` does | a denied approval is already reported by the refused tool call, no double count | high |
| D7 | Open entries at `turn.ended` | closed as ok with "(no result recorded)", no fault | core may not send finish events for a cancelled call; a red fault would blame the call | medium |
| D8 | Guard refusal station | entry moves to Hooks, counts adjusted | the brief maps Hooks to `refused_by` guard; policy and approval stay at the tool's station | medium |
| D9 | Oversized event | end the stream, browser reconnects with its last id | a partial JSON cannot be relayed; core replays or snapshots | medium |
| D10 | BFF keepalive | BFF emits its own `: keepalive` every 15 s and drops core's | session re-check at the same tick, as `/api/events` | high |
| D11 | Junk `Last-Event-ID` | dropped (not forwarded) rather than refused | core would answer `reset malformed` anyway; avoids passing attacker-sized headers | high |
| D12 | Palette | CSS custom properties and classes, no JS palette; follows `prefers-color-scheme` | no `style` attribute allowed; the UI has no manual theme switch | high |
| D13 | Map rebuild cadence | at most 4 per second, 1 per second while a call runs, SMIL offsets keep continuity | rebuilding per event would restart animations and cost layout | medium |
| D14 | Timing override for tests | `window.KCA_ACTIVITY_TIMING` honoured only when `localStorage['kca.testTiming']` is set | the 60 s stream retry is untestable otherwise; it is inert for users and not a server feature | medium |
| D15 | Children of a turn | found by a conversation-filtered list GET, not by a new API | `GET /turns?conversation=` is whitelisted and sufficient | high |
| D16 | Entry cap | 500 per board, `trimmed` flag, running entries kept | bounds memory in the page | medium |
| D17 | `foldRows` rows in turn view | 16 with "Show 16 more" | lot-map's 16 rows, but a turn has no pane limit | low |
| D18 | Core name text | "KUBECLAW" in the centre, model clipped to 18 characters, no `shortModel` | no ported model-name table | medium |
| D19 | Test double for map | document-factory parameter plus a small shim, not jsdom | no new dependency; real rendering is Playwright's job | medium |
| D20 | Smoke without activity core | the activity part is skipped with a message when `/v1/activity/turns` answers 404 | keeps the old smoke usable against main until the core branch merges | medium |

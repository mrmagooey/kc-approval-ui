# Pages and behaviour

What each tab of the UI shows and how it behaves. The browser routes behind them are in [browser-api.md](browser-api.md).

## Pending and History

Each approval shows the assistant's own stated reason for the call when the core provides one (the `rationale` field,
present only with cores that have the tool-call rationale feature; older cores still work and the card says "No reason
given"). It is model-written text and **unverified**: a prompt-injected model can lie in it. The UI labels it as such,
escapes it like all other text, and keeps the arguments as the thing to review.

A background run that a capability started (core adds `started_via`, `"capability:<name>"`, and `parent_task`, `{id, external_id}`, to
every approval view) shows two more card rows, "Started by" (`capability <name>`) and "Parent task" (the task's `external_id`), and its
history row says "started by capability <name>"; on "Acting for others" the cards and history rows say the same. The
`external_id` and the name are chosen by the capability, so both are escaped and shown as text only. An approval without either
field (an older core, or a run no capability started) shows no such row.

A request the core announced in the run's conversation (`announced: true`) is labelled on its card, and the link in that
notice, `<UI URL>/#approval=<id>`, opens the UI at that card (also across sign-in).

## Who can sign in ("approved users")

An approved user is any account that KubeClaw's `POST /v1/session` admits. Pending and disabled accounts, including
accounts waiting under KubeClaw's registration approval mode, are refused upstream with one generic error, and the login
page only says "sign-in failed". There is no extra allowlist in the UI.

- **Local sign-in:** username and password, forwarded to `POST /v1/session` as `{"type":"local",...}`.
- **OIDC sign-in** (when `KCA_OIDC_ISSUER_URL` is set): authorization code with PKCE S256. Add `KCA_OIDC_CLIENT_SECRET_FILE`
  to make it a confidential client.

A user only ever sees approvals for turns run by that same principal. Anonymous-principal approvals are invisible here.

## Activity tab

The Activity tab shows what kubeclaw is doing for you right now: a list of recent turns (grouped by conversation, subagent
turns nested under their parent) and, per turn, a map of stations (You, Model, Memory, Files, Shell, Network, Agents, Hooks)
with a feed of what happened, from kubeclaw-core's activity hub (`/v1/activity/*`; needs a core that has it). When the session object says `features.activity` is false, the tab shows "Activity is off on this deployment" without asking. A turn is
opened with `#turn=<id>`; an approval row links to the Pending card (`#approval=<id>`).

- **Levels.** Each turn carries a `level` chosen by core for you as the viewer. At `detail` you see tool names and, where
  core allows it, arguments and results; at `status` you see only that something happened ("details hidden", and the turn
  says "Details are not available for this turn.").
- **History is core's memory only.** The hub keeps recent turns in memory for a short while; a core restart empties it and
  the UI invents nothing.
- **Status or detail, and members.** Whether a channel instance's turns show `status` only or `detail`, and whether other
  members of a group may view them, are set per channel instance in kubeclaw-core (`output.activity_detail`,
  `output.activity_members`); see core's ADMIN-API document. The UI only shows what core allows.
- **`activity_disabled`.** When core's hub is off the tab says "Activity is off on this deployment" and opens no stream.
- **Stations.** Tools are placed by name: `kubeclaw/read_attachment`, `list_attachments`, `read_message` on Files;
  `kubeclaw/sandbox_exec` on Shell; `start_agent`, `run_agent`, the task and schedule builtins on Agents; `rag__*` on Memory;
  everything else (including other capability tools) on Network; a tool refused by a guard moves to Hooks; model calls sit on
  Model; turn start/end and approvals on You.
- **Privacy.** Tool names and, where core allows it, arguments and results are visible to the signed-in viewer, escaped like
  all server text. Core decides what each viewer may see; the UI adds nothing.
- **Streams.** One stream per open Activity tab, within core's 4-per-principal cap. On `429 too_many_streams` the tab polls
  every 3 s, shows "live updates paused (too many open tabs)" and retries the stream about every 60 s. After a `reset` the
  snapshot that follows replaces the list; an open turn is read again (`GET /api/activity/turns/:turn_id`) because the snapshot
  carries summaries, not events.
- **Not tracked.** Background tasks are not tracked after they start: the feed shows "task started ... outcome not reported
  here" unless core reports the end.

The map style is ported from lot-map (MIT, Aleksei Volodin), see [THIRD_PARTY_NOTICES.md](../THIRD_PARTY_NOTICES.md).

## Tools tab

The Tools tab manages kubeclaw's **tool registry**: the list of tools, each one's manifest and its container image (pinned
by digest). It manages tools only, nothing else in the registry. It goes through core's `/admin/registry/tools*` API with
the signed-in user's own session, so **authorization is core's**: `admin:tools` read to see tools, `admin:tools` admin to
create, change or delete them, and `admin:volumes` as well when a change widens the tool's volumes. A user without read
access does not see the tab. The UI adds no permission checks of its own: **read-only users still see the edit controls**
and get core's 403 on save.

- **Re-pin image** is the structured action (change only the image digest). The **JSON editor** is the secondary action for
  everything else and is deliberately raw: a **structured full-manifest form is not provided**.
- **Review before save.** Every save (edit, re-pin, create) goes through a review step with a semantic diff against what the
  tool was when you opened it, and every save needs an explicit acknowledgement ("I reviewed these changes") before Save is enabled.
- **Etag and the residual race.** Opening a tool returns an etag (the SHA-256 of the exact manifest bytes core served). A
  save sends it back; the BFF re-reads the tool and refuses with `edit_conflict` when it changed. Core has no conditional
  write, so a change by another writer in the instant between the BFF's check and its write is overwritten (last write wins
  in that window), and the etag returned after a save may reflect another writer's save. Outcomes where the answer was lost
  (a timeout, a broken connection, an unusable answer; code `upstream_outcome_unknown`, 502) are shown as "may or may not have
  been saved": reload before retrying.
- **Image digests are advisory only.** The UI checks that an image looks like `repo@sha256:<64 hex>`; it does not resolve
  tags, pull the image, or verify provenance or signatures.
- **Limits.** A save request (the whole `{manifest, etag}` body) may be at most 1 MiB; the list shows 50 tools per page; a name over 64 characters is listed but not
  manageable. Tool names are `^[a-z0-9_]{1,64}$`.
- **Audit.** kubeclaw logs admin writes against the signing-in account (the user's own, never a shared one).

## Tasks tab

The Tasks tab (`#tasks`, and `#task=<id>` for one task) is a **read-only** view of kubeclaw's background tasks: the tasks
capabilities start, tool jobs and agent runs. It goes through core's `/admin/tasks*` API with the signed-in user's own
session, so **authorization is core's**: `admin:tasks` read for the list and one task, and `admin:agent_runs` read as well for
the children. The tab is shown when `/api/me` says `can_read_tasks`; when the session carries no permission list, one
`GET /api/tasks?limit=1` decides (a 403 hides the tab). A link to `#tasks` or `#task=<id>` without access lands on Pending
with "You do not have access to tasks." There is no cancel, extend or any other action, and no result download.

- **List.** By default capability tasks (`source=capability`), newest first, 50 per page; "Load more" follows the cursor and
  the page keeps at most 500 rows, then says so and suggests a narrower filter. Filters: status (core's stored status),
  source (capability, job, agent, any), capability and user. A change reloads from the top, and the filters live in the URL
  fragment (`#tasks?status=running&capability=scanner`). The user filter is never offered for a service principal
  (`svc:...`): core's username rule does not take one. Choosing source "any" sends no `source` at all, which is also what to
  do against a core that does not know the filters yet (the page shows core's message and the unfiltered list works).
- **Columns.** External id (a task with a parent shows the parent's external id beneath it), status, capability, source,
  user, created, deadline ("in 2 h 5 m" or "2 h ago", the full time in a tooltip), ended and a one-line progress note with
  its age. An **overdue** marker (labelled approximate) sits beside a task that core still stores as `running` whose deadline
  is past by the **browser's clock**; its own read reports it as timed out until the coordinator records the end. An **erased**
  label replaces the user and text of a row whose `conversation_ref` is `erased:principal`. A direct tool call's task shows
  "withheld by core" where core omits the description and progress.
- **Detail.** The task's fields, its parent as a link (built from the parent's UUID), the progress note with "written
  <age> ago", and `description` and `result_preview` in collapsible blocks (`result_content` is never shown or fetched).
  The children come from `GET /api/tasks/:id/tree` as one table (kind, profile, status, run status, created, ended, cancel
  reason, progress); a child's row links to its own task. "Showing the first 256 children." appears when core truncated the
  tree, "No children." when there are none, and "The children need the agent runs permission." without `admin:agent_runs`
  read (the page does not ask for the tree when `/api/me` says so, and a 403 from the tree says the same).
- **Refresh.** Only while the tab is selected and the document is visible: the list re-reads page 1 every 10 s and merges
  it by id (rows are updated in place, new ones go on top, nothing is dropped, so rows loaded with "Load more" survive); an
  open task re-reads itself and its tree every 5 s while it or a listed child is running. After 3 failures in a row the
  interval is 60 s and the page says "live updates paused"; one success restores it. Becoming visible again reads at once.
  The **Refresh** button reloads the loaded pages from the top (at most 5). Errors: core's message in a banner for a 4xx,
  "Could not reach the coordinator." for a 502, "No tasks match." for an empty list.
- **Text.** Everything the page shows from a task was written by a capability, a tool, the model or a user, so it is shown as
  inert text with control and bidirectional characters replaced and clamped; see [security.md](security.md#tasks-tab-text).

## Notices tab

The Notices tab (`#notices`) lists the capabilities that may message the signed-in user and turns them off. It goes through
core's notice grants API with the user's own session, which answers for that user only, so the tab is shown to every
signed-in user and `GET /api/me` has no flag for it. It cannot turn a notice on: that is a chat command (`/notices on
<capability>`), because only the user's own message in a direct chat should open that door. A link to `#notices` survives sign-in.

- **Table.** One row per active permission, in the order core returns (by capability name): Capability, Where notices arrive
  (the channel instance, then the conversation reference, as given), Granted, Expires and the action. Dates show the local
  date and time with the UTC value in the tooltip; an expiry within 7 days carries a "soon" marker. A permission ends 90 days
  after it was granted or renewed, silently.
- **Turn off.** "Turn off" on a row replaces the button with "Turn off notices from `<capability>`?", Confirm and Cancel, in the
  page (never `window.confirm`). Confirm sends one delete, with the buttons disabled while it runs, and on success the list
  is read again and the page says "Notices turned off. A message already on its way can still arrive." "Turn all off" is
  shown only with at least one row and asks "Turn off every notice?" the same way. A delete answers `204` whether or not the
  row was still there, so a row another tab already removed is simply gone. A failed delete keeps the row and shows core's
  message; a `401` goes to the sign-in page.
- **Empty state.** "No capability can message you. To turn notices on, send `/notices on <capability>` to the assistant in a
  direct chat; the capability must be one the operator installed for you. Notices are always opt-in: you can turn them off
  here or with `/notices off`."
- **Older core.** A `404` or `405` on the first read shows "This coordinator does not serve notice grants. Upgrade
  kubeclaw-core." and no table. Any other failure of a read shows "Could not load notices." with a Retry button.
- **Reads.** When the tab is shown, after each delete and on Refresh; there is no timer, so the tab adds no steady load to the
  admin listener. A list answer that arrives after a newer read or after leaving the tab is dropped.
- **Text.** The capability, the channel instance and the conversation reference were written by an operator or an adapter and
  are shown as inert text, cleaned and clamped; see [security.md](security.md#notices-tab-text).

## Acting for others tab

The **Acting for others** tab (`#delegated`) is for people who have been given access to another user's requests. An operator
creates the grant in kubeclaw-core; nobody can give themselves access, and the other person is not asked:

```sh
kubeclaw-admin access-grant create --delegate <delegate> --target <person> --scope approvals_decide --reason "covering for leave" --ttl-hours 24
```

The scopes are `approvals_read`, `approvals_decide` (which includes reading), `activity`, `runs_read`, `usage_read` and
`audit_read`. This tab uses the two approvals scopes; the page lists the others in plain words ("See activity", "See runs",
"See usage", "See audit history") but shows nothing for them. It needs **kubeclaw-core with delegated access** (main
5c8413fe or later: `/v1/delegated/users`, `/v1/delegated/approvals*` and `/v1/access-grants`). When the
session object says `features.delegated_access` is false the tab stays hidden, a link to `#delegated` lands on Pending with
"Acting for others is not available on this server.", and everything else works as before.

What the page shows:

- **People you act for.** Each person who has an active grant to you: their username (an "integration" label when core flags
  the account), what the grant lets you do, and when it ends ("No end date" when it does not).
- **Waiting for a decision.** Their pending approvals, grouped by person, live (a stream, like the Pending tab). A card is
  the user's own card with one more line saying whose request it is: "Requested by alice's assistant", or for a direct
  tool call through the API "A program, through the API, for alice. No assistant chose this call." The tool, reasons, the
  assistant's unverified stated reason and the API key line read as they do on your own page.
- **Deciding.** Where core says you can decide (the grant has `approvals_decide` **and** you hold every permission the call uses yourself: the tool, and any agent profile,
  credential or volume it needs; a request created before core had this rule can never be decided by a delegate),
  the card shows the arguments exactly as on your own page and Approve and Deny, which send the digest of what you saw.
  Otherwise there are no arguments and no buttons, and one line says why: "You can see this request but not decide it."
  (a read-only grant), or "You need every permission this call uses before you can decide." (you hold the decide grant
  but lack one of those permissions). If someone decided first the card goes with "Someone already decided this."; if your access ended it goes
  with "This request is no longer available to you.".
- **Recently decided.** The last 25 resolved requests of those people. A request you decided reads "Decided by you".
- **Who can see you.** Every grant that lets someone else see your requests or activity: who (integration accounts are
  labelled), what they can do, why (the operator's reason), since when and until when. Grants that are no longer in force (revoked,
  expired, or the person's or delegate's account is disabled or is an integration user) are listed apart, muted, with when. When nobody has access it says "Nobody else can see your requests or
  activity." The panel is always on this tab, so the tab is shown to everyone on a core that has delegated access.

On **your own** History, a request a delegate decided reads "Approved by bob" or "Declined by bob" (core's
`resolution: "delegate"` with `decided_by`).

Usernames, reasons, rationales and arguments are untrusted text and are escaped like all other server text.

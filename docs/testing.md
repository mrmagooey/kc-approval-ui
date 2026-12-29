# Testing

## Unit, integration and fake-backed browser tests

```sh
cargo test --workspace                       # unit and integration tests, against the in-process kca-fake
cd e2e && npm ci && npm run unit                         # Node unit tests of the activity, tools, delegated-access and tasks modules (incl. e2e/unit/tools-diff.test.js, sanitize.test.js)
cd e2e && npx playwright test --project=fake --trace off # browser end-to-end against the real binary and kca-fake (incl. activity, tools, tasks and delegated specs)
cd e2e && KUBECLAW_E2E_CONTEXT=kubeclaw-e2e npm run twoui # opt-in: this UI and kc-web against a real core (see "Two-UI real-cluster browser tests")
```

`crates/kca-fake` is a contract-faithful fake of the coordinator admin API plus a fake OIDC IdP, with control endpoints
for tests (its registry tools endpoints and controls are in `crates/kca-fake/src/control.rs`; its delegated-access routes
follow core's rules in `crates/kca-fake/src/delegated.rs`, with `delegated_grant`, `delegated_revoke`,
`delegated_set_disabled`, `delegated_set_tool_grant` and `delegated_decisions` controls). The BFF's tools routes are
covered by `crates/kc-approval-ui/tests/tools.rs`. The Tasks tab's fake routes and controls (`tasks_seed`, `tasks_update`,
`tasks_children`, `tasks_stats`, `tasks_delay`, `tasks_fail`) are in `crates/kca-fake/src/tasks.rs` (tested by
`cargo test -p kca-fake --test tasks`), the BFF's routes by `crates/kc-approval-ui/tests/tasks.rs`, the pure page modules
(`sanitize.js`, `tasks-format.js`, `tasks-merge.js` with the query and fragment helpers, `poll-policy.js`) by the Node unit
tests of the same names, and the page by `e2e/tests/tasks.spec.js` (the hostile-text, clamp, polling, back-off, hidden-tab,
tree and grant cases, with Playwright's clock standing in for the 10 s and 5 s timers). The Notices tab's fake routes and controls (`notice_grants_seed`, `notice_grants_stats`, `notice_grants_fail`,
`notice_grants_mint_key`) are in `crates/kca-fake/src/notice_grants.rs` (the contract tests are `cargo test -p kca-fake --test
notice_grants`), the BFF's routes are covered by `crates/kc-approval-ui/tests/notice_grants.rs` (list pass-through, the `204`,
the capability check without an upstream call, the same-origin check on both deletes, no query or body forwarded, the error
whitelist, a `401`, an older core's `404` and `405`, and that bodies and capability names are not logged), the pure page
module by `e2e/unit/notices-format.test.js`, and the page by `e2e/tests/notices.spec.js` (the order, expired rows, the
"soon" marker, the empty state, cancel sending nothing, one and all deletes, a failed delete, the upgrade text, a double click,
a late list answer after a delete, hostile text, two users on one stack, the `#notices` fragment through sign-in and a `401`;
CSP violations, console errors, page errors and dialogs are asserted empty after each test). The Playwright `baseURL` must equal `KCA_PUBLIC_ORIGIN` exactly.

## Real-cluster smoke

`deploy/e2e-cluster/smoke.sh` (with the Playwright project `real`, `e2e/tests/real.spec.js`) runs the UI against a real
coordinator, a real `channel-http` adapter and a real tool Job on the disposable **kubeclaw-e2e** minikube profile: it signs
in through the UI, sees a gated `http_get` call arrive as a live card with its arguments, approves it, checks the turn's reply
shows the tool ran, checks `authz_audit` has one new `approval:http_get` row (`approved`, `allow`, via `api`), and checks that
after the UI's logout the session token it held is refused upstream (401). It is opt-in; nothing else runs it.

```sh
deploy/e2e-cluster/smoke.sh     # from this repository; needs the profile up and `cd e2e && npm ci` done
```

The Activity tab part (open the tab during the approval, assert the turn and `http_get` rows, the approval row's link and the
final "answer sent") runs only when the coordinator serves `/v1/activity/turns`; build the images from a kubeclaw-core checkout with
the activity API (point `KCA_CORE_DIR` at it). On a 404 the smoke prints a skip message and runs the rest.

Prerequisites, each checked with a clear failure: the kubeclaw-e2e profile is up (`cd e2e && ./cluster-up.sh` in
kubeclaw-core) with images built from core main 7252d88f or later; a kubeclaw-core checkout at or after 7252d88f
(`KCA_CORE_DIR`, default `../kubeclaw-core` next to this repository); cargo; `kubectl`, `minikube`, `node`, `curl`, `flock`; Playwright
and its Chromium installed; and no concurrent core e2e run (the script refuses if `/tmp/kubeclaw-test.lock` is held, a
`gate.sh` runs or a recorded port-forward of the profile is alive, and it holds that lock while it runs). The core binaries are
built into `target/e2e-cluster-core` (`KCA_CORE_TARGET_DIR`), leaving the core checkout's `target/` alone.

**Warning: it mutates the kubeclaw-e2e profile's database.** It seeds a bootstrap admin (`approval-admin`, the same fixed
password as the core e2e), a fixture channel `kca-smoke`, principal `kca-smoke-user` and a grant of `http_get`, sets that
user's password (random, never printed), flips `tool_manifest.requires_approval` for `http_get` and creates conversations and
audit rows. On exit it resets the flag and deletes the fixture's conversations; the seeded rows and audit rows stay. Every
`kubectl` call is pinned with `--context kubeclaw-e2e` (the script never changes your current context), and it refuses to run
against `kubeclaw-local`, or any profile other than kubeclaw-e2e unless `KCA_SMOKE_PROFILE` is set.

When the coordinator serves `/admin/registry/tools` (401 without a token; a 404 prints a skip message and the rest still runs),
the smoke also drives the Tools tab's BFF routes with `curl`: it signs in as `approval-admin` through the UI, creates a
throwaway tool `kca_smoke_<hex>` (image `registry.invalid/kca-smoke@sha256:...`), checks that a round trip keeps the etag,
re-pins it and gets 409 `edit_conflict` on the stale etag, checks that the read-only user `kca-smoke-tools-ro` can list but
gets 403 on a write, and deletes the tool (204, then 404). **It writes** that tool, the user `kca-smoke-tools-ro` (random
password, never printed) and the role `kca-smoke-tools-read` with its `admin:tools` read permission and its binding. **On
exit it removes** the tool and the role; the user stays, with no grants.

After the Tools part the smoke makes one **read-only** Tasks step: `GET /api/tasks?limit=1` as the operator signed in through
the UI answers 200 with an `items` array, and as `kca-smoke-tools-ro` (no `admin:tasks` grant) answers 403, which core's
refusal passes through. It creates, changes and deletes nothing. It is skipped with a message when the coordinator answers 404,
or 400 `unknown_parameter`, for `/admin/tasks?capability=` (a core without the filters), and its 403 half is skipped without
the Tools part, which creates that user.

The UI reaches the coordinator's 9002 forward through `deploy/e2e-cluster/token-tap.js`, a pass-through proxy that records only
the session token of the UI's `POST /v1/session`, so the logout check can use the UI's own token (copied right after the Playwright run, before the tools scenario signs in again). `KCA_SMOKE_NO_TAP=1`
connects directly and skips that check.

## Two-UI real-cluster browser tests

`e2e/tests/two-ui.spec.js` (fixture `e2e/tests/two-ui-cluster.js`, config `e2e/playwright.twoui.config.js`) drives this UI
**together with the kc-web chat UI** (kc-http-channel's `kc-web-channel`, local-users mode) in separate browser pages,
against the coordinator, fake LLM, registry and tool Jobs of kubeclaw-core's e2e cluster. Nothing is faked. It is opt-in and
not part of `npm test`.

```sh
cd e2e && npm ci && KUBECLAW_E2E_CONTEXT=kubeclaw-e2e npm run twoui
```

- **Approve and deny while chatting.** The user asks for a gated tool in the chat UI; the call arrives in the Pending tab
  with its tool and arguments while the chat shows core's notice and waits; Approve makes the tool's result appear in the
  chat, from exactly one new Job. A second call is denied: the chat shows "The user declined this tool call." and no Job ran.
- **Activity shows the chat's turn.** A chat message that calls the ungated `http_get` appears in the Activity list as a live
  turn; its page shows the tool step and "answer sent", and the turn ends `completed`.
- **A Tools page edit changes the next turn.** A call to an ungated tool runs straight through; the operator sets
  `requires_approval` to true in the Tools tab's JSON editor (review, acknowledge, save); the user's next call to that tool
  waits in the Pending tab and runs once approved.

`e2e/tests/api-approvals.spec.js` runs with it (same fixture and command) and covers approvals that reach KubeClaw with
**no chat at all**, where this UI is the only place a person sees the request. The caller is the test, using an ordinary
API key of the user (which cannot read or decide approvals); the person is the same user signed in here.

- **A direct tool call** (`POST /v1/tool-calls` with `approvals: true`) on a gated tool appears as a Pending card with the
  tool, the arguments and the line "a direct tool call through the API; the call is waiting for this decision", while the
  call reads `waiting`. Where a chat or run request shows "Assistant's stated reason", this card says "Requested by: A program,
  through the API. No assistant chose this call." The card and the
  history line also name the API key that asked ("API key: <name> (key <first 8 of its id>)"), which core records on the call
  (kubeclaw-core migration 0101); a request made with a signed-in session has no such line. Approve: the call completes with the tool's output, from exactly one Job. Deny: it completes as an
  error ("declined") and no Job ran. Without `approvals: true` the tool is `403 tool_not_available` and nothing appears.
- **An API-started agent run** (`POST /v1/agent-runs` with `approvals: true`) whose model calls the gated tool appears with
  "inside subagent run general (background); the run is waiting for this decision"; Approve and Deny decide its result
  the same way.

`e2e/tests/delegated-cluster.spec.js` runs with them (same fixture and command; the fixture is the only part that talks to the
cluster) and covers **Acting for others**. The fixture creates a second user `twoui-delegate` (a random password per run) with
a role `twoui-delegate-tool` giving it `invoke` on the gated tool, and its `delegated.grant(scopes)` runs
`kubeclaw-admin access-grant create --delegate twoui-delegate --target twoui-user --scope ... --reason ... --ttl-hours 1` as the
operator `twoui-admin`. The test: the owner's direct tool call parks on an approval; the delegate signs in, opens Acting for
others, sees the request with its arguments and the "A program, through the API, for twoui-user" line, approves it, and the
call completes (one Job); the owner then sees "Approved by twoui-delegate" in History and the delegate, with the reason, in
Who can see you; after the grant is revoked the delegate acts for nobody. It needs the delegated-access core (kubeclaw-core main
5c8413fe or later) on top of the above. On exit the fixture revokes the grants it made and deletes the delegate's role
binding and role; the user `twoui-delegate` stays (core never deletes users).

Both of the first two need a core with the tool calls API (kubeclaw-core main 5e0584be or later) and `KUBECLAW_AGENT_RUN_API=true`, which
core's e2e overlay sets. For these the fixture also grants the user `api:agent_runs`, `api:tool_calls` and `agent:general`,
binds a role `twoui-api-caller` to the system channel `kubeclaw-api` and sets it as that channel's ceiling role (restored on
exit), and mints an API key for the user (deleted on exit).

Prerequisites: the e2e cluster is up (`cd e2e && ./cluster-up.sh` in kubeclaw-core; the registry addon must hold
`tool-http-get:e2e`, which that script pushes); `kubeclaw-coordinator`, `kubeclaw-admin` and `kubeclaw-store` are built in
the core checkout's `target/debug` (`cargo build -p kubeclaw-coordinator -p kubeclaw-store`); `kc-web-channel` is built in
the kc-http-channel checkout's `target/debug` (`cargo build -p kc-web-channel`); `kubectl`, and Playwright's Chromium. The
fixture builds this repository's binary, starts both UIs on free loopback ports and its own `kubectl port-forward`s, and
stops them all at the end.

| Variable | Default | Meaning |
|---|---|---|
| `KUBECLAW_CORE_DIR` | `../kubeclaw-core` (next to this repository) | The kubeclaw-core checkout with the built binaries. |
| `KC_HTTP_CHANNEL_DIR` | `../kc-http-channel` | The kc-http-channel checkout with the built `kc-web-channel`. |
| `KUBECLAW_E2E_CONTEXT` | `kubeclaw-e2e` | The kubectl context. Passed to every `kubectl` call; the current context is never used or changed, and `kubeclaw-local` is refused. |
| `KUBECLAW_E2E_NAMESPACE` | `kubeclaw-e2e` | The namespace of the core install. |

**Warning: it writes to that cluster's database.** It seeds the admin `twoui-admin` (a fixed password, as core's own e2e
admins have; this is the Tools page operator), the channel instance `twoui-web` (type `kc-web-local`), the principal
`twoui-user` with grants on `http_get`, `twoui_gated` and `twoui_edit`, sets that user's password (random, never printed),
re-registers core's shared `http_get` fixture tool as core's own tests do, and registers the tools `twoui_gated` (needs
approval) and `twoui_edit` through the admin API. Those two use the same `tool-http-get` image as the registry addon serves
it **by digest**, because the admin API (and so the Tools page) refuses the fixture's `:e2e` tag. On exit it deletes the two
tools and the conversations of `twoui-web` and revokes its admin session; the seeded accounts, channel instance, role rows,
approval history and audit rows stay. `seed-e2e-fixture` links the principal to the one channel identity `e2e-user`, so that
is the chat UI's username, and only one such fixture can use a cluster at a time.

## Capability-started runs

The approval views of core's capability-run approvals feature carry `started_via` and `parent_task` (both `null` when no capability started the run). `kca-fake` emits both keys on every view, set through `POST /control/create_approval` (`started_via`, `parent_task`). Pass `omit_attribution: true` to leave both keys out of every JSON of that approval, which is how the "an older core without the fields renders no rows" case is tested. Playwright covers the card rows, the history rows (own and delegated), absent fields and a hostile `external_id` rendered as text.

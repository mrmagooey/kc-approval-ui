# kc-approval-ui

A small web interface through which signed-in KubeClaw users approve or deny their own pending tool calls.

It is a Rust (axum 0.7) backend-for-frontend with an embedded vanilla-JS UI. The backend holds each user's KubeClaw
session token server-side (page JavaScript never sees it) and proxies the coordinator's `/v1/approvals*` API on the admin
listener (port 9002). People see their pending approvals live, with the full arguments, can approve or deny with one
click, and can browse a history of resolved approvals. Design: `docs/superpowers/specs/2026-11-20-approval-ui-design.md`.
Targets kubeclaw-core `main` 41f3d5ba or later (`docs/ADMIN-API.md`, "User approvals"). For the unified error envelope and strict input (`unknown_field`, `invalid_manifest`, `name_mismatch`, `unknown_parameter`, `invalid_<name>`; see CHANGELOG) use core branch `api/cycle-b` or later; `kca-fake` mirrors that behaviour.

**Required backend since API cycle E (kubeclaw-core branch `api/cycle-e` or later): every event stream speaks one protocol and two paths and some event names were renamed, with no alias.** The BFF consumes core's `GET /v1/approval-events` (was `/v1/approvals/events`) and `GET /v1/delegated/approval-events` (was `/v1/delegated/approvals/events`), and the activity stream's `approval.created` (was `approval.pending`) and `turn.dropped` (was `dropped`); a core from before cycle E answers 404 on the new paths and live updates stay unavailable. The protocol (core's `docs/ADMIN-API.md` "Streams") and what the UI does with it: the first frame of a fresh stream is `snapshot`; every data frame carries `id: <epoch>-<seq>`, and a browser that reconnects sends it back as `Last-Event-ID`, so a dropped connection resumes with exactly the events it missed; when the server cannot resume (or a client fell behind) it sends `reset {"reason": "lagged"|"unknown_id"|"expired"|"restart"}` (no id) followed by a fresh `snapshot` on the same stream, which the page applies as a replacement of its list (no re-list request, no new connection); `session_expired {}` precedes the close of a stream whose credential ended and sends the user to sign in; a stream at its cap answers `429 too_many_streams` with `Retry-After`.

**Required backend since API cycle C (kubeclaw-core branch `api/cycle-c` or later): the session routes moved and the old ones are gone, with no alias.** The UI logs in with `POST /v1/session` (`201 {token, session}`), reads `GET /v1/session` and logs out with `DELETE /v1/session`; a core that still serves `POST /authenticate`, `GET /admin/whoami` and `POST /admin/logout` does not work with this UI (the sign-in answers "Cannot reach the coordinator"). There is no compatibility mode. Everything else the UI asks of the session object (`permissions`, `features`, `expires_at`) is optional: a member that is missing is treated as unknown, never as a refusal.

**Required backend since API cycle D (kubeclaw-core branch `api/cycle-d` or later): keys, filters and shapes were renamed with no alias, and the browser-facing `/api/*` uses the backend's names unchanged (nothing is translated in the BFF).** An approval's lifecycle key is `status` (was `state`; the list filter is `status=`, the code `invalid_status`, and the `409 not_pending` body carries `status`), `decided_by` is `{id, username, integration}` or `null`, a user reference is `{id, username, integration}`, and every instant is `YYYY-MM-DDTHH:MM:SS.mmmZ`. An activity turn summary has `id` (was `turn_id`), `status` (`running` or `ended`; was `state`) and a `user` reference (was the `owner` string), the list answers `{epoch, items, next_cursor}` with `limit` 1 to 500 (default 100) and `cursor`, and `approval.resolved` events carry `status`; the SSE frames keep `turn_id` for the turn they belong to. `DELETE` of a tool that is gone is `204`. A core of cycle C or older shows empty or wrong pages (`status=` is refused there with `400 unknown_parameter`); there is no compatibility mode.

Each approval shows the assistant's own stated reason for the call when the core provides one (the `rationale` field,
present only with cores that have the tool-call rationale feature; older cores still work and the card says "No reason
given"). It is model-written text and **unverified**: a prompt-injected model can lie in it. The UI labels it as such,
escapes it like all other text, and keeps the arguments as the thing to review.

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

## Configuration

All settings are environment variables, validated once at start; an invalid configuration exits with status 2 and a
clear message.

| Variable | Default | Meaning |
|---|---|---|
| `KCA_BIND` | `0.0.0.0:8080` | Listen address (`ip:port`). |
| `KCA_PUBLIC_ORIGIN` | required | The exact external origin: `scheme://host[:port]`, no path, query, fragment or credentials. Every state-changing request (POST, PUT, DELETE) must carry this `Origin`; the OIDC `redirect_uri` is this plus `/auth/oidc/callback`. |
| `KCA_ALLOW_INSECURE_HTTP` | `false` | `true` allows an `http://` `KCA_PUBLIC_ORIGIN` on a non-loopback host (see the security notes). `true` or `false` only. |
| `KCA_TRUSTED_PROXY_HOPS` | `0` | Number of trusted proxies in front. With N > 0 the client IP (for the login limiter) is the N-th `X-Forwarded-For` entry from the right. |
| `KCA_COORDINATOR_ADMIN_URL` | required | The coordinator admin listener, `http` or `https`, e.g. `https://coordinator.kubeclaw.svc:9002`. |
| `KCA_COORDINATOR_CA_FILE` | unset | PEM CA file used to verify the coordinator listener's TLS certificate. |
| `KCA_LOCAL_LOGIN` | `true` | Show the username/password form. `true` or `false`; at least one login method must be enabled. |
| `KCA_OIDC_ISSUER_URL` | unset | OIDC issuer. Setting it enables OIDC; setting any other `KCA_OIDC_*` variable without it is an error. |
| `KCA_OIDC_AUTHORIZE_URL` | required with OIDC | Authorization endpoint. |
| `KCA_OIDC_TOKEN_URL` | required with OIDC | Token endpoint. |
| `KCA_OIDC_CLIENT_ID` | required with OIDC | The client id; it must equal KubeClaw's `KUBECLAW_ADMIN_OIDC_AUDIENCE`. |
| `KCA_OIDC_SCOPES` | `openid` | Requested scopes (space separated). |
| `KCA_OIDC_CLIENT_SECRET_FILE` | unset | File holding the client secret (trailing newline trimmed); makes it a confidential client. Must be readable and non-empty. |

An `http://` origin is accepted without `KCA_ALLOW_INSECURE_HTTP` only on a loopback host (`localhost`, `127.0.0.0/8`,
`::1`). Logging verbosity follows `RUST_LOG` (default `info`).

## KubeClaw prerequisites

- **Admin OIDC client and audience (OIDC only).** Create a dedicated IdP client for this UI, separate from the channel
  audience. Its client id must equal the coordinator's `KUBECLAW_ADMIN_OIDC_AUDIENCE`; KubeClaw verifies the ID token's
  signature, issuer, audience and expiry. Register `KCA_PUBLIC_ORIGIN` + `/auth/oidc/callback` as the redirect URI.
  If KubeClaw's admin OIDC is not enabled, the login page shows "OIDC sign-in is not enabled on this kubeclaw".
- **NetworkPolicy label.** The coordinator's admin port (9002) accepts only pods in its own namespace labelled
  `kubeclaw.io/admin-client: "true"`. The UI must run in the coordinator's namespace with that label; the kustomize base
  does this.
- **Listener TLS.** If the admin listener serves TLS with a private CA, set `KCA_COORDINATOR_ADMIN_URL` to an `https://`
  URL, mount the CA, and set `KCA_COORDINATOR_CA_FILE`. If the listener is plain http inside the cluster, an `http://` URL
  is accepted, but then session tokens and passwords cross the pod network unencrypted between the UI and the coordinator.

## Deployment

### Image

```sh
docker build -f deploy/Dockerfile -t kc-approval-ui:0.1.0 .
```

A multi-stage build with base images pinned by digest: a static musl binary on `distroless/static`, running as the
numeric non-root user 65532, exposing 8080. Only the `kc-approval-ui` binary is built. Push it to a registry your cluster
can pull from.

### Kubernetes

`deploy/k8s/base` is a kustomize base meant to be installed in the **coordinator's namespace**. It has no namespace of its
own; set it in an overlay. It contains a one-replica Deployment (label `kubeclaw.io/admin-client: "true"`, no service
account token, non-root, read-only root filesystem, all capabilities dropped, seccomp `RuntimeDefault`, an emptyDir on
`/tmp`, probes on `GET /healthz`, resource requests and limits), a Service on 8080 and a generated ConfigMap with the
`KCA_*` settings (`deploy/k8s/base/config.env`).

An overlay in your own repository:

```yaml
resources: [../../path/to/kc-approval-ui/deploy/k8s/base]
namespace: kubeclaw
components: [../../path/to/kc-approval-ui/deploy/k8s/components/networkpolicy]   # optional
images:
  - {name: kc-approval-ui, newName: registry.example.com/kc-approval-ui, newTag: "0.1.0"}
configMapGenerator:
  - name: kc-approval-ui-config
    behavior: merge
    literals:
      - KCA_PUBLIC_ORIGIN=https://approvals.example.com
      - KCA_COORDINATOR_ADMIN_URL=https://coordinator.kubeclaw.svc:9002
```

`KCA_PUBLIC_ORIGIN` and `KCA_COORDINATOR_ADMIN_URL` in the base are placeholders and must be replaced. Render with
`kubectl kustomize <overlay>` before applying.

- **Optional NetworkPolicy** (`deploy/k8s/components/networkpolicy`): limits egress to the coordinator on 9002 and DNS, and
  ingress to 8080. If you use OIDC, add an egress rule for the IdP's token endpoint (a commented example is in the file),
  otherwise sign-in fails.
- **Example Ingress** (`deploy/k8s/examples/ingress.yaml`, not applied by default). Terminate TLS there;
  `KCA_PUBLIC_ORIGIN` must be exactly the external origin; and enable HTTP/2, because every open tab holds one long-lived
  event stream and HTTP/1.1 browsers allow only 6 connections per origin. Set `KCA_TRUSTED_PROXY_HOPS` to the number of
  proxies in front.
- **NodeLocal DNS.** If the cluster runs NodeLocal DNSCache, pods query the node-local address instead of the kube-dns
  pods, so the policy's DNS rule does not match; add the commented `ipBlock` rule in the component for that address.
- **Optional CA and OIDC-secret mounts.** Add them from your overlay; do not edit the base. This patch mounts a CA
  ConfigMap and an OIDC client Secret and points the settings at them (create the ConfigMap `coordinator-ca` with a
  `ca.crt` key and the Secret `kc-approval-ui-oidc` with a `client-secret` key yourself):

  ```yaml
  configMapGenerator:
    - name: kc-approval-ui-config
      behavior: merge
      literals:
        - KCA_COORDINATOR_CA_FILE=/etc/kca/ca/ca.crt
        - KCA_OIDC_CLIENT_SECRET_FILE=/etc/kca/oidc/client-secret
        # plus KCA_OIDC_ISSUER_URL, KCA_OIDC_AUTHORIZE_URL, KCA_OIDC_TOKEN_URL, KCA_OIDC_CLIENT_ID
  patches:
    - target: {kind: Deployment, name: kc-approval-ui}
      patch: |-
        apiVersion: apps/v1
        kind: Deployment
        metadata: {name: kc-approval-ui}
        spec:
          template:
            spec:
              containers:
                - name: kc-approval-ui
                  volumeMounts:
                    - {name: coordinator-ca, mountPath: /etc/kca/ca, readOnly: true}
                    - {name: oidc-client-secret, mountPath: /etc/kca/oidc, readOnly: true}
              volumes:
                - name: coordinator-ca
                  configMap: {name: coordinator-ca}
                - name: oidc-client-secret
                  secret: {secretName: kc-approval-ui-oidc, defaultMode: 0440}
  ```

  The pod runs as UID 65532 with `fsGroup: 65532`, so the group-readable (0440) Secret file is readable by the process.

### Local (kubeclaw-local)

`deploy/local/` has two opt-in scripts for the kubeclaw-local minikube install. They are not run by anything else.

- `deploy/local/approval-ui.sh` builds and runs the UI on `http://127.0.0.1:8090` with a `kubectl port-forward` to the
  coordinator's 9002. kubeclaw-local creates its users without passwords, so browser sign-in there needs OIDC (export the
  `KCA_OIDC_*` variables first).
- `deploy/local/real-check.sh` checks a real approval against kubeclaw-local. It refuses to run unless the core is at or
  after 41f3d5ba, backs up Postgres, the Secrets and the rag data first, runs `verify.sh` before and after, gates the rag
  `remember` tool temporarily (restored in a trap), and approves and denies a real tool call through `/v1/approvals` using
  alice's `approvals: true` API key, not a password. The key must be minted by alice herself from her own session (see the
  script header); on a stock kubeclaw-local, which has no password or OIDC for alice, you must supply one from elsewhere.
  **Backups:** each run writes a directory under `~/.kubeclaw-local/backups/` (mode 0700) holding a full Postgres dump,
  the Secrets of `kubeclaw` and `kc-rag` in **plaintext** and Qdrant snapshots. Nothing prunes them, so they accumulate:
  keep them private and delete old ones. The Qdrant snapshots the script created on the cluster are deleted after a fully
  passing run and remain on the Qdrant pod after a failed one. The script restores the rag manifest it gated, from a copy of
  the live manifest saved in the backup directory, and prints manual instructions if it cannot.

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
kubeclaw-core) with images built from core main 41f3d5ba or later; a kubeclaw-core checkout at or after 41f3d5ba
(`KCA_CORE_DIR`, default `~/work/kubeclaw-core`); cargo; `kubectl`, `minikube`, `node`, `curl`, `flock`; Playwright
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
Who can see you; after the grant is revoked the delegate acts for nobody. It needs the delegated-access core (kubeclaw-core
`feat/delegated-access`) on top of the above. On exit the fixture revokes the grants it made and deletes the delegate's role
binding and role; the user `twoui-delegate` stays (core never deletes users).

Both of the first two need a core with the tool calls API (kubeclaw-core main since 2026-12-05) and `KUBECLAW_AGENT_RUN_API=true`, which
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

The map style is ported from lot-map (MIT, Aleksei Volodin), see [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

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

## Acting for others tab

The **Acting for others** tab (`#delegated`) is for people who have been given access to another user's requests. An operator
creates the grant in kubeclaw-core; nobody can give themselves access, and the other person is not asked:

```sh
kubeclaw-admin access-grant create --delegate <delegate> --target <person> --scope approvals_decide --reason "covering for leave" --ttl-hours 24
```

The scopes are `approvals_read`, `approvals_decide` (which includes reading), `activity`, `runs_read`, `usage_read` and
`audit_read`. This tab uses the two approvals scopes; the page lists the others in plain words ("See activity", "See runs",
"See usage", "See audit history") but shows nothing for them. It needs **kubeclaw-core with delegated access** (branch
`feat/delegated-access`: `/v1/delegated/users`, `/v1/delegated/approvals*` and `/v1/access-grants`). When the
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

## Security notes

- **Network reach.** The `kubeclaw.io/admin-client: "true"` label gives the pod network reach to the *whole* admin API
  (port 9002), not just `/v1/approvals`. The UI itself holds only users' own session tokens and never an admin
  credential, and it exposes only the `/api` routes below, but anything that compromises the pod has that reach.
  Keep the image minimal, use the NetworkPolicy component, and do not give the pod a service account token (the base sets
  `automountServiceAccountToken: false`).
- **Tokens stay server-side.** Sessions are held in memory, keyed by a 256-bit random id, in a `HttpOnly`,
  `SameSite=Lax` cookie (`__Host-kca_session`, `Secure`, on https origins; `kca_session` on http). The OIDC login-state
  cookie is `__Host-kca_login` on https, `kca_login` on http.
- **Request checks.** Every state-changing request (POST, PUT, DELETE) needs `Origin` equal to `KCA_PUBLIC_ORIGIN` (missing or `null` is 403) and, when present,
  `Sec-Fetch-Site: same-origin`. Responses carry a strict CSP, `X-Frame-Options: DENY`, `nosniff`, `Referrer-Policy:
  no-referrer`, `Cache-Control: no-store` on HTML and `/api/*`, and HSTS on https origins. There are no CORS headers.
- **Untrusted text.** Tool arguments and reasons are rendered with `textContent`, control, bidi and zero-width characters
  are shown as `\uXXXX`, and Approve stays disabled until any collapsed large value has been expanded.
- **Insecure-HTTP mode.** With `KCA_ALLOW_INSECURE_HTTP=true` and an `http://` origin on a non-loopback host, passwords and
  cookies travel in clear text: no `__Host-` prefix, no `Secure` flag, no HSTS. Use it only on a trusted network or behind
  a TLS-terminating proxy you control, and prefer an `https://` origin.
- **Login limiter, residual risks.** Failed logins are limited per client IP and per username (3 free failures, then
  exponential backoff capped at 15 minutes; at most 10 000 keys tracked). Two risks remain: a victim can be locked out by
  someone repeatedly failing as that username, and a distributed attack can still trip KubeClaw's own limiter, which keys
  on the *peer* IP, and that peer is the UI for every user. Upstream 429s are passed through to the browser. Set
  `KCA_TRUSTED_PROXY_HOPS` correctly behind a proxy, or every user shares one IP key.
- **Logging.** Access logs record method, path (never the query), status and latency in ms; for `/api/events` the line is
  written when the response starts. Bodies, passwords, tokens and arguments are never logged.

## Limits

- **Streams.** KubeClaw allows 64 event streams per coordinator process (4 per principal). The UI opens one per signed-in
  user (the hub of that user, shared by their tabs); when KubeClaw answers `429 too_many_streams`, that user's tabs fall back to
  polling every 5 s and the stream is retried every 60 s. The header shows "polling". The hub remembers the id of the last
  upstream event and sends it as `Last-Event-ID` when it has to reconnect, so a dropped upstream connection costs the tabs
  nothing; an upstream `reset` is passed to the tabs and the snapshot after it replaces their lists.
- **Activity streams.** One stream per open Activity tab (a turn view or the list), counted against core's 4 streams per
  principal; over the cap the tab polls every 3 s and retries the stream every 60 s.
- **Request bodies.** 16 KiB everywhere, except `PUT /api/tools/:name`, which takes 1 MiB (the whole `{manifest, etag}` body).
- **Tabs.** At most 16 open tabs per user; the 17th gets `429 too_many_tabs`.
- **Sessions.** A session lasts a fixed 1 hour from login, with no renewal (it matches KubeClaw's), and a user has at most
  5 sessions (a 6th signs the oldest out).
- **One replica.** Sessions and hubs are in memory, so run exactly one replica; a restart signs everyone out.
- Approvals you do not decide time out in KubeClaw (`KUBECLAW_APPROVAL_TIMEOUT_SECONDS`, default 120 s).

## Auditing

Decisions made through this UI are decisions made through KubeClaw's user API, so KubeClaw's `authz_audit` records them
(resource `approval:<tool>`) with `via: api`. The UI keeps no audit log of its own.

## Browser API

All routes need a session. `GET /api/me`, `GET /api/approvals?status=&limit=&cursor=`, `GET /api/approvals/:id`,
`POST /api/approvals/:id/decision` and `GET /api/events` (Server-Sent Events, the stream protocol above: `snapshot` first, then `approval.created` and `approval.resolved`, every frame with an `id`; the snapshot also carries the hub's `mode`, `live` or `polling`; the BFF keeps a ring of the last 1024 events per user so a tab that reconnects with `Last-Event-ID` gets what it missed, and otherwise `reset {reason}` and a `snapshot`; a tab that reads too slowly is sent `reset {"reason": "lagged"}` and a fresh snapshot, never closed); the activity hub passes through at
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

## Tests

```sh
cargo test --workspace                       # unit and integration tests, against the in-process kca-fake
cd e2e && npm ci && npm run unit                         # Node unit tests of the activity, tools and delegated-access modules (incl. e2e/unit/tools-diff.test.js)
cd e2e && npx playwright test --project=fake --trace off # browser end-to-end against the real binary and kca-fake (incl. activity, tools and delegated specs)
cd e2e && KUBECLAW_E2E_CONTEXT=kubeclaw-e2e npm run twoui # opt-in: this UI and kc-web against a real core (see "Two-UI real-cluster browser tests")
```

`crates/kca-fake` is a contract-faithful fake of the coordinator admin API plus a fake OIDC IdP, with control endpoints
for tests (its registry tools endpoints and controls are in `crates/kca-fake/src/control.rs`; its delegated-access routes
follow core's rules in `crates/kca-fake/src/delegated.rs`, with `delegated_grant`, `delegated_revoke`,
`delegated_set_disabled`, `delegated_set_tool_grant` and `delegated_decisions` controls). The BFF's tools routes are
covered by `crates/kc-approval-ui/tests/tools.rs`. The Playwright `baseURL` must equal `KCA_PUBLIC_ORIGIN` exactly.

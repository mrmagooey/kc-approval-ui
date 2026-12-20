# kc-approval-ui design

Status: approved (auto-develop; design coherence review passed in round 3 after round-1 fixes to cookies, OIDC, the
SSE hub, the limiter, argument display, log hygiene, k8s least privilege and real-cluster testing, and round-2 fixes to
hub token switching, per-tab expiry, the polling fallback, request checks and the real-cluster smoke). Date 2026-11-20.
Targets kubeclaw-core main 7252d88f (`docs/ADMIN-API.md` "User approvals").

## 1. Problem and request

The user asked for "a web interface that can be integrated into kubeclaw and approved users can log into and approve
tool requests". kubeclaw-core now exposes pending tool-call approvals over `/v1/approvals*` and an SSE stream on the
coordinator's admin listener. Nothing yet presents them to a person.

## 2. Goals and non-goals

Goals:
- People can sign in with their own kubeclaw account, either a local password or OIDC.
- They can see their pending approvals live, with the full arguments, and approve or deny each one.
- They can see a history of resolved approvals.
- The UI deploys into a kubeclaw install under its existing network policy model.
- It can also run alongside a local minikube install of kubeclaw.
- Tests exist at the unit, integration and e2e levels, plus a real-cluster smoke run against kubeclaw.

Non-goals:
- Approval buttons inside the kc-web chat UI.
- An operator or admin deny view.
- Delegated approvers.
- Push, email or phone notifications.
- Multi-replica operation.
- Internationalisation.
- An extra UI-side group allowlist.

## 3. Architecture

A single Rust binary, `kc-approval-ui`, acts as a backend-for-frontend. It serves an embedded vanilla-JS UI and holds
each user's kubeclaw session token server-side. It talks to the coordinator admin API over HTTP(S).

Why a backend-for-frontend:
- The admin listener has no CORS.
- The admin listener is reachable only from pods in the coordinator's namespace labelled
  `kubeclaw.io/admin-client: "true"`.
- The kubeclaw token must never reach page JavaScript.

| Unit | Responsibility |
|---|---|
| `config` | `KCA_*` environment variables, validated at start |
| `secret` | `SecretString` (redacting Debug/Display) |
| `upstream` | typed admin-API client (authenticate, logout, list, get, decide, events stream) |
| `session` | session store, per-user cap, expiry timers |
| `limiter` | login limiter |
| `auth` | local login, OIDC start/callback, logout |
| `hub` | one upstream SSE per principal, fan-out to tabs, polling fallback |
| `http` | router, request checks, security headers, static UI |
| `ui/` | `index.html`, `app.js`, `login.html`, `login.js`, `style.css`, `render.js`, `relist.js`, embedded with `include_str!`; every file is a served static route |
| `ui/render.js` | the argument parser and renderer (pure, no DOM, also run under `node --test`) |
| `ui/relist.js` | relist and retry logic after a stream reset (pure, no DOM, also run under `node --test`) |
| `crates/kca-fake` | a contract-faithful fake of the coordinator admin API plus a fake OIDC IdP, with control endpoints for tests |

Stack: Rust 2021, axum 0.7, tokio, reqwest (rustls), serde. No JS build step.

## 4. Behaviour

### 4.1 "Approved users" and sign-in

An approved user is any account that kubeclaw's `POST /authenticate` admits. Pending and disabled accounts, including
accounts waiting under kubeclaw's registration approval mode, are refused upstream with the same generic error. The
login page only says "sign-in failed" and never guesses a reason.

Local sign-in:
1. A form POSTs to `/auth/login`.
2. The UI forwards `{"type":"local",username,password}` to upstream.
3. On success it keeps `{token, username, principal}`. The principal comes from upstream `GET /admin/whoami` (`{user_id, username}`) with the
   new token.

OIDC sign-in (enabled when `KCA_OIDC_*` is set):
- The flow is authorization code with PKCE S256, as a public client.
- An optional `KCA_OIDC_CLIENT_SECRET_FILE` makes it a confidential client.
- The client id must equal kubeclaw's `KUBECLAW_ADMIN_OIDC_AUDIENCE`. That is a separate IdP client, distinct from the
  channel audience.
- `redirect_uri` is always `KCA_PUBLIC_ORIGIN + /auth/oidc/callback`.
- `/auth/oidc/start`:
  - creates a pending login `{state, nonce, verifier}`;
  - state is 256-bit random, single use, with a 10 min TTL;
  - pending logins are capped at 1 000, evicting the oldest;
  - start is rate-limited to 10 per minute per client IP;
  - the state is bound to the login-state cookie, `__Host-kca_login` (Secure, Path=/) on https origins and `kca_login` on http (HttpOnly, SameSite=Lax, Max-Age 600, cleared by the callback).
- `/auth/oidc/callback`:
  1. checks state against the cookie;
  2. exchanges the code;
  3. decodes the ID token received over TLS from the token endpoint and checks `nonce` itself (kubeclaw verifies the
     signature, issuer, audience and expiry);
  4. sends `{"type":"oidc",id_token}` to `/authenticate`;
  5. answers `303` to `/`.
- An unknown or expired state, an IdP `error`, or any failure gives a fixed generic page. IdP text is never reflected.
- There is no `next` or return-URL parameter anywhere.
- Upstream `501 admin_oidc_disabled` is shown as "OIDC sign-in is not enabled on this kubeclaw".
- OIDC users are `oidc:<issuer>:<sub>`, and the admin and channel paths share `registration::admit`. They see only
  approvals for turns run by that same principal.

### 4.2 Sessions and cookies

Sessions:
- Sessions are held in memory and keyed by a 256-bit random id.
- A session lives no longer than kubeclaw's: a fixed 1 h from login, with no sliding renewal.
- Each user can have at most 5 sessions. A 6th evicts the oldest, which is logged out upstream on a best-effort basis.
- A login, or an OIDC callback, that arrives with an existing session cookie replaces that session. The old session is
  removed before the new one is created, so the new one does not count toward the cap, and the old token is logged out
  upstream on a best-effort basis.
- Logout (`POST /auth/logout`) calls `/admin/logout` and clears the cookie.
- An upstream 401 on a session's own request ends that session.

Cookies:
- `__Host-kca_session` (Secure, Path=/) on https origins, or `kca_session` on loopback or explicitly insecure http.
- Both are HttpOnly and SameSite=Lax.
- The OIDC login-state cookie follows the same rule: `__Host-kca_login` on https origins, `kca_login` on http.

Allowed origins:
- An http `KCA_PUBLIC_ORIGIN` on a non-loopback host is rejected at start unless `KCA_ALLOW_INSECURE_HTTP=true`.
- That insecure mode uses no `__Host-` prefix, no Secure flag and no HSTS, and the README warns about it.

### 4.3 Request checks and headers

- Every state-changing request needs `Origin` exactly equal to `KCA_PUBLIC_ORIGIN`. A missing or `null` Origin gets 403. When present,
  `Sec-Fetch-Site` must be `same-origin`, otherwise 403.
- The Origin check covers every method except GET, HEAD and OPTIONS.
- Duplicate `Origin` or `Sec-Fetch-Site` headers are refused with 403, never picked from.
- GETs that touch state are deliberate exceptions:
  - `/auth/oidc/start` is rate-limited.
  - `/auth/oidc/callback` checks the state.
  - `/api/events` needs a valid session, `Accept: text/event-stream`, and `Sec-Fetch-Site` = `same-origin` when that
    header is present.
- Headers on every response:
  - `Content-Security-Policy: default-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'`
  - `X-Frame-Options: DENY`
  - `X-Content-Type-Options: nosniff`
  - `Referrer-Policy: no-referrer`
- `Cache-Control: no-store` on HTML, `/api/*` and `/auth/*` responses.
- HSTS (`max-age=31536000`) on https origins.
- No CORS headers.
- Body limit 16 KiB on every route.
- Request timeout 30 s, except `/api/events`.

### 4.4 Login limiter

- Keys are client IP and username. An IPv6 client is keyed by its /64. The username key is truncated to 256 bytes.
- Each key gets 3 consecutive failures free, then exponential backoff capped at 15 min.
- Budget is reserved before the upstream call, so attempts in flight count against it.
- A successful login clears the username key but not the IP key.
- At most 10 000 keys are tracked, and idle keys are evicted first. When the table is full and every key is backed off
  (or in flight), new keys are denied for 60 s.
- `KCA_TRUSTED_PROXY_HOPS` defaults to 0. When it is N > 0, the client IP is the N-th `X-Forwarded-For` entry from the
  right.
- A backed-off key gets 429 with Retry-After and no upstream call is made. Upstream 429s are passed through, and the UI
  shows the wait.
- Documented residual risks:
  - A victim can be locked out by username.
  - A distributed attack can still back off the BFF's single peer IP upstream, because kubeclaw keys by peer IP.

### 4.5 Browser API

All routes need a session.

| Route | Upstream |
|---|---|
| `GET /api/me` | `{username, session_expires_at}` |
| `GET /api/approvals?state=&limit=&cursor=` | `GET /v1/approvals` |
| `GET /api/approvals/:id` | `GET /v1/approvals/:id` |
| `POST /api/approvals/:id/decision` with `{decision, arguments_sha256}` | `POST /v1/approvals/:id/decision` |
| `GET /api/events` | the hub (see 4.6) |

Upstream statuses pass through unchanged (200, 202, 404, 409, 400, 429). Error bodies are reduced to
`{code, message, state?, field?}`. When upstream is unreachable the API answers 502 `upstream_unavailable`.

Upstream client timeouts: connect 5 s, total 35 s. The events stream has no total timeout.
`KCA_COORDINATOR_ADMIN_URL` may be http or https. `KCA_COORDINATOR_CA_FILE` is an optional PEM CA.

### 4.6 Live updates (the hub)

There is one hub per principal. It is shared by every session and tab of that user.

The hub's upstream token:
- The hub connects upstream with the token of that principal's newest live session.
- An upstream stream is authenticated once, at connect. So the hub changes token only when that session ends, is
  logged out or evicted, or gets an upstream 401. A token switch:
  1. drops the old stream first;
  2. opens a new one;
  3. sends `reset` to every tab.
- With no live session left, the hub stops.
- Upstream `reset`, or a reconnect after an error (backoff 1 s..30 s, with jitter), also sends `reset` to the tabs.

Tabs:
- The hub closes 30 s after the last tab leaves.
- There are at most 16 tabs per principal. A 17th gets `429 too_many_tabs`.

What a tab receives on `/api/events`:
- a `: connected` comment as soon as the stream opens;
- `snapshot`, with data `{"mode":"live"|"polling","items":[...]}` (the hub's current pending list and how it is kept);
- `approval.created`, `approval.resolved`, `reset` and `session_expired` events;
- a `: keepalive` comment every 15 s.

When the hub switches between live and polling it sends `reset` and then a fresh `snapshot` carrying the new mode.

Each tab stream is bound to the session that opened it. The BFF ends it with `session_expired` when that session
expires (a timer at `expires_at`), logs out, or is evicted, or when its own token gets a 401. It also re-checks the
session at every keepalive.

Polling fallback, used when upstream answers `429 too_many_streams`:
- Poll `GET /v1/approvals?state=pending` every 5 s ±20%, following `next_cursor`.
- A new id becomes `approval.created`.
- An id that disappears is fetched with `GET /v1/approvals/:id`, and the hub emits `approval.resolved` with its real
  state. A 404 becomes `cancelled`.
- Retry the stream every 60 s ±20%.

Documented limit: kubeclaw caps streams at 64 per process. Beyond that many users with open tabs, users fall back to
polling.

### 4.7 The UI

Header:
- username;
- "session ends HH:MM", with a warning banner 5 min before;
- connection status (connecting at start, then live, polling or reconnecting);
- logout.

The tab title shows the pending count. The count is recomputed from the snapshot and events, and re-listed on `reset`.

**Pending** view (the default) shows one card per approval:
- the tool and source;
- reasons, including guard messages, and "arguments rewritten by guard X";
- the conversation and channel;
- the created time and a live expiry countdown;
- a short digest;
- the arguments.

How arguments are shown:
- The arguments come from the card's `GET /api/approvals/:id`. They are pretty-printed in full and never silently
  truncated.
- A value or a key over 4 KiB is collapsed behind "show all (N bytes)". Approve stays disabled until every collapsed value or key
  has been expanded once.
- The arguments are rendered from the raw response text, not from a re-serialised object, so number lexemes, member
  order and duplicate keys are kept exactly. A duplicate top-level member is refused as ambiguous.
- The "reviewable" gate: when the nesting depth (64) or the node count (20 000) is exceeded, a marker is shown in place
  of the rest, Approve is disabled and Deny still works.
- Control characters, bidi overrides, zero-width characters and other invisible format characters are rendered visibly
  as `\uXXXX`. This applies to all server-supplied text, not only the arguments.
- All untrusted text is set with `textContent`.

Approve and Deny buttons:
- Each is a single click.
- Both are enabled only once that card's GET has succeeded, and the decision sends that GET's `arguments_sha256`.
- Both disable while a decision is in flight.

Outcomes of a decision:
- **200:** show the outcome and remove the card.
- **202:** show "recorded, waiting for confirmation" for up to 30 s, until `approval.resolved` arrives; after that
  the buttons re-enable, the card shows "decision sent; check History" and a "Check again" button appears.
- **409 not_pending:** show "already <state>" and remove the card. With `state: "pending"` the card instead enters the
  same waiting state as a 202.
- **409 arguments_mismatch:** re-fetch and re-render, show "arguments changed, review again", and keep Approve disabled
  for 2 s.
- **A digest change carried by an event** (an update whose `arguments_sha256` differs from the card's) behaves like
  `arguments_mismatch`: the card re-renders, shows "Arguments changed, review again" and holds Approve for 2 s.
- When a card is removed while focus is in it (or was lost from its button), focus moves to the next card's heading
  (the previous card's, or the main region, if there is none).
- **GET returns a non-pending object:** show the final state and remove the card.
- The copy notes that approvals you don't decide time out in kubeclaw.

**History** view:
- shows resolved approvals, with a state filter (all, approved, denied, expired, cancelled);
- paged with `next_cursor`;
- has a "refresh" affordance, and a resolve event does not reset paging once the user has loaded more pages (it shows the
  refresh button instead).

General:
- light and dark mode, responsive, keyboard accessible;
- on `session_expired` the UI goes to the login page with a banner.

### 4.8 Logs

- Access logs record method, path (never the query string), status and latency in ms. For `/api/events` the line is logged when the response starts, not when the stream ends.
- Bodies are never logged.
- Secrets use `SecretString`.
- Upstream errors are logged with `reqwest::Error::without_url()`.
- A test captures the logs over a full flow and asserts that a canary password, token and argument string never
  appear.

### 4.9 Known limitations

- The browser does not recompute the argument digest. Upstream is the authority and answers 409 on a mismatch.
- Card expiry is judged by the client clock.
- The UI shows "connecting" indefinitely while upstream is down when a tab is opened.
- With `KCA_TRUSTED_PROXY_HOPS=0` behind a proxy, all users share one limiter IP key.
- A plaintext-http `KCA_OIDC_TOKEN_URL` is accepted together with a client secret.
- The login limiter's username key is case-sensitive.
- Starting OIDC in two tabs at once makes the first one fail, because both share one login-state cookie.
- There is no header-read timeout; the deployment relies on the ingress for that.

## 5. Configuration

| Variable | Default | Meaning |
|---|---|---|
| `KCA_BIND` | `0.0.0.0:8080` | listen address |
| `KCA_PUBLIC_ORIGIN` | required | exact external origin |
| `KCA_ALLOW_INSECURE_HTTP` | `false` | allow an http origin on a non-loopback host |
| `KCA_TRUSTED_PROXY_HOPS` | `0` | number of trusted proxies in front |
| `KCA_COORDINATOR_ADMIN_URL` | required | e.g. `https://coordinator.kubeclaw.svc:9002` |
| `KCA_COORDINATOR_CA_FILE` | unset | PEM CA for kubeclaw's listener TLS |
| `KCA_LOCAL_LOGIN` | `true` | show the password form |
| `KCA_OIDC_ISSUER_URL` | unset | OIDC issuer; setting it enables OIDC |
| `KCA_OIDC_AUTHORIZE_URL` | required with OIDC | authorization endpoint |
| `KCA_OIDC_TOKEN_URL` | required with OIDC | token endpoint |
| `KCA_OIDC_CLIENT_ID` | required with OIDC | the client id (= kubeclaw's admin OIDC audience) |
| `KCA_OIDC_SCOPES` | `openid` | requested scopes |
| `KCA_OIDC_CLIENT_SECRET_FILE` | unset | makes it a confidential client |

Setting any other `KCA_OIDC_*` variable (authorize URL, token URL, client id, scopes or client secret file) without
`KCA_OIDC_ISSUER_URL` is a startup error, not a silent no-op.

At least one login method must be enabled. An invalid configuration fails at start with a clear message.

## 6. Deployment and integration

**Image.** `deploy/Dockerfile` is a multi-stage build. The base image is pinned by digest, the runtime runs as a
non-root UID, and the binary is static.

**Kubernetes.** `deploy/k8s/base` is a kustomize base installed in the coordinator's namespace. It contains:
- a Deployment with 1 replica;
- the pod label `kubeclaw.io/admin-client: "true"`;
- `automountServiceAccountToken: false`, `runAsNonRoot`, `readOnlyRootFilesystem` and an emptyDir `/tmp`;
- a Service on :8080;
- a ConfigMap, generated from `config.env`;
- probes: liveness and readiness use `GET /healthz`, which needs no session and does not touch the coordinator;
- an example Ingress. Its note covers TLS, `KCA_PUBLIC_ORIGIN` = the external origin, and HTTP/2, which avoids the
  browser's 6-connection limit with several tabs.

The NetworkPolicy is not part of the base. It is a separate kustomize component,
`deploy/k8s/components/networkpolicy`, that an overlay opts into; it limits egress to coordinator :9002 and DNS and allows
ingress on :8080.

The README warns that the `kubeclaw.io/admin-client` label gives the pod network reach to the whole admin API. The UI
holds only user sessions, never an admin credential.

**kubeclaw-local** (a private local minikube install; these scripts were later removed from the repository). `deploy/local/` holds two opt-in scripts. They are delivered and documented but not run in this
cycle:
- `approval-ui.sh` runs the UI on 127.0.0.1:8090 with a port-forward to :9002.
- `real-check.sh`:
  - requires kubeclaw-local on core ≥ 7252d88f, and backs up Postgres, the Secrets and the rag data first;
  - runs `verify.sh` before and after;
  - uses an `approvals: true` API key for alice, not a password, which respects kubeclaw-local's no-password rule;
  - gates a rag tool temporarily and restores it afterwards.

## 7. Tests

**Unit tests:**
- config (including the insecure-origin rule and OIDC requiredness);
- `SecretString` redaction;
- the session store (cap and eviction, expiry);
- the limiter (reservation, backoff, map cap, X-Forwarded-For hops);
- request checks (Origin missing, `null`, wrong, or right; `Sec-Fetch-Site`; `Accept`);
- error-body whitelisting;
- the hub's token switching and polling diff, using fakes;
- the argument renderer's escaping rules (JS, tested with Playwright component-style pages or `node --test`).

**Integration tests** (Rust, against `kca-fake` in-process):
- local login success, failure and 429;
- OIDC full flow, with bad state, replayed state, nonce mismatch, and an IdP error;
- logout revokes upstream;
- `/api` pass-through for each status;
- the events snapshot, created and resolved events, reset, session_expired, the tab cap, and fallback polling on 429;
- session eviction at 6;
- the log canary.

**E2E tests** (Playwright 1.63.0 with Chromium, against the real binary plus `kca-fake`):
- login (local and OIDC);
- a live card appearing;
- approve, deny, a 202 with a late resolve, both 409s;
- a hostile-arguments render (script tags, bidi characters, a 1 MB value: inert, collapsed, Approve gated);
- expiry countdown;
- history filter;
- session expiry banner;
- logout;
- light and dark themes, mobile width.

`baseURL` must equal `KCA_PUBLIC_ORIGIN` exactly.

**Real-cluster smoke**, `deploy/e2e-cluster/smoke.sh` plus the Playwright project `real` (`KCA_REAL=1`). It runs
against the disposable kubeclaw-e2e minikube profile, whose images were built from the tree of main 7252d88f.

Prerequisites:
- a kubeclaw-core checkout at or after 7252d88f;
- `cargo`;
- the profile up;
- no concurrent core e2e run.

The script follows kubeclaw-core's `e2e/harness-lib.sh` conventions and works from `e2e/tests/structured_approvals.rs`
together with its `audit_count`/`audit_via` helpers and `e2e/tests/support/mod.rs`. It:

1. Builds `kubeclaw-store`, `kubeclaw-coordinator`, `kubeclaw-admin` and `kubeclaw-channel-http` from the core
   checkout.
2. Port-forwards coordinator 9002, 9000 and 9001 and postgres 5432, recording the PIDs and killing them in a trap.
3. Checks that unauthenticated `GET /v1/approvals` gives 401, not 404.
4. Seeds a bootstrap admin with `kubeclaw-store --database-url … seed --admin-username … --if-missing`.
5. Seeds the fixture with `KUBECLAW_ALLOW_SEED_FIXTURE=1 kubeclaw-coordinator seed-e2e-fixture … --grant-tool http_get
   --register-tool http_get:tool-http-get:e2e:echo-passthrough`, saving `CHANNEL_CREDENTIAL`.
6. Gates the tool (`UPDATE tool_manifest SET requires_approval=true WHERE name='http_get'`, through
   `kubectl exec postgres psql`).
7. Sets the fixture user's password with `kubeclaw-admin user set-password`.
8. Starts channel-http and the UI.
9. Records the `authz_audit` high-water mark.
10. Runs Playwright `real`. It receives `KCA_REAL_ADAPTER_URL`, the user and the password, then:
    1. logs in through the UI;
    2. POSTs the `CALL_TOOL:http_get:…` message to channel-http without awaiting it;
    3. sees the card arrive live with its arguments;
    4. clicks Approve;
    5. awaits the turn's reply and asserts that the tool ran.
11. Asserts a new `approval:http_get` audit row with verdict `allow` and `via api`.
12. Logs out, and checks that the old token now gets 401 upstream.
13. Resets `requires_approval=false` and deletes the fixture conversations in the trap.

kubeclaw-local's no-password rule (D4) does not apply to this disposable profile.

## 8. Repository

- The repository is `kc-approval-ui`, a new git repo.
- `main` holds only a skeleton commit. Work happens on `feat/approval-ui`, and the merge waits for the user.
- There is no remote. Creating a forge repository is outward-facing, so the user is asked at the end.
- The Cargo workspace has `crates/kc-approval-ui` and `crates/kca-fake`. Other directories: `e2e/` (Playwright),
  `deploy/`, `docs/`.
- `README.md` covers what the UI is, what "approved users" means, configuration, the kubeclaw prerequisites (admin
  OIDC client, the NetworkPolicy label, listener TLS), deployment, security notes and limits, and that decisions are
  audited upstream as `via: api`. There is also a `CHANGELOG.md`.

## 9. Tool-call rationale

Core spec: `docs/specs/2026-11-21-v2-tool-call-rationale.md` (kubeclaw-core). Every approval object (list, detail,
decision response, SSE `snapshot`, `approval.created`, `approval.resolved`) may carry a top-level `rationale`: the model's
own one-sentence reason for the call, a string or null. Older cores omit it; absent is treated as null.

- **Untrusted.** It is model text, so a prompt-injected model can lie in it. Core sanitizes it (single line, at most 500
  characters, no control or format characters), but the UI does not rely on that: the value goes through `escapeInvisible`
  and is inserted with `textContent` only, like every other server string.
- **Presentation.** The first row of the card's metadata list, labelled "Assistant's stated reason (unverified)", shown
  in typographic quotes in a quoted-text style (italic, left bar, own colour tokens in light and dark) so it reads as the
  model's words and not as system metadata. A hint, "Written by the assistant; check the arguments below.", is attached as
  the description (`aria-describedby`) of the value box. The arguments stay the authority: the rationale
  never affects whether Approve is enabled. The card shows at most 500 characters (an ellipsis marks a clip) in a box
  limited to 8em of height that scrolls and is keyboard focusable (`role=region`, labelled and described), so a huge text
  cannot push the arguments and buttons away; its text size matches the other metadata rows. With no rationale the row
  says "No reason given" in muted style (`data-testid=rationale`). History rows show it as "Unverified reason: ...",
  plain when short and otherwise as a native `<details>` (clipped summary, full text when opened; keyboard and touch
  friendly). History **omits the row** for a null or absent rationale, whereas the card shows "No reason given".
  Blank (whitespace-only) text counts as none (`data-testid=history-rationale`).
- **Update rule** (`KCARender.mergeView`, used by `upsert` and `loadDetail`): a member absent from an incoming object means
  "this event does not say", so the held value stays; a present member, including an explicit null, replaces it. A thinner
  event (an older core, or a list without the field) therefore never wipes a reason already shown, and `null` can still
  clear it.
- **Fake.** `kca-fake` takes an optional `rationale` in `create_approval` and omits the member when it is not given
  (an older core); `rationale: null` is emitted as null. `POST /control/set_rationale {id, rationale?}` changes a pending
  approval's rationale (absent omits it), for tests of the update rule; the hub drops a repeated `approval.created`, so the
  tests drive a re-list with `emit_reset`.

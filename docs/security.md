# Security, limits and auditing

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

## Tasks tab text

Every free-text field of a task was written by someone other than the signed-in user's own browser, so the Tasks tab treats all
of it as untrusted (`sanitize.js`, `tasks.js`):

| Field | Written by | Shown as |
|---|---|---|
| progress (task and child) | the owning capability, or core | text, clamped at 200, labelled "written by the capability, not verified" |
| `description` | the model or the user (tool arguments); not served for a direct tool call | text in a collapsible block, clamped at 500 |
| `result_preview` | the capability or tool | text in a collapsible block, clamped at 1,000 |
| `cancel_reason` (task and child) | core, a user or an operator | text, clamped at 200 |
| `external_id`, `capability`, `profile` | the capability, an operator or the profile's author | text, clamped at 128 |
| user, channel instance, conversation reference | an operator or the channel | text, clamped at 128 |

- **Rendering.** Every node is built with `createElement` and `textContent`, never from a markup string; no link or image is
  built from server text. The one link made from server data is `#task=<id>`, built only from an id that matches the hyphenated
  UUID form. The page makes no request because of a value it shows.
- **Replacement.** Before anything is clamped or shown, every control character (U+0000 to U+001F, so tab and carriage return
  too, U+007F, and U+0080 to U+009F) and each of U+202A to U+202E and U+2066 to U+2069 becomes U+FFFD, one for one. Only
  the line feed survives, and only inside a collapsible block. A note therefore cannot reorder the status text next to it.
  Clamping counts characters (code points) after the replacement and never splits a surrogate pair; "Show more" reveals the
  rest under the same rules.
- **Withheld text.** A key core leaves out (a direct tool call's description, progress and preview) reads "withheld by core",
  never empty. `result_content` is removed by the BFF and never reaches the browser.
- **Markers use two clocks that can disagree.** The overdue marker compares `deadline_at` with the browser's clock, so it is
  approximate near the deadline and wrong if that clock is. The erased label keys only on `conversation_ref` being
  `erased:principal`.
- **Polling bounds.** The admin listener has no concurrency pool of its own, so the page bounds itself: only while the tab is
  selected and the document is visible, the list reads at most once per 10 s and an open task at most once per 5 s, and after
  3 failures in a row both fall back to once per 60 s. A hidden tab makes no request.

## Notices tab text

The Notices tab shows three strings it did not write, so it treats them as untrusted (`sanitize.js`, `notices-format.js`,
`notices.js`):

| Field | Written by | Shown as |
|---|---|---|
| `capability` | the operator who installed the capability | text, clamped at 128 |
| `channel_instance` | the channel adapter | text, clamped at 128 |
| `conversation_ref` | the channel adapter (it can be a phone number) | text, clamped at 128 |

- **Rendering.** Every node is built with `createElement` and `textContent`; no link, image or `title` is built from server
  text, and the only tooltip is the UTC form of a date the page computed itself. "Show more" is not offered: a longer string is
  cut at 128 characters and ends with an ellipsis. Control and bidirectional characters become U+FFFD before the cut, as on the
  Tasks tab.
- **Requests.** The page makes no request because of a value it shows, except that "Turn off" on a row sends that row's own
  capability name, percent-encoded, to the delete route; the BFF lower-cases it (ASCII only) and refuses anything that is not
  a capability name before any request to core. A name that fails the same check in the page leaves the button disabled.
- **What a delete reveals.** Both deletes answer `204` with and without a row, so the page learns nothing about capabilities or
  grants it did not already list.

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

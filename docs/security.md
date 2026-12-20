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

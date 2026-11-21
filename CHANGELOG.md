# Changelog

## Unreleased / 0.1.0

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

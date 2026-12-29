# kc-approval-ui

A small web interface through which signed-in [KubeClaw](https://github.com/mrmagooey/kubeclaw) users approve or deny
their own pending tool calls.

It is a Rust (axum 0.7) backend-for-frontend with an embedded vanilla-JS UI. The backend holds each user's KubeClaw
session token server-side (page JavaScript never sees it) and proxies the coordinator's user API on the admin listener
(port 9002). The UI has six tabs:

- **Pending / History**: pending approvals arrive live with their full arguments and the assistant's (unverified) stated
  reason; approve or deny with one click; browse resolved approvals.
- **Activity**: what KubeClaw is doing for you right now, turn by turn, from core's activity hub.
- **Tools**: view and edit the tool registry (manifests, image digests), authorized by core's `admin:tools` permission.
- **Tasks**: a read-only list of background tasks (capability tasks, tool jobs, agent runs) and one task's detail with its
  children, authorized by core's `admin:tasks` permission (and `admin:agent_runs` for the children).
- **Notices**: the capabilities you allowed to message you (granted in a chat with `/notices on <capability>`), where their
  notices arrive and when the permission ends, with a way to turn one or all of them off. Every signed-in user sees their own.
- **Acting for others**: decide requests of people who granted you delegated access, and see who can see yours.

Any account that KubeClaw's `POST /v1/session` admits can sign in, with a local password or OIDC (authorization code with
PKCE). A user only ever sees their own approvals; there is no extra allowlist in the UI.

**Requires** kubeclaw-core `main` at [50f085b8](https://github.com/mrmagooey/kubeclaw/commit/50f085b88) or later (the
unified event-stream protocol, `GET /admin/tasks` with the `capability` and `source` filters that the Tasks tab
uses, and `GET /v1/notice-grants` for the Notices tab, which shows an upgrade notice on an older core); older cores are not supported and there is no compatibility mode. See
[docs/browser-api.md](docs/browser-api.md#backend-compatibility).

## Quick start

```sh
docker build -f deploy/Dockerfile -t kc-approval-ui:0.1.0 .   # static musl binary on distroless, non-root (UID 65532)
```

Install `deploy/k8s/base` (kustomize) into the **coordinator's namespace** from an overlay of your own:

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

The pod carries the label `kubeclaw.io/admin-client: "true"`, which the coordinator's admin port requires. Terminate TLS
in an Ingress (example in `deploy/k8s/examples/ingress.yaml`) with HTTP/2 enabled, and run exactly one replica (sessions
are in memory). CA and OIDC-secret mounts, the NetworkPolicy component and OIDC client setup are in
[docs/deployment.md](docs/deployment.md).

To try it outside a cluster, run the binary with a `kubectl port-forward` to the coordinator's 9002:

```sh
cargo build --release -p kc-approval-ui
KCA_PUBLIC_ORIGIN=http://127.0.0.1:8080 KCA_COORDINATOR_ADMIN_URL=http://127.0.0.1:9002 target/release/kc-approval-ui
```

## Configuration

All settings are environment variables, validated once at start; an invalid configuration exits with status 2 and a
clear message. Logging verbosity follows `RUST_LOG` (default `info`).

| Variable | Default | Meaning |
|---|---|---|
| `KCA_BIND` | `0.0.0.0:8080` | Listen address (`ip:port`). |
| `KCA_PUBLIC_ORIGIN` | required | The exact external origin `scheme://host[:port]`. Every POST, PUT and DELETE must carry this `Origin`; the OIDC `redirect_uri` is this plus `/auth/oidc/callback`. |
| `KCA_ALLOW_INSECURE_HTTP` | `false` | `true` allows an `http://` origin on a non-loopback host (loopback `http://` is always allowed). See [docs/security.md](docs/security.md). |
| `KCA_TRUSTED_PROXY_HOPS` | `0` | Trusted proxies in front; with N > 0 the client IP (for the login limiter) is the N-th `X-Forwarded-For` entry from the right. |
| `KCA_COORDINATOR_ADMIN_URL` | required | The coordinator admin listener, `http` or `https`, e.g. `https://coordinator.kubeclaw.svc:9002`. |
| `KCA_COORDINATOR_CA_FILE` | unset | PEM CA file to verify the coordinator listener's TLS certificate. |
| `KCA_LOCAL_LOGIN` | `true` | Show the username/password form. At least one login method must be enabled. |
| `KCA_OIDC_ISSUER_URL` | unset | OIDC issuer. Setting it enables OIDC; setting any other `KCA_OIDC_*` variable without it is an error. |
| `KCA_OIDC_AUTHORIZE_URL` | required with OIDC | Authorization endpoint. |
| `KCA_OIDC_TOKEN_URL` | required with OIDC | Token endpoint. |
| `KCA_OIDC_CLIENT_ID` | required with OIDC | Must equal the coordinator's `KUBECLAW_ADMIN_OIDC_AUDIENCE`. |
| `KCA_OIDC_SCOPES` | `openid` | Requested scopes (space separated). |
| `KCA_OIDC_CLIENT_SECRET_FILE` | unset | File holding the client secret (trailing newline trimmed); makes it a confidential client. |

## Testing

```sh
cargo test --workspace                                    # unit and integration tests against the in-process kca-fake
cd e2e && npm ci && npm run unit                          # Node unit tests of the UI modules
cd e2e && npx playwright test --project=fake --trace off  # browser end-to-end against the real binary and kca-fake
```

`crates/kca-fake` is a contract-faithful fake of the coordinator admin API plus a fake OIDC IdP. Opt-in tests against a
real KubeClaw e2e cluster (`deploy/e2e-cluster/smoke.sh`, `npm run twoui`) mutate that cluster's database; read
[docs/testing.md](docs/testing.md) first.

## Documentation

- [docs/deployment.md](docs/deployment.md): KubeClaw prerequisites, image, kustomize base, NetworkPolicy, Ingress, mounts.
- [docs/features.md](docs/features.md): sign-in, the Pending, Activity, Tools, Tasks and Acting for others tabs in detail.
- [docs/security.md](docs/security.md): security notes, limits (streams, sessions, bodies) and auditing.
- [docs/browser-api.md](docs/browser-api.md): the browser-facing `/api/*` routes and backend compatibility.
- [docs/testing.md](docs/testing.md): all test suites, including the real-cluster smoke and two-UI tests.
- [docs/specs/](docs/specs/): the original design documents.
- [CHANGELOG.md](CHANGELOG.md), [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) (the activity map is ported from lot-map, MIT).

## License

MIT, see [LICENSE](LICENSE).

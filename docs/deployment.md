# Deployment

How to build the image and install kc-approval-ui next to a KubeClaw coordinator. The settings are listed in the
[README](../README.md#configuration).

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

## Image

```sh
docker build -f deploy/Dockerfile -t kc-approval-ui:0.1.0 .
```

A multi-stage build with base images pinned by digest: a static musl binary on `distroless/static`, running as the
numeric non-root user 65532, exposing 8080. Only the `kc-approval-ui` binary is built. Push it to a registry your cluster
can pull from.

## Kubernetes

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

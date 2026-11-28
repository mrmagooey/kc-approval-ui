#!/usr/bin/env bash
# kc-approval-ui real-cluster smoke (spec section 7). OPT-IN: nothing else runs this.
#
# What it proves, against a REAL coordinator, a REAL channel-http adapter and a REAL tool Job: a user signs in to the UI,
# a gated tool call arrives as a live card with its arguments, Approve runs the tool and the turn replies, kubeclaw's
# authz_audit records the decision (approval:http_get, allow, via api), and after the UI's logout the session token the UI
# held is refused upstream.
#
# WARNING: this MUTATES the disposable kubeclaw-e2e minikube profile's database: it seeds a bootstrap admin
# (approval-admin, as the core structured_approvals e2e does) and a fixture channel/principal/tool grant, sets that
# principal's password, flips tool_manifest.requires_approval for http_get, and writes conversations and authz_audit rows.
# The trap resets the flag and deletes the fixture's conversations; the seeded rows and audit rows stay. NEVER point it at
# kubeclaw-local or any install you care about: it refuses to start on a profile other than kubeclaw-e2e unless
# KCA_SMOKE_PROFILE is set, and refuses kubeclaw-local in all cases.
#
# Conventions follow kubeclaw-core/e2e/harness-lib.sh (kubectl pinned to the profile's context with --context; the script
# never runs `kubectl config use-context`) and e2e/tests/structured_approvals.rs + e2e/tests/support/mod.rs (the exact
# commands, flags, env vars and SQL; each step below names its source).
#
# Prerequisites (each is checked, and fails with the reason):
#   * the kubeclaw-e2e minikube profile is up, built from kubeclaw-core main 41f3d5ba or later (`cd e2e && ./cluster-up.sh`
#     in kubeclaw-core), with the coordinator Deployment ready;
#   * a kubeclaw-core checkout at or after 41f3d5ba: KCA_CORE_DIR (default ~/work/kubeclaw-core);
#   * cargo (/opt/cargo/bin or ~/.cargo/bin), kubectl, minikube, node + npx, curl, flock; `cd e2e && npm ci` done and
#     Playwright's Chromium installed (`npx playwright install chromium`);
#   * no concurrent core e2e run: /tmp/kubeclaw-test.lock (scripts/test.sh's flock) is free and no gate.sh or recorded
#     port-forward of this profile is alive. The script HOLDS that lock while it runs, so a core run waits for it;
#   * for the Activity tab part: a core checkout with the activity hub (point KCA_CORE_DIR at it) whose images
#     run in the profile. When the coordinator answers 404 for /v1/activity/turns the activity part is skipped with a
#     message and the rest of the smoke still runs.
#
# Env: KCA_CORE_DIR, KCA_CORE_TARGET_DIR (cargo target dir for the core binaries, default <repo>/target/e2e-cluster-core, so
#      the core checkout's own target/ is left alone), KCA_SMOKE_PROFILE (default kubeclaw-e2e), KCA_SMOKE_FORCE=1 (skip the
#      concurrency check), KCA_SMOKE_NO_TAP=1 (UI talks to the 9002 forward directly: no logout-revocation check).
#
# Not verified without a cluster: see the "Real-cluster smoke" section of README.md. Run it, read the first failure.
set -euo pipefail
umask 077
export LC_ALL=C

HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../.." && pwd)"
export PATH="/opt/cargo/bin:${HOME}/.cargo/bin:${PATH}"

MIN_CORE=41f3d5ba
CORE="${KCA_CORE_DIR:-~/work/kubeclaw-core}"
CORE_TARGET="${KCA_CORE_TARGET_DIR:-$ROOT/target/e2e-cluster-core}"

# ---- the profile, and the kubectl that is pinned to it (harness-lib.sh:19-23) -----------------------------------------
PROFILE="${KCA_SMOKE_PROFILE:-kubeclaw-e2e}"
NAMESPACE="kubeclaw-e2e"   # support/mod.rs:49 (NAMESPACE is a constant there)
# The same pin as harness-lib.sh:23. Every kubectl call below goes through it or spells --context "$PROFILE" itself.
kubectl() { command kubectl --context "${PROFILE}" "$@"; }
KUBECTL_BIN="$(command -v kubectl || true)"   # for `timeout`, which cannot run a shell function

die() { echo "smoke: ERROR: $*" >&2; exit 1; }
log() { echo "smoke: $*" >&2; }

case "$PROFILE" in
  kubeclaw-local) die "refusing profile kubeclaw-local: that is a live install, not the disposable e2e profile" ;;
  kubeclaw-e2e) ;;
  *) [ -n "${KCA_SMOKE_PROFILE:-}" ] || die "unexpected profile $PROFILE"
     log "WARNING: running against profile $PROFILE (KCA_SMOKE_PROFILE is set)" ;;
esac

# Fixture identity. ADMIN/ADMIN_PW are structured_approvals.rs:27-28 (a fixed password for a disposable profile, so an
# `--if-missing` seed matches an admin the core e2e already created). CHANNEL/FIXTURE_USER are ours; the channel identity
# `e2e-user` is the one seed-e2e-fixture links to the principal (structured_approvals.rs:24, 8-10).
ADMIN="approval-admin"
ADMIN_PW="approval-admin-password-1"
CHANNEL="kca-smoke"
FIXTURE_USER="kca-smoke-user"
NATIVE_USER="e2e-user"
# The E2E Postgres credentials, support/mod.rs:29-35 (pg_url_host).
PG_CREDENTIALS="kubeclaw:kubeclaw-e2e-password"

# ---- cleanup trap (registered first; every flag it reads is set before the thing it undoes) -------------------------------
WORK=""
PIDS=()
GATED=0
SEEDED=0
ADMIN_TOKEN=""
ADMIN_ADDR=""
cleanup() {
  local rc=$?
  trap - EXIT INT TERM
  set +e
  # structured_approvals.rs:46-57 (Guard::sweep): reset the flag, delete the fixture channel's conversations.
  if [ "$GATED" = 1 ]; then
    psql_scalar "UPDATE tool_manifest SET requires_approval = false WHERE name = 'http_get'" >/dev/null 2>&1 \
      || log "CLEANUP FAILED: could not reset tool_manifest.requires_approval for http_get; reset it by hand"
  fi
  if [ "$SEEDED" = 1 ]; then
    psql_scalar "DELETE FROM conversation WHERE channel_instance_id = '${CHANNEL}'" >/dev/null 2>&1 \
      || log "CLEANUP FAILED: could not delete the conversations of channel ${CHANNEL}"
  fi
  # Revoke the admin session we logged in with (best effort).
  if [ -n "$ADMIN_TOKEN" ] && [ -n "$ADMIN_ADDR" ] && [ -n "$WORK" ]; then
    printf 'Authorization: Bearer %s\n' "$ADMIN_TOKEN" >"$WORK/admin.hdr"
    curl -s -o /dev/null --max-time 10 -X POST -H @"$WORK/admin.hdr" "$ADMIN_ADDR/admin/logout"
  fi
  local p
  for p in "${PIDS[@]:-}"; do [ -n "$p" ] && kill -TERM "$p" 2>/dev/null; done
  sleep 1
  for p in "${PIDS[@]:-}"; do [ -n "$p" ] && kill -KILL "$p" 2>/dev/null; done
  [ -z "$WORK" ] || rm -rf "$WORK"
  exit "$rc"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# psql_scalar: support/mod.rs:673-696 (kubectl get pod -l app=postgres, then kubectl exec psql -U kubeclaw -d kubeclaw -tAc).
psql_scalar() {
  local pod
  pod="$(kubectl get pod -n "$NAMESPACE" -l app=postgres -o 'jsonpath={.items[0].metadata.name}')" || return 1
  [ -n "$pod" ] || { log "no postgres pod in $NAMESPACE"; return 1; }
  timeout 60 "$KUBECTL_BIN" --context "$PROFILE" exec -n "$NAMESPACE" "$pod" -- psql -U kubeclaw -d kubeclaw -tAc "$1" | tr -d '\r' | sed -e 's/^[[:space:]]*//' -e 's/[[:space:]]*$//'
}

# ---- 0. prerequisites ------------------------------------------------------------------------------------------------------
for c in cargo kubectl minikube node npx curl flock timeout; do
  command -v "$c" >/dev/null 2>&1 || die "prerequisite missing: $c is not on PATH"
done
[ -d "$CORE/.git" ] || [ -f "$CORE/.git" ] || die "no kubeclaw-core checkout at $CORE (set KCA_CORE_DIR)"
git -C "$CORE" rev-parse --verify --quiet "${MIN_CORE}^{commit}" >/dev/null \
  || die "kubeclaw-core at $CORE does not know commit $MIN_CORE (fetch it)"
git -C "$CORE" merge-base --is-ancestor "$MIN_CORE" HEAD \
  || die "kubeclaw-core at $CORE is not at or after $MIN_CORE (HEAD is $(git -C "$CORE" rev-parse --short HEAD))"
[ -f "$CORE/Cargo.toml" ] || die "no workspace Cargo.toml in $CORE"
[ -d "$ROOT/e2e/node_modules/@playwright/test" ] || die "Playwright is not installed: run 'cd $ROOT/e2e && npm ci && npx playwright install chromium'"

# The profile is up (harness-lib.sh:70-97 use minikube status the same way) and its context exists.
host_state="$(minikube status -p "$PROFILE" --format='{{.Host}}' 2>/dev/null || true)"
[ "$host_state" = "Running" ] || die "minikube profile $PROFILE is not running (status: ${host_state:-unknown}); bring it up with 'cd e2e && ./cluster-up.sh' in kubeclaw-core"
kubectl get namespace "$NAMESPACE" >/dev/null 2>&1 || die "namespace $NAMESPACE not found in context $PROFILE"
ready="$(kubectl -n "$NAMESPACE" get deployment coordinator -o 'jsonpath={.status.readyReplicas}' 2>/dev/null || true)"
[ "${ready:-0}" -ge 1 ] 2>/dev/null || die "the coordinator Deployment in $NAMESPACE has no ready replica (support/mod.rs:456-475: bring the control plane up first)"

# No concurrent core e2e run. The core harness signals one three ways: scripts/test.sh holds flock /tmp/kubeclaw-test.lock
# (scripts/test.sh:21), e2e/gate.sh is a process, and every port-forward a test starts is recorded in
# $RUN_DIR/port-forward.pids (harness-lib.sh:19-20, support/mod.rs:100-120). RUN_DIR is derived exactly as harness-lib.sh:19.
RUN_DIR="${KUBECLAW_E2E_RUN_DIR:-${XDG_RUNTIME_DIR:-${TMPDIR:-/tmp}}/kubeclaw-e2e-$(id -u)-${PROFILE}}"
if [ "${KCA_SMOKE_FORCE:-}" != 1 ]; then
  if pgrep -u "$(id -u)" -f 'e2e/gate\.sh' >/dev/null 2>&1; then
    die "a core e2e gate (e2e/gate.sh) is running; wait for it (KCA_SMOKE_FORCE=1 skips this check)"
  fi
  if [ -f "$RUN_DIR/port-forward.pids" ]; then
    while read -r p; do
      [ -n "$p" ] && [ -r "/proc/$p/cmdline" ] && tr '\0' ' ' <"/proc/$p/cmdline" | grep -q 'port-forward' \
        && die "a core e2e run seems active: recorded port-forward $p is alive ($RUN_DIR/port-forward.pids); KCA_SMOKE_FORCE=1 skips this check"
    done <"$RUN_DIR/port-forward.pids"
  fi
  ( umask 000; : >>/tmp/kubeclaw-test.lock ) 2>/dev/null || true
  exec 9>>/tmp/kubeclaw-test.lock || die "cannot open /tmp/kubeclaw-test.lock"
  flock -n 9 || die "/tmp/kubeclaw-test.lock is held: a core test/e2e run is active (KCA_SMOKE_FORCE=1 skips this check)"
  # fd 9 stays open for the life of this script; background children below close it (9>&-) so they cannot outlive it holding the lock.
fi

WORK="$(mktemp -d "${TMPDIR:-/tmp}/kca-smoke.XXXXXX")"

free_port() { node -e 'const s=require("net").createServer();s.listen(0,"127.0.0.1",()=>{console.log(s.address().port);s.close()})'; }
wait_port() { # port pid secs
  local i
  for ((i = 0; i < $3 * 5; i++)); do
    (exec 3<>"/dev/tcp/127.0.0.1/$1") 2>/dev/null && return 0
    kill -0 "$2" 2>/dev/null || return 1
    sleep 0.2
  done
  return 1
}
# start_pf SERVICE REMOTE_PORT VAR: support/mod.rs:1483-1497 (kubectl port-forward -n <ns> svc/<svc> <local>:<remote>), waits
# until the local port accepts a connection; the pid is recorded for the trap.
start_pf() {
  local svc="$1" remote="$2" port
  port="$(free_port)"
  command kubectl --context "$PROFILE" port-forward -n "$NAMESPACE" "svc/$svc" "$port:$remote" >"$WORK/pf-$svc-$remote.log" 2>&1 9>&- &
  PIDS+=("$!")
  wait_port "$port" "$!" 20 || die "port-forward to $svc:$remote never accepted a connection (see $WORK/pf-$svc-$remote.log)"
  printf -v "$3" '%s' "$port"
}
http_code() { curl -s -o /dev/null -w '%{http_code}' --max-time 20 "$@" || true; }   # 000 when nothing answers

# ---- 1. build ---------------------------------------------------------------------------------------------------------------
# support/mod.rs:1546-1560, 1725-1740, 1752-1768, 1701-1715: `cargo build -p <pkg> --manifest-path <core>/Cargo.toml` with
# CC=/usr/bin/x86_64-linux-gnu-gcc-14. Built into a separate target dir so the core checkout's target/ is untouched.
log "building kubeclaw-store, kubeclaw-coordinator (+ kubeclaw-admin), kubeclaw-channel-http from $CORE into $CORE_TARGET"
CC_BIN="${CC:-}"; [ -x /usr/bin/x86_64-linux-gnu-gcc-14 ] && CC_BIN=/usr/bin/x86_64-linux-gnu-gcc-14
( [ -z "$CC_BIN" ] || export CC="$CC_BIN"
  CARGO_TARGET_DIR="$CORE_TARGET" cargo build -p kubeclaw-store -p kubeclaw-coordinator -p kubeclaw-channel-http \
    --manifest-path "$CORE/Cargo.toml" ) || die "building the kubeclaw-core binaries failed"
STORE="$CORE_TARGET/debug/kubeclaw-store"
COORD="$CORE_TARGET/debug/kubeclaw-coordinator"
ADMINCLI="$CORE_TARGET/debug/kubeclaw-admin"
ADAPTER="$CORE_TARGET/debug/kubeclaw-channel-http"
for b in "$STORE" "$COORD" "$ADMINCLI" "$ADAPTER"; do [ -x "$b" ] || die "expected binary $b was not built"; done
log "building kc-approval-ui"
( cd "$ROOT" && cargo build -p kc-approval-ui ) || die "building kc-approval-ui failed"
UI_BIN="${CARGO_TARGET_DIR:-$ROOT/target}/debug/kc-approval-ui"
[ -x "$UI_BIN" ] || die "expected binary $UI_BIN was not built"

# ---- 2. port-forwards -------------------------------------------------------------------------------------------------------
# coordinator 9002 (admin: support/mod.rs:3100), 9000 (gRPC the adapter dials: structured_approvals.rs:91), 9001 (blob
# server, ChannelHttpProcess::start_with_env, support/mod.rs:1631), postgres 5432 (seed_host.rs:68).
start_pf coordinator 9002 ADMIN_PORT
start_pf coordinator 9000 GRPC_PORT
start_pf coordinator 9001 BLOB_PORT
start_pf postgres 5432 PG_PORT
ADMIN_ADDR="http://127.0.0.1:$ADMIN_PORT"
PG_URL="postgres://${PG_CREDENTIALS}@127.0.0.1:${PG_PORT}/kubeclaw"   # support/mod.rs:34-36 pg_url_host

# ---- 3. the images have the feature: unauthenticated GET /v1/approvals is 401, a stale image's is 404 --------------------
code="$(http_code "$ADMIN_ADDR/v1/approvals")"
case "$code" in
  401) log "coordinator serves /v1/approvals (401 without a token)" ;;
  404) die "GET /v1/approvals is 404: the coordinator image predates structured approvals (migration 0070); rebuild from main $MIN_CORE with 'cd e2e && ./cluster-up.sh'" ;;
  *) die "GET /v1/approvals without a token answered $code, want 401" ;;
esac

# ---- 3b. the activity hub: 401 without a token when served, 404 on an older core (the activity part is then skipped) -----
code="$(http_code "$ADMIN_ADDR/v1/activity/turns")"
case "$code" in
  401) ACTIVITY=1; log "coordinator serves /v1/activity/turns (401 without a token): the activity part runs" ;;
  404) ACTIVITY=0; log "activity hub not served by this coordinator image (build the images from a core checkout with the activity API to exercise the Activity tab): skipping the activity part" ;;
  *) die "GET /v1/activity/turns without a token answered $code, want 401 or 404" ;;
esac

# ---- 4. bootstrap admin: support/mod.rs:1844-1865 (seed_local_admin_with, if_missing=true) -----------------------------
"$STORE" --database-url "$PG_URL" seed --admin-username "$ADMIN" --admin-password "$ADMIN_PW" --if-missing >"$WORK/seed-admin.log" 2>&1 \
  || die "kubeclaw-store seed failed: $(cat "$WORK/seed-admin.log")"

# ---- 5. fixture: seed_host.rs:107-120 + support/mod.rs:1286-1303 + structured_approvals.rs:88-98 ------------------------
# KUBECLAW_ALLOW_SEED_FIXTURE=1 on this child only; the credential is the CHANNEL_CREDENTIAL= line (seed_host.rs:22-27).
SEEDED=1
seed_out="$(KUBECLAW_ALLOW_SEED_FIXTURE=1 "$COORD" seed-e2e-fixture \
  --database-url "$PG_URL" \
  --channel-instance-id "$CHANNEL" --channel-type http \
  --principal-username "$FIXTURE_USER" \
  --grant-tool http_get \
  --register-tool http_get:tool-http-get:e2e:echo-passthrough 2>&1 </dev/null)" \
  || die "seed-e2e-fixture failed: $(printf '%s' "$seed_out" | sed 's/CHANNEL_CREDENTIAL=.*/CHANNEL_CREDENTIAL=<redacted>/')"
CREDENTIAL="$(printf '%s\n' "$seed_out" | sed -n 's/^[[:space:]]*CHANNEL_CREDENTIAL=//p' | head -n1 | tr -d '[:space:]')"
[ -n "$CREDENTIAL" ] || die "seed-e2e-fixture printed no CHANNEL_CREDENTIAL= line"
# support/mod.rs:2754-2761 write_temp_credential (here mode 0600, in the private work dir).
printf '%s' "$CREDENTIAL" >"$WORK/credential"
unset CREDENTIAL seed_out

# ---- 6. gate http_get: structured_approvals.rs:99-100 ---------------------------------------------------------------------
GATED=1
tag="$(psql_scalar "UPDATE tool_manifest SET requires_approval = true WHERE name = 'http_get'")" || die "flagging http_get failed"
[ "$tag" = "UPDATE 1" ] || die "flagging http_get: unexpected psql tag '$tag'"

# ---- 7. the fixture user's password: structured_approvals.rs:226-236 + support/mod.rs:3100-3125 ---------------------------
# Random, never printed: it travels on stdin and in the environment of the two commands that need it.
USER_PW="$(node -e 'process.stdout.write(require("crypto").randomBytes(24).toString("hex"))')"
ADMIN_TOKEN="$(printf '%s\n' "$ADMIN_PW" | "$ADMINCLI" --url "$ADMIN_ADDR" login --username "$ADMIN" --password-stdin 2>"$WORK/admin-login.err")" \
  || die "kubeclaw-admin login as $ADMIN failed: $(cat "$WORK/admin-login.err") (an existing $ADMIN with another password? it must have the core e2e's fixed admin password)"
[ -n "$ADMIN_TOKEN" ] || die "kubeclaw-admin login printed no token"
# The core test passes `--token <t>` (structured_approvals.rs:227); the same value goes through KUBECLAW_ADMIN_TOKEN here so it
# is not in argv (kubeclaw-admin.rs:1328-1332).
printf '%s\n' "$USER_PW" | KUBECLAW_ADMIN_TOKEN="$ADMIN_TOKEN" "$ADMINCLI" --url "$ADMIN_ADDR" user set-password --username "$FIXTURE_USER" \
  >"$WORK/set-password.log" 2>&1 || die "user set-password for $FIXTURE_USER failed: $(cat "$WORK/set-password.log")"

# ---- 8. start channel-http and the UI ------------------------------------------------------------------------------------
# ChannelHttpProcess::start_with_env (support/mod.rs:1620-1665): the adapter is NOT declared (no
# KUBECLAW_CHANNEL_DECLARE_APPROVALS), so the approval is decided through the user API (via `api`), as in
# user_api_decides_and_stream_sees_created_then_resolved (structured_approvals.rs:222-308).
ADAPTER_PORT="$(free_port)"
KUBECLAW_COORDINATOR_ADDR="http://127.0.0.1:$GRPC_PORT" \
KUBECLAW_CHANNEL_INSTANCE_ID="$CHANNEL" \
KUBECLAW_CHANNEL_CREDENTIAL_FILE="$WORK/credential" \
KUBECLAW_HTTP_BIND="127.0.0.1:$ADAPTER_PORT" \
KUBECLAW_BLOB_BASE_URL="http://127.0.0.1:$BLOB_PORT" \
  "$ADAPTER" >"$WORK/channel-http.log" 2>&1 9>&- &
PIDS+=("$!")
for ((i = 0; i < 75; i++)); do   # support/mod.rs:1667-1682: /healthz, 15 s
  [ "$(http_code "http://127.0.0.1:$ADAPTER_PORT/healthz")" = 200 ] && break
  kill -0 "${PIDS[-1]}" 2>/dev/null || die "channel-http exited: $(tail -n 5 "$WORK/channel-http.log")"
  sleep 0.2
done
[ "$(http_code "http://127.0.0.1:$ADAPTER_PORT/healthz")" = 200 ] || die "channel-http never became healthy"

# Between the UI and the 9002 forward sits deploy/e2e-cluster/token-tap.js, a pass-through proxy that only records the session
# token of the UI's POST /authenticate, so step 12 can check THAT token is revoked by the UI's logout (the UI keeps it
# server-side, and nothing else can read it).
UI_PORT="$(free_port)"
UI_ORIGIN="http://127.0.0.1:$UI_PORT"   # loopback http needs no KCA_ALLOW_INSECURE_HTTP
UI_UPSTREAM="$ADMIN_ADDR"
TOKEN_FILE="$WORK/ui-session-token"
if [ "${KCA_SMOKE_NO_TAP:-}" != 1 ]; then
  TAP_PORT="$(free_port)"
  KCA_TAP_UPSTREAM="$ADMIN_ADDR" KCA_TAP_PORT="$TAP_PORT" KCA_TAP_TOKEN_FILE="$TOKEN_FILE" \
    node "$HERE/token-tap.js" >"$WORK/tap.log" 2>&1 9>&- &
  PIDS+=("$!")
  wait_port "$TAP_PORT" "${PIDS[-1]}" 10 || die "token-tap did not start: $(cat "$WORK/tap.log")"
  UI_UPSTREAM="http://127.0.0.1:$TAP_PORT"
fi
KCA_BIND="127.0.0.1:$UI_PORT" KCA_PUBLIC_ORIGIN="$UI_ORIGIN" KCA_COORDINATOR_ADMIN_URL="$UI_UPSTREAM" \
RUST_LOG="warn,kc_approval_ui=info" \
  "$UI_BIN" >"$WORK/ui.log" 2>&1 9>&- &
PIDS+=("$!")
for ((i = 0; i < 75; i++)); do
  [ "$(http_code "$UI_ORIGIN/healthz")" = 200 ] && break
  kill -0 "${PIDS[-1]}" 2>/dev/null || die "kc-approval-ui exited: $(tail -n 5 "$WORK/ui.log")"
  sleep 0.2
done
[ "$(http_code "$UI_ORIGIN/healthz")" = 200 ] || die "kc-approval-ui never became healthy"

# ---- 9. authz_audit high-water mark: structured_approvals.rs:162-166 ------------------------------------------------------
HW="$(psql_scalar "SELECT coalesce(max(id), 0) FROM authz_audit")" || die "reading the authz_audit high-water mark failed"
[[ "$HW" =~ ^[0-9]+$ ]] || die "authz_audit high-water mark is not a number: '$HW'"

# ---- 10. the browser half ---------------------------------------------------------------------------------------------------
log "running Playwright project 'real' against $UI_ORIGIN"
( cd "$ROOT/e2e" && \
  KCA_REAL=1 KCA_REAL_BASE_URL="$UI_ORIGIN" KCA_REAL_ADAPTER_URL="http://127.0.0.1:$ADAPTER_PORT" \
  KCA_REAL_ACTIVITY="$ACTIVITY" KCA_REAL_USER="$FIXTURE_USER" KCA_REAL_PASSWORD="$USER_PW" KCA_REAL_NATIVE_USER="$NATIVE_USER" \
  npx playwright test --project=real --trace off 9>&- ) \
  || { log "Playwright failed; channel-http log tail:"; tail -n 20 "$WORK/channel-http.log" >&2; log "ui log tail:"; tail -n 20 "$WORK/ui.log" >&2; die "the real Playwright project failed"; }

# ---- 11. the audit row: structured_approvals.rs:169-184 (audit_count, audit_via), expectations of :280-282 ----------------
cnt="$(psql_scalar "SELECT count(*) FROM authz_audit WHERE id > ${HW} AND resource = 'approval:http_get' AND reason = 'approved' AND verdict = 'allow' AND verb = 'invoke'")" || die "audit count query failed"
[ "$cnt" = 1 ] || die "expected exactly one new approval:http_get approved/allow audit row after id $HW, found '$cnt'"
via="$(psql_scalar "SELECT via FROM authz_audit WHERE id > ${HW} AND resource = 'approval:http_get' AND reason = 'approved' ORDER BY id DESC LIMIT 1")" || die "audit via query failed"
[ "$via" = "api" ] || die "audit via is '$via', want 'api' (the decision must have gone through the user API)"
log "PASS audit: one approval:http_get approved/allow row, via api"

# ---- 12. logout revoked the UI's session upstream ------------------------------------------------------------------------
# First the check itself: the token the UI held must now get 401. Then a control: a fresh direct login (POST /authenticate,
# structured_approvals.rs:236-248) must be accepted by /v1/approvals, so the 401 means revocation, not a broken endpoint or user.
if [ "${KCA_SMOKE_NO_TAP:-}" = 1 ]; then
  log "SKIP logout-revocation check (KCA_SMOKE_NO_TAP=1: the UI's token was not captured)"
else
  [ -s "$TOKEN_FILE" ] || die "token-tap captured no session token: the UI never logged in through it"
  printf 'Authorization: Bearer %s\n' "$(cat "$TOKEN_FILE")" >"$WORK/ui.hdr"
  code="$(http_code -H @"$WORK/ui.hdr" "$ADMIN_ADDR/v1/approvals")"
  [ "$code" = 401 ] || die "after the UI's logout the old session token got HTTP $code from GET /v1/approvals, want 401"
  log "PASS logout: the UI's old session token is refused upstream (401)"
fi
KCA_U="$FIXTURE_USER" KCA_P="$USER_PW" node -e 'process.stdout.write(JSON.stringify({type:"local",username:process.env.KCA_U,password:process.env.KCA_P}))' >"$WORK/auth.json"
ctl_token="$(curl -s --max-time 20 -X POST -H 'content-type: application/json' --data-binary @"$WORK/auth.json" "$ADMIN_ADDR/authenticate" \
  | node -e 'let s="";process.stdin.on("data",d=>s+=d).on("end",()=>{try{process.stdout.write(JSON.parse(s).token||"")}catch(e){}})')" || true
[ -n "$ctl_token" ] || die "control login as $FIXTURE_USER via POST /authenticate returned no token"
printf 'Authorization: Bearer %s\n' "$ctl_token" >"$WORK/ctl.hdr"
[ "$(http_code -H @"$WORK/ctl.hdr" "$ADMIN_ADDR/v1/approvals")" = 200 ] || die "control: a fresh token is not accepted by GET /v1/approvals"
curl -s -o /dev/null --max-time 10 -X POST -H @"$WORK/ctl.hdr" "$ADMIN_ADDR/admin/logout"

log "PASS real-cluster smoke"

// Fixture for two-ui.spec.js: kc-approval-ui AND the kc-web chat UI (kc-http-channel's kc-web-channel, local-users mode),
// both on this host, both linked to the coordinator of kubeclaw-core's e2e cluster through `kubectl port-forward`.
// Nothing is faked: the coordinator, the fake LLM, the registry and the tool Jobs all run in that cluster.
//
// Environment:
//   KUBECLAW_CORE_DIR      a kubeclaw-core checkout whose e2e cluster is up (default: ../kubeclaw-core next to this repo).
//                          Its target/debug holds kubeclaw-coordinator (seed-e2e-fixture), kubeclaw-admin and kubeclaw-store
//                          (`cargo build -p kubeclaw-coordinator -p kubeclaw-store` there).
//   KC_HTTP_CHANNEL_DIR    a kc-http-channel checkout (default: ../kc-http-channel next to this repo) whose
//                          target/debug/kc-web-channel is built (`cargo build -p kc-web-channel` there).
//   KUBECLAW_E2E_CONTEXT   the kubectl context of that cluster (default kubeclaw-e2e). Always passed explicitly; the
//                          current context is never used or changed. kubeclaw-local is refused.
//   KUBECLAW_E2E_NAMESPACE default kubeclaw-e2e.
//
// delegated-cluster.spec.js also needs a core with delegated access (kubeclaw-core feat/delegated-access: `kubeclaw-admin
// access-grant`, `/v1/delegated/*`); the operator `twoui-admin` must be allowed to create access grants (a superuser is).
//
// What it writes to the cluster's database is listed in docs/testing.md ("Two-UI real-cluster browser tests").
const base = require('@playwright/test');
const { spawn, spawnSync } = require('node:child_process');
const crypto = require('node:crypto');
const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const readline = require('node:readline');
const { helpers } = require('./stack');
const { BIN, freePort, start, killGroup, live } = helpers;

const sibling = (name) => path.join(__dirname, '..', '..', '..', name);
const CORE = path.resolve(process.env.KUBECLAW_CORE_DIR || sibling('kubeclaw-core'));
const KC_WEB = path.resolve(process.env.KC_HTTP_CHANNEL_DIR || sibling('kc-http-channel'));
const CONTEXT = process.env.KUBECLAW_E2E_CONTEXT || 'kubeclaw-e2e';
const NS = process.env.KUBECLAW_E2E_NAMESPACE || 'kubeclaw-e2e';
// The e2e cluster's fixed Postgres login (kubeclaw-core e2e/tests/support/mod.rs).
const PG = 'kubeclaw:kubeclaw-e2e-password';

const INSTANCE = 'twoui-web';
// The type kc-web-channel registers as in local mode (kc-http-channel deploy/channel-manifest.local.json).
const CHANNEL_TYPE = 'kc-web-local';
// The one person of these tests: the principal the chat turns run as, and so the only account that can see and decide
// their approvals in kc-approval-ui.
const PRINCIPAL = 'twoui-user';
// `seed-e2e-fixture` links the principal to this one native identity; in local mode kc-web's username is the native
// identity, so the chat UI user must carry this name.
const CHAT_USER = 'e2e-user';
// The operator of the Tools page. A fixed password on a disposable cluster, as core's own e2e admins have: the
// `--if-missing` seed then matches the account an earlier run left.
const ADMIN = 'twoui-admin';
const ADMIN_PASSWORD = 'twoui-admin-password-1';
// The tools. `http_get` is core's shared fixture tool (image tag `:e2e`, written by seed-e2e-fixture) and is only called,
// never changed. The other two are this fixture's own, registered through the admin API from the same image as the
// cluster's registry addon serves it by digest (the admin API refuses a tag), and deleted in teardown.
const TOOLS = { plain: 'http_get', gated: 'twoui_gated', editable: 'twoui_edit' };
// For api-approvals.spec.js: calls that reach KubeClaw with no chat at all (the agent-run API and direct tool calls). They are
// authorized under the system channel `kubeclaw-api`, which gets this role as its ceiling for the run and is put back afterwards.
const API_INSTANCE = 'kubeclaw-api';
const API_ROLE = 'twoui-api-caller';
// For delegated-cluster.spec.js: a second person, who may act for the principal once an operator grants it, and a role that gives
// that person `invoke` on EVERYTHING the gated tool call needs (core lets a delegate decide a request only when the delegate holds
// every resource the owner's call needed: the tool and each credential the tool declares; see the role below).
const DELEGATE = 'twoui-delegate';
const DELEGATE_ROLE = 'twoui-delegate-tool';

function run(cmd, args, opts = {}) {
  const r = spawnSync(cmd, args, { encoding: 'utf8', ...opts });
  if (r.error) throw new Error(`${cmd}: ${r.error.message}`);
  return r;
}

function kubectl(args, ns = NS) {
  const r = run('kubectl', ['--context', CONTEXT, '-n', ns, ...args]);
  if (r.status !== 0) throw new Error(`kubectl ${args.join(' ')}: ${r.status} ${r.stderr}`);
  return r.stdout;
}

// `kubectl port-forward svc/<service> :<port>` on a free local port; resolves with that port.
function portForward(procs, service, port, ns = NS) {
  const child = spawn('kubectl', ['--context', CONTEXT, '-n', ns, 'port-forward', `svc/${service}`, `:${port}`], {
    stdio: ['ignore', 'pipe', 'pipe'],
    detached: true,
  });
  procs.push(child);
  live.add(child);
  return new Promise((resolve, reject) => {
    const seen = [];
    const t = setTimeout(() => reject(new Error(`port-forward ${service}:${port}: not ready; saw ${seen.join(' | ')}`)), 20_000);
    child.on('exit', (c) => reject(new Error(`port-forward ${service}:${port} exited ${c}: ${seen.join(' | ')}`)));
    readline.createInterface({ input: child.stderr }).on('line', (l) => {
      seen.push(l);
      if (process.env.KCA_E2E_LOG) fs.appendFileSync(process.env.KCA_E2E_LOG, `${new Date().toISOString()} [port-forward ${service}:${port}] ${l}\n`);
    });
    readline.createInterface({ input: child.stdout }).on('line', (l) => {
      seen.push(l);
      if (process.env.KCA_E2E_LOG) fs.appendFileSync(process.env.KCA_E2E_LOG, `${new Date().toISOString()} [port-forward ${service}:${port}] ${l}\n`);
      const m = l.match(/Forwarding from 127\.0\.0\.1:(\d+)/);
      if (m) {
        clearTimeout(t);
        resolve(Number(m[1]));
      }
    });
  });
}

function psql(sql) {
  return kubectl(['exec', 'deploy/postgres', '--', 'psql', '-U', 'kubeclaw', '-d', 'kubeclaw', '-tAc', sql]).trim();
}

// Jobs in the namespace as { name: image of the first container }.
function jobs() {
  const out = kubectl([
    'get',
    'jobs',
    '-o',
    'jsonpath={range .items[*]}{.metadata.name}={.spec.template.spec.containers[0].image}{"\\n"}{end}',
  ]);
  return Object.fromEntries(
    out
      .split('\n')
      .filter(Boolean)
      .map((l) => {
        const i = l.indexOf('=');
        return [l.slice(0, i), l.slice(i + 1)];
      }),
  );
}

function need(file, hint) {
  if (!fs.existsSync(file)) throw new Error(`${file} not found: ${hint}`);
  return file;
}

// The digest-pinned reference of tool-http-get:e2e in the cluster's registry addon, as the kubelet pulls it: the
// Service's ClusterIP on port 80 (kubeclaw-core e2e/cluster-up.sh pushes it there; support/mod.rs
// resolve_registry_digest_ref reads the same digest from the node's docker).
async function toolImageByDigest(procs) {
  const ip = kubectl(['get', 'svc', 'registry', '-o', 'jsonpath={.spec.clusterIP}'], 'kube-system').trim();
  if (!ip) throw new Error('the registry addon Service has no clusterIP: is the e2e cluster up (cluster-up.sh enables the addon)?');
  const port = await portForward(procs, 'registry', 80, 'kube-system');
  const r = await fetch(`http://127.0.0.1:${port}/v2/tool-http-get/manifests/e2e`, {
    method: 'HEAD',
    headers: {
      accept: [
        'application/vnd.docker.distribution.manifest.v2+json',
        'application/vnd.oci.image.manifest.v1+json',
        'application/vnd.docker.distribution.manifest.list.v2+json',
        'application/vnd.oci.image.index.v1+json',
      ].join(', '),
    },
    signal: AbortSignal.timeout(20_000),
  });
  const digest = r.headers.get('docker-content-digest') || '';
  if (r.status !== 200 || !/^sha256:[0-9a-f]{64}$/.test(digest)) {
    throw new Error(`registry addon: tool-http-get:e2e answered ${r.status} with digest "${digest}"; cluster-up.sh pushes that image`);
  }
  return `${ip}:80/tool-http-get@${digest}`;
}

async function startCluster() {
  if (CONTEXT === 'kubeclaw-local') throw new Error('refusing context kubeclaw-local: that is a live install, not a disposable e2e cluster');
  const coreBin = (n) => need(path.join(CORE, 'target', 'debug', n), `set KUBECLAW_CORE_DIR and run \`cargo build -p kubeclaw-coordinator -p kubeclaw-store\` there`);
  const seedBin = coreBin('kubeclaw-coordinator');
  const adminBin = coreBin('kubeclaw-admin');
  const storeBin = coreBin('kubeclaw-store');
  const chatBin = need(path.join(KC_WEB, 'target', 'debug', 'kc-web-channel'), 'set KC_HTTP_CHANNEL_DIR and run `cargo build -p kc-web-channel` there');
  kubectl(['rollout', 'status', 'deploy/coordinator', '--timeout=60s']);

  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'kca-twoui-'));
  const procs = [];
  // What teardown has to undo; each is set before the thing it undoes.
  const undo = { adminUrl: '', token: '', tools: [], seeded: false, apiInstance: null, apiRole: false, grants: [], delegateRole: false, delegateBinding: false };
  // kubeclaw-admin with the operator's token in the environment, never in argv.
  const admin = (args, input) =>
    run(adminBin, ['--url', undo.adminUrl, ...args], { input: input === undefined ? '' : input, env: { ...process.env, KUBECLAW_ADMIN_TOKEN: undo.token } });
  // The CLI prints a refusal as `<message> (<code>, field: <x>)`, and a 404 as `not found: <message> ...` (kubeclaw-admin `server_error`);
  // the teardown tolerance below matches on the message text (a delete of a tool that is gone is `204` now, not `404`: the tolerance stays for older cores). `logout` is `DELETE /v1/session` now.
  const stop = () => {
    const failed = [];
    for (const name of undo.tools) {
      const r = admin(['registry', 'delete', 'tool', '--name', name]);
      if (r.status !== 0 && !/404|not found|no such/i.test(r.stderr)) failed.push(`delete tool ${name}: ${r.stderr.trim()}`);
    }
    if (undo.apiInstance) {
      const file = path.join(dir, 'api-instance-restore.json');
      fs.writeFileSync(file, JSON.stringify(undo.apiInstance));
      const r = admin(['channel-instance', 'put', '--file', file]);
      if (r.status !== 0) failed.push(`restore ${API_INSTANCE}: ${r.stderr.trim()}`);
    }
    if (undo.apiRole) admin(['role', 'delete', API_ROLE]);
    // The delegate's access grants (the rows stay as history), then its binding and role. Revoking one that is already revoked
    // succeeds; only a grant that never existed (or is gone) is refused, and that has nothing left to undo.
    for (const id of undo.grants) {
      const r = admin(['access-grant', 'revoke', id]);
      if (r.status !== 0 && !/no such access grant|not found/i.test(r.stderr)) failed.push(`revoke access grant ${id}: ${r.stderr.trim()}`);
    }
    if (undo.delegateBinding) admin(['binding', 'delete', '--role', DELEGATE_ROLE, '--subject-kind', 'user', '--subject', DELEGATE]);
    if (undo.delegateRole) admin(['role', 'delete', DELEGATE_ROLE]);
    if (undo.token) admin(['logout']);
    if (undo.seeded) {
      try {
        psql(`DELETE FROM admin_api_key WHERE user_id IN (SELECT id FROM "user" WHERE username = '${PRINCIPAL}')`);
        psql(`DELETE FROM conversation WHERE channel_instance_id = '${API_INSTANCE}' AND owner_principal IN (SELECT id FROM "user" WHERE username = '${PRINCIPAL}')`);
        psql(`DELETE FROM task WHERE source = 'agent' AND principal IN (SELECT id FROM "user" WHERE username = '${PRINCIPAL}')`);
        psql(`DELETE FROM conversation WHERE channel_instance_id = '${INSTANCE}'`);
      } catch (e) {
        failed.push(`delete the conversations of ${INSTANCE}: ${e.message}`);
      }
    }
    for (const p of procs) killGroup(p);
    fs.rmSync(dir, { recursive: true, force: true });
    if (failed.length > 0) console.error(`two-ui fixture: CLEANUP FAILED, undo by hand: ${failed.join('; ')}`);
  };
  try {
    const pgPort = await portForward(procs, 'postgres', 5432);
    const pgUrl = `postgres://${PG}@127.0.0.1:${pgPort}/kubeclaw`;
    const adminPort = await portForward(procs, 'coordinator', 9002);
    const grpcPort = await portForward(procs, 'coordinator', 9000);
    const blobPort = await portForward(procs, 'coordinator', 9001);
    undo.adminUrl = `http://127.0.0.1:${adminPort}`;

    // 1. The operator: a local admin (core's seed_local_admin_if_missing), and a session for the admin CLI.
    const seededAdmin = run(storeBin, ['--database-url', pgUrl, 'seed', '--admin-username', ADMIN, '--if-missing', '--admin-password-stdin'], {
      input: `${ADMIN_PASSWORD}\n`,
    });
    if (seededAdmin.status !== 0) throw new Error(`kubeclaw-store seed: ${seededAdmin.status} ${seededAdmin.stderr}`);
    const login = run(adminBin, ['--url', undo.adminUrl, 'login', '--username', ADMIN, '--password-stdin'], { input: `${ADMIN_PASSWORD}\n` });
    if (login.status !== 0 || !login.stdout.trim()) throw new Error(`kubeclaw-admin login as ${ADMIN}: ${login.status} ${login.stderr}`);
    undo.token = login.stdout.trim();

    // 2. The channel instance (adapter_attested, as kc-web's local mode needs), its principal and the principal's grants
    //    on the three tools. `--register-tool` (re)writes only the shared http_get row, exactly as core's own tests do.
    undo.seeded = true;
    const seed = run(
      seedBin,
      [
        'seed-e2e-fixture',
        '--database-url',
        pgUrl,
        '--channel-instance-id',
        INSTANCE,
        '--channel-type',
        CHANNEL_TYPE,
        '--verification',
        'adapter_attested',
        '--principal-username',
        PRINCIPAL,
        '--register-tool',
        `${TOOLS.plain}:tool-http-get:e2e:echo-passthrough`,
        ...Object.values(TOOLS).flatMap((t) => ['--grant-tool', t]),
        // The API permissions of the same principal (api-approvals.spec.js).
        ...['api:agent_runs', 'api:tool_calls', 'agent:general'].flatMap((g) => ['--grant', g]),
      ],
      { env: { ...process.env, KUBECLAW_ALLOW_SEED_FIXTURE: '1' } },
    );
    const credential = (seed.stdout.match(/^\s*CHANNEL_CREDENTIAL=(\S+)/m) || [])[1];
    if (seed.status !== 0 || !credential) {
      throw new Error(`seed-e2e-fixture: ${seed.status} ${seed.stdout.replace(/CHANNEL_CREDENTIAL=\S+/, 'CHANNEL_CREDENTIAL=<redacted>')} ${seed.stderr}`);
    }
    fs.writeFileSync(path.join(dir, 'cred'), credential, { mode: 0o600 });

    // 3. The fixture's own two tools, through the admin API: one that needs approval from the start, one that does not
    //    (the Tools page test turns that on through the UI). A PUT is an upsert, so a tool an aborted run left is reset.
    const image = await toolImageByDigest(procs);
    for (const [name, requiresApproval] of [
      [TOOLS.gated, true],
      [TOOLS.editable, false],
    ]) {
      const file = path.join(dir, `${name}.json`);
      fs.writeFileSync(
        file,
        JSON.stringify({
          name,
          image,
          description: 'kc-approval-ui two-UI browser test tool (tool-http-get)',
          args_json_schema: { type: 'object' },
          credentials: ['echo-passthrough'],
          resources: {},
          timeout_seconds: 30,
          needs_workspace: false,
          requires_approval: requiresApproval,
        }),
      );
      undo.tools.push(name);
      const put = admin(['registry', 'put', 'tool', '--file', file]);
      if (put.status !== 0) throw new Error(`registry put tool ${name}: ${put.status} ${put.stderr}`);
    }

    // 3b. The API side: a ceiling role on `kubeclaw-api` (the two operator steps of core's INSTALL, "The agent runs API"), and
    //     an ordinary API key of the principal for the test to start runs and tool calls with. The key cannot decide
    //     approvals: those are decided in the browser, by the same person signed in to kc-approval-ui.
    const got = admin(['channel-instance', 'get', API_INSTANCE]);
    if (got.status !== 0) throw new Error(`${API_INSTANCE} does not exist: the cluster needs KUBECLAW_AGENT_RUN_API=true (${got.stderr.trim()})`);
    const original = JSON.parse(got.stdout);
    const instanceBody = (ceiling) => {
      const b = { id: API_INSTANCE, type: 'api', config: original.config };
      for (const k of ['system_prompt', 'conversation_retention_days']) if (original[k] != null) b[k] = original[k];
      if (ceiling) b.ceiling_role = ceiling;
      return b;
    };
    const roleFile = path.join(dir, 'api-role.json');
    fs.writeFileSync(
      roleFile,
      JSON.stringify({
        permissions: ['api:agent_runs', 'api:tool_calls', 'agent:general', `tool:${TOOLS.plain}`, `tool:${TOOLS.gated}`, 'credential:echo-passthrough'].map(
          (resource) => ({ verb: 'invoke', resource }),
        ),
      }),
    );
    undo.apiRole = true;
    const putRole = admin(['role', 'put', API_ROLE, '--file', roleFile]);
    if (putRole.status !== 0) throw new Error(`role put ${API_ROLE}: ${putRole.stderr}`);
    const bound = admin(['binding', 'create', '--role', API_ROLE, '--subject-kind', 'channel_instance', '--subject', API_INSTANCE]);
    if (bound.status !== 0 && !/conflict|exists/i.test(bound.stderr)) throw new Error(`binding ${API_ROLE} -> ${API_INSTANCE}: ${bound.stderr}`);
    undo.apiInstance = instanceBody(original.ceiling_role && original.ceiling_role !== API_ROLE ? original.ceiling_role : null);
    const ceilingFile = path.join(dir, 'api-instance.json');
    fs.writeFileSync(ceilingFile, JSON.stringify(instanceBody(API_ROLE)));
    const putInstance = admin(['channel-instance', 'put', '--file', ceilingFile]);
    if (putInstance.status !== 0) throw new Error(`channel-instance put ${API_INSTANCE}: ${putInstance.stderr}`);
    const apiKeyName = `twoui-client-${Date.now()}`;
    const minted = admin(['api-key', 'create', '--username', PRINCIPAL, '--name', apiKeyName]);
    const apiKey = minted.stdout.trim();
    if (minted.status !== 0 || !apiKey.startsWith('kcak_')) throw new Error(`api-key create for ${PRINCIPAL}: ${minted.status} ${minted.stderr}`);

    // 3c. The delegate: a local user with its own random password and `invoke` on the gated tool and its credential through a role bound to it. It
    //     holds no access grant until a test makes one (`delegated.grant`). Users are never deleted, so an earlier run's user is
    //     reused and its password reset.
    const delegatePassword = crypto.randomBytes(18).toString('hex');
    const delegateExists = psql(`SELECT count(*) FROM "user" WHERE username = '${DELEGATE}'`) !== '0';
    const delegateUser = admin(delegateExists ? ['user', 'set-password', '--username', DELEGATE] : ['user', 'create', '--username', DELEGATE, '--password-stdin'], `${delegatePassword}\n`);
    if (delegateUser.status !== 0) throw new Error(`user ${delegateExists ? 'set-password' : 'create'} ${DELEGATE}: ${delegateUser.status} ${delegateUser.stderr}`);
    const delegateRoleFile = path.join(dir, 'delegate-role.json');
    // The gated tool is registered above with `credentials: ['echo-passthrough']` and no volumes, so the gate records two resources
    // for its calls (core's `required_resources`: the tool and every declared credential, as API_ROLE lists them for the owner's
    // side) and a delegate decides only with `invoke` on both. With the tool alone, `can_decide` would stay false.
    fs.writeFileSync(
      delegateRoleFile,
      JSON.stringify({
        permissions: [
          { verb: 'invoke', resource: `tool:${TOOLS.gated}` },
          { verb: 'invoke', resource: 'credential:echo-passthrough' },
        ],
      }),
    );
    undo.delegateRole = true;
    const putDelegateRole = admin(['role', 'put', DELEGATE_ROLE, '--file', delegateRoleFile]);
    if (putDelegateRole.status !== 0) throw new Error(`role put ${DELEGATE_ROLE}: ${putDelegateRole.stderr}`);
    undo.delegateBinding = true;
    const boundDelegate = admin(['binding', 'create', '--role', DELEGATE_ROLE, '--subject-kind', 'user', '--subject', DELEGATE]);
    if (boundDelegate.status !== 0 && !/conflict|exists/i.test(boundDelegate.stderr)) throw new Error(`binding ${DELEGATE_ROLE} -> ${DELEGATE}: ${boundDelegate.stderr}`);

    // 4. The principal's local password for kc-approval-ui (random per run, on stdin), and the chat UI's user file.
    const password = crypto.randomBytes(18).toString('hex');
    const setPw = admin(['user', 'set-password', '--username', PRINCIPAL], `${password}\n`);
    if (setPw.status !== 0) throw new Error(`user set-password ${PRINCIPAL}: ${setPw.status} ${setPw.stderr}`);
    const chatPassword = crypto.randomBytes(18).toString('hex');
    const added = run(chatBin, ['add-user', '--username', CHAT_USER], { input: `${chatPassword}\n` });
    if (added.status !== 0) throw new Error(`kc-web-channel add-user: ${added.status} ${added.stderr}`);
    const usersFile = path.join(dir, 'users');
    fs.writeFileSync(usersFile, `${added.stdout.trim()}\n`, { mode: 0o600 });

    // 5. The chat UI, linked to the cluster's coordinator.
    const chatPort = await freePort();
    const chatOrigin = `http://127.0.0.1:${chatPort}`;
    await start(
      procs,
      chatBin,
      {
        KCWEB_AUTH_MODE: 'local',
        KCWEB_USERS_FILE: usersFile,
        KCWEB_PUBLIC_ORIGIN: chatOrigin,
        KCWEB_DB_PATH: path.join(dir, 'kc-web.db'),
        KUBECLAW_HTTP_BIND: `127.0.0.1:${chatPort}`,
        KUBECLAW_COORDINATOR_ADDR: `http://127.0.0.1:${grpcPort}`,
        KUBECLAW_BLOB_BASE_URL: `http://127.0.0.1:${blobPort}`,
        KUBECLAW_CHANNEL_INSTANCE_ID: INSTANCE,
        KUBECLAW_CHANNEL_CREDENTIAL_FILE: path.join(dir, 'cred'),
      },
      /^KUBECLAW_HTTP_BOUND=(\S+)/,
    );
    let ready = 0;
    let body = '';
    for (let i = 0; i < 150 && ready !== 200; i++) {
      try {
        const r = await fetch(`${chatOrigin}/readyz`, { signal: AbortSignal.timeout(1000) });
        ready = r.status;
        body = await r.text();
      } catch {
        ready = 0;
      }
      if (ready !== 200) await new Promise((r) => setTimeout(r, 200));
    }
    if (ready !== 200) throw new Error(`kc-web /readyz never became 200 (last ${ready} ${body}): the adapter did not register with the coordinator`);

    // 6. The approval UI, on the same coordinator's admin listener.
    const uiPort = await freePort();
    const uiOrigin = `http://127.0.0.1:${uiPort}`;
    await start(
      procs,
      BIN('kc-approval-ui'),
      {
        KCA_BIND: `127.0.0.1:${uiPort}`,
        KCA_PUBLIC_ORIGIN: uiOrigin,
        KCA_COORDINATOR_ADMIN_URL: undo.adminUrl,
        RUST_LOG: 'warn,kc_approval_ui=info',
      },
      /listening/,
    );

    return {
      chat: { origin: chatOrigin, user: CHAT_USER, password: chatPassword },
      approvals: { origin: uiOrigin, user: PRINCIPAL, password },
      operator: { user: ADMIN, password: ADMIN_PASSWORD },
      // The coordinator's API listener and an ordinary key of the principal (no approvals flag).
      api: { url: undo.adminUrl, key: apiKey, keyName: apiKeyName },
      // The delegate of delegated-cluster.spec.js. `grant(scopes)` has the operator (`kubeclaw-admin access-grant create`) let the
      // delegate act for the principal, for one hour at most, and returns the grant's id; `revoke(id)` ends it. Every grant made
      // is revoked again on exit.
      delegated: {
        user: DELEGATE,
        password: delegatePassword,
        grant(scopes, reason = 'e2e') {
          const r = admin(['access-grant', 'create', '--delegate', DELEGATE, '--target', PRINCIPAL, ...scopes.flatMap((x) => ['--scope', x]), '--reason', reason, '--ttl-hours', '1']);
          if (r.status !== 0) throw new Error(`access-grant create (${scopes.join(',')}): ${r.status} ${r.stderr}`);
          const id = JSON.parse(r.stdout).id;
          undo.grants.push(id);
          return id;
        },
        revoke(id) {
          const r = admin(['access-grant', 'revoke', id]);
          if (r.status !== 0) throw new Error(`access-grant revoke ${id}: ${r.stderr}`);
          // Revoked: teardown has nothing left to undo for it.
          const at = undo.grants.indexOf(id);
          if (at >= 0) undo.grants.splice(at, 1);
        },
      },
      tools: TOOLS,
      image,
      instance: INSTANCE,
      jobs,
      psql,
      stop,
    };
  } catch (e) {
    stop();
    throw e;
  }
}

exports.test = base.test.extend({
  cluster: [
    async ({}, use) => {
      const c = await startCluster();
      try {
        await use(c);
      } finally {
        c.stop();
      }
    },
    { scope: 'worker', timeout: 180_000 },
  ],
});
exports.expect = base.expect;

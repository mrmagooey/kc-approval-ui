// Test fixture: a fresh kca-fake + kc-approval-ui pair per test, on free ports.
// KCA_PUBLIC_ORIGIN is exactly the origin the browser uses (the baseURL below).
const base = require('@playwright/test');
const { spawn } = require('node:child_process');
const fs = require('node:fs');
const net = require('node:net');
const path = require('node:path');
const readline = require('node:readline');

const ROOT = path.resolve(__dirname, '..', '..');
const BIN = (n) => path.join(process.env.CARGO_TARGET_DIR || path.join(ROOT, 'target'), 'debug', n);

function freePort() {
  return new Promise((resolve, reject) => {
    const s = net.createServer();
    s.listen(0, '127.0.0.1', () => {
      const { port } = s.address();
      s.close(() => resolve(port));
    });
    s.on('error', reject);
  });
}

// Children live in their own process group so one kill takes down anything they spawned.
const live = new Set();
process.on('exit', () => {
  for (const c of live) killGroup(c);
});
// A worker told to stop must not leave servers behind.
for (const sig of ['SIGTERM', 'SIGINT']) {
  process.on(sig, () => {
    for (const c of live) killGroup(c);
    process.exit(1);
  });
}
function killGroup(child) {
  live.delete(child);
  try {
    process.kill(-child.pid, 'SIGKILL');
  } catch (_) {
    /* already gone */
  }
}

// Spawns a process and resolves with the first stdout line matching `re`.
function start(procs, cmd, env, re) {
  if (!fs.existsSync(cmd)) return Promise.reject(new Error(`binary not found at ${cmd}: did the cargo build fail?`));
  const child = spawn(cmd, [], { env: { ...process.env, ...env }, stdio: ['ignore', 'pipe', 'pipe'], detached: true });
  procs.push(child);
  live.add(child);
  const lines = [];
  // KCA_E2E_LOG=<file>: every output line of every started process is appended there (opt-in debugging).
  const logFile = process.env.KCA_E2E_LOG;
  const keep = (l) => {
    if (logFile) fs.appendFileSync(logFile, `${new Date().toISOString()} [${require('node:path').basename(cmd)}] ${l}\n`);
    lines.push(l);
    if (lines.length > 50) lines.shift();
  };
  return new Promise((resolve, reject) => {
    const t = setTimeout(() => reject(new Error(`${cmd}: no ready line; saw ${lines.join(' | ')}`)), 20_000);
    child.on('error', (e) => {
      clearTimeout(t);
      reject(new Error(`${cmd}: ${e.message}`));
    });
    child.on('exit', (c) => {
      clearTimeout(t);
      reject(new Error(`${cmd} exited ${c}: ${lines.join(' | ')}`));
    });
    readline.createInterface({ input: child.stdout }).on('line', (l) => {
      keep(l);
      const m = l.match(re);
      if (m) {
        clearTimeout(t);
        resolve({ child, m });
      }
    });
    readline.createInterface({ input: child.stderr }).on('line', keep);
  });
}

async function startStack(opts = {}) {
  const procs = [];
  const stop = () => {
    for (const p of procs) killGroup(p);
  };
  try {
    const f = await start(procs, BIN('kca-fake'), {}, /^(\{.*"admin_url".*\})$/);
    const fake = JSON.parse(f.m[1]);
    const control = async (p, body) => {
      const r = await fetch(`${fake.control}${p}`, {
        method: 'POST',
        headers: { 'content-type': 'application/json' },
        body: JSON.stringify(body === undefined ? {} : body),
      });
      if (!r.ok) throw new Error(`control ${p}: ${r.status} ${await r.text()}`);
      return r.json();
    };
    const controlGet = async (p) => {
      const r = await fetch(`${fake.control}${p}`);
      if (!r.ok) throw new Error(`control ${p}: ${r.status}`);
      return r.json();
    };
    // A free port is picked, then released and bound by the UI; if something else takes it in
    // between, the UI exits at once and is started again on another port.
    let origin;
    for (let attempt = 1; ; attempt++) {
      const port = await freePort();
      origin = `http://127.0.0.1:${port}`;
      try {
        await start(
          procs,
          BIN('kc-approval-ui'),
          {
            KCA_BIND: `127.0.0.1:${port}`,
            KCA_PUBLIC_ORIGIN: origin,
            KCA_COORDINATOR_ADMIN_URL: fake.admin_url,
            KCA_OIDC_ISSUER_URL: fake.idp_url,
            KCA_OIDC_AUTHORIZE_URL: `${fake.idp_url}/authorize`,
            KCA_OIDC_TOKEN_URL: `${fake.idp_url}/token`,
            KCA_OIDC_CLIENT_ID: fake.idp_client_id,
            RUST_LOG: 'warn,kc_approval_ui=info',
            ...(opts.env || {}),
          },
          // tracing prints "listening" on stdout.
          /listening/,
        );
        break;
      } catch (e) {
        if (attempt >= 3 || !/cannot bind|in use/i.test(String(e.message))) throw e;
      }
    }
    return { origin, fake, control, controlGet, stop };
  } catch (e) {
    stop();
    throw e;
  }
}

exports.test = base.test.extend({
  stack: async ({}, use) => {
    const s = await startStack();
    try {
      await use(s);
    } finally {
      s.stop();
    }
  },
  // Use the stack's origin as the baseURL, so it equals KCA_PUBLIC_ORIGIN exactly.
  baseURL: async ({ stack }, use) => use(stack.origin),
});
exports.expect = base.expect;
exports.startStack = startStack;
// For the fixtures that start other processes (two-ui-cluster.js).
exports.helpers = { BIN, freePort, start, killGroup, live };

// "Acting for others" against a real KubeClaw: the owner's program makes a direct tool call that parks on an approval; an operator
// lets a second user (the delegate) decide for the owner; the delegate signs in to kc-approval-ui, sees the request with its
// arguments on the "Acting for others" page, approves it, and the tool call completes. Then the owner signs in and sees who decided.
//
// Same cluster and fixture as two-ui.spec.js (see two-ui-cluster.js: it creates the delegate, gives it `invoke` on the gated tool and its credential (a delegate decides only with every resource the call needs) and
// makes the access grant through `kubeclaw-admin access-grant create`). Needs a core with delegated access and
// `KUBECLAW_AGENT_RUN_API=true`. NOT run in the fake-backed suite: written against the fixture's helpers, to be run by hand.
const { test, expect } = require('./two-ui-cluster');

const T = (page, id) => page.getByTestId(id);
const escapeRe = (s) => String(s).replace(/[.*+?^${}()|[\]\\]/g, '\\$&');
let seq = 0;
const newMarker = (what) => `deleg-${what}-${Date.now()}-${(seq += 1)}`;

const contexts = [];
test.afterEach(async () => {
  for (const c of contexts.splice(0)) await c.close();
});

// kc-approval-ui, signed in through its real login form as `who` ({ user, password }).
async function openApprovals(browser, cluster, who) {
  const context = await browser.newContext();
  contexts.push(context);
  const page = await context.newPage();
  await page.goto(`${cluster.approvals.origin}/login`);
  await T(page, 'username').fill(who.user);
  await T(page, 'password').fill(who.password);
  await T(page, 'login-submit').click();
  await expect(T(page, 'me')).toHaveText(who.user);
  await expect(T(page, 'conn')).toHaveText('live');
  return page;
}

// The caller's side: the coordinator's API with the owner's ordinary key.
async function api(cluster, method, path, body) {
  const r = await fetch(`${cluster.api.url}${path}`, {
    method,
    headers: { authorization: `Bearer ${cluster.api.key}`, ...(body ? { 'content-type': 'application/json' } : {}) },
    body: body ? JSON.stringify(body) : undefined,
    signal: AbortSignal.timeout(40_000),
  });
  const text = await r.text();
  let json = null;
  try {
    json = JSON.parse(text);
  } catch {
    /* not JSON */
  }
  return { status: r.status, json, text };
}

async function waitRun(cluster, path, label, done) {
  let last = null;
  for (let i = 0; i < 240; i++) {
    last = await api(cluster, 'GET', path);
    if (last.status === 200 && done(last.json)) return last.json;
    await new Promise((r) => setTimeout(r, 500));
  }
  throw new Error(`${path} never became ${label}: ${last && last.text}`);
}
// `want` is a list of statuses.
const waitStatus = (cluster, path, want) => waitRun(cluster, path, want, (run) => want.includes(run.status));
// Every run object says itself when it has ended (`terminal`), whatever the final status is.
const waitTerminal = (cluster, path) => waitRun(cluster, path, 'terminal', (run) => run.terminal === true);

test('a delegate approves the owner\'s direct tool call on "Acting for others", and the owner sees who decided', async ({ browser, cluster }) => {
  const owner = { user: cluster.approvals.user, password: cluster.approvals.password };
  const delegate = { user: cluster.delegated.user, password: cluster.delegated.password };
  const marker = newMarker('approve');
  const reason = `e2e ${marker}`;

  // The operator lets the delegate decide for the owner (and, with it, see the owner's approvals).
  const grantId = cluster.delegated.grant(['approvals_decide'], reason);
  expect(grantId).toBeTruthy();

  // The owner's program asks for the gated tool with approvals: the call parks on an approval.
  const before = cluster.jobs();
  const begun = await api(cluster, 'POST', '/v1/tool-calls', { tool: cluster.tools.gated, arguments: { path: `/get?m=${marker}` }, approvals: true });
  expect(begun.status, begun.text).toBe(202);
  const path = `/v1/tool-calls/${begun.json.id}`;
  const parked = await waitStatus(cluster, path, ['waiting']);
  expect(parked.pending_approval_id).toBeTruthy();

  // The delegate signs in: their own Pending page has nothing, and "Acting for others" lists the owner.
  const ui = await openApprovals(browser, cluster, delegate);
  await expect(T(ui, 'pending-count')).toHaveText('0');
  await expect(T(ui, 'tab-delegated')).toBeVisible();
  await T(ui, 'tab-delegated').click();
  await expect(T(ui, 'delegated-conn')).toHaveText('live');
  await expect(T(ui, 'person-name').filter({ hasText: owner.user })).toHaveCount(1);
  await expect(T(ui, 'person').filter({ hasText: owner.user }).getByTestId('person-can')).toHaveText('You can: See approvals, Approve or decline');

  // The request is the owner's, with its arguments, and says it is a program's.
  const card = T(ui, 'delegated-cards').getByTestId('card').filter({ hasText: marker });
  await expect(card).toHaveCount(1);
  await expect(card.getByTestId('whose')).toHaveText(`A program, through the API, for ${owner.user}. No assistant chose this call.`);
  await expect(card.getByTestId('tool')).toHaveText(cluster.tools.gated);
  await expect(card.getByTestId('args')).toContainText(`"path": "/get?m=${marker}"`);
  await expect(card.getByTestId('meta')).toContainText(new RegExp(`API key${escapeRe(cluster.api.keyName)} \\(key [0-9a-f]{8}\\)`));
  await expect(card.getByTestId('readonly-note')).toBeHidden();
  // Nothing has run.
  expect(Object.keys(cluster.jobs()).filter((j) => !(j in before) && j.includes(begun.json.id))).toEqual([]);

  // Approve: the card goes, the call completes with the tool's output (from exactly one new Job).
  // Jobs are reaped soon after they finish, so the namespace is watched while the call runs.
  const started = {};
  let watching = true;
  const scan = () => {
    for (const [name, image] of Object.entries(cluster.jobs())) if (!(name in before)) started[name] = image;
  };
  const watch = (async () => {
    while (watching) {
      scan();
      await new Promise((r) => setTimeout(r, 250));
    }
  })();
  let done;
  try {
    await card.getByTestId('approve').click();
    await expect(card).toHaveCount(0);
    await expect(T(ui, 'toasts')).toContainText(`Approved: ${cluster.tools.gated} for ${owner.user}`);
    done = await waitTerminal(cluster, path);
    scan();
  } finally {
    watching = false;
    await watch;
  }
  expect([done.kind, done.status, done.terminal]).toEqual(['tool_call', 'completed', true]);
  expect(done.is_error).toBe(false);
  expect(done.result).toContain(marker);
  expect(Object.values(started).filter((image) => image.includes('tool-http-get'))).toHaveLength(1);
  // The delegate's history says they decided it.
  await expect(T(ui, 'delegated-history-item').filter({ hasText: cluster.tools.gated }).first()).toContainText('Decided by you');

  // The owner signs in: the history says who approved it, and "Who can see you" lists the delegate with the reason.
  const own = await openApprovals(browser, cluster, owner);
  await T(own, 'tab-history').click();
  await expect(T(own, 'history-item').filter({ hasText: cluster.tools.gated }).first()).toContainText(`Approved by ${delegate.user}`);
  await expect(T(own, 'history-state').first()).toHaveText('approved');
  await T(own, 'tab-delegated').click();
  const mine = T(own, 'mine-list').getByTestId('mine-item').filter({ hasText: delegate.user });
  await expect(mine).toHaveCount(1);
  await expect(mine.getByTestId('mine-can')).toHaveText('Can: See approvals, Approve or decline');
  await expect(mine.getByTestId('mine-reason')).toHaveText(`Why: ${reason}`);

  // After the operator revokes the grant, the delegate no longer acts for the owner.
  cluster.delegated.revoke(grantId);
  await ui.reload();
  await expect(T(ui, 'people-empty')).toBeVisible();
  await own.reload();
  await expect(T(own, 'mine-empty')).toBeVisible();
  await expect(T(own, 'mine-ended').getByTestId('mine-item').filter({ hasText: delegate.user })).toHaveCount(1);
});

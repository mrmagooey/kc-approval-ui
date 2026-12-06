// Approvals that reach KubeClaw with NO chat: a direct tool call (`POST /v1/tool-calls`) and an API-started agent run
// (`POST /v1/agent-runs`), both made with an API key. There is no conversation to post an "Approval needed" notice into, so
// kc-approval-ui is the only place a person sees the request. These tests check that it shows up there, with the tool and
// the arguments, and that Approve and Deny in the UI decide what the caller gets back.
//
// The caller is the test (fetch with an ordinary API key of the principal, which cannot read or decide approvals); the
// person is the same principal signed in to kc-approval-ui in a real browser. Same cluster and fixture as two-ui.spec.js.
const { test, expect } = require('./two-ui-cluster');

const T = (page, id) => page.getByTestId(id);
let seq = 0;
const newMarker = (what) => `apiapp-${what}-${Date.now()}-${(seq += 1)}`;

const contexts = [];
test.afterEach(async () => {
  for (const c of contexts.splice(0)) await c.close();
});

async function openApprovals(browser, cluster) {
  const context = await browser.newContext();
  contexts.push(context);
  const page = await context.newPage();
  await page.goto(`${cluster.approvals.origin}/login`);
  await T(page, 'username').fill(cluster.approvals.user);
  await T(page, 'password').fill(cluster.approvals.password);
  await T(page, 'login-submit').click();
  await expect(T(page, 'me')).toHaveText(cluster.approvals.user);
  await expect(T(page, 'conn')).toHaveText('live');
  await expect(page.locator('[data-testid=card], [data-testid=empty]:not([hidden])').first()).toBeVisible();
  expect(await T(page, 'card').count(), 'stale pending approvals of an earlier run: they expire, then run again').toBe(0);
  return page;
}

// The caller's side: the coordinator's API with the principal's ordinary key.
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

// Polls a run or a tool call until it is in a status of `want`, or until it is terminal.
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

// The Jobs that appear in the namespace while `during` runs, as { name: image }.
async function jobsDuring(cluster, during) {
  const before = cluster.jobs();
  const started = {};
  let watching = true;
  const scan = () => {
    for (const [name, image] of Object.entries(cluster.jobs())) if (!(name in before)) started[name] = image;
  };
  const loop = (async () => {
    while (watching) {
      scan();
      await new Promise((r) => setTimeout(r, 250));
    }
  })();
  try {
    await during();
  } finally {
    watching = false;
    await loop;
    scan();
  }
  return started;
}

const args = (marker) => ({ path: `/get?m=${marker}` });

// What every case does: the caller starts something that hits the gated tool, the request appears in the UI as a card with the
// tool and arguments while the caller's side is parked, and the person decides. Returns the caller's final object.
async function decideInUi({ cluster, ui, start, pathOf, marker, decision, describes, requestedBy, notShown }) {
  const card = T(ui, 'card');
  let final;
  const started = await jobsDuring(cluster, async () => {
    const begun = await start();
    expect(begun.status, begun.text).toBe(202);
    const path = pathOf(begun.json.id);

    // Picked up by the UI, live, with what is being asked for.
    await expect(card).toHaveCount(1);
    await expect(card.getByTestId('tool')).toHaveText(cluster.tools.gated);
    await expect(card.getByTestId('args')).toContainText(`"path": "/get?m=${marker}"`);
    await expect(card.getByTestId('meta')).toContainText(describes);
    // The card says who is behind the request: a program for a direct call (never "the assistant"), the assistant for a run.
    await expect(card.getByTestId('meta')).toContainText(requestedBy);
    for (const wrong of notShown) await expect(card.getByTestId('meta')).not.toContainText(wrong);
    // Which of the user's keys asked: the name the key was created with (and a prefix of its id), never the key.
    await expect(card.getByTestId('meta')).toContainText(new RegExp(`API key${cluster.api.keyName} \\(key [0-9a-f]{8}\\)`));
    await expect(card).not.toContainText('kcak_');
    await expect(T(ui, 'pending-count')).toHaveText('1');
    // The caller is parked on exactly this request, and nothing has run.
    const parked = await waitStatus(cluster, path, ['waiting']);
    expect(parked.pending_approval_id).toBeTruthy();
    expect(Object.keys(cluster.jobs()).filter((j) => j.includes(parked.id))).toEqual([]);
    // The caller's own key cannot read or decide it.
    const own = await api(cluster, 'GET', `/v1/approvals/${parked.pending_approval_id}`);
    expect(own.status, own.text).toBe(403);

    await card.getByTestId(decision).click();
    await expect(card).toHaveCount(0);
    await expect(T(ui, 'toasts')).toContainText(`${decision === 'approve' ? 'Approved' : 'Denied'}: ${cluster.tools.gated}`);
    final = await waitTerminal(cluster, path);
  });
  const toolJobs = Object.values(started).filter((image) => image.includes('tool-http-get'));
  expect(toolJobs, `Jobs after ${decision}: ${JSON.stringify(started)}`).toHaveLength(decision === 'approve' ? 1 : 0);
  return final;
}

test('a direct tool call waiting for approval is picked up by the UI and approved, then another is denied', async ({ browser, cluster }) => {
  const ui = await openApprovals(browser, cluster);
  const toolCall = (marker) => ({
    cluster,
    ui,
    marker,
    start: () => api(cluster, 'POST', '/v1/tool-calls', { tool: cluster.tools.gated, arguments: args(marker), approvals: true }),
    pathOf: (id) => `/v1/tool-calls/${id}`,
    describes: 'a direct tool call through the API; the call is waiting for this decision',
    requestedBy: 'Requested byA program, through the API. No assistant chose this call.',
    notShown: ['Assistant', 'No reason given', 'Written by the assistant'],
  });

  // Without `approvals: true` the gated tool is not available at all, and nothing reaches the UI.
  const refused = await api(cluster, 'POST', '/v1/tool-calls', { tool: cluster.tools.gated, arguments: args('never') });
  expect([refused.status, refused.json && refused.json.code]).toEqual([403, 'tool_not_available']);
  await expect(T(ui, 'card')).toHaveCount(0);

  const approved = newMarker('call-approved');
  const done = await decideInUi({ ...toolCall(approved), decision: 'approve' });
  expect([done.kind, done.status, done.terminal]).toEqual(['tool_call', 'completed', true]);
  expect(done.is_error).toBe(false);
  expect(done.result).toContain(approved);

  const denied = newMarker('call-denied');
  const refusedCall = await decideInUi({ ...toolCall(denied), decision: 'deny' });
  expect(refusedCall.is_error).toBe(true);
  expect(refusedCall.result).toContain('declined');
  expect(refusedCall.result).not.toContain('"url"');

  // Both decisions are in the UI's history, newest first.
  await T(ui, 'tab-history').click();
  await expect(T(ui, 'history-state').nth(0)).toHaveText('denied');
  await expect(T(ui, 'history-state').nth(1)).toHaveText('approved');
  await expect(T(ui, 'history-item').nth(0)).toContainText(cluster.tools.gated);
  await expect(T(ui, 'history-item').nth(0)).toContainText(`API key ${cluster.api.keyName} (key `);
});

test('an API-started agent run waiting for approval is picked up by the UI and approved, then another is denied', async ({ browser, cluster }) => {
  const ui = await openApprovals(browser, cluster);
  // The run's model is core's fake-llm, scripted by the task text: it calls the gated tool.
  const run = (marker) => ({
    cluster,
    ui,
    marker,
    start: () =>
      api(cluster, 'POST', '/v1/agent-runs', {
        profile: 'general',
        task: `CALL_TOOL:${cluster.tools.gated}:${JSON.stringify(args(marker))}`,
        approvals: true,
      }),
    pathOf: (id) => `/v1/agent-runs/${id}`,
    describes: 'inside subagent run general (background); the run is waiting for this decision',
    requestedBy: "Assistant's stated reason (unverified)No reason given",
    notShown: ['A program, through the API'],
  });

  const approved = newMarker('run-approved');
  const done = await decideInUi({ ...run(approved), decision: 'approve' });
  expect([done.kind, done.status, done.terminal]).toEqual(['agent_run', 'completed', true]);
  expect(done.result).toContain(approved);

  const denied = newMarker('run-denied');
  const refusedRun = await decideInUi({ ...run(denied), decision: 'deny' });
  expect(refusedRun.result).toContain('declined');
  expect(refusedRun.result).not.toContain('"url"');

  await T(ui, 'tab-history').click();
  await expect(T(ui, 'history-state').nth(0)).toHaveText('denied');
  await expect(T(ui, 'history-state').nth(1)).toHaveText('approved');
});

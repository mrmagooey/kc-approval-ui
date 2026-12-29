// The Activity tab against kca-fake: the real BFF binary, the real UI, the fake's activity API and controls.
const { test, expect, startStack } = require('./stack');
const crypto = require('node:crypto');
const net = require('node:net');
const { recordStreams, streamsOf, framesOf, watchRequests } = require('./streams');

const PASSWORD = 'correct horse';
const T = (page, id) => page.getByTestId(id);
const rows = (page) => page.getByTestId('feed-row');
const rowText = (page, text) => rows(page).filter({ hasText: text });
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
const uuid = () => crypto.randomUUID();

// Adding a user again gives it a new id, so a user is added once (turns are owned by id).
async function user(stack, username) {
  stack.users = stack.users || new Set();
  if (stack.users.has(username)) return;
  stack.users.add(username);
  await stack.control('/control/add_user', { username, password: PASSWORD });
}

async function signIn(page, stack, username = 'alice') {
  await user(stack, username);
  await page.goto('/login');
  await T(page, 'username').fill(username);
  await T(page, 'password').fill(PASSWORD);
  await T(page, 'login-submit').click();
  await expect(T(page, 'me')).toHaveText(username);
  await expect(T(page, 'conn')).toHaveText('live');
}

async function turn(stack, over = {}) {
  await user(stack, 'alice');
  const r = await stack.control('/control/activity_create_turn', {
    owner: 'alice',
    channel_instance: 'web-1',
    conversation_ref: 'room-1',
    model: 'claude-test',
    ...over,
  });
  return r.turn_id;
}

const pub = (stack, turn_id, event, extra = {}) => stack.control('/control/activity_publish', { turn_id, event, ...extra });
const end = (stack, turn_id, outcome = 'completed') => stack.control('/control/activity_end_turn', { turn_id, outcome });

// A finished tool call.
async function call(stack, id, tool, call_id, over = {}) {
  await pub(stack, id, { kind: 'tool.started', call_id, tool, ...(over.start || {}) });
  await pub(stack, id, { kind: 'tool.finished', call_id, tool, ok: true, ...(over.finish || {}) });
}

// Opens a turn view through the hash, as a link would.
async function openTurn(page, id) {
  await page.evaluate((i) => {
    location.hash = '#turn=' + i;
  }, id);
  await expect(T(page, 'turn-view')).toBeVisible();
}

async function openList(page) {
  await T(page, 'tab-activity').click();
  await expect(T(page, 'activity-list')).toBeVisible();
}

// Test timing override (D14).
async function timing(page, over) {
  await page.addInitScript((o) => {
    try {
      localStorage.setItem('kca.testTiming', '1');
    } catch (_) {
      /* ignore */
    }
    window.KCA_ACTIVITY_TIMING = o;
  }, over);
}

// CSP violations, console errors and page errors are collected for the whole spec and asserted in afterEach.
// "Failed to load resource" console lines are the browser's own report of a non-2xx answer; several tests provoke those
// on purpose (404, 429, 502), and what the page does with them is asserted there.
let watched = [];
async function watch(page) {
  const s = { page, console: [], errors: [], dialogs: [] };
  watched.push(s);
  await page.addInitScript(() => {
    window.__csp = [];
    document.addEventListener('securitypolicyviolation', (e) => window.__csp.push(e.violatedDirective + ' ' + e.blockedURI));
  });
  page.on('console', (m) => {
    if (m.type() === 'error' && !/Failed to load resource/.test(m.text())) s.console.push(m.text());
    if (/Content Security Policy/i.test(m.text())) s.console.push(m.text());
  });
  page.on('pageerror', (e) => s.errors.push(String(e)));
  page.on('dialog', (d) => {
    s.dialogs.push(d.message());
    d.dismiss().catch(() => {});
  });
}
test.beforeEach(async ({ page }) => {
  watched = [];
  await watch(page);
});
test.afterEach(async () => {
  for (const s of watched) {
    let csp = [];
    try {
      csp = await s.page.evaluate(() => window.__csp || []);
    } catch (_) {
      /* the page is gone */
    }
    expect({ csp, console: s.console, errors: s.errors, dialogs: s.dialogs }).toEqual({ csp: [], console: [], errors: [], dialogs: [] });
  }
});

// ---- tab and list -----------------------------------------------------------------------------

test('tab_appears_and_arrow_keys_rotate_the_visible_tabs', async ({ page, stack }) => {
  await signIn(page, stack);
  await expect(T(page, 'tab-activity')).toBeVisible();
  await expect(T(page, 'tab-activity')).toHaveText('Activity');
  await T(page, 'tab-pending').focus();
  const selected = (name) => expect(T(page, 'tab-' + name)).toHaveAttribute('aria-selected', 'true');
  await page.keyboard.press('ArrowRight');
  await selected('history');
  await page.keyboard.press('ArrowRight');
  await selected('activity');
  await expect(T(page, 'tab-activity')).toBeFocused();
  await expect(page.locator('#activity-view')).toBeVisible();
  // The Tools tab is hidden for this user; Acting for others is shown (the fake serves delegated access) once its probe has answered.
  await expect(T(page, 'tab-delegated')).toBeVisible();
  await page.keyboard.press('ArrowRight');
  await selected('notices');
  await page.keyboard.press('ArrowRight');
  await selected('delegated');
  await page.keyboard.press('ArrowRight');
  await selected('pending');
  await page.keyboard.press('ArrowLeft');
  await selected('delegated');
  await page.keyboard.press('ArrowLeft');
  await selected('notices');
  await page.keyboard.press('ArrowLeft');
  await selected('activity');
  await page.keyboard.press('ArrowLeft');
  await selected('history');
  await expect(page.locator('#activity-view')).toBeHidden();
});

test('list_grouped_live_first', async ({ page, stack }) => {
  // B: a live turn, then an ended one (newer). A: an ended turn, then a live one (the newest live turn overall).
  const bLive = await turn(stack, { conversation_ref: 'room-b' });
  await sleep(20);
  const bEnded = await turn(stack, { conversation_ref: 'room-b' });
  await end(stack, bEnded);
  await sleep(20);
  const aEnded = await turn(stack, { conversation_ref: 'room-a', conversation_kind: 'group' });
  await end(stack, aEnded, 'failed');
  await sleep(20);
  const aLive = await turn(stack, { conversation_ref: 'room-a', conversation_kind: 'group' });
  await signIn(page, stack);
  await openList(page);
  await expect(T(page, 'group')).toHaveCount(2);
  await expect(T(page, 'group').nth(0)).toContainText('room-a');
  await expect(T(page, 'group').nth(0)).toContainText('(group)');
  await expect(T(page, 'group').nth(1)).toContainText('room-b');
  await expect(page.locator('[data-testid=turn-row]')).toHaveCount(4);
  const order = await page.locator('[data-testid=turn-row]').evaluateAll((els) => els.map((e) => e.getAttribute('data-turn')));
  expect(order).toEqual([aLive, aEnded, bLive, bEnded]);
  await expect(page.locator(`[data-turn="${aLive}"]`)).toHaveAttribute('data-state', 'running');
  await expect(page.locator(`[data-turn="${aEnded}"]`)).toContainText('failed');
  await expect(T(page, 'activity-conn')).toHaveText('live');
});

test('nested_run_and_standalone_run', async ({ page, stack }) => {
  const parent = await turn(stack, { conversation_ref: 'room-n' });
  const child = await turn(stack, {
    conversation_ref: 'room-n',
    kind: 'agent_run',
    parent_turn_id: parent,
    run: { id: 'run-1', profile: 'researcher', mode: 'background' },
  });
  // The parent of this one was never created for this viewer.
  const orphan = await turn(stack, {
    conversation_ref: 'room-orphan',
    kind: 'agent_run',
    parent_turn_id: uuid(),
    run: { id: 'run-2', profile: 'stranger', mode: 'background' },
  });
  await signIn(page, stack);
  await openList(page);
  const kid = page.locator(`[data-turn="${child}"]`);
  await expect(kid).toHaveClass(/nested/);
  await expect(kid).toContainText('Subagent researcher');
  const order = await page.locator('[data-testid=group]', { has: page.locator(`[data-turn="${parent}"]`) }).locator('[data-testid=turn-row]').evaluateAll((els) => els.map((e) => e.getAttribute('data-turn')));
  expect(order).toEqual([parent, child]);
  const solo = page.locator(`[data-turn="${orphan}"]`);
  await expect(solo).toBeVisible();
  await expect(solo).not.toHaveClass(/nested/);
  await expect(solo).not.toContainText('stranger');
  await expect(solo).not.toContainText(/parent|Started by/i);
  // Its own conversation group.
  await expect(page.locator('[data-testid=group]', { has: solo })).toContainText('room-orphan');
  await expect(page.locator('[data-testid=group]', { has: solo }).locator('[data-testid=turn-row]')).toHaveCount(1);
});

test('list_updates_live', async ({ page, stack }) => {
  const id = await turn(stack);
  await signIn(page, stack);
  await openList(page);
  const row = page.locator(`[data-turn="${id}"]`);
  await expect(row).toContainText('0 model calls');
  await expect(T(page, 'activity-conn')).toHaveText('live');
  await pub(stack, id, { kind: 'model.finished', model_call: 1, input_tokens: 10, output_tokens: 5 });
  await expect(row).toContainText('1 model calls');
  await pub(stack, id, { kind: 'tool.started', call_id: 'c1', tool: 'http_get' });
  await expect(row).toContainText('1 open tools');
  const other = await turn(stack, { conversation_ref: 'room-new' });
  await expect(page.locator(`[data-turn="${other}"]`)).toBeVisible();
  await end(stack, other, 'completed');
  await expect(page.locator(`[data-turn="${other}"]`)).toContainText('completed');
});

test('empty_state_copy', async ({ page, stack }) => {
  await signIn(page, stack);
  await openList(page);
  await expect(page.locator('#activity-list')).toHaveText('No recent turns. Turns appear here while they run and are kept in memory for a short while.');
  await expect(T(page, 'activity-notice')).toBeHidden();
});

test('disabled_state', async ({ page, stack }) => {
  await stack.control('/control/activity_set_disabled', { disabled: true });
  const asked = [];
  page.on('request', (r) => {
    const p = new URL(r.url()).pathname;
    if (p.startsWith('/api/activity')) asked.push(p);
  });
  await signIn(page, stack);
  await T(page, 'tab-activity').click();
  await expect(T(page, 'activity-disabled')).toHaveText('Activity is off on this deployment');
  await expect(T(page, 'activity-notice')).toBeHidden();
  await expect(T(page, 'activity-list')).toBeHidden();
  await sleep(500);
  expect((await stack.controlGet('/control/activity_stream_requests')).count).toBe(0);
  expect((await stack.controlGet('/control/activity_stream_count')).count).toBe(0);
  // A turn link says the same.
  await page.evaluate(() => {
    location.hash = '#turn=' + crypto.randomUUID();
  });
  await expect(T(page, 'activity-disabled')).toBeVisible();
  await expect(T(page, 'activity-notice')).toBeHidden();
  // features.activity said so: the page never asked the activity routes at all.
  expect(asked).toEqual([]);
});

test('features.activity false alone (the routes still answer) shows the disabled state without a request', async ({ page, stack }) => {
  await stack.control('/control/set_features', { features: { activity: false } });
  const asked = [];
  page.on('request', (r) => {
    const p = new URL(r.url()).pathname;
    if (p.startsWith('/api/activity')) asked.push(p);
  });
  await signIn(page, stack);
  await T(page, 'tab-activity').click();
  await expect(T(page, 'activity-disabled')).toBeVisible();
  await expect(T(page, 'activity-list')).toBeHidden();
  await sleep(300);
  expect(asked).toEqual([]);
});

// ---- deep links -------------------------------------------------------------------------------

test('deep_link_through_login', async ({ page, stack }) => {
  const id = await turn(stack);
  await page.goto('/#turn=' + id.toUpperCase());
  await expect(page).toHaveURL(/\/login$/);
  await T(page, 'username').fill('alice');
  await T(page, 'password').fill(PASSWORD);
  await T(page, 'login-submit').click();
  await expect(T(page, 'back-link')).toBeVisible();
  await expect(T(page, 'turn-view')).toBeVisible();
  await expect(rows(page).first()).toBeVisible();
  expect(await page.evaluate(() => location.hash)).toBe('#turn=' + id);
  await expect(T(page, 'tab-activity')).toHaveAttribute('aria-selected', 'true');
  expect(await page.evaluate(() => sessionStorage.getItem('kca.deeplink'))).toBeNull();
  // The same for the list.
  await T(page, 'logout').click();
  await expect(page).toHaveURL(/\/login$/);
  await page.goto('/#activity');
  await expect(page).toHaveURL(/\/login$/);
  await T(page, 'username').fill('alice');
  await T(page, 'password').fill(PASSWORD);
  await T(page, 'login-submit').click();
  await expect(T(page, 'activity-list')).toBeVisible();
  await expect(page.locator(`[data-turn="${id}"]`)).toBeVisible();
  expect(await page.evaluate(() => location.hash)).toBe('#activity');
});

test('bad_turn_id_is_not_found_without_request', async ({ page, stack }) => {
  await signIn(page, stack);
  const reqs = [];
  page.on('request', (r) => {
    if (new URL(r.url()).pathname.startsWith('/api/activity/')) reqs.push(r.url());
  });
  const streams = async () => (await stack.controlGet('/control/activity_stream_requests')).count;
  for (const bad of ['zzz', '0123456789abcdef0123456789abcdef012', uuid() + 'x', '']) {
    await page.evaluate((b) => {
      location.hash = '#turn=' + b;
    }, bad);
    await expect(T(page, 'turn-not-found')).toHaveText('That turn was not found. It may have ended and been removed, or you may not be allowed to see it.');
    await expect(T(page, 'back-link')).toHaveAttribute('href', '#activity');
    await page.evaluate(() => {
      location.hash = '#activity';
    });
    await expect(T(page, 'activity-list')).toBeVisible();
    await expect(T(page, 'activity-conn')).toHaveText('live');
  }
  // A 35-character id (one short of a UUID) and a bad id with nothing else open.
  const short = uuid().slice(0, 35);
  await expect.poll(streams).toBeGreaterThan(0); // the list opened its stream
  reqs.length = 0;
  const before = await streams();
  await page.evaluate((b) => {
    location.hash = '#turn=' + b;
  }, short);
  await expect(T(page, 'turn-not-found')).toBeVisible();
  await sleep(300);
  expect(reqs).toEqual([]);
  expect(await streams()).toBe(before);
});

test('unknown_turn_is_not_found_with_link', async ({ page, stack }) => {
  await signIn(page, stack);
  await openTurn(page, uuid());
  await expect(T(page, 'turn-not-found')).toContainText('That turn was not found.');
  await expect(T(page, 'back-link')).toHaveText('All activity');
  await T(page, 'back-link').click();
  await expect(T(page, 'activity-list')).toBeVisible();
});

test('stale_approval_fetch_is_dropped_when_navigating_to_a_turn', async ({ page, stack }) => {
  const id = await turn(stack);
  await call(stack, id, 'http_get', 'c1');
  await signIn(page, stack);
  const ap = uuid();
  let release;
  const gate = new Promise((r) => {
    release = r;
  });
  let seen = false;
  await page.route('**/api/approvals/' + ap, async (route) => {
    seen = true;
    await gate;
    await route.continue();
  });
  await page.evaluate((i) => {
    location.hash = '#approval=' + i;
  }, ap);
  await expect.poll(() => seen).toBe(true);
  await openTurn(page, id);
  await expect(rowText(page, 'Network: http_get')).toBeVisible();
  const done = page.waitForResponse((r) => r.url().endsWith('/api/approvals/' + ap));
  release();
  await done;
  await sleep(300);
  expect(await page.evaluate(() => location.hash)).toBe('#turn=' + id);
  await expect(T(page, 'turn-view')).toBeVisible();
  await expect(rowText(page, 'Network: http_get')).toBeVisible();
  await expect(T(page, 'deeplink-notice')).toBeHidden();
});

// ---- the turn view and the map ----------------------------------------------------------------

const station = (page, id) => page.locator(`svg g[data-station="${id}"]`);

test('map_draws_eight_stations_and_stations_light', async ({ page, stack }) => {
  const id = await turn(stack);
  await call(stack, id, 'http_get', 'c1');
  await call(stack, id, 'rag__query', 'c2');
  await call(stack, id, 'kubeclaw/read_attachment', 'c3');
  await call(stack, id, 'kubeclaw/sandbox_exec', 'c4');
  await signIn(page, stack);
  await openTurn(page, id);
  await expect(page.locator('svg g.am-node')).toHaveCount(8);
  await expect(page.locator('svg g.am-node text.am-label').filter({ hasText: /^(You|Model|Memory|Files|Shell|Network|Agents|Hooks)$/ })).toHaveText([
    'You', 'Model', 'Memory', 'Files', 'Shell', 'Network', 'Agents', 'Hooks',
  ]);
  for (const [s, name] of [['network', 'Network'], ['memory', 'Memory'], ['files', 'Files'], ['shell', 'Shell']]) {
    await expect(station(page, s).locator('text')).toHaveText([name, '1']);
    await expect(rowText(page, name + ': ')).toHaveCount(1);
  }
  await expect(rowText(page, 'Network: http_get')).toBeVisible();
  await expect(rowText(page, 'Memory: rag__query')).toBeVisible();
  await expect(rowText(page, 'Files: kubeclaw/read_attachment')).toBeVisible();
  await expect(rowText(page, 'Shell: kubeclaw/sandbox_exec')).toBeVisible();
  await expect(station(page, 'hooks').locator('text')).toHaveText(['Hooks']);
  await expect(page.locator('svg[role=img]')).toHaveAttribute('aria-label', 'Activity map: 4 calls, 0 running, 0 faults, context 0%');
  await expect(page.locator('svg title')).toHaveText('Activity map: 4 calls, 0 running, 0 faults, context 0%');
});

test('guard_refusal_marks_hooks_and_fault_persists', async ({ page, stack }) => {
  const id = await turn(stack);
  await signIn(page, stack);
  await openTurn(page, id);
  await pub(stack, id, { kind: 'tool.started', call_id: 'g1', tool: 'files__delete' });
  await pub(stack, id, { kind: 'tool.finished', call_id: 'g1', tool: 'files__delete', ok: false, refused_by: 'guard', code: 'guard_refused' });
  await expect(station(page, 'hooks').locator('text.am-fill-ground')).toHaveText('1');
  await expect(rowText(page, 'Hooks: files__delete refused by guard')).toBeVisible();
  await call(stack, id, 'http_get', 'c9');
  await call(stack, id, 'rag__query', 'c10');
  await expect(rowText(page, 'Memory: rag__query')).toBeVisible();
  await expect(station(page, 'hooks').locator('text.am-fill-ground')).toHaveText('1');
  await expect(page.locator('svg[role=img]')).toHaveAttribute('aria-label', /1 faults/);
});

test('egress_denied_shows_refusals_on_a_failed_tool_row', async ({ page, stack }) => {
  const id = await turn(stack);
  await signIn(page, stack);
  await openTurn(page, id);
  const long = 'a'.repeat(60) + '.example:443';
  const bidi = 'evil\u202e.example:80';
  await pub(stack, id, { kind: 'tool.started', call_id: 'n1', tool: 'http_get' });
  await pub(stack, id, {
    kind: 'tool.finished', call_id: 'n1', tool: 'http_get', ok: false, code: 'upstream',
    egress_denied: { count: 3, items: [{ dest: long, reason: 'not_admitted', source: 'broker' }, { dest: bidi, reason: 'not_admitted', source: 'cni' }] },
  });
  const row = rowText(page, 'Network: http_get');
  await expect(row.getByTestId('row-egress')).toContainText('Network refused: 3');
  const items = row.getByTestId('row-egress-item');
  await expect(items).toHaveCount(2);
  await expect(items.nth(0)).toHaveText('a'.repeat(48) + '\u2026 \u2014 not_admitted');
  await expect(items.nth(0)).toHaveAttribute('title', long);
  await expect(items.nth(1)).toContainText('evil\\u202E.example:80');
  await expect(items.nth(1)).not.toContainText('\u202e');
});

test('egress_denied_at_status_level_shows_reasons_without_dest', async ({ page, stack }) => {
  const id = await turn(stack, { level: 'status' });
  await signIn(page, stack);
  await openTurn(page, id);
  await pub(stack, id, { kind: 'tool.started', call_id: 'n2', tool: 'http_get' });
  await pub(stack, id, { kind: 'tool.finished', call_id: 'n2', tool: 'http_get', ok: false, code: 'upstream', egress_denied: { count: 1, items: [{ dest: 'secret.example:443', reason: 'not_admitted', source: 'broker' }] } });
  const row = rowText(page, 'Network: http_get');
  await expect(row.getByTestId('row-egress')).toContainText('Network refused: 1');
  const item = row.getByTestId('row-egress-item');
  await expect(item).toHaveText('not_admitted');
  await expect(item).not.toHaveAttribute('title', /.+/);
  await expect(page.locator('body')).not.toContainText('secret.example');
});

test('clock_hands_while_a_call_runs_and_stop_after_finish', async ({ page, stack }) => {
  const id = await turn(stack);
  await signIn(page, stack);
  await openTurn(page, id);
  const hands = page.locator('svg g[data-under="network"] circle[stroke-dasharray="1 1"]');
  await expect(hands).toHaveCount(0);
  await pub(stack, id, { kind: 'tool.started', call_id: 'c1', tool: 'http_get' });
  await expect(hands).toHaveCount(2);
  await expect(rowText(page, 'Network: http_get ...')).toBeVisible();
  await expect(page.getByTestId('now-line')).toContainText('Now: Network: http_get');
  await pub(stack, id, { kind: 'tool.finished', call_id: 'c1', tool: 'http_get', ok: true });
  await expect(hands).toHaveCount(0);
  await expect(page.getByTestId('now-line')).toContainText('Now: Idle');
});

test('context_ring_goes_amber_then_red', async ({ page, stack }) => {
  const id = await turn(stack, { window: 200000 });
  await signIn(page, stack);
  await openTurn(page, id);
  const ring = (p) => page.locator(`svg circle[stroke-dasharray="${p} 100"]`);
  await pub(stack, id, { kind: 'model.finished', model_call: 1, input_tokens: 138000, output_tokens: 10 });
  await expect(ring(69)).toHaveClass(/am-stroke-ash/);
  await expect(page.locator('svg text', { hasText: /^69%$/ })).toBeVisible();
  await pub(stack, id, { kind: 'model.finished', model_call: 2, input_tokens: 140000, output_tokens: 10 });
  await expect(ring(70)).toHaveClass(/am-stroke-accent/);
  await pub(stack, id, { kind: 'model.finished', model_call: 3, input_tokens: 180000, output_tokens: 10 });
  await expect(ring(90)).toHaveClass(/am-stroke-red/);
  await expect(page.getByTestId('now-line')).toContainText('90%');
});

test('open_task_wording', async ({ page, stack }) => {
  const id = await turn(stack);
  await pub(stack, id, { kind: 'task.started', task_id: 't1', source: 'capability', tool: 'rag__index' });
  await signIn(page, stack);
  await openTurn(page, id);
  const row = rowText(page, 'task started');
  await expect(row).toHaveCount(1);
  await expect(row).toContainText('Memory: task started');
  await expect(row).toContainText('outcome not reported here');
  await expect(row).not.toContainText(/running/i);
  await expect(page.getByTestId('now-line')).toContainText('Now: Idle');
  // The map draws nothing for it: no clock hands, no count of running calls.
  await expect(page.locator('svg circle[stroke-dasharray="1 1"]')).toHaveCount(0);
  await pub(stack, id, { kind: 'task.settled', task_id: 't1', status: 'completed' });
  await expect(rowText(page, 'Memory: task completed')).toBeVisible();
  await expect(rowText(page, 'task started')).toHaveCount(0);
});

test('approval_link_only_for_owner', async ({ browser, page, stack }) => {
  await user(stack, 'bob');
  await signIn(page, stack);
  const ap = await stack.control('/control/create_approval', {
    owner: 'alice',
    tool: 'files__delete',
    arguments: { path: '/x' },
    ttl_secs: 300,
  });
  const other = await stack.control('/control/create_approval', { owner: 'alice', tool: 'mail__send', arguments: {}, ttl_secs: 300 });
  const id = await turn(stack);
  await pub(stack, id, { kind: 'approval.created', approval: { id: ap.id, tool: 'files__delete', status: 'pending', parked: true } });
  await stack.control('/control/activity_set_level', { turn_id: id, user: 'bob', level: 'status' });
  await openTurn(page, id);
  const row = rowText(page, 'waiting for approval: files__delete');
  await expect(row).toContainText('parked: the conversation will continue after the decision');
  const link = row.getByTestId('row-link');
  await expect(link).toHaveText('Review approval');
  await expect(link).toHaveAttribute('href', '#approval=' + ap.id);
  await link.click();
  await expect(T(page, 'tab-pending')).toHaveAttribute('aria-selected', 'true');
  await expect(page.locator(`[data-testid=card][data-id="${ap.id}"]`)).toHaveClass(/linked/);
  await expect(page.locator(`[data-testid=card][data-id="${other.id}"]`)).not.toHaveClass(/linked/);

  // Bob sees the row (status level) but gets no approval id, hence no link.
  const ctx = await browser.newContext({ baseURL: stack.origin });
  const bob = await ctx.newPage();
  try {
    await signIn(bob, stack, 'bob');
    await bob.goto('/#turn=' + id);
    const brow = bob.getByTestId('feed-row').filter({ hasText: 'waiting for approval: files__delete' });
    await expect(brow).toBeVisible();
    await expect(brow.getByTestId('row-link')).toHaveCount(0);
    await expect(bob.locator('a[href^="#approval="]')).toHaveCount(0);
    await expect(bob.getByText('Details are not available for this turn.')).toBeVisible();
  } finally {
    await ctx.close();
  }
});

test('status_level_note', async ({ page, stack }) => {
  const id = await turn(stack, { level: 'status' });
  await call(stack, id, 'http_get', 'c1', {
    start: { rationale: 'because', arguments_json: '{"url":"https://example.com"}' },
    finish: { result_text: 'secret' },
  });
  await signIn(page, stack);
  await openList(page);
  await expect(page.locator(`[data-turn="${id}"]`)).toContainText('details hidden');
  await openTurn(page, id);
  await expect(rowText(page, 'Network: http_get')).toBeVisible();
  await expect(page.getByText('Details are not available for this turn.')).toBeVisible();
  await expect(page.getByRole('button', { name: 'Details' })).toHaveCount(0);
  await expect(page.locator('body')).not.toContainText('secret');
});

// ---- detail -----------------------------------------------------------------------------------

test('detail_expand_arguments_rationale_result', async ({ page, stack }) => {
  const id = await turn(stack);
  await call(stack, id, 'http_get', 'c1', {
    start: { rationale: 'Fetch the page the user asked for', arguments_json: '{"url":"https://example.com/a","retries":2,"nested":{"k":[1,2]}}' },
    finish: { result_text: 'HTTP 200\nbody line' },
  });
  await call(stack, id, 'rag__query', 'c2', { start: { arguments_json: '{"q":"x"}' } });
  await signIn(page, stack);
  await openTurn(page, id);
  const row = rowText(page, 'Network: http_get');
  const btn = row.getByRole('button', { name: 'Details' });
  await expect(btn).toHaveAttribute('aria-expanded', 'false');
  await expect(row.getByTestId('row-details')).toHaveCount(0);
  await btn.click();
  await expect(btn).toHaveAttribute('aria-expanded', 'true');
  const panel = row.getByTestId('row-details');
  await expect(panel).toContainText("Assistant's stated reason (unverified)");
  await expect(panel).toContainText('Fetch the page the user asked for');
  await expect(panel.locator('.json')).toContainText('"url": "https://example.com/a"');
  await expect(panel.locator('.json')).toContainText('"retries": 2');
  await expect(panel).toContainText('Result');
  await expect(panel.locator('pre.activity-result')).toHaveText('HTTP 200\nbody line');
  expect(await btn.getAttribute('aria-controls')).toBe(await panel.getAttribute('id'));
  // One open at a time.
  const other = rowText(page, 'Memory: rag__query');
  await other.getByRole('button', { name: 'Details' }).click();
  await expect(page.getByTestId('row-details')).toHaveCount(1);
  await expect(other.getByTestId('row-details')).toContainText('"q": "x"');
  await expect(btn).toHaveAttribute('aria-expanded', 'false');
});

test('hostile_result_and_arguments_render_inert', async ({ page, stack }) => {
  const result = '<script>window.__pwn=1</script><img src=x onerror="window.__pwn=2">\n</pre><svg onload="window.__pwn=3">';
  // Core cuts arguments at 4 KiB; a value of more than 4 KiB in one string (bytes) fits only with multi-byte characters.
  const wide = '<img src=x onerror=window.__pwn=4>' + '\u20ac'.repeat(1500);
  const big = '<img src=x onerror=window.__pwn=6>' + 'A'.repeat(5 * 1024);
  const bidi = 'evil\u202etool';
  const id = await turn(stack, { conversation_ref: 'room\u202ex' });
  await pub(stack, id, { kind: 'tool.started', call_id: 'h1', tool: 'http_get', rationale: '</script><b>r\u202e</b>', arguments_json: JSON.stringify({ ['k\u202e']: wide, s: '<script>window.__pwn=5</script>' }) });
  await pub(stack, id, { kind: 'tool.finished', call_id: 'h1', tool: 'http_get', ok: true, result_text: result });
  await call(stack, id, bidi, 'h2');
  // More than core would send (it cuts at 4 KiB): the page keeps what it can bound and shows no tree.
  await call(stack, id, 'rag__query', 'h3', { start: { arguments_json: JSON.stringify({ q: big }) } });
  await signIn(page, stack);
  await openTurn(page, id);
  await expect(rowText(page, 'Network: http_get')).toBeVisible();
  const scripts = await page.locator('script').count();
  const row = rowText(page, 'Network: http_get');
  await row.getByRole('button', { name: 'Details' }).click();
  await expect(row.locator('pre.activity-result')).toHaveText(result);
  await expect(row.getByTestId('row-details').locator('blockquote')).toHaveText('</script><b>r\\u202E</b>');
  await expect(row.getByTestId('expand')).toBeVisible();
  await row.getByTestId('expand').click();
  await expect(row.locator('.json')).toContainText('\u20ac'.repeat(200));
  await expect(row.locator('.json')).toContainText('<img src=x onerror=window.__pwn=4>');
  const oversized = rowText(page, 'Memory: rag__query');
  await oversized.getByRole('button', { name: 'Details' }).click();
  await expect(oversized.getByTestId('row-details')).toContainText('Arguments could not be displayed.');
  await expect(oversized.getByTestId('row-details')).not.toContainText('__pwn=6');
  expect(await page.locator('script').count()).toBe(scripts);
  // No element came out of the text.
  expect(await page.locator('#turn-view img, #turn-view b, #turn-view svg[onload], #turn-view script').count()).toBe(0);
  expect(await page.evaluate(() => window.__pwn)).toBeUndefined();
  // The bidi override is shown escaped in rows, in the header and in the map; the raw character is nowhere.
  await expect(rowText(page, 'evil\\u202Etool')).toBeVisible();
  await expect(page.locator('.turn-conv')).toContainText('room\\u202Ex');
  expect(await page.evaluate(() => document.body.textContent.includes('\u202e'))).toBe(false);
  expect(await page.evaluate(() => [...document.querySelectorAll('svg *')].flatMap((e) => [...e.attributes]).some((a) => a.value.includes('<')))).toBe(false);
  expect(await page.evaluate(() => document.querySelectorAll('svg [style], #turn-view [style]').length)).toBe(0);
});

test('arguments_truncated_note', async ({ page, stack }) => {
  const id = await turn(stack);
  await call(stack, id, 'http_get', 'c1', {
    start: { arguments_json: '', arguments_truncated: true },
    finish: { result_text: 'partial', result_truncated: true },
  });
  await signIn(page, stack);
  await openTurn(page, id);
  const row = rowText(page, 'Network: http_get');
  await row.getByRole('button', { name: 'Details' }).click();
  const panel = row.getByTestId('row-details');
  await expect(panel).toContainText('Arguments were cut at 4 KiB and are not shown.');
  await expect(panel.locator('.json')).toHaveCount(0);
  await expect(panel).toContainText('Result was cut at 4 KiB.');
  await expect(panel.locator('pre.activity-result')).toHaveText('partial');
});

test('dropped_shows_banner_and_removes_detail', async ({ page, stack }) => {
  const id = await turn(stack);
  await call(stack, id, 'http_get', 'c1', { start: { arguments_json: '{"a":1}' }, finish: { result_text: 'r' } });
  await signIn(page, stack);
  await openTurn(page, id);
  const row = rowText(page, 'Network: http_get');
  await expect(row.getByRole('button', { name: 'Details' })).toBeVisible();
  await expect(T(page, 'activity-banner')).toHaveCount(0);
  await stack.control('/control/activity_drop', { turn_id: id });
  await expect(T(page, 'activity-banner')).toHaveText('Some detail was removed to save memory.');
  await expect(row).toContainText('detail removed to save memory');
  await expect(row.getByRole('button', { name: 'Details' })).toHaveCount(0);
  // A reload shows the same.
  await page.reload();
  await expect(T(page, 'activity-banner')).toHaveText('Some detail was removed to save memory.');
  await expect(rowText(page, 'Network: http_get')).toContainText('detail removed to save memory');
});

test('detail_dropped_event_shows_the_note', async ({ page, stack }) => {
  const id = await turn(stack);
  await pub(stack, id, { kind: 'tool.started', call_id: 'd1', tool: 'http_get', detail_dropped: true });
  await pub(stack, id, { kind: 'tool.finished', call_id: 'd1', tool: 'http_get', ok: true, detail_dropped: true });
  await signIn(page, stack);
  await openTurn(page, id);
  await expect(rowText(page, 'Network: http_get')).toContainText('detail removed to save memory');
  await expect(page.getByRole('button', { name: 'Details' })).toHaveCount(0);
});

// ---- the stream -------------------------------------------------------------------------------

// A TCP proxy in front of the UI, so a test can cut open connections and refuse new ones (a stream that drops).
async function behindProxy() {
  const free = () =>
    new Promise((resolve) => {
      const l = net.createServer();
      l.listen(0, '127.0.0.1', () => {
        const { port } = l.address();
        l.close(() => resolve(port));
      });
    });
  const upstream = await free();
  const socks = new Set();
  // While held, a new connection is accepted and kept waiting (the browser sees a slow server, not a refusal).
  let hold = false;
  const held = [];
  // The Last-Event-ID of every activity stream request, read off the wire (null: none sent).
  const streamRequests = [];
  const link = (c) => {
    const u = net.connect(upstream, '127.0.0.1');
    c.on('data', (chunk) => {
      const t = chunk.toString('latin1');
      if (/^GET \/api\/activity\/events/.test(t)) streamRequests.push((t.match(/\r\nlast-event-id: *([^\r]+)/i) || [])[1] || null);
    });
    for (const x of [c, u]) {
      socks.add(x);
      x.on('error', () => {});
      x.on('close', () => {
        socks.delete(x);
        c.destroy();
        u.destroy();
      });
    }
    c.pipe(u);
    u.pipe(c);
  };
  const server = net.createServer((c) => {
    if (hold) {
      c.on('error', () => {});
      held.push(c);
    } else link(c);
  });
  await new Promise((r) => server.listen(0, '127.0.0.1', r));
  const origin = `http://127.0.0.1:${server.address().port}`;
  const stack = await startStack({ env: { KCA_BIND: `127.0.0.1:${upstream}`, KCA_PUBLIC_ORIGIN: origin } });
  return {
    stack,
    origin,
    streamRequests,
    // Cuts every open connection and holds new ones until resume().
    cut() {
      hold = true;
      for (const x of socks) x.destroy();
    },
    resume() {
      hold = false;
      for (const c of held.splice(0)) if (!c.destroyed) link(c);
    },
    async close() {
      hold = true;
      for (const x of [...socks, ...held]) x.destroy();
      server.close();
      stack.stop();
    },
  };
}

test('reconnect_with_replay_and_with_forced_snapshot_give_same_feed', async ({ browser }) => {
  const px = await behindProxy();
  const { stack } = px;
  const ctx = await browser.newContext({ baseURL: px.origin });
  const page = await ctx.newPage();
  await watch(page);
  try {
    const id = await turn(stack);
    for (let i = 0; i < 3; i++) await call(stack, id, i % 2 ? 'rag__query' : 'http_get', 'a' + i);
    await signIn(page, stack);
    const asked = px.streamRequests;
    await openTurn(page, id);
    await expect(T(page, 'activity-conn')).toHaveText('live');
    await expect(rows(page)).toHaveCount(4);
    // One event over the open stream, so the browser holds a Last-Event-ID to reconnect with.
    await call(stack, id, 'kubeclaw/list_tasks', 'live0');
    await expect(rows(page)).toHaveCount(5);

    const fresh = async () => {
      const p = await ctx.newPage();
      try {
        await p.goto('/#turn=' + id);
        await expect.poll(async () => (await p.getByTestId('feed-row').allInnerTexts()).length).toBeGreaterThan(0);
        await expect(p.getByTestId('activity-conn')).toHaveText('live');
        return await p.getByTestId('feed-row').allInnerTexts();
      } finally {
        await p.close();
      }
    };
    // The stream is cut, events pile up while it is down, then the browser reconnects by itself.
    const outage = async (n, tag) => {
      px.cut();
      await expect(T(page, 'activity-conn')).toHaveText('reconnecting');
      for (let i = 0; i < n; i++) await call(stack, id, i % 2 ? 'kubeclaw/read_attachment' : 'kubeclaw/sandbox_exec', tag + i);
      px.resume();
      await expect(T(page, 'activity-conn')).toHaveText('live', { timeout: 20_000 });
    };

    // A: the fake still holds what the page missed, so the stream replays it.
    const before = asked.length;
    await outage(2, 'b');
    expect(asked.length).toBeGreaterThan(before);
    expect(asked.at(-1)).toMatch(/^[0-9A-Za-z]+-\d+$/); // the browser asked with Last-Event-ID
    await expect.poll(async () => (await rows(page).allInnerTexts()).length).toBe(1 + 3 + 1 + 2);
    const viaReplay = await rows(page).allInnerTexts();
    expect(viaReplay).toEqual(await fresh());

    // B: the replay floor has moved past what the page last saw: reset and snapshot, and the page refetches.
    await stack.control('/control/activity_set_buffer', { max: 1 });
    await outage(3, 'c');
    await expect.poll(async () => (await rows(page).allInnerTexts()).length).toBe(1 + 3 + 1 + 2 + 3);
    const viaSnapshot = await rows(page).allInnerTexts();
    expect(viaSnapshot).toEqual(await fresh());
    expect(viaSnapshot.length).toBeGreaterThan(viaReplay.length);
  } finally {
    await ctx.close();
    await px.close();
  }
});

test('a forced reset refreshes the list from the snapshot with no reconnect', async ({ page, stack }) => {
  await recordStreams(page);
  const id = await turn(stack);
  await signIn(page, stack);
  await openList(page);
  const row = page.locator(`[data-turn="${id}"]`);
  await expect(row).toContainText('0 model calls');
  await expect(row).not.toContainText('details hidden');
  await expect(T(page, 'activity-conn')).toHaveText('live');
  // The level changes without any event: only the snapshot after the reset can show it.
  await stack.control('/control/activity_set_level', { turn_id: id, user: 'alice', level: 'status' });
  await stack.control('/control/activity_emit_reset', { reason: 'lagged' });
  await expect(row).toContainText('details hidden');
  await expect(T(page, 'activity-conn')).toHaveText('live');
  const types = (await framesOf(page, '/api/activity/events')).map((f) => f.type);
  expect(types.slice(-2)).toEqual(['reset', 'snapshot']);
  expect(await streamsOf(page, '/api/activity/events')).toBe(1);
  expect((await stack.controlGet('/control/activity_stream_requests')).count).toBe(1);
  // It keeps following.
  const other = await turn(stack, { conversation_ref: 'room-after' });
  await expect(page.locator(`[data-turn="${other}"]`)).toBeVisible();
});

test('a forced reset reloads the turn from the snapshot with no reconnect', async ({ page, stack }) => {
  await recordStreams(page);
  const id = await turn(stack);
  await call(stack, id, 'http_get', 'c1', { start: { rationale: 'because' } });
  await signIn(page, stack);
  await openTurn(page, id);
  await expect(T(page, 'activity-conn')).toHaveText('live');
  await expect(rowText(page, 'Network: http_get')).toBeVisible();
  await expect(page.getByText('Details are not available for this turn.')).toHaveCount(0);
  // No event says the level changed: the turn is read again after the reset's snapshot.
  await stack.control('/control/activity_set_level', { turn_id: id, user: 'alice', level: 'status' });
  await stack.control('/control/activity_emit_reset', { reason: 'unknown_id' });
  await expect(page.getByText('Details are not available for this turn.')).toBeVisible();
  await expect(T(page, 'activity-conn')).toHaveText('live');
  expect(await streamsOf(page, '/api/activity/events')).toBe(1);
  // Later events still arrive over the same stream.
  await call(stack, id, 'kubeclaw/read_attachment', 'c3');
  await expect(rowText(page, 'Files: kubeclaw/read_attachment')).toBeVisible();
  expect(await streamsOf(page, '/api/activity/events')).toBe(1);
});

test('a dropped activity stream resumes with Last-Event-ID and shows no duplicates', async ({ page, stack }) => {
  await recordStreams(page);
  const reqs = watchRequests(page, '/api/activity/events');
  const id = await turn(stack);
  await call(stack, id, 'http_get', 'c1');
  await signIn(page, stack);
  await openTurn(page, id);
  await expect(T(page, 'activity-conn')).toHaveText('live');
  await call(stack, id, 'rag__query', 'c2');
  await expect(rowText(page, 'Memory: rag__query')).toBeVisible();
  const seen = (await framesOf(page, '/api/activity/events')).filter((f) => f.type !== 'snapshot').pop().id;
  expect(seen).toMatch(/^[0-9a-f]+-\d+$/);
  const rowsBefore = (await rows(page).allInnerTexts()).length;
  // Core drops the stream; two calls happen before the browser comes back by itself (about 3 s).
  await stack.control('/control/activity_drop_streams', {});
  await call(stack, id, 'kubeclaw/read_attachment', 'c3');
  await call(stack, id, 'kubeclaw/list_tasks', 'c4');
  await expect(rowText(page, 'Files: kubeclaw/read_attachment')).toBeVisible({ timeout: 20_000 });
  await expect(rowText(page, 'kubeclaw/list_tasks')).toBeVisible();
  await expect.poll(() => reqs.some((r) => r.lastEventId === seen)).toBe(true);
  expect(await streamsOf(page, '/api/activity/events')).toBe(1);
  // Each missed event once, in order, and no second snapshot.
  const frames = await framesOf(page, '/api/activity/events');
  expect(frames.filter((f) => f.type === 'snapshot')).toHaveLength(1);
  const ids = frames.filter((f) => f.type !== 'snapshot').map((f) => f.id);
  expect(new Set(ids).size).toBe(ids.length);
  expect((await rows(page).allInnerTexts()).length).toBe(rowsBefore + 2);
});

test('session_expired on the activity stream sends the user to sign in', async ({ page, stack }) => {
  await stack.control('/control/set_keepalive', { ms: 200 });
  const id = await turn(stack);
  await signIn(page, stack);
  await openTurn(page, id);
  await expect(T(page, 'activity-conn')).toHaveText('live');
  await stack.control('/control/expire_tokens', { username: 'alice' });
  await expect(page).toHaveURL(/\/login\?reason=expired$/, { timeout: 15_000 });
  await expect(T(page, 'login-banner')).toContainText('Your session has ended');
});

test('evicted_turn_banner', async ({ page, stack }) => {
  const id = await turn(stack);
  await call(stack, id, 'http_get', 'c1');
  await signIn(page, stack);
  await openTurn(page, id);
  await expect(T(page, 'activity-conn')).toHaveText('live');
  await stack.control('/control/activity_evict', { turn_id: id });
  await expect(T(page, 'activity-banner')).toHaveText('This turn was removed from memory.');
  await expect(rowText(page, 'Network: http_get')).toBeVisible();
  await expect.poll(async () => (await stack.controlGet('/control/activity_stream_count')).count).toBe(0);
});

test('session_expiry_returns_to_login', async ({ page, stack }) => {
  // The upstream token is not known to the test: it is issued with a short life and the fake re-checks it at each keepalive.
  await stack.control('/control/set_token_ttl', { ms: 2500 });
  await stack.control('/control/set_keepalive', { ms: 400 });
  const id = await turn(stack);
  await page.goto('/login');
  await T(page, 'username').fill('alice');
  await T(page, 'password').fill(PASSWORD);
  await T(page, 'login-submit').click();
  await expect(T(page, 'me')).toHaveText('alice');
  await openTurn(page, id);
  await expect(page).toHaveURL(/\/login\?reason=expired$/, { timeout: 20_000 });
  await expect(T(page, 'login-banner')).toContainText('Your session has ended');
});

test('polling_fallback_on_429_and_recovery', async ({ page, stack }) => {
  await timing(page, { pollMs: 300, retryMs: 1500 });
  const id = await turn(stack);
  await call(stack, id, 'http_get', 'c1');
  await stack.control('/control/activity_set_stream_cap', { cap: 0 });
  await signIn(page, stack);
  const polls = [];
  const streams = [];
  page.on('request', (r) => {
    const p = new URL(r.url()).pathname;
    if (p === '/api/activity/turns/' + id) polls.push(Date.now());
    if (p === '/api/activity/events') streams.push(Date.now());
  });
  await openTurn(page, id);
  await expect(T(page, 'activity-notice')).toHaveText('live updates paused (too many open tabs)');
  await expect(T(page, 'activity-conn')).toBeHidden();
  await expect(rowText(page, 'Network: http_get')).toBeVisible();
  const t0 = Date.now();
  const n0 = polls.length;
  const s0 = streams.length;
  await sleep(2000);
  expect(polls.length - n0).toBeGreaterThanOrEqual(3);
  // Retries of the stream only: one every ~1.5 s (each costs a request and a probe).
  expect(streams.length - s0).toBeLessThanOrEqual(4);
  expect(Date.now() - t0).toBeGreaterThanOrEqual(2000);
  // A published event arrives through polling.
  await call(stack, id, 'rag__query', 'c2');
  await expect(rowText(page, 'Memory: rag__query')).toBeVisible();
  // Lift the cap: the retry succeeds, the chip says live and the notice goes.
  await stack.control('/control/activity_set_stream_cap', { cap: 4 });
  await expect(T(page, 'activity-conn')).toHaveText('live', { timeout: 10_000 });
  await expect(T(page, 'activity-notice')).toBeHidden();
  const after = polls.length;
  await sleep(1000);
  expect(polls.length - after).toBeLessThanOrEqual(1);
  await call(stack, id, 'kubeclaw/read_attachment', 'c3');
  await expect(rowText(page, 'Files: kubeclaw/read_attachment')).toBeVisible();
});

test('unavailable_notice_and_retry', async ({ page, stack }) => {
  await timing(page, { unavailableMs: 400 });
  const id = await turn(stack);
  await signIn(page, stack);
  await stack.control('/control/fail_next', { path: '/v1/activity/turns', status: 502 });
  await openList(page);
  await expect(T(page, 'activity-notice')).toHaveText('Activity is unavailable right now. Retrying.');
  await expect(page.locator(`[data-turn="${id}"]`)).toBeVisible({ timeout: 15_000 });
  await expect(T(page, 'activity-notice')).toBeHidden();
  expect((await stack.controlGet('/control/injected_count')).count).toBe(1);
});

// ---- ended turns with work still open (core erratum E8) ----------------------------------------

test('ended_turn_with_open_task_keeps_its_stream_and_takes_task_settled', async ({ page, stack }) => {
  const id = await turn(stack);
  await call(stack, id, 'http_get', 'c1');
  await pub(stack, id, { kind: 'task.started', task_id: 'job-1', source: 'capability', tool: 'rag__index' });
  await end(stack, id, 'completed');
  await signIn(page, stack);
  await openTurn(page, id);
  await expect(rowText(page, 'task started')).toBeVisible();
  await expect(rowText(page, 'answer sent')).toBeVisible();
  await expect(T(page, 'activity-conn')).toHaveText('live');
  await expect.poll(async () => (await stack.controlGet('/control/activity_stream_count')).count).toBe(1);
  await pub(stack, id, { kind: 'task.settled', task_id: 'job-1', status: 'completed' });
  await expect(rowText(page, 'Memory: task completed')).toBeVisible();
  await expect(rowText(page, 'task started')).toHaveCount(0);
});

test('ended_turn_with_open_approval_takes_approval_resolved', async ({ page, stack }) => {
  const id = await turn(stack);
  const ap = uuid();
  await pub(stack, id, { kind: 'approval.created', approval: { id: ap, tool: 'files__delete', status: 'pending' } });
  await end(stack, id, 'completed');
  await signIn(page, stack);
  await openTurn(page, id);
  await expect(rowText(page, 'waiting for approval: files__delete')).toBeVisible();
  await expect(T(page, 'activity-conn')).toHaveText('live');
  await pub(stack, id, { kind: 'approval.resolved', approval: { id: ap, tool: 'files__delete', status: 'approved' } });
  await expect(rowText(page, 'approval approved: files__delete')).toBeVisible();
  await expect(rowText(page, 'waiting for approval')).toHaveCount(0);
});

test('live_ended_turn_closes_its_stream', async ({ page, stack }) => {
  const id = await turn(stack);
  await call(stack, id, 'http_get', 'c1');
  await signIn(page, stack);
  await openTurn(page, id);
  await expect(T(page, 'activity-conn')).toHaveText('live');
  await expect.poll(async () => (await stack.controlGet('/control/activity_stream_count')).count).toBe(1);
  await end(stack, id, 'completed');
  await expect(rowText(page, 'answer sent')).toBeVisible();
  await expect.poll(async () => (await stack.controlGet('/control/activity_stream_count')).count).toBe(0);
  await expect(T(page, 'activity-conn')).toBeHidden();
});

test('failed_turn_with_pending_approval_keeps_its_stream_and_takes_a_late_resolution', async ({ page, stack }) => {
  const id = await turn(stack);
  const ap = uuid();
  await signIn(page, stack);
  await openTurn(page, id);
  await expect(T(page, 'activity-conn')).toHaveText('live');
  await pub(stack, id, { kind: 'approval.created', approval: { id: ap, tool: 'files__delete', status: 'pending' } });
  await expect(rowText(page, 'waiting for approval: files__delete')).toBeVisible();
  await end(stack, id, 'failed');
  await expect(rowText(page, 'waiting for approval')).toHaveCount(0);
  await sleep(500);
  await expect.poll(async () => (await stack.controlGet('/control/activity_stream_count')).count).toBe(1);
  await pub(stack, id, { kind: 'approval.resolved', approval: { id: ap, tool: 'files__delete', status: 'denied' } });
  await expect(rowText(page, 'files__delete').filter({ hasText: /denied|declined|rejected/ })).toBeVisible();
  await expect.poll(async () => (await stack.controlGet('/control/activity_stream_count')).count).toBe(0);
});

test('ended_turn_with_nothing_open_has_no_stream', async ({ page, stack }) => {
  const id = await turn(stack);
  await call(stack, id, 'http_get', 'c1');
  await end(stack, id, 'completed');
  await signIn(page, stack);
  await openTurn(page, id);
  await expect(rowText(page, 'answer sent')).toBeVisible();
  await expect(T(page, 'activity-conn')).toBeHidden();
  await expect.poll(async () => (await stack.controlGet('/control/activity_stream_count')).count).toBe(0);
  await sleep(500);
  expect((await stack.controlGet('/control/activity_stream_count')).count).toBe(0);
});

// ---- the map ----------------------------------------------------------------------------------

test('inbound_pulse_is_drawn_from_you_toward_the_core', async ({ page, stack }) => {
  const id = await turn(stack);
  await signIn(page, stack);
  await openTurn(page, id);
  await expect(T(page, 'activity-conn')).toHaveText('live');
  // The end of the turn is an inbound entry (it starts at You) and is fresh for about a second after it arrives.
  await end(stack, id, 'completed');
  const handle = await page.waitForFunction(() => {
    const m = document.querySelector('svg circle[fill="none"] > animateMotion');
    return m ? m.getAttribute('path') : null;
  }, null, { timeout: 5000, polling: 'raf' });
  const path = await handle.jsonValue();
  const nums = path.match(/-?\d+(\.\d+)?/g).map(Number);
  const [sx, sy, ex, ey] = nums;
  // You is the top station (x 230, y about 48), the core is at (230, 212): the path starts up at You and ends by the core.
  expect(Math.abs(sx - 230)).toBeLessThan(25);
  expect(sy).toBeLessThan(110);
  expect(ey).toBeGreaterThan(sy + 40);
  expect(ey).toBeLessThan(212);
});

test('reduced_motion_has_no_animate_motion', async ({ page, stack }) => {
  await page.emulateMedia({ reducedMotion: 'reduce' });
  const id = await turn(stack);
  await call(stack, id, 'rag__query', 'c0');
  await pub(stack, id, { kind: 'tool.started', call_id: 'c1', tool: 'http_get' });
  await signIn(page, stack);
  await openTurn(page, id);
  await expect(page.locator('svg g[data-under="network"] circle[stroke-dasharray="1 1"]')).toHaveCount(2);
  await expect(page.locator('svg animateMotion')).toHaveCount(0);
  await expect(page.locator('svg [data-beat]')).toHaveCount(0);
  await pub(stack, id, { kind: 'tool.finished', call_id: 'c1', tool: 'http_get', ok: true });
  await call(stack, id, 'kubeclaw/sandbox_exec', 'c2');
  await expect(rowText(page, 'Shell: kubeclaw/sandbox_exec')).toBeVisible();
  await expect(page.locator('svg animateMotion')).toHaveCount(0);
});

function ratioOf(page) {
  return page.evaluate(() => {
    const lum = (c) => {
      const [r, g, b] = c.match(/[\d.]+/g).slice(0, 3).map((v) => {
        const s = Number(v) / 255;
        return s <= 0.03928 ? s / 12.92 : Math.pow((s + 0.055) / 1.055, 2.4);
      });
      return 0.2126 * r + 0.7152 * g + 0.0722 * b;
    };
    const ground = getComputedStyle(document.querySelector('svg rect.am-fill-ground')).fill;
    const out = [];
    for (const t of document.querySelectorAll('svg .am-label')) {
      const f = getComputedStyle(t).fill;
      if (f === ground) continue; // text on a coloured badge (fault counts) is checked by its own badge
      const a = lum(f);
      const b = lum(ground);
      out.push({ text: t.textContent, fill: f, ground, ratio: (Math.max(a, b) + 0.05) / (Math.min(a, b) + 0.05) });
    }
    return out;
  });
}

for (const scheme of ['light', 'dark']) {
  test(`contrast_${scheme}`, async ({ page, stack }) => {
    await page.emulateMedia({ colorScheme: scheme });
    const id = await turn(stack, { window: 1000 });
    await pub(stack, id, { kind: 'model.finished', model_call: 1, input_tokens: 300, output_tokens: 1 });
    await call(stack, id, 'http_get', 'c1');
    await pub(stack, id, { kind: 'tool.started', call_id: 'r1', tool: 'rag__query' });
    await pub(stack, id, { kind: 'tool.started', call_id: 'r2', tool: 'rag__query' });
    await signIn(page, stack);
    await openTurn(page, id);
    await expect(station(page, 'memory').locator('text.am-fill-hot')).toHaveText('×2'); // lit labels and badges are drawn
    const all = await ratioOf(page);
    expect(all.length).toBeGreaterThan(10);
    const bad = all.filter((r) => r.ratio < 4.5);
    expect(bad).toEqual([]);
  });
}

test('mobile_width_no_horizontal_scroll', async ({ page, stack }) => {
  await page.setViewportSize({ width: 375, height: 700 });
  const parent = await turn(stack, { conversation_ref: 'a-conversation-ref-that-is-quite-long-indeed-0123456789' });
  const child = await turn(stack, {
    conversation_ref: 'a-conversation-ref-that-is-quite-long-indeed-0123456789',
    kind: 'agent_run',
    parent_turn_id: parent,
    run: { id: 'r', profile: 'a-very-long-profile-name-for-a-subagent-run', mode: 'background' },
  });
  await call(stack, parent, 'rag__query_with_a_rather_long_tool_name_that_goes_on_and_on', 'c1', { start: { arguments_json: '{"q":"' + 'x'.repeat(300) + '"}' } });
  await signIn(page, stack);
  const noScroll = () => page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth);
  await openList(page);
  await expect(page.locator(`[data-turn="${child}"]`)).toBeVisible();
  expect(await noScroll()).toBe(true);
  await openTurn(page, parent);
  await expect(rows(page).first()).toBeVisible();
  await rows(page).first().getByRole('button', { name: 'Details' }).click();
  await expect(page.getByTestId('row-details')).toBeVisible();
  expect(await noScroll()).toBe(true);
  expect(await page.evaluate(() => document.querySelector('svg.am-map').getBoundingClientRect().width)).toBeLessThanOrEqual(375);
});

test('no_csp_violations_or_console_errors', async ({ page, stack }) => {
  // The shared afterEach asserts zero violations; this one drives the whole tab first.
  const r = await page.request.get('/');
  expect(r.headers()['content-security-policy']).toBe("default-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'");
  const id = await turn(stack);
  await call(stack, id, 'http_get', 'c1', { start: { rationale: 'why', arguments_json: '{"a":1}' }, finish: { result_text: 'ok' } });
  await pub(stack, id, { kind: 'model.finished', model_call: 1, input_tokens: 150000, output_tokens: 5 });
  await signIn(page, stack);
  await openList(page);
  await openTurn(page, id);
  await rowText(page, 'Network: http_get').getByRole('button', { name: 'Details' }).click();
  await expect(page.getByTestId('row-details')).toBeVisible();
  await expect(page.locator('svg g.am-node')).toHaveCount(8);
  await end(stack, id, 'completed');
  await expect(rowText(page, 'answer sent')).toBeVisible();
  await page.evaluate(() => {
    location.hash = '#activity';
  });
  await expect(T(page, 'activity-list')).toBeVisible();
});

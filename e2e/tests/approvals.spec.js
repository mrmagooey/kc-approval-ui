const http = require('node:http');
const { test, expect, startStack, helpers } = require('./stack');
const { recordStreams, streamsOf, framesOf, watchRequests, startCuttableStack } = require('./streams');

const PASSWORD = 'correct horse';
const T = (page, id) => page.getByTestId(id);
const cards = (page) => T(page, 'card');

async function addUser(stack, username = 'alice') {
  await stack.control('/control/add_user', { username, password: PASSWORD });
}

async function signIn(page, stack, username = 'alice') {
  await addUser(stack, username);
  await page.goto('/login');
  await T(page, 'username').fill(username);
  await T(page, 'password').fill(PASSWORD);
  await T(page, 'login-submit').click();
  await expect(T(page, 'me')).toHaveText(username);
  await expect(T(page, 'conn')).toHaveText('live');
}

async function approval(stack, extra = {}) {
  return stack.control('/control/create_approval', {
    owner: 'alice',
    tool: 'files__delete',
    arguments: { path: '/data/old.csv' },
    ttl_secs: 120,
    reasons: [{ kind: 'approval_tools' }, { kind: 'guard_ask', guard: 'policy-guard', message: 'deletes data' }],
    source: { kind: 'capability', capability: 'files' },
    ...extra,
  });
}

const card = (page, id) => page.locator(`[data-testid=card][data-id="${id}"]`);

test('local login, and an unauthenticated visit goes to the login page', async ({ page, stack }) => {
  await addUser(stack);
  await page.goto('/');
  await expect(page).toHaveURL(/\/login$/);
  await expect(T(page, 'login-banner')).toBeHidden();
  await T(page, 'username').fill('alice');
  await T(page, 'password').fill('wrong');
  await T(page, 'login-submit').click();
  await expect(T(page, 'login-error')).toContainText('Sign-in failed');
  await T(page, 'password').fill(PASSWORD);
  await T(page, 'login-submit').click();
  await expect(page).toHaveURL(/\/$/);
  await expect(T(page, 'me')).toHaveText('alice');
  await expect(T(page, 'session-end')).toContainText('session ends');
  await expect(T(page, 'empty')).toBeVisible();
});

test('login throttling shows the wait', async ({ page, stack }) => {
  await addUser(stack);
  await stack.control('/control/set_login_throttle', { after_failures: 1, retry_after_secs: 30 });
  await page.goto('/login');
  await T(page, 'username').fill('alice');
  await T(page, 'password').fill('wrong');
  await T(page, 'login-submit').click();
  await expect(T(page, 'login-error')).toContainText('Sign-in failed');
  await T(page, 'password').fill('wrong');
  await T(page, 'login-submit').click();
  await expect(T(page, 'login-error')).toContainText('Too many sign-in attempts');
});

test('OIDC login through the fake IdP', async ({ page, stack }) => {
  await stack.control('/control/add_user', { sub: 'carol' });
  await stack.control('/control/idp', { default_sub: 'carol' });
  await page.goto('/login');
  await expect(T(page, 'oidc-login')).toBeVisible();
  await T(page, 'oidc-login').click();
  await expect(page).toHaveURL(/\/$/);
  await expect(T(page, 'me')).toContainText('carol');
  await expect(T(page, 'conn')).toHaveText('live');
});

test('a card appears live with its details and arguments', async ({ page, stack }) => {
  await signIn(page, stack);
  await expect(cards(page)).toHaveCount(0);
  const a = await approval(stack, { rewritten_by: 'redactor', conversation_ref: 'room-42', channel_instance: 'web-1' });
  const c = card(page, a.id);
  await expect(c).toBeVisible();
  await expect(c.getByTestId('tool')).toHaveText('files__delete');
  await expect(c.getByTestId('meta')).toContainText('capability files');
  await expect(c.getByTestId('meta')).toContainText('room-42');
  await expect(c.getByTestId('meta')).toContainText('web-1');
  await expect(c.getByTestId('meta')).toContainText(`sha256:${a.arguments_sha256.slice(0, 12)}`);
  await expect(c.getByTestId('reasons')).toContainText('Guard policy-guard asked: deletes data');
  await expect(c.getByTestId('reasons')).toContainText('Arguments rewritten by guard redactor');
  await expect(c.getByTestId('args')).toContainText('"path": "/data/old.csv"');
  await expect(c.getByTestId('countdown')).toContainText('expires in');
  await expect(c.getByTestId('approve')).toBeEnabled();
  await expect(page).toHaveTitle('(1) Approvals');
  await expect(T(page, 'pending-count')).toHaveText('1');
  await expect(page.getByText("Approvals you don't decide time out in kubeclaw")).toBeVisible();
});

test('approvals pending before the page opened appear from the snapshot', async ({ page, stack }) => {
  await addUser(stack);
  const a = await approval(stack);
  await page.goto('/login');
  await T(page, 'username').fill('alice');
  await T(page, 'password').fill(PASSWORD);
  await T(page, 'login-submit').click();
  await expect(card(page, a.id)).toBeVisible();
});

test('approve removes the card and the decision is recorded', async ({ page, stack }) => {
  await signIn(page, stack);
  const a = await approval(stack);
  await card(page, a.id).getByTestId('approve').click();
  await expect(cards(page)).toHaveCount(0);
  await expect(T(page, 'toasts')).toContainText('Approved: files__delete');
  await expect(page).toHaveTitle('Approvals');
  await T(page, 'tab-history').click();
  await expect(T(page, 'history-item')).toHaveCount(1);
  await expect(T(page, 'history-state')).toHaveText('approved');
});

test('history rows show the run label of a request asked inside a subagent run', async ({ page, stack }) => {
  await signIn(page, stack);
  const run = await approval(stack, { tool: 'mail__send', agent_run: { id: 'run-1', profile: 'researcher', mode: 'background' }, parked: true });
  await approval(stack, { tool: 'files__delete' });
  await card(page, run.id).getByTestId('approve').click();
  await expect(cards(page)).toHaveCount(1);
  await cards(page).first().getByTestId('deny').click();
  await expect(cards(page)).toHaveCount(0);
  await T(page, 'tab-history').click();
  await expect(T(page, 'history-item')).toHaveCount(2);
  const labelled = T(page, 'history-item').filter({ hasText: 'mail__send' });
  await expect(labelled).toContainText('inside subagent run researcher (background)');
  await expect(labelled).not.toContainText('waiting for this decision');
  await expect(T(page, 'history-item').filter({ hasText: 'files__delete' })).not.toContainText('inside subagent run');
});

test('a request made with an API key names that key on the card and in the history', async ({ page, stack }) => {
  await signIn(page, stack);
  const api_key = { id: '0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0', name: 'ci-pipeline' };
  const keyed = await approval(stack, { tool: 'mail__send', agent_run: { id: 'run-1', profile: 'kubeclaw-tool-call', mode: 'background', api_key }, parked: true });
  const plain = await approval(stack, { tool: 'files__delete', agent_run: { id: 'run-2', profile: 'researcher', mode: 'background' }, parked: true });
  const meta = card(page, keyed.id).getByTestId('meta');
  await expect(meta).toContainText('API keyci-pipeline (key 0f1e2d3c)');
  await expect(meta).toContainText('Requested byA program, through the API.');
  // A request no key made (a signed-in session, or a chat turn) has no such line.
  await expect(card(page, plain.id).getByTestId('meta')).not.toContainText('API key');
  await card(page, keyed.id).getByTestId('approve').click();
  await card(page, plain.id).getByTestId('deny').click();
  await expect(cards(page)).toHaveCount(0);
  await T(page, 'tab-history').click();
  await expect(T(page, 'history-item').filter({ hasText: 'mail__send' })).toContainText('API key ci-pipeline (key 0f1e2d3c)');
  await expect(T(page, 'history-item').filter({ hasText: 'files__delete' })).not.toContainText('API key');
});

test('deny removes the card', async ({ page, stack }) => {
  await signIn(page, stack);
  const a = await approval(stack);
  await card(page, a.id).getByTestId('deny').click();
  await expect(cards(page)).toHaveCount(0);
  await expect(T(page, 'toasts')).toContainText('Denied: files__delete');
  await T(page, 'tab-history').click();
  await expect(T(page, 'history-state')).toHaveText('denied');
});

test('keyboard: Enter approves, and focus moves to the next card, then to the page', async ({ page, stack }) => {
  await signIn(page, stack);
  const a = await approval(stack, { tool: 'first_made' });
  await expect(card(page, a.id)).toBeVisible();
  const b = await approval(stack, { tool: 'second_made' });
  // Newest first: b is on top.
  await expect(cards(page).first()).toHaveAttribute('data-id', b.id);
  const approve = card(page, b.id).getByTestId('approve');
  await expect(approve).toBeEnabled();
  await approve.focus();
  await expect(approve).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(card(page, b.id)).toHaveCount(0);
  await expect(card(page, a.id).getByTestId('tool')).toBeFocused();
  await expect(T(page, 'toasts')).toContainText('Approved: second_made');
  await expect(card(page, a.id).getByTestId('approve')).toBeEnabled();
  await card(page, a.id).getByTestId('deny').focus();
  await page.keyboard.press('Enter');
  await expect(cards(page)).toHaveCount(0);
  await expect(page.locator('#main')).toBeFocused();
});

test('buttons and regions have distinct accessible names and disabled Approve says why', async ({ page, stack }) => {
  await signIn(page, stack);
  const a = await approval(stack, { tool: 'tool_a', arguments: { big: 'x'.repeat(5000) } });
  const b = await approval(stack, { tool: 'tool_b' });
  await expect(card(page, b.id).getByTestId('approve')).toBeEnabled();
  await expect(page.getByRole('button', { name: 'Approve tool_a' })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Deny tool_a' })).toBeVisible();
  await expect(page.getByRole('button', { name: 'Approve tool_b' })).toBeEnabled();
  await expect(page.getByRole('region', { name: 'Arguments tool_a' })).toBeVisible();
  await expect(page.getByRole('region', { name: 'Arguments tool_b' })).toBeVisible();
  await expect(page.getByRole('heading', { name: 'tool_a' })).toBeVisible();
  const approveA = page.getByRole('button', { name: 'Approve tool_a' });
  await expect(approveA).toBeDisabled();
  await expect(approveA).toHaveAccessibleDescription(/Show all of every collapsed value/);
  await page.getByRole('region', { name: 'Arguments tool_a' }).getByRole('button', { name: /show all/ }).click();
  await expect(approveA).toBeEnabled();
  await expect(approveA).toHaveAccessibleDescription('');
  await expect(card(page, a.id).getByTestId('card-status')).toHaveAttribute('role', 'status');
});

test('a 202 shows "recorded, waiting" until the late resolve arrives', async ({ page, stack }) => {
  await signIn(page, stack);
  await stack.control('/control/set_decision_delay', { ms: 1500 });
  const a = await approval(stack);
  const c = card(page, a.id);
  await c.getByTestId('approve').click();
  await expect(c.getByTestId('card-status')).toContainText('Recorded, waiting for confirmation');
  await expect(c.getByTestId('approve')).toBeDisabled();
  await expect(c.getByTestId('deny')).toBeDisabled();
  await expect(cards(page)).toHaveCount(0);
  await expect(T(page, 'toasts')).toContainText('Approved: files__delete');
});

test('a 202 that never resolves gives the card back after 30 s and Check again re-fetches', async ({ page, stack }) => {
  await page.clock.install();
  await signIn(page, stack);
  await stack.control('/control/set_decision_delay', { ms: 600000 });
  const a = await approval(stack, { ttl_secs: 3600 });
  const c = card(page, a.id);
  await expect(c.getByTestId('approve')).toBeEnabled();
  let gets = 0;
  page.on('request', (r) => {
    if (r.method() === 'GET' && r.url().endsWith(`/api/approvals/${a.id}`)) gets += 1;
  });
  await c.getByTestId('approve').click();
  await expect(c.getByTestId('card-status')).toContainText('Recorded, waiting for confirmation');
  await expect(c.getByTestId('approve')).toBeDisabled();
  await page.clock.fastForward(31_000);
  await expect(c.getByTestId('card-status')).toContainText('Decision sent; check History');
  await expect(c.getByTestId('approve')).toBeEnabled();
  await expect(c.getByTestId('deny')).toBeEnabled();
  // A snapshot that still lists it as pending does not lock it again.
  await stack.control('/control/emit_reset');
  await expect(T(page, 'conn')).toHaveText('live');
  await expect(c.getByTestId('approve')).toBeEnabled();
  await c.getByTestId('recheck').click();
  await expect.poll(() => gets).toBe(1);
  await expect(c.getByTestId('card-status')).toContainText('Still pending');
  await expect(c.getByTestId('approve')).toBeEnabled();
});

test('409 not_pending shows "already <status>" and removes the card', async ({ page, stack }) => {
  await signIn(page, stack);
  const a = await approval(stack);
  await stack.control('/control/fail_next', {
    path: `/v1/approvals/${a.id}/decision`,
    status: 409,
    body: { code: 'not_pending', message: 'no longer pending', status: 'expired' },
  });
  await card(page, a.id).getByTestId('approve').click();
  await expect(T(page, 'toasts')).toContainText('Already expired: files__delete');
  await expect(cards(page)).toHaveCount(0);
});

test('409 arguments_mismatch re-fetches, re-renders the new arguments, holds Approve 2 s and re-gates a big value', async ({ page, stack }) => {
  await signIn(page, stack);
  const a = await approval(stack);
  const c = card(page, a.id);
  await expect(c.getByTestId('approve')).toBeEnabled();
  // The arguments change upstream behind the card's back (no event is sent for that).
  await stack.control('/control/set_arguments', { id: a.id, arguments: { path: '/data/CHANGED', blob: 'B'.repeat(5000) } });
  const posted = [];
  page.on('request', (r) => {
    if (r.method() === 'POST' && r.url().endsWith('/decision')) posted.push(r.postDataJSON());
  });
  const clickedAt = Date.now();
  await c.getByTestId('approve').click();
  await expect(c.getByTestId('card-status')).toContainText('Arguments changed, review again');
  await expect(c.getByTestId('args')).toContainText('/data/CHANGED');
  await expect(c.getByTestId('args')).not.toContainText('/data/old.csv');
  await expect(c.getByTestId('expand')).toHaveText('show all (5000 bytes)');
  await expect(c.getByTestId('approve')).toBeDisabled();
  await expect(c.getByTestId('deny')).toBeEnabled();
  await c.getByTestId('expand').click();
  // Enabled only after both the 2 s hold and the expansion.
  await expect(c.getByTestId('approve')).toBeEnabled();
  expect(Date.now() - clickedAt).toBeGreaterThanOrEqual(1900);
  await c.getByTestId('approve').click();
  await expect(cards(page)).toHaveCount(0);
  await expect(T(page, 'toasts')).toContainText('Approved: files__delete');
  expect(posted).toHaveLength(2);
  expect(posted[0].arguments_sha256).toBe(a.arguments_sha256);
  expect(posted[1].arguments_sha256).not.toBe(a.arguments_sha256);
  expect(posted[1].decision).toBe('approve');
});

test('409 not_pending with status pending waits for the confirmation; a missing status does not print "undefined"', async ({ page, stack }) => {
  await signIn(page, stack);
  const a = await approval(stack);
  const c = card(page, a.id);
  await expect(c.getByTestId('approve')).toBeEnabled();
  await stack.control('/control/fail_next', {
    path: `/v1/approvals/${a.id}/decision`,
    status: 409,
    body: { code: 'not_pending', message: 'in progress', status: 'pending' },
  });
  await c.getByTestId('approve').click();
  await expect(c.getByTestId('card-status')).toContainText('already in progress, waiting for confirmation');
  await expect(c.getByTestId('approve')).toBeDisabled();
  await stack.control('/control/resolve', { id: a.id, state: 'approved', resolution: 'api' });
  await expect(cards(page)).toHaveCount(0);

  const b = await approval(stack, { tool: 'second' });
  await stack.control('/control/fail_next', {
    path: `/v1/approvals/${b.id}/decision`,
    status: 409,
    body: { code: 'not_pending', message: 'gone' },
  });
  await card(page, b.id).getByTestId('approve').click();
  await expect(T(page, 'toasts')).toContainText('Already resolved: second');
  await expect(T(page, 'toasts')).not.toContainText('undefined');
});

test('numbers and members are shown exactly as sent (fake -> UI -> browser)', async ({ page, stack }) => {
  await signIn(page, stack);
  const a = await stack.control('/control/create_approval', {
    owner: 'alice',
    tool: 'exact',
    ttl_secs: 120,
    arguments_raw:
      '{"big":9007199254740993,"price":1.10,"z":-0,"e":1E+2,"u":18446744073709551615,"2":"a","1":"b","1":"dup"}',
  });
  const c = card(page, a.id);
  const args = c.getByTestId('args');
  await expect(args).toContainText('"big": 9007199254740993');
  const text = await args.evaluate((n) => n.textContent);
  for (const lexeme of ['9007199254740993', '1.10', '-0', '1E+2', '18446744073709551615']) {
    expect(text).toContain(': ' + lexeme);
  }
  expect(text).not.toContain('9007199254740992');
  // Wire order, duplicates kept.
  expect(text.indexOf('"2"')).toBeLessThan(text.indexOf('"1"'));
  expect(text.match(/"1":/g)).toHaveLength(2);
  // And it can be approved: the digest the UI sends is the one it was given.
  await expect(c.getByTestId('approve')).toBeEnabled();
  await c.getByTestId('approve').click();
  await expect(cards(page)).toHaveCount(0);
});

test('a decision whose answer is lost says it may not have been recorded', async ({ page, stack }) => {
  await signIn(page, stack);
  const a = await approval(stack);
  const c = card(page, a.id);
  await expect(c.getByTestId('approve')).toBeEnabled();
  await page.route('**/decision', (route) => route.abort());
  await c.getByTestId('approve').click();
  await expect(c.getByTestId('card-status')).toContainText('may not have been recorded; check History');
  await expect(c.getByTestId('card-status')).not.toContainText('was not recorded');
  await expect(c.getByTestId('approve')).toBeEnabled();
});

test('a bare 401 on a decision or a detail load goes to the login page', async ({ page, stack }) => {
  await signIn(page, stack);
  const a = await approval(stack);
  const c = card(page, a.id);
  await expect(c.getByTestId('approve')).toBeEnabled();
  await page.route('**/decision', (route) => route.fulfill({ status: 401, json: { code: 'unauthorized', message: 'x' } }));
  await c.getByTestId('approve').click();
  await expect(page).toHaveURL(/\/login\?reason=expired$/);
});

test('a pending detail without arguments or digest is a load failure with both buttons disabled', async ({ page, stack }) => {
  await signIn(page, stack);
  const a = await approval(stack);
  await expect(card(page, a.id).getByTestId('approve')).toBeEnabled();
  const b = await approval(stack, { tool: 'broken' });
  await page.route(`**/api/approvals/${b.id}`, async (route) => {
    const meta = await (await route.fetch()).json();
    delete meta.arguments;
    await route.fulfill({ json: meta });
  });
  await page.reload();
  const c = card(page, b.id);
  await expect(c.getByTestId('retry')).toBeVisible();
  await expect(c.getByTestId('approve')).toBeDisabled();
  await expect(c.getByTestId('deny')).toBeDisabled();
  const d = await approval(stack, { tool: 'garbled' });
  await page.route(`**/api/approvals/${d.id}`, (route) => route.fulfill({ status: 200, contentType: 'application/json', body: '{"status":"pending",' }));
  await page.reload();
  await expect(card(page, d.id).getByTestId('retry')).toBeVisible();
  await expect(card(page, d.id).getByTestId('approve')).toBeDisabled();
  await expect(card(page, d.id).getByTestId('deny')).toBeDisabled();
});

test('history keeps loaded pages and offers a refresh when something resolves', async ({ page, stack }) => {
  await signIn(page, stack);
  for (let i = 0; i < 27; i++) {
    const a = await approval(stack, { tool: `bulk_${i}` });
    await stack.control('/control/resolve', { id: a.id, state: 'denied', resolution: 'api' });
  }
  await T(page, 'tab-history').click();
  await T(page, 'history-more').click();
  await expect(T(page, 'history-item')).toHaveCount(27);
  const n = await approval(stack, { tool: 'late' });
  await expect(card(page, n.id)).toHaveCount(1);
  await stack.control('/control/resolve', { id: n.id, state: 'approved', resolution: 'api' });
  await expect(T(page, 'history-refresh')).toBeVisible();
  await expect(T(page, 'history-item')).toHaveCount(27);
  await T(page, 'history-refresh').click();
  await expect(T(page, 'history-refresh')).toBeHidden();
  await expect(T(page, 'history-item')).toHaveCount(25);
  await expect(T(page, 'history-item').first()).toContainText('late');
});

test('the expiry countdown ticks, reaches "expired" and gates the buttons', async ({ page, stack }) => {
  // The fake expires approvals itself at their ttl, so the client clock is moved instead of waiting.
  await page.clock.install();
  await signIn(page, stack);
  const a = await approval(stack, { ttl_secs: 120 });
  const c = card(page, a.id);
  await expect(c.getByTestId('countdown')).toHaveText(/^expires in 1:5\d$|^expires in 2:00$/);
  await expect(c.getByTestId('approve')).toBeEnabled();
  await page.clock.fastForward(61_000);
  await expect(c.getByTestId('countdown')).toHaveText(/^expires in 0:[0-5]\d$/);
  await page.clock.fastForward(60_000);
  await expect(c.getByTestId('countdown')).toHaveText('expired');
  await expect(c.getByTestId('approve')).toBeDisabled();
  await expect(c.getByTestId('deny')).toBeDisabled();
  await expect(c.getByTestId('card-status')).toContainText('expired');
  // kubeclaw reports the expiry: the card goes.
  await stack.control('/control/resolve', { id: a.id, state: 'expired', resolution: 'timeout' });
  await expect(cards(page)).toHaveCount(0);
});

test('an approval that expires in real time is removed when kubeclaw reports it', async ({ page, stack }) => {
  await signIn(page, stack);
  const a = await approval(stack, { ttl_secs: 2 });
  await expect(card(page, a.id)).toBeVisible();
  await expect(card(page, a.id)).toHaveCount(0);
  await T(page, 'tab-history').click();
  await expect(T(page, 'history-state')).toHaveText('expired');
});

test('resolving elsewhere removes the card', async ({ page, stack }) => {
  await signIn(page, stack);
  const a = await approval(stack);
  await expect(card(page, a.id)).toBeVisible();
  await stack.control('/control/resolve', { id: a.id, state: 'approved', resolution: 'channel' });
  await expect(cards(page)).toHaveCount(0);
  await expect(T(page, 'toasts')).toContainText('Approved: files__delete');
});

test('history filter and paging', async ({ page, stack }) => {
  await signIn(page, stack);
  const ids = [];
  for (let i = 0; i < 4; i++) ids.push((await approval(stack, { tool: `tool_${i}` })).id);
  await card(page, ids[0]).getByTestId('approve').click();
  await expect(card(page, ids[0])).toHaveCount(0);
  await card(page, ids[1]).getByTestId('deny').click();
  await expect(card(page, ids[1])).toHaveCount(0);
  await stack.control('/control/resolve', { id: ids[2], state: 'expired', resolution: 'timeout' });
  await stack.control('/control/resolve', { id: ids[3], state: 'cancelled', resolution: 'turn_cancelled' });
  await expect(cards(page)).toHaveCount(0);

  await T(page, 'tab-history').click();
  const items = T(page, 'history-item');
  await expect(items).toHaveCount(4);
  const filter = T(page, 'history-filter');
  for (const [state, tool] of [
    ['approved', 'tool_0'],
    ['denied', 'tool_1'],
    ['expired', 'tool_2'],
    ['cancelled', 'tool_3'],
  ]) {
    await filter.selectOption(state);
    await expect(items).toHaveCount(1);
    await expect(items.first()).toContainText(tool);
    await expect(T(page, 'history-state')).toHaveText(state);
  }
  await filter.selectOption('all');
  await expect(items).toHaveCount(4);
  await T(page, 'tab-pending').click();
  await expect(T(page, 'pending-count')).toHaveText('0');
});

test('history pages with next_cursor', async ({ page, stack }) => {
  await signIn(page, stack);
  for (let i = 0; i < 27; i++) {
    const a = await approval(stack, { tool: `bulk_${i}` });
    await stack.control('/control/resolve', { id: a.id, state: 'denied', resolution: 'api' });
  }
  await T(page, 'tab-history').click();
  await expect(T(page, 'history-item')).toHaveCount(25);
  await T(page, 'history-more').click();
  await expect(T(page, 'history-item')).toHaveCount(27);
  await expect(T(page, 'history-more')).toBeHidden();
});

test('the session warning appears 5 minutes before the end, then the session ends', async ({ page, stack }) => {
  await page.clock.install();
  await signIn(page, stack);
  await expect(T(page, 'session-warning')).toBeHidden();
  await page.clock.fastForward('54:00');
  await expect(T(page, 'session-warning')).toBeHidden();
  await page.clock.fastForward('02:00');
  await expect(T(page, 'session-warning')).toBeVisible();
  await expect(T(page, 'session-warning')).toContainText('Your session ends at');
  await page.clock.fastForward('05:00');
  await expect(page).toHaveURL(/\/login\?reason=expired$/);
  await expect(T(page, 'login-banner')).toContainText('Your session has ended');
});

test("the session lasts until the coordinator's expires_at, not a fixed hour", async ({ page, stack }) => {
  // Core's session lasts 2 minutes here: the cookie, /api/me and the header follow it, so the 5-minute warning is up at once.
  await stack.control('/control/set_token_ttl', { ms: 120_000 });
  await signIn(page, stack);
  const me = await page.evaluate(async () => (await fetch('/api/me')).json());
  const now = Date.now() / 1000;
  expect(me.session_expires_at).toBeGreaterThan(now + 110);
  expect(me.session_expires_at).toBeLessThan(now + 125);
  await expect(T(page, 'session-warning')).toBeVisible();
  await expect(T(page, 'session-warning')).toContainText('(in 2 min)');
  const cookie = (await page.context().cookies()).find((c) => /kca_session$/.test(c.name));
  expect(cookie.expires - now).toBeLessThan(125);
});

test('an upstream session expiry sends the user to the login page with a banner', async ({ page, stack }) => {
  await addUser(stack);
  await stack.control('/control/set_token_ttl', { ms: 1500 });
  await page.goto('/login');
  await T(page, 'username').fill('alice');
  await T(page, 'password').fill(PASSWORD);
  await T(page, 'login-submit').click();
  await expect(T(page, 'me')).toHaveText('alice');
  // Wait until upstream has dropped the token, then make the UI call it.
  await expect.poll(() => page.evaluate(async () => (await fetch('/api/approvals')).status).catch(() => 0)).toBe(401);
  await expect(page).toHaveURL(/\/login\?reason=expired$/, { timeout: 15_000 });
  await expect(T(page, 'login-banner')).toContainText('Your session has ended');
  await expect(T(page, 'login-form')).toBeVisible();
});

test('logout ends the session upstream and returns to the login page', async ({ page, stack }) => {
  await signIn(page, stack);
  await T(page, 'logout').click();
  await expect(page).toHaveURL(/\/login$/);
  await expect(T(page, 'login-banner')).toBeHidden();
  expect((await stack.controlGet('/control/logout_count')).count).toBe(1);
  const status = await page.evaluate(async () => (await fetch('/api/me')).status);
  expect(status).toBe(401);
  await page.goto('/');
  await expect(page).toHaveURL(/\/login$/);
});

test('a reset is answered by the snapshot on the same stream, with no re-list and no reconnect', async ({ page, stack }) => {
  await recordStreams(page);
  const lists = [];
  page.on('request', (r) => {
    if (r.method() === 'GET' && new URL(r.url()).pathname === '/api/approvals') lists.push(r.url());
  });
  await signIn(page, stack);
  const a = await approval(stack);
  await expect(card(page, a.id)).toBeVisible();
  await stack.control('/control/emit_reset');
  await expect(T(page, 'conn')).toHaveText('live');
  await expect(card(page, a.id)).toBeVisible();
  const b = await approval(stack, { tool: 'after_reset' });
  await expect(card(page, b.id)).toBeVisible();
  await expect(page).toHaveTitle('(2) Approvals');
  expect(lists).toEqual([]);
  expect(await streamsOf(page, '/api/events')).toBe(1);
});

test('polling mode is shown when upstream refuses the stream', async ({ page, stack }) => {
  await addUser(stack);
  await stack.control('/control/set_stream_cap', { cap: 0 });
  await page.goto('/login');
  await T(page, 'username').fill('alice');
  await T(page, 'password').fill(PASSWORD);
  await T(page, 'login-submit').click();
  await expect(T(page, 'conn')).toHaveText('polling');
});

test.describe('mobile', () => {
  test.use({ viewport: { width: 360, height: 720 } });
  test('the card fits a phone and its buttons are usable', async ({ page, stack }) => {
    await signIn(page, stack);
    const a = await approval(stack, { arguments: { text: 'x'.repeat(300), nested: { list: [1, 2, 3] } } });
    const c = card(page, a.id);
    await expect(c.getByTestId('approve')).toBeEnabled();
    const overflow = await page.evaluate(() => document.documentElement.scrollWidth - document.documentElement.clientWidth);
    expect(overflow).toBeLessThanOrEqual(0);
    const box = await c.getByTestId('approve').boundingBox();
    expect(box.height).toBeGreaterThanOrEqual(44);
    expect(box.x + box.width).toBeLessThanOrEqual(360);
    await c.getByTestId('approve').click();
    await expect(cards(page)).toHaveCount(0);
  });
});

test.describe('dark theme', () => {
  test.use({ colorScheme: 'dark' });
  test('follows prefers-color-scheme', async ({ page, stack }) => {
    await signIn(page, stack);
    const bg = await page.evaluate(() => getComputedStyle(document.body).backgroundColor);
    expect(bg).toBe('rgb(18, 21, 26)');
  });
});

test.describe('light theme', () => {
  test.use({ colorScheme: 'light' });
  test('uses the light palette', async ({ page, stack }) => {
    await signIn(page, stack);
    const bg = await page.evaluate(() => getComputedStyle(document.body).backgroundColor);
    expect(bg).toBe('rgb(246, 247, 249)');
  });
});

test('hostile_arguments_render_inert_and_gate_approve', async ({ page, stack }) => {
  const dialogs = [];
  page.on('dialog', (d) => {
    dialogs.push(d.message());
    d.dismiss();
  });
  await signIn(page, stack);

  // Built from code points so this file holds no invisible characters.
  const bidi = String.fromCharCode(0x202e, 0x2066, 0x202a, 0x200b, 0xfeff, 0x61c, 0x2060, 0x0, 0x85);
  const payload = '</script><img src=x onerror="window.__pwned=1;alert(1)"><svg onload=alert(2)>';
  const key = '</script><img src=x onerror=window.__pwned=2>' + String.fromCharCode(0x202e);
  const big = 'A'.repeat(1_000_000);
  const a = await approval(stack, {
    tool: payload + bidi,
    conversation_ref: payload + bidi,
    reasons: [{ kind: 'guard_ask', guard: payload + bidi, message: 'ok' + bidi + payload }],
    arguments: { [key]: payload + bidi, big, nested: [{ deep: [payload, bidi] }] },
  });
  const c = card(page, a.id);
  await expect(c.getByTestId('args')).toBeVisible();
  await expect(c.getByTestId('expand')).toHaveCount(1);

  // Nothing executed and nothing was injected.
  expect(await page.evaluate(() => window.__pwned)).toBeUndefined();
  await expect(page.locator('img, svg')).toHaveCount(0);
  // The page's own script files (index.html), and nothing injected.
  await expect(page.locator('script')).toHaveCount(17);
  expect(dialogs).toEqual([]);

  // The hostile text is on the page as text, and the bidi and control characters are visible escapes.
  const args = c.getByTestId('args');
  await expect(args).toContainText('</script><img src=x onerror=');
  for (const esc of ['\\u202E', '\\u2066', '\\u202A', '\\u200B', '\\uFEFF', '\\u061C', '\\u2060', '\\u0000', '\\u0085']) {
    await expect(args).toContainText(esc);
  }
  const shown = await args.evaluate((e) => e.textContent.slice(0, 5000));
  for (const ch of bidi) expect(shown.includes(ch)).toBe(false);
  await expect(c.getByTestId('tool')).toContainText('</script><img');
  await expect(c.getByTestId('reasons')).toContainText('</script><img');
  for (const part of ['tool', 'reasons', 'meta']) {
    const shownText = await c.getByTestId(part).evaluate((n) => n.textContent);
    for (const ch of bidi) expect(shownText.includes(ch), `${part} holds a raw control character`).toBe(false);
    for (const esc of ['\\u202E', '\\u200B', '\\uFEFF']) expect(shownText).toContain(esc);
  }

  // The 1 MB value is collapsed and Approve is gated until it is expanded.
  await expect(c.getByTestId('expand')).toHaveText('show all (1000000 bytes)');
  await expect(c.getByTestId('approve')).toBeDisabled();
  await expect(c.getByTestId('hint')).toContainText('Show all');
  await expect(c.getByTestId('deny')).toBeEnabled();
  const before = await args.evaluate((e) => e.textContent.length);
  expect(before).toBeLessThan(10_000);
  await c.getByTestId('expand').click();
  await expect(c.getByTestId('expand')).toHaveCount(0);
  const after = await args.evaluate((e) => e.textContent.length);
  expect(after).toBeGreaterThan(1_000_000);
  await expect(c.getByTestId('approve')).toBeEnabled();

  expect(await page.evaluate(() => window.__pwned)).toBeUndefined();
  expect(dialogs).toEqual([]);
  await c.getByTestId('approve').click();
  await expect(cards(page)).toHaveCount(0);
  const toastText = await T(page, 'toasts').evaluate((n) => n.textContent);
  for (const ch of bidi) expect(toastText.includes(ch)).toBe(false);
  expect(toastText).toContain('\\u202E');
});

test('the login page markup is inert too: hostile text in a username is not rendered as HTML', async ({ page, stack }) => {
  const evil = '<img src=x onerror=window.__pwned=3>';
  await stack.control('/control/add_user', { username: evil, password: PASSWORD });
  await page.goto('/login');
  await T(page, 'username').fill(evil);
  await T(page, 'password').fill(PASSWORD);
  await T(page, 'login-submit').click();
  await expect(T(page, 'me')).toHaveText(evil);
  await expect(page.locator('img')).toHaveCount(0);
  expect(await page.evaluate(() => window.__pwned)).toBeUndefined();
});

test('response headers carry the CSP and the page has no inline script or style', async ({ page, stack }) => {
  await signIn(page, stack);
  const r = await page.request.get('/');
  expect(r.headers()['content-security-policy']).toBe(
    "default-src 'self'; frame-ancestors 'none'; base-uri 'none'; form-action 'self'",
  );
  const csp = [];
  page.on('console', (m) => {
    if (/Content Security Policy/i.test(m.text())) csp.push(m.text());
  });
  await page.reload();
  await expect(T(page, 'me')).toHaveText('alice');
  expect(csp).toEqual([]);
});

test('too many tabs: the refused stream shows a message and recovers when a slot frees', async ({ page, stack }) => {
  await signIn(page, stack);
  const cookie = (await page.context().cookies()).map((c) => `${c.name}=${c.value}`).join('; ');
  const url = new URL(stack.origin);
  // The hub allows 16 tabs per user. This page holds one; hold 15 more from outside the browser,
  // which has its own per-host connection limit.
  const held = [];
  for (let i = 0; i < 15; i++) {
    await new Promise((resolve, reject) => {
      const req = http.get(
        { host: url.hostname, port: url.port, path: '/api/events', headers: { Accept: 'text/event-stream', Cookie: cookie } },
        (res) => {
          if (res.statusCode !== 200) return reject(new Error(`held stream ${i}: ${res.statusCode}`));
          held.push(req);
          res.once('data', () => resolve());
        },
      );
      req.on('error', reject);
    });
  }
  try {
    const second = await page.context().newPage();
    await second.goto('/');
    await expect(second.getByTestId('notice')).toContainText('Too many tabs');
    await expect(second.getByTestId('conn')).toHaveText('reconnecting');
    for (const r of held) r.destroy();
    await expect(second.getByTestId('conn')).toHaveText('live', { timeout: 25_000 });
    await expect(second.getByTestId('notice')).toBeHidden();
  } finally {
    for (const r of held) r.destroy();
  }
});

test('a forced upstream reset updates the page from the snapshot without a reconnect', async ({ page, stack }) => {
  await recordStreams(page);
  await signIn(page, stack);
  const a = await approval(stack);
  const c = card(page, a.id);
  await expect(c.getByTestId('args')).toContainText('/data/old.csv');
  // The change is not announced by any event: only the snapshot after the reset carries it.
  await stack.control('/control/set_arguments', { id: a.id, arguments: { path: '/data/SWAPPED' } });
  await stack.control('/control/emit_reset', { reason: 'expired' });
  await expect(c.getByTestId('args')).toContainText('/data/SWAPPED');
  await expect(T(page, 'conn')).toHaveText('live');
  // The frames were reset (no id) and then a snapshot, on the one EventSource.
  const frames = (await framesOf(page, '/api/events')).map((f) => f.type);
  expect(frames.slice(-2)).toEqual(['reset', 'snapshot']);
  expect(await streamsOf(page, '/api/events')).toBe(1);
  expect((await stack.controlGet('/control/stream_requests')).count).toBe(1);
  // And it keeps following.
  const b = await approval(stack, { tool: 'later' });
  await expect(card(page, b.id)).toBeVisible();
});

test('a dropped connection resumes with Last-Event-ID and shows no duplicates', async ({ browser }) => {
  const net = await startCuttableStack(startStack, helpers);
  const context = await browser.newContext({ baseURL: net.origin });
  try {
    const page = await context.newPage();
    await recordStreams(page);
    const reqs = watchRequests(page, '/api/events');
    await addUser(net.stack);
    await page.goto('/login');
    await T(page, 'username').fill('alice');
    await T(page, 'password').fill(PASSWORD);
    await T(page, 'login-submit').click();
    await expect(T(page, 'conn')).toHaveText('live');
    const a = await approval(net.stack);
    await expect(card(page, a.id)).toBeVisible();
    const seen = (await framesOf(page, '/api/events', 'approval.created')).pop().id;
    expect(seen).toMatch(/^[0-9a-f]+-\d+$/);

    // The network drops the connection; an approval is made, and another resolved, while the page is cut off.
    net.cut();
    const b = await approval(net.stack, { tool: 'while_away' });
    await net.stack.control('/control/resolve', { id: a.id, state: 'denied', resolution: 'channel' });
    await expect(card(page, b.id)).toBeVisible({ timeout: 20_000 });
    await expect(card(page, a.id)).toHaveCount(0);
    // The browser reconnected by itself, with the last id it had, on the same EventSource object.
    expect(reqs.length).toBeGreaterThanOrEqual(2);
    expect(reqs[0].lastEventId).toBeNull();
    await expect.poll(() => reqs[1].lastEventId).toBe(seen);
    expect(await streamsOf(page, '/api/events')).toBe(1);
    // What it missed arrived once each, in order, with no second snapshot.
    const frames = await framesOf(page, '/api/events');
    const types = frames.map((f) => f.type);
    expect(types.filter((t) => t === 'snapshot')).toHaveLength(1);
    const ids = frames.filter((f) => f.type !== 'snapshot').map((f) => f.id);
    expect(new Set(ids).size).toBe(ids.length);
    expect(types.slice(-2)).toEqual(['approval.created', 'approval.resolved']);
    await expect(cards(page)).toHaveCount(1);
  } finally {
    await context.close();
    net.close();
  }
});

test('session_expired from the stream sends the user to sign in', async ({ page, stack }) => {
  await stack.control('/control/set_keepalive', { ms: 200 });
  await signIn(page, stack);
  // Core ends the credential: the stream says `session_expired` at its next keepalive and closes.
  await stack.control('/control/expire_tokens', { username: 'alice' });
  await expect(page).toHaveURL(/\/login\?reason=expired$/, { timeout: 15_000 });
  await expect(T(page, 'login-banner')).toContainText('Your session has ended');
});

test('the empty message waits for the first snapshot', async ({ page, stack }) => {
  await addUser(stack);
  await stack.control('/control/set_stream_delay', { ms: 1500 });
  await page.goto('/login');
  await T(page, 'username').fill('alice');
  await T(page, 'password').fill(PASSWORD);
  await T(page, 'login-submit').click();
  await expect(T(page, 'me')).toHaveText('alice');
  await expect(T(page, 'empty')).toBeHidden();
  await expect(T(page, 'conn')).toHaveText('live');
  await expect(T(page, 'empty')).toBeVisible();
});

test('a failed logout keeps the user on the page with an error', async ({ page, stack }) => {
  await signIn(page, stack);
  await page.route('**/auth/logout', (route) => route.abort());
  await T(page, 'logout').click();
  await expect(T(page, 'notice')).toContainText('Could not sign out');
  await expect(page).toHaveURL(/\/$/);
  await expect(T(page, 'logout')).toBeEnabled();
});

test('a snapshot carrying a new digest reloads the arguments, asks for a new review and holds Approve 2 s', async ({ page, stack }) => {
  await signIn(page, stack);
  const a = await approval(stack);
  const c = card(page, a.id);
  await expect(c.getByTestId('approve')).toBeEnabled();
  await expect(c.getByTestId('args')).toContainText('/data/old.csv');
  await stack.control('/control/set_arguments', { id: a.id, arguments: { path: '/data/SWAPPED' } });
  const changedAt = Date.now();
  await stack.control('/control/emit_reset'); // the next snapshot carries the new digest
  await expect(c.getByTestId('card-status')).toContainText('Arguments changed, review again');
  await expect(c.getByTestId('args')).toContainText('/data/SWAPPED');
  await expect(c.getByTestId('args')).not.toContainText('/data/old.csv');
  await expect(c.getByTestId('approve')).toBeDisabled();
  await expect(c.getByTestId('deny')).toBeEnabled();
  await expect(c.getByTestId('approve')).toBeEnabled();
  expect(Date.now() - changedAt).toBeGreaterThanOrEqual(1900);
  await c.getByTestId('approve').click();
  await expect(cards(page)).toHaveCount(0);
});

test('after a refused decision focus returns to the clicked button', async ({ page, stack }) => {
  await signIn(page, stack);
  const a = await approval(stack);
  const c = card(page, a.id);
  await expect(c.getByTestId('approve')).toBeEnabled();
  await stack.control('/control/fail_next', {
    path: `/v1/approvals/${a.id}/decision`,
    status: 400,
    code: 'invalid_body',
    message: 'bad body',
  });
  await c.getByTestId('approve').focus();
  await page.keyboard.press('Enter');
  await expect(c.getByTestId('card-status')).toContainText('The decision was not recorded');
  await expect(c.getByTestId('approve')).toBeFocused();
});

test('Check again never leaves "Checking..." behind', async ({ page, stack }) => {
  await page.clock.install();
  await signIn(page, stack);
  await stack.control('/control/set_decision_delay', { ms: 600000 });
  const a = await approval(stack, { ttl_secs: 3600 });
  const c = card(page, a.id);
  await expect(c.getByTestId('approve')).toBeEnabled();
  await c.getByTestId('approve').click();
  await expect(c.getByTestId('card-status')).toContainText('Recorded, waiting for confirmation');
  await page.clock.fastForward(31_000);
  await expect(c.getByTestId('recheck')).toBeVisible();
  await stack.control('/control/fail_next', { path: `/v1/approvals/${a.id}`, status: 500 });
  await c.getByTestId('recheck').click();
  await expect(c.getByTestId('retry')).toBeVisible();
  await expect(c.getByTestId('card-status')).not.toContainText('Checking');
  await expect(c.getByTestId('recheck')).toBeVisible();
  await c.getByTestId('retry').click();
  await expect(c.getByTestId('approve')).toBeEnabled();
  await expect(c.getByTestId('card-status')).not.toContainText('Checking');
});

// ---- tool-call rationale (untrusted model text) --------------------------------------------

test('rationale is shown quoted and labelled unverified', async ({ page, stack }) => {
  await signIn(page, stack);
  const a = await approval(stack, { rationale: 'Cleaning up the old export you asked about.' });
  const c = card(page, a.id);
  await expect(c.getByTestId('rationale')).toHaveText('“Cleaning up the old export you asked about.”');
  await expect(c.getByTestId('meta')).toContainText("Assistant's stated reason (unverified)");
  await expect(c.getByTestId('meta')).toContainText('check the arguments below');
  // The first row in the metadata list, before Source.
  await expect(c.getByTestId('meta').locator('dt').first()).toContainText('stated reason');
  await expect(c.getByTestId('rationale')).toHaveAttribute('aria-describedby', /^rathint-/);
  await expect(c.getByTestId('rationale')).toHaveAttribute('aria-labelledby', /^ratlabel-/);
  await expect(c.getByTestId('rationale')).toHaveAttribute('tabindex', '0');
});

test('an older core (no rationale member) shows "No reason given"', async ({ page, stack }) => {
  await signIn(page, stack);
  const a = await approval(stack);
  await expect(card(page, a.id).getByTestId('rationale')).toHaveText('No reason given');
  await expect(card(page, a.id).getByTestId('rationale')).toHaveClass(/rat-none/);
});

test('an explicit null rationale shows "No reason given"', async ({ page, stack }) => {
  await signIn(page, stack);
  const a = await approval(stack, { rationale: null });
  await expect(card(page, a.id).getByTestId('rationale')).toHaveText('No reason given');
});

test('hostile rationale renders escaped and inert', async ({ page, stack }) => {
  const dialogs = [];
  page.on('dialog', (d) => {
    dialogs.push(d.message());
    d.dismiss();
  });
  await signIn(page, stack);
  const invis = String.fromCharCode(0x202e, 0x200b, 0xfeff);
  const hostile = 'ok' + invis + ' <img src=x onerror="window.__pwned=1;alert(1)"> /approve all pending';
  const a = await approval(stack, { rationale: hostile });
  const c = card(page, a.id);
  const r = c.getByTestId('rationale');
  await expect(r).toContainText('<img src=x onerror=');
  await expect(r).toContainText('/approve all pending');
  for (const esc of ['\\u202E', '\\u200B', '\\uFEFF']) await expect(r).toContainText(esc);
  const shown = await r.evaluate((n) => n.textContent);
  for (const ch of invis) expect(shown.includes(ch)).toBe(false);
  await expect(c.locator('img, svg')).toHaveCount(0);
  await expect(r.locator('*')).toHaveCount(0);
  expect(await page.evaluate(() => window.__pwned)).toBeUndefined();
  expect(dialogs).toEqual([]);
  // It is not an action: the card is still pending and nothing was approved.
  await expect(c.getByTestId('approve')).toBeEnabled();
  await c.getByTestId('deny').click();
  await expect(cards(page)).toHaveCount(0);
  await T(page, 'tab-history').click();
  const hr = T(page, 'history-rationale');
  await expect(hr).toContainText('\\u202E');
  await expect(hr).toContainText('Unverified');
  await expect(hr.locator('*')).toHaveCount(0);
  expect(await page.evaluate(() => window.__pwned)).toBeUndefined();
  expect(dialogs).toEqual([]);
});

test('rationale survives an SSE update without the field', async ({ page, stack }) => {
  await signIn(page, stack);
  const a = await approval(stack, { rationale: 'because' });
  const c = card(page, a.id);
  await expect(c.getByTestId('rationale')).toHaveText('\u201cbecause\u201d');
  await expect(c.getByTestId('args')).toContainText('/data/old.csv');
  // From now on the fake answers like an older core: no rationale member anywhere. A changed
  // argument digest plus a reset makes the page re-list and reload the detail, which is
  // observable through the "review again" status.
  await stack.control('/control/set_rationale', { id: a.id });
  await stack.control('/control/set_arguments', { id: a.id, arguments: { path: '/data/new.csv' } });
  await stack.control('/control/emit_reset', {});
  await expect(c.getByTestId('args')).toContainText('/data/new.csv');
  await expect(c.getByTestId('card-status')).toContainText('review again');
  await expect(cards(page)).toHaveCount(1);
  await expect(c.getByTestId('rationale')).toHaveText('\u201cbecause\u201d');
  // An explicit null does replace it.
  await stack.control('/control/set_rationale', { id: a.id, rationale: null });
  await stack.control('/control/set_arguments', { id: a.id, arguments: { path: '/data/newer.csv' } });
  await stack.control('/control/emit_reset', {});
  await expect(c.getByTestId('args')).toContainText('/data/newer.csv');
  await expect(c.getByTestId('rationale')).toHaveText('No reason given');
});

test('a huge rationale is clipped and bounded, and the buttons stay reachable', async ({ page, stack }) => {
  await signIn(page, stack);
  const a = await approval(stack, { rationale: 'long '.repeat(5000) });
  const c = card(page, a.id);
  const r = c.getByTestId('rationale');
  await expect(r).toContainText('\u2026');
  const len = await r.evaluate((n) => n.textContent.length);
  expect(len).toBeLessThan(520);
  const h = await r.evaluate((n) => n.getBoundingClientRect().height);
  expect(h).toBeLessThan(220);
  await expect(c.getByTestId('approve')).toBeInViewport();
});

test('a long rationale in history is expandable and says unverified', async ({ page, stack }) => {
  await signIn(page, stack);
  const text = 'word '.repeat(60).trim();
  const a = await approval(stack, { rationale: text });
  await card(page, a.id).getByTestId('deny').click();
  await expect(cards(page)).toHaveCount(0);
  await T(page, 'tab-history').click();
  const hr = T(page, 'history-rationale');
  await expect(hr.locator('summary')).toContainText('Unverified reason');
  await expect(hr.locator('.preview')).toBeVisible();
  await expect(hr.locator('p')).toBeHidden();
  await hr.locator('summary').focus();
  await page.keyboard.press('Enter');
  await expect(hr.locator('p')).toContainText(text);
  // Open: the clipped preview is gone and the label appears once.
  await expect(hr.locator('.preview')).toBeHidden();
  expect((await hr.innerText()).match(/Unverified/g)).toHaveLength(1);
});

test('rationale appears in history after resolution', async ({ page, stack }) => {
  await signIn(page, stack);
  const a = await approval(stack, { rationale: 'to free disk space' });
  const b = await approval(stack, { tool: 'b__tool' });
  await expect(cards(page)).toHaveCount(2);
  await card(page, a.id).getByTestId('approve').click();
  await stack.control('/control/resolve', { id: b.id, state: 'denied', resolution: 'api' });
  await expect(cards(page)).toHaveCount(0);
  await T(page, 'tab-history').click();
  await expect(T(page, 'history-item')).toHaveCount(2);
  const hr = T(page, 'history-rationale');
  await expect(hr).toHaveCount(1);
  await expect(hr).toHaveText('Unverified reason: “to free disk space”');
});

test('astral characters are clipped by code point, not split', async ({ page, stack }) => {
  await signIn(page, stack);
  const e = String.fromCodePoint(0x1f600);
  const a = await approval(stack, { rationale: e.repeat(600) });
  const shown = await card(page, a.id).getByTestId('rationale').evaluate((n) => n.textContent);
  expect(shown).toBe('\u201c' + e.repeat(500) + '\u2026\u201d');
  expect(/[\ud800-\udbff](?![\udc00-\udfff])|(?<![\ud800-\udbff])[\udc00-\udfff]/.test(shown)).toBe(false);
});

test('history: 80 characters is a plain span, 81 is a disclosure', async ({ page, stack }) => {
  await signIn(page, stack);
  for (const n of [80, 81]) {
    const a = await approval(stack, { rationale: 'x'.repeat(n) });
    await card(page, a.id).getByTestId('deny').click();
    await expect(cards(page)).toHaveCount(0);
  }
  await T(page, 'tab-history').click();
  const hr = T(page, 'history-rationale');
  await expect(hr).toHaveCount(2);
  await expect(page.locator('span[data-testid=history-rationale]')).toHaveCount(1);
  await expect(page.locator('details[data-testid=history-rationale]')).toHaveCount(1);
});

test('an announced request says so, an unannounced one does not', async ({ page, stack }) => {
  await signIn(page, stack);
  const a = await approval(stack, { announced: true });
  const b = await approval(stack, { tool: 'mail__send' });
  await expect(card(page, a.id)).toBeVisible();
  await expect(card(page, b.id)).toBeVisible();
  await expect(card(page, a.id).getByTestId('announced')).toHaveText('Announced in the conversation');
  await expect(card(page, b.id).getByTestId('announced')).toBeHidden();
});

test('history says how a request was decided', async ({ page, stack }) => {
  await signIn(page, stack);
  const a = await approval(stack, { tool: 'files__delete' });
  const b = await approval(stack, { tool: 'mail__send' });
  await stack.control('/control/resolve', { id: a.id, state: 'denied', resolution: 'channel' });
  await stack.control('/control/resolve', { id: b.id, state: 'approved', resolution: 'admin' });
  await T(page, 'tab-history').click();
  await expect(T(page, 'history-item')).toHaveCount(2);
  await expect(T(page, 'history-item').filter({ hasText: 'files__delete' })).toContainText('decided in the channel');
  await expect(T(page, 'history-item').filter({ hasText: 'mail__send' })).toContainText('decided by an operator');
});

test('a deep link to a listed card highlights it', async ({ page, stack }) => {
  await addUser(stack);
  const a = await approval(stack);
  const b = await approval(stack, { tool: 'mail__send' });
  await page.goto('/login');
  await T(page, 'username').fill('alice');
  await T(page, 'password').fill(PASSWORD);
  await T(page, 'login-submit').click();
  await expect(card(page, b.id)).toBeVisible();
  await page.goto('/#approval=' + a.id);
  await expect(card(page, a.id)).toHaveClass(/linked/);
  await expect(card(page, a.id)).toBeInViewport();
  await expect(card(page, b.id)).not.toHaveClass(/linked/);
  expect(await page.evaluate(() => location.hash)).toBe('');
});

test('a deep link in an open tab works on hashchange', async ({ page, stack }) => {
  await signIn(page, stack);
  const a = await approval(stack);
  const b = await approval(stack, { tool: 'mail__send' });
  await expect(card(page, a.id)).toBeVisible();
  await expect(card(page, b.id)).toBeVisible();
  await page.evaluate((id) => { location.hash = '#approval=' + id; }, b.id);
  await expect(card(page, b.id)).toHaveClass(/linked/);
  await expect(card(page, a.id)).not.toHaveClass(/linked/);
  await page.evaluate((id) => { location.hash = '#approval=' + id; }, a.id);
  await expect(card(page, a.id)).toHaveClass(/linked/);
  await expect(card(page, b.id)).not.toHaveClass(/linked/);
});

test('a deep link id in upper case highlights a pending card', async ({ page, stack }) => {
  await signIn(page, stack);
  const a = await approval(stack);
  await expect(card(page, a.id)).toBeVisible();
  await page.evaluate((id) => { location.hash = '#approval=' + id.toUpperCase(); }, a.id);
  await expect(card(page, a.id)).toHaveClass(/linked/);
  await expect(T(page, 'deeplink-notice')).toBeHidden();
});

test('an invalid deep link does nothing', async ({ page, stack }) => {
  await signIn(page, stack);
  const a = await approval(stack);
  await expect(card(page, a.id)).toBeVisible();
  await page.evaluate(() => { location.hash = '#approval=a/b'; });
  await page.waitForTimeout(300);
  await expect(T(page, 'deeplink-notice')).toBeHidden();
  await expect(page.locator('.card.linked')).toHaveCount(0);
});

test('a stale deep link fetch is dropped when the hash stops being a link', async ({ page, stack }) => {
  await signIn(page, stack);
  const a = await approval(stack);
  await expect(card(page, a.id)).toBeVisible();
  const id = '00000000-0000-4000-8000-000000000001';
  let release;
  const gate = new Promise((r) => { release = r; });
  let seen = false;
  await page.route('**/api/approvals/' + id, async (route) => {
    seen = true;
    await gate;
    await route.continue();
  });
  await page.evaluate((i) => { location.hash = '#approval=' + i; }, id);
  await expect.poll(() => seen).toBe(true);
  await page.evaluate(() => { location.hash = '#approval=a/b'; });
  const done = page.waitForResponse((r) => r.url().endsWith('/api/approvals/' + id));
  release();
  await done;
  await page.waitForTimeout(300);
  await expect(T(page, 'deeplink-notice')).toBeHidden();
  await expect(page.locator('.card.linked')).toHaveCount(0);
});

test('a deep link to a decided request says so', async ({ page, stack }) => {
  await signIn(page, stack);
  const a = await approval(stack);
  await stack.control('/control/resolve', { id: a.id, state: 'denied', resolution: 'channel' });
  await page.goto('/#approval=' + a.id);
  await expect(T(page, 'deeplink-notice')).toHaveText('That request was already decided.');
  await expect(cards(page)).toHaveCount(0);
});

test('a deep link to an unknown request says so, and the message survives an SSE reset', async ({ page, stack }) => {
  await signIn(page, stack);
  await expect(T(page, 'conn')).toHaveText('live');
  await page.evaluate(() => { location.hash = '#approval=00000000-0000-4000-8000-000000000000'; });
  await expect(T(page, 'deeplink-notice')).toHaveText('That request was not found.');
  await stack.control('/control/emit_reset');
  // The request made after the reset shows up, so the reset and the snapshot after it were processed first.
  const after = await approval(stack, { tool: 'after_reset' });
  await expect(card(page, after.id)).toBeVisible();
  await expect(T(page, 'conn')).toHaveText('live');
  await expect(T(page, 'deeplink-notice')).toHaveText('That request was not found.');
});

test('a deep link survives the login redirect', async ({ page, stack }) => {
  await addUser(stack);
  const a = await approval(stack);
  await approval(stack, { tool: 'mail__send' });
  await page.goto('/#approval=' + a.id);
  await expect(page).toHaveURL(/\/login$/);
  await T(page, 'username').fill('alice');
  await T(page, 'password').fill(PASSWORD);
  await T(page, 'login-submit').click();
  await expect(card(page, a.id)).toHaveClass(/linked/);
  expect(await page.evaluate(() => sessionStorage.getItem('kca.deeplink'))).toBeNull();
});

const ATTRIBUTION = { started_via: 'capability:echo', parent_task: { id: 'task-1', external_id: 'job-9' } };

test('a card shows who started the run and its parent task', async ({ page, stack }) => {
  await signIn(page, stack);
  const a = await approval(stack, { tool: 'mail__send', agent_run: { id: 'run-1', profile: 'researcher', mode: 'background' }, parked: true, ...ATTRIBUTION });
  const meta = card(page, a.id).getByTestId('meta');
  await expect(meta).toContainText('Started bycapability echo');
  await expect(meta).toContainText('Parent taskjob-9');
  await expect(meta).toContainText('inside subagent run researcher (background)');
});

test('a card without them shows neither row', async ({ page, stack }) => {
  await signIn(page, stack);
  const a = await approval(stack);
  await expect(card(page, a.id)).toBeVisible();
  await expect(card(page, a.id).getByTestId('meta')).not.toContainText('Started by');
  await expect(card(page, a.id).getByTestId('meta')).not.toContainText('Parent task');
});

test('an older core without the fields renders no rows', async ({ page, stack }) => {
  await signIn(page, stack);
  const a = await approval(stack, { omit_attribution: true });
  await expect(card(page, a.id)).toBeVisible();
  await expect(card(page, a.id).getByTestId('meta')).not.toContainText('Started by');
  await expect(card(page, a.id).getByTestId('meta')).not.toContainText('Parent task');
});

test('a hostile external_id is text', async ({ page, stack }) => {
  await signIn(page, stack);
  const hostile = '<img src=x onerror="window.__pwned=1">';
  const a = await approval(stack, { started_via: 'capability:<b>x</b>', parent_task: { id: 'task-1', external_id: hostile } });
  const meta = card(page, a.id).getByTestId('meta');
  await expect(meta).toContainText('Parent task' + hostile);
  await expect(meta).toContainText('capability <b>x</b>');
  await expect(meta.locator('img, b')).toHaveCount(0);
  expect(await page.evaluate(() => window.__pwned)).toBeUndefined();
});

test('history rows own say started by capability', async ({ page, stack }) => {
  await signIn(page, stack);
  const a = await approval(stack, { tool: 'mail__send', ...ATTRIBUTION });
  await approval(stack, { tool: 'files__delete' });
  await card(page, a.id).getByTestId('approve').click();
  await expect(cards(page)).toHaveCount(1);
  await cards(page).first().getByTestId('deny').click();
  await expect(cards(page)).toHaveCount(0);
  await T(page, 'tab-history').click();
  await expect(T(page, 'history-item')).toHaveCount(2);
  await expect(T(page, 'history-item').filter({ hasText: 'mail__send' })).toContainText('started by capability echo');
  await expect(T(page, 'history-item').filter({ hasText: 'files__delete' })).not.toContainText('started by');
});

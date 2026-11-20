const http = require('node:http');
const { test, expect } = require('./stack');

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

test('deny removes the card', async ({ page, stack }) => {
  await signIn(page, stack);
  const a = await approval(stack);
  await card(page, a.id).getByTestId('deny').click();
  await expect(cards(page)).toHaveCount(0);
  await expect(T(page, 'toasts')).toContainText('Denied: files__delete');
  await T(page, 'tab-history').click();
  await expect(T(page, 'history-state')).toHaveText('denied');
});

test('keyboard: Tab reaches Approve and Enter approves', async ({ page, stack }) => {
  await signIn(page, stack);
  const a = await approval(stack);
  const approve = card(page, a.id).getByTestId('approve');
  await expect(approve).toBeEnabled();
  await approve.focus();
  await expect(approve).toBeFocused();
  await page.keyboard.press('Enter');
  await expect(cards(page)).toHaveCount(0);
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

test('a 202 that never resolves falls back to "check History" after 30 s', async ({ page, stack }) => {
  await page.clock.install();
  await signIn(page, stack);
  await stack.control('/control/set_decision_delay', { ms: 600000 });
  const a = await approval(stack, { ttl_secs: 3600 });
  const c = card(page, a.id);
  await c.getByTestId('approve').click();
  await expect(c.getByTestId('card-status')).toContainText('Recorded, waiting for confirmation');
  await page.clock.fastForward(31_000);
  await expect(c.getByTestId('card-status')).toContainText('Decision sent; check History');
});

test('409 not_pending shows "already <state>" and removes the card', async ({ page, stack }) => {
  await signIn(page, stack);
  const a = await approval(stack);
  await stack.control('/control/fail_next', {
    path: `/v1/approvals/${a.id}/decision`,
    status: 409,
    body: { code: 'not_pending', message: 'no longer pending', state: 'expired' },
  });
  await card(page, a.id).getByTestId('approve').click();
  await expect(T(page, 'toasts')).toContainText('Already expired: files__delete');
  await expect(cards(page)).toHaveCount(0);
});

test('409 arguments_mismatch re-fetches, asks for a new review and holds Approve for 2 s', async ({ page, stack }) => {
  await signIn(page, stack);
  const a = await approval(stack);
  const c = card(page, a.id);
  await expect(c.getByTestId('approve')).toBeEnabled();
  await stack.control('/control/fail_next', {
    path: `/v1/approvals/${a.id}/decision`,
    status: 409,
    body: { code: 'arguments_mismatch', message: 'digest differs', field: 'arguments_sha256' },
  });
  let gets = 0;
  page.on('request', (r) => {
    if (r.method() === 'GET' && r.url().endsWith(`/api/approvals/${a.id}`)) gets += 1;
  });
  const clickedAt = Date.now();
  await c.getByTestId('approve').click();
  await expect(c.getByTestId('card-status')).toContainText('Arguments changed, review again');
  await expect.poll(() => gets).toBe(1);
  await expect(c.getByTestId('approve')).toBeDisabled();
  await expect(c.getByTestId('deny')).toBeEnabled();
  await expect(c.getByTestId('approve')).toBeEnabled();
  expect(Date.now() - clickedAt).toBeGreaterThanOrEqual(1900);
  await c.getByTestId('approve').click();
  await expect(cards(page)).toHaveCount(0);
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

test('a reset re-lists and the stream carries on', async ({ page, stack }) => {
  await signIn(page, stack);
  const a = await approval(stack);
  await expect(card(page, a.id)).toBeVisible();
  await stack.control('/control/emit_reset');
  await expect(T(page, 'conn')).toHaveText('live');
  await expect(card(page, a.id)).toBeVisible();
  const b = await approval(stack, { tool: 'after_reset' });
  await expect(card(page, b.id)).toBeVisible();
  await expect(page).toHaveTitle('(2) Approvals');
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
    tool: payload,
    conversation_ref: payload,
    reasons: [{ kind: 'guard_ask', guard: payload, message: payload }],
    arguments: { [key]: payload + bidi, big, nested: [{ deep: [payload, bidi] }] },
  });
  const c = card(page, a.id);
  await expect(c.getByTestId('args')).toBeVisible();
  await expect(c.getByTestId('expand')).toHaveCount(1);

  // Nothing executed and nothing was injected.
  expect(await page.evaluate(() => window.__pwned)).toBeUndefined();
  await expect(page.locator('img, svg')).toHaveCount(0);
  await expect(page.locator('script')).toHaveCount(2);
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

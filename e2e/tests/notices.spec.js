// The Notices tab against kca-fake: the real BFF binary, the real UI, the fake's notice grants API.
const { test, expect } = require('./stack');

const PASSWORD = 'correct horse';
const T = (page, id) => page.getByTestId(id);
const DAY = 24 * 3600 * 1000;
const iso = (offsetMs) => new Date(Date.now() + offsetMs).toISOString();

// A user is added once per stack (adding again would give a new id).
async function user(stack, username) {
  stack.users = stack.users || new Set();
  if (stack.users.has(username)) return;
  stack.users.add(username);
  await stack.control('/control/add_user', { username, password: PASSWORD, permissions: [] });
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

const grant = (capability, extra = {}) => ({
  capability,
  channel_instance: 'signal-main',
  conversation_ref: '+15550100',
  expires_at: iso(60 * DAY),
  ...extra,
});
const seed = (stack, username, grants) => stack.control('/control/notice_grants_seed', { user: username, grants });
const stats = (stack) => stack.controlGet('/control/notice_grants_stats');
const rows = (page) => T(page, 'notice-row');
const caps = async (page) => rows(page).evaluateAll((trs) => trs.map((tr) => tr.cells[0].textContent));

async function openNotices(page) {
  await T(page, 'tab-notices').click();
  await expect(page).toHaveURL(/#notices$/);
  await expect(T(page, 'notices-heading')).toBeVisible();
}

// CSP violations, console errors, page errors and dialogs are collected for every test and asserted in afterEach.
// "Failed to load resource" is the browser's own report of a non-2xx answer; several tests provoke those on purpose.
let watched = [];
test.beforeEach(async ({ page }) => {
  watched = [];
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

test('the tab lists active grants in order and hides expired ones', async ({ page, stack }) => {
  await signIn(page, stack);
  await seed(stack, 'alice', [
    grant('bravo'),
    grant('alpha', { expires_at: iso(3 * DAY), conversation_ref: '+15550111' }),
    grant('charlie', { expires_at: iso(-DAY) }),
  ]);
  await expect(T(page, 'tab-notices')).toBeVisible();
  await openNotices(page);
  await expect(rows(page)).toHaveCount(2);
  expect(await caps(page)).toEqual(['alpha', 'bravo']);
  await expect(rows(page).nth(0).getByTestId('notice-soon')).toHaveCount(1);
  await expect(rows(page).nth(1).getByTestId('notice-soon')).toHaveCount(0);
  await expect(rows(page).nth(0)).toContainText('signal-main /');
  await expect(rows(page).nth(0)).toContainText('+15550111');
  const titles = await rows(page).nth(0).locator('time').evaluateAll((ts) => ts.map((t) => t.title));
  expect(titles).toHaveLength(2);
  for (const t of titles) expect(t).toMatch(/^\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2} UTC$/);
  await expect(T(page, 'notices-empty')).toHaveCount(0);

  // Refresh reads the list again.
  await seed(stack, 'alice', [grant('delta')]);
  await T(page, 'notices-refresh').click();
  await expect(rows(page)).toHaveCount(3);
  expect(await caps(page)).toEqual(['alpha', 'bravo', 'delta']);
});

test('the empty state names the command', async ({ page, stack }) => {
  await signIn(page, stack);
  await openNotices(page);
  const empty = T(page, 'notices-empty');
  await expect(empty).toBeVisible();
  await expect(empty.locator('code').first()).toHaveText('/notices on <capability>');
  await expect(empty).toContainText('operator installed');
  await expect(rows(page)).toHaveCount(0);
  await expect(page.locator('#notices-body table')).toHaveCount(0);
  await expect(T(page, 'notice-turn-all-off')).toHaveCount(0);
});

test('turn off asks first and cancel sends nothing', async ({ page, stack }) => {
  await signIn(page, stack);
  await seed(stack, 'alice', [grant('alpha'), grant('bravo')]);
  await openNotices(page);
  await rows(page).nth(0).getByTestId('notice-turn-off').click();
  await expect(rows(page).nth(0)).toContainText('Turn off notices from alpha?');
  await expect(T(page, 'notice-confirm')).toBeVisible();
  await T(page, 'notice-cancel').click();
  await expect(T(page, 'notice-confirm')).toHaveCount(0);
  await expect(rows(page).nth(0).getByTestId('notice-turn-off')).toBeVisible();
  await T(page, 'notice-turn-all-off').click();
  await expect(page.getByText('Turn off every notice?')).toBeVisible();
  await T(page, 'notice-cancel').click();
  await expect(T(page, 'notice-turn-all-off')).toBeVisible();
  const s = await stats(stack);
  expect([s.delete_one, s.delete_all]).toEqual([0, 0]);
  await expect(rows(page)).toHaveCount(2);
});

test('turn off one removes that row and leaves the others', async ({ page, stack }) => {
  await signIn(page, stack);
  await seed(stack, 'alice', [grant('alpha'), grant('bravo')]);
  await openNotices(page);
  const lists = (await stats(stack)).list;
  await rows(page).nth(0).getByTestId('notice-turn-off').click();
  await T(page, 'notice-confirm').click();
  await expect(rows(page)).toHaveCount(1);
  expect(await caps(page)).toEqual(['bravo']);
  await expect(T(page, 'notices-status')).toHaveText('Notices turned off. A message already on its way can still arrive.');
  const s = await stats(stack);
  expect([s.delete_one, s.delete_all, s.last_deleted]).toEqual([1, 0, 'alpha']);
  expect(s.list).toBe(lists + 1);
});

test('turn all off', async ({ page, stack }) => {
  await signIn(page, stack);
  await openNotices(page);
  await expect(T(page, 'notice-turn-all-off')).toHaveCount(0);
  await seed(stack, 'alice', [grant('alpha'), grant('bravo')]);
  await T(page, 'notices-refresh').click();
  await expect(rows(page)).toHaveCount(2);
  await T(page, 'notice-turn-all-off').click();
  await expect(page.getByText('Turn off every notice?')).toBeVisible();
  await T(page, 'notice-confirm').click();
  await expect(T(page, 'notices-empty')).toBeVisible();
  await expect(rows(page)).toHaveCount(0);
  await expect(T(page, 'notice-turn-all-off')).toHaveCount(0);
  await expect(T(page, 'notices-status')).toContainText('Notices turned off.');
  const s = await stats(stack);
  expect([s.delete_one, s.delete_all]).toEqual([0, 1]);
});

test('a failed delete keeps the row and shows the error', async ({ page, stack }) => {
  await signIn(page, stack);
  await seed(stack, 'alice', [grant('alpha'), grant('bravo')]);
  await openNotices(page);
  await stack.control('/control/notice_grants_fail', { n: 1, status: 500 });
  await rows(page).nth(0).getByTestId('notice-turn-off').click();
  await T(page, 'notice-confirm').click();
  await expect(T(page, 'notices-status')).toHaveText('an injected failure');
  await expect(rows(page)).toHaveCount(2);
  expect(await caps(page)).toEqual(['alpha', 'bravo']);
  await expect(rows(page).nth(0).getByTestId('notice-turn-off')).toBeEnabled();
  await expect(T(page, 'notice-confirm')).toHaveCount(0);
  // A second try succeeds.
  await rows(page).nth(0).getByTestId('notice-turn-off').click();
  await T(page, 'notice-confirm').click();
  await expect(rows(page)).toHaveCount(1);
  await expect(T(page, 'notices-status')).toContainText('Notices turned off.');
});

test('a failed re-read after a delete still drops the deleted rows', async ({ page, stack }) => {
  await signIn(page, stack);
  await seed(stack, 'alice', [grant('alpha'), grant('bravo')]);
  await openNotices(page);
  await expect(rows(page)).toHaveCount(2);
  await stack.control('/control/notice_grants_fail', { route: 'list', n: 1, status: 500 });
  await rows(page).nth(0).getByTestId('notice-turn-off').click();
  await T(page, 'notice-confirm').click();
  await expect(T(page, 'notices-status')).toHaveText('Could not load notices.');
  await expect(rows(page)).toHaveCount(1);
  expect(await caps(page)).toEqual(['bravo']);
  // Turn all off: the same failure leaves no row either.
  await stack.control('/control/notice_grants_fail', { route: 'list', n: 1, status: 500 });
  await T(page, 'notice-turn-all-off').click();
  await T(page, 'notice-confirm').click();
  await expect(T(page, 'notices-status')).toHaveText('Could not load notices.');
  await expect(rows(page)).toHaveCount(0);
});

test('an older core shows the upgrade text', async ({ page, stack }) => {
  await signIn(page, stack);
  await seed(stack, 'alice', [grant('alpha')]);
  await stack.control('/control/notice_grants_fail', { route: 'list', n: 1, status: 404 });
  await openNotices(page);
  await expect(T(page, 'notices-upgrade')).toHaveText('This coordinator does not serve notice grants. Upgrade kubeclaw-core.');
  await expect(rows(page)).toHaveCount(0);
  await expect(page.locator('#notices-body table')).toHaveCount(0);
  await expect(T(page, 'notice-turn-all-off')).toHaveCount(0);
  // Another tab and back reads again; a 405 is the same answer.
  await T(page, 'tab-pending').click();
  await stack.control('/control/notice_grants_fail', { route: 'list', n: 1, status: 405 });
  await T(page, 'tab-notices').click();
  await expect(T(page, 'notices-upgrade')).toBeVisible();
  await T(page, 'tab-pending').click();
  await T(page, 'tab-notices').click();
  await expect(rows(page)).toHaveCount(1);
  await expect(T(page, 'notices-upgrade')).toHaveCount(0);
});

test('another list failure says so and Retry reads again', async ({ page, stack }) => {
  await signIn(page, stack);
  await seed(stack, 'alice', [grant('alpha')]);
  await stack.control('/control/notice_grants_fail', { route: 'list', n: 1, status: 500 });
  await openNotices(page);
  await expect(T(page, 'notices-status')).toHaveText('Could not load notices.');
  await expect(rows(page)).toHaveCount(0);
  await T(page, 'notices-retry').click();
  await expect(rows(page)).toHaveCount(1);
  await expect(T(page, 'notices-status')).toBeHidden();
});

test('a double click on Confirm sends one delete', async ({ page, stack }) => {
  await signIn(page, stack);
  await seed(stack, 'alice', [grant('alpha'), grant('bravo')]);
  await openNotices(page);
  await rows(page).nth(0).getByTestId('notice-turn-off').click();
  await T(page, 'notice-confirm').dblclick();
  await expect(rows(page)).toHaveCount(1);
  expect((await stats(stack)).delete_one).toBe(1);

  // Two clicks on the very same button, with no render in between, are one request too.
  await rows(page).nth(0).getByTestId('notice-turn-off').click();
  await T(page, 'notice-confirm').evaluate((b) => {
    b.click();
    b.click();
  });
  await expect(T(page, 'notices-empty')).toBeVisible();
  const s = await stats(stack);
  expect([s.delete_one, s.last_deleted]).toEqual([2, 'bravo']);
});

test('a late list answer does not bring a deleted row back', async ({ page, stack }) => {
  await signIn(page, stack);
  await seed(stack, 'alice', [grant('alpha'), grant('bravo')]);
  await openNotices(page);
  await expect(rows(page)).toHaveCount(2);
  // Hold back the answer to the next list read at the browser: it is fetched now, so it still holds both rows.
  let held = null;
  let heldAnswer;
  const arrived = new Promise((resolve) => (heldAnswer = resolve));
  await page.route('**/api/notice-grants', async (route) => {
    if (held || route.request().method() !== 'GET') return route.fallback();
    held = { route, response: await route.fetch() };
    heldAnswer();
  });
  await T(page, 'notices-refresh').click();
  await arrived;
  await rows(page).nth(0).getByTestId('notice-turn-off').click();
  await T(page, 'notice-confirm').click();
  await expect(rows(page)).toHaveCount(1);
  expect(await caps(page)).toEqual(['bravo']);
  // Now the old answer is delivered: it must be dropped.
  await held.route.fulfill({ response: held.response }).catch(() => {});
  await page.evaluate(() => new Promise((r) => setTimeout(r, 300)));
  expect(await caps(page)).toEqual(['bravo']);
  await expect(rows(page)).toHaveCount(1);
});

test('server text is inert', async ({ page, stack }) => {
  await signIn(page, stack);
  const cap61 = 'a'.repeat(61);
  await seed(stack, 'alice', [
    grant(cap61, { conversation_ref: 'r'.repeat(10000), channel_instance: 'i'.repeat(300) }),
    grant('markup', { channel_instance: '<img src=x onerror="window.__pwn=1">', conversation_ref: '<a href="https://evil.example/">x</a>‮evil' }),
    grant('blank', { channel_instance: '', conversation_ref: '   ' }),
    grant('empty', { conversation_ref: '' }),
  ]);
  await openNotices(page);
  await expect(rows(page)).toHaveCount(4);
  const body = page.locator('#notices-body');
  await expect(body.locator('img, a, iframe, script')).toHaveCount(0);
  expect(await page.evaluate(() => window.__pwn)).toBeUndefined();
  expect(await body.locator('[title]').evaluateAll((ns) => ns.map((n) => n.tagName))).toEqual(Array(8).fill('TIME'));
  const cells = await rows(page).evaluateAll((trs) => trs.map((tr) => [tr.cells[0].textContent, tr.cells[1].textContent]));
  const byCap = Object.fromEntries(cells.map((c) => [c[0], c[1]]));
  // The 61-byte name is shown whole; the long strings are cut at 128 characters plus an ellipsis.
  expect(Object.keys(byCap)).toContain(cap61);
  expect(byCap[cap61]).toBe('i'.repeat(128) + '… /' + 'r'.repeat(128) + '…');
  expect(byCap.markup).toBe('<img src=x onerror="window.__pwn=1"> /<a href="https://evil.example/">x</a>�evil');
  expect(byCap.blank).toBe(' /   ');
  expect(byCap.empty).toBe('signal-main /');
  const fits = await page.evaluate(() => document.documentElement.scrollWidth <= window.innerWidth);
  expect(fits).toBe(true);
  // The long name still turns off.
  await rows(page).nth(0).getByTestId('notice-turn-off').click();
  await T(page, 'notice-confirm').click();
  await expect(rows(page)).toHaveCount(3);
  expect((await stats(stack)).last_deleted).toBe(cap61);
});

test("another user's grants never appear", async ({ page, stack, browser }) => {
  await signIn(page, stack, 'alice');
  await user(stack, 'bob');
  await seed(stack, 'alice', [grant('alpha'), grant('shared')]);
  await seed(stack, 'bob', [grant('bravo'), grant('shared')]);
  const ctx = await browser.newContext({ baseURL: stack.origin });
  try {
    const other = await ctx.newPage();
    await signIn(other, stack, 'bob');
    await openNotices(page);
    await openNotices(other);
    expect(await caps(page)).toEqual(['alpha', 'shared']);
    expect(await caps(other)).toEqual(['bravo', 'shared']);

    await rows(page).nth(1).getByTestId('notice-turn-off').click();
    await T(page, 'notice-confirm').click();
    await expect(rows(page)).toHaveCount(1);
    await T(other, 'notices-refresh').click();
    await expect(rows(other)).toHaveCount(2);
    expect(await caps(other)).toEqual(['bravo', 'shared']);

    await T(page, 'notice-turn-all-off').click();
    await T(page, 'notice-confirm').click();
    await expect(T(page, 'notices-empty')).toBeVisible();
    await T(other, 'notices-refresh').click();
    expect(await caps(other)).toEqual(['bravo', 'shared']);
  } finally {
    await ctx.close();
  }
});

test('the notices fragment survives sign-in and a reload', async ({ page, stack }) => {
  await user(stack, 'alice');
  await seed(stack, 'alice', [grant('alpha')]);
  await page.goto('/#notices');
  await expect(page).toHaveURL(/\/login/);
  await T(page, 'username').fill('alice');
  await T(page, 'password').fill(PASSWORD);
  await T(page, 'login-submit').click();
  await expect(T(page, 'notices-heading')).toBeVisible();
  await expect(rows(page)).toHaveCount(1);
  await expect(T(page, 'tab-notices')).toHaveAttribute('aria-selected', 'true');
  await page.reload();
  await expect(rows(page)).toHaveCount(1);
  await T(page, 'tab-pending').click();
  await expect(T(page, 'notices-view')).toBeHidden();
});

test('arrow keys reach the notices tab', async ({ page, stack }) => {
  await signIn(page, stack);
  await T(page, 'tab-notices').focus();
  await page.keyboard.press('ArrowLeft');
  await expect(T(page, 'tab-notices')).toHaveAttribute('aria-selected', 'false');
  await page.keyboard.press('ArrowRight');
  await expect(T(page, 'tab-notices')).toHaveAttribute('aria-selected', 'true');
});

test('a 401 ends the session', async ({ page, stack }) => {
  await signIn(page, stack);
  await seed(stack, 'alice', [grant('alpha')]);
  await openNotices(page);
  await expect(rows(page)).toHaveCount(1);
  await stack.control('/control/expire_tokens', { username: 'alice' });
  await rows(page).nth(0).getByTestId('notice-turn-off').click();
  await T(page, 'notice-confirm').click();
  await expect(page).toHaveURL(/\/login/);
  await expect(T(page, 'login-submit')).toBeVisible();
  expect((await stats(stack)).delete_one).toBe(0);
});

// The Tools tab (read side) against kca-fake: the real BFF binary, the real UI, the fake's registry tools API.
const { test, expect } = require('./stack');

const PASSWORD = 'correct horse';
const T = (page, id) => page.getByTestId(id);
const HEX = 'a'.repeat(64);
const LIST = '/admin/registry/tools';

// A user is added once per stack (adding again would give a new id), with its tools grant.
async function user(stack, username, grant = 'read') {
  stack.users = stack.users || new Set();
  if (stack.users.has(username)) return;
  stack.users.add(username);
  await stack.control('/control/add_user', { username, password: PASSWORD, tools_grant: grant });
}

async function signIn(page, stack, username = 'alice', grant = 'read') {
  await user(stack, username, grant);
  await page.goto('/login');
  await T(page, 'username').fill(username);
  await T(page, 'password').fill(PASSWORD);
  await T(page, 'login-submit').click();
  await expect(T(page, 'me')).toHaveText(username);
  await expect(T(page, 'conn')).toHaveText('live');
}

const tool = (name, over = {}) => ({
  name,
  image: `registry.invalid/${name}@sha256:${HEX}`,
  description: `The ${name} tool`,
  args_json_schema: { type: 'object', properties: {} },
  credentials: [],
  timeout_seconds: 60,
  needs_workspace: false,
  ...over,
});
const seed = (stack, manifests) => stack.control('/control/tools_seed', { manifests });

// CSP violations, console errors and page errors are collected for every test and asserted in afterEach.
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

const stats = (stack) => stack.controlGet('/control/tools_stats');

test('tab is hidden for none and visible for read and admin', async ({ page, stack }) => {
  {
    await signIn(page, stack, 'nobody', 'none');
    await expect(T(page, 'tab-activity')).toBeVisible();
    await expect(T(page, 'tab-tools')).toHaveCount(1);
    await expect(T(page, 'tab-tools')).toBeHidden();
    await page.context().clearCookies();
    await signIn(page, stack, 'reader', 'read');
    await expect(T(page, 'tab-tools')).toBeVisible();
    await page.context().clearCookies();
    await signIn(page, stack, 'boss', 'admin');
    await expect(T(page, 'tab-tools')).toBeVisible();
  }
});

test('keyboard rotation covers four tabs when visible and three when hidden', async ({ page, stack }) => {
  {
    await signIn(page, stack, 'reader', 'read');
    await T(page, 'tab-activity').click();
    await T(page, 'tab-activity').press('ArrowRight');
    await expect(T(page, 'tab-tools')).toHaveAttribute('aria-selected', 'true');
    await expect(T(page, 'tab-tools')).toBeFocused();
    await expect(T(page, 'tools-list-view')).toBeVisible();
    await T(page, 'tab-tools').press('ArrowRight');
    await expect(T(page, 'tab-pending')).toHaveAttribute('aria-selected', 'true');
    await T(page, 'tab-pending').press('ArrowLeft');
    await expect(T(page, 'tab-tools')).toHaveAttribute('aria-selected', 'true');
    await page.context().clearCookies();
    await signIn(page, stack, 'nobody', 'none');
    await T(page, 'tab-activity').click();
    await T(page, 'tab-activity').press('ArrowRight');
    await expect(T(page, 'tab-pending')).toHaveAttribute('aria-selected', 'true');
    await T(page, 'tab-pending').press('ArrowLeft');
    await expect(T(page, 'tab-activity')).toHaveAttribute('aria-selected', 'true');
  }
});

test('a tools deep link without access lands on Pending with the notice', async ({ page, stack }) => {
  {
    await signIn(page, stack, 'nobody', 'none');
    for (const hash of ['#tools', '#tool=x']) {
      await page.goto('/' + hash);
      await expect(T(page, 'tab-pending')).toHaveAttribute('aria-selected', 'true');
      await expect(T(page, 'deeplink-notice')).toHaveText('You do not have access to tools.');
      await expect(T(page, 'tools-list-view')).toBeHidden();
    }
  }
});

test('a transient probe failure keeps the tab and Try again recovers', async ({ page, stack }) => {
  {
    await seed(stack, [tool('alpha')]);
    await user(stack, 'reader', 'read');
    await stack.control('/control/fail_next', { path: LIST, status: 500, method: 'GET' });
    await page.goto('/login');
    await T(page, 'username').fill('reader');
    await T(page, 'password').fill(PASSWORD);
    await T(page, 'login-submit').click();
    await expect(T(page, 'me')).toHaveText('reader');
    await expect(T(page, 'tab-tools')).toBeVisible();
    await stack.control('/control/fail_next', { path: LIST, status: 500, method: 'GET' });
    await T(page, 'tab-tools').click();
    await expect(T(page, 'tools-status')).toHaveText('Tools are unavailable right now.');
    await T(page, 'tools-retry').click();
    await expect(T(page, 'tool-row')).toHaveCount(1);
    await expect(T(page, 'tools-status')).toBeHidden();
  }
});

test('list rows show name repository 12 hex and badges and Load more appends the rest', async ({ page, stack }) => {
  {
    const all = [];
    for (let i = 1; i <= 120; i++) all.push(tool('t' + String(i).padStart(3, '0')));
    all[0] = tool('t001', {
      requires_approval: true,
      exec: { command: ['sh'] },
      background: { max_seconds: 5 },
      volumes: [{ class: 'a' }, { class: 'b' }],
      credentials: ['c1', 'c2', 'c3'],
    });
    all[1] = tool('t002', { volumes: [{ class: 'a' }], credentials: ['c1'] });
    await seed(stack, all);
    await signIn(page, stack);
    await T(page, 'tab-tools').click();
    await expect(T(page, 'tool-row')).toHaveCount(50);
    const first = T(page, 'tool-row').first();
    await expect(first.getByTestId('tool-name')).toHaveText('t001');
    await expect(first.getByTestId('tool-name')).toHaveAttribute('href', '#tool=t001');
    await expect(first.getByTestId('tool-image')).toHaveText('registry.invalid/t001 @ aaaaaaaaaaaa');
    await expect(first.getByTestId('tool-badge-approval')).toHaveText('needs approval');
    await expect(first.getByTestId('tool-badge-exec')).toHaveText('exec');
    await expect(first.getByTestId('tool-badge-background')).toHaveText('background');
    await expect(first.getByTestId('tool-badge-volumes')).toHaveText('2 volumes');
    await expect(first.getByTestId('tool-badge-credentials')).toHaveText('3 credentials');
    const second = T(page, 'tool-row').nth(1);
    await expect(second.getByTestId('tool-badge-volumes')).toHaveText(/^1 volumes?$/);
    await expect(second.getByTestId('tool-badge-credentials')).toHaveText(/^1 credentials?$/);
    await expect(second.getByTestId('tool-badge-exec')).toHaveCount(0);
    await expect(second.getByTestId('tool-badge-approval')).toHaveCount(0);
    await T(page, 'tools-more').click();
    await expect(T(page, 'tool-row')).toHaveCount(100);
    await T(page, 'tools-more').click();
    await expect(T(page, 'tool-row')).toHaveCount(120);
    await expect(T(page, 'tools-more')).toHaveCount(0);
    await T(page, 'tools-refresh').click();
    await expect(T(page, 'tool-row')).toHaveCount(50);
    await expect(T(page, 'tools-more')).toBeVisible();
  }
});

test('a failed Load more keeps the rows and says so', async ({ page, stack }) => {
  {
    const all = [];
    for (let i = 1; i <= 60; i++) all.push(tool('t' + String(i).padStart(3, '0')));
    await seed(stack, all);
    await signIn(page, stack);
    await T(page, 'tab-tools').click();
    await expect(T(page, 'tool-row')).toHaveCount(50);
    await stack.control('/control/fail_next', { path: LIST, status: 500, method: 'GET' });
    await T(page, 'tools-more').click();
    await expect(T(page, 'tools-status')).toHaveText('Could not load more tools.');
    await expect(T(page, 'tool-row')).toHaveCount(50);
    await T(page, 'tools-more').click();
    await expect(T(page, 'tool-row')).toHaveCount(60);
    await expect(T(page, 'tools-status')).toBeHidden();
  }
});

test('empty registry shows the empty text', async ({ page, stack }) => {
  {
    await signIn(page, stack);
    await T(page, 'tab-tools').click();
    await expect(T(page, 'tools-empty')).toHaveText('No tools are registered.');
    await expect(T(page, 'tool-row')).toHaveCount(0);
  }
});

test('unmanageable names and malformed images are rendered inert', async ({ page, stack }) => {
  {
    const long = 'n'.repeat(70);
    const badImage = 'Not A Pinned Image ' + 'x'.repeat(200);
    await seed(stack, [tool('aaa', { image: badImage }), tool(long)]);
    await signIn(page, stack);
    await T(page, 'tab-tools').click();
    await expect(T(page, 'tool-row')).toHaveCount(2);
    const a = T(page, 'tool-row').nth(0);
    const img = await a.getByTestId('tool-image').textContent();
    expect(img.startsWith('Not A Pinned Image xxx')).toBe(true);
    expect(img.endsWith('…')).toBe(true);
    expect(img.length).toBeLessThanOrEqual(121);
    expect(await a.getByTestId('tool-image').getAttribute('title')).toBeNull();
    const b = T(page, 'tool-row').nth(1);
    await expect(b).toContainText('name not manageable here');
    await expect(b).toContainText(long);
    await expect(b.locator('a')).toHaveCount(0);
  }
});

test('detail shows sorted pretty json in a focusable region', async ({ page, stack }) => {
  {
    await seed(stack, [tool('alpha', { zeta: 1, args_json_schema: { type: 'object', b: 1, a: 2 } })]);
    await signIn(page, stack);
    await T(page, 'tab-tools').click();
    await T(page, 'tool-name').first().click();
    await expect(T(page, 'tool-heading')).toHaveText('alpha');
    await expect(T(page, 'tool-heading')).toBeFocused();
    expect(new URL(page.url()).hash).toBe('#tool=alpha');
    const json = T(page, 'tool-json');
    const want = JSON.stringify(
      {
        args_json_schema: { a: 2, b: 1, type: 'object' },
        credentials: [],
        description: 'The alpha tool',
        image: `registry.invalid/alpha@sha256:${HEX}`,
        name: 'alpha',
        needs_workspace: false,
        parallel_safe: false,
        requires_approval: false,
        resources: {},
        timeout_seconds: 60,
        uses: { capabilities: [], llm: false },
        zeta: 1,
      },
      null,
      2,
    );
    await expect(json).toHaveText(want);
    await expect(json).toHaveAttribute('role', 'region');
    expect((await json.getAttribute('aria-label')).length).toBeGreaterThan(0);
    expect(await json.getAttribute('title')).toBeNull();
    await expect(json).toHaveAttribute('tabindex', '0');
    await json.focus();
    await expect(json).toBeFocused();
    await T(page, 'tools-all').click();
    await expect(T(page, 'tool-row')).toHaveCount(1);
    expect(new URL(page.url()).hash).toBe('#tools');
  }
});

test('a missing tool and a bad name hash show not found without a bad request', async ({ page, stack }) => {
  {
    await signIn(page, stack);
    await page.goto('/#tool=gone_tool');
    await expect(T(page, 'tools-status')).toHaveText('That tool was not found. It may have been deleted.');
    await expect(T(page, 'tools-all')).toBeVisible();
    const before = await stats(stack);
    await page.evaluate(() => {
      location.hash = '#tool=Bad';
    });
    await expect(T(page, 'tools-status')).toHaveText('That tool was not found. It may have been deleted.');
    await expect(T(page, 'tools-all')).toBeVisible();
    await page.waitForTimeout(300);
    expect((await stats(stack)).gets).toBe(before.gets);
  }
});

test('tools links survive login', async ({ page, stack }) => {
  {
    await seed(stack, [tool('x')]);
    await user(stack, 'reader', 'read');
    for (const [hash, check] of [
      ['#tool=x', async () => expect(T(page, 'tool-heading')).toHaveText('x')],
      ['#tools', async () => expect(T(page, 'tool-row')).toHaveCount(1)],
    ]) {
      await page.context().clearCookies();
      await page.goto('/' + hash);
      await expect(T(page, 'login-submit')).toBeVisible();
      await T(page, 'username').fill('reader');
      await T(page, 'password').fill(PASSWORD);
      await T(page, 'login-submit').click();
      await expect(T(page, 'me')).toHaveText('reader');
      expect(new URL(page.url()).hash).toBe(hash);
      await check();
    }
  }
});

test('hostile list and detail content stays inert', async ({ page, stack }) => {
  {
    const evil = '</script><img src=x onerror=alert(1)>';
    await seed(stack, [
      tool('x', {
        description: evil,
        image: `<script>alert(1)</script>‮\u0000reg@sha256:${HEX}`,
      }),
    ]);
    await signIn(page, stack);
    await T(page, 'tab-tools').click();
    await expect(T(page, 'tool-row')).toHaveCount(1);
    await expect(T(page, 'tool-image')).toContainText('<script>alert(1)</script>');
    await expect(T(page, 'tool-image')).toContainText('\\u202E');
    await expect(T(page, 'tool-image')).toContainText('\\u0000');
    await expect(page.locator('#tools-view img')).toHaveCount(0);
    await expect(page.locator('#tools-view script')).toHaveCount(0);
    await T(page, 'tool-name').click();
    await expect(T(page, 'tool-json')).toContainText('\\u202E');
    await expect(T(page, 'tool-json')).toContainText(evil);
    await expect(page.locator('#tools-view img')).toHaveCount(0);
    await expect(page.locator('#tools-view script')).toHaveCount(0);
    const raw = await T(page, 'tool-json').textContent();
    expect(raw).not.toContain('‮');
  }
});

test('mobile width has no horizontal page scroll', async ({ page, stack }) => {
  {
    await page.setViewportSize({ width: 375, height: 800 });
    await seed(stack, [tool('wide', { image: 'registry.invalid/' + 'p'.repeat(300) + `@sha256:${HEX}`, description: 'd'.repeat(5 * 1024) })]);
    await signIn(page, stack);
    await T(page, 'tab-tools').click();
    await expect(T(page, 'tool-row')).toHaveCount(1);
    const fits = () => page.evaluate(() => document.documentElement.scrollWidth <= document.documentElement.clientWidth);
    expect(await fits()).toBe(true);
    await T(page, 'tool-name').click();
    await expect(T(page, 'tool-json')).toBeVisible();
    expect(await fits()).toBe(true);
  }
});

const getDelay = (stack, ms) => stack.control('/control/tools_set_get_delay', { ms });

test('a slow detail answer does not overwrite a bad-name not found', async ({ page, stack }) => {
  await seed(stack, [tool('alpha')]);
  await signIn(page, stack);
  await getDelay(stack, 800);
  await page.evaluate(() => {
    location.hash = '#tool=alpha';
  });
  await getDelay(stack, 0);
  await page.evaluate(() => {
    location.hash = '#tool=Bad';
  });
  await expect(T(page, 'tools-status')).toHaveText('That tool was not found. It may have been deleted.');
  await page.waitForTimeout(1200);
  await expect(T(page, 'tools-status')).toHaveText('That tool was not found. It may have been deleted.');
  await expect(T(page, 'tool-json')).toHaveCount(0);
});

test('a slow list answer is discarded when a detail is opened', async ({ page, stack }) => {
  await seed(stack, [tool('alpha'), tool('beta')]);
  await signIn(page, stack);
  await getDelay(stack, 800);
  await page.evaluate(() => {
    location.hash = '#tools';
  });
  await getDelay(stack, 0);
  await page.evaluate(() => {
    location.hash = '#tool=beta';
  });
  await expect(T(page, 'tool-heading')).toHaveText('beta');
  await page.waitForTimeout(1200);
  await expect(T(page, 'tool-heading')).toHaveText('beta');
  await expect(T(page, 'tool-row')).toHaveCount(0);
});

test('a slow detail A is discarded when detail B is opened', async ({ page, stack }) => {
  await seed(stack, [tool('alpha'), tool('beta')]);
  await signIn(page, stack);
  await getDelay(stack, 800);
  await page.evaluate(() => {
    location.hash = '#tool=alpha';
  });
  await getDelay(stack, 0);
  await page.evaluate(() => {
    location.hash = '#tool=beta';
  });
  await expect(T(page, 'tool-heading')).toHaveText('beta');
  await page.waitForTimeout(1200);
  await expect(T(page, 'tool-heading')).toHaveText('beta');
  await expect(T(page, 'tool-json')).toContainText('"name": "beta"');
});

test('a slow detail answer after leaving the tab is ignored', async ({ page, stack }) => {
  await seed(stack, [tool('alpha')]);
  await signIn(page, stack);
  await getDelay(stack, 800);
  await page.evaluate(() => {
    location.hash = '#tool=alpha';
  });
  await T(page, 'tab-pending').click();
  await page.waitForTimeout(1200);
  await expect(T(page, 'tools-detail-view')).toBeHidden();
  await expect(T(page, 'tool-heading')).toHaveCount(0);
});

test('a 403 after the probe hides the tab', async ({ page, stack }) => {
  await seed(stack, [tool('alpha')]);
  await signIn(page, stack);
  await T(page, 'tab-tools').click();
  await expect(T(page, 'tool-row')).toHaveCount(1);
  await stack.control('/control/set_tools_grant', { username: 'alice', grant: 'none' });
  await T(page, 'tools-refresh').click();
  await expect(T(page, 'tab-tools')).toBeHidden();
  await expect(T(page, 'tab-pending')).toHaveAttribute('aria-selected', 'true');
  await expect(T(page, 'deeplink-notice')).toHaveText('You do not have access to tools.');
});

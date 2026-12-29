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

test('keyboard rotation covers every visible tab, with and without Tools', async ({ page, stack }) => {
  {
    await signIn(page, stack, 'reader', 'read');
    await expect(T(page, 'tab-tools')).toBeVisible();
    await expect(T(page, 'tab-delegated')).toBeVisible();
    await T(page, 'tab-activity').click();
    await T(page, 'tab-activity').press('ArrowRight');
    await expect(T(page, 'tab-tools')).toHaveAttribute('aria-selected', 'true');
    await expect(T(page, 'tab-tools')).toBeFocused();
    await expect(T(page, 'tools-list-view')).toBeVisible();
    // Acting for others follows Tools (the fake serves delegated access), then the rotation wraps to Pending.
    await T(page, 'tab-tools').press('ArrowRight');
    await expect(T(page, 'tab-notices')).toHaveAttribute('aria-selected', 'true');
    await T(page, 'tab-notices').press('ArrowRight');
    await expect(T(page, 'tab-delegated')).toHaveAttribute('aria-selected', 'true');
    await T(page, 'tab-delegated').press('ArrowRight');
    await expect(T(page, 'tab-pending')).toHaveAttribute('aria-selected', 'true');
    await T(page, 'tab-pending').press('ArrowLeft');
    await expect(T(page, 'tab-delegated')).toHaveAttribute('aria-selected', 'true');
    await T(page, 'tab-delegated').press('ArrowLeft');
    await expect(T(page, 'tab-notices')).toHaveAttribute('aria-selected', 'true');
    await T(page, 'tab-notices').press('ArrowLeft');
    await expect(T(page, 'tab-tools')).toHaveAttribute('aria-selected', 'true');
    await page.context().clearCookies();
    await signIn(page, stack, 'nobody', 'none');
    await expect(T(page, 'tab-delegated')).toBeVisible();
    await expect(T(page, 'tab-tools')).toHaveAttribute('data-probed', '1');
    await expect(T(page, 'tab-tools')).toBeHidden();
    await T(page, 'tab-activity').click();
    await T(page, 'tab-activity').press('ArrowRight');
    await expect(T(page, 'tab-notices')).toHaveAttribute('aria-selected', 'true');
    await T(page, 'tab-notices').press('ArrowRight');
    await expect(T(page, 'tab-delegated')).toHaveAttribute('aria-selected', 'true');
    await T(page, 'tab-delegated').press('ArrowRight');
    await expect(T(page, 'tab-pending')).toHaveAttribute('aria-selected', 'true');
    await T(page, 'tab-pending').press('ArrowLeft');
    await expect(T(page, 'tab-delegated')).toHaveAttribute('aria-selected', 'true');
    await T(page, 'tab-delegated').press('ArrowLeft');
    await expect(T(page, 'tab-notices')).toHaveAttribute('aria-selected', 'true');
    await T(page, 'tab-notices').press('ArrowLeft');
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

test('a transient list failure keeps the tab and Try again recovers', async ({ page, stack }) => {
  {
    await seed(stack, [tool('alpha')]);
    await signIn(page, stack, 'reader', 'read');
    await expect(T(page, 'tab-tools')).toBeVisible();
    await stack.control('/control/fail_next', { path: LIST, status: 500, method: 'GET' });
    await T(page, 'tab-tools').click();
    await expect(T(page, 'tools-status')).toHaveText('Tools are unavailable right now.');
    await T(page, 'tools-retry').click();
    await expect(T(page, 'tool-row')).toHaveCount(1);
    await expect(T(page, 'tools-status')).toBeHidden();
  }
});

// The tab comes from the session object's grants (computed in the BFF by core's matching rule), with no request to the tools routes.
const toolsRequests = (page) => {
  const seen = [];
  page.on('request', (r) => {
    const p = new URL(r.url()).pathname;
    if (p.startsWith('/api/tools')) seen.push(r.method() + ' ' + p);
  });
  return seen;
};

async function signInWith(page, stack, username, extra) {
  await stack.control('/control/add_user', { username, password: PASSWORD, ...extra });
  await page.context().clearCookies();
  await page.goto('/login');
  await T(page, 'username').fill(username);
  await T(page, 'password').fill(PASSWORD);
  await T(page, 'login-submit').click();
  await expect(T(page, 'me')).toHaveText(username);
  await expect(T(page, 'tab-tools')).toHaveAttribute('data-probed', '1');
}

test('the Tools tab follows the session grants, and no probe request is made', async ({ page, stack }) => {
  const seen = toolsRequests(page);
  const grant = (resource, verb) => ({ permissions: [{ resource, verb }] });
  const cases = [
    ['reader', { tools_grant: 'read' }, true],
    ['editor', { tools_grant: 'admin' }, true],
    ['wild', grant('admin:*', 'admin'), true],
    ['wildread', grant('admin:*', 'read'), true],
    ['operator', grant('admin:users', 'admin'), false],
    ['invoker', grant('admin:tools', 'invoke'), false],
    ['crosskind', grant('tool:*', 'admin'), false],
    ['plain', {}, false],
  ];
  for (const [name, extra, visible] of cases) {
    await signInWith(page, stack, name, extra);
    if (visible) await expect(T(page, 'tab-tools'), name).toBeVisible();
    else await expect(T(page, 'tab-tools'), name).toBeHidden();
    // The session object said so: nothing asked the tools routes.
    expect(seen, name).toEqual([]);
    expect((await stats(stack)).lists, name).toBe(0);
  }
  // The route itself agrees with the matcher for the wildcard operator.
  await signInWith(page, stack, 'wild2', grant('admin:*', 'admin'));
  await T(page, 'tab-tools').click();
  await expect(T(page, 'tools-list-view')).toBeVisible();
  await expect(T(page, 'tools-status')).toBeHidden();
  expect(seen).toEqual(['GET /api/tools']);
});

test('a session object without grants falls back to one probe of the list', async ({ page, stack }) => {
  await stack.control('/control/session_shape', { omit: ['permissions'] });
  const seen = toolsRequests(page);
  await signInWith(page, stack, 'reader', { tools_grant: 'read' });
  await expect(T(page, 'tab-tools')).toBeVisible();
  expect(seen).toEqual(['GET /api/tools']);
  await signInWith(page, stack, 'nobody', { tools_grant: 'none' });
  await expect(T(page, 'tab-tools')).toBeHidden();
  expect(seen).toEqual(['GET /api/tools', 'GET /api/tools']);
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

// ---- writes: re-pin, editor, review, save outcomes, delete (Task 7) ---------------------------------------------------

const D = require('../../crates/kc-approval-ui/ui/tools-diff.js');
const PIN_NOTE = 'This does not look like a digest-pinned image (name@sha256:<64 hex>). kubeclaw will refuse it if it is not.';
const RACE = 'kubeclaw checks that nobody else changed this tool when you save. A change made at the very same moment can still be overwritten.';
const LOST = 'Unsaved changes are lost if you leave this page.';
const digest = (c) => `registry.invalid/alpha@sha256:${c.repeat(64)}`;

const stored = async (stack) => (await stack.controlGet('/control/tools')).tools;
const storedOne = async (stack, name) => (await stored(stack)).find((t) => t.name === name);
const admin = (page, stack) => signIn(page, stack, 'boss', 'admin');

async function openDetail(page, name) {
  await page.goto('/#tool=' + name);
  await expect(T(page, 'tool-heading')).toHaveText(name);
}

// Opens the editor on a tool, applies `change` to the parsed manifest, fills the text and clicks Review changes.
async function editAndReview(page, name, change) {
  await openDetail(page, name);
  await T(page, 'tool-edit').click();
  const m = JSON.parse(await T(page, 'tool-json-input').inputValue());
  change(m);
  await T(page, 'tool-json-input').fill(JSON.stringify(m, null, 2));
  await T(page, 'tool-review-btn').click();
}

test('repin from a list row shows the advisory warning and a reviewed save', async ({ page, stack }) => {
  await seed(stack, [tool('alpha')]);
  await admin(page, stack);
  await T(page, 'tab-tools').click();
  await T(page, 'tool-row').first().getByTestId('tool-repin').click();
  await expect(T(page, 'tool-heading')).toHaveText('alpha');
  const loaded = await page.evaluate(async () => (await (await fetch('/api/tools/alpha')).json()).manifest);
  const input = T(page, 'tool-image-input');
  await expect(input).toBeVisible();
  await expect(T(page, 'tool-review-btn')).toBeDisabled();
  await input.fill('registry.invalid/alpha:latest');
  await expect(T(page, 'tool-image-warning')).toHaveText(PIN_NOTE);
  await expect(T(page, 'tool-image-warning')).toHaveAttribute('role', 'status');
  await expect(T(page, 'tool-review-btn')).toBeEnabled();
  await input.fill(digest('a'));
  await expect(T(page, 'tool-review-btn')).toBeDisabled();
  await input.fill('');
  await expect(T(page, 'tool-review-btn')).toBeDisabled();
  await input.fill(digest('b'));
  await expect(T(page, 'tool-image-warning')).toBeHidden();
  await expect(T(page, 'tool-review-btn')).toBeEnabled();
  await T(page, 'tool-review-btn').click();
  await expect(T(page, 'tool-review')).toBeVisible();
  await expect(T(page, 'tool-review').getByRole('heading', { level: 3 })).toHaveText('Review changes');
  await expect(T(page, 'tool-review').getByRole('heading', { level: 3 })).toBeFocused();
  const sens = T(page, 'tool-review-sensitive');
  await expect(sens).toContainText(digest('a'));
  await expect(sens).toContainText(digest('b'));
  await expect(T(page, 'tool-review')).toContainText(RACE);
  await expect(T(page, 'tool-save')).toBeDisabled();
  await T(page, 'tool-ack').check();
  await expect(T(page, 'tool-save')).toBeEnabled();
  await T(page, 'tool-back').click();
  await expect(input).toHaveValue(digest('b'));
  await input.fill(digest('c'));
  await T(page, 'tool-review-btn').click();
  await expect(T(page, 'tool-ack')).not.toBeChecked();
  await expect(T(page, 'tool-save')).toBeDisabled();
  await T(page, 'tool-ack').check();
  await T(page, 'tool-save').click();
  await expect(T(page, 'toast')).toHaveText('Saved alpha.');
  await expect(T(page, 'tool-heading')).toHaveText('alpha');
  await expect(T(page, 'tool-json')).toContainText(digest('c'));
  expect((await stats(stack)).puts).toBe(1);
  // The sent manifest is the loaded one (as core serves it) with only the image changed.
  const after = await storedOne(stack, 'alpha');
  expect(after).toEqual({ ...loaded, image: digest('c') });
});

test('json edit lists changed fields and refuses bad drafts inline', async ({ page, stack }) => {
  await seed(stack, [tool('alpha')]);
  await admin(page, stack);
  await editAndReview(page, 'alpha', (m) => {
    m.timeout_seconds = 4242;
    m.requires_approval = true;
  });
  await expect(T(page, 'tool-review-other')).toContainText('timeout_seconds');
  await expect(T(page, 'tool-review-other')).not.toContainText('4242');
  const sens = T(page, 'tool-review-sensitive');
  await expect(sens).toContainText('requires_approval');
  await expect(sens).toContainText('false');
  await expect(sens).toContainText('true');
  await T(page, 'tool-back').click();
  const input = T(page, 'tool-json-input');
  await expect(input).toHaveAttribute('spellcheck', 'false');
  expect((await input.getAttribute('aria-label')).length).toBeGreaterThan(0);
  await expect(T(page, 'tool-editor')).toContainText(LOST);
  // Keys reordered only: nothing to save.
  const m = await page.evaluate(async () => (await (await fetch('/api/tools/alpha')).json()).manifest);
  const reordered = Object.fromEntries(Object.keys(m).sort().reverse().map((k) => [k, m[k]]));
  await input.fill(JSON.stringify(reordered));
  await T(page, 'tool-review-btn').click();
  await expect(T(page, 'tool-review-empty')).toHaveText('No changes to save.');
  await expect(T(page, 'tool-save')).toBeDisabled();
  await T(page, 'tool-back').click();
  const flat = await stats(stack);
  const refuse = async (text, message) => {
    await input.fill(text);
    await T(page, 'tool-review-btn').click();
    const err = T(page, 'tool-json-error');
    await expect(err).toHaveAttribute('role', 'alert');
    if (message instanceof RegExp) await expect(err).toHaveText(message);
    else await expect(err).toHaveText(message);
    await expect(T(page, 'tool-review')).toHaveCount(0);
  };
  await refuse('{"name": ', /^Not valid JSON: /);
  await refuse('[1]', 'The manifest must be a JSON object.');
  await refuse('{"name": "alpha", "name": "alpha"}', 'Duplicate key "name". Remove one.');
  await refuse(JSON.stringify({ ...m, name: 'other' }), "A tool's name cannot be changed here. Use New tool to create one under another name.");
  await refuse(JSON.stringify(m).replace('"timeout_seconds":60', '"timeout_seconds":1e400'), 'Number out of range: 1e400');
  await refuse('{"name": "alpha", "a": {"b": 1, "b": 2}}', 'Duplicate key "b". Remove one.');
  expect(await stats(stack)).toEqual(flat);
});

test('a core 400 from the editor shows inline with its field and keeps the draft', async ({ page, stack }) => {
  await seed(stack, [tool('alpha')]);
  await admin(page, stack);
  await editAndReview(page, 'alpha', (m) => {
    m.image = 'bad';
  });
  await T(page, 'tool-ack').check();
  await T(page, 'tool-save').click();
  const err = T(page, 'tool-save-error');
  await expect(err).toHaveAttribute('role', 'alert');
  await expect(err).toContainText('must match');
  await expect(err).toContainText('image');
  await expect(T(page, 'tool-json-input')).toBeVisible();
  expect(await T(page, 'tool-json-input').inputValue()).toContain('"image": "bad"');
  await T(page, 'tool-review-btn').click();
  await expect(T(page, 'tool-review')).toBeVisible();
  await T(page, 'tool-back').click();
  await expect(T(page, 'tool-json-input')).toBeVisible();
  expect(await T(page, 'tool-json-input').inputValue()).toContain('"image": "bad"');
  // Core's `invalid_manifest` for a failure at the document root carries no field: the message alone is shown.
  await stack.control('/control/fail_next', { path: '/admin/registry/tools/alpha', method: 'PUT', status: 400, body: { code: 'invalid_manifest', message: 'core says no' } });
  await T(page, 'tool-review-btn').click();
  await T(page, 'tool-ack').check();
  await T(page, 'tool-save').click();
  await expect(T(page, 'tool-save-error')).toHaveText('core says no');
  expect(await T(page, 'tool-json-input').inputValue()).toContain('"image": "bad"');
});

test('an unknown manifest property and an invalid_manifest with a dotted field render inline', async ({ page, stack }) => {
  await seed(stack, [tool('alpha')]);
  await admin(page, stack);
  await editAndReview(page, 'alpha', (m) => {
    m.description = 'changed';
  });
  const save = async (body) => {
    await stack.control('/control/fail_next', { path: '/admin/registry/tools/alpha', method: 'PUT', status: 400, body });
    await T(page, 'tool-ack').check();
    await T(page, 'tool-save').click();
  };
  await save({ code: 'unknown_field', message: '`limits.zzz` is not a field of this request', field: 'limits.zzz' });
  const err = T(page, 'tool-save-error');
  await expect(err).toHaveAttribute('role', 'alert');
  await expect(err).toHaveText('kubeclaw does not accept the property "limits.zzz". Remove it from the manifest and save again.');
  expect(await T(page, 'tool-json-input').inputValue()).toContain('changed');
  await T(page, 'tool-review-btn').click();
  await save({ code: 'invalid_manifest', message: '"x" is not of type "integer"', field: 'resources.cpu' });
  await expect(T(page, 'tool-save-error')).toHaveText('"x" is not of type "integer" (field: resources.cpu)');
  expect(await T(page, 'tool-json-input').inputValue()).toContain('changed');
});

test('create shows the skeleton and lists every set sensitive field', async ({ page, stack }) => {
  await admin(page, stack);
  await T(page, 'tab-tools').click();
  await T(page, 'tool-new').click();
  await expect(T(page, 'tool-json-input')).toHaveValue(D.skeletonText());
  const m = JSON.parse(D.skeletonText());
  m.name = 'newtool';
  m.image = `registry.invalid/newtool@sha256:${HEX}`;
  m.description = 'fresh';
  m.credentials = ['cred-one', 'cred-two'];
  m.exec = { command: ['sh', '-c', 'true'] };
  await T(page, 'tool-json-input').fill(JSON.stringify(m, null, 2));
  await T(page, 'tool-review-btn').click();
  await expect(T(page, 'tool-review').getByRole('heading', { level: 3 })).toHaveText('Review new tool');
  const sens = T(page, 'tool-review-sensitive');
  await expect(sens).toContainText('(not set: defaults to false, calls are not held for approval)');
  await expect(sens).toContainText('["cred-one","cred-two"]');
  await expect(sens).toContainText('{"command":["sh","-c","true"]}');
  await expect(sens).toContainText(m.image);
  await T(page, 'tool-ack').check();
  await T(page, 'tool-save').click();
  await expect(T(page, 'toast')).toHaveText('Created newtool.');
  expect((await stats(stack)).puts).toBe(1);
  await expect(T(page, 'tool-heading')).toHaveText('newtool');
  expect(new URL(page.url()).hash).toBe('#tool=newtool');
  await T(page, 'tools-all').click();
  await expect(T(page, 'tool-row')).toHaveCount(1);
  await expect(T(page, 'tool-row').first().getByTestId('tool-name')).toHaveText('newtool');
});

test('creating an existing name shows the exists banner and Open it', async ({ page, stack }) => {
  await seed(stack, [tool('alpha')]);
  await admin(page, stack);
  await T(page, 'tab-tools').click();
  await T(page, 'tool-new').click();
  await T(page, 'tool-json-input').fill(JSON.stringify(tool('alpha', { description: 'second' }), null, 2));
  await T(page, 'tool-review-btn').click();
  await T(page, 'tool-ack').check();
  await T(page, 'tool-save').click();
  await expect(T(page, 'tool-banner')).toHaveText(/A tool named alpha already exists\./);
  await expect(T(page, 'tool-banner')).toHaveAttribute('role', 'alert');
  expect((await storedOne(stack, 'alpha')).description).toBe('The alpha tool');
  await T(page, 'tool-open-existing').click();
  await expect(T(page, 'tool-heading')).toHaveText('alpha');
  expect(new URL(page.url()).hash).toBe('#tool=alpha');
  await expect(T(page, 'tool-json')).toContainText('The alpha tool');
});

test('reserved name shows the advisory note then core\'s 400', async ({ page, stack }) => {
  await admin(page, stack);
  await T(page, 'tab-tools').click();
  await T(page, 'tool-new').click();
  await T(page, 'tool-json-input').fill(JSON.stringify(tool('kubeclaw_x'), null, 2));
  await T(page, 'tool-review-btn').click();
  await expect(T(page, 'tool-json-note').first()).toContainText('reserved');
  await expect(T(page, 'tool-json-note').first()).toHaveAttribute('role', 'status');
  await T(page, 'tool-ack').check();
  await T(page, 'tool-save').click();
  await expect(T(page, 'tool-save-error')).toContainText('reserved');
  await expect(T(page, 'tool-json-input')).toBeVisible();
});

test('conflict: a change behind our back shows the banner, Reload latest and the draft', async ({ page, stack }) => {
  await seed(stack, [tool('alpha')]);
  await admin(page, stack);
  await editAndReview(page, 'alpha', (m) => {
    m.description = 'my draft text';
  });
  await stack.control('/control/tools_mutate', { name: 'alpha', patch: { timeout_seconds: 99 } });
  await T(page, 'tool-ack').check();
  await T(page, 'tool-save').click();
  await expect(T(page, 'tool-banner')).toContainText('This tool was changed by someone else after you opened it.');
  await expect(T(page, 'tool-banner')).toHaveAttribute('role', 'alert');
  expect((await storedOne(stack, 'alpha')).description).toBe('The alpha tool');
  await T(page, 'tool-reload').click();
  await expect(T(page, 'tool-json')).toContainText('"timeout_seconds": 99');
  const draft = T(page, 'tool-draft');
  await expect(draft.locator('summary')).toHaveText('Your draft');
  await draft.locator('summary').click();
  await expect(draft).toContainText('my draft text');
  await expect(draft.locator('textarea, input')).toHaveCount(0);
});

test('gone: removal behind our back offers Recreate it', async ({ page, stack }) => {
  await seed(stack, [tool('alpha')]);
  await admin(page, stack);
  const gone = async () => {
    await editAndReview(page, 'alpha', (m) => {
      m.description = 'recreated text';
    });
    await stack.control('/control/tools_remove', { name: 'alpha' });
    await T(page, 'tool-ack').check();
    await T(page, 'tool-save').click();
    await expect(T(page, 'tool-banner')).toContainText('This tool was deleted after you opened it.');
  };
  await gone();
  await T(page, 'tool-to-list').click();
  await expect(T(page, 'tools-empty')).toBeVisible();
  await seed(stack, [tool('alpha')]);
  await gone();
  const putsBefore = (await stats(stack)).puts;
  await T(page, 'tool-recreate').click();
  expect(await T(page, 'tool-json-input').inputValue()).toContain('recreated text');
  await T(page, 'tool-review-btn').click();
  await expect(T(page, 'tool-review').getByRole('heading', { level: 3 })).toHaveText('Review new tool');
  await T(page, 'tool-ack').check();
  await T(page, 'tool-save').click();
  await expect(T(page, 'toast')).toHaveText('Created alpha.');
  expect((await stats(stack)).puts).toBe(putsBefore + 1);
  expect((await storedOne(stack, 'alpha')).description).toBe('recreated text');
});

test('delete needs the exact name and handles conflict and referenced', async ({ page, stack }) => {
  await seed(stack, [tool('alpha'), tool('beta'), tool('gamma'), tool('delta')]);
  await admin(page, stack);
  await openDetail(page, 'alpha');
  await T(page, 'tool-delete').click();
  const panel = T(page, 'tool-delete-panel');
  await expect(panel).toContainText('Deleting alpha removes it from kubeclaw. Type the tool name to confirm.');
  await expect(panel.getByRole('heading')).toBeFocused();
  const confirm = T(page, 'tool-delete-confirm');
  await expect(confirm).toBeDisabled();
  for (const v of ['Alpha', 'alpha ', 'alph']) {
    await T(page, 'tool-delete-input').fill(v);
    await expect(confirm).toBeDisabled();
  }
  await T(page, 'tool-delete-cancel').click();
  await expect(panel).toHaveCount(0);
  await T(page, 'tool-delete').click();
  await T(page, 'tool-delete-input').fill('alpha');
  await expect(confirm).toBeEnabled();
  await confirm.click();
  await expect(T(page, 'toast')).toHaveText('Deleted alpha.');
  await expect(T(page, 'tool-row')).toHaveCount(3);
  expect((await stored(stack)).map((t) => t.name)).not.toContain('alpha');
  // changed behind our back
  await openDetail(page, 'beta');
  await T(page, 'tool-delete').click();
  await stack.control('/control/tools_mutate', { name: 'beta', patch: { description: 'moved on' } });
  await T(page, 'tool-delete-input').fill('beta');
  await T(page, 'tool-delete-confirm').click();
  await expect(T(page, 'tool-banner')).toContainText('This tool changed after you opened it. Reload and check before deleting.');
  expect((await stored(stack)).map((t) => t.name)).toContain('beta');
  await T(page, 'tool-reload').click();
  await expect(T(page, 'tool-json')).toContainText('moved on');
  // referenced
  await stack.control('/control/tools_set_referenced', { name: 'gamma', referenced: true });
  await openDetail(page, 'gamma');
  await T(page, 'tool-delete').click();
  await T(page, 'tool-delete-input').fill('gamma');
  await T(page, 'tool-delete-confirm').click();
  await expect(T(page, 'tool-banner')).toContainText('the tool is still referenced and cannot be deleted');
  // removed behind our back
  await openDetail(page, 'delta');
  await T(page, 'tool-delete').click();
  await stack.control('/control/tools_remove', { name: 'delta' });
  await T(page, 'tool-delete-input').fill('delta');
  await T(page, 'tool-delete-confirm').click();
  await expect(T(page, 'tool-banner')).toContainText('That tool was already deleted.');
  await T(page, 'tool-to-list').click();
  await expect(T(page, 'tool-row')).toHaveCount(2);
});

test('read_only user save shows core\'s 403 message and the bodiless fallback', async ({ page, stack }) => {
  await seed(stack, [tool('alpha')]);
  await signIn(page, stack, 'reader', 'read');
  await editAndReview(page, 'alpha', (m) => {
    m.description = 'nope';
  });
  await T(page, 'tool-ack').check();
  await T(page, 'tool-save').click();
  await expect(T(page, 'tool-save-error')).toContainText('requires the');
  await expect(T(page, 'tab-tools')).toBeVisible();
  await stack.control('/control/set_bare_403', { on: true });
  await T(page, 'tool-save').click();
  await expect(T(page, 'tool-save-error')).toHaveText('You can view tools but not change them.');
  await expect(T(page, 'tab-tools')).toBeVisible();
  expect((await storedOne(stack, 'alpha')).description).toBe('The alpha tool');
});

test('warnings after a save are listed until dismissed', async ({ page, stack }) => {
  await seed(stack, [tool('alpha')]);
  await admin(page, stack);
  await editAndReview(page, 'alpha', (m) => {
    m.requires_approval = true;
    m.parallel_safe = true;
  });
  await T(page, 'tool-ack').check();
  await T(page, 'tool-save').click();
  await expect(T(page, 'toast')).toHaveText('Saved alpha.');
  const w = T(page, 'tool-warnings');
  await expect(w).toContainText('kubeclaw warnings');
  await expect(w).toContainText('parallel_safe has no effect while requires_approval is true');
  await w.getByRole('button').click();
  await expect(w).toHaveCount(0);
});

test('hostile warning text is clipped, capped and inert', async ({ page, stack }) => {
  const evil = '</script><img src=x onerror=alert(1)>\u202E\u0000end';
  const long = 'L'.repeat(900);
  const warnings = [evil, long, 7, null, ...Array.from({ length: 30 }, (_, i) => 'w' + i)];
  await stack.control('/control/tools_set_warnings', { warnings });
  await seed(stack, [tool('alpha')]);
  await admin(page, stack);
  await editAndReview(page, 'alpha', (m) => {
    m.description = 'changed';
  });
  await T(page, 'tool-ack').check();
  await T(page, 'tool-save').click();
  const items = T(page, 'tool-warnings').locator('li');
  // The BFF keeps strings only and at most 20.
  await expect(items).toHaveCount(20);
  await expect(items.nth(0)).toContainText('</script><img src=x onerror=alert(1)>');
  await expect(items.nth(0)).toContainText('\\u202E');
  await expect(items.nth(0)).toContainText('\\u0000');
  const second = await items.nth(1).textContent();
  expect(second.length).toBeLessThanOrEqual(501);
  expect(second.startsWith('LLLL')).toBe(true);
  await expect(items.nth(2)).toHaveText('w0');
  await expect(page.locator('#tools-view img')).toHaveCount(0);
  await expect(page.locator('#tools-view script')).toHaveCount(0);
  const raw = await T(page, 'tool-warnings').textContent();
  expect(raw).not.toContain('\u202E');
});

test('a delete whose outcome is unknown says so, and plain unavailable says nothing was deleted', async ({ page, stack }) => {
  await seed(stack, [tool('alpha')]);
  await admin(page, stack);
  let body = '{"code":"upstream_outcome_unknown","message":"x"}';
  await page.route('**/api/tools/alpha?*', (route) => {
    if (route.request().method() !== 'DELETE') return route.continue();
    return route.fulfill({ status: 502, contentType: 'application/json', body });
  });
  await openDetail(page, 'alpha');
  await T(page, 'tool-delete').click();
  await T(page, 'tool-delete-input').fill('alpha');
  await T(page, 'tool-delete-confirm').click();
  await expect(T(page, 'tool-banner')).toContainText('kubeclaw did not answer in time. The tool may or may not have been deleted; reload the tool to check.');
  body = '{"code":"upstream_unavailable","message":"x"}';
  await T(page, 'tool-delete-confirm').click();
  await expect(T(page, 'tool-banner')).toContainText('kubeclaw is unavailable. Nothing was deleted.');
  expect((await stored(stack)).map((t) => t.name)).toContain('alpha');
});

test('a draft over one MiB shows the 413 message', async ({ page, stack }) => {
  await seed(stack, [tool('alpha')]);
  await admin(page, stack);
  await openDetail(page, 'alpha');
  await T(page, 'tool-edit').click();
  await page.evaluate(() => {
    const ta = document.querySelector('[data-testid="tool-json-input"]');
    const m = JSON.parse(ta.value);
    m.description = 'x'.repeat(1100 * 1024);
    ta.value = JSON.stringify(m, null, 2);
  });
  await T(page, 'tool-review-btn').click();
  await T(page, 'tool-ack').check();
  await T(page, 'tool-save').click();
  await expect(T(page, 'tool-save-error')).toHaveText('Manifest too large (max 1 MiB)');
  expect((await storedOne(stack, 'alpha')).description).toBe('The alpha tool');
});

test('an unknown outcome reads may or may not have been saved', async ({ page, stack }) => {
  await seed(stack, [tool('alpha')]);
  await admin(page, stack);
  let mode = 'abort';
  await page.route('**/api/tools/alpha', (route) => {
    if (route.request().method() !== 'PUT') return route.continue();
    if (mode === 'abort') return route.abort();
    if (mode === '408') return route.fulfill({ status: 408, contentType: 'application/json', body: '{"code":"request_timeout","message":"slow"}' });
    if (mode === 'unknown') return route.fulfill({ status: 502, contentType: 'application/json', body: '{"code":"upstream_outcome_unknown","message":"may or may not"}' });
    if (mode === '502') return route.fulfill({ status: 502, contentType: 'application/json', body: '{"code":"upstream_unavailable","message":"down"}' });
    return route.fulfill({ status: 403, contentType: 'application/json', body: '{"code":"origin_mismatch","message":"bad origin"}' });
  });
  await editAndReview(page, 'alpha', (m) => {
    m.description = 'x';
  });
  await T(page, 'tool-ack').check();
  const err = T(page, 'tool-save-error');
  const unknown = 'kubeclaw did not answer in time. The change may or may not have been saved; reload the tool to check.';
  await T(page, 'tool-save').click();
  await expect(err).toHaveText(unknown);
  mode = '408';
  await T(page, 'tool-save').click();
  await expect(err).toHaveText(unknown);
  mode = 'unknown';
  await T(page, 'tool-save').click();
  await expect(err).toHaveText(unknown);
  mode = '502';
  await T(page, 'tool-save').click();
  await expect(err).toHaveText('kubeclaw is unavailable. Nothing was saved.');
  mode = '403';
  await T(page, 'tool-save').click();
  await expect(err).toHaveText('Request refused. Reload the page.');
  await expect(T(page, 'tab-tools')).toBeVisible();
});

test('unsaved draft is lost on reload', async ({ page, stack }) => {
  await seed(stack, [tool('alpha')]);
  await admin(page, stack);
  await openDetail(page, 'alpha');
  await T(page, 'tool-edit').click();
  await T(page, 'tool-json-input').fill('{"name": "alpha", "draft": true}');
  await page.reload();
  await expect(T(page, 'tool-heading')).toHaveText('alpha');
  await expect(T(page, 'tool-json')).toBeVisible();
  await expect(T(page, 'tool-json-input')).toHaveCount(0);
});

test('a slow save answer after leaving the editor is ignored', async ({ page, stack }) => {
  await seed(stack, [tool('alpha')]);
  await admin(page, stack);
  await editAndReview(page, 'alpha', (m) => {
    m.description = 'late';
  });
  await stack.control('/control/tools_set_put_delay', { ms: 1200 });
  await T(page, 'tool-ack').check();
  await T(page, 'tool-save').click();
  await expect(T(page, 'tool-save')).toBeDisabled();
  await page.evaluate(() => {
    location.hash = '#tools';
  });
  await expect(T(page, 'tool-row')).toHaveCount(1);
  await page.waitForTimeout(1800);
  await expect(T(page, 'toast')).toHaveCount(0);
  await expect(T(page, 'tool-review')).toHaveCount(0);
  await expect(T(page, 'tool-heading')).toHaveCount(0);
  await expect(T(page, 'tool-row')).toHaveCount(1);
  await expect(T(page, 'tools-list-view')).toBeVisible();
});

test('a save without a follow-up etag reloads the tool', async ({ page, stack }) => {
  await seed(stack, [tool('alpha')]);
  await admin(page, stack);
  await editAndReview(page, 'alpha', (m) => {
    m.description = 'reloaded text';
  });
  // The compare GET passes, the follow-up GET after the PUT fails: the BFF answers etag null.
  await stack.control('/control/fail_next', { path: '/admin/registry/tools/alpha', method: 'GET', skip: 1, status: 500 });
  const gets = (await stats(stack)).gets;
  await T(page, 'tool-ack').check();
  await T(page, 'tool-save').click();
  await expect(T(page, 'toast')).toHaveText('Saved alpha.');
  await expect(T(page, 'tool-json')).toContainText('reloaded text');
  expect((await stats(stack)).gets).toBe(gets + 2);
  // The reload gave a usable etag: a second edit saves without a conflict.
  await T(page, 'tool-edit').click();
  await T(page, 'tool-json-input').fill((await T(page, 'tool-json-input').inputValue()).replace('reloaded text', 'again'));
  await T(page, 'tool-review-btn').click();
  await T(page, 'tool-ack').check();
  await T(page, 'tool-save').click();
  await expect(T(page, 'toast').last()).toHaveText('Saved alpha.');
  expect((await storedOne(stack, 'alpha')).description).toBe('again');
});

test('a slow delete answer after leaving the page is ignored', async ({ page, stack }) => {
  await seed(stack, [tool('alpha'), tool('beta')]);
  await admin(page, stack);
  await openDetail(page, 'alpha');
  await T(page, 'tool-delete').click();
  await T(page, 'tool-delete-input').fill('alpha');
  await stack.control('/control/tools_set_get_delay', { ms: 1000 });
  await T(page, 'tool-delete-confirm').click();
  await expect(T(page, 'tool-delete-confirm')).toBeDisabled();
  await page.evaluate(() => {
    location.hash = '#tool=beta';
  });
  await stack.control('/control/tools_set_get_delay', { ms: 0 });
  await expect(T(page, 'tool-heading')).toHaveText('beta');
  await page.waitForTimeout(1500);
  await expect(T(page, 'tool-heading')).toHaveText('beta');
  await expect(T(page, 'toast')).toHaveCount(0);
});

// The Tasks tab (read side) against kca-fake: the real BFF binary, the real UI, the fake's task admin API.
const { test, expect } = require('./stack');

const PASSWORD = 'correct horse';
const T = (page, id) => page.getByTestId(id);
const RUNS = { resource: 'admin:agent_runs', verb: 'read' };
const TASKS = { resource: 'admin:tasks', verb: 'read' };
const HOUR = 3600 * 1000;

// A user is added once per stack (adding again would give a new id), with the given extra grants.
async function user(stack, username, permissions) {
  stack.users = stack.users || new Set();
  if (stack.users.has(username)) return;
  stack.users.add(username);
  await stack.control('/control/add_user', { username, password: PASSWORD, permissions });
}

async function signIn(page, stack, username = 'viewer', permissions = [TASKS, RUNS]) {
  await user(stack, username, permissions);
  await page.goto('/login');
  await T(page, 'username').fill(username);
  await T(page, 'password').fill(PASSWORD);
  await T(page, 'login-submit').click();
  await expect(T(page, 'me')).toHaveText(username);
  await expect(T(page, 'conn')).toHaveText('live');
}

const seed = (stack, tasks) => stack.control('/control/tasks_seed', { tasks });
const stats = (stack) => stack.controlGet('/control/tasks_stats');
const iso = (offsetMs) => new Date(Date.now() + offsetMs).toISOString();
const many = (n, make) => Array.from({ length: n }, (_, i) => make(i));
const pairs = async (stack, route = 'list') => (await stats(stack))[route].last_query_pairs;
const rows = (page) => T(page, 'task-row');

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

async function openTasks(page, hash = '#tasks') {
  await page.goto('/' + hash);
  await expect(T(page, hash.startsWith('#task=') ? 'task-detail-heading' : 'tasks-heading')).toBeVisible();
}

// The page says which poll timer it has set (`data-poll-armed`: 'list', 'detail' or '' for none) and counts the timers it has
// set (`data-poll-seq`). The tests wait on those instead of sleeping.
const armedIs = (page, kind) => expect(page.locator('html')).toHaveAttribute('data-poll-armed', kind);
const pollSeq = (page) => page.evaluate(() => Number(document.documentElement.getAttribute('data-poll-seq') || 0));

// Waits until a poll timer of `kind` is set (a request is answered and drawn before the next timer is armed).
const settle = (page, kind = 'list') => armedIs(page, kind);

// Advances the page's fake clock by `ms` and waits until the list route has been asked once more and the next timer is set.
async function tickList(page, stack, ms) {
  await settle(page);
  const seq = await pollSeq(page);
  const before = (await stats(stack)).list.requests;
  await page.clock.runFor(ms);
  await expect.poll(async () => (await stats(stack)).list.requests).toBe(before + 1);
  await expect.poll(() => pollSeq(page)).toBeGreaterThan(seq);
  await settle(page);
}

test('the_tab_appears_only_with_the_grant', async ({ page, stack }) => {
  await signIn(page, stack, 'nobody', []);
  await expect(T(page, 'tab-tasks')).toHaveAttribute('data-probed', '1');
  await expect(T(page, 'tab-tasks')).toBeHidden();
  await page.goto('/#tasks');
  await expect(T(page, 'deeplink-notice')).toHaveText('You do not have access to tasks.');
  await expect(T(page, 'tab-pending')).toHaveAttribute('aria-selected', 'true');
  await expect(T(page, 'tasks-list-view')).toBeHidden();
  await page.context().clearCookies();

  await signIn(page, stack, 'reader', [TASKS]);
  await expect(T(page, 'tab-tasks')).toBeVisible();
  await T(page, 'tab-tasks').click();
  await expect(T(page, 'tasks-heading')).toBeVisible();
  await expect(page).toHaveURL(/#tasks$/);
  await page.context().clearCookies();

  // A tools grant alone says nothing about tasks.
  await user(stack, 'toolsonly', []);
  await stack.control('/control/set_tools_grant', { username: 'toolsonly', grant: 'admin' });
  await signIn(page, stack, 'toolsonly', []);
  await expect(T(page, 'tab-tools')).toBeVisible();
  await expect(T(page, 'tab-tasks')).toBeHidden();
});

test('without_a_permission_list_the_probe_decides', async ({ page, stack }) => {
  await stack.control('/control/session_shape', { omit: ['permissions'] });
  await user(stack, 'reader', [TASKS]);
  await user(stack, 'nobody', []);
  await signIn(page, stack, 'nobody', []);
  await expect(T(page, 'tab-tasks')).toHaveAttribute('data-probed', '1');
  await expect(T(page, 'tab-tasks')).toBeHidden();
  const probe = (await stats(stack)).list;
  expect(probe.requests).toBe(0); // a 403 is refused before the fake counts it
  await page.context().clearCookies();
  await signIn(page, stack, 'reader', [TASKS]);
  await expect(T(page, 'tab-tasks')).toHaveAttribute('data-probed', '1');
  await expect(T(page, 'tab-tasks')).toBeVisible();
  const after = (await stats(stack)).list;
  expect(after.requests).toBe(1);
  expect(after.last_query_pairs).toEqual([['limit', '1']]);
});

test('the_default_list_is_capability_tasks', async ({ page, stack }) => {
  await seed(stack, [
    { external_id: 'cap-a', capability: 'scanner' },
    { external_id: 'cap-b', capability: 'scanner' },
    { external_id: 'job-a', source: 'job' },
  ]);
  await signIn(page, stack);
  await openTasks(page);
  await expect(rows(page)).toHaveCount(2);
  await expect(page.getByTestId('task-external-id').filter({ hasText: 'job-a' })).toHaveCount(0);
  const s = await stats(stack);
  expect(s.list.last_query_pairs).toEqual([
    ['source', 'capability'],
    ['limit', '50'],
  ]);
  expect(s.get.requests).toBe(0);
  expect(s.tree.requests).toBe(0);
  // Newest first.
  await expect(T(page, 'task-link').first()).toContainText('cap-b');
});

test('each_filter_reloads_from_the_top_and_updates_the_fragment', async ({ page, stack }) => {
  await user(stack, 'alice', []);
  await user(stack, 'bob', []);
  await seed(stack, [
    { external_id: 'a1', capability: 'scanner', status: 'running', user: 'alice' },
    { external_id: 'a2', capability: 'scanner', status: 'failed', user: 'bob' },
    { external_id: 'a3', capability: 'mailer', status: 'completed', user: 'alice' },
    { external_id: 'j1', source: 'job', capability: 'mailer', status: 'completed', user: 'bob' },
  ]);
  await signIn(page, stack);
  await openTasks(page);
  await expect(rows(page)).toHaveCount(3);

  await T(page, 'tasks-filter-status').selectOption('failed');
  await expect(rows(page)).toHaveCount(1);
  await expect(T(page, 'task-link')).toContainText('a2');
  expect(await pairs(stack)).toEqual([['status', 'failed'], ['source', 'capability'], ['limit', '50']]);
  await expect(page).toHaveURL(/#tasks\?status=failed$/);

  await T(page, 'tasks-filter-status').selectOption('');
  await expect(rows(page)).toHaveCount(3);
  await expect(page).toHaveURL(/#tasks$/);

  await T(page, 'tasks-filter-capability').fill('mailer');
  await T(page, 'tasks-filter-capability').press('Enter');
  await expect(rows(page)).toHaveCount(1);
  await expect(T(page, 'task-link')).toContainText('a3');
  expect(await pairs(stack)).toEqual([['source', 'capability'], ['capability', 'mailer'], ['limit', '50']]);
  await expect(page).toHaveURL(/#tasks\?capability=mailer$/);

  await T(page, 'tasks-filter-capability').fill('');
  await T(page, 'tasks-filter-capability').press('Enter');
  await expect(rows(page)).toHaveCount(3);
  await T(page, 'tasks-filter-user').fill('bob');
  await T(page, 'tasks-filter-user').press('Enter');
  await expect(rows(page)).toHaveCount(1);
  await expect(T(page, 'task-link')).toContainText('a2');
  await expect(page).toHaveURL(/#tasks\?user=bob$/);

  await T(page, 'tasks-filter-user').fill('');
  await T(page, 'tasks-filter-user').press('Enter');
  await T(page, 'tasks-filter-source').selectOption('job');
  await expect(rows(page)).toHaveCount(1);
  await expect(T(page, 'task-link')).toContainText('j1');
  await expect(page).toHaveURL(/#tasks\?source=job$/);
  await T(page, 'tasks-filter-source').selectOption('any');
  await expect(rows(page)).toHaveCount(4);
  // "any" sends no source at all.
  expect(await pairs(stack)).toEqual([['limit', '50']]);

  // The fragment alone restores the filters.
  await page.goto('/#tasks?status=completed&capability=mailer');
  await page.reload();
  await expect(T(page, 'tasks-filter-status')).toHaveValue('completed');
  await expect(T(page, 'tasks-filter-capability')).toHaveValue('mailer');
  await expect(rows(page)).toHaveCount(1);
});

test('a_service_principal_is_never_offered_as_a_user_filter', async ({ page, stack }) => {
  await user(stack, 'alice', []);
  await seed(stack, [
    { external_id: 'by-svc', user: { id: '6f0e4c3f-9a52-4c3f-9a52-3a6f0e4c3f9a', username: 'svc:scanner', integration: true } },
    { external_id: 'by-alice', user: 'alice' },
  ]);
  await signIn(page, stack);
  await openTasks(page);
  await expect(rows(page)).toHaveCount(2);
  await expect(rows(page).filter({ hasText: 'svc:scanner' })).toHaveCount(1);
  await expect(rows(page).filter({ hasText: 'svc:scanner' }).getByTestId('task-user-filter')).toHaveCount(0);
  await expect(rows(page).filter({ hasText: 'alice' }).getByTestId('task-user-filter')).toHaveCount(1);
  const before = (await stats(stack)).list.requests;
  await T(page, 'tasks-filter-user').fill('svc:scanner');
  await T(page, 'tasks-filter-user').press('Enter');
  await expect(T(page, 'tasks-filter-note')).toContainText('service principals cannot be filtered');
  expect((await stats(stack)).list.requests).toBe(before);
  await expect(page).toHaveURL(/#tasks$/);
  // The row button applies the filter.
  await rows(page).filter({ hasText: 'alice' }).getByTestId('task-user-filter').click();
  await expect(rows(page)).toHaveCount(1);
  await expect(T(page, 'tasks-filter-user')).toHaveValue('alice');
  await expect(page).toHaveURL(/#tasks\?user=alice$/);
});

test('load_more_follows_the_cursor_and_stops_at_500_rows', async ({ page, stack }) => {
  await seed(stack, many(520, (i) => ({ external_id: `bulk-${i}` })));
  await signIn(page, stack);
  await openTasks(page);
  await expect(rows(page)).toHaveCount(50);
  await expect(T(page, 'tasks-capped')).toBeHidden();
  for (let n = 100; n <= 500; n += 50) {
    await T(page, 'tasks-more').click();
    await expect(rows(page)).toHaveCount(n);
  }
  await expect(T(page, 'tasks-capped')).toBeVisible();
  await expect(T(page, 'tasks-capped')).toContainText('Narrow the filters');
  await expect(T(page, 'tasks-more')).toBeHidden();
  const q = await pairs(stack);
  expect(q.map((p) => p[0])).toEqual(['source', 'limit', 'cursor']);
  // Newest first, 520 seeded: the page ends 20 short of the oldest.
  await expect(T(page, 'task-link').first()).toContainText('bulk-519');
  await expect(T(page, 'task-link').last()).toContainText('bulk-20');
});

test('a_running_task_past_its_deadline_shows_the_overdue_marker_and_tooltip', async ({ page, stack }) => {
  await seed(stack, [
    { external_id: 'late', status: 'running', deadline_at: iso(-10 * 60 * 1000) },
    { external_id: 'stored-timed-out', status: 'timed_out', deadline_at: iso(-10 * 60 * 1000) },
    { external_id: 'done', status: 'completed', deadline_at: iso(-10 * 60 * 1000) },
  ]);
  await signIn(page, stack);
  await openTasks(page);
  await expect(rows(page)).toHaveCount(3);
  await expect(T(page, 'task-overdue')).toHaveCount(1);
  const late = rows(page).filter({ hasText: 'late' }).filter({ hasNotText: 'stored' });
  await expect(late.getByTestId('task-overdue')).toHaveText(/overdue \(approximate\)/);
  await expect(late.getByTestId('task-overdue')).toHaveAttribute(
    'title',
    "Past its deadline. The task's own read reports it as timed out; the coordinator has not yet recorded the end.",
  );
  await expect(late.getByTestId('task-status')).toHaveText('running');
  await expect(late.getByTestId('task-deadline')).toContainText('ago');
});

test('a_running_task_inside_its_deadline_does_not', async ({ page, stack }) => {
  await seed(stack, [{ external_id: 'fine', status: 'running', deadline_at: iso(2 * HOUR + 5 * 60 * 1000) }]);
  await signIn(page, stack);
  await openTasks(page);
  await expect(rows(page)).toHaveCount(1);
  await expect(T(page, 'task-overdue')).toHaveCount(0);
  await expect(T(page, 'task-deadline')).toContainText('in 2 h');
});

test('the_overdue_marker_appears_when_the_browser_clock_passes_the_deadline', async ({ page, stack }) => {
  await page.clock.install();
  await seed(stack, [{ external_id: 'soon', status: 'running', deadline_at: iso(15 * 1000) }]);
  await signIn(page, stack);
  await openTasks(page);
  await expect(rows(page)).toHaveCount(1);
  await expect(T(page, 'task-overdue')).toHaveCount(0);
  await tickList(page, stack, 10_000);
  await tickList(page, stack, 10_000);
  await expect(T(page, 'task-overdue')).toHaveCount(1);
});

test('an_erased_row_is_labelled_and_shows_no_description_or_user', async ({ page, stack }) => {
  await user(stack, 'victim', []);
  await seed(stack, [
    { external_id: 'gone', conversation_ref: 'erased:principal', user: 'victim', description: 'secret description', progress: 'secret progress' },
    // The other scrubbing markers alone do not make a row erased.
    { external_id: 'cancelled-by-erasure', cancelled_by: 'system:principal_erased', status: 'cancelled', user: 'victim' },
  ]);
  await signIn(page, stack);
  await openTasks(page);
  await expect(rows(page)).toHaveCount(2);
  await expect(T(page, 'task-erased')).toHaveCount(1);
  const gone = rows(page).filter({ hasText: 'gone' }).filter({ hasNotText: 'cancelled' });
  await expect(gone.getByTestId('task-erased')).toHaveText('erased');
  await expect(gone).not.toContainText('victim');
  await expect(gone).not.toContainText('secret');
  await gone.getByTestId('task-link').click();
  await expect(T(page, 'task-block')).toBeVisible();
  await expect(T(page, 'task-erased')).toHaveCount(1);
  await expect(T(page, 'task-erased-note')).toBeVisible();
  await expect(T(page, 'task-description')).toHaveCount(0);
  await expect(T(page, 'task-progress')).toHaveCount(0);
  await expect(T(page, 'tasks-detail-view')).not.toContainText('victim');
  await expect(T(page, 'tasks-detail-view')).not.toContainText('secret');
});

test('polling_merges_a_changed_status_and_a_new_row_without_losing_loaded_rows', async ({ page, stack }) => {
  await page.clock.install();
  const ids = (await seed(stack, many(120, (i) => ({ external_id: `row-${i}`, status: 'running' })))).ids;
  await signIn(page, stack);
  await openTasks(page);
  await expect(rows(page)).toHaveCount(50);
  await T(page, 'tasks-more').click();
  await expect(rows(page)).toHaveCount(100);
  // Row 119 is the newest. Complete it, and add one row on top.
  await stack.control('/control/tasks_update', { id: ids[119], set: { status: 'completed' } });
  await seed(stack, [{ external_id: 'fresh', status: 'running' }]);
  await tickList(page, stack, 10_000);
  await expect(rows(page)).toHaveCount(101);
  await expect(T(page, 'task-link').first()).toContainText('fresh');
  await expect(rows(page).filter({ hasText: 'row-119' }).getByTestId('task-status')).toHaveText('completed');
  // The rows of the second page survived the poll of the first.
  await expect(T(page, 'task-link').filter({ hasText: /^row-20$/ })).toHaveCount(1);
  await expect(T(page, 'tasks-more')).toBeVisible();
});

test('a_hidden_tab_makes_no_request', async ({ page, stack }) => {
  await page.clock.install();
  await seed(stack, [{ external_id: 'one' }]);
  await signIn(page, stack);
  await openTasks(page);
  await expect(rows(page)).toHaveCount(1);
  await tickList(page, stack, 10_000);
  const hide = (state) =>
    page.evaluate((s) => {
      Object.defineProperty(document, 'visibilityState', { get: () => s, configurable: true });
      document.dispatchEvent(new Event('visibilitychange'));
    }, state);
  await hide('hidden');
  await armedIs(page, '');
  const before = (await stats(stack)).list.requests;
  await page.clock.runFor(60_000);
  expect((await stats(stack)).list.requests).toBe(before);
  // Visible again: one read at once, without the clock moving.
  await hide('visible');
  await expect.poll(async () => (await stats(stack)).list.requests).toBe(before + 1);
  await settle(page);
  // And the rhythm continues.
  await tickList(page, stack, 10_000);
});

test('leaving_the_tab_stops_the_polling', async ({ page, stack }) => {
  await page.clock.install();
  await seed(stack, [{ external_id: 'one' }]);
  await signIn(page, stack);
  await openTasks(page);
  await expect(rows(page)).toHaveCount(1);
  await T(page, 'tab-pending').click();
  await expect(T(page, 'tasks-list-view')).toBeHidden();
  await armedIs(page, '');
  const before = (await stats(stack)).list.requests;
  await page.clock.runFor(60_000);
  expect((await stats(stack)).list.requests).toBe(before);
});

test('three_failures_back_off_and_show_the_notice_and_a_success_restores', async ({ page, stack }) => {
  await page.clock.install();
  await seed(stack, [{ external_id: 'one' }]);
  await signIn(page, stack);
  await openTasks(page);
  await expect(rows(page)).toHaveCount(1);
  await expect(T(page, 'tasks-paused')).toBeHidden();
  await stack.control('/control/tasks_fail', { route: 'list', n: 3, status: 500 });
  await tickList(page, stack, 10_000);
  await tickList(page, stack, 10_000);
  await expect(T(page, 'tasks-paused')).toBeHidden();
  await tickList(page, stack, 10_000);
  await expect(T(page, 'tasks-paused')).toHaveText('live updates paused');
  await expect(T(page, 'tasks-banner')).toBeVisible();
  // The loaded rows stay.
  await expect(rows(page)).toHaveCount(1);
  // Ten seconds later there is no request; sixty is the interval now.
  await settle(page);
  const before = (await stats(stack)).list.requests;
  await page.clock.runFor(30_000);
  expect((await stats(stack)).list.requests).toBe(before);
  await tickList(page, stack, 30_000);
  await expect(T(page, 'tasks-paused')).toBeHidden();
  await expect(T(page, 'tasks-banner')).toBeHidden();
  // Restored to ten seconds.
  await tickList(page, stack, 10_000);
});

test('the_detail_shows_the_tree_the_truncated_banner_the_missing_grant_text_the_withheld_fields_and_the_parent_link', async ({
  page,
  stack,
}) => {
  const PARENT = '11111111-1111-4111-8111-111111111111';
  const CHILD = '22222222-2222-4222-8222-222222222222';
  const CALL = '33333333-3333-4333-8333-333333333333';
  await seed(stack, [
    { id: PARENT, external_id: 'the-parent', description: 'parent description', status: 'running', progress: 'working', progress_at: iso(-5 * 60 * 1000) },
    { id: CHILD, external_id: 'the-child', parent_task: PARENT, status: 'completed' },
    { id: CALL, external_id: 'a-call', source: 'agent', capability: 'kubeclaw-tool-call', status: 'completed' },
  ]);
  await stack.control('/control/tasks_children', {
    id: PARENT,
    children: many(257, (i) => ({ run_id: `run-${i}`, profile: `profile-${i}`, status: i === 0 ? 'running' : 'completed', run_status: i === 0 ? 'running' : 'completed' })),
  });
  await signIn(page, stack);
  await openTasks(page, `#task=${PARENT}`);
  await expect(T(page, 'task-block')).toBeVisible();
  await expect(T(page, 'task-detail-heading')).toHaveText('the-parent');
  await expect(T(page, 'task-children-truncated')).toHaveText('Showing the first 256 children.');
  await expect(T(page, 'task-child')).toHaveCount(256);
  await expect(T(page, 'task-progress-text')).toHaveText('working');
  await expect(T(page, 'task-progress-written')).toHaveText(/^5 m$/);
  await expect(T(page, 'task-field-parent')).toContainText('none');
  await T(page, 'task-description').locator('summary').click();
  await expect(T(page, 'task-description-text')).toHaveText('parent description');

  // A child task links to its parent by the parent's UUID.
  await page.goto(`/#task=${CHILD}`);
  await expect(T(page, 'task-detail-heading')).toHaveText('the-child');
  await expect(T(page, 'task-parent-link')).toHaveAttribute('href', `#task=${PARENT}`);
  await expect(T(page, 'task-children-note')).toHaveText('No children.');
  await T(page, 'task-parent-link').click();
  await expect(page).toHaveURL(new RegExp(`#task=${PARENT}$`));
  await expect(T(page, 'task-detail-heading')).toHaveText('the-parent');

  // A direct tool call's task withholds its text.
  await page.goto(`/#task=${CALL}`);
  await expect(T(page, 'task-detail-heading')).toHaveText('a-call');
  await expect(T(page, 'task-description')).toContainText('withheld by core');
  await expect(T(page, 'task-progress')).toContainText('withheld by core');
  await expect(T(page, 'task-result-preview')).toContainText('withheld by core');

  // Without the agent runs permission the tree is never asked for.
  await page.context().clearCookies();
  await signIn(page, stack, 'norunsuser', [TASKS]);
  const treeBefore = (await stats(stack)).tree.requests;
  await openTasks(page, `#task=${PARENT}`);
  await expect(T(page, 'task-block')).toBeVisible();
  await expect(T(page, 'task-children-note')).toHaveText('The children need the agent runs permission.');
  await expect(T(page, 'task-child')).toHaveCount(0);
  expect((await stats(stack)).tree.requests).toBe(treeBefore);
});

test('a_tree_that_answers_403_shows_the_missing_grant_text', async ({ page, stack }) => {
  const ID = '44444444-4444-4444-8444-444444444444';
  await seed(stack, [{ id: ID, external_id: 'some-task' }]);
  // Without a permission list the page cannot know; the tree's own answer decides.
  await stack.control('/control/session_shape', { omit: ['permissions'] });
  await signIn(page, stack, 'norunsuser', [TASKS]);
  await openTasks(page, `#task=${ID}`);
  await expect(T(page, 'task-block')).toBeVisible();
  await expect(T(page, 'task-children-note')).toHaveText('The children need the agent runs permission.');
});

test('an_open_detail_re_reads_while_something_runs_and_stops_when_done', async ({ page, stack }) => {
  await page.clock.install();
  const ID = '55555555-5555-4555-8555-555555555555';
  await seed(stack, [{ id: ID, external_id: 'live-one', status: 'running', progress: 'step 1' }]);
  await signIn(page, stack);
  await openTasks(page, `#task=${ID}`);
  await expect(T(page, 'task-progress-text')).toHaveText('step 1');
  await stack.control('/control/tasks_update', { id: ID, set: { progress: 'step 2' } });
  await settle(page, 'detail');
  const before = (await stats(stack)).get.requests;
  await page.clock.runFor(5_000);
  await expect(T(page, 'task-progress-text')).toHaveText('step 2');
  expect((await stats(stack)).get.requests).toBe(before + 1);
  await settle(page, 'detail');
  await stack.control('/control/tasks_update', { id: ID, set: { status: 'completed' } });
  await page.clock.runFor(5_000);
  await expect(T(page, 'task-field-status')).toContainText('completed');
  // Nothing runs any more: no timer is set, so a long wait asks for nothing.
  await settle(page, '');
  const done = (await stats(stack)).get.requests;
  await page.clock.runFor(30_000);
  expect((await stats(stack)).get.requests).toBe(done);
});

test('an_unknown_task_and_a_bad_id_read_as_not_found', async ({ page, stack }) => {
  await signIn(page, stack);
  await openTasks(page, '#task=99999999-9999-4999-8999-999999999999');
  await expect(T(page, 'task-detail-banner')).toBeVisible();
  await page.goto('/#task=../x');
  await expect(T(page, 'task-detail-banner')).toHaveText('No such task.');
  expect((await stats(stack)).get.requests).toBe(1);
});

test('hostile_text_renders_as_inert_text', async ({ page, stack }) => {
  const ID = '66666666-6666-4666-8666-666666666666';
  const BAD = '<img src=x onerror=window.__pwned=1> javascript:alert(1) <a href="//evil.invalid/">x</a>';
  const CTRL = 'a\u0007b\u0085c\u202Ed\u2066e\u2069f';
  const requests = [];
  page.on('request', (r) => requests.push(r.url()));
  await seed(stack, [
    {
      id: ID,
      external_id: BAD + CTRL,
      description: BAD + '\nline two ' + CTRL,
      progress: BAD + CTRL,
      cancel_reason: BAD + CTRL,
      result_preview: BAD + CTRL,
      status: 'cancelled',
      capability: 'scanner',
    },
  ]);
  await stack.control('/control/tasks_children', {
    id: ID,
    children: [{ run_id: 'r1', profile: BAD + CTRL, status: 'failed', run_status: 'failed', cancel_reason: BAD + CTRL, progress: BAD + CTRL }],
  });
  await signIn(page, stack);
  await openTasks(page);
  await expect(rows(page)).toHaveCount(1);
  await expect(T(page, 'task-link')).toContainText('<img src=x');
  await T(page, 'task-link').click();
  await expect(T(page, 'task-block')).toBeVisible();
  await T(page, 'task-description').locator('summary').click();
  await T(page, 'task-result-preview').locator('summary').click();
  await expect(T(page, 'task-child')).toHaveCount(1);
  const text = await T(page, 'tasks-detail-view').evaluate((n) => n.textContent);
  expect(text).toContain('a\uFFFDb\uFFFDc\uFFFDd\uFFFDe\uFFFDf');
  expect(text).toContain('<img src=x onerror=window.__pwned=1>');
  expect(text).not.toMatch(/[\u0000-\u0009\u000B-\u001F\u007F-\u009F\u202A-\u202E\u2066-\u2069]/);
  // The only newline left is the one in the description's block.
  expect(await T(page, 'task-description-text').evaluate((n) => n.textContent)).toContain('\nline two');
  expect(await page.evaluate(() => window.__pwned)).toBeUndefined();
  // No element was made from the text.
  expect(await page.locator('#main img, #main a[href*="evil"], #main a[href^="javascript"]').count()).toBe(0);
  expect(await page.locator('#main [onerror]').count()).toBe(0);
  expect(requests.filter((u) => /evil|javascript|onerror|%3Cimg/i.test(u))).toEqual([]);
  expect(requests.every((u) => u.startsWith(new URL(page.url()).origin))).toBe(true);
});

test('hostile_enum_and_time_fields_are_cleaned_and_clamped', async ({ page, stack }) => {
  const ID = '88888888-8888-4888-8888-888888888888';
  const long = (c) => '‮\u0007' + c.repeat(200) + '⁦';
  // The fake refuses a status or a time that is not valid, so the answers are rewritten on their way to the page.
  const HOSTILE = { status: long('s'), source: long('o'), kind: long('k'), run_status: long('u'), created_at: long('9'), deadline_at: long('8'), ended_at: long('7') };
  await seed(stack, [{ id: ID, external_id: 'enum-task', status: 'running', deadline_at: iso(HOUR) }]);
  await stack.control('/control/tasks_children', {
    id: ID,
    children: [{ run_id: 'r1', status: 'running', run_status: 'running', profile: 'p', ended_at: iso(-1000) }],
  });
  await page.route('**/api/tasks**', async (route) => {
    const r = await route.fetch();
    if (r.status() !== 200) return route.fulfill({ response: r });
    const walk = (v) => {
      if (Array.isArray(v)) v.forEach(walk);
      else if (v && typeof v === 'object') {
        for (const k of Object.keys(v)) {
          if (k in HOSTILE && typeof v[k] === 'string') v[k] = HOSTILE[k];
          else walk(v[k]);
        }
      }
    };
    const body = await r.json();
    walk(body);
    return route.fulfill({ response: r, json: body });
  });
  await signIn(page, stack);
  await openTasks(page);
  await expect(rows(page)).toHaveCount(1);
  const bad = /[\u0000-\u0009\u000B-\u001F\u007F-\u009F‪-‮⁦-⁩]/;
  const len = async (loc) => {
    const t = await loc.first().evaluate((n) => n.textContent);
    expect(t).not.toMatch(bad);
    return Array.from(t).length;
  };
  // 64 code points plus the three dots that mark the cut.
  expect(await len(T(page, 'task-status'))).toBe(67);
  expect(await len(T(page, 'task-source'))).toBe(67);
  await T(page, 'task-link').click();
  await expect(T(page, 'task-child')).toHaveCount(1);
  expect(await len(T(page, 'task-field-source'))).toBeLessThanOrEqual(128 + '... Show more'.length);
  for (const id of ['task-field-status', 'task-field-created', 'task-field-deadline', 'task-field-ended']) {
    expect(await len(T(page, id)), id).toBeLessThanOrEqual(64 + 3 + ' ()'.length + 80);
  }
  expect(await T(page, 'task-field-created').evaluate((n) => n.textContent)).toContain('\uFFFD\uFFFD' + '9'.repeat(62) + '...');
  const cells = await T(page, 'task-child').locator('td').evaluateAll((tds) => tds.map((td) => td.textContent));
  for (const i of [0, 2, 3]) {
    expect(cells[i]).not.toMatch(bad);
    expect(Array.from(cells[i]).length, 'cell ' + i).toBe(67);
  }
});

test('show_more_state_is_kept_per_field_and_per_row', async ({ page, stack }) => {
  const ID = '99999999-9999-4999-8999-999999999999';
  const big = 'x'.repeat(300);
  await seed(stack, [{ id: ID, external_id: 'keys', capability: big, channel_instance: big, cancelled_by: big, delivery: big }]);
  await stack.control('/control/tasks_children', {
    id: ID,
    children: [
      { profile: big, status: 'completed', run_status: 'completed' },
      { profile: big, status: 'completed', run_status: 'completed' },
    ],
  });
  await signIn(page, stack);
  await openTasks(page, `#task=${ID}`);
  await expect(T(page, 'task-child')).toHaveCount(2);
  // Opening one field does not open its neighbours, even though they begin with the same text.
  const cap = T(page, 'task-field-capability');
  await cap.getByTestId('show-more').click();
  await expect(cap.getByTestId('show-more')).toHaveCount(0);
  for (const id of ['task-field-channel', 'task-field-cancelled-by', 'task-field-delivery']) {
    await expect(T(page, id).getByTestId('show-more')).toHaveCount(1);
  }
  // The same for two children that have no run id.
  await T(page, 'task-child').nth(0).getByTestId('show-more').click();
  await expect(T(page, 'task-child').nth(0).getByTestId('show-more')).toHaveCount(0);
  await expect(T(page, 'task-child').nth(1).getByTestId('show-more')).toHaveCount(1);
});

test('the_clamp_and_show_more_work', async ({ page, stack }) => {
  const ID = '77777777-7777-4777-8777-777777777777';
  const progress = Array.from({ length: 600 }, (_, i) => String.fromCharCode(97 + (i % 26))).join('');
  await seed(stack, [{ id: ID, external_id: 'e'.repeat(300), progress, progress_at: iso(-60 * 1000) }]);
  await signIn(page, stack);
  await openTasks(page, `#task=${ID}`);
  const note = T(page, 'task-progress');
  await expect(note).toBeVisible();
  const shown = await T(page, 'task-progress-text').evaluate((n) => n.textContent);
  expect(shown.replace(/\.\.\.$/, '')).toBe(progress.slice(0, 200));
  await note.getByTestId('show-more').click();
  expect(await T(page, 'task-progress-text').evaluate((n) => n.textContent)).toBe(progress);
  await expect(note.getByTestId('show-more')).toHaveCount(0);
  // The 128 character clamp of an external id.
  const heading = await T(page, 'task-detail-heading').evaluate((n) => n.textContent);
  expect(heading).toBe('e'.repeat(128));
});

test('a_4xx_shows_core_s_message_and_a_502_the_unreachable_text', async ({ page, stack }) => {
  await seed(stack, [{ external_id: 'one' }]);
  await signIn(page, stack);
  await stack.control('/control/fail_next', { path: '/admin/tasks', status: 400, code: 'invalid_status', message: 'status is not what core wanted' });
  await openTasks(page);
  await expect(T(page, 'tasks-banner')).toHaveText('status is not what core wanted');
  await expect(rows(page)).toHaveCount(0);
  await stack.control('/control/fail_next', { path: '/admin/tasks', status: 502, code: 'bad_gateway', message: 'upstream said something private' });
  await T(page, 'tasks-refresh').click();
  await expect(T(page, 'tasks-banner')).toHaveText('Could not reach the coordinator.');
  await T(page, 'tasks-refresh').click();
  await expect(rows(page)).toHaveCount(1);
  await expect(T(page, 'tasks-banner')).toBeHidden();
});

test('an_old_core_s_unknown_parameter_error_is_shown_and_the_unfiltered_list_still_works', async ({ page, stack }) => {
  await seed(stack, [{ external_id: 'one' }, { external_id: 'two', source: 'job' }]);
  await signIn(page, stack);
  await stack.control('/control/fail_next', {
    path: '/admin/tasks',
    status: 400,
    code: 'unknown_parameter',
    message: 'unknown query parameter: source',
    skip: 0,
  });
  await openTasks(page);
  await expect(T(page, 'tasks-banner')).toHaveText('unknown query parameter: source');
  await expect(rows(page)).toHaveCount(0);
  await T(page, 'tasks-filter-source').selectOption('any');
  await expect(rows(page)).toHaveCount(2);
  await expect(T(page, 'tasks-banner')).toBeHidden();
  expect(await pairs(stack)).toEqual([['limit', '50']]);
});

test('result_content_is_never_shown_or_fetched', async ({ page, stack }) => {
  const ID = '88888888-8888-4888-8888-888888888888';
  const bodies = [];
  page.on('response', async (r) => {
    if (r.url().includes('/api/tasks')) bodies.push(await r.text().catch(() => ''));
  });
  await seed(stack, [{ id: ID, external_id: 'with-result', status: 'completed', result_preview: 'a preview', result_content: 'SECRET-RESULT-CONTENT' }]);
  await signIn(page, stack);
  await openTasks(page, `#task=${ID}`);
  await expect(T(page, 'task-block')).toBeVisible();
  await T(page, 'task-result-preview').locator('summary').click();
  await expect(T(page, 'task-result-preview-text')).toHaveText('a preview');
  expect(await page.locator('body').evaluate((n) => n.textContent)).not.toContain('SECRET-RESULT-CONTENT');
  expect(bodies.length).toBeGreaterThan(0);
  expect(bodies.join('')).not.toContain('SECRET-RESULT-CONTENT');
});

test('a_row_shows_the_parent_beneath_the_progress_note_with_its_age_and_the_end', async ({ page, stack }) => {
  const PARENT = 'aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa';
  await seed(stack, [
    { id: PARENT, external_id: 'root-task', status: 'running' },
    { external_id: 'leaf-task', parent_task: PARENT, status: 'completed', progress: 'halfway there', progress_at: iso(-120 * 1000) },
  ]);
  await signIn(page, stack);
  await openTasks(page);
  const leaf = rows(page).filter({ hasText: 'leaf-task' });
  await expect(leaf.getByTestId('task-parent-id')).toHaveText('root-task');
  await expect(leaf.getByTestId('task-row-progress')).toHaveText('halfway there');
  await expect(leaf.getByTestId('task-row-progress-age')).toHaveText('2 m ago');
  await expect(leaf.getByTestId('task-ended')).toContainText('ago');
  await expect(leaf.getByTestId('task-deadline')).toHaveAttribute('title', /^\d{4}-\d{2}-\d{2}T/);
});

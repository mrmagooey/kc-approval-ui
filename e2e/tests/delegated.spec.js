// "Acting for others": the people a user acts for, their pending requests (with arguments and Approve/Deny only where core says the
// user can decide), live updates, and "Who can see you". Against kca-fake, which follows core's delegated-access rules.
const { test, expect } = require('./stack');
const { recordStreams, streamsOf, framesOf, watchRequests } = require('./streams');

const PASSWORD = 'correct horse';
const T = (page, id) => page.getByTestId(id);
const cards = (page) => T(page, 'delegated-cards').getByTestId('card');
const card = (page, id) => T(page, 'delegated-cards').locator(`[data-testid=card][data-id="${id}"]`);

async function addUser(stack, username) {
  await stack.control('/control/add_user', { username, password: PASSWORD });
}

async function signIn(page, stack, username) {
  await page.goto('/login');
  await T(page, 'username').fill(username);
  await T(page, 'password').fill(PASSWORD);
  await T(page, 'login-submit').click();
  await expect(T(page, 'me')).toHaveText(username);
  await expect(T(page, 'conn')).toHaveText('live');
}

async function openPage(page) {
  await T(page, 'tab-delegated').click();
  await expect(page).toHaveURL(/#delegated$/);
  await expect(T(page, 'delegated-conn')).toHaveText('live');
}

const grant = (stack, delegate, target, scopes, extra = {}) =>
  stack.control('/control/delegated_grant', { delegate, target, scopes, reason: 'e2e', ...extra });

const approval = (stack, owner, extra = {}) =>
  stack.control('/control/create_approval', {
    owner,
    tool: 'files__delete',
    arguments: { path: '/data/old.csv' },
    ttl_secs: 120,
    reasons: [{ kind: 'approval_tools' }],
    source: { kind: 'capability', capability: 'files' },
    ...extra,
  });

const decisions = async (stack) => (await stack.controlGet('/control/delegated_decisions')).items;

// alice owns requests, bob may decide them.
async function aliceAndBob(stack, scopes = ['approvals_decide']) {
  await addUser(stack, 'alice');
  await addUser(stack, 'bob');
  return grant(stack, 'bob', 'alice', scopes);
}

test('the page lists the people bob acts for, what each grant allows, and when it ends', async ({ page, stack }) => {
  await aliceAndBob(stack);
  await addUser(stack, 'ci');
  await grant(stack, 'bob', 'ci', ['approvals_read', 'usage_read'], { target_integration: true });
  await signIn(page, stack, 'bob');
  await expect(T(page, 'tab-delegated')).toBeVisible();
  await openPage(page);
  const people = T(page, 'person');
  await expect(people).toHaveCount(2);
  const alice = people.filter({ hasText: 'alice' });
  await expect(alice.getByTestId('person-can')).toHaveText('You can: See approvals, Approve or decline');
  await expect(alice.getByTestId('person-until')).toHaveText('No end date');
  await expect(alice.getByTestId('person-integration')).toHaveCount(0);
  const ci = people.filter({ hasText: 'ci' });
  await expect(ci.getByTestId('person-can')).toHaveText('You can: See approvals, See usage');
  await expect(ci.getByTestId('person-integration')).toHaveText('integration');
  await expect(T(page, 'people-empty')).toBeHidden();
  await expect(T(page, 'delegated-empty')).toBeVisible();
  await expect(T(page, 'delegated-empty')).toHaveText('Nothing is waiting for a decision.');
  // The link survives a reload.
  await page.reload();
  await expect(T(page, 'delegated-view')).toBeVisible();
  await expect(people).toHaveCount(2);
});

test('a grant that ends is shown with its end date', async ({ page, stack }) => {
  await addUser(stack, 'alice');
  await addUser(stack, 'bob');
  await grant(stack, 'bob', 'alice', ['approvals_read'], { expires_at: '2099-03-04T05:06:07Z' });
  await signIn(page, stack, 'bob');
  await openPage(page);
  await expect(T(page, 'person-until')).toContainText('Until');
  await expect(T(page, 'person-until')).toContainText('2099');
});

test('a person nobody has given access to is empty, and the page says so', async ({ page, stack }) => {
  await addUser(stack, 'bob');
  await signIn(page, stack, 'bob');
  await openPage(page);
  await expect(T(page, 'people-empty')).toHaveText('Nobody has given you access to act for them.');
  await expect(T(page, 'person')).toHaveCount(0);
});

test('a request bob can decide shows whose it is and its arguments, and Approve is recorded with the digest', async ({ page, stack }) => {
  await aliceAndBob(stack);
  await signIn(page, stack, 'bob');
  await openPage(page);
  const a = await approval(stack, 'alice', { rationale: 'cleaning up' });
  const c = card(page, a.id);
  await expect(c).toBeVisible();
  await expect(c.getByTestId('whose')).toHaveText("Requested by alice's assistant");
  await expect(c.getByTestId('tool')).toHaveText('files__delete');
  await expect(c.getByTestId('meta')).toContainText('capability files');
  await expect(c.getByTestId('meta')).toContainText(`sha256:${a.arguments_sha256.slice(0, 12)}`);
  await expect(c.getByTestId('reasons')).toContainText('The capability lists this tool as needing approval.');
  await expect(c.getByTestId('rationale')).toContainText('cleaning up');
  await expect(c.getByTestId('args')).toContainText('"path": "/data/old.csv"');
  await expect(c.getByTestId('readonly-note')).toBeHidden();
  await expect(c.getByTestId('approve')).toBeEnabled();
  await expect(T(page, 'person-group-title')).toHaveText('Requests from alice');
  await expect(T(page, 'delegated-count')).toHaveText('1');
  // The user's own Pending page is not touched.
  await expect(T(page, 'pending-count')).toHaveText('0');

  await c.getByTestId('approve').click();
  await expect(cards(page)).toHaveCount(0);
  await expect(T(page, 'toasts')).toContainText('Approved: files__delete for alice');
  expect(await decisions(stack)).toEqual([
    { approval_id: a.id, decision: 'approve', arguments_sha256: a.arguments_sha256, delegate: 'bob' },
  ]);
  await expect(T(page, 'delegated-history-item')).toHaveCount(1);
  await expect(T(page, 'delegated-history-state')).toHaveText('approved');
  await expect(T(page, 'delegated-history-sub')).toContainText('Decided by you');
  await expect(T(page, 'delegated-empty')).toBeVisible();
});

test('Deny is recorded, and the request moves to the history as declined', async ({ page, stack }) => {
  await aliceAndBob(stack);
  await signIn(page, stack, 'bob');
  await openPage(page);
  const a = await approval(stack, 'alice');
  await card(page, a.id).getByTestId('deny').click();
  await expect(cards(page)).toHaveCount(0);
  await expect(T(page, 'toasts')).toContainText('Denied: files__delete for alice');
  expect((await decisions(stack))[0]).toMatchObject({ decision: 'deny', arguments_sha256: a.arguments_sha256 });
  await expect(T(page, 'delegated-history-state')).toHaveText('denied');
  await expect(T(page, 'delegated-history-sub')).toContainText('Decided by you');
});

test('a decision in one page removes the card from another open page of the same user', async ({ page, stack }) => {
  await aliceAndBob(stack);
  await signIn(page, stack, 'bob');
  await openPage(page);
  const second = await page.context().newPage();
  await second.goto('/#delegated');
  await expect(T(second, 'delegated-conn')).toHaveText('live');
  const a = await approval(stack, 'alice');
  await expect(card(page, a.id)).toBeVisible();
  await expect(card(second, a.id)).toBeVisible();
  await card(page, a.id).getByTestId('approve').click();
  await expect(cards(page)).toHaveCount(0);
  await expect(cards(second)).toHaveCount(0);
  await expect(T(second, 'toasts')).toContainText('Approved: files__delete for alice');
  await expect(T(second, 'delegated-history-item')).toHaveCount(1);
});

test('a request arriving over the stream appears without a reload, grouped by person', async ({ page, stack }) => {
  await aliceAndBob(stack);
  await addUser(stack, 'carol');
  await grant(stack, 'bob', 'carol', ['approvals_decide']);
  const before = await approval(stack, 'carol', { tool: 'mail__send', arguments: { to: 'x@example.com' } });
  await signIn(page, stack, 'bob');
  await openPage(page);
  // Pending before the page opened: from the snapshot.
  await expect(card(page, before.id)).toBeVisible();
  const a = await approval(stack, 'alice');
  await expect(card(page, a.id)).toBeVisible();
  await expect(T(page, 'person-group-title')).toHaveText(['Requests from alice', 'Requests from carol']);
  await expect(card(page, a.id).getByTestId('whose')).toHaveText("Requested by alice's assistant");
  await expect(card(page, before.id).getByTestId('whose')).toHaveText("Requested by carol's assistant");
  await expect(T(page, 'delegated-count')).toHaveText('2');
  // Resolved elsewhere (the owner, in her own UI): the card goes without a click.
  await stack.control('/control/resolve', { id: a.id, state: 'denied', resolution: 'api' });
  await expect(card(page, a.id)).toHaveCount(0);
  await expect(T(page, 'toasts')).toContainText('Denied: files__delete for alice');
  await expect(T(page, 'person-group-title')).toHaveText(['Requests from carol']);
  // Someone else's request is never delivered.
  await addUser(stack, 'dave');
  await approval(stack, 'dave');
  await expect(cards(page)).toHaveCount(1);
});

test('after the stream is reset the page takes the snapshot and keeps following, without a reconnect', async ({ page, stack }) => {
  await aliceAndBob(stack);
  await recordStreams(page);
  const lists = [];
  page.on('request', (r) => {
    // The re-list that a reset used to cause asked for the pending approvals (History asks for the decided ones).
    if (r.method() === 'GET' && new URL(r.url()).pathname === '/api/delegated/approvals' && r.url().includes('status=pending')) lists.push(r.url());
  });
  await signIn(page, stack, 'bob');
  await openPage(page);
  const first = await approval(stack, 'alice');
  await expect(card(page, first.id)).toBeVisible();
  const listsBefore = lists.length;
  await stack.control('/control/emit_reset', {});
  // A request made right after is found, and the open card stays.
  const second = await approval(stack, 'alice', { tool: 'mail__send' });
  await expect(card(page, second.id)).toBeVisible();
  await expect(card(page, first.id)).toBeVisible();
  await expect(T(page, 'delegated-conn')).toHaveText('live');
  // Resolved while away: gone after the snapshot.
  await stack.control('/control/resolve', { id: first.id, state: 'expired', resolution: 'timeout' });
  await expect(card(page, first.id)).toHaveCount(0);
  expect(lists.length).toBe(listsBefore);
  expect(await streamsOf(page, '/api/delegated/approval-events')).toBe(1);
  const types = (await framesOf(page, '/api/delegated/approval-events')).map((f) => f.type);
  expect(types.slice(0, 1)).toEqual(['snapshot']);
  expect(types).toContain('reset');
  expect(types[types.indexOf('reset') + 1]).toBe('snapshot');
});

test('a forced reset updates a card from the snapshot alone', async ({ page, stack }) => {
  await aliceAndBob(stack);
  await recordStreams(page);
  await signIn(page, stack, 'bob');
  await openPage(page);
  const a = await approval(stack, 'alice');
  await expect(card(page, a.id).getByTestId('args')).toContainText('/data/old.csv');
  await stack.control('/control/set_arguments', { id: a.id, arguments: { path: '/data/SWAPPED' } });
  await stack.control('/control/emit_reset', { reason: 'restart' });
  await expect(card(page, a.id).getByTestId('args')).toContainText('/data/SWAPPED');
  expect(await streamsOf(page, '/api/delegated/approval-events')).toBe(1);
});

test('a dropped delegated stream resumes with Last-Event-ID and shows no duplicates', async ({ page, stack }) => {
  await aliceAndBob(stack);
  await recordStreams(page);
  const reqs = watchRequests(page, '/api/delegated/approval-events');
  await signIn(page, stack, 'bob');
  await openPage(page);
  const first = await approval(stack, 'alice');
  await expect(card(page, first.id)).toBeVisible();
  const seen = (await framesOf(page, '/api/delegated/approval-events', 'approval.created')).pop().id;
  expect(seen).toMatch(/^[0-9a-f]+-\d+$/);
  // Core drops the connection; a request is made and another one resolved before the browser comes back (about 3 s).
  await stack.control('/control/approvals_drop_streams', {});
  const second = await approval(stack, 'alice', { tool: 'mail__send' });
  await stack.control('/control/resolve', { id: first.id, state: 'denied', resolution: 'channel' });
  await expect(card(page, second.id)).toBeVisible({ timeout: 20_000 });
  await expect(card(page, first.id)).toHaveCount(0);
  await expect.poll(() => reqs.length).toBeGreaterThanOrEqual(2);
  await expect.poll(() => reqs[1].lastEventId).toBe(seen);
  expect(await streamsOf(page, '/api/delegated/approval-events')).toBe(1);
  const frames = await framesOf(page, '/api/delegated/approval-events');
  expect(frames.filter((f) => f.type === 'snapshot')).toHaveLength(1);
  const ids = frames.filter((f) => f.type !== 'snapshot').map((f) => f.id);
  expect(new Set(ids).size).toBe(ids.length);
  expect(frames.slice(-2).map((f) => f.type)).toEqual(['approval.created', 'approval.resolved']);
  await expect(cards(page)).toHaveCount(1);
});

test('session_expired on the delegated stream sends the user to sign in', async ({ page, stack }) => {
  await aliceAndBob(stack);
  await stack.control('/control/set_keepalive', { ms: 200 });
  await signIn(page, stack, 'bob');
  await openPage(page);
  await stack.control('/control/expire_tokens', { username: 'bob' });
  await expect(page).toHaveURL(/\/login\?reason=expired$/, { timeout: 15_000 });
  await expect(T(page, 'login-banner')).toContainText('Your session has ended');
});

test('a read-only grant shows the request without arguments or buttons, and says why', async ({ page, stack }) => {
  await aliceAndBob(stack, ['approvals_read']);
  await signIn(page, stack, 'bob');
  await openPage(page);
  const a = await approval(stack, 'alice', { arguments: { secret: 'do-not-show-me' } });
  const c = card(page, a.id);
  await expect(c).toBeVisible();
  await expect(c.getByTestId('whose')).toHaveText("Requested by alice's assistant");
  await expect(c.getByTestId('tool')).toHaveText('files__delete');
  await expect(c.getByTestId('readonly-note')).toHaveText('You can see this request but not decide it.');
  await expect(c.getByTestId('args')).toBeHidden();
  await expect(c.getByTestId('approve')).toBeHidden();
  await expect(c.getByTestId('deny')).toBeHidden();
  await expect(c).not.toContainText('do-not-show-me');
  await expect(c.getByTestId('meta')).not.toContainText('sha256:');
  // The page never asked for the arguments, and the server never sent them.
  expect(await decisions(stack)).toEqual([]);
});

test('with the decide grant but no permission to use the tool, there is no decision and the line says what is missing', async ({ page, stack }) => {
  await aliceAndBob(stack);
  await stack.control('/control/delegated_set_tool_grant', { delegate: 'bob', tool: 'files__delete', allowed: false });
  await signIn(page, stack, 'bob');
  await openPage(page);
  const a = await approval(stack, 'alice', { arguments: { secret: 'do-not-show-me' } });
  const c = card(page, a.id);
  await expect(c.getByTestId('readonly-note')).toHaveText('You need every permission this call uses before you can decide.');
  await expect(c.getByTestId('args')).toBeHidden();
  await expect(c.getByTestId('approve')).toBeHidden();
  await expect(c).not.toContainText('do-not-show-me');
});

test('losing the tool permission after the card opened turns it read-only on the refusal', async ({ page, stack }) => {
  await aliceAndBob(stack);
  await signIn(page, stack, 'bob');
  await openPage(page);
  const a = await approval(stack, 'alice');
  const c = card(page, a.id);
  await expect(c.getByTestId('approve')).toBeEnabled();
  await stack.control('/control/delegated_set_tool_grant', { delegate: 'bob', tool: 'files__delete', allowed: false });
  await c.getByTestId('approve').click();
  await expect(c.getByTestId('readonly-note')).toHaveText('You need every permission this call uses before you can decide.');
  await expect(c.getByTestId('approve')).toBeHidden();
  await expect(c.getByTestId('args')).toBeHidden();
  expect(await decisions(stack)).toEqual([]);
});

test('someone else deciding first is a plain message, and the card goes', async ({ page, stack }) => {
  await aliceAndBob(stack);
  await signIn(page, stack, 'bob');
  await openPage(page);
  const a = await approval(stack, 'alice');
  await expect(card(page, a.id).getByTestId('approve')).toBeEnabled();
  await stack.control('/control/fail_next', {
    path: `/v1/delegated/approvals/${a.id}/decision`,
    status: 409,
    code: 'not_pending',
    message: 'the approval is no longer pending',
    body: { code: 'not_pending', message: 'the approval is no longer pending', status: 'approved' },
  });
  await card(page, a.id).getByTestId('approve').click();
  await expect(cards(page)).toHaveCount(0);
  await expect(T(page, 'toasts')).toContainText('Someone already decided this.');
});

test('a grant revoked before the click makes the request unavailable, and the card goes', async ({ page, stack }) => {
  const g = await aliceAndBob(stack);
  await signIn(page, stack, 'bob');
  await openPage(page);
  const a = await approval(stack, 'alice');
  await expect(card(page, a.id).getByTestId('approve')).toBeEnabled();
  await stack.control('/control/delegated_revoke', { grant_id: g.grant_id });
  await card(page, a.id).getByTestId('approve').click();
  await expect(cards(page)).toHaveCount(0);
  await expect(T(page, 'toasts')).toContainText('This request is no longer available to you.');
  expect(await decisions(stack)).toEqual([]);
});

test('a direct tool call says it came from a program, for whom, and which key', async ({ page, stack }) => {
  await aliceAndBob(stack);
  await signIn(page, stack, 'bob');
  await openPage(page);
  const api_key = { id: '0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0', name: 'ci-pipeline' };
  const a = await approval(stack, 'alice', { agent_run: { id: 'run-1', profile: 'kubeclaw-tool-call', mode: 'background', api_key }, parked: true });
  const c = card(page, a.id);
  await expect(c.getByTestId('whose')).toHaveText('A program, through the API, for alice. No assistant chose this call.');
  await expect(c.getByTestId('meta')).toContainText('a direct tool call through the API; the call is waiting for this decision');
  await expect(c.getByTestId('meta')).toContainText('API keyci-pipeline (key 0f1e2d3c)');
  await expect(c.getByTestId('meta')).not.toContainText('Assistant');
  await expect(c).not.toContainText("alice's assistant");
});

test('names are shown escaped', async ({ page, stack }) => {
  await addUser(stack, 'bob');
  await stack.control('/control/add_user', { username: 'al‮ice', password: PASSWORD });
  await grant(stack, 'bob', 'al‮ice', ['approvals_decide'], { reason: 'r​x' });
  await signIn(page, stack, 'bob');
  await openPage(page);
  await expect(T(page, 'person-name')).toHaveText('al\\u202Eice');
  const a = await approval(stack, 'al‮ice');
  await expect(card(page, a.id).getByTestId('whose')).toHaveText("Requested by al\\u202Eice's assistant");
});

test('Who can see you: active grants, ended ones apart and muted, and the empty state', async ({ page, stack }) => {
  await addUser(stack, 'alice');
  await addUser(stack, 'bob');
  await addUser(stack, 'carol');
  await addUser(stack, 'bot');
  // Nobody yet.
  await signIn(page, stack, 'alice');
  await openPage(page);
  await expect(T(page, 'mine-empty')).toHaveText('Nobody else can see your requests or activity.');
  await expect(T(page, 'mine-item')).toHaveCount(0);
  await expect(T(page, 'mine-ended-title')).toBeHidden();

  await grant(stack, 'bob', 'alice', ['approvals_decide', 'usage_read'], { reason: 'covering my leave', expires_at: '2099-01-01T00:00:00Z' });
  await grant(stack, 'bot', 'alice', ['activity'], { reason: 'dashboard', delegate_integration: true });
  await grant(stack, 'carol', 'alice', ['approvals_read'], { reason: 'was helping', revoked: true });
  await grant(stack, 'carol', 'alice', ['runs_read'], { reason: 'old project', expires_at: '2020-01-01T00:00:00Z', created_at: '2019-06-01T00:00:00Z' });
  await page.reload();
  await expect(T(page, 'mine-empty')).toBeHidden();
  const active = T(page, 'mine-list').getByTestId('mine-item');
  await expect(active).toHaveCount(1);
  const bob = active.filter({ hasText: 'bob' });
  await expect(bob.getByTestId('mine-can')).toHaveText('Can: See approvals, Approve or decline, See usage');
  await expect(bob.getByTestId('mine-reason')).toHaveText('Why: covering my leave');
  await expect(bob.getByTestId('mine-when')).toContainText('Since');
  await expect(bob.getByTestId('mine-when')).toContainText('Until');
  await expect(bob.getByTestId('mine-note')).toHaveCount(0);
  const ended = T(page, 'mine-ended').getByTestId('mine-item');
  await expect(T(page, 'mine-ended-title')).toHaveText('Ended');
  await expect(ended).toHaveCount(3);
  // A grant whose delegate is an integration user is not in force (core's rule): it is listed with the ended ones, labelled.
  const bot = ended.filter({ hasText: 'bot' });
  await expect(bot.getByTestId('mine-who')).toHaveText('bot (integration)');
  await expect(bot.getByTestId('mine-note')).toHaveText('No longer active');
  await expect(ended.filter({ hasText: 'was helping' }).getByTestId('mine-note')).toContainText('Revoked');
  await expect(ended.filter({ hasText: 'old project' }).getByTestId('mine-note')).toContainText('Expired');
  await expect(ended.filter({ hasText: 'was helping' }).getByTestId('mine-can')).toHaveText('Can: See approvals');
  // Ended grants are muted.
  await expect(T(page, 'mine-ended')).toHaveClass(/ended/);
});

test('Who can see you follows next_cursor: an older active grant on a later page is never missed', async ({ page, stack }) => {
  await addUser(stack, 'alice');
  for (const n of ['bob', 'carol', 'dave']) await addUser(stack, n);
  // Newest first: two ended grants, then the one active grant, which is the oldest.
  await grant(stack, 'carol', 'alice', ['approvals_read'], { reason: 'ended one', revoked: true, created_at: '2026-12-03T00:00:00Z' });
  await grant(stack, 'dave', 'alice', ['approvals_read'], { reason: 'ended two', revoked: true, created_at: '2026-12-02T00:00:00Z' });
  await grant(stack, 'bob', 'alice', ['approvals_decide'], { reason: 'still covering', created_at: '2026-12-01T00:00:00Z' });
  const limits = [];
  await page.route('**/api/access-grants?*', async (route) => {
    const u = new URL(route.request().url());
    limits.push(u.searchParams.get('limit'));
    u.searchParams.set('limit', '1');
    await route.continue({ url: u.toString() });
  });
  await signIn(page, stack, 'alice');
  await openPage(page);
  const active = T(page, 'mine-list').getByTestId('mine-item');
  await expect(active).toHaveCount(1);
  await expect(active.getByTestId('mine-who')).toHaveText('bob');
  await expect(active.getByTestId('mine-reason')).toHaveText('Why: still covering');
  await expect(T(page, 'mine-ended').getByTestId('mine-item')).toHaveCount(2);
  // The page asks for the largest page and follows the cursor to the end.
  expect(limits.every((l) => l === '500')).toBe(true);
  expect(limits.length).toBeGreaterThanOrEqual(3);
});

test('the people list follows next_cursor too', async ({ page, stack }) => {
  await addUser(stack, 'bob');
  for (const n of ['alice', 'carol', 'dave']) {
    await addUser(stack, n);
    await grant(stack, 'bob', n, ['approvals_read']);
  }
  await page.route('**/api/delegated/users?*', async (route) => {
    const u = new URL(route.request().url());
    u.searchParams.set('limit', '1');
    await route.continue({ url: u.toString() });
  });
  await signIn(page, stack, 'bob');
  await openPage(page);
  await expect(T(page, 'person')).toHaveCount(3);
  await expect(T(page, 'person-name')).toHaveText(['alice', 'carol', 'dave']);
});

test('with only ended grants, nobody can see you now', async ({ page, stack }) => {
  await addUser(stack, 'alice');
  await addUser(stack, 'bob');
  await grant(stack, 'bob', 'alice', ['approvals_read'], { revoked: true });
  await signIn(page, stack, 'alice');
  await openPage(page);
  await expect(T(page, 'mine-empty')).toBeVisible();
  await expect(T(page, 'mine-list').getByTestId('mine-item')).toHaveCount(0);
  await expect(T(page, 'mine-ended').getByTestId('mine-item')).toHaveCount(1);
});

const delegatedRequests = (page) => {
  const seen = [];
  page.on('request', (r) => {
    const p = new URL(r.url()).pathname;
    if (p.startsWith('/api/delegated') || p === '/api/access-grants') seen.push(p);
  });
  return seen;
};

test('the tab shows without any probe request: nothing is asked until the page opens', async ({ page, stack }) => {
  await aliceAndBob(stack);
  const seen = delegatedRequests(page);
  await signIn(page, stack, 'bob');
  await expect(T(page, 'tab-delegated')).toHaveAttribute('data-probed', '1');
  await expect(T(page, 'tab-delegated')).toBeVisible();
  await page.waitForTimeout(500);
  expect(seen).toEqual([]);
  await openPage(page);
  expect(seen.length).toBeGreaterThan(0);
});

test('features.delegated_access false hides the tab, with no request to the delegated routes', async ({ page, stack }) => {
  await aliceAndBob(stack);
  // Only the session object says so: the routes themselves still answer.
  await stack.control('/control/set_features', { features: { delegated_access: false } });
  const seen = delegatedRequests(page);
  await signIn(page, stack, 'bob');
  await expect(T(page, 'tab-delegated')).toHaveAttribute('data-probed', '1');
  await expect(T(page, 'tab-delegated')).toBeHidden();
  await page.goto('/#delegated');
  await expect(T(page, 'tab-pending')).toHaveAttribute('aria-selected', 'true');
  await expect(T(page, 'deeplink-notice')).toHaveText('Acting for others is not available on this server.');
  expect(seen).toEqual([]);
});

test('a backend without the routes: the tab is hidden, a link to the page lands on Pending, and the rest of the UI works', async ({ page, stack }) => {
  await aliceAndBob(stack);
  await stack.control('/control/delegated_set_disabled', { disabled: true });
  const own = await approval(stack, 'bob', { tool: 'mail__send' });
  await signIn(page, stack, 'bob');
  await expect(T(page, 'tab-delegated')).toHaveAttribute('data-probed', '1');
  await expect(T(page, 'tab-delegated')).toBeHidden();
  // Own approvals work as ever.
  await expect(T(page, 'card')).toHaveCount(1);
  await expect(T(page, 'card').getByTestId('tool')).toHaveText('mail__send');
  // A link to the page ends on Pending with a plain notice, as a Tools link does without access.
  await page.goto('/#delegated');
  await expect(T(page, 'tab-pending')).toHaveAttribute('aria-selected', 'true');
  await expect(T(page, 'delegated-view')).toBeHidden();
  await expect(T(page, 'deeplink-notice')).toHaveText('Acting for others is not available on this server.');
  // The other tabs still work, and an own request can still be approved.
  await expect(page.locator(`[data-testid=card][data-id="${own.id}"]`)).toBeVisible();
  await page.locator(`[data-testid=card][data-id="${own.id}"]`).getByTestId('approve').click();
  await expect(T(page, 'toasts')).toContainText('Approved: mail__send');
  await T(page, 'tab-history').click();
  await expect(T(page, 'history-item')).toHaveCount(1);
});

test('with many pending requests, Recently decided still lists what was decided', async ({ page, stack }) => {
  await aliceAndBob(stack);
  const decided = [];
  for (let i = 0; i < 3; i += 1) decided.push(await approval(stack, 'alice', { tool: `old__tool${i}` }));
  await stack.control('/control/resolve', { id: decided[0].id, state: 'approved', resolution: 'admin' });
  await stack.control('/control/resolve', { id: decided[1].id, state: 'denied', resolution: 'admin' });
  await stack.control('/control/resolve', { id: decided[2].id, state: 'expired', resolution: 'timeout' });
  for (let i = 0; i < 30; i += 1) await approval(stack, 'alice', { tool: `new__tool${i}` });
  await signIn(page, stack, 'bob');
  await openPage(page);
  await expect(cards(page)).toHaveCount(30);
  await expect(T(page, 'delegated-history-item')).toHaveCount(3);
  await expect.poll(async () => (await T(page, 'delegated-history-state').allTextContents()).sort()).toEqual(['approved', 'denied', 'expired']);
  await expect(T(page, 'delegated-history-empty')).toBeHidden();
});

// A frame that omits the digest, a frame with a different one, and a load that is already running when the news arrives.
test('a redelivery without a digest leaves the card alone; a different digest asks for a review and the Digest row follows the displayed arguments', async ({ page, stack }) => {
  await aliceAndBob(stack);
  await signIn(page, stack, 'bob');
  await openPage(page);
  const a = await approval(stack, 'alice');
  const c = card(page, a.id);
  await expect(c.getByTestId('approve')).toBeEnabled();
  const detailGets = [];
  await page.route(`**/api/delegated/approvals/${a.id}`, async (route) => {
    detailGets.push(1);
    await route.continue();
  });
  // Lists lose the digest (and the arguments), as an older core's would.
  await page.route('**/api/delegated/approvals?*status=pending*', async (route) => {
    const r = await route.fetch();
    const body = await r.json();
    for (const v of body.items) {
      delete v.arguments_sha256;
      delete v.arguments;
    }
    await route.fulfill({ response: r, json: body });
  });
  await stack.control('/control/emit_reset', {});
  await expect(T(page, 'delegated-conn')).toHaveText('live');
  await expect(c.getByTestId('card-status')).toHaveText('');
  await expect(c.getByTestId('approve')).toBeEnabled();
  expect(detailGets.length).toBe(0);
  await page.unroute('**/api/delegated/approvals?*status=pending*');

  // The arguments change: the card says so, holds Approve for a moment, and shows the new digest with the new arguments.
  let release;
  const gate = new Promise((r) => (release = r));
  await page.route(`**/api/delegated/approvals/${a.id}`, async (route) => {
    detailGets.push(1);
    await gate;
    await route.continue();
  });
  const changed = await stack.control('/control/set_arguments', { id: a.id, arguments: { path: '/data/new.csv' } });
  await expect(c.getByTestId('meta')).toContainText(`sha256:${a.arguments_sha256.slice(0, 12)}`);
  await stack.control('/control/emit_reset', {});
  await expect(c.getByTestId('card-status')).toHaveText('Arguments changed, review again.');
  await expect(c.getByTestId('approve')).toBeDisabled();
  // Not yet shown: the row still carries the digest of what is displayed.
  await expect(c.getByTestId('meta')).toContainText(`sha256:${a.arguments_sha256.slice(0, 12)}`);
  await expect(c.getByTestId('meta')).not.toContainText(`sha256:${changed.arguments_sha256.slice(0, 12)}`);
  release();
  await expect(c.getByTestId('args')).toContainText('"path": "/data/new.csv"');
  await expect(c.getByTestId('meta')).toContainText(`sha256:${changed.arguments_sha256.slice(0, 12)}`);
  await expect(c.getByTestId('approve')).toBeEnabled();
  await c.getByTestId('approve').click();
  await expect(cards(page)).toHaveCount(0);
  expect((await decisions(stack))[0].arguments_sha256).toBe(changed.arguments_sha256);
});

test('news of changed arguments while the arguments are loading still ends on the newest ones', async ({ page, stack }) => {
  await aliceAndBob(stack);
  await signIn(page, stack, 'bob');
  await openPage(page);
  // The first answer is read early and handed over late, so it is stale when it arrives.
  let release;
  const gate = new Promise((r) => (release = r));
  let held = false;
  let gets = 0;
  await page.route('**/api/delegated/approvals/*', async (route) => {
    if (route.request().method() !== 'GET' || /\/(events|decision)$/.test(route.request().url())) return route.continue();
    gets += 1;
    if (held) return route.continue();
    held = true;
    const early = await route.fetch();
    await gate;
    await route.fulfill({ response: early });
  });
  const a = await approval(stack, 'alice');
  const c = card(page, a.id);
  await expect(c).toBeVisible();
  await expect.poll(() => gets).toBe(1);
  const changed = await stack.control('/control/set_arguments', { id: a.id, arguments: { path: '/data/newest.csv' } });
  await stack.control('/control/emit_reset', {});
  await expect(T(page, 'delegated-conn')).toHaveText('live');
  release();
  await expect(c.getByTestId('args')).toContainText('"path": "/data/newest.csv"');
  await expect(c.getByTestId('meta')).toContainText(`sha256:${changed.arguments_sha256.slice(0, 12)}`);
  await expect(c.getByTestId('card-status')).toHaveText('Arguments changed, review again.');
  expect(gets).toBe(2);
});

test('a request the delegate decided reads "Approved by <name>" and "Declined by <name>" in the owner\'s history', async ({ page, stack }) => {
  await aliceAndBob(stack);
  await signIn(page, stack, 'alice');
  const ok = await approval(stack, 'alice', { tool: 'mail__send' });
  const no = await approval(stack, 'alice', { tool: 'files__delete' });
  await stack.control('/control/resolve', { id: ok.id, state: 'approved', resolution: 'delegate', decided_by: 'bob' });
  await stack.control('/control/resolve', { id: no.id, state: 'denied', resolution: 'delegate', decided_by: 'bob' });
  await T(page, 'tab-history').click();
  await expect(T(page, 'history-item')).toHaveCount(2);
  const approved = T(page, 'history-item').filter({ hasText: 'mail__send' });
  await expect(approved).toContainText('Approved by bob');
  await expect(approved).not.toContainText('decided in the approval UI');
  await expect(T(page, 'history-item').filter({ hasText: 'files__delete' })).toContainText('Declined by bob');
});

test('the owner sees a real delegate decision by name', async ({ page, stack, browser }) => {
  await aliceAndBob(stack);
  const a = await approval(stack, 'alice');
  await signIn(page, stack, 'bob');
  await openPage(page);
  await card(page, a.id).getByTestId('approve').click();
  await expect(cards(page)).toHaveCount(0);
  const ctx = await browser.newContext({ baseURL: stack.origin });
  try {
    const owner = await ctx.newPage();
    await signIn(owner, stack, 'alice');
    await T(owner, 'tab-history').click();
    await expect(T(owner, 'history-item')).toHaveCount(1);
    await expect(T(owner, 'history-item')).toContainText('Approved by bob');
    await expect(T(owner, 'history-state')).toHaveText('approved');
  } finally {
    await ctx.close();
  }
});

test('history rows delegated say started by capability', async ({ page, stack }) => {
  await aliceAndBob(stack);
  await signIn(page, stack, 'bob');
  await openPage(page);
  const a = await approval(stack, 'alice', { started_via: 'capability:echo', parent_task: { id: 'task-1', external_id: '<i>job</i>' } });
  const c = card(page, a.id);
  await expect(c.getByTestId('meta')).toContainText('Started bycapability echo');
  await expect(c.getByTestId('meta')).toContainText('Parent task<i>job</i>');
  await expect(c.getByTestId('meta').locator('i')).toHaveCount(0);
  await c.getByTestId('approve').click();
  await expect(T(page, 'delegated-history-item')).toHaveCount(1);
  await expect(T(page, 'delegated-history-sub')).toContainText('started by capability echo');
});

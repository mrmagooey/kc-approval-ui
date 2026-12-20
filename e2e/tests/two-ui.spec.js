// kc-approval-ui and the kc-web chat UI driven together, in two browser pages, against a real KubeClaw (kubeclaw-core's
// e2e cluster; see two-ui-cluster.js and "Two-UI real-cluster browser tests" in docs/testing.md).
//
// The model is core's fake-llm: a chat message `CALL_TOOL:<tool>:<json args>` makes it call that tool, and after the tool
// result it answers `tool result received: <result>`. The tools are the reference tool-http-get image, run as a Kubernetes
// Job per call; it fetches the path from the cluster's echo upstream, which echoes the request URL, so the marker in the
// query string comes back only if the Job really ran.
const { test, expect } = require('./two-ui-cluster');

const T = (page, id) => page.getByTestId(id);
const assistant = (page) => page.locator('[data-testid=message][data-role=assistant]');
const user = (page) => page.locator('[data-testid=message][data-role=user]');
const DECLINED = 'tool result received: The user declined this tool call.';
// The model's answers that carry a tool result with `marker` (the chat also shows core's approval notice, which quotes
// the arguments, as an assistant message).
const results = (page, marker) => assistant(page).filter({ hasText: 'tool result received:' }).filter({ hasText: marker });
// Core's text notice of a pending approval, as the chat UI shows it.
const notice = (page, tool, marker) => assistant(page).filter({ hasText: `Approval needed: the assistant wants to run the tool ${tool}` }).filter({ hasText: marker });

let seq = 0;
const newMarker = (what) => `twoui-${what}-${Date.now()}-${(seq += 1)}`;
const call = (tool, marker) => `CALL_TOOL:${tool}:{"path":"/get?m=${marker}"}`;

// Every page lives in a browser context of its own (its own cookies: two origins, and two users of one of them); all are
// closed after each test, which also ends their event streams (core allows a principal four).
const contexts = [];
async function newPage(browser) {
  const context = await browser.newContext();
  contexts.push(context);
  return context.newPage();
}
test.afterEach(async () => {
  for (const c of contexts.splice(0)) await c.close();
});

// The chat UI (kc-web), signed in through its real login form.
async function openChat(browser, cluster) {
  const page = await newPage(browser);
  await page.goto(`${cluster.chat.origin}/auth/login`);
  await T(page, 'login-username').fill(cluster.chat.user);
  await T(page, 'login-password').fill(cluster.chat.password);
  await T(page, 'login-submit').click();
  await expect(T(page, 'me')).toHaveText(cluster.chat.user);
  return page;
}

// kc-approval-ui, signed in through its real login form.
async function openApprovals(browser, cluster, who) {
  const page = await newPage(browser);
  await page.goto(`${cluster.approvals.origin}/login`);
  await T(page, 'username').fill(who.user);
  await T(page, 'password').fill(who.password);
  await T(page, 'login-submit').click();
  await expect(T(page, 'me')).toHaveText(who.user);
  await expect(T(page, 'conn')).toHaveText('live');
  return page;
}

// A pending card an earlier, aborted run left would be mistaken for this run's.
async function expectNothingPending(ui) {
  await expect(ui.locator('[data-testid=card], [data-testid=empty]:not([hidden])').first()).toBeVisible();
  expect(await T(ui, 'card').count(), 'stale pending approvals of an earlier run: they expire after about 2 minutes, then run again').toBe(0);
}

async function send(chat, text) {
  await T(chat, 'composer').fill(text);
  await T(chat, 'send').click();
  await expect(user(chat).last()).toHaveText(text);
}

// The chat page's answer to the call that carried `marker`: the turn is over and its last message holds the tool's output.
async function expectToolResult(chat, marker) {
  const reply = assistant(chat).last();
  await expect(reply).toContainText('tool result received:');
  await expect(reply).toContainText(marker);
  await expect(T(chat, 'working')).toHaveCount(0);
  await expect(T(chat, 'composer-error')).toHaveText('');
}

// Records the Jobs that appear in the namespace from now until done(), as { name: image }.
function watchJobs(cluster) {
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
  return {
    started,
    done: async () => {
      watching = false;
      await loop;
      scan();
      return started;
    },
  };
}

function expectOneToolJob(started) {
  const images = Object.values(started);
  expect(images, `new Jobs during the turn: ${JSON.stringify(started)}`).toHaveLength(1);
  expect(images[0]).toContain('tool-http-get');
}

test('a tool call started in the chat UI is approved, then denied, in the approval UI', async ({ browser, cluster }) => {
  const tool = cluster.tools.gated;
  const chat = await openChat(browser, cluster);
  const ui = await openApprovals(browser, cluster, cluster.approvals);
  await expectNothingPending(ui);
  const card = T(ui, 'card');

  // Plain chat first: the chat UI's link to the coordinator and the model works.
  await send(chat, 'hello from two UIs');
  await expect(assistant(chat).last()).toHaveText('echo: hello from two UIs');

  // 1. The user asks for the gated tool in the chat UI. The call arrives in the approval UI as a live card with the tool
  //    and its arguments, and nothing runs while it waits.
  const approved = newMarker('approved');
  let watch = watchJobs(cluster);
  await send(chat, call(tool, approved));
  await expect(card).toHaveCount(1);
  await expect(card.getByTestId('tool')).toHaveText(tool);
  await expect(card.getByTestId('args')).toContainText(`"path": "/get?m=${approved}"`);
  await expect(card.getByTestId('countdown')).toContainText('expires in');
  await expect(T(ui, 'pending-count')).toHaveText('1');
  await expect(ui).toHaveTitle('(1) Approvals');
  // Meanwhile the chat UI shows core's notice of the request and keeps waiting.
  await expect(notice(chat, tool, approved)).toHaveCount(1);
  await expect(T(chat, 'working')).toHaveCount(1);
  await expect(results(chat, approved)).toHaveCount(0);
  expect(Object.keys(watch.started), 'no Job before the decision').toHaveLength(0);

  // Approve in the approval UI: the tool's result shows up in the chat UI, and it came from exactly one Job.
  await card.getByTestId('approve').click();
  await expect(card).toHaveCount(0);
  await expect(T(ui, 'toasts')).toContainText(`Approved: ${tool}`);
  await expectToolResult(chat, approved);
  expectOneToolJob(await watch.done());

  // 2. A second call, denied in the approval UI: the chat UI shows the refusal, and no Job ran.
  const denied = newMarker('denied');
  watch = watchJobs(cluster);
  await send(chat, call(tool, denied));
  await expect(card).toHaveCount(1);
  await expect(card.getByTestId('tool')).toHaveText(tool);
  await expect(card.getByTestId('args')).toContainText(`"path": "/get?m=${denied}"`);
  await card.getByTestId('deny').click();
  await expect(card).toHaveCount(0);
  await expect(T(ui, 'toasts')).toContainText(`Denied: ${tool}`);
  await expect(assistant(chat).last()).toHaveText(DECLINED);
  await expect(T(chat, 'working')).toHaveCount(0);
  await expect(results(chat, denied)).toHaveCount(0);
  expect(await watch.done(), 'a denied call starts no Job').toEqual({});

  // Both decisions are in the approval UI's history, newest first.
  await T(ui, 'tab-history').click();
  await expect(T(ui, 'history-state').nth(0)).toHaveText('denied');
  await expect(T(ui, 'history-state').nth(1)).toHaveText('approved');
  await expect(T(ui, 'history-item').nth(0)).toContainText(tool);

  // The coordinator stored the approved call's output as a tool result, and none for the denied call.
  const stored = (marker) =>
    cluster.psql(
      `SELECT count(*) FROM message m JOIN conversation c ON c.id = m.conversation_id ` +
        `WHERE c.channel_instance_id = '${cluster.instance}' AND m.role = 'tool' AND m.content::text LIKE '%${marker}%'`,
    );
  expect(stored(approved)).toBe('1');
  expect(stored(denied)).toBe('0');
});

test('the Activity page shows a turn started in the chat UI, live and then completed', async ({ browser, cluster }) => {
  const tool = cluster.tools.plain;
  const chat = await openChat(browser, cluster);
  const ui = await openApprovals(browser, cluster, cluster.approvals);

  // The Activity list before the turn: whatever earlier turns core's hub still remembers, none of them running.
  await T(ui, 'tab-activity').click();
  await expect(T(ui, 'activity-conn')).toHaveText('live');
  const running = ui.locator('[data-testid=turn-row][data-state=running]');
  await expect(running).toHaveCount(0);

  // The chat message starts a turn whose model calls the (ungated) tool: a Job.
  const marker = newMarker('activity');
  const watch = watchJobs(cluster);
  await send(chat, call(tool, marker));

  // It shows up in the list while it runs, without a reload.
  await expect(running).toHaveCount(1);
  await expect(running.locator('.state-word')).toHaveText('live');
  const turn = await running.getAttribute('data-turn');
  await running.click();
  await expect(ui).toHaveURL(new RegExp(`#turn=${turn}$`));

  // The turn's page: which conversation it is, the tool step, and the end of the turn.
  const view = T(ui, 'turn-view');
  await expect(view.locator('.turn-conv')).toContainText(`${cluster.instance} / `);
  const feed = T(ui, 'feed-row');
  const toolRow = feed.filter({ hasText: new RegExp(`: ${tool}`) });
  await expect(toolRow).toHaveCount(1);
  await expect(toolRow).toHaveAttribute('data-kind', 'tool');
  await expect(toolRow).toHaveAttribute('data-station', 'network');
  await expect(feed.filter({ hasText: 'You: answer sent' })).toHaveCount(1);
  // A tool call that finished well has no wording of its own; its glyph class says so.
  await expect(toolRow).toHaveClass(/glyph-ok/);
  await expect(toolRow).not.toContainText('failed');
  await expect(view.locator('.turn-meta')).toContainText('ended: completed');
  await expect(feed.filter({ hasText: 'waiting for approval' })).toHaveCount(0);

  // The same turn, seen from the chat UI and from the cluster: the result arrived, from one Job.
  await expectToolResult(chat, marker);
  expectOneToolJob(await watch.done());

  // Back in the list the turn is no longer live.
  await T(ui, 'back-link').click();
  const row = ui.locator(`[data-testid=turn-row][data-turn="${turn}"]`);
  await expect(row).toHaveAttribute('data-state', 'ended');
  await expect(row.locator('.state-word')).toHaveText('completed');
  await expect(running).toHaveCount(0);
});

test('turning on approval for a tool in the Tools page gates the next chat call', async ({ browser, cluster }) => {
  const tool = cluster.tools.editable;
  const chat = await openChat(browser, cluster);
  const ui = await openApprovals(browser, cluster, cluster.approvals);
  await expectNothingPending(ui);
  const card = T(ui, 'card');

  // Before: the tool needs no approval, so the call runs straight through. No card ever shows.
  const before = newMarker('ungated');
  let watch = watchJobs(cluster);
  await send(chat, call(tool, before));
  await expectToolResult(chat, before);
  expectOneToolJob(await watch.done());
  await expect(assistant(chat).filter({ hasText: 'Approval needed' }).filter({ hasText: before })).toHaveCount(0);
  await expect(card).toHaveCount(0);
  await expect(T(ui, 'pending-count')).toHaveText('0');
  await T(ui, 'tab-history').click();
  await expect(ui.locator('[data-testid=history-item], [data-testid=history-empty]:not([hidden])').first()).toBeVisible();
  await expect(T(ui, 'history-item').filter({ hasText: tool })).toHaveCount(0);
  await T(ui, 'tab-pending').click();

  // The ordinary user has no grant on admin:tools: no Tools tab for them.
  await expect(T(ui, 'tab-tools')).toBeHidden();

  // The operator edits the tool's manifest in the Tools page: requires_approval false -> true, reviewed and saved.
  const ops = await openApprovals(browser, cluster, cluster.operator);
  await T(ops, 'tab-tools').click();
  await ops.goto(`${cluster.approvals.origin}/#tool=${tool}`);
  await expect(T(ops, 'tool-heading')).toHaveText(tool);
  await expect(T(ops, 'tool-json')).toContainText('"requires_approval": false');
  await expect(T(ops, 'tool-json')).toContainText(cluster.image);
  await T(ops, 'tool-edit').click();
  const manifest = JSON.parse(await T(ops, 'tool-json-input').inputValue());
  expect(manifest.requires_approval).toBe(false);
  manifest.requires_approval = true;
  await T(ops, 'tool-json-input').fill(JSON.stringify(manifest, null, 2));
  await T(ops, 'tool-review-btn').click();
  const sensitive = T(ops, 'tool-review-sensitive');
  await expect(sensitive).toContainText('requires_approval');
  await expect(sensitive).toContainText('false');
  await expect(sensitive).toContainText('true');
  await expect(T(ops, 'tool-save')).toBeDisabled();
  await T(ops, 'tool-ack').check();
  await T(ops, 'tool-save').click();
  await expect(T(ops, 'toast')).toHaveText(`Saved ${tool}.`);
  await expect(T(ops, 'tool-json')).toContainText('"requires_approval": true');
  // The registry row itself changed (the page did not just redraw its own draft).
  expect(cluster.psql(`SELECT requires_approval FROM tool_manifest WHERE name = '${tool}'`)).toBe('t');

  // After: the same user's next call to the same tool waits for approval, and runs once it is given.
  const after = newMarker('gated');
  watch = watchJobs(cluster);
  await send(chat, call(tool, after));
  await expect(card).toHaveCount(1);
  await expect(card.getByTestId('tool')).toHaveText(tool);
  await expect(card.getByTestId('args')).toContainText(`"path": "/get?m=${after}"`);
  await expect(notice(chat, tool, after)).toHaveCount(1);
  await expect(T(chat, 'working')).toHaveCount(1);
  await expect(results(chat, after)).toHaveCount(0);
  expect(Object.keys(watch.started), 'no Job before the decision').toHaveLength(0);
  await card.getByTestId('approve').click();
  await expect(card).toHaveCount(0);
  await expectToolResult(chat, after);
  expectOneToolJob(await watch.done());
});

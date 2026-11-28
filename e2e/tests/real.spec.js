// The real-cluster smoke (spec section 7), the browser half. Run by deploy/e2e-cluster/smoke.sh against the disposable
// kubeclaw-e2e profile; skipped unless KCA_REAL=1 (see playwright.config.js). It uses plain @playwright/test, never
// ./stack, so no fake is started.
//
// Env (set by smoke.sh): KCA_REAL_BASE_URL (the UI, equal to its KCA_PUBLIC_ORIGIN), KCA_REAL_ADAPTER_URL (a channel-http
// adapter for the fixture channel, `http://127.0.0.1:<port>`), KCA_REAL_USER and KCA_REAL_PASSWORD (the fixture principal's
// local login), KCA_REAL_NATIVE_USER (the channel identity linked to that principal, default e2e-user).
// POST /message needs no credential: the adapter holds the channel credential itself.
const { test, expect } = require('@playwright/test');

const need = (n) => {
  const v = process.env[n];
  if (!v) throw new Error(`${n} is required (run this through deploy/e2e-cluster/smoke.sh)`);
  return v;
};
const T = (page, id) => page.getByTestId(id);

// The exact message of structured_approvals.rs (GET_CALL): the fake LLM turns it into a call of http_get.
// The model's stated reason rides in the call (fake-llm passes the input through); core strips it before the tool and
// exposes it as the approval's `rationale`.
const REASON = 'to check the smoke path';
const GET_CALL = `CALL_TOOL:http_get:{"path":"/get","kubeclaw_rationale":"${REASON}"}`;

// The SSE body of POST /message: `data: <json>` events separated by blank lines.
function sseEvents(body) {
  return body
    .split('\n\n')
    .map((c) => c.trim())
    .filter(Boolean)
    .map((c) => {
      if (!c.startsWith('data: ')) throw new Error(`SSE chunk without data: prefix: ${c}`);
      return JSON.parse(c.slice('data: '.length));
    });
}

// The first JSON object in `text` (core's first_json_object: fake-llm prefixes a tool result with "tool result received: ").
function firstJsonObject(text) {
  const start = text.indexOf('{');
  if (start < 0) throw new Error(`no JSON object in ${JSON.stringify(text)}`);
  let depth = 0;
  let inStr = false;
  for (let i = start; i < text.length; i++) {
    const c = text[i];
    if (inStr) {
      if (c === '\\') i++;
      else if (c === '"') inStr = false;
    } else if (c === '"') inStr = true;
    else if (c === '{') depth++;
    else if (c === '}' && --depth === 0) return JSON.parse(text.slice(start, i + 1));
  }
  throw new Error(`unterminated JSON object in ${JSON.stringify(text)}`);
}

test('a real tool call is approved in the UI and the turn completes', async ({ page }) => {
  const user = need('KCA_REAL_USER');
  const password = need('KCA_REAL_PASSWORD');
  const adapter = need('KCA_REAL_ADAPTER_URL');
  const native = process.env.KCA_REAL_NATIVE_USER || 'e2e-user';

  // 1. Log in through the UI.
  await page.goto('/login');
  await T(page, 'username').fill(user);
  await T(page, 'password').fill(password);
  await T(page, 'login-submit').click();
  await expect(T(page, 'me')).toHaveText(user);
  await expect(T(page, 'conn')).toHaveText('live');
  // Pending cards left by an earlier failed run would be mistaken for this run's: refuse to start with any.
  await expect(T(page, 'card').or(T(page, 'empty')).first()).toBeVisible();
  const stale = await T(page, 'card').count();
  if (stale > 0) {
    throw new Error(
      `${stale} stale pending approval(s) from an earlier run are showing for ${user}: wait about 2 minutes for them to expire (KUBECLAW_APPROVAL_TIMEOUT_SECONDS, default 120 s), then run again`,
    );
  }

  // 2. Start the turn without awaiting it: it blocks on the approval until the click below.
  const stamp = Date.now();
  const turn = fetch(`${adapter}/message`, {
    method: 'POST',
    headers: { 'content-type': 'application/json' },
    body: JSON.stringify({
      user: native,
      conversation: `kca-smoke-conv-${stamp}`,
      text: GET_CALL,
      idempotency_key: `kca-smoke-key-${stamp}`,
    }),
    signal: AbortSignal.timeout(200_000),
  }).then(async (r) => ({ status: r.status, body: await r.text() }));
  turn.catch(() => {}); // a failure is reported where it is awaited, not as an unhandled rejection

  // 3. The card arrives live, with its arguments.
  const card = T(page, 'card');
  await expect(card).toHaveCount(1, { timeout: 60_000 });
  await expect(card.getByTestId('tool')).toHaveText('http_get');
  await expect(card.getByTestId('args')).toContainText('"path": "/get"');
  // The reason is shown, quoted, and is NOT among the arguments the tool will receive.
  await expect(card.getByTestId('rationale')).toHaveText(`\u201c${REASON}\u201d`);
  await expect(card.getByTestId('args')).not.toContainText('kubeclaw_rationale');
  await expect(card.getByTestId('meta')).toContainText('sha256:');
  await expect(card.getByTestId('countdown')).toContainText('expires in');
  await expect(card.getByTestId('approve')).toBeEnabled();
  await expect(page).toHaveTitle('(1) Approvals');

  // 3b. The Activity tab (only when the coordinator serves the activity hub): the live turn, its tool row and the approval row.
  const activity = process.env.KCA_REAL_ACTIVITY === '1';
  const openTurnRow = async () => {
    await T(page, 'tab-activity').click();
    const turnRow = T(page, 'turn-row');
    await expect(turnRow).toHaveCount(1, { timeout: 30_000 });
    await turnRow.click();
  };
  if (activity) {
    await T(page, 'tab-activity').click();
    await expect(T(page, 'turn-row')).toHaveCount(1, { timeout: 30_000 });
    await expect(T(page, 'turn-row')).toContainText('live');
    await T(page, 'turn-row').click();
    await expect(T(page, 'feed-row').filter({ hasText: 'http_get' }).first()).toBeVisible({ timeout: 30_000 });
    const waiting = T(page, 'feed-row').filter({ hasText: 'waiting for approval' });
    await expect(waiting).toHaveCount(1, { timeout: 30_000 });
    await expect(waiting.getByTestId('row-link')).toHaveAttribute('href', /^#approval=.+/);
    await T(page, 'tab-pending').click();
    await expect(card).toHaveCount(1);
  }

  // 4. Approve.
  await card.getByTestId('approve').click();
  await expect(card).toHaveCount(0);
  await expect(T(page, 'toasts')).toContainText('Approved: http_get');

  // 5. The turn's reply: the approved tool ran (fake-llm's "tool result received: {json}" with httpbin's /get `url`, as core's first_json_object).
  const { status, body } = await turn;
  expect(status, `POST /message: ${body}`).toBe(200);
  const events = sseEvents(body);
  const done = events.find((e) => e.done === true) || events[events.length - 1];
  const reply = String((done && done.text) || '');
  expect(reply, `final SSE event: ${JSON.stringify(done)}`).toContain('tool result received');
  const result = firstJsonObject(reply.slice(reply.indexOf('tool result received')));
  expect(result, `tool result in: ${reply}`).toHaveProperty('url');

  if (activity) {
    await openTurnRow();
    const toolRow = T(page, 'feed-row').filter({ hasText: /: http_get/ }).filter({ hasNotText: 'waiting for approval' }).first();
    await expect(toolRow).toBeVisible({ timeout: 30_000 });
    await expect(toolRow).not.toContainText('failed');
    await expect(toolRow).not.toContainText('refused');
    // An ok tool row has no wording of its own; its glyph class says the call finished well.
    await expect(toolRow).toHaveClass(/glyph-ok/, { timeout: 30_000 });
    await expect(T(page, 'feed-row').filter({ hasText: 'You: answer sent' })).toHaveCount(1, { timeout: 30_000 });
  }

  // The decision shows in the history (newest first; earlier smoke runs of the same user may be listed below it).
  await T(page, 'tab-history').click();
  await expect(T(page, 'history-item').first()).toBeVisible();
  await expect(T(page, 'history-state').first()).toHaveText('approved');

  // 12. Log out through the UI; smoke.sh then checks the token it held is refused upstream.
  await T(page, 'logout').click();
  await expect(page).toHaveURL(/\/login$/);
});

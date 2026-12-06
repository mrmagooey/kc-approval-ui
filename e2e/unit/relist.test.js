const test = require('node:test');
const assert = require('node:assert/strict');
const L = require('../../crates/kc-approval-ui/ui/relist.js');

const pending = (id) => ({ id, status: 'pending' });

test('listAll follows cursors to the end and reports complete', async () => {
  const pages = { null: { items: [pending('a')], next_cursor: 'c1' }, c1: { items: [pending('b')], next_cursor: null } };
  const r = await L.listAll(async (cur) => pages[String(cur)]);
  assert.deepEqual(r, { items: [pending('a'), pending('b')], complete: true });
});

test('listAll fails as a whole when any page fails or is malformed', async () => {
  let n = 0;
  assert.equal(await L.listAll(async () => (n++ === 0 ? { items: [], next_cursor: 'x' } : null)), null);
  assert.equal(await L.listAll(async () => ({ nope: 1 })), null);
});

test('a capped list is incomplete and removes nothing', async () => {
  let calls = 0;
  const r = await L.listAll(async () => ({ items: [pending('p' + calls++)], next_cursor: 'more' }), 3);
  assert.equal(r.complete, false);
  assert.equal(calls, 3);
  const plan = L.planApply(['gone', 'p0'], r.items, r.complete);
  assert.deepEqual(plan.remove, []);
  assert.equal(plan.upsert.length, 3);
});

test('a complete or snapshot list removes the cards it does not mention', () => {
  const plan = L.planApply(['a', 'b', 'c'], [pending('b'), { id: 'z', status: 'approved' }], true);
  assert.deepEqual(plan.remove, ['a', 'c']);
  assert.deepEqual(plan.upsert, [pending('b')]);
});

test('backoff doubles from 1 s and is capped at 30 s', () => {
  let d = L.MIN_DELAY_MS;
  const seen = [d];
  for (let i = 0; i < 7; i++) seen.push((d = L.nextDelay(d)));
  assert.deepEqual(seen, [1000, 2000, 4000, 8000, 16000, 30000, 30000, 30000]);
});

test('the relister retries with backoff until a list succeeds', async () => {
  const delays = [];
  const applied = [];
  let attempts = 0;
  const rel = L.makeRelister({
    list: async () => (++attempts < 4 ? null : { items: [pending('a')], complete: true }),
    apply: (items, complete) => applied.push([items, complete]),
    sleep: async (ms) => delays.push(ms),
  });
  assert.equal(await rel.start(), true);
  assert.equal(attempts, 4);
  assert.deepEqual(delays, [1000, 2000, 4000]);
  assert.deepEqual(applied, [[[pending('a')], true]]);
});

test('a newer start cancels an older loop, which applies nothing', async () => {
  const applied = [];
  const gates = [];
  const rel = L.makeRelister({
    list: () => new Promise((resolve) => gates.push(resolve)),
    apply: (items) => applied.push(items.map((v) => v.id)),
    sleep: async () => {},
  });
  const first = rel.start();
  const second = rel.start();
  gates[0]({ items: [pending('old')], complete: true });
  assert.equal(await first, false);
  gates[1]({ items: [pending('new')], complete: true });
  assert.equal(await second, true);
  assert.deepEqual(applied, [['new']]);
});

test('cancel() (a snapshot arrived) stops a loop, including one that is sleeping', async () => {
  const applied = [];
  let attempts = 0;
  let wake;
  const rel = L.makeRelister({
    list: async () => {
      attempts++;
      return null;
    },
    apply: () => applied.push(1),
    sleep: () => new Promise((resolve) => (wake = resolve)),
  });
  const run = rel.start();
  await new Promise((r) => setImmediate(r));
  rel.cancel();
  wake();
  assert.equal(await run, false);
  assert.equal(attempts, 1);
  assert.deepEqual(applied, []);
});

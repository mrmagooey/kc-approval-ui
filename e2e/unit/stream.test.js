const test = require('node:test');
const assert = require('node:assert/strict');
const KS = require('../../crates/kc-approval-ui/ui/stream.js');

// An EventSource that lets a test deliver frames, drop the connection and refuse it.
class FakeES {
  constructor(url) {
    this.url = url;
    this.readyState = 0;
    this.listeners = {};
    this.closed = false;
    FakeES.all.push(this);
  }
  addEventListener(name, fn) {
    (this.listeners[name] = this.listeners[name] || []).push(fn);
  }
  close() {
    this.closed = true;
    this.readyState = 2;
  }
  frame(name, data, id) {
    const e = { data: typeof data === 'string' ? data : JSON.stringify(data), lastEventId: id || '' };
    for (const fn of this.listeners[name] || []) fn(e);
  }
}
FakeES.all = [];

function harness(extra) {
  FakeES.all = [];
  const log = [];
  const ctl = KS.open(
    Object.assign(
      {
        url: '/s',
        EventSource: FakeES,
        events: ['approval.created', 'approval.resolved'],
        onOpen: () => log.push(['open']),
        onSnapshot: (d, info) => log.push(['snapshot', d, info]),
        onEvent: (n, d) => log.push(['event', n, d]),
        onReset: (r) => log.push(['reset', r]),
        onExpired: () => log.push(['expired']),
        onReconnecting: () => log.push(['reconnecting']),
        onRefused: () => log.push(['refused']),
      },
      extra,
    ),
  );
  return { ctl, es: FakeES.all[0], log };
}

test('a snapshot, then events; the first snapshot is marked first', () => {
  const { es, log, ctl } = harness();
  es.frame('snapshot', { items: [] }, 'e-1');
  es.frame('approval.created', { id: 'a' }, 'e-2');
  assert.deepEqual(log, [
    ['snapshot', { items: [] }, { first: true, afterReset: false }],
    ['event', 'approval.created', { id: 'a' }],
  ]);
  assert.equal(ctl.lastEventId, 'e-2');
});

test('a reset (any reason) waits for the snapshot on the same stream: nothing reconnects', () => {
  const { es, log, ctl } = harness();
  es.frame('snapshot', { items: [] }, 'e-1');
  log.length = 0;
  for (const reason of ['lagged', 'unknown_id', 'expired', 'restart']) {
    es.frame('reset', { reason });
    assert.equal(ctl.awaitingSnapshot, true);
    es.frame('snapshot', { items: [{ id: reason }] }, 'e-9');
    assert.equal(ctl.awaitingSnapshot, false);
  }
  assert.deepEqual(log.filter((x) => x[0] === 'reset').map((x) => x[1]), ['lagged', 'unknown_id', 'expired', 'restart']);
  assert.ok(log.filter((x) => x[0] === 'snapshot').every((x) => x[2].afterReset && !x[2].first));
  assert.equal(FakeES.all.length, 1, 'one EventSource throughout');
  assert.equal(es.closed, false);
});

test('an unknown or missing reset reason reads as unknown_id', () => {
  const { es, log } = harness();
  es.frame('reset', { reason: 'malformed' });
  es.frame('reset', {});
  assert.deepEqual(log, [['reset', 'unknown_id'], ['reset', 'unknown_id']]);
});

test('session_expired closes the stream and is reported once; later frames are ignored', () => {
  const { es, log, ctl } = harness();
  es.frame('session_expired', {});
  es.frame('approval.created', { id: 'x' });
  assert.deepEqual(log, [['expired']]);
  assert.equal(es.closed, true);
  assert.equal(ctl.closed, true);
});

test('a dropped connection is the browser retrying by itself; a refused one is reported once and closed', () => {
  const { es, log } = harness();
  es.readyState = 0;
  es.onerror();
  assert.deepEqual(log, [['reconnecting']]);
  log.length = 0;
  es.readyState = 2;
  es.onerror();
  es.onerror();
  assert.deepEqual(log, [['refused']]);
  assert.equal(es.closed, true);
});

test('frames that are not JSON objects are dropped', () => {
  const { es, log } = harness();
  es.frame('snapshot', 'not json');
  es.frame('snapshot', '[1]');
  es.frame('approval.created', 'null');
  assert.deepEqual(log, []);
});

test('only the named resource events are listened to', () => {
  const { es } = harness({ events: ['approval.created'] });
  assert.deepEqual(Object.keys(es.listeners).sort(), ['approval.created', 'reset', 'session_expired', 'snapshot']);
});

test('probe says what a refused stream answered, and 0 when the request failed', async () => {
  const mk = (status, text) => async () => ({ status, text: async () => text });
  assert.deepEqual(await KS.probe('/s', { fetch: mk(200, '') }), { status: 200, ok: true, body: null });
  assert.deepEqual(await KS.probe('/s', { fetch: mk(429, '{"code":"too_many_tabs"}') }), {
    status: 429,
    ok: false,
    body: { code: 'too_many_tabs' },
  });
  assert.deepEqual(await KS.probe('/s', { fetch: mk(502, 'nope') }), { status: 502, ok: false, body: null });
  assert.deepEqual(
    await KS.probe('/s', {
      fetch: async () => {
        throw new Error('down');
      },
    }),
    { status: 0, ok: false, body: null },
  );
});

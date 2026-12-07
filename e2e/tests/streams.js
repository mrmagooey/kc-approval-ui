// Shared by the stream specs: records what the page's EventSources do, from inside the page.
//
// `window.__kcaStreams` has one entry per `new EventSource(url)`; `window.__kcaFrames` has one entry per frame received
// ({url, type, id}, `id` being the event's lastEventId). The wrapper only listens, it changes nothing about the stream.
const NAMES = [
  'snapshot', 'reset', 'session_expired', 'approval.created', 'approval.resolved', 'turn.started', 'turn.ended', 'model.started',
  'model.finished', 'tool.started', 'tool.finished', 'run.started', 'run.ended', 'task.started', 'task.settled', 'turn.dropped',
  'turn.evicted',
];

async function recordStreams(page) {
  await page.addInitScript((names) => {
    const Native = window.EventSource;
    window.__kcaStreams = [];
    window.__kcaFrames = [];
    window.EventSource = class extends Native {
      constructor(url, init) {
        super(url, init);
        const u = new URL(url, location.href).pathname;
        window.__kcaStreams.push(u);
        for (const n of names) this.addEventListener(n, (e) => window.__kcaFrames.push({ url: u, type: n, id: e.lastEventId || '' }));
      }
    };
  }, NAMES);
}

const streamsOf = (page, pathname) => page.evaluate((p) => window.__kcaStreams.filter((u) => u === p).length, pathname);
const framesOf = (page, pathname, type) =>
  page.evaluate(([p, t]) => window.__kcaFrames.filter((f) => f.url === p && (!t || f.type === t)), [pathname, type || null]);

// Requests for a stream path, with the Last-Event-ID each carried.
function watchRequests(page, pathname) {
  const seen = [];
  page.on('request', (r) => {
    if (new URL(r.url()).pathname !== pathname) return;
    // The browser adds Last-Event-ID itself, so only `allHeaders()` shows it (filled in a moment after the request starts).
    const entry = { lastEventId: null };
    seen.push(entry);
    r.allHeaders().then((h) => {
      entry.lastEventId = h['last-event-id'] || null;
    });
  });
  return seen;
}

// A stack whose UI is reached through a TCP proxy that can cut every connection (what a flaky network does to an open stream).
// The browser sees the proxy's origin as the UI's, which KCA_PUBLIC_ORIGIN names. Returns {origin, stack, cut(), close()}.
async function startCuttableStack(startStack, helpers) {
  const net = require('node:net');
  const uiPort = await helpers.freePort();
  const proxyPort = await helpers.freePort();
  const stack = await startStack({
    env: { KCA_BIND: `127.0.0.1:${uiPort}`, KCA_PUBLIC_ORIGIN: `http://127.0.0.1:${proxyPort}` },
  });
  const socks = new Set();
  const server = net.createServer((c) => {
    const u = net.connect(uiPort, '127.0.0.1');
    socks.add(c);
    socks.add(u);
    const drop = () => {
      c.destroy();
      u.destroy();
      socks.delete(c);
      socks.delete(u);
    };
    c.on('error', drop);
    u.on('error', drop);
    c.on('close', drop);
    u.on('close', drop);
    c.pipe(u);
    u.pipe(c);
  });
  await new Promise((resolve) => server.listen(proxyPort, '127.0.0.1', resolve));
  return {
    stack,
    origin: `http://127.0.0.1:${proxyPort}`,
    cut: () => {
      for (const x of socks) x.destroy();
      socks.clear();
    },
    close: () => {
      for (const x of socks) x.destroy();
      server.close();
      stack.stop();
    },
  };
}

module.exports = { recordStreams, streamsOf, framesOf, watchRequests, startCuttableStack };

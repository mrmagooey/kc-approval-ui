// The one client of kubeclaw's event-stream protocol, used by every page that has a live view (approvals, delegated approvals,
// activity). The protocol (the same on the browser-facing streams of this server and on core's streams): the first frame of a
// fresh stream is `snapshot`; every data frame (the snapshot and the resource events) carries `id: <epoch>-<seq>`, which the
// browser sends back as `Last-Event-ID` when it reconnects by itself, so a connection that dropped resumes without a gap;
// `reset {reason}` says the server could not resume (or the client fell behind) and is followed on the SAME stream by a fresh
// `snapshot`, so a reset never needs a reconnect or a re-list; `session_expired {}` precedes the close of a stream whose
// credential ended. No DOM: this runs in the browser (global KCAStream) and under `node --test` with an injected EventSource.
(function (root, factory) {
  const api = factory();
  if (typeof module === 'object' && module.exports) module.exports = api;
  else root.KCAStream = api;
})(typeof self !== 'undefined' ? self : this, function () {
  'use strict';

  const CONTROL = ['snapshot', 'reset', 'session_expired'];
  const REASONS = ['lagged', 'unknown_id', 'expired', 'restart'];

  function parseObject(text) {
    try {
      const d = JSON.parse(text);
      return d && typeof d === 'object' && !Array.isArray(d) ? d : null;
    } catch (_) {
      return null;
    }
  }

  // The reason of a `reset`; anything the server does not name is treated as `unknown_id`.
  function reasonOf(d) {
    return d && REASONS.indexOf(d.reason) >= 0 ? d.reason : 'unknown_id';
  }

  // Opens a stream. Options:
  //   url, events (the resource event names to listen to besides the control frames),
  //   onSnapshot(data, {first, afterReset}), onEvent(name, data, event), onReset(reason),
  //   onExpired(), onOpen(), onReconnecting() (the browser is retrying by itself, with Last-Event-ID),
  //   onRefused() (the browser gave up: the server answered the request with an error, which EventSource does not name; ask with probe()),
  //   EventSource (for tests; default the global one).
  // Returns {es, close(), closed, snapshots, resets, awaitingSnapshot, lastEventId}.
  function open(opts) {
    const ES = opts.EventSource || (typeof EventSource !== 'undefined' ? EventSource : null);
    const es = new ES(opts.url);
    const ctl = {
      es,
      closed: false,
      snapshots: 0,
      resets: 0,
      // A `reset` was seen and its snapshot has not come yet.
      awaitingSnapshot: false,
      lastEventId: '',
      close() {
        ctl.closed = true;
        es.close();
      },
    };
    es.onopen = () => {
      if (!ctl.closed && opts.onOpen) opts.onOpen(ctl);
    };
    es.onerror = () => {
      if (ctl.closed) return;
      // CONNECTING: the browser retries by itself and sends the last id. CLOSED: it will not retry.
      if (es.readyState === 2) {
        ctl.closed = true;
        es.close();
        if (opts.onRefused) opts.onRefused(ctl);
      } else if (opts.onReconnecting) opts.onReconnecting(ctl);
    };
    const names = CONTROL.concat((opts.events || []).filter((n) => CONTROL.indexOf(n) < 0));
    for (const name of names) {
      es.addEventListener(name, (e) => {
        if (ctl.closed) return;
        if (e.lastEventId) ctl.lastEventId = e.lastEventId;
        const d = parseObject(e.data);
        if (!d) return;
        if (name === 'snapshot') {
          ctl.snapshots += 1;
          const info = { first: ctl.snapshots === 1, afterReset: ctl.awaitingSnapshot };
          ctl.awaitingSnapshot = false;
          if (opts.onSnapshot) opts.onSnapshot(d, info, ctl);
        } else if (name === 'reset') {
          ctl.resets += 1;
          ctl.awaitingSnapshot = true;
          if (opts.onReset) opts.onReset(reasonOf(d), ctl);
        } else if (name === 'session_expired') {
          ctl.close();
          if (opts.onExpired) opts.onExpired(ctl);
        } else if (opts.onEvent) opts.onEvent(name, d, e, ctl);
      });
    }
    return ctl;
  }

  // What a refused stream request said (EventSource hides the status): one fetch, aborted at once when it is a stream.
  // Resolves {status, ok, body}; `status` is 0 when the request itself failed.
  async function probe(url, deps) {
    const f = (deps && deps.fetch) || (typeof fetch !== 'undefined' ? fetch : null);
    const AC = (deps && deps.AbortController) || AbortController;
    const ac = new AC();
    try {
      const r = await f(url, { credentials: 'same-origin', headers: { Accept: 'text/event-stream' }, signal: ac.signal });
      if (r.status === 200) return { status: 200, ok: true, body: null };
      let body = null;
      try {
        body = parseObject(await r.text());
      } catch (_) {
        /* no body */
      }
      return { status: r.status, ok: false, body };
    } catch (_) {
      return { status: 0, ok: false, body: null };
    } finally {
      ac.abort();
    }
  }

  return { CONTROL, REASONS, parseObject, reasonOf, open, probe };
});

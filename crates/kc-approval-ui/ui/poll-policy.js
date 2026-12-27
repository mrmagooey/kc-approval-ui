// The polling rhythm of the Tasks page as a small state machine (no DOM, no timers): the interval for a kind of read, and
// the back-off after consecutive failures. Whether the page may poll at all (tab selected, document visible) is the
// caller's decision. It runs in the browser (global KCAPollPolicy) and under `node --test`.
(function (root, factory) {
  const api = factory();
  if (typeof module === 'object' && module.exports) module.exports = api;
  else root.KCAPollPolicy = api;
})(typeof self !== 'undefined' ? self : this, function () {
  'use strict';

  const DEFAULTS = { listMs: 10000, detailMs: 5000, backoffMs: 60000, failures: 3 };

  function create(opts) {
    const o = { ...DEFAULTS, ...(opts || {}) };
    let failed = 0;
    return {
      // 'detail' reads at detailMs, anything else at listMs; after `failures` failures in a row both read at backoffMs.
      interval(kind) {
        if (failed >= o.failures) return o.backoffMs;
        return kind === 'detail' ? o.detailMs : o.listMs;
      },
      // One success clears the count; a failure adds one.
      record(ok) {
        failed = ok ? 0 : failed + 1;
      },
      get paused() {
        return failed >= o.failures;
      },
      reset() {
        failed = 0;
      },
    };
  }

  return { create, DEFAULTS };
});

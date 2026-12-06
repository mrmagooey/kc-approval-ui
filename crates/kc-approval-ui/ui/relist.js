// Pure helpers for re-listing pending approvals after a stream reset: no DOM, so they run in the
// browser (global KCARelist) and under `node --test`.
(function (root, factory) {
  const api = factory();
  if (typeof module === 'object' && module.exports) module.exports = api;
  else root.KCARelist = api;
})(typeof self !== 'undefined' ? self : this, function () {
  'use strict';

  const PAGE_CAP = 20;
  const MIN_DELAY_MS = 1000;
  const MAX_DELAY_MS = 30000;

  // Pages through a list. `fetchPage(cursor)` resolves to {items, next_cursor} or null on failure.
  // Returns null when any page fails, {items, complete: true} at the end of the list, and
  // {items, complete: false} when the page cap is hit first.
  async function listAll(fetchPage, pageCap) {
    const cap = pageCap === undefined ? PAGE_CAP : pageCap;
    const items = [];
    let cursor = null;
    for (let page = 0; page < cap; page++) {
      const r = await fetchPage(cursor);
      if (!r || !Array.isArray(r.items)) return null;
      items.push(...r.items);
      cursor = r.next_cursor;
      if (!cursor) return { items, complete: true };
    }
    return { items, complete: false };
  }

  // What to do with the current card ids given a list. Only an authoritative (complete or
  // snapshot) list may remove cards; an incomplete one only adds and updates.
  function planApply(currentIds, items, authoritative) {
    const pending = items.filter((v) => v && v.status === 'pending');
    const keep = new Set(pending.map((v) => v.id));
    return {
      remove: authoritative ? currentIds.filter((id) => !keep.has(id)) : [],
      upsert: pending,
    };
  }

  function nextDelay(d) {
    return Math.min(d * 2, MAX_DELAY_MS);
  }

  // `list()` resolves like listAll; `apply(items, complete)` applies it; `sleep(ms)` waits.
  // start() retries with backoff until a list succeeds. A newer start() or a cancel() ends an
  // older loop, which then applies nothing.
  function makeRelister(deps) {
    let gen = 0;
    return {
      cancel() {
        gen += 1;
      },
      async start() {
        const mine = ++gen;
        let delay = MIN_DELAY_MS;
        while (mine === gen) {
          const r = await deps.list();
          if (mine !== gen) return false;
          if (r) {
            deps.apply(r.items, r.complete);
            return true;
          }
          await deps.sleep(delay);
          delay = nextDelay(delay);
        }
        return false;
      },
    };
  }

  return { PAGE_CAP, MIN_DELAY_MS, MAX_DELAY_MS, listAll, planApply, nextDelay, makeRelister };
});

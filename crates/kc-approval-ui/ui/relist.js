// Pure helper for applying a list of pending approvals (a `snapshot`, which replaces the list) to the cards a page shows: no DOM,
// so it runs in the browser (global KCARelist) and under `node --test`. A `reset` is followed by a fresh snapshot on the same
// stream, so there is no re-list loop any more: the stream protocol itself is in stream.js.
(function (root, factory) {
  const api = factory();
  if (typeof module === 'object' && module.exports) module.exports = api;
  else root.KCARelist = api;
})(typeof self !== 'undefined' ? self : this, function () {
  'use strict';

  // What to do with the current card ids given a list. Only an authoritative (snapshot) list may remove cards; a list that is
  // not authoritative only adds and updates.
  function planApply(currentIds, items, authoritative) {
    const pending = items.filter((v) => v && v.status === 'pending');
    const keep = new Set(pending.map((v) => v.id));
    return {
      remove: authoritative ? currentIds.filter((id) => !keep.has(id)) : [],
      upsert: pending,
    };
  }

  return { planApply };
});

// Pure formatting and classification of task rows for the Tasks page (no DOM): relative times, the overdue and erased tests.
// It runs in the browser (global KCATasksFormat) and under `node --test`.
(function (root, factory) {
  const api = factory();
  if (typeof module === 'object' && module.exports) module.exports = api;
  else root.KCATasksFormat = api;
})(typeof self !== 'undefined' ? self : this, function () {
  'use strict';

  // The conversation reference core writes into a row when its owner is erased.
  const ERASED_REF = 'erased:principal';

  // A span of whole seconds as "30 s", "5 m", "2 h 5 m" or "3 d 4 h" (the smaller unit is left out when it is zero).
  function span(secs) {
    const s = Math.max(0, Math.floor(secs));
    if (s < 60) return s + ' s';
    const m = Math.floor(s / 60);
    if (m < 60) return m + ' m';
    const h = Math.floor(m / 60);
    if (h < 24) return m % 60 ? h + ' h ' + (m % 60) + ' m' : h + ' h';
    const d = Math.floor(h / 24);
    return h % 24 ? d + ' d ' + (h % 24) + ' h' : d + ' d';
  }

  // "in 2 h 5 m" for a deadline ahead of `nowMs`, "2 h ago" for one behind it; '' for a time that does not parse.
  function relative(iso, nowMs) {
    const t = typeof iso === 'string' ? Date.parse(iso) : NaN;
    if (!Number.isFinite(t) || !Number.isFinite(nowMs)) return '';
    const diff = Math.trunc((t - nowMs) / 1000);
    return diff >= 0 ? 'in ' + span(diff) : span(-diff) + ' ago';
  }

  // How long ago `iso` was ("5 m"); a time in the future (a skewed clock) reads "0 s"; '' for a time that does not parse.
  function age(iso, nowMs) {
    const t = typeof iso === 'string' ? Date.parse(iso) : NaN;
    if (!Number.isFinite(t) || !Number.isFinite(nowMs)) return '';
    return span((nowMs - t) / 1000);
  }

  // A task the coordinator still stores as running whose deadline has passed by the browser's clock. Approximate by design.
  function isOverdue(task, nowMs) {
    if (!task || task.status !== 'running') return false;
    const t = typeof task.deadline_at === 'string' ? Date.parse(task.deadline_at) : NaN;
    return Number.isFinite(t) && t <= nowMs;
  }

  // Keyed on the conversation reference only.
  function isErased(task) {
    return !!task && task.conversation_ref === ERASED_REF;
  }

  return { relative, age, isOverdue, isErased, ERASED_REF };
});

// Pure helpers for the Notices page (no DOM): the clamp for server strings, the date text and the "soon" marker, and the
// capability-name rule the BFF applies. It runs in the browser (global KCANoticesFormat, after sanitize.js) and under
// `node --test`.
(function (root, factory) {
  const san = typeof module === 'object' && module.exports ? require('./sanitize.js') : root.KCASanitize;
  const api = factory(san);
  if (typeof module === 'object' && module.exports) module.exports = api;
  else root.KCANoticesFormat = api;
})(typeof self !== 'undefined' ? self : this, function (SAN) {
  'use strict';

  // The longest text shown for a capability, a channel instance or a conversation reference.
  const CLAMP = 128;
  const SOON_MS = 7 * 24 * 3600 * 1000;
  const ELLIPSIS = '…';

  // The cleaned text, cut at `max` characters with an ellipsis when it is longer. Non-strings are ''.
  function clamp(text, max) {
    const c = SAN.clamp(text, max);
    return c.clipped ? c.text + ELLIPSIS : c.text;
  }

  const pad = (n) => String(n).padStart(2, '0');

  // The local date and time, the UTC value (for the tooltip), and whether the time is ahead of `nowMs` by at most 7 days.
  function formatWhen(iso, nowMs) {
    const t = typeof iso === 'string' ? Date.parse(iso) : NaN;
    if (!Number.isFinite(t)) return { local: '?', utc: '', soon: false };
    const d = new Date(t);
    const local =
      d.getFullYear() + '-' + pad(d.getMonth() + 1) + '-' + pad(d.getDate()) + ' ' + pad(d.getHours()) + ':' + pad(d.getMinutes());
    const utc =
      d.getUTCFullYear() + '-' + pad(d.getUTCMonth() + 1) + '-' + pad(d.getUTCDate()) + ' ' + pad(d.getUTCHours()) + ':' +
      pad(d.getUTCMinutes()) + ':' + pad(d.getUTCSeconds()) + ' UTC';
    const soon = Number.isFinite(nowMs) && t > nowMs && t - nowMs <= SOON_MS;
    return { local, utc, soon };
  }

  // The BFF's rule: ASCII lower-cased, at most 61 bytes, non-empty parts of [a-z0-9] joined by single underscores.
  function validCapability(s) {
    if (typeof s !== 'string') return false;
    const lower = s.replace(/[A-Z]/g, (c) => c.toLowerCase());
    return lower.length <= 61 && /^[a-z0-9]+(?:_[a-z0-9]+)*$/.test(lower);
  }

  return { clamp, formatWhen, validCapability, CLAMP };
});

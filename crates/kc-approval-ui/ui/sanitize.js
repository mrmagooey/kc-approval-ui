// Pure text hygiene for strings that come from the server (no DOM): control characters and the bidirectional override and
// isolate characters become U+FFFD, one for one, before anything is clamped or shown. It runs in the browser (global
// KCASanitize) and under `node --test`. The result is still data: callers set it with textContent, never as markup.
(function (root, factory) {
  const api = factory();
  if (typeof module === 'object' && module.exports) module.exports = api;
  else root.KCASanitize = api;
})(typeof self !== 'undefined' ? self : this, function () {
  'use strict';

  const FFFD = '\uFFFD';
  // The controls (U+0000-U+001F, U+007F, U+0080-U+009F), the bidi embeddings and overrides (U+202A-202E) and the isolates (U+2066-2069).
  const BAD = /[\u0000-\u001F\u007F-\u009F\u202A-\u202E\u2066-\u2069]/g;
  const BAD_KEEP_NEWLINE = /[\u0000-\u0009\u000B-\u001F\u007F-\u009F\u202A-\u202E\u2066-\u2069]/g;

  // Non-strings are '' (a number or an object from a hostile body is never shown through here).
  function clean(s, opts) {
    if (typeof s !== 'string') return '';
    return s.replace(opts && opts.keepNewline ? BAD_KEEP_NEWLINE : BAD, FFFD);
  }

  // The first `n` characters (code points, so a surrogate pair is never split) of the cleaned text, and the cleaned rest.
  function clamp(s, n, opts) {
    const text = clean(s, opts);
    const chars = Array.from(text);
    if (chars.length <= n) return { text, clipped: false, rest: '' };
    return { text: chars.slice(0, n).join(''), clipped: true, rest: chars.slice(n).join('') };
  }

  return { clean, clamp };
});

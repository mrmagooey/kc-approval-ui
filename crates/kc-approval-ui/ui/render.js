// Pure argument rendering helpers: no DOM access, so they run in the browser (global KCARender)
// and under `node --test`. Nothing here produces HTML; callers set the returned strings with
// textContent only.
(function (root, factory) {
  const api = factory();
  if (typeof module === 'object' && module.exports) module.exports = api;
  else root.KCARender = api;
})(typeof self !== 'undefined' ? self : this, function () {
  'use strict';

  // A string value or key longer than this many UTF-8 bytes is collapsed behind "show all".
  const COLLAPSE_BYTES = 4096;
  // Nesting and node-count limits. Beyond them a subtree is replaced by a visible marker and the
  // arguments are reported as not reviewable (Approve stays disabled), never silently cut.
  const MAX_DEPTH = 64;
  const MAX_NODES = 20000;
  const PREVIEW_CHARS = 200;

  // Code point ranges rendered as escapes (hex numbers, so this file holds no invisible
  // characters itself): C0 controls and DEL, C1 controls, soft hyphen, Arabic letter mark,
  // Mongolian vowel separator, 200B-200F (zero width, LRM, RLM), 2028-202E (line and paragraph
  // separators, bidi embeddings and overrides), 2060-2069 (word joiner, invisible operators, bidi
  // isolates), FEFF (BOM), FFF9-FFFB (interlinear annotation), the E0000 tag block, and lone
  // surrogates (in unicode mode a paired surrogate is one code point and does not match).
  const RANGES = [
    [0x0, 0x1f], [0x7f, 0x9f], [0xad, 0xad], [0x61c, 0x61c], [0x180e, 0x180e],
    [0x200b, 0x200f], [0x2028, 0x202e], [0x2060, 0x2069], [0xfeff, 0xfeff],
    [0xfff9, 0xfffb], [0xe0000, 0xe007f], [0xd800, 0xdfff],
  ];
  const cls = (n) => '\\u{' + n.toString(16) + '}';
  const INVISIBLE = new RegExp(
    '[' + RANGES.map(([a, b]) => cls(a) + (a === b ? '' : '-' + cls(b))).join('') + ']',
    'gu',
  );

  function hexEscape(ch) {
    const cp = ch.codePointAt(0);
    const h = cp.toString(16).toUpperCase();
    return cp > 0xffff ? '\\u{' + h + '}' : '\\u' + h.padStart(4, '0');
  }

  // Makes every invisible or control character visible as \uXXXX (\u{XXXXX} above the BMP).
  function escapeInvisible(s) {
    return String(s).replace(INVISIBLE, hexEscape);
  }

  // A JSON-like string literal: backslash and quote are escaped, then invisible characters, so a
  // literal backslash-u in the data is distinguishable from an escape this function made.
  function quote(s) {
    return '"' + escapeInvisible(String(s).replace(/\\/g, '\\\\').replace(/"/g, '\\"')) + '"';
  }

  function utf8Length(s) {
    return new TextEncoder().encode(s).length;
  }

  function strNode(raw) {
    const bytes = utf8Length(raw);
    const text = quote(raw);
    const collapsed = bytes > COLLAPSE_BYTES;
    // The preview has no closing quote: it is visibly incomplete until expanded.
    const preview = collapsed ? quote(raw.slice(0, PREVIEW_CHARS)).slice(0, -1) : null;
    return { t: 'str', text, bytes, collapsed, preview };
  }

  // Builds a render tree. Node kinds: lit (null, boolean, number), str, arr, obj, deep.
  // Returns {tree, collapsed (count of collapsed values), reviewable}.
  function analyze(value) {
    const ctx = { nodes: 0, collapsed: 0, reviewable: true };
    const deep = (why) => {
      ctx.reviewable = false;
      return { t: 'deep', text: '[' + why + ']' };
    };
    const str = (raw) => {
      const n = strNode(raw);
      if (n.collapsed) ctx.collapsed += 1;
      return n;
    };
    // Iterative, so a hostile document cannot overflow the stack.
    const root = { v: value, out: null };
    const stack = [{ v: value, depth: 0, set: (n) => (root.out = n) }];
    while (stack.length) {
      const { v, depth, set } = stack.pop();
      ctx.nodes += 1;
      if (ctx.nodes > MAX_NODES) {
        set(deep('too many values to display'));
        continue;
      }
      if (v === null || typeof v === 'boolean') {
        set({ t: 'lit', text: String(v) });
      } else if (typeof v === 'number') {
        set({ t: 'lit', text: Number.isFinite(v) ? String(v) : 'null' });
      } else if (typeof v === 'string') {
        set(str(v));
      } else if (Array.isArray(v)) {
        if (depth >= MAX_DEPTH) {
          set(deep('nested too deeply to display'));
          continue;
        }
        const node = { t: 'arr', items: new Array(v.length) };
        set(node);
        for (let i = v.length - 1; i >= 0; i--) {
          stack.push({ v: v[i], depth: depth + 1, set: (n) => (node.items[i] = n) });
        }
      } else if (typeof v === 'object') {
        if (depth >= MAX_DEPTH) {
          set(deep('nested too deeply to display'));
          continue;
        }
        const keys = Object.keys(v);
        const node = { t: 'obj', entries: keys.map((k) => ({ key: str(k), value: null })) };
        set(node);
        for (let i = keys.length - 1; i >= 0; i--) {
          stack.push({ v: v[keys[i]], depth: depth + 1, set: (n) => (node.entries[i].value = n) });
        }
      } else {
        set(deep('unsupported value'));
      }
    }
    return { tree: root.out, collapsed: ctx.collapsed, reviewable: ctx.reviewable };
  }

  return {
    COLLAPSE_BYTES,
    MAX_DEPTH,
    MAX_NODES,
    escapeInvisible,
    quote,
    utf8Length,
    analyze,
  };
});

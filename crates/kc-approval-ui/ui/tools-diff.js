// Pure model of the Tools page: the semantic diff of two manifests, the sensitive-field listing, draft parsing with the
// refusals the editor needs (invalid JSON, duplicate keys, numbers that would not survive JSON.stringify), and the
// advisory image and name checks. No DOM: runs in the browser (global KCAToolsDiff) and under `node --test`.
// Every string returned here is still data: callers pass it through KCARender.escapeInvisible and set it as text only.
(function (root, factory) {
  const render = typeof module === 'object' && module.exports ? require('./render.js') : root.KCARender;
  const api = factory(render);
  if (typeof module === 'object' && module.exports) module.exports = api;
  else root.KCAToolsDiff = api;
})(typeof self !== 'undefined' ? self : this, function (render) {
  'use strict';

  const NAME_RE = /^[a-z0-9_]{1,64}$/;
  // Members whose change is listed with old and new values in the confirmation (spec 5.6), in this order.
  const SENSITIVE = ['image', 'credentials', 'exec', 'requires_approval', 'volumes', 'run_as', 'user_services', 'uses', 'background', 'identity_claims'];
  // Core serves these two with a default, so absent and false are the same manifest.
  const DEFAULTED_BOOL = new Set(['requires_approval', 'parallel_safe']);
  // The same pattern core enforces on an image reference.
  const PINNED_RE = /^[^\s]+@sha256:[a-f0-9]{64}$/;
  const RESERVED_RE = /^kubeclaw(?:$|[_-])/;
  const NOT_SET = '(not set)';
  const NOT_SET_APPROVAL = '(not set: defaults to false, calls are not held for approval)';
  const PIN_NOTE = 'This does not look like a digest-pinned image (name@sha256:<64 hex>). kubeclaw will refuse it if it is not.';

  const SKELETON = {
    name: '',
    image: '',
    description: '',
    args_json_schema: { type: 'object', properties: {} },
    credentials: [],
    timeout_seconds: 60,
    needs_workspace: false,
  };

  const has = (o, k) => Object.prototype.hasOwnProperty.call(o, k);
  const isObj = (v) => v !== null && typeof v === 'object' && !Array.isArray(v);

  function sorted(v) {
    if (Array.isArray(v)) return v.map(sorted);
    if (v !== null && typeof v === 'object') return Object.fromEntries(Object.keys(v).sort().map((k) => [k, sorted(v[k])]));
    return v;
  }
  const canonicalJson = (v) => JSON.stringify(sorted(v));
  const prettyJson = (v) => JSON.stringify(sorted(v), null, 2);
  const skeletonText = () => prettyJson(SKELETON);

  const imageLooksPinned = (s) => typeof s === 'string' && PINNED_RE.test(s);

  function imageSummary(image) {
    const s = typeof image === 'string' ? image : String(image);
    if (!imageLooksPinned(s)) return { pinned: false, repo: s, digest12: null };
    const at = s.lastIndexOf('@sha256:');
    return { pinned: true, repo: s.slice(0, at), digest12: s.slice(at + 8, at + 20) };
  }

  function nameAdvice(name) {
    const s = typeof name === 'string' ? name : String(name);
    const notes = [];
    if (!NAME_RE.test(s)) notes.push('A tool name is 1 to 64 characters from a-z, 0-9 and _ (kubeclaw will refuse any other).');
    if (RESERVED_RE.test(s)) notes.push('Names starting with kubeclaw are reserved (kubeclaw will refuse this one).');
    return notes;
  }

  // serde_json accepts 127 levels of nesting (its default recursion limit is 128); the BFF wraps the manifest in a
  // {manifest: ...} envelope, which takes one, so a draft may nest 126 levels. Deeper drafts are refused here.
  const MAX_DEPTH = 126;

  // Walks the wire-faithful tree iteratively: nesting beyond MAX_DEPTH, the first duplicate member name and the first
  // number lexeme that would not survive JSON.parse and JSON.stringify (non-finite, or an integer beyond +-(2^53 - 1)).
  // A fractional lexeme that loses precision (1.00000000000000000001) is NOT refused: it parses to the same f64 the BFF
  // and core store, so the diff shows exactly what is saved. That relies on the save path sending JSON.stringify of the
  // parsed manifest, never the raw draft text.
  function scanRaw(tree) {
    let dup = null;
    let bad = null;
    const todo = [tree];
    const depth = new Map([[tree, 1]]);
    while (todo.length) {
      const n = todo.pop();
      if (n.k === 'obj' || n.k === 'arr') {
        const d = depth.get(n);
        if (d > MAX_DEPTH) return { deep: true, dup: null, bad: null };
        for (const c of n.k === 'obj' ? n.entries.map((e) => e.value) : n.items) depth.set(c, d + 1);
        depth.delete(n);
      }
      if (n.k === 'obj') {
        const seen = new Set();
        for (const e of n.entries) {
          if (seen.has(e.key) && dup === null) dup = e.key;
          seen.add(e.key);
          todo.push(e.value);
        }
      } else if (n.k === 'arr') {
        for (let i = n.items.length - 1; i >= 0; i--) todo.push(n.items[i]);
      } else if (n.k === 'num' && bad === null) {
        const x = Number(n.lex);
        if (!Number.isFinite(x) || (/^-?\d+$/.test(n.lex) && Math.abs(Number(BigInt(n.lex))) > Number.MAX_SAFE_INTEGER)) bad = n.lex;
      }
    }
    return { deep: false, dup, bad };
  }

  function parseDraft(text, mode) {
    let manifest;
    try {
      manifest = JSON.parse(text);
    } catch (e) {
      return { ok: false, error: 'Not valid JSON: ' + (e && e.message ? e.message : String(e)) };
    }
    if (!isObj(manifest)) return { ok: false, error: 'The manifest must be a JSON object.' };
    const { deep, dup, bad } = scanRaw(render.rawParse(text));
    if (deep) return { ok: false, error: 'Too deeply nested (max ' + MAX_DEPTH + ' levels)' };
    if (dup !== null) return { ok: false, error: 'Duplicate key "' + dup + '". Remove one.' };
    if (bad !== null) return { ok: false, error: 'Number out of range: ' + bad };
    if (typeof manifest.name !== 'string') return { ok: false, error: 'The manifest needs a "name" (a string).' };
    if (mode.kind === 'edit' && manifest.name !== mode.name) {
      return { ok: false, error: "A tool's name cannot be changed here. Use New tool to create one under another name." };
    }
    const notes = [];
    if (mode.kind === 'create') {
      notes.push(...nameAdvice(manifest.name));
      if (has(manifest, 'image') && !imageLooksPinned(manifest.image)) notes.push(PIN_NOTE);
    }
    return { ok: true, manifest, notes };
  }

  function diffManifests(oldManifest, newManifest) {
    const sensitive = [];
    const other = [];
    if (oldManifest === null) {
      for (const f of SENSITIVE) {
        if (has(newManifest, f)) sensitive.push({ field: f, old: NOT_SET, new: canonicalJson(newManifest[f]) });
        else if (f === 'requires_approval') sensitive.push({ field: f, old: NOT_SET, new: NOT_SET_APPROVAL });
      }
      for (const f of Object.keys(newManifest).sort()) {
        if (!SENSITIVE.includes(f)) other.push({ field: f, change: 'added' });
      }
      return { sensitive, other, changed: true };
    }
    const val = (m, f) => (has(m, f) ? m[f] : DEFAULTED_BOOL.has(f) ? false : undefined);
    const show = (v) => (v === undefined ? NOT_SET : canonicalJson(v));
    const fields = [...new Set([...Object.keys(oldManifest), ...Object.keys(newManifest), ...DEFAULTED_BOOL])];
    for (const f of SENSITIVE) {
      const a = val(oldManifest, f);
      const b = val(newManifest, f);
      if (show(a) !== show(b)) sensitive.push({ field: f, old: show(a), new: show(b) });
    }
    for (const f of fields.sort()) {
      if (SENSITIVE.includes(f)) continue;
      const a = val(oldManifest, f);
      const b = val(newManifest, f);
      if (show(a) === show(b)) continue;
      other.push({ field: f, change: a === undefined ? 'added' : b === undefined ? 'removed' : 'changed' });
    }
    return { sensitive, other, changed: sensitive.length > 0 || other.length > 0 };
  }

  return {
    NAME_RE,
    SENSITIVE,
    SKELETON,
    skeletonText,
    imageLooksPinned,
    PIN_NOTE,
    imageSummary,
    nameAdvice,
    canonicalJson,
    prettyJson,
    parseDraft,
    diffManifests,
  };
});

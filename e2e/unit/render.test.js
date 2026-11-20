const test = require('node:test');
const assert = require('node:assert/strict');
const R = require('../../crates/kc-approval-ui/ui/render.js');

const esc = R.escapeInvisible;
const c = (...cps) => String.fromCodePoint(...cps);

test('C0 controls and DEL are escaped, printable ASCII is not', () => {
  for (let cp = 0; cp <= 0x1f; cp++) {
    assert.equal(esc(String.fromCharCode(cp)), '\\u' + cp.toString(16).toUpperCase().padStart(4, '0'));
  }
  assert.equal(esc('\x7f'), '\\u007F');
  assert.equal(esc('a b~'), 'a b~');
  assert.equal(esc('\n'), '\\u000A');
});

test('C1 controls are escaped', () => {
  for (let cp = 0x80; cp <= 0x9f; cp++) {
    assert.equal(esc(String.fromCharCode(cp)), '\\u' + cp.toString(16).toUpperCase().padStart(4, '0'));
  }
  assert.equal(esc(c(0xa0)), c(0xa0), 'no-break space is visible enough and left alone');
});

test('zero width and directional marks U+200B-U+200F', () => {
  for (let cp = 0x200b; cp <= 0x200f; cp++) {
    assert.equal(esc(String.fromCharCode(cp)), '\\u' + cp.toString(16).toUpperCase());
  }
});

test('bidi embeddings and overrides U+202A-U+202E', () => {
  for (let cp = 0x202a; cp <= 0x202e; cp++) {
    assert.equal(esc(String.fromCharCode(cp)), '\\u' + cp.toString(16).toUpperCase());
  }
  assert.equal(esc('abc' + c(0x202e) + 'def'), 'abc\\u202Edef');
});

test('U+2060-U+2069, U+FEFF, U+061C', () => {
  for (let cp = 0x2060; cp <= 0x2069; cp++) {
    assert.equal(esc(String.fromCharCode(cp)), '\\u' + cp.toString(16).toUpperCase());
  }
  assert.equal(esc(c(0xfeff)), '\\uFEFF');
  assert.equal(esc(c(0x61c)), '\\u061C');
});

test('range edges: neighbours outside the ranges are untouched', () => {
  for (const cp of [0x20, 0x7e, 0xa0, 0x200a, 0x2010, 0x2029 + 6, 0x205f, 0x206a, 0xfeff - 1, 0x061b, 0x061d]) {
    assert.equal(esc(String.fromCharCode(cp)), String.fromCharCode(cp), cp.toString(16));
  }
});

test('extra invisible format characters and line separators', () => {
  assert.equal(esc(c(0xad)), '\\u00AD');
  assert.equal(esc(c(0x2028, 0x2029)), '\\u2028\\u2029');
  assert.equal(esc(c(0xfff9, 0xfffa, 0xfffb)), '\\uFFF9\\uFFFA\\uFFFB');
  assert.equal(esc('\u{e0041}'), '\\u{E0041}');
});

test('lone surrogates are escaped, valid pairs are kept', () => {
  assert.equal(esc('\ud800'), '\\uD800');
  assert.equal(esc('\udfff'), '\\uDFFF');
  assert.equal(esc('a\ud83dz'), 'a\\uD83Dz');
  assert.equal(esc('\u{1F600}'), '\u{1F600}');
});

test('the output of escapeInvisible contains no invisible characters', () => {
  let all = '';
  for (let cp = 0; cp < 0x3000; cp++) all += String.fromCharCode(cp);
  const out = esc(all);
  assert.equal(esc(out).length, out.length, 'idempotent apart from backslashes');
  for (const cp of [0, 0x1f, 0x7f, 0x9f, 0x200b, 0x200f, 0x202a, 0x202e, 0x2060, 0x2069, 0xfeff, 0x61c]) {
    assert.ok(!out.includes(c(cp)), cp.toString(16));
  }
});

test('quote escapes backslash and quote, so a literal \\u is not mistaken for an escape', () => {
  assert.equal(R.quote('a"b'), '"a\\"b"');
  assert.equal(R.quote('\\u202E'), '"\\\\u202E"');
  assert.equal(R.quote(c(0x202e)), '"\\u202E"');
});

test('utf8Length counts bytes, not characters', () => {
  assert.equal(R.utf8Length('abc'), 3);
  assert.equal(R.utf8Length(c(0xe9)), 2);
  assert.equal(R.utf8Length(c(0x20ac)), 3);
  assert.equal(R.utf8Length('\u{1F600}'), 4);
});

test('4 KiB boundary: exactly 4096 bytes is shown, 4097 is collapsed', () => {
  const at = R.analyze('a'.repeat(4096));
  assert.equal(at.collapsed, 0);
  assert.equal(at.tree.collapsed, false);
  const over = R.analyze('a'.repeat(4097));
  assert.equal(over.collapsed, 1);
  assert.equal(over.tree.collapsed, true);
  assert.equal(over.tree.bytes, 4097);
  assert.ok(over.tree.preview.length < 300);
  assert.ok(!over.tree.preview.endsWith('"'), 'a preview is visibly unterminated');
  assert.equal(over.tree.text.length, 4097 + 2, 'the full text is kept for expansion');
});

test('the boundary is in bytes: 2049 two-byte characters collapse, 2048 do not', () => {
  assert.equal(R.analyze(c(0xe9).repeat(2048)).collapsed, 0);
  assert.equal(R.analyze(c(0xe9).repeat(2049)).collapsed, 1);
});

test('the byte count is of the raw value, not of the escaped text', () => {
  // 1000 bidi marks are 3000 bytes raw but 6000 characters escaped.
  const r = R.analyze(c(0x202e).repeat(1000));
  assert.equal(r.collapsed, 0);
});

test('nested objects and arrays keep structure and order', () => {
  const r = R.analyze({ a: [1, 'x', { b: null, c: true }], d: {} });
  assert.equal(r.tree.t, 'obj');
  assert.deepEqual(r.tree.entries.map((e) => e.key.text), ['"a"', '"d"']);
  const arr = r.tree.entries[0].value;
  assert.equal(arr.t, 'arr');
  assert.deepEqual(arr.items.map((n) => n.t), ['lit', 'str', 'obj']);
  assert.deepEqual(arr.items[2].entries.map((e) => e.value.text), ['null', 'true']);
  assert.equal(r.tree.entries[1].value.t, 'obj');
  assert.deepEqual(r.tree.entries[1].value.entries, []);
  assert.ok(r.reviewable);
});

test('keys are escaped too', () => {
  const r = R.analyze({ ['k' + c(0x202e) + 'ey\n']: 'v' });
  assert.equal(r.tree.entries[0].key.text, '"k\\u202Eey\\u000A"');
});

test('a huge key is collapsed and counted', () => {
  const r = R.analyze({ ['k'.repeat(5000)]: 1 });
  assert.equal(r.collapsed, 1);
  assert.equal(r.tree.entries[0].key.collapsed, true);
});

test('collapsed values anywhere are all counted', () => {
  const big = 'x'.repeat(5000);
  const r = R.analyze({ a: [big, { b: big }], c: big });
  assert.equal(r.collapsed, 3);
});

test('numbers, booleans, null and top-level scalars', () => {
  assert.equal(R.analyze(1.5).tree.text, '1.5');
  assert.equal(R.analyze(null).tree.text, 'null');
  assert.equal(R.analyze(false).tree.text, 'false');
  assert.equal(R.analyze('hi').tree.text, '"hi"');
});

test('hostile text is returned as plain strings, never markup-aware', () => {
  const r = R.analyze({ x: '</script><img src=x onerror=alert(1)>' });
  assert.equal(r.tree.entries[0].value.text, '"</script><img src=x onerror=alert(1)>"');
});

test('very deep nesting does not overflow the stack and is not reviewable', () => {
  let v = 'leaf';
  for (let i = 0; i < 100000; i++) v = [v];
  const r = R.analyze(v);
  assert.equal(r.reviewable, false);
  let n = r.tree;
  let depth = 0;
  while (n.t === 'arr') {
    n = n.items[0];
    depth++;
  }
  assert.equal(n.t, 'deep');
  assert.equal(depth, R.MAX_DEPTH);
});

test('too many values are replaced by a visible marker and not reviewable', () => {
  const r = R.analyze(new Array(R.MAX_NODES + 10).fill(1));
  assert.equal(r.reviewable, false);
  assert.ok(r.tree.items.some((n) => n.t === 'deep'));
});

test('__proto__ as a key is an ordinary key', () => {
  const r = R.analyze(JSON.parse('{"__proto__": 1}'));
  assert.equal(r.tree.entries[0].key.text, '"__proto__"');
});

'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const S = require('../../crates/kc-approval-ui/ui/sanitize.js');

const F = '\uFFFD';
const hex = (n) => String.fromCharCode(n);

test('every control below U+0020 is replaced one for one, the line feed only without keepNewline', () => {
  for (let c = 0; c <= 0x1f; c++) {
    assert.equal(S.clean('a' + hex(c) + 'b'), 'a' + F + 'b', 'U+' + c.toString(16));
    const kept = S.clean('a' + hex(c) + 'b', { keepNewline: true });
    assert.equal(kept, c === 0x0a ? 'a\n' + 'b' : 'a' + F + 'b', 'keepNewline U+' + c.toString(16));
  }
});

test('DEL and every control from U+0080 to U+009F are replaced', () => {
  assert.equal(S.clean(hex(0x7f)), F);
  for (let c = 0x80; c <= 0x9f; c++) assert.equal(S.clean('x' + hex(c)), 'x' + F, 'U+' + c.toString(16));
});

test('each bidi override, embedding and isolate character is replaced', () => {
  for (const c of [0x202a, 0x202b, 0x202c, 0x202d, 0x202e, 0x2066, 0x2067, 0x2068, 0x2069]) {
    assert.equal(S.clean('a' + hex(c) + 'b'), 'a' + F + 'b', 'U+' + c.toString(16));
    assert.equal(S.clean('a' + hex(c) + 'b', { keepNewline: true }), 'a' + F + 'b');
  }
  assert.equal(S.clean(hex(0x202e).repeat(3)), F + F + F);
});

test('ordinary text, combining marks, emoji and a right-to-left letter are untouched', () => {
  for (const s of ['plain text', 'e\u0301 combining', 'emoji \u{1F600}\u{1F468}\u200D\u{1F469}', '\u05D0\u05D1 \u0627\u0644', 'tab-free ~ and \u00A0 nbsp', '']) {
    assert.equal(S.clean(s), s);
  }
});

test('a non-string is the empty string', () => {
  for (const v of [undefined, null, 5, {}, [], true, () => 1]) {
    assert.equal(S.clean(v), '');
    assert.deepEqual(S.clamp(v, 5), { text: '', clipped: false, rest: '' });
  }
});

test('clamp cleans first and counts code points', () => {
  assert.deepEqual(S.clamp('abcdef', 3), { text: 'abc', clipped: true, rest: 'def' });
  assert.deepEqual(S.clamp('abc', 3), { text: 'abc', clipped: false, rest: '' });
  assert.deepEqual(S.clamp('a\u0007bcd', 2), { text: 'a' + F, clipped: true, rest: 'bcd' });
  assert.deepEqual(S.clamp('ab\u202Ecd', 4), { text: 'ab' + F + 'c', clipped: true, rest: 'd' });
});

test('clamp never splits a surrogate pair', () => {
  const s = '\u{1F600}'.repeat(5);
  const r = S.clamp(s, 2);
  assert.equal(r.text, '\u{1F600}\u{1F600}');
  assert.equal(r.rest, '\u{1F600}'.repeat(3));
  assert.equal(r.clipped, true);
  assert.equal(S.clamp(s, 5).clipped, false);
});

test('clamp passes keepNewline through and the rest is sanitised too', () => {
  const r = S.clamp('ab\ncd\u0001ef', 3, { keepNewline: true });
  assert.deepEqual(r, { text: 'ab\n', clipped: true, rest: 'cd' + F + 'ef' });
  assert.equal(S.clamp('ab\ncd', 5).text, 'ab' + F + 'cd');
});

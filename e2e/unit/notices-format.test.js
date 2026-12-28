'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const N = require('../../crates/kc-approval-ui/ui/notices-format.js');

const NOW = Date.parse('2026-12-28T12:00:00Z');
const at = (secs) => new Date(NOW + secs * 1000).toISOString();
const H = 3600;

test('clamp_cuts_at_128_with_an_ellipsis_and_sanitises', () => {
  assert.equal(N.CLAMP, 128);
  assert.equal(N.clamp('<img src=x onerror=alert(1)>', 128), '<img src=x onerror=alert(1)>');
  assert.equal(N.clamp('a‮b', 128), 'a�b');
  assert.equal(N.clamp('a⁦b\u0007c', 128), 'a�b�c');
  assert.equal(N.clamp('x'.repeat(128), 128), 'x'.repeat(128));
  assert.equal(N.clamp('x'.repeat(129), 128), 'x'.repeat(128) + '…');
  assert.equal(N.clamp('x'.repeat(10000), 128), 'x'.repeat(128) + '…');
  // a surrogate pair is one character and is never split
  assert.equal(N.clamp('\u{1F600}'.repeat(129), 128), '\u{1F600}'.repeat(128) + '…');
  for (const v of [undefined, null, 7, {}, [], true]) assert.equal(N.clamp(v, 128), '');
  assert.equal(N.clamp('', 128), '');
});

test('formatWhen_marks_soon_within_seven_days', () => {
  assert.equal(N.formatWhen(at(6 * 24 * H + 23 * H), NOW).soon, true);
  assert.equal(N.formatWhen(at(7 * 24 * H), NOW).soon, true);
  assert.equal(N.formatWhen(at(7 * 24 * H + H), NOW).soon, false);
  assert.equal(N.formatWhen(at(1), NOW).soon, true);
  assert.equal(N.formatWhen(at(0), NOW).soon, false);
  assert.equal(N.formatWhen(at(-H), NOW).soon, false);
  const w = N.formatWhen('2027-03-01T10:00:00.000Z', NOW);
  assert.equal(w.utc, '2027-03-01 10:00:00 UTC');
  assert.match(w.local, /^\d{4}-\d{2}-\d{2} \d{2}:\d{2}$/);
  for (const bad of [undefined, null, 7, 'soon', '', {}]) {
    assert.deepEqual(N.formatWhen(bad, NOW), { local: '?', utc: '', soon: false });
  }
  assert.equal(N.formatWhen(at(H), NaN).soon, false);
});

test('validCapability_matches_the_bff_rule', () => {
  for (const ok of ['scanner', 'Scanner', 'a_b2', 'all', '9', 'a'.repeat(61), 'A_B']) assert.equal(N.validCapability(ok), true, ok);
  const bad = ['', '__x', 'x__y', '_x', 'x_', 'a'.repeat(62), 'x.y', 'x%2fy', 'x/y', 'café', 'scannerK', 'K', 'a b', 'a\n', 'a-b'];
  for (const b of bad) assert.equal(N.validCapability(b), false, JSON.stringify(b));
  for (const v of [undefined, null, 5, {}]) assert.equal(N.validCapability(v), false);
});

test('the_three_server_strings_use_the_same_clamp', () => {
  const row = { capability: 'c'.repeat(61), channel_instance: 'i'.repeat(300), conversation_ref: 'r‮'.repeat(200) };
  for (const k of Object.keys(row)) {
    const out = N.clamp(row[k], N.CLAMP);
    assert.ok(Array.from(out).length <= N.CLAMP + 1, k);
    assert.ok(!/[‪-‮⁦-⁩]/.test(out), k);
  }
  assert.equal(N.clamp(row.capability, N.CLAMP), row.capability);
  assert.ok(N.clamp(row.channel_instance, N.CLAMP).endsWith('…'));
  assert.ok(N.clamp(row.conversation_ref, N.CLAMP).endsWith('…'));
});

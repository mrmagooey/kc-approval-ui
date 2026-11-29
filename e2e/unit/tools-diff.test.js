'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const D = require('../../crates/kc-approval-ui/ui/tools-diff.js');
const R = require('../../crates/kc-approval-ui/ui/render.js');

const H64 = 'a'.repeat(64);
const PIN = 'registry.local/team/img@sha256:' + H64;
const base = () => ({
  name: 't', image: PIN, description: 'd', args_json_schema: { type: 'object', properties: {} }, credentials: [],
  timeout_seconds: 60, needs_workspace: false, requires_approval: false, parallel_safe: false,
  uses: { capabilities: [], llm: false }, resources: {},
});
const diff = (a, b) => D.diffManifests(a, b);

test('diff_ignores_member_order_and_whitespace_but_not_array_order', () => {
  const a = { ...base(), exec: { b: 1, a: { y: 1, x: 2 } }, credentials: ['a', 'b'] };
  const b = JSON.parse(JSON.stringify({ credentials: ['a', 'b'], exec: { a: { x: 2, y: 1 }, b: 1 }, ...base() }));
  b.credentials = ['a', 'b'];
  b.exec = { a: { x: 2, y: 1 }, b: 1 };
  assert.equal(diff(a, b).changed, false);
  const c = { ...a, credentials: ['b', 'a'] };
  const d = diff(a, c);
  assert.equal(d.changed, true);
  assert.deepEqual(d.sensitive, [{ field: 'credentials', old: '["a","b"]', new: '["b","a"]' }]);
});

test('each_sensitive_field_changed_alone_lists_old_and_new_canonical_json', () => {
  const cases = {
    image: ['registry.local/x@sha256:' + 'b'.repeat(64)],
    credentials: [['k']],
    exec: [{ command: ['a'] }, { command: ['b'] }],
    requires_approval: [true],
    volumes: [[{ class: 'a', mode: 'ro' }], [{ class: 'a', mode: 'rw' }]],
    run_as: [{ user: 1 }],
    user_services: [['s']],
    uses: [{ capabilities: ['c'], llm: false }],
    background: [{ a: 1 }],
    identity_claims: [['x']],
  };
  for (const [field, vals] of Object.entries(cases)) {
    const a = base();
    const b = base();
    if (vals.length === 2) {
      a[field] = vals[0];
      b[field] = vals[1];
    } else b[field] = vals[0];
    const d = diff(a, b);
    assert.equal(d.changed, true, field);
    assert.deepEqual(d.other, [], field);
    assert.equal(d.sensitive.length, 1, field);
    assert.equal(d.sensitive[0].field, field);
    assert.equal(d.sensitive[0].new, D.canonicalJson(b[field]), field);
    assert.equal(d.sensitive[0].old, field in a ? D.canonicalJson(a[field]) : '(not set)', field);
  }
  // nested changes
  const a = { ...base(), exec: { a: { b: 1 } }, volumes: [{ c: 'x' }] };
  const b = { ...a, exec: { a: { b: 2 } }, uses: { capabilities: ['x'], llm: true } };
  const d = diff(a, b);
  assert.deepEqual(d.sensitive.map((s) => s.field), ['exec', 'uses']);
  assert.equal(d.sensitive[0].old, '{"a":{"b":1}}');
  assert.equal(d.sensitive[0].new, '{"a":{"b":2}}');
});

test('sensitive entries come in SENSITIVE order', () => {
  const a = base();
  const b = { ...base(), identity_claims: ['x'], image: 'registry.local/y@sha256:' + H64, credentials: ['c'] };
  assert.deepEqual(diff(a, b).sensitive.map((s) => s.field), ['image', 'credentials', 'identity_claims']);
});

test('other_fields_are_listed_by_name_and_kind_without_values', () => {
  const a = base();
  const b = base();
  b.description = 'e';
  b.args_json_schema = { type: 'object' };
  b.timeout_seconds = 61;
  b.needs_workspace = true;
  b.resources = { cpu: '1' };
  b.scratch_mib = 5;
  b.shm_mib = 6;
  b.parallel_safe = true;
  b.zzz_unknown = 1;
  delete b.credentials;
  const d = diff(a, b);
  assert.deepEqual(d.other, [
    { field: 'args_json_schema', change: 'changed' },
    { field: 'description', change: 'changed' },
    { field: 'needs_workspace', change: 'changed' },
    { field: 'parallel_safe', change: 'changed' },
    { field: 'resources', change: 'changed' },
    { field: 'scratch_mib', change: 'added' },
    { field: 'shm_mib', change: 'added' },
    { field: 'timeout_seconds', change: 'changed' },
    { field: 'zzz_unknown', change: 'added' },
  ]);
  const fields = d.other.map((o) => o.field);
  assert.deepEqual(fields, [...fields].sort());
  assert.ok(!('old' in d.other[0]) && !('new' in d.other[0]));
  // credentials is sensitive: removed
  assert.deepEqual(d.sensitive, [{ field: 'credentials', old: '[]', new: '(not set)' }]);
  const r = diff({ ...base(), scratch_mib: 5 }, base());
  assert.deepEqual(r.other, [{ field: 'scratch_mib', change: 'removed' }]);
});

test('absent_and_false_are_equal_for_requires_approval_and_parallel_safe', () => {
  const a = base();
  const b = base();
  delete b.requires_approval;
  delete b.parallel_safe;
  assert.equal(diff(a, b).changed, false);
  assert.equal(diff(b, a).changed, false);
  assert.equal(diff(b, b).changed, false);
  const c = { ...b, requires_approval: true };
  assert.deepEqual(diff(b, c).sensitive, [{ field: 'requires_approval', old: 'false', new: 'true' }]);
  assert.deepEqual(diff(c, b).sensitive, [{ field: 'requires_approval', old: 'true', new: 'false' }]);
  const e = diff(b, { ...b, parallel_safe: true });
  assert.deepEqual(e.other, [{ field: 'parallel_safe', change: 'changed' }]);
});

test('no_change_reports_changed_false', () => {
  const d = diff(base(), base());
  assert.deepEqual(d, { sensitive: [], other: [], changed: false });
});

test('create_lists_every_set_sensitive_field_and_always_requires_approval', () => {
  const m = { ...base(), exec: { a: 1 }, volumes: [1], requires_approval: true };
  const d = diff(null, m);
  assert.equal(d.changed, true);
  assert.deepEqual(d.sensitive.map((s) => s.field), ['image', 'credentials', 'exec', 'requires_approval', 'volumes', 'uses']);
  for (const s of d.sensitive) {
    assert.equal(s.old, '(not set)');
    assert.equal(s.new, D.canonicalJson(m[s.field]));
  }
  const fields = d.other.map((o) => o.field);
  assert.ok(d.other.every((o) => o.change === 'added'));
  assert.ok(fields.includes('name') && fields.includes('description') && fields.includes('resources'));
  assert.ok(!fields.includes('image'));
  assert.deepEqual(fields, [...fields].sort());

  const s = diff(null, JSON.parse(D.skeletonText()));
  assert.ok(s.sensitive.some((x) => x.field === 'requires_approval' && x.new === '(not set: defaults to false, calls are not held for approval)'));
  assert.deepEqual(s.sensitive.map((x) => x.field), ['image', 'credentials', 'requires_approval']);
  assert.ok(s.other.some((o) => o.field === 'name' && o.change === 'added'));
});

test('image_looks_pinned_table', () => {
  for (const ok of ['repo@sha256:' + H64, 'registry.local:5000/team/img@sha256:' + H64, 'ghcr.io/o/i:tag@sha256:' + H64]) {
    assert.equal(D.imageLooksPinned(ok), true, ok);
  }
  for (const bad of ['repo:tag', 'repo@sha256:' + 'a'.repeat(63), 'repo@sha256:' + 'a'.repeat(65), 'repo@sha256:' + 'A'.repeat(64),
    're po@sha256:' + H64, ' repo@sha256:' + H64, 'repo@sha256:' + H64 + ' ', 'repo@sha256:' + H64 + '\n', 'repo@sha256: ' + H64,
    '@sha256:' + H64, 'repo@sha256:' + H64 + 'x', '', 'repo@sha256:' + 'g'.repeat(64)]) {
    assert.equal(D.imageLooksPinned(bad), false, JSON.stringify(bad));
  }
});

test('image_summary_pinned_unpinned_and_non_string', () => {
  assert.deepEqual(D.imageSummary('ghcr.io/o/i:tag@sha256:' + 'abcdef0123456789'.repeat(4)), {
    pinned: true, repo: 'ghcr.io/o/i:tag', digest12: 'abcdef012345',
  });
  assert.deepEqual(D.imageSummary('repo:tag'), { pinned: false, repo: 'repo:tag', digest12: null });
  assert.deepEqual(D.imageSummary(42), { pinned: false, repo: '42', digest12: null });
  assert.deepEqual(D.imageSummary(null), { pinned: false, repo: 'null', digest12: null });
});

test('name_advice_pattern_64_bound_and_reserved_prefixes', () => {
  assert.deepEqual(D.nameAdvice('good_name1'), []);
  assert.deepEqual(D.nameAdvice('a'.repeat(64)), []);
  assert.equal(D.nameAdvice('a'.repeat(65)).length, 1);
  assert.equal(D.nameAdvice('').length, 1);
  assert.equal(D.nameAdvice('Upper').length, 1);
  assert.equal(D.nameAdvice('a-b').length, 1);
  assert.equal(D.nameAdvice('kubeclaw').length, 1);
  assert.equal(D.nameAdvice('kubeclaw_x').length, 1);
  assert.equal(D.nameAdvice('kubeclaw-x').length, 2); // bad pattern and reserved
  assert.deepEqual(D.nameAdvice('kubeclawx'), []);
  assert.ok(D.NAME_RE.test('a_1') && !D.NAME_RE.test('a\n'));
});

test('canonical_json_sorts_keys_at_every_level_and_pretty_json_uses_two_spaces', () => {
  const v = { b: [{ z: 1, a: 2 }], a: { y: null, x: 'q' } };
  assert.equal(D.canonicalJson(v), '{"a":{"x":"q","y":null},"b":[{"a":2,"z":1}]}');
  assert.equal(D.prettyJson(v), '{\n  "a": {\n    "x": "q",\n    "y": null\n  },\n  "b": [\n    {\n      "a": 2,\n      "z": 1\n    }\n  ]\n}');
});

test('display_goes_through_escape_invisible', () => {
  const s = R.escapeInvisible(D.canonicalJson({ 'a‮': '\u0000' }));
  assert.ok(!/[\u0000-\u001f‮]/.test(s));
});

test('parse_draft_refuses_invalid_non_object_duplicate_nameless_and_renamed', () => {
  const edit = { kind: 'edit', name: 't' };
  const create = { kind: 'create' };
  const r1 = D.parseDraft('{', edit);
  assert.equal(r1.ok, false);
  assert.match(r1.error, /^Not valid JSON: .+/);
  for (const t of ['[]', '1', 'null', '"x"', 'true']) {
    assert.deepEqual(D.parseDraft(t, edit), { ok: false, error: 'The manifest must be a JSON object.' }, t);
  }
  assert.deepEqual(D.parseDraft('{"name":"t","a":1,"a":2}', edit), { ok: false, error: 'Duplicate key "a". Remove one.' });
  assert.deepEqual(D.parseDraft('{"name":"t","a":{"b":{"c":1,"c":2}}}', edit), { ok: false, error: 'Duplicate key "c". Remove one.' });
  assert.deepEqual(D.parseDraft('{"name":"t","a":[{"k":1},{"q":1,"q":1}]}', create), { ok: false, error: 'Duplicate key "q". Remove one.' });
  assert.deepEqual(D.parseDraft('{"a":1}', edit), { ok: false, error: 'The manifest needs a "name" (a string).' });
  assert.deepEqual(D.parseDraft('{"name":5}', create), { ok: false, error: 'The manifest needs a "name" (a string).' });
  assert.deepEqual(D.parseDraft('{"name":"u"}', edit), {
    ok: false, error: "A tool's name cannot be changed here. Use New tool to create one under another name.",
  });
  const ok = D.parseDraft('{"name":"t","x":1}', edit);
  assert.equal(ok.ok, true);
  assert.deepEqual(ok.manifest, { name: 't', x: 1 });
  assert.deepEqual(ok.notes, []);
  assert.equal(D.parseDraft('{"name":"anything at all"}', create).ok, true);
});

test('parse_draft_refuses_numbers_that_do_not_round_trip', () => {
  const m = { kind: 'create' };
  for (const lex of ['1e400', '9007199254740993', '-9007199254740993']) {
    assert.deepEqual(D.parseDraft('{"name":"t","n":' + lex + '}', m), { ok: false, error: 'Number out of range: ' + lex }, lex);
  }
  assert.deepEqual(D.parseDraft('{"name":"t","a":[{"n":1e400}]}', m), { ok: false, error: 'Number out of range: 1e400' });
  for (const lex of ['9007199254740991', '1.5', '1e3', '0', '-0', '0.1', '1E2']) {
    assert.equal(D.parseDraft('{"name":"t","n":' + lex + '}', m).ok, true, lex);
  }
});

test('parse_draft_create_notes', () => {
  const m = { kind: 'create' };
  const pin = D.parseDraft(JSON.stringify({ name: 'good', image: PIN }), m);
  assert.deepEqual(pin.notes, []);
  const bad = D.parseDraft(JSON.stringify({ name: 'Bad-Name', image: 'repo:tag' }), m);
  assert.deepEqual(bad.notes, [...D.nameAdvice('Bad-Name'), 'This does not look like a digest-pinned image (name@sha256:<64 hex>). kubeclaw will refuse it if it is not.']);
  assert.equal(D.parseDraft('{"name":"kubeclaw_x"}', m).notes.length, 1);
  assert.deepEqual(D.parseDraft(JSON.stringify({ name: 't', image: 'repo:tag' }), { kind: 'edit', name: 't' }).notes, []);
});

test('skeleton_has_the_seven_required_members', () => {
  assert.deepEqual(D.SKELETON, {
    name: '', image: '', description: '', args_json_schema: { type: 'object', properties: {} }, credentials: [],
    timeout_seconds: 60, needs_workspace: false,
  });
  assert.deepEqual(JSON.parse(D.skeletonText()), D.SKELETON);
  assert.deepEqual(D.SENSITIVE, ['image', 'credentials', 'exec', 'requires_approval', 'volumes', 'run_as', 'user_services', 'uses', 'background', 'identity_claims']);
});

test('parse_draft_bounds_nesting_depth', () => {
  const m = { kind: 'create' };
  const nest = (levels) => '{"name":"t","a":' + '['.repeat(levels - 1) + ']'.repeat(levels - 1) + '}'; // root object is level 1
  assert.equal(D.parseDraft(nest(126), m).ok, true);
  assert.deepEqual(D.parseDraft(nest(127), m), { ok: false, error: 'Too deeply nested (max 126 levels)' });
  const huge = '{"name":"t","a":' + '['.repeat(200000) + ']'.repeat(200000) + '}';
  assert.deepEqual(D.parseDraft(huge, m), { ok: false, error: 'Too deeply nested (max 126 levels)' });
});

test('parse_draft_keeps_fractional_precision_loss_as_the_stored_double', () => {
  const r = D.parseDraft('{"name":"t","n":1.00000000000000000001}', { kind: 'create' });
  assert.equal(r.ok, true);
  assert.equal(r.manifest.n, 1);
  assert.equal(JSON.stringify(r.manifest), '{"name":"t","n":1}');
});

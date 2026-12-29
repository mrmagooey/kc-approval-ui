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
  assert.equal(esc(c(0xa0)), '\\u00A0', 'no-break space is escaped too');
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
  for (const cp of [0x20, 0x7e, 0xa1, 0x2010, 0x2030, 0x205e, 0x206a, 0xfeff - 1, 0x061b, 0x061d]) {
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

test('visually blank characters are escaped', () => {
  const cps = [0x34f, 0x115f, 0x1160, 0x17b4, 0x17b5, 0x202f, 0x205f, 0x2800, 0x3000, 0x3164, 0xffa0];
  for (let cp = 0x2000; cp <= 0x200a; cp++) cps.push(cp);
  for (let cp = 0xfe00; cp <= 0xfe0f; cp++) cps.push(cp);
  for (const cp of cps) {
    assert.equal(esc(c(cp)), '\\u' + cp.toString(16).toUpperCase().padStart(4, '0'), cp.toString(16));
  }
  for (const cp of [0x34e, 0x350, 0x115e, 0x1161, 0x17b3, 0x17b6, 0x2801, 0x3001, 0x3163, 0x3165, 0xfe10, 0xff9f, 0xffa1]) {
    assert.equal(esc(c(cp)), c(cp), cp.toString(16));
  }
});

// ---- wire-faithful parsing ----------------------------------------------------------------
const lex = (text) => R.analyzeRaw(R.rawParse(text)).tree;

test('number lexemes are kept verbatim', () => {
  for (const n of ['9007199254740993', '18446744073709551615', '1e999', '1.0', '-0', '1E+2', '-1.50e-3', '0']) {
    assert.equal(lex(n).text, n);
  }
  const t = lex('[9007199254740993, 1.10, -0, 1E+2]');
  assert.deepEqual(t.items.map((x) => x.text), ['9007199254740993', '1.10', '-0', '1E+2']);
});

test('members keep wire order and duplicates', () => {
  const t = lex('{"2":"a","1":"b","2":"c"}');
  assert.deepEqual(t.entries.map((e) => e.key.text + e.value.text), ['"2""a"', '"1""b"', '"2""c"']);
});

test('strings are decoded then escaped', () => {
  const t = lex('{"k\\u202e":"a\\u202eb\\n\\"q\\\\"}');
  assert.equal(t.entries[0].key.text, '"k\\u202E"');
  assert.equal(t.entries[0].value.text, '"a\\u202Eb\\u000A\\"q\\\\"');
  assert.equal(lex('"\\ud83d\\ude00"').text, '"' + c(0x1f600) + '"');
  assert.equal(lex('"\\ud800"').text, '"\\uD800"');
});

test('literals, empty containers and whitespace', () => {
  const t = lex(' \n{ "a" : [ ] , "b" : { } , "c" : [true,false,null] } ');
  assert.equal(t.entries[0].value.t, 'arr');
  assert.deepEqual(t.entries[2].value.items.map((x) => x.text), ['true', 'false', 'null']);
});

test('the depth and node limits and gating still apply to parsed text', () => {
  const d = 100000;
  const r = R.analyzeRaw(R.rawParse('['.repeat(d) + '1' + ']'.repeat(d)));
  assert.equal(r.reviewable, false);
  const many = R.analyzeRaw(R.rawParse('[' + new Array(R.MAX_NODES + 10).fill('1').join(',') + ']'));
  assert.equal(many.reviewable, false);
  const big = R.analyzeRaw(R.rawParse(JSON.stringify({ a: 'x'.repeat(5000) })));
  assert.equal(big.collapsed, 1);
});

test('malformed JSON is refused', () => {
  for (const bad of ['', '{', '[1,]', '{"a":1,}', '{"a" 1}', '{a:1}', '01', '1.', '.5', '+1', '"abc', '"a\\x"', 'nul', '[1] x', '{"a":1}}', '"\u0001"'.replace('\\u0001', String.fromCharCode(1)), "'a'", '[1 2]', 'NaN', '-']) {
    assert.throws(() => R.rawParse(bad), SyntaxError, JSON.stringify(bad));
  }
});

test('parseApproval separates metadata from wire-faithful arguments', () => {
  const text = '{"id":"x","status":"pending","arguments_sha256":"ab","arguments":{"n":9007199254740993,"f":1.10}}';
  const r = R.parseApproval(text);
  assert.ok(r.ok);
  assert.equal(r.meta.status, 'pending');
  assert.equal(r.meta.arguments, undefined);
  assert.deepEqual(r.args.tree.entries.map((e) => e.value.text), ['9007199254740993', '1.10']);
});

test('parseApproval: no arguments, duplicate arguments, malformed, non-object', () => {
  assert.equal(R.parseApproval('{"status":"approved"}').args, null);
  assert.equal(R.parseApproval('{"arguments":1,"arguments":2}').ok, false);
  assert.equal(R.parseApproval('{"arguments":').ok, false);
  assert.equal(R.parseApproval('[1]').ok, false);
  assert.equal(R.parseApproval('').ok, false);
});

test('a nested "arguments" key is not mistaken for the top-level one', () => {
  const r = R.parseApproval('{"x":{"arguments":1},"arguments":2}');
  assert.equal(r.args.tree.text, '2');
});

test('parseApproval refuses any duplicate top-level member', () => {
  assert.equal(R.parseApproval('{"status":"pending","status":"approved"}').ok, false);
  assert.equal(R.parseApproval('{"arguments_sha256":"a","arguments_sha256":"b","arguments":1}').ok, false);
  assert.equal(R.parseApproval('{"a":{"x":1,"x":2},"arguments":{"y":1,"y":2}}').ok, true, 'nested duplicates are shown, not refused');
});

test('mergeView: absent keeps the held value, explicit null and strings replace it', () => {
  const held = { id: 'a', rationale: 'first', tool: 't' };
  assert.equal(R.mergeView(held, { id: 'a', tool: 't2' }).rationale, 'first');
  assert.equal(R.mergeView(held, { id: 'a', tool: 't2' }).tool, 't2');
  assert.equal(R.mergeView(held, { rationale: null }).rationale, null);
  assert.equal(R.mergeView(held, { rationale: 'second' }).rationale, 'second');
  assert.equal(held.rationale, 'first', 'the held object is not mutated');
  assert.deepEqual(R.mergeView({ a: 1 }, undefined), { a: 1 });
});

test('rationaleOf: only a non-empty string counts', () => {
  assert.equal(R.rationaleOf({ rationale: 'why' }), 'why');
  for (const v of [{}, { rationale: null }, { rationale: '' }, { rationale: '  \t ' }, { rationale: 5 }, { rationale: {} }, null, undefined]) {
    assert.equal(R.rationaleOf(v), null);
  }
});

test('mergeView does not let a __proto__ member change the prototype', () => {
  const out = R.mergeView({ a: 1 }, JSON.parse('{"__proto__": {"x": 1}}'));
  assert.equal(Object.getPrototypeOf(out), Object.prototype);
  assert.equal(out.x, undefined);
});

test('clip counts code points, never splits a pair, and marks a clip', () => {
  const e = '\u{1F600}';
  assert.equal(R.clip(e.repeat(500), 500), e.repeat(500));
  assert.equal(R.clip(e.repeat(501), 500), e.repeat(500) + '\u2026');
  assert.equal(R.clip('a'.repeat(80), 80), 'a'.repeat(80));
  assert.equal(R.clip('a'.repeat(81), 80), 'a'.repeat(80) + '\u2026');
  assert.equal(/[\ud800-\udbff](?![\udc00-\udfff])|(?<![\ud800-\udbff])[\udc00-\udfff]/.test(R.clip(e.repeat(600), 500)), false);
});

test('sourceText labels an agent source with its profile, escaped', () => {
  assert.equal(R.sourceText({ kind: 'agent', profile: 'researcher' }), 'subagent researcher');
  assert.equal(R.sourceText({ kind: 'agent', profile: 'a\u202Eb' }), 'subagent a\\u202Eb');
});

test('sourceText labels an agent source without a profile', () => {
  assert.equal(R.sourceText({ kind: 'agent' }), 'subagent');
  assert.equal(R.sourceText({ kind: 'agent', profile: '' }), 'subagent');
});

test('sourceText lists the files passed to a subagent', () => {
  const f = (name, mime) => ({ name, mime: mime || 'text/plain', size: 1 });
  assert.equal(R.sourceText({ kind: 'agent', profile: 'p', attachments: [f('a.txt')] }), 'subagent p with 1 file: a.txt');
  assert.equal(R.sourceText({ kind: 'agent', profile: 'p', attachments: [f('a.txt'), f(null, 'image/png')] }), 'subagent p with 2 files: a.txt, image/png');
});

test('sourceText without attachments is unchanged', () => {
  assert.equal(R.sourceText({ kind: 'agent', profile: 'p' }), 'subagent p');
  assert.equal(R.sourceText({ kind: 'agent', profile: 'p', attachments: [] }), 'subagent p');
});

test('sourceText shows at most three file names then an ellipsis', () => {
  const l = ['a', 'b', 'c', 'd', 'e'].map((n) => ({ name: n, mime: 'x/y', size: 1 }));
  assert.equal(R.sourceText({ kind: 'agent', profile: 'p', attachments: l }), 'subagent p with 5 files: a, b, c, \u2026');
  assert.equal(R.sourceText({ kind: 'agent', profile: 'p', attachments: l.slice(0, 3) }), 'subagent p with 3 files: a, b, c');
});

test('sourceText escapes invisible characters in file names', () => {
  const out = R.sourceText({ kind: 'agent', profile: 'p', attachments: [{ name: 'a\u202Eb\u200B.txt', mime: 'x/y', size: 1 }] });
  assert.equal(out, 'subagent p with 1 file: a\\u202Eb\\u200B.txt');
});

test('sourceText ignores a malformed attachments value', () => {
  for (const bad of ['x.txt', 5, {}, null, [null, 3, 'x']]) {
    assert.equal(R.sourceText({ kind: 'agent', profile: 'p', attachments: bad }), 'subagent p');
  }
});

test('sourceText names the calling capability of a gateway source', () => {
  assert.equal(R.sourceText({ kind: 'gateway', capability: 'ga', caller: 'capability:gb' }), 'capability ga, called by capability:gb');
  assert.equal(R.sourceText({ kind: 'gateway', capability: 'ga' }), 'capability ga, called by another capability');
  assert.equal(R.sourceText({ kind: 'gateway', capability: 'ga', caller: 'capability:g‮b' }), 'capability ga, called by capability:g\\u202Eb');
  assert.equal(R.sourceText({ kind: 'gateway' }), 'capability, called by another capability');
});

test('sourceText keeps the capability, registry and generic fallbacks', () => {
  assert.equal(R.sourceText({ kind: 'capability', capability: 'rag' }), 'capability rag');
  assert.equal(R.sourceText({ kind: 'registry' }), 'registry tool');
  assert.equal(R.sourceText({ kind: 'future\u200Bkind' }), 'future\\u200Bkind');
  assert.equal(R.sourceText({ kind: 'capability' }), 'capability');
  assert.equal(R.sourceText({ kind: 'capability', capability: 'files' }), 'capability files');
  assert.equal(R.sourceText({}), 'unknown');
  assert.equal(R.sourceText(null), 'unknown');
});

test('sourceText bounds the attachments it scans', () => {
  const big = Array.from({ length: 5000 }, () => ({ name: 'x', mime: 'a/b', size: 1 }));
  assert.equal(R.sourceText({ kind: 'agent', profile: 'p', attachments: big }), 'subagent p with 1000 files: x, x, x, \u2026');
  // Non-objects before the cap do not count, and the first three labels still come from the objects.
  const mixed = [null, 1, 'z', { name: 'a' }, { name: 'b' }, { name: 'c' }, { name: 'd' }];
  assert.equal(R.sourceText({ kind: 'agent', profile: 'p', attachments: mixed }), 'subagent p with 4 files: a, b, c, \u2026');
});

test('an attachment with no string name and no string mime is labelled file', () => {
  const att = [{ size: 1 }, { name: 5, mime: null }, { name: '', mime: '' }];
  assert.equal(R.sourceText({ kind: 'agent', profile: 'p', attachments: att }), 'subagent p with 3 files: file, file, file');
});

test('runText labels an approval asked inside a subagent run, escaped', () => {
  const run = (mode) => ({ agent_run: { id: 'r1', profile: 'researcher', mode } });
  assert.equal(R.runText(run('background')), 'inside subagent run researcher (background)');
  assert.equal(R.runText(run('foreground')), 'inside subagent run researcher (foreground)');
  assert.equal(R.runText({ agent_run: { profile: 'a‮b', mode: 'back​ground' } }), 'inside subagent run a\\u202Eb (back\\u200Bground)');
});

test('runText names a direct tool call as one, not as a subagent run', () => {
  const call = (parked) => ({ parked, agent_run: { id: 'x', profile: 'kubeclaw-tool-call', mode: 'background' } });
  assert.equal(R.runText(call(true)), 'a direct tool call through the API; the call is waiting for this decision');
  assert.equal(R.runText(call(false)), 'a direct tool call through the API');
  // Only the exact reserved name: a profile that merely resembles it is an ordinary run.
  assert.equal(R.runText({ agent_run: { profile: 'kubeclaw_tool_call', mode: 'background' } }), 'inside subagent run kubeclaw_tool_call (background)');
});

test('isDirectToolCall is true only for the exact reserved profile', () => {
  assert.equal(R.isDirectToolCall({ agent_run: { profile: 'kubeclaw-tool-call', mode: 'background' } }), true);
  for (const view of [null, {}, { agent_run: null }, { agent_run: 'kubeclaw-tool-call' }, { agent_run: { profile: 'general' } }, { agent_run: { profile: 'kubeclaw_tool_call' } }]) {
    assert.equal(R.isDirectToolCall(view), false, JSON.stringify(view));
  }
});

test('apiKeyText names the key that asked, with an id prefix, escaped, or nothing', () => {
  const view = (api_key) => ({ agent_run: { id: 'r', profile: 'kubeclaw-tool-call', mode: 'background', api_key } });
  assert.equal(R.apiKeyText(view({ id: '0f1e2d3c-4b5a-6978-8796-a5b4c3d2e1f0', name: 'ci-pipeline' })), 'ci-pipeline (key 0f1e2d3c)');
  assert.equal(R.apiKeyText(view({ id: '0f1e2d3c-4b5a', name: 'a\u202Eb' })), 'a\\u202Eb (key 0f1e2d3c)');
  assert.equal(R.apiKeyText(view({ id: '0f1e2d3c-4b5a' })), 'unnamed (key 0f1e2d3c)');
  assert.equal(R.apiKeyText(view({ name: 'n' })), 'n');
  for (const none of [undefined, null, 'ci', 7, {}, { id: 5, name: [] }]) assert.equal(R.apiKeyText(view(none)), '', JSON.stringify(none));
  for (const v of [null, {}, { agent_run: null }, { agent_run: 'x' }]) assert.equal(R.apiKeyText(v), '');
});

test('runText says a parked request is waiting for the decision', () => {
  const v = { agent_run: { id: 'r1', profile: 'p', mode: 'background' }, parked: true };
  assert.equal(R.runText(v), 'inside subagent run p (background); the run is waiting for this decision');
  assert.equal(R.runText({ ...v, parked: false }), 'inside subagent run p (background)');
});

test('runText is empty without a run and tolerates malformed values', () => {
  for (const v of [{}, null, undefined, { agent_run: null }, { agent_run: 'x' }, { parked: true }]) assert.equal(R.runText(v), '');
  assert.equal(R.runText({ agent_run: {} }), 'inside subagent run');
});

test('resolutionText labels known resolutions and escapes unknown ones', () => {
  assert.equal(R.resolutionText('channel'), 'decided in the channel');
  assert.equal(R.resolutionText('api'), 'decided in the approval UI');
  assert.equal(R.resolutionText('admin'), 'decided by an operator');
  assert.equal(R.resolutionText('timeout'), 'expired');
  assert.equal(R.resolutionText('turn_cancelled'), 'cancelled');
  assert.equal(R.resolutionText('delegate'), 'decided by someone acting for you');
  assert.equal(R.resolutionText('record_failed'), 'by record_failed');
  assert.equal(R.resolutionText('a‮b'), 'by a\\u202Eb');
  assert.equal(R.resolutionText('toString'), 'by toString');
  for (const v of [null, undefined, '', 5, {}]) assert.equal(R.resolutionText(v), '');
});

test('deepLinkId accepts only #approval=<[A-Za-z0-9_-]{1,128}>', () => {
  assert.equal(R.deepLinkId('#approval=abc-123_X'), 'abc-123_X');
  assert.equal(R.deepLinkId('#approval=' + 'a'.repeat(128)), 'a'.repeat(128));
  for (const v of ['', '#', '#approval=', '#approval=' + 'a'.repeat(129), '#approval=a b', '#approval=a/b', '#approval=a&b=c',
    '#approval=a%20b', '#approval=<x>', '#other=abc', 'approval=abc', '#approval=abc\n', null, undefined, 5]) {
    assert.equal(R.deepLinkId(v), null, String(v));
  }
});

const UUID = '0123abcd-4567-89ab-cdef-0123456789ab';

test('activityLinkId accepts #activity and #turn=<uuid> only', () => {
  assert.deepEqual(R.activityLinkId('#activity'), { view: 'list' });
  assert.deepEqual(R.activityLinkId('#turn=' + UUID), { view: 'turn', id: UUID });
  assert.deepEqual(R.activityLinkId('#turn=' + UUID.toUpperCase()), { view: 'turn', id: UUID });
  for (const v of ['', '#', '#turn=', '#turn=' + UUID.slice(1), '#turn=' + UUID + '0', '#turn=' + UUID + 'x', '#turn=' + UUID + '&x=1',
    '#activity=1', '#activity#turn=' + UUID, '#approval=x', '#Activity', 'activity', '#activity\n', '#turn=' + UUID + '\n', null, undefined, 5, {}]) {
    assert.equal(R.activityLinkId(v), null, JSON.stringify(v));
  }
});

test('toolsLinkId table', () => {
  assert.deepEqual(R.toolsLinkId('#tools'), { view: 'list' });
  assert.deepEqual(R.toolsLinkId('#tool=a'), { view: 'tool', name: 'a' });
  assert.deepEqual(R.toolsLinkId('#tool=x_1'), { view: 'tool', name: 'x_1' });
  assert.deepEqual(R.toolsLinkId('#tool=' + 'a'.repeat(64)), { view: 'tool', name: 'a'.repeat(64) });
  for (const v of ['#tool=', '#tool=A', '#tool=a-b', '#tool=' + 'a'.repeat(65), '#tools ', '#tools#tools', '#tool=a#tool=b', '#tool=a\n',
    '#tools=1', 'tools', '', '#', '#Tools', null, undefined, 5, {}]) {
    assert.equal(R.toolsLinkId(v), null, JSON.stringify(v));
  }
});

test('analyzeText builds the wire-faithful tree and never uses JSON.parse for display', () => {
  const ok = R.analyzeText('{"a":1,"a":2,"b":["x",null]}');
  assert.equal(ok.ok, true);
  assert.equal(ok.analysis.tree.t, 'obj');
  assert.deepEqual(ok.analysis.tree.entries.map((e) => e.key.text), ['"a"', '"a"', '"b"']);
  assert.equal(ok.analysis.tree.entries[1].value.text, '2');
  assert.equal(ok.analysis.reviewable, true);
  const big = R.analyzeText(JSON.stringify({ s: 'x'.repeat(5 * 1024) }));
  assert.equal(big.ok, true);
  assert.equal(big.analysis.collapsed, 1);
  for (const bad of ['{', '', 'nope', '{"a":1,}']) assert.equal(R.analyzeText(bad).ok, false, bad);
  assert.equal(R.analyzeText(5).ok, false);
});

test('login.js and render.js agree on the deep link regex', () => {
  const fs = require('node:fs');
  const path = require('node:path');
  const dir = path.join(__dirname, '../../crates/kc-approval-ui/ui');
  const lit = (file) => {
    const src = fs.readFileSync(path.join(dir, file), 'utf8');
    const found = src.match(/\/\^#\(\?:approval=[^\n]*\$\//g) || [];
    return found;
  };
  const inLogin = lit('login.js');
  assert.equal(inLogin.length, 1, 'login.js has exactly one combined literal');
  const src = inLogin[0];
  const re = new RegExp(src.slice(1, -1));
  // render.js builds the same set from two literals: the approval one and the activity one.
  const rsrc = fs.readFileSync(path.join(dir, 'render.js'), 'utf8');
  assert.ok(rsrc.includes('/^#approval=([A-Za-z0-9_-]{1,128})$/'));
  assert.ok(rsrc.includes('/^#turn=([0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12})$/'));
  assert.ok(rsrc.includes("hash === '#activity'"));
  assert.ok(src.includes('approval=[A-Za-z0-9_-]{1,128}') && src.includes('|activity|turn=') && src.includes('{8}-') && src.includes('{12}'));
  assert.ok(src.includes('|tools|tool=[a-z0-9_]{1,64}|tasks|task=') && src.includes('|delegated|notices)$'));
  assert.ok(rsrc.includes("hash === '#delegated'") && rsrc.includes("hash === '#notices'"));
  assert.ok(rsrc.includes("hash === '#tools'") && rsrc.includes('/^#tool=([a-z0-9_]{1,64})$/'));
  const corpus = [
    '#approval=abc-123_X', '#approval=' + 'a'.repeat(128), '#approval=' + 'a'.repeat(129), '#approval=', '#approval=a/b', '#approval=a b',
    '#approval=abc\n', '#other=abc', '', '#', '#activity', '#Activity', '#activity\n', '#activity#activity', '#activity=1', '#activity ',
    '#turn=' + UUID, '#turn=' + UUID.toUpperCase(), '#turn=' + UUID.slice(1), '#turn=' + UUID + '0', '#turn=' + UUID + 'x',
    '#turn=' + UUID + '&x=1', '#turn=' + UUID + '\n', '#turn=' + UUID + '#turn=' + UUID, '#turn=', '#turn=' + UUID.replace(/-/g, ''),
    '#activity#turn=' + UUID, '#approval=x#activity', 'activity', 'turn=' + UUID,
    '#tools', '#tool=a', '#tool=x_1', '#tool=' + 'a'.repeat(64), '#tool=', '#tool=A', '#tool=a-b', '#tool=' + 'a'.repeat(65), '#tools ',
    '#tools#tools', '#tool=a#tool=b', '#tool=a\n', '#tools=1', 'tools',
    '#delegated', '#Delegated', '#delegated ', '#delegated\n', '#delegated#delegated', '#delegated=1', 'delegated', '#delegate',
    '#notices', '#Notices', '#notices ', '#notices\n', '#notices#notices', '#notices=1', 'notices', '#notice',
    '#tasks', '#tasks ', '#tasks\n', '#Tasks', '#tasks#tasks', '#task=' + UUID, '#task=' + UUID.toUpperCase(), '#task=' + UUID + '0', '#task=', '#task=../x',
    '#task=' + UUID + '\n', '#task=' + UUID.replace(/-/g, ''), 'tasks', 'task=' + UUID,
  ];
  // The Tasks routes live in tasks-merge.js; the sign-in keeps only the two plain forms (no filter query).
  const TQ = require('../../crates/kc-approval-ui/ui/tasks-merge.js').query;
  const tasksLink = (v) => {
    const p = TQ.parseFragment(v);
    return p !== null && (v === '#tasks' || (p.view === 'task' && p.id !== null));
  };
  for (const v of corpus) {
    assert.equal(
      re.test(v),
      R.deepLinkId(v) !== null || R.activityLinkId(v) !== null || R.toolsLinkId(v) !== null || R.delegatedLink(v) || R.noticesLink(v) || tasksLink(v),
      JSON.stringify(v),
    );
  }
});

test('startedByText_present_absent_odd', () => {
  assert.equal(R.startedByText({ started_via: 'capability:echo' }), 'capability echo');
  assert.equal(R.startedByText({ started_via: 'capability:e‮cho' }), 'capability e\\u202Echo');
  assert.equal(R.startedByText({ started_via: 'api' }), 'api');
  assert.equal(R.startedByText({ started_via: 'a​b' }), 'a\\u200Bb');
  for (const v of [null, undefined, {}, { started_via: null }, { started_via: {} }, { started_via: 7 }, { started_via: '' }, { started_via: 'capability:' }]) {
    assert.equal(R.startedByText(v), '');
  }
});

test('parentTaskText_present_absent_hostile', () => {
  assert.equal(R.parentTaskText({ parent_task: { id: 't1', external_id: 'job-9' } }), 'job-9');
  assert.equal(R.parentTaskText({ parent_task: { id: 't1', external_id: '<img src=x onerror=1>' } }), '<img src=x onerror=1>');
  assert.equal(R.parentTaskText({ parent_task: { external_id: 'a‮b' } }), 'a\\u202Eb');
  for (const v of [null, {}, { parent_task: null }, { parent_task: 'x' }, { parent_task: {} }, { parent_task: { external_id: 5 } }, { parent_task: { external_id: '' } }]) {
    assert.equal(R.parentTaskText(v), '');
  }
});

test('startedByHistoryText', () => {
  assert.equal(R.startedByHistoryText({ started_via: 'capability:echo' }), 'started by capability echo');
  assert.equal(R.startedByHistoryText({ started_via: 'capability:e​cho' }), 'started by capability e\\u200Bcho');
  assert.equal(R.startedByHistoryText({ started_via: 'api' }), '');
  assert.equal(R.startedByHistoryText({ started_via: null }), '');
  assert.equal(R.startedByHistoryText({}), '');
  assert.equal(R.startedByHistoryText(null), '');
});

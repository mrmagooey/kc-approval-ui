const test = require('node:test');
const assert = require('node:assert/strict');
const F = require('../../crates/kc-approval-ui/ui/activity-feed.js');

const T0 = 1_000_000;
let n = 0;
const E = (o) => ({ id: 'e' + ++n, kind: 'tool', station: 'network', from: 'core', label: 'x', tool: 'x', startedAt: T0, endedAt: T0 + 10, status: 'ok', ...o });
const rm = (entry, board = { model: 'm1', runs: {} }, now = T0 + 120000, row = {}) => F.rowModel({ entry, times: 1, tookMs: 10, ...row }, board, now);
const text = (entry, board, now) => rm(entry, board, now).text;

test('folds_plain_neighbours_with_same_station_and_from', () => {
  const rows = F.foldRows([E({ endedAt: T0 + 5 }), E({ endedAt: T0 + 5 }), E({ station: 'shell' }), E({ station: 'shell', from: 'agents' })]);
  assert.deepEqual(rows.map((r) => [r.entry.station, r.entry.from, r.times]), [['shell', 'agents', 1], ['shell', 'core', 1], ['network', 'core', 2]]);
});

test('status_mark_detail_link_or_task_stops_folding', () => {
  const stops = [{ status: 'err' }, { mark: 'done' }, { detail: { rationale: 'r' } }, { approvalId: 'ap-1' }, { kind: 'task', status: 'ok' }, { detailDropped: true }];
  for (const s of stops) {
    const rows = F.foldRows([E(), E(s), E()]);
    assert.equal(rows.length, 3, JSON.stringify(s));
  }
  // a detail with only empty fields is not detail
  assert.equal(F.foldRows([E(), E({ detail: { argumentsJson: '' } })]).length, 1);
});

test('apart_keeps_runs_separate', () => {
  const es = [E({ agentId: 'r1' }), E({ agentId: 'r2' }), E({ agentId: 'r2' })];
  assert.equal(F.foldRows(es).length, 1);
  const apart = F.foldRows(es, 16, true);
  assert.deepEqual(apart.map((r) => [r.entry.agentId, r.times]), [['r2', 2], ['r1', 1]]);
});

test('running_entries_are_held_past_the_end_up_to_half_and_plus_n', () => {
  // 3 old running tools at shell, then 8 newer finished entries alternating stations (no folding), max 4
  const es = [];
  for (let i = 0; i < 5; i++) es.push(E({ status: 'run', endedAt: undefined, station: 'files', label: 'r' + i }));
  for (let i = 0; i < 6; i++) es.push(E({ station: i % 2 ? 'shell' : 'network' }));
  const rows = F.foldRows(es, 4);
  assert.equal(rows.length, 4);
  assert.deepEqual(rows.map((r) => !!r.isHeld), [false, false, true, true]);
  assert.equal(rows[2].times, 1);
  assert.equal(rows[3].times, 4); // 2 held rows, the rest of the 5 running ones folded into the last
  assert.equal(F.rowModel(rows[3], { runs: {} }, T0).text.endsWith(' +3'), true);
});

test('max_and_newest_first', () => {
  const es = [];
  for (let i = 0; i < 30; i++) es.push(E({ station: i % 2 ? 'shell' : 'network', label: 'e' + i, tool: 'e' + i }));
  const rows = F.foldRows(es);
  assert.equal(rows.length, 16);
  assert.equal(rows[0].entry.label, 'e29');
  assert.equal(rows[15].entry.label, 'e14');
  assert.equal(F.foldRows(es, 5).length, 5);
  assert.deepEqual(F.foldRows([]), []);
});

test('sum_of_durations', () => {
  const rows = F.foldRows([E({ endedAt: T0 + 100 }), E({ endedAt: T0 + 250 }), E({ startedAt: T0 + 5, endedAt: T0 + 5 })]);
  assert.equal(rows.length, 1);
  assert.equal(rows[0].times, 3);
  assert.equal(rows[0].tookMs, 350);
  assert.equal(F.rowModel(rows[0], { runs: {} }, T0).duration, '350 ms');
  assert.equal(F.rowModel(rows[0], { runs: {} }, T0).text, 'Network: x +2');
});

test('row_text_per_entry_kind', () => {
  const board = { model: 'm1', runs: { R1: { profile: 'reviewer', mode: 'background', status: 'completed' } } };
  const t = (e, now) => text(E(e), board, now);
  assert.equal(t({ kind: 'turn', id: 'turn', station: 'you', label: 'Message' }), 'You: Message');
  assert.equal(t({ kind: 'turn', id: 'turn', station: 'you', label: 'Scheduled turn' }), 'You: Scheduled turn');
  assert.equal(t({ kind: 'turn', id: 'turn', station: 'you', label: 'Task result' }), 'You: Task result');
  assert.equal(t({ kind: 'turn', id: 'turn', station: 'you', label: 'Subagent run' }), 'You: Subagent run');
  assert.equal(t({ kind: 'model', station: 'model', tokens: { in: 12, out: null } }), 'Model: m1  in 12 out n/a');
  assert.equal(t({ kind: 'model', station: 'model', status: 'run', endedAt: undefined }), 'Model: m1  in n/a out n/a');
  assert.equal(t({ tool: 'http_get', status: 'run', endedAt: undefined }), 'Network: http_get ...');
  assert.equal(t({ tool: 'http_get' }), 'Network: http_get');
  assert.equal(t({ tool: 'http_get', status: 'err', code: 'timeout' }), 'Network: http_get failed (timeout)');
  assert.equal(t({ tool: 'x', status: 'err', code: null }), 'Network: x failed');
  assert.equal(t({ tool: 'x', station: 'shell', status: 'block', refusedBy: 'guard' }), 'Shell: x refused by guard');
  assert.equal(t({ tool: 'x', station: 'shell', status: 'block', refusedBy: 'policy' }), 'Shell: x refused by policy');
  assert.equal(t({ tool: 'x', station: 'shell', status: 'block', refusedBy: 'approval' }), 'Shell: x refused by approval');
  assert.equal(t({ tool: 'x', station: 'shell', status: 'block', refusedBy: null }), 'Shell: x refused');
  assert.equal(t({ tool: 'x', station: 'shell', status: 'block', refusedBy: 'weird' }), 'Shell: x refused');
  assert.equal(t({ tool: 'x', label: 'x (no result recorded)', noResult: true }), 'Network: x (no result recorded)');
  assert.equal(t({ kind: 'approval', station: 'you', status: 'wait', tool: 'files__delete', endedAt: undefined }), 'You: waiting for approval: files__delete');
  assert.equal(t({ kind: 'approval', station: 'you', status: 'ok', tool: 'files__delete', state: 'approved' }), 'You: approval approved: files__delete');
  assert.equal(t({ kind: 'approval', station: 'you', status: 'block', tool: 'a', state: 'denied' }), 'You: approval denied: a');
  assert.equal(t({ kind: 'approval', station: 'you', status: 'block', tool: 'a' }), 'You: approval closed: a');
  assert.equal(t({ kind: 'run', id: 'r:R1', station: 'agents', label: 'reviewer (background)' }), 'Agents: reviewer (background) completed');
  assert.equal(t({ kind: 'run', id: 'r:R9', station: 'agents', label: 'p (foreground)', status: 'run', endedAt: undefined }), 'Agents: p (foreground) running');
  const open = t({ kind: 'task', status: 'open', endedAt: undefined, startedAt: T0 }, T0 + 120000);
  assert.equal(open, 'Network: task started 2 min ago · outcome not reported here');
  assert.ok(!/running/i.test(open));
  assert.equal(t({ kind: 'task', taskStatus: 'completed' }), 'Network: task completed');
  assert.equal(t({ kind: 'task', taskStatus: 'timed_out', status: 'err' }), 'Network: task timed out');
  assert.equal(t({ kind: 'task', taskStatus: 'cancelled', status: 'block' }), 'Network: task cancelled');
  assert.equal(t({ kind: 'task', taskStatus: 'failed', status: 'err' }), 'Network: task failed');
  assert.equal(t({ kind: 'turn', id: 'turn:end', station: 'you', label: 'Answer ready', mark: 'done' }), 'You: answer sent');
  assert.equal(t({ kind: 'turn', id: 'turn:end', station: 'you', label: 'Turn failed', status: 'err' }), 'You: turn failed');
  assert.equal(t({ kind: 'turn', id: 'turn:end', station: 'you', label: 'Turn refused', status: 'err' }), 'You: turn refused');
  assert.equal(t({ kind: 'turn', id: 'turn:end', station: 'you', label: 'Turn timed out', status: 'err' }), 'You: turn timed out');
  assert.equal(t({ kind: 'turn', id: 'turn:end', station: 'you', label: 'Cancelled' }), 'You: turn cancelled');
  assert.equal(F.rowModel({ entry: E({ tool: 'x' }), times: 3, tookMs: 1 }, board, T0).text, 'Network: x +2');
});

test('glyphs_and_durations', () => {
  const g = (e) => rm(E(e)).glyph;
  assert.equal(g({ status: 'run', endedAt: undefined }), 'clock');
  assert.equal(g({}), 'ok');
  assert.equal(g({ status: 'err' }), 'err');
  assert.equal(g({ status: 'block' }), 'block');
  assert.equal(g({ kind: 'approval', status: 'wait', endedAt: undefined }), 'wait');
  assert.equal(g({ kind: 'task', status: 'open', endedAt: undefined }), 'open');
  assert.equal(g({ kind: 'model', status: 'run', endedAt: undefined }), 'run');
  assert.equal(g({ kind: 'turn', id: 'turn:end', mark: 'done' }), 'done');
  assert.equal(F.durationText(12), '12 ms');
  assert.equal(F.durationText(1400), '1.4 s');
  assert.equal(F.durationText(180000), '3 min');
  assert.equal(F.ageText(5000), '5 s');
  assert.equal(F.ageText(180000), '3 min');
  assert.equal(F.ageText(7200000), '2 h');
  assert.equal(F.ageText(4 * 86400000), '4 d');
  assert.equal(F.ageText(-5), '0 s');
});

test('durations_none_for_open_wait_and_unended', () => {
  assert.equal(rm(E()).duration, '10 ms'); // row.tookMs drives it
  assert.equal(F.rowModel({ entry: E({ endedAt: T0 + 1400 }), times: 1, tookMs: 1400 }, {}, T0).duration, '1.4 s');
  assert.equal(rm(E({ kind: 'task', status: 'open', endedAt: undefined })).duration, null);
  assert.equal(rm(E({ kind: 'approval', status: 'wait', endedAt: undefined })).duration, null);
  assert.equal(rm(E({ status: 'run', endedAt: undefined })).duration, null);
  assert.equal(rm(E({ endedAt: undefined })).duration, null);
});

test('parked_text_only_on_parked_rows', () => {
  const p = (o) => rm(E({ kind: 'approval', status: 'wait', endedAt: undefined, station: 'you', tool: 't', ...o })).parked;
  assert.equal(p({ parked: true }), 'parked: the conversation will continue after the decision');
  assert.equal(p({ parked: false }), null);
  assert.equal(p({ parked: true, status: 'ok' }), null);
  assert.equal(rm(E({ parked: true })).parked, null);
});

test('indent_and_profile_prefix', () => {
  const board = { runs: { R1: { profile: 'reviewer' } } };
  const m = rm(E({ agentId: 'R1' }), board);
  assert.equal(m.indent, true);
  assert.equal(m.profilePrefix, 'reviewer > ');
  assert.equal(rm(E({ agentId: 'gone' }), board).profilePrefix, 'agent > ');
  const top = rm(E(), board);
  assert.equal(top.indent, false);
  assert.equal(top.profilePrefix, null);
});

test('approval_link_only_with_valid_id_and_never_for_non_owner', () => {
  const a = (o) => rm(E({ kind: 'approval', status: 'wait', endedAt: undefined, station: 'you', tool: 't', ...o })).link;
  assert.equal(a({}), null); // a non-owner's entry has no approvalId
  assert.equal(a({ approvalId: 'x y' }), null);
  assert.equal(a({ approvalId: '' }), null);
  assert.equal(a({ approvalId: 'a'.repeat(129) }), null);
  assert.deepEqual(a({ approvalId: 'abc-123' }), { href: '#approval=abc-123', label: 'Review approval' });
  assert.equal(a({ approvalId: 'abc-123', status: 'ok' }), null);
});

test('hostile_strings_are_escaped_and_clipped', () => {
  const tool = 'a‮b' + '</script>' + 'x'.repeat(1e6);
  const board = { model: 'm‮' + 'y'.repeat(1e6), runs: { R1: { profile: 'p‮' + 'z'.repeat(1e6) } } };
  const m = rm(E({ tool, label: tool, agentId: 'R1' }), board);
  assert.ok(m.text.includes('a\\u202Eb'), m.text.slice(0, 40));
  assert.ok(!/[\u0000-\u001f\u007f-\u009f‪-‮⁦-⁩]/.test(m.text));
  assert.ok(m.text.length < 400, String(m.text.length));
  assert.ok(m.text.endsWith('…'));
  assert.ok(m.profilePrefix.includes('\\u202E') && m.profilePrefix.length < 100);
  const mm = rm(E({ kind: 'model', station: 'model' }), board);
  assert.ok(mm.text.includes('\\u202E') && mm.text.length < 400);
  const run = rm(E({ kind: 'run', id: 'r:Q', station: 'agents', label: tool }), board);
  assert.ok(run.text.length < 400);
  const ap = rm(E({ kind: 'approval', status: 'wait', tool, station: 'you' }), board);
  assert.ok(ap.text.length < 400);
  // detail strings are returned raw (the DOM layer sets them with textContent)
  const d = rm(E({ detail: { rationale: '<b>‮</b>', resultText: '<script>' } }), board).detail;
  assert.equal(d.rationale, '<b>‮</b>');
  assert.equal(d.resultText, '<script>');
  // model-supplied row text is escaped exactly once
  const once = rm(E({ tool: 'a‮b' }), board).text;
  assert.equal(once, 'Network: a\\u202Eb');
  assert.ok(!once.includes('\\\\'));
});

test('detail_model', () => {
  const d = (detail) => rm(E({ detail })).detail;
  assert.deepEqual(d({ rationale: 'because' }), { rationale: 'because', argumentsText: null, argumentsNote: null, resultText: null, resultNote: null });
  assert.deepEqual(d({ argumentsJson: '{"a":1}', argumentsTruncated: false, resultText: 'ok', resultTruncated: false }),
    { rationale: null, argumentsText: '{"a":1}', argumentsNote: null, resultText: 'ok', resultNote: null });
  const cut = d({ argumentsJson: '{"a":', argumentsTruncated: true });
  assert.equal(cut.argumentsText, null);
  assert.equal(cut.argumentsNote, 'Arguments were cut at 4 KiB and are not shown.');
  assert.equal(d({ argumentsJson: '', argumentsTruncated: false }), null);
  const rc = d({ resultText: 'abc', resultTruncated: true });
  assert.equal(rc.resultNote, 'Result was cut at 4 KiB.');
  assert.equal(rc.resultText, 'abc');
  assert.equal(d({ rationale: '   ' }), null);
  assert.equal(d(undefined), null);
  assert.equal(rm(E()).detail, null);
  assert.equal(rm(E({ detailDropped: true })).detailDropped, true);
  assert.equal(rm(E()).detailDropped, false);
});

test('now_line', () => {
  const run = (o) => E({ status: 'run', endedAt: undefined, ...o });
  const board = { entries: [E(), run({ tool: 'http_get' })], context: 41.6, model: 'gpt-long-model-name-xxxxxxxx' };
  assert.deepEqual(F.nowLine(board, T0), { what: 'Network: http_get', meter: '42% \u00b7 gpt-long-model-nam\u2026' });
  const two = { entries: [run({ tool: 'a' }), run({ tool: 'b', station: 'shell' })], model: 'm1' };
  assert.equal(F.nowLine(two, T0).what, 'Shell: b +1');
  assert.deepEqual(F.nowLine({ entries: [E()] }, T0), { what: 'Idle', meter: '' });
  assert.deepEqual(F.nowLine({ entries: [], context: 0, model: 'm' }, T0), { what: 'Idle', meter: '0% · m' });
  // the model is left out while the line itself names a model step
  assert.equal(F.nowLine({ entries: [run({ kind: 'model', station: 'model', label: 'm1', tool: undefined })], model: 'm1', context: 5 }, T0).meter, '5%');
  assert.equal(F.nowLine({ entries: [run({ tool: 'x'.repeat(1e6) })] }, T0).what.length < 140, true);
});

test('nameless_tool_closed_by_turn_end_has_one_no_result_note', () => {
  const s = text(E({ tool: undefined, label: 'tool (no result recorded)', noResult: true }));
  assert.equal(s, 'Network: tool (no result recorded)');
});

test('model_row_closed_by_turn_end_shows_no_result_note', () => {
  assert.equal(
    text(E({ kind: 'model', station: 'model', label: 'm1 (no result recorded)', noResult: true, tokens: { in: null, out: null } })),
    'Model: m1  in n/a out n/a (no result recorded)',
  );
});

test('a_nested_tool_row_names_its_caller_and_does_not_fold', () => {
  assert.equal(text(E({ tool: 'echo__echo', via: 'capability:x' })), 'Network: echo__echo (called by capability:x)');
  assert.equal(text(E({ tool: 'echo__echo', via: 'capability:x', status: 'run', endedAt: undefined })), 'Network: echo__echo (called by capability:x) ...');
  assert.equal(text(E({ tool: 'echo__echo', via: 'capability:x', status: 'err', code: 'cancelled' })), 'Network: echo__echo (called by capability:x) failed (cancelled)');
  assert.equal(text(E({ tool: 'echo__echo' })), 'Network: echo__echo');
  assert.equal(F.foldRows([E(), E({ via: 'capability:x' }), E()]).length, 3);
});

test('rowModel egress: none on ok, head only when no items, dest clipped with full escaped title', () => {
  const g = { count: 2, items: [] };
  assert.equal(rm(E({ status: 'ok', egressDenied: g })).egress, null);
  assert.equal(rm(E({ status: 'err' })).egress, null);
  assert.deepEqual(rm(E({ status: 'err', egressDenied: g })).egress, { text: 'Network refused: 2', items: [] });
  const dest = 'a'.repeat(59) + '‮';
  const eg = rm(E({ status: 'err', egressDenied: { count: 1, items: [{ dest, reason: 'not_admitted', source: 'cni' }] } })).egress;
  assert.equal(eg.items[0].text, 'a'.repeat(48) + '… — not_admitted');
  assert.equal(eg.items[0].dest, 'a'.repeat(59) + '\\u202E');
});

test('rowModel egress: an item without dest is just its escaped reason, with no title', () => {
  const eg = rm(E({ status: 'err', egressDenied: { count: 1, items: [{ dest: null, reason: 'not\u202e_admitted', source: 'broker' }] } })).egress;
  assert.deepEqual(eg.items, [{ dest: null, text: 'not\\u202E_admitted' }]);
});

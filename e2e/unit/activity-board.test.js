const test = require('node:test');
const assert = require('node:assert/strict');
const B = require('../../crates/kc-approval-ui/ui/activity-board.js');

const T0 = Date.parse('2026-11-27T10:00:00.000Z');
const summary = (o = {}) => ({
  id: '11111111-1111-4111-8111-111111111111',
  kind: 'inbound', parent_turn_id: null, run: null,
  channel_instance: 'sig', conversation_id: 'c1', conversation_ref: 'ref', conversation_kind: 'direct',
  user: { id: '22222222-2222-4222-8222-222222222222', username: 'alice', integration: false }, model: 'claude-x', status: 'running', outcome: null, started_at: '2026-11-27T10:00:00.000Z',
  ended_at: null, model_calls: 0, input_tokens: 0, output_tokens: 0, context_window_tokens: 200000,
  last_input_tokens: null, open_tools: 0, pending_approvals: 0, dropped: false, level: 'detail', ...o,
});
const ev = (kind, fields, seq, o = {}) => ({
  id: 'aaaa-' + seq, turn_id: '11111111-1111-4111-8111-111111111111',
  at: new Date(T0 + seq * 1000).toISOString(), kind, ...fields, ...o,
});
const run = (events, s = summary()) => {
  const b = B.createBoard(s);
  for (const e of events) B.apply(b, e);
  return b;
};
const byId = (b, id) => b.entries.find((e) => e.id === id);
const RID = '22222222-2222-4222-8222-222222222222';

test('turn_started_sets_summary_and_entry', () => {
  for (const [kind, label] of [['inbound', 'Message'], ['scheduled', 'Scheduled turn'], ['task_result', 'Task result'], ['agent_run', 'Subagent run']]) {
    const s = summary({ kind, model: 'm1' });
    const b = run([ev('turn.started', { turn: s }, 1)]);
    assert.equal(b.turn, s);
    assert.equal(b.model, 'm1');
    assert.equal(b.lastId, 'aaaa-1');
    assert.equal(b.epoch, 'aaaa');
    const e = byId(b, 'turn');
    assert.equal(e.kind, 'turn');
    assert.equal(e.station, 'you');
    assert.equal(e.from, 'inbound');
    assert.equal(e.status, 'ok');
    assert.equal(e.label, label);
    assert.equal(e.startedAt, T0 + 1000);
  }
  const b = B.createBoard(summary());
  b.faults = { shell: 2 };
  B.apply(b, ev('turn.started', { turn: summary() }, 1));
  assert.deepEqual(b.faults, {});
});

test('model_started_finished_sets_tokens_and_context', () => {
  const b = run([ev('model.started', { model_call: 1, model: 'x' }, 1)]);
  const e = byId(b, 'm:1');
  assert.equal(e.status, 'run');
  assert.equal(e.station, 'model');
  assert.equal(b.counts.model, 1);
  B.apply(b, ev('model.finished', { model_call: 1, input_tokens: 50000, output_tokens: 10, stop_reason: 'end_turn' }, 2));
  assert.equal(e.status, 'ok');
  assert.equal(e.endedAt, T0 + 2000);
  assert.deepEqual(e.tokens, { in: 50000, out: 10 });
  assert.equal(b.context, 25);
  assert.deepEqual(b.tokens, { in: 50000, out: 10 });
  // null tokens stay null and leave context alone
  B.apply(b, ev('model.started', { model_call: 2, model: 'x' }, 3));
  B.apply(b, ev('model.finished', { model_call: 2, input_tokens: null, output_tokens: null }, 4));
  assert.deepEqual(byId(b, 'm:2').tokens, { in: null, out: null });
  assert.equal(b.context, 25);
  assert.deepEqual(b.tokens, { in: 50000, out: 10 });
  // window 0 leaves context
  const z = run([ev('model.started', { model_call: 1 }, 1), ev('model.finished', { model_call: 1, input_tokens: 5, output_tokens: 1 }, 2)], summary({ context_window_tokens: 0 }));
  assert.equal(z.context, undefined);
  // above window clamps to 100
  const c = run([ev('model.finished', { model_call: 1, input_tokens: 999999, output_tokens: 1 }, 1)], summary({ context_window_tokens: 100 }));
  assert.equal(c.context, 100);
});

test('tool_started_finished_ok_err_block', () => {
  const b = run([
    ev('tool.started', { call_id: 'c1', call_index: 1, tool: 'kubeclaw/sandbox_exec', rationale: 'because', arguments_json: '{"a":1}', arguments_truncated: false }, 1),
    ev('tool.started', { call_id: 'c2', call_index: 2, tool: 'rag__q' }, 2),
    ev('tool.started', { call_id: 'c3', call_index: 3, tool: 'x__y' }, 3),
  ]);
  const c1 = byId(b, 'c1');
  assert.equal(c1.station, 'shell');
  assert.equal(c1.from, 'core');
  assert.equal(c1.status, 'run');
  assert.equal(c1.tool, 'kubeclaw/sandbox_exec');
  assert.equal(c1.label, 'kubeclaw/sandbox_exec');
  assert.deepEqual(c1.detail, { rationale: 'because', argumentsJson: '{"a":1}', argumentsTruncated: false });
  assert.deepEqual(b.counts, { shell: 1, memory: 1, network: 1 });
  B.apply(b, ev('tool.finished', { call_id: 'c1', tool: 'kubeclaw/sandbox_exec', ok: true, code: null, refused_by: null, result_text: 'out', result_truncated: false }, 4));
  B.apply(b, ev('tool.finished', { call_id: 'c2', tool: 'rag__q', ok: false, code: 'upstream', refused_by: null }, 5));
  B.apply(b, ev('tool.finished', { call_id: 'c3', tool: 'x__y', ok: false, code: 'denied', refused_by: 'policy' }, 6));
  assert.equal(c1.status, 'ok');
  assert.equal(c1.endedAt, T0 + 4000);
  assert.equal(c1.detail.resultText, 'out');
  assert.equal(c1.detail.rationale, 'because');
  assert.equal(byId(b, 'c2').status, 'err');
  assert.equal(byId(b, 'c2').code, 'upstream');
  assert.equal(byId(b, 'c3').status, 'block');
  assert.equal(byId(b, 'c3').refusedBy, 'policy');
  assert.deepEqual(b.faults, { memory: 1, network: 1 });
  assert.deepEqual(b.counts, { shell: 1, memory: 1, network: 1 });
});

test('tool.finished egress_denied is stored', () => {
  const b = run([
    ev('tool.started', { call_id: 'c1', tool: 'http_get' }, 1),
    ev('tool.finished', { call_id: 'c1', tool: 'http_get', ok: false, code: 'upstream', egress_denied: { count: 3, items: [{ dest: 'evil.example:443', reason: 'not_admitted', source: 'broker' }] } }, 2),
  ]);
  assert.deepEqual(byId(b, 'c1').egressDenied, { count: 3, items: [{ dest: 'evil.example:443', reason: 'not_admitted', source: 'broker' }] });
  const none = run([ev('tool.finished', { call_id: 'c2', tool: 'http_get', ok: false }, 1)]);
  assert.equal(byId(none, 'c2').egressDenied, undefined);
});

test('malformed egress_denied ignored', () => {
  for (const bad of ['x', 7, null, [], {}, { count: 0, items: [] }, { count: -1 }, { count: 'a' }, { count: NaN }, { count: Infinity }, { count: 1.5 }, { count: 1e21 }]) {
    const b = run([ev('tool.finished', { call_id: 'c1', tool: 'http_get', ok: false, egress_denied: bad }, 1)]);
    assert.equal(byId(b, 'c1').egressDenied, undefined, JSON.stringify(bad));
  }
  const b = run([ev('tool.finished', { call_id: 'c1', tool: 'http_get', ok: false, egress_denied: { count: 2, items: 'no' } }, 1)]);
  assert.deepEqual(byId(b, 'c1').egressDenied, { count: 2, items: [] });
  const c = run([ev('tool.finished', { call_id: 'c1', tool: 'http_get', ok: false, egress_denied: { count: 2, items: [null, 3, { source: 's' }, { dest: '' }, { dest: 'a:1', reason: 5, source: {} }] } }, 1)]);
  assert.deepEqual(byId(c, 'c1').egressDenied.items, [{ dest: 'a:1', reason: '', source: '' }]);
});

test('egress_denied items without dest are kept by reason, with neither skipped', () => {
  const b = run([ev('tool.finished', { call_id: 'c1', tool: 'http_get', ok: false, egress_denied: { count: 2, items: [{ reason: 'not_admitted', source: 'broker' }, { source: 'cni' }, { dest: '', reason: '' }, { dest: 'a:1' }] } }, 1)]);
  assert.deepEqual(byId(b, 'c1').egressDenied.items, [{ dest: null, reason: 'not_admitted', source: 'broker' }, { dest: 'a:1', reason: '', source: '' }]);
});

test('items capped at 5', () => {
  const items = Array.from({ length: 9 }, (_, i) => ({ dest: 'h' + i + ':1', reason: 'r'.repeat(100), source: 'cni' }));
  items[0].dest = 'd'.repeat(400);
  const b = run([ev('tool.finished', { call_id: 'c1', tool: 'http_get', ok: false, egress_denied: { count: 9, items } }, 1)]);
  const eg = byId(b, 'c1').egressDenied;
  assert.equal(eg.count, 9);
  assert.equal(eg.items.length, 5);
  assert.equal(eg.items[0].dest.length, 255);
  assert.equal(eg.items[1].reason.length, 32);
});

test('guard_refusal_moves_entry_to_hooks_and_adjusts_counts', () => {
  const b = run([
    ev('tool.started', { call_id: 'c1', tool: 'kubeclaw/sandbox_exec' }, 1),
    ev('tool.finished', { call_id: 'c1', tool: 'kubeclaw/sandbox_exec', ok: false, code: 'guard', refused_by: 'guard' }, 2),
  ]);
  const e = byId(b, 'c1');
  assert.equal(e.station, 'hooks');
  assert.equal(e.status, 'block');
  assert.deepEqual(b.counts, { shell: 0, hooks: 1 });
  assert.deepEqual(b.faults, { hooks: 1 });
});

test('tool_finished_without_start_creates_closed_entry', () => {
  const b = run([ev('tool.finished', { call_id: 'zz', tool: 'rag__q', ok: true, refused_by: null }, 5)]);
  const e = byId(b, 'zz');
  assert.equal(e.status, 'ok');
  assert.equal(e.station, 'memory');
  assert.equal(e.endedAt, e.startedAt);
  assert.equal(b.counts.memory, 1);
  // guard refusal without start lands in hooks directly
  const g = run([ev('tool.finished', { call_id: 'zz', tool: 'rag__q', ok: false, refused_by: 'guard' }, 5)]);
  assert.equal(byId(g, 'zz').station, 'hooks');
  assert.deepEqual(g.counts, { hooks: 1 });
  // no call_id at all: standalone closed entry
  const n = run([ev('tool.finished', { tool: 'rag__q', ok: true }, 5)]);
  assert.equal(n.entries.length, 1);
  assert.equal(n.entries[0].status, 'ok');
});

test('approval_created_resolved_by_id_and_by_oldest_same_tool', () => {
  const b = run([
    ev('approval.created', { approval: { tool: 'x__y', expires_at: '2026-11-27T11:00:00.000Z', parked: true, id: 'ap-1' } }, 1),
    ev('approval.created', { approval: { tool: 'x__y', expires_at: '2026-11-27T11:00:00.000Z', parked: false, id: 'ap-2' } }, 2),
    ev('approval.created', { approval: { tool: 'x__y', expires_at: '2026-11-27T11:00:00.000Z', parked: false } }, 3),
  ]);
  const [p1, p2, p3] = b.entries;
  assert.equal(p1.status, 'wait');
  assert.equal(p1.station, 'you');
  assert.equal(p1.label, 'Waiting for approval: x__y');
  assert.equal(p1.approvalId, 'ap-1');
  assert.equal(p1.parked, true);
  assert.equal(p1.expiresAt, Date.parse('2026-11-27T11:00:00.000Z'));
  assert.equal(b.parked, true); // any open parked wait parks the board
  assert.equal(p3.approvalId, undefined);
  B.apply(b, ev('approval.resolved', { approval: { tool: 'x__y', status: 'approved', resolution: 'user', id: 'ap-2' } }, 4));
  assert.equal(p2.status, 'ok');
  assert.equal(p1.status, 'wait');
  // no id: oldest waiting with same tool
  B.apply(b, ev('approval.resolved', { approval: { tool: 'x__y', status: 'denied', resolution: 'user' } }, 5));
  assert.equal(p1.status, 'block');
  assert.equal(p3.status, 'wait');
  B.apply(b, ev('approval.resolved', { approval: { tool: 'x__y', status: 'expired', resolution: 'timeout' } }, 6));
  assert.equal(p3.status, 'block');
  assert.deepEqual(b.faults, {});
  // a resolved with a different tool matches nothing waiting
  const o = run([ev('approval.created', { approval: { tool: 'a__b', parked: false } }, 1), ev('approval.resolved', { approval: { tool: 'c__d', status: 'approved' } }, 2)]);
  assert.equal(o.entries.find((e) => e.status === 'wait').tool, 'a__b');
});

test('approval_id_only_when_valid', () => {
  for (const bad of ['</script><img onerror=1>', 'a b', '', 'x'.repeat(129), 5, null]) {
    const b = run([ev('approval.created', { approval: { tool: 'x__y', parked: false, id: bad } }, 1)]);
    assert.equal(b.entries[0].approvalId, undefined, String(bad));
    assert.ok(!b.entries[0].id.includes('<'));
  }
  const ok = run([ev('approval.created', { approval: { tool: 'x__y', id: 'abc_-9' } }, 1)]);
  assert.equal(ok.entries[0].approvalId, 'abc_-9');
});

test('run_started_ended_status_mapping', () => {
  const cases = { completed: 'ok', waiting: 'ok', cancelled: 'block', max_iterations: 'block', context_exhausted: 'block', timed_out: 'block', failed: 'err' };
  let seq = 0;
  const events = [];
  const ids = {};
  for (const st of Object.keys(cases)) {
    const id = `00000000-0000-4000-8000-${String(++seq).padStart(12, '0')}`;
    ids[st] = id;
    events.push(ev('run.started', { run: { id, profile: 'p', mode: 'foreground' }, parent_run_id: null, run_id: id }, seq * 2 - 1));
  }
  const b = run(events);
  assert.equal(b.agents.length, 7);
  assert.equal(byId(b, 'r:' + ids.failed).label, 'p (foreground)');
  assert.equal(byId(b, 'r:' + ids.failed).status, 'run');
  assert.deepEqual(b.runs[ids.failed], { profile: 'p', mode: 'foreground', status: null });
  let n = 100;
  for (const [st, want] of Object.entries(cases)) {
    B.apply(b, ev('run.ended', { run_id: ids[st], status: st, model_calls: 1, tool_calls: 1, input_tokens: 1, output_tokens: 1 }, n++));
    assert.equal(byId(b, 'r:' + ids[st]).status, want, st);
    assert.equal(b.runs[ids[st]].status, st);
  }
  assert.deepEqual(b.agents, []);
  assert.deepEqual(b.faults, { agents: 5 });
});

test('task_open_then_settled', () => {
  const b = run([
    ev('task.started', { task_id: 't1', source: 'capability', tool: 'rag__q' }, 1),
    ev('task.started', { task_id: 't2', source: 'job', tool: null }, 2),
    ev('task.started', { task_id: 't3', source: 'agent', tool: null }, 3),
    ev('task.started', { task_id: 't4', source: 'agent', tool: null }, 4),
  ]);
  for (const id of ['t1', 't2', 't3']) assert.equal(byId(b, 't:' + id).status, 'open');
  assert.equal(byId(b, 't:t1').station, 'memory');
  assert.equal(byId(b, 't:t2').station, 'network');
  assert.equal(byId(b, 't:t3').station, 'agents');
  assert.deepEqual(b.tasks.t1, { startedAt: T0 + 1000, source: 'capability', tool: 'rag__q', station: 'memory', settled: null, settledAt: null });
  B.apply(b, ev('task.settled', { task_id: 't1', status: 'completed' }, 5));
  B.apply(b, ev('task.settled', { task_id: 't2', status: 'failed' }, 6));
  B.apply(b, ev('task.settled', { task_id: 't3', status: 'cancelled' }, 7));
  assert.equal(byId(b, 't:t1').status, 'ok');
  assert.equal(byId(b, 't:t2').status, 'err');
  assert.equal(byId(b, 't:t3').status, 'block');
  assert.equal(byId(b, 't:t1').taskStatus, 'completed');
  assert.equal(b.tasks.t2.settled, 'failed');
  assert.equal(b.tasks.t2.settledAt, T0 + 6000);
  assert.deepEqual(b.faults, { network: 1, agents: 1 });
  // timed_out is an error
  B.apply(b, ev('task.started', { task_id: 't5', source: 'job', tool: null }, 8));
  B.apply(b, ev('task.settled', { task_id: 't5', status: 'timed_out' }, 9));
  assert.equal(byId(b, 't:t5').status, 'err');
  // unsettled stays open after turn.ended
  B.apply(b, ev('turn.ended', { outcome: 'completed', ended_at: '2026-11-27T10:10:00.000Z' }, 10));
  assert.equal(byId(b, 't:t4').status, 'open');
});

test('turn_ended_closes_open_entries_without_fault', () => {
  const open = [
    ev('model.started', { model_call: 1, model: 'x' }, 1),
    ev('tool.started', { call_id: 'c1', tool: 'rag__q' }, 2),
  ];
  const b = run([...open, ev('turn.ended', { outcome: 'completed', ended_at: '2026-11-27T10:01:00.000Z', model_calls: 3, input_tokens: 7, output_tokens: 8 }, 3)]);
  for (const id of ['m:1', 'c1']) {
    const e = byId(b, id);
    assert.equal(e.status, 'ok');
    assert.ok(e.label.endsWith(' (no result recorded)'), e.label);
    assert.equal(e.endedAt, T0 + 3000);
  }
  assert.deepEqual(b.faults, {});
  assert.equal(b.outcome, 'completed');
  assert.equal(b.endedAt, Date.parse('2026-11-27T10:01:00.000Z'));
  const done = b.entries.find((e) => e.mark === 'done');
  assert.equal(done.station, 'you');
  assert.equal(done.status, 'ok');
  assert.equal(b.turn.status, 'ended');
  assert.equal(b.turn.outcome, 'completed');
  assert.equal(b.turn.model_calls, 3);
  for (const out of ['failed', 'refused', 'timed_out']) {
    const f = run([...open, ev('turn.ended', { outcome: out }, 3)]);
    const last = f.entries[f.entries.length - 1];
    assert.equal(last.station, 'you');
    assert.equal(last.status, 'err');
    assert.deepEqual(f.faults, { you: 1 }, out);
    assert.ok(!f.entries.some((e) => e.mark === 'done'));
  }
  const c = run([...open, ev('turn.ended', { outcome: 'cancelled' }, 3)]);
  const last = c.entries[c.entries.length - 1];
  assert.equal(last.status, 'ok');
  assert.equal(last.label, 'Cancelled');
  assert.deepEqual(c.faults, {});
});

test('dropped_strips_detail_and_flags', () => {
  const b = run([
    ev('tool.started', { call_id: 'c1', tool: 'rag__q', rationale: 'r', arguments_json: '{}', arguments_truncated: false }, 1),
    ev('tool.finished', { call_id: 'c1', tool: 'rag__q', ok: true, result_text: 'res', result_truncated: false }, 2),
  ]);
  assert.ok(byId(b, 'c1').detail);
  assert.equal(B.apply(b, { kind: 'turn.dropped' }), 'applied');
  assert.equal(b.dropped, true);
  assert.equal(byId(b, 'c1').detail, undefined);
  assert.equal(byId(b, 'c1').detailDropped, true);
  assert.equal(B.createBoard(summary({ dropped: true })).dropped, true);
});

test('evicted_flag', () => {
  const b = run([]);
  assert.equal(b.evicted, false);
  assert.equal(B.apply(b, { kind: 'turn.evicted', turn_id: 'x' }), 'applied');
  assert.equal(b.evicted, true);
  assert.equal(b.lastId, null);
});

test('run_model_calls_do_not_collide_with_main', () => {
  const b = run([
    ev('model.started', { model_call: 1, model: 'x' }, 1),
    ev('model.started', { model_call: 1, model: 'y' }, 2, { run_id: RID }),
    ev('model.finished', { model_call: 1, input_tokens: 10, output_tokens: 1 }, 3, { run_id: RID }),
  ]);
  assert.equal(b.entries.length, 2);
  assert.equal(byId(b, 'm:1').status, 'run');
  const r = byId(b, 'm' + RID + ':1');
  assert.equal(r.status, 'ok');
  assert.equal(r.agentId, RID);
  assert.equal(r.from, 'agents');
  assert.equal(r.station, 'model');
  // subagent tokens are summed but do not drive the context ring
  assert.equal(b.context, undefined);
  assert.equal(b.tokens.in, 10);
});

test('unknown_kinds_and_fields_ignored', () => {
  const b = run([ev('future.thing', { a: 1 }, 1), ev('model.started', { model_call: 1, extra: { z: 1 } }, 2)]);
  assert.equal(b.entries.length, 1);
  assert.equal(b.lastId, 'aaaa-2');
  assert.equal(B.apply(b, ev('snapshot', {}, 9)), 'duplicate');
  assert.equal(B.apply(b, { id: 'bad id', kind: 'model.started' }), 'duplicate');
  assert.equal(B.apply(b, null), 'duplicate');
  assert.equal(B.apply(b, ev('model.started', 'oops', 3)), 'applied');
});

test('non_finite_numbers_coerced', () => {
  const b = run([
    ev('model.started', { model_call: 1 }, 1),
    ev('model.finished', { model_call: 1, input_tokens: 'NaN', output_tokens: Infinity }, 2),
    ev('approval.created', { approval: { tool: 't', expires_at: 'garbage', parked: 'yes' } }, 3),
  ]);
  assert.deepEqual(byId(b, 'm:1').tokens, { in: null, out: null });
  assert.equal(b.context, undefined);
  assert.deepEqual(b.tokens, { in: 0, out: 0 });
  const a = b.entries[1];
  assert.equal(a.expiresAt, undefined);
  assert.equal(a.parked, false);
  // bad `at` falls back to the previous time
  const t = run([ev('model.started', { model_call: 1 }, 1), ev('model.started', { model_call: 2 }, 2, { at: 'nonsense' })]);
  assert.equal(byId(t, 'm:2').startedAt, T0 + 1000);
  assert.equal(Number.isFinite(t.lastAt), true);
});

test('strings_clipped_at_the_board_boundary', () => {
  const big = 'x'.repeat(1_000_000);
  const b = run([ev('tool.started', { call_id: 'c1', tool: big, rationale: big, arguments_json: big }, 1)]);
  const e = byId(b, 'c1');
  assert.ok(e.tool.length <= 2000);
  assert.ok(e.label.length <= 2000);
  assert.ok(e.detail.rationale.length <= 4096);
  assert.ok(e.detail.argumentsJson.length <= 4096);
});

test('fault_counts_exclude_approval_rows', () => {
  const b = run([
    ev('approval.created', { approval: { tool: 'x__y' } }, 1),
    ev('approval.resolved', { approval: { tool: 'x__y', status: 'denied' } }, 2),
    ev('approval.created', { approval: { tool: 'x__y' } }, 3),
    ev('approval.resolved', { approval: { tool: 'x__y', status: 'expired' } }, 4),
  ]);
  assert.deepEqual(b.faults, {});
  assert.equal(b.entries.filter((e) => e.status === 'block').length, 2);
});

const script = () => [
  ev('turn.started', { turn: summary() }, 1),
  ev('model.started', { model_call: 1, model: 'x' }, 2),
  ev('model.finished', { model_call: 1, input_tokens: 1000, output_tokens: 5 }, 3),
  ev('tool.started', { call_id: 'c1', tool: 'kubeclaw/sandbox_exec', arguments_json: '{}' }, 4),
  ev('approval.created', { approval: { tool: 'kubeclaw/sandbox_exec', id: 'ap1', parked: false } }, 5),
  ev('approval.resolved', { approval: { tool: 'kubeclaw/sandbox_exec', id: 'ap1', status: 'approved' } }, 6),
  ev('tool.finished', { call_id: 'c1', tool: 'kubeclaw/sandbox_exec', ok: true, refused_by: null, result_text: 'ok' }, 7),
  ev('run.started', { run: { id: RID, profile: 'p', mode: 'background' }, run_id: RID }, 8),
  ev('model.started', { model_call: 1, model: 'x', run_id: RID }, 9),
  ev('task.started', { task_id: 't1', source: 'agent', tool: null }, 10),
  ev('model.finished', { model_call: 1, input_tokens: 1, output_tokens: 1, run_id: RID }, 11),
  ev('run.ended', { run_id: RID, status: 'completed' }, 12),
  ev('task.settled', { task_id: 't1', status: 'completed' }, 13),
  ev('turn.ended', { outcome: 'completed', ended_at: '2026-11-27T10:00:14.000Z' }, 14),
];

test('duplicates_and_replay_are_idempotent', () => {
  const once = run(script());
  const twice = run([...script(), ...script()]);
  assert.equal(JSON.stringify(twice), JSON.stringify(once));
  assert.equal(B.apply(once, script()[3]), 'duplicate');
  const ing = B.ingest(B.createBoard(summary()), [...script(), ...script().reverse()]);
  assert.equal(ing.status, 'ok');
  assert.equal(JSON.stringify(ing.board), JSON.stringify(once));
});

test('epoch_change_is_reported_not_applied', () => {
  const b = run(script().slice(0, 3));
  const before = JSON.stringify(b);
  assert.equal(B.apply(b, ev('model.started', { model_call: 7 }, 4, { id: 'bbbb-4' })), 'epoch');
  assert.equal(JSON.stringify(b), before);
  const r = B.ingest(b, [ev('model.started', { model_call: 7 }, 9, { id: 'bbbb-9' })]);
  assert.equal(r.status, 'epoch');
  assert.equal(JSON.stringify(r.board), before);
});

test('get_then_live_equals_live_only', () => {
  const all = script();
  const live = run(all);
  for (let k = 0; k <= all.length; k++) {
    const b = B.ingest(B.createBoard(summary()), all.slice(0, k)).board;
    for (const e of all.slice(k)) B.apply(b, e);
    assert.equal(JSON.stringify(b), JSON.stringify(live), 'split at ' + k);
  }
});

test('reduce_is_pure', () => {
  const b = run(script().slice(0, 4));
  const snap = JSON.stringify(b);
  const next = B.reduce(b, script()[4]);
  assert.equal(JSON.stringify(b), snap);
  assert.notEqual(next, b);
  assert.equal(next.lastId, 'aaaa-5');
});

test('cap_keeps_running_entries', () => {
  const events = [];
  let seq = 1;
  for (let i = 0; i < 3; i++) events.push(ev('tool.started', { call_id: 'run' + i, tool: 'rag__q' }, seq++));
  for (let i = 0; i < 600; i++) events.push(ev('tool.finished', { call_id: 'f' + i, tool: 'rag__q', ok: true }, seq++));
  const b = run(events);
  assert.equal(b.entries.length, 500);
  assert.equal(b.trimmed, true);
  for (let i = 0; i < 3; i++) assert.ok(byId(b, 'run' + i));
  assert.ok(byId(b, 'f599'));
  assert.ok(!byId(b, 'f0'));
  assert.equal(run([ev('tool.started', { call_id: 'a', tool: 'rag__q' }, 1)]).trimmed, false);
});

test('parse_id_and_newer_than', () => {
  assert.deepEqual(B.parseId('ab12-34'), { epoch: 'ab12', seq: 34 });
  for (const bad of ['', 'x', 'a-', '-1', 'a-b', 'a-1-2', 'a_b-1', null, 5, 'a-1 ']) assert.equal(B.parseId(bad), null, String(bad));
  assert.equal(B.newerThan('a-5', 'a-4'), true);
  assert.equal(B.newerThan('a-4', 'a-4'), false);
  assert.equal(B.newerThan('a-3', 'a-4'), false);
  assert.equal(B.newerThan('b-9', 'a-4'), false);
  assert.equal(B.newerThan('a-9', null), true);
  assert.equal(B.newerThan('junk', 'a-1'), false);
});

const sum = (id, o = {}) => summary({ id, ...o });

test('group_turns_orders_live_first_and_nests_only_listed_parents', () => {
  const items = [
    sum('t-old', { conversation_ref: 'A', started_at: '2026-11-27T09:00:00.000Z', status: 'ended' }),
    sum('t-live', { conversation_ref: 'B', started_at: '2026-11-27T09:30:00.000Z' }),
    sum('t-new-ended', { conversation_ref: 'C', started_at: '2026-11-27T09:59:00.000Z', status: 'ended' }),
    sum('t-child', { conversation_ref: 'B', parent_turn_id: 't-live', kind: 'agent_run', started_at: '2026-11-27T09:40:00.000Z', status: 'ended' }),
    sum('t-live2', { conversation_ref: 'B', started_at: '2026-11-27T09:45:00.000Z' }),
    sum('t-orphan', { conversation_ref: 'D', parent_turn_id: 'missing', kind: 'agent_run', started_at: '2026-11-27T09:50:00.000Z', status: 'ended' }),
    sum('t-xchild', { conversation_ref: 'A', parent_turn_id: 't-live', kind: 'agent_run', started_at: '2026-11-27T09:41:00.000Z', status: 'ended' }),
  ];
  const g = B.groupTurns(items);
  assert.deepEqual(g.map((x) => x.conversation_ref), ['B', 'C', 'D', 'A']);
  assert.deepEqual(
    g[0].turns.map((t) => [t.turn.id, t.depth]),
    [['t-live2', 0], ['t-live', 0], ['t-xchild', 1], ['t-child', 1]],
  );
  assert.equal(g[0].channel_instance, 'sig');
  assert.equal(g[0].conversation_kind, 'direct');
  // orphan: own group, standalone depth 0
  assert.deepEqual(g[2].turns.map((t) => [t.turn.id, t.depth]), [['t-orphan', 0]]);
  // A holds only its own root; the cross-conversation child lives under its parent
  assert.deepEqual(g[3].turns.map((t) => t.turn.id), ['t-old']);
  // a parent cycle does not hang or lose turns
  const cyc = B.groupTurns([sum('a', { parent_turn_id: 'b' }), sum('b', { parent_turn_id: 'a' })]);
  assert.equal(cyc.reduce((n, x) => n + x.turns.length, 0), 2);
  assert.deepEqual(B.groupTurns([]), []);
});

test('list_events_adjust_summaries', () => {
  const id = '11111111-1111-4111-8111-111111111111';
  let items = [];
  const tid = { turn_id: id };
  items = B.applyListEvent(items, { kind: 'turn.started', ...tid, turn: summary() });
  assert.equal(items.length, 1);
  const first = items;
  items = B.applyListEvent(items, { kind: 'model.finished', ...tid });
  assert.notEqual(items, first);
  assert.equal(first[0].model_calls, 0);
  assert.equal(items[0].model_calls, 1);
  items = B.applyListEvent(items, { kind: 'tool.started', ...tid });
  items = B.applyListEvent(items, { kind: 'tool.started', ...tid });
  assert.equal(items[0].open_tools, 2);
  for (let i = 0; i < 4; i++) items = B.applyListEvent(items, { kind: 'tool.finished', ...tid });
  assert.equal(items[0].open_tools, 0);
  items = B.applyListEvent(items, { kind: 'approval.created', ...tid });
  assert.equal(items[0].pending_approvals, 1);
  items = B.applyListEvent(items, { kind: 'approval.resolved', ...tid });
  items = B.applyListEvent(items, { kind: 'approval.resolved', ...tid });
  assert.equal(items[0].pending_approvals, 0);
  // other turn untouched
  items = B.applyListEvent(items, { kind: 'model.finished', turn_id: 'other' });
  assert.equal(items[0].model_calls, 1);
  items = B.applyListEvent(items, { kind: 'turn.ended', ...tid, outcome: 'failed', ended_at: '2026-11-27T10:05:00.000Z' });
  assert.equal(items[0].status, 'ended');
  assert.equal(items[0].outcome, 'failed');
  assert.equal(items[0].ended_at, '2026-11-27T10:05:00.000Z');
  // started again with the same id replaces, a second turn is added
  items = B.applyListEvent(items, { kind: 'turn.started', turn_id: 'z', turn: sum('z') });
  assert.equal(items.length, 2);
  items = B.applyListEvent(items, { kind: 'turn.started', ...tid, turn: summary() });
  assert.equal(items.length, 2);
  items = B.applyListEvent(items, { kind: 'turn.evicted', turn_id: 'z' });
  assert.deepEqual(items.map((i) => i.id), [id]);
  // junk
  assert.equal(B.applyListEvent(items, null).length, 1);
  assert.equal(B.applyListEvent(items, { kind: 'turn.started', turn: 5 }).length, 1);
});

test('skew_is_min_of_last_five_and_clamped', () => {
  const s = B.makeSkew();
  assert.equal(s.value(), 0);
  s.push(1000, 1500);
  assert.equal(s.value(), 500);
  for (const d of [900, 800, 700, 600]) s.push(0, d);
  assert.equal(s.value(), 500);
  s.push(0, 650); // the 500 sample drops out of the window of five
  assert.equal(s.value(), 600);
  s.push(0, 5e6);
  assert.equal(s.value(), 600);
  const hi = B.makeSkew();
  hi.push(0, 5e6);
  assert.equal(hi.value(), 60000);
  const lo = B.makeSkew();
  lo.push(5e6, 0);
  assert.equal(lo.value(), -60000);
  const bad = B.makeSkew();
  bad.push(NaN, 5);
  assert.equal(bad.value(), 0);
});

// ---- ruling U11: review fixes ---------------------------------------------------------------

test('run_entry_nests_by_parent_run_id_never_by_its_own_envelope_run_id', () => {
  const CHILD = '33333333-3333-4333-8333-333333333333';
  const b = run([
    // core tags run.started/run.ended with the run's OWN id
    ev('run.started', { run: { id: RID, profile: 'p', mode: 'background' }, parent_run_id: null, run_id: RID }, 1),
    ev('run.started', { run: { id: CHILD, profile: 'q', mode: 'foreground' }, parent_run_id: RID, run_id: CHILD }, 2),
    ev('run.ended', { run_id: CHILD, status: 'completed' }, 3),
    ev('run.ended', { run_id: RID, status: 'completed' }, 4),
  ]);
  const top = byId(b, 'r:' + RID);
  assert.equal(top.agentId, undefined);
  assert.equal(top.from, 'core');
  assert.equal(top.station, 'agents');
  const kid = byId(b, 'r:' + CHILD);
  assert.equal(kid.agentId, RID);
  assert.equal(kid.from, 'agents');
  assert.equal(kid.status, 'ok');
  // run.ended for a run never started: not nested under itself
  const o = run([ev('run.ended', { run_id: RID, status: 'failed' }, 1)]);
  assert.equal(byId(o, 'r:' + RID).agentId, undefined);
});

test('parked_clears_when_the_parked_approval_resolves', () => {
  const b = run([
    ev('approval.created', { approval: { tool: 'x__y', parked: true, id: 'ap-1' } }, 1),
    ev('approval.created', { approval: { tool: 'x__z', parked: false, id: 'ap-2' } }, 2),
  ]);
  assert.equal(b.parked, true);
  B.apply(b, ev('approval.resolved', { approval: { tool: 'x__z', status: 'approved', id: 'ap-2' } }, 3));
  assert.equal(b.parked, true);
  B.apply(b, ev('approval.resolved', { approval: { tool: 'x__y', status: 'denied', id: 'ap-1' } }, 4));
  assert.equal(b.parked, false);
});

test('late_finish_after_turn_ended_removes_no_result_suffix', () => {
  const b = run([
    ev('model.started', { model_call: 1, model: 'x' }, 1),
    ev('tool.started', { call_id: 'c1', tool: 'rag__q' }, 2),
    ev('turn.ended', { outcome: 'completed' }, 3),
  ]);
  assert.equal(byId(b, 'c1').label, 'rag__q (no result recorded)');
  B.apply(b, ev('tool.finished', { call_id: 'c1', tool: 'rag__q', ok: true }, 4));
  // model.finished is not accepted after the end (E8): the model row keeps its note
  B.apply(b, ev('model.finished', { model_call: 1, input_tokens: 1, output_tokens: 1 }, 5));
  assert.equal(byId(b, 'c1').label, 'rag__q');
  assert.equal(byId(b, 'm:1').label, 'x (no result recorded)');
});

test('stored_detail_dropped_marks_the_entry', () => {
  const b = run([
    ev('tool.started', { call_id: 'c1', tool: 'rag__q', detail_dropped: true }, 1),
    ev('tool.started', { call_id: 'c2', tool: 'rag__q' }, 2),
    ev('tool.finished', { call_id: 'c2', tool: 'rag__q', ok: true, detail_dropped: true }, 3),
    ev('tool.started', { call_id: 'c3', tool: 'rag__q', detail_dropped: false }, 4),
  ]);
  assert.equal(byId(b, 'c1').detailDropped, true);
  assert.equal(byId(b, 'c2').detailDropped, true);
  assert.equal(byId(b, 'c3').detailDropped, undefined);
});

test('turn_ended_not_completed_closes_waiting_approvals_without_fault', () => {
  for (const outcome of ['failed', 'cancelled', 'timed_out']) {
    const b = run([
      ev('approval.created', { approval: { tool: 'x__y', parked: true, id: 'ap-1' } }, 1),
      ev('turn.ended', { outcome }, 2),
    ]);
    const a = byId(b, 'a:ap-1');
    assert.equal(a.status, 'block', outcome);
    assert.equal(a.endedAt, T0 + 2000);
    assert.equal(b.parked, false);
    assert.equal(b.faults.you, outcome === 'cancelled' ? undefined : 1); // only the turn-failure fault
  }
  const w = run([ev('approval.created', { approval: { tool: 'x__y', id: 'ap-1' } }, 1), ev('turn.ended', { outcome: 'completed' }, 2)]);
  assert.equal(byId(w, 'a:ap-1').status, 'wait');
});

test('list_turn_ended_zeroes_open_tools', () => {
  let items = B.applyListEvent([], { kind: 'turn.started', turn_id: summary().id, turn: summary({ open_tools: 3 }) });
  items = B.applyListEvent(items, { kind: 'turn.ended', turn_id: summary().id, outcome: 'failed' });
  assert.equal(items[0].open_tools, 0);
});

test('model_events_without_model_call_are_not_lost', () => {
  const b = run([
    ev('model.started', { model: 'x' }, 1),
    ev('model.started', { model: 'y' }, 2),
  ]);
  assert.equal(b.entries.filter((e) => e.kind === 'model').length, 2);
  assert.equal(b.counts.model, 2);
  B.apply(b, ev('model.finished', { input_tokens: 1, output_tokens: 1 }, 3));
  assert.equal(b.entries.filter((e) => e.kind === 'model').length, 3);
});

test('approval_resolved_keeps_the_state_word', () => {
  const b = run([
    ev('approval.created', { approval: { tool: 'x__y', id: 'ap-1' } }, 1),
    ev('approval.resolved', { approval: { tool: 'x__y', id: 'ap-1', status: 'expired' } }, 2),
  ]);
  assert.equal(byId(b, 'a:ap-1').state, 'expired');
});

test('late_task_settled_after_turn_ended_shows_the_outcome', () => {
  const b = run([
    ev('task.started', { task_id: 't1', tool: 'shell__run' }, 1),
    ev('turn.ended', { outcome: 'completed' }, 2),
  ]);
  assert.equal(byId(b, 't:t1').status, 'open');
  B.apply(b, ev('task.settled', { task_id: 't1', status: 'failed' }, 3));
  const e = byId(b, 't:t1');
  assert.equal(e.status, 'err');
  assert.equal(e.taskStatus, 'failed');
  assert.equal(e.endedAt, T0 + 3000);
  assert.equal(b.turn.status, 'ended');
  assert.equal(b.outcome, 'completed');
});

test('late_approval_resolved_after_turn_ended_updates_the_entry', () => {
  // completed: the wait stays open, the decision closes it
  const c = run([ev('approval.created', { approval: { tool: 'x__y', id: 'ap-1' } }, 1), ev('turn.ended', { outcome: 'completed' }, 2)]);
  B.apply(c, ev('approval.resolved', { approval: { tool: 'x__y', id: 'ap-1', status: 'approved' } }, 3));
  assert.equal(c.entries.filter((e) => e.kind === 'approval').length, 1);
  assert.equal(byId(c, 'a:ap-1').status, 'ok');
  assert.equal(byId(c, 'a:ap-1').state, 'approved');
  // failed: the wait was closed by turn.ended; the late decision still lands on the same entry
  const f = run([ev('approval.created', { approval: { tool: 'x__y', id: 'ap-1' } }, 1), ev('turn.ended', { outcome: 'failed' }, 2)]);
  B.apply(f, ev('approval.resolved', { approval: { tool: 'x__y', id: 'ap-1', status: 'approved' } }, 3));
  assert.equal(f.entries.filter((e) => e.kind === 'approval').length, 1);
  assert.equal(byId(f, 'a:ap-1').status, 'ok');
  assert.equal(byId(f, 'a:ap-1').state, 'approved');
});

test('late_tool_finished_after_turn_ended_finishes_the_call', () => {
  const b = run([ev('tool.started', { call_id: 'c1', tool: 'rag__q' }, 1), ev('turn.ended', { outcome: 'completed' }, 2)]);
  B.apply(b, ev('tool.finished', { call_id: 'c1', tool: 'rag__q', ok: false, code: 'timeout' }, 3));
  const e = byId(b, 'c1');
  assert.equal(e.status, 'err');
  assert.equal(e.code, 'timeout');
  assert.equal(e.label, 'rag__q');
  assert.equal(b.entries.filter((x) => x.kind === 'tool').length, 1);
});

test('other_kinds_after_turn_ended_do_not_change_the_board', () => {
  const b = run([ev('tool.started', { call_id: 'c1', tool: 'rag__q' }, 1), ev('turn.ended', { outcome: 'completed' }, 2)]);
  const before = JSON.stringify(b);
  B.apply(b, ev('model.started', { model_call: 1, model: 'x' }, 3));
  B.apply(b, ev('tool.started', { call_id: 'c2', tool: 'rag__q' }, 4));
  B.apply(b, ev('tool.finished', { call_id: 'c9', tool: 'rag__q', ok: true }, 5));
  B.apply(b, ev('approval.created', { approval: { tool: 'x__y', id: 'ap-9' } }, 6));
  B.apply(b, ev('run.started', { run: { id: RID, profile: 'p', mode: 'background' } }, 7));
  assert.equal(JSON.stringify(b), before);
  assert.equal(b.lastId, 'aaaa-2');
  // the accepted kinds still apply afterwards
  B.apply(b, ev('tool.finished', { call_id: 'c1', tool: 'rag__q', ok: true }, 8));
  assert.equal(byId(b, 'c1').label, 'rag__q');
});

test('needsLive: running turns, and ended turns with work still open', () => {
  const mk = (evs, status = 'running') => {
    const b = B.createBoard(summary({ status }));
    B.ingest(b, evs);
    return b;
  };
  assert.equal(B.needsLive(mk([ev('model.started', { model_call: 1 }, 1)])), true);
  const ended = (extra) => mk([...extra, ev('turn.ended', { outcome: 'completed' }, 9)]).turn && (() => {
    const b = mk(extra);
    B.apply(b, ev('turn.ended', { outcome: 'completed', ended_at: '2026-11-27T10:00:09.000Z' }, 20));
    b.turn.status = 'ended';
    return b;
  })();
  assert.equal(B.needsLive(ended([ev('task.started', { task_id: 'k1', source: 'agent', tool: 'kubeclaw/run_agent' }, 1)])), true);
  assert.equal(B.needsLive(ended([ev('approval.created', { approval: { id: 'ap1', tool: 'x__y' } }, 1)])), true);
  assert.equal(B.needsLive(ended([ev('tool.started', { call_id: 'c1', tool: 'rag__q' }, 1)])), true);
  assert.equal(B.needsLive(ended([ev('tool.started', { call_id: 'c1', tool: 'rag__q' }, 1), ev('tool.finished', { call_id: 'c1', tool: 'rag__q', ok: true }, 2)])), false);
  assert.equal(B.needsLive(ended([])), false);
});

test('needsLive: a failed turn keeps listening for its pending approval until the late resolution (E8)', () => {
  const b = B.createBoard(summary({ status: 'running' }));
  const ap = '11111111-1111-4111-8111-111111111111';
  B.ingest(b, [ev('approval.created', { approval: { id: ap, tool: 'x__y' } }, 1)]);
  B.apply(b, ev('turn.ended', { outcome: 'failed' }, 2));
  b.turn.status = 'ended';
  assert.equal(b.entries.find((e) => e.kind === 'approval').status, 'block');
  assert.equal(B.needsLive(b), true);
  assert.equal(B.apply(b, ev('approval.resolved', { approval: { id: ap, tool: 'x__y', status: 'denied' } }, 3)), 'applied');
  assert.equal(B.needsLive(b), false);
});

test('needsLive: a tool whose name ends with the no-result note is not pinned by its name', () => {
  const b = B.createBoard(summary({ status: 'running' }));
  B.ingest(b, [
    ev('tool.started', { call_id: 'c1', tool: 'odd (no result recorded)' }, 1),
    ev('tool.finished', { call_id: 'c1', tool: 'odd (no result recorded)', ok: true }, 2),
  ]);
  B.apply(b, ev('turn.ended', { outcome: 'completed' }, 3));
  b.turn.status = 'ended';
  assert.equal(B.needsLive(b), false);
  assert.equal(B.apply(b, ev('tool.finished', { call_id: 'c1', tool: 'x', ok: true }, 4)), 'duplicate');
});

test('applyListEvent ignores non-object items', () => {
  const out = B.applyListEvent([null, 3, { id: 't1', status: 'running' }], { kind: 'tool.started', turn_id: 't1' });
  assert.equal(out.length, 1);
});

test('a GET of an ended turn replays its whole history: the end guard starts at turn.ended itself', () => {
  const s = summary({ status: 'ended', outcome: 'completed', ended_at: '2026-11-27T10:00:09.000Z' });
  const events = [
    ev('turn.started', { turn: summary() }, 1),
    ev('tool.started', { call_id: 'c1', tool: 'http_get' }, 2),
    ev('tool.finished', { call_id: 'c1', tool: 'http_get', ok: true }, 3),
    ev('turn.ended', { outcome: 'completed', ended_at: '2026-11-27T10:00:09.000Z' }, 4),
  ];
  const b = B.createBoard(s);
  assert.equal(B.ingest(b, events).status, 'ok');
  assert.equal(byId(b, 'c1').status, 'ok');
  assert.equal(b.counts.network, 1);
  assert.ok(byId(b, 'turn:end'));
  // After the end, other kinds are still refused.
  assert.equal(B.apply(b, ev('tool.started', { call_id: 'c2', tool: 'http_get' }, 5)), 'duplicate');
  assert.equal(byId(b, 'c2'), undefined);
});

test('the summary dropped count (a number) marks the board dropped', () => {
  assert.equal(B.createBoard(summary({ dropped: 0 })).dropped, false);
  assert.equal(B.createBoard(summary({ dropped: 3 })).dropped, true);
  assert.equal(B.createBoard(summary({ dropped: true })).dropped, true);
  assert.equal(B.createBoard(summary({ dropped: false })).dropped, false);
});

test('via_from_started_and_finished_lands_on_the_tool_entry', () => {
  const b = run([
    ev('tool.started', { call_id: 'g1', call_index: null, tool: 'echo__echo', via: 'capability:x' }, 1),
    ev('tool.started', { call_id: 'g2', call_index: 1, tool: 'echo__echo' }, 2),
  ]);
  assert.equal(byId(b, 'g1').via, 'capability:x');
  assert.equal(byId(b, 'g2').via, undefined);
  B.apply(b, ev('tool.finished', { call_id: 'g1', tool: 'echo__echo', ok: true, via: 'capability:x' }, 3));
  assert.equal(byId(b, 'g1').via, 'capability:x');
  assert.equal(byId(b, 'g2').via, undefined);
});

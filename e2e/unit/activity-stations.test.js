const test = require('node:test');
const assert = require('node:assert/strict');
const S = require('../../crates/kc-approval-ui/ui/activity-stations.js');

test('stations_are_the_eight_in_ring_order', () => {
  assert.deepEqual(
    S.STATIONS.map((s) => s.id),
    ['you', 'model', 'memory', 'files', 'shell', 'network', 'agents', 'hooks'],
  );
  assert.deepEqual(
    S.STATIONS.map((s) => s.name),
    ['You', 'Model', 'Memory', 'Files', 'Shell', 'Network', 'Agents', 'Hooks'],
  );
  for (const s of S.STATIONS) assert.match(s.icon, /^M[-0-9a-zA-Z .]+$/);
});

test('table_rows_map_as_specified', () => {
  const rows = {
    files: ['read_attachment', 'list_attachments', 'read_message'],
    shell: ['sandbox_exec'],
    agents: [
      'start_agent', 'run_agent',
      'list_tasks', 'cancel_task', 'join_tasks', 'task_result',
      'schedule_turn', 'list_schedules', 'cancel_schedule',
    ],
    network: ['services_list', 'service_add', 'service_remove', 'link_device', 'unknown_tool'],
  };
  for (const [station, names] of Object.entries(rows)) {
    for (const n of names) assert.equal(S.stationOf('kubeclaw/' + n), station, n);
  }
  assert.equal(S.stationOf('rag__query'), 'memory');
  assert.equal(S.stationOf('rag__anything_else'), 'memory');
  assert.equal(S.PATTERNS.length, 6);
  assert.deepEqual(S.PATTERNS.map((p) => p.row), [1, 2, 3, 4, 5, 6]);
});

test('lookalikes_and_capabilities', () => {
  for (const t of [
    'kubeclaw/read_attachments', 'kubeclaw/read_attachment ', 'Kubeclaw/sandbox_exec', 'a__b__c',
    'rag_query', 'ragx__q', 'files__read', 'shell__sandbox_exec', 'agents__start_agent', 'x__kubeclaw/sandbox_exec',
    ' rag__query',
  ]) {
    assert.equal(S.stationOf(t), 'network', t);
  }
});

test('non_strings', () => {
  for (const v of [undefined, null, 5, '', {}, [], true, ['rag__q']]) assert.equal(S.stationOf(v), 'network');
});

const ev = (kind, f) => ({ kind, ...f });

test('placement_table', () => {
  const p = (e) => S.eventPlacement(e);
  for (const k of ['turn.started', 'turn.ended', 'approval.pending', 'approval.resolved']) {
    assert.equal(p(ev(k, {})).station, 'you', k);
  }
  assert.equal(p(ev('turn.started', {})).from, 'inbound');
  for (const k of ['model.started', 'model.finished']) assert.deepEqual(p(ev(k, {})), { station: 'model', from: 'core' });
  for (const k of ['run.started', 'run.ended']) assert.equal(p(ev(k, {})).station, 'agents');
  assert.deepEqual(p(ev('tool.started', { tool: 'rag__q' })), { station: 'memory', from: 'core' });
  assert.deepEqual(p(ev('tool.finished', { tool: 'kubeclaw/sandbox_exec', ok: true, refused_by: null })), { station: 'shell', from: 'core' });
  assert.equal(p(ev('tool.finished', { tool: 'kubeclaw/sandbox_exec', refused_by: 'guard' })).station, 'hooks');
  assert.equal(p(ev('tool.finished', { tool: 'kubeclaw/sandbox_exec', refused_by: 'policy' })).station, 'shell');
  // run_id keeps the station and moves the origin
  assert.deepEqual(p(ev('tool.started', { tool: 'rag__q', run_id: 'r1' })), { station: 'memory', from: 'agents' });
  assert.deepEqual(p(ev('model.started', { run_id: 'r1' })), { station: 'model', from: 'agents' });
  assert.deepEqual(p(ev('tool.finished', { tool: 'x__y', refused_by: 'guard', run_id: 'r1' })), { station: 'hooks', from: 'agents' });
  // task.started
  assert.equal(p(ev('task.started', { source: 'capability', tool: 'rag__q' })).station, 'memory');
  assert.equal(p(ev('task.started', { source: 'job', tool: 'kubeclaw/sandbox_exec' })).station, 'shell');
  assert.equal(p(ev('task.started', { source: 'capability', tool: null })).station, 'network');
  assert.equal(p(ev('task.started', { source: 'agent', tool: null })).station, 'agents');
  assert.equal(p(ev('task.started', { source: 'agent', tool: 'rag__q' })).station, 'agents');
  assert.equal(p(ev('task.started', { source: 'other' })).station, 'network');
  // junk
  assert.equal(p(ev('nonsense', {})).station, 'network');
  assert.equal(p(null).station, 'network');
});

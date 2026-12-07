// Station mapping for the activity view: which of the eight stations a kubeclaw tool or event belongs to.
// Pure, no DOM: runs in the browser (global KCAActivityStations) and under `node --test`.
(function (root, factory) {
  const api = factory();
  if (typeof module === 'object' && module.exports) module.exports = api;
  else root.KCAActivityStations = api;
})(typeof self !== 'undefined' ? self : this, function () {
  'use strict';

  function ring(x, y, r) {
    return 'M' + (x - r) + ' ' + y + 'a' + r + ' ' + r + ' 0 1 0 ' + 2 * r + ' 0a' + r + ' ' + r + ' 0 1 0 ' + -2 * r + ' 0';
  }

  // Ring order, starting at the top.
  const STATIONS = [
    { id: 'you', name: 'You', icon: ring(0, -3.6, 3.4) + 'M-6.5 8c0-4 3-6.2 6.5-6.2s6.5 2.2 6.5 6.2' },
    { id: 'model', name: 'Model', icon: 'M-5 -5h10v10h-10zM-2 -8.5v3.5M2 -8.5v3.5M-2 5v3.5M2 5v3.5M-8.5 -2h3.5M-8.5 2h3.5M5 -2h3.5M5 2h3.5' },
    { id: 'memory', name: 'Memory', icon: 'M-5 4.5L0 -5L6 3.5M-5 4.5L6 3.5' + ring(-5, 4.5, 2.1) + ring(0, -5, 2.1) + ring(6, 3.5, 2.1) },
    { id: 'files', name: 'Files', icon: 'M-5.5 -8h7.5l3.5 3.5v12.5h-11zM2 -8v3.5h3.5' },
    { id: 'shell', name: 'Shell', icon: 'M-7.5 -5l5 5l-5 5M0 6h7.5' },
    { id: 'network', name: 'Network', icon: ring(0, 0, 7.8) + 'M-7.8 0h15.6M0 -7.8c-4.2 4.2 -4.2 11.4 0 15.6M0 -7.8c4.2 4.2 4.2 11.4 0 15.6' },
    { id: 'agents', name: 'Agents', icon: 'M0 -4v3.5M0 -.5L-6 4M0 -.5L6 4' + ring(0, -6, 2.1) + ring(-6.5, 5.5, 2.1) + ring(6.5, 5.5, 2.1) },
    { id: 'hooks', name: 'Hooks', icon: 'M2.5 -5.5v8a4.2 4.2 0 1 1 -8.4 0v-1.5' + ring(2.5, -7.3, 1.8) },
  ];

  const FILES = new Set(['kubeclaw/read_attachment', 'kubeclaw/list_attachments', 'kubeclaw/read_message']);
  const SHELL = new Set(['kubeclaw/sandbox_exec']);
  const AGENT_RUN = new Set(['kubeclaw/start_agent', 'kubeclaw/run_agent']);
  const AGENT_TASK = new Set(['kubeclaw/list_tasks', 'kubeclaw/cancel_task', 'kubeclaw/join_tasks', 'kubeclaw/task_result']);
  const AGENT_SCHED = new Set(['kubeclaw/schedule_turn', 'kubeclaw/list_schedules', 'kubeclaw/cancel_schedule']);

  // Rows 1-6 of the station table, first match wins; row 7 (everything else) is the default, network.
  const PATTERNS = [
    { row: 1, match: (t) => FILES.has(t), station: 'files' },
    { row: 2, match: (t) => SHELL.has(t), station: 'shell' },
    { row: 3, match: (t) => AGENT_RUN.has(t), station: 'agents' },
    { row: 4, match: (t) => AGENT_TASK.has(t), station: 'agents' },
    { row: 5, match: (t) => AGENT_SCHED.has(t), station: 'agents' },
    { row: 6, match: (t) => t.startsWith('rag__'), station: 'memory' },
  ];
  const DEFAULT_STATION = 'network';

  function stationOf(tool) {
    if (typeof tool !== 'string' || tool === '') return DEFAULT_STATION;
    for (const p of PATTERNS) if (p.match(tool)) return p.station;
    return DEFAULT_STATION;
  }

  // Event-driven placement. `from` is where a pulse starts: an event with a run_id leaves the Agents station.
  function eventPlacement(ev) {
    const e = ev && typeof ev === 'object' ? ev : {};
    let station = DEFAULT_STATION;
    let from = 'core';
    switch (e.kind) {
      case 'turn.started':
        station = 'you';
        from = 'inbound';
        break;
      case 'turn.ended':
      case 'approval.created':
      case 'approval.resolved':
        station = 'you';
        from = 'inbound';
        break;
      case 'model.started':
      case 'model.finished':
        station = 'model';
        break;
      case 'run.started':
      case 'run.ended':
        station = 'agents';
        break;
      case 'tool.started':
        station = stationOf(e.tool);
        break;
      case 'tool.finished':
        station = e.refused_by === 'guard' ? 'hooks' : stationOf(e.tool);
        break;
      case 'task.started':
        station = e.source === 'agent' ? 'agents' : e.source === 'capability' || e.source === 'job' ? stationOf(e.tool) : DEFAULT_STATION;
        break;
      default:
        break;
    }
    if (typeof e.run_id === 'string' && e.run_id !== '') from = 'agents';
    return { station, from };
  }

  return { STATIONS, PATTERNS, stationOf, eventPlacement };
});

// Board reducer for the activity view: turns core activity events into a station-map board (entries, per-station
// counts and faults, subagent runs, background tasks, context fill), plus the turn-list helpers and the clock skew.
// Derived from lot-map (MIT), see THIRD_PARTY_NOTICES.md. The Board/Entry shapes follow lot-map's types/index.d.ts and its hooks/classify.ts semantics (a status per entry,
// counts per station, faults since the last message), reworked for kubeclaw's event kinds.
// Pure, no DOM: runs in the browser (global KCAActivityBoard) and under `node --test`.
(function (root, factory) {
  const stations = typeof module === 'object' && module.exports ? require('./activity-stations.js') : root.KCAActivityStations;
  const api = factory(stations);
  if (typeof module === 'object' && module.exports) module.exports = api;
  else root.KCAActivityBoard = api;
})(typeof self !== 'undefined' ? self : this, function (stations) {
  'use strict';

  const MAX_ENTRIES = 500;
  const MAX_STRING = 2000; // names, labels, ids
  const MAX_DETAIL = 4096; // core cuts detail at 4096 bytes, so a legitimate value is never shortened here
  const DEEP_LINK = /^[A-Za-z0-9_-]{1,128}$/; // same set as render.js deepLinkId
  const ID_RE = /^([0-9A-Za-z]+)-(\d+)$/;
  const TURN_LABELS = { inbound: 'Message', scheduled: 'Scheduled turn', task_result: 'Task result', agent_run: 'Subagent run' };
  const RUN_STATUS = {
    completed: 'ok', waiting: 'ok', cancelled: 'block', max_iterations: 'block', context_exhausted: 'block', timed_out: 'block', failed: 'err',
  };
  const TASK_STATUS = { completed: 'ok', failed: 'err', timed_out: 'err', cancelled: 'block' };
  const FAIL_OUTCOMES = new Set(['failed', 'refused', 'timed_out']);
  const NO_RESULT = ' (no result recorded)';

  const isObj = (v) => v !== null && typeof v === 'object';
  const num = (v) => (typeof v === 'number' && Number.isFinite(v) ? v : null);
  const str = (v, max) => (typeof v === 'string' ? (v.length > (max || MAX_STRING) ? v.slice(0, max || MAX_STRING) : v) : null);
  // The refusals a failed tool call ran into: a count of at least 1 and up to 5 items; anything else is ignored.
  function egressOf(v) {
    const count = isObj(v) ? v.count : null;
    if (!Number.isSafeInteger(count) || count < 1) return null;
    const items = [];
    if (Array.isArray(v.items)) {
      for (const it of v.items) {
        if (items.length >= 5) break;
        if (!isObj(it)) continue;
        // `dest` is only there at the detail level; an item needs it or a reason to be worth showing.
        const dest = str(it.dest, 255) || null;
        const reason = str(it.reason, 32) || '';
        if (dest === null && reason === '') continue;
        items.push({ dest, reason, source: str(it.source, 32) || '' });
      }
    }
    return { count, items };
  }
  const has = (o, k) => Object.prototype.hasOwnProperty.call(o, k);

  function timeOf(v) {
    if (typeof v === 'number') return Number.isFinite(v) ? v : null;
    if (typeof v === 'string') {
      const t = Date.parse(v);
      return Number.isFinite(t) ? t : null;
    }
    return null;
  }

  function parseId(id) {
    const m = ID_RE.exec(typeof id === 'string' ? id : '');
    if (!m) return null;
    const seq = Number(m[2]);
    return Number.isSafeInteger(seq) ? { epoch: m[1], seq } : null;
  }

  function newerThan(id, lastId) {
    const a = parseId(id);
    if (!a) return false;
    if (lastId === null || lastId === undefined) return true;
    const b = parseId(lastId);
    if (!b) return true;
    return a.epoch === b.epoch && a.seq > b.seq;
  }

  function createBoard(summary) {
    const turn = isObj(summary) ? summary : {};
    return {
      turn,
      epoch: null,
      lastId: null,
      lastAt: timeOf(turn.started_at) || 0,
      entries: [],
      counts: {},
      faults: {},
      agents: [],
      runs: {},
      tasks: {},
      context: undefined,
      model: str(turn.model) || undefined,
      tokens: { in: 0, out: 0 },
      // Core's summary carries the count of dropped events (a number); a boolean is accepted too.
      dropped: typeof turn.dropped === 'number' ? turn.dropped > 0 : turn.dropped === true,
      endSeen: false,
      evicted: false,
      trimmed: false,
      outcome: null,
      endedAt: null,
      parked: false,
    };
  }

  // ---- helpers over a board ----------------------------------------------------------------

  const find = (b, kind, id) => b.entries.find((e) => e.kind === kind && e.id === id);
  const bump = (m, k, d) => {
    m[k] = Math.max(0, (m[k] || 0) + d);
  };

  function push(b, e) {
    b.entries.push(e);
    return e;
  }

  function trim(b) {
    while (b.entries.length > MAX_ENTRIES) {
      const i = b.entries.findIndex((e) => e.status !== 'run' && e.status !== 'wait');
      if (i < 0) return;
      b.entries.splice(i, 1);
      b.trimmed = true;
    }
  }

  function runOf(ev) {
    return typeof ev.run_id === 'string' && ev.run_id !== '' ? str(ev.run_id) : null;
  }

  function baseEntry(ctx, kind, id, status, label) {
    const e = {
      id,
      kind,
      station: ctx.place.station,
      from: ctx.place.from,
      label: str(label),
      startedAt: ctx.at,
      status,
    };
    const run = runOf(ctx.ev);
    if (run) e.agentId = run;
    return e;
  }

  function closed(e, at) {
    e.endedAt = at;
    return e;
  }

  function setDetail(e, fields) {
    const d = e.detail || {};
    let any = false;
    for (const [src, dst, kind] of fields) {
      const v = fields.ev[src];
      if (kind === 'string' && typeof v === 'string') d[dst] = str(v, MAX_DETAIL);
      else if (kind === 'bool' && typeof v === 'boolean') d[dst] = v;
      else continue;
      any = true;
    }
    if (any) e.detail = d;
  }
  const TOOL_START_DETAIL = (ev) => Object.assign([['rationale', 'rationale', 'string'], ['arguments_json', 'argumentsJson', 'string'], ['arguments_truncated', 'argumentsTruncated', 'bool']], { ev });
  const TOOL_END_DETAIL = (ev) => Object.assign([['result_text', 'resultText', 'string'], ['result_truncated', 'resultTruncated', 'bool']], { ev });

  // The board is parked while any open approval wait is.
  function refreshParked(b) {
    b.parked = b.entries.some((x) => x.kind === 'approval' && x.status === 'wait' && x.parked === true);
  }

  function fault(b, station) {
    bump(b.faults, station, 1);
  }

  // A call without a numeric model_call gets an id from its seq, so a second one is not folded into the first.
  function modelId(ev, seq) {
    const n = num(ev.model_call);
    return 'm' + (runOf(ev) || '') + ':' + (n === null ? 's' + seq : n);
  }

  // A finish that arrives after turn.ended closed the entry as "(no result recorded)" makes that note untrue.
  function dropNoResult(e) {
    if (e.noResult === true) {
      if (typeof e.label === 'string' && e.label.endsWith(NO_RESULT)) e.label = e.label.slice(0, -NO_RESULT.length);
      e.noResult = false;
    }
  }

  // Core marks a stored event whose detail it removed to save memory.
  function markDropped(e, ev) {
    if (ev.detail_dropped === true) e.detailDropped = true;
  }

  function closeModel(b, ctx, e) {
    const ev = ctx.ev;
    dropNoResult(e);
    markDropped(e, ev);
    e.status = 'ok';
    e.endedAt = ctx.at;
    const tin = num(ev.input_tokens);
    const tout = num(ev.output_tokens);
    e.tokens = { in: tin, out: tout };
    if (tin !== null) b.tokens.in += tin;
    if (tout !== null) b.tokens.out += tout;
    const win = num(b.turn.context_window_tokens);
    // The context ring is the main loop's; a subagent's input says nothing about it.
    if (!runOf(ev) && tin !== null && win !== null && tin > 0 && win > 0) b.context = Math.min(100, (tin / win) * 100);
  }

  // A run entry sits where its parent run put it: core tags run.started/run.ended with the run's OWN id, so the
  // envelope run_id says nothing about nesting; parent_run_id (null: the main loop) does.
  function runEntry(ctx, id, status, label, parent) {
    const e = baseEntry(ctx, 'run', 'r:' + id, status, label);
    delete e.agentId;
    e.from = 'core';
    if (parent && parent !== id) {
      e.agentId = parent;
      e.from = 'agents';
    }
    return e;
  }

  // ---- handlers ----------------------------------------------------------------------------

  const handlers = {
    'turn.started'(b, ctx) {
      const ev = ctx.ev;
      if (isObj(ev.turn)) {
        b.turn = ev.turn;
        const m = str(ev.turn.model);
        if (m) b.model = m;
      }
      b.faults = {};
      const label = TURN_LABELS[b.turn.kind] || 'Message';
      const old = find(b, 'turn', 'turn');
      if (old) {
        old.label = label;
        old.startedAt = ctx.at;
      } else {
        push(b, closed(baseEntry(ctx, 'turn', 'turn', 'ok', label), ctx.at));
      }
    },

    'model.started'(b, ctx) {
      const ev = ctx.ev;
      const id = modelId(ev, ctx.seq);
      if (find(b, 'model', id)) return;
      const model = str(ev.model);
      if (model && !runOf(ev)) b.model = model;
      push(b, baseEntry(ctx, 'model', id, 'run', model || 'Model call'));
      bump(b.counts, 'model', 1);
    },

    'model.finished'(b, ctx) {
      const id = modelId(ctx.ev, ctx.seq);
      let e = find(b, 'model', id);
      if (!e) e = push(b, baseEntry(ctx, 'model', id, 'ok', 'Model call'));
      closeModel(b, ctx, e);
    },

    'tool.started'(b, ctx) {
      const ev = ctx.ev;
      const tool = str(ev.tool);
      const callId = str(ev.call_id);
      const e = baseEntry(ctx, 'tool', callId || 'x:' + ctx.seq, callId ? 'run' : 'ok', tool || 'tool');
      if (tool) e.tool = tool;
      const via = str(ev.via);
      if (via) e.via = via;
      if (callId && find(b, 'tool', callId)) return;
      if (!callId) closed(e, ctx.at);
      setDetail(e, TOOL_START_DETAIL(ev));
      markDropped(e, ev);
      push(b, e);
      bump(b.counts, e.station, 1);
    },

    'tool.finished'(b, ctx) {
      const ev = ctx.ev;
      const callId = str(ev.call_id);
      let e = callId ? find(b, 'tool', callId) : null;
      const guard = ev.refused_by === 'guard';
      if (!e) {
        const tool = str(ev.tool);
        e = baseEntry(ctx, 'tool', callId || 'x:' + ctx.seq, 'ok', tool || 'tool');
        if (tool) e.tool = tool;
        push(b, e);
        bump(b.counts, e.station, 1);
      }
      const refused = str(ev.refused_by);
      dropNoResult(e);
      markDropped(e, ev);
      e.status = ev.ok === true ? 'ok' : refused ? 'block' : 'err';
      e.endedAt = ctx.at;
      e.code = str(ev.code);
      e.refusedBy = refused;
      const egress = egressOf(ev.egress_denied);
      if (egress) e.egressDenied = egress;
      if (str(ev.via)) e.via = str(ev.via);
      if (guard && e.station !== 'hooks') {
        bump(b.counts, e.station, -1);
        e.station = 'hooks';
        bump(b.counts, 'hooks', 1);
      }
      setDetail(e, TOOL_END_DETAIL(ev));
      if (e.status !== 'ok') fault(b, e.station);
    },

    'approval.created'(b, ctx) {
      // The approval is nested under `approval` as a restricted view; its `id` is there for the owner only.
      const ev = isObj(ctx.ev.approval) ? ctx.ev.approval : {};
      const apId = typeof ev.id === 'string' && DEEP_LINK.test(ev.id) ? ev.id : null;
      const tool = str(ev.tool) || 'tool';
      const e = baseEntry(ctx, 'approval', 'a:' + (apId || ctx.seq), 'wait', 'Waiting for approval: ' + tool);
      e.tool = tool;
      if (apId) e.approvalId = apId;
      const exp = timeOf(ev.expires_at);
      if (exp !== null) e.expiresAt = exp;
      e.parked = ev.parked === true;
      push(b, e);
      refreshParked(b);
    },

    'approval.resolved'(b, ctx) {
      const ev = isObj(ctx.ev.approval) ? ctx.ev.approval : {};
      const tool = str(ev.tool);
      let e = null;
      if (typeof ev.id === 'string' && DEEP_LINK.test(ev.id)) {
        e = b.entries.find((x) => x.kind === 'approval' && x.status === 'wait' && x.approvalId === ev.id) || null;
      }
      if (!e && tool) e = b.entries.find((x) => x.kind === 'approval' && x.status === 'wait' && x.tool === tool) || null;
      // A decision that arrives after turn.ended lands on the wait that turn.ended closed (E8).
      if (!e && b.turn && b.turn.status === 'ended' && typeof ev.id === 'string' && DEEP_LINK.test(ev.id)) {
        e = b.entries.find((x) => x.kind === 'approval' && x.awaitingDecision === true && x.approvalId === ev.id) || null;
      }
      if (!e) {
        e = baseEntry(ctx, 'approval', 'a:' + ctx.seq, 'wait', 'Approval: ' + (tool || 'tool'));
        if (tool) e.tool = tool;
        push(b, e);
      }
      e.status = ev.status === 'approved' ? 'ok' : 'block';
      e.endedAt = ctx.at;
      e.awaitingDecision = false;
      const state = str(ev.status, 40);
      if (state) e.state = state;
      refreshParked(b);
    },

    'run.started'(b, ctx) {
      const ev = ctx.ev;
      const r = isObj(ev.run) ? ev.run : {};
      const id = str(r.id) || runOf(ev);
      if (!id) return;
      const profile = str(r.profile) || 'agent';
      const mode = str(r.mode) || '';
      b.runs[id] = { profile, mode, status: null };
      if (!b.agents.includes(id)) b.agents.push(id);
      if (find(b, 'run', 'r:' + id)) return;
      push(b, runEntry(ctx, id, 'run', mode ? profile + ' (' + mode + ')' : profile, str(ev.parent_run_id)));
    },

    'run.ended'(b, ctx) {
      const ev = ctx.ev;
      const id = runOf(ev) || (isObj(ev.run) ? str(ev.run.id) : null);
      if (!id) return;
      const status = str(ev.status) || '';
      const mapped = has(RUN_STATUS, status) ? RUN_STATUS[status] : 'ok';
      b.agents = b.agents.filter((x) => x !== id);
      if (b.runs[id]) b.runs[id].status = status;
      else b.runs[id] = { profile: 'agent', mode: '', status };
      let e = find(b, 'run', 'r:' + id);
      if (!e) e = push(b, runEntry(ctx, id, 'ok', 'agent', null));
      e.status = mapped;
      e.endedAt = ctx.at;
      if (mapped !== 'ok') fault(b, e.station);
    },

    'task.started'(b, ctx) {
      const ev = ctx.ev;
      const id = str(ev.task_id);
      if (!id) return;
      const tool = str(ev.tool);
      const source = str(ev.source);
      const label = tool || (source === 'agent' ? 'Background agent' : 'Background task');
      b.tasks[id] = { startedAt: ctx.at, source, tool, station: ctx.place.station, settled: null, settledAt: null };
      if (find(b, 'task', 't:' + id)) return;
      const e = baseEntry(ctx, 'task', 't:' + id, 'open', label);
      if (tool) e.tool = tool;
      push(b, e);
    },

    'task.settled'(b, ctx) {
      const ev = ctx.ev;
      const id = str(ev.task_id);
      if (!id) return;
      const status = str(ev.status) || '';
      const mapped = has(TASK_STATUS, status) ? TASK_STATUS[status] : 'ok';
      const t = b.tasks[id];
      if (t) {
        t.settled = status;
        t.settledAt = ctx.at;
      }
      let e = find(b, 'task', 't:' + id);
      if (!e) {
        e = baseEntry(ctx, 'task', 't:' + id, 'ok', 'Background task');
        if (t) e.station = t.station;
        push(b, e);
      }
      e.status = mapped;
      e.endedAt = ctx.at;
      e.taskStatus = status;
      if (mapped !== 'ok') fault(b, e.station);
    },

    'turn.ended'(b, ctx) {
      const ev = ctx.ev;
      const outcome = str(ev.outcome) || '';
      b.endSeen = true;
      b.outcome = outcome || null;
      const endedAt = timeOf(ev.ended_at);
      b.endedAt = endedAt !== null ? endedAt : ctx.at;
      b.turn = Object.assign({}, b.turn, { status: 'ended', outcome: b.outcome });
      if (endedAt !== null) b.turn.ended_at = typeof ev.ended_at === 'string' ? str(ev.ended_at) : endedAt;
      for (const k of ['model_calls', 'input_tokens', 'output_tokens']) {
        const n = num(ev[k]);
        if (n !== null) b.turn[k] = n;
      }
      for (const e of b.entries) {
        if ((e.kind === 'model' || e.kind === 'tool') && e.status === 'run') {
          e.status = 'ok';
          e.endedAt = ctx.at;
          e.label = (e.label || '') + NO_RESULT;
          e.noResult = true;
        }
      }
      // Core drops later events for an ended turn, so a decision that never came would leave its wait open forever.
      if (outcome !== 'completed') {
        for (const e of b.entries) {
          if (e.kind === 'approval' && e.status === 'wait') {
            e.status = 'block';
            e.endedAt = ctx.at;
            // Core resolves such an approval after the end (E8), so the page keeps listening for it.
            e.awaitingDecision = true;
          }
        }
        refreshParked(b);
      }
      const you = (status, label, mark) => {
        const e = closed(baseEntry(ctx, 'turn', 'turn:end', status, label), ctx.at);
        e.station = 'you';
        e.from = 'inbound';
        if (mark) e.mark = mark;
        if (find(b, 'turn', 'turn:end')) b.entries = b.entries.filter((x) => x.id !== 'turn:end');
        push(b, e);
      };
      if (outcome === 'completed') you('ok', 'Answer ready', 'done');
      else if (FAIL_OUTCOMES.has(outcome)) {
        you('err', 'Turn ' + outcome.replace('_', ' '));
        fault(b, 'you');
      } else if (outcome === 'cancelled') you('ok', 'Cancelled');
    },
  };

  // Notices are idempotent flags. They are never stored, so their body has no event id (the `id:` line of the frame is the
  // newest stored event's, which the browser keeps for `Last-Event-ID`).
  const flags = {
    'turn.dropped'(b) {
      b.dropped = true;
      for (const e of b.entries) {
        delete e.detail;
        e.detailDropped = true;
      }
    },
    'turn.evicted'(b) {
      b.evicted = true;
    },
  };

  // Stream control events the page handles itself; they never reach the reducer.
  const NOT_INPUT = new Set(['snapshot', 'reset', 'session_expired']);

  // Core erratum E8: an ended turn accepts only task.settled, approval.resolved and tool.finished for a call still open.
  function acceptedAfterEnd(board, ev) {
    if (ev.kind === 'task.settled' || ev.kind === 'approval.resolved') return true;
    if (ev.kind !== 'tool.finished') return false;
    const e = typeof ev.call_id === 'string' ? find(board, 'tool', ev.call_id) : null;
    return !!e && e.noResult === true;
  }

  function apply(board, ev) {
    if (!isObj(ev) || typeof ev.kind !== 'string') return 'duplicate';
    if (has(flags, ev.kind)) {
      flags[ev.kind](board);
      return 'applied';
    }
    if (NOT_INPUT.has(ev.kind)) return 'duplicate';
    const id = parseId(ev.id);
    if (!id) return 'duplicate';
    if (board.epoch !== null && id.epoch !== board.epoch) return 'epoch';
    const last = board.lastId === null ? null : parseId(board.lastId);
    if (last && id.seq <= last.seq) return 'duplicate';
    // Only events that come after turn.ended itself are limited: a GET of an ended turn replays the whole history.
    if (board.endSeen && !acceptedAfterEnd(board, ev)) return 'duplicate';
    board.epoch = id.epoch;
    board.lastId = ev.id;
    const at = timeOf(ev.at);
    const ctx = { ev, seq: id.seq, at: at !== null ? at : board.lastAt, place: stations.eventPlacement(ev) };
    board.lastAt = ctx.at;
    if (has(handlers, ev.kind)) handlers[ev.kind](board, ctx);
    trim(board);
    return 'applied';
  }

  // Whether the page still wants live events for this board: the turn runs, or it ended with work still open (a task
  // without a settle, an approval waiting, a tool call closed as "no result recorded"), which core may still report.
  function needsLive(board) {
    if (!isObj(board) || !isObj(board.turn) || board.turn.status !== 'ended') return true;
    return (Array.isArray(board.entries) ? board.entries : []).some(
      (e) =>
        (e.kind === 'task' && e.status === 'open') ||
        (e.kind === 'approval' && (e.status === 'wait' || e.awaitingDecision === true)) ||
        (e.kind === 'tool' && (e.status === 'run' || e.noResult === true)),
    );
  }

  function reduce(board, ev) {
    const copy = structuredClone(board);
    apply(copy, ev);
    return copy;
  }

  function ingest(board, events) {
    const list = (Array.isArray(events) ? events : [])
      .map((e) => ({ e, id: parseId(isObj(e) ? e.id : null) }))
      .filter((x) => x.id)
      .sort((a, b) => a.id.seq - b.id.seq);
    let status = 'ok';
    for (const x of list) if (apply(board, x.e) === 'epoch') status = 'epoch';
    return { board, status };
  }

  // ---- turn list ---------------------------------------------------------------------------

  function applyListEvent(items, ev) {
    const list = (Array.isArray(items) ? items : []).filter(isObj);
    if (!isObj(ev) || typeof ev.kind !== 'string') return list.slice();
    const tid = typeof ev.turn_id === 'string' ? ev.turn_id : null;
    if (ev.kind === 'turn.started') {
      const s = ev.turn;
      if (!isObj(s) || typeof s.id !== 'string') return list.slice();
      return [s, ...list.filter((x) => x.id !== s.id)];
    }
    if (ev.kind === 'turn.evicted') return list.filter((x) => x.id !== tid);
    const patch = (s) => {
      const n = (k) => (Number.isFinite(s[k]) ? s[k] : 0);
      switch (ev.kind) {
        case 'turn.ended': {
          const o = Object.assign({}, s, { status: 'ended', outcome: str(ev.outcome) });
          if (typeof ev.ended_at === 'string') o.ended_at = str(ev.ended_at);
          o.open_tools = 0;
          for (const k of ['model_calls', 'input_tokens', 'output_tokens']) if (num(ev[k]) !== null) o[k] = ev[k];
          return o;
        }
        case 'model.finished':
          return Object.assign({}, s, { model_calls: n('model_calls') + 1 });
        case 'tool.started':
          return Object.assign({}, s, { open_tools: n('open_tools') + 1 });
        case 'tool.finished':
          return Object.assign({}, s, { open_tools: Math.max(0, n('open_tools') - 1) });
        case 'approval.created':
          return Object.assign({}, s, { pending_approvals: n('pending_approvals') + 1 });
        case 'approval.resolved':
          return Object.assign({}, s, { pending_approvals: Math.max(0, n('pending_approvals') - 1) });
        default:
          return s;
      }
    };
    return list.map((s) => (tid !== null && s.id === tid ? patch(s) : s));
  }

  function startedMs(s) {
    return timeOf(s.started_at) || 0;
  }
  const isLive = (s) => s.status === 'running';

  function groupTurns(items) {
    const list = (Array.isArray(items) ? items : []).filter((s) => isObj(s) && typeof s.id === 'string');
    const byId = new Map();
    for (const s of list) if (!byId.has(s.id)) byId.set(s.id, s);
    // The root of each turn: follow parent_turn_id while the parent is listed; a cycle makes the turn its own root.
    const rootOf = (s) => {
      const seen = new Set([s.id]);
      let cur = s;
      while (typeof cur.parent_turn_id === 'string' && byId.has(cur.parent_turn_id)) {
        const p = byId.get(cur.parent_turn_id);
        if (seen.has(p.id)) return s;
        seen.add(p.id);
        cur = p;
      }
      return cur;
    };
    const order = (a, b) => (isLive(b) - isLive(a)) || startedMs(b) - startedMs(a);
    const groups = new Map();
    const roots = new Map(); // root turn_id -> {turn, children}
    for (const s of list) {
      if (byId.get(s.id) !== s) continue;
      const r = rootOf(s);
      if (!roots.has(r.id)) roots.set(r.id, { turn: r, children: [] });
      if (r !== s) roots.get(r.id).children.push(s);
    }
    for (const r of roots.values()) {
      const key = String(r.turn.channel_instance || '') + '\u0000' + String(r.turn.conversation_ref || '');
      if (!groups.has(key)) {
        groups.set(key, {
          channel_instance: r.turn.channel_instance || '',
          conversation_ref: r.turn.conversation_ref || '',
          conversation_kind: r.turn.conversation_kind,
          roots: [],
        });
      }
      groups.get(key).roots.push(r);
    }
    const out = [];
    for (const g of groups.values()) {
      g.roots.sort((a, b) => order(a.turn, b.turn));
      const turns = [];
      const all = [];
      for (const r of g.roots) {
        turns.push({ turn: r.turn, depth: 0 });
        all.push(r.turn);
        for (const c of r.children.sort(order)) {
          turns.push({ turn: c, depth: 1 });
          all.push(c);
        }
      }
      const live = all.filter(isLive);
      out.push({
        channel_instance: g.channel_instance,
        conversation_ref: g.conversation_ref,
        conversation_kind: g.conversation_kind,
        turns,
        _live: live.length > 0,
        _newestLive: live.reduce((m, s) => Math.max(m, startedMs(s)), 0),
        _newest: all.reduce((m, s) => Math.max(m, startedMs(s)), 0),
      });
    }
    out.sort((a, b) => (b._live - a._live) || b._newestLive - a._newestLive || b._newest - a._newest);
    for (const g of out) {
      delete g._live;
      delete g._newestLive;
      delete g._newest;
    }
    return out;
  }

  // ---- clock skew --------------------------------------------------------------------------

  const SKEW_WINDOW = 5;
  const SKEW_LIMIT = 60000;

  function makeSkew() {
    const samples = [];
    return {
      push(atMs, clockMs) {
        if (!Number.isFinite(atMs) || !Number.isFinite(clockMs)) return;
        samples.push(clockMs - atMs);
        if (samples.length > SKEW_WINDOW) samples.shift();
      },
      value() {
        if (samples.length === 0) return 0;
        return Math.max(-SKEW_LIMIT, Math.min(SKEW_LIMIT, Math.min(...samples)));
      },
    };
  }

  return { createBoard, apply, reduce, needsLive, ingest, parseId, newerThan, applyListEvent, groupTurns, makeSkew, MAX_ENTRIES };
});

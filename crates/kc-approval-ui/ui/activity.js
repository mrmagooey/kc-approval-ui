// The Activity tab: DOM wiring for the turn list and the turn view (station map above a feed), the stream and fetch
// lifecycle, polling when the stream is refused, and the disabled and error states. Everything shown is built with
// createElement and textContent; every string from the API goes through escapeInvisible first. The pure parts live in
// activity-board.js (reducer), activity-feed.js (rows) and activity-map.js (SVG).
(function (root) {
  'use strict';
  const R = root.KCARender;
  const KS = root.KCAStream;
  const B = root.KCAActivityBoard;
  const F = root.KCAActivityFeed;
  const M = root.KCAActivityMap;
  const doc = root.document;
  const $ = (id) => doc.getElementById(id);

  // The resource events of the activity stream (stream.js adds `snapshot`, `reset` and `session_expired`).
  const STREAM_EVENTS = [
    'turn.started', 'turn.ended', 'model.started', 'model.finished', 'tool.started', 'tool.finished',
    'approval.created', 'approval.resolved', 'run.started', 'run.ended', 'task.started', 'task.settled',
    'turn.dropped', 'turn.evicted',
  ];
  const LIST_KINDS = new Set([
    'turn.started', 'turn.ended', 'model.finished', 'tool.started', 'tool.finished', 'approval.created', 'approval.resolved', 'turn.evicted',
  ]);
  const DEFAULT_TIMING = { pollMs: 3000, retryMs: 60000, unavailableMs: 5000, rebuildMs: 250, runningRebuildMs: 1000 };
  const BACKOFF_MAX_MS = 30000;
  const AGE_MS = 10000;
  const LIST_LIMIT = 100;
  const RELATED_MAX = 500;
  const MAX_PAGES = 10;
  const MAX_BUFFER = 5000;
  const KIND_WORDS = { inbound: 'Message', scheduled: 'Scheduled turn', task_result: 'Task result', agent_run: 'Subagent run' };
  const GLYPHS = { ok: '✓', done: '✓', err: '✗', block: '⊘', run: '…', clock: '◔', wait: '⏸', open: '○' };

  const COPY = {
    loading: 'Loading activity...',
    empty: 'No recent turns. Turns appear here while they run and are kept in memory for a short while.',
    notFound: 'That turn was not found. It may have ended and been removed, or you may not be allowed to see it.',
    noDetails: 'Details are not available for this turn.',
    paused: 'live updates paused (too many open tabs)',
    down: 'Activity is unavailable right now. Retrying.',
    dropped: 'Some detail was removed to save memory.',
    evicted: 'This turn was removed from memory.',
    droppedRow: 'detail removed to save memory',
  };

  const st = { hooks: { expired: () => {} }, cur: null, mq: null, still: false, ageTimer: 0, seq: 0, ended: new Set() };

  // ---- small helpers ------------------------------------------------------------------------

  function timing() {
    try {
      if (root.localStorage && root.localStorage.getItem('kca.testTiming') && root.KCA_ACTIVITY_TIMING) {
        return Object.assign({}, DEFAULT_TIMING, root.KCA_ACTIVITY_TIMING);
      }
    } catch (_) {
      /* storage unavailable: defaults */
    }
    return DEFAULT_TIMING;
  }

  const S = (v) => R.escapeInvisible(String(v));
  const clip = (v, n) => S(R.clip(String(v), n));

  function el(tag, cls, text) {
    const e = doc.createElement(tag);
    if (cls) e.className = cls;
    if (text !== undefined) e.textContent = text;
    return e;
  }

  function tid(node, id) {
    node.setAttribute('data-testid', id);
    return node;
  }

  // Multi-line API text: invisible and bidi characters become visible escapes, line breaks stay.
  function safeLines(text) {
    return String(text).split(/\r?\n/).map((l) => R.escapeInvisible(l)).join('\n');
  }

  function parseJson(text) {
    try {
      return JSON.parse(text);
    } catch (_) {
      return null;
    }
  }

  function timeMs(v) {
    if (typeof v === 'number') return Number.isFinite(v) ? v : null;
    if (typeof v === 'string') {
      const t = Date.parse(v);
      return Number.isFinite(t) ? t : null;
    }
    return null;
  }

  const isUuid = (s) => typeof s === 'string' && R.activityLinkId('#turn=' + s) !== null;
  const count = (v) => (Number.isFinite(v) && v > 0 ? Math.floor(v) : 0);
  const kindWord = (k) => (Object.prototype.hasOwnProperty.call(KIND_WORDS, k) ? KIND_WORDS[k] : 'Turn');

  async function fetchJson(path, signal) {
    let r;
    try {
      r = await root.fetch(path, { credentials: 'same-origin', signal });
    } catch (_) {
      return { status: 0, text: '', body: null };
    }
    let text = '';
    try {
      text = await r.text();
    } catch (_) {
      return { status: 0, text: '', body: null };
    }
    if (r.status === 401) {
      st.hooks.expired();
      return { status: 401, text, body: null };
    }
    return { status: r.status, text, body: parseJson(text) };
  }

  // GET a list and follow `next_cursor` (an opaque string; core pages at `limit` 1..500, default 100) until `max` items are held, the
  // cursor is spent or repeats, or a page fails: the first failing page is returned as it came, a good run as the first page with
  // every item concatenated. At most MAX_PAGES requests.
  async function fetchPages(path, signal, max) {
    const sep = path.includes('?') ? '&' : '?';
    let first = null;
    let items = [];
    let cursor = null;
    const seen = new Set();
    for (let page = 0; page < MAX_PAGES; page++) {
      const r = await fetchJson(cursor === null ? path : path + sep + 'cursor=' + encodeURIComponent(cursor), signal);
      if (r.status !== 200 || !r.body || !Array.isArray(r.body.items)) return page === 0 ? r : first;
      if (first === null) first = r;
      items = items.concat(r.body.items);
      const next = typeof r.body.next_cursor === 'string' && r.body.next_cursor !== '' ? r.body.next_cursor : null;
      if (next === null || seen.has(next) || items.length >= max) break;
      seen.add(next);
      cursor = next;
    }
    return { status: 200, text: '', body: Object.assign({}, first.body, { items: items.slice(0, max) }) };
  }

  const codeOf = (r) => (r.body && typeof r.body.code === 'string' ? r.body.code : '');

  // ---- view plumbing ------------------------------------------------------------------------

  const alive = (v) => st.cur === v && !v.dead;

  function setTimer(v, fn, ms) {
    const t = root.setTimeout(() => {
      v.timers.delete(t);
      if (alive(v)) fn();
    }, ms);
    v.timers.add(t);
    return t;
  }

  function clearTimer(v, t) {
    if (t) {
      root.clearTimeout(t);
      v.timers.delete(t);
    }
  }

  function note(v, key, text) {
    v.notes[key] = text || '';
    const n = $('activity-notice');
    const all = Object.values(v.notes).filter(Boolean).join(' ');
    n.textContent = all;
    n.hidden = !all;
  }

  function setConn(state) {
    const c = $('activity-conn');
    c.hidden = !state;
    if (state) {
      c.textContent = state;
      c.setAttribute('data-state', state);
    }
  }

  function showPanel(which) {
    $('activity-disabled').hidden = which !== 'disabled';
    $('activity-list').hidden = which !== 'list';
    $('turn-view').hidden = which !== 'turn';
  }

  function backLink() {
    const a = el('a', 'back-link', 'All activity');
    a.href = '#activity';
    return tid(a, 'back-link');
  }

  function teardown(v) {
    if (!v) return;
    v.dead = true;
    if (v.es) v.es.close();
    v.es = null;
    for (const t of v.timers) root.clearTimeout(t);
    v.timers.clear();
    if (v.runT) root.clearInterval(v.runT);
    v.runT = 0;
    if (v.abort) v.abort.abort();
    if (st.cur === v) st.cur = null;
  }

  function toDisabled(v) {
    teardown(v);
    st.cur = null;
    note(v, 'poll', '');
    note(v, 'down', '');
    setConn('');
    $('activity-list').replaceChildren();
    $('turn-view').replaceChildren();
    showPanel('disabled');
  }

  // ---- the stream ---------------------------------------------------------------------------

  // What a refused stream request said: EventSource hides the status, so ask once with fetch and abort at once.
  async function probe(url) {
    const r = await KS.probe(url);
    if (r.ok) return { status: 0, body: null };
    if (r.status === 401) st.hooks.expired();
    return { status: r.status, body: r.body };
  }

  // Opens the stream with the shared client (stream.js). The browser reconnects by itself and sends the last id, so a dropped
  // connection resumes; a `reset` is followed by a fresh `snapshot` on the same stream.
  function openStream(v, url, h) {
    const ctl = KS.open({
      url,
      events: STREAM_EVENTS,
      onOpen: () => {
        if (alive(v)) h.open();
      },
      onReconnecting: () => {
        if (alive(v)) h.reconnecting();
      },
      onRefused: () => {
        if (!alive(v)) return;
        probe(url).then((info) => {
          if (alive(v) && v.es === ctl) h.failed(info);
        });
      },
      onSnapshot: (d, info) => {
        if (alive(v)) h.snapshot(d, info);
      },
      onReset: (reason) => {
        if (alive(v)) h.reset(reason);
      },
      onExpired: () => {
        if (alive(v)) st.hooks.expired();
      },
      onEvent: (name, d) => {
        if (alive(v)) h.event(name, d, ctl);
      },
    });
    v.es = ctl;
    return ctl;
  }

  function stopStream(v) {
    if (v.es) v.es.close();
    v.es = null;
  }

  // A failed stream request: 429 polls, 404 disabled or missing ends, anything else retries with backoff.
  function streamFailed(v, info) {
    const code = info.body && typeof info.body.code === 'string' ? info.body.code : '';
    stopStream(v);
    if (info.status === 404 && code === 'activity_disabled') return toDisabled(v);
    if (info.status === 404) return v.gone();
    if (info.status === 429) return enterPolling(v);
    setConn('reconnecting');
    note(v, 'down', COPY.down);
    const wait = Math.min(BACKOFF_MAX_MS, timing().unavailableMs * Math.pow(2, v.backoff));
    v.backoff += 1;
    setTimer(v, () => v.restart(), wait);
  }

  function enterPolling(v) {
    // An ended turn with nothing open has nothing to poll or retry for.
    if (v.kind === 'turn' && v.board && !B.needsLive(v.board)) return;
    setConn('');
    note(v, 'down', '');
    note(v, 'poll', COPY.paused);
    const t = timing();
    if (!v.polling) {
      v.polling = true;
      const poll = async () => {
        v.pollT = 0;
        if (!v.polling || !alive(v)) return;
        await v.sync(true);
        if (v.polling && alive(v) && !v.stopPoll()) v.pollT = setTimer(v, poll, timing().pollMs);
      };
      v.pollT = setTimer(v, poll, t.pollMs);
    }
    clearTimer(v, v.retryT);
    v.retryT = setTimer(v, () => v.retryStream(), Math.round(t.retryMs * (0.8 + Math.random() * 0.4)));
  }

  function leavePolling(v) {
    v.polling = false;
    clearTimer(v, v.pollT);
    clearTimer(v, v.retryT);
    v.pollT = 0;
    v.retryT = 0;
    note(v, 'poll', '');
  }

  // ---- the turn list ------------------------------------------------------------------------

  function startList() {
    const v = {
      kind: 'list', key: 'list', dead: false, timers: new Set(), notes: {}, backoff: 0, polling: false, items: [], loaded: false,
      es: null, pollT: 0, retryT: 0, ageNodes: [], drawT: 0, abort: new AbortController(),
    };
    st.cur = v;
    showPanel('list');
    $('turn-view').replaceChildren();
    $('activity-notice').hidden = true;
    setConn('connecting');
    renderList(v);

    v.gone = () => {};
    v.stopPoll = () => false;
    v.sync = async (poll) => {
      const r = await fetchPages('/api/activity/turns?limit=' + LIST_LIMIT, v.abort.signal, LIST_LIMIT);
      if (!alive(v)) return 'dead';
      if (r.status === 200 && r.body && Array.isArray(r.body.items)) {
        v.items = r.body.items.slice(0, LIST_LIMIT);
        v.loaded = true;
        note(v, 'down', '');
        renderList(v);
        return 'ok';
      }
      if (r.status === 404 && codeOf(r) === 'activity_disabled') {
        toDisabled(v);
        return 'disabled';
      }
      if (r.status === 401) return 'dead';
      note(v, 'down', COPY.down);
      return 'down';
    };
    const stream = () => {
      stopStream(v);
      openStream(v, '/api/activity/events', {
        open: () => {
          v.backoff = 0;
          if (v.polling) {
            leavePolling(v);
            v.sync(false);
          }
          note(v, 'down', '');
          setConn('live');
        },
        reconnecting: () => setConn('reconnecting'),
        failed: (info) => streamFailed(v, info),
        // A snapshot replaces the list, including the one that follows a `reset`: nothing to fetch.
        snapshot: (d) => {
          if (Array.isArray(d.items)) {
            v.items = d.items.slice(0, LIST_LIMIT);
            v.loaded = true;
            renderList(v);
          }
        },
        reset: () => {},
        event: (name, d) => {
          if (LIST_KINDS.has(name)) {
            if (typeof d.kind !== 'string') d.kind = name;
            v.items = B.applyListEvent(v.items, d).slice(0, LIST_LIMIT);
            scheduleList(v);
          }
        },
      });
    };
    v.restart = () => {
      initial();
    };
    v.retryStream = () => stream();
    // The list first, then the stream: a deployment with activity off is told by the GET alone, and an unavailable
    // core is not opened a stream (whose open would clear the "unavailable" notice).
    const initial = async () => {
      const res = await v.sync(false);
      if (!alive(v)) return;
      if (res === 'ok') stream();
      else if (res === 'down') {
        const wait = Math.min(BACKOFF_MAX_MS, timing().unavailableMs * Math.pow(2, v.backoff));
        v.backoff += 1;
        setTimer(v, initial, wait);
      }
    };
    initial();
  }

  function scheduleList(v) {
    if (v.drawT) return;
    v.drawT = setTimer(v, () => {
      v.drawT = 0;
      renderList(v);
    }, 50);
  }

  function ageNode(v, cls, fn) {
    const n = el('span', cls, fn());
    v.ageNodes.push({ n, fn });
    return n;
  }

  function turnRow(v, s, depth, parentOf) {
    const id = typeof s.id === 'string' ? s.id.toLowerCase() : '';
    if (!isUuid(id)) return null;
    const live = s.status === 'running';
    const a = el('a', 'turn-row' + (depth > 0 ? ' nested' : ''));
    a.href = '#turn=' + id;
    tid(a, 'turn-row');
    a.setAttribute('data-turn', id);
    a.setAttribute('data-state', live ? 'running' : 'ended');
    const dot = el('span', 'state-dot' + (live ? ' live' : ''));
    dot.setAttribute('aria-hidden', 'true');
    const stateText = el('span', 'state-word', live ? 'live' : S(s.outcome || 'ended'));
    const started = timeMs(s.started_at);
    const head = el('span', 'turn-title');
    const label = depth > 0 && s.run && typeof s.run === 'object' && parentOf(s) ? 'Subagent ' + clip(s.run.profile || 'agent', 60) : kindWord(s.kind);
    head.append(label + ' started ', ageNode(v, 'age', () => (started === null ? 'a while' : F.ageText(Date.now() - started)) + ' ago'));
    const bits = [];
    if (typeof s.model === 'string' && s.model !== '') bits.push(clip(s.model, 64));
    bits.push(count(s.model_calls) + ' model calls · ' + count(s.open_tools) + ' open tools');
    if (count(s.pending_approvals) > 0) bits.push(count(s.pending_approvals) + ' waiting for approval');
    if (s.level === 'status') bits.push('details hidden');
    a.append(dot, stateText, head, el('span', 'turn-sub', bits.join(' · ')));
    return a;
  }

  function renderList(v) {
    if (!alive(v)) return;
    const box = $('activity-list');
    const focus = doc.activeElement && doc.activeElement.getAttribute && doc.activeElement.getAttribute('data-turn');
    v.ageNodes = [];
    if (st.ended.size > 2000) st.ended.clear();
    for (const s of v.items) if (s && s.status === 'ended' && typeof s.id === 'string') st.ended.add(s.id.toLowerCase());
    const frag = doc.createDocumentFragment();
    if (!v.loaded) frag.append(el('p', 'empty', COPY.loading));
    else if (v.items.length === 0) frag.append(el('p', 'empty', COPY.empty));
    else {
      const ids = new Set(v.items.map((s) => s.id));
      const parentOf = (s) => typeof s.parent_turn_id === 'string' && ids.has(s.parent_turn_id);
      for (const g of B.groupTurns(v.items)) {
        const sec = el('section', 'group');
        tid(sec, 'group');
        const kindText = g.conversation_kind === 'direct' || g.conversation_kind === 'group' ? g.conversation_kind : 'unknown';
        const h = el('h3', 'group-head');
        h.append(el('span', 'group-chan', clip(g.channel_instance || '', 60)), ' / ', el('span', 'group-ref', clip(g.conversation_ref || '', 60)), el('span', 'group-kind', ' (' + kindText + ')'));
        sec.append(h);
        for (const t of g.turns) {
          const row = turnRow(v, t.turn, t.depth, parentOf);
          if (row) sec.append(row);
        }
        frag.append(sec);
      }
    }
    box.replaceChildren(frag);
    if (focus) {
      for (const a of box.querySelectorAll('a[data-turn]')) {
        if (a.getAttribute('data-turn') === focus) {
          a.focus({ preventScroll: true });
          break;
        }
      }
    }
  }

  // ---- the turn view ------------------------------------------------------------------------

  function startTurn(id) {
    const v = {
      kind: 'turn', key: 'turn:' + id, id, dead: false, timers: new Set(), notes: {}, backoff: 0, polling: false,
      es: null, pollT: 0, retryT: 0, runT: 0, drawT: 0, lastDraw: 0, board: null, buf: [], ready: false, loading: false, again: false,
      epochRetry: 0, skew: B.makeSkew(), shown: F.LIST_ROWS, open: null, ageRows: [], related: null, refs: {},
      knownEnded: st.ended.has(id),
      streamed: false, abort: new AbortController(),
    };
    st.cur = v;
    showPanel('turn');
    $('activity-list').replaceChildren();
    $('activity-notice').hidden = true;
    buildTurnShell(v);

    v.gone = () => turnGone(v);
    v.stopPoll = () => !!v.board && !B.needsLive(v.board);
    v.sync = (poll) => loadBoard(v, poll);
    v.restart = () => begin(v);
    v.retryStream = () => {
      if (v.es || (v.board && !B.needsLive(v.board))) return;
      openTurnStream(v);
    };
    begin(v);
    return v;
  }

  // Stops everything a view does but keeps it as the current view (so the same hash stays idempotent).
  function quiesce(v) {
    stopStream(v);
    v.polling = false;
    for (const t of v.timers) root.clearTimeout(t);
    v.timers.clear();
    if (v.runT) root.clearInterval(v.runT);
    v.runT = 0;
  }

  function turnGone(v) {
    quiesce(v);
    setConn('');
    note(v, 'poll', '');
    note(v, 'down', '');
    const box = $('turn-view');
    const p = el('p', 'empty', COPY.notFound);
    tid(p, 'turn-not-found');
    box.replaceChildren(backLink(), p);
  }

  function openTurnStream(v) {
    setConn('connecting');
    return openStream(v, '/api/activity/events?turn=' + encodeURIComponent(v.id), {
      open: () => {
        v.backoff = 0;
        note(v, 'down', '');
        setConn('live');
        if (v.polling) {
          leavePolling(v);
          loadBoard(v, false);
        }
      },
      reconnecting: () => setConn('reconnecting'),
      failed: (info) => streamFailed(v, info),
      // A snapshot that is not the first one on this stream (the connection could not resume, or a `reset` came) says events
      // may have been missed: the board is read again, with the related turns. The first one is covered by `begin`.
      snapshot: (d, info) => {
        if (!info.first || info.afterReset) {
          loadBoard(v, false);
          fetchRelated(v);
        }
      },
      reset: () => {},
      event: (name, d) => onTurnEvent(v, name, d),
    });
  }

  async function begin(v) {
    if (!alive(v)) return;
    stopStream(v);
    v.ready = false;
    v.buf = [];
    v.gaveUp = false;
    // Open the stream first and buffer, then GET: no gap and no duplicate. A turn known to have ended with nothing open waits for the GET (loadBoard opens a stream if work is open).
    if (!v.knownEnded) {
      const ctl = openTurnStream(v);
      await new Promise((resolve) => {
        const t = root.setTimeout(resolve, 500);
        const done = () => {
          root.clearTimeout(t);
          resolve();
        };
        const open = ctl.es.onopen;
        ctl.es.onopen = () => {
          if (open) open();
          done();
        };
        const err = ctl.es.onerror;
        ctl.es.onerror = () => {
          if (err) err();
          done();
        };
      });
    }
    if (!alive(v)) return;
    const res = await loadBoard(v, false);
    if (res === 'down' && alive(v)) {
      const wait = Math.min(BACKOFF_MAX_MS, timing().unavailableMs * Math.pow(2, v.backoff));
      v.backoff += 1;
      setTimer(v, () => begin(v), wait);
    }
  }

  function onTurnEvent(v, name, d) {
    if (typeof d.turn_id === 'string' && d.turn_id.toLowerCase() !== v.id) return;
    if (typeof d.kind !== 'string') d.kind = name;
    if (!v.ready) {
      if (!v.gaveUp && v.buf.length < MAX_BUFFER) v.buf.push(d);
      return;
    }
    liveApply(v, d);
  }

  function liveApply(v, ev) {
    const at = timeMs(ev.at);
    if (at !== null) v.skew.push(at, Date.now());
    const r = B.apply(v.board, ev);
    if (r === 'epoch') {
      if (v.epochRetry < 1) {
        v.epochRetry += 1;
        loadBoard(v, false);
      }
      return;
    }
    if (ev.kind === 'turn.evicted') stopStream(v);
    else if (!B.needsLive(v.board)) {
      // The turn ended with nothing open: nothing more can arrive that the page would apply.
      stopStream(v);
      if (v.polling) leavePolling(v);
      setConn('');
    }
    markDirty(v);
  }

  // GET the turn and build or replace the board; events that arrived meanwhile are applied after it.
  async function loadBoard(v, poll) {
    if (v.loading) {
      v.again = true;
      return 'busy';
    }
    v.loading = true;
    if (!poll) v.ready = false;
    const r = await fetchJson('/api/activity/turns/' + encodeURIComponent(v.id), v.abort.signal);
    v.loading = false;
    if (!alive(v)) return 'dead';
    if (r.status === 404 && codeOf(r) === 'activity_disabled') {
      toDisabled(v);
      return 'disabled';
    }
    if (r.status === 404) {
      turnGone(v);
      return 'gone';
    }
    if (r.status === 401) return 'dead';
    const b = r.body;
    if (r.status !== 200 || !b || typeof b !== 'object' || !b.turn || typeof b.turn !== 'object') {
      note(v, 'down', COPY.down);
      // Give up buffering: the retry starts from a new GET, so events held meanwhile would only pile up.
      v.buf = [];
      v.gaveUp = true;
      if (!poll) v.ready = !!v.board;
      return 'down';
    }
    note(v, 'down', '');
    v.gaveUp = false;
    const events = Array.isArray(b.events) ? b.events : [];
    const board = B.createBoard(b.turn);
    const res = B.ingest(board, events);
    if (poll && v.board && v.board.lastId === board.lastId && v.board.turn.status === board.turn.status && v.board.dropped === board.dropped) {
      v.ready = true;
      return 'ok';
    }
    // Buffered stream events newer than the GET; ones without an id (turn.dropped, turn.evicted) apply as they came.
    const buffered = v.buf;
    v.buf = [];
    let epoch = res.status === 'epoch';
    const withId = [];
    for (const ev of buffered) {
      if (B.parseId(ev.id)) withId.push(ev);
      else B.apply(board, ev);
    }
    const first = withId.length ? B.parseId(withId[0].id) : null;
    if (first && board.epoch !== null && first.epoch !== board.epoch) epoch = true;
    if (!epoch) {
      for (const ev of withId.filter((e) => B.newerThan(e.id, board.lastId))) {
        const at = timeMs(ev.at);
        if (at !== null) v.skew.push(at, Date.now());
        if (B.apply(board, ev) === 'epoch') epoch = true;
      }
    }
    if (epoch && v.epochRetry < 1) {
      v.epochRetry += 1;
      return loadBoard(v, poll);
    }
    v.board = board;
    v.ready = true;
    if (!epoch) v.epochRetry = 0;
    v.knownEnded = !B.needsLive(board);
    if (v.knownEnded || board.evicted) {
      // Nothing more to wait for (an ended turn with no open work, or an evicted one): no stream, no polling.
      if (v.es) stopStream(v);
      if (v.polling) leavePolling(v);
      setConn('');
    } else if (!v.es && !v.polling && !poll) {
      // An ended turn with open work still gets task.settled, approval.resolved and tool.finished: GET first, then
      // the stream, then a second GET merges what arrived in between.
      openTurnStream(v);
      v.ready = false;
      return loadBoard(v, false);
    }
    markDirty(v);
    if (!poll) fetchRelated(v);
    if (v.again) {
      v.again = false;
      return loadBoard(v, poll);
    }
    return 'ok';
  }

  // ---- turn view DOM ------------------------------------------------------------------------

  function buildTurnShell(v) {
    const box = $('turn-view');
    const refs = v.refs;
    refs.head = el('div', 'turn-head');
    refs.banners = el('div', 'turn-banners');
    refs.map = tid(el('div', 'activity-map'), 'map');
    refs.now = tid(el('p', 'now-line'), 'now-line');
    refs.now.setAttribute('aria-live', 'off');
    refs.feed = el('ol', 'feed');
    refs.more = tid(el('button', 'show-more', 'Show 16 more'), 'show-more');
    refs.more.type = 'button';
    refs.more.hidden = true;
    refs.more.addEventListener('click', () => {
      v.shown += F.LIST_ROWS;
      markDirty(v);
    });
    refs.related = el('div', 'turn-related');
    refs.loading = el('p', 'empty', COPY.loading);
    box.replaceChildren(refs.loading, refs.head, refs.banners, refs.map, refs.now, refs.feed, refs.more, refs.related);
    refs.head.hidden = true;
    refs.now.hidden = true;
    refs.map.hidden = true;
  }

  function markDirty(v) {
    if (v.drawT || !alive(v)) return;
    const wait = Math.max(0, v.lastDraw + timing().rebuildMs - Date.now());
    v.drawT = setTimer(v, () => {
      v.drawT = 0;
      renderTurn(v);
    }, wait);
  }

  const nowMs = (v) => Date.now() - v.skew.value();

  function renderTurn(v) {
    if (!alive(v) || !v.board) return;
    v.lastDraw = Date.now();
    const b = v.board;
    const refs = v.refs;
    refs.loading.hidden = true;
    refs.head.hidden = false;
    refs.now.hidden = false;
    refs.map.hidden = false;
    renderHead(v);
    renderBanners(v);
    drawMap(v);
    renderFeed(v);
    renderRelated(v);
    if (!v.runT) {
      v.runT = root.setInterval(() => {
        if (!alive(v) || !v.board) return;
        if (v.board.entries.some((e) => e.status === 'run')) {
          drawMap(v);
          renderNow(v);
        }
      }, timing().runningRebuildMs);
      v.timers.add(v.runT);
    }
    if (b.turn.status === 'ended' && !b.entries.some((e) => e.status === 'run') && v.runT) {
      root.clearInterval(v.runT);
      v.timers.delete(v.runT);
      v.runT = 0;
    }
  }

  function drawMap(v) {
    const svg = M.draw(v.board, nowMs(v), { still: st.still });
    v.refs.map.replaceChildren(svg);
    renderNow(v);
  }

  function renderNow(v) {
    const n = F.nowLine(v.board, nowMs(v));
    v.refs.now.textContent = 'Now: ' + n.what + (n.meter ? ' · ' + n.meter : '');
  }

  function renderHead(v) {
    const t = v.board.turn;
    const h = v.refs.head;
    const live = t.status === 'running';
    const line = el('p', 'turn-conv');
    line.append(clip(t.channel_instance || '', 60), ' / ', clip(t.conversation_ref || '', 60), ' (' + (t.conversation_kind === 'direct' || t.conversation_kind === 'group' ? t.conversation_kind : 'unknown') + ')');
    const meta = el('p', 'turn-meta');
    const started = timeMs(t.started_at);
    const bits = [kindWord(t.kind), live ? 'live' : 'ended' + (v.board.outcome || t.outcome ? ': ' + S(v.board.outcome || t.outcome) : '')];
    if (started !== null) bits.push('started ' + S(new Date(started).toLocaleString()));
    meta.textContent = bits.join(' · ');
    h.replaceChildren(backLink(), line, meta);
    if (t.level === 'status') h.append(el('p', 'hint', COPY.noDetails));
  }

  function renderBanners(v) {
    const b = v.board;
    const out = [];
    if (b.dropped) out.push(COPY.dropped);
    if (b.evicted) out.push(COPY.evicted);
    v.refs.banners.replaceChildren(...out.map((text) => tid(el('p', 'banner', text), 'activity-banner')));
  }

  function renderFeed(v) {
    const b = v.board;
    const now = nowMs(v);
    const focusId = doc.activeElement && doc.activeElement.getAttribute ? doc.activeElement.getAttribute('data-detail-for') : null;
    const rows = F.foldRows(b.entries, v.shown, true);
    v.ageRows = [];
    const frag = doc.createDocumentFragment();
    let focusEl = null;
    for (const row of rows) {
      const m = F.rowModel(row, b, now);
      const e = row.entry;
      const li = el('li', 'feed-row' + (m.indent ? ' indent' : '') + ' glyph-' + m.glyph);
      tid(li, 'feed-row');
      li.setAttribute('data-kind', String(e.kind).replace(/[^a-z_]/g, ''));
      li.setAttribute('data-station', String(e.station).replace(/[^a-z_]/g, ''));
      const line = el('div', 'row-line');
      const g = el('span', 'glyph', GLYPHS[m.glyph] || GLYPHS.ok);
      g.setAttribute('aria-hidden', 'true');
      const text = el('span', 'row-text', (m.profilePrefix || '') + m.text);
      line.append(g, text);
      if (m.duration) line.append(el('span', 'row-dur', m.duration));
      if (e.kind === 'task' && e.status === 'open') v.ageRows.push({ node: text, row });
      li.append(line);
      if (m.link) {
        const a = el('a', 'row-link', m.link.label);
        a.href = m.link.href;
        tid(a, 'row-link');
        li.append(a);
      }
      if (m.egress) {
        const box = el('div', 'row-egress');
        tid(box, 'row-egress');
        box.append(el('div', 'row-egress-head', m.egress.text));
        if (m.egress.items.length) {
          const ul = el('ul', 'row-egress-list');
          for (const it of m.egress.items) {
            const item = el('li', null, it.text);
            if (it.dest !== null) item.title = it.dest;
            tid(item, 'row-egress-item');
            ul.append(item);
          }
          box.append(ul);
        }
        li.append(box);
      }
      if (m.parked) li.append(el('span', 'row-parked', m.parked));
      if (m.detailDropped) li.append(el('span', 'row-dropped', COPY.droppedRow));
      else if (m.detail) {
        const n = (st.seq += 1);
        const panelId = 'activity-detail-' + n;
        const btn = el('button', 'row-detail-btn', 'Details');
        btn.type = 'button';
        btn.setAttribute('aria-controls', panelId);
        btn.setAttribute('data-detail-for', String(e.id));
        const isOpen = v.open === e.id;
        btn.setAttribute('aria-expanded', String(isOpen));
        li.append(btn);
        if (isOpen) {
          const panel = renderDetail(m.detail);
          panel.id = panelId;
          li.append(panel);
        }
        btn.addEventListener('click', () => {
          v.open = v.open === e.id ? null : e.id;
          renderFeed(v);
        });
        if (focusId !== null && focusId === String(e.id)) focusEl = btn;
      }
      frag.append(li);
    }
    v.refs.feed.replaceChildren(frag);
    if (focusEl) focusEl.focus({ preventScroll: true });
    v.refs.more.hidden = !(rows.length >= v.shown && F.foldRows(b.entries, v.shown + F.LIST_ROWS, true).length > rows.length);
  }

  function renderDetail(d) {
    const panel = el('div', 'row-details');
    tid(panel, 'row-details');
    const section = (label) => {
      const s = el('div', 'detail-sec');
      s.append(el('div', 'args-label', label));
      panel.append(s);
      return s;
    };
    if (d.rationale !== null) {
      const s = section("Assistant's stated reason (unverified)");
      s.append(el('blockquote', 'rat', safeLines(d.rationale)));
    }
    if (d.argumentsText !== null || d.argumentsNote !== null) {
      const s = section('Arguments');
      if (d.argumentsNote !== null) s.append(el('p', 'hint', d.argumentsNote));
      else {
        const a = R.analyzeText(d.argumentsText);
        if (a.ok) {
          const json = el('div', 'json');
          renderAnalysis(a.analysis.tree, json);
          s.append(json);
        } else s.append(el('p', 'hint', 'Arguments could not be displayed.'));
      }
    }
    if (d.resultText !== null || d.resultNote !== null) {
      const s = section('Result');
      if (d.resultText !== null) {
        const pre = el('pre', 'activity-result', safeLines(d.resultText));
        pre.setAttribute('role', 'region');
        pre.tabIndex = 0;
        pre.setAttribute('aria-label', 'Result');
        s.append(pre);
      }
      if (d.resultNote !== null) s.append(el('p', 'hint', d.resultNote));
    }
    return panel;
  }

  // The wire-faithful tree of render.js, as the approval card draws it but without any Approve gating.
  function renderAnalysis(node, parent) {
    switch (node.t) {
      case 'lit':
        parent.append(el('span', 'n', node.text));
        break;
      case 'deep':
        parent.append(el('span', 'deep', node.text));
        break;
      case 'str':
        parent.append(strNode(node, 's'));
        break;
      default: {
        const arr = node.t === 'arr';
        const items = arr ? node.items : node.entries;
        if (items.length === 0) {
          parent.append(arr ? '[]' : '{}');
          break;
        }
        parent.append(arr ? '[' : '{');
        const body = el('div', 'ind');
        items.forEach((it, i) => {
          const line = el('div', 'line');
          if (arr) renderAnalysis(it, line);
          else {
            line.append(strNode(it.key, 'k'), ': ');
            renderAnalysis(it.value, line);
          }
          if (i < items.length - 1) line.append(',');
          body.append(line);
        });
        parent.append(body, arr ? ']' : '}');
      }
    }
  }

  function strNode(node, cls) {
    const wrap = el('span');
    const text = el('span', cls, node.collapsed ? node.preview : node.text);
    wrap.append(text);
    if (node.collapsed) {
      const dots = el('span', 'n', ' ... ');
      const b = el('button', 'expand', 'show all (' + node.bytes + ' bytes)');
      b.type = 'button';
      tid(b, 'expand');
      b.addEventListener('click', () => {
        text.textContent = node.text;
        dots.remove();
        b.remove();
      });
      wrap.append(dots, b);
    }
    return wrap;
  }

  // Child runs of this turn and, when the parent is listed, a link back to it; found in the conversation's turn list.
  async function fetchRelated(v) {
    const t = v.board && v.board.turn;
    if (!t || !isUuid(t.conversation_id)) {
      v.related = null;
      return;
    }
    const r = await fetchPages('/api/activity/turns?conversation=' + encodeURIComponent(t.conversation_id), v.abort.signal, RELATED_MAX);
    if (!alive(v) || r.status !== 200 || !r.body || !Array.isArray(r.body.items)) return;
    v.related = r.body.items;
    renderRelated(v);
  }

  function renderRelated(v) {
    const box = v.refs.related;
    const t = v.board && v.board.turn;
    if (!t || !v.related) {
      box.replaceChildren();
      return;
    }
    const me = String(t.id || v.id).toLowerCase();
    const kids = v.related.filter((s) => s && typeof s.parent_turn_id === 'string' && s.parent_turn_id.toLowerCase() === me && isUuid(s.id));
    const parent = typeof t.parent_turn_id === 'string' ? v.related.find((s) => s && s.id === t.parent_turn_id && isUuid(s.id)) : null;
    const out = [];
    if (parent) {
      const a = el('a', 'parent-link', 'Started by ' + kindWord(parent.kind));
      a.href = '#turn=' + parent.id.toLowerCase();
      out.push(tid(a, 'parent-link'));
    }
    if (kids.length > 0) {
      const sec = el('div', 'children');
      sec.append(el('h3', null, 'Background runs'));
      const ul = el('ul', 'child-list');
      for (const s of kids) {
        const li = el('li');
        const a = el('a', 'child-link', 'Subagent ' + clip(s.run && s.run.profile ? s.run.profile : 'agent', 60) + ' · ' + (s.status === 'running' ? 'live' : S(s.outcome || 'ended')));
        a.href = '#turn=' + s.id.toLowerCase();
        li.append(tid(a, 'child-link'));
        ul.append(li);
      }
      sec.append(ul);
      out.push(sec);
    }
    box.replaceChildren(...out);
  }

  // ---- ages ---------------------------------------------------------------------------------

  function tickAges() {
    const v = st.cur;
    if (!v) return;
    if (v.kind === 'list') {
      for (const a of v.ageNodes) a.n.textContent = a.fn();
    } else if (v.board) {
      const now = nowMs(v);
      for (const r of v.ageRows) {
        const m = F.rowModel(r.row, v.board, now);
        r.node.textContent = (m.profilePrefix || '') + m.text;
      }
    }
  }

  // ---- public -------------------------------------------------------------------------------

  function init(hooks) {
    if (hooks && typeof hooks.expired === 'function') st.hooks = hooks;
    try {
      if (root.matchMedia) {
        st.mq = root.matchMedia('(prefers-reduced-motion: reduce)');
        st.still = st.mq.matches;
        const on = (e) => {
          st.still = !!e.matches;
          if (st.cur && st.cur.kind === 'turn' && st.cur.board) drawMap(st.cur);
        };
        if (st.mq.addEventListener) st.mq.addEventListener('change', on);
        else if (st.mq.addListener) st.mq.addListener(on);
      }
    } catch (_) {
      /* no media queries: motion stays on */
    }
  }

  function show(route) {
    const key = route && route.view === 'turn' ? 'turn:' + (route.id || '') : 'list';
    if (st.cur && st.cur.key === key && !st.cur.dead) return;
    if (st.cur) teardown(st.cur);
    st.cur = null;
    if (st.ageTimer) root.clearInterval(st.ageTimer);
    st.ageTimer = root.setInterval(tickAges, AGE_MS);
    setConn('');
    const n = $('activity-notice');
    n.textContent = '';
    n.hidden = true;
    // The coordinator's session object said the subsystem is off: the disabled panel, with no request.
    if (st.hooks.disabled && st.hooks.disabled()) {
      $('activity-list').replaceChildren();
      $('turn-view').replaceChildren();
      showPanel('disabled');
      return;
    }
    if (key === 'list') return startList();
    if (!route.id || !isUuid(route.id)) {
      // A bad id is "not found" without a request.
      const v = { kind: 'turn', key, dead: false, timers: new Set(), notes: {} };
      st.cur = v;
      showPanel('turn');
      $('activity-list').replaceChildren();
      $('turn-view').replaceChildren(backLink(), tid(el('p', 'empty', COPY.notFound), 'turn-not-found'));
      return;
    }
    startTurn(route.id);
  }

  function hide() {
    if (st.cur) teardown(st.cur);
    st.cur = null;
    if (st.ageTimer) root.clearInterval(st.ageTimer);
    st.ageTimer = 0;
    setConn('');
    const n = $('activity-notice');
    n.textContent = '';
    n.hidden = true;
  }

  root.KCAActivity = { init, show, hide };
})(typeof self !== 'undefined' ? self : this);

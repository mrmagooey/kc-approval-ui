// The Tasks tab: a read-only list of background tasks and one task's detail with its children. DOM wiring only; the pure parts
// live in sanitize.js, tasks-format.js, tasks-merge.js and poll-policy.js. Every node is built with createElement and
// textContent, never from a markup string; every string from the server goes through KCASanitize (control and bidi characters
// become U+FFFD) and a clamp before it is shown, and "Show more" reveals the rest under the same rules. No link or image is
// built from server text except `#task=<uuid>` from a validated UUID. A late answer is dropped by a generation counter.
// Polling runs only while this tab is selected and the document is visible.
(function (root) {
  'use strict';
  const SAN = root.KCASanitize;
  const FMT = root.KCATasksFormat;
  const MRG = root.KCATasksMerge;
  const Q = root.KCATasksQuery;
  const POLL = root.KCAPollPolicy;
  const doc = root.document;
  const $ = (id) => doc.getElementById(id);

  const MAX_ROWS = MRG.MAX_ROWS;
  const MAX_REFRESH_PAGES = 5;
  const LIM = { progress: 200, reason: 200, description: 500, preview: 1000, name: 128, message: 300, short: 64 };
  const WITHHELD = 'withheld by core';
  const OVERDUE_TIP = "Past its deadline. The task's own read reports it as timed out; the coordinator has not yet recorded the end.";
  const COPY = {
    loading: 'Checking access to tasks...',
    empty: 'No tasks match.',
    unreachable: 'Could not reach the coordinator.',
    paused: 'live updates paused',
    capped: 'Showing the newest 500 tasks. Narrow the filters to see others.',
    truncated: 'Showing the first 256 children.',
    needRuns: 'The children need the agent runs permission.',
    noChildren: 'No children.',
    notFound: 'No such task.',
    badUser: 'That is not a user name this filter accepts (service principals cannot be filtered).',
    badCapability: 'That is not a capability name.',
  };

  const st = {
    hooks: { expired: () => {}, denied: () => {}, canReadRuns: () => null },
    gen: 0,
    ac: null,
    active: false,
    mode: null, // 'list' | 'task' | null
    timer: 0,
    armedKind: '',
    seq: 0,
    policy: POLL.create({ listMs: 10000, detailMs: 5000, backoffMs: 60000, failures: 3 }),
    filters: { ...Q.DEFAULT_FILTERS },
    rows: [],
    nextCursor: null,
    pages: 0,
    capped: false,
    busy: false,
    ui: null,
    id: null,
    sig: '',
    clock: [],
    expanded: new Set(),
    opened: new Set(),
  };

  const isObj = (v) => v !== null && typeof v === 'object' && !Array.isArray(v);
  const now = () => Date.now();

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

  function button(label, id, onClick) {
    const b = tid(el('button', '', label), id);
    b.type = 'button';
    b.addEventListener('click', onClick);
    return b;
  }

  // The text of a server value up to `n` characters, cleaned; the rest comes with "Show more" (never silently dropped).
  // `key` names the field so a re-render keeps it expanded.
  function clamped(tag, value, n, id, key, opts) {
    const keepNewline = !!(opts && opts.keepNewline);
    const c = SAN.clamp(value, n, { keepNewline });
    const box = el(tag, opts && opts.cls ? opts.cls : '');
    if (id) tid(box, id);
    box.textContent = c.text;
    if (!c.clipped) return box;
    const more = tid(el('button', 'link-button', 'Show more'), 'show-more');
    more.type = 'button';
    const reveal = () => {
      box.textContent = c.text + c.rest;
      st.expanded.add(key);
    };
    if (st.expanded.has(key)) {
      reveal();
      return box;
    }
    box.textContent = c.text + '...';
    more.addEventListener('click', () => {
      reveal();
      more.remove();
    });
    const wrap = el('span', 'clamp-wrap');
    wrap.append(box, ' ', more);
    return wrap;
  }

  // A server string that is not free text (an enum, a time): cleaned, clamped by code points, and marked when cut.
  function short(v) {
    const c = SAN.clamp(v, LIM.short);
    return c.clipped ? c.text + '...' : c.text;
  }

  async function api(path) {
    let r;
    try {
      r = await root.fetch(path, { credentials: 'same-origin', signal: st.ac ? st.ac.signal : undefined });
    } catch (e) {
      return { status: 0, body: {}, aborted: !!(e && e.name === 'AbortError') };
    }
    let body = null;
    try {
      body = JSON.parse(await r.text());
    } catch (_) {
      /* empty, aborted or not JSON */
    }
    if (r.status === 401) st.hooks.expired();
    return { status: r.status, body: body && typeof body === 'object' ? body : {} };
  }

  // A new request: abort what is in flight, stop the timer, return the generation an answer must still match.
  function begin() {
    if (st.ac) st.ac.abort();
    st.ac = new root.AbortController();
    st.gen += 1;
    root.clearTimeout(st.timer);
    st.timer = 0;
    mark();
    st.busy = false;
    return st.gen;
  }

  const visible = () => doc.visibilityState === 'visible';

  // `data-poll-armed` on the document element says which timer is set ('' for none); `data-poll-seq` counts the timers set.
  // They are for the tests, which wait on them instead of sleeping.
  function mark() {
    doc.documentElement.setAttribute('data-poll-armed', st.timer ? st.armedKind : '');
  }

  function schedule(kind) {
    root.clearTimeout(st.timer);
    st.timer = 0;
    if (st.active && visible()) {
      st.timer = root.setTimeout(kind === 'list' ? pollList : pollDetail, st.policy.interval(kind));
      st.armedKind = kind;
      st.seq += 1;
      doc.documentElement.setAttribute('data-poll-seq', String(st.seq));
    }
    mark();
  }

  // The text a failed answer is shown as: core's own message for a 4xx, a fixed text otherwise.
  function failureText(r) {
    if (r.status === 0 || r.status === 502) return COPY.unreachable;
    if (r.status >= 400 && r.status < 500) {
      const m = SAN.clamp(isObj(r.body) ? r.body.message : '', LIM.message).text;
      return m || 'The request was refused (' + r.status + ').';
    }
    return 'The coordinator answered with an error (' + r.status + ').';
  }

  function setBanner(node, text) {
    node.textContent = text || '';
    node.hidden = !text;
  }

  function setPaused() {
    if (st.ui && st.ui.paused) st.ui.paused.hidden = !st.policy.paused;
  }

  // ---- the clock: relative times and the overdue marker follow the browser clock without a request ----------------------------

  function updateClock() {
    const t = now();
    for (const fn of st.clock) fn(t);
  }

  function relNode(iso, id) {
    const n = tid(el('span', 'task-time'), id);
    const set = (t) => {
      n.textContent = FMT.relative(iso, t) || '-';
    };
    set(now());
    st.clock.push(set);
    return n;
  }

  function ageNode(iso, id, suffix) {
    const n = tid(el('span', 'task-time'), id);
    const set = (t) => {
      const a = FMT.age(iso, t);
      n.textContent = a ? a + (suffix || '') : '-';
    };
    set(now());
    st.clock.push(set);
    return n;
  }

  // The status badge plus, for a stored-running task past its deadline, the approximate overdue marker, and the erased label.
  function statusCell(task) {
    const cell = el('span', 'task-status-cell');
    const status = typeof task.status === 'string' && Q.STATUSES.includes(task.status) ? task.status : 'unknown';
    const badge = tid(el('span', 'badge task-badge', short(task.status) || 'unknown'), 'task-status');
    badge.setAttribute('data-status', status);
    cell.append(badge);
    let marker = null;
    const sync = (t) => {
      const over = FMT.isOverdue(task, t);
      if (over && !marker) {
        marker = tid(el('span', 'badge task-overdue', 'overdue (approximate)'), 'task-overdue');
        marker.title = OVERDUE_TIP;
        cell.append(' ', marker);
      } else if (!over && marker) {
        marker.remove();
        marker = null;
      }
    };
    sync(now());
    st.clock.push(sync);
    if (FMT.isErased(task)) cell.append(' ', tid(el('span', 'badge task-erased', 'erased'), 'task-erased'));
    return cell;
  }

  function userName(task) {
    const u = task.user;
    return isObj(u) && typeof u.username === 'string' ? u.username : null;
  }

  // ---- list ---------------------------------------------------------------------------------------------------------------------

  function option(value, label) {
    const o = el('option', '', label);
    o.value = value;
    return o;
  }

  function filterField(label, control) {
    const wrap = el('label', 'task-filter', label + ' ');
    wrap.append(control);
    return wrap;
  }

  function writeFragment() {
    try {
      root.history.replaceState(null, '', root.location.pathname + root.location.search + Q.toFragment(st.filters));
    } catch (_) {
      /* ignore */
    }
  }

  function applyFilters(next) {
    st.filters = { ...st.filters, ...next };
    writeFragment();
    loadFirst();
  }

  function buildList() {
    $('tasks-detail-view').hidden = true;
    $('tasks-detail-view').replaceChildren();
    const v = $('tasks-list-view');
    v.hidden = false;
    const heading = tid(el('h2', 'tasks-heading', 'Tasks'), 'tasks-heading');
    heading.tabIndex = -1;
    const refresh = button('Refresh', 'tasks-refresh', () => refreshPages());
    const head = el('div', 'tools-head');
    head.append(heading, refresh);

    const status = tid(el('select'), 'tasks-filter-status');
    status.append(option('', 'any'));
    for (const s of Q.STATUSES) status.append(option(s, s));
    status.value = st.filters.status;
    status.addEventListener('change', () => applyFilters({ status: status.value }));
    const source = tid(el('select'), 'tasks-filter-source');
    for (const s of Q.SOURCES) source.append(option(s, s));
    source.append(option(Q.ANY, 'any'));
    source.value = st.filters.source;
    source.addEventListener('change', () => applyFilters({ source: source.value }));
    const note = tid(el('p', 'error'), 'tasks-filter-note');
    note.hidden = true;
    const text = (id, key, valid, bad, max) => {
      const input = tid(el('input'), id);
      input.type = 'text';
      input.maxLength = max;
      input.spellcheck = false;
      input.autocomplete = 'off';
      input.value = st.filters[key];
      const apply = () => {
        const val = input.value.trim();
        if (val !== '' && !valid(val)) {
          setBanner(note, bad);
          return;
        }
        setBanner(note, '');
        if (val !== st.filters[key]) applyFilters({ [key]: val });
      };
      input.addEventListener('change', apply);
      input.addEventListener('keydown', (e) => {
        if (e.key === 'Enter') apply();
      });
      return input;
    };
    const cap = text('tasks-filter-capability', 'capability', Q.validCapability, COPY.badCapability, 61);
    const user = text('tasks-filter-user', 'user', Q.validUser, COPY.badUser, 128);
    const filters = el('div', 'task-filters');
    filters.append(filterField('Status', status), filterField('Source', source), filterField('Capability', cap), filterField('User', user));

    const paused = tid(el('p', 'note'), 'tasks-paused');
    paused.textContent = COPY.paused;
    paused.hidden = true;
    const banner = tid(el('p', 'error'), 'tasks-banner');
    banner.setAttribute('role', 'alert');
    banner.hidden = true;
    const info = tid(el('p', 'note'), 'tasks-status');
    info.hidden = true;
    const empty = tid(el('p', 'empty', COPY.empty), 'tasks-empty');
    empty.hidden = true;

    const table = tid(el('table', 'task-table'), 'tasks-table');
    const hr = el('tr');
    for (const h of ['Task', 'Status', 'Capability', 'Source', 'User', 'Created', 'Deadline', 'Ended', 'Progress']) hr.append(el('th', '', h));
    const thead = el('thead');
    thead.append(hr);
    const rows = tid(el('tbody'), 'tasks-rows');
    table.append(thead, rows);
    const capNote = tid(el('p', 'note', COPY.capped), 'tasks-capped');
    capNote.hidden = true;
    const more = button('Load more', 'tasks-more', loadMore);
    more.hidden = true;
    v.replaceChildren(head, filters, note, paused, banner, info, empty, table, capNote, more);
    st.ui = { heading, refresh, paused, banner, info, empty, rows, capNote, more, table, user };
  }

  // The one-line progress note of a row (clamped, with its age); nothing is shown for an erased row.
  function progressCell(task) {
    const td = el('td', 'task-cell-progress');
    if (FMT.isErased(task)) return td;
    if (!('progress' in task)) {
      td.append(tid(el('span', 'note', WITHHELD), 'task-progress-withheld'));
      return td;
    }
    if (typeof task.progress !== 'string' || task.progress === '') return td;
    td.append(clamped('span', task.progress, LIM.progress, 'task-row-progress', 'rp:' + task.id));
    if (typeof task.progress_at === 'string') td.append(' ', el('span', 'note', '('), ageNode(task.progress_at, 'task-row-progress-age', ' ago'), el('span', 'note', ')'));
    return td;
  }

  function rowNode(task) {
    const tr = tid(el('tr', 'task-row'), 'task-row');
    const link = el('td', 'task-cell-id');
    const name = clamped('span', task.external_id, LIM.name, 'task-external-id', 'ext:' + task.id);
    if (Q.validId(task.id)) {
      const a = tid(el('a', 'task-link'), 'task-link');
      a.href = '#task=' + task.id;
      a.append(name);
      link.append(a);
    } else link.append(name);
    // A task with a parent shows the parent's external id beneath its own.
    if (isObj(task.parent_task) && typeof task.parent_task.external_id === 'string' && task.parent_task.external_id !== '') {
      const sub = clamped('div', task.parent_task.external_id, LIM.name, 'task-parent-id', 'pid:' + task.id, { cls: 'note' });
      link.append(sub);
    }
    tr.setAttribute('data-task-id', Q.validId(task.id) ? task.id : '');
    const status = el('td');
    status.append(statusCell(task));
    const capability = el('td');
    capability.append(clamped('span', task.capability, LIM.name, 'task-capability', 'cap:' + task.id));
    const source = tid(el('td', '', short(task.source)), 'task-source');
    const user = el('td');
    if (FMT.isErased(task)) user.append(tid(el('span', 'note', '-'), 'task-user-erased'));
    else {
      const name2 = userName(task);
      user.append(clamped('span', name2 === null ? '(unreadable)' : name2, LIM.name, 'task-user', 'usr:' + task.id));
      // A service principal (`svc:...`) is not a name core's user filter takes, so it is never offered.
      if (name2 !== null && Q.validUser(name2)) {
        const b = button('filter', 'task-user-filter', () => {
          if (st.ui && st.ui.user) st.ui.user.value = name2;
          applyFilters({ user: name2 });
        });
        b.className = 'link-button';
        b.title = 'Show only this user\'s tasks';
        user.append(' ', b);
      }
    }
    const deadline = el('td');
    const rel = relNode(task.deadline_at, 'task-deadline');
    if (typeof task.deadline_at === 'string') rel.title = SAN.clamp(task.deadline_at, LIM.short).text;
    deadline.append(rel);
    const created = el('td');
    created.append(ageNode(task.created_at, 'task-created', ' ago'));
    const ended = el('td');
    if (typeof task.ended_at === 'string' && task.ended_at !== '') ended.append(ageNode(task.ended_at, 'task-ended', ' ago'));
    else ended.append(el('span', 'note', '-'));
    tr.append(link, status, capability, source, user, created, deadline, ended, progressCell(task));
    return tr;
  }

  function renderRows() {
    const u = st.ui;
    if (!u) return;
    st.clock = [];
    u.rows.replaceChildren(...st.rows.filter(isObj).map(rowNode));
    u.empty.hidden = st.rows.length > 0 || !!u.banner.textContent;
    u.table.hidden = st.rows.length === 0;
    u.more.hidden = typeof st.nextCursor !== 'string' || st.capped;
    u.more.disabled = st.busy;
    u.capNote.hidden = !st.capped;
  }

  // Applies a page's rows to the kept ones: at most 500 are kept, and a stop with a cursor still open says so.
  function stopAtCap() {
    const c = MRG.cap(st.rows, MAX_ROWS);
    const hadMore = c.capped || (typeof st.nextCursor === 'string' && c.rows.length >= MAX_ROWS);
    st.rows = c.rows;
    if (hadMore && c.rows.length >= MAX_ROWS) {
      st.capped = true;
      st.nextCursor = null;
    }
  }

  async function fetchPage(cursor) {
    const r = await api('/api/tasks?' + Q.build(st.filters, cursor));
    if (r.status === 200 && Array.isArray(r.body.items)) {
      return { ok: true, items: r.body.items.filter(isObj), next: typeof r.body.next_cursor === 'string' ? r.body.next_cursor : null };
    }
    if (r.aborted) return { ok: false, aborted: true };
    return { ok: false, status: r.status === 200 ? 502 : r.status, body: r.body, failure: r.status === 200 ? COPY.unreachable : failureText(r) };
  }

  function listFailed(r) {
    if (r.status === 403) {
      st.hooks.denied();
      return;
    }
    setBanner(st.ui.banner, r.failure);
  }

  async function loadFirst(pages) {
    const gen = begin();
    st.mode = 'list';
    st.rows = [];
    st.nextCursor = null;
    st.capped = false;
    st.pages = 0;
    st.policy.reset();
    setBanner(st.ui.banner, '');
    setBanner(st.ui.info, 'Loading...');
    renderRows();
    st.ui.empty.hidden = true;
    const want = Math.min(Math.max(pages || 1, 1), MAX_REFRESH_PAGES);
    let rows = [];
    let next = null;
    let n = 0;
    let cursor = null;
    while (n < want) {
      const r = await fetchPage(cursor);
      if (gen !== st.gen || !st.ui) return;
      if (!r.ok) {
        if (r.aborted) return;
        setBanner(st.ui.info, '');
        st.policy.record(false);
        listFailed(r);
        setPaused();
        renderRows();
        schedule('list');
        return;
      }
      n += 1;
      const seen = new Set(rows.map((x) => x.id));
      rows = rows.concat(r.items.filter((x) => !seen.has(x.id)));
      next = r.next;
      cursor = next;
      if (next === null) break;
    }
    st.policy.record(true);
    st.rows = rows;
    st.nextCursor = next;
    st.pages = n;
    stopAtCap();
    setBanner(st.ui.info, '');
    setPaused();
    renderRows();
    schedule('list');
  }

  function refreshPages() {
    return loadFirst(st.pages);
  }

  async function loadMore() {
    if (st.busy || typeof st.nextCursor !== 'string') return;
    const gen = st.gen;
    st.busy = true;
    st.ui.more.disabled = true;
    const r = await fetchPage(st.nextCursor);
    if (gen !== st.gen || !st.ui) return;
    st.busy = false;
    if (!r.ok) {
      if (!r.aborted) listFailed(r);
      renderRows();
      return;
    }
    setBanner(st.ui.banner, '');
    const have = new Set(st.rows.map((x) => x.id));
    st.rows = st.rows.concat(r.items.filter((x) => !have.has(x.id)));
    st.nextCursor = r.next;
    st.pages += 1;
    stopAtCap();
    renderRows();
  }

  async function pollList() {
    st.timer = 0;
    mark();
    if (!st.active || st.mode !== 'list' || !visible()) return;
    const gen = st.gen;
    const r = await fetchPage(null);
    if (gen !== st.gen || !st.ui || !st.active) return;
    if (r.aborted) return;
    st.policy.record(r.ok);
    if (r.ok) {
      setBanner(st.ui.banner, '');
      const m = MRG.merge(st.rows, r.items);
      if (m.changed) {
        st.rows = m.rows;
        const before = st.rows.length;
        stopAtCap();
        if (before > st.rows.length) st.capped = true;
        renderRows();
      } else if (st.rows.length === 0) renderRows();
    } else listFailed(r);
    setPaused();
    updateClock();
    schedule('list');
  }

  // ---- detail -------------------------------------------------------------------------------------------------------------------

  function field(dl, label, node, id) {
    const dt = el('dt', '', label);
    const dd = el('dd');
    dd.append(node);
    if (id) tid(dd, id);
    dl.append(dt, dd);
  }

  // `field` and `owner` (the task id) make the "Show more" key unique per field and per row.
  const plain = (task, field, v) => clamped('span', v, LIM.name, undefined, 'p:' + field + ':' + String(task.id));

  function timeField(dl, label, iso, id, relative) {
    if (typeof iso !== 'string' || iso === '') return field(dl, label, el('span', 'note', '-'), id);
    const wrap = el('span');
    wrap.append(short(iso));
    if (relative) wrap.append(' (', relNode(iso, id + '-rel'), ')');
    field(dl, label, wrap, id);
  }

  function numbersText(o) {
    if (!isObj(o)) return '';
    return Object.keys(o)
      .filter((k) => typeof o[k] === 'number' && Number.isFinite(o[k]))
      .map((k) => SAN.clamp(k, LIM.short).text + ' ' + o[k])
      .join(', ');
  }

  // A long free-text field: a collapsible block (closed unless the reader opened it), clamped, with "Show more".
  function collapsible(task, key, label, limit, id) {
    const box = tid(el('div', 'task-block-text'), id);
    if (!(key in task)) {
      box.append(label + ': ', tid(el('span', 'note', WITHHELD), id + '-withheld'));
      return box;
    }
    const value = task[key];
    if (typeof value !== 'string' || value === '') {
      box.append(label + ': ', el('span', 'note', '-'));
      return box;
    }
    const d = tid(el('details'), id + '-details');
    d.open = st.opened.has(key);
    d.addEventListener('toggle', () => {
      if (d.open) st.opened.add(key);
      else st.opened.delete(key);
    });
    d.append(el('summary', '', label));
    d.append(clamped('pre', value, limit, id + '-text', 'blk:' + key, { keepNewline: true, cls: 'task-pre' }));
    box.append(d);
    return box;
  }

  function parentField(dl, task) {
    const p = task.parent_task;
    if (!isObj(p)) return field(dl, 'Parent', el('span', 'note', 'none'), 'task-field-parent');
    const label = typeof p.external_id === 'string' && p.external_id !== '' ? p.external_id : typeof p.id === 'string' ? p.id : '';
    const text = clamped('span', label, LIM.name, 'task-parent-text', 'par:' + task.id);
    if (Q.validId(p.id)) {
      const a = tid(el('a', 'task-link'), 'task-parent-link');
      a.href = '#task=' + p.id;
      a.append(text);
      return field(dl, 'Parent', a, 'task-field-parent');
    }
    return field(dl, 'Parent', text, 'task-field-parent');
  }

  function block(task) {
    const dl = tid(el('dl', 'task-fields'), 'task-block');
    field(dl, 'Task', clamped('span', task.external_id, LIM.name, 'task-external-id', 'ext:' + task.id), 'task-field-external-id');
    field(dl, 'Status', statusCell(task), 'task-field-status');
    field(dl, 'Source', plain(task, 'source', task.source), 'task-field-source');
    field(dl, 'Capability', plain(task, 'capability', task.capability), 'task-field-capability');
    if (!FMT.isErased(task)) {
      const name = userName(task);
      field(dl, 'User', plain(task, 'user', name === null ? '(unreadable)' : name), 'task-field-user');
    }
    field(dl, 'Channel', plain(task, 'channel', task.channel_instance), 'task-field-channel');
    timeField(dl, 'Created', task.created_at, 'task-field-created', false);
    timeField(dl, 'Deadline', task.deadline_at, 'task-field-deadline', true);
    timeField(dl, 'Ended', task.ended_at, 'task-field-ended', false);
    if (typeof task.cancelled_by === 'string') field(dl, 'Cancelled by', plain(task, 'cancelled_by', task.cancelled_by), 'task-field-cancelled-by');
    if (!FMT.isErased(task) && typeof task.cancel_reason === 'string' && task.cancel_reason !== '') {
      field(dl, 'Cancel reason', clamped('span', task.cancel_reason, LIM.reason, 'task-cancel-reason', 'cr:' + task.id), 'task-field-cancel-reason');
    }
    if (typeof task.delivery === 'string') field(dl, 'Delivery', plain(task, 'delivery', task.delivery), 'task-field-delivery');
    const budget = numbersText(task.budget);
    if (budget) field(dl, 'Budget', plain(task, 'budget', budget), 'task-field-budget');
    const spent = numbersText(task.spent);
    if (spent) field(dl, 'Spent', plain(task, 'spent', spent), 'task-field-spent');
    parentField(dl, task);
    return dl;
  }

  function progressBlock(task) {
    const box = tid(el('div', 'task-block-text'), 'task-progress');
    if (!('progress' in task)) {
      box.append('Progress: ', tid(el('span', 'note', WITHHELD), 'task-progress-withheld'));
      return box;
    }
    if (typeof task.progress !== 'string' || task.progress === '') {
      box.append('Progress: ', el('span', 'note', 'none'));
      return box;
    }
    box.append('Progress (written by the capability, not verified): ', clamped('span', task.progress, LIM.progress, 'task-progress-text', 'prog:' + task.id));
    if (typeof task.progress_at === 'string') {
      box.append(' ', el('span', 'note', '(written '), ageNode(task.progress_at, 'task-progress-written', ''), el('span', 'note', ' ago)'));
    }
    return box;
  }

  function childRow(c, i) {
    const tr = tid(el('tr', 'task-child'), 'task-child');
    const kind = short(c.kind);
    const rk = String(c.run_id === undefined || c.run_id === null ? 'i' + i : c.run_id);
    tr.append(el('td'), el('td'), el('td'), el('td', '', short(c.run_status)), el('td'), el('td'), el('td'), el('td'));
    // A child's row opens that child's own task detail (the link is built from its validated UUID).
    if (Q.validId(c.task_id)) {
      const a = tid(el('a', 'task-link', kind), 'task-child-link');
      a.href = '#task=' + c.task_id;
      tr.children[0].append(a);
    } else tr.children[0].textContent = kind;
    tr.children[1].append(clamped('span', c.profile, LIM.name, 'task-child-profile', 'cp:' + rk));
    const badge = el('span', 'badge task-badge', short(c.status) || '-');
    badge.setAttribute('data-status', Q.STATUSES.includes(c.status) ? c.status : 'unknown');
    tr.children[2].append(badge);
    tr.children[4].append(ageNode(c.created_at, 'task-child-created', ' ago'));
    if (typeof c.ended_at === 'string' && c.ended_at !== '') tr.children[5].append(ageNode(c.ended_at, 'task-child-ended', ' ago'));
    if (typeof c.cancel_reason === 'string' && c.cancel_reason !== '') {
      tr.children[6].append(clamped('span', c.cancel_reason, LIM.reason, 'task-child-reason', 'cr:child:' + rk));
    }
    if (!('progress' in c)) tr.children[7].append(el('span', 'note', WITHHELD));
    else if (typeof c.progress === 'string') tr.children[7].append(clamped('span', c.progress, LIM.progress, 'task-child-progress', 'cg:' + rk));
    return tr;
  }

  function childrenBlock(tree) {
    const box = tid(el('div', 'task-children'), 'task-children');
    box.append(el('h3', 'section', 'Children'));
    if (tree.kind === 'denied') {
      box.append(tid(el('p', 'note', COPY.needRuns), 'task-children-note'));
      return box;
    }
    if (tree.kind === 'error') {
      box.append(tid(el('p', 'error', tree.text), 'task-children-note'));
      return box;
    }
    if (tree.truncated) box.append(tid(el('p', 'note', COPY.truncated), 'task-children-truncated'));
    if (tree.children.length === 0) {
      box.append(tid(el('p', 'note', COPY.noChildren), 'task-children-note'));
      return box;
    }
    const table = tid(el('table', 'task-table'), 'task-children-table');
    const hr = el('tr');
    for (const h of ['Kind', 'Profile', 'Status', 'Run status', 'Created', 'Ended', 'Cancel reason', 'Progress']) hr.append(el('th', '', h));
    const thead = el('thead');
    thead.append(hr);
    const tbody = el('tbody');
    tbody.append(...tree.children.map(childRow));
    table.append(thead, tbody);
    box.append(table);
    return box;
  }

  function buildDetail() {
    $('tasks-list-view').hidden = true;
    $('tasks-list-view').replaceChildren();
    const v = $('tasks-detail-view');
    v.hidden = false;
    const back = tid(el('a', 'back-link', 'All tasks'), 'task-back');
    back.href = '#tasks';
    const heading = tid(el('h2', 'tasks-heading', 'Task'), 'task-detail-heading');
    heading.tabIndex = -1;
    const refresh = button('Refresh', 'task-refresh', () => {
      begin();
      st.sig = '';
      loadDetail();
    });
    const head = el('div', 'tools-head');
    head.append(heading, refresh);
    const paused = tid(el('p', 'note', COPY.paused), 'tasks-paused');
    paused.hidden = true;
    const banner = tid(el('p', 'error'), 'task-detail-banner');
    banner.setAttribute('role', 'alert');
    banner.hidden = true;
    const body = tid(el('div'), 'task-detail');
    v.replaceChildren(back, head, paused, banner, body);
    st.ui = { heading, paused, banner, body };
  }

  const isRunning = (x) => isObj(x) && (x.status === 'running' || x.run_status === 'running');

  function renderDetail(task, tree) {
    const u = st.ui;
    st.clock = [];
    u.heading.textContent = SAN.clamp(task.external_id, LIM.name).text || 'Task';
    const parts = [block(task)];
    if (FMT.isErased(task)) {
      parts.push(tid(el('p', 'note', 'The owner of this task has been erased. Its text is not shown.'), 'task-erased-note'));
    } else {
      parts.push(
        collapsible(task, 'description', 'Description', LIM.description, 'task-description'),
        progressBlock(task),
        collapsible(task, 'result_preview', 'Result preview', LIM.preview, 'task-result-preview'),
      );
    }
    parts.push(childrenBlock(tree));
    u.body.replaceChildren(...parts);
  }

  // The tree: `kind` is 'ok', 'denied' (no grant, known beforehand or answered 403) or 'error'.
  async function readTree(id) {
    if (st.hooks.canReadRuns() === false) return { kind: 'denied', ok: true };
    const r = await api('/api/tasks/' + id + '/tree');
    if (r.aborted) return { kind: 'aborted' };
    if (r.status === 403) return { kind: 'denied', ok: true };
    if (r.status === 200 && isObj(r.body) && Array.isArray(r.body.children)) {
      return { kind: 'ok', ok: true, children: r.body.children.filter(isObj), truncated: r.body.truncated === true };
    }
    return { kind: 'error', ok: false, text: r.status === 200 ? COPY.unreachable : failureText(r) };
  }

  async function loadDetail() {
    const gen = st.gen;
    const id = st.id;
    const [d, tree] = await Promise.all([api('/api/tasks/' + id), readTree(id)]);
    if (gen !== st.gen || !st.ui || !st.active) return;
    if (d.aborted || tree.kind === 'aborted') return;
    if (d.status === 403) {
      st.hooks.denied();
      return;
    }
    const good = d.status === 200 && isObj(d.body) && typeof d.body.id === 'string';
    st.policy.record(good && tree.ok !== false);
    st.ui.paused.hidden = !st.policy.paused;
    if (!good) {
      // A task that cannot be read is shown as the message; what was drawn before stays.
      setBanner(st.ui.banner, d.status === 404 ? COPY.notFound : failureText(d));
      if (d.status === 404) {
        st.ui.body.replaceChildren();
        return;
      }
      st.ui.banner.hidden = false;
      schedule('detail');
      return;
    }
    setBanner(st.ui.banner, '');
    const sig = JSON.stringify([d.body, tree]);
    if (sig !== st.sig) {
      st.sig = sig;
      renderDetail(d.body, tree);
    } else updateClock();
    st.running = isRunning(d.body) || (tree.kind === 'ok' && tree.children.some(isRunning));
    if (st.running) schedule('detail');
  }

  function pollDetail() {
    st.timer = 0;
    mark();
    if (!st.active || st.mode !== 'task' || !visible()) return;
    return loadDetail();
  }

  function openDetail(id) {
    buildDetail();
    st.mode = 'task';
    st.id = id;
    st.sig = '';
    st.running = false;
    st.policy.reset();
    st.clock = [];
    if (id === null) {
      setBanner(st.ui.banner, COPY.notFound);
      return;
    }
    return loadDetail();
  }

  // ---- public -------------------------------------------------------------------------------------------------------------------

  function init(hooks) {
    for (const k of ['expired', 'denied', 'canReadRuns']) if (hooks && typeof hooks[k] === 'function') st.hooks[k] = hooks[k];
    doc.addEventListener('visibilitychange', () => {
      if (!st.active) return;
      if (!visible()) {
        root.clearTimeout(st.timer);
        st.timer = 0;
        mark();
        return;
      }
      // Visible again: one read at once, then the rhythm continues.
      if (st.mode === 'list' && st.ui) pollList();
      else if (st.mode === 'task' && st.ui && st.id) loadDetail();
    });
  }

  // 200 yes, 403 no, 401 ends the session, anything else error (the tab stays: a transient failure never hides it).
  async function probe() {
    st.ac = null;
    const r = await api('/api/tasks?limit=1');
    if (r.status === 200) return 'yes';
    if (r.status === 403) return 'no';
    return 'error';
  }

  // The panel while the probe has not finished.
  function loading() {
    begin();
    st.active = true;
    st.mode = null;
    $('tasks-detail-view').hidden = true;
    $('tasks-detail-view').replaceChildren();
    const v = $('tasks-list-view');
    v.hidden = false;
    v.replaceChildren(tid(el('p', 'note', COPY.loading), 'tasks-status'));
    st.ui = null;
  }

  function show(route) {
    begin();
    st.active = true;
    st.expanded = new Set();
    st.opened = new Set();
    if (route && route.view === 'task') return openDetail(route.id || null);
    st.filters = { ...Q.DEFAULT_FILTERS, ...((route && route.filters) || {}) };
    buildList();
    return loadFirst();
  }

  function hide() {
    begin();
    st.ac = null;
    st.active = false;
    st.mode = null;
    st.rows = [];
    st.nextCursor = null;
    st.capped = false;
    st.ui = null;
    st.id = null;
    st.clock = [];
    $('tasks-list-view').replaceChildren();
    $('tasks-detail-view').replaceChildren();
  }

  root.KCATasks = { init, probe, loading, show, hide };
})(typeof self !== 'undefined' ? self : this);

// The Notices tab: the signed-in user lists the capabilities allowed to message them and turns them off. DOM wiring only; the
// pure parts live in sanitize.js and notices-format.js. Every node is built with createElement and textContent, never from a
// markup string; every server string goes through the sanitiser and a clamp, and no link, image or tooltip is built from server
// text (the tooltip of a date is the UTC value computed here). The list is read when the tab is shown, after each delete and
// on Refresh; there is no timer. A late answer is dropped by a generation counter.
(function (root) {
  'use strict';
  const SAN = root.KCASanitize;
  const FMT = root.KCANoticesFormat;
  const doc = root.document;
  const $ = (id) => doc.getElementById(id);

  const COPY = {
    loading: 'Loading notices...',
    loadFailed: 'Could not load notices.',
    upgrade: 'This coordinator does not serve notice grants. Upgrade kubeclaw-core.',
    done: 'Notices turned off. A message already on its way can still arrive.',
    confirmAll: 'Turn off every notice?',
    unreachable: 'Could not reach the coordinator.',
  };
  const MESSAGE_MAX = 300;

  const st = {
    hooks: { expired: () => {} },
    gen: 0, // bumped by every list read and by show and hide: an answer for an older one is dropped
    epoch: 0, // bumped by show and hide only: a delete answer for an older one is dropped
    ac: null,
    active: false,
    state: 'idle', // 'loading' | 'ready' | 'failed' | 'upgrade'
    rows: [],
    pending: null, // { all: true } or { cap }: the confirmation that is open
    busy: false,
    status: '', // the text of the alert region
    statusKind: '', // 'error' | 'done' | ''
  };

  const isObj = (v) => v !== null && typeof v === 'object' && !Array.isArray(v);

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

  function button(label, id, onClick, cls) {
    const b = tid(el('button', cls || '', label), id);
    b.type = 'button';
    b.addEventListener('click', onClick);
    return b;
  }

  async function api(method, path, signal) {
    let r;
    try {
      r = await root.fetch(path, { method, credentials: 'same-origin', signal });
    } catch (e) {
      return { status: 0, body: {}, aborted: !!(e && e.name === 'AbortError') };
    }
    let body = null;
    try {
      body = JSON.parse(await r.text());
    } catch (_) {
      /* empty (a 204), aborted or not JSON */
    }
    if (r.status === 401) st.hooks.expired();
    return { status: r.status, body: isObj(body) ? body : {} };
  }

  // The text a failed answer is shown as: core's own message (the BFF passes only a short, whitelisted one) or a fixed text.
  function failureText(r) {
    if (r.status === 0 || r.status === 502) return COPY.unreachable;
    const m = SAN.clamp(r.body.message, MESSAGE_MAX).text;
    if (m) return m;
    return r.status < 500 ? 'The request was refused (' + r.status + ').' : 'The coordinator answered with an error (' + r.status + ').';
  }

  // ---- drawing ------------------------------------------------------------------------------------------------------------------

  function whenCell(iso, withSoon) {
    const w = FMT.formatWhen(iso, Date.now());
    const td = el('td');
    const t = el('time', '', w.local);
    if (w.utc) t.title = w.utc;
    td.append(t);
    if (withSoon && w.soon) td.append(' ', tid(el('span', 'task-badge', 'soon'), 'notice-soon'));
    return td;
  }

  function actionCell(row, cap) {
    const td = el('td');
    if (st.pending && st.pending.cap === row.capability) {
      td.append(el('span', '', 'Turn off notices from ' + cap + '?'), ' ');
      const ok = button('Confirm', 'notice-confirm', () => confirm(), 'danger');
      const no = button('Cancel', 'notice-cancel', () => cancel());
      ok.disabled = no.disabled = st.busy;
      td.append(ok, ' ', no);
      return td;
    }
    const b = button('Turn off', 'notice-turn-off', () => ask({ cap: row.capability }));
    b.disabled = st.busy || !FMT.validCapability(row.capability);
    td.append(b);
    return td;
  }

  function rowNode(row) {
    const cap = FMT.clamp(row.capability, FMT.CLAMP);
    const tr = tid(el('tr'), 'notice-row');
    tr.append(el('td', '', cap));
    const where = el('td');
    where.append(el('div', '', FMT.clamp(row.channel_instance, FMT.CLAMP) + ' /'), el('div', '', FMT.clamp(row.conversation_ref, FMT.CLAMP)));
    tr.append(where, whenCell(row.created_at, false), whenCell(row.expires_at, true), actionCell(row, cap));
    return tr;
  }

  function table() {
    const t = el('table', 'task-table');
    const head = el('tr');
    for (const h of ['Capability', 'Where notices arrive', 'Granted', 'Expires', '']) head.append(el('th', '', h));
    const thead = el('thead');
    thead.append(head);
    const tbody = el('tbody');
    for (const r of st.rows) tbody.append(rowNode(r));
    t.append(thead, tbody);
    return t;
  }

  function emptyState() {
    const p = tid(el('p', 'empty'), 'notices-empty');
    const code = el('code', '', '/notices on <capability>');
    const off = el('code', '', '/notices off');
    p.append(
      'No capability can message you. To turn notices on, send ',
      code,
      ' to the assistant in a direct chat; the capability must be one the operator installed for you. Notices are always opt-in: you can turn them off here or with ',
      off,
      '.',
    );
    return p;
  }

  function toolbar() {
    const bar = el('div', 'task-filters');
    bar.append(button('Refresh', 'notices-refresh', refresh));
    bar.lastChild.disabled = st.busy;
    if (st.state === 'ready' && st.rows.length > 0) {
      if (st.pending && st.pending.all) {
        const ok = button('Confirm', 'notice-confirm', () => confirm(), 'danger');
        const no = button('Cancel', 'notice-cancel', () => cancel());
        ok.disabled = no.disabled = st.busy;
        bar.append(el('span', '', COPY.confirmAll), ok, no);
      } else {
        const all = button('Turn all off', 'notice-turn-all-off', () => ask({ all: true }));
        all.disabled = st.busy;
        bar.append(all);
      }
    }
    return bar;
  }

  function statusNode() {
    const s = tid(el('p', st.statusKind === 'error' ? 'banner warn' : 'note'), 'notices-status');
    s.setAttribute('role', 'alert');
    s.textContent = st.status;
    s.hidden = !st.status;
    return s;
  }

  function render() {
    const v = $('notices-body');
    if (!st.active) {
      v.replaceChildren();
      return;
    }
    const parts = [];
    const h = tid(el('h2', '', 'Notices'), 'notices-heading');
    parts.push(h);
    if (st.state === 'upgrade') {
      parts.push(tid(el('p', 'banner warn', COPY.upgrade), 'notices-upgrade'));
    } else {
      parts.push(toolbar(), statusNode());
      if (st.state === 'loading') parts.push(el('p', 'note', COPY.loading));
      else if (st.state === 'failed') parts.push(button('Retry', 'notices-retry', refresh));
      else if (st.rows.length === 0) parts.push(emptyState());
      else parts.push(table());
    }
    v.replaceChildren(...parts);
  }

  // ---- actions ------------------------------------------------------------------------------------------------------------------

  function setStatus(text, kind) {
    st.status = text || '';
    st.statusKind = text ? kind : '';
  }

  function ask(what) {
    if (st.busy) return;
    st.pending = what;
    setStatus('');
    render();
    const c = root.document.querySelector('[data-testid="notice-cancel"]');
    if (c) c.focus();
  }

  function cancel() {
    if (st.busy) return;
    st.pending = null;
    render();
  }

  async function confirm() {
    if (st.busy || !st.pending) return;
    const what = st.pending;
    const path = what.all ? '/api/notice-grants' : '/api/notice-grants/' + encodeURIComponent(what.cap);
    const epoch = st.epoch;
    st.busy = true;
    setStatus('');
    render();
    const r = await api('DELETE', path);
    if (epoch !== st.epoch) return;
    st.busy = false;
    st.pending = null;
    if (r.status === 204) {
      // The delete is done: drop what it removed from what is shown now, so a failed re-read cannot leave the row on screen.
      st.rows = what.all ? [] : st.rows.filter((x) => x.capability !== what.cap);
      setStatus(COPY.done, 'done');
      await load();
      return;
    }
    if (r.status !== 401) setStatus(failureText(r), 'error');
    render();
  }

  // Refresh and Retry: a new read; what an earlier action said is cleared.
  function refresh() {
    if (st.busy) return;
    setStatus('');
    return load();
  }

  // Reads the list. The first 404 or 405 means the coordinator is too old; a late answer for an older read is dropped.
  async function load() {
    if (st.ac) st.ac.abort();
    st.ac = new root.AbortController();
    st.gen += 1;
    const my = st.gen;
    const first = st.state === 'idle';
    if (first) st.state = 'loading';
    render();
    const r = await api('GET', '/api/notice-grants', st.ac.signal);
    if (my !== st.gen || !st.active || r.aborted) return;
    if (r.status === 200 && Array.isArray(r.body.items)) {
      st.rows = r.body.items.filter(isObj);
      st.state = 'ready';
      if (st.pending && !st.pending.all && !st.rows.some((x) => x.capability === st.pending.cap)) st.pending = null;
    } else if (r.status === 404 || r.status === 405) {
      st.state = 'upgrade';
      st.rows = [];
    } else if (r.status === 401) {
      return;
    } else {
      st.state = st.state === 'ready' ? 'ready' : 'failed';
      setStatus(COPY.loadFailed, 'error');
    }
    render();
  }

  // ---- public -------------------------------------------------------------------------------------------------------------------

  function init(hooks) {
    for (const k of ['expired']) if (hooks && typeof hooks[k] === 'function') st.hooks[k] = hooks[k];
  }

  function show() {
    reset();
    st.active = true;
    return load();
  }

  function reset() {
    if (st.ac) st.ac.abort();
    st.ac = null;
    st.gen += 1;
    st.epoch += 1;
    st.state = 'idle';
    st.rows = [];
    st.pending = null;
    st.busy = false;
    setStatus('');
  }

  function hide() {
    reset();
    st.active = false;
    render();
  }

  root.KCANotices = { init, show, hide };
})(typeof self !== 'undefined' ? self : this);

// The Tools tab: the registry's tool list and one tool's manifest. DOM wiring only; the pure parts live in tools-diff.js.
// Everything shown is built with createElement and textContent, and every string from the API goes through
// escapeInvisible first. A late answer is dropped by a generation counter; hide() aborts what is in flight.
(function (root) {
  'use strict';
  const R = root.KCARender;
  const D = root.KCAToolsDiff;
  const doc = root.document;
  const $ = (id) => doc.getElementById(id);

  const PAGE = 50;
  const IMAGE_CLIP = 120;
  const COPY = {
    loading: 'Loading tools...',
    loadingOne: 'Loading tool...',
    empty: 'No tools are registered.',
    down: 'Tools are unavailable right now.',
    moreDown: 'Could not load more tools.',
    notFound: 'That tool was not found. It may have been deleted.',
    inert: 'name not manageable here',
  };

  const st = { hooks: { expired: () => {}, toast: () => {}, denied: () => {} }, gen: 0, ac: null, key: null, items: [], seen: new Set(), nextCursor: null, loaded: null, ui: null };

  const S = (v) => R.escapeInvisible(String(v));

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

  async function api(path, opts, quiet) {
    let r;
    try {
      r = await root.fetch(path, { credentials: 'same-origin', ...(opts || {}) });
    } catch (_) {
      return { status: 0, body: {} };
    }
    let body = null;
    try {
      body = JSON.parse(await r.text());
    } catch (_) {
      /* empty, aborted or not JSON */
    }
    if (r.status === 401 && !quiet) st.hooks.expired();
    return { status: r.status, body: body && typeof body === 'object' ? body : {} };
  }

  // A new request cycle: abort what is in flight and return the generation the answer must still match.
  function begin() {
    if (st.ac) st.ac.abort();
    st.ac = new root.AbortController();
    st.gen += 1;
    return st.gen;
  }

  // ---- list ---------------------------------------------------------------------------------

  const isObj = (v) => v !== null && typeof v === 'object' && !Array.isArray(v);

  function badge(id, text) {
    return tid(el('span', 'badge tool-badge', text), id);
  }

  function imageText(image) {
    const s = D.imageSummary(image);
    return s.pinned ? S(R.clip(s.repo, IMAGE_CLIP)) + ' @ ' + s.digest12 : S(R.clip(s.repo, IMAGE_CLIP));
  }

  function row(m) {
    const li = tid(el('li', 'tool-row'), 'tool-row');
    const nameOk = typeof m.name === 'string' && D.NAME_RE.test(m.name);
    const top = el('div', 'tool-row-head');
    if (nameOk) {
      const a = tid(el('a', 'tool-name', S(m.name)), 'tool-name');
      a.href = '#tool=' + m.name;
      top.append(a);
    } else {
      top.append(tid(el('span', 'tool-name', S(m.name === undefined ? '' : m.name)), 'tool-name'), el('span', 'note', COPY.inert));
    }
    li.append(top, tid(el('div', 'tool-image', imageText(m.image)), 'tool-image'));
    const badges = el('div', 'tool-badges');
    if (m.requires_approval === true) badges.append(badge('tool-badge-approval', 'needs approval'));
    if (isObj(m.exec)) badges.append(badge('tool-badge-exec', 'exec'));
    if (isObj(m.background)) badges.append(badge('tool-badge-background', 'background'));
    if (Array.isArray(m.volumes) && m.volumes.length > 0) badges.append(badge('tool-badge-volumes', m.volumes.length + ' volumes'));
    if (Array.isArray(m.credentials) && m.credentials.length > 0) badges.append(badge('tool-badge-credentials', m.credentials.length + ' credentials'));
    if (badges.childNodes.length) li.append(badges);
    return li;
  }

  // A 403 after a successful probe: the grant is gone, so the tab goes the way a probe 403 takes it.
  function denied() {
    st.hooks.denied();
  }

  function setStatus(text, error) {
    const u = st.ui;
    u.status.textContent = text;
    u.status.hidden = !text;
    u.status.classList.toggle('error', !!error);
  }

  function renderMore() {
    const u = st.ui;
    if (u.more) u.more.remove();
    u.more = null;
    if (typeof st.nextCursor === 'string') {
      u.more = button('Load more', 'tools-more', loadMore);
      u.box.append(u.more);
    }
  }

  function addItems(items) {
    for (const m of items) {
      if (!isObj(m)) continue;
      if (typeof m.name === 'string') {
        if (st.seen.has(m.name)) continue;
        st.seen.add(m.name);
      }
      st.items.push(m);
      st.ui.rows.append(row(m));
    }
  }

  function buildList(focusHeading) {
    $('tools-detail-view').hidden = true;
    $('tools-detail-view').replaceChildren();
    const v = $('tools-list-view');
    v.hidden = false;
    const heading = tid(el('h2', 'tools-heading', 'Tools'), 'tools-heading');
    heading.tabIndex = -1;
    const refresh = button('Refresh', 'tools-refresh', () => loadFirst());
    const head = el('div', 'tools-head');
    head.append(heading, refresh);
    const status = tid(el('p', 'note'), 'tools-status');
    status.hidden = true;
    const retry = button('Try again', 'tools-retry', () => loadFirst());
    retry.hidden = true;
    const empty = tid(el('p', 'empty', COPY.empty), 'tools-empty');
    empty.hidden = true;
    const rows = tid(el('ul', 'tool-list'), 'tool-list');
    const box = el('div', 'tools-more-box');
    v.replaceChildren(head, status, retry, empty, rows, box);
    st.ui = { status, retry, empty, rows, box, more: null, refresh, heading };
    if (focusHeading) heading.focus({ preventScroll: true });
  }

  async function loadFirst() {
    const my = begin();
    const u = st.ui;
    if (!u) return;
    st.items = [];
    st.seen = new Set();
    st.nextCursor = null;
    u.rows.replaceChildren();
    u.retry.hidden = true;
    u.empty.hidden = true;
    renderMore();
    setStatus(COPY.loading, false);
    const r = await api('/api/tools?limit=' + PAGE, { signal: st.ac.signal });
    if (my !== st.gen || st.ui !== u) return;
    if (r.status === 200 && Array.isArray(r.body.items)) {
      setStatus('', false);
      addItems(r.body.items);
      st.nextCursor = typeof r.body.next_cursor === 'string' ? r.body.next_cursor : null;
      u.empty.hidden = st.items.length > 0;
      renderMore();
      return;
    }
    if (r.status === 403) return denied();
    setStatus(COPY.down, true);
    u.retry.hidden = false;
  }

  async function loadMore() {
    const u = st.ui;
    const my = st.gen;
    const cursor = st.nextCursor;
    const ac = st.ac;
    if (!u || !ac || typeof cursor !== 'string' || !u.more || u.more.disabled) return;
    u.more.disabled = true;
    setStatus('', false);
    const r = await api('/api/tools?limit=' + PAGE + '&cursor=' + encodeURIComponent(cursor), { signal: ac.signal });
    if (my !== st.gen || st.ui !== u) return;
    if (r.status === 200 && Array.isArray(r.body.items)) {
      addItems(r.body.items);
      st.nextCursor = typeof r.body.next_cursor === 'string' ? r.body.next_cursor : null;
      renderMore();
      return;
    }
    u.more.disabled = false;
    if (r.status === 403) return denied();
    setStatus(COPY.moreDown, true);
  }

  // ---- detail -------------------------------------------------------------------------------

  function allToolsLink() {
    const a = tid(el('a', 'back-link', 'All tools'), 'tools-all');
    a.href = '#tools';
    return a;
  }

  function buildDetail() {
    $('tools-list-view').hidden = true;
    $('tools-list-view').replaceChildren();
    st.ui = null;
    const v = $('tools-detail-view');
    v.hidden = false;
    return v;
  }

  function detailMessage(v, text, error, retry) {
    const p = tid(el('p', error ? 'error' : 'empty', text), 'tools-status');
    v.replaceChildren(p);
    if (retry) v.append(button('Try again', 'tools-retry', retry));
    v.append(allToolsLink());
  }

  async function loadDetail(name) {
    const my = begin();
    const v = buildDetail();
    st.loaded = null;
    if (name === null) return detailMessage(v, COPY.notFound, false);
    v.replaceChildren(tid(el('p', 'note', COPY.loadingOne), 'tools-status'));
    const r = await api('/api/tools/' + encodeURIComponent(name), { signal: st.ac.signal });
    if (my !== st.gen) return;
    if (r.status === 200 && isObj(r.body.manifest) && typeof r.body.etag === 'string') {
      st.loaded = { manifest: r.body.manifest, etag: r.body.etag };
      return renderDetail(v, name);
    }
    if (r.status === 404) return detailMessage(v, COPY.notFound, false);
    if (r.status === 403) return denied();
    detailMessage(v, COPY.down, true, () => loadDetail(name));
  }

  function renderDetail(v, name) {
    const heading = tid(el('h2', 'tools-heading', S(name)), 'tool-heading');
    heading.tabIndex = -1;
    const pre = tid(el('pre', 'tool-json'), 'tool-json');
    pre.setAttribute('role', 'region');
    pre.setAttribute('aria-label', 'Manifest of ' + S(name));
    pre.tabIndex = 0;
    // The pretty text keeps its line breaks; every line is escaped on its own.
    pre.append(doc.createTextNode(D.prettyJson(st.loaded.manifest).split('\n').map((l) => S(l)).join('\n')));
    const actions = el('div', 'tool-actions');
    actions.append(allToolsLink());
    v.replaceChildren(heading, pre, actions);
    heading.focus({ preventScroll: true });
  }

  // ---- public -------------------------------------------------------------------------------

  function init(hooks) {
    if (hooks && typeof hooks.expired === 'function') st.hooks.expired = hooks.expired;
    if (hooks && typeof hooks.toast === 'function') st.hooks.toast = hooks.toast;
    if (hooks && typeof hooks.denied === 'function') st.hooks.denied = hooks.denied;
  }

  // 200 yes, 403 no, 401 ends the session, anything else error (the tab stays: a transient failure never hides it).
  async function probe() {
    const r = await api('/api/tools?limit=1');
    if (r.status === 200) return 'yes';
    if (r.status === 403) return 'no';
    return 'error';
  }

  // The panel while the probe has not finished.
  function loading() {
    st.key = null;
    begin();
    st.loaded = null;
    $('tools-detail-view').hidden = true;
    $('tools-detail-view').replaceChildren();
    const v = $('tools-list-view');
    v.hidden = false;
    v.replaceChildren(tid(el('p', 'note', COPY.loading), 'tools-status'));
    st.ui = null;
  }

  function show(route) {
    const detail = route && route.view === 'tool';
    const key = detail ? 'tool:' + (route.name || '') : 'list';
    const fromDetail = typeof st.key === 'string' && st.key.startsWith('tool:');
    st.key = key;
    begin();
    if (detail) return loadDetail(route.name || null);
    buildList(fromDetail);
    return loadFirst();
  }

  function hide() {
    begin();
    st.ac = null;
    st.key = null;
    st.items = [];
    st.seen = new Set();
    st.nextCursor = null;
    st.loaded = null;
    st.ui = null;
    $('tools-list-view').replaceChildren();
    $('tools-detail-view').replaceChildren();
  }

  root.KCATools = { init, probe, loading, show, hide };
})(typeof self !== 'undefined' ? self : this);

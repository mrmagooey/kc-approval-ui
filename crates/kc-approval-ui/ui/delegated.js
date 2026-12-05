// The "Acting for others" tab: the people the user acts for, their pending approvals (with Approve and Deny where the grant and
// the user's own tool permission allow it), a short history of what was decided, and "Who can see you". DOM wiring only; the
// wording lives in render.js (unit tested). A pending card is built from the same pieces as the user's own cards (app.js hands
// them over in `init`), so the tool, reasons, rationale, API key and direct-tool-call lines read the same. Everything shown is
// built with createElement and textContent, and every string from the API goes through escapeInvisible first.
(function (root) {
  'use strict';
  const R = root.KCARender;
  const L = root.KCARelist;
  const doc = root.document;
  const $ = (id) => doc.getElementById(id);

  const WAIT_202_MS = 30000;
  const MISMATCH_LOCK_MS = 2000;
  const HISTORY_LIMIT = 25;

  const COPY = {
    gone: 'This request is no longer available to you.',
    decided: 'Someone already decided this.',
    needTool: 'You need every permission this call uses before you can decide.',
    unsupported: 'Acting for others is not available on this server.',
    loadFailed: 'Could not load this page. Reload to try again.',
  };

  const st = {
    hooks: { expired: () => {}, toast: () => {}, me: '', kit: null },
    shown: false,
    people: [],
    cards: new Map(), // approval id -> card
    ready: false, // a snapshot or list has arrived
    es: null,
    probing: false,
    gen: 0, // bumped by show() and hide(): a late answer for an older page is dropped
    historyGen: 0,
    askedPeople: new Set(), // usernames whose absence from the list already caused one re-list on this page visit
    retryTimer: 0,
    clock: 0,
  };

  const S = (v) => R.escapeInvisible(String(v));
  const kit = () => st.hooks.kit;
  const el = (tag, cls, text) => kit().el(tag, cls, text);

  function tid(node, id) {
    node.setAttribute('data-testid', id);
    return node;
  }

  async function api(path, opts, quiet) {
    let r;
    try {
      r = await root.fetch(path, { credentials: 'same-origin', ...(opts || {}) });
    } catch (_) {
      return { status: 0, body: { code: 'network', message: 'cannot reach the server' }, text: '' };
    }
    let text = '';
    try {
      text = await r.text();
    } catch (_) {
      return { status: 0, body: { code: 'network', message: 'cannot reach the server' }, text: '' };
    }
    let body = null;
    try {
      body = JSON.parse(text);
    } catch (_) {
      /* empty or not JSON */
    }
    if (r.status === 401 && !quiet) st.hooks.expired();
    return { status: r.status, body: body && typeof body === 'object' ? body : {}, text };
  }

  function setNotice(text) {
    const n = $('delegated-notice');
    n.textContent = text || '';
    n.hidden = !text;
  }

  function setConn(name) {
    const c = $('delegated-conn');
    c.hidden = !name;
    if (!name) return;
    c.textContent = name;
    c.dataset.state = name;
  }

  function init(hooks) {
    st.hooks = { ...st.hooks, ...hooks };
  }

  // ---- the people the user acts for, and who can see the user --------------------------------

  // Every page of a core list, following `next_cursor` until it is null (core pages by keyset and never cuts a list off silently).
  // Resolves to {status, items, complete} of the first failing page (items null), or of the whole list; `complete` is false only when
  // the page cap ended it. Pages of the largest size, so a list of a few thousand rows is a handful of requests.
  const ALL_PAGES = 40;
  async function pageAll(path) {
    const items = [];
    let cursor = '';
    for (let i = 0; i < ALL_PAGES; i++) {
      const q = new URLSearchParams({ limit: '500' });
      if (cursor) q.set('cursor', cursor);
      const r = await api(path + '?' + q);
      if (r.status !== 200 || !Array.isArray(r.body.items)) return { status: r.status, body: r.body, items: null, complete: false };
      items.push(...r.body.items);
      cursor = typeof r.body.next_cursor === 'string' ? r.body.next_cursor : '';
      if (!cursor) return { status: 200, body: r.body, items, complete: true };
    }
    return { status: 200, body: {}, items, complete: false };
  }

  // 'yes' when the tab is worth showing, 'no' when the backend has neither route (an older kubeclaw-core).
  async function probe() {
    const [u, m] = await Promise.all([api('/api/delegated/users', undefined, true), api('/api/access-grants', undefined, true)]);
    return u.status === 404 && m.status === 404 ? 'no' : 'yes';
  }

  function renderPeople() {
    const list = $('people-list');
    list.replaceChildren();
    for (const item of st.people) {
      const p = R.personRow(item, kit().fmtTime);
      const li = tid(el('li'), 'person');
      const name = tid(el('span', 'who-name', p.name), 'person-name');
      li.append(name);
      if (p.integration) li.append(tid(el('span', 'tag', 'integration'), 'person-integration'));
      li.append(tid(el('span', 'can', 'You can: ' + p.can.join(', ')), 'person-can'), tid(el('span', 'when', p.until), 'person-until'));
      list.append(li);
    }
    $('people-empty').hidden = st.people.length > 0;
  }

  async function loadPeople() {
    const gen = st.gen;
    const r = await pageAll('/api/delegated/users');
    if (gen !== st.gen) return;
    const items = r.items;
    if (items) st.people = items;
    else if (r.status === 404) st.people = []; // an older backend: nobody to act for
    else setNotice('Could not load the people you act for (' + S(r.body.message || r.status) + ').');
    renderPeople();
    // A card's explanation depends on the grant's scopes.
    for (const card of st.cards.values()) renderCard(card);
  }

  function grantItem(row) {
    const li = tid(el('li'), 'mine-item');
    li.append(tid(el('span', 'who-name', row.who), 'mine-who'));
    li.append(tid(el('span', 'can', 'Can: ' + row.can.join(', ')), 'mine-can'));
    if (row.reason) li.append(tid(el('span', 'why', 'Why: ' + row.reason), 'mine-reason'));
    li.append(tid(el('span', 'when', 'Since ' + row.since + '. ' + row.until), 'mine-when'));
    if (row.note) li.append(tid(el('span', 'when', row.note), 'mine-note'));
    return li;
  }

  async function loadMine() {
    const gen = st.gen;
    const r = await pageAll('/api/access-grants');
    if (gen !== st.gen) return;
    const err = $('mine-error');
    err.hidden = true;
    let items = [];
    if (r.items) items = r.items;
    else if (r.status !== 404) {
      err.textContent = 'Could not load who can see you (' + S(r.body.message || r.status) + ').';
      err.hidden = false;
    }
    const rows = R.grantRows(items, kit().fmtTime);
    $('mine-list').replaceChildren(...rows.active.map(grantItem));
    $('mine-ended').replaceChildren(...rows.ended.map(grantItem));
    $('mine-empty').hidden = rows.active.length > 0 || !err.hidden;
    $('mine-ended-title').hidden = rows.ended.length === 0;
  }

  // ---- pending cards -------------------------------------------------------------------------

  const nameOf = (view) => S(view && view.user && view.user.username ? view.user.username : 'someone');

  function updateTab() {
    const n = st.cards.size;
    const c = $('delegated-count');
    c.textContent = String(n);
    c.hidden = n === 0;
    $('delegated-empty').hidden = n > 0 || !st.ready;
  }

  function updateButtons(card) {
    const ready = card.view.can_decide === true && card.loaded && !card.inflight && !card.waiting && !card.expired;
    card.approve.disabled = !(ready && card.reviewable && card.pendingExpand === 0 && Date.now() >= card.lockUntil);
    card.deny.disabled = !ready;
    let hint = '';
    if (card.view.can_decide !== true) hint = '';
    else if (card.loading || (!card.loaded && !card.detailError)) hint = 'Loading the arguments.';
    else if (card.detailError) hint = 'The arguments could not be loaded, so nothing can be decided.';
    else if (card.expired) hint = 'This approval has expired.';
    else if (card.waiting) hint = 'A decision was sent and is waiting for confirmation.';
    else if (card.inflight) hint = 'Sending the decision.';
    else if (!card.reviewable) hint = 'These arguments cannot be displayed in full, so they cannot be approved here. You can still deny.';
    else if (card.pendingExpand > 0) hint = 'Show all of every collapsed value to enable Approve.';
    else if (Date.now() < card.lockUntil) hint = 'Approve is held for a moment because the arguments changed.';
    card.hint.textContent = hint;
    card.hint.hidden = !hint;
  }

  function makeCard(view) {
    const root_ = el('article', 'card delegated');
    tid(root_, 'card');
    root_.dataset.id = view.id;
    const head = el('div', 'card-head');
    const title = tid(el('h2', 'tool'), 'tool');
    title.id = 'dtitle-' + view.id;
    title.tabIndex = -1;
    const countdown = tid(el('span', 'countdown'), 'countdown');
    head.append(title, countdown);
    const whose = tid(el('p', 'whose'), 'whose');
    const meta = tid(el('dl', 'meta'), 'meta');
    const reasons = tid(el('ul', 'reasons'), 'reasons');
    const note = tid(el('p', 'readonly-note'), 'readonly-note');
    const label = el('div', 'args-label', 'Arguments');
    label.id = 'dargslabel-' + view.id;
    const args = tid(el('div', 'json'), 'args');
    args.tabIndex = 0;
    args.setAttribute('role', 'region');
    args.setAttribute('aria-labelledby', label.id + ' ' + title.id);
    args.textContent = 'Loading arguments...';
    const hint = tid(el('p', 'hint'), 'hint');
    hint.id = 'dhint-' + view.id;
    hint.hidden = true;
    const actions = el('div', 'actions');
    const approve = tid(el('button', 'primary', 'Approve'), 'approve');
    approve.type = 'button';
    const deny = tid(el('button', 'danger', 'Deny'), 'deny');
    deny.type = 'button';
    approve.setAttribute('aria-describedby', hint.id);
    deny.setAttribute('aria-describedby', hint.id);
    const recheck = tid(el('button', null, 'Check again'), 'recheck');
    recheck.type = 'button';
    recheck.hidden = true;
    actions.append(approve, deny, recheck);
    const status = tid(el('p', 'card-status'), 'card-status');
    status.setAttribute('role', 'status');
    root_.append(head, whose, meta, reasons, note, label, args, hint, actions, status);
    const card = {
      id: view.id,
      delegated: true,
      view,
      root: root_,
      title,
      countdown,
      whose,
      meta,
      reasons,
      note,
      label,
      args,
      hint,
      actions,
      approve,
      deny,
      recheck,
      status,
      detail: null,
      detailError: false,
      loaded: false,
      loading: false,
      inflight: false,
      waiting: false,
      expired: false,
      reviewable: true,
      pendingExpand: 0,
      lockUntil: 0,
      waitTimer: null,
      lockTimer: null,
    };
    card.refresh = () => updateButtons(card);
    approve.addEventListener('click', () => decide(card, 'approve'));
    deny.addEventListener('click', () => decide(card, 'deny'));
    recheck.addEventListener('click', async () => {
      if (card.loading) return;
      recheck.hidden = true;
      kit().setStatus(card, 'Checking...');
      await loadDetail(card, 'Still pending. Decide again, or check Recently decided.');
      if (st.cards.get(card.id) === card && !card.loaded && card.view.can_decide === true) recheck.hidden = false;
    });
    approve.disabled = true;
    deny.disabled = true;
    return card;
  }

  // Fills the card from its view: the same rows as an own card, plus whose request it is, and either the arguments and buttons
  // or the one line that says why there are none.
  function renderCard(card) {
    const v = card.view;
    const decidable = v.can_decide === true;
    card.title.textContent = S(v.tool);
    card.approve.setAttribute('aria-label', 'Approve ' + S(v.tool) + ' for ' + nameOf(v));
    card.deny.setAttribute('aria-label', 'Deny ' + S(v.tool) + ' for ' + nameOf(v));
    card.whose.textContent = R.whoseRequestText(v);
    kit().fillMeta(card);
    const why = R.cannotDecideText(v, R.scopesFor(st.people, v));
    card.note.textContent = why;
    card.note.hidden = decidable || !why;
    for (const part of [card.label, card.args, card.hint, card.actions, card.status]) part.hidden = !decidable;
    // A request whose end moved later is live again.
    if (card.expired && Date.parse(v.expires_at) - Date.now() > 0) {
      card.expired = false;
      card.countdown.classList.remove('low');
      if (!card.waiting) kit().setStatus(card, '');
    }
    kit().tickCard(card);
    updateButtons(card);
  }

  function group(name) {
    const box = $('delegated-cards');
    for (const g of box.children) if (g.dataset.user === name) return g;
    const g = tid(el('section', 'person-group'), 'person-group');
    g.dataset.user = name;
    const h = tid(el('h3', null, 'Requests from ' + name), 'person-group-title');
    g.append(h);
    const at = [...box.children].find((o) => o.dataset.user > name);
    if (at) at.before(g);
    else box.append(g);
    return g;
  }

  function insertCard(card) {
    const g = group(nameOf(card.view));
    const t = Date.parse(card.view.created_at) || 0;
    for (const other of g.querySelectorAll('.card')) {
      const oc = st.cards.get(other.dataset.id);
      if (oc && (Date.parse(oc.view.created_at) || 0) < t) {
        other.before(card.root);
        return;
      }
    }
    g.append(card.root);
  }

  // The view a card holds. The Digest row is the digest of the arguments the card actually displays (`card.detail`), never the one
  // a list or stream frame carries: that is only compared with it (see `upsert`).
  function shownView(card, view) {
    const v = { ...view };
    const shown = card && card.detail && view.can_decide === true ? card.detail.arguments_sha256 : undefined;
    if (typeof shown === 'string') v.arguments_sha256 = shown;
    else delete v.arguments_sha256;
    return v;
  }

  function upsert(view) {
    if (!view || view.state !== 'pending' || typeof view.id !== 'string') return;
    const have = st.cards.get(view.id);
    if (have) {
      const incoming = view.arguments_sha256;
      // A delegated object is complete on every delivery: it replaces what the card held.
      have.view = shownView(have, view);
      renderCard(have);
      if (view.can_decide === true) {
        const shown = have.detail && have.detail.arguments_sha256;
        // A frame without a digest says nothing about the arguments; only a different digest does.
        const differs = typeof incoming === 'string' && typeof shown === 'string' && incoming !== shown;
        if (have.loading) {
          // Whatever the running load brings is checked against the newest digest when it ends.
          if (typeof incoming === 'string') have.wantDigest = incoming;
        } else if (!have.loaded) {
          loadDetail(have);
        } else if (differs && !have.inflight) reviewAgain(have);
      }
      return;
    }
    const card = makeCard(shownView(null, view));
    if (view.can_decide === true && typeof view.arguments_sha256 === 'string') card.wantDigest = view.arguments_sha256;
    st.cards.set(view.id, card);
    insertCard(card);
    renderCard(card);
    updateTab();
    if (view.can_decide === true) loadDetail(card);
    // A request from someone not in the list yet (a grant made while the page was open): fetch the list again, once per person.
    const who = view.user && view.user.username;
    if (typeof who === 'string' && !st.askedPeople.has(who) && !st.people.some((p) => p.user && p.user.username === who)) {
      st.askedPeople.add(who);
      loadPeople();
    }
  }

  function removeCard(id, message) {
    const card = st.cards.get(id);
    if (!card) return;
    clearTimeout(card.waitTimer);
    clearTimeout(card.lockTimer);
    const hadFocus = card.root.contains(doc.activeElement) || card.hadFocus;
    const g = card.root.parentElement;
    card.root.remove();
    st.cards.delete(id);
    if (g && g.classList.contains('person-group') && !g.querySelector('.card')) g.remove();
    if (hadFocus && (!doc.activeElement || doc.activeElement === doc.body || !doc.body.contains(doc.activeElement))) {
      const next = doc.querySelector('#delegated-cards h2');
      (next || $('main')).focus();
    }
    updateTab();
    if (message) st.hooks.toast(message);
  }

  function detailFailed(card, msg) {
    card.loaded = false;
    card.detailError = true;
    kit().setStatus(card, '');
    card.args.replaceChildren(S(msg) + ' ');
    const retry = tid(el('button', null, 'Retry'), 'retry');
    retry.type = 'button';
    retry.addEventListener('click', () => loadDetail(card));
    card.args.append(retry);
    updateButtons(card);
  }

  // Loads the one approval so its arguments are drawn from the response text (numbers and member order as sent), as on an own
  // card. `okText` becomes the card status once they are shown.
  // A call while a load is in flight queues exactly one reload to run after it (the later call's texts win) and returns a promise
  // for that reload, so the card never stays on arguments an older answer showed.
  async function loadDetail(card, okText, okErr) {
    if (card.loading) {
      if (!card.queued) {
        card.queued = { okText, okErr, done: null };
        card.queued.promise = new Promise((resolve) => {
          card.queued.done = resolve;
        });
      } else {
        card.queued.okText = okText;
        card.queued.okErr = okErr;
      }
      return card.queued.promise;
    }
    await loadOnce(card, okText, okErr);
    while (card.queued) {
      const q = card.queued;
      card.queued = null;
      if (st.cards.get(card.id) === card) await loadOnce(card, q.okText, q.okErr);
      q.done();
    }
    // The newest digest a frame announced while this ran must be the one displayed.
    const want = card.wantDigest;
    card.wantDigest = null;
    if (st.cards.get(card.id) === card && card.loaded && typeof want === 'string' && card.detail && want !== card.detail.arguments_sha256) {
      await reviewAgain(card);
    }
  }

  async function loadOnce(card, okText, okErr) {
    card.loading = true;
    card.loaded = false;
    card.detailError = false;
    updateButtons(card);
    const r = await api('/api/delegated/approvals/' + encodeURIComponent(card.id));
    card.loading = false;
    if (st.cards.get(card.id) !== card) return;
    if (r.status === 404) return removeCard(card.id, COPY.gone);
    if (r.status !== 200) return detailFailed(card, 'Could not load the arguments (' + (r.body.message || r.status) + ').');
    const p = R.parseApproval(r.text);
    if (!p.ok || typeof p.meta.state !== 'string') return detailFailed(card, 'Could not read the arguments (invalid response).');
    if (p.meta.state !== 'pending') return removeCard(card.id, 'Already ' + S(p.meta.state) + ': ' + S(card.view.tool));
    if (p.meta.can_decide !== true) {
      // The grant or the user's tool permission changed: the card turns read-only, with its explanation.
      card.detail = null;
      card.view = p.meta;
      renderCard(card);
      return;
    }
    if (!p.args || !/^[0-9a-f]{64}$/.test(String(p.meta.arguments_sha256))) return detailFailed(card, 'The response has no usable arguments or digest.');
    card.detail = p.meta;
    card.analysis = p.args;
    card.view = p.meta;
    card.loaded = true;
    renderCard(card);
    // The arguments, drawn from the wire text.
    card.pendingExpand = p.args.collapsed;
    card.reviewable = p.args.reviewable;
    const frag = doc.createDocumentFragment();
    kit().renderValue(p.args.tree, frag, card);
    card.args.replaceChildren(frag);
    card.args.setAttribute('data-digest', String(p.meta.arguments_sha256));
    if (okText) kit().setStatus(card, okText, okErr);
    else if (card.expired) kit().setStatus(card, 'This approval has expired in kubeclaw.', true);
    else kit().setStatus(card, '');
    updateButtons(card);
  }

  async function reviewAgain(card) {
    kit().setStatus(card, 'Arguments changed, review again.', true);
    await loadDetail(card, 'Arguments changed, review again.', true);
    if (st.cards.get(card.id) !== card || !card.loaded) return;
    card.lockUntil = Date.now() + MISMATCH_LOCK_MS;
    clearTimeout(card.lockTimer);
    card.lockTimer = setTimeout(() => updateButtons(card), MISMATCH_LOCK_MS + 20);
    updateButtons(card);
  }

  function restoreFocus(card, decision) {
    const had = card.hadFocus;
    card.hadFocus = false;
    if (!had) return;
    const btn = decision === 'approve' ? card.approve : card.deny;
    (btn.disabled ? card.title : btn).focus();
  }

  function waitForResolve(card, text) {
    card.hadFocus = false;
    card.waiting = true;
    kit().setStatus(card, text);
    updateButtons(card);
    clearTimeout(card.waitTimer);
    card.recheck.hidden = true;
    card.waitTimer = setTimeout(() => {
      card.waiting = false;
      kit().setStatus(card, 'Decision sent; check Recently decided.');
      card.recheck.hidden = false;
      updateButtons(card);
    }, WAIT_202_MS);
  }

  function lateOutcome(card, decision, r) {
    const what = S(card.view.tool) + ' for ' + nameOf(card.view);
    const code = r.body && r.body.code;
    if (r.status === 200) return kit().cap(S(r.body.state || decision)) + ': ' + what;
    if (r.status === 202) return 'Decision sent, waiting for confirmation: ' + what;
    if (r.status === 409 && code === 'not_pending') return COPY.decided;
    if (r.status === 404) return COPY.gone;
    if (r.status === 0 || r.status === 502 || r.status === 504 || r.status === 408) return 'The decision may not have been recorded: ' + what;
    return 'The decision was not recorded: ' + what;
  }

  async function decide(card, decision) {
    if (card.inflight || card.waiting || !card.loaded || card.view.can_decide !== true) return;
    card.hadFocus = card.root.contains(doc.activeElement);
    card.inflight = true;
    kit().setStatus(card, 'Sending...');
    updateButtons(card);
    const gen = st.gen;
    const r = await api('/api/delegated/approvals/' + encodeURIComponent(card.id) + '/decision', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ decision, arguments_sha256: card.detail.arguments_sha256 }),
    });
    if (st.cards.get(card.id) !== card) {
      // The page was left (or reopened) while the decision was on its way: the card is gone, so the outcome goes in a toast.
      if (gen !== st.gen) st.hooks.toast(lateOutcome(card, decision, r));
      return;
    }
    card.inflight = false;
    const code = r.body && r.body.code;
    const tool = S(card.view.tool);
    if (r.status === 200) {
      removeCard(card.id, kit().cap(S(r.body.state || decision)) + ': ' + tool + ' for ' + nameOf(card.view));
      if (st.shown) loadHistory();
    } else if (r.status === 202) {
      waitForResolve(card, 'Recorded, waiting for confirmation...');
    } else if (r.status === 409 && code === 'not_pending') {
      removeCard(card.id, COPY.decided);
      if (st.shown) loadHistory();
    } else if (r.status === 409 && code === 'arguments_mismatch') {
      await reviewAgain(card);
      restoreFocus(card, decision);
    } else if (r.status === 403 && code === 'tool_grant_required') {
      // The user's own permission for this tool is missing: nothing can be decided here, so the card turns read-only.
      const view = { ...card.view, can_decide: false };
      delete view.arguments;
      delete view.arguments_sha256;
      card.view = view;
      card.loaded = false;
      kit().setStatus(card, '');
      renderCard(card);
      card.note.textContent = COPY.needTool;
      card.note.hidden = false;
    } else if (r.status === 404) {
      removeCard(card.id, COPY.gone);
    } else if (r.status === 0 || r.status === 502 || r.status === 504 || r.status === 408) {
      kit().setStatus(card, 'The decision may not have been recorded; check Recently decided.', true);
      updateButtons(card);
      restoreFocus(card, decision);
    } else {
      kit().setStatus(card, 'The decision was not recorded: ' + S(r.body.message || 'error ' + r.status), true);
      updateButtons(card);
      restoreFocus(card, decision);
    }
  }

  // ---- live data -----------------------------------------------------------------------------

  function listPending() {
    return L.listAll(async (cursor) => {
      const q = new URLSearchParams({ status: 'pending', limit: '100' });
      if (cursor) q.set('cursor', cursor);
      const r = await api('/api/delegated/approvals?' + q);
      return r.status === 200 && Array.isArray(r.body.items) ? r.body : null;
    });
  }

  // `authoritative`: cards missing from `items` are gone (a request that is no longer visible to the user included).
  function applyPending(items, authoritative) {
    st.ready = true;
    const plan = L.planApply([...st.cards.keys()], items, authoritative);
    for (const id of plan.remove) removeCard(id, null);
    for (const v of plan.upsert) upsert(v);
    updateTab();
  }

  const relister = L.makeRelister({
    list: () => (st.shown ? listPending() : Promise.resolve(null)),
    apply: applyPending,
    sleep: (ms) => new Promise((resolve) => setTimeout(resolve, ms)),
  });

  function onResolved(view) {
    const card = view && st.cards.get(view.id);
    if (card) removeCard(view.id, kit().cap(S(view.state)) + ': ' + S(card.view.tool) + ' for ' + nameOf(card.view));
    if (st.shown) loadHistory();
  }

  function parse(e) {
    try {
      return JSON.parse(e.data);
    } catch (_) {
      return null;
    }
  }

  function connect() {
    if (!st.shown || st.es) return;
    const es = new root.EventSource('/api/delegated/approvals/events');
    st.es = es;
    es.addEventListener('snapshot', (e) => {
      const d = parse(e);
      if (!d || !Array.isArray(d.items)) return;
      setNotice('');
      relister.cancel(); // a snapshot supersedes any re-list in progress
      setConn('live');
      applyPending(d.items, true);
    });
    es.addEventListener('approval.created', (e) => {
      const v = parse(e);
      if (v) upsert(v);
    });
    es.addEventListener('approval.resolved', (e) => {
      const v = parse(e);
      if (v) onResolved(v);
    });
    es.addEventListener('reset', () => {
      setConn('reconnecting');
      relister.start();
    });
    es.addEventListener('session_expired', () => {
      es.close();
      st.hooks.expired();
    });
    es.addEventListener('error', () => {
      if (st.es !== es || !st.shown) return;
      setConn('reconnecting');
      // The browser retries by itself while CONNECTING. CLOSED means the server refused the stream (401, 404, 429...), and
      // EventSource does not say which, so ask with fetch.
      if (es.readyState === root.EventSource.CLOSED) {
        st.es = null;
        probeStream();
      }
    });
  }

  async function probeStream() {
    if (st.probing || !st.shown) return;
    st.probing = true;
    let delay = 5000;
    let again = true;
    const ac = new root.AbortController();
    try {
      const r = await root.fetch('/api/delegated/approvals/events', {
        credentials: 'same-origin',
        headers: { Accept: 'text/event-stream' },
        signal: ac.signal,
      });
      if (r.status === 200) {
        delay = 1000;
        setNotice('');
      } else if (r.status === 401) {
        again = false;
        st.hooks.expired();
      } else if (r.status === 404) {
        // A backend without delegated access: say so and stop.
        again = false;
        setConn('');
        setNotice(COPY.unsupported);
      } else if (r.status === 429) {
        setNotice('Too many tabs are open for your account, so live updates are paused. Close another tab; retrying.');
        delay = 10000;
      } else setNotice('Live updates are unavailable right now (' + r.status + '). Retrying.');
    } catch (_) {
      setNotice('Live updates are unavailable right now. Retrying.');
    } finally {
      ac.abort();
      st.probing = false;
    }
    if (again && st.shown) st.retryTimer = setTimeout(connect, delay);
  }

  // ---- recently decided ----------------------------------------------------------------------

  function historyRow(v) {
    const li = tid(el('li'), 'delegated-history-item');
    const name = nameOf(v);
    li.dataset.state = String(v.state).replace(/[^a-z_]/g, '');
    const left = el('span', null, S(v.tool) + ' for ' + name);
    const badge = tid(el('span', 'badge', S(v.state)), 'delegated-history-state');
    badge.dataset.state = String(v.state).replace(/[^a-z_]/g, '');
    const bits = [];
    const by = v.resolution === 'delegate' ? R.delegateDecisionText(v, st.hooks.me) : R.resolutionText(v.resolution);
    if (by) bits.push(by);
    const runLine = R.runText({ agent_run: v.agent_run });
    if (runLine) bits.push(runLine);
    const keyLine = R.apiKeyText(v);
    if (keyLine) bits.push('API key ' + keyLine);
    if (v.decided_at) bits.push('decided ' + S(kit().fmtTime(v.decided_at)));
    bits.push('requested ' + S(kit().fmtTime(v.created_at)));
    const sub = tid(el('span', 'sub', bits.join(' - ')), 'delegated-history-sub');
    li.append(left, badge, sub);
    return li;
  }

  // core's list takes one `status` at a time and has no "not pending", so the decided rows are the newest of each of the four
  // decided states, merged newest first (a page of HISTORY_LIMIT per state holds every row the merged top HISTORY_LIMIT can use).
  const DECIDED_STATES = ['approved', 'denied', 'expired', 'cancelled'];

  async function loadHistory() {
    const gen = ++st.historyGen;
    const rs = await Promise.all(DECIDED_STATES.map((s) => api('/api/delegated/approvals?status=' + s + '&limit=' + HISTORY_LIMIT)));
    if (gen !== st.historyGen || !st.shown) return;
    const err = $('delegated-history-error');
    const list = $('delegated-history');
    if (rs.every((r) => r.status === 404)) {
      list.replaceChildren();
      err.hidden = true;
      $('delegated-history-empty').hidden = false;
      return;
    }
    const bad = rs.find((r) => r.status !== 200 || !Array.isArray(r.body.items));
    if (bad) {
      err.textContent = 'Could not load recent decisions (' + S(bad.body.message || bad.status) + ').';
      err.hidden = false;
      return;
    }
    err.hidden = true;
    const at = (v) => Date.parse(v.created_at) || 0;
    const items = rs
      .flatMap((r) => r.body.items)
      .filter((v) => v && typeof v === 'object' && v.state !== 'pending')
      .sort((a, b) => at(b) - at(a) || String(b.id).localeCompare(String(a.id)))
      .slice(0, HISTORY_LIMIT);
    const rows = items.map(historyRow);
    list.replaceChildren(...rows);
    $('delegated-history-empty').hidden = rows.length > 0;
  }

  // ---- show and hide -------------------------------------------------------------------------

  function show() {
    if (st.shown) return;
    st.shown = true;
    st.gen += 1;
    st.ready = false;
    st.askedPeople.clear();
    setNotice('');
    setConn('connecting');
    updateTab();
    loadPeople();
    loadMine();
    loadHistory();
    connect();
    clearInterval(st.clock);
    st.clock = setInterval(() => {
      for (const card of st.cards.values()) kit().tickCard(card);
    }, 1000);
  }

  function hide() {
    st.shown = false;
    st.gen += 1;
    st.historyGen += 1;
    clearTimeout(st.retryTimer);
    clearInterval(st.clock);
    relister.cancel();
    if (st.es) st.es.close();
    st.es = null;
    for (const card of st.cards.values()) {
      clearTimeout(card.waitTimer);
      clearTimeout(card.lockTimer);
    }
    st.cards.clear();
    st.people = [];
    st.ready = false;
    $('delegated-cards').replaceChildren();
    $('people-list').replaceChildren();
    $('delegated-history').replaceChildren();
    $('mine-list').replaceChildren();
    $('mine-ended').replaceChildren();
    $('delegated-count').hidden = true;
  }

  root.KCADelegated = { init, probe, show, hide };
})(typeof self !== 'undefined' ? self : this);

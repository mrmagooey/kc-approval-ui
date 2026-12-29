// The approvals UI. All server-supplied text is set with textContent (or appended as a text
// node); this file never builds markup from data.
(() => {
  'use strict';
  const R = window.KCARender;
  const L = window.KCARelist;
  const KS = window.KCAStream;
  const A = window.KCAActivity;
  const T = window.KCATools;
  const TK = window.KCATasks;
  const TQ = window.KCATasksQuery;
  const D = window.KCADelegated;
  const N = window.KCANotices;
  const $ = (id) => document.getElementById(id);

  const WAIT_202_MS = 30000;
  const MISMATCH_LOCK_MS = 2000;
  const WARN_BEFORE_S = 300;
  const TOAST_MS = 10000;

  const app = {
    me: null,
    expiresAt: 0, // unix seconds
    cards: new Map(), // id -> card
    conn: 'connecting',
    es: null,
    leaving: false,
    linkedHash: '', // the `#approval=` hash being handled, so one hash runs once
    linkedTimer: 0,
    ready: false, // a snapshot or list has arrived
    loggingOut: false,
    probing: false,
    view: 'pending',
    features: {}, // the boolean members of the session object's `features`, as /api/me serves them
    delegated: { access: 'yes' }, // 'no' (features.delegated_access is false) hides the tab and sends a link to Pending
    tasks: { access: 'unknown', canReadRuns: null }, // 'yes' or 'no' from /api/me (can_read_tasks); 'unknown' only while the fallback probe runs; canReadRuns is can_read_agent_runs (null: not said)
    tools: { access: 'unknown' }, // 'yes' or 'no' from /api/me (can_read_tools); 'unknown' only while the fallback probe runs (no keeps the tab hidden)
    history: { filter: 'all', cursor: null, loading: false, gen: 0, userMore: 0 },
  };

  // Every piece of server-supplied display text goes through here: invisible, control and
  // bidi characters become visible \\uXXXX escapes.
  const S = (v) => R.escapeInvisible(String(v));

  function el(tag, cls, text) {
    const e = document.createElement(tag);
    if (cls) e.className = cls;
    if (text !== undefined) e.textContent = text;
    return e;
  }

  // ---- plumbing -----------------------------------------------------------------------------

  function goLogin(expired) {
    if (app.leaving) return;
    app.leaving = true;
    if (app.es) app.es.close();
    A.hide();
    T.hide();
    TK.hide();
    N.hide();
    D.hide();
    // Signing out ends the stream too; that is not an expiry.
    // Keep a deep link across the sign-in. (login.js restores it; its regex must stay in sync with R.deepLinkId.)
    const link = R.deepLinkId(location.hash);
    const act = R.activityLinkId(location.hash);
    const tl = R.toolsLinkId(location.hash);
    const tk = TQ.parseFragment(location.hash);
    const keep = R.delegatedLink(location.hash)
      ? '#delegated'
      : R.noticesLink(location.hash)
        ? '#notices'
        : link
          ? '#approval=' + link
          : act
            ? act.view === 'list'
              ? '#activity'
              : '#turn=' + act.id
            : tl
              ? tl.view === 'list'
                ? '#tools'
                : '#tool=' + tl.name
              : tk
                ? tk.view === 'list'
                  ? '#tasks'
                  : tk.id
                    ? '#task=' + tk.id
                    : null
                : null;
    if (keep) {
      try {
        sessionStorage.setItem('kca.deeplink', keep);
      } catch (_) {
        /* storage unavailable: the link is lost, nothing else */
      }
    }
    location.replace(expired && !app.loggingOut ? '/login?reason=expired' : '/login');
  }

  async function api(path, opts, quiet) {
    let r;
    try {
      r = await fetch(path, { credentials: 'same-origin', ...(opts || {}) });
    } catch (_) {
      return { status: 0, body: { code: 'network', message: 'cannot reach the server' } };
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
    // Any 401 means there is no session any more.
    if (r.status === 401 && !quiet) goLogin(true);
    return { status: r.status, body: body && typeof body === 'object' ? body : {}, text, headers: r.headers };
  }

  function toast(text) {
    const t = el('div', 'toast', text);
    t.setAttribute('data-testid', 'toast');
    const box = $('toasts');
    box.append(t);
    while (box.children.length > 5) box.firstChild.remove();
    setTimeout(() => t.remove(), TOAST_MS);
  }

  function setNotice(text) {
    const n = $('notice');
    n.textContent = text || '';
    n.hidden = !text;
  }

  function setConn(name) {
    app.conn = name;
    const c = $('conn');
    c.textContent = name;
    c.dataset.state = name;
  }

  function title() {
    const n = app.cards.size;
    $('pending-count').textContent = String(n);
    document.title = n > 0 ? '(' + n + ') Approvals' : 'Approvals';
    $('empty').hidden = n > 0 || !app.ready;
  }

  function fmtTime(iso) {
    const d = new Date(iso);
    return Number.isNaN(d.getTime()) ? String(iso) : d.toLocaleString();
  }

  function fmtClock(unixSeconds) {
    return new Date(unixSeconds * 1000).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });
  }

  function cap(s) {
    s = String(s);
    return s.charAt(0).toUpperCase() + s.slice(1);
  }

  // ---- cards --------------------------------------------------------------------------------

  function reasonText(r) {
    if (!r || typeof r !== 'object') return S(r);
    switch (r.kind) {
      case 'requires_approval':
        return 'The tool is flagged as requiring approval.';
      case 'egress_profile':
        return 'The tool has an egress profile that requires approval.';
      case 'approval_tools':
        return 'The capability lists this tool as needing approval.';
      case 'guard_ask':
        return 'Guard ' + S(r.guard) + ' asked: ' + S(r.message);
      default:
        return S(r.kind);
    }
  }

  function row(dl, k, v) {
    dl.append(el('dt', null, k), el('dd', null, v));
  }

  // The model's own statement of why it made the call. UNTRUSTED: a prompt-injected model can
  // lie here, so it is labelled unverified, set apart from system-supplied rows, escaped by S()
  // and inserted as text only. The arguments below remain the authority.
  const RAT_CARD_MAX = 500; // core caps at 500; defence in depth
  const RAT_HIST_MAX = 80;
  const clip = R.clip;

  function rationaleRow(card) {
    const text = R.rationaleOf(card.view);
    // A direct tool call has no assistant behind it: a program asked for exactly this tool and these arguments, so there is no
    // assistant's reason, and saying "No reason given / Written by the assistant" would be wrong. Any text that does arrive is
    // still shown, as an unverified reason of whoever made the request.
    const direct = R.isDirectToolCall(card.view);
    const label = direct ? (text === null ? 'Requested by' : 'Stated reason (unverified)') : "Assistant's stated reason (unverified)";
    const none = direct ? 'A program, through the API. No assistant chose this call.' : 'No reason given';
    const hintText = direct ? 'Nothing here explains the request; check the arguments below.' : 'Written by the assistant; check the arguments below.';
    const dt = el('dt', 'rat-label', label);
    dt.id = 'ratlabel-' + card.id;
    const hint = el('small', 'rat-hint', hintText);
    hint.id = 'rathint-' + card.id;
    const val = el('blockquote', text === null ? 'rat rat-none' : 'rat', text === null ? none : '\u201c' + S(clip(text, RAT_CARD_MAX)) + '\u201d');
    val.setAttribute('data-testid', 'rationale');
    if (text !== null) {
      // Bounded height, so a long text cannot push the arguments and buttons away; the box is
      // focusable so keyboard users can scroll it.
      val.tabIndex = 0;
      val.setAttribute('role', 'region');
      val.setAttribute('aria-labelledby', dt.id);
      val.setAttribute('aria-describedby', hint.id);
    }
    const dd = el('dd', 'rat-dd');
    dd.append(val, hint);
    card.meta.append(dt, dd);
  }

  function renderMeta(card) {
    const v = card.view;
    card.title.textContent = S(v.tool);
    card.approve.setAttribute('aria-label', 'Approve ' + S(v.tool));
    card.deny.setAttribute('aria-label', 'Deny ' + S(v.tool));
    card.announced.hidden = v.announced !== true;
    fillMeta(card);
    tickCard(card);
  }

  // The rows under a card's title and its reasons list: the same on a user's own card and on a card a delegate sees for someone
  // else (delegated.js). `card` needs `view`, `id`, `meta` and `reasons`. A delegate who may not decide has no digest.
  function fillMeta(card) {
    const v = card.view;
    card.meta.replaceChildren();
    rationaleRow(card);
    row(card.meta, 'Source', R.sourceText(v.source));
    const runLine = R.runText(v);
    if (runLine) row(card.meta, 'Run', runLine);
    const startedBy = R.startedByText(v);
    if (startedBy) row(card.meta, 'Started by', startedBy);
    const parentTask = R.parentTaskText(v);
    if (parentTask) row(card.meta, 'Parent task', parentTask);
    // Which of the user's API keys asked, when a key (not a signed-in session) made the request.
    const keyLine = R.apiKeyText(v);
    if (keyLine) row(card.meta, 'API key', keyLine);
    row(card.meta, 'Conversation', S(v.conversation_ref));
    row(card.meta, 'Channel', S(v.channel_instance));
    row(card.meta, 'Requested', S(fmtTime(v.created_at)));
    if (typeof v.arguments_sha256 === 'string' || !card.delegated) row(card.meta, 'Digest', 'sha256:' + S(String(v.arguments_sha256 || '').slice(0, 12)));
    card.reasons.replaceChildren();
    const reasons = Array.isArray(v.reasons) ? v.reasons : [];
    for (const r of reasons) card.reasons.append(el('li', null, reasonText(r)));
    if (v.rewritten_by) card.reasons.append(el('li', null, 'Arguments rewritten by guard ' + S(v.rewritten_by)));
    card.reasons.hidden = card.reasons.children.length === 0;
  }

  // A card that is not one of the user's own (delegated.js) has its own button rules and says so with `card.refresh`.
  function refresh(card) {
    if (card.refresh) card.refresh();
    else updateButtons(card);
  }

  function updateButtons(card) {
    const ready = card.loaded && !card.inflight && !card.waiting && !card.expired;
    card.approve.disabled = !(ready && card.reviewable && card.pendingExpand === 0 && Date.now() >= card.lockUntil);
    card.deny.disabled = !ready;
    let hint = '';
    if (card.loading || (!card.loaded && !card.detailError)) hint = 'Loading the arguments.';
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

  function setStatus(card, text, isErr) {
    card.status.textContent = text || '';
    card.status.classList.toggle('err', !!isErr);
  }

  function renderValue(node, parent, card) {
    switch (node.t) {
      case 'lit':
        parent.append(el('span', 'n', node.text));
        break;
      case 'deep':
        parent.append(el('span', 'deep', node.text));
        break;
      case 'str':
        parent.append(strNode(node, 's', card));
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
          if (arr) renderValue(it, line, card);
          else {
            line.append(strNode(it.key, 'k', card), ': ');
            renderValue(it.value, line, card);
          }
          if (i < items.length - 1) line.append(',');
          body.append(line);
        });
        parent.append(body, arr ? ']' : '}');
      }
    }
  }

  function strNode(node, cls, card) {
    const wrap = el('span');
    const text = el('span', cls, node.collapsed ? node.preview : node.text);
    wrap.append(text);
    if (node.collapsed) {
      const dots = el('span', 'n', ' ... ');
      const b = el('button', 'expand', 'show all (' + node.bytes + ' bytes)');
      b.type = 'button';
      b.setAttribute('data-testid', 'expand');
      b.addEventListener('click', () => {
        text.textContent = node.text;
        dots.remove();
        b.remove();
        card.pendingExpand -= 1;
        refresh(card);
      });
      wrap.append(dots, b);
    }
    return wrap;
  }

  function renderArgs(card) {
    const a = card.analysis;
    card.pendingExpand = a.collapsed;
    card.reviewable = a.reviewable;
    const frag = document.createDocumentFragment();
    renderValue(a.tree, frag, card);
    card.args.replaceChildren(frag);
    card.args.setAttribute('data-digest', String(card.detail.arguments_sha256));
  }

  function makeCard(view) {
    const root = el('article', 'card');
    root.setAttribute('data-testid', 'card');
    root.dataset.id = view.id;
    const head = el('div', 'card-head');
    const title = el('h2', 'tool');
    title.id = 'title-' + view.id;
    title.tabIndex = -1;
    title.setAttribute('data-testid', 'tool');
    const countdown = el('span', 'countdown');
    countdown.setAttribute('data-testid', 'countdown');
    head.append(title, countdown);
    const announced = el('p', 'announced', 'Announced in the conversation');
    announced.setAttribute('data-testid', 'announced');
    announced.hidden = true;
    const meta = el('dl', 'meta');
    meta.setAttribute('data-testid', 'meta');
    const reasons = el('ul', 'reasons');
    reasons.setAttribute('data-testid', 'reasons');
    const label = el('div', 'args-label', 'Arguments');
    label.id = 'argslabel-' + view.id;
    const args = el('div', 'json');
    args.setAttribute('data-testid', 'args');
    args.tabIndex = 0;
    args.setAttribute('role', 'region');
    args.setAttribute('aria-labelledby', label.id + ' ' + title.id);
    args.textContent = 'Loading arguments...';
    const hint = el('p', 'hint');
    hint.setAttribute('data-testid', 'hint');
    hint.id = 'hint-' + view.id;
    hint.hidden = true;
    const actions = el('div', 'actions');
    const approve = el('button', 'primary', 'Approve');
    approve.type = 'button';
    approve.setAttribute('data-testid', 'approve');
    const deny = el('button', 'danger', 'Deny');
    deny.type = 'button';
    deny.setAttribute('data-testid', 'deny');
    // A disabled button is still described: the hint says why.
    approve.setAttribute('aria-describedby', hint.id);
    deny.setAttribute('aria-describedby', hint.id);
    const recheck = el('button', null, 'Check again');
    recheck.type = 'button';
    recheck.hidden = true;
    recheck.setAttribute('data-testid', 'recheck');
    actions.append(approve, deny, recheck);
    const status = el('p', 'card-status');
    status.setAttribute('data-testid', 'card-status');
    status.setAttribute('role', 'status');
    root.append(head, announced, meta, reasons, label, args, hint, actions, status);

    const card = {
      id: view.id,
      view,
      root,
      title,
      countdown,
      announced,
      meta,
      reasons,
      args,
      hint,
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
    approve.addEventListener('click', () => decide(card, 'approve'));
    deny.addEventListener('click', () => decide(card, 'deny'));
    recheck.addEventListener('click', async () => {
      if (card.loading) return;
      recheck.hidden = true;
      setStatus(card, 'Checking...');
      await loadDetail(card, 'Still pending. Decide again, or check History.');
      // A failed check leaves the error and its Retry in the arguments area; keep this button.
      if (app.cards.get(card.id) === card && !card.loaded) recheck.hidden = false;
    });
    approve.disabled = true;
    deny.disabled = true;
    return card;
  }

  function insertCard(card) {
    // Newest first; the list is small, so a linear scan is fine.
    const t = Date.parse(card.view.created_at) || 0;
    for (const other of $('cards').children) {
      const oc = app.cards.get(other.dataset.id);
      if (oc && (Date.parse(oc.view.created_at) || 0) < t) {
        other.before(card.root);
        return;
      }
    }
    $('cards').append(card.root);
  }

  function upsert(view) {
    if (!view || view.status !== 'pending') return;
    const have = app.cards.get(view.id);
    if (have) {
      have.view = R.mergeView(have.view, view);
      renderMeta(have);
      // The arguments changed under the card: review the new ones.
      if (have.loaded && !have.inflight && view.arguments_sha256 && have.detail && view.arguments_sha256 !== have.detail.arguments_sha256) {
        reviewAgain(have);
      }
      return;
    }
    const card = makeCard(view);
    app.cards.set(view.id, card);
    insertCard(card);
    renderMeta(card);
    title();
    loadDetail(card);
  }

  function removeCard(id, message) {
    const card = app.cards.get(id);
    if (!card) return;
    clearTimeout(card.waitTimer);
    clearTimeout(card.lockTimer);
    let target = null;
    // A button that was focused when it was disabled for the request has lost focus by now.
    const lost = card.hadFocus && (!document.activeElement || document.activeElement === document.body);
    if (lost || card.root.contains(document.activeElement)) {
      const sib = card.root.nextElementSibling || card.root.previousElementSibling;
      target = sib ? sib.querySelector('h2') : $('main');
    }
    card.root.remove();
    app.cards.delete(id);
    if (target) target.focus();
    title();
    if (message) toast(message);
  }

  function detailFailed(card, msg) {
    card.loaded = false;
    card.detailError = true;
    setStatus(card, '');
    card.args.replaceChildren(S(msg) + ' ');
    const retry = el('button', null, 'Retry');
    retry.type = 'button';
    retry.setAttribute('data-testid', 'retry');
    retry.addEventListener('click', () => loadDetail(card));
    card.args.append(retry);
    updateButtons(card);
  }

  // `okText` becomes the card status once the arguments are shown (empty clears it).
  async function loadDetail(card, okText, okErr) {
    if (card.loading) return;
    card.loading = true;
    card.loaded = false;
    card.detailError = false;
    updateButtons(card);
    const r = await api('/api/approvals/' + encodeURIComponent(card.id));
    card.loading = false;
    if (app.leaving || app.cards.get(card.id) !== card) return;
    if (r.status === 404) {
      removeCard(card.id, 'No longer available: ' + S(card.view.tool));
    } else if (r.status !== 200) {
      detailFailed(card, 'Could not load the arguments (' + (r.body.message || r.status) + ').');
    } else {
      // The arguments are rendered from the response text, not from a parsed copy, so numbers and
      // member order are shown exactly as sent.
      const p = R.parseApproval(r.text);
      if (!p.ok || typeof p.meta.status !== 'string') {
        detailFailed(card, 'Could not read the arguments (invalid response).');
      } else if (p.meta.status !== 'pending') {
        removeCard(card.id, 'Already ' + S(p.meta.status) + ': ' + S(card.view.tool));
      } else if (!p.args || !/^[0-9a-f]{64}$/.test(String(p.meta.arguments_sha256))) {
        detailFailed(card, 'The response has no usable arguments or digest.');
      } else {
        card.detail = p.meta;
        card.analysis = p.args;
        card.view = R.mergeView(card.view, p.meta);
        card.loaded = true;
        renderMeta(card);
        renderArgs(card);
        if (okText) setStatus(card, okText, okErr);
        else if (card.expired) setStatus(card, 'This approval has expired in kubeclaw.', true);
        else setStatus(card, '');
        updateButtons(card);
      }
    }
  }

  // After an outcome that keeps the card: focus goes back to the button that was clicked (or the
  // card heading while that button is disabled).
  function restoreFocus(card, decision) {
    const had = card.hadFocus;
    card.hadFocus = false;
    if (!had || app.leaving) return;
    const btn = decision === 'approve' ? card.approve : card.deny;
    (btn.disabled ? card.title : btn).focus();
  }

  // The arguments changed under the card: show the new ones and hold Approve for a moment.
  async function reviewAgain(card) {
    setStatus(card, 'Arguments changed, review again.', true);
    await loadDetail(card, 'Arguments changed, review again.', true);
    if (app.cards.get(card.id) !== card || !card.loaded) return;
    card.lockUntil = Date.now() + MISMATCH_LOCK_MS;
    clearTimeout(card.lockTimer);
    card.lockTimer = setTimeout(() => updateButtons(card), MISMATCH_LOCK_MS + 20);
    updateButtons(card);
  }

  // ---- deciding -----------------------------------------------------------------------------

  async function decide(card, decision) {
    if (card.inflight || card.waiting || !card.loaded) return;
    card.hadFocus = card.root.contains(document.activeElement);
    card.inflight = true;
    setStatus(card, 'Sending...');
    updateButtons(card);
    const r = await api('/api/approvals/' + encodeURIComponent(card.id) + '/decision', {
      method: 'POST',
      headers: { 'Content-Type': 'application/json' },
      body: JSON.stringify({ decision, arguments_sha256: card.detail.arguments_sha256 }),
    });
    if (app.leaving || app.cards.get(card.id) !== card) return;
    card.inflight = false;
    const code = r.body && r.body.code;
    const tool = S(card.view.tool);
    if (r.status === 200) {
      removeCard(card.id, cap(S(r.body.status || decision)) + ': ' + tool);
    } else if (r.status === 202) {
      waitForResolve(card, 'Recorded, waiting for confirmation...');
    } else if (r.status === 409 && code === 'not_pending') {
      if (r.body.status === 'pending') waitForResolve(card, 'A decision is already in progress, waiting for confirmation...');
      else removeCard(card.id, 'Already ' + (typeof r.body.status === 'string' ? S(r.body.status) : 'resolved') + ': ' + tool);
    } else if (r.status === 409 && code === 'arguments_mismatch') {
      await reviewAgain(card);
      restoreFocus(card, decision);
    } else if (r.status === 404) {
      removeCard(card.id, 'No longer available: ' + tool);
    } else if (r.status === 0 || r.status === 502 || r.status === 504 || r.status === 408) {
      // The request may have reached kubeclaw even though no answer came back.
      setStatus(card, 'The decision may not have been recorded; check History.', true);
      updateButtons(card);
      restoreFocus(card, decision);
    } else {
      setStatus(card, 'The decision was not recorded: ' + S(r.body.message || 'error ' + r.status), true);
      updateButtons(card);
      restoreFocus(card, decision);
    }
  }

  function waitForResolve(card, text) {
    card.hadFocus = false;
    card.waiting = true;
    setStatus(card, text);
    updateButtons(card);
    clearTimeout(card.waitTimer);
    card.recheck.hidden = true;
    card.waitTimer = setTimeout(() => {
      // Give the card back: the approval may still be pending (a later snapshot does not lock it).
      card.waiting = false;
      setStatus(card, 'Decision sent; check History.');
      card.recheck.hidden = false;
      updateButtons(card);
    }, WAIT_202_MS);
  }

  // ---- live data ----------------------------------------------------------------------------

  // `authoritative`: cards missing from `items` are gone (a snapshot replaces the list).
  function applyPending(items, authoritative) {
    app.ready = true;
    const plan = L.planApply([...app.cards.keys()], items, authoritative);
    for (const id of plan.remove) removeCard(id, null);
    for (const v of plan.upsert) upsert(v);
    title();
    handleDeepLink();
  }

  // `#approval=<id>`: handled once per hash value, after the first list render and on `hashchange`. Scrolls to and
  // highlights the card; an id that is not listed is fetched once. Never refetched on later events.
  const LINK_MS = 10000;

  function setLinkNotice(text) {
    const n = $('deeplink-notice');
    n.textContent = text || '';
    n.hidden = !text;
  }

  function showLinked(id) {
    const card = app.cards.get(id);
    if (!card) return false;
    for (const c of document.querySelectorAll('.card.linked')) c.classList.remove('linked');
    clearTimeout(app.linkedTimer);
    const root = card.root;
    root.classList.add('linked');
    app.linkedTimer = setTimeout(() => root.classList.remove('linked'), LINK_MS);
    root.tabIndex = -1;
    root.scrollIntoView({ block: 'center' });
    root.focus({ preventScroll: true });
    return true;
  }

  function handleDeepLink() {
    const hash = location.hash;
    if (hash === app.linkedHash) return;
    const raw = R.deepLinkId(hash);
    if (!raw) {
      // Not a link (any more): drop an in-flight fetch for a previous link.
      app.linkedHash = '';
      return;
    }
    app.linkedHash = hash;
    setLinkNotice('');
    const clear = () => {
      if (app.linkedHash !== hash) return;
      app.linkedHash = '';
      try {
        history.replaceState(null, '', location.pathname + location.search);
      } catch (_) {
        /* ignore */
      }
    };
    // The server canonicalizes ids (case, hyphens); compare with its form.
    if (showLinked(raw.toLowerCase())) return clear();
    api('/api/approvals/' + encodeURIComponent(raw)).then((r) => {
      if (app.leaving || app.linkedHash !== hash) return;
      clear();
      if (r.status === 200 && r.body && r.body.status === 'pending' && typeof r.body.id === 'string') {
        upsert(r.body);
        if (!showLinked(r.body.id)) setLinkNotice('That request could not be loaded.');
      } else if (r.status === 200 && r.body && r.body.status) setLinkNotice('That request was already decided.');
      else if (r.status === 404) setLinkNotice('That request was not found.');
      else setLinkNotice('That request could not be loaded.');
    });
  }

  function onResolved(view) {
    if (view && app.cards.has(view.id)) {
      const tool = app.cards.get(view.id).view.tool;
      removeCard(view.id, cap(S(view.status)) + ': ' + S(tool));
    }
    if (app.view === 'history') {
      // Do not throw away pages the user loaded: offer a refresh instead.
      if (app.history.userMore === 0) loadHistory(true);
      else $('history-refresh').hidden = false;
    }
  }

  // The stream: stream.js speaks the protocol (snapshot first, ids, `reset {reason}` then a fresh snapshot on the same stream,
  // `session_expired` before a close). The browser reconnects by itself and sends the last id, so a dropped connection resumes;
  // this page never opens a second EventSource while the first one is alive.
  function connect() {
    if (app.leaving) return;
    app.es = KS.open({
      url: '/api/events',
      events: ['approval.created', 'approval.resolved'],
      onSnapshot: (d) => {
        if (!Array.isArray(d.items)) return;
        setNotice('');
        setConn(d.mode === 'polling' ? 'polling' : 'live');
        applyPending(d.items, true);
      },
      onEvent: (name, v) => {
        if (name === 'approval.created') upsert(v);
        else onResolved(v);
      },
      // The server could not resume: the snapshot that follows replaces the list. Nothing to fetch or reconnect.
      onReset: () => setConn('reconnecting'),
      onExpired: () => goLogin(true),
      onReconnecting: () => {
        if (!app.leaving) setConn('reconnecting');
      },
      // CLOSED means the server refused the stream (401, 403, 429...), and EventSource does not say which, so ask with fetch.
      onRefused: () => {
        if (!app.leaving) {
          setConn('reconnecting');
          probe();
        }
      },
    });
  }

  async function probe() {
    if (app.probing || app.leaving) return;
    app.probing = true;
    let delay = 5000;
    try {
      const r = await KS.probe('/api/events');
      if (r.ok) {
        delay = 1000;
        setNotice('');
      } else if (r.status === 401) {
        return goLogin(true);
      } else if (r.status === 429 && r.body && r.body.code === 'too_many_tabs') {
        setNotice('Too many tabs are open for your account, so live updates are paused. Close another tab; retrying.');
        delay = 10000;
      } else if (r.status === 0) {
        setNotice('Live updates are unavailable right now. Retrying.');
      } else {
        setNotice('Live updates are unavailable right now (' + r.status + '). Retrying.');
      }
    } finally {
      app.probing = false;
    }
    setTimeout(connect, delay);
  }

  // ---- clocks -------------------------------------------------------------------------------

  function tickCard(card) {
    const ms = Date.parse(card.view.expires_at) - Date.now();
    if (Number.isNaN(ms)) {
      card.countdown.textContent = '';
      return;
    }
    if (ms <= 0) {
      if (!card.expired) {
        card.expired = true;
        refresh(card);
        if (!card.waiting) setStatus(card, 'This approval has expired in kubeclaw.', true);
      }
      card.countdown.textContent = 'expired';
      card.countdown.classList.add('low');
      return;
    }
    const s = Math.ceil(ms / 1000);
    card.countdown.textContent = 'expires in ' + Math.floor(s / 60) + ':' + String(s % 60).padStart(2, '0');
    card.countdown.classList.toggle('low', s <= 30);
  }

  function tick() {
    for (const card of app.cards.values()) tickCard(card);
    if (!app.expiresAt) return;
    const left = app.expiresAt - Date.now() / 1000;
    if (left <= 0) return goLogin(true);
    const w = $('session-warning');
    if (left <= WARN_BEFORE_S) {
      // Only touch the text when it changes (about once a minute): it is an alert region.
      const text =
        'Your session ends at ' + fmtClock(app.expiresAt) + ' (in ' + Math.ceil(left / 60) + ' min). Sign in again afterwards. Approvals you don\'t decide time out in kubeclaw.';
      if (w.textContent !== text) w.textContent = text;
      w.hidden = false;
    } else {
      w.hidden = true;
    }
  }

  // ---- history ------------------------------------------------------------------------------

  async function loadHistory(reset) {
    const h = app.history;
    if (reset) {
      h.cursor = null;
      h.userMore = 0;
      $('history-refresh').hidden = true;
      h.gen += 1;
      h.loading = false;
      $('history-list').replaceChildren();
    }
    if (h.loading) return;
    h.loading = true;
    const gen = h.gen;
    $('history-error').hidden = true;
    $('history-more').hidden = true;
    let shown = $('history-list').children.length;
    let failed = false;
    // "all" has no server filter, so pending items are skipped; keep paging until something shows.
    for (let guard = 0; guard < 10; guard++) {
      const q = new URLSearchParams({ limit: '25' });
      if (h.filter !== 'all') q.set('status', h.filter);
      if (h.cursor) q.set('cursor', h.cursor);
      const r = await api('/api/approvals?' + q);
      if (gen !== h.gen || app.leaving) return;
      if (r.status !== 200 || !r.body || !Array.isArray(r.body.items)) {
        $('history-error').textContent = 'Could not load history: ' + S((r.body && r.body.message) || r.status);
        $('history-error').hidden = false;
        failed = true;
        break;
      }
      for (const v of r.body.items) {
        if (v.status === 'pending') continue;
        $('history-list').append(historyRow(v));
        shown += 1;
      }
      h.cursor = r.body.next_cursor || null;
      if (shown > 0 || !h.cursor) break;
    }
    h.loading = false;
    $('history-more').hidden = !h.cursor;
    $('history-empty').hidden = shown > 0 || !!h.cursor || failed;
  }

  function historyRow(v) {
    const li = el('li');
    li.setAttribute('data-testid', 'history-item');
    li.dataset.state = String(v.status).replace(/[^a-z_]/g, '');
    const left = el('span', null, S(v.tool));
    const badge = el('span', 'badge', S(v.status));
    badge.dataset.state = String(v.status).replace(/[^a-z_]/g, '');
    badge.setAttribute('data-testid', 'history-state');
    const sub = el('span', 'sub');
    const bits = [];
    const decidedBy = R.resolutionText(v.resolution, v);
    if (decidedBy) bits.push(decidedBy);
    // The run label as on the card; a decided request is no longer waited on, so the "waiting" suffix of a parked one is left off.
    const runLine = R.runText({ agent_run: v.agent_run });
    if (runLine) bits.push(runLine);
    const startedLine = R.startedByHistoryText(v);
    if (startedLine) bits.push(startedLine);
    const keyLine = R.apiKeyText(v);
    if (keyLine) bits.push('API key ' + keyLine);
    if (v.decided_at) bits.push('decided ' + S(fmtTime(v.decided_at)));
    bits.push('requested ' + S(fmtTime(v.created_at)));
    bits.push(S(v.channel_instance) + ' / ' + S(v.conversation_ref));
    sub.textContent = bits.join(' - ');
    const text = R.rationaleOf(v);
    if (text !== null) {
      // Short: plain text. Long: a native disclosure (keyboard and touch friendly). The label
      // is only in the summary; the clipped preview hides when open, and the body has the whole
      // text.
      let rat;
      if (Array.from(text).length <= RAT_HIST_MAX) {
        rat = el('span', 'rat-hist', 'Unverified reason: \u201c' + S(text) + '\u201d');
      } else {
        rat = el('details', 'rat-hist');
        const sum = el('summary', null, 'Unverified reason');
        sum.append(el('span', 'preview', ' \u201c' + S(clip(text, RAT_HIST_MAX)) + '\u201d'));
        rat.append(sum, el('p', 'rat-full', '\u201c' + S(text) + '\u201d'));
      }
      rat.setAttribute('data-testid', 'history-rationale');
      li.append(left, badge, rat, sub);
    } else li.append(left, badge, sub);
    return li;
  }

  const VIEWS = ['pending', 'history', 'activity', 'tools', 'tasks', 'notices', 'delegated'];

  // The tabs a keyboard user can reach: the Tools and Tasks tabs are skipped while they are hidden.
  const visibleViews = () => VIEWS.filter((v) => !$('tab-' + v).hidden);

  function showView(name) {
    const was = app.view;
    app.view = name;
    for (const v of VIEWS) {
      $(v + '-view').hidden = v !== name;
      $('tab-' + v).setAttribute('aria-selected', String(v === name));
      $('tab-' + v).tabIndex = v === name ? 0 : -1;
    }
    if (was === 'activity' && name !== 'activity') A.hide();
    if (was === 'tools' && name !== 'tools') T.hide();
    if (was === 'tasks' && name !== 'tasks') TK.hide();
    if (was === 'notices' && name !== 'notices') N.hide();
    if (was === 'delegated' && name !== 'delegated') D.hide();
    if (name === 'history') loadHistory(true);
  }

  // The hash drives the Activity tab; `#approval=<id>` shows Pending and is handled by handleDeepLink.
  function route() {
    const hash = location.hash;
    // Whatever the new route is, a fetch still in flight for a previous approval link must become a no-op.
    if (!R.deepLinkId(hash)) app.linkedHash = '';
    const act = R.activityLinkId(hash);
    if (act) {
      showView('activity');
      A.show(act);
      return;
    }
    if (hash.startsWith('#turn=')) {
      // A turn link with a bad id is "not found", without a request.
      showView('activity');
      A.show({ view: 'turn', id: null });
      return;
    }
    if (R.delegatedLink(hash)) {
      if (app.delegated.access === 'no') {
        if (app.view !== 'pending') showView('pending');
        setLinkNotice('Acting for others is not available on this server.');
        return;
      }
      setLinkNotice('');
      showView('delegated');
      D.show();
      return;
    }
    if (R.noticesLink(hash)) {
      setLinkNotice('');
      showView('notices');
      N.show();
      return;
    }
    const tl = R.toolsLinkId(hash) || (hash.startsWith('#tool=') ? { view: 'tool', name: null } : null);
    if (tl) {
      if (app.tools.access === 'no') {
        if (app.view !== 'pending') showView('pending');
        setLinkNotice('You do not have access to tools.');
        return;
      }
      setLinkNotice('');
      showView('tools');
      // While the probe is running the panel says so; the probe's answer routes again.
      if (app.tools.access === 'unknown') T.loading();
      else T.show(tl);
      return;
    }
    const tk = TQ.parseFragment(hash);
    if (tk) {
      if (app.tasks.access === 'no') {
        if (app.view !== 'pending') showView('pending');
        setLinkNotice('You do not have access to tasks.');
        return;
      }
      setLinkNotice('');
      showView('tasks');
      // While the probe is running the panel says so; the probe's answer routes again.
      if (app.tasks.access === 'unknown') TK.loading();
      else TK.show(tk);
      return;
    }
    if (R.deepLinkId(hash)) {
      if (app.view !== 'pending') showView('pending');
      if (app.ready) handleDeepLink();
      return;
    }
    // No route: leaving the Activity or Tools tab by the back button shows Pending again.
    if (app.view === 'activity' || app.view === 'tools' || app.view === 'tasks' || app.view === 'notices' || app.view === 'delegated') showView('pending');
    // A hash that is not a link (any more) also drops a fetch still in flight for the previous approval link.
    if (app.ready) handleDeepLink();
  }

  function clearHash() {
    try {
      history.replaceState(null, '', location.pathname + location.search);
    } catch (_) {
      /* ignore */
    }
  }

  function pickTab(name) {
    if (name === 'activity') {
      if (location.hash === '#activity') {
        showView('activity');
        A.show({ view: 'list' });
      } else location.hash = '#activity';
      return;
    }
    if (name === 'delegated') {
      if (location.hash === '#delegated') {
        showView('delegated');
        D.show();
      } else location.hash = '#delegated';
      return;
    }
    if (name === 'notices') {
      if (location.hash === '#notices') {
        showView('notices');
        N.show();
      } else location.hash = '#notices';
      return;
    }
    if (name === 'tools') {
      if (location.hash === '#tools') {
        showView('tools');
        T.show({ view: 'list' });
      } else location.hash = '#tools';
      return;
    }
    if (name === 'tasks') {
      if (location.hash === '#tasks') {
        showView('tasks');
        TK.show({ view: 'list', filters: TQ.DEFAULT_FILTERS });
      } else location.hash = '#tasks';
      return;
    }
    clearHash();
    showView(name);
  }

  // The session object says whether the user may read tools (`can_read_tools`, computed from their grants). When the coordinator did
  // not say (null), one probe of the list route decides instead.
  async function decideTools(canRead) {
    let result = canRead === true ? 'yes' : canRead === false ? 'no' : null;
    if (result === null) {
      app.tools.access = 'unknown';
      result = await T.probe();
      if (app.leaving) return;
    }
    app.tools.access = result === 'no' ? 'no' : 'yes';
    $('tab-tools').hidden = result === 'no';
    $('tab-tools').dataset.probed = '1'; // for tests: the tab's visibility is final
    if (R.toolsLinkId(location.hash) || location.hash.startsWith('#tool=')) route();
  }

  // The session object says whether the user may read tasks (`can_read_tasks`, from their grants). When it did not say (null),
  // one probe of the list route decides instead: 200 shows the tab, 403 hides it, anything else leaves it shown.
  async function decideTasks(canRead) {
    let result = canRead === true ? 'yes' : canRead === false ? 'no' : null;
    if (result === null) {
      app.tasks.access = 'unknown';
      result = await TK.probe();
      if (app.leaving) return;
    }
    app.tasks.access = result === 'no' ? 'no' : 'yes';
    $('tab-tasks').hidden = result === 'no';
    $('tab-tasks').dataset.probed = '1'; // for tests: the tab's visibility is final
    if (TQ.parseFragment(location.hash)) route();
  }

  // features.delegated_access false hides the "Acting for others" tab; anything else shows it.
  function decideDelegated() {
    const off = app.features.delegated_access === false;
    app.delegated.access = off ? 'no' : 'yes';
    $('tab-delegated').hidden = off;
    $('tab-delegated').dataset.probed = '1';
    if (off && R.delegatedLink(location.hash)) route();
  }

  // ---- start --------------------------------------------------------------------------------

  async function logout() {
    $('logout').disabled = true;
    app.loggingOut = true;
    const r = await api('/auth/logout', { method: 'POST' });
    if (r.status === 204 || r.status === 401) {
      goLogin(false);
      return;
    }
    // Not signed out: say so and stay.
    app.loggingOut = false;
    $('logout').disabled = false;
    setNotice('Could not sign out (the server did not answer). You are still signed in. Try again.');
  }

  async function start() {
    const r = await api('/api/me', undefined, true);
    if (r.status !== 200) {
      if (r.status === 401) return goLogin(false);
      setNotice('Cannot reach the server. Reload to try again.');
      return;
    }
    app.me = r.body.username;
    app.expiresAt = r.body.session_expires_at;
    app.features = r.body.features && typeof r.body.features === 'object' ? r.body.features : {};
    $('me').textContent = S(app.me);
    $('session-end').textContent = 'session ends ' + fmtClock(app.expiresAt);
    A.init({ expired: () => goLogin(true), disabled: () => app.features.activity === false });
    T.init({
      expired: () => goLogin(true),
      toast,
      // A 403 after the probe said yes: the grant is gone; hide the tab as a probe 403 would.
      denied: () => {
        app.tools.access = 'no';
        $('tab-tools').hidden = true;
        route();
      },
    });
    app.tasks.canReadRuns = typeof r.body.can_read_agent_runs === 'boolean' ? r.body.can_read_agent_runs : null;
    TK.init({
      expired: () => goLogin(true),
      // A 403 after the probe said yes: the grant is gone; hide the tab as a probe 403 would.
      denied: () => {
        app.tasks.access = 'no';
        $('tab-tasks').hidden = true;
        route();
      },
      canReadRuns: () => app.tasks.canReadRuns,
    });
    N.init({ expired: () => goLogin(true) });
    D.init({
      expired: () => goLogin(true),
      toast,
      me: app.me,
      kit: { fillMeta, renderValue, tickCard, setStatus, el, S, fmtTime, cap },
    });
    window.addEventListener('hashchange', route);
    $('logout').addEventListener('click', logout);
    for (const v of VIEWS) $('tab-' + v).addEventListener('click', () => pickTab(v));
    for (const v of VIEWS) {
      $('tab-' + v).addEventListener('keydown', (e) => {
        if (e.key === 'ArrowRight' || e.key === 'ArrowLeft') {
          const vis = visibleViews();
          const next = vis[(vis.indexOf(v) + (e.key === 'ArrowRight' ? 1 : vis.length - 1)) % vis.length];
          pickTab(next);
          $('tab-' + next).focus();
        }
      });
    }
    $('history-filter').addEventListener('change', (e) => {
      app.history.filter = e.target.value;
      loadHistory(true);
    });
    $('history-more').addEventListener('click', () => {
      app.history.userMore += 1;
      loadHistory(false);
    });
    $('history-refresh').addEventListener('click', () => loadHistory(true));
    title();
    setInterval(tick, 1000);
    tick();
    connect();
    decideDelegated();
    decideTools(r.body.can_read_tools);
    decideTasks(r.body.can_read_tasks);
    route();
  }

  start();
})();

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
    viewOnly: 'You can view tools but not change them.',
    origin: 'Request refused. Reload the page.',
    tooBig: 'Manifest too large (max 1 MiB)',
    unknownSave: 'kubeclaw did not answer in time. The change may or may not have been saved; reload the tool to check.',
    unknownDelete: 'kubeclaw did not answer in time. The tool may or may not have been deleted; reload the tool to check.',
    downSave: 'kubeclaw is unavailable. Nothing was saved.',
    downDelete: 'kubeclaw is unavailable. Nothing was deleted.',
    conflict: 'This tool was changed by someone else after you opened it.',
    gone: 'This tool was deleted after you opened it.',
    deleteConflict: 'This tool changed after you opened it. Reload and check before deleting.',
    deleteGone: 'That tool was already deleted.',
  };
  const RACE = 'kubeclaw checks that nobody else changed this tool when you save. A change made at the very same moment can still be overwritten.';

  const st = { hooks: { expired: () => {}, toast: () => {}, denied: () => {} }, gen: 0, ac: null, key: null, items: [], seen: new Set(), nextCursor: null, loaded: null, ui: null, cur: null, intent: null };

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
    if (nameOk) li.append(button('Re-pin image', 'tool-repin', () => startRepin(m.name)));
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
    head.append(heading, button('New tool', 'tool-new', openCreate), refresh);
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

  function openCreate() {
    begin();
    buildDetail();
    st.key = 'create';
    st.loaded = null;
    renderEditor({ kind: 'create', name: null, text: D.skeletonText() });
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
    st.cur = null;
    const p = tid(el('p', error ? 'error' : 'empty', text), 'tools-status');
    v.replaceChildren(p);
    if (retry) v.append(button('Try again', 'tools-retry', retry));
    v.append(allToolsLink());
  }

  // `extra` carries what the page that triggered this load wants shown on the detail once it is there:
  // {warnings: string[]} after a save, {draft: string} after a conflict.
  async function loadDetail(name, extra) {
    const my = begin();
    const v = buildDetail();
    st.loaded = null;
    const intent = !!(st.intent && st.intent.name === name);
    st.intent = null;
    st.cur = null;
    if (name === null) return detailMessage(v, COPY.notFound, false);
    v.replaceChildren(tid(el('p', 'note', COPY.loadingOne), 'tools-status'));
    const r = await api('/api/tools/' + encodeURIComponent(name), { signal: st.ac.signal });
    if (my !== st.gen) return;
    if (r.status === 200 && isObj(r.body.manifest) && typeof r.body.etag === 'string') {
      st.loaded = { manifest: r.body.manifest, etag: r.body.etag };
      if (intent) return renderRepin({ kind: 'repin', name, imageText: '' });
      return renderDetail(name, extra);
    }
    if (r.status === 404) return detailMessage(v, COPY.notFound, false);
    if (r.status === 403) return denied();
    detailMessage(v, COPY.down, true, () => loadDetail(name, extra));
  }

  // ---- write steps: the detail, the re-pin form, the editor, the review and the delete panel --------------------------
  // Each step is a fresh DOM built under #tools-detail-view; st.cur names the step on screen, so a late answer that finds
  // another step (or none) in place is dropped.

  const errPath = (name) => '/api/tools/' + encodeURIComponent(name);

  function nameHeading(text) {
    const h = tid(el('h2', 'tools-heading', S(text)), 'tool-heading');
    h.tabIndex = -1;
    return h;
  }

  function stepHeading(text) {
    const h = el('h3', 'tool-step-heading', text);
    h.tabIndex = -1;
    return h;
  }

  function field(label, input) {
    input.id = 'tool-f-' + (st.fieldSeq = (st.fieldSeq || 0) + 1);
    const l = el('label', 'tool-label', label);
    l.htmlFor = input.id;
    return [l, input];
  }

  function alertBox(id, text, role) {
    const p = tid(el('p', 'tool-alert', text), id);
    p.setAttribute('role', role || 'alert');
    return p;
  }

  // The text a draft starts from: pretty JSON with every invisible character spelled as a JSON escape, so what is
  // shown is what a reader can see and JSON.parse still gives back the exact characters.
  function draftText(manifest) {
    return D.prettyJson(manifest)
      .split('\n')
      .map((line) => {
        if (S(line) === line) return line;
        let out = '';
        for (const ch of line) {
          if (S(ch) === ch) out += ch;
          else for (let i = 0; i < ch.length; i++) out += '\\u' + ch.charCodeAt(i).toString(16).toUpperCase().padStart(4, '0');
        }
        return out;
      })
      .join('\n');
  }

  function toList() {
    if (root.location.hash === '#tools') {
      st.key = null;
      return show({ view: 'list' });
    }
    root.location.hash = '#tools';
  }

  function openTool(name) {
    if (root.location.hash === '#tool=' + name) return show({ view: 'tool', name });
    root.location.hash = '#tool=' + name;
  }

  function startRepin(name) {
    st.intent = { name };
    openTool(name);
  }

  function warningsBox(list) {
    const box = tid(el('div', 'tool-warnings'), 'tool-warnings');
    const ul = el('ul', 'tool-warning-list');
    for (const w of list) ul.append(el('li', '', S(R.clip(w, 500))));
    const dismiss = button('Dismiss warnings', 'tool-warnings-dismiss', () => box.remove());
    box.append(el('h3', '', 'kubeclaw warnings'), ul, dismiss);
    return box;
  }

  function draftBox(text) {
    const d = tid(el('details', 'tool-draft'), 'tool-draft');
    const pre = el('pre', 'tool-json');
    pre.setAttribute('role', 'region');
    pre.setAttribute('aria-label', 'Your draft');
    pre.tabIndex = 0;
    pre.append(doc.createTextNode(text.split('\n').map((l) => S(l)).join('\n')));
    d.append(el('summary', '', 'Your draft'), pre);
    return d;
  }

  function renderDetail(name, extra) {
    const v = $('tools-detail-view');
    const step = { kind: 'detail', name, host: null };
    st.cur = step;
    const heading = nameHeading(name);
    const pre = tid(el('pre', 'tool-json'), 'tool-json');
    pre.setAttribute('role', 'region');
    pre.setAttribute('aria-label', 'Manifest of ' + S(name));
    pre.tabIndex = 0;
    // The pretty text keeps its line breaks; every line is escaped on its own.
    pre.append(doc.createTextNode(D.prettyJson(st.loaded.manifest).split('\n').map((l) => S(l)).join('\n')));
    const actions = el('div', 'tool-actions');
    const repin = button('Re-pin image', 'tool-repin', () => renderRepin({ kind: 'repin', name, imageText: '' }));
    repin.classList.add('primary');
    actions.append(
      repin,
      button('Edit manifest', 'tool-edit', () => renderEditor({ kind: 'edit', name, text: draftText(st.loaded.manifest) })),
      button('Delete tool', 'tool-delete', () => openDelete(step)),
      allToolsLink(),
    );
    step.host = el('div', 'tool-panel-host');
    const nodes = [heading];
    if (extra && Array.isArray(extra.warnings) && extra.warnings.length) nodes.push(warningsBox(extra.warnings));
    if (extra && typeof extra.draft === 'string') nodes.push(draftBox(extra.draft));
    nodes.push(pre, actions, step.host);
    v.replaceChildren(...nodes);
    heading.focus({ preventScroll: true });
  }

  function cancelStep(draft) {
    if (draft.kind === 'create') return toList();
    renderDetail(draft.name);
  }

  // ---- the re-pin form (spec 5.4)

  function renderRepin(draft) {
    const v = $('tools-detail-view');
    const step = { kind: 'repin' };
    st.cur = step;
    const current = st.loaded.manifest.image;
    const heading = stepHeading('Re-pin image');
    const input = tid(el('input'), 'tool-image-input');
    input.type = 'text';
    input.spellcheck = false;
    input.autocomplete = 'off';
    input.value = draft.imageText;
    const [label, inputEl] = field('New image (digest-pinned)', input);
    const warn = tid(el('p', 'tool-note', D.PIN_NOTE), 'tool-image-warning');
    warn.setAttribute('role', 'status');
    const review = button('Review changes', 'tool-review-btn', () => {
      const manifest = JSON.parse(JSON.stringify(st.loaded.manifest));
      manifest.image = input.value;
      openReview({ kind: 'repin', name: draft.name, imageText: input.value, manifest, text: D.prettyJson(manifest) });
    });
    review.classList.add('primary');
    const update = () => {
      const val = input.value;
      warn.hidden = val === '' || D.imageLooksPinned(val);
      review.disabled = val === '' || val === current;
    };
    input.addEventListener('input', update);
    update();
    const cur = el('p', 'tool-current');
    cur.append(el('span', 'note', 'Current image: '), el('code', 'tool-image', S(current)));
    const nodes = [nameHeading(draft.name), heading, cur, label, inputEl];
    nodes.push(el('p', 'note', 'Use name@sha256: followed by 64 lowercase hex digits. A tag alone is not accepted by kubeclaw.'), warn);
    if (draft.saveError) nodes.push(alertBox('tool-save-error', draft.saveError));
    const actions = el('div', 'tool-actions');
    actions.append(review, button('Cancel', 'tool-cancel', () => cancelStep(draft)));
    nodes.push(actions);
    v.replaceChildren(...nodes);
    heading.focus({ preventScroll: true });
  }

  // ---- the JSON editor (spec 5.5)

  function renderEditor(draft) {
    const v = $('tools-detail-view');
    const step = { kind: 'editor' };
    st.cur = step;
    const create = draft.kind === 'create';
    const heading = stepHeading(create ? 'Manifest (JSON)' : 'Edit manifest');
    const ta = tid(el('textarea', 'tool-json-input'), 'tool-json-input');
    ta.spellcheck = false;
    ta.rows = 24;
    ta.wrap = 'off';
    ta.setAttribute('aria-label', create ? 'Manifest JSON of the new tool' : 'Manifest JSON of ' + S(draft.name));
    ta.value = draft.text;
    const err = alertBox('tool-json-error', '');
    err.hidden = true;
    const review = button('Review changes', 'tool-review-btn', () => {
      const mode = create ? { kind: 'create' } : { kind: 'edit', name: draft.name };
      const text = ta.value;
      const r = D.parseDraft(text, mode);
      if (!r.ok) {
        err.textContent = S(r.error);
        err.hidden = false;
        return;
      }
      err.hidden = true;
      // r.manifest is the object the review shows and the save sends; the text is not parsed again.
      openReview({ kind: draft.kind, name: draft.name, text, manifest: r.manifest, notes: r.notes });
    });
    review.classList.add('primary');
    const footer = el('p', 'note', 'Unsaved changes are lost if you leave this page.');
    const nodes = [create ? nameHeading('New tool') : nameHeading(draft.name), heading];
    const sect = tid(el('section', 'tool-editor'), 'tool-editor');
    if (draft.saveError) sect.append(alertBox('tool-save-error', draft.saveError));
    for (const n of draft.notes || []) sect.append(alertBox('tool-json-note', S(n), 'status'));
    sect.append(...field(create ? 'Manifest' : 'Manifest (JSON)', ta), err);
    if (!create) sect.append(el('p', 'note', 'The save is checked against the version you loaded.'));
    sect.append(footer);
    const actions = el('div', 'tool-actions');
    actions.append(review, button('Cancel', 'tool-cancel', () => cancelStep(draft)));
    nodes.push(sect, actions);
    v.replaceChildren(...nodes);
    heading.focus({ preventScroll: true });
  }

  // ---- the review (spec 5.6) and the save (spec 5.7)

  function valueBlock(label, text, ariaLabel) {
    const wrap = el('div', 'tool-review-val');
    const pre = el('pre', 'tool-json');
    pre.setAttribute('role', 'region');
    pre.setAttribute('aria-label', ariaLabel);
    pre.tabIndex = 0;
    pre.append(doc.createTextNode(S(text)));
    wrap.append(el('span', 'note', label), pre);
    return wrap;
  }

  function openReview(draft) {
    const v = $('tools-detail-view');
    const step = { kind: 'review' };
    st.cur = step;
    const create = draft.kind === 'create';
    // The diff is built only from drafts that parseDraft accepted (or the re-pin copy built here).
    const d = D.diffManifests(create ? null : st.loaded.manifest, draft.manifest);
    const heading = stepHeading(create ? 'Review new tool' : 'Review changes');
    const sect = tid(el('section', 'tool-review'), 'tool-review');
    sect.append(heading);
    for (const n of draft.notes || []) sect.append(alertBox('tool-json-note', S(n), 'status'));
    if (d.sensitive.length) {
      const box = tid(el('div', 'tool-review-sensitive'), 'tool-review-sensitive');
      box.append(el('h4', '', 'Security-relevant changes'));
      for (const s of d.sensitive) {
        const f = el('div', 'tool-review-field');
        f.append(el('strong', 'tool-name', S(s.field)));
        if (!create) f.append(valueBlock('Old', s.old, 'Old value of ' + S(s.field)));
        f.append(valueBlock('New', s.new, 'New value of ' + S(s.field)));
        box.append(f);
      }
      sect.append(box);
    }
    if (d.other.length) {
      const box = tid(el('div', 'tool-review-other'), 'tool-review-other');
      box.append(el('h4', '', 'Other changes'));
      const ul = el('ul', 'tool-other-list');
      for (const o of d.other) ul.append(el('li', '', S(o.field) + ': ' + o.change));
      box.append(ul);
      sect.append(box);
    }
    if (!d.changed) sect.append(tid(el('p', 'note', 'No changes to save.'), 'tool-review-empty'));
    const ack = tid(el('input'), 'tool-ack');
    ack.type = 'checkbox';
    ack.checked = false;
    const ackLabel = el('label', 'tool-ack-label');
    ackLabel.append(ack, doc.createTextNode(' I reviewed these changes'));
    const save = button('Save', 'tool-save', () => doSave(draft, step, ui));
    save.classList.add('primary');
    save.disabled = true;
    const back = button('Back', 'tool-back', () => (draft.kind === 'repin' ? renderRepin(draft) : renderEditor(draft)));
    const actions = el('div', 'tool-actions');
    actions.append(save, back);
    const host = el('div', 'tool-result');
    const ui = { save, back, ack, host, changed: d.changed, busy: false };
    ack.addEventListener('change', () => syncSave(ui));
    sect.append(ackLabel, actions, el('p', 'note', RACE), host);
    v.replaceChildren(create ? nameHeading('New tool') : nameHeading(draft.name), sect);
    heading.focus({ preventScroll: true });
  }

  function syncSave(ui) {
    ui.save.disabled = ui.busy || !ui.ack.checked || !ui.changed;
  }

  // The text for a refused or unfinished write. verb is 'save' or 'delete'.
  function failureText(r, verb) {
    const s = r.status;
    const code = r.body.code;
    const msg = typeof r.body.message === 'string' ? r.body.message : '';
    const shown = (t) => S(R.clip(t, 500));
    if (s === 403) {
      if (code === 'origin_mismatch') return COPY.origin;
      if (code === 'upstream_error' || msg.trim() === '') return COPY.viewOnly;
      return shown(msg);
    }
    if (s === 413) return COPY.tooBig;
    if (code === 'upstream_outcome_unknown' || s === 408 || s === 0) return verb === 'save' ? COPY.unknownSave : COPY.unknownDelete;
    if (s === 502) return verb === 'save' ? COPY.downSave : COPY.downDelete;
    if (s === 429) return 'Too many requests. Wait a moment and try again.';
    // An unknown property of the manifest: `field` is its dotted path. The text is ours, so it reads the same on every backend version.
    if (s === 400 && code === 'unknown_field' && typeof r.body.field === 'string' && r.body.field !== '') {
      return 'kubeclaw does not accept the property "' + S(R.clip(r.body.field, 200)) + '". Remove it from the manifest and save again.';
    }
    if (msg.trim() !== '') return shown(msg) + (typeof r.body.field === 'string' && r.body.field ? ' (field: ' + S(r.body.field) + ')' : '');
    return 'kubeclaw answered ' + s + '. Reload the tool to check.';
  }

  function banner(text, buttons) {
    const b = tid(el('div', 'tool-banner'), 'tool-banner');
    b.setAttribute('role', 'alert');
    b.append(el('p', '', text));
    if (buttons.length) {
      const row = el('div', 'tool-actions');
      row.append(...buttons);
      b.append(row);
    }
    return b;
  }

  function cleanWarnings(w) {
    return Array.isArray(w) ? w.filter((x) => typeof x === 'string').slice(0, 20) : [];
  }

  async function doSave(draft, step, ui) {
    const create = draft.kind === 'create';
    const name = create ? draft.manifest.name : draft.name;
    ui.host.replaceChildren();
    if (typeof name !== 'string' || !D.NAME_RE.test(name)) {
      ui.host.append(alertBox('tool-save-error', S(D.nameAdvice(name)[0] || 'The tool name is not valid.')));
      return;
    }
    ui.busy = true;
    syncSave(ui);
    ui.back.disabled = true;
    const my = begin();
    // What is sent is the parsed object the review showed, never the draft text.
    const body = JSON.stringify({ manifest: draft.manifest, etag: create ? null : st.loaded.etag });
    const r = await api(errPath(name), { method: 'PUT', headers: { 'Content-Type': 'application/json' }, body, signal: st.ac.signal });
    if (my !== st.gen || st.cur !== step) return;
    ui.busy = false;
    ui.back.disabled = false;
    if (r.status === 401) return;
    if ((r.status === 200 || r.status === 201) && isObj(r.body.manifest)) return saved(name, create, r.body);
    const stop = (...buttons) => {
      ui.ack.disabled = true;
      ui.save.disabled = true;
      return buttons;
    };
    if (r.status === 409 && r.body.code === 'edit_conflict') {
      const reload = button('Reload latest', 'tool-reload', () => loadDetail(name, { draft: draft.text }));
      ui.host.append(banner(COPY.conflict, stop(reload)), draftBox(draft.text));
      return reload.focus({ preventScroll: true });
    }
    if (r.status === 409 && r.body.code === 'gone') {
      const again = button('Recreate it', 'tool-recreate', () => {
        st.loaded = null;
        renderEditor({ kind: 'create', name: null, text: draft.text });
      });
      ui.host.append(banner(COPY.gone, stop(again, button('Back to tools', 'tool-to-list', toList))));
      return again.focus({ preventScroll: true });
    }
    if (r.status === 409 && r.body.code === 'exists') {
      const open = button('Open it', 'tool-open-existing', () => openTool(name));
      ui.host.append(banner('A tool named ' + S(name) + ' already exists.', stop(open)));
      return open.focus({ preventScroll: true });
    }
    const text = failureText(r, 'save');
    if (r.status === 400) {
      const next = { ...draft, saveError: text };
      return draft.kind === 'repin' ? renderRepin(next) : renderEditor(next);
    }
    syncSave(ui);
    ui.host.append(alertBox('tool-save-error', text));
  }

  function saved(name, create, body) {
    st.hooks.toast((create ? 'Created ' : 'Saved ') + S(name) + '.');
    st.key = 'tool:' + name;
    if (root.location.hash !== '#tool=' + name) {
      try {
        // Not a navigation: the detail below is already the new route's view.
        root.history.replaceState(null, '', '#tool=' + name);
      } catch (_) {
        /* the address bar keeps the old hash */
      }
    }
    const extra = { warnings: cleanWarnings(body.warnings) };
    if (typeof body.etag === 'string') {
      st.loaded = { manifest: body.manifest, etag: body.etag };
      return renderDetail(name, extra);
    }
    return loadDetail(name, extra);
  }

  // ---- delete (spec 5.8)

  function openDelete(detail) {
    if (st.cur !== detail || !detail.host) return;
    const name = detail.name;
    const panel = tid(el('div', 'tool-delete-panel'), 'tool-delete-panel');
    const heading = stepHeading('Delete ' + S(name));
    const input = tid(el('input'), 'tool-delete-input');
    input.type = 'text';
    input.spellcheck = false;
    input.autocomplete = 'off';
    const [label, inputEl] = field('Tool name', input);
    const confirm = button('Delete tool', 'tool-delete-confirm', () => doDelete(detail, ui));
    confirm.classList.add('danger');
    confirm.disabled = true;
    const cancel = button('Cancel', 'tool-delete-cancel', () => {
      if (!ui.busy) detail.host.replaceChildren();
    });
    const host = el('div', 'tool-result');
    const ui = { confirm, cancel, input, host, name, busy: false };
    input.addEventListener('input', () => {
      confirm.disabled = ui.busy || input.value !== name;
    });
    const actions = el('div', 'tool-actions');
    actions.append(confirm, cancel);
    panel.append(heading, el('p', '', 'Deleting ' + S(name) + ' removes it from kubeclaw. Type the tool name to confirm.'), label, inputEl, actions, host);
    detail.host.replaceChildren(panel);
    heading.focus({ preventScroll: true });
  }

  async function doDelete(detail, ui) {
    if (ui.input.value !== ui.name) return;
    ui.host.replaceChildren();
    ui.busy = true;
    ui.confirm.disabled = true;
    ui.cancel.disabled = true;
    const my = begin();
    const r = await api(errPath(ui.name) + '?etag=' + encodeURIComponent(st.loaded.etag), { method: 'DELETE', signal: st.ac.signal });
    if (my !== st.gen || st.cur !== detail) return;
    ui.busy = false;
    ui.cancel.disabled = false;
    if (r.status === 401) return;
    if (r.status === 204) {
      st.hooks.toast('Deleted ' + S(ui.name) + '.');
      return toList();
    }
    const code = r.body.code;
    if (r.status === 409 && code === 'edit_conflict') {
      const reload = button('Reload latest', 'tool-reload', () => loadDetail(ui.name));
      ui.host.append(banner(COPY.deleteConflict, [reload]));
      return reload.focus({ preventScroll: true });
    }
    if ((r.status === 409 && code === 'gone') || r.status === 404) {
      const back = button('Back to tools', 'tool-to-list', toList);
      ui.host.append(banner(COPY.deleteGone, [back]));
      return back.focus({ preventScroll: true });
    }
    ui.confirm.disabled = ui.input.value !== ui.name;
    ui.host.append(banner(failureText(r, 'delete'), []));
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
    st.cur = null;
    st.intent = null;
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
    st.cur = null;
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
    st.cur = null;
    st.intent = null;
    $('tools-list-view').replaceChildren();
    $('tools-detail-view').replaceChildren();
  }

  root.KCATools = { init, probe, loading, show, hide };
})(typeof self !== 'undefined' ? self : this);

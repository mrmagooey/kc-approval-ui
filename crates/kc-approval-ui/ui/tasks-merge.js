// Pure list logic of the Tasks page (no DOM): merging a fresh first page into the rows already loaded, the row cap, and the
// mapping between the filters, the BFF query string and the URL fragment. It runs in the browser (globals KCATasksMerge and
// KCATasksQuery) and under `node --test`; the module's export carries the query helpers as `query`.
(function (root, factory) {
  const api = factory();
  if (typeof module === 'object' && module.exports) module.exports = api;
  else {
    root.KCATasksMerge = api;
    root.KCATasksQuery = api.query;
  }
})(typeof self !== 'undefined' ? self : this, function () {
  'use strict';

  const MAX_ROWS = 500;
  const PAGE = 50;
  const STATUSES = ['running', 'completed', 'failed', 'cancelled', 'timed_out'];
  const SOURCES = ['capability', 'job', 'agent'];
  const ANY = 'any'; // the filter value that sends no `source` at all
  const DEFAULT_SOURCE = 'capability';
  const UUID_RE = /^[0-9a-fA-F]{8}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{4}-[0-9a-fA-F]{12}$/;

  // Core's capability-name rule: lowercase letters and digits in non-empty parts joined by single underscores, at most 61 bytes.
  const validCapability = (s) => typeof s === 'string' && s.length <= 61 && /^[a-z0-9]+(?:_[a-z0-9]+)*$/.test(s);
  // Core's username rule (lowercase letters, digits, `_`, `-`, `.`); a service principal (`svc:...`) never matches.
  const validUser = (s) => typeof s === 'string' && /^[a-z0-9_.-]{1,128}$/.test(s);
  const validId = (s) => typeof s === 'string' && UUID_RE.test(s);

  // Rows are matched by `id`. A row in `page1` that is already loaded replaces it where it is; a new one goes on top, in the
  // page's order (newest first); a loaded row the page no longer holds stays. `changed` is false when nothing differs.
  function merge(loaded, page1) {
    const have = new Map();
    loaded.forEach((r, i) => {
      if (r && typeof r.id === 'string') have.set(r.id, i);
    });
    const rows = loaded.slice();
    const fresh = [];
    let changed = false;
    for (const r of page1) {
      if (!r || typeof r.id !== 'string') continue;
      if (have.has(r.id)) {
        const i = have.get(r.id);
        if (JSON.stringify(rows[i]) !== JSON.stringify(r)) {
          rows[i] = r;
          changed = true;
        }
      } else if (!fresh.some((f) => f.id === r.id)) {
        fresh.push(r);
        changed = true;
      }
    }
    return { rows: fresh.concat(rows), changed };
  }

  // At most `n` rows (the newest); `capped` says rows were dropped.
  function cap(rows, n) {
    return rows.length > n ? { rows: rows.slice(0, n), capped: true } : { rows, capped: false };
  }

  const DEFAULT_FILTERS = Object.freeze({ status: '', source: DEFAULT_SOURCE, capability: '', user: '' });

  // The query string for GET /api/tasks: only the filters that are set, `limit` fixed at 50, and the cursor when given.
  function build(filters, cursor) {
    const f = filters || {};
    const q = new URLSearchParams();
    if (STATUSES.includes(f.status)) q.set('status', f.status);
    if (SOURCES.includes(f.source)) q.set('source', f.source);
    if (validCapability(f.capability)) q.set('capability', f.capability);
    if (validUser(f.user)) q.set('user', f.user);
    q.set('limit', String(PAGE));
    if (typeof cursor === 'string' && /^[A-Za-z0-9_-]{1,512}$/.test(cursor)) q.set('cursor', cursor);
    return q.toString();
  }

  // `#tasks[?key=value&...]` or `#task=<uuid>`. Unknown keys and invalid values are ignored (a repeated key counts once, the
  // first). A `#task=` with anything but a UUID is a detail with `id: null` ("not found"). Anything else is null.
  function parseFragment(hash) {
    if (typeof hash !== 'string') return null;
    if (hash.startsWith('#task=')) {
      const id = hash.slice('#task='.length);
      return { view: 'task', id: validId(id) ? id : null };
    }
    const m = /^#tasks(?:\?(.*))?$/.exec(hash);
    if (!m) return null;
    const filters = { ...DEFAULT_FILTERS };
    let params;
    try {
      params = new URLSearchParams(m[1] || '');
    } catch (_) {
      params = new URLSearchParams('');
    }
    const status = params.get('status');
    if (STATUSES.includes(status)) filters.status = status;
    const source = params.get('source');
    if (SOURCES.includes(source) || source === ANY) filters.source = source;
    const capability = params.get('capability');
    if (validCapability(capability)) filters.capability = capability;
    const user = params.get('user');
    if (validUser(user)) filters.user = user;
    return { view: 'list', filters };
  }

  // The fragment for a set of filters; the default source is left out so `#tasks` is the default list.
  function toFragment(filters) {
    const f = filters || {};
    const q = new URLSearchParams();
    if (STATUSES.includes(f.status)) q.set('status', f.status);
    if ((SOURCES.includes(f.source) || f.source === ANY) && f.source !== DEFAULT_SOURCE) q.set('source', f.source);
    if (validCapability(f.capability)) q.set('capability', f.capability);
    if (validUser(f.user)) q.set('user', f.user);
    const s = q.toString();
    return s ? '#tasks?' + s : '#tasks';
  }

  const query = { build, parseFragment, toFragment, validCapability, validUser, validId, STATUSES, SOURCES, ANY, DEFAULT_FILTERS, PAGE };

  return { merge, cap, MAX_ROWS, query };
});

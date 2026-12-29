// Pure argument rendering helpers: no DOM access, so they run in the browser (global KCARender)
// and under `node --test`. Nothing here produces HTML; callers set the returned strings with
// textContent only.
(function (root, factory) {
  const api = factory();
  if (typeof module === 'object' && module.exports) module.exports = api;
  else root.KCARender = api;
})(typeof self !== 'undefined' ? self : this, function () {
  'use strict';

  // A string value or key longer than this many UTF-8 bytes is collapsed behind "show all".
  const COLLAPSE_BYTES = 4096;
  // Nesting and node-count limits. Beyond them a subtree is replaced by a visible marker and the
  // arguments are reported as not reviewable (Approve stays disabled), never silently cut.
  const MAX_DEPTH = 64;
  const MAX_NODES = 20000;
  const PREVIEW_CHARS = 200;

  // Code point ranges rendered as escapes (hex numbers, so this file holds no invisible
  // characters itself): C0 controls and DEL, C1 controls, soft hyphen, Arabic letter mark,
  // Mongolian vowel separator, 200B-200F (zero width, LRM, RLM), 2028-202E (line and paragraph
  // separators, bidi embeddings and overrides), 2060-2069 (word joiner, invisible operators, bidi
  // isolates), FEFF (BOM), FFF9-FFFB (interlinear annotation), the E0000 tag block, and lone
  // surrogates (in unicode mode a paired surrogate is one code point and does not match).
  const RANGES = [
    [0x0, 0x1f], [0x7f, 0xa0], [0xad, 0xad], [0x61c, 0x61c], [0x180e, 0x180e],
    [0x200b, 0x200f], [0x2028, 0x202e], [0x2060, 0x2069], [0xfeff, 0xfeff],
    [0xfff9, 0xfffb], [0xe0000, 0xe007f], [0xd800, 0xdfff],
    // Visually blank characters: combining grapheme joiner, Hangul fillers, Khmer inherent
    // vowels, the en/em/thin... spaces 2000-200A, narrow no-break and medium mathematical
    // spaces, braille blank, ideographic space, Hangul filler, variation selectors, halfwidth
    // Hangul filler.
    [0x34f, 0x34f], [0x115f, 0x1160], [0x17b4, 0x17b5], [0x2000, 0x200a], [0x202f, 0x202f],
    [0x205f, 0x205f], [0x2800, 0x2800], [0x3000, 0x3000], [0x3164, 0x3164],
    [0xfe00, 0xfe0f], [0xffa0, 0xffa0],
  ];
  const cls = (n) => '\\u{' + n.toString(16) + '}';
  const INVISIBLE = new RegExp(
    '[' + RANGES.map(([a, b]) => cls(a) + (a === b ? '' : '-' + cls(b))).join('') + ']',
    'gu',
  );

  function hexEscape(ch) {
    const cp = ch.codePointAt(0);
    const h = cp.toString(16).toUpperCase();
    return cp > 0xffff ? '\\u{' + h + '}' : '\\u' + h.padStart(4, '0');
  }

  // Makes every invisible or control character visible as \uXXXX (\u{XXXXX} above the BMP).
  function escapeInvisible(s) {
    return String(s).replace(INVISIBLE, hexEscape);
  }

  // A JSON-like string literal: backslash and quote are escaped, then invisible characters, so a
  // literal backslash-u in the data is distinguishable from an escape this function made.
  function quote(s) {
    return '"' + escapeInvisible(String(s).replace(/\\/g, '\\\\').replace(/"/g, '\\"')) + '"';
  }

  const encoder = new TextEncoder();
  function utf8Length(s) {
    return encoder.encode(s).length;
  }

  function strNode(raw) {
    const bytes = utf8Length(raw);
    const text = quote(raw);
    const collapsed = bytes > COLLAPSE_BYTES;
    // The preview has no closing quote: it is visibly incomplete until expanded.
    const preview = collapsed ? quote(raw.slice(0, PREVIEW_CHARS)).slice(0, -1) : null;
    return { t: 'str', text, bytes, collapsed, preview };
  }

  // ---- wire-faithful JSON ---------------------------------------------------------------
  // A raw tree keeps exactly what is on the wire: number lexemes verbatim, members in order
  // (duplicates included). Kinds: obj {entries:[{key,value}]}, arr {items}, str {s}, num/lit {lex}.

  // Strict JSON, iterative (no recursion, so depth cannot overflow the stack). Throws SyntaxError.
  function rawParse(text) {
    const n = text.length;
    let i = 0;
    const fail = (m) => {
      throw new SyntaxError(m + ' at ' + i);
    };
    const ws = () => {
      while (i < n) {
        const c = text.charCodeAt(i);
        if (c === 32 || c === 9 || c === 10 || c === 13) i++;
        else break;
      }
    };
    const readString = () => {
      const start = i;
      i++; // opening quote
      while (i < n) {
        const c = text.charCodeAt(i);
        if (c === 34) {
          i++;
          // JSON.parse on the single token decodes escapes and rejects bad ones.
          return JSON.parse(text.slice(start, i));
        }
        if (c === 92) i += 2;
        else if (c < 32) fail('control character in string');
        else i++;
      }
      return fail('unterminated string');
    };
    const NUM = /-?(?:0|[1-9][0-9]*)(?:\.[0-9]+)?(?:[eE][+-]?[0-9]+)?/y;
    const readScalar = () => {
      const c = text[i];
      if (c === '"') return { k: 'str', s: readString() };
      if (c === '-' || (c >= '0' && c <= '9')) {
        NUM.lastIndex = i;
        const m = NUM.exec(text);
        if (!m) fail('bad number');
        i += m[0].length;
        return { k: 'num', lex: m[0] };
      }
      for (const w of ['true', 'false', 'null']) {
        if (text.startsWith(w, i)) {
          i += w.length;
          return { k: 'lit', lex: w };
        }
      }
      return fail('unexpected character');
    };
    const stack = [];
    let root = null;
    const done = (v) => {
      if (!stack.length) {
        root = v;
        return;
      }
      const top = stack[stack.length - 1];
      if (top.node.k === 'obj') top.node.entries.push({ key: top.key, value: v });
      else top.node.items.push(v);
    };
    const readKey = (top) => {
      ws();
      if (text[i] !== '"') fail('expected a key');
      top.key = readString();
      ws();
      if (text[i] !== ':') fail('expected a colon');
      i++;
    };
    let wantValue = true;
    for (;;) {
      if (wantValue) {
        ws();
        const c = text[i];
        if (c === '{' || c === '[') {
          i++;
          ws();
          const node = c === '{' ? { k: 'obj', entries: [] } : { k: 'arr', items: [] };
          if (text[i] === (c === '{' ? '}' : ']')) {
            i++;
            done(node);
            wantValue = false;
          } else {
            const top = { node, key: null };
            stack.push(top);
            if (c === '{') readKey(top);
          }
        } else {
          done(readScalar());
          wantValue = false;
        }
      } else {
        if (!stack.length) break;
        ws();
        const top = stack[stack.length - 1];
        const c = text[i];
        if (c === ',') {
          i++;
          if (top.node.k === 'obj') readKey(top);
          wantValue = true;
        } else if (c === (top.node.k === 'obj' ? '}' : ']')) {
          i++;
          stack.pop();
          done(top.node);
        } else fail('expected , or a closing bracket');
      }
    }
    ws();
    if (i !== n) fail('trailing data');
    return root;
  }

  // A JS value as a raw tree (iterative). Used by analyze() for already-parsed values.
  function toRaw(value) {
    const holder = { out: null };
    const stack = [{ v: value, set: (r) => (holder.out = r) }];
    while (stack.length) {
      const { v, set } = stack.pop();
      if (v === null || typeof v === 'boolean') set({ k: 'lit', lex: String(v) });
      else if (typeof v === 'number') set({ k: 'num', lex: Number.isFinite(v) ? String(v) : 'null' });
      else if (typeof v === 'string') set({ k: 'str', s: v });
      else if (Array.isArray(v)) {
        const node = { k: 'arr', items: new Array(v.length) };
        set(node);
        for (let i = v.length - 1; i >= 0; i--) stack.push({ v: v[i], set: (r) => (node.items[i] = r) });
      } else if (typeof v === 'object') {
        const keys = Object.keys(v);
        const node = { k: 'obj', entries: keys.map((key) => ({ key, value: null })) };
        set(node);
        for (let i = keys.length - 1; i >= 0; i--) stack.push({ v: v[keys[i]], set: (r) => (node.entries[i].value = r) });
      } else set({ k: 'lit', lex: 'null' });
    }
    return holder.out;
  }

  // Builds a render tree from a raw tree. Node kinds: lit (number lexemes, true/false/null),
  // str, arr, obj, deep. Returns {tree, collapsed (count of collapsed values), reviewable}.
  function analyzeRaw(raw) {
    const ctx = { nodes: 0, collapsed: 0, reviewable: true };
    const deep = (why) => {
      ctx.reviewable = false;
      return { t: 'deep', text: '[' + why + ']' };
    };
    const str = (s) => {
      const n = strNode(s);
      if (n.collapsed) ctx.collapsed += 1;
      return n;
    };
    const root = { out: null };
    const stack = [{ v: raw, depth: 0, set: (n) => (root.out = n) }];
    while (stack.length) {
      const { v, depth, set } = stack.pop();
      ctx.nodes += 1;
      if (ctx.nodes > MAX_NODES) {
        set(deep('too many values to display'));
        continue;
      }
      if (v.k === 'lit' || v.k === 'num') {
        set({ t: 'lit', text: v.lex });
      } else if (v.k === 'str') {
        set(str(v.s));
      } else if (v.k === 'arr') {
        if (depth >= MAX_DEPTH) {
          set(deep('nested too deeply to display'));
          continue;
        }
        const node = { t: 'arr', items: new Array(v.items.length) };
        set(node);
        for (let i = v.items.length - 1; i >= 0; i--) {
          stack.push({ v: v.items[i], depth: depth + 1, set: (n) => (node.items[i] = n) });
        }
      } else if (v.k === 'obj') {
        if (depth >= MAX_DEPTH) {
          set(deep('nested too deeply to display'));
          continue;
        }
        const node = { t: 'obj', entries: v.entries.map((e) => ({ key: str(e.key), value: null })) };
        set(node);
        for (let i = v.entries.length - 1; i >= 0; i--) {
          stack.push({ v: v.entries[i].value, depth: depth + 1, set: (n) => (node.entries[i].value = n) });
        }
      } else {
        set(deep('unsupported value'));
      }
    }
    return { tree: root.out, collapsed: ctx.collapsed, reviewable: ctx.reviewable };
  }

  // For an already-parsed JS value (tests, and callers that do not need wire fidelity).
  function analyze(value) {
    return analyzeRaw(toRaw(value));
  }

  // Parses an approval response body from its text. `meta` is the document without `arguments`
  // (taken from JSON.parse: only for state, digest and the like, never rendered as arguments).
  // `args` is the render tree of the "arguments" member built from the wire text, or null when
  // there is none. Any duplicate top-level member is refused as ambiguous.
  function parseApproval(text) {
    try {
      const raw = rawParse(text);
      if (raw.k !== 'obj') return { ok: false, error: 'not an object' };
      const seen = new Set();
      for (const e of raw.entries) {
        if (seen.has(e.key)) return { ok: false, error: 'duplicate top-level member' };
        seen.add(e.key);
      }
      const found = raw.entries.filter((e) => e.key === 'arguments');
      const meta = JSON.parse(text);
      delete meta.arguments;
      return { ok: true, meta, args: found.length ? analyzeRaw(found[0].value) : null };
    } catch (e) {
      return { ok: false, error: String(e && e.message ? e.message : e) };
    }
  }

  // Shallow-merges an incoming approval object over what a card already holds, for ALL fields
  // (list, snapshot, approval.created, detail GET). A member absent from the incoming object
  // means "this event does not say", so the held value stays (an older core never sends
  // `rationale`, and a thinner event must not wipe what is shown); a member that is present,
  // including an explicit null, replaces the held value.
  function mergeView(held, incoming) {
    return { ...held, ...(incoming || {}) };
  }

  // The rationale as a string, or null when absent, null, blank or not a string. It is untrusted model
  // text: callers still pass it through escapeInvisible and insert it as text only.
  function rationaleOf(view) {
    const r = view && view.rationale;
    return typeof r === 'string' && r.trim() !== '' ? r : null;
  }

  // Clips to at most `n` code points (never splitting a surrogate pair) and marks a clip with an
  // ellipsis.
  function clip(t, n) {
    const cps = Array.from(t);
    return cps.length > n ? cps.slice(0, n).join('') + '\u2026' : t;
  }

  // " with N file(s): a, b, c, …" for the files passed to a subagent: at most 3 names (the mime when an item has no
  // name), each escaped like every other field. A non-array, an empty array or items that are not objects add nothing.
  function attachmentsText(list) {
    if (!Array.isArray(list)) return '';
    // One pass over at most 1000 entries (a hostile source cannot make this scan or allocate unboundedly): count the
    // objects and keep only the first 3 labels. A label with no string name and no string mime is 'file'.
    let count = 0;
    const labels = [];
    for (const a of list.slice(0, 1000)) {
      if (!a || typeof a !== 'object') continue;
      count++;
      if (labels.length < 3) {
        const label = typeof a.name === 'string' && a.name ? a.name : typeof a.mime === 'string' && a.mime ? a.mime : 'file';
        labels.push(escapeInvisible(label));
      }
    }
    if (count === 0) return '';
    return ' with ' + count + (count === 1 ? ' file: ' : ' files: ') + labels.join(', ') + (count > 3 ? ', \u2026' : '');
  }

  // The one-line label for an approval's `source` object. The kind is an open string on the wire: an unknown kind is
  // shown escaped, and anything that is not an object with a kind reads "unknown".
  function sourceText(src) {
    if (src && typeof src === 'object') {
      if (src.kind === 'capability') {
        return src.capability ? 'capability ' + escapeInvisible(String(src.capability)) : 'capability';
      }
      if (src.kind === 'registry') return 'registry tool';
      if (src.kind === 'gateway') {
        const callee = src.capability ? 'capability ' + escapeInvisible(String(src.capability)) : 'capability';
        return src.caller ? callee + ', called by ' + escapeInvisible(String(src.caller)) : callee + ', called by another capability';
      }
      if (src.kind === 'agent') {
        const base = src.profile ? 'subagent ' + escapeInvisible(String(src.profile)) : 'subagent';
        return base + attachmentsText(src.attachments);
      }
      if (src.kind) return escapeInvisible(String(src.kind));
    }
    return 'unknown';
  }

  // The profile name core gives a direct tool call (kubeclaw-core docs/specs/2026-12-05-v2-tool-call-api.md).
  const DIRECT_TOOL_CALL_PROFILE = 'kubeclaw-tool-call';

  // Whether the request comes from a direct tool call: a program named the tool and the arguments, and no assistant (model)
  // took part. Only the exact reserved profile counts.
  function isDirectToolCall(view) {
    const run = view && view.agent_run;
    return !!run && typeof run === 'object' && run.profile === DIRECT_TOOL_CALL_PROFILE;
  }

  // The API key that started the run or direct tool call the request belongs to (`agent_run.api_key: {id, name}`, set by core
  // when a key, not a session, made the request), as "<name> (key <first 8 of the id>)", or '' when there is none. The name is an
  // operator's or user's label: escaped like every other server string. The id prefix tells apart two keys of the same name
  // (a revoked key and its replacement).
  function apiKeyText(view) {
    const key = view && view.agent_run && typeof view.agent_run === 'object' ? view.agent_run.api_key : null;
    if (!key || typeof key !== 'object') return '';
    const name = typeof key.name === 'string' ? escapeInvisible(key.name) : '';
    const id = typeof key.id === 'string' ? escapeInvisible(key.id.slice(0, 8)) : '';
    if (!name && !id) return '';
    return (name || 'unnamed') + (id ? ' (key ' + id + ')' : '');
  }

  // The label for the subagent run an approval was asked inside (`agent_run: {id, profile, mode}`), or '' when the
  // request is not from a run. Untrusted strings are escaped; an unknown mode is shown escaped; a parked request
  // (the run is waiting for the decision) says so.
  function runText(view) {
    const run = view && view.agent_run;
    if (!run || typeof run !== 'object') return '';
    // A direct tool call (core's `POST /v1/tool-calls`) is a run of this reserved profile with no model in it: a program asked
    // for exactly this tool and these arguments. Calling it a subagent run would suggest an assistant chose the call.
    if (isDirectToolCall(view)) {
      return view.parked === true ? 'a direct tool call through the API; the call is waiting for this decision' : 'a direct tool call through the API';
    }
    const profile = typeof run.profile === 'string' && run.profile ? ' ' + escapeInvisible(run.profile) : '';
    const mode = typeof run.mode === 'string' && run.mode ? ' (' + escapeInvisible(run.mode) + ')' : '';
    const text = 'inside subagent run' + profile + mode;
    return view.parked === true ? text + '; the run is waiting for this decision' : text;
  }

  // Who started the run: core's `started_via` is `capability:<name>` for a run a capability started. The name is chosen by the
  // capability, so it is escaped and callers insert it as text only. Any other string is shown escaped; absent or not a string is ''.
  function startedByText(view) {
    const via = view && view.started_via;
    if (typeof via !== 'string' || !via) return '';
    if (via.startsWith('capability:')) {
      const name = via.slice('capability:'.length);
      return name ? 'capability ' + escapeInvisible(name) : '';
    }
    return escapeInvisible(via);
  }

  // The parent task's `external_id` (chosen by the capability, so hostile text is possible), escaped; '' when absent.
  function parentTaskText(view) {
    const task = view && view.parent_task;
    if (!task || typeof task !== 'object' || typeof task.external_id !== 'string' || !task.external_id) return '';
    return escapeInvisible(task.external_id);
  }

  // The history line for a run a capability started, from the whole view; '' for any other starter.
  function startedByHistoryText(view) {
    const via = view && view.started_via;
    if (typeof via !== 'string' || !via.startsWith('capability:')) return '';
    const text = startedByText(view);
    return text ? 'started by ' + text : '';
  }

  // How a request was decided, for the history line. Known values get a plain-language label; anything else is shown as
  // "by <value>", escaped. Empty for no resolution.
  const DECIDED_BY = {
    channel: 'decided in the channel',
    api: 'decided in the approval UI',
    admin: 'decided by an operator',
    delegate: 'decided by someone acting for you',
    timeout: 'expired',
    turn_cancelled: 'cancelled',
  };
  // `view` (optional) is the approval itself: a request a delegate decided names them ("Approved by bob").
  function resolutionText(resolution, view) {
    if (typeof resolution !== 'string' || resolution === '') return '';
    if (resolution === 'delegate' && view) return delegateDecisionText(view);
    return Object.prototype.hasOwnProperty.call(DECIDED_BY, resolution)
      ? DECIDED_BY[resolution]
      : 'by ' + escapeInvisible(resolution);
  }

  // ---- delegated access -----------------------------------------------------------------------
  // What a grant allows, in the words shown to people. Core's scope names are an open set: an unknown one is shown escaped.
  const SCOPE_TEXT = {
    approvals_read: 'See approvals',
    approvals_decide: 'Approve or decline',
    activity: 'See activity',
    runs_read: 'See runs',
    usage_read: 'See usage',
    audit_read: 'See audit history',
  };
  const SCOPE_ORDER = Object.keys(SCOPE_TEXT);

  // The plain-word list for a grant's scopes: one entry per scope in a fixed order, unknown scopes last (escaped). A grant to
  // decide also lets the delegate see approvals, so "See approvals" is listed with it.
  function scopeList(scopes) {
    const have = new Set(Array.isArray(scopes) ? scopes.filter((x) => typeof x === 'string') : []);
    if (have.has('approvals_decide')) have.add('approvals_read');
    const known = SCOPE_ORDER.filter((x) => have.has(x)).map((x) => SCOPE_TEXT[x]);
    const other = [...have].filter((x) => !Object.prototype.hasOwnProperty.call(SCOPE_TEXT, x)).sort().map((x) => escapeInvisible(x));
    return known.concat(other);
  }

  function holdsDecide(scopes) {
    return Array.isArray(scopes) && scopes.includes('approvals_decide');
  }

  // "Until <date>" or "No end date". `fmt` formats an ISO time for display.
  function untilText(expiresAt, fmt) {
    if (typeof expiresAt !== 'string' || expiresAt === '') return 'No end date';
    return 'Until ' + escapeInvisible(String(fmt ? fmt(expiresAt) : expiresAt));
  }

  // What is shown for a user whose row is gone: core answers `{id, username: null, integration: false}` for an erased user.
  const FORMER_USER = 'a former user';

  // A user reference `{id, username, integration}` as a name, escaped. A reference whose `username` is null is an erased user
  // (FORMER_USER); `fallback` is for no reference at all, one that is not an object, or one without a name.
  function userLabel(u, fallback) {
    if (!u || typeof u !== 'object') return fallback;
    if (typeof u.username === 'string' && u.username) return escapeInvisible(u.username);
    return u.username === null ? FORMER_USER : fallback;
  }

  // The username of a delegated object's `user` label, escaped; "someone" when there is none, a former user when erased.
  function targetName(view) {
    return userLabel(view && view.user, 'someone');
  }

  // Whose request a delegate is looking at, so it cannot be taken for one of their own. A direct tool call has no assistant
  // (the same wording as the card's own "Requested by" row), so it names the person the program acted for.
  function whoseRequestText(view) {
    const name = targetName(view);
    if (isDirectToolCall(view)) return 'A program, through the API, for ' + name + '. No assistant chose this call.';
    return 'Requested by ' + name + "'s assistant";
  }

  // Why a pending request has no arguments and no buttons, or '' when it can be decided. `scopes` are the grant's scopes for
  // that person (from the people list). With the decide scope the missing piece is a permission the delegate does not hold themself (the tool, an agent profile, credentials, volumes).
  function cannotDecideText(view, scopes) {
    if (!view || view.status !== 'pending' || view.can_decide === true) return '';
    return holdsDecide(scopes) ? 'You need every permission this call uses before you can decide.' : 'You can see this request but not decide it.';
  }

  // How a delegate decided a request, for the history line: "Approved by bob" / "Declined by bob" (on the owner's own page),
  // "Decided by you" when `me` is the delegate (delegated page, where core shows `decided_by` only to the delegate who decided),
  // and "decided by a delegate" when core names nobody (another delegate's decision, or an erased user).
  function delegateDecisionText(view, me) {
    const by = view && view.decided_by;
    if (by && typeof by === 'object' && by.username === null) return 'decided by ' + FORMER_USER;
    const name = by && typeof by === 'object' && typeof by.username === 'string' && by.username ? by.username : '';
    if (!name) return 'decided by a delegate';
    if (typeof me === 'string' && me !== '' && name === me) return 'Decided by you';
    const verb = view.status === 'approved' ? 'Approved' : view.status === 'denied' ? 'Declined' : 'Decided';
    return verb + ' by ' + escapeInvisible(name);
  }

  // The rows of "Who can see me" from `/v1/access-grants` (newest first, active and ended mixed): grants in force first, ended ones apart, each newest first. `fmt` formats times.
  function grantRows(items, fmt, now) {
    const at = typeof now === 'number' ? now : Date.now();
    const show = (t) => escapeInvisible(String(fmt ? fmt(t) : t));
    const rows = { active: [], ended: [] };
    for (const g of Array.isArray(items) ? items : []) {
      if (!g || typeof g !== 'object') continue;
      const d = g.delegate && typeof g.delegate === 'object' ? g.delegate : {};
      const row = {
        who: userLabel(g.delegate, 'unknown') + (d.integration === true ? ' (integration)' : ''),
        can: scopeList(g.scopes),
        reason: typeof g.reason === 'string' ? escapeInvisible(g.reason) : '',
        since: typeof g.created_at === 'string' ? show(g.created_at) : '',
        until: untilText(g.expires_at, fmt),
        note: '',
      };
      const made = Date.parse(g.created_at) || 0;
      if (g.active === true) rows.active.push({ at: made, row });
      else {
        if (typeof g.revoked_at === 'string' && g.revoked_at) row.note = 'Revoked ' + show(g.revoked_at);
        else if (typeof g.expires_at === 'string' && Date.parse(g.expires_at) <= at) row.note = 'Expired ' + show(g.expires_at);
        else row.note = 'No longer active';
        rows.ended.push({ at: made, row });
      }
    }
    // Core's list is newest first with active and ended grants mixed; each group is shown newest first whatever the order was.
    const newest = (list) => list.sort((a, b) => b.at - a.at).map((x) => x.row);
    return { active: newest(rows.active), ended: newest(rows.ended) };
  }

  // One person the user acts for, from `/v1/delegated/users`.
  function personRow(item, fmt) {
    const u = item && item.user && typeof item.user === 'object' ? item.user : {};
    return {
      name: userLabel(item && item.user, 'unknown'),
      integration: u.integration === true,
      can: scopeList(item && item.scopes),
      until: untilText(item && item.expires_at, fmt),
    };
  }

  // The grant's scopes for the person a delegated approval is about, from the people list; undefined when they are not in it.
  function scopesFor(people, view) {
    const u = view && view.user;
    if (!u || !Array.isArray(people)) return undefined;
    const hit = people.find((p) => p && p.user && (p.user.id === u.id || p.user.username === u.username));
    return hit ? hit.scopes : undefined;
  }

  // The delegated page: `#delegated`.
  function delegatedLink(hash) {
    return hash === '#delegated';
  }

  // The notices page: `#notices`.
  function noticesLink(hash) {
    return hash === '#notices';
  }

  // The approval id of a `#approval=<id>` fragment, or null. Only [A-Za-z0-9_-]{1,128} is accepted.
  // login.js repeats these fragments as one regex with `#activity`, `#turn=<uuid>`, `#tools` and `#tool=<name>` (login.html loads only login.js):
  // keep them in sync; a unit test checks it.
  function deepLinkId(hash) {
    const m = /^#approval=([A-Za-z0-9_-]{1,128})$/.exec(typeof hash === 'string' ? hash : '');
    return m ? m[1] : null;
  }

  // The activity routes: `#activity` (the list) or `#turn=<uuid>` (canonical 36-character form, any case; the id comes
  // back lowercased). Anything else, including trailing characters and doubled fragments, is null.
  function activityLinkId(hash) {
    if (hash === '#activity') return { view: 'list' };
    const m = /^#turn=([0-9A-Fa-f]{8}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{4}-[0-9A-Fa-f]{12})$/.exec(typeof hash === 'string' ? hash : '');
    return m ? { view: 'turn', id: m[1].toLowerCase() } : null;
  }

  // The tools routes: `#tools` (the list) or `#tool=<name>` (a name matching [a-z0-9_]{1,64}). Anything else is null.
  function toolsLinkId(hash) {
    if (hash === '#tools') return { view: 'list' };
    const m = /^#tool=([a-z0-9_]{1,64})$/.exec(typeof hash === 'string' ? hash : '');
    return m ? { view: 'tool', name: m[1] } : null;
  }

  // The render tree of arguments text (activity detail), built from the wire text: never JSON.parse for display.
  function analyzeText(text) {
    try {
      if (typeof text !== 'string') return { ok: false, error: 'not text' };
      return { ok: true, analysis: analyzeRaw(rawParse(text)) };
    } catch (e) {
      return { ok: false, error: String(e && e.message ? e.message : e) };
    }
  }

  return {
    scopeList,
    holdsDecide,
    untilText,
    whoseRequestText,
    cannotDecideText,
    delegateDecisionText,
    grantRows,
    personRow,
    userLabel,
    FORMER_USER,
    scopesFor,
    delegatedLink,
    noticesLink,
    resolutionText,
    deepLinkId,
    activityLinkId,
    toolsLinkId,
    analyzeText,
    sourceText,
    runText,
    startedByText,
    parentTaskText,
    startedByHistoryText,
    isDirectToolCall,
    apiKeyText,
    clip,
    mergeView,
    rationaleOf,
    COLLAPSE_BYTES,
    MAX_DEPTH,
    MAX_NODES,
    escapeInvisible,
    quote,
    utf8Length,
    analyze,
    analyzeRaw,
    rawParse,
    parseApproval,
  };
});

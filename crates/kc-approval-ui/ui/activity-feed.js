// Ported from lot-map (MIT, Copyright Aleksei Volodin), hooks/feed.ts. Changes: kubeclaw entry fields (kind, approval,
// run and task entries, no tokens/contextCost fields); "plain" also excludes entries with detail, an approval link, a
// task or dropped detail; describeNow/nowParts merged into nowLine with the model clipped to 18 characters instead of
// shortModel; English strings inline; taskOf/taskNotice/keepNewest/TASK_TOOLS dropped; plus rowModel (row text, glyph,
// link, detail model) which lot-map renders elsewhere. See THIRD_PARTY_NOTICES.md for the licence text.
//
//
// MIT License
//
// Copyright (c) 2026 Aleksei Volodin
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in all
// copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.
//
// Pure, no DOM: runs in the browser (global KCAActivityFeed) and under `node --test`. Every API string is clipped and then
// passed through escapeInvisible; the detail strings are returned raw for the DOM layer, which sets them with textContent.
(function (root, factory) {
  const isNode = typeof module === 'object' && module.exports;
  const api = factory(isNode ? require('./render.js') : root.KCARender, isNode ? require('./activity-stations.js') : root.KCAActivityStations);
  if (isNode) module.exports = api;
  else root.KCAActivityFeed = api;
})(typeof self !== 'undefined' ? self : this, function (R, stations) {
  'use strict';

  const LIST_ROWS = 16;
  const NO_RESULT = ' (no result recorded)';
  const TOOL_MAX = 120;
  const NAME_MAX = 60;
  const MODEL_MAX = 64;
  const NOW_MODEL_MAX = 18;
  const PARKED_TEXT = 'parked: the conversation will continue after the decision';
  const ARGS_NOTE = 'Arguments were cut at 4 KiB and are not shown.';
  const RESULT_NOTE = 'Result was cut at 4 KiB.';
  const STATION_NAMES = {};
  for (const s of stations.STATIONS) STATION_NAMES[s.id] = s.name;

  // Clip first (by code point), then make invisible characters visible, so a hostile string is bounded and inert.
  const safe = (v, n) => R.escapeInvisible(R.clip(typeof v === 'string' ? v : '', n));
  const stationName = (id) => STATION_NAMES[id] || 'Network';

  // ---- numbers as text ---------------------------------------------------------------------

  function durationText(ms) {
    const n = Number.isFinite(ms) && ms > 0 ? ms : 0;
    if (n < 1000) return Math.round(n) + ' ms';
    if (n < 60000) return (Math.floor(n / 100) / 10).toFixed(1) + ' s';
    return Math.floor(n / 60000) + ' min';
  }

  function ageText(ms) {
    const n = Number.isFinite(ms) && ms > 0 ? ms : 0;
    const s = Math.floor(n / 1000);
    if (s < 60) return s + ' s';
    if (s < 3600) return Math.floor(s / 60) + ' min';
    if (s < 86400) return Math.floor(s / 3600) + ' h';
    return Math.floor(s / 86400) + ' d';
  }

  // ---- detail ------------------------------------------------------------------------------

  const nonEmpty = (v) => (typeof v === 'string' && v !== '' ? v : null);

  function detailOf(entry) {
    const d = entry && entry.detail;
    if (!d || typeof d !== 'object') return null;
    const rationale = typeof d.rationale === 'string' && d.rationale.trim() !== '' ? d.rationale : null;
    const argsCut = d.argumentsTruncated === true;
    const resCut = d.resultTruncated === true;
    const m = {
      rationale,
      argumentsText: argsCut ? null : nonEmpty(d.argumentsJson),
      argumentsNote: argsCut ? ARGS_NOTE : null,
      resultText: nonEmpty(d.resultText),
      resultNote: resCut ? RESULT_NOTE : null,
    };
    return Object.values(m).every((v) => v === null) ? null : m;
  }

  // ---- folding (port of feed.ts) -------------------------------------------------------------

  /** A row of one entry. */
  const rowOf = (e, took) => ({ entry: e, times: 1, tookMs: took });

  /** One more call folded into a row. */
  function fold(row, took) {
    row.times++;
    row.tookMs += took;
  }

  // Plain: finished fine, with nothing to open, follow or flag.
  const isPlain = (e) =>
    e.status === 'ok' && e.mark === undefined && e.kind !== 'task' && !e.approvalId && e.detailDropped !== true && !e.via && detailOf(e) === null;

  /**
   * The newest rows first. Finished plain entries that follow one another at one station fold into a single row.
   * With `apart`, the calls of two subagents never share a row.
   *
   * An entry still running is never pushed out by what came after it: past the last row it stays, as the last rows of
   * the list, in place of the oldest finished ones. Such rows take half the list at most; with more of them than that
   * the last row stands for the rest as a folded row does.
   */
  function foldRows(entries, max = LIST_ROWS, apart = false) {
    const list = Array.isArray(entries) ? entries : [];
    const rows = [];
    const running = [];
    let isCut = false; // set once a row was left out: from there on nothing is a neighbour of the last row
    const held = Math.max(1, Math.floor(max / 2));
    for (let i = list.length - 1; i >= 0; i--) {
      const e = list[i];
      if (!e) continue;
      const took = e.endedAt === undefined ? 0 : Math.max(0, e.endedAt - e.startedAt);
      const last = rows[rows.length - 1];
      if (!isCut && last && isPlain(e) && isPlain(last.entry) && last.entry.station === e.station && last.entry.from === e.from && (!apart || last.entry.agentId === e.agentId)) {
        fold(last, took);
        continue;
      }
      if (rows.length >= max) {
        // Past the list's end only what still runs counts.
        isCut = true;
        if (e.status !== 'run') continue;
        const oldest = running[running.length - 1];
        if (running.length < held || !oldest) running.push(Object.assign(rowOf(e, took), { isHeld: true }));
        else oldest.times++;
        continue;
      }
      rows.push(rowOf(e, took));
    }
    return running.length === 0 ? rows : [...rows.slice(0, max - running.length), ...running];
  }

  // ---- row text ----------------------------------------------------------------------------

  const TASK_WORDS = { completed: 'completed', failed: 'failed', cancelled: 'cancelled', timed_out: 'timed out' };
  const REFUSERS = new Set(['guard', 'policy', 'approval']);

  function runWord(entry, board) {
    const id = typeof entry.id === 'string' && entry.id.startsWith('r:') ? entry.id.slice(2) : '';
    const r = board && board.runs && board.runs[id];
    const word = r && typeof r.status === 'string' && r.status !== '' ? r.status : entry.status === 'run' ? 'running' : entry.status === 'err' ? 'failed' : entry.status === 'block' ? 'stopped' : 'completed';
    return safe(word.replace(/_/g, ' '), NAME_MAX);
  }

  // The label without the display-only note; only an entry flagged noResult carries one.
  const baseLabel = (entry) => {
    const l = String(entry.label || '');
    return entry.noResult === true && l.endsWith(NO_RESULT) ? l.slice(0, -NO_RESULT.length) : l;
  };

  function modelName(entry, board) {
    const m = board && typeof board.model === 'string' && board.model !== '' ? board.model : baseLabel(entry);
    return safe(m, MODEL_MAX);
  }

  const tokenText = (v) => (typeof v === 'number' && Number.isFinite(v) ? String(v) : 'n/a');

  function describe(entry, board, now) {
    const st = stationName(entry.station);
    const prefix = st + ': ';
    const suffix = entry.noResult === true ? NO_RESULT : '';
    // A nested call a capability made through the gateway names its caller (`via`, e.g. capability:x).
    const via = entry.kind === 'tool' && entry.via ? ' (called by ' + safe(entry.via, NAME_MAX) + ')' : '';
    const tool = () => safe(entry.tool || baseLabel(entry), TOOL_MAX) + via;
    switch (entry.kind) {
      case 'turn':
        if (entry.id === 'turn:end') {
          if (entry.mark === 'done') return { text: prefix + 'answer sent', glyph: 'done' };
          const label = String(entry.label || '');
          if (entry.status === 'err') return { text: prefix + safe(label.charAt(0).toLowerCase() + label.slice(1), NAME_MAX), glyph: 'err' };
          return { text: prefix + 'turn cancelled', glyph: 'ok' };
        }
        return { text: prefix + safe(entry.label, NAME_MAX), glyph: 'ok' };
      case 'model': {
        const t = entry.tokens || {};
        const text = prefix + modelName(entry, board) + '  in ' + tokenText(t.in) + ' out ' + tokenText(t.out);
        return { text: text + suffix, glyph: entry.status === 'run' ? 'run' : 'ok' };
      }
      case 'tool':
        switch (entry.status) {
          case 'run':
            return { text: prefix + tool() + ' ...', glyph: 'clock' };
          case 'err':
            return { text: prefix + tool() + ' failed' + (entry.code ? ' (' + safe(entry.code, NAME_MAX) + ')' : '') + suffix, glyph: 'err' };
          case 'block':
            return { text: prefix + tool() + ' ' + (REFUSERS.has(entry.refusedBy) ? 'refused by ' + entry.refusedBy : 'refused') + suffix, glyph: 'block' };
          default:
            return { text: prefix + tool() + suffix, glyph: 'ok' };
        }
      case 'approval':
        if (entry.status === 'wait') return { text: prefix + 'waiting for approval: ' + safe(entry.tool, TOOL_MAX), glyph: 'wait' };
        return {
          text: prefix + 'approval ' + (entry.state ? safe(entry.state, NAME_MAX) : entry.status === 'ok' ? 'approved' : 'closed') + ': ' + safe(entry.tool, TOOL_MAX),
          glyph: entry.status === 'ok' ? 'ok' : 'block',
        };
      case 'run': {
        const glyph = entry.status === 'run' ? 'run' : entry.status === 'err' ? 'err' : entry.status === 'block' ? 'block' : 'ok';
        return { text: prefix + safe(entry.label, TOOL_MAX) + ' ' + runWord(entry, board), glyph };
      }
      case 'task': {
        if (entry.status === 'open') {
          const age = ageText(now - entry.startedAt);
          return { text: prefix + 'task started ' + age + ' ago · outcome not reported here', glyph: 'open' };
        }
        const word = Object.prototype.hasOwnProperty.call(TASK_WORDS, entry.taskStatus) ? TASK_WORDS[entry.taskStatus] : safe(String(entry.taskStatus || 'settled').replace(/_/g, ' '), NAME_MAX);
        return { text: prefix + 'task ' + word, glyph: entry.status === 'err' ? 'err' : entry.status === 'block' ? 'block' : 'ok' };
      }
      default:
        return { text: prefix + safe(entry.label, TOOL_MAX), glyph: 'ok' };
    }
  }

  function linkOf(entry) {
    if (entry.kind !== 'approval' || entry.status !== 'wait' || typeof entry.approvalId !== 'string') return null;
    const hash = '#approval=' + entry.approvalId;
    return R.deepLinkId(hash) === entry.approvalId ? { href: hash, label: 'Review approval' } : null;
  }

  const EGRESS_DEST_CLIP = 48;

  // The refusals the network broker or CNI made during a failed call, for the row itself.
  function egressOf(entry) {
    const g = entry.egressDenied;
    if (entry.kind !== 'tool' || entry.status === 'ok' || !g || typeof g !== 'object' || !(g.count >= 1)) return null;
    const items = (Array.isArray(g.items) ? g.items : []).slice(0, 5).map((it) => {
      const dest = typeof it.dest === 'string' && it.dest !== '' ? it.dest : null;
      const reason = typeof it.reason === 'string' ? it.reason : '';
      if (dest === null) return { dest: null, text: safe(reason, 32) };
      return { dest: safe(dest, 255), text: safe(dest, EGRESS_DEST_CLIP) + (reason ? ' \u2014 ' + safe(reason, 32) : '') };
    });
    return { text: 'Network refused: ' + g.count, items };
  }

  function rowModel(row, board, now) {
    const entry = row.entry;
    const d = describe(entry, board, now);
    const withDuration = entry.endedAt !== undefined && entry.kind !== 'turn' && entry.status !== 'open' && entry.status !== 'wait' && entry.status !== 'run';
    let profilePrefix = null;
    if (typeof entry.agentId === 'string' && entry.agentId !== '') {
      const r = board && board.runs && board.runs[entry.agentId];
      profilePrefix = safe(r && r.profile ? r.profile : 'agent', NAME_MAX) + ' > ';
    }
    const detail = detailOf(entry);
    return {
      text: d.text + (row.times > 1 ? ' +' + (row.times - 1) : ''),
      glyph: d.glyph,
      duration: withDuration ? durationText(row.tookMs) : null,
      indent: profilePrefix !== null,
      profilePrefix,
      link: linkOf(entry),
      parked: entry.kind === 'approval' && entry.status === 'wait' && entry.parked === true ? PARKED_TEXT : null,
      detail,
      egress: egressOf(entry),
      detailDropped: entry.detailDropped === true,
    };
  }

  // ---- the "now" line -----------------------------------------------------------------------

  function nowLine(board, now) {
    const entries = board && Array.isArray(board.entries) ? board.entries : [];
    const running = entries.filter((e) => e.status === 'run');
    const top = running[running.length - 1];
    const what = top ? stationName(top.station) + ': ' + safe(top.tool || top.label, TOOL_MAX) + (running.length > 1 ? ' +' + (running.length - 1) : '') : 'Idle';
    const figures = [];
    if (board && typeof board.context === 'number' && Number.isFinite(board.context)) figures.push(Math.round(board.context) + '%');
    if (board && typeof board.model === 'string' && board.model !== '' && !(top && top.station === 'model')) figures.push(safe(board.model, NOW_MODEL_MAX));
    return { what, meter: figures.join(' · ') };
  }

  return { foldRows, rowModel, nowLine, ageText, durationText, LIST_ROWS };
});

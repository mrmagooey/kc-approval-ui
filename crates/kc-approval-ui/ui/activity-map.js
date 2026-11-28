// Ported from lot-map (MIT, Copyright Aleksei Volodin), hooks/draw.ts. See THIRD_PARTY_NOTICES.md for the licence text.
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
// Changes: every template string is replaced by el(tag, attrs, children) over document.createElementNS (nothing is
// parsed from text); colours are CSS classes (am-fill-*, am-stroke-*), never attribute values, and the font is the class
// am-label; no memory second colour or "pushed" pulses, no model switch ring (switchedAt), no contextCost, no you-bottom
// layout, no transparent background, shortModel/formatTokens dropped (the model is clipped to 18 characters); eight
// kubeclaw stations; the motion option is opts.still; entries of kind task with status open are not seen by the map; plus
// an answer ring and a context ring with the percentage around the core, and a wait glow at You. SMIL animate,
// animateMotion and animateTransform are created as elements with lot-map's begin/dur strings. API text only enters the
// drawing through textContent after R.escapeInvisible; attribute values are numbers or fixed strings.
//
// Colour classes (defined in style.css): am-{ground,line,spoke,accent,hot,red,ash,dim,bone,raised,trail},
// am-fill-<name>, am-stroke-<name>, plus am-node, am-label, am-map (root), am-under, am-crew.
//
// Runs in the browser (global KCAActivityMap) and under `node --test` with a document shim.
(function (root, factory) {
  const isNode = typeof module === 'object' && module.exports;
  const api = factory(isNode ? require('./render.js') : root.KCARender, isNode ? require('./activity-stations.js') : root.KCAActivityStations);
  if (isNode) module.exports = api;
  else root.KCAActivityMap = api;
})(typeof self !== 'undefined' ? self : this, function (R, stations) {
  'use strict';

  const SVG_NS = 'http://www.w3.org/2000/svg';
  const STATIONS = stations.STATIONS;
  const W = 460;
  const H = 430;
  const CX = 230;
  const CY = 212;
  const RX = 176;
  const RY = 164;
  const NODE = 22;
  const CORE = 40;
  // Where spokes and pulses meet the core: outside the context ring.
  const HUB = CORE + 8;

  const PULSE_MS = 800;
  const RIPPLE_MS = 450;
  const GLOW_MS = 3200;
  const ALARM_MS = 6000;
  const DONE_MS = 1100;
  const TRAIL_STOPS = 7;
  const TRAIL_HOLD_MS = 40000;
  const TRAIL_FADE_MS = 20000;
  const SHOWN = 40;
  const MODEL_MAX = 18;
  const CREW_MAX = 6;

  const n1 = (v) => String(Math.round(v * 10) / 10);
  // A moment on the drawing's own clock, which starts at zero each time it is drawn; a past moment is negative.
  const clock = (ms) => (ms / 1000).toFixed(3) + 's';
  const turnAngle = (i) => (i * 2 * Math.PI) / STATIONS.length;
  const at = (a, f = 1) => ({ x: CX + RX * f * Math.sin(a), y: CY - RY * f * Math.cos(a) });
  const place = (i) => at(turnAngle(i));
  const indexOf = (id) => STATIONS.findIndex((s) => s.id === id);
  const cls = (...names) => names.filter(Boolean).join(' ');
  const safe = (v, n) => R.escapeInvisible(R.clip(typeof v === 'string' ? v : '', n));

  function edge(from, to, r) {
    const d = Math.hypot(to.x - from.x, to.y - from.y) || 1;
    return { x: from.x + ((to.x - from.x) * r) / d, y: from.y + ((to.y - from.y) * r) / d };
  }

  // The same line moved sideways, so that several pulses on one spoke fly side by side.
  function aside(a, b, off) {
    const d = Math.hypot(b.x - a.x, b.y - a.y) || 1;
    const dx = (-(b.y - a.y) * off) / d;
    const dy = ((b.x - a.x) * off) / d;
    return [
      { x: a.x + dx, y: a.y + dy },
      { x: b.x + dx, y: b.y + dy },
    ];
  }

  // Distance from the core at which a leg bends, by how many stations apart its ends are (eight stations: up to four).
  const BEND = [0.5, 0.5, 0.4, 0.45, 0.55];

  function leg(i, j) {
    const n = STATIONS.length;
    let steps = (((j - i) % n) + n) % n;
    if (steps > n / 2) steps -= n;
    const bend = at(turnAngle(i + steps / 2), BEND[Math.abs(steps)] === undefined ? 0.5 : BEND[Math.abs(steps)]);
    const a = edge(place(i), bend, NODE + 4);
    const b = edge(place(j), bend, NODE + 4);
    return { path: 'M' + n1(a.x) + ' ' + n1(a.y) + 'Q' + n1(bend.x) + ' ' + n1(bend.y) + ' ' + n1(b.x) + ' ' + n1(b.y), end: b };
  }

  // The stations the main loop went through, oldest first, a station visited twice in a row counted once.
  function routeOf(entries, max = TRAIL_STOPS) {
    const stops = [];
    for (const e of entries) {
      if (e.from === 'agents' || e.station === 'model') continue;
      const last = stops[stops.length - 1];
      if (last !== undefined && last.station === e.station) last.at = e.startedAt;
      else stops.push({ station: e.station, at: e.startedAt });
    }
    return stops.slice(-max);
  }

  // The calls a drawing looks at: the last ones, and with them every call still running, however long ago it began.
  const shownOf = (entries) => {
    const from = entries.length - SHOWN;
    return from <= 0 ? entries : entries.filter((e, i) => i >= from || e.status === 'run');
  };

  const sum = (m) => (m && typeof m === 'object' ? Object.values(m).reduce((a, v) => a + (typeof v === 'number' && Number.isFinite(v) ? v : 0), 0) : 0);
  const seen = (board) => (Array.isArray(board.entries) ? board.entries : []).filter((e) => !(e.kind === 'task' && e.status === 'open'));
  const contextPct = (board) => (typeof board.context === 'number' && Number.isFinite(board.context) ? Math.max(0, Math.min(100, Math.round(board.context))) : undefined);

  function contextClass(pct) {
    const p = typeof pct === 'number' && Number.isFinite(pct) ? pct : 0;
    return p >= 90 ? 'am-stroke-red' : p >= 70 ? 'am-stroke-accent' : 'am-stroke-ash';
  }

  function ariaLabel(board, now) {
    const es = seen(board);
    const running = es.filter((e) => e.status === 'run').length;
    return 'Activity map: ' + sum(board.counts) + ' calls, ' + running + ' running, ' + sum(board.faults) + ' faults, context ' + (contextPct(board) || 0) + '%';
  }

  // ---- drawing ------------------------------------------------------------------------------

  function draw(board, now, opts, doc) {
    const d = doc || document;
    const isStill = !!(opts && opts.still);

    // The only constructor: a node, its presentation attributes (numbers and fixed strings), its children.
    const el = (tag, attrs, children) => {
      const e = d.createElementNS(SVG_NS, tag);
      if (attrs) for (const k of Object.keys(attrs)) if (attrs[k] !== undefined && attrs[k] !== null) e.setAttribute(k, String(attrs[k]));
      if (children) for (const c of children) if (c) e.appendChild(c);
      return e;
    };
    const text = (attrs, content) => {
      const e = el('text', attrs);
      e.textContent = content;
      return e;
    };
    const animate = (attrs) => el('animate', attrs);

    const core = { x: CX, y: CY };
    const all = seen(board);
    const recent = shownOf(all);
    const counts = board.counts || {};
    const faultsOf = board.faults || {};
    const flights = isStill ? [] : recent.filter((e) => now - e.startedAt < PULSE_MS + RIPPLE_MS).slice(-14);
    const returns = isStill ? [] : recent.filter((e) => e.endedAt !== undefined && e.endedAt !== null && e.from !== 'inbound' && now - e.endedAt < PULSE_MS + RIPPLE_MS).slice(-14);
    const beams = recent.filter((e) => now - e.startedAt < GLOW_MS / 2).slice(-10);
    const anyRunning = recent.some((e) => e.status === 'run');
    const agentsAt = place(indexOf('agents'));
    const isBad = (e) => e.status === 'block' || e.status === 'err';
    const root = el('svg', { viewBox: '0 0 ' + W + ' ' + H, role: 'img', 'aria-label': ariaLabel(board, now), class: 'am-map' });
    const label = ariaLabel(board, now);
    const title = el('title');
    title.textContent = label;
    root.appendChild(title);
    const add = (n) => root.appendChild(n);

    // A pulse with a short tail behind it. A hollow one is a signal nobody asked for.
    function pulse(a, b, color, age, radius, isHollow) {
      // A negative begin carries on where the last drawing left off, so a redraw never restarts a flight.
      const path = 'M' + n1(a.x) + ' ' + n1(a.y) + 'L' + n1(b.x) + ' ' + n1(b.y);
      for (let k = isHollow ? 0 : 2; k >= 0; k--) {
        const timing = { begin: clock(k * 45 - age), dur: clock(PULSE_MS), fill: 'freeze' };
        const peak = n1(1 - 0.36 * k);
        const circle = el(
          'circle',
          isHollow
            ? { r: n1(radius * (1 - 0.27 * k)), fill: 'none', 'stroke-width': 1.4, opacity: 0, class: 'am-stroke-' + color }
            : { r: n1(radius * (1 - 0.27 * k)), opacity: 0, class: 'am-fill-' + color },
          [el('animateMotion', Object.assign({ path }, timing)), animate(Object.assign({ attributeName: 'opacity', values: peak + ';' + peak + ';0', keyTimes: '0;.82;1' }, timing))],
        );
        add(circle);
      }
    }

    // A ring that spreads from where a pulse lands, at the moment it lands.
    function ripple(p, r, color, age) {
      const timing = { begin: clock(PULSE_MS - age), dur: clock(RIPPLE_MS), fill: 'freeze' };
      add(
        el('circle', { cx: n1(p.x), cy: n1(p.y), r, fill: 'none', 'stroke-width': 1.2, opacity: 0, class: 'am-stroke-' + color, 'data-ripple': 1 }, [
          animate(Object.assign({ attributeName: 'r', values: r + ';' + (r + 11) }, timing)),
          animate(Object.assign({ attributeName: 'opacity', values: '.7;0' }, timing)),
        ]),
      );
    }

    function beam(a, b, color, age, isDashed) {
      add(
        el('line', { x1: n1(a.x), y1: n1(a.y), x2: n1(b.x), y2: n1(b.y), 'stroke-width': 1.4, 'stroke-dasharray': isDashed ? '3 4' : undefined, opacity: 0, class: 'am-stroke-' + color }, [
          animate({ attributeName: 'opacity', values: '.75;0', begin: clock(-age), dur: clock(GLOW_MS / 2), fill: 'freeze' }),
        ]),
      );
    }

    function trail(entries) {
      const stops = routeOf(entries);
      for (let k = 1; k < stops.length; k++) {
        const from = stops[k - 1];
        const to = stops[k];
        const { path, end } = leg(indexOf(from.station), indexOf(to.station));
        const isHead = k === stops.length - 1;
        const age = now - to.at;
        if (age >= TRAIL_HOLD_MS + TRAIL_FADE_MS) continue;
        const opacity = n1(0.12 + (0.5 * k) / (stops.length - 1));
        // The fading is written into the drawing, so a leg goes out on time even when nothing redraws the map.
        const kids = [];
        // The newest leg draws itself; the rest are already there.
        const drawing = isHead && !isStill;
        if (drawing) kids.push(animate({ attributeName: 'stroke-dashoffset', values: '1;0', begin: clock(to.at - now), dur: '.5s', fill: 'freeze' }));
        kids.push(animate({ attributeName: 'opacity', values: opacity + ';0', begin: clock(TRAIL_HOLD_MS - age), dur: clock(TRAIL_FADE_MS), fill: 'freeze' }));
        add(
          el(
            'path',
            Object.assign(
              { d: path, fill: 'none', 'stroke-width': isHead ? 1.5 : 1.1, 'stroke-linecap': 'round', opacity, class: 'am-stroke-trail', 'data-leg': 1 },
              drawing ? { pathLength: 1, 'stroke-dasharray': '1 1', 'stroke-dashoffset': 1 } : {},
            ),
            kids,
          ),
        );
        if (isHead) {
          const dot = [animate({ attributeName: 'opacity', values: '.85;0', begin: clock(TRAIL_HOLD_MS - age), dur: clock(TRAIL_FADE_MS), fill: 'freeze' })];
          if (!isStill) dot.unshift(animate({ attributeName: 'opacity', values: '0;.85', begin: clock(to.at - now + 400), dur: '.15s', fill: 'freeze' }));
          add(el('circle', { cx: n1(end.x), cy: n1(end.y), r: 2.4, opacity: isStill ? '.85' : '0', class: 'am-fill-trail' }, dot));
        }
      }
    }

    // One station: the glow under (hands, beat) and the node over. Returns the node group, added after the flights.
    function station(s, i) {
      const p = place(i);
      const x = n1(p.x);
      const y = n1(p.y);
      const count = counts[s.id] || 0;
      const own = recent.filter((e) => e.station === s.id);
      const running = own.filter((e) => e.status === 'run');
      const waiting = own.filter((e) => e.status === 'wait');
      const latest = own.length > 0 ? own[own.length - 1] : undefined;
      const since = latest === undefined ? Infinity : now - (latest.endedAt || latest.startedAt);
      const alarmEntry = own.filter((e) => isBad(e)).pop();
      const alarmAge = alarmEntry === undefined ? Infinity : now - (alarmEntry.endedAt || alarmEntry.startedAt);
      const isAlarm = alarmAge < ALARM_MS;
      const steady = running.length > 0 || waiting.length > 0;
      const isLit = steady || since < GLOW_MS;
      const color = isAlarm ? 'red' : 'accent';
      const hot = 'hot';
      const fade = isAlarm ? alarmAge : since;
      const span = isAlarm ? ALARM_MS : GLOW_MS;

      const under = [];
      if (isLit || isAlarm) {
        under.push(
          steady && !isAlarm
            ? el('circle', { cx: x, cy: y, r: NODE + 10, opacity: '.16', class: 'am-fill-' + color })
            : el('circle', { cx: x, cy: y, r: NODE + 10, opacity: 0, class: 'am-fill-' + color }, [animate({ attributeName: 'opacity', values: '.3;0', begin: clock(-fade), dur: clock(span), fill: 'freeze' })]),
        );
      }
      if (running.length > 0) {
        const elapsed = now - Math.min(...running.map((e) => e.startedAt));
        const beat = { begin: clock(-(elapsed % 1400)), dur: '1.4s', repeatCount: 'indefinite' };
        // The beat is a ring that spreads: with reduced motion the steady halo and the clock hands say the same.
        if (!isStill) {
          under.push(
            el('circle', { cx: x, cy: y, r: NODE, fill: 'none', 'stroke-width': 1.3, class: 'am-stroke-' + color, 'data-beat': 1 }, [
              animate(Object.assign({ attributeName: 'r', values: NODE + ';' + (NODE + 15) }, beat)),
              animate(Object.assign({ attributeName: 'opacity', values: '.9;0' }, beat)),
            ]),
          );
        }
        // Two hands of a clock around the node: the inner one goes round in a minute, the outer one in ten.
        const hand = (r, width, lapMs, isOnce) =>
          el(
            'circle',
            { cx: x, cy: y, r, fill: 'none', 'stroke-width': width, pathLength: 1, 'stroke-dasharray': '1 1', 'stroke-dashoffset': 1, transform: 'rotate(-90 ' + x + ' ' + y + ')', class: 'am-stroke-' + hot },
            [animate(Object.assign({ attributeName: 'stroke-dashoffset', values: '1;0', begin: clock(-(isOnce ? Math.min(elapsed, lapMs) : elapsed % lapMs)), dur: clock(lapMs) }, isOnce ? { fill: 'freeze' } : { repeatCount: 'indefinite' }))],
          );
        under.push(hand(NODE + 4, 2.2, 60000, false), hand(NODE + 8, 1.2, 600000, true));
      }
      if (under.length > 0) add(el('g', { class: 'am-under', 'data-under': s.id }, under));

      // The node, drawn over the flights.
      return () => {
        // A lit node wears a ring of its colour while something runs; afterwards the ring fades back to the resting line.
        const lit = { cx: x, cy: y, r: NODE, fill: 'none', 'stroke-width': 1.2, class: 'am-stroke-' + color };
        const cooling = steady ? el('circle', lit) : isLit || isAlarm ? el('circle', Object.assign({ opacity: 0 }, lit), [animate({ attributeName: 'opacity', values: '1;0', begin: clock(-fade), dur: clock(span), fill: 'freeze' })]) : null;
        const glyph = isAlarm ? 'red' : isLit ? hot : 'ash';
        // The words stand on a rim of the ground's own colour, so a line that passes behind them never strikes them through.
        const rim = { 'text-anchor': 'middle', 'paint-order': 'stroke', 'stroke-width': 3.5, 'stroke-linejoin': 'round' };
        const kids = [
          el('circle', { cx: x, cy: y, r: NODE, 'stroke-width': 1.2, class: 'am-fill-raised am-stroke-line' }),
          cooling,
          el('path', { transform: 'translate(' + x + ' ' + y + ')', d: s.icon, fill: 'none', 'stroke-width': 1.25, 'stroke-linecap': 'round', 'stroke-linejoin': 'round', class: 'am-stroke-' + glyph }),
          text(Object.assign({ x, y: n1(p.y + NODE + 15), 'font-size': 11.5, class: cls('am-label', 'am-stroke-ground', isLit || isAlarm ? 'am-fill-bone' : 'am-fill-ash') }, rim), s.name),
        ];
        if (count > 0) kids.push(text(Object.assign({ x, y: n1(p.y + NODE + 28), 'font-size': 9.5, class: 'am-label am-stroke-ground am-fill-dim' }, rim), String(count)));
        // Top right: how many run at once. Top left: what went wrong since the last message.
        const corner = NODE * 0.74;
        if (running.length > 1) {
          kids.push(
            el('circle', { cx: n1(p.x + corner), cy: n1(p.y - corner), r: 8, 'stroke-width': 1, class: cls('am-fill-raised', 'am-stroke-' + color) }),
            text({ x: n1(p.x + corner), y: n1(p.y - corner + 3), 'text-anchor': 'middle', 'font-size': 8.5, class: 'am-label am-fill-hot' }, '×' + running.length),
          );
        }
        const faults = faultsOf[s.id] || 0;
        if (faults > 0) {
          kids.push(
            el('circle', { cx: n1(p.x - corner), cy: n1(p.y - corner), r: 7.5, class: 'am-fill-red' }),
            text({ x: n1(p.x - corner), y: n1(p.y - corner + 3.1), 'text-anchor': 'middle', 'font-size': 9, 'font-weight': 700, class: 'am-label am-fill-ground' }, faults > 99 ? '99+' : String(faults)),
          );
        }
        add(el('g', { class: 'am-node', 'data-station': s.id }, kids));
      };
    }

    // ---- layers, bottom to top -------------------------------------------------------------

    add(el('rect', { width: W, height: H, rx: 12, class: 'am-fill-ground' }));
    // Contours around the core.
    for (const [rx, ry] of [[66, 62], [104, 97], [142, 132]]) {
      add(el('ellipse', { cx: CX, cy: CY, rx, ry, fill: 'none', 'stroke-width': 0.7, opacity: '.45', 'stroke-dasharray': '2 5', class: 'am-stroke-line' }));
    }
    // Spokes first, then whatever flies along them, then the nodes on top. A spoke wears in with use.
    STATIONS.forEach((s, i) => {
      const p = place(i);
      const a = edge(core, p, HUB);
      const b = edge(p, core, NODE);
      const worn = Math.min(1, Math.log2(1 + (counts[s.id] || 0)) / 7);
      const line = { x1: n1(a.x), y1: n1(a.y), x2: n1(b.x), y2: n1(b.y), 'stroke-width': n1(1 + 2.6 * worn), 'stroke-linecap': 'round', 'data-spoke': s.id };
      add(el('line', Object.assign({ class: 'am-stroke-spoke' }, line)));
      if (worn > 0) add(el('line', Object.assign({ opacity: n1(worn * 0.55), class: 'am-stroke-accent' }, line)));
    });

    const nodes = STATIONS.map((s, i) => station(s, i));
    // The route is where the work went last: a call left running long ago adds no leg to it.
    trail(all.slice(-SHOWN));

    // The two ends of an entry's spoke: where it starts (the core or the agents station) and its own station.
    const ends = (e) => {
      const p = place(Math.max(0, indexOf(e.station)));
      const start = e.from === 'agents' ? agentsAt : core;
      return [edge(start, p, e.from === 'agents' ? NODE : HUB), edge(p, start, NODE)];
    };
    // Pulses that share a spoke and a moment fly in lanes, five apart.
    const lane = (list, e) => {
      const peers = list.filter((x) => x.station === e.station && x.from === e.from);
      return (peers.indexOf(e) - (peers.length - 1) / 2) * 5;
    };

    for (const e of beams) {
      const [a, b] = ends(e);
      beam(a, b, isBad(e) ? 'red' : 'accent', now - e.startedAt, e.from === 'inbound');
    }
    for (const e of flights) {
      const [a, b] = aside(...ends(e), lane(flights, e));
      const age = now - e.startedAt;
      const color = e.status === 'block' ? 'red' : 'hot';
      if (e.from === 'inbound') {
        // A signal from You (as in lot-map's message): hollow, from the station into the core, rippling at the core.
        pulse(b, a, color, age, 3.8, true);
        ripple(core, HUB - 2, color, age);
      } else {
        pulse(a, b, color, age, 3.8, false);
        ripple(place(indexOf(e.station)), NODE, color, age);
      }
    }
    for (const e of returns) {
      const [a, b] = aside(...ends(e), lane(returns, e));
      pulse(b, a, e.status === 'ok' ? 'ash' : 'red', now - e.endedAt, 2.6, false);
    }

    for (const drawNode of nodes) drawNode();

    // Each subagent still at work circles the agents station.
    const crew = (Array.isArray(board.agents) ? board.agents : []).slice(0, CREW_MAX);
    crew.forEach((_, k) => {
      const lap = 7000;
      const spin = n1(agentsAt.x) + ' ' + n1(agentsAt.y);
      const dot = el('circle', { cx: n1(agentsAt.x), cy: n1(agentsAt.y - NODE - 6), r: 3, class: 'am-fill-hot', 'data-crew': 1 });
      // Standing still, each keeps its own place on the circle.
      if (isStill) add(el('g', { class: 'am-crew', transform: 'rotate(' + n1((360 * k) / crew.length) + ' ' + spin + ')' }, [dot]));
      else add(el('g', { class: 'am-crew' }, [el('animateTransform', { attributeName: 'transform', type: 'rotate', from: '0 ' + spin, to: '360 ' + spin, begin: clock(-((now + (k * lap) / crew.length) % lap)), dur: clock(lap), repeatCount: 'indefinite' }), dot]));
    });

    // The core breathes at rest and quickens while something runs.
    const period = anyRunning ? 1600 : 4800;
    const breath = { begin: clock(-(now % period)), dur: clock(period), repeatCount: 'indefinite' };
    if (isStill) {
      add(el('circle', { cx: CX, cy: CY, r: CORE + 8, opacity: anyRunning ? '.16' : '.08', class: 'am-fill-accent' }));
    } else {
      add(
        el('circle', { cx: CX, cy: CY, r: CORE + 6, opacity: '.08', class: 'am-fill-accent' }, [
          animate(Object.assign({ attributeName: 'r', values: CORE + 3 + ';' + (CORE + 13) + ';' + (CORE + 3) }, breath)),
          animate(Object.assign({ attributeName: 'opacity', values: '.05;' + (anyRunning ? '.24' : '.12') + ';.05' }, breath)),
        ]),
      );
    }
    add(el('circle', { cx: CX, cy: CY, r: CORE, 'stroke-width': 1.3, class: 'am-fill-raised ' + (anyRunning ? 'am-stroke-accent' : 'am-stroke-line') }));

    // The context window as a ring around the core: it fills as the session goes and empties at a compaction.
    const full = contextPct(board);
    if (full !== undefined) {
      const ring = { cx: CX, cy: CY, r: CORE + 5, fill: 'none', 'stroke-width': 2.2 };
      add(el('circle', Object.assign({ opacity: '.7', class: 'am-stroke-line' }, ring)));
      add(el('circle', Object.assign({ pathLength: 100, 'stroke-dasharray': full + ' 100', transform: 'rotate(-90 ' + CX + ' ' + CY + ')', class: contextClass(full) }, ring)));
      add(text({ x: CX, y: CY - 19, 'text-anchor': 'middle', 'font-size': 8, class: 'am-label am-fill-dim' }, full + '%'));
    }

    const name = 'KUBECLAW';
    // A name longer than three letters shrinks to stay inside the circle.
    const coreSize = Math.min(17, 62 / (0.75 * name.length));
    const model = typeof board.model === 'string' && board.model !== '' ? board.model : undefined;
    add(text({ x: CX, y: CY + (model === undefined ? 6 : 1), 'text-anchor': 'middle', 'font-size': n1(coreSize), 'letter-spacing': n1(coreSize * 0.147), class: 'am-label am-fill-bone' }, name));
    if (model !== undefined) add(text({ x: CX, y: CY + 17, 'text-anchor': 'middle', 'font-size': 9, class: 'am-label am-fill-ash' }, safe(model, MODEL_MAX)));

    // The answer leaves the core as one wide ring.
    const done = recent.filter((e) => e.mark === 'done').pop();
    if (done !== undefined && now - done.startedAt < DONE_MS && !isStill) {
      const leaving = { begin: clock(done.startedAt - now), dur: clock(DONE_MS), fill: 'freeze' };
      add(
        el('circle', { cx: CX, cy: CY, r: CORE, fill: 'none', 'stroke-width': 1.6, opacity: 0, class: 'am-stroke-bone', 'data-answer': 1 }, [
          animate(Object.assign({ attributeName: 'r', values: CORE + ';' + (CORE + 38) }, leaving)),
          animate(Object.assign({ attributeName: 'opacity', values: '.6;0' }, leaving)),
        ]),
      );
    }

    return root;
  }

  return { draw, routeOf, contextClass, ariaLabel, shownOf, SHOWN, PULSE_MS, GLOW_MS, ALARM_MS, DONE_MS, TRAIL_HOLD_MS, TRAIL_FADE_MS };
});

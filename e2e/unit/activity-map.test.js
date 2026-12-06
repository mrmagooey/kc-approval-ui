const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const M = require('../../crates/kc-approval-ui/ui/activity-map.js');
const B = require('../../crates/kc-approval-ui/ui/activity-board.js');
const { createDocument, walk, find } = require('./dom-shim.js');

const NOW = Date.parse('2026-11-27T10:10:00.000Z');
const doc = createDocument();
const TURN = '11111111-1111-4111-8111-111111111111';
const summary = (o = {}) => ({
  id: TURN, kind: 'inbound', parent_turn_id: null, run: null, channel_instance: 'sig', conversation_id: 'c1',
  conversation_ref: 'ref', conversation_kind: 'direct', user: { id: '22222222-2222-4222-8222-222222222222', username: 'alice', integration: false }, model: 'claude-x', status: 'running', outcome: null,
  started_at: new Date(NOW - 600000).toISOString(), ended_at: null, model_calls: 0, input_tokens: 0, output_tokens: 0,
  context_window_tokens: 200000, last_input_tokens: null, open_tools: 0, pending_approvals: 0, dropped: false, level: 'detail', ...o,
});
const board = (o = {}) => Object.assign(B.createBoard(summary()), o);
let id = 0;
// A finished entry long ago, so only the counts, spokes and station dressing show.
const entry = (o = {}) => ({ id: 'e' + ++id, kind: 'tool', station: 'files', from: 'core', label: 'x', tool: 'x', startedAt: NOW - 300000, endedAt: NOW - 299000, status: 'ok', ...o });
const draw = (b, o = {}, now = NOW) => M.draw(b, now, o, doc);
const tag = (root, t) => find(root, (e) => e.tagName === t);
const group = (root, sid) => find(root, (e) => e.tagName === 'g' && e.getAttribute('data-station') === sid)[0];
const texts = (el) => find(el, (e) => e.tagName === 'text').map((e) => e.textContent);
const under = (root, sid) => find(root, (e) => e.tagName === 'g' && e.getAttribute('data-under') === sid)[0];
const hands = (root, sid) => find(under(root, sid) || { tagName: 'g', children: [], getAttribute: () => null }, (e) => e.tagName === 'circle' && e.getAttribute('pathLength') === '1');
const num = (el, a) => Number(el.getAttribute(a));
const CORE_XY = [230, 212];
const near = (x, y, p, d = 60) => Math.hypot(x - p[0], y - p[1]) < d;
const startOf = (motion) => {
  const m = /^M([-\d.]+) ([-\d.]+)L([-\d.]+) ([-\d.]+)$/.exec(motion.getAttribute('path'));
  return { a: [Number(m[1]), Number(m[2])], b: [Number(m[3]), Number(m[4])] };
};

test('structure_eight_station_groups_with_names', () => {
  const b = board({ model: 'a-very-long-model-name-that-keeps-going' });
  const svg = draw(b);
  assert.equal(svg.tagName, 'svg');
  assert.equal(svg.getAttribute('viewBox'), '0 0 460 430');
  assert.equal(svg.getAttribute('role'), 'img');
  assert.equal(svg.getAttribute('aria-label'), M.ariaLabel(b, NOW));
  assert.equal(tag(svg, 'title')[0].textContent, M.ariaLabel(b, NOW));
  const groups = find(svg, (e) => e.tagName === 'g' && e.hasAttribute('data-station'));
  assert.deepEqual(groups.map((g) => g.getAttribute('data-station')), ['you', 'model', 'memory', 'files', 'shell', 'network', 'agents', 'hooks']);
  assert.deepEqual(groups.map((g) => texts(g)[0]), ['You', 'Model', 'Memory', 'Files', 'Shell', 'Network', 'Agents', 'Hooks']);
  const all = texts(svg);
  assert.ok(all.includes('KUBECLAW'));
  assert.ok(all.includes('a-very-long-model-…'), all.join('|'));
});

test('aria_label_counts_calls_running_faults_context', () => {
  const b = board({ counts: { files: 2, shell: 1 }, faults: { shell: 2, you: 1 }, context: 41.6, entries: [entry({ status: 'run' }), entry({ kind: 'task', status: 'open' })] });
  assert.equal(M.ariaLabel(b, NOW), 'Activity map: 3 calls, 1 running, 3 faults, context 42%');
  assert.equal(M.ariaLabel(board(), NOW), 'Activity map: 0 calls, 0 running, 0 faults, context 0%');
});

test('spokes_wear_with_use', () => {
  for (const n of [0, 1, 7, 100]) {
    const svg = draw(board({ counts: { network: n } }));
    const spokes = find(svg, (e) => e.tagName === 'line' && e.getAttribute('data-spoke') === 'network');
    assert.ok(spokes.length >= 1);
    const want = 1 + 2.6 * Math.min(1, Math.log2(1 + n) / 7);
    assert.ok(Math.abs(num(spokes[0], 'stroke-width') - want) <= 0.1, n + ': ' + spokes[0].getAttribute('stroke-width'));
    assert.equal(spokes.length, n > 0 ? 2 : 1);
  }
});

test('running_calls_show_x_n_badge_and_clock_hands', () => {
  const run = (o) => entry({ status: 'run', startedAt: NOW - 90000, endedAt: undefined, ...o });
  const svg = draw(board({ counts: { files: 2 }, entries: [run(), run()] }));
  assert.ok(texts(group(svg, 'files')).includes('×2'));
  assert.equal(hands(svg, 'files').length, 2);
  assert.equal(hands(svg, 'shell')?.length ?? 0, 0);
  // one running call: hands, no badge
  const one = draw(board({ counts: { files: 1 }, entries: [run()] }));
  assert.ok(!texts(group(one, 'files')).includes('×1'));
  assert.equal(hands(one, 'files').length, 2);
  // an open task draws no hands and no glow
  const t = draw(board({ entries: [entry({ kind: 'task', station: 'network', status: 'open', endedAt: undefined, startedAt: NOW - 1000 })] }));
  assert.equal(under(t, 'network'), undefined);
  // a wait entry glows You with no hands
  const w = draw(board({ entries: [entry({ kind: 'approval', station: 'you', from: 'inbound', status: 'wait', endedAt: undefined, startedAt: NOW - 20000 })] }));
  assert.equal(hands(w, 'you')?.length ?? 0, 0);
  const halo = find(under(w, 'you'), (e) => e.tagName === 'circle' && e.getAttribute('class').includes('am-fill-accent'));
  assert.equal(halo.length, 1);
});

test('fault_dot_text_and_cap', () => {
  const f = (n) => texts(group(draw(board({ faults: { shell: n } })), 'shell'));
  assert.ok(f(3).includes('3'));
  assert.ok(f(120).includes('99+'));
  assert.ok(!f(0).some((t) => /^\d+\+?$/.test(t)));
});

test('context_ring_dash_and_class_at_69_70_90', () => {
  const ring = (pct) => find(draw(board({ context: pct })), (e) => e.tagName === 'circle' && e.getAttribute('pathLength') === '100')[0];
  for (const [pct, cls] of [[69, 'am-stroke-ash'], [70, 'am-stroke-accent'], [90, 'am-stroke-red']]) {
    const r = ring(pct);
    assert.equal(r.getAttribute('stroke-dasharray'), pct + ' 100');
    assert.ok(r.getAttribute('class').split(' ').includes(cls), r.getAttribute('class'));
    assert.ok(texts(draw(board({ context: pct }))).includes(pct + '%'));
  }
  assert.equal(M.contextClass(69), 'am-stroke-ash');
  assert.equal(M.contextClass(70), 'am-stroke-accent');
  assert.equal(M.contextClass(89.9), 'am-stroke-accent');
  assert.equal(M.contextClass(90), 'am-stroke-red');
  assert.equal(M.contextClass(undefined), 'am-stroke-ash');
  assert.equal(ring(undefined), undefined);
});

test('subagent_dots', () => {
  for (const [n, want] of [[0, 0], [3, 3], [9, 6]]) {
    const agents = Array.from({ length: n }, (_, i) => 'r' + i);
    const svg = draw(board({ agents }));
    const dots = find(svg, (e) => e.tagName === 'circle' && e.getAttribute('data-crew') === '1');
    assert.equal(dots.length, want);
  }
});

test('answer_ring_only_after_completed_turn_end', () => {
  const ring = (b, o) => find(draw(b, o), (e) => e.tagName === 'circle' && e.getAttribute('data-answer') === '1').length;
  const done = entry({ id: 'turn:end', kind: 'turn', station: 'you', from: 'inbound', mark: 'done', startedAt: NOW - 200, endedAt: NOW - 200 });
  const cancelled = entry({ id: 'turn:end', kind: 'turn', station: 'you', from: 'inbound', startedAt: NOW - 200, endedAt: NOW - 200 });
  assert.equal(ring(board({ entries: [done] })), 1);
  assert.equal(ring(board({ entries: [cancelled] })), 0);
  assert.equal(ring(board({ entries: [] })), 0);
  assert.equal(ring(board({ entries: [{ ...done, startedAt: NOW - 5000 }] })), 0);
  assert.equal(ring(board({ entries: [done] }), { still: true }), 0);
});

test('route_legs_skip_model_and_agent_entries_and_expire', () => {
  const es = [
    entry({ station: 'files', startedAt: 1000 }),
    entry({ kind: 'model', station: 'model', startedAt: 2000 }),
    entry({ station: 'shell', from: 'agents', startedAt: 3000 }),
    entry({ station: 'files', startedAt: 4000 }),
    entry({ station: 'network', startedAt: 5000 }),
  ];
  assert.deepEqual(M.routeOf(es), [{ station: 'files', at: 4000 }, { station: 'network', at: 5000 }]);
  const many = ['files', 'shell', 'network', 'hooks', 'memory', 'you', 'files', 'shell', 'network'].map((s, i) => entry({ station: s, startedAt: i * 10 }));
  assert.equal(M.routeOf(many).length, 7);
  assert.equal(M.routeOf(many, 3).length, 3);
  // the drawing: a fresh leg is drawn, a leg older than hold + fade (60 s) is not
  const legs = (at) => find(draw(board({ entries: [entry({ station: 'files', startedAt: at - 1000 }), entry({ station: 'shell', startedAt: at })] }), { still: true }), (e) => e.tagName === 'path' && e.getAttribute('data-leg') === '1').length;
  assert.equal(legs(NOW - 5000), 1);
  assert.equal(legs(NOW - 59000), 1);
  assert.equal(legs(NOW - 61000), 0);
});

test('reduced_motion_has_no_animate_motion_or_ripples_but_keeps_hands', () => {
  const b = board({
    counts: { files: 1 }, agents: ['r1'], context: 10,
    entries: [entry({ status: 'run', startedAt: NOW - 90000, endedAt: undefined }), entry({ station: 'shell', startedAt: NOW - 200, endedAt: NOW - 100 })],
  });
  const still = draw(b, { still: true });
  assert.equal(tag(still, 'animateMotion').length, 0);
  assert.equal(find(still, (e) => e.getAttribute('data-ripple') === '1').length, 0);
  assert.equal(find(still, (e) => e.getAttribute('data-beat') === '1').length, 0);
  assert.equal(tag(still, 'animateTransform').length, 0);
  assert.equal(hands(still, 'files').length, 2);
  const moving = draw(b, { still: false });
  assert.ok(tag(moving, 'animateMotion').length > 0);
  assert.ok(find(moving, (e) => e.getAttribute('data-ripple') === '1').length > 0);
  assert.equal(find(moving, (e) => e.getAttribute('data-beat') === '1').length, 1);
  assert.ok(tag(moving, 'animateTransform').length > 0);
});

test('pulse_begin_offsets_are_negative_when_in_progress', () => {
  const flight = (o) => {
    const svg = draw(board({ entries: [entry({ startedAt: NOW - 300, endedAt: undefined, status: 'run', ...o })] }));
    return tag(svg, 'animateMotion');
  };
  const m = flight({});
  assert.ok(m.length > 0);
  assert.ok(m.some((x) => x.getAttribute('begin').startsWith('-')));
  const lead = m.find((x) => x.getAttribute('begin') === '-0.300s');
  assert.ok(lead, m.map((x) => x.getAttribute('begin')).join());
  const { a } = startOf(lead);
  assert.ok(near(a[0], a[1], CORE_XY, 60), String(a));
  // from agents starts at the Agents node
  const ag = startOf(flight({ from: 'agents', station: 'files' }).find((x) => x.getAttribute('begin') === '-0.300s')).a;
  const agentsXY = [230 + 176 * Math.sin((6 * 2 * Math.PI) / 8), 212 - 164 * Math.cos((6 * 2 * Math.PI) / 8)];
  assert.ok(near(ag[0], ag[1], agentsXY, 30), String(ag));
  // inbound flies from You into the core (as lot-map's message), and the ripple sits at the core
  const inbSvg = draw(board({ entries: [entry({ startedAt: NOW - 300, endedAt: NOW - 100, from: 'inbound', station: 'you', kind: 'turn' })] }));
  const inb = tag(inbSvg, 'animateMotion').find((x) => x.getAttribute('begin') === '-0.300s');
  const { a: from, b: to } = startOf(inb);
  assert.ok(near(from[0], from[1], [230, 212 - 164], 30), String(from));
  assert.ok(near(to[0], to[1], CORE_XY, 60), String(to));
  const ripple = find(inbSvg, (e) => e.getAttribute('data-ripple') === '1');
  assert.equal(ripple.length, 1);
  assert.ok(near(num(ripple[0], 'cx'), num(ripple[0], 'cy'), CORE_XY, 1));
  // an inbound entry has no return pulse: only its one hollow outgoing pulse (no tail) flies
  assert.equal(tag(inbSvg, 'animateMotion').length, 1);
  // a flight older than the pulse is not drawn
  const old = draw(board({ entries: [entry({ startedAt: NOW - 5000, endedAt: NOW - 4000 })] }));
  assert.equal(tag(old, 'animateMotion').length, 0);
});

const rich = () => {
  const hostile = '<img src=x onerror=1>‮</script>';
  return board({
    model: '<img onerror=1>‮',
    counts: { you: 1, model: 2, memory: 3, files: 4, shell: 5, network: 6, agents: 7, hooks: 8 },
    faults: { shell: 2, network: 120 },
    agents: ['a1', 'a2'],
    context: 75,
    entries: [
      entry({ station: 'files', tool: hostile, label: hostile }),
      entry({ station: 'shell', status: 'err', startedAt: NOW - 2000, endedAt: NOW - 1500 }),
      entry({ station: 'network', status: 'run', startedAt: NOW - 400, endedAt: undefined }),
      entry({ station: 'hooks', status: 'block', startedAt: NOW - 300, endedAt: NOW - 200 }),
      entry({ kind: 'model', station: 'model', startedAt: NOW - 100, endedAt: undefined, status: 'run' }),
      entry({ kind: 'approval', station: 'you', from: 'inbound', status: 'wait', startedAt: NOW - 50, endedAt: undefined }),
      entry({ id: 'turn:end', kind: 'turn', station: 'you', from: 'inbound', mark: 'done', startedAt: NOW - 50, endedAt: NOW - 50 }),
    ],
  });
};

test('policy_no_style_attribute_no_foreign_object_no_script_and_clean_attributes', () => {
  for (const still of [false, true]) {
    const svg = draw(rich(), { still });
    let count = 0;
    for (const e of walk(svg)) {
      count++;
      assert.ok(!['foreignObject', 'script', 'image', 'style'].includes(e.tagName), e.tagName);
      assert.equal(e.namespaceURI, 'http://www.w3.org/2000/svg');
      for (const [k, v] of e.attrs) {
        assert.notEqual(k.toLowerCase(), 'style');
        assert.ok(!/^on/i.test(k), k);
        assert.ok(!v.includes('<'), k + '=' + v);
        assert.ok(!/javascript:/i.test(v), k + '=' + v);
        assert.ok(e.tagName.startsWith('animate') || !/^(fill|stroke)$/.test(k) || v === 'none', 'colours are classes, not attributes: ' + k + '=' + v);
      }
    }
    assert.ok(count > 100);
  }
  const src = fs.readFileSync(path.join(__dirname, '../../crates/kc-approval-ui/ui/activity-map.js'), 'utf8');
  for (const bad of ['innerHTML', 'outerHTML', 'insertAdjacentHTML', "setAttribute('style'", 'setAttribute("style"', 'style=', 'document.write', 'eval(', 'new Function', '.style.']) {
    assert.ok(!src.includes(bad), bad);
  }
});

test('hostile_station_text_stays_text_and_attributes_are_clean', () => {
  const svg = draw(rich());
  const all = texts(svg);
  assert.ok(all.some((t) => t.includes('<img onerror=1>\\u202E')), all.join('|'));
  assert.ok(!all.some((t) => t.includes('‮')));
  for (const e of walk(svg)) {
    if (e.tagName !== 'text' && e.tagName !== 'title') assert.equal(e._text, '', e.tagName);
    for (const v of e.attrs.values()) assert.ok(!v.includes('onerror') && !v.includes('‮'), v);
  }
  // the long hostile tool name never reaches the map at all: only fixed station names do
  assert.ok(!all.some((t) => t.includes('</script>')));
});

test('draw_is_deterministic_for_same_input', () => {
  const dump = (svg) => [...walk(svg)].map((e) => e.tagName + JSON.stringify([...e.attrs]) + e._text).join('\n');
  assert.equal(dump(draw(rich())), dump(draw(rich())));
  assert.equal(dump(draw(rich(), { still: true })), dump(draw(rich(), { still: true })));
});

test('class_names_stay_in_the_css_contract', () => {
  const ok = /^(am-(ground|line|spoke|accent|hot|red|ash|dim|bone|raised|trail)|am-(fill|stroke)-(ground|line|spoke|accent|hot|red|ash|dim|bone|raised|trail)|am-node|am-label|am-map|am-under|am-crew)$/;
  const svg = draw(rich());
  for (const e of walk(svg)) for (const c of (e.getAttribute('class') || '').split(' ').filter(Boolean)) assert.ok(ok.test(c), c);
});

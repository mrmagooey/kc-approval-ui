'use strict';
// The wording of the "Acting for others" page and of delegate-decided requests (render.js). Nothing here touches the DOM.
const test = require('node:test');
const assert = require('node:assert/strict');
const R = require('../../crates/kc-approval-ui/ui/render.js');

const c = (...cps) => String.fromCodePoint(...cps);
const fmt = (t) => 'T(' + t + ')';

test('scopeList: plain words, fixed order, decide also shows see approvals', () => {
  assert.deepEqual(R.scopeList(['approvals_read']), ['See approvals']);
  assert.deepEqual(R.scopeList(['approvals_decide']), ['See approvals', 'Approve or decline']);
  assert.deepEqual(R.scopeList(['audit_read', 'usage_read', 'runs_read', 'activity', 'approvals_decide', 'approvals_read']), [
    'See approvals',
    'Approve or decline',
    'See activity',
    'See runs',
    'See usage',
    'See audit history',
  ]);
  assert.deepEqual(R.scopeList(['usage_read', 'usage_read']), ['See usage']);
});

test('scopeList: unknown scopes come last and are escaped, junk is ignored', () => {
  assert.deepEqual(R.scopeList(['zeta', 'approvals_read', 'alpha' + c(0x202e)]), ['See approvals', 'alpha\\u202E', 'zeta']);
  assert.deepEqual(R.scopeList(['toString', 'constructor']), ['constructor', 'toString']);
  for (const v of [null, undefined, 'approvals_read', 5, {}, [], [1, null]]) assert.deepEqual(R.scopeList(v), [], JSON.stringify(v));
});

test('holdsDecide is true only for the decide scope', () => {
  assert.equal(R.holdsDecide(['approvals_decide']), true);
  assert.equal(R.holdsDecide(['approvals_read', 'usage_read']), false);
  for (const v of [null, undefined, 'approvals_decide', {}]) assert.equal(R.holdsDecide(v), false);
});

test('untilText says when a grant ends, or that it does not', () => {
  assert.equal(R.untilText(null, fmt), 'No end date');
  assert.equal(R.untilText('', fmt), 'No end date');
  assert.equal(R.untilText(undefined, fmt), 'No end date');
  assert.equal(R.untilText('2030-01-02T03:04:05Z', fmt), 'Until T(2030-01-02T03:04:05Z)');
  assert.equal(R.untilText('2030-01-02T03:04:05Z'), 'Until 2030-01-02T03:04:05Z');
  assert.equal(R.untilText('x' + c(0x202e), (t) => t), 'Until x\\u202E');
});

test('whoseRequestText names the person and, for a direct tool call, keeps the program wording', () => {
  const assistant = { user: { username: 'alice' }, agent_run: null };
  assert.equal(R.whoseRequestText(assistant), "Requested by alice's assistant");
  assert.equal(R.whoseRequestText({ user: { username: 'alice' }, agent_run: { profile: 'researcher', mode: 'background' } }), "Requested by alice's assistant");
  const direct = { user: { username: 'alice' }, agent_run: { profile: 'kubeclaw-tool-call' } };
  assert.equal(R.whoseRequestText(direct), 'A program, through the API, for alice. No assistant chose this call.');
});

test('whoseRequestText escapes the username and survives a missing user', () => {
  assert.equal(R.whoseRequestText({ user: { username: 'al' + c(0x202e) + 'ice' } }), "Requested by al\\u202Eice's assistant");
  for (const v of [null, undefined, {}, { user: null }, { user: { username: '' } }, { user: 'alice' }]) {
    assert.equal(R.whoseRequestText(v), "Requested by someone's assistant", JSON.stringify(v));
  }
});

test('cannotDecideText: nothing to explain when the request can be decided or is over', () => {
  assert.equal(R.cannotDecideText({ status: 'pending', can_decide: true }, ['approvals_decide']), '');
  assert.equal(R.cannotDecideText({ status: 'approved', can_decide: false }, ['approvals_read']), '');
  assert.equal(R.cannotDecideText(null, []), '');
});

test('cannotDecideText: see-only grant versus a missing tool permission', () => {
  const view = { status: 'pending', can_decide: false };
  assert.equal(R.cannotDecideText(view, ['approvals_read']), 'You can see this request but not decide it.');
  assert.equal(R.cannotDecideText(view, ['approvals_read', 'usage_read']), 'You can see this request but not decide it.');
  assert.equal(R.cannotDecideText(view, ['approvals_decide']), 'You need every permission this call uses before you can decide.');
  assert.equal(R.cannotDecideText(view, ['usage_read', 'approvals_decide']), 'You need every permission this call uses before you can decide.');
  // The scopes are unknown (the list has not arrived): the safe line.
  assert.equal(R.cannotDecideText(view, undefined), 'You can see this request but not decide it.');
  assert.equal(R.cannotDecideText({ status: 'pending' }, ['approvals_decide']), 'You need every permission this call uses before you can decide.');
});

test('scopesFor finds the grant for the person a request is about, by id or username', () => {
  const people = [
    { user: { id: 'u1', username: 'alice' }, scopes: ['approvals_decide'] },
    { user: { id: 'u2', username: 'bob' }, scopes: ['approvals_read'] },
  ];
  assert.deepEqual(R.scopesFor(people, { user: { id: 'u2', username: 'bob' } }), ['approvals_read']);
  assert.deepEqual(R.scopesFor(people, { user: { id: 'zz', username: 'alice' } }), ['approvals_decide']);
  assert.equal(R.scopesFor(people, { user: { id: 'u9', username: 'carol' } }), undefined);
  for (const [p, v] of [[null, {}], [people, null], [people, {}], [[], { user: { id: 'u1' } }]]) assert.equal(R.scopesFor(p, v), undefined);
});

test('delegateDecisionText: the owner reads Approved by / Declined by, a delegate reads Decided by you', () => {
  const approved = { status: 'approved', resolution: 'delegate', decided_by: { id: 'u', username: 'bob' } };
  const denied = { status: 'denied', resolution: 'delegate', decided_by: { id: 'u', username: 'bob' } };
  assert.equal(R.delegateDecisionText(approved), 'Approved by bob');
  assert.equal(R.delegateDecisionText(denied), 'Declined by bob');
  assert.equal(R.delegateDecisionText(approved, 'bob'), 'Decided by you');
  assert.equal(R.delegateDecisionText(denied, 'bob'), 'Decided by you');
  assert.equal(R.delegateDecisionText(approved, 'carol'), 'Approved by bob');
  assert.equal(R.delegateDecisionText(approved, ''), 'Approved by bob');
  assert.equal(R.delegateDecisionText({ status: 'expired', decided_by: { username: 'bob' } }), 'Decided by bob');
});

test('delegateDecisionText: no name (another delegate, or an erased user) and escaping', () => {
  for (const by of [null, undefined, {}, { username: '' }, { username: 5 }, 'bob']) {
    assert.equal(R.delegateDecisionText({ status: 'approved', resolution: 'delegate', decided_by: by }), 'decided by a delegate', JSON.stringify(by));
  }
  assert.equal(R.delegateDecisionText(null), 'decided by a delegate');
  assert.equal(R.delegateDecisionText({ status: 'approved', decided_by: { username: 'b' + c(0x202e) + 'ob' } }), 'Approved by b\\u202Eob');
});

test('resolutionText names the delegate when it is given the approval', () => {
  const v = { status: 'approved', resolution: 'delegate', decided_by: { username: 'bob' } };
  assert.equal(R.resolutionText('delegate', v), 'Approved by bob');
  assert.equal(R.resolutionText('delegate', { ...v, status: 'denied' }), 'Declined by bob');
  assert.equal(R.resolutionText('delegate', { ...v, decided_by: null }), 'decided by a delegate');
  assert.equal(R.resolutionText('delegate'), 'decided by someone acting for you');
  assert.equal(R.resolutionText('api', v), 'decided in the approval UI');
});

const ago = '2020-01-01T00:00:00Z';
const later = '2099-01-01T00:00:00Z';
const grant = (o) => ({
  delegate: { id: 'u-bob', username: 'bob', integration: false },
  scopes: ['approvals_decide'],
  reason: 'covering for leave',
  created_at: '2026-12-01T10:00:00.000Z',
  expires_at: later,
  revoked_at: null,
  active: true,
  ...o,
});

test('grantRows: an active grant says who, what, why, since and until', () => {
  const rows = R.grantRows([grant()], fmt, Date.parse('2026-12-05T00:00:00Z'));
  assert.deepEqual(rows.ended, []);
  assert.deepEqual(rows.active, [
    {
      who: 'bob',
      can: ['See approvals', 'Approve or decline'],
      reason: 'covering for leave',
      since: 'T(2026-12-01T10:00:00.000Z)',
      until: 'Until T(' + later + ')',
      note: '',
    },
  ]);
  const open = R.grantRows([grant({ expires_at: null })], fmt).active[0];
  assert.equal(open.until, 'No end date');
});

test('grantRows: ended grants are apart, with why they ended', () => {
  const rows = R.grantRows(
    [
      grant({ active: false, revoked_at: '2026-12-02T00:00:00Z' }),
      grant({ active: false, expires_at: ago }),
      grant({ active: false, expires_at: later }),
      grant({ delegate: { username: 'carol', integration: false } }),
    ],
    fmt,
    Date.parse('2026-12-05T00:00:00Z'),
  );
  assert.deepEqual(rows.active.map((r) => r.who), ['carol']);
  assert.deepEqual(rows.ended.map((r) => r.note), ['Revoked T(2026-12-02T00:00:00Z)', 'Expired T(' + ago + ')', 'No longer active']);
});

test('grantRows: core sends newest first with active and ended mixed; each group is shown newest first', () => {
  const at = (n, o) => grant({ delegate: { id: 'u' + n, username: 'u' + n, integration: false }, created_at: '2026-12-0' + n + 'T00:00:00.000Z', ...o });
  const rows = R.grantRows(
    [at(5, { active: false, revoked_at: '2026-12-06T00:00:00.000Z' }), at(4), at(3, { active: false, revoked_at: '2026-12-06T00:00:00.000Z' }), at(1), at(2)],
    fmt,
  );
  assert.deepEqual(rows.active.map((r) => r.who), ['u4', 'u2', 'u1']);
  assert.deepEqual(rows.ended.map((r) => r.who), ['u5', 'u3']);
});

test('grantRows: integration users are labelled, text is escaped, junk is skipped', () => {
  const rows = R.grantRows(
    [grant({ delegate: { username: 'bot' + c(0x202e), integration: true }, reason: 'r' + c(0x200b) + 'x' }), null, 5, 'x'],
    fmt,
  );
  assert.equal(rows.active.length, 1);
  assert.equal(rows.active[0].who, 'bot\\u202E (integration)');
  assert.equal(rows.active[0].reason, 'r\\u200Bx');
  assert.deepEqual(R.grantRows(null), { active: [], ended: [] });
  assert.deepEqual(R.grantRows({}), { active: [], ended: [] });
  assert.equal(R.grantRows([{ active: true }]).active[0].who, 'unknown');
});

test('personRow: the person, what they allow and when it ends', () => {
  const p = R.personRow({ user: { id: 'u', username: 'alice', integration: false }, scopes: ['approvals_read', 'usage_read'], expires_at: null }, fmt);
  assert.deepEqual(p, { name: 'alice', integration: false, can: ['See approvals', 'See usage'], until: 'No end date' });
  const i = R.personRow({ user: { username: 'ci' + c(0x202e), integration: true }, scopes: ['approvals_decide'], expires_at: later }, fmt);
  assert.deepEqual(i, { name: 'ci\\u202E', integration: true, can: ['See approvals', 'Approve or decline'], until: 'Until T(' + later + ')' });
  assert.equal(R.personRow(null).name, 'unknown');
});

test('delegatedLink accepts exactly #delegated', () => {
  assert.equal(R.delegatedLink('#delegated'), true);
  for (const v of ['#delegated ', '#Delegated', '#delegated=1', '#delegated#delegated', '', '#', null, undefined, 5]) {
    assert.equal(R.delegatedLink(v), false, JSON.stringify(v));
  }
});

test('an erased user ({id, username: null}) reads "a former user", never "null" or a blank', () => {
  const gone = { id: 'u', username: null, integration: false };
  assert.equal(R.userLabel(gone, 'x'), 'a former user');
  assert.equal(R.userLabel({ id: 'u', username: '' }, 'x'), 'x');
  assert.equal(R.userLabel(null, 'someone'), 'someone');
  assert.equal(R.userLabel('bob', 'someone'), 'someone');
  assert.equal(R.userLabel({ id: 'u', username: 'bo\u202Eb' }, 'x'), 'bo\\u202Eb');
  assert.equal(R.whoseRequestText({ user: gone, agent_run: { api_key: null, mode: 'background' } }).includes('a former user'), true);
  assert.equal(R.delegateDecisionText({ status: 'approved', decided_by: gone }), 'decided by a former user');
  assert.equal(R.delegateDecisionText({ status: 'approved', decided_by: null }), 'decided by a delegate');
  assert.equal(R.grantRows([{ delegate: gone, scopes: ['approvals_read'], created_at: '2026-12-01T00:00:00.000Z' }], (t) => t, Date.now()).ended.concat([])[0].who, 'a former user');
  assert.equal(R.personRow({ user: gone, scopes: [] }).name, 'a former user');
});

test('api_key null and absent read alike', () => {
  assert.equal(R.apiKeyText({ agent_run: { id: 'r', api_key: null } }), '');
  assert.equal(R.apiKeyText({ agent_run: { id: 'r' } }), '');
  assert.equal(R.apiKeyText({ agent_run: { api_key: { id: '0123456789', name: 'ci' } } }), 'ci (key 01234567)');
});

test('the delegated history line says who started the run, from the whole view', () => {
  const v = { agent_run: { id: 'r', profile: 'p', mode: 'background' }, started_via: 'capability:echo', parent_task: { id: 't', external_id: 'x' } };
  assert.equal(R.startedByHistoryText(v), 'started by capability echo');
  assert.equal(R.runText({ agent_run: v.agent_run }), 'inside subagent run p (background)');
});

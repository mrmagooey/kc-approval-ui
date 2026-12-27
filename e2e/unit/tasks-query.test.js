'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const Q = require('../../crates/kc-approval-ui/ui/tasks-merge.js').query;

const ID = '0b3f6a52-6f0e-4c3f-9a52-3a6f0e4c3f9a';

test('only the set filters reach the query and limit is fixed at 50', () => {
  assert.equal(Q.build({}), 'limit=50');
  assert.equal(Q.build({ status: '', source: 'capability', capability: '', user: '' }), 'source=capability&limit=50');
  assert.equal(
    Q.build({ status: 'running', source: 'job', capability: 'scanner_2', user: 'al.ice', limit: 500 }),
    'status=running&source=job&capability=scanner_2&user=al.ice&limit=50',
  );
  assert.equal(Q.build({ source: 'any' }), 'limit=50');
  assert.equal(Q.build({ status: 'running' }, 'abc-_9'), 'status=running&limit=50&cursor=abc-_9');
});

test('a value that is not valid is left out of the query', () => {
  assert.equal(Q.build({ status: 'weird', source: 'usage', capability: 'Bad', user: 'svc:x' }), 'limit=50');
  assert.equal(Q.build({}, 'a b'), 'limit=50');
  assert.equal(Q.build({}, 7), 'limit=50');
});

test('a fragment written out parses back to the same filters', () => {
  const p = Q.parseFragment('#tasks?status=running&capability=scanner');
  assert.deepEqual(p, { view: 'list', filters: { status: 'running', source: 'capability', capability: 'scanner', user: '' } });
  assert.equal(Q.toFragment(p.filters), '#tasks?status=running&capability=scanner');
  assert.equal(Q.toFragment(Q.DEFAULT_FILTERS), '#tasks');
  const f = { status: 'timed_out', source: 'any', capability: 'a_b', user: 'bob-1' };
  assert.deepEqual(Q.parseFragment(Q.toFragment(f)).filters, f);
  assert.deepEqual(Q.parseFragment('#tasks').filters, Q.DEFAULT_FILTERS);
  assert.deepEqual(Q.parseFragment('#tasks?source=agent').filters.source, 'agent');
});

test('an unknown key and a hostile value in the fragment are ignored', () => {
  const p = Q.parseFragment('#tasks?evil=1&status=%3Cimg%3E&source=x&capability=A%20B&user=svc%3Aops&limit=999&__proto__=1');
  assert.deepEqual(p, { view: 'list', filters: Q.DEFAULT_FILTERS });
  assert.equal(Q.parseFragment('#tasks?status=running&status=failed').filters.status, 'running');
  assert.equal(Q.parseFragment('#tasks?user=' + 'a'.repeat(129)).filters.user, '');
  assert.equal(Q.toFragment({ status: 'x', user: 'svc:a', capability: '<b>' }), '#tasks');
});

test('a task link takes a UUID only', () => {
  assert.deepEqual(Q.parseFragment('#task=' + ID), { view: 'task', id: ID });
  for (const bad of ['#task=../x', '#task=', '#task=' + ID + 'x', '#task=' + ID.replace(/-/g, ''), '#task=%2e%2e', '#task=<script>']) {
    assert.deepEqual(Q.parseFragment(bad), { view: 'task', id: null }, bad);
  }
});

test('other hashes are not tasks routes', () => {
  for (const h of ['', '#', '#tool=x', '#tasksx', '#tasks/', '#activity', null, undefined, 5]) assert.equal(Q.parseFragment(h), null, String(h));
});

test('the user filter is never valid for a service principal', () => {
  assert.equal(Q.validUser('svc:scanner'), false);
  assert.equal(Q.validUser('alice'), true);
  assert.equal(Q.validUser(''), false);
});

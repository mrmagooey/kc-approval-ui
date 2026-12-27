'use strict';
const test = require('node:test');
const assert = require('node:assert/strict');
const P = require('../../crates/kc-approval-ui/ui/poll-policy.js');

const make = () => P.create({ listMs: 10000, detailMs: 5000, backoffMs: 60000, failures: 3 });

test('the list reads every 10 s and the detail every 5 s', () => {
  const p = make();
  assert.equal(p.interval('list'), 10000);
  assert.equal(p.interval('detail'), 5000);
  assert.equal(p.paused, false);
});

test('three failures in a row back off to 60 s and pause', () => {
  const p = make();
  p.record(false);
  p.record(false);
  assert.equal(p.paused, false);
  assert.equal(p.interval('list'), 10000);
  p.record(false);
  assert.equal(p.paused, true);
  assert.equal(p.interval('list'), 60000);
  assert.equal(p.interval('detail'), 60000);
  p.record(false);
  assert.equal(p.paused, true);
});

test('one success restores the interval and clears paused', () => {
  const p = make();
  for (let i = 0; i < 4; i++) p.record(false);
  p.record(true);
  assert.equal(p.paused, false);
  assert.equal(p.interval('detail'), 5000);
});

test('failures that are not consecutive never back off', () => {
  const p = make();
  for (let i = 0; i < 10; i++) {
    p.record(false);
    p.record(false);
    p.record(true);
  }
  assert.equal(p.paused, false);
});

test('reset clears the count', () => {
  const p = make();
  for (let i = 0; i < 3; i++) p.record(false);
  p.reset();
  assert.equal(p.paused, false);
  assert.equal(p.interval('list'), 10000);
});

test('the defaults are the ones of the page', () => {
  const p = P.create();
  assert.equal(p.interval('list'), 10000);
  assert.equal(p.interval('detail'), 5000);
  for (let i = 0; i < 3; i++) p.record(false);
  assert.equal(p.interval('list'), 60000);
});

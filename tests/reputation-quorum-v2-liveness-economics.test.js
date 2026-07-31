const test = require('node:test');
const assert = require('node:assert/strict');

const WINDOW = 240;
const LAG = 40;

function identityFloor(n) {
  return Math.max(2, Math.ceil(n / 2));
}

function hasQuorum(weights, signers) {
  const signed = signers.reduce((sum, i) => sum + weights[i], 0);
  return signers.length >= identityFloor(weights.length)
    && signed * 2 > weights.reduce((a, b) => a + b, 0);
}

function combinations(n, k, start = 0, prefix = [], out = []) {
  if (prefix.length === k) out.push(prefix.slice());
  for (let i = start; prefix.length < k && i < n; i++) {
    prefix.push(i);
    combinations(n, k, i + 1, prefix, out);
    prefix.pop();
  }
  return out;
}

function rateBps(attended, opportunities = WINDOW) {
  return Math.floor(attended * 10_000 / opportunities);
}

function reliabilityWeight(attended, wasActive = true, staked = true) {
  const rate = rateBps(attended);
  const active = staked && (wasActive ? rate >= 6_000 : rate >= 8_000);
  if (!active) return 0;
  return (rate >= 9_500 ? 3 : rate >= 8_000 ? 2 : 1) + (staked ? 1 : 0);
}

test('equal-reputation even cohorts still require an extra signer', () => {
  for (const n of [4, 6, 8]) {
    const weights = Array(n).fill(4);
    const half = Array.from({ length: n / 2 }, (_, i) => i);
    assert.equal(hasQuorum(weights, half), false, `${n / 2}-of-${n} is exactly half of weight`);
    assert.equal(hasQuorum(weights, [...half, n / 2]), true);
  }
});

test('2-of-4 works only when that pair has unequal reputation dominance', () => {
  assert.equal(hasQuorum([4, 4, 4, 4], [0, 1]), false);
  assert.equal(hasQuorum([4, 4, 2, 2], [0, 1]), true);
  assert.equal(hasQuorum([4, 3, 4, 3], [0, 1]), false);
});

test('3-of-6 partitions cannot finalize at equal weight', () => {
  const weights = [4, 4, 4, 4, 4, 4];
  for (const side of combinations(6, 3)) assert.equal(hasQuorum(weights, side), false);
});

test('two matured sybils can control a four-member low-reputation cohort', () => {
  const weights = [4, 4, 2, 2]; // two 95% identities versus two retained 60% identities
  assert.equal(hasQuorum(weights, [0, 1]), true);
  assert.equal(identityFloor(weights.length), 2);
});

test('batch probation graduation can abruptly remove incumbent quorum', () => {
  const before = [4, 4, 4];
  assert.equal(hasQuorum(before, [0, 1]), true);
  const afterThreeEntrantsGraduate = [4, 4, 4, 4, 4, 4];
  assert.equal(hasQuorum(afterThreeEntrantsGraduate, [0, 1, 2]), false);
});

test('an active clock can be absent for 96 observations before exit', () => {
  assert.equal(rateBps(WINDOW - 96), 6000);
  assert.equal(reliabilityWeight(WINDOW - 96), 2);
  assert.equal(rateBps(WINDOW - 97), 5958);
  assert.equal(reliabilityWeight(WINDOW - 97), 0);
  // The reputation decision sees an absence only after the fixed finalized-history lag.
  assert.equal(LAG + 97, 137);
});

test('weight changes are cliffs at 13, 49, and 97 missed observations', () => {
  assert.equal(reliabilityWeight(228), 4); // 95.00%
  assert.equal(reliabilityWeight(227), 3); // 94.58%
  assert.equal(reliabilityWeight(192), 3); // 80.00%
  assert.equal(reliabilityWeight(191), 2); // 79.58%
  assert.equal(reliabilityWeight(144), 2); // 60.00%
  assert.equal(reliabilityWeight(143), 0); // inactive
});

test('all active members necessarily receive the nominal stake point', () => {
  for (let attended = 144; attended <= WINDOW; attended++) {
    const weight = reliabilityWeight(attended, true, true);
    assert.ok(weight >= 2 && weight <= 4);
  }
  assert.equal(reliabilityWeight(240, true, false), 0);
});

test('shrinking to one active identity creates a protocol recovery deadlock', () => {
  assert.equal(identityFloor(1), 2);
  assert.equal(hasQuorum([4], [0]), false);
  // With no finalized epochs, the rolling opportunity window cannot advance to requalify anyone.
});

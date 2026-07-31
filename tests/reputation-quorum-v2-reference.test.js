const test = require('node:test');
const assert = require('node:assert/strict');

function profile(attended, opportunities, wasActive, staked = true) {
  if (!Number.isSafeInteger(attended) || !Number.isSafeInteger(opportunities)) throw new Error('range');
  if (attended < 0 || opportunities < 0 || attended > opportunities) throw new Error('range');
  const rateBps = opportunities === 0 ? 0 : Math.floor(attended * 10_000 / opportunities);
  const active = staked && opportunities >= 120 && (wasActive ? rateBps >= 6_000 : rateBps >= 8_000);
  if (!active) return { rateBps, active, weight: 0 };
  const reliability = rateBps >= 9_500 ? 3 : rateBps >= 8_000 ? 2 : 1;
  return { rateBps, active, weight: reliability + (staked ? 1 : 0) };
}

function hasQuorum(memberWeights, signerIndexes) {
  const unique = [...new Set(signerIndexes)];
  if (unique.length !== signerIndexes.length) throw new Error('duplicate signer');
  if (unique.some(i => i < 0 || i >= memberWeights.length)) throw new Error('unknown signer');
  const signedWeight = unique.reduce((n, i) => n + memberWeights[i], 0);
  const totalWeight = memberWeights.reduce((a, b) => a + b, 0);
  return unique.length >= 2 && unique.length * 3 >= memberWeights.length * 2 &&
    signedWeight * 3 > totalWeight * 2;
}

test('probation and hysteresis boundaries are exact', () => {
  assert.equal(profile(119, 119, false).active, false);
  assert.deepEqual(profile(96, 120, false), { rateBps: 8000, active: true, weight: 3 });
  assert.equal(profile(95, 120, false).active, false);
  assert.equal(profile(72, 120, true).active, true);
  assert.equal(profile(71, 120, true).active, false);
});

test('weights are bounded and stake cannot buy control', () => {
  assert.equal(profile(120, 120, false).weight, 4);
  assert.equal(profile(114, 120, false).weight, 4);
  assert.equal(profile(96, 120, false).weight, 3);
  assert.equal(profile(72, 120, true).weight, 2);
});

test('identity floors are 2-of-2, 2-of-3, and 3-of-4', () => {
  assert.equal(hasQuorum([4, 1], [0]), false);
  assert.equal(hasQuorum([4, 1], [0, 1]), true);
  assert.equal(hasQuorum([4, 1, 1], [0]), false);
  assert.equal(hasQuorum([4, 1, 1], [0, 1]), true);
  assert.equal(hasQuorum([4, 1, 1, 1], [0, 1]), false);
  assert.equal(hasQuorum([4, 1, 1, 1], [0, 1, 2]), true);
});

test('a high-weight identity minority cannot finalize', () => {
  assert.equal(hasQuorum([4, 1, 1, 1], [0]), false);
  assert.equal(hasQuorum([4, 4, 1, 1], [0, 1]), false);
});

test('duplicate and unknown signers fail safely', () => {
  assert.throws(() => hasQuorum([2, 2, 2], [0, 0, 1]), /duplicate signer/);
  assert.throws(() => hasQuorum([2, 2, 2], [0, 3]), /unknown signer/);
});

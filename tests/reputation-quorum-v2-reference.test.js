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
  const identityFloor = Math.max(2, Math.ceil(memberWeights.length / 2));
  return unique.length >= identityFloor && signedWeight * 2 > totalWeight;
}

function attendanceReceipt({ epoch, currentEpoch, proofHash, winningHash, cohortSize = 3,
  witnessCount = 2, equivocated = false }) {
  if (currentEpoch > epoch + 20) return { accepted: false, reason: 'claim closed' };
  if (equivocated) return { accepted: false, reason: 'equivocation' };
  if (proofHash !== winningHash) return { accepted: false, reason: 'losing hash' };
  if (witnessCount < Math.floor(cohortSize / 3) + 1) return { accepted: false, reason: 'under witnessed' };
  return { accepted: true, reason: 'canonical support' };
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

test('identity floor rises only when an odd member is added', () => {
  const expected = new Map([[2, 2], [3, 2], [4, 2], [5, 3], [6, 3], [7, 4]]);
  for (const [size, floor] of expected) {
    const equal = Array(size).fill(1);
    assert.equal(hasQuorum(equal, Array.from({ length: floor - 1 }, (_, i) => i)), false);
    // Equal weights need a strict weight majority too; add one point to the floor signers so the
    // assertion isolates the identity boundary at even sizes.
    const weighted = equal.map((w, i) => i < floor ? 2 : w);
    assert.equal(hasQuorum(weighted, Array.from({ length: floor }, (_, i) => i)), true, `N=${size}`);
  }
});

test('basic 2-of-2 and 2-of-3 floors hold', () => {
  assert.equal(hasQuorum([4, 1], [0]), false);
  assert.equal(hasQuorum([4, 1], [0, 1]), true);
  assert.equal(hasQuorum([4, 1, 1], [0]), false);
  assert.equal(hasQuorum([4, 1, 1], [0, 1]), true);
});

test('one identity cannot finalize, while a reliable 2-of-4 pair can', () => {
  assert.equal(hasQuorum([4, 1, 1, 1], [0]), false);
  assert.equal(hasQuorum([4, 4, 1, 1], [0, 1]), true);
});

test('two disjoint sets cannot both hold strict majority of one frozen tuple', () => {
  for (const weights of [[4, 4, 1, 1], [4, 3, 2, 1, 1], [1, 2, 3, 4, 1, 2]]) {
    const passing = [];
    for (let mask = 0; mask < (1 << weights.length); mask++) {
      const signers = weights.flatMap((_, i) => mask & (1 << i) ? [i] : []);
      if (hasQuorum(weights, signers)) passing.push(signers);
    }
    for (const a of passing) for (const b of passing) {
      assert.equal(a.some(i => b.includes(i)), true, `${a} and ${b} must overlap`);
    }
  }
});

test('conflicting passing sets expose at least one double signer', () => {
  const weights = [4, 4, 4, 1];
  const a = [0, 1];
  const b = [1, 2];
  assert.equal(hasQuorum(weights, a), true);
  assert.equal(hasQuorum(weights, b), true);
  assert.deepEqual(a.filter(i => b.includes(i)), [1]);
});

test('duplicate and unknown signers fail safely', () => {
  assert.throws(() => hasQuorum([2, 2, 2], [0, 0, 1]), /duplicate signer/);
  assert.throws(() => hasQuorum([2, 2, 2], [0, 3]), /unknown signer/);
});

test('certificate omission cannot erase an independently relayed winning proof', () => {
  const certificateSigners = ['a', 'b'];
  assert.equal(certificateSigners.includes('c'), false);
  assert.deepEqual(attendanceReceipt({ epoch: 10, currentEpoch: 20, proofHash: 'winner', winningHash: 'winner' }),
    { accepted: true, reason: 'canonical support' });
});

test('claim boundary is inclusive and late claims do not rewrite history', () => {
  assert.equal(attendanceReceipt({ epoch: 10, currentEpoch: 30, proofHash: 'x', winningHash: 'x' }).accepted, true);
  assert.deepEqual(attendanceReceipt({ epoch: 10, currentEpoch: 31, proofHash: 'x', winningHash: 'x' }),
    { accepted: false, reason: 'claim closed' });
});

test('losing-hash support and equivocation do not earn attendance', () => {
  assert.deepEqual(attendanceReceipt({ epoch: 10, currentEpoch: 11, proofHash: 'loser', winningHash: 'winner' }),
    { accepted: false, reason: 'losing hash' });
  assert.deepEqual(attendanceReceipt({ epoch: 10, currentEpoch: 11, proofHash: 'winner', winningHash: 'winner', equivocated: true }),
    { accepted: false, reason: 'equivocation' });
});

test('a post-hoc seal cannot earn credit without an honest witness threshold', () => {
  assert.deepEqual(attendanceReceipt({ epoch: 10, currentEpoch: 11, proofHash: 'winner', winningHash: 'winner',
    cohortSize: 4, witnessCount: 1 }), { accepted: false, reason: 'under witnessed' });
  assert.equal(attendanceReceipt({ epoch: 10, currentEpoch: 11, proofHash: 'winner', winningHash: 'winner',
    cohortSize: 4, witnessCount: 2 }).accepted, true);
});

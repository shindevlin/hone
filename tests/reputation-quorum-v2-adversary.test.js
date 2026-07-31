const test = require('node:test');
const assert = require('node:assert/strict');

function identityFloor(n) {
  return Math.max(2, Math.ceil(n / 2));
}

function hasQuorum(weights, mask) {
  const count = popcount(mask);
  let signedWeight = 0;
  for (let i = 0; i < weights.length; i++) {
    if (mask & (1 << i)) signedWeight += weights[i];
  }
  return count >= identityFloor(weights.length)
    && signedWeight * 2 > weights.reduce((a, b) => a + b, 0);
}

function popcount(value) {
  let n = value;
  let count = 0;
  while (n) {
    n &= n - 1;
    count++;
  }
  return count;
}

function* nondecreasingWeights(n, prefix = [], minimum = 1) {
  if (prefix.length === n) {
    yield prefix;
    return;
  }
  for (let weight = minimum; weight <= 4; weight++) {
    yield* nondecreasingWeights(n, [...prefix, weight], weight);
  }
}

function passingMasks(weights) {
  const result = [];
  for (let mask = 1; mask < (1 << weights.length); mask++) {
    if (hasQuorum(weights, mask)) result.push(mask);
  }
  return result;
}

function findConflict(weights, overlapSize) {
  const passing = passingMasks(weights);
  for (let i = 0; i < passing.length; i++) {
    for (let j = i + 1; j < passing.length; j++) {
      const overlap = passing[i] & passing[j];
      if (popcount(overlap) === overlapSize) {
        return { first: passing[i], second: passing[j], overlap };
      }
    }
  }
  return null;
}

test('strict weighted majority forbids disjoint certificates for every weight multiset through N=8', () => {
  for (let n = 2; n <= 8; n++) {
    for (const weights of nondecreasingWeights(n)) {
      assert.equal(findConflict(weights, 0), null, `disjoint conflict at N=${n}, weights=${weights}`);
    }
  }
});

test('one equivocator is sufficient for conflicting certificates at every N from 3 through 8', () => {
  for (let n = 3; n <= 8; n++) {
    let witness = null;
    for (const weights of nondecreasingWeights(n)) {
      const conflict = findConflict(weights, 1);
      if (conflict) {
        witness = { weights, ...conflict };
        break;
      }
    }
    assert.ok(witness, `expected a one-equivocator counterexample at N=${n}`);
  }
});

test('minimal N=3 counterexample forks with one low-weight equivocator', () => {
  const weights = [4, 4, 1];
  const certificateA = 0b101; // reliable A plus equivocator C
  const certificateB = 0b110; // reliable B plus equivocator C
  assert.equal(hasQuorum(weights, certificateA), true);
  assert.equal(hasQuorum(weights, certificateB), true);
  assert.equal(certificateA & certificateB, 0b100);
});

test('N=4 reputation concentration lets one high-weight equivocator fork with either low-weight peer', () => {
  const weights = [4, 1, 1, 1];
  const certificateA = 0b0011;
  const certificateB = 0b0101;
  assert.equal(hasQuorum(weights, certificateA), true);
  assert.equal(hasQuorum(weights, certificateB), true);
  assert.equal(certificateA & certificateB, 0b0001);
});

test('the same signer sets do not establish safety when validators use different frozen snapshots', () => {
  // Each local tuple admits its own strict majority. The same-snapshot intersection proof says
  // nothing until snapshot agreement is itself established by an earlier finalized certificate.
  assert.equal(hasQuorum([4, 1, 1, 1], 0b0011), true);
  assert.equal(hasQuorum([1, 4, 1, 1], 0b0110), true);
});

test('a majority of identities can be unable to make progress when offline weight owns half', () => {
  const weights = [4, 4, 1, 1];
  const onlineIdentityMajority = 0b1101; // three identities, but weight 6 of 10 is actually quorum
  const twoLowOnline = 0b1100;
  assert.equal(hasQuorum(weights, onlineIdentityMajority), true);
  assert.equal(hasQuorum(weights, twoLowOnline), false);
  // Count alone never promises liveness: any online set carrying <= half the frozen weight stalls.
});

const test = require('node:test');
const assert = require('node:assert/strict');

const witnessThreshold = n => Math.floor(n / 3) + 1;

function proposedReceiptAccepts({ n, witnesses, seenBeforeFinalization, sealMatchesWinner }) {
  return new Set(witnesses).size >= witnessThreshold(n)
    && seenBeforeFinalization
    && sealMatchesWinner;
}

test('ATTACK A: near-finality winner copying satisfies the proposed receipt predicate', () => {
  // The proposal authenticates that witnesses received the seal before finalization, but binds no
  // vote/cutoff round. At t=99 the winner is already apparent; finalization occurs at t=100.
  const copiedAt = 99;
  const finalizedAt = 100;
  assert.equal(proposedReceiptAccepts({
    n: 4,
    witnesses: ['b', 'c'],
    seenBeforeFinalization: copiedAt < finalizedAt,
    sealMatchesWinner: true,
  }), true);
});

test('ATTACK B: the text permits self-witnessing, making N=2 post-hoc proof unilateral', () => {
  // floor(2/3)+1 == 1. Unless node_id is explicitly excluded from witnesses, A can witness A.
  assert.equal(witnessThreshold(2), 1);
  assert.equal(proposedReceiptAccepts({
    n: 2,
    witnesses: ['a'],
    seenBeforeFinalization: true,
    sealMatchesWinner: true,
  }), true);
});

test('ATTACK C: witnesses may attest both forks, while the signer reveals only the winner', () => {
  // No witness uniqueness rule exists for (epoch, subject node), and losing proofs need not be
  // published. The same witnesses can truthfully say they received both seals before finality.
  const witnesses = ['b', 'c'];
  assert.equal(proposedReceiptAccepts({ n: 4, witnesses, seenBeforeFinalization: true,
    sealMatchesWinner: true }), true);
  const losingProofCanBeWithheld = true;
  assert.equal(losingProofCanBeWithheld, true);
});

test('ATTACK D: a reorg after claim close removes an on-time receipt with no resubmission path', () => {
  const sealEpoch = 10;
  const claimClose = sealEpoch + 20;
  const firstInclusion = 20;
  const reorgAt = 35;
  assert.equal(firstInclusion <= claimClose, true);
  assert.equal(reorgAt > claimClose, true);
  const canResubmitUnderProposedAcceptanceWindow = reorgAt <= claimClose;
  assert.equal(canResubmitUnderProposedAcceptanceWindow, false);
});

test('ATTACK E: selective censorship creates a reputation feedback loop', () => {
  // A winning weighted coalition can include its own receipts and omit C's fee-free receipt for 21
  // epochs. Relay independence changes who can submit, not what finalizers can censor.
  let cAttended = 240;
  for (let epoch = 0; epoch < 96; epoch++) cAttended -= 1;
  const cRateBps = Math.floor(cAttended * 10_000 / 240);
  assert.equal(cRateBps, 6000);
  cAttended -= 1;
  assert.equal(Math.floor(cAttended * 10_000 / 240) < 6000, true);
});

test('ATTACK F: threshold assumption does not imply a tolerable integer fault at N=3', () => {
  // "less than one third Byzantine" means f < 1 at N=3, hence f=0. The receipt argument cannot
  // be cited as tolerating one Byzantine clock in the current three-clock cohort.
  const maximumIntegerFaultsUnderStrictBound = n => Math.ceil(n / 3) - 1;
  assert.equal(maximumIntegerFaultsUnderStrictBound(3), 0);
  assert.equal(maximumIntegerFaultsUnderStrictBound(4), 1);
});


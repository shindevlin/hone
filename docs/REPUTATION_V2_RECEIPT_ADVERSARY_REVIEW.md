# Reputation v2 receipt adversary review

Status: proposal review only. No implementation was deployed or run against chain state.

## Executive result

`ParticipationProofV2` is not ready to gate reputation. Its signatures authenticate messages, but
the current fields cannot distinguish useful pre-decision participation from strategic
winner-copying immediately before finalization. Five additional protocol gaps permit unilateral
self-witnessing at `N=2`, hidden equivocation, irreversible credit loss after a claim-window reorg,
selective-censorship feedback, and ambiguous key-rotation verification.

The independently relayable receipt idea is still useful if it is changed into a round-bound vote
receipt with explicit witness duties and canonical inclusion/recovery rules.

## Minimal attack traces

### Critical — A: late winner copying earns attendance

1. A stays offline or withholds its vote during the epoch.
2. B and C circulate a candidate that is visibly about to finalize.
3. Immediately before finalization, A signs that candidate.
4. The required witnesses receive A's seal and sign truthfully before finalization.
5. A submits the winning-hash proof and earns the same attendance bit as B and C.

No signature is forged and no stated predicate fails. “Before finalization” is not a consensus
deadline and can be arbitrarily close to the result. This lets a clock free-ride while maintaining
maximum reliability weight.

Required change: bind the subject signature and every witness receipt to a frozen proposal/view or
vote round with a deterministic cutoff committed in finalized history. A receipt after that cutoff
must not earn attendance even if it precedes finalization.

### High — B: self-witness ambiguity is unilateral at N=2

At `N=2`, `floor(N/3)+1` is one witness. The proposal never says the subject `node_id` cannot also
be a witness. A can therefore sign and witness its own late seal.

Required change: witnesses must be distinct from the subject and from each other. Define behavior
when the cohort is too small to supply the threshold. Do not silently weaken the threshold.

### High — C: hidden equivocation survives winner-only publication

1. A signs candidates X and Y before finalization.
2. Honest B and C can witness both truthfully because witnessing currently means only “received.”
3. After X wins, A publishes only the X proof and receives attendance.
4. The Y proof is withheld; the chain has no objective equivocation evidence unless a witness
   volunteers it.

Required change: an honest witness must sign at most one subject seal per `(epoch, cohort_hash,
node_id, vote_round)`, and a second request must produce/gossip mandatory equivocation evidence.
Witness equivocation itself needs a defined evidence and penalty path. Losing proofs that reveal
double-signing cannot merely be discarded.

### High — D: the 20-epoch stability interval does not protect reorged claims

A proof included on time can be removed by a branch replacement after `e+20` but before `e+40`.
The text then forbids resubmission because acceptance closed, so the supposedly stable input loses
credit due only to branch timing.

Required change: either claims become irrevocably finalized before claim close, or canonical state
must retain a commitment to timely first inclusion and permit deterministic re-inclusion through
the stability deadline. Precisely define whether “finalized history” can reorg; if it cannot, the
depth-40 reorg gate should operate on pre-finalized history and use different terminology.

### High — E: censorship causes compounding authority capture

Independent relay prevents one certificate producer from omitting credit, but it cannot force a
weighted finalizing coalition to include the receipt. A coalition may include its own receipts and
censor a target for 21 epochs. Continued censorship lowers the target below 60%, removes it from
the active denominator, and increases the censoring coalition's relative authority. The attack is
especially cheap during a partition.

Required change: do not use absence of an included receipt as negative reputation unless the chain
also commits to an objective availability/inclusion mechanism. Candidate options for review are a
deterministic receipt accumulator in every certificate, threshold-signed receipt availability
roots, or delayed non-attendance challenges with inclusion proofs. “Visible censorship” is not a
safety control.

### Medium — F: the stated Byzantine bound tolerates zero faults at N=3

The proof says the threshold contains an honest witness under “less than one-third Byzantine.” For
the present `N=3` cohort, the strict integer bound is `f=0`, not one faulty clock. Any documentation
or gate claiming one-fault resistance at N=3 would be incorrect.

### Medium — G: key rotation is underspecified

Validation refers to the epoch's cohort-bound key, while rotation “starts probation unless” a
future continuity entry exists. The proposal does not define whether delayed claims use the old
archived key, how old-key proofs are handled after compromise/revocation, or whether a rotation can
invalidate pending receipts. A verifier choosing current rather than historical key state will
diverge.

Required change: the cohort snapshot must contain the full verification key (not only a
fingerprint), delayed proofs must always validate against that immutable epoch key, and rotation,
revocation, compromise, and pending-proof semantics must be explicit. Never fetch a mutable current
key while validating historical evidence.

## Other required specification locks

- Define exactly when finalization occurs relative to witness signing; wall time is forbidden.
- Domain-bind witness signatures to network/chain ID and protocol version as well as all listed
  fields.
- Define maximum proof size, witness ordering, duplicate handling, and signature algorithm/version.
- Define proposer omission and partition recovery without making absence equal guilt.
- Preserve losing proofs when they are equivocation evidence; only non-conflicting losing support
  should be diagnostically discardable.
- State whether a witness is permitted to witness its own seal (recommendation: no).

## Gate additions

The executable reference traces are in `tests/reputation-v2-receipt-adversary.test.js`. A future
implementation gate should invert attacks A–E: each trace must be rejected or must leave the
target's reputation unchanged. It must also test key rotation across the claim boundary, a receipt
included then reorged at depths 21–40, a partitioned honest minority, and witness double-sign
evidence publication.

## Decision

Keep v2 in proposal/observation-only status. Do not activate reputation-derived eligibility or
weight until the receipt is round-bound and censorship/reorg semantics have an executable,
deterministic design accepted by Shin and the consensus gate.

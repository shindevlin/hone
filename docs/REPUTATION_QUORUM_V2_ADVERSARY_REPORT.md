# Reputation quorum v2 — logical adversary report

Status: **proposal review only; not activated, not shipped.** No live node, state, cohort, or key was
used. The executable search covers every nondecreasing weight assignment in `1..=4`, every signer
subset, and every pair of passing certificates for cohort sizes 2 through 8.

## Executive result

The rule

```text
signers >= max(2, ceil(N/2))
signed_weight * 2 > total_weight
```

has **accountable safety**, not ordinary consensus safety. Two conflicting certificates using the
same frozen tuple cannot be disjoint, so at least one double-signer is always identifiable. They can
nevertheless both exist, propagate to different honest nodes, and cause conflicting finalization.
For every cohort size from 3 through 8, exhaustive search finds a conflict whose intersection is a
single equivocator. Detecting or later slashing that member does not undo an externally observed
finalization.

## Findings

### Critical — one Byzantine clock can create two valid finalizations

Minimal three-clock example, with weights `[4, 4, 1]`:

```text
certificate A = {clock 0, clock 2} = weight 5 of 9, two identities
certificate B = {clock 1, clock 2} = weight 5 of 9, two identities
intersection  = {clock 2}
```

Clock 2 equivocates while clocks 0 and 1 each sign only one candidate. Both certificates satisfy
the proposed rule. The four-clock reputation-specific example is weights `[4, 1, 1, 1]`: the
weight-4 member can finalize one conflict with either weight-1 member. Thus bounded reputation does
not merely select the more reliable half; compromise of one high-weight identity can supply the
entire overlap for conflicting quorums.

This is not repaired by “reject the second certificate.” In an asynchronous partition, two honest
receivers can each see a different certificate first. A deterministic fork-choice rule may later
converge them, but then the first certificate was not final. The protocol must choose and document
one of these semantics:

1. certificates are final, requiring an honest-intersection fault assumption strong enough that
   two certificates cannot form; or
2. certificates are fork-choice votes with accountable rollback, requiring explicit confirmation
   depth and no external finality claim before convergence.

### High — the safety assumption is weight corruption, not identity corruption

Strict weighted majority is safe against conflicting certificates only while Byzantine signers
cannot occupy the complete intersection of two passing sets. The current rule does not state a
bound that guarantees this. “Less than one-third Byzantine identities” is insufficient because one
identity may have weight 4 and because even the equal-weight 2-of-3 case has a one-member
intersection.

Slashing supplies accountability and deterrence, not prevention. It helps only if equivocation
evidence reaches canonical history and the value at risk exceeds the benefit of creating the fork.

### High — snapshot agreement is a prerequisite, not a consequence

The disjoint-majority proof applies only to the exact same `(epoch, snapshot_hash)`. If honest nodes
derive or accept different cohort snapshots, each can form a locally valid certificate and the
intersection theorem is irrelevant. The snapshot for epoch `E` therefore needs to be committed by
an already agreed parent finalized artifact, and validators must refuse to sign when that parent
commitment is absent or differs. Merely including `snapshot_hash` in the candidate certificate
detects divergence but does not resolve it.

### Medium — reputation creates asymmetric capture and liveness failure modes

An offline or adversarial high-weight minority can hold at least half the frozen weight and stall an
identity majority. Conversely, a high-weight Byzantine member needs only low-weight partners to
form certificates. This is the intended cost of using reputation for even-cohort liveness, but it
must be treated as a security trade, not extra safety.

Attendance censorship can reinforce this concentration: suppressing an honest member's claim for
the full claim window lowers future eligibility and weight. Independent relaying makes censorship
harder and observable, but does not make it impossible. Activation gates should model repeated
targeted censorship and recovery, not only random packet loss.

### Medium — equivocation visibility is assumed across partitions

The attendance rule denies credit for equivocation only after both proofs are known. A Byzantine
signer can show each branch a different proof and censor the losing proof locally. Witnesses prove
pre-finality receipt; they do not prove global uniqueness. Double-sign evidence must remain valid
across reorgs, be relayable without fees/account authorization, and be retained longer than the
maximum fork/evidence horizon.

## Properties that did hold

- No two disjoint signer sets can both carry strict majority of one frozen positive-weight tuple.
- A lone identity never passes because the count floor is at least two.
- The odd-step identity floor behaves as specified; the defect is not the even-size arithmetic.
- Weight bounds limit concentration but do not guarantee honest quorum intersection.

## Required decisions before implementation

1. Define whether a certificate means irreversible finality or only accountable fork-choice.
2. State the adversary bound in both identities and frozen weight.
3. If irreversible safety is required, add a locking/round protocol with a proof that conflicting
   commits require violation of the chosen fault bound; changing the threshold alone is not enough
   to give 3 nodes one-fault Byzantine safety.
4. Parent-commit the next epoch's complete snapshot and make missing/mismatched commitments fail
   closed before signing.
5. Specify deterministic conflict handling, client confirmation semantics, evidence retention, and
   recovery after a high-weight member is slashed.
6. Gate targeted attendance censorship, asymmetric partitions, delayed equivocation evidence, and
   compromise of the highest-weight member.

Recommendation: keep the odd-step threshold as a liveness policy only if desired, but remove any
claim that strict weighted-majority overlap by itself establishes safety. Do not activate until the
finality semantics and fault assumption above are explicitly chosen and tested.

# Evidence Dispute V1

Status: pure `hone-types` proposal, default OFF. No ledger entries, storage,
API, settlement, reputation, rewards, or activation are included.

## Consensus boundary

Validators verify objective mechanics: the case/action/evidence hashes, declared
roles and conflicts, eligibility snapshot, deterministic sampling, commit/reveal
matching, deadlines, participation count, tally, appeal continuity, and replay
markers. A ballot remains a reviewer's subjective input. Validators never inspect
an artifact, trade, inference answer, or sensor reading to reproduce that opinion.

This permits Freeport, Wiiv, inference, and sensor-vouch disputes to share one
mechanism without making subjective quality a consensus calculation.

## Flow

1. A case binds its application domain, parties, action, evidence root,
   eligibility snapshot epoch/root, and an already-committed chain beacon.
2. Reviewers are hash-ranked from the frozen eligibility set. Parties and anyone
   declaring a conflict with either party are excluded.
3. Selected reviewers commit salted ballots before the commit deadline.
4. Reveals are accepted only in the reveal window and must match the case, round,
   reviewer, choice, and salt commitment.
5. Participation quorum uses `(members + 1) / 2`: 3→2, 4→2, 5→3, 6→3.
   Even panel sizes are not rounded up.
6. A strict claimant/respondent majority produces that reviewer outcome. A tie or
   insufficient participation is explicitly non-final; validators invent no winner.
7. A bounded appeal preserves the exact case/action and advances one round with a
   new snapshot/beacon/deadlines.
8. The final outcome and consumed marker are returned as one atomic mutation plan.

## Unresolved policy constants

All `PROPOSED_*` values are placeholders requiring Shin and gate review:

- panel size: 5;
- commit, reveal, and appeal windows: 100 epochs each;
- maximum appeal rounds: 1;
- eligibility requirements per application and reputation snapshot semantics;
- chain beacon source and required finality depth;
- conflict declaration timing, penalties for omission, and privacy model;
- abstention treatment beyond participation counting;
- deposits, reviewer payment, slashing, and appeal cost;
- what application action follows each final reviewer outcome;
- retention/pruning of commitments, reveals, and replay indexes;
- whether a tie/no-quorum automatically opens another round or waits for appeal.

## Tests

Adversary tests cover even-member quorum, tie/no-quorum non-finality,
deterministic sampling, party/conflict exclusion, mutated reveal, reveal without
matching commitment, duplicate/equivocating reveal, late reveal, appeal mutation,
atomic outcome replay, and exhaustive salt mutation of ballot commitments.

Nothing in this proposal authorizes deployment or activation.

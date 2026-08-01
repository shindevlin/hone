# Reputation V1 deterministic primitives

Status: pure design and types only; default OFF; no ledger, storage, API,
reward, fork-choice, finality, or live-state integration.

## Boundary

Reputation summarizes outcomes that consensus already knows. It never lets a
validator grade quality, invent a score delta, or turn a subjective opinion into
a chain fact. A valid event binds chain ID, application domain, subject, actor,
conflict ID, evidence digest, outcome digest, objective outcome class, snapshot
epoch, and event epoch.

The same primitive can isolate scores for quorum participation, inference
reviewing, sensor vouches, Freeport, and Wiiv. Domains do not leak into one
another. Self-vouching is structurally rejected. Exact events cannot replay, and
an actor publishing different outcomes for the same domain/conflict is rejected
as equivocation.

## Quorum invariant

Reputation does not change the signer threshold. The proposed helper is:

`threshold(n) = (n + 1) / 2` using integer division.

Thus 3→2, 4→2, 5→3, and 6→3. The number rises only on odd membership counts;
reputation can later rank or select eligible participants but cannot authorize a
smaller or larger signer count.

## Determinism

Scores use bounded `i32` arithmetic. Events select a protocol mapping from
domain/outcome to delta; events carry no delta. Decay is epoch-based integer
movement toward the bootstrap score. No wall clock, floating point, local
measurement, model output, or validator judgment is consulted. A snapshot epoch
regression fails closed.

## Unresolved policy constants

The exported `PROPOSED_*` values are testable placeholders, not decisions:

- minimum and maximum score: -10,000 / 10,000;
- bootstrap score: 0;
- decay period: 10,000 epochs;
- decay ratio per period: 99/100;
- provisional outcome deltas: success +10, failure -20, evidence upheld +5,
  evidence rejected -10 for every domain;
- which exact ledger outcomes qualify in each application;
- whether score affects eligibility, ordering, economic collateral, or only UI;
- retention/pruning rules for event and conflict replay indexes;
- governance authority and activation epoch for changing policy tables.

These require Shin and gate review before runtime design. In particular, Wiiv and
Freeport subjective buyer/reviewer decisions may be recorded as outcomes, but
consensus can only score deterministic conduct around that recorded outcome
(participation, agreement with a finalized outcome, proven fraud), never aesthetics
or product quality itself.

## Adversary coverage

Tests cover field binding, anti-self-vouch, exact replay, conflict equivocation,
snapshot rollback, missing deterministic mappings, bounded saturation, long
adversarial event sequences, deterministic monotonic decay, and the even-member
quorum invariant at minimum and maximum reputation.

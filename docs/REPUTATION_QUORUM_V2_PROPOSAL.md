# Reputation quorum v2 proposal

Status: **proposal only; not wired, not activated, not shipped.** This is a consensus design for
Shin and the gate to accept or reject. The existing v1 branch remains non-activatable because its
attendance input is local to each process.

## Recommendation

Reputation should decide who is in the active clock committee and give reliable clocks meaningful
but bounded influence. A certificate is valid only when it has strictly more than half of active
weight **and** a signer-count floor of `max(2, ceil(N/2))`. The count floor increases only when an
odd member is added, so an even cohort does not become strictly harder merely because it gained one
device. No single old, wealthy, or unusually reliable machine can become consensus by itself.

The protocol must first make attendance a fact in finalized history. A delayed local gossip record,
a local database cursor, wall time, or “the seals I happened to see” is not reputation evidence.

## 1. Finalized attendance artifact

Add `EpochSealCertificateV2` to the canonical finalized epoch payload:

```text
version                  u8 = 2
epoch                    u64
parent_finalize_hash     [u8; 32]
cohort_hash              [u8; 32]
winning_seal_hash        [u8; 32]
signers                  sorted unique vector<node_id>
signatures_root          [u8; 32]
certificate_hash         SHA256(canonical fields above)
```

`cohort_hash` commits to the sorted `EpochCohortSnapshotV2` that governed this epoch. Every signer
must be in that snapshot and must have a valid, epoch-bound signature for `winning_seal_hash`.
`signatures_root` commits to the sorted `(node_id, signature)` leaves. The full signatures remain
available as certificate proof material; consensus state stores their root and signer vector.

The certificate is part of the finalized epoch hash and fork-choice input. There may be several
valid certificates while a fork is unresolved; consensus reads only the certificate on canonical
finalized history. Its signer set proves that finalization had quorum, but it is **not** the complete
attendance record: allowing one certificate producer to choose all attendance credits would let it
erase an honest clock by repeatedly omitting that clock's otherwise-valid signature.

Canonical encoding is insertion ordered exactly as listed above. Node IDs and signers are bytewise
ascending, unique, and length prefixed. Unknown fields or versions are rejected.

### 1.1 Independently claimable participation receipts

Every clock seal is also an independently relayable `ParticipationProofV2`:

```text
domain                   "HONE/PARTICIPATION/V2"
epoch                    u64
cohort_hash              [u8; 32]
seal_hash                [u8; 32]
node_id                  bytes
node_signature           bytes
witness_receipts         sorted vector<(witness_node_id, witness_signature)>
```

The signer, any peer, or any later relayer may submit the proof without an account key or fee. It is
accepted from epoch `e` through `e + 20` inclusive. Validation requires the epoch's frozen cohort,
the node's cohort-bound public key, and a valid domain-separated signature. It also requires at
least `floor(active_cohort_size / 3) + 1` unique active-cohort witnesses. Each witness signature is
over `HONE/PARTICIPATION-WITNESS/V2 || epoch || cohort_hash || seal_hash || node_id ||
SHA256(node_signature)` and asserts that the witness received the seal before finalization. Under
the less-than-one-third Byzantine assumption, the threshold contains at least one honest witness,
so a signer cannot create a winning-hash seal only after learning the result and backdate it.
Receipt application is idempotent under `(epoch, node_id)` and stores a canonical
`ParticipationReceiptV2` only when `seal_hash` equals the winning hash in the canonical
`EpochSealCertificateV2` for that epoch.
Proofs received before finalization remain pending until the winner is known; they are discarded at
claim close if they name a losing hash.

The receipt, not certificate inclusion and not local gossip observation, is the attendance bit. A
certificate producer may omit a signature from its quorum certificate, but cannot prevent the
signer or another peer from claiming it during the next 20 epochs. Preventing credit now requires
sustained chain-wide transaction censorship, which is visible and belongs to the consensus threat
model rather than the discretion of one producer.

Attendance measures **pre-finality support for the canonical winning seal**. The signed proof and
its witness threshold demonstrate that the seal circulated before finality; a post-finality “I was
online” signature cannot earn credit. Honest witnesses never sign witness receipts after finality.
A valid signature for a losing hash proves activity but not canonical participation and earns no
attendance credit. Signing both winning and losing hashes remains equivocation: it does not earn
credit and follows the existing double-sign evidence path. These distinctions stop reputation from
rewarding late copying or conflicting votes.

Receipts accepted during `[e, e + 20]` must themselves be in canonical finalized history by
`e + 40` before they are an input. The 20-epoch claim interval plus 20-epoch stability interval is
why the reputation window closes 40 epochs behind the decision. Late proofs are retained only as
non-consensus diagnostics and never change an old reputation snapshot.

## 2. Epoch snapshot tuple

The complete decision input for epoch `E` is one immutable tuple:

```text
EpochCohortSnapshotV2 {
  version: 2,
  decision_epoch: E,
  source_epoch: E - 1,
  observation_cutoff: E - 41,
  window_first: E - 280,
  window_last: E - 41,
  members: sorted [(node_id, public_key_fingerprint, stake_hunits,
                    opportunities, attended, status, weight)],
  snapshot_hash: SHA256(canonical preceding fields)
}
```

The snapshot is derived solely from canonical finalized history through `source_epoch`; it is never
paired with a mutable current validator set. Registration, stake, slashing, key binding, status,
and weight are all frozen in this tuple for both seal quorum and reward-proposal quorum at `E`.
Restart reconstructs the same tuple from history and verifies `snapshot_hash`.

The exact closed attendance window is 240 epochs with a 40-finalized-epoch lag:

```text
[E - 280, E - 41] inclusive
```

An opportunity exists only when the device appears in that historical epoch's finalized registered
cohort. Attendance exists only when a canonical `ParticipationReceiptV2` records its timely proof
for the epoch's winning hash. At decision `E`, the newest observation (`E - 41`) had claims accepted
through `E - 21` and twenty further epochs to become stable by `E - 1`. Missing or pruned source data
is an error; it never means absence and never triggers a flat fallback.

## 3. Eligibility, recovery, and integer weight

All arithmetic is unsigned integer arithmetic with checked intermediates.

```text
rate_bps = floor(attended * 10_000 / opportunities)

probation: opportunities < 120
enter active: opportunities >= 120 and rate_bps >= 8_000
remain active: previously active and rate_bps >= 6_000
inactive: otherwise

reliability_points:
  6_000..7_999  -> 1
  8_000..9_499  -> 2
  9_500..10_000 -> 3

stake_points = min(1, floor(stake_hunits / clock_min_stake_hunits))
weight = reliability_points + stake_points       # active range 1..4
```

“Previously active” comes from the canonical snapshot for `E-1`, not local memory. A slashed or
under-minimum-stake device is immediately inactive regardless of history. Stake adds at most one
point: capital cannot buy control. Hardware identity may deter casual duplication but is not a
consensus trust root and adds no weight.

A new device signs during probation but is outside the denominator, so it cannot stall the chain.
At 120 opportunities it can enter. An offline active device exits after its lagged 240-epoch rate
falls below 60%. A returning inactive device must rebuild to 80%, preventing threshold flapping.
History is device-key-bound; changing the consensus public key starts probation unless a separately
gated rotation entry proves continuity with both old and new keys.

## 4. Quorum safety rules

For the frozen active members in epoch `E`, a candidate certificate must satisfy every condition:

```text
identity_floor = max(2, ceil(active_member_count / 2))
unique_signers >= identity_floor
signed_weight * 2 > total_active_weight
```

The identity floors are `2→2, 3→2, 4→2, 5→3, 6→3, 7→4`: the floor increases only at odd cohort
sizes. No device exceeds weight 4. A reliable 2-of-4 pair can finalize if and only if it owns a
strict majority of the frozen weight, which is the intended reputation effect; one identity never
can.

**Why two disjoint winners are impossible.** Let frozen total active weight be `T`. If disjoint
signer sets `A` and `B` both passed, then `w(A) > T/2` and `w(B) > T/2`, so
`w(A) + w(B) > T`. But disjoint subsets of the same frozen tuple have combined weight at most `T`,
a contradiction. This proof requires the exact same epoch snapshot hash on both certificates.

Two conflicting winning sets can overlap. In that case every identity in the intersection signed
conflicting hashes for the same `(epoch, snapshot_hash)` and supplies objective double-sign
evidence. Bounded weights and the count floor limit concentration, but they do not make equivocation
impossible; the existing evidence/slashing path must reject the second certificate or resolve the
fork and punish the overlap. The gate must construct this case rather than claiming weighted
majority alone prevents it.

Weighted quorum never falls back to flat quorum once enforcement begins. If no valid snapshot is
available, the node stops voting and reports the missing public artifact. Bootstrap isolation is not
part of v2 enforcement and must be separately removed or explicitly bounded before activation.

Use the same frozen tuple and thresholds for epoch seals and reward finalization. Mixing weighted
seals with flat reward finalization, or historical weights with the latest cohort, is invalid.

## 5. Replay, reorganization, and pruning

- Duplicate signer IDs, signatures, certificates, participation proofs, receipts, and snapshot
  members are rejected or idempotently resolve to the same canonical receipt as specified above.
- A node may sign only one seal hash per epoch; conflicting proofs follow the existing double-sign
  process. Certificate replay under another epoch or parent fails the signed domain.
- Reputation state is a pure cache. Reorg removes snapshots/certificates above the common finalized
  ancestor and deterministically replays the selected canonical branch.
- Certificates, participation receipts, and cohort snapshots required by the largest supported
  window plus claim and reorg margin are retained for at least 400 finalized epochs. Pruning is
  permitted only below a checkpoint that commits their accumulator root and from which snapshot
  reconstruction is proven.
- Importing a checkpoint verifies the last 280 source epochs and the next pending snapshot before
  the node votes.

## 6. Feature gate and migration

Two timelocked on-chain epochs are required:

```text
reputation_v2_observe_epoch
reputation_v2_enforce_epoch >= observe_epoch + 320
```

Before `observe_epoch`, feature-off behavior is exact: no v2 state keys, cache files, alternative
hash inputs, or decision changes. Diagnostics derive read-only output in memory.

From observation through enforcement, the network finalizes v2 artifacts but continues the legacy
decision rule. This fills the full 280-epoch source horizon and leaves 40 epochs for cross-machine
comparison. Enforcement is valid only if every enforcement member has acknowledged the same
activation tuple on-chain. A missing acknowledgment postpones activation through another timelocked
parameter entry; software must not improvise a local postponement.

At enforcement, the first v2 active set is the legacy registered cohort filtered by the completed
v2 window. Require at least three active identities for the normal network. If fewer remain, abort
activation while legacy rules still govern. There is no automatic downgrade after enforcement.

## 7. Adversarial tests and gate

Unit/property tests:

1. canonical encoding is byte-identical across insertion orders and rejects duplicates;
2. exact window endpoints and opportunity denominator;
3. a signer omitted from the quorum certificate earns credit through an independently relayed
   winning-hash proof with `floor(N/3)+1` witnesses; duplicate relays are idempotent;
4. proofs at `e + 20` count, proofs at `e + 21` do not, and no proof affects a snapshot before its
   stability interval closes;
5. losing-hash, under-witnessed, and post-finality signatures earn no credit; equivocation follows
   the evidence path;
6. probation, 80% entry, 60% retention, recovery, key rotation, and slashing;
7. checked integer math at maximum values on x86_64 and aarch64;
8. no two disjoint certificates can both hold a strict majority of the same frozen total weight;
9. identity floors are exactly `2,2,2,3,3,4` for cohort sizes 2 through 7, and a 2-of-4 reliable
   pair may finalize while one identity may not;
10. conflicting passing certificates must overlap, and the overlap produces double-sign evidence;
11. epoch `E` remains unchanged after current registration/stake changes;
12. restart/replay and a depth-40 reorg reproduce byte-identical snapshots;
13. feature-off produces zero writes and a byte-identical legacy state export;
14. missing/pruned artifacts fail closed without flat fallback.

Disposable multi-node gate:

- Independently feed identical finalized input to x86_64 and aarch64 nodes; export canonical
  certificates and snapshots and compare bytes offline.
- Inject delay, reordering, duplicate seals, a seal after finalization, process restart, and a
  40-epoch branch replacement. Local arrival order must not affect exports.
- Hold one active clock offline until it exits, restore it through recovery, and verify the exact
  lagged transition epochs.
- Attempt certificate withholding by each proposer in turn; confirm one omission cannot eject a
  device because another peer relays its proof. Then censor that proof cohort-wide for the entire
  claim window and record the explicit, observable failure mode and raw attendance deltas.
- Run observation for at least 320 finalized epochs before any enforcement exercise.
- Preserve raw counters and hashes; the gate and Shin make the verdict.

## 8. Tradeoffs and explicit decisions

This design lets reputation improve liveness without dropping the two-identity minimum. The
active-set filter keeps a flaky registered device from stalling forever, and strict weighted
majority lets a reliable half of an even cohort proceed. Compared with a two-thirds identity rule,
this deliberately grants reputation more authority. Its safety rests on a frozen total-weight tuple,
the impossibility of two disjoint strict-weight majorities, and double-sign evidence when conflicting
majorities overlap.

The main costs are a larger finalized certificate, independently relayable proof traffic, a
40-epoch response lag, 120-epoch probation, and protocol work to bind signer evidence into canonical
history. Those costs are preferable to making consensus depend on local gossip timing or one
certificate producer's signer selection. Reputation should first influence committee eligibility
and modest vote weight; clock rewards should remain small and should not multiply by stake or weight
until separately designed and gated.

Decisions needed before implementation:

1. Accept `max(2, ceil(N/2))` identities plus strict majority of frozen active weight.
2. Accept 240/40/120 windows and 80%/60% hysteresis thresholds.
3. Choose the exact certificate/participation-proof encoding, claim capacity, and maximum cohort
   size.
4. Decide whether legacy bootstrap isolation must be removed at enforcement.
5. Decide whether dual-key clock rotation preserves history.

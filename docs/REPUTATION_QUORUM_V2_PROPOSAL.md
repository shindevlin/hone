# Reputation quorum v2 proposal

Status: **proposal only; not wired, not activated, not shipped.** This is a consensus design for
Shin and the gate to accept or reject. The existing v1 branch remains non-activatable because its
attendance input is local to each process.

## Recommendation

Reputation should decide who is in the active clock committee and give reliable clocks modestly
more influence, but it must not replace an ordinary supermajority. A certificate is valid only when
it has both more than two thirds of active weight **and** at least two thirds of active clock
identities. This makes reputation useful without letting one old, wealthy, or unusually reliable
machine become consensus by itself.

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
valid certificates while a fork is unresolved; reputation reads only the certificate on canonical
finalized history after the stability lag below. The credited set is therefore the exact signer set
of the canonical certificate, not a union of locally observed seals.

Canonical encoding is insertion ordered exactly as listed above. Node IDs and signers are bytewise
ascending, unique, and length prefixed. Unknown fields or versions are rejected.

This artifact deliberately measures timely participation, not merely registration. A producer can
omit a signer, so reputation changes slowly over a 240-epoch window and no one certificate can cause
ejection. The adversarial gate must test sustained omission attempts.

## 2. Epoch snapshot tuple

The complete decision input for epoch `E` is one immutable tuple:

```text
EpochCohortSnapshotV2 {
  version: 2,
  decision_epoch: E,
  source_epoch: E - 41,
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
cohort. Attendance exists only when it appears in that epoch's canonical certificate. Missing or
pruned source data is an error; it never means absence and never triggers a flat fallback.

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
unique_signers >= 2
unique_signers * 3 >= active_member_count * 2
signed_weight * 3 > total_active_weight * 2
```

The identity condition is an inclusive two-thirds threshold; the weight condition is strictly more
than two thirds. A 2-clock cohort needs 2, a 3-clock cohort needs 2, and a 4-clock cohort needs 3.
No device exceeds weight 4, and identity quorum prevents a high-weight minority from finalizing.

Weighted quorum never falls back to flat quorum once enforcement begins. If no valid snapshot is
available, the node stops voting and reports the missing public artifact. Bootstrap isolation is not
part of v2 enforcement and must be separately removed or explicitly bounded before activation.

Use the same frozen tuple and thresholds for epoch seals and reward finalization. Mixing weighted
seals with flat reward finalization, or historical weights with the latest cohort, is invalid.

## 5. Replay, reorganization, and pruning

- Duplicate signer IDs, signatures, certificates, and snapshot members are rejected.
- A node may sign only one seal hash per epoch; conflicting proofs follow the existing double-sign
  process. Certificate replay under another epoch or parent fails the signed domain.
- Reputation state is a pure cache. Reorg removes snapshots/certificates above the common finalized
  ancestor and deterministically replays the selected canonical branch.
- Certificates and cohort snapshots required by the largest supported window plus reorg margin are
  retained for at least 400 finalized epochs. Pruning is permitted only below a checkpoint that
  commits their accumulator root and from which snapshot reconstruction is proven.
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
3. probation, 80% entry, 60% retention, recovery, key rotation, and slashing;
4. checked integer math at maximum values on x86_64 and aarch64;
5. no disjoint certificates can both satisfy the identity supermajority;
6. a high-weight minority cannot finalize; 2/2, 2/3, and 3/4 identity floors hold;
7. epoch `E` remains unchanged after current registration/stake changes;
8. restart/replay and a depth-40 reorg reproduce byte-identical snapshots;
9. feature-off produces zero writes and a byte-identical legacy state export;
10. missing/pruned artifacts fail closed without flat fallback.

Disposable multi-node gate:

- Independently feed identical finalized input to x86_64 and aarch64 nodes; export canonical
  certificates and snapshots and compare bytes offline.
- Inject delay, reordering, duplicate seals, a seal after finalization, process restart, and a
  40-epoch branch replacement. Local arrival order must not affect exports.
- Hold one active clock offline until it exits, restore it through recovery, and verify the exact
  lagged transition epochs.
- Attempt certificate withholding by each proposer in turn; confirm one omission cannot eject a
  device and record raw attendance deltas.
- Run observation for at least 320 finalized epochs before any enforcement exercise.
- Preserve raw counters and hashes; the gate and Shin make the verdict.

## 8. Tradeoffs and explicit decisions

This design favors safety over the original promise that weighting alone improves liveness. The
active-set filter keeps a flaky registered device from stalling forever, while the unweighted
two-thirds condition prevents reputation from turning two favored machines into the whole chain.

The main costs are a larger finalized certificate, a 40-epoch response lag, 120-epoch probation,
and protocol work to bind signer evidence into canonical history. Those costs are preferable to
making consensus depend on local gossip timing. Reputation should first influence committee
eligibility and modest vote weight; clock rewards should remain small and should not multiply by
stake or weight until separately designed and gated.

Decisions needed before implementation:

1. Accept the dual unweighted-plus-weighted two-thirds rule.
2. Accept 240/40/120 windows and 80%/60% hysteresis thresholds.
3. Choose the exact certificate proof encoding and maximum cohort size.
4. Decide whether legacy bootstrap isolation must be removed at enforcement.
5. Decide whether dual-key clock rotation preserves history.


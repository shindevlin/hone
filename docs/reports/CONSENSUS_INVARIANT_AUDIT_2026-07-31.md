---
title: HONE canonical finalizer consensus-invariant audit
date: 2026-07-31
base: 07ed9d391fd718475d6b2219e1196178c907ed58
status: branch-only; needs Shin + gate; not shipped
---

# Scope and method

This is an offline defensive correctness review of the authenticated canonical
finalizer commit above.  It used source tracing and local unit traces only.  It
did not contact a node, open a live database, use key material, change chain
state, or deploy anything.

The audit asks whether the implementation enforces its documented assumptions
under different arrival orders, partitions, late messages, restart, and
conflicting views.  Tests under `consensus_invariant_audit_tests` deliberately
assert the currently observed unsafe result so the reproductions pass and can
be carried into the gate.

# Executive result

The canonical code does **not** provide a state-binding finality certificate.
Clocks agree on `sha256(epoch_number)`, while reward consensus agrees on the
validator-list snapshot.  Neither vote commits to the epoch's ordered entries,
block hash, resulting state root, or actual signer set.  Honest clocks with
different pending-entry sets can therefore report agreement while preserving
different ledger states.

Additionally, consensus gossip identity is not authenticated at the consensus
object boundary, a split hash vote can be declared sealed without hash quorum,
future epochs have no admission bound, and the advertised EpochFinalize
replication path is dropped by the receiver as a system entry.

These are activation blockers.  They are not a request to touch the live chain.

# Confirmed broken assumptions

## C1 — Epoch seals bind consensus to ledger state (critical)

**Assumption:** agreement on a seal means agreement on the ordered epoch block
and post-state.

**Observed:** `seal_hash` is only SHA-256 of the little-endian epoch number
(`rust/hone-node/src/main.rs:1108-1113`).  Pending entries are applied locally,
and the block is written later (`main.rs:884-885`), but neither its entry Merkle
root nor resulting state root enters the seal.  Reward vote hashing likewise
hashes only epoch number plus `epoch_validators:{epoch}`
(`rust/hone-node/src/clock.rs:608-622`).

**Minimal trace:** node A has ordered set `{x}`, node B has `{y}`.  Both emit the
same seal hash for epoch E and the same rewards hash if their validator snapshots
match.  Consensus reports agreement without detecting different balances/state.

**Required design:** define one canonical epoch commitment over previous
commitment, epoch, ordered entry hashes, validator snapshot, and resulting state
root; sign and quorum that exact commitment.

## C2 — A consensus vote proves the registered clock cast it (critical)

**Assumption:** filtering `node_id` against `registered_clocks` authenticates the
voter.

**Observed:** seal signatures are optional (`clock.rs:240-252`).  If supplied,
the verifier trusts the public key carried in the message and does not bind it
to `clock_reg:{node_id}`.  Reward proposals contain no signature at all
(`clock.rs:62-68,164-183`); network delivery passes claimed fields directly
(`main.rs:1516-1519`).  First-arrival deduplication by claimed node ID makes an
unauthenticated claim suppress the authentic later vote.

**Executable trace:** `trace_unsigned_reward_votes_can_claim_registered_nodes`.

**Required design:** resolve the epoch-anchored validator key from agreed state,
require signatures on domain-separated chain-id/epoch/commitment messages, and
deduplicate by verified validator identity plus explicit equivocation evidence.

## C3 — The winning seal hash itself reached quorum (critical)

**Assumption:** an epoch is sealed only when the quorum agrees on one hash.

**Observed:** the code first checks the count of all timestamp inliers, then
chooses the most frequent hash, but never compares that winning hash count with
`quorum_needed` (`clock.rs:528-574`).  With three registered clocks voting for
three different hashes, it seals one arbitrary one with reported quorum 1.
Ties use randomized `HashMap` iteration, so equal-count winner selection is not
deterministic across processes.

**Executable trace:** `trace_split_hashes_seal_without_hash_quorum`.

## C4 — A finalized entry is replicated/replayable (critical)

**Assumption:** broadcasting EpochFinalize makes every node apply the identical
winning entry and enables lag/restart recovery.

**Observed:** the producer constructs, locally applies, and broadcasts an
EpochFinalize (`main.rs:916-962`).  The generic gossip receiver calls
`is_system_entry` and drops every system entry (`main.rs:1432-1437`), and
`EpochFinalize` is explicitly a system entry (`rust/hone-node/src/tx.rs:80-90`).
Thus the exact path described by the producer comment does not replicate it.
There is no retained proposal/finalize replay in `ClockConsensus`; those maps are
in-memory and start empty after restart (`clock.rs:98-149`).

**Effect:** a clock that locally misses reward quorum has no finalize backfill
from this broadcast.  Its ordered reward driver stops at that missing epoch
(`main.rs:538-573`).

## C5 — Message admission cannot jump chain time (critical)

**Assumption:** only the current/near epoch can enter seal consensus.

**Observed:** gossip rejects seals more than ten epochs old but has no upper
bound (`main.rs:1474-1489`).  `receive_seal` does not compare against
`current_epoch` (`clock.rs:229-275`).  A resolved event then drives the epoch
handler, whose EpochSeal apply advances `current_epoch` whenever the received
epoch is greater.

**Executable trace:** `trace_future_epoch_has_no_admission_bound` resolves epoch
1,000,000 while the consensus current epoch is 10.

## C6 — Cross-chain "finality" is backed by a quorum certificate (critical)

**Assumption:** a published cross-chain cutoff and state root attest the
quorum-finalized HONE ledger state.

**Observed:** `run_finalizer` advances from local `chain.current_epoch` on a
two-second timer and writes a snapshot every ten epochs, without consulting an
EpochFinalize certificate (`finalize.rs:20-50`). Its `state_root` is explicitly
a proxy: SHA-256 of a locally selected latest block hash and epoch, not the
balance/state Merkle root (`finalize.rs:63-83`). If no recent local block exists,
that block hash becomes SHA-256(`"genesis" || epoch`) (`finalize.rs:108-129`).

The cross-chain announcer watches those local snapshots, not quorum finalizes
(`cross_chain_finality.rs:254-279`). Its range hash substitutes
SHA-256(`"empty" || epoch`) for every locally missing block
(`cross_chain_finality.rs:188-196,218-228`). Its inference hash scans all local
`sci_result:` keys and ignores the requested epoch range and result values
(`cross_chain_finality.rs:199-212`). The announcement's `signed_by` field is
locally direct-applied without a cryptographic signature
(`cross_chain_finality.rs:111-127`).

The explicit `fallback_state_root = SHA256("hone-state-root" || epoch)` is also
reachable whenever `announce()` is invoked for an epoch whose finality snapshot
is absent or unreadable (`cross_chain_finality.rs:77-86,240-245`). The normal
background path usually selects an existing latest snapshot, so this fallback is
not the primary failure; the primary failure is that the existing snapshot is
local timer metadata rather than certified state.

**Effect:** different nodes can publish different cross-chain announcements for
the same cutoff, or a deterministic placeholder that proves no ledger state at
all, while the API reports all epochs at/below that cutoff as finalized.

**Required design:** only announce a validated, persisted epoch certificate and
its canonical state commitment. Make missing data an error, never a placeholder;
range hashes must commit to exact certified blocks/results; announcements must be
signed by an epoch-authorized key or embed the aggregate certificate.

## H1 — Registered-set quorum always governs sealing (high)

With exactly one received seal, after the peer wait the code self-seals with
quorum 1 without checking whether its node is registered or how large the
registered set is (`clock.rs:482-507`).

**Executable trace:**
`trace_single_unregistered_seal_bypasses_registered_quorum_after_timeout`.

## H2 — Unregistered clocks cannot affect consensus (high)

Unregistered seals are excluded only after the timestamp median and outlier set
are calculated (`clock.rs:509-536`).  Arbitrarily many distinct unregistered
node IDs can therefore move the median, mark registered clocks as outliers, and
prevent progress.

**Executable trace:**
`trace_unregistered_seals_control_timestamp_median_and_block_progress`.

## H3 — Empty epochs deterministically finalize and recycle (high; acknowledged in source)

`ensure_epoch_tracked` can emit `sealed:false`, but the sealed-event handler only
creates reward proposals for `sealed:true`.  The source itself records this as
known incomplete (`clock.rs:305-323`).  A genuinely empty epoch has no path to a
quorum FinalizedEpoch and blocks the contiguous reward driver.

## H4 — A late join/restart reconstructs reward progress (high; acknowledged in source)

Persisted `epoch_finalized_done` correctly reconstructs a contiguous already-run
prefix, but missing EpochFinalize data is neither in blocks nor accepted through
the advertised gossip lane.  The cold-start skip is explicitly documented as
not late-join safe (`main.rs:388-405`), and the driver intentionally stalls at a
missing finalize (`main.rs:544-572`).  Stalling is safer than inventing rewards,
but the recovery assumption remains false until authenticated finalize/state
backfill exists.

## H5 — Fork choice compares complete certificates (high)

`Chain::apply_entry` trusts the entry's claimed `quorum` and does not verify its
signatures or `sealed_by` against the epoch validator snapshot
(`chain.rs:1114-1171`).  If `rewards_hash` matches, a later entry is considered
idempotent even when it has a larger quorum, different state root, timestamp, or
sealer set (`chain.rs:1124-1126`).

**Executable trace:** `trace_same_reward_hash_discards_stronger_finalize_metadata`.

This is partly contained today because external EpochFinalize submission is
rejected and gossip is dropped.  It becomes immediately consensus-critical when
the replication/backfill defect is fixed, so certificate verification must land
with that fix rather than afterward.

## H6 — Epoch entropy is unpredictable and accumulates independent contributions (high)

Every honest clock currently seals the same epoch-only hash.  Entropy repeats
the winner hash once per signer and XORs those identical values
(`main.rs:854-863`, `clock.rs:691-706`).  An even number of signers cancels to
zero; odd counts reduce to the public epoch-only hash.  The output is completely
predictable and flips discontinuously with signer parity.

**Executable trace:** `trace_even_identical_seals_cancel_epoch_entropy_to_constant`.

## H7 — Clock rewards represent participation (high, economic correctness)

The EpochFinalize `sealed_by` list is loaded from the complete
`epoch_validators:{epoch}` snapshot, not from the clocks whose seals won
(`main.rs:936-948`).  The reward driver treats that list as the sealers and pays
it (`main.rs:574-579,678-680`).  A registered but absent clock therefore receives
the same clock reward as an actual signer.  This also means the rewards hash and
payout agree only because both describe eligibility, not attendance.

# Disproven or bounded hypotheses

* **Same input set, different arrival order changes pending execution:** not
  reproduced. `drain_pending_sorted` sorts by entry hash before application
  (`chain.rs:623-636`).  The remaining defect is that consensus never proves the
  nodes had the same set.
* **A lower-quorum competing rewards hash overwrites a higher-quorum one:**
  disproven in direct apply tests; the higher claimed quorum wins, with a
  lexicographic rewards-hash tiebreak (`chain.rs:1127-1155`).  The claim is not a
  verified certificate, and equal-hash metadata is not upgraded (H5).
* **Reward mutation repeats on an ordinary restart:** bounded by persisted
  `epoch_finalized_done:{epoch}` and contiguous reconstruction.  The more serious
  failure is missing-finalize recovery, not routine duplicate replay.
* **Cross-architecture quorum arithmetic differs for current committee sizes:**
  not found.  The f64 `0.51` calculation is unnecessary consensus surface but is
  exact enough for small integer committee sizes.  Replace it with integer
  arithmetic before reputation weighting.

# Required correction order

1. Freeze activation.  Specify a canonical epoch commitment and certificate.
2. Authenticate and registry-bind seal and reward/finalize votes.
3. Require quorum on one commitment; deterministic ordering only for evidence,
   never randomized-map tie choice.
4. Enforce epoch admission bounds and remove the unregistered/single-seal bypass.
5. Replicate finalized certificates through a dedicated validated lane and make
   them available to restart/late-join backfill.
6. Derive rewards from the certified signer bitmap/set, and define a certified
   negative-attestation result for empty epochs.
7. Replace XOR-of-identical-hashes entropy with committed/revealed or VRF-derived
   contributions tied to the finalized certificate.
8. Gate with partitions, asymmetric delivery, future/late messages, restart at
   every phase, missing-finalize backfill, differing pending sets, equal vote
   splits, and byte-identical cross-architecture state exports.

# Test inventory

The branch adds eight audit traces:

1. split hashes seal without hash quorum;
2. unsigned reward identities reach quorum;
3. unregistered single-seal fallback bypass;
4. unregistered timestamp-median poisoning;
5. unbounded future-epoch admission;
6. even-signer entropy cancellation;
7. equal rewards hash discards stronger finalize metadata.
8. cross-chain announce publishes a placeholder root without a snapshot.

Passing these tests means the current fault was reproduced.  It does not mean
the invariant is satisfied.

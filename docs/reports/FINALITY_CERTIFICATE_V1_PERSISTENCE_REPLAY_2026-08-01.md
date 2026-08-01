---
title: Finality certificate v1 persistence and replay proposal
date: 2026-08-01
status: branch-only, dormant, not shipped
base: 1399a5b50a20b516d2b982c651e503194d366f1d
---

# Result

This slice provides a deterministic, append-only certificate format using a
`cert-v1:` namespace within the existing `finality` RocksDB column family. Bare
8-byte epoch keys remain exclusively legacy finality records. It has no runtime caller and therefore
cannot activate itself or write certificates in feature-OFF mode.

# Exact current ordering

The authenticated source currently performs these operations:

1. At an epoch boundary, the clock producer signs `SHA256(epoch)` and broadcasts.
2. Clock consensus selects an `EpochSeal`.
3. The sealed-event handler applies a local `EpochSeal` entry.
4. It drains, sorts, validates, and applies pending user entries.
5. It performs unbonding, parameter, governance, fee, verifier, validator-snapshot,
   and entropy mutations.
6. `write_sealed_block` rebuilds entries from `txglobal` and immediately writes
   the block to the `blocks` column family.
7. Reward-hash consensus starts afterward; `EpochFinalize` metadata and reward
   replay happen through separate later paths.

Therefore the current seal vote occurs before the state it would need to bind.
There is no safe one-line persistence hook in this sequence.

# Implemented dormant primitives

- Fixed binary domain/version and big-endian integer encoding.
- Exact canonical commitment bytes plus their verified SHA-256 digest.
- Previous-certificate hash and validator-snapshot root.
- Signers sorted by node-id bytes; duplicates and non-canonical IDs rejected.
- Strict decoder rejecting truncation, trailing bytes, bad digest, and unsorted
  signers.
- Namespaced persistence coexists with legacy finality bytes at the same epoch.
- Append-only persistence: identical writes are idempotent; conflicts,
  out-of-order epochs, wrong activation anchors, and broken parent links fail.
- Full-chain restart loader verifies key epoch, ordering, encoding, and hash links.
- A diagnostic fingerprint over every column family for exact feature-OFF
  differential gates. It is explicitly not a consensus state root.

# Replay authority

Blocks remain authoritative for replaying ledger state and ordered entries. The
`finality` column family is authoritative for the quorum proof bytes that blocks
do not currently contain. On restart, both must be checked: replay block state,
load the certificate chain, and compare the replayed commitment to the exact
commitment bytes/digest in each certificate. This cross-check is not wired yet.

# Required combined integration, deliberately not implemented here

1. Refactor `write_sealed_block` into a pure block builder plus persistence step.
2. Define the post-apply mutation boundary. All consensus state mutations must
   occur before commitment construction; local diagnostics must be excluded.
3. Build the block and state commitment before clocks vote.
4. Persist the winning block and certificate in one RocksDB write batch. Current
   separate `write_block` and `write_finality` calls are not crash-atomic.
5. On restart, replay blocks and verify their resulting state against each
   certificate before resuming clock participation.
6. Decide how quorum-certified deferred/non-final outcomes occupy the same
   outcome chain. This slice stores finalized certificates only.
7. Integrate the governed `S`/`A` anchor and bridge root from the migration slice.

# Verification

Command:

`CARGO_TARGET_DIR=/home/beastly/cargo-target-finality-v1 cargo +1.92.0 test -p hone-node certificate --no-fail-fast`

Result after compatibility review: 13 passed, 0 failed (seven quorum tests plus
six persistence tests).
Existing unrelated compiler warnings remain. `git diff --check` passed. Rustfmt
is unavailable in the pinned local toolchain.

Needs Shin + gate, not shipped. Nothing was deployed or run against live state.

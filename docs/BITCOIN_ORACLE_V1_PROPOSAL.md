# Bitcoin Oracle V1 — Deterministic Pure Proposal

Status: branch-only and default OFF. This module contains pure types and aggregation rules only. It is not wired to ledger entries, storage, APIs, epoch timing, or live state.

## What it guarantees

- Reports bind the HONE domain, chain ID, reporter, registry root, time window, observation timestamp, sampled Bitcoin heights, claimed average interval, anchor/tip height, tip hash, confirmations, and observed reorg depth.
- Only registered reporters with unique registry public keys can count.
- At most one distinct report per reporter/window counts. Two valid, different reports are explicit equivocation; identical replay is ignored.
- Stale, future, wrong-window, wrong-chain, wrong-registry, out-of-bounds, insufficient-confirmation, excessive-reorg, malformed-height, unknown-reporter, and invalid-signature reports do not count.
- Quorum uses the configured threshold. Values are sorted by `(average_interval_ms, reporter)` and use the deterministic lower median. This avoids midpoint overflow and makes even-sized sets unambiguous.
- Insufficient quorum deterministically selects a valid previous accepted value, otherwise the bounded protocol fallback.
- Era-boundary conversion uses checked integer arithmetic, explicit minimum/maximum epoch duration, and explicit lower/upper error bounds in basis points.

## Trust assumptions and non-claims

This is a registry oracle, not Bitcoin verification. A valid signature proves only that a registered reporter made the claim. The primitives do not download or validate Bitcoin headers, accumulated proof-of-work, chain selection, timestamps, transaction inclusion, or SPV proofs. `tip_hash`, confirmations, and reorg depth are signed policy inputs, not independently proven truth.

Safety therefore assumes enough distinct registry keys report honestly and independently. Shared upstream RPCs, shared operators, copied data, Sybil-controlled registry membership, key compromise, eclipse attacks, and coordinated false reporting can defeat that assumption. Bounds limit the magnitude of a false timing input; they do not make it true.

## Gate evidence required before runtime design

1. Decide the registry, threshold, membership-change authority, key-rotation procedure, and equivocation consequence.
2. Demonstrate reporter independence across operators, Bitcoin nodes, networks, and hosting providers.
3. Publish raw reports for normal operation, stale reporters, partitions, competing tips, one- through maximum-depth reorgs, and a reorg beyond policy.
4. Exercise one Byzantine reporter, threshold-minus-one honest reporters, copied reports, duplicate keys, equivocation, timestamp extremes, height underflow, and interval bounds.
5. Justify lower-median behavior for even report counts and the exact min/max/fallback values.
6. Specify how a runtime obtains stronger Bitcoin truth. If SPV is required, design and test header-chain/work verification separately; do not relabel these signed claims as SPV.
7. Prove restart/replay and mixed-version behavior and run coordinated lag/partition gates before choosing any activation epoch.

Needs Shin + coordinated gate. Nothing here is active or shipped.

---
title: Finality certificate v1 quorum safety scaffold
date: 2026-08-01
status: branch-only, dormant, not shipped
base: 07ed9d391fd718475d6b2219e1196178c907ed58
---

# Scope

This branch implements only the clock vote ingestion and quorum safety scaffold
for a future state-binding certificate. It does not compute the ledger state
commitment, activate the protocol, deploy a binary, or change live state.

# Dormant v1 rules

- Activation defaults to `None`; legacy parsing and resolution remain in force.
- The wire carries an explicit version and commitment digest without changing
  legacy messages whose fields are absent.
- At activation, only the current or immediately next epoch is admitted.
- V1 requires a 32-byte hexadecimal digest and requires `seal_hash` to equal the
  explicit commitment digest.
- Every v1 vote must be signed by the public key in the frozen clock registry.
  The peer-supplied `pubkey` field is ignored as an authority source.
- Unregistered identities are filtered before the timestamp median.
- Votes are grouped deterministically by commitment digest.
- A v1 clock that signs two digests is removed from both buckets; the signed
  pair is retained as objective evidence rather than resolving by arrival order.
- The selected digest must itself meet quorum. A quorum-sized mixture of
  different digests cannot seal.
- Bootstrap and isolated single-clock bypasses do not apply to v1.

# Integration boundary

The state-commitment implementation must supply the exact digest to the seal
producer, install a canonical per-epoch registry key snapshot, and set the
activation epoch only after the coordinated gate. Until then this branch is
deliberately inert.

# Gate requirements

Needs Shin + gate, not shipped. Before activation the combined branch must prove:

1. disabled behavior and legacy wire compatibility;
2. identical state produces identical commitment bytes across architectures;
3. divergent state produces divergent commitments and cannot seal;
4. registry-key substitution, unsigned votes, unregistered votes, and future
   epoch flooding are rejected;
5. restart/replay reproduces the certificate and validator snapshot.

# Local verification status

Seven focused unit tests were added. `git diff --check` passes. The focused test
command entered a first native RocksDB build but was stopped before reaching the
tests to avoid competing with the parallel commitment build. No test pass is
claimed; the integration branch must run these tests after native compilation is
available. Rustfmt is not installed in the pinned local toolchain.

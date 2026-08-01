---
title: Dormant post-apply EpochCommitmentV1 producer and divergence harness
date: 2026-08-01
status: branch-only, default-OFF, not shipped
base: 07ed9d391fd718475d6b2219e1196178c907ed58
---

# Outcome

This branch introduces a dormant v1 producer boundary that cannot construct a
block, commitment, signing message, or vote until its deterministic transition
closure has completed successfully. It has no runtime or networking call site.
The legacy producer and writer remain active and unchanged in feature-OFF mode.

# Construction order

`prepare_post_apply_epoch_v1` enforces this local order:

1. execute the complete sorted-entry and reviewed Class-A mutation transition;
2. read the post-apply accounts, balances, stakes, metadata, and supply roots;
3. pure-build an unsigned v1 block from indexed ordered entries;
4. compute the ordered-entry root and block hash;
5. construct exact `EpochCommitmentV1` bytes;
6. only the returned object can be used by later signing/voting integration.

The v1 block uses header version 2, zero `miner_id`, and no payload `seal_hash`.
Certificates remain external to the block. This avoids the circular construction
`block_hash -> commitment_digest -> block.seal_hash -> block_hash`. The block
header state root is a domain-separated aggregate of the exact v1 store roots.

The legacy `write_sealed_block` now delegates to a pure legacy block builder and
then writes the returned bytes. A test proves its stored bytes equal the pure
builder output. No v1 code calls this runtime path.

# Namespace-isolated divergence harness

`scripts/run-finality-divergence-harness.sh`:

- accepts no arguments or external data path;
- creates only Rust `TempDir` fixture databases;
- uses no node, network, wallet, or key input;
- applies identical fixture state plus an explicit late Class-A mutation with
  different values on A and B;
- prints raw roots, digests, equality, bucket sizes, threshold, and sealed state;
- uses deterministic test-only Ed25519 keys and verifies each fixture signature
  against its registry entry;
- groups signatures per digest and requires the configured digest bucket itself
  to meet threshold.

Observed local raw output:

```json
{"a_metadata_root":"38e666cc018a62942324c644d9c607ab383fb3f377c81feca998bac978416844","b_metadata_root":"ef13efa45f343f4f3bec37a99b87cb908c4f5d3ec97fe284e54dfb3665b6a247","a_digest":"2969862b049b29bf8b628773876d513939af1a8ecdee7432a6fe728a8a4efd5b","b_digest":"adc00573cf5fe173a81b6f7520f34a5ba9963f7cdce76bc746d27e9dc77c03aa","commitments_equal":false,"bucket_sizes":[1,2],"threshold":3,"sealed":false}
```

# Tests

```text
CARGO_TARGET_DIR=/home/beastly/cargo-target-finality-v1 \
cargo +1.92.0 test --manifest-path rust/Cargo.toml \
  -p hone-node epoch_producer_v1::tests --no-fail-fast
```

Result: 5 passed, 0 failed.

Harness result: 1 passed, 0 failed. `bash -n` and `git diff --check` pass.
Existing unrelated compiler warnings remain. Rustfmt is unavailable locally.

# Remaining gated issues

- The runtime handler has not been switched to v1. Integration must move its
  exact sorted-entry, unbonding, pending-parameter, governance, fee, validator,
  entropy, reward/finalizer, and other reviewed Class-A mutations into the
  transition closure without changing feature-OFF behavior.
- Atomic block+certificate persistence and restart replay cross-check remain the
  next dependency. This branch builds but does not persist v1 output.
- The Class-A metadata list remains review-sensitive. `clock_uptime:` is
  permanently excluded because it is known incorrect, not merely unreviewed.
- Cross-architecture byte equality still requires Beastly x86_64 and Nebra
  aarch64 execution of the exported harness.
- Governance activation, equivocation policy, deferred outcomes, rewards, and
  networking are outside this branch.

Needs Shin + gate, not shipped. No live node or chain state was accessed.


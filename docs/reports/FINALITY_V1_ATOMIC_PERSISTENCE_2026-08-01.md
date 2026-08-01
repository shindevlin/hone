# Finality V1 atomic persistence proposal

Status: dormant branch-only primitive; needs Shin + full consensus gate; not shipped.

Base: finality primitive/classification commit `2c6a77e6d30095b9fdc71e0e3d4017fd3ec3090d`, whose authenticated ancestry begins at `07ed9d391fd718475d6b2219e1196178c907ed58`.

## Scope

This change adds no caller to block production, clock voting, replay, API or
activation. It defines one dormant persistence boundary for:

1. the canonical block in `CF_BLOCKS` under the existing big-endian epoch key;
2. the V1 certificate in `CF_FINALITY` under `cert-v1: || epoch_u64_be`;
3. the finalized outcome marker in `CF_FINALITY` under
   `outcome-v1: || epoch_u64_be`.

All three puts occur in one RocksDB `WriteBatch`. A process-local mutex covers
the complete preflight-plus-batch sequence, preventing two local tasks from
passing the absent check and becoming last-writer-wins competitors.

## Bundle validation

`EpochPersistenceBundleV1::new` requires:

- non-empty canonical `Block::to_bytes()` bytes;
- block header epoch equals the persistence epoch;
- `EpochCommitmentV1.epoch` equals that epoch;
- commitment `block_hash` equals the parsed block header hash;
- non-empty externally verified certificate bytes.

The outcome marker has a fixed domain/version encoding and binds:

```text
epoch
SHA256(exact persisted block bytes)
SHA256(exact persisted certificate bytes)
EpochCommitmentV1 digest
```

The persistence layer treats certificate bytes as opaque because signer
threshold and registry-bound signature verification belong to the certificate
validator. Its hash and commitment digest are nevertheless bound into the
atomic outcome.

## Restart states

The namespaced reader returns only:

- `Absent`: no block, certificate or outcome;
- `LegacyBlockOnly`: a block with neither V1 record;
- `Complete`: all three records exist and the outcome hashes cross-check.

Every other combination is corruption/partial persistence and returns an error.
At or after a configured activation epoch, `LegacyBlockOnly` is also an error.
Before activation it is expected legacy history and is not relabelled as V1
finality.

Replaying an exact complete bundle is idempotent. Any differing block,
certificate, commitment digest or outcome is rejected.

## Crash behavior

There is intentionally no injectable point between the three puts: RocksDB
applies a `WriteBatch` atomically. Tests inject at the meaningful process crash
boundaries:

- before batch: restart sees `Absent`;
- after successful batch but before caller acknowledgment: restart sees
  `Complete`, and exact replay returns `AlreadyComplete`;
- manually constructed partial namespaced state: restart fails closed.

This tests the application contract around RocksDB atomicity. The external gate
should additionally kill a disposable node process around the batch call and
reopen the database.

## Legacy/V1 overlap

Legacy finality remains stored under the raw eight-byte epoch key. V1 uses
namespaced keys. The overlap test writes legacy finality and a V1 bundle for the
same epoch, then proves:

- `read_finality(epoch)` still returns the unchanged legacy bytes;
- `latest_finality()` still returns the legacy epoch;
- the namespaced restart reader returns the complete V1 bundle;
- no old history is described as state-certified merely because a block exists.

An existing identical legacy block may be atomically attached to V1 certificate
and outcome records during a gated overlap/backfill procedure. A differing
existing block is rejected.

## Feature-off behavior

The dormant wrapper returns `Dormant` and performs no reads or writes when the
activation epoch is zero or the bundle epoch precedes activation. No activation
parameter or call site is introduced here.

## Test coverage

1. atomic block/certificate/outcome write;
2. before-batch crash leaves no records;
3. after-batch crash restarts complete and idempotent;
4. partial namespaced state fails restart;
5. legacy and V1 records coexist without changing legacy readers;
6. legacy-only accepted before activation and rejected afterward;
7. conflicting replay rejected;
8. concurrent conflicting local writers cannot last-write-win;
9. feature off/pre-activation makes zero writes;
10. fixed outcome-marker vector.

## Remaining integration gates

- The producer refactor must compute the commitment only after all deterministic
  epoch mutations and block construction.
- Certificate signature/quorum verification must complete before persistence.
- The activation path must use `persist_epoch_v1_if_active`; mixed legacy/V1
  votes must never be combined.
- Disposable process-kill/reopen tests must confirm the RocksDB guarantee on
  x86_64 and aarch64.
- The complete restart path must compare reconstructed commitment and
  certificate bytes, not only trust the marker.

No live database, node, clock, key or cohort was accessed.

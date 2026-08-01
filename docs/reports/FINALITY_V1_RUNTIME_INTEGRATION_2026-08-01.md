---
title: Finality V1 dormant runtime integration
date: 2026-08-01
status: branch-only, default-OFF, needs Shin + gate, not deployed
base: 07ed9d391fd718475d6b2219e1196178c907ed58
---

# Implemented

This branch deliberately combines the reviewed post-apply producer and atomic
persistence proposals. The real epoch producer now has a dormant V1 preflight
immediately before `EpochSeal` and a completion token immediately after the
existing sorted-entry and Class-A mutation region. Consequently, future V1
construction cannot obtain a production post-apply token before that exact
region completes.

The active integration function consumes that token, constructs the block and
commitment from post-apply roots, obtains certificate bytes through the
verification boundary, and atomically persists the exact block, certificate,
and outcome marker. Restart verification compares independently expected block,
certificate, commitment-digest, and outcome bytes; it does not trust the marker
alone.

# Safe inactive behavior

The activation key is absent by default. In that state preflight and completion
are read-only and the legacy block bytes/path remain unchanged. No network,
clock, replay, or startup activation was added.

If `chain_param:finality_v1_activation_epoch` is malformed, zero, or reached,
the production handler rejects the epoch before applying `EpochSeal` or any
subsequent Class-A mutation. This is intentional fail-closed behavior: the
certificate/quorum collector is not yet a runtime dependency, so the code must
not silently fall through to legacy production or mutate state and then discover
that it cannot certify it.

# Remaining prerequisite

The typed registry-bound certificate/quorum implementation exists as a reviewed
proposal but is not yet integrated into the clock vote collector. Until that is
done, the dormant runtime call site cannot safely call atomic persistence. The
activation parameter must therefore not be scheduled. The next integration must
replace the deliberate reached-activation rejection with collection and
verification of one digest bucket, then pass those verified bytes to
`persist_completed_production_v1`.

Legacy history is not relabelled. Existing identical legacy block bytes can
coexist with namespaced V1 certificate/outcome records; conflicting overlap is
rejected.

# Verification

Focused tests cover default-OFF zero side effects, reached-activation rejection
before mutation, transition failure, certificate adversary failure, atomic
restart recovery with exact-byte comparison, forged expected certificate
rejection, and legacy/V1 overlap conflict. The imported persistence suite also
covers crash boundaries, partial records, idempotency, concurrency, and fixed
marker vectors.

This local build is verification evidence only, not a deployable artifact.
No live node, live database, account key, or chain state was accessed.

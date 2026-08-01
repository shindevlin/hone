# Finality certificate v1 migration review

Status: defensive branch-only review of plan `694c9651`; not an activation or deployment artifact.

## Safe invariants captured by the scaffolding

- Disabled is an explicit `None`, not epoch `0`. This prevents two implementations from interpreting zero as either “off” or “active since genesis.”
- The vote format is selected solely by epoch. Legacy and v1 votes are never combined.
- An activation manifest binds chain ID, version, first v1 epoch, last legacy epoch/outcome, the pre-activation state commitment, and the frozen validator snapshot.
- Activation readiness requires exactly one registry-verified acknowledgement from every identity in that frozen snapshot, all over identical canonical bytes.
- Readiness messages do not carry trusted public keys. Verification must resolve keys from the frozen registry snapshot.
- A digest finalizes only when that digest itself reaches quorum. A plurality below quorum produces no certificate.
- Empty epochs have no special bypass: their deterministic commitment needs the same certificate as any other epoch.
- Shadow calculation is pure. The feature-off integration gate must additionally instrument the real store and assert no v1 key/prefix writes and byte-identical legacy outputs.

## Plan flaws and unresolved protocol choices

### 1. The activation record has no defined authority

The plan names a chain parameter, readiness acknowledgements, and Shin’s scheduling decision, but not the authenticated protocol object that makes the schedule common knowledge. A locally configured parameter is unsafe. An ordinary transaction authorized under currently broken API/account assumptions is also unsafe.

Required decision: define an authenticated `StateCertificateV1Activate` governance/system object and the exact legacy-finality rule that makes it immutable before its activation epoch. Cancellation must use the same authority and become impossible after a deterministic cutoff.

### 2. The anchor is circular if scheduled too early

The exact `last_legacy_outcome_hash` and pre-activation state commitment do not exist until the last legacy epoch finalizes. Therefore clocks cannot acknowledge the complete final manifest far in advance unless activation has two phases:

1. schedule a candidate activation epoch/version/snapshot rule;
2. after the last legacy epoch finalizes, sign the fully resolved anchor manifest before v1 voting begins.

This leaves a narrow readiness window. A safer alternative is a fixed observation height followed by a separately scheduled activation sufficiently later, but then the first v1 certificate must explicitly bridge any intervening legacy outcomes.

### 3. “Every registered clock” must mean a frozen, eligible snapshot

The live registry can change while acknowledgements arrive. The manifest therefore freezes exact bytewise-sorted identities and a root. Eligibility, public-key version, stake treatment, and snapshot epoch must be specified. Readiness is unanimity for safe coordinated activation, not the later block quorum rule.

### 4. Shadow evidence cannot prove zero writes by construction alone

The pure helper is safe, but integration may accidentally update caches, score keys, certificate prefixes, or “last shadow” metadata. The gate must run legacy and feature-off upgraded nodes from identical disposable snapshots, compare all store key/value pairs and emitted legacy blocks, and reject any difference. Logs or an explicitly external diagnostic file may carry shadow evidence; consensus/local chain stores may not.

### 5. Restart and backfill need an authoritative data model

The plan says to persist commitment inputs and certificates but does not specify which is authoritative. Persisting derived inputs can disagree with replayed blocks/state.

Recommendation: canonical blocks plus the previous certificate are authoritative; roots and certificate bytes are reproducible indexes. On restart, recompute and compare before advancing. Backfill of pre-v1 history is diagnostic only and must never manufacture v1 finality for legacy epochs.

### 6. Deferred outcomes are not implementable from an epoch deadline

If an epoch cannot finalize, chain epochs do not advance, so an “epoch-based later deadline” cannot be reached. A wall-clock deadline is not a deterministic chain fact. Deferred certification needs a separate monotonic consensus round/view, or an external checkpoint height already certified by the cohort.

No `Deferred` outcome should be implemented in v1 until that mechanism and carry-forward ordering/nonces are specified. Locally, the epoch remains pending and produces no chain fact or rewards.

### 7. First-v1 failure has no automatic recovery—and must not have fallback

This is deliberate safety behavior but an operational chain-halt risk. The gate needs a signed, pre-activation cancellation path and a runbook for diagnosing shadow mismatch. After the first v1 certificate, legacy fallback or cancellation must be forbidden.

### 8. Certificate multiplicity exposes the separate equivocation problem

With weak quorum/reputation rules it may be mathematically possible for two digests to reach quorum via equivocators. The pure selector rejects that condition instead of choosing lexicographically. The certificate implementation must retain conflicting signed votes as evidence. It must not claim irreversible finality until the quorum/intersection model is separately approved.

## Required migration gate

1. Feature off: byte-identical legacy gossip, blocks, rewards, and complete store snapshot; zero v1-prefix writes.
2. Pre-activation mixed binaries: only legacy accepted and emitted.
3. Manifest wire-lock vectors on x86_64 and aarch64.
4. Missing, duplicate, unknown, wrong-manifest, and bad-signature readiness rejected.
5. Registry key rotation after snapshot does not alter validation for the frozen activation manifest.
6. Restart immediately before and after activation reproduces the same format decision and anchor bytes.
7. Old-format votes at activation and v1 votes before activation are rejected without state mutation.
8. Split hashes with total participation quorum but no per-hash quorum remain pending.
9. Empty epoch finalizes only with per-hash quorum.
10. Backfill recomputes v1 certificates only for v1 epochs; legacy epochs remain labeled legacy.
11. No local timeout creates `Finalized` or `Deferred` chain state.
12. Activation object authorization, cancellation cutoff, and first-v1 failure runbook are exercised on disposable nodes.

## Implementation boundary

The added Rust module is deliberately pure scaffolding. It does not modify `clock.rs`, entries, storage, networking, rewards, chain parameters, or the live protocol. Integrating it before resolving the activation authority and two-phase anchor problem would create a false sense of safety.

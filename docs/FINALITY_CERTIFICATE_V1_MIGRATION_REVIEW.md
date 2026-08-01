# Finality certificate v1 migration review

Status: defensive branch-only review of plan `694c9651` and addendum `c3b7a401`; not an activation or deployment artifact.

## Safe invariants captured by the scaffolding

- Disabled is an explicit `None`, not epoch `0`. This prevents two implementations from interpreting zero as either “off” or “active since genesis.”
- The vote format is selected solely by epoch. Legacy and v1 votes are never combined.
- Phase one is an authenticated schedule binding chain ID, version, legacy anchor epoch `S`, v1 activation epoch `A`, cancellation cutoff, and authority identity. The gate requires `A >= S + 20`.
- Phase two resolves the exact outcome/state at `S`; readiness may be collected only during `S+1..A-1` and binds the schedule digest, anchor, and frozen validator snapshot.
- Activation readiness requires exactly one registry-verified acknowledgement from every identity in that frozen snapshot, all over identical canonical bytes.
- Readiness messages do not carry trusted public keys. Verification must resolve keys from the frozen registry snapshot.
- A digest finalizes only when that digest itself reaches quorum. A plurality below quorum produces no certificate.
- Empty epochs have no special bypass: their deterministic commitment needs the same certificate as any other epoch.
- Shadow calculation is pure. The feature-off integration gate must additionally instrument the real store and assert no v1 key/prefix writes and byte-identical legacy outputs.

## Plan flaws and unresolved protocol choices

### 1. The activation authority remains a gated integration choice

The addendum correctly requires an authenticated governed schedule and cancellation path. The pure `ScheduledActivation` type carries an authority identity and opaque authorization, but intentionally does not invent who that authority is. A locally configured parameter remains unsafe. An ordinary transaction authorized under currently broken API/account assumptions is also unsafe.

Required decision: select an existing authenticated control path, define its exact signature verification and legacy-finality rule, and bind both schedule and cancellation to it. Cancellation is valid only strictly before the scheduled cutoff and never after activation.

### 2. Two-phase scheduling resolves the anchor circularity

The addendum separates scheduling from anchor resolution:

1. governance schedules anchor epoch `S`, activation epoch `A`, and a deterministic cancellation cutoff;
2. after `S` finalizes under legacy rules, the frozen cohort acknowledges the exact resolved anchor during `S+1..A-1`.

The gate mandates at least 20 epochs of lead. Activation need not immediately follow the anchor; the first v1 commitment must bind the scheduled anchor and the complete intervening legacy certificate/outcome chain so that epochs `S+1..A-1` cannot be omitted or substituted.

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

The added Rust module is deliberately pure scaffolding. It does not modify `clock.rs`, entries, storage, networking, rewards, chain parameters, or the live protocol. Integration remains blocked on selection and review of the authenticated governance control path and on specifying how the first v1 certificate binds the intervening legacy chain from `S` through `A-1`.

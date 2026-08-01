# Finality activation authority audit

Status: read-only source audit of canonical `07ed9d39`; recommendation only. No authority is activated or invented here.

## Conclusion

No existing path is safe to use unchanged for scheduling or cancelling a consensus-version activation.

The narrowest defensible reuse is the **existing genesis governance council identity set**, whose documented rule is 2-of-3. Reuse only the registry and its registered account keys. Do not reuse the current single-signer `ChainParameterSet`, token-holder proposal finalizer, or specialized HTTP setters as the authorization rule.

The future typed schedule/cancel entry should require signatures from at least two distinct identities in the council snapshot frozen by the schedule. Each signature must cover the complete canonical schedule/cancel object, chain ID, nonce, and epoch. This is a repair that makes the implemented behavior match the already-declared 2-of-3 authority; it is not a new authority. Shin and the gate must nevertheless approve that interpretation before code integration.

## Existing paths

### Governance council registry — reusable identity source, not sufficient authorization

- `rust/hone-node/src/genesis.rs:170-173` seeds `shindevlin`, `natoshisakamoto`, and `josh`, explicitly documenting “2-of-3 required for parameter changes.”
- `rust/hone-node/src/tx.rs:2050-2059` reads `chain_param:governance_keys`, but silently falls back to those compiled defaults if the state key is missing or malformed.

Safe reuse: the on-chain registry at a frozen legacy-finalized snapshot, with failure closed if missing/malformed. Do not use the compiled fallback for activation authority.

### `ChainParameterSet` — authenticated but unilateral and replayable

- Type: `rust/hone-node/crates/hone-types/src/entry.rs:167-175`.
- Submission validation: `rust/hone-node/src/tx.rs:306-345` checks only that one signer is in the council, verifies its posting signature, then writes a pending record immediately.
- Canonical signature message: `rust/hone-node/src/tx.rs:2844-2850` binds chain ID, key, and value, but omits signer, nonce, and epoch. The same signature can therefore be replayed for the same key/value at another epoch.
- Release: `rust/hone-node/src/chain.rs:3895-3913` applies pending records after two epochs.
- Replay/apply: `rust/hone-node/src/chain.rs:1187-1190` writes a parameter without independently enforcing council threshold or schedule invariants; it assumes upstream validation.
- API: `rust/hone-node/src/api.rs:6212-6236` exposes the path.

Verdict: do not reuse unchanged. It contradicts the documented 2-of-3 rule, lacks a nonce, and mutates pending state before the entry is sealed.

### Governance proposals and votes — signed inputs, unsafe execution authority

- Types: `rust/hone-node/crates/hone-types/src/entry.rs:2350-2403`.
- Proposal/vote signature and nonce checks: `rust/hone-node/src/tx.rs:1568-1584`.
- Neither governance variant has a dedicated canonical-message arm; the fallback at `rust/hone-node/src/tx.rs:3007-3014` serializes the full entry, including its embedded `signature` field. The API inserts that signature into the entry at `rust/hone-node/src/api.rs:6289-6301` and `6323-6330`, creating a circular/ambiguous signing contract that must not be inherited.
- Proposal admission checks council membership: `rust/hone-node/src/chain.rs:3047-3077`.
- Voting is open to any account with any positive stake: `rust/hone-node/src/chain.rs:3080-3115`.
- Finalization accepts supplied `outcome`, `yes_votes`, and `no_votes`, then executes `param_set`: `rust/hone-node/src/chain.rs:3118-3172`. It does not recompute those values in the apply arm.
- A local epoch task constructs the finalizer with only two total votes required: `rust/hone-node/src/chain.rs:3858-3892`.
- HTTP construction is at `rust/hone-node/src/api.rs:6266-6333`.

Verdict: do not use for a consensus activation without a separate governance repair. It implements “any two positive-stake accounts with a simple majority,” not the declared 2-of-3 council, and the applied finalizer trusts derived outcome fields.

### Specialized model/version/software setters — neither authenticated nor chain-governed

- `rust/hone-node/src/api.rs:7170-7200`, `7209-7235`, and `7253-7279` trust a caller-supplied `signed_by` council name, do not verify a signature, and write local state immediately.

Verdict: never use for consensus activation.

## Narrow reuse recommendation

Reuse the council **identity registry** only, through a typed activation action:

1. Resolve the council and each posting key from the same frozen, legacy-finalized state snapshot. Missing registry/key is an error; there is no fallback.
2. Require 2-of-3 distinct registry-bound signatures over a fixed binary `ScheduleStateCertificateV1` object containing chain ID, version, `S`, `A`, cancellation cutoff, validator snapshot rule/root, governance snapshot root, nonce, and submission epoch.
3. Seal the schedule as an ordinary authenticated ledger fact under legacy rules. Do not create a `pending_param` write during API submission.
4. Cancellation uses a separate domain tag, references the schedule digest, uses the same frozen 2-of-3 authority, and is accepted only strictly before the cutoff.
5. Readiness remains a separate unanimous frozen-clock acknowledgement; governance authorization does not substitute for clock readiness.
6. At `A`, every node derives activation solely from the sealed schedule, resolved anchor manifest, complete readiness certificate, and absence of a valid sealed cancellation.

This requires new typed entries and validation, but not a new group of authorities. A generic string-valued parameter is too permissive for the transition invariants.

The branch now contains a pure proposal-level reference implementation in `finality_migration.rs`. It canonicalizes schedule and cancellation as different action tags, binds chain ID, frozen governance root, nonce, and submission epoch, requires two distinct approvals from an explicitly supplied three-member set, and accepts an external replay set. It has no store/API/entry integration and therefore cannot schedule or activate anything.

## What binding `S..A-1` means

In plain language: `S` is where everyone takes the agreed snapshot, but the old chain continues running until the switch at `A`. Those intervening legacy epochs must not disappear from the bridge.

The first v1 certificate at `A` should therefore commit to both:

- the scheduled anchor manifest at `S`; and
- an ordered `legacy_bridge_root` covering every canonical legacy block/outcome from `S+1` through `A-1`, plus the direct parent hash at `A-1`.

For example, with `S=100` and `A=120`, clocks acknowledge the state at 100 during the readiness window. At epoch 120 they also hash, in order, epochs 101 through 119. If one clock has a different block at 113, its bridge root and first v1 commitment differ, so the network refuses to certify rather than hiding the old divergence.

Readiness does **not** certify epochs that have not happened yet. It certifies the schedule, anchor, software readiness, and frozen cohort. The first v1 vote supplies the final binding for the intervening legacy sequence.

The bridge leaves those epochs labeled legacy. It does not retroactively claim that legacy seals were state-binding v1 certificates. Its purpose is continuity and omission detection at the upgrade boundary.

The pure `legacy_bridge_root` reference rejects missing, reordered, or non-contiguous epochs and requires the supplied direct `A-1` parent to equal the bridge tail.

## Required gate additions

- Demonstrate that one council signature cannot schedule or cancel.
- Reject duplicate signer identity, wrong chain, wrong schedule digest, stale nonce, and any compiled-default fallback.
- Show API receipt alone creates no pending or activation state before sealing.
- Recompute authorization during deterministic replay from the frozen council/key snapshot.
- Change one disposable legacy block between `S` and `A-1`; prove the first v1 bridge digest changes and no certificate forms.
- Restart at `S`, midway through the readiness window, and at `A`; reproduce identical schedule, bridge, and activation decisions.

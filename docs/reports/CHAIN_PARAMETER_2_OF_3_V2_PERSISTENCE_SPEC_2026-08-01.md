# ChainParameterSet v2: true 2-of-3 persistence specification

Status: branch-only dormant schema/helpers; needs Shin + consensus/economy gate; not shipped.

## Existing behavior and broken assumptions

The current `ChainParameterSet` path authenticates one member of the three-name
governance list. That one signature writes:

```text
pending_param:{release_epoch}:{parameter_key}
```

The record embeds the complete entry as JSON. A later proposal for the same
release epoch and parameter overwrites the earlier record. At release, the drain
calls `apply_entry` to write `chain_param:{key}` and then deletes the pending key
in a separate operation.

Consequences:

- it is one-of-three authorization, not two-of-three;
- approvals do not bind a common immutable proposal or council snapshot;
- overwrite order can choose the winning value;
- parameter application and pending-record deletion are not crash-atomic;
- there is no durable consumed/outcome marker;
- restart after the parameter write but before delete reapplies the entry;
- council membership and posting keys are resolved from mutable current state;
- the legacy fallback council is implicit code, not a proposal-bound snapshot.

## V2 authority model

V2 is deliberately fixed to exactly three unique council accounts and two
distinct affirmative approvals. Each council snapshot contains:

```text
version = 2
threshold = 2
members = bytewise-sorted [account, posting_public_key[32]] x 3
```

The root is SHA-256 of a domain-separated fixed encoding. Freezing both account
and posting public key prevents a key rotation or mutable registry read from
changing which key verifies an already-open proposal.

The proposal ID binds:

```text
chain_id
parameter key
exact value bytes
proposer
submitted_epoch
activate_epoch
expires_epoch
council_snapshot_root
```

An approval signs a domain-separated message containing version, chain ID,
proposal ID, approving member and decision byte. This prevents copying a
signature between proposals, chains, identities or yes/no decisions.

## Exact storage schema

All IDs and roots below are lowercase 64-character SHA-256 hex.

| Key | Value and rule |
|---|---|
| `chain_param_v2:council:{snapshot_root}` | Immutable fixed encoding of the sorted three-member snapshot. Put-if-absent; existing bytes must match exactly. |
| `chain_param_v2:proposal:{proposal_id}` | Immutable fixed proposal encoding. Put-if-absent; collision with different bytes is fatal. |
| `chain_param_v2:approval:{proposal_id}:{member}` | Immutable public approval record containing decision, approval-entry hash and signature. One decision per snapshot member; duplicate identical entry is idempotent, different replacement is rejected. |
| `chain_param_v2:activate:{epoch_hex16}:{proposal_id}` | Immutable empty/index value for deterministic activation scanning. Created atomically with the proposal. |
| `chain_param_v2:outcome:{proposal_id}` | Immutable consumed marker/outcome containing applied epoch, proposal ID, key, value hash and sorted affirmative approval-entry hashes. |
| `chain_param:{parameter_key}` | Existing active parameter value. Updated atomically with the outcome. |

Parameter keys are restricted to `[a-z0-9_]+`, maximum 64 bytes, so a proposal
cannot escape the active parameter namespace. Council account names use the
existing lowercase/digit/hyphen/underscore subset.

Proposal, snapshot, approval and outcome records are retained for audit and
restart. They are not deleted during normal operation.

## Atomic consumption

At a sealed activation epoch, implementations scan the exact activation prefix,
sort proposal IDs bytewise, and process each proposal independently:

1. load immutable proposal and council snapshot;
2. recompute both hashes and require exact IDs;
3. reject if `outcome` already exists;
4. load at most one immutable approval per snapshot identity;
5. verify approval signatures against the frozen posting keys;
6. require at least two distinct affirmative snapshot members;
7. re-run parameter-specific bounds against the currently committed parameter;
8. commit one RocksDB `WriteBatch` containing both:
   - `Put(chain_param:{key}, exact_value)`;
   - `Put(chain_param_v2:outcome:{id}, outcome_bytes)`.

The batch is the consumption boundary. Proposal/index/approval records remain.
If the process crashes before the batch, neither active parameter nor outcome is
visible. If it crashes after, both are visible. Restart sees the outcome and
does not apply again.

Multiple proposals for the same parameter and activation epoch need an explicit
policy. Recommended rule: reject creation if an unexpired proposal already owns
the same `(key, activate_epoch)` index. Do not choose by arrival order or hash.
This requires a second immutable uniqueness key:

```text
chain_param_v2:key_epoch:{parameter_key}:{epoch_hex16} -> proposal_id
```

It must be written atomically with proposal/snapshot/activation-index creation.

## Feature-off behavior

`chain_param_v2_epoch = 0` means disabled. Before activation:

- v2 entry types are rejected before store access;
- no council snapshot, proposal, approval, index, outcome or shadow record is written;
- the legacy path remains byte-for-byte unchanged;
- pure helper computation is permitted only in tests/tools and has no store handle.

The dormant helper returns an empty mutation plan while disabled or before the
feature epoch. The test locks this zero-write contract.

V2 must not silently reinterpret legacy `pending_param:` records. They remain on
the legacy path. At activation, the gate must require that no due legacy record
is stranded; handling or cancelling outstanding legacy proposals is a Shin
decision recorded before activation.

## Restart behavior

On restart:

1. derive protocol mode only from the committed activation parameter;
2. scan due `activate:` indexes in byte order;
3. validate immutable records from scratch, including hashes/signatures;
4. skip any proposal with a matching outcome;
5. atomically consume any due, unexpired, approved proposal without an outcome;
6. never reconstruct approvals from mempool/network caches.

An outcome with no corresponding active parameter value, or an active value
change without its outcome in the same RocksDB snapshot, is corruption and must
halt v2 processing. It must not be “repaired” from local observations.

## Tests required before integration

Dormant pure helpers currently cover:

1. council insertion-order independence;
2. duplicate account/public-key rejection;
3. proposal ID binding value, epochs and snapshot;
4. approval binding proposal, member and decision;
5. feature off/pre-activation returns zero mutations;
6. exactly two distinct affirmative members create the two-write atomic plan;
7. duplicate identity and one-yes/one-no fail;
8. consumed marker blocks replay after restart;
9. fixed storage keys and namespace-escape rejection.

Integration must additionally test:

1. signatures resolve only against frozen snapshot keys;
2. proposal/snapshot/index/key-epoch creation is one batch;
3. parameter/outcome consumption is one batch with injected crash points;
4. restart before and after each batch boundary;
5. identical duplicate entries are idempotent; conflicting replacements fail;
6. two competing values cannot claim the same key/activation epoch;
7. expired and insufficiently approved proposals never mutate the active value;
8. legacy feature-off execution produces zero v2 keys;
9. three nodes receiving entries in different arrival orders produce identical
   stored records, approval set, activation order and outcome bytes;
10. council rotation affects only proposals created under the new snapshot;
11. parameter-specific safety bounds are checked both at proposal validation and
    again at activation against current committed state;
12. x86_64/aarch64 raw snapshot, proposal, approval and outcome bytes match.

## Dormant implementation in this branch

`chain_param_v2.rs` supplies fixed encodings, council/proposal hashes, approval
messages, key builders and a pure activation mutation planner. It has no store
handle, entry/API wiring, signature verification or activation switch. The
consensus metadata root allowlist includes `chain_param_v2:` so future gated
records cannot escape the state commitment.

No legacy code or live state was changed.

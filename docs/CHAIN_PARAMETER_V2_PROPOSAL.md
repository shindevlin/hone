# Chain parameter v2 authorization proposal

Status: dormant branch-only protocol proposal from authenticated `07ed9d39`; needs Shin and the consensus gate; not shipped.

## Purpose

The current `ChainParameterSet` accepts one signature from the three-member governance council even though genesis documents a 2-of-3 rule. Its signing message also omits nonce and submission epoch. This proposal defines a future v2 replacement without changing the legacy path or its defaults.

## V2 rule

A parameter set or cancellation has fixed canonical bytes binding:

- domain and action type (`Set` and `Cancel` are distinct);
- chain ID;
- parameter key and value, or the exact set-proposal digest being cancelled;
- governance nonce;
- submission epoch; and
- frozen governance-council root.

Validation requires two distinct signatures from an explicitly supplied frozen three-member council. Signature verification resolves each posting key through the frozen registry snapshot. The proposal carries neither public keys nor fallback identities.

The set becomes eligible exactly two epochs after submission. A cancellation must independently satisfy the same 2-of-3 verifier, reference the exact set digest, use the same chain and frozen council root, and be submitted before release.

## Compatibility boundary

`ParameterV2Gate::OFF` is the only default in this branch. No API, store, transaction, block, clock, parameter-drain, or legacy `ChainParameterSet` behavior changed. Future integration needs a coordinated activation epoch and must never combine legacy single-signature approval with v2 approvals.

Before activation, legacy behavior must remain byte-identical. At and after activation, generic legacy parameter sets must be rejected rather than silently interpreted as v2.

## Persistence requirements for later integration

The pure verifier accepts authoritative inputs but does not persist them. A later gated integration must atomically persist the sealed proposal digest and consumed governance nonce, freeze council identities and posting keys from certified state, and apply/cancel only from sealed ledger facts. API submission must not create pending consensus state.

The council-state key must fail closed when missing or malformed; `governance_keys()` compiled defaults must not be used by v2.

## Adversarial coverage

Tests cover:

- feature gate disabled by default;
- fewer than two approvals;
- duplicate identities;
- wrong chain, key, value, nonce, epoch, or action using otherwise valid signatures;
- digest and nonce replay;
- absent council and mismatched council root;
- exact two-epoch release;
- timely valid cancellation;
- late, cross-chain, and wrong-authority cancellation;
- non-canonical keys and oversized values.

These tests exercise pure protocol decisions only. Store atomicity, replay, cross-architecture wire locks, and mixed-version behavior remain mandatory integration gates.

# Account multisig and treasury disbursement v1

Status: dormant branch-only proposal from authenticated `07ed9d39`; needs Shin and the full gate; not shipped.

## General account authority

`AccountMultisigPolicyV1` supports N-of-M policies for owner and active actions. The canonical action envelope binds chain ID, account, authority role, exact action kind and payload hash, nonce, expiry epoch, and complete policy root. Approval identities must be distinct policy members, and their signatures must be verified against registry-resolved keys. A successful action digest becomes its replay marker.

The protocol gate defaults off. This branch has no account, API, transaction, storage, or replay-marker integration.

## Initial treasury policy

The initial frozen treasury policy is exactly 2-of-3:

- `shindevlin`
- `natoshisakamoto`
- `josh`

No one member can disburse alone. Any recipient is valid—including a council member or Shin—provided two distinct council signatures approve the exact recipient, amount, purpose, nonce, expiry, chain, and policy. Purpose is mandatory.

This is an explicit initial policy, not a fallback used when state is missing. Runtime integration must freeze the policy as a certified chain fact and resolve signer keys from that snapshot.

## Atomic outcome

After authorization and balance checks, the pure planner returns one `TreasuryAtomicOutcomeV1` containing:

- treasury debit;
- recipient credit and both resulting balances;
- public purpose;
- exact replay marker.

Future storage integration must commit debit, credit, outcome record, and replay marker in one atomic transaction. Partial writes or “fee afterward” behavior are forbidden. The pure planner performs checked subtraction and addition but does not write state.

## Community transition

`TreasuryCommunityPolicyTransitionV1` explicitly binds current and successor policy roots, future activation epoch, chain, nonce, and expiry through an owner-authority action. It does not define who the future community members are or activate them. The current certified owner policy must authorize a later transition, and the new policy cannot take effect retroactively.

## Gate requirements

- Cross-chain, altered payload, nonce, role, policy, and expiry attacks fail.
- Duplicate, outsider, insufficient-threshold, and replay approvals fail.
- Self-recipient disbursement still requires an independent second signer.
- Empty purpose, insufficient treasury balance, and recipient overflow fail without a partial outcome.
- Restart/replay persists exactly one outcome and replay marker atomically.
- Feature off produces no new writes or changes to legacy account/treasury behavior.
- Policy transition is future-only and cannot be combined with the disbursement it authorizes.

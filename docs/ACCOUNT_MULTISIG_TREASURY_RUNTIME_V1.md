# Account Multisig and Treasury Runtime V1

Status: branch-only, consensus-adjacent, default OFF. Needs Shin and the coordinated gate before activation.

## What this branch implements

- A general account owner/active N-of-M policy installation entry and HTTP read/install surfaces.
- Owner-key authorization for first policy installation, bound to the HONE domain, chain ID, account, role, threshold, ordered member set, and policy version.
- Registry-account membership with distinct registered public keys. Duplicate accounts or two accounts sharing one key cannot satisfy a threshold.
- A treasury disbursement ledger entry and HTTP submission surface.
- The initial treasury active policy is exactly 2-of-3: `shindevlin`, `natoshisakamoto`, and `josh`.
- Any distinct valid pair may approve any existing recipient, including `shindevlin`.
- Every treasury action binds domain, chain, treasury account, active role, action kind, payload, amount, recipient, mandatory purpose, nonce, expiry, and policy root.
- Replay prevention and a public outcome record.
- One RocksDB batch commits treasury debit, recipient credit, replay marker, and outcome together.

## Activation

The runtime rejects both policy installation and treasury disbursement unless
`chain_param:account_multisig_v1_epoch` exists and the entry epoch is at or after it.
The parameter is absent by default. This branch does not schedule it, migrate funds,
alter the live treasury, or provide a deployment artifact.

## Deliberate limits

- V1 policy installation is first-policy-only. Replacement and community-policy transition remain separately gated work so a single legacy key cannot silently replace an installed multisig.
- This branch provides the general persisted N-of-M authority primitive. Additional action kinds must explicitly consume that authority; they do not inherit it implicitly.
- The protocol treasury account cannot pay itself, which closes a same-key atomic-batch mint edge case.
- Recipients must already exist on-chain.

## Gate requirements

Run serialization compatibility, replay/restart, two-node deterministic replay, failed-write injection, and full three-clock gate tests before considering an activation epoch. Legacy history must remain legacy and must not be relabeled.

---
title: Sealed inference-stream purchase V1
date: 2026-08-01
status: branch-only, default-OFF, needs Shin + gate, not deployed
base: ca03af50
---

# Result

After activation, `/api/inference/stream` no longer performs a local balance
debit and treasury credit. A caller first submits a signed
`InferenceStreamPurchase` ledger entry. Its canonical message binds:

- chain ID;
- request ID and paying account;
- SHA-256 of the exact prompt bytes;
- model;
- exact 1,000-hunit amount;
- epoch and account nonce.

The account's active key must sign. This validation also occurs in
`Chain::apply_entry`, not only the HTTP transaction gate, so direct application
cannot bypass signature, activation, amount, nonce, balance, or replay checks.

# Atomic settlement and serving

One RocksDB batch writes the payer's reduced balance, canonical
`__treasury__` increased balance, sealed receipt, and bumped account nonce.
Preflight and batch are protected by a shared process lock. A duplicate request
ID is rejected, including after restart. The transfer conserves native supply.

The streaming API requires a receipt matching bearer account, request ID,
prompt hash, model, amount, activation epoch, and canonical treasury. It also
requires an explicit finality fact. A block by itself is only inclusion and does
not authorize service. Before Finality V1, the canonical epoch metadata must
record `finalized=true` with quorum at least two. At/after the Finality V1
activation epoch, legacy metadata is insufficient: the namespaced certificate
and outcome marker must exist and the outcome must bind the exact persisted
block and certificate hashes.

Serving is deliberately idempotent. Recording “served once” as a local HTTP
mutation would diverge between nodes and restarts and would let a failed stream
consume payment. A matching sealed purchase may therefore retrieve the same
inference request again. Any metered retry policy must be a separate signed
ledger action, not browser/node-local state.

# Legacy and activation

The gate is `chain_param:inference_stream_purchase_epoch`. Missing or zero keeps
the prior API debit/credit behavior unchanged. At and after a positive
activation epoch, only sealed matching receipts serve. Malformed activation
state fails closed at the API, and purchase entries reject unless their epoch is
at/after activation.

No activation value, runtime deployment, live chain state, or account key was
used or changed by this branch.

# Verification

Focused tests cover native-supply conservation, canonical treasury receipt,
atomic nonce/settlement, exact replay, signed-field mutation, forged direct
apply, restart persistence, gate-OFF behavior, and a locked canonical signing
vector. They also prove included-but-nonfinal requests are refused, legacy
quorum finality permits service, restart preserves authorization, and a V1 epoch
cannot use legacy finality in place of its bound certificate/outcome. Local
compilation is evidence only and is not a deployable artifact.

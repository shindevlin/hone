# Proof of Service V1

Status: pure `hone-types`, default OFF; no runtime, state, API, reward, or activation.

The protocol proves demand-backed container service, not self-reported uptime. A
customer request binds the chain, customer/provider, nonce, image and config
commitments, request digest, service epoch, challenge seed, and finalized witness
registry snapshot. Conflict-free witnesses are deterministically hash-sampled.
Customer and witness receipts bind the request, response hash, measured latency,
and observation epoch. The provider cannot receipt its own service.

An available proof requires the customer receipt plus the non-draconian witness
threshold: 3→2, 4→2, 5→3, 6→3. Missing customer demand, inadequate receipts, or
failed quorum records unavailable/non-final and produces no payout weight. Receipt
replay/equivocation, inconsistent response hashes, false roles, non-panel
witnesses, and receipts outside the epoch window fail closed.

The returned payout object is only a deterministic weight plan; it moves no
tokens. Weight is derived from median receipt latency after a proof succeeds.

## Explicit trust assumptions

- the customer request is an authentic on-chain signed action;
- the registry snapshot and challenge beacon are finalized and unpredictable
  before provider response;
- the required customer+witness threshold is not colluding with the provider;
- receipt latency is a signed observation, not validator-remeasured network time;
- image/config digests identify bytes but do not prove their safety or usefulness;
- service demand can be Sybil-manufactured unless customer cost/stake rules exist.

## Unresolved policy

Panel size (proposed 3), receipt window (10 epochs), maximum latency (30 seconds),
registry eligibility/reputation, beacon/finality source, request price/stake,
witness compensation/slashing, geographic/network diversity, collusion handling,
proof aggregation, payout curve, and retention are all unapproved placeholders.

Tests cover no-customer/no-reward, even quorum, binding, deterministic conflict
sampling, replay/equivocation, inconsistent response, self-receipt, late receipt,
and threshold behavior. Nothing authorizes deployment.

# Freeport Escrow V1

Status: pure `hone-types` transition planner, default OFF. It has no ledger,
storage, API, token movement, deployment, or activation.

The state machine covers listing inventory, reservation, funding, encrypted
delivery commitment, buyer acceptance, dispute opening, deadline timeout,
cancellation/refund, and terminal settlement. Every action consumes the next
order nonce and checks an explicit buyer/seller/either-party/protocol-outcome
authorization role. Invalid and terminal-state transitions fail closed.

Every returned plan is intended for one atomic database batch. Its buyer, seller,
treasury, and escrow deltas sum to zero. Reservation removes inventory; every
refund/cancellation restores it; successful fulfillment consumes it. Settlement
fees use integer basis points, are capped at the proposed 10%, and are accepted
only at or after their declared effective epoch.

Disputes integrate with `EvidenceDisputeV1` only through its typed outcome. The
escrow planner never reads ballots or grades evidence. Tie and no-quorum outcomes
cannot settle. The opening actor is bound as claimant, so claimant/respondent
outcomes map deterministically to buyer refund or seller settlement. A dispute-open
transition makes concurrent acceptance invalid under serialized state application.

## Unresolved policy

Maximum fee, fee recipient, reservation/funding/delivery windows, inventory model
for multi-order listings, cancellation rights/costs, partial fulfillment, shipping
proof, dispute deposits, seller-win fee treatment, timeout direction, appeal hold,
and garbage-collection periods require Shin and gate decisions.

Tests cover the complete happy path, all refund paths, balance/inventory
conservation, dispute/accept race, typed non-final rejection, claimant mapping,
authorization matrix, nonce replay, fee bounds/effective epoch, deadlines, empty
delivery commitments, and terminal-state rejection.

This branch depends on the pure EvidenceDisputeV1 proposal and authorizes no live use.

# Treasury routing correction

Status: branch-only correction from authenticated `07ed9d39`; needs Shin and the consensus gate; not shipped. No existing balance is moved.

## Fault

The canonical system treasury is `__treasury__`, but four future-credit paths used the ordinary account literal `treasury`:

- inference streaming fee;
- tracker claim fee;
- tracker found-bounty 10% share; and
- tracker subscription 15% share.

The 0.1% epoch reserve already used `TREASURY_ACCOUNT`. The stake exemption instead exempted the wrong literal account.

## Correction

All future treasury credit sites now reference `TREASURY_ACCOUNT`. The stake exemption references that same canonical constant. Source-specific pure routing helpers centralize integer splits and conservation tests:

- inference fee: 100% treasury;
- tracker claim fee: 100% treasury;
- found bounty: 70% finder, 20% observer pool, remainder (10% at exact percentages) treasury;
- subscription: 50% observers, 15% treasury, remainder (35%) recycle;
- epoch reserve: 0.4% testnet and 0.1% treasury, each bounded by its carve.

Remainders are assigned explicitly so every source amount is conserved under integer division.

## Transition diagnostics, not migration

`GET /api/supply` now reports canonical `treasury_hunits`, `legacy_treasury_hunits`, their combined amount, and whether a legacy migration remains. Both aliases count as reserves when calculating circulating supply.

This route is read-only presentation and does not mutate consensus state. It does not transfer, merge, debit, or credit either account. Any later migration of an existing legacy balance requires its own authenticated treasury action, branch, gate, and Shin approval.

The inference streaming endpoint is different: its fee debit/credit is an immediate local API mutation rather than a sealed ledger entry. This patch corrects only its destination. It does not make that fee consensus-replayed or crash-atomic; that pre-existing trust-boundary problem remains separately gated work.

## Gate

- Run all source conservation tests across boundary and rounding values.
- Replay tracker entries on multiple disposable nodes and compare canonical balances.
- Confirm feature branch never changes either pre-existing treasury balance on startup.
- Verify the supply diagnostic includes both aliases without double-counting circulating supply.
- Separately decide whether the local inference fee should become a signed, sealed entry before deployment.

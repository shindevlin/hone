# household-trust-1126: hand-in for Josh

Status: code complete on this branch, not activated. Nothing in this document changes chain behaviour.

## 1. Activation epoch

- `HOUSEHOLD_FROM_EPOCH` is **426,000** (proposed, about 48 h out). Defined in `rust/hone-node/src/usefulness.rs`.
- The storage-cap order `storage-cap-1123b` is in state `killed` on Ferryman. No activation epoch is recorded there, and nothing in `_project/decisions.md` sets one.
- Open for Josh: pick one epoch for both orders, or two. The usefulness rules say it may equal the storage-cap epoch. No value has been agreed, so none is set here.

## 2. Other owners to reset (rule 5)

- Candidate rule: `trust_reset_candidates` in `usefulness.rs`. An owner (other than `josh`) is a candidate when they have negative trust, at least one voided claim, and every voided claim was contradicted only by members of their own household.
- The list is **not computed**. It needs the live chain state at activation, and the working copy has no node data.
- How to compute it: on a node at or after the activation epoch, read `utrust:*` and `uclaim:*` from the store and run `trust_reset_candidates`. The sweep runs automatically one day after activation and records its result in `utrust_sweep`.
- Josh to confirm the list from `utrust_sweep` before any node upgrade.

## 3. Before release

- Josh approves the activation epoch(s) and the reset list above.
- Node upgrades wait for Josh's approval.

# HONE economy and authorization broken-assumption audit

Date: 2026-07-31  
Scope: canonical `fix/finalizer-determinism` at `07ed9d39`  
Method: offline source review and local characterization tests only  
Status: branch-only proposal; needs Shin + gate, not shipped

No node, network, wallet, key material, or live chain state was used. Test keys are
deterministic throwaway values created inside temporary databases.

## Executive result

The static emission schedule does sum to the 42,000,000 HONE ceiling, and its existing
boundary tests are sound. The larger state machine does not yet preserve every assumption
made around that schedule. Four reproduced state transitions and five source-level
accounting issues need resolution before the implementation can be described as enforcing
the whitepaper's economic and authorization invariants.

## Reproduced broken assumptions

### 1. Key rotation is not an authenticated state transition (critical)

Assumption: only existing account authority can install or rotate a role key, and role/key
values are structurally valid.

Observed behavior: `validate_and_apply` skips authentication when an account has no owner
or posting key. `Chain::apply_entry` also creates a missing account, accepts any free-form
role, accepts any string as a public key, and writes it directly into `keys[role]`.

The tests reproduce both an unsigned owner-key installation on a keyless account and an
arbitrary role containing a malformed key. This is the same state-machine class implicated
by the posting-key anomaly. A safe correction must define the six roles, validate 32-byte
ed25519 public-key hex, forbid creation through `AccountUpdateKey`, require owner authority
for privileged role changes, and permit any legacy posting-only recovery path only as an
explicit narrowly-scoped transition.

### 2. Fee collection is not atomic with the paid operation (high)

Assumption: every post-grace user entry pays `base_fee × entry_weight` to recycle.

Observed behavior: preflight checks only `balance >= fee`, not `balance >= economic debit +
fee`. The entry is applied first; the fee debit is then best-effort and its error is ignored.
A valid transfer of the payer's entire balance therefore commits while recycle receives no
fee. The characterization test reproduces this on a post-grace epoch.

The debit, credit, nonce, fee, and recycle counter need one atomic write batch/transaction.
At minimum, affordability must cover the operation and fee together, but preflight alone
does not solve crash atomicity.

### 3. Sensor registration attribution is not bound to its signer (high)

Assumption: the declared sensor owner authorized registration.

Observed behavior: `SensorRegister` and `GatewayHeartbeat` verify the `signed_by` posting
key but do not require `signed_by == owner`. The stored registration takes `owner` from the
entry. The test reproduces a correctly signed registration whose signer and persisted owner
differ.

`SensorDataCommit` and `SensorKeyRegister` have stronger owner binding; registration and
gateway heartbeat should use the same rule. This matters because registration subsequently
constrains commit ownership and location-based reward eligibility.

### 4. A finalized epoch reward is not crash-atomic (critical)

Assumption: each finalized epoch's reward/recycle/decay state transition applies exactly
once.

Observed behavior: `emit_epoch_rewards` performs many independent RocksDB mutations. Only
after it returns does the driver write `epoch_finalized_done:{epoch}`. A process failure
between any credit and that final marker leaves partial state with no durable indication of
which mutations landed. Restart replays the whole epoch, duplicating the landed credits and
potentially producing a different state root from peers. Individual reward entries have no
per-epoch idempotency guard; the source itself notes this.

The whole epoch transition—including every payout, recycle movement/counter, EMA update,
decay, and completion marker—needs one atomic batch, or every constituent mutation needs a
stable idempotency key and recovery protocol.

### 5. Private authorization neither gates transfers nor protects group policy (critical)

Assumption: a configured M-of-N group authorizes a corresponding high-value transfer and
only group authority can amend membership or threshold.

Observed behavior: ordinary `Transfer` never reads a private-authorization group or approval
record. `PrivateAuthApprove` only finalizes an independent record keyed by caller-supplied
`tx_hash`; no transfer execution path consumes that record. Separately, every
`PrivateAuthEnroll` unconditionally overwrites `threshold_m` and `threshold_n`. Validation
does not bind `signed_by == member` and does not require an existing group's threshold to
authorize its own amendment. The characterization test shows a 2-of-3 declaration becoming
1-of-1 even while two members remain stored.

This feature is currently metadata, not a transfer control. Until a complete policy model
binds a canonical transfer hash, group owner/admin authority, membership, immutable approval
snapshot, nonce, expiry, and one-time execution, UI/API text must not imply that it protects
funds.

## Source-level broken assumptions requiring regression tests

### 6. The 2FA check does not bind the recovered wallet to the linked proof (high)

`check_slot_2fa` recovers an address and loads the stored chain proof, but never compares
the recovered identity with the committed linked identity. It explicitly discards both as
`let _ = (recovered, proof)`. Thus the implemented condition is “a valid signature plus
some proof exists,” not “the linked second factor signed this entry.” A test requires a
supported external-chain fixture and should be added with the correction.

### 7. Treasury accounting is split across incompatible account names (high)

The canonical treasury is `__treasury__`, and `/api/supply` reads it. Tracker claims,
tracker confirmations, subscription settlement, and other paths credit literal `treasury`
instead. Those balances are omitted from the advertised treasury total and may not receive
system-account exemptions. All value paths must use `TREASURY_ACCOUNT`; a migration plan is
required for any existing public balance under the legacy name, but this branch performs no
state correction.

### 8. Whitepaper reserve and slash splits do not match implementation (decision required)

Whitepaper §1.2 assigns the mandatory reserve as 1.5% recycle and 0.5% testnet. Current code
routes the full 2% reserve to recycle, then carves testnet 0.4% and treasury 0.1% from gated
earnings. Whitepaper §1.2.2 says slash proceeds are 80% recycle, 10% reporter, 10% legal;
`slashing.rs` implements a 50/50 reporter/recycle split and no legal share. These may be
later policy decisions, but one normative specification must be selected and locked by
conservation tests.

### 9. Several consensus arithmetic paths are not overflow-total (medium)

Examples include `epoch + UNBONDING_EPOCHS`, `prev_amount + amount`, `+=` aggregation of
fee flows and pool scores, and EMA products performed as `u64`. Some nearby paths correctly
use `u128`, checked, or saturating arithmetic, but the policy is inconsistent. Debug builds
can panic while optimized builds wrap on unchecked addition, creating architecture/build-
profile-dependent behavior. Consensus arithmetic should use checked `u128` intermediates
and deterministic rejection or saturation chosen per invariant.

### 10. The supply ceiling is schedule-derived, not globally enforced (medium)

`block_reward_at` is capped and its existing tests prove the schedule totals exactly
`SUPPLY_CAP_HUNITS`. `Store::credit`, however, has no native-token ceiling guard. Correctness
therefore depends on every mint-like call site remaining privileged and budget-conserved.
The reward function is currently budget-oriented, but ignored credit errors, fragmented
system accounts, and non-atomic replay weaken that composition argument. Add an independent
post-state invariant over balances + stake + escrow and assert it after every finalized
epoch in the disposable gate.

## What still holds

- `block_reward_at` is monotonic at the boundary and its cumulative schedule reaches, but
  does not exceed, `SUPPLY_CAP_HUNITS`.
- Transfer nonce replay is defended in both validation and apply paths.
- Stake addition uses checked arithmetic and ordinary unstake checks available stake.
- Sensor commits bind reward owner to `signed_by`, pin an enrolled device key to its owner,
  cap reading count, and overwrite the same `(epoch, sensor_id)` state key rather than
  multiplying duplicate score records.
- Privileged reward variants are rejected by the external validation entry point.

## Required gate additions

1. Atomic-crash test that terminates after each mutation boundary of epoch reward apply and
   proves restart yields one identical state root.
2. Property test that every successful economic entry conserves native value, except a
   separately measured schedule issuance delta.
3. Property test that `balances + stake + unbonding + escrow` never exceeds the scheduled
   cumulative issuance and never loses value during pure transfers.
4. Role-transition matrix covering missing account, keyless legacy account, posting-only
   legacy account, full six-role account, malformed role/key, and owner/posting signatures.
5. Sensor ownership matrix covering registration, key enrollment, key rotation/revocation,
   commit, gateway attribution, duplicate commit, and rejected-signature no-mutation.
6. Treasury/recycle path enumeration requiring every system destination to equal its
   canonical constant and every split to sum exactly to its debit.

## Local evidence

Characterization tests live in `rust/hone-node/src/tx.rs` under the `audit_` prefix. A pass
means the current broken behavior was reproduced; it does not approve that behavior.

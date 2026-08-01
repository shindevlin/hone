# CF_META classification and treasury audit

Status: branch-only source audit; no live state inspected; needs Shin + gate; not shipped.

Base: `07ed9d391fd718475d6b2219e1196178c907ed58`

## Result

`CF_META` is not one kind of state. It currently mixes deterministic ledger state, rebuildable indexes, node-local observations, transport credentials, API credentials, sidecar state and unresolved transition inputs. Hashing the whole column family would guarantee false disagreement. Hashing only the original four prefixes would fail to bind most ledger state.

The primitive now contains the exact unambiguous V1 allowlist in `CONSENSUS_META_PREFIXES_V1` and `CONSENSUS_META_KEYS_V1`. These families are written by `Chain::apply_entry`, its directly delegated deterministic handlers, or the deterministic epoch/reward driver. Their values affect validation, authorization, ownership, replay protection, rewards, balances or future state transitions.

Allowlisted values that parse as JSON are recursively canonicalized before
hashing; non-JSON binary values remain byte-exact. This prevents object insertion
order from creating false disagreement without changing binary protocol state.

Activation remains blocked by the unresolved families in this report—especially the node-local server key used by a ledger transition—and by split treasury accounting.

## Method

The audit searched every Rust source reference to `state_set`, `state_get`, `state_delete`, `state_scan_prefix`, `set_meta` and `get_meta`; followed key-builder functions; then traced writes back to one of:

1. `Chain::apply_entry` or a handler called directly by an entry arm;
2. deterministic epoch/reward processing;
3. a rebuildable projection of blocks/entries;
4. node startup, networking, HTTP, device, relay or sidecar code;
5. an unresolved mixture of those trust boundaries.

Classification is based on the write path, not the apparent name.

## Class A: include in V1

The code constant is normative. Grouped inventory:

| State purpose | Included families |
|---|---|
| Base validation/lifecycle | `alive:`, `nonce:`, `unbonding:`, `pending_transfer:`, `spam_gate:`, `token_approval:`, `api_key:`, `account_api_key:` |
| Clock/governance/epoch | `chain_param:`, `pending_param:`, `clock_reg:`, `epoch_validators:`, `epoch_node_seal:`, `epoch_seal_hash:`, `epoch_finalized_done:`, `epoch_entropy:`, `fork_evidence:`, `governance:` |
| Reward/reputation inputs | `mine:`, `storage_beat:`, `service_beat:`, `mempool_beat:`, `mempool_op:`, `sensor_commit:`, `infer_job:`, `infer_bid:`, `infer_votes:`, `infer_verify:`, `verify_claim:`, `verifier_rep:`, `node_rep:`, `fee_flow:`, `prune_ready:`, `ema_critical_mass:`, `layer_a:`, `coverage_report:`, `coverage_reporter_count:`, `coverage_cell:`, `testnet_op:` |
| Authorization/ownership/economic | `external_signer:`, `external_signer_nonce:`, `external_signer_spent:`, `device_claim:`, `delegation:`, `yield_config:`, `yield_stake:`, `role_opt:`, `role_stake:`, `wallet_family:`, `wallet_addr:`, `hw_claim:`, `hw_account:`, `sensor:`, `gateway:`, `sensor_devkey:` |
| Runtime/LinkGit/tracker/project | `runtime:`, `runtime_host:`, `runtime_job:`, `runtime_lease:`, `runtime_attest:`, `runtime_challenge:`, `runtime_slash:`, `linkgit:`, `tracker_sighting:`, `tracker_claim:`, `tracker_route:`, `tracker_sub_escrow:`, `tracker_lost_escrow:`, `tracker_found_report:`, `project:`, `project_task:` |
| Delegated entry handlers | `oracle_feed:`, `oracle_price:`, `oracle_rep:`, `session_listing:`, `agent_session:`, `vrf_round:`, `vrf:`, `ensemble_job:`, `slash:`, `clock_stake:`, `dbl_slash:`, `bridge_fund:`, `bridge_fund_tx:`, `bridge_wrap:`, `bridge_unlock:`, `unwrap:`, `agent_registry:`, `agent_credit:`, `agent_task:`, `agent_task_bid:` |
| Additional entry state | `ton_activation_intent:`, `phone_proofs:`, `phone_last_reward:`, `phone_work_used:`, `auction:`, `name_auction_active:`, `name_owner:`, `account_name:`, `freeport_owner:`, `private_auth_group:`, `private_auth_approval:`, `memory:`, `amber_pill:`, `amber_pill_id:` |
| Storage/compute/contracts | `phone_store_proof_used:`, `phone_store_stats:`, `finetune_escrow:`, `finetune_job:`, `computer_use_escrow:`, `computer_use_job:`, `blob_proof_used:`, `blob_serve_bw:`, `blob_serve_stats:`, `snapshot:`, `contract:`, `wasm:`, `system_contract:`, `hive_replica_commit:`, `hive_replica_rewarded:`, `sci_result:`, `cc_finality:` |
| Exact keys | `current_epoch`, `active_verifier_count`, `bridge_unlock_queue`, `genesis_first_sealed_epoch`, `genesis_gap_counted`, `genesis_gap_recycled`, `supply:recycled_cumulative` |

Two counterintuitive classifications are intentional:

- `api_key:` and `account_api_key:` are consensus state because `AccountApiKeySet` writes them through the ledger. Their plaintext design is a separate security defect; excluding them would not repair it and would leave replay/auth state unbound.
- `epoch_finalized_done:` is a local reward-driver marker today, but it controls whether issuance is applied again. It is therefore consensus-bearing even though the current reward transition is not crash-atomic.

## Class B: derived/rebuildable; exclude from V1

| Families | Evidence/reason |
|---|---|
| `txhist:`, `txglobal:` | Explorer indexes derived from ordered entries/blocks. The commitment already binds ordered entry bytes and block hash. |
| `entry_hash:` | Ingress dedup/index state; not ledger state. |
| `agent_session_turns:` | Read-only API projection; no consensus writer found. |
| `oracle_reports:`, `vrf_beacon:`, `vrf_commits:`, `vrf_reveals:` | API projection/legacy endpoint keys; canonical ledger handlers use `oracle_*`, `vrf_round:` and `vrf:`. |
| `git_repo:`, `git_issue:`, `git_issue_counter:`, `git_hook:`, `git_token:`, `git_token_account:` | REST LinkGit service state, distinct from ledger-applied `linkgit:` state. |
| `sci_job:`, `sci_blob:` | Scientific service work/blob storage; only `sci_result:` is written by a ledger entry. |

Derived data must be reproducible from certified blocks before pruning. If any consumer later uses a derived family to validate or price a ledger entry, that family must move to Class A in a new schema.

## Class C: node-local or secret-bearing; exclude from V1

| Families/keys | Evidence/reason |
|---|---|
| `monitor:`, `peer_announce:`, `clock_uptime:`, `last_seal_ts`, `healer:last_event` | Peer/timing/health observations. `clock_uptime:` is specifically known to vary by a node's observed seal set. |
| `matrix:`, `tor:`, `i2p:`, `lorawan:` | Transport session, identity or gateway state. `tor:private_key` must never enter a consensus proof. |
| `secret:`, `totp_active:`, `totp_backup:`, `totp_pending:` | Local confidential/authentication material. |
| `node:`, including `node:server_pubkey` | Startup-generated node-local server identity. This family is excluded, but its use by a ledger transition is a blocker described below. |
| `infer_input:`, `infer_output:`, `infer_verdict:`, `mine_queue:` | Local inference work products/queues. Canonical job, bid, vote and verify records are Class A. |
| `sensor_net:`, `sensor_readings:`, `sensor_reading_status:`, `sensor_strikes:`, `sensor_offence:`, `sensor_slash_pending:`, `sensor_last_gnss:` | HTTP/device-side acceptance and operational state; not replicated ledger state. Canonical `sensor:`, `sensor_devkey:` and `sensor_commit:` are Class A. |
| `miner_caps:`, `benchmark:`, `machine:`, `amd:`, `nvidia:`, `pci:`, `workgen:` | Local hardware/capability/work-generation state. |
| `rag_doc:`, `rag_index:`, `product:`, `storefront:` | Local service/sidecar content; no ledger-applied writer on the audited path. |
| `agent_verifier_pending:` | Local worker queue consumed into ledger verifier entries. |
| `phone_work:` | Locally issued work challenge; accepted work/replay counters are Class A. |

## Class D: unresolved/blocking

These cannot be safely added or ignored without a protocol decision:

| Family | Fault/blocker |
|---|---|
| `node:server_pubkey` → `agent_session:` | `main.rs` writes a local server public key at startup. `Chain::apply_entry(AgentSessionOpen)` reads it and passes it into the deterministic state handler. Identical certified entries can therefore produce different `agent_session:` state. Fix by carrying the selected server key in the signed entry or resolving it from an agreed registry snapshot; never from local startup state. |
| `clock_uptime:` | Updated from locally observed sealing participation and previously identified as non-agreed attendance. It influences reputation/reward reasoning. Do not commit or activate it; replace it with certificate-carried evidence first. |
| `clock_node:` | VRF registration uses this registry while clock consensus uses `clock_reg:`. The source does not establish one agreed writer/registry. Consolidate on the frozen validator registry before V1 activation. |
| `cc_nonce:`, `hone_claim:` signing domain, `ton_activated:`, `ton_relay_attempt:` | External-chain HTTP/relay replay state can trigger economic actions but is not established as replicated ledger state. External observation must become a signed ledger entry before these values can affect balances. |
| `account:` | Legacy ENS/account lookup in CF_META overlaps the authoritative CF_ACCOUNTS model. Remove/migrate or define a single authoritative representation. |
| `supply:` beyond `supply:recycled_cumulative` | Only the cumulative counter has an audited writer. Future supply keys require explicit field/schema review. |

Additional string families seen in source but not state-key families were rejected as regex noise: URL schemes (`http:`, `https:`, `eip155:`), hash/message domains (`sha256:`, `seal:`, `v1:`), hardware labels and log-format strings.

## Exact V1 recommendation

1. Keep the expanded Class A allowlist in this branch for shadow computation only.
2. Keep Class B and C excluded.
3. Do not integrate the primitive into sealing until every Class D transition is repaired or disabled at activation.
4. Add an allowlist version change whenever a new entry writes a new CF_META family. A CI inventory check should require an explicit classification for new state-key literals; regex alone cannot prove dynamically constructed keys.
5. Long-term, move consensus state into a dedicated column family or typed state registry. A string-prefix allowlist is a migration tool, not an ideal permanent state model.

## Treasury verification

The protocol constant is unambiguous:

```text
hone_types::TREASURY_ACCOUNT = "__treasury__"
```

The supply API, finalizer reserve handling and the explicit commitment field use that constant. However, four economic write paths credit a different account, literal `"treasury"`:

- `api.rs`: inference/HTTP fee credit;
- `chain.rs`: fee debit routing;
- `chain.rs`: bounty treasury share;
- `main.rs`: subscription treasury cut.

`STAKE_EXEMPT_ACCOUNTS` also names `"treasury"` rather than `"__treasury__"`. Another earnings path correctly credits `TREASURY_ACCOUNT`.

Therefore the answer is:

- canonical intended treasury: `__treasury__`;
- effective historical accounting: split between `__treasury__` and `treasury`;
- current explicit commitment `treasury` field: canonical `__treasury__` only;
- both balances are still bound by `balances_root` and `total_balances`, so value cannot disappear from the complete commitment;
- the explicit field and `/api/supply` can under-report effective treasury reserves while legacy `treasury` has a balance.

No economy write was changed in this branch. Correcting literals without a signed migration would strand the legacy balance and change emission/accounting behavior.

Recommended separate gated repair:

1. replace every future literal write with `TREASURY_ACCOUNT`;
2. fix the stake-exempt constant list;
3. define a signed, one-time migration entry moving the complete public balance from `treasury` to `__treasury__` at a named activation epoch;
4. make the migration idempotent and commit its marker;
5. gate conservation before/after and update `/api/supply` shadow output to show both accounts until migration finalizes.

This requires Shin + economy gate and is not part of the commitment primitive.

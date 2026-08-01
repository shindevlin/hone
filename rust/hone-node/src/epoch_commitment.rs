//! Deterministic, state-binding inputs for an epoch certificate.
//!
//! This module deliberately does not integrate with clock voting or activation.

use anyhow::{anyhow, Context, Result};
use sha2::{Digest, Sha256};

use crate::store::{Store, CF_ACCOUNTS, CF_BALANCES, CF_META, CF_STAKES};

pub const VERSION: u8 = 1;
pub const COMMITMENT_DOMAIN: &[u8] = b"HONE:EPOCH-COMMITMENT:V1";
pub const SIGNING_DOMAIN: &[u8] = b"HONE:EPOCH-COMMITMENT-SIGNATURE:V1";

const KV_ROOT_DOMAIN: &[u8] = b"HONE:KV-ROOT:V1";
const KV_LEAF_DOMAIN: &[u8] = b"HONE:KV-LEAF:V1";
const KV_NODE_DOMAIN: &[u8] = b"HONE:KV-NODE:V1";
const ENTRIES_ROOT_DOMAIN: &[u8] = b"HONE:ORDERED-ENTRIES-ROOT:V1";
const ENTRY_LEAF_DOMAIN: &[u8] = b"HONE:ORDERED-ENTRY-LEAF:V1";
const ENTRY_NODE_DOMAIN: &[u8] = b"HONE:ORDERED-ENTRY-NODE:V1";

/// Exact CF_META prefixes whose values influence base consensus decisions.
///
/// Everything else is excluded until it receives schema review. In particular,
/// local transport/session keys (`monitor:`, `matrix:`, `tor:`, `i2p:`), caches,
/// peer observations, `last_seal_ts`, and `clock_uptime:` must never enter a
/// consensus digest merely because they happen to share CF_META.
pub const CONSENSUS_META_PREFIXES_V1: &[&str] = &[
    // Base transaction validation and lifecycle.
    "alive:",
    "nonce:",
    "unbonding:",
    "pending_transfer:",
    "spam_gate:",
    "token_approval:",
    "api_key:",
    "account_api_key:",
    // Clock, governance, epoch evidence and activation parameters.
    "chain_param:",
    "pending_param:",
    "clock_reg:",
    "epoch_validators:",
    "epoch_node_seal:",
    "epoch_seal_hash:",
    "epoch_finalized_done:",
    "epoch_entropy:",
    "fork_evidence:",
    "governance:",
    // Reward eligibility and deterministic epoch observations.
    "mine:",
    "storage_beat:",
    "service_beat:",
    "mempool_beat:",
    "mempool_op:",
    "sensor_commit:",
    "infer_job:",
    "infer_bid:",
    "infer_votes:",
    "infer_verify:",
    "verify_claim:",
    "verifier_rep:",
    "fee_flow:",
    "prune_ready:",
    "ema_critical_mass:",
    "layer_a:",
    "node_rep:",
    "coverage_report:",
    "coverage_reporter_count:",
    "coverage_cell:",
    "testnet_op:",
    // Entry-applied ownership, authorization and economic state.
    "external_signer:",
    "external_signer_nonce:",
    "external_signer_spent:",
    "device_claim:",
    "delegation:",
    "yield_config:",
    "yield_stake:",
    "role_opt:",
    "role_stake:",
    "wallet_family:",
    "wallet_addr:",
    "hw_claim:",
    "hw_account:",
    "sensor:",
    "gateway:",
    "sensor_devkey:",
    // Entry-applied protocol/application state delegated from Chain::apply_entry.
    "runtime:",
    "runtime_host:",
    "runtime_job:",
    "runtime_lease:",
    "runtime_attest:",
    "runtime_challenge:",
    "runtime_slash:",
    "linkgit:",
    "tracker_sighting:",
    "tracker_claim:",
    "tracker_route:",
    "tracker_sub_escrow:",
    "tracker_lost_escrow:",
    "tracker_found_report:",
    "project:",
    "project_task:",
    "oracle_feed:",
    "oracle_price:",
    "oracle_rep:",
    "session_listing:",
    "agent_session:",
    "vrf_round:",
    "vrf:",
    "ensemble_job:",
    "slash:",
    "clock_stake:",
    "dbl_slash:",
    "bridge_fund:",
    "bridge_fund_tx:",
    "bridge_wrap:",
    "bridge_unlock:",
    "unwrap:",
    "agent_registry:",
    "agent_credit:",
    "agent_task:",
    "agent_task_bid:",
    "ton_activation_intent:",
    "phone_proofs:",
    "phone_last_reward:",
    "phone_work_used:",
    "auction:",
    "name_auction_active:",
    "name_owner:",
    "account_name:",
    "freeport_owner:",
    "private_auth_group:",
    "private_auth_approval:",
    "memory:",
    "amber_pill:",
    "amber_pill_id:",
    "phone_store_proof_used:",
    "phone_store_stats:",
    "finetune_escrow:",
    "finetune_job:",
    "computer_use_escrow:",
    "computer_use_job:",
    "blob_proof_used:",
    "blob_serve_bw:",
    "blob_serve_stats:",
    "snapshot:",
    "contract:",
    "wasm:",
    "system_contract:",
    "hive_replica_commit:",
    "hive_replica_rewarded:",
    "sci_result:",
    "cc_finality:",
];

/// Exact foundational keys which are consensus state but have no key family.
pub const CONSENSUS_META_KEYS_V1: &[&str] = &[
    "current_epoch",
    "active_verifier_count",
    "bridge_unlock_queue",
    "genesis_first_sealed_epoch",
    "genesis_gap_counted",
    "genesis_gap_recycled",
    "supply:recycled_cumulative",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoreRootsV1 {
    pub accounts_root: [u8; 32],
    pub balances_root: [u8; 32],
    pub stakes_root: [u8; 32],
    pub consensus_metadata_root: [u8; 32],
    pub total_balances: u128,
    pub total_stakes: u128,
    pub recycle_fund: u64,
    pub recycled_cumulative: u128,
    pub treasury: u64,
    pub testnet_fund: u64,
}

impl StoreRootsV1 {
    /// Aggregate root used in the v1 block header. It excludes the block hash,
    /// so block construction and the outer epoch commitment are acyclic.
    pub fn digest(&self) -> [u8; 32] {
        let mut bytes = Vec::with_capacity(32 * 4 + 16 * 3 + 8 * 3);
        for root in [
            self.accounts_root,
            self.balances_root,
            self.stakes_root,
            self.consensus_metadata_root,
        ] {
            bytes.extend_from_slice(&root);
        }
        bytes.extend_from_slice(&self.total_balances.to_be_bytes());
        bytes.extend_from_slice(&self.total_stakes.to_be_bytes());
        bytes.extend_from_slice(&self.recycle_fund.to_be_bytes());
        bytes.extend_from_slice(&self.recycled_cumulative.to_be_bytes());
        bytes.extend_from_slice(&self.treasury.to_be_bytes());
        bytes.extend_from_slice(&self.testnet_fund.to_be_bytes());
        hash_parts(b"HONE:STORE-ROOTS:V1", &[&bytes])
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EpochCommitmentV1 {
    pub chain_id: String,
    pub epoch: u64,
    pub previous_outcome_hash: [u8; 32],
    pub validator_snapshot_root: [u8; 32],
    pub ordered_entries_root: [u8; 32],
    pub block_hash: [u8; 32],
    pub accounts_root: [u8; 32],
    pub balances_root: [u8; 32],
    pub stakes_root: [u8; 32],
    pub consensus_metadata_root: [u8; 32],
    pub total_balances: u128,
    pub total_stakes: u128,
    pub recycle_fund: u64,
    pub recycled_cumulative: u128,
    pub treasury: u64,
    pub testnet_fund: u64,
}

impl EpochCommitmentV1 {
    pub fn from_store_roots(
        chain_id: String,
        epoch: u64,
        previous_outcome_hash: [u8; 32],
        validator_snapshot_root: [u8; 32],
        ordered_entries_root: [u8; 32],
        block_hash: [u8; 32],
        roots: StoreRootsV1,
    ) -> Self {
        Self {
            chain_id,
            epoch,
            previous_outcome_hash,
            validator_snapshot_root,
            ordered_entries_root,
            block_hash,
            accounts_root: roots.accounts_root,
            balances_root: roots.balances_root,
            stakes_root: roots.stakes_root,
            consensus_metadata_root: roots.consensus_metadata_root,
            total_balances: roots.total_balances,
            total_stakes: roots.total_stakes,
            recycle_fund: roots.recycle_fund,
            recycled_cumulative: roots.recycled_cumulative,
            treasury: roots.treasury,
            testnet_fund: roots.testnet_fund,
        }
    }

    /// Consensus wire bytes. Integer widths, endianness and field order are locked.
    pub fn encode(&self) -> Result<Vec<u8>> {
        let chain_id = self.chain_id.as_bytes();
        let chain_len = u32::try_from(chain_id.len()).context("chain id exceeds u32")?;
        let mut out =
            Vec::with_capacity(COMMITMENT_DOMAIN.len() + 1 + 4 + chain_id.len() + 8 + 8 * 32 + 64);
        out.extend_from_slice(COMMITMENT_DOMAIN);
        out.push(VERSION);
        out.extend_from_slice(&chain_len.to_be_bytes());
        out.extend_from_slice(chain_id);
        out.extend_from_slice(&self.epoch.to_be_bytes());
        for field in [
            self.previous_outcome_hash,
            self.validator_snapshot_root,
            self.ordered_entries_root,
            self.block_hash,
            self.accounts_root,
            self.balances_root,
            self.stakes_root,
            self.consensus_metadata_root,
        ] {
            out.extend_from_slice(&field);
        }
        out.extend_from_slice(&self.total_balances.to_be_bytes());
        out.extend_from_slice(&self.total_stakes.to_be_bytes());
        out.extend_from_slice(&self.recycle_fund.to_be_bytes());
        out.extend_from_slice(&self.recycled_cumulative.to_be_bytes());
        out.extend_from_slice(&self.treasury.to_be_bytes());
        out.extend_from_slice(&self.testnet_fund.to_be_bytes());
        Ok(out)
    }

    pub fn digest(&self) -> Result<[u8; 32]> {
        Ok(Sha256::digest(self.encode()?).into())
    }

    /// The bytes a clock will eventually sign. This is not a signing operation.
    pub fn signing_message(&self) -> Result<Vec<u8>> {
        let chain_id = self.chain_id.as_bytes();
        let chain_len = u32::try_from(chain_id.len()).context("chain id exceeds u32")?;
        let mut out = Vec::with_capacity(SIGNING_DOMAIN.len() + 1 + 4 + chain_id.len() + 8 + 32);
        out.extend_from_slice(SIGNING_DOMAIN);
        out.push(VERSION);
        out.extend_from_slice(&chain_len.to_be_bytes());
        out.extend_from_slice(chain_id);
        out.extend_from_slice(&self.epoch.to_be_bytes());
        out.extend_from_slice(&self.digest()?);
        Ok(out)
    }
}

impl Store {
    pub fn epoch_store_roots_v1(&self) -> Result<StoreRootsV1> {
        let accounts = self
            .commitment_entries(CF_ACCOUNTS)
            .into_iter()
            .map(|(key, value)| Ok((key, canonical_json_bytes(&value)?)))
            .collect::<Result<Vec<_>>>()?;
        let balances = self.commitment_entries(CF_BALANCES);
        let stakes = self.commitment_entries(CF_STAKES);
        let metadata = self
            .commitment_entries(CF_META)
            .into_iter()
            .filter(|(key, _)| is_consensus_meta_key_v1(key))
            .map(|(key, value)| (key, canonical_json_bytes(&value).unwrap_or(value)))
            .collect::<Vec<_>>();

        let recycled_cumulative = self
            .state_get("supply:recycled_cumulative")
            .map(|raw| {
                String::from_utf8(raw).map_err(|_| anyhow!("recycled_cumulative is not UTF-8"))
            })
            .transpose()?
            .map(|text| {
                text.trim()
                    .parse::<u128>()
                    .context("invalid recycled_cumulative")
            })
            .transpose()?
            .unwrap_or(0);

        Ok(StoreRootsV1 {
            accounts_root: kv_root_v1(b"accounts", &accounts),
            balances_root: kv_root_v1(b"balances", &balances),
            stakes_root: kv_root_v1(b"stakes", &stakes),
            consensus_metadata_root: kv_root_v1(b"consensus-metadata", &metadata),
            total_balances: self.total_supply(hone_types::NATIVE_TOKEN),
            total_stakes: self.total_staked(),
            recycle_fund: self
                .get_balance(hone_types::RECYCLE_FUND_ACCOUNT, hone_types::NATIVE_TOKEN),
            recycled_cumulative,
            treasury: self.get_balance(hone_types::TREASURY_ACCOUNT, hone_types::NATIVE_TOKEN),
            testnet_fund: self
                .get_balance(hone_types::TESTNET_FUND_ACCOUNT, hone_types::NATIVE_TOKEN),
        })
    }
}

pub fn is_consensus_meta_key_v1(key: &[u8]) -> bool {
    CONSENSUS_META_KEYS_V1
        .iter()
        .any(|exact| key == exact.as_bytes())
        || CONSENSUS_META_PREFIXES_V1
            .iter()
            .any(|prefix| key.starts_with(prefix.as_bytes()))
}

pub fn ordered_entries_root_v1(entries: &[Vec<u8>]) -> [u8; 32] {
    let leaves = entries
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let mut framed = Vec::with_capacity(8 + 8 + entry.len());
            framed.extend_from_slice(&(index as u64).to_be_bytes());
            framed.extend_from_slice(&(entry.len() as u64).to_be_bytes());
            framed.extend_from_slice(entry);
            hash_parts(ENTRY_LEAF_DOMAIN, &[&framed])
        })
        .collect::<Vec<_>>();
    merkle_root(ENTRIES_ROOT_DOMAIN, ENTRY_NODE_DOMAIN, leaves)
}

pub fn kv_root_v1(tree_name: &[u8], entries: &[(Vec<u8>, Vec<u8>)]) -> [u8; 32] {
    let mut sorted = entries.to_vec();
    sorted.sort_by(|left, right| left.0.cmp(&right.0).then_with(|| left.1.cmp(&right.1)));
    let leaves = sorted
        .into_iter()
        .map(|(key, value)| {
            let key_len = (key.len() as u64).to_be_bytes();
            let value_len = (value.len() as u64).to_be_bytes();
            hash_parts(
                KV_LEAF_DOMAIN,
                &[tree_name, &key_len, &key, &value_len, &value],
            )
        })
        .collect();
    merkle_root(
        &[KV_ROOT_DOMAIN, tree_name].concat(),
        KV_NODE_DOMAIN,
        leaves,
    )
}

fn merkle_root(empty_domain: &[u8], node_domain: &[u8], mut level: Vec<[u8; 32]>) -> [u8; 32] {
    if level.is_empty() {
        return hash_parts(empty_domain, &[b"empty"]);
    }
    while level.len() > 1 {
        let mut next = Vec::with_capacity((level.len() + 1) / 2);
        for pair in level.chunks(2) {
            let right = pair.get(1).unwrap_or(&pair[0]);
            next.push(hash_parts(node_domain, &[&pair[0], right]));
        }
        level = next;
    }
    level[0]
}

fn hash_parts(domain: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(domain);
    for part in parts {
        hasher.update(part);
    }
    hasher.finalize().into()
}

fn canonical_json_bytes(raw: &[u8]) -> Result<Vec<u8>> {
    let value: serde_json::Value = serde_json::from_slice(raw).context("invalid account JSON")?;
    let mut out = Vec::new();
    write_canonical_json(&value, &mut out)?;
    Ok(out)
}

fn write_canonical_json(value: &serde_json::Value, out: &mut Vec<u8>) -> Result<()> {
    match value {
        serde_json::Value::Null => out.extend_from_slice(b"null"),
        serde_json::Value::Bool(v) => {
            out.extend_from_slice(if *v { &b"true"[..] } else { &b"false"[..] })
        }
        serde_json::Value::Number(v) => out.extend_from_slice(v.to_string().as_bytes()),
        serde_json::Value::String(v) => out.extend_from_slice(serde_json::to_string(v)?.as_bytes()),
        serde_json::Value::Array(values) => {
            out.push(b'[');
            for (index, item) in values.iter().enumerate() {
                if index != 0 {
                    out.push(b',');
                }
                write_canonical_json(item, out)?;
            }
            out.push(b']');
        }
        serde_json::Value::Object(values) => {
            out.push(b'{');
            let mut keys = values.keys().collect::<Vec<_>>();
            keys.sort_unstable();
            for (index, key) in keys.into_iter().enumerate() {
                if index != 0 {
                    out.push(b',');
                }
                out.extend_from_slice(serde_json::to_string(key)?.as_bytes());
                out.push(b':');
                write_canonical_json(&values[key], out)?;
            }
            out.push(b'}');
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use tempfile::tempdir;

    fn sample() -> EpochCommitmentV1 {
        EpochCommitmentV1 {
            chain_id: "hone-testnet".into(),
            epoch: 42,
            previous_outcome_hash: [1; 32],
            validator_snapshot_root: [2; 32],
            ordered_entries_root: [3; 32],
            block_hash: [4; 32],
            accounts_root: [5; 32],
            balances_root: [6; 32],
            stakes_root: [7; 32],
            consensus_metadata_root: [8; 32],
            total_balances: 9,
            total_stakes: 10,
            recycle_fund: 11,
            recycled_cumulative: 12,
            treasury: 13,
            testnet_fund: 14,
        }
    }

    #[test]
    fn wire_format_and_digest_are_locked() {
        let commitment = sample();
        let bytes = commitment.encode().unwrap();
        assert_eq!(bytes.len(), 377);
        assert_eq!(&bytes[..24], COMMITMENT_DOMAIN);
        assert_eq!(bytes[24], 1);
        assert_eq!(&bytes[25..29], &12u32.to_be_bytes());
        assert_eq!(&bytes[29..41], b"hone-testnet");
        assert_eq!(&bytes[41..49], &42u64.to_be_bytes());
        assert_eq!(
            hex::encode(commitment.digest().unwrap()),
            "74b6e875d13e742dcaff2efb1cd0400a0d75fe0833c57b2a1d9a62e1739cfdf8"
        );
        assert_eq!(
            hex::encode(commitment.signing_message().unwrap()),
            "484f4e453a45504f43482d434f4d4d49544d454e542d5349474e41545552453a5631010000000c686f6e652d746573746e6574000000000000002a74b6e875d13e742dcaff2efb1cd0400a0d75fe0833c57b2a1d9a62e1739cfdf8"
        );
    }

    #[test]
    fn entry_order_is_bound_and_empty_is_deterministic() {
        let a = ordered_entries_root_v1(&[b"one".to_vec(), b"two".to_vec()]);
        let b = ordered_entries_root_v1(&[b"two".to_vec(), b"one".to_vec()]);
        assert_ne!(a, b);
        assert_eq!(ordered_entries_root_v1(&[]), ordered_entries_root_v1(&[]));
    }

    #[test]
    fn kv_insertion_order_does_not_matter() {
        let a = vec![
            (b"b".to_vec(), b"2".to_vec()),
            (b"a".to_vec(), b"1".to_vec()),
        ];
        let b = vec![
            (b"a".to_vec(), b"1".to_vec()),
            (b"b".to_vec(), b"2".to_vec()),
        ];
        assert_eq!(kv_root_v1(b"test", &a), kv_root_v1(b"test", &b));
    }

    #[test]
    fn store_roots_ignore_local_meta_but_bind_consensus_state() {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        store
            .set_account("alice", &json!({"keys":{"posting":"aa"},"name":"alice"}))
            .unwrap();
        store
            .set_balance("alice", hone_types::NATIVE_TOKEN, 100)
            .unwrap();
        store.set_stake("alice", 20).unwrap();
        store.state_set("chain_param:base_fee", b"5").unwrap();
        let baseline = store.epoch_store_roots_v1().unwrap();

        store.state_set("monitor:peer_count", b"999").unwrap();
        store.state_set("last_seal_ts", b"machine-local").unwrap();
        assert_eq!(baseline, store.epoch_store_roots_v1().unwrap());

        store.state_set("chain_param:base_fee", b"6").unwrap();
        assert_ne!(
            baseline.consensus_metadata_root,
            store
                .epoch_store_roots_v1()
                .unwrap()
                .consensus_metadata_root
        );
    }

    #[test]
    fn metadata_allowlist_is_fail_closed() {
        for key in [
            b"chain_param:base_fee".as_slice(),
            b"clock_reg:nebra",
            b"epoch_validators:42",
            b"nonce:alice",
            b"api_key:on-chain-token",
            b"runtime_job:job-1",
            b"contract:system:key",
            b"epoch_finalized_done:42",
            b"layer_a:fast_ema",
            b"supply:recycled_cumulative",
        ] {
            assert!(
                is_consensus_meta_key_v1(key),
                "excluded required key: {:?}",
                key
            );
        }
        for key in [
            b"monitor:peer_count".as_slice(),
            b"last_seal_ts",
            b"clock_uptime:nebra",
            b"matrix:session",
            b"tor:private_key",
            b"i2p:peers",
            b"node:server_pubkey",
            b"sensor_net:phone-1",
            b"infer_output:job-1",
            b"txglobal:000000000000002a:hash",
        ] {
            assert!(
                !is_consensus_meta_key_v1(key),
                "included local key: {:?}",
                key
            );
        }
    }

    #[test]
    fn metadata_schema_has_no_duplicate_or_overlapping_exact_rules() {
        let prefix_set = CONSENSUS_META_PREFIXES_V1
            .iter()
            .copied()
            .collect::<std::collections::BTreeSet<_>>();
        let key_set = CONSENSUS_META_KEYS_V1
            .iter()
            .copied()
            .collect::<std::collections::BTreeSet<_>>();
        assert_eq!(prefix_set.len(), CONSENSUS_META_PREFIXES_V1.len());
        assert_eq!(key_set.len(), CONSENSUS_META_KEYS_V1.len());
        for exact in CONSENSUS_META_KEYS_V1 {
            assert!(
                !CONSENSUS_META_PREFIXES_V1
                    .iter()
                    .any(|prefix| exact.starts_with(prefix)),
                "exact key is already covered by a prefix: {exact}"
            );
        }
    }

    #[test]
    fn account_json_object_insertion_order_is_canonical() {
        let left = br#"{"name":"alice","keys":{"posting":"aa","owner":"bb"}}"#;
        let right = br#"{"keys":{"owner":"bb","posting":"aa"},"name":"alice"}"#;
        assert_eq!(
            canonical_json_bytes(left).unwrap(),
            canonical_json_bytes(right).unwrap()
        );
    }

    #[test]
    fn metadata_json_object_insertion_order_is_canonical() {
        let left_dir = tempdir().unwrap();
        let right_dir = tempdir().unwrap();
        let left = Store::open(left_dir.path()).unwrap();
        let right = Store::open(right_dir.path()).unwrap();
        left.state_set("chain_param:test", br#"{"b":2,"a":{"y":1,"x":0}}"#)
            .unwrap();
        right
            .state_set("chain_param:test", br#"{"a":{"x":0,"y":1},"b":2}"#)
            .unwrap();
        assert_eq!(
            left.epoch_store_roots_v1().unwrap().consensus_metadata_root,
            right
                .epoch_store_roots_v1()
                .unwrap()
                .consensus_metadata_root
        );
    }

    #[test]
    fn each_store_component_has_an_independent_divergence_signal() {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let empty = store.epoch_store_roots_v1().unwrap();

        store
            .set_account("alice", &json!({"keys":{"posting":"aa"}}))
            .unwrap();
        let with_account = store.epoch_store_roots_v1().unwrap();
        assert_ne!(empty.accounts_root, with_account.accounts_root);
        assert_eq!(empty.balances_root, with_account.balances_root);

        store
            .set_balance("alice", hone_types::NATIVE_TOKEN, 100)
            .unwrap();
        let with_balance = store.epoch_store_roots_v1().unwrap();
        assert_ne!(with_account.balances_root, with_balance.balances_root);
        assert_ne!(with_account.total_balances, with_balance.total_balances);

        store.set_stake("alice", 20).unwrap();
        let with_stake = store.epoch_store_roots_v1().unwrap();
        assert_ne!(with_balance.stakes_root, with_stake.stakes_root);
        assert_ne!(with_balance.total_stakes, with_stake.total_stakes);

        store.state_set("supply:recycled_cumulative", b"7").unwrap();
        let with_supply = store.epoch_store_roots_v1().unwrap();
        assert_ne!(
            with_stake.consensus_metadata_root,
            with_supply.consensus_metadata_root
        );
        assert_ne!(
            with_stake.recycled_cumulative,
            with_supply.recycled_cumulative
        );
    }

    #[test]
    fn every_committed_field_changes_digest() {
        let base = sample();
        let digest = base.digest().unwrap();
        let mut variants = Vec::new();
        let mut v = base.clone();
        v.chain_id.push('x');
        variants.push(v);
        let mut v = base.clone();
        v.epoch += 1;
        variants.push(v);
        macro_rules! flip {
            ($field:ident) => {{
                let mut v = base.clone();
                v.$field[0] ^= 1;
                variants.push(v);
            }};
        }
        flip!(previous_outcome_hash);
        flip!(validator_snapshot_root);
        flip!(ordered_entries_root);
        flip!(block_hash);
        flip!(accounts_root);
        flip!(balances_root);
        flip!(stakes_root);
        flip!(consensus_metadata_root);
        let mut v = base.clone();
        v.total_balances += 1;
        variants.push(v);
        let mut v = base.clone();
        v.total_stakes += 1;
        variants.push(v);
        let mut v = base.clone();
        v.recycle_fund += 1;
        variants.push(v);
        let mut v = base.clone();
        v.recycled_cumulative += 1;
        variants.push(v);
        let mut v = base.clone();
        v.treasury += 1;
        variants.push(v);
        let mut v = base.clone();
        v.testnet_fund += 1;
        variants.push(v);
        assert!(variants
            .into_iter()
            .all(|variant| variant.digest().unwrap() != digest));
    }
}

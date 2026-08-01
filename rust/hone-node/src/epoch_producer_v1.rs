//! Dormant post-apply epoch producer for certificate v1.
//!
//! There is deliberately no runtime call site. The legacy producer remains the
//! only active path until coordinated activation and the multi-machine gate.

#![allow(dead_code)]

use anyhow::{Context, Result};
use hone_types::{Block, LedgerEntry};

use crate::chain::Chain;
use crate::epoch_commitment::{ordered_entries_root_v1, EpochCommitmentV1, StoreRootsV1};

#[derive(Clone, Debug)]
pub struct EpochBuildContextV1 {
    pub chain_id: String,
    pub epoch: u64,
    pub timestamp_ms: u64,
    pub previous_outcome_hash: [u8; 32],
    pub validator_snapshot_root: [u8; 32],
}

#[derive(Clone, Debug)]
pub struct PreparedEpochV1 {
    pub block: Block,
    pub roots: StoreRootsV1,
    pub ordered_entry_bytes: Vec<Vec<u8>>,
    pub commitment: EpochCommitmentV1,
}

/// Apply the complete deterministic epoch transition before constructing any
/// block, commitment, signing message, or vote. The closure is the integration
/// boundary for sorted entry application and every reviewed Class-A mutation.
/// If it fails, no v1 block or commitment is produced.
pub fn prepare_post_apply_epoch_v1<F>(
    chain: &Chain,
    context: EpochBuildContextV1,
    apply_transition: F,
) -> Result<PreparedEpochV1>
where
    F: FnOnce(&Chain) -> Result<()>,
{
    apply_transition(chain)?;

    // Everything below is read-only construction from the post-apply store.
    let roots = chain.store.epoch_store_roots_v1()?;
    let block = chain.build_epoch_block_v1(context.epoch, context.timestamp_ms, roots.digest())?;
    let entries = block.payload.get("ledger_entries")
        .and_then(|value| value.as_array())
        .context("v1 block lacks ledger_entries")?;
    let mut ordered_entry_bytes = Vec::with_capacity(entries.len());
    for value in entries {
        // Round-trip through the typed entry so unknown or malformed records do
        // not become commitment-only data absent from replay.
        let entry: LedgerEntry = serde_json::from_value(value.clone())?;
        ordered_entry_bytes.push(serde_json::to_vec(&entry)?);
    }
    let ordered_entries_root = ordered_entries_root_v1(&ordered_entry_bytes);
    let commitment = EpochCommitmentV1::from_store_roots(
        context.chain_id,
        context.epoch,
        context.previous_outcome_hash,
        context.validator_snapshot_root,
        ordered_entries_root,
        block.header.hash(),
        roots.clone(),
    );
    Ok(PreparedEpochV1 { block, roots, ordered_entry_bytes, commitment })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey, Verifier};
    use std::collections::BTreeMap;
    use tempfile::TempDir;

    fn chain(label: &str) -> (Chain, TempDir) {
        let dir = tempfile::Builder::new().prefix(&format!("hone-v1-{label}-")).tempdir().unwrap();
        let store = crate::store::Store::open(dir.path()).unwrap();
        (Chain::new(store, label.into(), "hone-testnet".into()), dir)
    }

    fn context() -> EpochBuildContextV1 {
        EpochBuildContextV1 {
            chain_id: "hone-testnet".into(), epoch: 7, timestamp_ms: 1_700_000_000_000,
            previous_outcome_hash: [1; 32], validator_snapshot_root: [2; 32],
        }
    }

    fn apply_fixture(chain: &Chain, late_value: &str) -> Result<()> {
        chain.apply_entry(&LedgerEntry::GenesisAlloc {
            account: "fixture".into(), amount: 10, token: hone_types::NATIVE_TOKEN.into(),
        })?;
        // Explicit final deterministic transition: the commitment must see it.
        chain.store.state_set("chain_param:late_fixture", late_value.as_bytes())?;
        Ok(())
    }

    #[test]
    fn post_apply_mutation_is_committed_before_construction() {
        let (chain, _dir) = chain("post-apply");
        let before = chain.store.epoch_store_roots_v1().unwrap().consensus_metadata_root;
        let prepared = prepare_post_apply_epoch_v1(&chain, context(), |chain| {
            apply_fixture(chain, "after")
        }).unwrap();
        assert_ne!(prepared.commitment.consensus_metadata_root, before);
        assert_eq!(prepared.commitment.consensus_metadata_root,
            chain.store.epoch_store_roots_v1().unwrap().consensus_metadata_root);
        assert_eq!(prepared.block.header.state_root, prepared.roots.digest());
    }

    #[test]
    fn divergent_post_apply_state_produces_different_commitments() {
        let (a, _a_dir) = chain("diverge-a");
        let (b, _b_dir) = chain("diverge-b");
        let pa = prepare_post_apply_epoch_v1(&a, context(), |chain| apply_fixture(chain, "A")).unwrap();
        let pb = prepare_post_apply_epoch_v1(&b, context(), |chain| apply_fixture(chain, "B")).unwrap();
        assert_ne!(pa.commitment.consensus_metadata_root, pb.commitment.consensus_metadata_root);
        assert_ne!(pa.commitment.digest().unwrap(), pb.commitment.digest().unwrap());
    }

    #[test]
    fn identical_post_apply_state_is_byte_identical() {
        let (a, _a_dir) = chain("equal-a");
        let (b, _b_dir) = chain("equal-b");
        let pa = prepare_post_apply_epoch_v1(&a, context(), |chain| apply_fixture(chain, "same")).unwrap();
        let pb = prepare_post_apply_epoch_v1(&b, context(), |chain| apply_fixture(chain, "same")).unwrap();
        assert_eq!(pa.block.to_bytes(), pb.block.to_bytes());
        assert_eq!(pa.commitment.encode().unwrap(), pb.commitment.encode().unwrap());
    }

    #[test]
    fn divergence_harness_raw_output_and_per_digest_threshold() {
        let (a, _a_dir) = chain("harness-a");
        let (b, _b_dir) = chain("harness-b");
        let pa = prepare_post_apply_epoch_v1(&a, context(), |chain| apply_fixture(chain, "A")).unwrap();
        let pb = prepare_post_apply_epoch_v1(&b, context(), |chain| apply_fixture(chain, "B")).unwrap();
        let da = pa.commitment.digest().unwrap();
        let db = pb.commitment.digest().unwrap();

        let mut registry = BTreeMap::new();
        let mut buckets: BTreeMap<[u8; 32], Vec<String>> = BTreeMap::new();
        for (index, (node, digest)) in [("clock-a", da), ("clock-b", db), ("clock-c", db)].iter().enumerate() {
            let key = SigningKey::from_bytes(&[(index + 1) as u8; 32]);
            registry.insert((*node).to_string(), key.verifying_key());
            let signature = key.sign(digest);
            registry.get(*node).unwrap().verify(digest, &signature).unwrap();
            buckets.entry(*digest).or_default().push((*node).to_string());
        }
        let threshold = 3usize;
        let sealed = buckets.values().any(|signers| signers.len() >= threshold);
        let raw = serde_json::json!({
            "a_metadata_root": hex::encode(pa.commitment.consensus_metadata_root),
            "b_metadata_root": hex::encode(pb.commitment.consensus_metadata_root),
            "a_digest": hex::encode(da), "b_digest": hex::encode(db),
            "commitments_equal": da == db,
            "bucket_sizes": buckets.values().map(Vec::len).collect::<Vec<_>>(),
            "threshold": threshold, "sealed": sealed,
        });
        println!("{}", serde_json::to_string(&raw).unwrap());
        assert!(!sealed);
    }

    #[test]
    fn legacy_writer_matches_pure_legacy_builder() {
        let (chain, _dir) = chain("legacy-off");
        let seal = "ab".repeat(32);
        let expected = chain.build_sealed_block(5, &seal, 1234).unwrap().to_bytes();
        chain.write_sealed_block(5, &seal, 1234);
        assert_eq!(chain.store.read_block(5).unwrap().unwrap(), expected);
    }
}

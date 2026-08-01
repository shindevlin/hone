//! Dormant atomic persistence for a V1 state certificate.
//!
//! This module has no caller in the clock, producer, replay or activation paths.

use anyhow::{bail, ensure, Context, Result};
use sha2::{Digest, Sha256};

use crate::{epoch_commitment::EpochCommitmentV1, store::Store};

const CERTIFICATE_PREFIX: &[u8] = b"cert-v1:";
const OUTCOME_PREFIX: &[u8] = b"outcome-v1:";
const OUTCOME_DOMAIN: &[u8] = b"HONE:FINALIZED-OUTCOME:V1";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EpochPersistenceBundleV1 {
    pub epoch: u64,
    pub block: Vec<u8>,
    pub certificate: Vec<u8>,
    pub commitment_digest: [u8; 32],
    pub outcome: Vec<u8>,
}

impl EpochPersistenceBundleV1 {
    pub fn new(
        epoch: u64,
        block: Vec<u8>,
        commitment: &EpochCommitmentV1,
        certificate: Vec<u8>,
    ) -> Result<Self> {
        ensure!(
            commitment.epoch == epoch,
            "commitment epoch does not match bundle epoch"
        );
        ensure!(!block.is_empty(), "block bytes must not be empty");
        ensure!(
            !certificate.is_empty(),
            "certificate bytes must not be empty"
        );
        let parsed =
            hone_types::Block::from_bytes(&block).context("invalid canonical block bytes")?;
        ensure!(
            parsed.header.epoch_number as u64 == epoch,
            "block epoch does not match bundle epoch"
        );
        ensure!(
            parsed.header.hash() == commitment.block_hash,
            "commitment does not bind canonical block hash"
        );
        let commitment_digest = commitment.digest()?;
        let outcome = encode_outcome_marker_v1(
            epoch,
            &sha256(&block),
            &sha256(&certificate),
            &commitment_digest,
        );
        Ok(Self {
            epoch,
            block,
            certificate,
            commitment_digest,
            outcome,
        })
    }

    pub fn validate(&self) -> Result<()> {
        ensure!(!self.block.is_empty(), "block bytes must not be empty");
        ensure!(
            !self.certificate.is_empty(),
            "certificate bytes must not be empty"
        );
        let expected = encode_outcome_marker_v1(
            self.epoch,
            &sha256(&self.block),
            &sha256(&self.certificate),
            &self.commitment_digest,
        );
        ensure!(
            self.outcome == expected,
            "outcome marker does not bind persisted bundle"
        );
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PersistDispositionV1 {
    Dormant,
    Written,
    AlreadyComplete,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CrashPointV1 {
    None,
    BeforeBatch,
    AfterBatch,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RestartStateV1 {
    Absent,
    /// A legacy block may legitimately exist without namespaced V1 records.
    LegacyBlockOnly {
        block: Vec<u8>,
    },
    Complete(EpochPersistenceBundleV1),
}

pub fn persist_epoch_v1_atomic(
    store: &Store,
    bundle: &EpochPersistenceBundleV1,
    crash_point: CrashPointV1,
) -> Result<PersistDispositionV1> {
    // Serialize preflight + batch so two local producer/replay tasks cannot both
    // pass the absent check and overwrite one another with different bundles.
    let _guard = store.lock_epoch_v1();
    bundle.validate()?;
    match read_epoch_v1_restart_state(store, bundle.epoch)? {
        RestartStateV1::Absent => {}
        RestartStateV1::LegacyBlockOnly { block } => {
            ensure!(
                block == bundle.block,
                "V1 block conflicts with persisted legacy block"
            );
        }
        RestartStateV1::Complete(existing) => {
            ensure!(
                existing == *bundle,
                "V1 epoch already exists with different bytes"
            );
            return Ok(PersistDispositionV1::AlreadyComplete);
        }
    }

    if crash_point == CrashPointV1::BeforeBatch {
        bail!("injected crash before V1 RocksDB batch");
    }
    store.write_epoch_v1_batch(
        bundle.epoch,
        &bundle.block,
        &certificate_key(bundle.epoch),
        &bundle.certificate,
        &outcome_key(bundle.epoch),
        &bundle.outcome,
    )?;
    if crash_point == CrashPointV1::AfterBatch {
        bail!("injected crash after V1 RocksDB batch");
    }
    Ok(PersistDispositionV1::Written)
}

pub fn persist_epoch_v1_if_active(
    store: &Store,
    bundle: &EpochPersistenceBundleV1,
    activation_epoch: u64,
    crash_point: CrashPointV1,
) -> Result<PersistDispositionV1> {
    if activation_epoch == 0 || bundle.epoch < activation_epoch {
        return Ok(PersistDispositionV1::Dormant);
    }
    persist_epoch_v1_atomic(store, bundle, crash_point)
}

pub fn read_epoch_v1_restart_state(store: &Store, epoch: u64) -> Result<RestartStateV1> {
    let block = store.read_block(epoch)?;
    let certificate = store.read_finality_namespaced(&certificate_key(epoch))?;
    let outcome = store.read_finality_namespaced(&outcome_key(epoch))?;
    match (block, certificate, outcome) {
        (None, None, None) => Ok(RestartStateV1::Absent),
        (Some(block), None, None) => Ok(RestartStateV1::LegacyBlockOnly { block }),
        (Some(block), Some(certificate), Some(outcome)) => {
            let marker = decode_outcome_marker_v1(&outcome)?;
            ensure!(marker.epoch == epoch, "outcome epoch/key mismatch");
            ensure!(
                marker.block_hash == sha256(&block),
                "block hash/outcome mismatch"
            );
            ensure!(
                marker.certificate_hash == sha256(&certificate),
                "certificate hash/outcome mismatch"
            );
            Ok(RestartStateV1::Complete(EpochPersistenceBundleV1 {
                epoch,
                block,
                certificate,
                commitment_digest: marker.commitment_digest,
                outcome,
            }))
        }
        (block, certificate, outcome) => bail!(
            "partial V1 epoch persistence: block={}, certificate={}, outcome={}",
            block.is_some(),
            certificate.is_some(),
            outcome.is_some()
        ),
    }
}

/// Activation-aware wrapper: legacy-only is acceptable before activation and a
/// hard restart error at/after activation.
pub fn require_epoch_v1_complete(
    store: &Store,
    epoch: u64,
    activation_epoch: u64,
) -> Result<RestartStateV1> {
    let state = read_epoch_v1_restart_state(store, epoch)?;
    if activation_epoch != 0 && epoch >= activation_epoch {
        ensure!(
            matches!(state, RestartStateV1::Complete(_)),
            "V1 epoch is incomplete after activation"
        );
    }
    Ok(state)
}

pub fn certificate_key(epoch: u64) -> Vec<u8> {
    [CERTIFICATE_PREFIX, &epoch.to_be_bytes()].concat()
}

pub fn outcome_key(epoch: u64) -> Vec<u8> {
    [OUTCOME_PREFIX, &epoch.to_be_bytes()].concat()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct OutcomeMarkerV1 {
    epoch: u64,
    block_hash: [u8; 32],
    certificate_hash: [u8; 32],
    commitment_digest: [u8; 32],
}

fn encode_outcome_marker_v1(
    epoch: u64,
    block_hash: &[u8; 32],
    certificate_hash: &[u8; 32],
    commitment_digest: &[u8; 32],
) -> Vec<u8> {
    let mut out = Vec::with_capacity(OUTCOME_DOMAIN.len() + 1 + 8 + 96);
    out.extend_from_slice(OUTCOME_DOMAIN);
    out.push(1);
    out.extend_from_slice(&epoch.to_be_bytes());
    out.extend_from_slice(block_hash);
    out.extend_from_slice(certificate_hash);
    out.extend_from_slice(commitment_digest);
    out
}

fn decode_outcome_marker_v1(bytes: &[u8]) -> Result<OutcomeMarkerV1> {
    let expected_len = OUTCOME_DOMAIN.len() + 1 + 8 + 96;
    ensure!(bytes.len() == expected_len, "invalid V1 outcome length");
    ensure!(
        bytes.starts_with(OUTCOME_DOMAIN),
        "invalid V1 outcome domain"
    );
    let mut offset = OUTCOME_DOMAIN.len();
    ensure!(bytes[offset] == 1, "unsupported V1 outcome version");
    offset += 1;
    let epoch = u64::from_be_bytes(
        bytes[offset..offset + 8]
            .try_into()
            .context("outcome epoch")?,
    );
    offset += 8;
    let block_hash = bytes[offset..offset + 32]
        .try_into()
        .context("outcome block hash")?;
    offset += 32;
    let certificate_hash = bytes[offset..offset + 32]
        .try_into()
        .context("outcome certificate hash")?;
    offset += 32;
    let commitment_digest = bytes[offset..offset + 32]
        .try_into()
        .context("outcome commitment digest")?;
    Ok(OutcomeMarkerV1 {
        epoch,
        block_hash,
        certificate_hash,
        commitment_digest,
    })
}

fn sha256(bytes: &[u8]) -> [u8; 32] {
    Sha256::digest(bytes).into()
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    fn commitment(epoch: u64, block_hash: [u8; 32]) -> EpochCommitmentV1 {
        EpochCommitmentV1 {
            chain_id: "hone-test".into(),
            epoch,
            previous_outcome_hash: [1; 32],
            validator_snapshot_root: [2; 32],
            ordered_entries_root: [3; 32],
            block_hash,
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

    fn bundle(epoch: u64) -> EpochPersistenceBundleV1 {
        let mut header = hone_types::BlockHeader::genesis(1_700_000_000_000);
        header.epoch_number = epoch as u32;
        let block = hone_types::Block {
            header,
            payload: serde_json::json!({"epoch": epoch, "ledger_entries": []}),
        };
        let block_hash = block.header.hash();
        EpochPersistenceBundleV1::new(
            epoch,
            block.to_bytes(),
            &commitment(epoch, block_hash),
            format!("certificate-{epoch}").into_bytes(),
        )
        .unwrap()
    }

    #[test]
    fn writes_block_certificate_and_outcome_atomically() {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let bundle = bundle(42);
        assert_eq!(
            persist_epoch_v1_atomic(&store, &bundle, CrashPointV1::None).unwrap(),
            PersistDispositionV1::Written
        );
        assert_eq!(
            read_epoch_v1_restart_state(&store, 42).unwrap(),
            RestartStateV1::Complete(bundle)
        );
    }

    #[test]
    fn crash_before_batch_leaves_nothing() {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        assert!(persist_epoch_v1_atomic(&store, &bundle(42), CrashPointV1::BeforeBatch).is_err());
        assert_eq!(
            read_epoch_v1_restart_state(&store, 42).unwrap(),
            RestartStateV1::Absent
        );
    }

    #[test]
    fn feature_off_and_pre_activation_write_nothing() {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let bundle = bundle(42);
        assert_eq!(
            persist_epoch_v1_if_active(&store, &bundle, 0, CrashPointV1::None).unwrap(),
            PersistDispositionV1::Dormant
        );
        assert_eq!(
            persist_epoch_v1_if_active(&store, &bundle, 43, CrashPointV1::None).unwrap(),
            PersistDispositionV1::Dormant
        );
        assert_eq!(
            read_epoch_v1_restart_state(&store, 42).unwrap(),
            RestartStateV1::Absent
        );
    }

    #[test]
    fn crash_after_batch_restarts_as_complete_and_idempotent() {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let bundle = bundle(42);
        assert!(persist_epoch_v1_atomic(&store, &bundle, CrashPointV1::AfterBatch).is_err());
        assert_eq!(
            read_epoch_v1_restart_state(&store, 42).unwrap(),
            RestartStateV1::Complete(bundle.clone())
        );
        assert_eq!(
            persist_epoch_v1_atomic(&store, &bundle, CrashPointV1::None).unwrap(),
            PersistDispositionV1::AlreadyComplete
        );
    }

    #[test]
    fn partial_namespaced_state_is_a_restart_error() {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        store.write_block(42, &bundle(42).block).unwrap();
        store
            .write_epoch_v1_batch(
                42,
                &bundle(42).block,
                &certificate_key(42),
                b"certificate-42",
                b"wrong-key",
                b"orphan",
            )
            .unwrap();
        assert!(read_epoch_v1_restart_state(&store, 42).is_err());
    }

    #[test]
    fn legacy_and_v1_finality_keys_coexist_without_changing_legacy_reader() {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        store.write_block(42, &bundle(42).block).unwrap();
        store.write_finality(42, b"legacy-finality").unwrap();
        let bundle = bundle(42);
        persist_epoch_v1_atomic(&store, &bundle, CrashPointV1::None).unwrap();
        assert_eq!(
            store.read_finality(42).unwrap().unwrap(),
            b"legacy-finality"
        );
        assert_eq!(store.latest_finality(), Some(42));
        assert_eq!(
            read_epoch_v1_restart_state(&store, 42).unwrap(),
            RestartStateV1::Complete(bundle)
        );
    }

    #[test]
    fn legacy_only_is_allowed_before_activation_and_rejected_after() {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        store.write_block(42, &bundle(42).block).unwrap();
        assert!(matches!(
            require_epoch_v1_complete(&store, 42, 0).unwrap(),
            RestartStateV1::LegacyBlockOnly { .. }
        ));
        assert!(require_epoch_v1_complete(&store, 42, 42).is_err());
    }

    #[test]
    fn conflicting_replay_is_rejected() {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        persist_epoch_v1_atomic(&store, &bundle(42), CrashPointV1::None).unwrap();
        let mut conflicting = bundle(42);
        conflicting.certificate.push(b'x');
        conflicting.outcome = encode_outcome_marker_v1(
            42,
            &sha256(&conflicting.block),
            &sha256(&conflicting.certificate),
            &conflicting.commitment_digest,
        );
        assert!(persist_epoch_v1_atomic(&store, &conflicting, CrashPointV1::None).is_err());
    }

    #[test]
    fn concurrent_conflicting_local_writers_cannot_last_write_win() {
        let dir = tempdir().unwrap();
        let store = Store::open(dir.path()).unwrap();
        let first = bundle(42);
        let mut second = first.clone();
        second.certificate.push(b'x');
        second.outcome = encode_outcome_marker_v1(
            42,
            &sha256(&second.block),
            &sha256(&second.certificate),
            &second.commitment_digest,
        );
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(3));
        let left = {
            let store = store.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                persist_epoch_v1_atomic(&store, &first, CrashPointV1::None)
            })
        };
        let right = {
            let store = store.clone();
            let barrier = barrier.clone();
            std::thread::spawn(move || {
                barrier.wait();
                persist_epoch_v1_atomic(&store, &second, CrashPointV1::None)
            })
        };
        barrier.wait();
        let results = [left.join().unwrap(), right.join().unwrap()];
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        assert!(matches!(
            read_epoch_v1_restart_state(&store, 42).unwrap(),
            RestartStateV1::Complete(_)
        ));
    }

    #[test]
    fn outcome_marker_is_wire_locked() {
        let marker = encode_outcome_marker_v1(42, &[1; 32], &[2; 32], &[3; 32]);
        assert_eq!(marker.len(), OUTCOME_DOMAIN.len() + 105);
        assert_eq!(
            hex::encode(Sha256::digest(marker)),
            "1febb757d1835f37a10399f9ab842c3b8a52c66fa489c3c08a9eb8def22dab0c"
        );
    }
}

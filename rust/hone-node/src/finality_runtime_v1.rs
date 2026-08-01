//! Gated integration boundary for post-apply construction and atomic V1 persistence.
//!
//! No clock, network, replay, or startup call site invokes this module.  A later
//! coordinated activation must supply both the reviewed Class-A transition and
//! a certificate verifier.  With an activation epoch of zero the function
//! returns before executing either closure or reading/writing the database.

#![allow(dead_code)]

use anyhow::{ensure, Result};

use crate::{
    chain::Chain,
    epoch_producer_v1::{
        prepare_post_apply_epoch_v1, EpochBuildContextV1, PreparedEpochV1,
    },
    finality_persistence::{
        persist_epoch_v1_atomic, read_epoch_v1_restart_state, CrashPointV1,
        EpochPersistenceBundleV1, PersistDispositionV1, RestartStateV1,
    },
};

const ACTIVATION_KEY: &str = "chain_param:finality_v1_activation_epoch";

/// A lexical guard placed around the real production Class-A sequence.  The
/// only currently constructible runtime state is inactive.  If an activation
/// request reaches its epoch before certificate/quorum integration exists,
/// preflight rejects before the first mutation in that sequence.
#[derive(Clone, Debug)]
pub struct ProductionTransitionV1 {
    epoch: u64,
    activation_epoch: Option<u64>,
}

#[derive(Clone, Debug)]
pub struct PostApplyProductionV1 {
    epoch: u64,
}

impl ProductionTransitionV1 {
    pub fn complete(self) -> Option<PostApplyProductionV1> {
        self.activation_epoch.map(|_| PostApplyProductionV1 { epoch: self.epoch })
    }
}

/// Real producer preflight.  This intentionally fails closed rather than
/// falling through to legacy production at/after a mistakenly scheduled V1
/// activation for which the certificate runtime is not yet integrated.
pub fn production_transition_preflight_v1(
    chain: &Chain,
    epoch: u64,
) -> Result<ProductionTransitionV1> {
    let activation_epoch = chain.store.state_get(ACTIVATION_KEY)
        .map(|bytes| {
            let text = std::str::from_utf8(&bytes)
                .map_err(|_| anyhow::anyhow!("invalid finality V1 activation encoding"))?;
            text.parse::<u64>()
                .map_err(|_| anyhow::anyhow!("invalid finality V1 activation epoch"))
        })
        .transpose()?;
    if let Some(activation) = activation_epoch {
        ensure!(activation > 0, "finality V1 activation epoch must be non-zero");
        ensure!(
            epoch < activation,
            "finality V1 activation reached but certificate/quorum runtime is unavailable"
        );
    }
    Ok(ProductionTransitionV1 { epoch, activation_epoch })
}

#[derive(Clone, Debug)]
pub struct PersistedEpochV1 {
    pub prepared: PreparedEpochV1,
    pub bundle: EpochPersistenceBundleV1,
    pub disposition: PersistDispositionV1,
}

#[derive(Clone, Debug)]
pub enum ProduceDispositionV1 {
    Dormant,
    Persisted(PersistedEpochV1),
}

/// Execute the reviewed transition, construct the commitment, verify/build its
/// certificate, and atomically persist block+certificate+outcome, in that order.
///
/// `apply_reviewed_class_a` is the sole mutation boundary.  It must contain the
/// sorted pending-entry application followed by unbonding, parameter and
/// governance drains, base-fee update, active-verifier snapshot, validator
/// snapshot, entropy, and every other gate-reviewed Class-A mutation.  Neither
/// the certificate closure nor persistence can run if that transition fails.
pub fn produce_epoch_v1_if_active<A, C>(
    chain: &Chain,
    activation_epoch: u64,
    context: EpochBuildContextV1,
    apply_reviewed_class_a: A,
    verify_and_encode_certificate: C,
    crash_point: CrashPointV1,
) -> Result<ProduceDispositionV1>
where
    A: FnOnce(&Chain) -> Result<()>,
    C: FnOnce(&PreparedEpochV1) -> Result<Vec<u8>>,
{
    if activation_epoch == 0 || context.epoch < activation_epoch {
        return Ok(ProduceDispositionV1::Dormant);
    }

    let prepared = prepare_post_apply_epoch_v1(chain, context, apply_reviewed_class_a)?;
    let certificate = verify_and_encode_certificate(&prepared)?;
    let bundle = EpochPersistenceBundleV1::new(
        prepared.commitment.epoch,
        prepared.block.to_bytes(),
        &prepared.commitment,
        certificate,
    )?;
    let disposition = persist_epoch_v1_atomic(&chain.store, &bundle, crash_point)?;
    Ok(ProduceDispositionV1::Persisted(PersistedEpochV1 {
        prepared,
        bundle,
        disposition,
    }))
}

/// Future active call-site boundary.  A token can only be obtained after the
/// production handler has completed its lexically bracketed Class-A sequence.
pub fn persist_completed_production_v1<C>(
    chain: &Chain,
    post_apply: PostApplyProductionV1,
    context: EpochBuildContextV1,
    verify_and_encode_certificate: C,
    crash_point: CrashPointV1,
) -> Result<PersistedEpochV1>
where
    C: FnOnce(&PreparedEpochV1) -> Result<Vec<u8>>,
{
    ensure!(post_apply.epoch == context.epoch, "post-apply token epoch mismatch");
    let prepared = prepare_post_apply_epoch_v1(chain, context, |_| Ok(()))?;
    let certificate = verify_and_encode_certificate(&prepared)?;
    let bundle = EpochPersistenceBundleV1::new(
        prepared.commitment.epoch,
        prepared.block.to_bytes(),
        &prepared.commitment,
        certificate,
    )?;
    let disposition = persist_epoch_v1_atomic(&chain.store, &bundle, crash_point)?;
    Ok(PersistedEpochV1 { prepared, bundle, disposition })
}

/// Restart/replay cross-check against independently reconstructed expected
/// bytes.  The outcome marker alone is not trusted.
pub fn verify_recovered_epoch_v1(
    chain: &Chain,
    expected: &EpochPersistenceBundleV1,
) -> Result<()> {
    expected.validate()?;
    match read_epoch_v1_restart_state(&chain.store, expected.epoch)? {
        RestartStateV1::Complete(actual) => {
            ensure!(actual.block == expected.block, "recovered V1 block bytes differ");
            ensure!(
                actual.certificate == expected.certificate,
                "recovered V1 certificate bytes differ"
            );
            ensure!(
                actual.commitment_digest == expected.commitment_digest,
                "recovered V1 commitment digest differs"
            );
            ensure!(actual.outcome == expected.outcome, "recovered V1 outcome differs");
            Ok(())
        }
        RestartStateV1::Absent => anyhow::bail!("recovered V1 epoch is absent"),
        RestartStateV1::LegacyBlockOnly { .. } => {
            anyhow::bail!("recovered V1 epoch has only a legacy block")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finality_persistence::{certificate_key, outcome_key};
    use hone_types::{LedgerEntry, NATIVE_TOKEN};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tempfile::TempDir;

    fn chain(label: &str) -> (Chain, TempDir) {
        let dir = tempfile::Builder::new().prefix("hone-runtime-v1-").tempdir().unwrap();
        let store = crate::store::Store::open(dir.path()).unwrap();
        (Chain::new(store, label.into(), "hone-testnet".into()), dir)
    }

    fn context(epoch: u64) -> EpochBuildContextV1 {
        EpochBuildContextV1 {
            chain_id: "hone-testnet".into(),
            epoch,
            timestamp_ms: 1_700_000_000_000,
            previous_outcome_hash: [7; 32],
            validator_snapshot_root: [8; 32],
        }
    }

    fn transition(chain: &Chain) -> Result<()> {
        chain.apply_entry(&LedgerEntry::GenesisAlloc {
            account: "fixture".into(), amount: 99, token: NATIVE_TOKEN.into(),
        })?;
        chain.store.state_set("chain_param:class_a_fixture", b"post-apply")?;
        Ok(())
    }

    #[test]
    fn default_off_executes_nothing_and_preserves_legacy_bytes() {
        let (chain, _dir) = chain("off");
        let seal = "ab".repeat(32);
        chain.write_sealed_block(9, &seal, 1234);
        let legacy = chain.store.read_block(9).unwrap().unwrap();
        let transitions = AtomicUsize::new(0);
        let certificates = AtomicUsize::new(0);
        let result = produce_epoch_v1_if_active(
            &chain, 0, context(9),
            |_| { transitions.fetch_add(1, Ordering::SeqCst); Ok(()) },
            |_| { certificates.fetch_add(1, Ordering::SeqCst); Ok(b"cert".to_vec()) },
            CrashPointV1::None,
        ).unwrap();
        assert!(matches!(result, ProduceDispositionV1::Dormant));
        assert_eq!(transitions.load(Ordering::SeqCst), 0);
        assert_eq!(certificates.load(Ordering::SeqCst), 0);
        assert_eq!(chain.store.read_block(9).unwrap().unwrap(), legacy);
        assert!(chain.store.read_finality_namespaced(&certificate_key(9)).unwrap().is_none());
        assert!(chain.store.read_finality_namespaced(&outcome_key(9)).unwrap().is_none());
    }

    #[test]
    fn production_preflight_is_inactive_when_gate_is_absent() {
        let (chain, _dir) = chain("preflight-off");
        assert!(production_transition_preflight_v1(&chain, 20).unwrap().complete().is_none());
    }

    #[test]
    fn production_preflight_rejects_reached_activation_before_mutation() {
        let (chain, _dir) = chain("preflight-reject");
        chain.store.state_set(ACTIVATION_KEY, b"20").unwrap();
        let before = chain.store.epoch_store_roots_v1().unwrap();
        assert!(production_transition_preflight_v1(&chain, 20).is_err());
        assert_eq!(chain.store.epoch_store_roots_v1().unwrap(), before);
        assert!(production_transition_preflight_v1(&chain, 19).unwrap().complete().is_some());
    }

    #[test]
    fn transition_failure_prevents_certificate_and_persistence() {
        let (chain, _dir) = chain("transition-fail");
        let certificates = AtomicUsize::new(0);
        let result = produce_epoch_v1_if_active(
            &chain, 10, context(10), |_| anyhow::bail!("injected Class-A failure"),
            |_| { certificates.fetch_add(1, Ordering::SeqCst); Ok(b"cert".to_vec()) },
            CrashPointV1::None,
        );
        assert!(result.is_err());
        assert_eq!(certificates.load(Ordering::SeqCst), 0);
        assert!(matches!(read_epoch_v1_restart_state(&chain.store, 10).unwrap(), RestartStateV1::Absent));
    }

    #[test]
    fn certificate_failure_leaves_no_persisted_epoch() {
        let (chain, _dir) = chain("certificate-fail");
        let result = produce_epoch_v1_if_active(
            &chain, 11, context(11), transition,
            |_| anyhow::bail!("adversary failed certificate verification"),
            CrashPointV1::None,
        );
        assert!(result.is_err());
        assert!(matches!(read_epoch_v1_restart_state(&chain.store, 11).unwrap(), RestartStateV1::Absent));
    }

    #[test]
    fn active_path_persists_and_restart_cross_checks_exact_bytes() {
        let path = tempfile::Builder::new().prefix("hone-runtime-restart-").tempdir().unwrap();
        let expected = {
            let store = crate::store::Store::open(path.path()).unwrap();
            let chain = Chain::new(store, "restart-a".into(), "hone-testnet".into());
            let produced = produce_epoch_v1_if_active(
                &chain, 12, context(12), transition,
                |prepared| Ok([b"verified-cert:".as_slice(), &prepared.commitment.digest()?].concat()),
                CrashPointV1::None,
            ).unwrap();
            match produced { ProduceDispositionV1::Persisted(p) => p.bundle, _ => unreachable!() }
        };
        let reopened = Chain::new(
            crate::store::Store::open(path.path()).unwrap(),
            "restart-b".into(), "hone-testnet".into(),
        );
        verify_recovered_epoch_v1(&reopened, &expected).unwrap();
        let mut forged = expected.clone();
        forged.certificate.push(0);
        assert!(verify_recovered_epoch_v1(&reopened, &forged).is_err());
    }

    #[test]
    fn legacy_and_v1_overlap_requires_byte_identical_block() {
        let (overlap_chain, _dir) = chain("overlap");
        let prepared = prepare_post_apply_epoch_v1(&overlap_chain, context(13), transition).unwrap();
        overlap_chain.store.write_block(13, &prepared.block.to_bytes()).unwrap();
        let result = produce_epoch_v1_if_active(
            &overlap_chain, 13, context(13), |_| Ok(()), |_| Ok(b"verified-cert".to_vec()),
            CrashPointV1::None,
        );
        assert!(result.is_ok());

        let (conflict, _dir2) = chain("overlap-conflict");
        let legacy = conflict.build_sealed_block(13, &"cd".repeat(32), 1234).unwrap();
        conflict.store.write_block(13, &legacy.to_bytes()).unwrap();
        assert!(produce_epoch_v1_if_active(
            &conflict, 13, context(13), transition, |_| Ok(b"verified-cert".to_vec()),
            CrashPointV1::None,
        ).is_err());
    }
}

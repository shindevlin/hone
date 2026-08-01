//! Dormant, pure proposal for threshold-authorized chain parameters.
//!
//! This module does not replace `ChainParameterSet`, touch storage, or activate
//! itself. Integration requires a future consensus activation gate.

use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

pub const PARAMETER_V2_COUNCIL_SIZE: usize = 3;
pub const PARAMETER_V2_THRESHOLD: usize = 2;
pub const PARAMETER_V2_TIMELOCK_EPOCHS: u64 = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParameterV2Gate {
    pub first_v2_epoch: Option<u64>,
}

impl ParameterV2Gate {
    pub const OFF: Self = Self { first_v2_epoch: None };

    pub fn v2_required_at(self, epoch: u64) -> bool {
        matches!(self.first_v2_epoch, Some(first) if epoch >= first)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParameterActionV2 {
    Set { key: String, value: String },
    Cancel { set_proposal_digest: [u8; 32] },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChainParameterProposalV2 {
    pub chain_id: String,
    pub action: ParameterActionV2,
    pub governance_nonce: u64,
    pub submission_epoch: u64,
    pub frozen_council_root: [u8; 32],
}

impl ChainParameterProposalV2 {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.chain_id.is_empty() {
            return Err("empty chain id");
        }
        match &self.action {
            ParameterActionV2::Set { key, value } => {
                if key.is_empty() || key.len() > 128 {
                    return Err("parameter key length is invalid");
                }
                if !key.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_') {
                    return Err("parameter key contains non-canonical characters");
                }
                if value.len() > 16 * 1024 {
                    return Err("parameter value exceeds protocol limit");
                }
            }
            ParameterActionV2::Cancel { set_proposal_digest } => {
                if *set_proposal_digest == [0; 32] {
                    return Err("cancellation target digest is empty");
                }
            }
        }
        Ok(())
    }

    pub fn signing_bytes(&self) -> Result<Vec<u8>, &'static str> {
        self.validate()?;
        let mut out = Vec::new();
        out.extend_from_slice(b"HONE:CHAIN-PARAMETER:V2");
        put_bytes(&mut out, self.chain_id.as_bytes());
        match &self.action {
            ParameterActionV2::Set { key, value } => {
                out.push(1);
                put_bytes(&mut out, key.as_bytes());
                put_bytes(&mut out, value.as_bytes());
            }
            ParameterActionV2::Cancel { set_proposal_digest } => {
                out.push(2);
                out.extend_from_slice(set_proposal_digest);
            }
        }
        out.extend_from_slice(&self.governance_nonce.to_be_bytes());
        out.extend_from_slice(&self.submission_epoch.to_be_bytes());
        out.extend_from_slice(&self.frozen_council_root);
        Ok(out)
    }

    pub fn digest(&self) -> Result<[u8; 32], &'static str> {
        Ok(Sha256::digest(self.signing_bytes()?).into())
    }

    pub fn release_epoch(&self) -> Result<u64, &'static str> {
        match self.action {
            ParameterActionV2::Set { .. } => self.submission_epoch
                .checked_add(PARAMETER_V2_TIMELOCK_EPOCHS)
                .ok_or("parameter release epoch overflow"),
            ParameterActionV2::Cancel { .. } => Err("cancellation has no release epoch"),
        }
    }
}

fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    let len = u32::try_from(bytes.len()).expect("validated protocol field exceeds u32");
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(bytes);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParameterCouncilApprovalV2 {
    pub council_member: Vec<u8>,
    pub signature: Vec<u8>,
}

/// Verify 2-of-3 against the caller's frozen registry snapshot. No identities or
/// public keys are synthesized when the snapshot is absent.
pub fn verify_parameter_proposal_v2(
    proposal: &ChainParameterProposalV2,
    approvals: &[ParameterCouncilApprovalV2],
    frozen_council: &BTreeSet<Vec<u8>>,
    expected_council_root: [u8; 32],
    accepted_digests: &BTreeSet<[u8; 32]>,
    consumed_governance_nonces: &BTreeSet<u64>,
    mut verify_registry_signature: impl FnMut(&[u8], &[u8], &[u8]) -> bool,
) -> Result<[u8; 32], &'static str> {
    if frozen_council.len() != PARAMETER_V2_COUNCIL_SIZE {
        return Err("missing explicit frozen three-member council");
    }
    if proposal.frozen_council_root != expected_council_root {
        return Err("proposal council root does not match frozen snapshot");
    }
    if consumed_governance_nonces.contains(&proposal.governance_nonce) {
        return Err("governance nonce replay");
    }
    let bytes = proposal.signing_bytes()?;
    let digest: [u8; 32] = Sha256::digest(&bytes).into();
    if accepted_digests.contains(&digest) {
        return Err("parameter proposal digest replay");
    }
    let mut seen = BTreeSet::new();
    for approval in approvals {
        if !frozen_council.contains(&approval.council_member) {
            return Err("approval outside frozen council");
        }
        if !seen.insert(approval.council_member.clone()) {
            return Err("duplicate council approval identity");
        }
        if !verify_registry_signature(&approval.council_member, &bytes, &approval.signature) {
            return Err("invalid council approval signature");
        }
    }
    if seen.len() < PARAMETER_V2_THRESHOLD {
        return Err("fewer than two distinct council approvals");
    }
    Ok(digest)
}

/// A cancellation is effective only if it targets the exact set proposal, uses
/// the same frozen authority, and is submitted before the set's release epoch.
pub fn cancellation_matches_pending_set(
    pending_set: &ChainParameterProposalV2,
    cancellation: &ChainParameterProposalV2,
) -> Result<bool, &'static str> {
    let target = match cancellation.action {
        ParameterActionV2::Cancel { set_proposal_digest } => set_proposal_digest,
        ParameterActionV2::Set { .. } => return Err("expected cancellation action"),
    };
    if pending_set.chain_id != cancellation.chain_id
        || pending_set.frozen_council_root != cancellation.frozen_council_root
    {
        return Ok(false);
    }
    Ok(target == pending_set.digest()?
        && cancellation.submission_epoch < pending_set.release_epoch()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn council() -> BTreeSet<Vec<u8>> {
        [b"a".to_vec(), b"b".to_vec(), b"c".to_vec()].into_iter().collect()
    }

    fn set() -> ChainParameterProposalV2 {
        ChainParameterProposalV2 {
            chain_id: "hone-testnet".into(),
            action: ParameterActionV2::Set { key: "base_fee".into(), value: "42".into() },
            governance_nonce: 9, submission_epoch: 100, frozen_council_root: [3; 32],
        }
    }

    fn approval(member: &str, proposal: &ChainParameterProposalV2) -> ParameterCouncilApprovalV2 {
        let bytes = proposal.signing_bytes().unwrap();
        let mut h = Sha256::new(); h.update(member.as_bytes()); h.update(bytes);
        ParameterCouncilApprovalV2 { council_member: member.as_bytes().to_vec(), signature: h.finalize().to_vec() }
    }

    fn verify(member: &[u8], bytes: &[u8], signature: &[u8]) -> bool {
        let mut h = Sha256::new(); h.update(member); h.update(bytes);
        h.finalize().as_slice() == signature
    }

    fn verify_ok(proposal: &ChainParameterProposalV2, approvals: &[ParameterCouncilApprovalV2]) -> Result<[u8; 32], &'static str> {
        verify_parameter_proposal_v2(proposal, approvals, &council(), [3; 32], &BTreeSet::new(), &BTreeSet::new(), verify)
    }

    #[test]
    fn gate_is_off_by_default_and_deterministic() {
        assert!(!ParameterV2Gate::OFF.v2_required_at(u64::MAX));
        let gate = ParameterV2Gate { first_v2_epoch: Some(200) };
        assert!(!gate.v2_required_at(199)); assert!(gate.v2_required_at(200));
    }

    #[test]
    fn two_distinct_registry_approvals_are_required() {
        let p = set();
        assert_eq!(verify_ok(&p, &[approval("a", &p)]), Err("fewer than two distinct council approvals"));
        assert!(verify_ok(&p, &[approval("a", &p), approval("b", &p)]).is_ok());
        let a = approval("a", &p);
        assert_eq!(verify_ok(&p, &[a.clone(), a]), Err("duplicate council approval identity"));
    }

    #[test]
    fn wrong_chain_value_key_nonce_epoch_and_action_invalidate_signatures() {
        let original = set();
        let approvals = [approval("a", &original), approval("b", &original)];
        let mut mutations = Vec::new();
        let mut p = original.clone(); p.chain_id = "hone".into(); mutations.push(p);
        let mut p = original.clone(); p.action = ParameterActionV2::Set { key: "base_fee".into(), value: "43".into() }; mutations.push(p);
        let mut p = original.clone(); p.action = ParameterActionV2::Set { key: "clock_min_stake".into(), value: "42".into() }; mutations.push(p);
        let mut p = original.clone(); p.governance_nonce += 1; mutations.push(p);
        let mut p = original.clone(); p.submission_epoch += 1; mutations.push(p);
        let mut p = original.clone(); p.action = ParameterActionV2::Cancel { set_proposal_digest: original.digest().unwrap() }; mutations.push(p);
        for changed in mutations {
            assert_eq!(verify_ok(&changed, &approvals), Err("invalid council approval signature"));
        }
    }

    #[test]
    fn replay_and_wrong_snapshot_fail_closed() {
        let p = set(); let digest = p.digest().unwrap();
        let approvals = [approval("a", &p), approval("b", &p)];
        let accepted = [digest].into_iter().collect();
        assert_eq!(verify_parameter_proposal_v2(&p, &approvals, &council(), [3; 32], &accepted, &BTreeSet::new(), verify), Err("parameter proposal digest replay"));
        let nonces = [p.governance_nonce].into_iter().collect();
        assert_eq!(verify_parameter_proposal_v2(&p, &approvals, &council(), [3; 32], &BTreeSet::new(), &nonces, verify), Err("governance nonce replay"));
        assert_eq!(verify_parameter_proposal_v2(&p, &approvals, &BTreeSet::new(), [3; 32], &BTreeSet::new(), &BTreeSet::new(), verify), Err("missing explicit frozen three-member council"));
        assert_eq!(verify_parameter_proposal_v2(&p, &approvals, &council(), [4; 32], &BTreeSet::new(), &BTreeSet::new(), verify), Err("proposal council root does not match frozen snapshot"));
        let outsider = approval("z", &p);
        assert_eq!(verify_parameter_proposal_v2(&p, &[outsider, approval("a", &p)], &council(), [3; 32], &BTreeSet::new(), &BTreeSet::new(), verify), Err("approval outside frozen council"));
    }

    #[test]
    fn two_epoch_timelock_and_same_authority_cancellation() {
        let pending = set(); assert_eq!(pending.release_epoch().unwrap(), 102);
        let cancel = ChainParameterProposalV2 {
            chain_id: pending.chain_id.clone(),
            action: ParameterActionV2::Cancel { set_proposal_digest: pending.digest().unwrap() },
            governance_nonce: 10, submission_epoch: 101, frozen_council_root: pending.frozen_council_root,
        };
        assert!(cancellation_matches_pending_set(&pending, &cancel).unwrap());
        assert!(verify_ok(&cancel, &[approval("a", &cancel), approval("c", &cancel)]).is_ok());
        let mut late = cancel.clone(); late.submission_epoch = 102;
        assert!(!cancellation_matches_pending_set(&pending, &late).unwrap());
        let mut other_chain = cancel.clone(); other_chain.chain_id = "hone".into();
        assert!(!cancellation_matches_pending_set(&pending, &other_chain).unwrap());
        let mut other_authority = cancel; other_authority.frozen_council_root = [8; 32];
        assert!(!cancellation_matches_pending_set(&pending, &other_authority).unwrap());
        let mut wrong_target = other_authority;
        wrong_target.frozen_council_root = pending.frozen_council_root;
        wrong_target.action = ParameterActionV2::Cancel { set_proposal_digest: [7; 32] };
        assert!(!cancellation_matches_pending_set(&pending, &wrong_target).unwrap());
    }

    #[test]
    fn malformed_key_and_oversize_value_are_rejected() {
        let mut p = set(); p.action = ParameterActionV2::Set { key: "../governance_keys".into(), value: "x".into() };
        assert_eq!(p.validate(), Err("parameter key contains non-canonical characters"));
        p.action = ParameterActionV2::Set { key: "valid_key".into(), value: "x".repeat(16 * 1024 + 1) };
        assert_eq!(p.validate(), Err("parameter value exceeds protocol limit"));
    }
}

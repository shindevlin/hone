//! Dormant migration policy for state-binding epoch certificates.
//!
//! This module deliberately has no store or networking dependency. It defines the
//! fail-closed boundary between legacy seals and a future certificate format. It
//! does not activate the format, persist readiness, or change legacy consensus.

use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub const STATE_CERTIFICATE_V1: u8 = 1;
/// Gate policy, not a presently active chain parameter.
pub const MIN_ACTIVATION_LEAD_EPOCHS: u64 = 20;
pub const ACTIVATION_COUNCIL_SIZE: usize = 3;
pub const ACTIVATION_COUNCIL_THRESHOLD: usize = 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VoteFormat {
    Legacy,
    StateCertificateV1,
}

/// A missing activation is represented explicitly. Epoch zero is never overloaded
/// to mean both "off" and "active from genesis".
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ActivationPolicy {
    pub activation_epoch: Option<u64>,
}

impl ActivationPolicy {
    pub const OFF: Self = Self { activation_epoch: None };

    pub fn format_at(self, epoch: u64) -> VoteFormat {
        match self.activation_epoch {
            Some(first_v1) if epoch >= first_v1 => VoteFormat::StateCertificateV1,
            _ => VoteFormat::Legacy,
        }
    }

    pub fn accepts(self, epoch: u64, format: VoteFormat) -> bool {
        self.format_at(epoch) == format
    }
}

/// Phase one: an authenticated governance decision schedules an anchor and a
/// later activation. `authorization` is opaque here; integration must verify it
/// through the existing governed control path selected by Shin.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledActivation {
    pub chain_id: String,
    pub protocol_version: u8,
    pub anchor_epoch: u64,
    pub activation_epoch: u64,
    /// Cancellation is allowed only at epochs strictly below this value.
    pub cancellation_cutoff_epoch: u64,
    pub authority_id: Vec<u8>,
    pub authorization: Vec<u8>,
}

impl ScheduledActivation {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.protocol_version != STATE_CERTIFICATE_V1 {
            return Err("unsupported certificate version");
        }
        if self.chain_id.is_empty() {
            return Err("empty chain id");
        }
        if self.anchor_epoch == 0 || self.activation_epoch == 0 {
            return Err("anchor and activation epochs must be nonzero");
        }
        if self.activation_epoch <= self.anchor_epoch {
            return Err("activation must follow anchor epoch");
        }
        if self.activation_epoch - self.anchor_epoch < MIN_ACTIVATION_LEAD_EPOCHS {
            return Err("activation lead is below gate minimum");
        }
        if self.cancellation_cutoff_epoch <= self.anchor_epoch
            || self.cancellation_cutoff_epoch >= self.activation_epoch
        {
            return Err("cancellation cutoff must be between anchor and activation");
        }
        if self.authority_id.is_empty() || self.authorization.is_empty() {
            return Err("missing governed schedule authorization");
        }
        Ok(())
    }

    pub fn can_cancel_at(&self, current_epoch: u64) -> bool {
        current_epoch < self.cancellation_cutoff_epoch
    }

    pub fn signing_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"HONE:STATE-CERTIFICATE-SCHEDULE:V1");
        put_bytes(&mut out, self.chain_id.as_bytes());
        out.push(self.protocol_version);
        out.extend_from_slice(&self.anchor_epoch.to_be_bytes());
        out.extend_from_slice(&self.activation_epoch.to_be_bytes());
        out.extend_from_slice(&self.cancellation_cutoff_epoch.to_be_bytes());
        put_bytes(&mut out, &self.authority_id);
        out
    }

    pub fn digest(&self) -> [u8; 32] {
        Sha256::digest(self.signing_bytes()).into()
    }
}

/// Phase two: after `anchor_epoch`, the exact legacy outcome/state and frozen
/// cohort are resolved and acknowledged before activation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivationManifest {
    pub schedule_digest: [u8; 32],
    pub chain_id: String,
    pub protocol_version: u8,
    pub anchor_epoch: u64,
    pub activation_epoch: u64,
    pub legacy_outcome_hash_at_anchor: [u8; 32],
    pub state_commitment_at_anchor: [u8; 32],
    pub validator_snapshot_root: [u8; 32],
    /// Bytewise-sorted account identifiers frozen for activation readiness.
    pub validators: BTreeSet<Vec<u8>>,
}

impl ActivationManifest {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.protocol_version != STATE_CERTIFICATE_V1 {
            return Err("unsupported certificate version");
        }
        if self.chain_id.is_empty() {
            return Err("empty chain id");
        }
        if self.activation_epoch <= self.anchor_epoch {
            return Err("activation must follow anchor epoch");
        }
        if self.validators.is_empty() {
            return Err("empty activation validator set");
        }
        Ok(())
    }

    /// Canonical bytes acknowledged by validators. Signatures are verified by the
    /// node against the keys in the frozen snapshot; public keys are not supplied
    /// by acknowledgements.
    pub fn signing_bytes(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(b"HONE:STATE-CERTIFICATE-ACTIVATION:V1");
        out.extend_from_slice(&self.schedule_digest);
        put_bytes(&mut out, self.chain_id.as_bytes());
        out.push(self.protocol_version);
        out.extend_from_slice(&self.anchor_epoch.to_be_bytes());
        out.extend_from_slice(&self.activation_epoch.to_be_bytes());
        out.extend_from_slice(&self.legacy_outcome_hash_at_anchor);
        out.extend_from_slice(&self.state_commitment_at_anchor);
        out.extend_from_slice(&self.validator_snapshot_root);
        out.extend_from_slice(&(self.validators.len() as u32).to_be_bytes());
        for validator in &self.validators {
            put_bytes(&mut out, validator);
        }
        out
    }

    pub fn digest(&self) -> [u8; 32] {
        Sha256::digest(self.signing_bytes()).into()
    }

    pub fn validate_against(&self, schedule: &ScheduledActivation) -> Result<(), &'static str> {
        schedule.validate()?;
        self.validate()?;
        if self.schedule_digest != schedule.digest()
            || self.chain_id != schedule.chain_id
            || self.protocol_version != schedule.protocol_version
            || self.anchor_epoch != schedule.anchor_epoch
            || self.activation_epoch != schedule.activation_epoch
        {
            return Err("resolved manifest does not match governed schedule");
        }
        Ok(())
    }
}

fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    let len = u32::try_from(bytes.len()).expect("protocol field exceeds u32");
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(bytes);
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GovernedActivationAction {
    Schedule { schedule_digest: [u8; 32] },
    Cancel { schedule_digest: [u8; 32] },
}

/// Canonical, typed governance proposal. This is intentionally not a generic
/// chain parameter and carries no supplied public keys.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivationAuthorityProposal {
    pub chain_id: String,
    pub action: GovernedActivationAction,
    pub governance_snapshot_root: [u8; 32],
    pub nonce: u64,
    pub submission_epoch: u64,
}

impl ActivationAuthorityProposal {
    pub fn signing_bytes(&self) -> Result<Vec<u8>, &'static str> {
        if self.chain_id.is_empty() {
            return Err("empty proposal chain id");
        }
        let mut out = Vec::new();
        out.extend_from_slice(b"HONE:STATE-CERTIFICATE-AUTHORITY:V1");
        put_bytes(&mut out, self.chain_id.as_bytes());
        match self.action {
            GovernedActivationAction::Schedule { schedule_digest } => {
                out.push(1);
                out.extend_from_slice(&schedule_digest);
            }
            GovernedActivationAction::Cancel { schedule_digest } => {
                out.push(2);
                out.extend_from_slice(&schedule_digest);
            }
        }
        out.extend_from_slice(&self.governance_snapshot_root);
        out.extend_from_slice(&self.nonce.to_be_bytes());
        out.extend_from_slice(&self.submission_epoch.to_be_bytes());
        Ok(out)
    }

    pub fn digest(&self) -> Result<[u8; 32], &'static str> {
        Ok(Sha256::digest(self.signing_bytes()?).into())
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CouncilApproval {
    pub council_member: Vec<u8>,
    pub signature: Vec<u8>,
}

/// Verify the already-declared two-of-three council rule against an explicitly
/// supplied frozen council. The caller owns replay persistence and registry-key
/// signature verification; this layer never falls back to compiled identities.
pub fn verify_activation_authority(
    proposal: &ActivationAuthorityProposal,
    approvals: &[CouncilApproval],
    frozen_council: &BTreeSet<Vec<u8>>,
    previously_accepted: &BTreeSet<[u8; 32]>,
    mut verify: impl FnMut(&[u8], &[u8], &[u8]) -> bool,
) -> Result<[u8; 32], &'static str> {
    if frozen_council.len() != ACTIVATION_COUNCIL_SIZE {
        return Err("activation requires an explicit frozen three-member council");
    }
    let bytes = proposal.signing_bytes()?;
    let digest: [u8; 32] = Sha256::digest(&bytes).into();
    if previously_accepted.contains(&digest) {
        return Err("activation authority proposal replay");
    }
    let mut seen = BTreeSet::new();
    for approval in approvals {
        if !frozen_council.contains(&approval.council_member) {
            return Err("approval outside frozen council");
        }
        if !seen.insert(approval.council_member.clone()) {
            return Err("duplicate council approval identity");
        }
        if !verify(&approval.council_member, &bytes, &approval.signature) {
            return Err("invalid council approval signature");
        }
    }
    if seen.len() < ACTIVATION_COUNCIL_THRESHOLD {
        return Err("fewer than two distinct council approvals");
    }
    Ok(digest)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LegacyBridgeBlock {
    pub epoch: u64,
    pub block_hash: [u8; 32],
    pub outcome_hash: [u8; 32],
}

/// Bind every legacy block/outcome after anchor S and before activation A, plus
/// the direct A-1 parent. This does not relabel legacy outcomes as v1-finalized.
pub fn legacy_bridge_root(
    anchor_epoch: u64,
    activation_epoch: u64,
    blocks: &[LegacyBridgeBlock],
    direct_parent_hash: [u8; 32],
) -> Result<[u8; 32], &'static str> {
    if activation_epoch <= anchor_epoch + 1 {
        return Err("activation leaves no legacy bridge range");
    }
    let expected_len = usize::try_from(activation_epoch - anchor_epoch - 1)
        .map_err(|_| "legacy bridge range exceeds platform size")?;
    if blocks.len() != expected_len {
        return Err("legacy bridge is incomplete");
    }
    let mut h = Sha256::new();
    h.update(b"HONE:LEGACY-BRIDGE:V1");
    h.update(anchor_epoch.to_be_bytes());
    h.update(activation_epoch.to_be_bytes());
    h.update((blocks.len() as u64).to_be_bytes());
    for (offset, block) in blocks.iter().enumerate() {
        let expected_epoch = anchor_epoch + 1 + offset as u64;
        if block.epoch != expected_epoch {
            return Err("legacy bridge epochs are not contiguous and ordered");
        }
        h.update(b"HONE:LEGACY-BRIDGE-BLOCK:V1");
        h.update(block.epoch.to_be_bytes());
        h.update(block.block_hash);
        h.update(block.outcome_hash);
    }
    if blocks.last().map(|b| b.block_hash) != Some(direct_parent_hash) {
        return Err("direct A-1 parent does not match bridge tail");
    }
    h.update(b"HONE:LEGACY-BRIDGE-PARENT:V1");
    h.update(direct_parent_hash);
    Ok(h.finalize().into())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadinessAcknowledgement {
    pub validator: Vec<u8>,
    pub manifest_digest: [u8; 32],
    /// Opaque signature bytes; cryptographic verification belongs at the registry
    /// boundary and must use the frozen snapshot key.
    pub signature: Vec<u8>,
}

/// Accept readiness only when every member of the frozen cohort supplied one
/// registry-verified acknowledgement for the exact same manifest.
pub fn complete_readiness(
    current_epoch: u64,
    schedule: &ScheduledActivation,
    manifest: &ActivationManifest,
    acknowledgements: &[ReadinessAcknowledgement],
    mut verify: impl FnMut(&[u8], &[u8], &[u8]) -> bool,
) -> Result<(), &'static str> {
    manifest.validate_against(schedule)?;
    if current_epoch <= manifest.anchor_epoch {
        return Err("readiness cannot be collected before anchor resolution");
    }
    if current_epoch >= manifest.activation_epoch {
        return Err("readiness window has closed");
    }
    let digest = manifest.digest();
    let mut seen = BTreeSet::new();
    for ack in acknowledgements {
        if !manifest.validators.contains(&ack.validator) {
            return Err("acknowledgement from validator outside frozen snapshot");
        }
        if ack.manifest_digest != digest {
            return Err("acknowledgement is for a different activation manifest");
        }
        if !seen.insert(ack.validator.clone()) {
            return Err("duplicate readiness identity");
        }
        if !verify(&ack.validator, &manifest.signing_bytes(), &ack.signature) {
            return Err("invalid readiness signature");
        }
    }
    if seen != manifest.validators {
        return Err("incomplete frozen-cohort readiness");
    }
    Ok(())
}

/// Pure shadow computation: the caller may expose the digest diagnostically, but
/// this function cannot write consensus or local state.
pub fn shadow_digest<T>(input: &T, compute: impl FnOnce(&T) -> [u8; 32]) -> [u8; 32] {
    compute(input)
}

/// Select a digest only when that digest itself has quorum. Arrival order and map
/// iteration cannot choose a minority plurality.
pub fn certificate_winner<'a>(
    verified_votes: impl IntoIterator<Item = (&'a [u8], [u8; 32])>,
    eligible_validators: &BTreeSet<Vec<u8>>,
    quorum: usize,
) -> Result<Option<[u8; 32]>, &'static str> {
    if quorum == 0 || quorum > eligible_validators.len() {
        return Err("invalid quorum for validator snapshot");
    }
    let mut identities = BTreeSet::new();
    let mut by_digest: BTreeMap<[u8; 32], usize> = BTreeMap::new();
    for (validator, digest) in verified_votes {
        if !eligible_validators.contains(validator) {
            return Err("vote outside validator snapshot");
        }
        if !identities.insert(validator.to_vec()) {
            return Err("duplicate validator identity");
        }
        *by_digest.entry(digest).or_default() += 1;
    }
    let winners: Vec<_> = by_digest.into_iter()
        .filter_map(|(digest, count)| (count >= quorum).then_some(digest))
        .collect();
    match winners.as_slice() {
        [] => Ok(None),
        [winner] => Ok(Some(*winner)),
        _ => Err("multiple quorum certificates require equivocation handling"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn validators(names: &[&str]) -> BTreeSet<Vec<u8>> {
        names.iter().map(|s| s.as_bytes().to_vec()).collect()
    }

    fn manifest() -> ActivationManifest {
        let schedule = schedule();
        ActivationManifest {
            schedule_digest: schedule.digest(),
            chain_id: "hone-testnet".into(), protocol_version: 1,
            anchor_epoch: 100, activation_epoch: 120,
            legacy_outcome_hash_at_anchor: [1; 32], state_commitment_at_anchor: [2; 32],
            validator_snapshot_root: [3; 32], validators: validators(&["a", "b", "c"]),
        }
    }

    fn schedule() -> ScheduledActivation {
        ScheduledActivation {
            chain_id: "hone-testnet".into(), protocol_version: 1,
            anchor_epoch: 100, activation_epoch: 120, cancellation_cutoff_epoch: 118,
            authority_id: b"governance".to_vec(), authorization: vec![9],
        }
    }

    #[test]
    fn off_and_pre_activation_are_legacy_only() {
        assert_eq!(ActivationPolicy::OFF.format_at(u64::MAX), VoteFormat::Legacy);
        let policy = ActivationPolicy { activation_epoch: Some(101) };
        assert!(policy.accepts(100, VoteFormat::Legacy));
        assert!(!policy.accepts(100, VoteFormat::StateCertificateV1));
        assert!(!policy.accepts(101, VoteFormat::Legacy));
        assert!(policy.accepts(101, VoteFormat::StateCertificateV1));
    }

    #[test]
    fn manifest_encoding_is_validator_insertion_order_independent() {
        let a = manifest();
        let mut b = manifest();
        b.validators = [b"c".to_vec(), b"a".to_vec(), b"b".to_vec()].into_iter().collect();
        assert_eq!(a.signing_bytes(), b.signing_bytes());
        assert_eq!(a.digest(), b.digest());
    }

    #[test]
    fn schedule_requires_ordering_and_gate_lead() {
        let mut scheduled = schedule();
        scheduled.activation_epoch = scheduled.anchor_epoch;
        assert_eq!(scheduled.validate(), Err("activation must follow anchor epoch"));
        scheduled.activation_epoch = scheduled.anchor_epoch + MIN_ACTIVATION_LEAD_EPOCHS - 1;
        scheduled.cancellation_cutoff_epoch = scheduled.activation_epoch - 1;
        assert_eq!(scheduled.validate(), Err("activation lead is below gate minimum"));
        scheduled.activation_epoch = scheduled.anchor_epoch + MIN_ACTIVATION_LEAD_EPOCHS;
        scheduled.cancellation_cutoff_epoch = scheduled.activation_epoch - 2;
        assert!(scheduled.validate().is_ok());
    }

    #[test]
    fn cancellation_cutoff_is_exclusive() {
        let scheduled = schedule();
        assert!(scheduled.can_cancel_at(117));
        assert!(!scheduled.can_cancel_at(118));
        assert!(!scheduled.can_cancel_at(119));
    }

    #[test]
    fn resolved_manifest_must_match_governed_schedule() {
        let mut m = manifest();
        m.activation_epoch += 1;
        assert_eq!(m.validate_against(&schedule()),
            Err("resolved manifest does not match governed schedule"));
    }

    #[test]
    fn readiness_before_anchor_or_at_activation_is_rejected() {
        let m = manifest();
        assert_eq!(complete_readiness(100, &schedule(), &m, &[], |_, _, _| true),
            Err("readiness cannot be collected before anchor resolution"));
        assert_eq!(complete_readiness(120, &schedule(), &m, &[], |_, _, _| true),
            Err("readiness window has closed"));
    }

    #[test]
    fn readiness_requires_exact_frozen_cohort_and_manifest() {
        let m = manifest();
        let digest = m.digest();
        let ack = |name: &str| ReadinessAcknowledgement {
            validator: name.as_bytes().to_vec(), manifest_digest: digest, signature: vec![7],
        };
        let verify = |_: &[u8], _: &[u8], sig: &[u8]| sig == [7];
        assert_eq!(complete_readiness(101, &schedule(), &m, &[ack("a"), ack("b")], verify),
            Err("incomplete frozen-cohort readiness"));
        assert!(complete_readiness(119, &schedule(), &m, &[ack("c"), ack("a"), ack("b")], verify).is_ok());
    }

    #[test]
    fn mixed_manifest_and_duplicate_readiness_are_rejected() {
        let m = manifest();
        let mut wrong = m.digest(); wrong[0] ^= 1;
        let ack = ReadinessAcknowledgement { validator: b"a".to_vec(), manifest_digest: wrong, signature: vec![7] };
        assert_eq!(complete_readiness(101, &schedule(), &m, &[ack], |_, _, _| true),
            Err("acknowledgement is for a different activation manifest"));
        let good = ReadinessAcknowledgement { validator: b"a".to_vec(), manifest_digest: m.digest(), signature: vec![7] };
        assert_eq!(complete_readiness(101, &schedule(), &m, &[good.clone(), good], |_, _, _| true),
            Err("duplicate readiness identity"));
    }

    #[test]
    fn plurality_below_digest_quorum_does_not_finalize() {
        let eligible = validators(&["a", "b", "c"]);
        let votes = [(b"a".as_slice(), [1; 32]), (b"b".as_slice(), [2; 32]), (b"c".as_slice(), [3; 32])];
        assert_eq!(certificate_winner(votes, &eligible, 2).unwrap(), None);
    }

    #[test]
    fn exact_digest_quorum_is_arrival_order_independent() {
        let eligible = validators(&["a", "b", "c"]);
        let first = [(b"a".as_slice(), [9; 32]), (b"b".as_slice(), [9; 32]), (b"c".as_slice(), [8; 32])];
        let second = [first[2], first[1], first[0]];
        assert_eq!(certificate_winner(first, &eligible, 2).unwrap(), Some([9; 32]));
        assert_eq!(certificate_winner(second, &eligible, 2).unwrap(), Some([9; 32]));
    }

    #[test]
    fn empty_epoch_is_not_a_special_vote_rule() {
        // An empty entries root is just another commitment digest. It still needs quorum.
        let eligible = validators(&["a", "b"]);
        let empty_digest = [0; 32];
        assert_eq!(certificate_winner([(b"a".as_slice(), empty_digest)], &eligible, 2).unwrap(), None);
        assert_eq!(certificate_winner([(b"a".as_slice(), empty_digest), (b"b".as_slice(), empty_digest)], &eligible, 2).unwrap(), Some(empty_digest));
    }

    fn authority_proposal(action: GovernedActivationAction) -> ActivationAuthorityProposal {
        ActivationAuthorityProposal {
            chain_id: "hone-testnet".into(), action, governance_snapshot_root: [4; 32],
            nonce: 7, submission_epoch: 80,
        }
    }

    fn approval(member: &str, proposal: &ActivationAuthorityProposal) -> CouncilApproval {
        let bytes = proposal.signing_bytes().unwrap();
        let mut h = Sha256::new();
        h.update(member.as_bytes()); h.update(&bytes);
        CouncilApproval { council_member: member.as_bytes().to_vec(), signature: h.finalize().to_vec() }
    }

    fn fake_verify(member: &[u8], bytes: &[u8], signature: &[u8]) -> bool {
        let mut h = Sha256::new(); h.update(member); h.update(bytes);
        h.finalize().as_slice() == signature
    }

    #[test]
    fn two_distinct_frozen_council_approvals_authorize() {
        let proposal = authority_proposal(GovernedActivationAction::Schedule { schedule_digest: [5; 32] });
        let council = validators(&["a", "b", "c"]);
        let approvals = [approval("a", &proposal), approval("b", &proposal)];
        assert_eq!(verify_activation_authority(&proposal, &approvals, &council, &BTreeSet::new(), fake_verify).unwrap(), proposal.digest().unwrap());
    }

    #[test]
    fn duplicate_approval_and_replay_are_rejected() {
        let proposal = authority_proposal(GovernedActivationAction::Schedule { schedule_digest: [5; 32] });
        let council = validators(&["a", "b", "c"]);
        let duplicate = approval("a", &proposal);
        assert_eq!(verify_activation_authority(&proposal, &[duplicate.clone(), duplicate], &council, &BTreeSet::new(), fake_verify),
            Err("duplicate council approval identity"));
        let accepted = [proposal.digest().unwrap()].into_iter().collect();
        assert_eq!(verify_activation_authority(&proposal, &[], &council, &accepted, fake_verify),
            Err("activation authority proposal replay"));
    }

    #[test]
    fn schedule_signature_cannot_approve_cancel_or_wrong_chain() {
        let schedule = authority_proposal(GovernedActivationAction::Schedule { schedule_digest: [5; 32] });
        let schedule_approvals = [approval("a", &schedule), approval("b", &schedule)];
        let council = validators(&["a", "b", "c"]);
        let cancel = authority_proposal(GovernedActivationAction::Cancel { schedule_digest: [5; 32] });
        assert_eq!(verify_activation_authority(&cancel, &schedule_approvals, &council, &BTreeSet::new(), fake_verify),
            Err("invalid council approval signature"));
        let mut wrong_chain = schedule.clone(); wrong_chain.chain_id = "hone".into();
        assert_eq!(verify_activation_authority(&wrong_chain, &schedule_approvals, &council, &BTreeSet::new(), fake_verify),
            Err("invalid council approval signature"));
    }

    #[test]
    fn absent_or_non_three_member_council_fails_closed() {
        let proposal = authority_proposal(GovernedActivationAction::Schedule { schedule_digest: [5; 32] });
        assert_eq!(verify_activation_authority(&proposal, &[], &BTreeSet::new(), &BTreeSet::new(), fake_verify),
            Err("activation requires an explicit frozen three-member council"));
    }

    fn bridge_blocks() -> Vec<LegacyBridgeBlock> {
        (101..120).map(|epoch| LegacyBridgeBlock {
            epoch, block_hash: [epoch as u8; 32], outcome_hash: [(epoch + 1) as u8; 32],
        }).collect()
    }

    #[test]
    fn bridge_binds_ordered_complete_legacy_range_and_parent() {
        let blocks = bridge_blocks();
        let root = legacy_bridge_root(100, 120, &blocks, [119; 32]).unwrap();
        let mut changed = blocks.clone(); changed[12].outcome_hash[0] ^= 1;
        assert_ne!(root, legacy_bridge_root(100, 120, &changed, [119; 32]).unwrap());
        let mut reordered = blocks.clone(); reordered.swap(0, 1);
        assert_eq!(legacy_bridge_root(100, 120, &reordered, [119; 32]),
            Err("legacy bridge epochs are not contiguous and ordered"));
        assert_eq!(legacy_bridge_root(100, 120, &blocks[..18], [119; 32]),
            Err("legacy bridge is incomplete"));
        assert_eq!(legacy_bridge_root(100, 120, &blocks, [7; 32]),
            Err("direct A-1 parent does not match bridge tail"));
    }
}

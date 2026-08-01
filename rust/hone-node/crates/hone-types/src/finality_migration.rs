//! Dormant migration policy for state-binding epoch certificates.
//!
//! This module deliberately has no store or networking dependency. It defines the
//! fail-closed boundary between legacy seals and a future certificate format. It
//! does not activate the format, persist readiness, or change legacy consensus.

use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub const STATE_CERTIFICATE_V1: u8 = 1;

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivationManifest {
    pub chain_id: String,
    pub protocol_version: u8,
    pub activation_epoch: u64,
    pub last_legacy_epoch: u64,
    pub last_legacy_outcome_hash: [u8; 32],
    pub pre_activation_state_commitment: [u8; 32],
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
        if self.activation_epoch == 0 {
            return Err("activation epoch zero is reserved");
        }
        if self.last_legacy_epoch.checked_add(1) != Some(self.activation_epoch) {
            return Err("activation must immediately follow the anchored legacy epoch");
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
        put_bytes(&mut out, self.chain_id.as_bytes());
        out.push(self.protocol_version);
        out.extend_from_slice(&self.activation_epoch.to_be_bytes());
        out.extend_from_slice(&self.last_legacy_epoch.to_be_bytes());
        out.extend_from_slice(&self.last_legacy_outcome_hash);
        out.extend_from_slice(&self.pre_activation_state_commitment);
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
}

fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    let len = u32::try_from(bytes.len()).expect("protocol field exceeds u32");
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(bytes);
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
    manifest: &ActivationManifest,
    acknowledgements: &[ReadinessAcknowledgement],
    mut verify: impl FnMut(&[u8], &[u8], &[u8]) -> bool,
) -> Result<(), &'static str> {
    manifest.validate()?;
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
        ActivationManifest {
            chain_id: "hone-testnet".into(), protocol_version: 1,
            activation_epoch: 101, last_legacy_epoch: 100,
            last_legacy_outcome_hash: [1; 32], pre_activation_state_commitment: [2; 32],
            validator_snapshot_root: [3; 32], validators: validators(&["a", "b", "c"]),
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
    fn activation_must_anchor_immediately_preceding_legacy_epoch() {
        let mut m = manifest();
        m.last_legacy_epoch = 99;
        assert_eq!(m.validate(), Err("activation must immediately follow the anchored legacy epoch"));
    }

    #[test]
    fn readiness_requires_exact_frozen_cohort_and_manifest() {
        let m = manifest();
        let digest = m.digest();
        let ack = |name: &str| ReadinessAcknowledgement {
            validator: name.as_bytes().to_vec(), manifest_digest: digest, signature: vec![7],
        };
        let verify = |_: &[u8], _: &[u8], sig: &[u8]| sig == [7];
        assert_eq!(complete_readiness(&m, &[ack("a"), ack("b")], verify),
            Err("incomplete frozen-cohort readiness"));
        assert!(complete_readiness(&m, &[ack("c"), ack("a"), ack("b")], verify).is_ok());
    }

    #[test]
    fn mixed_manifest_and_duplicate_readiness_are_rejected() {
        let m = manifest();
        let mut wrong = m.digest(); wrong[0] ^= 1;
        let ack = ReadinessAcknowledgement { validator: b"a".to_vec(), manifest_digest: wrong, signature: vec![7] };
        assert_eq!(complete_readiness(&m, &[ack], |_, _, _| true),
            Err("acknowledgement is for a different activation manifest"));
        let good = ReadinessAcknowledgement { validator: b"a".to_vec(), manifest_digest: m.digest(), signature: vec![7] };
        assert_eq!(complete_readiness(&m, &[good.clone(), good], |_, _, _| true),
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
}

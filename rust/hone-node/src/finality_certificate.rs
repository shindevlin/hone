//! Dormant, deterministic persistence for state-binding finality certificates.
//!
//! This module has no runtime caller while certificate v1 is feature-OFF. It
//! deliberately reuses the existing finality column family and never mutates
//! ledger state, blocks, balances, or epoch metadata.

#![allow(dead_code)]

use anyhow::{bail, ensure, Context, Result};
use sha2::{Digest, Sha256};

use crate::store::Store;

const DOMAIN: &[u8] = b"HONE_FINALITY_CERTIFICATE_V1\0";
const HASH_LEN: usize = 32;
const SIG_LEN: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CertificateSignatureV1 {
    pub node_id: String,
    pub signature: [u8; SIG_LEN],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FinalityCertificateV1 {
    pub epoch: u64,
    pub commitment_digest: [u8; HASH_LEN],
    pub previous_certificate_hash: [u8; HASH_LEN],
    pub validator_snapshot_root: [u8; HASH_LEN],
    /// Exact canonical commitment bytes. Replay verifies their digest instead
    /// of reconstructing them from mutable local state.
    pub commitment_bytes: Vec<u8>,
    pub signatures: Vec<CertificateSignatureV1>,
}

impl FinalityCertificateV1 {
    pub fn new(
        epoch: u64,
        commitment_bytes: Vec<u8>,
        previous_certificate_hash: [u8; HASH_LEN],
        validator_snapshot_root: [u8; HASH_LEN],
        mut signatures: Vec<CertificateSignatureV1>,
    ) -> Result<Self> {
        signatures.sort_by(|a, b| a.node_id.as_bytes().cmp(b.node_id.as_bytes()));
        for pair in signatures.windows(2) {
            ensure!(pair[0].node_id != pair[1].node_id, "duplicate certificate signer");
        }
        ensure!(!signatures.is_empty(), "certificate has no signatures");
        for signer in &signatures {
            validate_node_id(&signer.node_id)?;
        }
        let commitment_digest = Sha256::digest(&commitment_bytes).into();
        Ok(Self {
            epoch,
            commitment_digest,
            previous_certificate_hash,
            validator_snapshot_root,
            commitment_bytes,
            signatures,
        })
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        ensure!(Sha256::digest(&self.commitment_bytes).as_slice() == self.commitment_digest,
            "commitment digest mismatch");
        ensure!(self.commitment_bytes.len() <= u32::MAX as usize, "commitment too large");
        ensure!(self.signatures.len() <= u16::MAX as usize, "too many signatures");

        let mut out = Vec::new();
        out.extend_from_slice(DOMAIN);
        out.extend_from_slice(&self.epoch.to_be_bytes());
        out.extend_from_slice(&self.commitment_digest);
        out.extend_from_slice(&self.previous_certificate_hash);
        out.extend_from_slice(&self.validator_snapshot_root);
        out.extend_from_slice(&(self.commitment_bytes.len() as u32).to_be_bytes());
        out.extend_from_slice(&self.commitment_bytes);
        out.extend_from_slice(&(self.signatures.len() as u16).to_be_bytes());

        let mut previous: Option<&[u8]> = None;
        for signer in &self.signatures {
            validate_node_id(&signer.node_id)?;
            let id = signer.node_id.as_bytes();
            if let Some(prev) = previous {
                ensure!(prev < id, "certificate signers are not uniquely sorted");
            }
            ensure!(id.len() <= u16::MAX as usize, "node id too long");
            out.extend_from_slice(&(id.len() as u16).to_be_bytes());
            out.extend_from_slice(id);
            out.extend_from_slice(&signer.signature);
            previous = Some(id);
        }
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<Self> {
        let mut cursor = Cursor::new(bytes);
        ensure!(cursor.take(DOMAIN.len())? == DOMAIN, "wrong certificate domain/version");
        let epoch = cursor.u64()?;
        let commitment_digest = cursor.array::<HASH_LEN>()?;
        let previous_certificate_hash = cursor.array::<HASH_LEN>()?;
        let validator_snapshot_root = cursor.array::<HASH_LEN>()?;
        let commitment_len = cursor.u32()? as usize;
        let commitment_bytes = cursor.take(commitment_len)?.to_vec();
        let signer_count = cursor.u16()? as usize;
        ensure!(signer_count > 0, "certificate has no signatures");
        let mut signatures = Vec::with_capacity(signer_count);
        for _ in 0..signer_count {
            let id_len = cursor.u16()? as usize;
            let node_id = std::str::from_utf8(cursor.take(id_len)?)
                .context("node id is not UTF-8")?.to_owned();
            validate_node_id(&node_id)?;
            signatures.push(CertificateSignatureV1 {
                node_id,
                signature: cursor.array::<SIG_LEN>()?,
            });
        }
        ensure!(cursor.remaining() == 0, "trailing certificate bytes");
        for pair in signatures.windows(2) {
            ensure!(pair[0].node_id.as_bytes() < pair[1].node_id.as_bytes(),
                "certificate signers are not uniquely sorted");
        }
        ensure!(Sha256::digest(&commitment_bytes).as_slice() == commitment_digest,
            "commitment digest mismatch");
        Ok(Self {
            epoch,
            commitment_digest,
            previous_certificate_hash,
            validator_snapshot_root,
            commitment_bytes,
            signatures,
        })
    }

    pub fn certificate_hash(&self) -> Result<[u8; HASH_LEN]> {
        Ok(Sha256::digest(self.encode()?).into())
    }
}

/// Append one certificate when the governed activation epoch enables v1.
/// `None` is the default feature-OFF state and returns without any store read or
/// write. Existing identical bytes are idempotent; conflicting or out-of-order
/// writes fail closed.
pub fn persist_if_active(
    store: &Store,
    activation_epoch: Option<u64>,
    anchor_hash: [u8; HASH_LEN],
    certificate: &FinalityCertificateV1,
) -> Result<bool> {
    let Some(activation) = activation_epoch else { return Ok(false) };
    if certificate.epoch < activation {
        return Ok(false);
    }

    let encoded = certificate.encode()?;
    if let Some(existing) = store.read_finality_v1(certificate.epoch)? {
        ensure!(existing == encoded, "conflicting certificate already persisted");
        return Ok(false);
    }

    let entries = store.finality_v1_entries()?;
    if let Some((latest_epoch, latest_bytes)) = entries.last() {
        ensure!(certificate.epoch > *latest_epoch, "out-of-order certificate persistence");
        let latest = FinalityCertificateV1::decode(latest_bytes)?;
        ensure!(certificate.previous_certificate_hash == latest.certificate_hash()?,
            "certificate does not extend persisted chain");
    } else {
        ensure!(certificate.previous_certificate_hash == anchor_hash,
            "first certificate does not extend activation anchor");
    }
    store.write_finality_v1(certificate.epoch, &encoded)?;
    Ok(true)
}

/// Load and validate the entire persisted certificate chain. These bytes are
/// the restart/replay authority for signatures; ledger state must separately be
/// replayed from blocks and matched to each embedded commitment.
pub fn load_chain(store: &Store, anchor_hash: [u8; HASH_LEN]) -> Result<Vec<FinalityCertificateV1>> {
    let mut expected_previous = anchor_hash;
    let mut previous_epoch = None;
    let mut out = Vec::new();
    for (key_epoch, bytes) in store.finality_v1_entries()? {
        let cert = FinalityCertificateV1::decode(&bytes)?;
        ensure!(cert.epoch == key_epoch, "certificate epoch/key mismatch");
        if let Some(prev) = previous_epoch {
            ensure!(cert.epoch > prev, "certificate epochs not increasing");
        }
        ensure!(cert.previous_certificate_hash == expected_previous,
            "broken certificate hash chain");
        expected_previous = cert.certificate_hash()?;
        previous_epoch = Some(cert.epoch);
        out.push(cert);
    }
    Ok(out)
}

fn validate_node_id(node_id: &str) -> Result<()> {
    ensure!(!node_id.is_empty(), "empty node id");
    ensure!(node_id.len() <= 255, "node id too long");
    ensure!(node_id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.')),
        "non-canonical node id");
    Ok(())
}

struct Cursor<'a> { bytes: &'a [u8], pos: usize }

impl<'a> Cursor<'a> {
    fn new(bytes: &'a [u8]) -> Self { Self { bytes, pos: 0 } }
    fn remaining(&self) -> usize { self.bytes.len().saturating_sub(self.pos) }
    fn take(&mut self, len: usize) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(len).context("certificate length overflow")?;
        if end > self.bytes.len() { bail!("truncated certificate"); }
        let value = &self.bytes[self.pos..end];
        self.pos = end;
        Ok(value)
    }
    fn array<const N: usize>(&mut self) -> Result<[u8; N]> {
        Ok(self.take(N)?.try_into().expect("length checked"))
    }
    fn u16(&mut self) -> Result<u16> { Ok(u16::from_be_bytes(self.array()?)) }
    fn u32(&mut self) -> Result<u32> { Ok(u32::from_be_bytes(self.array()?)) }
    fn u64(&mut self) -> Result<u64> { Ok(u64::from_be_bytes(self.array()?)) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sig(node: &str, byte: u8) -> CertificateSignatureV1 {
        CertificateSignatureV1 { node_id: node.to_owned(), signature: [byte; SIG_LEN] }
    }

    fn cert(epoch: u64, previous: [u8; 32]) -> FinalityCertificateV1 {
        FinalityCertificateV1::new(
            epoch, format!("commitment-{epoch}").into_bytes(), previous, [7; 32],
            vec![sig("nebra", 2), sig("grouchly", 1)],
        ).unwrap()
    }

    fn store() -> (Store, tempfile::TempDir) {
        let dir = tempfile::Builder::new().prefix("hone_finality_v1_").tempdir().unwrap();
        (Store::open(dir.path()).unwrap(), dir)
    }

    #[test]
    fn canonical_round_trip_sorts_signers_and_locks_bytes() {
        let certificate = cert(9, [3; 32]);
        assert_eq!(certificate.signatures[0].node_id, "grouchly");
        let bytes = certificate.encode().unwrap();
        assert_eq!(FinalityCertificateV1::decode(&bytes).unwrap(), certificate);
        assert_eq!(bytes, certificate.encode().unwrap());
    }

    #[test]
    fn malformed_or_noncanonical_encoding_is_rejected() {
        assert!(FinalityCertificateV1::new(
            1, vec![1], [0; 32], [0; 32], vec![sig("same", 1), sig("same", 2)]
        ).is_err());
        let mut bytes = cert(1, [0; 32]).encode().unwrap();
        bytes.push(0);
        assert!(FinalityCertificateV1::decode(&bytes).is_err());
    }

    #[test]
    fn feature_off_has_exactly_zero_persistent_output() {
        let (store, _dir) = store();
        let before = store.persistence_fingerprint();
        assert!(!persist_if_active(&store, None, [0; 32], &cert(10, [0; 32])).unwrap());
        assert_eq!(store.latest_finality(), None);
        assert_eq!(store.latest_epoch(), None);
        assert_eq!(store.persistence_fingerprint(), before);
    }

    #[test]
    fn persistence_is_append_only_idempotent_and_replay_validated() {
        let (store, _dir) = store();
        let anchor = [4; 32];
        let first = cert(20, anchor);
        assert!(persist_if_active(&store, Some(20), anchor, &first).unwrap());
        assert!(!persist_if_active(&store, Some(20), anchor, &first).unwrap());
        let second = cert(22, first.certificate_hash().unwrap());
        assert!(persist_if_active(&store, Some(20), anchor, &second).unwrap());
        assert_eq!(load_chain(&store, anchor).unwrap(), vec![first, second]);
    }

    #[test]
    fn v1_namespace_coexists_with_legacy_finality_bytes() {
        let (store, _dir) = store();
        let legacy = br#"{"legacy":true}"#;
        store.write_finality(20, legacy).unwrap();

        let anchor = [4; 32];
        let certificate = cert(20, anchor);
        assert!(persist_if_active(&store, Some(20), anchor, &certificate).unwrap());

        assert_eq!(store.read_finality(20).unwrap().unwrap(), legacy);
        assert_eq!(store.read_finality_v1(20).unwrap().unwrap(), certificate.encode().unwrap());
        assert_eq!(load_chain(&store, anchor).unwrap(), vec![certificate]);
        assert_eq!(store.latest_finality(), Some(20));
    }

    #[test]
    fn persistence_rejects_wrong_anchor_and_conflict() {
        let (store, _dir) = store();
        let first = cert(20, [4; 32]);
        assert!(persist_if_active(&store, Some(20), [9; 32], &first).is_err());
        persist_if_active(&store, Some(20), [4; 32], &first).unwrap();
        let conflict = FinalityCertificateV1::new(
            20, b"other".to_vec(), [4; 32], [7; 32], vec![sig("grouchly", 3)]
        ).unwrap();
        assert!(persist_if_active(&store, Some(20), [4; 32], &conflict).is_err());
    }
}

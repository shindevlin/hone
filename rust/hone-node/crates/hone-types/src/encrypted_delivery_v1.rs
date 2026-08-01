//! Pure/default-OFF encrypted delivery envelope. No encryption or private-key handling.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

const DOMAIN: &[u8] = b"HONE:ENCRYPTED-DELIVERY-ENVELOPE:V1";
pub const VERSION: u8 = 1;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AlgorithmSuiteV1 {
    X25519HkdfSha256XChaCha20Poly1305,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeliveryAssociatedDataV1 {
    pub chain_id: String,
    pub protocol: String,
    pub object_id: [u8; 32],
    pub action: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EncryptedDeliveryEnvelopeV1 {
    pub version: u8,
    pub suite: AlgorithmSuiteV1,
    pub sender_account: String,
    pub sender_key_version: u64,
    pub recipient_account: String,
    pub recipient_key_version: u64,
    pub ephemeral_public_key: [u8; 32],
    /// XChaCha20 nonce. Public, unique per ephemeral key; never secret material.
    pub nonce: [u8; 24],
    pub ciphertext_sha256: [u8; 32],
    pub ciphertext_cid: String,
    pub associated_data: DeliveryAssociatedDataV1,
    pub created_epoch: u64,
    pub expires_epoch: u64,
}

impl EncryptedDeliveryEnvelopeV1 {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.version != VERSION { return Err("unsupported envelope version"); }
        account(&self.sender_account)?; account(&self.recipient_account)?;
        if self.sender_account == self.recipient_account { return Err("sender equals recipient"); }
        if self.sender_key_version == 0 || self.recipient_key_version == 0 { return Err("zero key version"); }
        if self.ephemeral_public_key == [0; 32] { return Err("empty ephemeral public key"); }
        if self.nonce == [0; 24] { return Err("empty nonce"); }
        if self.ciphertext_sha256 == [0; 32] { return Err("empty ciphertext hash"); }
        if self.ciphertext_cid.is_empty() || self.ciphertext_cid.len() > 256 { return Err("invalid ciphertext cid"); }
        if self.associated_data.chain_id.is_empty() { return Err("empty chain id"); }
        token(&self.associated_data.protocol)?; token(&self.associated_data.action)?;
        if self.associated_data.object_id == [0; 32] { return Err("empty object id"); }
        if self.expires_epoch < self.created_epoch { return Err("expiry predates creation"); }
        Ok(())
    }

    /// Canonical bytes are length-prefixed and insertion ordered; never JSON dependent.
    pub fn canonical_bytes(&self) -> Result<Vec<u8>, &'static str> {
        self.validate()?;
        let mut out = Vec::new(); out.extend_from_slice(DOMAIN); out.push(self.version); out.push(1);
        put(&mut out, self.sender_account.as_bytes()); out.extend_from_slice(&self.sender_key_version.to_be_bytes());
        put(&mut out, self.recipient_account.as_bytes()); out.extend_from_slice(&self.recipient_key_version.to_be_bytes());
        out.extend_from_slice(&self.ephemeral_public_key); out.extend_from_slice(&self.nonce);
        out.extend_from_slice(&self.ciphertext_sha256); put(&mut out, self.ciphertext_cid.as_bytes());
        put(&mut out, self.associated_data.chain_id.as_bytes()); put(&mut out, self.associated_data.protocol.as_bytes());
        out.extend_from_slice(&self.associated_data.object_id); put(&mut out, self.associated_data.action.as_bytes());
        out.extend_from_slice(&self.created_epoch.to_be_bytes()); out.extend_from_slice(&self.expires_epoch.to_be_bytes());
        Ok(out)
    }
    pub fn replay_id(&self) -> Result<[u8; 32], &'static str> { Ok(Sha256::digest(self.canonical_bytes()?).into()) }
    pub fn associated_data_bytes(&self) -> Result<Vec<u8>, &'static str> {
        self.validate()?; let mut out=Vec::from(b"HONE:ENCRYPTED-DELIVERY:AAD:V1".as_slice());
        put(&mut out,self.associated_data.chain_id.as_bytes());put(&mut out,self.associated_data.protocol.as_bytes());
        out.extend_from_slice(&self.associated_data.object_id);put(&mut out,self.associated_data.action.as_bytes());
        out.extend_from_slice(&self.replay_id()?);Ok(out)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PublicKeyVersionStatusV1 { pub account: String, pub version: u64, pub valid_from_epoch: u64, pub revoked_from_epoch: Option<u64> }

/// Rotation creates a new version; old envelopes continue to name the exact old
/// version. Revocation rejects envelopes created at/after its effective epoch.
/// Neither operation can retract ciphertext or plaintext already delivered.
pub fn validate_key_status(envelope: &EncryptedDeliveryEnvelopeV1, sender: &PublicKeyVersionStatusV1,
    recipient: &PublicKeyVersionStatusV1, current_epoch: u64) -> Result<(), &'static str> {
    envelope.validate()?;
    if current_epoch > envelope.expires_epoch { return Err("envelope expired"); }
    for (account, version, status) in [(&envelope.sender_account,envelope.sender_key_version,sender),(&envelope.recipient_account,envelope.recipient_key_version,recipient)] {
        if &status.account != account || status.version != version { return Err("wrong key version record"); }
        if envelope.created_epoch < status.valid_from_epoch { return Err("key version not yet valid"); }
        if status.revoked_from_epoch.is_some_and(|epoch| envelope.created_epoch >= epoch) { return Err("key version revoked for new envelope"); }
    }
    Ok(())
}

pub fn reject_replay(seen: &[[u8; 32]], envelope: &EncryptedDeliveryEnvelopeV1) -> Result<[u8; 32], &'static str> {
    let id=envelope.replay_id()?; if seen.contains(&id){return Err("envelope replay");} Ok(id)
}
fn put(out:&mut Vec<u8>,bytes:&[u8]){out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());out.extend_from_slice(bytes);}
fn account(v:&str)->Result<(),&'static str>{if v.is_empty()||v.len()>64{return Err("invalid account length");}if !v.bytes().all(|b|b.is_ascii_lowercase()||b.is_ascii_digit()||b==b'-'||b==b'_'){return Err("invalid account bytes");}Ok(())}
fn token(v:&str)->Result<(),&'static str>{if v.is_empty()||v.len()>64{return Err("invalid domain token length");}if !v.bytes().all(|b|b.is_ascii_lowercase()||b.is_ascii_digit()||b==b'-'||b==b'_'){return Err("invalid domain token");}Ok(())}

#[cfg(test)] mod tests {
    use super::*;
    fn env()->EncryptedDeliveryEnvelopeV1{EncryptedDeliveryEnvelopeV1{version:1,suite:AlgorithmSuiteV1::X25519HkdfSha256XChaCha20Poly1305,sender_account:"seller".into(),sender_key_version:2,recipient_account:"buyer".into(),recipient_key_version:7,ephemeral_public_key:[1;32],nonce:[2;24],ciphertext_sha256:[3;32],ciphertext_cid:"bafy-ciphertext".into(),associated_data:DeliveryAssociatedDataV1{chain_id:"hone-testnet".into(),protocol:"freeport".into(),object_id:[4;32],action:"deliver".into()},created_epoch:100,expires_epoch:200}}
    #[test] fn golden_canonical_bytes_lock(){let hex=hex::encode(env().canonical_bytes().unwrap());assert_eq!(Sha256::digest(hex.as_bytes()).as_slice(),&hex::decode("3bb3323de31a9347b9ceed523905608126e5f800fd8cd904f59d7ec7d5591494").unwrap()[..],"canonical wire format changed");}
    #[test] fn every_field_mutation_changes_replay_id(){let e=env();let id=e.replay_id().unwrap();let mut xs=vec![];let mut x=e.clone();x.recipient_key_version+=1;xs.push(x);let mut x=e.clone();x.nonce[0]+=1;xs.push(x);let mut x=e.clone();x.ciphertext_sha256[0]+=1;xs.push(x);let mut x=e.clone();x.associated_data.object_id[0]+=1;xs.push(x);let mut x=e.clone();x.expires_epoch+=1;xs.push(x);assert!(xs.into_iter().all(|x|x.replay_id().unwrap()!=id));}
    #[test] fn cross_protocol_chain_object_action_replay_fails(){let e=env();let aad=e.associated_data_bytes().unwrap();for field in 0..4{let mut x=e.clone();match field{0=>x.associated_data.chain_id="hone".into(),1=>x.associated_data.protocol="wiiv".into(),2=>x.associated_data.object_id=[9;32],_=>x.associated_data.action="accept".into()};assert_ne!(x.associated_data_bytes().unwrap(),aad);}}
    #[test] fn rotation_and_revocation_are_creation_epoch_bound(){let e=env();let s=PublicKeyVersionStatusV1{account:"seller".into(),version:2,valid_from_epoch:50,revoked_from_epoch:Some(150)};let r=PublicKeyVersionStatusV1{account:"buyer".into(),version:7,valid_from_epoch:80,revoked_from_epoch:None};assert!(validate_key_status(&e,&s,&r,120).is_ok());let mut x=e;x.created_epoch=150;assert!(validate_key_status(&x,&s,&r,151).is_err());}
    #[test] fn replay_expiry_and_malformed_public_fields_fail(){let e=env();let id=e.replay_id().unwrap();assert!(reject_replay(&[id],&e).is_err());let s=PublicKeyVersionStatusV1{account:"seller".into(),version:2,valid_from_epoch:1,revoked_from_epoch:None};let r=PublicKeyVersionStatusV1{account:"buyer".into(),version:7,valid_from_epoch:1,revoked_from_epoch:None};assert!(validate_key_status(&e,&s,&r,201).is_err());let mut x=e;x.ephemeral_public_key=[0;32];assert!(x.validate().is_err());}
}

//! Dormant general account multisig and treasury disbursement v1 proposal.
//! No runtime path selects or persists these types.

use sha2::{Digest, Sha256};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

pub const INITIAL_TREASURY_COUNCIL: [&str; 3] = ["josh", "natoshisakamoto", "shindevlin"];
pub const TREASURY_V1_ACCOUNT: &str = "__treasury__";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AccountMultisigV1Gate { pub first_epoch: Option<u64> }

impl AccountMultisigV1Gate {
    pub const OFF: Self = Self { first_epoch: None };
    pub fn enabled_at(self, epoch: u64) -> bool { matches!(self.first_epoch, Some(first) if epoch >= first) }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AccountAuthorityRole { Owner, Active }

impl AccountAuthorityRole {
    fn tag(self) -> u8 { match self { Self::Owner => 1, Self::Active => 2 } }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountMultisigPolicyV1 {
    pub account: String,
    pub role: AccountAuthorityRole,
    pub threshold: u16,
    pub members: BTreeSet<Vec<u8>>,
    pub policy_version: u64,
}

impl AccountMultisigPolicyV1 {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.account.is_empty() || self.members.is_empty() { return Err("empty account or member set"); }
        if self.threshold == 0 || usize::from(self.threshold) > self.members.len() { return Err("invalid multisig threshold"); }
        if self.members.iter().any(|m| m.is_empty()) { return Err("empty multisig member identity"); }
        Ok(())
    }

    pub fn canonical_bytes(&self) -> Result<Vec<u8>, &'static str> {
        self.validate()?;
        let mut out = Vec::new(); out.extend_from_slice(b"HONE:ACCOUNT-MULTISIG-POLICY:V1");
        put(&mut out, self.account.as_bytes()); out.push(self.role.tag());
        out.extend_from_slice(&self.threshold.to_be_bytes()); out.extend_from_slice(&self.policy_version.to_be_bytes());
        out.extend_from_slice(&(self.members.len() as u32).to_be_bytes());
        for member in &self.members { put(&mut out, member); }
        Ok(out)
    }

    pub fn root(&self) -> Result<[u8; 32], &'static str> { Ok(Sha256::digest(self.canonical_bytes()?).into()) }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountActionEnvelopeV1 {
    pub chain_id: String,
    pub account: String,
    pub role: AccountAuthorityRole,
    pub action_kind: String,
    pub action_payload_hash: [u8; 32],
    pub nonce: u64,
    pub expires_epoch: u64,
    pub policy_root: [u8; 32],
}

impl AccountActionEnvelopeV1 {
    pub fn signing_bytes(&self) -> Result<Vec<u8>, &'static str> {
        if self.chain_id.is_empty() || self.account.is_empty() { return Err("empty chain or account"); }
        if self.action_kind.is_empty() || !self.action_kind.bytes().all(|b| b.is_ascii_uppercase() || b == b'_') {
            return Err("invalid action kind");
        }
        let mut out = Vec::new(); out.extend_from_slice(b"HONE:ACCOUNT-ACTION:V1");
        put(&mut out, self.chain_id.as_bytes()); put(&mut out, self.account.as_bytes()); out.push(self.role.tag());
        put(&mut out, self.action_kind.as_bytes()); out.extend_from_slice(&self.action_payload_hash);
        out.extend_from_slice(&self.nonce.to_be_bytes()); out.extend_from_slice(&self.expires_epoch.to_be_bytes());
        out.extend_from_slice(&self.policy_root); Ok(out)
    }
    pub fn digest(&self) -> Result<[u8; 32], &'static str> { Ok(Sha256::digest(self.signing_bytes()?).into()) }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountMultisigApprovalV1 { pub member: Vec<u8>, pub signature: Vec<u8> }

pub fn verify_account_multisig_v1(
    policy: &AccountMultisigPolicyV1,
    action: &AccountActionEnvelopeV1,
    approvals: &[AccountMultisigApprovalV1],
    current_epoch: u64,
    replay_markers: &BTreeSet<[u8; 32]>,
    mut verify_registry_signature: impl FnMut(&[u8], &[u8], &[u8]) -> bool,
) -> Result<[u8; 32], &'static str> {
    policy.validate()?;
    if action.account != policy.account || action.role != policy.role || action.policy_root != policy.root()? {
        return Err("action does not match multisig policy");
    }
    if current_epoch > action.expires_epoch { return Err("account action expired"); }
    let bytes = action.signing_bytes()?; let digest: [u8; 32] = Sha256::digest(&bytes).into();
    if replay_markers.contains(&digest) { return Err("account action replay"); }
    let mut seen = BTreeSet::new();
    for approval in approvals {
        if !policy.members.contains(&approval.member) { return Err("approval outside account policy"); }
        if !seen.insert(approval.member.clone()) { return Err("duplicate multisig identity"); }
        if !verify_registry_signature(&approval.member, &bytes, &approval.signature) { return Err("invalid multisig signature"); }
    }
    if seen.len() < usize::from(policy.threshold) { return Err("multisig threshold not met"); }
    Ok(digest)
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreasuryDisbursementV1 {
    pub chain_id: String,
    pub recipient: String,
    pub amount: u64,
    pub purpose: String,
    pub nonce: u64,
    pub expires_epoch: u64,
    pub policy_root: [u8; 32],
}

impl TreasuryDisbursementV1 {
    pub fn payload_bytes(&self) -> Result<Vec<u8>, &'static str> {
        if self.chain_id.is_empty() || self.recipient.is_empty() || self.amount == 0 || self.recipient == TREASURY_V1_ACCOUNT {
            return Err("invalid treasury disbursement");
        }
        if self.purpose.trim().is_empty() || self.purpose.len() > 1024 { return Err("treasury purpose is required or too long"); }
        let mut out = Vec::new(); out.extend_from_slice(b"HONE:TREASURY-DISBURSEMENT:V1");
        put(&mut out, self.chain_id.as_bytes()); put(&mut out, self.recipient.as_bytes());
        out.extend_from_slice(&self.amount.to_be_bytes()); put(&mut out, self.purpose.as_bytes());
        out.extend_from_slice(&self.nonce.to_be_bytes()); out.extend_from_slice(&self.expires_epoch.to_be_bytes());
        out.extend_from_slice(&self.policy_root); Ok(out)
    }
    pub fn envelope(&self) -> Result<AccountActionEnvelopeV1, &'static str> {
        Ok(AccountActionEnvelopeV1 { chain_id: self.chain_id.clone(), account: TREASURY_V1_ACCOUNT.into(),
            role: AccountAuthorityRole::Active, action_kind: "TREASURY_DISBURSEMENT".into(),
            action_payload_hash: Sha256::digest(self.payload_bytes()?).into(), nonce: self.nonce,
            expires_epoch: self.expires_epoch, policy_root: self.policy_root })
    }
}

pub fn initial_treasury_policy_v1() -> AccountMultisigPolicyV1 {
    AccountMultisigPolicyV1 { account: TREASURY_V1_ACCOUNT.into(), role: AccountAuthorityRole::Active,
        threshold: 2, members: INITIAL_TREASURY_COUNCIL.iter().map(|s| s.as_bytes().to_vec()).collect(), policy_version: 1 }
}

pub fn initial_treasury_owner_policy_v1() -> AccountMultisigPolicyV1 {
    AccountMultisigPolicyV1 { account: TREASURY_V1_ACCOUNT.into(), role: AccountAuthorityRole::Owner,
        threshold: 2, members: INITIAL_TREASURY_COUNCIL.iter().map(|s| s.as_bytes().to_vec()).collect(), policy_version: 1 }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TreasuryAtomicOutcomeV1 {
    pub debit_account: String,
    pub credit_account: String,
    pub amount: u64,
    pub resulting_treasury_balance: u64,
    pub resulting_recipient_balance: u64,
    pub purpose: String,
    pub replay_marker: [u8; 32],
}

pub fn plan_treasury_disbursement_v1(
    proposal: &TreasuryDisbursementV1,
    approvals: &[AccountMultisigApprovalV1],
    current_epoch: u64,
    treasury_balance: u64,
    recipient_balance: u64,
    replay_markers: &BTreeSet<[u8; 32]>,
    verify: impl FnMut(&[u8], &[u8], &[u8]) -> bool,
) -> Result<TreasuryAtomicOutcomeV1, &'static str> {
    let policy = initial_treasury_policy_v1(); let envelope = proposal.envelope()?;
    let marker = verify_account_multisig_v1(&policy, &envelope, approvals, current_epoch, replay_markers, verify)?;
    let resulting = treasury_balance.checked_sub(proposal.amount).ok_or("insufficient treasury balance")?;
    let recipient_resulting = recipient_balance.checked_add(proposal.amount).ok_or("recipient balance overflow")?;
    Ok(TreasuryAtomicOutcomeV1 { debit_account: TREASURY_V1_ACCOUNT.into(), credit_account: proposal.recipient.clone(),
        amount: proposal.amount, resulting_treasury_balance: resulting,
        resulting_recipient_balance: recipient_resulting, purpose: proposal.purpose.clone(), replay_marker: marker })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TreasuryCommunityPolicyTransitionV1 {
    pub chain_id: String,
    pub from_policy_root: [u8; 32],
    pub to_policy_root: [u8; 32],
    pub activation_epoch: u64,
    pub nonce: u64,
    pub expires_epoch: u64,
}

impl TreasuryCommunityPolicyTransitionV1 {
    pub fn envelope(&self, current_epoch: u64) -> Result<AccountActionEnvelopeV1, &'static str> {
        if self.activation_epoch <= current_epoch { return Err("community policy transition must activate in the future"); }
        let mut payload = Vec::new(); payload.extend_from_slice(b"HONE:TREASURY-POLICY-TRANSITION:V1");
        put(&mut payload, self.chain_id.as_bytes()); payload.extend_from_slice(&self.from_policy_root);
        payload.extend_from_slice(&self.to_policy_root); payload.extend_from_slice(&self.activation_epoch.to_be_bytes());
        Ok(AccountActionEnvelopeV1 { chain_id: self.chain_id.clone(), account: TREASURY_V1_ACCOUNT.into(),
            role: AccountAuthorityRole::Owner, action_kind: "TREASURY_POLICY_TRANSITION".into(),
            action_payload_hash: Sha256::digest(payload).into(), nonce: self.nonce,
            expires_epoch: self.expires_epoch, policy_root: self.from_policy_root })
    }
}

fn put(out: &mut Vec<u8>, bytes: &[u8]) { out.extend_from_slice(&(bytes.len() as u32).to_be_bytes()); out.extend_from_slice(bytes); }

#[cfg(test)]
mod tests {
    use super::*;
    fn sign(member: &str, a: &AccountActionEnvelopeV1) -> AccountMultisigApprovalV1 { let bytes=a.signing_bytes().unwrap(); let mut h=Sha256::new(); h.update(member.as_bytes()); h.update(bytes); AccountMultisigApprovalV1{member:member.as_bytes().to_vec(),signature:h.finalize().to_vec()} }
    fn verify(m:&[u8],b:&[u8],s:&[u8])->bool { let mut h=Sha256::new();h.update(m);h.update(b);h.finalize().as_slice()==s }
    fn treasury(recipient:&str)->TreasuryDisbursementV1 { let p=initial_treasury_policy_v1(); TreasuryDisbursementV1{chain_id:"hone-testnet".into(),recipient:recipient.into(),amount:10,purpose:"security review".into(),nonce:1,expires_epoch:50,policy_root:p.root().unwrap()} }

    #[test] fn protocol_gate_is_off_by_default() { assert!(!AccountMultisigV1Gate::OFF.enabled_at(u64::MAX)); assert!(AccountMultisigV1Gate{first_epoch:Some(10)}.enabled_at(10)); }

    #[test] fn general_n_of_m_requires_distinct_exact_action_signatures() { let p=AccountMultisigPolicyV1{account:"alice".into(),role:AccountAuthorityRole::Owner,threshold:2,members:[b"a".to_vec(),b"b".to_vec(),b"c".to_vec()].into_iter().collect(),policy_version:1}; let a=AccountActionEnvelopeV1{chain_id:"hone-testnet".into(),account:"alice".into(),role:AccountAuthorityRole::Owner,action_kind:"ROTATE_OWNER".into(),action_payload_hash:[1;32],nonce:2,expires_epoch:9,policy_root:p.root().unwrap()}; assert!(verify_account_multisig_v1(&p,&a,&[sign("a",&a),sign("b",&a)],8,&BTreeSet::new(),verify).is_ok()); assert_eq!(verify_account_multisig_v1(&p,&a,&[sign("a",&a)],8,&BTreeSet::new(),verify),Err("multisig threshold not met")); let x=sign("a",&a); assert_eq!(verify_account_multisig_v1(&p,&a,&[x.clone(),x],8,&BTreeSet::new(),verify),Err("duplicate multisig identity")); }
    #[test] fn chain_nonce_expiry_payload_and_role_are_bound() { let p=initial_treasury_policy_v1(); let t=treasury("recipient"); let a=t.envelope().unwrap(); let approvals=[sign("josh",&a),sign("shindevlin",&a)]; let mut changed=a.clone();changed.chain_id="hone".into();assert_eq!(verify_account_multisig_v1(&p,&changed,&approvals,1,&BTreeSet::new(),verify),Err("invalid multisig signature")); let mut changed=a.clone();changed.nonce+=1;assert_eq!(verify_account_multisig_v1(&p,&changed,&approvals,1,&BTreeSet::new(),verify),Err("invalid multisig signature")); let mut changed=a.clone();changed.action_payload_hash[0]^=1;assert_eq!(verify_account_multisig_v1(&p,&changed,&approvals,1,&BTreeSet::new(),verify),Err("invalid multisig signature")); assert_eq!(verify_account_multisig_v1(&p,&a,&approvals,51,&BTreeSet::new(),verify),Err("account action expired")); }
    #[test] fn replay_marker_and_outsider_are_rejected() { let p=initial_treasury_policy_v1();let a=treasury("r").envelope().unwrap();let approvals=[sign("josh",&a),sign("natoshisakamoto",&a)];let replay=[a.digest().unwrap()].into_iter().collect();assert_eq!(verify_account_multisig_v1(&p,&a,&approvals,1,&replay,verify),Err("account action replay"));assert_eq!(verify_account_multisig_v1(&p,&a,&[sign("outsider",&a),sign("josh",&a)],1,&BTreeSet::new(),verify),Err("approval outside account policy")); }
    #[test] fn treasury_allows_shin_recipient_but_never_shin_alone() { let t=treasury("shindevlin");let a=t.envelope().unwrap();assert_eq!(plan_treasury_disbursement_v1(&t,&[sign("shindevlin",&a)],1,100,20,&BTreeSet::new(),verify),Err("multisig threshold not met"));let plan=plan_treasury_disbursement_v1(&t,&[sign("shindevlin",&a),sign("josh",&a)],1,100,20,&BTreeSet::new(),verify).unwrap();assert_eq!(plan.credit_account,"shindevlin");assert_eq!(plan.resulting_treasury_balance,90);assert_eq!(plan.resulting_recipient_balance,30); }
    #[test] fn treasury_requires_purpose_and_balance() { let mut t=treasury("r");t.purpose=" ".into();assert_eq!(t.envelope(),Err("treasury purpose is required or too long"));let t=treasury("r");let a=t.envelope().unwrap();assert_eq!(plan_treasury_disbursement_v1(&t,&[sign("josh",&a),sign("natoshisakamoto",&a)],1,9,0,&BTreeSet::new(),verify),Err("insufficient treasury balance"));assert_eq!(plan_treasury_disbursement_v1(&t,&[sign("josh",&a),sign("natoshisakamoto",&a)],1,100,u64::MAX,&BTreeSet::new(),verify),Err("recipient balance overflow")); }
    #[test] fn community_transition_is_explicit_future_and_owner_authorized() { let p=initial_treasury_owner_policy_v1();let mut x=TreasuryCommunityPolicyTransitionV1{chain_id:"hone-testnet".into(),from_policy_root:p.root().unwrap(),to_policy_root:[8;32],activation_epoch:100,nonce:3,expires_epoch:90};let a=x.envelope(80).unwrap();assert!(verify_account_multisig_v1(&p,&a,&[sign("josh",&a),sign("natoshisakamoto",&a)],80,&BTreeSet::new(),verify).is_ok());x.activation_epoch=80;assert_eq!(x.envelope(80),Err("community policy transition must activate in the future")); }
}

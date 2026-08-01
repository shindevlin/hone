//! Dormant, pure schema helpers for true 2-of-3 chain-parameter governance.
//!
//! No entry type, API, store write, activation or legacy-path change is wired here.

use anyhow::{ensure, Result};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub const VERSION: u8 = 2;
pub const COUNCIL_SIZE: usize = 3;
pub const APPROVAL_THRESHOLD: usize = 2;

const SNAPSHOT_DOMAIN: &[u8] = b"HONE:CHAIN-PARAM-COUNCIL:V2";
const PROPOSAL_DOMAIN: &[u8] = b"HONE:CHAIN-PARAM-PROPOSAL:V2";
const APPROVAL_DOMAIN: &[u8] = b"HONE:CHAIN-PARAM-APPROVAL:V2";
const OUTCOME_DOMAIN: &[u8] = b"HONE:CHAIN-PARAM-OUTCOME:V2";

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CouncilMemberV2 {
    pub account: String,
    pub posting_public_key: [u8; 32],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CouncilSnapshotV2 {
    members: Vec<CouncilMemberV2>,
}

impl CouncilSnapshotV2 {
    pub fn new(mut members: Vec<CouncilMemberV2>) -> Result<Self> {
        ensure!(
            members.len() == COUNCIL_SIZE,
            "v2 council must contain exactly {COUNCIL_SIZE} members"
        );
        members.sort_by(|a, b| a.account.as_bytes().cmp(b.account.as_bytes()));
        for member in &members {
            validate_account(&member.account)?;
        }
        ensure!(
            members
                .windows(2)
                .all(|pair| pair[0].account != pair[1].account),
            "v2 council contains duplicate account"
        );
        ensure!(
            members
                .iter()
                .map(|member| member.posting_public_key)
                .collect::<BTreeSet<_>>()
                .len()
                == COUNCIL_SIZE,
            "v2 council contains duplicate posting public key"
        );
        Ok(Self { members })
    }

    pub fn members(&self) -> &[CouncilMemberV2] {
        &self.members
    }

    pub fn root(&self) -> [u8; 32] {
        Sha256::digest(self.encode()).into()
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::new();
        out.extend_from_slice(SNAPSHOT_DOMAIN);
        out.push(VERSION);
        out.push(COUNCIL_SIZE as u8);
        out.push(APPROVAL_THRESHOLD as u8);
        for member in &self.members {
            put_bytes(&mut out, member.account.as_bytes());
            out.extend_from_slice(&member.posting_public_key);
        }
        out
    }

    pub fn contains(&self, account: &str) -> bool {
        self.members
            .binary_search_by(|member| member.account.as_str().cmp(account))
            .is_ok()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChainParameterProposalV2 {
    pub chain_id: String,
    pub key: String,
    pub value: Vec<u8>,
    pub proposer: String,
    pub submitted_epoch: u64,
    pub activate_epoch: u64,
    pub expires_epoch: u64,
    pub council_snapshot_root: [u8; 32],
}

impl ChainParameterProposalV2 {
    pub fn validate(&self, council: &CouncilSnapshotV2) -> Result<()> {
        ensure!(!self.chain_id.is_empty(), "chain id must not be empty");
        validate_param_key(&self.key)?;
        validate_account(&self.proposer)?;
        ensure!(
            council.contains(&self.proposer),
            "proposer is not in council snapshot"
        );
        ensure!(
            self.council_snapshot_root == council.root(),
            "proposal council snapshot root mismatch"
        );
        ensure!(
            self.activate_epoch > self.submitted_epoch,
            "activation must follow submission"
        );
        ensure!(
            self.expires_epoch >= self.activate_epoch,
            "expiry must not precede activation"
        );
        ensure!(!self.value.is_empty(), "parameter value must not be empty");
        Ok(())
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        ensure!(!self.chain_id.is_empty(), "chain id must not be empty");
        ensure!(
            self.chain_id.len() <= u32::MAX as usize,
            "chain id exceeds u32"
        );
        validate_param_key(&self.key)?;
        validate_account(&self.proposer)?;
        ensure!(
            self.value.len() <= u32::MAX as usize,
            "parameter value exceeds u32"
        );
        let mut out = Vec::new();
        out.extend_from_slice(PROPOSAL_DOMAIN);
        out.push(VERSION);
        put_bytes(&mut out, self.chain_id.as_bytes());
        put_bytes(&mut out, self.key.as_bytes());
        put_bytes(&mut out, &self.value);
        put_bytes(&mut out, self.proposer.as_bytes());
        out.extend_from_slice(&self.submitted_epoch.to_be_bytes());
        out.extend_from_slice(&self.activate_epoch.to_be_bytes());
        out.extend_from_slice(&self.expires_epoch.to_be_bytes());
        out.extend_from_slice(&self.council_snapshot_root);
        Ok(out)
    }

    pub fn id(&self) -> Result<[u8; 32]> {
        Ok(Sha256::digest(self.encode()?).into())
    }

    pub fn approval_message(&self, member: &str, approve: bool) -> Result<Vec<u8>> {
        validate_account(member)?;
        let mut out = Vec::new();
        out.extend_from_slice(APPROVAL_DOMAIN);
        out.push(VERSION);
        put_bytes(&mut out, self.chain_id.as_bytes());
        out.extend_from_slice(&self.id()?);
        put_bytes(&mut out, member.as_bytes());
        out.push(u8::from(approve));
        Ok(out)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApprovalV2 {
    pub member: String,
    pub approve: bool,
    /// Hash of the public signed approval entry; signatures remain in the ledger.
    pub entry_hash: [u8; 32],
    /// Public Ed25519 signature over `approval_message`; never private material.
    pub signature: [u8; 64],
}

impl ApprovalV2 {
    pub fn encode(&self, proposal_id: &[u8; 32]) -> Result<Vec<u8>> {
        validate_account(&self.member)?;
        let mut out = Vec::new();
        out.extend_from_slice(APPROVAL_DOMAIN);
        out.push(VERSION);
        out.extend_from_slice(proposal_id);
        put_bytes(&mut out, self.member.as_bytes());
        out.push(u8::from(self.approve));
        out.extend_from_slice(&self.entry_hash);
        out.extend_from_slice(&self.signature);
        Ok(out)
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActivationPlanV2 {
    /// These mutations must be committed in one RocksDB WriteBatch.
    pub mutations: Vec<StateMutationV2>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StateMutationV2 {
    Put { key: String, value: Vec<u8> },
}

/// Pure activation planner. It cannot write state and returns an empty plan while
/// the feature is off or the activation epoch has not arrived.
pub fn plan_activation_v2(
    feature_activation_epoch: u64,
    current_epoch: u64,
    proposal: &ChainParameterProposalV2,
    council: &CouncilSnapshotV2,
    approvals: &[ApprovalV2],
    already_consumed: bool,
    previous_value: Option<&[u8]>,
) -> Result<ActivationPlanV2> {
    if feature_activation_epoch == 0 || current_epoch < feature_activation_epoch {
        return Ok(ActivationPlanV2 {
            mutations: Vec::new(),
        });
    }
    proposal.validate(council)?;
    ensure!(!already_consumed, "proposal already consumed");
    ensure!(
        current_epoch >= proposal.activate_epoch,
        "proposal timelock has not elapsed"
    );
    ensure!(
        current_epoch <= proposal.expires_epoch,
        "proposal has expired"
    );

    let mut decisions = BTreeMap::new();
    for approval in approvals {
        ensure!(
            council.contains(&approval.member),
            "approval signer is not in snapshot"
        );
        ensure!(
            decisions
                .insert(approval.member.as_str(), approval.approve)
                .is_none(),
            "duplicate approval identity"
        );
    }
    let yes = decisions.values().filter(|decision| **decision).count();
    ensure!(yes >= APPROVAL_THRESHOLD, "proposal lacks 2-of-3 approval");

    let proposal_id = proposal.id()?;
    let outcome = encode_outcome(
        proposal,
        current_epoch,
        &proposal_id,
        approvals,
        previous_value,
    )?;
    Ok(ActivationPlanV2 {
        mutations: vec![
            StateMutationV2::Put {
                key: format!("chain_param:{}", proposal.key),
                value: proposal.value.clone(),
            },
            StateMutationV2::Put {
                key: outcome_key(&proposal_id),
                value: outcome,
            },
        ],
    })
}

pub fn council_key(root: &[u8; 32]) -> String {
    format!("chain_param_v2:council:{}", hex::encode(root))
}

pub fn proposal_key(id: &[u8; 32]) -> String {
    format!("chain_param_v2:proposal:{}", hex::encode(id))
}

pub fn approval_key(id: &[u8; 32], member: &str) -> Result<String> {
    validate_account(member)?;
    Ok(format!(
        "chain_param_v2:approval:{}:{}",
        hex::encode(id),
        member
    ))
}

pub fn activation_index_key(epoch: u64, id: &[u8; 32]) -> String {
    format!("chain_param_v2:activate:{epoch:016x}:{}", hex::encode(id))
}

pub fn key_epoch_index_key(parameter_key: &str, epoch: u64) -> Result<String> {
    validate_param_key(parameter_key)?;
    Ok(format!(
        "chain_param_v2:key_epoch:{parameter_key}:{epoch:016x}"
    ))
}

pub fn outcome_key(id: &[u8; 32]) -> String {
    format!("chain_param_v2:outcome:{}", hex::encode(id))
}

fn encode_outcome(
    proposal: &ChainParameterProposalV2,
    applied_epoch: u64,
    proposal_id: &[u8; 32],
    approvals: &[ApprovalV2],
    previous_value: Option<&[u8]>,
) -> Result<Vec<u8>> {
    let mut hashes = approvals
        .iter()
        .filter(|approval| approval.approve)
        .map(|approval| (approval.member.as_bytes(), approval.entry_hash))
        .collect::<Vec<_>>();
    hashes.sort_by(|a, b| a.0.cmp(b.0));
    ensure!(
        hashes.len() >= APPROVAL_THRESHOLD,
        "outcome lacks approval evidence"
    );
    let mut out = Vec::new();
    out.extend_from_slice(OUTCOME_DOMAIN);
    out.push(VERSION);
    out.extend_from_slice(proposal_id);
    out.extend_from_slice(&applied_epoch.to_be_bytes());
    put_bytes(&mut out, proposal.key.as_bytes());
    out.extend_from_slice(&previous_value.map(Sha256::digest).unwrap_or_default());
    out.extend_from_slice(&Sha256::digest(&proposal.value));
    out.push(hashes.len() as u8);
    for (member, hash) in hashes {
        put_bytes(&mut out, member);
        out.extend_from_slice(&hash);
    }
    Ok(out)
}

fn validate_account(account: &str) -> Result<()> {
    ensure!(
        !account.is_empty() && account.len() <= 64,
        "invalid account length"
    );
    ensure!(
        account.bytes().all(|byte| byte.is_ascii_lowercase()
            || byte.is_ascii_digit()
            || byte == b'-'
            || byte == b'_'),
        "account contains unsupported bytes"
    );
    Ok(())
}

fn validate_param_key(key: &str) -> Result<()> {
    ensure!(
        !key.is_empty() && key.len() <= 64,
        "invalid parameter key length"
    );
    ensure!(
        key.bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_'),
        "parameter key must match [a-z0-9_]+"
    );
    Ok(())
}

fn put_bytes(out: &mut Vec<u8>, bytes: &[u8]) {
    let len = u32::try_from(bytes.len()).expect("validated field exceeds u32");
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(bytes);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn council(order: &[usize]) -> CouncilSnapshotV2 {
        let members = [
            CouncilMemberV2 {
                account: "josh".into(),
                posting_public_key: [1; 32],
            },
            CouncilMemberV2 {
                account: "natoshisakamoto".into(),
                posting_public_key: [2; 32],
            },
            CouncilMemberV2 {
                account: "shindevlin".into(),
                posting_public_key: [3; 32],
            },
        ];
        CouncilSnapshotV2::new(order.iter().map(|index| members[*index].clone()).collect()).unwrap()
    }

    fn proposal(council: &CouncilSnapshotV2) -> ChainParameterProposalV2 {
        ChainParameterProposalV2 {
            chain_id: "hone-testnet".into(),
            key: "base_fee".into(),
            value: b"42".to_vec(),
            proposer: "shindevlin".into(),
            submitted_epoch: 10,
            activate_epoch: 12,
            expires_epoch: 20,
            council_snapshot_root: council.root(),
        }
    }

    fn approval(member: &str, approve: bool, byte: u8) -> ApprovalV2 {
        ApprovalV2 {
            member: member.into(),
            approve,
            entry_hash: [byte; 32],
            signature: [byte.wrapping_add(10); 64],
        }
    }

    #[test]
    fn council_root_is_insertion_order_independent() {
        let root = council(&[0, 1, 2]).root();
        assert_eq!(root, council(&[2, 0, 1]).root());
        assert_eq!(
            hex::encode(root),
            "c48cf44b94c61f10c3c230c1d33e18483238ecb7a33b52c0248bb62ca99ea112"
        );
    }

    #[test]
    fn council_rejects_duplicate_identity_or_key() {
        let duplicate_identity = vec![
            CouncilMemberV2 {
                account: "josh".into(),
                posting_public_key: [1; 32],
            },
            CouncilMemberV2 {
                account: "josh".into(),
                posting_public_key: [2; 32],
            },
            CouncilMemberV2 {
                account: "shindevlin".into(),
                posting_public_key: [3; 32],
            },
        ];
        assert!(CouncilSnapshotV2::new(duplicate_identity).is_err());
        let duplicate_key = vec![
            CouncilMemberV2 {
                account: "josh".into(),
                posting_public_key: [1; 32],
            },
            CouncilMemberV2 {
                account: "natoshisakamoto".into(),
                posting_public_key: [1; 32],
            },
            CouncilMemberV2 {
                account: "shindevlin".into(),
                posting_public_key: [3; 32],
            },
        ];
        assert!(CouncilSnapshotV2::new(duplicate_key).is_err());
    }

    #[test]
    fn proposal_and_approval_messages_bind_all_authority_inputs() {
        let council = council(&[0, 1, 2]);
        let base = proposal(&council);
        let id = base.id().unwrap();
        assert_eq!(
            hex::encode(id),
            "17269c0279c7329afce0b96a097d8852cb8a7d1d46e08f862bcd79109b8271ab"
        );
        assert_eq!(
            hex::encode(Sha256::digest(
                approval("josh", true, 1).encode(&id).unwrap()
            )),
            "464b5200751e0949b27ac63650a71fdd2c2ff57582de02b7008a0d3d002d9403"
        );
        let mut changed = base.clone();
        changed.value.push(b'0');
        assert_ne!(id, changed.id().unwrap());
        let mut changed = base.clone();
        changed.activate_epoch += 1;
        assert_ne!(id, changed.id().unwrap());
        assert_ne!(
            base.approval_message("josh", true).unwrap(),
            base.approval_message("natoshisakamoto", true).unwrap()
        );
        assert_ne!(
            base.approval_message("josh", true).unwrap(),
            base.approval_message("josh", false).unwrap()
        );
    }

    #[test]
    fn feature_off_and_pre_activation_produce_zero_mutations() {
        let council = council(&[0, 1, 2]);
        let proposal = proposal(&council);
        let approvals = [approval("josh", true, 1), approval("shindevlin", true, 2)];
        assert!(
            plan_activation_v2(0, 12, &proposal, &council, &approvals, false, None)
                .unwrap()
                .mutations
                .is_empty()
        );
        assert!(
            plan_activation_v2(15, 12, &proposal, &council, &approvals, false, None)
                .unwrap()
                .mutations
                .is_empty()
        );
    }

    #[test]
    fn exactly_two_distinct_snapshot_members_authorize_atomic_plan() {
        let council = council(&[0, 1, 2]);
        let proposal = proposal(&council);
        let approvals = [approval("josh", true, 1), approval("shindevlin", true, 2)];
        let plan = plan_activation_v2(11, 12, &proposal, &council, &approvals, false, Some(b"41"))
            .unwrap();
        assert_eq!(plan.mutations.len(), 2);
        assert_eq!(
            plan.mutations[0],
            StateMutationV2::Put {
                key: "chain_param:base_fee".into(),
                value: b"42".to_vec()
            }
        );
        assert!(
            matches!(&plan.mutations[1], StateMutationV2::Put { key, .. } if key == &outcome_key(&proposal.id().unwrap()))
        );
    }

    #[test]
    fn duplicate_one_of_three_and_one_yes_are_rejected() {
        let council = council(&[0, 1, 2]);
        let proposal = proposal(&council);
        assert!(plan_activation_v2(
            11,
            12,
            &proposal,
            &council,
            &[approval("josh", true, 1), approval("josh", true, 2)],
            false,
            None
        )
        .is_err());
        assert!(plan_activation_v2(
            11,
            12,
            &proposal,
            &council,
            &[approval("josh", true, 1), approval("shindevlin", false, 2)],
            false,
            None
        )
        .is_err());
    }

    #[test]
    fn restart_replay_marker_blocks_second_consumption() {
        let council = council(&[0, 1, 2]);
        let proposal = proposal(&council);
        let approvals = [approval("josh", true, 1), approval("shindevlin", true, 2)];
        assert!(plan_activation_v2(11, 12, &proposal, &council, &approvals, true, None).is_err());
    }

    #[test]
    fn keys_are_fixed_and_parameter_names_cannot_escape_namespace() {
        let id = [0xab; 32];
        assert_eq!(
            proposal_key(&id),
            format!("chain_param_v2:proposal:{}", "ab".repeat(32))
        );
        assert_eq!(
            activation_index_key(42, &id),
            format!(
                "chain_param_v2:activate:000000000000002a:{}",
                "ab".repeat(32)
            )
        );
        assert_eq!(
            key_epoch_index_key("base_fee", 42).unwrap(),
            "chain_param_v2:key_epoch:base_fee:000000000000002a"
        );
        let mut invalid = proposal(&council(&[0, 1, 2]));
        invalid.key = "base_fee:escape".into();
        assert!(invalid.encode().is_err());
    }
}

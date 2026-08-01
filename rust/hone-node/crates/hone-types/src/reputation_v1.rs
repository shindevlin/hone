//! Pure, dormant Reputation V1 primitives.
//!
//! This module has no storage, ledger entry, API, activation, reward, or quorum
//! integration. Policy constants are proposals and remain unresolved.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

pub const REPUTATION_V1_DOMAIN: &[u8] = b"HONE:REPUTATION:V1";

/// PROPOSED / UNRESOLVED policy defaults. None are consensus-active.
pub const PROPOSED_MIN_SCORE: i32 = -10_000;
pub const PROPOSED_MAX_SCORE: i32 = 10_000;
pub const PROPOSED_BOOTSTRAP_SCORE: i32 = 0;
pub const PROPOSED_DECAY_PERIOD_EPOCHS: u64 = 10_000;
pub const PROPOSED_DECAY_NUMERATOR: i32 = 99;
pub const PROPOSED_DECAY_DENOMINATOR: i32 = 100;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReputationDomain {
    QuorumParticipation,
    InferenceReview,
    SensorVouch,
    Freeport,
    Wiiv,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReputationOutcome {
    ObjectiveSuccess,
    ObjectiveFailure,
    EvidenceUpheld,
    EvidenceRejected,
}

/// A chain-verifiable reputation observation. No caller-selected score delta and
/// no validator quality grade are representable.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReputationEventV1 {
    pub chain_id: String,
    pub domain: ReputationDomain,
    pub subject: String,
    pub actor: String,
    pub conflict_id: [u8; 32],
    pub evidence_digest: [u8; 32],
    pub outcome_digest: [u8; 32],
    pub outcome: ReputationOutcome,
    pub snapshot_epoch: u64,
    pub event_epoch: u64,
}

impl ReputationEventV1 {
    pub fn signing_bytes(&self) -> Result<Vec<u8>, &'static str> {
        if self.chain_id.is_empty() { return Err("empty chain id"); }
        validate_account(&self.subject)?;
        validate_account(&self.actor)?;
        if self.actor == self.subject { return Err("self-vouch is forbidden"); }
        if self.conflict_id == [0; 32] { return Err("empty conflict id"); }
        if self.evidence_digest == [0; 32] { return Err("empty evidence digest"); }
        if self.outcome_digest == [0; 32] { return Err("empty outcome digest"); }
        if self.event_epoch < self.snapshot_epoch { return Err("event predates snapshot"); }
        let mut out = Vec::new();
        out.extend_from_slice(REPUTATION_V1_DOMAIN);
        put(&mut out, self.chain_id.as_bytes());
        out.push(domain_tag(&self.domain));
        put(&mut out, self.subject.as_bytes());
        put(&mut out, self.actor.as_bytes());
        out.extend_from_slice(&self.conflict_id);
        out.extend_from_slice(&self.evidence_digest);
        out.extend_from_slice(&self.outcome_digest);
        out.push(outcome_tag(self.outcome));
        out.extend_from_slice(&self.snapshot_epoch.to_be_bytes());
        out.extend_from_slice(&self.event_epoch.to_be_bytes());
        Ok(out)
    }

    pub fn id(&self) -> Result<[u8; 32], &'static str> {
        Ok(Sha256::digest(self.signing_bytes()?).into())
    }

    pub fn conflict_key(&self) -> Vec<u8> {
        let mut out = vec![domain_tag(&self.domain)];
        put(&mut out, self.actor.as_bytes());
        out.extend_from_slice(&self.conflict_id);
        out
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReputationPolicyV1 {
    pub min_score: i32,
    pub max_score: i32,
    pub bootstrap_score: i32,
    pub decay_period_epochs: u64,
    pub decay_numerator: i32,
    pub decay_denominator: i32,
    pub deltas: BTreeMap<(ReputationDomain, u8), i32>,
}

impl ReputationPolicyV1 {
    pub fn proposed_unresolved() -> Self {
        let mut deltas = BTreeMap::new();
        for domain in [ReputationDomain::QuorumParticipation, ReputationDomain::InferenceReview,
            ReputationDomain::SensorVouch, ReputationDomain::Freeport, ReputationDomain::Wiiv] {
            deltas.insert((domain.clone(), outcome_tag(ReputationOutcome::ObjectiveSuccess)), 10);
            deltas.insert((domain.clone(), outcome_tag(ReputationOutcome::ObjectiveFailure)), -20);
            deltas.insert((domain.clone(), outcome_tag(ReputationOutcome::EvidenceUpheld)), 5);
            deltas.insert((domain, outcome_tag(ReputationOutcome::EvidenceRejected)), -10);
        }
        Self { min_score: PROPOSED_MIN_SCORE, max_score: PROPOSED_MAX_SCORE,
            bootstrap_score: PROPOSED_BOOTSTRAP_SCORE,
            decay_period_epochs: PROPOSED_DECAY_PERIOD_EPOCHS,
            decay_numerator: PROPOSED_DECAY_NUMERATOR,
            decay_denominator: PROPOSED_DECAY_DENOMINATOR, deltas }
    }

    pub fn validate(&self) -> Result<(), &'static str> {
        if self.min_score > self.bootstrap_score || self.bootstrap_score > self.max_score { return Err("invalid score bounds"); }
        if self.decay_period_epochs == 0 { return Err("zero decay period"); }
        if self.decay_denominator <= 0 || self.decay_numerator < 0 || self.decay_numerator > self.decay_denominator { return Err("invalid decay ratio"); }
        Ok(())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReputationStateV1 {
    pub score: i32,
    pub last_decay_epoch: u64,
    pub accepted_events: BTreeMap<[u8; 32], ()>,
    pub conflict_outcomes: BTreeMap<Vec<u8>, [u8; 32]>,
}

impl ReputationStateV1 {
    pub fn bootstrap(policy: &ReputationPolicyV1, epoch: u64) -> Result<Self, &'static str> {
        policy.validate()?;
        Ok(Self { score: policy.bootstrap_score, last_decay_epoch: epoch,
            accepted_events: BTreeMap::new(), conflict_outcomes: BTreeMap::new() })
    }
}

pub fn apply_event(policy: &ReputationPolicyV1, state: &mut ReputationStateV1,
    event: &ReputationEventV1) -> Result<i32, &'static str> {
    policy.validate()?;
    let id = event.id()?;
    if state.accepted_events.contains_key(&id) { return Err("event replay"); }
    let conflict = event.conflict_key();
    if let Some(prior) = state.conflict_outcomes.get(&conflict) {
        if prior != &event.outcome_digest { return Err("actor equivocation in conflict domain"); }
        return Err("conflict outcome replay");
    }
    decay_to(policy, state, event.snapshot_epoch)?;
    let delta = policy.deltas.get(&(event.domain.clone(), outcome_tag(event.outcome)))
        .ok_or("outcome has no deterministic policy mapping")?;
    state.score = state.score.saturating_add(*delta).clamp(policy.min_score, policy.max_score);
    state.accepted_events.insert(id, ());
    state.conflict_outcomes.insert(conflict, event.outcome_digest);
    Ok(state.score)
}

pub fn decay_to(policy: &ReputationPolicyV1, state: &mut ReputationStateV1,
    snapshot_epoch: u64) -> Result<i32, &'static str> {
    policy.validate()?;
    if snapshot_epoch < state.last_decay_epoch { return Err("snapshot epoch regression"); }
    let periods = (snapshot_epoch - state.last_decay_epoch) / policy.decay_period_epochs;
    for _ in 0..periods {
        let distance = state.score as i64 - policy.bootstrap_score as i64;
        state.score = (policy.bootstrap_score as i64
            + distance * policy.decay_numerator as i64 / policy.decay_denominator as i64)
            .clamp(policy.min_score as i64, policy.max_score as i64) as i32;
    }
    state.last_decay_epoch = state.last_decay_epoch.saturating_add(periods.saturating_mul(policy.decay_period_epochs));
    Ok(state.score)
}

/// Signer count remains independent of reputation. It rises only when the
/// configured signer set becomes odd: 3→2, 4→2, 5→3, 6→3.
pub const fn signer_threshold(member_count: usize) -> usize { (member_count + 1) / 2 }

fn validate_account(value: &str) -> Result<(), &'static str> {
    if value.is_empty() || value.len() > 64 { return Err("invalid account length"); }
    if !value.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_') { return Err("invalid account bytes"); }
    Ok(())
}
fn domain_tag(v: &ReputationDomain) -> u8 { match v { ReputationDomain::QuorumParticipation=>1, ReputationDomain::InferenceReview=>2, ReputationDomain::SensorVouch=>3, ReputationDomain::Freeport=>4, ReputationDomain::Wiiv=>5 } }
fn outcome_tag(v: ReputationOutcome) -> u8 { match v { ReputationOutcome::ObjectiveSuccess=>1, ReputationOutcome::ObjectiveFailure=>2, ReputationOutcome::EvidenceUpheld=>3, ReputationOutcome::EvidenceRejected=>4 } }
fn put(out: &mut Vec<u8>, value: &[u8]) { out.extend_from_slice(&(value.len() as u32).to_be_bytes()); out.extend_from_slice(value); }

#[cfg(test)]
mod tests {
    use super::*;
    fn event() -> ReputationEventV1 { ReputationEventV1 { chain_id:"hone-testnet".into(), domain:ReputationDomain::SensorVouch,
        subject:"sensor-owner".into(), actor:"voucher".into(), conflict_id:[1;32], evidence_digest:[2;32], outcome_digest:[3;32],
        outcome:ReputationOutcome::EvidenceUpheld, snapshot_epoch:10_000, event_epoch:10_001 } }

    #[test] fn even_quorum_never_rounds_up_and_reputation_cannot_change_it() {
        assert_eq!((1..=8).map(signer_threshold).collect::<Vec<_>>(), vec![1,1,2,2,3,3,4,4]);
        let mut s = ReputationStateV1::bootstrap(&ReputationPolicyV1::proposed_unresolved(), 0).unwrap();
        s.score = PROPOSED_MAX_SCORE; assert_eq!(signer_threshold(4), 2);
        s.score = PROPOSED_MIN_SCORE; assert_eq!(signer_threshold(4), 2);
    }
    #[test] fn every_authority_input_is_bound() {
        let e=event(); let id=e.id().unwrap();
        let mut variants=vec![];
        let mut x=e.clone(); x.chain_id="hone".into(); variants.push(x);
        let mut x=e.clone(); x.subject="other".into(); variants.push(x);
        let mut x=e.clone(); x.actor="other".into(); variants.push(x);
        let mut x=e.clone(); x.evidence_digest=[9;32]; variants.push(x);
        let mut x=e.clone(); x.outcome_digest=[9;32]; variants.push(x);
        let mut x=e.clone(); x.snapshot_epoch+=1; variants.push(x);
        assert!(variants.into_iter().all(|x| x.id().unwrap()!=id));
    }
    #[test] fn self_vouch_replay_and_equivocation_fail() {
        let p=ReputationPolicyV1::proposed_unresolved(); let mut s=ReputationStateV1::bootstrap(&p,0).unwrap();
        let e=event(); apply_event(&p,&mut s,&e).unwrap(); assert_eq!(apply_event(&p,&mut s,&e),Err("event replay"));
        let mut x=e.clone(); x.outcome_digest=[8;32]; x.outcome=ReputationOutcome::EvidenceRejected;
        assert_eq!(apply_event(&p,&mut s,&x),Err("actor equivocation in conflict domain"));
        let mut x=e; x.actor=x.subject.clone(); assert_eq!(x.id(),Err("self-vouch is forbidden"));
    }
    #[test] fn bounded_score_and_integer_decay_toward_bootstrap() {
        let mut p=ReputationPolicyV1::proposed_unresolved(); p.deltas.insert((ReputationDomain::SensorVouch,3),i32::MAX);
        let mut s=ReputationStateV1::bootstrap(&p,0).unwrap(); apply_event(&p,&mut s,&event()).unwrap(); assert_eq!(s.score,p.max_score);
        decay_to(&p,&mut s,20_000).unwrap(); assert!(s.score < p.max_score && s.score >= p.bootstrap_score);
    }
    #[test] fn snapshot_regression_and_subjective_delta_are_unrepresentable() {
        let p=ReputationPolicyV1::proposed_unresolved(); let mut s=ReputationStateV1::bootstrap(&p,20_000).unwrap();
        assert_eq!(apply_event(&p,&mut s,&event()),Err("snapshot epoch regression"));
        assert_eq!(serde_json::from_str::<ReputationEventV1>(r#"{"delta":999}"#).unwrap_err().classify(), serde_json::error::Category::Data);
    }
    #[test] fn property_score_never_escapes_bounds_under_adversarial_sequence() {
        let mut p=ReputationPolicyV1::proposed_unresolved();
        let mut s=ReputationStateV1::bootstrap(&p,0).unwrap();
        for i in 1u64..=2_000 {
            let positive=i%2==0;
            p.deltas.insert((ReputationDomain::Wiiv, if positive {1}else{2}), if positive {50_000}else{-50_000});
            let mut e=event(); e.domain=ReputationDomain::Wiiv; e.conflict_id=Sha256::digest(i.to_be_bytes()).into();
            e.evidence_digest=Sha256::digest([i as u8,1]).into(); e.outcome_digest=Sha256::digest([i as u8,2]).into();
            e.outcome=if positive {ReputationOutcome::ObjectiveSuccess}else{ReputationOutcome::ObjectiveFailure};
            e.snapshot_epoch=i*10_000; e.event_epoch=e.snapshot_epoch;
            apply_event(&p,&mut s,&e).unwrap();
            assert!((p.min_score..=p.max_score).contains(&s.score));
        }
    }
    #[test] fn property_decay_is_deterministic_and_never_crosses_bootstrap() {
        let p=ReputationPolicyV1::proposed_unresolved();
        for start in [p.min_score,-9_999,-1,0,1,9_999,p.max_score] {
            let mut a=ReputationStateV1::bootstrap(&p,0).unwrap(); a.score=start;
            let mut b=a.clone(); decay_to(&p,&mut a,1_000_000).unwrap(); decay_to(&p,&mut b,1_000_000).unwrap();
            assert_eq!(a,b);
            if start>=p.bootstrap_score { assert!((p.bootstrap_score..=start).contains(&a.score)); }
            else { assert!((start..=p.bootstrap_score).contains(&a.score)); }
        }
    }
}

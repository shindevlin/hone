//! Pure/default-OFF Evidence Dispute V1 protocol primitives.
//! Subjective judgment is reviewer input; validators verify mechanics only.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub const DOMAIN: &[u8] = b"HONE:EVIDENCE-DISPUTE:V1";
/// PROPOSED / UNRESOLVED policy placeholders.
pub const PROPOSED_PANEL_SIZE: usize = 5;
pub const PROPOSED_COMMIT_EPOCHS: u64 = 100;
pub const PROPOSED_REVEAL_EPOCHS: u64 = 100;
pub const PROPOSED_APPEAL_EPOCHS: u64 = 100;
pub const PROPOSED_MAX_APPEAL_ROUNDS: u8 = 1;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all="snake_case")]
pub enum DisputeDomain { Freeport, Wiiv, Inference, SensorVouch }

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DisputeCaseV1 {
    pub chain_id: String,
    pub domain: DisputeDomain,
    pub case_id: [u8;32],
    pub action_digest: [u8;32],
    pub evidence_root: [u8;32],
    pub claimant: String,
    pub respondent: String,
    pub eligibility_snapshot_epoch: u64,
    pub eligibility_snapshot_root: [u8;32],
    pub sampling_beacon: [u8;32],
    pub round: u8,
    pub opened_epoch: u64,
    pub commit_deadline: u64,
    pub reveal_deadline: u64,
    pub appeal_deadline: u64,
}

impl DisputeCaseV1 {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.chain_id.is_empty() { return Err("empty chain id"); }
        account(&self.claimant)?; account(&self.respondent)?;
        if self.claimant==self.respondent { return Err("same claimant and respondent"); }
        if self.case_id==[0;32] || self.action_digest==[0;32] || self.evidence_root==[0;32] { return Err("empty case fact digest"); }
        if self.eligibility_snapshot_root==[0;32] || self.sampling_beacon==[0;32] { return Err("empty snapshot or beacon"); }
        if self.eligibility_snapshot_epoch>self.opened_epoch { return Err("eligibility snapshot is from future"); }
        if !(self.opened_epoch<self.commit_deadline && self.commit_deadline<self.reveal_deadline && self.reveal_deadline<self.appeal_deadline) { return Err("invalid dispute deadlines"); }
        Ok(())
    }
    pub fn digest(&self)->Result<[u8;32], &'static str>{ self.validate()?; Ok(Sha256::digest(serde_json::to_vec(self).map_err(|_|"case encoding failed")?).into()) }
    pub fn sampling_seed(&self)->Result<[u8;32], &'static str>{ let mut h=Sha256::new();h.update(DOMAIN);h.update(b":SAMPLE");h.update(self.digest()?);h.update(self.sampling_beacon);h.update([self.round]);Ok(h.finalize().into()) }
}

#[derive(Clone,Debug,PartialEq,Eq,Serialize,Deserialize)]
pub struct EligibleReviewerV1 { pub account:String, pub eligibility_digest:[u8;32], pub conflict_declarations:BTreeSet<String> }

/// Deterministic hash-sort sampling from a committed eligibility snapshot.
pub fn sample_reviewers(case:&DisputeCaseV1, reviewers:&[EligibleReviewerV1], panel_size:usize)->Result<Vec<String>, &'static str>{
    case.validate()?; if panel_size==0{return Err("empty panel");}
    let seed=case.sampling_seed()?; let mut seen=BTreeSet::new(); let mut ranked=vec![];
    for r in reviewers { account(&r.account)?; if !seen.insert(r.account.clone()){return Err("duplicate eligible reviewer");}
        if r.account==case.claimant || r.account==case.respondent || r.conflict_declarations.contains(&case.claimant) || r.conflict_declarations.contains(&case.respondent){continue;}
        let mut h=Sha256::new();h.update(seed);h.update(r.account.as_bytes());h.update(r.eligibility_digest);ranked.push((h.finalize().to_vec(),r.account.clone())); }
    ranked.sort(); if ranked.len()<panel_size{return Err("insufficient conflict-free eligible reviewers");}
    Ok(ranked.into_iter().take(panel_size).map(|(_,a)|a).collect())
}

#[derive(Clone,Copy,Debug,PartialEq,Eq,Serialize,Deserialize)]
#[serde(rename_all="snake_case")]
pub enum BallotChoice { Claimant, Respondent, Abstain }

pub fn ballot_commitment(case_digest:[u8;32], round:u8, reviewer:&str, choice:BallotChoice, salt:[u8;32])->Result<[u8;32], &'static str>{
    account(reviewer)?; let mut h=Sha256::new();h.update(DOMAIN);h.update(b":BALLOT");h.update(case_digest);h.update([round]);h.update((reviewer.len() as u32).to_be_bytes());h.update(reviewer.as_bytes());h.update([choice_tag(choice)]);h.update(salt);Ok(h.finalize().into())
}

#[derive(Clone,Debug,PartialEq,Eq,Serialize,Deserialize)]
pub struct BallotCommitV1 { pub reviewer:String, pub commitment:[u8;32], pub epoch:u64 }
#[derive(Clone,Debug,PartialEq,Eq,Serialize,Deserialize)]
pub struct BallotRevealV1 { pub reviewer:String, pub choice:BallotChoice, pub salt:[u8;32], pub epoch:u64 }

#[derive(Clone,Debug,PartialEq,Eq,Serialize,Deserialize)]
#[serde(rename_all="snake_case")]
pub enum DisputeDecisionV1 { Claimant, Respondent, TieNonFinal, NoQuorumNonFinal }

#[derive(Clone,Debug,PartialEq,Eq)]
pub struct DisputeOutcomeV1 { pub decision:DisputeDecisionV1, pub participation:usize, pub required:usize, pub reveal_digest:[u8;32] }

pub fn signer_threshold(n:usize)->usize{(n+1)/2}

pub fn tally(case:&DisputeCaseV1,panel:&[String],commits:&[BallotCommitV1],reveals:&[BallotRevealV1])->Result<DisputeOutcomeV1,&'static str>{
    case.validate()?; let panel:BTreeSet<_>=panel.iter().collect(); if panel.len()==0{return Err("empty panel");}
    let digest=case.digest()?; let mut cm=BTreeMap::new();
    for c in commits { if !panel.contains(&c.reviewer){return Err("commit by non-panel reviewer");} if c.epoch>case.commit_deadline{return Err("late commit");} if cm.insert(&c.reviewer,c).is_some(){return Err("commit replay or equivocation");} }
    let mut rv=BTreeMap::new();
    for r in reveals { if !panel.contains(&r.reviewer){return Err("reveal by non-panel reviewer");} if r.epoch<=case.commit_deadline || r.epoch>case.reveal_deadline{return Err("reveal outside window");}
        if rv.insert(&r.reviewer,r).is_some(){return Err("reveal replay or equivocation");} let c=cm.get(&r.reviewer).ok_or("reveal without commit")?;
        if ballot_commitment(digest,case.round,&r.reviewer,r.choice,r.salt)?!=c.commitment{return Err("reveal does not match commitment");} }
    let required=signer_threshold(panel.len()); let participation=rv.len(); let mut evidence=Vec::new();
    for (name,r) in &rv { evidence.extend_from_slice(name.as_bytes());evidence.push(choice_tag(r.choice)); }
    let reveal_digest=Sha256::digest(evidence).into();
    if participation<required{return Ok(DisputeOutcomeV1{decision:DisputeDecisionV1::NoQuorumNonFinal,participation,required,reveal_digest});}
    let claimant=rv.values().filter(|r|r.choice==BallotChoice::Claimant).count(); let respondent=rv.values().filter(|r|r.choice==BallotChoice::Respondent).count();
    let decision=if claimant>respondent{DisputeDecisionV1::Claimant}else if respondent>claimant{DisputeDecisionV1::Respondent}else{DisputeDecisionV1::TieNonFinal};
    Ok(DisputeOutcomeV1{decision,participation,required,reveal_digest})
}

pub fn validate_appeal(prior:&DisputeCaseV1,next:&DisputeCaseV1,appeal_epoch:u64)->Result<(),&'static str>{
    if appeal_epoch<=prior.reveal_deadline || appeal_epoch>prior.appeal_deadline{return Err("appeal outside window");}
    if prior.round>=PROPOSED_MAX_APPEAL_ROUNDS || next.round!=prior.round+1{return Err("invalid appeal round");}
    if prior.chain_id!=next.chain_id || prior.domain!=next.domain || prior.case_id!=next.case_id || prior.action_digest!=next.action_digest{return Err("appeal changes bound case");}
    next.validate()
}

#[derive(Clone,Debug,PartialEq,Eq)]
pub enum OutcomeMutationV1 { Put{key:String,value:Vec<u8>} }
pub fn atomic_outcome_plan(case:&DisputeCaseV1,outcome:&DisputeOutcomeV1,already_finalized:bool)->Result<Vec<OutcomeMutationV1>,&'static str>{
    if already_finalized{return Err("outcome replay");} let id=hex::encode(case.digest()?); let value=serde_json::to_vec(&(case,outcome.decision.clone(),outcome.participation,outcome.required,outcome.reveal_digest)).map_err(|_|"outcome encoding failed")?;
    Ok(vec![OutcomeMutationV1::Put{key:format!("dispute_v1:outcome:{id}"),value:value.clone()},OutcomeMutationV1::Put{key:format!("dispute_v1:consumed:{id}"),value:Sha256::digest(value).to_vec()}])
}

fn account(v:&str)->Result<(),&'static str>{if v.is_empty()||v.len()>64{return Err("invalid account length");}if !v.bytes().all(|b|b.is_ascii_lowercase()||b.is_ascii_digit()||b==b'-'||b==b'_'){return Err("invalid account bytes");}Ok(())}
fn choice_tag(v:BallotChoice)->u8{match v{BallotChoice::Claimant=>1,BallotChoice::Respondent=>2,BallotChoice::Abstain=>3}}

#[cfg(test)] mod tests{
use super::*;
fn case()->DisputeCaseV1{DisputeCaseV1{chain_id:"hone-testnet".into(),domain:DisputeDomain::Wiiv,case_id:[1;32],action_digest:[2;32],evidence_root:[3;32],claimant:"alice".into(),respondent:"bob".into(),eligibility_snapshot_epoch:9,eligibility_snapshot_root:[4;32],sampling_beacon:[5;32],round:0,opened_epoch:10,commit_deadline:20,reveal_deadline:30,appeal_deadline:40}}
fn panel()->Vec<String>{vec!["r1".into(),"r2".into(),"r3".into(),"r4".into()]}
fn ballots(c:&DisputeCaseV1,choices:&[BallotChoice])->(Vec<BallotCommitV1>,Vec<BallotRevealV1>){let d=c.digest().unwrap();let p=panel();let mut cs=vec![];let mut rs=vec![];for(i,ch)in choices.iter().enumerate(){let salt=[(i+1)as u8;32];cs.push(BallotCommitV1{reviewer:p[i].clone(),commitment:ballot_commitment(d,c.round,&p[i],*ch,salt).unwrap(),epoch:15});rs.push(BallotRevealV1{reviewer:p[i].clone(),choice:*ch,salt,epoch:25});}(cs,rs)}
#[test]fn non_draconian_even_quorum_and_ties_are_nonfinal(){let c=case();let(cs,rs)=ballots(&c,&[BallotChoice::Claimant,BallotChoice::Respondent]);let o=tally(&c,&panel(),&cs,&rs).unwrap();assert_eq!(o.required,2);assert_eq!(o.decision,DisputeDecisionV1::TieNonFinal);}
#[test]fn no_quorum_is_chain_fact_not_invented_verdict(){let c=case();let(cs,rs)=ballots(&c,&[BallotChoice::Claimant]);let o=tally(&c,&panel(),&cs,&rs).unwrap();assert_eq!(o.decision,DisputeDecisionV1::NoQuorumNonFinal);}
#[test]fn deterministic_sampling_excludes_parties_and_conflicts(){let c=case();let mut r=(0..10).map(|i|EligibleReviewerV1{account:format!("r{i}"),eligibility_digest:[i;32],conflict_declarations:BTreeSet::new()}).collect::<Vec<_>>();r.push(EligibleReviewerV1{account:"alice".into(),eligibility_digest:[20;32],conflict_declarations:BTreeSet::new()});r[0].conflict_declarations.insert("bob".into());let a=sample_reviewers(&c,&r,5).unwrap();let b=sample_reviewers(&c,&r,5).unwrap();assert_eq!(a,b);assert!(!a.contains(&"alice".into()));assert!(!a.contains(&"r0".into()));}
#[test]fn mutation_late_replay_and_equivocation_fail(){let c=case();let(cs,rs)=ballots(&c,&[BallotChoice::Claimant,BallotChoice::Respondent]);let mut bad=rs.clone();bad[0].choice=BallotChoice::Respondent;assert!(tally(&c,&panel(),&cs,&bad).is_err());let mut dup=rs.clone();dup.push(rs[0].clone());assert!(tally(&c,&panel(),&cs,&dup).is_err());let mut late=rs;late[0].epoch=31;assert!(tally(&c,&panel(),&cs,&late).is_err());}
#[test]fn appeal_binds_case_and_round(){let prior=case();let mut next=prior.clone();next.round=1;next.opened_epoch=35;next.commit_deadline=45;next.reveal_deadline=55;next.appeal_deadline=65;assert!(validate_appeal(&prior,&next,35).is_ok());next.action_digest=[9;32];assert!(validate_appeal(&prior,&next,35).is_err());}
#[test]fn atomic_plan_is_complete_and_replay_guarded(){let c=case();let(cs,rs)=ballots(&c,&[BallotChoice::Claimant,BallotChoice::Claimant]);let o=tally(&c,&panel(),&cs,&rs).unwrap();assert_eq!(atomic_outcome_plan(&c,&o,false).unwrap().len(),2);assert!(atomic_outcome_plan(&c,&o,true).is_err());}
#[test]fn property_commitment_binds_every_ballot_input(){let c=case();let d=c.digest().unwrap();let base=ballot_commitment(d,0,"r1",BallotChoice::Claimant,[7;32]).unwrap();for i in 0..255u8{if i==7{continue;}assert_ne!(base,ballot_commitment(d,0,"r1",BallotChoice::Claimant,[i;32]).unwrap());}assert_ne!(base,ballot_commitment(d,1,"r1",BallotChoice::Claimant,[7;32]).unwrap());assert_ne!(base,ballot_commitment(d,0,"r2",BallotChoice::Claimant,[7;32]).unwrap());}
}

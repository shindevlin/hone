//! Pure, dormant Bitcoin timing oracle primitives.
//!
//! These rules aggregate signed claims by an explicitly trusted registry. They
//! do not verify Bitcoin proof-of-work, headers, inclusion, or SPV truth.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub const BITCOIN_ORACLE_V1_DOMAIN: &[u8] = b"HONE:BITCOIN-ORACLE:V1";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BitcoinOracleV1Gate { pub first_epoch: Option<u64> }
impl BitcoinOracleV1Gate {
    pub const OFF: Self = Self { first_epoch: None };
    pub fn enabled_at(self, epoch: u64) -> bool { matches!(self.first_epoch, Some(e) if epoch >= e) }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BitcoinOracleRegistryV1 {
    /// Reporter account -> registered ed25519 public key.
    pub reporters: BTreeMap<String, [u8; 32]>,
    pub threshold: u16,
    pub registry_version: u64,
}

impl BitcoinOracleRegistryV1 {
    pub fn validate(&self) -> Result<(), &'static str> {
        if self.threshold == 0 || usize::from(self.threshold) > self.reporters.len() { return Err("invalid reporter threshold"); }
        if self.reporters.keys().any(|a| a.is_empty()) { return Err("empty reporter identity"); }
        let unique: BTreeSet<_> = self.reporters.values().collect();
        if unique.len() != self.reporters.len() { return Err("reporters must have unique registry keys"); }
        Ok(())
    }
    pub fn root(&self) -> Result<[u8;32], &'static str> {
        self.validate()?;
        let mut out=b"HONE:BITCOIN-ORACLE-REGISTRY:V1".to_vec();
        out.extend_from_slice(&self.threshold.to_be_bytes());out.extend_from_slice(&self.registry_version.to_be_bytes());
        for (account,key) in &self.reporters { put(&mut out,account.as_bytes());out.extend_from_slice(key); }
        Ok(Sha256::digest(out).into())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BitcoinReorgPolicyInputV1 {
    pub anchor_height: u64,
    pub tip_height: u64,
    pub tip_hash: [u8; 32],
    pub confirmations: u32,
    pub observed_reorg_depth: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BitcoinOracleReportV1 {
    pub chain_id: String,
    pub reporter: String,
    pub registry_root: [u8; 32],
    pub window_start_ms: u64,
    pub window_end_ms: u64,
    pub observed_at_ms: u64,
    pub sample_start_height: u64,
    pub sample_end_height: u64,
    pub average_interval_ms: u64,
    pub reorg: BitcoinReorgPolicyInputV1,
    pub signature: Vec<u8>,
}

impl BitcoinOracleReportV1 {
    pub fn signing_bytes(&self) -> Result<Vec<u8>, &'static str> {
        if self.chain_id.is_empty() || self.reporter.is_empty() || self.window_start_ms >= self.window_end_ms
            || self.sample_start_height >= self.sample_end_height || self.average_interval_ms == 0 { return Err("invalid oracle report"); }
        let mut out=BITCOIN_ORACLE_V1_DOMAIN.to_vec();put(&mut out,self.chain_id.as_bytes());put(&mut out,self.reporter.as_bytes());
        out.extend_from_slice(&self.registry_root);out.extend_from_slice(&self.window_start_ms.to_be_bytes());
        out.extend_from_slice(&self.window_end_ms.to_be_bytes());out.extend_from_slice(&self.observed_at_ms.to_be_bytes());
        out.extend_from_slice(&self.sample_start_height.to_be_bytes());out.extend_from_slice(&self.sample_end_height.to_be_bytes());
        out.extend_from_slice(&self.average_interval_ms.to_be_bytes());out.extend_from_slice(&self.reorg.anchor_height.to_be_bytes());
        out.extend_from_slice(&self.reorg.tip_height.to_be_bytes());out.extend_from_slice(&self.reorg.tip_hash);
        out.extend_from_slice(&self.reorg.confirmations.to_be_bytes());out.extend_from_slice(&self.reorg.observed_reorg_depth.to_be_bytes());Ok(out)
    }
    pub fn digest(&self)->Result<[u8;32],&'static str>{Ok(Sha256::digest(self.signing_bytes()?).into())}
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BitcoinOracleRulesV1 {
    pub min_interval_ms: u64,
    pub max_interval_ms: u64,
    pub stale_after_ms: u64,
    pub min_confirmations: u32,
    pub max_reorg_depth: u32,
    pub protocol_fallback_interval_ms: u64,
}
impl BitcoinOracleRulesV1 {
    fn validate(&self)->Result<(),&'static str>{
        if self.min_interval_ms==0 || self.min_interval_ms>self.max_interval_ms || self.stale_after_ms==0
            || self.protocol_fallback_interval_ms<self.min_interval_ms || self.protocol_fallback_interval_ms>self.max_interval_ms {
            return Err("invalid oracle rules");
        } Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PreviousBitcoinOracleStateV1 { pub accepted_window_end_ms:u64, pub average_interval_ms:u64 }

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag="source",rename_all="snake_case")]
pub enum BitcoinOracleAggregateV1 {
    QuorumMedian { average_interval_ms:u64, reporters:Vec<String>, window_end_ms:u64 },
    PreviousAccepted { average_interval_ms:u64, accepted_window_end_ms:u64 },
    ProtocolFallback { average_interval_ms:u64 },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BitcoinOracleErrorV1 { InvalidRegistry,InvalidRules,WrongWindow,Equivocation(String) }

pub fn aggregate_bitcoin_oracle_v1(
    chain_id:&str, registry:&BitcoinOracleRegistryV1, rules:&BitcoinOracleRulesV1,
    window_start_ms:u64, window_end_ms:u64, now_ms:u64, reports:&[BitcoinOracleReportV1],
    previous:Option<&PreviousBitcoinOracleStateV1>,
    mut verify:impl FnMut(&[u8;32],&[u8],&[u8])->bool,
)->Result<BitcoinOracleAggregateV1,BitcoinOracleErrorV1>{
    registry.validate().map_err(|_|BitcoinOracleErrorV1::InvalidRegistry)?;
    rules.validate().map_err(|_|BitcoinOracleErrorV1::InvalidRules)?;
    if window_start_ms>=window_end_ms{return Err(BitcoinOracleErrorV1::WrongWindow)}
    let root=registry.root().map_err(|_|BitcoinOracleErrorV1::InvalidRegistry)?;
    let mut by_reporter:BTreeMap<String,([u8;32],u64)>=BTreeMap::new();
    for report in reports {
        if report.chain_id!=chain_id || report.registry_root!=root || report.window_start_ms!=window_start_ms || report.window_end_ms!=window_end_ms {continue}
        if report.observed_at_ms<window_end_ms || report.observed_at_ms>now_ms || now_ms-report.observed_at_ms>rules.stale_after_ms {continue}
        if report.average_interval_ms<rules.min_interval_ms || report.average_interval_ms>rules.max_interval_ms {continue}
        let Some(confirmed_height)=report.reorg.tip_height.checked_sub(u64::from(report.reorg.confirmations)) else {continue};
        if report.reorg.confirmations<rules.min_confirmations || report.reorg.observed_reorg_depth>rules.max_reorg_depth
            || report.reorg.tip_height<report.reorg.anchor_height || report.sample_start_height<report.reorg.anchor_height
            || report.sample_end_height>confirmed_height {continue}
        let Some(key)=registry.reporters.get(&report.reporter) else {continue};
        let Ok(bytes)=report.signing_bytes() else {continue};let Ok(digest)=report.digest() else {continue};
        if !verify(key,&bytes,&report.signature){continue}
        if let Some((prior,_))=by_reporter.get(&report.reporter) {
            if prior!=&digest{return Err(BitcoinOracleErrorV1::Equivocation(report.reporter.clone()))}
            continue
        }
        by_reporter.insert(report.reporter.clone(),(digest,report.average_interval_ms));
    }
    if by_reporter.len()>=usize::from(registry.threshold) {
        let mut values:Vec<(u64,String)>=by_reporter.into_iter().map(|(r,(_,v))|(v,r)).collect();values.sort();
        let median=values[(values.len()-1)/2].0;
        let reporters=values.into_iter().map(|(_,r)|r).collect();
        return Ok(BitcoinOracleAggregateV1::QuorumMedian{average_interval_ms:median,reporters,window_end_ms})
    }
    if let Some(p)=previous.filter(|p| p.accepted_window_end_ms<window_start_ms && p.average_interval_ms>=rules.min_interval_ms && p.average_interval_ms<=rules.max_interval_ms) {
        Ok(BitcoinOracleAggregateV1::PreviousAccepted{average_interval_ms:p.average_interval_ms,accepted_window_end_ms:p.accepted_window_end_ms})
    } else {Ok(BitcoinOracleAggregateV1::ProtocolFallback{average_interval_ms:rules.protocol_fallback_interval_ms})}
}

#[derive(Debug,Clone,PartialEq,Eq,Serialize,Deserialize)]
pub struct EraBoundaryTimingV1 {
    pub epoch_duration_ms:u64,pub lower_error_bound_ms:u64,pub upper_error_bound_ms:u64,
    pub source_average_interval_ms:u64,pub error_bound_bps:u32,
}

pub fn era_boundary_timing_v1(aggregate:&BitcoinOracleAggregateV1, hone_epochs_per_bitcoin_interval:u64,
    min_epoch_ms:u64,max_epoch_ms:u64,error_bound_bps:u32)->Result<EraBoundaryTimingV1,&'static str>{
    if hone_epochs_per_bitcoin_interval==0 || min_epoch_ms==0 || min_epoch_ms>max_epoch_ms || error_bound_bps>10_000{return Err("invalid era timing parameters")}
    let average=match aggregate {BitcoinOracleAggregateV1::QuorumMedian{average_interval_ms,..}|BitcoinOracleAggregateV1::PreviousAccepted{average_interval_ms,..}|BitcoinOracleAggregateV1::ProtocolFallback{average_interval_ms}=>*average_interval_ms};
    let raw=average.checked_div(hone_epochs_per_bitcoin_interval).ok_or("duration division failed")?;
    let duration=raw.clamp(min_epoch_ms,max_epoch_ms);
    let error=(u128::from(duration).checked_mul(u128::from(error_bound_bps)).ok_or("error bound overflow")?/10_000) as u64;
    Ok(EraBoundaryTimingV1{epoch_duration_ms:duration,lower_error_bound_ms:duration.saturating_sub(error),
        upper_error_bound_ms:duration.checked_add(error).ok_or("upper error bound overflow")?,source_average_interval_ms:average,error_bound_bps})
}

fn put(out:&mut Vec<u8>,bytes:&[u8]){out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());out.extend_from_slice(bytes)}

#[cfg(test)]
mod tests{
    use super::*;
    fn registry()->BitcoinOracleRegistryV1{BitcoinOracleRegistryV1{reporters:[("a".into(),[1;32]),("b".into(),[2;32]),("c".into(),[3;32])].into_iter().collect(),threshold:2,registry_version:1}}
    fn rules()->BitcoinOracleRulesV1{BitcoinOracleRulesV1{min_interval_ms:300_000,max_interval_ms:900_000,stale_after_ms:10_000,min_confirmations:6,max_reorg_depth:2,protocol_fallback_interval_ms:600_000}}
    fn report(name:&str,value:u64)->BitcoinOracleReportV1{let r=registry();let mut x=BitcoinOracleReportV1{chain_id:"hone-testnet".into(),reporter:name.into(),registry_root:r.root().unwrap(),window_start_ms:100,window_end_ms:200,observed_at_ms:205,sample_start_height:90,sample_end_height:99,average_interval_ms:value,reorg:BitcoinReorgPolicyInputV1{anchor_height:90,tip_height:105,tip_hash:[9;32],confirmations:6,observed_reorg_depth:0},signature:vec![]};x.signature=x.signing_bytes().unwrap();x}
    fn verify(_:&[u8;32],m:&[u8],s:&[u8])->bool{m==s}
    #[test]fn default_off(){assert!(!BitcoinOracleV1Gate::OFF.enabled_at(u64::MAX))}
    #[test]fn golden_signing_bytes(){assert_eq!(hex::encode(report("a",600_000).digest().unwrap()),"4b88d5e01154ab81c84661ab6ab45a47f3437a978725fd087729b405123f5625")}
    #[test]fn deterministic_lower_median_and_order(){let out=aggregate_bitcoin_oracle_v1("hone-testnet",&registry(),&rules(),100,200,210,&[report("c",700_000),report("a",500_000),report("b",600_000)],None,verify).unwrap();assert_eq!(out,BitcoinOracleAggregateV1::QuorumMedian{average_interval_ms:600_000,reporters:vec!["a".into(),"b".into(),"c".into()],window_end_ms:200});}
    #[test]fn one_report_and_equivocation(){let a=report("a",500_000);let b=report("a",600_000);assert_eq!(aggregate_bitcoin_oracle_v1("hone-testnet",&registry(),&rules(),100,200,210,&[a,b],None,verify),Err(BitcoinOracleErrorV1::Equivocation("a".into())))}
    #[test]fn stale_reorg_out_of_bounds_and_bad_signature_do_not_count(){let mut bad=report("a",500_000);bad.observed_at_ms=1;bad.signature=bad.signing_bytes().unwrap();let mut reorg=report("b",500_000);reorg.reorg.observed_reorg_depth=3;reorg.signature=reorg.signing_bytes().unwrap();let mut sig=report("c",500_000);sig.signature=vec![0];let prev=PreviousBitcoinOracleStateV1{accepted_window_end_ms:50,average_interval_ms:550_000};assert_eq!(aggregate_bitcoin_oracle_v1("hone-testnet",&registry(),&rules(),100,200,20_000,&[bad,reorg,sig],Some(&prev),verify).unwrap(),BitcoinOracleAggregateV1::PreviousAccepted{average_interval_ms:550_000,accepted_window_end_ms:50})}
    #[test]fn unique_registry_keys_required(){let mut r=registry();r.reporters.insert("d".into(),[1;32]);assert_eq!(r.validate(),Err("reporters must have unique registry keys"))}
    #[test]fn fallback_and_checked_era_bounds(){let a=BitcoinOracleAggregateV1::ProtocolFallback{average_interval_ms:600_000};let t=era_boundary_timing_v1(&a,20,20_000,40_000,500).unwrap();assert_eq!(t.epoch_duration_ms,30_000);assert_eq!((t.lower_error_bound_ms,t.upper_error_bound_ms),(28_500,31_500));assert!(era_boundary_timing_v1(&a,0,1,2,0).is_err())}
    #[test]fn property_median_always_input_and_bounded(){for a in (300_000..=900_000).step_by(100_000){for b in (300_000..=900_000).step_by(100_000){let out=aggregate_bitcoin_oracle_v1("hone-testnet",&registry(),&rules(),100,200,210,&[report("a",a),report("b",b)],None,verify).unwrap();let BitcoinOracleAggregateV1::QuorumMedian{average_interval_ms:v,..}=out else{panic!()};assert!(v==a||v==b);assert!((300_000..=900_000).contains(&v));}}}
}

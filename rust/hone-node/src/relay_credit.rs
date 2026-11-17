//! Relay credit and paid relay storage (relay spec 2026-11-16, rule 5; Josh's storage rules).
//!
//! Two gates, both at u64::MAX until Josh picks an epoch. Before them no hook here reads or
//! writes anything, so state stays byte-identical to the rules without relaying.
//!
//! RELAY_CREDIT_EPOCH
//! - Every accepted SensorDataCommit is indexed by its record hash (`relay_rec:{hash}`).
//! - The relay that delivered an accepted record files one RELAY_CREDIT entry naming the hops
//!   that carried it (at most RELAY_MAX_HOPS; it signs as the last hop). Each record is
//!   credited once. The hops earn reputation evidence in the `relay` domain: the deliverer
//!   RELAY_DELIVER_BPS of one unit, the earlier hops the rest in equal parts. Accepted useful
//!   records only: a record that was never accepted has no index entry, so no credit.
//!   (rep.rs, branch `reputation`, is not on this branch: evidence goes to
//!   `rep_ev:{account}:{domain}`, and `rep_hook` is the one place to call rep.rs from once it
//!   lands.)
//!
//! RELAY_STORAGE_EPOCH (paid storage, Josh 2026-11-16)
//! - Every device has a free buffer; only paid capacity is paid, and only to a hop that holds
//!   a storage role stake (`role_stake:storage:{account}:*`) and a valid storage proof
//!   (`storage_beat:{e}:{account}` with proof_valid) within the hold. Empty capacity earns 0.
//! - A hop is paid for what it held: record bytes x epochs held, clamped to the record's size
//!   and to RELAY_MAX_HOLD_EPOCHS, and only for a record that reached the chain (the credit
//!   entry itself is the delivery receipt).
//! - Funding: the useful-work pool pays normal holds; the origin's owner pays a fee for bulk
//!   (record > RELAY_BULK_BYTES) or long (> RELAY_LONG_HOLD_EPOCHS) holds.
//! - Hard cap: everything carriers get for a record, pool plus owner fee across all hops, is
//!   at most RELAY_COST_RATIO_BPS of that record's useful-data reward. Pool money moves only
//!   when the record earned a useful reward (settled later, like sensor rewards). The owner is
//!   charged its fee whatever the record earns; the part above the cap goes to the recycle
//!   fund, never to carriers.

use anyhow::{bail, ensure, Result};
use hone_types::{LedgerEntry, RelayHop, NATIVE_TOKEN, RECYCLE_FUND_ACCOUNT};

use crate::chain::Chain;

// ── Tunables (Josh) ─────────────────────────────────────────────────────────
/// Hops a RELAY_CREDIT may name.
pub const RELAY_MAX_HOPS: usize = 4;
/// Reputation evidence per accepted relayed record (rep.rs fixed point: 1,000 = "+small").
pub const RELAY_UNIT: u64 = 1_000;
/// Deliverer's share of the relay evidence; the earlier hops split the rest equally.
pub const RELAY_DELIVER_BPS: u64 = 5_000;
/// RELAY_COST_RATIO (0.5), in basis points: storage + relay payout per record, pool plus owner
/// fee across all carriers, <= this share of the record's useful-data reward.
pub const RELAY_COST_RATIO_BPS: u64 = 5_000;
/// Pool rate for normal paid holds, hunits per KiB-epoch.
pub const RELAY_POOL_RATE_HUNITS_PER_KIB_EPOCH: u64 = 10;
/// Owner fee for bulk or long holds, hunits per KiB-epoch.
pub const RELAY_OWNER_FEE_HUNITS_PER_KIB_EPOCH: u64 = 20;
/// A record bigger than this is a bulk hold (owner pays).
pub const RELAY_BULK_BYTES: u64 = 4_096;
/// A hold longer than this (epochs; 2,880 = 1 day of 30 s epochs) is a long hold (owner pays).
pub const RELAY_LONG_HOLD_EPOCHS: u64 = 2_880;
/// Longest hold that counts (the 72 h commit TTL).
pub const RELAY_MAX_HOLD_EPOCHS: u64 = 8_640;

pub fn credit_epoch() -> u64 { if cfg!(test) { TEST_GATE.with(|g| g.get().0) } else { hone_types::RELAY_CREDIT_EPOCH } }
pub fn storage_epoch() -> u64 { if cfg!(test) { TEST_GATE.with(|g| g.get().1) } else { hone_types::RELAY_STORAGE_EPOCH } }
thread_local! {
    /// Tests flip the gates per thread; the default is the production value (off).
    pub static TEST_GATE: std::cell::Cell<(u64, u64)> = const { std::cell::Cell::new((u64::MAX, u64::MAX)) };
}

fn rec_key(h: &str) -> String { format!("relay_rec:{h}") }
fn credited_key(h: &str) -> String { format!("relay_credited:{h}") }

/// Hook from SensorDataCommit apply (tx.rs, where the signature is known): index the
/// accepted record by its record hash. No-op before RELAY_CREDIT_EPOCH.
pub fn on_commit_accepted(chain: &Chain, entry: &LedgerEntry, sig_hex: Option<&str>) {
    let LedgerEntry::SensorDataCommit { sensor_id, owner, batch_hash, reading_count, sensor_type, epoch, signed_by, .. } = entry else { return };
    if *epoch < credit_epoch() { return; }
    let msg = hone_record::sensor_commit_message(&chain.chain_id, sensor_id, owner, batch_hash, *reading_count, sensor_type, signed_by);
    let Some(h) = sig_hex.and_then(|s| hone_record::commit_record_hash(&msg, s)) else { return };
    let rec = serde_json::json!({ "sensor_id": sensor_id, "owner": owner, "epoch": epoch, "bytes": msg.len() + 64 });
    let _ = chain.store.state_set(&rec_key(&h), &serde_json::to_vec(&rec).unwrap_or_default());
}

/// Validation of a RELAY_CREDIT (tx.rs runs the signature check: posting key of signed_by).
pub fn check(chain: &Chain, entry: &LedgerEntry) -> Result<()> {
    let LedgerEntry::RelayCredit { record_hash, hops, epoch, signed_by } = entry else { bail!("not a relay credit") };
    if *epoch < credit_epoch() { bail!("relay credit is not active before epoch {}", credit_epoch()); }
    ensure!(!hops.is_empty() && hops.len() <= RELAY_MAX_HOPS, "relay credit needs 1..={} hops", RELAY_MAX_HOPS);
    ensure!(hops.last().map(|h| &h.account) == Some(signed_by), "relay credit must be signed by the delivering (last) hop");
    let mut seen = std::collections::BTreeSet::new();
    for h in hops {
        ensure!(hone_record::valid_account(&h.account), "bad hop account '{}'", h.account);
        ensure!(seen.insert(h.account.as_str()), "hop '{}' listed twice", h.account);
    }
    ensure!(chain.store.state_get(&rec_key(record_hash)).is_some(), "record {} was not accepted on chain", record_hash);
    ensure!(chain.store.state_get(&credited_key(record_hash)).is_none(), "record {} already credited", record_hash);
    Ok(())
}

/// The one call site for rep.rs once it is merged (rep's good evidence in `domain`).
pub fn rep_hook(chain: &Chain, account: &str, domain: &str, good: u64) {
    if good == 0 { return; }
    let k = format!("rep_ev:{account}:{domain}");
    let cur = chain.store.state_get(&k).and_then(|b| b.try_into().ok()).map(u64::from_le_bytes).unwrap_or(0);
    let _ = chain.store.state_set(&k, &cur.saturating_add(good).to_le_bytes());
}

/// Relay evidence per hop: deliverer RELAY_DELIVER_BPS, earlier hops equal parts of the rest
/// (a lone hop gets it all). Integer math; the remainder goes to the deliverer.
pub fn relay_shares(n: usize) -> Vec<u64> {
    if n == 0 { return vec![]; }
    if n == 1 { return vec![RELAY_UNIT]; }
    let deliver = RELAY_UNIT * RELAY_DELIVER_BPS / 10_000;
    let each = (RELAY_UNIT - deliver) / (n as u64 - 1);
    let mut v = vec![each; n];
    v[n - 1] = RELAY_UNIT - each * (n as u64 - 1);
    v
}

/// Apply a validated RELAY_CREDIT: relay evidence now, the storage claim for later settlement.
pub fn apply(chain: &Chain, entry: &LedgerEntry) -> Result<()> {
    let LedgerEntry::RelayCredit { record_hash, hops, epoch, .. } = entry else { bail!("not a relay credit") };
    // Replay paths skip tx.rs: the gate holds here too.
    if *epoch < credit_epoch() { bail!("relay credit is not active before epoch {}", credit_epoch()); }
    for (h, g) in hops.iter().zip(relay_shares(hops.len())) { rep_hook(chain, &h.account, "relay", g); }
    chain.store.state_set(&credited_key(record_hash), &epoch.to_le_bytes())?;
    if *epoch >= storage_epoch() && hops.iter().any(|h| h.held_bytes > 0 && h.held_epochs > 0) {
        let claim = serde_json::json!({ "hops": hops, "epoch": epoch });
        chain.store.state_set(&format!("relay_claim:{record_hash}"), &serde_json::to_vec(&claim)?)?;
    }
    Ok(())
}

// ── Paid storage ────────────────────────────────────────────────────────────

/// Has a storage role stake and a valid storage proof in [from, to].
#[cfg_attr(not(test), allow(dead_code))]
pub fn storage_holder(chain: &Chain, account: &str, from: u64, to: u64) -> bool {
    if chain.store.state_scan_prefix(&format!("role_stake:storage:{account}:")).is_empty() { return false; }
    let from = from.max(to.saturating_sub(RELAY_MAX_HOLD_EPOCHS));
    (from..=to).rev().any(|e| chain.store.state_get(&format!("storage_beat:{e}:{account}"))
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .is_some_and(|v| v["proof_valid"].as_bool() == Some(true)))
}

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct HopPay { pub account: String, pub pool: u64, pub owner: u64 }

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Plan {
    pub pays: Vec<HopPay>,
    /// Charged to the origin's owner (bulk / long holds), whatever the record earns.
    pub owner_charge: u64,
    /// Part of the owner charge above the cap: to the recycle fund.
    pub recycled: u64,
    pub cap: u64,
}

impl Plan {
    pub fn carriers_total(&self) -> u64 { self.pays.iter().map(|p| p.pool + p.owner).sum() }
}

fn kib(b: u64) -> u64 { b.div_ceil(1024) }

/// Scale `dues` to fit `budget`, proportionally, floor (never above the budget).
fn fit(dues: &[u64], budget: u64) -> Vec<u64> {
    let sum: u128 = dues.iter().map(|&d| d as u128).sum();
    if sum <= budget as u128 { return dues.to_vec(); }
    dues.iter().map(|&d| (d as u128 * budget as u128 / sum) as u64).collect()
}

/// Who gets what for one record. `reward` is the record's useful-data reward (0 = not useful),
/// `bytes` its size, `paid(hop)` whether the hop was a storage holder during the hold.
pub fn plan(reward: u64, bytes: u64, hops: &[RelayHop], paid: impl Fn(&RelayHop) -> bool) -> Plan {
    let cap = (reward as u128 * RELAY_COST_RATIO_BPS as u128 / 10_000) as u64;
    let mut pool_due = vec![0u64; hops.len()];
    let mut owner_due = vec![0u64; hops.len()];
    for (i, h) in hops.iter().enumerate() {
        if h.held_bytes == 0 || h.held_epochs == 0 || !paid(h) { continue; }
        let b = h.held_bytes.min(bytes);
        let e = h.held_epochs.min(RELAY_MAX_HOLD_EPOCHS);
        let units = kib(b).saturating_mul(e);
        if b > RELAY_BULK_BYTES || e > RELAY_LONG_HOLD_EPOCHS {
            owner_due[i] = units.saturating_mul(RELAY_OWNER_FEE_HUNITS_PER_KIB_EPOCH);
        } else {
            pool_due[i] = units.saturating_mul(RELAY_POOL_RATE_HUNITS_PER_KIB_EPOCH);
        }
    }
    // Pool money only for a useful record, within the cap.
    let pool = if reward == 0 { vec![0; hops.len()] } else { fit(&pool_due, cap) };
    let left = cap - pool.iter().sum::<u64>();
    let owner = fit(&owner_due, left);
    let owner_charge: u64 = owner_due.iter().fold(0u64, |a, &d| a.saturating_add(d));
    let to_carriers: u64 = owner.iter().sum();
    Plan {
        pays: hops.iter().zip(pool.iter().zip(owner.iter()))
            .map(|(h, (&p, &o))| HopPay { account: h.account.clone(), pool: p, owner: o }).collect(),
        owner_charge,
        recycled: owner_charge - to_carriers,
        cap,
    }
}

/// Settle a record's storage claim once its useful reward is known (deferred, like sensor
/// rewards). The owner fee is debited from the owner (as far as the balance goes; the rest is
/// waived), carriers are credited, the fee above the cap goes to the recycle fund. Pool money
/// is part of the record's useful-work reward: the caller pays the record's reward minus the
/// plan's pool total. No-op before RELAY_STORAGE_EPOCH or without a claim.
///
/// NOT WIRED: the usefulness payout does not call this yet (open item: it needs a per-record
/// reward, which today is paid per sensor per epoch).
#[cfg_attr(not(test), allow(dead_code))]
pub fn settle(chain: &Chain, record_hash: &str, owner: &str, reward: u64, epoch: u64) -> Result<Option<Plan>> {
    if epoch < storage_epoch() { return Ok(None); }
    let ck = format!("relay_claim:{record_hash}");
    let Some(raw) = chain.store.state_get(&ck) else { return Ok(None) };
    let claim: serde_json::Value = serde_json::from_slice(&raw)?;
    let hops: Vec<RelayHop> = serde_json::from_value(claim["hops"].clone())?;
    let bytes = chain.store.state_get(&rec_key(record_hash))
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v["bytes"].as_u64()).unwrap_or(0);
    let at = claim["epoch"].as_u64().unwrap_or(epoch);
    let mut p = plan(reward, bytes, &hops, |h| storage_holder(chain, &h.account, at.saturating_sub(h.held_epochs), at));
    let bal = chain.store.get_balance(owner, NATIVE_TOKEN);
    if p.owner_charge > bal {
        // Waive what the owner cannot pay; carriers never get more than was charged.
        let short = p.owner_charge - bal;
        let from_recycle = short.min(p.recycled);
        p.recycled -= from_recycle;
        let mut cut = short - from_recycle;
        for hp in p.pays.iter_mut().rev() { let d = cut.min(hp.owner); hp.owner -= d; cut -= d; }
        p.owner_charge = bal;
    }
    if p.owner_charge > 0 { chain.store.debit(owner, NATIVE_TOKEN, p.owner_charge)?; }
    for hp in &p.pays {
        let amt = hp.pool + hp.owner;
        if amt > 0 {
            chain.store.credit(&hp.account, NATIVE_TOKEN, amt)?;
            rep_hook(chain, &hp.account, "storage", RELAY_UNIT);
        }
    }
    if p.recycled > 0 { chain.store.credit(RECYCLE_FUND_ACCOUNT, NATIVE_TOKEN, p.recycled)?; }
    chain.store.state_delete(&ck)?;
    Ok(Some(p))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hop(a: &str, b: u64, e: u64) -> RelayHop { RelayHop { account: a.into(), held_bytes: b, held_epochs: e } }

    #[test]
    fn relay_shares_sum_to_one_unit() {
        for n in 1..=RELAY_MAX_HOPS { assert_eq!(relay_shares(n).iter().sum::<u64>(), RELAY_UNIT, "n={n}"); }
        assert_eq!(relay_shares(1), vec![RELAY_UNIT]);
        assert_eq!(relay_shares(2), vec![500, 500]);
        assert_eq!(relay_shares(3), vec![250, 250, 500]);
    }

    #[test]
    fn cap_holds_across_hops_and_long_holds() {
        for reward in [0u64, 1, 7, 1_000, 123_456, 10_000_000_000] {
            for n in 1..=RELAY_MAX_HOPS {
                for (bytes, epochs) in [(171, 1), (171, 2_880), (171, 8_640), (171, 1_000_000), (9_000, 100), (u64::MAX, u64::MAX)] {
                    let hops: Vec<RelayHop> = (0..n).map(|i| hop(&format!("h{i}"), bytes, epochs)).collect();
                    let p = plan(reward, bytes.min(1 << 20), &hops, |_| true);
                    let cap = reward * RELAY_COST_RATIO_BPS / 10_000;
                    assert!(p.carriers_total() <= cap, "reward {reward} n {n} hold {bytes}x{epochs}: {p:?}");
                    if reward > 0 { assert!(p.carriers_total() < reward); }
                    assert_eq!(p.owner_charge, p.recycled + p.pays.iter().map(|x| x.owner).sum::<u64>());
                }
            }
        }
    }

    #[test]
    fn useless_record_earns_carriers_nothing_from_the_pool() {
        let hops = vec![hop("a", 171, 100), hop("b", 171, 50)];
        let p = plan(0, 171, &hops, |_| true);
        assert!(p.pays.iter().all(|x| x.pool == 0 && x.owner == 0));
        // a long hold is still charged to the owner, all of it recycled
        let p = plan(0, 171, &[hop("a", 171, 3_000)], |_| true);
        assert!(p.owner_charge > 0);
        assert_eq!(p.recycled, p.owner_charge);
    }

    #[test]
    fn only_storage_holders_with_held_data_are_paid() {
        let hops = vec![hop("free", 171, 100), hop("staked", 171, 100), hop("empty", 0, 100)];
        let p = plan(1_000_000, 171, &hops, |h| h.account != "free");
        assert_eq!(p.pays[0].pool, 0);
        assert!(p.pays[1].pool > 0);
        assert_eq!(p.pays[2].pool, 0);
        // held bytes are clamped to the record's size
        let a = plan(1_000_000, 171, &[hop("s", 1 << 30, 100)], |_| true);
        let b = plan(1_000_000, 171, &[hop("s", 171, 100)], |_| true);
        assert_eq!(a, b);
    }
}

//! Chain side of decide-by certified entry sets (see setcert.rs). Gate SET_CERT_EPOCH.
//!
//! - `due_hashes`: what a voter proposes at its seal of T (pool entries with e.epoch + d <= T).
//! - `apply_final`: apply one final cert's set, in hash order, as of T, then record + tick,
//!   exactly like a live seal did. Missing bodies are returned, never guessed.
//! - `d`: the current delay, a deterministic function of the d_reports inside final certs.
use std::collections::BTreeMap;
use std::sync::Mutex;

use hone_types::LedgerEntry;
use tracing::info;

use crate::chain::Chain;
use crate::epoch_sync;
use crate::setcert::{self, Cert};

const APPLIED_KEY: &str = "setcert_applied_upto";
const D_KEY: &str = "setcert_d";
const REPORTS_KEY: &str = "setcert_d_reports";

pub fn activation() -> u64 {
    #[cfg(test)]
    if let Some(v) = TEST_EPOCH.with(|c| c.get()) { return v; }
    hone_types::SET_CERT_EPOCH
}
#[cfg(test)]
thread_local! { pub static TEST_EPOCH: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) }; }

pub fn active(epoch: u64) -> bool { epoch >= activation() }

// ── Scheduled voter sets (voters-1211) ───────────────────────────────────────────────
/// Scheduled set by first epoch (zero-padded hex, so keys sort by epoch).
const VOTERSET_PREFIX: &str = "setcert_voterset:";
const VOTERSET_NONCE: &str = "setcert_voterset_nonce";

pub fn voter_set_epoch() -> u64 {
    #[cfg(test)]
    if let Some(v) = TEST_VOTER_SET_EPOCH.with(|c| c.get()) { return v; }
    hone_types::VOTER_SET_EPOCH
}
#[cfg(test)]
thread_local! { pub static TEST_VOTER_SET_EPOCH: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) }; }

/// A stored scheduled set: its voters and each voter's machine key.
#[derive(serde::Serialize, serde::Deserialize, Default)]
struct SetRecord { voters: Vec<String>, #[serde(default)] keys: BTreeMap<String, String> }
fn schedule_records(chain: &Chain) -> Vec<(u64, SetRecord)> {
    chain.store.state_scan_prefix(VOTERSET_PREFIX).into_iter().filter_map(|(k, v)| {
        let from = u64::from_str_radix(k.strip_prefix(VOTERSET_PREFIX)?, 16).ok()?;
        let r = serde_json::from_slice::<SetRecord>(&v).ok()
            .or_else(|| Some(SetRecord { voters: serde_json::from_slice::<Vec<String>>(&v).ok()?, keys: BTreeMap::new() }))?;
        Some((from, r))
    }).collect()
}
// ── Three active voters, the fourth on standby (voters-1211, Josh 2026-12-16) ─────────
/// The active voters are picked every ROTATE_EVERY applied epochs (1 h)...
pub const ROTATE_EVERY: u64 = 120;
/// ...by uptime over the last UPTIME_BUCKETS picks (24 h)...
pub const UPTIME_BUCKETS: usize = 24;
/// ...where the standby must beat an active voter by more than this many epochs (15 min), so
/// equal machines do not swap back and forth...
pub const ROTATE_MARGIN: u64 = 30;
/// ...and a voter seen in fewer than this many of the last hour's epochs counts as down: any
/// voter that is up goes before it, whatever their 24 h totals (a dead voter with a good past
/// is replaced at the next pick, not a day later).
pub const UP_MIN: u64 = ROTATE_EVERY / 2;
const ACTIVE_PREFIX: &str = "setcert_active:";
const ACTIVE_KEEP: usize = 16;
const UPTIME_KEY: &str = "setcert_uptime";
const EVICT_PREFIX: &str = "setcert_evicted:";

/// A pick: the active voters and standbys of listed set `pool` (its from_epoch).
#[derive(serde::Serialize, serde::Deserialize)]
struct ActiveRecord { pool: u64, voters: Vec<String>, standby: Vec<String> }
/// Epochs each listed voter voted in (its signed vote was seen by another voter, as certified
/// in Content::voted; a machine that only PROPoses counts as down): the current hour
/// and the finished ones, oldest first. `last`: last epoch counted (a replay counts nothing).
#[derive(serde::Serialize, serde::Deserialize, Default)]
struct Uptime { pool: u64, last: u64, cur: BTreeMap<String, u64>, past: Vec<BTreeMap<String, u64>>,
    /// The last hour said nothing about who was up (catching up after a stall): not counted.
    #[serde(default)] thin: bool }

fn active_records(chain: &Chain) -> Vec<(u64, ActiveRecord)> {
    chain.store.state_scan_prefix(ACTIVE_PREFIX).into_iter()
        .filter_map(|(k, v)| Some((u64::from_str_radix(k.strip_prefix(ACTIVE_PREFIX)?, 16).ok()?, serde_json::from_slice(&v).ok()?))).collect()
}
/// Every scheduled set the chain holds, (from_epoch, set), oldest first: each listed set with
/// everyone active until the first pick, then the picks. The first epoch of every new active
/// set needs a quorum of the one before it, too (VoterSet::also).
pub fn voter_schedule(chain: &Chain) -> Vec<(u64, setcert::VoterSet)> {
    let pools = schedule_records(chain);
    let active = active_records(chain);
    let mut sets: Vec<(u64, setcert::VoterSet)> = Vec::new();
    for (i, (f, r)) in pools.iter().enumerate() {
        let end = pools.get(i + 1).map_or(u64::MAX, |x| x.0);
        sets.push((*f, r.voters.clone().into()));
        for (from, a) in active.iter().filter(|(from, a)| a.pool == *f && from > f && *from < end) {
            sets.push((*from, setcert::VoterSet { standby: a.standby.clone(), ..a.voters.clone().into() }));
        }
    }
    let mut out = Vec::new();
    for (i, (f, s)) in sets.iter().enumerate() {
        match i.checked_sub(1).map(|j| &sets[j].1) {
            Some(before) if before.voters != s.voters => {
                out.push((*f, setcert::VoterSet { also: before.voters.clone(), ..s.clone() }));
                if sets.get(i + 1).is_none_or(|n| n.0 > f + 1) { out.push((f + 1, s.clone())); }
            }
            _ => out.push((*f, s.clone())),
        }
    }
    out
}
pub fn evicted(chain: &Chain, pool: u64, voter: &str) -> bool { chain.store.state_get(&format!("{EVICT_PREFIX}{pool:016x}:{voter}")).is_some() }
/// The listed set (its from_epoch) governing `epoch`.
pub fn pool_at(chain: &Chain, epoch: u64) -> Option<u64> { schedule_records(chain).into_iter().map(|(f, _)| f).filter(|f| *f <= epoch).last() }

/// Pick the active voters of a 4-voter list: those up in the last hour first, then by 24 h
/// uptime (an active voter keeps its place within ROTATE_MARGIN), then by name. Only certified
/// counts go in, so every node picks the same.
fn pick_active(up: &[String], now: &[String], w: &Uptime) -> Vec<String> {
    let n = |b: &BTreeMap<String, u64>, v: &String| b.get(v).copied().unwrap_or(0);
    let mut v: Vec<&String> = up.iter().collect();
    v.sort_by_key(|v| {
        let last_hour = w.past.last().map_or(0, |b| n(b, v));
        let score = w.past.iter().map(|b| n(b, v)).sum::<u64>() + if now.contains(v) { ROTATE_MARGIN } else { 0 };
        (last_hour < UP_MIN, std::cmp::Reverse(score), !now.contains(v), (*v).clone())
    });
    let mut v: Vec<String> = v.into_iter().take(3).cloned().collect();
    v.sort();
    v
}

/// After epoch `t` applied: count who voted and, every ROTATE_EVERY epochs, pick the active
/// voters that take over VOTER_SET_DELAY epochs later (so every node knows them in time; votes
/// never run more than half that ahead of what is applied). Deterministic: only certified
/// content and chain state. Runs again after a crash with the same result. There is no pick
/// during a stall: epochs that are not settled are not applied, and any rule that swapped
/// voters on silence would let both sides of a network split appoint themselves.
fn track_voters(chain: &Chain, t: u64, voted: &[String]) {
    if t < voter_set_epoch() { return; }
    let pools = schedule_records(chain);
    let Some((pool, rec)) = pools.iter().rev().find(|(f, _)| *f <= t) else { return };
    let mut w: Uptime = chain.store.state_get(UPTIME_KEY).and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    if w.pool != *pool { w = Uptime { pool: *pool, ..Default::default() }; }
    if w.last < t {
        w.last = t;
        let seen: std::collections::BTreeSet<&String> = voted.iter().filter(|v| rec.voters.contains(v)).collect();
        for v in seen { *w.cur.entry(v.clone()).or_default() += 1; }
        if t % ROTATE_EVERY == 0 {
            let hour = std::mem::take(&mut w.cur);
            // While catching up, PROPs are made before the votes they report on: hardly any votes
            // are counted for anyone, which says nothing about who is up.
            w.thin = hour.values().filter(|n| **n >= UP_MIN).count() < 2;
            if t - ROTATE_EVERY >= *pool && !w.thin { w.past.push(hour); } // whole hours of this list only
            let over = w.past.len().saturating_sub(UPTIME_BUCKETS);
            w.past.drain(..over);
        }
        let _ = chain.store.state_set(UPTIME_KEY, &serde_json::to_vec(&w).unwrap_or_default());
    }
    if t % ROTATE_EVERY != 0 { return; }
    let from = t + hone_types::VOTER_SET_DELAY;
    if pools.iter().any(|(f, _)| f > pool && *f <= from) { return; } // another list takes over first
    let up: Vec<String> = rec.voters.iter().filter(|v| !evicted(chain, *pool, v)).cloned().collect();
    if up.len() < 2 { return; }
    let records = active_records(chain);
    let now = records.iter().rev().find(|(f, a)| a.pool == *pool && *f < from).map(|(_, a)| (a.voters.clone(), a.standby.clone()));
    let voters = if up.len() != 4 || rec.voters.len() != 4 { up.clone() }
        else if w.past.len() < UPTIME_BUCKETS || w.thin { return }
        else { pick_active(&up, now.as_ref().map_or(&[], |(v, _)| v), &w) };
    let standby: Vec<String> = up.iter().filter(|v| !voters.contains(v)).cloned().collect();
    if now.unwrap_or_else(|| (rec.voters.clone(), Vec::new())) == (voters.clone(), standby.clone()) { return; }
    info!("[setcert] active voters from epoch {from}: {} (standby: {})", voters.join(", "), standby.join(", "));
    let _ = chain.store.state_set(&format!("{ACTIVE_PREFIX}{from:016x}"), &serde_json::to_vec(&ActiveRecord { pool: *pool, voters, standby }).unwrap_or_default());
    for (f, _) in records.iter().rev().skip(ACTIVE_KEEP) { let _ = chain.store.state_delete(&format!("{ACTIVE_PREFIX}{f:016x}")); }
}

/// The rules of a SetCertDoubleVote applied at epoch `at`: two votes of one voter of the list
/// in force, for the same epoch and round, that say different things, both signed by it.
pub fn check_double_vote(chain: &Chain, voter: &str, vote_epoch: u64, round: u32, a: &setcert::VoteSig, b: &setcert::VoteSig, dated: u64, at: u64) -> anyhow::Result<()> {
    use anyhow::ensure;
    ensure!(at >= voter_set_epoch(), "scheduled voter sets are not active");
    for v in [a, b] { ensure!(v.content_hash.len() == 64 && v.prev.len() <= 80 && v.sig.len() == 128
        && !v.sig.bytes().any(|c| c.is_ascii_uppercase()), "malformed vote"); } // one spelling: no copies that differ in case
    ensure!(dated <= at + 4 && dated.saturating_add(crate::tx::STALE_WINDOW) >= at, "the entry's epoch is not current");
    let d = |v| setcert::vote_sig_digest(&chain.chain_id, vote_epoch, round, v);
    let (da, db) = (d(a), d(b));
    ensure!(da < db, "the two votes must differ and be in order of their digests");
    let pool = pool_at(chain, at).filter(|p| Some(*p) == pool_at(chain, vote_epoch)).ok_or_else(|| anyhow::anyhow!("not a vote under the voter list in force"))?;
    ensure!(record_at(chain, vote_epoch).is_some_and(|r| r.voters.iter().any(|x| x == voter)), "'{voter}' is not a listed voter");
    ensure!(!evicted(chain, pool, voter), "'{voter}' is already removed");
    for (m, v) in [(&da, a), (&db, b)] { ensure!(keys_signed(chain, voter, vote_epoch, m, &v.sig, true), "a vote is not signed by '{voter}'"); }
    Ok(())
}
pub fn store_eviction(chain: &Chain, voter: &str, vote_epoch: u64) -> anyhow::Result<()> {
    let Some(pool) = pool_at(chain, vote_epoch) else { anyhow::bail!("no voter list at {vote_epoch}") };
    tracing::warn!("[setcert] {voter} signed two conflicting votes for epoch {vote_epoch}: out of the active voters from the next pick");
    chain.store.state_set(&format!("{EVICT_PREFIX}{pool:016x}:{voter}"), vote_epoch.to_string().as_bytes())
}
/// The scheduled set record governing `epoch` (its from_epoch <= epoch), if any.
// ponytail: prefix scan + parse per signature check; the schedule holds one record per change
// (a handful), cache keyed on the voter-set nonce if it ever shows in profiles.
fn record_at(chain: &Chain, epoch: u64) -> Option<SetRecord> {
    schedule_records(chain).into_iter().filter(|(f, _)| *f <= epoch).last().map(|(_, r)| r)
}
/// The legacy set: registered full-node clocks as of now (what every node used before 1211).
pub fn legacy_voters(chain: &Chain) -> Vec<String> {
    crate::clock::reward_voters(&crate::clock::registered_clock_nodes(&chain.store, chain.current_epoch()))
}
/// Does the scheduled set governing `epoch` list `voter`? (Which identity a node votes under.)
pub fn listed_at(chain: &Chain, epoch: u64, voter: &str) -> bool {
    scheduled_set(chain, epoch).is_some_and(|s| s.listed(voter))
}
/// The voter set in force for `epoch` as this node's applied state knows it.
pub fn voter_set_at(chain: &Chain, epoch: u64) -> setcert::VoterSet {
    let mut e = setcert::Engine::new(&chain.chain_id, 0, legacy_voters(chain));
    e.set_schedule(voter_schedule(chain), 0);
    e.set_at(epoch).clone()
}
fn voterset_nonce(chain: &Chain) -> u64 { read_u64(chain, VOTERSET_NONCE).unwrap_or(0) }

/// The node key a voter registered (clock_reg pubkey), if it is a well-formed key.
fn clock_key(chain: &Chain, voter: &str) -> Option<String> {
    chain.store.state_get(&format!("clock_reg:{voter}")).and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v["pubkey"].as_str().map(str::to_owned)).filter(|k| valid_key(k))
}
fn valid_key(k: &str) -> bool {
    k.len() == 64 && !k.bytes().any(|b| b.is_ascii_uppercase()) && hex::decode(k).ok().and_then(|b| <[u8; 32]>::try_from(b).ok())
        .is_some_and(|a| ed25519_dalek::VerifyingKey::from_bytes(&a).is_ok_and(|vk| !vk.is_weak()))
}
/// The machine key a voter's set-cert votes for `epoch` are signed with: under a scheduled
/// set, the key that set's quorum-signed change named (a listed voter needs no clock
/// registration or stake); before any scheduled set, the clock_reg key.
fn node_key(chain: &Chain, voter: &str, epoch: u64) -> Option<String> {
    match record_at(chain, epoch) {
        // At the first epoch of a new list the voters it drops still sign (VoterSet::also),
        // with the key the list before it named.
        Some(r) => r.keys.get(voter).cloned()
            .or_else(|| if pool_at(chain, epoch) == Some(epoch) { record_at(chain, epoch.checked_sub(1)?)?.keys.get(voter).cloned() } else { None })
            .filter(|k| valid_key(k)),
        None => clock_key(chain, voter),
    }
}
/// `sig` over `msg` by the voter's account ACTIVE key, or (with `node`) its machine key for
/// `epoch`. Never the posting key, which sits on phones. Set changes pass node = false.
/// Under a scheduled set votes count under the listed machine key ONLY: it is fixed for the
/// epoch, while an account key can change under votes others already carry in their PROPs
/// (every node would then refuse those PROPs) or under the proof of a double vote.
pub fn keys_signed(chain: &Chain, voter: &str, epoch: u64, msg: &str, sig: &str, node: bool) -> bool {
    use ed25519_dalek::{Signature, VerifyingKey};
    let mut keys: Vec<String> = Vec::new();
    if node { if let Some(pk) = node_key(chain, voter, epoch) { keys.push(pk); } }
    if !(node && record_at(chain, epoch).is_some()) { if let Ok(Some(a)) = chain.store.get_account(voter) { if let Some(k) = a["keys"]["active"].as_str() { keys.push(k.to_owned()); } } }
    let Some(sig) = hex::decode(sig).ok().and_then(|b| <[u8; 64]>::try_from(b).ok()) else { return false };
    let sig = Signature::from_bytes(&sig);
    keys.iter().any(|k| hex::decode(k).ok().and_then(|b| <[u8; 32]>::try_from(b).ok())
        .and_then(|a| VerifyingKey::from_bytes(&a).ok()).is_some_and(|vk| vk.verify_strict(msg.as_bytes(), &sig).is_ok()))
}

/// The rules of a VoterSetChange applied at epoch `at` (see LedgerEntry::VoterSetChange).
pub fn check_voter_set_change(chain: &Chain, voters: &[String], node_keys: &BTreeMap<String, String>,
    from_epoch: u64, nonce: u64, sigs: &BTreeMap<String, String>, at: u64) -> anyhow::Result<Vec<String>>
{
    use anyhow::ensure;
    ensure!(at >= voter_set_epoch(), "voter-set changes are not active");
    let mut v = voters.to_vec(); v.sort(); v.dedup();
    ensure!(v.len() == voters.len(), "duplicate voter");
    ensure!(sigs.len() <= 2 * setcert::MAX_VOTERS, "too many signatures");
    ensure!(v.len() >= setcert::MIN_SCHEDULED_VOTERS && v.len() <= setcert::MAX_VOTERS,
        "a voter set names {}..={} voters", setcert::MIN_SCHEDULED_VOTERS, setcert::MAX_VOTERS);
    // Cheap checks first: a junk entry pays no state reads (adversary 1211b).
    let ops: std::collections::BTreeSet<&str> = v.iter().map(|x| setcert::operator(x)).collect();
    ensure!(ops.len() == v.len(), "each voter must be a different operator");
    ensure!(from_epoch >= at.saturating_add(hone_types::VOTER_SET_DELAY), "from_epoch must be at least {} epochs ahead", hone_types::VOTER_SET_DELAY);
    ensure!(from_epoch <= at.saturating_add(hone_types::VOTER_SET_MAX_AHEAD), "from_epoch is more than {} epochs ahead", hone_types::VOTER_SET_MAX_AHEAD);
    ensure!(nonce == voterset_nonce(chain) + 1, "nonce must be {}", voterset_nonce(chain) + 1);
    // Votes already run up to VOTER_SET_DELAY / 2 epochs ahead of what is applied: a pending
    // list that close to its start may already have settled epochs, and can't be withdrawn.
    ensure!(!schedule_records(chain).iter().any(|(f, _)| *f > at && *f <= at + hone_types::VOTER_SET_DELAY / 2),
        "a pending voter list starts within {} epochs: too late to replace it", hone_types::VOTER_SET_DELAY / 2);
    // One machine key per listed voter, carried (and signed) in the change itself: no clock
    // registration, no stake. Lowercase hex only, so string comparison is key comparison.
    // Keys are distinct and none is a listed voter's account key: vote digests do not name the
    // voter, so one key behind two names would count one signature twice. Registered clock
    // keys are NOT checked: an unproven ClockNodeRegister could otherwise block a change.
    ensure!(node_keys.len() == v.len() && v.iter().all(|x| node_keys.contains_key(x)), "node_keys must name exactly the listed voters");
    for (x, k) in node_keys { ensure!(valid_key(k), "'{x}' node key is not a valid lowercase ed25519 public key"); }
    // A new machine is a new name. Two epochs' quorums share a voter that must remember its own
    // votes across them; a new key on another machine under the same name remembers nothing.
    if let Some(r) = record_at(chain, at) {
        for (x, k) in node_keys { ensure!(r.keys.get(x).is_none_or(|old| old == k), "'{x}' is listed with another machine key: list a new machine under a new name"); }
    }
    let keys: std::collections::BTreeSet<&String> = node_keys.values().collect();
    ensure!(keys.len() == node_keys.len(), "two voters share a node key");
    let mut acct_keys: std::collections::BTreeSet<String> = std::collections::BTreeSet::new();
    for x in &v {
        ensure!(hone_types::parse_device_clock_id(x).is_none(), "'{x}' is a device seat, not a full node");
        let acc = chain.store.get_account(x)?.ok_or_else(|| anyhow::anyhow!("'{x}' is not an account"))?;
        if let Some(ks) = acc["keys"].as_object() { acct_keys.extend(ks.values().filter_map(|k| k.as_str()).map(str::to_ascii_lowercase)); }
    }
    for (x, k) in node_keys { ensure!(!acct_keys.contains(k), "'{x}' node key is a listed voter's account key"); }
    // Who may sign: the set in force at `at` (a pending change, not yet in force, can be
    // replaced by it). While that is still the legacy set, which anyone can join by staking a
    // clock, only its members on the governance council count (Sybil stakers do not).
    // Every listed voter counts here, active or standby: changing the list takes 3 of 4.
    let mut cur = record_at(chain, at).map_or_else(|| voter_set_at(chain, at), |r| r.voters.into());
    if !cur.bft {
        let gov = crate::tx::governance_keys(chain);
        cur.voters.retain(|x| gov.contains(x));
        ensure!(cur.voters.len() >= 2, "the legacy voters hold fewer than 2 council members");
    }
    let msg = setcert::voterset_message(&chain.chain_id, nonce, from_epoch, &v, node_keys, &cur.voters);
    // Only signers that matter are verified (bounds the ed25519 work of a junk entry).
    let good: Vec<String> = sigs.iter().filter(|(k, _)| cur.has(k) || v.contains(k))
        .filter(|(k, s)| keys_signed(chain, k, at, &msg, s, false)).map(|(k, _)| k.clone()).collect();
    ensure!(cur.quorum_ok(good.iter()), "needs a quorum ({}) of the current voters", cur.quorum());
    // Every listed voter whose voting key changes (every added voter, and a continuing voter
    // given a new machine key) signs itself: no quorum can silently re-key a voter.
    for x in &v {
        let same = cur.has(x) && node_key(chain, x, at).as_deref() == node_keys.get(x).map(String::as_str);
        ensure!(same || good.contains(x), "voter '{x}' (added or re-keyed) has not signed");
    }
    Ok(good)
}
/// The scheduled set governing `epoch`, if any. No legacy scan: this runs for every applied epoch.
fn scheduled_set(chain: &Chain, epoch: u64) -> Option<setcert::VoterSet> {
    voter_schedule(chain).into_iter().filter(|(f, _)| *f <= epoch).last().map(|(_, s)| s)
}
/// An unavailability statement counts for the set with this content hash, and, under a
/// scheduled set, only with a quorum of that set (it may have been accepted while this node
/// still judged by the legacy set; adversary review 1211).
fn unavail_applies(chain: &Chain, u: &setcert::Unavail, content_hash: &str) -> bool {
    u.content_hash == content_hash && scheduled_set(chain, u.epoch).is_none_or(|s| s.quorum_ok(u.sigs.keys()))
}
/// Some(reason) when `cert`'s epoch is governed by a scheduled set (as applied state knows
/// it now) and its signers are not a quorum of that set. None for legacy epochs (unchanged).
pub fn scheduled_quorum_fails(chain: &Chain, cert: &Cert) -> Option<String> {
    let set = scheduled_set(chain, cert.epoch)?;
    if set.quorum_ok(cert.votes.keys()) { return None; }
    Some(format!("lacks a quorum ({}) of the scheduled voters", set.quorum()))
}
/// Apply a checked change: the set governs `from_epoch` on; a change still pending (not yet
/// in force) is replaced by it.
pub fn store_voter_set(chain: &Chain, voters: &[String], node_keys: &BTreeMap<String, String>, from_epoch: u64, nonce: u64) -> anyhow::Result<()> {
    let at = crate::tx::AsOfEpoch::get().unwrap_or_else(|| chain.current_epoch());
    for (f, _) in schedule_records(chain).into_iter().filter(|(f, _)| *f > at) {
        chain.store.state_delete(&format!("{VOTERSET_PREFIX}{f:016x}"))?;
    }
    let mut v = voters.to_vec(); v.sort(); v.dedup();
    let rec = SetRecord { voters: v.clone(), keys: node_keys.clone() };
    chain.store.state_set(&format!("{VOTERSET_PREFIX}{from_epoch:016x}"), &serde_json::to_vec(&rec)?)?;
    chain.store.state_set(VOTERSET_NONCE, nonce.to_string().as_bytes())?;
    info!("[setcert] voter set #{nonce} scheduled from epoch {from_epoch}: {}", v.join(", "));
    Ok(())
}

/// Reward race (2026-11-15). Rewards and applied sets mutate the same balances from two loops,
/// in whatever interleaving each node happens to run:
///  - the reward driver paid epoch E from the inputs present when it reached E
///    (storage_beat:E:*, ...), but entries dated E are applied only at E+d..E+STALE_WINDOW;
///  - applying a set reads balances the reward driver writes (e.g. the inference benchmark
///    daemon spends from __testnet_fund__, which rewards fill; any transfer from an account
///    that earns).
/// Nodes that caught up at different speeds, replayed after a transplant or restarted ended
/// with different balances (grouchly, nebra, beastly at 386280/385600).
/// From REWARD_SETTLE_EPOCH on the two run in LOCKSTEP: E is paid exactly between applying
/// E + STALE_WINDOW (every entry dated E is decided) and applying E + STALE_WINDOW + 1, which
/// waits for it. Every node then runs the same sequence. Consensus change: Josh picks the
/// epoch; every clock must run this code before it.
/// Josh, 2026-11-16 14:28Z: on at 388400 (clocks had drifted apart in reward balances while
/// catching up after the 386128 stall; grouchly's state is copied to every node after it).
pub const REWARD_SETTLE_EPOCH: u64 = 388_400;
pub fn reward_settle_epoch() -> u64 {
    #[cfg(test)]
    if let Some(v) = TEST_SETTLE.with(|c| c.get()) { return v; }
    REWARD_SETTLE_EPOCH
}
#[cfg(test)]
thread_local! { pub static TEST_SETTLE: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) }; }

/// May the reward driver pay epoch `e` now? Before the gate: exactly the old rule (its
/// certified set is applied). From the gate on: every entry dated `e` is decided.
pub fn rewards_ready(chain: &Chain, e: u64) -> bool {
    if !active(e) { return true; }
    let need = if e >= reward_settle_epoch() { e.saturating_add(crate::tx::STALE_WINDOW) } else { e };
    applied(chain, need)
}

/// May the certified set of `t` be applied now? From the gate: only once the rewards of
/// E = t - STALE_WINDOW - 1 are paid (lockstep, see REWARD_SETTLE_EPOCH). Before: always.
pub fn apply_allowed(chain: &Chain, t: u64) -> bool {
    let lag = crate::tx::STALE_WINDOW + 1;
    if t < reward_settle_epoch().saturating_add(lag) || t < lag { return true; }
    let e = t - lag;
    if !active(e) { return true; }
    chain.store.state_get(&format!("epoch_finalized_done:{e}")).is_some()
}

/// A healer checkpoint at reward cursor `r` is comparable across nodes only at one lockstep
/// point. A node rests at applied = r + STALE_WINDOW + 1 (the set after reward r is applied
/// at once; the next reward waits for the reward depth), so that is the point compared.
pub fn checkpoint_comparable(chain: &Chain, r: u64) -> bool {
    !(active(r) && r >= reward_settle_epoch()) || applied_upto(chain) == r + crate::tx::STALE_WINDOW + 1
}

/// (link, round) of the final certificate this node applied for `t`.
pub fn applied_link(chain: &Chain, t: u64) -> Option<(String, u32)> {
    let f: serde_json::Value = serde_json::from_slice(&chain.store.state_get(&format!("setcert_final:{t}"))?).ok()?;
    let round = f["round"].as_u64().unwrap_or(0) as u32;
    Some((setcert::link(&chain.chain_id, t, round, f["content_hash"].as_str().unwrap_or_default(),
        f["prev"].as_str().unwrap_or_default(), f["prev_round"].as_u64().map(|p| p as u32)), round))
}
fn read_u64(chain: &Chain, k: &str) -> Option<u64> {
    chain.store.state_get(k).and_then(|b| String::from_utf8(b).ok()).and_then(|s| s.trim().parse().ok())
}

/// Last epoch whose certified set this node applied (activation - 1 before the first).
pub fn applied_upto(chain: &Chain) -> u64 { read_u64(chain, APPLIED_KEY).unwrap_or(activation().saturating_sub(1)) }
pub fn applied(chain: &Chain, epoch: u64) -> bool { epoch <= applied_upto(chain) }

/// The delay d in force for entries dated `epoch`.
/// Current d, capped at D_MAX (a stored d from before the cap, e.g. 10, is ignored at once).
pub fn d(chain: &Chain) -> u64 { read_u64(chain, D_KEY).unwrap_or(setcert::D_START).min(setcert::D_MAX) }
const _: () = assert!(setcert::D_MAX < crate::tx::STALE_WINDOW, "d must stay inside the stale window");

/// Epochs a voter works on at once beyond its first non-final epoch (catch-up batch).
pub const CATCHUP_BATCH: u64 = 32;
/// Own PROPs / votes / chosen certs of stuck epochs are re-broadcast this often.
pub const REBROADCAST_MS: u64 = 10_000;
/// No certificate this many epochs behind the tip raises a healer alert.
pub const GAP_ALERT_EPOCHS: u64 = 20;

/// A message a voter step wants gossiped.
#[derive(Debug, Clone)]
pub enum Out { P(setcert::Prop), V(setcert::Vote), C(setcert::Cert) }

/// One voter tick (pure over engine and chain, shared by the node driver and the tests):
///  - PROP for every sealed epoch (t + 2 <= cur) from the first non-final one on that this
///    voter holds no PROP for (lost in a partition, or the node was down at that seal);
///  - votes for first..=first+CATCHUP_BATCH (no fixed look-back from the tip);
///  - when `rebroadcast`: own PROPs, latest votes and chosen certs of stuck epochs
///    (t + 3 <= cur), so a partition or a lost message never ends liveness.
/// Returns (new messages, re-broadcast messages).
pub fn voter_step(e: &mut setcert::Engine, chain: &Chain, me: &str, cur: u64, now_ms: u64, d_report: u64,
                  rebroadcast: bool, sign: setcert::Sign) -> (Vec<Out>, Vec<Out>) {
    voter_step_as(e, chain, &|_| (me, sign), cur, now_ms, d_report, rebroadcast)
}
/// The same with the identity per epoch: at a change of the voter list one machine still
/// finishes the last epochs of the old list under its old name.
pub fn voter_step_as<'a>(e: &mut setcert::Engine, chain: &Chain, who: &dyn Fn(u64) -> (&'a str, setcert::Sign<'a>), cur: u64, now_ms: u64,
                  d_report: u64, rebroadcast: bool) -> (Vec<Out>, Vec<Out>) {
    e.set_tip(cur);
    let first = e.last_final().map(|x| x + 1).unwrap_or(e.activation);
    let hi = cur.min(first + CATCHUP_BATCH);
    let (mut new, mut rb) = (Vec::new(), Vec::new());
    // Catch-up rules (2026-11-15). A node that has not applied what is already certified
    // (behind) makes no new PROPs for past epochs: it only votes on others' (DA rule). A
    // synced node's PROP for an open past epoch older than the stale window is empty (the
    // epoch closes as empty); otherwise it names only entries still valid at T, held and kept.
    let behind = applied_upto(chain).saturating_add(BEHIND_SLACK) < e.last_final().unwrap_or(0);
    for t in first..=hi {
        let (me, sign) = who(t);
        if t + 2 <= cur && e.own_prop(me, t).is_none() {
            let past = t + 3 <= cur;
            // Behind, or older than the stale window: an empty PROP (never stale or unheld
            // entries; and if every voter is behind, empty sets still finalize, so the chain
            // never waits on a PROP nobody would make).
            let hashes = if past && (behind || t + crate::tx::STALE_WINDOW < cur) { Vec::new() } else { due_hashes(chain, t) };
            // A past epoch at or below this voter's PROP floor with no PROP of its own on record
            // (lost in a restart or state swap; 385633, 2026-11-15): the canonical empty PROP, so
            // the epoch still gets the PROPs it needs to certify.
            let made = e.propose(me, t, hashes, d_report, now_ms, sign)
                .or_else(|| if past { e.propose_canonical_empty(me, t, sign) } else { None });
            if let Some(p) = made {
                for h in &p.hashes { keep_voted_body(chain, h); }
                new.push(Out::P(p));
            }
        }
    }
    da_since().lock().unwrap().retain(|t, _| *t >= first);
    for t in first..=hi {
        // Bodies skipped for being missing are re-decided every tick: one fetched since goes
        // back into the vote, so voters converge on what any of them holds.
        e.set_skip_missing(t, Vec::<String>::new());
        // Data availability: never vote for a set naming a body this voter does not hold.
        if let Some(hs) = e.vote_hashes(t) {
            // Already voted this content in this run (it passed this check then). A restored
            // vote held back for unheld bodies never counts as checked.
            let same = e.resend_vote_ok(t) && e.own_vote(t).is_some_and(|v| v.content.hashes == hs);
            if !hs.is_empty() && !same {
                // Certified in an earlier epoch: applying it again only rejects it as a
                // duplicate, so it never goes into a vote. Stale pools re-proposed ~1,200
                // such entries for 386128/386129 (2026-11-16) and voters disagreed on them.
                let certified: Vec<String> = hs.iter()
                    .filter(|_| !e.bound(t)).filter(|h| read_u64(chain, &idx_key(h)).is_some_and(|c| c < t)).cloned().collect();
                let hs: Vec<String> = if certified.is_empty() { hs } else {
                    let c: std::collections::BTreeSet<&String> = certified.iter().collect();
                    let rest = hs.iter().filter(|h| !c.contains(h)).cloned().collect();
                    e.set_skip(t, certified);
                    rest
                };
                let missing: Vec<String> = hs.iter().filter(|h| body(chain, h).is_none()).cloned().collect();
                if !missing.is_empty() && e.bound(t) {
                    // Already certified (a quorum held these bodies): fetch, never vote without.
                    da_missing().lock().unwrap().extend(missing);
                    continue;
                }
                if !missing.is_empty() {
                    // Keep fetching them either way (a body fetched later rejoins the vote).
                    da_missing().lock().unwrap().extend(missing.iter().cloned());
                    // A catch-up epoch (t + 3 <= cur) waits DA_GIVEUP_MS for missing bodies,
                    // then votes without the ones still missing: they stay in pools and can be
                    // proposed again. Otherwise a PROP naming bodies nobody holds blocks the
                    // epoch, and every epoch after it, forever (386129, 2026-11-16).
                    let since = *da_since().lock().unwrap().entry(t).or_insert(now_ms);
                    let waited = now_ms.saturating_sub(since);
                    if t + 3 <= cur && waited >= DA_GIVEUP_MS {
                        if waited < DA_GIVEUP_MS + 1_000 {
                            tracing::warn!("[setcert] epoch {t}: voting without {} bodies missing for {} s", missing.len(), DA_GIVEUP_MS / 1000);
                        }
                        e.set_skip_missing(t, missing);
                    } else {
                        continue;
                    }
                }
            }
        }
        let (me, sign) = who(t);
        if let Some(v) = e.maybe_vote(me, t, now_ms, sign) {
            // A vote adopted back from peers (stall recovery rule 2) skipped the DA check: one
            // naming a body not held here is kept as state, never sent (rule 1 above).
            if v.content.hashes.iter().any(|h| !held(chain, h)) { e.hold_back(std::iter::empty::<u64>(), Some(t)); continue; }
            e.release_vote(t);
            for h in &v.content.hashes { keep_voted_body(chain, h); }
            new.push(Out::V(v));
        }
    }
    if rebroadcast {
        for t in first..=hi {
            if t + 3 > cur { break; }
            // Own PROPs of stuck epochs are re-sent even when restored naming bodies no longer
            // held: a vote still needs every body in hand (unservable ones are skipped after
            // DA_GIVEUP_MS), so a PROP cannot carry an unheld body into a cert, while holding
            // it back left 386129 short of the PROPs it needs to certify (2026-11-16).
            // Held-back VOTES stay unsent: a vote can complete a cert.
            // Every PROP held, not only ours (2026-12-11, 460581): a vote's content carries
            // each proposer's d_report, and only PROPs feed it. A PROP that reached one voter
            // and not the other (its author stuck or gone, so never re-sent) split their
            // contents for good. Relayed, every voter holds the same PROPs and they converge.
            for p in e.props_at(t) { rb.push(Out::P(p.clone())); }
            if e.resend_vote_ok(t) { if let Some(v) = e.own_vote(t) { rb.push(Out::V(v.clone())); } }
            if let Some(c) = e.chosen(t) { rb.push(Out::C(c.clone())); }
        }
    }
    (new, rb)
}

/// Hashes a voter proposes for T: pool entries due by T.
pub fn due_hashes(chain: &Chain, t: u64) -> Vec<String> {
    let d = d(chain);
    let pool = chain.pending.lock();
    // Never an entry too old to apply at T (it would be certified and then rejected; a stuck
    // node's ancient pool re-proposed such entries on 2026-11-15).
    let mut v: Vec<String> = pool.iter()
        .filter(|(e, _)| e.epoch().saturating_add(d) <= t && e.epoch().saturating_add(crate::tx::STALE_WINDOW) >= t)
        .map(|(e, _)| e.hash()).collect();
    v.sort(); v.dedup();
    // Double-vote proofs: one per voter is enough, and none once it is removed, so copies of a
    // valid proof never crowd out users' entries.
    let mut proofs: BTreeMap<String, &String> = BTreeMap::new();
    let hs: Vec<(String, String, u64)> = pool.iter().filter_map(|(e, _)| if let LedgerEntry::SetCertDoubleVote { voter, vote_epoch, .. } = e { Some((e.hash(), voter.clone(), *vote_epoch)) } else { None }).collect();
    for (h, voter, _) in &hs { if v.binary_search(h).is_ok() { let k = proofs.entry(voter.clone()).or_insert(h); if h < *k { *k = h; } } }
    let drop: std::collections::BTreeSet<&String> = hs.iter().filter(|(h, voter, ve)| proofs.get(voter) != Some(&h)
        || pool_at(chain, *ve).is_none_or(|p| evicted(chain, p, voter))).map(|x| &x.0).collect();
    v.retain(|h| !drop.contains(h));
    v
}

/// Bodies fetched from peers by hash (checked against the hash on insert).
static FETCHED: Mutex<BTreeMap<String, (LedgerEntry, Option<String>)>> = Mutex::new(BTreeMap::new());

pub fn offer_body(entry: LedgerEntry, sig: Option<String>) {
    let h = entry.hash();
    let mut m = FETCHED.lock().unwrap();
    if m.len() < crate::mem_profile::get().fetched_max { m.insert(h, (entry, sig)); }
}

/// A body by hash: the pending pool, fetched bodies, or a body this voter voted for.
pub fn body(chain: &Chain, hash: &str) -> Option<(LedgerEntry, Option<String>)> {
    // Keyed lookups only: hashing the pool entry by entry (100k+ entries on 2026-11-15) for
    // every lookup hung a voter restoring 1,052 own PROPs at startup (beastly, 7d56432b).
    if let Some(x) = FETCHED.lock().unwrap().get(hash) { return Some(x.clone()); }
    if let Some(x) = chain.pool_body(hash) { return Some(x); }
    if let Some(x) = voted_body(chain, hash) { return Some(x); }
    // A body already certified (applied or rejected) and kept: a late set naming it again
    // is held here (apply then rejects the duplicate by exactly-once), never a halt.
    kept_body(chain, hash)
}

// ── Data availability (incident 2026-11-15, epoch 384535) ──────────────────────────
// A voter votes for a set only when it holds every body in it, and keeps each such body in
// local state until the set is applied. So a certified set can never name a body that no
// quorum voter holds, and a restart, crash or state swap of a voter's memory cannot lose it.
const VB_PREFIX: &str = "setcert_vb:";
/// A node more than this many epochs behind the last final cert it holds is "behind".
pub const BEHIND_SLACK: u64 = 2;
/// Held in persisted local state (persisted pool, kept voted body, kept certified set) or memory.
pub fn held(chain: &Chain, hash: &str) -> bool {
    body(chain, hash).is_some() || kept_body(chain, hash).is_some()
}
/// Own PROPs and votes saved before a restart (setcert_own.json) are re-sent only if every
/// body they name is still held here; a state swap or crash that lost them drops them (the
/// floors still cover their epochs, so nothing different is signed there). Returns
/// (kept props, kept votes, dropped count).
/// Restore a voter's own PROPs and votes from before a restart. All of them become engine
/// state again (they are signed and out there: peers keep the first PROP of each voter, and
/// the round state lets this voter vote a later round of an epoch it already voted in;
/// dropping them left beastly unable to PROPose or vote 385572.. ever again, 2026-11-15).
/// Those naming a body no longer held here are never re-sent (rule 1). Returns how many.
pub fn restore_into(e: &mut setcert::Engine, chain: &Chain, props: Vec<setcert::Prop>, votes: Vec<setcert::Vote>) -> usize {
    let (kp, kv, held_back) = restorable(chain, props.clone(), votes.clone());
    let pe: std::collections::BTreeSet<u64> = kp.iter().map(|p| p.epoch).collect();
    let ve: std::collections::BTreeSet<(u64, u32)> = kv.iter().map(|v| (v.epoch, v.round)).collect();
    let hold_p: Vec<u64> = props.iter().map(|p| p.epoch).filter(|t| !pe.contains(t)).collect();
    let hold_v: Vec<u64> = votes.iter().filter(|v| !ve.contains(&(v.epoch, v.round))).map(|v| v.epoch).collect();
    e.restore_own(props, votes);
    e.hold_back(hold_p, hold_v);
    held_back
}

pub fn restorable(chain: &Chain, props: Vec<setcert::Prop>, votes: Vec<setcert::Vote>)
    -> (Vec<setcert::Prop>, Vec<setcert::Vote>, usize) {
    let n = props.len() + votes.len();
    // Each distinct hash is checked once (keyed lookups), however many PROPs/votes name it.
    let all: std::collections::BTreeSet<&String> = props.iter().flat_map(|p| p.hashes.iter())
        .chain(votes.iter().flat_map(|v| v.content.hashes.iter())).collect();
    let lost: std::collections::HashSet<String> = all.into_iter().filter(|h| !held(chain, h)).cloned().collect();
    let props: Vec<_> = props.into_iter().filter(|p| !p.hashes.iter().any(|h| lost.contains(h))).collect();
    let votes: Vec<_> = votes.into_iter().filter(|v| !v.content.hashes.iter().any(|h| lost.contains(h))).collect();
    let dropped = n - props.len() - votes.len();
    (props, votes, dropped)
}
/// Bodies this voter lacks to vote; the driver fetches them like missing bodies.
/// Process-wide in the node; per test thread under test (tests run in parallel).
pub fn da_missing() -> &'static Mutex<std::collections::BTreeSet<String>> {
    #[cfg(test)]
    {
        thread_local!(static M: &'static Mutex<std::collections::BTreeSet<String>> =
            Box::leak(Box::new(Mutex::new(std::collections::BTreeSet::new()))));
        M.with(|m| *m)
    }
    #[cfg(not(test))]
    {
        static M: Mutex<std::collections::BTreeSet<String>> = Mutex::new(std::collections::BTreeSet::new());
        &M
    }
}
/// When each body was last asked for (a peer that lacks one scans its whole keep window).
fn da_asked() -> &'static Mutex<BTreeMap<String, u64>> {
    #[cfg(test)]
    {
        thread_local!(static M: &'static Mutex<BTreeMap<String, u64>> = Box::leak(Box::new(Mutex::new(BTreeMap::new()))));
        M.with(|m| *m)
    }
    #[cfg(not(test))]
    {
        static M: Mutex<BTreeMap<String, u64>> = Mutex::new(BTreeMap::new());
        &M
    }
}
/// Ask again for the same body at most this often.
pub const DA_REASK_MS: u64 = 30_000;
/// A catch-up epoch's voter waits this long for missing bodies, then votes without them.
pub const DA_GIVEUP_MS: u64 = 120_000;
/// When this voter first found bodies missing for an epoch (for DA_GIVEUP_MS).
fn da_since() -> &'static Mutex<BTreeMap<u64, u64>> {
    #[cfg(test)]
    {
        thread_local!(static M: &'static Mutex<BTreeMap<u64, u64>> = Box::leak(Box::new(Mutex::new(BTreeMap::new()))));
        M.with(|m| *m)
    }
    #[cfg(not(test))]
    {
        static M: Mutex<BTreeMap<u64, u64>> = Mutex::new(BTreeMap::new());
        &M
    }
}
/// Bodies to fetch now for the DA rule: what voter_step found missing, minus those already
/// asked for within DA_REASK_MS (at most 512).
pub fn da_due(now_ms: u64) -> Vec<String> {
    let want = std::mem::take(&mut *da_missing().lock().unwrap());
    let mut asked = da_asked().lock().unwrap();
    asked.retain(|_, at| now_ms.saturating_sub(*at) < DA_REASK_MS);
    let out: Vec<String> = want.into_iter().filter(|h| !asked.contains_key(h)).take(512).collect();
    for h in &out { asked.insert(h.clone(), now_ms); }
    out
}
fn voted_body(chain: &Chain, hash: &str) -> Option<(LedgerEntry, Option<String>)> {
    let v: serde_json::Value = chain.store.state_get(&format!("{VB_PREFIX}{hash}")).and_then(|b| serde_json::from_slice(&b).ok())?;
    Some((serde_json::from_value(v["entry"].clone()).ok()?, v["sig"].as_str().map(str::to_owned)))
}
fn keep_voted_body(chain: &Chain, hash: &str) {
    let k = format!("{VB_PREFIX}{hash}");
    if chain.store.state_get(&k).is_some() { return; }
    if let Some((e, s)) = body(chain, hash) {
        let _ = chain.store.state_set(&k, &serde_json::to_vec(&serde_json::json!({ "entry": e, "sig": s })).unwrap_or_default());
    }
}

// ── Unavailability certificate ─────────────────────────────────────────────────────
/// Statements being signed, by epoch (memory); a quorum one is persisted (local meta).
static UNAVAIL: Mutex<BTreeMap<u64, setcert::Unavail>> = Mutex::new(BTreeMap::new());
const UNAVAIL_PREFIX: &str = "setcert_unavail:";
/// The quorum unavailability certificate this node holds for `t`.
pub fn unavail_for(chain: &Chain, t: u64) -> Option<setcert::Unavail> {
    chain.store.state_get(&format!("{UNAVAIL_PREFIX}{t:016x}")).and_then(|b| serde_json::from_slice(&b).ok())
}
/// The statement for `t` still collecting signatures (or complete), to re-broadcast.
pub fn unavail_pending(t: u64) -> Option<setcert::Unavail> { UNAVAIL.lock().unwrap().get(&t).cloned() }
/// Merge a statement's verified signatures; persist once a voter quorum signed the same
/// (epoch, content hash, sorted hashes). Returns the merged statement.
pub fn on_unavail(chain: &Chain, e: &setcert::Engine, mut u: setcert::Unavail, verify: setcert::Verify) -> Option<setcert::Unavail> {
    u.hashes.sort(); u.hashes.dedup();
    if u.hashes.is_empty() || unavail_for(chain, u.epoch).is_some() { return None; }
    let msg = setcert::unavail_message(&chain.chain_id, u.epoch, &u.content_hash, &u.hashes);
    let good: BTreeMap<String, String> = u.sigs.into_iter().filter(|(v, s)| verify(v, u.epoch, &msg, s)).collect();
    if good.is_empty() { return None; }
    let mut m = UNAVAIL.lock().unwrap();
    let cur = m.entry(u.epoch).or_insert_with(|| setcert::Unavail { epoch: u.epoch, content_hash: u.content_hash.clone(),
        hashes: u.hashes.clone(), sigs: BTreeMap::new() });
    if cur.content_hash != u.content_hash || cur.hashes != u.hashes {
        if good.len() <= cur.sigs.len() { return None; }
        *cur = setcert::Unavail { epoch: u.epoch, content_hash: u.content_hash.clone(), hashes: u.hashes.clone(), sigs: BTreeMap::new() };
    }
    cur.sigs.extend(good);
    let out = cur.clone();
    drop(m);
    if e.quorum_signers(out.epoch, &out.sigs) {
        let _ = chain.store.state_set(&format!("{UNAVAIL_PREFIX}{:016x}", out.epoch), &serde_json::to_vec(&out).unwrap_or_default());
        tracing::warn!("[setcert] epoch {}: quorum unavailability certificate for {} bodies ({} signers)", out.epoch, out.hashes.len(), out.sigs.len());
    }
    Some(out)
}

/// Every body of the last DECIDED_KEEP certified sets, applied or rejected (local memory, not
/// state). Recorded sets hold only applied entries, so without this a certified entry that
/// was rejected everywhere could never be served to a node still missing it, and that node
/// would wait forever (lab soak 2026-11-10: s2 stuck on epoch 40, 22 rejected bodies).
pub const DECIDED_KEEP: u64 = 128;
static DECIDED: Mutex<BTreeMap<u64, Vec<(LedgerEntry, Option<String>)>>> = Mutex::new(BTreeMap::new());

fn keep_decided(t: u64, set: &[(LedgerEntry, Option<String>)]) {
    let mut d = DECIDED.lock().unwrap();
    d.insert(t, set.to_vec());
    let floor = t.saturating_sub(DECIDED_KEEP.min(crate::mem_profile::get().decided_keep));
    d.retain(|e, _| *e >= floor);
}

/// Final certs this node applied, kept for epoch_sync::KEEP_EPOCHS (local meta, not consensus).
const CERT_PREFIX: &str = "setcert_cert:";
/// The final cert this node applied for `t` (kept for the keep window), for "certs" answers.
pub fn applied_cert(chain: &Chain, t: u64) -> Option<Cert> {
    chain.store.state_get(&format!("{CERT_PREFIX}{t:016x}")).and_then(|b| serde_json::from_slice(&b).ok())
}
/// Every certified set's bodies, applied AND rejected, also go to local state for
/// SET_KEEP_EPOCHS (24 h) with a hash index, so a node that fell more than DECIDED_KEEP
/// epochs behind, or whose peers restarted, can still fetch them over gossip or HTTP
/// (incident 2026-11-11..15: grouchly and nebra halted at 373,972 for 3.5 days because the
/// one rejected body of that set lived only in memory). Local data, not consensus.
pub const SET_KEEP_EPOCHS: u64 = 2_880;
fn set_key(t: u64) -> String { format!("setcert_set:{t:012}") }
fn idx_key(h: &str) -> String { format!("setcert_bidx:{h}") }

fn keep_set(chain: &Chain, t: u64, set: &[(LedgerEntry, Option<String>)]) {
    let rows: Vec<serde_json::Value> = set.iter().map(|(e, s)| serde_json::json!({ "entry": e, "sig": s })).collect();
    let _ = chain.store.state_set(&set_key(t), &serde_json::to_vec(&rows).unwrap_or_default());
    for (e, _) in set { let _ = chain.store.state_set(&idx_key(&e.hash()), t.to_string().as_bytes()); }
    if t > SET_KEEP_EPOCHS {
        let old = t - SET_KEEP_EPOCHS;
        for r in kept_set(chain, old).unwrap_or_default() {
            if let Ok(e) = serde_json::from_value::<LedgerEntry>(r["entry"].clone()) {
                let k = idx_key(&e.hash());
                if read_u64(chain, &k) == Some(old) { let _ = chain.store.state_delete(&k); }
            }
        }
        let _ = chain.store.state_delete(&set_key(old));
    }
}

/// The kept certified set of epoch `t` (rows {entry, sig}), applied and rejected bodies.
pub fn kept_set(chain: &Chain, t: u64) -> Option<Vec<serde_json::Value>> {
    chain.store.state_get(&set_key(t)).and_then(|b| serde_json::from_slice(&b).ok())
}

fn kept_body(chain: &Chain, hash: &str) -> Option<(LedgerEntry, Option<String>)> {
    let t = read_u64(chain, &idx_key(hash))?;
    kept_set(chain, t)?.into_iter().find_map(|r| {
        let e = serde_json::from_value::<LedgerEntry>(r["entry"].clone()).ok()?;
        (e.hash() == hash).then(|| (e, r["sig"].as_str().map(str::to_owned)))
    })
}

/// A certified body by hash from the kept certified sets (applied or rejected).
pub fn certified_body(chain: &Chain, hash: &str) -> Option<serde_json::Value> {
    kept_body(chain, hash).map(|(e, s)| serde_json::json!({ "entry": e, "sig": s }))
}

/// Bodies this node can serve for `hashes`: the pool, the last certified sets in memory, the
/// kept certified sets (keep window), then recorded sets back to the keep window.
pub fn serve_bodies(chain: &Chain, hashes: &[String], tip: u64) -> Vec<serde_json::Value> {
    let want: std::collections::BTreeSet<&String> = hashes.iter().collect();
    let mut out = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for h in &want {
        if let Some((e, s)) = chain.pool_body(h) { seen.insert((*h).clone()); out.push(serde_json::json!({ "entry": e, "sig": s })); }
    }
    for set in DECIDED.lock().unwrap().values() {
        for (e, s) in set {
            if want.contains(&e.hash()) && seen.insert(e.hash()) { out.push(serde_json::json!({ "entry": e, "sig": s })); }
        }
    }
    for h in &want {
        if seen.contains(*h) { continue; }
        if let Some(r) = certified_body(chain, h) { seen.insert((*h).clone()); out.push(r); }
    }
    // Sets applied before the persisted index existed: scan recorded sets back over the whole
    // keep window, newest first, in chunks (rare: only for bodies nobody else holds).
    let mut hi = tip;
    let floor = tip.saturating_sub(epoch_sync::KEEP_EPOCHS);
    while seen.len() < want.len() && hi > floor {
        let lo = hi.saturating_sub(256).max(floor);
        let v = epoch_sync::serve(chain, lo, hi);
        for ep in v["epochs"].as_array().into_iter().flatten() {
            for r in ep["entries"].as_array().into_iter().flatten() {
                if let Ok(e) = serde_json::from_value::<LedgerEntry>(r["entry"].clone()) {
                    if want.contains(&e.hash()) && seen.insert(e.hash()) { out.push(r.clone()); }
                }
            }
        }
        if lo == floor { break; }
        hi = lo.saturating_sub(1);
    }
    for h in hashes {
        if seen.contains(h) { continue; }
        if let Some((e, s)) = kept_body(chain, h) { seen.insert(h.clone()); out.push(serde_json::json!({ "entry": e, "sig": s })); }
    }
    out.truncate(hashes.len());
    out
}

/// Apply the final cert of `applied_upto + 1`. Err(missing hashes) if any body is absent.
pub fn apply_final(chain: &Chain, cert: &Cert) -> Result<usize, Vec<String>> {
    let t = cert.epoch;
    assert_eq!(t, applied_upto(chain) + 1, "certified sets apply strictly in order");
    let mut set = Vec::with_capacity(cert.content.hashes.len());
    let mut missing = Vec::new();
    // A quorum unavailability certificate for exactly this set: those bodies are left out
    // everywhere (even where present), recorded as rejected, so every node applies the same.
    let un: std::collections::BTreeSet<String> = unavail_for(chain, t)
        .filter(|u| unavail_applies(chain, u, &cert.content.hash()))
        .map(|u| u.hashes.into_iter().collect()).unwrap_or_default();
    for h in &cert.content.hashes {
        if un.contains(h) { continue; }
        match body(chain, h) { Some(x) => set.push(x), None => missing.push(h.clone()) }
    }
    if !missing.is_empty() { return Err(missing); }
    // Out of the pool: they are decided now (applied or recorded as failed below).
    {
        // Also drop what can never be applied after t (dated more than the stale window
        // before it): the pool stays bounded by the window, not by the backlog.
        let w = crate::tx::STALE_WINDOW;
        let mut stale = Vec::new();
        let mut pool = chain.pending.lock();
        pool.retain(|(e, _)| {
            if e.epoch().saturating_add(w) < t { stale.push(e.hash()); return false; }
            cert.content.hashes.binary_search(&e.hash()).is_err()
        });
        drop(pool);
        chain.pool_forget(&stale);
    }
    chain.pool_forget(&cert.content.hashes);
    {
        let mut f = FETCHED.lock().unwrap();
        for h in &cert.content.hashes { f.remove(h); }
    }
    let _ = crate::identity_nft::migrate_reserved(chain, t);
    set.sort_by_key(|(e, _)| e.hash());
    keep_decided(t, &set);
    keep_set(chain, t, &set);
    let _ = chain.store.state_set(&format!("{CERT_PREFIX}{t:016x}"), &serde_json::to_vec(cert).unwrap_or_default());
    if t > epoch_sync::KEEP_EPOCHS { let _ = chain.store.state_delete(&format!("{CERT_PREFIX}{:016x}", t - epoch_sync::KEEP_EPOCHS)); }
    let applied = epoch_sync::apply_set(chain, t, set, Some(t));
    for h in &un { chain.record_entry_result(h, t, Some("unavailable: no node held this certified body (quorum unavailability certificate)".into())); }
    UNAVAIL.lock().unwrap().remove(&t);
    for h in &cert.content.hashes { let _ = chain.store.state_delete(&format!("{VB_PREFIX}{h}")); }
    epoch_sync::record(chain, t, &applied);
    epoch_sync::epoch_tick(chain, t, applied.iter().map(|(x, _)| hone_types::entry_weight(x)).sum());
    // d schedule: collect reports; step at period boundaries, effective D_DELAY later.
    let mut reports: Vec<u64> = chain.store.state_get(REPORTS_KEY)
        .and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
    reports.extend(cert.content.reports.iter().map(|(_, r)| *r));
    if t % setcert::D_PERIOD == 0 {
        let next = setcert::next_d(d(chain), &reports);
        let _ = chain.store.state_set(&format!("setcert_d_next:{}", t + setcert::D_DELAY), next.to_string().as_bytes());
        reports.clear();
    }
    let _ = chain.store.state_set(REPORTS_KEY, &serde_json::to_vec(&reports).unwrap_or_default());
    if let Some(n) = read_u64(chain, &format!("setcert_d_next:{t}")) {
        let _ = chain.store.state_set(D_KEY, n.to_string().as_bytes());
        let _ = chain.store.state_delete(&format!("setcert_d_next:{t}"));
    }
    track_voters(chain, t, cert.content.voted.as_deref().unwrap_or(&[]));
    let mut f = serde_json::json!({ "round": cert.round, "prev": cert.prev, "content_hash": cert.content.hash(), "n": cert.content.hashes.len() });
    if let Some(p) = cert.prev_round { f["prev_round"] = p.into(); }
    // Who voted for epoch t - VOTE_LAG, the same on every node (names only).
    if let Some(v) = &cert.content.voted { f["voted"] = v.clone().into(); }
    let _ = chain.store.state_set(&format!("setcert_final:{t}"), &serde_json::to_vec(&f).unwrap_or_default());
    let _ = chain.store.state_set(APPLIED_KEY, t.to_string().as_bytes());
    info!("[setcert] epoch {} applied {}/{} certified entries (round {})", t, applied.len(), cert.content.hashes.len(), cert.round);
    Ok(applied.len())
}

/// Local p99 first-seen lag (epochs) over the last entries this node admitted. Not
/// consensus: it is only this voter's report; the certified median decides d.
static LAGS: Mutex<Vec<u64>> = Mutex::new(Vec::new());
pub fn note_seen(entry_epoch: u64, now_epoch: u64) {
    // Only live propagation counts: an entry first seen more than 2 * D_MAX epochs after its
    // date is backlog (a pool restored after a restart, a catch-up), not gossip lag.
    if now_epoch.saturating_sub(entry_epoch) > 2 * setcert::D_MAX { return; }
    let mut l = LAGS.lock().unwrap();
    l.push(now_epoch.saturating_sub(entry_epoch));
    if l.len() > 2_000 { let n = l.len() - 2_000; l.drain(..n); }
}
pub fn d_report() -> u64 {
    let mut l = LAGS.lock().unwrap().clone();
    if l.is_empty() { return setcert::D_START; }
    l.sort_unstable();
    let p99 = l[((l.len() as f64) * 0.99).ceil() as usize - 1];
    (p99 + 1).clamp(setcert::D_MIN, setcert::D_MAX)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::setcert::{Engine, Prop, Vote};
    use ed25519_dalek::{Signer, SigningKey};
    use sha2::Digest;

    const D_TEST: u64 = 3;
    struct Rng(u64);
    impl Rng { fn next(&mut self) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 } }

    fn chain(l: &str) -> (Chain, tempfile::TempDir) {
        let d = tempfile::tempdir().unwrap();
        (Chain::new(crate::store::Store::open(d.path()).unwrap(), format!("n-{l}"), "hone-test".into()), d)
    }
    fn setup(c: &Chain, sk: &SigningKey, who: &str) {
        c.apply_entry(&LedgerEntry::AccountCreate { account: who.into(),
            keys: [("posting".to_string(), hex::encode(sk.verifying_key().to_bytes()))].into_iter().collect(),
            chain_proofs: vec![], epoch: 0, funded_by: None, machine_fingerprint: None }).unwrap();
        c.apply_entry(&LedgerEntry::GenesisAlloc { account: who.into(), amount: 1_000_000_000_000_000,
            token: hone_types::NATIVE_TOKEN.into() }).unwrap();
    }
    fn xfer(sk: &SigningKey, from: &str, to: &str, nonce: u64, epoch: u64, amt: u64) -> (LedgerEntry, Option<String>) {
        let e = LedgerEntry::Transfer { from: from.into(), to: to.into(), amount: amt,
            token: hone_types::NATIVE_TOKEN.into(), memo: None, nonce, epoch, signed_by: from.into(), twofactor: None };
        let m = crate::tx::canonical_signing_message(&e, "hone-test").unwrap();
        (e, Some(hex::encode(sk.sign(m.as_bytes()).to_bytes())))
    }
    fn signer(me: &str) -> impl Fn(&str) -> String + '_ { move |m: &str| format!("{me}|{}", hex::encode(sha2::Sha256::digest(m.as_bytes()))) }
    fn verify(v: &str, _e: u64, m: &str, s: &str) -> bool { s == format!("{v}|{}", hex::encode(sha2::Sha256::digest(m.as_bytes()))) }

    #[derive(Clone)]
    enum Msg { P(Prop), V(Vote), C(Cert), E(LedgerEntry, Option<String>) }

    /// The drift this removes: three nodes hear the same signed transfers in different
    /// orders and at different times (some only epochs later, some never directly), two of
    /// them are voters, one only observes. Every node must end every applied epoch with the
    /// identical state root, and every transfer must be applied exactly once.
    #[test]
    fn nodes_with_different_gossip_timing_end_identical() {
        let act = 500u64;
        TEST_EPOCH.with(|c| c.set(Some(act)));
        let sk_a = SigningKey::from_bytes(&[0x51; 32]);
        let sk_b = SigningKey::from_bytes(&[0x52; 32]);
        let voters = vec!["natoshisakamoto".to_string(), "shindevlin".to_string()];
        for seed in [3u64, 17, 2026] {
            let mut rng = Rng(seed);
            let nodes: Vec<(Chain, tempfile::TempDir)> = (0..3).map(|i| chain(&format!("{seed}-{i}"))).collect();
            for (c, _) in &nodes { setup(c, &sk_a, "alice"); setup(c, &sk_b, "bob"); }
            let mut eng: Vec<Engine> = (0..3).map(|_| Engine::new("hone-test", act, voters.clone())).collect();
            // 40 transfers alternating senders, dated over 20 epochs; nonces in order per sender.
            let mut txs = Vec::new();
            let (mut na, mut nb) = (0u64, 0u64);
            for i in 0..40u64 {
                let ep = act + i / 2;
                if i % 2 == 0 { na += 1; txs.push((ep, xfer(&sk_a, "alice", "bob", na, ep, 1_000 + i))); }
                else { nb += 1; txs.push((ep, xfer(&sk_b, "bob", "carol", nb, ep, 2_000 + i))); }
            }
            let mut q: Vec<(u64, usize, Msg)> = Vec::new();
            for (ep, (e, s)) in &txs {
                for to in 0..3 {
                    // each node hears it 0..4 epochs after its date, at a random second
                    let at = (ep - act) * 30_000 + (rng.next() % 4) * 30_000 + rng.next() % 30_000;
                    if to == 2 && rng.next() % 3 == 0 { continue; } // the observer misses some entirely
                    q.push((at, to, Msg::E(e.clone(), s.clone())));
                }
            }
            let total_s = 60 * 30;
            let mut roots: Vec<BTreeMap<u64, String>> = vec![BTreeMap::new(); 3];
            for sec in 0..total_s {
                let t = sec * 1_000;
                let epoch = act + sec / 30;
                let mut due: Vec<(u64, usize, Msg)> = Vec::new();
                let mut rest = Vec::new();
                for x in q.drain(..) { if x.0 <= t { due.push(x) } else { rest.push(x) } }
                q = rest;
                while !due.is_empty() {
                    let k = (rng.next() as usize) % due.len();
                    let (_, to, m) = due.swap_remove(k);
                    let c = &nodes[to].0;
                    match m {
                        Msg::E(e, s) => { if !applied_hash(c, &e) { c.push_pending(e, s); } }
                        Msg::P(p) => { eng[to].on_prop(p, t, &verify); }
                        Msg::V(v) => if let Some(cert) = eng[to].on_vote(v, &verify) {
                            for j in 0..3 { if j != to { q.push((t + rng.next() % 3_000, j, Msg::C(cert.clone()))); } }
                        },
                        Msg::C(cert) => { eng[to].on_cert(cert, &verify); }
                    }
                }
                if sec % 30 == 5 {
                    for (i, v) in voters.iter().enumerate() {
                        let s = signer(v);
                        let hs = due_hashes(&nodes[i].0, epoch);
                        if let Some(p) = eng[i].propose(v, epoch, hs, 3, t, &s) {
                            for j in 0..3 { if j != i { q.push((t + rng.next() % 4_000, j, Msg::P(p.clone()))); } }
                        }
                    }
                }
                for (i, v) in voters.iter().enumerate() {
                    for e in act..=epoch {
                        let s = signer(v);
                        if let Some(vote) = eng[i].maybe_vote(v, e, t, &s) {
                            for j in 0..3 { if j != i { q.push((t + rng.next() % 3_000, j, Msg::V(vote.clone()))); } }
                        }
                    }
                }
                for i in 0..3 {
                    eng[i].finalize();
                    loop {
                        let next = applied_upto(&nodes[i].0) + 1;
                        let Some(cert) = eng[i].final_cert(next).cloned() else { break };
                        match apply_final(&nodes[i].0, &cert) {
                            Ok(_) => { roots[i].insert(next, nodes[i].0.store.balance_merkle_root()); }
                            Err(missing) => {
                                // fetch by hash from a peer that has them (gossip "ents")
                                let mut got = false;
                                for j in 0..3 { if j == i { continue; }
                                    for r in serve_bodies(&nodes[j].0, &missing, epoch) {
                                        if let Ok(e) = serde_json::from_value::<LedgerEntry>(r["entry"].clone()) {
                                            offer_body(e, r["sig"].as_str().map(str::to_owned)); got = true;
                                        }
                                    }
                                }
                                if !got { break; }
                            }
                        }
                    }
                }
            }
            let common = roots.iter().map(|r| r.len()).min().unwrap();
            assert!(common >= 25, "seed {seed}: liveness, only {common} epochs applied");
            for i in 1..3 {
                for (e, r) in roots[0].iter().take(common) { assert_eq!(roots[i].get(e), Some(r), "seed {seed} node {i} epoch {e}"); }
            }
            // every transfer applied exactly once on every node that got that far
            let last = *roots[0].keys().nth(common - 1).unwrap();
            if last >= act + 26 {
                for (c, _) in &nodes {
                    let bal = |a: &str| c.store.get_balance(a, hone_types::NATIVE_TOKEN);
                    assert_eq!(bal("carol"), (0..40u64).filter(|i| i % 2 == 1).map(|i| 2_000 + i).sum::<u64>());
                }
            }
        }
        TEST_EPOCH.with(|c| c.set(None));
    }

    /// Incident 2026-11-11..15: a certified set whose only entry is rejected everywhere.
    /// A node that applies it keeps the rejected body in state (not only in the 128-epoch
    /// memory), serves it after its memory is gone, and prunes it after SET_KEEP_EPOCHS.
    #[test]
    fn rejected_certified_body_is_kept_and_served_after_memory_is_gone() {
        let act = 500u64;
        TEST_EPOCH.with(|c| c.set(Some(act)));
        let sk = SigningKey::from_bytes(&[0x71; 32]);
        let (c, _d) = chain("keep");
        setup(&c, &sk, "alice");
        // More than alice holds: certified (voters only order hashes) but rejected on apply.
        let (e, sig) = xfer(&sk, "alice", "bob", 1, act, u64::MAX);
        let h = e.hash();
        c.push_pending(e.clone(), sig);
        let cert = Cert { epoch: act, round: 0, prev: String::new(),
            content: crate::setcert::Content { hashes: vec![h.clone()], reports: vec![], voted: None }, votes: BTreeMap::new(), prev_round: None };
        assert_eq!(apply_final(&c, &cert), Ok(0), "rejected on apply");
        DECIDED.lock().unwrap().clear();                      // memory gone (restart / >128 epochs)
        let got = serve_bodies(&c, &[h.clone()], act + 5_000);
        assert_eq!(got.len(), 1, "served from the kept set");
        assert_eq!(serde_json::from_value::<LedgerEntry>(got[0]["entry"].clone()).unwrap().hash(), h);
        assert!(kept_set(&c, act).is_some());
        // pruned once SET_KEEP_EPOCHS later sets are kept
        keep_set(&c, act + SET_KEEP_EPOCHS, &[]);
        assert!(kept_set(&c, act).is_none());
        assert!(serve_bodies(&c, &[h], act + 5_000).is_empty());
        TEST_EPOCH.with(|c| c.set(None));
    }

    /// Incident 2026-11-11 replay at scale. Three clock voters; two funded senders submit one
    /// transfer each per epoch for 760 epochs (nonces in order). From act+15 every voter is cut
    /// off from every other for 730 epochs: all PROPs, votes, certs and entry gossip are lost,
    /// and each transfer reaches only the node it was submitted to. Then the network heals and
    /// the voters catch up with voter_step (re-proposals, no look-back limit, re-broadcast).
    /// Mid catch-up one voter restarts: a fresh engine resumed from chain state, its persisted
    /// own PROPs/votes restored, its pool reloaded from disk. Required: every node applies every
    /// epoch with identical balance roots per epoch, and every transfer exactly once.
    #[test]
    fn total_partition_730_epoch_backlog_catch_up_and_restart() {
        let act = 500u64;
        TEST_EPOCH.with(|c| c.set(Some(act)));
        let d = D_TEST;
        let voters = vec!["josh".to_string(), "natoshisakamoto".to_string(), "shindevlin".to_string()];
        let sk_a = SigningKey::from_bytes(&[0x61; 32]);
        let sk_b = SigningKey::from_bytes(&[0x62; 32]);
        let dirs: Vec<tempfile::TempDir> = (0..3).map(|_| tempfile::tempdir().unwrap()).collect();
        let stores: Vec<crate::store::Store> = dirs.iter().map(|d| crate::store::Store::open(d.path()).unwrap()).collect();
        let mut nodes: Vec<Chain> = stores.iter().enumerate().map(|(i, st)| Chain::new(st.clone(), format!("cu-{i}"), "hone-test".into())).collect();
        for c in &nodes { setup(c, &sk_a, "alice"); setup(c, &sk_b, "bob"); }
        let mut eng: Vec<Engine> = (0..3).map(|_| Engine::new("hone-test", act, voters.clone())).collect();
        let n_ep = 760u64;
        let (part_from, part_to) = (act + 15, act + 15 + 730);
        let mut rng = Rng(2026_1111);
        let mut q: Vec<(u64, usize, Msg)> = Vec::new();
        let mut txs = Vec::new();
        for i in 0..n_ep {
            let ep = act + i;
            let a = xfer(&sk_a, "alice", "carol", i + 1, ep, 10_000 + i);
            let b = xfer(&sk_b, "bob", "carol", i + 1, ep, 20_000 + i);
            for (k, x) in [a, b].into_iter().enumerate() {
                let at = (ep - act) * 30_000 + rng.next() % 20_000;
                if ep >= part_from && ep < part_to { q.push((at, (i as usize + k) % 3, Msg::E(x.0.clone(), x.1.clone()))); }
                else { for to in 0..3 { q.push((at + rng.next() % 5_000, to, Msg::E(x.0.clone(), x.1.clone()))); } }
                txs.push((ep, x.0.hash()));
            }
        }
        let part = |t_ms: u64| { let e = act + t_ms / 30_000; e >= part_from && e < part_to };
        let mut roots: Vec<BTreeMap<u64, String>> = vec![BTreeMap::new(); 3];
        let mut restarted = false;
        let mut stalled_seen = false;
        let total_s = (n_ep + 160) * 30;
        for sec in 0..total_s {
            let t = sec * 1_000;
            let epoch = act + sec / 30;
            let cut = part(t);
            let mut due: Vec<(u64, usize, Msg)> = Vec::new();
            let mut rest = Vec::new();
            for x in q.drain(..) { if x.0 <= t { due.push(x) } else { rest.push(x) } }
            q = rest;
            while !due.is_empty() {
                let k = (rng.next() as usize) % due.len();
                let (_, to, m) = due.swap_remove(k);
                let c = &nodes[to];
                match m {
                    Msg::E(e, s) => { if !applied_hash(c, &e) { c.push_pending(e, s); } }
                    Msg::P(p) => { eng[to].on_prop(p, t, &verify); }
                    Msg::V(v) => { let _ = eng[to].on_vote(v, &verify); }
                    Msg::C(cert) => { eng[to].on_cert(cert, &verify); }
                }
            }
            // Data availability: bodies a voter lacks to vote are fetched from the peers, as the
            // driver does (request_hashes). Only the ones served here are taken off the list.
            if !cut && sec % 3 == 0 {
                let want = da_due(t);
                if !want.is_empty() {
                    for j in 0..3 {
                        for r in serve_bodies(&nodes[j], &want, epoch) {
                            if let Ok(e) = serde_json::from_value::<LedgerEntry>(r["entry"].clone()) {
                                offer_body(e, r["sig"].as_str().map(str::to_owned));
                            }
                        }
                    }
                }
            }
            // Gossip helper: everything between nodes is lost while partitioned.
            let mut send = |q: &mut Vec<(u64, usize, Msg)>, from: usize, m: Msg, rng: &mut Rng| {
                if cut { return; }
                for j in 0..3 { if j != from { q.push((t + 200 + rng.next() % 3_000, j, m.clone())); } }
            };
            for (i, v) in voters.iter().enumerate() {
                let s = signer(v);
                if sec % 30 == 5 {
                    let hs = due_hashes(&nodes[i], epoch);
                    if let Some(p) = eng[i].propose(v, epoch, hs, d, t, &s) { send(&mut q, i, Msg::P(p), &mut rng); }
                }
                let (new, rb) = voter_step(&mut eng[i], &nodes[i], v, epoch, t, d, sec % 10 == 0, &s);
                for o in new.into_iter().chain(rb) {
                    let m = match o { Out::P(p) => Msg::P(p), Out::V(v) => Msg::V(v), Out::C(c) => Msg::C(c) };
                    send(&mut q, i, m, &mut rng);
                }
            }
            for i in 0..3 {
                eng[i].finalize();
                // A node behind its peers asks for final certs (the "certs" request, answered
                // from the peers' engines), as the driver does when next + 3 < tip.
                if !cut && sec % 10 == 0 {
                    let next = applied_upto(&nodes[i]) + 1;
                    if eng[i].final_cert(next).is_none() && next + 3 < epoch {
                        for j in 0..3 { if j == i { continue; }
                            for e in next..next + 32 {
                                if let Some(c) = eng[j].final_cert(e).cloned() { q.push((t + 500, i, Msg::C(c))); }
                            }
                        }
                    }
                }
                loop {
                    let next = applied_upto(&nodes[i]) + 1;
                    let Some(cert) = eng[i].final_cert(next).cloned() else { break };
                    match apply_final(&nodes[i], &cert) {
                        Ok(_) => {
                            roots[i].insert(next, nodes[i].store.balance_merkle_root());
                            // Every entry of this epoch's record is dated exactly next - d.
                            let rec = epoch_sync::serve(&nodes[i], next, next);
                            for r in rec["epochs"][0]["entries"].as_array().into_iter().flatten() {
                                let e: LedgerEntry = serde_json::from_value(r["entry"].clone()).unwrap();
                                assert!(e.epoch() + d <= next && next <= e.epoch() + crate::tx::STALE_WINDOW,
                                    "node {i}: entry dated {} applied at {next}", e.epoch());
                            }
                        }
                        Err(missing) => {
                            if cut { break; }
                            let mut got = false;
                            for j in 0..3 { if j == i { continue; }
                                for r in serve_bodies(&nodes[j], &missing, epoch) {
                                    if let Ok(e) = serde_json::from_value::<LedgerEntry>(r["entry"].clone()) {
                                        offer_body(e, r["sig"].as_str().map(str::to_owned)); got = true;
                                    }
                                }
                            }
                            if !got { break; }
                        }
                    }
                }
            }
            if cut && epoch == part_to - 1 && sec % 30 == 29 {
                for c in &nodes { assert!(applied_upto(c) < part_from, "nothing certifies while every voter is cut off"); }
                stalled_seen = true;
            }
            // Restart voter 1 mid catch-up.
            if !restarted && !cut && applied_upto(&nodes[1]) >= part_from + 300 {
                restarted = true;
                let me = &voters[1];
                let lf = eng[1].last_final().unwrap();
                let (props, votes) = eng[1].own_since(me, lf + 1);
                let floor = eng[1].max_voted().unwrap_or(0);
                nodes[1] = Chain::new(stores[1].clone(), "cu-1".into(), "hone-test".into());
                let (np, _) = nodes[1].restore_pools();
                let mut e = Engine::new("hone-test", act, voters.clone());
                let up = applied_upto(&nodes[1]);
                let f: serde_json::Value = serde_json::from_slice(&nodes[1].store.state_get(&format!("setcert_final:{up}")).unwrap()).unwrap();
                e.resume(up, setcert::digest("hone-test", up, f["round"].as_u64().unwrap() as u32,
                    f["content_hash"].as_str().unwrap(), f["prev"].as_str().unwrap()));
                e.set_vote_floor(floor);
                e.restore_own(props, votes);
                eng[1] = e;
                q.retain(|(_, to, _)| *to != 1); // in-flight messages to it are lost
                let _ = np;
            }
        }
        assert!(stalled_seen && restarted, "scenario ran: partition {stalled_seen}, restart {restarted}");
        let last = act + n_ep - 1 + d;
        for (i, c) in nodes.iter().enumerate() {
            assert!(applied_upto(c) >= last, "node {i}: applied only to {} of {last}", applied_upto(c));
        }
        for i in 1..3 {
            for (e, r) in roots[0].range(..=last) { if let Some(x) = roots[i].get(e) { assert_eq!(x, r, "node {i} epoch {e}"); } }
        }
        // Every voter PROPosed in time during the partition (each naming what reached it); those
        // own PROPs are re-sent after the heal and the others' bodies are fetched for the DA
        // rule, so every transfer is still applied exactly once, at its own epoch + d. (Catch-up
        // rule 4 closes empty only epochs a voter never PROPosed for in time.)
        let want: u64 = (0..n_ep).map(|i| 10_000 + i + 20_000 + i).sum();
        for (i, c) in nodes.iter().enumerate() {
            assert_eq!(c.store.get_balance("carol", hone_types::NATIVE_TOKEN), want, "node {i}: every transfer applied once");
            for (ep, h) in &txs {
                let st = c.entry_status(h);
                assert_eq!(st["status"], "committed", "node {i}: {h} ({ep}) {st}");
                // The in-memory result map does not survive the restart (node 1): there the
                // per-epoch record check above (every applied entry dated next - d) covers it.
                if let Some(at) = st["epoch"].as_u64() { assert_eq!(at, ep + d, "node {i}: applied at its own epoch"); }
            }
            assert_eq!(epoch_sync::last_committed(c), applied_upto(c), "records follow in order");
        }
        TEST_EPOCH.with(|c| c.set(None));
    }

    /// grouchly/nebra 2026-11-11: a lagging node needs a body certified far behind every
    /// peer's tip (not in any pool, out of the in-memory 128 sets and the 64-epoch recorded
    /// window). Both an applied and a rejected body must still be servable from the peer.
    #[test]
    fn a_body_certified_far_behind_the_tip_is_still_served() {
        let act = 7_000u64;
        TEST_EPOCH.with(|c| c.set(Some(act)));
        let sk = SigningKey::from_bytes(&[0x71; 32]);
        let (c, _d) = chain("deep");
        setup(&c, &sk, "dora");
        let (good, gs) = xfer(&sk, "dora", "eve", 1, act, 5);
        let (bad, bs) = xfer(&sk, "dora", "eve", 9, act, 6); // nonce gap: certified, rejected
        let mut hs = vec![good.hash(), bad.hash()]; hs.sort();
        offer_body(good.clone(), gs); offer_body(bad.clone(), bs);
        let mut prev = setcert::genesis_prev(act);
        for t in act..act + 400 {
            let content = setcert::Content { hashes: if t == act + 3 { hs.clone() } else { vec![] }, reports: vec![], voted: None };
            let cert = Cert { epoch: t, round: 0, prev: prev.clone(), content, votes: Default::default(), prev_round: None };
            prev = cert.digest("hone-test");
            assert!(apply_final(&c, &cert).is_ok(), "epoch {t}");
        }
        let tip = act + 400;
        let served = serve_bodies(&c, &[good.hash(), bad.hash()], tip);
        let got: Vec<String> = served.iter().filter_map(|r| serde_json::from_value::<LedgerEntry>(r["entry"].clone()).ok()).map(|e| e.hash()).collect();
        assert!(got.contains(&good.hash()), "applied body 397 epochs behind the tip");
        assert!(got.contains(&bad.hash()), "rejected body 397 epochs behind the tip");
        TEST_EPOCH.with(|c| c.set(None));
    }

    /// Offline inventory of a node's pending pool from a COPY of its state store (never a live
    /// node): HONE_INV_DB=<copy of state dir> cargo test inventory_pool -- --ignored --nocapture
    #[test]
    #[ignore]
    fn inventory_pool_from_store_copy() {
        let p = std::env::var("HONE_INV_DB").expect("HONE_INV_DB");
        let st = crate::store::Store::open(std::path::Path::new(&p)).unwrap();
        let mut rows: Vec<serde_json::Value> = st.state_get("pending_pool")
            .and_then(|b| serde_json::from_slice::<Vec<serde_json::Value>>(&b).ok()).unwrap_or_default();
        st.for_each_meta_prefix("pending_pool:e:", |_, v| { if let Ok(r) = serde_json::from_slice(v) { rows.push(r); } });
        for r in rows {
            let Ok(e) = serde_json::from_value::<LedgerEntry>(r["entry"].clone()) else { continue };
            let j = serde_json::to_value(&e).unwrap();
            let who = ["signed_by", "from", "owner", "node", "reporter", "account"].iter()
                .find_map(|k| j[*k].as_str().map(str::to_owned)).unwrap_or_default();
            println!("INV {}", serde_json::json!({ "hash": e.hash(), "type": j["type"], "epoch": e.epoch(), "who": who,
                "system": crate::tx::is_system_entry(&e) }));
        }
    }

    /// 2026-11-11: restored backlog entries inflated every voter's lag report to 10, d ratcheted
    /// to 10 and every user entry was certified 10 epochs late and rejected as stale. Now:
    /// backlog first-sightings are not lag, d_report and d never exceed D_MAX (< STALE_WINDOW),
    /// and a stored d of 10 is capped at once.
    #[test]
    fn d_never_leaves_the_stale_window() {
        for _ in 0..3_000 { note_seen(100, 1_500); } // a restored pool: 1,400 epochs "late"
        assert!(d_report() <= setcert::D_MAX && d_report() <= 3, "backlog is not gossip lag: {}", d_report());
        for _ in 0..3_000 { note_seen(1_000, 1_007); } // genuinely slow gossip
        assert_eq!(d_report(), setcert::D_MAX);
        let (c, _d) = chain("dcap");
        c.store.state_set(D_KEY, b"10").unwrap();
        assert_eq!(d(&c), setcert::D_MAX);
        assert!(setcert::D_MAX < crate::tx::STALE_WINDOW);
        let mut cur = setcert::D_START;
        for _ in 0..50 { cur = setcert::next_d(cur, &[10, 10, 10]); }
        assert_eq!(cur, setcert::D_MAX, "reports of 10 still end at D_MAX");
    }

    fn applied_hash(c: &Chain, e: &LedgerEntry) -> bool {
        let v = epoch_sync::serve(c, applied_upto(c).saturating_sub(64), applied_upto(c));
        v["epochs"].as_array().into_iter().flatten().flat_map(|x| x["entries"].as_array().cloned().unwrap_or_default())
            .any(|r| r["entry"] == serde_json::to_value(e).unwrap())
    }

    #[test]
    fn a_rejected_certified_entry_can_still_be_served() {
        let act = 60u64;
        TEST_EPOCH.with(|c| c.set(Some(act)));
        let sk = SigningKey::from_bytes(&[0x54; 32]);
        let (c, _d) = chain("rej");
        setup(&c, &sk, "carol");
        // Bad nonce: certified, then rejected at apply on every node.
        let (e, s) = xfer(&sk, "carol", "dave", 7, act, 5);
        let cert = Cert { epoch: act, round: 0, prev: setcert::genesis_prev(act),
            content: setcert::Content { hashes: vec![e.hash()], reports: vec![], voted: None }, votes: Default::default(), prev_round: None };
        offer_body(e.clone(), s);
        assert_eq!(apply_final(&c, &cert), Ok(0), "rejected at apply");
        assert!(c.pool_body(&e.hash()).is_none(), "gone from the pool");
        assert!(!FETCHED.lock().unwrap().contains_key(&e.hash()), "and from the fetch cache");
        assert!(body(&c, &e.hash()).is_some(), "still held from the kept certified set");
        let served = serve_bodies(&c, &[e.hash()], act);
        assert_eq!(served.len(), 1, "a peer missing it can still fetch it");
        TEST_EPOCH.with(|c| c.set(None));
    }

    #[test]
    fn stuck_epochs_relay_every_prop_held_not_only_our_own() {
        let act = 70u64;
        TEST_EPOCH.with(|c| c.set(Some(act)));
        let (c, _d) = chain("relay");
        let mut eng = Engine::new("hone-test", act, vec!["v1".into(), "v2".into(), "v3".into()]);
        let mut p = Prop { epoch: act, voter: "v3".into(), hashes: vec![], d_report: 4, sig: String::new(), votes: None };
        p.sig = signer("v3")(&setcert::prop_message("hone-test", &p));
        assert!(eng.on_prop(p, 0, &verify));
        let (_, rb) = voter_step(&mut eng, &c, "v1", act + 5, 100_000, 2, true, &signer("v1"));
        assert!(rb.iter().any(|o| matches!(o, Out::P(p) if p.voter == "v3" && p.epoch == act)), "v3's PROP is relayed");
        TEST_EPOCH.with(|c| c.set(None));
    }

    #[test]
    fn a_voter_never_votes_for_a_body_it_does_not_hold() {
        let act = 70u64;
        TEST_EPOCH.with(|c| c.set(Some(act)));
        let sk = SigningKey::from_bytes(&[0x61; 32]);
        let (c, _d) = chain("da");
        setup(&c, &sk, "alice");
        let (e, s) = xfer(&sk, "alice", "bob", 1, act, 5);
        let mut eng = Engine::new("hone-test", act, vec!["v1".into(), "v2".into()]);
        let mut p = Prop { epoch: act, voter: "v2".into(), hashes: vec![e.hash()], d_report: 2, sig: String::new(), votes: None };
        p.sig = signer("v2")(&setcert::prop_message("hone-test", &p));
        assert!(eng.on_prop(p, 0, &verify));
        let sign = signer("v1");
        let (new, _) = voter_step(&mut eng, &c, "v1", act + 2, 100_000, 2, false, &sign);
        assert!(!new.iter().any(|o| matches!(o, Out::V(_))), "no vote without the body");
        assert!(da_missing().lock().unwrap().contains(&e.hash()));
        offer_body(e.clone(), s);
        let (new, _) = voter_step(&mut eng, &c, "v1", act + 2, 200_000, 2, false, &sign);
        let v = new.iter().find_map(|o| if let Out::V(v) = o { Some(v.clone()) } else { None }).expect("votes once it holds it");
        assert!(v.content.hashes.contains(&e.hash()));
        // The voted body is kept in state: gone from memory, still there.
        FETCHED.lock().unwrap().remove(&e.hash());
        assert!(body(&c, &e.hash()).is_some());
        TEST_EPOCH.with(|c| c.set(None));
    }

    #[test]
    fn a_catchup_voter_votes_without_bodies_nobody_serves() {
        let act = 72u64;
        TEST_EPOCH.with(|c| c.set(Some(act)));
        let sk = SigningKey::from_bytes(&[0x7a; 32]);
        let (c, _d) = chain("dagive");
        setup(&c, &sk, "alice");
        // Named by a peer's PROP, held by nobody (yet).
        let (e, s) = xfer(&sk, "alice", "bob", 1, act, 5);
        let mut eng = Engine::new("hone-test", act, vec!["v1".into(), "v2".into()]);
        let mut p = Prop { epoch: act, voter: "v2".into(), hashes: vec![e.hash()], d_report: 2, sig: String::new(), votes: None };
        p.sig = signer("v2")(&setcert::prop_message("hone-test", &p));
        assert!(eng.on_prop(p, 0, &verify));
        let sign = signer("v1");
        let cur = act + 5; // a catch-up epoch
        let vote_at = |eng: &mut Engine, now: u64| voter_step(eng, &c, "v1", cur, now, 2, false, &sign).0.into_iter()
            .find_map(|o| if let Out::V(v) = o { (v.epoch == act).then_some(v) } else { None });
        assert!(vote_at(&mut eng, 100_000).is_none(), "waits for the body first");
        assert!(vote_at(&mut eng, 100_000 + DA_GIVEUP_MS - 1).is_none(), "still waiting");
        let v = vote_at(&mut eng, 100_000 + DA_GIVEUP_MS).expect("votes once the wait is over");
        assert!(!v.content.hashes.contains(&e.hash()), "without the body nobody holds");
        // A live epoch (not catch-up) never gives up.
        let mut live = Engine::new("hone-test", act, vec!["v1".into(), "v2".into()]);
        let mut q = Prop { epoch: act, voter: "v2".into(), hashes: vec![e.hash()], d_report: 2, sig: String::new(), votes: None };
        q.sig = signer("v2")(&setcert::prop_message("hone-test", &q));
        assert!(live.on_prop(q, 0, &verify));
        for now in [500_000, 500_000 + 10 * DA_GIVEUP_MS] {
            let (new, _) = voter_step(&mut live, &c, "v1", act + 2, now, 2, false, &sign);
            assert!(!new.iter().any(|o| matches!(o, Out::V(v) if v.epoch == act)));
        }
        // The skip is not sticky: once a peer serves the body, the voter re-votes with it, so
        // voters holding different subsets converge on the same content.
        offer_body(e.clone(), s);
        let v2 = vote_at(&mut eng, 100_000 + DA_GIVEUP_MS + setcert::RETRY_MS).expect("re-votes with the fetched body");
        assert!(v2.content.hashes.contains(&e.hash()));
        assert_eq!(v2.round, v.round + 1);
        TEST_EPOCH.with(|c| c.set(None));
    }

    #[test]
    fn already_certified_entries_never_go_into_a_vote() {
        let act = 74u64;
        TEST_EPOCH.with(|c| c.set(Some(act)));
        let sk = SigningKey::from_bytes(&[0x7b; 32]);
        let (c, _d) = chain("recert");
        setup(&c, &sk, "alice");
        let (e, s) = xfer(&sk, "alice", "bob", 1, act, 5);
        let cert = Cert { epoch: act, round: 0, prev: setcert::genesis_prev(act),
            content: setcert::Content { hashes: vec![e.hash()], reports: vec![], voted: None }, votes: Default::default(), prev_round: None };
        offer_body(e.clone(), s);
        assert!(apply_final(&c, &cert).is_ok());
        assert_eq!(read_u64(&c, &idx_key(&e.hash())), Some(act), "indexed as certified at act");
        // A stale pool re-proposes it for the next epoch.
        let mut eng = Engine::new("hone-test", act, vec!["v1".into(), "v2".into()]);
        eng.resume(act, cert.digest("hone-test"));
        let mut p = Prop { epoch: act + 1, voter: "v2".into(), hashes: vec![e.hash()], d_report: 2, sig: String::new(), votes: None };
        p.sig = signer("v2")(&setcert::prop_message("hone-test", &p));
        assert!(eng.on_prop(p, 0, &verify));
        let (new, _) = voter_step(&mut eng, &c, "v1", act + 3, 100_000, 2, false, &signer("v1"));
        let v = new.iter().find_map(|o| if let Out::V(v) = o { (v.epoch == act + 1).then(|| v.clone()) } else { None })
            .expect("votes at once");
        assert!(v.content.hashes.is_empty(), "the certified entry is left out");
        TEST_EPOCH.with(|c| c.set(None));
    }

    #[test]
    fn entries_too_old_to_apply_are_never_proposed() {
        let act = 80u64;
        TEST_EPOCH.with(|c| c.set(Some(act)));
        let sk = SigningKey::from_bytes(&[0x63; 32]);
        let (c, _d) = chain("stale");
        setup(&c, &sk, "alice");
        let (old, so) = xfer(&sk, "alice", "bob", 1, act - 10, 5);
        let (ok, sok) = xfer(&sk, "alice", "bob", 2, act - 3, 5);
        c.push_pending(old.clone(), so);
        c.push_pending(ok.clone(), sok);
        let due = due_hashes(&c, act);
        assert!(!due.contains(&old.hash()), "a stuck node's ancient pool is never re-proposed");
        assert!(due.contains(&ok.hash()));
        TEST_EPOCH.with(|c| c.set(None));
    }

    fn prop(v: &str, t: u64, hashes: Vec<String>) -> Prop {
        let mut p = Prop { epoch: t, voter: v.into(), hashes, d_report: 3, sig: String::new(), votes: None };
        p.sig = signer(v)(&setcert::prop_message("hone-test", &p));
        p
    }

    /// Rule 1 + the swap scenario: own PROPs restored after a state swap that name bodies the
    /// node no longer holds are dropped, and the floor keeps the node from proposing anew there.
    #[test]
    fn restored_props_naming_swapped_out_bodies_are_dropped_and_nothing_halts() {
        let act = 110u64;
        TEST_EPOCH.with(|c| c.set(Some(act)));
        let sk = SigningKey::from_bytes(&[0x65; 32]);
        let (c, _d) = chain("swap");
        setup(&c, &sk, "alice");
        let (kept, sk_) = xfer(&sk, "alice", "bob", 1, act, 5);
        let (lost, _sl) = xfer(&sk, "alice", "bob", 2, act, 5);
        c.push_pending(kept.clone(), sk_);   // persisted pool: still held after the swap
        let p_ok = prop("v1", act, vec![kept.hash()]);
        let p_bad = prop("v1", act + 1, vec![lost.hash()]); // its body was in the swapped-out state
        let (ps, vs, dropped) = restorable(&c, vec![p_ok.clone(), p_bad.clone()], vec![]);
        assert_eq!((ps.len(), vs.len(), dropped), (1, 0, 1));
        let mut eng = Engine::new("hone-test", act, vec!["v1".into(), "v2".into()]);
        eng.restore_own(ps, vs);
        eng.set_prop_floor(act + 1); // sign_guard's floor covers every restored epoch
        let sign = signer("v1");
        let (new, _) = voter_step(&mut eng, &c, "v1", act + 3, 100_000, 3, false, &sign);
        assert!(!new.iter().any(|o| matches!(o, Out::P(p) if p.epoch == act + 1)), "no new, different PROP at a restored epoch");
        assert!(eng.own_prop("v1", act + 1).is_none(), "the PROP naming a lost body is never re-sent");
        TEST_EPOCH.with(|c| c.set(None));
    }

    /// Rule 2: a node behind what is already certified PROPoses only empty sets for past
    /// epochs (no stale or unheld entries), so even with every voter behind the chain keeps
    /// finalizing (no voter waits on a PROP nobody would make).
    #[test]
    fn a_node_behind_makes_no_proposals_for_past_epochs() {
        let act = 120u64;
        TEST_EPOCH.with(|c| c.set(Some(act)));
        let sk = SigningKey::from_bytes(&[0x66; 32]);
        let (c, _d) = chain("behind");
        setup(&c, &sk, "alice");
        let (e1, s1) = xfer(&sk, "alice", "bob", 1, act, 5);
        c.push_pending(e1, s1);
        let mut eng = Engine::new("hone-test", act, vec!["v1".into(), "v2".into()]);
        eng.resume(act + 10, "d".into()); // certified up to act+10, applied only act-1
        let sign = signer("v1");
        let (new, _) = voter_step(&mut eng, &c, "v1", act + 20, 100_000, 3, false, &sign);
        let past: Vec<&Prop> = new.iter().filter_map(|o| if let Out::P(p) = o { Some(p) } else { None })
            .filter(|p| p.epoch + 3 <= act + 20).collect();
        assert!(!past.is_empty(), "behind: still PROPoses past epochs (no deadlock)");
        assert!(past.iter().all(|p| p.hashes.is_empty()), "behind: only empty PROPs for past epochs");
        TEST_EPOCH.with(|c| c.set(None));
    }

    /// Rules 3 + 4: a synced node's PROP for an open past epoch older than the stale window is
    /// empty; for a recent one it names only entries still valid at T, and keeps their bodies.
    #[test]
    fn old_open_epochs_close_empty_and_catch_up_props_name_only_valid_held_entries() {
        let act = 130u64;
        TEST_EPOCH.with(|c| c.set(Some(act)));
        let sk = SigningKey::from_bytes(&[0x67; 32]);
        let (c, _d) = chain("horizon");
        setup(&c, &sk, "alice");
        let (e1, s1) = xfer(&sk, "alice", "bob", 1, act, 5);
        c.push_pending(e1.clone(), s1);
        let mut eng = Engine::new("hone-test", act, vec!["v1".into(), "v2".into()]);
        let sign = signer("v1");
        let cur = act + 20; // synced (nothing certified yet), epochs act..act+18 open
        let (new, _) = voter_step(&mut eng, &c, "v1", cur, 100_000, 3, false, &sign);
        let props: Vec<Prop> = new.iter().filter_map(|o| if let Out::P(p) = o { Some(p.clone()) } else { None }).collect();
        assert!(!props.is_empty());
        for p in &props {
            if p.epoch + crate::tx::STALE_WINDOW < cur { assert!(p.hashes.is_empty(), "epoch {} closes empty", p.epoch); }
            for h in &p.hashes { assert!(held(&c, h)); }
        }
        TEST_EPOCH.with(|c| c.set(None));
    }

    /// Today's halt end to end (2026-11-15, epoch 384535). A stuck voter on the old rule
    /// re-proposes an ancient entry from its own pool, then loses that pool in a state swap.
    /// Old rule: the other voter votes the union anyway, a cert forms, and every node halts on
    /// a body nobody holds. New rule: the other voter refuses to vote without the body, so no
    /// cert can form on it; and a voter on the new rule never proposes the ancient entry.
    #[test]
    fn todays_halt_end_to_end_stale_reproposal_is_refused() {
        let act = 1_000u64;
        TEST_EPOCH.with(|c| c.set(Some(act)));
        let sk = SigningKey::from_bytes(&[0x64; 32]);
        let (c, _d) = chain("e2e");
        setup(&c, &sk, "alice");
        // The ancient entry, dated far before T: only in the stuck voter's pool.
        let (ancient, sa_) = xfer(&sk, "alice", "bob", 1, act - 900, 5);
        // 1) The new rule never proposes it, even when it sits in a pool.
        c.push_pending(ancient.clone(), sa_.clone());
        assert!(!due_hashes(&c, act + 2).contains(&ancient.hash()));
        c.pending.lock().clear();
        c.pool_forget(&[ancient.hash()]);
        // 2) The stuck voter (old rule) proposes it anyway; its body is gone (state swap).
        let mut eng = Engine::new("hone-test", act, vec!["v1".into(), "v2".into()]);
        let mut p = Prop { epoch: act, voter: "v2".into(), hashes: vec![ancient.hash()], d_report: 10, sig: String::new(), votes: None };
        p.sig = signer("v2")(&setcert::prop_message("hone-test", &p));
        assert!(eng.on_prop(p, 0, &verify));
        // v2 votes the union (old rule); its vote alone is not a quorum.
        let mut v2 = setcert::Vote { epoch: act, round: 0, voter: "v2".into(), prev: setcert::genesis_prev(act),
            content: setcert::Content { hashes: vec![ancient.hash()], reports: vec![("v2".into(), 10)], voted: None }, sig: String::new(), prev_round: None };
        v2.sig = signer("v2")(&v2.digest("hone-test"));
        assert!(eng.on_vote(v2, &verify).is_none());
        // 3) v1 (new rule) does not hold the body: it refuses to vote and asks for it.
        let sign = signer("v1");
        for now in [100_000u64, 200_000, 300_000] {
            let (new, _) = voter_step(&mut eng, &c, "v1", act + 2, now, 3, false, &sign);
            assert!(!new.iter().any(|o| matches!(o, Out::V(_))), "data availability: no vote without the body");
        }
        assert!(da_missing().lock().unwrap().contains(&ancient.hash()));
        // 4) So no certificate exists for T, and nothing can halt on that body.
        assert!(eng.final_cert(act).is_none());
        assert!(eng.chosen(act).is_none());
        TEST_EPOCH.with(|c| c.set(None));
    }

    /// The 384535 halt: a final cert names a body no node holds. A voter quorum signs the
    /// unavailability certificate; every node then applies the set without it, identically.
    #[test]
    fn a_quorum_unavailability_certificate_unhalts_every_node_identically() {
        let act = 90u64;
        TEST_EPOCH.with(|c| c.set(Some(act)));
        let sk = SigningKey::from_bytes(&[0x62; 32]);
        let (c1, _d1) = chain("ua1");
        let (c2, _d2) = chain("ua2");
        for c in [&c1, &c2] { setup(c, &sk, "alice"); }
        let (a, sa_) = xfer(&sk, "alice", "bob", 1, act, 5);
        let (b, _sb) = xfer(&sk, "alice", "carol", 2, act, 7); // its body is lost everywhere
        let mut hs = vec![a.hash(), b.hash()]; hs.sort();
        let cert = Cert { epoch: act, round: 0, prev: setcert::genesis_prev(act),
            content: setcert::Content { hashes: hs, reports: vec![], voted: None }, votes: Default::default(), prev_round: None };
        offer_body(a.clone(), sa_.clone());
        assert_eq!(apply_final(&c1, &cert), Err(vec![b.hash()]), "halted: a body nobody holds");
        let eng = Engine::new("hone-test", act, vec!["v1".into(), "v2".into(), "v3".into()]);
        let ch = cert.content.hash();
        let mk = |v: &str| {
            let m = setcert::unavail_message("hone-test", act, &ch, &[b.hash()]);
            setcert::Unavail { epoch: act, content_hash: ch.clone(), hashes: vec![b.hash()], sigs: [(v.to_string(), signer(v)(&m))].into() }
        };
        on_unavail(&c1, &eng, mk("v1"), &verify);
        assert!(unavail_for(&c1, act).is_none(), "one signer is not a quorum");
        let mut forged = mk("v2"); forged.sigs.insert("v2".into(), "forged".into());
        on_unavail(&c1, &eng, forged, &verify);
        assert!(unavail_for(&c1, act).is_none(), "a forged signature does not count");
        let mut other = mk("v2"); other.content_hash = "another-set".into();
        on_unavail(&c1, &eng, other, &verify);
        assert!(unavail_for(&c1, act).is_none(), "a statement about another set does not count");
        on_unavail(&c1, &eng, mk("v2"), &verify);
        let u = unavail_for(&c1, act).expect("quorum of 3 voters: 2");
        // The certificate reaches the other node over gossip.
        on_unavail(&c2, &eng, u, &verify);
        assert!(unavail_for(&c2, act).is_some());
        assert_eq!(apply_final(&c1, &cert), Ok(1));
        offer_body(a.clone(), sa_.clone());
        assert_eq!(apply_final(&c2, &cert), Ok(1));
        for c in [&c1, &c2] {
            assert_eq!(applied_upto(c), act);
            assert_eq!(c.store.get_balance("bob", hone_types::NATIVE_TOKEN), 5);
            assert_eq!(c.store.get_balance("carol", hone_types::NATIVE_TOKEN), 0, "left out, its submitter can resubmit");
        }
        assert_eq!(c1.store.balance_merkle_root(), c2.store.balance_merkle_root());
        TEST_EPOCH.with(|c| c.set(None));
    }

    #[test]
    fn missing_body_waits_never_guesses() {
        let act = 50u64;
        TEST_EPOCH.with(|c| c.set(Some(act)));
        let sk = SigningKey::from_bytes(&[0x53; 32]);
        let (c, _d) = chain("mb");
        setup(&c, &sk, "alice");
        let (e, s) = xfer(&sk, "alice", "bob", 1, act, 5);
        let cert = Cert { epoch: act, round: 0, prev: setcert::genesis_prev(act),
            content: setcert::Content { hashes: vec![e.hash()], reports: vec![], voted: None }, votes: Default::default(), prev_round: None };
        let root = c.store.balance_merkle_root();
        assert_eq!(apply_final(&c, &cert), Err(vec![e.hash()]));
        assert_eq!(c.store.balance_merkle_root(), root, "nothing applied while a body is missing");
        assert_eq!(applied_upto(&c), act - 1);
        offer_body(e, s);
        assert_eq!(apply_final(&c, &cert), Ok(1));
        assert_eq!(applied_upto(&c), act);
        TEST_EPOCH.with(|c| c.set(None));
    }
    /// beastly 2026-11-15 (7d56432b): restoring 1,052 own PROPs against a 100k+ pool hashed the
    /// whole pool per body lookup and held a tokio worker at 100% for minutes (API dead). With
    /// keyed lookups, 1,100 PROPs x 20 hashes against a 30,000-entry pool restore in seconds,
    /// on a blocking thread, while the API (entry status) keeps answering.
    #[test]
    fn restoring_many_own_props_against_a_large_pool_is_fast_and_never_blocks_the_api() {
        let act = 400u64;
        TEST_EPOCH.with(|c| c.set(Some(act)));
        let (c, _d) = chain("restore-big");
        let c = std::sync::Arc::new(c);
        let mut pool_hashes = Vec::new();
        for i in 0..30_000u64 {
            let from = format!("u{}", i % 97);
            let e = LedgerEntry::Transfer { from: from.clone(), to: "bob".into(), amount: 1 + i,
                token: hone_types::NATIVE_TOKEN.into(), memo: None, nonce: i, epoch: act, signed_by: from, twofactor: None };
            pool_hashes.push(e.hash());
            c.push_pending(e, None);
        }
        let mut props = Vec::new();
        for k in 0..1_100u64 {
            let mut hashes: Vec<String> = (0..20u64).map(|j| pool_hashes[((k * 20 + j) * 7 % 30_000) as usize].clone()).collect();
            if k % 10 == 0 { hashes.push(format!("{:064x}", k + 1)); } // a body lost in a swap
            hashes.sort(); hashes.dedup();
            props.push(Prop { epoch: act + k, voter: "v1".into(), hashes, d_report: 3, sig: String::new(), votes: None });
        }
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let ph = pool_hashes.clone();
        let (kept, dropped, api_max, took) = rt.block_on(async move {
            let t0 = std::time::Instant::now();
            let c2 = c.clone();
            let job = tokio::task::spawn_blocking(move || restorable(&c2, props, Vec::new()));
            // The API keeps answering while the restore runs.
            let mut api_max = std::time::Duration::ZERO;
            while !job.is_finished() && t0.elapsed() < std::time::Duration::from_secs(30) {
                let q = std::time::Instant::now();
                let st = tokio::time::timeout(std::time::Duration::from_secs(2),
                    async { c.entry_status(&ph[123]) }).await.expect("API answers");
                assert_eq!(st["status"], "pending");
                api_max = api_max.max(q.elapsed());
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            let (p, _v, dropped) = job.await.unwrap();
            let took = t0.elapsed();
            // A voter's body lookups over a large pool stay cheap as well.
            for h in ph.iter().take(2_000) { assert!(body(&c, h).is_some()); }
            (p.len(), dropped, api_max, took)
        });
        assert!(took < std::time::Duration::from_secs(5), "restore took {took:?}");
        assert_eq!(dropped, 110, "PROPs naming a lost body are dropped");
        assert_eq!(kept, 990);
        assert!(api_max < std::time::Duration::from_millis(500), "API answered in {api_max:?}");
        TEST_EPOCH.with(|c| c.set(None));
    }

    /// Rule 2 with every voter behind: all hold final certs they cannot apply yet. Each still
    /// PROPoses (empty) for the open past epochs, so the next epoch certifies (no deadlock).
    #[test]
    fn every_voter_behind_still_finalizes_the_next_epoch() {
        let act = 140u64;
        TEST_EPOCH.with(|c| c.set(Some(act)));
        let voters: Vec<String> = vec!["v1".into(), "v2".into(), "v3".into()];
        let chains: Vec<(Chain, tempfile::TempDir)> = (0..3).map(|i| chain(&format!("allbehind{i}"))).collect();
        let mut eng: Vec<Engine> = (0..3).map(|_| { let mut e = Engine::new("hone-test", act, voters.clone()); e.resume(act + 10, "d".into()); e }).collect();
        let cur = act + 20; // certified to act+10, applied to act-1 everywhere: all behind
        let mut msgs: Vec<Out> = Vec::new();
        for now in [100_000u64, 200_000, 300_000, 400_000, 500_000, 600_000] {
            for i in 0..3 {
                let s = signer(&voters[i]);
                let (new, rb) = voter_step(&mut eng[i], &chains[i].0, &voters[i], cur, now, 3, true, &s);
                msgs.extend(new.into_iter().chain(rb));
            }
            while let Some(m) = msgs.pop() {
                for e in eng.iter_mut() {
                    match &m {
                        Out::P(p) => { e.on_prop(p.clone(), now, &verify); }
                        Out::V(v) => { if let Some(c) = e.on_vote(v.clone(), &verify) { msgs.insert(0, Out::C(c)); } }
                        Out::C(c) => { e.on_cert(c.clone(), &verify); }
                    }
                }
            }
            for e in eng.iter_mut() { e.finalize(); }
        }
        for e in &eng {
            let f = e.final_cert(act + 11).expect("the next epoch certifies with every voter behind");
            assert!(f.content.hashes.is_empty());
        }
        TEST_EPOCH.with(|c| c.set(None));
    }
    /// nebra profile (Pi, 905 MB): steady state with a 120,000-entry pool on disk and 1,000
    /// restored own PROPs stays under 300 MB RSS, and the API answers throughout.
    /// Run: HONE_PROFILE=light cargo test lean_steady_state -- --ignored --test-threads 1
    #[test]
    #[ignore]
    fn lean_steady_state_rss_under_300mb_with_big_pool_and_restored_props() {
        let prof = crate::mem_profile::get();
        assert!(prof.light, "run with HONE_PROFILE=light");
        let act = 500u64;
        TEST_EPOCH.with(|c| c.set(Some(act)));
        let d = tempfile::tempdir().unwrap();
        let st = crate::store::Store::open(d.path()).unwrap();
        let mut hashes = Vec::new();
        {
            let c = Chain::new(st.clone(), "lean".into(), "hone-test".into());
            for i in 0..120_000u64 {
                let from = format!("u{}", i % 997);
                let e = LedgerEntry::Transfer { from: from.clone(), to: "bob".into(), amount: 1 + i,
                    token: hone_types::NATIVE_TOKEN.into(), memo: Some(format!("m{i:032}")), nonce: i,
                    epoch: act + 900 + (i % 40), signed_by: from, twofactor: None };
                hashes.push(e.hash());
                c.push_pending(e, Some(format!("{:0128x}", i)));
            }
            assert!(c.pending_count() <= prof.pool_mem_max, "in-memory pool bounded");
        }
        crate::mem_profile::trim_now();
        // Restart: stream the pool back, restore 1,000 own PROPs, run voter ticks.
        let c = std::sync::Arc::new(Chain::new(st.clone(), "lean".into(), "hone-test".into()));
        let (np, _) = c.restore_pools();
        assert_eq!(np, 120_000);
        assert!(c.pending_count() <= prof.pool_mem_max);
        let props: Vec<Prop> = (0..1_000u64).map(|k| Prop { epoch: act + 10 + k, voter: "v1".into(),
            hashes: { let mut h: Vec<String> = (0..20u64).map(|j| hashes[((k * 20 + j) * 13 % 120_000) as usize].clone()).collect(); h.sort(); h.dedup(); h },
            d_report: 3, votes: None, sig: String::new() }).collect();
        let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(2).enable_all().build().unwrap();
        let probe = hashes[77].clone();
        let (api_max, peak) = rt.block_on(async move {
            let c2 = c.clone();
            let job = tokio::task::spawn_blocking(move || {
                let (ps, vs, _) = restorable(&c2, props, Vec::new());
                let mut eng = Engine::new("hone-test", act, vec!["v1".into(), "v2".into()]);
                eng.restore_own(ps, vs);
                let s = signer("v1");
                for k in 0..30u64 { let _ = voter_step(&mut eng, &c2, "v1", act + 1_020, 1_000_000 + k * 1_000, 3, k % 10 == 0, &s); }
                eng
            });
            let mut api_max = std::time::Duration::ZERO;
            let mut peak = 0u64;
            while !job.is_finished() {
                let q = std::time::Instant::now();
                let st = c.entry_status(&probe);
                assert_eq!(st["status"], "pending");
                api_max = api_max.max(q.elapsed());
                peak = peak.max(crate::mem_profile::rss_kb().unwrap_or(0));
                tokio::time::sleep(std::time::Duration::from_millis(20)).await;
            }
            let _eng = job.await.unwrap();
            crate::mem_profile::trim_now();
            peak = peak.max(crate::mem_profile::rss_kb().unwrap_or(0));
            (api_max, peak)
        });
        eprintln!("lean steady state: peak RSS {} MB, slowest API answer {:?}", peak / 1024, api_max);
        assert!(peak < 300 * 1024, "peak RSS {} MB", peak / 1024);
        assert!(api_max < std::time::Duration::from_millis(500), "API answered in {api_max:?}");
        TEST_EPOCH.with(|c| c.set(None));
    }

    /// The pool stays bounded by the stale window, not by the backlog: applying T drops what
    /// can never be applied after it, from memory and from disk.
    #[test]
    fn applying_drops_pool_entries_too_old_to_ever_apply() {
        let act = 600u64;
        TEST_EPOCH.with(|c| c.set(Some(act)));
        let sk = SigningKey::from_bytes(&[0x68; 32]);
        let (c, _d) = chain("stale-prune");
        setup(&c, &sk, "alice");
        let (old, so) = xfer(&sk, "alice", "bob", 1, act - 50, 5);
        let (new, sn) = xfer(&sk, "alice", "bob", 2, act + 1, 5);
        c.push_pending(old.clone(), so);
        c.push_pending(new.clone(), sn);
        let cert = Cert { epoch: act, round: 0, prev: setcert::genesis_prev(act),
            content: setcert::Content { hashes: vec![], reports: vec![], voted: None }, votes: Default::default(), prev_round: None };
        assert_eq!(apply_final(&c, &cert), Ok(0));
        assert!(c.pool_body(&old.hash()).is_none(), "too old to apply: gone from disk");
        assert!(!c.pending.lock().iter().any(|(e, _)| e.hash() == old.hash()), "and from memory");
        assert!(c.pool_body(&new.hash()).is_some(), "still applicable: kept");
        assert_eq!(c.pool_prune_stale(act), 0);
        TEST_EPOCH.with(|c| c.set(None));
    }
    /// beastly 2026-11-15 (6adcdea0): restored own PROPs/votes naming bodies no longer held
    /// were dropped, so with its floors covering 385572.. it could never PROPose or vote
    /// there again. They are now kept as state (not re-sent): the voter votes a later round
    /// of the epoch once it holds the union's bodies, and the epoch certifies.
    #[test]
    fn a_restarted_voter_rejoins_epochs_it_voted_in_before_losing_their_bodies() {
        let act = 700u64;
        TEST_EPOCH.with(|c| c.set(Some(act)));
        let voters: Vec<String> = vec!["v1".into(), "v2".into()];
        let (c, _d) = chain("rejoin");
        let sk = SigningKey::from_bytes(&[0x69; 32]);
        let (le, ls) = xfer(&sk, "alice", "bob", 1, act, 5);
        let lost = le.hash();
        // Before the restart: v1 PROPosed and voted round 0 of `act` naming a body since lost.
        let mut old = Engine::new("hone-test", act, voters.clone());
        let s1 = signer("v1");
        let p1 = old.propose("v1", act, vec![lost.clone()], 3, 0, &s1).unwrap();
        let mut p2 = Prop { epoch: act, voter: "v2".into(), hashes: vec![], d_report: 3, sig: String::new(), votes: None };
        p2.sig = signer("v2")(&setcert::prop_message("hone-test", &p2));
        assert!(old.on_prop(p2.clone(), 0, &verify));
        let v1 = old.maybe_vote("v1", act, 0, &s1).expect("voted before the restart");
        // Restart with floors covering `act` (as sign_guard sets them).
        let mut e = Engine::new("hone-test", act, voters.clone());
        e.set_prop_floor(act + 50);
        e.set_vote_floor(act + 1);
        assert_eq!(restore_into(&mut e, &c, vec![p1.clone()], vec![v1.clone()]), 2);
        assert!(e.own_prop("v1", act).is_some(), "kept as state");
        assert!(e.on_prop(p2, 1_000, &verify));
        // The vote naming the lost body is never re-sent; the PROP is (2026-11-16: peers
        // need it to certify the epoch, and they only vote for bodies they hold).
        let (_, rb) = voter_step(&mut e, &c, "v1", act + 10, 100_000, 3, true, &s1);
        assert!(rb.iter().any(|o| matches!(o, Out::P(p) if p.epoch == act)));
        assert!(!rb.iter().any(|o| matches!(o, Out::V(v) if v.epoch == act)));
        // Not held: no vote (DA). Once the body is served by a peer, v1 votes a later round.
        let mut v2 = setcert::Vote { epoch: act, round: 1, voter: "v2".into(), prev: setcert::genesis_prev(act),
            content: setcert::Content { hashes: vec![lost.clone()], reports: vec![("v1".into(), 3), ("v2".into(), 3)], voted: None }, sig: String::new(), prev_round: None };
        v2.sig = signer("v2")(&v2.digest("hone-test"));
        let _ = e.on_vote(v2, &verify);
        let (new, _) = voter_step(&mut e, &c, "v1", act + 10, 200_000, 3, false, &s1);
        assert!(!new.iter().any(|o| matches!(o, Out::V(_))), "no vote without the body");
        offer_body(le, ls); // a peer serves it (DA fetch)
        let (new, _) = voter_step(&mut e, &c, "v1", act + 10, 300_000, 3, false, &s1);
        let v = new.iter().find_map(|o| if let Out::V(v) = o { Some(v.clone()) } else { None })
            .expect("votes a later round of an epoch it voted in before the restart");
        assert!(v.round >= 1 && v.content.hashes.contains(&lost));
        // It joined the peer's round with the same content: with both votes the epoch certifies.
        let mut w = setcert::Vote { voter: "v2".into(), sig: String::new(), ..v.clone() };
        w.sig = signer("v2")(&w.digest("hone-test"));
        let _ = e.on_vote(v, &verify);
        let _ = e.on_vote(w, &verify);
        let c = e.chosen(act).expect("the epoch certifies");
        assert!(c.votes.contains_key("v1") && c.votes.contains_key("v2"));
        TEST_EPOCH.with(|c| c.set(None));
    }
    /// Reward race, 2026-11-15. One certified history (a storage heartbeat dated E applied at
    /// E+3; the benchmark daemon spends from the testnet fund at every apply), three schedules:
    /// A applies one set and pays every tick, B pays only every 20 ticks, C applies in bursts as
    /// far as allowed and pays in batches (a replay after a state transplant). Gate off: A and
    /// B end with different balances (today's fork). Gate on: identical at equal (applied, R).
    fn reward_race(gate: Option<u64>) -> Vec<String> {
        let act = 1_000u64;
        TEST_EPOCH.with(|c| c.set(Some(act)));
        TEST_SETTLE.with(|c| c.set(gate));
        let cursor_r = act + 50;
        let last = cursor_r + crate::tx::STALE_WINDOW + 1;
        let g = if gate.is_some() { "on" } else { "off" };
        let run = |label: &str, every: u64, burst: bool| -> String {
            let (c, _d) = chain(&format!("{label}-{g}"));
            let c = std::sync::Arc::new(c);
            let mut cursor = act - 1;
            let mut next = act;
            let mut tick = 0u64;
            while next <= last || cursor < cursor_r {
                tick += 1;
                assert!(tick < 100_000, "{label}: no progress (next {next}, cursor {cursor})");
                for _ in 0..(if burst { 1_000 } else { 1 }) {
                    if next > last || !apply_allowed(&c, next) { break; }
                    if next >= act + 3 {
                        let e = next - 3;
                        let _ = c.store.state_set(&format!("storage_beat:{e}:storer"), &serde_json::to_vec(&serde_json::json!({
                            "node_id": "storer", "epoch": e, "bytes_proven": 1u64 << 30, "query_count": 3,
                            "proof_valid": true, "tier": 1 })).unwrap());
                    }
                    let cert = Cert { epoch: next, round: 0, prev: setcert::genesis_prev(next),
                        content: setcert::Content { hashes: vec![], reports: vec![], voted: None }, votes: Default::default(), prev_round: None };
                    assert!(apply_final(&c, &cert).is_ok());
                    next += 1;
                }
                if tick % every == 0 {
                    // The reward driver: contiguous, as far as ready, at most to R.
                    while cursor < cursor_r {
                        let e = cursor + 1;
                        if !rewards_ready(&c, e) { break; }
                        crate::emit_epoch_rewards(e, &["natoshisakamoto".to_string()], &c);
                        let _ = c.store.state_set(&format!("epoch_finalized_done:{e}"), b"1");
                        cursor = e;
                    }
                }
            }
            assert_eq!(applied_upto(&c), last);
            assert_eq!(checkpoint_comparable(&c, cursor), gate.is_none() || last == cursor + crate::tx::STALE_WINDOW + 1);
            c.store.balance_merkle_root()
        };
        let roots = vec![run("race-a", 1, false), run("race-b", 20, false), run("race-c", 15, true)];
        TEST_SETTLE.with(|c| c.set(None));
        TEST_EPOCH.with(|c| c.set(None));
        roots
    }

    #[test]
    fn reward_race_nodes_at_different_speeds_and_after_a_transplant_agree_with_the_gate_on() {
        let off = reward_race(None);
        assert_ne!(off[0], off[1], "gate off reproduces the fork: the payout depends on apply speed");
        let on = reward_race(Some(0));
        assert_eq!(on[0], on[1], "gate on: fast and slow catch-up agree");
        assert_eq!(on[0], on[2], "gate on: a replay after a transplant agrees");
    }

    #[test]
    fn reward_gate_off_is_exactly_the_old_rule() {
        let act = 1_000u64;
        TEST_EPOCH.with(|c| c.set(Some(act)));
        let (c, _d) = chain("gate-off");
        for t in act..act + 10 {
            let cert = Cert { epoch: t, round: 0, prev: setcert::genesis_prev(t),
                content: setcert::Content { hashes: vec![], reports: vec![], voted: None }, votes: Default::default(), prev_round: None };
            assert!(apply_final(&c, &cert).is_ok());
            for e in act - 5..act + 20 {
                let old = !(active(e) && !applied(&c, e));
                assert_eq!(rewards_ready(&c, e), old, "e={e} applied={t}");
                assert!(apply_allowed(&c, e), "gate off: apply never waits");
                assert!(checkpoint_comparable(&c, e), "gate off: checkpoints as today");
            }
        }
        assert!(REWARD_SETTLE_EPOCH > act + 20, "these epochs are before the gate: exactly the old rule");
        assert_eq!(REWARD_SETTLE_EPOCH, 388_400, "gate epoch Josh picked (2026-11-16)");
        TEST_EPOCH.with(|c| c.set(None));
    }
    /// 385633, 2026-11-15, all voters on 57b4dfa0: two voters had lost their own PROPs for the
    /// open epochs and their PROP floors sat near the tip; the third held only an old PROP
    /// naming bodies it no longer held (held back). Nobody could vote (a vote needs PROPs from
    /// all voters or a quorum of them), so nothing certified. The canonical empty PROP lets the
    /// epoch certify, and making it again is byte-identical.
    #[test]
    fn voters_that_lost_their_props_below_the_floor_still_certify_with_canonical_empty_props() {
        let act = 160u64;
        TEST_EPOCH.with(|c| c.set(Some(act)));
        let voters: Vec<String> = vec!["v1".into(), "v2".into(), "v3".into()];
        let chains: Vec<(Chain, tempfile::TempDir)> = (0..3).map(|i| chain(&format!("canon{i}"))).collect();
        let cur = act + 40;
        let mut eng: Vec<Engine> = (0..3).map(|_| Engine::new("hone-test", act, voters.clone())).collect();
        // v1, v2: floors near the tip, no PROP on record. v3: an old PROP naming a lost body.
        eng[0].set_prop_floor(cur - 2);
        eng[1].set_prop_floor(cur - 2);
        let lost = format!("{:064x}", 9);
        let s3 = signer("v3");
        let old = eng[2].propose("v3", act, vec![lost.clone()], 10, 0, &s3).unwrap();
        let held = restore_into(&mut eng[2], &chains[2].0, vec![old], vec![]);
        assert_eq!(held, 1, "held back, never re-sent");
        let mut msgs: Vec<Out> = Vec::new();
        let mut first: Option<Prop> = None;
        for now in [100_000u64, 200_000, 300_000, 400_000, 500_000, 600_000] {
            for i in 0..3 {
                let s = signer(&voters[i]);
                let (new, rb) = voter_step(&mut eng[i], &chains[i].0, &voters[i], cur, now, 3, true, &s);
                for o in &new { if let (0, Out::P(p)) = (i, o) { if p.epoch == act && first.is_none() { first = Some(p.clone()); } } }
                msgs.extend(new.into_iter().chain(rb));
            }
            while let Some(m) = msgs.pop() {
                for e in eng.iter_mut() {
                    match &m {
                        Out::P(p) => { e.on_prop(p.clone(), now, &verify); }
                        Out::V(v) => { if let Some(c) = e.on_vote(v.clone(), &verify) { msgs.insert(0, Out::C(c)); } }
                        Out::C(c) => { e.on_cert(c.clone(), &verify); }
                    }
                }
            }
            for e in eng.iter_mut() { e.finalize(); }
        }
        let p = first.expect("v1 PROPosed `act` below its floor");
        assert!(p.hashes.is_empty() && p.d_report == setcert::D_MIN, "the canonical empty PROP");
        // Made again after another loss: byte-identical (not a second, different PROP).
        let mut again = Engine::new("hone-test", act, voters.clone());
        let q = again.propose_canonical_empty("v1", act, &signer("v1")).unwrap();
        assert_eq!(serde_json::to_string(&p).unwrap(), serde_json::to_string(&q).unwrap());
        // The epoch certifies (empty: the held-back PROP's lost body is never in it).
        let c = eng[0].chosen(act).expect("`act` certifies");
        assert!(!c.content.hashes.contains(&lost));
        TEST_EPOCH.with(|c| c.set(None));
    }

    // ── Scheduled voter sets (voters-1211) ───────────────────────────────────────────
    struct Vs { c: Chain, _d: tempfile::TempDir, keys: BTreeMap<String, SigningKey> }
    /// a, b, c are the legacy voters (registered node keys, staked); d is a registered node
    /// with no stake (not a voter); e has no node key. Chain past the bootstrap grace.
    fn vs_chain() -> Vs {
        TEST_VOTER_SET_EPOCH.with(|c| c.set(Some(0)));
        let (c, d) = chain("vs");
        let mut keys = BTreeMap::new();
        for (i, who) in ["a", "b", "c", "d", "e"].iter().enumerate() {
            let node = SigningKey::from_bytes(&[i as u8 + 1; 32]);
            let active = SigningKey::from_bytes(&[i as u8 + 101; 32]);
            c.apply_entry(&LedgerEntry::AccountCreate { account: (*who).into(),
                keys: [("active".to_string(), hex::encode(active.verifying_key().to_bytes()))].into_iter().collect(),
                chain_proofs: vec![], epoch: 0, funded_by: None, machine_fingerprint: None }).unwrap();
            c.apply_entry(&LedgerEntry::GenesisAlloc { account: (*who).into(), amount: 1_000_000_000_000,
                token: hone_types::NATIVE_TOKEN.into() }).unwrap();
            if *who != "e" {
                let stake = if *who == "d" { 0 } else { 1 };
                c.store.state_set(&format!("clock_reg:{who}"), serde_json::json!({ "pubkey": hex::encode(node.verifying_key().to_bytes()), "stake": stake }).to_string().as_bytes()).unwrap();
            }
            keys.insert(format!("{who}:node"), node);
            keys.insert(format!("{who}:active"), active);
        }
        c.apply_entry(&LedgerEntry::EpochSeal { node_id: "a".into(), epoch: 300_000, timestamp: 0,
            seal_hash: "s".into(), signature: None, node_version: None }).unwrap();
        assert_eq!(legacy_voters(&c), vec!["a", "b", "c"]);
        c.store.state_set("chain_param:governance_keys", br#"["a","b","c"]"#).unwrap();
        Vs { c, _d: d, keys }
    }
    /// A machine voter key, made per voter name (what each machine makes for itself).
    fn mkey(v: &str) -> SigningKey { SigningKey::from_bytes(&sha2::Sha256::digest(format!("machine:{v}").as_bytes()).into()) }
    fn mkeys<S: AsRef<str>>(voters: &[S]) -> BTreeMap<String, String> {
        voters.iter().map(|v| (v.as_ref().to_string(), hex::encode(mkey(v.as_ref()).verifying_key().to_bytes()))).collect()
    }
    impl Vs {
        fn sigs(&self, who: &[&str], key: &str, nonce: u64, from: u64, voters: &[&str]) -> BTreeMap<String, String> {
            let v: Vec<String> = voters.iter().map(|x| x.to_string()).collect();
            let m = setcert::voterset_message("hone-test", nonce, from, &v, &mkeys(voters), &["a".into(), "b".into(), "c".into()]);
            who.iter().map(|w| (w.to_string(), hex::encode(self.keys[&format!("{w}:{key}")].sign(m.as_bytes()).to_bytes()))).collect()
        }
        fn check(&self, voters: &[&str], from: u64, nonce: u64, sigs: &BTreeMap<String, String>) -> anyhow::Result<()> {
            let v: Vec<String> = voters.iter().map(|x| x.to_string()).collect();
            check_voter_set_change(&self.c, &v, &mkeys(voters), from, nonce, sigs, 300_000).map(|_| ())
        }
    }

    #[test]
    fn a_voter_set_change_needs_a_quorum_of_current_voters_and_every_added_voter() {
        let t = vs_chain();
        let new = ["a", "b", "c", "d"];
        let from = 300_000 + hone_types::VOTER_SET_DELAY;
        // Quorum of a,b,c by ACTIVE key (Josh signs offline), plus d itself, plus every
        // continuing voter given a new machine key (all of them here): accepted.
        assert!(t.check(&new, from, 1, &t.sigs(&["a", "b", "c", "d"], "active", 1, from, &new)).is_ok());
        // A quorum cannot re-key a continuing voter (b) without b's own signature.
        let e = t.check(&new, from, 1, &t.sigs(&["a", "c", "d"], "active", 1, from, &new)).unwrap_err().to_string();
        assert!(e.contains("re-keyed"), "{e}");
        // Node keys do not speak for the voter set (a posting key can re-register them).
        assert!(t.check(&new, from, 1, &t.sigs(&["a", "b", "d"], "node", 1, from, &new)).is_err());
        // The added voter has not signed: refused (a dead or unwilling voter would stall).
        assert!(t.check(&new, from, 1, &t.sigs(&["a", "b", "c"], "active", 1, from, &new)).is_err());
        // One current voter is not a quorum.
        assert!(t.check(&new, from, 1, &t.sigs(&["a", "d"], "active", 1, from, &new)).is_err());
        // Signatures for another set, nonce or epoch do not carry over (no replay).
        assert!(t.check(&new, from, 1, &t.sigs(&["a", "b", "d"], "active", 2, from, &new)).is_err());
        assert!(t.check(&new, from + 1, 1, &t.sigs(&["a", "b", "d"], "active", 1, from, &new)).is_err());
        let other = ["a", "b", "c", "e"];
        assert!(t.check(&other, from, 1, &t.sigs(&["a", "b", "d"], "active", 1, from, &new)).is_err());
        // Wrong nonce, too soon, too far ahead.
        assert!(t.check(&new, from, 2, &t.sigs(&["a", "b", "d"], "active", 2, from, &new)).is_err());
        let soon = from - 1;
        assert!(t.check(&new, soon, 1, &t.sigs(&["a", "b", "d"], "active", 1, soon, &new)).is_err());
        let far = 300_000 + hone_types::VOTER_SET_MAX_AHEAD + 1;
        assert!(t.check(&new, far, 1, &t.sigs(&["a", "b", "d"], "active", 1, far, &new)).is_err());
        // Fewer than 4, a device seat, a duplicate: refused.
        let three = ["a", "b", "d"];
        assert!(t.check(&three, from, 1, &t.sigs(&["a", "b", "d"], "active", 1, from, &three)).is_err());
        // A voter with no clock registration and no stake (e) is fine: its machine key is in the change.
        assert!(t.check(&other, from, 1, &t.sigs(&["a", "b", "c", "e"], "active", 1, from, &other)).is_ok(), "e needs no clock_reg or stake");
        let seat = format!("a@{}", "ab".repeat(32));
        let v: Vec<String> = vec!["a".into(), "b".into(), "c".into(), seat];
        assert!(check_voter_set_change(&t.c, &v, &mkeys(&v), from, 1, &BTreeMap::new(), 300_000).is_err());
        let dup: Vec<String> = vec!["a".into(), "b".into(), "c".into(), "c".into()];
        assert!(check_voter_set_change(&t.c, &dup, &mkeys(&dup), from, 1, &t.sigs(&["a", "b"], "active", 1, from, &["a", "b", "c"]), 300_000).is_err());
        // Gate off: refused whatever is signed.
        TEST_VOTER_SET_EPOCH.with(|c| c.set(Some(u64::MAX)));
        assert!(t.check(&new, from, 1, &t.sigs(&["a", "c", "d"], "active", 1, from, &new)).is_err());
        TEST_VOTER_SET_EPOCH.with(|c| c.set(None));
    }

    /// Anyone can join the LEGACY set by staking a clock (5 HONE). Such stakers cannot sign a
    /// voter-set change: while the set in force is legacy, only council members count.
    #[test]
    fn sybil_clock_stakers_cannot_take_the_voter_set() {
        let t = vs_chain();
        let mut keys = BTreeMap::new();
        for (i, s) in ["s1", "s2", "s3", "s4", "s5"].iter().enumerate() {
            let k = SigningKey::from_bytes(&[i as u8 + 201; 32]);
            t.c.apply_entry(&LedgerEntry::AccountCreate { account: (*s).into(),
                keys: [("active".to_string(), hex::encode(k.verifying_key().to_bytes()))].into_iter().collect(),
                chain_proofs: vec![], epoch: 0, funded_by: None, machine_fingerprint: None }).unwrap();
            t.c.store.state_set(&format!("clock_reg:{s}"), serde_json::json!({ "pubkey": hex::encode(k.verifying_key().to_bytes()), "stake": 1 }).to_string().as_bytes()).unwrap();
            keys.insert(s.to_string(), k);
        }
        assert_eq!(legacy_voters(&t.c).len(), 8, "the stakers are legacy voters: 5 of 8 is a legacy majority");
        let new: Vec<String> = ["s1", "s2", "s3", "s4"].iter().map(|x| x.to_string()).collect();
        let from = 300_000 + hone_types::VOTER_SET_DELAY;
        for cur in [vec!["a".to_string(), "b".into(), "c".into()], legacy_voters(&t.c)] {
            let m = setcert::voterset_message("hone-test", 1, from, &new, &mkeys(&new), &cur);
            let sigs = keys.iter().map(|(w, k)| (w.clone(), hex::encode(k.sign(m.as_bytes()).to_bytes()))).collect();
            assert!(check_voter_set_change(&t.c, &new, &mkeys(&new), from, 1, &sigs, 300_000).is_err());
        }
        TEST_VOTER_SET_EPOCH.with(|c| c.set(None));
    }

    #[test]
    fn a_scheduled_set_governs_from_its_epoch_and_one_change_is_pending_at_a_time() {
        let t = vs_chain();
        let new = ["a", "b", "c", "d"];
        let from = 300_000 + hone_types::VOTER_SET_DELAY;
        let v: Vec<String> = new.iter().map(|x| x.to_string()).collect();
        let e = LedgerEntry::VoterSetChange { voters: v.clone(), node_keys: mkeys(&v), from_epoch: from, nonce: 1,
            sigs: t.sigs(&["a", "b", "c", "d"], "active", 1, from, &new), signed_by: "a".into(), epoch: 300_000, signature: None };
        let m = crate::tx::canonical_signing_message(&e, "hone-test").unwrap();
        let sig = hex::encode(t.keys["a:active"].sign(m.as_bytes()).to_bytes());
        let _g = crate::tx::AsOfEpoch::set(Some(300_000));
        // Re-wrapped by someone else (fee billed to them, or unsigned): refused.
        let mut stolen = e.clone();
        if let LedgerEntry::VoterSetChange { signed_by, .. } = &mut stolen { *signed_by = "e".into(); }
        let err = |x: &LedgerEntry, s: Option<&str>| crate::tx::validate_and_apply(&t.c, x, s).unwrap_err().to_string();
        assert!(err(&stolen, None).contains("signers"), "{}", err(&stolen, None));
        assert!(err(&e, None).contains("signature"), "outer signature required: {}", err(&e, None));
        // The outer signature binds node_keys: a swapped key breaks it (and the inner quorum).
        let mut swapped = e.clone();
        if let LedgerEntry::VoterSetChange { node_keys, .. } = &mut swapped { node_keys.insert("d".into(), hex::encode(mkey("x").verifying_key().to_bytes())); }
        assert_ne!(crate::tx::canonical_signing_message(&swapped, "hone-test").unwrap(), m);
        assert!(crate::tx::validate_and_apply(&t.c, &swapped, Some(&sig)).is_err());
        crate::tx::validate_and_apply(&t.c, &e, Some(&sig)).expect("change applies");
        assert_eq!(voter_schedule(&t.c), vec![(from, v.clone().into())]);
        let before = voter_set_at(&t.c, from - 1);
        let after = voter_set_at(&t.c, from);
        assert!(!before.bft && before.voters == vec!["a", "b", "c"] && before.quorum() == 2);
        assert!(after.bft && after.voters == v && after.quorum() == 3);
        // The same entry again: refused (exactly-once).
        assert!(crate::tx::validate_and_apply(&t.c, &e, Some(&sig)).is_err());
        // Before it is in force, the current voters may replace it (e.g. d turned out dead).
        let f2 = from + 10;
        { let _g2 = crate::tx::AsOfEpoch::set(Some(300_001));
          check_voter_set_change(&t.c, &v, &mkeys(&v), f2, 2, &t.sigs(&["a", "b", "c", "d"], "active", 2, f2, &new), 300_001).expect("replacement allowed");
          store_voter_set(&t.c, &v, &mkeys(&v), f2, 2).unwrap(); }
        assert_eq!(voter_schedule(&t.c), vec![(f2, v.clone().into())], "the pending change was replaced");
        store_voter_set(&t.c, &v, &mkeys(&v), from, 1).unwrap(); // back to the first schedule for the checks below
        // Applying a cert of a scheduled epoch re-checks its signers against the schedule.
        let cert = |who: &[&str]| Cert { epoch: from, round: 0, prev: "p".into(), content: setcert::Content::default(),
            votes: who.iter().map(|w| (w.to_string(), String::new())).collect(), prev_round: None };
        assert!(scheduled_quorum_fails(&t.c, &cert(&["a", "b"])).is_some(), "2 of 4 is no quorum");
        assert!(scheduled_quorum_fails(&t.c, &cert(&["a", "b", "d"])).is_none());
        let legacy = Cert { epoch: from - 1, ..cert(&["a", "b"]) };
        assert!(scheduled_quorum_fails(&t.c, &legacy).is_none(), "legacy epochs keep their rule");
        // Unavailability statements too: 2 signers under the scheduled set do not drop bodies.
        let un = |e: u64, who: &[&str]| setcert::Unavail { epoch: e, content_hash: "h".into(), hashes: vec!["x".into()],
            sigs: who.iter().map(|w| (w.to_string(), String::new())).collect() };
        assert!(!unavail_applies(&t.c, &un(from, &["a", "c"]), "h"));
        assert!(unavail_applies(&t.c, &un(from, &["a", "b", "d"]), "h"));
        assert!(unavail_applies(&t.c, &un(from - 1, &["a", "c"]), "h"), "legacy epoch: unchanged");
        assert!(!unavail_applies(&t.c, &un(from, &["a", "b", "d"]), "other"));
        TEST_VOTER_SET_EPOCH.with(|c| c.set(None));
    }

    /// Zero-stake listed voters (voters-1211, q310): each listed voter's machine key travels in
    /// the quorum-signed change. Bad key lists are refused; keys sit under the signatures.
    #[test]
    fn listed_voters_carry_their_machine_keys_in_the_signed_change() {
        let t = vs_chain();
        let new = ["a", "b", "c", "e"];
        let v: Vec<String> = new.iter().map(|x| x.to_string()).collect();
        let from = 300_000 + hone_types::VOTER_SET_DELAY;
        let sigs = t.sigs(&["a", "b", "c", "e"], "active", 1, from, &new);
        let chk = |k: &BTreeMap<String, String>| check_voter_set_change(&t.c, &v, k, from, 1, &sigs, 300_000);
        assert!(chk(&mkeys(&v)).is_ok());
        // Missing, extra, duplicate, malformed, weak keys: refused.
        let mut k = mkeys(&v); k.remove("e"); assert!(chk(&k).is_err(), "missing");
        let mut k = mkeys(&v); k.insert("z".into(), hex::encode(mkey("z").verifying_key().to_bytes())); assert!(chk(&k).is_err(), "extra");
        let mut k = mkeys(&v); let a = k["a"].clone(); k.insert("b".into(), a); assert!(chk(&k).is_err(), "shared");
        let mut k = mkeys(&v); k.insert("e".into(), "zz".repeat(32)); assert!(chk(&k).is_err(), "not hex");
        let mut k = mkeys(&v); k.insert("e".into(), "00".repeat(32)); assert!(chk(&k).is_err(), "weak point");
        // Upper-case hex (the same key spelled twice would count one signature twice): refused.
        let mut k = mkeys(&v); let up = k["a"].to_ascii_uppercase(); k.insert("e".into(), up); assert!(chk(&k).is_err(), "upper case");
        // A listed voter's account key as another voter's machine key: refused.
        let mut k = mkeys(&v); k.insert("e".into(), hex::encode(t.keys["c:active"].verifying_key().to_bytes())); assert!(chk(&k).is_err(), "account key");
        // A registered clock key is NOT refused: an unproven ClockNodeRegister could otherwise
        // grab a planned key and block the change (adversary 1211b).
        // Swapping a key after signing breaks the quorum signatures (keys are signed).
        let mut k = mkeys(&v); k.insert("e".into(), hex::encode(mkey("other").verifying_key().to_bytes()));
        let err = chk(&k).unwrap_err().to_string();
        assert!(err.contains("quorum") || err.contains("signed"), "{err}");
        TEST_VOTER_SET_EPOCH.with(|c| c.set(None));
    }

    /// Under a scheduled set a listed voter's set-cert messages verify under the machine key
    /// the change named (zero balance, no clock_reg), not under the old clock key; before the
    /// set, the clock_reg key still counts. A ClockNodeRegister cannot swap a listed key.
    #[test]
    fn a_listed_voter_votes_with_its_machine_key_and_nothing_else_moves_it() {
        use ed25519_dalek::Signer;
        let t = vs_chain();
        let new = ["a", "b", "c", "e"];
        let v: Vec<String> = new.iter().map(|x| x.to_string()).collect();
        let from = 300_000 + hone_types::VOTER_SET_DELAY;
        { let _g = crate::tx::AsOfEpoch::set(Some(300_000));
          store_voter_set(&t.c, &v, &mkeys(&v), from, 1).unwrap(); }
        let sig = |k: &SigningKey| hex::encode(k.sign(b"m").to_bytes());
        // e has no clock_reg and no balance requirement: its machine key verifies from `from` on.
        assert!(keys_signed(&t.c, "e", from, "m", &sig(&mkey("e")), true));
        assert!(!keys_signed(&t.c, "e", from - 1, "m", &sig(&mkey("e")), true), "not before its set");
        // a's old clock key no longer counts under the scheduled set; it does before.
        assert!(!keys_signed(&t.c, "a", from, "m", &sig(&t.keys["a:node"]), true));
        assert!(keys_signed(&t.c, "a", from - 1, "m", &sig(&t.keys["a:node"]), true));
        assert!(keys_signed(&t.c, "a", from, "m", &sig(&mkey("a")), true));
        // Re-registering a clock key (posting-signed) does not change a listed voter's key.
        let other = SigningKey::from_bytes(&[77; 32]);
        t.c.store.state_set("clock_reg:e", serde_json::json!({ "pubkey": hex::encode(other.verifying_key().to_bytes()), "stake": 1 }).to_string().as_bytes()).unwrap();
        assert!(!keys_signed(&t.c, "e", from, "m", &sig(&other), true));
        assert!(keys_signed(&t.c, "e", from, "m", &sig(&mkey("e")), true));
        // Never the posting key; set changes never accept a machine key (node = false).
        assert!(!keys_signed(&t.c, "e", from, "m", &sig(&mkey("e")), false));
        TEST_VOTER_SET_EPOCH.with(|c| c.set(None));
    }

    /// Four listed voters with random names, zero balance and machine keys: their signatures
    /// verify under the chain's key rule and 3 of 4 (one down) meet the scheduled quorum, 2 do
    /// not. (Engine-level finality and equivocation are covered by the setcert engine tests.)
    #[test]
    fn four_zero_stake_listed_voters_verify_and_meet_quorum_with_one_down() {
        use ed25519_dalek::Signer;
        let t = vs_chain();
        let names = ["e6qcfkwp", "pcs3bdus", "wrmg3pck", "wy7x4xqw"];
        for n in names {
            t.c.apply_entry(&LedgerEntry::AccountCreate { account: n.into(),
                keys: [("active".to_string(), hex::encode(SigningKey::from_bytes(&sha2::Sha256::digest(format!("act:{n}").as_bytes()).into()).verifying_key().to_bytes()))].into_iter().collect(),
                chain_proofs: vec![], epoch: 0, funded_by: None, machine_fingerprint: None }).unwrap();
            assert_eq!(t.c.store.get_balance(n, hone_types::NATIVE_TOKEN), 0, "zero balance");
        }
        let v: Vec<String> = names.iter().map(|x| x.to_string()).collect();
        let from = 300_000 + hone_types::VOTER_SET_DELAY;
        { let _g = crate::tx::AsOfEpoch::set(Some(300_000));
          store_voter_set(&t.c, &v, &mkeys(&v), from, 1).unwrap(); }
        let set = voter_set_at(&t.c, from);
        assert!(set.bft && set.quorum() == 3);
        let verify = |who: &str, e: u64, m: &str, s: &str| keys_signed(&t.c, who, e, m, s, true);
        let signer = |who: &'static str| move |m: &str| hex::encode(mkey(who).sign(m.as_bytes()).to_bytes());
        // Three of four sign the same content: a quorum.
        let content = setcert::Content::default();
        let mut votes = BTreeMap::new();
        for who in ["e6qcfkwp", "pcs3bdus", "wrmg3pck"] {
            let d = "vote-digest";
            votes.insert(who.to_string(), signer(who)(d));
        }
        let cert = Cert { epoch: from, round: 0, prev: "p".into(), content: content.clone(), votes: votes.clone(), prev_round: None };
        assert!(scheduled_quorum_fails(&t.c, &cert).is_none(), "3 of 4 (one down) is a quorum");
        let d = "vote-digest";
        assert!(votes.iter().all(|(w, s)| verify(w, from, d, s)), "machine keys verify");
        // Two voters are no quorum.
        let mut two = votes.clone(); two.remove("wrmg3pck");
        assert!(scheduled_quorum_fails(&t.c, &Cert { votes: two, ..cert.clone() }).is_some());
        // An old account key (a legacy voter) is not in the set.
        assert!(!set.has("a"));
        TEST_VOTER_SET_EPOCH.with(|c| c.set(None));
    }

    // ── Three active voters by uptime, the fourth on standby ─────────────────────────
    const P0: u64 = 300_240; // first epoch of the listed set (a multiple of ROTATE_EVERY)
    fn listed() -> Vs {
        let t = vs_chain();
        let v: Vec<String> = ["a", "b", "c", "d"].iter().map(|x| x.to_string()).collect();
        let _g = crate::tx::AsOfEpoch::set(Some(300_000));
        store_voter_set(&t.c, &v, &mkeys(&v), P0, 1).unwrap();
        t
    }
    /// Count epochs from..=to with whoever `up` says is up at each.
    fn count(c: &Chain, from: u64, to: u64, up: &dyn Fn(u64) -> &'static str) {
        for t in from..=to { track_voters(c, t, &up(t).chars().map(|v| v.to_string()).collect::<Vec<_>>()); }
    }
    /// The picks so far: (from_epoch, active, standby), handover epochs left out.
    fn picks(c: &Chain) -> Vec<(u64, String, String)> {
        active_records(c).into_iter().map(|(f, a)| (f, a.voters.concat(), a.standby.concat())).collect()
    }
    const DAY: u64 = ROTATE_EVERY * UPTIME_BUCKETS as u64;

    /// All four vote (any 3 settle) until there is a full day of uptime. Then the three best
    /// are active. Every node computes the same from the same certified content, a replay of
    /// the same epoch (a crash while applying) changes nothing, and the swap is known
    /// VOTER_SET_DELAY epochs ahead with one handover epoch that needs both sets.
    #[test]
    fn the_hourly_pick_is_the_same_on_every_node_and_replay_safe() {
        let up = |t: u64| if t % 10 == 0 { "acd" } else { "abcd" }; // b misses 1 epoch in 10
        let (x, y) = (listed(), listed());
        count(&x.c, P0, P0 + DAY - 120, &up);
        assert!(picks(&x.c).is_empty() && voter_set_at(&x.c, P0 + DAY).quorum() == 3, "not before a full day");
        count(&x.c, P0 + DAY - 119, P0 + DAY + 600, &up);
        for t in P0..=P0 + DAY + 600 { count(&y.c, t, t, &up); if t % 7 == 0 || t % ROTATE_EVERY == 0 { count(&y.c, t, t, &up); } }
        let at = picks(&x.c)[0].0;
        assert_eq!(picks(&x.c), vec![(at, "acd".into(), "b".into())], "one pick, no churn after it");
        assert_eq!(picks(&x.c), picks(&y.c));
        assert_eq!(x.c.store.state_get(UPTIME_KEY), y.c.store.state_get(UPTIME_KEY));
        let s = |e| voter_set_at(&x.c, e);
        assert!(s(at - 1).voters.len() == 4 && s(at - 1).quorum() == 3);
        assert_eq!((s(at).voters.concat(), s(at).also.concat(), s(at).quorum()), ("acd".into(), "abcd".into(), 2));
        assert_eq!((s(at + 1).voters.concat(), s(at + 1).also.len(), s(at + 1).standby.concat()), ("acd".into(), 0, "b".into()));
        assert!(listed_at(&x.c, at + 1, "b") && !s(at + 1).has("b"), "the standby signs, and does not count");
        TEST_VOTER_SET_EPOCH.with(|c| c.set(None));
    }

    /// Equal machines never swap; a dead active voter is replaced at the next pick even when
    /// the standby's day was worse; a voter that flaps to look better than it is gains nothing.
    #[test]
    fn a_dead_voter_is_replaced_at_once_and_flapping_or_ties_never_churn() {
        let t = listed();
        let up1 = |x: u64| if x < P0 + 1_000 { "abc" } else { "abcd" }; // d was down 8 h: standby
        let end = P0 + DAY + 240;
        count(&t.c, P0, end, &up1);
        assert_eq!(picks(&t.c).last().map(|p| (p.1.as_str(), p.2.as_str())), Some(("abc", "d")));
        let n = picks(&t.c).len();
        // Everyone up for two days: d catches up to equal, nothing moves.
        count(&t.c, end + 1, end + 2 * DAY, &|_| "abcd");
        assert_eq!(picks(&t.c).len(), n, "equal uptime never swaps");
        // a dies: out at the next pick, effective 2 h later.
        let die = end + 2 * DAY;
        count(&t.c, die + 1, die + ROTATE_EVERY, &|_| "bcd");
        assert_eq!(picks(&t.c).last().unwrap(), &(die + ROTATE_EVERY + hone_types::VOTER_SET_DELAY, "bcd".into(), "a".into()));
        // a flaps: up just over half of every hour. It never gets back in.
        count(&t.c, die + ROTATE_EVERY + 1, die + 2 * DAY, &|x| if x % ROTATE_EVERY < 70 { "abcd" } else { "bcd" });
        assert_eq!(picks(&t.c).len(), n + 1, "{:?}", picks(&t.c));
        // Two voters flapping in turns, each down whole hours: at most one swap per pick, always
        // three active voters, always the same answer from the same content.
        count(&t.c, die + 2 * DAY + 1, die + 3 * DAY, &|x| if (x / ROTATE_EVERY) % 2 == 0 { "bcd" } else { "acd" });
        for w in picks(&t.c).windows(2) { assert!(w[1].0 >= w[0].0 + ROTATE_EVERY && w[1].1.len() == 3); }
        assert!(active_records(&t.c).len() <= ACTIVE_KEEP + 1);
        // A name nobody listed, or one listed twice in the reports, counts for nothing extra.
        let before: Uptime = serde_json::from_slice(&t.c.store.state_get(UPTIME_KEY).unwrap()).unwrap();
        track_voters(&t.c, die + 3 * DAY + 1, &["z".into(), "a".into(), "a".into()]);
        let after: Uptime = serde_json::from_slice(&t.c.store.state_get(UPTIME_KEY).unwrap()).unwrap();
        assert_eq!(after.cur.get("a").copied().unwrap_or(0), before.cur.get("a").copied().unwrap_or(0) + 1);
        assert!(!after.cur.contains_key("z"));
        TEST_VOTER_SET_EPOCH.with(|c| c.set(None));
    }

    fn vsig(who: &str, epoch: u64, round: u32, content: &str, prev: &str) -> setcert::VoteSig {
        let mut v = setcert::VoteSig { content_hash: hex::encode(sha2::Sha256::digest(content.as_bytes())), prev: prev.into(), prev_round: 0, sig: String::new() };
        v.sig = hex::encode(mkey(who).sign(setcert::vote_sig_digest("hone-test", epoch, round, &v).as_bytes()).to_bytes());
        v
    }
    fn ordered(epoch: u64, round: u32, a: setcert::VoteSig, b: setcert::VoteSig) -> (setcert::VoteSig, setcert::VoteSig) {
        let d = |v: &setcert::VoteSig| setcert::vote_sig_digest("hone-test", epoch, round, v);
        if d(&a) < d(&b) { (a, b) } else { (b, a) }
    }

    /// Two conflicting votes of one voter for one epoch and round, proven by its own two
    /// signatures, remove it at the next pick, and the standby steps up. A dissenting vote
    /// cannot be turned into such a proof, whatever anyone submits.
    #[test]
    fn a_conflicting_double_vote_removes_the_voter_and_dissent_never_does() {
        let t = listed();
        let up = |x: u64| if x < P0 + 1_000 { "abc" } else { "abcd" };
        let end = P0 + DAY + 240;
        count(&t.c, P0, end, &up);
        assert_eq!(picks(&t.c).last().unwrap().1, "abc");
        let (ep, at) = (end - 5, end + 1);
        let chk = |who: &str, e: u64, r: u32, a: &setcert::VoteSig, b: &setcert::VoteSig| check_double_vote(&t.c, who, e, r, a, b, at, at).map_err(|e| e.to_string());
        // Dissent: b and c disagree. Neither can be accused of the other's vote.
        let (x, y) = ordered(ep, 0, vsig("b", ep, 0, "X", "p"), vsig("c", ep, 0, "Y", "p"));
        for who in ["b", "c"] { assert!(chk(who, ep, 0, &x, &y).unwrap_err().contains("not signed")); }
        // Changing one's vote in a later round is normal: no proof either.
        let (x, y) = ordered(ep, 0, vsig("b", ep, 0, "X", "p"), vsig("b", ep, 1, "Y", "p"));
        assert!(chk("b", ep, 0, &x, &y).unwrap_err().contains("not signed"));
        let one = vsig("b", ep, 0, "X", "p");
        assert!(chk("b", ep, 0, &one, &one).is_err(), "the same vote twice");
        // The real thing (also when only the parent differs), only in one order.
        let (x, y) = ordered(ep, 0, vsig("b", ep, 0, "X", "p"), vsig("b", ep, 0, "X", "q"));
        assert!(chk("b", ep, 0, &x, &y).is_ok() && chk("b", ep, 0, &y, &x).is_err());
        assert!(chk("c", ep, 0, &x, &y).is_err() && chk("b", ep + 1, 0, &x, &y).is_err() && chk("e", ep, 0, &x, &y).is_err());
        assert!(chk("b", P0 - 1, 0, &x, &y).is_err(), "legacy votes are no evidence");
        // Through the normal entry path, from anyone, unsigned; a second copy is refused.
        let _g = crate::tx::AsOfEpoch::set(Some(at));
        let e = LedgerEntry::SetCertDoubleVote { voter: "b".into(), vote_epoch: ep, round: 0, a: x, b: y, epoch: at };
        let bal = t.c.store.get_balance("b", hone_types::NATIVE_TOKEN);
        crate::tx::validate_and_apply(&t.c, &e, None).expect("evidence applies");
        assert_eq!(t.c.store.get_balance("b", hone_types::NATIVE_TOKEN), bal, "no balance is touched");
        let mut again = e.clone();
        if let LedgerEntry::SetCertDoubleVote { epoch, .. } = &mut again { *epoch += 1; }
        assert!(crate::tx::validate_and_apply(&t.c, &again, None).unwrap_err().to_string().contains("already"));
        // Out at the next pick; d steps up, and b is no standby either.
        count(&t.c, end + 1, end + ROTATE_EVERY, &|_| "abcd");
        let p = picks(&t.c).last().unwrap().clone();
        assert_eq!((p.0, p.1.as_str(), p.2.as_str()), (end + ROTATE_EVERY + hone_types::VOTER_SET_DELAY, "acd", ""));
        assert!(!listed_at(&t.c, p.0 + 1, "b") && voter_set_at(&t.c, p.0 + 1).quorum() == 2);
        // A new signed list (all four again) clears it: everyone votes, counting starts over.
        let v: Vec<String> = ["a", "b", "c", "d"].iter().map(|x| x.to_string()).collect();
        let f2 = p.0 + 1_000;
        { let _g = crate::tx::AsOfEpoch::set(Some(f2 - 300)); store_voter_set(&t.c, &v, &mkeys(&v), f2, 2).unwrap(); }
        assert!(voter_set_at(&t.c, f2 + 1).voters == v && !evicted(&t.c, f2, "b"));
        assert_eq!(voter_set_at(&t.c, f2).also.concat(), "acd", "the list before it hands over");
        count(&t.c, f2, f2 + 500, &|_| "abcd");
        assert_eq!(voter_set_at(&t.c, f2 + 900).voters.len(), 4);
        TEST_VOTER_SET_EPOCH.with(|c| c.set(None));
    }

    /// One epoch of real chains with real signatures. `mute` PROPoses but none of its votes or
    /// certificates leave its machine.
    fn one_epoch(nodes: &[Vs], eng: &mut [Engine], names: &[&str], cur: u64, act: u64, down: &dyn Fn(&str) -> bool, mute: Option<&str>) {
        for sub in 0..4u64 {
            let now = (cur - act) * 30_000 + sub * 7_500 + 1;
            let mut wire = Vec::new();
            for (i, who) in names.iter().enumerate() {
                if down(who) { continue; }
                let (c, e) = (&nodes[i].c, &mut eng[i]);
                let up = applied_upto(c);
                e.set_schedule(voter_schedule(c), up);
                e.set_vote_ceiling(up + hone_types::VOTER_SET_DELAY / 2);
                e.set_applied(up);
                let sign = |m: &str| hex::encode(mkey(who).sign(m.as_bytes()).to_bytes());
                let (new, rb) = voter_step(e, c, who, cur, now, 3, sub == 0 && cur % 2 == 0, &sign);
                wire.extend(new.into_iter().chain(rb).filter(|o| mute != Some(*who) || matches!(o, Out::P(_))).map(|o| (i, o)));
            }
            for (from, o) in wire { for (i, n) in nodes.iter().enumerate() {
                if i == from { continue; }
                let v = |w: &str, e: u64, m: &str, s: &str| keys_signed(&n.c, w, e, m, s, true);
                match o.clone() { Out::P(p) => { eng[i].on_prop(p, now, &v); } Out::V(x) => { eng[i].on_vote(x, &v); } Out::C(x) => { eng[i].on_cert(x, &v); } }
            } }
            for (i, n) in nodes.iter().enumerate() {
                eng[i].finalize();
                while let Some(x) = eng[i].final_cert(applied_upto(&n.c) + 1).cloned() {
                    assert!(scheduled_quorum_fails(&n.c, &x).is_none());
                    apply_final(&n.c, &x).unwrap();
                }
            }
        }
    }
    /// Votes count under the listed machine key only: an account key change, by the standby or
    /// anyone, can neither make other voters' PROPs unreadable nor hide a double vote.
    #[test]
    fn an_account_key_change_never_touches_votes_or_proofs() {
        let t = listed();
        let msg = "vote";
        let by = |k: &SigningKey| hex::encode(k.sign(msg.as_bytes()).to_bytes());
        assert!(keys_signed(&t.c, "d", P0 + 1, msg, &by(&mkey("d")), true));
        assert!(!keys_signed(&t.c, "d", P0 + 1, msg, &by(&t.keys["d:active"]), true), "not a vote key");
        assert!(keys_signed(&t.c, "d", P0 + 1, msg, &by(&t.keys["d:active"]), false), "still signs list changes");
        assert!(keys_signed(&t.c, "a", P0 - 1, msg, &by(&t.keys["a:active"]), true), "legacy epochs unchanged");
        let (a, b) = ordered(P0 + 5, 0, vsig("b", P0 + 5, 0, "X", "p"), vsig("b", P0 + 5, 0, "Y", "p"));
        t.c.apply_entry(&LedgerEntry::AccountUpdateKey { account: "b".into(), role: "active".into(),
            new_public_key: hex::encode(SigningKey::from_bytes(&[200; 32]).verifying_key().to_bytes()), epoch: P0 + 9, signed_by: "b".into() }).unwrap();
        assert!(check_double_vote(&t.c, "b", P0 + 5, 0, &a, &b, P0 + 10, P0 + 10).is_ok());
        TEST_VOTER_SET_EPOCH.with(|c| c.set(None));
    }
    /// One valid proof is one entry: no copies in another spelling, none dated elsewhere, one
    /// per voter proposed, and none once the voter is removed.
    #[test]
    fn copies_of_a_proof_never_crowd_out_other_entries() {
        let t = listed();
        let (ep, at) = (P0 + 5, P0 + 10);
        let (a, b) = ordered(ep, 0, vsig("b", ep, 0, "X", "p"), vsig("b", ep, 0, "Y", "p"));
        let ok = |a: &setcert::VoteSig, dated: u64| check_double_vote(&t.c, "b", ep, 0, a, &b, dated, at).is_ok();
        assert!(ok(&a, at) && ok(&a, at - 2));
        assert!(!ok(&a, u64::MAX - 5) && !ok(&a, at - 2_000));
        assert!(!ok(&setcert::VoteSig { sig: a.sig.to_uppercase(), ..a.clone() }, at));
        for epoch in at - 3..at { t.c.push_pending(LedgerEntry::SetCertDoubleVote { voter: "b".into(), vote_epoch: ep, round: 0, a: a.clone(), b: b.clone(), epoch }, None); }
        assert_eq!(due_hashes(&t.c, at + 1).len(), 1);
        store_eviction(&t.c, "b", ep).unwrap();
        assert!(due_hashes(&t.c, at + 1).is_empty());
        TEST_VOTER_SET_EPOCH.with(|c| c.set(None));
    }
    /// An hour spent catching up (hardly any votes counted for anyone) decides nothing: no pick
    /// in it, and it is no part of the 24 h. A removal still takes effect.
    #[test]
    fn a_catch_up_hour_decides_nothing() {
        let t = listed();
        let end = P0 + DAY + 240;
        count(&t.c, P0, end, &|x| if x < P0 + 1_000 { "abc" } else { "abcd" });
        let (n, before) = (picks(&t.c).len(), t.c.store.state_get(UPTIME_KEY).map(|b| serde_json::from_slice::<Uptime>(&b).unwrap().past));
        count(&t.c, end + 1, end + ROTATE_EVERY, &|x| if x % 20 == 0 { "bcd" } else { "" });
        let w: Uptime = serde_json::from_slice(&t.c.store.state_get(UPTIME_KEY).unwrap()).unwrap();
        assert!(w.thin && Some(w.past) == before && picks(&t.c).len() == n);
        store_eviction(&t.c, "c", end).unwrap();
        count(&t.c, end + ROTATE_EVERY + 1, end + 2 * ROTATE_EVERY, &|_| "");
        assert_eq!(picks(&t.c).last().unwrap().1, "abd");
        TEST_VOTER_SET_EPOCH.with(|c| c.set(None));
    }

    /// Under a list in force a name keeps its machine key, and a pending list cannot be replaced
    /// once votes may already run under it.
    #[test]
    fn a_listed_name_keeps_its_key_and_a_near_list_is_fixed() {
        let t = listed(); // a, b, c, d from P0
        let new = ["a", "b", "c", "d"];
        let change = |at: u64, from: u64, rekey: bool| {
            let v: Vec<String> = new.iter().map(|x| x.to_string()).collect();
            let mut k = mkeys(&v);
            if rekey { k.insert("b".into(), hex::encode(mkey("b, another machine").verifying_key().to_bytes())); }
            let m = setcert::voterset_message("hone-test", 2, from, &v, &k, &v);
            let sigs = new.iter().map(|w| (w.to_string(), hex::encode(t.keys[&format!("{w}:active")].sign(m.as_bytes()).to_bytes()))).collect();
            check_voter_set_change(&t.c, &v, &k, from, 2, &sigs, at).map(|_| ()).map_err(|e| e.to_string())
        };
        assert!(change(P0 + 10, P0 + 500, false).is_ok());
        assert!(change(P0 + 10, P0 + 500, true).unwrap_err().contains("under a new name"), "even signed by everyone");
        let v: Vec<String> = new.iter().map(|x| x.to_string()).collect();
        { let _g = crate::tx::AsOfEpoch::set(Some(P0 + 10)); store_voter_set(&t.c, &v, &mkeys(&v), P0 + 500, 1).unwrap(); }
        assert!(change(P0 + 379, P0 + 900, false).is_ok(), "121 epochs before it starts");
        assert!(change(P0 + 380, P0 + 900, false).unwrap_err().contains("too late"));
        assert!(change(P0 + 500, P0 + 900, false).is_ok(), "in force: changed like any list");
        TEST_VOTER_SET_EPOCH.with(|c| c.set(None));
    }

    /// nebra's case: a machine that keeps sealing (PROPosing) but whose votes never arrive is
    /// down as far as the vote is concerned. It is rotated out and the standby takes over.
    #[test]
    fn a_voter_that_seals_but_never_votes_is_rotated_out() {
        let pick = P0 + DAY + 2 * ROTATE_EVERY;
        let act = pick - 66;
        TEST_EPOCH.with(|c| c.set(Some(act)));
        let names = ["a", "b", "c", "d"];
        // abc active, d on standby; a votes until `act`, then only PROPoses.
        let nodes: Vec<Vs> = names.iter().map(|_| { let t = listed(); count(&t.c, P0, act - 1, &|x| if x < P0 + 1_000 { "abc" } else { "abcd" }); t }).collect();
        for n in &nodes {
            n.c.store.state_set(APPLIED_KEY, (act - 1).to_string().as_bytes()).unwrap();
            assert_eq!(picks(&n.c).last().map(|p| p.1.as_str()), Some("abc"));
        }
        let mut eng: Vec<Engine> = nodes.iter().map(|n| { let mut e = Engine::new("hone-test", act, vec![]); e.set_journal_from(Some(0)); e.set_schedule(voter_schedule(&n.c), act - 1); e }).collect();
        for cur in act..pick + 8 { one_epoch(&nodes, &mut eng, &names, cur, act, &|_| false, Some("a")); }
        for n in &nodes[1..] {
            let c: Cert = serde_json::from_slice(&n.c.store.state_get(&format!("{CERT_PREFIX}{:016x}", pick - 1)).unwrap()).unwrap();
            assert_eq!(c.content.reports.iter().map(|r| r.0.as_str()).collect::<String>(), "abcd", "a still seals");
            assert_eq!(c.content.voted.as_ref().unwrap().concat(), "bcd", "and does not vote");
            let f: serde_json::Value = serde_json::from_slice(&n.c.store.state_get(&format!("setcert_final:{}", pick - 1)).unwrap()).unwrap();
            assert_eq!(f["voted"], serde_json::json!(["b", "c", "d"]), "on record for who-signed questions");
            assert_eq!(picks(&n.c).last().unwrap(), &(pick + hone_types::VOTER_SET_DELAY, "bcd".into(), "a".into()));
        }
        TEST_EPOCH.with(|c| c.set(None));
        TEST_VOTER_SET_EPOCH.with(|c| c.set(None));
    }

    /// The whole path on real chains with real signatures: four machines, a (active) dead.
    /// b and c keep settling, the pick made 2 h ago brings d in, the handover epoch settles, and after it
    /// the chain even survives losing b.
    #[test]
    fn a_dead_voter_is_swapped_out_by_the_chain_itself() {
        let pick = P0 + DAY + ROTATE_EVERY; // a was down the whole hour before this pick
        let act = pick + hone_types::VOTER_SET_DELAY - 12;
        TEST_EPOCH.with(|c| c.set(Some(act)));
        let names = ["b", "c", "d"];
        // A day of uptime on record: abc active, d (down early that day) on standby.
        let nodes: Vec<Vs> = names.iter().map(|_| { let t = listed(); count(&t.c, P0, act - 1, &|x| if x < P0 + 1_000 { "abc" } else if x <= pick - ROTATE_EVERY { "abcd" } else { "bcd" }); t }).collect();
        for n in &nodes {
            n.c.store.state_set(APPLIED_KEY, (act - 1).to_string().as_bytes()).unwrap();
            assert_eq!((voter_set_at(&n.c, act).voters.concat(), voter_set_at(&n.c, act + 12).also.concat()), ("abc".into(), "abc".into()));
        }
        let mut eng: Vec<Engine> = nodes.iter().map(|n| { let mut e = Engine::new("hone-test", act, vec![]); e.set_journal_from(Some(0)); e.set_schedule(voter_schedule(&n.c), act - 1); e }).collect();
        let mut swapped = 0;
        for cur in act..act + 60 {
            one_epoch(&nodes, &mut eng, &names, cur, act, &|who| who == "b" && swapped > 0 && cur > swapped + 12, None); // b dies too, later
            for (i, n) in nodes.iter().enumerate() { if cur > act + 8 { assert!(applied_upto(&n.c) + 8 >= cur || names[i] == "b" && swapped > 0, "{} stalled at {} of {cur}", names[i], applied_upto(&n.c)); } }
            if swapped == 0 { if let Some(p) = picks(&nodes[1].c).iter().find(|p| p.1 == "bcd") { if cur > p.0 + 5 { swapped = cur; } } }
        }
        assert!(applied_upto(&nodes[1].c) > swapped + 20, "c and d settle without b");
        assert!(swapped > 0, "d took a's place: {:?}", picks(&nodes[1].c));
        assert_eq!(picks(&nodes[1].c), picks(&nodes[2].c));
        let up = applied_upto(&nodes[1].c).min(applied_upto(&nodes[2].c));
        for t in act..=up { assert_eq!(applied_link(&nodes[1].c, t).map(|x| x.0), applied_link(&nodes[2].c, t).map(|x| x.0), "epoch {t}"); }
        TEST_EPOCH.with(|c| c.set(None));
        TEST_VOTER_SET_EPOCH.with(|c| c.set(None));
    }

    #[test]
    fn the_voter_key_file_is_made_once_and_never_replaced() {
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("voter.key");
        std::fs::write(p.with_extension("tmp"), "stale").unwrap(); // a crash left this
        let k1 = crate::setcert_node::load_or_make_voter_key(&p).unwrap();
        let k2 = crate::setcert_node::load_or_make_voter_key(&p).unwrap();
        assert_eq!(k1.to_bytes(), k2.to_bytes(), "same key on every start");
        std::fs::write(&p, "not hex").unwrap();
        assert!(crate::setcert_node::load_or_make_voter_key(&p).is_err(), "corrupt: fail loud");
        assert_eq!(std::fs::read_to_string(&p).unwrap(), "not hex", "never overwritten");
        std::fs::write(&p, [0xffu8, 0xfe]).unwrap();
        assert!(crate::setcert_node::load_or_make_voter_key(&p).is_err(), "unreadable: fail, keep file");
    }
}

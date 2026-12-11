//! Decide-by certified entry sets (design 2026-11-09, Josh approved build order 15:40).
//!
//! Removes the commit-timing drift class: today each node commits its OWN pending pool at
//! each seal, so an entry heard a moment late lands one epoch later on that node and every
//! reward that reads it differs. From SET_CERT_EPOCH an epoch's entries are decided by the
//! reward voters (full-node clocks) and every node applies exactly the decided set:
//!
//! 1. PROP: at its quorum seal of epoch T a voter gossips the sorted hashes of the valid
//!    entries it holds that are due (e.epoch + d <= T) and not yet decided, plus d_report
//!    (its measured p99 propagation, in epochs).
//! 2. VOTE: once it holds every voter's PROP for T (or PROP_WAIT_MS passed with a quorum of
//!    them) a voter signs digest(T, round, H(content), prev): content = union of the held
//!    PROP hash lists minus hashes already decided on its chain, plus the PROP d_reports;
//!    prev = digest of the cert it builds on for T-1. Its prev for T is locked at its first
//!    vote. If no cert forms within RETRY_MS it re-votes the next round with the grown
//!    union (unions only grow, so honest voters converge).
//! 3. CERT: a quorum of votes on one digest (same rule as reward finalization: strict
//!    majority of voters, at least MIN_OPERATORS distinct operators).
//! 4. FINAL: cert(T) is final once a cert for T+1 names it as prev. Voters lock prev, so a
//!    quorum can only ever build on one cert per epoch and finality is unique.
//!
//! Liveness after lost messages (incident 2026-11-11: a 2.5-minute LAN outage at 08:00Z lost
//! the PROPs of 373081 on every voter; no cert ever formed and nothing after it could, since
//! each vote names the cert of T-1): a voter (re)proposes every sealed epoch it holds no PROP
//! for, votes from its first non-final epoch on (no fixed look-back), and re-broadcasts its
//! own PROPs, latest votes and chosen certs of stuck epochs. Its own PROPs and votes are
//! persisted before they are sent and restored after a restart, so it re-sends exactly what
//! it sent before instead of going silent or voting different content.
//!
//! Voter sets (voters-1211): until a VOTER_SET_CHANGE is in force an epoch's voters are the
//! legacy set (registered full-node clocks, simple majority). A change names a fixed list from
//! a future epoch on; from there the Byzantine quorum applies (bft_quorum: 3 of 4 survives one
//! lying or one down voter), a voter's prev lock only moves to a higher-round cert, voting
//! stays within VOTER_SET_DELAY/2 of what the node applied, and a node that learns a new set
//! drops what it judged with the old one. Every check uses the set of the epoch it is about.
//!
//! Nodes apply final epochs strictly in order, only with every body in hand (fetched by
//! hash over gossip when missing). Nothing is guessed: a node that lacks a cert or a body
//! waits. Time-based rules (PROP_WAIT_MS, RETRY_MS) affect liveness only, never which
//! state a node ends in.
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub const PROP_WAIT_MS: u64 = 6_000;
pub const RETRY_MS: u64 = 8_000;
pub const RELOCK_MS: u64 = 30_000;
/// PROP wait for an epoch already 3+ behind the tip (catch-up): long enough for every voter's
/// re-broadcast (REBROADCAST_MS = 10 s) to arrive, so a set is never built from a quorum of
/// PROPs while the missing one is merely in flight (its entries would go stale later).
pub const CATCHUP_PROP_WAIT_MS: u64 = 25_000;
pub const MIN_OPERATORS: usize = 2;
/// Recovery after votes were lost (2026-12-10: certs of 457137..457148 were final in memory
/// only, ahead of apply, when both voters restarted; their later votes chain on those lost
/// certs). Only for an epoch range the operator names (HONE_SETCERT_RECOVERY=<from>-<to>, on
/// every voter, once it is known no node holds the lost certs): an open epoch in it whose
/// parent chains to the last final epoch, stalled this long, may be voted by a voter floored
/// out of it, in a round above every round seen for it and above RECOVERY_ROUND + wall time /
/// RETRY_MS (rounds advance at most one per RETRY_MS), so never a second vote in one round.
/// While a range is set, orphan certs (not chaining to the last final epoch) are ignored.
pub const LOST_VOTE_STALL_EPOCHS: u64 = 20;
pub const RECOVERY_ROUND: u32 = 1 << 16;
pub const MAX_SET: usize = 2_000;
pub const D_MIN: u64 = 2;
/// Never above tx::STALE_WINDOW - 1: an entry is certified at its epoch + d and rejected as
/// stale beyond epoch + STALE_WINDOW (5), so d >= 6 rejects EVERY user entry. It was 10 and
/// the 2026-11-11 catch-up ratcheted d to 10 (lag reports inflated by restored backlog
/// entries): 2,557 entries were certified late and rejected.
pub const D_MAX: u64 = 4;
pub const D_START: u64 = 3;
pub const D_PERIOD: u64 = 120;
pub const D_DELAY: u64 = 60;

fn sha(s: &[u8]) -> String { hex::encode(Sha256::digest(s)) }

pub fn operator(id: &str) -> &str { id.split_once('@').map(|(o, _)| o).unwrap_or(id) }

/// Most voters a scheduled set may name (bounds every per-epoch loop and message).
pub const MAX_VOTERS: usize = 32;
/// Fewest voters a scheduled set may name: 4 is the smallest set that survives one lying
/// voter (and, separately, one voter down).
pub const MIN_SCHEDULED_VOTERS: usize = 4;
/// Byzantine quorum for a scheduled voter set of n: tolerates f = (n-1)/3 voters that lie
/// (equivocate, sign two certs) because any two quorums share f+1 voters, one of them honest.
/// n=4 -> 3, n=5 -> 4, n=7 -> 5. Liveness needs q voters up, so n=4 also survives one down.
pub fn bft_quorum(n: usize) -> usize { let f = n.saturating_sub(1) / 3; ((n + f) / 2 + 1).min(n.max(1)) }
/// What every voter-set change is signed over (sets sorted). `nonce` is the change's number
/// (1, 2, ...) and `current` the set it replaces, so a signature can never be replayed for
/// another change or carried over to a different history. `node_keys` (voter -> machine key)
/// is signed too: a quorum vouches for each listed voter's key, not just its name.
pub fn voterset_message(chain: &str, nonce: u64, from_epoch: u64, voters: &[String],
    node_keys: &std::collections::BTreeMap<String, String>, current: &[String]) -> String
{
    let h = |x: &[String]| { let mut v = x.to_vec(); v.sort(); v.dedup(); sha(v.join(",").as_bytes()) };
    let k: Vec<String> = node_keys.iter().map(|(v, k)| format!("{v}:{k}")).collect(); // BTreeMap: sorted
    format!("hone-voterset:{chain}:{nonce}:{from_epoch}:{}:{}:{}", h(voters), sha(k.join(",").as_bytes()), h(current))
}

/// The voters of an epoch. `bft` = a scheduled set (voters-1211): Byzantine quorum and a fixed
/// list. Otherwise the legacy set (the registered full-node clocks, simple majority).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VoterSet { pub voters: Vec<String>, pub bft: bool }
impl VoterSet {
    pub fn quorum(&self) -> usize {
        let n = self.voters.len();
        if self.bft { bft_quorum(n) } else { ((n * 51 + 99) / 100).max(2).min(n.max(1)) }
    }
    pub fn has(&self, v: &str) -> bool { self.voters.iter().any(|x| x == v) }
    /// A quorum of these voters among the signers, from at least MIN_OPERATORS operators.
    pub fn quorum_ok<'a>(&self, signers: impl IntoIterator<Item = &'a String>) -> bool {
        let mine: BTreeSet<&str> = signers.into_iter().filter(|v| self.has(v)).map(|v| v.as_str()).collect();
        let ops: BTreeSet<&str> = mine.iter().map(|v| operator(v)).collect();
        mine.len() >= self.quorum() && ops.len() >= MIN_OPERATORS.min(self.voters.len())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Prop { pub epoch: u64, pub voter: String, pub hashes: Vec<String>, pub d_report: u64, pub sig: String }

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct Content {
    /// Sorted, deduplicated entry hashes decided for the epoch.
    pub hashes: Vec<String>,
    /// (voter, d_report) of the PROPs the union was built from, sorted by voter.
    pub reports: Vec<(String, u64)>,
}
impl Content {
    pub fn hash(&self) -> String { sha(&serde_json::to_vec(self).unwrap_or_default()) }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Vote { pub epoch: u64, pub round: u32, pub voter: String, pub prev: String, pub content: Content, pub sig: String }

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Cert { pub epoch: u64, pub round: u32, pub prev: String, pub content: Content, pub votes: BTreeMap<String, String> }

pub fn digest(chain: &str, epoch: u64, round: u32, content_hash: &str, prev: &str) -> String {
    sha(format!("hone-setcert:{chain}:{epoch}:{round}:{content_hash}:{prev}").as_bytes())
}
pub fn prop_message(chain: &str, p: &Prop) -> String {
    let h = sha(&serde_json::to_vec(&(&p.hashes, p.d_report)).unwrap_or_default());
    format!("hone-setprop:{chain}:{}:{}:{h}", p.epoch, p.voter)
}
impl Vote { pub fn digest(&self, chain: &str) -> String { digest(chain, self.epoch, self.round, &self.content.hash(), &self.prev) } }
impl Cert { pub fn digest(&self, chain: &str) -> String { digest(chain, self.epoch, self.round, &self.content.hash(), &self.prev) } }

/// The prev of the first certified epoch.
pub fn genesis_prev(activation: u64) -> String { format!("genesis:{activation}") }

/// A quorum's signed statement that the listed bodies of the final cert of `epoch` (bound by
/// its content hash) are unavailable: nodes holding it apply that set without them, the same
/// everywhere (incident 2026-11-15: epoch 384535 certified 6 bodies no node held).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Unavail { pub epoch: u64, pub content_hash: String, pub hashes: Vec<String>, pub sigs: BTreeMap<String, String> }
pub fn unavail_message(chain: &str, epoch: u64, content_hash: &str, hashes: &[String]) -> String {
    format!("hone-setcert-unavail:{chain}:{epoch}:{content_hash}:{}", sha(hashes.join(",").as_bytes()))
}

/// Deterministic d schedule: median of the reports in the period, clamped, at most ±1 step.
pub fn next_d(cur: u64, reports: &[u64]) -> u64 {
    if reports.is_empty() { return cur; }
    let mut r = reports.to_vec();
    r.sort_unstable();
    let med = r[(r.len() - 1) / 2].clamp(D_MIN, D_MAX);
    if med > cur { cur + 1 } else if med < cur { cur - 1 } else { cur }
}

pub type Verify<'a> = &'a dyn Fn(&str, u64, &str, &str) -> bool; // (voter, epoch, message, sig)
pub type Sign<'a> = &'a dyn Fn(&str) -> String;
/// Own votes are signed locally; no need to re-verify them.
fn accept_own(_: &str, _: u64, _: &str, _: &str) -> bool { true }

#[derive(Default)]
struct VoteState { round: u32, prev: String, content: Content, at_ms: u64, prev_locked_at: u64 }

pub struct Engine {
    pub chain: String,
    pub activation: u64,
    /// Voter sets by first epoch: key 0 is the legacy set, later keys are scheduled sets
    /// (on-chain VoterSetChange). Every check uses the set of the epoch it is about.
    sets: BTreeMap<u64, VoterSet>,
    /// Never PROPose or vote above this epoch (the driver sets applied_upto + VOTER_SET_DELAY/2
    /// once scheduled sets are on), so finality can never run past a voter-set change this
    /// node has not applied yet.
    vote_ceiling: u64,
    props: BTreeMap<u64, BTreeMap<String, Prop>>,
    prop_first_ms: BTreeMap<u64, u64>,
    tallies: BTreeMap<String, (Vote, BTreeMap<String, String>)>,
    certs: BTreeMap<u64, BTreeMap<String, Cert>>,
    final_: BTreeMap<u64, Cert>,
    mine: BTreeMap<u64, VoteState>,
    /// After a restart: the last epoch this node applied and its final cert digest (from
    /// chain state). Finality and voting continue from it; certs before it are not needed.
    anchor: Option<(u64, String)>,
    /// A voter never votes again for an epoch at or below this (its own highest vote before a
    /// restart, kept outside the engine), so a restart can never make it vote twice, unless
    /// its own vote state for that epoch was restored (then it continues that state).
    vote_floor: u64,
    /// Never PROPose for an epoch at or below this (sync before submit, sign_guard.rs).
    prop_floor: u64,
    /// Epoch range the operator switched lost-vote recovery on for (LOST_VOTE_STALL_EPOCHS).
    recovery: Option<(u64, u64)>,
    /// This node's latest signed vote per epoch (re-broadcast and persisted).
    my_votes: BTreeMap<u64, Vote>,
    /// Current tip as the driver last saw it (only selects the PROP wait).
    tip: u64,
    /// Quorum certs received for epochs at or below our last final epoch that we never held
    /// as final (fetched with the "certs" request by a node whose applying lags: grouchly
    /// 373972 and nebra 373304 on 2026-11-11, by then outside every engine's final_ window).
    lag_pool: BTreeMap<u64, Vec<Cert>>,
    /// Final certs accepted from lag_pool as a chain from the applied anchor (see advance_lag).
    lag_final: BTreeMap<u64, Cert>,
    /// Restored own PROPs / votes naming bodies no longer held here: kept as state (this
    /// voter already signed them; peers keep them; its round state continues from them) but
    /// never re-sent, so they cannot carry unheld bodies into a cert (2026-11-15).
    hold_prop: BTreeSet<u64>,
    hold_vote: BTreeSet<u64>,
    /// Per epoch: hashes this voter leaves out of its vote because they were already
    /// certified in an earlier epoch (a fact of the chain: kept). Treated like decided hashes,
    /// so the PROP, the DA check and the vote all agree.
    skip: BTreeMap<u64, BTreeSet<String>>,
    /// Per epoch: bodies of a catch-up epoch still missing here past the DA wait. Replaced on
    /// every voter tick (never kept), so a body fetched later goes back into the vote and
    /// voters converge on what any of them holds (386176, 2026-11-16: sticky skips left each
    /// voter with its own subset and no two digests ever matched).
    skip_missing: BTreeMap<u64, BTreeSet<String>>,
}

impl Engine {
    pub fn new(chain: &str, activation: u64, mut voters: Vec<String>) -> Self {
        voters.sort(); voters.dedup();
        let sets = [(0, VoterSet { voters, bft: false })].into();
        Engine { chain: chain.into(), activation, sets, vote_ceiling: u64::MAX, props: Default::default(), prop_first_ms: Default::default(),
            tallies: Default::default(), certs: Default::default(), final_: Default::default(), mine: Default::default(),
            anchor: None, vote_floor: 0, prop_floor: 0, recovery: None, my_votes: Default::default(), tip: 0, lag_pool: Default::default(), hold_prop: BTreeSet::new(), hold_vote: BTreeSet::new(), lag_final: Default::default(), skip: Default::default(), skip_missing: Default::default() }
    }
    /// Leave `hashes` (already certified earlier) out of this voter's vote and PROP for `epoch`.
    pub fn set_skip(&mut self, epoch: u64, hashes: impl IntoIterator<Item = String>) {
        self.skip.entry(epoch).or_default().extend(hashes);
    }
    /// Replace the bodies left out of `epoch`'s vote for being missing here (empty clears).
    pub fn set_skip_missing(&mut self, epoch: u64, hashes: impl IntoIterator<Item = String>) {
        let s: BTreeSet<String> = hashes.into_iter().collect();
        if s.is_empty() { self.skip_missing.remove(&epoch); } else { self.skip_missing.insert(epoch, s); }
    }
    pub fn set_tip(&mut self, tip: u64) { self.tip = self.tip.max(tip); }
    /// This node's PROP for `epoch`, if it made one.
    pub fn own_prop(&self, me: &str, epoch: u64) -> Option<&Prop> { self.props.get(&epoch)?.get(me) }
    /// This node's latest vote for `epoch`.
    pub fn own_vote(&self, epoch: u64) -> Option<&Vote> { self.my_votes.get(&epoch) }
    /// Own PROPs and latest votes for epochs from `from` on (what a restart must restore).
    pub fn own_since(&self, me: &str, from: u64) -> (Vec<Prop>, Vec<Vote>) {
        let props = self.props.range(from..).filter_map(|(_, m)| m.get(me).cloned()).collect();
        let votes = self.my_votes.range(from..).map(|(_, v)| v.clone()).collect();
        (props, votes)
    }
    /// After a restart: reinstate this node's own PROPs and latest votes (persisted before
    /// they were sent). Votes re-enter the tally and the per-epoch vote state, so the node
    /// continues its rounds with the same locked prev instead of being silenced by the floor.
    pub fn restore_own(&mut self, props: Vec<Prop>, votes: Vec<Vote>) {
        for p in props {
            if p.epoch < self.activation { continue; }
            self.props.entry(p.epoch).or_default().entry(p.voter.clone()).or_insert(p);
        }
        for v in votes {
            if v.epoch < self.activation || self.final_.contains_key(&v.epoch) { continue; }
            self.mine.insert(v.epoch, VoteState { round: v.round, prev: v.prev.clone(), content: v.content.clone(), at_ms: 0, prev_locked_at: 0 });
            self.my_votes.insert(v.epoch, v.clone());
            let _ = self.on_vote(v, &accept_own);
        }
    }
    /// Restored own PROP / vote of `epoch` that must not be re-sent (bodies not held).
    pub fn hold_back(&mut self, prop_epochs: impl IntoIterator<Item = u64>, vote_epochs: impl IntoIterator<Item = u64>) {
        self.hold_prop.extend(prop_epochs);
        self.hold_vote.extend(vote_epochs);
    }
    pub fn resend_prop_ok(&self, epoch: u64) -> bool { !self.hold_prop.contains(&epoch) }
    pub fn resend_vote_ok(&self, epoch: u64) -> bool { !self.hold_vote.contains(&epoch) }
    /// A new vote of this run for `epoch` passed the data-availability check: send it.
    pub fn release_vote(&mut self, epoch: u64) { self.hold_vote.remove(&epoch); }
    /// Highest epoch this engine has voted for.
    pub fn max_voted(&self) -> Option<u64> { self.mine.keys().next_back().copied() }
    pub fn set_vote_floor(&mut self, epoch: u64) { self.vote_floor = self.vote_floor.max(epoch); }
    pub fn set_prop_floor(&mut self, epoch: u64) { self.prop_floor = self.prop_floor.max(epoch); }
    /// Resume after a restart from the last applied epoch and its final cert digest.
    pub fn resume(&mut self, epoch: u64, digest: String) {
        if epoch >= self.activation && self.last_final().map_or(true, |lf| lf < epoch) { self.anchor = Some((epoch, digest)); }
    }
    /// Digest of the final cert of `epoch` (in memory, or the resume anchor).
    fn final_digest(&self, epoch: u64) -> Option<String> {
        if let Some(c) = self.final_.get(&epoch) { return Some(c.digest(&self.chain)); }
        self.anchor.as_ref().filter(|(e, _)| *e == epoch).map(|(_, d)| d.clone())
    }
    /// The voter set in force for `epoch`.
    pub fn set_at(&self, epoch: u64) -> &VoterSet {
        self.sets.range(..=epoch).next_back().map(|(_, s)| s).unwrap_or_else(|| &self.sets[&0])
    }
    pub fn voters_at(&self, epoch: u64) -> &[String] { &self.set_at(epoch).voters }
    /// Replace the legacy set (key 0); scheduled sets stay.
    pub fn set_voters(&mut self, mut v: Vec<String>) { v.sort(); v.dedup(); self.sets.insert(0, VoterSet { voters: v, bft: false }); }
    /// Replace the scheduled sets (from_epoch, voters) with what the chain holds now. When a
    /// set is new here, every cert, vote and finality this node holds from its epoch - 1 on
    /// (above `applied`) was judged with the wrong set: all of it is dropped once and fetched
    /// again, so no finality computed before the schedule was known survives.
    pub fn set_schedule(&mut self, sched: impl IntoIterator<Item = (u64, Vec<String>)>, applied: u64) {
        let old: BTreeSet<u64> = self.sets.keys().copied().collect();
        self.sets.retain(|k, _| *k == 0);
        for (from, mut v) in sched {
            if from == 0 || v.is_empty() || v.len() > MAX_VOTERS { continue; }
            v.sort(); v.dedup();
            self.sets.insert(from, VoterSet { voters: v, bft: true });
        }
        let new_from = self.sets.keys().filter(|k| **k != 0 && !old.contains(k)).min().copied();
        if let Some(f) = new_from { self.purge_from(f.saturating_sub(1).max(applied.saturating_add(1))); }
    }
    fn purge_from(&mut self, from: u64) {
        self.final_.retain(|e, _| *e < from); self.lag_final.retain(|e, _| *e < from);
        self.certs.retain(|e, _| *e < from); self.lag_pool.retain(|e, _| *e < from);
        self.tallies.retain(|_, (v, _)| v.epoch < from);
    }
    pub fn set_vote_ceiling(&mut self, e: u64) { self.vote_ceiling = e; }
    pub fn quorum_at(&self, epoch: u64) -> usize { self.set_at(epoch).quorum() }
    fn is_voter(&self, v: &str, epoch: u64) -> bool { self.set_at(epoch).has(v) }
    /// A voter quorum of `epoch`'s set (with the operator spread) among these signers.
    pub fn quorum_signers(&self, epoch: u64, signers: &BTreeMap<String, String>) -> bool { self.quorum_ok(epoch, signers) }
    /// The hashes this voter's vote for `epoch` would carry now (PROP union plus other votes,
    /// minus decided): checked for data availability before it votes.
    pub fn vote_hashes(&self, epoch: u64) -> Option<Vec<String>> {
        let props = self.props.get(&epoch)?;
        let decided = self.decided(epoch);
        let mut hs: BTreeSet<String> = props.values().flat_map(|p| p.hashes.iter().cloned()).collect();
        for (v, _) in self.tallies.values().filter(|(v, _)| v.epoch == epoch) { hs.extend(v.content.hashes.iter().cloned()); }
        Some(hs.into_iter().filter(|h| !decided.contains(h)).take(MAX_SET).collect())
    }
    fn quorum_ok(&self, epoch: u64, signers: &BTreeMap<String, String>) -> bool { self.set_at(epoch).quorum_ok(signers.keys()) }

    pub fn final_cert(&self, epoch: u64) -> Option<&Cert> { self.final_.get(&epoch).or_else(|| self.lag_final.get(&epoch)) }

    /// Extend the lagging chain from the applied anchor (`epoch`, digest of its final cert):
    /// accept cert(t) for t = epoch+1, epoch+2, ... while a pooled cert of t names the
    /// previous accepted digest as prev AND a pooled cert of t+1 names cert(t) (the same
    /// finality rule as finalize: a cert is final once the next epoch's cert builds on it).
    /// Every cert in the pool already passed the quorum check in on_cert. Returns how many.
    pub fn advance_lag(&mut self, epoch: u64, digest: &str) -> usize {
        self.lag_final.retain(|k, _| *k > epoch);
        self.lag_pool.retain(|k, _| *k > epoch);
        let (mut t, mut prev) = match self.lag_final.iter().next_back() {
            Some((k, c)) if self.lag_final.len() as u64 == k - epoch => (*k + 1, c.digest(&self.chain)),
            _ => { self.lag_final.clear(); (epoch + 1, digest.to_owned()) }
        };
        let mut n = 0;
        loop {
            let Some(here) = self.lag_pool.get(&t) else { break };
            let named = |d: &str| self.lag_pool.get(&(t + 1)).is_some_and(|v| v.iter().any(|x| x.prev == d))
                || self.final_.get(&(t + 1)).is_some_and(|x| x.prev == d)
                || self.certs.get(&(t + 1)).is_some_and(|m| m.values().any(|x| x.prev == d));
            // Of the quorum certs building on `prev`, the one the next epoch's cert names.
            let Some(c) = here.iter().filter(|c| c.prev == prev).find(|c| named(&c.digest(&self.chain))).cloned() else { break };
            let d = c.digest(&self.chain);
            self.lag_final.insert(t, c);
            prev = d; t += 1; n += 1;
        }
        n
    }
    /// Forget every cert of `epoch` (final or not), so it is fetched again and re-checked
    /// against the voter set this node knows now (see setcert_node: scheduled sets).
    pub fn drop_certs(&mut self, epoch: u64) {
        self.final_.remove(&epoch); self.lag_final.remove(&epoch);
        self.certs.remove(&epoch); self.lag_pool.remove(&epoch);
    }
    pub fn last_final(&self) -> Option<u64> {
        let f = self.final_.keys().next_back().copied();
        match (f, self.anchor.as_ref().map(|a| a.0)) { (Some(x), Some(y)) => Some(x.max(y)), (x, y) => x.or(y) }
    }
    pub fn certs_at(&self, epoch: u64) -> usize { self.certs.get(&epoch).map(|m| m.len()).unwrap_or(0) }

    /// Hashes already decided on the chain this node builds on (final certs, plus the
    /// chosen cert of the newest non-final epochs back to the last final one).
    fn decided(&self, upto: u64) -> BTreeSet<String> {
        let mut s = BTreeSet::new();
        for c in self.final_.values() { s.extend(c.content.hashes.iter().cloned()); }
        let from = self.last_final().map(|e| e + 1).unwrap_or(self.activation);
        for e in from..upto { if let Some(c) = self.chosen(e) { s.extend(c.content.hashes.iter().cloned()); } }
        if let Some(k) = self.skip.get(&upto) { s.extend(k.iter().cloned()); }
        if let Some(k) = self.skip_missing.get(&upto) { s.extend(k.iter().cloned()); }
        s
    }

    /// The cert of `epoch` this node builds on: the final one, else the lowest (round, digest)
    /// of those chaining back to the last final epoch (else of all).
    pub fn chosen(&self, epoch: u64) -> Option<&Cert> {
        if let Some(c) = self.final_.get(&epoch) { return Some(c); }
        let m = self.certs.get(&epoch)?;
        // Scheduled (Byzantine) sets: build on the HIGHEST round (a lock only ever moves up),
        // so a cert a liar held back from an earlier round can never pull honest voters onto
        // a second branch (adversary review 1211).
        if self.set_at(epoch + 1).bft {
            return m.values().max_by(|a, b| a.round.cmp(&b.round).then_with(|| b.digest(&self.chain).cmp(&a.digest(&self.chain))));
        }
        if self.recovery.is_none() { return m.values().min_by_key(|c| (c.round, c.digest(&self.chain))); }
        if self.last_final().is_some_and(|lf| epoch <= lf) { return None; }
        // Recovery: certs chaining back to the last final epoch win over orphans (certs on a parent this
        // node does not hold, e.g. lost certs); with none linked, the old rule over all.
        let linked = self.linked_at(epoch);
        let pick = |keep: &dyn Fn(&String) -> bool| m.iter().filter(|(d, _)| keep(d))
            .min_by_key(|(d, c)| (c.round, (*d).clone())).map(|(_, c)| c);
        pick(&|d| linked.contains(d)).or_else(|| pick(&|_| true))
    }
    /// Digests of the certs of `epoch` that chain back to the last final epoch (any branch).
    /// ponytail: walks forward from the last final epoch per call (map keys are digests, so
    /// no hashing); cache it per tick if open epochs ever number in the hundreds.
    fn linked_at(&self, epoch: u64) -> BTreeSet<String> {
        let lf = self.last_final();
        if lf.is_some_and(|x| epoch <= x) { return self.final_digest(epoch).into_iter().collect(); }
        let mut parents: BTreeSet<String> = match lf {
            Some(x) => self.final_digest(x).into_iter().collect(),
            None => [genesis_prev(self.activation)].into(),
        };
        let mut t = lf.map_or(self.activation, |x| x + 1);
        loop {
            let here: BTreeSet<String> = self.certs.get(&t).map(|m| m.iter()
                .filter(|(_, c)| parents.contains(&c.prev)).map(|(d, _)| d.clone()).collect()).unwrap_or_default();
            if t >= epoch || here.is_empty() { return if t >= epoch { here } else { BTreeSet::new() }; }
            parents = here;
            t += 1;
        }
    }
    pub fn set_recovery(&mut self, range: Option<(u64, u64)>) { self.recovery = range; }
    /// May a voter of `epoch` move its prev lock from `locked` to `to`? Legacy sets: yes (the
    /// deadlock escape). Scheduled sets: only to a cert of a strictly higher round, so an
    /// honest voter never signs two prevs that a liar could each complete.
    fn may_relock(&self, epoch: u64, locked: &str, to: &str) -> bool {
        if !self.set_at(epoch).bft { return true; }
        let round = |d: &str| self.certs.get(&epoch.saturating_sub(1)).and_then(|m| m.get(d)).map(|c| c.round);
        matches!((round(locked), round(to)), (Some(a), Some(b)) if b > a)
    }
    fn prev_for(&self, epoch: u64) -> Option<String> {
        if epoch == self.activation { return Some(genesis_prev(self.activation)); }
        self.chosen(epoch - 1).map(|c| c.digest(&self.chain)).or_else(|| self.final_digest(epoch - 1))
    }

    pub fn propose(&mut self, me: &str, epoch: u64, mut hashes: Vec<String>, d_report: u64, now_ms: u64, sign: Sign) -> Option<Prop> {
        if !self.is_voter(me, epoch) || epoch < self.activation || epoch > self.vote_ceiling { return None; }
        // One PROP per voter and epoch: never replace one already sent (peers keep the first).
        if self.own_prop(me, epoch).is_some() { return None; }
        if epoch <= self.prop_floor { return None; }
        let decided = self.decided(epoch);
        hashes.retain(|h| !decided.contains(h));
        hashes.sort(); hashes.dedup(); hashes.truncate(MAX_SET);
        let mut p = Prop { epoch, voter: me.into(), hashes, d_report, sig: String::new() };
        p.sig = sign(&prop_message(&self.chain, &p));
        let _ = now_ms; // the PROP wait starts at the first PEER prop (on_prop), not our own
        self.props.entry(epoch).or_default().insert(me.into(), p.clone());
        Some(p)
    }

    /// The canonical empty PROP of a voter for a past `epoch` it holds no PROP for, even at or
    /// below its PROP floor (its own record was lost: restart, state swap). Byte-identical
    /// every time (no hashes, d_report = D_MIN; ed25519 signatures are deterministic), so
    /// making it again is never a second, different PROP. It names nothing, so it cannot carry
    /// a body anywhere; peers that still hold an earlier PROP of this voter keep that one.
    pub fn propose_canonical_empty(&mut self, me: &str, epoch: u64, sign: Sign) -> Option<Prop> {
        if !self.is_voter(me, epoch) || epoch < self.activation || epoch > self.vote_ceiling || self.final_.contains_key(&epoch) { return None; }
        if self.own_prop(me, epoch).is_some() { return None; }
        let mut p = Prop { epoch, voter: me.into(), hashes: Vec::new(), d_report: D_MIN, sig: String::new() };
        p.sig = sign(&prop_message(&self.chain, &p));
        self.props.entry(epoch).or_default().insert(me.into(), p.clone());
        Some(p)
    }

    pub fn on_prop(&mut self, p: Prop, now_ms: u64, verify: Verify) -> bool {
        if p.epoch < self.activation || !self.is_voter(&p.voter, p.epoch) || p.hashes.len() > MAX_SET { return false; }
        if !verify(&p.voter, p.epoch, &prop_message(&self.chain, &p), &p.sig) { return false; }
        let m = self.props.entry(p.epoch).or_default();
        if m.contains_key(&p.voter) { return false; }
        self.prop_first_ms.entry(p.epoch).or_insert(now_ms);
        m.insert(p.voter.clone(), p);
        true
    }

    /// Vote (or re-vote a later round) for `epoch` when the rules allow it.
    pub fn maybe_vote(&mut self, me: &str, epoch: u64, now_ms: u64, sign: Sign) -> Option<Vote> {
        if !self.is_voter(me, epoch) || epoch < self.activation || epoch > self.vote_ceiling || self.final_.contains_key(&epoch) { return None; }
        let lost = epoch <= self.vote_floor && !self.mine.contains_key(&epoch);
        if lost && !(self.recovery.is_some_and(|(a, b)| (a..=b).contains(&epoch)) && self.tip >= epoch + LOST_VOTE_STALL_EPOCHS && epoch > self.activation
            && (self.last_final() == Some(epoch - 1) || !self.linked_at(epoch - 1).is_empty())) { return None; }
        let props = self.props.get(&epoch)?;
        let all = self.voters_at(epoch).iter().all(|v| props.contains_key(v));
        let wait = if epoch + 3 <= self.tip { CATCHUP_PROP_WAIT_MS } else { PROP_WAIT_MS };
        let waited = now_ms.saturating_sub(*self.prop_first_ms.get(&epoch).unwrap_or(&now_ms)) >= wait;
        if !(all || (waited && props.keys().filter(|v| self.is_voter(v, epoch)).count() >= self.quorum_at(epoch))) { return None; }
        let decided = self.decided(epoch);
        let mut hs: BTreeSet<String> = props.values().flat_map(|p| p.hashes.iter().cloned()).collect();
        // Unions only grow: fold in what other voters already voted for this epoch.
        for (v, _) in self.tallies.values().filter(|(v, _)| v.epoch == epoch) { hs.extend(v.content.hashes.iter().cloned()); }
        let hashes: Vec<String> = hs.into_iter().filter(|h| !decided.contains(h)).take(MAX_SET).collect();
        let reports: Vec<(String, u64)> = props.values().map(|p| (p.voter.clone(), p.d_report)).collect();
        let content = Content { hashes, reports };
        let have_cert = if self.recovery.is_some() { !self.linked_at(epoch).is_empty() } else { self.certs_at(epoch) > 0 };
        // Highest round any voter has reached for this epoch. A voter behind it (late, or
        // restarted) joins that round at once with its union content; otherwise voters stuck
        // on different rounds with unchanged content would never meet on one digest.
        let r_seen = self.tallies.values().filter(|(v, _)| v.epoch == epoch).map(|(v, _)| v.round).max().unwrap_or(0);
        let (round, prev) = match self.mine.get(&epoch) {
            None => (if lost { (r_seen + 1).max(RECOVERY_ROUND.saturating_add((now_ms / RETRY_MS).min(1 << 30) as u32)) } else { r_seen }, self.prev_for(epoch)?),
            Some(st) if !have_cert && r_seen > st.round => (r_seen, st.prev.clone()),
            Some(st) => {
                if have_cert || now_ms.saturating_sub(st.at_ms) < RETRY_MS { return None; }
                // Prev stays locked; relock only to the chosen cert of T-1 (linked first)
                // after RELOCK_MS without progress (deadlock escape, see module docs).
                let mut prev = st.prev.clone();
                if let Some(p) = self.prev_for(epoch) {
                    if p != prev && now_ms.saturating_sub(st.prev_locked_at) >= RELOCK_MS && self.may_relock(epoch, &prev, &p) { prev = p; }
                }
                if content == st.content && prev == st.prev { return None; }
                (st.round + 1, prev)
            }
        };
        let locked_at = match self.mine.get(&epoch) { Some(st) if st.prev == prev => st.prev_locked_at, _ => now_ms };
        let mut v = Vote { epoch, round, voter: me.into(), prev: prev.clone(), content: content.clone(), sig: String::new() };
        v.sig = sign(&v.digest(&self.chain));
        self.mine.insert(epoch, VoteState { round, prev, content, at_ms: now_ms, prev_locked_at: locked_at });
        self.my_votes.insert(epoch, v.clone());
        let _ = self.on_vote(v.clone(), &accept_own);
        Some(v)
    }

    /// Tally a vote; returns a cert when this vote completes a quorum.
    pub fn on_vote(&mut self, v: Vote, verify: Verify) -> Option<Cert> {
        if v.epoch < self.activation || !self.is_voter(&v.voter, v.epoch) || v.content.hashes.len() > MAX_SET { return None; }
        let d = v.digest(&self.chain);
        if !verify(&v.voter, v.epoch, &d, &v.sig) { return None; }
        let entry = self.tallies.entry(d.clone()).or_insert_with(|| (v.clone(), BTreeMap::new()));
        entry.1.insert(v.voter.clone(), v.sig.clone());
        let (vote, sigs) = (entry.0.clone(), entry.1.clone());
        if !self.quorum_ok(vote.epoch, &sigs) { return None; }
        let cert = Cert { epoch: vote.epoch, round: vote.round, prev: vote.prev, content: vote.content, votes: sigs };
        if self.add_cert(cert.clone()) { Some(cert) } else { None }
    }

    /// Accept a cert from gossip (every signature checked).
    pub fn on_cert(&mut self, c: Cert, verify: Verify) -> bool {
        if c.epoch < self.activation || c.content.hashes.len() > MAX_SET { return false; }
        let d = c.digest(&self.chain);
        let good: BTreeMap<String, String> = c.votes.iter()
            .filter(|(v, s)| self.is_voter(v, c.epoch) && verify(v, c.epoch, &d, s)).map(|(a, b)| (a.clone(), b.clone())).collect();
        if !self.quorum_ok(c.epoch, &good) { return false; }
        let c = Cert { votes: good, ..c };
        // Behind our own finality and not held as final: keep it for a lagging applier.
        if self.last_final().is_some_and(|lf| c.epoch <= lf) && !self.final_.contains_key(&c.epoch) {
            let v = self.lag_pool.entry(c.epoch).or_default();
            if !v.iter().any(|x| x.digest(&self.chain) == d) && v.len() < 4 { v.push(c); }
            while self.lag_pool.len() > 8_192 { let k = *self.lag_pool.keys().next_back().unwrap(); self.lag_pool.remove(&k); }
            return true;
        }
        self.add_cert(c)
    }

    fn add_cert(&mut self, c: Cert) -> bool {
        let d = c.digest(&self.chain);
        let m = self.certs.entry(c.epoch).or_default();
        if m.contains_key(&d) { return false; }
        m.insert(d, c);
        true
    }

    /// Finalize every cert that a cert of the next epoch builds on. Returns them in order.
    pub fn finalize(&mut self) -> Vec<Cert> {
        let mut out = Vec::new();
        let mut e = self.last_final().map(|x| x + 1).unwrap_or(self.activation);
        loop {
            let Some(here) = self.certs.get(&e) else { break };
            let Some(next) = self.certs.get(&(e + 1)) else { break };
            let expected_prev = if e == self.activation { Some(genesis_prev(self.activation)) }
                else { self.final_digest(e - 1) };
            let pick = here.iter()
                .filter(|(_, c)| Some(&c.prev) == expected_prev.as_ref())
                .find(|(d, _)| next.values().any(|n| &n.prev == *d))
                .map(|(_, c)| c.clone());
            let Some(c) = pick else { break };
            self.final_.insert(e, c.clone());
            out.push(c);
            e += 1;
        }
        // Bound memory: drop working state far behind the last final epoch.
        if let Some(lf) = self.last_final() {
            let keep = lf.saturating_sub(16);
            self.props.retain(|k, _| *k >= keep);
            self.prop_first_ms.retain(|k, _| *k >= keep);
            self.certs.retain(|k, _| *k >= keep);
            self.mine.retain(|k, _| *k >= keep);
            self.my_votes.retain(|k, _| *k >= keep);
            self.tallies.retain(|_, (v, _)| v.epoch >= keep);
            self.skip.retain(|k, _| *k >= keep);
            self.skip_missing.retain(|k, _| *k >= keep);
            while self.final_.len() > 4_096 { let k = *self.final_.keys().next().unwrap(); self.final_.remove(&k); }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::VecDeque;

    // Deterministic xorshift for the harness.
    struct Rng(u64);
    impl Rng { fn next(&mut self) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 } }

    fn signer(me: &str) -> impl Fn(&str) -> String + '_ { move |m: &str| format!("{me}|{}", sha(m.as_bytes())) }
    fn verify(v: &str, _e: u64, m: &str, s: &str) -> bool { s == format!("{v}|{}", sha(m.as_bytes())) }

    #[derive(Clone)]
    enum Msg { P(Prop), V(Vote), C(Cert) }

    /// Voters see entries at different times and messages arrive in random order with
    /// random delays and drops (re-sent later); a non-voting observer follows by gossip.
    /// Every node must finalize the identical sequence of certs.
    fn run(seed: u64, voters: &[&str], epochs: u64, drop_pct: u64) -> Vec<Vec<(u64, String)>> {
        run_r(seed, voters, epochs, drop_pct, None)
    }

    /// `restart = Some((node, step))`: at `step` the node loses its engine and resumes from
    /// its last final epoch (as chain state holds it), then fetches final certs like the
    /// "certs" gossip request does.
    fn run_r(seed: u64, voters: &[&str], epochs: u64, drop_pct: u64, restart: Option<(usize, u64)>) -> Vec<Vec<(u64, String)>> {
        run_s(seed, voters, &[], &[], epochs, drop_pct, restart)
    }

    /// `voters`: everyone who ever votes (first legacy set = all of them unless `sched` names
    /// sets); `sched`: scheduled sets (from_epoch, voters) every node knows; `down`: indexes
    /// of voters that are off the whole run (send nothing, receive nothing).
    fn run_s(seed: u64, voters: &[&str], sched: &[(u64, &[&str])], down: &[usize], epochs: u64, drop_pct: u64,
        restart: Option<(usize, u64)>) -> Vec<Vec<(u64, String)>>
    {
        let act = 1_000;
        let vs: Vec<String> = voters.iter().map(|s| s.to_string()).collect();
        let n = vs.len() + 1; // + observer
        let schedule: Vec<(u64, Vec<String>)> = sched.iter().map(|(f, v)| (*f, v.iter().map(|x| x.to_string()).collect())).collect();
        let legacy: Vec<String> = schedule.iter().find(|(f, _)| *f == 0).map(|(_, v)| v.clone()).unwrap_or_else(|| vs.clone());
        let mk = || { let mut e = Engine::new("hone-test", act, legacy.clone()); e.set_schedule(schedule.clone(), 0); e };
        let mut eng: Vec<Engine> = (0..n).map(|_| mk()).collect();
        let mut rng = Rng(seed | 1);
        // queue of (deliver_at_ms, to, msg)
        let mut q: VecDeque<(u64, usize, Msg)> = VecDeque::new();
        let mut t = 0u64;
        let all_entries: Vec<Vec<String>> = (0..epochs).map(|e| (0..(rng.next() % 6)).map(|i| format!("e{e}-{i}")).collect()).collect();
        for step in 0..(epochs * 30 + 400) {
            t = step * 1_000;
            let epoch = act + step / 30;
            let phase = step % 30;
            if let Some((r, at)) = restart {
                if step == at {
                    let lf = eng[r].last_final().expect("restart after some finality");
                    let dg = eng[r].final_digest(lf).unwrap();
                    let mv = eng[r].max_voted().unwrap_or(0);
                    eng[r] = mk();
                    eng[r].resume(lf, dg);
                    eng[r].set_vote_floor(mv);
                    q.retain(|(_, to, _)| *to != r); // in-flight messages to it are lost
                }
                if step > at && step % 10 == 0 {
                    let (from, to) = (eng[r].last_final().unwrap_or(act) + 1, eng[(r + 1) % n].last_final().unwrap_or(0));
                    for e in from..=to.min(from + 31) {
                        if let Some(c) = eng[(r + 1) % n].final_cert(e).cloned() { q.push_back((t + 500, r, Msg::C(c))); }
                    }
                }
            }
            // Proposals at the seal (phase 5), each voter holding a random subset of due
            // entries (late gossip): what it misses it proposes at a later epoch.
            if phase == 5 && epoch < act + epochs {
                for (i, v) in vs.iter().enumerate() {
                    if down.contains(&i) { continue; }
                    let mut held = Vec::new();
                    for (k, es) in all_entries.iter().enumerate() {
                        let due = act + k as u64;
                        if due > epoch { continue; }
                        for h in es { if due + (rng.next() % 3) <= epoch { held.push(h.clone()); } }
                    }
                    let s = signer(v);
                    if let Some(p) = eng[i].propose(v, epoch, held, 3, t, &s) {
                        for j in 0..n { if j != i { q.push_back((t + rng.next() % 4_000, j, Msg::P(p.clone()))); } }
                    }
                }
            }
            // Deliver due messages in random order.
            let mut due: Vec<(u64, usize, Msg)> = Vec::new();
            let mut rest = VecDeque::new();
            while let Some(x) = q.pop_front() { if x.0 <= t { due.push(x) } else { rest.push_back(x) } }
            q = rest;
            while !due.is_empty() {
                let k = (rng.next() as usize) % due.len();
                let (_, to, m) = due.swap_remove(k);
                if down.contains(&to) { continue; }
                if rng.next() % 100 < drop_pct { q.push_back((t + 2_000 + rng.next() % 5_000, to, m)); continue; }
                match m {
                    Msg::P(p) => { eng[to].on_prop(p, t, &verify); }
                    Msg::V(v) => {
                        if let Some(c) = eng[to].on_vote(v, &verify) {
                            for j in 0..n { if j != to { q.push_back((t + rng.next() % 3_000, j, Msg::C(c.clone()))); } }
                        }
                    }
                    Msg::C(c) => { eng[to].on_cert(c, &verify); }
                }
            }
            for (i, v) in vs.iter().enumerate() {
                if down.contains(&i) { continue; }
                for e in act..=epoch {
                    let s = signer(v);
                    if let Some(vote) = eng[i].maybe_vote(v, e, t, &s) {
                        for j in 0..n { if j != i { q.push_back((t + rng.next() % 3_000, j, Msg::V(vote.clone()))); } }
                    }
                }
            }
            for e in eng.iter_mut() { e.finalize(); }
        }
        let _ = t;
        eng.iter().map(|e| e.final_.iter().map(|(k, c)| (*k, c.digest("hone-test"))).collect()).collect()
    }

    /// A node applies far behind its own finality (its final_ window long since moved on):
    /// fetched quorum certs are accepted only as a chain from its applied anchor, each named
    /// by the next; a competing quorum cert that no successor names is never accepted.
    #[test]
    fn lagging_applier_accepts_only_a_named_chain_of_fetched_certs() {
        let vs = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        let mk = |epoch: u64, round: u32, prev: &str, tag: &str| {
            let content = Content { hashes: vec![format!("{tag}{epoch}")], reports: vec![] };
            let d = digest("hone-test", epoch, round, &content.hash(), prev);
            let votes = vs.iter().map(|v| (v.clone(), format!("{v}|{}", sha(d.as_bytes())))).collect();
            Cert { epoch, round, prev: prev.to_owned(), content, votes }
        };
        // The real chain 1001..=1100 built on the applied anchor 1000.
        let anchor = "anchor-digest".to_string();
        let mut chainv = Vec::new();
        let mut prev = anchor.clone();
        for t in 1_001..=1_100 { let c = mk(t, 0, &prev, "h"); prev = c.digest("hone-test"); chainv.push(c); }
        let mut e = Engine::new("hone-test", 900, vs.clone());
        // Our own finality is far ahead (as if final_ moved on): resume anchor at 5000.
        e.resume(5_000, "far".into());
        // A competing quorum cert for 1001 that nobody builds on, plus the real chain.
        assert!(e.on_cert(mk(1_001, 1, &anchor, "x"), &verify));
        for c in &chainv { assert!(e.on_cert(c.clone(), &verify)); }
        let n = e.advance_lag(1_000, &anchor);
        assert_eq!(n, 99, "1001..1099 are final (1100 is not named yet)");
        assert_eq!(e.final_cert(1_001).unwrap().content.hashes[0], "h1001");
        assert!(e.final_cert(1_100).is_none());
        // Applying 1001..1050 then advancing again keeps the chain.
        let d1050 = chainv[49].digest("hone-test");
        assert_eq!(e.advance_lag(1_050, &d1050), 0, "nothing new: 1051..1099 stay accepted");
        assert!(e.final_cert(1_050).is_none() && e.final_cert(1_051).is_some() && e.final_cert(1_099).is_some());
        // The next cert arrives and names 1100: exactly one more becomes final.
        assert!(e.on_cert(mk(1_101, 0, &prev, "h"), &verify));
        assert_eq!(e.advance_lag(1_050, &d1050), 1);
        assert!(e.final_cert(1_100).is_some());
        // A forged cert without a quorum is refused at on_cert.
        let mut f = mk(1_101, 0, &prev, "h"); f.votes.retain(|k, _| k == "a");
        assert!(!e.on_cert(f, &verify));
    }

    #[test]
    fn restored_own_votes_are_resent_not_silenced_and_props_never_replaced() {
        let vs = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        let mut e = Engine::new("hone-test", 1_000, vs.clone());
        let sa = signer("a");
        let p = e.propose("a", 1_000, vec!["h1".into()], 3, 0, &sa).unwrap();
        assert!(e.propose("a", 1_000, vec!["h2".into()], 3, 1, &sa).is_none(), "one prop per epoch");
        for v in ["b", "c"] {
            let s = signer(v);
            let mut q = Engine::new("hone-test", 1_000, vs.clone());
            let pp = q.propose(v, 1_000, vec!["h1".into()], 3, 0, &s).unwrap();
            e.on_prop(pp, 0, &verify);
        }
        let v = e.maybe_vote("a", 1_000, 0, &sa).unwrap();
        // Restart: floor = 1000, own prop and vote restored.
        let (props, votes) = e.own_since("a", 1_000);
        assert_eq!((props.len(), votes.len()), (1, 1));
        let mut r = Engine::new("hone-test", 1_000, vs.clone());
        r.set_vote_floor(1_000);
        r.restore_own(props, votes);
        assert_eq!(r.own_prop("a", 1_000), Some(&p));
        assert_eq!(r.own_vote(1_000), Some(&v));
        // Without restore the floor silences it; with restore it holds its vote state.
        let mut silent = Engine::new("hone-test", 1_000, vs.clone());
        silent.set_vote_floor(1_000);
        assert!(silent.maybe_vote("a", 1_000, 99_000, &sa).is_none());
    }

    #[test]
    fn voters_recover_after_final_certs_and_their_old_votes_are_lost() {
        let (act, c) = (1_000, "hone-test");
        let names = ["a", "b"];
        let vs: Vec<String> = names.iter().map(|s| s.to_string()).collect();
        let props = |e: &mut Engine, upto: u64| for t in 1_001..=upto { for n in names {
            let mut q = Engine::new(c, act, vs.clone());
            e.on_prop(q.propose(n, t, vec![], 2, 0, &signer(n)).unwrap(), 0, &verify);
        } };
        // Before the restart both voted 1_001 and 1_002 (final in memory only, lost) and 1_003
        // round 0 on the lost cert of 1_002; applied state ends at 1_000; floors are 1_003.
        let old: Vec<Vote> = names.iter().map(|n| {
            let mut v = Vote { epoch: 1_003, round: 0, voter: n.to_string(), prev: "lost".into(), content: Content::default(), sig: String::new() };
            v.sig = signer(n)(&v.digest(c)); v
        }).collect();
        let mut eng: Vec<Engine> = (0..2).map(|i| {
            let mut e = Engine::new(c, act, vs.clone());
            e.resume(1_000, "d1000".into());
            e.set_vote_floor(1_003);
            e.restore_own(vec![], vec![old[i].clone()]);
            e.on_vote(old[1 - i].clone(), &verify);
            props(&mut e, 1_005);
            e
        }).collect();
        assert_eq!(eng[0].certs_at(1_003), 1, "the orphan cert of 1_003 is back");
        // Recovery off, or not stalled long enough: floored out, as before.
        eng[0].set_recovery(Some((1_001, 1_003)));
        eng[0].set_tip(1_010);
        assert!(eng[0].maybe_vote("a", 1_001, 1, &signer("a")).is_none(), "not stalled");
        eng[0].set_recovery(None);
        for e in eng.iter_mut() { e.set_tip(1_040); }
        assert!(eng[0].maybe_vote("a", 1_001, 1, &signer("a")).is_none(), "recovery off");
        eng[0].set_recovery(Some((1_002, 1_003)));
        assert!(eng[0].maybe_vote("a", 1_001, 1, &signer("a")).is_none(), "outside the range");
        for e in eng.iter_mut() { e.set_recovery(Some((1_001, 1_003))); }
        let mut now = 1;
        for _ in 0..12 {
            now += 40_000;
            for i in 0..2 { for t in 1_001..=1_005 {
                if let Some(v) = eng[i].maybe_vote(names[i], t, now, &signer(names[i])) { eng[1 - i].on_vote(v, &verify); }
            } }
            for e in eng.iter_mut() { e.finalize(); }
        }
        for e in &eng { assert!(e.last_final() >= Some(1_004), "finality resumed: {:?}", e.last_final()); }
        let c1 = eng[0].final_cert(1_001).unwrap().clone();
        assert!(c1.round >= RECOVERY_ROUND, "a lost vote is replaced only in a later round");
        assert_eq!(c1.prev, "d1000");
        let c2 = eng[0].final_cert(1_002).unwrap().clone();
        assert!(c2.round >= RECOVERY_ROUND && c2.prev == c1.digest(c), "second lost epoch chains on the first");
        let c3 = eng[0].final_cert(1_003).unwrap().clone();
        assert_eq!(c3.prev, c2.digest(c), "1_003 relocked onto the new 1_002");
        assert!(c3.round >= 1, "never round 0 again");
        for t in 1_001..=1_004 {
            assert_eq!(eng[0].final_cert(t).unwrap().digest(c), eng[1].final_cert(t).unwrap().digest(c));
        }
    }

    #[test]
    fn all_nodes_finalize_identical_sets_under_random_gossip() {
        for seed in [1u64, 7, 42, 99, 1234, 98765] {
            for voters in [&["josh", "natoshisakamoto", "shindevlin"][..], &["natoshisakamoto", "shindevlin"][..]] {
                let fin = run(seed, voters, 40, 15);
                assert!(fin[0].len() >= 30, "seed {seed}: liveness, only {} final", fin[0].len());
                for (i, f) in fin.iter().enumerate() {
                    let common = fin[0].len().min(f.len());
                    assert_eq!(&fin[0][..common], &f[..common], "seed {seed} node {i} diverged");
                }
            }
        }
    }

    #[test]
    fn a_restarted_voter_resumes_from_its_last_applied_epoch() {
        for seed in [3u64, 11, 77, 512, 4096] {
            let fin = run_r(seed, &["josh", "natoshisakamoto", "shindevlin"], 40, 10, Some((2, 300)));
            let base: BTreeMap<u64, String> = fin[0].iter().cloned().collect();
            let after: Vec<&(u64, String)> = fin[2].iter().filter(|(e, _)| *e > 1_000 + 12).collect();
            assert!(after.len() >= 20, "seed {seed}: restarted voter finalized only {}", after.len());
            for (e, d) in after { assert_eq!(base.get(e), Some(d), "seed {seed}: restarted voter diverged at {e}"); }
            assert!(fin[0].len() >= 30, "seed {seed}: others kept going");
        }
    }

    #[test]
    fn every_entry_is_decided_exactly_once() {
        let act = 1_000;
        let vs = vec!["a".to_string(), "b".to_string()];
        let mut e = Engine::new("c", act, vs.clone());
        let (sa, sb) = (signer("a"), signer("b"));
        for ep in act..act + 3 {
            let hs = vec![format!("x{ep}"), "dup".to_string()];
            let pa = e.propose("a", ep, hs.clone(), 3, 0, &sa).unwrap();
            let _ = pa;
            let mut pb = Prop { epoch: ep, voter: "b".into(), hashes: hs.clone(), d_report: 3, sig: String::new() };
            pb.hashes.sort();
            pb.sig = sb(&prop_message("c", &pb));
            assert!(e.on_prop(pb, 0, &verify));
            let va = e.maybe_vote("a", ep, 0, &sa).unwrap();
            let mut vb = va.clone(); vb.voter = "b".into(); vb.sig = sb(&vb.digest("c"));
            assert!(e.on_vote(vb, &verify).is_some());
            e.finalize();
        }
        let all: Vec<String> = (act..act + 2).flat_map(|k| e.final_cert(k).unwrap().content.hashes.clone()).collect();
        assert_eq!(all.iter().filter(|h| *h == "dup").count(), 1, "decided once, later epochs exclude it");
    }

    #[test]
    fn one_operator_cannot_certify_and_forged_votes_fail() {
        let mut e = Engine::new("c", 10, vec!["josh".into(), "josh@aa".into(), "shin".into()]);
        let mut v = Vote { epoch: 10, round: 0, voter: "josh".into(), prev: genesis_prev(10), content: Content::default(), sig: String::new() };
        v.sig = signer("josh")(&v.digest("c"));
        assert!(e.on_vote(v.clone(), &verify).is_none());
        let mut v2 = v.clone(); v2.voter = "josh@aa".into(); v2.sig = signer("josh@aa")(&v2.digest("c"));
        assert!(e.on_vote(v2, &verify).is_none(), "two seats of one operator are not a quorum");
        let mut f = v.clone(); f.voter = "shin".into(); f.sig = "shin|bogus".into();
        assert!(e.on_vote(f, &verify).is_none());
    }

    // ── Scheduled voter sets (voters-1211) ───────────────────────────────────────────

    #[test]
    fn bft_quorum_survives_one_liar_and_keeps_liveness() {
        assert_eq!((1..=8).map(bft_quorum).collect::<Vec<_>>(), vec![1, 2, 2, 3, 4, 4, 5, 6]);
        for n in 1..=MAX_VOTERS {
            let (q, f) = (bft_quorum(n), (n - 1) / 3);
            assert!(2 * q >= n + f + 1, "n={n}: two quorums share an honest voter");
            assert!(n - q >= f, "n={n}: f voters down still leaves a quorum");
        }
    }

    fn sv(v: &[&str]) -> Vec<String> { v.iter().map(|x| x.to_string()).collect() }
    fn vote(e: u64, who: &str, hashes: &[&str]) -> Vote {
        let content = Content { hashes: sv(hashes), reports: vec![] };
        let mut v = Vote { epoch: e, round: 0, voter: who.into(), prev: genesis_prev(10), content, sig: String::new() };
        v.sig = signer(who)(&v.digest("c"));
        v
    }

    /// The reason scheduled sets use the Byzantine quorum: a voter that signs two different
    /// sets for one epoch. With 3 voters at the legacy 2-of-3, it makes two certs (a fork the
    /// moment each gets built on). With 4 at 3-of-4 it can only complete one of them.
    #[test]
    fn an_equivocating_voter_cannot_certify_two_sets() {
        let mut legacy = Engine::new("c", 10, sv(&["a", "b", "m"]));
        for v in [vote(10, "a", &["x"]), vote(10, "m", &["x"]), vote(10, "b", &["y"]), vote(10, "m", &["y"])] { legacy.on_vote(v, &verify); }
        assert_eq!(legacy.certs_at(10), 2, "legacy 2-of-3: the liar completes both");
        let mut bft = Engine::new("c", 10, sv(&["a", "b", "m"]));
        bft.set_schedule([(10, sv(&["a", "b", "c", "m"]))], 0);
        for v in [vote(10, "a", &["x"]), vote(10, "c", &["x"]), vote(10, "m", &["x"]), vote(10, "b", &["y"]), vote(10, "m", &["y"])] { bft.on_vote(v, &verify); }
        assert_eq!(bft.certs_at(10), 1, "3-of-4: only one set can be certified");
    }

    /// Voters retired by a change no longer count from its epoch; added ones do. Before it,
    /// the legacy set and rule stand, so turning this on changes nothing until a change lands.
    #[test]
    fn retired_voters_stop_counting_at_the_change_epoch() {
        let mut e = Engine::new("c", 10, sv(&["a", "b", "c"]));
        e.set_schedule([(20, sv(&["a", "b", "d"]))], 0);
        assert_eq!((e.quorum_at(19), e.quorum_at(20)), (2, 2));
        e.on_vote(vote(19, "a", &[]), &verify);
        assert!(e.on_vote(vote(19, "c", &[]), &verify).is_some(), "c still votes at 19");
        e.on_vote(vote(20, "a", &[]), &verify);
        assert!(e.on_vote(vote(20, "c", &[]), &verify).is_none(), "c is retired at 20");
        assert!(e.on_vote(vote(20, "d", &[]), &verify).is_some(), "d is added at 20");
        assert!(e.propose("c", 20, vec![], 3, 0, &signer("c")).is_none());
        assert!(e.propose("d", 19, vec![], 3, 0, &signer("d")).is_none());
        // A gossiped cert of 20 signed by retired voters is refused.
        let mut f = Engine::new("c", 10, sv(&["a", "b", "c"]));
        f.set_schedule([(20, sv(&["a", "b", "d"]))], 0);
        let v1 = vote(20, "b", &[]); let v2 = vote(20, "c", &[]);
        let forged = Cert { epoch: 20, round: 0, prev: v1.prev.clone(), content: v1.content.clone(),
            votes: [("b".to_string(), v1.sig), ("c".to_string(), v2.sig)].into() };
        assert!(!f.on_cert(forged, &verify));
    }

    fn cert_at(e: u64, round: u32, prev: &str, hashes: &[&str], who: &[&str]) -> Cert {
        let content = Content { hashes: sv(hashes), reports: vec![] };
        let d = digest("c", e, round, &content.hash(), prev);
        Cert { epoch: e, round, prev: prev.into(), content, votes: who.iter().map(|w| (w.to_string(), signer(w)(&d))).collect() }
    }

    /// Adversary 1211 #1: a liar holds back a round-0 cert X0 while round-1 cert X1 goes
    /// public; honest voters lock T+1 on X1. Under a scheduled set they never move to X0
    /// (lower round), so the liar cannot get honest signatures on two prevs.
    #[test]
    fn a_held_back_lower_round_cert_never_moves_an_honest_lock() {
        let mut e = Engine::new("c", 10, sv(&["a", "b", "m"]));
        e.set_schedule([(10, sv(&["a", "b", "d", "m"]))], 0);
        let g = genesis_prev(10);
        let x1 = cert_at(10, 1, &g, &["x"], &["a", "b", "m"]);
        assert!(e.on_cert(x1.clone(), &verify));
        e.on_prop(Prop { epoch: 11, voter: "b".into(), hashes: vec![], d_report: 3, sig: signer("b")(&prop_message("c", &Prop { epoch: 11, voter: "b".into(), hashes: vec![], d_report: 3, sig: String::new() })) }, 0, &verify);
        e.propose("a", 11, vec![], 3, 0, &signer("a"));
        e.on_prop(Prop { epoch: 11, voter: "d".into(), hashes: vec![], d_report: 3, sig: signer("d")(&prop_message("c", &Prop { epoch: 11, voter: "d".into(), hashes: vec![], d_report: 3, sig: String::new() })) }, 0, &verify);
        let v = e.maybe_vote("a", 11, 10_000, &signer("a")).expect("a votes 11");
        assert_eq!(v.prev, x1.digest("c"));
        let x0 = cert_at(10, 0, &g, &["y"], &["a", "b", "m"]);
        assert!(e.on_cert(x0.clone(), &verify));
        assert_eq!(e.chosen(10).unwrap().digest("c"), x1.digest("c"), "highest round stays chosen");
        for t in [10_000 + RELOCK_MS + RETRY_MS, 10_000 + 3 * RELOCK_MS] {
            if let Some(v) = e.maybe_vote("a", 11, t, &signer("a")) { assert_eq!(v.prev, x1.digest("c"), "lock moved down"); }
        }
    }

    /// Adversary 1211 #3: finality a node computed before it knew a scheduled set is dropped
    /// when the set arrives (and fetched again), never kept.
    #[test]
    fn learning_a_schedule_drops_finality_judged_with_the_old_set() {
        let mut e = Engine::new("c", 10, sv(&["a", "b", "c"]));
        let g = genesis_prev(10);
        let c10 = cert_at(10, 0, &g, &["p"], &["a", "b"]);
        let c11 = cert_at(11, 0, &c10.digest("c"), &["q"], &["a", "b"]);
        let c12 = cert_at(12, 0, &c11.digest("c"), &[], &["a", "b"]);
        for c in [c10, c11, c12] { assert!(e.on_cert(c, &verify)); }
        e.finalize();
        assert!(e.final_cert(11).is_some());
        e.set_schedule([(12, sv(&["a", "b", "c", "d"]))], 10);
        assert!(e.final_cert(10).is_some(), "applied-and-before untouched");
        assert!(e.final_cert(11).is_none() && e.certs_at(12) == 0, "11 was final only by a 2-signer cert of 12");
        e.set_schedule([(12, sv(&["a", "b", "c", "d"]))], 10);
        assert_eq!(e.final_cert(10).map(|c| c.epoch), Some(10), "a known schedule purges nothing again");
    }

    /// Adversary 1211 (forgery #2): finality never outruns apply by more than the ceiling.
    #[test]
    fn the_vote_ceiling_stops_props_and_votes_above_it() {
        let mut e = Engine::new("c", 10, sv(&["a", "b", "c"]));
        e.set_vote_ceiling(11);
        assert!(e.propose("a", 12, vec![], 3, 0, &signer("a")).is_none());
        assert!(e.propose_canonical_empty("a", 12, &signer("a")).is_none());
        assert!(e.propose("a", 11, vec![], 3, 0, &signer("a")).is_some());
    }

    /// Simulated gossip: 3 legacy voters, then a 4th added at 1015 (3-of-4). One of the old
    /// voters is down the whole run (nebra today): the chain keeps finalizing before and after
    /// the change, and every live node finalizes the same certs.
    #[test]
    fn one_voter_down_never_stalls_across_a_voter_set_change() {
        for seed in [3u64, 11, 77, 2024] {
            let fin = run_s(seed, &["a", "b", "c", "d"], &[(0, &["a", "b", "c"]), (1_015, &["a", "b", "c", "d"])], &[2], 40, 10, None);
            let live: Vec<&Vec<(u64, String)>> = fin.iter().enumerate().filter(|(i, _)| *i != 2).map(|(_, f)| f).collect();
            assert!(live[0].iter().any(|(e, _)| *e >= 1_030), "seed {seed}: finality crossed the change, got {}", live[0].len());
            for f in &live { let k = live[0].len().min(f.len()); assert_eq!(&live[0][..k], &f[..k], "seed {seed} diverged"); }
        }
    }

    /// Two of four down: no quorum, so nothing past the change is final, and nothing forks.
    #[test]
    fn two_of_four_down_stalls_safely() {
        let fin = run_s(5, &["a", "b", "c", "d"], &[(0, &["a", "b"]), (1_005, &["a", "b", "c", "d"])], &[2, 3], 20, 0, None);
        for (i, f) in fin.iter().enumerate() {
            if i == 2 || i == 3 { continue; }
            assert!(f.iter().any(|(e, _)| *e >= 1_002), "node {i}: legacy a+b finalized before the change");
            assert!(f.iter().all(|(e, _)| *e < 1_005), "node {i} finalized without a quorum");
        }
    }

    /// A voter that is behind (restarts mid-run and fetches certs) catches up under a
    /// scheduled set and agrees with the others.
    #[test]
    fn a_lagging_voter_catches_up_under_a_scheduled_set() {
        let fin = run_s(9, &["a", "b", "c", "d"], &[(1_003, &["a", "b", "c", "d"])], &[], 40, 10, Some((3, 400)));
        // The restarted node holds finality only from where it resumed: compare shared epochs.
        let base: BTreeMap<u64, String> = fin[0].iter().cloned().collect();
        for f in &fin { for (e, d) in f { if let Some(b) = base.get(e) { assert_eq!(b, d, "epoch {e} diverged"); } } }
        assert!(fin[3].iter().any(|(e, _)| *e >= 1_025), "restarted voter caught up: {}", fin[3].len());
    }

    #[test]
    fn d_schedule_is_bounded_and_slow() {
        assert_eq!(next_d(3, &[9, 9, 9]), 4);
        assert_eq!(next_d(3, &[1, 1]), 2);
        assert_eq!(next_d(2, &[0]), 2);
        assert_eq!(next_d(D_MAX, &[50]), D_MAX);
        assert_eq!(next_d(10, &[50]), 9, "a stored d above the cap steps down");
        assert_eq!(next_d(5, &[]), 5);
        assert_eq!(next_d(4, &[2, 4, 9]), 4);
    }
}

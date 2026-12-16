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
//! double-voting or one down voter), the lock rules of Engine::strict_vote apply, voting
//! stays within VOTER_SET_DELAY/2 of what the node applied, and a node that learns a new set
//! drops what it judged with the old one. Every check uses the set of the epoch it is about.
//!
//! Of a list of exactly 4, three are active (2 of them settle an epoch) and the fourth is on
//! standby, picked hourly by who voted (Content::voted, setcert_apply::track_voters). The standby's
//! votes are kept beside the others and never counted. Two words are kept apart everywhere:
//! a DISSENTING vote is one vote that differs from the decision: normal, shown, no consequence;
//! a CONFLICTING DOUBLE VOTE is one voter signing two different votes for the same epoch and
//! round: proven by its own two signatures, and the only thing that removes a voter.
//! A voter that breaks the lock rules without signing one round twice leaves no such proof; if
//! that (with a network split) ever splits the chain, every node that sees it raises an alarm.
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
/// Stall recovery (incident 2026-12-10/11: certs of 457137..457148 were final in memory only,
/// ahead of apply, when both voters restarted; their own votes were journaled only from the
/// last FINAL epoch, so the restart lost them and the floor blocked those epochs forever).
///
/// A voter may sign for an epoch at or below its vote floor (it signed something at or after
/// it before) only when one of these holds, checked in this order:
///  1. its own vote state for the epoch was restored from its journal (byte-identical re-send);
///  2. a cert or vote it holds carries its own signature for the epoch: it ADOPTS that vote
///     (the same bytes it signed before, collected back from peers) and continues from it;
///  3. its journal proves it never signed the epoch: the journal covers every own vote from
///     `journal_from` on (written and fsynced before anything is sent), so a missing entry at
///     or above it is proof; any sign of a vote the journal does not hold voids the proof;
///  4. the operator approved recovery for a range holding the epoch (`hone-node recover run`,
///     checked by recovery_check: never a finalized or applied epoch, only from the head,
///     only after a stall), the epoch's parent chains to the last final epoch, and the stall
///     lasted LOST_VOTE_STALL_EPOCHS: it votes in a round above every round seen and above
///     RECOVERY_ROUND + wall time / RETRY_MS, so never a second vote in a round it used.
/// Otherwise it refuses (the floor rule, unchanged).
pub const LOST_VOTE_STALL_EPOCHS: u64 = 20;
pub const RECOVERY_ROUND: u32 = 1 << 16;
/// First epoch of the first scheduled set: wait this long after its first PROP, so every
/// certificate of the last legacy epoch has been gossiped (see strict_prev).
pub const HANDOVER_WAIT_MS: u64 = 60_000;
/// Longest range one recovery may name.
pub const RECOVERY_MAX_EPOCHS: u64 = 256;
/// Own votes kept (memory and journal) at most this many epochs; older ones void the
/// journal's proof below them (an apply halt that long falls back to the floor rule).
pub const OWN_VOTES_KEEP_MAX: usize = 4_096;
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
/// Fewest voters a scheduled set may name: 4 is the smallest set that survives one double-voting
/// voter (and, separately, one voter down).
pub const MIN_SCHEDULED_VOTERS: usize = 4;
/// Byzantine quorum for a scheduled voter set of n: tolerates f = (n-1)/3 voters that
/// double-vote (sign two certs) because any two quorums share f+1 voters, one of them honest.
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
///
/// `standby`: listed voters that are not active. They may PROP (empty, for the uptime count)
/// and their votes are kept beside the active ones as corroboration, never counted.
/// `also`: only at the first epoch of a new active set: the set before it. That epoch needs a
/// quorum of BOTH, because two different 2-of-3 sets can have quorums that share nobody.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VoterSet { pub voters: Vec<String>, pub bft: bool, pub standby: Vec<String>, pub also: Vec<String> }
impl From<Vec<String>> for VoterSet {
    /// A scheduled set in which everyone listed is active.
    fn from(mut voters: Vec<String>) -> Self { voters.sort(); voters.dedup(); VoterSet { voters, bft: true, ..Default::default() } }
}
impl VoterSet {
    pub fn quorum(&self) -> usize {
        let n = self.voters.len();
        if self.bft { bft_quorum(n) } else { ((n * 51 + 99) / 100).max(2).min(n.max(1)) }
    }
    /// Does this voter's vote count towards a quorum?
    pub fn has(&self, v: &str) -> bool { self.voters.iter().chain(&self.also).any(|x| x == v) }
    /// Counted voters and standbys.
    pub fn listed(&self, v: &str) -> bool { self.has(v) || self.standby.iter().any(|x| x == v) }
    pub fn all(&self) -> BTreeSet<&String> { self.voters.iter().chain(&self.also).chain(&self.standby).collect() }
    /// A quorum of these voters among the signers, from at least MIN_OPERATORS operators (and
    /// one of the set before it, too, at a handover).
    pub fn quorum_ok<'a>(&self, signers: impl IntoIterator<Item = &'a String>) -> bool {
        let signers: BTreeSet<&String> = signers.into_iter().collect();
        let ok = |group: &[String], need: usize| {
            let mine: BTreeSet<&str> = group.iter().filter(|v| signers.contains(v)).map(|v| v.as_str()).collect();
            let ops: BTreeSet<&str> = mine.iter().map(|v| operator(v)).collect();
            mine.len() >= need && ops.len() >= MIN_OPERATORS.min(group.len())
        };
        ok(&self.voters, self.quorum()) && (self.also.is_empty() || ok(&self.also, bft_quorum(self.also.len())))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Prop { pub epoch: u64, pub voter: String, pub hashes: Vec<String>, pub d_report: u64, pub sig: String,
    /// Scheduled sets only: the OTHER voters' signed votes for epoch - VOTE_LAG this voter
    /// holds (see Content::voted).
    #[serde(default, skip_serializing_if = "Option::is_none")] pub votes: Option<Vec<SeenVote>> }
/// A vote held by someone else than its voter, for the epoch VOTE_LAG before the PROP's.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SeenVote { pub voter: String, pub round: u32, pub vote: VoteSig }
/// How far back PROPs say who voted: a PROP is made 2 epochs after its own epoch, so the votes
/// this many epochs earlier have had about 3 minutes to arrive.
pub const VOTE_LAG: u64 = 4;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct Content {
    /// Sorted, deduplicated entry hashes decided for the epoch.
    pub hashes: Vec<String>,
    /// (voter, d_report) of the PROPs the union was built from, sorted by voter.
    pub reports: Vec<(String, u64)>,
    /// Scheduled sets: who voted for epoch - VOTE_LAG, sorted: every voter whose signed vote
    /// another voter's PROP carries. A certificate's own signer list differs from node to node
    /// (each keeps the votes that reached it), so this certified list is what uptime counts
    /// and the only chain-wide answer to "who signed". A dissenting vote counts as voting.
    #[serde(default, skip_serializing_if = "Option::is_none")] pub voted: Option<Vec<String>>,
}
impl Content {
    /// Scheduled sets: what honest voters can produce. Votes travel inside other voters' PROPs
    /// (Prop::votes), so nothing one voter sends may grow those past what the network carries.
    fn bounded(&self) -> bool {
        self.hashes.len() <= MAX_SET && self.hashes.iter().all(|h| h.len() <= 64)
            && self.reports.len() <= MAX_VOTERS && self.voted.as_ref().is_none_or(|v| v.len() <= MAX_VOTERS)
            && self.reports.iter().map(|(v, _)| v).chain(self.voted.iter().flatten()).all(|v| v.len() <= 128)
    }
    pub fn hash(&self) -> String { sha(&serde_json::to_vec(self).unwrap_or_default()) }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Vote { pub epoch: u64, pub round: u32, pub voter: String, pub prev: String, pub content: Content, pub sig: String,
    /// Scheduled sets only (None otherwise): the round of the certificate of epoch - 1 that
    /// this vote builds on. `prev` then is that certificate's link (see Cert::link).
    #[serde(default, skip_serializing_if = "Option::is_none")] pub prev_round: Option<u32> }

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Cert { pub epoch: u64, pub round: u32, pub prev: String, pub content: Content, pub votes: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")] pub prev_round: Option<u32> }

pub fn digest(chain: &str, epoch: u64, round: u32, content_hash: &str, prev: &str) -> String {
    sha(format!("hone-setcert:{chain}:{epoch}:{round}:{content_hash}:{prev}").as_bytes())
}
pub fn prop_message(chain: &str, p: &Prop) -> String {
    let h = sha(&serde_json::to_vec(&(&p.hashes, p.d_report)).unwrap_or_default());
    match &p.votes {
        None => format!("hone-setprop:{chain}:{}:{}:{h}", p.epoch, p.voter),
        Some(v) => format!("hone-setprop2:{chain}:{}:{}:{h}:{}", p.epoch, p.voter, sha(&serde_json::to_vec(v).unwrap_or_default())),
    }
}
/// What a vote signs: `digest` for a legacy epoch, with the round of the named parent too
/// under a scheduled set (its own domain, so neither can stand for the other).
pub fn vote_digest(chain: &str, epoch: u64, round: u32, content_hash: &str, prev: &str, prev_round: Option<u32>) -> String {
    match prev_round {
        None => digest(chain, epoch, round, content_hash, prev),
        Some(p) => sha(format!("hone-setcert2:{chain}:{epoch}:{round}:{content_hash}:{prev}:{p}").as_bytes()),
    }
}
/// What the next epoch names as `prev`. Legacy: the certificate's digest. Scheduled sets: what
/// was decided and what it builds on, WITHOUT the round, so the same decision certified again
/// in a later round is still the same link.
pub fn link(chain: &str, epoch: u64, round: u32, content_hash: &str, prev: &str, prev_round: Option<u32>) -> String {
    match prev_round {
        None => digest(chain, epoch, round, content_hash, prev),
        Some(_) => sha(format!("hone-setlink:{chain}:{epoch}:{content_hash}:{prev}").as_bytes()),
    }
}
impl Vote {
    pub fn digest(&self, chain: &str) -> String { vote_digest(chain, self.epoch, self.round, &self.content.hash(), &self.prev, self.prev_round) }
    pub fn link(&self, chain: &str) -> String { link(chain, self.epoch, self.round, &self.content.hash(), &self.prev, self.prev_round) }
}
impl Cert {
    pub fn digest(&self, chain: &str) -> String { vote_digest(chain, self.epoch, self.round, &self.content.hash(), &self.prev, self.prev_round) }
    pub fn link(&self, chain: &str) -> String { link(chain, self.epoch, self.round, &self.content.hash(), &self.prev, self.prev_round) }
}

/// One signed vote, reduced to what its signature covers (evidence of a double vote).
pub use hone_types::VoteSig;
/// A CONFLICTING DOUBLE VOTE: one voter signed two different votes for the same epoch and
/// round. Never made from a dissenting vote (a voter that disagrees signs once, like anyone).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoubleVote { pub voter: String, pub epoch: u64, pub round: u32, pub a: VoteSig, pub b: VoteSig }
pub fn vote_sig_digest(chain: &str, epoch: u64, round: u32, v: &VoteSig) -> String {
    vote_digest(chain, epoch, round, &v.content_hash, &v.prev, Some(v.prev_round))
}
/// Rounds of a scheduled epoch a vote may name: what honest voters can reach (one round per
/// RETRY_MS, about 4 per 30 s epoch) plus slack, so nobody can run the rounds up.
fn round_limit(epoch: u64, tip: u64) -> u32 { (64 + 4 * (tip.saturating_add(2).saturating_sub(epoch)).min(1 << 20)) as u32 }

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
struct VoteState { round: u32, prev: String, prev_round: Option<u32>, content: Content, at_ms: u64, prev_locked_at: u64 }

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
    /// Scheduled sets: a second, different PROP of a voter for an epoch. Both are relayed, and
    /// that voter's PROP then counts as empty everywhere (see prop_parts), so sending each
    /// voter another one cannot keep their contents apart.
    props2: BTreeMap<(u64, String), Prop>,
    prop_first_ms: BTreeMap<u64, u64>,
    /// When a certificate of the last legacy epoch was first held (see strict_prev).
    handover_ms: std::cell::Cell<Option<u64>>,
    /// Latest time seen (bounds recovery rounds).
    clock_ms: u64,
    /// A certificate that builds on another decision than the one final here: the chain split.
    fork_at: Option<u64>,
    tallies: BTreeMap<String, (Vote, BTreeMap<String, String>)>,
    /// Scheduled sets: the first vote each listed voter sent per (epoch, voter, round), with
    /// its link: shows who agreed or dissented, and a second, different one is a double vote.
    votes_seen: BTreeMap<(u64, String, u32), (VoteSig, String)>,
    /// Conflicting double votes found, until the chain has evicted the voter (one per voter).
    evidence: BTreeMap<String, DoubleVote>,
    certs: BTreeMap<u64, BTreeMap<String, Cert>>,
    final_: BTreeMap<u64, Cert>,
    mine: BTreeMap<u64, VoteState>,
    /// After a restart: the last epoch this node applied and its final cert digest (from
    /// chain state). Finality and voting continue from it; certs before it are not needed.
    anchor: Option<(u64, String)>,
    anchor_round: Option<u32>,
    /// A voter never votes again for an epoch at or below this (its own highest vote before a
    /// restart, kept outside the engine), so a restart can never make it vote twice, unless
    /// its own vote state for that epoch was restored (then it continues that state).
    vote_floor: u64,
    /// Never PROPose for an epoch at or below this (sync before submit, sign_guard.rs).
    prop_floor: u64,
    /// Every vote this voter signed for an epoch at or above this is in `mine` (restored from
    /// an intact journal or made by this run). None: no proof (journal missing, corrupt or
    /// stale). See LOST_VOTE_STALL_EPOCHS, rule 3.
    journal_from: Option<u64>,
    /// Last epoch this node applied: own votes are kept from the next one on (not only from
    /// the last final one), so a restart never loses a vote of a final but unapplied epoch.
    applied: Option<u64>,
    /// Epoch range the operator approved recovery for (rule 4).
    recovery: Option<(u64, u64)>,
    /// The operator stated no node holds a final cert of the range (--accept-lost-final).
    accept_lost_final: bool,
    /// No recovery vote before this (ms): the approval first asks every peer for the range's
    /// certs, so a node that still holds (or applied) the original ones hands them over.
    recovery_after_ms: u64,
    /// Epochs whose own vote state came from a signature collected back from peers (rule 2)
    /// or where a vote of ours showed up that this engine does not hold: their true latest
    /// round is unknown, so they are re-sent only; a new signature only by rule 4.
    adopted: BTreeSet<u64>,
    /// Bumped on every change the journal must record (the driver writes when it moves).
    rev: u64,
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
        let sets = [(0, VoterSet { voters, ..Default::default() })].into();
        Engine { chain: chain.into(), activation, sets, vote_ceiling: u64::MAX, props: Default::default(), props2: Default::default(), prop_first_ms: Default::default(), handover_ms: Default::default(), clock_ms: 0, fork_at: None,
            tallies: Default::default(), votes_seen: Default::default(), evidence: Default::default(), certs: Default::default(), final_: Default::default(), mine: Default::default(),
            anchor: None, anchor_round: None, vote_floor: 0, prop_floor: 0, journal_from: None, applied: None, recovery: None, accept_lost_final: false, recovery_after_ms: 0, adopted: BTreeSet::new(), rev: 0, my_votes: Default::default(), tip: 0, lag_pool: Default::default(), hold_prop: BTreeSet::new(), hold_vote: BTreeSet::new(), lag_final: Default::default(), skip: Default::default(), skip_missing: Default::default() }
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
    /// Every voter's PROP held for `epoch` (each signed by its voter, checked on receipt).
    pub fn props_at(&self, epoch: u64) -> impl Iterator<Item = &Prop> {
        self.props.get(&epoch).into_iter().flat_map(|m| m.values()).chain(self.props2.iter().filter(move |((t, _), _)| *t == epoch).map(|(_, p)| p))
    }
    /// What the PROPs held for `epoch` say: (hashes, reports, who voted).
    fn prop_parts(&self, epoch: u64) -> (BTreeSet<String>, Vec<(String, u64)>, BTreeSet<String>) {
        let mut out = (BTreeSet::new(), Vec::new(), BTreeSet::new());
        for (v, p) in self.props.get(&epoch).into_iter().flatten() {
            if self.props2.contains_key(&(epoch, v.clone())) { out.1.push((v.clone(), D_MIN)); continue; }
            out.0.extend(p.hashes.iter().cloned());
            out.1.push((v.clone(), p.d_report));
            out.2.extend(p.votes.iter().flatten().map(|s| s.voter.clone()));
        }
        out
    }
    /// The epoch where a split showed, once (the driver raises the alarm).
    pub fn take_fork(&mut self) -> Option<u64> { self.fork_at.take() }
    /// No journal proof (first run, or the journal is lost or void): it starts above the synced
    /// tip. Under a scheduled set this voter may have signed anything up to there, and one
    /// second signature can split 2 of 3, so it signs none of those epochs again on its own.
    pub fn start_journal(&mut self, cur: u64) {
        if self.strict(cur) { self.set_vote_floor(cur); }
        self.set_journal_from(Some(cur + 1));
    }
    /// May a vote name this round? Normal rounds are bounded by time passed; recovery rounds
    /// (an approved voter re-voting an epoch it lost) only for long-stalled epochs, by the clock.
    fn round_ok(&self, epoch: u64, round: u32) -> bool {
        round <= round_limit(epoch, self.tip) || (round >= RECOVERY_ROUND && self.tip >= epoch.saturating_add(LOST_VOTE_STALL_EPOCHS)
            && u64::from(round) <= u64::from(RECOVERY_ROUND) + self.clock_ms / RETRY_MS + 8)
    }
    /// This node's latest vote for `epoch`.
    pub fn own_vote(&self, epoch: u64) -> Option<&Vote> { self.my_votes.get(&epoch) }
    /// Own PROPs and latest votes for epochs from `from` on (what a restart must restore).
    pub fn own_since(&self, me: &str, from: u64) -> (Vec<Prop>, Vec<Vote>) {
        let props = self.props.range(from..).filter_map(|(_, m)| m.get(me).cloned()).collect();
        let votes = self.my_votes.range(from..).map(|(_, v)| v.clone()).collect();
        (props, votes)
    }
    /// Scheduled sets: the certificates this voter's votes rest on, journaled with them. A vote
    /// in T+1 binds it to the certificate of T it named (strict_vote, rule 4): if every voter
    /// lost that certificate in a crash, nobody could ever vote in T again.
    pub fn own_certs(&self, from: u64) -> Vec<Cert> {
        let epochs: BTreeSet<u64> = self.certs.range(from..).map(|x| *x.0).chain(self.final_.range(from..).map(|x| *x.0)).collect();
        epochs.into_iter().filter(|t| self.strict(*t)).filter_map(|t| self.final_.get(&t).or_else(|| self.best(t)).cloned()).collect()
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
            self.mine.insert(v.epoch, VoteState { round: v.round, prev: v.prev.clone(), prev_round: v.prev_round, content: v.content.clone(), at_ms: 0, prev_locked_at: 0 });
            self.my_votes.insert(v.epoch, v.clone());
            let _ = self.on_vote(v, &accept_own);
        }
        self.rev += 1;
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
    pub fn set_vote_floor(&mut self, epoch: u64) {
        self.vote_floor = self.vote_floor.max(epoch);
        // A floor above every vote the journal holds means this key signed something the
        // journal does not know (chain certs, gossip, another record): no proof at or below it.
        if self.journal_from.is_some_and(|j| epoch >= j) && self.max_voted().map_or(true, |m| epoch > m) {
            self.journal_from = None; // the driver restarts it above the synced tip
            self.rev += 1;
        }
    }
    pub fn vote_floor(&self) -> u64 { self.vote_floor }
    pub fn rev(&self) -> u64 { self.rev }
    pub fn adopted_since(&self, from: u64) -> Vec<u64> { self.adopted.range(from..).copied().collect() }
    pub fn set_adopted(&mut self, epochs: impl IntoIterator<Item = u64>) { self.adopted.extend(epochs); self.rev += 1; }
    /// Linked-first cert choice applies from the range's first epoch on (a cert formed on a
    /// passed-over branch just after the range would block the next epoch otherwise); new
    /// signatures on lost epochs only inside the range (recovery_allows).
    fn in_recovery(&self, epoch: u64) -> bool { self.recovery.is_some_and(|(a, b)| epoch >= a && epoch <= b.saturating_add(LOST_VOTE_STALL_EPOCHS)) }
    pub fn set_journal_from(&mut self, from: Option<u64>) { if self.journal_from != from { self.journal_from = from; self.rev += 1; } }
    pub fn journal_from(&self) -> Option<u64> { self.journal_from }
    pub fn set_applied(&mut self, epoch: u64) { self.applied = Some(epoch); }
    pub fn set_recovery(&mut self, range: Option<(u64, u64)>) { self.recovery = range; if range.is_none() { self.accept_lost_final = false; } }
    pub fn set_accept_lost_final(&mut self, yes: bool) { self.accept_lost_final = yes; }
    pub fn set_recovery_after(&mut self, ms: u64) { self.recovery_after_ms = ms; }
    pub fn recovery(&self) -> Option<(u64, u64)> { self.recovery }
    /// Restored vote state counts as just voted: peers get RETRY_MS / RELOCK_MS to send back
    /// the matching votes before this voter moves to a new round or a new prev.
    pub fn stamp_restored(&mut self, now_ms: u64) {
        for st in self.mine.values_mut() { if st.at_ms == 0 { st.at_ms = now_ms; st.prev_locked_at = now_ms; } }
    }
    pub fn set_prop_floor(&mut self, epoch: u64) { self.prop_floor = self.prop_floor.max(epoch); }
    /// Resume after a restart from the last applied epoch and its final cert digest.
    pub fn resume(&mut self, epoch: u64, digest: String) {
        if epoch >= self.activation && self.last_final().map_or(true, |lf| lf < epoch) { self.anchor = Some((epoch, digest)); }
    }
    /// The round the anchor's certificate had here (scheduled sets, see strict_prev).
    pub fn set_anchor_round(&mut self, round: u32) { self.anchor_round = Some(round); }
    /// Link of the final cert of `epoch` (in memory, or the resume anchor).
    fn final_digest(&self, epoch: u64) -> Option<String> {
        if let Some(c) = self.final_.get(&epoch) { return Some(c.link(&self.chain)); }
        self.anchor.as_ref().filter(|(e, _)| *e == epoch).map(|(_, d)| d.clone())
    }
    /// The voter set in force for `epoch`.
    pub fn set_at(&self, epoch: u64) -> &VoterSet {
        self.sets.range(..=epoch).next_back().map(|(_, s)| s).unwrap_or_else(|| &self.sets[&0])
    }
    pub fn voters_at(&self, epoch: u64) -> &[String] { &self.set_at(epoch).voters }
    /// Replace the legacy set (key 0); scheduled sets stay.
    pub fn set_voters(&mut self, mut v: Vec<String>) { v.sort(); v.dedup(); self.sets.insert(0, VoterSet { voters: v, ..Default::default() }); }
    /// Replace the scheduled sets (from_epoch, voters) with what the chain holds now. When a
    /// set is new here, every cert, vote and finality this node holds from its epoch - 1 on
    /// (above `applied`) was judged with the wrong set: all of it is dropped once and fetched
    /// again, so no finality computed before the schedule was known survives.
    pub fn set_schedule<S: Into<VoterSet>>(&mut self, sched: impl IntoIterator<Item = (u64, S)>, applied: u64) {
        let old = std::mem::take(&mut self.sets);
        self.sets.insert(0, old[&0].clone());
        for (from, v) in sched {
            let v: VoterSet = v.into();
            if from == 0 || v.voters.is_empty() || v.voters.len() > MAX_VOTERS { continue; }
            self.sets.insert(from, v);
        }
        // New, changed or withdrawn (a pending list that was replaced).
        let new_from = self.sets.iter().filter(|(k, v)| **k != 0 && old.get(k) != Some(v)).map(|(k, _)| *k)
            .chain(old.keys().filter(|k| !self.sets.contains_key(k)).copied()).filter(|k| *k > applied).min();
        if let Some(f) = new_from { self.purge_from(f.saturating_sub(1).max(applied.saturating_add(1))); }
    }
    fn purge_from(&mut self, from: u64) {
        self.final_.retain(|e, _| *e < from); self.lag_final.retain(|e, _| *e < from);
        self.certs.retain(|e, _| *e < from); self.lag_pool.retain(|e, _| *e < from);
        self.tallies.retain(|_, (v, _)| v.epoch < from);
        self.votes_seen.retain(|(e, _, _), _| *e < from);
    }
    pub fn set_vote_ceiling(&mut self, e: u64) { self.vote_ceiling = e; }
    pub fn quorum_at(&self, epoch: u64) -> usize { self.set_at(epoch).quorum() }
    fn strict(&self, epoch: u64) -> bool { self.set_at(epoch).bft }
    /// The held cert of `epoch` with the highest round. Ties (one voter signed two in a round):
    /// the one this voter's own vote in `epoch` + 1 builds on, so a certificate that turns up
    /// later in the same round never moves that vote; then the lowest digest.
    fn best(&self, epoch: u64) -> Option<&Cert> {
        let mine = self.my_votes.get(&(epoch + 1)).map(|v| v.prev.as_str());
        self.certs.get(&epoch)?.iter().max_by_key(|(d, c)| (c.round, mine == Some(c.link(&self.chain).as_str()), std::cmp::Reverse((*d).clone()))).map(|(_, c)| c)
    }
    fn listed(&self, v: &str, epoch: u64) -> bool { self.set_at(epoch).listed(v) }
    /// Votes tallied for `epoch` that count (a standby's alone do not).
    fn counted(&self, epoch: u64) -> impl Iterator<Item = &Vote> {
        self.tallies.values().filter(move |(v, sigs)| v.epoch == epoch && sigs.keys().any(|s| self.is_voter(s, epoch))).map(|(v, _)| v)
    }
    /// Under a scheduled set, with a certificate of `epoch` held, this voter only votes for
    /// that certificate's decision (its bodies cannot be left out).
    pub fn bound(&self, epoch: u64) -> bool { self.strict(epoch) && self.certs_at(epoch) > 0 }
    /// Conflicting double votes seen (kept until the driver drops them: the voter is evicted).
    pub fn evidence(&self) -> Vec<DoubleVote> { self.evidence.values().cloned().collect() }
    pub fn drop_evidence(&mut self, voter: &str) { self.evidence.remove(voter); }
    /// What each listed voter did for `epoch` against what was decided (None before that):
    /// "agrees", "dissents" (voted otherwise, and never for the decision) or "absent".
    pub fn vote_states(&self, epoch: u64) -> Option<BTreeMap<String, &'static str>> {
        let c = self.final_cert(epoch).or_else(|| self.best(epoch))?;
        let l = c.link(&self.chain);
        Some(self.set_at(epoch).all().into_iter().map(|v| {
            let links: Vec<&String> = self.votes_seen.range((epoch, v.clone(), 0)..=(epoch, v.clone(), u32::MAX)).map(|(_, x)| &x.1).collect();
            let st = if c.votes.contains_key(v) || links.iter().any(|x| **x == l) { "agrees" } else if links.is_empty() { "absent" } else { "dissents" };
            (v.clone(), st)
        }).collect())
    }
    fn is_voter(&self, v: &str, epoch: u64) -> bool { self.set_at(epoch).has(v) }
    /// A voter quorum of `epoch`'s set (with the operator spread) among these signers.
    pub fn quorum_signers(&self, epoch: u64, signers: &BTreeMap<String, String>) -> bool { self.quorum_ok(epoch, signers) }
    /// The hashes this voter's vote for `epoch` would carry now (PROP union plus other votes,
    /// minus decided): checked for data availability before it votes.
    pub fn vote_hashes(&self, epoch: u64) -> Option<Vec<String>> {
        if self.bound(epoch) { return self.best(epoch).map(|c| c.content.hashes.clone()); }
        self.props.get(&epoch)?;
        let decided = self.decided(epoch);
        let mut hs = self.prop_parts(epoch).0;
        for v in self.counted(epoch) { hs.extend(v.content.hashes.iter().cloned()); }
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
            Some((k, c)) if self.lag_final.len() as u64 == k - epoch => (*k + 1, c.link(&self.chain)),
            _ => { self.lag_final.clear(); (epoch + 1, digest.to_owned()) }
        };
        let mut n = 0;
        loop {
            let Some(here) = self.lag_pool.get(&t) else { break };
            let named = |d: &str| self.lag_pool.get(&(t + 1)).is_some_and(|v| v.iter().any(|x| x.prev == d))
                || self.final_.get(&(t + 1)).is_some_and(|x| x.prev == d)
                || self.certs.get(&(t + 1)).is_some_and(|m| m.values().any(|x| x.prev == d));
            // Of the quorum certs building on `prev`, the one the next epoch's cert names.
            let Some(c) = here.iter().filter(|c| c.prev == prev).find(|c| named(&c.link(&self.chain))).cloned() else { break };
            let d = c.link(&self.chain);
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

    /// The cert of `epoch` this node builds on: the final one, else the lowest (round, digest);
    /// during an approved recovery, the lowest of those chaining back to the last final epoch
    /// (certs on a parent nobody holds, e.g. a lost cert, only when none chains).
    pub fn chosen(&self, epoch: u64) -> Option<&Cert> {
        if let Some(c) = self.final_.get(&epoch) { return Some(c); }
        // At or below finality only the final cert counts (a replayed old cert of the applied
        // anchor epoch must never become the prev of the next epoch).
        if self.last_final().is_some_and(|lf| epoch <= lf) { return None; }
        let m = self.certs.get(&epoch)?;
        // Scheduled sets: the HIGHEST round (a lock only ever moves up), so a certificate held
        // back from an earlier round never pulls voters onto a second branch.
        if self.strict(epoch) { return self.best(epoch); }
        if !self.in_recovery(epoch) { return m.values().min_by_key(|c| (c.round, c.digest(&self.chain))); }
        let linked = self.linked_at(epoch);
        let pick = |keep: &dyn Fn(&String) -> bool| m.iter().filter(|(d, _)| keep(d))
            .min_by_key(|(d, c)| (c.round, (*d).clone())).map(|(_, c)| c);
        pick(&|d| linked.contains(d)).or_else(|| pick(&|_| true))
    }
    /// Digests of the certs of `epoch` that chain back to the last final epoch (any branch).
    /// ponytail: walks forward from the last final epoch per call; cache it per tick if open
    /// epochs ever number in the hundreds.
    fn linked_at(&self, epoch: u64) -> BTreeSet<String> {
        let lf = self.last_final();
        if lf.is_some_and(|x| epoch <= x) { return self.final_digest(epoch).into_iter().collect(); }
        let mut parents: BTreeSet<String> = match lf {
            Some(x) => self.final_digest(x).into_iter().collect(),
            None => [genesis_prev(self.activation)].into(),
        };
        let mut t = lf.map_or(self.activation, |x| x + 1);
        loop {
            let here: Vec<(&String, &Cert)> = self.certs.get(&t).map(|m| m.iter()
                .filter(|(_, c)| parents.contains(&c.prev)).collect()).unwrap_or_default();
            if t >= epoch || here.is_empty() { return if t >= epoch { here.into_iter().map(|(d, _)| d.clone()).collect() } else { BTreeSet::new() }; }
            parents = here.into_iter().map(|(_, c)| c.link(&self.chain)).collect();
            t += 1;
        }
    }
    /// This voter's own signature for `epoch` in a cert or vote held here (its latest round),
    /// as the vote it signed. Every signature in certs and tallies was verified on receipt.
    fn own_signed(&self, me: &str, epoch: u64) -> Option<Vote> {
        let from_certs = self.certs.get(&epoch).into_iter().flat_map(|m| m.values())
            .filter_map(|c| c.votes.get(me).map(|s| Vote { epoch, round: c.round, voter: me.into(), prev: c.prev.clone(), content: c.content.clone(), sig: s.clone(), prev_round: c.prev_round }));
        let from_tallies = self.tallies.values().filter(|(v, _)| v.epoch == epoch)
            .filter_map(|(v, sigs)| sigs.get(me).map(|s| Vote { voter: me.into(), sig: s.clone(), ..v.clone() }));
        from_certs.chain(from_tallies).max_by_key(|v| (v.round, v.digest(&self.chain)))
    }
    /// Rule 4: may an operator-approved recovery vote `epoch` now?
    fn recovery_allows(&self, epoch: u64, now_ms: u64) -> bool {
        if now_ms < self.recovery_after_ms { return false; }
        // Evidence of a lost FINAL cert that arrived after the approval stops it, too.
        let proven_final = || self.recovery.is_some_and(|(a, b)| self.lost_final_evidence(a, b).is_some());
        self.recovery.is_some_and(|(a, b)| (a..=b).contains(&epoch)) && self.tip >= epoch.saturating_add(LOST_VOTE_STALL_EPOCHS)
            && (self.accept_lost_final || !proven_final())
            && epoch > self.activation && (self.last_final() == Some(epoch - 1) || !self.linked_at(epoch - 1).is_empty())
    }
    /// True when only an operator recovery (rule 4) could let this voter vote `epoch`: at or
    /// below its floor, no restored or adoptable own vote, no journal proof.
    pub fn lost_here(&self, _me: &str, epoch: u64) -> bool {
        epoch <= self.vote_floor && (self.adopted.contains(&epoch)
            || (!self.mine.contains_key(&epoch) && !self.journal_from.is_some_and(|j| epoch >= j)))
    }
    /// An epoch in from..=to+1 holding a cert whose parent cert this node does not hold: that
    /// parent was certified and then named by a later cert, i.e. it was FINAL somewhere.
    pub fn lost_final_evidence(&self, from: u64, to: u64) -> Option<u64> {
        (from..=to.saturating_add(1)).find(|t| self.certs.get(t).is_some_and(|m| m.values().any(|c| {
            let held = self.final_digest(t - 1).is_some_and(|d| d == c.prev)
                || self.certs.get(&(t - 1)).is_some_and(|p| p.values().any(|x| x.link(&self.chain) == c.prev))
                || (*t == self.activation && c.prev == genesis_prev(self.activation));
            !held
        })))
    }
    /// Operator recovery request (`hone-node recover run`): the epochs of from..=to this voter
    /// lost (rule 4 is their only way), or every reason it refuses. Never a finalized or applied
    /// epoch; only a range starting right after the last final epoch; only after a stall.
    pub fn recovery_check(&self, me: &str, from: u64, to: u64, applied: u64, accept_lost_final: bool) -> Result<Vec<u64>, Vec<String>> {
        let mut why = Vec::new();
        if !self.is_voter(me, from) { why.push(format!("{me} is not a set-certificate voter")); }
        if from > to || to - from >= RECOVERY_MAX_EPOCHS { why.push(format!("range must be from <= to and at most {RECOVERY_MAX_EPOCHS} epochs")); }
        if from <= applied { why.push(format!("epoch {from} is already applied here (applied up to {applied})")); }
        let lf = self.last_final();
        if lf.is_some_and(|x| from <= x) { why.push(format!("epoch {from} is already final here (last final {})", lf.unwrap_or(0))); }
        if Some(from) != lf.map(|x| x + 1) { why.push(format!("recovery must start at the first open epoch {}", lf.map_or(self.activation, |x| x + 1))); }
        if let Some(t) = (from..=to.min(from.saturating_add(RECOVERY_MAX_EPOCHS))).find(|t| self.final_cert(*t).is_some()) {
            why.push(format!("epoch {t} has a final certificate here"));
        }
        if to > self.vote_floor { why.push(format!("epoch {to} is above every epoch this voter signed ({}): normal voting covers it", self.vote_floor)); }
        if !accept_lost_final {
            if let Some(t) = self.lost_final_evidence(from, to) {
                why.push(format!("a certificate of epoch {t} names a parent this node does not hold, so epoch {} was FINAL somewhere; \
                    recovering re-decides it and any node that applied it forks. Only after checking every node (voters and full nodes) \
                    holds nothing for it: add --accept-lost-final", t - 1));
            }
        }
        if self.tip < from.saturating_add(LOST_VOTE_STALL_EPOCHS) { why.push(format!("not stalled: tip {} is less than {LOST_VOTE_STALL_EPOCHS} epochs past {from}", self.tip)); }
        let lost: Vec<u64> = (from..=to.min(from.saturating_add(RECOVERY_MAX_EPOCHS))).filter(|t| self.lost_here(me, *t)).collect();
        // A voter that lost nothing joins only where certs on a lost parent block the range
        // (linked-first choice there), and only with the operator's acceptance.
        let blocked = accept_lost_final && self.lost_final_evidence(from, to).is_some();
        if why.is_empty() && lost.is_empty() && !blocked { why.push("nothing in the range is lost here: normal voting and the vote journal cover it".into()); }
        if why.is_empty() { Ok(lost) } else { Err(why) }
    }
    fn prev_for(&self, epoch: u64) -> Option<String> {
        if epoch == self.activation { return Some(genesis_prev(self.activation)); }
        self.chosen(epoch - 1).map(|c| c.link(&self.chain)).or_else(|| self.final_digest(epoch - 1))
    }

    pub fn propose(&mut self, me: &str, epoch: u64, mut hashes: Vec<String>, d_report: u64, now_ms: u64, sign: Sign) -> Option<Prop> {
        if !self.listed(me, epoch) || epoch < self.activation || epoch > self.vote_ceiling { return None; }
        // One PROP per voter and epoch: never replace one already sent (peers keep the first).
        if self.own_prop(me, epoch).is_some() { return None; }
        if epoch <= self.prop_floor { return None; }
        let decided = self.decided(epoch);
        hashes.retain(|h| !decided.contains(h));
        hashes.sort(); hashes.dedup(); hashes.truncate(MAX_SET);
        if !self.is_voter(me, epoch) { hashes.clear(); } // a standby's PROP only shows it is up
        let votes = self.strict(epoch).then(|| self.seen_votes(me, epoch));
        let mut p = Prop { epoch, voter: me.into(), hashes, d_report, sig: String::new(), votes };
        p.sig = sign(&prop_message(&self.chain, &p));
        let _ = now_ms; // the PROP wait starts at the first PEER prop (on_prop), not our own
        self.props.entry(epoch).or_default().insert(me.into(), p.clone());
        self.rev += 1;
        Some(p)
    }

    /// The other voters' votes for `epoch` - VOTE_LAG held here, the first round of each.
    fn seen_votes(&self, me: &str, epoch: u64) -> Vec<SeenVote> {
        let Some(t) = epoch.checked_sub(VOTE_LAG).filter(|t| self.strict(*t)) else { return Vec::new() };
        self.set_at(t).all().into_iter().filter(|v| *v != me).filter_map(|v| {
            let ((_, _, round), (vote, _)) = self.votes_seen.range((t, v.clone(), 0)..=(t, v.clone(), u32::MAX)).next()?;
            Some(SeenVote { voter: v.clone(), round: *round, vote: vote.clone() })
        }).collect()
    }
    /// Are the votes a PROP carries real: other listed voters', each once, signed by them?
    fn seen_votes_ok(&self, p: &Prop, verify: Verify) -> bool {
        let Some(votes) = &p.votes else { return true };
        if !self.strict(p.epoch) { return false; }
        if votes.is_empty() { return true; }
        let Some(t) = p.epoch.checked_sub(VOTE_LAG).filter(|t| self.strict(*t)) else { return false };
        votes.len() <= MAX_VOTERS && votes.windows(2).all(|w| w[0].voter < w[1].voter) && votes.iter().all(|s| s.voter != p.voter && self.listed(&s.voter, t)
            && s.vote.prev.len() <= 80 && s.vote.content_hash.len() == 64 && s.vote.sig.len() <= 128
            && verify(&s.voter, t, &vote_sig_digest(&self.chain, t, s.round, &s.vote), &s.vote.sig))
    }

    /// The canonical empty PROP of a voter for a past `epoch` it holds no PROP for, even at or
    /// below its PROP floor (its own record was lost: restart, state swap). Byte-identical
    /// every time (no hashes, d_report = D_MIN; ed25519 signatures are deterministic), so
    /// making it again is never a second, different PROP. It names nothing, so it cannot carry
    /// a body anywhere; peers that still hold an earlier PROP of this voter keep that one.
    pub fn propose_canonical_empty(&mut self, me: &str, epoch: u64, sign: Sign) -> Option<Prop> {
        if !self.listed(me, epoch) || epoch < self.activation || epoch > self.vote_ceiling || self.final_.contains_key(&epoch) { return None; }
        if self.own_prop(me, epoch).is_some() { return None; }
        let mut p = Prop { epoch, voter: me.into(), hashes: Vec::new(), d_report: D_MIN, sig: String::new(), votes: None };
        p.sig = sign(&prop_message(&self.chain, &p));
        self.props.entry(epoch).or_default().insert(me.into(), p.clone());
        self.rev += 1;
        Some(p)
    }

    pub fn on_prop(&mut self, p: Prop, now_ms: u64, verify: Verify) -> bool {
        if p.epoch < self.activation || !self.listed(&p.voter, p.epoch) || p.hashes.len() > MAX_SET { return false; }
        if !self.is_voter(&p.voter, p.epoch) && !p.hashes.is_empty() { return false; }
        if self.strict(p.epoch) && ((self.tip > 0 && p.epoch > self.tip + 4) || p.hashes.iter().any(|h| h.len() > 64) || p.sig.len() > 128) { return false; }
        if self.own_prop(&p.voter, p.epoch) == Some(&p) { return false; } // the same one again: no signature work
        if !verify(&p.voter, p.epoch, &prop_message(&self.chain, &p), &p.sig) || !self.seen_votes_ok(&p, verify) { return false; }
        self.clock_ms = self.clock_ms.max(now_ms);
        let strict = self.strict(p.epoch);
        let m = self.props.entry(p.epoch).or_default();
        if let Some(held) = m.get(&p.voter) {
            let k = (p.epoch, p.voter.clone());
            if !strict || prop_message("", held) == prop_message("", &p) || self.props2.contains_key(&k) { return false; }
            tracing::warn!("[setcert] {} sent two different PROPs for epoch {}: counted as empty", p.voter, p.epoch);
            self.props2.insert(k, p);
            return true;
        }
        self.prop_first_ms.entry(p.epoch).or_insert(now_ms);
        m.insert(p.voter.clone(), p);
        true
    }

    /// Vote (or re-vote a later round) for `epoch` when the rules allow it.
    pub fn maybe_vote(&mut self, me: &str, epoch: u64, now_ms: u64, sign: Sign) -> Option<Vote> {
        if !self.listed(me, epoch) || epoch > self.vote_ceiling || epoch < self.activation || self.final_.contains_key(&epoch) { return None; }
        self.clock_ms = self.clock_ms.max(now_ms);
        // Never at or below finality (an applied anchor is final too).
        if self.last_final().is_some_and(|lf| epoch <= lf) { return None; }
        let mut lost = false;
        if epoch <= self.vote_floor && !self.mine.contains_key(&epoch) {
            // Rule 2: a vote of ours is out there: adopt it, the same bytes, and send it again.
            // Its latest round is unknown (only what peers kept): re-send only (`adopted`).
            if let Some(v) = self.own_signed(me, epoch) {
                if self.journal_from.is_some_and(|j| epoch >= j) {
                    tracing::warn!("[setcert] own vote for {epoch} found that the journal does not hold: journal proof void");
                    self.journal_from = None;
                }
                self.mine.insert(epoch, VoteState { round: v.round, prev: v.prev.clone(), prev_round: v.prev_round, content: v.content.clone(), at_ms: now_ms, prev_locked_at: now_ms });
                self.my_votes.insert(epoch, v.clone());
                self.adopted.insert(epoch);
                self.rev += 1;
                return Some(v);
            }
            // Rule 3: the journal proves no vote; else rule 4 (operator recovery) or refuse.
            if !self.journal_from.is_some_and(|j| epoch >= j) {
                if !self.recovery_allows(epoch, now_ms) { return None; }
                lost = true;
            }
        }
        // A vote of ours this engine does not hold, at or above its own round (another instance
        // with this key, or state lost and partly restored): never sign that epoch normally again.
        if !self.adopted.contains(&epoch) {
            if let (Some(st), Some(v)) = (self.mine.get(&epoch), self.own_signed(me, epoch)) {
                let ours = self.my_votes.get(&epoch).map(|x| x.digest(&self.chain));
                if v.round >= st.round && ours != Some(v.digest(&self.chain)) {
                    tracing::error!("[setcert] a vote of this key for {epoch} round {} that this node did not make: re-send only", v.round);
                    self.adopted.insert(epoch);
                    if self.journal_from.is_some_and(|j| epoch >= j) { self.journal_from = None; }
                    self.rev += 1;
                }
            }
        }
        if self.adopted.contains(&epoch) {
            if !self.recovery_allows(epoch, now_ms) { return None; }
            lost = true;
        }
        let (bound, none) = (self.bound(epoch), BTreeMap::new());
        let props = match self.props.get(&epoch) { Some(p) => p, None if bound => &none, None => return None };
        let all = self.set_at(epoch).all().into_iter().all(|v| props.contains_key(v));
        let wait = if epoch + 3 <= self.tip { CATCHUP_PROP_WAIT_MS } else { PROP_WAIT_MS };
        let waited = now_ms.saturating_sub(*self.prop_first_ms.get(&epoch).unwrap_or(&now_ms)) >= wait;
        if !(bound || all || (waited && props.keys().filter(|v| self.is_voter(v, epoch)).count() >= self.quorum_at(epoch))) { return None; }
        let decided = self.decided(epoch);
        let (mut hs, reports, voted) = self.prop_parts(epoch);
        // Unions only grow: fold in what other voters already voted for this epoch.
        for v in self.counted(epoch) { hs.extend(v.content.hashes.iter().cloned()); }
        let hashes: Vec<String> = hs.into_iter().filter(|h| !decided.contains(h)).take(MAX_SET).collect();
        let voted = self.strict(epoch).then(|| voted.into_iter().collect());
        let content = Content { hashes, reports, voted };
        if self.strict(epoch) { return self.strict_vote(me, epoch, content, lost, now_ms, sign); }
        let have_cert = if self.in_recovery(epoch) { !self.linked_at(epoch).is_empty() } else { self.certs_at(epoch) > 0 };
        let recovery_round = |r_seen: u32| (r_seen + 1).max(RECOVERY_ROUND.saturating_add((now_ms / RETRY_MS).min(1 << 30) as u32));
        // Highest round any voter has reached for this epoch. A voter behind it (late, or
        // restarted) joins that round at once with its union content; otherwise voters stuck
        // on different rounds with unchanged content would never meet on one digest.
        let r_seen = self.counted(epoch).map(|v| v.round).max().unwrap_or(0);
        let (round, prev) = match self.mine.get(&epoch) {
            // A lost vote is replaced only in a round above every round seen and above the
            // wall-time recovery round, so never in a round it may have used before.
            None if lost => (recovery_round(r_seen), self.prev_for(epoch)?),
            // Adopted state under an approved recovery: above every round seen and its own.
            Some(st) if lost => {
                if have_cert || now_ms.saturating_sub(st.at_ms) < RETRY_MS { return None; }
                (recovery_round(r_seen.max(st.round)), self.prev_for(epoch).unwrap_or_else(|| st.prev.clone()))
            }
            None => (r_seen, self.prev_for(epoch)?),
            Some(st) if !have_cert && r_seen > st.round => (r_seen, st.prev.clone()),
            Some(st) => {
                if have_cert || now_ms.saturating_sub(st.at_ms) < RETRY_MS { return None; }
                // Prev stays locked; relock only to the chosen cert of T-1
                // after RELOCK_MS without progress (deadlock escape, see module docs).
                let mut prev = st.prev.clone();
                if let Some(p) = self.prev_for(epoch) {
                    if p != prev && now_ms.saturating_sub(st.prev_locked_at) >= RELOCK_MS { prev = p; }
                }
                if content == st.content && prev == st.prev { return None; }
                (st.round + 1, prev)
            }
        };
        Some(self.cast(me, epoch, round, prev, None, content, now_ms, sign))
    }
    fn cast(&mut self, me: &str, epoch: u64, round: u32, prev: String, prev_round: Option<u32>, content: Content, now_ms: u64, sign: Sign) -> Vote {
        let locked_at = match self.mine.get(&epoch) { Some(st) if st.prev == prev => st.prev_locked_at, _ => now_ms };
        let mut v = Vote { epoch, round, voter: me.into(), prev: prev.clone(), content: content.clone(), sig: String::new(), prev_round };
        v.sig = sign(&v.digest(&self.chain));
        self.mine.insert(epoch, VoteState { round, prev, prev_round, content, at_ms: now_ms, prev_locked_at: locked_at });
        self.my_votes.insert(epoch, v.clone());
        self.adopted.remove(&epoch); // a recovery-round vote: its state is its own again
        self.rev += 1;
        let _ = self.on_vote(v.clone(), &accept_own);
        v
    }

    /// Votes of this key for `epoch` may exist that this engine does not hold.
    /// (Not inside a range the operator approved: those lost votes are given up on purpose.)
    fn unsure(&self, epoch: u64) -> bool { !self.recovery.is_some_and(|(a, b)| (a..=b).contains(&epoch)) && (self.adopted.contains(&epoch) || self.lost_here("", epoch)) }

    /// The vote for `epoch` under a scheduled set. Two voters of three settle an epoch, so two
    /// quorums share only ONE voter, and that voter must never help two decisions, whatever
    /// messages get lost. The rules (the lock rules of Tendermint, spread over two epochs;
    /// "T" is an epoch, a certificate of T+1 is what makes T final):
    ///  1. One vote per epoch and round, rounds only go up (every engine epoch).
    ///  2. Holding a certificate of T, vote in T only for what it decided (the highest round
    ///     held wins).
    ///  3. A vote in T+1 names a certificate of T this voter holds, with its round; never one
    ///     of a round below this voter's own latest vote in T, and never a lower one than it
    ///     named before.
    ///  4. After naming round h in T+1, vote in T again only while holding a certificate of T
    ///     from round h or later (a restart forgets certificates; the journal keeps the votes).
    /// So once a quorum of T+1 names (decision D, round h), any later certificate of T shares a
    /// voter with that quorum, and that voter only ever votes D: nothing else can be certified.
    fn strict_vote(&mut self, me: &str, epoch: u64, content: Content, lost: bool, now_ms: u64, sign: Sign) -> Option<Vote> {
        // Rule 4. Unknown own votes in T+1 (a lost journal): an operator recovery only.
        if !lost && self.unsure(epoch + 1) { return None; }
        if let Some(h) = self.my_votes.get(&(epoch + 1)).and_then(|v| v.prev_round) {
            if self.best(epoch).is_none_or(|c| c.round < h) { return None; }
        }
        let own = self.mine.get(&epoch);
        let rested = own.is_none_or(|o| now_ms.saturating_sub(o.at_ms) >= RETRY_MS);
        let seen = self.counted(epoch).map(|v| v.round).max().unwrap_or(0).max(own.map_or(0, |o| o.round));
        let recovery_round = (seen.saturating_add(1)).max(RECOVERY_ROUND.saturating_add((now_ms / RETRY_MS).min(1 << 30) as u32));
        let (round, prev, prev_round, content) = if let Some(c) = self.best(epoch) {
            // Rule 2. Join the certificate's own round, or, when someone voted in a later round
            // (it cannot go back, rule 3), certify the same decision again above it.
            let round = match own {
                _ if lost => { if seen <= c.round || !rested { return None; } recovery_round }
                _ if seen <= c.round => { if own.is_some_and(|o| o.round >= c.round) { return None; } c.round }
                Some(o) if o.round == seen => {
                    if (&o.content, &o.prev, o.prev_round) == (&c.content, &c.prev, c.prev_round) || !rested { return None; }
                    seen + 1
                }
                _ => seen,
            };
            (round, c.prev.clone(), c.prev_round.unwrap_or(0), c.content.clone())
        } else {
            let (prev, prev_round) = self.strict_prev(epoch, lost, now_ms)?;
            let round = match own {
                _ if lost => { if !rested { return None; } recovery_round }
                Some(o) if seen == o.round => {
                    if !rested || (o.content == content && o.prev == prev && o.prev_round == Some(prev_round)) { return None; }
                    seen + 1
                }
                _ => seen,
            };
            (round, prev, prev_round, content)
        };
        if !lost && !self.round_ok(epoch, round) { return None; }
        Some(self.cast(me, epoch, round, prev, Some(prev_round), content, now_ms, sign))
    }
    /// Rule 3: the certificate of `epoch - 1` a vote for `epoch` builds on: (link, round).
    fn strict_prev(&self, epoch: u64, lost: bool, now_ms: u64) -> Option<(String, u32)> {
        let own = self.mine.get(&epoch);
        if epoch == self.activation { return Some((genesis_prev(epoch), 0)); }
        if !self.strict(epoch - 1) {
            // The one handover from the old voters: their rule can leave two certificates of
            // epoch - 1. Give gossip time to bring them all, take the one that rule picks, and
            // never change it (a split would stop the chain here, never fork it).
            if let Some(o) = own { return Some((o.prev.clone(), o.prev_round.unwrap_or(0))); }
            // The wait starts when the first one is held, not at the PROPs: after a stall those
            // are old already.
            let p = self.prev_for(epoch)?;
            let since = self.handover_ms.get().unwrap_or(now_ms);
            self.handover_ms.set(Some(since));
            if now_ms.saturating_sub(since) < HANDOVER_WAIT_MS { return None; }
            return Some((p, 0));
        }
        if let Some(l) = self.final_digest(epoch - 1) {
            // Final: naming it at any round is safe, so take the highest round the other votes
            // name it with (restarted voters may each have applied a different one). If that
            // did not settle it, go back to the round known here, then try again: one vote
            // claiming a round nobody else can name must not hold this voter there.
            let r0 = self.final_.get(&(epoch - 1)).map(|c| c.round).or(self.anchor_round).unwrap_or(0);
            let r = self.counted(epoch).filter(|v| v.prev == l).filter_map(|v| v.prev_round).filter(|r| self.round_ok(epoch - 1, *r)).max().unwrap_or(0).max(r0);
            let tried = own.is_some_and(|o| o.prev_round == Some(r) && now_ms.saturating_sub(o.at_ms) >= RETRY_MS);
            return Some((l, if tried { r0 } else { r }));
        }
        if !lost && self.unsure(epoch - 1) { return None; }
        let c = self.best(epoch - 1)?;
        let floor = self.mine.get(&(epoch - 1)).map_or(0, |o| o.round).max(own.and_then(|o| o.prev_round).unwrap_or(0));
        (c.round >= floor).then(|| (c.link(&self.chain), c.round))
    }

    /// Tally a vote; returns a cert when this vote completes a quorum.
    pub fn on_vote(&mut self, v: Vote, verify: Verify) -> Option<Cert> {
        if v.epoch < self.activation || !self.listed(&v.voter, v.epoch) || v.content.hashes.len() > MAX_SET { return None; }
        let strict = self.strict(v.epoch);
        if strict != v.prev_round.is_some() || (strict && (v.prev.len() > 80 || v.sig.len() > 128 || !v.content.bounded())) || (strict && self.tip > 0 && v.epoch > self.tip + 4) { return None; }
        let d = v.digest(&self.chain);
        if !verify(&v.voter, v.epoch, &d, &v.sig) { return None; }
        if strict {
            let recovery = self.in_recovery(v.epoch) && v.round >= RECOVERY_ROUND;
            if !self.round_ok(v.epoch, v.round) && !recovery && self.my_votes.get(&v.epoch) != Some(&v) { return None; }
            // Only a voter's first vote in a round is kept; a different one is evidence.
            if !self.note_vote(&v) { return None; }
        }
        let entry = self.tallies.entry(d.clone()).or_insert_with(|| (v.clone(), BTreeMap::new()));
        entry.1.insert(v.voter.clone(), v.sig.clone());
        let (vote, sigs) = (entry.0.clone(), entry.1.clone());
        if !self.quorum_ok(vote.epoch, &sigs) { return None; }
        let cert = Cert { epoch: vote.epoch, round: vote.round, prev: vote.prev, content: vote.content, votes: sigs, prev_round: vote.prev_round };
        self.note_fork(&cert);
        if self.add_cert(cert.clone()) { Some(cert) } else { None }
    }

    /// Accept a cert from gossip (every signature checked).
    pub fn on_cert(&mut self, c: Cert, verify: Verify) -> bool {
        if c.epoch < self.activation || c.content.hashes.len() > MAX_SET || self.strict(c.epoch) != c.prev_round.is_some() { return false; }
        if self.strict(c.epoch) && (c.prev.len() > 80 || !c.content.bounded()) { return false; }
        let d = c.digest(&self.chain);
        let good: BTreeMap<String, String> = c.votes.iter()
            .filter(|(v, s)| self.listed(v, c.epoch) && verify(v, c.epoch, &d, s)).map(|(a, b)| (a.clone(), b.clone())).collect();
        if !self.quorum_ok(c.epoch, &good) { return false; }
        let c = Cert { votes: good, ..c };
        if c.prev_round.is_some() {
            // Old votes are pruned; the final certificate still shows who signed it.
            let held = self.final_cert(c.epoch).filter(|f| f.round == c.round).cloned();
            for (w, s) in &c.votes {
                if let Some((f, old)) = held.as_ref().and_then(|f| Some((f, f.votes.get(w)?))) {
                    self.note_vote(&Vote { epoch: f.epoch, round: f.round, voter: w.clone(), prev: f.prev.clone(), content: f.content.clone(), sig: old.clone(), prev_round: f.prev_round });
                }
                self.note_vote(&Vote { epoch: c.epoch, round: c.round, voter: w.clone(), prev: c.prev.clone(), content: c.content.clone(), sig: s.clone(), prev_round: c.prev_round });
            }
        }
        // Behind our own finality and not held as final: keep it for a lagging applier.
        self.note_fork(&c);
        if self.last_final().is_some_and(|lf| c.epoch <= lf) && !self.final_.contains_key(&c.epoch) {
            let v = self.lag_pool.entry(c.epoch).or_default();
            if !v.iter().any(|x| x.digest(&self.chain) == d) && v.len() < 4 { v.push(c); }
            while self.lag_pool.len() > 8_192 { let k = *self.lag_pool.keys().next_back().unwrap(); self.lag_pool.remove(&k); }
            return true;
        }
        self.add_cert(c)
    }

    /// Record a verified vote of a scheduled epoch. False: this voter already signed a
    /// DIFFERENT vote for the same epoch and round (a conflicting double vote, kept as
    /// evidence). A dissenting vote is recorded like any other and is never evidence.
    fn note_vote(&mut self, v: &Vote) -> bool {
        let x = VoteSig { content_hash: v.content.hash(), prev: v.prev.clone(), prev_round: v.prev_round.unwrap_or(0), sig: v.sig.clone() };
        let k = (v.epoch, v.voter.clone(), v.round);
        let Some((old, _)) = self.votes_seen.get(&k) else { self.votes_seen.insert(k, (x, v.link(&self.chain))); return true };
        if (&old.content_hash, &old.prev, old.prev_round) == (&x.content_hash, &x.prev, x.prev_round) { return true; }
        let (a, b) = (old.clone(), x);
        if !self.evidence.contains_key(&v.voter) {
            tracing::warn!("[setcert] {} signed two conflicting votes for epoch {} round {}", v.voter, v.epoch, v.round);
            self.evidence.insert(v.voter.clone(), DoubleVote { voter: v.voter.clone(), epoch: v.epoch, round: v.round, a, b });
        }
        false
    }

    fn note_fork(&mut self, c: &Cert) {
        let parent = c.epoch.saturating_sub(1);
        if self.strict(parent) && self.final_digest(parent).is_some_and(|l| l != c.prev) { self.fork_at = Some(parent); }
    }
    fn add_cert(&mut self, c: Cert) -> bool {
        if self.last_final().is_some_and(|lf| c.epoch <= lf) { return false; }
        let d = c.digest(&self.chain);
        let m = self.certs.entry(c.epoch).or_default();
        if m.contains_key(&d) { return false; }
        let strict = c.prev_round.is_some();
        m.insert(d, c);
        // Journaled before this node finalizes or applies on it: after a crash it may be the
        // only one that can still show the others why it never votes for that epoch again.
        if strict { self.rev += 1; }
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
                .find(|(_, c)| { let l = c.link(&self.chain); next.values().any(|n| n.prev == l) })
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
            self.props2.retain(|(k, _), _| *k >= keep);
            self.prop_first_ms.retain(|k, _| *k >= keep);
            self.certs.retain(|k, _| *k >= keep);
            // Own votes stay from the first unapplied epoch on (final in memory is not enough:
            // a restart loses memory, 2026-12-10), at most OWN_VOTES_KEEP_MAX epochs.
            let own_keep = self.applied.map_or(keep, |a| keep.min(a + 1));
            let n = self.my_votes.len();
            self.mine.retain(|k, _| *k >= own_keep);
            self.my_votes.retain(|k, _| *k >= own_keep);
            self.adopted.retain(|k| *k >= own_keep);
            if self.my_votes.len() != n { self.rev += 1; }
            while self.my_votes.len() > OWN_VOTES_KEEP_MAX {
                let k = *self.my_votes.keys().next().unwrap();
                self.my_votes.remove(&k);
                self.mine.retain(|e, _| *e > k);
                if self.journal_from.is_some_and(|j| j <= k) { self.journal_from = Some(k + 1); }
                self.rev += 1;
            }
            self.tallies.retain(|_, (v, _)| v.epoch >= keep);
            self.votes_seen.retain(|(e, _, _), _| *e >= keep);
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
        eng.iter().map(|e| e.final_.iter().map(|(k, c)| (*k, c.link("hone-test"))).collect()).collect()
    }

    /// A node applies far behind its own finality (its final_ window long since moved on):
    /// fetched quorum certs are accepted only as a chain from its applied anchor, each named
    /// by the next; a competing quorum cert that no successor names is never accepted.
    #[test]
    fn lagging_applier_accepts_only_a_named_chain_of_fetched_certs() {
        let vs = vec!["a".to_string(), "b".to_string(), "c".to_string()];
        let mk = |epoch: u64, round: u32, prev: &str, tag: &str| {
            let content = Content { hashes: vec![format!("{tag}{epoch}")], reports: vec![], voted: None };
            let d = digest("hone-test", epoch, round, &content.hash(), prev);
            let votes = vs.iter().map(|v| (v.clone(), format!("{v}|{}", sha(d.as_bytes())))).collect();
            Cert { epoch, round, prev: prev.to_owned(), content, votes, prev_round: None }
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

    // ── Stall recovery (2026-12-11) ─────────────────────────────────────────────────
    const C: &str = "hone-test";
    impl Engine {
        fn recovery_check_t(&self, me: &str, from: u64, to: u64, applied: u64) -> Result<Vec<u64>, Vec<String>> { self.recovery_check(me, from, to, applied, false) }
    }
    /// Every vote that ever left a node, per (voter, epoch, round): two different digests
    /// in one slot is a double vote (equivocation), the invariant these tests guard.
    #[derive(Default)]
    struct Wire(BTreeMap<(String, u64, u32), String>);
    impl Wire {
        fn see(&mut self, v: &Vote) {
            let (k, d) = ((v.voter.clone(), v.epoch, v.round), v.digest(C));
            if let Some(old) = self.0.get(&k) { assert_eq!(old, &d, "DOUBLE VOTE by {} at epoch {} round {}", v.voter, v.epoch, v.round); }
            self.0.insert(k, d);
        }
    }
    /// One node's disk: its vote journal (own PROPs and votes from the first unapplied epoch,
    /// plus the proof start) and its persisted vote floor.
    #[derive(Clone, Default)]
    struct Disk { props: Vec<Prop>, votes: Vec<Vote>, journal_from: Option<u64>, floor: u64, recovery: Option<(u64, u64)>, adopted: Vec<u64> }
    fn journal(e: &Engine, me: &str, applied: u64, d: &mut Disk) {
        let (p, v) = e.own_since(me, applied + 1);
        d.props = p; d.votes = v; d.journal_from = e.journal_from(); d.adopted = e.adopted_since(applied + 1);
    }
    /// A restart: a new engine from the applied anchor and the disk only.
    fn reboot(vs: &[String], applied: u64, anchor: &str, d: &Disk, now: u64, tip: u64) -> Engine {
        let mut r = Engine::new(C, 1_000, vs.to_vec());
        r.resume(applied, anchor.into());
        r.set_journal_from(d.journal_from);
        r.restore_own(d.props.clone(), d.votes.clone());
        r.set_adopted(d.adopted.clone());
        r.stamp_restored(now);
        r.set_vote_floor(d.floor);
        r.set_applied(applied);
        r.set_recovery(d.recovery);
        r.set_tip(tip);
        r
    }
    fn feed_props(e: &mut Engine, names: &[&str], vs: &[String], from: u64, to: u64, now: u64) {
        for t in from..=to { for n in names {
            let mut q = Engine::new(C, 1_000, vs.to_vec());
            if let Some(p) = q.propose(n, t, vec![format!("h{t}")], 2, 0, &signer(n)) { e.on_prop(p, now, &verify); }
        } }
    }
    /// One synchronous round: live voters vote (sent votes go on the wire and to the other
    /// live nodes), re-send own votes and chosen certs, and finalize.
    fn round(eng: &mut [Engine], names: &[&str], live: &[bool], from: u64, to: u64, now: u64, wire: &mut Wire) {
        let n = eng.len();
        for i in 0..n {
            if !live[i] { continue; }
            let mut out = Vec::new();
            for t in from..=to { if let Some(v) = eng[i].maybe_vote(names[i], t, now, &signer(names[i])) { out.push(v); } }
            for t in from..=to { if let Some(v) = eng[i].own_vote(t) { out.push(v.clone()); } }
            for v in &out { wire.see(v); for j in 0..n { if j != i && live[j] { eng[j].on_vote(v.clone(), &verify); } } }
            let certs: Vec<Cert> = (from..=to).filter_map(|t| eng[i].chosen(t).cloned()).collect();
            for c in certs { for j in 0..n { if j != i && live[j] { eng[j].on_cert(c.clone(), &verify); } } }
        }
        for (i, e) in eng.iter_mut().enumerate() { if live[i] { e.finalize(); } }
    }
    fn names3() -> ([&'static str; 3], Vec<String>) { let n = ["a", "b", "c"]; (n, n.iter().map(|s| s.to_string()).collect()) }

    /// The 2026-12-10 incident, replayed: finality ran ahead of apply (1001..1009 final in memory,
    /// applied 1000), then both live voters restarted. With the journal kept from the first
    /// UNAPPLIED epoch they re-send their exact votes, the SAME certs form again and finality
    /// continues where it was, with no operator step and no new signature in a used slot.
    /// With the old journal (from the last final epoch) the same restart is stuck for good.
    #[test]
    fn incident_replay_restart_with_finality_ahead_of_apply_heals_itself() {
        let (names, vs) = names3();
        let live = [true, true, false]; // c (nebra) silent
        let mut wire = Wire::default();
        let mut eng: Vec<Engine> = (0..3).map(|_| { let mut e = Engine::new(C, 1_000, vs.clone()); e.resume(1_000, "d1000".into()); e.set_applied(1_000); e }).collect();
        for e in eng.iter_mut() { e.set_tip(1_012); e.set_journal_from(Some(1_001)); feed_props(e, &["a", "b"], &vs, 1_001, 1_010, 0); }
        let mut now = 0;
        for _ in 0..6 { now += 30_000; round(&mut eng, &names, &live, 1_001, 1_010, now, &mut wire); }
        assert!(eng[0].last_final() >= Some(1_009), "finality ran ahead: {:?}", eng[0].last_final());
        let before: Vec<String> = (1_001..=1_009).map(|t| eng[0].final_cert(t).unwrap().digest(C)).collect();
        for (old_journal, heals) in [(false, true), (true, false)] {
            let mut disks: Vec<Disk> = (0..2).map(|i| {
                let mut d = Disk { floor: eng[i].max_voted().unwrap(), ..Default::default() };
                journal(&eng[i], names[i], 1_000, &mut d);
                if old_journal { // the pre-fix journal: only from the last final epoch on
                    let lf = eng[i].last_final().unwrap();
                    d.votes.retain(|v| v.epoch > lf); d.props.retain(|p| p.epoch > lf); d.journal_from = None;
                }
                d
            }).collect();
            let mut r: Vec<Engine> = (0..3).map(|i| if i < 2 { reboot(&vs, 1_000, "d1000", &disks[i], now, 1_030) } else { Engine::new(C, 1_000, vs.clone()) }).collect();
            // Peers re-send their own PROPs (re-broadcast); nothing else survives the restart.
            for e in r.iter_mut().take(2) { feed_props(e, &["a", "b"], &vs, 1_001, 1_010, now); }
            let mut t = now;
            for _ in 0..20 { t += 40_000; round(&mut r, &names, &live, 1_001, 1_012, t, &mut wire); for i in 0..2 { journal(&r[i], names[i], 1_000, &mut disks[i]); } }
            if heals {
                for (k, ep) in (1_001..=1_009).enumerate() {
                    assert_eq!(r[0].final_cert(ep).map(|c| c.digest(C)), Some(before[k].clone()), "epoch {ep}: the same cert formed again");
                    assert_eq!(r[1].final_cert(ep).map(|c| c.digest(C)), Some(before[k].clone()));
                }
                assert!(r[0].recovery_check_t("a", 1_001, 1_009, 1_000).is_err(), "already final: no recovery possible");
            } else {
                assert_eq!(r[0].last_final(), Some(1_000), "old journal: stuck, the floor blocks the lost epochs");
                assert!(r[0].lost_here("a", 1_001), "and the status names them as lost");
            }
        }
    }

    /// A voter signs and journals a vote, then crashes before sending it: after the restart it
    /// sends exactly that vote. A crash BEFORE the journal write sends nothing (the driver
    /// sends only after a durable write), so a different vote later is not a double vote.
    #[test]
    fn restart_after_signing_before_broadcast_resends_the_same_bytes() {
        let (_, vs) = names3();
        let mut e = Engine::new(C, 1_000, vs.clone());
        e.resume(1_000, "d1000".into()); e.set_journal_from(Some(1_001)); e.set_tip(1_005);
        feed_props(&mut e, &["a", "b", "c"], &vs, 1_001, 1_001, 0);
        let v = e.maybe_vote("a", 1_001, 0, &signer("a")).unwrap();
        let mut d = Disk { floor: 0, ..Default::default() }; // floor is raised only after sending
        journal(&e, "a", 1_000, &mut d);
        let mut r = reboot(&vs, 1_000, "d1000", &d, 50_000, 1_005);
        feed_props(&mut r, &["b", "c"], &vs, 1_001, 1_001, 50_000);
        assert_eq!(r.own_vote(1_001), Some(&v), "restored byte for byte");
        assert!(r.maybe_vote("a", 1_001, 50_001, &signer("a")).is_none(), "no new signature for that epoch");
        // Crash before the journal write: the restarted node knows nothing, but nothing was sent.
        let r2 = reboot(&vs, 1_000, "d1000", &Disk::default(), 50_000, 1_005);
        assert!(r2.own_vote(1_001).is_none());
    }

    /// A voter restarted mid-round (votes out, no cert yet) continues its locked rounds: it
    /// does not move to a new round or prev before peers had RETRY_MS / RELOCK_MS to answer.
    #[test]
    fn restart_mid_round_continues_its_rounds_without_double_votes() {
        let (names, vs) = names3();
        let live = [true, true, true];
        let mut wire = Wire::default();
        let mut eng: Vec<Engine> = (0..3).map(|_| { let mut e = Engine::new(C, 1_000, vs.clone()); e.resume(1_000, "d1000".into()); e.set_applied(1_000); e.set_journal_from(Some(1_001)); e.set_tip(1_004); e }).collect();
        for e in eng.iter_mut() { feed_props(e, &["a", "b", "c"], &vs, 1_001, 1_004, 0); }
        // Only a votes (b and c are slow), then a restarts.
        let mut now = 1_000;
        for t in 1_001..=1_004 { if let Some(v) = eng[0].maybe_vote("a", t, now, &signer("a")) { wire.see(&v); } }
        let mut d = Disk { floor: 1_004, ..Default::default() };
        journal(&eng[0], "a", 1_000, &mut d);
        eng[0] = reboot(&vs, 1_000, "d1000", &d, now, 1_004);
        feed_props(&mut eng[0], &["a", "b", "c"], &vs, 1_001, 1_004, now);
        for _ in 0..10 { now += 9_000; round(&mut eng, &names, &live, 1_001, 1_006, now, &mut wire); }
        assert!(eng[0].last_final() >= Some(1_003));
        for t in 1_001..=1_003 { assert_eq!(eng[0].final_cert(t).unwrap().digest(C), eng[2].final_cert(t).unwrap().digest(C)); }
    }

    /// Journal lost or corrupt: no proof (journal_from None) and no own votes; every epoch at or
    /// below the floor stays refused (no automatic signing), and the status lists them as lost.
    /// A journal whose proof is contradicted by a higher floor (stale backup) loses its proof.
    #[test]
    fn a_lost_or_stale_journal_never_signs_below_the_floor() {
        let (_, vs) = names3();
        let mut e = reboot(&vs, 1_000, "d1000", &Disk { floor: 1_010, ..Default::default() }, 0, 1_060);
        feed_props(&mut e, &["a", "b", "c"], &vs, 1_001, 1_011, 0);
        for t in 1_001..=1_010 { assert!(e.maybe_vote("a", t, 99_000, &signer("a")).is_none(), "{t}"); assert!(e.lost_here("a", t)); }
        // Intact journal from 1001 holding votes 1003..1005: 1001 is provably unsigned.
        let own: Vec<Vote> = (1_003..=1_005).map(|t| { let mut v = Vote { epoch: t, round: 0, voter: "a".into(), prev: format!("p{t}"), content: Content::default(), sig: String::new(), prev_round: None }; v.sig = signer("a")(&v.digest(C)); v }).collect();
        let d = Disk { votes: own, journal_from: Some(1_001), floor: 1_005, ..Default::default() };
        let mut r = reboot(&vs, 1_000, "d1000", &d, 0, 1_060);
        feed_props(&mut r, &["a", "b", "c"], &vs, 1_001, 1_005, 0);
        assert!(!r.lost_here("a", 1_001), "the journal proves 1001 was never signed");
        assert!(r.maybe_vote("a", 1_001, 99_000, &signer("a")).is_some());
        // A floor above every journaled vote (the chain shows a vote the journal lacks): no proof.
        let mut s = reboot(&vs, 1_000, "d1000", &Disk { floor: 1_009, ..d.clone() }, 0, 1_060);
        feed_props(&mut s, &["a", "b", "c"], &vs, 1_001, 1_005, 0);
        assert_eq!(s.journal_from(), None);
        assert!(s.maybe_vote("a", 1_001, 99_000, &signer("a")).is_none(), "stale journal: refuse");
    }

    /// Its own vote, lost locally but held by a peer in a cert or tally, is ADOPTED (the same
    /// bytes) instead of signing anything new; a replayed old vote after recovery changes no
    /// final cert.
    #[test]
    fn replayed_old_votes_are_adopted_and_never_change_finality() {
        let (_, vs) = names3();
        let mut old = Vote { epoch: 1_001, round: 3, voter: "a".into(), prev: "d1000".into(), content: Content::default(), sig: String::new(), prev_round: None };
        old.sig = signer("a")(&old.digest(C));
        let mut e = reboot(&vs, 1_000, "d1000", &Disk { floor: 1_005, ..Default::default() }, 0, 1_060);
        e.set_recovery(Some((1_001, 1_005)));
        feed_props(&mut e, &["a", "b", "c"], &vs, 1_001, 1_005, 0);
        e.on_vote(old.clone(), &verify);
        let v = e.maybe_vote("a", 1_001, 999_000, &signer("a")).unwrap();
        assert_eq!(v, old, "adopted, not a new recovery vote");
        assert!(e.maybe_vote("a", 1_001, 999_001, &signer("a")).is_none());
        // Finality then ignores replays of lower rounds.
        let mut f = Engine::new(C, 1_000, vs.clone());
        f.resume(1_000, "d1000".into());
        let mk = |t: u64, r: u32, prev: &str, tag: &str| { let content = Content { hashes: vec![format!("{tag}{t}")], reports: vec![], voted: None };
            let dg = digest(C, t, r, &content.hash(), prev);
            Cert { epoch: t, round: r, prev: prev.into(), content, votes: ["a", "b"].iter().map(|v| (v.to_string(), format!("{v}|{}", sha(dg.as_bytes())))).collect(), prev_round: None } };
        let c1 = mk(1_001, RECOVERY_ROUND, "d1000", "x"); let c2 = mk(1_002, RECOVERY_ROUND, &c1.digest(C), "x");
        f.on_cert(c1.clone(), &verify); f.on_cert(c2, &verify); f.finalize();
        assert_eq!(f.final_cert(1_001).unwrap().digest(C), c1.digest(C));
        f.on_cert(mk(1_001, 0, "d1000", "old"), &verify);
        let mut stale = old.clone(); stale.round = 0; stale.sig = signer("a")(&stale.digest(C));
        f.on_vote(stale, &verify);
        f.finalize();
        assert_eq!(f.final_cert(1_001).unwrap().digest(C), c1.digest(C), "final stays final");
    }

    /// The operator command refuses anything already finalized or applied, a range not starting
    /// at the head, a range too long, a node that is not stalled or not a voter, and a range
    /// with nothing lost; a dry run changes nothing.
    #[test]
    fn operator_recovery_refuses_finalized_heights_and_misuse() {
        let (_, vs) = names3();
        let mut e = reboot(&vs, 1_000, "d1000", &Disk { floor: 1_010, ..Default::default() }, 0, 1_060);
        assert_eq!(e.recovery_check_t("a", 1_001, 1_010, 1_000), Ok((1_001..=1_010).collect()));
        let refused = |r: Result<Vec<u64>, Vec<String>>, needle: &str| { let w = r.unwrap_err(); assert!(w.iter().any(|x| x.contains(needle)), "{w:?}"); };
        refused(e.recovery_check_t("a", 999, 1_010, 1_000), "already applied");
        refused(e.recovery_check_t("a", 1_000, 1_010, 1_000), "already final");
        refused(e.recovery_check_t("a", 1_002, 1_010, 1_000), "first open epoch 1001");
        refused(e.recovery_check_t("a", 1_001, 1_001 + RECOVERY_MAX_EPOCHS, 1_000), "at most");
        refused(e.recovery_check_t("a", 1_010, 1_001, 1_000), "from <= to");
        refused(e.recovery_check_t("zed", 1_001, 1_010, 1_000), "not a set-certificate voter");
        refused(e.recovery_check_t("a", 1_011, 1_020, 1_000), "first open epoch");
        let mut q = reboot(&vs, 1_000, "d1000", &Disk { floor: 1_010, ..Default::default() }, 0, 1_015);
        refused(q.recovery_check_t("a", 1_001, 1_010, 1_000), "not stalled");
        q.set_journal_from(Some(1_001));
        q.set_tip(1_060);
        refused(q.recovery_check_t("a", 1_001, 1_010, 1_000), "nothing in the range is lost");
        // A final cert inside the range (fetched for a lagging applier) refuses it too.
        let content = Content::default();
        let dg = digest(C, 1_001, 0, &content.hash(), "d1000");
        let c = Cert { epoch: 1_001, round: 0, prev: "d1000".into(), content, votes: ["a", "b"].iter().map(|v| (v.to_string(), format!("{v}|{}", sha(dg.as_bytes())))).collect(), prev_round: None };
        e.resume(1_005, "d1005".into());
        e.on_cert(c, &verify);
        e.advance_lag(1_000, "d1000");
        refused(e.recovery_check_t("a", 1_001, 1_003, 1_000), "already final");
        // Without an approved range, a lost epoch is never voted, however long the stall.
        let mut z = reboot(&vs, 1_000, "d1000", &Disk { floor: 1_003, ..Default::default() }, 0, 9_000);
        feed_props(&mut z, &["a", "b", "c"], &vs, 1_001, 1_003, 0);
        assert!(z.maybe_vote("a", 1_001, 9_999_000, &signer("a")).is_none());
    }

    /// Two voters recover at once after losing their votes and the final certs (the case only
    /// the operator can approve): finality resumes in recovery rounds, identical on both, the
    /// orphan cert of the old chain is passed over, and no slot is ever signed twice.
    #[test]
    fn two_nodes_recovering_at_once_converge_without_double_votes() {
        let (names, vs) = names3();
        let live = [true, true, false];
        let mut wire = Wire::default();
        // Before the loss both voted 1003 round 0 on the lost cert of 1002 (on the wire).
        let old: Vec<Vote> = ["a", "b"].iter().map(|n| { let mut v = Vote { epoch: 1_003, round: 0, voter: n.to_string(), prev: "lost".into(), content: Content::default(), sig: String::new(), prev_round: None }; v.sig = signer(n)(&v.digest(C)); wire.see(&v); v }).collect();
        let mut eng: Vec<Engine> = (0..3).map(|i| {
            let mut e = reboot(&vs, 1_000, "d1000", &Disk { floor: 1_003, recovery: Some((1_001, 1_003)), ..Default::default() }, 0, 1_040);
            if i < 2 { e.restore_own(vec![], vec![old[i].clone()]); e.on_vote(old[1 - i].clone(), &verify); }
            feed_props(&mut e, &["a", "b"], &vs, 1_001, 1_005, 0); e
        }).collect();
        assert_eq!(eng[0].certs_at(1_003), 1, "the orphan cert of 1003 is back");
        // That orphan proves 1002 was final somewhere: nothing moves until the operator states
        // no node holds it (--accept-lost-final), as on 11 Dec.
        let mut now = 1;
        for _ in 0..3 { now += 40_000; round(&mut eng, &names, &live, 1_001, 1_005, now, &mut wire); }
        assert_eq!(eng[0].last_final(), Some(1_000), "refused without the statement");
        for e in eng.iter_mut() { e.set_accept_lost_final(true); }
        for _ in 0..12 { now += 40_000; round(&mut eng, &names, &live, 1_001, 1_005, now, &mut wire); }
        for e in &eng[..2] { assert!(e.last_final() >= Some(1_004), "finality resumed: {:?}", e.last_final()); }
        let c1 = eng[0].final_cert(1_001).unwrap();
        assert!(c1.round >= RECOVERY_ROUND && c1.prev == "d1000");
        assert_eq!(eng[0].final_cert(1_003).unwrap().prev, eng[0].final_cert(1_002).unwrap().digest(C), "1003 relocked onto the new 1002");
        for t in 1_001..=1_004 { assert_eq!(eng[0].final_cert(t).unwrap().digest(C), eng[1].final_cert(t).unwrap().digest(C)); }
    }

    /// Recovery during a partition: a lone recovering voter can never certify; once the
    /// partition heals, a voter that still holds the original certs hands them over and the
    /// recovering voters finalize THOSE (the original chain), never a recovery cert.
    #[test]
    fn recovery_during_a_partition_never_certifies_alone_and_adopts_surviving_certs() {
        let (names, vs) = names3();
        let mut wire = Wire::default();
        // c kept the original chain 1001..1003 (it voted with a and b before they lost theirs).
        let mut c = Engine::new(C, 1_000, vs.clone());
        c.resume(1_000, "d1000".into()); c.set_journal_from(Some(1_001)); c.set_tip(1_010);
        let mut ab: Vec<Engine> = (0..2).map(|_| { let mut e = Engine::new(C, 1_000, vs.clone()); e.resume(1_000, "d1000".into()); e.set_journal_from(Some(1_001)); e.set_tip(1_010); e }).collect();
        for e in ab.iter_mut().chain([&mut c]) { feed_props(e, &["a", "b", "c"], &vs, 1_001, 1_004, 0); }
        {
            let mut all = vec![ab.remove(0), ab.remove(0), c];
            let mut now = 0;
            for _ in 0..5 { now += 30_000; round(&mut all, &names, &[true, true, true], 1_001, 1_004, now, &mut wire); }
            c = all.pop().unwrap(); ab = all;
        }
        assert!(c.last_final() >= Some(1_003));
        let orig: Vec<String> = (1_001..=1_003).map(|t| c.final_cert(t).unwrap().digest(C)).collect();
        // a and b lose everything (journals gone, finality only in memory); the operator
        // approves recovery on both while c is cut off.
        let mut eng: Vec<Engine> = (0..3).map(|i| if i < 2 {
            let mut e = reboot(&vs, 1_000, "d1000", &Disk { floor: 1_004, recovery: Some((1_001, 1_004)), ..Default::default() }, 300_000, 1_040);
            feed_props(&mut e, &["a", "b", "c"], &vs, 1_001, 1_004, 300_000); e } else { Engine::new(C, 1_000, vs.clone()) }).collect();
        eng[2] = c;
        // Partition {a} | {b, c}: a alone never certifies anything.
        let mut now = 300_000;
        for _ in 0..6 { now += 40_000; round(&mut eng, &names, &[true, false, false], 1_001, 1_004, now, &mut wire); }
        assert_eq!(eng[0].last_final(), Some(1_000), "one voter is never a quorum");
        // Heal: c re-sends its final certs (the cert fetch / re-broadcast); a and b finalize the
        // original chain and stop recovering, with no slot signed twice.
        for t in 1_001..=1_004 { if let Some(x) = eng[2].final_cert(t).cloned().or_else(|| eng[2].chosen(t).cloned()) { eng[0].on_cert(x.clone(), &verify); eng[1].on_cert(x, &verify); } }
        for _ in 0..6 { now += 40_000; round(&mut eng, &names, &[true, true, true], 1_001, 1_006, now, &mut wire); }
        for i in 0..3 { for (k, t) in (1_001..=1_003).enumerate() {
            assert_eq!(eng[i].final_cert(t).map(|x| x.digest(C)), Some(orig[k].clone()), "node {i} epoch {t}: the original chain");
        } }
    }

    /// Crash at every step of a recovery, in each of three places (after signing before the
    /// journal write, after the write before sending, after sending): the restarted voter goes
    /// on from its journal and the approved range on disk. Finality always resumes, both voters
    /// agree, and no (voter, epoch, round) slot ever carries two different votes on the wire.
    #[test]
    fn crash_at_every_step_of_recovery_never_double_votes() {
        let (names, vs) = names3();
        for crash_step in 0..14u64 { for mode in 0..3 { for who in [0usize, 1] {
            let mut wire = Wire::default();
            let mut disks: Vec<Disk> = (0..2).map(|_| Disk { floor: 1_003, recovery: Some((1_001, 1_003)), ..Default::default() }).collect();
            let mut eng: Vec<Engine> = (0..3).map(|i| { let mut e = reboot(&vs, 1_000, "d1000", &disks[i.min(1)], 0, 1_040); feed_props(&mut e, &["a", "b"], &vs, 1_001, 1_006, 0); e }).collect();
            let mut now = 1;
            for step in 0..22u64 {
                now += 40_000;
                if step == crash_step {
                    // The crashed voter signs this step's votes, then dies at `mode`.
                    let mut pending = Vec::new();
                    for t in 1_001..=1_006 { if let Some(v) = eng[who].maybe_vote(names[who], t, now, &signer(names[who])) { pending.push(v); } }
                    if mode >= 1 { journal(&eng[who], names[who], 1_000, &mut disks[who]); }
                    if mode == 2 { for v in &pending { wire.see(v); disks[who].floor = disks[who].floor.max(v.epoch); let o = 1 - who; eng[o].on_vote(v.clone(), &verify); } }
                    eng[who] = reboot(&vs, 1_000, "d1000", &disks[who], now, 1_040);
                    feed_props(&mut eng[who], &["a", "b"], &vs, 1_001, 1_006, now);
                    continue;
                }
                round(&mut eng, &names, &[true, true, false], 1_001, 1_006, now, &mut wire);
                for i in 0..2 {
                    journal(&eng[i], names[i], 1_000, &mut disks[i]);
                    disks[i].floor = disks[i].floor.max(eng[i].max_voted().unwrap_or(0));
                }
            }
            for e in &eng[..2] { assert!(e.last_final() >= Some(1_003), "crash {crash_step} mode {mode} who {who}: final {:?}", e.last_final()); }
            for t in 1_001..=1_003 { assert_eq!(eng[0].final_cert(t).unwrap().digest(C), eng[1].final_cert(t).unwrap().digest(C)); }
        } } }
    }

    fn own(n: &str, t: u64, r: u32, prev: &str, h: &str) -> Vote {
        let mut v = Vote { epoch: t, round: r, voter: n.into(), prev: prev.into(), content: Content { hashes: vec![h.into()], reports: vec![], voted: None }, sig: String::new(), prev_round: None };
        v.sig = signer(n)(&v.digest(C)); v }

    /// Adversary finding (all three reviewers): after adopting its round-0 vote, a voter whose
    /// round-3 vote then shows up must not sign round 3 (or any round) by the normal rules;
    /// it re-sends only, and with an approved recovery it signs only above every round seen.
    /// The adopted mark survives a restart.
    #[test]
    fn an_adopted_vote_is_resent_only_never_a_used_round() {
        let (_, vs) = names3();
        let mut wire = Wire::default();
        let mut e = reboot(&vs, 1_000, "d1000", &Disk { floor: 1_005, ..Default::default() }, 0, 1_060);
        feed_props(&mut e, &["a", "b", "c"], &vs, 1_001, 1_005, 0);
        let (v0, v3) = (own("a", 1_001, 0, "d1000", "x"), own("a", 1_001, 3, "d1000", "y"));
        wire.see(&v0); wire.see(&v3);
        e.on_vote(v0.clone(), &verify);
        assert_eq!(e.maybe_vote("a", 1_001, 10_000, &signer("a")), Some(v0.clone()), "adopted");
        e.on_vote(v3.clone(), &verify);
        let mut b3 = own("b", 1_001, 3, "d1000", "z"); b3.voter = "b".into(); b3.sig = signer("b")(&b3.digest(C));
        e.on_vote(b3, &verify);
        for k in 1..20 { assert!(e.maybe_vote("a", 1_001, 10_000 + k * RETRY_MS, &signer("a")).is_none(), "no new round without recovery"); }
        assert!(e.lost_here("a", 1_001), "listed as lost for the operator");
        let mut d = Disk { floor: 1_005, ..Default::default() };
        journal(&e, "a", 1_000, &mut d);
        let mut r = reboot(&vs, 1_000, "d1000", &d, 500_000, 1_060);
        feed_props(&mut r, &["a", "b", "c"], &vs, 1_001, 1_005, 500_000);
        r.on_vote(v3.clone(), &verify);
        assert!(r.maybe_vote("a", 1_001, 900_000, &signer("a")).is_none(), "adopted survives the restart");
        r.set_recovery(Some((1_001, 1_005)));
        let v = r.maybe_vote("a", 1_001, 900_000, &signer("a")).unwrap();
        wire.see(&v);
        assert!(v.round > 3 && v.round >= RECOVERY_ROUND);
    }

    /// Another instance with this key (or partly restored state): a vote of ours at or above our
    /// own round that this engine did not make stops normal signing for that epoch.
    /// 2026-12-11, epoch 460581: c's PROP reached a only, and c (nebra) never re-sends it. a and
    /// b voted the same hashes with different reports (a's carries c's d_report), so their
    /// contents never converged and no round ever certified. Once a relays the PROPs it holds
    /// (voter_step's re-broadcast), b's content matches, b re-votes, a joins: final.
    #[test]
    fn a_prop_seen_by_one_voter_only_is_relayed_and_the_voters_converge() {
        let (names, vs) = names3();
        let live = [true, true, false];
        let mut wire = Wire::default();
        let mut eng: Vec<Engine> = (0..3).map(|_| { let mut e = Engine::new(C, 1_000, vs.clone()); e.resume(1_000, "d1000".into()); e.set_applied(1_000); e.set_tip(1_010); e }).collect();
        for t in 1_001..=1_003 {
            for n in ["a", "b"] {
                let mut q = Engine::new(C, 1_000, vs.clone());
                let p = q.propose(n, t, vec![format!("h{t}")], 2, 0, &signer(n)).unwrap();
                eng[0].on_prop(p.clone(), 0, &verify); eng[1].on_prop(p, 0, &verify);
            }
        }
        // c's PROP for 1001, with its own d_report, reaches a only.
        let mut q = Engine::new(C, 1_000, vs.clone());
        let pc = q.propose("c", 1_001, vec!["h1001".into()], 4, 0, &signer("c")).unwrap();
        eng[0].on_prop(pc, 0, &verify);
        let mut now = 100_000;
        for _ in 0..12 { round(&mut eng, &names, &live, 1_001, 1_003, now, &mut wire); now += RETRY_MS; }
        assert_eq!(eng[0].last_final(), Some(1_000), "split on reports alone: stuck without the relay");
        assert_eq!(eng[1].last_final(), Some(1_000));
        // The relay: a re-broadcasts every PROP it holds for the stuck epoch.
        let held: Vec<Prop> = eng[0].props_at(1_001).cloned().collect();
        assert_eq!(held.len(), 3);
        for p in held { eng[1].on_prop(p, now, &verify); }
        for _ in 0..12 { round(&mut eng, &names, &live, 1_001, 1_003, now, &mut wire); now += RETRY_MS; }
        assert!(eng[0].last_final() >= Some(1_002) && eng[1].last_final() >= Some(1_002), "converged: {:?} {:?}", eng[0].last_final(), eng[1].last_final());
        assert_eq!(eng[0].final_cert(1_001), eng[1].final_cert(1_001));
    }

    #[test]
    fn a_foreign_vote_of_our_own_key_stops_normal_signing() {
        let (_, vs) = names3();
        let mut e = Engine::new(C, 1_000, vs.clone());
        e.resume(1_000, "d1000".into()); e.set_journal_from(Some(1_001)); e.set_tip(1_010);
        feed_props(&mut e, &["a", "b", "c"], &vs, 1_001, 1_001, 0);
        let mine = e.maybe_vote("a", 1_001, 0, &signer("a")).unwrap();
        e.on_vote(own("a", 1_001, mine.round + 1, "d1000", "twin"), &verify);
        for k in 1..10 { assert!(e.maybe_vote("a", 1_001, k * 40_000, &signer("a")).is_none()); }
        assert_eq!(e.journal_from(), None, "journal proof void");
    }

    /// Adversary finding: a cert naming a parent this node does not hold proves that parent was
    /// final somewhere; recovery is refused unless the operator states it checked every node.
    #[test]
    fn recovery_over_a_proven_final_needs_explicit_acceptance() {
        let (_, vs) = names3();
        let mut e = reboot(&vs, 1_000, "d1000", &Disk { floor: 1_003, ..Default::default() }, 0, 1_060);
        let mk = |t: u64, prev: &str| { let content = Content::default(); let dg = digest(C, t, 0, &content.hash(), prev);
            Cert { epoch: t, round: 0, prev: prev.into(), content, votes: ["a", "b"].iter().map(|v| (v.to_string(), format!("{v}|{}", sha(dg.as_bytes())))).collect(), prev_round: None } };
        e.on_cert(mk(1_003, "lost-1002"), &verify);
        let w = e.recovery_check("a", 1_001, 1_003, 1_000, false).unwrap_err();
        assert!(w.iter().any(|x| x.contains("FINAL somewhere")), "{w:?}");
        assert!(e.recovery_check("a", 1_001, 1_003, 1_000, true).is_ok());
        assert!(e.recovery_check("a", 1_001, 1_004, 1_000, true).unwrap_err().iter().any(|x| x.contains("above every epoch")));
        // Approved before the evidence arrived: the evidence still stops new recovery votes.
        let mut f = reboot(&vs, 1_000, "d1000", &Disk { floor: 1_003, recovery: Some((1_001, 1_003)), ..Default::default() }, 0, 1_060);
        feed_props(&mut f, &["a", "b", "c"], &vs, 1_001, 1_003, 0);
        f.on_cert(mk(1_003, "lost-1002"), &verify);
        assert!(f.maybe_vote("a", 1_001, 9_000_000, &signer("a")).is_none(), "proven final: refused");
        f.set_accept_lost_final(true);
        f.set_recovery_after(9_500_000);
        assert!(f.maybe_vote("a", 1_001, 9_000_000, &signer("a")).is_none(), "peers are asked first");
        assert!(f.maybe_vote("a", 1_001, 9_600_000, &signer("a")).is_some(), "the operator accepted it");
        // A voter that lost nothing may join a range blocked by such certs, only when accepted.
        let mut g = reboot(&vs, 1_000, "d1000", &Disk { floor: 1_003, journal_from: Some(1_001), votes: vec![own("a", 1_003, 0, "lost-1002", "q")], ..Default::default() }, 0, 1_060);
        g.on_cert(mk(1_003, "lost-1002"), &verify);
        assert!(g.recovery_check("a", 1_001, 1_003, 1_000, false).is_err());
        assert_eq!(g.recovery_check("a", 1_001, 1_003, 1_000, true), Ok(vec![]));
        g.set_recovery(Some((1_001, 1_003)));
        assert!(g.in_recovery(1_023) && !g.in_recovery(1_024), "bounded above");
    }

    /// Adversary findings: recovery changes cert choice only inside its range; a replayed old
    /// cert of the applied anchor epoch never becomes the next epoch's prev.
    #[test]
    fn recovery_is_scoped_and_replayed_anchor_certs_are_ignored() {
        let (_, vs) = names3();
        let mk = |t: u64, r: u32, prev: &str, tag: &str| { let content = Content { hashes: vec![format!("{tag}{t}")], reports: vec![], voted: None };
            let dg = digest(C, t, r, &content.hash(), prev);
            Cert { epoch: t, round: r, prev: prev.into(), content, votes: ["a", "b"].iter().map(|v| (v.to_string(), format!("{v}|{}", sha(dg.as_bytes())))).collect(), prev_round: None } };
        let mut e = reboot(&vs, 1_000, "d1000", &Disk::default(), 0, 1_060);
        e.on_cert(mk(1_000, 0, "d999", "old"), &verify);
        assert!(e.chosen(1_000).is_none(), "the anchor's own final digest only");
        assert_eq!(e.prev_for(1_001), Some("d1000".into()));
        // In range: linked first; outside: lowest round as before.
        let link = mk(1_001, 9, "d1000", "l"); let orphan = mk(1_001, 0, "gone", "o");
        e.on_cert(link.clone(), &verify); e.on_cert(orphan.clone(), &verify);
        e.set_recovery(Some((1_001, 1_001)));
        assert_eq!(e.chosen(1_001).unwrap().digest(C), link.digest(C));
        e.set_recovery(Some((1_002, 1_003)));
        assert_eq!(e.chosen(1_001).unwrap().digest(C), orphan.digest(C), "before the range: unchanged rule");
    }

    /// Own votes are kept from the first unapplied epoch on, not only from the last final one.
    #[test]
    fn own_votes_of_final_but_unapplied_epochs_are_kept() {
        let (names, vs) = names3();
        let mut wire = Wire::default();
        let mut eng: Vec<Engine> = (0..3).map(|_| { let mut e = Engine::new(C, 1_000, vs.clone()); e.resume(1_000, "d1000".into()); e.set_applied(1_000); e.set_tip(1_060); e }).collect();
        for e in eng.iter_mut() { feed_props(e, &["a", "b", "c"], &vs, 1_001, 1_040, 0); }
        let mut now = 0;
        for _ in 0..30 { now += 30_000; round(&mut eng, &names, &[true; 3], 1_001, 1_040, now, &mut wire); }
        assert!(eng[0].last_final() >= Some(1_030), "{:?}", eng[0].last_final());
        assert!(eng[0].own_vote(1_001).is_some(), "final 30 epochs ago but not applied: still journaled");
        eng[0].set_applied(1_020); eng[0].finalize();
        assert!(eng[0].own_vote(1_020).is_none() && eng[0].own_vote(1_021).is_some());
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
            let mut pb = Prop { epoch: ep, voter: "b".into(), hashes: hs.clone(), d_report: 3, sig: String::new(), votes: None };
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
        let mut v = Vote { epoch: 10, round: 0, voter: "josh".into(), prev: genesis_prev(10), content: Content::default(), sig: String::new(), prev_round: None };
        v.sig = signer("josh")(&v.digest("c"));
        assert!(e.on_vote(v.clone(), &verify).is_none());
        let mut v2 = v.clone(); v2.voter = "josh@aa".into(); v2.sig = signer("josh@aa")(&v2.digest("c"));
        assert!(e.on_vote(v2, &verify).is_none(), "two seats of one operator are not a quorum");
        let mut f = v.clone(); f.voter = "shin".into(); f.sig = "shin|bogus".into();
        assert!(e.on_vote(f, &verify).is_none());
    }

    // ── Scheduled voter sets (voters-1211) ───────────────────────────────────────────

    #[test]
    fn bft_quorum_survives_one_double_voter_and_keeps_liveness() {
        assert_eq!((1..=8).map(bft_quorum).collect::<Vec<_>>(), vec![1, 2, 2, 3, 4, 4, 5, 6]);
        for n in 1..=MAX_VOTERS {
            let (q, f) = (bft_quorum(n), (n - 1) / 3);
            assert!(2 * q >= n + f + 1, "n={n}: two quorums share an honest voter");
            assert!(n - q >= f, "n={n}: f voters down still leaves a quorum");
        }
    }

    fn sv(v: &[&str]) -> Vec<String> { v.iter().map(|x| x.to_string()).collect() }
    fn vote(e: u64, who: &str, hashes: &[&str]) -> Vote {
        let content = Content { hashes: sv(hashes), reports: vec![], voted: None };
        let mut v = Vote { epoch: e, round: 0, voter: who.into(), prev: genesis_prev(10), content, sig: String::new(), prev_round: None };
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
        assert_eq!(legacy.certs_at(10), 2, "legacy 2-of-3: the double vote completes both");
        let mut bft = Engine::new("c", 10, sv(&["a", "b", "m"]));
        bft.set_schedule([(10, sv(&["a", "b", "c", "m"]))], 0);
        for v in [svote(10, "a", &["x"]), svote(10, "c", &["x"]), svote(10, "m", &["x"]), svote(10, "b", &["y"]), svote(10, "m", &["y"])] { bft.on_vote(v, &verify); }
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
        e.on_vote(svote(20, "a", &[]), &verify);
        assert!(e.on_vote(svote(20, "c", &[]), &verify).is_none(), "c is retired at 20");
        assert!(e.on_vote(svote(20, "d", &[]), &verify).is_some(), "d is added at 20");
        assert!(e.propose("c", 20, vec![], 3, 0, &signer("c")).is_none());
        assert!(e.propose("d", 19, vec![], 3, 0, &signer("d")).is_none());
        // A gossiped cert of 20 signed by retired voters is refused.
        let mut f = Engine::new("c", 10, sv(&["a", "b", "c"]));
        f.set_schedule([(20, sv(&["a", "b", "d"]))], 0);
        let v1 = svote(20, "b", &[]); let v2 = svote(20, "c", &[]);
        let forged = Cert { epoch: 20, round: 0, prev: v1.prev.clone(), content: v1.content.clone(),
            votes: [("b".to_string(), v1.sig), ("c".to_string(), v2.sig)].into(), prev_round: Some(0) };
        assert!(!f.on_cert(forged, &verify));
    }

    /// The same vote / certificate in the scheduled-set form (names the parent's round).
    fn svote(e: u64, who: &str, hashes: &[&str]) -> Vote {
        let mut v = Vote { prev_round: Some(0), ..vote(e, who, hashes) };
        v.sig = signer(who)(&v.digest("c"));
        v
    }
    fn scert(e: u64, round: u32, prev: &str, prev_round: u32, hashes: &[&str], who: &[&str]) -> Cert {
        let mut c = Cert { prev_round: Some(prev_round), ..cert_at(e, round, prev, hashes, &[]) };
        let d = c.digest("c");
        c.votes = who.iter().map(|w| (w.to_string(), signer(w)(&d))).collect();
        c
    }
    fn cert_at(e: u64, round: u32, prev: &str, hashes: &[&str], who: &[&str]) -> Cert {
        let content = Content { hashes: sv(hashes), reports: vec![], voted: None };
        let d = digest("c", e, round, &content.hash(), prev);
        Cert { epoch: e, round, prev: prev.into(), content, votes: who.iter().map(|w| (w.to_string(), signer(w)(&d))).collect(), prev_round: None }
    }

    /// Adversary 1211 #1: a voter holds back a round-0 cert X0 while round-1 cert X1 goes
    /// public; honest voters lock T+1 on X1. Under a scheduled set they never move to X0
    /// (lower round), so it cannot get honest signatures on two prevs.
    #[test]
    fn a_held_back_lower_round_cert_never_moves_an_honest_lock() {
        let mut e = Engine::new("c", 10, sv(&["a", "b", "m"]));
        e.set_schedule([(10, sv(&["a", "b", "d", "m"]))], 0);
        let g = genesis_prev(10);
        let x1 = scert(10, 1, &g, 0, &["x"], &["a", "b", "m"]);
        assert!(e.on_cert(x1.clone(), &verify));
        e.on_prop(Prop { epoch: 11, voter: "b".into(), hashes: vec![], d_report: 3, votes: None, sig: signer("b")(&prop_message("c", &Prop { epoch: 11, voter: "b".into(), hashes: vec![], d_report: 3, sig: String::new(), votes: None })) }, 0, &verify);
        e.propose("a", 11, vec![], 3, 0, &signer("a"));
        e.on_prop(Prop { epoch: 11, voter: "d".into(), hashes: vec![], d_report: 3, votes: None, sig: signer("d")(&prop_message("c", &Prop { epoch: 11, voter: "d".into(), hashes: vec![], d_report: 3, sig: String::new(), votes: None })) }, 0, &verify);
        let v = e.maybe_vote("a", 11, 10_000, &signer("a")).expect("a votes 11");
        assert_eq!((v.prev, v.prev_round), (x1.link("c"), Some(1)));
        let x0 = scert(10, 0, &g, 0, &["y"], &["a", "b", "m"]);
        assert!(e.on_cert(x0.clone(), &verify));
        assert_eq!(e.chosen(10).unwrap().digest("c"), x1.digest("c"), "highest round stays chosen");
        for t in [10_000 + RELOCK_MS + RETRY_MS, 10_000 + 3 * RELOCK_MS] {
            if let Some(v) = e.maybe_vote("a", 11, t, &signer("a")) { assert_eq!(v.prev, x1.link("c"), "lock moved down"); }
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

    // ── Three active voters, one standby (2 of 3 settle) ─────────────────────────────

    fn set3(active: &[&str], standby: &[&str], also: &[&str]) -> VoterSet {
        VoterSet { standby: sv(standby), also: sv(also), ..sv(active).into() }
    }
    fn prop(e: u64, who: &str, hashes: &[&str]) -> Prop {
        let mut p = Prop { epoch: e, voter: who.into(), hashes: sv(hashes), d_report: 3, sig: String::new(), votes: None };
        p.sig = signer(who)(&prop_message("c", &p));
        p
    }
    fn step(e: &mut Engine, who: &str, t: u64, now: u64) -> Option<Vote> { e.maybe_vote(who, t, now, &signer(who)) }

    /// Lost messages alone, nobody signing twice. A and B certify X for epoch 10 but A never
    /// hears it, and certifies Y one round later with C. Returns what (a, b, c) have final at 10.
    fn lost_certificate_script(scheduled: bool) -> Vec<Option<Vec<String>>> {
        let mk = || {
            let mut e = Engine::new("c", 10, sv(&["a", "b", "c"]));
            if scheduled { e.set_schedule([(10, set3(&["a", "b", "c"], &[], &[]))], 0); }
            for w in ["a", "b", "c"] { for t in [11u64, 12] { e.on_prop(prop(t, w, &[]), 0, &verify); } }
            e
        };
        let (mut a, mut b, mut c) = (mk(), mk(), mk());
        for e in [&mut a, &mut b] { e.on_prop(prop(10, "a", &["x"]), 0, &verify); e.on_prop(prop(10, "b", &["x"]), 0, &verify); }
        for w in ["a", "b", "c"] { c.on_prop(prop(10, w, if w == "c" { &["y"] } else { &["x"] }), 0, &verify); }
        let mut now = 10_000;
        let va = step(&mut a, "a", 10, now).unwrap();
        step(&mut b, "b", 10, now).unwrap();
        assert!(b.on_vote(va, &verify).is_some(), "B holds the certificate of X at round 0");
        // B is cut off. C's PROP reaches A: both vote x+y in round 1, and both certify it.
        a.on_prop(prop(10, "c", &["y"]), now, &verify);
        now += RETRY_MS;
        let va = step(&mut a, "a", 10, now).unwrap();
        assert_eq!(va.round, 1);
        c.on_vote(va, &verify);
        let vc = step(&mut c, "c", 10, now).unwrap();
        a.on_vote(vc, &verify);
        assert!(a.certs_at(10) == 1 && c.certs_at(10) == 1);
        // Both vote 11 on Y; only C hears the other, so only C settles 10 as Y.
        let va = step(&mut a, "a", 11, now).unwrap();
        step(&mut c, "c", 11, now).unwrap();
        c.on_vote(va, &verify);
        c.finalize();
        // C is cut off, B is back: A hears B's certificate of X (and B hears A's of Y).
        let (x, y) = (b.best(10).unwrap().clone(), a.best(10).unwrap().clone());
        a.on_cert(x, &verify);
        if scheduled { b.on_cert(y, &verify); }
        for _ in 0..12 {
            now += RETRY_MS;
            for t in [10, 11, 12] {
                step(&mut a, "a", t, now); step(&mut b, "b", t, now);
                if let Some(v) = a.own_vote(t).cloned() { b.on_vote(v, &verify); }
                if let Some(v) = b.own_vote(t).cloned() { a.on_vote(v, &verify); }
            }
            a.finalize(); b.finalize();
        }
        [a, b, c].iter().map(|e| e.final_cert(10).map(|c| c.content.hashes.clone())).collect()
    }
    /// The old rule splits on lost messages alone (2 of 3, and the live 2-voter-quorum chain
    /// runs it today); the scheduled-set rule does not, with the very same losses.
    #[test]
    fn lost_messages_split_the_legacy_rule_but_never_a_scheduled_set() {
        let old = lost_certificate_script(false);
        assert_eq!((&old[0], &old[2]), (&Some(sv(&["x"])), &Some(sv(&["x", "y"]))), "legacy: A and C settled epoch 10 differently");
        let new = lost_certificate_script(true);
        assert!(new.iter().all(|x| *x == Some(sv(&["x", "y"]))), "scheduled: one decision everywhere, {new:?}");
    }

    /// One machine of the simulated network.
    struct Node { name: &'static str, e: Engine, up: bool, side: u8, applied: BTreeMap<u64, Cert> }
    /// A network that loses messages, splits and heals, where machines crash and come back with
    /// their vote journal. Names may repeat (one key on two machines signs twice for real).
    struct Net { n: Vec<Node>, sched: Vec<(u64, VoterSet)>, q: VecDeque<(u64, usize, Msg)>, rng: Rng, now: u64, drop: u64, cut: BTreeSet<(usize, usize)> }
    const A0: u64 = 1_000;
    impl Net {
        fn new(seed: u64, names: &[&'static str], sched: Vec<(u64, VoterSet)>, drop: u64) -> Net {
            let mut w = Net { n: vec![], sched, q: VecDeque::new(), rng: Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1), now: 0, drop, cut: BTreeSet::new() };
            for name in names { let e = w.engine(); w.n.push(Node { name, e, up: true, side: 0, applied: BTreeMap::new() }); }
            w
        }
        fn engine(&self) -> Engine { let mut e = Engine::new("c", A0, sv(&["zz"])); e.set_schedule(self.sched.clone(), 0); e.set_journal_from(Some(0)); e }
        fn tip(&self) -> u64 { A0 + self.now / 30_000 }
        fn crash_and_return(&mut self, i: usize) {
            let (old, name) = (std::mem::replace(&mut self.n[i].e, Engine::new("c", A0, vec![])), self.n[i].name);
            let mut e = self.engine();
            let lf = old.last_final();
            if let Some(lf) = lf { e.resume(lf, old.final_digest(lf).unwrap()); if let Some(c) = old.final_cert(lf) { e.set_anchor_round(c.round); } }
            let (p, v) = old.own_since(name, lf.map_or(A0, |x| x + 1));
            for c in old.own_certs(lf.map_or(A0, |x| x + 1)) { e.on_cert(c, &verify); }
            e.restore_own(p, v);
            e.stamp_restored(self.now);
            if let Some(m) = old.max_voted() { e.set_vote_floor(m); }
            self.n[i].e = e;
        }
        fn send(&mut self, from: usize, m: &Msg) {
            for to in 0..self.n.len() {
                if to == from || !self.n[to].up || self.n[to].side != self.n[from].side || self.cut.contains(&(from, to)) || self.rng.next() % 100 < self.drop { continue; }
                let at = self.now + self.rng.next() % 4_000;
                self.q.push_back((at, to, m.clone()));
            }
        }
        /// One second.
        fn tick(&mut self) {
            self.now += 1_000;
            let (tip, now) = (self.tip(), self.now);
            let mut due = Vec::new();
            self.q.retain(|x| if x.0 <= now { due.push(x.clone()); false } else { true });
            while !due.is_empty() {
                let k = self.rng.next() as usize % due.len();
                let (_, to, m) = due.swap_remove(k);
                if !self.n[to].up { continue; }
                let e = &mut self.n[to].e;
                let formed = match m { Msg::P(p) => { e.on_prop(p, now, &verify); None } Msg::V(v) => e.on_vote(v, &verify), Msg::C(c) => { e.on_cert(c, &verify); None } };
                if let Some(c) = formed { self.send(to, &Msg::C(c)); }
            }
            for i in 0..self.n.len() {
                if !self.n[i].up { continue; }
                let name = self.n[i].name;
                let s = signer(name);
                self.n[i].e.set_tip(tip);
                let first = self.n[i].e.last_final().map_or(A0, |x| x + 1);
                let mut out = Vec::new();
                for t in first..=tip.min(first + 32) {
                    if t + 1 <= tip && self.n[i].e.own_prop(name, t).is_none() {
                        // Each voter knows a random part of the entries due at t.
                        let held: Vec<String> = (0..4).filter(|_| self.rng.next() % 2 == 0).map(|k| format!("e{t}-{k}")).collect();
                        if let Some(p) = self.n[i].e.propose(name, t, held, 3, now, &s) { out.push(Msg::P(p)); }
                    }
                    if let Some(v) = self.n[i].e.maybe_vote(name, t, now, &s) { out.push(Msg::V(v)); }
                    if (now / 1_000 + i as u64) % 10 == 0 && t + 2 <= tip {
                        let e = &self.n[i].e;
                        out.extend(e.props_at(t).cloned().map(Msg::P));
                        out.extend(e.own_vote(t).cloned().map(Msg::V));
                        out.extend(e.chosen(t).cloned().map(Msg::C));
                    }
                }
                for m in out { self.send(i, &m); }
                // Behind: fetch final certificates from anyone reachable.
                if (now / 1_000 + i as u64) % 10 == 5 && first + 3 < tip {
                    let j = self.rng.next() as usize % self.n.len();
                    if self.n[j].up && self.n[j].side == self.n[i].side && !self.cut.contains(&(j, i)) {
                        let cs: Vec<Cert> = (first.saturating_sub(1)..first + 31).filter_map(|t| self.n[j].applied.get(&t).cloned()).collect();
                        for c in cs { self.n[i].e.on_cert(c, &verify); }
                    }
                }
                for c in self.n[i].e.finalize() { assert!(self.n[i].applied.insert(c.epoch, c).is_none(), "an epoch settled twice on one machine"); }
                let a = self.n[i].e.last_final();
                if let Some(a) = a { self.n[i].e.set_applied(a); }
            }
        }
        fn run(&mut self, secs: u64) { for _ in 0..secs { self.tick(); } }
        /// Every epoch two machines both settled, they settled the same.
        fn fork(&self) -> Option<u64> {
            let mut m: BTreeMap<u64, String> = BTreeMap::new();
            for n in &self.n { for (t, c) in &n.applied {
                if m.entry(*t).or_insert_with(|| c.link("c")) != &c.link("c") { return Some(*t); }
            } }
            None
        }
        /// What every machine holds around its first open epoch (for a failing seed).
        fn dump(&self) {
            for n in &self.n {
                let f = n.e.last_final().unwrap_or(0);
                println!("{} final {f} floor {} journal {:?} adopted {:?}", n.name, n.e.vote_floor, n.e.journal_from, n.e.adopted);
                for t in f..=f + 2 {
                    println!("  {t}: own {:?} best {:?} votes {:?} props {:?}", n.e.own_vote(t).map(|v| (v.round, v.prev_round, v.link("c")[..6].to_string(), v.prev[..6].to_string())),
                        n.e.best(t).map(|c| (c.round, c.prev_round, c.link("c")[..6].to_string(), c.prev[..6].to_string(), c.votes.keys().cloned().collect::<String>())),
                        n.e.tallies.values().filter(|(v, _)| v.epoch == t).map(|(v, s)| (v.round, v.prev_round, v.link("c")[..6].to_string(), s.keys().cloned().collect::<String>())).collect::<Vec<_>>(),
                        n.e.props.get(&t).map(|p| p.keys().cloned().collect::<String>()));
                }
            }
        }
        fn final_of(&self, i: usize) -> u64 { self.n[i].e.last_final().unwrap_or(0) }
    }
    /// a, b, c active, d on standby; d replaces a at 1012, a replaces b at 1024 (each with its
    /// handover epoch that needs both sets).
    fn rotating() -> Vec<(u64, VoterSet)> {
        vec![(A0, set3(&["a", "b", "c"], &["d"], &[])),
            (1_012, set3(&["b", "c", "d"], &["a"], &["a", "b", "c"])), (1_013, set3(&["b", "c", "d"], &["a"], &[])),
            (1_024, set3(&["a", "c", "d"], &["b"], &["b", "c", "d"])), (1_025, set3(&["a", "c", "d"], &["b"], &[]))]
    }

    /// Random splits, losses and crashes, across two swaps of the active voters: nobody signs
    /// twice, so no two machines ever settle an epoch differently, and nobody is accused. When
    /// the network heals, the chain catches up.
    #[test]
    fn splits_losses_and_crashes_never_fork_two_of_three_and_heal() {
        let seeds = std::env::var("HONE_SIM_SEEDS").ok().and_then(|v| v.parse().ok()).unwrap_or(3u64);
        for seed in 1..=seeds {
            let mut w = Net::new(seed, &["a", "b", "c", "d"], rotating(), 10 + seed % 4 * 15);
            while w.tip() < 1_036 {
                for i in 0..4 {
                    w.n[i].side = (w.rng.next() % 2) as u8;
                    let up = w.rng.next() % 5 > 0;
                    if up && !w.n[i].up { w.crash_and_return(i); }
                    w.n[i].up = up;
                }
                let s = 10 + w.rng.next() % 90;
                w.run(s);
                assert_eq!(w.fork(), None, "seed {seed}");
            }
            for i in 0..4 { w.n[i].side = 0; if !w.n[i].up { w.n[i].up = true; w.crash_and_return(i); } }
            w.drop = 5;
            w.run(1_500);
            assert_eq!(w.fork(), None, "seed {seed}");
            for i in 0..4 {
                if w.final_of(i) + 6 < w.tip() { w.dump(); }
                assert!(w.final_of(i) + 6 >= w.tip(), "seed {seed}: node {i} at {} of {}", w.final_of(i), w.tip());
                assert!(w.n[i].e.evidence().is_empty(), "seed {seed}: an honest voter was accused");
            }
        }
    }

    /// Harsher: single directions between machines cut and back every few seconds, so votes
    /// and certificates reach some machines and not others at the worst moments (this finds a
    /// broken lock rule, see the mutation note in the commit).
    #[test]
    fn one_way_cuts_at_bad_moments_never_fork() {
        let seeds = std::env::var("HONE_SIM_SEEDS").ok().and_then(|v| v.parse().ok()).unwrap_or(3u64);
        for seed in 1..=seeds {
            let mut w = Net::new(seed, &["a", "b", "c", "d"], rotating(), 0);
            while w.tip() < 1_030 {
                w.cut = (0..16).map(|k| (k / 4, k % 4)).filter(|_| w.rng.next() % 100 < 55).collect();
                if w.rng.next() % 4 == 0 { let i = w.rng.next() as usize % 4; w.crash_and_return(i); }
                let s = 1 + w.rng.next() % 12;
                w.run(s);
            }
            assert_eq!(w.fork(), None, "seed {seed}");
            w.cut.clear();
            w.run(900);
            assert_eq!(w.fork(), None, "seed {seed}");
            for i in 0..4 { assert!(w.final_of(i) + 6 >= w.tip() && w.n[i].e.evidence().is_empty(), "seed {seed}: node {i} at {} of {}", w.final_of(i), w.tip()); }
        }
    }

    /// One active voter dead: the other two keep settling, and across the swap the standby
    /// takes its place, with no pause longer than a few epochs.
    #[test]
    fn a_dead_active_voter_is_replaced_without_a_stall() {
        let sched = vec![(A0, set3(&["a", "b", "c"], &["d"], &[])), (1_012, set3(&["b", "c", "d"], &["a"], &["a", "b", "c"])), (1_013, set3(&["b", "c", "d"], &["a"], &[]))];
        for seed in 1..=8 {
            let mut w = Net::new(seed, &["a", "b", "c", "d"], sched.clone(), 10);
            w.n[0].up = false;
            for _ in 0..24 { w.run(30); assert!(w.tip() < A0 + 6 || w.final_of(1) + 6 >= w.tip(), "seed {seed}: {} of {}", w.final_of(1), w.tip()); }
            // After the swap a second loss (b) is survived too: c and d settle.
            w.n[1].up = false;
            w.run(600);
            assert!(w.final_of(3) + 6 >= w.tip() && w.fork().is_none(), "seed {seed}");
        }
    }

    /// Two active voters gone: the third and the standby do NOT carry on by themselves (from
    /// inside, that looks exactly like a split with the other two alive on the far side), so
    /// the chain waits, and goes on when one is back. Split two against two: the side with two
    /// active voters settles, the other does not.
    #[test]
    fn a_standby_never_replaces_a_voter_by_itself_during_a_stall_or_split() {
        let sched = vec![(A0, set3(&["a", "b", "c"], &["d"], &[]))];
        let mut w = Net::new(3, &["a", "b", "c", "d"], sched.clone(), 0);
        w.run(300);
        w.n[0].up = false; w.n[1].up = false;
        let was = w.final_of(2);
        w.run(900);
        assert!(w.final_of(2) <= was + 2, "c and the standby settled alone");
        w.n[1].up = true; w.crash_and_return(1);
        w.run(900);
        assert!(w.final_of(2) + 6 >= w.tip() && w.fork().is_none(), "{} of {}", w.final_of(2), w.tip());
        let mut w = Net::new(4, &["a", "b", "c", "d"], sched, 0);
        w.run(300);
        w.n[2].side = 1; w.n[3].side = 1;
        let was = w.final_of(2);
        w.run(900);
        assert!(w.final_of(0) + 6 >= w.tip() && w.final_of(2) <= was + 2);
        w.n[2].side = 0; w.n[3].side = 0;
        w.run(900);
        assert!((0..4).all(|i| w.final_of(i) + 6 >= w.tip()) && w.fork().is_none());
    }

    /// The price of 2 of 3, kept honest: one key on two machines, each on its own side of a
    /// split, settles two different histories. 3 of 4 does not. Once the sides meet, the double
    /// vote is proven from the signatures alone.
    #[test]
    fn one_double_voter_and_a_split_fork_two_of_three_but_not_three_of_four() {
        let go = |set: VoterSet| {
            let mut w = Net::new(7, &["a", "b", "c", "d", "c"], vec![(A0, set)], 0);
            w.n[1].side = 1; w.n[4].side = 1; // b and the second c
            w.n[3].side = 1;
            w.run(600);
            let fork = w.fork();
            for n in &mut w.n { n.side = 0; }
            w.run(60);
            (fork, w.n.iter().flat_map(|n| n.e.evidence()).map(|d| d.voter).collect::<BTreeSet<_>>())
        };
        let (fork, proof) = go(set3(&["a", "b", "c"], &["d"], &[]));
        assert!(fork.is_some());
        assert_eq!(proof, ["c".to_string()].into(), "proven, and only the one that signed twice");
        assert_eq!(go(sv(&["a", "b", "c", "d"]).into()).0, None);
    }

    /// A dissenting vote is one vote that differs: from an active voter or the standby, it is
    /// shown, changes nothing and accuses nobody. The standby's votes never complete a quorum.
    #[test]
    fn dissent_is_recorded_and_never_evidence() {
        let mut e = Engine::new("c", 10, vec![]);
        e.set_schedule([(10, set3(&["a", "b", "m"], &["s"], &[]))], 0);
        assert!(e.on_vote(svote(10, "a", &["x"]), &verify).is_none());
        assert!(e.on_vote(svote(10, "s", &["x"]), &verify).is_none(), "an active voter and the standby are no quorum");
        e.on_vote(svote(10, "m", &["y"]), &verify);
        assert_eq!(e.certs_at(10), 0);
        let c = e.on_vote(svote(10, "b", &["x"]), &verify).expect("two active voters agree");
        assert!(c.votes.contains_key("s"), "the standby's agreement travels with the certificate");
        assert_eq!(e.vote_states(10).unwrap(), [("a", "agrees"), ("b", "agrees"), ("m", "dissents"), ("s", "agrees")].map(|(a, b)| (a.to_string(), b)).into());
        assert!(e.evidence().is_empty());
        // The same voter signing the SAME round twice, differently: that is the evidence.
        e.on_vote(svote(10, "m", &["z"]), &verify);
        let ev = e.evidence();
        assert_eq!((ev.len(), ev[0].voter.as_str()), (1, "m"));
        for v in [&ev[0].a, &ev[0].b] { assert!(super::tests::verify("m", 10, &vote_sig_digest("c", 10, 0, v), &v.sig)); }
        // A dissenting standby: shown too; the decision stands.
        let mut f = Engine::new("c", 10, vec![]);
        f.set_schedule([(10, set3(&["a", "b", "m"], &["s"], &[]))], 0);
        for v in [svote(10, "s", &["q"]), svote(10, "a", &["x"]), svote(10, "m", &["x"])] { f.on_vote(v, &verify); }
        assert_eq!(f.vote_states(10).unwrap()["s"], "dissents");
        assert_eq!(f.vote_states(10).unwrap()["b"], "absent");
    }

    /// A machine that keeps PROPosing but does not vote is not among those who voted, whatever
    /// it says about itself; made-up votes spoil the PROP that carries them. Dissenting and
    /// standby votes count as voting.
    #[test]
    fn only_votes_seen_by_others_count_as_voting() {
        let t = 10 + VOTE_LAG;
        let eng = || { let mut e = Engine::new("c", 10, vec![]); e.set_schedule([(10, set3(&["a", "b", "m"], &["s"], &[]))], 0); e };
        let (mut a, mut b) = (eng(), eng());
        for e in [&mut a, &mut b] { for v in [svote(10, "a", &["x"]), svote(10, "b", &["x"]), svote(10, "s", &["y"])] { e.on_vote(v, &verify); } }
        let (pa, pb) = (a.propose("a", t, vec![], 3, 0, &signer("a")).unwrap(), b.propose("b", t, vec![], 3, 0, &signer("b")).unwrap());
        let who = |p: &Prop| p.votes.as_ref().unwrap().iter().map(|s| s.voter.clone()).collect::<Vec<_>>();
        assert_eq!((who(&pa), who(&pb)), (sv(&["b", "s"]), sv(&["a", "s"])), "never its own");
        let resign = |mut p: Prop| { p.sig = signer(&p.voter.clone())(&prop_message("c", &p)); p };
        // m PROPoses, never voted, and claims it did: by itself, or with a vote it did not send.
        let own = SeenVote { voter: "m".into(), round: 0, vote: { let v = svote(10, "m", &["x"]); VoteSig { content_hash: v.content.hash(), prev: v.prev, prev_round: 0, sig: v.sig } } };
        let mut forged = pa.votes.clone().unwrap()[0].clone();
        forged.vote.content_hash = own.vote.content_hash.clone() + "0";
        let twice = vec![pa.votes.clone().unwrap()[1].clone(); 2];
        let pm = |votes| resign(Prop { epoch: t, voter: "m".into(), hashes: vec![], d_report: 3, sig: String::new(), votes: Some(votes) });
        for bad in [vec![own], vec![forged], twice] { assert!(!a.on_prop(pm(bad), 0, &verify)); }
        // Votes cannot be taken out of a signed PROP or added to it.
        assert!(!a.on_prop(Prop { votes: None, ..pb.clone() }, 0, &verify) && !a.on_prop(Prop { votes: Some(vec![]), ..pb.clone() }, 0, &verify));
        for p in [pb, pm(vec![]), resign(Prop { epoch: t, voter: "s".into(), hashes: vec![], d_report: 3, sig: String::new(), votes: Some(vec![]) })] { assert!(a.on_prop(p, 0, &verify)); }
        for n in 11..t { a.final_.insert(n, Cert { epoch: n, round: 0, prev: String::new(), content: Content::default(), votes: BTreeMap::new(), prev_round: Some(0) }); }
        let v = a.maybe_vote("a", t, 1, &signer("a")).expect("every PROP is in");
        assert_eq!((v.content.reports.len(), v.content.voted), (4, Some(sv(&["a", "b", "s"]))), "m PROPosed and did not vote");
        // Legacy epochs: nothing new on the wire or in what is signed.
        let mut l = Engine::new("c", 10, sv(&["a", "b", "m"]));
        let p = l.propose("a", 20, vec![], 3, 0, &signer("a")).unwrap();
        assert!(p.votes.is_none() && !serde_json::to_string(&p).unwrap().contains("votes"));
        assert!(!serde_json::to_string(&Content::default()).unwrap().contains("voted"));
        assert!(!l.on_prop(resign(Prop { epoch: 20, voter: "b".into(), hashes: vec![], d_report: 3, sig: String::new(), votes: Some(vec![]) }), 0, &verify));
    }

    // ── What the independent review of the 2-of-3 rule found (Dec 2026), now held ─────
    fn eng3(names: &[&str], standby: &[&str]) -> Engine {
        let mut e = Engine::new("c", 10, vec![]);
        e.set_schedule([(10, set3(names, standby, &[]))], 0);
        e.set_journal_from(Some(0));
        e.set_tip(12);
        e
    }
    /// `who` signs the same thing as `v`.
    fn cosign(v: &Vote, who: &str) -> Vote { let mut x = Vote { voter: who.into(), ..v.clone() }; x.sig = signer(who)(&x.digest("c")); x }
    fn cert_of(vs: &[&Vote]) -> Cert {
        Cert { epoch: vs[0].epoch, round: vs[0].round, prev: vs[0].prev.clone(), content: vs[0].content.clone(), prev_round: vs[0].prev_round,
            votes: vs.iter().map(|v| (v.voter.clone(), v.sig.clone())).collect() }
    }

    /// A second certificate in the SAME round never moves a vote already resting on the first. A and C
    /// settle 10 = DA; only A's vote for 11 to C is late. B then signs round 0 a second time.
    #[test]
    fn a_second_certificate_in_one_round_never_moves_a_vote() {
        let mut hit = false;
        for k in 0..64 {
            let (x, y) = (format!("x{k}"), format!("y{k}"));
            let (mut a, mut c) = (eng3(&["a", "b", "c"], &[]), eng3(&["a", "b", "c"], &[]));
            for w in ["a", "b", "c"] { for e in [&mut a, &mut c] { e.on_prop(prop(11, w, &[]), 0, &verify); } }
            for w in ["a", "b"] { for e in [&mut a, &mut c] { e.on_prop(prop(10, w, &[&x]), 0, &verify); } }
            c.on_prop(prop(10, "c", &[&y]), 0, &verify); // late at A: an honest difference
            let (va, vc) = (step(&mut a, "a", 10, 30_000).unwrap(), step(&mut c, "c", 10, 30_000).unwrap());
            let da = a.on_vote(cosign(&va, "b"), &verify).unwrap();
            assert!(c.on_cert(da.clone(), &verify));
            // Both honest voters vote 11 on DA. A hears C: 10 = DA is FINAL by two honest votes.
            let (wa, wc) = (step(&mut a, "a", 11, 31_000).unwrap(), step(&mut c, "c", 11, 31_000).unwrap());
            assert_eq!((&wa.prev, &wc.prev), (&da.link("c"), &da.link("c")));
            a.on_vote(wc, &verify).expect("certificate of 11 by A and C");
            a.finalize();
            // A's vote for 11 to C is late. B now signs C's old round-0 content too and sends that certificate.
            let dc = cert_of(&[&vc, &cosign(&vc, "b")]);
            assert!(c.on_cert(dc.clone(), &verify));
            let Some(v2) = step(&mut c, "c", 11, 31_000 + RETRY_MS) else { continue };
            if v2.prev != dc.link("c") { continue; }
            c.on_vote(cosign(&v2, "b"), &verify).unwrap();
            c.finalize();
            assert_ne!(a.final_cert(10).unwrap().link("c"), c.final_cert(10).unwrap().link("c"));
            println!("FORK k={k}: A {:?} C {:?}", a.final_cert(10).unwrap().content.hashes, c.final_cert(10).unwrap().content.hashes);
            hit = true; break;
        }
        assert!(!hit);
    }

    /// B breaks the lock rule across a network split without ever signing one round twice: nothing
    /// proves it, so nobody is removed, but whoever sees the other side's certificate raises the alarm.
    #[test]
    fn a_split_without_a_double_vote_raises_the_alarm() {
        let (mut a, mut c) = (eng3(&["a", "b", "c"], &[]), eng3(&["a", "b", "c"], &[]));
        for w in ["a", "b", "c"] { for e in [&mut a, &mut c] { for t in [11, 12] { e.on_prop(prop(t, w, &[]), 0, &verify); } } }
        for w in ["a", "b"] { a.on_prop(prop(10, w, &["x"]), 0, &verify); }
        c.on_prop(prop(10, "c", &["y"]), 0, &verify); c.on_prop(prop(10, "b", &["x"]), 0, &verify);
        let mut b_votes: Vec<Vote> = vec![];
        let mut all: Vec<Vote> = vec![];
        for t in [10, 11] { let v = step(&mut a, "a", t, 30_000).unwrap(); let b = cosign(&v, "b"); a.on_vote(b.clone(), &verify).unwrap(); b_votes.push(b.clone()); all.push(v); }
        a.finalize();
        for t in [10, 11] {
            let v0 = step(&mut c, "c", t, 30_000).unwrap(); all.push(v0.clone());
            // B votes C's content one round up; C joins that round with the same content.
            let mut b = Vote { round: 1, ..cosign(&v0, "b") }; b.sig = signer("b")(&b.digest("c"));
            c.on_vote(b.clone(), &verify); b_votes.push(b);
            let v1 = step(&mut c, "c", t, 40_000).expect("C joins round 1"); all.push(v1);
            assert_eq!(c.certs_at(t), 1);
        }
        c.finalize();
        assert_ne!(a.final_cert(10).unwrap().link("c"), c.final_cert(10).unwrap().link("c"), "fork");
        let mut slots = BTreeSet::new();
        for v in &b_votes { assert!(slots.insert((v.epoch, v.round)), "B signs each round once"); }
        // Healed: everyone sees every vote and certificate.
        for e in [&mut a, &mut c] { for v in b_votes.iter().chain(&all) { e.on_vote(v.clone(), &verify); } }
        
        assert!(a.evidence().is_empty() && c.evidence().is_empty());
        assert_eq!((a.take_fork(), c.take_fork()), (Some(10), Some(10)));
    }

    /// One voter (even the standby) sending each of the others a different PROP stops nothing.
    #[test]
    fn different_props_to_each_voter_never_stop_the_chain() {
        for variants in [1u64, 3] {
            let mut w = Net::new(5, &["a", "b", "c"], vec![(A0, set3(&["a", "b", "c"], &["s"], &[]))], 0);
            for t in A0..A0 + 200 { for i in 0..3 {
                let mut p = prop(t, "s", &[]); if t == A0 + 5 { p.d_report = 2 + (i as u64 % variants); } p.sig = signer("s")(&prop_message("c", &p));
                assert!(w.n[i].e.on_prop(p, 0, &verify));
            } }
            w.run(3_600);
            println!("variants {variants}: final {:?} tip {}", (0..3).map(|i| w.final_of(i)).collect::<Vec<_>>(), w.tip());
            assert!(w.n.iter().all(|n| n.e.evidence().is_empty()));
            for i in 0..3 { assert!(w.final_of(i) + 6 >= w.tip()); }
        }
    }

    /// A machine that lost its disk never votes again by itself on epochs it may have voted on.
    #[test]
    fn a_wiped_voter_never_votes_its_old_epochs_again() {
        let (mut x, mut y, mut z) = (eng3(&["x", "y", "z"], &[]), eng3(&["x", "y", "z"], &[]), eng3(&["x", "y", "z"], &[]));
        for w in ["x", "y", "z"] { for e in [&mut x, &mut y, &mut z] { e.on_prop(prop(11, w, &[]), 0, &verify); } }
        for e in [&mut x, &mut z] { for w in ["x", "z"] { e.on_prop(prop(10, w, &["p"]), 0, &verify); } }
        for (w, h) in [("x", "p"), ("z", "p"), ("y", "q")] { y.on_prop(prop(10, w, &[h]), 0, &verify); }
        for t in [10, 11] { let (a, b) = (step(&mut x, "x", t, 30_000).unwrap(), step(&mut z, "z", t, 30_000).unwrap()); x.on_vote(b, &verify); z.on_vote(a, &verify); }
        z.finalize(); // 10 final at z, then z is cut off. x's disk dies; y heard no votes.
        let mut x = eng3(&["x", "y", "z"], &[]);
        x.start_journal(15); x.set_tip(15); y.set_tip(15);
        for w in ["x", "y", "z"] { x.on_prop(prop(11, w, &[]), 60_000, &verify); }
        for (w, h) in [("x", "p"), ("z", "p"), ("y", "q")] { x.on_prop(prop(10, w, &[h]), 60_000, &verify); }
        for k in 0..6 { for t in [10, 11] { let now = 100_000 + k * RETRY_MS;
            if let Some(v) = step(&mut x, "x", t, now) { y.on_vote(v, &verify); }
            if let Some(v) = step(&mut y, "y", t, now) { x.on_vote(v, &verify); } } y.finalize(); }
        assert!(x.own_vote(10).is_none() && x.own_vote(11).is_none());
        assert!(y.final_cert(10).is_none_or(|c| c.link("c") == z.final_cert(10).unwrap().link("c")));
        // A legacy epoch keeps today's behaviour: no floor from a missing journal.
        let mut l = Engine::new("c", 10, sv(&["x", "y", "z"]));
        l.start_journal(15);
        assert_eq!((l.vote_floor(), l.journal_from()), (0, Some(16)));
    }

    /// A made-up parent round in one vote does not keep a voter that has the parent final apart from
    /// one that only holds the parent's certificate.
    #[test]
    fn a_made_up_parent_round_never_keeps_two_voters_apart() {
        for bad in [None, Some(5), Some(60), Some(u32::MAX)] {
            let (mut a, mut c) = (eng3(&["a", "b", "c"], &[]), eng3(&["a", "b", "c"], &[]));
            let c10 = scert(10, 0, &genesis_prev(10), 0, &["x"], &["a", "b"]);
            a.resume(10, c10.link("c")); a.set_anchor_round(0);
            assert!(c.on_cert(c10.clone(), &verify));
            for e in [&mut a, &mut c] { for w in ["a", "b", "c"] { e.on_prop(prop(11, w, &[]), 0, &verify); } }
            if bad.is_some() { let v = Vote { prev: c10.link("c"), prev_round: bad, ..svote(11, "b", &["zz"]) };
                let v = cosign(&v, "b"); a.on_vote(v.clone(), &verify); c.on_vote(v, &verify); }
            for k in 0..200 { let now = 30_000 + k * RETRY_MS;
                for e in [&mut a, &mut c] { e.set_tip(12 + k / 4); }
                if let Some(v) = step(&mut a, "a", 11, now) { c.on_vote(v, &verify); }
                if let Some(v) = step(&mut c, "c", 11, now) { a.on_vote(v, &verify); } }
            assert!(a.certs_at(11) > 0, "{bad:?}");
        }
    }

    /// Operator recovery under a scheduled set: x lost its votes and is approved to vote again; the
    /// healthy y joins its recovery round; z is down.
    #[test]
    fn an_approved_recovery_settles_with_a_healthy_peer() {
        let (mut x, mut y) = (eng3(&["x", "y", "z"], &[]), eng3(&["x", "y", "z"], &[]));
        let c10 = scert(10, 0, &genesis_prev(10), 0, &[], &["x", "y"]);
        for e in [&mut x, &mut y] { e.resume(10, c10.link("c")); e.set_anchor_round(0); e.set_tip(40);
            for w in ["x", "y", "z"] { e.on_prop(prop(11, w, &[]), 0, &verify); } }
        x.set_journal_from(Some(41)); x.set_vote_floor(11);
        assert_eq!(x.recovery_check("x", 11, 11, 10, false), Ok(vec![11]));
        x.set_recovery(Some((11, 11)));
        for k in 0..200 { let now = 100_000 + k * RETRY_MS;
            if let Some(v) = step(&mut y, "y", 11, now) { x.on_vote(v, &verify); }
            if let Some(v) = step(&mut x, "x", 11, now) { y.on_vote(v, &verify); } }
        assert!(y.certs_at(11) > 0 && x.certs_at(11) > 0);
        // Without a long stall nobody may use such a round, and never one far ahead of the clock.
        assert!(!y.round_ok(39, RECOVERY_ROUND) && !y.round_ok(11, u32::MAX));
    }

    /// Honest voters only, crashes that resume from an APPLIED epoch up to 12 behind finality,
    /// one-way cuts, losses, two swaps of the active voters.
    #[test]
    fn crashes_with_lagging_apply_never_fork_or_accuse() {
        let seeds = std::env::var("HONE_SIM_SEEDS").ok().and_then(|v| v.parse().ok()).unwrap_or(3u64);
        let (mut stuck, mut accused) = (0, 0);
        for seed in 1..=seeds {
            let mut w = Net::new(seed ^ 0xABCD, &["a", "b", "c", "d"], rotating(), seed % 3 * 15);
            let mut seen: BTreeMap<u64, String> = BTreeMap::new();
            let mut apl = [A0; 4]; // applied never goes back
            let mut check = |w: &Net| for n in &w.n { for (t, c) in &n.applied { let l = seen.entry(*t).or_insert_with(|| c.link("c")); assert_eq!(*l, c.link("c"), "FORK seed {seed} epoch {t} node {}", n.name); } };
            while w.tip() < 1_034 {
                w.cut = (0..16).map(|k| (k / 4, k % 4)).filter(|_| w.rng.next() % 100 < 50).collect();
                if w.rng.next() % 3 == 0 {
                    let i = w.rng.next() as usize % 4; let name = w.n[i].name;
                    check(&w);
                    let lf = w.n[i].e.last_final();
                    let ap = lf.map(|x| x.saturating_sub(w.rng.next() % 13).max(apl[i])).filter(|a| w.n[i].applied.contains_key(a));
                    if let Some(ap) = ap {
                        apl[i] = ap;
                        let old = std::mem::replace(&mut w.n[i].e, Engine::new("c", A0, vec![]));
                        let mut e = w.engine();
                        let c = w.n[i].applied[&ap].clone();
                        e.resume(ap, c.link("c")); e.set_anchor_round(c.round);
                        let (p, v) = old.own_since(name, ap + 1);
                        e.restore_own(p, v);
                        for c in old.own_certs(ap + 1) { e.on_cert(c, &verify); }
                        e.stamp_restored(w.now);
                        if let Some(m) = old.max_voted() { e.set_vote_floor(m); }
                        w.n[i].applied.retain(|t, _| *t <= ap);
                        w.n[i].e = e;
                    }
                }
                let s = 1 + w.rng.next() % 12; w.run(s); check(&w);
            }
            w.cut.clear(); w.drop = 0; w.run(1_200); check(&w);
            for i in 0..4 { for d in w.n[i].e.evidence() { println!("seed {seed} node {} ACCUSES {} epoch {} round {} a {:?} b {:?}", w.n[i].name, d.voter, d.epoch, d.round, (&d.a.content_hash[..6], &d.a.prev[..6], d.a.prev_round), (&d.b.content_hash[..6], &d.b.prev[..6], d.b.prev_round)); accused += 1; } if w.final_of(i) + 6 < w.tip() { stuck += 1; println!("seed {seed} node {i} at {} of {}", w.final_of(i), w.tip()); } }
        }
        println!("seeds {seeds}: no fork, stuck nodes {stuck}, accusations {accused}"); assert_eq!(accused, 0);
    }

    /// A pending list P1 (e,f,g,h from 12) is withdrawn after a node already settled 12 under it: that node forgets
    /// what it settled. (The chain refuses so late a change; this is the second lock on that door.)
    #[test]
    fn a_withdrawn_list_takes_its_finality_with_it() {
        let old = (10u64, set3(&["a", "b", "c"], &["d"], &[]));
        let p1 = vec![old.clone(), (12, set3(&["e", "f", "g", "h"], &[], &["a", "b", "c"])), (13, set3(&["e", "f", "g", "h"], &[], &[]))];
        let mk = || { let mut e = Engine::new("c", 10, vec![]); e.set_schedule(p1.clone(), 0); e.set_journal_from(Some(0)); e.set_tip(14); e };
        let c10 = scert(10, 0, &genesis_prev(10), 0, &[], &["a", "b"]);
        let c11 = scert(11, 0, &c10.link("c"), 0, &[], &["a", "b"]);
        let all = ["a", "b", "c", "e", "f", "g", "h"];
        let mut v: BTreeMap<&str, Engine> = all.iter().map(|w| (*w, mk())).collect();
        for e in v.values_mut() { e.on_cert(c10.clone(), &verify); e.on_cert(c11.clone(), &verify); e.finalize(); assert_eq!(e.last_final(), Some(10)); }
        // Epoch 12 under P1: everyone votes D; N (say e) collects the certificate, b and c never hear it.
        for (w, e) in v.iter_mut() { for x in all { if *w == "c" || x != "c" { e.on_prop(prop(12, x, if x == "c" { &["y"] } else { &["x"] }), 0, &verify); } } }
        let v12: Vec<Vote> = ["a", "b", "e", "f", "g", "h"].iter().map(|w| step(v.get_mut(w).unwrap(), w, 12, 60_000).unwrap()).collect();
        step(v.get_mut("c").unwrap(), "c", 12, 60_000).unwrap();
        for w in ["e", "f", "g"] { for x in &v12 { v.get_mut(w).unwrap().on_vote(x.clone(), &verify); } }
        for w in ["e", "f", "g"] { for x in ["e", "f", "g", "h"] { v.get_mut(w).unwrap().on_prop(prop(13, x, &[]), 0, &verify); } }
        let v13: Vec<Vote> = ["e", "f", "g"].iter().map(|w| step(v.get_mut(w).unwrap(), w, 13, 61_000).unwrap()).collect();
        let n = v.get_mut("e").unwrap();
        for x in &v13 { n.on_vote(x.clone(), &verify); }
        n.finalize();
        assert_eq!(n.last_final(), Some(12));
        // Now everyone applies 10, which replaces P1.
        for e in v.values_mut() { e.set_schedule(vec![old.clone()], 10); }
        for e in v.values() { assert!(e.final_cert(12).is_none() && e.certs_at(12) == 0); }
    }
    

    // ── Restarts as they really happen: only what was written to disk survives ────────
    #[derive(Clone, Default)]
    struct J { props: Vec<Prop>, votes: Vec<Vote>, certs: Vec<Cert>, jf: Option<u64>, adopted: Vec<u64>, floor: u64, rev: u64 }
    /// Like Net, but a crash keeps only what the driver really wrote: the journal as of its last
    /// write (written when rev moved, before sending), the floor, and the APPLIED chain.
    struct W { names: Vec<&'static str>, e: Vec<Engine>, up: Vec<bool>, j: Vec<J>, applied: Vec<BTreeMap<u64, Cert>>, hold_apply: Option<u64>,
        sched: Vec<(u64, VoterSet)>, legacy: Vec<String>, q: Vec<(u64, usize, Msg)>, rng: Rng, now: u64, drop: u64, cut: BTreeSet<(usize, usize)>, vary: bool, max: usize }
    impl W {
        fn new(seed: u64, names: &[&'static str], legacy: &[&str], sched: Vec<(u64, VoterSet)>, drop: u64) -> W {
            let mut w = W { names: names.to_vec(), e: vec![], up: vec![true; names.len()], j: vec![J { jf: Some(0), ..Default::default() }; names.len()], applied: vec![BTreeMap::new(); names.len()],
                hold_apply: None, sched, legacy: sv(legacy), q: vec![], rng: Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1), now: 0, drop, cut: BTreeSet::new(), vary: true, max: 10 << 20 };
            for _ in names { let mut e = w.eng(); e.set_journal_from(Some(0)); w.e.push(e); }
            w
        }
        fn eng(&self) -> Engine { let mut e = Engine::new("c", A0, self.legacy.clone()); e.set_schedule(self.sched.clone(), 0); e }
        fn tip(&self) -> u64 { A0 + self.now / 30_000 }
        fn ap(&self, i: usize) -> u64 { self.applied[i].keys().next_back().copied().unwrap_or(A0 - 1) }
        fn write(&mut self, i: usize) {
            let a = self.ap(i);
            let e = &self.e[i];
            let from = e.last_final().map(|x| x + 1).unwrap_or(A0).min(a + 1).max(A0);
            let (props, votes) = e.own_since(self.names[i], from);
            let floor = self.j[i].floor.max(votes.iter().map(|v| v.epoch).max().unwrap_or(0));
            self.j[i] = J { props, votes, certs: e.own_certs(from), jf: e.journal_from().map(|j| j.max(from)), adopted: e.adopted_since(from), floor, rev: e.rev() };
        }
        fn crash(&mut self, i: usize, lose_journal: bool) {
            let mut e = self.eng();
            if let Some((t, c)) = self.applied[i].iter().next_back() { e.resume(*t, c.link("c")); e.set_anchor_round(c.round); e.set_applied(*t); }
            let j = self.j[i].clone();
            if !lose_journal {
                e.set_journal_from(j.jf);
                e.restore_own(j.props, j.votes);
                for c in j.certs { e.on_cert(c, &verify); }
                e.set_adopted(j.adopted);
                e.stamp_restored(self.now);
            }
            e.set_vote_floor(j.floor);
            if e.journal_from().is_none() { let t = self.tip(); e.start_journal(t); }
            self.e[i] = e; self.up[i] = true;
        }
        fn send(&mut self, from: usize, m: &Msg) {
            let n = match m { Msg::P(p) => serde_json::to_vec(&serde_json::json!({"type":"set_prop","prop":p,"nonce":1u64})), Msg::V(v) => serde_json::to_vec(&serde_json::json!({"type":"set_vote","vote":v,"nonce":1u64})), Msg::C(c) => serde_json::to_vec(&serde_json::json!({"type":"set_cert","cert":c,"nonce":1u64})) }.unwrap().len();
            if n > self.max { return; } // gossipsub: MessageTooLarge, publish fails
            for to in 0..self.names.len() {
                if to == from || !self.up[to] || self.cut.contains(&(from, to)) || self.rng.next() % 100 < self.drop { continue; }
                let at = self.now + self.rng.next() % 4_000;
                self.q.push((at, to, m.clone()));
            }
        }
        fn tick(&mut self) {
            self.now += 1_000;
            let (tip, now) = (self.tip(), self.now);
            let mut due = vec![]; let mut rest = vec![];
            for x in std::mem::take(&mut self.q) { if x.0 <= now { due.push(x) } else { rest.push(x) } }
            self.q = rest;
            while !due.is_empty() {
                let k = self.rng.next() as usize % due.len();
                let (_, to, m) = due.swap_remove(k);
                if !self.up[to] { continue; }
                let e = &mut self.e[to];
                let formed = match m { Msg::P(p) => { e.on_prop(p, now, &verify); None } Msg::V(v) => e.on_vote(v, &verify), Msg::C(c) => { e.on_cert(c, &verify); None } };
                if let Some(c) = formed { if self.e[to].rev() == self.j[to].rev { self.send(to, &Msg::C(c)); } }
            }
            for i in 0..self.names.len() {
                if !self.up[i] { continue; }
                let name = self.names[i]; let s = signer(name);
                self.e[i].set_tip(tip);
                let first = self.e[i].last_final().map_or(A0, |x| x + 1);
                let mut out = vec![];
                for t in first..=tip.min(first + 32) {
                    if t + 2 <= tip && self.e[i].own_prop(name, t).is_none() {
                        let held: Vec<String> = if self.vary && t + 5 >= tip { (0..4).filter(|_| self.rng.next() % 2 == 0).map(|k| format!("e{t}-{k}")).collect() } else { vec![] };
                        if let Some(p) = self.e[i].propose(name, t, held, 3, now, &s) { out.push(Msg::P(p)); }
                    }
                }
                for t in first..=tip.min(first + 32) { if let Some(v) = self.e[i].maybe_vote(name, t, now, &s) { out.push(Msg::V(v)); } }
                if (now / 1_000 + i as u64) % 10 == 0 {
                    let e = &self.e[i];
                    for t in first..=tip.min(first + 32) { if t + 3 > tip { break; }
                        out.extend(e.props_at(t).cloned().map(Msg::P)); out.extend(e.own_vote(t).cloned().map(Msg::V)); out.extend(e.chosen(t).cloned().map(Msg::C));
                    }
                }
                if self.e[i].rev() != self.j[i].rev { self.write(i); }
                for m in out { self.send(i, &m); }
                // "certs" request: broadcast, every node answers with the final cert it holds
                let next = self.ap(i) + 1;
                if self.e[i].final_cert(next).is_none() && next + 3 < tip && (now / 1_000 + i as u64) % 10 == 5 {
                    for j in 0..self.names.len() {
                        if j == i || !self.up[j] || self.cut.contains(&(j, i)) || self.cut.contains(&(i, j)) || self.rng.next() % 100 < self.drop { continue; }
                        let cs: Vec<Cert> = (next..=tip.min(next + 31)).filter_map(|t| self.e[j].final_cert(t).cloned().or_else(|| self.applied[j].get(&t).cloned())).collect();
                        for c in cs { self.e[i].on_cert(c, &verify); }
                    }
                }
                self.e[i].finalize();
                if let Some((t, c)) = self.applied[i].iter().next_back().map(|(t, c)| (*t, c.link("c"))) { self.e[i].advance_lag(t, &c); }
                loop {
                    let n = self.ap(i) + 1;
                    if self.hold_apply.is_some_and(|h| n >= h) { break; }
                    let Some(c) = self.e[i].final_cert(n).cloned() else { break };
                    self.applied[i].insert(n, c);
                }
                let a = self.ap(i); if a >= A0 { self.e[i].set_applied(a); }
            }
        }
        fn run(&mut self, s: u64) { for _ in 0..s { self.tick(); } }
        fn lf(&self, i: usize) -> u64 { self.e[i].last_final().unwrap_or(0) }
        fn fork(&self) -> Option<u64> {
            let mut m: BTreeMap<u64, String> = BTreeMap::new();
            for a in &self.applied { for (t, c) in a { if m.entry(*t).or_insert_with(|| c.link("c")) != &c.link("c") { return Some(*t); } } }
            None
        }
        fn dump(&self) {
            for i in 0..self.names.len() { let e = &self.e[i]; let f = self.lf(i).max(A0 - 1);
                println!("{} up {} final {f} applied {} floor {} jf {:?} adopted {:?}", self.names[i], self.up[i], self.ap(i), e.vote_floor, e.journal_from, e.adopted);
                for t in f..=f + 2 { println!("  {t}: own {:?} best {:?} votes {:?} reports {:?}", e.own_vote(t).map(|v| (v.round, v.prev_round, v.link("c")[..6].to_string(), v.prev.chars().take(6).collect::<String>())),
                    e.chosen(t).map(|c| (c.round, c.prev_round, c.link("c")[..6].to_string(), c.votes.keys().cloned().collect::<String>())),
                    e.tallies.values().filter(|(v, _)| v.epoch == t).map(|(v, s)| (v.round, v.prev_round, v.link("c")[..6].to_string(), s.keys().cloned().collect::<String>())).collect::<Vec<_>>(),
                    e.own_vote(t).map(|v| v.content.reports.clone())); }
            }
        }
    }
    fn env(k: &str, d: u64) -> u64 { std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d) }
    fn abc_d() -> Vec<(u64, VoterSet)> { vec![(A0, set3(&["a", "b", "c"], &["d"], &[]))] }
    fn propd(e: u64, who: &str, d: u64) -> Prop { let mut p = Prop { epoch: e, voter: who.into(), hashes: vec![], d_report: d, sig: String::new(), ..prop(e, who, &[]) }; p.sig = signer(who)(&prop_message("c", &p)); p }

    /// Every voter lost its journal and is approved for the same range, one after the other: the
    /// chain goes on.
    #[test]
    fn recovery_works_when_every_voter_lost_its_votes() {
        for seed in 1..=env("HONE_SIM_SEEDS", 3) {
            let mut w = W::new(seed, &["a", "b", "c"], &["zz"], vec![(A0, set3(&["a", "b", "c"], &[], &[]))], 0);
            w.run(300 + seed * 7);
            for i in 0..3 { w.q.clear(); w.crash(i, true); }
            w.run(900);
            assert!(w.lf(0) + 6 < w.tip(), "nobody signs lost epochs again on its own");
            for i in 0..3 {
                let (from, to) = (w.lf(i) + 1, w.e[i].vote_floor());
                if from > to { continue; } // the approvals before this one already freed the chain
                w.e[i].recovery_check(w.names[i], from, to, w.ap(i), false).expect("approved");
                w.e[i].set_recovery(Some((from, to)));
                w.run(11);
            }
            w.run(1200);
            assert!(w.lf(0) + 6 >= w.tip() && w.fork().is_none(), "seed {seed}: final {} at tip {}", w.lf(0), w.tip());
        }
    }
    /// Cuts and crashes, then one active voter and the standby stay down for good: the two
    /// active voters left always go on.
    #[test]
    fn two_of_three_always_go_on_after_chaos() {
        for seed in 1..=env("HONE_SIM_SEEDS", 4) {
            let mut w = W::new(seed, &["a", "b", "c", "d"], &["zz"], abc_d(), 0);
            while w.tip() < A0 + 12 {
                w.cut = (0..16).map(|k| (k / 4, k % 4)).filter(|_| w.rng.next() % 100 < 50).collect();
                if w.rng.next() % 4 == 0 { let i = w.rng.next() as usize % 4; w.crash(i, false); }
                let s = 1 + w.rng.next() % 12; w.run(s);
            }
            w.cut.clear();
            let dead = w.rng.next() as usize % 3; w.up[dead] = false; w.up[3] = false;
            let i = (dead + 1) % 3; w.crash(i, false);
            w.run(1200);
            assert_eq!(w.fork(), None, "seed {seed}");
            if w.lf(i) + 6 < w.tip() { w.dump(); panic!("seed {seed}: stuck with {} down", w.names[dead]); }
        }
    }
    /// A vote padded to the network's message limit is refused, so it never travels in the other
    /// voters' PROPs (which would then not fit and never leave).
    #[test]
    fn an_oversized_vote_never_bloats_honest_proposals() {
        let mut w = W::new(1, &["a", "b", "c", "d"], &["zz"], abc_d(), 0); w.max = 60_000;
        w.run(300); let t = w.tip() + 1;
        let mut v = svote(t, "d", &[]); v.sig = signer("d")("x"); let room = 60_000 - serde_json::to_vec(&serde_json::json!({"type":"set_vote","vote":v,"nonce":1u64})).unwrap().len() + v.prev.len(); v.prev = "x".repeat(room); v.sig = signer("d")(&v.digest("c"));
        w.up[3] = false; w.send(3, &Msg::V(v));
        w.run(120); assert!(!w.e[0].votes_seen.contains_key(&(t, "d".into(), 0)));
        w.run(120); assert!(!w.e[0].votes_seen.contains_key(&(t, "d".into(), 0)));
        w.run(1200);
        for i in 0..3 { assert!(w.lf(i) + 6 >= w.tip()); }
    }
    /// Applying stood still 40 epochs behind finality, then every machine restarted, with the
    /// latest votes of an early epoch in different rounds: the final certificates are journaled too.
    #[test]
    fn an_apply_halt_and_a_restart_of_everyone_goes_on() {
        for mixed in [false, true] {
            let mut w = W::new(1, &["a", "b", "c"], &["zz"], vec![(A0, set3(&["a", "b", "c"], &[], &[]))], 0);
            w.vary = false; w.hold_apply = Some(A0 + 1);
            w.run(40 * 30);
            for i in 0..3 { w.write(i); }
            let t = A0 + 3;
            if mixed { for (i, n, dissent) in [(1usize, "b", true), (2, "c", false)] {
                let v = w.j[i].votes.iter_mut().find(|v| v.epoch == t).unwrap(); v.round = 1; if dissent { v.content.hashes = vec!["z".into()]; } v.sig = signer(n)(&v.digest("c")); } }
            for i in 0..3 { w.crash(i, false); } w.q.clear(); w.hold_apply = None;
            w.run(3600);
            for i in 0..3 { assert!(w.lf(i) + 6 >= w.tip(), "mixed {mixed}: final {} at tip {}", w.lf(i), w.tip()); }
        }
    }
    /// The last legacy epoch has two certificates, and the PROPs of the first scheduled one are
    /// old when they arrive: voters still wait for both, and all build on the same one.
    #[test]
    fn a_handover_after_a_stall_waits_for_every_old_certificate() {
        let t = 11u64; let g = genesis_prev(10);
        let x0 = cert_at(10, 0, &g, &["x"], &["a", "b"]); let x1 = cert_at(10, 1, &g, &["x", "y"], &["a", "c"]);
        let names = ["a", "b", "c", "d"]; let mut now = 1_000u64;
        let mut e: Vec<Engine> = names.iter().map(|_| { let mut e = Engine::new("c", 10, sv(&["a", "b", "c"])); e.set_schedule([(t, sv(&names))], 0); e.set_journal_from(Some(0)); e.set_tip(20);
            for x in t..t + 5 { for w in names { e.on_prop(prop(x, w, &[]), now, &verify); } } e }).collect();
        now += 70_000; // the stall went on; now the certificates of 10 arrive
        for (i, c) in [(0, &x1), (1, &x0), (2, &x1), (3, &x0)] { assert!(e[i].on_cert(c.clone(), &verify)); assert!(step(&mut e[i], names[i], t, now).is_none(), "waits for the other certificate"); }
        for _ in 0..1500 { now += 5_000; let tip = 20 + now / 30_000; let mut vs = vec![]; let mut cs = vec![];
            for i in 0..4 { e[i].set_tip(tip); for x in 10..t + 5 { step(&mut e[i], names[i], x, now); vs.extend(e[i].own_vote(x).cloned()); cs.extend(e[i].certs.get(&x).into_iter().flat_map(|m| m.values().cloned())); } }
            for k in 0..4 { for v in &vs { e[k].on_vote(v.clone(), &verify); } for c in &cs { e[k].on_cert(c.clone(), &verify); } e[k].finalize(); } }
        for x in &e { assert!(x.last_final() >= Some(t)); }
    }
    /// Rule 4: after naming round 1 of T in a vote for T+1, a restarted voter that no longer
    /// holds that certificate votes for T again only once it holds one from round 1 or later.
    #[test]
    fn a_voter_that_lost_the_certificate_it_named_waits_for_it() {
        let g = genesis_prev(10);
        let (low, named) = (scert(10, 0, &g, 0, &["y"], &["b", "c"]), scert(10, 1, &g, 0, &["x"], &["b", "c"]));
        for (held, votes) in [(None, false), (Some(&low), false), (Some(&named), true)] {
            let mut e = Engine::new("c", 10, vec![]);
            e.set_schedule([(10, set3(&["a", "b", "c"], &[], &[]))], 0);
            e.set_journal_from(Some(0)); e.set_tip(20);
            let mut t1 = Vote { prev: named.link("c"), prev_round: Some(1), ..svote(11, "a", &[]) };
            t1.sig = signer("a")(&t1.digest("c"));
            let mut t0 = svote(10, "a", &["z"]); t0.prev = g.clone(); t0.sig = signer("a")(&t0.digest("c"));
            e.restore_own(vec![prop(10, "a", &["z"]), prop(10, "b", &["y"]), prop(10, "c", &["w"])], vec![t0, t1]);
            if let Some(c) = held { assert!(e.on_cert(c.clone(), &verify)); }
            let v = e.maybe_vote("a", 10, 900_000, &signer("a"));
            assert_eq!(v.is_some(), votes, "held {:?}", held.map(|c| c.round));
            if let Some(v) = v { assert_eq!((v.round, v.content), (1, named.content.clone())); }
        }
    }
    /// Rule 3: a voter that voted for T in round 2 never builds T+1 on a certificate of T from
    /// an earlier round.
    #[test]
    fn a_vote_never_builds_on_a_round_below_its_own() {
        let g = genesis_prev(10);
        for (round, votes) in [(0, false), (1, false), (2, true)] {
            let mut e = Engine::new("c", 10, vec![]);
            e.set_schedule([(10, set3(&["a", "b", "c"], &[], &[]))], 0);
            e.set_journal_from(Some(0)); e.set_tip(20);
            let mut t0 = Vote { round: 2, prev: g.clone(), ..svote(10, "a", &["z"]) };
            t0.sig = signer("a")(&t0.digest("c"));
            e.restore_own(vec![prop(11, "a", &[]), prop(11, "b", &[]), prop(11, "c", &[])], vec![t0]);
            assert!(e.on_cert(scert(10, round, &g, 0, &["x"], &["b", "c"]), &verify));
            assert_eq!(e.maybe_vote("a", 11, 900_000, &signer("a")).is_some(), votes, "certificate of round {round}");
        }
    }
    /// What a node keeps is bounded: votes and PROPs far ahead are refused, and one voter cannot
    /// grow the messages of others.
    #[test]
    fn messages_far_ahead_or_too_big_are_refused() {
        let mut e = Engine::new("c", 10, vec![]);
        e.set_schedule([(10, set3(&["a", "b", "m"], &["s"], &[]))], 0);
        e.set_tip(12);
        assert!(!e.on_prop(prop(17, "s", &[]), 0, &verify) && e.on_prop(prop(16, "s", &[]), 0, &verify));
        let long = "h".repeat(65);
        e.on_vote(svote(12, "a", &[&long]), &verify);
        assert!(e.tallies.is_empty() && !e.on_prop(prop(12, "a", &[&long]), 0, &verify));
        let mut v = svote(12, "a", &[]); v.content.reports = (0..33).map(|k| (format!("v{k}"), 3)).collect(); v.sig = signer("a")(&v.digest("c"));
        e.on_vote(v, &verify);
        assert!(e.tallies.is_empty());
    }
    /// A double vote in an epoch settled long ago is still proven: the final certificate shows
    /// who signed it when the other side's certificate turns up.
    #[test]
    fn a_double_vote_in_an_old_final_epoch_is_still_proven() {
        let mut e = Engine::new("c", 10, vec![]);
        e.set_schedule([(10, set3(&["a", "b", "c"], &[], &[]))], 0);
        let g = genesis_prev(10);
        let other = scert(10, 0, &g, 0, &["y"], &["b", "c"]);
        let mut c = scert(10, 0, &g, 0, &["x"], &["a", "c"]);
        for t in 11..60 { let l = c.link("c"); assert!(e.on_cert(c, &verify)); c = scert(t, 0, &l, 0, &[], &["a", "b"]); }
        e.finalize();
        assert!(e.last_final().unwrap() > 50 && !e.votes_seen.contains_key(&(10, "c".into(), 0)));
        assert!(e.evidence().is_empty());
        e.on_cert(other, &verify);
        assert_eq!(e.evidence().iter().map(|d| d.voter.as_str()).collect::<Vec<_>>(), ["c"], "c signed both; b only one");
    }

    /// Nobody can run the rounds up, and a vote far in the future is not stored.
    #[test]
    fn rounds_and_epochs_of_votes_are_bounded() {
        let mut e = Engine::new("c", 10, vec![]);
        e.set_schedule([(10, set3(&["a", "b", "m"], &["s"], &[]))], 0);
        e.set_tip(12);
        for (ep, round, kept) in [(12u64, 0u32, true), (12, 72, true), (12, 73, false), (12, u32::MAX, false), (100, 0, false)] {
            let mut v = Vote { round, ..svote(ep, "m", &[]) };
            v.sig = signer("m")(&v.digest("c"));
            e.on_vote(v.clone(), &verify);
            assert_eq!(e.tallies.contains_key(&v.digest("c")), kept, "epoch {ep} round {round}");
        }
    }

    /// At a handover both sets must agree: a quorum of only the new one is not enough.
    #[test]
    fn a_handover_epoch_needs_both_sets() {
        let s = set3(&["b", "c", "d"], &["a"], &["a", "b", "c"]);
        let q = |w: &[&str]| s.quorum_ok(sv(w).iter());
        assert!(q(&["b", "c"]) && q(&["b", "d", "a"]));
        assert!(!q(&["c", "d"]) && !q(&["a", "b"]) && !q(&["a", "d"]));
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

//! Trust v2 (order trust-v2-1127, Josh 27 Nov 2026): punish bad behaviour that can be shown,
//! never numbers. Owning many devices is never punished; repeats from one place are not extra
//! information; honest disagreement never costs trust; nothing from before
//! `TRUST_V2_FROM_EPOCH` counts against anyone.
//!
//! Everything here runs at apply / release, in commit order, and reads only signed on-chain
//! data (summaries already verified by tx.rs) and state derived from it: no floats, no
//! HashMap iteration, no wall clock, no IP addresses, no node-local data.
//!
//! 0. **Replays.** The SensorSummary signature does not cover the entry's epoch, so anyone can
//!    re-date a seat's old summary. From v2 a summary is applied once per signed content
//!    (`once`); a re-dated copy is refused before any check below runs.
//! 1. **Witnesses.** Two reports are linked (cannot be independent) only by their own data:
//!    the same owner (any window); the same place in the same window (the same cell, or one
//!    cell containing the other); or, within `LINK_WINDOWS` windows, the same established
//!    home cell or overlapping Wi-Fi fingerprints (>= 2 shared `wifi.fp:*` tokens, or 1 when a
//!    report carries a single token). A claimant is linked to a voter only by owner or the
//!    same place in the same window: home and fingerprint links apply only between voters
//!    (tokens are public and can be copied, and anyone can make a cell their home). Each
//!    side of a vote keeps one vote per owner (at most `MAX_CONSIDERED`, in cast order) and
//!    counts the largest set of mutually unlinked ones, after dropping dominated voters
//!    (which never lowers that count): links never chain through a third party, a planted
//!    report can never merge honest witnesses, and nothing an attacker adds can push an
//!    honest voter out of the count. A claim is voided only by >= 2 contradicting
//!    witnesses that outnumber the corroborating ones (with the claimant: 3 independent
//!    witnesses). Votes linked to the claimant never count. A void costs no trust.
//!    One novel claim per (cell, metric, window) exists already (`uclaim:`); a report linked
//!    to the current estimate's witness gets coverage credit (`v2cov:<owner>`), no pay.
//! 2. **Misconduct.** A copy of another seat's report ordered in time (`COPY_MIN_LAG_EPOCHS`)
//!    and a physically impossible move between cells (`impossible_travel`) are strikes on the
//!    seat, with their evidence kept; the report pays nothing and votes nothing. Three active
//!    strikes (30 days each) block that seat only; an owner appeal can be removed by a founder,
//!    and the record stays. Equivocation, out-of-range values and unordered copies are flags:
//!    the report pays nothing and votes nothing. GPS against the report's own fingerprint and
//!    collusion patterns are flags only (the report still counts). See `STRIKE_KINDS`.
//!    Invalid signatures never reach this module and never count against the seat they name.
//! 3. **Calibration.** Disagreements between independent witnesses with trust > 0 on different
//!    phone models (`dev.model:<token>`) are recorded per (metric, model pair) as signed
//!    differences, capped per day. Once `CAL_MIN_SAMPLES` are on record, the pair's mean
//!    difference is the learned offset, applied in `same` and clamped to `CAL_MAX_BANDS` bands,
//!    so a steered offset can never move a comparison by more than that.
//! 4. **Fresh start.** At the first release at or after the epoch, every owner's trust goes to
//!    0, recorded under `utrust_reset_v2:<owner>` (earlier reset records are never touched).
use crate::chain::Chain;
use crate::usefulness::{self as u, claim_key, get_json, read_u64, set_json};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

/// PLACEHOLDER: the Hone head sets the activation epoch at review (>= 48 h after deploy).
/// Until then nothing here runs and the trust-fix rules apply unchanged.
pub const TRUST_V2_FROM_EPOCH: u64 = u64::MAX;
pub fn v2_epoch() -> u64 { if cfg!(test) { 400_000 } else { TRUST_V2_FROM_EPOCH } }
pub fn active(epoch: u64) -> bool { epoch >= v2_epoch() }

/// Misconduct kinds that strike the seat; every other kind is a flag. Only what signed data
/// proves and honest phones never produce: an ordered copy, and a move no sensor could make.
/// Not strikes, and why: equivocation (honest phones send several rows per window today),
/// out-of-range values (the shipped app still sends Android sentinels such as RSSI 127),
/// unordered copies (cannot tell copier from original), GPS against the phone's own fingerprint
/// (the fingerprint is the phone's claim) and collusion (indistinguishable from honest
/// agreement with the outvoted side).
pub const STRIKE_KINDS: &[&str] = &["copy", "impossible_travel"];

pub const MIN_CONTRA_WITNESSES: usize = 2;
/// Home and fingerprint links reach this many windows (any two votes on one claim).
pub const LINK_WINDOWS: u64 = 2 * u::VERIFY_WINDOWS;
pub const FP_MIN_SHARED: usize = 2;
/// A home cell is the res-9 cell a seat reported from on the most distinct days, once >= this.
pub const HOME_MIN_DAYS: u64 = 3;
pub const STRIKES_TO_BLOCK: usize = 3;
pub const STRIKE_WINDOW_EPOCHS: u64 = 30 * 2_880;
/// Copy "beyond chance": the whole signed metric map identical, with at least this many
/// non-zero values, of which `COPY_MIN_LARGE` have |v| >= 10 (signal strengths, real counts).
pub const COPY_MIN_NONZERO: usize = 8;
pub const COPY_MIN_LARGE: usize = 4;
/// The original must have been applied this many epochs before the copy; closer than that
/// the order of the two cannot be told apart (front-running), so the copy still counts.
pub const COPY_MIN_LAG_EPOCHS: u64 = 20;
/// Faster than sound between two reports of one device is impossible (airliners included).
pub const MAX_SPEED_M_S: u64 = 340;
/// Distance lower bounds, about half the average H3 edge at res 5, 3 and 1 per grid step
/// beyond 3, and per res-0 base-cell hop beyond 1 (checked against great-circle distance in
/// tests; integer grid arithmetic only in consensus).
const GRID_STEP_M: [u64; 3] = [4_900, 34_000, 240_000];
const BASE_HOP_M: u64 = 500_000;
pub const COLLUDE_MIN_CLAIMS: u64 = 10;
pub const COLLUDE_SHARE_PCT: u64 = 90;
pub const SPOOF_MIN_FAR_TOKENS: usize = 3;
pub const FP_KNOWN_OWNERS: u64 = 2;
pub const SPOOF_RINGS: i32 = 2;
/// Calibration: comparisons within `CAL_MAX_BANDS` bands are recorded, at most `CAL_MAX_PER_DAY`
/// per (metric, model pair) per day, for at most `CAL_MAX_PAIRS` pairs. An offset is learned
/// from `CAL_MIN_SAMPLES` records and is never larger than `CAL_MAX_BANDS` bands.
const CAL_MAX_BANDS: i64 = 3;
pub const CAL_MAX_PER_DAY: u64 = 8;
pub const CAL_MAX_PAIRS: u64 = 256;
pub const CAL_MIN_SAMPLES: u64 = 8;
/// A model name: 1..=MODEL_MAX_LEN of [a-z0-9_.]; anything else counts as no model.
pub const MODEL_MAX_LEN: usize = 24;
/// Voters (one per owner) stored and considered per side of one claim, in cast order.
// ponytail: the crowd-out ceiling is now 256 funded owners voting first on one claim; raise
// MAX_CONSIDERED (O(n^2) links per side at seal) if that becomes affordable.
pub const MAX_CONSIDERED: usize = 256;
/// Decide work per release, in voters considered (both sides of every claim decided, plus 1
/// per claim). Claims beyond it wait for the next release, in due order (due epoch, then
/// claim key); a claim takes no votes after its decide-by epoch, so waiting never changes
/// its verdict (only when it is settled and paid).
pub const DECIDE_BUDGET: u64 = 50_000;
/// Wi-Fi tokens kept per stored vote (sorted, first ones): bounds a claim's size.
pub const VOTE_FP_MAX: usize = 8;
/// Passes of the dominated-voter prune (an optimisation only: any prune is safe).
const PRUNE_PASSES: usize = 8;
/// Work budget of the independent-set search (then the best set found so far counts).
const MIS_BUDGET: u64 = 20_000;
const DAY_EPOCHS: u64 = 2_880;

fn h(s: &str) -> String { hex::encode(Sha256::digest(s.as_bytes())) }
/// Fixed-length key part for a seat or location id.
fn sk(s: &str) -> String { h(s)[..24].to_owned() }
fn put<T: ToString>(chain: &Chain, k: &str, v: T) { let _ = chain.store.state_set(k, v.to_string().as_bytes()); }
fn bump(chain: &Chain, k: &str) -> u64 { let n = read_u64(chain, k) + 1; put(chain, k, n); n }

fn h3c(cell: &str) -> Option<h3o::CellIndex> { u64::from_str_radix(cell, 16).ok().and_then(|v| h3o::CellIndex::try_from(v).ok()) }
fn hexc(c: h3o::CellIndex) -> String { format!("{:x}", u64::from(c)) }
fn ancestor(c: h3o::CellIndex, r: h3o::Resolution) -> Option<h3o::CellIndex> {
    if u8::from(c.resolution()) <= u8::from(r) { Some(c) } else { c.parent(r) }
}

// ── replays ──────────────────────────────────────────────────────────────────────

fn content_key(sensor_id: &str, owner: &str, batch_hash: &str, cell: &str, window: u64, metrics: &BTreeMap<String, i64>) -> String {
    format!("v2once:{}", h(&json!([sensor_id, owner, batch_hash, cell, window, metrics]).to_string()))
}
/// From v2: has this signed content (everything the signature covers) been applied already?
pub fn replayed(chain: &Chain, sensor_id: &str, owner: &str, batch_hash: &str, cell: &str, window: u64, metrics: &BTreeMap<String, i64>) -> bool {
    chain.store.state_get(&content_key(sensor_id, owner, batch_hash, cell, window, metrics)).is_some()
}
/// A re-dated summary first applied before v2 (which wrote no `v2once` key): every scored
/// metric is already a duplicate for this owner, cell and window (`usum_o`, owner-scoped:
/// sensor ids are chosen by clients), and no v2 report of this seat and sensor exists for
/// the cell and window. Treated as a no-op, so nothing from before v2
/// can produce a flag. (A summary with no scored metric is not covered: it pays nothing.)
pub fn pre_v2_replay(chain: &Chain, sensor_id: &str, seat: &str, cell: &str, window: u64, metrics: &BTreeMap<String, i64>, epoch: u64) -> bool {
    let scored: Vec<&String> = metrics.keys().filter(|m| u::scored_metric_at(m, epoch)).collect();
    !scored.is_empty()
        && chain.store.state_get(&eq_key(seat, sensor_id, cell, window)).is_none()
        && scored.iter().all(|m| chain.store.state_get(&format!("usum_o:{}:{cell}:{window}:{m}", u::owner_of(seat))).is_some())
}
fn eq_key(seat: &str, sensor_id: &str, cell: &str, window: u64) -> String {
    format!("v2eq:{}:{}:{cell}:{window}", sk(seat), &h(sensor_id)[..16])
}

/// Mark the signed content applied. False if it was already (a re-dated replay: a no-op).
pub fn once(chain: &Chain, sensor_id: &str, owner: &str, batch_hash: &str, cell: &str, window: u64, metrics: &BTreeMap<String, i64>) -> bool {
    let k = content_key(sensor_id, owner, batch_hash, cell, window, metrics);
    if chain.store.state_get(&k).is_some() { return false; }
    put(chain, &k, 1);
    true
}

// ── witnesses ────────────────────────────────────────────────────────────────────

/// What a report says about who and where it is, kept with estimates, claims and votes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rep {
    pub seat: String,
    pub owner: String,
    pub cell: String,
    pub window: u64,
    pub home: String,
    pub fp: BTreeSet<String>,
    pub model: String,
}

fn str_set(v: &Value) -> BTreeSet<String> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect()).unwrap_or_default()
}

impl Rep {
    /// A vote or claim recorded before v2: only its owner is known.
    pub fn bare(owner: &str) -> Rep {
        Rep { seat: owner.to_owned(), owner: owner.to_owned(), cell: String::new(), window: 0,
              home: String::new(), fp: BTreeSet::new(), model: String::new() }
    }
    fn is_bare(&self) -> bool { self.cell.is_empty() }
    /// As a claimant: linked only by owner or the same place in the same window.
    pub fn as_claimant(&self) -> Rep { Rep { fp: BTreeSet::new(), home: String::new(), ..self.clone() } }
    pub fn to_json(&self) -> Value {
        json!({ "seat": self.seat, "owner": self.owner, "cell": self.cell, "window": self.window,
                "home": self.home, "fp": self.fp, "model": self.model })
    }
    pub fn from_json(v: &Value) -> Option<Rep> {
        let s = |k: &str| v[k].as_str().unwrap_or("").to_owned();
        Some(Rep { seat: v["seat"].as_str()?.to_owned(), owner: v["owner"].as_str()?.to_owned(),
            cell: s("cell"), window: v["window"].as_u64().unwrap_or(0), home: s("home"),
            fp: str_set(&v["fp"]), model: s("model") })
    }
}

fn same_place(a: &str, b: &str) -> bool {
    if a.is_empty() || b.is_empty() { return false; }
    if a == b { return true; }
    let (Some(x), Some(y)) = (h3c(a), h3c(b)) else { return false };
    let (rx, ry) = (u8::from(x.resolution()), u8::from(y.resolution()));
    if rx < ry { y.parent(x.resolution()) == Some(x) } else if ry < rx { x.parent(y.resolution()) == Some(y) } else { false }
}

fn fp_overlap(a: &BTreeSet<String>, b: &BTreeSet<String>) -> bool {
    if a.is_empty() || b.is_empty() { return false; }
    let need = if a.len() == 1 || b.len() == 1 { 1 } else { FP_MIN_SHARED };
    a.intersection(b).count() >= need
}

/// True when two reports cannot be independent (one witness). Depends only on the two
/// reports' own signed data, so a third party cannot change whether they are linked.
pub fn linked(a: &Rep, b: &Rep) -> bool {
    if a.owner == b.owner { return true; }
    if a.window == b.window && same_place(&a.cell, &b.cell) { return true; }
    if a.is_bare() || b.is_bare() || a.window.abs_diff(b.window) > LINK_WINDOWS { return false; }
    (!a.home.is_empty() && a.home == b.home) || fp_overlap(&a.fp, &b.fp)
}

/// The largest set of mutually unlinked reports (indexes, ascending): links never chain
/// through a third report, and adding a report never shrinks it.
///
/// First, dominated voters are dropped: v goes when another remaining voter u has a closed
/// neighbourhood N[u] (u and its links) inside N[v] (on a tie the later cast goes). Any
/// largest unlinked set holding v can hold u instead, so this never lowers the count; it
/// collapses linked groups (sybil rings, one building) to one voter each. Then an exact
/// search over everything that remains; its MIS_BUDGET steps only matter for adversarial
/// dense graphs (then the largest set found so far counts).
fn independent(reps: &[&Rep]) -> Vec<usize> {
    let n = reps.len();
    let wn = n.div_ceil(64);
    let mut adj = vec![vec![0u64; wn]; n];
    for i in 0..n {
        for j in i + 1..n {
            if linked(reps[i], reps[j]) { adj[i][j / 64] |= 1 << (j % 64); adj[j][i / 64] |= 1 << (i % 64); }
        }
    }
    let mut cand = vec![0u64; wn];
    for i in 0..n { cand[i / 64] |= 1 << (i % 64); }
    let has = |set: &[u64], i: usize| set[i / 64] & (1 << (i % 64)) != 0;
    for _ in 0..PRUNE_PASSES {
        let mut changed = false;
        for v in 0..n {
            if !has(&cand, v) { continue; }
            // N[x] within the remaining voters: links & cand, plus x itself.
            let closed = |x: usize, cand: &[u64]| -> Vec<u64> {
                let mut c: Vec<u64> = adj[x].iter().zip(cand).map(|(a, c)| a & c).collect();
                c[x / 64] |= 1 << (x % 64);
                c
            };
            let nv = closed(v, &cand);
            let dominated = (0..n).filter(|&u| u != v && has(&nv, u)).any(|u| {
                let nu = closed(u, &cand);
                nu.iter().zip(&nv).all(|(a, b)| a & !b == 0) && (nu != nv || u < v)
            });
            if dominated { cand[v / 64] &= !(1u64 << (v % 64)); changed = true; }
        }
        if !changed { break; }
    }
    struct S<'a> { adj: &'a [Vec<u64>], best: Vec<usize>, cur: Vec<usize>, budget: u64 }
    fn ones(v: &[u64]) -> usize { v.iter().map(|w| w.count_ones() as usize).sum() }
    fn members(v: &[u64]) -> Vec<usize> {
        let mut out = vec![];
        for (w, x) in v.iter().enumerate() { let mut x = *x; while x != 0 { out.push(w * 64 + x.trailing_zeros() as usize); x &= x - 1; } }
        out
    }
    fn without(cand: &[u64], adj: &[u64], v: usize) -> Vec<u64> {
        let mut out: Vec<u64> = cand.iter().zip(adj).map(|(c, a)| c & !a).collect();
        out[v / 64] &= !(1u64 << (v % 64));
        out
    }
    fn rec(s: &mut S, cand: Vec<u64>) {
        if s.budget == 0 { return; }
        s.budget -= 1;
        let cnt = ones(&cand);
        if s.cur.len() + cnt <= s.best.len() { return; }
        if cnt == 0 { s.best = s.cur.clone(); return; }
        let degs: Vec<(usize, usize)> = members(&cand).into_iter()
            .map(|v| (v, s.adj[v].iter().zip(&cand).map(|(a, c)| (a & c).count_ones() as usize).sum())).collect();
        let &(lo, dlo) = degs.iter().min_by_key(|&&(v, d)| (d, v)).unwrap();
        if dlo <= 1 {
            // A vertex with at most one neighbour is in some largest set: take it, no branch.
            let next = without(&cand, &s.adj[lo], lo);
            s.cur.push(lo); rec(s, next); s.cur.pop();
            return;
        }
        let &(hi, _) = degs.iter().max_by_key(|&&(v, d)| (d, std::cmp::Reverse(v))).unwrap();
        let next = without(&cand, &s.adj[hi], hi);
        s.cur.push(hi); rec(s, next); s.cur.pop();
        let mut rest = cand;
        rest[hi / 64] &= !(1u64 << (hi % 64));
        rec(s, rest);
    }
    let mut s = S { adj: &adj, best: vec![], cur: vec![], budget: MIS_BUDGET };
    rec(&mut s, cand);
    s.best.sort();
    s.best
}

// ── homes and fingerprints (derived from reports) ─────────────────────────────────

fn note_home(chain: &Chain, seat: &str, cell: &str, window: u64) {
    if u::cell_res(cell) != Some(u::MAX_CELL_RES) { return; }
    let day = window / u::BUCKET_WINDOWS;
    let k = format!("v2hc:{}:{cell}", sk(seat));
    let cur = get_json(chain, &k);
    if cur.as_ref().and_then(|c| c["day"].as_u64()).is_some_and(|d| d >= day) { return; }
    let n = cur.and_then(|c| c["n"].as_u64()).unwrap_or(0) + 1;
    set_json(chain, &k, &json!({ "n": n, "day": day }));
    let hk = format!("v2home:{}", sk(seat));
    let (bn, bc) = get_json(chain, &hk).map(|b| (b["n"].as_u64().unwrap_or(0), b["cell"].as_str().unwrap_or("").to_owned()))
        .unwrap_or((0, String::new()));
    if n > bn || (n == bn && cell < bc.as_str()) { set_json(chain, &hk, &json!({ "cell": cell, "n": n })); }
}

pub fn home_of(chain: &Chain, seat: &str) -> String {
    get_json(chain, &format!("v2home:{}", sk(seat)))
        .filter(|b| b["n"].as_u64().unwrap_or(0) >= HOME_MIN_DAYS)
        .and_then(|b| b["cell"].as_str().map(str::to_owned)).unwrap_or_default()
}

fn note_fp(chain: &Chain, owner: &str, cell: &str, fp: &BTreeSet<String>) {
    let Some(p7) = h3c(cell).and_then(|c| ancestor(c, h3o::Resolution::Seven)) else { return };
    let pc = hexc(p7);
    for t in fp {
        let ok = format!("v2fpo:{t}:{pc}:{owner}");
        if chain.store.state_get(&ok).is_none() {
            put(chain, &ok, 1);
            bump(chain, &format!("v2fpn:{t}:{pc}"));
        }
    }
}

/// GPS against the report's own Wi-Fi fingerprint: no token was ever seen (by anyone, this
/// owner included) within SPOOF_RINGS res-7 rings of the reported cell, and at least
/// SPOOF_MIN_FAR_TOKENS tokens (and 2/3 of them) are known elsewhere to FP_KNOWN_OWNERS other
/// owners. A FLAG ONLY: the "elsewhere" evidence is other owners' reports (which can be
/// planted) and the fingerprint is the phone's own claim. The report counts as usual.
fn spoof_evidence(chain: &Chain, owner: &str, cell: &str, fp: &BTreeSet<String>) -> Option<Value> {
    if fp.len() < SPOOF_MIN_FAR_TOKENS { return None; }
    let p7 = h3c(cell).and_then(|c| ancestor(c, h3o::Resolution::Seven))?;
    let mut far = Vec::new();
    for t in fp {
        let pre = format!("v2fpn:{t}:");
        let mut known_far: Option<String> = None;
        for (k, v) in chain.store.state_scan_prefix(&pre) {
            let pc = &k[pre.len()..];
            let Some(kp) = h3c(pc) else { continue };
            if p7.grid_distance(kp).is_ok_and(|d| d <= SPOOF_RINGS) { return None; }
            let n: u64 = String::from_utf8(v).ok().and_then(|s| s.parse().ok()).unwrap_or(0);
            let mine = chain.store.state_get(&format!("v2fpo:{t}:{pc}:{owner}")).is_some() as u64;
            if n.saturating_sub(mine) >= FP_KNOWN_OWNERS && known_far.is_none() { known_far = Some(pc.to_owned()); }
        }
        if let Some(pc) = known_far { far.push(json!([t, pc])); }
    }
    (far.len() >= SPOOF_MIN_FAR_TOKENS && far.len() * 3 >= fp.len() * 2)
        .then(|| json!({ "cell": cell, "tokens": fp.len(), "known_elsewhere": far }))
}

// ── physical limits ──────────────────────────────────────────────────────────────

/// Values no sensor can produce: signal above +30 dBm or below -200 dBm, SNR beyond ±100 dB,
/// a negative count. Unknown metrics are never judged. (Android sentinels such as RSSI 127,
/// Integer.MAX_VALUE or -1 land here: that is why it is record-only.)
pub fn impossible_value(m: &str, v: i64) -> bool {
    if m.starts_with("wifi.fp:") || m.starts_with("dev.model:") { return false; }
    if m.ends_with("rssi_p50") || m.ends_with("rssi_max") || m.ends_with("_dbm") { return !(-200..=30).contains(&v); }
    if m.ends_with("snr_p50") { return !(-100..=100).contains(&v); }
    let count = m.ends_with("count") || m.ends_with("crowd") || m.contains("devices") || m == "mobile_ap";
    count && v < 0
}

/// A lower bound (metres) on the distance between any point of `a` and any point of `b`,
/// integer H3 grid arithmetic only; None when it cannot be bounded.
pub fn min_distance_m(a: &str, b: &str) -> Option<u64> {
    use h3o::Resolution as R;
    let (x, y) = (h3c(a)?, h3c(b)?);
    let mut best: Option<u64> = None;
    for (r, step) in [(R::Five, GRID_STEP_M[0]), (R::Three, GRID_STEP_M[1]), (R::One, GRID_STEP_M[2])] {
        if let Ok(d) = ancestor(x, r)?.grid_distance(ancestor(y, r)?) {
            best = Some(best.unwrap_or(0).max((d.max(0) as u64).saturating_sub(3).saturating_mul(step)));
        }
    }
    if best.is_some() { return best; }
    // Too far for local grid coordinates: hops between res-0 base cells.
    let (x0, y0) = (ancestor(x, R::Zero)?, ancestor(y, R::Zero)?);
    let mut seen = BTreeSet::from([x0]);
    let mut frontier = vec![x0];
    for hops in 1..=12u64 {
        let mut next = vec![];
        for c in frontier {
            for n in c.grid_disk::<Vec<_>>(1) {
                if n == y0 { return Some((hops - 1) * BASE_HOP_M); }
                if seen.insert(n) { next.push(n); }
            }
        }
        frontier = next;
    }
    None
}

// ── strikes ──────────────────────────────────────────────────────────────────────

/// Record a strike with its evidence. Returns its id.
pub fn strike(chain: &Chain, seat: &str, kinds: &[&str], evidence: Value, epoch: u64) -> String {
    let owner = u::owner_of(seat);
    let n = bump(chain, &format!("v2sn:{}", sk(seat))) - 1;
    let id = format!("{epoch:016x}-{n}");
    set_json(chain, &format!("v2strike:{}:{id}", sk(seat)),
        &json!({ "id": id, "seat": seat, "owner": owner, "kinds": kinds, "evidence": evidence, "epoch": epoch, "status": "active" }));
    put(chain, &format!("v2strike_o:{owner}:{}:{id}", sk(seat)), 1);
    id
}

pub fn strikes_of(chain: &Chain, seat: &str) -> Vec<Value> {
    chain.store.state_scan_prefix(&format!("v2strike:{}:", sk(seat))).into_iter()
        .filter_map(|(_, v)| serde_json::from_slice(&v).ok()).collect()
}

/// Strikes that count at `epoch`: not removed on appeal and less than 30 days old.
pub fn active_strikes(chain: &Chain, seat: &str, epoch: u64) -> usize {
    strikes_of(chain, seat).iter().filter(|s| {
        let e = s["epoch"].as_u64().unwrap_or(0);
        s["status"] != "removed" && e <= epoch && epoch < e.saturating_add(STRIKE_WINDOW_EPOCHS)
    }).count()
}
pub fn blocked(chain: &Chain, seat: &str, epoch: u64) -> bool { active_strikes(chain, seat, epoch) >= STRIKES_TO_BLOCK }

/// A record-only misconduct flag with its evidence.
fn flag(chain: &Chain, seat: &str, kind: &str, evidence: Value, epoch: u64) {
    let owner = u::owner_of(seat);
    let n = bump(chain, &format!("v2fn:{owner}"));
    set_json(chain, &format!("v2flag_o:{owner}:{epoch:016x}:{n}"),
        &json!({ "seat": seat, "kind": kind, "evidence": evidence, "epoch": epoch, "record_only": true }));
}
pub fn flags_of(chain: &Chain, owner: &str) -> Vec<Value> {
    chain.store.state_scan_prefix(&format!("v2flag_o:{owner}:")).into_iter().filter_map(|(_, v)| serde_json::from_slice(&v).ok()).collect()
}

/// SensorStrikeAppeal. "open": the seat's owner (status active -> appealed; the strike still
/// counts meanwhile). "remove" / "reject": a founder account rules on an open appeal. A
/// removed strike stops counting and keeps its whole record; a rejected one counts on.
pub fn apply_appeal(chain: &Chain, seat: &str, strike_id: &str, action: &str, reason: &str, signer: &str, epoch: u64) -> anyhow::Result<()> {
    if !active(epoch) { anyhow::bail!("trust v2 is not active before epoch {}", v2_epoch()); }
    if reason.len() > 500 { anyhow::bail!("appeal reason too long"); }
    let key = format!("v2strike:{}:{strike_id}", sk(seat));
    let Some(mut s) = get_json(chain, &key).filter(|s| s["seat"].as_str() == Some(seat)) else { anyhow::bail!("no such strike") };
    match action {
        "open" => {
            if u::owner_of(seat) != signer { anyhow::bail!("only the seat's owner can appeal"); }
            if s["status"] != "active" { anyhow::bail!("strike is not open to appeal"); }
            s["status"] = json!("appealed");
            s["appeal"] = json!({ "reason": reason, "opened_epoch": epoch, "by": signer });
        }
        "remove" | "reject" => {
            if !hone_types::IDENTITY_FOUNDER_ACCOUNTS.contains(&signer) { anyhow::bail!("only a founder account rules on appeals"); }
            if s["status"] != "appealed" { anyhow::bail!("strike has no open appeal"); }
            s["status"] = json!(if action == "remove" { "removed" } else { "rejected" });
            s["appeal"]["ruling"] = json!({ "action": action, "by": signer, "epoch": epoch, "note": reason });
        }
        _ => anyhow::bail!("action must be open, remove or reject"),
    }
    set_json(chain, &key, &s);
    Ok(())
}

// ── scoring a report ─────────────────────────────────────────────────────────────

pub enum Begin {
    /// Clean: score it as this witness.
    Ok(Rep),
    /// The seat is blocked by strikes: pays nothing, votes nothing.
    Struck,
    /// Flagged misconduct (record-only): pays nothing, votes nothing.
    Withheld,
}

pub fn model_of(metrics: &BTreeMap<String, i64>) -> String {
    let m = metrics.keys().find_map(|k| k.strip_prefix("dev.model:")).unwrap_or("");
    let ok = !m.is_empty() && m.len() <= MODEL_MAX_LEN
        && m.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_' || b == b'.');
    if ok { m.to_owned() } else { String::new() }
}

/// Misconduct checks for one report (called once per signed content: see `once`), then the
/// witness record it is scored as.
pub fn begin(chain: &Chain, sensor_id: &str, seat: &str, cell: &str, window: u64,
             metrics: &BTreeMap<String, i64>, epoch: u64) -> Begin {
    let owner = u::owner_of(seat);
    if blocked(chain, seat, epoch) { return Begin::Struck; }
    let fp: BTreeSet<String> = metrics.keys().filter(|k| k.starts_with("wifi.fp:")).cloned().collect();
    let rep = Rep { seat: seat.to_owned(), owner: owner.clone(), cell: cell.to_owned(), window,
                    home: home_of(chain, seat), fp: fp.clone(), model: model_of(metrics) };
    let mut kinds: Vec<&str> = Vec::new();
    let mut ev = serde_json::Map::new();

    // Equivocation: the same seat and sensor signed two different values for the same
    // (cell, window, metric), beyond the noise band. (Honest phones do this today: one
    // summary per raw row, several rows per window.)
    let eqk = eq_key(seat, sensor_id, cell, window);
    match get_json(chain, &eqk) {
        None => set_json(chain, &eqk, &json!({ "m": metrics, "epoch": epoch })),
        Some(first) => {
            let conflicts: Vec<Value> = metrics.iter().filter(|(m, _)| u::scored_metric_at(m, epoch)).filter_map(|(m, &v)| {
                let a = first["m"][m.as_str()].as_i64()?;
                (v.abs_diff(a) > u::band_at(m, a, epoch).unsigned_abs()).then(|| json!({ "metric": m, "first": a, "second": v }))
            }).collect();
            if !conflicts.is_empty() {
                kinds.push("equivocation");
                ev.insert("equivocation".into(), json!({ "first_epoch": first["epoch"], "conflicts": conflicts }));
            }
        }
    }
    // Impossible values.
    let bad: Vec<String> = metrics.iter().filter(|(m, v)| impossible_value(m, **v)).map(|(m, v)| format!("{m}={v}")).collect();
    if !bad.is_empty() { kinds.push("impossible_value"); ev.insert("out_of_range".into(), json!(bad)); }
    // Impossible travel since this device's latest report (a device seat is one device;
    // posting-key sensors are told apart by sensor id). The latest report always becomes
    // the reference, so one bad fix costs one report, never hours.
    let loc = if hone_types::parse_device_clock_id(seat).is_some() { seat.to_owned() } else { format!("{seat}#{sensor_id}") };
    let lk = format!("v2last:{}", sk(&loc));
    let last = get_json(chain, &lk);
    if let Some(l) = &last {
        let (lc, lw) = (l["cell"].as_str().unwrap_or(""), l["window"].as_u64().unwrap_or(0));
        if lc != cell {
            if let Some(d) = min_distance_m(lc, cell) {
                let max = MAX_SPEED_M_S.saturating_mul(window.abs_diff(lw).saturating_add(1)).saturating_mul(900);
                if d > max {
                    kinds.push("impossible_travel");
                    ev.insert("speed".into(), json!({ "from": lc, "from_window": lw, "to": cell, "window": window, "min_distance_m": d, "max_m": max }));
                }
            }
        }
    }
    if last.as_ref().map_or(true, |l| l["window"].as_u64().unwrap_or(0) <= window) {
        set_json(chain, &lk, &json!({ "cell": cell, "window": window }));
    }
    // Copy of another owner's signed report beyond chance (see COPY_* constants).
    let nz: Vec<i64> = metrics.values().copied().filter(|v| *v != 0).collect();
    let digest = (nz.len() >= COPY_MIN_NONZERO && nz.iter().filter(|v| v.unsigned_abs() >= 10).count() >= COPY_MIN_LARGE)
        .then(|| h(&metrics.iter().map(|(m, v)| format!("{m}={v};")).collect::<String>()));
    if let Some(d) = &digest {
        if let Some(prev) = get_json(chain, &format!("v2vec:{d}")) {
            let pe = prev["epoch"].as_u64().unwrap_or(0);
            if let Some(pr) = Rep::from_json(&prev["rep"]).filter(|pr| pr.owner != owner && !linked(pr, &rep)) {
                let e = json!({ "digest": d, "original_seat": pr.seat, "original_epoch": pe, "original_cell": pr.cell,
                                "original_window": pr.window, "nonzero_values": nz.len() });
                if epoch >= pe.saturating_add(COPY_MIN_LAG_EPOCHS) { kinds.push("copy"); ev.insert("copy".into(), e); }
                else { flag(chain, seat, "copy_unordered", e, epoch); }
            }
        }
    }

    if !kinds.is_empty() {
        ev.insert("kinds".into(), json!(kinds));
        ev.insert("report".into(), json!({ "sensor_id": sensor_id, "cell": cell, "window": window, "epoch": epoch }));
        if kinds.iter().any(|k| STRIKE_KINDS.contains(k)) { strike(chain, seat, &kinds, Value::Object(ev), epoch); }
        else { flag(chain, seat, "misconduct", Value::Object(ev), epoch); }
        return Begin::Withheld;
    }
    if let Some(e) = spoof_evidence(chain, &owner, cell, &fp) { flag(chain, seat, "gps_vs_own_fingerprint", e, epoch); }
    note_home(chain, seat, cell, window);
    note_fp(chain, &owner, cell, &fp);
    if let Some(d) = digest {
        let vk = format!("v2vec:{d}");
        if chain.store.state_get(&vk).is_none() { set_json(chain, &vk, &json!({ "rep": rep.to_json(), "epoch": epoch })); }
    }
    Begin::Ok(rep)
}

/// Coverage credit: a report the chain already has from this witness, counted, never paid.
pub fn coverage_credit(chain: &Chain, owner: &str) { bump(chain, &format!("v2cov:{owner}")); }

// ── calibration ──────────────────────────────────────────────────────────────────

fn pair_key(m: &str, a: &str, b: &str) -> String { format!("v2calpair:{m}:{a}|{b}") }

/// Record one disagreement between two independent witnesses (different owners, both with
/// trust > 0: the caller checks) on different self-declared models. Stored per (metric, model
/// pair) as the signed difference `vm - em` in milli-units, lower-named model first; at most
/// CAL_MAX_PER_DAY a pair a day, at most CAL_MAX_PAIRS pairs (existing pairs keep updating).
/// Only differences within CAL_MAX_BANDS bands are kept, so a far-off pair never shifts an offset.
#[allow(clippy::too_many_arguments)]
pub fn record_disagreement(chain: &Chain, m: &str, v: i64, vm: &str, ev: i64, em: &str, band: i64, epoch: u64) {
    if vm.is_empty() || em.is_empty() || vm == em { return; }
    let lim = CAL_MAX_BANDS * band.clamp(1, 1_000_000) * 1000;
    let r = v.saturating_sub(ev).saturating_mul(1000);
    if r.unsigned_abs() > lim.unsigned_abs() { return; }
    let (lo, hi, d) = if vm < em { (vm, em, r) } else { (em, vm, r.saturating_neg()) };
    let key = pair_key(m, lo, hi);
    let st = get_json(chain, &key);
    let pairs = read_u64(chain, "v2calpairs");
    if st.is_none() && pairs >= CAL_MAX_PAIRS { return; }
    let day = epoch / DAY_EPOCHS;
    let today = st.as_ref().filter(|x| x["day"].as_u64() == Some(day)).and_then(|x| x["day_n"].as_u64()).unwrap_or(0);
    if today >= CAL_MAX_PER_DAY { return; }
    if st.is_none() { put(chain, "v2calpairs", pairs + 1); }
    let n = st.as_ref().and_then(|x| x["n"].as_u64()).unwrap_or(0);
    let sum = st.as_ref().and_then(|x| x["sum_milli"].as_i64()).unwrap_or(0);
    set_json(chain, &key, &json!({ "n": n + 1, "sum_milli": sum.saturating_add(d), "day": day, "day_n": today + 1 }));
}

/// The signed record of a model pair (either order): n, sum_milli of (lower - higher).
pub fn cal_pair(chain: &Chain, m: &str, a: &str, b: &str) -> Option<Value> {
    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
    get_json(chain, &pair_key(m, lo, hi))
}

/// The learned offset of model `a` relative to model `b`, in value units: the mean recorded
/// difference, once CAL_MIN_SAMPLES are on record. Integer arithmetic (truncated toward zero).
pub fn cal_offset(chain: &Chain, m: &str, a: &str, b: &str) -> i64 {
    let Some(st) = cal_pair(chain, m, a, b) else { return 0 };
    let n = st["n"].as_u64().unwrap_or(0);
    if n < CAL_MIN_SAMPLES { return 0; }
    let mean_milli = st["sum_milli"].as_i64().unwrap_or(0) / n as i64;
    let off = mean_milli / 1000;
    // Stored lower-first: the offset of the higher-named model is the opposite sign.
    if a <= b { off } else { -off }
}

/// Calibrated "the same value within `band`": `v` from model `vm` against `ev` from `em`, after
/// the learned offset of `vm` relative to `em`, clamped to CAL_MAX_BANDS bands so that no
/// steered record can move a comparison further than that.
pub fn same(chain: &Chain, m: &str, v: i64, vm: &str, ev: i64, em: &str, band: i64) -> bool {
    let b = band.max(0);
    let off = if vm == em { 0 } else { cal_offset(chain, m, vm, em).clamp(-CAL_MAX_BANDS * b, CAL_MAX_BANDS * b) };
    v.saturating_sub(ev).saturating_sub(off).unsigned_abs() <= b.unsigned_abs()
}

// ── verdict ──────────────────────────────────────────────────────────────────────

/// Votes of one kind in the order they were cast: the votes cast before v2 first (a bare
/// owner each, from the claim's list, in owner order), then the v2 records in seq order.
fn votes(chain: &Chain, ck: &str, c: &Value, kind: &str) -> Vec<Rep> {
    let mut out: Vec<Rep> = c[kind].as_array().into_iter().flatten().filter_map(|x| x.as_str()).map(Rep::bare).collect();
    for (_, v) in chain.store.state_scan_prefix(&format!("uvote:{ck}:{}:", side(kind))) {
        let Some(r) = serde_json::from_slice::<Value>(&v).ok().as_ref().and_then(Rep::from_json) else { continue };
        if !out.iter().any(|x| x.owner == r.owner) { out.push(r); }
    }
    out
}

fn side(kind: &str) -> &'static str { if kind == "corr" { "c" } else { "x" } }
fn pre_v2_votes(c: &Value, kind: &str) -> usize { c[kind].as_array().map_or(0, |a| a.len()) }

/// Record a v2 vote on claim `ck` (usefulness::note, after its checks): three small keys
/// (the record `uvote:<ck>:<c|x>:<seq>`, the owner index and the side's counter); the claim
/// itself is not rewritten. The record keeps only what linking needs (seat, owner, cell,
/// window, home and the first VOTE_FP_MAX sorted tokens). False if this owner already voted
/// on this side, or the side holds MAX_CONSIDERED votes (counting votes from before v2).
pub fn record_vote(chain: &Chain, ck: &str, c: &Value, kind: &str, rep: &Rep) -> bool {
    let s = side(kind);
    let ok = format!("uvote_o:{ck}:{s}:{}", rep.owner);
    if chain.store.state_get(&ok).is_some() { return false; }
    let nk = format!("uvote_n:{ck}:{s}");
    let n = read_u64(chain, &nk);
    if pre_v2_votes(c, kind) as u64 + n >= MAX_CONSIDERED as u64 { return false; }
    let fp: Vec<&String> = rep.fp.iter().take(VOTE_FP_MAX).collect();
    let mut v = json!({ "seat": rep.seat, "owner": rep.owner, "cell": rep.cell, "window": rep.window, "fp": fp });
    if !rep.home.is_empty() { v["home"] = json!(rep.home); }
    set_json(chain, &format!("uvote:{ck}:{s}:{n:08x}"), &v);
    put(chain, &ok, n);
    put(chain, &nk, n + 1);
    true
}

/// The epoch of the latest release run from v2 (the late-vote watermark, see usefulness::note).
pub fn last_release(chain: &Chain) -> Option<u64> {
    chain.store.state_get("v2release").and_then(|b| String::from_utf8(b).ok()).and_then(|s| s.parse().ok())
}
pub fn set_last_release(chain: &Chain, epoch: u64) { put(chain, "v2release", epoch); }

/// The decide work of a claim, for DECIDE_BUDGET: 1 plus its votes (each side at most
/// MAX_CONSIDERED), read from counters only.
pub fn decide_cost(chain: &Chain, ck: &str) -> u64 {
    let c = get_json(chain, ck).unwrap_or(Value::Null);
    1 + ["corr", "contra"].iter().map(|k| (pre_v2_votes(&c, k) as u64 + read_u64(chain, &format!("uvote_n:{ck}:{}", side(k)))).min(MAX_CONSIDERED as u64)).sum::<u64>()
}

/// The single verdict of a pending decide-by claim from v2: void only when at least
/// MIN_CONTRA_WITNESSES independent witnesses contradict it and outnumber the corroborating
/// ones. Trust only rises (+1 per corroborating witness); a void costs nobody trust.
pub fn decide(chain: &Chain, c: &Value, cell: &str, m: &str, w: u64, epoch: u64) {
    let owner = c["owner"].as_str().unwrap_or("").to_owned();
    let claimant = Rep::from_json(&c["crep"]).unwrap_or_else(|| Rep::bare(&owner)).as_claimant();
    let ck = claim_key(cell, m, w);
    let (corr_all, contra_all) = (votes(chain, &ck, c, "corr"), votes(chain, &ck, c, "contra"));
    // An owner on both sides says nothing.
    let both: BTreeSet<&str> = corr_all.iter().map(|r| r.owner.as_str())
        .filter(|o| contra_all.iter().any(|r| r.owner == *o)).collect();
    let keep = |v: &[Rep]| -> Vec<Rep> {
        v.iter().filter(|r| !both.contains(r.owner.as_str()) && !linked(r, &claimant)).take(MAX_CONSIDERED).cloned().collect()
    };
    let (corr, contra) = (keep(&corr_all), keep(&contra_all));
    let corr_set = independent(&corr.iter().collect::<Vec<_>>());
    let contra_set = independent(&contra.iter().collect::<Vec<_>>());
    let (corr_w, contra_w) = (corr_set.len(), contra_set.len());
    let proven = contra_w < MIN_CONTRA_WITNESSES || corr_w >= contra_w;
    if proven && corr_w > 0 { u::add_trust(chain, &owner, corr_w as i64); }
    if let Some(mut cj) = get_json(chain, &ck) {
        cj["witnesses"] = json!({ "corr": corr_w, "contra": contra_w });
        if proven && contra_w > 0 { cj["disputed"] = json!(true); }
        set_json(chain, &ck, &cj);
    }
    u::settle(chain, cell, m, w, proven, epoch);
    if proven {
        // One verification payment per counted corroborating witness; the rest: coverage.
        for (i, r) in corr.iter().enumerate() {
            if corr_set.binary_search(&i).is_ok() { u::credit(chain, &r.owner, u::VERIFY_POINTS, epoch); } else { coverage_credit(chain, &r.owner); }
        }
    }
    let counted: Vec<&Rep> = contra_set.iter().map(|&i| &contra[i]).collect();
    collusion(chain, &counted, proven && corr_w >= 2 && contra_w >= 2, &ck, epoch);
}

/// Collusion pattern, RECORD-ONLY: two seats counted as independent contradicting witnesses
/// that were outvoted together on COLLUDE_MIN_CLAIMS claims making up >= COLLUDE_SHARE_PCT %
/// of each seat's contradicting votes. Sybils can "outvote" honest phones with a false claim
/// and fake corroborators, so this pattern is never a strike. Only v2 votes count.
fn collusion(chain: &Chain, contra: &[&Rep], outvoted: bool, ck: &str, epoch: u64) {
    for r in contra.iter().filter(|r| !r.is_bare()) { bump(chain, &format!("v2cv:{}", sk(&r.seat))); }
    if !outvoted { return; }
    let mut reps: Vec<&Rep> = contra.iter().copied().filter(|r| !r.is_bare()).take(8).collect();
    reps.sort_by(|a, b| a.seat.cmp(&b.seat));
    let mut hit: BTreeMap<&str, Vec<Value>> = BTreeMap::new();
    for (i, a) in reps.iter().enumerate() {
        for b in &reps[i + 1..] {
            let tk = format!("v2tog:{}:{}", sk(&a.seat), sk(&b.seat));
            let t = bump(chain, &tk);
            let (va, vb) = (read_u64(chain, &format!("v2cv:{}", sk(&a.seat))), read_u64(chain, &format!("v2cv:{}", sk(&b.seat))));
            if t >= COLLUDE_MIN_CLAIMS && t * 100 >= COLLUDE_SHARE_PCT * va && t * 100 >= COLLUDE_SHARE_PCT * vb {
                let e = json!({ "pair": [a.seat, b.seat], "outvoted_together": t, "contra_votes": [va, vb] });
                for s in [&a.seat, &b.seat] { hit.entry(s.as_str()).or_default().push(e.clone()); }
                let _ = chain.store.state_delete(&tk);
            }
        }
    }
    for (s, pairs) in hit {
        flag(chain, s, "collusion_pattern", json!({ "pairs": pairs, "last_claim": ck }), epoch);
        let _ = chain.store.state_delete(&format!("v2cv:{}", sk(s)));
    }
}

// ── fresh start ──────────────────────────────────────────────────────────────────

/// Once, at the first release at or after the epoch: every owner's trust to 0, recorded
/// under utrust_reset_v2:<owner>. Earlier reset records stay as they are.
pub fn apply_reset(chain: &Chain, epoch: u64) {
    if !active(epoch) || chain.store.state_get("utrust_reset_v2_done").is_some() { return; }
    let mut n = 0u64;
    for (k, v) in chain.store.state_scan_prefix("utrust:") {
        let o = k["utrust:".len()..].to_owned();
        let from: i64 = String::from_utf8(v).ok().and_then(|s| s.parse().ok()).unwrap_or(0);
        if from == 0 { continue; }
        set_json(chain, &format!("utrust_reset_v2:{o}"), &json!({ "from": from, "to": 0, "epoch": epoch,
            "reason": "trust v2 fresh start: nothing from before v2 counts against anyone" }));
        put(chain, &k, 0);
        let _ = chain.store.state_delete(&format!("utrust_rec:{o}"));
        n += 1;
    }
    set_json(chain, "utrust_reset_v2_done", &json!({ "epoch": epoch, "owners": n }));
}

/// GET view for an owner: strikes with evidence, blocked seats, record-only flags, coverage.
pub fn view(chain: &Chain, owner: &str, epoch: u64) -> Value {
    let pre = format!("v2strike_o:{owner}:");
    let strikes: Vec<Value> = chain.store.state_scan_prefix(&pre).into_iter()
        .filter_map(|(k, _)| get_json(chain, &format!("v2strike:{}", &k[pre.len()..]))).collect();
    let seats: BTreeSet<&str> = strikes.iter().filter_map(|s| s["seat"].as_str()).collect();
    let blocked: Vec<&str> = seats.into_iter().filter(|s| blocked(chain, s, epoch)).collect();
    json!({ "from_epoch": v2_epoch(), "active": active(epoch), "strike_kinds": STRIKE_KINDS, "strikes": strikes,
        "blocked_seats": blocked, "flags": flags_of(chain, owner), "coverage_credit": read_u64(chain, &format!("v2cov:{owner}")),
        "reset": get_json(chain, &format!("utrust_reset_v2:{owner}")),
        "strikes_to_block": STRIKES_TO_BLOCK, "strike_window_epochs": STRIKE_WINDOW_EPOCHS })
}

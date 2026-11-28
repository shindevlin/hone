//! Trust v2 (Josh, 27 Nov 2026): punish bad behaviour that can be shown, never numbers.
//!
//! Principles: owning many devices is never punished; repeats from one place are not extra
//! information, so they do not pay extra; trust moves only on proven misconduct; nothing from
//! before `TRUST_V2_FROM_EPOCH` counts against anyone. Everything here reads only signed
//! on-chain data (state written at apply, in commit order), so every node computes the same
//! answer. No IP address ever enters this module.
//!
//! 1. **Witnesses.** A witness is a group of reports that cannot be independent. Two reports
//!    are linked when they share an owner, or the same cell in the same 15-minute window, or
//!    Wi-Fi fingerprint tokens (any window): at least `FP_MIN_SHARED` (2) shared `wifi.fp:*` tokens, or
//!    all of them when one report carries fewer than 2. Links are transitive (union-find).
//!    Verdicts count witnesses, not owners: a claim is voided only when it has at least
//!    `MIN_INDEPENDENT_WITNESSES` (3) witnesses, 2+ contradicting, outnumbering the
//!    corroborating ones. A witness holding both a corroboration and a contradiction says
//!    nothing and counts for neither. Pay: a report linked to the current estimate's reporter
//!    earns "coverage credit" (`v2cov:<owner>`, a counter), never a claim, never evidence.
//! 2. **Strikes** on a seat (device key) for proven misconduct only: signature reuse across
//!    payloads, copied reports, physically impossible reports, GPS against own Wi-Fi
//!    fingerprint, collusion. The strike's evidence is stored with it. 3 active strikes in
//!    `STRIKE_WINDOW_EPOCHS` (30 days) block the seat (never the owner's other seats). The
//!    struck report pays nothing. Strikes expire; an appeal can remove one, the record stays.
//! 3. **Calibration.** Independent witnesses on different phone models disagree by a fixed
//!    offset; offsets are learned per (metric, model) in milli-units with integer arithmetic
//!    and applied before comparing. The model is the `dev.model:<token>` context metric.
//! 4. **Fresh start.** At the first release at or after the epoch, every owner's trust is set
//!    to 0 and recorded under `utrust_reset:<owner>`. Strikes count only from the epoch.
use crate::chain::Chain;
use crate::usefulness::{self as u, claim_key, get_json, read_u64, set_json};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};

/// PLACEHOLDER: Ash sets the activation epoch at review (>= 48 h after deploy). Until then
/// nothing here is active and the trust-fix rules run unchanged.
pub const TRUST_V2_FROM_EPOCH: u64 = u64::MAX;
pub fn v2_epoch() -> u64 { if cfg!(test) { 400_000 } else { TRUST_V2_FROM_EPOCH } }
pub fn active(epoch: u64) -> bool { epoch >= v2_epoch() }

pub const MIN_INDEPENDENT_WITNESSES: usize = 3;
pub const FP_MIN_SHARED: usize = 2;
pub const STRIKES_TO_BLOCK: usize = 3;
pub const STRIKE_WINDOW_EPOCHS: u64 = 30 * 2_880;
/// A copied report must match on at least this many metrics, all equal (beyond chance).
pub const COPY_MIN_METRICS: usize = 6;
/// Collusion: this many claims where the same two witnesses were outvoted together, and
/// together in 90 % or more of everything either voted on.
pub const COLLUDE_MIN_CLAIMS: u64 = 8;
/// A Wi-Fi token is "known" at a place once this many distinct owners have reported it there.
pub const FP_KNOWN_OWNERS: u64 = 2;
/// GPS spoof: at least this many known tokens, none known within `SPOOF_RINGS` res-7 rings.
pub const FP_SPOOF_MIN_TOKENS: usize = 2;
pub const SPOOF_RINGS: i32 = 2;
/// Calibration step 1/4 of the residual; offsets are capped (milli-units).
const CAL_CAP_MILLI: i64 = 200_000;
/// A residual larger than this many bands is a real disagreement, not a model offset.
const CAL_MAX_BANDS: i64 = 3;

/// What a report says about where and who it is, for witness linking.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rep {
    pub seat: String,
    pub owner: String,
    pub cell: String,
    pub window: u64,
    pub fp: BTreeSet<String>,
    pub model: String,
}

impl Rep {
    fn bare(owner: &str) -> Rep {
        Rep { seat: owner.to_owned(), owner: owner.to_owned(), cell: String::new(), window: 0, fp: BTreeSet::new(), model: String::new() }
    }
    pub fn to_json(&self) -> Value {
        json!({ "seat": self.seat, "owner": self.owner, "cell": self.cell, "window": self.window, "fp": self.fp, "model": self.model })
    }
    pub fn from_json(v: &Value) -> Option<Rep> {
        Some(Rep { seat: v["seat"].as_str()?.to_owned(), owner: v["owner"].as_str()?.to_owned(),
            cell: v["cell"].as_str().unwrap_or("").to_owned(), window: v["window"].as_u64().unwrap_or(0),
            fp: v["fp"].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect()).unwrap_or_default(),
            model: v["model"].as_str().unwrap_or("").to_owned() })
    }
}

/// Can these two reports be independent? False when linked into one witness.
pub fn linked(a: &Rep, b: &Rep) -> bool {
    if a.owner == b.owner { return true; }
    if !a.cell.is_empty() && a.cell == b.cell && a.window == b.window { return true; }
    if a.fp.is_empty() || b.fp.is_empty() { return false; }
    let need = FP_MIN_SHARED.min(a.fp.len()).min(b.fp.len());
    a.fp.intersection(&b.fp).count() >= need
}

/// Union-find label per report (the lowest index of its witness).
fn clusters(reps: &[Rep]) -> Vec<usize> {
    fn find(p: &mut [usize], mut x: usize) -> usize { while p[x] != x { p[x] = p[p[x]]; x = p[x]; } x }
    let mut p: Vec<usize> = (0..reps.len()).collect();
    for i in 0..reps.len() {
        for j in i + 1..reps.len() {
            if linked(&reps[i], &reps[j]) {
                let (a, b) = (find(&mut p, i), find(&mut p, j));
                if a != b { p[a.max(b)] = a.min(b); }
            }
        }
    }
    (0..reps.len()).map(|i| find(&mut p, i)).collect()
}

/// The device identity strikes attach to: a device seat is its own key; a posting-key
/// sensor is its owner plus sensor id.
pub fn seat_id(raw_owner: &str, sensor_id: &str) -> String {
    if hone_types::parse_device_clock_id(raw_owner).is_some() { raw_owner.to_owned() } else { format!("{raw_owner}#{sensor_id}") }
}
fn h(s: &str) -> String { hex::encode(Sha256::digest(s.as_bytes())) }
fn sk(seat: &str) -> String { h(seat)[..24].to_owned() }
fn get_i64(chain: &Chain, k: &str) -> i64 {
    chain.store.state_get(k).and_then(|b| String::from_utf8(b).ok()).and_then(|s| s.parse().ok()).unwrap_or(0)
}
fn put<T: ToString>(chain: &Chain, k: &str, v: T) { let _ = chain.store.state_set(k, v.to_string().as_bytes()); }

thread_local! { static CUR: RefCell<Option<Rep>> = const { RefCell::new(None) }; }
/// The report being scored right now (set by `begin`, cleared by `end`).
pub fn current() -> Option<Rep> { CUR.with(|c| c.borrow().clone()) }
pub fn end() { CUR.with(|c| *c.borrow_mut() = None); }

/// Record a vote on a pending claim together with who voted (for witness clustering).
pub fn push_ev(c: &mut Value, kind: &str, by: &str) {
    let Some(r) = current().filter(|r| r.owner == by) else { return };
    let mut ev: Vec<Value> = c["ev"].as_array().cloned().unwrap_or_default();
    ev.push(json!({ "k": kind, "rep": r.to_json() }));
    c["ev"] = json!(ev);
}

// ── physical plausibility ────────────────────────────────────────────────────────

fn physical_ok(m: &str, v: i64) -> bool {
    if m.starts_with("wifi.fp:") { return (-127..=0).contains(&v); }
    if m.ends_with("rssi_p50") || m.ends_with("rssi_max") || m.ends_with("_dbm") { return (-150..=0).contains(&v); }
    if m.ends_with("snr_p50") { return (-40..=60).contains(&v); }
    if m.ends_with("count") || m.contains("crowd") || m.contains("devices") || m.contains("packets") { return (0..=1_000_000).contains(&v); }
    (-1_000_000..=10_000_000).contains(&v)
}

fn h3c(cell: &str) -> Option<h3o::CellIndex> { u64::from_str_radix(cell, 16).ok().and_then(|v| h3o::CellIndex::try_from(v).ok()) }
/// The res-7 ancestor (or the cell itself when coarser).
fn place7(cell: &str) -> Option<h3o::CellIndex> {
    let c = h3c(cell)?;
    if u8::from(c.resolution()) <= 7 { Some(c) } else { c.parent(h3o::Resolution::Seven) }
}

/// Lower bound (metres) of the distance between two cells, from integer H3 grid distance at
/// res 7 (centre spacing about 2.4 km). If the grid has no path (far apart) the distance is
/// taken as great circle, and callers only act on it with a 2x margin.
fn min_distance_m(a: &str, b: &str) -> (u64, bool) {
    let (Some(pa), Some(pb)) = (place7(a), place7(b)) else { return (0, true) };
    match pa.grid_distance(pb) {
        Ok(d) => (((d - 1).max(0) as u64) * 2_400, true),
        Err(_) => {
            let (x, y) = (h3o::LatLng::from(pa), h3o::LatLng::from(pb));
            let (la1, la2) = (x.lat_radians(), y.lat_radians());
            let (dla, dlo) = (la2 - la1, y.lng_radians() - x.lng_radians());
            let s = (dla / 2.0).sin().powi(2) + la1.cos() * la2.cos() * (dlo / 2.0).sin().powi(2);
            ((6_371_000.0 * 2.0 * s.sqrt().asin()) as u64, false)
        }
    }
}

// ── strikes ──────────────────────────────────────────────────────────────────────

/// Record a strike with its evidence. One strike per report, however many kinds it hit.
pub fn strike(chain: &Chain, seat: &str, owner: &str, kinds: &[&str], evidence: Value, epoch: u64) {
    let nk = format!("v2sn:{}", sk(seat));
    let n = read_u64(chain, &nk);
    put(chain, &nk, n + 1);
    let id = format!("{epoch:016x}:{n}");
    set_json(chain, &format!("v2strike:{}:{id}", sk(seat)),
        &json!({ "id": id, "seat": seat, "owner": owner, "kinds": kinds, "evidence": evidence, "epoch": epoch, "status": "active" }));
}

pub fn strikes_of(chain: &Chain, seat: &str) -> Vec<Value> {
    chain.store.state_scan_prefix(&format!("v2strike:{}:", sk(seat))).into_iter()
        .filter_map(|(_, v)| serde_json::from_slice(&v).ok()).collect()
}

/// Strikes that count now: not removed on appeal, not expired.
pub fn active_strikes(chain: &Chain, seat: &str, epoch: u64) -> usize {
    strikes_of(chain, seat).iter().filter(|s| {
        let e = s["epoch"].as_u64().unwrap_or(0);
        s["status"] != "removed" && e <= epoch && e + STRIKE_WINDOW_EPOCHS > epoch
    }).count()
}
pub fn blocked(chain: &Chain, seat: &str, epoch: u64) -> bool { active_strikes(chain, seat, epoch) >= STRIKES_TO_BLOCK }

/// Appeal entry (SensorStrikeAppeal). `open` by the seat's owner; `remove` / `reject` by a
/// founder account. A strike stays counted while appealed; a removed strike keeps its record.
pub fn apply_appeal(chain: &Chain, seat: &str, strike_id: &str, action: &str, reason: &str, signer: &str, epoch: u64) -> anyhow::Result<()> {
    if !active(epoch) { anyhow::bail!("trust v2 is not active before epoch {}", v2_epoch()); }
    if reason.len() > 500 { anyhow::bail!("appeal reason too long"); }
    let key = format!("v2strike:{}:{strike_id}", sk(seat));
    let Some(mut s) = get_json(chain, &key) else { anyhow::bail!("no such strike") };
    if s["seat"].as_str() != Some(seat) { anyhow::bail!("no such strike"); }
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
            s["status"] = json!(if action == "remove" { "removed" } else { "active" });
            s["appeal"]["ruling"] = json!({ "action": action, "by": signer, "epoch": epoch, "note": reason });
        }
        _ => anyhow::bail!("action must be open, remove or reject"),
    }
    set_json(chain, &key, &s);
    Ok(())
}

// ── signature evidence (called from tx.rs once the signature has verified) ──────────

/// A valid signature never verifies two different signed messages. If one does, the signed
/// message was malleable or the verifier is compromised: the seat is struck at its next
/// report. The same message again (a relay replaying it at another epoch, which the signature
/// does not cover) is not the seat's fault and strikes nobody. Forged signatures never reach
/// the chain (rejected at the door) so they cannot be struck deterministically.
pub fn note_signature(chain: &Chain, entry: &hone_types::LedgerEntry, sig_hex: Option<&str>) {
    let hone_types::LedgerEntry::SensorSummary { sensor_id, owner, window, epoch, .. } = entry else { return };
    if !active(*epoch) { return; }
    let Some(sig) = sig_hex.filter(|s| !s.is_empty()) else { return };
    let Ok(msg) = crate::tx::canonical_signing_message(entry, &chain.chain_id) else { return };
    let (ds, dm) = (h(sig), h(&msg));
    let k = format!("v2sig:{ds}");
    match chain.store.state_get(&k).and_then(|b| String::from_utf8(b).ok()) {
        None => put(chain, &k, dm),
        Some(prev) if prev != dm => set_json(chain, &format!("v2taint:{}:{window}", sk(&seat_id(owner, sensor_id))),
            &json!({ "sig": ds, "first_msg": prev, "second_msg": dm })),
        _ => {}
    }
}

// ── scoring a report ─────────────────────────────────────────────────────────────

pub enum Begin { Struck, Ok(Rep) }

fn model_of(metrics: &BTreeMap<String, i64>) -> String {
    metrics.keys().find_map(|k| k.strip_prefix("dev.model:")).unwrap_or("").to_owned()
}

/// Run the misconduct checks for one report. A struck or blocked seat pays nothing. A clean
/// report updates the witness / fingerprint / copy / speed indexes and becomes the current
/// report for evidence.
pub fn begin(chain: &Chain, sensor_id: &str, raw_owner: &str, owner: &str, cell: &str, window: u64,
             metrics: &BTreeMap<String, i64>, epoch: u64) -> Begin {
    let seat = seat_id(raw_owner, sensor_id);
    if blocked(chain, &seat, epoch) { return Begin::Struck; }
    let fp: BTreeSet<String> = metrics.keys().filter(|k| k.starts_with("wifi.fp:")).cloned().collect();
    let rep = Rep { seat: seat.clone(), owner: owner.to_owned(), cell: cell.to_owned(), window, fp: fp.clone(), model: model_of(metrics) };
    let mut kinds: Vec<&str> = Vec::new();
    let mut ev = serde_json::Map::new();
    let (p7, here) = (place7(cell), cell);

    // 1. a signature that verified two different signed messages
    let tk = format!("v2taint:{}:{window}", sk(&seat));
    if let Some(t) = get_json(chain, &tk) { kinds.push("signature_reuse"); ev.insert("signature_reuse".into(), t); let _ = chain.store.state_delete(&tk); }
    // 3. physically impossible: outside sensor range, or too fast between cells
    let bad: Vec<String> = metrics.iter().filter(|(m, v)| !physical_ok(m, **v)).map(|(m, v)| format!("{m}={v}")).collect();
    if !bad.is_empty() { kinds.push("impossible"); ev.insert("out_of_range".into(), json!(bad)); }
    let lk = format!("v2last:{}", sk(&seat));
    if let Some(last) = get_json(chain, &lk) {
        let (lc, lw) = (last["cell"].as_str().unwrap_or(""), last["window"].as_u64().unwrap_or(0));
        if lc != here && window != lw {
            let dt = (window.abs_diff(lw) * 900).max(900);
            let (d, grid) = min_distance_m(lc, here);
            let limit = hone_types::SENSOR_GNSS_MAX_SPEED_M_S as u64 * dt * if grid { 1 } else { 2 };
            if d > limit {
                if !kinds.contains(&"impossible") { kinds.push("impossible"); }
                ev.insert("speed".into(), json!({ "from": lc, "to": here, "from_window": lw, "window": window, "min_distance_m": d, "max_m": limit }));
            }
        }
    }
    // 4. GPS where the report's own Wi-Fi fingerprint says it is not
    if let (Some(p7), true) = (p7, fp.len() >= FP_SPOOF_MIN_TOKENS) {
        let mut known = 0usize;
        let mut near = false;
        for t in &fp {
            let pre = format!("v2fpn:{t}:");
            let mut seen = false;
            for (k, v) in chain.store.state_scan_prefix(&pre) {
                let n: u64 = String::from_utf8(v).ok().and_then(|s| s.parse().ok()).unwrap_or(0);
                if n < FP_KNOWN_OWNERS { continue; }
                seen = true;
                let Some(kp) = h3c(&k[pre.len()..]) else { continue };
                if p7.grid_distance(kp).map(|d| d <= SPOOF_RINGS).unwrap_or(false) { near = true; }
            }
            if seen { known += 1; }
        }
        if known >= FP_SPOOF_MIN_TOKENS && !near {
            kinds.push("gps_spoof");
            ev.insert("gps_spoof".into(), json!({ "cell": cell, "known_tokens": known }));
        }
    }
    // 2. a copy of another seat's report: same values on many metrics, a different witness
    let vec_digest = if metrics.len() >= COPY_MIN_METRICS {
        Some(h(&metrics.iter().map(|(m, v)| format!("{m}={v};")).collect::<String>()))
    } else { None };
    if let Some(d) = &vec_digest {
        if let Some(prev) = get_json(chain, &format!("v2vec:{d}")).and_then(|p| Rep::from_json(&p)) {
            if prev.seat != seat && !linked(&prev, &rep) {
                kinds.push("copy");
                ev.insert("copy".into(), json!({ "digest": d, "original_seat": prev.seat, "metrics": metrics.len() }));
            }
        }
    }

    if !kinds.is_empty() {
        ev.insert("report".into(), json!({ "cell": cell, "window": window, "sensor_id": sensor_id }));
        strike(chain, &seat, owner, &kinds, Value::Object(ev), epoch);
        return Begin::Struck;
    }
    // clean: remember it
    if get_json(chain, &lk).map(|l| l["window"].as_u64().unwrap_or(0) <= window).unwrap_or(true) {
        set_json(chain, &lk, &json!({ "cell": cell, "window": window }));
    }
    if let Some(p7) = p7 {
        let pc = format!("{:x}", u64::from(p7));
        for t in &fp {
            let ok = format!("v2fpo:{t}:{pc}:{owner}");
            if chain.store.state_get(&ok).is_none() {
                put(chain, &ok, 1);
                let nk = format!("v2fpn:{t}:{pc}");
                put(chain, &nk, read_u64(chain, &nk) + 1);
            }
        }
    }
    if let Some(d) = vec_digest {
        let vk = format!("v2vec:{d}");
        if chain.store.state_get(&vk).is_none() { set_json(chain, &vk, &rep.to_json()); }
    }
    CUR.with(|c| *c.borrow_mut() = Some(rep.clone()));
    Begin::Ok(rep)
}

// ── calibration ──────────────────────────────────────────────────────────────────

fn cal_key(m: &str, model: &str) -> String { format!("v2cal:{m}:{model}") }

/// Are `v` (a report on `vm` hardware) and `ev` (on `em`) the same value within `band`, after
/// correcting each by its learned model offset? With `learn`, independent observations that
/// are close enough to be one reality nudge the two models' offsets together by a quarter of
/// the residual (integer milli-units, deterministic).
pub fn same_value(chain: &Chain, m: &str, v: i64, vm: &str, ev: i64, em: &str, band: i64, learn: bool) -> bool {
    let (ov, oe) = if vm.is_empty() || em.is_empty() || vm == em { (0, 0) }
        else { (get_i64(chain, &cal_key(m, vm)), get_i64(chain, &cal_key(m, em))) };
    let r = (v * 1000 - ov) - (ev * 1000 - oe);
    if learn && !vm.is_empty() && !em.is_empty() && vm != em && r.abs() <= CAL_MAX_BANDS * band.max(1) * 1000 {
        let step = r / 8; // each model takes half of a quarter
        for (model, old, d) in [(vm, ov, step), (em, oe, -step)] {
            put(chain, &cal_key(m, model), (old + d).clamp(-CAL_CAP_MILLI, CAL_CAP_MILLI));
        }
    }
    r.abs() <= band * 1000
}

// ── verdict ──────────────────────────────────────────────────────────────────────

fn votes(c: &Value, kind: &str) -> Vec<Rep> {
    let evs: Vec<Rep> = c["ev"].as_array().map(|a| a.iter().filter(|e| e["k"] == kind).filter_map(|e| Rep::from_json(&e["rep"])).collect()).unwrap_or_default();
    let mut owners: Vec<String> = c[kind].as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect()).unwrap_or_default();
    owners.sort();
    owners.into_iter().map(|o| evs.iter().find(|r| r.owner == o).cloned().unwrap_or_else(|| Rep::bare(&o))).collect()
}

/// The single verdict of a pending claim at its due epoch, by independent witnesses. Trust
/// only ever goes up here (+1 per corroborating witness); a void costs the owner no trust.
pub fn decide(chain: &Chain, c: &Value, cell: &str, m: &str, w: u64, epoch: u64) {
    let owner = c["owner"].as_str().unwrap_or("").to_owned();
    let claimant = Rep::from_json(&c["crep"]).unwrap_or_else(|| Rep::bare(&owner));
    let (corr, contra) = (votes(c, "corr"), votes(c, "contra"));
    let mut reps = vec![claimant];
    reps.extend(corr.iter().cloned());
    reps.extend(contra.iter().cloned());
    let lab = clusters(&reps);
    let ncorr = corr.len();
    // witness -> (corroborators, contradictors), the claimant's own witness excluded
    let mut wit: BTreeMap<usize, (Vec<usize>, Vec<usize>)> = BTreeMap::new();
    for i in 1..reps.len() {
        if lab[i] == lab[0] { continue; }
        let e = wit.entry(lab[i]).or_default();
        if i <= ncorr { e.0.push(i) } else { e.1.push(i) }
    }
    let corr_w: Vec<&Vec<usize>> = wit.values().filter(|(a, b)| !a.is_empty() && b.is_empty()).map(|(a, _)| a).collect();
    let contra_w: Vec<&Vec<usize>> = wit.values().filter(|(a, b)| a.is_empty() && !b.is_empty()).map(|(_, b)| b).collect();
    let enough = 1 + corr_w.len() + contra_w.len() >= MIN_INDEPENDENT_WITNESSES;
    let proven = !enough || contra_w.len() < 2 || corr_w.len() >= contra_w.len();
    if proven && !corr_w.is_empty() { u::add_trust(chain, &owner, corr_w.len() as i64); }
    if proven && !contra_w.is_empty() {
        let ck = claim_key(cell, m, w);
        if let Some(mut cj) = get_json(chain, &ck) { cj["disputed"] = json!(true); set_json(chain, &ck, &cj); }
    }
    u::settle(chain, cell, m, w, proven, epoch);
    if proven { for g in &corr_w { u::credit(chain, &reps[g[0]].owner, u::VERIFY_POINTS, epoch); } }
    // collusion bookkeeping: everyone who voted took part; witnesses outvoted together are paired
    let voters: BTreeSet<&str> = reps.iter().map(|r| r.owner.as_str()).collect();
    for o in &voters { let k = format!("v2part:{o}"); put(chain, &k, read_u64(chain, &k) + 1); }
    if proven && enough && contra_w.len() >= 2 {
        let outvoted: Vec<&Rep> = contra_w.iter().take(8).map(|g| &reps[g[0]]).collect();
        for (i, a) in outvoted.iter().enumerate() {
            for b in &outvoted[i + 1..] {
                let (x, y) = if a.owner <= b.owner { (a, b) } else { (b, a) };
                let tk = format!("v2tog:{}:{}", x.owner, y.owner);
                let t = read_u64(chain, &tk) + 1;
                put(chain, &tk, t);
                let (px, py) = (read_u64(chain, &format!("v2part:{}", x.owner)), read_u64(chain, &format!("v2part:{}", y.owner)));
                if t >= COLLUDE_MIN_CLAIMS && t * 10 >= px * 9 && t * 10 >= py * 9 {
                    let ev = json!({ "pair": [x.owner, y.owner], "outvoted_together": t, "votes": [px, py], "last_claim": claim_key(cell, m, w) });
                    for r in [x, y] { strike(chain, &r.seat, &r.owner, &["collusion"], ev.clone(), epoch); }
                    for k in [tk.clone(), format!("v2part:{}", x.owner), format!("v2part:{}", y.owner)] { let _ = chain.store.state_delete(&k); }
                }
            }
        }
    }
}

// ── fresh start ──────────────────────────────────────────────────────────────────

/// Once, at the first release at or after the epoch: every owner's trust to 0, recorded.
pub fn apply_reset(chain: &Chain, epoch: u64) {
    if !active(epoch) || chain.store.state_get("v2_reset_done").is_some() { return; }
    for (k, v) in chain.store.state_scan_prefix("utrust:") {
        let owner = k["utrust:".len()..].to_owned();
        let from: i64 = String::from_utf8(v).ok().and_then(|s| s.parse().ok()).unwrap_or(0);
        if from == 0 { continue; }
        let rk = format!("utrust_reset:{owner}");
        let mut rec = json!({ "from": from, "to": 0, "epoch": epoch, "reason": "trust v2: fresh start, nothing from before v2 counts against anyone" });
        if let Some(prev) = get_json(chain, &rk) { rec["previous"] = prev; }
        set_json(chain, &rk, &rec);
        put(chain, &k, 0);
        let _ = chain.store.state_delete(&format!("utrust_rec:{owner}"));
    }
    put(chain, "v2_reset_done", epoch);
}

/// GET view: strikes (with evidence), block state, coverage credit, v2 gate.
pub fn view(chain: &Chain, owner: &str, epoch: u64) -> Value {
    let pre = "v2strike:";
    let strikes: Vec<Value> = chain.store.state_scan_prefix(pre).into_iter()
        .filter_map(|(_, v)| serde_json::from_slice::<Value>(&v).ok())
        .filter(|s| s["owner"].as_str() == Some(owner)).collect();
    let seats: BTreeSet<&str> = strikes.iter().filter_map(|s| s["seat"].as_str()).collect();
    let blocked: Vec<&str> = seats.into_iter().filter(|s| blocked(chain, s, epoch)).collect();
    json!({ "trust_v2_from_epoch": v2_epoch(), "active": active(epoch), "strikes": strikes, "blocked_seats": blocked,
        "coverage_credit": read_u64(chain, &format!("v2cov:{owner}")) })
}

/// Coverage credit: a repeat from the same witness, recorded, paid nothing.
pub fn coverage_credit(chain: &Chain, owner: &str) {
    let k = format!("v2cov:{owner}");
    put(chain, &k, read_u64(chain, &k) + 1);
}

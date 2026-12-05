//! Trust v2 tests. The test gate is epoch 400,000 (`v2_epoch()` under cfg(test)); the
//! trust fix (370,000) and the reset of all trust (380,000) are already active below it.
use crate::chain::Chain;
use crate::trust_v2::*;
use crate::usefulness::{self as u, score, trust, Verdict, DECIDE_BY_EPOCHS, NOVEL_POINTS};
use std::collections::BTreeMap;

pub const V2: u64 = 400_000;
pub const C: &str = "896d75d960bffff";
pub const PM: &str = "air.pm25"; // band 20 % (10 at 50), no hardware band

pub fn chain() -> (Chain, tempfile::TempDir) {
    let d = tempfile::tempdir().unwrap();
    (Chain::new(crate::store::Store::open(d.path()).unwrap(), "n".into(), "hone-test".into()), d)
}
pub fn m(pairs: &[(&str, i64)]) -> BTreeMap<String, i64> { pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect() }
/// Device seat `n` of `owner`.
pub fn st(owner: &str, n: u64) -> String { format!("{owner}@{n:064x}") }
/// The window of fresh data at `epoch`.
pub fn win(epoch: u64) -> u64 { u::unix_at(epoch) / 900 }
pub fn claim(c: &Chain, cell: &str, w: u64, metric: &str) -> serde_json::Value {
    u::get_json(c, &u::claim_key(cell, metric, w)).unwrap()
}
pub fn status(c: &Chain, cell: &str, w: u64, metric: &str) -> String { claim(c, cell, w, metric)["status"].as_str().unwrap().to_owned() }
pub fn verdict(v: &[(String, Verdict)], metric: &str) -> Verdict { v.iter().find(|(k, _)| k == metric).unwrap().1.clone() }
pub fn cell_at(lat: f64, lng: f64) -> String {
    format!("{:x}", u64::from(h3o::LatLng::new(lat, lng).unwrap().to_cell(h3o::Resolution::Nine)))
}
pub fn sydney() -> String { cell_at(-33.86, 151.21) }
/// `n` res-9 cells near C, pairwise at least 3 rings apart (no ring-1 corroboration).
pub fn spread(n: usize) -> Vec<String> {
    let c = h3o::CellIndex::try_from(u64::from_str_radix(C, 16).unwrap()).unwrap();
    let mut disk: Vec<h3o::CellIndex> = c.grid_disk::<Vec<_>>(40);
    disk.sort();
    let mut out: Vec<h3o::CellIndex> = vec![];
    for x in disk {
        if out.iter().all(|y| x.grid_distance(*y).map(|d| d >= 3).unwrap_or(true)) { out.push(x); }
        if out.len() == n { break; }
    }
    assert_eq!(out.len(), n);
    out.into_iter().map(|x| format!("{:x}", u64::from(x))).collect()
}
pub fn nstrikes(c: &Chain, seat: &str) -> usize { strikes_of(c, seat).len() }
/// Kinds of the record-only flags of an owner (misconduct flags list their kinds).
pub fn flag_kinds(c: &Chain, owner: &str) -> Vec<String> {
    flags_of(c, owner).iter().flat_map(|f| {
        let k = f["kind"].as_str().unwrap().to_owned();
        if k == "misconduct" { f["evidence"]["kinds"].as_array().unwrap().iter().map(|x| x.as_str().unwrap().to_owned()).collect() } else { vec![k] }
    }).collect()
}
/// A report with enough distinct non-zero values to be copy-checked.
pub fn rich() -> BTreeMap<String, i64> {
    m(&[("wifi.rssi_p50", -61), ("wifi.rssi_max", -42), ("wifi.ap_count", 17), ("ble.crowd", 23),
        ("air.pm25", 7), ("lora.count", 3), ("subghz.433", 2), ("ble.rssi_p50", -77)])
}
fn rep(o: &str, w: u64, fp: &[&str]) -> Rep {
    Rep { seat: o.into(), owner: o.into(), cell: C.into(), window: w, home: String::new(),
          fp: fp.iter().map(|s| s.to_string()).collect(), model: String::new() }
}

/// The full pre-v2 state comparison against e578fe02 is `trust_golden.rs`.
#[test]
fn the_gate_is_a_placeholder_and_strike_kinds_are_fixed() {
    assert!(!active(V2 - 1) && active(V2));
    assert_eq!(TRUST_V2_FROM_EPOCH, u64::MAX, "the real constant is a placeholder");
    assert_eq!(STRIKE_KINDS, &["copy", "impossible_travel"], "only provable kinds strike");
    assert!(u::scored_metric_at("dev.model:pixel7", V2 - 1) && !u::scored_metric_at("dev.model:pixel7", V2));
}

/// Revision 3, item 3: a summary applied before v2 (no `v2once` key) re-dated after
/// activation is a no-op before any v2 check, so it can never produce a flag.
#[test]
fn a_pre_v2_summary_redated_after_activation_is_a_no_op() {
    let (c, _d) = chain();
    let cells = spread(2);
    let w = win(V2 - 10);
    score(&c, "a", &st("ann", 1), &cells[0], w, &rich(), V2 - 10);
    score(&c, "h", &st("honest", 1), &cells[1], w, &rich(), V2 - 5);
    let (v, p) = score(&c, "h", &st("honest", 1), &cells[1], w, &rich(), V2 + 40);
    assert!(v.iter().all(|(_, x)| *x == Verdict::Duplicate) && p == 0);
    assert!(flags_of(&c, "honest").is_empty(), "no copy flag from old data");
    assert!(c.store.state_scan_prefix("v2").is_empty(), "no v2 state at all");
    // A genuinely new v2 report of the same sensor still goes through the checks.
    let (v, _) = score(&c, "h", &st("honest", 1), &cells[1], w + 1, &m(&[(PM, 300)]), V2 + 41);
    assert_eq!(verdict(&v, PM), Verdict::Novel);
}

#[test]
fn a_thousand_devices_of_one_owner_are_one_witness_one_claim_no_penalty() {
    let (c, _d) = chain();
    let w = win(V2);
    let mut paid = 0;
    for i in 0..1000u64 {
        let (v, p) = score(&c, &format!("dev{i}"), &st("ann", i), C, w, &m(&[("wifi.ap_count", 20 + i as i64), ("ble.crowd", 10)]), V2);
        paid += p;
        if i > 0 { assert!(v.iter().all(|(_, x)| *x == Verdict::Duplicate)); }
    }
    assert_eq!(paid, 2 * NOVEL_POINTS, "one novel claim per metric");
    u::release_due(&c, V2 + DECIDE_BY_EPOCHS);
    assert_eq!(status(&c, C, w, "wifi.ap_count"), "proven");
    assert!(flags_of(&c, "ann").is_empty() && c.store.state_scan_prefix("v2strike:").is_empty());
    assert_eq!(trust(&c, "ann"), 0);
}

#[test]
fn a_thousand_owners_in_one_building_are_one_witness_no_penalty() {
    let (c, _d) = chain();
    let w = win(V2);
    let (_, p) = score(&c, "h", &st("ann", 0), C, w, &m(&[("wifi.ap_count", 20)]), V2);
    assert_eq!(p, NOVEL_POINTS);
    for i in 1..1000u64 {
        let (v, p) = score(&c, &format!("d{i}"), &st(&format!("o{i}"), i), C, w, &m(&[("wifi.ap_count", 20 + (i as i64 % 50))]), V2);
        assert_eq!((verdict(&v, "wifi.ap_count"), p), (Verdict::Repeat, 0), "coverage only, no pay");
    }
    assert_eq!(u::read_u64(&c, "v2cov:o7"), 1, "coverage credit");
    // 300 more owners in one building a window later, all contradicting: still one witness.
    for i in 0..300u64 {
        score(&c, &format!("e{i}"), &st(&format!("q{i}"), i), C, w + 1, &m(&[("wifi.ap_count", 500)]), V2);
    }
    u::release_due(&c, V2 + DECIDE_BY_EPOCHS);
    assert_eq!(status(&c, C, w, "wifi.ap_count"), "proven");
    assert_eq!(claim(&c, C, w, "wifi.ap_count")["witnesses"]["contra"], 1);
    assert!(c.store.state_scan_prefix("v2strike:").is_empty(), "nobody is struck");
    assert_eq!(trust(&c, "ann"), 0);
}

#[test]
fn three_accounts_on_one_fingerprint_cannot_void_an_honest_phone() {
    let (c, _d) = chain();
    let w = win(V2);
    score(&c, "h", &st("ann", 1), C, w, &m(&[(PM, 50)]), V2);
    let fp = [("wifi.fp:0a0a0a0a", -40), ("wifi.fp:0b0b0b0b", -50), ("wifi.fp:0c0c0c0c", -60)];
    for (i, o) in ["x", "y", "z"].iter().enumerate() {
        let mut r = m(&fp);
        r.insert(PM.into(), 200);
        let (v, _) = score(&c, o, o, C, w + 1 + (i as u64 % 2), &r, V2);
        assert_eq!(verdict(&v, PM), Verdict::Contradict);
    }
    // Control: two truly independent witnesses do void a claim, and it costs no trust.
    let c2 = &spread(2)[1];
    score(&c, "h", &st("ann", 1), c2, w + 3, &m(&[(PM, 50)]), V2 + 90);
    score(&c, "p", "p", c2, w + 4, &m(&[(PM, 200)]), V2 + 90);
    score(&c, "q", "q", c2, w + 5, &m(&[(PM, 200)]), V2 + 90);
    u::release_due(&c, V2 + 90 + DECIDE_BY_EPOCHS);
    assert_eq!(status(&c, C, w, PM), "proven");
    assert_eq!(claim(&c, C, w, PM)["witnesses"]["contra"], 1);
    assert_eq!(status(&c, c2, w + 3, PM), "void");
    assert_eq!(claim(&c, c2, w + 3, PM)["witnesses"]["contra"], 2);
    assert_eq!(trust(&c, "ann"), 0, "a void costs no trust");
}

#[test]
fn a_planted_report_cannot_merge_honest_corroborators_away() {
    let (c, _d) = chain();
    let (v1, v2, p) = (rep("v1", 101, &["wifi.fp:a1", "wifi.fp:a2"]), rep("v2", 102, &["wifi.fp:b1", "wifi.fp:b2"]),
                       rep("p", 103, &["wifi.fp:a1", "wifi.fp:a2", "wifi.fp:b1", "wifi.fp:b2"]));
    assert!(linked(&v1, &p) && linked(&v2, &p) && !linked(&v1, &v2));
    let (x, y) = (rep("x", 101, &[]), rep("y", 102, &[]));
    let mut cj = serde_json::json!({ "owner": "h", "points": NOVEL_POINTS, "epoch": V2, "status": "pending", "value": 50,
        "decide_by": V2 + DECIDE_BY_EPOCHS, "crep": rep("h", 100, &[]).to_json(),
        "corr": ["p", "v1", "v2"], "contra": ["x", "y"] });
    let cj = { cj["corr"] = serde_json::json!([]); cj["contra"] = serde_json::json!([]); cj };
    u::set_json(&c, &u::claim_key(C, PM, 100), &cj);
    for (k, r) in [("corr", &v1), ("corr", &v2), ("corr", &p), ("contra", &x), ("contra", &y)] { assert!(record_vote(&c, &u::claim_key(C, PM, 100), &cj, k, r)); }
    decide(&c, &cj, C, PM, 100, V2 + DECIDE_BY_EPOCHS);
    let after = claim(&c, C, 100, PM);
    assert_eq!((after["status"].as_str(), after["witnesses"]["corr"].as_u64()), (Some("proven"), Some(2)));
}

/// M2: two bridging sybils (each in the same cell and window as one honest contradictor,
/// sharing a fake fingerprint) used to merge the honest contradictors into one witness.
#[test]
fn bridging_sybils_cannot_merge_honest_contradictors() {
    let (c, _d) = chain();
    let w = win(V2);
    score(&c, "liar", "liar", C, w, &m(&[(PM, 50)]), V2);
    let fake = [("wifi.fp:dead0001", -40), ("wifi.fp:dead0002", -41)];
    score(&c, "h1", &st("h1", 1), C, w + 1, &m(&[(PM, 150)]), V2);
    score(&c, "h2", &st("h2", 1), C, w + 2, &m(&[(PM, 150)]), V2);
    for (o, dw) in [("b1", 1), ("b2", 2)] { let mut r = m(&fake); r.insert(PM.into(), 150); score(&c, o, o, C, w + dw, &r, V2); }
    u::release_due(&c, V2 + DECIDE_BY_EPOCHS);
    assert_eq!(status(&c, C, w, PM), "void", "the honest contradictors still count as two");
    assert_eq!(claim(&c, C, w, PM)["witnesses"]["contra"], 2);
}

/// M3: a claimant that copies honest phones' public fingerprint tokens used to turn their
/// contradictions into coverage repeats.
#[test]
fn a_claimant_copying_public_tokens_cannot_silence_voters() {
    let (c, _d) = chain();
    let w = win(V2);
    let elsewhere = &spread(2)[1];
    let ta = [("wifi.fp:a1a1a1a1", -50), ("wifi.fp:a2a2a2a2", -55)];
    let tb = [("wifi.fp:b1b1b1b1", -50), ("wifi.fp:b2b2b2b2", -55)];
    score(&c, "h1", &st("h1", 1), elsewhere, w - 3, &m(&ta), V2);
    score(&c, "h2", &st("h2", 1), elsewhere, w - 3, &m(&tb), V2);
    let mut lie = m(&ta); lie.extend(m(&tb)); lie.insert(PM.into(), 50);
    score(&c, "liar", "liar", C, w, &lie, V2);
    for (o, t, dw) in [("h1", &ta, 1u64), ("h2", &tb, 2)] {
        let mut r = m(t); r.insert(PM.into(), 150);
        let (v, _) = score(&c, o, &st(o, 1), C, w + dw, &r, V2);
        assert_eq!(verdict(&v, PM), Verdict::Contradict, "{o} still votes");
    }
    u::release_due(&c, V2 + DECIDE_BY_EPOCHS);
    assert_eq!(status(&c, C, w, PM), "void");
}

/// Revision 3, item 1: tokens reported before v2 were unclaimed at activation; an attacker
/// filing them first after activation must still not silence the phones that own them.
#[test]
fn filing_old_tokens_first_cannot_silence_their_phones() {
    let (c, _d) = chain();
    let w = win(V2);
    let elsewhere = &spread(2)[1];
    let ta = [("wifi.fp:a1a1a1a1", -50), ("wifi.fp:a2a2a2a2", -55)];
    let tb = [("wifi.fp:b1b1b1b1", -50), ("wifi.fp:b2b2b2b2", -55)];
    // The honest phones' tokens are on chain from before v2.
    score(&c, "h1", &st("h1", 1), elsewhere, w - 40, &m(&ta), V2 - 20);
    score(&c, "h2", &st("h2", 1), elsewhere, w - 40, &m(&tb), V2 - 20);
    // Right after activation the attacker files them, then claims with them.
    let mut all = m(&ta); all.extend(m(&tb));
    score(&c, "liar", "liar", elsewhere, w - 6, &all, V2);
    let mut lie = all.clone(); lie.insert(PM.into(), 50);
    score(&c, "liar", "liar", C, w, &lie, V2 + 1);
    for (o, t, dw) in [("h1", &ta, 1u64), ("h2", &tb, 2)] {
        let mut r = m(t); r.insert(PM.into(), 150);
        let (v, _) = score(&c, o, &st(o, 1), C, w + dw, &r, V2 + 2);
        assert_eq!(verdict(&v, PM), Verdict::Contradict, "{o} still votes");
    }
    u::release_due(&c, V2 + 1 + DECIDE_BY_EPOCHS);
    assert_eq!(status(&c, C, w, PM), "void");
    assert!(c.store.state_scan_prefix("v2fpfirst").is_empty());
}

/// Independent voters are all counted: nothing truncates them below MAX_CONSIDERED.
#[test]
fn voters_per_side_are_capped() {
    let (c, _d) = chain();
    let n = 70u64;
    let owners: Vec<String> = (0..n).map(|i| format!("x{i:03}")).collect();
    let mut cj = serde_json::json!({ "owner": "h", "points": NOVEL_POINTS, "epoch": V2, "status": "pending", "value": 50,
        "decide_by": V2 + DECIDE_BY_EPOCHS, "crep": rep("h", 100, &[]).to_json(), "corr": [], "contra": owners });
    cj["contra"] = serde_json::json!([]);
    u::set_json(&c, &u::claim_key(C, PM, 100), &cj);
    for (i, o) in owners.iter().enumerate() { record_vote(&c, &u::claim_key(C, PM, 100), &cj, "contra", &rep(o, 1_000 + i as u64, &[])); }
    decide(&c, &cj, C, PM, 100, V2 + DECIDE_BY_EPOCHS);
    assert_eq!(claim(&c, C, 100, PM)["witnesses"]["contra"].as_u64(), Some(70));
}

fn claim_with(c: &Chain, w0: u64, owner: &str, corr: &[Rep], contra: &[Rep]) {
    let cj = serde_json::json!({ "owner": owner, "points": NOVEL_POINTS, "epoch": V2, "status": "pending", "value": 50,
        "decide_by": V2 + DECIDE_BY_EPOCHS, "crep": rep(owner, w0, &[]).to_json() });
    u::set_json(c, &u::claim_key(C, PM, w0), &cj);
    let ck = u::claim_key(C, PM, w0);
    for r in corr { record_vote(c, &ck, &cj, "corr", r); }
    for r in contra { record_vote(c, &ck, &cj, "contra", r); }
    decide(c, &cj, C, PM, w0, V2 + DECIDE_BY_EPOCHS);
}

/// Revision 4, item 1: 64 cheap duplicates (one cell, one window) voting first used to fill
/// the cap and push honest voters out of the count, on either side.
#[test]
fn duplicates_voting_first_cannot_fill_the_cap() {
    let (c, _d) = chain();
    let sybils: Vec<Rep> = (0..64).map(|i| rep(&format!("s{i:02}"), 101, &[])).collect();
    let honest: Vec<Rep> = (0..3).map(|i| rep(&format!("h{i}"), 102 + i as u64, &[])).collect();
    // A false claim: the sybils contradict first (to hide the honest contradictors).
    let mut contra = sybils.clone(); contra.extend(honest.clone());
    claim_with(&c, 100, "liar", &[], &contra);
    let cl = claim(&c, C, 100, PM);
    assert_eq!((cl["status"].as_str(), cl["witnesses"]["contra"].as_u64()), (Some("void"), Some(4)));
    // An honest claim: the sybils corroborate first (to hide the honest corroborators), two
    // independent sybils contradict.
    let mut corr = sybils.clone(); corr.extend(honest.iter().map(|r| Rep { owner: format!("g{}", r.owner), seat: format!("g{}", r.owner), ..r.clone() }));
    let contra = vec![rep("x", 106, &[]), rep("y", 107, &[])];
    claim_with(&c, 200, "honest", &corr, &contra);
    let cl = claim(&c, C, 200, PM);
    assert_eq!((cl["status"].as_str(), cl["witnesses"]["corr"].as_u64()), (Some("proven"), Some(4)));
}

/// Revision 5: fingerprint-linked sybils contradicting first from C at w-2, w-1, w+1 and w+2
/// used to take the (place, window) slots of the honest contradictors there.
#[test]
fn planted_voters_cannot_take_honest_contradictors_slots() {
    let (c, _d) = chain();
    let fp = ["wifi.fp:5b5b5b5b", "wifi.fp:6c6c6c6c"];
    let mut contra: Vec<Rep> = [98u64, 99, 101, 102].iter().enumerate().map(|(i, w)| rep(&format!("s{i}"), *w, &fp)).collect();
    contra.extend([rep("h1", 101, &[]), rep("h2", 102, &[])]);
    claim_with(&c, 100, "liar", &[], &contra);
    let cl = claim(&c, C, 100, PM);
    assert_eq!(cl["status"].as_str(), Some("void"), "{cl}");
    assert!(cl["witnesses"]["contra"].as_u64().unwrap() >= 2);
}

/// Revision 5: sybils corroborating first from C's res-7 parent used to swallow the honest
/// corroborators inside it; two sybil contradictors then voided the honest claim.
#[test]
fn a_coarse_parent_cell_cannot_swallow_honest_corroborators() {
    let (c, _d) = chain();
    let parent = {
        let x = h3o::CellIndex::try_from(u64::from_str_radix(C, 16).unwrap()).unwrap();
        format!("{:x}", u64::from(x.parent(h3o::Resolution::Seven).unwrap()))
    };
    let fp = ["wifi.fp:7d7d7d7d", "wifi.fp:8e8e8e8e"];
    let mut corr: Vec<Rep> = [98u64, 99, 101, 102].iter().enumerate()
        .map(|(i, w)| Rep { cell: parent.clone(), ..rep(&format!("p{i}"), *w, &fp) }).collect();
    corr.extend([rep("g1", 101, &[]), rep("g2", 102, &[])]);
    let contra = vec![rep("x", 103, &[]), rep("y", 104, &[])];
    claim_with(&c, 100, "honest", &corr, &contra);
    let cl = claim(&c, C, 100, PM);
    assert_eq!(cl["status"].as_str(), Some("proven"), "{cl}");
}

/// The cost of full sides: MAX_CONSIDERED voters on each side, half a linked ring and half
/// scattered phones: the decision takes well under 1 s (release build).
#[test]
fn full_sides_of_voters_decide_quickly() {
    let (c, _d) = chain();
    let cells = spread(40);
    let ring = ["wifi.fp:9f9f9f9f", "wifi.fp:a0a0a0a0"];
    let mk = |p: &str, i: usize| if i % 2 == 0 { Rep { cell: cells[i % 40].clone(), ..rep(&format!("{p}r{i:04}"), 100 + (i as u64 % 5), &ring) } }
        else { Rep { cell: cells[(i * 7) % 40].clone(), ..rep(&format!("{p}o{i:04}"), 100 + (i as u64 % 13), &[]) } };
    let cj = serde_json::json!({ "owner": "h", "points": NOVEL_POINTS, "epoch": V2, "status": "pending", "value": 50,
        "decide_by": V2 + DECIDE_BY_EPOCHS, "crep": rep("h", 50, &[]).to_json() });
    let ck = u::claim_key(C, PM, 50);
    u::set_json(&c, &ck, &cj);
    for i in 0..MAX_CONSIDERED + 50 { record_vote(&c, &ck, &cj, "corr", &mk("c", i)); record_vote(&c, &ck, &cj, "contra", &mk("x", i)); }
    let t = std::time::Instant::now();
    decide(&c, &cj, C, PM, 50, V2 + DECIDE_BY_EPOCHS);
    let took = t.elapsed();
    eprintln!("decide over 2 x {MAX_CONSIDERED} voters took {took:?}");
    assert!(took < std::time::Duration::from_secs(1), "{took:?}");
    assert!(claim(&c, C, 50, PM)["witnesses"]["contra"].as_u64().unwrap() >= 2);
}

/// Revision 7: a vote is three small writes and never rewrites the claim.
#[test]
fn a_vote_is_one_small_record() {
    let (c, _d) = chain();
    let w = win(V2);
    score(&c, "h", "honest", C, w, &m(&[(PM, 50)]), V2);
    let ck = u::claim_key(C, PM, w);
    let before_claim = c.store.state_get(&ck).unwrap();
    let keys = |c: &Chain| c.store.state_scan_prefix("").into_iter().map(|(k, _)| k).collect::<std::collections::BTreeSet<_>>();
    let before = keys(&c);
    let r = Rep { cell: C.into(), ..rep("v1", w + 1, &[]) };
    assert!(u::note(&c, C, PM, w, "contra", "v1", V2, Some(&r)));
    let added: Vec<String> = keys(&c).difference(&before).cloned().collect();
    assert_eq!(added.len(), 3, "{added:?}");
    assert!(added.iter().all(|k| k.starts_with("uvote")));
    assert_eq!(c.store.state_get(&ck).unwrap(), before_claim, "the claim is not rewritten");
    assert!(!u::note(&c, C, PM, w, "contra", "v1", V2, Some(&r)), "once per owner");
}

/// Revision 7: the per-release decide budget carries claims over in order, with the same
/// verdicts as deciding all of them at once. Votes dated at decide-by but applied after the
/// decide-by release (enough to flip every even claim) are ignored on time and carried over.
#[test]
fn the_decide_budget_carries_over_with_the_same_verdicts() {
    let mk_chain = || {
        let (c, d) = chain();
        for i in 0..140u64 {
            let w = 10_000 + i * 10;
            let ck = u::claim_key(C, PM, w);
            let cj = serde_json::json!({ "owner": format!("h{i}"), "points": NOVEL_POINTS, "epoch": V2, "status": "pending", "value": 50,
                "decide_by": V2 + DECIDE_BY_EPOCHS, "crep": rep(&format!("h{i}"), w, &[]).to_json() });
            u::set_json(&c, &ck, &cj);
            let _ = c.store.state_set(&format!("uclaim_due:{:016x}:{C}:{PM}:{w}", V2 + DECIDE_BY_EPOCHS), b"1");
            let nc = if i % 2 == 0 { 200 } else { 120 };
            for k in 0..200u64 {
                // corroborators of even claims are independent; of odd claims, one building
                let cw = if i % 2 == 0 { w + 1 + k } else { w + 1 };
                if k < nc { record_vote(&c, &ck, &cj, "corr", &rep(&format!("c{i}_{k}"), cw, &[])); }
                record_vote(&c, &ck, &cj, "contra", &rep(&format!("x{i}_{k}"), w + 300 + k, &[]));
            }
        }
        (c, d)
    };
    let (a, _da) = mk_chain();
    let (b, _db) = mk_chain();
    let due = V2 + DECIDE_BY_EPOCHS;
    // Late contradictors, dated at decide-by: they would void every even claim if counted.
    let late = |c: &Chain| -> usize {
        let mut taken = 0;
        for i in (0..140u64).step_by(2) {
            let w = 10_000 + i * 10;
            for k in 0..56u64 {
                let r = rep(&format!("late{i}_{k}"), w + 700 + k, &[]);
                taken += u::note(c, C, PM, w, "contra", &r.owner, due, Some(&r)) as usize;
            }
        }
        taken
    };
    u::release_due(&a, due);
    let carried = a.store.state_scan_prefix("uclaim_due:").len();
    assert!(carried > 0, "some claims were carried over");
    assert_eq!(late(&a), 0, "late votes refused, on time and carried over");
    let mut releases = 1;
    while !a.store.state_scan_prefix("uclaim_due:").is_empty() { u::release_due(&a, due + releases); releases += 1; }
    assert!(releases >= 2, "the budget split the work over {releases} releases");
    for i in 0..140u64 {
        let w = 10_000 + i * 10;
        let cj = u::get_json(&b, &u::claim_key(C, PM, w)).unwrap();
        decide(&b, &cj, C, PM, w, due);
        if i == 139 { assert_eq!(late(&b), 0, "settled claims take no votes either"); }
        let (sa, sb) = (status(&a, C, w, PM), status(&b, C, w, PM));
        assert_eq!(sa, sb, "claim {i}");
        assert_eq!(sa, if i % 2 == 0 { "proven" } else { "void" });
    }
}

/// Revision 6: "raisers" carrying the honest corroborators' public tokens raise their
/// degree, so two linked groups of 32 sybils (degree 31) used to fill the 64 lowest-degree
/// slots and push the honest corroborators out; sybil contradictors then voided the claim.
#[test]
fn raisers_cannot_push_honest_corroborators_out() {
    let (c, _d) = chain();
    let cells = spread(80);
    let honest: Vec<Rep> = (0..4).map(|i| Rep { cell: cells[i].clone(), ..rep(&format!("g{i}"), 101 + i as u64, &[&format!("wifi.fp:{i}0000000"), &format!("wifi.fp:{i}1111111")]) }).collect();
    let mut corr = honest.clone();
    // Raisers: each carries one honest phone's tokens (linked to it), many per phone.
    for i in 0..4 { for k in 0..40 {
        let h = &honest[i];
        corr.push(Rep { cell: cells[4 + (i * 10 + k) % 70].clone(),
            ..rep(&format!("r{i}_{k:02}"), h.window, &[h.fp.iter().next().unwrap(), h.fp.iter().nth(1).unwrap()]) });
    } }
    // Two linked sybil groups of 32 (one fingerprint each), low degree inside the group only.
    for grp in 0..2 { for k in 0..32 {
        corr.push(Rep { cell: cells[(grp * 32 + k) % 70 + 4].clone(), ..rep(&format!("y{grp}_{k:02}"), 101 + (k as u64 % 3), &[&format!("wifi.fp:e{grp}eeeeee"), &format!("wifi.fp:f{grp}ffffff")]) });
    } }
    let contra: Vec<Rep> = (0..5).map(|i| rep(&format!("x{i}"), 110 + i as u64, &[])).collect();
    claim_with(&c, 100, "honest", &corr, &contra);
    let cl = claim(&c, C, 100, PM);
    assert_eq!(cl["status"].as_str(), Some("proven"), "{}", cl["witnesses"]);
    assert!(cl["witnesses"]["corr"].as_u64().unwrap() >= 5);
}

/// Revision 6, item 2: a side stops storing votes at MAX_CONSIDERED; records are compact.
#[test]
fn a_side_stops_growing_at_max_considered() {
    let (c, _d) = chain();
    let w = win(V2);
    score(&c, "h", "honest", C, w, &m(&[(PM, 50)]), V2);
    let toks: Vec<String> = (0..20).map(|t| format!("wifi.fp:{t:08x}")).collect();
    for i in 0..MAX_CONSIDERED + 10 {
        let r = Rep { fp: toks.iter().cloned().collect(), ..rep(&format!("v{i:04}"), w + 1, &[]) };
        u::note(&c, C, PM, w, "contra", &r.owner, V2, Some(&r));
    }
    let cl = claim(&c, C, w, PM);
    let ck = u::claim_key(C, PM, w);
    assert!(cl.get("contra").is_none() && cl.get("ev").is_none(), "the claim does not grow");
    assert_eq!(u::read_u64(&c, &format!("uvote_n:{ck}:x")), MAX_CONSIDERED as u64);
    let recs = c.store.state_scan_prefix(&format!("uvote:{ck}:x:"));
    assert_eq!(recs.len(), MAX_CONSIDERED);
    let first: serde_json::Value = serde_json::from_slice(&recs[0].1).unwrap();
    assert_eq!(first["fp"].as_array().unwrap().len(), VOTE_FP_MAX);
    assert!(first.get("model").is_none());
}

/// Revision 4, item 2: a claimant that makes a cell its home no longer silences its residents.
#[test]
fn a_claimant_home_cell_does_not_silence_residents() {
    let (c, _d) = chain();
    let r1 = st("resident", 1);
    for day in 0..3u64 {
        let e = V2 + day * 2_880;
        score(&c, "l", "liar", C, win(e), &m(&[("ble.crowd", 40)]), e);
        score(&c, "r", &r1, C, win(e) + 1, &m(&[("ble.crowd", 40)]), e);
    }
    assert_eq!((home_of(&c, "liar"), home_of(&c, &r1)), (C.to_owned(), C.to_owned()));
    let e = V2 + 3 * 2_880;
    let w = win(e);
    score(&c, "l", "liar", C, w, &m(&[(PM, 50)]), e);
    let (v, _) = score(&c, "r", &r1, C, w + 1, &m(&[(PM, 300)]), e);
    assert_eq!(verdict(&v, PM), Verdict::Contradict, "a resident still votes");
    score(&c, "v", &st("visitor", 1), C, w + 2, &m(&[(PM, 300)]), e);
    u::release_due(&c, e + DECIDE_BY_EPOCHS);
    assert_eq!(status(&c, C, w, PM), "void");
}

/// Revision 4, item 3: for a claim pending at activation, the votes cast before v2 come first.
#[test]
fn votes_cast_before_v2_are_not_pushed_out() {
    let (c, _d) = chain();
    // v2 voters, all in one fingerprint group (one witness), more than fill the side.
    let fp = ["wifi.fp:f1f1f1f1", "wifi.fp:f2f2f2f2"];
    let late: Vec<Rep> = (0..300).map(|i| rep(&format!("v{i:03}"), 101 + (i as u64 % 3), &fp)).collect();
    let cj = serde_json::json!({ "owner": "h", "points": NOVEL_POINTS, "epoch": V2 - 100, "status": "pending", "value": 50,
        "decide_by": V2 + DECIDE_BY_EPOCHS, "contra": ["pre_a", "pre_b", "pre_c"] });
    u::set_json(&c, &u::claim_key(C, PM, 100), &cj);
    for r in &late { record_vote(&c, &u::claim_key(C, PM, 100), &cj, "contra", r); }
    decide(&c, &cj, C, PM, 100, V2 + DECIDE_BY_EPOCHS);
    assert_eq!(claim(&c, C, 100, PM)["witnesses"]["contra"].as_u64(), Some(4), "3 votes from before v2 + the v2 group");
}

/// Revision 4, item 4: calibration statistics are bounded.
#[test]
fn calibration_statistics_are_bounded() {
    let (c, _d) = chain();
    assert_eq!(model_of(&m(&[("dev.model:pixel_7.a", 1)])), "pixel_7.a");
    assert_eq!(model_of(&m(&[("dev.model:abcdefghijklmnopqrstuvwxyz", 1)])), "", "too long");
    for i in 0..400u64 { record_disagreement(&c, PM, 55, &format!("m{i}"), 50, "base", 10, V2 + i * 2_880); }
    assert_eq!(u::read_u64(&c, "v2calpairs"), CAL_MAX_PAIRS);
    assert_eq!(c.store.state_scan_prefix("v2calpair:").len() as u64, CAL_MAX_PAIRS);
    let before = cal_pair(&c, PM, "m0", "base").unwrap()["n"].as_u64().unwrap();
    record_disagreement(&c, PM, 55, "m0", 50, "base", 10, V2 + 401 * 2_880);
    assert_eq!(cal_pair(&c, PM, "m0", "base").unwrap()["n"].as_u64(), Some(before + 1), "existing pairs keep updating");
}

#[test]
fn home_cells_link_reports_within_the_link_span() {
    let (c, _d) = chain();
    let s = st("ann", 1);
    for day in 0..3u64 {
        assert_eq!(home_of(&c, &s), "");
        let e = V2 + day * 2_880;
        score(&c, "a", &s, C, win(e), &m(&[(PM, 50)]), e);
    }
    assert_eq!(home_of(&c, &s), C);
    let r = |o: &str, cell: &str, w: u64, home: &str| Rep { home: home.into(), cell: cell.into(), ..rep(o, w, &[]) };
    let other = &spread(2)[1];
    assert!(linked(&r("ann", C, 10, C), &r("bob", other, 10 + LINK_WINDOWS, C)), "same home");
    assert!(!linked(&r("ann", C, 10, C), &r("bob", other, 11 + LINK_WINDOWS, C)), "beyond the span");
    assert!(linked(&r("ann", C, 10, ""), &r("bob", C, 10, "")), "same place, same window");
    assert!(!linked(&r("ann", C, 10, ""), &r("bob", C, 11, "")), "same place, next window");
}

/// Equivocation is record-only: honest moving phones send several rows per window today.
#[test]
fn equivocation_is_flagged_never_struck() {
    let (c, _d) = chain();
    let (w, s) = (win(V2), st("ann", 1));
    score(&c, "phone", &s, C, w, &m(&[("wifi.ap_count", 10), (PM, 50)]), V2);
    let (v, _) = score(&c, "phone", &s, C, w, &m(&[(PM, 52)]), V2 + 1);
    assert_eq!(verdict(&v, PM), Verdict::Duplicate, "within the band: no conflict");
    let (v, p) = score(&c, "phone", &s, C, w, &m(&[(PM, 90), ("ble.crowd", 4)]), V2 + 2);
    assert_eq!((verdict(&v, PM), p), (Verdict::Withheld, 0));
    assert_eq!(nstrikes(&c, &s), 0);
    assert_eq!(flag_kinds(&c, "ann"), ["equivocation"]);
    assert_eq!(flags_of(&c, "ann")[0]["evidence"]["equivocation"]["conflicts"][0]["first"], 50);
    // A posting-key owner's phone and Flipper read differently: two sensors, nothing.
    score(&c, "phoneb", "bob", C, w + 1, &m(&[(PM, 50)]), V2);
    score(&c, "flipper", "bob", C, w + 1, &m(&[(PM, 90)]), V2);
    assert!(flags_of(&c, "bob").is_empty());
}

#[test]
fn a_copied_report_is_flagged_when_its_order_is_certain() {
    let (c, _d) = chain();
    let w = win(V2);
    let cells = spread(4);
    score(&c, "a", &st("ann", 1), &cells[0], w, &rich(), V2);
    // Too close in time to know who copied whom: recorded, still counted.
    let (v, _) = score(&c, "b", &st("bob", 1), &cells[1], w, &rich(), V2 + 5);
    assert_ne!(verdict(&v, PM), Verdict::Withheld);
    assert_eq!(flag_kinds(&c, "bob"), ["copy_unordered"]);
    // A replay well after the original: withheld, and a strike on the copier's seat with its evidence.
    let (v, p) = score(&c, "c", &st("carl", 1), &cells[2], w + 10, &rich(), V2 + 40);
    assert_eq!((verdict(&v, PM), p), (Verdict::Withheld, 0));
    assert_eq!(strikes_of(&c, &st("carl", 1))[0]["kinds"], serde_json::json!(["copy"]));
    assert_eq!(strikes_of(&c, &st("carl", 1))[0]["evidence"]["copy"]["original_seat"], st("ann", 1));
    assert_eq!(nstrikes(&c, &st("carl", 1)), 1);
    assert!(flags_of(&c, "carl").is_empty(), "a strike, not a flag");
    // The owner's own second device, and an ordinary sparse report, are never copies.
    score(&c, "a2", &st("ann", 2), &cells[3], w + 20, &rich(), V2 + 80);
    score(&c, "d", &st("dan", 1), &cells[3], w + 30, &m(&[(PM, 7), ("lora.count", 3)]), V2 + 90);
    score(&c, "e", &st("eve", 1), &cells[1], w + 40, &m(&[(PM, 7), ("lora.count", 3)]), V2 + 120);
    assert!(flags_of(&c, "ann").is_empty() && flags_of(&c, "eve").is_empty());
}

/// B3: Android sentinels are record-only (the shipped app still sends them, so they never
/// strike). A bad location fix costs exactly one report and one strike (a move no sensor
/// makes), and the phone recovers at once.
#[test]
fn impossible_values_are_record_only_and_a_bad_fix_costs_one_strike() {
    let (c, _d) = chain();
    let w = win(V2);
    for (i, bad) in [("wifi.rssi_p50", 127i64), ("ble.count", -1), ("wifi.rssi_max", i32::MAX as i64)].iter().enumerate() {
        let s = st("ann", i as u64);
        let (v, p) = score(&c, "a", &s, C, w, &m(&[*bad]), V2);
        assert_eq!((verdict(&v, bad.0), p), (Verdict::Withheld, 0));
        assert_eq!(nstrikes(&c, &s), 0);
    }
    assert_eq!(flag_kinds(&c, "ann"), ["impossible_value"; 3]);
    // A stale fix on the other side of the world, then the true place every window.
    let s = st("bob", 1);
    score(&c, "b", &s, &sydney(), w, &m(&[(PM, 50)]), V2);
    let mut out = vec![];
    for k in 1..6u64 { out.push(score(&c, "b", &s, C, w + k, &m(&[(PM, 50 << k)]), V2 + k)); }
    assert_eq!(verdict(&out[0].0, PM), Verdict::Withheld, "the first true report after the bad fix");
    assert!(out[1..].iter().all(|(v, p)| verdict(v, PM) == Verdict::Novel && *p == NOVEL_POINTS), "recovered at once: {out:?}");
    assert!(flag_kinds(&c, "bob").is_empty(), "travel is a strike, not a flag");
    assert_eq!(strikes_of(&c, &s)[0]["kinds"], serde_json::json!(["impossible_travel"]));
    assert!(strikes_of(&c, &s)[0]["evidence"]["speed"]["min_distance_m"].as_u64().unwrap() > 300_000);
    assert_eq!(nstrikes(&c, &s), 1, "one bad fix, one strike; not blocked");
    assert!(!blocked(&c, &s, V2 + 6));
    // Ordinary movement is fine.
    let t = st("carl", 1);
    score(&c, "c", &t, C, w, &m(&[(PM, 50)]), V2);
    score(&c, "c", &t, &u::ring1(C)[0], w + 1, &m(&[(PM, 50)]), V2);
    assert!(flags_of(&c, "carl").is_empty());
}

#[test]
fn distance_bound_is_never_above_the_real_distance() {
    let mut checked = 0;
    for lat in (-80..=80).step_by(20) {
        for lng in (-180..180).step_by(30) {
            for (dla, dlo) in [(0.01, 0.0), (0.3, 0.2), (1.0, 1.0), (3.0, -2.0), (8.0, 8.0), (25.0, 40.0), (-60.0, 170.0),
                               (40.0, 0.0), (0.0, 90.0), (-30.0, -120.0), (70.0, 60.0), (10.0, 179.0), (5.0, 15.0), (15.0, -30.0)] {
                let (a, b) = (lat as f64, lng as f64);
                let b2 = (b + dlo + 540.0) % 360.0 - 180.0;
                let la2 = (a + dla).clamp(-89.0, 89.0);
                let (ca, cb) = (cell_at(a, b), cell_at(la2, b2));
                let real = h3o::LatLng::new(a, b).unwrap().distance_m(h3o::LatLng::new(la2, b2).unwrap());
                if let Some(lo) = min_distance_m(&ca, &cb) {
                    assert!(lo as f64 <= real, "{ca} {cb}: bound {lo} > real {real}");
                    checked += 1;
                }
            }
        }
    }
    assert!(checked > 300, "{checked}");
    assert!(min_distance_m(C, &sydney()).is_some());
}

/// The strike machinery, driven directly (the copy and travel rules write through the same path).
#[test]
fn three_strikes_in_thirty_days_block_one_seat_then_expire_and_appeal() {
    let (c, _d) = chain();
    let w = win(V2);
    let (s, other) = (st("ann", 1), st("ann", 2));
    for i in 0..3u64 { strike(&c, &s, &["test"], serde_json::json!({ "n": i }), V2 + i); }
    assert!(blocked(&c, &s, V2 + 3));
    let (v, p) = score(&c, "p", &s, C, w + 5, &m(&[(PM, 50)]), V2 + 5);
    assert_eq!((verdict(&v, PM), p), (Verdict::Struck, 0), "a blocked seat earns nothing");
    assert_eq!(nstrikes(&c, &s), 3);
    let (_, p) = score(&c, "q", &other, C, w + 6, &m(&[("wifi.ap_count", 4)]), V2 + 6);
    assert_eq!(p, NOVEL_POINTS, "the owner's other seat is untouched");
    assert_eq!(view(&c, "ann", V2 + 6)["blocked_seats"][0], s);
    assert!(blocked(&c, &s, V2 + STRIKE_WINDOW_EPOCHS - 1));
    assert!(!blocked(&c, &s, V2 + 2 + STRIKE_WINDOW_EPOCHS), "expired");
    let ids: Vec<String> = strikes_of(&c, &s).iter().map(|k| k["id"].as_str().unwrap().to_owned()).collect();
    assert!(apply_appeal(&c, &s, &ids[0], "open", "", "ann", V2 - 1).is_err(), "not before v2");
    assert!(apply_appeal(&c, &s, &ids[0], "open", "", "mallory", V2 + 7).is_err());
    apply_appeal(&c, &s, &ids[0], "open", "glitch in my phone", "ann", V2 + 7).unwrap();
    assert!(blocked(&c, &s, V2 + 7), "an open appeal still counts");
    assert!(apply_appeal(&c, &s, &ids[0], "remove", "", "ann", V2 + 8).is_err());
    apply_appeal(&c, &s, &ids[0], "remove", "confirmed glitch", "josh", V2 + 8).unwrap();
    assert!(!blocked(&c, &s, V2 + 8));
    let rec = strikes_of(&c, &s).into_iter().find(|k| k["id"] == ids[0].as_str()).unwrap();
    assert_eq!((rec["status"].as_str(), rec["appeal"]["ruling"]["by"].as_str()), (Some("removed"), Some("josh")));
    assert_eq!(nstrikes(&c, &s), 3, "the record stays");
    apply_appeal(&c, &s, &ids[1], "open", "", "ann", V2 + 9).unwrap();
    apply_appeal(&c, &s, &ids[1], "reject", "", "josh", V2 + 9).unwrap();
    assert_eq!(active_strikes(&c, &s, V2 + 9), 2);
    assert!(apply_appeal(&c, &s, &ids[1], "open", "", "ann", V2 + 10).is_err(), "no second appeal");
}

/// B2: a false claimant with two ring-1 sybil corroborators "outvotes" two honest
/// contradictors claim after claim. The pattern is recorded; nobody is ever struck.
#[test]
fn sybils_outvoting_honest_contradictors_never_strike_them() {
    let (c, _d) = chain();
    let n = 3 * COLLUDE_MIN_CLAIMS as usize;
    let cells = spread(n);
    let (h1, h2) = (st("h1", 1), st("h2", 1));
    for (i, cell) in cells.iter().enumerate() {
        let e = V2 + i as u64 * 2_000;
        let w = win(e);
        let near = &u::ring1(cell)[0];
        score(&c, "s0", "s0", cell, w, &m(&[(PM, 50)]), e);
        score(&c, "s1", "s1", near, w + 1, &m(&[(PM, 50)]), e);
        score(&c, "s2", "s2", near, w + 2, &m(&[(PM, 51)]), e);
        score(&c, "h1", &h1, cell, w + 1, &m(&[(PM, 150)]), e);
        score(&c, "h2", &h2, cell, w + 2, &m(&[(PM, 150)]), e);
        u::release_due(&c, e + DECIDE_BY_EPOCHS);
        assert_eq!(status(&c, cell, w, PM), "proven");
    }
    for (o, s) in [("h1", &h1), ("h2", &h2)] {
        assert_eq!(nstrikes(&c, s), 0);
        assert!(!blocked(&c, s, V2 + n as u64 * 2_000 + DECIDE_BY_EPOCHS));
        assert_eq!(flag_kinds(&c, o), ["collusion_pattern"; 3], "recorded only");
    }
}

/// Order section 5: two phone models with a fixed offset (moto reads 15 above pixel, band 10)
/// disagree until CAL_MIN_SAMPLES disagreements are learned, then agree.
#[test]
fn two_models_with_a_fixed_offset_stop_disagreeing_after_learning() {
    let (c, _d) = chain();
    u::release_due(&c, V2);
    u::add_trust(&c, "ann", 1);
    u::add_trust(&c, "bob", 1);
    let cells = spread(12);
    let mut seen = vec![];
    for (k, cell) in cells.iter().enumerate() {
        let e = V2 + k as u64 * 40;
        let w = win(e);
        score(&c, "b", "bob", cell, w, &m(&[(PM, 50), ("dev.model:pixel", 1)]), e);
        let (v, _) = score(&c, "a", "ann", cell, w + 1, &m(&[(PM, 65), ("dev.model:moto", 1)]), e);
        seen.push(verdict(&v, PM));
    }
    let n = CAL_MIN_SAMPLES as usize;
    assert!(seen[..n].iter().all(|v| *v == Verdict::Contradict), "before learning: {seen:?}");
    assert!(seen[n..].iter().all(|v| *v == Verdict::Verify), "after learning: {seen:?}");
    assert_eq!(cal_offset(&c, PM, "moto", "pixel"), 15);
    assert_eq!(cal_offset(&c, PM, "pixel", "moto"), -15, "the other way round");
    // Eight on the first day (the daily cap), four on the next: the twelve cells cross a day.
    assert_eq!(cal_pair(&c, PM, "moto", "pixel").unwrap()["n"].as_u64(), Some(12));
}

/// A learned offset never moves a comparison by more than CAL_MAX_BANDS bands of the band in
/// force, and a model pair with fewer than CAL_MIN_SAMPLES records has no offset at all.
#[test]
fn learned_offsets_are_clamped_to_a_few_bands() {
    let (c, _d) = chain();
    assert!(!same(&c, PM, 65, "a", 50, "b", 10), "no record: 15 apart is a contradiction");
    for k in 0..CAL_MIN_SAMPLES - 1 { record_disagreement(&c, PM, 75, "a", 50, "b", 10, V2 + k * 2_880); }
    assert_eq!(cal_offset(&c, PM, "a", "b"), 0, "one sample short");
    record_disagreement(&c, PM, 75, "a", 50, "b", 10, V2 + 7 * 2_880);
    assert_eq!(cal_offset(&c, PM, "a", "b"), 25, "learned");
    assert!(same(&c, PM, 75, "a", 50, "b", 10), "25 apart with the learned 25 offset, band 10");
    assert!(!same(&c, PM, 75, "a", 50, "b", 5), "band 5: offset clamped to 15, so 10 apart is a contradiction");
    assert!(same(&c, PM, 65, "a", 50, "b", 5), "band 5, clamped offset 15: 65 agrees");
}

/// Owners with no trust are not even recorded, and recording is capped per model per day.
#[test]
fn calibration_statistics_are_capped() {
    let (c, _d) = chain();
    for (k, cell) in spread(20).iter().enumerate() {
        let w = win(V2);
        score(&c, &format!("b{k}"), &format!("sy{k}"), cell, w, &m(&[(PM, 50), ("dev.model:pixel", 1)]), V2);
        score(&c, &format!("a{k}"), &format!("sz{k}"), cell, w + 1, &m(&[(PM, 70), ("dev.model:moto", 1)]), V2);
    }
    assert!(cal_pair(&c, PM, "moto", "pixel").is_none(), "trust 0 on both sides: nothing recorded");
    for o in ["p", "q"] { u::add_trust(&c, o, 5); }
    for (k, cell) in spread(40)[20..].iter().enumerate() {
        let w = win(V2);
        score(&c, &format!("pb{k}"), "p", cell, w, &m(&[(PM, 50), ("dev.model:pixel", 1)]), V2);
        score(&c, &format!("qa{k}"), "q", cell, w + 1, &m(&[(PM, 70), ("dev.model:moto", 1)]), V2);
    }
    assert_eq!(cal_pair(&c, PM, "moto", "pixel").unwrap()["n"].as_u64(), Some(CAL_MAX_PER_DAY), "capped per day");
}

#[test]
fn fresh_start_resets_everyone_once_and_keeps_old_records() {
    let (c, _d) = chain();
    u::add_trust(&c, "josh", -3);
    u::release_due(&c, V2 - 10);
    let josh = u::get_json(&c, "utrust_reset:josh").unwrap();
    u::add_trust(&c, "ann", 5);
    u::add_trust(&c, "bob", -7);
    u::release_due(&c, V2 - 1);
    assert_eq!((trust(&c, "ann"), trust(&c, "bob")), (5, -7));
    u::release_due(&c, V2);
    assert_eq!((trust(&c, "ann"), trust(&c, "bob")), (0, 0));
    let r = u::get_json(&c, "utrust_reset_v2:bob").unwrap();
    assert_eq!((r["from"].as_i64(), r["to"].as_i64(), r["epoch"].as_u64()), (Some(-7), Some(0), Some(V2)));
    assert_eq!(u::get_json(&c, "utrust_reset:josh").unwrap(), josh, "earlier records never change");
    u::add_trust(&c, "bob", 2);
    u::release_due(&c, V2 + 1);
    assert_eq!(trust(&c, "bob"), 2, "runs once");
    assert!(c.store.state_scan_prefix("v2strike:").is_empty(), "nobody starts with a strike");
}

/// M4: tokens planted far away by two accounts flag the victim's true reports once, never
/// withhold them, and the victim's own sighting clears the next one.
#[test]
fn planted_tokens_never_withhold_a_true_report() {
    let (c, _d) = chain();
    let w = win(V2);
    let toks = ["wifi.fp:1a1a1a1a", "wifi.fp:2b2b2b2b", "wifi.fp:3c3c3c3c", "wifi.fp:4d4d4d4d"];
    let with = |v: i64| { let mut r = m(&[(PM, v)]); for t in toks { r.insert(t.to_string(), -50); } r };
    for o in ["o1", "o2"] { score(&c, "s", &st(o, 1), &sydney(), w, &with(30), V2); }
    let s = st("victim", 1);
    let (v, p) = score(&c, "v", &s, C, w, &with(30), V2);
    assert_eq!((verdict(&v, PM), p), (Verdict::Novel, NOVEL_POINTS), "counted and paid");
    assert_eq!(flag_kinds(&c, "victim"), ["gps_vs_own_fingerprint"]);
    let (v, _) = score(&c, "v", &s, C, w + 1, &with(80), V2 + 1);
    assert_eq!(verdict(&v, PM), Verdict::Novel);
    assert_eq!(flags_of(&c, "victim").len(), 1, "its own sighting clears the next report");
    assert_eq!(nstrikes(&c, &s), 0);
}

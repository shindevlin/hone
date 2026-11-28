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
/// A report with enough distinct non-zero values to be copy-checked.
pub fn rich() -> BTreeMap<String, i64> {
    m(&[("wifi.rssi_p50", -61), ("wifi.rssi_max", -42), ("wifi.ap_count", 17), ("ble.crowd", 23),
        ("air.pm25", 7), ("lora.count", 3), ("subghz.433", 2), ("ble.rssi_p50", -77)])
}

#[test]
fn nothing_changes_before_the_epoch() {
    let (c, _d) = chain();
    let e = V2 - 3_000;
    let (w, s) = (win(e), st("ann", 1));
    // Impossible values, equivocation and copies are not misconduct before v2.
    let (_, p) = score(&c, "p1", &s, C, w, &m(&[("wifi.rssi_p50", 50), ("wifi.ap_count", 9)]), e);
    assert_eq!(p, 2 * NOVEL_POINTS);
    let (v, _) = score(&c, "p1", &s, C, w, &m(&[("wifi.ap_count", 90)]), e);
    assert_eq!(verdict(&v, "wifi.ap_count"), Verdict::Duplicate);
    score(&c, "p2", "bob", C, w + 1, &m(&[("wifi.ap_count", 90)]), e);
    score(&c, "p3", &st("carl", 1), &sydney(), w, &rich(), e);
    score(&c, "p4", &st("dan", 1), C, w + 9, &rich(), e + 100);
    u::release_due(&c, e + DECIDE_BY_EPOCHS);
    assert!(c.store.state_scan_prefix("v2").is_empty(), "no v2 state before the epoch");
    assert!(c.store.state_get("utrust_reset_v2_done").is_none());
    assert!(u::get_json(&c, &format!("uest:{C}:wifi.ap_count")).unwrap().get("rep").is_none());
    let cl = claim(&c, C, w, "wifi.ap_count");
    assert!(cl.get("crep").is_none() && cl.get("ev").is_none() && cl.get("witnesses").is_none());
    assert!(!active(V2 - 1) && active(V2));
    assert_eq!(TRUST_V2_FROM_EPOCH, u64::MAX, "the real constant is a placeholder");
    // dev.model is only a context metric from v2.
    assert!(u::scored_metric_at("dev.model:pixel7", V2 - 1) && !u::scored_metric_at("dev.model:pixel7", V2));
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
    for i in 0..1000u64 { assert_eq!(nstrikes(&c, &st("ann", i)), 0); }
    assert_eq!(trust(&c, "ann"), 0);
}

#[test]
fn a_thousand_owners_in_one_building_are_one_witness_no_penalty() {
    let (c, _d) = chain();
    let w = win(V2);
    let (_, p) = score(&c, "h", &st("ann", 0), C, w, &m(&[("wifi.ap_count", 20)]), V2);
    assert_eq!(p, NOVEL_POINTS);
    // 999 other owners, the same building and window: the claimant's own witness.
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
    assert!(c.store.state_scan_prefix("v2strike:").is_empty());
}

#[test]
fn a_planted_report_cannot_merge_honest_corroborators_away() {
    let (c, _d) = chain();
    let r = |o: &str, w: u64, fp: &[&str]| Rep { seat: o.into(), owner: o.into(), cell: C.into(), window: w,
        home: String::new(), fp: fp.iter().map(|s| s.to_string()).collect(), model: String::new() };
    let (v1, v2, p) = (r("v1", 101, &["wifi.fp:a1", "wifi.fp:a2"]), r("v2", 102, &["wifi.fp:b1", "wifi.fp:b2"]),
                       r("p", 103, &["wifi.fp:a1", "wifi.fp:a2", "wifi.fp:b1", "wifi.fp:b2"]));
    assert!(linked(&v1, &p) && linked(&v2, &p) && !linked(&v1, &v2));
    let (x, y) = (r("x", 101, &[]), r("y", 102, &[]));
    let mut cj = serde_json::json!({ "owner": "h", "points": NOVEL_POINTS, "epoch": V2, "status": "pending", "value": 50,
        "decide_by": V2 + DECIDE_BY_EPOCHS, "crep": r("h", 100, &[]).to_json(),
        "corr": ["p", "v1", "v2"], "contra": ["x", "y"] });
    for (k, rep) in [("corr", &v1), ("corr", &v2), ("corr", &p), ("contra", &x), ("contra", &y)] { push_vote(&mut cj, k, rep); }
    u::set_json(&c, &u::claim_key(C, PM, 100), &cj);
    decide(&c, &cj, C, PM, 100, V2 + DECIDE_BY_EPOCHS);
    let after = claim(&c, C, 100, PM);
    assert_eq!((after["status"].as_str(), after["witnesses"]["corr"].as_u64()), (Some("proven"), Some(2)));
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
    let r = |o: &str, cell: &str, w: u64, home: &str| Rep { seat: o.into(), owner: o.into(), cell: cell.into(), window: w,
        home: home.into(), fp: Default::default(), model: String::new() };
    let other = &spread(2)[1];
    assert!(linked(&r("ann", C, 10, C), &r("bob", other, 10 + LINK_WINDOWS, C)), "same home");
    assert!(!linked(&r("ann", C, 10, C), &r("bob", other, 11 + LINK_WINDOWS, C)), "beyond the span");
    assert!(linked(&r("ann", C, 10, ""), &r("bob", C, 10, "")), "same place, same window");
    assert!(!linked(&r("ann", C, 10, ""), &r("bob", C, 11, "")), "same place, next window");
}

#[test]
fn equivocation_is_struck_replays_and_two_sensors_are_not() {
    let (c, _d) = chain();
    let (w, s) = (win(V2), st("ann", 1));
    score(&c, "phone", &s, C, w, &m(&[("wifi.ap_count", 10), (PM, 50)]), V2);
    let (v, _) = score(&c, "phone", &s, C, w, &m(&[(PM, 52)]), V2 + 1);
    assert_eq!(verdict(&v, PM), Verdict::Duplicate, "within the band: a replay, not misconduct");
    assert_eq!(nstrikes(&c, &s), 0);
    let (v, p) = score(&c, "phone", &s, C, w, &m(&[(PM, 90)]), V2 + 2);
    assert_eq!((verdict(&v, PM), p), (Verdict::Struck, 0));
    let k = &strikes_of(&c, &s)[0];
    assert_eq!(k["kinds"][0], "equivocation");
    assert_eq!(k["evidence"]["equivocation"]["conflicts"][0]["first"], 50);
    // A posting-key owner's phone and Flipper read differently: two sensors, no strike.
    score(&c, "phoneb", "bob", C, w + 1, &m(&[(PM, 50)]), V2);
    score(&c, "flipper", "bob", C, w + 1, &m(&[(PM, 90)]), V2);
    assert_eq!(nstrikes(&c, "bob"), 0);
}

#[test]
fn a_copied_report_is_struck_only_when_its_order_is_certain() {
    let (c, _d) = chain();
    let w = win(V2);
    let cells = spread(4);
    score(&c, "a", &st("ann", 1), &cells[0], w, &rich(), V2);
    // Too close in time to know who copied whom: recorded, not struck.
    let (_, _) = score(&c, "b", &st("bob", 1), &cells[1], w, &rich(), V2 + 5);
    assert_eq!(nstrikes(&c, &st("bob", 1)), 0);
    assert_eq!(view(&c, "bob", V2)["flags"][0]["kind"], "copy_unordered");
    // A replay well after the original: struck.
    let (v, p) = score(&c, "c", &st("carl", 1), &cells[2], w + 10, &rich(), V2 + 40);
    assert_eq!((verdict(&v, PM), p), (Verdict::Struck, 0));
    assert_eq!(strikes_of(&c, &st("carl", 1))[0]["evidence"]["copy"]["original_seat"], st("ann", 1));
    // The owner's own second device, and an ordinary sparse report, are never copies.
    score(&c, "a2", &st("ann", 2), &cells[3], w + 20, &rich(), V2 + 80);
    assert_eq!(nstrikes(&c, &st("ann", 2)), 0);
    score(&c, "d", &st("dan", 1), &cells[3], w + 30, &m(&[(PM, 7), ("lora.count", 3)]), V2 + 90);
    score(&c, "e", &st("eve", 1), &cells[1], w + 40, &m(&[(PM, 7), ("lora.count", 3)]), V2 + 120);
    assert_eq!(nstrikes(&c, &st("eve", 1)), 0);
}

#[test]
fn impossible_values_and_travel_are_struck() {
    let (c, _d) = chain();
    let w = win(V2);
    let (v, _) = score(&c, "a", &st("ann", 1), C, w, &m(&[("wifi.rssi_p50", 45)]), V2);
    assert_eq!(verdict(&v, "wifi.rssi_p50"), Verdict::Struck);
    score(&c, "a", &st("ann", 2), C, w, &m(&[("ble.count", -1)]), V2);
    assert_eq!(strikes_of(&c, &st("ann", 2))[0]["kinds"][0], "impossible");
    // Travel: next window on the other side of the world is impossible; a neighbour is not.
    let s = st("bob", 1);
    score(&c, "b", &s, C, w, &m(&[(PM, 50)]), V2);
    let (v, _) = score(&c, "b", &s, &sydney(), w + 1, &m(&[(PM, 50)]), V2);
    assert_eq!(verdict(&v, PM), Verdict::Struck);
    assert!(strikes_of(&c, &s)[0]["evidence"]["speed"]["min_distance_m"].as_u64().unwrap() > 300_000);
    let n = u::ring1(C)[0].clone();
    let t = st("carl", 1);
    score(&c, "c", &t, C, w, &m(&[(PM, 50)]), V2);
    score(&c, "c", &t, &n, w + 1, &m(&[(PM, 50)]), V2);
    assert_eq!(nstrikes(&c, &t), 0);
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

#[test]
fn three_strikes_in_thirty_days_block_one_seat_then_expire_and_appeal() {
    let (c, _d) = chain();
    let w = win(V2);
    let (s, other) = (st("ann", 1), st("ann", 2));
    for i in 0..3u64 { score(&c, "p", &s, C, w + i, &m(&[("wifi.rssi_p50", 99)]), V2 + i); }
    assert!(blocked(&c, &s, V2 + 3));
    let (v, p) = score(&c, "p", &s, C, w + 5, &m(&[(PM, 50)]), V2 + 5);
    assert_eq!((verdict(&v, PM), p), (Verdict::Struck, 0), "a blocked seat earns nothing");
    assert_eq!(nstrikes(&c, &s), 3, "blocked reports add no strikes");
    let (_, p) = score(&c, "q", &other, C, w + 6, &m(&[("wifi.ap_count", 4)]), V2 + 6);
    assert_eq!(p, NOVEL_POINTS, "the owner's other seat is untouched");
    assert_eq!(view(&c, "ann", V2 + 6)["blocked_seats"][0], s);
    // Expiry.
    assert!(blocked(&c, &s, V2 + STRIKE_WINDOW_EPOCHS - 1));
    assert!(!blocked(&c, &s, V2 + 2 + STRIKE_WINDOW_EPOCHS));
    // Appeal: only the owner opens, only a founder rules; a removed strike keeps its record.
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

#[test]
fn collusion_over_many_claims_is_struck_never_one() {
    let (c, _d) = chain();
    let cells = spread(COLLUDE_MIN_CLAIMS as usize);
    let (x, y) = (st("x", 1), st("y", 1));
    for i in 0..COLLUDE_MIN_CLAIMS {
        assert_eq!(nstrikes(&c, &x) + nstrikes(&c, &y), 0, "not after {i} claims");
        let e = V2 + i * 3_000;
        let (w, cell) = (win(e), &cells[i as usize]);
        score(&c, "h", &format!("h{i}"), cell, w, &m(&[(PM, 50)]), e);
        score(&c, "a", &format!("ca{i}"), cell, w + 1, &m(&[(PM, 50)]), e);
        score(&c, "b", &format!("cb{i}"), cell, w + 2, &m(&[(PM, 52)]), e);
        score(&c, "x", &x, cell, w + 1, &m(&[(PM, 150)]), e);
        score(&c, "y", &y, cell, w + 2, &m(&[(PM, 150)]), e);
        u::release_due(&c, e + DECIDE_BY_EPOCHS);
        assert_eq!(status(&c, cell, w, PM), "proven");
    }
    for s in [&x, &y] {
        let k = strikes_of(&c, s);
        assert_eq!((k.len(), k[0]["kinds"][0].as_str()), (1, Some("collusion")));
        assert_eq!(k[0]["evidence"]["pairs"][0]["outvoted_together"], COLLUDE_MIN_CLAIMS);
    }
    for i in 0..COLLUDE_MIN_CLAIMS { assert_eq!(nstrikes(&c, &format!("ca{i}")) + nstrikes(&c, &format!("h{i}")), 0); }
}

#[test]
fn calibration_converges_for_two_phone_models() {
    let (c, _d) = chain();
    let cells = spread(12);
    let mut seen = vec![];
    for (k, cell) in cells.iter().enumerate() {
        let e = V2 + k as u64 * 40;
        let w = win(e);
        // Model "moto" reads 15 higher than model "pixel" for the same air (band 10).
        score(&c, "b", "bob", cell, w, &m(&[(PM, 50), ("dev.model:pixel", 1)]), e);
        let (v, _) = score(&c, "a", "ann", cell, w + 1, &m(&[(PM, 65), ("dev.model:moto", 1)]), e);
        seen.push(verdict(&v, PM));
    }
    assert_eq!(seen[0], Verdict::Contradict, "before learning they disagree");
    assert!(seen[3..].iter().all(|v| *v == Verdict::Verify), "{seen:?}");
    let (om, op) = (offset(&c, PM, "moto"), offset(&c, PM, "pixel"));
    assert!(om > 6_000 && op < -6_000 && (om - op - 15_000).abs() < 1_000, "{om} {op}");
}

#[test]
fn fresh_start_resets_everyone_once_and_keeps_old_records() {
    let (c, _d) = chain();
    u::add_trust(&c, "josh", -3);
    u::release_due(&c, V2 - 10); // the trust fix and the reset of all trust run first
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

#[test]
fn gps_against_its_own_fingerprint_is_record_only() {
    let (c, _d) = chain();
    let w = win(V2);
    let toks = ["wifi.fp:1a1a1a1a", "wifi.fp:2b2b2b2b", "wifi.fp:3c3c3c3c", "wifi.fp:4d4d4d4d"];
    let with = |extra: &[&str], v: i64| { let mut r = m(&[(PM, v)]); for t in toks.iter().chain(extra) { r.insert(t.to_string(), -50); } r };
    for o in ["o1", "o2"] { score(&c, "s", &st(o, 1), &sydney(), w, &with(&[], 30), V2); }
    // A phone at home in Sydney claiming GPS near C.
    let s = st("spoof", 1);
    let (v, p) = score(&c, "s", &s, C, w, &with(&[], 30), V2);
    assert_eq!((verdict(&v, PM), p), (Verdict::Withheld, 0));
    assert_eq!(nstrikes(&c, &s), 0, "never a strike");
    assert_eq!(view(&c, "spoof", V2)["flags"][0]["kind"], "gps_vs_own_fingerprint");
    // A traveller who sees one known token among new local ones is fine.
    let mut r = m(&[(PM, 30), ("wifi.fp:1a1a1a1a", -70)]);
    for t in ["wifi.fp:5e5e5e5e", "wifi.fp:6f6f6f6f", "wifi.fp:70707070", "wifi.fp:81818181"] { r.insert(t.into(), -60); }
    let (v, _) = score(&c, "t", &st("trav", 1), &spread(2)[1], w, &r, V2);
    assert_ne!(verdict(&v, PM), Verdict::Withheld);
}

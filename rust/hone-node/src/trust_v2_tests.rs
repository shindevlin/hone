//! Trust v2 tests. The test gate is epoch 400,000 (`v2_epoch()` under cfg(test)).
use crate::chain::Chain;
use crate::trust_v2::*;
use crate::usefulness::{self as u, score, trust, Verdict, DECIDE_BY_EPOCHS, NOVEL_POINTS, VERIFY_POINTS};
use std::collections::BTreeMap;

pub const V2: u64 = 400_000;
pub const C: &str = "896d75d960bffff";

pub fn chain() -> (Chain, tempfile::TempDir) {
    let d = tempfile::tempdir().unwrap();
    (Chain::new(crate::store::Store::open(d.path()).unwrap(), "n".into(), "hone-test".into()), d)
}
pub fn m(pairs: &[(&str, i64)]) -> BTreeMap<String, i64> { pairs.iter().map(|(k, v)| (k.to_string(), *v)).collect() }
/// A device seat of `owner`.
pub fn st(owner: &str, n: u64) -> String { format!("{owner}@{n:064x}") }
/// Window of fresh data at `epoch`.
pub fn win(epoch: u64) -> u64 { u::unix_at(epoch) / 900 }
pub fn status(c: &Chain, cell: &str, w: u64, metric: &str) -> serde_json::Value {
    u::get_json(c, &u::claim_key(cell, metric, w)).unwrap()["status"].clone()
}
pub fn latlng_cell(lat: f64, lng: f64) -> String {
    format!("{:x}", u64::from(h3o::LatLng::new(lat, lng).unwrap().to_cell(h3o::Resolution::Nine)))
}
/// `n` res-9 cells around C, pairwise at least 3 rings apart (so no ring-1 corroboration), all
/// inside one res-7 place (no speed trouble).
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
pub fn strikes(c: &Chain, seat: &str) -> usize { strikes_of(c, seat).len() }
const FAR: (f64, f64) = (-33.86, 151.21); // Sydney

#[test]
fn nothing_changes_before_the_epoch() {
    let (c, _d) = chain();
    let w = win(V2 - 1);
    // An impossible RSSI and a 6-metric copy are not misconduct before v2.
    let bad = m(&[("wifi.rssi_p50", 20), ("wifi.ap_count", 9)]);
    let (_, p) = score(&c, "p1", &st("ann", 1), C, w, &bad, V2 - 1);
    assert_eq!(p, 2 * NOVEL_POINTS);
    assert!(c.store.state_scan_prefix("v2").is_empty(), "no v2 state before the epoch");
    // Two owners disagreeing still use the trust-fix path; v2 keys stay empty.
    score(&c, "p2", "bob", C, w + 1, &m(&[("wifi.ap_count", 90)]), V2 - 1);
    assert!(c.store.state_scan_prefix("v2").is_empty());
    assert!(!active(V2 - 1) && active(V2));
    assert_eq!(TRUST_V2_FROM_EPOCH, u64::MAX, "the real constant is a placeholder");
}

#[test]
fn a_thousand_devices_of_one_owner_are_one_witness_one_claim_no_penalty() {
    let (c, _d) = chain();
    let w = win(V2);
    let mut paid = 0;
    for i in 0..1000u64 {
        let (v, p) = score(&c, &format!("dev{i}"), &st("ann", i), C, w, &m(&[("wifi.ap_count", 20), ("ble.crowd", 10)]), V2);
        paid += p;
        if i > 0 { assert!(v.iter().all(|(_, x)| *x == Verdict::Duplicate)); }
    }
    assert_eq!(paid, 2 * NOVEL_POINTS, "one novel claim per metric");
    for i in 0..1000u64 { assert_eq!(strikes(&c, &st("ann", i)), 0); }
    assert_eq!(trust(&c, "ann"), 0);
}

#[test]
fn a_thousand_owners_in_one_building_are_one_witness_no_penalty() {
    let (c, _d) = chain();
    let w = win(V2);
    let fp = [("wifi.fp:0a0a0a0a", -40), ("wifi.fp:0b0b0b0b", -55), ("wifi.fp:0c0c0c0c", -62)];
    let mut paid = 0;
    for i in 0..1000u64 {
        // Different owners, wildly different counts (some contradict), identical 6+ metric
        // vectors for a few: none of it is misconduct inside one witness.
        let ap = if i % 3 == 0 { 90 } else { 20 };
        let mut metrics = m(&[("wifi.ap_count", ap), ("ble.crowd", 10), ("wifi.rssi_p50", -60)]);
        metrics.extend(fp.iter().map(|(k, v)| (k.to_string(), *v)));
        let (_, p) = score(&c, &format!("d{i}"), &st(&format!("user{i}"), i), C, w + (i % 2), &metrics, V2 + i / 100);
        paid += p;
    }
    assert_eq!(paid, 3 * NOVEL_POINTS, "one novel claim per metric for the whole building");
    for i in 0..1000u64 { assert_eq!(strikes(&c, &st(&format!("user{i}"), i)), 0); }
    assert!(c.store.state_scan_prefix("v2strike:").is_empty());
    u::release_due(&c, V2 + 10 + DECIDE_BY_EPOCHS);
    assert_eq!(status(&c, C, w, "wifi.ap_count"), "proven", "a building cannot void its own first claim");
    assert_eq!(trust(&c, "user0"), 0);
    assert!(u::read_u64(&c, "v2cov:user1") >= 1, "the rest got coverage credit");
}

#[test]
fn three_accounts_on_one_wifi_fingerprint_cannot_void_an_honest_phone_elsewhere() {
    let (c, _d) = chain();
    let w = win(V2);
    let fp = |extra: i64| m(&[("wifi.ap_count", extra), ("wifi.fp:11111111", -50), ("wifi.fp:22222222", -58)]);
    score(&c, "honest", &st("ann", 1), C, w, &m(&[("wifi.ap_count", 20)]), V2);
    // Different windows, so only the shared fingerprint tokens tie the three accounts together.
    for (i, who) in ["x1", "x2", "x3"].iter().enumerate() {
        score(&c, "x", &st(who, 10 + i as u64), C, [w + 1, w + 2, w - 1][i], &fp(90 + i as i64), V2 + 1 + i as u64);
    }
    u::release_due(&c, V2 + DECIDE_BY_EPOCHS);
    assert_eq!(status(&c, C, w, "wifi.ap_count"), "proven");
    assert_eq!(trust(&c, "ann"), 0);
    assert_eq!(u::proven_points(&c, "ann"), NOVEL_POINTS);
}

#[test]
fn two_independent_contradicting_witnesses_void_and_cost_no_trust() {
    let (c, _d) = chain();
    let w = win(V2);
    score(&c, "a", &st("ann", 1), C, w, &m(&[("wifi.ap_count", 20)]), V2);
    score(&c, "b", &st("bob", 2), C, w + 1, &m(&[("wifi.ap_count", 90)]), V2 + 1);
    score(&c, "c", &st("cat", 3), C, w + 2, &m(&[("wifi.ap_count", 95)]), V2 + 2);
    u::release_due(&c, V2 + DECIDE_BY_EPOCHS);
    assert_eq!(status(&c, C, w, "wifi.ap_count"), "void");
    assert_eq!(u::proven_points(&c, "ann"), 0);
    assert_eq!(trust(&c, "ann"), 0, "a void is not misconduct");
    assert!(c.store.state_scan_prefix("v2strike:").is_empty());
    // One corroborating witness against two contradicting: not outnumbered, proven.
    let (c, _d) = chain();
    score(&c, "a", &st("ann", 1), C, w, &m(&[("wifi.ap_count", 20)]), V2);
    score(&c, "b", &st("bob", 2), C, w + 1, &m(&[("wifi.ap_count", 21)]), V2 + 1);
    score(&c, "c", &st("cat", 3), C, w + 2, &m(&[("wifi.ap_count", 95)]), V2 + 2);
    score(&c, "d", &st("dan", 4), C, w - 1, &m(&[("wifi.ap_count", 99)]), V2 + 3);
    u::release_due(&c, V2 + DECIDE_BY_EPOCHS);
    assert_eq!(status(&c, C, w, "wifi.ap_count"), "void", "2 contradict, 1 corroborates: outnumbered");
    let (c, _d) = chain();
    score(&c, "a", &st("ann", 1), C, w, &m(&[("wifi.ap_count", 20)]), V2);
    score(&c, "b", &st("bob", 2), C, w + 1, &m(&[("wifi.ap_count", 21)]), V2 + 1);
    score(&c, "e", &st("eve", 5), C, w + 2, &m(&[("wifi.ap_count", 19)]), V2 + 2);
    score(&c, "c", &st("cat", 3), C, w - 1, &m(&[("wifi.ap_count", 95)]), V2 + 3);
    score(&c, "d", &st("dan", 4), C, w - 2, &m(&[("wifi.ap_count", 99)]), V2 + 4);
    u::release_due(&c, V2 + DECIDE_BY_EPOCHS);
    assert_eq!(status(&c, C, w, "wifi.ap_count"), "proven", "2 and 2 do not outnumber");
    assert_eq!(trust(&c, "ann"), 2);
    assert_eq!(u::proven_points(&c, "bob"), VERIFY_POINTS);
}

// ── strikes ──

fn struck(v: &[(String, Verdict)]) -> bool { !v.is_empty() && v.iter().all(|(_, x)| *x == Verdict::Struck) }
fn kinds(c: &Chain, seat: &str) -> Vec<String> {
    strikes_of(c, seat).iter().flat_map(|s| s["kinds"].as_array().unwrap().iter().map(|k| k.as_str().unwrap().to_owned())).collect()
}

#[test]
fn strike_signature_reused_across_payloads() {
    use hone_types::LedgerEntry;
    let (c, _d) = chain();
    let w = win(V2);
    let seat = st("ann", 1);
    let mk = |metric_val: i64, epoch: u64| LedgerEntry::SensorSummary { sensor_id: "p1".into(), owner: seat.clone(), batch_hash: String::new(),
        cell: C.into(), window: w, metrics: m(&[("wifi.ap_count", metric_val)]), epoch, signed_by: seat.clone() };
    // The same message again at another epoch (epoch is not signed): a relay's replay, no strike.
    note_signature(&c, &mk(20, V2), Some("aa11"));
    note_signature(&c, &mk(20, V2 + 5), Some("aa11"));
    let (v, p) = score(&c, "p1", &seat, C, w, &m(&[("wifi.ap_count", 20)]), V2 + 5);
    assert!(!struck(&v) && p == NOVEL_POINTS);
    // The same signature on a different signed message: struck, pays nothing, evidence kept.
    note_signature(&c, &mk(33, V2), Some("aa11"));
    let (v, p) = score(&c, "p1", &seat, C, w, &m(&[("wifi.ap_count", 33)]), V2 + 6);
    assert!(struck(&v) && p == 0);
    assert_eq!(kinds(&c, &seat), vec!["signature_reuse"]);
    assert!(strikes_of(&c, &seat)[0]["evidence"]["signature_reuse"]["sig"].is_string());
}

#[test]
fn strike_copy_of_another_seats_report_but_not_inside_one_witness() {
    let (c, _d) = chain();
    let w = win(V2);
    let six = m(&[("wifi.ap_count", 23), ("ble.crowd", 14), ("wifi.rssi_p50", -61), ("wifi.rssi_max", -40), ("ble.distinct_devices", 31), ("subghz.433", 7)]);
    let cells = spread(3);
    let (_, p) = score(&c, "o", &st("orig", 1), &cells[0], w, &six, V2);
    assert_eq!(p, 6 * NOVEL_POINTS);
    // Same owner's other seat: duplicate, not a strike. Same values from a stranger elsewhere: copy.
    let (v, _) = score(&c, "o2", &st("orig", 2), &cells[0], w, &six, V2);
    assert!(!struck(&v));
    let (v, p) = score(&c, "cp", &st("copier", 3), &cells[1], w + 1, &six, V2 + 1);
    assert!(struck(&v) && p == 0);
    assert_eq!(kinds(&c, &st("copier", 3)), vec!["copy"]);
    assert_eq!(strikes(&c, &st("orig", 1)) + strikes(&c, &st("orig", 2)), 0);
    // Five identical metrics are within chance: not a copy.
    let five = m(&[("wifi.ap_count", 77), ("ble.crowd", 14), ("wifi.rssi_p50", -61), ("wifi.rssi_max", -40), ("ble.distinct_devices", 31)]);
    score(&c, "a", &st("a5", 4), &cells[0], w + 20, &five, V2 + 2);
    let (v, _) = score(&c, "b", &st("b5", 5), &cells[2], w + 21, &five, V2 + 3);
    assert!(!struck(&v));
}

#[test]
fn strike_physically_impossible_range_and_speed() {
    let (c, _d) = chain();
    let w = win(V2);
    let seat = st("ann", 1);
    let (v, p) = score(&c, "p", &seat, C, w, &m(&[("wifi.rssi_p50", 20)]), V2);
    assert!(struck(&v) && p == 0);
    let (v, _) = score(&c, "p", &seat, C, w + 1, &m(&[("wifi.ap_count", -4)]), V2 + 1);
    assert!(struck(&v), "a negative count");
    let (v, _) = score(&c, "p", &seat, C, w + 2, &m(&[("wifi.rssi_p50", -60), ("lora.snr_p50", -12)]), V2 + 2);
    assert!(!struck(&v), "plausible readings are fine");
    // Speed: Sydney is thousands of km from C, one window later.
    let far = latlng_cell(FAR.0, FAR.1);
    let (v, _) = score(&c, "p", &seat, &far, w + 3, &m(&[("wifi.ap_count", 8)]), V2 + 3);
    assert!(struck(&v));
    assert!(kinds(&c, &seat).iter().filter(|k| *k == "impossible").count() == 3);
    assert!(strikes_of(&c, &seat).iter().any(|s| s["evidence"]["speed"]["min_distance_m"].as_u64().is_some_and(|d| d > 270_000)));
    // A walk to the next street is fine.
    let (c, _d) = chain();
    let n = u::ring1(C);
    score(&c, "p", &seat, C, w, &m(&[("wifi.ap_count", 8)]), V2);
    let (v, _) = score(&c, "p", &seat, &n[0], w + 1, &m(&[("wifi.ap_count", 8)]), V2 + 1);
    assert!(!struck(&v));
}

#[test]
fn strike_gps_against_own_wifi_fingerprint() {
    let (c, _d) = chain();
    let w = win(V2);
    let tok = |a: i64| m(&[("wifi.ap_count", a), ("wifi.fp:aaaaaaaa", -45), ("wifi.fp:bbbbbbbb", -52)]);
    // Two owners establish where the tokens are.
    score(&c, "h1", &st("h1", 1), C, w, &tok(20), V2);
    score(&c, "h2", &st("h2", 2), C, w, &tok(21), V2);
    // A phone one street away hears the same access points: fine.
    let n = u::ring1(C);
    let (v, _) = score(&c, "ok", &st("near", 3), &n[0], w + 1, &tok(19), V2 + 1);
    assert!(!struck(&v));
    // A phone claiming to be in Sydney while hearing them: spoof.
    let far = latlng_cell(FAR.0, FAR.1);
    let (v, p) = score(&c, "sp", &st("spoof", 4), &far, w + 2, &tok(19), V2 + 2);
    assert!(struck(&v) && p == 0);
    assert_eq!(kinds(&c, &st("spoof", 4)), vec!["gps_spoof"]);
    // One known token alone is not enough evidence.
    let (v, _) = score(&c, "s2", &st("spoof2", 5), &far, w + 3, &m(&[("wifi.ap_count", 3), ("wifi.fp:aaaaaaaa", -45)]), V2 + 3);
    assert!(!struck(&v));
}

#[test]
fn three_strikes_in_thirty_days_block_the_seat_and_only_the_seat() {
    let (c, _d) = chain();
    let w = win(V2);
    let (bad, ok) = (st("ann", 1), st("ann", 2));
    for i in 0..3u64 {
        assert!(!blocked(&c, &bad, V2 + i));
        score(&c, "p", &bad, C, w + i, &m(&[("wifi.rssi_p50", 50)]), V2 + i);
    }
    assert_eq!(active_strikes(&c, &bad, V2 + 3), 3);
    assert!(blocked(&c, &bad, V2 + 3));
    // A fully valid report from the blocked seat pays nothing and adds no strike.
    let (v, p) = score(&c, "p", &bad, C, w + 10, &m(&[("wifi.ap_count", 12)]), V2 + 4);
    assert!(struck(&v) && p == 0);
    assert_eq!(strikes(&c, &bad), 3);
    // The owner's other seat is untouched, and so is its trust.
    let (v, p) = score(&c, "q", &ok, C, w + 11, &m(&[("wifi.ap_count", 12)]), V2 + 5);
    assert!(!struck(&v) && p == NOVEL_POINTS);
    assert_eq!(trust(&c, "ann"), 0);
    // Strikes expire after 30 days; the record stays.
    let later = V2 + 2 + STRIKE_WINDOW_EPOCHS;
    assert_eq!(active_strikes(&c, &bad, later - 1), 1, "the newest of the three is still inside the window");
    assert!(!blocked(&c, &bad, later - 1));
    assert_eq!(active_strikes(&c, &bad, V2 + 2 + STRIKE_WINDOW_EPOCHS + 1), 0);
    assert_eq!(strikes(&c, &bad), 3);
    let (v, p) = score(&c, "p", &bad, C, w + 5000, &m(&[("wifi.ap_count", 12)]), V2 + 3 + STRIKE_WINDOW_EPOCHS);
    assert!(!struck(&v) && p == NOVEL_POINTS, "the seat reports again after expiry");
}

#[test]
fn appeal_opens_by_owner_and_a_founder_removes_it_keeping_the_record() {
    let (c, _d) = chain();
    let w = win(V2);
    let bad = st("ann", 1);
    for i in 0..3u64 { score(&c, "p", &bad, C, w + i, &m(&[("wifi.rssi_p50", 50)]), V2 + i); }
    assert!(blocked(&c, &bad, V2 + 5));
    let id = strikes_of(&c, &bad)[0]["id"].as_str().unwrap().to_owned();
    assert!(apply_appeal(&c, &bad, &id, "open", "x", "mallory", V2 + 6).is_err(), "only the owner");
    assert!(apply_appeal(&c, &bad, "nope", "open", "x", "ann", V2 + 6).is_err());
    apply_appeal(&c, &bad, &id, "open", "my phone was in a faraday bag", "ann", V2 + 6).unwrap();
    assert!(apply_appeal(&c, &bad, &id, "open", "again", "ann", V2 + 7).is_err(), "one open appeal");
    assert!(blocked(&c, &bad, V2 + 7), "an open appeal still counts");
    assert!(apply_appeal(&c, &bad, &id, "remove", "", "ann", V2 + 8).is_err(), "the owner cannot rule");
    apply_appeal(&c, &bad, &id, "remove", "agreed", "josh", V2 + 8).unwrap();
    assert!(!blocked(&c, &bad, V2 + 9));
    assert_eq!(active_strikes(&c, &bad, V2 + 9), 2);
    let s = strikes_of(&c, &bad).into_iter().find(|s| s["id"] == id.as_str()).unwrap();
    assert_eq!(s["status"], "removed");
    assert_eq!(s["appeal"]["ruling"]["by"], "josh");
    assert_eq!(s["evidence"]["out_of_range"][0], "wifi.rssi_p50=50", "the evidence stays");
    // A rejected appeal returns the strike to active.
    let id2 = strikes_of(&c, &bad)[1]["id"].as_str().unwrap().to_owned();
    apply_appeal(&c, &bad, &id2, "open", "r", "ann", V2 + 10).unwrap();
    apply_appeal(&c, &bad, &id2, "reject", "no", "natoshisakamoto", V2 + 11).unwrap();
    assert_eq!(active_strikes(&c, &bad, V2 + 12), 2);
    assert!(apply_appeal(&c, &bad, &id2, "open", "r", "ann", V2 + 12).is_ok(), "may appeal again after a ruling");
    assert!(apply_appeal(&c, &bad, &id, "open", "r", "ann", V2 - 1).is_err());
}

// ── fresh start ──

#[test]
fn fresh_start_resets_every_owner_once_with_a_record_and_strikes_start_clean() {
    let (c, _d) = chain();
    c.store.state_set("utrust:ann", b"-995").unwrap();
    c.store.state_set("utrust:bob", b"37").unwrap();
    c.store.state_set("utrust:zero", b"0").unwrap();
    u::release_due(&c, V2 - 1);
    assert_eq!(trust(&c, "ann"), -995, "nothing before the epoch");
    assert!(c.store.state_get("v2_reset_done").is_none());
    u::release_due(&c, V2);
    assert_eq!((trust(&c, "ann"), trust(&c, "bob")), (0, 0));
    let r = u::get_json(&c, "utrust_reset:ann").unwrap();
    assert_eq!((r["from"].as_i64(), r["to"].as_i64(), r["epoch"].as_u64()), (Some(-995), Some(0), Some(V2)));
    assert!(u::get_json(&c, "utrust_reset:bob").is_some());
    c.store.state_set("utrust:ann", b"-3").unwrap();
    u::release_due(&c, V2 + 1);
    assert_eq!(trust(&c, "ann"), -3, "runs once");
    // josh's earlier reset record is kept inside the new one.
    let (c, _d) = chain();
    c.store.state_set("utrust:josh", b"-995").unwrap();
    u::release_due(&c, 370_000 + 1);
    assert_eq!(trust(&c, "josh"), 0);
    c.store.state_set("utrust:josh", b"-8").unwrap();
    u::release_due(&c, V2);
    let r = u::get_json(&c, "utrust_reset:josh").unwrap();
    assert_eq!(r["from"], -8);
    assert_eq!(r["previous"]["from"], -995);
    // No device is blocked on day one, and old voids never became strikes.
    assert!(c.store.state_scan_prefix("v2strike:").is_empty());
}

// ── calibration ──

#[test]
fn calibration_learns_a_fixed_model_offset_and_the_disagreement_stops() {
    let (c, _d) = chain();
    let cells = spread(14);
    let w = win(V2);
    // Model "aa" reads about 18 dB hotter than model "bb" (a hardware offset, not a lie).
    let rep = |model: &str, v: i64| m(&[("wifi.rssi_p50", v), (&format!("dev.model:{model}"), 1)]);
    let mut verdicts = vec![];
    for (i, cell) in cells.iter().enumerate().take(13) {
        let (va, vb) = (-60 - (i as i64 % 3), -78 - (i as i64 % 3));
        let e = V2 + i as u64;
        score(&c, "a", &st(&format!("a{i}"), 100 + i as u64), cell, w + 10 * i as u64, &rep("aa", va), e);
        let (v, _) = score(&c, "b", &st(&format!("b{i}"), 200 + i as u64), cell, w + 10 * i as u64 + 1, &rep("bb", vb), e);
        verdicts.push(v[0].1.clone());
    }
    assert_eq!(verdicts[0], Verdict::Contradict, "before learning an 18 dB gap exceeds the 12 dB band");
    assert!(verdicts[3..].iter().all(|v| *v == Verdict::Verify), "after learning the two models agree: {verdicts:?}");
    let (oa, ob) = (u::get_json(&c, "v2cal:wifi.rssi_p50:aa"), 0);
    let _ = (oa, ob);
    let off = |md: &str| String::from_utf8(c.store.state_get(&format!("v2cal:wifi.rssi_p50:{md}")).unwrap()).unwrap().parse::<i64>().unwrap();
    assert!(off("aa") > 0 && off("bb") < 0 && (off("aa") - off("bb") - 18_000).abs() < 3_000, "offsets {} {}", off("aa"), off("bb"));
    // Same-model or unknown-model reports never learn anything.
    let before = c.store.state_scan_prefix("v2cal:").len();
    score(&c, "x", &st("x1", 300), &cells[13], w + 500, &rep("aa", -60), V2 + 20);
    score(&c, "y", &st("y1", 301), &cells[13], w + 501, &m(&[("wifi.rssi_p50", -90)]), V2 + 21);
    assert_eq!(c.store.state_scan_prefix("v2cal:").len(), before);
    // A real contradiction (50 dB) is far beyond any model offset and teaches nothing.
    let off_before = off("bb");
    score(&c, "x", &st("x2", 302), &cells[12], w + 900, &rep("aa", -40), V2 + 22);
    score(&c, "y", &st("y2", 303), &cells[12], w + 901, &rep("bb", -100), V2 + 23);
    assert_eq!(off("bb"), off_before);
}

#[test]
fn appeal_entry_and_scores_are_deterministic_across_nodes() {
    // Same entries applied to two chains give identical v2 state.
    let run = || {
        let (c, d) = chain();
        let w = win(V2);
        let cells = spread(4);
        for i in 0..4u64 {
            score(&c, "a", &st(&format!("a{i}"), i), &cells[i as usize], w + i, &m(&[("wifi.ap_count", 20 + i as i64), ("wifi.rssi_p50", if i == 3 { 70 } else { -60 })]), V2 + i);
            score(&c, "b", &st(&format!("b{i}"), 10 + i), &cells[i as usize], w + i + 1, &m(&[("wifi.ap_count", 21 + i as i64)]), V2 + i);
        }
        u::release_due(&c, V2 + DECIDE_BY_EPOCHS + 10);
        let mut all: Vec<(String, Vec<u8>)> = c.store.state_scan_prefix("v2");
        all.extend(c.store.state_scan_prefix("uclaim:"));
        drop(d);
        all
    };
    assert_eq!(run(), run());
}

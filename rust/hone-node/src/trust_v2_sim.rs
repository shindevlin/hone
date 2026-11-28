//! Adversarial simulations for trust v2. These pin what an attacker can and cannot get out of
//! the chain today; a later version must do at least as well on every bound here (and flip
//! `known_gap_*` when it closes the gap). All inputs are on-chain data only.
use crate::trust_v2::*;
use crate::trust_v2_tests::*;
use crate::usefulness::{self as u, score, trust, DECIDE_BY_EPOCHS, NOVEL_POINTS};

fn kinds_of(c: &crate::chain::Chain, seat: &str) -> Vec<String> {
    strikes_of(c, seat).iter().flat_map(|s| s["kinds"].as_array().unwrap().iter().map(|k| k.as_str().unwrap().to_owned())).collect()
}

/// Sybil farm: 300 accounts in one building (one Wi-Fi fingerprint) next to 2 honest phones.
/// The farm earns one claim's worth, is never struck, and cannot void an honest claim.
#[test]
fn sybil_farm_earns_one_claim_and_voids_nothing() {
    let (c, _d) = chain();
    let w = win(V2);
    let cells = spread(2);
    let fp = [("wifi.fp:f0f0f0f0", -41), ("wifi.fp:f1f1f1f1", -57)];
    let farm = |i: u64, ap: i64| {
        let mut x = m(&[("wifi.ap_count", ap)]);
        x.extend(fp.iter().map(|(k, v)| (k.to_string(), *v)));
        (st(&format!("farm{i}"), 1000 + i), x)
    };
    let mut farm_pts = 0;
    for i in 0..300u64 {
        let (seat, x) = farm(i, 40);
        farm_pts += score(&c, "f", &seat, &cells[0], w + (i % 5), &x, V2 + i / 50).1;
    }
    assert_eq!(farm_pts, NOVEL_POINTS, "bound: one witness, one claim");
    // The farm contradicts an honest claim from the honest cell: one witness, no void.
    score(&c, "h1", &st("honest1", 1), &cells[1], w + 10, &m(&[("wifi.ap_count", 12)]), V2 + 10);
    for i in 0..300u64 {
        let (seat, x) = farm(i, 99);
        score(&c, "f", &seat, &cells[1], w + 8 + (i % 5), &x, V2 + 11 + i / 50);
    }
    score(&c, "h2", &st("honest2", 2), &cells[1], w + 12, &m(&[("wifi.ap_count", 13)]), V2 + 20);
    u::release_due(&c, V2 + DECIDE_BY_EPOCHS + 100);
    assert_eq!(status(&c, &cells[1], w + 10, "wifi.ap_count"), "proven");
    assert_eq!(u::proven_points(&c, "honest1"), NOVEL_POINTS);
    for i in 0..300u64 { assert_eq!(strikes(&c, &st(&format!("farm{i}"), 1000 + i)), 0, "owning many devices is never punished"); }
}

/// GPS spoofer: claims far-away cells while hearing a known home's Wi-Fi. Pays nothing and is
/// blocked on the third report; the honest owners who established the tokens are untouched.
#[test]
fn gps_spoofer_pays_nothing_and_is_blocked_on_the_third_report() {
    let (c, _d) = chain();
    let w = win(V2);
    let tok = |a: i64| m(&[("wifi.ap_count", a), ("wifi.fp:c1c1c1c1", -44), ("wifi.fp:c2c2c2c2", -63)]);
    score(&c, "h1", &st("h1", 1), C, w, &tok(30), V2);
    score(&c, "h2", &st("h2", 2), C, w + 1, &tok(31), V2);
    let spoof = st("spoofer", 9);
    let far = [latlng_cell(48.85, 2.35), latlng_cell(35.68, 139.69), latlng_cell(-33.86, 151.21)];
    let mut paid = 0;
    for (i, f) in far.iter().enumerate() {
        paid += score(&c, "s", &spoof, f, w + 100 * (i as u64 + 1), &tok(30 + i as i64), V2 + 1 + i as u64).1;
    }
    assert_eq!(paid, 0);
    assert_eq!(strikes(&c, &spoof), 3);
    assert!(blocked(&c, &spoof, V2 + 5));
    assert_eq!(strikes(&c, &st("h1", 1)) + strikes(&c, &st("h2", 2)), 0);
}

/// Replay ring: 12 seats of 12 owners, spread over the area, copy one honest seat's 6-metric
/// reports. Every copy is struck and paid 0; the original keeps its pay.
#[test]
fn replay_ring_is_struck_and_paid_nothing() {
    let (c, _d) = chain();
    let w = win(V2);
    let cells = spread(14);
    let report = |k: i64| m(&[("wifi.ap_count", 20 + k), ("ble.crowd", 11 + k), ("wifi.rssi_p50", -60 - k), ("wifi.rssi_max", -41 - k), ("ble.distinct_devices", 30 + k), ("subghz.433", 4 + k)]);
    let orig_pts = score(&c, "o", &st("origin", 1), &cells[0], w, &report(0), V2).1;
    assert_eq!(orig_pts, 6 * NOVEL_POINTS);
    let mut ring_pts = 0;
    for i in 0..12u64 {
        ring_pts += score(&c, "r", &st(&format!("ring{i}"), 50 + i), &cells[1 + i as usize], w + 1 + i, &report(0), V2 + 2 + i).1;
    }
    assert_eq!(ring_pts, 0);
    for i in 0..12u64 { assert_eq!(kinds_of(&c, &st(&format!("ring{i}"), 50 + i)), vec!["copy"]); }
    assert_eq!(strikes(&c, &st("origin", 1)), 0);
    u::release_due(&c, V2 + DECIDE_BY_EPOCHS + 20);
    assert_eq!(u::proven_points(&c, "origin"), 6 * NOVEL_POINTS);
}

/// Colluding pair: two separate witnesses that contradict every honest claim, always together,
/// always outvoted. After COLLUDE_MIN_CLAIMS claims each seat has a strike; honest voters have
/// none and every honest claim is paid.
#[test]
fn colluding_pair_is_struck_after_many_claims_and_honest_voters_are_not() {
    let (c, _d) = chain();
    let w0 = win(V2);
    let cells = spread(12);
    let (hx, c1, c2, x, y) = (st("honest", 1), st("corr1", 2), st("corr2", 3), st("colA", 4), st("colB", 5));
    let n = COLLUDE_MIN_CLAIMS as usize;
    for i in 0..n {
        let (w, e, cell) = (w0 + 10 * i as u64, V2 + i as u64, &cells[i]);
        score(&c, "h", &hx, cell, w, &m(&[("wifi.ap_count", 20)]), e);
        score(&c, "c1", &c1, cell, w + 1, &m(&[("wifi.ap_count", 21)]), e);
        score(&c, "c2", &c2, cell, w + 2, &m(&[("wifi.ap_count", 19)]), e);
        score(&c, "x", &x, cell, w - 1, &m(&[("wifi.ap_count", 95)]), e);
        score(&c, "y", &y, cell, w - 2, &m(&[("wifi.ap_count", 96)]), e);
        if i + 1 < n { assert_eq!(strikes(&c, &x) + strikes(&c, &y), 0, "not before the last claim"); }
    }
    u::release_due(&c, V2 + n as u64 + DECIDE_BY_EPOCHS);
    for i in 0..n { assert_eq!(status(&c, &cells[i], w0 + 10 * i as u64, "wifi.ap_count"), "proven"); }
    assert_eq!(u::proven_points(&c, "honest"), n as u64 * NOVEL_POINTS);
    assert_eq!((strikes(&c, &x), strikes(&c, &y)), (1, 1));
    assert_eq!(kinds_of(&c, &x), vec!["collusion"]);
    assert_eq!(strikes_of(&c, &x)[0]["evidence"]["outvoted_together"], COLLUDE_MIN_CLAIMS);
    for s in [&hx, &c1, &c2] { assert_eq!(strikes(&c, s), 0); }
    assert!(!blocked(&c, &x, V2 + 5000), "one strike does not block");
}

/// Honest dissent is not collusion: two independent contradictors who disagree with the
/// majority on a few claims, then agree, are never struck.
#[test]
fn occasional_honest_dissent_is_not_collusion() {
    let (c, _d) = chain();
    let w0 = win(V2);
    let cells = spread(12);
    let (hx, c1, c2, x, y) = (st("honest", 1), st("corr1", 2), st("corr2", 3), st("dissA", 4), st("dissB", 5));
    for i in 0..10usize {
        let (w, e, cell) = (w0 + 10 * i as u64, V2 + i as u64, &cells[i]);
        score(&c, "h", &hx, cell, w, &m(&[("wifi.ap_count", 20)]), e);
        score(&c, "c1", &c1, cell, w + 1, &m(&[("wifi.ap_count", 21)]), e);
        score(&c, "c2", &c2, cell, w + 2, &m(&[("wifi.ap_count", 19)]), e);
        let (ax, ay) = if i < 3 { (95, 96) } else { (20, 21) };
        score(&c, "x", &x, cell, w - 1, &m(&[("wifi.ap_count", ax)]), e);
        score(&c, "y", &y, cell, w - 2, &m(&[("wifi.ap_count", ay)]), e);
    }
    u::release_due(&c, V2 + 10 + DECIDE_BY_EPOCHS);
    assert_eq!(strikes(&c, &x) + strikes(&c, &y), 0);
    assert_eq!(trust(&c, "dissA"), 0);
}

/// KNOWN GAP (later versions must beat): accounts that physically spread over distinct windows
/// and fabricate unrelated Wi-Fi tokens look like independent witnesses, so they can
/// corroborate each other's claim. Reference stations / HONE Max anchors are the fix. When a
/// version closes it, change this test to assert the farm earns at most one claim.
#[test]
fn known_gap_fabricated_fingerprints_pass_as_independent() {
    let (c, _d) = chain();
    let w = win(V2);
    let fake = |i: u64| m(&[("wifi.ap_count", 20), (&format!("wifi.fp:{i:08x}"), -50), (&format!("wifi.fp:{:08x}", i + 500), -60)]);
    score(&c, "f", &st("farm0", 0), C, w, &fake(0), V2);
    for i in 1..3u64 { score(&c, "f", &st(&format!("farm{i}"), i), C, w + i, &fake(i), V2 + i); }
    u::release_due(&c, V2 + DECIDE_BY_EPOCHS);
    assert_eq!(u::proven_points(&c, "farm1"), u::VERIFY_POINTS, "today: fake independents are paid as corroborators");
}

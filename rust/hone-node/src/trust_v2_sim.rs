//! Adversarial simulations for trust v2. Each test pins what an attacker gets out of the chain
//! today; a later version must do at least as well on every bound here.
//!
//! Known gaps (not asserted, so a later version can close them):
//! - a building farm that never establishes a home cell and sends no Wi-Fi fingerprint can be
//!   one witness per 15-minute window (place links are same-window only);
//! - N colluding, independent-looking witnesses void a claim that has fewer than N
//!   independent corroborators (a collusion pattern is only ever recorded);
//! - equivocation, out-of-range values, GPS against the fingerprint and collusion are flags
//!   only (see `STRIKE_KINDS`): a seat doing only those earns nothing but is never blocked;
//! - the phone model (`dev.model:*`) and the Wi-Fi fingerprint are the phone's own claims.
use crate::trust_v2::*;
use crate::trust_v2_tests::{chain, m, rich, spread, st, status, win, cell_at, sydney, nstrikes, flag_kinds, C, PM, V2};
use crate::usefulness::{self as u, score, trust, Verdict, DECIDE_BY_EPOCHS, NOVEL_POINTS};

/// Score with the seat as its own sensor id (sensor ids are global keys).
fn sc(c: &crate::chain::Chain, seat: &str, cell: &str, w: u64, metrics: &std::collections::BTreeMap<String, i64>, e: u64) -> (Vec<(String, Verdict)>, u64) {
    score(c, seat, seat, cell, w, metrics, e)
}

#[test]
fn sybil_farm_in_one_building_cannot_void_or_vouch() {
    let (c, _d) = chain();
    let cells = spread(6);
    let farm: Vec<String> = (0..20).map(|i| st(&format!("sybil{i}"), 1)).collect();
    let building = &cells[5];
    // The farm lives in one building for three days (home cells established).
    for day in 0..3u64 {
        let e = V2 + day * 2_880;
        for (i, s) in farm.iter().enumerate() { sc(&c, s, building, win(e) + (i as u64 % 4), &m(&[("ble.crowd", 40)]), e); }
    }
    let e0 = V2 + 3 * 2_880;
    // (Before their homes were established they could vouch for each other: a known gap.)
    u::release_due(&c, e0);
    let before = trust(&c, "sybil0");
    let fp = [("wifi.fp:aa00aa00", -40), ("wifi.fp:bb00bb00", -48), ("wifi.fp:cc00cc00", -61)];
    let mut farm_pts = 0;
    // Attack: claim to be at five honest phones' cells and contradict them, staggering windows.
    for (k, cell) in cells[..5].iter().enumerate() {
        let e = e0 + k as u64 * 10;
        let w = win(e);
        sc(&c, &st(&format!("honest{k}"), 1), cell, w, &m(&[(PM, 50)]), e);
        for (i, s) in farm.iter().enumerate() {
            let mut r = m(&fp);
            r.insert(PM.into(), 300);
            farm_pts += sc(&c, s, cell, w + 1 + (i as u64 % 2), &r, e).1;
        }
    }
    // Self-vouching: one member claims, the others corroborate in staggered windows.
    let ev = e0 + 100;
    let wv = win(ev);
    farm_pts += sc(&c, &farm[0], building, wv, &m(&[(PM, 80)]), ev).1;
    for (i, s) in farm.iter().enumerate().skip(1) { farm_pts += sc(&c, s, building, wv - 2 + (i as u64 % 5), &m(&[(PM, 80)]), ev).1; }
    u::release_due(&c, ev + DECIDE_BY_EPOCHS);
    for (k, cell) in cells[..5].iter().enumerate() {
        assert_eq!(status(&c, cell, win(e0 + k as u64 * 10), PM), "proven", "honest claim {k}");
    }
    // The members are one witness among themselves (home links between voters): at most one.
    assert!(trust(&c, "sybil0") <= before + 1, "the farm vouches for itself as one witness at most");
    assert!(farm_pts <= NOVEL_POINTS, "farm earned {farm_pts}: at most its one own novel claim");
    for k in 0..5 { assert_eq!(nstrikes(&c, &st(&format!("honest{k}"), 1)), 0); }
}

#[test]
fn gps_spoofer_touring_the_world_earns_at_most_its_first_place() {
    let (c, _d) = chain();
    let s = st("spoofer", 1);
    let tour = [cell_at(51.5, -0.12), sydney(), cell_at(40.7, -74.0), cell_at(35.7, 139.7), cell_at(-33.9, 18.4), C.to_owned()];
    let w = win(V2);
    let mut pts = 0;
    for (i, cell) in tour.iter().enumerate() {
        pts += sc(&c, &s, cell, w + i as u64, &m(&[(PM, 40 + i as i64 * 30)]), V2 + i as u64).1;
    }
    // Each impossible jump is a strike: three block the seat, and the rest of the tour earns nothing.
    assert_eq!(nstrikes(&c, &s), 3, "blocked after three jumps");
    assert!(blocked(&c, &s, V2 + 4));
    assert!(flag_kinds(&c, "spoofer").is_empty(), "travel is a strike, not a flag");
    // Bound: at most the first place (its claim pays only if later corroborated).
    assert!(pts <= NOVEL_POINTS, "spoofer earned {pts}");
}

#[test]
fn replay_ring_earns_nothing() {
    let (c, _d) = chain();
    let cells = spread(4);
    let honest = st("honest", 1);
    let w = win(V2);
    let mut reports = vec![];
    for k in 0..9u64 {
        let mut r = rich();
        r.insert("wifi.ap_count".into(), 17 + k as i64);
        sc(&c, &honest, &cells[0], w + k, &r, V2 + k);
        reports.push(r);
    }
    let mut ring_pts = 0;
    for (i, r) in reports.iter().enumerate() {
        let seat = st(&format!("ring{}", i % 3), 1);
        ring_pts += sc(&c, &seat, &cells[1 + i % 3], w + 20 + i as u64, r, V2 + 300 + i as u64).1;
    }
    assert_eq!(ring_pts, 0);
    // Each ordered copy is a strike: three per ring seat, so each is blocked; nothing is flagged.
    for i in 0..3 {
        let seat = st(&format!("ring{i}"), 1);
        assert_eq!(nstrikes(&c, &seat), 3);
        assert!(strikes_of(&c, &seat).iter().all(|k| k["kinds"] == serde_json::json!(["copy"])));
        assert!(blocked(&c, &seat, V2 + 400));
        assert!(flag_kinds(&c, &format!("ring{i}")).is_empty());
    }
    assert!(flag_kinds(&c, "honest").is_empty());
    assert!(nstrikes(&c, &honest) == 0);
}

#[test]
fn colluding_group_is_recorded_when_outvoted() {
    let (c, _d) = chain();
    let n = 3 * COLLUDE_MIN_CLAIMS as usize;
    let cells = spread(n);
    let group: Vec<String> = ["x", "y", "z"].iter().map(|o| st(o, 1)).collect();
    for (i, cell) in cells.iter().enumerate() {
        let e = V2 + i as u64 * 2_000;
        let w = win(e);
        sc(&c, &st(&format!("h{i}"), 1), cell, w, &m(&[(PM, 50)]), e);
        for (j, dw) in [1u64, 2, 0].iter().enumerate() {
            // three independent honest corroborators (w+1, w+2, w-1)
            let ww = if *dw == 0 { w - 1 } else { w + dw };
            sc(&c, &st(&format!("v{i}_{j}"), 1), cell, ww, &m(&[(PM, 51)]), e);
        }
        for (j, s) in group.iter().enumerate() { sc(&c, s, cell, [w + 1, w + 2, w - 2][j], &m(&[(PM, 140)]), e); }
        u::release_due(&c, e + DECIDE_BY_EPOCHS);
        assert_eq!(status(&c, cell, w, PM), "proven");
    }
    for o in ["x", "y", "z"] { assert_eq!(flag_kinds(&c, o), ["collusion_pattern"; 3]); }
    assert!(c.store.state_scan_prefix("v2strike:").is_empty());
    for i in 0..n { assert!(flag_kinds(&c, &format!("h{i}")).is_empty() && flag_kinds(&c, &format!("v{i}_0")).is_empty()); }
}

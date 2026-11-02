//! HONE Passage — condition passports for goods in transit.
//!
//! Turns puck readings (temperature, humidity, optional CO₂ and a mold-gas index) into a
//! *condition passport*: a compact, deterministic summary with a mold-risk score whose
//! SHA-256 is anchored on chain when the passage closes (`PassageClose.passport_hash`).
//!
//! The score is a **risk screen**, not a lab result. It flags the conditions under which
//! green coffee (and similar dry commodities) grows mold: long stretches of humid air,
//! condensation ("container rain"), and the CO₂ / volatile-gas rise of active mold. The
//! thresholds are starting points to be calibrated against lab tests (e.g. ochratoxin A)
//! on real shipments.
//!
//! Determinism: the passport holds only integers (tenths) and strings, and inputs are
//! sorted, so the same readings always give the same hash on any machine.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub mod bench;
pub mod sim;
pub mod wire;

/// Bump when the scoring rules change; it is part of the passport (and so of its hash).
pub const MODEL_VERSION: &str = "passage-risk-0.2";

/// Motion (RMS milli-g) at or above this counts as moving (truck, ship roll, handling).
pub const MOVING_MG: f32 = 15.0;

/// One puck reading.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Reading {
    /// Unix time, seconds.
    pub t: u64,
    /// sensor_id of the puck.
    pub puck: String,
    pub temp_c: f32,
    /// Relative humidity, percent.
    pub rh: f32,
    #[serde(default)]
    pub co2_ppm: Option<f32>,
    /// Mold-gas index from the gas sensor's classifier (0–100), if fitted.
    #[serde(default)]
    pub gas_index: Option<f32>,
    /// Container wall temperature from the contact probe in the magnet base.
    #[serde(default)]
    pub wall_temp_c: Option<f32>,
    /// Motion over the sample interval, RMS milli-g.
    #[serde(default)]
    pub motion_mg: Option<f32>,
    /// Record flags (`wire::rec`): door, tamper, mounted, faults.
    #[serde(default)]
    pub flags: u16,
}

/// Scoring thresholds. Defaults are conservative starting points for green coffee.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Thresholds {
    /// Air above this RH keeps beans near the moisture at which mold can grow
    /// (equilibrium RH ~70% ≈ water activity 0.70).
    pub rh_risk: f32,
    /// RH at or above this counts as condensation.
    pub rh_condense: f32,
    /// A CO₂ rise over the puck's own baseline at least this large ...
    pub co2_rise_ppm: f32,
    /// ... sustained at least this long counts as biological activity.
    pub co2_sustain_s: u64,
    /// A mold-gas index this far above baseline counts as an anomaly.
    pub gas_rise: f32,
    /// Window for "surface cooled below the earlier air's dew point".
    pub condense_window_s: u64,
}

impl Default for Thresholds {
    fn default() -> Self {
        Thresholds {
            rh_risk: 70.0,
            rh_condense: 95.0,
            co2_rise_ppm: 400.0,
            co2_sustain_s: 6 * 3600,
            gas_rise: 25.0,
            condense_window_s: 3 * 3600,
        }
    }
}

/// Integer summary (values ×10 where noted) so the passport hash is deterministic.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Summary {
    pub readings: u64,
    pub from_t: u64,
    pub to_t: u64,
    pub max_rh_x10: i32,
    pub mean_rh_x10: i32,
    pub min_temp_x10: i32,
    pub max_temp_x10: i32,
    /// Hours spent above `rh_risk`, ×10 (summed across pucks, then averaged per puck).
    pub humid_hours_x10: u32,
    pub condensation_events: u32,
    /// Largest sustained CO₂ rise over baseline, ppm (0 if none qualified).
    pub co2_rise_ppm: i32,
    pub gas_anomalies: u32,
    /// Hours the wall sat at or below the air's dew point (water forming on it), ×10, per puck.
    pub wall_wet_hours_x10: u32,
    /// Hours spent moving (motion ≥ MOVING_MG), ×10, per puck.
    pub moving_hours_x10: u32,
    /// Integrity (not scored): door/light openings, case openings, and times a
    /// magnet-mounted puck was taken off the steel.
    pub door_events: u32,
    pub tamper_events: u32,
    pub removals: u32,
}

/// The condition passport for one passage.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Passport {
    pub passage_id: String,
    pub lot_ref: String,
    pub model_version: String,
    pub pucks: Vec<String>,
    /// SensorDataCommit batch hashes covered by this passport (sorted, unique).
    pub batch_hashes: Vec<String>,
    pub summary: Summary,
    /// 0 (no risk seen) .. 100.
    pub score: u8,
    /// "low" | "watch" | "high". Advisory; the on-chain verdict is chosen by whoever closes.
    pub risk_band: String,
}

/// Dew point (°C) by the Magnus formula.
pub fn dew_point_c(temp_c: f32, rh: f32) -> f32 {
    let (a, b) = (17.62_f32, 243.12_f32);
    let rh = rh.clamp(1.0, 100.0);
    let gamma = (rh / 100.0).ln() + a * temp_c / (b + temp_c);
    b * gamma / (a - gamma)
}

fn x10(v: f32) -> i32 { (v * 10.0).round() as i32 }

fn median(mut v: Vec<f32>) -> Option<f32> {
    if v.is_empty() { return None; }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    Some(v[v.len() / 2])
}

/// Per-puck findings.
#[derive(Default)]
struct PuckFindings {
    humid_s: u64,
    condensation: u32,
    co2_rise: f32,
    gas_anomalies: u32,
    wall_wet_s: u64,
    moving_s: u64,
    door: u32,
    tamper: u32,
    removals: u32,
}

fn wall_wet(r: &Reading) -> bool {
    matches!(r.wall_temp_c, Some(w) if w <= dew_point_c(r.temp_c, r.rh))
}

/// Rising edges of a per-reading condition.
fn edges(rs: &[&Reading], f: impl Fn(&Reading) -> bool) -> u32 {
    let mut n = 0;
    let mut prev = false;
    for r in rs {
        let now = f(r);
        if now && !prev {
            n += 1;
        }
        prev = now;
    }
    n
}

fn score_puck(rs: &[&Reading], th: &Thresholds) -> PuckFindings {
    let mut f = PuckFindings::default();
    // Humid time: sum the gaps between consecutive readings while RH is high (gaps capped
    // at 2 h so a puck that slept does not count missing time).
    for w in rs.windows(2) {
        let gap = (w[1].t.saturating_sub(w[0].t)).min(2 * 3600);
        if w[0].rh >= th.rh_risk {
            f.humid_s += gap;
        }
        if wall_wet(w[0]) {
            f.wall_wet_s += gap;
        }
        if matches!(w[0].motion_mg, Some(m) if m >= MOVING_MG) {
            f.moving_s += gap;
        }
    }
    use crate::wire::rec;
    f.door = edges(rs, |r| r.flags & rec::DOOR != 0);
    f.tamper = edges(rs, |r| r.flags & rec::TAMPER != 0);
    // A removal is mounted -> not mounted; a puck that was never mounted has none.
    f.removals = edges(rs, |r| r.flags & rec::MOUNTED == 0).saturating_sub(u32::from(rs.first().is_some_and(|r| r.flags & rec::MOUNTED == 0)));
    // Condensation: rising edges of (RH at the condensation threshold) or (the container wall
    // at or below the air's dew point) or (temperature at or below the dew point of any
    // reading in the preceding window).
    let mut in_event = false;
    for (i, r) in rs.iter().enumerate() {
        let mut condensing = r.rh >= th.rh_condense || wall_wet(r);
        if !condensing {
            for prev in rs[..i].iter().rev() {
                if r.t.saturating_sub(prev.t) > th.condense_window_s { break; }
                if r.temp_c <= dew_point_c(prev.temp_c, prev.rh) { condensing = true; break; }
            }
        }
        if condensing && !in_event { f.condensation += 1; }
        in_event = condensing;
    }
    // CO₂: baseline is the median of the first six CO₂ readings; count the largest rise that
    // stays above baseline + threshold for at least `co2_sustain_s`.
    let co2: Vec<(u64, f32)> = rs.iter().filter_map(|r| r.co2_ppm.map(|c| (r.t, c))).collect();
    if let Some(base) = median(co2.iter().take(6).map(|x| x.1).collect()) {
        let mut start: Option<u64> = None;
        let mut peak = 0.0_f32;
        for &(t, c) in &co2 {
            if c >= base + th.co2_rise_ppm {
                let s = *start.get_or_insert(t);
                peak = peak.max(c - base);
                if t.saturating_sub(s) >= th.co2_sustain_s { f.co2_rise = f.co2_rise.max(peak); }
            } else {
                start = None;
                peak = 0.0;
            }
        }
    }
    // Mold-gas index: rising edges above baseline + threshold.
    let gas: Vec<f32> = rs.iter().filter_map(|r| r.gas_index).collect();
    if let Some(base) = median(gas.iter().take(6).copied().collect()) {
        let mut above = false;
        for g in gas {
            let now = g >= base + th.gas_rise;
            if now && !above { f.gas_anomalies += 1; }
            above = now;
        }
    }
    f
}

/// Build the passport. Readings may arrive in any order and from several pucks.
pub fn build_passport(
    passage_id: &str,
    lot_ref: &str,
    readings: &[Reading],
    batch_hashes: &[String],
    th: &Thresholds,
) -> Passport {
    let mut sorted: Vec<&Reading> = readings.iter().collect();
    sorted.sort_by(|a, b| (a.puck.as_str(), a.t).cmp(&(b.puck.as_str(), b.t)));
    let mut pucks: Vec<String> = sorted.iter().map(|r| r.puck.clone()).collect();
    pucks.dedup();

    let mut s = Summary { readings: sorted.len() as u64, ..Default::default() };
    if !sorted.is_empty() {
        s.from_t = sorted.iter().map(|r| r.t).min().unwrap_or(0);
        s.to_t = sorted.iter().map(|r| r.t).max().unwrap_or(0);
        let rh_sum: f64 = sorted.iter().map(|r| r.rh as f64).sum();
        s.mean_rh_x10 = (rh_sum * 10.0 / sorted.len() as f64).round() as i32;
        s.max_rh_x10 = sorted.iter().map(|r| x10(r.rh)).max().unwrap_or(0);
        s.min_temp_x10 = sorted.iter().map(|r| x10(r.temp_c)).min().unwrap_or(0);
        s.max_temp_x10 = sorted.iter().map(|r| x10(r.temp_c)).max().unwrap_or(0);
    }

    let mut humid_s_total = 0u64;
    let mut wall_wet_s_total = 0u64;
    let mut moving_s_total = 0u64;
    let mut co2_rise = 0.0_f32;
    for p in &pucks {
        let rs: Vec<&Reading> = sorted.iter().copied().filter(|r| &r.puck == p).collect();
        let f = score_puck(&rs, th);
        humid_s_total += f.humid_s;
        wall_wet_s_total += f.wall_wet_s;
        moving_s_total += f.moving_s;
        s.door_events += f.door;
        s.tamper_events += f.tamper;
        s.removals += f.removals;
        s.condensation_events += f.condensation;
        s.gas_anomalies += f.gas_anomalies;
        co2_rise = co2_rise.max(f.co2_rise);
    }
    let per_puck_humid_h = if pucks.is_empty() { 0.0 } else { humid_s_total as f64 / 3600.0 / pucks.len() as f64 };
    s.humid_hours_x10 = (per_puck_humid_h * 10.0).round() as u32;
    let per_puck_x10 = |secs: u64| if pucks.is_empty() { 0 } else { (secs as f64 / 360.0 / pucks.len() as f64).round() as u32 };
    s.wall_wet_hours_x10 = per_puck_x10(wall_wet_s_total);
    s.moving_hours_x10 = per_puck_x10(moving_s_total);
    s.co2_rise_ppm = co2_rise.round() as i32;

    // Score: humid time up to 40, condensation up to 30, CO₂ up to 20, gas up to 10.
    let humid = (per_puck_humid_h * 0.5).min(40.0);
    let condense = (s.condensation_events as f64 * 10.0).min(30.0);
    let co2 = if s.co2_rise_ppm > 0 { (10.0 + s.co2_rise_ppm as f64 / 100.0).min(20.0) } else { 0.0 };
    let gas = (s.gas_anomalies as f64 * 5.0).min(10.0);
    let score = (humid + condense + co2 + gas).round().min(100.0) as u8;
    let risk_band = if score < 20 { "low" } else if score < 50 { "watch" } else { "high" };

    let mut hashes: Vec<String> = batch_hashes.iter().map(|h| h.to_ascii_lowercase()).collect();
    hashes.sort();
    hashes.dedup();

    Passport {
        passage_id: passage_id.to_string(),
        lot_ref: lot_ref.to_string(),
        model_version: MODEL_VERSION.to_string(),
        pucks,
        batch_hashes: hashes,
        summary: s,
        score,
        risk_band: risk_band.to_string(),
    }
}

/// SHA-256 (hex) of the passport's JSON — the value anchored in `PassageClose`.
pub fn passport_hash(p: &Passport) -> String {
    let bytes = serde_json::to_vec(p).expect("passport serializes");
    hex::encode(Sha256::digest(&bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    const H: u64 = 3600;

    fn trip(puck: &str, hours: u64, f: impl Fn(u64) -> (f32, f32, Option<f32>, Option<f32>)) -> Vec<Reading> {
        (0..hours * 4)
            .map(|i| {
                let t = 1_800_000_000 + i * 900;
                let (temp_c, rh, co2_ppm, gas_index) = f(i * 900 / H);
                Reading { t, puck: puck.into(), temp_c, rh, co2_ppm, gas_index, wall_temp_c: None, motion_mg: None, flags: 0 }
            })
            .collect()
    }

    #[test]
    fn dew_point_is_sane() {
        let dp = dew_point_c(25.0, 60.0);
        assert!((dp - 16.7).abs() < 0.3, "dew point of 25 °C / 60 % is about 16.7 °C, got {dp}");
        assert!((dew_point_c(20.0, 100.0) - 20.0).abs() < 0.1);
    }

    #[test]
    fn dry_trip_scores_low() {
        let rs = trip("puck-1", 30 * 24, |_| (24.0, 55.0, Some(450.0), Some(10.0)));
        let p = build_passport("lot-1", "ICO-1", &rs, &[], &Thresholds::default());
        assert_eq!(p.summary.condensation_events, 0);
        assert_eq!(p.summary.co2_rise_ppm, 0);
        assert_eq!(p.risk_band, "low");
        assert!(p.score < 5, "score {}", p.score);
    }

    #[test]
    fn container_rain_scores_high() {
        // Warm humid air for days, then nightly cooling below its dew point.
        let rs = trip("puck-1", 10 * 24, |h| {
            let night = h % 24 >= 20;
            if night { (18.0, 88.0, None, None) } else { (30.0, 80.0, None, None) }
        });
        let p = build_passport("lot-1", "ICO-1", &rs, &[], &Thresholds::default());
        assert!(p.summary.condensation_events >= 5, "events {}", p.summary.condensation_events);
        assert!(p.summary.humid_hours_x10 > 2000);
        assert_eq!(p.risk_band, "high");
    }

    #[test]
    fn sustained_co2_rise_counts_but_a_spike_does_not() {
        let th = Thresholds::default();
        // Door opened next to a truck: one hour of high CO₂ -> not biological.
        let spike = trip("puck-1", 48, |h| (22.0, 60.0, Some(if h == 10 { 1500.0 } else { 450.0 }), None));
        assert_eq!(build_passport("a", "l", &spike, &[], &th).summary.co2_rise_ppm, 0);
        // Mold respiring: CO₂ climbs and stays up for a day.
        let mold = trip("puck-1", 72, |h| (22.0, 60.0, Some(if h >= 24 { 1200.0 } else { 450.0 }), None));
        let p = build_passport("a", "l", &mold, &[], &th);
        assert!(p.summary.co2_rise_ppm >= 700, "rise {}", p.summary.co2_rise_ppm);
        assert!(p.score >= 15);
    }

    #[test]
    fn gas_anomalies_are_rising_edges() {
        let rs = trip("puck-1", 48, |h| (22.0, 60.0, None, Some(if (10..14).contains(&h) || h >= 30 { 60.0 } else { 10.0 })));
        let p = build_passport("a", "l", &rs, &[], &Thresholds::default());
        assert_eq!(p.summary.gas_anomalies, 2);
    }

    #[test]
    fn hash_is_deterministic_and_order_independent() {
        let mut a = trip("puck-1", 24, |h| (22.0 + h as f32 * 0.1, 65.0, Some(450.0), None));
        a.extend(trip("puck-2", 24, |_| (21.0, 72.0, None, Some(12.0))));
        let mut b = a.clone();
        b.reverse();
        let hashes = vec!["BB".repeat(32), "aa".repeat(32), "bb".repeat(32)];
        let pa = build_passport("lot-1", "ICO-1", &a, &hashes, &Thresholds::default());
        let pb = build_passport("lot-1", "ICO-1", &b, &hashes, &Thresholds::default());
        assert_eq!(pa, pb);
        assert_eq!(passport_hash(&pa), passport_hash(&pb));
        assert_eq!(pa.batch_hashes.len(), 2, "batch hashes are lower-cased and de-duplicated");
        assert_eq!(pa.pucks, vec!["puck-1".to_string(), "puck-2".to_string()]);

        let mut c = a.clone();
        c[5].rh = 99.0;
        let pc = build_passport("lot-1", "ICO-1", &c, &hashes, &Thresholds::default());
        assert_ne!(passport_hash(&pa), passport_hash(&pc), "changed readings change the hash");
        assert_eq!(passport_hash(&pa).len(), 64);
    }

    #[test]
    fn cold_wall_counts_as_condensation() {
        // Air never reaches 95 % and never cools, but the wall drops below the air's dew point
        // (25 °C / 70 % -> ~19.1 °C) every night.
        let mut rs = trip("puck-1", 5 * 24, |_| (25.0, 70.0, None, None));
        for r in rs.iter_mut() {
            let hod = (r.t - 1_800_000_000) / 3600 % 24;
            r.wall_temp_c = Some(if (2..5).contains(&hod) { 17.0 } else { 26.0 });
        }
        let p = build_passport("a", "l", &rs, &[], &Thresholds::default());
        assert_eq!(p.summary.condensation_events, 5);
        assert_eq!(p.summary.wall_wet_hours_x10, 150, "3 h a night for 5 nights");
    }

    #[test]
    fn integrity_events_and_motion_are_counted_not_scored() {
        use crate::wire::rec;
        let mut rs = trip("puck-1", 48, |_| (24.0, 55.0, None, None));
        for (i, r) in rs.iter_mut().enumerate() {
            r.motion_mg = Some(if i < 96 { 2.0 } else { 40.0 });
            r.flags = rec::MOUNTED;
            if (100..108).contains(&i) { r.flags = 0; } // taken off the wall for 2 h
            if i == 150 { r.flags |= rec::DOOR | rec::TAMPER; }
        }
        let p = build_passport("a", "l", &rs, &[], &Thresholds::default());
        assert_eq!(p.summary.removals, 1);
        assert_eq!(p.summary.door_events, 1);
        assert_eq!(p.summary.tamper_events, 1);
        assert_eq!(p.summary.moving_hours_x10, 238, "95 moving intervals of 15 min");
        assert_eq!(p.risk_band, "low");
        // Never mounted is not a removal.
        let mut never = rs.clone();
        for r in never.iter_mut() { r.flags = 0; }
        assert_eq!(build_passport("a", "l", &never, &[], &Thresholds::default()).summary.removals, 0);
    }
}

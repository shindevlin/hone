//! Bench checker: reads a puck's log (real or simulated) and says whether the device
//! behaves as the firmware contract requires. Each check is Pass / Warn / Fail with a
//! plain-language detail; the run also builds the passport and lists the
//! `SensorDataCommit` fields each batch would use on chain.
//!
//! Bench logs must be complete: a missing batch is a Fail here (on a real voyage it would
//! be a gap in the passport instead).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::sim::{cadence, Model};
use crate::wire::{placement, pubkey_from_hex, rec, Frame};
use crate::{build_passport, passport_hash, Passport, Thresholds};

/// What the bench knows about the device under test (device.json).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DeviceProfile {
    /// sensor_id as registered on chain (SensorRegister).
    pub sensor_id: String,
    /// Ed25519 device public key, hex (SensorKeyRegister.device_pubkey).
    pub pubkey_hex: String,
    pub model: Model,
    /// Seconds between records.
    pub tick_s: u32,
    /// Gas sensor sampled every N records.
    pub gas_every: u32,
    /// CO₂ sampled every N records.
    pub co2_every: u32,
    /// Usable battery capacity, mAh.
    pub battery_mah: f64,
    /// Average current measured on the bench (e.g. with a Nordic PPK2), µA, over a
    /// representative in-trip cycle. Filled in by whoever runs the power test.
    #[serde(default)]
    pub measured_avg_ua: Option<f64>,
    /// Seal: years on one battery. Live: trip-days per charge.
    pub life_target: f64,
    /// Battery voltage below which the device should raise LOW_BATTERY.
    pub vbat_cutoff_mv: u16,
    #[serde(default)]
    pub calibration: Vec<CalWindow>,
    #[serde(default)]
    pub expect: Option<Expect>,
}

impl DeviceProfile {
    /// Firmware-contract defaults for each model.
    pub fn preset(model: Model, sensor_id: &str, pubkey_hex: &str) -> Self {
        let (tick_s, gas_every, co2_every) = cadence(model);
        let (battery_mah, life_target, vbat_cutoff_mv) = match model {
            // Li-SOCl₂ C cell (~7.7 Ah); 5-year design life; flat ~3.6 V curve.
            Model::Seal => (7700.0, 5.0, 3200),
            // LiFePO₄, 2 × 1500 mAh; ~12 months of trip-days per charge.
            Model::Live => (3000.0, 365.0, 3000),
        };
        DeviceProfile {
            sensor_id: sensor_id.into(),
            pubkey_hex: pubkey_hex.into(),
            model,
            tick_s,
            gas_every,
            co2_every,
            battery_mah,
            measured_avg_ua: None,
            life_target,
            vbat_cutoff_mv,
            calibration: vec![],
            expect: None,
        }
    }
}

/// A period when the puck sat in a known reference (salt jar, fresh air, chamber).
/// Only the second half of the window is compared, so the sensor has time to settle.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CalWindow {
    pub label: String,
    pub from_t: u64,
    pub to_t: u64,
    #[serde(default)]
    pub rh: Option<f32>,
    #[serde(default)]
    pub temp_c: Option<f32>,
    #[serde(default)]
    pub co2_ppm: Option<f32>,
}

/// Passport results a test expects (e.g. the fridge test must show condensation).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct Expect {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub risk_band: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condensation_min: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub condensation_max: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub co2_rise_min: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub co2_rise_max: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gas_anomalies_min: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moving_hours_min: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moving_hours_max: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removals_min: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removals_max: Option<u32>,
}

/// Calibration tolerances (SHT45 is ±1.0 %RH / ±0.1 °C typical; SCD41 ±(50 ppm + 5 %)).
pub const TOL_RH: f32 = 2.0;
pub const TOL_TEMP: f32 = 0.4;
pub const TOL_CO2_PPM: f32 = 50.0;
pub const TOL_CO2_FRAC: f32 = 0.05;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Level {
    Pass,
    Warn,
    Fail,
}

impl Level {
    pub fn label(self) -> &'static str {
        match self {
            Level::Pass => "PASS",
            Level::Warn => "WARN",
            Level::Fail => "FAIL",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Check {
    pub name: String,
    pub level: Level,
    pub detail: String,
}

/// Fields for the `SensorDataCommit` that would anchor one batch.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CommitHint {
    pub seq: u32,
    pub sensor_id: String,
    pub batch_hash: String,
    pub reading_count: u64,
    pub sensor_type: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Report {
    pub sensor_id: String,
    pub model: Model,
    pub frames: usize,
    pub records: usize,
    pub from_t: u64,
    pub to_t: u64,
    pub verdict: Level,
    pub checks: Vec<Check>,
    pub passport: Passport,
    pub passport_hash: String,
    pub commits: Vec<CommitHint>,
}

pub struct RunOptions {
    pub passage_id: String,
    pub lot_ref: String,
    /// Current Unix time, to catch frames dated in the future. None skips that check.
    pub now: Option<u64>,
    pub thresholds: Thresholds,
}

impl Default for RunOptions {
    fn default() -> Self {
        RunOptions { passage_id: "bench".into(), lot_ref: "bench".into(), now: None, thresholds: Thresholds::default() }
    }
}

struct Checks(Vec<Check>);
impl Checks {
    fn add(&mut self, name: &str, level: Level, detail: impl Into<String>) {
        self.0.push(Check { name: name.into(), level, detail: detail.into() });
    }
}

fn fmt_hours(s: u64) -> String {
    format!("{:.1} h", s as f64 / 3600.0)
}

/// Run every check on a device log.
pub fn run(profile: &DeviceProfile, frames: &[Frame], opts: &RunOptions) -> Report {
    let mut c = Checks(Vec::new());

    // ── 1. Signatures ──
    let pk = pubkey_from_hex(&profile.pubkey_hex);
    match &pk {
        Err(e) => c.add("signatures", Level::Fail, format!("device public key unusable: {e}")),
        Ok(pk) => {
            let bad: Vec<String> = frames
                .iter()
                .filter_map(|f| f.verify(pk).err().map(|e| format!("seq {}: {e}", f.header.seq)))
                .collect();
            if bad.is_empty() {
                c.add("signatures", Level::Pass, format!("all {} batches signed by the registered device key", frames.len()));
            } else {
                let shown: Vec<&str> = bad.iter().take(3).map(|s| s.as_str()).collect();
                c.add("signatures", Level::Fail, format!("{} of {} batches fail: {}", bad.len(), frames.len(), shown.join("; ")));
            }
        }
    }

    // ── 2. Sequence and hash chain ──
    let mut by_seq: BTreeMap<u32, Vec<&Frame>> = BTreeMap::new();
    for f in frames {
        by_seq.entry(f.header.seq).or_default().push(f);
    }
    let mut forks = Vec::new();
    let mut dup_copies = 0usize;
    let mut ordered: Vec<&Frame> = Vec::new();
    for (seq, fs) in &by_seq {
        let first = fs[0].batch_hash();
        if fs.iter().any(|f| f.batch_hash() != first) {
            forks.push(*seq);
        }
        dup_copies += fs.len() - 1;
        ordered.push(fs[0]);
    }
    let mut gaps = Vec::new();
    let mut breaks = Vec::new();
    if let Some(first) = ordered.first() {
        if first.header.seq == 0 && first.header.prev_hash != [0u8; 32] {
            breaks.push("seq 0 has a non-zero prev_hash".to_string());
        }
    }
    for w in ordered.windows(2) {
        let (a, b) = (w[0], w[1]);
        if b.header.seq != a.header.seq + 1 {
            gaps.push(format!("{}..{}", a.header.seq + 1, b.header.seq - 1));
        } else if b.header.prev_hash != a.batch_hash() {
            breaks.push(format!("seq {} does not follow seq {}", b.header.seq, a.header.seq));
        }
    }
    if !forks.is_empty() {
        c.add("sequence", Level::Fail, format!("different batches share a sequence number (fork or replay): seq {:?}", forks));
    } else if !breaks.is_empty() {
        c.add("sequence", Level::Fail, format!("hash chain broken (edited or substituted batch): {}", breaks.join("; ")));
    } else if !gaps.is_empty() {
        c.add("sequence", Level::Fail, format!("missing batches {} (bench logs must be complete)", gaps.join(", ")));
    } else if dup_copies > 0 {
        c.add("sequence", Level::Pass, format!("hash chain intact; {dup_copies} duplicate copies ignored"));
    } else {
        let range = match (ordered.first(), ordered.last()) {
            (Some(a), Some(b)) => format!("seq {}..{}", a.header.seq, b.header.seq),
            _ => "no batches".into(),
        };
        c.add("sequence", if ordered.is_empty() { Level::Fail } else { Level::Pass }, format!("hash chain intact, {range}"));
    }

    // Flatten records in order.
    struct Row {
        t: u64,
        r: crate::wire::Record,
    }
    let rows: Vec<Row> = ordered.iter().flat_map(|f| f.records.iter().map(move |r| Row { t: f.record_t(r), r: *r })).collect();

    // ── 3. Time ──
    let mut backwards = 0usize;
    for w in rows.windows(2) {
        if w[1].t < w[0].t {
            backwards += 1;
        }
    }
    let unsynced = ordered.iter().filter(|f| f.header.flags & crate::wire::hdr::CLOCK_SYNCED == 0).count();
    let future = opts.now.map(|now| rows.iter().filter(|r| r.t > now + 300).count()).unwrap_or(0);
    if backwards > 0 || future > 0 {
        c.add("time", Level::Fail, format!("{backwards} records go back in time, {future} are dated in the future"));
    } else if unsynced > 0 {
        c.add("time", Level::Warn, format!("{unsynced} batches recorded before the clock was synced"));
    } else {
        c.add("time", Level::Pass, "timestamps move forward; clock synced");
    }

    // ── 4. Sampling cadence ──
    let tick = profile.tick_s as u64;
    let mut diffs: Vec<u64> = rows.windows(2).map(|w| w[1].t.saturating_sub(w[0].t)).collect();
    diffs.sort_unstable();
    let median = diffs.get(diffs.len() / 2).copied().unwrap_or(0);
    let gap_s: u64 = rows.windows(2).map(|w| w[1].t.saturating_sub(w[0].t)).filter(|&d| d > 3 * tick).sum();
    let n_gaps = rows.windows(2).filter(|w| w[1].t.saturating_sub(w[0].t) > 3 * tick).count();
    if rows.len() < 2 {
        c.add("cadence", Level::Fail, "fewer than 2 records");
    } else if (median as f64 - tick as f64).abs() > tick as f64 * 0.05 {
        c.add("cadence", Level::Fail, format!("records every {median} s; expected {tick} s"));
    } else if n_gaps > 0 {
        c.add("cadence", Level::Warn, format!("records every {median} s as expected, but {n_gaps} gaps totalling {}", fmt_hours(gap_s)));
    } else {
        c.add("cadence", Level::Pass, format!("records every {median} s as expected"));
    }
    let frac = |pred: &dyn Fn(&crate::wire::Record) -> bool| rows.iter().filter(|x| pred(&x.r)).count() as f64 / rows.len().max(1) as f64;
    for (name, every, got) in [
        ("cadence: gas", profile.gas_every, frac(&|r| r.gas().is_some() || r.flags & rec::FAULT_GAS != 0)),
        ("cadence: CO2", profile.co2_every, frac(&|r| r.co2().is_some() || r.flags & rec::FAULT_CO2 != 0)),
    ] {
        let want = 1.0 / every.max(1) as f64;
        if rows.is_empty() {
            continue;
        }
        if (got - want).abs() <= want * 0.2 {
            c.add(name, Level::Pass, format!("on {:.0}% of records (expected {:.0}%)", got * 100.0, want * 100.0));
        } else {
            c.add(name, Level::Fail, format!("on {:.0}% of records; expected {:.0}%", got * 100.0, want * 100.0));
        }
    }

    // ── 5. Plausible ranges ──
    let place = ordered.first().map(|f| f.header.placement).unwrap_or(placement::UNKNOWN);
    let mut out_of_range = Vec::new();
    let mut missing_trh = 0usize;
    let mut missing_wall = 0usize;
    let mut missing_motion = 0usize;
    for x in &rows {
        let r = &x.r;
        match r.wall_temp_c() {
            Some(w) if !(-40.0..=85.0).contains(&w) => out_of_range.push(format!("wall {w} °C")),
            None if placement::magnet_mounted(place) && r.flags & rec::FAULT_WALL == 0 => missing_wall += 1,
            _ => {}
        }
        match r.motion_mg() {
            Some(m) if m > 16000.0 => out_of_range.push(format!("motion {m} mg")),
            None if r.flags & rec::FAULT_MOTION == 0 => missing_motion += 1,
            _ => {}
        }
        match (r.temp_c(), r.rh()) {
            (Some(t), Some(h)) => {
                if !(-40.0..=85.0).contains(&t) {
                    out_of_range.push(format!("temp {t} °C"));
                }
                if !(0.0..=100.0).contains(&h) {
                    out_of_range.push(format!("RH {h} %"));
                }
            }
            _ => {
                if r.flags & rec::FAULT_TRH == 0 {
                    missing_trh += 1;
                }
            }
        }
        if let Some(v) = r.co2() {
            if !(250.0..=40000.0).contains(&v) {
                out_of_range.push(format!("CO2 {v} ppm"));
            }
        }
        if let Some(v) = r.gas() {
            if !(0.0..=100.0).contains(&v) {
                out_of_range.push(format!("gas {v}"));
            }
        }
        if let Some(v) = r.pressure_hpa() {
            if !(300.0..=1100.0).contains(&v) {
                out_of_range.push(format!("pressure {v} hPa"));
            }
        }
    }
    if !out_of_range.is_empty() || missing_trh > 0 || missing_wall > 0 || missing_motion > 0 {
        let mut d = Vec::new();
        if !out_of_range.is_empty() {
            d.push(format!("{} values out of range (e.g. {})", out_of_range.len(), out_of_range[..out_of_range.len().min(3)].join(", ")));
        }
        if missing_trh > 0 {
            d.push(format!("{missing_trh} records lack T/RH without a fault flag"));
        }
        if missing_wall > 0 {
            d.push(format!("{missing_wall} records lack wall temperature on a magnet-mounted puck"));
        }
        if missing_motion > 0 {
            d.push(format!("{missing_motion} records lack motion without a fault flag"));
        }
        c.add("ranges", Level::Fail, d.join("; "));
    } else {
        c.add("ranges", Level::Pass, "all values physically plausible");
    }

    // ── 6. Stuck sensor and jumps ──
    let stuck_limit = 6 * 3600;
    let mut stuck_runs = Vec::new();
    let mut i = 0;
    while i < rows.len() {
        let key = (rows[i].r.temp_c_x100, rows[i].r.rh_x100);
        let mut j = i;
        while j + 1 < rows.len() && (rows[j + 1].r.temp_c_x100, rows[j + 1].r.rh_x100) == key {
            j += 1;
        }
        let span = rows[j].t - rows[i].t;
        if span >= stuck_limit && rows[i].r.temp_c().is_some() {
            stuck_runs.push(format!("{} from t={}", fmt_hours(span), rows[i].t));
        }
        i = j + 1;
    }
    let jumps = rows
        .windows(2)
        .filter(|w| w[1].t - w[0].t <= 2 * tick)
        .filter(|w| matches!((w[0].r.temp_c(), w[1].r.temp_c()), (Some(a), Some(b)) if (a - b).abs() > 8.0))
        .count();
    if !stuck_runs.is_empty() {
        c.add("sensor health", Level::Warn, format!("T/RH identical for {} (stuck sensor or frozen firmware)", stuck_runs.join(", ")));
    } else if jumps > 0 {
        c.add("sensor health", Level::Warn, format!("{jumps} temperature jumps over 8 °C between records"));
    } else {
        c.add("sensor health", Level::Pass, "no stuck readings or jumps");
    }

    // ── 7. Fault flags and events ──
    let faults = rows.iter().filter(|x| x.r.flags & rec::FAULTS != 0).count();
    let fault_frac = faults as f64 / rows.len().max(1) as f64;
    if faults == 0 {
        c.add("fault flags", Level::Pass, "none");
    } else if fault_frac > 0.05 {
        c.add("fault flags", Level::Fail, format!("{faults} records ({:.1}%) carry sensor fault flags", fault_frac * 100.0));
    } else {
        c.add("fault flags", Level::Warn, format!("{faults} records carry sensor fault flags"));
    }
    let count = |bit: u16| rows.iter().filter(|x| x.r.flags & bit != 0).count();
    let (door, tamper, shock) = (count(rec::DOOR), count(rec::TAMPER), count(rec::SHOCK));
    c.add(
        "events",
        if tamper > 0 { Level::Warn } else { Level::Pass },
        format!("door/light on {door} records, tamper on {tamper}, shock on {shock}"),
    );

    // ── 7b. Magnet mount ──
    let placements: std::collections::BTreeSet<u8> = ordered.iter().map(|f| f.header.placement).collect();
    let mounted = rows.iter().filter(|x| x.r.mounted()).count();
    let mut removals = 0usize;
    let mut unmounted_s = 0u64;
    for w in rows.windows(2) {
        if w[0].r.mounted() && !w[1].r.mounted() {
            removals += 1;
        }
        if mounted > 0 && !w[0].r.mounted() {
            unmounted_s += w[1].t.saturating_sub(w[0].t);
        }
    }
    let pname = placement::name(place);
    if placements.len() > 1 {
        c.add("mount", Level::Warn, format!("placement changes within the log: {:?}", placements.iter().map(|p| placement::name(*p)).collect::<Vec<_>>()));
    } else if place == placement::UNKNOWN {
        c.add("mount", Level::Warn, "placement not set at install (wall, door, cargo or bench)");
    } else if !placement::magnet_mounted(place) {
        c.add("mount", Level::Pass, format!("{pname} placement, not magnet-mounted"));
    } else if mounted == 0 {
        c.add("mount", Level::Fail, format!("claims {pname} placement but was never held to steel (mount switch never closed)"));
    } else if removals > 0 || mounted < rows.len() {
        c.add("mount", Level::Warn, format!("{pname} puck taken off the steel {removals} time(s); {} unmounted", fmt_hours(unmounted_s)));
    } else {
        c.add("mount", Level::Pass, format!("{pname} puck held to steel on every record"));
    }

    // ── 8. Battery ──
    let vb: Vec<u16> = rows.iter().filter_map(|x| x.r.vbat_mv()).collect();
    let low_flags = count(rec::LOW_BATTERY);
    let (vmin, vmax) = (vb.iter().copied().min().unwrap_or(0), vb.iter().copied().max().unwrap_or(0));
    if vb.is_empty() {
        c.add("battery voltage", Level::Warn, "no battery readings in the log");
    } else if vmin < profile.vbat_cutoff_mv && low_flags == 0 {
        c.add("battery voltage", Level::Fail, format!("fell to {vmin} mV (cutoff {}) without a LOW_BATTERY flag", profile.vbat_cutoff_mv));
    } else {
        c.add("battery voltage", Level::Pass, format!("{vmin}–{vmax} mV; LOW_BATTERY on {low_flags} records"));
    }
    match profile.measured_avg_ua {
        None => c.add("battery life", Level::Warn, "not measured yet: record the average current with a power profiler (bench protocol step 3)"),
        Some(ua) if ua > 0.0 => {
            let (value, unit, derate) = match profile.model {
                Model::Seal => (profile.battery_mah * 0.85 / (ua / 1000.0 * 24.0 * 365.0), "years", 0.85),
                Model::Live => (profile.battery_mah * 0.9 / (ua / 1000.0 * 24.0), "trip-days per charge", 0.9),
            };
            let target = profile.life_target;
            let level = if value >= target { Level::Pass } else if value >= target * 0.6 { Level::Warn } else { Level::Fail };
            c.add(
                "battery life",
                level,
                format!("{ua:.0} µA average → {value:.1} {unit} from {:.0} mAh ({:.0}% usable); target {target}", profile.battery_mah, derate * 100.0),
            );
        }
        Some(_) => c.add("battery life", Level::Fail, "measured_avg_ua must be positive"),
    }

    // ── 9. Calibration ──
    for w in &profile.calibration {
        let settled_from = w.from_t + (w.to_t.saturating_sub(w.from_t)) / 2;
        let sel: Vec<&Row> = rows.iter().filter(|x| x.t >= settled_from && x.t <= w.to_t).collect();
        if sel.is_empty() {
            c.add(&format!("calibration: {}", w.label), Level::Fail, "no readings in the window");
            continue;
        }
        let mean = |f: &dyn Fn(&crate::wire::Record) -> Option<f32>| {
            let v: Vec<f32> = sel.iter().filter_map(|x| f(&x.r)).collect();
            (!v.is_empty()).then(|| v.iter().sum::<f32>() / v.len() as f32)
        };
        let mut parts = Vec::new();
        let mut level = Level::Pass;
        let mut cmp = |what: &str, got: Option<f32>, want: Option<f32>, tol: f32| {
            if let Some(want) = want {
                match got {
                    None => {
                        level = Level::Fail;
                        parts.push(format!("{what}: no readings"));
                    }
                    Some(g) => {
                        let err = g - want;
                        if err.abs() > tol {
                            level = Level::Fail;
                        }
                        parts.push(format!("{what} {g:.2} vs {want:.2} (error {err:+.2}, limit ±{tol:.1})"));
                    }
                }
            }
        };
        cmp("RH", mean(&|r| r.rh()), w.rh, TOL_RH);
        cmp("temp", mean(&|r| r.temp_c()), w.temp_c, TOL_TEMP);
        let co2_tol = w.co2_ppm.map(|v| TOL_CO2_PPM + TOL_CO2_FRAC * v).unwrap_or(0.0);
        cmp("CO2", mean(&|r| r.co2()), w.co2_ppm, co2_tol);
        c.add(&format!("calibration: {}", w.label), level, parts.join("; "));
    }

    // ── 10. Passport and expectations ──
    let readings: Vec<crate::Reading> = ordered.iter().flat_map(|f| f.readings(&profile.sensor_id)).collect();
    let hashes: Vec<String> = ordered.iter().map(|f| f.batch_hash_hex()).collect();
    let passport = build_passport(&opts.passage_id, &opts.lot_ref, &readings, &hashes, &opts.thresholds);
    if let Some(ex) = &profile.expect {
        let s = &passport.summary;
        let mut misses = Vec::new();
        if let Some(b) = &ex.risk_band {
            if &passport.risk_band != b {
                misses.push(format!("risk band {} (expected {b})", passport.risk_band));
            }
        }
        let mut bound = |name: &str, got: i64, min: Option<i64>, max: Option<i64>| {
            if let Some(m) = min {
                if got < m {
                    misses.push(format!("{name} {got} (expected ≥ {m})"));
                }
            }
            if let Some(m) = max {
                if got > m {
                    misses.push(format!("{name} {got} (expected ≤ {m})"));
                }
            }
        };
        bound("condensation events", s.condensation_events as i64, ex.condensation_min.map(i64::from), ex.condensation_max.map(i64::from));
        bound("CO2 rise", s.co2_rise_ppm as i64, ex.co2_rise_min.map(i64::from), ex.co2_rise_max.map(i64::from));
        bound("gas anomalies", s.gas_anomalies as i64, ex.gas_anomalies_min.map(i64::from), None);
        bound("removals", s.removals as i64, ex.removals_min.map(i64::from), ex.removals_max.map(i64::from));
        let x10 = |h: f32| (h * 10.0).round() as i64;
        bound("moving hours ×10", s.moving_hours_x10 as i64, ex.moving_hours_min.map(x10), ex.moving_hours_max.map(x10));
        if misses.is_empty() {
            c.add("expected results", Level::Pass, format!("score {} ({}), condensation {}, CO2 rise {}, gas anomalies {}, removals {}, moving {:.1} h", passport.score, passport.risk_band, s.condensation_events, s.co2_rise_ppm, s.gas_anomalies, s.removals, s.moving_hours_x10 as f64 / 10.0));
        } else {
            c.add("expected results", Level::Fail, misses.join("; "));
        }
    }

    let commits = ordered
        .iter()
        .map(|f| CommitHint {
            seq: f.header.seq,
            sensor_id: profile.sensor_id.clone(),
            batch_hash: f.batch_hash_hex(),
            reading_count: f.records.len() as u64,
            sensor_type: "continuous".into(),
        })
        .collect();
    let verdict = c.0.iter().map(|x| x.level).max().unwrap_or(Level::Pass);
    Report {
        sensor_id: profile.sensor_id.clone(),
        model: profile.model,
        frames: frames.len(),
        records: rows.len(),
        from_t: rows.first().map(|x| x.t).unwrap_or(0),
        to_t: rows.last().map(|x| x.t).unwrap_or(0),
        verdict,
        passport_hash: passport_hash(&passport),
        passport,
        checks: c.0,
        commits,
    }
}

/// Human-readable report.
pub fn render(r: &Report) -> String {
    let mut s = String::new();
    s.push_str(&format!(
        "Passage bench report: {} ({} puck)\n{} batches, {} records, {} → {} ({})\n\n",
        r.sensor_id,
        r.model.name(),
        r.frames,
        r.records,
        r.from_t,
        r.to_t,
        fmt_hours(r.to_t.saturating_sub(r.from_t))
    ));
    for c in &r.checks {
        s.push_str(&format!("  [{}] {:<22} {}\n", c.level.label(), c.name, c.detail));
    }
    let p = &r.passport;
    s.push_str(&format!(
        "\nPassport: score {} ({}), humid {:.1} h, condensation {} (wall wet {:.1} h), CO2 rise {} ppm, gas anomalies {}\nIntegrity: moving {:.1} h, removals {}, door {}, tamper {}\nPassport hash (PassageClose.passport_hash): {}\nBatches ready for SensorDataCommit: {}\n\nVERDICT: {}\n",
        p.score,
        p.risk_band,
        p.summary.humid_hours_x10 as f64 / 10.0,
        p.summary.condensation_events,
        p.summary.wall_wet_hours_x10 as f64 / 10.0,
        p.summary.co2_rise_ppm,
        p.summary.gas_anomalies,
        p.summary.moving_hours_x10 as f64 / 10.0,
        p.summary.removals,
        p.summary.door_events,
        p.summary.tamper_events,
        r.passport_hash,
        r.commits.len(),
        r.verdict.label()
    ));
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sim::{corrupt, profile_for, sim_key, simulate, Corruption, Scenario, SimConfig};

    fn bench(scenario: Scenario, model: Model) -> Report {
        let cfg = SimConfig::new(scenario, model);
        let sk = sim_key(cfg.seed);
        let frames = simulate(&cfg, &sk);
        let p = profile_for(&cfg, "puck-sim-1", &sk);
        run(&p, &frames, &RunOptions::default())
    }

    fn fails(r: &Report) -> Vec<String> {
        r.checks.iter().filter(|c| c.level != Level::Pass).map(|c| format!("{} [{}]: {}", c.name, c.level.label(), c.detail)).collect()
    }

    /// Every scenario on both models gives the expected verdict. The only Warn on a good
    /// simulated device is "battery life not measured"; SensorFault must add a health warning,
    /// RemovedMidway a mount warning, and DryBox (never on steel) must fail.
    #[test]
    fn every_scenario_gives_the_expected_verdict() {
        for model in [Model::Seal, Model::Live] {
            for s in Scenario::ALL {
                let r = bench(s, model);
                let problems: Vec<String> = fails(&r).into_iter().filter(|x| !x.starts_with("battery life")).collect();
                if s == Scenario::SensorFault {
                    assert_eq!(r.verdict, Level::Warn, "{} {}: {:?}", s.name(), model.name(), problems);
                    assert!(problems.iter().any(|p| p.starts_with("sensor health")), "{:?}", problems);
                    assert!(problems.iter().any(|p| p.starts_with("fault flags")), "{:?}", problems);
                    assert!(!problems.iter().any(|p| p.contains("[FAIL]")), "{:?}", problems);
                } else if s == Scenario::RemovedMidway {
                    assert_eq!(problems.len(), 1, "{:?}", problems);
                    assert!(problems[0].starts_with("mount [WARN]"), "{:?}", problems);
                    assert_eq!(r.passport.summary.removals, 1);
                } else if s == Scenario::DryBox {
                    assert_eq!(r.verdict, Level::Fail);
                    assert_eq!(problems.len(), 1, "{:?}", problems);
                    assert!(problems[0].starts_with("mount [FAIL]"), "{:?}", problems);
                } else {
                    assert!(problems.is_empty(), "{} {}: {:?}", s.name(), model.name(), problems);
                    assert_eq!(r.verdict, Level::Warn, "only the unmeasured battery warns");
                }
            }
        }
    }

    #[test]
    fn corrupted_logs_fail() {
        for c in [Corruption::Drop, Corruption::Edit, Corruption::Fork, Corruption::WrongKey] {
            let cfg = SimConfig::new(Scenario::Clean, Model::Seal);
            let sk = sim_key(cfg.seed);
            let mut frames = simulate(&cfg, &sk);
            corrupt(&mut frames, c, cfg.seed);
            let p = profile_for(&cfg, "puck-sim-1", &sk);
            let r = run(&p, &frames, &RunOptions::default());
            assert_eq!(r.verdict, Level::Fail, "{c:?} must fail: {:?}", fails(&r));
        }
    }

    #[test]
    fn battery_life_projection() {
        let cfg = SimConfig::new(Scenario::Clean, Model::Seal);
        let sk = sim_key(cfg.seed);
        let frames = simulate(&cfg, &sk);
        let mut p = profile_for(&cfg, "puck-sim-1", &sk);
        // ~92 µA average (≈2.2 mAh/day) on 7.7 Ah → ~8 years: pass.
        p.measured_avg_ua = Some(92.0);
        let r = run(&p, &frames, &RunOptions::default());
        assert_eq!(r.verdict, Level::Pass, "{:?}", fails(&r));
        // 400 µA → under 2 years: fail.
        p.measured_avg_ua = Some(400.0);
        let r = run(&p, &frames, &RunOptions::default());
        assert!(r.checks.iter().any(|c| c.name == "battery life" && c.level == Level::Fail));
    }

    #[test]
    fn calibration_out_of_tolerance_fails() {
        let cfg = SimConfig::new(Scenario::SaltCal, Model::Seal);
        let sk = sim_key(cfg.seed);
        let frames = simulate(&cfg, &sk);
        let mut p = profile_for(&cfg, "puck-sim-1", &sk);
        p.calibration[0].rh = Some(72.0); // reference 3.3 %RH away from what the puck saw
        let r = run(&p, &frames, &RunOptions::default());
        let cal = r.checks.iter().find(|c| c.name.starts_with("calibration: NaCl")).unwrap();
        assert_eq!(cal.level, Level::Fail, "{}", cal.detail);
    }

    #[test]
    fn future_dates_fail_when_now_is_given() {
        let cfg = SimConfig::new(Scenario::FridgeCondensation, Model::Live);
        let sk = sim_key(cfg.seed);
        let frames = simulate(&cfg, &sk);
        let p = profile_for(&cfg, "puck-sim-1", &sk);
        let opts = RunOptions { now: Some(cfg.start_t as u64 + 3600), ..Default::default() };
        let r = run(&p, &frames, &opts);
        assert!(r.checks.iter().any(|c| c.name == "time" && c.level == Level::Fail));
    }

    #[test]
    fn commit_hints_match_frames() {
        let r = bench(Scenario::Clean, Model::Seal);
        assert_eq!(r.commits.len(), r.frames);
        assert_eq!(r.passport.batch_hashes.len(), r.frames);
        assert!(r.commits.iter().all(|c| c.batch_hash.len() == 64 && c.reading_count == 6));
    }
}

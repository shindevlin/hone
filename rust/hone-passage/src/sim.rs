//! Puck simulator: produces signed PSG2 logs that look like a real puck's, for scenarios
//! the scorer and the bench checker must handle. Deterministic for a given seed.
//!
//! Sampling follows the firmware contract (docs/PASSAGE-DEVICE.md): one record per tick,
//! T/RH on every record, the gas sensor every `gas_every` ticks, CO₂ every `co2_every`.

use ed25519_dalek::SigningKey;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::bench::{CalWindow, DeviceProfile, Expect};
use crate::wire::{hdr, placement, rec, Frame, Header, Record};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Model {
    Seal,
    Live,
}

impl Model {
    pub fn parse(s: &str) -> Option<Model> {
        match s {
            "seal" => Some(Model::Seal),
            "live" => Some(Model::Live),
            _ => None,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Model::Seal => "seal",
            Model::Live => "live",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scenario {
    Clean,
    HumidWarehouse,
    ContainerRain,
    MoldOnset,
    DoorOpen,
    SensorFault,
    SaltCal,
    FridgeCondensation,
    RemovedMidway,
    DryBox,
}

impl Scenario {
    pub const ALL: [Scenario; 10] = [
        Scenario::Clean,
        Scenario::HumidWarehouse,
        Scenario::ContainerRain,
        Scenario::MoldOnset,
        Scenario::DoorOpen,
        Scenario::SensorFault,
        Scenario::SaltCal,
        Scenario::FridgeCondensation,
        Scenario::RemovedMidway,
        Scenario::DryBox,
    ];
    pub fn name(self) -> &'static str {
        match self {
            Scenario::Clean => "clean",
            Scenario::HumidWarehouse => "humid-warehouse",
            Scenario::ContainerRain => "container-rain",
            Scenario::MoldOnset => "mold-onset",
            Scenario::DoorOpen => "door-open",
            Scenario::SensorFault => "sensor-fault",
            Scenario::SaltCal => "salt-cal",
            Scenario::FridgeCondensation => "fridge-condensation",
            Scenario::RemovedMidway => "removed-midway",
            Scenario::DryBox => "dry-box",
        }
    }
    pub fn parse(s: &str) -> Option<Scenario> {
        Scenario::ALL.iter().copied().find(|x| x.name() == s)
    }
    pub fn describe(self) -> &'static str {
        match self {
            Scenario::Clean => "2 days in a dry warehouse, then a calm voyage. Expect low risk.",
            Scenario::HumidWarehouse => "5 days in a humid warehouse (80% RH), then a calm voyage. Expect watch, no condensation.",
            Scenario::ContainerRain => "Warm humid voyage with nightly cooling below the dew point. Expect high, many condensation events.",
            Scenario::MoldOnset => "Damp from day 8; CO2 and mold-gas rise from days 10-11. Expect high.",
            Scenario::DoorOpen => "Calm voyage with the door opened for 1 hour (CO2 spike, door flag). Expect low; the spike must not count.",
            Scenario::SensorFault => "Calm voyage, but T/RH freezes for 3 days with no fault flag. The bench must warn.",
            Scenario::SaltCal => "Bench calibration: salt jars NaCl 75.3%, MgCl2 32.8%, KCl 84.3%, then fresh air (CO2 ~420). Calibration windows included.",
            Scenario::FridgeCondensation => "Bench test: room, 4 h in a fridge, back to the room. Expect at least 1 condensation event.",
            Scenario::RemovedMidway => "Wall puck taken off the steel for 6 h on day 10 (sits in a dry box), then put back. The passport shows 1 removal; the bench warns.",
            Scenario::DryBox => "Fraud attempt: a 'wall' puck that never touches steel and never moves, kept in a dry box. The bench must fail it.",
        }
    }
    /// Default length in days.
    pub fn default_days(self) -> f64 {
        match self {
            Scenario::Clean | Scenario::MoldOnset => 30.0,
            Scenario::HumidWarehouse | Scenario::ContainerRain | Scenario::DoorOpen => 20.0,
            Scenario::SensorFault => 15.0,
            Scenario::SaltCal => 2.0,
            Scenario::FridgeCondensation => 0.5,
            Scenario::RemovedMidway | Scenario::DryBox => 20.0,
        }
    }
    /// Install placement written into every header.
    pub fn placement(self) -> u8 {
        match self {
            Scenario::SaltCal | Scenario::FridgeCondensation => placement::BENCH,
            _ => placement::WALL,
        }
    }
    /// Days spent parked in a warehouse before trucking to port.
    fn stationary_days(self) -> f64 {
        match self {
            Scenario::Clean | Scenario::ContainerRain => 2.0,
            Scenario::HumidWarehouse => 5.0,
            _ => 0.0,
        }
    }
}

#[derive(Debug, Clone)]
pub struct SimConfig {
    pub scenario: Scenario,
    pub model: Model,
    pub days: f64,
    pub start_t: u32,
    pub seed: u64,
    /// Seconds covered by one batch (frame).
    pub batch_s: u32,
    pub fw_build: u32,
}

impl SimConfig {
    pub fn new(scenario: Scenario, model: Model) -> Self {
        SimConfig {
            scenario,
            model,
            days: scenario.default_days(),
            start_t: 1_800_000_000,
            seed: 1,
            batch_s: 3600,
            fw_build: 0x5149_0001, // "SIM" build marker
        }
    }
}

/// Tick, gas cadence, CO₂ cadence and battery for each model (firmware contract defaults).
pub fn cadence(model: Model) -> (u32, u32, u32) {
    match model {
        // T/RH every 10 min, gas every 20 min, CO₂ hourly.
        Model::Seal => (600, 2, 6),
        // T/RH and gas every 5 min, CO₂ every 15 min.
        Model::Live => (300, 1, 3),
    }
}

/// Deterministic device key for a simulated puck (never use on hardware).
pub fn sim_key(seed: u64) -> SigningKey {
    let mut h = Sha256::new();
    h.update(b"hone-passage-sim-key");
    h.update(seed.to_le_bytes());
    SigningKey::from_bytes(&h.finalize().into())
}

/// splitmix64: small, deterministic, no dependency.
struct Rng(u64);
impl Rng {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn unit(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
    /// Normal noise, standard deviation `sd` (Box–Muller).
    fn noise(&mut self, sd: f64) -> f64 {
        let u1 = self.unit().max(1e-12);
        let u2 = self.unit();
        sd * (-2.0 * u1.ln()).sqrt() * (2.0 * std::f64::consts::PI * u2).cos()
    }
}

/// What the air around the puck is doing at time `h` hours after start.
struct Env {
    temp: f64,
    rh: f64,
    co2: f64,
    gas: f64,
    flags: u16,
    /// Sensor stuck (fault scenario): repeat the last T/RH output exactly.
    stuck: bool,
}

const TAU: f64 = std::f64::consts::TAU;

fn voyage(h: f64) -> (f64, f64) {
    (25.0 + 1.0 * (TAU * h / 24.0).sin(), 58.0 + 3.0 * (TAU * h / 24.0 + 1.0).sin())
}

/// First-order approach from `from` to `to` with time constant `tau_h`, `dt_h` after a step.
fn approach(from: f64, to: f64, dt_h: f64, tau_h: f64) -> f64 {
    to + (from - to) * (-dt_h / tau_h).exp()
}

fn env(s: Scenario, h: f64) -> Env {
    let (vt, vrh) = voyage(h);
    let base = Env { temp: vt, rh: vrh, co2: 450.0, gas: 10.0, flags: 0, stuck: false };
    let d = h / 24.0;
    match s {
        Scenario::Clean => {
            if d < 2.0 {
                Env { temp: 23.0, rh: 52.0, ..base }
            } else {
                base
            }
        }
        Scenario::HumidWarehouse => {
            if d < 5.0 {
                Env { temp: 27.0, rh: 80.0 + 3.0 * (TAU * h / 24.0).sin(), ..base }
            } else {
                base
            }
        }
        Scenario::ContainerRain => {
            if d < 2.0 {
                Env { temp: 28.0, rh: 78.0, ..base }
            } else {
                let hod = h % 24.0;
                // The container roof cools at night (smoothly, 00:00-06:00, coldest at
                // 03:00); the puck near the roof ends up in saturated air, below the day
                // air's dew point (~25.7 °C).
                let bump = if hod < 6.0 { 0.5 - 0.5 * (TAU * hod / 6.0).cos() } else { 0.0 };
                Env { temp: 30.0 - 10.0 * bump, rh: 78.0 + 19.0 * bump, ..base }
            }
        }
        Scenario::MoldOnset => {
            if d < 8.0 {
                base
            } else {
                let co2 = if d < 10.0 { 450.0 } else { 450.0 + 800.0 * (1.0 - (-(h - 240.0) / 12.0).exp()) };
                let gas = if d < 11.0 { 10.0 } else { 10.0 + 45.0 * (1.0 - (-(h - 264.0) / 8.0).exp()) };
                Env { temp: 25.0 + 0.5 * (TAU * h / 24.0).sin(), rh: 78.0, co2, gas, ..base }
            }
        }
        Scenario::DoorOpen => {
            if (288.0..289.0).contains(&h) {
                Env { temp: 30.0, rh: 65.0, co2: 1500.0, flags: rec::DOOR, ..base }
            } else {
                base
            }
        }
        Scenario::SensorFault => {
            let mut e = base;
            e.stuck = (6.0..9.0).contains(&d);
            e
        }
        Scenario::SaltCal => {
            // (start h, target RH) for each jar; temperature held at 25 °C.
            let steps = [(0.0, 75.3), (12.0, 32.8), (24.0, 84.3), (36.0, 50.0)];
            let mut rh = 50.0;
            let mut prev = 50.0;
            for (i, &(start, target)) in steps.iter().enumerate() {
                if h >= start {
                    let from = if i == 0 { 50.0 } else { prev };
                    rh = approach(from, target, h - start, 0.67);
                    // value reached at the next step's start, for continuity
                    let end = steps.get(i + 1).map(|x| x.0).unwrap_or(f64::MAX);
                    prev = approach(from, target, end - start, 0.67);
                }
            }
            let co2 = if h >= 36.0 { 420.0 } else { 600.0 }; // jars trap breath CO₂
            Env { temp: 25.0, rh, co2, gas: 10.0, flags: 0, stuck: false }
        }
        Scenario::RemovedMidway => {
            if (240.0..246.0).contains(&h) {
                Env { temp: 22.0, rh: 45.0, ..base }
            } else {
                base
            }
        }
        Scenario::DryBox => Env { temp: 22.0 + 0.3 * (TAU * h / 24.0).sin(), rh: 45.0, ..base },
        Scenario::FridgeCondensation => {
            // Room 26 °C / 60 % for 4 h, fridge 4 °C / 85 % for 4 h, room again.
            if h < 4.0 {
                Env { temp: 26.0, rh: 60.0, ..base }
            } else if h < 8.0 {
                // A potted puck in its case follows air temperature with τ ≈ 45 min.
                let t = approach(26.0, 4.0, h - 4.0, 0.75);
                Env { temp: t, rh: approach(60.0, 85.0, h - 4.0, 0.75), ..base }
            } else {
                let t = approach(4.0, 26.0, h - 8.0, 0.75);
                // Water condenses on the cold sensor until it warms past the room dew point (~17.6 °C).
                let rh = if t < 17.6 { 99.0 } else { approach(99.0, 60.0, h - 8.0 - 0.7, 0.3).max(60.0) };
                Env { temp: t, rh, ..base }
            }
        }
    }
}

/// Wall-probe temperature, motion (RMS milli-g) and whether the magnet is on steel.
fn wall_motion(s: Scenario, h: f64, e: &Env) -> (f64, f64, bool) {
    let d = h / 24.0;
    let free = |motion: f64| (e.temp, motion, false); // probe in air, not on steel
    match s {
        Scenario::SaltCal | Scenario::FridgeCondensation | Scenario::DryBox => return free(1.0),
        Scenario::RemovedMidway if (240.0..246.0).contains(&h) => return free(1.0),
        _ => {}
    }
    let stat = s.stationary_days();
    if d < stat {
        // Parked in a warehouse: wall close to the air, almost no motion.
        return (e.temp - 0.5, 2.0, true);
    }
    let motion = if stat > 0.0 && d < stat + 0.1 {
        150.0 // truck to port
    } else {
        40.0 + 15.0 * (TAU * h / 37.0).sin() // ship roll and swell
    };
    let wall = if s == Scenario::ContainerRain {
        let hod = h % 24.0;
        if hod < 6.0 {
            30.0 - 14.0 * (0.5 - 0.5 * (TAU * hod / 6.0).cos())
        } else {
            30.0 + 4.0 * (std::f64::consts::PI * (hod - 6.0) / 18.0).sin()
        }
    } else {
        // Steel follows sun and night much more than the air inside.
        25.0 + 6.0 * (TAU * h / 24.0).sin()
    };
    (wall, motion, true)
}

/// Small calibration offset the simulated sensor carries (within SHT45 tolerance).
const RH_OFFSET: f64 = 0.6;
const TEMP_OFFSET: f64 = 0.05;

/// Run the simulation and return signed frames in sequence order.
pub fn simulate(cfg: &SimConfig, sk: &SigningKey) -> Vec<Frame> {
    let (tick, gas_every, co2_every) = cadence(cfg.model);
    let mut rng = Rng(cfg.seed ^ 0xA5A5_5A5A_0F0F_F0F0);
    let total_s = (cfg.days * 86400.0).round() as u64;
    let n_ticks = total_s / tick as u64;
    let mut frames: Vec<Frame> = Vec::new();
    let mut records: Vec<Record> = Vec::new();
    let mut batch_start = cfg.start_t;
    let mut prev_hash = [0u8; 32];
    let mut last_trh: Option<(i16, u16)> = None;
    let hdr_flags = hdr::CLOCK_SYNCED | if cfg.model == Model::Live { hdr::LIVE } else { 0 };

    let flush = |records: &mut Vec<Record>, frames: &mut Vec<Frame>, prev_hash: &mut [u8; 32], start: u32| {
        if records.is_empty() {
            return;
        }
        let header = Header {
            flags: hdr_flags,
            key_id: [0; 8],
            seq: frames.len() as u32,
            start_t: start,
            prev_hash: *prev_hash,
            fw_build: cfg.fw_build,
            boot_count: 1,
            placement: cfg.scenario.placement(),
        };
        let f = Frame::sign(header, std::mem::take(records), sk);
        *prev_hash = f.batch_hash();
        frames.push(f);
    };

    for i in 0..n_ticks {
        let t = cfg.start_t as u64 + i * tick as u64;
        if t >= batch_start as u64 + cfg.batch_s as u64 {
            flush(&mut records, &mut frames, &mut prev_hash, batch_start);
            batch_start += cfg.batch_s * (((t - batch_start as u64) / cfg.batch_s as u64) as u32);
        }
        let h = (t - cfg.start_t as u64) as f64 / 3600.0;
        let e = env(cfg.scenario, h);
        let mut r = Record::empty((t - batch_start as u64) as u16);

        let (tc, rh) = match (e.stuck, last_trh) {
            (true, Some(v)) => v,
            _ => {
                let tc = ((e.temp + TEMP_OFFSET + rng.noise(0.03)) * 100.0).round() as i16;
                let rh = ((e.rh + RH_OFFSET + rng.noise(0.25)).clamp(0.0, 100.0) * 100.0).round() as u16;
                (tc, rh)
            }
        };
        last_trh = Some((tc, rh));
        r.temp_c_x100 = tc;
        r.rh_x100 = rh;
        if i % gas_every as u64 == 0 {
            r.gas_x10 = ((e.gas + rng.noise(1.0)).clamp(0.0, 100.0) * 10.0).round() as u16;
        }
        if i % co2_every as u64 == 0 {
            r.co2_ppm = (e.co2 + rng.noise(12.0)).round().max(0.0) as u16;
        }
        r.pressure_hpa_x10 = ((1013.2 + 2.0 * (TAU * h / 30.0).sin() + rng.noise(0.05)) * 10.0).round() as u16;
        let vbat = match cfg.model {
            Model::Seal => 3650.0 - 0.5 * h / 24.0,
            Model::Live => 3330.0 - 3.0 * h / 24.0,
        } + rng.noise(2.0);
        r.vbat_mv = vbat.round() as u16;
        r.flags = e.flags;
        let (wall, motion, mounted) = wall_motion(cfg.scenario, h, &e);
        r.wall_temp_c_x100 = ((wall + rng.noise(0.05)) * 100.0).round() as i16;
        r.motion_mg = (motion + rng.noise(3.0)).round().max(0.0) as u16;
        if mounted {
            r.flags |= rec::MOUNTED;
        }
        if cfg.scenario == Scenario::SensorFault && (i == 900 || i == 901) {
            r.co2_ppm = crate::wire::NONE_U16;
            r.flags |= rec::FAULT_CO2;
        }
        records.push(r);
    }
    flush(&mut records, &mut frames, &mut prev_hash, batch_start);
    frames
}

/// The device profile a bench run should use for this simulation, including the
/// scenario's calibration windows and expected passport results.
pub fn profile_for(cfg: &SimConfig, sensor_id: &str, sk: &SigningKey) -> DeviceProfile {
    let mut p = DeviceProfile::preset(cfg.model, sensor_id, &hex::encode(sk.verifying_key().as_bytes()));
    let t0 = cfg.start_t as u64;
    let hr = 3600u64;
    let mut ex = Expect::default();
    match cfg.scenario {
        Scenario::Clean => {
            ex.risk_band = Some("low".into());
            ex.condensation_max = Some(0);
        }
        Scenario::RemovedMidway => {
            ex.risk_band = Some("low".into());
            ex.removals_min = Some(1);
        }
        Scenario::DryBox => {
            ex.risk_band = Some("low".into());
            ex.moving_hours_max = Some(0.0);
        }
        Scenario::HumidWarehouse => {
            ex.risk_band = Some("watch".into());
            ex.condensation_max = Some(0);
        }
        Scenario::ContainerRain => {
            ex.risk_band = Some("high".into());
            ex.condensation_min = Some(5);
        }
        Scenario::MoldOnset => {
            ex.risk_band = Some("high".into());
            ex.co2_rise_min = Some(500);
            ex.gas_anomalies_min = Some(1);
        }
        Scenario::DoorOpen => {
            ex.risk_band = Some("low".into());
            ex.co2_rise_max = Some(0);
            ex.condensation_max = Some(0);
        }
        Scenario::SensorFault => {
            ex.risk_band = Some("low".into());
        }
        Scenario::SaltCal => {
            let w = |label: &str, from_h: u64, to_h: u64, rh: Option<f32>, co2: Option<f32>| CalWindow {
                label: label.into(),
                from_t: t0 + from_h * hr,
                to_t: t0 + to_h * hr,
                rh,
                temp_c: Some(25.0),
                co2_ppm: co2,
            };
            p.calibration = vec![
                w("NaCl jar 75.3 %RH @25 °C", 0, 12, Some(75.3), None),
                w("MgCl2 jar 32.8 %RH @25 °C", 12, 24, Some(32.8), None),
                w("KCl jar 84.3 %RH @25 °C", 24, 36, Some(84.3), None),
                w("fresh outdoor air ~420 ppm CO2", 36, 48, None, Some(420.0)),
            ];
        }
        Scenario::FridgeCondensation => {
            ex.condensation_min = Some(1);
        }
    }
    if cfg.scenario.placement() == placement::WALL && cfg.scenario != Scenario::DryBox {
        // A real voyage moves for days; a wall puck stays on the steel unless removed.
        ex.moving_hours_min = Some(100.0);
        if cfg.scenario != Scenario::RemovedMidway {
            ex.removals_max = Some(0);
        }
    }
    p.expect = Some(ex);
    p
}

/// Ways to damage a log, for proving the bench catches them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Corruption {
    /// Remove one batch from the middle.
    Drop,
    /// Change a reading after signing.
    Edit,
    /// Add a second, different batch with an existing sequence number.
    Fork,
    /// Sign the log with a different key than the registered one.
    WrongKey,
}

impl Corruption {
    pub fn parse(s: &str) -> Option<Corruption> {
        match s {
            "drop" => Some(Corruption::Drop),
            "edit" => Some(Corruption::Edit),
            "fork" => Some(Corruption::Fork),
            "wrongkey" => Some(Corruption::WrongKey),
            _ => None,
        }
    }
}

pub fn corrupt(frames: &mut Vec<Frame>, c: Corruption, seed: u64) {
    let mid = frames.len() / 2;
    match c {
        Corruption::Drop => {
            frames.remove(mid);
        }
        Corruption::Edit => {
            frames[mid].records[0].rh_x100 = frames[mid].records[0].rh_x100.saturating_sub(2000);
        }
        Corruption::Fork => {
            let mut g = frames[mid].clone();
            g.records[0].rh_x100 = g.records[0].rh_x100.saturating_sub(2000);
            let sk = sim_key(seed);
            let g = Frame::sign(g.header.clone(), g.records, &sk);
            frames.insert(mid + 1, g);
        }
        Corruption::WrongKey => {
            let other = sim_key(seed.wrapping_add(1_000_003));
            for f in frames.iter_mut() {
                *f = Frame::sign(f.header.clone(), f.records.clone(), &other);
            }
        }
    }
}

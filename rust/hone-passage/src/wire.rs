//! Puck wire format v2 ("PSG2"): what a Passage puck writes to flash and sends.
//! (v1 was never deployed and is not supported.)
//!
//! A puck groups its samples into **batches** (one per hour by default). Each batch is one
//! signed frame:
//!
//! ```text
//! frame  = header (64 bytes) || records (n × 20 bytes) || signature (64 bytes)
//! body   = header || records
//! batch_hash = SHA-256(body)                       -> SensorDataCommit.batch_hash
//! signature  = Ed25519(device key, "HONE-PASSAGE-BATCH-V2" || batch_hash)
//! ```
//!
//! Header (all integers little-endian):
//!
//! | offset | size | field | notes |
//! |---|---|---|---|
//! | 0  | 4  | magic        | `PSG2` |
//! | 4  | 1  | version      | 2 |
//! | 5  | 1  | flags        | bit0 LIVE model, bit1 clock synced |
//! | 6  | 2  | record_count | 0..=1024 |
//! | 8  | 8  | key_id       | first 8 bytes of SHA-256(device public key) |
//! | 16 | 4  | seq          | batch number, +1 per batch, never reused (kept in flash) |
//! | 20 | 4  | start_t      | Unix seconds of the batch start |
//! | 24 | 32 | prev_hash    | batch_hash of batch `seq-1`; zeros for seq 0 |
//! | 56 | 4  | fw_build     | firmware build id (allow-list) |
//! | 60 | 2  | boot_count   | increments each boot |
//! | 62 | 1  | placement    | 0 unknown, 1 wall, 2 door, 3 cargo, 4 bench (set at install) |
//! | 63 | 1  | reserved     | must be 0 |
//!
//! Record (20 bytes, one sample instant):
//!
//! | offset | size | field | missing value |
//! |---|---|---|---|
//! | 0  | 2 | dt_s (u16): seconds after start_t | — |
//! | 2  | 2 | temp_c ×100 (i16) | `0x8000` |
//! | 4  | 2 | rh % ×100 (u16) | `0xFFFF` |
//! | 6  | 2 | co2 ppm (u16) | `0xFFFF` |
//! | 8  | 2 | gas index ×10 (u16, 0–1000) | `0xFFFF` |
//! | 10 | 2 | pressure hPa ×10 (u16) | `0xFFFF` |
//! | 12 | 2 | battery mV (u16) | `0` |
//! | 14 | 2 | flags (u16), see [`rec`] | — |
//! | 16 | 2 | wall temp °C ×100 (i16), contact probe in the magnet base | `0x8000` |
//! | 18 | 2 | motion: RMS of |accel| − 1 g over the interval, milli-g (u16) | `0xFFFF` |
//!
//! The hash chain (`prev_hash`) makes a deleted, edited or re-ordered batch detectable.
//! Firmware must match `testdata/vectors-v2.json` byte for byte.

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::Reading;

pub const MAGIC: &[u8; 4] = b"PSG2";
pub const VERSION: u8 = 2;
pub const HEADER_LEN: usize = 64;
pub const RECORD_LEN: usize = 20;
pub const SIG_LEN: usize = 64;
pub const MAX_RECORDS: usize = 1024;
pub const SIGN_DOMAIN: &[u8] = b"HONE-PASSAGE-BATCH-V2";

pub const NONE_U16: u16 = 0xFFFF;
pub const NONE_I16: i16 = i16::MIN;

/// Header flag bits.
pub mod hdr {
    pub const LIVE: u8 = 1 << 0;
    pub const CLOCK_SYNCED: u8 = 1 << 1;
}

/// Where the puck was installed (header byte 62, set over BLE at install).
pub mod placement {
    pub const UNKNOWN: u8 = 0;
    /// Magnet on a container wall, corner post or top rail.
    pub const WALL: u8 = 1;
    /// Magnet on the door frame, at the seam (relay / antenna puck).
    pub const DOOR: u8 = 2;
    /// Inside the cargo (between bags); not magnet-mounted.
    pub const CARGO: u8 = 3;
    /// Bench or lab test; not magnet-mounted.
    pub const BENCH: u8 = 4;
    pub fn name(p: u8) -> &'static str {
        match p {
            WALL => "wall",
            DOOR => "door",
            CARGO => "cargo",
            BENCH => "bench",
            _ => "unknown",
        }
    }
    /// Placements where the puck must be held to steel by its magnet.
    pub fn magnet_mounted(p: u8) -> bool {
        p == WALL || p == DOOR
    }
}

/// Record flag bits.
pub mod rec {
    /// Light seen / door open.
    pub const DOOR: u16 = 1 << 0;
    /// Case opened (tamper switch).
    pub const TAMPER: u16 = 1 << 1;
    /// Shock or drop over the accelerometer threshold.
    pub const SHOCK: u16 = 1 << 2;
    /// SHT45 heater ran before this sample (RH reads low for a short time).
    pub const HEATER: u16 = 1 << 3;
    pub const FAULT_TRH: u16 = 1 << 4;
    pub const FAULT_CO2: u16 = 1 << 5;
    pub const FAULT_GAS: u16 = 1 << 6;
    pub const FAULT_PRESSURE: u16 = 1 << 7;
    pub const LOW_BATTERY: u16 = 1 << 8;
    /// Held to steel by the magnet at this sample (mount switch closed). State, not an edge.
    pub const MOUNTED: u16 = 1 << 9;
    pub const FAULT_WALL: u16 = 1 << 10;
    pub const FAULT_MOTION: u16 = 1 << 11;
    pub const FAULTS: u16 = FAULT_TRH | FAULT_CO2 | FAULT_GAS | FAULT_PRESSURE | FAULT_WALL | FAULT_MOTION;
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WireError {
    Short { need: usize, have: usize },
    BadMagic,
    BadVersion(u8),
    TooManyRecords(usize),
    ReservedNotZero,
    KeyIdMismatch,
    BadSignature,
    BadHex(String),
    NoFrames,
}

impl std::fmt::Display for WireError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            WireError::Short { need, have } => write!(f, "frame truncated: need {need} bytes, have {have}"),
            WireError::BadMagic => write!(f, "not a PSG2 frame (bad magic)"),
            WireError::BadVersion(v) => write!(f, "unsupported frame version {v}"),
            WireError::TooManyRecords(n) => write!(f, "record_count {n} exceeds {MAX_RECORDS}"),
            WireError::ReservedNotZero => write!(f, "reserved header bytes are not zero"),
            WireError::KeyIdMismatch => write!(f, "key_id does not match the device public key"),
            WireError::BadSignature => write!(f, "signature does not verify"),
            WireError::BadHex(l) => write!(f, "bad hex line: {l}"),
            WireError::NoFrames => write!(f, "no PSG2 frames found"),
        }
    }
}
impl std::error::Error for WireError {}

/// One sample instant. Raw integer fields, exactly as on the wire.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Record {
    pub dt_s: u16,
    pub temp_c_x100: i16,
    pub rh_x100: u16,
    pub co2_ppm: u16,
    pub gas_x10: u16,
    pub pressure_hpa_x10: u16,
    pub vbat_mv: u16,
    pub flags: u16,
    pub wall_temp_c_x100: i16,
    pub motion_mg: u16,
}

impl Record {
    /// A record at `dt_s` with every sensor missing.
    pub fn empty(dt_s: u16) -> Self {
        Record {
            dt_s,
            temp_c_x100: NONE_I16,
            rh_x100: NONE_U16,
            co2_ppm: NONE_U16,
            gas_x10: NONE_U16,
            pressure_hpa_x10: NONE_U16,
            vbat_mv: 0,
            flags: 0,
            wall_temp_c_x100: NONE_I16,
            motion_mg: NONE_U16,
        }
    }
    pub fn wall_temp_c(&self) -> Option<f32> {
        (self.wall_temp_c_x100 != NONE_I16).then(|| self.wall_temp_c_x100 as f32 / 100.0)
    }
    pub fn motion_mg(&self) -> Option<f32> {
        (self.motion_mg != NONE_U16).then(|| self.motion_mg as f32)
    }
    pub fn mounted(&self) -> bool {
        self.flags & rec::MOUNTED != 0
    }
    pub fn temp_c(&self) -> Option<f32> {
        (self.temp_c_x100 != NONE_I16).then(|| self.temp_c_x100 as f32 / 100.0)
    }
    pub fn rh(&self) -> Option<f32> {
        (self.rh_x100 != NONE_U16).then(|| self.rh_x100 as f32 / 100.0)
    }
    pub fn co2(&self) -> Option<f32> {
        (self.co2_ppm != NONE_U16).then(|| self.co2_ppm as f32)
    }
    pub fn gas(&self) -> Option<f32> {
        (self.gas_x10 != NONE_U16).then(|| self.gas_x10 as f32 / 10.0)
    }
    pub fn pressure_hpa(&self) -> Option<f32> {
        (self.pressure_hpa_x10 != NONE_U16).then(|| self.pressure_hpa_x10 as f32 / 10.0)
    }
    pub fn vbat_mv(&self) -> Option<u16> {
        (self.vbat_mv != 0).then_some(self.vbat_mv)
    }

    fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.dt_s.to_le_bytes());
        out.extend_from_slice(&self.temp_c_x100.to_le_bytes());
        out.extend_from_slice(&self.rh_x100.to_le_bytes());
        out.extend_from_slice(&self.co2_ppm.to_le_bytes());
        out.extend_from_slice(&self.gas_x10.to_le_bytes());
        out.extend_from_slice(&self.pressure_hpa_x10.to_le_bytes());
        out.extend_from_slice(&self.vbat_mv.to_le_bytes());
        out.extend_from_slice(&self.flags.to_le_bytes());
        out.extend_from_slice(&self.wall_temp_c_x100.to_le_bytes());
        out.extend_from_slice(&self.motion_mg.to_le_bytes());
    }

    fn read(b: &[u8]) -> Self {
        let u = |i: usize| u16::from_le_bytes([b[i], b[i + 1]]);
        Record {
            dt_s: u(0),
            temp_c_x100: i16::from_le_bytes([b[2], b[3]]),
            rh_x100: u(4),
            co2_ppm: u(6),
            gas_x10: u(8),
            pressure_hpa_x10: u(10),
            vbat_mv: u(12),
            flags: u(14),
            wall_temp_c_x100: i16::from_le_bytes([b[16], b[17]]),
            motion_mg: u(18),
        }
    }
}

/// Frame header (record_count is derived from the records).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Header {
    pub flags: u8,
    pub key_id: [u8; 8],
    pub seq: u32,
    pub start_t: u32,
    pub prev_hash: [u8; 32],
    pub fw_build: u32,
    pub boot_count: u16,
    pub placement: u8,
}

/// One signed batch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Frame {
    pub header: Header,
    pub records: Vec<Record>,
    pub signature: [u8; 64],
}

/// First 8 bytes of SHA-256 of the 32-byte Ed25519 public key.
pub fn key_id(pk: &VerifyingKey) -> [u8; 8] {
    let d = Sha256::digest(pk.as_bytes());
    let mut id = [0u8; 8];
    id.copy_from_slice(&d[..8]);
    id
}

/// The bytes the device signs: domain separator followed by the batch hash.
pub fn signing_message(batch_hash: &[u8; 32]) -> Vec<u8> {
    let mut m = Vec::with_capacity(SIGN_DOMAIN.len() + 32);
    m.extend_from_slice(SIGN_DOMAIN);
    m.extend_from_slice(batch_hash);
    m
}

fn body_bytes(h: &Header, records: &[Record]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_LEN + records.len() * RECORD_LEN);
    out.extend_from_slice(MAGIC);
    out.push(VERSION);
    out.push(h.flags);
    out.extend_from_slice(&(records.len() as u16).to_le_bytes());
    out.extend_from_slice(&h.key_id);
    out.extend_from_slice(&h.seq.to_le_bytes());
    out.extend_from_slice(&h.start_t.to_le_bytes());
    out.extend_from_slice(&h.prev_hash);
    out.extend_from_slice(&h.fw_build.to_le_bytes());
    out.extend_from_slice(&h.boot_count.to_le_bytes());
    out.push(h.placement);
    out.push(0);
    for r in records {
        r.write(&mut out);
    }
    out
}

impl Frame {
    /// Build and sign a frame. `header.key_id` is overwritten with the signer's key id.
    pub fn sign(mut header: Header, records: Vec<Record>, sk: &SigningKey) -> Frame {
        assert!(records.len() <= MAX_RECORDS, "too many records in one batch");
        header.key_id = key_id(&sk.verifying_key());
        let hash = Sha256::digest(body_bytes(&header, &records)).into();
        let signature = sk.sign(&signing_message(&hash)).to_bytes();
        Frame { header, records, signature }
    }

    pub fn body(&self) -> Vec<u8> {
        body_bytes(&self.header, &self.records)
    }

    pub fn batch_hash(&self) -> [u8; 32] {
        Sha256::digest(self.body()).into()
    }

    pub fn batch_hash_hex(&self) -> String {
        hex::encode(self.batch_hash())
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = self.body();
        out.extend_from_slice(&self.signature);
        out
    }

    /// Decode one frame from the front of `b`. Returns the frame and the bytes used.
    pub fn decode(b: &[u8]) -> Result<(Frame, usize), WireError> {
        if b.len() < HEADER_LEN {
            return Err(WireError::Short { need: HEADER_LEN, have: b.len() });
        }
        if &b[0..4] != MAGIC {
            return Err(WireError::BadMagic);
        }
        if b[4] != VERSION {
            return Err(WireError::BadVersion(b[4]));
        }
        let n = u16::from_le_bytes([b[6], b[7]]) as usize;
        if n > MAX_RECORDS {
            return Err(WireError::TooManyRecords(n));
        }
        if b[63] != 0 {
            return Err(WireError::ReservedNotZero);
        }
        let total = HEADER_LEN + n * RECORD_LEN + SIG_LEN;
        if b.len() < total {
            return Err(WireError::Short { need: total, have: b.len() });
        }
        let u32_at = |i: usize| u32::from_le_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
        let mut key_id = [0u8; 8];
        key_id.copy_from_slice(&b[8..16]);
        let mut prev_hash = [0u8; 32];
        prev_hash.copy_from_slice(&b[24..56]);
        let header = Header {
            flags: b[5],
            key_id,
            seq: u32_at(16),
            start_t: u32_at(20),
            prev_hash,
            fw_build: u32_at(56),
            boot_count: u16::from_le_bytes([b[60], b[61]]),
            placement: b[62],
        };
        let records = (0..n)
            .map(|i| Record::read(&b[HEADER_LEN + i * RECORD_LEN..HEADER_LEN + (i + 1) * RECORD_LEN]))
            .collect();
        let mut signature = [0u8; 64];
        signature.copy_from_slice(&b[total - SIG_LEN..total]);
        Ok((Frame { header, records, signature }, total))
    }

    /// Check the key id and the signature (strict Ed25519 verification).
    pub fn verify(&self, pk: &VerifyingKey) -> Result<(), WireError> {
        if self.header.key_id != key_id(pk) {
            return Err(WireError::KeyIdMismatch);
        }
        let sig = Signature::from_bytes(&self.signature);
        pk.verify_strict(&signing_message(&self.batch_hash()), &sig)
            .map_err(|_| WireError::BadSignature)
    }

    /// Unix time of a record in this frame.
    pub fn record_t(&self, r: &Record) -> u64 {
        self.header.start_t as u64 + r.dt_s as u64
    }

    /// Readings for the passport scorer. Records without temperature and RH are skipped
    /// (firmware samples T/RH on every record unless the T/RH sensor has failed).
    pub fn readings(&self, sensor_id: &str) -> Vec<Reading> {
        self.records
            .iter()
            .filter_map(|r| {
                Some(Reading {
                    t: self.record_t(r),
                    puck: sensor_id.to_string(),
                    temp_c: r.temp_c()?,
                    rh: r.rh()?,
                    co2_ppm: r.co2(),
                    gas_index: r.gas(),
                    wall_temp_c: r.wall_temp_c(),
                    motion_mg: r.motion_mg(),
                    flags: r.flags,
                })
            })
            .collect()
    }
}

/// Decode a stream of concatenated binary frames.
pub fn decode_stream(mut b: &[u8]) -> Result<Vec<Frame>, WireError> {
    let mut out = Vec::new();
    while !b.is_empty() {
        let (f, used) = Frame::decode(b)?;
        out.push(f);
        b = &b[used..];
    }
    Ok(out)
}

/// Encode frames as one binary stream.
pub fn encode_stream(frames: &[Frame]) -> Vec<u8> {
    frames.iter().flat_map(|f| f.encode()).collect()
}

/// Encode frames as text: one `PSG <hex>` line per frame (what firmware prints on serial).
pub fn encode_hex_lines(frames: &[Frame]) -> String {
    frames.iter().map(|f| format!("PSG {}\n", hex::encode(f.encode()))).collect()
}

/// Read a device log: either a binary stream (starts with `PSG2`) or text where each frame
/// is one line of hex, optionally prefixed by `PSG `. Other text lines (boot messages,
/// debug output) are ignored, so a raw serial capture works as is.
pub fn parse_log(bytes: &[u8]) -> Result<Vec<Frame>, WireError> {
    if bytes.starts_with(MAGIC) {
        return decode_stream(bytes);
    }
    let text = String::from_utf8_lossy(bytes);
    let magic_hex = hex::encode(MAGIC);
    let mut out = Vec::new();
    for line in text.lines() {
        let l = line.trim();
        let l = l.strip_prefix("PSG ").unwrap_or(l).trim();
        if !l.to_ascii_lowercase().starts_with(&magic_hex) {
            continue;
        }
        let raw = hex::decode(l).map_err(|_| WireError::BadHex(l.chars().take(40).collect()))?;
        let (f, used) = Frame::decode(&raw)?;
        if used != raw.len() {
            return Err(WireError::BadHex(format!("{} trailing bytes after frame", raw.len() - used)));
        }
        out.push(f);
    }
    if out.is_empty() {
        return Err(WireError::NoFrames);
    }
    Ok(out)
}

/// Parse a 32-byte Ed25519 public key from hex.
pub fn pubkey_from_hex(h: &str) -> Result<VerifyingKey, String> {
    let b = hex::decode(h.trim()).map_err(|e| format!("pubkey hex: {e}"))?;
    let arr: [u8; 32] = b.try_into().map_err(|_| "pubkey must be 32 bytes".to_string())?;
    VerifyingKey::from_bytes(&arr).map_err(|e| format!("pubkey: {e}"))
}

// ── Golden test vectors ──────────────────────────────────────────────────────────────────

/// Fixed inputs for the golden vector. Firmware ports encode these and compare.
pub fn vector_inputs() -> (SigningKey, Header, Vec<Record>) {
    let sk = SigningKey::from_bytes(&[7u8; 32]);
    let header = Header {
        flags: hdr::CLOCK_SYNCED,
        key_id: [0; 8],
        seq: 5,
        start_t: 1_800_000_000,
        prev_hash: [0xAB; 32],
        fw_build: 0x0102_0304,
        boot_count: 9,
        placement: placement::WALL,
    };
    let mut r0 = Record::empty(0);
    r0.temp_c_x100 = 2431;
    r0.rh_x100 = 6120;
    r0.co2_ppm = 452;
    r0.gas_x10 = 104;
    r0.pressure_hpa_x10 = 10132;
    r0.vbat_mv = 3642;
    r0.flags = rec::MOUNTED;
    r0.wall_temp_c_x100 = 1987;
    r0.motion_mg = 42;
    let mut r1 = Record::empty(600);
    r1.temp_c_x100 = -150;
    r1.rh_x100 = 9875;
    r1.vbat_mv = 3641;
    r1.flags = rec::DOOR | rec::SHOCK | rec::MOUNTED;
    r1.wall_temp_c_x100 = -310;
    r1.motion_mg = 1830;
    let mut r2 = Record::empty(1200);
    r2.flags = rec::FAULT_TRH | rec::FAULT_WALL;
    r2.gas_x10 = 1000;
    r2.motion_mg = 0;
    (sk, header, vec![r0, r1, r2])
}

/// The golden vector as JSON (written to `testdata/vectors-v2.json`).
pub fn golden_vector_json() -> serde_json::Value {
    let (sk, header, records) = vector_inputs();
    let f = Frame::sign(header, records.clone(), &sk);
    let hash = f.batch_hash();
    serde_json::json!({
        "format": "PSG2",
        "note": "Golden vector for the Passage puck wire format v2. Firmware must reproduce body_hex, batch_hash_hex and signature_hex exactly from these inputs. The secret key is a TEST key (32 bytes of 0x07); never use it on a device.",
        "test_secret_key_hex": hex::encode(sk.to_bytes()),
        "public_key_hex": hex::encode(sk.verifying_key().as_bytes()),
        "key_id_hex": hex::encode(f.header.key_id),
        "header": {
            "flags": f.header.flags,
            "seq": f.header.seq,
            "start_t": f.header.start_t,
            "prev_hash_hex": hex::encode(f.header.prev_hash),
            "fw_build": f.header.fw_build,
            "boot_count": f.header.boot_count,
            "placement": f.header.placement,
        },
        "records": records,
        "body_hex": hex::encode(f.body()),
        "batch_hash_hex": hex::encode(hash),
        "signing_message_hex": hex::encode(signing_message(&hash)),
        "signature_hex": hex::encode(f.signature),
        "frame_hex": hex::encode(f.encode()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> (SigningKey, Frame) {
        let (sk, h, rs) = vector_inputs();
        let f = Frame::sign(h, rs, &sk);
        (sk, f)
    }

    #[test]
    fn layout_sizes() {
        let (_, f) = sample();
        assert_eq!(f.body().len(), HEADER_LEN + 3 * RECORD_LEN);
        assert_eq!(f.encode().len(), HEADER_LEN + 3 * RECORD_LEN + SIG_LEN);
        assert_eq!(&f.encode()[0..4], b"PSG2");
    }

    #[test]
    fn round_trip_and_verify() {
        let (sk, f) = sample();
        let (g, used) = Frame::decode(&f.encode()).unwrap();
        assert_eq!(used, f.encode().len());
        assert_eq!(g, f);
        g.verify(&sk.verifying_key()).unwrap();
        assert_eq!(g.records[1].temp_c(), Some(-1.5));
        assert_eq!(g.records[2].rh(), None);
        assert_eq!(g.records[2].gas(), Some(100.0));
        assert_eq!(g.records[1].wall_temp_c(), Some(-3.1));
        assert_eq!(g.records[1].motion_mg(), Some(1830.0));
        assert!(g.records[0].mounted() && !g.records[2].mounted());
        assert_eq!(g.records[2].wall_temp_c(), None);
        assert_eq!(g.header.placement, placement::WALL);
    }

    #[test]
    fn tampering_is_caught() {
        let (sk, f) = sample();
        let mut g = f.clone();
        g.records[0].rh_x100 = 5000;
        assert_eq!(g.verify(&sk.verifying_key()), Err(WireError::BadSignature));
        let other = SigningKey::from_bytes(&[9u8; 32]);
        assert_eq!(f.verify(&other.verifying_key()), Err(WireError::KeyIdMismatch));
    }

    #[test]
    fn decode_rejects_bad_input() {
        let (_, f) = sample();
        let mut b = f.encode();
        assert!(matches!(Frame::decode(&b[..70]), Err(WireError::Short { .. })));
        b[4] = 1;
        assert_eq!(Frame::decode(&b).unwrap_err(), WireError::BadVersion(1));
        let mut b = f.encode();
        b[0] = b'X';
        assert_eq!(Frame::decode(&b).unwrap_err(), WireError::BadMagic);
        let mut b = f.encode();
        b[63] = 1;
        assert_eq!(Frame::decode(&b).unwrap_err(), WireError::ReservedNotZero);
    }

    #[test]
    fn hex_log_ignores_noise() {
        let (_, f) = sample();
        let text = format!("boot ok v1.2\n{}garbage line\n  {}\n", encode_hex_lines(&[f.clone()]), hex::encode(f.encode()));
        let frames = parse_log(text.as_bytes()).unwrap();
        assert_eq!(frames, vec![f.clone(), f.clone()]);
        assert_eq!(parse_log(&encode_stream(&[f.clone(), f.clone()])).unwrap().len(), 2);
        assert_eq!(parse_log(b"nothing here").unwrap_err(), WireError::NoFrames);
    }

    #[test]
    fn readings_skip_records_without_trh() {
        let (_, f) = sample();
        let rs = f.readings("puck-1");
        assert_eq!(rs.len(), 2);
        assert_eq!(rs[1].t, 1_800_000_600);
        assert_eq!(rs[0].co2_ppm, Some(452.0));
        assert_eq!(rs[0].wall_temp_c, Some(19.87));
        assert_eq!(rs[1].flags & rec::DOOR, rec::DOOR);
    }

    /// The committed golden vector must match the encoder. If this fails after an
    /// intentional format change, bump VERSION and regenerate with `puck-sim vectors`.
    #[test]
    fn golden_vector_matches() {
        let committed: serde_json::Value =
            serde_json::from_str(include_str!("../testdata/vectors-v2.json")).unwrap();
        assert_eq!(committed, golden_vector_json());
    }
}

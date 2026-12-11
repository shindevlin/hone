//! Zero-knowledge proofs for HONE.
//!
//! # Sensor area proofs (`hone-area-proof/1`)
//!
//! A device proves "this reading was taken inside this map area" without
//! showing where inside it. The exact spot never leaves the device.
//!
//! How: the device commits to its latitude and longitude (in microdegrees)
//! with Pedersen commitments on Ristretto, then gives one aggregated
//! Bulletproofs range proof that
//!
//! ```text
//!   lat - lat_lo >= 0,   lat_hi - lat >= 0,
//!   lon - lon_lo >= 0,   lon_hi - lon >= 0      (each < 2^32)
//! ```
//!
//! The verifier rebuilds those four commitments from the two location
//! commitments alone (Pedersen commitments add up), so it learns the area and
//! nothing else. The proof is about 750 bytes and needs no trusted setup.
//!
//! The proof is bound to one reading through a context (see
//! [`reading_context`]): a proof copied onto another reading fails.
//!
//! What it does NOT prove: that the GPS fix itself is honest. It proves the
//! signed device's own claimed position is inside the area. Trust in the fix
//! comes from the device key (SENSOR_KEY_REGISTER) and, later, from attested
//! GNSS and neighbour cross-checks (see the HONE ZK roadmap).
//!
//! Where it travels: inside the reading in the batch body, under the key
//! `area_proof`. The batch body is hashed into SENSOR_DATA_COMMIT's
//! `batch_hash`, which the device key signs, so no chain format changes.

use bulletproofs::{BulletproofGens, PedersenGens, RangeProof};
use curve25519_dalek::ristretto::{CompressedRistretto, RistrettoPoint};
use curve25519_dalek::scalar::Scalar;
use merlin::Transcript;
use rand::rngs::OsRng;
use rand::{CryptoRng, RngCore};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Wire version tag. Also the transcript domain separator.
pub const AREA_PROOF_TAG: &str = "hone-area-proof/1";
/// Proving scheme name carried in the proof.
pub const AREA_PROOF_SCHEME: &str = "bulletproofs-ristretto-range32x4";
/// Bits per range proof.
const RANGE_BITS: usize = 32;
/// Four ranges: lat low, lat high, lon low, lon high.
const PARTIES: usize = 4;

/// Microdegrees in one degree.
pub const E6: i64 = 1_000_000;
const LAT_SHIFT: i64 = 90 * E6;
const LON_SHIFT: i64 = 180 * E6;

/// Smallest area side we will prove, in microdegrees (0.001 deg, about 110 m).
/// A smaller box would all but give the spot away.
pub const MIN_SPAN_E6: i64 = 1_000;
/// The map's standard cell: 0.01 deg (about 1.1 km), the same blur the
/// recorders already use for `fix`.
pub const DEFAULT_CELL_E6: i64 = 10_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ZkError {
    /// Coordinates outside the world or not inside the area.
    OutOfArea,
    /// Area malformed (lo > hi, outside the world, or smaller than MIN_SPAN_E6).
    BadArea(&'static str),
    /// Hex or point decoding failed.
    Decode(&'static str),
    /// The proof does not verify.
    Invalid,
    /// Wrong version or scheme.
    Unsupported,
}

impl std::fmt::Display for ZkError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ZkError::OutOfArea => write!(f, "position is not inside the area"),
            ZkError::BadArea(w) => write!(f, "bad area: {w}"),
            ZkError::Decode(w) => write!(f, "decode failed: {w}"),
            ZkError::Invalid => write!(f, "proof does not verify"),
            ZkError::Unsupported => write!(f, "unsupported proof version or scheme"),
        }
    }
}
impl std::error::Error for ZkError {}

/// A latitude/longitude box, bounds inclusive, in microdegrees.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Area {
    pub lat_lo: i64,
    pub lat_hi: i64,
    pub lon_lo: i64,
    pub lon_hi: i64,
}

impl Area {
    /// The grid cell of side `size_e6` that holds the point. Cells are
    /// anchored at (-90, -180), so every node computes the same cell.
    pub fn grid_cell(lat_e6: i64, lon_e6: i64, size_e6: i64) -> Result<Area, ZkError> {
        check_point(lat_e6, lon_e6)?;
        if size_e6 < MIN_SPAN_E6 {
            return Err(ZkError::BadArea("cell smaller than MIN_SPAN_E6"));
        }
        // The north pole (lat = +90) belongs to the top row of cells.
        let lat_s = (lat_e6 + LAT_SHIFT).min(2 * LAT_SHIFT - 1);
        let lon_s = lon_e6 + LON_SHIFT;
        let lat_lo = (lat_s / size_e6) * size_e6 - LAT_SHIFT;
        let lon_lo = (lon_s / size_e6) * size_e6 - LON_SHIFT;
        let a = Area {
            lat_lo,
            // The top row also holds the pole itself.
            lat_hi: if lat_lo + size_e6 >= LAT_SHIFT { LAT_SHIFT } else { lat_lo + size_e6 - 1 },
            lon_lo,
            lon_hi: (lon_lo + size_e6 - 1).min(LON_SHIFT - 1),
        };
        a.check()?;
        Ok(a)
    }

    /// Stable short id for a grid cell, e.g. `g10000:12345:6789`.
    pub fn grid_id(&self, size_e6: i64) -> String {
        format!(
            "g{}:{}:{}",
            size_e6,
            (self.lat_lo + LAT_SHIFT) / size_e6,
            (self.lon_lo + LON_SHIFT) / size_e6
        )
    }

    /// Centre of the area: where the map draws the reading (the clearing point).
    pub fn centre(&self) -> (i64, i64) {
        (
            self.lat_lo + (self.lat_hi - self.lat_lo) / 2,
            self.lon_lo + (self.lon_hi - self.lon_lo) / 2,
        )
    }

    pub fn contains(&self, lat_e6: i64, lon_e6: i64) -> bool {
        (self.lat_lo..=self.lat_hi).contains(&lat_e6) && (self.lon_lo..=self.lon_hi).contains(&lon_e6)
    }

    fn check(&self) -> Result<(), ZkError> {
        if self.lat_lo > self.lat_hi || self.lon_lo > self.lon_hi {
            return Err(ZkError::BadArea("low bound above high bound"));
        }
        if self.lat_lo < -LAT_SHIFT || self.lat_hi > LAT_SHIFT {
            return Err(ZkError::BadArea("latitude outside -90..90"));
        }
        if self.lon_lo < -LON_SHIFT || self.lon_hi >= LON_SHIFT {
            return Err(ZkError::BadArea("longitude outside -180..180"));
        }
        // +1: bounds are inclusive, so a cell of side s has hi - lo = s - 1.
        if self.lat_hi - self.lat_lo + 1 < MIN_SPAN_E6 || self.lon_hi - self.lon_lo + 1 < MIN_SPAN_E6 {
            return Err(ZkError::BadArea("area smaller than MIN_SPAN_E6"));
        }
        Ok(())
    }

    fn shifted(&self) -> [u64; 4] {
        [
            (self.lat_lo + LAT_SHIFT) as u64,
            (self.lat_hi + LAT_SHIFT) as u64,
            (self.lon_lo + LON_SHIFT) as u64,
            (self.lon_hi + LON_SHIFT) as u64,
        ]
    }
}

fn check_point(lat_e6: i64, lon_e6: i64) -> Result<(), ZkError> {
    if !(-LAT_SHIFT..=LAT_SHIFT).contains(&lat_e6) || !(-LON_SHIFT..LON_SHIFT).contains(&lon_e6) {
        return Err(ZkError::OutOfArea);
    }
    Ok(())
}

/// The public proof. Goes in the reading as `area_proof`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AreaProof {
    /// Always `hone-area-proof/1`.
    pub v: String,
    /// Always `bulletproofs-ristretto-range32x4`.
    pub scheme: String,
    pub area: Area,
    /// Pedersen commitment to latitude, hex (32 bytes).
    pub c_lat: String,
    /// Pedersen commitment to longitude, hex (32 bytes).
    pub c_lon: String,
    /// Aggregated range proof, hex.
    pub proof: String,
}

/// The secret opening. Stays on the device. Only ever handed to a buyer who
/// paid for exact positions under a key grant, and never for a home zone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Opening {
    pub lat_e6: i64,
    pub lon_e6: i64,
    pub r_lat: String,
    pub r_lon: String,
}

fn gens() -> (PedersenGens, BulletproofGens) {
    (PedersenGens::default(), BulletproofGens::new(RANGE_BITS, PARTIES))
}

fn transcript(context: &[u8], area: &Area, c_lat: &CompressedRistretto, c_lon: &CompressedRistretto) -> Transcript {
    let mut t = Transcript::new(AREA_PROOF_TAG.as_bytes());
    t.append_message(b"context", context);
    t.append_u64(b"lat_lo", area.lat_lo as u64);
    t.append_u64(b"lat_hi", area.lat_hi as u64);
    t.append_u64(b"lon_lo", area.lon_lo as u64);
    t.append_u64(b"lon_hi", area.lon_hi as u64);
    t.append_message(b"c_lat", c_lat.as_bytes());
    t.append_message(b"c_lon", c_lon.as_bytes());
    t
}

/// Prove that (lat_e6, lon_e6) is inside `area`, bound to `context`.
pub fn prove(lat_e6: i64, lon_e6: i64, area: &Area, context: &[u8]) -> Result<(AreaProof, Opening), ZkError> {
    prove_with_rng(lat_e6, lon_e6, area, context, &mut OsRng)
}

pub fn prove_with_rng<R: RngCore + CryptoRng>(
    lat_e6: i64,
    lon_e6: i64,
    area: &Area,
    context: &[u8],
    rng: &mut R,
) -> Result<(AreaProof, Opening), ZkError> {
    area.check()?;
    check_point(lat_e6, lon_e6)?;
    if !area.contains(lat_e6, lon_e6) {
        return Err(ZkError::OutOfArea);
    }
    let (pc, bp) = gens();
    let lat_s = (lat_e6 + LAT_SHIFT) as u64;
    let lon_s = (lon_e6 + LON_SHIFT) as u64;
    let [lat_lo, lat_hi, lon_lo, lon_hi] = area.shifted();

    let r_lat = Scalar::random(rng);
    let r_lon = Scalar::random(rng);
    let c_lat = pc.commit(Scalar::from(lat_s), r_lat).compress();
    let c_lon = pc.commit(Scalar::from(lon_s), r_lon).compress();

    let values = [lat_s - lat_lo, lat_hi - lat_s, lon_s - lon_lo, lon_hi - lon_s];
    let blindings = [r_lat, -r_lat, r_lon, -r_lon];

    let mut t = transcript(context, area, &c_lat, &c_lon);
    let (proof, _commits) = RangeProof::prove_multiple_with_rng(&bp, &pc, &mut t, &values, &blindings, RANGE_BITS, rng)
        .map_err(|_| ZkError::Invalid)?;

    Ok((
        AreaProof {
            v: AREA_PROOF_TAG.to_string(),
            scheme: AREA_PROOF_SCHEME.to_string(),
            area: *area,
            c_lat: hex::encode(c_lat.as_bytes()),
            c_lon: hex::encode(c_lon.as_bytes()),
            proof: hex::encode(proof.to_bytes()),
        },
        Opening { lat_e6, lon_e6, r_lat: hex::encode(r_lat.as_bytes()), r_lon: hex::encode(r_lon.as_bytes()) },
    ))
}

fn point(hexs: &str, what: &'static str) -> Result<(CompressedRistretto, RistrettoPoint), ZkError> {
    let b = hex::decode(hexs).map_err(|_| ZkError::Decode(what))?;
    let c = CompressedRistretto::from_slice(&b).map_err(|_| ZkError::Decode(what))?;
    let p = c.decompress().ok_or(ZkError::Decode(what))?;
    Ok((c, p))
}

fn scalar(hexs: &str, what: &'static str) -> Result<Scalar, ZkError> {
    let b: [u8; 32] = hex::decode(hexs).map_err(|_| ZkError::Decode(what))?.try_into().map_err(|_| ZkError::Decode(what))?;
    Option::<Scalar>::from(Scalar::from_canonical_bytes(b)).ok_or(ZkError::Decode(what))
}

/// Check a proof against the context it should be bound to.
pub fn verify(p: &AreaProof, context: &[u8]) -> Result<(), ZkError> {
    if p.v != AREA_PROOF_TAG || p.scheme != AREA_PROOF_SCHEME {
        return Err(ZkError::Unsupported);
    }
    p.area.check()?;
    let (c_lat_c, c_lat) = point(&p.c_lat, "c_lat")?;
    let (c_lon_c, c_lon) = point(&p.c_lon, "c_lon")?;
    let proof_bytes = hex::decode(&p.proof).map_err(|_| ZkError::Decode("proof"))?;
    let proof = RangeProof::from_bytes(&proof_bytes).map_err(|_| ZkError::Decode("proof"))?;

    let (pc, bp) = gens();
    let [lat_lo, lat_hi, lon_lo, lon_hi] = p.area.shifted();
    let b = pc.B;
    let derived = [
        (c_lat - Scalar::from(lat_lo) * b).compress(),
        (Scalar::from(lat_hi) * b - c_lat).compress(),
        (c_lon - Scalar::from(lon_lo) * b).compress(),
        (Scalar::from(lon_hi) * b - c_lon).compress(),
    ];
    let mut t = transcript(context, &p.area, &c_lat_c, &c_lon_c);
    proof.verify_multiple(&bp, &pc, &mut t, &derived, RANGE_BITS).map_err(|_| ZkError::Invalid)
}

/// Check that an opening matches a proof's commitments (for a buyer who was
/// granted the exact position).
pub fn check_opening(p: &AreaProof, o: &Opening) -> Result<(), ZkError> {
    let pc = PedersenGens::default();
    let (_, c_lat) = point(&p.c_lat, "c_lat")?;
    let (_, c_lon) = point(&p.c_lon, "c_lon")?;
    let r_lat = scalar(&o.r_lat, "r_lat")?;
    let r_lon = scalar(&o.r_lon, "r_lon")?;
    check_point(o.lat_e6, o.lon_e6)?;
    let lat_s = (o.lat_e6 + LAT_SHIFT) as u64;
    let lon_s = (o.lon_e6 + LON_SHIFT) as u64;
    if pc.commit(Scalar::from(lat_s), r_lat) == c_lat && pc.commit(Scalar::from(lon_s), r_lon) == c_lon {
        Ok(())
    } else {
        Err(ZkError::Invalid)
    }
}

/// Canonical JSON: keys sorted at every level, no spaces. Independent of
/// serde_json's `preserve_order` feature.
pub fn canonical_json(v: &serde_json::Value) -> String {
    use serde_json::Value;
    match v {
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            let parts: Vec<String> = keys
                .into_iter()
                .map(|k| format!("{}:{}", Value::String(k.clone()), canonical_json(&m[k])))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(a) => format!("[{}]", a.iter().map(canonical_json).collect::<Vec<_>>().join(",")),
        other => other.to_string(),
    }
}

/// The context a reading's area proof is bound to:
/// `sha256("hone-area-proof/1" || sensor_id || 0x00 || canonical(reading without area_proof))`.
/// Any change to the reading (value, time, device) breaks the proof.
pub fn reading_context(sensor_id: &str, reading: &serde_json::Value) -> [u8; 32] {
    let mut r = reading.clone();
    if let Some(m) = r.as_object_mut() {
        m.remove("area_proof");
    }
    let mut h = Sha256::new();
    h.update(AREA_PROOF_TAG.as_bytes());
    h.update(sensor_id.as_bytes());
    h.update([0u8]);
    h.update(canonical_json(&r).as_bytes());
    h.finalize().into()
}

/// Convenience: prove for a reading and attach the proof as `area_proof`.
/// Returns the opening, which the caller keeps private.
pub fn attach_to_reading(
    sensor_id: &str,
    reading: &mut serde_json::Value,
    lat_e6: i64,
    lon_e6: i64,
    area: &Area,
) -> Result<Opening, ZkError> {
    let ctx = reading_context(sensor_id, reading);
    let (p, o) = prove(lat_e6, lon_e6, area, &ctx)?;
    if let Some(m) = reading.as_object_mut() {
        m.insert("area_proof".into(), serde_json::to_value(p).expect("serialize proof"));
    }
    Ok(o)
}

/// Convenience: verify the `area_proof` inside a reading. `Ok(None)` when the
/// reading carries no proof.
pub fn verify_reading(sensor_id: &str, reading: &serde_json::Value) -> Result<Option<Area>, ZkError> {
    let Some(pv) = reading.get("area_proof") else { return Ok(None) };
    let p: AreaProof = serde_json::from_value(pv.clone()).map_err(|_| ZkError::Decode("area_proof"))?;
    verify(&p, &reading_context(sensor_id, reading))?;
    Ok(Some(p.area))
}

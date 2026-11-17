//! hone-record: every signed HONE record, parsed and verified in one place.
//!
//! Relay spec (2026-11-16): every HONE device relays signed records over every radio it has,
//! and whoever reaches the internet posts them to the chain. Records are signed end to end by
//! their origin; relays never re-sign. This crate is the one verifier the node, the Pi/PC relay
//! (`hone-relay`) and, later via uniffi, the Android app all use, so a firmware and an app can
//! never again disagree about a signature without a golden vector failing first.
//!
//! Formats (golden vectors in `tests/vectors/flipper_frames.jsonl` at the repo root, shared
//! byte for byte with hone-firmware `tests/vectors/`):
//! - Flipper 'A' announce: v2 frame type 8 (firmware 1.x .. 2.4.x), self-signed, carries the
//!   full device pubkey and the owner account.
//! - Flipper 'C' legacy commit, 107 B: devid8 | group | count u16 | batch_hash32 | sig64
//!   (firmware 1.x .. 2.2.0, and >= 2.3.0 with sync off).
//! - Flipper 'S' seq'd commit, 144 B: legacy head | seq u32 | has_prev | prev_head32 | sig64
//!   (firmware >= 2.3.0 with sync on).
//! - Phone / Pi JSON sensor commits (`POST /api/sensor/commit` bodies).
//!
//! Every commit is signed over the chain's SENSOR_DATA_COMMIT canonical message (hone-node
//! tx.rs `canonical_signing_message`, a locked wire format), with `seq` / `prev_head` appended
//! for seq'd commits.

use ed25519_dalek::{Signature, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub mod store;

/// Envelope version this crate writes and reads.
pub const ENVELOPE_VER: u8 = 1;
/// Chain id every device signs with.
pub const CHAIN_ID: &str = "hone";
/// Flipper commit groups (index = the frame's group byte) and their value model.
pub const GROUPS: [&str; 6] = ["subghz", "wifi", "tags", "ir", "blecrowd", "sightings"];
pub const GROUP_TYPES: [&str; 6] = ["continuous", "continuous", "event", "event", "continuous", "event"];
pub const LEGACY_LEN: usize = 107;
pub const SEQD_LEN: usize = 144;
pub const ANNOUNCE_TYPE: u8 = 8;
pub const ANNOUNCE_BODY_MIN: usize = 56;
/// Most relay hops an envelope may list.
pub const MAX_HOPS: usize = 8;
/// Domain prefix of the record hash.
pub const RECORD_HASH_DOMAIN: &[u8] = b"hone-record/1\0";

// ── Errors ──────────────────────────────────────────────────────────────────

/// Signature errors. The Display strings are the node's own (tx.rs `verify_against_pubkey`),
/// so routing the node through this crate changes no error text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VerifyError {
    PubkeyHex,
    PubkeyLen,
    Pubkey(String),
    SigHex,
    SigLen,
    Verify(String),
}

impl std::fmt::Display for VerifyError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            VerifyError::PubkeyHex => write!(f, "device pubkey is not valid hex"),
            VerifyError::PubkeyLen => write!(f, "device pubkey must be 32 bytes"),
            VerifyError::Pubkey(e) => write!(f, "invalid device ed25519 public key: {}", e),
            VerifyError::SigHex => write!(f, "signature is not valid hex"),
            VerifyError::SigLen => write!(f, "signature must be 64 bytes"),
            VerifyError::Verify(e) => write!(f, "device signature verification failed: {}", e),
        }
    }
}
impl std::error::Error for VerifyError {}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    Version(u8),
    Malformed(String),
    Mismatch(String),
    Sig(VerifyError),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::Version(v) => write!(f, "unsupported envelope version {}", v),
            Error::Malformed(m) => write!(f, "malformed record: {}", m),
            Error::Mismatch(m) => write!(f, "record does not match its envelope: {}", m),
            Error::Sig(e) => write!(f, "{}", e),
        }
    }
}
impl std::error::Error for Error {}
impl From<VerifyError> for Error {
    fn from(e: VerifyError) -> Self { Error::Sig(e) }
}

fn bad(m: impl Into<String>) -> Error { Error::Malformed(m.into()) }

// ── Signatures ──────────────────────────────────────────────────────────────

/// Strict ed25519 verification (rejects small-order keys and non-canonical S, so a record
/// has exactly one valid signature and one record hash).
pub fn verify(pubkey: &[u8; 32], msg: &[u8], sig: &[u8; 64]) -> Result<(), VerifyError> {
    let vk = VerifyingKey::from_bytes(pubkey).map_err(|e| VerifyError::Pubkey(e.to_string()))?;
    vk.verify_strict(msg, &Signature::from_bytes(sig)).map_err(|e| VerifyError::Verify(e.to_string()))
}

/// Same check with hex inputs, in the node's order of checks and with its error text.
pub fn verify_hex(pubkey_hex: &str, msg: &[u8], sig_hex: &str) -> Result<(), VerifyError> {
    let pk = hex::decode(pubkey_hex).map_err(|_| VerifyError::PubkeyHex)?;
    let pk: [u8; 32] = pk.try_into().map_err(|_| VerifyError::PubkeyLen)?;
    let vk = VerifyingKey::from_bytes(&pk).map_err(|e| VerifyError::Pubkey(e.to_string()))?;
    let sig = hex::decode(sig_hex).map_err(|_| VerifyError::SigHex)?;
    let sig: [u8; 64] = sig.try_into().map_err(|_| VerifyError::SigLen)?;
    vk.verify_strict(msg, &Signature::from_bytes(&sig)).map_err(|e| VerifyError::Verify(e.to_string()))
}

fn hex32(s: &str, what: &str) -> Result<[u8; 32], Error> {
    let v = hex::decode(s).map_err(|_| bad(format!("{what} is not hex")))?;
    v.try_into().map_err(|_| bad(format!("{what} must be 32 bytes")))
}
fn hex64(s: &str, what: &str) -> Result<[u8; 64], Error> {
    let v = hex::decode(s).map_err(|_| bad(format!("{what} is not hex")))?;
    v.try_into().map_err(|_| bad(format!("{what} must be 64 bytes")))
}

// ── The chain's SENSOR_DATA_COMMIT message ──────────────────────────────────

fn js(s: &str) -> String { serde_json::to_string(s).expect("string serializes") }

/// The chain's canonical SENSOR_DATA_COMMIT signing message, byte for byte as hone-node tx.rs
/// `canonical_signing_message` builds it (insertion-ordered keys, serde_json string escaping).
/// LOCKED: every deployed device signer reproduces these bytes.
pub fn sensor_commit_message(
    chain_id: &str,
    sensor_id: &str,
    owner: &str,
    batch_hash: &str,
    reading_count: u64,
    sensor_type: &str,
    signed_by: &str,
) -> String {
    format!(
        "{{\"chain_id\":{},\"type\":\"SENSOR_DATA_COMMIT\",\"sensor_id\":{},\"owner\":{},\"batch_hash\":{},\"reading_count\":{},\"sensor_type\":{},\"signed_by\":{}}}",
        js(chain_id), js(sensor_id), js(owner), js(batch_hash), reading_count, js(sensor_type), js(signed_by)
    )
}

/// A sensor commit, whatever carried it (a Flipper frame or a JSON body).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Commit {
    pub sensor_id: String,
    pub owner: String,
    pub batch_hash: String,
    pub reading_count: u64,
    pub sensor_type: String,
    /// Seq'd commits only (Flipper 'S', sync on): the device's head counter.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    /// Seq'd commits only: the chain head the device built on (hex, 32 bytes).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev_head: Option<String>,
}

impl Commit {
    /// The exact bytes the origin signed.
    pub fn message(&self, chain_id: &str) -> String {
        let base = sensor_commit_message(chain_id, &self.sensor_id, &self.owner, &self.batch_hash,
            self.reading_count, &self.sensor_type, &self.owner);
        match (self.seq, &self.prev_head) {
            (None, _) => base,
            (Some(seq), None) => format!("{},\"seq\":{}}}", &base[..base.len() - 1], seq),
            (Some(seq), Some(p)) => format!("{},\"seq\":{},\"prev_head\":{}}}", &base[..base.len() - 1], seq, js(p)),
        }
    }
    pub fn is_seqd(&self) -> bool { self.seq.is_some() }
    /// Alerts go first in every relay store (spec rule 6).
    pub fn is_alert(&self) -> bool {
        self.sensor_type == "alert"
            || ["-alert", "-threat", "-jam"].iter().any(|s| self.sensor_id.ends_with(s))
    }
    /// `POST /api/sensor/commit` body for this commit.
    pub fn post_body(&self, sig_hex: &str, gateway_account: Option<&str>) -> serde_json::Value {
        let mut v = serde_json::json!({
            "sensor_id": self.sensor_id, "owner": self.owner, "batch_hash": self.batch_hash,
            "reading_count": self.reading_count, "sensor_type": self.sensor_type, "signature": sig_hex,
        });
        if let Some(s) = self.seq { v["seq"] = s.into(); }
        if let Some(p) = &self.prev_head { v["prev_head"] = p.clone().into(); }
        if let Some(g) = gateway_account.filter(|g| !g.is_empty()) { v["gateway_account"] = g.into(); }
        v
    }
}

/// Record hash: one value per signed record, whatever carried it. Dedup key on every relay
/// and on the chain's relay index.
pub fn record_hash(signed: &[u8], sig: &[u8; 64]) -> String {
    let mut h = Sha256::new();
    h.update(RECORD_HASH_DOMAIN);
    h.update(signed);
    h.update(sig);
    hex::encode(h.finalize())
}

/// Record hash of a commit given its signature hex (the node's view of a SensorDataCommit).
pub fn commit_record_hash(message: &str, sig_hex: &str) -> Option<String> {
    let sig: [u8; 64] = hex::decode(sig_hex).ok()?.try_into().ok()?;
    Some(record_hash(message.as_bytes(), &sig))
}

// ── Flipper frames ──────────────────────────────────────────────────────────

/// Flipper 'A' announce: v2 frame of type 8.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Announce {
    pub dev_id: [u8; 8],
    pub pubkey: [u8; 32],
    pub counter: u32,
    pub rtc_unix: u32,
    pub caps: u16,
    pub newest: u32,
    pub battery: u8,
    pub flags: u8,
    pub owner: String,
    pub signed: Vec<u8>,
    pub sig: [u8; 64],
}

pub const FLAG_SYNC_ON: u8 = 1 << 3;

fn le32(b: &[u8], at: usize) -> u32 { u32::from_le_bytes(b[at..at + 4].try_into().unwrap()) }

impl Announce {
    pub fn parse(f: &[u8]) -> Result<Self, Error> {
        if f.len() < 32 + 64 || f[0] != b'H' || f[1] != b'2' { return Err(bad("not a v2 frame")); }
        if f[2] != ANNOUNCE_TYPE { return Err(bad("not an announce frame")); }
        let blen = f[3] as usize;
        if blen < ANNOUNCE_BODY_MIN || f.len() != 32 + blen + 64 { return Err(bad("announce length")); }
        let body = &f[32..32 + blen];
        let owner_raw = &body[40..56];
        let end = owner_raw.iter().position(|&c| c == 0).unwrap_or(16);
        let owner = std::str::from_utf8(&owner_raw[..end]).map_err(|_| bad("owner is not utf-8"))?.trim().to_owned();
        Ok(Announce {
            dev_id: f[4..12].try_into().unwrap(),
            pubkey: body[0..32].try_into().unwrap(),
            counter: le32(f, 12),
            rtc_unix: le32(f, 16),
            caps: u16::from_le_bytes([body[32], body[33]]),
            newest: le32(body, 34),
            battery: body[38],
            flags: body[39],
            owner,
            signed: f[..32 + blen].to_vec(),
            sig: f[32 + blen..].try_into().unwrap(),
        })
    }
    /// Self-signed: the signature verifies under the pubkey it carries, and the header's
    /// device id is that key's first 8 bytes.
    pub fn verify(&self) -> Result<(), Error> {
        if self.dev_id != self.pubkey[..8] { return Err(Error::Mismatch("device id is not the pubkey prefix".into())); }
        verify(&self.pubkey, &self.signed, &self.sig).map_err(Error::Sig)
    }
    pub fn sync_on(&self) -> bool { self.flags & FLAG_SYNC_ON != 0 }
    pub fn record_hash(&self) -> String { record_hash(&self.signed, &self.sig) }
    pub fn frame(&self) -> Vec<u8> { [&self.signed[..], &self.sig[..]].concat() }
}

/// Flipper 'C' (legacy) or 'S' (seq'd) commit frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FrameCommit {
    pub dev_id: [u8; 8],
    pub group: u8,
    pub count: u16,
    pub hash: [u8; 32],
    pub seq: Option<u32>,
    pub prev_head: Option<[u8; 32]>,
    pub sig: [u8; 64],
}

impl FrameCommit {
    pub fn parse(f: &[u8]) -> Result<Self, Error> {
        let seqd = match f.len() { LEGACY_LEN => false, SEQD_LEN => true, n => return Err(bad(format!("commit length {n}"))) };
        let group = f[8];
        if group as usize >= GROUPS.len() { return Err(bad(format!("unknown group {group}"))); }
        let (seq, prev_head, sig_at) = if seqd {
            // The firmware writes has_prev as exactly 0 or 1; anything else is not its frame.
            let prev = match f[47] { 0 => None, 1 => Some(f[48..80].try_into().unwrap()), b => return Err(bad(format!("has_prev {b}"))) };
            (Some(le32(f, 43)), prev, 80)
        } else {
            (None, None, 43)
        };
        Ok(FrameCommit {
            dev_id: f[0..8].try_into().unwrap(),
            group,
            count: u16::from_le_bytes([f[9], f[10]]),
            hash: f[11..43].try_into().unwrap(),
            seq,
            prev_head,
            sig: f[sig_at..sig_at + 64].try_into().unwrap(),
        })
    }
    pub fn sensor_id(&self) -> String { format!("flipper-{}-{}", hex::encode(self.dev_id), GROUPS[self.group as usize]) }
    pub fn commit(&self, owner: &str) -> Commit {
        Commit {
            sensor_id: self.sensor_id(),
            owner: owner.to_owned(),
            batch_hash: hex::encode(self.hash),
            reading_count: self.count as u64,
            sensor_type: GROUP_TYPES[self.group as usize].to_owned(),
            seq: self.seq.map(u64::from),
            prev_head: self.prev_head.map(hex::encode),
        }
    }
}

// ── BLE fragments ───────────────────────────────────────────────────────────

/// One BLE advert fragment: manufacturer data (company 0xFFFF, company id stripped) =
/// 'H' | kind | seq u8 | idx<<4 | total | up to 23 bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fragment<'a> {
    pub kind: u8,
    pub seq: u8,
    pub idx: u8,
    pub total: u8,
    pub data: &'a [u8],
}

pub const COMPANY_ID: u16 = 0xFFFF;

pub fn parse_fragment(m: &[u8]) -> Option<Fragment<'_>> {
    if m.len() < 5 || m[0] != b'H' { return None; }
    let (idx, total) = (m[3] >> 4, m[3] & 0x0F);
    if total == 0 || idx >= total { return None; }
    Some(Fragment { kind: m[1], seq: m[2], idx, total, data: &m[4..] })
}

/// Reassembles fragments into frames. (kind, address, seq) names a frame only briefly: seq is
/// 8 bits and restarts on reboot, so partial frames expire after `ttl_ms`, finished ones after
/// `done_ms`, and a fragment that differs from the one held restarts the frame.
pub struct Assembler {
    ttl_ms: u64,
    done_ms: u64,
    max_keys: usize,
    partial: std::collections::HashMap<String, (u64, u8, Vec<Option<Vec<u8>>>)>,
    done: std::collections::HashMap<String, u64>,
}

impl Assembler {
    pub fn new(ttl_ms: u64, done_ms: u64, max_keys: usize) -> Self {
        Assembler { ttl_ms, done_ms, max_keys, partial: Default::default(), done: Default::default() }
    }
    /// Adds one fragment; returns the whole frame once every fragment is in.
    pub fn add(&mut self, key: &str, fr: &Fragment<'_>, now_ms: u64) -> Option<Vec<u8>> {
        if let Some(&t) = self.done.get(key) {
            if now_ms.saturating_sub(t) < self.done_ms { return None; }
            self.done.remove(key);
        }
        let stale = match self.partial.get(key) {
            Some((t0, total, parts)) => now_ms.saturating_sub(*t0) > self.ttl_ms || *total != fr.total
                || parts[fr.idx as usize].as_deref().is_some_and(|p| p != fr.data),
            None => false,
        };
        if stale { self.partial.remove(key); }
        let e = self.partial.entry(key.to_owned())
            .or_insert_with(|| (now_ms, fr.total, vec![None; fr.total as usize]));
        e.2[fr.idx as usize] = Some(fr.data.to_vec());
        if e.2.iter().any(Option::is_none) { self.prune(now_ms); return None; }
        let (_, _, parts) = self.partial.remove(key).unwrap();
        self.done.insert(key.to_owned(), now_ms);
        self.prune(now_ms);
        Some(parts.into_iter().flatten().flatten().collect())
    }
    /// The finished frame did not verify: let a clean copy complete.
    pub fn reject(&mut self, key: &str) { self.done.remove(key); self.partial.remove(key); }
    fn prune(&mut self, now: u64) {
        let (ttl, dn) = (self.ttl_ms, self.done_ms);
        self.partial.retain(|_, v| now.saturating_sub(v.0) <= ttl);
        self.done.retain(|_, t| now.saturating_sub(*t) < dn);
        while self.partial.len() > self.max_keys {
            let k = self.partial.iter().min_by_key(|(_, v)| v.0).map(|(k, _)| k.clone()).unwrap();
            self.partial.remove(&k);
        }
        while self.done.len() > self.max_keys {
            let k = self.done.iter().min_by_key(|(_, t)| **t).map(|(k, _)| k.clone()).unwrap();
            self.done.remove(&k);
        }
    }
}

// ── Envelope ────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// Flipper 'A': body = signed frame bytes (hex), sig = its signature.
    FlipperAnnounce,
    /// Flipper 'C' (107 B): body = the 43 signed bytes (hex).
    FlipperCommit,
    /// Flipper 'S' (144 B): body = the 80 signed bytes (hex).
    FlipperCommitSeq,
    /// JSON sensor commit (phone, Pi): body = the Commit object.
    SensorCommit,
}

/// One envelope for every transport (spec rule 3). The origin signs; relays only append
/// their account to `hops`, which is never signed and never changes the record hash.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Envelope {
    pub ver: u8,
    pub kind: Kind,
    /// Origin ed25519 public key, hex.
    pub origin: String,
    /// Chain account the origin is enrolled under (from the announce or the chain).
    #[serde(default)]
    pub owner: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prev_head: Option<String>,
    pub body: serde_json::Value,
    pub sig: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hops: Vec<String>,
}

/// An opened (parsed and verified) envelope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Record {
    pub kind: Kind,
    pub origin: [u8; 32],
    pub owner: String,
    pub commit: Option<Commit>,
    pub announce: Option<Announce>,
    pub sig: [u8; 64],
    pub hash: String,
    /// Size the record costs a relay store (signed bytes + signature).
    pub bytes: usize,
}

impl Record {
    pub fn sig_hex(&self) -> String { hex::encode(self.sig) }
    pub fn origin_hex(&self) -> String { hex::encode(self.origin) }
    pub fn is_alert(&self) -> bool { self.commit.as_ref().is_some_and(Commit::is_alert) }
}

pub fn valid_account(a: &str) -> bool {
    !a.is_empty() && a.len() <= 64 && a.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || b"@._-".contains(&c))
}

impl Envelope {
    /// Wrap a whole Flipper frame (announce or commit) as received over BLE / LoRa / USB.
    /// `origin` and `owner` come from the device's announce (or the chain); an announce
    /// supplies its own.
    pub fn from_frame(frame: &[u8], origin: Option<&[u8; 32]>, owner: &str) -> Result<Self, Error> {
        if frame.len() >= 2 && frame[0] == b'H' && frame[1] == b'2' {
            let a = Announce::parse(frame)?;
            return Ok(Envelope {
                ver: ENVELOPE_VER, kind: Kind::FlipperAnnounce, origin: hex::encode(a.pubkey),
                owner: a.owner.clone(), seq: None, prev_head: None,
                body: hex::encode(&a.signed).into(), sig: hex::encode(a.sig), hops: vec![],
            });
        }
        let c = FrameCommit::parse(frame)?;
        let origin = origin.ok_or_else(|| bad("commit frame needs the origin pubkey (from its announce)"))?;
        let sig_at = frame.len() - 64;
        Ok(Envelope {
            ver: ENVELOPE_VER,
            kind: if c.seq.is_some() { Kind::FlipperCommitSeq } else { Kind::FlipperCommit },
            origin: hex::encode(origin), owner: owner.to_owned(),
            seq: c.seq.map(u64::from), prev_head: c.prev_head.map(hex::encode),
            body: hex::encode(&frame[..sig_at]).into(), sig: hex::encode(&frame[sig_at..]), hops: vec![],
        })
    }

    /// Wrap a JSON sensor commit signed by `origin`.
    pub fn from_commit(c: &Commit, origin_hex: &str, sig_hex: &str) -> Self {
        Envelope {
            ver: ENVELOPE_VER, kind: Kind::SensorCommit, origin: origin_hex.to_owned(), owner: c.owner.clone(),
            seq: c.seq, prev_head: c.prev_head.clone(),
            body: serde_json::to_value(c).expect("commit serializes"), sig: sig_hex.to_owned(), hops: vec![],
        }
    }

    /// Parse and verify. Checks the envelope's own fields against the signed content, so a
    /// relay cannot change who a record is from or what it says without the check failing.
    pub fn open(&self) -> Result<Record, Error> {
        if self.ver != ENVELOPE_VER { return Err(Error::Version(self.ver)); }
        if self.hops.len() > MAX_HOPS { return Err(bad(format!("more than {MAX_HOPS} hops"))); }
        if let Some(h) = self.hops.iter().find(|h| !valid_account(h)) { return Err(bad(format!("bad hop '{h}'"))); }
        let origin = hex32(&self.origin, "origin")?;
        let sig = hex64(&self.sig, "sig")?;
        let body_bytes = || -> Result<Vec<u8>, Error> {
            hex::decode(self.body.as_str().ok_or_else(|| bad("body must be hex"))?).map_err(|_| bad("body is not hex"))
        };
        match self.kind {
            Kind::FlipperAnnounce => {
                let signed = body_bytes()?;
                let a = Announce::parse(&[&signed[..], &sig[..]].concat())?;
                if a.pubkey != origin { return Err(Error::Mismatch("origin is not the announced key".into())); }
                if !self.owner.is_empty() && self.owner != a.owner { return Err(Error::Mismatch("owner".into())); }
                a.verify()?;
                Ok(Record { kind: self.kind, origin, owner: a.owner.clone(), commit: None, bytes: signed.len() + 64,
                    hash: a.record_hash(), sig, announce: Some(a) })
            }
            Kind::FlipperCommit | Kind::FlipperCommitSeq => {
                let signed = body_bytes()?;
                let c = FrameCommit::parse(&[&signed[..], &sig[..]].concat())?;
                if (self.kind == Kind::FlipperCommitSeq) != c.seq.is_some() { return Err(Error::Mismatch("kind".into())); }
                if c.dev_id != origin[..8] { return Err(Error::Mismatch("device id is not the origin prefix".into())); }
                if self.seq != c.seq.map(u64::from) || self.prev_head != c.prev_head.map(hex::encode) {
                    return Err(Error::Mismatch("seq / prev_head".into()));
                }
                if !valid_account(&self.owner) { return Err(bad("owner")); }
                self.finish(c.commit(&self.owner), origin, sig, signed.len() + 64)
            }
            Kind::SensorCommit => {
                let c: Commit = serde_json::from_value(self.body.clone()).map_err(|e| bad(e.to_string()))?;
                if c.owner != self.owner { return Err(Error::Mismatch("owner".into())); }
                if self.seq != c.seq || self.prev_head != c.prev_head { return Err(Error::Mismatch("seq / prev_head".into())); }
                let n = c.message(CHAIN_ID).len() + 64;
                self.finish(c, origin, sig, n)
            }
        }
    }

    fn finish(&self, c: Commit, origin: [u8; 32], sig: [u8; 64], bytes: usize) -> Result<Record, Error> {
        if c.prev_head.as_deref().is_some_and(|p| hex32(p, "prev_head").is_err()) { return Err(bad("prev_head")); }
        let msg = c.message(CHAIN_ID);
        verify(&origin, msg.as_bytes(), &sig)?;
        Ok(Record { kind: self.kind, origin, owner: c.owner.clone(), hash: record_hash(msg.as_bytes(), &sig),
            commit: Some(c), announce: None, sig, bytes })
    }
}

// ── Receipts ────────────────────────────────────────────────────────────────

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReceiptStatus {
    /// Handed to the chain, not decided yet. Keep the copy.
    Pending,
    /// Committed on chain.
    Accepted,
    /// Decided and refused by the chain (it will never be accepted): stop carrying it.
    Rejected,
    /// The chain already has this record.
    Duplicate,
}

impl ReceiptStatus {
    /// A relay frees its copy only on a final receipt (spec rule 4).
    pub fn is_final(self) -> bool { !matches!(self, ReceiptStatus::Pending) }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Receipt {
    pub record_hash: String,
    pub status: ReceiptStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epoch: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// What `GET /api/relay/receipts?since=` returns: the chain head the node is on, the
/// receipts after `since`, and the cursor for the next call.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReceiptDigest {
    pub head_epoch: u64,
    #[serde(default)]
    pub head_hash: String,
    pub next: u64,
    pub receipts: Vec<Receipt>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    #[test]
    fn json_commit_and_frame_commit_share_one_record_hash() {
        let sk = SigningKey::from_bytes(&[7; 32]);
        let pk = sk.verifying_key().to_bytes();
        let mut f = vec![0u8; 43];
        f[..8].copy_from_slice(&pk[..8]);
        f[8] = 1; f[9] = 6; f[11..43].fill(0x44);
        let c = FrameCommit::parse(&[&f[..], &[0u8; 64][..]].concat()).unwrap().commit("josh");
        let sig = sk.sign(c.message(CHAIN_ID).as_bytes()).to_bytes();
        let frame = [&f[..], &sig[..]].concat();
        let a = Envelope::from_frame(&frame, Some(&pk), "josh").unwrap().open().unwrap();
        let b = Envelope::from_commit(&c, &hex::encode(pk), &hex::encode(sig)).open().unwrap();
        assert_eq!(a.hash, b.hash);
        assert_eq!(a.commit, b.commit);
    }

    #[test]
    fn hops_do_not_change_the_record_and_are_bounded() {
        let sk = SigningKey::from_bytes(&[9; 32]);
        let c = Commit { sensor_id: "pi-temp".into(), owner: "josh".into(), batch_hash: "ab".into(),
            reading_count: 1, sensor_type: "sampled".into(), seq: None, prev_head: None };
        let sig = sk.sign(c.message(CHAIN_ID).as_bytes()).to_bytes();
        let mut e = Envelope::from_commit(&c, &hex::encode(sk.verifying_key().to_bytes()), &hex::encode(sig));
        let h0 = e.open().unwrap().hash;
        e.hops = vec!["relay-a".into(), "relay-b".into()];
        assert_eq!(e.open().unwrap().hash, h0);
        e.hops = (0..=MAX_HOPS).map(|i| format!("r{i}")).collect();
        assert!(e.open().is_err());
        e.hops = vec!["Bad Hop".into()];
        assert!(e.open().is_err());
    }

    #[test]
    fn altered_fields_fail() {
        let sk = SigningKey::from_bytes(&[3; 32]);
        let c = Commit { sensor_id: "pi-temp".into(), owner: "josh".into(), batch_hash: "ab".into(),
            reading_count: 1, sensor_type: "sampled".into(), seq: None, prev_head: None };
        let sig = sk.sign(c.message(CHAIN_ID).as_bytes()).to_bytes();
        let e = Envelope::from_commit(&c, &hex::encode(sk.verifying_key().to_bytes()), &hex::encode(sig));
        let mut x = e.clone(); x.body["reading_count"] = 2.into(); assert!(matches!(x.open(), Err(Error::Sig(_))));
        let mut x = e.clone(); x.owner = "eve".into(); assert!(matches!(x.open(), Err(Error::Mismatch(_))));
        let mut x = e.clone(); x.origin = hex::encode(SigningKey::from_bytes(&[4; 32]).verifying_key().to_bytes());
        assert!(matches!(x.open(), Err(Error::Sig(_))));
        let mut x = e; x.ver = 2; assert!(matches!(x.open(), Err(Error::Version(2))));
    }

    #[test]
    fn message_escapes_like_serde_json_values() {
        let m = sensor_commit_message("hone", "a\"b\\c\n\u{1}é", "o", "h", 3, "t", "o");
        let v: serde_json::Value = serde_json::from_str(&m).unwrap();
        assert_eq!(v["sensor_id"], "a\"b\\c\n\u{1}é");
        assert!(m.contains("\\u0001"));
    }

    #[test]
    fn seqd_message_appends_seq_and_prev_head() {
        let c = Commit { sensor_id: "s".into(), owner: "o".into(), batch_hash: "h".into(), reading_count: 1,
            sensor_type: "event".into(), seq: Some(5), prev_head: Some("ff".into()) };
        assert!(c.message("hone").ends_with(",\"signed_by\":\"o\",\"seq\":5,\"prev_head\":\"ff\"}"));
        let c = Commit { prev_head: None, ..c };
        assert!(c.message("hone").ends_with(",\"signed_by\":\"o\",\"seq\":5}"));
    }

    #[test]
    fn assembler_restarts_on_a_different_fragment_and_expires() {
        let mut a = Assembler::new(1_000, 500, 8);
        let f0 = [b'H', b'C', 1, 0x02, 1, 2];
        let f1 = [b'H', b'C', 1, 0x12, 3];
        let g0 = [b'H', b'C', 1, 0x02, 9, 9];
        assert!(a.add("k", &parse_fragment(&f0).unwrap(), 0).is_none());
        assert!(a.add("k", &parse_fragment(&g0).unwrap(), 10).is_none()); // different frame: restart
        assert_eq!(a.add("k", &parse_fragment(&f1).unwrap(), 20).unwrap(), vec![9, 9, 3]);
        assert!(a.add("k", &parse_fragment(&f0).unwrap(), 30).is_none()); // done, repeating
        assert!(a.add("k", &parse_fragment(&f0).unwrap(), 600).is_none()); // done expired: a new frame starts
        assert!(a.add("k", &parse_fragment(&f1).unwrap(), 2_000).is_none()); // that partial expired
        assert!(parse_fragment(&[b'H', b'C', 0, 0x20, 1]).is_none());
    }
}

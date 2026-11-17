//! The bounded relay store every HONE device runs (spec rules 4 and 6).
//!
//! - Free buffer for everyone: every device keeps a small fixed buffer, sized by device class,
//!   so relaying always works. Paid capacity on top comes only from devices holding a storage
//!   role stake (the chain's storage-node machinery); the owner sets it.
//! - Alerts first: an alert never makes room by dropping another alert of a lighter origin,
//!   and it goes out first.
//! - Fair share per origin: under pressure, an origin over its share loses its own oldest
//!   records first; one chatty device cannot push everyone else out.
//! - A copy is freed only on a final receipt, or when it expires on a TTL set by its kind.
//! - Held time is logged when a copy is freed on a receipt: that log is the input to the
//!   (gated) relay storage credit, counted as record-bytes x time held.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::{Envelope, Kind, Receipt, Record};

pub const KIB: usize = 1024;
pub const MIB: usize = 1024 * 1024;

/// Device classes and their free buffer (open decision for Josh: these defaults).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeviceClass { Flipper, Phone, Pi, Pc, Node }

impl DeviceClass {
    pub fn free_buffer(self) -> usize {
        match self {
            DeviceClass::Flipper => 64 * KIB,
            DeviceClass::Phone => 4 * MIB,
            DeviceClass::Pi => 8 * MIB,
            DeviceClass::Pc => 32 * MIB,
            DeviceClass::Node => 64 * MIB,
        }
    }
    pub fn parse(s: &str) -> Option<Self> {
        Some(match s { "flipper" => Self::Flipper, "phone" => Self::Phone, "pi" => Self::Pi, "pc" => Self::Pc, "node" => Self::Node, _ => return None })
    }
}

/// TTLs by kind, seconds (open decision for Josh).
pub const TTL_ALERT_S: u64 = 24 * 3600;
pub const TTL_COMMIT_S: u64 = 72 * 3600;
pub const TTL_ANNOUNCE_S: u64 = 600;
/// Held-time log kept for credit claims.
pub const HELD_LOG_MAX: usize = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Prio { Alert, Commit, Announce }

impl Prio {
    pub fn of(r: &Record) -> Self {
        if r.kind == Kind::FlipperAnnounce { Prio::Announce } else if r.is_alert() { Prio::Alert } else { Prio::Commit }
    }
    pub fn ttl(self) -> u64 {
        match self { Prio::Alert => TTL_ALERT_S, Prio::Commit => TTL_COMMIT_S, Prio::Announce => TTL_ANNOUNCE_S }
    }
}

/// Bookkeeping a stored record costs beyond its envelope (keys, hash, origin, map slot).
pub const ITEM_OVERHEAD: usize = 320;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Item {
    /// The envelope, kept as compact JSON: a parsed envelope costs about 6x more memory.
    pub raw: Box<str>,
    pub hash: String,
    pub origin: String,
    pub prio: Prio,
    /// What the record costs this store (memory): envelope JSON + ITEM_OVERHEAD. Store sizes
    /// bound real memory, not just signed bytes.
    pub bytes: usize,
    /// The record's own size (signed bytes + signature): the paid-storage unit.
    pub rec_bytes: usize,
    pub since: u64,
    pub expires: u64,
    /// Stored beyond the free buffer, in paid capacity.
    pub paid: bool,
    #[serde(default)]
    pub tries: u32,
    #[serde(default)]
    pub last_try: u64,
}

impl Item {
    pub fn env(&self) -> Envelope { serde_json::from_str(&self.raw).expect("stored envelopes are valid JSON") }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoreConfig {
    pub free_bytes: usize,
    /// Extra capacity this device offers. Honour it only on a device with a storage role
    /// stake; otherwise pass 0.
    pub paid_bytes: usize,
}

impl StoreConfig {
    pub fn for_class(c: DeviceClass, paid_bytes: usize) -> Self { StoreConfig { free_bytes: c.free_buffer(), paid_bytes } }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Insert {
    Stored { paid: bool },
    Duplicate,
    /// No room even after fair-share eviction: hand it to a paid storage holder.
    Full,
}

/// One freed copy: what a relay held and for how long (record-bytes x time).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Held {
    pub hash: String,
    pub bytes: usize,
    pub secs: u64,
    pub paid: bool,
    pub accepted: bool,
}

#[derive(Debug, Default)]
pub struct Store {
    cfg: Option<StoreConfig>,
    items: HashMap<String, Item>,
    used: usize,
    by_origin: HashMap<String, usize>,
    held: Vec<Held>,
}

impl Store {
    pub fn new(cfg: StoreConfig) -> Self { Store { cfg: Some(cfg), ..Default::default() } }
    pub fn config(&self) -> StoreConfig { self.cfg.unwrap_or(StoreConfig { free_bytes: 0, paid_bytes: 0 }) }
    pub fn capacity(&self) -> usize { let c = self.config(); c.free_bytes.saturating_add(c.paid_bytes) }
    pub fn used(&self) -> usize { self.used }
    pub fn len(&self) -> usize { self.items.len() }
    pub fn is_empty(&self) -> bool { self.items.is_empty() }
    pub fn contains(&self, hash: &str) -> bool { self.items.contains_key(hash) }
    pub fn get(&self, hash: &str) -> Option<&Item> { self.items.get(hash) }
    pub fn origins(&self) -> usize { self.by_origin.len() }
    pub fn origin_used(&self, origin: &str) -> usize { self.by_origin.get(origin).copied().unwrap_or(0) }

    /// Fair share per origin, counting `origin` as present.
    pub fn fair_share(&self, origin: &str) -> usize {
        let n = self.by_origin.len() + usize::from(!self.by_origin.contains_key(origin));
        self.capacity() / n.max(1)
    }

    /// Store a verified record (`rec` is `env.open()`'s result; the caller verified it and
    /// checked its key is registered).
    pub fn insert(&mut self, env: &Envelope, rec: &Record, now: u64) -> Insert {
        if self.items.contains_key(&rec.hash) { return Insert::Duplicate; }
        let prio = Prio::of(rec);
        let origin = rec.origin_hex();
        let raw: Box<str> = serde_json::to_string(env).expect("envelope serializes").into();
        let cost = raw.len() + ITEM_OVERHEAD;
        if cost > self.capacity() { return Insert::Full; }
        while self.used + cost > self.capacity() {
            match self.victim(&origin, prio, cost) {
                Some(h) => { self.remove(&h); }
                None => return Insert::Full,
            }
        }
        let paid = self.used + cost > self.config().free_bytes;
        self.used += cost;
        *self.by_origin.entry(origin.clone()).or_default() += cost;
        self.items.insert(rec.hash.clone(), Item {
            raw, hash: rec.hash.clone(), origin, prio, bytes: cost, rec_bytes: rec.bytes,
            since: now, expires: now.saturating_add(prio.ttl()), paid, tries: 0, last_try: 0,
        });
        Insert::Stored { paid }
    }

    /// Who leaves to make room for a record of `prio` from `origin`:
    /// 1. a less important record (alerts first, announces last), heaviest origin, oldest;
    /// 2. same importance: a record of another origin that is over its fair share;
    /// 3. the newcomer's own oldest record of the same or lower importance, when the newcomer
    ///    is at its own share.
    /// Never another origin's record at equal importance while that origin is within its share.
    fn victim(&self, origin: &str, prio: Prio, bytes: usize) -> Option<String> {
        let share = self.fair_share(origin);
        let own_full = self.origin_used(origin) + bytes > share;
        self.items.values()
            .filter(|v| v.prio > prio
                || (v.prio == prio && v.origin != origin && self.origin_used(&v.origin) > share)
                || (v.origin == origin && v.prio >= prio && own_full))
            .max_by(|a, b| a.prio.cmp(&b.prio)
                .then(self.origin_used(&a.origin).cmp(&self.origin_used(&b.origin)))
                .then(b.since.cmp(&a.since))
                .then(b.hash.cmp(&a.hash)))
            .map(|v| v.hash.clone())
    }

    pub fn remove(&mut self, hash: &str) -> Option<Item> {
        let it = self.items.remove(hash)?;
        self.used -= it.bytes;
        if let Some(u) = self.by_origin.get_mut(&it.origin) {
            *u -= it.bytes;
            if *u == 0 { self.by_origin.remove(&it.origin); }
        }
        Some(it)
    }

    /// Up to `max` records to send now: alerts first, then oldest; a record tried less than
    /// `retry_after` seconds ago waits.
    pub fn next_batch(&self, now: u64, max: usize, retry_after: u64) -> Vec<&Item> {
        let mut v: Vec<&Item> = self.items.values()
            .filter(|i| i.prio != Prio::Announce && (i.tries == 0 || now.saturating_sub(i.last_try) >= retry_after))
            .collect();
        v.sort_by(|a, b| a.prio.cmp(&b.prio).then(a.since.cmp(&b.since)).then(a.hash.cmp(&b.hash)));
        v.truncate(max);
        v
    }

    pub fn mark_tried(&mut self, hash: &str, now: u64) {
        if let Some(i) = self.items.get_mut(hash) { i.tries = i.tries.saturating_add(1); i.last_try = now; }
    }

    /// Free a copy on a final receipt; logs how long it was held.
    pub fn apply_receipt(&mut self, r: &Receipt, now: u64) -> Option<Held> {
        if !r.status.is_final() { return None; }
        let it = self.remove(&r.record_hash)?;
        let h = Held { hash: it.hash, bytes: it.rec_bytes, secs: now.saturating_sub(it.since), paid: it.paid,
            accepted: r.status == crate::ReceiptStatus::Accepted };
        if self.held.len() >= HELD_LOG_MAX { self.held.remove(0); }
        self.held.push(h.clone());
        Some(h)
    }

    /// Take the held-time log (for credit claims).
    pub fn take_held(&mut self) -> Vec<Held> { std::mem::take(&mut self.held) }

    /// Drop expired copies; returns how many.
    pub fn expire(&mut self, now: u64) -> usize {
        let gone: Vec<String> = self.items.values().filter(|i| i.expires <= now).map(|i| i.hash.clone()).collect();
        for h in &gone { self.remove(h); }
        gone.len()
    }

    pub fn snapshot(&self) -> Vec<Item> {
        let mut v: Vec<Item> = self.items.values().cloned().collect();
        v.sort_by(|a, b| a.since.cmp(&b.since).then(a.hash.cmp(&b.hash)));
        v
    }

    /// Restore a snapshot: re-verifies every record (a snapshot file is not trusted), drops
    /// expired ones and anything over capacity.
    pub fn restore(&mut self, items: Vec<Item>, now: u64) -> usize {
        let mut n = 0;
        for it in items {
            if it.expires <= now { continue; }
            let Ok(env) = serde_json::from_str::<Envelope>(&it.raw) else { continue };
            let Ok(rec) = env.open() else { continue };
            if rec.hash != it.hash { continue; }
            if let Insert::Stored { .. } = self.insert(&env, &rec, it.since) {
                if let Some(x) = self.items.get_mut(&it.hash) { x.tries = it.tries; x.last_try = it.last_try; }
                n += 1;
            }
        }
        n
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Commit, Envelope, ReceiptStatus, CHAIN_ID};
    use ed25519_dalek::{Signer, SigningKey};

    fn env(seed: u8, n: u64, alert: bool) -> (Envelope, Record) {
        let sk = SigningKey::from_bytes(&[seed; 32]);
        let c = Commit { sensor_id: if alert { format!("dev{seed}-threat") } else { format!("dev{seed}") },
            owner: "josh".into(), batch_hash: format!("{n:064x}"), reading_count: n, sensor_type: "event".into(),
            seq: None, prev_head: None };
        let sig = sk.sign(c.message(CHAIN_ID).as_bytes()).to_bytes();
        let e = Envelope::from_commit(&c, &hex::encode(sk.verifying_key().to_bytes()), &hex::encode(sig));
        let r = e.open().unwrap();
        (e, r)
    }

    fn cost(e: &Envelope) -> usize { serde_json::to_string(e).unwrap().len() + ITEM_OVERHEAD }
    fn rec_bytes() -> usize { cost(&env(1, 0, false).0) }

    #[test]
    fn dedupes_and_frees_only_on_final_receipt() {
        let mut s = Store::new(StoreConfig { free_bytes: 100 * rec_bytes(), paid_bytes: 0 });
        let (e, r) = env(1, 1, false);
        assert_eq!(s.insert(&e, &r, 10), Insert::Stored { paid: false });
        assert_eq!(s.insert(&e, &r, 11), Insert::Duplicate);
        let mut rc = Receipt { record_hash: r.hash.clone(), status: ReceiptStatus::Pending, entry_hash: None, epoch: None, reason: None };
        assert!(s.apply_receipt(&rc, 20).is_none());
        assert!(s.contains(&r.hash));
        rc.status = ReceiptStatus::Accepted;
        let h = s.apply_receipt(&rc, 70).unwrap();
        assert_eq!((h.secs, h.bytes, h.accepted), (60, r.bytes, true));
        assert!(s.is_empty());
        assert_eq!(s.used(), 0);
    }

    #[test]
    fn fair_share_keeps_a_chatty_origin_from_pushing_others_out() {
        let b = rec_bytes();
        let mut s = Store::new(StoreConfig { free_bytes: 10 * b, paid_bytes: 0 });
        for i in 0..3 { let (e, r) = env(2, i, false); s.insert(&e, &r, i); }
        for i in 0..20 { let (e, r) = env(1, i, false); s.insert(&e, &r, 100 + i); }
        assert_eq!(s.origin_used(&env(2, 0, false).1.origin_hex()), 3 * b, "the quiet origin keeps its records");
        assert!(s.used() <= s.capacity());
        // the chatty origin kept its newest
        assert!(s.contains(&env(1, 19, false).1.hash));
        assert!(!s.contains(&env(1, 0, false).1.hash));
    }

    #[test]
    fn alerts_first_in_and_out() {
        let b = rec_bytes();
        let mut s = Store::new(StoreConfig { free_bytes: 4 * b, paid_bytes: 0 });
        for i in 0..4 { let (e, r) = env(1, i, false); s.insert(&e, &r, i); }
        let (e, r) = env(3, 9, true);
        assert!(matches!(s.insert(&e, &r, 50), Insert::Stored { .. }), "an alert makes room");
        assert_eq!(s.next_batch(60, 1, 30)[0].hash, r.hash, "and goes first");
        // a full store of alerts does not take a plain commit
        let mut s = Store::new(StoreConfig { free_bytes: 2 * b, paid_bytes: 0 });
        for i in 0..2 { let (e, r) = env(4 + i as u8, i, true); s.insert(&e, &r, i); }
        let (e, r) = env(9, 1, false);
        assert_eq!(s.insert(&e, &r, 5), Insert::Full);
    }

    #[test]
    fn paid_capacity_and_expiry() {
        let b = cost(&env(10, 0, false).0);
        let mut s = Store::new(StoreConfig { free_bytes: 2 * b, paid_bytes: 2 * b });
        let mut paid = vec![];
        for i in 0..4 { let (e, r) = env(10 + i as u8, i, false); if let Insert::Stored { paid: p } = s.insert(&e, &r, 0) { paid.push(p) } }
        assert_eq!(paid, vec![false, false, true, true]);
        assert_eq!(s.expire(TTL_COMMIT_S - 1), 0);
        assert_eq!(s.expire(TTL_COMMIT_S), 4);
    }

    #[test]
    fn snapshot_restores_and_rejects_tampering() {
        let b = rec_bytes();
        let mut s = Store::new(StoreConfig { free_bytes: 10 * b, paid_bytes: 0 });
        for i in 0..3 { let (e, r) = env(1, i, false); s.insert(&e, &r, i); }
        let mut snap = s.snapshot();
        let mut e: Envelope = serde_json::from_str(&snap[0].raw).unwrap();
        e.body["reading_count"] = 999.into();
        snap[0].raw = serde_json::to_string(&e).unwrap().into();
        let mut t = Store::new(StoreConfig { free_bytes: 10 * b, paid_bytes: 0 });
        assert_eq!(t.restore(snap, 5), 2);
    }
}

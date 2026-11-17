//! LAN relay endpoints (relay spec 2026-11-16, rules 1, 4, 6, 7).
//!
//! - `POST /api/relay/envelopes`: hone-record envelopes from LAN peers (Pi / PC relays,
//!   phones). Each is verified with hone-record, checked against the key registered on chain
//!   for its sensor, stored in a bounded relay store (free buffer + paid capacity, fair share
//!   per origin, alerts first) and handed to the chain through the same pipeline as
//!   `POST /api/sensor/commit`.
//! - `GET /api/relay/receipts?since=N`: the chain head this node is on and the receipts after
//!   cursor N. A relay frees its copy only on a final receipt.
//! - `GET /api/relay/status`: what this node offers (free buffer, paid capacity) and holds.
//! - mDNS `_hone._tcp`: LAN devices find this node before honemesh.net (HONE_MDNS=0 turns it off).
//!
//! None of this is consensus: it is a local store and the existing submit path. Relay credit
//! (relay_credit.rs) is filed only from RELAY_CREDIT_EPOCH (u64::MAX until Josh picks one).

use std::collections::{HashMap, VecDeque};
use std::net::SocketAddr;
use std::sync::OnceLock;

use axum::extract::{ConnectInfo, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::routing::{get, post};
use axum::{Json, Router};
use parking_lot::Mutex;
use serde::Deserialize;

use hone_record::store::{DeviceClass, Insert, Store, StoreConfig};
use hone_record::{Envelope, Kind, Receipt, ReceiptDigest, ReceiptStatus, Record};

use crate::api::AppState;

pub const MAX_ENVELOPES_PER_POST: usize = 64;
/// Receipts kept for `GET /api/relay/receipts`.
pub const RECEIPT_LOG: usize = 8_192;
/// A stored record not yet decided is re-handed to the chain after this long.
pub const RETRY_S: u64 = 120;
/// A handed-in record the chain has never heard of after this long is retried.
pub const PENDING_FORGET_S: u64 = 600;
const TICK_S: u64 = 15;

struct Pending { entry_hash: String, ip: String, at: u64 }

#[derive(Default)]
struct ReceiptLog { next: u64, items: VecDeque<(u64, Receipt)>, finals: HashMap<String, Receipt> }

impl ReceiptLog {
    fn push(&mut self, r: Receipt) {
        self.next += 1;
        if r.status.is_final() {
            if self.finals.len() >= RECEIPT_LOG {
                if let Some((_, old)) = self.items.iter().find(|(_, x)| x.status.is_final()) {
                    let k = old.record_hash.clone();
                    self.finals.remove(&k);
                }
            }
            self.finals.insert(r.record_hash.clone(), r.clone());
        }
        self.items.push_back((self.next, r));
        while self.items.len() > RECEIPT_LOG { self.items.pop_front(); }
    }
    fn since(&self, since: u64, max: usize) -> (Vec<Receipt>, u64) {
        let v: Vec<&(u64, Receipt)> = self.items.iter().filter(|(n, _)| *n > since).take(max).collect();
        let next = v.last().map(|(n, _)| *n).unwrap_or(since.max(self.items.front().map(|(n, _)| n - 1).unwrap_or(since)));
        (v.into_iter().map(|(_, r)| r.clone()).collect(), next)
    }
}

struct Relay {
    store: Mutex<Store>,
    receipts: Mutex<ReceiptLog>,
    pending: Mutex<HashMap<String, Pending>>,
    storage_role: bool,
}

static RELAY: OnceLock<Relay> = OnceLock::new();

fn now() -> u64 { std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) }

fn env_usize(k: &str) -> Option<usize> { std::env::var(k).ok().and_then(|v| v.trim().parse().ok()) }

/// Store size: the free buffer of this device class (HONE_RELAY_CLASS, default node; or
/// HONE_RELAY_FREE_BYTES), plus HONE_RELAY_PAID_BYTES of paid capacity only when this node's
/// account holds a storage role stake.
fn relay(s: &AppState) -> &'static Relay {
    RELAY.get_or_init(|| {
        let class = std::env::var("HONE_RELAY_CLASS").ok().and_then(|c| DeviceClass::parse(&c)).unwrap_or(DeviceClass::Node);
        let storage_role = !s.chain.store.state_scan_prefix(&format!("role_stake:storage:{}:", s.node_account)).is_empty();
        let cfg = StoreConfig {
            free_bytes: env_usize("HONE_RELAY_FREE_BYTES").unwrap_or(class.free_buffer()),
            paid_bytes: if storage_role { env_usize("HONE_RELAY_PAID_BYTES").unwrap_or(0) } else { 0 },
        };
        Relay { store: Mutex::new(Store::new(cfg)), receipts: Default::default(), pending: Default::default(), storage_role }
    })
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/api/relay/envelopes", post(post_envelopes))
        .route("/api/relay/receipts", get(get_receipts))
        .route("/api/relay/status", get(get_status))
}

fn result(hash: &str, status: &str, extra: serde_json::Value) -> serde_json::Value {
    let mut v = serde_json::json!({ "record_hash": hash, "status": status });
    if let serde_json::Value::Object(m) = extra { for (k, x) in m { v[k] = x; } }
    v
}

fn receipt_json(r: &Receipt) -> serde_json::Value { serde_json::to_value(r).unwrap_or_default() }

async fn post_envelopes(
    State(s): State<AppState>,
    headers: HeaderMap,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    Json(body): Json<serde_json::Value>,
) -> (StatusCode, Json<serde_json::Value>) {
    let list: Vec<serde_json::Value> = match body {
        serde_json::Value::Array(a) => a,
        mut o if o["envelopes"].is_array() => o["envelopes"].take().as_array().cloned().unwrap_or_default(),
        o => vec![o],
    };
    if list.len() > MAX_ENVELOPES_PER_POST {
        return (StatusCode::PAYLOAD_TOO_LARGE, Json(serde_json::json!({ "error": format!("at most {} envelopes per call", MAX_ENVELOPES_PER_POST) })));
    }
    let ip = crate::api::submitter_ip(&headers, &addr);
    let results: Vec<serde_json::Value> = list.into_iter().map(|v| take(&s, v, &ip)).collect();
    (StatusCode::OK, Json(serde_json::json!({ "results": results })))
}

/// Verify, check registration, store, hand to the chain.
fn take(s: &AppState, v: serde_json::Value, ip: &str) -> serde_json::Value {
    let env: Envelope = match serde_json::from_value(v) {
        Ok(e) => e,
        Err(e) => return serde_json::json!({ "status": "invalid", "reason": e.to_string() }),
    };
    let rec = match env.open() {
        Ok(r) => r,
        Err(e) => return serde_json::json!({ "status": "invalid", "reason": e.to_string() }),
    };
    if rec.kind == Kind::FlipperAnnounce {
        // Announces tell relays a device's key and owner; they do not go to the chain.
        return result(&rec.hash, "announce_ok", serde_json::json!({ "owner": rec.owner }));
    }
    let c = rec.commit.as_ref().expect("a commit record has a commit");
    if c.is_seqd() {
        return result(&rec.hash, "rejected", serde_json::json!({ "reason": "seq'd commits wait until the chain enforces device heads" }));
    }
    if let Err(why) = registered(s, &rec) {
        return result(&rec.hash, "unregistered", serde_json::json!({ "reason": why }));
    }
    let r = relay(s);
    if let Some(f) = r.receipts.lock().finals.get(&rec.hash) { return receipt_json(f); }
    if let Some(p) = r.pending.lock().get(&rec.hash) {
        return result(&rec.hash, "pending", serde_json::json!({ "entry_hash": p.entry_hash }));
    }
    match r.store.lock().insert(&env, &rec, now()) {
        Insert::Full => return result(&rec.hash, "full", serde_json::json!({ "reason": "relay store full: hand it to a paid storage holder" })),
        Insert::Stored { .. } | Insert::Duplicate => {}
    }
    receipt_json(&deliver(s, &env, &rec, ip))
}

/// Only records from keys registered on chain are carried (spec rule 6): the sensor's enrolled
/// device key, or, with none enrolled, the owner's posting key.
fn registered(s: &AppState, rec: &Record) -> Result<(), String> {
    let c = rec.commit.as_ref().ok_or("not a commit")?;
    let origin = rec.origin_hex();
    if let Some(v) = s.chain.store.state_get(&format!("sensor_devkey:{}", c.sensor_id))
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
    {
        if let Some(pk) = v["device_pubkey"].as_str().filter(|k| !k.is_empty()) {
            if v["owner"].as_str() != Some(c.owner.as_str()) { return Err(format!("sensor {} is enrolled to another owner", c.sensor_id)); }
            return if pk.eq_ignore_ascii_case(&origin) { Ok(()) } else { Err(format!("origin is not the device key enrolled for {}", c.sensor_id)) };
        }
    }
    let posting = s.chain.store.get_account(&c.owner).ok().flatten()
        .and_then(|a| a.get("keys").and_then(|k| k.get("posting")).and_then(|p| p.as_str()).map(str::to_owned));
    match posting {
        Some(p) if p.eq_ignore_ascii_case(&origin) => Ok(()),
        _ => Err(format!("no device key enrolled for {} and origin is not {}'s posting key", c.sensor_id, c.owner)),
    }
}

/// Hand a stored record to the chain through the /api/sensor/commit pipeline. The first hop
/// (the device that heard the origin) is the gateway, as when a phone posts a Flipper commit.
fn deliver(s: &AppState, env: &Envelope, rec: &Record, ip: &str) -> Receipt {
    let c = rec.commit.as_ref().expect("commit");
    let r = relay(s);
    r.store.lock().mark_tried(&rec.hash, now());
    let body = crate::api::SensorCommitBody {
        sensor_id: c.sensor_id.clone(), owner: c.owner.clone(), batch_hash: c.batch_hash.clone(),
        reading_count: c.reading_count, sensor_type: c.sensor_type.clone(), value: None,
        signature: rec.sig_hex(), gateway_account: env.hops.first().cloned(),
    };
    let (_, Json(v)) = crate::api::sensor_commit_inner(s, ip, body);
    let mut rc = Receipt { record_hash: rec.hash.clone(), status: ReceiptStatus::Pending, entry_hash: None, epoch: None, reason: None };
    if v["accepted"].as_bool() == Some(true) {
        rc.entry_hash = v["hash"].as_str().map(str::to_owned);
        if let Some(h) = &rc.entry_hash {
            r.pending.lock().insert(rec.hash.clone(), Pending { entry_hash: h.clone(), ip: ip.to_owned(), at: now() });
        }
        r.receipts.lock().push(rc.clone());
        return rc;
    }
    let err = v["error"].as_str().unwrap_or("rejected").to_owned();
    if transient(&err) {
        rc.reason = Some(err); // keep the copy; the tick retries it
        return rc;
    }
    rc.status = if err.contains("already committed") { ReceiptStatus::Duplicate } else { ReceiptStatus::Rejected };
    rc.reason = Some(err);
    finish(r, &rc);
    rc
}

/// Errors that say "not now", not "never".
fn transient(e: &str) -> bool {
    ["not connected to network", "rebasing", "retry", "stale", "sync"].iter().any(|k| e.contains(k))
}

fn finish(r: &Relay, rc: &Receipt) {
    r.store.lock().apply_receipt(rc, now());
    r.pending.lock().remove(&rc.record_hash);
    r.receipts.lock().push(rc.clone());
}

#[derive(Deserialize)]
struct SinceQ {
    #[serde(default)] since: u64,
    #[serde(default)] max: Option<usize>,
    /// Comma-separated record hashes: what this node knows of each (relays on one LAN ask this
    /// before uploading a backlog, so two relays never both upload the same records).
    #[serde(default)] hashes: Option<String>,
}

async fn get_receipts(State(s): State<AppState>, Query(q): Query<SinceQ>) -> Json<ReceiptDigest> {
    let r = relay(&s);
    if let Some(hs) = q.hashes.as_deref() {
        let fin = r.receipts.lock();
        let pend = r.pending.lock();
        let receipts = hs.split(',').map(str::trim).filter(|h| !h.is_empty()).take(MAX_ENVELOPES_PER_POST * 4)
            .filter_map(|h| fin.finals.get(h).cloned().or_else(|| pend.get(h).map(|p| Receipt {
                record_hash: h.to_owned(), status: ReceiptStatus::Pending, entry_hash: Some(p.entry_hash.clone()), epoch: None, reason: None })))
            .collect();
        return Json(ReceiptDigest { head_epoch: s.chain.current_epoch(), head_hash: String::new(), next: q.since, receipts });
    }
    let (receipts, next) = r.receipts.lock().since(q.since, q.max.unwrap_or(1_000).min(RECEIPT_LOG));
    let head_epoch = s.chain.current_epoch();
    let head_hash = s.chain.store.state_get(&format!("epoch_seal_hash:{}", head_epoch.saturating_sub(1)))
        .map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    Json(ReceiptDigest { head_epoch, head_hash, next, receipts })
}

async fn get_status(State(s): State<AppState>) -> Json<serde_json::Value> {
    let r = relay(&s);
    let st = r.store.lock();
    let c = st.config();
    Json(serde_json::json!({
        "free_bytes": c.free_bytes, "paid_bytes": c.paid_bytes, "storage_role": r.storage_role,
        "used_bytes": st.used(), "records": st.len(), "origins": st.origins(),
        "pending": r.pending.lock().len(),
    }))
}

/// Background: follow handed-in records to a final receipt, retry undecided ones, expire.
pub fn spawn(s: AppState, api_port: u16) {
    if std::env::var("HONE_MDNS").map(|v| v != "0").unwrap_or(true) {
        if let Err(e) = advertise(api_port, &s.node_account) { tracing::warn!("relay: mDNS _hone._tcp not advertised: {e}"); }
    }
    tokio::spawn(async move {
        let mut t = tokio::time::interval(std::time::Duration::from_secs(TICK_S));
        loop {
            t.tick().await;
            tick(&s);
        }
    });
}

fn tick(s: &AppState) {
    let r = relay(s);
    let t = now();
    // 1. Pending: committed / rejected / forgotten.
    let pend: Vec<(String, String, String, u64)> = r.pending.lock().iter()
        .map(|(h, p)| (h.clone(), p.entry_hash.clone(), p.ip.clone(), p.at)).collect();
    for (h, eh, _ip, at) in pend {
        let st = s.chain.entry_status(&eh);
        let mut rc = Receipt { record_hash: h.clone(), status: ReceiptStatus::Pending, entry_hash: Some(eh.clone()), epoch: None, reason: None };
        match st["status"].as_str() {
            Some("committed") => {
                rc.status = ReceiptStatus::Accepted;
                rc.epoch = st["epoch"].as_u64().or(Some(s.chain.current_epoch()));
                let env = r.store.lock().get(&h).map(|i| i.env());
                finish(r, &rc);
                if let Some(env) = env { file_credit(s, &env, &h); }
            }
            Some("rejected") => {
                let why = st["reason"].as_str().or(st["error"].as_str()).unwrap_or("rejected").to_owned();
                rc.status = if why.contains("already committed") { ReceiptStatus::Duplicate } else { ReceiptStatus::Rejected };
                rc.reason = Some(why);
                finish(r, &rc);
            }
            _ if t.saturating_sub(at) > PENDING_FORGET_S => { r.pending.lock().remove(&h); }
            _ => {}
        }
    }
    // 2. Retry undecided copies, alerts first.
    let due: Vec<Envelope> = {
        let st = r.store.lock();
        let p = r.pending.lock();
        st.next_batch(t, 32, RETRY_S).into_iter().filter(|i| !p.contains_key(&i.hash)).map(|i| i.env()).collect()
    };
    for env in due {
        if let Ok(rec) = env.open() { deliver(s, &env, &rec, "127.0.0.1"); }
    }
    // 3. Expire.
    r.store.lock().expire(t);
}

/// File the RELAY_CREDIT for a record this node delivered (no-op before RELAY_CREDIT_EPOCH).
fn file_credit(s: &AppState, env: &Envelope, record_hash: &str) {
    let epoch = s.chain.current_epoch();
    if epoch < crate::relay_credit::credit_epoch() { return; }
    let Some(key) = s.signing_key.as_ref().as_ref() else { return };
    let me = s.node_account.as_str();
    let mut hops: Vec<hone_types::RelayHop> = env.hops.iter().filter(|h| h.as_str() != me)
        .map(|h| hone_types::RelayHop { account: h.clone(), held_bytes: 0, held_epochs: 0 }).collect();
    hops.push(hone_types::RelayHop { account: me.to_owned(), held_bytes: 0, held_epochs: 0 });
    let start = hops.len().saturating_sub(crate::relay_credit::RELAY_MAX_HOPS);
    let hops = hops[start..].to_vec();
    let entry = hone_types::LedgerEntry::RelayCredit { record_hash: record_hash.to_owned(), hops, epoch, signed_by: me.to_owned() };
    let Ok(msg) = crate::tx::canonical_signing_message(&entry, &s.chain.chain_id) else { return };
    use ed25519_dalek::Signer;
    let sig = hex::encode(key.sign(msg.as_bytes()).to_bytes());
    if let Err(e) = crate::api::submit_entry(s, entry, Some(&sig)) { tracing::debug!("relay: credit for {record_hash} not filed: {e}"); }
}

/// Advertise this node's API on the LAN as `_hone._tcp` (spec rule 7).
fn advertise(port: u16, account: &str) -> anyhow::Result<()> {
    let host = std::fs::read_to_string("/proc/sys/kernel/hostname")
        .or_else(|_| std::fs::read_to_string("/etc/hostname"))
        .map(|h| h.trim().to_owned()).ok().filter(|h| !h.is_empty()).unwrap_or_else(|| "hone-node".into());
    let instance = if account.is_empty() { host.clone() } else { account.to_owned() };
    let props = [("chain", "hone"), ("api", "/api"), ("relay", "1"), ("ver", env!("CARGO_PKG_VERSION"))];
    let d = mdns_sd::ServiceDaemon::new()?;
    let info = mdns_sd::ServiceInfo::new("_hone._tcp.local.", &instance, &format!("{host}.local."), "", port, &props[..])?
        .enable_addr_auto();
    d.register(info)?;
    std::mem::forget(d); // lives as long as the process
    tracing::info!("relay: advertising _hone._tcp on port {port} as {instance}");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn receipt_log_cursor_and_finals() {
        let mut l = ReceiptLog::default();
        let r = |h: &str, st| Receipt { record_hash: h.into(), status: st, entry_hash: None, epoch: None, reason: None };
        l.push(r("a", ReceiptStatus::Pending));
        l.push(r("a", ReceiptStatus::Accepted));
        l.push(r("b", ReceiptStatus::Rejected));
        let (v, next) = l.since(0, 10);
        assert_eq!((v.len(), next), (3, 3));
        let (v, next) = l.since(1, 10);
        assert_eq!((v.len(), next), (2, 3));
        let (v, next) = l.since(3, 10);
        assert_eq!((v.len(), next), (0, 3));
        assert!(l.finals.contains_key("a") && l.finals.contains_key("b"));
    }

    #[test]
    fn transient_errors_keep_the_copy() {
        assert!(transient("not connected to network — entry rejected to prevent local fork"));
        assert!(transient("node is rebasing diverged state (state healer) — retry shortly"));
        assert!(!transient("device signature verification failed: x"));
    }
}

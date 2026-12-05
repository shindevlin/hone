//! hone-relay: a HONE BLE relay for Linux machines (nebra, Pi, grouchly; x86_64 and aarch64).
//!
//! Hears HONE devices over BLE (raw HCI, the same adverts the phone's HoneAnnounceScanner
//! reads), reassembles their frames, verifies every record with hone-record, keeps it in a
//! bounded store (free buffer + paid capacity, fair share per origin, alerts first) and posts it
//! to the LAN node (found over mDNS `_hone._tcp`) or honemesh.net. A copy is freed only on a
//! final receipt (relay spec rule 4).
//!
//! Relays are coverage, not redundant copies: two relays in one home may hear different
//! devices. A relay never skips a record because another relay might have it; it skips one only
//! once that record's receipt is known (the chain has it, or the LAN node reports it delivered or
//! pending). A short random delay before the first upload (HONE_RELAY_JITTER_S, default 20 s)
//! lets the node answer "already pending" when both relays did hear it.
//!
//! Single binary, no async runtime: one HCI socket, a blocking HTTP client, one mDNS thread.
//!
//! Environment:
//!   HONE_RELAY_HCI=0                 adapter index (hci0)
//!   HONE_RELAY_UPSTREAM=mdns,https://honemesh.net   tried in order; "mdns" = a LAN node
//!   HONE_RELAY_ACCOUNT=<account>     this relay's account, appended to each record's hops
//!   HONE_RELAY_CLASS=pi              free buffer by device class (flipper|phone|pi|pc|node)
//!   HONE_RELAY_FREE_BYTES / HONE_RELAY_PAID_BYTES  override the store size (paid capacity is
//!                                    used only if HONE_RELAY_ACCOUNT holds a storage role stake)
//!   HONE_RELAY_STATE=/var/lib/hone-relay/store.json   store snapshot (survives restarts)
//!   HONE_RELAY_JITTER_S=20           random delay before a record's first upload (< 30 s)
//!
//! Usage: hone-relay [run] | hone-relay replay FILE (frames or golden vectors, JSON lines)
//!        | hone-relay fill (store memory self-test) | hone-relay --version

mod hci;

use std::collections::HashMap;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use hone_record::store::{DeviceClass, Insert, Store, StoreConfig};
use hone_record::{parse_fragment, Assembler, Envelope, Kind, Receipt, ReceiptDigest, ReceiptStatus, COMPANY_ID};

const FALLBACK: &str = "https://honemesh.net";
const BATCH: usize = 32;
const RETRY_S: u64 = 60;
const ANNOUNCE_TTL_S: u64 = 3_600;
const HELD_TTL_S: u64 = 600;
const REG_TTL_S: u64 = 3_600;
/// A record the chain refused for want of its device key is retried this often.
const HELD_RETRY_S: u64 = 300;
/// Records handed to a node, followed to their entry status.
const WATCH_MAX: usize = 2_048;
const WATCH_RESEND_S: u64 = 600;
const WATCH_GIVE_UP_S: u64 = 3_600;
/// Records already delivered are not taken again when the device repeats them.
const DONE_TTL_S: u64 = 72 * 3_600;
const DONE_MAX: usize = 50_000;

enum Outcome { Delivered(String), Duplicate, Held(String), Retry(String), Rejected(String) }

struct Watch { hash: String, entry: String, target: String, env: Envelope, at: u64 }

#[derive(Default)]
struct Stats { posted: u64, accepted: u64, held: u64, rejected: u64, on_chain: u64, unreachable: u64 }

fn now() -> u64 { SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0) }
fn log(m: &str) { eprintln!("{} hone-relay: {m}", now()); }
fn env(k: &str) -> Option<String> { std::env::var(k).ok().filter(|v| !v.trim().is_empty()) }
fn env_n<T: std::str::FromStr>(k: &str) -> Option<T> { env(k).and_then(|v| v.trim().parse().ok()) }

struct Relay {
    store: Store,
    asm: Assembler,
    /// devid -> (pubkey, owner, seen)
    announces: HashMap<[u8; 8], ([u8; 32], String, u64)>,
    /// commit frames waiting for their device's announce: (frame, seen)
    held: Vec<(Vec<u8>, u64)>,
    /// sensor_id -> (registered device key or None, checked at)
    reg: HashMap<String, (Option<String>, u64)>,
    /// record hash -> not before (upload jitter)
    not_before: HashMap<String, u64>,
    account: Option<String>,
    upstreams: Vec<String>,
    mdns: Option<mdns_sd::Receiver<mdns_sd::ServiceEvent>>,
    _mdns_daemon: Option<mdns_sd::ServiceDaemon>,
    lan: Vec<(String, u64)>,
    cursor: HashMap<String, u64>,
    http: ureq::Agent,
    jitter: u64,
    state: Option<String>,
    dirty: bool,
    /// adverts with manufacturer data / HONE fragments since the last housekeeping log
    seen: (u64, u64),
    /// targets without the relay API (answered 403/404/405): sensor commit path
    legacy: std::collections::HashSet<String>,
    watch: Vec<Watch>,
    stats: Stats,
    held_logged: std::collections::HashSet<String>,
    done: HashMap<String, u64>,
    here: Option<Here>,
}

/// Where a fixed relay (no GPS) hears from: HONE_RELAY_CELL (res 7 at home), stamped on each
/// commit as `heard_at` and signed with this relay's own key (HONE_RELAY_KEY, made on first
/// run), the same shape a phone sends. Every stamp carries observed_at (when this relay heard the
/// record, not when it posts it) and the relaying device; no cell set = `no_fix: true`.
/// ponytail: a fixed relay is a home station, so its exact spot is never sent (never revealed
/// anyway); a roaming relay with GPS would need the phone's fix_enc + 24 h key reveal.
struct Here { cell: Option<String>, src: String, kind: String, key: ed25519_dalek::SigningKey }

fn load_here() -> Option<Here> {
    use std::io::{Read, Write};
    use std::os::unix::fs::OpenOptionsExt;
    let cell = env("HONE_RELAY_CELL");
    if let Some(c) = &cell {
        if c.len() != 15 || !c.chars().all(|x| x.is_ascii_hexdigit()) {
            log("HONE_RELAY_CELL is not an H3 cell: no heard_at"); return None;
        }
    }
    let path = env("HONE_RELAY_KEY").unwrap_or_else(|| "/var/lib/hone-relay/relay.key".into());
    let seed: [u8; 32] = match std::fs::read(&path) {
        Ok(b) if b.len() == 32 => b.try_into().ok()?,
        _ => {
            let mut b = [0u8; 32];
            std::fs::File::open("/dev/urandom").ok()?.read_exact(&mut b).ok()?;
            let w = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&path)
                .and_then(|mut f| f.write_all(&b));
            if let Err(e) = w { log(&format!("relay key {path}: {e}: no heard_at")); return None; }
            b
        }
    };
    let key = ed25519_dalek::SigningKey::from_bytes(&seed);
    log(&format!("heard_at: cell {}, relay key {}", cell.as_deref().unwrap_or("none (no_fix)"), hex::encode(key.verifying_key().to_bytes())));
    Some(Here { cell, src: env("HONE_RELAY_LOC_SRC").unwrap_or_else(|| "fixed".into()),
        kind: env("HONE_RELAY_KEY_KIND").unwrap_or_else(|| "relay".into()), key })
}

impl Here {
    /// Signed envelope {payload, key, pub, sig}; payload is canonical JSON (sorted keys).
    /// `heard_s`: when this relay first stored the record (unix seconds).
    fn stamp(&self, body: &serde_json::Value, gw: &str, heard_s: u64) -> serde_json::Value {
        use ed25519_dalek::Signer;
        let mut p = std::collections::BTreeMap::<&str, serde_json::Value>::new();
        p.insert("v", 2.into()); p.insert("kind", "heard_at".into());
        p.insert("sensor_id", body["sensor_id"].clone()); p.insert("batch_hash", body["batch_hash"].clone());
        if !body["seq"].is_null() { p.insert("seq", body["seq"].clone()); }
        match &self.cell {
            Some(c) => { p.insert("cell", c.clone().into()); }
            None => { p.insert("no_fix", true.into()); }
        }
        p.insert("loc_src", self.src.clone().into());
        p.insert("t", now().into()); p.insert("gw", gw.into());
        p.insert("observed_at", (heard_s * 1000).into());
        p.insert("device", serde_json::json!({ "id": hex::encode(&self.key.verifying_key().to_bytes()[..8]),
            "model": "hone-relay", "transport": "ble" }));
        let payload = serde_json::to_string(&p).unwrap_or_default();
        let sig = self.key.sign(payload.as_bytes());
        serde_json::json!({ "payload": payload, "key": self.kind,
            "pub": hex::encode(self.key.verifying_key().to_bytes()), "sig": hex::encode(sig.to_bytes()) })
    }
}

impl Relay {
    fn new(offline: bool) -> Self {
        let class = env("HONE_RELAY_CLASS").and_then(|c| DeviceClass::parse(&c)).unwrap_or(DeviceClass::Pi);
        let ups: Vec<String> = env("HONE_RELAY_UPSTREAM").unwrap_or_else(|| format!("mdns,{FALLBACK}"))
            .split(',').map(|s| s.trim().trim_end_matches('/').to_owned()).filter(|s| !s.is_empty()).collect();
        let (daemon, rx) = if !offline && ups.iter().any(|u| u == "mdns") {
            match mdns_sd::ServiceDaemon::new().and_then(|d| { let r = d.browse("_hone._tcp.local.")?; Ok((d, r)) }) {
                Ok((d, r)) => (Some(d), Some(r)),
                Err(e) => { log(&format!("mDNS browse unavailable: {e}")); (None, None) }
            }
        } else { (None, None) };
        let http = ureq::AgentBuilder::new().timeout(Duration::from_secs(10)).build();
        let mut r = Relay {
            store: Store::new(StoreConfig { free_bytes: env_n("HONE_RELAY_FREE_BYTES").unwrap_or(class.free_buffer()), paid_bytes: 0 }),
            asm: Assembler::new(10_000, 5_000, 256),
            announces: HashMap::new(), held: vec![], reg: HashMap::new(), not_before: HashMap::new(),
            account: env("HONE_RELAY_ACCOUNT").filter(|a| hone_record::valid_account(a)),
            upstreams: if offline { vec![] } else { ups },
            mdns: rx, _mdns_daemon: daemon, lan: vec![], cursor: HashMap::new(), http,
            jitter: env_n::<u64>("HONE_RELAY_JITTER_S").unwrap_or(20).min(29),
            state: if offline { None } else { Some(env("HONE_RELAY_STATE").unwrap_or_else(|| "/var/lib/hone-relay/store.json".into())) },
            dirty: false,
            seen: (0, 0),
            legacy: Default::default(), watch: vec![], stats: Stats::default(), held_logged: Default::default(), done: HashMap::new(),
            here: if offline { None } else { load_here() },
        };
        let paid: usize = env_n("HONE_RELAY_PAID_BYTES").unwrap_or(0);
        if paid > 0 && r.storage_role() {
            let c = r.store.config();
            r.store = Store::new(StoreConfig { free_bytes: c.free_bytes, paid_bytes: paid });
        } else if paid > 0 {
            log("HONE_RELAY_PAID_BYTES ignored: HONE_RELAY_ACCOUNT holds no storage role stake (free buffer only)");
        }
        r.restore();
        r
    }

    // ── Upstreams ─────────────────────────────────────────────────────────

    fn poll_mdns(&mut self) {
        let Some(rx) = &self.mdns else { return };
        while let Ok(ev) = rx.try_recv() {
            if let mdns_sd::ServiceEvent::ServiceResolved(info) = ev {
                let api = info.get_property_val_str("api").unwrap_or("/api").to_owned();
                if api != "/api" { continue; }
                for ip in info.get_addresses() {
                    if ip.is_ipv4() {
                        let u = format!("http://{}:{}", ip, info.get_port());
                        self.lan.retain(|(x, _)| *x != u);
                        self.lan.push((u, now()));
                    }
                }
            }
        }
        let t = now();
        self.lan.retain(|(_, at)| t.saturating_sub(*at) < 3_600);
    }

    /// LAN nodes first (rule 7), then the configured URLs.
    fn targets(&self) -> Vec<String> {
        let mut v = vec![];
        for u in &self.upstreams {
            if u == "mdns" { v.extend(self.lan.iter().rev().map(|(x, _)| x.clone())); } else { v.push(u.clone()); }
        }
        v
    }

    fn get_json(&self, url: &str) -> Option<serde_json::Value> {
        let r = self.http.get(url).call().ok()?;
        serde_json::from_str(&r.into_string().ok()?).ok()
    }

    fn storage_role(&self) -> bool {
        let Some(a) = &self.account else { return false };
        self.targets().iter().any(|u| self.get_json(&format!("{u}/api/node/role/stakes/{a}/storage"))
            .is_some_and(|v| v["total_hunits"].as_u64().unwrap_or(0) > 0))
    }

    /// The device key the chain has for a sensor (cached). None = unknown (offline); Some("")
    /// = no device key enrolled (the owner's posting key signs; the node checks that).
    fn registered_key(&mut self, sensor_id: &str) -> Option<String> {
        let t = now();
        if let Some((k, at)) = self.reg.get(sensor_id) { if t.saturating_sub(*at) < REG_TTL_S { return k.clone(); } }
        for u in self.targets() {
            match self.http.get(&format!("{u}/api/sensor/{sensor_id}")).call() {
                Ok(r) => {
                    let v: serde_json::Value = r.into_string().ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
                    let k = Some(v["device_pubkey"].as_str().unwrap_or("").to_owned());
                    self.reg.insert(sensor_id.to_owned(), (k.clone(), t));
                    return k;
                }
                Err(ureq::Error::Status(404, _)) => {
                    self.reg.insert(sensor_id.to_owned(), (Some(String::new()), t));
                    return Some(String::new());
                }
                Err(_) => continue,
            }
        }
        None
    }

    // ── Frames ────────────────────────────────────────────────────────────

    fn advert(&mut self, addr: [u8; 6], company: u16, mfg: &[u8]) {
        self.seen.0 += 1;
        if company != COMPANY_ID { return; }
        let Some(fr) = parse_fragment(mfg) else { return };
        self.seen.1 += 1;
        if !matches!(fr.kind, b'A' | b'C' | b'S') { return; }
        let key = format!("{}{}{}", fr.kind as char, hex::encode(addr), fr.seq);
        let ms = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0);
        if let Some(frame) = self.asm.add(&key, &fr, ms) {
            if !self.frame(&frame) { self.asm.reject(&key); }
        }
    }

    /// Returns false if the frame did not verify (so a clean copy may complete).
    fn frame(&mut self, f: &[u8]) -> bool {
        let t = now();
        if f.len() >= 2 && f[0] == b'H' && f[1] == b'2' {
            let Ok(rec) = Envelope::from_frame(f, None, "").and_then(|e| e.open()) else { return false };
            let a = rec.announce.expect("announce");
            let fresh = !self.announces.contains_key(&a.dev_id);
            self.announces.insert(a.dev_id, (a.pubkey, a.owner.clone(), t));
            if fresh { log(&format!("device {} ({}) heard", hex::encode(a.dev_id), a.owner)); }
            let held: Vec<Vec<u8>> = { let (m, k): (Vec<_>, Vec<_>) = self.held.drain(..).partition(|(x, _)| x[..8] == a.dev_id); self.held = k; m.into_iter().map(|x| x.0).collect() };
            for h in held { self.frame(&h); }
            return true;
        }
        if f.len() < 8 { return false; }
        let dev: [u8; 8] = f[..8].try_into().unwrap();
        let Some((pk, owner, _)) = self.announces.get(&dev).cloned() else {
            if self.held.len() >= 64 { self.held.remove(0); }
            self.held.push((f.to_vec(), t));
            return true;
        };
        let mut env = match Envelope::from_frame(f, Some(&pk), &owner) { Ok(e) => e, Err(_) => return false };
        if let Some(a) = &self.account { env.hops.push(a.clone()); }
        self.take(env)
    }

    /// Verify, check registration, store.
    fn take(&mut self, env: Envelope) -> bool {
        let rec = match env.open() { Ok(r) => r, Err(e) => { log(&format!("dropped: {e}")); return false } };
        let Some(c) = &rec.commit else { return true };
        if c.is_seqd() { return true; } // the chain does not take seq'd commits yet (heads gate)
        if let Some(k) = self.registered_key(&c.sensor_id) {
            if !k.is_empty() && !k.eq_ignore_ascii_case(&rec.origin_hex()) {
                log(&format!("dropped {}: not the device key enrolled on chain", c.sensor_id));
                return true;
            }
        }
        if self.done.contains_key(&rec.hash) { return true; } // delivered already; the device repeats it
        match self.store.insert(&env, &rec, now()) {
            Insert::Stored { .. } => {
                let j = if self.jitter == 0 { 0 } else { u64::from_le_bytes(hex::decode(&rec.hash[..16]).unwrap().try_into().unwrap()) % (self.jitter + 1) };
                self.not_before.insert(rec.hash.clone(), now() + j);
                self.dirty = true;
            }
            Insert::Duplicate => {}
            // Own buffer full: hand it straight to the node (a paid storage holder) instead.
            Insert::Full => { let _ = self.post(&[(rec.hash.clone(), env)]); }
        }
        true
    }

    // ── Upload and receipts ───────────────────────────────────────────────

    fn apply(&mut self, r: &Receipt) {
        if r.status.is_final() {
            if self.done.len() >= DONE_MAX { let t = now(); self.done.retain(|_, at| t.saturating_sub(*at) < DONE_TTL_S / 4); }
            self.done.insert(r.record_hash.clone(), now());
        }
        if r.status.is_final() && self.store.apply_receipt(r, now()).is_some() {
            self.not_before.remove(&r.record_hash);
            self.dirty = true;
        }
    }

    /// What a node's answer to a record means for this relay.
    fn classify(v: &serde_json::Value) -> Outcome {
        let err = v["error"].as_str().or(v["reason"].as_str()).unwrap_or("");
        // /api/sensor/commit: {hash, accepted: true, status: "pending"}
        if v["accepted"].as_bool() == Some(true) {
            return Outcome::Delivered(v["hash"].as_str().unwrap_or("").to_owned());
        }
        match v["status"].as_str() {
            Some("accepted") | Some("pending") if v["entry_hash"].is_string() => return Outcome::Delivered(v["entry_hash"].as_str().unwrap().to_owned()),
            Some("accepted") => return Outcome::Delivered(String::new()),
            Some("duplicate") => return Outcome::Duplicate,
            Some("unregistered") => return Outcome::Held(err.to_owned()),
            Some("full") | Some("queued") | Some("pending") => return Outcome::Retry(err.to_owned()),
            _ => {}
        }
        if err.contains("already committed") { return Outcome::Duplicate; }
        // This relay verified the origin's signature before storing, so a key / signature
        // refusal means the chain does not have the device key yet (sensor not registered or
        // not enrolled): hold it and retry when the key appears, never drop it.
        if ["enrolled device key", "neither a posting key", "signature", "not registered", "is enrolled to"].iter().any(|k| err.contains(k)) {
            return Outcome::Held(err.to_owned());
        }
        if ["not connected", "rebasing", "retry", "stale", "sync", "different network"].iter().any(|k| err.contains(k)) || err.is_empty() {
            return Outcome::Retry(err.to_owned());
        }
        Outcome::Rejected(err.to_owned())
    }

    /// POST one record to `/api/sensor/commit` (nodes without relay endpoints, and
    /// honemesh.net's proxy, which only passes the public API). None = target unreachable.
    fn post_commit(&self, u: &str, e: &Envelope) -> Option<serde_json::Value> {
        let rec = e.open().ok()?;
        let c = rec.commit.as_ref()?;
        let mut v = c.post_body(&rec.sig_hex(), e.hops.first().map(String::as_str));
        if let (Some(h), Some(a)) = (&self.here, &self.account) { 
            let heard = self.store.get(&rec.hash).map_or_else(now, |i| i.since);
            v["heard_at"] = h.stamp(&v, a, heard);
        }
        let b = v.to_string();
        match self.http.post(&format!("{u}/api/sensor/commit")).set("content-type", "application/json").send_string(&b) {
            Ok(r) => r.into_string().ok().and_then(|s| serde_json::from_str(&s).ok()),
            Err(ureq::Error::Status(code, _)) if code == 429 || code >= 500 => {
                Some(serde_json::json!({ "accepted": false, "error": format!("retry later: HTTP {code}") }))
            }
            Err(ureq::Error::Status(code, r)) => {
                let v: Option<serde_json::Value> = r.into_string().ok().and_then(|s| serde_json::from_str(&s).ok());
                Some(v.unwrap_or_else(|| serde_json::json!({ "accepted": false, "error": format!("HTTP {code}") })))
            }
            Err(_) => None,
        }
    }

    /// Send records to the first target that answers. Returns (target, per-record answers).
    fn post(&mut self, envs: &[(String, Envelope)]) -> Option<(String, Vec<(String, serde_json::Value)>)> {
        if envs.is_empty() { return None; }
        for u in self.targets() {
            if !self.legacy.contains(&u) {
                let body = serde_json::to_string(&envs.iter().map(|(_, e)| e).collect::<Vec<_>>()).ok()?;
                match self.http.post(&format!("{u}/api/relay/envelopes")).set("content-type", "application/json").send_string(&body) {
                    Ok(r) => {
                        let v: serde_json::Value = r.into_string().ok().and_then(|s| serde_json::from_str(&s).ok()).unwrap_or_default();
                        if let Some(rs) = v["results"].as_array() {
                            let out = rs.iter().filter_map(|x| x["record_hash"].as_str().map(|h| (h.to_owned(), x.clone()))).collect();
                            return Some((u, out));
                        }
                        self.legacy.insert(u.clone()); // answered, but not the relay API
                    }
                    // No relay endpoints here (404 / 405 / 501), or a proxy that only passes the
                    // public API (403): the existing sensor commit path.
                    Err(ureq::Error::Status(403 | 404 | 405 | 501, _)) => { self.legacy.insert(u.clone()); }
                    Err(_) => continue,
                }
            }
            let mut out = vec![];
            for (h, e) in envs {
                match self.post_commit(&u, e) {
                    Some(v) => out.push((h.clone(), v)),
                    None => break, // unreachable now: the rest wait for the next round
                }
            }
            if !out.is_empty() { return Some((u, out)); }
        }
        None
    }

    fn flush(&mut self) {
        let t = now();
        let batch: Vec<(String, Envelope)> = self.store.next_batch(t, BATCH * 4, RETRY_S).into_iter()
            .filter(|i| self.not_before.get(&i.hash).is_none_or(|nb| t >= *nb))
            .take(BATCH).map(|i| (i.hash.clone(), i.env())).collect();
        if batch.is_empty() { return; }
        // What the LAN node already knows: final receipts free the copy, pending ones wait.
        // Nothing is skipped on a guess that another relay heard it.
        let hs: Vec<&str> = batch.iter().map(|(h, _)| h.as_str()).collect();
        let mut known: HashMap<String, Receipt> = HashMap::new();
        for u in self.targets() {
            if self.legacy.contains(&u) { continue; }
            if let Some(d) = self.get_json(&format!("{u}/api/relay/receipts?hashes={}", hs.join(",")))
                .and_then(|v| serde_json::from_value::<ReceiptDigest>(v).ok())
            {
                for r in d.receipts { known.insert(r.record_hash.clone(), r); }
                break;
            }
        }
        let mut send = vec![];
        for (h, e) in batch {
            match known.get(&h) {
                Some(r) if r.status.is_final() => self.apply(&r.clone()),
                Some(_) => self.store.mark_tried(&h, t),
                None => send.push((h, e)),
            }
        }
        for (h, _) in &send { self.store.mark_tried(h, t); }
        let Some((target, results)) = self.post(&send) else {
            if !send.is_empty() { self.stats.unreachable += 1; }
            return;
        };
        let envs: HashMap<String, Envelope> = send.into_iter().collect();
        for (h, v) in results {
            self.stats.posted += 1;
            let sensor = envs.get(&h).and_then(|e| e.open().ok()).and_then(|r| r.commit.map(|c| c.sensor_id)).unwrap_or_default();
            match Self::classify(&v) {
                Outcome::Delivered(eh) => {
                    self.stats.accepted += 1;
                    log(&format!("accepted {sensor} record {} entry {} via {target}", &h[..12], if eh.is_empty() { "?" } else { &eh }));
                    if let Some(e) = envs.get(&h) {
                        if !eh.is_empty() {
                            if self.watch.len() >= WATCH_MAX { self.watch.remove(0); }
                            self.watch.push(Watch { hash: h.clone(), entry: eh, target: target.clone(), env: e.clone(), at: t });
                        }
                    }
                    self.apply(&Receipt { record_hash: h, status: ReceiptStatus::Accepted, entry_hash: None, epoch: None, reason: None });
                }
                Outcome::Duplicate => {
                    self.apply(&Receipt { record_hash: h, status: ReceiptStatus::Duplicate, entry_hash: None, epoch: None, reason: None });
                }
                Outcome::Held(why) => {
                    self.stats.held += 1;
                    if self.held_logged.insert(sensor.clone()) { log(&format!("holding {sensor}: {why} (retrying every {HELD_RETRY_S} s until its key is on chain)")); }
                    self.reg.remove(&sensor);
                    self.not_before.insert(h, t + HELD_RETRY_S);
                }
                Outcome::Retry(why) => { if !why.is_empty() { log(&format!("retry {}: {why}", &h[..12])); } }
                Outcome::Rejected(why) => {
                    self.stats.rejected += 1;
                    log(&format!("rejected {sensor} record {}: {why}", &h[..12]));
                    self.apply(&Receipt { record_hash: h, status: ReceiptStatus::Rejected, entry_hash: None, epoch: None, reason: Some(why) });
                }
            }
        }
    }

    /// Receipts: the relay API's digest where a node has one, and the entry status of every
    /// record handed to a node, so an accepted-then-dropped entry is sent again.
    fn receipts(&mut self) {
        for u in self.targets() {
            if self.legacy.contains(&u) { continue; }
            let since = self.cursor.get(&u).copied().unwrap_or(0);
            let Some(d) = self.get_json(&format!("{u}/api/relay/receipts?since={since}"))
                .and_then(|v| serde_json::from_value::<ReceiptDigest>(v).ok()) else { continue };
            for r in &d.receipts { self.apply(r); }
            self.cursor.insert(u, d.next);
        }
        let t = now();
        let mut keep = vec![];
        let watch = std::mem::take(&mut self.watch);
        for (i, w) in watch.into_iter().enumerate() {
            if i >= 64 || t.saturating_sub(w.at) < 20 { keep.push(w); continue; }
            let st = self.get_json(&format!("{}/api/entry/{}/status", w.target, w.entry));
            match st.as_ref().and_then(|v| v["status"].as_str()) {
                Some("committed") => {
                    self.stats.on_chain += 1;
                    log(&format!("on chain: record {} entry {}", &w.hash[..12], w.entry));
                }
                Some("rejected") => {
                    let why = st.as_ref().and_then(|v| v["reason"].as_str().or(v["error"].as_str())).unwrap_or("").to_owned();
                    if why.contains("already committed") { continue; }
                    log(&format!("chain rejected record {} entry {}: {why}", &w.hash[..12], w.entry));
                    if matches!(Self::classify(&serde_json::json!({ "accepted": false, "error": why })), Outcome::Held(_) | Outcome::Retry(_)) {
                        self.requeue(&w.env, t + HELD_RETRY_S);
                    }
                }
                // Never decided (dropped from the pool, or the node restarted): send it again.
                Some("unknown") if t.saturating_sub(w.at) > WATCH_RESEND_S => {
                    log(&format!("entry {} unknown after {} s: re-sending record {}", w.entry, t - w.at, &w.hash[..12]));
                    self.requeue(&w.env, t);
                }
                _ if t.saturating_sub(w.at) > WATCH_GIVE_UP_S => { self.requeue(&w.env, t); }
                _ => keep.push(w),
            }
        }
        self.watch = keep;
    }

    fn requeue(&mut self, env: &Envelope, not_before: u64) {
        if let Ok(rec) = env.open() {
            if let Insert::Stored { .. } = self.store.insert(env, &rec, now()) {
                self.not_before.insert(rec.hash, not_before);
                self.dirty = true;
            }
        }
    }

    fn housekeeping(&mut self) {
        let t = now();
        if self.store.expire(t) > 0 { self.dirty = true; }
        self.announces.retain(|_, v| t.saturating_sub(v.2) < ANNOUNCE_TTL_S);
        self.held.retain(|(_, at)| t.saturating_sub(*at) < HELD_TTL_S);
        self.reg.retain(|_, v| t.saturating_sub(v.1) < REG_TTL_S);
        let live: std::collections::HashSet<String> = self.store.snapshot().into_iter().map(|i| i.hash).collect();
        self.not_before.retain(|h, _| live.contains(h));
        let s = &self.stats;
        log(&format!("heard {} adverts ({} HONE fragments); store {} records, {} B; {} devices; last min: {} posted, {} accepted, {} on chain, {} held, {} rejected{}; {} awaiting chain",
            self.seen.0, self.seen.1, self.store.len(), self.store.used(), self.announces.len(),
            s.posted, s.accepted, s.on_chain, s.held, s.rejected, if s.unreachable > 0 { format!(", upstream unreachable {}x", s.unreachable) } else { String::new() }, self.watch.len()));
        self.stats = Stats::default();
        self.done.retain(|_, at| t.saturating_sub(*at) < DONE_TTL_S);
        self.seen = (0, 0);
        self.save();
    }

    fn save(&mut self) {
        let Some(p) = self.state.clone() else { return };
        if !self.dirty { return; }
        if let Some(d) = std::path::Path::new(&p).parent() { let _ = std::fs::create_dir_all(d); }
        let tmp = format!("{p}.tmp");
        if serde_json::to_vec(&self.store.snapshot()).ok().and_then(|b| std::fs::write(&tmp, b).ok()).is_some()
            && std::fs::rename(&tmp, &p).is_ok() { self.dirty = false; }
    }

    fn restore(&mut self) {
        let Some(p) = &self.state else { return };
        let Some(items) = std::fs::read(p).ok().and_then(|b| serde_json::from_slice(&b).ok()) else { return };
        let n = self.store.restore(items, now());
        if n > 0 { log(&format!("restored {n} records from {p}")); }
    }
}

fn rss_kib() -> u64 {
    std::fs::read_to_string("/proc/self/status").ok().and_then(|s| s.lines().find(|l| l.starts_with("VmRSS:"))
        .and_then(|l| l.split_whitespace().nth(1)).and_then(|v| v.parse().ok())).unwrap_or(0)
}

static STOP: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
extern "C" fn on_signal(_: libc::c_int) { STOP.store(true, std::sync::atomic::Ordering::Relaxed); }

fn run() -> ! {
    unsafe {
        libc::signal(libc::SIGTERM, on_signal as *const () as libc::sighandler_t);
        libc::signal(libc::SIGINT, on_signal as *const () as libc::sighandler_t);
    }
    let dev: u16 = env_n("HONE_RELAY_HCI").unwrap_or(0);
    let mut r = Relay::new(false);
    let c = r.store.config();
    log(&format!("hci{dev}, store {} B free + {} B paid, upstreams {:?}, account {}", c.free_bytes, c.paid_bytes, r.upstreams,
        r.account.as_deref().unwrap_or("(none)")));
    let mut hci = None;
    let (mut t_flush, mut t_rcpt, mut t_house) = (Instant::now(), Instant::now(), Instant::now());
    loop {
        if hci.is_none() {
            match hci::Hci::open(dev) {
                Ok(h) => {
                    match h.start_scan() { Ok(d) => log(&format!("hci{dev}: {d}")), Err(e) => log(&format!("scan enable: {e} (listening anyway)")) }
                    hci = Some(h);
                }
                Err(e) => { log(&format!("hci{dev}: {e}; retrying in 10 s")); std::thread::sleep(Duration::from_secs(10)); }
            }
        }
        if let Some(h) = &hci {
            let mut ads: Vec<([u8; 6], u16, Vec<u8>)> = vec![];
            match h.read(&mut |a, c, m| ads.push((a, c, m.to_vec()))) {
                Ok(_) => for (a, c, m) in ads { r.advert(a, c, &m); },
                Err(e) => { log(&format!("hci read: {e}; reopening")); hci = None; }
            }
        }
        if STOP.load(std::sync::atomic::Ordering::Relaxed) {
            if let Some(h) = &hci { h.stop_scan(); }
            r.dirty = true;
            r.save();
            log("stopped");
            std::process::exit(0);
        }
        r.poll_mdns();
        if t_flush.elapsed() >= Duration::from_secs(5) { r.flush(); t_flush = Instant::now(); }
        if t_rcpt.elapsed() >= Duration::from_secs(15) { r.receipts(); t_rcpt = Instant::now(); }
        if t_house.elapsed() >= Duration::from_secs(60) { r.housekeeping(); t_house = Instant::now(); }
    }
}

/// Feed frames from a file (golden vectors or {"frame_hex"} lines) through the pipeline,
/// offline unless HONE_RELAY_UPSTREAM is set. Prints what was stored.
fn replay(path: &str) -> i32 {
    let offline = env("HONE_RELAY_UPSTREAM").is_none();
    let mut r = Relay::new(offline);
    let s = match std::fs::read_to_string(path) { Ok(s) => s, Err(e) => { eprintln!("{path}: {e}"); return 2 } };
    let (mut ok, mut bad) = (0, 0);
    for l in s.lines().filter(|l| !l.trim().is_empty()) {
        let Ok(v) = serde_json::from_str::<serde_json::Value>(l) else { continue };
        let Some(f) = v["frame_hex"].as_str().and_then(|h| hex::decode(h).ok()) else { continue };
        if let (Some(pk), Some(o)) = (v["pubkey_hex"].as_str(), v["owner"].as_str()) {
            // a vector names its key: as if the device's announce had been heard
            if let Ok(pk) = hex::decode(pk).map(|b| <[u8; 32]>::try_from(b).unwrap_or([0; 32])) {
                r.announces.entry(pk[..8].try_into().unwrap()).or_insert((pk, o.to_owned(), now()));
            }
        }
        let before = r.store.len();
        let verified = r.frame(&f);
        let stored = r.store.len() > before;
        if verified { ok += 1 } else { bad += 1 }
        println!("{:5} {:6} {}", if verified { "ok" } else { "BAD" }, if stored { "stored" } else { "" }, v["name"].as_str().unwrap_or(""));
    }
    println!("replay: {ok} verified, {bad} failed, {} stored ({} B)", r.store.len(), r.store.used());
    if !offline { r.flush(); r.receipts(); println!("after upload: {} left", r.store.len()); }
    0
}

/// Fill the store with signed test records and report memory: the nebra RAM estimate.
fn fill() -> i32 {
    use ed25519_dalek::{Signer, SigningKey};
    let class = env("HONE_RELAY_CLASS").and_then(|c| DeviceClass::parse(&c)).unwrap_or(DeviceClass::Pi);
    let cap: usize = env_n("HONE_RELAY_FREE_BYTES").unwrap_or(class.free_buffer());
    let mut s = Store::new(StoreConfig { free_bytes: cap, paid_bytes: 0 });
    let rss0 = rss_kib();
    let mut i: u64 = 0;
    loop {
        let sk = SigningKey::from_bytes(&[(i % 50) as u8 + 1; 32]);
        let pk = sk.verifying_key().to_bytes();
        let mut f = vec![0u8; 43];
        f[..8].copy_from_slice(&pk[..8]);
        f[8] = (i % 6) as u8; f[9] = 1; f[11..19].copy_from_slice(&i.to_le_bytes());
        let c = hone_record::FrameCommit::parse(&[&f[..], &[0u8; 64][..]].concat()).unwrap().commit("josh");
        let sig = sk.sign(c.message(hone_record::CHAIN_ID).as_bytes()).to_bytes();
        let frame = [&f[..], &sig[..]].concat();
        let mut e = Envelope::from_frame(&frame, Some(&pk), "josh").unwrap();
        e.hops.push("relay".into());
        let rec = e.open().unwrap();
        if s.used() + 1_024 > s.capacity() { break; }
        s.insert(&e, &rec, i);
        i += 1;
    }
    let snap = serde_json::to_vec(&s.snapshot()).map(|v| v.len()).unwrap_or(0);
    println!("fill: {} records, {} B of record bytes, RSS {} KiB -> {} KiB, snapshot {} B", s.len(), s.used(), rss0, rss_kib(), snap);
    let _ = Kind::FlipperCommit;
    0
}

fn main() {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        None | Some("run") => run(),
        Some("replay") if args.len() > 2 => std::process::exit(replay(&args[2])),
        Some("fill") => std::process::exit(fill()),
        Some("--version") => println!("hone-relay {}", env!("CARGO_PKG_VERSION")),
        _ => { eprintln!("usage: hone-relay [run] | replay FILE | fill | --version"); std::process::exit(2) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stamp_carries_heard_time_device_and_no_fix() {
        let h = Here { cell: None, src: "fixed".into(), kind: "relay".into(), key: ed25519_dalek::SigningKey::from_bytes(&[3; 32]) };
        let st = h.stamp(&serde_json::json!({"sensor_id": "s", "batch_hash": "b"}), "gw", 1_700_000_000);
        let p: serde_json::Value = serde_json::from_str(st["payload"].as_str().unwrap()).unwrap();
        assert_eq!(p["observed_at"], 1_700_000_000_000u64);
        assert_eq!(p["no_fix"], true);
        assert!(p["cell"].is_null());
        assert_eq!(p["device"]["model"], "hone-relay");
        assert_eq!(p["device"]["id"].as_str().unwrap().len(), 16);
    }

    fn c(v: serde_json::Value) -> &'static str {
        match Relay::classify(&v) { Outcome::Delivered(_) => "delivered", Outcome::Duplicate => "duplicate", Outcome::Held(_) => "held", Outcome::Retry(_) => "retry", Outcome::Rejected(_) => "rejected" }
    }

    #[test]
    fn node_answers_map_to_what_the_relay_does() {
        // /api/sensor/commit answers (the live nodes)
        assert_eq!(c(serde_json::json!({ "hash": "ab", "accepted": true, "status": "pending" })), "delivered");
        assert_eq!(c(serde_json::json!({ "accepted": false, "error": "sensor 'flipper-97be02c833a107d7-blecrowd': owner 'josh' has neither a posting key nor an enrolled device key — a signed commit is required" })), "held");
        assert_eq!(c(serde_json::json!({ "accepted": false, "error": "signature verification failed: x" })), "held");
        assert_eq!(c(serde_json::json!({ "accepted": false, "error": "batch ab of sensor 's' already committed" })), "duplicate");
        assert_eq!(c(serde_json::json!({ "accepted": false, "error": "not connected to network — entry rejected to prevent local fork" })), "retry");
        assert_eq!(c(serde_json::json!({ "accepted": false, "error": "retry later: HTTP 429" })), "retry");
        assert_eq!(c(serde_json::json!({ "accepted": false, "error": "reading_count 99999 exceeds maximum 10000 per epoch" })), "rejected");
        // /api/relay/envelopes answers (nodes with the relay API)
        assert_eq!(c(serde_json::json!({ "record_hash": "h", "status": "pending", "entry_hash": "e" })), "delivered");
        assert_eq!(c(serde_json::json!({ "record_hash": "h", "status": "unregistered", "reason": "no device key" })), "held");
        assert_eq!(c(serde_json::json!({ "record_hash": "h", "status": "full" })), "retry");
        assert_eq!(c(serde_json::json!({ "record_hash": "h", "status": "duplicate" })), "duplicate");
    }
}
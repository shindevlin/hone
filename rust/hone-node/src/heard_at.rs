//! `heard_at`: where a relaying device heard a sensor record (Josh 2026-11-22: "the phones gps
//! should be the location, that's why we tie them together"). The relaying phone (or a fixed
//! relay) signs {sensor_id, batch_hash, seq?, cell, loc_src, t, gw}; the device's own signature
//! is untouched. Verified against `gw`'s posting key or a seat registered to `gw`, then kept in
//! node-local meta keyed by entry hash (not consensus state: no fork risk). A bad or missing
//! stamp never rejects the commit. On-entry location stays behind SENSOR_LOC_EPOCH (later).
//!
//! Observation (Josh 2026-12-05): a stamp also carries the signed `observed_at` (ms, when the reading
//! was taken), the relaying `device` {id, model, transport} and either a fix or `no_fix`. The exact fix
//! rides as `fix_enc` (AES-256-GCM, iv||ct, base64) under a per-reading key; the phone posts that key to
//! /api/sensor/heard/reveal 24 h after observed_at (`reveal_after`), never for its home zone
//! (`reveal_after` null). Until then only the coarse cell is readable.
use crate::chain::Chain;
use serde_json::{json, Value};

const MAX_RES: u32 = 9;
/// A reading posted more than this after it was taken is shown as delayed.
pub const DELAY_MS: u64 = 5 * 60 * 1000;

fn now_ms() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// HONE_REQUIRE_OBSERVED=1: the API refuses a sensor commit whose stamp lacks observed_at or device.
/// Default off until every client sends them.
pub fn gate_on() -> bool {
    std::env::var("HONE_REQUIRE_OBSERVED").is_ok_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

/// Structural check used by the gate: the stamp's signed payload names when and through what.
pub fn observed_ok(stamp: Option<&Value>) -> Result<(), String> {
    let p: Value = stamp.and_then(|s| s["payload"].as_str()).and_then(|p| serde_json::from_str(p).ok())
        .ok_or("no heard_at stamp")?;
    if p["observed_at"].as_u64().unwrap_or(0) == 0 { return Err("no observed_at".into()); }
    let d = &p["device"];
    if ["id", "model", "transport"].iter().any(|k| d[*k].as_str().unwrap_or("").is_empty()) {
        return Err("no relaying device".into());
    }
    if p["no_fix"] != true && p["cell"].as_str().is_none() { return Err("no fix and no no_fix".into()); }
    Ok(())
}

pub fn key_id(key: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    hex::encode(Sha256::digest(key))[..32].to_string()
}

fn decrypt(key: &[u8], enc: &str) -> Option<Value> {
    use aes_gcm::{aead::Aead, Aes256Gcm, KeyInit, Nonce};
    use base64::Engine;
    let b = base64::engine::general_purpose::STANDARD.decode(enc).ok()?;
    if b.len() < 13 { return None; }
    let pt = Aes256Gcm::new_from_slice(key).ok()?.decrypt(Nonce::from_slice(&b[..12]), &b[12..]).ok()?;
    serde_json::from_slice(&pt).ok()
}

fn h3_res(cell: &str) -> Option<u32> {
    // H3 index: 15 hex chars; resolution is bits 52..55.
    if cell.len() != 15 || !cell.chars().all(|c| c.is_ascii_hexdigit()) { return None; }
    let v = u64::from_str_radix(cell, 16).ok()?;
    if (v >> 59) & 0xF != 1 { return None; } // mode 1 = cell
    Some(((v >> 52) & 0xF) as u32)
}

fn key_ok(chain: &Chain, sensor_id: &str, gw: &str, kind: &str, pk: &str) -> bool {
    match kind {
        "posting" => chain.store.get_account(gw).ok().flatten()
            .and_then(|a| a["keys"]["posting"].as_str().map(|k| k.eq_ignore_ascii_case(pk))).unwrap_or(false),
        "seat" | "relay" => chain.store.state_get(&format!("sensor_seat_by:{gw}:{pk}")).is_some()
            || crate::sensor_seat::seat_for_pubkey(chain, pk).is_some_and(|seat|
                crate::sensor_seat::get(chain, &seat).is_some_and(|r|
                    ["owner", "account", "seat_account"].iter().any(|f| r[*f].as_str() == Some(gw)))),
        // A bridge that holds the sensor's enrolled device key (nebra's mesh bridge) stamps for its owner.
        "device" => chain.store.state_get(&format!("sensor_devkey:{sensor_id}"))
            .and_then(|b| serde_json::from_slice::<Value>(&b).ok())
            .is_some_and(|d| d["device_pubkey"].as_str().is_some_and(|k| !k.is_empty() && k.eq_ignore_ascii_case(pk))
                && d["owner"].as_str() == Some(gw)),
        // A phone with no account (app AnonRelayKey): its name is its key, nothing more is claimed.
        "anon" => gw == anon_gw(pk),
        _ => false,
    }
}

fn anon_gw(pk: &str) -> String { format!("anon-{}", pk.get(..16).unwrap_or(pk).to_ascii_lowercase()) }

/// Check a stamp against the commit it rides on. Ok(record to store) or Err(why it was ignored).
pub fn check(chain: &Chain, stamp: &Value, sensor_id: &str, batch_hash: &str, seq: Option<u64>,
             gateway: Option<&str>) -> Result<Value, String> {
    let payload = stamp["payload"].as_str().ok_or("no payload")?;
    let (kind, pk, sig) = (stamp["key"].as_str().unwrap_or(""), stamp["pub"].as_str().unwrap_or(""),
                           stamp["sig"].as_str().unwrap_or(""));
    if !crate::sensor_seat::verify_sig(pk, payload, sig) { return Err("bad signature".into()); }
    let p: Value = serde_json::from_str(payload).map_err(|_| "payload is not JSON")?;
    if p["kind"] != "heard_at" { return Err("not heard_at".into()); }
    if p["sensor_id"].as_str() != Some(sensor_id) || p["batch_hash"].as_str() != Some(batch_hash) {
        return Err("stamp is for another record".into());
    }
    if let (Some(a), Some(b)) = (seq, p["seq"].as_u64()) { if a != b { return Err("seq differs".into()); } }
    let anon = (kind == "anon").then(|| anon_gw(pk));
    let gw = p["gw"].as_str().or(anon.as_deref()).ok_or("no gw")?;
    if let Some(g) = gateway { if g != gw { return Err("gw is not the gateway".into()); } }
    if !key_ok(chain, sensor_id, gw, kind, pk) { return Err(format!("{kind} key is not {gw}'s")); }
    let no_fix = p["no_fix"] == true;
    let (cell, res) = match p["cell"].as_str() {
        Some(c) => {
            let r = h3_res(c).ok_or("not an H3 cell")?;
            if r > MAX_RES { return Err("cell finer than res 9".into()); }
            (json!(c), json!(r))
        }
        None if no_fix => (Value::Null, Value::Null),
        None => return Err("no cell".into()),
    };
    let posted = now_ms();
    let observed = p["observed_at"].as_u64();
    Ok(json!({
        "batch_hash": batch_hash,
        "cell": cell, "res": res, "loc_src": p["loc_src"], "t": p["t"], "gw": gw, "key": kind,
        "acc_m": p["acc_m"], "rssi": p["rssi"],
        "observed_at": observed, "posted_at": posted,
        "delayed": observed.is_some_and(|o| posted.saturating_sub(o) > DELAY_MS),
        "device": p["device"], "no_fix": no_fix, "last_fix_age_s": p["last_fix_age_s"],
        "fix_enc": p["fix_enc"], "fix_key_id": p["fix_key_id"], "reveal_after": p["reveal_after"],
        // Clocks (Josh 2026-12-05): the device's own time, when the relayer received it, the device's
        // clock offset/drift as the relayer measures it, and the relayer's own time source.
        "device_time": p["device_time"], "received_at": p["received_at"],
        "clock": p["clock"], "phone_time": p["phone_time"],
    }))
}

/// When a record was taken: observed_at, else the old `t` (seconds or ms), else 0.
fn when(r: &Value) -> u64 {
    r["observed_at"].as_u64().or_else(|| r["t"].as_u64().map(|t| if t < 100_000_000_000 { t * 1000 } else { t })).unwrap_or(0)
}

/// Keep one relayer's stamp. `entry_hash` is the entry it rode on; None for a duplicate of a batch the
/// chain already has (a second relayer heard the same signed reading): the stamp is kept by sensor + batch
/// only, the entry is not applied again. Side records only, nothing on chain changes.
pub fn store(chain: &Chain, entry_hash: Option<&str>, sensor_id: &str, rec: &Value) {
    let gw = rec["gw"].as_str().unwrap_or("");
    let bh = rec["batch_hash"].as_str().unwrap_or("");
    let mut r = rec.clone();
    if let Some(h) = entry_hash { r["entry"] = h.into(); }
    r["sensor_id"] = sensor_id.into();
    let b = serde_json::to_vec(&r).unwrap_or_default();
    let at = match entry_hash {
        Some(h) => format!("heard_at:{h}:{gw}"),
        None => format!("heard_batch:{sensor_id}:{bh}:{gw}"),
    };
    let _ = chain.store.set_meta(&at, &b);
    if entry_hash.is_some() { let _ = chain.store.set_meta(&format!("heard_batch:{sensor_id}:{bh}:{gw}"), &b); }
    if let Some(id) = rec["fix_key_id"].as_str() {
        let _ = chain.store.set_meta(&format!("heard_key:{id}"), at.as_bytes());
    }
    let _ = chain.store.set_meta(&format!("heard_recent:{:010}:{sensor_id}:{bh}:{gw}", when(rec) / HOUR_MS),
                                 &serde_json::to_vec(&public(&r)).unwrap_or_default());
    // A backlog posted late must not replace a newer observation as "last heard".
    if last(chain, sensor_id).map_or(true, |old| when(rec) >= when(&old)) {
        let _ = chain.store.set_meta(&format!("heard_last:{sensor_id}"), &b);
    }
}

const HOUR_MS: u64 = 3_600_000;

/// What /live may show: the relayer's public cell and times, never the encrypted fix or its key.
fn public(r: &Value) -> Value {
    let mut o = serde_json::Map::new();
    for k in ["sensor_id", "batch_hash", "entry", "cell", "res", "observed_at", "posted_at", "delayed", "gw", "key",
              "device", "no_fix", "last_fix_age_s"] {
        if !r[k].is_null() { o.insert(k.into(), r[k].clone()); }
    }
    Value::Object(o)
}

/// The chain already holds this batch (chain.rs `sensor_batch:` key).
pub fn committed(chain: &Chain, sensor_id: &str, batch_hash: &str) -> bool {
    chain.store.state_get(&format!("sensor_batch:{sensor_id}:{batch_hash}")).is_some()
}

/// Every relayer stamp heard since `since_ms` (observed time, hour buckets), newest buckets first, at most `limit`.
pub fn recent(chain: &Chain, since_ms: u64, limit: usize) -> Vec<Value> {
    let (from, to) = (since_ms / HOUR_MS, now_ms() / HOUR_MS + 1);
    let mut out = vec![];
    for h in (from..=to).rev() {
        if out.len() >= limit { break; }
        chain.store.for_each_meta_prefix(&format!("heard_recent:{h:010}:"), |_, v| {
            if out.len() < limit {
                if let Ok(x) = serde_json::from_slice::<Value>(v) { if when(&x) >= since_ms { out.push(x) } }
            }
        });
    }
    out
}

/// The phone publishes a reading's fix key once reveal_after has passed. Anyone may post it: the key
/// must hash to the stored fix_key_id. Ok(decrypted fix) or Err((http status, why)).
pub fn reveal(chain: &Chain, key_id_in: &str, key_b64: &str) -> Result<Value, (u16, String)> {
    use base64::Engine;
    let at = chain.store.get_meta(&format!("heard_key:{key_id_in}")).and_then(|b| String::from_utf8(b).ok())
        .ok_or((404, "unknown key_id".to_string()))?;
    let mut r: Value = chain.store.get_meta(&at).and_then(|b| serde_json::from_slice(&b).ok())
        .ok_or((404, "record gone".to_string()))?;
    if !r["fix"].is_null() { return Ok(r["fix"].clone()); }
    let key = base64::engine::general_purpose::STANDARD.decode(key_b64).map_err(|_| (400, "key is not base64".to_string()))?;
    if key_id(&key) != key_id_in { return Err((400, "key does not match key_id".into())); }
    let after = r["reveal_after"].as_u64().ok_or((403, "home zone: never revealed".to_string()))?;
    if now_ms() < after { return Err((425, "too early".into())); }
    let fix = r["fix_enc"].as_str().and_then(|e| decrypt(&key, e)).ok_or((400, "cannot decrypt".to_string()))?;
    r["fix"] = fix.clone();
    r["fix_key"] = key_b64.into();
    let b = serde_json::to_vec(&r).unwrap_or_default();
    let _ = chain.store.set_meta(&at, &b);
    if let Some(sid) = r["sensor_id"].as_str() {
        if last(chain, sid).is_some_and(|l| l["fix_key_id"] == r["fix_key_id"]) {
            let _ = chain.store.set_meta(&format!("heard_last:{sid}"), &b);
        }
    }
    Ok(fix)
}

/// Every stamp kept for one entry (first relayer and any witnesses).
pub fn for_entry(chain: &Chain, entry_hash: &str) -> Vec<Value> {
    let mut out: Vec<Value> = vec![];
    chain.store.for_each_meta_prefix(&format!("heard_at:{entry_hash}:"), |_, v| {
        if let Ok(x) = serde_json::from_slice(v) { out.push(x) }
    });
    // Witnesses: other relayers of the same signed batch (their own entries were duplicates).
    if let Some((sid, bh)) = out.first().and_then(|r| Some((r["sensor_id"].as_str()?.to_string(), r["batch_hash"].as_str()?.to_string()))) {
        let mut more = vec![];
        chain.store.for_each_meta_prefix(&format!("heard_batch:{sid}:{bh}:"), |_, v| {
            if let Ok(x) = serde_json::from_slice::<Value>(v) { more.push(x) }
        });
        for m in more { if !out.iter().any(|o| o["gw"] == m["gw"]) { out.push(m) } }
    }
    out
}

pub fn last(chain: &Chain, sensor_id: &str) -> Option<Value> {
    chain.store.get_meta(&format!("heard_last:{sensor_id}")).and_then(|b| serde_json::from_slice(&b).ok())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn h3_resolution() {
        assert_eq!(h3_res("876d75d96ffffff"), Some(7));
        assert_eq!(h3_res("896d75d96cbffff"), Some(9));
        assert_eq!(h3_res("nothex"), None);
        assert_eq!(h3_res("176d75d96ffffff"), None); // mode 0
    }

    fn stamp(p: Value) -> Value { json!({ "payload": p.to_string() }) }

    #[test]
    fn gate_needs_observed_device_and_fix_or_no_fix() {
        let dev = json!({"id": "a35ac7e4", "model": "meshtastic", "transport": "lora+ble"});
        assert!(observed_ok(None).is_err());
        assert!(observed_ok(Some(&stamp(json!({"device": dev, "no_fix": true})))).is_err());
        assert!(observed_ok(Some(&stamp(json!({"observed_at": 1, "no_fix": true})))).is_err());
        assert!(observed_ok(Some(&stamp(json!({"observed_at": 1, "device": dev})))).is_err());
        assert!(observed_ok(Some(&stamp(json!({"observed_at": 1, "device": dev, "no_fix": true})))).is_ok());
        assert!(observed_ok(Some(&stamp(json!({"observed_at": 1, "device": dev, "cell": "876d75d96ffffff"})))).is_ok());
    }

    #[test]
    fn fix_decrypts_with_the_phone_format() {
        use aes_gcm::{aead::Aead, Aes256Gcm, KeyInit, Nonce};
        use base64::Engine;
        let key = [7u8; 32];
        let iv = [1u8; 12];
        let ct = Aes256Gcm::new_from_slice(&key).unwrap()
            .encrypt(Nonce::from_slice(&iv), br#"{"lat":1.5,"lon":2.5}"#.as_ref()).unwrap();
        let enc = base64::engine::general_purpose::STANDARD.encode([iv.as_slice(), &ct].concat());
        assert_eq!(decrypt(&key, &enc).unwrap()["lat"], 1.5);
        assert!(decrypt(&[8u8; 32], &enc).is_none());
        assert_eq!(key_id(&key).len(), 32);
    }

    #[test]
    fn when_prefers_observed_at() {
        assert_eq!(when(&json!({"observed_at": 5, "t": 9})), 5);
        assert_eq!(when(&json!({"t": 1_700_000_000})), 1_700_000_000_000);
    }

    fn signed(sk: &ed25519_dalek::SigningKey, kind: &str, p: Value) -> Value {
        use ed25519_dalek::Signer;
        let payload = p.to_string();
        json!({ "payload": payload, "key": kind, "pub": hex::encode(sk.verifying_key().to_bytes()),
                "sig": hex::encode(sk.sign(payload.as_bytes()).to_bytes()) })
    }

    #[test]
    fn second_relayer_and_bridge_stamps_are_kept_by_batch() {
        let dir = tempfile::tempdir().unwrap();
        let chain = Chain::new(crate::store::Store::open(dir.path()).unwrap(), "n".into(), "t".into());
        let now = now_ms();
        let base = json!({"kind": "heard_at", "sensor_id": "mesh-a35ac7e4", "batch_hash": "bh1", "observed_at": now,
                          "device": {"id": "x"}, "cell": "876d75d96ffffff"});
        // Phone with no account: anon key, no gw.
        let phone = ed25519_dalek::SigningKey::from_bytes(&[7; 32]);
        let r1 = check(&chain, &signed(&phone, "anon", base.clone()), "mesh-a35ac7e4", "bh1", None, None).unwrap();
        assert!(r1["gw"].as_str().unwrap().starts_with("anon-"));
        // An anon key cannot claim an account.
        let mut claim = base.clone(); claim["gw"] = "josh".into();
        assert!(check(&chain, &signed(&phone, "anon", claim), "mesh-a35ac7e4", "bh1", None, None).is_err());
        // nebra's bridge holds the sensor's enrolled device key and stamps for the owner.
        let bridge = ed25519_dalek::SigningKey::from_bytes(&[9; 32]);
        chain.store.state_set("sensor_devkey:mesh-a35ac7e4", &serde_json::to_vec(&json!({
            "device_pubkey": hex::encode(bridge.verifying_key().to_bytes()), "owner": "josh"})).unwrap()).unwrap();
        let mut b = base.clone(); b["gw"] = "josh".into();
        let r2 = check(&chain, &signed(&bridge, "device", b.clone()), "mesh-a35ac7e4", "bh1", None, Some("josh")).unwrap();
        b["gw"] = "shin".into();
        assert!(check(&chain, &signed(&bridge, "device", b), "mesh-a35ac7e4", "bh1", None, None).is_err());
        // First relayer's entry is applied; the second is a duplicate kept by batch only.
        store(&chain, Some("h1"), "mesh-a35ac7e4", &r2);
        store(&chain, None, "mesh-a35ac7e4", &r1);
        let all = for_entry(&chain, "h1");
        assert_eq!(all.len(), 2, "{all:?}");
        let rec = recent(&chain, now - 1000, 10);
        assert_eq!(rec.len(), 2);
        assert!(rec.iter().all(|r| r["fix_enc"].is_null() && r["cell"] == "876d75d96ffffff"));
        assert!(recent(&chain, now + 10_000, 10).is_empty());
    }
}

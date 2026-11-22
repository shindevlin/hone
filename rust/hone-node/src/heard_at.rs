//! `heard_at`: where a relaying device heard a sensor record (Josh 2026-11-22: "the phones gps
//! should be the location, that's why we tie them together"). The relaying phone (or a fixed
//! relay) signs {sensor_id, batch_hash, seq?, cell, loc_src, t, gw}; the device's own signature
//! is untouched. Verified against `gw`'s posting key or a seat registered to `gw`, then kept in
//! node-local meta keyed by entry hash (not consensus state: no fork risk). A bad or missing
//! stamp never rejects the commit. On-entry location stays behind SENSOR_LOC_EPOCH (later).
use crate::chain::Chain;
use serde_json::{json, Value};

const MAX_RES: u32 = 9;

fn h3_res(cell: &str) -> Option<u32> {
    // H3 index: 15 hex chars; resolution is bits 52..55.
    if cell.len() != 15 || !cell.chars().all(|c| c.is_ascii_hexdigit()) { return None; }
    let v = u64::from_str_radix(cell, 16).ok()?;
    if (v >> 59) & 0xF != 1 { return None; } // mode 1 = cell
    Some(((v >> 52) & 0xF) as u32)
}

fn key_ok(chain: &Chain, gw: &str, kind: &str, pk: &str) -> bool {
    match kind {
        "posting" => chain.store.get_account(gw).ok().flatten()
            .and_then(|a| a["keys"]["posting"].as_str().map(|k| k.eq_ignore_ascii_case(pk))).unwrap_or(false),
        "seat" | "relay" => chain.store.state_get(&format!("sensor_seat_by:{gw}:{pk}")).is_some()
            || crate::sensor_seat::seat_for_pubkey(chain, pk).is_some_and(|seat|
                crate::sensor_seat::get(chain, &seat).is_some_and(|r|
                    ["owner", "account", "seat_account"].iter().any(|f| r[*f].as_str() == Some(gw)))),
        _ => false,
    }
}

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
    let gw = p["gw"].as_str().ok_or("no gw")?;
    if let Some(g) = gateway { if g != gw { return Err("gw is not the gateway".into()); } }
    if !key_ok(chain, gw, kind, pk) { return Err(format!("{kind} key is not {gw}'s")); }
    let cell = p["cell"].as_str().ok_or("no cell")?;
    let res = h3_res(cell).ok_or("not an H3 cell")?;
    if res > MAX_RES { return Err("cell finer than res 9".into()); }
    Ok(json!({
        "cell": cell, "res": res, "loc_src": p["loc_src"], "t": p["t"], "gw": gw, "key": kind,
        "acc_m": p["acc_m"], "rssi": p["rssi"],
    }))
}

pub fn store(chain: &Chain, entry_hash: &str, sensor_id: &str, rec: &Value) {
    let gw = rec["gw"].as_str().unwrap_or("");
    let mut r = rec.clone();
    r["entry"] = entry_hash.into();
    r["sensor_id"] = sensor_id.into();
    let b = serde_json::to_vec(&r).unwrap_or_default();
    let _ = chain.store.set_meta(&format!("heard_at:{entry_hash}:{gw}"), &b);
    let _ = chain.store.set_meta(&format!("heard_last:{sensor_id}"), &b);
}

/// Every stamp kept for one entry (first relayer and any witnesses).
pub fn for_entry(chain: &Chain, entry_hash: &str) -> Vec<Value> {
    let mut out = vec![];
    chain.store.for_each_meta_prefix(&format!("heard_at:{entry_hash}:"), |_, v| {
        if let Ok(x) = serde_json::from_slice(v) { out.push(x) }
    });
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
}

//! Registers this listener as a bird-listener sensor "<account>/<host>-birds" (POST /api/sensors,
//! the indexer's SensorRegister entry), with the owner's declared cell as its location.
//! The cell comes from the dashboard (town search); there is no command line for it.
//! At home the cell is coarser (res 7), never withheld.

use crate::config::{now_ms, Config};
use crate::{account, secrets};
use serde_json::{json, Value};
use std::time::Duration;

pub const NEEDS_LOCATION: &str = "Choose your town so this listener can be placed on the map.";

/// Re-register this often so a moved/changed cell reaches the registry.
const EVERY: Duration = Duration::from_secs(15 * 60);

fn host() -> String {
    let raw = std::env::var("COMPUTERNAME").or_else(|_| std::env::var("HOSTNAME")).ok()
        .or_else(|| std::process::Command::new("hostname").output().ok().and_then(|o| String::from_utf8(o.stdout).ok()))
        .unwrap_or_default();
    slug(&raw)
}

/// Lowercase letters, digits and dashes, at most 40 chars; "listener" if nothing is left.
pub fn slug(raw: &str) -> String {
    let s: String = raw.trim().to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '-' }).collect();
    let s = s.trim_matches('-').chars().take(40).collect::<String>();
    if s.is_empty() { "listener".into() } else { s }
}

/// The cell to share: res 7 at home (the declared place is the owner's home unless the account
/// is a business), else res 9. Never None while a cell is configured.
pub fn report_cell(cfg: &Config) -> Option<String> {
    let c9 = cfg.cell9.clone()?;
    Some(if cfg.at_home { cfg.cell7.clone().unwrap_or(c9) } else { c9 })
}

/// "mic" when any source is a microphone, else "rtsp".
pub fn input(cfg: &Config) -> &'static str {
    if cfg.stations.iter().any(|s| s.kind == "mic") { "mic" } else { "rtsp" }
}

/// Body for POST /api/sensors, or Err(the dashboard prompt) when no cell is configured.
pub fn spec(cfg: &Config, host: &str) -> Result<Value, &'static str> {
    let cell = report_cell(cfg).ok_or(NEEDS_LOCATION)?;
    Ok(json!({
        "name": format!("{host}-birds"), "type": "event", "unit": "event", "decimals": 0, "region": "listener",
        "location": {"cell": cell, "loc_src": "fixed"},
        "metadata": {"kind": "bird-listener", "device": host, "input": input(cfg)},
    }))
}

pub fn send(cfg: &Config) -> Result<(), String> {
    cfg.account.as_ref().ok_or("not signed in")?;
    let body = spec(cfg, &host()).map_err(String::from)?;
    let mut req = account::agent().post(&format!("{}/sensors", cfg.api)).set("Content-Type", "application/json");
    if let Some(t) = secrets::get("session") {
        req = req.set("Authorization", &format!("Bearer {t}"));
    }
    match req.send_string(&body.to_string()) {
        Ok(_) => Ok(()),
        Err(ureq::Error::Status(c, r)) => Err(format!("HTTP {c} {}", r.into_string().unwrap_or_default().chars().take(100).collect::<String>())),
        Err(e) => Err(format!("offline ({})", e.kind())),
    }
}

pub fn spawn() {
    std::thread::Builder::new()
        .name("hone-register".into())
        .spawn(|| {
            std::thread::sleep(Duration::from_secs(30));
            loop {
                let cfg = Config::load();
                if cfg.account.is_some() {
                    match send(&cfg) {
                        Ok(()) => log::info!("sensor registered at {} ({})", report_cell(&cfg).unwrap_or_default(), now_ms()),
                        Err(e) if e == NEEDS_LOCATION => log::info!("sensor not registered yet: {e}"),
                        Err(e) => log::warn!("sensor register: {e}"),
                    }
                }
                std::thread::sleep(EVERY);
            }
        })
        .unwrap();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg(cell: Option<(&str, &str)>, home: bool) -> Config {
        let mut c = Config::default();
        c.cell9 = cell.map(|x| x.0.into());
        c.cell7 = cell.map(|x| x.1.into());
        c.at_home = home;
        c
    }

    #[test]
    fn home_is_coarsened_to_res7_away_keeps_res9() {
        let (c9, c7) = crate::config::cells(13.68, -89.24).unwrap();
        assert_eq!(report_cell(&cfg(Some((&c9, &c7)), true)), Some(c7.clone()));
        assert_eq!(report_cell(&cfg(Some((&c9, &c7)), false)), Some(c9));
    }

    #[test]
    fn spec_shape_and_name() {
        let (c9, c7) = crate::config::cells(13.68, -89.24).unwrap();
        let mut c = cfg(Some((&c9, &c7)), true);
        let s = spec(&c, "nebra").unwrap();
        assert_eq!(s["name"], "nebra-birds");
        assert_eq!(s["type"], "event");
        assert_eq!(s["location"], json!({"cell": c7, "loc_src": "fixed"}));
        assert_eq!(s["metadata"], json!({"kind": "bird-listener", "device": "nebra", "input": "rtsp"}));
        c.stations.push(serde_json::from_value(json!({"id":"m","kind":"mic","label":"m","host":"","port":0,"path":"","onvif":null,
            "codec":"pcm","rate":32000,"tier":"a","id_source":"x","added_ms":0})).unwrap());
        assert_eq!(spec(&c, "nebra").unwrap()["metadata"]["input"], "mic");
    }

    #[test]
    fn no_cell_asks_the_dashboard() {
        assert_eq!(spec(&cfg(None, true), "nebra"), Err(NEEDS_LOCATION));
        assert_eq!(report_cell(&cfg(None, true)), None);
    }

    #[test]
    fn host_slug() {
        assert_eq!(slug("  BEASTLY.local\r\n"), "beastly-local");
        assert_eq!(slug("///"), "listener");
    }
}

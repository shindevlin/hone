//! `hone-zk`: command-line prover/verifier for HONE area proofs, so the
//! recorders (Python), the app and the explorer can use one implementation.
//!
//! JSON in on stdin, JSON out on stdout. Exit code 0 = ok, 1 = rejected, 2 = usage.
//!
//!   hone-zk area-prove   {"sensor_id":..,"reading":{..},"lat_e6":..,"lon_e6":..,"cell_e6":10000}
//!       -> {"reading":{.. with area_proof},"opening":{..},"cell":"g10000:..","centre":[lat,lon]}
//!       (pass "area":{..} instead of cell_e6 for a clearing point's own box)
//!   hone-zk area-verify  {"sensor_id":..,"reading":{.. with area_proof}}
//!       -> {"ok":true,"area":{..}}  |  {"ok":false,"error":".."}
//!   hone-zk area-open    {"area_proof":{..},"opening":{..}}
//!       -> {"ok":true}

use hone_zk::*;
use serde_json::{json, Value};
use std::io::Read;

fn main() {
    let cmd = std::env::args().nth(1).unwrap_or_default();
    let mut input = String::new();
    if std::io::stdin().read_to_string(&mut input).is_err() {
        eprintln!("could not read stdin");
        std::process::exit(2);
    }
    let v: Value = match serde_json::from_str(&input) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("bad json: {e}");
            std::process::exit(2);
        }
    };
    let out = match cmd.as_str() {
        "area-prove" => prove_cmd(&v),
        "area-verify" => verify_cmd(&v),
        "area-open" => open_cmd(&v),
        _ => {
            eprintln!("usage: hone-zk area-prove|area-verify|area-open < input.json");
            std::process::exit(2);
        }
    };
    match out {
        Ok(o) => println!("{o}"),
        Err(e) => {
            println!("{}", json!({"ok": false, "error": e}));
            std::process::exit(1);
        }
    }
}

fn s<'a>(v: &'a Value, k: &str) -> Result<&'a str, String> {
    v.get(k).and_then(Value::as_str).ok_or(format!("missing {k}"))
}
fn i(v: &Value, k: &str) -> Result<i64, String> {
    v.get(k).and_then(Value::as_i64).ok_or(format!("missing {k}"))
}

fn prove_cmd(v: &Value) -> Result<Value, String> {
    let sensor_id = s(v, "sensor_id")?;
    let mut reading = v.get("reading").cloned().ok_or("missing reading")?;
    if !reading.is_object() {
        return Err("reading must be an object".into());
    }
    let (lat, lon) = (i(v, "lat_e6")?, i(v, "lon_e6")?);
    let (area, cell) = match v.get("area") {
        Some(a) => (serde_json::from_value::<Area>(a.clone()).map_err(|e| e.to_string())?, None),
        None => {
            let size = v.get("cell_e6").and_then(Value::as_i64).unwrap_or(DEFAULT_CELL_E6);
            let a = Area::grid_cell(lat, lon, size).map_err(|e| e.to_string())?;
            (a, Some(a.grid_id(size)))
        }
    };
    let opening = attach_to_reading(sensor_id, &mut reading, lat, lon, &area).map_err(|e| e.to_string())?;
    let (clat, clon) = area.centre();
    Ok(json!({"ok": true, "reading": reading, "opening": opening, "cell": cell, "centre": [clat, clon]}))
}

fn verify_cmd(v: &Value) -> Result<Value, String> {
    let sensor_id = s(v, "sensor_id")?;
    let reading = v.get("reading").ok_or("missing reading")?;
    match verify_reading(sensor_id, reading).map_err(|e| e.to_string())? {
        Some(area) => Ok(json!({"ok": true, "area": area})),
        None => Err("reading has no area_proof".into()),
    }
}

fn open_cmd(v: &Value) -> Result<Value, String> {
    let p: AreaProof = serde_json::from_value(v.get("area_proof").cloned().ok_or("missing area_proof")?)
        .map_err(|e| e.to_string())?;
    let o: Opening = serde_json::from_value(v.get("opening").cloned().ok_or("missing opening")?)
        .map_err(|e| e.to_string())?;
    check_opening(&p, &o).map_err(|e| e.to_string())?;
    Ok(json!({"ok": true}))
}

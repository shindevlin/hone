//! puck-sim: write a simulated Passage puck log (signed PSG1 frames) plus the matching
//! device.json for passage-bench.
//!
//!   puck-sim --scenario container-rain [--model seal|live] [--days N] [--seed N]
//!            [--start UNIX] [--sensor-id ID] [--out log.psg] [--hex]
//!            [--device-out device.json] [--corrupt drop|edit|fork|wrongkey]
//!   puck-sim list                      list scenarios
//!   puck-sim vectors [--out FILE]      write the golden test vector JSON

use std::collections::HashMap;
use std::process::exit;

use hone_passage::sim::{corrupt, profile_for, sim_key, simulate, Corruption, Model, Scenario, SimConfig};
use hone_passage::wire::{encode_hex_lines, encode_stream, golden_vector_json};

fn usage() -> ! {
    eprintln!("usage: puck-sim --scenario NAME [--model seal|live] [--days N] [--seed N] [--start UNIX] [--sensor-id ID] [--out FILE] [--hex] [--device-out FILE] [--corrupt drop|edit|fork|wrongkey]\n       puck-sim list\n       puck-sim vectors [--out FILE]");
    exit(3)
}

fn parse_args(args: &[String]) -> HashMap<String, String> {
    let mut m = HashMap::new();
    let mut i = 0;
    while i < args.len() {
        let k = args[i].strip_prefix("--").unwrap_or_else(|| usage()).to_string();
        if k == "hex" {
            m.insert(k, "1".into());
            i += 1;
        } else {
            let v = args.get(i + 1).unwrap_or_else(|| usage()).clone();
            m.insert(k, v);
            i += 2;
        }
    }
    m
}

fn write(path: &str, bytes: &[u8]) {
    if let Err(e) = std::fs::write(path, bytes) {
        eprintln!("cannot write {path}: {e}");
        exit(3);
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(|s| s.as_str()) {
        Some("list") => {
            for s in Scenario::ALL {
                println!("{:<20} {:>5} days  {}", s.name(), s.default_days(), s.describe());
            }
            return;
        }
        Some("vectors") => {
            let a = parse_args(&args[1..]);
            let json = serde_json::to_string_pretty(&golden_vector_json()).unwrap() + "\n";
            match a.get("out") {
                Some(p) => write(p, json.as_bytes()),
                None => print!("{json}"),
            }
            return;
        }
        None => usage(),
        _ => {}
    }
    let a = parse_args(&args);
    let scenario = a.get("scenario").and_then(|s| Scenario::parse(s)).unwrap_or_else(|| {
        eprintln!("unknown or missing --scenario (try: puck-sim list)");
        exit(3)
    });
    let model = a.get("model").map(|s| Model::parse(s).unwrap_or_else(|| usage())).unwrap_or(Model::Seal);
    let mut cfg = SimConfig::new(scenario, model);
    if let Some(d) = a.get("days") {
        cfg.days = d.parse().unwrap_or_else(|_| usage());
    }
    if let Some(s) = a.get("seed") {
        cfg.seed = s.parse().unwrap_or_else(|_| usage());
    }
    if let Some(s) = a.get("start") {
        cfg.start_t = s.parse().unwrap_or_else(|_| usage());
    }
    let sensor_id = a.get("sensor-id").cloned().unwrap_or_else(|| format!("puck-sim-{}", cfg.seed));
    let sk = sim_key(cfg.seed);
    let mut frames = simulate(&cfg, &sk);
    if let Some(c) = a.get("corrupt") {
        let c = Corruption::parse(c).unwrap_or_else(|| usage());
        corrupt(&mut frames, c, cfg.seed);
    }
    let out = a.get("out").cloned().unwrap_or_else(|| format!("{}-{}.psg", scenario.name(), model.name()));
    if a.contains_key("hex") {
        write(&out, encode_hex_lines(&frames).as_bytes());
    } else {
        write(&out, &encode_stream(&frames));
    }
    let profile = profile_for(&cfg, &sensor_id, &sk);
    let dev_out = a.get("device-out").cloned().unwrap_or_else(|| format!("{}-{}.device.json", scenario.name(), model.name()));
    write(&dev_out, (serde_json::to_string_pretty(&profile).unwrap() + "\n").as_bytes());
    let records: usize = frames.iter().map(|f| f.records.len()).sum();
    println!(
        "{}: {} puck, {} days, {} batches, {} records -> {out} (device profile {dev_out})",
        scenario.name(),
        model.name(),
        cfg.days,
        frames.len(),
        records
    );
}

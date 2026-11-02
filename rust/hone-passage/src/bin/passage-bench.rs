//! passage-bench: check a Passage puck log against the firmware contract.
//!
//!   passage-bench --log FILE --device device.json [--passage-id ID] [--lot LOT]
//!                 [--now UNIX] [--measured-ua N] [--json]
//!
//! FILE is a binary PSG2 stream or a serial capture with one `PSG <hex>` line per batch.
//! Exit code: 0 pass, 1 warnings, 2 failures, 3 usage or input error.

use std::collections::HashMap;
use std::process::exit;

use hone_passage::bench::{render, run, DeviceProfile, Level, RunOptions};
use hone_passage::wire::parse_log;

fn usage() -> ! {
    eprintln!("usage: passage-bench --log FILE --device device.json [--passage-id ID] [--lot LOT] [--now UNIX] [--measured-ua N] [--json]");
    exit(3)
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut a: HashMap<String, String> = HashMap::new();
    let mut i = 0;
    while i < args.len() {
        let k = args[i].strip_prefix("--").unwrap_or_else(|| usage()).to_string();
        if k == "json" {
            a.insert(k, "1".into());
            i += 1;
        } else {
            a.insert(k, args.get(i + 1).unwrap_or_else(|| usage()).clone());
            i += 2;
        }
    }
    let (Some(log), Some(dev)) = (a.get("log"), a.get("device")) else { usage() };
    let bytes = std::fs::read(log).unwrap_or_else(|e| {
        eprintln!("cannot read {log}: {e}");
        exit(3)
    });
    let frames = parse_log(&bytes).unwrap_or_else(|e| {
        eprintln!("{log}: {e}");
        exit(3)
    });
    let dev_text = std::fs::read_to_string(dev).unwrap_or_else(|e| {
        eprintln!("cannot read {dev}: {e}");
        exit(3)
    });
    let mut profile: DeviceProfile = serde_json::from_str(&dev_text).unwrap_or_else(|e| {
        eprintln!("{dev}: {e}");
        exit(3)
    });
    if let Some(ua) = a.get("measured-ua") {
        profile.measured_avg_ua = Some(ua.parse().unwrap_or_else(|_| usage()));
    }
    let mut opts = RunOptions::default();
    if let Some(p) = a.get("passage-id") {
        opts.passage_id = p.clone();
    }
    if let Some(l) = a.get("lot") {
        opts.lot_ref = l.clone();
    }
    if let Some(n) = a.get("now") {
        opts.now = Some(n.parse().unwrap_or_else(|_| usage()));
    }
    let report = run(&profile, &frames, &opts);
    if a.contains_key("json") {
        println!("{}", serde_json::to_string_pretty(&report).unwrap());
    } else {
        print!("{}", render(&report));
    }
    exit(match report.verdict {
        Level::Pass => 0,
        Level::Warn => 1,
        Level::Fail => 2,
    })
}

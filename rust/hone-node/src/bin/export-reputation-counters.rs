#[path = "../store.rs"]
mod store;
#[path = "../reputation_counter_export.rs"]
mod reputation_counter_export;

use anyhow::{bail, Context, Result};
use reputation_counter_export::{canonical_json, export, parse_epoch};
use std::{env, fs, path::PathBuf};

fn main() -> Result<()> {
    let args: Vec<String> = env::args().collect();
    if args.len() != 5 {
        bail!("usage: export-reputation-counters <STOPPED_DISPOSABLE_DB_DIR> <START_EPOCH> <END_EPOCH> <OUTPUT_JSON>");
    }
    let db_dir = PathBuf::from(&args[1]);
    let start = parse_epoch(&args[2], "start epoch")?;
    let end = parse_epoch(&args[3], "end epoch")?;
    let output = PathBuf::from(&args[4]);
    if !db_dir.is_dir() {
        bail!("database directory does not exist: {}", db_dir.display());
    }
    if output.exists() {
        bail!("refusing to overwrite existing output: {}", output.display());
    }
    let store = store::Store::open_read_only(&db_dir)?;
    let bytes = canonical_json(&export(&store, start, end)?)?;
    fs::write(&output, bytes).with_context(|| format!("writing {}", output.display()))?;
    Ok(())
}

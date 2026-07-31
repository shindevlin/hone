#[path = "../store.rs"]
mod store;
#[path = "../reputation_counter_export.rs"]
mod reputation_counter_export;

use anyhow::{bail, Context, Result};
use reputation_counter_export::{canonical_json, compare, parse_export};
use std::{env, fs, path::PathBuf};

fn main() -> Result<()> {
    let args: Vec<String> = env::args().collect();
    if args.len() != 4 {
        bail!("usage: compare-reputation-counters <LEFT_JSON> <RIGHT_JSON> <OUTPUT_JSON>");
    }
    let left = parse_export(&fs::read(&args[1]).context("reading left export")?)?;
    let right = parse_export(&fs::read(&args[2]).context("reading right export")?)?;
    let output = PathBuf::from(&args[3]);
    if output.exists() {
        bail!("refusing to overwrite existing output: {}", output.display());
    }
    fs::write(&output, canonical_json(&compare(&left, &right))?)
        .with_context(|| format!("writing {}", output.display()))?;
    Ok(())
}

use std::collections::BTreeSet;
use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use hone_account_key_history::{rows_as_json_lines, scan_offline_chain};

fn main() {
    if let Err(error) = run(std::env::args().skip(1)) {
        eprintln!("account-key-history: {error:#}");
        std::process::exit(2);
    }
}

fn run(args: impl Iterator<Item = String>) -> Result<()> {
    let args: Vec<String> = args.collect();
    if args.len() == 1 && matches!(args[0].as_str(), "--help" | "-h") {
        println!("Usage: hone-account-key-history --chain OFFLINE_ROCKSDB --account NAME [--account NAME ...]");
        println!("Reads only the explicitly supplied offline database and emits redacted JSON Lines.");
        return Ok(());
    }
    let (chain, accounts) = parse_args(args.into_iter())?;
    let rows = scan_offline_chain(&chain, &accounts)?;
    print!("{}", rows_as_json_lines(&rows)?);
    Ok(())
}

fn parse_args(mut args: impl Iterator<Item = String>) -> Result<(PathBuf, BTreeSet<String>)> {
    let mut chain = None;
    let mut accounts = BTreeSet::new();
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--chain" => {
                if chain.is_some() { bail!("--chain may be supplied only once"); }
                chain = Some(PathBuf::from(args.next().context("--chain requires an explicit offline path")?));
            }
            "--account" => {
                let account = args.next().context("--account requires a name")?;
                if account.is_empty() { bail!("--account cannot be empty"); }
                accounts.insert(account);
            }
            _ => bail!("unknown argument: {arg}"),
        }
    }
    let chain = chain.context("--chain OFFLINE_ROCKSDB is required; there is no default")?;
    if accounts.is_empty() { bail!("at least one --account NAME is required"); }
    Ok((chain, accounts))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parser_has_no_chain_or_account_defaults() {
        assert!(parse_args(Vec::<String>::new().into_iter()).is_err());
        assert!(parse_args(["--chain", "/offline"].map(str::to_owned).into_iter()).is_err());
        assert!(parse_args(["--account", "josh"].map(str::to_owned).into_iter()).is_err());
    }

    #[test]
    fn parser_accepts_explicit_path_and_deduplicates_accounts() {
        let (path, accounts) = parse_args([
            "--chain", "/offline/copy", "--account", "josh", "--account", "josh", "--account", "natoshi"
        ].map(str::to_owned).into_iter()).unwrap();
        assert_eq!(path, PathBuf::from("/offline/copy"));
        assert_eq!(accounts, BTreeSet::from(["josh".into(), "natoshi".into()]));
    }
}

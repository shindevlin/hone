use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use anyhow::{bail, Context, Result};
use hone_types::{Block, LedgerEntry};
use rocksdb::{DB, IteratorMode, Options};
use serde::Serialize;

const BLOCKS_CF: &str = "blocks";

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct KeyHistoryRow {
    pub account: String,
    pub role: String,
    pub old_public_key_fingerprint: String,
    pub new_public_key_fingerprint: String,
    pub block_height: u64,
    pub epoch: u64,
    pub entry_type: &'static str,
    pub public_entry_hash: String,
}

/// Scan a caller-supplied offline RocksDB directory without creating or modifying it.
///
/// Only public-key fingerprints and public entry hashes leave this function. Full
/// entries, signatures, and full public keys are deliberately absent from the
/// result type.
pub fn scan_offline_chain(path: &Path, accounts: &BTreeSet<String>) -> Result<Vec<KeyHistoryRow>> {
    if accounts.is_empty() {
        bail!("at least one target account is required");
    }
    if !path.is_dir() {
        bail!("offline chain path is not an existing directory: {}", path.display());
    }

    let cfs = DB::list_cf(&Options::default(), path)
        .with_context(|| format!("inspect offline RocksDB column families at {}", path.display()))?;
    if !cfs.iter().any(|cf| cf == BLOCKS_CF) {
        bail!("offline RocksDB has no '{}' column family", BLOCKS_CF);
    }
    let db = DB::open_cf_for_read_only(&Options::default(), path, cfs, true)
        .with_context(|| format!("open offline RocksDB read-only at {}", path.display()))?;
    scan_db(&db, accounts)
}

fn scan_db(db: &DB, accounts: &BTreeSet<String>) -> Result<Vec<KeyHistoryRow>> {
    let cf = db.cf_handle(BLOCKS_CF).context("blocks column family")?;
    let mut current: BTreeMap<(String, String), String> = BTreeMap::new();
    let mut rows = Vec::new();

    for item in db.iterator_cf(&cf, IteratorMode::Start) {
        let (key, bytes) = item.context("read offline block record")?;
        if key.len() != 8 {
            continue;
        }
        let block_height = u64::from_be_bytes(key.as_ref().try_into().expect("length checked"));
        let block = Block::from_bytes(&bytes)
            .with_context(|| format!("decode sealed block at height {block_height}"))?;
        let entries = block.payload.get("ledger_entries")
            .and_then(serde_json::Value::as_array)
            .with_context(|| format!("sealed block {block_height} has no ledger_entries array"))?;

        for value in entries {
            let Ok(entry) = serde_json::from_value::<LedgerEntry>(value.clone()) else {
                continue;
            };
            let entry_hash = entry.hash();
            match entry {
                LedgerEntry::AccountCreate { account, keys, epoch, .. } if accounts.contains(&account) => {
                    for (role, key) in keys {
                        record_change(&mut rows, &mut current, account.clone(), role, key,
                            block_height, epoch, "AccountCreate", &entry_hash);
                    }
                }
                LedgerEntry::AccountUpdateKey { account, role, new_public_key, epoch, .. }
                    if accounts.contains(&account) =>
                {
                    record_change(&mut rows, &mut current, account, role, new_public_key,
                        block_height, epoch, "AccountUpdateKey", &entry_hash);
                }
                _ => {}
            }
        }
    }
    Ok(rows)
}

#[allow(clippy::too_many_arguments)]
fn record_change(
    rows: &mut Vec<KeyHistoryRow>,
    current: &mut BTreeMap<(String, String), String>,
    account: String,
    role: String,
    new_key: String,
    block_height: u64,
    epoch: u64,
    entry_type: &'static str,
    entry_hash: &str,
) {
    let state_key = (account.clone(), role.clone());
    let old = current.insert(state_key, new_key.clone()).unwrap_or_default();
    rows.push(KeyHistoryRow {
        account,
        role,
        old_public_key_fingerprint: fingerprint(&old),
        new_public_key_fingerprint: fingerprint(&new_key),
        block_height,
        epoch,
        entry_type,
        public_entry_hash: entry_hash.to_owned(),
    });
}

pub fn fingerprint(public_key: &str) -> String {
    if public_key.is_empty() {
        "EMPTY".to_owned()
    } else {
        public_key.chars().take(8).collect()
    }
}

pub fn rows_as_json_lines(rows: &[KeyHistoryRow]) -> Result<String> {
    let mut output = String::new();
    for row in rows {
        output.push_str(&serde_json::to_string(row)?);
        output.push('\n');
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hone_types::{BlockHeader, ZERO_HASH};
    use rocksdb::ColumnFamilyDescriptor;
    use serde_json::json;
    use tempfile::TempDir;

    fn fixture() -> (TempDir, String, String) {
        let dir = tempfile::tempdir().unwrap();
        let mut opts = Options::default();
        opts.create_if_missing(true);
        opts.create_missing_column_families(true);
        let db = DB::open_cf_descriptors(
            &opts,
            dir.path(),
            vec![ColumnFamilyDescriptor::new(BLOCKS_CF, Options::default())],
        )
        .unwrap();
        let cf = db.cf_handle(BLOCKS_CF).unwrap();

        let first = "aaaaaaaa11111111111111111111111111111111111111111111111111111111".to_owned();
        let second = "bbbbbbbb22222222222222222222222222222222222222222222222222222222".to_owned();
        let create = LedgerEntry::AccountCreate {
            account: "josh".into(), keys: BTreeMap::from([("posting".into(), first.clone())]),
            chain_proofs: vec![], epoch: 2, funded_by: None, machine_fingerprint: None,
        };
        let update = LedgerEntry::AccountUpdateKey {
            account: "josh".into(), role: "posting".into(), new_public_key: second.clone(),
            epoch: 7, signed_by: "josh".into(),
        };
        let secret_bearing_noise = json!({
            "type": "NOT_A_LEDGER_ENTRY", "signature": "PRIVATE-SIGNATURE-MUST-NOT-LEAK",
            "wallet_password": "WALLET-PASSWORD-MUST-NOT-LEAK", "private_key": "PRIVATE-KEY-MUST-NOT-LEAK"
        });
        for (height, entries) in [(2_u64, vec![serde_json::to_value(create).unwrap()]),
                                  (7, vec![secret_bearing_noise, serde_json::to_value(update).unwrap()])] {
            let mut header = BlockHeader::new(height as u32, ZERO_HASH, ZERO_HASH);
            header.timestamp = height;
            let block = Block { header, payload: json!({"ledger_entries": entries, "epoch": height}) };
            db.put_cf(&cf, height.to_be_bytes(), block.to_bytes()).unwrap();
        }
        drop(db);
        (dir, first, second)
    }

    #[test]
    fn deterministic_history_reconstructs_old_and_new_fingerprints() {
        let (dir, first, second) = fixture();
        let targets = BTreeSet::from(["josh".to_owned()]);
        let a = scan_offline_chain(dir.path(), &targets).unwrap();
        let b = scan_offline_chain(dir.path(), &targets).unwrap();
        assert_eq!(a, b);
        assert_eq!(a.len(), 2);
        assert_eq!(a[0].old_public_key_fingerprint, "EMPTY");
        assert_eq!(a[0].new_public_key_fingerprint, &first[..8]);
        assert_eq!(a[1].old_public_key_fingerprint, &first[..8]);
        assert_eq!(a[1].new_public_key_fingerprint, &second[..8]);
        assert_eq!(a[1].block_height, 7);
        assert_eq!(a[1].epoch, 7);
    }

    #[test]
    fn output_is_allowlisted_and_redacts_full_entries_and_key_material() {
        let (dir, first, second) = fixture();
        let rows = scan_offline_chain(dir.path(), &BTreeSet::from(["josh".to_owned()])).unwrap();
        let output = rows_as_json_lines(&rows).unwrap();
        for forbidden in [first, second, "signed_by".into(), "signature".into(),
            "PRIVATE-SIGNATURE-MUST-NOT-LEAK".into(), "WALLET-PASSWORD-MUST-NOT-LEAK".into(),
            "PRIVATE-KEY-MUST-NOT-LEAK".into()] {
            assert!(!output.contains(&forbidden), "leaked forbidden value: {forbidden}");
        }
        let value: serde_json::Value = serde_json::from_str(output.lines().next().unwrap()).unwrap();
        let keys: BTreeSet<_> = value.as_object().unwrap().keys().cloned().collect();
        assert_eq!(keys, BTreeSet::from([
            "account", "role", "old_public_key_fingerprint", "new_public_key_fingerprint",
            "block_height", "epoch", "entry_type", "public_entry_hash",
        ].map(str::to_owned)));
    }

    #[test]
    fn requires_explicit_existing_path_and_nonempty_targets() {
        let no_accounts = scan_offline_chain(Path::new("/path/that/must/not/exist"), &BTreeSet::new());
        assert!(no_accounts.unwrap_err().to_string().contains("target account"));
        let targets = BTreeSet::from(["josh".to_owned()]);
        let missing = scan_offline_chain(Path::new("/path/that/must/not/exist"), &targets);
        assert!(missing.unwrap_err().to_string().contains("not an existing directory"));
    }
}

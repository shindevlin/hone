use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::path::Path;
use tracing::{info, warn};
use hone_types::{LedgerEntry, EPOCH_MS};

use crate::chain::Chain;
use crate::net::NetCmd;
use crate::storage_useful as useful;
use crate::utils::now_ms;

pub async fn run_storage_node(
    chain:             Arc<Chain>,
    account:           String,
    data_dir:          std::path::PathBuf,
    genesis_ts:        u64,
    cmd_tx:            tokio::sync::mpsc::Sender<NetCmd>,
    git_serve_queries: Arc<std::sync::atomic::AtomicUsize>,
    peers:             Vec<String>,
) {
    let http = reqwest::Client::builder().timeout(Duration::from_secs(20)).build().unwrap_or_default();
    info!("storage node started: account={}", account);

    let elapsed = now_ms().saturating_sub(genesis_ts);
    let mut last_epoch = elapsed / EPOCH_MS;

    loop {
        tokio::time::sleep(Duration::from_secs(5)).await;

        let elapsed = now_ms().saturating_sub(genesis_ts);
        let epoch = elapsed / EPOCH_MS;
        if epoch <= last_epoch { continue; }
        last_epoch = epoch;

        if useful::active(epoch) {
            if let Err(e) = useful_tick(&chain, &account, &cmd_tx, &http, &peers).await { warn!("storage: {e}"); }
            continue;
        }

        let bytes_proven = dir_size_bytes(&data_dir);
        // Consume git serve query count for this epoch.
        let git_queries = git_serve_queries.swap(0, Ordering::Relaxed) as u64;

        // Tier is derived from bytes proven: <10GB=1, 10-100GB=2, ≥100GB=3.
        let bytes_gb = bytes_proven / (1024 * 1024 * 1024);
        let tier: u8 = if bytes_gb >= 100 { 3 } else if bytes_gb >= 10 { 2 } else { 1 };

        let entry = LedgerEntry::StorageHeartbeat {
            node_id:            account.clone(),
            epoch,
            bytes_proven,
            query_count:        git_queries,
            challenge_response: None,
            tier:               Some(tier),
            signed_by:          account.clone(),
        };

        // Signed and queued for consensus — NOT applied locally. A local apply put the
        // storage_beat row on this node only, so each node paid the storage pool to itself.
        if let Err(e) = crate::local_submit::submit_own(&chain, &cmd_tx, &entry).await {
            warn!("storage: heartbeat not submitted epoch {}: {}", epoch, e);
            continue;
        }

        info!("storage: heartbeat epoch {} bytes={} git_queries={}", epoch, bytes_proven, git_queries);
    }
}

/// One epoch of the storage role after STORAGE_USEFUL_EPOCH: join, hold the assigned
/// pieces, answer this window's challenge.
async fn useful_tick(chain: &Arc<Chain>, me: &str, cmd_tx: &tokio::sync::mpsc::Sender<NetCmd>,
    http: &reqwest::Client, peers: &[String]) -> anyhow::Result<()> {
    if !useful::staked(chain, me) {
        anyhow::bail!("'{me}' earns nothing: the storage role needs {} HONE staked", useful::MIN_STAKE / hone_types::HUNITS_PER_HONE);
    }
    let next = crate::setcert_apply::applied_upto(chain) + 1;
    let (w, at) = (next / useful::WINDOW, next % useful::WINDOW);
    let cap = std::env::var("HONE_STORAGE_CAP_GB").ok().and_then(|v| v.parse::<u64>().ok()).unwrap_or(10) * 1_000_000_000;
    // Spread the work, leave time for the entry to be certified, retry every 10 epochs.
    let slot = at % 10 == 5 && at < useful::WINDOW - 10;
    let mut entry = LedgerEntry::StorageProof {
        node_id: me.into(), window: w, cap_bytes: cap, segment: 0, index: 0, chunk_b64: String::new(),
        path: vec![], seen: vec![], epoch: chain.current_epoch(), signed_by: me.into(),
    };
    if useful::enrolled(chain, me).is_none() {
        if slot {
            if let LedgerEntry::StorageProof { seen, .. } = &mut entry { *seen = ask_seen(me, http, peers, w).await; }
            crate::local_submit::submit_own(chain, cmd_tx, &entry).await?;
        }
        return Ok(());
    }
    let Some(win) = useful::window(chain, w) else { return Ok(()) };
    let mut fetched = 0;
    let mut missing: Vec<_> = useful::my_segments(chain, &win, me).into_iter().filter(|s| !useful::on_disk(s.seg)).collect();
    // Start somewhere else each time, so pieces no peer has cannot block the others.
    if !missing.is_empty() { let n = missing.len(); missing.rotate_left(next as usize % n); }
    for s in missing {
        if let Some(b) = useful::load(chain, s.seg) { useful::save(chain, s.seg, &b)?; continue; }
        if fetched == 4 { break; }
        fetched += 1;
        fetch(chain, http, peers, s.seg).await;
    }
    if !slot { return Ok(()); }
    let Some(c) = win.calls.get(me).filter(|_| !useful::passed(chain, w, me)) else {
        if !useful::noted(chain, me, w) {   // the daily check-in: same entry as joining
            let notes = ask_seen(me, http, peers, w).await;
            if notes.is_empty() { return Ok(()); }
            if let LedgerEntry::StorageProof { seen, .. } = &mut entry { *seen = notes; }
            crate::local_submit::submit_own(chain, cmd_tx, &entry).await?;
        }
        return Ok(());
    };
    let bytes = useful::load(chain, c.segment).ok_or_else(|| anyhow::anyhow!("challenged on segment {} but do not hold it", c.segment))?;
    let (chunk, proof) = useful::answer(&bytes, c.index).ok_or_else(|| anyhow::anyhow!("no chunk {}", c.index))?;
    if let LedgerEntry::StorageProof { segment, index, chunk_b64, path, seen, .. } = &mut entry {
        *seen = ask_seen(me, http, peers, w).await;
        (*segment, *index, *chunk_b64, *path) = (c.segment, c.index, chunk, proof);
    }
    crate::local_submit::submit_own(chain, cmd_tx, &entry).await?;
    info!("storage: answered window {w}: segment {} chunk {}/{} ({} bytes held)", c.segment, c.index, c.chunks, c.held);
    Ok(())
}

/// Ask peers which connection they see this node on (storage_useful::see).
async fn ask_seen(me: &str, http: &reqwest::Client, peers: &[String], w: u64) -> Vec<hone_types::StorageSeen> {
    let mut out: Vec<hone_types::StorageSeen> = vec![];
    for p in peers {
        if out.len() == useful::MAX_SEEN { break; }
        let Ok(r) = http.get(format!("{p}/api/storage/useful/{me}")).send().await else { continue };
        let Ok(v) = r.json::<serde_json::Value>().await else { continue };
        let Ok(s) = serde_json::from_value::<hone_types::StorageSeen>(v["seen"].clone()) else { continue };
        if s.window == w && s.node == me && !out.iter().any(|o| o.observer == s.observer) { out.push(s); }
    }
    out
}

/// Get a piece from the first peer that has it.
async fn fetch(chain: &Chain, http: &reqwest::Client, peers: &[String], s: u64) {
    for p in peers {
        let Ok(r) = http.get(format!("{p}/api/storage/segment/{s}")).send().await else { continue };
        if !r.status().is_success() { continue; }
        let Ok(b) = r.bytes().await else { continue };
        match useful::save(chain, s, &b) { Ok(()) => return, Err(e) => warn!("storage: {p}: {e}") }
    }
    warn!("storage: no peer has segment {s}");
}

fn dir_size_bytes(path: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(path) else { return 0 };
    let mut total = 0u64;
    for entry in entries.flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_file() {
            total += meta.len();
        } else if meta.is_dir() {
            total += dir_size_bytes(&entry.path());
        }
    }
    total
}

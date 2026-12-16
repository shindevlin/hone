use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};
use std::sync::atomic::Ordering;
use std::time::Duration;
use std::path::Path;
use tracing::{info, warn};
use hone_types::{LedgerEntry, StorageReceipt, EPOCH_MS};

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
        path: vec![], receipts: vec![], epoch: chain.current_epoch(), signed_by: me.into(),
    };
    if useful::enrolled(chain, me).is_none() {
        if slot { crate::local_submit::submit_own(chain, cmd_tx, &entry).await?; }
        return Ok(());
    }
    let Some(win) = useful::window(chain, w) else { return Ok(()) };
    let mut fetched = 0;
    for s in useful::my_segments(chain, &win, me) {
        if useful::on_disk(s.seg) { continue; }
        if let Some(b) = useful::load(chain, s.seg) { useful::save(chain, s.seg, &b)?; continue; }
        if fetched == 4 { break; }
        fetched += 1;
        fetch(chain, me, http, peers, s.seg, w).await;
    }
    if !slot || useful::passed(chain, w, me) { return Ok(()); }
    let Some(c) = useful::challenge(chain, &win, me) else { return Ok(()) };
    let bytes = useful::load(chain, c.segment).ok_or_else(|| anyhow::anyhow!("challenged on segment {} but do not hold it", c.segment))?;
    let (chunk, proof) = useful::answer(&bytes, c.index).ok_or_else(|| anyhow::anyhow!("no chunk {}", c.index))?;
    if let LedgerEntry::StorageProof { segment, index, chunk_b64, path, receipts, .. } = &mut entry {
        (*segment, *index, *chunk_b64, *path) = (c.segment, c.index, chunk, proof);
        *receipts = RECEIPTS.lock().unwrap().values().filter(|r| r.window + 1 == w).take(useful::MAX_RECEIPTS).cloned().collect();
    }
    crate::local_submit::submit_own(chain, cmd_tx, &entry).await?;
    info!("storage: answered window {w}: segment {} chunk {}/{} ({} bytes held)", c.segment, c.index, c.chunks, c.held);
    Ok(())
}

/// Get a piece from the first peer that has it, and thank that peer with a receipt.
async fn fetch(chain: &Chain, me: &str, http: &reqwest::Client, peers: &[String], s: u64, w: u64) {
    for p in peers {
        let Ok(r) = http.get(format!("{p}/api/storage/segment/{s}")).send().await else { continue };
        if !r.status().is_success() { continue; }
        let server = r.headers().get("x-hone-node").and_then(|v| v.to_str().ok()).unwrap_or("").to_owned();
        let Ok(b) = r.bytes().await else { continue };
        if let Err(e) = useful::save(chain, s, &b) { warn!("storage: {p}: {e}"); continue; }
        if let Some(rc) = receipt(chain, me, &server, w, b.len() as u64) {
            let _ = http.post(format!("{p}/api/storage/receipt")).json(&rc).send().await;
        }
        return;
    }
    warn!("storage: no peer has segment {s}");
}

/// Receipts peers gave this node, newest total per (requester, window).
static RECEIPTS: Mutex<BTreeMap<(String, u64), StorageReceipt>> = Mutex::new(BTreeMap::new());
/// Bytes this node got from each server per window (a receipt carries the running total).
static GOT: Mutex<BTreeMap<(String, u64), u64>> = Mutex::new(BTreeMap::new());

/// Sign "server gave me this many bytes in window w", running total.
pub fn receipt(chain: &Chain, me: &str, server: &str, w: u64, bytes: u64) -> Option<StorageReceipt> {
    if server.is_empty() || useful::owner_of(server) == useful::owner_of(me) { return None; }
    let total = {
        let mut g = GOT.lock().unwrap();
        g.retain(|(_, x), _| x + 2 > w);
        let t = g.entry((server.to_owned(), w)).or_default();
        *t += bytes;
        *t
    };
    let mut r = StorageReceipt { server: server.into(), requester: me.into(), window: w, bytes: total, sig: String::new() };
    r.sig = crate::local_submit::sign_bytes(useful::receipt_message(&chain.chain_id, &r).as_bytes())?;
    Some(r)
}

/// Keep a receipt a peer sent, if it is for this node and checks out.
pub fn accept_receipt(chain: &Chain, me: &str, r: StorageReceipt) -> anyhow::Result<()> {
    anyhow::ensure!(r.server == me, "receipt is for '{}'", r.server);
    let win = useful::window(chain, r.window).ok_or_else(|| anyhow::anyhow!("unknown window"))?;
    anyhow::ensure!(useful::receipt_ok(chain, &win, &r), "receipt does not verify");
    let mut m = RECEIPTS.lock().unwrap();
    m.retain(|(_, x), _| x + 2 > r.window);
    let k = (r.requester.clone(), r.window);
    if m.get(&k).map_or(true, |o| o.bytes < r.bytes) { m.insert(k, r); }
    Ok(())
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

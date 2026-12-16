//! Pay for storage that is proven useful (Josh, 2026-12-16), gated by STORAGE_USEFUL_EPOCH.
//!
//! Before the gate nothing here runs. From the gate on, free or advertised space earns
//! nothing and the self-reported StorageHeartbeat is refused. What earns is chain history:
//!
//! 1. ANCHOR. Every node applies the same certified bodies in the same order
//!    (setcert_apply::apply_final), so every node derives the same Merkle root for each
//!    SEG_EPOCHS-long segment. Proofs are checked against that root, never against a root
//!    the prover supplies. Signatures are not part of a segment (they are outside the
//!    certified entry hash, so two honest nodes may hold different ones).
//! 2. ASSIGN. Each segment wants COPIES copies held by different operators. An operator is
//!    the owner part of `owner@<device key>`: ten devices of one owner share the pieces and
//!    count as ONE copy. Assignment is by hash and stays put when the network grows.
//! 3. CHALLENGE. Once per window the chain picks one chunk of one assigned segment, from a
//!    beacon nobody knows before the window starts. The answer is the chunk itself plus its
//!    Merkle path. No answer, no pay: a node holding half its pieces passes half the time,
//!    so pay tracks what is really held.
//! 4. NEED. A pass is worth more when few operators hold the challenged segment.
//! 5. SERVE. Receipts signed by a different, active operator add at most SERVE_CAP_PCT.
//!
//! Proof bytes live on chain, so at most about CALLS_PER_WINDOW nodes are challenged per
//! window; a pass is scaled up to match, which keeps expected pay the same.
//!
//! Known limit: a node may fetch the chunk from another holder inside the window. The rule
//! proves the piece is retrievable through this node, not that it sits on its own disk.

use std::collections::BTreeMap;

use anyhow::{bail, ensure, Result};
use base64::Engine as _;
use hone_types::{LedgerEntry, StorageReceipt, CALIBRATION_STORAGE};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::chain::Chain;
use crate::store::{build_merkle_tree, merkle_leaf, merkle_node, merkle_proof_path};

/// One segment = one hour of certified entries.
pub const SEG_EPOCHS: u64 = 120;
/// One challenge window = one hour.
pub const WINDOW: u64 = 120;
pub const CHUNK: usize = 1024;
/// Copies of each segment wanted, each with a different operator.
pub const COPIES: u64 = 10;
/// Most a rare piece can be worth, in thousandths of a well-covered one.
pub const NEED_MAX: u64 = 4_000;
pub const NEED_MIN: u64 = 250;
pub const CALLS_PER_WINDOW: u64 = 48;
pub const SERVE_CAP_PCT: u64 = 25;
pub const MAX_RECEIPTS: usize = 16;
/// 20 HONE on the `storage` role (design 2026-11-09 section 3).
pub const MIN_STAKE: u64 = 20 * hone_types::HUNITS_PER_HONE;
/// A holder that passes nothing for this long is dropped and its pieces count as missing.
pub const QUIET_EPOCHS: u64 = 5_760;
/// A holder that never passed gets only this fraction of it, and whoever is dropped waits
/// QUIET_EPOCHS before joining again: idle stake cannot pose as a copy.
pub const PROBATION: u64 = 12;

pub fn activation() -> u64 {
    #[cfg(test)]
    if let Some(v) = TEST_EPOCH.with(|c| c.get()) { return v; }
    hone_types::STORAGE_USEFUL_EPOCH
}
#[cfg(test)]
thread_local! { pub static TEST_EPOCH: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) }; }
pub fn active(epoch: u64) -> bool { epoch >= activation() }

pub fn owner_of(node: &str) -> &str { hone_types::parse_device_clock_id(node).map(|(o, _)| o).unwrap_or(node) }

// ── State ─────────────────────────────────────────────────────────────────────

/// Running accumulator. `upto` makes re-running an epoch after a crash a no-op.
#[derive(Default, Serialize, Deserialize)]
struct Acc { upto: u64, beacon: String, start: u64, bytes: u64, leaves: Vec<String>, total: u64 }

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Seg { pub seg: u64, pub root: String, pub chunks: u64, pub bytes: u64 }

/// Everything a window's assignments and challenges depend on, frozen when it opens.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Win {
    pub window: u64,
    pub seed: String,
    /// Bytes of all sealed segments.
    pub total: u64,
    /// operator -> device -> declared cap in bytes
    pub ops: BTreeMap<String, BTreeMap<String, u64>>,
}

const ACC: &str = "stor:acc";
fn seg_key(s: u64) -> String { format!("stor:seg:{s:010}") }
fn win_key(w: u64) -> String { format!("stor:win:{w}") }
fn node_key(n: &str) -> String { format!("stor:node:{n}") }
fn pass_prefix(w: u64) -> String { format!("stor:pass:{w}:") }

fn get<T: serde::de::DeserializeOwned>(chain: &Chain, k: &str) -> Option<T> {
    chain.store.state_get(k).and_then(|b| serde_json::from_slice(&b).ok())
}
fn put<T: Serialize>(chain: &Chain, k: &str, v: &T) -> Result<()> { chain.store.state_set(k, &serde_json::to_vec(v)?)?; Ok(()) }

pub fn segment(chain: &Chain, s: u64) -> Option<Seg> { get(chain, &seg_key(s)) }
pub fn window(chain: &Chain, w: u64) -> Option<Win> { get(chain, &win_key(w)) }
pub fn passed(chain: &Chain, w: u64, node: &str) -> bool { chain.store.state_get(&format!("{}{node}", pass_prefix(w))).is_some() }
pub fn enrolled(chain: &Chain, node: &str) -> Option<u64> {
    get::<serde_json::Value>(chain, &node_key(node)).filter(|v| v["out"].is_null()).and_then(|v| v["cap"].as_u64())
}
fn segments(chain: &Chain) -> Vec<Seg> {
    chain.store.state_scan_prefix("stor:seg:").into_iter().filter_map(|(_, v)| serde_json::from_slice(&v).ok()).collect()
}

pub fn stake(chain: &Chain, node: &str) -> u64 {
    chain.store.state_scan_prefix(&format!("role_stake:storage:{node}:")).into_iter()
        .filter_map(|(_, v)| serde_json::from_slice::<serde_json::Value>(&v).ok()?["amount"].as_u64())
        .fold(0, u64::saturating_add)
}
pub fn staked(chain: &Chain, node: &str) -> bool { stake(chain, node) >= MIN_STAKE }

// ── 1. Anchor ─────────────────────────────────────────────────────────────────

/// The bytes one epoch adds to its segment: one JSON line, entries in applied order.
/// JSON escapes newlines, so a segment splits back into epochs at '\n'.
pub fn epoch_blob<'a>(t: u64, entries: impl Iterator<Item = &'a LedgerEntry>) -> Vec<u8> {
    let rows: Vec<String> = entries.map(|e| serde_json::to_string(e).unwrap_or_default()).collect();
    format!("{{\"epoch\":{t},\"entries\":[{}]}}\n", rows.join(",")).into_bytes()
}

/// Chunks never span epochs, so the root can be built epoch by epoch.
pub fn chunks(seg_bytes: &[u8]) -> Vec<&[u8]> {
    seg_bytes.split_inclusive(|b| *b == b'\n').flat_map(|l| l.chunks(CHUNK)).collect()
}
fn leaf(index: u64, chunk: &[u8]) -> [u8; 32] { merkle_leaf(&index.to_be_bytes(), chunk) }
fn root_of(leaves: &[[u8; 32]]) -> String {
    build_merkle_tree(leaves).last().map(|l| hex::encode(l[0])).unwrap_or_default()
}
fn leaves_of(seg_bytes: &[u8]) -> Vec<[u8; 32]> {
    chunks(seg_bytes).iter().enumerate().map(|(i, c)| leaf(i as u64, c)).collect()
}
/// Do these bytes match the root the chain computed?
pub fn bytes_match(seg: &Seg, b: &[u8]) -> bool { b.len() as u64 == seg.bytes && root_of(&leaves_of(b)) == seg.root }

/// Called for every certified epoch, in order, before its entries apply.
pub fn on_certified<'a>(chain: &Chain, t: u64, content_hash: &str, entries: impl Iterator<Item = &'a LedgerEntry>) {
    if !active(t) { return; }
    if let Err(e) = certified(chain, t, content_hash, entries) { tracing::error!("[storage] epoch {t}: {e}"); }
}

fn certified<'a>(chain: &Chain, t: u64, content_hash: &str, entries: impl Iterator<Item = &'a LedgerEntry>) -> Result<()> {
    let mut a: Acc = get(chain, ACC).unwrap_or_default();
    if a.upto >= t && a.upto != 0 { return Ok(()); }
    a.upto = t;
    a.beacon = hex::encode(Sha256::digest(format!("hone-storage-beacon:{}:{t}:{content_hash}", a.beacon)));
    if a.leaves.is_empty() { a.start = t; }
    let blob = epoch_blob(t, entries);
    for c in blob.chunks(CHUNK) { a.leaves.push(hex::encode(leaf(a.leaves.len() as u64, c))); }
    a.bytes += blob.len() as u64;
    if (t + 1) % SEG_EPOCHS == 0 {
        let s = t / SEG_EPOCHS;
        // A first segment that started part-way (gate not on a boundary) is not anchored.
        if a.start == s * SEG_EPOCHS {
            let leaves: Vec<[u8; 32]> = a.leaves.iter()
                .filter_map(|h| hex::decode(h).ok()?.try_into().ok()).collect();
            put(chain, &seg_key(s), &Seg { seg: s, root: root_of(&leaves), chunks: leaves.len() as u64, bytes: a.bytes })?;
            a.total += a.bytes;
        }
        a.leaves.clear();
        a.bytes = 0;
    }
    if (t + 1) % WINDOW == 0 { open_window(chain, (t + 1) / WINDOW, &a)?; }
    put(chain, ACC, &a)
}

fn open_window(chain: &Chain, w: u64, a: &Acc) -> Result<()> {
    // Called nodes refresh `last`; with many nodes a call comes rarely, so wait longer.
    let n = window(chain, w - 1).map(|p| p.ops.values().map(|d| d.len() as u64).sum::<u64>()).unwrap_or(0);
    let quiet = QUIET_EPOCHS.max(4 * WINDOW * n / CALLS_PER_WINDOW);
    let mut win = Win { window: w, seed: a.beacon.clone(), total: a.total, ops: BTreeMap::new() };
    for (k, v) in chain.store.state_scan_prefix("stor:node:") {
        let node = &k["stor:node:".len()..];
        let v: serde_json::Value = serde_json::from_slice(&v)?;
        let allowed = if v["ok"] == true { quiet } else { quiet / PROBATION };
        if let Some(out) = v["out"].as_u64() {
            if out + QUIET_EPOCHS <= w * WINDOW { chain.store.state_delete(&k)?; }
        } else if v["last"].as_u64().unwrap_or(0).saturating_add(allowed) < w * WINDOW {
            put(chain, &k, &serde_json::json!({ "out": w * WINDOW }))?;
        } else if staked(chain, node) {
            win.ops.entry(owner_of(node).to_owned()).or_default().insert(node.to_owned(), v["cap"].as_u64().unwrap_or(0));
        }
    }
    put(chain, &win_key(w), &win)?;
    // Rewards read window w-1 only; keep a few more for the status page.
    if w >= 4 {
        chain.store.state_delete(&win_key(w - 4))?;
        for (k, _) in chain.store.state_scan_prefix(&pass_prefix(w - 4)) { chain.store.state_delete(&k)?; }
    }
    Ok(())
}

// ── 2. Assign (pure) ──────────────────────────────────────────────────────────

fn h64(tag: &str, a: &str, b: &str) -> u64 {
    let d = Sha256::digest(format!("hone-storage:{tag}:{a}:{b}"));
    u64::from_be_bytes(d[..8].try_into().unwrap())
}

/// True with probability num/den, decided by the hash. Raising the odds never un-picks.
fn picked(h: u64, num: u64, den: u64) -> bool { (h as u128) * (den as u128) < (num as u128) << 64 }

/// The device of `owner` that should hold segment `s`, if the operator should hold it at all.
fn holder<'a>(win: &'a Win, s: u64, owner: &str) -> Option<&'a str> {
    let (owner, devs) = win.ops.get_key_value(owner)?;
    let (n, sid) = (win.ops.len() as u64, s.to_string());
    if n > COPIES && !picked(h64("op", &sid, owner), COPIES, n) { return None; }
    let (node, cap) = devs.iter().max_by_key(|(d, _)| h64("dev", &sid, d))?;
    // A device never has to hold more than the space its owner offered.
    let load = (win.total as u128 * COPIES.min(n) as u128 / n as u128 / devs.len() as u128) as u64;
    if *cap < load && !picked(h64("cap", &sid, node), *cap, load) { return None; }
    Some(node)
}
pub fn assigned(win: &Win, s: u64, node: &str) -> bool { holder(win, s, owner_of(node)) == Some(node) }

/// Worth of a segment in thousandths: COPIES / operators holding it, within bounds.
pub fn need(win: &Win, s: u64) -> u64 {
    let copies = win.ops.keys().filter(|o| holder(win, s, o).is_some()).count() as u64;
    (1_000 * COPIES / copies.max(1)).clamp(NEED_MIN, NEED_MAX)
}

// ── 3. Challenge ──────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Challenge { pub segment: u64, pub index: u64, pub root: String, pub chunks: u64, /// bytes assigned to the node
    pub held: u64 }

fn node_count(win: &Win) -> u64 { win.ops.values().map(|d| d.len() as u64).sum() }

/// What `node` must answer in this window; None when it is not called or holds nothing.
// ponytail: walks every segment per proof (8,760 a year); index by operator if it shows up.
pub fn challenge(chain: &Chain, win: &Win, node: &str) -> Option<Challenge> {
    let n = node_count(win);
    if n > CALLS_PER_WINDOW && !picked(h64("call", &win.seed, node), CALLS_PER_WINDOW, n) { return None; }
    let mine: Vec<Seg> = segments(chain).into_iter()
        .filter(|s| (s.seg + 1) * SEG_EPOCHS <= win.window * WINDOW && assigned(win, s.seg, node)).collect();
    if mine.is_empty() { return None; }
    let s = &mine[(h64("seg", &win.seed, node) % mine.len() as u64) as usize];
    Some(Challenge { segment: s.seg, index: h64("idx", &win.seed, node) % s.chunks, root: s.root.clone(),
        chunks: s.chunks, held: mine.iter().map(|s| s.bytes).sum() })
}

/// The answer to a challenge, from the segment's bytes.
pub fn answer(seg_bytes: &[u8], index: u64) -> Option<(String, Vec<String>)> {
    let c = chunks(seg_bytes);
    let chunk = c.get(index as usize)?;
    let path = merkle_proof_path(&build_merkle_tree(&leaves_of(seg_bytes)), index as usize);
    Some((base64::engine::general_purpose::STANDARD.encode(chunk), path.iter().map(|(h, _)| hex::encode(h)).collect()))
}

fn proof_ok(c: &Challenge, chunk_b64: &str, path: &[String]) -> bool {
    if chunk_b64.len() > CHUNK.div_ceil(3) * 4 { return false; } // before any work on it
    let Ok(chunk) = base64::engine::general_purpose::STANDARD.decode(chunk_b64) else { return false };
    if chunk.is_empty() || chunk.len() > CHUNK { return false; }
    let depth = (64 - (c.chunks - 1).leading_zeros()) as usize;
    if path.len() != if c.chunks <= 1 { 0 } else { depth } { return false; }
    let (mut cur, mut i) = (leaf(c.index, &chunk), c.index);
    for p in path {
        let Some(sib) = hex::decode(p).ok().and_then(|b| <[u8; 32]>::try_from(b).ok()) else { return false };
        cur = if i % 2 == 0 { merkle_node(&cur, &sib) } else { merkle_node(&sib, &cur) };
        i /= 2;
    }
    hex::encode(cur) == c.root
}

// ── 5. Serve ──────────────────────────────────────────────────────────────────

pub fn receipt_message(chain_id: &str, r: &StorageReceipt) -> String {
    format!("hone-storage-receipt:{chain_id}:{}:{}:{}:{}", r.server, r.requester, r.window, r.bytes)
}
/// The requester's own node key: the key in a device seat id, or the registered clock key.
fn node_pubkey(chain: &Chain, node: &str) -> Option<String> {
    match hone_types::parse_device_clock_id(node) {
        Some((_, pk)) => Some(pk.to_owned()),
        None => get::<serde_json::Value>(chain, &format!("clock_reg:{node}"))?["pubkey"].as_str().map(str::to_owned),
    }
}
pub fn receipt_ok(chain: &Chain, win: &Win, r: &StorageReceipt) -> bool {
    let key = || -> Option<bool> {
        let pk: [u8; 32] = hex::decode(node_pubkey(chain, &r.requester)?).ok()?.try_into().ok()?;
        let sig: [u8; 64] = hex::decode(&r.sig).ok()?.try_into().ok()?;
        let vk = ed25519_dalek::VerifyingKey::from_bytes(&pk).ok()?;
        Some(vk.verify_strict(receipt_message(&chain.chain_id, r).as_bytes(), &ed25519_dalek::Signature::from_bytes(&sig)).is_ok())
    };
    owner_of(&r.server) != owner_of(&r.requester)
        && win.ops.get(owner_of(&r.requester)).is_some_and(|d| d.contains_key(&r.requester))
        && key().unwrap_or(false)
}

// ── Apply and score ───────────────────────────────────────────────────────────

/// Apply a STORAGE_PROOF at certified epoch `t`. With no chunk it only joins, changes the
/// offered space, or (cap 0) leaves. Authorisation is checked in tx.rs.
pub fn apply(chain: &Chain, entry: &LedgerEntry, t: u64) -> Result<()> {
    let LedgerEntry::StorageProof { node_id, window: w, cap_bytes, segment, index, chunk_b64, path, receipts, .. } = entry
        else { bail!("not a storage proof") };
    ensure!(active(t), "storage proofs are not active before epoch {}", activation());
    ensure!(staked(chain, node_id), "'{node_id}' needs {MIN_STAKE} hunits staked on the storage role");
    let known: Option<serde_json::Value> = get(chain, &node_key(node_id));
    if chunk_b64.is_empty() {
        let v = known.unwrap_or(serde_json::json!({ "last": t, "ok": false }));
        if let Some(out) = v["out"].as_u64() { bail!("'{node_id}' was dropped; it can join again from epoch {}", out + QUIET_EPOCHS); }
        if *cap_bytes == 0 {
            // Leaving is free for a node that did some work; otherwise it counts as a drop.
            if v["ok"] == true { chain.store.state_delete(&node_key(node_id))?; return Ok(()); }
            return put(chain, &node_key(node_id), &serde_json::json!({ "out": t }));
        }
        // `last` moves only on a pass, so re-sending this cannot keep an idle node listed.
        return put(chain, &node_key(node_id), &serde_json::json!({ "cap": cap_bytes, "last": v["last"], "ok": v["ok"] }));
    }
    ensure!(*w == t / WINDOW, "proof is for window {w}, this is window {}", t / WINDOW);
    ensure!(!passed(chain, *w, node_id), "'{node_id}' already answered window {w}");
    let win = window(chain, *w).ok_or_else(|| anyhow::anyhow!("window {w} is not open"))?;
    let c = challenge(chain, &win, node_id).ok_or_else(|| anyhow::anyhow!("'{node_id}' is not challenged in window {w}"))?;
    ensure!((*segment, *index) == (c.segment, c.index), "challenge is segment {} chunk {}", c.segment, c.index);
    ensure!(proof_ok(&c, chunk_b64, path), "chunk does not match the anchored root");

    let up = |v: u128| v * node_count(&win).max(CALLS_PER_WINDOW) as u128 / CALLS_PER_WINDOW as u128;
    let hold = up(c.held as u128 * need(&win, c.segment) as u128 / 1_000);
    ensure!(receipts.len() <= MAX_RECEIPTS, "at most {MAX_RECEIPTS} receipts");
    // ponytail: receipts of a window in which the server is not called are lost (only once
    // more than CALLS_PER_WINDOW nodes exist); carry them over if serving pay matters then.
    let mut by: BTreeMap<&str, u64> = BTreeMap::new();
    for r in receipts {
        if r.server == *node_id && r.window + 1 == *w && receipt_ok(chain, &win, r) {
            let b = by.entry(&r.requester).or_default();
            *b = (*b).max(r.bytes);
        }
    }
    let served = by.values().fold(0u128, |a, b| a + *b as u128).min(hold * SERVE_CAP_PCT as u128 / 100);
    put(chain, &format!("{}{node_id}", pass_prefix(*w)), &serde_json::json!({
        "owner": owner_of(node_id), "held": up(c.held as u128) as u64, "score": (hold + served) as u64,
    }))?;
    let cap = if *cap_bytes > 0 { *cap_bytes } else { known.and_then(|v| v["cap"].as_u64()).unwrap_or(0) };
    put(chain, &node_key(node_id), &serde_json::json!({ "cap": cap, "last": t, "ok": true }))
}

/// Storage scores for paying `epoch` (from the last closed window), one row per operator,
/// and how full the lane is: proven copies against COPIES copies of all history, and never
/// against less than CALIBRATION_STORAGE, so a tiny history cannot drain the pool.
pub fn scores(chain: &Chain, epoch: u64) -> (Vec<(String, u64)>, u64, u64) {
    let Some(w) = (epoch / WINDOW).checked_sub(1) else { return (vec![], 0, CALIBRATION_STORAGE) };
    let (mut by, mut held) = (BTreeMap::<String, u64>::new(), 0u64);
    for (_, v) in chain.store.state_scan_prefix(&pass_prefix(w)) {
        let Ok(v) = serde_json::from_slice::<serde_json::Value>(&v) else { continue };
        let (Some(o), Some(s)) = (v["owner"].as_str(), v["score"].as_u64()) else { continue };
        let e = by.entry(o.to_owned()).or_default();
        *e = e.saturating_add(s);
        held = held.saturating_add(v["held"].as_u64().unwrap_or(0));
    }
    let total = window(chain, w).map(|x| x.total).unwrap_or(0);
    (by.into_iter().filter(|(_, s)| *s > 0).collect(), held, CALIBRATION_STORAGE.max(total.saturating_mul(COPIES)))
}

// ── Holding pieces on disk (local, not consensus) ─────────────────────────────

fn dir() -> Option<std::path::PathBuf> { crate::state_healer::DATA_DIR.get().map(|d| std::path::Path::new(d).join("history")) }
fn path_of(s: u64) -> Option<std::path::PathBuf> { dir().map(|d| d.join(format!("{s:010}.jsonl"))) }

/// A segment's bytes: from disk, else rebuilt from the certified sets kept for 24 h.
/// Always checked against the anchored root.
pub fn load(chain: &Chain, s: u64) -> Option<Vec<u8>> {
    let seg = segment(chain, s)?;
    if let Some(b) = path_of(s).and_then(|p| std::fs::read(p).ok()) {
        if bytes_match(&seg, &b) { return Some(b); }
        tracing::warn!("[storage] segment {s} on disk is damaged, fetching it again");
    }
    let mut out = Vec::with_capacity(seg.bytes as usize);
    for t in s * SEG_EPOCHS..(s + 1) * SEG_EPOCHS {
        let es: Vec<LedgerEntry> = crate::setcert_apply::kept_set(chain, t)?.into_iter()
            .filter_map(|r| serde_json::from_value(r["entry"].clone()).ok()).collect();
        out.extend(epoch_blob(t, es.iter()));
    }
    bytes_match(&seg, &out).then_some(out)
}
pub fn on_disk(s: u64) -> bool { path_of(s).is_some_and(|p| p.exists()) }
/// Keep a verified segment. Written to a side file first, so a crash leaves no half piece.
pub fn save(chain: &Chain, s: u64, b: &[u8]) -> Result<()> {
    let seg = segment(chain, s).ok_or_else(|| anyhow::anyhow!("unknown segment {s}"))?;
    ensure!(bytes_match(&seg, b), "segment {s} does not match the anchored root");
    let p = path_of(s).ok_or_else(|| anyhow::anyhow!("no data folder"))?;
    std::fs::create_dir_all(p.parent().unwrap())?;
    let tmp = p.with_extension("part");
    std::fs::write(&tmp, b)?;
    std::fs::rename(&tmp, &p)?;
    Ok(())
}
/// Segments assigned to `node` in the current window, newest first.
pub fn my_segments(chain: &Chain, win: &Win, node: &str) -> Vec<Seg> {
    let mut v: Vec<Seg> = segments(chain).into_iter().filter(|s| assigned(win, s.seg, node)).collect();
    v.reverse();
    v
}

#[cfg(test)]
#[path = "storage_useful_tests.rs"]
mod tests;

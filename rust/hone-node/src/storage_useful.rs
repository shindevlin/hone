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
//! 2. ASSIGN. Each segment wants COPIES copies in different places. Devices of one owner, and
//!    owners behind one internet connection, form one group: they share the pieces and count
//!    as ONE copy (see `groups`). Assignment is by hash and stays put when the network grows.
//! 3. CHALLENGE. Once per window the chain picks one chunk of one assigned segment, from a
//!    beacon nobody knows before the window starts. The answer is the chunk itself plus its
//!    Merkle path. No answer, no pay: a node holding half its pieces passes half the time,
//!    so pay tracks what is really held.
//! 4. NEED. A pass is worth more when few groups hold the challenged segment.
//!
//! Serving data to others is not paid: two friends can sign each other any number, so nothing
//! on chain could tell real serving from made-up serving.
//!
//! Proof bytes live on chain, so at most about CALLS_PER_WINDOW nodes are challenged per
//! window; a pass is scaled up to match, which keeps expected pay the same.
//!
//! Known limit: a node may fetch the chunk from another holder inside the window. The rule
//! proves the piece is retrievable through this node, not that it sits on its own disk.

use std::collections::BTreeMap;

use anyhow::{bail, ensure, Result};
use base64::Engine as _;
use hone_types::{LedgerEntry, StorageSeen, CALIBRATION_STORAGE, STORAGE_OBSERVERS};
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
pub const MAX_SEEN: usize = 3;
/// Connection tags are made with a new key every this many windows (one day).
pub const NET_PERIOD: u64 = 24;
/// The tag for "on my own network" (a private address, or no address the observer trusts).
pub const LOCAL_TAG: &str = "00000000000000000000000000000000";
/// 20 HONE on the `storage` role (design 2026-11-09 section 3).
pub const MIN_STAKE: u64 = 20 * hone_types::HUNITS_PER_HONE;
/// Calls missed in a row before a holder is dropped and its pieces count as missing: about a
/// day for one that never passed, two days otherwise (a phone answers only on its charger).
/// Only missed calls count, so a holder nobody asked is never dropped.
pub const MISSES_NEW: u64 = 24;
pub const MISSES: u64 = 48;
/// After being dropped, wait this long to join again; after any exit, the stake stays locked
/// this long, so one stake cannot walk from account to account.
pub const COOLDOWN: u64 = 5_760;
/// Epochs the raw history stays in the store, to cut pieces from.
const BLOB_KEEP: u64 = 2_880;

pub fn activation() -> u64 {
    #[cfg(test)]
    if let Some(v) = TEST_EPOCH.with(|c| c.get()) { return v; }
    hone_types::STORAGE_USEFUL_EPOCH
}
#[cfg(test)]
thread_local! { pub static TEST_EPOCH: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) }; }
pub fn active(epoch: u64) -> bool { epoch >= activation() }

/// Before the gate no proof may enter the pool: nodes on an older build cannot read one, and
/// would halt on a certified set that holds it.
pub fn admissible(chain: &Chain, e: &LedgerEntry) -> bool {
    !matches!(e, LedgerEntry::StorageProof { .. }) || active(chain.current_epoch())
}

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
    /// group -> device -> declared cap in bytes
    pub ops: BTreeMap<String, BTreeMap<String, u64>>,
    /// Who must answer what. Worked out once, so checking a proof costs next to nothing.
    #[serde(default)]
    pub calls: BTreeMap<String, Challenge>,
}

const ACC: &str = "stor:acc";
fn seg_key(s: u64) -> String { format!("stor:seg:{s:010}") }
fn win_key(w: u64) -> String { format!("stor:win:{w}") }
fn blob_key(t: u64) -> String { format!("stor:blob:{t:012}") }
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

/// What the owner set aside for this device. Other people's stake neither counts nor gets locked.
/// Names may contain ':', so two rows can share a key; the row says which node it is for.
pub fn stake(chain: &Chain, node: &str) -> u64 {
    get::<serde_json::Value>(chain, &format!("role_stake:storage:{node}:{}", owner_of(node)))
        .filter(|v| v["node"] == node).and_then(|v| v["amount"].as_u64()).unwrap_or(0)
}
pub fn staked(chain: &Chain, node: &str) -> bool { stake(chain, node) >= MIN_STAKE }
/// Is `node`'s storage stake still needed, so `amount` may not be taken out?
pub fn check_unstake(chain: &Chain, node: &str, amount: u64) -> Result<()> {
    let Some(v) = get::<serde_json::Value>(chain, &node_key(node)) else { return Ok(()) };
    ensure!(stake(chain, node).saturating_sub(amount) >= MIN_STAKE, "the storage stake of '{node}' is locked: {}",
        v["out"].as_u64().map_or("stop storing first".to_owned(), |o| format!("free about {COOLDOWN} epochs after {o}")));
    Ok(())
}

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

/// Called for every certified epoch, in order, with the entries that applied. A node that
/// cannot write this down must not go on: its roots would differ from everyone's for good.
/// Stopping leaves the epoch unapplied, and it runs again on the next start.
pub fn on_certified<'a>(chain: &Chain, t: u64, content_hash: &str, entries: impl Iterator<Item = &'a LedgerEntry>) {
    if !active(t) { return; }
    if let Err(e) = certified(chain, t, content_hash, entries) {
        tracing::error!("[storage] epoch {t}: {e}; stopping, the epoch is applied again on the next start");
        std::process::exit(1);
    }
}

fn certified<'a>(chain: &Chain, t: u64, content_hash: &str, entries: impl Iterator<Item = &'a LedgerEntry>) -> Result<()> {
    let mut a: Acc = get(chain, ACC).unwrap_or_default();
    if a.upto >= t && a.upto != 0 { return Ok(()); }
    a.upto = t;
    a.beacon = hex::encode(Sha256::digest(format!("hone-storage-beacon:{}:{t}:{content_hash}", a.beacon)));
    if a.leaves.is_empty() { a.start = t; }
    let blob = epoch_blob(t, entries);
    chain.store.state_set(&blob_key(t), &blob)?;
    if t >= BLOB_KEEP { chain.store.state_delete(&blob_key(t - BLOB_KEEP))?; }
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
    let prev = window(chain, w - 1).unwrap_or_default();
    let mut win = Win { window: w, seed: a.beacon.clone(), total: a.total, ..Default::default() };
    let mut listed = vec![];
    for (k, _) in chain.store.state_scan_prefix("stor:node:") {
        let node = &k["stor:node:".len()..];
        let Some(mut v) = get::<serde_json::Value>(chain, &k) else { continue };
        if let Some(out) = v["out"].as_u64() {
            if out + COOLDOWN <= w * WINDOW { chain.store.state_delete(&k)?; }
            continue;
        }
        // `at` makes this count once even when the epoch runs again after a crash.
        if v["at"].as_u64() != Some(w) && prev.calls.contains_key(node) {
            v["miss"] = if passed(chain, w - 1, node) { 0 } else { v["miss"].as_u64().unwrap_or(0) + 1 }.into();
            v["at"] = w.into();
            put(chain, &k, &v)?;
        }
        if v["miss"].as_u64().unwrap_or(0) >= if v["ok"] == true { MISSES } else { MISSES_NEW } {
            put(chain, &k, &serde_json::json!({ "out": w * WINDOW, "ok": false }))?;
        } else if staked(chain, node) {
            let net = serde_json::from_value(v["net"].clone()).unwrap_or_default();
            listed.push((node.to_owned(), v["cap"].as_u64().unwrap_or(0), net));
        }
    }
    win.ops = groups(&listed, w / NET_PERIOD);
    win.calls = calls(&win, &segments(chain));
    put(chain, &win_key(w), &win)?;
    // Rewards read window w-1 only; keep a few more for the status page.
    if w >= 4 {
        chain.store.state_delete(&win_key(w - 4))?;
        for (k, _) in chain.store.state_scan_prefix(&pass_prefix(w - 4)) { chain.store.state_delete(&k)?; }
    }
    Ok(())
}

// ── Connections ───────────────────────────────────────────────────────────────

/// day -> observer -> tag, the last three days
type Nets = BTreeMap<u64, BTreeMap<String, String>>;

pub fn seen_message(chain_id: &str, s: &StorageSeen) -> String {
    format!("hone-storage-seen:{chain_id}:{}:{}:{}:{}", s.observer, s.node, s.window, s.tag)
}

/// Which part of an address stands for one connection. None = not an outside address.
fn net_of(ip: std::net::IpAddr) -> Option<Vec<u8>> {
    use std::net::IpAddr::*;
    match ip.to_canonical() {
        V4(a) => {
            let o = a.octets();
            let shared = o[0] == 100 && (64..128).contains(&o[1]); // tailnet and carrier-internal
            (!(a.is_private() || a.is_loopback() || a.is_link_local() || a.is_unspecified() || shared)).then(|| o.to_vec())
        }
        // ponytail: a home with both IPv4 and IPv6 can pass as two connections; serve the
        // phone route over IPv4 only if that gets abused.
        V6(a) => (a.segments()[0] & 0xe000 == 0x2000).then(|| a.octets()[..7].to_vec()),
    }
}

pub fn same_net(a: std::net::IpAddr, b: std::net::IpAddr) -> bool { net_of(a).is_some() && net_of(a) == net_of(b) }

/// The days a note covers, oldest first.
fn days(w: u64) -> [u64; 3] { let d = w / NET_PERIOD; [d.saturating_sub(2), d.saturating_sub(1), d] }

/// Observer side: say which connection `node` came in on. `secret` signs with this node's key;
/// the day's tag key is derived from a signature that is never published.
pub fn see(chain_id: &str, me: &str, node: &str, ip: Option<std::net::IpAddr>, w: u64, secret: impl Fn(&[u8]) -> Option<String>) -> Option<StorageSeen> {
    if owner_of(me) == owner_of(node) { return None; }
    let tag = match ip.and_then(net_of) {
        None => LOCAL_TAG.repeat(3),
        Some(net) => {
            let mut t = String::new();
            for d in days(w) {
                let day_key = Sha256::digest(secret(format!("hone-storage-net-key:{chain_id}:{d}").as_bytes())?);
                t += &hex::encode(&Sha256::new().chain_update(day_key).chain_update(&net).finalize()[..16]);
            }
            t
        }
    };
    let mut s = StorageSeen { observer: me.into(), node: node.into(), window: w, tag, sig: String::new() };
    s.sig = secret(seen_message(chain_id, &s).as_bytes())?;
    Some(s)
}

/// Keep the valid notes of a proof: only a trusted observer run by someone else counts.
fn note_seen(chain: &Chain, node: &str, seen: &[StorageSeen], w: u64, old: &serde_json::Value) -> Nets {
    let mut net: Nets = serde_json::from_value(old.clone()).unwrap_or_default();
    for s in seen {
        if s.node == node && (s.window == w || s.window + 1 == w) && owner_of(&s.observer) != owner_of(node)
            && s.tag.len() == 96 && s.tag.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            && signed_by_observer(chain, &s.observer, &seen_message(&chain.chain_id, s), &s.sig) {
            for (i, d) in days(s.window).into_iter().enumerate() {
                net.entry(d).or_default().insert(s.observer.clone(), s.tag[i * 32..(i + 1) * 32].to_owned());
            }
        }
    }
    net.retain(|d, _| d + 2 >= w / NET_PERIOD);
    net
}

/// Has an observer's word on this node's connection been recorded today? Without one for
/// two days it counts as unseen, so a device that was not asked anything checks in once a day.
pub fn noted(chain: &Chain, node: &str, w: u64) -> bool {
    get::<serde_json::Value>(chain, &node_key(node))
        .and_then(|v| serde_json::from_value::<Nets>(v["net"].clone()).ok())
        .is_some_and(|n| n.get(&(w / NET_PERIOD)).is_some_and(|m| !m.is_empty()))
}

/// Put devices into groups that count as one copy: first by connection, then each owner goes
/// whole to the connection where most of its devices are.
///
/// Tags of different observers cannot be compared, so only one observer is used: the one that
/// saw the most owners. Whoever it did not see shares a single group, so hiding from it, or
/// spreading devices over observers, gives everyone who tries it one copy between them. An owner never ties two connections
/// together, so nobody can drag strangers into one group.
///
/// Compared are the tags of the day before yesterday: every note of the last three days holds
/// that one, so devices that check in on different days still match, and a missed day is fine.
fn groups(nodes: &[(String, u64, Nets)], day: u64) -> BTreeMap<String, BTreeMap<String, u64>> {
    let mut by_obs: BTreeMap<&str, std::collections::BTreeSet<&str>> = BTreeMap::new();
    let day = day.saturating_sub(2);
    for (n, _, net) in nodes {
        for o in net.get(&day).into_iter().flat_map(|m| m.keys()) { by_obs.entry(o).or_default().insert(owner_of(n)); }
    }
    let main = by_obs.iter().max_by(|a, b| a.1.len().cmp(&b.1.len()).then(b.0.cmp(a.0))).map(|(o, _)| *o).unwrap_or("");
    let place = |n: &str, net: &Nets| -> String {
        if owner_of(n) == owner_of(main) { return LOCAL_TAG.into(); }
        net.get(&day).and_then(|m| m.get(main)).cloned().unwrap_or_default()
    };
    let mut votes: BTreeMap<&str, BTreeMap<String, u64>> = BTreeMap::new();
    for (n, _, net) in nodes { *votes.entry(owner_of(n)).or_default().entry(place(n, net)).or_default() += 1; }
    let mut owners: BTreeMap<String, Vec<&str>> = BTreeMap::new();
    for (o, v) in &votes {
        // An unseen device does not pull its owner's seen ones along.
        let best = v.iter().max_by(|a, b| (!a.0.is_empty(), a.1).cmp(&(!b.0.is_empty(), b.1)).then(b.0.cmp(a.0))).unwrap().0;
        owners.entry(best.clone()).or_default().push(o);
    }
    // Named after its first owner, not the tag: tags change daily and pieces must stay put.
    let name: BTreeMap<&str, &str> = owners.values().flat_map(|v| v.iter().map(|o| (*o, v[0]))).collect();
    let mut out: BTreeMap<String, BTreeMap<String, u64>> = BTreeMap::new();
    for (n, cap, _) in nodes { out.entry(name[owner_of(n)].to_owned()).or_default().insert(n.clone(), *cap); }
    out
}

pub fn group_of<'a>(win: &'a Win, node: &str) -> Option<&'a str> {
    win.ops.iter().find(|(_, d)| d.contains_key(node)).map(|(g, _)| g.as_str())
}

// ── 2. Assign (pure) ──────────────────────────────────────────────────────────

fn h64(tag: &str, a: &str, b: &str) -> u64 {
    let d = Sha256::digest(format!("hone-storage:{tag}:{a}:{b}"));
    u64::from_be_bytes(d[..8].try_into().unwrap())
}

/// True with probability num/den, decided by the hash. Raising the odds never un-picks.
fn picked(h: u64, num: u64, den: u64) -> bool { (h as u128) * (den as u128) < (num as u128) << 64 }

/// The device of `group` that should hold segment `s`, if the group should hold it at all.
fn holder<'a>(win: &'a Win, s: u64, group: &str) -> Option<&'a str> {
    let devs = win.ops.get(group)?;
    let (n, sid) = (win.ops.len() as u64, s.to_string());
    if n > COPIES && !picked(h64("op", &sid, group), COPIES, n) { return None; }
    let (node, cap) = devs.iter().max_by_key(|(d, _)| h64("dev", &sid, d))?;
    // A device never has to hold more than the space its owner offered.
    let load = (win.total as u128 * COPIES.min(n) as u128 / n as u128 / devs.len() as u128) as u64;
    if *cap < load && !picked(h64("cap", &sid, node), *cap, load) { return None; }
    Some(node)
}
pub fn assigned(win: &Win, s: u64, node: &str) -> bool { group_of(win, node).is_some_and(|g| holder(win, s, g) == Some(node)) }

/// Worth of a segment in thousandths: COPIES / groups holding it, within bounds.
pub fn need(win: &Win, s: u64) -> u64 {
    let copies = win.ops.keys().filter(|o| holder(win, s, o).is_some()).count() as u64;
    (1_000 * COPIES / copies.max(1)).clamp(NEED_MIN, NEED_MAX)
}

// ── 3. Challenge ──────────────────────────────────────────────────────────────

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Challenge { pub segment: u64, pub index: u64, pub root: String, pub chunks: u64, /// bytes assigned to the node
    pub held: u64, /// worth of the segment, thousandths
    pub need: u64 }

fn node_count(win: &Win) -> u64 { win.ops.values().map(|d| d.len() as u64).sum() }

/// What each called node must answer in this window; a node that holds nothing is not called.
// ponytail: called nodes x segments hashes an hour (48 x 8,760 after a year); index by group
// if opening a window shows up in the profile.
fn calls(win: &Win, segs: &[Seg]) -> BTreeMap<String, Challenge> {
    let n = node_count(win);
    let mut out = BTreeMap::new();
    for (g, devs) in &win.ops {
        for node in devs.keys() {
            if n > CALLS_PER_WINDOW && !picked(h64("call", &win.seed, node), CALLS_PER_WINDOW, n) { continue; }
            let mine: Vec<&Seg> = segs.iter().filter(|s| holder(win, s.seg, g) == Some(node)).collect();
            if mine.is_empty() { continue; }
            let s = mine[(h64("seg", &win.seed, node) % mine.len() as u64) as usize];
            out.insert(node.clone(), Challenge { segment: s.seg, index: h64("idx", &win.seed, node) % s.chunks, root: s.root.clone(),
                chunks: s.chunks, held: mine.iter().map(|s| s.bytes).sum(), need: need(win, s.seg) });
        }
    }
    out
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

/// Did an observer's node key sign this? The observers are fixed and registered long ago, so
/// every node has the same key for them (a new clock registration spreads by gossip and may not).
fn signed_by_observer(chain: &Chain, observer: &str, msg: &str, sig_hex: &str) -> bool {
    let ok = || -> Option<bool> {
        let reg = get::<serde_json::Value>(chain, &format!("clock_reg:{observer}"))?;
        let pk: [u8; 32] = hex::decode(reg["pubkey"].as_str()?).ok()?.try_into().ok()?;
        let sig: [u8; 64] = hex::decode(sig_hex).ok()?.try_into().ok()?;
        let vk = ed25519_dalek::VerifyingKey::from_bytes(&pk).ok()?;
        Some(vk.verify_strict(msg.as_bytes(), &ed25519_dalek::Signature::from_bytes(&sig)).is_ok())
    };
    STORAGE_OBSERVERS.contains(&observer) && ok().unwrap_or(false)
}

// ── Apply and score ───────────────────────────────────────────────────────────

/// Apply a STORAGE_PROOF at certified epoch `t`. With no chunk it only joins, changes the
/// offered space, or (cap 0) leaves. Authorisation is checked in tx.rs.
pub fn apply(chain: &Chain, entry: &LedgerEntry, t: u64) -> Result<()> {
    let LedgerEntry::StorageProof { node_id, window: w, cap_bytes, segment, index, chunk_b64, path, seen, .. } = entry
        else { bail!("not a storage proof") };
    ensure!(active(t), "storage proofs are not active before epoch {}", activation());
    ensure!(staked(chain, node_id), "'{node_id}' needs {MIN_STAKE} hunits staked on the storage role");
    ensure!(*w == t / WINDOW, "proof is for window {w}, this is window {}", t / WINDOW);
    ensure!(seen.len() <= MAX_SEEN && seen.iter().all(|s| s.observer.len().max(s.node.len()) <= 256 && s.tag.len() == 96 && s.sig.len() == 128),
        "at most {MAX_SEEN} well-formed connection notes");
    ensure!(!chunk_b64.is_empty() || path.is_empty(), "a join or leave carries no proof");
    let known: Option<serde_json::Value> = get(chain, &node_key(node_id));
    let net = note_seen(chain, node_id, seen, *w, known.as_ref().map_or(&serde_json::Value::Null, |v| &v["net"]));
    if chunk_b64.is_empty() {
        let mut v = known.unwrap_or(serde_json::json!({ "ok": false, "miss": 0 }));
        if let Some(out) = v["out"].as_u64() {
            // Who was dropped waits; who left by choice after real work may come straight back.
            ensure!(*cap_bytes > 0, "'{node_id}' has already left");
            ensure!(v["ok"] == true, "'{node_id}' was dropped; it can join again from epoch {}", out + COOLDOWN);
        }
        // Missed calls carry over, so leaving and joining again does not hide them.
        v["out"] = if *cap_bytes == 0 { t.into() } else { serde_json::Value::Null };
        v["cap"] = (*cap_bytes).into();
        v["net"] = serde_json::to_value(net)?;
        return put(chain, &node_key(node_id), &v);
    }
    ensure!(!passed(chain, *w, node_id), "'{node_id}' already answered window {w}");
    let win = window(chain, *w).ok_or_else(|| anyhow::anyhow!("window {w} is not open"))?;
    let c = win.calls.get(node_id).ok_or_else(|| anyhow::anyhow!("'{node_id}' is not challenged in window {w}"))?;
    ensure!((*segment, *index) == (c.segment, c.index), "challenge is segment {} chunk {}", c.segment, c.index);
    ensure!(proof_ok(c, chunk_b64, path), "chunk does not match the anchored root");

    let up = |v: u128| (v * node_count(&win).max(CALLS_PER_WINDOW) as u128 / CALLS_PER_WINDOW as u128) as u64;
    put(chain, &format!("{}{node_id}", pass_prefix(*w)), &serde_json::json!({
        "owner": owner_of(node_id), "held": up(c.held as u128), "score": up(c.held as u128 * c.need as u128 / 1_000),
    }))?;
    let mut v = known.unwrap_or_default();
    if v["out"].is_null() {   // an answer sent just before leaving still pays, but does not undo the leaving
        if *cap_bytes > 0 { v["cap"] = (*cap_bytes).into(); }
        v["net"] = serde_json::to_value(net)?;
    }
    v["ok"] = true.into();
    put(chain, &node_key(node_id), &v)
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

/// A segment's bytes: from disk, else put together from the last 24 h in the store.
/// Always checked against the anchored root.
pub fn load(chain: &Chain, s: u64) -> Option<Vec<u8>> {
    let seg = segment(chain, s)?;
    if let Some(b) = path_of(s).and_then(|p| std::fs::read(p).ok()) {
        if bytes_match(&seg, &b) { return Some(b); }
        tracing::warn!("[storage] segment {s} on disk is damaged, fetching it again");
    }
    let mut out = Vec::with_capacity(seg.bytes as usize);
    for t in s * SEG_EPOCHS..(s + 1) * SEG_EPOCHS { out.extend(chain.store.state_get(&blob_key(t))?); }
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
    let Some(g) = group_of(win, node) else { return vec![] };
    let mut v: Vec<Seg> = segments(chain).into_iter().filter(|s| holder(win, s.seg, g) == Some(node)).collect();
    v.reverse();
    v
}

#[cfg(test)]
#[path = "storage_useful_tests.rs"]
mod tests;

//! Linking a computer to an account, and running as that account's device.
//!
//! A computer never holds the account's keys. It makes a device key of its own and seals as the
//! seat `{account}@{device pubkey}`, the way phones do. The approval is an entry the chain already
//! has: the owner's signed NODE_ROLE_STAKE (clock) on that seat. From then on the seat counts as a
//! clock and its pay goes to the owner; NODE_ROLE_UNSTAKE takes it back. Nothing here changes what
//! the chain accepts or pays.
//!
//! The one-time code only tells the owner's phone which device key is asking, so nobody types 64
//! characters. It approves nothing by itself.
//!
//!   1. `hone-node device-request <account>` makes the key and prints a request signed by it
//!   2. POST /api/device/link with that request  -> a code, good for 10 minutes
//!   3. GET  /api/device/link/{account}/{code}   -> the phone reads which seat to approve
//!   4. the owner signs the stake (POST /api/node/role/stake, as for any stake)
//!   5. GET  /api/device/approved/{seat}         -> the computer sees it and starts
//!
//! The chain allows clock work only for device seats, so storage and AI work stay off in this mode.
//! From LINKED_DEVICE_ROLES_EPOCH (off: u64::MAX) the owner may also stake the seat for `storage`
//! or `miner` (AI). Then, and only for those roles, the device signs that work with its own key
//! and sends exactly those entries; its pay goes to the owner.

use std::collections::HashMap;
use std::io::Write;
use std::net::{IpAddr, SocketAddr};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::time::{Duration, Instant};

use anyhow::{bail, Context, Result};
use axum::{extract::{ConnectInfo, Path as UrlPath, State}, http::{HeaderMap, StatusCode}, Json};
use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use parking_lot::Mutex;
use rand::Rng;
use serde::{Deserialize, Serialize};

use crate::api::AppState;
use crate::chain::Chain;

const CODE_LIFE: Duration = Duration::from_secs(600);
/// No 0/O, 1/I/L: the code is read off one screen and typed on another.
const CODE_ALPHABET: &[u8] = b"23456789ABCDEFGHJKMNPQRSTUVWXYZ";
const CODE_LEN: usize = 8;
/// Per address, per CODE_LIFE: codes asked for, and wrong codes tried.
const MAX_ASKS: u32 = 10;
const MAX_MISSES: u32 = 10;
/// Codes waiting at once, over everyone.
const MAX_WAITING: usize = 2_000;
/// How far the computer's clock may be off.
const MAX_SKEW_MS: u64 = 5 * 60_000;

// ── The device ────────────────────────────────────────────────────────────────

static DEVICE: AtomicBool = AtomicBool::new(false);
static APPROVED: AtomicBool = AtomicBool::new(false);
static SEAT: std::sync::OnceLock<String> = std::sync::OnceLock::new();
/// Extra work the owner approved and the chain allows, as last seen: STORAGE | AI.
static WORK: AtomicU8 = AtomicU8::new(0);
const STORAGE: u8 = 1;
const AI: u8 = 2;

/// This process runs as a device of an account (HONE_DEVICE_OF).
pub fn on() -> bool { DEVICE.load(Ordering::Relaxed) }
/// The owner has approved this device, as last seen.
pub fn is_approved() -> bool { APPROVED.load(Ordering::Relaxed) }

/// May this device do `role` ("storage" or "miner") now?
pub fn may_work(role: &str) -> bool {
    let bit = match role { "storage" => STORAGE, "miner" => AI, _ => return false };
    WORK.load(Ordering::Relaxed) & bit != 0
}

/// The entries a device signs and sends: its own work for a role it may do. Nothing else.
pub fn own_work_entry(e: &hone_types::LedgerEntry) -> bool {
    use hone_types::LedgerEntry as E;
    let (who, role) = match e {
        E::StorageHeartbeat { node_id, .. } => (node_id, "storage"),
        E::InferenceJobBid { bidder, role, .. } if role == "worker" => (bidder, "miner"),
        E::InferenceJobComplete { worker, .. } => (worker, "miner"),
        E::Mine { miner, .. } => (miner, "miner"),
        _ => return false,
    };
    SEAT.get() == Some(who) && may_work(role)
}

/// What a device may send to the network: clock seals, and the questions a follower asks to stay in
/// sync. Never a clock registration (its seat comes from the owner's stake), and no ledger entry
/// but its own approved work (`own_work_entry`).
pub fn may_publish(topic: &str, data: &[u8]) -> bool {
    match topic {
        "hone/clock-hello" | "hone/blocks" => false,
        "hone/entries" => serde_json::from_slice::<serde_json::Value>(data).ok()
            .and_then(|v| serde_json::from_value::<hone_types::LedgerEntry>(v["entry"].clone()).ok())
            .is_some_and(|e| own_work_entry(&e)),
        _ => true,
    }
}

pub fn seat(account: &str, key: &SigningKey) -> String {
    format!("{account}@{}", hex::encode(key.verifying_key().to_bytes()))
}

/// The device key, made on first use. A damaged file is an error, never a reason for a new key:
/// the owner's approval belongs to the old one.
pub fn load_or_create_key(data_dir: &Path) -> Result<SigningKey> {
    let path = data_dir.join("device.key");
    std::fs::create_dir_all(data_dir)?;
    let mut opts = std::fs::OpenOptions::new();
    opts.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.mode(0o600);
    }
    match opts.open(&path) {
        Ok(mut f) => {
            let key = SigningKey::generate(&mut rand::rngs::OsRng);
            f.write_all(hex::encode(key.to_bytes()).as_bytes())?;
            f.sync_all()?;
            Ok(key)
        }
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
            // Errors name the file, never what is in it.
            let seed: [u8; 32] = std::fs::read_to_string(&path).ok()
                .and_then(|s| hex::decode(s.trim()).ok()).and_then(|b| b.try_into().ok())
                .with_context(|| format!("{} is not a device key", path.display()))?;
            Ok(SigningKey::from_bytes(&seed))
        }
        Err(e) => Err(e).with_context(|| format!("could not make {}", path.display())),
    }
}

/// A chain account name: what may stand before the '@' of a seat.
fn valid_account(a: &str) -> bool {
    !a.is_empty() && a.len() <= 63 && a.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b"-_.".contains(&b))
}

/// Switch this process to device mode. Returns the device key and the seat it seals as.
pub fn start(data_dir: &Path, account: &str) -> Result<(SigningKey, String)> {
    if !valid_account(account) { bail!("HONE_DEVICE_OF is not an account name"); }
    let key = load_or_create_key(data_dir)?;
    let seat = seat(account, &key);
    let _ = SEAT.set(seat.clone());
    DEVICE.store(true, Ordering::Relaxed);
    Ok((key, seat))
}

/// Keep `is_approved` current: a public node's answer, or this node's own chain state while the
/// public node can't be reached. The network ignores an unapproved seat's seals anyway.
pub async fn watch(chain: std::sync::Arc<Chain>, seat: String) {
    let base = std::env::var("HONE_LINK_API").unwrap_or_else(|_| "https://honemesh.net/chain".into());
    let http = reqwest::Client::builder().timeout(Duration::from_secs(15)).build().unwrap_or_default();
    loop {
        let asked = async {
            let r = http.get(format!("{base}/api/device/approved/{seat}")).send().await.ok()?.error_for_status().ok()?;
            r.json::<serde_json::Value>().await.ok()
        }.await;
        let now = asked.as_ref().and_then(|v| v["approved"].as_bool())
            .unwrap_or_else(|| is_approved() || approved(&chain, &seat));
        if APPROVED.swap(now, Ordering::Relaxed) != now {
            tracing::info!("[device] {seat}: {}", if now { "approved by its owner, sealing" } else { "approval taken back, not sealing" });
        }
        // The public node's answer, else this node's own chain.
        let roles: Vec<String> = asked.as_ref().and_then(|v| serde_json::from_value(v["roles"].clone()).ok())
            .unwrap_or_else(|| work_roles(&chain, &seat).into_iter().map(str::to_owned).collect());
        let work = roles.iter().fold(0, |w, r| w | match r.as_str() { "storage" => STORAGE, "miner" => AI, _ => 0 });
        if WORK.swap(work, Ordering::Relaxed) != work {
            tracing::info!("[device] {seat}: extra work now {roles:?}");
        }
        tokio::time::sleep(Duration::from_secs(60)).await;
    }
}

// ── The request ───────────────────────────────────────────────────────────────

#[derive(Serialize, Deserialize, Clone, Debug)]
pub struct Request {
    pub account: String,
    pub device_pubkey: String,
    /// Unix milliseconds, so a copied request stops working.
    pub made_at: u64,
    /// By the device key, over `message`.
    pub signature: String,
}

impl Request {
    pub fn new(key: &SigningKey, account: &str, chain_id: &str, now_ms: u64) -> Self {
        let mut r = Request { account: account.into(), device_pubkey: hex::encode(key.verifying_key().to_bytes()),
            made_at: now_ms, signature: String::new() };
        r.signature = hex::encode(key.sign(r.message(chain_id).as_bytes()).to_bytes());
        r
    }

    fn message(&self, chain_id: &str) -> String {
        format!("hone-device-link:{chain_id}:{}:{}:{}", self.account, self.device_pubkey, self.made_at)
    }

    fn seat(&self) -> String { format!("{}@{}", self.account, self.device_pubkey) }

    /// Well formed, recent, and signed by the key it names.
    fn check(&self, chain_id: &str, now_ms: u64) -> Result<(), &'static str> {
        if !valid_account(&self.account) || hone_types::parse_device_clock_id(&self.seat()).is_none() { return Err("bad request"); }
        if self.made_at.abs_diff(now_ms) > MAX_SKEW_MS { return Err("clock"); }
        let key = hex::decode(&self.device_pubkey).ok().and_then(|b| <[u8; 32]>::try_from(b).ok())
            .and_then(|b| VerifyingKey::from_bytes(&b).ok()).ok_or("bad request")?;
        let sig = hex::decode(&self.signature).ok().and_then(|b| Signature::from_slice(&b).ok()).ok_or("bad request")?;
        key.verify_strict(self.message(chain_id).as_bytes(), &sig).map_err(|_| "bad signature")
    }
}

/// `hone-node device-request <account>`: prints the signed request as JSON. The key stays in its file.
pub fn print_request(cfg: &crate::config::Config, account: &str) -> Result<()> {
    if !valid_account(account) { bail!("usage: hone-node device-request <account>"); }
    let key = load_or_create_key(&cfg.data_dir)?;
    println!("{}", serde_json::to_string(&Request::new(&key, account, &cfg.chain_id, crate::utils::now_ms()))?);
    Ok(())
}

// ── The codes ─────────────────────────────────────────────────────────────────

struct Waiting { code: String, until: Instant }

/// ponytail: in memory on the node that was asked, so a code dies with a restart and must be read
/// from the same node. Fine while there is one public API; store it if there are ever several.
#[derive(Default)]
pub struct Links {
    /// By seat: one code per device.
    waiting: HashMap<String, Waiting>,
    asks: HashMap<IpAddr, (u32, Instant)>,
    misses: HashMap<IpAddr, (u32, Instant)>,
}

fn used(m: &HashMap<IpAddr, (u32, Instant)>, ip: IpAddr) -> u32 { m.get(&ip).map_or(0, |(n, _)| *n) }
fn count(m: &mut HashMap<IpAddr, (u32, Instant)>, ip: IpAddr, now: Instant) { m.entry(ip).or_insert((0, now)).0 += 1; }

impl Links {
    fn sweep(&mut self, now: Instant) {
        self.waiting.retain(|_, w| w.until > now);
        self.asks.retain(|_, (_, since)| now.duration_since(*since) < CODE_LIFE);
        self.misses.retain(|_, (_, since)| now.duration_since(*since) < CODE_LIFE);
    }

    /// The code for `seat`, and how long it is still good. Asking again gives the same code.
    fn ask(&mut self, seat: &str, ip: IpAddr, now: Instant) -> Result<(String, Duration), &'static str> {
        self.sweep(now);
        if let Some(w) = self.waiting.get(seat) { return Ok((w.code.clone(), w.until - now)); }
        if used(&self.asks, ip) >= MAX_ASKS || self.waiting.len() >= MAX_WAITING { return Err("too many"); }
        count(&mut self.asks, ip, now);
        let mut rng = rand::rngs::OsRng;
        let code: String = (0..CODE_LEN).map(|_| CODE_ALPHABET[rng.gen_range(0..CODE_ALPHABET.len())] as char).collect();
        self.waiting.insert(seat.into(), Waiting { code: code.clone(), until: now + CODE_LIFE });
        Ok((code, CODE_LIFE))
    }

    /// The seat `code` stands for. Only within the account it was made for.
    fn find(&mut self, account: &str, code: &str, ip: IpAddr, now: Instant) -> Result<(String, Duration), &'static str> {
        self.sweep(now);
        if used(&self.misses, ip) >= MAX_MISSES { return Err("too many"); }
        let code: String = code.chars().filter(char::is_ascii_alphanumeric).collect::<String>().to_ascii_uppercase();
        let hit = self.waiting.iter().find(|(seat, w)| w.code == code && seat.split_once('@').is_some_and(|(a, _)| a == account))
            .map(|(seat, w)| (seat.clone(), w.until - now));
        if hit.is_none() { count(&mut self.misses, ip, now); }
        hit.ok_or("no such code")
    }
}

// ── The approval ──────────────────────────────────────────────────────────────

/// What a seat needs to count as a clock (clock::registered_clock_nodes uses the same parameter).
fn min_stake(chain: &Chain) -> u64 {
    chain.store.state_get("chain_param:clock_min_stake").and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or(5 * hone_types::HUNITS_PER_HONE)
}

/// The owner's own clock stake on the seat. Nobody else can stake on it.
fn staked(chain: &Chain, seat: &str) -> u64 {
    let Some((owner, _)) = hone_types::parse_device_clock_id(seat) else { return 0 };
    chain.store.state_get(&format!("role_stake:clock:{seat}:{owner}"))
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|j| j["amount"].as_u64()).unwrap_or(0)
}

/// The extra work the chain lets this seat do now: none before LINKED_DEVICE_ROLES_EPOCH.
pub fn work_roles(chain: &Chain, seat: &str) -> Vec<&'static str> {
    if chain.current_epoch() < crate::tx::linked_device_roles_epoch() { return vec![]; }
    crate::tx::LINKED_DEVICE_ROLES.into_iter().filter(|r| crate::tx::seat_role_stake(chain, seat, r) > 0).collect()
}

/// The owner signed for this device, and the chain counts it as a clock.
pub fn approved(chain: &Chain, seat: &str) -> bool {
    chain.current_epoch() >= hone_types::DEVICE_CLOCK_ACTIVATION_EPOCH && staked(chain, seat) >= min_stake(chain)
}

// ── Routes ────────────────────────────────────────────────────────────────────

type Reply = (StatusCode, Json<serde_json::Value>);
fn refuse(why: &str) -> Reply {
    let code = match why { "too many" => StatusCode::TOO_MANY_REQUESTS, "no such code" | "no such account" => StatusCode::NOT_FOUND, _ => StatusCode::BAD_REQUEST };
    (code, Json(serde_json::json!({ "error": why })))
}

/// Who is asking. Behind the web server every request comes from loopback; only then is its header believed.
fn client_ip(addr: SocketAddr, headers: &HeaderMap) -> IpAddr {
    let get = |h: &str| headers.get(h)?.to_str().ok()?.rsplit(',').next()?.trim().parse().ok();
    if addr.ip().is_loopback() { get("x-real-ip").or_else(|| get("x-forwarded-for")).unwrap_or(addr.ip()) } else { addr.ip() }
}

/// POST /api/device/link
pub async fn post_link(State(s): State<AppState>, ConnectInfo(addr): ConnectInfo<SocketAddr>, headers: HeaderMap, Json(r): Json<Request>) -> Reply {
    if let Err(e) = r.check(&s.chain.chain_id, crate::utils::now_ms()) { return refuse(e); }
    let seat = r.seat();
    if approved(&s.chain, &seat) { return (StatusCode::OK, Json(serde_json::json!({ "approved": true, "seat": seat }))); }
    if !matches!(s.chain.store.get_account(&r.account), Ok(Some(_))) { return refuse("no such account"); }
    match s.links.lock().ask(&seat, client_ip(addr, &headers), Instant::now()) {
        Ok((code, left)) => (StatusCode::OK, Json(serde_json::json!({
            "approved": false, "seat": seat, "code": code, "expires_in": left.as_secs() }))),
        Err(e) => refuse(e),
    }
}

/// GET /api/device/link/:account/:code — what the owner is about to approve, and the stake it takes.
pub async fn get_link(State(s): State<AppState>, ConnectInfo(addr): ConnectInfo<SocketAddr>, headers: HeaderMap,
                      UrlPath((account, code)): UrlPath<(String, String)>) -> Reply {
    let found = s.links.lock().find(&account, &code, client_ip(addr, &headers), Instant::now());
    match found {
        Ok((seat, left)) => (StatusCode::OK, Json(serde_json::json!({
            "seat": seat, "approved": approved(&s.chain, &seat), "expires_in": left.as_secs(),
            "stake": min_stake(&s.chain).saturating_sub(staked(&s.chain, &seat)),
            // Storage / AI work (LINKED_DEVICE_ROLES_EPOCH): what the phone offers, and sets aside per job.
            "roles_open": s.chain.current_epoch() >= crate::tx::linked_device_roles_epoch(),
            "role_stake": min_stake(&s.chain) }))),
        Err(e) => refuse(e),
    }
}

/// GET /api/device/approved/:seat
pub async fn get_approved(State(s): State<AppState>, UrlPath(seat): UrlPath<String>) -> Json<serde_json::Value> {
    let yes = approved(&s.chain, &seat);
    if yes { s.links.lock().waiting.remove(&seat); }
    let roles_open = s.chain.current_epoch() >= crate::tx::linked_device_roles_epoch();
    Json(serde_json::json!({ "seat": seat, "approved": yes, "roles_open": roles_open, "roles": work_roles(&s.chain, &seat) }))
}

pub type SharedLinks = std::sync::Arc<Mutex<Links>>;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tx::validate_and_apply;
    use hone_types::{LedgerEntry, HUNITS_PER_HONE as HONE, NATIVE_TOKEN};

    const NOW: u64 = 1_800_000_000_000;
    const EPOCH: u64 = 400_000; // past DEVICE_CLOCK_ACTIVATION_EPOCH
    fn ip(n: u8) -> IpAddr { IpAddr::from([10, 0, 0, n]) }
    fn key(n: u8) -> SigningKey { SigningKey::from_bytes(&[n; 32]) }

    /// josh with 100 HONE, posting key 1 and active key 2, at EPOCH.
    fn chain() -> (Chain, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let c = Chain::new(crate::store::Store::open(dir.path()).unwrap(), "n".into(), "t".into());
        c.apply_entry(&LedgerEntry::AccountCreate { account: "josh".into(), keys: Default::default(), chain_proofs: vec![],
            epoch: 0, funded_by: None, machine_fingerprint: None }).unwrap();
        for (role, k) in [("posting", 1), ("active", 2)] {
            c.apply_entry(&LedgerEntry::AccountUpdateKey { account: "josh".into(), role: role.into(),
                new_public_key: hex::encode(key(k).verifying_key().to_bytes()), epoch: 0, signed_by: "josh".into() }).unwrap();
        }
        c.apply_entry(&LedgerEntry::GenesisAlloc { account: "josh".into(), amount: 100 * HONE, token: NATIVE_TOKEN.into() }).unwrap();
        c.apply_entry(&LedgerEntry::EpochSeal { node_id: "n".into(), epoch: EPOCH, timestamp: 0, seal_hash: "s".into(),
            signature: None, node_version: None }).unwrap();
        assert_eq!(c.current_epoch(), EPOCH);
        (c, dir)
    }
    fn signed(c: &Chain, k: &SigningKey, e: &LedgerEntry) -> Result<String> {
        let msg = crate::tx::canonical_signing_message(e, &c.chain_id).unwrap();
        validate_and_apply(c, e, Some(&hex::encode(k.sign(msg.as_bytes()).to_bytes())))
    }
    fn stake(c: &Chain, k: &SigningKey, seat: &str, role: &str, staker: &str, amount: u64) -> Result<String> {
        let nonce = c.store.get_account("josh").unwrap().unwrap()["nonce"].as_u64().unwrap_or(0) + 1;
        signed(c, k, &LedgerEntry::NodeRoleStake { node: seat.into(), role: role.into(), staker: staker.into(), amount,
            epoch: c.current_epoch(), nonce, signed_by: staker.into() })
    }

    #[test]
    fn the_key_is_made_once_kept_private_and_never_replaced() {
        let d = tempfile::tempdir().unwrap();
        let a = load_or_create_key(d.path()).unwrap();
        assert_eq!(a.to_bytes(), load_or_create_key(d.path()).unwrap().to_bytes());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(std::fs::metadata(d.path().join("device.key")).unwrap().permissions().mode() & 0o777, 0o600);
        }
        std::fs::write(d.path().join("device.key"), "0badc0de").unwrap();
        let e = format!("{:#}", load_or_create_key(d.path()).unwrap_err());
        assert!(!e.contains("0badc0de"), "{e}");
        assert_eq!(std::fs::read_to_string(d.path().join("device.key")).unwrap(), "0badc0de", "left as it was");
        // The request names the public key only.
        let r = serde_json::to_string(&Request::new(&a, "josh", "t", NOW)).unwrap();
        assert!(!r.contains(&hex::encode(a.to_bytes())));
    }

    #[test]
    fn a_request_must_be_recent_well_formed_and_signed_by_its_own_key() {
        let r = Request::new(&key(7), "josh", "t", NOW);
        assert_eq!(r.check("t", NOW + 1_000), Ok(()));
        assert_eq!(r.check("other-chain", NOW), Err("bad signature"));
        assert_eq!(r.check("t", NOW + MAX_SKEW_MS + 1), Err("clock"));
        assert_eq!(r.check("t", NOW - MAX_SKEW_MS - 1), Err("clock"));
        assert!(Request { account: "sam".into(), ..r.clone() }.check("t", NOW).is_err(), "moved to another account");
        assert!(Request { device_pubkey: Request::new(&key(8), "josh", "t", NOW).device_pubkey, ..r.clone() }.check("t", NOW).is_err(), "another key");
        assert!(Request { signature: String::new(), ..r }.check("t", NOW).is_err());
        for bad in ["", "Josh", "a:b", "josh@x", "a/b", "a b"] {
            assert!(Request::new(&key(7), bad, "t", NOW).check("t", NOW).is_err(), "{bad}");
        }
    }

    #[test]
    fn a_code_expires_belongs_to_one_account_and_tries_are_limited() {
        let (mut l, t) = (Links::default(), Instant::now());
        let (seat, other) = (seat("josh", &key(7)), seat("sam", &key(8)));
        let (code, _) = l.ask(&seat, ip(1), t).unwrap();
        assert_eq!(code.len(), CODE_LEN);
        assert_eq!(l.ask(&seat, ip(1), t).unwrap().0, code, "asking again keeps the code");
        assert_ne!(l.ask(&other, ip(1), t).unwrap().0, code);

        let typed = format!("{}-{}", &code[..4].to_lowercase(), &code[4..]);
        assert_eq!(l.find("josh", &typed, ip(2), t).unwrap().0, seat);
        assert!(l.find("sam", &code, ip(2), t).is_err(), "another account");

        for _ in 0..MAX_MISSES { let _ = l.find("josh", "WRONG", ip(3), t); }
        assert_eq!(l.find("josh", &code, ip(3), t).unwrap_err(), "too many");
        assert!(l.find("josh", &code, ip(2), t).is_ok(), "others are not held up");

        for n in 0..MAX_ASKS { let _ = l.ask(&super::seat("josh", &key(100 + n as u8)), ip(4), t); }
        assert_eq!(l.ask(&super::seat("josh", &key(99)), ip(4), t).unwrap_err(), "too many");

        let later = t + CODE_LIFE;
        assert_eq!(l.find("josh", &code, ip(2), later).unwrap_err(), "no such code");
        assert!(l.find("josh", "WRONG", ip(3), later).unwrap_err() == "no such code", "the count starts again");
    }

    #[test]
    fn only_the_owners_signed_stake_approves_and_the_owner_can_take_it_back() {
        let (c, _d) = chain();
        let (dev, seat) = (key(7), seat("josh", &key(7)));
        let counts = |c: &Chain| crate::clock::registered_clock_nodes(&c.store, c.current_epoch()).contains(&seat);
        assert!(!approved(&c, &seat) && !counts(&c));

        assert!(stake(&c, &dev, &seat, "clock", "josh", 5 * HONE).is_err(), "the device can't approve itself");
        assert!(stake(&c, &key(1), &seat, "clock", "josh", 5 * HONE).is_err(), "nor can the posting key");
        assert!(stake(&c, &key(2), &seat, "storage", "josh", 5 * HONE).is_err(), "the chain allows clock work only");
        stake(&c, &key(2), &seat, "clock", "josh", 5 * HONE - 1).unwrap();
        assert!(!approved(&c, &seat) && !counts(&c), "one hunit short");
        stake(&c, &key(2), &seat, "clock", "josh", 1).unwrap();
        assert!(approved(&c, &seat) && counts(&c), "same answer as the chain's own clock list");

        // The pay is the account's; the device has no balance of its own.
        let before = c.get_balance("josh", NATIVE_TOKEN);
        c.apply_entry(&LedgerEntry::ClockReward { node_id: seat.clone(), amount: 7, epoch: EPOCH + 1 }).unwrap();
        assert_eq!(c.get_balance("josh", NATIVE_TOKEN), before + 7);
        assert_eq!(c.get_balance(&seat, NATIVE_TOKEN), 0);

        let nonce = c.store.get_account("josh").unwrap().unwrap()["nonce"].as_u64().unwrap() + 1;
        let back = LedgerEntry::NodeRoleUnstake { node: seat.clone(), role: "clock".into(), staker: "josh".into(),
            amount: 5 * HONE, epoch: c.current_epoch(), nonce, signed_by: "josh".into() };
        assert!(signed(&c, &dev, &back).is_err());
        signed(&c, &key(2), &back).unwrap();
        assert!(!approved(&c, &seat) && !counts(&c));
    }

    #[test]
    fn a_device_publishes_no_entries_and_proxies_are_believed_only_on_loopback() {
        assert!(may_publish("hone/seals", b"") && may_publish("hone/consensus", b""));
        assert!(!may_publish("hone/entries", b"") && !may_publish("hone/clock-hello", b"") && !may_publish("hone/blocks", b""));
        let mut h = HeaderMap::new();
        h.insert("x-forwarded-for", "1.1.1.1, 10.0.0.9".parse().unwrap());
        assert_eq!(client_ip("127.0.0.1:1".parse().unwrap(), &h), ip(9), "the address our own web server added");
        assert_eq!(client_ip("10.0.0.5:1".parse().unwrap(), &h), ip(5));
    }

    /// LINKED_DEVICE_ROLES_EPOCH: off, nothing changes; on, the owner alone opens storage and AI
    /// work on its seat, the seat signs that work, and the pay goes to the owner.
    #[test]
    fn storage_and_ai_work_on_a_linked_computer_is_gated_and_pays_the_owner() {
        use crate::tx::TEST_LINKED_EPOCH;
        struct Reset;
        impl Drop for Reset { fn drop(&mut self) { TEST_LINKED_EPOCH.with(|c| c.set(None)); } }
        let _reset = Reset;
        let (c, _d) = chain();
        let (dev, seat) = (key(7), seat("josh", &key(7)));
        let beat = |c: &Chain| LedgerEntry::StorageHeartbeat { node_id: seat.clone(), epoch: c.current_epoch(),
            bytes_proven: 1 << 30, query_count: 0, challenge_response: None, tier: Some(1), signed_by: seat.clone() };

        // Off (the shipped value): refused exactly as before, and no extra work offered.
        for role in ["storage", "miner"] {
            let e = stake(&c, &key(2), &seat, role, "josh", 5 * HONE).unwrap_err().to_string();
            assert!(e.contains("are only valid for the clock role (decide from epoch"), "{e}");
        }
        assert!(work_roles(&c, &seat).is_empty());

        // On.
        TEST_LINKED_EPOCH.with(|cell| cell.set(Some(EPOCH)));
        assert!(stake(&c, &dev, &seat, "storage", "josh", HONE).is_err(), "the device can't open work itself");
        assert!(stake(&c, &key(1), &seat, "storage", "josh", HONE).is_err(), "nor can the posting key");
        c.store.credit("sam", NATIVE_TOKEN, HONE).unwrap();
        let e = stake(&c, &key(2), &seat, "storage", "sam", HONE).unwrap_err().to_string();
        assert!(e.contains("only 'josh'"), "{e}");
        assert!(stake(&c, &key(2), &seat, "sensor", "josh", HONE).is_err(), "other roles stay closed");
        assert!(signed(&c, &dev, &beat(&c)).is_err(), "no storage stake yet");
        stake(&c, &key(2), &seat, "storage", "josh", HONE).unwrap();
        assert_eq!(work_roles(&c, &seat), ["storage"]);
        assert!(signed(&c, &key(8), &beat(&c)).is_err(), "another key");
        signed(&c, &dev, &beat(&c)).unwrap();
        assert!(c.store.state_get(&format!("storage_beat:{EPOCH}:{seat}")).is_some());
        assert!(c.store.get_account(&seat).unwrap().is_none(), "the seat never becomes an account");

        // The pay is the owner's.
        let before = c.get_balance("josh", NATIVE_TOKEN);
        c.apply_entry(&LedgerEntry::StorageReward { node_id: seat.clone(), amount: 11, epoch: EPOCH }).unwrap();
        c.apply_entry(&LedgerEntry::MineReward { miner: seat.clone(), amount: 13, epoch: EPOCH }).unwrap();
        assert_eq!(c.get_balance("josh", NATIVE_TOKEN), before + 24);
        assert_eq!(c.get_balance(&seat, NATIVE_TOKEN), 0);

        // AI: bid, do and get paid for someone else's job, as a worker only; never the owner's own.
        stake(&c, &key(2), &seat, "miner", "josh", HONE).unwrap();
        assert_eq!(work_roles(&c, &seat), ["storage", "miner"]);
        let post = |id: &str, who: &str| LedgerEntry::InferenceJobPost { job_id: id.into(), requester: who.into(),
            model: "m".into(), mode: "solo".into(), input_hash: "h".into(), max_fee: 50, min_reputation: 0,
            bid_window_epochs: 2, deadline_epoch: EPOCH + 10, epoch: EPOCH, nonce: 1, signed_by: who.into(),
            persist_on_fs: None, fs_fee: None, min_verifiers: None, node_fingerprint: None };
        c.apply_entry(&post("j1", "sam")).unwrap();
        c.apply_entry(&post("j2", "josh")).unwrap();
        let bid = |id: &str, role: &str| LedgerEntry::InferenceJobBid { job_id: id.into(), bidder: seat.clone(), fee: 40,
            role: role.into(), epoch: EPOCH, nonce: 1, signed_by: seat.clone() };
        assert!(signed(&c, &dev, &bid("j2", "worker")).is_err(), "its owner's job");
        assert!(signed(&c, &dev, &bid("j1", "verifier")).is_err(), "verifying needs the owner's key");
        assert!(signed(&c, &key(8), &bid("j1", "worker")).is_err(), "another key");
        signed(&c, &dev, &bid("j1", "worker")).unwrap();
        c.apply_entry(&LedgerEntry::InferenceJobAward { job_id: "j1".into(), winner: seat.clone(), role: "worker".into(),
            fee: 40, epoch: EPOCH }).unwrap();
        signed(&c, &dev, &LedgerEntry::InferenceJobComplete { job_id: "j1".into(), worker: seat.clone(),
            result_hash: "r".into(), latency_ms: 1, epoch: EPOCH, signed_by: seat.clone() }).unwrap();
        let before = c.get_balance("josh", NATIVE_TOKEN);
        c.apply_entry(&LedgerEntry::InferenceJobPay { job_id: "j1".into(), worker: seat.clone(), worker_amount: 40,
            verifier_payments: vec![], reviewer_payments: vec![], recycle_amount: 0, refund_amount: 10,
            dissenter_slashes: vec![], epoch: EPOCH }).unwrap();
        assert_eq!(c.get_balance("josh", NATIVE_TOKEN), before + 40);
        assert_eq!(c.get_balance(&seat, NATIVE_TOKEN), 0);

        // What the device itself may send: its own approved work only.
        let _ = SEAT.set(seat.clone());
        let wire = |e: &LedgerEntry| serde_json::to_vec(&serde_json::json!({ "entry": e })).unwrap();
        WORK.store(0, Ordering::Relaxed);
        assert!(!may_publish("hone/entries", &wire(&beat(&c))), "not before the owner's approval is seen");
        WORK.store(STORAGE, Ordering::Relaxed);
        assert!(may_publish("hone/entries", &wire(&beat(&c))));
        assert!(!may_publish("hone/entries", &wire(&bid("j1", "worker"))), "AI not approved");
        let mut other = beat(&c);
        if let LedgerEntry::StorageHeartbeat { node_id, signed_by, .. } = &mut other { *node_id = "josh".into(); *signed_by = "josh".into(); }
        assert!(!may_publish("hone/entries", &wire(&other)), "never in the owner's name");
        WORK.store(0, Ordering::Relaxed);

        // Unstaking ends it; switched off again, a seat is paid as itself, as before.
        let nonce = c.store.get_account("josh").unwrap().unwrap()["nonce"].as_u64().unwrap() + 1;
        signed(&c, &key(2), &LedgerEntry::NodeRoleUnstake { node: seat.clone(), role: "storage".into(), staker: "josh".into(),
            amount: HONE, epoch: c.current_epoch(), nonce, signed_by: "josh".into() }).unwrap();
        assert!(signed(&c, &dev, &beat(&c)).is_err());
        TEST_LINKED_EPOCH.with(|cell| cell.set(None));
        c.apply_entry(&LedgerEntry::StorageReward { node_id: seat.clone(), amount: 5, epoch: EPOCH }).unwrap();
        assert_eq!(c.get_balance(&seat, NATIVE_TOKEN), 5);
    }
}

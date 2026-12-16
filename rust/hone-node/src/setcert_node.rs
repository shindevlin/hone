//! Node wiring for decide-by certified entry sets: gossip messages on hone/consensus
//! ("set_prop", "set_vote", "set_cert", "sync_ents"), the per-second driver that votes,
//! finalizes, applies, and fetches what is missing. Inert before SET_CERT_EPOCH.
use std::sync::{Arc, OnceLock};

use hone_types::LedgerEntry;
use parking_lot::Mutex;
use tracing::{info, warn};

use crate::chain::Chain;
use crate::net::NetCmd;
use crate::setcert::{Cert, Engine, Prop, Vote};
use crate::setcert_apply as sa;

static ENGINE: OnceLock<Mutex<Engine>> = OnceLock::new();

/// A final epoch whose bodies are still missing this many epochs later halts applying
/// (it already waits; nothing after it applies) and raises a healer alert.
pub const BODY_HALT_EPOCHS: u64 = 20;
/// Certified epochs whose missing bodies one request asks for (look-ahead), and the wait
/// after which bodies are also fetched over HTTP from sync peers and the public node.
pub const BODY_LOOKAHEAD: u64 = 64;
pub const BODY_HTTP_AFTER_EPOCHS: u64 = 4;

/// Applying progress for the healer status and the guards: (applied_upto, tip, halted).
static APPLY: Mutex<(u64, u64, bool)> = parking_lot::const_mutex((0, 0, false));

/// Operator request (POST /api/setcert/unavailable, localhost only): sign the bodies-unavailable
/// statement for the halted epoch. A voter signs only after the halt lasted this long, for the
/// bodies it does not hold itself.
static UNAVAIL_REQ: Mutex<Option<u64>> = parking_lot::const_mutex(None);
pub const UNAVAIL_MIN_HALT_EPOCHS: u64 = 60;

/// GET /api/setcert/halt: the next epoch to apply, its certified hashes, the missing ones.
pub fn halt_view(chain: &Chain) -> serde_json::Value {
    let next = sa::applied_upto(chain) + 1;
    if ENGINE.get().is_none() { return serde_json::json!({ "next": next, "starting": true }); }
    let (cert, voters) = {
        let e = engine(chain).lock();
        // Who votes now, and what each listed voter did for the last settled epoch
        // (agrees / dissents / absent; a standby's answer is corroboration, not counted).
        let (s, last) = (e.set_at(next), e.last_final());
        let v = serde_json::json!({ "active": s.voters, "standby": s.standby, "quorum": s.quorum(), "last_final": last, "votes": last.and_then(|t| e.vote_states(t)) });
        (e.final_cert(next).cloned(), v)
    };
    let (se, since) = *STALL.lock();
    let missing: Vec<String> = cert.as_ref().map(|c| c.content.hashes.iter()
        .filter(|h| sa::body(chain, h).is_none()).cloned().collect()).unwrap_or_default();
    serde_json::json!({ "next": next, "voters": voters, "cert_content_hash": cert.as_ref().map(|c| c.content.hash()),
        "cert_hashes": cert.as_ref().map(|c| c.content.hashes.clone()), "missing": missing,
        "waiting_since_epoch": (se == next).then_some(since), "unavail_min_halt_epochs": UNAVAIL_MIN_HALT_EPOCHS,
        "unavailable_statement": sa::unavail_pending(next), "unavailable_certificate": sa::unavail_for(chain, next) })
}
pub fn request_unavail(chain: &Chain, epoch: u64) -> Result<serde_json::Value, String> {
    let next = sa::applied_upto(chain) + 1;
    if epoch != next { return Err(format!("epoch {epoch} is not the halted epoch {next}")); }
    *UNAVAIL_REQ.lock() = Some(epoch);
    Ok(halt_view(chain))
}
/// Driver step: sign a requested statement (voter, Ready, halted long enough, bodies really
/// missing here), and re-send the pending one so all voters converge on one statement.
fn unavail_step(chain: &Chain, me: &str, sk: Option<&ed25519_dalek::SigningKey>, is_clock: bool, cur: u64,
                rebroadcast: bool) -> Option<crate::setcert::Unavail> {
    let next = sa::applied_upto(chain) + 1;
    if *UNAVAIL_REQ.lock() == Some(next) && is_clock && crate::sign_guard::ready() {
        if let Some(sk) = sk {
            let cert = engine(chain).lock().final_cert(next).cloned()?;
            let (se, since) = *STALL.lock();
            if se != next || cur.saturating_sub(since) < UNAVAIL_MIN_HALT_EPOCHS { return None; }
            let missing: Vec<String> = cert.content.hashes.iter().filter(|h| sa::body(chain, h).is_none()).cloned().collect();
            *UNAVAIL_REQ.lock() = None;
            if missing.is_empty() { return None; }
            let ch = cert.content.hash();
            let sig = sign_with(sk)(&crate::setcert::unavail_message(&chain.chain_id, next, &ch, &missing));
            let u = crate::setcert::Unavail { epoch: next, content_hash: ch, hashes: missing, sigs: [(me.to_owned(), sig)].into() };
            let v = verifier(chain);
            let merged = { let e = engine(chain).lock(); sa::on_unavail(chain, &e, u, &v) };
            warn!("[setcert] signed bodies-unavailable for epoch {next}");
            return merged;
        }
    }
    if rebroadcast { return sa::unavail_pending(next); }
    None
}
pub fn apply_view() -> serde_json::Value {
    let (a, t, h) = *APPLY.lock();
    serde_json::json!({ "applied_upto": a, "tip": t, "lag": t.saturating_sub(a), "halted": h })
}

/// HTTP sources for missing bodies: the sync peers plus HONE_BODY_FALLBACK (comma list;
/// default the public node, "off" to disable).
pub fn body_http_sources(peers: &[String]) -> Vec<String> {
    let mut v = peers.to_vec();
    let fb = std::env::var("HONE_BODY_FALLBACK").unwrap_or_else(|_| "https://honemesh.net/chain".into());
    if fb != "off" { v.extend(fb.split(',').map(|s| s.trim().trim_end_matches('/').to_owned()).filter(|s| !s.is_empty())); }
    v.dedup(); v
}

static HTTP_BUSY: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
/// Fetch the kept certified sets from..=to over HTTP and offer their bodies (each is
/// matched by hash on apply and signature-checked by the normal apply path).
fn fetch_sets_http(sources: Vec<String>, from: u64, to: u64) {
    use std::sync::atomic::Ordering::*;
    if sources.is_empty() || HTTP_BUSY.swap(true, AcqRel) { return; }
    tokio::spawn(async move {
        if let Ok(http) = reqwest::Client::builder().timeout(std::time::Duration::from_secs(20)).build() {
            for p in &sources {
                let url = format!("{p}/api/sync/epoch_entries?from={from}&to={to}&certified=1");
                let Ok(r) = http.get(&url).send().await else { continue };
                let Ok(v) = r.json::<serde_json::Value>().await else { continue };
                let mut n = 0;
                for set in v["certified"].as_array().into_iter().flatten() {
                    for r in set["entries"].as_array().into_iter().flatten() {
                        if let Ok(x) = serde_json::from_value::<LedgerEntry>(r["entry"].clone()) {
                            sa::offer_body(x, r["sig"].as_str().map(str::to_owned)); n += 1;
                        }
                    }
                }
                info!("[setcert] http body fetch {from}..{to} from {p}: {n} bodies");
                if n > 0 { break; }
            }
        }
        HTTP_BUSY.store(false, Release);
    });
}

/// Missing hashes of `next` plus those of the following final certs (up to 512).
pub fn missing_ahead(chain: &Chain, e: &Engine, next: u64, missing: &[String]) -> Vec<String> {
    let mut v = missing.to_vec();
    for t in next + 1..=next + BODY_LOOKAHEAD {
        let Some(c) = e.final_cert(t) else { break };
        for h in &c.content.hashes {
            if v.len() >= 512 { return v; }
            if sa::body(chain, h).is_none() && !v.contains(h) { v.push(h.clone()); }
        }
    }
    v
}

/// (epoch waiting for bodies, current epoch when that wait began).
static STALL: Mutex<(u64, u64)> = parking_lot::const_mutex((0, 0));

/// Healer-alert decision for a wait on `next` at `cur` (pure, so it is testable).
pub fn body_wait_alert(stall: &mut (u64, u64), next: u64, cur: u64) -> Option<u64> {
    if stall.0 != next { *stall = (next, cur); }
    let waited = cur.saturating_sub(stall.1);
    (waited >= BODY_HALT_EPOCHS).then_some(waited)
}

fn voters_now(chain: &Chain) -> Vec<String> { sa::legacy_voters(chain) }
/// Legacy set plus the scheduled sets this node's applied state holds.
fn refresh_sets(e: &mut Engine, chain: &Chain) {
    let applied = sa::applied_upto(chain);
    e.set_voters(voters_now(chain));
    e.set_schedule(sa::voter_schedule(chain), applied);
    // Once scheduled sets are on, finality never runs more than half the change delay ahead
    // of what this node applied, so every set change is known before the epochs it governs.
    let on = chain.current_epoch() >= sa::voter_set_epoch();
    e.set_vote_ceiling(if on { applied.saturating_add(hone_types::VOTER_SET_DELAY / 2) } else { u64::MAX });
}

/// The engine once the driver has built it; None while it is starting.
pub fn try_engine() -> Option<&'static Mutex<Engine>> { ENGINE.get() }

pub fn engine(chain: &Chain) -> &'static Mutex<Engine> {
    ENGINE.get_or_init(|| {
        let mut e = Engine::new(&chain.chain_id, sa::activation(), voters_now(chain));
        e.set_schedule(sa::voter_schedule(chain), sa::applied_upto(chain));
        // After a restart, continue from the last applied epoch (its final cert is in state).
        let up = sa::applied_upto(chain);
        if up >= sa::activation() {
            if let Some((l, round)) = sa::applied_link(chain, up) { e.resume(up, l); e.set_anchor_round(round); }
        }
        // Own PROPs and votes sent before a restart: re-send exactly those.
        if let Some(j) = std::fs::read(own_path()).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()) {
            let props: Vec<Prop> = serde_json::from_value(j["props"].clone()).unwrap_or_default();
            let votes: Vec<Vote> = serde_json::from_value(j["votes"].clone()).unwrap_or_default();
            // The journal's proof of absence (stall recovery rule 3) only from an intact v2
            // journal whose every vote is this node's own and verifies; anything else: none.
            let v = verifier(chain);
            let mine = |id: &str| crate::sign_guard::me() == Some(id) || voter_id() == Some(id);
            let intact = j["v"].as_u64() == Some(2)
                && votes.iter().all(|x| mine(&x.voter) && v(&x.voter, x.epoch, &x.digest(&chain.chain_id), &x.sig))
                && props.iter().all(|p| mine(&p.voter) && v(&p.voter, p.epoch, &crate::setcert::prop_message(&chain.chain_id, p), &p.sig));
            let from = j["covered_from"].as_u64().filter(|_| intact);
            if from.is_none() { warn!("[setcert] vote journal gives no proof of absence (old format, foreign or bad signatures): the floor rule holds"); }
            e.set_journal_from(from);
            let adopted: Vec<u64> = serde_json::from_value(j["adopted"].clone()).unwrap_or_default();
            if !props.is_empty() || !votes.is_empty() {
                info!("[setcert] restored {} own prop(s) and {} vote(s) from before the restart", props.len(), votes.len());
            }
            {
                let mut g = crate::sign_guard::guard().lock();
                for p in &props { g.signed(crate::sign_guard::SET_PROP, p.epoch, &p.sig); }
                for v in &votes { g.signed(crate::sign_guard::SET_VOTE, v.epoch, &v.sig); }
            }
            // Re-send only what this node can still back with bodies (state swap 2026-11-15).
            let held_back = sa::restore_into(&mut e, chain, props, votes);
            for c in serde_json::from_value::<Vec<Cert>>(j["certs"].clone()).unwrap_or_default() { e.on_cert(c, &v); }
            e.set_adopted(adopted);
            if held_back > 0 { warn!("[setcert] {held_back} own prop(s)/vote(s) from before the restart name bodies no longer held: kept as state, not re-sent"); }
            e.stamp_restored(now_ms());
        }
        // After the journal: a recorded floor above every journaled vote voids its proof there.
        if let Some(v) = std::fs::read_to_string(voted_path()).ok().and_then(|s| s.trim().parse::<u64>().ok()) { e.set_vote_floor(v); }
        e.set_vote_floor(crate::sign_guard::guard().lock().persisted_floor(crate::sign_guard::SET_VOTE));
        let r = load_recovery();
        *RECOVERY_SET_AT.lock() = r.as_ref().map(|r| r.set_at);
        e.set_accept_lost_final(r.as_ref().is_some_and(|r| r.accept_lost_final));
        if let Some(r) = &r { *PROBE.lock() = Some((r.from, r.to + 1)); e.set_recovery_after(now_ms() + RECOVERY_PROBE_MS); }
        e.set_recovery(r.map(|r| (r.from, r.to)));
        Mutex::new(e)
    })
}

fn now_ms() -> u64 { crate::utils::now_ms() }

/// Local (not chain) record of this voter's highest voted epoch, so a restart never votes twice.
fn voted_path() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var("HONE_DATA_DIR").unwrap_or_else(|_| ".".into())).join("setcert_voted")
}
/// Local record of this voter's own PROPs and latest votes of non-final epochs, written
/// before they are sent (restored after a restart, see Engine::restore_own).
fn own_path() -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var("HONE_DATA_DIR").unwrap_or_else(|_| ".".into())).join("setcert_own.json")
}
/// The vote journal: own PROPs and votes from the first UNAPPLIED epoch on (a final epoch
/// not yet applied is lost on restart otherwise, 2026-12-10), plus `covered_from`: every own
/// vote at or above it is in this file. Written and fsynced (file, then folder) before
/// anything is sent; false if that failed, and then nothing may be sent.
/// First epoch the journal holds (see persist_own).
fn journal_start(e: &Engine, applied: u64) -> u64 {
    e.last_final().map(|x| x + 1).unwrap_or(e.activation).min(applied + 1).max(e.activation)
}
fn persist_own(e: &Engine, me: &str, applied: u64) -> bool {
    let from = journal_start(e, applied);
    let (mut props, votes) = e.own_since(me, from);
    // Both names this machine signs under (around a change of the voter list).
    for id in [crate::sign_guard::me(), voter_id()].into_iter().flatten().filter(|id| *id != me) { props.extend(e.own_since(id, from).0); }
    let covered = e.journal_from().map(|j| j.max(from));
    let mut body = serde_json::json!({ "v": 2, "covered_from": covered, "adopted": e.adopted_since(from), "props": props, "votes": votes });
    let certs = e.own_certs(from);
    if !certs.is_empty() { body["certs"] = serde_json::json!(certs); }
    let body = serde_json::to_vec(&body).unwrap_or_default();
    match write_durable(&own_path(), &body) {
        Ok(()) => true,
        Err(err) => { tracing::error!("[setcert] vote journal write failed ({err}): sending nothing until it works"); false }
    }
}
/// Write `body` to `p` atomically and durably: temp file, fsync, rename, fsync the folder.
/// The temp file is new and uniquely named (create_new never follows or reuses a planted
/// file or link); rename replaces a link at `p` itself, never its target. Voters run on
/// Linux (ext4): on Windows the folder sync is not available and durability is weaker.
pub fn write_durable(p: &std::path::Path, body: &[u8]) -> std::io::Result<()> { write_file(p, body, true) }
/// Atomic but not fsynced (sign floors, setcert_voted: written per signature on the driver,
/// a second line of defence behind the fsynced journal).
pub fn write_atomic(p: &std::path::Path, body: &[u8]) -> std::io::Result<()> { write_file(p, body, false) }
fn write_file(p: &std::path::Path, body: &[u8], sync: bool) -> std::io::Result<()> {
    use std::io::Write;
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let name = format!(".{}.{}.{}.{n}.tmp", p.file_name().and_then(|x| x.to_str()).unwrap_or("f"), std::process::id(), crate::utils::now_ms());
    let tmp = p.with_file_name(name);
    let res = (|| {
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).open(&tmp)?;
        f.write_all(body)?;
        if sync { f.sync_all()?; }
        std::fs::rename(&tmp, p)?;
        if sync { sync_dir(p) } else { Ok(()) }
    })();
    if res.is_err() { let _ = std::fs::remove_file(&tmp); }
    res
}
/// Folder sync; a file system that does not support it (EINVAL / unsupported, e.g. some
/// 9p/FUSE mounts) counts as done, logged once, so a voter is never muted by it.
fn sync_dir(_p: &std::path::Path) -> std::io::Result<()> {
    #[cfg(unix)]
    if let Some(d) = _p.parent() {
        let r = std::fs::File::open(if d.as_os_str().is_empty() { std::path::Path::new(".") } else { d })?.sync_all();
        if let Err(e) = r {
            if e.raw_os_error() == Some(libc::EINVAL) || e.kind() == std::io::ErrorKind::Unsupported {
                static ONCE: std::sync::Once = std::sync::Once::new();
                ONCE.call_once(|| warn!("[setcert] this file system cannot sync folders: writes are atomic but less durable"));
            } else { return Err(e); }
        }
    }
    Ok(())
}
/// Remove `p` durably (a cancelled recovery must not come back after a power cut).
fn remove_durable(p: &std::path::Path) -> bool {
    match std::fs::remove_file(p) {
        Ok(()) => sync_dir(p).is_ok(),
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}
/// The operator request file, only if it is a plain small file (never a link or a pipe).
fn read_request() -> Option<Vec<u8>> {
    let m = std::fs::symlink_metadata(request_path()).ok()?;
    if !m.file_type().is_file() || m.len() > 65_536 { let _ = std::fs::remove_file(request_path()); return None; }
    std::fs::read(request_path()).ok()
}

// ── Stall recovery: operator request (`hone-node recover`) ───────────────────────────
// Local admin only: the request is a file in HONE_DATA_DIR (no network surface). The driver
// checks it against the live engine (Engine::recovery_check), answers in the status file and
// logs every request. Dry run unless "execute"; an approved range is kept on disk (a restart
// mid-recovery continues it) and ends by itself once the range is final or after
// RECOVERY_TTL_EPOCHS.
/// A backstop only (24 h): a recovery normally ends when its range is final or on cancel,
/// so a second operator acting hours later still finds the first one's approval.
pub const RECOVERY_TTL_EPOCHS: u64 = 2_880;
/// When the active recovery was approved (memory: a failed file read never ends it).
static RECOVERY_SET_AT: Mutex<Option<u64>> = parking_lot::const_mutex(None);
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, PartialEq)]
pub struct Recovery { pub from: u64, pub to: u64, pub set_at: u64, #[serde(default)] pub accept_lost_final: bool }
/// A request older (or newer) than this is refused: an unanswered `--execute` must never run
/// later against a different state.
pub const REQUEST_MAX_AGE_MS: u64 = 60_000;
/// After an approval (and after a restart with one active) peers are asked for the range's
/// certs; recovery votes wait this long for their answers.
pub const RECOVERY_PROBE_MS: u64 = 60_000;
/// A range to ask peers for (set by recovery_step, sent by the driver).
static PROBE: Mutex<Option<(u64, u64)>> = parking_lot::const_mutex(None);
fn data_file(name: &str) -> std::path::PathBuf {
    std::path::PathBuf::from(std::env::var("HONE_DATA_DIR").unwrap_or_else(|_| ".".into())).join(name)
}
pub fn request_path() -> std::path::PathBuf { data_file("setcert_recover_request.json") }
pub fn status_path() -> std::path::PathBuf { data_file("setcert_recover_status.json") }
fn recovery_path() -> std::path::PathBuf { data_file("setcert_recovery.json") }
/// The approved range on disk, only if it is well-formed (a planted or damaged file with a
/// reversed, oversized or future-dated range is ignored and logged).
fn load_recovery() -> Option<Recovery> {
    let r: Recovery = std::fs::read(recovery_path()).ok().and_then(|b| serde_json::from_slice(&b).ok())?;
    let ok = recovery_valid(&r);
    if !ok { warn!("[setcert] ignoring malformed {}", recovery_path().display()); }
    ok.then_some(r)
}
pub fn recovery_valid(r: &Recovery) -> bool {
    r.from <= r.to && r.to - r.from < crate::setcert::RECOVERY_MAX_EPOCHS && r.set_at < u64::MAX / 2
}
fn log_recovery(line: &serde_json::Value) {
    use std::io::Write;
    warn!("[setcert] recovery: {line}");
    let mut o = std::fs::OpenOptions::new();
    o.create(true).append(true);
    #[cfg(unix)]
    { use std::os::unix::fs::OpenOptionsExt; o.custom_flags(libc::O_NOFOLLOW); }
    if let Ok(mut f) = o.open(data_file("setcert_recovery.log")) { let _ = writeln!(f, "{line}"); }
}
static LAST_RESULT: Mutex<Option<serde_json::Value>> = parking_lot::const_mutex(None);

/// Handle one operator request (pure over the engine, so it is testable): the answer, and the
/// recovery to keep (Some(None) clears it, None leaves it).
pub fn handle_request(e: &Engine, me: &str, req: &serde_json::Value, applied: u64, cur: u64) -> (serde_json::Value, Option<Option<Recovery>>) {
    let id = req["id"].clone();
    let age = req["at_ms"].as_u64().map(|t| crate::utils::now_ms().abs_diff(t));
    if age.map_or(true, |a| a > REQUEST_MAX_AGE_MS) {
        return (serde_json::json!({ "id": id, "ok": false, "refused": ["request is stale or undated (older than 60 s): run the command again"] }), None);
    }
    if req["cancel"].as_bool() == Some(true) {
        return (serde_json::json!({ "id": id, "ok": true, "cancelled": e.recovery() }), Some(None));
    }
    let (Some(from), Some(to)) = (req["from"].as_u64(), req["to"].as_u64()) else {
        return (serde_json::json!({ "id": id, "ok": false, "refused": ["from and to are required"] }), None);
    };
    let execute = req["execute"].as_bool() == Some(true);
    match e.recovery_check(me, from, to, applied, req["accept_lost_final"].as_bool() == Some(true)) {
        Err(why) => (serde_json::json!({ "id": id, "ok": false, "from": from, "to": to, "execute": execute, "refused": why }), None),
        Ok(lost) => {
            let accept = req["accept_lost_final"].as_bool() == Some(true);
            let keep = execute.then(|| Some(Recovery { from, to, set_at: cur, accept_lost_final: accept }));
            (serde_json::json!({ "id": id, "ok": true, "from": from, "to": to, "execute": execute, "lost_here": lost,
                "effect": if execute { "approved: peers are asked for the range's certs first (60 s); then this voter re-votes its lost epochs in a recovery round once each epoch's parent chains to the last final epoch; every other voter that lost them must run the same command" }
                          else { "dry run: nothing changed; add --execute to approve" } }), keep)
        }
    }
}

/// Driver step: expire a finished recovery, take an operator request, write the status file.
fn recovery_step(e: &mut Engine, me: &str, applied: u64, cur: u64, write_status: bool) {
    if let Some((_, to)) = e.recovery() {
        // Ends once finality is well past the range (certs formed during recovery just after
        // it are settled too), so the linked-first rule stops by itself.
        let done = e.last_final().is_some_and(|lf| lf >= to.saturating_add(crate::setcert::LOST_VOTE_STALL_EPOCHS));
        // Dated in the future (planted, or the clock went back): ends now, never lasts forever.
        // (Ten epochs of grace for a clock stepping back, e.g. a Pi booting on a saved time.)
        let old = RECOVERY_SET_AT.lock().map_or(true, |s| s > cur.saturating_add(10) || cur > s.saturating_add(RECOVERY_TTL_EPOCHS));
        if done || old {
            e.set_recovery(None);
            *RECOVERY_SET_AT.lock() = None;
            remove_durable(&recovery_path());
            log_recovery(&serde_json::json!({ "ended": to, "reason": if done { "range final" } else { "expired" }, "epoch": cur }));
        }
    }
    let mut answered = false;
    if let Some(b) = read_request() {
        // Taken durably: a power cut must not bring a request back to run again.
        let _ = remove_durable(&request_path());
        let req = serde_json::from_slice::<serde_json::Value>(&b).unwrap_or_default();
        let (mut res, keep) = handle_request(e, me, &req, applied, cur);
        if let Some(k) = keep {
            let saved = match &k {
                Some(r) => write_durable(&recovery_path(), &serde_json::to_vec(r).unwrap_or_default()).is_ok(),
                None => remove_durable(&recovery_path()),
            };
            if saved {
                *RECOVERY_SET_AT.lock() = k.as_ref().map(|r| r.set_at);
                e.set_accept_lost_final(k.as_ref().is_some_and(|r| r.accept_lost_final));
                if let Some(r) = &k { *PROBE.lock() = Some((r.from, r.to + 1)); e.set_recovery_after(now_ms() + RECOVERY_PROBE_MS); }
                e.set_recovery(k.map(|r| (r.from, r.to)));
            } else {
                res["ok"] = false.into();
                res["refused"] = serde_json::json!(["could not record the change on disk: nothing changed"]);
            }
        }
        log_recovery(&serde_json::json!({ "request": req, "result": res, "epoch": cur }));
        *LAST_RESULT.lock() = Some(res);
        answered = true;
    }
    if write_status || answered {
        let v = recovery_view(e, me, applied, cur);
        let _ = write_durable(&status_path(), &serde_json::to_vec_pretty(&v).unwrap_or_default());
    }
}

/// Stall status (status file, GET /api/setcert/recover, `hone-node recover status`).
pub fn recovery_view(e: &Engine, me: &str, applied: u64, cur: u64) -> serde_json::Value {
    let next = applied + 1;
    let lf = e.last_final();
    let open = lf.map_or(e.activation, |x| x + 1);
    let lost: Vec<u64> = (open..=e.vote_floor().min(open + crate::setcert::RECOVERY_MAX_EPOCHS - 1)).filter(|t| e.lost_here(me, *t)).collect();
    let stalled = cur >= next + sa::GAP_ALERT_EPOCHS;
    let cause = if !stalled { "none" }
        else if !lost.is_empty() { "lost own votes: run `hone-node recover run` on every voter that lists them" }
        else if lf.is_some_and(|x| x > applied) { "certified but not applied (missing bodies: see /api/setcert/halt)" }
        else { "no certificate yet: waiting for votes (self-healing: re-broadcast, cert fetch, adopted and journaled votes)" };
    let hint = (!lost.is_empty()).then(|| format!("hone-node recover run --from {} --to {}", lost[0], lost[lost.len() - 1]));
    serde_json::json!({ "me": me, "epoch": cur, "written_ms": crate::utils::now_ms(), "applied_upto": applied, "last_final": lf, "stalled": stalled, "cause": cause,
        "vote_floor": e.vote_floor(), "journal_from": e.journal_from(), "lost_here": lost, "suggested": hint,
        "recovery": e.recovery().map(|(a, b)| serde_json::json!({ "from": a, "to": b })),
        "last_request": LAST_RESULT.lock().clone() })
}
/// The public part (the HTTP API can sit behind a proxy): no voter detail, no request echo.
pub fn recover_status(chain: &Chain) -> serde_json::Value {
    let Some(m) = try_engine() else { return serde_json::json!({ "starting": true }) };
    let me = crate::sign_guard::me().unwrap_or("");
    let v = recovery_view(&m.lock(), me, sa::applied_upto(chain), chain.current_epoch());
    serde_json::json!({ "stalled": v["stalled"], "cause": v["cause"], "applied_upto": v["applied_upto"],
        "last_final": v["last_final"], "recovery_active": !v["recovery"].is_null() })
}

/// `hone-node recover status | run --from A --to B [--execute] | cancel` [--data-dir D]:
/// talks to the running node through files in its data folder (local admin only). Exit code
/// 0 ok, 1 refused or no answer, 2 usage.
pub fn recover_cli(args: &[String]) -> i32 {
    let flag = |k: &str| args.iter().position(|a| a == k).and_then(|i| args.get(i + 1)).cloned();
    if let Some(d) = flag("--data-dir") { std::env::set_var("HONE_DATA_DIR", d); }
    let usage = "usage: hone-node recover status | run --from <epoch> --to <epoch> [--execute] [--accept-lost-final] | cancel  --data-dir <dir>";
    // Never the "." default: under sudo HONE_DATA_DIR is gone and "." may be another node.
    if std::env::var("HONE_DATA_DIR").map_or(true, |d| d.trim().is_empty()) { eprintln!("{usage}\n(--data-dir or HONE_DATA_DIR is required)"); return 2; }
    // Run as the node's own user (sudo -u <user>): root writing into a folder that user owns
    // could be steered onto system files.
    #[cfg(unix)]
    if unsafe { libc::geteuid() } == 0 { eprintln!("refusing to run as root: run as the node's user, e.g. sudo -u hone hone-node recover ..."); return 2; }
    let print = |v: &serde_json::Value| println!("{}", serde_json::to_string_pretty(v).unwrap_or_default());
    match args.first().map(String::as_str) {
        Some("status") => match std::fs::read(status_path()).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok()) {
            Some(v) => {
                print(&v);
                let age = crate::utils::now_ms().saturating_sub(v["written_ms"].as_u64().unwrap_or(0));
                if age > 60_000 { eprintln!("status is {} s old: the node may not be running", age / 1000); 1 } else { 0 }
            }
            None => { eprintln!("no status at {} (is the node running with this HONE_DATA_DIR?)", status_path().display()); 1 }
        },
        Some(c @ ("run" | "cancel")) => {
            let id = format!("{}-{}", std::process::id(), crate::utils::now_ms());
            let at = crate::utils::now_ms();
            let req = if c == "cancel" { serde_json::json!({ "id": id, "at_ms": at, "cancel": true }) } else {
                let (Some(from), Some(to)) = (flag("--from").and_then(|x| x.parse::<u64>().ok()), flag("--to").and_then(|x| x.parse::<u64>().ok()))
                    else { eprintln!("{usage}"); return 2 };
                serde_json::json!({ "id": id, "at_ms": at, "from": from, "to": to, "execute": args.iter().any(|a| a == "--execute"),
                    "accept_lost_final": args.iter().any(|a| a == "--accept-lost-final") })
            };
            if let Err(err) = write_durable(&request_path(), &serde_json::to_vec(&req).unwrap_or_default()) {
                eprintln!("cannot write {}: {err}", request_path().display()); return 1;
            }
            for _ in 0..60 {
                std::thread::sleep(std::time::Duration::from_millis(500));
                let st = std::fs::read(status_path()).ok().and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
                if let Some(st) = st.filter(|s| s["last_request"]["id"] == req["id"]) {
                    print(&st);
                    return if st["last_request"]["ok"].as_bool() == Some(true) { 0 } else { 1 };
                }
            }
            eprintln!("no answer in 30 s (check `hone-node recover status` before retrying: ; the request may still be taken): is the node running with this data folder?");
            1
        }
        _ => { eprintln!("{usage}"); 2 }
    }
}

/// Engine revision last written to the journal.
static JOURNAL_REV: Mutex<u64> = parking_lot::const_mutex(u64::MAX);
/// Messages a failed journal write kept back: sent once a write succeeds.
static OUTBOX: Mutex<Vec<sa::Out>> = parking_lot::const_mutex(Vec::new());

/// A cert carrying `me`'s vote may leave only once that vote is journaled and fsynced: no
/// own vote waits in OUTBOX and the journal holds the engine's current state. A crash could
/// otherwise lose the record of a vote peers already saw (a double vote after restart).
fn cert_may_leave(c: &Cert, me: Option<&str>, outbox_empty: bool, journal_clean: bool) -> bool {
    // Unknown `me` (driver not started): treated as ours.
    !me.map_or(true, |m| c.votes.contains_key(m)) || (outbox_empty && journal_clean)
}
fn cert_ok(e: &Engine, c: &Cert) -> bool {
    let (empty, clean) = (OUTBOX.lock().is_empty(), e.rev() == *JOURNAL_REV.lock());
    cert_may_leave(c, crate::sign_guard::me(), empty, clean) && voter_id().map_or(true, |v| cert_may_leave(c, Some(v), empty, clean))
}

/// (epoch with no certificate, alert raised) for the gap alert.
static GAP: Mutex<u64> = parking_lot::const_mutex(0);

fn out_msg(o: &sa::Out) -> serde_json::Value {
    match o {
        sa::Out::P(p) => serde_json::json!({ "type": "set_prop", "prop": p, "nonce": now_ms() }),
        sa::Out::V(v) => serde_json::json!({ "type": "set_vote", "vote": v, "nonce": now_ms() }),
        sa::Out::C(c) => serde_json::json!({ "type": "set_cert", "cert": c, "nonce": now_ms() }),
    }
}

fn record_voted(epoch: u64) {
    let p = voted_path();
    let cur = std::fs::read_to_string(&p).ok().and_then(|s| s.trim().parse::<u64>().ok()).unwrap_or(0);
    if epoch > cur { let _ = write_atomic(&p, epoch.to_string().as_bytes()); }
}

fn verifier(chain: &Chain) -> impl Fn(&str, u64, &str, &str) -> bool + '_ {
    // Once scheduled sets are on, consensus messages verify only under the voter's machine key
    // for that epoch or its account ACTIVE key, never the posting key (it sits on phones;
    // adversary 1211).
    let strict = chain.current_epoch() >= sa::voter_set_epoch();
    move |voter: &str, epoch: u64, msg: &str, sig: &str| if strict { sa::keys_signed(chain, voter, epoch, msg, sig, true) }
        else { crate::verify_clock_signature(chain, voter, msg.as_bytes(), sig).is_ok() }
}

/// HONE_VOTER_ID and this machine's voter key, if configured.
static VOTER: std::sync::OnceLock<(String, ed25519_dalek::SigningKey)> = std::sync::OnceLock::new();
pub fn set_voter(id: String, k: ed25519_dalek::SigningKey) { let _ = VOTER.set((id, k)); }
pub fn voter_id() -> Option<&'static str> { VOTER.get().map(|(i, _)| i.as_str()) }
/// Who signs set-cert messages for `epoch`: the configured voter (and its machine key) when
/// the scheduled set governing `epoch` lists it, else the node id and seal key. A non-clock
/// (no seal key) never signs.
fn who<'a>(chain: &Chain, epoch: u64, me: &'a str, sk: Option<&'a ed25519_dalek::SigningKey>) -> (&'a str, Option<&'a ed25519_dalek::SigningKey>) {
    match (sk, VOTER.get()) {
        (Some(_), Some((id, k))) if sa::listed_at(chain, epoch, id) => (id.as_str(), Some(k)),
        _ => (me, sk),
    }
}

/// This machine's set-cert voter key: read from `path` (64 hex = the 32-byte seed), or made
/// here from the OS RNG and written owner-only. It never leaves the machine.
pub fn load_or_make_voter_key(path: &std::path::Path) -> anyhow::Result<ed25519_dalek::SigningKey> {
    match std::fs::read_to_string(path) {
        Ok(s) => {
            let b: [u8; 32] = hex::decode(s.trim())?.try_into().map_err(|_| anyhow::anyhow!("voter.key must hold 32 bytes hex"))?;
            return Ok(ed25519_dalek::SigningKey::from_bytes(&b));
        }
        // Only a missing file makes a new key: any other error must never replace the key a
        // voter change names (it would take a new quorum change to recover).
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => anyhow::bail!("cannot read {}: {e}", path.display()),
    }
    let k = ed25519_dalek::SigningKey::generate(&mut rand::rngs::OsRng);
    let tmp = path.with_extension("tmp");
    let _ = std::fs::remove_file(&tmp); // left by a crash before the rename
    {
        use std::io::Write;
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)] { use std::os::unix::fs::OpenOptionsExt; o.mode(0o600); }
        let mut f = o.open(&tmp)?;
        f.write_all(hex::encode(k.to_bytes()).as_bytes())?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)?;
    if let Some(d) = path.parent() { if let Ok(d) = std::fs::File::open(d) { let _ = d.sync_all(); } }
    Ok(k)
}

fn sign_with(sk: &ed25519_dalek::SigningKey) -> impl Fn(&str) -> String + '_ {
    use ed25519_dalek::Signer;
    move |m: &str| hex::encode(sk.sign(m.as_bytes()).to_bytes())
}

async fn send(cmd_tx: &tokio::sync::mpsc::Sender<NetCmd>, v: serde_json::Value) {
    if let Ok(data) = serde_json::to_vec(&v) {
        let _ = cmd_tx.send(NetCmd::Broadcast { topic: "hone/consensus", data }).await;
    }
}

/// At this node's quorum seal of `t`: a voter proposes its due pool entries.
pub async fn on_seal(chain: &Arc<Chain>, cmd_tx: &tokio::sync::mpsc::Sender<NetCmd>, me: &str,
    sk: Option<&ed25519_dalek::SigningKey>, t: u64)
{
    if !sa::active(t) || ENGINE.get().is_none() { return; }
    let (me, sk) = who(chain, t, me, sk);
    let Some(sk) = sk else { return };
    if !crate::sign_guard::ready() { return; }
    let hashes = sa::due_hashes(chain, t);
    let p = {
        let mut e = engine(chain).lock();
        refresh_sets(&mut e, chain);
        e.set_prop_floor(crate::sign_guard::floor(crate::sign_guard::SET_PROP));
        let p = e.propose(me, t, hashes, sa::d_report(), now_ms(), &sign_with(sk));
        // Not journaled: not sent (the driver's re-broadcast sends it once a write works).
        if p.is_some() && !persist_own(&e, me, sa::applied_upto(chain)) { return; }
        p
    };
    if let Some(p) = p {
        crate::sign_guard::signed(crate::sign_guard::SET_PROP, p.epoch, &p.sig);
        send(cmd_tx, serde_json::json!({ "type": "set_prop", "prop": p, "nonce": now_ms() })).await;
    }
}

/// A set_* message from gossip.
pub async fn on_msg(chain: &Arc<Chain>, cmd_tx: &tokio::sync::mpsc::Sender<NetCmd>, msg: serde_json::Value) {
    // Until the driver has built the engine (off the runtime), drop: everything is re-sent.
    if ENGINE.get().is_none() { return; }
    let ty = msg["type"].as_str().unwrap_or("");
    let v = verifier(chain);
    if ty == "set_unavail" {
        if let Ok(u) = serde_json::from_value::<crate::setcert::Unavail>(msg["unavail"].clone()) {
            let e = engine(chain).lock();
            let _ = sa::on_unavail(chain, &e, u, &v);
        }
        return;
    }
    // Sync before submit (spec 6b): a verified PROP / vote by our own key that this process
    // did not make raises the floor, or, after we came up, means a doppelganger.
    if let Some(me) = crate::sign_guard::me() {
        match ty {
            "set_prop" => if let Ok(p) = serde_json::from_value::<Prop>(msg["prop"].clone()) {
                if (p.voter == me || Some(p.voter.as_str()) == voter_id()) && v(&p.voter, p.epoch, &crate::setcert::prop_message(&chain.chain_id, &p), &p.sig) {
                    crate::sign_guard::observe_own(crate::sign_guard::SET_PROP, p.epoch, &p.sig);
                }
            },
            "set_vote" => if let Ok(x) = serde_json::from_value::<Vote>(msg["vote"].clone()) {
                if (x.voter == me || Some(x.voter.as_str()) == voter_id()) && v(&x.voter, x.epoch, &x.digest(&chain.chain_id), &x.sig) {
                    crate::sign_guard::observe_own(crate::sign_guard::SET_VOTE, x.epoch, &x.sig);
                }
            },
            _ => {}
        }
    }
    let formed: Option<Cert> = {
        let mut e = engine(chain).lock();
        match ty {
            "set_prop" => { if let Ok(p) = serde_json::from_value::<Prop>(msg["prop"].clone()) { e.on_prop(p, now_ms(), &v); } None }
            // A cert this vote completed carries our vote from the tally: held back while
            // that vote is unjournaled. Peers form it themselves.
            "set_vote" => serde_json::from_value::<Vote>(msg["vote"].clone()).ok().and_then(|x| e.on_vote(x, &v)).filter(|c| cert_ok(&e, c)),
            "set_cert" => { if let Ok(c) = serde_json::from_value::<Cert>(msg["cert"].clone()) { e.on_cert(c, &v); } None }
            _ => None,
        }
    };
    if ty == "sync_ents" {
        let mut n = 0;
        for r in msg["entries"].as_array().into_iter().flatten() {
            if let Ok(x) = serde_json::from_value::<LedgerEntry>(r["entry"].clone()) {
                sa::offer_body(x, r["sig"].as_str().map(str::to_owned)); n += 1;
            }
        }
        if n > 0 { info!("[setcert] {} missing bodies received over gossip", n); }
    }
    if let Some(c) = formed {
        send(cmd_tx, serde_json::json!({ "type": "set_cert", "cert": c, "nonce": now_ms() })).await;
    }
}

/// Answer a peer's "ents" (bodies by hash) or "certs" (final certs for a range) request.
pub fn answer(chain: &Chain, me: &str, kind: &str, from: u64, to: u64, hashes: &[String]) -> Vec<serde_json::Value> {
    match kind {
        "ents" => {
            let b = sa::serve_bodies(chain, &hashes[..hashes.len().min(512)], chain.current_epoch());
            if b.is_empty() { vec![] } else { vec![serde_json::json!({ "type": "sync_ents", "node_id": me, "entries": b, "nonce": now_ms() })] }
        }
        "certs" => {
            // Not built here: before the driver sets our identity the journal would not verify.
            let Some(e) = try_engine() else { return vec![] };
            let e = e.lock();
            // The gate after the applied fallback too: an applied cert can carry our vote.
            (from..=to.min(from + 31)).filter_map(|t| e.final_cert(t).cloned().or_else(|| sa::applied_cert(chain, t)).filter(|c| cert_ok(&e, c)))
                .map(|c| serde_json::json!({ "type": "set_cert", "cert": c, "nonce": now_ms() })).collect()
        }
        _ => vec![],
    }
}

/// Once a second: vote, finalize, apply in order, fetch what is missing.
pub async fn driver(chain: Arc<Chain>, cmd_tx: tokio::sync::mpsc::Sender<NetCmd>, me: String,
    sk: Arc<Option<ed25519_dalek::SigningKey>>, is_clock: bool, http_sources: Vec<String>)
{
    let mut last_fetch = 0u64;
    let mut last_rb = 0u64;
    let mut last_da = 0u64;
    let mut last_prune = 0u64;
    let mut last_ev = 0u64;
    crate::sign_guard::set_me(&me);
    // Build the engine (resume, restore own PROPs/votes, check their bodies) on a blocking
    // thread: on beastly 2026-11-15 this held a tokio worker for minutes and the API died.
    { let c = chain.clone(); let t0 = now_ms();
      let _ = tokio::task::spawn_blocking(move || { let _ = engine(&c); }).await;
      info!("[setcert] engine ready in {} ms", now_ms().saturating_sub(t0)); }
    loop {
        tokio::time::sleep(std::time::Duration::from_secs(1)).await;
        let cur = chain.current_epoch();
        if !sa::active(cur) { continue; }
        let rebroadcast = now_ms().saturating_sub(last_rb) >= sa::REBROADCAST_MS;
        if rebroadcast { last_rb = now_ms(); }
        // Sync before submit (spec 6b): observe-only until synced and past the doppelganger
        // wait; the engine never signs at or below the floors. (Outside the engine lock.)
        crate::sign_guard::tick(&chain, &me, cur);
        let guard_ready = crate::sign_guard::ready();
        let applied = sa::applied_upto(&chain);
        let (new, rb, finals) = {
            let mut e = engine(&chain).lock();
            refresh_sets(&mut e, &chain);
            e.set_tip(cur); // on every node, voter or not: bounds what is kept
            e.set_applied(applied);
            let (mut new, mut rb) = (Vec::new(), Vec::new());
            // Identity per epoch; the first open one for recovery.
            let (vme, vsk) = who(&chain, e.last_final().map_or(cur, |x| x + 1), &me, sk.as_ref().as_ref());
            if let (true, true, Some(k)) = (is_clock, guard_ready, vsk) {
                e.set_vote_floor(crate::sign_guard::floor(crate::sign_guard::SET_VOTE));
                // Only when set: unset must not clear a range approved by `recover run`.
                if let Ok(v) = std::env::var("HONE_SETCERT_RECOVERY") { e.set_recovery(Some(v).and_then(|v| { let (a, b) = v.split_once('-')?; Some((a.trim().parse().ok()?, b.trim().parse().ok()?)) })); }
                e.set_prop_floor(crate::sign_guard::floor(crate::sign_guard::SET_PROP));
                // No journal proof yet (first run, or the journal was lost or void): it starts
                // above the synced tip, since nothing above the tip was ever signed.
                if e.journal_from().is_none() { e.start_journal(cur); }
                recovery_step(&mut e, vme, applied, cur, rebroadcast);
                let (sign_me, sign_voter) = (sk.as_ref().as_ref().map(sign_with), VOTER.get().map(|(_, k)| sign_with(k)));
                let sign_vme = sign_with(k);
                let ident = |t: u64| -> (&str, crate::setcert::Sign) {
                    let (id, k) = who(&chain, t, &me, sk.as_ref().as_ref());
                    // By key, not by name: the voter id may equal the node id.
                    let by_voter = k.is_some_and(|k| VOTER.get().is_some_and(|(_, v)| std::ptr::eq(k, v)));
                    match (&sign_me, &sign_voter) {
                        (_, Some(s)) if by_voter => (id, s),
                        (Some(s), _) => (id, s),
                        _ => (vme, &sign_vme),
                    }
                };
                (new, rb) = sa::voter_step_as(&mut e, &chain, &ident, cur, now_ms(), sa::d_report(), rebroadcast);
                // Journal before sending: a restart re-sends these, never different ones. If
                // the write fails, nothing is sent (kept in OUTBOX until a write works).
                let mut ob = OUTBOX.lock();
                ob.append(&mut new);
                // ponytail: dropping the oldest unsent ones is safe (never sent; the engine
                // re-sends what it holds once a write works).
                let over = ob.len().saturating_sub(4_096);
                ob.drain(..over);
                let dirty = e.rev() != *JOURNAL_REV.lock();
                if !ob.is_empty() || dirty {
                    if persist_own(&e, vme, applied) {
                        new = std::mem::take(&mut *ob);
                        *JOURNAL_REV.lock() = e.rev();
                        // Held back while writes failed, then final and applied: below the
                        // journal now, so never sent (peers settled those epochs without it).
                        let from = journal_start(&e, applied);
                        new.retain(|o| match o { sa::Out::V(v) => v.epoch >= from, sa::Out::C(c) => c.epoch >= from, sa::Out::P(_) => true });
                    }
                    // The write failed: no cert carrying our vote leaves (OUTBOX is held here).
                    else { rb.retain(|o| matches!(o, sa::Out::C(c) if cert_may_leave(c, Some(vme), false, false))); }
                }
            } else if rebroadcast {
                recovery_step(&mut e, vme, applied, cur, true);
            }
            let finals = e.finalize();
            if let Some(t) = e.take_fork() {
                crate::state_healer::raise_alert(t, format!("CHAIN SPLIT: a certificate builds on another decision of epoch {t} than the one final here"));
                tracing::error!("[setcert] HEALER ALERT: CHAIN SPLIT at epoch {t}");
            }
            (new, rb, finals)
        };
        if let Some((a, b)) = PROBE.lock().take() {
            info!("[setcert] recovery: asking peers for certs {a}..{b} before any recovery vote");
            crate::epoch_sync::request(&cmd_tx, &me, "certs", a, b, 0);
        }
        // Every signature that leaves (re-broadcasts too) raises the floors.
        for o in new.iter().chain(rb.iter()) {
            match o {
                // Relayed PROPs of other voters are not our signatures.
                sa::Out::P(p) if p.voter == me || Some(p.voter.as_str()) == voter_id() => crate::sign_guard::signed(crate::sign_guard::SET_PROP, p.epoch, &p.sig),
                sa::Out::P(_) => {}
                sa::Out::V(v) => crate::sign_guard::signed(crate::sign_guard::SET_VOTE, v.epoch, &v.sig),
                sa::Out::C(_) => {}
            }
        }
        if let Some(m) = new.iter().chain(rb.iter()).filter_map(|o| if let sa::Out::V(v) = o { Some(v.epoch) } else { None }).max() { record_voted(m); }
        let catchup_props = new.iter().filter(|o| matches!(o, sa::Out::P(p) if p.epoch + 2 <= cur)).count();
        if catchup_props > 0 { info!("[setcert] catch-up: proposed {} sealed epoch(s) without a prop", catchup_props); }
        for o in new.iter().chain(rb.iter()) { send(&cmd_tx, out_msg(o)).await; }
        let _ = finals;
        // Gap alert: no certificate for the next epoch long after its seal.
        {
            let next = sa::applied_upto(&chain) + 1;
            let mut g = GAP.lock();
            if cur >= next + sa::GAP_ALERT_EPOCHS {
                if *g != next {
                    *g = next;
                    crate::state_healer::raise_alert(next, format!(
                        "setcert: no certificate for epoch {next} after {} epochs; finalization stalled", sa::GAP_ALERT_EPOCHS));
                    tracing::error!("[setcert] HEALER ALERT: no certificate for epoch {} after {} epochs (tip {})", next, sa::GAP_ALERT_EPOCHS, cur);
                }
            } else if *g != 0 && next > *g {
                *g = 0;
                crate::state_healer::clear_alerts("setcert: no certificate");
                info!("[setcert] certificates resumed (next {next}, tip {cur})");
            }
        }
        // A lagging applier: accept fetched final certs as a chain from what it applied.
        {
            let up = sa::applied_upto(&chain);
            if let Some((d, _)) = sa::applied_link(&chain, up) {
                let n = engine(&chain).lock().advance_lag(up, &d);
                if n > 0 { info!("[setcert] lagging apply: accepted {n} fetched final cert(s) from {}", up + 1); }
            }
        }
        { let mut a = APPLY.lock(); a.0 = sa::applied_upto(&chain); a.1 = cur; }
        // Pool keys of entries evicted from memory that can never apply: prune every 10 min.
        if now_ms().saturating_sub(last_prune) > 600_000 {
            last_prune = now_ms();
            let c = chain.clone();
            tokio::task::spawn_blocking(move || {
                let n = c.pool_prune_stale(sa::applied_upto(&c));
                if n > 0 { info!("[setcert] pending pool: pruned {n} entries too old to apply"); }
            });
        }
        // Data availability: bodies this voter lacks to vote are fetched like missing ones.
        if now_ms().saturating_sub(last_da) > 3_000 {
            let want = sa::da_due(now_ms());
            if !want.is_empty() {
                last_da = now_ms();
                crate::epoch_sync::request_hashes(&cmd_tx, &me, cur, &want);
            }
        }
        let (ume, usk) = who(&chain, sa::applied_upto(&chain) + 1, &me, sk.as_ref().as_ref());
        if let Some(u) = unavail_step(&chain, ume, usk, is_clock, cur, rebroadcast) {
            send(&cmd_tx, serde_json::json!({ "type": "set_unavail", "unavail": u, "nonce": now_ms() })).await;
        }
        // Conflicting double votes: put the proof on the chain (any node may; the first counts).
        if now_ms().saturating_sub(last_ev) > 60_000 {
            last_ev = now_ms();
            let found = engine(&chain).lock().evidence();
            for v in found {
                let pool = sa::pool_at(&chain, v.epoch);
                if pool > sa::pool_at(&chain, cur) { continue; } // the next list: its turn comes
                if pool.is_none_or(|p| sa::evicted(&chain, p, &v.voter) || sa::pool_at(&chain, cur) != pool) { engine(&chain).lock().drop_evidence(&v.voter); continue; }
                let d = |x| crate::setcert::vote_sig_digest(&chain.chain_id, v.epoch, v.round, x);
                let (a, b) = if d(&v.a) < d(&v.b) { (v.a.clone(), v.b.clone()) } else { (v.b.clone(), v.a.clone()) };
                if let Err(e) = sa::check_double_vote(&chain, &v.voter, v.epoch, v.round, &a, &b, cur, cur) {
                    warn!("[setcert] double vote of {} for epoch {} can't be proven on the chain: {e}", v.voter, v.epoch);
                    engine(&chain).lock().drop_evidence(&v.voter);
                    continue;
                }
                let entry = LedgerEntry::SetCertDoubleVote { voter: v.voter.clone(), vote_epoch: v.epoch, round: v.round, a, b, epoch: cur };
                match crate::local_submit::queue_own(&chain, &entry, false) {
                    Ok(_) => if let Some(data) = crate::local_submit::envelope(&entry, None) {
                        let _ = cmd_tx.send(NetCmd::Broadcast { topic: "hone/entries", data }).await;
                    },
                    Err(e) => warn!("[setcert] double-vote proof against {} not submitted: {e}", v.voter),
                }
            }
        }
        // Apply final certs strictly in order.
        loop {
            let next = sa::applied_upto(&chain) + 1;
            let cert = engine(&chain).lock().final_cert(next).cloned();
            // Lockstep with the reward driver from REWARD_SETTLE_EPOCH (reward race fix).
            if !sa::apply_allowed(&chain, next) { break; }
            let Some(cert) = cert else {
                // Behind with no cert for `next` (restart, missed gossip): ask the voters.
                if next + 3 < cur && now_ms().saturating_sub(last_fetch) > 10_000 {
                    last_fetch = now_ms();
                    crate::epoch_sync::request(&cmd_tx, &me, "certs", next, cur, 0);
                }
                break;
            };
            // A scheduled set is re-checked against applied state before its epoch applies: a
            // cert a node accepted while it did not yet know the set (lagging, or signed by
            // voters already retired) is never applied: it is dropped and fetched again.
            if let Some(why) = sa::scheduled_quorum_fails(&chain, &cert) {
                if !APPLY.lock().2 {
                    crate::state_healer::raise_alert(next, format!("setcert: epoch {next} cert {why}; applying halted"));
                    tracing::error!("[setcert] HEALER ALERT: epoch {} cert {}; applying halted", next, why);
                }
                APPLY.lock().2 = true;
                // Fetched again below and re-verified with the set applied state now holds.
                engine(&chain).lock().drop_certs(next);
                break;
            }
            match sa::apply_final(&chain, &cert) {
                Ok(_) => {
                    let was = STALL.lock().0 == next;
                    if was { *STALL.lock() = (0, 0); crate::state_healer::clear_alerts("setcert:"); }
                    APPLY.lock().2 = false;
                }
                Err(missing) => {
                    let waited = body_wait_alert(&mut STALL.lock(), next, cur);
                    if let Some(w) = waited {
                        crate::state_healer::raise_alert(next, format!(
                            "setcert: epoch {next} certified but {} bodies still missing after {w} epochs; applying halted",
                            missing.len()));
                        tracing::error!("[setcert] HEALER ALERT: epoch {} missing {} bodies for {} epochs; applying halted", next, missing.len(), w);
                        APPLY.lock().2 = true;
                    }
                    if cur.saturating_sub(STALL.lock().1) >= BODY_HTTP_AFTER_EPOCHS {
                        fetch_sets_http(http_sources.clone(), next, next + BODY_LOOKAHEAD - 1);
                    }
                    if now_ms().saturating_sub(last_fetch) > 3_000 {
                        last_fetch = now_ms();
                        let ahead = missing_ahead(&chain, &engine(&chain).lock(), next, &missing);
                        warn!("[setcert] epoch {} waits for {} missing bodies; fetching {} by hash (look-ahead)", next, missing.len(), ahead.len());
                        crate::epoch_sync::request_hashes(&cmd_tx, &me, next, &ahead);
                    }
                    break;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn a_cert_with_our_unjournaled_vote_never_leaves() {
        let votes = |who: &[&str]| who.iter().map(|w| (w.to_string(), "sig".to_string())).collect();
        let cert = |who: &[&str]| Cert { epoch: 7, round: 0, prev: String::new(), content: Default::default(), votes: votes(who), prev_round: None };
        let ours = cert(&["me", "peer"]);
        let theirs = cert(&["peer", "other"]);
        // Ours: only when no own vote waits in OUTBOX and the journal is current.
        assert!(cert_may_leave(&ours, Some("me"), true, true));
        assert!(!cert_may_leave(&ours, Some("me"), false, true));
        assert!(!cert_may_leave(&ours, Some("me"), true, false));
        assert!(!cert_may_leave(&ours, Some("me"), false, false));
        // Unknown identity: treated as ours.
        assert!(!cert_may_leave(&theirs, None, true, false));
        assert!(cert_may_leave(&theirs, None, true, true));
        // Peers' certs are relayed whatever our journal's state.
        assert!(cert_may_leave(&theirs, Some("me"), false, false));
    }
    #[test]
    fn body_sources_default_to_the_public_node_and_can_be_off() {
        std::env::remove_var("HONE_BODY_FALLBACK");
        let v = body_http_sources(&["http://192.168.68.75:4242".into()]);
        assert_eq!(v, vec!["http://192.168.68.75:4242".to_string(), "https://honemesh.net/chain".to_string()]);
        std::env::set_var("HONE_BODY_FALLBACK", "off");
        assert_eq!(body_http_sources(&[]), Vec::<String>::new());
        std::env::remove_var("HONE_BODY_FALLBACK");
    }

    /// The operator request: dry run by default (nothing kept), execute keeps the range,
    /// refusals name every reason, cancel clears; the durable write round-trips.
    #[test]
    fn recover_request_is_dry_run_by_default_and_refuses_finalized_heights() {
        let vs: Vec<String> = ["a", "b", "c"].iter().map(|s| s.to_string()).collect();
        let mut e = Engine::new("hone-test", 1_000, vs);
        e.resume(1_000, "d1000".into());
        e.set_vote_floor(1_010);
        e.set_tip(1_060);
        let (r, keep) = handle_request(&e, "a", &serde_json::json!({ "id": 1, "at_ms": crate::utils::now_ms(), "from": 1_001, "to": 1_010 }), 1_000, 1_060);
        assert_eq!((r["ok"].as_bool(), keep), (Some(true), None), "dry run: {r}");
        assert_eq!(r["lost_here"].as_array().unwrap().len(), 10);
        let (r, keep) = handle_request(&e, "a", &serde_json::json!({ "id": 2, "at_ms": crate::utils::now_ms(), "from": 1_001, "to": 1_010, "execute": true }), 1_000, 1_060);
        assert_eq!(keep, Some(Some(Recovery { from: 1_001, to: 1_010, set_at: 1_060, accept_lost_final: false })), "{r}");
        // An unanswered request taken later (or undated) never runs.
        let (r, keep) = handle_request(&e, "a", &serde_json::json!({ "id": 6, "at_ms": crate::utils::now_ms() - 61_000, "from": 1_001, "to": 1_010, "execute": true }), 1_000, 1_060);
        assert!(r["ok"] == false && keep.is_none() && r["refused"].to_string().contains("stale"), "{r}");
        let (r, keep) = handle_request(&e, "a", &serde_json::json!({ "id": 7, "from": 1_001, "to": 1_010, "execute": true }), 1_000, 1_060);
        assert!(r["ok"] == false && keep.is_none(), "{r}");
        let (r, keep) = handle_request(&e, "a", &serde_json::json!({ "id": 3, "at_ms": crate::utils::now_ms(), "from": 990, "to": 1_010, "execute": true }), 1_000, 1_060);
        assert!(r["ok"] == false && keep.is_none() && r["refused"].to_string().contains("already applied"), "{r}");
        let (r, keep) = handle_request(&e, "a", &serde_json::json!({ "id": 4 }), 1_000, 1_060);
        assert!(r["ok"] == false && keep.is_none());
        let (_, keep) = handle_request(&e, "a", &serde_json::json!({ "id": 5, "at_ms": crate::utils::now_ms(), "cancel": true }), 1_000, 1_060);
        assert_eq!(keep, Some(None));
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("j.json");
        write_durable(&p, b"one").unwrap();
        write_durable(&p, b"two").unwrap();
        assert_eq!(std::fs::read(&p).unwrap(), b"two");
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 1, "no temp file left");
        // A planted recovery file with a reversed, oversized or overflowing range is ignored.
        assert!(recovery_valid(&Recovery { from: 1, to: 5, set_at: 10, accept_lost_final: false }));
        for bad in [Recovery { from: 5, to: 1, set_at: 10, accept_lost_final: false }, Recovery { from: 0, to: u64::MAX, set_at: 10, accept_lost_final: false },
                    Recovery { from: 1, to: 5, set_at: u64::MAX - 100, accept_lost_final: false }] { assert!(!recovery_valid(&bad), "{bad:?}"); }
    }

    /// A link planted where the node writes its files never redirects the write.
    #[cfg(unix)]
    #[test]
    fn durable_writes_never_follow_a_planted_link() {
        let d = tempfile::tempdir().unwrap();
        let target = d.path().join("precious");
        std::fs::write(&target, b"keep").unwrap();
        let p = d.path().join("setcert_recover_request.json");
        std::os::unix::fs::symlink(&target, &p).unwrap();
        std::os::unix::fs::symlink(&target, p.with_extension("tmp")).unwrap();
        write_durable(&p, b"{}").unwrap();
        assert_eq!(std::fs::read(&target).unwrap(), b"keep", "the link's target is untouched");
        assert_eq!(std::fs::read(&p).unwrap(), b"{}");
    }

    #[test]
    fn missing_body_alert_after_20_epochs_of_the_same_wait() {
        let mut st = (0, 0);
        assert_eq!(body_wait_alert(&mut st, 500, 505), None);
        assert_eq!(body_wait_alert(&mut st, 500, 524), None);
        assert_eq!(body_wait_alert(&mut st, 500, 525), Some(20));
        // A new epoch waiting restarts the count.
        assert_eq!(body_wait_alert(&mut st, 501, 530), None);
        assert_eq!(body_wait_alert(&mut st, 501, 550), Some(20));
    }
}

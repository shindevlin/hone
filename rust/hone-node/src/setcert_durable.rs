//! Durable settled certificates (incident 2026-12-10/11). A set cert is final once the next
//! epoch's cert names it, often many epochs before its set is applied (bodies, reward
//! lockstep). Those finals lived only in memory: when beastly and grouchly restarted, the
//! finals of 457137..457169 (13+ epochs ahead of apply) were gone everywhere and the vote
//! floor forbade voting them again: 17 hours of stall.
//!
//! The vote journal (setcert_node::persist_own, stall recovery) keeps this node's own votes
//! from the first unapplied epoch, fsynced before anything is sent. This module adds the
//! finals themselves:
//!  1. Every final cert (and the cert that made the newest one final) is written to RocksDB
//!     in one synced batch in the same driver tick it becomes final, before the node sends
//!     anything else. If that write fails, the node signs and sends nothing until it works
//!     (HOLD).
//!  2. On start, after the journal is restored, persisted finals above the applied epoch are
//!     reloaded (each checked as the next link of the chain, with a verified voter quorum)
//!     before any vote, so the node continues from its true finality and applies without
//!     waiting for peers.
//!  3. A persisted final that cannot be restored (torn, tampered) seals its epoch: this node
//!     never signs it again, operator recovery included; peers' certs bring it back.
use std::sync::atomic::{AtomicBool, Ordering};

use tracing::{error, warn};

use crate::chain::Chain;
use crate::setcert::{Cert, Engine, Prop, Verify, Vote};
use crate::setcert_apply as sa;

const FIN_PREFIX: &str = "setcert_fin:";
const WITNESS_KEY: &str = "setcert_fin_witness";
fn fin_key(t: u64) -> String { format!("{FIN_PREFIX}{t:016x}") }

/// Process-wide: true while a final this node holds is not yet on disk. The node signs and
/// sends nothing while it is set.
static HOLD: AtomicBool = AtomicBool::new(false);
pub fn held() -> bool { HOLD.load(Ordering::SeqCst) }
/// Set or clear the hold; a change raises or clears a healer alert (a hold that lasts means a
/// failing disk or a RocksDB in its read-only error state: restart the node once it is fixed).
pub fn set_hold(on: bool) {
    if HOLD.swap(on, Ordering::SeqCst) == on { return; }
    if on { crate::state_healer::raise_alert(0, "setcert: final certs not written to disk; this voter signs no set votes until they are".into()); }
    else { crate::state_healer::clear_alerts("setcert: final certs not written"); }
}

#[cfg(test)]
thread_local!(pub static FAIL_WRITES: std::cell::Cell<u8> = const { std::cell::Cell::new(0) });
/// Test hook: FAIL_WRITES bit 1 fails fsynced file writes, bit 2 fails the RocksDB batch.
#[cfg(test)]
pub(crate) fn injected_failure(kind: u8) -> std::io::Result<()> {
    if FAIL_WRITES.with(|f| f.get()) & kind != 0 { Err(std::io::Error::new(std::io::ErrorKind::Other, "injected: disk full")) } else { Ok(()) }
}
#[cfg(not(test))]
#[inline(always)]
pub(crate) fn injected_failure(_: u8) -> std::io::Result<()> { Ok(()) }

/// One persisted final: the cert and the voter set it was final under (a later applied
/// state may change the set or its size; restore checks the quorum against this one).
#[derive(serde::Serialize, serde::Deserialize)]
struct Fin { cert: Cert, voters: Vec<String> }

/// Rule 1: persist every final cert above the applied epoch (those just returned by
/// Engine::finalize, and any a failed earlier write left out) and the witness of the newest,
/// in one synced batch. Finals at or below the applied epoch are dropped in the same batch
/// (applied state carries them from then on). `saved` is the caller's high-water mark (the
/// newest final already on disk; 0 after a start): only finals above it are written, and it
/// moves only once the batch is synced, so a failed write is retried in full next time.
/// A final missing from memory in that range is an error: a hole on disk would cut the reload.
pub fn save_finals(chain: &Chain, e: &Engine, saved: &mut u64) -> anyhow::Result<()> {
    let up = sa::applied_upto(chain);
    let Some(lf) = e.last_final() else { return Ok(()) };
    if lf <= *saved { return Ok(()); }
    injected_failure(2)?;
    let voters = e.voters().to_vec();
    let mut puts: Vec<(String, Vec<u8>)> = Vec::new();
    for t in (*saved).max(up) + 1..=lf {
        let c = e.final_cert(t).cloned().or_else(|| stored_final(chain, t).map(|f| f.cert))
            .ok_or_else(|| anyhow::anyhow!("final {t} is neither in memory nor on disk"))?;
        puts.push((fin_key(t), serde_json::to_vec(&Fin { cert: c, voters: voters.clone() })?));
    }
    if let Some(w) = e.witness(lf) { puts.push((WITNESS_KEY.into(), serde_json::to_vec(w)?)); }
    // Applied finals dropped in the same batch: the last 256 applied epochs by key (no scan
    // under the engine lock); load_finals clears any older leftovers at start.
    // ponytail: fixed window, a full scan here if apply ever jumps more than 256 between finals.
    let drop: Vec<String> = (up.saturating_sub(255)..=up).map(fin_key).collect();
    chain.store.state_write_sync(&puts, &drop)?;
    *saved = lf;
    Ok(())
}

/// A final persisted for epoch `t`, unchecked (see applicable_final).
fn stored_final(chain: &Chain, t: u64) -> Option<Fin> {
    chain.store.state_get(&fin_key(t)).and_then(|b| serde_json::from_slice::<Fin>(&b).ok())
}

/// What apply falls back to when memory dropped the final of the next epoch (more than 4,096
/// finals ahead of apply): the persisted one, only if this engine took it as final (epoch at
/// or below its last final, so never a sealed or refused record), it names the applied
/// epoch's final cert as prev, and it carries a verified quorum of the voters saved with it.
pub fn applicable_final(chain: &Chain, e: &Engine, verify: Verify) -> Option<Cert> {
    let up = sa::applied_upto(chain);
    let t = up + 1;
    if !e.last_final().is_some_and(|lf| t <= lf) { return None; }
    let f = stored_final(chain, t)?;
    let want = if t == e.activation { Some(crate::setcert::genesis_prev(t)) } else { applied_digest(chain, up) };
    if Some(f.cert.prev.as_str()) != want.as_deref() { return None; }
    e.with_quorum(f.cert, &f.voters, verify)
}

/// Digest of the final cert of the applied epoch `up` (its setcert_final:{up} record).
fn applied_digest(chain: &Chain, up: u64) -> Option<String> {
    let f = chain.store.state_get(&format!("setcert_final:{up}")).and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())?;
    Some(crate::setcert::digest(&chain.chain_id, up, f["round"].as_u64().unwrap_or(0) as u32,
        f["content_hash"].as_str().unwrap_or_default(), f["prev"].as_str().unwrap_or_default()))
}

/// Persisted finals at or below the applied epoch (no longer needed).
fn stale_keys(chain: &Chain) -> Vec<String> {
    let up = sa::applied_upto(chain);
    chain.store.state_keys_with_prefix(FIN_PREFIX).unwrap_or_default().into_iter()
        .filter(|k| u64::from_str_radix(&k[FIN_PREFIX.len()..], 16).map_or(true, |t| t <= up)).collect()
}

/// Rule 2: reload persisted finals above the applied epoch, in order, each only as the next
/// link of the chain with a verified quorum of the voters it was final under. Stops at the
/// first gap or refused record (what follows cannot be linked). Then the witness cert, so
/// peers can finalize the newest one too. Returns (restored, highest epoch on disk).
pub fn load_finals(chain: &Chain, e: &mut Engine, verify: Verify) -> (usize, u64) {
    let up = sa::applied_upto(chain);
    let top = chain.store.state_keys_with_prefix(FIN_PREFIX).unwrap_or_default().iter()
        .filter_map(|k| u64::from_str_radix(&k[FIN_PREFIX.len()..], 16).ok()).max().unwrap_or(0);
    let mut n = 0;
    let mut t = e.last_final().map_or(e.activation, |x| x + 1).max(up + 1);
    while let Some(b) = chain.store.state_get(&fin_key(t)) {
        let Ok(f) = serde_json::from_slice::<Fin>(&b) else { error!("[setcert] persisted final {t}: unreadable, not restored"); break };
        if !e.restore_final(f.cert, &f.voters, verify) { error!("[setcert] persisted final {t}: does not link to the final chain or lacks a quorum, not restored"); break; }
        n += 1; t += 1;
    }
    if let Some(w) = chain.store.state_get(WITNESS_KEY).and_then(|b| serde_json::from_slice::<Cert>(&b).ok()) {
        if e.last_final().is_some_and(|lf| w.epoch > lf) { e.on_cert(w, verify); }
    }
    let stale = stale_keys(chain);
    if !stale.is_empty() { let _ = chain.store.state_write_sync(&[], &stale); }
    (n, top)
}

/// Build a fresh engine after a (re)start, in the safe order: resume from the applied epoch,
/// restore the vote journal (`journal`, its bytes if the file exists), then reload persisted
/// finals. The caller sets the floors next. Returns the engine and the journal's own PROPs
/// and votes (for the sign guard).
pub fn rebuild(chain: &Chain, activation: u64, voters: Vec<String>, journal: Option<&[u8]>, me: Option<&str>,
    verify: Verify) -> (Engine, Vec<Prop>, Vec<Vote>)
{
    let mut e = Engine::new(&chain.chain_id, activation, voters);
    let up = sa::applied_upto(chain);
    if up >= activation {
        if let Some(d) = applied_digest(chain, up) { e.resume(up, d); }
    }
    // Journal first: its votes of epochs that are about to be restored as final stay in the
    // engine (restore_own skips final epochs), so the next journal write still holds them
    // and its proof of absence (covered_from) stays true.
    let (props, votes) = journal.map(|b| crate::setcert_node::restore_journal(&mut e, chain, b, me, verify)).unwrap_or_default();
    let (n, disk_top) = load_finals(chain, &mut e, verify);
    if n > 0 { warn!("[setcert] restored {n} final cert(s) above applied epoch {up} from disk"); }
    if e.last_final().map_or(true, |lf| lf < disk_top) && disk_top > up {
        e.set_sealed(disk_top);
        error!("[setcert] HEALER ALERT: finals on disk up to {disk_top} but only {} restored; those epochs wait for peers' certificates. \
            If no peer holds them, stop the node and delete its setcert_fin:* keys (and setcert_fin_witness) before recovery", e.last_final().unwrap_or(up));
        crate::state_healer::raise_alert(disk_top, format!("setcert: persisted finals up to {disk_top} not all restored (waiting for peers' certs)"));
    }
    (e, props, votes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::setcert::{digest, genesis_prev, Content};
    use crate::setcert_node::write_durable;
    use sha2::Digest;

    fn signer(me: &str) -> impl Fn(&str) -> String + '_ { move |m: &str| format!("{me}|{}", hex::encode(sha2::Sha256::digest(m.as_bytes()))) }
    fn verify(v: &str, m: &str, s: &str) -> bool { s == format!("{v}|{}", hex::encode(sha2::Sha256::digest(m.as_bytes()))) }
    fn chain() -> (Chain, tempfile::TempDir) {
        sa::TEST_EPOCH.with(|c| c.set(Some(ACT)));
        let d = tempfile::tempdir().unwrap();
        (Chain::new(crate::store::Store::open(d.path()).unwrap(), "n".into(), "hone-test".into()), d)
    }
    const ACT: u64 = 1_000;
    fn voters() -> Vec<String> { vec!["a".into(), "b".into(), "c".into()] }
    /// A quorum cert (a, b) of `epoch` on `prev`, content tagged so certs differ.
    fn cert(epoch: u64, prev: &str, tag: &str) -> Cert {
        let content = Content { hashes: vec![format!("{tag}{epoch}")], reports: vec![] };
        let d = digest("hone-test", epoch, 0, &content.hash(), prev);
        let votes = ["a", "b"].iter().map(|v| (v.to_string(), signer(v)(&d))).collect();
        Cert { epoch, round: 0, prev: prev.into(), content, votes }
    }
    fn fin(c: &Cert) -> Vec<u8> { serde_json::to_vec(&Fin { cert: c.clone(), voters: voters() }).unwrap() }
    /// An engine holding final certs ACT..ACT+n-1 (and the witness cert of ACT+n).
    fn engine_with_finals(n: u64) -> (Engine, Vec<Cert>) {
        let mut e = Engine::new("hone-test", ACT, voters());
        let mut prev = genesis_prev(ACT);
        let mut out = Vec::new();
        for t in ACT..=ACT + n {
            let c = cert(t, &prev, "x");
            prev = c.digest("hone-test");
            assert!(e.on_cert(c.clone(), &verify));
            out.push(c);
        }
        assert_eq!(e.finalize().len() as u64, n);
        (e, out)
    }
    /// Every voter's PROP for `t` into `r` (so a vote is possible as far as PROPs go).
    fn props_for(r: &mut Engine, t: u64) {
        for v in ["a", "b", "c"] {
            let mut q = Engine::new("hone-test", ACT, voters());
            if let Some(p) = q.propose(v, t, vec![], 2, 0, &signer(v)) { r.on_prop(p, 0, &verify); }
        }
    }

    #[test]
    fn disk_full_fails_the_write_and_changes_nothing() {
        let (c, _d) = chain();
        let (e, _) = engine_with_finals(3);
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("own.json");
        FAIL_WRITES.with(|f| f.set(3));
        assert!(write_durable(&p, b"x").is_err() && !p.exists());
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 0, "no temp file left");
        let mut saved = 0;
        assert!(save_finals(&c, &e, &mut saved).is_err());
        assert_eq!(saved, 0, "the mark moves only after a synced write");
        assert!(c.store.state_get(&fin_key(ACT)).is_none());
        FAIL_WRITES.with(|f| f.set(0));
        save_finals(&c, &e, &mut saved).unwrap();
        assert_eq!(saved, ACT + 2);
        assert!(c.store.state_get(&fin_key(ACT + 2)).is_some());
    }

    #[test]
    fn finals_ahead_of_apply_survive_a_restart_with_their_witness() {
        let (c, _d) = chain();
        let (e, certs) = engine_with_finals(13);
        let mut saved = 0;
        save_finals(&c, &e, &mut saved).unwrap();
        // Restart: nothing applied (applied_upto = ACT - 1), engine memory gone.
        let mut r = Engine::new("hone-test", ACT, voters());
        assert_eq!(load_finals(&c, &mut r, &verify), (13, ACT + 12));
        assert_eq!(r.last_final(), Some(ACT + 12));
        for t in ACT..ACT + 13 { assert_eq!(r.final_cert(t).unwrap().digest("hone-test"), certs[(t - ACT) as usize].digest("hone-test")); }
        assert_eq!(r.witness(ACT + 12).map(|w| w.digest("hone-test")), Some(certs[13].digest("hone-test")), "witness restored");
        props_for(&mut r, ACT + 5);
        assert!(r.maybe_vote("a", ACT + 5, 60_000, &signer("a")).is_none(), "never votes a final epoch again");
        // Memory dropped one (over 4,096 ahead): apply reads it from disk.
        assert_eq!(stored_final(&c, ACT + 4).map(|x| x.cert.digest("hone-test")), Some(certs[4].digest("hone-test")));
    }

    #[test]
    fn finals_restore_under_the_voter_set_they_were_final_under() {
        let (c, _d) = chain();
        let (e, _) = engine_with_finals(5);
        let mut saved = 0;
        save_finals(&c, &e, &mut saved).unwrap();
        // A fourth clock registered meanwhile: today's quorum is 3, these carry 2 of the old 3.
        let mut r = Engine::new("hone-test", ACT, vec!["a".into(), "b".into(), "c".into(), "d".into()]);
        assert_eq!(load_finals(&c, &mut r, &verify).0, 5);
    }

    #[test]
    fn forged_stale_reordered_or_tampered_finals_are_refused_and_their_epochs_stay_sealed() {
        let (e, certs) = engine_with_finals(4);
        let try_load = |mutate: &dyn Fn(&Chain)| {
            let (c, d) = chain();
            let mut saved = 0;
            save_finals(&c, &e, &mut saved).unwrap();
            mutate(&c);
            let mut r = Engine::new("hone-test", ACT, voters());
            let n = load_finals(&c, &mut r, &verify).0;
            drop(d);
            n
        };
        assert_eq!(try_load(&|_| {}), 4);
        assert_eq!(try_load(&|c| {
            let mut x = certs[2].clone(); x.content.hashes = vec!["evil".into()];
            c.store.state_set(&fin_key(ACT + 2), &fin(&x)).unwrap();
        }), 2, "tampered content");
        assert_eq!(try_load(&|c| {
            let mut x = certs[1].clone(); x.votes.insert("b".into(), "forged".into());
            c.store.state_set(&fin_key(ACT + 1), &fin(&x)).unwrap();
        }), 1, "forged signature, no quorum");
        assert_eq!(try_load(&|c| {
            c.store.state_set(&fin_key(ACT + 1), &serde_json::to_vec(&Fin { cert: certs[1].clone(), voters: vec!["a".into(), "z".into()] }).unwrap()).unwrap();
        }), 1, "tampered voter list");
        assert_eq!(try_load(&|c| {
            c.store.state_set(&fin_key(ACT + 3), &fin(&cert(ACT + 3, "some-other-parent", "y"))).unwrap();
        }), 3, "valid quorum cert on another branch");
        assert_eq!(try_load(&|c| { c.store.state_delete(&fin_key(ACT + 1)).unwrap(); }), 1, "hole");
        assert_eq!(try_load(&|c| { c.store.state_set(&fin_key(ACT), b"{\"cert\":{\"epoch\":10").unwrap(); }), 0, "torn bytes");
        // Partial restore through rebuild: what was on disk above the stop is never signed
        // afresh, by a journal proof of absence or by an operator recovery.
        let (c, _d) = chain();
        let mut saved = 0;
        save_finals(&c, &e, &mut saved).unwrap();
        c.store.state_delete(&fin_key(ACT + 1)).unwrap();
        let j = serde_json::to_vec(&serde_json::json!({ "v": 2, "covered_from": ACT, "adopted": [], "props": [], "votes": [] })).unwrap();
        let (mut r, _, _) = rebuild(&c, ACT, voters(), Some(&j), Some("a"), &verify);
        assert_eq!(r.last_final(), Some(ACT));
        assert_eq!(r.journal_from(), Some(ACT), "the journal proves no vote from ACT on");
        r.set_tip(ACT + 100);
        for t in ACT + 1..=ACT + 3 {
            props_for(&mut r, t);
            assert!(r.maybe_vote("a", t, 60_000, &signer("a")).is_none(), "epoch {t} was final here once");
        }
        r.set_vote_floor(ACT + 3);
        let why = r.recovery_check("a", ACT + 1, ACT + 3, ACT - 1, true).unwrap_err();
        assert!(why.iter().any(|w| w.contains("was final here")), "{why:?}");
    }

    /// The seam with the stall-recovery journal: votes of epochs restored as final must stay
    /// in the next journal write, or its covered_from would claim "never voted" there.
    #[test]
    fn the_journal_keeps_votes_of_restored_finals_until_applied() {
        let (c, _d) = chain();
        let (e, certs) = engine_with_finals(6);
        let mut saved = 0;
        save_finals(&c, &e, &mut saved).unwrap();
        let sa_ = signer("a");
        let mk = |t: u64| {
            let x = &certs[(t - ACT) as usize];
            let v = Vote { epoch: t, round: 0, voter: "a".into(), prev: x.prev.clone(), content: x.content.clone(), sig: String::new() };
            Vote { sig: sa_(&v.digest("hone-test")), ..v }
        };
        let votes: Vec<Vote> = (ACT..ACT + 6).map(mk).collect();
        let j = serde_json::to_vec(&serde_json::json!({ "v": 2, "covered_from": ACT, "adopted": [], "props": [], "votes": votes })).unwrap();
        let (r, _, back) = rebuild(&c, ACT, voters(), Some(&j), Some("a"), &verify);
        assert_eq!(back.len(), 6);
        assert_eq!(r.last_final(), Some(ACT + 5), "finals restored");
        let body: serde_json::Value = serde_json::from_slice(&crate::setcert_node::journal_body(&r, "a", ACT - 1)).unwrap();
        assert_eq!(body["votes"].as_array().unwrap().len(), 6, "all six votes still journaled: {body}");
        assert_eq!(body["covered_from"].as_u64(), Some(ACT));
    }

    /// Apply's fallback to disk takes only a record the engine took as final and that still
    /// links and verifies: a sealed (refused) or later bit-flipped record is never applied.
    #[test]
    fn apply_falls_back_to_disk_only_for_checked_finals() {
        let (c, _d) = chain();
        let (e, certs) = engine_with_finals(4);
        let mut saved = 0;
        save_finals(&c, &e, &mut saved).unwrap();
        let (r, _, _) = rebuild(&c, ACT, voters(), None, Some("a"), &verify);
        assert_eq!(applicable_final(&c, &r, &verify).map(|x| x.digest("hone-test")), Some(certs[0].digest("hone-test")));
        // Bit flip after the restore: content changed, still valid JSON.
        let mut x = certs[0].clone(); x.content.reports = vec![("a".into(), 9)];
        c.store.state_set(&fin_key(ACT), &fin(&x)).unwrap();
        assert!(applicable_final(&c, &r, &verify).is_none(), "signatures no longer match");
        // Refused at restart (sealed): above the engine's last final, never applied from disk.
        let (r2, _, _) = rebuild(&c, ACT, voters(), None, Some("a"), &verify);
        assert_eq!(r2.last_final(), None);
        assert!(applicable_final(&c, &r2, &verify).is_none());
    }

    #[test]
    fn applied_finals_are_pruned_from_disk() {
        let (c, _d) = chain();
        let (e, _) = engine_with_finals(4);
        let mut saved = 0;
        save_finals(&c, &e, &mut saved).unwrap();
        c.store.state_set("setcert_applied_upto", b"1001").unwrap();
        let mut r = Engine::new("hone-test", ACT, voters());
        load_finals(&c, &mut r, &verify);
        let left: Vec<u64> = c.store.state_keys_with_prefix(FIN_PREFIX).unwrap().iter()
            .map(|k| u64::from_str_radix(&k[FIN_PREFIX.len()..], 16).unwrap()).collect();
        assert_eq!(left, vec![ACT + 2, ACT + 3]);
    }
}

/// Local 3-node cluster, all voters, driven second by second in the driver's order (hold
/// retry, voter_step, vote journal before send, finalize, finals to disk, send, apply).
/// Applying is held behind finality by `lag` epochs (2026-12-10: finals 13-33 epochs ahead of
/// commit). Nodes are killed (-9) at every step between "certificate final" and "block
/// applied", mid-write, two and three at once, with torn journals, partial finals on disk,
/// lost floor files and disk full (files, RocksDB or both), and restarted with RocksDB closed
/// and reopened from its directory, through the node's own rebuild and journal code. Every
/// signature that leaves a node (votes, and certs carrying its vote) is logged.
/// Checked: no two signatures by one voter on different digests for one (epoch, round), no
/// two finals for one epoch, nothing final on disk lost, state roots equal, no stall.
/// Limits (in-process): RocksDB unsynced writes survive a "kill" (as they do for kill -9;
/// a power cut is covered by the synced batch and fsync calls, not simulated here); bodies
/// and a few caches are process statics shared by the three nodes.
#[cfg(test)]
mod harness {
    use super::*;
    use crate::setcert::Cert;
    use crate::setcert_apply::{self as sa, Out};
    use crate::setcert_node::{journal_body, write_durable};
    use hone_types::LedgerEntry;
    use std::collections::{BTreeMap, BTreeSet};
    use std::path::PathBuf;
    use sha2::Digest;
    use ed25519_dalek::{Signer, SigningKey};

    fn signer(me: &str) -> impl Fn(&str) -> String + '_ { move |m: &str| format!("{me}|{}", hex::encode(sha2::Sha256::digest(m.as_bytes()))) }
    fn verify(v: &str, m: &str, s: &str) -> bool { s == format!("{v}|{}", hex::encode(sha2::Sha256::digest(m.as_bytes()))) }
    struct Rng(u64);
    impl Rng { fn next(&mut self) -> u64 { self.0 ^= self.0 << 13; self.0 ^= self.0 >> 7; self.0 ^= self.0 << 17; self.0 } }

    const ACT: u64 = 500;
    const D: u64 = 3;

    #[derive(Clone, Copy, PartialEq, Debug)]
    pub enum At {
        /// finalize() made finals in memory, killed before they reach disk
        BeforeFinalSave,
        /// finals synced, killed before anything is sent
        AfterFinalSave,
        /// new votes in the journal, killed before they are sent
        AfterOwnSaveBeforeSend,
        /// killed while writing the journal (torn temp file, rename never happened)
        MidOwnWrite,
        /// killed right after applying (persisted finals not yet pruned)
        AfterApply,
        /// killed, journal then torn on disk (power cut, bad SD card)
        TornOwnRecord,
        /// killed, one persisted final in the middle then unreadable (bit rot)
        CorruptFinOnDisk,
        /// finals synced, killed, then the journal torn (power cut on the SD card)
        AfterFinalSaveTornJournal,
    }
    #[derive(Clone, Copy, PartialEq, Debug)]
    pub enum Mode {
        /// this fix (stall-recovery journal plus durable finals)
        New,
        /// journal written by the live code (pruned at the last final, no proof), restarted
        /// onto this fix
        Upgrade,
        /// the stall-recovery journal alone: finals never written to disk
        JournalOnly,
        /// the live code's records throughout (old journal, no finals on disk): the control
        Live,
    }
    #[derive(Clone)]
    enum Msg { P(crate::setcert::Prop), V(crate::setcert::Vote), C(Cert) }

    #[derive(Clone)]
    pub struct Cfg {
        pub seed: u64, pub n_ep: u64, pub lag: u64, pub mode: Mode, pub lost_floor: bool,
        /// (second, node, kill point, seconds down)
        pub crashes: Vec<(u64, usize, At, u64)>,
        /// (from second, to second, node, FAIL_WRITES bits: 1 files, 2 RocksDB)
        pub full: Vec<(u64, u64, usize, u8)>,
    }
    impl Cfg { pub fn new(seed: u64, n_ep: u64) -> Self { Cfg { seed, n_ep, lag: 24, mode: Mode::New, lost_floor: false, crashes: vec![], full: vec![] } } }

    struct Node {
        name: String, dir: tempfile::TempDir, store: crate::store::Store, chain: Chain,
        eng: Engine, own: PathBuf, fin_saved: u64, hold: bool, old_writes: bool, finals: bool,
        outbox: Vec<Out>, jrev: u64,
        up: bool, back_at: u64, pending: Option<(At, u64)>, durable_lf: u64, fail: u8,
    }

    #[derive(Default, Debug)]
    pub struct Report {
        pub double_votes: usize, pub forks: usize, pub lost: Vec<String>, pub applied: Vec<u64>,
        pub crashes: usize, pub root_mismatch: usize, pub max_ahead: u64, pub held_secs: u64,
    }

    fn xfer(sk: &SigningKey, nonce: u64, epoch: u64) -> (LedgerEntry, Option<String>) {
        let e = LedgerEntry::Transfer { from: "alice".into(), to: "carol".into(), amount: 1_000 + nonce,
            token: hone_types::NATIVE_TOKEN.into(), memo: None, nonce, epoch, signed_by: "alice".into(), twofactor: None };
        let m = crate::tx::canonical_signing_message(&e, "hone-test").unwrap();
        (e, Some(hex::encode(sk.sign(m.as_bytes()).to_bytes())))
    }
    fn open_chain(i: usize, store: &crate::store::Store) -> Chain { Chain::new(store.clone(), format!("h{i}"), "hone-test".into()) }

    /// The journal write the driver does (persist_own), or the live code's for old modes.
    fn write_journal(n: &Node) -> bool {
        let applied = sa::applied_upto(&n.chain);
        let body = if n.old_writes {
            let (p, v) = n.eng.own_since(&n.name, n.eng.last_final().map_or(ACT, |x| x + 1));
            serde_json::to_vec(&serde_json::json!({ "props": p, "votes": v })).unwrap()
        } else { journal_body(&n.eng, &n.name, applied) };
        write_durable(&n.own, &body).is_ok()
    }

    pub fn run(cfg: &Cfg) -> Report {
        sa::TEST_EPOCH.with(|c| c.set(Some(ACT)));
        // Simulated time sits on the wall clock: restored votes are stamped with it.
        let base = crate::utils::now_ms();
        let voters = vec!["josh".to_string(), "natoshisakamoto".to_string(), "shindevlin".to_string()];
        let sk = SigningKey::from_bytes(&[0x61; 32]);
        let mut nodes: Vec<Node> = (0..3).map(|i| {
            let dir = tempfile::tempdir().unwrap();
            let store = crate::store::Store::open(dir.path()).unwrap();
            let chain = open_chain(i, &store);
            chain.apply_entry(&LedgerEntry::AccountCreate { account: "alice".into(),
                keys: [("posting".to_string(), hex::encode(sk.verifying_key().to_bytes()))].into_iter().collect(),
                chain_proofs: vec![], epoch: 0, funded_by: None, machine_fingerprint: None }).unwrap();
            chain.apply_entry(&LedgerEntry::GenesisAlloc { account: "alice".into(), amount: 1_000_000_000_000_000,
                token: hone_types::NATIVE_TOKEN.into() }).unwrap();
            Node { name: voters[i].clone(), own: dir.path().join("setcert_own.json"), dir, store, chain,
                eng: Engine::new("hone-test", ACT, voters.clone()), fin_saved: 0, hold: false,
                old_writes: matches!(cfg.mode, Mode::Upgrade | Mode::Live), finals: matches!(cfg.mode, Mode::New | Mode::Upgrade),
                outbox: Vec::new(), jrev: u64::MAX,
                up: true, back_at: 0, pending: None, durable_lf: 0, fail: 0 }
        }).collect();
        let mut rng = Rng(cfg.seed | 1);
        let mut q: Vec<(u64, usize, Msg)> = Vec::new();
        for i in 0..cfg.n_ep {
            let x = xfer(&sk, i + 1, ACT + i);
            for n in &nodes { n.chain.push_pending(x.0.clone(), x.1.clone()); }
        }
        let mut rep = Report::default();
        // Every signature that left a node, and every final any node ever held.
        let mut sent: BTreeMap<(String, u64, u32), BTreeSet<String>> = BTreeMap::new();
        let mut finals_seen: BTreeMap<u64, BTreeSet<String>> = BTreeMap::new();
        let mut max_sent: BTreeMap<String, u64> = BTreeMap::new();
        let mut roots: Vec<BTreeMap<u64, String>> = vec![BTreeMap::new(); 3];
        let total_s = (cfg.n_ep + cfg.lag + 70) * 30;
        for sec in 0..total_s {
            let t = base + sec * 1_000;
            let epoch = ACT + sec / 30;
            for &(at, i, cp, down) in &cfg.crashes { if at == sec { nodes[i].pending = Some((cp, down)); } }
            for (i, n) in nodes.iter_mut().enumerate() {
                n.fail = cfg.full.iter().filter(|&&(a, b, k, _)| k == i && sec >= a && sec < b).fold(0, |m, f| m | f.3);
            }
            // Restarts: a fresh process; RocksDB closed and reopened from its directory.
            for i in 0..3 {
                if nodes[i].up || sec < nodes[i].back_at { continue; }
                let n = &mut nodes[i];
                let scratch = tempfile::tempdir().unwrap();
                let tmp = crate::store::Store::open(scratch.path()).unwrap();
                n.chain = open_chain(i, &tmp);
                n.store = tmp; // the old handles are dropped here: the DB closes
                n.store = crate::store::Store::open(n.dir.path()).unwrap();
                n.chain = open_chain(i, &n.store);
                drop(scratch);
                let _ = n.chain.restore_pools();
                let j = std::fs::read(&n.own).ok();
                let (mut e, _, _) = rebuild(&n.chain, ACT, voters.clone(), j.as_deref(), Some(&n.name), &verify);
                // The floors (sign guard and setcert_voted), unless lost with the data dir.
                if !cfg.lost_floor { if let Some(f) = max_sent.get(&n.name) { e.set_vote_floor(*f); } }
                n.eng = e;
                n.fin_saved = n.eng.last_final().unwrap_or(0);
                n.hold = false; n.up = true; n.outbox.clear(); n.jrev = u64::MAX;
                if cfg.mode == Mode::Upgrade { n.old_writes = false; }
                if n.finals {
                    let lf = n.eng.last_final().unwrap_or(0);
                    if lf < n.durable_lf { rep.lost.push(format!("node {i} at {sec}s: final {} on disk before the kill, restored only to {lf}", n.durable_lf)); }
                }
                let up = sa::applied_upto(&n.chain);
                for e in up + 1..=n.eng.last_final().unwrap_or(0) {
                    if let Some(c) = n.eng.final_cert(e) { finals_seen.entry(e).or_default().insert(c.digest("hone-test")); }
                }
                q.retain(|(_, to, _)| *to != i);
            }
            let log = |m: &Msg, sent: &mut BTreeMap<(String, u64, u32), BTreeSet<String>>, max_sent: &mut BTreeMap<String, u64>| {
                let mut sig = |voter: &str, e: u64, r: u32, d: String| {
                    sent.entry((voter.to_string(), e, r)).or_default().insert(d);
                };
                match m {
                    // The floors a node records: only its own votes it sends (sign guard,
                    // setcert_voted), never certs carrying them.
                    Msg::V(v) => {
                        sig(&v.voter, v.epoch, v.round, v.digest("hone-test"));
                        let f = max_sent.entry(v.voter.clone()).or_insert(0); *f = (*f).max(v.epoch);
                    }
                    Msg::C(c) => for v in c.votes.keys() { sig(v, c.epoch, c.round, c.digest("hone-test")) },
                    Msg::P(_) => {}
                }
            };
            // Deliver; a cert completed here is broadcast (as on_msg does).
            let mut due: Vec<(u64, usize, Msg)> = Vec::new();
            let mut rest = Vec::new();
            for x in q.drain(..) { if x.0 <= t { due.push(x) } else { rest.push(x) } }
            q = rest;
            let mut formed: Vec<(usize, Cert)> = Vec::new();
            while !due.is_empty() {
                let k = (rng.next() as usize) % due.len();
                let (_, to, m) = due.swap_remove(k);
                if !nodes[to].up { continue; }
                let e = &mut nodes[to].eng;
                match m {
                    Msg::P(p) => { e.on_prop(p, t, &verify); }
                    Msg::V(v) => if let Some(c) = e.on_vote(v, &verify) { formed.push((to, c)); },
                    Msg::C(c) => { e.on_cert(c, &verify); }
                }
            }
            for (i, c) in formed {
                if nodes[i].hold || !nodes[i].outbox.is_empty() { continue; }
                let m = Msg::C(c);
                log(&m, &mut sent, &mut max_sent);
                for j in 0..3 { if j != i { q.push((t + 200 + rng.next() % 2_000, j, m.clone())); } }
            }
            if sec % 3 == 0 {
                let want = sa::da_due(t);
                if !want.is_empty() {
                    for n in nodes.iter().filter(|n| n.up) {
                        for r in sa::serve_bodies(&n.chain, &want, epoch) {
                            if let Ok(e) = serde_json::from_value::<LedgerEntry>(r["entry"].clone()) { sa::offer_body(e, r["sig"].as_str().map(str::to_owned)); }
                        }
                    }
                }
            }
            for i in 0..3 {
                if !nodes[i].up { continue; }
                FAIL_WRITES.with(|f| f.set(nodes[i].fail));
                let n = &mut nodes[i];
                let me = n.name.clone();
                let s = signer(&me);
                let cp = n.pending.map(|p| p.0);
                let crash = |n: &mut Node, rep: &mut Report| {
                    let (why, down) = n.pending.take().unwrap();
                    n.up = false; rep.crashes += 1;
                    n.back_at = sec + down;
                    match why {
                        At::TornOwnRecord | At::AfterFinalSaveTornJournal => std::fs::write(&n.own, b"{\"v\":2,\"covered_from\":5").unwrap(),
                        At::CorruptFinOnDisk => {
                            let up = sa::applied_upto(&n.chain);
                            // Bit rot that still parses: one report changed, signatures no longer match.
                            let k = fin_key((up + n.durable_lf) / 2);
                            if n.durable_lf > up + 2 {
                                if let Some(mut f) = n.store.state_get(&k).and_then(|b| serde_json::from_slice::<Fin>(&b).ok()) {
                                    f.cert.content.reports.push(("rot".into(), 7));
                                    n.store.state_set(&k, &serde_json::to_vec(&f).unwrap()).unwrap();
                                }
                            }
                            n.durable_lf = 0; // a partial restore is expected here; checked for safety only
                        }
                        _ => {}
                    }
                };
                if matches!(cp, Some(At::TornOwnRecord) | Some(At::CorruptFinOnDisk)) { crash(n, &mut rep); continue; }
                n.eng.set_applied(sa::applied_upto(&n.chain));
                if n.hold {
                    rep.held_secs += 1;
                    if save_finals(&n.chain, &n.eng, &mut n.fin_saved).is_ok() { n.hold = false; }
                }
                let (mut new, mut rb) = (Vec::new(), Vec::new());
                if !n.hold {
                    if n.eng.journal_from().is_none() { n.eng.set_journal_from(Some(epoch + 1)); }
                    (new, rb) = sa::voter_step(&mut n.eng, &n.chain, &me, epoch, t, D, sec % 10 == 0, &s);
                    n.outbox.append(&mut new);
                    if !n.outbox.is_empty() || n.eng.rev() != n.jrev {
                        if cp == Some(At::MidOwnWrite) && !n.outbox.is_empty() {
                            std::fs::write(n.own.with_file_name(".setcert_own.json.1.1.0.tmp"), b"{\"v\":2,\"props\":[{\"ep").unwrap();
                            crash(n, &mut rep); continue;
                        }
                        if write_journal(n) {
                            new = std::mem::take(&mut n.outbox);
                            n.jrev = n.eng.rev();
                            if cp == Some(At::AfterOwnSaveBeforeSend) && !new.is_empty() { crash(n, &mut rep); continue; }
                        } else { rb.retain(|o| matches!(o, Out::C(_))); }
                    }
                }
                let fin = n.eng.finalize();
                for c in &fin { finals_seen.entry(c.epoch).or_default().insert(c.digest("hone-test")); }
                if !fin.is_empty() && cp == Some(At::BeforeFinalSave) { crash(n, &mut rep); continue; }
                if n.finals {
                    if save_finals(&n.chain, &n.eng, &mut n.fin_saved).is_err() { n.hold = true; } else { n.durable_lf = n.durable_lf.max(n.fin_saved); }
                }
                if !fin.is_empty() && matches!(cp, Some(At::AfterFinalSave) | Some(At::AfterFinalSaveTornJournal)) && !n.hold { crash(n, &mut rep); continue; }
                if n.hold { n.outbox.append(&mut new); rb.clear(); }
                for o in new.into_iter().chain(rb) {
                    let m = match o { Out::P(p) => Msg::P(p), Out::V(v) => Msg::V(v), Out::C(c) => Msg::C(c) };
                    log(&m, &mut sent, &mut max_sent);
                    for j in 0..3 { if j != i { q.push((t + 200 + rng.next() % 3_000, j, m.clone())); } }
                }
                let up = sa::applied_upto(&n.chain);
                rep.max_ahead = rep.max_ahead.max(n.eng.last_final().unwrap_or(0).saturating_sub(up));
                // Behind: the "certs" request, answered by the up peers below.
                if sec % 10 == 0 && n.eng.final_cert(up + 1).is_none() && up + 4 < epoch {
                    q.push((t + 500, i, Msg::C(Cert { epoch: 0, round: 0, prev: String::new(), content: Default::default(), votes: Default::default() })));
                }
                let mut applied_any = false;
                loop {
                    let next = sa::applied_upto(&n.chain) + 1;
                    if next + cfg.lag > epoch { break; }
                    let Some(c) = n.eng.final_cert(next).cloned().or_else(|| applicable_final(&n.chain, &n.eng, &verify)) else { break };
                    match sa::apply_final(&n.chain, &c) {
                        Ok(_) => { roots[i].insert(next, n.store.balance_merkle_root()); applied_any = true; }
                        Err(_) => break,
                    }
                }
                if applied_any && cp == Some(At::AfterApply) { crash(n, &mut rep); continue; }
            }
            FAIL_WRITES.with(|f| f.set(0));
            let asks: BTreeSet<usize> = q.iter().filter(|(_, _, m)| matches!(m, Msg::C(c) if c.epoch == 0)).map(|x| x.1).collect();
            q.retain(|(_, _, m)| !matches!(m, Msg::C(c) if c.epoch == 0));
            for i in asks {
                let next = sa::applied_upto(&nodes[i].chain) + 1;
                for j in 0..3 {
                    if j == i || !nodes[j].up { continue; }
                    for e in next..next + 32 {
                        if let Some(c) = nodes[j].eng.final_cert(e).cloned().or_else(|| sa::applied_cert(&nodes[j].chain, e)) {
                            let m = Msg::C(c);
                            log(&m, &mut sent, &mut max_sent);
                            q.push((t + 500, i, m));
                        }
                    }
                }
            }
        }
        rep.double_votes = sent.values().filter(|d| d.len() > 1).count();
        rep.forks = finals_seen.values().filter(|d| d.len() > 1).count();
        rep.applied = nodes.iter().map(|n| sa::applied_upto(&n.chain)).collect();
        for i in 1..3 { for (e, r) in &roots[0] { if roots[i].get(e).is_some_and(|x| x != r) { rep.root_mismatch += 1; } } }
        sa::TEST_EPOCH.with(|c| c.set(None));
        rep
    }

    fn safe(rep: &Report) {
        assert_eq!(rep.double_votes, 0, "{rep:?}");
        assert_eq!(rep.forks, 0, "{rep:?}");
        assert!(rep.lost.is_empty(), "{rep:?}");
        assert_eq!(rep.root_mismatch, 0, "{rep:?}");
    }
    fn ok(rep: &Report, cfg: &Cfg) {
        safe(rep);
        let want = ACT + cfg.n_ep;
        for (i, a) in rep.applied.iter().enumerate() { assert!(*a >= want, "node {i} stalled at {a} (want {want}): {rep:?}"); }
        assert!(rep.max_ahead > 16 || cfg.lag <= 16, "finals never ran past the old prune window: {rep:?}");
    }

    const POINTS: [At; 5] = [At::BeforeFinalSave, At::AfterFinalSave, At::AfterOwnSaveBeforeSend, At::MidOwnWrite, At::AfterApply];

    #[test]
    fn every_kill_point_on_one_node_then_restart() {
        for (k, cp) in POINTS.iter().enumerate() {
            for (seed, lag) in [(7u64, 14), (1211, 30)] {
                let mut c = Cfg::new(seed, 70);
                c.lag = lag;
                c.crashes = vec![(30 * 40 + 7 * k as u64, k % 3, *cp, 45 + 20 * k as u64)];
                let rep = run(&c);
                assert_eq!(rep.crashes, 1, "{cp:?}: {rep:?}");
                ok(&rep, &c);
            }
        }
    }

    #[test]
    fn two_voters_killed_together_with_finals_ahead_of_apply_the_457137_case() {
        for cp in POINTS {
            for (seed, lost_floor) in [(3u64, false), (1210, true)] {
                let mut c = Cfg::new(seed, 70);
                c.lag = 33;
                c.lost_floor = lost_floor;
                c.crashes = vec![(30 * 45 + 3, 0, cp, 90), (30 * 45 + 3, 1, cp, 90)];
                let rep = run(&c);
                assert_eq!(rep.crashes, 2, "{cp:?}: {rep:?}");
                ok(&rep, &c);
            }
        }
    }

    #[test]
    fn all_three_killed_at_once_and_repeated_crash_loops() {
        let mut c = Cfg::new(99, 90);
        for (k, at) in [1300u64, 1700, 2100, 2500].iter().enumerate() {
            for i in 0..3 { c.crashes.push((*at + i as u64 * 2, i, POINTS[(k + i) % POINTS.len()], 20 + 10 * i as u64)); }
        }
        let rep = run(&c);
        assert!(rep.crashes >= 10, "{rep:?}");
        ok(&rep, &c);
        let mut c = Cfg::new(12, 70);
        c.lag = 33;
        c.crashes = (0..3).map(|i| (30 * 45 + 3, i, At::BeforeFinalSave, 90)).collect();
        let rep = run(&c);
        assert_eq!(rep.crashes, 3, "{rep:?}");
        ok(&rep, &c);
    }

    #[test]
    fn disk_full_holds_signing_then_recovers() {
        // Files and DB full on one voter, then on two at once (stall while full, then recover).
        let mut c = Cfg::new(5, 70);
        c.full = vec![(30 * 30, 30 * 36, 0, 3), (30 * 45, 30 * 49, 1, 3), (30 * 45, 30 * 49, 2, 3)];
        let rep = run(&c);
        assert!(rep.held_secs > 0, "{rep:?}");
        ok(&rep, &c);
        // RocksDB failing while files still write (background error), long enough for finality
        // to run far ahead in memory, then killed.
        let mut c = Cfg::new(6, 70);
        c.lag = 30;
        c.full = vec![(30 * 30, 30 * 52, 0, 2), (30 * 30, 30 * 52, 1, 2)];
        c.crashes = vec![(30 * 50, 0, At::AfterApply, 60), (30 * 50, 1, At::AfterOwnSaveBeforeSend, 60)];
        let rep = run(&c);
        safe(&rep);
        // Files failing only, killed while full.
        let mut c = Cfg::new(8, 70);
        c.full = vec![(30 * 30, 30 * 34, 0, 1)];
        c.crashes = vec![(30 * 32, 0, At::BeforeFinalSave, 60)];
        let rep = run(&c);
        ok(&rep, &c);
    }

    #[test]
    fn a_torn_journal_never_makes_that_voter_vote_twice_and_the_others_carry_on() {
        let mut c = Cfg::new(11, 70);
        c.crashes = vec![(30 * 40, 2, At::TornOwnRecord, 30)];
        let rep = run(&c);
        safe(&rep);
        assert!(rep.applied.iter().all(|a| *a >= ACT + 70), "{rep:?}");
    }

    #[test]
    fn partial_finals_on_disk_with_two_voters_down_never_double_vote() {
        for seed in [21u64, 22] {
            let mut c = Cfg::new(seed, 70);
            c.lag = 33;
            c.crashes = vec![(30 * 45 + 3, 0, At::CorruptFinOnDisk, 90), (30 * 45 + 3, 1, At::CorruptFinOnDisk, 90)];
            let rep = run(&c);
            assert_eq!(rep.crashes, 2, "{rep:?}");
            ok(&rep, &c);
        }
    }

    #[test]
    fn upgrade_from_live_records_never_double_votes() {
        for (seed, lost_floor) in [(31u64, false), (32, true)] {
            let mut c = Cfg::new(seed, 70);
            c.lag = 33;
            c.mode = Mode::Upgrade;
            c.lost_floor = lost_floor;
            c.crashes = vec![(30 * 45 + 3, 0, At::BeforeFinalSave, 90), (30 * 45 + 3, 1, At::BeforeFinalSave, 90)];
            let rep = run(&c);
            assert_eq!(rep.crashes, 2, "{rep:?}");
            safe(&rep);
        }
    }

    /// Negative control and comparison under the 2026-12-10 kill (all three voters, finals 33
    /// epochs ahead of apply). The live code's records must show the failure, or the tests
    /// above prove nothing; the journal alone and this fix are printed beside it.
    #[test]
    fn control_the_live_records_fail_the_457137_kill() {
        let mut failed = 0;
        for mode in [Mode::Live, Mode::JournalOnly, Mode::New] {
            for seed in [3u64, 1210, 42, 77] {
                let mut c = Cfg::new(seed, 70);
                c.lag = 33;
                c.mode = mode;
                // All three: in the harness a surviving voter hands its finals back at once
                // ("certs"), which the live nodes could not do on 2026-12-10.
                c.crashes = (0..3).map(|i| (30 * 45 + 3, i, At::BeforeFinalSave, 90)).collect();
                let rep = run(&c);
                let stalled = rep.applied.iter().any(|a| *a < ACT + 70);
                eprintln!("{mode:?} seed {seed}: stalled {stalled} {rep:?}");
                if mode == Mode::Live && (rep.double_votes > 0 || rep.forks > 0 || stalled) { failed += 1; }
                if mode == Mode::New { ok(&rep, &c); }
                if mode == Mode::JournalOnly { safe(&rep); }
            }
        }
        assert!(failed > 0, "the harness does not reproduce the 2026-12-10 failure with the live records");
    }

    /// What the durable finals add over the journal alone: two voters killed with finals far
    /// ahead of apply and their journals then torn (all three). Printed for both; this fix must hold.
    #[test]
    fn comparison_torn_journals_on_all_voters_after_finals_are_final() {
        for mode in [Mode::JournalOnly, Mode::New] {
            for seed in [3u64, 1210, 42] {
                let mut c = Cfg::new(seed, 70);
                c.lag = 33;
                c.mode = mode;
                // All three: nobody is left to hand the finals back.
                c.crashes = (0..3).map(|i| (30 * 45 + 3, i, At::AfterFinalSaveTornJournal, 90)).collect();
                let rep = run(&c);
                let stalled = rep.applied.iter().any(|a| *a < ACT + 70);
                eprintln!("TORN {mode:?} seed {seed}: stalled {stalled} {rep:?}");
                if mode == Mode::New { ok(&rep, &c); } else { safe(&rep); }
            }
        }
    }
}

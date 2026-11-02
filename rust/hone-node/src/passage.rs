//! Passage — condition passports for goods in transit (PROPOSED vertical).
//!
//! Gated in tx.rs behind `hone_types::PASSAGE_ACTIVATION_EPOCH`, which is `u64::MAX`
//! (inert) until a rollout sets a real epoch. Nothing here runs on the live chain yet.
//!
//! A *passage* is one lot of goods (for example a container of green coffee) watched by
//! one or more *pucks*: registered HONE sensors that commit device-signed
//! `SensorDataCommit` batches like any other sensor. The chain records:
//!   - who opened the passage (the puck operator), for which shipper and lot;
//!   - which pucks watch it (a puck watches one open passage at a time);
//!   - every custody hand-off (offer by the current custodian, accept by the recipient);
//!   - the closing verdict and the SHA-256 of the condition passport.
//! Readings stay off chain. Their batch hashes are already on chain through
//! `SensorDataCommit`; the passport (built off chain by the `hone-passage` crate) lists
//! those hashes, and its own hash is anchored here at close, so anyone holding the
//! passport can prove it is the one the custodian closed the passage with.
//!
//! State:
//!   passage:{id}              -> Passage
//!   passage_puck:{sensor_id}  -> passage id (only while the passage is open)
//!   passage_pending:{id}      -> PendingHandoff
#![allow(dead_code)]

use anyhow::{bail, Result};
use serde::{Deserialize, Serialize};

use crate::chain::Chain;

/// Most pucks one passage may carry (a container needs 2–4).
pub const MAX_PUCKS: usize = 8;
/// A custody offer lapses after this many epochs (~7 days at 30 s epochs).
pub const HANDOFF_EXPIRY_EPOCHS: u64 = 20_160;
/// Allowed closing verdicts.
pub const VERDICTS: &[&str] = &["clean", "flagged", "accepted", "rejected", "damaged"];

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CustodyStep {
    pub from: String,
    pub to: String,
    pub location_cell: Option<String>,
    pub epoch: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Passage {
    pub passage_id: String,
    pub operator: String,
    pub shipper: String,
    pub lot_ref: String,
    pub commodity: String,
    pub pucks: Vec<String>,
    pub origin_cell: Option<String>,
    pub destination: Option<String>,
    pub opened_epoch: u64,
    pub custodian: String,
    pub custody: Vec<CustodyStep>,
    /// "open" | "closed"
    pub status: String,
    pub closed_epoch: Option<u64>,
    pub verdict: Option<String>,
    pub passport_hash: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PendingHandoff {
    pub from: String,
    pub to: String,
    pub location_cell: Option<String>,
    pub offered_epoch: u64,
}

fn passage_key(id: &str) -> String { format!("passage:{}", id) }
fn puck_key(sensor_id: &str) -> String { format!("passage_puck:{}", sensor_id) }
fn pending_key(id: &str) -> String { format!("passage_pending:{}", id) }

/// Passage ids: 1–64 chars of ASCII letters, digits, '.', '_' or '-'.
pub fn is_valid_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.chars().all(|c| c.is_ascii_alphanumeric() || "._-".contains(c))
}

fn check_text(field: &str, s: &str, max: usize) -> Result<()> {
    if s.trim().is_empty() { bail!("{} must not be empty", field); }
    if s.len() > max { bail!("{} is longer than {} bytes", field, max); }
    Ok(())
}

fn check_cell(field: &str, cell: Option<&str>) -> Result<()> {
    if let Some(c) = cell {
        if c.is_empty() || c.len() > 32 || !c.chars().all(|ch| ch.is_ascii_alphanumeric()) {
            bail!("{} must be a short alphanumeric cell id (e.g. an H3 index)", field);
        }
    }
    Ok(())
}

// ── loaders ───────────────────────────────────────────────────────────────────

pub fn get(chain: &Chain, id: &str) -> Option<Passage> {
    chain.store.state_get(&passage_key(id)).and_then(|b| serde_json::from_slice(&b).ok())
}

pub fn get_pending(chain: &Chain, id: &str) -> Option<PendingHandoff> {
    chain.store.state_get(&pending_key(id)).and_then(|b| serde_json::from_slice(&b).ok())
}

/// The open passage a puck is currently watching, if any.
pub fn passage_for_puck(chain: &Chain, sensor_id: &str) -> Option<String> {
    chain.store.state_get(&puck_key(sensor_id)).and_then(|b| String::from_utf8(b).ok())
}

fn put(chain: &Chain, p: &Passage) -> Result<()> {
    chain.store.state_set(&passage_key(&p.passage_id), &serde_json::to_vec(p)?)
}

fn registered_owner(chain: &Chain, sensor_id: &str) -> Option<String> {
    chain.store.get_meta(&format!("sensor:{}", sensor_id))
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v["owner"].as_str().map(str::to_owned))
}

fn open_passage(chain: &Chain, id: &str) -> Result<Passage> {
    let p = get(chain, id).ok_or_else(|| anyhow::anyhow!("passage '{}' does not exist", id))?;
    if p.status != "open" { bail!("passage '{}' is already closed", id); }
    Ok(p)
}

// ── apply fns (run from Chain::apply_entry after signature/nonce checks in tx.rs) ──

#[allow(clippy::too_many_arguments)]
pub fn apply_open(
    chain: &Chain,
    passage_id: &str,
    operator: &str,
    shipper: &str,
    lot_ref: &str,
    commodity: &str,
    pucks: &[String],
    origin_cell: Option<&str>,
    destination: Option<&str>,
    epoch: u64,
) -> Result<()> {
    // Validate everything before writing anything.
    if !is_valid_id(passage_id) { bail!("'{}' is not a valid passage id", passage_id); }
    if get(chain, passage_id).is_some() { bail!("passage '{}' already exists", passage_id); }
    check_text("shipper", shipper, 64)?;
    check_text("lot_ref", lot_ref, 128)?;
    check_text("commodity", commodity, 64)?;
    check_cell("origin_cell", origin_cell)?;
    if let Some(d) = destination { check_text("destination", d, 64)?; }
    if pucks.is_empty() { bail!("a passage needs at least one puck"); }
    if pucks.len() > MAX_PUCKS { bail!("a passage may carry at most {} pucks", MAX_PUCKS); }
    let mut seen = std::collections::HashSet::new();
    for puck in pucks {
        if !seen.insert(puck.as_str()) { bail!("puck '{}' is listed twice", puck); }
        match registered_owner(chain, puck) {
            None => bail!("puck '{}' is not a registered sensor", puck),
            Some(o) if o != operator => bail!("puck '{}' belongs to '{}', not operator '{}'", puck, o, operator),
            Some(_) => {}
        }
        if let Some(other) = passage_for_puck(chain, puck) {
            bail!("puck '{}' is already watching open passage '{}'", puck, other);
        }
    }
    let p = Passage {
        passage_id: passage_id.to_string(),
        operator: operator.to_string(),
        shipper: shipper.to_string(),
        lot_ref: lot_ref.to_string(),
        commodity: commodity.to_string(),
        pucks: pucks.to_vec(),
        origin_cell: origin_cell.map(str::to_owned),
        destination: destination.map(str::to_owned),
        opened_epoch: epoch,
        custodian: operator.to_string(),
        custody: vec![],
        status: "open".into(),
        closed_epoch: None,
        verdict: None,
        passport_hash: None,
    };
    put(chain, &p)?;
    for puck in pucks {
        chain.store.state_set(&puck_key(puck), passage_id.as_bytes())?;
    }
    Ok(())
}

/// The current custodian offers custody to `to`. Custody moves only on accept.
pub fn apply_handoff(
    chain: &Chain,
    passage_id: &str,
    from: &str,
    to: &str,
    location_cell: Option<&str>,
    epoch: u64,
) -> Result<()> {
    let p = open_passage(chain, passage_id)?;
    if p.custodian != from { bail!("'{}' is not the custodian of passage '{}'", from, passage_id); }
    if from == to { bail!("cannot hand a passage to its current custodian"); }
    check_text("to", to, 64)?;
    check_cell("location_cell", location_cell)?;
    let offer = PendingHandoff {
        from: from.to_string(),
        to: to.to_string(),
        location_cell: location_cell.map(str::to_owned),
        offered_epoch: epoch,
    };
    chain.store.state_set(&pending_key(passage_id), &serde_json::to_vec(&offer)?)
}

/// The named recipient accepts custody.
pub fn apply_accept(chain: &Chain, passage_id: &str, to: &str, epoch: u64) -> Result<()> {
    let mut p = open_passage(chain, passage_id)?;
    let offer = get_pending(chain, passage_id)
        .ok_or_else(|| anyhow::anyhow!("no pending hand-off for passage '{}'", passage_id))?;
    if offer.to != to { bail!("'{}' is not the offered recipient of passage '{}'", to, passage_id); }
    if epoch > offer.offered_epoch.saturating_add(HANDOFF_EXPIRY_EPOCHS) {
        chain.store.state_delete(&pending_key(passage_id))?;
        bail!("the hand-off offer for passage '{}' has expired", passage_id);
    }
    if p.custodian != offer.from {
        chain.store.state_delete(&pending_key(passage_id))?;
        bail!("custody of passage '{}' changed after the offer", passage_id);
    }
    p.custody.push(CustodyStep {
        from: offer.from,
        to: to.to_string(),
        location_cell: offer.location_cell,
        epoch,
    });
    p.custodian = to.to_string();
    put(chain, &p)?;
    chain.store.state_delete(&pending_key(passage_id))
}

/// The operator or the current custodian closes the passage with a verdict and the
/// SHA-256 (hex) of the condition passport. The pucks are released for reuse.
pub fn apply_close(
    chain: &Chain,
    passage_id: &str,
    caller: &str,
    verdict: &str,
    passport_hash: &str,
    epoch: u64,
) -> Result<()> {
    let mut p = open_passage(chain, passage_id)?;
    if caller != p.custodian && caller != p.operator {
        bail!("only the operator or the current custodian can close passage '{}'", passage_id);
    }
    if !VERDICTS.contains(&verdict) {
        bail!("verdict '{}' is not one of {:?}", verdict, VERDICTS);
    }
    if passport_hash.len() != 64 || !passport_hash.chars().all(|c| c.is_ascii_hexdigit()) {
        bail!("passport_hash must be 64 hex characters (SHA-256)");
    }
    p.status = "closed".into();
    p.closed_epoch = Some(epoch);
    p.verdict = Some(verdict.to_string());
    p.passport_hash = Some(passport_hash.to_ascii_lowercase());
    put(chain, &p)?;
    for puck in &p.pucks {
        if passage_for_puck(chain, puck).as_deref() == Some(passage_id) {
            chain.store.state_delete(&puck_key(puck))?;
        }
    }
    chain.store.state_delete(&pending_key(passage_id))
}

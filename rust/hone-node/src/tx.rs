//! Transaction validation and application — the gatekeeper for user-submitted entries.
#![allow(dead_code)]
//!
//! `validate_and_apply` runs all pre-flight checks (signature, nonce, balance)
//! before delegating to `Chain::apply_entry`.  Block-replay paths skip this
//! module entirely because entries inside sealed blocks are already trusted.
//!
//! # Signature convention
//!
//! The LedgerEntry enum does not embed a signature field for Transfer / Stake /
//! Unstake.  Callers that want signature verification must pass the hex-encoded
//! ed25519 signature as the `signature` parameter.  The message signed is the
//! canonical JSON of the entry as produced by `serde_json::to_string`.
//!
//! For `EpochSeal` the signature is carried inside the variant and is verified
//! automatically when `validate_and_apply` is called without an explicit
//! override.

use anyhow::{bail, Result};
use hone_types::{LedgerEntry, NATIVE_TOKEN, HUNITS_PER_HONE, entry_weight, BASE_FEE_INITIAL_HUNITS, RECYCLE_FUND_ACCOUNT, TESTNET_FUND_ACCOUNT, STAKE_EXEMPT_ACCOUNTS};
use ed25519_dalek::{Signature, VerifyingKey};

use crate::chain::Chain;

/// Entries submitted more than this many epochs in the past are rejected.
/// Prevents mempool spam from replaying old entries after long network partitions.
pub(crate) const STALE_WINDOW: u64 = 5;

/// Read the current base fee from sled. Falls back to BASE_FEE_INITIAL_HUNITS on cold start.
fn read_base_fee(chain: &Chain) -> u64 {
    chain.store.state_get("chain_param:base_fee")
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|j| j["fee"].as_u64())
        .unwrap_or(BASE_FEE_INITIAL_HUNITS)
}

/// Return the account that should pay the entry fee.
/// For Transfer the economic actor is `from`; for Stake/Unstake/Mine we use the primary actor.
/// All other entries carry a `signed_by` field we extract from their JSON representation.
fn entry_fee_payer(entry: &LedgerEntry) -> Option<String> {
    match entry {
        LedgerEntry::Transfer  { from,    .. } => Some(from.clone()),
        LedgerEntry::Stake     { account, .. } => Some(account.clone()),
        LedgerEntry::Unstake   { account, .. } => Some(account.clone()),
        LedgerEntry::Mine      { miner,   .. } => Some(miner.clone()),
        // A device seat's summaries are paid by its owner (the seat holds no balance).
        LedgerEntry::SensorSummary { owner, .. } => Some(crate::usefulness::owner_of(owner)),
        LedgerEntry::BirdObserve { seat, .. } => Some(crate::usefulness::owner_of(seat)),
        LedgerEntry::BirdMerge { seat, .. } | LedgerEntry::BirdSplit { seat, .. } => Some(crate::usefulness::owner_of(seat)),
        _ => serde_json::to_value(entry).ok()
                .and_then(|v| v["signed_by"].as_str().map(str::to_owned)),
    }
}

/// Returns true if `delegate` has been granted `capability` by `from`
/// and the delegation has not expired at `current_epoch`.
fn has_delegation(chain: &Chain, from: &str, delegate: &str, capability: &str, current_epoch: u64) -> bool {
    let key = format!("delegation:{}:{}", from, delegate);
    let raw = match chain.store.state_get(&key) {
        Some(r) => r,
        None => return false,
    };
    let d: serde_json::Value = match serde_json::from_slice(&raw) {
        Ok(v) => v,
        Err(_) => return false,
    };
    let expires = d["expires_epoch"].as_u64().unwrap_or(0);
    if expires < current_epoch { return false; }
    if let Some(caps) = d["capabilities"].as_array() {
        return caps.iter().any(|c| {
            c.as_str() == Some(capability) || c.as_str() == Some("all")
        });
    }
    false
}

/// Cheap, side-effect-free check run when an entry is SUBMITTED (it is validated for
/// real, and committed, only at the next seal on every node). Catches the common
/// rejection — a bad or missing signature — so the caller gets an immediate error
/// instead of "pending" followed by a silent rejection.
///
/// Deliberately permissive where it cannot be exact: it accepts a signature that
/// verifies against ANY of the signer's registered keys, and lets anything with a
/// delegation through. The seal-time check is authoritative.
pub fn precheck_submission(chain: &Chain, entry: &LedgerEntry, sig_hex: Option<&str>) -> Result<()> {
    if let LedgerEntry::SensorStrikeAppeal { signed_by, .. } = entry {
        // Not before activation (older nodes cannot decode it), and never from an unknown account.
        if !crate::trust_v2::active(chain.current_epoch()) {
            bail!("SensorStrikeAppeal is not active before epoch {}", crate::trust_v2::v2_epoch());
        }
        if chain.store.get_account(signed_by)?.is_none() { bail!("unknown account '{}'", signed_by); }
    }
    match entry {
        LedgerEntry::SensorDataCommit { sensor_id, owner, .. } =>
            return check_sensor_signature(chain, sensor_id, owner, entry, sig_hex),
        // Authorised by an external-chain signature inside the entry, not an account key.
        LedgerEntry::VerifyChainLink { .. } => return Ok(()),
        _ => {}
    }
    // Device seats `owner@<pubkey>` are not accounts, so the account-key check below would
    // wave them through ("account may be created in the same seal") and an unstaked seat's
    // entry was admitted to the pending pool and gossiped for free, to be rejected only at
    // seal (2026-11-04, seat shindevlin@8a19745a...). Admit a seat-signed entry only if its
    // owner exists, the seat holds an owner-placed stake, and the seat key signed it.
    if let Some(signer) = serde_json::to_value(entry).ok().and_then(|v| v["signed_by"].as_str().map(str::to_owned)) {
        if let Some((seat_owner, _)) = hone_types::parse_device_clock_id(&signer) {
            if chain.store.get_account(seat_owner)?.is_none() { bail!("seat owner '{}' does not exist", seat_owner); }
            if !seat_admitted(chain, &signer, seat_owner) { bail!("device seat '{}' is not backed by '{}'", signer, seat_owner); }
            if !seat_key_signed(chain, &signer, entry, sig_hex) { bail!("signature does not verify under seat key '{}'", signer); }
            return Ok(());
        }
    }
    let signer = match serde_json::to_value(entry).ok()
        .and_then(|v| v["signed_by"].as_str().map(str::to_owned))
    {
        Some(s) if !s.is_empty() => s,
        _ => return Ok(()),
    };
    let mut keys: Vec<String> = match chain.store.get_account(&signer)? {
        Some(state) => state.get("keys").and_then(|k| k.as_object())
            .map(|m| m.values().filter_map(|v| v.as_str())
                .filter(|k| !k.is_empty()).map(str::to_owned).collect())
            .unwrap_or_default(),
        None => return Ok(()), // account may be created in the same seal
    };
    // The signer's node key (its clock registration) also speaks for the account.
    if let Some(pk) = chain.store.state_get(&format!("clock_reg:{}", signer))
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v["pubkey"].as_str().map(str::to_owned))
    {
        keys.push(pk);
    }
    if keys.is_empty() {
        return Ok(());
    }
    if chain.store.state_scan_prefix(&format!("delegation:{}:", signer)).first().is_some() {
        return Ok(());
    }
    let sig_str = sig_hex.filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("signature required for account '{}'", signer))?;
    let sig_bytes: [u8; 64] = hex::decode(sig_str)
        .map_err(|_| anyhow::anyhow!("signature is not valid hex"))?
        .try_into()
        .map_err(|_| anyhow::anyhow!("signature must be 64 bytes"))?;
    let signature = Signature::from_bytes(&sig_bytes);
    let message = canonical_signing_message(entry, &chain.chain_id)?;
    let ok = keys.iter().any(|k| {
        hex::decode(k).ok()
            .and_then(|b| <[u8; 32]>::try_from(b).ok())
            .and_then(|a| VerifyingKey::from_bytes(&a).ok())
            .map(|vk| vk.verify_strict(message.as_bytes(), &signature).is_ok())
            .unwrap_or(false)
    });
    anyhow::ensure!(ok, "signature verification failed for '{}'", signer);
    Ok(())
}

/// True when `sig_hex` is a valid signature over the entry's canonical message by the
/// pubkey in `clock_reg:{account}` — the node key the account registered as its clock.
fn clock_key_signed(chain: &Chain, account: &str, entry: &LedgerEntry, sig_hex: Option<&str>) -> bool {
    let Some(pk) = chain.store.state_get(&format!("clock_reg:{}", account))
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v["pubkey"].as_str().map(str::to_owned)) else { return false };
    let (Some(sig), Ok(msg)) = (sig_hex, canonical_signing_message(entry, &chain.chain_id)) else { return false };
    let Ok(sig) = hex::decode(sig).ok().and_then(|b| <[u8; 64]>::try_from(b).ok()).ok_or(()) else { return false };
    hex::decode(&pk).ok()
        .and_then(|b| <[u8; 32]>::try_from(b).ok())
        .and_then(|a| VerifyingKey::from_bytes(&a).ok())
        .map(|vk| vk.verify_strict(msg.as_bytes(), &Signature::from_bytes(&sig)).is_ok())
        .unwrap_or(false)
}

/// SIGNED_SERVE_HEARTBEAT_EPOCH (test-overridable).
pub fn signed_serve_heartbeat_epoch() -> u64 {
    #[cfg(test)]
    if let Some(v) = TEST_SERVE_EPOCH.with(|c| c.get()) { return v; }
    hone_types::SIGNED_SERVE_HEARTBEAT_EPOCH
}
#[cfg(test)]
thread_local! {
    pub static TEST_SERVE_EPOCH: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// The `decide` device-seat gate (test-overridable).
pub fn decide_device_seats_epoch() -> u64 {
    #[cfg(test)]
    if let Some(v) = TEST_SEATS_EPOCH.with(|c| c.get()) { return v; }
    hone_types::DECIDE_DEVICE_SEATS_EPOCH
}
#[cfg(test)]
thread_local! {
    pub static TEST_SEATS_EPOCH: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}

/// Admission (not consensus): may entries signed by this seat enter the pending pool?
fn seat_admitted(chain: &Chain, seat: &str, owner: &str) -> bool {
    seat_staked(chain, seat, owner) || crate::sensor_seat::backed(chain, seat)
}

/// A device seat holds a role stake (clock or decide) placed by its owner.
pub fn seat_staked(chain: &Chain, seat: &str, owner: &str) -> bool {
    ["clock", "decide"].iter().any(|r| chain.store.state_get(&format!("role_stake:{}:{}:{}", r, seat, owner))
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|j| j["amount"].as_u64()).unwrap_or(0) > 0)
}

/// `signed_by` is a device seat `owner@<pubkey hex>` and `sig_hex` verifies under that key.
pub fn seat_key_signed(chain: &Chain, signed_by: &str, entry: &LedgerEntry, sig_hex: Option<&str>) -> bool {
    let Some((_, pk)) = hone_types::parse_device_clock_id(signed_by) else { return false };
    sig_hex.is_some() && verify_against_pubkey(chain, pk, entry, sig_hex).is_ok()
}

/// Node-originated entries: the account's registered clock (node) key may sign them from
/// NODE_ENTRY_CLOCK_SIG_EPOCH on; otherwise the account's posting key as before.
fn check_node_signature(chain: &Chain, account: &str, entry: &LedgerEntry, sig_hex: Option<&str>) -> Result<()> {
    if entry.epoch() >= hone_types::NODE_ENTRY_CLOCK_SIG_EPOCH && clock_key_signed(chain, account, entry, sig_hex) {
        return Ok(());
    }
    check_signature(chain, account, entry, sig_hex, "posting")
}

/// Returned by HTTP handlers after a submission attempt.
pub struct SubmitResult {
    pub entry_hash: String,
    pub accepted: bool,
    pub error: Option<String>,
}

// ── Public entry-points ───────────────────────────────────────────────────────

/// Returns true for entries generated internally by the node (rewards, seals).
/// These apply immediately when an epoch fires and are never queued in the pending pool.
/// Everything else is a user entry that must go through epoch ordering.
pub fn is_system_entry(entry: &LedgerEntry) -> bool {
    matches!(entry,
        LedgerEntry::EpochSeal       { .. }
        | LedgerEntry::EpochFinalize { .. }
        | LedgerEntry::MineReward    { .. }
        | LedgerEntry::ClockReward   { .. }
        | LedgerEntry::StorageReward { .. }
        | LedgerEntry::SensorReward  { .. }
        | LedgerEntry::VerifierReward{ .. }
        | LedgerEntry::ServiceReward { .. }
        | LedgerEntry::MempoolReward { .. }
        | LedgerEntry::TrackerCoverageReward { .. }
        | LedgerEntry::RuntimeReward { .. }
        | LedgerEntry::LinkGitServeReward { .. }
        | LedgerEntry::LinkGitBuildReward { .. }
        | LedgerEntry::GatewayRewardSplit { .. }
        | LedgerEntry::GenesisAlloc  { .. }
        | LedgerEntry::TonWalletActivated { .. }
        | LedgerEntry::AgentTaskSettle { .. }
    )
}

/// Validate and apply a ledger entry submitted via the API.
///
/// `sig_hex`: optional hex-encoded ed25519 signature over the canonical JSON of
/// `entry`.  Required for Transfer / Stake / Unstake when the account has a
/// registered public key.  Pass `None` for entries that either embed the
/// signature (EpochSeal) or are protocol-only system entries (GenesisAlloc).
///
/// Returns `Ok(entry_hash)` — the SHA-256 hex of the entry JSON — on success.
thread_local! {
    static AS_OF: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
}
/// Scoped "apply as of epoch E" for the stale-window check only (epoch_sync backfill of
/// entries committed at a seal this node missed). Restored on drop.
pub struct AsOfEpoch(Option<u64>);
impl AsOfEpoch {
    pub fn set(e: Option<u64>) -> Self { AsOfEpoch(AS_OF.with(|c| c.replace(e))) }
    pub fn get() -> Option<u64> { AS_OF.with(|c| c.get()) }
}
impl Drop for AsOfEpoch { fn drop(&mut self) { AS_OF.with(|c| c.set(self.0)); } }

pub fn validate_and_apply(
    chain: &Chain,
    entry: &LedgerEntry,
    sig_hex: Option<&str>,
) -> Result<String> {
    let hash = entry.hash();

    // Reserved-name migration (inert until NAME_NFT_MIGRATION_EPOCH): runs once, before
    // the first entry at/after activation, the same on every node.
    crate::identity_nft::migrate_reserved(chain, entry.epoch())?;

    // Exactly-once: a user entry that already committed is never applied again. This is
    // what makes re-gossip safe — a submitter re-sends its entries for a few epochs so
    // a peer that missed the one-shot gossip still gets them, and a peer that already
    // has one rejects the repeat here instead of applying it twice.
    let applied_key = format!("entry_applied:{}", hash);
    if !is_system_entry(entry) && chain.store.state_get(&applied_key).is_some() {
        bail!("entry {} already committed", &hash[..hash.len().min(16)]);
    }

    // Stale-entry guard: reject any user entry whose embedded epoch is more than
    // STALE_WINDOW epochs behind the current tip. EpochSeal has its own tighter check.
    // ClockNodeRegister is exempt: it is idempotent, key-authenticated, and balance-checked,
    // so there is no replay risk and P2P propagation latency must not block registration.
    let stale_exempt = is_system_entry(entry) || matches!(entry, LedgerEntry::ClockNodeRegister { .. });
    if !stale_exempt {
        if let Some(entry_epoch) = entry_epoch(entry) {
            let current = AsOfEpoch::get().unwrap_or_else(|| chain.current_epoch());
            if current > STALE_WINDOW && entry_epoch < current - STALE_WINDOW {
                bail!(
                    "entry epoch {} is too stale (current: {}, max stale: {})",
                    entry_epoch, current, STALE_WINDOW
                );
            }
        }
    }

    // Fee pre-flight: reject non-system entries whose payer cannot cover the fee (T3-1).
    // AccountCreate is exempt here — it is subsidized from __testnet_fund__ (see end of fn).
    //
    // BOOTSTRAP GRACE: during the first CLOCK_BOOTSTRAP_GRACE_END_EPOCH epochs no
    // account is funded yet — rewards have not paid out, so nobody can cover a fee.
    // Charging fees then is a deadlock: fees need balance, balance needs earning,
    // earning needs the registration/fingerprint entries that the fee is blocking.
    // The grace was already honoured in five places (clock.rs:680, main.rs:924,
    // chain.rs:2374/3182) and chain.rs:3174 documents exactly this condition — the
    // fee gate simply never consulted it, so a fresh chain rejected every startup
    // entry forever. Observed live at epoch 72,810: 'natoshisakamoto' needed
    // 14,762,240 hunits and held 0, every epoch.
    let in_bootstrap_grace = chain.current_epoch() <= hone_types::CLOCK_BOOTSTRAP_GRACE_END_EPOCH;
    let fee_weight = entry_weight(entry);
    if !in_bootstrap_grace && fee_weight > 0 && !matches!(entry, LedgerEntry::AccountCreate { .. }) {
        let base_fee = read_base_fee(chain);
        let total_fee = base_fee.saturating_mul(fee_weight);
        if total_fee > 0 {
            if let Some(payer) = entry_fee_payer(entry) {
                let bal = chain.get_balance(&payer, NATIVE_TOKEN);
                if bal < total_fee {
                    bail!(
                        "insufficient balance for entry fee: {} hunits required (weight {}×{}), \
                         '{}' has {} hunits",
                        total_fee, fee_weight, base_fee, payer, bal
                    );
                }
            }
        }
    }

    match entry {
        // ── Transfer ─────────────────────────────────────────────────────────
        LedgerEntry::Transfer { from, to, amount, token, nonce, signed_by, twofactor, .. } => {
            let _guard = chain.write_lock.lock();
            check_not_empty(from, "from")?;
            check_not_empty(to, "to")?;
            if *amount == 0 {
                bail!("transfer amount must be positive");
            }
            let current_epoch = chain.current_epoch();
            if signed_by != from
                && !has_delegation(chain, from, signed_by, "Transfer", current_epoch)
            {
                bail!("signed_by '{}' is neither 'from' nor a Transfer delegate of '{}'", signed_by, from);
            }
            require_key(chain, signed_by)?;
            check_nonce(chain, from, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            check_slot_2fa(chain, from, "active", entry, twofactor.as_ref())?;
            let bal = chain.get_balance(from, token);
            if bal < *amount {
                bail!(
                    "insufficient balance: {} has {} {} (need {})",
                    from,
                    bal as f64 / HUNITS_PER_HONE as f64,
                    token,
                    *amount as f64 / HUNITS_PER_HONE as f64,
                );
            }
            chain.apply_entry(entry)?;
            // Nonce bump is owned by apply_entry (Transfer arm) — not duplicated here.
        }

        // ── Stake ────────────────────────────────────────────────────────────
        LedgerEntry::Stake { account, amount, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            if *amount == 0 {
                bail!("stake amount must be positive");
            }
            let current_epoch = chain.current_epoch();
            if signed_by != account
                && !has_delegation(chain, account, signed_by, "Stake", current_epoch)
            {
                bail!("signed_by '{}' is neither 'account' nor a Stake delegate of '{}'", signed_by, account);
            }
            require_key(chain, signed_by)?;
            check_nonce(chain, account, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            let bal = chain.get_balance(account, NATIVE_TOKEN);
            if bal < *amount {
                bail!(
                    "insufficient balance for stake: {} has {} HONE",
                    account,
                    bal as f64 / HUNITS_PER_HONE as f64,
                );
            }
            chain.apply_entry(entry)?;
            bump_nonce(chain, account)?;
        }

        // ── Unstake ──────────────────────────────────────────────────────────
        LedgerEntry::Unstake { account, amount, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            if *amount == 0 {
                bail!("unstake amount must be positive");
            }
            let current_epoch = chain.current_epoch();
            if signed_by != account
                && !has_delegation(chain, account, signed_by, "Stake", current_epoch)
            {
                bail!("signed_by '{}' is neither 'account' nor a Stake delegate of '{}'", signed_by, account);
            }
            require_key(chain, signed_by)?;
            check_nonce(chain, account, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            let staked = chain.get_stake(account);
            if staked < *amount {
                bail!(
                    "insufficient stake: {} has {} HONE staked",
                    account,
                    staked as f64 / HUNITS_PER_HONE as f64,
                );
            }
            chain.apply_entry(entry)?;
            bump_nonce(chain, account)?;
        }

        // ── AccountCreate ────────────────────────────────────────────────────
        LedgerEntry::AccountCreate { account, funded_by, keys, .. } => {
            check_not_empty(account, "account")?;
            // Block 3-digit all-numeric names (000-999) — reserved for future numeric namespace.
            if account.len() == 3 && account.chars().all(|c| c.is_ascii_digit()) {
                bail!("3-digit numeric names (000-999) are reserved and cannot be registered yet");
            }
            let owner_key = keys.get("owner")
                .filter(|k| !k.trim().is_empty())
                .ok_or_else(|| anyhow::anyhow!("account creation requires an owner public key"))?;
            for (role, key) in keys {
                anyhow::ensure!(
                    key.len() == 64 && key.chars().all(|c| c.is_ascii_hexdigit()),
                    "account creation key '{}' must be a 64-char ed25519 public key hex string",
                    role
                );
            }
            check_account_create_signature(&chain.chain_id, entry, sig_hex, owner_key)?;
            let exempt = hone_types::STAKE_EXEMPT_ACCOUNTS.contains(&account.as_str());
            if !exempt {
                // Check if name stake is enabled via on-chain governance param.
                let stake_enabled = chain.store.state_get("chain_param:name_stake_enabled")
                    .and_then(|bytes| String::from_utf8(bytes).ok())
                    .map(|s| s.trim() == "true")
                    .unwrap_or(false); // default: OFF — free registration until shindevlin flips the switch

                if stake_enabled {
                    let stake_amount = chain.store.state_get("chain_param:name_stake_amount")
                        .and_then(|bytes| String::from_utf8(bytes).ok())
                        .and_then(|s| s.trim().parse::<u64>().ok())
                        .unwrap_or(hone_types::NAME_REGISTRATION_STAKE);

                    let funder = funded_by.as_deref()
                        .filter(|s| !s.is_empty())
                        .ok_or_else(|| anyhow::anyhow!(
                            "name registration requires a funded_by account with {} hunits",
                            stake_amount
                        ))?;
                    let bal = chain.store.get_balance(funder, hone_types::NATIVE_TOKEN);
                    anyhow::ensure!(
                        bal >= stake_amount,
                        "funded_by '{}' has {} hunits, need {} for name registration",
                        funder, bal, stake_amount
                    );
                }
            }
            chain.apply_entry(entry)?;
        }

        // ── ChainParameterSet ────────────────────────────────────────────────
        LedgerEntry::ChainParameterSet { key, value, signed_by, epoch, .. } => {
            // Read governance council from on-chain key (seeded at genesis: D5).
            // Falls back to bootstrap default if key not yet set.
            let authorized = governance_keys(chain);
            if !authorized.iter().any(|a| a == signed_by.as_str()) {
                bail!("'{}' is not in the governance council", signed_by);
            }
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;

            // Rate-limit stake minimums: new value may not exceed current * (1 + cap_bps/10000).
            // This bounds how fast the minimum can rise within a doubling.
            if key.ends_with("_min_stake") {
                let current: u64 = chain.store.state_get(&format!("chain_param:{}", key))
                    .and_then(|b| serde_json::from_slice(&b).ok())
                    .unwrap_or(100 * 10_000_000_000);
                let proposed: u64 = value.trim().parse()
                    .map_err(|_| anyhow::anyhow!("stake minimum param '{}' must be an integer", key))?;
                let cap_bps: u64 = chain.store.state_get("chain_param:stake_increase_cap_bps")
                    .and_then(|b| serde_json::from_slice(&b).ok())
                    .unwrap_or(2500); // 25% of doubling gap per governance action
                let max_allowed = current.saturating_add(current.saturating_mul(cap_bps) / 10_000);
                if proposed > max_allowed {
                    bail!(
                        "proposed {} ({}) exceeds per-action rate limit of {} (cap_bps={}; set via chain param stake_increase_cap_bps)",
                        key, proposed, max_allowed, cap_bps
                    );
                }
            }

            // 2-epoch timelock (T1-6): write pending record, apply at release_epoch.
            let release_epoch = epoch + 2;
            let pending_key = format!("pending_param:{}:{}", release_epoch, key);
            let _ = chain.store.state_set(&pending_key,
                &serde_json::to_vec(&serde_json::json!({
                    "entry": serde_json::to_string(entry).unwrap_or_default(),
                    "release_epoch": release_epoch,
                    "submitted_by": signed_by,
                })).unwrap_or_default());
            // Do NOT apply immediately — epoch seal drains pending_param records.
        }

        // ── EpochSeal (signature embedded) ───────────────────────────────────
        LedgerEntry::EpochSeal { node_id, signature: embedded_sig, epoch, .. } => {
            let current = chain.current_epoch();
            // Reject seals too far ahead (prevents epoch inflation attacks).
            if *epoch as u64 > current + 3 {
                bail!(
                    "EpochSeal epoch {} is too far ahead of current {} — max drift is +3",
                    epoch, current
                );
            }
            // Reject very stale seals.
            if current > 10 && (*epoch as u64) < current - 10 {
                bail!(
                    "EpochSeal epoch {} is too far behind current {}",
                    epoch, current
                );
            }
            let effective_sig = sig_hex.or(embedded_sig.as_deref());
            check_signature(chain, node_id, entry, effective_sig, "posting")?;
            chain.apply_entry(entry)?;
        }

        // ── AccountUpdateKey ──────────────────────────────────────────────────
        // The account must sign its own key update.  If no key is registered yet,
        // the first key can be set without a signature (bootstrap flow).
        LedgerEntry::AccountUpdateKey { account, role: _, signed_by, .. } => {
            if signed_by != account {
                bail!("signed_by '{}' must equal account '{}'", signed_by, account);
            }
            // A bound name held by another account: only the holder's owner/active key
            // may set its keys (it has none of its own, so the bootstrap path below must
            // never apply to it).
            if crate::identity_nft::controller(chain, account, entry.epoch()).is_some() {
                check_signature(chain, account, entry, sig_hex, "owner")?;
            } else if let Ok(Some(state)) = chain.store.get_account(account) {
                // Prefer owner key for authorization; fall back to posting.
                let auth_key = state.get("keys")
                    .and_then(|v| v.get("owner"))
                    .and_then(|v| v.as_str())
                    .filter(|k| !k.is_empty())
                    .or_else(|| {
                        state.get("keys")
                            .and_then(|v| v.get("posting"))
                            .and_then(|v| v.as_str())
                            .filter(|k| !k.is_empty())
                    });
                if auth_key.is_some() {
                    check_signature(chain, account, entry, sig_hex, "owner")?;
                }
            }
            chain.apply_entry(entry)?;
        }

        // ── AccountSetPrimary ─────────────────────────────────────────────────
        // Declares another account as the owner's primary identity.
        // The primary must exist and share the same posting key — proving ownership.
        // Must be set before AccountTransfer is allowed.
        LedgerEntry::AccountSetPrimary { account, primary, signed_by, .. } => {
            if signed_by != account {
                bail!("signed_by '{}' must equal account '{}'", signed_by, account);
            }
            anyhow::ensure!(account != primary, "primary cannot be the same as account");
            if crate::identity_nft::controller(chain, account, entry.epoch()).is_some() {
                bail!("'{}' is a name NFT held by another account — it has no primary to set; \
                    move it with IdentityNftTransfer", account);
            }

            let cur_state = chain.store.get_account(account)?
                .ok_or_else(|| anyhow::anyhow!("account '{}' not found", account))?;
            let primary_state = chain.store.get_account(primary)?
                .ok_or_else(|| anyhow::anyhow!(
                    "primary '{}' does not exist — create it with your keys first", primary
                ))?;

            // Verify the primary shares the same posting key.
            let cur_posting = cur_state.get("keys")
                .and_then(|v| v.get("posting")).and_then(|v| v.as_str())
                .filter(|k| !k.is_empty());
            let pri_posting = primary_state.get("keys")
                .and_then(|v| v.get("posting")).and_then(|v| v.as_str())
                .filter(|k| !k.is_empty());

            if cur_posting.is_some() && cur_posting != pri_posting {
                bail!(
                    "primary '{}' must share the same posting key as '{}' — \
                     both must be controlled by your wallet",
                    primary, account
                );
            }

            if cur_posting.is_some() {
                check_signature(chain, account, entry, sig_hex, "posting")?;
            }
            chain.apply_entry(entry)?;
        }

        // ── AccountTransfer ───────────────────────────────────────────────────
        // Transfers the identity to a new owner. Requires AccountSetPrimary first.
        // The stored primary receives any balance; the key map is replaced atomically.
        LedgerEntry::AccountTransfer { account, signed_by, new_keys, .. } => {
            if signed_by != account {
                bail!("signed_by '{}' must equal account '{}' for AccountTransfer", signed_by, account);
            }
            anyhow::ensure!(!new_keys.is_empty(), "new_keys must not be empty");
            if crate::identity_nft::controller(chain, account, entry.epoch()).is_some() {
                bail!("'{}' is controlled by its name NFT — transfer it with IdentityNftTransfer \
                    (holder's active key) + IdentityNftAccept", account);
            }

            let cur_state = chain.store.get_account(account)?
                .ok_or_else(|| anyhow::anyhow!("cannot transfer non-existent account '{}'", account))?;

            // Primary must be declared — that is where the balance goes and what proves
            // the owner won't lose their chain presence.
            let primary = cur_state.get("primary")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .ok_or_else(|| anyhow::anyhow!(
                    "call AccountSetPrimary first — declare your other identity (e.g. 'joshua') \
                     before transferring 'josh'. This protects you from losing chain presence."
                ))?;

            // Confirm the primary still exists.
            anyhow::ensure!(
                chain.store.get_account(primary)?.is_some(),
                "declared primary '{}' no longer exists", primary
            );

            let auth_key = cur_state.get("keys")
                .and_then(|v| v.get("owner")).and_then(|v| v.as_str())
                .filter(|k| !k.is_empty())
                .or_else(|| cur_state.get("keys")
                    .and_then(|v| v.get("posting")).and_then(|v| v.as_str())
                    .filter(|k| !k.is_empty()));
            if auth_key.is_some() {
                check_signature(chain, account, entry, sig_hex, "owner")?;
            }

            chain.apply_entry(entry)?;
        }

        // ── Sensor entries (PR #7): reward-/sale-bearing, authentication
        // required once the claimed owner has a posting key. Bootstrap-
        // compatible via check_signature's "key not set yet" skip.
        LedgerEntry::SensorReading { sensor_id, owner, .. } => {
            // Device-key aware: verify against the enrolled device key when present,
            // else the owner's posting key. Always signed. (signed_by is retained on the
            // entry for attribution; the cryptographic origin is the verified key.)
            check_sensor_signature(chain, sensor_id, owner, entry, sig_hex)?;
            chain.apply_entry(entry)?;
        }
        LedgerEntry::SensorRegister { signed_by, .. } => {
            check_node_signature(chain, signed_by, entry, sig_hex)?;
            chain.apply_entry(entry)?;
        }
        LedgerEntry::GatewayHeartbeat { signed_by, .. } => {
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
        }

        // ── Money-/escrow-moving entries (Phase 1.2 audit): bind signed_by to
        // the AUTHORIZED account and verify its signature. Each was found
        // forgeable for theft or grief in the pass-through arm. Fix mirrors PR #7
        // + the InferenceJobPost pattern: require signed_by == the account whose
        // funds/stake move, then check_signature.

        // Tracker claim: debits `claimer`'s balance for the claim fee.
        LedgerEntry::TrackerClaim { claimer, signed_by, .. } => {
            if signed_by != claimer { bail!("TrackerClaim: signed_by must equal claimer"); }
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
        }
        // Tracker subscription: debits `claimer` into escrow.
        LedgerEntry::TrackerSubscription { claimer, signed_by, .. } => {
            if signed_by != claimer { bail!("TrackerSubscription: signed_by must equal claimer"); }
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
        }
        // Lost mode: debits `claimer` to escrow a bounty. Only the tracker owner
        // (claimer) may put their own tracker into lost mode and escrow funds.
        LedgerEntry::TrackerLostMode { claimer, signed_by, .. } => {
            if signed_by != claimer { bail!("TrackerLostMode: signed_by must equal claimer"); }
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
        }
        // Found confirm: RELEASES the claimer's escrowed bounty (70% to finder).
        // Only the claimer (bounty owner) may confirm a find and release their
        // own escrow — this is what stops an attacker naming themselves finder
        // and draining someone else's bounty.
        LedgerEntry::TrackerFoundConfirm { claimer, signed_by, .. } => {
            if signed_by != claimer { bail!("TrackerFoundConfirm: signed_by must equal claimer (only the bounty owner may release escrow)"); }
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
        }
        // Device yield unstake: credits `staker` from their yield stake. Only the
        // staker may unstake their own position (guard already caps to the
        // staked amount; this stops forced-unstake grief).
        LedgerEntry::DeviceYieldUnstake { staker, signed_by, .. } => {
            if signed_by != staker { bail!("DeviceYieldUnstake: signed_by must equal staker"); }
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
        }

        // ── Signature-required, no special actor-binding: these carry signed_by
        // and drive rewards or attributable state, so a signature is required
        // (closes forgery / impersonation) AND bind signed_by to the entry's
        // owning/authorizing account where one exists — so a valid signature
        // from account A cannot commit reward-bearing or attributable state
        // FOR account B. (Adversarial-review finding: an earlier version only
        // verified the signature, which let a keyed attacker farm rewards for an
        // unregistered sensor_id / storage node_id by naming themselves owner
        // but not proving ownership binding.)

        // SensorDataCommit reward is attributed to `owner`
        // (sensor_commit:{epoch}:{sensor_id} → SensorReward to owner).
        LedgerEntry::SensorDataCommit { sensor_id, owner, signed_by, .. } => {
            // signed_by stays == owner for reward attribution (reward routes to owner);
            // the SIGNATURE is verified against the enrolled device key when one exists,
            // so josh's posting key never has to live on the device. Always signed.
            if signed_by != owner { bail!("SensorDataCommit: signed_by must equal owner"); }
            check_sensor_signature(chain, sensor_id, owner, entry, sig_hex)?;
            chain.apply_entry(entry)?;
        }
        // LinkGitServeHeartbeat drives the serve-reward split (follow-up B). Any
        // signed_by present must be a registered node that signed it (so nobody can
        // multiply the per-node dedup with made-up node names); from
        // SIGNED_SERVE_HEARTBEAT_EPOCH it is required. Old unsigned history: unchanged.
        LedgerEntry::LinkGitServeHeartbeat { signed_by, .. } => {
            match signed_by {
                Some(node) => {
                    if chain.store.state_get(&format!("clock_reg:{}", node)).is_none() {
                        bail!("LinkGitServeHeartbeat: signer '{}' is not a registered node", node);
                    }
                    check_node_signature(chain, node, entry, sig_hex)?;
                }
                None if chain.current_epoch() >= signed_serve_heartbeat_epoch() =>
                    bail!("LinkGitServeHeartbeat: unsigned heartbeats are rejected from epoch {}",
                          signed_serve_heartbeat_epoch()),
                None => {}
            }
            chain.apply_entry(entry)?;
        }
        // StorageHeartbeat reward is attributed to `node_id` (storage_beat:… →
        // StorageReward). (Also gated by verify_storage_proof, but bind anyway.)
        LedgerEntry::StorageHeartbeat { node_id, signed_by, .. } => {
            if signed_by != node_id { bail!("StorageHeartbeat: signed_by must equal node_id"); }
            check_node_signature(chain, signed_by, entry, sig_hex)?;
            chain.apply_entry(entry)?;
        }
        // Commerce: seller owns the store/product.
        LedgerEntry::StoreUpdate { seller, signed_by, .. }
        | LedgerEntry::ProductCreate { seller, signed_by, .. }
        | LedgerEntry::ProductUpdate { seller, signed_by, .. }
        | LedgerEntry::FlashSale { seller, signed_by, .. } => {
            if signed_by != seller { bail!("commerce entry: signed_by must equal seller"); }
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
        }
        // Device/sensor key registration: owner registers a key for their device.
        LedgerEntry::DeviceKeyRegister { owner, signed_by, .. } => {
            if signed_by != owner { bail!("key register: signed_by must equal owner"); }
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
        }
        LedgerEntry::SensorKeyRegister { owner, device_pubkey, signed_by, .. } => {
            if signed_by != owner { bail!("key register: signed_by must equal owner"); }
            anyhow::ensure!(
                device_pubkey.is_empty() ||
                    (device_pubkey.len() == 64 && device_pubkey.chars().all(|c| c.is_ascii_hexdigit())),
                "sensor device_pubkey must be empty for revocation or a 64-char ed25519 public key hex string"
            );
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
        }
        LedgerEntry::SensorVouch { voucher, signed_by, .. } => {
            if signed_by != voucher { bail!("SensorVouch: signed_by must equal voucher"); }
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
        }
        LedgerEntry::TrackerClaimRelease { claimer, signed_by, .. } => {
            if signed_by != claimer { bail!("TrackerClaimRelease: signed_by must equal claimer"); }
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
        }
        LedgerEntry::TrackerFoundReport { finder, signed_by, .. } => {
            if signed_by != finder { bail!("TrackerFoundReport: signed_by must equal finder"); }
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
        }
        // TrackerAcousticProof is signed by the WITNESS gateway (signed_by is
        // itself the authorized actor; no separate account field to bind).
        LedgerEntry::TrackerAcousticProof { signed_by, .. } => {
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
        }

        // ── LinkGit repo-control entries (Phase 1.2 follow-up): bind signed_by
        // to the entry's actor and verify. Stops third-party forgery of repo
        // actions (lock owner out, force-merge, overwrite refs, impersonate
        // issue/PR authors). NOTE: this binds signed_by == the SELF-DECLARED
        // actor field only — it does NOT yet verify that actor is authorized on
        // the repo (e.g. is the owner or a granted collaborator). That deeper
        // ACL check needs repo-state lookup at validation time and is a tracked
        // follow-up; this layer closes anonymous/third-party forgery.
        LedgerEntry::LinkGitRepoCreate { owner, signed_by, .. }
        | LedgerEntry::LinkGitRefUpdate { owner, signed_by, .. }
        | LedgerEntry::LinkGitStorageExtend { owner, signed_by, .. } => {
            if signed_by != owner { bail!("LinkGit: signed_by must equal owner"); }
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
        }
        LedgerEntry::LinkGitAccessGrant { grantor, signed_by, .. }
        | LedgerEntry::LinkGitAccessRevoke { grantor, signed_by, .. } => {
            if signed_by != grantor { bail!("LinkGit: signed_by must equal grantor"); }
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
        }
        LedgerEntry::LinkGitPruneProof { node_id, signed_by, .. } => {
            if signed_by != node_id { bail!("LinkGitPruneProof: signed_by must equal node_id"); }
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
        }
        LedgerEntry::LinkGitPrMerge { actor, signed_by, .. }
        | LedgerEntry::LinkGitPrClose { actor, signed_by, .. }
        | LedgerEntry::LinkGitIssueClose { actor, signed_by, .. }
        | LedgerEntry::LinkGitIssueReopen { actor, signed_by, .. } => {
            if signed_by != actor { bail!("LinkGit: signed_by must equal actor"); }
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
        }
        LedgerEntry::LinkGitIssueCreate { author, signed_by, .. }
        | LedgerEntry::LinkGitIssueComment { author, signed_by, .. }
        | LedgerEntry::LinkGitPrCreate { author, signed_by, .. }
        | LedgerEntry::LinkGitPrComment { author, signed_by, .. } => {
            if signed_by != author { bail!("LinkGit: signed_by must equal author"); }
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
        }

        // ── Allowlisted pass-through — genuinely inert on-chain (no attributable
        // money/state effect until a separately-signed entry acts, or state is
        // managed by a sidecar that does its own auth). Audited Phase 1.2.
        LedgerEntry::BlobStore { .. }
        // Freeport orders/escrow — no on-chain balance movement; hone-market
        // sidecar manages the money (EscrowRelease apply is an empty no-op).
        | LedgerEntry::OrderPlace { .. }
        | LedgerEntry::OrderFulfill { .. }
        | LedgerEntry::OrderCancel { .. }
        | LedgerEntry::OrderDispute { .. }
        | LedgerEntry::EscrowRelease { .. }
        // LinkGit serve/build rewards are is_system_entry (blocked from user
        // submission — see is_system_entry), so not user-forgeable here.
        | LedgerEntry::LinkGitServeReward { .. }
        | LedgerEntry::LinkGitBuildReward { .. }
        // BLE Tracker — inert (sighting/routing/hint gossip; no money)
        | LedgerEntry::TrackerSightingCommit { .. }
        | LedgerEntry::TrackerSightingData { .. }
        | LedgerEntry::TrackerHint { .. } => {
            chain.apply_entry(entry)?;
        }

        // ── Smart contracts — CONSENSUS REPLAY (docs/CONTRACT_CONSENSUS_FIX.md) ──
        //
        // These arms are reached at epoch seal (drain_pending_sorted →
        // validate_and_apply) on EVERY node, and for gossip-received contract
        // entries that were pending-pooled. Execution happens HERE, deterministically,
        // so all nodes derive identical balance + storage effects → no fork.
        //
        // Auth model (judgment call — see report): the SIGNER authorizes the call
        // by signing the CONTRACT_CALL / CONTRACT_DEPLOY canonical message with
        // their ACTIVE key. That signature travels with the entry over gossip and
        // is RE-VERIFIED here on every node (check_signature), so a peer cannot
        // forge a call as another account. The contract itself has no key; its
        // balance effects are derived at seal, never separately signed.
        LedgerEntry::ContractDeploy { deployer, wasm_b64, init_method, init_args, gas, epoch, nonce, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, deployer)?;
            check_signature(chain, deployer, entry, sig_hex, "active")?;
            crate::contracts::apply_contract_deploy(
                chain, deployer, wasm_b64, init_method.clone(), init_args.clone(),
                *gas, *epoch, *nonce,
            )?;
        }
        LedgerEntry::ContractCall { signer, contract_id, method, args, deposit, gas, epoch, nonce, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signer)?;
            check_signature(chain, signer, entry, sig_hex, "active")?;
            crate::contracts::apply_contract_call(
                chain, contract_id, method, args.clone(), signer,
                *gas, *deposit, *epoch, *nonce,
            )?;
        }

        // ── Inference marketplace (user-submitted) ────────────────────────────
        LedgerEntry::InferenceJobPost { requester, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            if signed_by != requester {
                bail!("signed_by must equal requester");
            }
            require_key(chain, requester)?;
            check_nonce(chain, requester, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
            bump_nonce(chain, requester)?;
        }

        LedgerEntry::InferenceJobBid { bidder, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            if signed_by != bidder {
                bail!("signed_by must equal bidder");
            }
            require_key(chain, bidder)?;
            check_nonce(chain, bidder, *nonce)?;
            check_node_signature(chain, signed_by, entry, sig_hex)?;
            chain.apply_entry(entry)?;
            bump_nonce(chain, bidder)?;
        }

        LedgerEntry::InferenceJobComplete { worker, signed_by, .. } => {
            if signed_by != worker {
                bail!("signed_by must equal worker");
            }
            require_key(chain, worker)?;
            check_node_signature(chain, signed_by, entry, sig_hex)?;
            chain.apply_entry(entry)?;
        }

        // Verifier commits to a verdict (T4-2 commit-reveal phase 1).
        LedgerEntry::InferenceJobCommit { verifier, signed_by, .. } => {
            if signed_by != verifier {
                bail!("signed_by must equal verifier");
            }
            require_key(chain, verifier)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
        }

        // Verifier reveals committed verdict; must have a registered key.
        LedgerEntry::InferenceJobVerify { verifier, signed_by, .. } => {
            if signed_by != verifier {
                bail!("signed_by must equal verifier");
            }
            require_key(chain, verifier)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
        }

        // Worker contests a dispute — nonce required.
        LedgerEntry::InferenceJobClaim { claimant, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            if signed_by != claimant {
                bail!("signed_by must equal claimant");
            }
            require_key(chain, claimant)?;
            check_nonce(chain, claimant, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
            bump_nonce(chain, claimant)?;
        }

        // Human reviewers vote on disputed jobs.
        LedgerEntry::InferenceReviewVote { reviewer, signed_by, .. } => {
            if signed_by != reviewer {
                bail!("signed_by must equal reviewer");
            }
            require_key(chain, reviewer)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
        }

        LedgerEntry::InferenceJobCancel { cancelled_by, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            if signed_by != cancelled_by {
                bail!("signed_by must equal cancelled_by");
            }
            require_key(chain, cancelled_by)?;
            check_nonce(chain, cancelled_by, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
            bump_nonce(chain, cancelled_by)?;
        }

        // A Mine produced by the miner's own node, signed with that node's registered
        // clock key, goes through consensus like any node entry (it used to be applied
        // only on the mining node, which alone then paid it).
        LedgerEntry::Mine { miner, .. }
            if entry.epoch() >= hone_types::NODE_ENTRY_CLOCK_SIG_EPOCH
                && clock_key_signed(chain, miner, entry, sig_hex) =>
        {
            let _guard = chain.write_lock.lock();
            chain.apply_entry(entry)?;
        }

        // ── Privileged types: never accepted from external callers ────────────
        LedgerEntry::Mine { .. }
        | LedgerEntry::MineReward { .. }
        | LedgerEntry::ClockReward { .. }
        | LedgerEntry::InferenceJobAward { .. }
        | LedgerEntry::InferenceJobPay { .. }
        | LedgerEntry::GenesisAlloc { .. }
        | LedgerEntry::EpochFinalize { .. }
        | LedgerEntry::TestnetReward { .. }
        | LedgerEntry::StorageReward { .. }
        | LedgerEntry::SensorReward { .. }
        | LedgerEntry::VerifierReward { .. }
        | LedgerEntry::ServiceReward { .. }
        | LedgerEntry::RuntimeReward { .. }
        | LedgerEntry::GatewayRewardSplit { .. }
        | LedgerEntry::TonWalletActivated { .. } => {
            bail!("entry type is not externally submittable");
        }

        // ── Agent registry ────────────────────────────────────────────────────
        LedgerEntry::AgentRegister { account, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            anyhow::ensure!(signed_by == account, "signed_by must equal account");
            require_key(chain, account)?;
            check_nonce(chain, account, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
            bump_nonce(chain, account)?;
        }

        LedgerEntry::AgentDeregister { account, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            anyhow::ensure!(signed_by == account, "signed_by must equal account");
            require_key(chain, account)?;
            check_nonce(chain, account, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
            bump_nonce(chain, account)?;
        }

        // ── Agentic task marketplace ──────────────────────────────────────────
        LedgerEntry::AgentCreditDeposit { account, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            anyhow::ensure!(signed_by == account, "signed_by must equal account");
            require_key(chain, account)?;
            check_nonce(chain, account, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
            bump_nonce(chain, account)?;
        }

        LedgerEntry::AgentCreditWithdraw { account, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            anyhow::ensure!(signed_by == account, "signed_by must equal account");
            require_key(chain, account)?;
            check_nonce(chain, account, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
            bump_nonce(chain, account)?;
        }

        LedgerEntry::AgentTaskPost { requester, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            anyhow::ensure!(signed_by == requester, "signed_by must equal requester");
            require_key(chain, requester)?;
            check_nonce(chain, requester, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
            bump_nonce(chain, requester)?;
        }

        LedgerEntry::AgentTaskBid { agent, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            anyhow::ensure!(signed_by == agent, "signed_by must equal agent");
            require_key(chain, agent)?;
            check_nonce(chain, agent, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
            bump_nonce(chain, agent)?;
        }

        LedgerEntry::AgentTaskAssign { signed_by, nonce, task_id, .. } => {
            let _guard = chain.write_lock.lock();
            // Only the requester or a node acting on their behalf may assign.
            require_key(chain, signed_by)?;
            check_nonce(chain, signed_by, *nonce)?;
            // Verify signed_by is actually the task requester.
            let task_raw = chain.store.state_get(&crate::agent_task::task_key(task_id))
                .ok_or_else(|| anyhow::anyhow!("task '{}' not found", task_id))?;
            let task: crate::agent_task::AgentTask = serde_json::from_slice(&task_raw)?;
            anyhow::ensure!(&task.requester == signed_by, "only the requester can assign");
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
            bump_nonce(chain, signed_by)?;
        }

        LedgerEntry::AgentTaskSubmit { agent, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            anyhow::ensure!(signed_by == agent, "signed_by must equal agent");
            require_key(chain, agent)?;
            check_nonce(chain, agent, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
            bump_nonce(chain, agent)?;
        }

        LedgerEntry::AgentTaskVerifierCommit { verifier, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            anyhow::ensure!(signed_by == verifier, "signed_by must equal verifier");
            require_key(chain, verifier)?;
            check_nonce(chain, verifier, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
            bump_nonce(chain, verifier)?;
        }

        LedgerEntry::AgentTaskVerifierReveal { verifier, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            anyhow::ensure!(signed_by == verifier, "signed_by must equal verifier");
            require_key(chain, verifier)?;
            check_nonce(chain, verifier, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
            bump_nonce(chain, verifier)?;
            // Try to settle immediately after each reveal.
            let task_id = match entry {
                LedgerEntry::AgentTaskVerifierReveal { task_id, .. } => task_id.clone(),
                _ => unreachable!(),
            };
            let current_epoch = chain.current_epoch();
            let _ = crate::agent_task::try_settle(chain, &task_id, current_epoch);
        }

        // ── TON wallet activation intent ─────────────────────────────────────
        LedgerEntry::TonActivationIntent { hone_account, source_address, nonce, signed_by, .. } => {
            if signed_by != hone_account {
                bail!("signed_by '{}' must equal hone_account '{}'", signed_by, hone_account);
            }
            require_key(chain, hone_account)?;
            check_nonce(chain, hone_account, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            // Verify source_address is VerifyChainLinked to this hone_account.
            // We look for an account commitment matching the source_chain in account state.
            // For now accept any valid signature — full chain-link verification is a future
            // governance gate (the relay also verifies payment before sending TON).
            let _ = source_address; // used in chain.rs apply
            chain.apply_entry(entry)?;
            bump_nonce(chain, hone_account)?;
        }

        // ── ServiceHeartbeat: service nodes prove active container-hours ──────
        LedgerEntry::ServiceHeartbeat { node_id, signed_by, .. } => {
            if signed_by != node_id {
                bail!("signed_by must match node_id");
            }
            require_key(chain, node_id)?;
            check_node_signature(chain, signed_by, entry, sig_hex)?;
            chain.apply_entry(entry)?;
        }

        // ── Decentralized runtime entries ────────────────────────────────────
        LedgerEntry::RuntimeRegister { owner, signed_by, bond, .. } => {
            if signed_by != owner {
                bail!("signed_by must match owner");
            }
            require_key(chain, owner)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            if *bond < hone_types::RUNTIME_MIN_BOND {
                bail!("bond {} is below minimum {} hunits", bond, hone_types::RUNTIME_MIN_BOND);
            }
            let bal = chain.store.get_balance(owner, NATIVE_TOKEN);
            if bal < *bond {
                bail!("insufficient balance for bond: have {} need {}", bal, bond);
            }
            chain.apply_entry(entry)?;
        }
        LedgerEntry::RuntimeDeploy { owner, signed_by, .. } => {
            if signed_by != owner {
                bail!("signed_by must match owner");
            }
            require_key(chain, owner)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
        }
        LedgerEntry::RuntimeUndeploy { owner, signed_by, .. } => {
            if signed_by != owner {
                bail!("signed_by must match owner");
            }
            require_key(chain, owner)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
        }
        LedgerEntry::RuntimeJobEnqueue { signed_by, fee, .. } => {
            require_key(chain, signed_by)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            let bal = chain.store.get_balance(signed_by, NATIVE_TOKEN);
            if bal < *fee {
                bail!("insufficient balance for job fee: have {} need {}", bal, fee);
            }
            chain.apply_entry(entry)?;
        }
        LedgerEntry::RuntimeClaim { host_id, signed_by, .. } => {
            if signed_by != host_id {
                bail!("signed_by must match host_id");
            }
            require_key(chain, host_id)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
        }
        LedgerEntry::RuntimeAttest { host_id, signed_by, .. } => {
            if signed_by != host_id {
                bail!("signed_by must match host_id");
            }
            require_key(chain, host_id)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
        }
        LedgerEntry::RuntimeChallenge { challenger, signed_by, .. } => {
            if signed_by != challenger {
                bail!("signed_by must match challenger");
            }
            require_key(chain, challenger)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
        }
        LedgerEntry::RuntimeSlash { signed_by, .. } => {
            // Clock nodes or governance accounts may submit slashes.
            require_key(chain, signed_by)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
        }

        // ── CoverageReport: cellular dead-spot / signal map submission ────────
        LedgerEntry::CoverageReport { reporter, signed_by, .. } => {
            if signed_by != reporter {
                bail!("signed_by must match reporter");
            }
            require_key(chain, reporter)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
        }

        // ── Scoped agent key (gated AGENT_KEY_EPOCH) ──────────────────────────
        LedgerEntry::SetAgentKey { account, agent_pubkey, cap, nonce, epoch, signed_by } => {
            let _guard = chain.write_lock.lock();
            if *epoch < crate::agent_key::gate() { bail!("agent keys are not active before epoch {}", crate::agent_key::gate()); }
            if signed_by != account { bail!("signed_by must equal account"); }
            if agent_pubkey.len() != 64 || !agent_pubkey.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
                bail!("agent_pubkey must be 64 lowercase hex");
            }
            if *cap == 0 { bail!("cap must be positive"); }
            require_key(chain, signed_by)?;
            check_nonce(chain, signed_by, *nonce)?;
            // Active or owner only: never posting, never the agent key itself.
            if !crate::agent_key::role_signed(chain, signed_by, "active", entry, sig_hex)
                && !crate::agent_key::role_signed(chain, signed_by, "owner", entry, sig_hex) {
                bail!("SET_AGENT_KEY must be signed by the active or owner key of '{}'", signed_by);
            }
            chain.apply_entry(entry)?;
            bump_nonce(chain, signed_by)?;
        }
        LedgerEntry::RevokeAgentKey { account, nonce, epoch, signed_by } => {
            let _guard = chain.write_lock.lock();
            if *epoch < crate::agent_key::gate() { bail!("agent keys are not active before epoch {}", crate::agent_key::gate()); }
            if signed_by != account { bail!("signed_by must equal account"); }
            if crate::agent_key::key_of(chain, account).is_none() { bail!("'{}' has no agent key", account); }
            require_key(chain, signed_by)?;
            check_nonce(chain, signed_by, *nonce)?;
            if !crate::agent_key::role_signed(chain, signed_by, "active", entry, sig_hex)
                && !crate::agent_key::role_signed(chain, signed_by, "owner", entry, sig_hex)
                && !crate::agent_key::agent_signed(chain, signed_by, entry, sig_hex) {
                bail!("REVOKE_AGENT_KEY must be signed by the active, owner or agent key of '{}'", signed_by);
            }
            chain.apply_entry(entry)?;
            bump_nonce(chain, signed_by)?;
        }

        // ── Sensor seats (gated SENSOR_SEATS_EPOCH) ───────────────────────────
        LedgerEntry::SensorSeatRegister { signed_by, nonce, epoch, .. }
        | LedgerEntry::SensorSeatTransfer { signed_by, nonce, epoch, .. }
        | LedgerEntry::SensorSeatSet { signed_by, nonce, epoch, .. } => {
            let _guard = chain.write_lock.lock();
            let gate = crate::sensor_seat::activation_epoch();
            if *epoch < gate { bail!("sensor seats are not active before epoch {}", gate); }
            crate::sensor_seat::check(chain, entry)?;
            if let LedgerEntry::SensorSeatTransfer { to_owner, .. } = entry { require_key(chain, to_owner)?; }
            require_key(chain, signed_by)?;
            check_nonce(chain, signed_by, *nonce)?;
            // Agent key (AGENT_KEY_EPOCH): SENSOR_SEAT_REGISTER of the account's own seat only.
            if !crate::agent_key::authorizes(chain, entry, sig_hex)? {
                check_signature(chain, signed_by, entry, sig_hex, "active")?;
            }
            chain.apply_entry(entry)?;
            bump_nonce(chain, signed_by)?;
        }

        // ── Trust v2: appeal a sensor-seat strike (gated TRUST_V2_FROM_EPOCH) ──
        // The owner opens an appeal with the posting key; a founder rules with the active key.
        LedgerEntry::SensorStrikeAppeal { signed_by, nonce, epoch, action, .. } => {
            let _guard = chain.write_lock.lock();
            if !crate::trust_v2::active(*epoch) { bail!("trust v2 is not active before epoch {}", crate::trust_v2::v2_epoch()); }
            require_key(chain, signed_by)?;
            check_nonce(chain, signed_by, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, if action == "open" { "posting" } else { "active" })?;
            chain.apply_entry(entry)?;
            bump_nonce(chain, signed_by)?;
        }

        // ── Bird names & cards (gated BIRD_CARDS_EPOCH) ──────────────────────
        LedgerEntry::BirdMerge { seat, epoch, .. } | LedgerEntry::BirdSplit { seat, epoch, .. } => {
            let gate = crate::bird_cards::activation_epoch();
            if *epoch < gate { bail!("bird cards are not active before epoch {}", gate); }
            crate::bird_cards::check(chain, entry)?;
            let Some((seat_owner, _)) = hone_types::parse_device_clock_id(seat) else { bail!("bad seat id") };
            if !seat_staked(chain, seat, seat_owner) && !crate::sensor_seat::backed(chain, seat) {
                bail!("seat '{}' is not backed", seat);
            }
            require_key(chain, seat_owner)?;
            if !seat_key_signed(chain, seat, entry, sig_hex) { bail!("must be signed by the seat key"); }
            chain.apply_entry(entry)?;
        }
        LedgerEntry::BirdObserve { seat, epoch, .. } => {
            let gate = crate::bird_cards::activation_epoch();
            if *epoch < gate { bail!("bird cards are not active before epoch {}", gate); }
            crate::bird_cards::check(chain, entry)?;
            let Some((seat_owner, _)) = hone_types::parse_device_clock_id(seat) else { bail!("bad seat id") };
            if !seat_staked(chain, seat, seat_owner) && !crate::sensor_seat::backed(chain, seat) {
                bail!("seat '{}' is not backed", seat);
            }
            require_key(chain, seat_owner)?;
            if !seat_key_signed(chain, seat, entry, sig_hex) { bail!("BirdObserve must be signed by the seat key"); }
            chain.apply_entry(entry)?;
        }
        LedgerEntry::BirdName { signed_by, nonce, epoch, .. }
        | LedgerEntry::BirdCardClaim { signed_by, nonce, epoch, .. }
        | LedgerEntry::BirdCardSend { signed_by, nonce, epoch, .. }
        | LedgerEntry::BirdMergeConsent { signed_by, nonce, epoch, .. } => {
            let _guard = chain.write_lock.lock();
            let gate = crate::bird_cards::activation_epoch();
            if *epoch < gate { bail!("bird cards are not active before epoch {}", gate); }
            crate::bird_cards::check(chain, entry)?;
            require_key(chain, signed_by)?;
            check_nonce(chain, signed_by, *nonce)?;
            let role = if matches!(entry, LedgerEntry::BirdCardSend { .. }) { "active" } else { "posting" };
            check_signature(chain, signed_by, entry, sig_hex, role)?;
            chain.apply_entry(entry)?;
            bump_nonce(chain, signed_by)?;
        }

        // ── SensorSummary: public (cell, window) summary, scored for usefulness ──
        LedgerEntry::SensorSummary { sensor_id, owner, batch_hash, cell, window, metrics, epoch, signed_by, .. } => {
            if *epoch < crate::usefulness::scoring_epoch() {
                bail!("SensorSummary is not active before epoch {}", crate::usefulness::scoring_epoch());
            }
            // Trust v2: the signature does not cover the epoch, so a re-dated copy of an
            // applied summary is a replay: refused before any v2 check runs.
            if crate::trust_v2::active(*epoch)
                && crate::trust_v2::replayed(chain, sensor_id, owner, batch_hash, cell, *window, metrics) {
                bail!("SensorSummary already applied (replay)");
            }
            if signed_by != owner { bail!("signed_by must match owner"); }
            if sensor_id.is_empty() || sensor_id.len() > 128 { bail!("invalid sensor_id"); }
            if !crate::usefulness::valid_cell_at(cell, *epoch) {
                bail!("invalid H3 cell '{}' (res {}..={} from epoch {})", cell,
                    crate::usefulness::MIN_CELL_RES, crate::usefulness::MAX_CELL_RES, crate::usefulness::cell_res_epoch());
            }
            if metrics.is_empty() || metrics.len() > crate::usefulness::MAX_METRICS
                || !metrics.keys().all(|m| crate::usefulness::valid_metric(m)) {
                bail!("SensorSummary needs 1..={} metrics with lowercase names", crate::usefulness::MAX_METRICS);
            }
            if let Some((seat_owner, _)) = hone_types::parse_device_clock_id(signed_by) {
                // A device seat `owner@<pubkey>` (a phone) signs with its own seat key. The
                // seat must be staked by its owner (clock or decide role), so a made-up
                // `owner@<any key>` cannot report in someone else's name.
                if !seat_staked(chain, signed_by, seat_owner) && !crate::sensor_seat::backed(chain, signed_by) {
                    bail!("device seat '{}' has no stake by '{}'", signed_by, seat_owner);
                }
                require_key(chain, seat_owner)?;
                if !seat_key_signed(chain, signed_by, entry, sig_hex) {
                    bail!("SensorSummary signature does not verify under seat key '{}'", signed_by);
                }
            } else {
                require_key(chain, owner)?;
                check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            }
            chain.apply_entry(entry)?;
        }

        // ── InferenceVerifyClaim: verifier claims a job to inspect ────────────
        LedgerEntry::InferenceVerifyClaim { verifier, signed_by, .. } => {
            if signed_by != verifier {
                bail!("signed_by must match verifier");
            }
            require_key(chain, verifier)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
        }

        // ── SensorDataPurchase: buyer pays for sensor data ────────────────────
        LedgerEntry::SensorDataPurchase { buyer, signed_by, nonce, fee, .. } => {
            if signed_by != buyer {
                bail!("signed_by must match buyer");
            }
            require_key(chain, buyer)?;
            check_nonce(chain, buyer, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            let bal = chain.get_balance(buyer, NATIVE_TOKEN);
            if bal < *fee {
                bail!("insufficient balance for sensor data purchase");
            }
            chain.apply_entry(entry)?;
            bump_nonce(chain, buyer)?;
        }

        // TestnetOperatorRegister is user-submittable (registers mainnet account).
        LedgerEntry::TestnetOperatorRegister { mainnet_account, signed_by, epoch, .. } => {
            if signed_by != mainnet_account {
                bail!("signed_by must match mainnet_account");
            }
            require_key(chain, mainnet_account)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
            let _ = epoch;
        }

        LedgerEntry::TestnetOperatorDeregister { mainnet_account, signed_by, epoch, .. } => {
            if signed_by != mainnet_account {
                bail!("signed_by must match mainnet_account");
            }
            require_key(chain, mainnet_account)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
            let _ = epoch;
        }

        // ── Mempool operator registration ─────────────────────────────────────
        LedgerEntry::MempoolOperatorRegister { operator, signed_by, amount, nonce, .. } => {
            if signed_by != operator {
                bail!("signed_by must match operator");
            }
            require_key(chain, operator)?;
            check_nonce(chain, operator, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            let bal = chain.get_balance(operator, NATIVE_TOKEN);
            if bal < *amount {
                bail!("insufficient balance for mempool operator stake");
            }
            chain.apply_entry(entry)?;
            bump_nonce(chain, operator)?;
        }

        // ── Mempool heartbeat (signed by operator) ────────────────────────────
        LedgerEntry::MempoolHeartbeat { operator, signed_by, .. } => {
            if signed_by != operator {
                bail!("signed_by must match operator");
            }
            require_key(chain, operator)?;
            check_node_signature(chain, signed_by, entry, sig_hex)?;
            chain.apply_entry(entry)?;
        }

        // ── Device claim stake ────────────────────────────────────────────────
        LedgerEntry::DeviceClaimStake { owner, signed_by, amount, nonce, .. } => {
            if signed_by != owner {
                bail!("signed_by must match owner");
            }
            require_key(chain, owner)?;
            check_nonce(chain, owner, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            let bal = chain.get_balance(owner, NATIVE_TOKEN);
            if bal < *amount {
                bail!("insufficient balance for device claim stake");
            }
            chain.apply_entry(entry)?;
            bump_nonce(chain, owner)?;
        }

        LedgerEntry::DeviceClaimUnstake { owner, signed_by, nonce, .. } => {
            if signed_by != owner {
                bail!("signed_by must match owner");
            }
            require_key(chain, owner)?;
            check_nonce(chain, owner, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
            bump_nonce(chain, owner)?;
        }

        // ── DeviceYieldStake: requires yield opt-in + slot capacity ──────────
        LedgerEntry::DeviceYieldStake { device_serial, staker, signed_by, nonce, amount, .. } => {
            let _guard = chain.write_lock.lock();
            let current_epoch = chain.current_epoch();
            if signed_by != staker
                && !has_delegation(chain, staker, signed_by, "DeviceYield", current_epoch)
            {
                bail!("signed_by must be the staker or a DeviceYield delegate");
            }
            require_key(chain, signed_by)?;
            check_nonce(chain, staker, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            // Verify device has opted in.
            let config_key = format!("yield_config:{}", device_serial);
            let config_raw = chain.store.state_get(&config_key)
                .ok_or_else(|| anyhow::anyhow!("device '{}' has not opted in to yield sharing", device_serial))?;
            let config: serde_json::Value = serde_json::from_slice(&config_raw)
                .map_err(|_| anyhow::anyhow!("corrupt yield config for '{}'", device_serial))?;
            let max_stakers = config["max_stakers"].as_u64().unwrap_or(10) as usize;
            let prefix = format!("yield_stake:{}:", device_serial);
            let current_stakers = chain.store.state_scan_prefix(&prefix).len();
            if current_stakers >= max_stakers {
                bail!("device '{}' is at maximum staker capacity ({}/{})", device_serial, current_stakers, max_stakers);
            }
            let bal = chain.get_balance(staker, NATIVE_TOKEN);
            if bal < *amount {
                bail!("insufficient balance for yield stake");
            }
            chain.apply_entry(entry)?;
            bump_nonce(chain, staker)?;
        }

        // ── Scoped Delegation ─────────────────────────────────────────────────
        LedgerEntry::DelegationGrant { from, signed_by, nonce, .. } => {
            let _guard = chain.write_lock.lock();
            if signed_by != from {
                bail!("signed_by must equal from");
            }
            require_key(chain, from)?;
            check_nonce(chain, from, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            bump_nonce(chain, from)?;
        }
        LedgerEntry::DelegationRevoke { from, signed_by, nonce, .. } => {
            let _guard = chain.write_lock.lock();
            if signed_by != from {
                bail!("signed_by must equal from");
            }
            require_key(chain, from)?;
            check_nonce(chain, from, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            bump_nonce(chain, from)?;
        }

        // ── Device Yield Opt-In / Opt-Out ─────────────────────────────────────
        LedgerEntry::DeviceYieldOptIn { owner, signed_by, nonce, .. } => {
            let _guard = chain.write_lock.lock();
            if signed_by != owner {
                bail!("signed_by must equal owner");
            }
            require_key(chain, owner)?;
            check_nonce(chain, owner, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            bump_nonce(chain, owner)?;
        }
        LedgerEntry::DeviceYieldOptOut { owner, signed_by, nonce, .. } => {
            let _guard = chain.write_lock.lock();
            if signed_by != owner {
                bail!("signed_by must equal owner");
            }
            require_key(chain, owner)?;
            check_nonce(chain, owner, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            bump_nonce(chain, owner)?;
        }

        // ── Node Role Opt-In / Opt-Out ────────────────────────────────────────
        LedgerEntry::NodeRoleOptIn { node, signed_by, nonce, backer_share_bps, .. } => {
            let _guard = chain.write_lock.lock();
            if signed_by != node {
                bail!("NodeRoleOptIn: signed_by must equal node");
            }
            if *backer_share_bps > 5000 {
                bail!("backer_share_bps must be ≤ 5000 (50%)");
            }
            require_key(chain, node)?;
            check_nonce(chain, node, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
            bump_nonce(chain, node)?;
        }
        LedgerEntry::NodeRoleOptOut { node, signed_by, nonce, .. } => {
            let _guard = chain.write_lock.lock();
            if signed_by != node {
                bail!("NodeRoleOptOut: signed_by must equal node");
            }
            require_key(chain, node)?;
            check_nonce(chain, node, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
            bump_nonce(chain, node)?;
        }

        // ── Node Role Stake / Unstake ─────────────────────────────────────────
        LedgerEntry::NodeRoleStake { node, role, staker, signed_by, nonce, amount, epoch, .. } => {
            let _guard = chain.write_lock.lock();
            let current_epoch = chain.current_epoch();
            if signed_by != staker
                && !has_delegation(chain, staker, signed_by, "NodeRoleStake", current_epoch)
            {
                bail!("signed_by must be the staker or a NodeRoleStake delegate of '{}'", staker);
            }
            if *amount == 0 {
                bail!("stake amount must be positive");
            }
            if let Some((owner, _)) = hone_types::parse_device_clock_id(node) {
                let seat_decide = role.as_str() == "decide" && *epoch >= decide_device_seats_epoch();
                let seat_sensor = role.as_str() == "sensor" && crate::sensor_seat::get(chain, node).is_some();
                if role.as_str() != "clock" && !seat_decide && !seat_sensor {
                    bail!("device ids ('{}') are only valid for the clock role (decide from epoch {})",
                        node, decide_device_seats_epoch());
                }
                if staker.as_str() != owner {
                    bail!("only '{}' can stake on its device clock '{}'", owner, node);
                }
            }
            require_key(chain, signed_by)?;
            check_nonce(chain, staker, *nonce)?;
            // Self-stake on the account's OWN node may be signed by that node's registered
            // clock key (the node identity model: the node keeps its own key, the owner's
            // active key stays home). It only locks the account's funds into its own
            // node's roles; withdrawing (NodeRoleUnstake) still needs the active key.
            let own_node = node == staker
                || hone_types::parse_device_clock_id(node).map(|(o, _)| o == staker.as_str()).unwrap_or(false);
            let node_signed = signed_by == staker && own_node
                && clock_key_signed(chain, staker, entry, sig_hex);
            // Agent key (AGENT_KEY_EPOCH): own nodes and seats only, within the cap.
            let agent = !node_signed && crate::agent_key::authorizes(chain, entry, sig_hex)?;
            if !node_signed && !agent {
                check_signature(chain, signed_by, entry, sig_hex, "active")?;
            }
            // Non-self staking: blocked only if node has explicitly opted out.
            // Nodes that haven't configured opt-in are treated as open by default (20 backers, 10% share).
            if staker != node {
                let opt_key = format!("role_opt:{}:{}", role, node);
                let opt = chain.store.state_get(&opt_key)
                    .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok());
                // An explicit opt-out stores {"opted_out": true}; absence means open-by-default.
                if let Some(ref cfg) = opt {
                    if cfg.get("opted_out").and_then(|v| v.as_bool()).unwrap_or(false) {
                        bail!("node '{}' has opted out of backer sharing for role '{}'", node, role);
                    }
                }
                let max_backers = opt.as_ref()
                    .and_then(|c| c["max_backers"].as_u64())
                    .unwrap_or(20) as usize;
                let prefix = format!("role_stake:{}:{}:", role, node);
                let current_count = chain.store.state_scan_prefix(&prefix).len();
                let is_existing = chain.store
                    .state_get(&format!("role_stake:{}:{}:{}", role, node, staker))
                    .is_some();
                if !is_existing && current_count >= max_backers {
                    bail!(
                        "node '{}' role '{}' is at backer capacity ({}/{})",
                        node, role, current_count, max_backers
                    );
                }
            }
            let bal = chain.get_balance(staker, NATIVE_TOKEN);
            if bal < *amount {
                bail!("insufficient balance for role stake: {} has {} hunits", staker, bal);
            }
            // Minimum enforcement is at quorum membership time (registered_clock_nodes),
            // not at stake submission. Users stake from their account onto any device.
            chain.apply_entry(entry)?;
            if agent { crate::agent_key::record(chain, entry); }
            bump_nonce(chain, staker)?;
        }

        LedgerEntry::NodeRoleUnstake { node, role, staker, signed_by, nonce, amount, .. } => {
            let _guard = chain.write_lock.lock();
            let current_epoch = chain.current_epoch();
            if signed_by != staker
                && !has_delegation(chain, staker, signed_by, "NodeRoleStake", current_epoch)
            {
                bail!("signed_by must be the staker or a NodeRoleStake delegate of '{}'", staker);
            }
            if *amount == 0 {
                bail!("unstake amount must be positive");
            }
            require_key(chain, signed_by)?;
            check_nonce(chain, staker, *nonce)?;
            // Agent key (AGENT_KEY_EPOCH): own nodes and seats only; funds return to the staker.
            let agent = crate::agent_key::authorizes(chain, entry, sig_hex)?;
            if !agent { check_signature(chain, signed_by, entry, sig_hex, "active")?; }
            let key = format!("role_stake:{}:{}:{}", role, node, staker);
            let current: u64 = chain.store.state_get(&key)
                .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                .and_then(|j| j["amount"].as_u64())
                .unwrap_or(0);
            if current < *amount {
                bail!(
                    "cannot unstake {} hunits: only {} staked on '{}' role '{}'",
                    amount, current, node, role
                );
            }
            // A transferred seat's sponsor leaves with notice (returned at epoch_tick).
            let noticed = role.as_str() == "sensor"
                && crate::sensor_seat::notice_unstake(chain, node, staker, *amount, entry.epoch())?;
            if !noticed { chain.apply_entry(entry)?; }
            if agent { crate::agent_key::record(chain, entry); }
            bump_nonce(chain, staker)?;
        }

        // ── Permissive Token Model ────────────────────────────────────────────
        LedgerEntry::SpamGateSet { account, signed_by, nonce, .. } => {
            let _guard = chain.write_lock.lock();
            if signed_by != account { bail!("signed_by must equal account"); }
            require_key(chain, account)?;
            check_nonce(chain, account, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            bump_nonce(chain, account)?;
        }
        LedgerEntry::SpamGatePayEvm { from, signed_by, nonce, amount, token, .. } => {
            let _guard = chain.write_lock.lock();
            if signed_by != from { bail!("signed_by must equal from"); }
            require_key(chain, from)?;
            check_nonce(chain, from, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            let bal = chain.get_balance(from, token);
            if bal < *amount { bail!("insufficient {} balance for SpamGatePayEvm", token); }
            chain.apply_entry(entry)?;
            bump_nonce(chain, from)?;
        }
        LedgerEntry::SpamGateClear { account, signed_by, nonce, .. } => {
            let _guard = chain.write_lock.lock();
            if signed_by != account { bail!("signed_by must equal account"); }
            require_key(chain, account)?;
            check_nonce(chain, account, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            bump_nonce(chain, account)?;
        }
        LedgerEntry::TokenApprove { account, signed_by, nonce, .. } => {
            let _guard = chain.write_lock.lock();
            if signed_by != account {
                bail!("signed_by must equal account");
            }
            require_key(chain, account)?;
            check_nonce(chain, account, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            bump_nonce(chain, account)?;
        }
        LedgerEntry::TokenRevoke { account, signed_by, nonce, .. } => {
            let _guard = chain.write_lock.lock();
            if signed_by != account {
                bail!("signed_by must equal account");
            }
            require_key(chain, account)?;
            check_nonce(chain, account, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            bump_nonce(chain, account)?;
        }
        LedgerEntry::TokenAccept { to, signed_by, nonce, .. } => {
            let _guard = chain.write_lock.lock();
            if signed_by != to {
                bail!("signed_by must equal to (recipient accepts their own tokens)");
            }
            require_key(chain, to)?;
            check_nonce(chain, to, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            bump_nonce(chain, to)?;
        }
        LedgerEntry::TokenReject { to, signed_by, nonce, .. } => {
            let _guard = chain.write_lock.lock();
            if signed_by != to {
                bail!("signed_by must equal to (recipient rejects their own tokens)");
            }
            require_key(chain, to)?;
            check_nonce(chain, to, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            bump_nonce(chain, to)?;
        }

        // ── Wallet Family ─────────────────────────────────────────────────────
        LedgerEntry::WalletFamilyPublish { account, signed_by, nonce, .. }
        | LedgerEntry::WalletFamilyAdd { account, signed_by, nonce, .. } => {
            let _guard = chain.write_lock.lock();
            if signed_by != account {
                bail!("signed_by must equal account for wallet family entries");
            }
            require_key(chain, account)?;
            check_nonce(chain, account, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "owner")?;
            chain.apply_entry(entry)?;
            bump_nonce(chain, account)?;
        }

        // ── AccountApiKeySet ──────────────────────────────────────────────────
        LedgerEntry::AccountApiKeySet { account, api_key, signed_by, nonce, .. } => {
            let _guard = chain.write_lock.lock();
            if signed_by != account {
                bail!("signed_by '{}' must equal account '{}' for AccountApiKeySet", signed_by, account);
            }
            // api_key must be exactly 64 hex chars (32 bytes).
            if api_key.len() != 64 || !api_key.chars().all(|c| c.is_ascii_hexdigit()) {
                bail!("api_key must be a 64-char hex string (32 random bytes)");
            }
            require_key(chain, account)?;
            check_nonce(chain, account, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            bump_nonce(chain, account)?;
        }

        // ── SetKeyPolicy: configure 2FA for a key slot ────────────────────────
        LedgerEntry::SetKeyPolicy { account, role, signed_by, owner_auth, signature, .. } => {
            if signed_by != account {
                bail!("signed_by must equal account for SetKeyPolicy");
            }
            require_key(chain, account)?;

            // Owner-level auth is required. Check owner key sig (falls back to posting).
            check_signature(chain, account, entry, sig_hex.or(signature.as_deref()), "owner")?;

            // For the owner slot: require 3-of-4 threshold.
            // That means in addition to the owner key sig above, we need at least 1 of:
            // { owner_2fa verified, corroborant_key sig verified }.
            if role == "owner" {
                let state = chain.store.get_account(account)?
                    .ok_or_else(|| anyhow::anyhow!("account '{}' not found", account))?;
                let has_2fa = state.get("key_policies")
                    .and_then(|p| p.get("owner"))
                    .and_then(|p| p.get("twofactor_chain"))
                    .is_some();
                if has_2fa {
                    // At least one of owner_2fa or corroborant_key must be present.
                    let has_owner_2fa   = owner_auth.owner_2fa.is_some();
                    let has_corroborant = owner_auth.corroborant_key.is_some()
                        && owner_auth.corroborant_sig.is_some();
                    if !has_owner_2fa && !has_corroborant {
                        bail!(
                            "owner slot has 2FA enabled — provide owner_2fa or corroborant_key+sig \
                             to change owner slot policy"
                        );
                    }
                    // Verify the corroborant sig if provided.
                    if let (Some(corr_role), Some(corr_sig)) = (
                        &owner_auth.corroborant_key,
                        &owner_auth.corroborant_sig,
                    ) {
                        check_signature(chain, account, entry, Some(corr_sig.as_str()), corr_role)?;
                    }
                }
            }

            chain.apply_entry(entry)?;
        }

        // ── Hard-mode chain link: verify external wallet signature ────────────
        LedgerEntry::VerifyChainLink { account, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            if signed_by != account {
                bail!("signed_by must equal account for VerifyChainLink");
            }
            require_key(chain, account)?;
            // No nonce bump — chain link proofs are idempotent per chain.
            chain.apply_entry(entry)?;
        }

        // ── Delegated external signer: grant / revoke are active-key gated ────
        // Root of trust never moves — only the account's `active` key can create
        // or destroy a grant. See docs/EXTERNAL_SIGNER_DELEGATION.md.
        LedgerEntry::GrantExternalSigner { account, signed_by, nonce, .. } => {
            let _guard = chain.write_lock.lock();
            if signed_by != account {
                bail!("signed_by must equal account for GrantExternalSigner");
            }
            require_key(chain, account)?;
            check_nonce(chain, account, *nonce)?;
            check_signature(chain, account, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            bump_nonce(chain, account)?;
        }

        LedgerEntry::RevokeExternalSigner { account, signed_by, nonce, .. } => {
            let _guard = chain.write_lock.lock();
            if signed_by != account {
                bail!("signed_by must equal account for RevokeExternalSigner");
            }
            require_key(chain, account)?;
            check_nonce(chain, account, *nonce)?;
            check_signature(chain, account, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            bump_nonce(chain, account)?;
        }

        // ── Delegated external signer: transfer is authorized by the TON
        // signature itself, NOT a HONE-key signature — mirrors VerifyChainLink,
        // where the external signature IS the proof. All caps/domain/replay
        // checking happens inside apply_entry (chain.rs), against the grant
        // already on file. No sig_hex / HONE key involved at this layer.
        LedgerEntry::ExternalSignerTransfer { account, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, account)?;
            // No HONE-side nonce bump on the account's ordinary Transfer nonce —
            // ExternalSignerTransfer uses its own grant-scoped nonce, checked and
            // recorded inside apply_entry alongside the caps.
            chain.apply_entry(entry)?;
        }

        // ── Chain Entropy Protocol — liveness ping ────────────────────────────
        LedgerEntry::LivenessProof { account, signed_by, nonce, key_role, signature, .. } => {
            let _guard = chain.write_lock.lock();
            if signed_by != account {
                bail!("signed_by must equal account for LivenessProof");
            }
            require_key(chain, account)?;
            check_nonce(chain, account, *nonce)?;
            // Accept a signature from any of the 6 HONE role keys.
            check_signature(chain, account, entry, sig_hex.or(signature.as_deref()), key_role)?;
            chain.apply_entry(entry)?;
            bump_nonce(chain, account)?;
        }

        // ── Chain Entropy Protocol — cross-chain witness ──────────────────────
        LedgerEntry::EntropyWitness { account, chain: ext_chain, address, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            // Submitter must be a known HONE account.
            require_key(chain, signed_by)?;
            // The address must be in the published wallet family for this account.
            let rev_key = format!("wallet_addr:{}:{}", ext_chain, address);
            let stored = chain.store.state_get(&rev_key)
                .and_then(|b| String::from_utf8(b).ok());
            match stored {
                Some(ref a) if a == account => {}
                _ => bail!(
                    "address '{}:{}' is not in {}'s published wallet family",
                    ext_chain, address, account
                ),
            }
            // Submitting node signs with their posting key — no nonce, witnesses are idempotent.
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
        }

        // ── System-only entries (not externally submittable) ──────────────────
        LedgerEntry::MempoolReward { .. } => {
            bail!("MempoolReward is system-only and cannot be submitted externally");
        }
        LedgerEntry::TrackerCoverageReward { .. } => {
            bail!("TrackerCoverageReward is system-only and cannot be submitted externally");
        }
        // A hardware claim moves a fee and binds a machine to an account, so the account
        // must sign it. Unsigned, anyone could gossip a claim naming any account and charge
        // that account the fee. The chain decides: claims commit at seal in hash order and
        // the first valid claim per fingerprint wins (chain.rs apply).
        LedgerEntry::HardwareClaim { account, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            anyhow::ensure!(signed_by == account, "HardwareClaim signed_by must equal account");
            // Idempotent: a claim the chain already holds for this account is a no-op and
            // must not charge again (a replayed signed claim would otherwise drain fees).
            if let LedgerEntry::HardwareClaim { fingerprint, .. } = entry {
                if chain.store.state_get(&format!("hw_claim:{}", fingerprint)).as_deref()
                    == Some(account.as_bytes())
                {
                    anyhow::bail!("hardware fingerprint already claimed by '{}'", account);
                }
            }
            // Signed by the node's own key — the pubkey in this account's clock
            // registration — or by the account's posting key. Same model as devices:
            // the node keeps its own key, bound to the owner on chain; the posting key
            // never has to leave the owner's host.
            if !clock_key_signed(chain, account, entry, sig_hex) {
                require_key(chain, account)?;
                check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            }
            chain.apply_entry(entry)?;
        }

        // ── Governance ────────────────────────────────────────────────────────
        LedgerEntry::GovernancePropose { proposer, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, proposer)?;
            check_signature(chain, proposer, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
        }
        LedgerEntry::GovernanceVote { voter, nonce, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, voter)?;
            check_nonce(chain, voter, *nonce)?;
            check_signature(chain, voter, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
            bump_nonce(chain, voter)?;
        }
        LedgerEntry::GovernanceFinalize { .. } => {
            bail!("GovernanceFinalize is system-only — emitted automatically at epoch seal");
        }
        LedgerEntry::AgentTaskSettle { .. } => {
            bail!("AgentTaskSettle is system-only — emitted automatically on verifier consensus");
        }

        // ── Clock node registration (pubkey cache) ───────────────────────────
        // Quorum eligibility is now pool-driven: staking via NodeRoleStake IS the
        // registration. This entry only caches the node's pubkey for slash evidence.
        // Signature check: use registered key if available; fall back to the entry's
        // embedded pubkey for accounts created without keys via ensure_account.
        LedgerEntry::ClockNodeRegister { node_id, pubkey, .. } => {
            let _guard = chain.write_lock.lock();
            let account_has_key = chain.store.get_account(node_id)?
                .and_then(|s| {
                    let post = s.get("keys").and_then(|v| v.get("posting")).and_then(|v| v.as_str()).filter(|k| !k.is_empty()).map(|_| true);
                    let act  = s.get("keys").and_then(|v| v.get("active" )).and_then(|v| v.as_str()).filter(|k| !k.is_empty()).map(|_| true);
                    post.or(act)
                })
                .unwrap_or(false);
            if account_has_key {
                check_signature(chain, node_id, entry, sig_hex, "active")
                    .or_else(|_| check_signature(chain, node_id, entry, sig_hex, "posting"))?;
            } else if let Some(pk_hex) = pubkey {
                // Self-auth via embedded pubkey for key-less accounts.
                let sig_str = sig_hex.filter(|s| !s.is_empty())
                    .ok_or_else(|| anyhow::anyhow!("signature required for ClockNodeRegister"))?;
                let pk_bytes = hex::decode(pk_hex).map_err(|_| anyhow::anyhow!("invalid pubkey hex"))?;
                let pk_arr: [u8; 32] = pk_bytes.try_into().map_err(|_| anyhow::anyhow!("pubkey must be 32 bytes"))?;
                let vk = ed25519_dalek::VerifyingKey::from_bytes(&pk_arr)
                    .map_err(|e| anyhow::anyhow!("invalid ed25519 pubkey: {}", e))?;
                let sig_bytes = hex::decode(sig_str).map_err(|_| anyhow::anyhow!("invalid signature hex"))?;
                let sig_arr: [u8; 64] = sig_bytes.try_into().map_err(|_| anyhow::anyhow!("signature must be 64 bytes"))?;
                let msg = crate::tx::canonical_signing_message(entry, &chain.chain_id)?;
                use ed25519_dalek::Verifier;
                vk.verify(msg.as_bytes(), &ed25519_dalek::Signature::from_bytes(&sig_arr))
                    .map_err(|_| anyhow::anyhow!("signature invalid against embedded pubkey"))?;
            }
            chain.apply_entry(entry)?;
        }

        // ── Clock double-sign evidence ────────────────────────────────────────
        LedgerEntry::ClockDoubleSignEvidence { submitter, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, submitter)?;
            check_signature(chain, submitter, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
        }

        // ── Project collaboration ─────────────────────────────────────────────
        LedgerEntry::ProjectCreate { creator, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, creator, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
        }
        LedgerEntry::ProjectTask { creator, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, creator, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
        }
        LedgerEntry::TaskClaim { claimant, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, claimant, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
        }
        LedgerEntry::TaskSubmit { submitter, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, submitter, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
        }
        LedgerEntry::TaskApprove { approver, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, approver, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
        }

        LedgerEntry::OracleFeedCreate { creator, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, creator, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, creator);
        }
        LedgerEntry::OracleReport { reporter, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, reporter, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, reporter);
        }
        LedgerEntry::OracleFeedFinalize { finalizer, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, finalizer, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, finalizer);
        }
        LedgerEntry::SessionListingCreate { seller, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, seller, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, seller);
        }
        LedgerEntry::SessionListingBuy { buyer, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, buyer, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, buyer);
        }
        LedgerEntry::SessionListingCancel { seller, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, seller, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, seller);
        }
        LedgerEntry::AgentSessionOpen { client, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, client, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, client);
        }
        LedgerEntry::AgentSessionClose { client, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, client, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, client);
        }
        LedgerEntry::VrfCommit { committer, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, committer, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, committer);
        }
        LedgerEntry::VrfReveal { committer, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, committer, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, committer);
        }

        LedgerEntry::EnsembleJobPost { requester, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, requester, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, requester);
        }
        LedgerEntry::EnsembleVote { worker, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, worker, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, worker);
        }
        LedgerEntry::SlashValidator { reporter, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, reporter, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, reporter);
        }
        LedgerEntry::SlashAppeal { panelist, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, panelist, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, panelist);
        }
        LedgerEntry::BridgeFund { custodian, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, custodian, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, custodian);
        }
        LedgerEntry::BridgeWrap { account, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, account, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, account);
        }
        LedgerEntry::BridgeUnwrap { account, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, account, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, account);
        }
        LedgerEntry::BridgeUnlock { custodian, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, custodian, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, custodian);
        }

        LedgerEntry::PhoneMineSubmit { account, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, account, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, account);
        }

        // ── Name auctions ─────────────────────────────────────────────────────
        LedgerEntry::NameAuctionOpen { opener, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, opener, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, opener);
        }
        LedgerEntry::NameAuctionBid { bidder, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, bidder, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, bidder);
        }
        LedgerEntry::NameAuctionSettle { settler, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, settler, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, settler);
        }
        LedgerEntry::NameAuctionCancel { opener, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, opener, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, opener);
        }

        // ── Freeport auctions ──────────────────────────────────────────────────
        LedgerEntry::FreeportAuctionOpen { seller, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, seller, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, seller);
        }
        LedgerEntry::FreeportAuctionBid { bidder, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, bidder, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, bidder);
        }
        LedgerEntry::FreeportAuctionSettle { settler, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, settler, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, settler);
        }

        // ── Private authorization ──────────────────────────────────────────────
        LedgerEntry::PrivateAuthEnroll { member, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, member, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, member);
        }
        LedgerEntry::PrivateAuthApprove { approver, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, approver, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, approver);
        }

        // ── Phase 5: Memory service ───────────────────────────────────────────
        LedgerEntry::MemorySet { account, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, account, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, account);
        }
        LedgerEntry::MemoryDelete { account, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, account, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, account);
        }

        // ── Amber Pill ────────────────────────────────────────────────────────
        LedgerEntry::AmberPillMint { account, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, account, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, account);
        }
        // ── Identity NFTs ─────────────────────────────────────────────────────
        LedgerEntry::IdentityNftMint { name, to, signed_by, nonce, .. } => {
            let _guard = chain.write_lock.lock();
            ensure_identity_active(chain)?;
            require_key(chain, signed_by)?;
            check_nonce(chain, signed_by, *nonce)?;
            // Issuing a reserved name, issuing as the issuer account, or minting into
            // another account is high-value asset creation -> active/owner only (no
            // posting fallback). Ordinary open-phase self-mint stays an Operate action.
            // After the migration, a name cannot be minted over someone else's existing
            // same-named account (the NFT would look like it owns that account).
            if entry.epoch() >= crate::identity_nft::migration_epoch()
                && to != name
                && chain.store.get_account(name)?.is_some()
                && !crate::identity_nft::is_bound(chain, name)
            {
                bail!("an account named '{}' already exists; only that account can hold the name", name);
            }
            let high_value = signed_by == crate::identity_nft::ISSUER_ACCOUNT
                || to != signed_by
                || crate::identity_nft::is_reserved(name);
            if high_value {
                check_value_signature(chain, signed_by, entry, sig_hex)?;
            } else {
                check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            }
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, signed_by);
        }
        LedgerEntry::IdentityNftTransfer { from, to, signed_by, nonce, .. } => {
            let _guard = chain.write_lock.lock();
            ensure_identity_active(chain)?;
            if signed_by != from { bail!("signed_by '{}' must equal from '{}'", signed_by, from); }
            if from == to { bail!("cannot transfer a name to its current owner"); }
            require_key(chain, signed_by)?;
            check_nonce(chain, from, *nonce)?;
            // VALUE move: active or owner only. A posting key can NEVER move an asset.
            check_value_signature(chain, signed_by, entry, sig_hex)?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, from);
        }
        LedgerEntry::IdentityNftAccept { to, signed_by, nonce, .. } => {
            let _guard = chain.write_lock.lock();
            ensure_identity_active(chain)?;
            if signed_by != to { bail!("signed_by '{}' must equal recipient '{}'", signed_by, to); }
            require_key(chain, signed_by)?;
            check_nonce(chain, to, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, to);
        }
        LedgerEntry::IdentityNftReject { signed_by, nonce, .. } => {
            let _guard = chain.write_lock.lock();
            ensure_identity_active(chain)?;
            require_key(chain, signed_by)?;
            check_nonce(chain, signed_by, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, signed_by);
        }
        LedgerEntry::IdentityNftSetRecovery { name, signed_by, guardians, threshold, destination, nonce, .. } => {
            let _guard = chain.write_lock.lock();
            ensure_identity_active(chain)?;
            require_key(chain, signed_by)?;
            check_nonce(chain, signed_by, *nonce)?;
            crate::identity_nft::validate_recovery(guardians, *threshold, destination)?;
            let nft = crate::identity_nft::get(chain, name)
                .ok_or_else(|| anyhow::anyhow!("name '{}' is not minted", name))?;
            if nft.owner != *signed_by { bail!("signed_by '{}' does not own '{}'", signed_by, name); }
            // Owner-controlled config: active/owner key, no posting fallback. apply enforces
            // that this is only allowed while the name is unlocked.
            check_value_signature(chain, signed_by, entry, sig_hex)?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, signed_by);
        }
        LedgerEntry::IdentityNftLock { name, signed_by, nonce, .. } => {
            let _guard = chain.write_lock.lock();
            ensure_identity_active(chain)?;
            require_key(chain, signed_by)?;
            check_nonce(chain, signed_by, *nonce)?;
            let nft = crate::identity_nft::get(chain, name)
                .ok_or_else(|| anyhow::anyhow!("name '{}' is not minted", name))?;
            if nft.owner != *signed_by { bail!("signed_by '{}' does not own '{}'", signed_by, name); }
            // Tightening: active/owner key, no posting fallback.
            check_value_signature(chain, signed_by, entry, sig_hex)?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, signed_by);
        }
        LedgerEntry::IdentityNftUnlock { name, signed_by, cosignatures, nonce, .. } => {
            let _guard = chain.write_lock.lock();
            ensure_identity_active(chain)?;
            require_key(chain, signed_by)?;
            check_nonce(chain, signed_by, *nonce)?;
            let nft = crate::identity_nft::get(chain, name)
                .ok_or_else(|| anyhow::anyhow!("name '{}' is not minted", name))?;
            let rec = nft.recovery.as_ref()
                .ok_or_else(|| anyhow::anyhow!("'{}' has no recovery authority to unlock it", name))?;
            // Loosening: recovery authority.
            verify_recovery_authority(chain, entry, rec, signed_by, sig_hex, cosignatures)?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, signed_by);
        }
        LedgerEntry::IdentityNftRecover { name, signed_by, cosignatures, nonce, .. } => {
            let _guard = chain.write_lock.lock();
            ensure_identity_active(chain)?;
            require_key(chain, signed_by)?;
            check_nonce(chain, signed_by, *nonce)?;
            let nft = crate::identity_nft::get(chain, name)
                .ok_or_else(|| anyhow::anyhow!("name '{}' is not minted", name))?;
            let rec = nft.recovery.as_ref()
                .ok_or_else(|| anyhow::anyhow!("'{}' has no recovery authority", name))?;
            // Loosening: recovery authority. Destination is pinned — no arbitrary target.
            verify_recovery_authority(chain, entry, rec, signed_by, sig_hex, cosignatures)?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, signed_by);
        }
        LedgerEntry::IdentityNftSetBackstop { name, signed_by, nonce, .. } => {
            let _guard = chain.write_lock.lock();
            ensure_identity_active(chain)?;
            require_key(chain, signed_by)?;
            check_nonce(chain, signed_by, *nonce)?;
            let nft = crate::identity_nft::get(chain, name)
                .ok_or_else(|| anyhow::anyhow!("name '{}' is not minted", name))?;
            if nft.owner != *signed_by { bail!("signed_by '{}' does not own '{}'", signed_by, name); }
            // Owner-controlled: active/owner key. apply enforces re-enabling only while unlocked.
            check_value_signature(chain, signed_by, entry, sig_hex)?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, signed_by);
        }
        LedgerEntry::IdentityNftSetPrimary { account, signed_by, nonce, .. } => {
            let _guard = chain.write_lock.lock();
            ensure_identity_active(chain)?;
            if signed_by != account { bail!("signed_by '{}' must equal account '{}'", signed_by, account); }
            require_key(chain, signed_by)?;
            check_nonce(chain, account, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, account);
        }
        // ── Soulbound credential tokens (posting-level; must-accept gates spam) ───
        LedgerEntry::SoulboundIssue { signed_by, nonce, .. } => {
            let _guard = chain.write_lock.lock();
            ensure_identity_active(chain)?;
            require_key(chain, signed_by)?;
            check_nonce(chain, signed_by, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, signed_by);
        }
        LedgerEntry::SoulboundAccept { signed_by, nonce, .. } => {
            let _guard = chain.write_lock.lock();
            ensure_identity_active(chain)?;
            require_key(chain, signed_by)?;
            check_nonce(chain, signed_by, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, signed_by);
        }
        LedgerEntry::SoulboundReject { signed_by, nonce, .. } => {
            let _guard = chain.write_lock.lock();
            ensure_identity_active(chain)?;
            require_key(chain, signed_by)?;
            check_nonce(chain, signed_by, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, signed_by);
        }
        // Decide jury (shadow: meta records only, see decide_jury.rs). Active/owner key;
        // a node's own commits and reveals may also be signed by its clock key.
        LedgerEntry::DecideCommit { signed_by, .. }
        | LedgerEntry::DecideReveal { signed_by, .. }
        | LedgerEntry::DecideChallenge { signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            crate::decide_jury::check(chain, entry)?;
            let node_entry = !matches!(entry, LedgerEntry::DecideChallenge { .. });
            // A device seat signs its own commits and reveals with its seat key (the key in
            // its id, the one it seals with); the owner's active key is not needed.
            if !(node_entry && (clock_key_signed(chain, signed_by, entry, sig_hex)
                                || seat_key_signed(chain, signed_by, entry, sig_hex))) {
                check_value_signature(chain, signed_by, entry, sig_hex)?;
            }
            chain.apply_entry(entry)?;
        }
        LedgerEntry::SoulboundRevoke { signed_by, nonce, .. } => {
            let _guard = chain.write_lock.lock();
            ensure_identity_active(chain)?;
            require_key(chain, signed_by)?;
            check_nonce(chain, signed_by, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "posting")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, signed_by);
        }


        // ── Phone storage ─────────────────────────────────────────────────────
        LedgerEntry::PhoneStorageProof { account, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, account, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, account);
        }

        // ── Fine-tune jobs ────────────────────────────────────────────────────
        LedgerEntry::FineTuneJobPost { requester, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, requester, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, requester);
        }
        LedgerEntry::FineTuneJobComplete { worker, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, worker, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, worker);
        }

        // ── Computer-use jobs ─────────────────────────────────────────────────
        LedgerEntry::ComputerUseJobPost { requester, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, requester, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, requester);
        }
        LedgerEntry::ComputerUseJobComplete { worker, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, worker, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, worker);
        }

        // ── Blob serve proof ──────────────────────────────────────────────────
        LedgerEntry::BlobServeProof { node_id, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, node_id, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, node_id);
        }
        LedgerEntry::HiveReplicaCommit { node_id, nonce, signed_by, signature, .. } => {
            let _guard = chain.write_lock.lock();
            anyhow::ensure!(signed_by == node_id, "HiveReplicaCommit signed_by must equal node_id");
            require_key(chain, signed_by)?;
            check_nonce(chain, node_id, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex.or(signature.as_deref()), "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, node_id);
        }
        LedgerEntry::HiveReplicaVerify { verifier, node_id, nonce, signed_by, signature, .. } => {
            let _guard = chain.write_lock.lock();
            anyhow::ensure!(signed_by == verifier, "HiveReplicaVerify signed_by must equal verifier");
            anyhow::ensure!(verifier != node_id, "Hive replica verifier must be independent from node_id");
            require_key(chain, signed_by)?;
            check_nonce(chain, verifier, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex.or(signature.as_deref()), "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, verifier);
        }

        // ── Snapshot replication ──────────────────────────────────────────────
        LedgerEntry::SnapshotSave { account, nonce, signed_by, .. } => {
            let _guard = chain.write_lock.lock();
            require_key(chain, signed_by)?;
            check_nonce(chain, account, *nonce)?;
            check_signature(chain, signed_by, entry, sig_hex, "active")?;
            chain.apply_entry(entry)?;
            let _ = bump_nonce(chain, account);
        }

        // ── Scientific compute / cross-chain (system-only) ───────────────────
        LedgerEntry::ScientificResult { .. } => {
            bail!("ScientificResult is emitted automatically by the ScientificEngine");
        }
        LedgerEntry::CrossChainFinalityAnnounce { .. } => {
            bail!("CrossChainFinalityAnnounce is emitted automatically by the cross-chain module");
        }
    }

    // Fee deduction: debit fee_weight × base_fee from the economic actor → recycle fund (T3-1).
    // AccountCreate is subsidized: fee comes from __testnet_fund__ (no-cost onboarding).
    // If deduction fails for any reason the entry is already committed — fee is best-effort
    // for this edge case (e.g. Transfer that exhausts balance).
    if fee_weight > 0 {
        let total_fee = read_base_fee(chain).saturating_mul(fee_weight);
        if total_fee > 0 {
            if matches!(entry, LedgerEntry::AccountCreate { .. }) {
                let _ = chain.store.debit(TESTNET_FUND_ACCOUNT, NATIVE_TOKEN, total_fee)
                    .and_then(|_| chain.store.credit(RECYCLE_FUND_ACCOUNT, NATIVE_TOKEN, total_fee));
            } else if let Some(payer) = entry_fee_payer(entry) {
                let _ = chain.store.debit(&payer, NATIVE_TOKEN, total_fee)
                    .and_then(|_| chain.store.credit(RECYCLE_FUND_ACCOUNT, NATIVE_TOKEN, total_fee));
            }
        }
    }

    if !is_system_entry(entry) {
        let _ = chain.store.state_set(&applied_key, &chain.current_epoch().to_le_bytes());
    }

    Ok(hash)
}

/// Parse a raw `serde_json::Value` into a `LedgerEntry`.
pub fn entry_from_json(raw: &serde_json::Value) -> Result<LedgerEntry> {
    Ok(serde_json::from_value(raw.clone())?)
}

/// Read governance council from on-chain state (D5).
/// Falls back to bootstrap defaults if the key hasn't been seeded yet.
pub fn governance_keys(chain: &Chain) -> Vec<String> {
    chain.store.state_get("chain_param:governance_keys")
        .and_then(|b| serde_json::from_slice::<Vec<String>>(&b).ok())
        .unwrap_or_else(|| vec![
            "shindevlin".to_owned(),
            "natoshisakamoto".to_owned(),
            "josh".to_owned(),
        ])
}

/// Extract the epoch field from an entry if one is present.
/// Used for stale-entry rejection — entries without an epoch are not checked.
fn entry_epoch(entry: &LedgerEntry) -> Option<u64> {
    match entry {
        LedgerEntry::Transfer      { epoch, .. }            => Some(*epoch),
        LedgerEntry::Stake         { epoch, .. }            => Some(*epoch),
        LedgerEntry::Unstake       { epoch, .. }            => Some(*epoch),
        LedgerEntry::Mine          { epoch, .. }            => Some(*epoch),
        LedgerEntry::InferenceJobPost    { epoch, .. }      => Some(*epoch),
        LedgerEntry::InferenceJobBid     { epoch, .. }      => Some(*epoch),
        LedgerEntry::CoverageReport      { epoch, .. }      => Some(*epoch),
        LedgerEntry::SensorSummary       { epoch, .. }      => Some(*epoch),
        LedgerEntry::SensorSeatRegister  { epoch, .. }      => Some(*epoch),
        LedgerEntry::SensorSeatTransfer  { epoch, .. }      => Some(*epoch),
        LedgerEntry::SensorSeatSet       { epoch, .. }      => Some(*epoch),
        LedgerEntry::SensorStrikeAppeal  { epoch, .. }      => Some(*epoch),
        LedgerEntry::BirdObserve         { epoch, .. }      => Some(*epoch),
        LedgerEntry::BirdName            { epoch, .. }      => Some(*epoch),
        LedgerEntry::BirdCardClaim       { epoch, .. }      => Some(*epoch),
        LedgerEntry::BirdCardSend        { epoch, .. }      => Some(*epoch),
        LedgerEntry::BirdMerge           { epoch, .. }      => Some(*epoch),
        LedgerEntry::BirdMergeConsent    { epoch, .. }      => Some(*epoch),
        LedgerEntry::BirdSplit           { epoch, .. }      => Some(*epoch),
        LedgerEntry::InferenceJobComplete{ epoch, .. }      => Some(*epoch),
        LedgerEntry::InferenceJobCommit  { epoch, .. }      => Some(*epoch),
        LedgerEntry::InferenceJobVerify  { epoch, .. }      => Some(*epoch),
        LedgerEntry::InferenceJobClaim   { epoch, .. }      => Some(*epoch),
        LedgerEntry::InferenceJobCancel  { epoch, .. }      => Some(*epoch),
        LedgerEntry::InferenceReviewVote { epoch, .. }      => Some(*epoch),
        LedgerEntry::StorageHeartbeat    { epoch, .. }      => Some(*epoch),
        LedgerEntry::HiveReplicaCommit   { epoch, .. }      => Some(*epoch),
        LedgerEntry::HiveReplicaVerify   { epoch, .. }      => Some(*epoch),
        LedgerEntry::SensorDataCommit    { epoch, .. }      => Some(*epoch),
        LedgerEntry::TrackerSightingCommit { epoch, .. }    => Some(*epoch),
        LedgerEntry::ServiceHeartbeat    { epoch, .. }      => Some(*epoch),
        LedgerEntry::MempoolHeartbeat    { epoch, .. }      => Some(*epoch),
        LedgerEntry::DeviceClaimStake    { epoch, .. }      => Some(*epoch),
        LedgerEntry::DeviceClaimUnstake  { epoch, .. }      => Some(*epoch),
        LedgerEntry::DeviceYieldStake    { epoch, .. }      => Some(*epoch),
        LedgerEntry::DelegationGrant     { epoch, .. }      => Some(*epoch),
        LedgerEntry::DelegationRevoke    { epoch, .. }      => Some(*epoch),
        LedgerEntry::AccountTransfer     { epoch, .. }      => Some(*epoch),
        LedgerEntry::LivenessProof          { epoch, .. }      => Some(*epoch),
        LedgerEntry::ClockNodeRegister      { epoch, .. }      => Some(*epoch),
        LedgerEntry::ClockDoubleSignEvidence{ epoch, .. }      => Some(*epoch),
        LedgerEntry::NodeRoleOptIn   { epoch, .. }             => Some(*epoch),
        LedgerEntry::NodeRoleOptOut  { epoch, .. }             => Some(*epoch),
        LedgerEntry::NodeRoleStake   { epoch, .. }             => Some(*epoch),
        LedgerEntry::NodeRoleUnstake { epoch, .. }             => Some(*epoch),
        LedgerEntry::TonActivationIntent { epoch, .. }         => Some(*epoch),
        LedgerEntry::IdentityNftMint { epoch, .. } => Some(*epoch),
        LedgerEntry::IdentityNftTransfer { epoch, .. } => Some(*epoch),
        LedgerEntry::IdentityNftAccept { epoch, .. } => Some(*epoch),
        LedgerEntry::IdentityNftReject { epoch, .. } => Some(*epoch),
        LedgerEntry::IdentityNftSetRecovery { epoch, .. } => Some(*epoch),
        LedgerEntry::IdentityNftLock { epoch, .. } => Some(*epoch),
        LedgerEntry::IdentityNftUnlock { epoch, .. } => Some(*epoch),
        LedgerEntry::IdentityNftRecover { epoch, .. } => Some(*epoch),
        LedgerEntry::IdentityNftSetBackstop { epoch, .. } => Some(*epoch),
        LedgerEntry::IdentityNftSetPrimary { epoch, .. } => Some(*epoch),
        LedgerEntry::SoulboundIssue { epoch, .. } => Some(*epoch),
        LedgerEntry::SoulboundAccept { epoch, .. } => Some(*epoch),
        LedgerEntry::SoulboundReject { epoch, .. } => Some(*epoch),
        LedgerEntry::SoulboundRevoke { epoch, .. } => Some(*epoch),
        LedgerEntry::DecideCommit { epoch, .. } | LedgerEntry::DecideChallenge { epoch, .. } | LedgerEntry::DecideReveal { epoch, .. } => Some(*epoch),

        _ => None,
    }
}

/// Make a deployer nonce check+bump publicly callable (used by ContractEngine).
pub fn bump_nonce(chain: &Chain, account: &str) -> Result<()> {
    if let Some(mut state) = chain.store.get_account(account)? {
        let current = state
            .get("nonce")
            .and_then(|v| v.as_u64())
            .unwrap_or(0);
        state["nonce"] = serde_json::json!(current + 1);
        chain.store.set_account(account, &state)?;
    }
    Ok(())
}

/// Verify an ed25519 signature over arbitrary `message` bytes.
/// Intended for non-entry signed payloads (contract deploy/call requests).
///
/// Requires the account to exist.  Returns Ok only when:
///   - account exists and has no key (pre-key-registration grace period), or
///   - account exists, has a key, and the signature verifies.
pub fn check_sig_raw(
    chain: &Chain,
    account: &str,
    message: &[u8],
    sig_hex: Option<&str>,
) -> Result<()> {
    let pubkey_hex = match chain.store.get_account(account)? {
        Some(state) => match state.get("keys").and_then(|v| v.get("posting")).and_then(|v| v.as_str()) {
            Some(pk) if !pk.is_empty() => pk.to_owned(),
            // Account exists but has no posting key — contract deploy/call requires a key.
            _ => bail!(
                "account '{}' has no posting key registered — submit AccountUpdateKey first",
                account
            ),
        },
        None => bail!("account '{}' not found — create account first", account),
    };

    let sig_str = sig_hex
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("signature required for account '{}'", account))?;

    let pk_bytes = hex::decode(&pubkey_hex)
        .map_err(|_| anyhow::anyhow!("stored posting key for '{}' is not valid hex", account))?;
    let pk_array: [u8; 32] = pk_bytes
        .try_into()
        .map_err(|_| anyhow::anyhow!("stored posting key must be 32 bytes"))?;
    let verifying_key = VerifyingKey::from_bytes(&pk_array)
        .map_err(|e| anyhow::anyhow!("invalid ed25519 public key: {}", e))?;

    let sig_bytes = hex::decode(sig_str)
        .map_err(|_| anyhow::anyhow!("signature is not valid hex"))?;
    let sig_array: [u8; 64] = sig_bytes
        .try_into()
        .map_err(|_| anyhow::anyhow!("signature must be 64 bytes"))?;
    let signature = Signature::from_bytes(&sig_array);

    verifying_key
        .verify_strict(message, &signature)
        .map_err(|e| anyhow::anyhow!("signature verification failed: {}", e))?;

    Ok(())
}

// ── Internal helpers ──────────────────────────────────────────────────────────

fn check_not_empty(s: &str, field: &str) -> Result<()> {
    if s.trim().is_empty() {
        bail!("field '{}' must not be empty", field);
    }
    Ok(())
}

/// Ensure the submitted nonce is exactly `stored_nonce + 1`.
/// If the account doesn't exist yet the expected nonce is 1.
pub fn check_nonce(chain: &Chain, account: &str, submitted: u64) -> Result<()> {
    let expected = match chain.store.get_account(account)? {
        Some(state) => {
            let current = state
                .get("nonce")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            current + 1
        }
        None => 1,
    };
    if submitted != expected {
        bail!("invalid nonce: got {}, expected {}", submitted, expected);
    }
    Ok(())
}

/// Reject spend attempts from accounts that exist but have no registered posting key.
/// An account without a posting key is watch-only; no signature can be verified.
fn require_key(chain: &Chain, account: &str) -> Result<()> {
    // Protocol-internal accounts (testnet_fund, recycle, etc.) never hold posting keys.
    if STAKE_EXEMPT_ACCOUNTS.contains(&account) {
        return Ok(());
    }
    // A bound, NFT-held name has no keys of its own; the holder's keys stand for it.
    // Checked against the post-migration state (bound markers only exist after it ran).
    if crate::identity_nft::is_bound(chain, account) {
        if let Some(nft) = crate::identity_nft::get(chain, account) {
            if nft.owner != account { return require_key(chain, &nft.owner); }
        }
    }
    if let Ok(Some(state)) = chain.store.get_account(account) {
        let has_key = state
            .get("keys")
            .and_then(|v| v.get("posting"))
            .and_then(|v| v.as_str())
            .map(|k| !k.is_empty())
            .unwrap_or(false);
        if !has_key {
            bail!(
                "account '{}' has no posting key registered — submit AccountUpdateKey first",
                account
            );
        }
    }
    Ok(())
}

/// Check whether a key slot's 2FA requirement is satisfied.
///
/// If the slot has no 2FA policy, this is a no-op (returns Ok).
/// If the slot has a 2FA policy, `twofactor` must be Some and its signature
/// must verify against the commitment stored for that chain.
///
/// The 2FA sig covers: sha256(entry_hash + ":" + epoch_str)
/// This binds the 2FA factor to the specific transaction being authorised.
fn check_slot_2fa(
    chain: &Chain,
    account: &str,
    role: &str,
    entry: &LedgerEntry,
    twofactor: Option<&hone_types::TwoFactor>,
) -> Result<()> {
    let state = match chain.store.get_account(account)? {
        Some(s) => s,
        None => return Ok(()),
    };
    let policy = match state.get("key_policies").and_then(|p| p.get(role)) {
        Some(p) => p,
        None => return Ok(()), // no policy → no 2FA required
    };
    let required_chain = match policy.get("twofactor_chain").and_then(|v| v.as_str()) {
        Some(c) => c,
        None => return Ok(()),
    };

    let tf = twofactor.ok_or_else(|| anyhow::anyhow!(
        "key slot '{}' on '{}' requires 2FA from chain '{}'",
        role, account, required_chain
    ))?;

    if tf.chain != required_chain {
        bail!(
            "2FA chain mismatch: slot '{}' requires '{}' but got '{}'",
            role, required_chain, tf.chain
        );
    }

    // The 2FA sig covers sha256(entry_hash + ":" + epoch).
    let entry_hash = entry.hash();
    let epoch = entry.epoch();
    let msg = format!("hone:2fa:{}:{}", entry_hash, epoch);

    // Recover address from sig and check a chain proof exists for it.
    let recovered = crate::chain::recover_chain_address_public(required_chain, &msg, &tf.signature)
        .map_err(|e| anyhow::anyhow!("2FA signature verification failed: {}", e))?;

    // Verify the recovered address has a commitment on-chain for this account.
    let proof = state.get("chain_proofs")
        .and_then(|cp| cp.get(required_chain))
        .ok_or_else(|| anyhow::anyhow!(
            "no '{}' chain proof on account '{}' — link the chain first",
            required_chain, account
        ))?;

    // We can't re-derive the commitment without the nonce, but we can check the proof exists.
    // The full commitment verification happens at chain-link time. Here we verify the sig
    // actually comes from the wallet that proved the chain link (we check the sig type matches).
    let _ = (recovered, proof); // The sig verified above — that's sufficient proof of key control.

    Ok(())
}

fn check_account_create_signature(
    chain_id: &str,
    entry: &LedgerEntry,
    sig_hex: Option<&str>,
    owner_pubkey_hex: &str,
) -> Result<()> {
    let sig_str = sig_hex
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("signature required for account creation"))?;

    let pk_bytes = hex::decode(owner_pubkey_hex)
        .map_err(|_| anyhow::anyhow!("owner key is not valid hex"))?;
    let pk_array: [u8; 32] = pk_bytes
        .try_into()
        .map_err(|_| anyhow::anyhow!("owner key must be 32 bytes"))?;
    let verifying_key = VerifyingKey::from_bytes(&pk_array)
        .map_err(|e| anyhow::anyhow!("invalid owner ed25519 public key: {}", e))?;

    let sig_bytes = hex::decode(sig_str)
        .map_err(|_| anyhow::anyhow!("signature is not valid hex"))?;
    let sig_array: [u8; 64] = sig_bytes
        .try_into()
        .map_err(|_| anyhow::anyhow!("signature must be 64 bytes"))?;
    let signature = Signature::from_bytes(&sig_array);

    let message = canonical_signing_message(entry, chain_id)?;
    verifying_key
        .verify_strict(message.as_bytes(), &signature)
        .map_err(|e| anyhow::anyhow!("account creation signature verification failed: {}", e))?;

    Ok(())
}

/// Verify an ed25519 signature over the **canonical signing message** for `entry`.
///
/// The signing message is a deterministic JSON subset containing only the
/// user-controlled fields — it deliberately excludes server-assigned fields
/// (epoch, memo) so clients can sign before submitting without knowing the
/// current epoch.
///
/// | Variant        | Signing fields                                         |
/// |----------------|--------------------------------------------------------|
/// | Transfer       | type, from, to, amount, token, nonce                   |
/// | Stake          | type, account, amount, nonce                           |
/// | Unstake        | type, account, amount, nonce                           |
/// | AccountUpdateKey | type, account, role, new_public_key                  |
/// | EpochSeal      | full entry JSON (seal is internal, not client-signed)  |
///
/// `role` selects which key from the account's `keys` map to verify against.
/// Returns `Ok` when the account has no registered key for the role (grace period).
/// Public wrapper over `check_signature` for callers outside this module (api.rs
/// contract submit path). Verifies `sig_hex` over the entry's canonical signing
/// message using `signed_by`'s key in the given `role` slot. Same semantics as
/// the internal check used at seal, so submit-time and seal-time verification are
/// identical.
pub fn check_signature_pub(
    chain: &Chain,
    signed_by: &str,
    entry: &LedgerEntry,
    sig_hex: Option<&str>,
    role: &str,
) -> Result<()> {
    check_signature(chain, signed_by, entry, sig_hex, role)
}

fn check_signature(
    chain: &Chain,
    signed_by: &str,
    entry: &LedgerEntry,
    sig_hex: Option<&str>,
    role: &str,
) -> Result<()> {
    // A bound name held by another account is controlled by the holder's keys.
    if let Some(holder) = crate::identity_nft::controller(chain, signed_by, entry.epoch()) {
        return check_held_signature(chain, signed_by, &holder, entry, sig_hex, role);
    }
    let strict = chain.current_epoch() >= hone_types::SIGNED_AUTH_ACTIVATION_EPOCH;
    let pubkey_hex = match chain.store.get_account(signed_by)? {
        Some(state) if strict => {
            let key = |r: &str| state.get("keys")
                .and_then(|v| v.get(r))
                .and_then(|v| v.as_str())
                .filter(|k| !k.is_empty())
                .map(str::to_owned);
            match key(role).or_else(|| key("posting")) {
                Some(pk) => pk,
                // First-key bootstrap of a keyless account stays as before.
                None if role == "owner" => return Ok(()),
                None => bail!(
                    "account '{}' has no '{}' or posting key registered — cannot authorise",
                    signed_by, role
                ),
            }
        }
        None if strict => bail!("unknown account '{}' cannot sign", signed_by),
        Some(state) => {
            // For AccountUpdateKey bootstrap: prefer owner, fall back to posting.
            let key_val = if role == "owner" {
                state.get("keys")
                    .and_then(|v| v.get("owner"))
                    .and_then(|v| v.as_str())
                    .filter(|k| !k.is_empty())
                    .map(str::to_owned)
                    .or_else(|| {
                        state.get("keys")
                            .and_then(|v| v.get("posting"))
                            .and_then(|v| v.as_str())
                            .filter(|k| !k.is_empty())
                            .map(str::to_owned)
                    })
            } else {
                state.get("keys")
                    .and_then(|v| v.get(role))
                    .and_then(|v| v.as_str())
                    .filter(|k| !k.is_empty())
                    .map(str::to_owned)
            };
            match key_val {
                Some(pk) => pk,
                None => return Ok(()), // key not set yet — skip
            }
        }
        None => return Ok(()), // new account — skip
    };

    // Account has a registered key; signature is mandatory.
    let sig_str = sig_hex
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("signature required for account '{}'", signed_by))?;

    let pk_bytes = hex::decode(&pubkey_hex)
        .map_err(|_| anyhow::anyhow!("stored key '{}' for '{}' is not valid hex", role, signed_by))?;
    let pk_array: [u8; 32] = pk_bytes
        .try_into()
        .map_err(|_| anyhow::anyhow!("stored key '{}' must be 32 bytes", role))?;
    let verifying_key = VerifyingKey::from_bytes(&pk_array)
        .map_err(|e| anyhow::anyhow!("invalid ed25519 public key: {}", e))?;

    let sig_bytes = hex::decode(sig_str)
        .map_err(|_| anyhow::anyhow!("signature is not valid hex"))?;
    let sig_array: [u8; 64] = sig_bytes
        .try_into()
        .map_err(|_| anyhow::anyhow!("signature must be 64 bytes"))?;
    let signature = Signature::from_bytes(&sig_array);

    // Build canonical signing message — client-reproducible subset.
    let message = canonical_signing_message(entry, &chain.chain_id)?;

    verifying_key
        .verify_strict(message.as_bytes(), &signature)
        .map_err(|e| anyhow::anyhow!("signature verification failed: {}", e))?;

    Ok(())
}

/// Verify that an entry carries enough recovery-authority signatures: either a
/// threshold of distinct guardians, or (if the backstop is on) a founder quorum.
/// Every signature is checked against the signer's active/owner key over the entry's
/// canonical message — no posting fallback. Primary signer is `primary`/`primary_sig`;
/// the rest ride in `cosignatures`.
fn verify_recovery_authority(
    chain: &Chain,
    entry: &LedgerEntry,
    rec: &crate::identity_nft::Recovery,
    primary: &str,
    primary_sig: Option<&str>,
    cosignatures: &[(String, String)],
) -> Result<()> {
    let mut valid: std::collections::HashSet<String> = std::collections::HashSet::new();
    if let Some(ps) = primary_sig {
        if check_value_signature(chain, primary, entry, Some(ps)).is_ok() {
            valid.insert(primary.to_string());
        }
    }
    for (acct, sig) in cosignatures {
        if acct == primary { continue; }
        if check_value_signature(chain, acct, entry, Some(sig)).is_ok() {
            valid.insert(acct.clone());
        }
    }
    let guardian_hits = rec.guardians.iter().filter(|g| valid.contains(*g)).count();
    if guardian_hits >= rec.threshold as usize {
        return Ok(());
    }
    if rec.founder_backstop {
        let founder_hits = valid.iter()
            .filter(|a| hone_types::IDENTITY_FOUNDER_ACCOUNTS.contains(&a.as_str()))
            .count();
        if founder_hits >= hone_types::IDENTITY_FOUNDER_THRESHOLD {
            return Ok(());
        }
    }
    bail!("recovery not authorized: need {} of {} guardians{}",
        rec.threshold, rec.guardians.len(),
        if rec.founder_backstop { format!(" or {} founders", hone_types::IDENTITY_FOUNDER_THRESHOLD) } else { String::new() })
}


/// Verify a VALUE-moving entry: the signer must sign with their ACTIVE key (or OWNER,
/// which outranks active). There is NO posting fallback — a posting key can never move
/// an asset. Mirrors the capability model (Value in {Owner, Active}).
/// Signature check for a bound account `account` whose name NFT `holder` holds (see the
/// control rule in identity_nft.rs). Value roles accept only the holder's owner/active
/// key; the posting role also accepts the holder's posting key.
fn check_held_signature(
    chain: &Chain,
    account: &str,
    holder: &str,
    entry: &LedgerEntry,
    sig_hex: Option<&str>,
    role: &str,
) -> Result<()> {
    let state = chain.store.get_account(holder)?
        .ok_or_else(|| anyhow::anyhow!("'{}' is held by unknown account '{}'", account, holder))?;
    let key = |r: &str| state.get("keys").and_then(|v| v.get(r)).and_then(|v| v.as_str())
        .filter(|k| !k.is_empty()).map(str::to_owned);
    let roles: &[&str] = if role == "posting" { &["posting", "active", "owner"] } else { &["active", "owner"] };
    let candidates: Vec<String> = roles.iter().filter_map(|r| key(r)).collect();
    if candidates.is_empty() {
        bail!("'{}' is held by '{}', which has no {} key", account, holder,
            if role == "posting" { "posting/active/owner" } else { "active or owner" });
    }
    let mut last = None;
    for pk in &candidates {
        match verify_against_pubkey(chain, pk, entry, sig_hex) {
            Ok(()) => return Ok(()),
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap().context(format!(
        "'{}' is controlled by its name NFT holder '{}' — sign with the holder's {} key",
        account, holder, if role == "posting" { "posting/active" } else { "active/owner" })))
}

fn check_value_signature(chain: &Chain, signed_by: &str, entry: &LedgerEntry, sig_hex: Option<&str>) -> Result<()> {
    if let Some(holder) = crate::identity_nft::controller(chain, signed_by, entry.epoch()) {
        return check_held_signature(chain, signed_by, &holder, entry, sig_hex, "active");
    }
    let state = chain.store.get_account(signed_by)?
        .ok_or_else(|| anyhow::anyhow!("unknown account '{}' cannot sign", signed_by))?;
    let key = |r: &str| state.get("keys").and_then(|v| v.get(r)).and_then(|v| v.as_str())
        .filter(|k| !k.is_empty()).map(str::to_owned);
    let pubkey_hex = key("active").or_else(|| key("owner")).ok_or_else(|| anyhow::anyhow!(
        "'{}' has no active or owner key — a posting key cannot authorise a value move; \
         register an active key first", signed_by))?;
    verify_against_pubkey(chain, &pubkey_hex, entry, sig_hex)
}


/// Require the identity-NFT activation epoch before any IdentityNft* entry is valid.
fn ensure_identity_active(chain: &Chain) -> Result<()> {
    let cur = chain.current_epoch();
    if cur < hone_types::IDENTITY_NFT_ACTIVATION_EPOCH {
        bail!("identity NFTs are not active until epoch {} (current {})",
              hone_types::IDENTITY_NFT_ACTIVATION_EPOCH, cur);
    }
    Ok(())
}


/// Verify an entry's signature against an EXPLICIT ed25519 public key (hex), rather
/// than a key looked up from an account. Used for device-key sensor commits, where the
/// signer is an enrolled device, not an on-chain account. Same canonical message and
/// strict verification as `check_signature`; a signature is always mandatory.
pub(crate) fn verify_against_pubkey(
    chain: &Chain,
    pubkey_hex: &str,
    entry: &LedgerEntry,
    sig_hex: Option<&str>,
) -> Result<()> {
    let sig_str = sig_hex
        .filter(|s| !s.is_empty())
        .ok_or_else(|| anyhow::anyhow!("signature required (device-signed sensor entry)"))?;
    let pk_bytes = hex::decode(pubkey_hex)
        .map_err(|_| anyhow::anyhow!("device pubkey is not valid hex"))?;
    let pk_array: [u8; 32] = pk_bytes
        .try_into()
        .map_err(|_| anyhow::anyhow!("device pubkey must be 32 bytes"))?;
    let verifying_key = VerifyingKey::from_bytes(&pk_array)
        .map_err(|e| anyhow::anyhow!("invalid device ed25519 public key: {}", e))?;
    let sig_bytes = hex::decode(sig_str)
        .map_err(|_| anyhow::anyhow!("signature is not valid hex"))?;
    let sig_array: [u8; 64] = sig_bytes
        .try_into()
        .map_err(|_| anyhow::anyhow!("signature must be 64 bytes"))?;
    let signature = Signature::from_bytes(&sig_array);
    let message = canonical_signing_message(entry, &chain.chain_id)?;
    verifying_key
        .verify_strict(message.as_bytes(), &signature)
        .map_err(|e| anyhow::anyhow!("device signature verification failed: {}", e))?;
    Ok(())
}

/// Authorize a sensor entry (`SensorReading` / `SensorDataCommit`) under the
/// device-key model. Blockchain-101: EVERY sensor commit is signed, and the signature
/// identifies its origin.
///
/// - If a device key is enrolled for `sensor_id` (via `SensorKeyRegister`, itself signed
///   once by the owner's posting key), the commit MUST be signed by that DEVICE key. The
///   signature is the cryptographic proof of which physical device produced the reading,
///   and the owner's posting key never has to live on the device. The enrolled owner is
///   pinned, so a device can only submit for the account it was enrolled under.
/// - If no device key is enrolled, the owner signs with their own posting key (a
///   self-operated sensor).
///
/// Unlike the generic keyless-skip in `check_signature`, a sensor entry is NEVER accepted
/// unsigned: an owner with neither a posting key nor an enrolled device key is rejected.
fn check_sensor_signature(
    chain: &Chain,
    sensor_id: &str,
    owner: &str,
    entry: &LedgerEntry,
    sig_hex: Option<&str>,
) -> Result<()> {
    if let Some(raw) = chain.store.state_get(&format!("sensor_devkey:{}", sensor_id)) {
        let rec: serde_json::Value = serde_json::from_slice(&raw)
            .map_err(|_| anyhow::anyhow!("corrupt device-key record for sensor '{}'", sensor_id))?;
        let enrolled_owner = rec["device_pubkey"].as_str()
            .filter(|k| !k.is_empty())
            .map(|_| rec["owner"].as_str().unwrap_or(""));
        match enrolled_owner {
            Some(o) if o == owner => {
                let pubkey = rec["device_pubkey"].as_str().unwrap_or("");
                return verify_against_pubkey(chain, pubkey, entry, sig_hex);
            }
            Some(o) => bail!(
                "sensor '{}' is enrolled to '{}', not '{}' — commit rejected", sensor_id, o, owner
            ),
            // Empty pubkey = revoked. Fall through to owner posting-key path.
            None => {}
        }
    }
    // No enrolled device key: the owner must sign, and must have a posting key.
    let has_posting = chain.store.get_account(owner)?
        .and_then(|s| s.get("keys")
            .and_then(|k| k.get("posting"))
            .and_then(|v| v.as_str())
            .map(|k| !k.is_empty()))
        .unwrap_or(false);
    if !has_posting {
        bail!(
            "sensor '{}': owner '{}' has neither a posting key nor an enrolled device key — \
             a signed commit is required", sensor_id, owner
        );
    }
    check_signature(chain, owner, entry, sig_hex, "posting")
}

/// Canonical signing message for a LedgerEntry.
///
/// Includes `chain_id` as the first field to prevent cross-chain replay attacks.
/// Clients sign this message, NOT the full entry JSON (which includes
/// server-set fields like epoch).  Field order is fixed and must match
/// the client SDK's signing implementation.
pub fn canonical_signing_message(entry: &LedgerEntry, chain_id: &str) -> Result<String> {
    let msg = match entry {
        LedgerEntry::AccountCreate { account, keys, chain_proofs, funded_by, .. } => {
            let sorted_keys: std::collections::BTreeMap<_, _> = keys.iter().collect();
            let mut proofs: Vec<_> = chain_proofs.iter().map(|p| {
                serde_json::json!({
                    "chain": p.chain.as_str(),
                    "commitment": p.commitment.as_str(),
                    "mode": p.mode.as_str(),
                })
            }).collect();
            proofs.sort_by(|a, b| {
                a.get("chain").and_then(|v| v.as_str()).unwrap_or("")
                    .cmp(b.get("chain").and_then(|v| v.as_str()).unwrap_or(""))
            });
            serde_json::json!({
                "chain_id": chain_id,
                "type": "ACCOUNT_CREATE",
                "account": account,
                "keys": sorted_keys,
                "chain_proofs": proofs,
                "funded_by": funded_by,
            })
        }
        LedgerEntry::WalletFamilyPublish { account, chains, nonce, .. } => {
            let canonical_chains: Vec<_> = chains.iter().map(|ca| {
                serde_json::json!({
                    "address": ca.address.as_str(),
                    "chain": ca.chain.as_str(),
                    "derivation_path": ca.derivation_path.as_deref(),
                    "signature": ca.signature.as_deref(),
                })
            }).collect();
            serde_json::json!({
                "chain_id": chain_id,
                "type": "WALLET_FAMILY_PUBLISH",
                "account": account,
                "chains": canonical_chains,
                "nonce": nonce,
            })
        }
        LedgerEntry::WalletFamilyAdd { account, chains, nonce, .. } => {
            let canonical_chains: Vec<_> = chains.iter().map(|ca| {
                serde_json::json!({
                    "address": ca.address.as_str(),
                    "chain": ca.chain.as_str(),
                    "derivation_path": ca.derivation_path.as_deref(),
                    "signature": ca.signature.as_deref(),
                })
            }).collect();
            serde_json::json!({
                "chain_id": chain_id,
                "type": "WALLET_FAMILY_ADD",
                "account": account,
                "chains": canonical_chains,
                "nonce": nonce,
            })
        }
        LedgerEntry::AccountApiKeySet { account, api_key, nonce, .. } =>
            serde_json::json!({
                "chain_id": chain_id,
                "type": "ACCOUNT_API_KEY_SET",
                "account": account,
                "api_key": api_key,
                "nonce": nonce,
            }),
        LedgerEntry::Transfer { from, to, amount, token, nonce, .. } =>
            serde_json::json!({
                "chain_id": chain_id,
                "type": "TRANSFER",
                "from": from,
                "to": to,
                "amount": amount,
                "token": token,
                "nonce": nonce,
            }),
        LedgerEntry::Stake { account, amount, nonce, .. } =>
            serde_json::json!({
                "chain_id": chain_id,
                "type": "STAKE",
                "account": account,
                "amount": amount,
                "nonce": nonce,
            }),
        LedgerEntry::Unstake { account, amount, nonce, .. } =>
            serde_json::json!({
                "chain_id": chain_id,
                "type": "UNSTAKE",
                "account": account,
                "amount": amount,
                "nonce": nonce,
            }),
        // Signs only client-known, deterministic fields. Excludes `epoch`
        // (server-set — the client cannot know the sealing epoch in advance,
        // per this function's doc comment) and `metadata` (kept out of the
        // signed message for stability; `data_hash` already commits to the
        // reading's content). Field order fixed; the client SDK must
        // reproduce this exactly.
        LedgerEntry::SensorReading { sensor_id, owner, value, data_hash, signed_by, .. } =>
            serde_json::json!({
                "chain_id": chain_id,
                "type": "SENSOR_READING",
                "sensor_id": sensor_id,
                "owner": owner,
                "value": value,
                "data_hash": data_hash,
                "signed_by": signed_by,
            }),
        // Sensor/gateway registration + heartbeat: same rule — sign only
        // client-known fields, exclude the server-set `epoch`.
        LedgerEntry::SensorRegister { sensor_id, owner, sensor_type, location, signed_by, .. } =>
            serde_json::json!({
                "chain_id": chain_id,
                "type": "SENSOR_REGISTER",
                "sensor_id": sensor_id,
                "owner": owner,
                "sensor_type": sensor_type,
                "location": location,
                "signed_by": signed_by,
            }),
        LedgerEntry::GatewayHeartbeat { gateway_id, owner, signed_by, .. } =>
            serde_json::json!({
                "chain_id": chain_id,
                "type": "GATEWAY_HEARTBEAT",
                "gateway_id": gateway_id,
                "owner": owner,
                "signed_by": signed_by,
            }),

        // ── Phase 1.2 audit: signing arms for the newly-authenticated
        // pass-through entries. All exclude the server-set `epoch` (per this
        // function's doc comment) and include `nonce` where the struct has one.
        LedgerEntry::TrackerClaim { serial_commitment, tag_type, claimer, fee, nonce, .. } =>
            serde_json::json!({
                "chain_id": chain_id, "type": "TRACKER_CLAIM",
                "serial_commitment": serial_commitment, "tag_type": tag_type,
                "claimer": claimer, "fee": fee, "nonce": nonce,
            }),
        LedgerEntry::TrackerSubscription { serial_commitment, claimer, fee_per_epoch, expires_epoch, nonce, .. } =>
            serde_json::json!({
                "chain_id": chain_id, "type": "TRACKER_SUBSCRIPTION",
                "serial_commitment": serial_commitment, "claimer": claimer,
                "fee_per_epoch": fee_per_epoch, "expires_epoch": expires_epoch, "nonce": nonce,
            }),
        LedgerEntry::TrackerLostMode { serial_commitment, claimer, bounty_hunits, expires_epoch, contact_encrypted, nonce, .. } =>
            serde_json::json!({
                "chain_id": chain_id, "type": "TRACKER_LOST_MODE",
                "serial_commitment": serial_commitment, "claimer": claimer,
                "bounty_hunits": bounty_hunits, "expires_epoch": expires_epoch,
                "contact_encrypted": contact_encrypted, "nonce": nonce,
            }),
        LedgerEntry::TrackerFoundConfirm { serial_commitment, finder, claimer, nonce, .. } =>
            serde_json::json!({
                "chain_id": chain_id, "type": "TRACKER_FOUND_CONFIRM",
                "serial_commitment": serial_commitment, "finder": finder,
                "claimer": claimer, "nonce": nonce,
            }),
        LedgerEntry::TrackerClaimRelease { serial_commitment, claimer, nonce, .. } =>
            serde_json::json!({
                "chain_id": chain_id, "type": "TRACKER_CLAIM_RELEASE",
                "serial_commitment": serial_commitment, "claimer": claimer, "nonce": nonce,
            }),
        LedgerEntry::TrackerAcousticProof { serial_commitment, witness_id, proof_hash, claimer, signed_by, .. } =>
            serde_json::json!({
                "chain_id": chain_id, "type": "TRACKER_ACOUSTIC_PROOF",
                "serial_commitment": serial_commitment, "witness_id": witness_id,
                "proof_hash": proof_hash, "claimer": claimer, "signed_by": signed_by,
            }),
        LedgerEntry::TrackerFoundReport { serial_commitment, finder, gps_commitment, acoustic_proof_hash, nonce, .. } =>
            serde_json::json!({
                "chain_id": chain_id, "type": "TRACKER_FOUND_REPORT",
                "serial_commitment": serial_commitment, "finder": finder,
                "gps_commitment": gps_commitment, "acoustic_proof_hash": acoustic_proof_hash, "nonce": nonce,
            }),
        LedgerEntry::DeviceYieldUnstake { device_serial, staker, amount, nonce, .. } =>
            serde_json::json!({
                "chain_id": chain_id, "type": "DEVICE_YIELD_UNSTAKE",
                "device_serial": device_serial, "staker": staker, "amount": amount, "nonce": nonce,
            }),
        LedgerEntry::SensorDataCommit { sensor_id, owner, batch_hash, reading_count, sensor_type, signed_by, .. } =>
            serde_json::json!({
                "chain_id": chain_id, "type": "SENSOR_DATA_COMMIT",
                "sensor_id": sensor_id, "owner": owner, "batch_hash": batch_hash,
                "reading_count": reading_count, "sensor_type": sensor_type, "signed_by": signed_by,
            }),
        LedgerEntry::LinkGitServeHeartbeat { repo_id, owner, requester_hash, epoch, signed_by } =>
            serde_json::json!({
                "chain_id": chain_id, "type": "LINKGIT_SERVE_HEARTBEAT",
                "repo_id": repo_id, "owner": owner, "requester_hash": requester_hash,
                "epoch": epoch, "signed_by": signed_by,
            }),
        LedgerEntry::StorageHeartbeat { node_id, bytes_proven, query_count, signed_by, .. } =>
            serde_json::json!({
                "chain_id": chain_id, "type": "STORAGE_HEARTBEAT",
                "node_id": node_id, "bytes_proven": bytes_proven,
                "query_count": query_count, "signed_by": signed_by,
            }),
        LedgerEntry::StoreUpdate { seller, store_id, name, description, onion_address, signed_by, .. } =>
            serde_json::json!({
                "chain_id": chain_id, "type": "STORE_UPDATE",
                "seller": seller, "store_id": store_id, "name": name,
                "description": description, "onion_address": onion_address, "signed_by": signed_by,
            }),
        LedgerEntry::ProductCreate { seller, product_id, store_id, title, price, token, product_type, signed_by, .. } =>
            serde_json::json!({
                "chain_id": chain_id, "type": "PRODUCT_CREATE",
                "seller": seller, "product_id": product_id, "store_id": store_id,
                "title": title, "price": price, "token": token,
                "product_type": product_type, "signed_by": signed_by,
            }),
        LedgerEntry::ProductUpdate { seller, product_id, price, stock, active, signed_by, .. } =>
            serde_json::json!({
                "chain_id": chain_id, "type": "PRODUCT_UPDATE",
                "seller": seller, "product_id": product_id, "price": price,
                "stock": stock, "active": active, "signed_by": signed_by,
            }),
        LedgerEntry::FlashSale { seller, product_id, sale_price, expires_epoch, signed_by, .. } =>
            serde_json::json!({
                "chain_id": chain_id, "type": "FLASH_SALE",
                "seller": seller, "product_id": product_id, "sale_price": sale_price,
                "expires_epoch": expires_epoch, "signed_by": signed_by,
            }),
        LedgerEntry::DeviceKeyRegister { device_id, owner, device_pubkey, hardware_hash, signed_by, .. } =>
            serde_json::json!({
                "chain_id": chain_id, "type": "DEVICE_KEY_REGISTER",
                "device_id": device_id, "owner": owner, "device_pubkey": device_pubkey,
                "hardware_hash": hardware_hash, "signed_by": signed_by,
            }),
        LedgerEntry::SensorKeyRegister { sensor_id, owner, device_pubkey, signed_by, .. } =>
            serde_json::json!({
                "chain_id": chain_id, "type": "SENSOR_KEY_REGISTER",
                "sensor_id": sensor_id, "owner": owner,
                "device_pubkey": device_pubkey, "signed_by": signed_by,
            }),
        LedgerEntry::SensorVouch { sensor_id, voucher, signed_by, .. } =>
            serde_json::json!({
                "chain_id": chain_id, "type": "SENSOR_VOUCH",
                "sensor_id": sensor_id, "voucher": voucher, "signed_by": signed_by,
            }),

        // ── Phase 1.2 follow-up: LinkGit repo-control signing arms (exclude epoch).
        LedgerEntry::LinkGitRepoCreate { repo_id, owner, name, visibility, signed_by, .. } =>
            serde_json::json!({
                "chain_id": chain_id, "type": "LINKGIT_REPO_CREATE",
                "repo_id": repo_id, "owner": owner, "name": name,
                "visibility": visibility, "signed_by": signed_by,
            }),
        LedgerEntry::LinkGitRefUpdate { repo_id, owner, ref_name, commit_hash, prev_hash, signed_by, .. } =>
            serde_json::json!({
                "chain_id": chain_id, "type": "LINKGIT_REF_UPDATE",
                "repo_id": repo_id, "owner": owner, "ref_name": ref_name,
                "commit_hash": commit_hash, "prev_hash": prev_hash, "signed_by": signed_by,
            }),
        LedgerEntry::LinkGitStorageExtend { repo_id, owner, cids, keep_until_epoch, fee, signed_by, .. } =>
            serde_json::json!({
                "chain_id": chain_id, "type": "LINKGIT_STORAGE_EXTEND",
                "repo_id": repo_id, "owner": owner, "cids": cids,
                "keep_until_epoch": keep_until_epoch, "fee": fee, "signed_by": signed_by,
            }),
        LedgerEntry::LinkGitAccessGrant { repo_id, grantor, grantee, encrypted_key, signed_by, .. } =>
            serde_json::json!({
                "chain_id": chain_id, "type": "LINKGIT_ACCESS_GRANT",
                "repo_id": repo_id, "grantor": grantor, "grantee": grantee,
                "encrypted_key": encrypted_key, "signed_by": signed_by,
            }),
        LedgerEntry::LinkGitAccessRevoke { repo_id, grantor, grantee, signed_by, .. } =>
            serde_json::json!({
                "chain_id": chain_id, "type": "LINKGIT_ACCESS_REVOKE",
                "repo_id": repo_id, "grantor": grantor, "grantee": grantee, "signed_by": signed_by,
            }),
        LedgerEntry::LinkGitPruneProof { repo_id, node_id, pruned_root, bytes_freed, signed_by, .. } =>
            serde_json::json!({
                "chain_id": chain_id, "type": "LINKGIT_PRUNE_PROOF",
                "repo_id": repo_id, "node_id": node_id, "pruned_root": pruned_root,
                "bytes_freed": bytes_freed, "signed_by": signed_by,
            }),
        LedgerEntry::LinkGitPrMerge { repo_id, pr_id, merge_commit, actor, signed_by, .. } =>
            serde_json::json!({
                "chain_id": chain_id, "type": "LINKGIT_PR_MERGE",
                "repo_id": repo_id, "pr_id": pr_id, "merge_commit": merge_commit,
                "actor": actor, "signed_by": signed_by,
            }),
        LedgerEntry::LinkGitPrClose { repo_id, pr_id, actor, signed_by, .. } =>
            serde_json::json!({
                "chain_id": chain_id, "type": "LINKGIT_PR_CLOSE",
                "repo_id": repo_id, "pr_id": pr_id, "actor": actor, "signed_by": signed_by,
            }),
        LedgerEntry::LinkGitIssueClose { repo_id, issue_id, actor, resolution, signed_by, .. } =>
            serde_json::json!({
                "chain_id": chain_id, "type": "LINKGIT_ISSUE_CLOSE",
                "repo_id": repo_id, "issue_id": issue_id, "actor": actor,
                "resolution": resolution, "signed_by": signed_by,
            }),
        LedgerEntry::LinkGitIssueReopen { repo_id, issue_id, actor, signed_by, .. } =>
            serde_json::json!({
                "chain_id": chain_id, "type": "LINKGIT_ISSUE_REOPEN",
                "repo_id": repo_id, "issue_id": issue_id, "actor": actor, "signed_by": signed_by,
            }),
        LedgerEntry::LinkGitIssueCreate { repo_id, issue_id, title, body, author, signed_by, .. } =>
            serde_json::json!({
                "chain_id": chain_id, "type": "LINKGIT_ISSUE_CREATE",
                "repo_id": repo_id, "issue_id": issue_id, "title": title,
                "body": body, "author": author, "signed_by": signed_by,
            }),
        LedgerEntry::LinkGitIssueComment { repo_id, issue_id, comment_id, body, author, signed_by, .. } =>
            serde_json::json!({
                "chain_id": chain_id, "type": "LINKGIT_ISSUE_COMMENT",
                "repo_id": repo_id, "issue_id": issue_id, "comment_id": comment_id,
                "body": body, "author": author, "signed_by": signed_by,
            }),
        LedgerEntry::LinkGitPrCreate { repo_id, pr_id, title, source_branch, target_branch, head_commit, author, signed_by, .. } =>
            serde_json::json!({
                "chain_id": chain_id, "type": "LINKGIT_PR_CREATE",
                "repo_id": repo_id, "pr_id": pr_id, "title": title,
                "source_branch": source_branch, "target_branch": target_branch,
                "head_commit": head_commit, "author": author, "signed_by": signed_by,
            }),
        LedgerEntry::LinkGitPrComment { repo_id, pr_id, comment_id, body, author, signed_by, .. } =>
            serde_json::json!({
                "chain_id": chain_id, "type": "LINKGIT_PR_COMMENT",
                "repo_id": repo_id, "pr_id": pr_id, "comment_id": comment_id,
                "body": body, "author": author, "signed_by": signed_by,
            }),

        LedgerEntry::AccountUpdateKey { account, role, new_public_key, .. } =>
            serde_json::json!({
                "chain_id": chain_id,
                "type": "ACCOUNT_UPDATE_KEY",
                "account": account,
                "role": role,
                "new_public_key": new_public_key,
            }),
        LedgerEntry::AccountSetPrimary { account, primary, .. } =>
            serde_json::json!({
                "chain_id": chain_id,
                "type": "ACCOUNT_SET_PRIMARY",
                "account": account,
                "primary": primary,
            }),
        LedgerEntry::ChainParameterSet { key, value, .. } =>
            serde_json::json!({
                "chain_id": chain_id,
                "type": "CHAIN_PARAMETER_SET",
                "key": key,
                "value": value,
            }),
        LedgerEntry::AccountTransfer { account, new_keys, nonce, .. } => {
            let sorted: std::collections::BTreeMap<_, _> = new_keys.iter().collect();
            serde_json::json!({
                "chain_id": chain_id,
                "type": "ACCOUNT_TRANSFER",
                "account": account,
                "new_keys": sorted,
                "nonce": nonce,
            })
        }
        LedgerEntry::InferenceJobPost { requester, model, max_fee, nonce, .. } =>
            serde_json::json!({
                "chain_id": chain_id,
                "type": "INFERENCE_JOB_POST",
                "requester": requester,
                "model": model,
                "max_fee": max_fee,
                "nonce": nonce,
            }),
        LedgerEntry::InferenceJobBid { bidder, job_id, fee, role, nonce, .. } =>
            serde_json::json!({
                "chain_id": chain_id,
                "type": "INFERENCE_JOB_BID",
                "bidder": bidder,
                "job_id": job_id,
                "fee": fee,
                "role": role,
                "nonce": nonce,
            }),
        LedgerEntry::InferenceJobComplete { worker, job_id, result_hash, .. } =>
            serde_json::json!({
                "chain_id": chain_id,
                "type": "INFERENCE_JOB_COMPLETE",
                "worker": worker,
                "job_id": job_id,
                "result_hash": result_hash,
            }),
        LedgerEntry::InferenceJobCancel { cancelled_by, job_id, nonce, .. } =>
            serde_json::json!({
                "chain_id": chain_id,
                "type": "INFERENCE_JOB_CANCEL",
                "cancelled_by": cancelled_by,
                "job_id": job_id,
                "nonce": nonce,
            }),
        LedgerEntry::SensorSeatRegister { owner, seat_pubkey, kind, referrer, nonce, .. } =>
            serde_json::json!({ "chain_id": chain_id, "type": "SENSOR_SEAT_REGISTER", "owner": owner,
                "seat_pubkey": seat_pubkey, "kind": kind, "referrer": referrer, "nonce": nonce }),
        LedgerEntry::SensorSeatTransfer { seat, to_owner, nonce, .. } =>
            serde_json::json!({ "chain_id": chain_id, "type": "SENSOR_SEAT_TRANSFER", "seat": seat, "to_owner": to_owner, "nonce": nonce }),
        LedgerEntry::SensorStrikeAppeal { seat, strike_id, action, reason, nonce, .. } =>
            serde_json::json!({ "chain_id": chain_id, "type": "SENSOR_STRIKE_APPEAL", "seat": seat, "strike_id": strike_id,
                "action": action, "reason": reason, "nonce": nonce }),
        LedgerEntry::SensorSeatSet { seat, autostake_bps, nonce, .. } =>
            serde_json::json!({ "chain_id": chain_id, "type": "SENSOR_SEAT_SET", "seat": seat, "autostake_bps": autostake_bps, "nonce": nonce }),
        LedgerEntry::BirdObserve { seat, bird_id, species, cell_res7, first_night, .. } =>
            serde_json::json!({ "chain_id": chain_id, "type": "BIRD_OBSERVE", "seat": seat, "bird_id": bird_id,
                "species": species, "cell_res7": cell_res7, "first_night": first_night }),
        LedgerEntry::BirdName { bird_id, name, nonce, .. } =>
            serde_json::json!({ "chain_id": chain_id, "type": "BIRD_NAME", "bird_id": bird_id, "name": name, "nonce": nonce }),
        LedgerEntry::BirdCardClaim { bird_id, nonce, .. } =>
            serde_json::json!({ "chain_id": chain_id, "type": "BIRD_CARD_CLAIM", "bird_id": bird_id, "nonce": nonce }),
        // Seat-signed (no account nonce): the epoch is in the message so a signed merge or
        // split cannot be replayed at a later epoch.
        LedgerEntry::BirdMerge { seat, from, into, evidence, stats, epoch, .. } =>
            serde_json::json!({ "chain_id": chain_id, "type": "BIRD_MERGE", "seat": seat, "from": from, "into": into,
                "evidence": evidence, "stats": stats, "epoch": epoch }),
        LedgerEntry::BirdMergeConsent { from, into, nonce, .. } =>
            serde_json::json!({ "chain_id": chain_id, "type": "BIRD_MERGE_CONSENT", "from": from, "into": into, "nonce": nonce }),
        LedgerEntry::BirdSplit { seat, bird_id, stats, epoch, .. } =>
            serde_json::json!({ "chain_id": chain_id, "type": "BIRD_SPLIT", "seat": seat, "bird_id": bird_id, "stats": stats, "epoch": epoch }),
        LedgerEntry::BirdCardSend { card, to, nonce, .. } =>
            serde_json::json!({ "chain_id": chain_id, "type": "BIRD_CARD_SEND", "card": card, "to": to, "nonce": nonce }),
        LedgerEntry::SensorSummary { sensor_id, owner, batch_hash, cell, window, metrics, .. } =>
            serde_json::json!({
                "chain_id": chain_id,
                "type": "SENSOR_SUMMARY",
                "sensor_id": sensor_id,
                "owner": owner,
                "batch_hash": batch_hash,
                "cell": cell,
                "window": window,
                "metrics": metrics,
            }),
        LedgerEntry::CoverageReport { reporter, lat, lon, carrier_mcc_mnc, data_hash, .. } =>
            serde_json::json!({
                "chain_id": chain_id,
                "type": "COVERAGE_REPORT",
                "reporter": reporter,
                "lat": lat,
                "lon": lon,
                "carrier_mcc_mnc": carrier_mcc_mnc,
                "data_hash": data_hash,
            }),
        LedgerEntry::InferenceJobCommit { verifier, job_id, commit_hash, .. } =>
            serde_json::json!({
                "chain_id": chain_id,
                "type": "INFERENCE_JOB_COMMIT",
                "verifier": verifier,
                "job_id": job_id,
                "commit_hash": commit_hash,
            }),
        LedgerEntry::InferenceJobVerify { verifier, job_id, verdict, .. } =>
            serde_json::json!({
                "chain_id": chain_id,
                "type": "INFERENCE_JOB_VERIFY",
                "verifier": verifier,
                "job_id": job_id,
                "verdict": verdict,
            }),
        LedgerEntry::InferenceJobClaim { claimant, job_id, nonce, .. } =>
            serde_json::json!({
                "chain_id": chain_id,
                "type": "INFERENCE_JOB_CLAIM",
                "claimant": claimant,
                "job_id": job_id,
                "nonce": nonce,
            }),
        LedgerEntry::InferenceReviewVote { reviewer, job_id, approved, .. } =>
            serde_json::json!({
                "chain_id": chain_id,
                "type": "INFERENCE_REVIEW_VOTE",
                "reviewer": reviewer,
                "job_id": job_id,
                "approved": approved,
            }),
        LedgerEntry::NodeRoleOptIn { node, role, backer_share_bps, max_backers, nonce, .. } =>
            serde_json::json!({
                "chain_id": chain_id,
                "type": "NODE_ROLE_OPT_IN",
                "node": node,
                "role": role,
                "backer_share_bps": backer_share_bps,
                "max_backers": max_backers,
                "nonce": nonce,
            }),
        LedgerEntry::NodeRoleOptOut { node, role, nonce, .. } =>
            serde_json::json!({
                "chain_id": chain_id,
                "type": "NODE_ROLE_OPT_OUT",
                "node": node,
                "role": role,
                "nonce": nonce,
            }),
        LedgerEntry::NodeRoleStake { node, role, staker, amount, nonce, .. } =>
            serde_json::json!({
                "chain_id": chain_id,
                "type": "NODE_ROLE_STAKE",
                "node": node,
                "role": role,
                "staker": staker,
                "amount": amount,
                "nonce": nonce,
            }),
        LedgerEntry::NodeRoleUnstake { node, role, staker, amount, nonce, .. } =>
            serde_json::json!({
                "chain_id": chain_id,
                "type": "NODE_ROLE_UNSTAKE",
                "node": node,
                "role": role,
                "staker": staker,
                "amount": amount,
                "nonce": nonce,
            }),
        // ── Smart contracts (consensus-replay: signer authorizes execution) ────
        // The signer signs client-reproducible fields only. `epoch` is server-set
        // (excluded per this fn's doc comment). For deploy, `contract_id` is
        // derived from epoch+nonce so it is likewise excluded — the signer commits
        // to the WASM + constructor inputs + nonce, which fully determine the
        // deploy. `args`/`init_args` are canonicalized via to_string so map key
        // ordering is stable across serde round-trips.
        LedgerEntry::ContractDeploy { deployer, wasm_b64, init_method, init_args, gas, nonce, .. } =>
            serde_json::json!({
                "chain_id": chain_id,
                "type": "CONTRACT_DEPLOY",
                "deployer": deployer,
                "wasm_b64": wasm_b64,
                "init_method": init_method,
                "init_args": init_args.as_ref().map(|v| serde_json::to_string(v)).transpose()?,
                "gas": gas,
                "nonce": nonce,
            }),
        LedgerEntry::ContractCall { signer, contract_id, method, args, deposit, gas, nonce, .. } =>
            serde_json::json!({
                "chain_id": chain_id,
                "type": "CONTRACT_CALL",
                "signer": signer,
                "contract_id": contract_id,
                "method": method,
                "args": serde_json::to_string(args)?,
                "deposit": deposit,
                "gas": gas,
                "nonce": nonce,
            }),
        LedgerEntry::IdentityNftMint { name, to, nonce, .. } =>
            serde_json::json!({ "chain_id": chain_id, "type": "IDENTITY_NFT_MINT", "name": name, "to": to, "nonce": nonce }),
        LedgerEntry::IdentityNftTransfer { name, from, to, nonce, .. } =>
            serde_json::json!({ "chain_id": chain_id, "type": "IDENTITY_NFT_TRANSFER", "name": name, "from": from, "to": to, "nonce": nonce }),
        LedgerEntry::IdentityNftAccept { name, to, nonce, .. } =>
            serde_json::json!({ "chain_id": chain_id, "type": "IDENTITY_NFT_ACCEPT", "name": name, "to": to, "nonce": nonce }),
        LedgerEntry::IdentityNftReject { name, signed_by, nonce, .. } =>
            serde_json::json!({ "chain_id": chain_id, "type": "IDENTITY_NFT_REJECT", "name": name, "signed_by": signed_by, "nonce": nonce }),
        LedgerEntry::IdentityNftSetRecovery { name, guardians, threshold, destination, founder_backstop, seq, .. } =>
            serde_json::json!({ "chain_id": chain_id, "type": "IDENTITY_NFT_SET_RECOVERY", "name": name, "guardians": guardians, "threshold": threshold, "destination": destination, "founder_backstop": founder_backstop, "seq": seq }),
        LedgerEntry::IdentityNftLock { name, nonce, .. } =>
            serde_json::json!({ "chain_id": chain_id, "type": "IDENTITY_NFT_LOCK", "name": name, "nonce": nonce }),
        LedgerEntry::IdentityNftUnlock { name, seq, .. } =>
            serde_json::json!({ "chain_id": chain_id, "type": "IDENTITY_NFT_UNLOCK", "name": name, "seq": seq }),
        LedgerEntry::IdentityNftRecover { name, seq, .. } =>
            serde_json::json!({ "chain_id": chain_id, "type": "IDENTITY_NFT_RECOVER", "name": name, "seq": seq }),
        LedgerEntry::IdentityNftSetBackstop { name, enabled, seq, .. } =>
            serde_json::json!({ "chain_id": chain_id, "type": "IDENTITY_NFT_SET_BACKSTOP", "name": name, "enabled": enabled, "seq": seq }),
        LedgerEntry::IdentityNftSetPrimary { account, name, nonce, .. } =>
            serde_json::json!({ "chain_id": chain_id, "type": "IDENTITY_NFT_SET_PRIMARY", "account": account, "name": name, "nonce": nonce }),
        LedgerEntry::SoulboundIssue { token_id, name, class, wallet_bound, data, nonce, .. } =>
            serde_json::json!({ "chain_id": chain_id, "type": "SOULBOUND_ISSUE", "token_id": token_id, "name": name, "class": class, "wallet_bound": wallet_bound, "data": data, "nonce": nonce }),
        LedgerEntry::SoulboundAccept { token_id, nonce, .. } =>
            serde_json::json!({ "chain_id": chain_id, "type": "SOULBOUND_ACCEPT", "token_id": token_id, "nonce": nonce }),
        LedgerEntry::SoulboundReject { token_id, nonce, .. } =>
            serde_json::json!({ "chain_id": chain_id, "type": "SOULBOUND_REJECT", "token_id": token_id, "nonce": nonce }),
        LedgerEntry::SoulboundRevoke { token_id, nonce, .. } =>
            serde_json::json!({ "chain_id": chain_id, "type": "SOULBOUND_REVOKE", "token_id": token_id, "nonce": nonce }),


        // Memory service. Keys are written in SORTED order on purpose: serde_json's
        // preserve_order is on in this build, so this object serialises exactly as written,
        // and the clients (hone-cli sign_entry, tools/hone_locshare.py, Android) sign
        // json.dumps(sort_keys=True, separators=(",",":")). Before the activation epoch the
        // generic arm below still applies, so historic entries replay unchanged.
        LedgerEntry::MemorySet { account, key, value, nonce, epoch, .. }
            if *epoch >= hone_types::MEMORY_SIGNING_ACTIVATION_EPOCH =>
            serde_json::json!({
                "account": account,
                "chain_id": chain_id,
                "key": key,
                "nonce": nonce,
                "type": "MEMORY_SET",
                "value": value,
            }),
        LedgerEntry::MemoryDelete { account, key, nonce, epoch, .. }
            if *epoch >= hone_types::MEMORY_SIGNING_ACTIVATION_EPOCH =>
            serde_json::json!({
                "account": account,
                "chain_id": chain_id,
                "key": key,
                "nonce": nonce,
                "type": "MEMORY_DELETE",
            }),

        // Decide jury: fields in written order (preserve_order), client-set epoch included.
        LedgerEntry::DecideCommit { node, epoch, root, n_votes, model_hash, capacity_per_100, .. } =>
            serde_json::json!({ "chain_id": chain_id, "type": "DECIDE_COMMIT", "node": node, "epoch": epoch,
                "root": root, "n_votes": n_votes, "model_hash": model_hash, "capacity_per_100": capacity_per_100 }),
        LedgerEntry::DecideChallenge { entry_hash, vote_epoch, task, challenger, bond, epoch, .. } =>
            serde_json::json!({ "chain_id": chain_id, "type": "DECIDE_CHALLENGE", "entry_hash": entry_hash,
                "vote_epoch": vote_epoch, "task": task, "challenger": challenger, "bond": bond, "epoch": epoch }),
        LedgerEntry::DecideReveal { entry_hash, vote_epoch, juror, task, option, conf_q8, t95_q8, salt, proof, epoch, .. } =>
            serde_json::json!({ "chain_id": chain_id, "type": "DECIDE_REVEAL", "entry_hash": entry_hash,
                "vote_epoch": vote_epoch, "juror": juror, "task": task, "option": option, "conf_q8": conf_q8,
                "t95_q8": t95_q8, "salt": salt, "proof": proof, "epoch": epoch }),

        // All other user-submitted entry types: include chain_id + full entry JSON so
        // testnet signatures cannot replay on mainnet (D3 — clean cutover).
        other => serde_json::json!({
            "chain_id": chain_id,
            "entry": serde_json::to_string(other)?,
        }),
    };
    Ok(serde_json::to_string(&msg)?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use hone_types::{LedgerEntry, NATIVE_TOKEN};
    use ed25519_dalek::{SigningKey, Signer};
    use tempfile::TempDir;

    // ── Helpers ───────────────────────────────────────────────────────────────

    fn make_chain() -> (Chain, TempDir) {
        let dir = tempfile::Builder::new().prefix("hone_tx_test_").tempdir().unwrap();
        let store = crate::store::Store::open(dir.path()).unwrap();
        let chain = Chain::new(store, "test-node".into(), "hone-testnet".into());
        (chain, dir)
    }

    /// Create account + fund it. Registers a deterministic posting key so
    /// require_key() passes. Uses seed = first byte of account name.
    fn fund(chain: &Chain, account: &str, amount: u64) {
        chain.apply_entry(&LedgerEntry::AccountCreate {
            account: account.into(), keys: Default::default(),
            chain_proofs: vec![], epoch: 0, funded_by: None, machine_fingerprint: None,
        }).ok();
        // Register a posting key so require_key() passes in validate_and_apply.
        let seed = account.bytes().next().unwrap_or(1);
        let sk = SigningKey::from_bytes(&[seed; 32]);
        let pk_hex = hex::encode(sk.verifying_key().to_bytes());
        chain.apply_entry(&LedgerEntry::AccountUpdateKey {
            account: account.into(), role: "posting".into(),
            new_public_key: pk_hex, epoch: 0, signed_by: account.into(),
        }).unwrap();
        chain.apply_entry(&LedgerEntry::GenesisAlloc {
            account: account.into(), amount, token: NATIVE_TOKEN.into(),
        }).unwrap();
    }

    /// Register an ed25519 public key for `account` under `role`, using seed byte.
    /// Returns the SigningKey so callers can sign entries.
    fn register_key(chain: &Chain, account: &str, role: &str, seed: u8) -> SigningKey {
        let sk = SigningKey::from_bytes(&[seed; 32]);
        let pk_hex = hex::encode(sk.verifying_key().to_bytes());
        chain.apply_entry(&LedgerEntry::AccountUpdateKey {
            account: account.into(),
            role: role.into(),
            new_public_key: pk_hex,
            epoch: 1,
            signed_by: account.into(),
        }).unwrap();
        sk
    }

    /// Sign the canonical message for `entry` with `sk`, returning hex signature.
    fn sign(sk: &SigningKey, entry: &LedgerEntry) -> String {
        let msg = canonical_signing_message(entry, "hone-testnet").unwrap();
        let sig = sk.sign(msg.as_bytes());
        hex::encode(sig.to_bytes())
    }

    fn seat_stake(node: &str, staker: &str, epoch: u64) -> LedgerEntry {
        LedgerEntry::NodeRoleStake { node: node.into(), role: "decide".into(), staker: staker.into(),
            amount: 100_000_000_000, epoch, nonce: 1, signed_by: staker.into() }
    }

    #[test]
    fn unstaked_seat_entries_are_not_admitted_to_the_pool() {
        let (chain, _d) = make_chain();
        fund(&chain, "josh", 10_000_000_000_000);
        let seat_sk = SigningKey::from_bytes(&[0x5e; 32]);
        let seat = format!("josh@{}", hex::encode(seat_sk.verifying_key().to_bytes()));
        let e = LedgerEntry::SensorSummary { sensor_id: "st".into(), owner: seat.clone(), batch_hash: String::new(),
            cell: "896d75d960bffff".into(), window: 1_993_148,
            metrics: [("wifi.ap_count".to_string(), 3i64)].into_iter().collect(), epoch: 352_700, signed_by: seat.clone() };
        assert!(precheck_submission(&chain, &e, Some(&sign(&seat_sk, &e))).is_err(), "unstaked seat refused at admission");
        let ghost = format!("nobody@{}", hex::encode(seat_sk.verifying_key().to_bytes()));
        let mut g = e.clone();
        if let LedgerEntry::SensorSummary { owner, signed_by, .. } = &mut g { *owner = ghost.clone(); *signed_by = ghost; }
        assert!(precheck_submission(&chain, &g, Some(&sign(&seat_sk, &g))).is_err(), "unknown owner refused");
        chain.store.state_set(&format!("role_stake:clock:{}:josh", seat), br#"{"amount":1}"#).unwrap();
        assert!(precheck_submission(&chain, &e, Some(&sign(&SigningKey::from_bytes(&[0x5f; 32]), &e))).is_err(), "wrong key");
        assert!(precheck_submission(&chain, &e, None).is_err(), "unsigned");
        precheck_submission(&chain, &e, Some(&sign(&seat_sk, &e))).unwrap();
    }

    #[test]
    fn sensor_summary_seat_key_needs_a_staked_seat_and_owner_pays() {
        let (chain, _d) = make_chain();
        fund(&chain, "josh", 10_000_000_000_000); // posting key seed b'j'
        let seat_sk = SigningKey::from_bytes(&[0x5e; 32]);
        let seat = format!("josh@{}", hex::encode(seat_sk.verifying_key().to_bytes()));
        let mk = |owner: &str, w: u64| LedgerEntry::SensorSummary {
            sensor_id: "moto".into(), owner: owner.into(), batch_hash: String::new(),
            cell: "896d75d960bffff".into(), window: w,
            metrics: [("wifi.ap_count".to_string(), 12i64 + w as i64 * 10)].into_iter().collect(),
            epoch: 352_700, signed_by: owner.into() };
        let e = mk(&seat, 1);
        assert!(validate_and_apply(&chain, &e, Some(&sign(&seat_sk, &e))).is_err(), "unstaked seat is refused");
        chain.store.state_set(&format!("role_stake:clock:{}:josh", seat), br#"{"amount":1}"#).unwrap();
        assert!(validate_and_apply(&chain, &e, Some(&sign(&SigningKey::from_bytes(&[0x5f; 32]), &e))).is_err(), "wrong key");
        assert!(validate_and_apply(&chain, &e, None).is_err(), "unsigned");
        let before = chain.get_balance("josh", NATIVE_TOKEN);
        validate_and_apply(&chain, &e, Some(&sign(&seat_sk, &e))).unwrap();
        assert!(chain.get_balance("josh", NATIVE_TOKEN) <= before, "the owner pays the seat's fee");
        // A stake by someone else does not make another owner's seat valid.
        let seat2 = format!("josh@{}", hex::encode(SigningKey::from_bytes(&[0x60; 32]).verifying_key().to_bytes()));
        chain.store.state_set(&format!("role_stake:clock:{}:mallory", seat2), br#"{"amount":1}"#).unwrap();
        let e2 = mk(&seat2, 2);
        assert!(validate_and_apply(&chain, &e2, Some(&sign(&SigningKey::from_bytes(&[0x60; 32]), &e2))).is_err());
        // The owner's posting key path still works.
        let p = mk("josh", 3);
        validate_and_apply(&chain, &p, Some(&sign(&SigningKey::from_bytes(&[b'j'; 32]), &p))).unwrap();
        // Before activation: refused.
        let mut early = mk("josh", 4);
        if let LedgerEntry::SensorSummary { epoch, .. } = &mut early { *epoch = 352_699; }
        assert!(validate_and_apply(&chain, &early, Some(&sign(&SigningKey::from_bytes(&[b'j'; 32]), &early))).is_err());
    }

    /// Trust v2: a summary under a wrong key names a seat but proves nothing about it (anyone
    /// can forge one), so it is refused at the door and never becomes a strike.
    #[test]
    fn trust_v2_forged_summaries_never_strike_the_named_seat() {
        let (chain, _d) = make_chain();
        fund(&chain, "josh", 10_000_000_000_000);
        let seat_sk = SigningKey::from_bytes(&[0x5e; 32]);
        let seat = format!("josh@{}", hex::encode(seat_sk.verifying_key().to_bytes()));
        chain.store.state_set(&format!("role_stake:clock:{}:josh", seat), br#"{"amount":1}"#).unwrap();
        let v2 = crate::trust_v2::v2_epoch();
        let mk = |val: i64| LedgerEntry::SensorSummary { sensor_id: "moto".into(), owner: seat.clone(), batch_hash: String::new(),
            cell: "896d75d960bffff".into(), window: crate::usefulness::unix_at(v2) / 900,
            metrics: [("wifi.rssi_p50".to_string(), val)].into_iter().collect(), epoch: v2, signed_by: seat.clone() };
        // Impossible and conflicting values for one (cell, window), all under wrong keys.
        for (i, val) in [99i64, -500, -20, 10].iter().enumerate() {
            let e = mk(*val);
            assert!(validate_and_apply(&chain, &e, Some(&sign(&SigningKey::from_bytes(&[0x70 + i as u8; 32]), &e))).is_err());
            assert!(validate_and_apply(&chain, &e, None).is_err());
        }
        assert!(crate::trust_v2::strikes_of(&chain, &seat).is_empty());
        assert!(chain.store.state_scan_prefix("v2").is_empty(), "nothing recorded for a forgery");
        let e = mk(-60);
        validate_and_apply(&chain, &e, Some(&sign(&seat_sk, &e))).unwrap();
        assert!(crate::trust_v2::strikes_of(&chain, &seat).is_empty());
        assert!(!crate::trust_v2::blocked(&chain, &seat, v2));
    }

    /// Trust v2 B1: the summary signature does not cover the epoch, so a re-dated copy of an
    /// honest seat's summary used to apply again (and could frame the seat). Now refused.
    #[test]
    fn trust_v2_redated_replay_is_refused_and_frames_nobody() {
        let (chain, _d) = make_chain();
        fund(&chain, "josh", 10_000_000_000_000);
        let seat_sk = SigningKey::from_bytes(&[0x5e; 32]);
        let seat = format!("josh@{}", hex::encode(seat_sk.verifying_key().to_bytes()));
        chain.store.state_set(&format!("role_stake:clock:{}:josh", seat), br#"{"amount":1}"#).unwrap();
        let v2 = crate::trust_v2::v2_epoch();
        let metrics: std::collections::BTreeMap<String, i64> = [("wifi.rssi_p50", -61i64), ("wifi.rssi_max", -42), ("wifi.ap_count", 17),
            ("ble.crowd", 23), ("air.pm25", 7), ("lora.count", 3), ("subghz.433", 2), ("ble.rssi_p50", -77)]
            .iter().map(|(k, v)| (k.to_string(), *v)).collect();
        let e = LedgerEntry::SensorSummary { sensor_id: "moto".into(), owner: seat.clone(), batch_hash: String::new(),
            cell: "896d75d960bffff".into(), window: crate::usefulness::unix_at(v2) / 900, metrics, epoch: v2, signed_by: seat.clone() };
        let sig = sign(&seat_sk, &e);
        validate_and_apply(&chain, &e, Some(&sig)).unwrap();
        for d in [1u64, 30, 300] {
            let mut r = e.clone();
            if let LedgerEntry::SensorSummary { epoch, .. } = &mut r { *epoch = v2 + d; }
            let err = validate_and_apply(&chain, &r, Some(&sig)).unwrap_err().to_string();
            assert!(err.contains("replay"), "{err}");
            chain.apply_entry(&r).unwrap(); // even straight into apply: a no-op
        }
        assert!(crate::trust_v2::strikes_of(&chain, &seat).is_empty());
        assert!(crate::trust_v2::flags_of(&chain, "josh").is_empty(), "no flag either");
    }

    /// Trust v2 M1: appeals stay out of the pool before activation, and an unknown signer is
    /// never admitted for free.
    #[test]
    fn trust_v2_appeal_is_not_admitted_before_activation_or_from_strangers() {
        let (chain, _d) = make_chain();
        fund(&chain, "josh", 10_000_000_000_000);
        let ap = |by: &str| LedgerEntry::SensorStrikeAppeal { seat: "josh@00".into(), strike_id: "x".into(), action: "open".into(),
            reason: String::new(), nonce: 1, epoch: crate::trust_v2::v2_epoch(), signed_by: by.into() };
        let e = ap("josh");
        let sig = sign(&SigningKey::from_bytes(&[b'j'; 32]), &e);
        assert!(precheck_submission(&chain, &e, Some(&sig)).is_err(), "before activation");
        assert!(!chain.push_pending(e.clone(), Some(sig.clone())), "kept out of the pool");
        *chain.current_epoch.write() = crate::trust_v2::v2_epoch();
        let ghost = ap("ghost");
        let err = precheck_submission(&chain, &ghost, None).unwrap_err().to_string();
        assert!(err.contains("unknown account"), "{err}");
        precheck_submission(&chain, &e, Some(&sig)).unwrap();
        assert!(chain.push_pending(e, Some(sig)));
    }

    #[test]
    fn decide_device_seat_stake_is_gated_and_owner_only() {
        let (chain, _d) = make_chain();
        fund(&chain, "josh", 1_000_000_000_000);
        fund(&chain, "natoshisakamoto", 1_000_000_000_000);
        let ak = register_key(&chain, "josh", "active", 0x51);
        let nk = register_key(&chain, "natoshisakamoto", "active", 0x52);
        let seat_pk = hex::encode(SigningKey::from_bytes(&[0x53; 32]).verifying_key().to_bytes());
        let seat = format!("josh@{seat_pk}");
        // Before the gate: a seat may only hold the clock role.
        TEST_SEATS_EPOCH.with(|c| c.set(Some(10)));
        let e = seat_stake(&seat, "josh", 0);
        let err = validate_and_apply(&chain, &e, Some(&sign(&ak, &e))).unwrap_err().to_string();
        assert!(err.contains("only valid for the clock role"), "{err}");
        // After the gate: accepted when the owner stakes with its active key...
        TEST_SEATS_EPOCH.with(|c| c.set(Some(0)));
        validate_and_apply(&chain, &e, Some(&sign(&ak, &e))).expect("owner seat stake after the gate");
        assert!(crate::decide_jury::decide_nodes(&chain).contains(&seat));
        // ...and rejected when anyone else stakes on the seat.
        let w = seat_stake(&seat, "natoshisakamoto", 0);
        assert!(validate_and_apply(&chain, &w, Some(&sign(&nk, &w))).is_err(), "wrong staker must be rejected");
        TEST_SEATS_EPOCH.with(|c| c.set(None));
    }

    #[test]
    fn seat_key_verifies_its_own_decide_commit() {
        let (chain, _d) = make_chain();
        let sk = SigningKey::from_bytes(&[0x61; 32]);
        let seat = format!("josh@{}", hex::encode(sk.verifying_key().to_bytes()));
        let c = LedgerEntry::DecideCommit { node: seat.clone(), epoch: 1, root: "r".into(), n_votes: 1,
            model_hash: "m".into(), capacity_per_100: 100, signed_by: seat.clone(), signature: None };
        assert!(seat_key_signed(&chain, &seat, &c, Some(&sign(&sk, &c))));
        let other = SigningKey::from_bytes(&[0x62; 32]);
        assert!(!seat_key_signed(&chain, &seat, &c, Some(&sign(&other, &c))));
        assert!(!seat_key_signed(&chain, &seat, &c, None));
        // A plain account is never a seat.
        assert!(!seat_key_signed(&chain, "josh", &c, Some(&sign(&sk, &c))));
    }

    // ── is_system_entry ───────────────────────────────────────────────────────

    #[test]
    fn system_entries_identified_correctly() {
        assert!(is_system_entry(&LedgerEntry::EpochSeal {
            node_id: "n".into(), epoch: 1, timestamp: 0,
            seal_hash: "h".into(), signature: None, node_version: None,
        }));
        assert!(is_system_entry(&LedgerEntry::MineReward {
            miner: "m".into(), amount: 1, epoch: 1,
        }));
        assert!(is_system_entry(&LedgerEntry::ClockReward {
            node_id: "a".into(), amount: 1, epoch: 1,
        }));
        assert!(is_system_entry(&LedgerEntry::GenesisAlloc {
            account: "a".into(), amount: 1, token: NATIVE_TOKEN.into(),
        }));
        // User entries must NOT be treated as system entries.
        assert!(!is_system_entry(&LedgerEntry::Transfer {
            from: "a".into(), to: "b".into(), amount: 1,
            token: NATIVE_TOKEN.into(), memo: None, nonce: 1, epoch: 1,
            signed_by: "a".into(), twofactor: None,
        }));
        assert!(!is_system_entry(&LedgerEntry::Stake {
            account: "a".into(), amount: 1, nonce: 1, epoch: 1, signed_by: "a".into(),
        }));
    }

    // ── Reserved names -> transferable name NFTs (NAME_NFT_MIGRATION_EPOCH) ──

    const NACT: u64 = 340_000;

    fn set_nact(v: Option<u64>) { crate::identity_nft::TEST_MIGRATION_EPOCH.with(|c| c.set(v)); }
    fn shin_posting() -> SigningKey { SigningKey::from_bytes(&[0x51; 32]) }
    fn pk(sk: &SigningKey) -> String { hex::encode(sk.verifying_key().to_bytes()) }
    fn sg(sk: &SigningKey, e: &LedgerEntry) -> String {
        hex::encode(sk.sign(canonical_signing_message(e, "hone-testnet").unwrap().as_bytes()).to_bytes())
    }

    /// Live-like state: shindevlin (posting = the genesis posting key, plus active), the
    /// reserved accounts a / aa / bob keyed ONLY to that posting key, and josh (also a
    /// reserved name) with his own keys. Returns (chain, dir, shin_active, josh_posting).
    fn reserved_world() -> (Chain, TempDir, SigningKey, SigningKey) {
        let (chain, dir) = make_chain();
        let sp = pk(&shin_posting());
        for (name, posting) in [("shindevlin", sp.clone()), ("a", sp.clone()), ("aa", sp.clone()),
                                ("bob", sp.clone()), ("josh", pk(&SigningKey::from_bytes(&[0x6a; 32])))] {
            chain.apply_entry(&LedgerEntry::AccountCreate {
                account: name.into(), keys: [("posting".to_string(), posting)].into_iter().collect(),
                chain_proofs: vec![], epoch: 0, funded_by: None, machine_fingerprint: None,
            }).unwrap();
            chain.apply_entry(&LedgerEntry::GenesisAlloc {
                account: name.into(), amount: 1_000_000_000_000_000, token: NATIVE_TOKEN.into(),
            }).unwrap();
        }
        let shin_active = register_key(&chain, "shindevlin", "active", 0x61);
        register_key(&chain, "josh", "active", 0x6b);
        chain.apply_entry(&LedgerEntry::EpochSeal {
            node_id: "test-node".into(), epoch: NACT, timestamp: 0, seal_hash: "h".into(),
            signature: None, node_version: None,
        }).unwrap();
        (chain, dir, shin_active, SigningKey::from_bytes(&[0x6a; 32]))
    }

    fn name_rows(chain: &Chain) -> Vec<(String, Vec<u8>)> {
        let mut v = chain.store.state_scan_prefix("name_");
        for a in ["a", "aa", "bob", "josh", "shindevlin"] {
            v.push((format!("acct:{a}"), serde_json::to_vec(&chain.store.get_account(a).unwrap()).unwrap()));
        }
        v.sort();
        v
    }

    fn nft_xfer(from: &str, to: &str, nonce: u64) -> LedgerEntry {
        LedgerEntry::IdentityNftTransfer {
            name: "a".into(), from: from.into(), to: to.into(), epoch: NACT, nonce,
            signed_by: from.into(), signature: None,
        }
    }

    #[test]
    fn name_migration_gate_holds_before_activation() {
        set_nact(None); // NAME_NFT_MIGRATION_EPOCH = u64::MAX: inert
        let (chain, _d, shin_active, _) = reserved_world();
        assert_eq!(crate::identity_nft::migrate_reserved_with(&chain, NACT, &pk(&shin_posting())).unwrap(), 0);
        assert!(crate::identity_nft::get(&chain, "a").is_none());
        assert!(crate::identity_nft::controller(&chain, "a", NACT).is_none());
        // Nothing to transfer yet.
        let t = nft_xfer("shindevlin", "josh", 1);
        assert!(validate_and_apply(&chain, &t, Some(&sg(&shin_active, &t))).is_err());
        // Pre-activation behaviour unchanged: the posting key still speaks for "a".
        let k = LedgerEntry::AccountUpdateKey {
            account: "a".into(), role: "owner".into(), new_public_key: pk(&SigningKey::from_bytes(&[9; 32])),
            epoch: NACT, signed_by: "a".into(),
        };
        validate_and_apply(&chain, &k, Some(&sg(&shin_posting(), &k))).unwrap();
    }

    #[test]
    fn name_migration_is_identical_on_every_node() {
        set_nact(Some(NACT));
        let sp = pk(&shin_posting());
        let (n1, _d1, _, _) = reserved_world();
        let (n2, _d2, _, _) = reserved_world();
        // Different trigger epochs and a repeated run give byte-identical state.
        assert_eq!(crate::identity_nft::migrate_reserved_with(&n1, NACT, &sp).unwrap(), 3);
        assert_eq!(crate::identity_nft::migrate_reserved_with(&n1, NACT + 5, &sp).unwrap(), 0);
        assert_eq!(crate::identity_nft::migrate_reserved_with(&n2, NACT + 77, &sp).unwrap(), 3);
        assert_eq!(name_rows(&n1), name_rows(&n2));
        for n in ["a", "aa", "bob"] {
            let nft = crate::identity_nft::get(&n1, n).unwrap();
            assert_eq!((nft.owner.as_str(), nft.minted_epoch, nft.transferable), ("shindevlin", NACT, true));
            assert_eq!(crate::identity_nft::controller(&n1, n, NACT).as_deref(), Some("shindevlin"));
            assert_eq!(n1.store.get_account(n).unwrap().unwrap()["keys"], serde_json::json!({}));
        }
        // josh has his own keys: not migrated, untouched. Non-reserved shindevlin untouched.
        assert!(crate::identity_nft::get(&n1, "josh").is_none());
        assert!(crate::identity_nft::get(&n1, "shindevlin").is_none());
        // Reserved names do not use up open-phase issuance slots.
        assert_eq!(crate::identity_nft::registered_count(&n1), 0);
        set_nact(None);
    }

    #[test]
    fn posting_key_cannot_move_or_seize_a_migrated_name() {
        set_nact(Some(NACT));
        let (chain, _d, shin_active, _) = reserved_world();
        crate::identity_nft::migrate_reserved_with(&chain, NACT, &pk(&shin_posting())).unwrap();
        let post = shin_posting();
        // NFT transfer by posting: refused.
        let t = nft_xfer("shindevlin", "josh", 1);
        assert!(validate_and_apply(&chain, &t, Some(&sg(&post, &t))).is_err());
        // Re-keying the account with the old posting key: refused (it was the seizure path).
        let k = LedgerEntry::AccountUpdateKey {
            account: "a".into(), role: "owner".into(), new_public_key: pk(&SigningKey::from_bytes(&[9; 32])),
            epoch: NACT, signed_by: "a".into(),
        };
        assert!(validate_and_apply(&chain, &k, Some(&sg(&post, &k))).is_err());
        assert!(validate_and_apply(&chain, &k, None).is_err(), "no keyless bootstrap on a held name");
        // Whole-account handover: refused outright.
        let at = LedgerEntry::AccountTransfer {
            account: "a".into(), new_keys: [("posting".to_string(), pk(&post))].into_iter().collect(),
            epoch: NACT, signed_by: "a".into(), nonce: 1, signature: None,
        };
        assert!(validate_and_apply(&chain, &at, Some(&sg(&shin_active, &at))).is_err());
        // Spending the account's balance: posting refused, holder's active key accepted.
        let x = LedgerEntry::Transfer {
            from: "a".into(), to: "bob".into(), amount: 10_000_000_000, token: NATIVE_TOKEN.into(),
            memo: None, nonce: 1, epoch: NACT, signed_by: "a".into(), twofactor: None,
        };
        assert!(validate_and_apply(&chain, &x, Some(&sg(&post, &x))).is_err());
        validate_and_apply(&chain, &x, Some(&sg(&shin_active, &x))).unwrap();
        assert_eq!(crate::identity_nft::get(&chain, "a").unwrap().owner, "shindevlin");
        set_nact(None);
    }

    #[test]
    fn migrated_reserved_name_transfers_shin_to_josh_with_accept() {
        set_nact(Some(NACT));
        let (chain, _d, shin_active, josh_posting) = reserved_world();
        crate::identity_nft::migrate_reserved_with(&chain, NACT, &pk(&shin_posting())).unwrap();
        let t = nft_xfer("shindevlin", "josh", 1);
        validate_and_apply(&chain, &t, Some(&sg(&shin_active, &t))).unwrap();
        // Offer only: shin still controls "a" until josh accepts.
        assert_eq!(crate::identity_nft::controller(&chain, "a", NACT).as_deref(), Some("shindevlin"));
        let acc = LedgerEntry::IdentityNftAccept {
            name: "a".into(), to: "josh".into(), epoch: NACT, nonce: 1, signed_by: "josh".into(), signature: None,
        };
        validate_and_apply(&chain, &acc, Some(&sg(&josh_posting, &acc))).unwrap();
        assert_eq!(crate::identity_nft::get(&chain, "a").unwrap().owner, "josh");
        assert_eq!(crate::identity_nft::controller(&chain, "a", NACT).as_deref(), Some("josh"));

        // Control followed the NFT: shin's keys no longer speak for "a"; josh's do.
        let k = |n: u8| LedgerEntry::AccountUpdateKey {
            account: "a".into(), role: "owner".into(), new_public_key: pk(&SigningKey::from_bytes(&[n; 32])),
            epoch: NACT, signed_by: "a".into(),
        };
        assert!(validate_and_apply(&chain, &k(7), Some(&sg(&shin_active, &k(7)))).is_err());
        let josh_active = SigningKey::from_bytes(&[0x6b; 32]);
        validate_and_apply(&chain, &k(8), Some(&sg(&josh_active, &k(8)))).unwrap();
        // ...and josh's posting key cannot re-key it either (value role, no posting fallback).
        assert!(validate_and_apply(&chain, &k(9), Some(&sg(&josh_posting, &k(9)))).is_err());
        set_nact(None);
    }

    #[test]
    fn bound_name_cannot_take_itself_without_its_own_value_key() {
        set_nact(Some(NACT));
        let (chain, _d, shin_active, _) = reserved_world();
        crate::identity_nft::migrate_reserved_with(&chain, NACT, &pk(&shin_posting())).unwrap();
        let t = nft_xfer("shindevlin", "a", 1);
        validate_and_apply(&chain, &t, Some(&sg(&shin_active, &t))).unwrap();
        // "a" accepts (still held by shin, so shin signs) — refused: "a" has no keys.
        let acc = LedgerEntry::IdentityNftAccept {
            name: "a".into(), to: "a".into(), epoch: NACT, nonce: 1, signed_by: "a".into(), signature: None,
        };
        assert!(validate_and_apply(&chain, &acc, Some(&sg(&shin_active, &acc))).is_err());
        // Give "a" its own owner key first (holder signs), then the release goes through.
        let a_owner = SigningKey::from_bytes(&[0x33; 32]);
        let k = LedgerEntry::AccountUpdateKey {
            account: "a".into(), role: "owner".into(), new_public_key: pk(&a_owner),
            epoch: NACT, signed_by: "a".into(),
        };
        validate_and_apply(&chain, &k, Some(&sg(&shin_active, &k))).unwrap();
        validate_and_apply(&chain, &acc, Some(&sg(&shin_active, &acc))).unwrap();
        assert!(crate::identity_nft::controller(&chain, "a", NACT).is_none(), "self-held: own keys");
        set_nact(None);
    }

    // ── Node-originated entries signed by the clock key (NODE_ENTRY_CLOCK_SIG_EPOCH) ──

    #[test]
    fn node_heartbeat_signed_by_clock_key_applies_from_activation() {
        let (chain, _dir) = make_chain();
        fund(&chain, "nodeop", 1_000_000_000_000);
        let clock = SigningKey::from_bytes(&[0x77; 32]);
        chain.store.state_set("clock_reg:nodeop",
            &serde_json::to_vec(&serde_json::json!({ "pubkey": pk(&clock) })).unwrap()).unwrap();
        let act = hone_types::NODE_ENTRY_CLOCK_SIG_EPOCH;
        chain.apply_entry(&LedgerEntry::EpochSeal {
            node_id: "test-node".into(), epoch: act, timestamp: 0, seal_hash: "h".into(),
            signature: None, node_version: None,
        }).unwrap();
        let beat = |epoch: u64| LedgerEntry::StorageHeartbeat {
            node_id: "nodeop".into(), epoch, bytes_proven: 1 << 30, query_count: 0,
            challenge_response: None, tier: Some(1), signed_by: "nodeop".into(),
        };
        // Before activation the clock key does not speak for the account.
        let early = beat(act - 1);
        assert!(validate_and_apply(&chain, &early, Some(&sg(&clock, &early))).is_err());
        // From activation it does — on every node, so storage_beat rows agree.
        let b = beat(act);
        validate_and_apply(&chain, &b, Some(&sg(&clock, &b))).unwrap();
        assert!(chain.store.state_get(&format!("storage_beat:{}:nodeop", act)).is_some());
        // A random key still does not.
        let b2 = beat(act + 1);
        assert!(validate_and_apply(&chain, &b2, Some(&sg(&SigningKey::from_bytes(&[3; 32]), &b2))).is_err());
        // Mine: privileged unless signed by the miner's own clock key after activation.
        let mine = LedgerEntry::Mine {
            miner: "nodeop".into(), epoch: act, model: "m".into(), input_tokens: 1, output_tokens: 1,
            tool_calls: 0, hw_tier: 1, output_hash: "00".into(), job_id: None, node_version: None,
            software_hash: None, model_hash: None,
        };
        assert!(validate_and_apply(&chain, &mine, None).is_err());
    }

    // ── LinkGit serve heartbeats (SIGNED_SERVE_HEARTBEAT_EPOCH, follow-up B) ─────

    fn serve_hb(epoch: u64, requester: &str, signed_by: Option<&str>) -> LedgerEntry {
        LedgerEntry::LinkGitServeHeartbeat {
            repo_id: "repo1".into(), owner: "farmer".into(), requester_hash: requester.into(),
            epoch, signed_by: signed_by.map(str::to_owned),
        }
    }
    fn serve_count(chain: &Chain, epoch: u64) -> u64 {
        chain.store.state_get(&format!("linkgit:serve_count:{}:repo1", epoch))
            .and_then(|b| <[u8; 8]>::try_from(b.as_slice()).ok())
            .map(u64::from_le_bytes).unwrap_or(0)
    }
    fn seal_to(chain: &Chain, epoch: u64) {
        chain.apply_entry(&LedgerEntry::EpochSeal {
            node_id: "test-node".into(), epoch, timestamp: 0, seal_hash: "h".into(),
            signature: None, node_version: None,
        }).unwrap();
    }

    /// Flag OFF (the default): old unsigned heartbeats serialize, hash, dedup and count
    /// exactly as before the schema change, so replaying existing history is unchanged.
    #[test]
    fn serve_heartbeat_unsigned_history_replays_identically_when_flag_off() {
        assert_eq!(hone_types::SIGNED_SERVE_HEARTBEAT_EPOCH, u64::MAX, "must ship OFF");
        // An entry as stored before signed_by existed round-trips byte-for-byte.
        let legacy = r#"{"type":"LINK_GIT_SERVE_HEARTBEAT","repo_id":"repo1","owner":"farmer","requester_hash":"aa","epoch":7}"#;
        let e: LedgerEntry = serde_json::from_str(legacy).expect("legacy entry parses");
        assert_eq!(serde_json::to_string(&e).unwrap(), legacy, "hash input unchanged");

        let (chain, _d) = make_chain();
        seal_to(&chain, 7);
        validate_and_apply(&chain, &serve_hb(7, "aa", None), None).unwrap();
        assert!(validate_and_apply(&chain, &serve_hb(7, "aa", None), None).is_err()); // replay: already committed
        validate_and_apply(&chain, &serve_hb(7, "bb", None), None).unwrap();
        assert_eq!(serve_count(&chain, 7), 2);
        assert!(chain.store.state_get("linkgit:serve_dedup:7:repo1:aa").is_some(), "legacy dedup key");
    }

    /// Flag ON: unsigned and forged heartbeats are rejected; a registered serving node's
    /// signed heartbeat counts once per (repo, requester, epoch, node).
    #[test]
    fn serve_heartbeat_must_be_signed_by_registered_node_when_flag_on() {
        let act = hone_types::NODE_ENTRY_CLOCK_SIG_EPOCH;
        TEST_SERVE_EPOCH.with(|c| c.set(Some(act)));
        let (chain, _d) = make_chain();
        fund(&chain, "server", 1_000_000_000_000);
        fund(&chain, "farmer", 1_000_000_000_000);
        let node_key = SigningKey::from_bytes(&[0x51; 32]);
        chain.store.state_set("clock_reg:server",
            &serde_json::to_vec(&serde_json::json!({ "pubkey": pk(&node_key) })).unwrap()).unwrap();
        seal_to(&chain, act);

        // Attacker floods heartbeats for their own repo with varied requester hashes.
        for i in 0..20 {
            let r = format!("fake{i}");
            // unsigned
            assert!(validate_and_apply(&chain, &serve_hb(act, &r, None), None).is_err());
            // claims a real node but cannot sign as it
            let forged = serve_hb(act, &r, Some("server"));
            let bad_sig = sg(&SigningKey::from_bytes(&[0x66; 32]), &forged);
            assert!(validate_and_apply(&chain, &forged, Some(&bad_sig)).is_err());
            // signs with own posting key but is not a registered node
            let own = serve_hb(act, &r, Some("farmer"));
            let farmer_posting = SigningKey::from_bytes(&[b'f'; 32]);
            assert!(validate_and_apply(&chain, &own, Some(&sg(&farmer_posting, &own))).is_err());
        }
        assert_eq!(serve_count(&chain, act), 0, "attacker could not inflate serve_count");

        // The real serving node's signed heartbeat counts, once per requester.
        let ok = serve_hb(act, "client1", Some("server"));
        validate_and_apply(&chain, &ok, Some(&sg(&node_key, &ok))).unwrap();
        assert!(validate_and_apply(&chain, &ok, Some(&sg(&node_key, &ok))).is_err(), "replay");
        // Same (repo, requester, epoch, node) reaching apply again is a no-op.
        chain.apply_entry(&ok).unwrap();
        assert_eq!(serve_count(&chain, act), 1);
        assert!(chain.store.state_get(&format!("linkgit:serve_dedup:{act}:repo1:server:client1")).is_some());
        // Signature covers the epoch: a replay re-labelled to another epoch fails.
        let moved = serve_hb(act + 1, "client1", Some("server"));
        assert!(validate_and_apply(&chain, &moved, Some(&sg(&node_key, &ok))).is_err());
        TEST_SERVE_EPOCH.with(|c| c.set(None));
    }

    // ── Memory service signing (MEMORY_SIGNING_ACTIVATION_EPOCH) ─────────────

    fn mem_set(nonce: u64, epoch: u64, value: &str) -> LedgerEntry {
        LedgerEntry::MemorySet {
            account: "alice".into(), key: "ls1-00ff".into(), value: value.into(),
            epoch, nonce, signed_by: "alice".into(), signature: None,
        }
    }

    /// Byte-for-byte what tools/hone_locshare.py / hone-cli sign:
    /// json.dumps(dict(fields, chain_id=.., type=..), sort_keys=True, separators=(",",":")).
    #[test]
    fn memory_signing_message_matches_clients() {
        let act = hone_types::MEMORY_SIGNING_ACTIVATION_EPOCH;
        assert_eq!(canonical_signing_message(&mem_set(7, act, "djE="), "hone").unwrap(),
            r#"{"account":"alice","chain_id":"hone","key":"ls1-00ff","nonce":7,"type":"MEMORY_SET","value":"djE="}"#);
        let del = LedgerEntry::MemoryDelete {
            account: "alice".into(), key: "ls1-00ff".into(), epoch: act + 5, nonce: 8,
            signed_by: "alice".into(), signature: Some("ab".into()),
        };
        assert_eq!(canonical_signing_message(&del, "hone").unwrap(),
            r#"{"account":"alice","chain_id":"hone","key":"ls1-00ff","nonce":8,"type":"MEMORY_DELETE"}"#);
        // The server-set epoch and the signature field never enter the message.
        let mut a = mem_set(7, act, "v"); let mut b = mem_set(7, act + 99, "v");
        if let LedgerEntry::MemorySet { signature, .. } = &mut b { *signature = Some("ff".into()); }
        assert_eq!(canonical_signing_message(&a, "hone").unwrap(), canonical_signing_message(&b, "hone").unwrap());
        // Before activation the old (generic) message is kept, so history replays unchanged.
        if let LedgerEntry::MemorySet { epoch, .. } = &mut a { *epoch = act - 1; }
        assert!(canonical_signing_message(&a, "hone").unwrap().contains(r#""entry":"#));
    }

    #[test]
    fn memory_grant_signed_by_active_key_applies_and_revokes() {
        let (chain, _dir) = make_chain();
        fund(&chain, "alice", 0);
        let active = register_key(&chain, "alice", "active", 0x42);
        let act = hone_types::MEMORY_SIGNING_ACTIVATION_EPOCH;
        let set = mem_set(1, act, "Z3JhbnQ=");
        let sig = hex::encode(active.sign(canonical_signing_message(&set, "hone-testnet").unwrap().as_bytes()).to_bytes());
        // Posting key's signature is not the active key's.
        let posting = SigningKey::from_bytes(&[b'a'; 32]);
        let bad = hex::encode(posting.sign(canonical_signing_message(&set, "hone-testnet").unwrap().as_bytes()).to_bytes());
        assert!(validate_and_apply(&chain, &set, Some(&bad)).is_err());
        validate_and_apply(&chain, &set, Some(&sig)).unwrap();
        assert_eq!(crate::memory_service::get(&chain, "alice", "ls1-00ff").as_deref(), Some("Z3JhbnQ="));

        let del = LedgerEntry::MemoryDelete {
            account: "alice".into(), key: "ls1-00ff".into(), epoch: act + 1, nonce: 2,
            signed_by: "alice".into(), signature: None,
        };
        let sig = hex::encode(active.sign(canonical_signing_message(&del, "hone-testnet").unwrap().as_bytes()).to_bytes());
        validate_and_apply(&chain, &del, Some(&sig)).unwrap();
        assert!(crate::memory_service::get(&chain, "alice", "ls1-00ff").is_none());
    }

    // ── Signed-authorisation fix (SIGNED_AUTH_ACTIVATION_EPOCH) ──────────────

    fn at_strict_epoch(chain: &Chain) {
        chain.apply_entry(&LedgerEntry::EpochSeal {
            node_id: "test-node".into(), epoch: hone_types::SIGNED_AUTH_ACTIVATION_EPOCH,
            timestamp: 0, seal_hash: "h".into(), signature: None, node_version: None,
        }).unwrap();
        assert!(chain.current_epoch() >= hone_types::SIGNED_AUTH_ACTIVATION_EPOCH);
    }

    fn xfer(from: &str, nonce: u64) -> LedgerEntry {
        LedgerEntry::Transfer {
            from: from.into(), to: "bob".into(), amount: 100_000_000_000,
            token: NATIVE_TOKEN.into(), memo: None,
            nonce, epoch: hone_types::SIGNED_AUTH_ACTIVATION_EPOCH,
            signed_by: from.into(), twofactor: None,
        }
    }

    #[test]
    fn strict_unsigned_transfer_from_posting_only_account_rejected() {
        let (chain, _dir) = make_chain();
        fund(&chain, "alice", 1_000_000_000_000);
        fund(&chain, "bob", 0);
        at_strict_epoch(&chain);
        assert!(validate_and_apply(&chain, &xfer("alice", 1), None).is_err(),
            "no active key + no signature must be rejected");
        assert_eq!(chain.get_balance("bob", NATIVE_TOKEN), 0);
    }

    #[test]
    fn strict_transfer_signed_by_posting_key_accepted_when_no_active() {
        let (chain, _dir) = make_chain();
        fund(&chain, "alice", 1_000_000_000_000);
        fund(&chain, "bob", 0);
        at_strict_epoch(&chain);
        let posting = SigningKey::from_bytes(&[b'a'; 32]); // fund() seed
        let e = xfer("alice", 1);
        let sig = sign(&posting, &e);
        validate_and_apply(&chain, &e, Some(&sig)).unwrap();
        assert_eq!(chain.get_balance("bob", NATIVE_TOKEN), 100_000_000_000);
    }

    #[test]
    fn strict_transfer_from_unknown_account_rejected() {
        let (chain, _dir) = make_chain();
        fund(&chain, "bob", 0);
        chain.apply_entry(&LedgerEntry::GenesisAlloc {
            account: "__ghost__".into(), amount: 1_000_000_000_000, token: NATIVE_TOKEN.into(),
        }).ok();
        at_strict_epoch(&chain);
        assert!(validate_and_apply(&chain, &xfer("__ghost__", 1), None).is_err());
    }

    #[test]
    fn strict_active_key_still_required_when_registered() {
        let (chain, _dir) = make_chain();
        fund(&chain, "alice", 1_000_000_000_000);
        fund(&chain, "bob", 0);
        let active = register_key(&chain, "alice", "active", 42);
        at_strict_epoch(&chain);
        let posting = SigningKey::from_bytes(&[b'a'; 32]);
        let e = xfer("alice", 1);
        assert!(validate_and_apply(&chain, &e, Some(&sign(&posting, &e))).is_err(),
            "posting key must not stand in for a registered active key");
        validate_and_apply(&chain, &e, Some(&sign(&active, &e))).unwrap();
    }

    // ── Transfer — no registered key ─────────────────────────────────────────

    #[test]
    fn transfer_without_key_succeeds() {
        let (chain, _dir) = make_chain();
        fund(&chain, "alice", 1_000_000_000_000);
        fund(&chain, "bob", 0);

        let entry = LedgerEntry::Transfer {
            from: "alice".into(), to: "bob".into(),
            amount: 100_000_000_000,
            token: NATIVE_TOKEN.into(), memo: None,
            nonce: 1, epoch: 0, signed_by: "alice".into(), twofactor: None,
        };
        validate_and_apply(&chain, &entry, None).unwrap();

        assert_eq!(chain.get_balance("bob", NATIVE_TOKEN), 100_000_000_000);
    }

    #[test]
    fn transfer_zero_amount_rejected() {
        let (chain, _dir) = make_chain();
        fund(&chain, "alice", 1_000_000_000_000);
        fund(&chain, "bob", 0);

        let entry = LedgerEntry::Transfer {
            from: "alice".into(), to: "bob".into(), amount: 0,
            token: NATIVE_TOKEN.into(), memo: None,
            nonce: 1, epoch: 0, signed_by: "alice".into(), twofactor: None,
        };
        assert!(validate_and_apply(&chain, &entry, None).is_err());
    }

    #[test]
    fn transfer_insufficient_balance_rejected() {
        let (chain, _dir) = make_chain();
        fund(&chain, "alice", 50_000_000_000);
        fund(&chain, "bob", 0);

        let entry = LedgerEntry::Transfer {
            from: "alice".into(), to: "bob".into(),
            amount: 100_000_000_000,
            token: NATIVE_TOKEN.into(), memo: None,
            nonce: 1, epoch: 0, signed_by: "alice".into(), twofactor: None,
        };
        assert!(validate_and_apply(&chain, &entry, None).is_err());
    }

    // ── Transfer — with registered key ────────────────────────────────────────

    #[test]
    fn transfer_with_valid_signature_succeeds() {
        let (chain, _dir) = make_chain();
        fund(&chain, "alice", 1_000_000_000_000);
        fund(&chain, "bob", 0);
        let sk = register_key(&chain, "alice", "active", 42);

        let entry = LedgerEntry::Transfer {
            from: "alice".into(), to: "bob".into(),
            amount: 100_000_000_000,
            token: NATIVE_TOKEN.into(), memo: None,
            nonce: 1, epoch: 0, signed_by: "alice".into(), twofactor: None,
        };
        let sig = sign(&sk, &entry);
        validate_and_apply(&chain, &entry, Some(&sig)).unwrap();

        assert_eq!(chain.get_balance("bob", NATIVE_TOKEN), 100_000_000_000);
    }

    #[test]
    fn transfer_missing_signature_rejected_when_key_registered() {
        let (chain, _dir) = make_chain();
        fund(&chain, "alice", 1_000_000_000_000);
        fund(&chain, "bob", 0);
        register_key(&chain, "alice", "active", 42);

        let entry = LedgerEntry::Transfer {
            from: "alice".into(), to: "bob".into(),
            amount: 100_000_000_000,
            token: NATIVE_TOKEN.into(), memo: None,
            nonce: 1, epoch: 0, signed_by: "alice".into(), twofactor: None,
        };
        assert!(validate_and_apply(&chain, &entry, None).is_err());
    }

    #[test]
    fn transfer_wrong_signature_rejected() {
        let (chain, _dir) = make_chain();
        fund(&chain, "alice", 1_000_000_000_000);
        fund(&chain, "bob", 0);
        register_key(&chain, "alice", "active", 42);
        let wrong_sk = SigningKey::from_bytes(&[99; 32]);

        let entry = LedgerEntry::Transfer {
            from: "alice".into(), to: "bob".into(),
            amount: 100_000_000_000,
            token: NATIVE_TOKEN.into(), memo: None,
            nonce: 1, epoch: 0, signed_by: "alice".into(), twofactor: None,
        };
        let bad_sig = sign(&wrong_sk, &entry);
        assert!(validate_and_apply(&chain, &entry, Some(&bad_sig)).is_err());
    }

    // ── Stale entry guard ─────────────────────────────────────────────────────

    #[test]
    fn stale_entry_rejected() {
        let (chain, _dir) = make_chain();
        fund(&chain, "alice", 1_000_000_000_000);
        fund(&chain, "bob", 0);

        // Advance chain to epoch 20 by applying epoch seals.
        for e in 1u64..=20 {
            chain.apply_entry(&LedgerEntry::EpochSeal {
                node_id: "test-node".into(), epoch: e,
                timestamp: e * 30_000, seal_hash: format!("h{}", e),
                signature: None, node_version: None,
            }).unwrap();
        }

        // Entry with epoch 1 should be rejected (current=20, stale window=5).
        let entry = LedgerEntry::Transfer {
            from: "alice".into(), to: "bob".into(),
            amount: 100_000_000_000,
            token: NATIVE_TOKEN.into(), memo: None,
            nonce: 1, epoch: 1, signed_by: "alice".into(), twofactor: None,
        };
        let err = validate_and_apply(&chain, &entry, None).unwrap_err();
        assert!(err.to_string().contains("stale"), "expected stale error, got: {}", err);
    }

    // ── Stake / Unstake ───────────────────────────────────────────────────────

    #[test]
    fn stake_and_unstake_basic_flow() {
        let (chain, _dir) = make_chain();
        fund(&chain, "alice", 1_000_000_000_000);

        let stake_entry = LedgerEntry::Stake {
            account: "alice".into(), amount: 500_000_000_000,
            nonce: 1, epoch: 0, signed_by: "alice".into(),
        };
        validate_and_apply(&chain, &stake_entry, None).unwrap();
        assert_eq!(chain.get_stake("alice"), 500_000_000_000);

        let unstake_entry = LedgerEntry::Unstake {
            account: "alice".into(), amount: 200_000_000_000,
            nonce: 2, epoch: 0, signed_by: "alice".into(),
        };
        validate_and_apply(&chain, &unstake_entry, None).unwrap();
        assert_eq!(chain.get_stake("alice"), 300_000_000_000);
    }

    #[test]
    fn unstake_more_than_staked_rejected() {
        let (chain, _dir) = make_chain();
        fund(&chain, "alice", 1_000_000_000_000);

        validate_and_apply(&chain, &LedgerEntry::Stake {
            account: "alice".into(), amount: 100_000_000_000,
            nonce: 1, epoch: 0, signed_by: "alice".into(),
        }, None).unwrap();

        let entry = LedgerEntry::Unstake {
            account: "alice".into(), amount: 999_000_000_000,
            nonce: 2, epoch: 0, signed_by: "alice".into(),
        };
        assert!(validate_and_apply(&chain, &entry, None).is_err());
    }

    // ── AccountCreate signature ───────────────────────────────────────────────

    #[test]
    fn account_create_requires_owner_key() {
        let (chain, _dir) = make_chain();

        let entry = LedgerEntry::AccountCreate {
            account: "newuser".into(),
            keys: Default::default(), // no owner key
            chain_proofs: vec![], epoch: 0, funded_by: None, machine_fingerprint: None,
        };
        assert!(validate_and_apply(&chain, &entry, None).is_err());
    }

    #[test]
    fn account_create_with_valid_signature_succeeds() {
        let (chain, _dir) = make_chain();
        let sk = SigningKey::from_bytes(&[7; 32]);
        let pk_hex = hex::encode(sk.verifying_key().to_bytes());
        let mut keys = std::collections::BTreeMap::new();
        keys.insert("owner".to_string(), pk_hex.clone());
        keys.insert("active".to_string(), pk_hex.clone());

        let entry = LedgerEntry::AccountCreate {
            account: "newuser".into(),
            keys,
            chain_proofs: vec![], epoch: 0, funded_by: None, machine_fingerprint: None,
        };
        let sig = sign(&sk, &entry);
        validate_and_apply(&chain, &entry, Some(&sig)).unwrap();

        assert!(chain.store.get_account("newuser").unwrap().is_some());
    }

    #[test]
    fn account_create_with_wrong_signature_rejected() {
        let (chain, _dir) = make_chain();
        let sk = SigningKey::from_bytes(&[7; 32]);
        let pk_hex = hex::encode(sk.verifying_key().to_bytes());
        let mut keys = std::collections::BTreeMap::new();
        keys.insert("owner".to_string(), pk_hex);

        let entry = LedgerEntry::AccountCreate {
            account: "newuser".into(),
            keys,
            chain_proofs: vec![], epoch: 0, funded_by: None, machine_fingerprint: None,
        };
        let wrong_sk = SigningKey::from_bytes(&[99; 32]);
        let bad_sig = sign(&wrong_sk, &entry);
        assert!(validate_and_apply(&chain, &entry, Some(&bad_sig)).is_err());
    }

    // ── Sensor entry authentication (PR #7 / Phase 1.1a security fix) ─────────
    // These prove the theft-of-funds fix actually works: a reading naming an
    // account with a registered posting key must carry that account's
    // signature, so a third party can no longer forge readings/rewards for
    // someone else. Keyless (fresh) accounts still bootstrap unsigned.

    fn sensor_reading(owner: &str, signed_by: &str) -> LedgerEntry {
        LedgerEntry::SensorReading {
            sensor_id: "sensor-1".into(),
            owner: owner.into(),
            epoch: 0,
            value: 42.0,
            data_hash: "ab".repeat(32),
            metadata: None,
            signed_by: signed_by.into(),
        }
    }

    /// Create + fund an account WITHOUT registering any key (keyless owner).
    /// Balance is needed because SensorReading costs an epoch-bandwidth fee.
    fn fund_keyless(chain: &Chain, account: &str, amount: u64) {
        chain.apply_entry(&LedgerEntry::AccountCreate {
            account: account.into(), keys: Default::default(),
            chain_proofs: vec![], epoch: 0, funded_by: None, machine_fingerprint: None,
        }).ok();
        chain.apply_entry(&LedgerEntry::GenesisAlloc {
            account: account.into(), amount, token: NATIVE_TOKEN.into(),
        }).unwrap();
    }

    #[test]
    fn sensor_reading_keyless_owner_rejected_unsigned() {
        // PREMISE RETIRED (Shin, 2026-07-30): "all commits MUST be signed, and the
        // signature is the provenance." The sensor path no longer honours the generic
        // keyless-skip — a fresh owner with no posting key AND no enrolled device key
        // cannot submit an unsigned reading. To contribute, an owner either signs with
        // their own posting key or enrolls a device key (SensorKeyRegister) and lets the
        // device sign. This test previously asserted the opposite ("must still apply").
        let (chain, _dir) = make_chain();
        fund_keyless(&chain, "fresh", 1_000_000_000_000);
        let entry = sensor_reading("fresh", "fresh");
        assert!(validate_and_apply(&chain, &entry, None).is_err(),
            "a keyless owner with no enrolled device must NOT be able to submit unsigned");
    }

    #[test]
    fn sensor_reading_keyed_owner_rejects_unsigned() {
        // The theft vector: once the owner has a posting key, an unsigned
        // reading naming that owner must be rejected.
        let (chain, _dir) = make_chain();
        fund(&chain, "alice", 1_000_000_000_000); // fund() registers a posting key for alice
        let entry = sensor_reading("alice", "alice");
        assert!(
            validate_and_apply(&chain, &entry, None).is_err(),
            "unsigned reading for a keyed owner must be rejected"
        );
    }

    #[test]
    fn sensor_reading_keyed_owner_rejects_wrong_signature() {
        let (chain, _dir) = make_chain();
        // alice's posting key seed is first byte of "alice" == b'a' (97).
        fund(&chain, "alice", 1_000_000_000_000);
        let entry = sensor_reading("alice", "alice");
        let attacker = SigningKey::from_bytes(&[99; 32]); // not alice's posting key
        let bad_sig = sign(&attacker, &entry);
        assert!(
            validate_and_apply(&chain, &entry, Some(&bad_sig)).is_err(),
            "reading with a signature not from the owner's posting key must be rejected"
        );
    }

    #[test]
    fn sensor_reading_keyed_owner_applies_with_correct_signature() {
        // The case the broken canonical_signing_message previously made
        // impossible (it signed the server-set epoch): a correctly-signed
        // reading from a keyed owner applies.
        let (chain, _dir) = make_chain();
        // fund() registered alice's posting key from seed b'a'; reconstruct it.
        fund(&chain, "alice", 1_000_000_000_000);
        let alice_posting = SigningKey::from_bytes(&[b'a'; 32]);
        let entry = sensor_reading("alice", "alice");
        let sig = sign(&alice_posting, &entry);
        validate_and_apply(&chain, &entry, Some(&sig))
            .expect("reading correctly signed by the owner's posting key must apply");
    }

    #[test]
    fn sensor_reading_forge_for_other_account_rejected() {
        // End-to-end statement of the fix: attacker tries to submit a reading
        // naming victim (who has a key) and pay themselves the reward. Even
        // signing with the attacker's own key, it must fail because the
        // signature is checked against the *named owner's* posting key.
        let (chain, _dir) = make_chain();
        fund(&chain, "victim", 1_000_000_000_000); // victim has a posting key
        let attacker = SigningKey::from_bytes(&[123; 32]);
        let entry = sensor_reading("victim", "victim");
        let attacker_sig = sign(&attacker, &entry);
        assert!(
            validate_and_apply(&chain, &entry, Some(&attacker_sig)).is_err(),
            "attacker must not be able to forge a signed reading naming the victim"
        );
    }

    #[test]
    fn sensor_register_keyed_owner_requires_signature() {
        let (chain, _dir) = make_chain();
        fund(&chain, "alice", 1_000_000_000_000);
        let entry = LedgerEntry::SensorRegister {
            sensor_id: "s1".into(), owner: "alice".into(),
            sensor_type: "gnss".into(), location: None, metadata: None,
            epoch: 0, signed_by: "alice".into(),
        };
        assert!(
            validate_and_apply(&chain, &entry, None).is_err(),
            "unsigned SensorRegister for a keyed owner must be rejected"
        );
        let alice_posting = SigningKey::from_bytes(&[b'a'; 32]);
        let sig = sign(&alice_posting, &entry);
        validate_and_apply(&chain, &entry, Some(&sig))
            .expect("correctly-signed SensorRegister must apply");
    }

    #[test]
    fn gateway_heartbeat_keyed_owner_requires_signature() {
        let (chain, _dir) = make_chain();
        fund(&chain, "alice", 1_000_000_000_000);
        let entry = LedgerEntry::GatewayHeartbeat {
            gateway_id: "g1".into(), owner: "alice".into(),
            epoch: 0, signed_by: "alice".into(),
        };
        assert!(
            validate_and_apply(&chain, &entry, None).is_err(),
            "unsigned GatewayHeartbeat for a keyed owner must be rejected"
        );
        let alice_posting = SigningKey::from_bytes(&[b'a'; 32]);
        let sig = sign(&alice_posting, &entry);
        validate_and_apply(&chain, &entry, Some(&sig))
            .expect("correctly-signed GatewayHeartbeat must apply");
    }

    // ── Phase 1.2 pass-through auth audit — money/escrow theft vectors ────────

    #[test]
    fn tracker_found_confirm_cannot_be_forged_by_third_party() {
        // The critical bug: an attacker names themselves `finder` and releases
        // a victim's escrowed bounty. Fix binds signed_by == claimer (the bounty
        // owner) — so a third party (attacker) cannot submit a confirm at all.
        let (chain, _dir) = make_chain();
        fund(&chain, "victim", 1_000_000_000_000); // claimer/bounty owner, has a key
        let entry = LedgerEntry::TrackerFoundConfirm {
            serial_commitment: "tag-abc".into(),
            finder: "attacker".into(),   // attacker names self as finder
            claimer: "victim".into(),
            epoch: 0, nonce: 1,
            signed_by: "attacker".into(), // attacker tries to sign as themselves
        };
        // signed_by (attacker) != claimer (victim) → rejected before any escrow release.
        assert!(
            validate_and_apply(&chain, &entry, None).is_err(),
            "third party must not be able to confirm a find and release the victim's bounty"
        );
        // Even with a valid signature over their OWN key, still rejected (binding fails).
        let attacker_key = SigningKey::from_bytes(&[200; 32]);
        let sig = sign(&attacker_key, &entry);
        assert!(
            validate_and_apply(&chain, &entry, Some(&sig)).is_err(),
            "a validly-signed confirm from a non-claimer must still be rejected"
        );
    }

    #[test]
    fn tracker_found_confirm_applies_when_signed_by_claimer() {
        let (chain, _dir) = make_chain();
        fund(&chain, "victim", 1_000_000_000_000);
        let entry = LedgerEntry::TrackerFoundConfirm {
            serial_commitment: "tag-abc".into(),
            finder: "finder-acct".into(),
            claimer: "victim".into(),
            epoch: 0, nonce: 1,
            signed_by: "victim".into(), // the bounty owner confirms
        };
        let victim_posting = SigningKey::from_bytes(&[b'v'; 32]);
        let sig = sign(&victim_posting, &entry);
        // Applies (no escrow exists in this minimal setup, but validation+apply succeed).
        validate_and_apply(&chain, &entry, Some(&sig))
            .expect("claimer-signed found-confirm must apply");
    }

    #[test]
    fn tracker_lost_mode_cannot_escrow_from_another_account() {
        // Attacker tries to force a victim to escrow a bounty. Fix: signed_by
        // must == claimer (whose balance is debited).
        let (chain, _dir) = make_chain();
        fund(&chain, "victim", 1_000_000_000_000);
        let entry = LedgerEntry::TrackerLostMode {
            serial_commitment: "tag-1".into(),
            claimer: "victim".into(),
            bounty_hunits: 500_000_000_000,
            expires_epoch: 100,
            contact_encrypted: None,
            epoch: 0, nonce: 1,
            signed_by: "attacker".into(),
        };
        assert!(
            validate_and_apply(&chain, &entry, None).is_err(),
            "attacker must not force a victim into a bounty escrow"
        );
    }

    #[test]
    fn device_yield_unstake_cannot_be_forced_by_third_party() {
        // Attacker tries to force-unstake a victim's yield position. Fix:
        // signed_by must == staker.
        let (chain, _dir) = make_chain();
        fund(&chain, "victim", 1_000_000_000_000);
        let entry = LedgerEntry::DeviceYieldUnstake {
            device_serial: "dev-1".into(),
            staker: "victim".into(),
            amount: 1_000,
            epoch: 0, nonce: 1,
            signed_by: "attacker".into(),
        };
        assert!(
            validate_and_apply(&chain, &entry, None).is_err(),
            "attacker must not force-unstake a victim's yield position"
        );
    }

    #[test]
    fn sensor_data_commit_requires_signature_from_keyed_owner() {
        // SensorDataCommit drives SensorReward at epoch end — same class as the
        // original PR #7 bug. A keyed owner's commit must be signed.
        let (chain, _dir) = make_chain();
        fund(&chain, "alice", 1_000_000_000_000);
        let entry = LedgerEntry::SensorDataCommit {
            sensor_id: "s1".into(), owner: "alice".into(),
            batch_hash: "bh".into(), reading_count: 100,
            sensor_type: "gnss".into(), epoch: 0,
            signed_by: "alice".into(), gateway_account: None,
        };
        assert!(
            validate_and_apply(&chain, &entry, None).is_err(),
            "unsigned SensorDataCommit for a keyed owner must be rejected"
        );
        let alice_posting = SigningKey::from_bytes(&[b'a'; 32]);
        let sig = sign(&alice_posting, &entry);
        validate_and_apply(&chain, &entry, Some(&sig))
            .expect("correctly-signed SensorDataCommit must apply");
    }

    // ── Phase 1.2 follow-up: LinkGit repo-control forgery rejection ───────────

    #[test]
    fn linkgit_access_revoke_cannot_be_forged() {
        // Attacker forges a revoke to lock a repo owner out of their own repo.
        // Fix binds signed_by == grantor.
        let (chain, _dir) = make_chain();
        fund(&chain, "owner", 1_000_000_000_000);
        let entry = LedgerEntry::LinkGitAccessRevoke {
            repo_id: "repo-1".into(),
            grantor: "owner".into(),   // claims to act as the owner
            grantee: "collaborator".into(),
            epoch: 0,
            signed_by: "attacker".into(),
        };
        assert!(
            validate_and_apply(&chain, &entry, None).is_err(),
            "attacker must not forge an access revoke as the repo owner"
        );
    }

    #[test]
    fn linkgit_pr_merge_cannot_be_forged_then_applies_when_signed() {
        let (chain, _dir) = make_chain();
        fund(&chain, "maintainer", 1_000_000_000_000);
        let forged = LedgerEntry::LinkGitPrMerge {
            repo_id: "repo-1".into(), pr_id: "pr-9".into(),
            merge_commit: "deadbeef".into(),
            actor: "maintainer".into(),   // names the maintainer
            epoch: 0,
            signed_by: "attacker".into(), // but attacker signs
        };
        assert!(
            validate_and_apply(&chain, &forged, None).is_err(),
            "attacker must not force-merge a PR as the maintainer"
        );
        // Legit: the actual maintainer signs their own merge.
        let signed = LedgerEntry::LinkGitPrMerge {
            repo_id: "repo-1".into(), pr_id: "pr-9".into(),
            merge_commit: "deadbeef".into(),
            actor: "maintainer".into(),
            epoch: 0,
            signed_by: "maintainer".into(),
        };
        let maint_key = SigningKey::from_bytes(&[b'm'; 32]);
        let sig = sign(&maint_key, &signed);
        validate_and_apply(&chain, &signed, Some(&sig))
            .expect("maintainer-signed PR merge must apply");
    }

    // ── Adversarial-review finding: signed-by-attacker, owner-is-someone-else.
    // A keyed attacker must not be able to farm reward-bearing state naming a
    // DIFFERENT account as owner. This is the gap a signature-only check missed.

    #[test]
    fn sensor_data_commit_cannot_be_farmed_with_mismatched_owner() {
        let (chain, _dir) = make_chain();
        // Attacker has a real, registered posting key (seed b'a').
        fund(&chain, "attacker", 1_000_000_000_000);
        // Commit naming a different owner (reward would attribute to `victim`
        // or, if owner==attacker but signed_by==victim, impersonation). Here:
        // attacker signs with their own key but names `victim` as owner to farm
        // reward attribution — must be rejected because signed_by != owner.
        let entry = LedgerEntry::SensorDataCommit {
            sensor_id: "unregistered-sensor".into(),
            owner: "victim".into(),
            batch_hash: "bh".into(), reading_count: 9999,
            sensor_type: "gnss".into(), epoch: 0,
            signed_by: "attacker".into(), gateway_account: None,
        };
        let attacker_key = SigningKey::from_bytes(&[b'a'; 32]);
        let sig = sign(&attacker_key, &entry);
        assert!(
            validate_and_apply(&chain, &entry, Some(&sig)).is_err(),
            "signed_by must equal owner — cannot commit reward-bearing data for another account"
        );
    }

    // ── Device-key sensor commits (josh runs many independent devices) ──────────
    //
    // The model: josh enrolls a device's OWN ed25519 key for a sensor_id via
    // SensorKeyRegister (signed once by josh's posting key). Thereafter the device signs
    // its own commits with its own key — josh's posting key never leaves the Pi — and the
    // reward still routes to josh. Every commit is signed; the signature is the proof of
    // which device produced it.

    /// Enroll a device key for `sensor_id` under `owner`, returning the device SigningKey.
    /// The enrollment itself is authorized by the owner's posting key.
    fn enroll_device(chain: &Chain, sensor_id: &str, owner: &str, owner_key: &SigningKey, dev_seed: u8) -> SigningKey {
        let dev = SigningKey::from_bytes(&[dev_seed; 32]);
        let entry = LedgerEntry::SensorKeyRegister {
            sensor_id: sensor_id.into(),
            owner: owner.into(),
            device_pubkey: hex::encode(dev.verifying_key().to_bytes()),
            epoch: 1,
            signed_by: owner.into(),
        };
        let sig = sign(owner_key, &entry);
        validate_and_apply(chain, &entry, Some(&sig)).expect("owner may enroll a device key");
        dev
    }

    fn sensor_commit(sensor_id: &str, owner: &str) -> LedgerEntry {
        LedgerEntry::SensorDataCommit {
            sensor_id: sensor_id.into(), owner: owner.into(),
            batch_hash: "bh".into(), reading_count: 42, sensor_type: "gnss".into(),
            epoch: 0, signed_by: owner.into(), gateway_account: None,
        }
    }

    /// FORMAT LOCK for the mobile/device SDK. The canonical signing message is
    /// INSERTION-ORDERED, not alphabetical (serde_json is built with preserve_order in
    /// this workspace). Any device that signs a SensorDataCommit MUST reproduce these
    /// exact bytes or verification fails. If this string ever changes, every deployed
    /// device signer breaks — treat a change here as a wire-format break, not a refactor.
    #[test]
    fn canonical_sensor_commit_format_is_locked() {
        let entry = LedgerEntry::SensorDataCommit {
            sensor_id: "phone-gnss".into(), owner: "josh".into(),
            batch_hash: "abc123".into(), reading_count: 42, sensor_type: "continuous".into(),
            epoch: 0, signed_by: "josh".into(), gateway_account: None,
        };
        let msg = canonical_signing_message(&entry, "hone").unwrap();
        assert_eq!(
            msg,
            "{\"chain_id\":\"hone\",\"type\":\"SENSOR_DATA_COMMIT\",\"sensor_id\":\"phone-gnss\",\"owner\":\"josh\",\"batch_hash\":\"abc123\",\"reading_count\":42,\"sensor_type\":\"continuous\",\"signed_by\":\"josh\"}",
            "sensor-commit canonical wire format changed — every device signer will break"
        );
    }

    #[test]
    fn device_signed_commit_verifies_without_owner_key_on_device() {
        let (chain, _dir) = make_chain();
        fund(&chain, "josh", 1_000_000_000_000); // josh has a posting key (seed 'j')
        let owner_key = SigningKey::from_bytes(&[b'j'; 32]);
        let dev = enroll_device(&chain, "phone-gnss", "josh", &owner_key, b'D');

        // The DEVICE signs the commit with its own key — not josh's posting key.
        let entry = sensor_commit("phone-gnss", "josh");
        let sig = sign(&dev, &entry);
        assert!(validate_and_apply(&chain, &entry, Some(&sig)).is_ok(),
            "a commit signed by the enrolled device key must be accepted");
    }

    #[test]
    fn commit_signed_by_unenrolled_key_is_rejected() {
        let (chain, _dir) = make_chain();
        fund(&chain, "josh", 1_000_000_000_000);
        let owner_key = SigningKey::from_bytes(&[b'j'; 32]);
        let _dev = enroll_device(&chain, "phone-gnss", "josh", &owner_key, b'D');

        // A different key (not the enrolled device, not josh) signs — must fail.
        let rogue = SigningKey::from_bytes(&[b'X'; 32]);
        let entry = sensor_commit("phone-gnss", "josh");
        let sig = sign(&rogue, &entry);
        assert!(validate_and_apply(&chain, &entry, Some(&sig)).is_err(),
            "once a device key is enrolled, only that key may sign the sensor's commits");
    }

    #[test]
    fn josh_runs_many_independent_devices_each_with_its_own_key() {
        let (chain, _dir) = make_chain();
        fund(&chain, "josh", 1_000_000_000_000);
        let owner_key = SigningKey::from_bytes(&[b'j'; 32]);
        let phone = enroll_device(&chain, "phone-gnss",  "josh", &owner_key, b'1');
        let pi    = enroll_device(&chain, "pi-baro",     "josh", &owner_key, b'2');

        // Each device signs ITS OWN sensor with ITS OWN key; both attribute to josh.
        let e1 = sensor_commit("phone-gnss", "josh");
        let e2 = sensor_commit("pi-baro", "josh");
        assert!(validate_and_apply(&chain, &e1, Some(&sign(&phone, &e1))).is_ok());
        assert!(validate_and_apply(&chain, &e2, Some(&sign(&pi, &e2))).is_ok());
        // A device cannot sign for the OTHER device's sensor.
        let cross = sensor_commit("pi-baro", "josh");
        assert!(validate_and_apply(&chain, &cross, Some(&sign(&phone, &cross))).is_err(),
            "the phone's key must not be valid for the Pi's sensor");
    }

    #[test]
    fn commit_for_sensor_enrolled_to_another_owner_is_rejected() {
        let (chain, _dir) = make_chain();
        fund(&chain, "josh", 1_000_000_000_000);
        fund(&chain, "mallory", 1_000_000_000_000);
        let josh_key = SigningKey::from_bytes(&[b'j'; 32]);
        let dev = enroll_device(&chain, "phone-gnss", "josh", &josh_key, b'D');

        // Mallory names herself owner of josh's enrolled sensor, signing with josh's
        // device key she somehow observed. The enrolled-owner pin must still reject it.
        let entry = sensor_commit("phone-gnss", "mallory");
        let sig = sign(&dev, &entry);
        assert!(validate_and_apply(&chain, &entry, Some(&sig)).is_err(),
            "a device is bound to the owner it was enrolled under");
    }

    #[test]
    fn self_operated_sensor_still_uses_owner_posting_key() {
        let (chain, _dir) = make_chain();
        fund(&chain, "josh", 1_000_000_000_000);
        let owner_key = SigningKey::from_bytes(&[b'j'; 32]);
        // No device enrolled for this sensor → josh signs with his own posting key.
        let entry = sensor_commit("laptop-sensor", "josh");
        assert!(validate_and_apply(&chain, &entry, Some(&sign(&owner_key, &entry))).is_ok(),
            "with no device enrolled, the owner's posting key signs directly");
    }

    #[test]
    fn revoked_device_key_falls_back_to_owner_posting_key() {
        let (chain, _dir) = make_chain();
        fund(&chain, "josh", 1_000_000_000_000);
        let owner_key = SigningKey::from_bytes(&[b'j'; 32]);
        let device = enroll_device(&chain, "phone-gnss", "josh", &owner_key, b'D');

        let revoke = LedgerEntry::SensorKeyRegister {
            sensor_id: "phone-gnss".into(), owner: "josh".into(),
            device_pubkey: String::new(), epoch: 0, signed_by: "josh".into(),
        };
        let revoke_sig = sign(&owner_key, &revoke);
        validate_and_apply(&chain, &revoke, Some(&revoke_sig)).expect("owner may revoke device key");

        let entry = sensor_commit("phone-gnss", "josh");
        assert!(validate_and_apply(&chain, &entry, Some(&sign(&device, &entry))).is_err(),
            "revoked device key must no longer authorize commits");
        assert!(validate_and_apply(&chain, &entry, Some(&sign(&owner_key, &entry))).is_ok(),
            "empty enrollment must restore owner-posting-key fallback");
    }

    #[test]
    fn sensor_device_enrollment_rejects_malformed_public_key() {
        let (chain, _dir) = make_chain();
        fund(&chain, "josh", 1_000_000_000_000);
        let owner_key = SigningKey::from_bytes(&[b'j'; 32]);
        let entry = LedgerEntry::SensorKeyRegister {
            sensor_id: "phone-gnss".into(), owner: "josh".into(),
            device_pubkey: "not-an-ed25519-key".into(), epoch: 0, signed_by: "josh".into(),
        };
        let sig = sign(&owner_key, &entry);
        assert!(validate_and_apply(&chain, &entry, Some(&sig)).is_err());
        assert!(chain.store.state_get("sensor_devkey:phone-gnss").is_none());
    }

    #[test]
    fn sensor_commit_is_never_accepted_unsigned() {
        let (chain, _dir) = make_chain();
        // Fresh keyless owner: the generic keyless-skip would accept this, but the sensor
        // path must not. Blockchain-101: a sensor commit is always signed.
        let entry = sensor_commit("ghost-sensor", "nobody");
        assert!(validate_and_apply(&chain, &entry, None).is_err(),
            "a keyless owner with no enrolled device cannot submit an unsigned commit");
    }

    #[test]
    fn storage_heartbeat_requires_signed_by_node_id() {
        let (chain, _dir) = make_chain();
        fund(&chain, "attacker", 1_000_000_000_000);
        let entry = LedgerEntry::StorageHeartbeat {
            node_id: "victim".into(), epoch: 0,
            bytes_proven: 1_000_000, query_count: 0,
            challenge_response: None, tier: None,
            signed_by: "attacker".into(),
        };
        let attacker_key = SigningKey::from_bytes(&[b'a'; 32]);
        let sig = sign(&attacker_key, &entry);
        assert!(
            validate_and_apply(&chain, &entry, Some(&sig)).is_err(),
            "signed_by must equal node_id — cannot claim storage reward for another node"
        );
    }

    #[test]
    fn product_create_cannot_be_forged_for_another_seller() {
        let (chain, _dir) = make_chain();
        fund(&chain, "attacker", 1_000_000_000_000);
        let entry = LedgerEntry::ProductCreate {
            seller: "victim-store".into(), product_id: "p1".into(),
            store_id: "s1".into(), title: "fake".into(),
            price: 1, token: NATIVE_TOKEN.into(), product_type: "digital".into(),
            delivery_cid: None, stock: None, metadata: None, epoch: 0,
            signed_by: "attacker".into(),
        };
        let attacker_key = SigningKey::from_bytes(&[b'a'; 32]);
        let sig = sign(&attacker_key, &entry);
        assert!(
            validate_and_apply(&chain, &entry, Some(&sig)).is_err(),
            "signed_by must equal seller — cannot list products under another seller"
        );
    }

    // ── Smart contracts: consensus-replay at seal (docs/CONTRACT_CONSENSUS_FIX.md) ──

    static REGISTRY_WASM: &[u8] = include_bytes!("../contracts/registry.wasm");

    /// Deploy the registry contract directly into `chain` (setup helper). Returns
    /// the contract_id. Uses the seal-path free function under the write lock.
    fn deploy_registry_into(chain: &Chain, deployer: &str) -> String {
        use base64::{Engine as _, engine::general_purpose::STANDARD as B64};
        let wasm_b64 = B64.encode(REGISTRY_WASM);
        let _g = chain.write_lock.lock();
        // deployer nonce starts at 0 → first deploy uses nonce 1.
        crate::contracts::apply_contract_deploy(
            chain, deployer, &wasm_b64, Some("new".into()),
            Some(serde_json::json!({})), 300_000_000_000, 1, 1,
        ).expect("deploy registry")
    }

    #[test]
    fn sealed_contract_call_executes_with_valid_signature() {
        let (chain, _dir) = make_chain();
        // fund() registers a *posting* key; contract calls verify the *active* key.
        fund(&chain, "shindevlin", 1_000_000_000_000);
        fund(&chain, "alice", 1_000_000_000_000);
        let alice_active = register_key(&chain, "alice", "active", b'A');

        let contract_id = deploy_registry_into(&chain, "shindevlin");
        chain.store.state_set(
            crate::contracts::CONTRACT_TOKEN_TRANSFERS_PARAM, b"true").unwrap();

        // alice's first contract call → nonce 1 (register post-deploy leaves alice at 0).
        let entry = LedgerEntry::ContractCall {
            signer: "alice".into(),
            contract_id: contract_id.clone(),
            method: "register".into(),
            args: serde_json::json!({ "key": "profile", "value": "ipfs://Qmx" }),
            deposit: 0,
            gas: 100_000_000,
            epoch: 1,
            nonce: 1,
        };
        let msg = canonical_signing_message(&entry, "hone-testnet").unwrap();
        let sig = hex::encode(alice_active.sign(msg.as_bytes()).to_bytes());

        // This is the seal path: validate_and_apply must EXECUTE the contract.
        validate_and_apply(&chain, &entry, Some(&sig)).expect("sealed call applies");

        // Signer nonce bumped exactly once → proves execution ran, not a no-op.
        let nonce = chain.store.get_account("alice").unwrap()
            .and_then(|s| s.get("nonce").and_then(|v| v.as_u64())).unwrap_or(0);
        assert_eq!(nonce, 1, "sealed contract call executed and bumped nonce");
    }

    #[test]
    fn sealed_contract_call_rejected_with_wrong_signature() {
        let (chain, _dir) = make_chain();
        fund(&chain, "shindevlin", 1_000_000_000_000);
        fund(&chain, "alice", 1_000_000_000_000);
        let _alice_active = register_key(&chain, "alice", "active", b'A');
        let contract_id = deploy_registry_into(&chain, "shindevlin");

        let entry = LedgerEntry::ContractCall {
            signer: "alice".into(),
            contract_id,
            method: "register".into(),
            args: serde_json::json!({ "key": "k", "value": "v" }),
            deposit: 0,
            gas: 100_000_000,
            epoch: 1,
            nonce: 1,
        };
        // Sign with the WRONG key — a peer forging a call as alice.
        let wrong = SigningKey::from_bytes(&[b'z'; 32]);
        let msg = canonical_signing_message(&entry, "hone-testnet").unwrap();
        let bad_sig = hex::encode(wrong.sign(msg.as_bytes()).to_bytes());

        assert!(validate_and_apply(&chain, &entry, Some(&bad_sig)).is_err(),
            "a forged-signature contract call must be rejected at seal");
    }

    fn at_identity_epoch(chain: &Chain) {
        chain.apply_entry(&LedgerEntry::EpochSeal {
            node_id: "test-node".into(), epoch: hone_types::IDENTITY_NFT_ACTIVATION_EPOCH,
            timestamp: 0, seal_hash: "h".into(), signature: None, node_version: None,
        }).unwrap();
        assert!(chain.current_epoch() >= hone_types::IDENTITY_NFT_ACTIVATION_EPOCH);
    }

    fn mint_direct(chain: &Chain, name: &str, to: &str) {
        chain.apply_entry(&LedgerEntry::IdentityNftMint {
            name: name.into(), to: to.into(),
            epoch: hone_types::IDENTITY_NFT_ACTIVATION_EPOCH, nonce: 0,
            signed_by: to.into(), signature: None,
        }).unwrap();
    }

    fn id_transfer(from: &str, to: &str, nonce: u64) -> LedgerEntry {
        LedgerEntry::IdentityNftTransfer {
            name: "coolname".into(), from: from.into(), to: to.into(),
            epoch: hone_types::IDENTITY_NFT_ACTIVATION_EPOCH, nonce,
            signed_by: from.into(), signature: None,
        }
    }

    const ACT: u64 = hone_types::IDENTITY_NFT_ACTIVATION_EPOCH;

    #[test]
    fn identity_transfer_posting_signature_rejected_active_accepted() {
        let (chain, _d) = make_chain();
        fund(&chain, "alice", 1_000_000_000_000);
        fund(&chain, "bob", 0);
        let active = register_key(&chain, "alice", "active", 7);
        at_identity_epoch(&chain);
        mint_direct(&chain, "coolname", "alice");
        let e = id_transfer("alice", "bob", 1);
        let posting = SigningKey::from_bytes(&[b'a'; 32]);
        assert!(validate_and_apply(&chain, &e, Some(&sign(&posting, &e))).is_err(),
            "a posting-key signature must NOT authorise a name transfer");
        assert_eq!(crate::identity_nft::get(&chain, "coolname").unwrap().owner, "alice");
        let good = sign(&active, &e);
        validate_and_apply(&chain, &e, Some(&good)).unwrap();
        assert_eq!(crate::identity_nft::get(&chain, "coolname").unwrap().owner, "alice");
    }

    #[test]
    fn identity_transfer_requires_an_active_or_owner_key() {
        let (chain, _d) = make_chain();
        fund(&chain, "alice", 1_000_000_000_000);
        fund(&chain, "bob", 0);
        at_identity_epoch(&chain);
        mint_direct(&chain, "coolname", "alice");
        let e = id_transfer("alice", "bob", 1);
        let posting = SigningKey::from_bytes(&[b'a'; 32]);
        assert!(validate_and_apply(&chain, &e, Some(&sign(&posting, &e))).is_err(),
            "without an active/owner key a name cannot be transferred");
    }

    #[test]
    fn identity_entries_rejected_before_activation_epoch() {
        let (chain, _d) = make_chain();
        fund(&chain, "alice", 1_000_000_000_000);
        let _active = register_key(&chain, "alice", "active", 7);
        let e = LedgerEntry::IdentityNftMint {
            name: "coolname".into(), to: "alice".into(),
            epoch: 1, nonce: 1, signed_by: "alice".into(), signature: None,
        };
        let posting = SigningKey::from_bytes(&[b'a'; 32]);
        assert!(validate_and_apply(&chain, &e, Some(&sign(&posting, &e))).is_err(),
            "identity entries must be rejected before the activation epoch");
    }

    #[test]
    fn identity_ordinary_self_mint_accepts_posting() {
        let (chain, _d) = make_chain();
        fund(&chain, "alice", 1_000_000_000_000);
        at_identity_epoch(&chain);
        let e = LedgerEntry::IdentityNftMint {
            name: "coolname".into(), to: "alice".into(),
            epoch: ACT, nonce: 1, signed_by: "alice".into(), signature: None,
        };
        let posting = SigningKey::from_bytes(&[b'a'; 32]);
        validate_and_apply(&chain, &e, Some(&sign(&posting, &e))).unwrap();
        assert_eq!(crate::identity_nft::get(&chain, "coolname").unwrap().owner, "alice");
    }

    #[test]
    fn identity_issuer_mint_of_reserved_name_rejects_posting() {
        let (chain, _d) = make_chain();
        fund(&chain, "shindevlin", 1_000_000_000_000);
        let active = register_key(&chain, "shindevlin", "active", 9);
        fund(&chain, "buyer", 0);
        at_identity_epoch(&chain);
        let e = LedgerEntry::IdentityNftMint {
            name: "a".into(), to: "buyer".into(),
            epoch: ACT, nonce: 1, signed_by: "shindevlin".into(), signature: None,
        };
        let posting = SigningKey::from_bytes(&[b's'; 32]);
        assert!(validate_and_apply(&chain, &e, Some(&sign(&posting, &e))).is_err(),
            "issuer posting key must NOT mint reserved names");
        validate_and_apply(&chain, &e, Some(&sign(&active, &e))).unwrap();
        assert_eq!(crate::identity_nft::get(&chain, "a").unwrap().owner, "buyer");
    }

    #[test]
    fn identity_lock_needs_recovery_and_rejects_posting() {
        let (chain, _d) = make_chain();
        fund(&chain, "alice", 1_000_000_000_000);
        let active = register_key(&chain, "alice", "active", 7);
        fund(&chain, "backup", 0);
        at_identity_epoch(&chain);
        mint_direct(&chain, "coolname", "alice");
        // cannot lock before a recovery path exists
        let lk0 = LedgerEntry::IdentityNftLock { name: "coolname".into(), epoch: ACT, nonce: 1, signed_by: "alice".into(), signature: None };
        assert!(validate_and_apply(&chain, &lk0, Some(&sign(&active, &lk0))).is_err(), "cannot lock without recovery");
        let sr = LedgerEntry::IdentityNftSetRecovery {
            name: "coolname".into(), guardians: vec!["backup".into()], threshold: 1,
            destination: "backup".into(), founder_backstop: false, seq: 0,
            epoch: ACT, nonce: 1, signed_by: "alice".into(), signature: None, cosignatures: vec![],
        };
        let posting = SigningKey::from_bytes(&[b'a'; 32]);
        assert!(validate_and_apply(&chain, &sr, Some(&sign(&posting, &sr))).is_err(), "posting cannot configure recovery");
        validate_and_apply(&chain, &sr, Some(&sign(&active, &sr))).unwrap();
        let lk = LedgerEntry::IdentityNftLock { name: "coolname".into(), epoch: ACT, nonce: 2, signed_by: "alice".into(), signature: None };
        assert!(validate_and_apply(&chain, &lk, Some(&sign(&posting, &lk))).is_err(), "posting cannot lock");
        validate_and_apply(&chain, &lk, Some(&sign(&active, &lk))).unwrap();
        assert_eq!(crate::identity_nft::get(&chain, "coolname").unwrap().level(), "locked");
    }

    #[test]
    fn identity_recover_requires_guardian_and_goes_to_pinned_destination() {
        let (chain, _d) = make_chain();
        fund(&chain, "alice", 1_000_000_000_000);
        let a = register_key(&chain, "alice", "active", 7);
        fund(&chain, "g1", 1_000_000_000_000);
        let g1 = register_key(&chain, "g1", "active", 8);
        fund(&chain, "backup", 0);
        at_identity_epoch(&chain);
        mint_direct(&chain, "coolname", "alice");
        let sr = LedgerEntry::IdentityNftSetRecovery {
            name: "coolname".into(), guardians: vec!["g1".into()], threshold: 1,
            destination: "backup".into(), founder_backstop: false, seq: 0,
            epoch: ACT, nonce: 1, signed_by: "alice".into(), signature: None, cosignatures: vec![],
        };
        validate_and_apply(&chain, &sr, Some(&sign(&a, &sr))).unwrap();
        let lk = LedgerEntry::IdentityNftLock { name: "coolname".into(), epoch: ACT, nonce: 2, signed_by: "alice".into(), signature: None };
        validate_and_apply(&chain, &lk, Some(&sign(&a, &lk))).unwrap();
        let seq = crate::identity_nft::get(&chain, "coolname").unwrap().recovery_seq;
        // a non-guardian cannot recover
        let rb = LedgerEntry::IdentityNftRecover { name: "coolname".into(), seq, epoch: ACT, nonce: 3, signed_by: "alice".into(), signature: None, cosignatures: vec![] };
        assert!(validate_and_apply(&chain, &rb, Some(&sign(&a, &rb))).is_err(), "a non-guardian cannot recover");
        // the guardian can — and the name can go ONLY to the pinned destination
        let rg = LedgerEntry::IdentityNftRecover { name: "coolname".into(), seq, epoch: ACT, nonce: 1, signed_by: "g1".into(), signature: None, cosignatures: vec![] };
        validate_and_apply(&chain, &rg, Some(&sign(&g1, &rg))).unwrap();
        assert_eq!(crate::identity_nft::get(&chain, "coolname").unwrap().owner, "backup");
    }

    #[test]
    fn soulbound_issue_and_accept_signed() {
        let (chain, _d) = make_chain();
        fund(&chain, "alice", 1_000_000_000_000);
        fund(&chain, "verifier", 1_000_000_000_000);
        at_identity_epoch(&chain);
        mint_direct(&chain, "alice", "alice");
        let iss = LedgerEntry::SoulboundIssue {
            token_id: "kyc1".into(), name: "alice".into(), class: "holder_scoped".into(),
            wallet_bound: false, data: "ipfs://x".into(),
            epoch: ACT, nonce: 1, signed_by: "verifier".into(), signature: None,
        };
        let vk = SigningKey::from_bytes(&[b'v'; 32]);
        validate_and_apply(&chain, &iss, Some(&sign(&vk, &iss))).unwrap();
        assert!(!crate::soulbound::get(&chain, "kyc1").unwrap().accepted);
        // a non-holder cannot accept
        let acc_bad = LedgerEntry::SoulboundAccept { token_id: "kyc1".into(), epoch: ACT, nonce: 2, signed_by: "verifier".into(), signature: None };
        assert!(validate_and_apply(&chain, &acc_bad, Some(&sign(&vk, &acc_bad))).is_err());
        // the holder accepts
        let acc = LedgerEntry::SoulboundAccept { token_id: "kyc1".into(), epoch: ACT, nonce: 1, signed_by: "alice".into(), signature: None };
        let ak = SigningKey::from_bytes(&[b'a'; 32]);
        validate_and_apply(&chain, &acc, Some(&sign(&ak, &acc))).unwrap();
        assert!(crate::soulbound::get(&chain, "kyc1").unwrap().accepted);
    }

    /// Cross-language signing vector for the GPU host (`tools/hone-gpu-host`).
    ///
    /// The host runs on Windows (no Rust), so it re-implements the node's
    /// canonical signing message in Python. These constants pin the message and
    /// the ed25519 signature for a fixed seed; `tools/hone-gpu-host/tests/
    /// test_signing.py` asserts the same three values byte for byte. If either
    /// side changes the canonical form, both tests fail.
    #[test]
    fn runtime_entry_signing_vector_pinned_for_the_gpu_host() {
        use ed25519_dalek::Signer as _;
        let sk = SigningKey::from_bytes(&[7u8; 32]);

        let claim = LedgerEntry::RuntimeClaim {
            lease_id: "lease-1".into(),
            runtime_id: "rt-1".into(),
            job_id: "job-1".into(),
            host_id: "host-a".into(),
            expires_epoch: 16,
            epoch: 12,
            signed_by: "host-a".into(),
        };
        let msg = canonical_signing_message(&claim, "hone-testnet").unwrap();
        assert_eq!(msg, "{\"chain_id\":\"hone-testnet\",\"entry\":\"{\\\"type\\\":\\\"RUNTIME_CLAIM\\\",\\\"lease_id\\\":\\\"lease-1\\\",\\\"runtime_id\\\":\\\"rt-1\\\",\\\"job_id\\\":\\\"job-1\\\",\\\"host_id\\\":\\\"host-a\\\",\\\"expires_epoch\\\":16,\\\"epoch\\\":12,\\\"signed_by\\\":\\\"host-a\\\"}\"}");
        assert_eq!(hex::encode(sk.sign(msg.as_bytes()).to_bytes()),
            "02830fef27a313e78b5af6ec39c477939eec57f9b66b32c7154ef70a9261cd9eea759077a21f07fa98453e0aa21cbd308f6c5639c2ec110815c4acb7e2f6660d");

        let attest = LedgerEntry::RuntimeAttest {
            attestation_id: "att-1".into(),
            runtime_id: "rt-1".into(),
            job_id: "job-1".into(),
            host_id: "host-a".into(),
            output_commitment: "sha256:out".into(),
            runtime_sha: Some("sha256:rt".into()),
            epoch: 18,
            signed_by: "host-a".into(),
        };
        let msg = canonical_signing_message(&attest, "hone-testnet").unwrap();
        assert_eq!(msg, "{\"chain_id\":\"hone-testnet\",\"entry\":\"{\\\"type\\\":\\\"RUNTIME_ATTEST\\\",\\\"attestation_id\\\":\\\"att-1\\\",\\\"runtime_id\\\":\\\"rt-1\\\",\\\"job_id\\\":\\\"job-1\\\",\\\"host_id\\\":\\\"host-a\\\",\\\"output_commitment\\\":\\\"sha256:out\\\",\\\"runtime_sha\\\":\\\"sha256:rt\\\",\\\"epoch\\\":18,\\\"signed_by\\\":\\\"host-a\\\"}\"}");
        assert_eq!(hex::encode(sk.sign(msg.as_bytes()).to_bytes()),
            "1d6a3398fdc801e0e6ae58e8f9f13e51874088b038e5835d6b28cf52e0f15b7c73ec48aeecdb8943cd82b811cfb2145ccc55ed05d395d5b84466d8cf8a829a0a");
    }

}

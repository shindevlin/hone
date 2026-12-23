/*!
# hone-node

HONE sovereign chain node — single binary for networking, consensus,
state machine, block production, contract execution, and HTTP API.

## Environment Variables

    HONE_DATA_DIR        — RocksDB data directory (default: ~/.hone)
    HONE_ACCOUNT         — this node's account name
    HONE_NODE_ID         — libp2p node identity label
    HONE_API_PORT        — HTTP API port (default: 4242)
    HONE_P2P_PORT        — libp2p listen port (default: 6942)
    HONE_MINER               — "true" to enable mining
    HONE_CLOCK               — "true" to participate in clock consensus
    HONE_GENESIS_FILE        — path to genesis.json
    HONE_GENESIS_TIMESTAMP   — Unix ms timestamp for genesis block (MUST match on all nodes)
    HONE_LOG_LEVEL           — tracing filter (default: hone_node=info)
    HONE_BOOTSTRAP_PEERS     — comma-separated multiaddrs for DHT bootstrap
    HONE_ISOLATED            — "true" = no public discovery (no honemesh.net fetch/announce,
                                no DNS-seed fallback, ignore mDNS); dial only HONE_BOOTSTRAP_PEERS.
                                For self-contained N-clock consensus tests. NOT for production.
    HONE_SIM                 — "false" to disable the testnet synthetic-traffic sim daemon
    HONE_CHAIN_ID            — "hone" (mainnet) or "hone-testnet" (testnet)
    HONE_POSTING_KEY         — wallet secret: 12-word BIP-39 mnemonic OR 64-char hex (treated
                                as 32-byte BIP-39 entropy, NOT a raw ed25519 seed). The wallet
                                derives the posting role key at SLIP-10 m/44'/6942'/2'/0'; that
                                same key signs all clock seals, so signer == on-chain identity
    HONE_STORAGE             — "true" to emit StorageHeartbeat each epoch (earns StorageReward)
    HONE_ETH_RPC             — Ethereum JSON-RPC endpoint for ENS resolution (default: cloudflare-eth.com)
    HONE_SERVICE             — "true" to emit ServiceHeartbeat each epoch (earns ServiceReward)
    HONE_SENSOR              — "true" to emit SensorDataCommit each epoch (earns SensorReward)
    HONE_MEMPOOL             — "true" to emit MempoolHeartbeat each epoch (earns MempoolReward)
    HONE_SECRETS_PASSPHRASE  — AES-256-GCM passphrase for secrets.enc (default: hw_fingerprint)
    HONE_AUTO_UPDATE         — "1" to enable auto-update from HONE_UPDATE_URL
    HONE_UPDATE_URL          — URL to poll for binary updates (requires HONE_AUTO_UPDATE=1)
    HONE_ALERT_WEBHOOK       — HTTP POST URL for health alert notifications
*/

mod api;
mod chain;
mod clock;
mod config;
mod mem_profile;
mod usefulness;
#[cfg(test)]
mod trust_golden;
mod sign_guard;
mod sensor_seat;
mod heard_at;
mod bird_cards;
mod peer_ident;
mod inference_sidecar;
mod state_audit;
mod state_correct;
mod epoch_sync;
mod setcert;
mod agent_key;
/// A reward driver this many epochs behind the safe tip asks peers for the finalize meta.
const FIN_REQUEST_STALL_EPOCHS: u64 = 3;
mod setcert_apply;
mod setcert_node;
mod decide_jury;
mod local_submit;
mod state_healer;
mod contracts;
mod discovery;
mod finalize;
mod genesis;
mod hardware;
mod inference;
mod inference_engine;
mod inference_daemon;
mod miner;
mod reserved_names;
mod sensor;
mod services;
mod storage;
mod worker;
mod net;
mod sim;
mod store;
mod tx;
mod utils;
mod wallet;
mod scientific;
mod cross_chain_finality;
mod system_contracts;
mod throttle;
mod ens;
mod linkgit_server;
mod storage_sync;
mod secret_store;
mod monitor;
mod updater;
mod totp;
mod work_generator;
mod ensemble;
mod slashing;
mod bridge;
mod oracle;
mod ton_relay;
mod session_market;
mod agent_session;
mod agent_task;
mod agent_tools;
mod agent_worker;
mod agent_registry;
mod vrf;
mod auction;
mod private_auth;
mod memory_service;
mod amber_pill;
mod identity_nft;
mod soulbound;
mod blob_bandwidth;
mod blob_serve;
mod hive_replica;
mod peer_commerce;
mod gateway_resolver;
mod snapshot_replication;
mod phone_storage;
mod finetune;
mod computer_use;
mod rag;
mod hardware_probe;
mod udp_gossip;
mod tor;
mod nostr_transport;
#[cfg(feature = "matrix")]
mod matrix_transport;
mod i2p;
mod lorawan;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use anyhow::Result;
use tracing::{error, info, warn};
use hone_types::{
    LedgerEntry, block_reward_at, era, RECYCLE_ERA, RECYCLE_REWARD_RATE, RECYCLE_REWARD_DENOM,
    RECYCLE_FUND_ACCOUNT, NATIVE_TOKEN, TESTNET_CHAIN_ID, TESTNET_FUND_ACCOUNT, TREASURY_ACCOUNT,
    inference_score, clock_reward_at, testnet_reward_at,
    sensor_score, stake_weight, mempool_relay_score,
    ACTIVITY_RATIO_DENOM, MIN_ACTIVITY_RATIO_NUM,
    CALIBRATION_INFERENCE, CALIBRATION_STORAGE, CALIBRATION_SENSOR,
    CALIBRATION_VERIFIER, CALIBRATION_SERVICE, CALIBRATION_MEMPOOL,
    CALIBRATION_TRACKER, CALIBRATION_LINKGIT, CALIBRATION_LINKGIT_BUILD,
    CALIBRATION_RUNTIME, CRITICAL_MASS_RUNTIME,
    CRITICAL_MASS_INFERENCE, CRITICAL_MASS_STORAGE, CRITICAL_MASS_SENSOR,
    CRITICAL_MASS_VERIFIER, CRITICAL_MASS_SERVICE, CRITICAL_MASS_MEMPOOL,
    CRITICAL_MASS_TRACKER, CRITICAL_MASS_LINKGIT, CRITICAL_MASS_LINKGIT_BUILD,
    MINE_GRACE_PERIOD_EPOCHS, MINE_GRACE_REWARD_BPS, MINE_GRACE_BENCHMARK_JOBS_PER_EPOCH,
    INFERENCE_PRUNE_WINDOW_EPOCHS,
    STORAGE_PROOF_NO_PROOF_BPS,
    SENSOR_LOCATION_BOOST_BPS, SENSOR_LOCATION_REQUIRED_EPOCH,
    EMA_ALPHA_NUM, EMA_ALPHA_DENOM,
    LAYER_A_SLOW_ALPHA_NUM, LAYER_A_SLOW_ALPHA_DENOM,
    LAYER_A_SCALAR_DENOM, LAYER_A_POOL_COUNT,
    layer_a_scalar,
    LAYER_C_FEE_BOOST_NUM, LAYER_C_FEE_BOOST_DENOM,
    entry_weight, compute_next_base_fee, BASE_FEE_INITIAL_HUNITS, EPOCH_TARGET_WEIGHT_UNITS,
};

use chain::Chain;
use config::Config;
use contracts::ContractEngine;
use net::{NetCmd, NetworkEvent};
use store::Store;

fn main() -> Result<()> {
    // Allocator caps must be set before the runtime spawns its worker threads.
    mem_profile::tune_allocator();
    // `hone-node state-correct <dir> <file>`: one-time operator correction (stopped node).
    if std::env::args().nth(1).as_deref() == Some("state-correct") {
        return state_correct::run(&std::env::args().nth(2).unwrap_or_default(), &std::env::args().nth(3).unwrap_or_default());
    }
    // `hone-node state-audit <dir> [accounts]`: offline read of a state-dir copy.
    if std::env::args().nth(1).as_deref() == Some("state-audit") {
        let dir = std::env::args().nth(2).unwrap_or_default();
        let accts: Vec<String> = std::env::args().nth(3).map(|s| s.split(',').map(str::to_owned).collect()).unwrap_or_default();
        return state_audit::run(&dir, &accts);
    }
    // `hone-node inference-serve`: the separate inference process (inference_sidecar.rs).
    if std::env::args().nth(1).as_deref() == Some("inference-serve") {
        let _ = tracing_subscriber::fmt().with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"))).try_init();
        return tokio::runtime::Builder::new_multi_thread().enable_all().build()?
            .block_on(inference_sidecar::serve());
    }
    let prof = mem_profile::get();
    mem_profile::spawn_trimmer();
    let mut rt = tokio::runtime::Builder::new_multi_thread();
    rt.enable_all().max_blocking_threads(prof.max_blocking_threads);
    if let Some(n) = prof.worker_threads { rt.worker_threads(n); }
    rt.build()?
        .block_on(async_main(prof))
}

async fn async_main(prof: &'static mem_profile::MemProfile) -> Result<()> {
    eprintln!(
        "hone-node: memory profile {} (rocks cache {} MB, write buffer {} MB, catch-up {} per {} s, ram {:?} MB)",
        if prof.light { "LIGHT" } else { "full" },
        prof.rocks_cache_bytes >> 20, prof.rocks_write_buffer_bytes >> 20,
        prof.catchup_batch, prof.catchup_interval_secs,
        mem_profile::total_ram_bytes().map(|b| b >> 20),
    );
    // Install ring as the rustls 0.23 crypto provider before any TLS code runs.
    // Required when multiple providers (ring + aws-lc-rs) are in the dep tree.
    let _ = rustls::crypto::ring::default_provider().install_default();

    let cfg = Config::from_env();

    // UFL 3.8 Decentralized acceptance gate (UFL Section 9): nothing runs
    // until the license is accepted. See docs/LICENSE_ACCEPTANCE.md.
    hone_license::require_acceptance_or_exit(&cfg.data_dir);

    // Prevent multiple instances on the same machine.
    // Port pre-check works everywhere including WSL↔Windows cross-instance conflicts,
    // since WSL2 and Windows share the localhost port namespace.
    {
        use std::net::TcpListener;
        let probe_port = cfg.api_port;
        match TcpListener::bind(("127.0.0.1", probe_port)) {
            Ok(_) => {} // port is free; the listener is immediately dropped
            Err(_) => {
                eprintln!("hone-node: port {} is already in use — another instance may be running", probe_port);
                std::process::exit(1);
            }
        }
    }
    // Unix file lock catches same-OS duplicate starts sharing the same data dir.
    #[cfg(unix)]
    let _lock_file = {
        use std::os::unix::io::AsRawFd;
        std::fs::create_dir_all(&cfg.data_dir)?;
        let lock_path = cfg.data_dir.join("node.lock");
        let lf = std::fs::OpenOptions::new()
            .create(true).write(true).open(&lock_path)?;
        let locked = unsafe { libc::flock(lf.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if locked != 0 {
            eprintln!("hone-node: another instance is already running (lock: {:?})", lock_path);
            std::process::exit(1);
        }
        lf // keep alive until process exits
    };

    // BOX-LEVEL single-instance guard for PRODUCTION chains. The per-data-dir lock above
    // only catches two nodes sharing a data dir — it does NOT catch a second node with a
    // different data dir/port joining the same production chain from the same machine.
    // That is exactly how a leftover replay node (HONE_ISOLATED=true, HONE_CHAIN_ID=hone,
    // loopback bind, but mDNS still discovering the LAN) joined the mainnet mesh and
    // inflated peer_count. Enforce at most ONE node per box per REAL chain. Test/gate
    // chains use their own HONE_CHAIN_ID and are exempt, so isolated local meshes (which
    // run several nodes on one box under a throwaway chain id) still work. flock releases
    // on process exit, so a crash never leaves a stale lock.
    #[cfg(unix)]
    let _box_lock_file = if cfg.chain_id == hone_types::MAINNET_CHAIN_ID
        || cfg.chain_id == hone_types::TESTNET_CHAIN_ID
    {
        use std::os::unix::io::AsRawFd;
        let path = std::env::temp_dir().join(format!("hone-node.{}.boxlock", cfg.chain_id));
        let lf = std::fs::OpenOptions::new().create(true).write(true).open(&path)?;
        let locked = unsafe { libc::flock(lf.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
        if locked != 0 {
            eprintln!("hone-node: another '{}' node is already running on this box (lock: {:?}). \
                       Refusing to start a second — one production node per box. An isolated \
                       test/replay MUST use a distinct HONE_CHAIN_ID, not a real chain.",
                       cfg.chain_id, path);
            std::process::exit(1);
        }
        Some(lf) // hold until process exit
    } else {
        None
    };

    // Signing key is derived from the wallet's posting role key below, AFTER
    // wallet::init() — so the seal-signing identity is byte-identical to the
    // posting key registered on-chain. (Historically this parsed HONE_POSTING_KEY
    // as a raw ed25519 seed here, which produced a DIFFERENT key than the wallet's
    // SLIP-10 m/44'/6942'/2'/0' posting key — seals signed by an identity that
    // never matched genesis. See reports/DRYRUN_2CLOCK_2026-07-10.md, BUG 1.)

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| cfg.log_level.parse().unwrap_or_default()),
        )
        .init();

    info!("hone-node starting — account={} chain={} data={:?}", cfg.account, cfg.chain_id, cfg.data_dir);

    // Wallet: restore / load / generate all chain keys (HONE, Bitcoin, Ethereum).
    let mut wallet_keys = wallet::init(&cfg.data_dir)?;
    // Backfill ton_address if missing (async call to tonapi.io).
    wallet::ensure_ton_address(&cfg.data_dir, &mut wallet_keys).await;
    // Keep ~/.hone/{account}.wallet.key in sync so TUI/CLI can find keys without knowing data_dir.
    wallet::backup_to_home(&cfg.account, &wallet_keys);

    // Seal-signing key = the wallet's posting role key (SLIP-10 m/44'/6942'/2'/0').
    // This is the SAME key registered on-chain as the account's posting key, so
    // seals and clock self-registration are signed by the on-chain identity —
    // not a raw-seed reinterpretation of HONE_POSTING_KEY (BUG 1).
    let signing_key: Arc<Option<ed25519_dalek::SigningKey>> = Arc::new(
        load_signing_key(&wallet_keys.hone_private_key)
    );
    if let Some(sk) = signing_key.as_ref().as_ref() {
        local_submit::set_signer(sk);
    }
    let signing_pubkey_hex: Arc<Option<String>> = Arc::new(
        signing_key.as_ref().as_ref().map(|sk| hex::encode(sk.verifying_key().to_bytes()))
    );

    // A clock with no usable signing key can seal in-memory but can never
    // self-register or produce verifiable seals matching its genesis identity.
    // Fail loud instead of silently booting a useless clock (BUG 1).
    if cfg.is_clock && signing_key.is_none() {
        error!(
            "[clock] no usable posting/signing key for account '{}' — refusing to start. \
             The wallet's posting key (hone_private_key) did not parse as a 32-byte ed25519 seed. \
             Check HONE_POSTING_KEY (12-word mnemonic or 64-char hex) and the wallet.key it produced.",
            cfg.account
        );
        std::process::exit(1);
    }

    // Open state database
    let db_path = cfg.data_dir.join("state");
    let store = Store::open(&db_path)?;

    // Network gets a clone of the store for peer-store persistence.
    let (network, net_handle, net_events) = net::Network::new(cfg.clone(), store.clone());

    let chain = Arc::new(Chain::new(store, cfg.node_id.clone(), cfg.chain_id.clone()));

    // Genesis
    genesis::init_genesis(&chain, cfg.genesis_file.as_deref(), cfg.genesis_timestamp)?;
    // Restart-loss: reload the pending pool and outbox this node held when it stopped.
    let (rp, ro) = chain.restore_pools();
    if rp + ro > 0 { info!("restored {} pending entries and {} outbox entries from before restart", rp, ro); }

    // One-time backfill: populate txglobal: from existing txhist: entries so historical
    // transactions appear in the explorer even before the txglobal index existed.
    backfill_txglobal(&chain);

    // One-time repair: chains that credited the genesis gap before the counter bypass
    // was fixed under-report lifetime recycling by exactly that credit. Idempotent,
    // touches no balances, cannot fork (the counter is not in state_root).
    repair_recycled_cumulative(&chain);

    // Register this account on-chain (no-op if already exists) — links all public keys.
    if let Err(e) = wallet::register_account(&chain, &cfg.account, &wallet_keys) {
        warn!("wallet: account registration failed (non-fatal): {}", e);
    }

    // Hardware anti-sybil: detect GPU serial / machine-id, queue HardwareClaim.
    // The claim goes into the pending pool and is gossiped to peers.
    // At the next epoch seal, all nodes apply pending entries in the same deterministic
    // hash order — the first valid claim per fingerprint wins network-wide.
    let hw = hardware::detect();
    let hw_fingerprint_for_seal = hw.fingerprint.clone();
    let hw_account_for_seal = cfg.account.clone();

    // Resource throttling: automatically drop CPU/GPU usage when the operator
    // is actively using this PC, so HONE never makes the machine feel
    // unusable to its owner. HONE_THROTTLE_LOW_PERCENT sets the target
    // (10-50, default 30); set HONE_THROTTLE_DISABLED=1 to opt out entirely
    // (e.g. dedicated mining/server boxes with no interactive user).
    if std::env::var("HONE_THROTTLE_DISABLED").ok().as_deref() != Some("1") {
        let low_percent: u8 = std::env::var("HONE_THROTTLE_LOW_PERCENT")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(30);
        throttle::spawn_watcher(low_percent);
    }

    // Secret store: encrypted local file + RocksDB runtime index.
    let secret_store_arc: Arc<secret_store::SecretStore> = Arc::new(
        secret_store::SecretStore::open(&cfg.data_dir, &hw.fingerprint, chain.store.clone())
            .unwrap_or_else(|e| {
                warn!("[secrets] init failed ({}), starting with empty store", e);
                secret_store::SecretStore::open(&cfg.data_dir, "fallback", chain.store.clone())
                    .expect("fallback secret store open")
            })
    );
    // Startup HardwareClaim. Previously this was pushed into the LOCAL pending pool only
    // and never gossiped, and the clock self-seals ("single clock, isolated") before any
    // peer connects — so every restart committed this node's claim (and its fee, and a
    // touch_alive) on this node alone. Every restart forked the ledger by one entry.
    // Mainnet 2026-10-29: nebra and grouchly diverged by exactly this within 30 s of a
    // state-copy resync (josh -20000 on nebra, natoshisakamoto -20000 on grouchly).
    //
    // Now: if the chain already records this fingerprint for this account there is
    // nothing to claim (a re-claim only burns a fee). A genuinely new claim is held
    // back and sent through the normal gossip path once peers are connected, so it
    // lands in every node's pending pool, not just ours.
    let mut deferred_hw_claim: Option<LedgerEntry> = None;
    if !hw.fingerprint.is_empty() {
        let fp_short = &hw.fingerprint[..hw.fingerprint.len().min(16)];
        let existing = chain.store.state_get(&format!("hw_claim:{}", hw.fingerprint))
            .map(|b| String::from_utf8_lossy(&b).into_owned());
        if existing.as_deref() == Some(cfg.account.as_str()) {
            info!("[hardware] fingerprint {} already claimed by '{}' on chain — no re-claim ({})",
                fp_short, cfg.account, hw.summary);
        } else {
            deferred_hw_claim = Some(LedgerEntry::HardwareClaim {
                account:     cfg.account.clone(),
                fingerprint: hw.fingerprint.clone(),
                hw_info:     hw.summary.clone(),
                epoch:       chain.current_epoch(),
                signed_by:   cfg.account.clone(),
            });
            info!("[hardware] fingerprint {} will be claimed once peers are connected ({})",
                fp_short, hw.summary);
        }
    } else {
        info!("[hardware] no identifiable hardware found — skipping hw claim");
    }

    // Store server pubkey for agent session ECDH (node's own ed25519 verifying key).
    if let Some(sk) = signing_key.as_ref().as_ref() {
        let pubkey_hex = hex::encode(sk.verifying_key().to_bytes());
        let _ = chain.store.state_set("node:server_pubkey", pubkey_hex.as_bytes());
    }

    info!("chain state ready — latest epoch={}", chain.current_epoch());
    tokio::spawn(async move {
        if let Err(e) = network.run().await {
            tracing::error!("network error: {}", e);
        }
    });

    // ── Self-announce to Hive + honemesh.net (best-effort, fire-and-forget) ───────
    // Skipped in isolated mode — an isolated node must make no outbound discovery
    // calls, so it neither registers itself nor pulls in live-network peers.
    if !cfg.isolated {
        let chain_id = cfg.chain_id.clone();
        let node_id = cfg.node_id.clone();
        tokio::spawn(async move {
            tokio::time::sleep(tokio::time::Duration::from_secs(5)).await;
            tokio::join!(
                discovery::announce_to_hive(&chain_id, &node_id),
                discovery::announce_to_hone_net(&chain_id, &node_id),
            );
        });
    } else {
        info!("[isolated] HONE_ISOLATED=true — skipping public discovery announce");
    }

    // ── Clock consensus ───────────────────────────────────────────────────────
    let clock = Arc::new(clock::ClockConsensus::new());
    let healer = Arc::new(state_healer::Healer::default());
    let _ = state_healer::GLOBAL.set(healer.clone());
    let _ = state_healer::DATA_DIR.set(cfg.data_dir.clone());
    // Populate registered_clocks immediately from store so quorum is correct from epoch 1.
    {
        let epoch_now = chain.current_epoch();
        let reg_now = clock::registered_clock_nodes(&chain.store, epoch_now);
        // Restart-invariance (spec §9): seed the weights for the pending epoch from committed
        // state, so a node that restarts under an active weighted-quorum gate does NOT run one
        // epoch on the flat rule while its peers run weighted. Recomputed from the same anchor a
        // live node would have, so it matches byte-for-byte. Anchored to current_epoch + 1 — the
        // next epoch this node will help resolve.
        let wq_enabled = clock::weighted_quorum_active_for(&chain.store, epoch_now + 1);
        let weights_now = clock::compute_clock_weights(&chain.store, &reg_now);
        clock.set_registered_clocks(reg_now);
        clock.set_clock_weights(epoch_now + 1, weights_now, wq_enabled);
    }
    {
        let clock_ref = clock.clone();
        let chain_ref = chain.clone();
        let fin_sync_peers = epoch_sync::peers(&cfg.bootstrap_peers);
        let fin_cmd_tx = net_handle.cmd_tx.clone();
        let fin_node_id = cfg.node_id.clone();
        tokio::spawn(setcert_node::driver(chain.clone(), net_handle.cmd_tx.clone(), cfg.node_id.clone(),
            if cfg.is_clock { Arc::clone(&signing_key) } else { Arc::new(None) }, cfg.is_clock,
            setcert_node::body_http_sources(&fin_sync_peers)));
        tokio::spawn(async move {
            // Track the last epoch we've seeded so empty epochs are only tracked once.
            let mut last_tracked: u64 = 0;
            // Highest epoch we've replay-derived rewards for (BUG 6 reward driver).
            //
            // RESTORED from persisted state, never 0 on a restart with history (BUG 6
            // residual, Grouchly 7c1f9e83): this counter is in-memory, but the epochs it
            // tracks are durable — `epoch_finalized_done:{e}` is written to RocksDB as
            // each epoch's rewards apply. Resetting to 0 on restart while
            // `Chain::current_epoch` restores from RocksDB (chain.rs::new) desynced the
            // two: `start` is clamped by `.max(safe_tip.saturating_sub(64))`, so a node
            // restarting at any real height jumps straight to the window floor and
            // silently skips every unresolved epoch below it — dropping its
            // reward/recycle/decay permanently → state_root fork, no gossip lag needed.
            // Deriving the highest CONTIGUOUS done epoch makes restart a no-op: we resume
            // exactly where we left off, and an unresolved gap stays the resume point
            // instead of ageing out of the window.
            let mut last_rewarded: u64 = highest_contiguous_rewarded(&chain_ref);
            state_healer::driver_enter();
            state_healer::driver_exit(last_rewarded);
            // One-time cold-start alignment guard: a fresh node (last_rewarded==0) with a
            // past genesis aligns its reward start to the tracking window on the first tick,
            // so it doesn't block forever on ancient never-finalized epochs. A restart with
            // real history has last_rewarded!=0 and skips this entirely. See the driver loop.
            let mut reward_floor_aligned = false;
            // One-time cold-start SKIP-FORWARD guard (BUG 6, Grouchly 1a86e25b). See the
            // driver loop: a fresh node's aligned floor (cur-64) can land BELOW the first
            // epoch consensus ever finalized for it (its participation start), leaving a
            // range of permanently-unfinalizable epochs the contiguous walk blocks on
            // forever. Once, at cold start, we skip the floor forward to the lowest epoch
            // that actually has finalized meta. Only fires while last_rewarded is still at
            // the cold-start floor (nothing real applied yet). NOT a late-join/restart-safe
            // move on a live network — a longer-running peer may already have credited
            // balances for the skipped range → divergence. Deferred go-live gap: needs
            // state-sync/backfill before a late joiner can trust this skip. Safe for the
            // symmetric cold-start dry-run only.
            let mut cold_start_skip_done = false;
            loop {
                tokio::time::sleep(tokio::time::Duration::from_millis(1_000)).await;
                // Negative attestation (BUG 6): ensure EVERY elapsed epoch has an
                // epoch_states entry, even ones no clock sealed. Otherwise empty epochs
                // are never resolved/finalized and only the per-node local finalizer
                // credits their recycle — which forks state between nodes. Seeding here
                // makes every node resolve empty epochs as sealed:false and reach the
                // same quorum-agreed FinalizedEpoch, so recycle/decay run deterministically.
                let cur = chain_ref.current_epoch();
                // Keep the clock's internal current_epoch in sync with the chain.
                // Without this, ClockConsensus::current_epoch stays pinned at 0 (its
                // init value) — set_current_epoch had ZERO callers — so every
                // `in_grace` check inside the clock (e.g. the bootstrap solo-finalize
                // bypass) was unconditionally true FOREVER, leaving a quorum bypass
                // permanently open. Wiring it here makes grace windows actually expire.
                // (Found by Grouchly's verify pass on fix/finalizer-determinism.)
                clock_ref.set_current_epoch(cur);
                if cur > last_tracked {
                    // Cap the catch-up so a huge genesis-to-now gap can't stall the loop;
                    // only the recent window matters for finalization.
                    let start = last_tracked.saturating_add(1)
                        .max(cur.saturating_sub(hone_types::NEGATIVE_ATTESTATION_WINDOW));
                    for e in start..=cur {
                        clock_ref.ensure_epoch_tracked(e);
                    }
                    last_tracked = cur;
                }
                clock_ref.tick();

                // ── BUG 6 reward driver: replay-derive rewards from FINAL entries ──
                // Apply each finalized epoch's reward/recycle/decay exactly once, only
                // after it is REWARD_FINALITY_DEPTH behind the tip — so the fork-choice
                // rewrite window (a heavier-quorum EpochFinalize replacing an earlier one)
                // has closed and we never mutate off a losing entry. The mutation is a
                // pure function of the applied entry's `sealed_by` (persisted in
                // epoch_meta) + replicated balance state, run in ascending epoch order on
                // every node → byte-identical → convergent state_root. Guarded by
                // epoch_finalized_done:{epoch} so it runs at most once per node.
                // Depth defaults to REWARD_FINALITY_DEPTH; HONE_REWARD_DEPTH overrides it
                // (isolated dry-runs use a small value so rewards actually fire within the
                // short run — production keeps the full depth). Must be identical on every
                // node or it becomes a nondeterminism vector; the harness sets it the same.
                let depth = std::env::var("HONE_REWARD_DEPTH").ok()
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(hone_types::REWARD_FINALITY_DEPTH);
                // COLD-START FLOOR (BUG 6): a fresh node has last_rewarded=0 but its genesis
                // is far in the past, and negative attestation only tracks/finalizes the
                // recent window (cur-64..cur, main.rs:372). Epochs 1..(cur-64) are NEVER
                // finalized on this node, so a contiguous walk from last_rewarded+1=1 would
                // break at epoch 1 forever and never reach the finalized recent epochs —
                // rewards never apply at all (the bug this exposed: driver stuck at e=1).
                // So on the FIRST catch-up only, align last_rewarded to the tracking-window
                // floor. This is NOT the skip-past-a-gap the residual fix (Grouchly 7c1f9e83)
                // forbids: there is no gap to preserve on a node that has rewarded nothing
                // yet — we're choosing the START of the reward history, matching the only
                // window this node ever attests. Once past cold start, the strict-contiguous
                // rule below governs and never skips a real gap.
                if !reward_floor_aligned && last_rewarded == 0 {
                    // Only align (and mark done) once `cur` has actually advanced past the
                    // window — on the FIRST tick `chain.current_epoch()` can still be a low/
                    // stale value before it syncs to wall-clock, and marking aligned then
                    // with last_rewarded still 0 latches the guard permanently → driver stuck
                    // at epoch 1 forever. Retry every tick until cur > 65, THEN align once.
                    let window_floor = cur.saturating_sub(hone_types::NEGATIVE_ATTESTATION_WINDOW);
                    if window_floor > 1 {
                        last_rewarded = window_floor.saturating_sub(1);
                        reward_floor_aligned = true;
                    }
                }
                let safe_tip = cur.saturating_sub(depth);
                // COLD-START SKIP-FORWARD (BUG 6, Grouchly 1a86e25b): after alignment, if
                // the contiguous walk would immediately break because the aligned floor sits
                // below the first epoch this node ever finalized, skip the floor forward —
                // ONCE — to just below the lowest epoch that has real finalized meta in the
                // [floor+1, safe_tip] window. Only while last_rewarded is still exactly the
                // aligned floor (nothing real applied yet), so it can never skip a gap that
                // opened after we started paying. See the guard decl for the late-join caveat.
                if reward_floor_aligned && !cold_start_skip_done && safe_tip > last_rewarded {
                    let scan_start = last_rewarded.saturating_add(1);
                    // Only act if the FIRST epoch in the walk isn't finalized (else the
                    // normal contiguous walk already works and no skip is needed).
                    let first_ready = chain_ref.store
                        .get_epoch_meta(scan_start).ok().flatten()
                        .map(|m| m["finalized"].as_bool().unwrap_or(false))
                        .unwrap_or(false);
                    if !first_ready {
                        // Find the lowest finalized epoch in the window.
                        let mut lowest_final: Option<u64> = None;
                        for e in scan_start..=safe_tip {
                            if chain_ref.store.get_epoch_meta(e).ok().flatten()
                                .map(|m| m["finalized"].as_bool().unwrap_or(false)).unwrap_or(false)
                            {
                                lowest_final = Some(e);
                                break;
                            }
                        }
                        if let Some(first_final) = lowest_final {
                            if first_final > scan_start {
                                info!("[reward] cold-start skip: no finalized epoch in {}..{}, \
                                    advancing reward floor to {} (first finalized). \
                                    Deferred go-live gap: not late-join-safe without state-sync.",
                                    scan_start, first_final, first_final);
                                last_rewarded = first_final.saturating_sub(1);
                            }
                            cold_start_skip_done = true; // resolved — real finalized work exists
                        }
                        // If NO finalized epoch exists in the window yet, leave the flag
                        // false and retry next tick — consensus may not have produced one yet.
                    } else {
                        cold_start_skip_done = true; // walk already works, no skip needed
                    }
                }
                if safe_tip > last_rewarded {
                    // Bound the catch-up so a large backlog can't stall the tick — but
                    // bound it by the END, never the START (BUG 6 residual, Grouchly
                    // 7c1f9e83). The old floor `.max(safe_tip.saturating_sub(64))` skipped
                    // epochs outright: once an unresolved gap G aged more than 64 epochs
                    // behind safe_tip, `start` silently jumped past G and G's
                    // reward/recycle/decay was dropped forever → state_root fork, the same
                    // bug one window further out. Capping the tail instead keeps the walk
                    // strictly contiguous from last_rewarded+1: a large backlog is drained
                    // over several ticks rather than skipped, and an unresolved gap stalls
                    // the walk (safe, blocking) instead of ageing out of it (silent fork).
                    let start = last_rewarded.saturating_add(1);
                    let stop  = safe_tip.min(start.saturating_add(64));
                    // CONTIGUOUS advance only (BUG 6, Grouchly 80333c2b): if an epoch in
                    // this range isn't finalized locally yet (gossip lag can let `cur` —
                    // which advances on any peer's EpochSeal — race ahead of this node's
                    // own applied EpochFinalize backlog), we MUST stop and retry it next
                    // tick, NOT skip past it. Advancing last_rewarded over a gap would
                    // permanently drop that epoch's reward on this node while a node that
                    // finalized it sooner applies it → state_root fork, the exact bug this
                    // driver exists to prevent. So we break at the first not-ready epoch
                    // and only commit last_rewarded up to the last CONTIGUOUS processed one.
                    // Seqlock for state checkpoints: balances may change from here until exit.
                    state_healer::driver_enter();
                    for e in start..=stop {
                        let done_key = format!("epoch_finalized_done:{}", e);
                        if chain_ref.store.state_get(&done_key).is_some() {
                            // Already applied — contiguous, keep going.
                            last_rewarded = e;
                            continue;
                        }
                        // Must be finalized locally before we can apply it. If not yet,
                        // STOP — do not advance past this gap; retry from here next tick.
                        //
                        // REMOVED (2026-07-30): a rule that declared an epoch "permanently
                        // unfinalizable" once the chain passed its attestation window with no
                        // local quorum EpochFinalize, and recycled its whole budget.
                        //
                        // It was UNSOUND. "No quorum finalize exists" is not a fact about the
                        // chain, only about THIS NODE'S COPY of it. A node that was merely away
                        // — while consensus continued perfectly well without it — returns behind
                        // on finalizes that genuinely exist, concludes nobody earned, and
                        // recycles other accounts' rewards.
                        //
                        // Mainnet: Nebra is named in sealed_by for epoch 72792, which grouchly
                        // holds as quorum=2 finalized, and Nebra wrote it off. 137 epochs that
                        // way. gate8 reproduced it in a controlled 3-clock run: the lagging node
                        // declared 33 epochs dead that the quorum had finalized, while the two
                        // nodes that kept quorum declared zero.
                        //
                        // The predicate is not locally decidable, so no tightening of the local
                        // condition can fix it. The replacement is backfill, not a death
                        // certificate: a node behind on finalizes should fetch them from peers
                        // (/api/sync/blocks already exists) and pay the real earners. See
                        // proposal p1a4f0c7. Until that lands, blocking is correct — a stalled
                        // driver is visible and recoverable, silently recycling someone else's
                        // rewards is neither.
                        // Its certified entry set is applied (and, from REWARD_SETTLE_EPOCH, every
                        // entry dated e is decided, so its reward inputs are final everywhere).
                        if !setcert_apply::rewards_ready(&chain_ref, e) { break; }
                        let meta = match chain_ref.store.get_epoch_meta(e) {
                            Ok(Some(m)) if m["finalized"].as_bool().unwrap_or(false) => m,
                            _ => break, // not finalized yet — leave last_rewarded before e
                        };
                        let sealers: Vec<String> = meta["sealed_by"].as_array()
                            .map(|a| a.iter().filter_map(|v| v.as_str().map(str::to_owned)).collect())
                            .unwrap_or_default();
                        if !sealers.is_empty() {
                            // ── BUG 6 genesis gap credit — epoch-anchored, possession-gated,
                            // write-once, guard-after-success (ruling Beastly c1f8b2e6).
                            //
                            // When genesis predates go-live, epochs 1..F (F = the first epoch a
                            // real quorum ever sealed) were never negative-attested by anyone —
                            // not a finalized-empty recycle case, just no epoch_meta at all — so
                            // their block reward was neither paid nor recycled: silently
                            // forfeited against the supply cap. `genesis_gap_recycle_hunits(F)`
                            // is the exact amount to return to the recycle fund, exactly once.
                            //
                            // Anchored HERE, inside the depth-gated epoch-ordered finalized
                            // replay, at the moment epoch F itself finalizes — NOT on the
                            // wall-clock tick. Applying it on the tick meant each node credited
                            // whenever it happened to restart on the new binary, so two cohort
                            // nodes upgrading minutes apart disagreed on `__recycle_fund__` for
                            // that interval — a transient state_root fork during rollout that
                            // the 2-clock gate cannot see. Anchoring to F's finalize makes every
                            // node apply it at the same CHAIN HEIGHT; the possession gate already
                            // makes the amount identical.
                            //
                            // Possession, not a local window: the ordered-replay derivation below
                            // only returns a value when this node has contiguous epoch_meta from
                            // epoch 1 through F. A late joiner's negative attestation only covers
                            // `cur-64..cur`, so it has no epoch_meta for epoch 1 and this returns
                            // None forever — it does NOT credit, and is correctly left in the
                            // "needs state-sync" bucket.
                            // F is derived from the ORDERED REPLAY, not from arrival and not
                            // from a storage scan (ruling Beastly c2a8f5d1).
                            //
                            // This walk is strictly ascending and contiguous — it refuses to
                            // process e+1 until e is applied — so the first quorum-sealed epoch
                            // it reaches is the MINIMUM sealed epoch of the applied set. That is
                            // a commutative function of the set, so every node computes the same
                            // F no matter what order gossip delivered the finalizes in.
                            //
                            // Both earlier derivations failed for the opposite reasons, and both
                            // were caught by the 3-clock gate rather than by review:
                            //  - "contiguous epoch_meta from epoch 1" never fired at all: under a
                            //    backdated genesis nobody exists during 1..F-1, so no node holds
                            //    meta for epoch 1.
                            //  - "first finalize I apply that has sealers" forked the cohort:
                            //    A applied 122's finalize first and locked F=122 while B locked
                            //    F=121, so their credits differed by 2 HONE and state_root split.
                            //
                            // `genesis_gap_recycled` being unset is what makes "first reached"
                            // meaningful: once the credit lands the guard is set, so this can
                            // only ever fire on the lowest sealed epoch the replay walks.
                            if chain_ref.store.state_get("genesis_gap_recycled").is_none() {
                                let credit = hone_types::genesis_gap_recycle_hunits(e);
                                // Guard AFTER success only. Previously the credit result was
                                // discarded with `let _` while the durable guard was set
                                // regardless: a failed credit left `genesis_gap_recycled` set
                                // with no balance applied, and write-once meant it could never
                                // retry — that node's `__recycle_fund__` stayed permanently short
                                // versus every node where the credit succeeded, a permanent
                                // state_root divergence with no self-healing path. That is the
                                // exact fork class this change exists to close, so the guard now
                                // follows the credit, never precedes it — same discipline as
                                // `epoch_finalized_done:{e}` below.
                                // Goes through recycle_credit, NOT store.credit directly: the
                                // gap is the single largest recycle event in the chain's life,
                                // and crediting it straight to the fund left it invisible to
                                // `supply:recycled_cumulative`. On live mainnet that under-counted
                                // the lifetime recycle figure by 145,534 HONE — the recycle ledger
                                // is supposed to be the honest public record of what the chain
                                // defined as emittable but nobody earned, so a bypass here is not
                                // a cosmetic bug. See `repair_recycled_cumulative` for chains
                                // where the credit already fired uncounted.
                                let applied = if credit > 0 {
                                    match recycle_credit_checked(&chain_ref, credit) {
                                        Ok(_) => true,
                                        Err(err) => {
                                            error!("[genesis-gap] credit FAILED at F={} ({} hunits): {} \
                                                — guard NOT set, will retry; this node has not \
                                                applied the gap credit", e, credit, err);
                                            false
                                        }
                                    }
                                } else {
                                    true // nothing to credit (F==1): trivially applied
                                };
                                if applied {
                                    let _ = chain_ref.store.state_set(
                                        "genesis_first_sealed_epoch", e.to_string().as_bytes());
                                    // Credited AND counted in the same breath, so a chain that
                                    // starts on this code never needs the repair path.
                                    let _ = chain_ref.store.state_set("genesis_gap_counted", b"1");
                                    if let Err(err) =
                                        chain_ref.store.state_set("genesis_gap_recycled", b"1")
                                    {
                                        error!("[genesis-gap] credit applied at F={} but guard \
                                            write failed: {} — MUST NOT double-credit; \
                                            investigate before restart", e, err);
                                    } else {
                                        info!("[genesis-gap] epoch-anchored one-time credit at \
                                            F={} (first real sealed epoch), {} hunits → recycle \
                                            fund (backdated genesis gap)", e, credit);
                                    }
                                }
                            }
                            // Sealed by quorum → replay-derive and apply its rewards.
                            emit_epoch_rewards(e, &sealers, &chain_ref);
                        } else {
                            // Earned nothing (empty sealer set) → its block reward recycles.
                            // Also via recycle_credit: this lane bypassed the cumulative counter
                            // too, so every empty finalized epoch went unrecorded in the lifetime
                            // recycle figure. Same defect class as the genesis-gap bypass above,
                            // and unlike that one it recurred every quiet epoch.
                            let reward = hone_types::block_reward_at(e);
                            if reward > 0 {
                                recycle_credit(&chain_ref, reward);
                                info!("[finalize] epoch {} earned nothing (finalized) — {} hunits → recycle fund", e, reward);
                            }
                        }
                        // Entropy decay bleeds dormant balances — same finalized, ordered path.
                        // Its rate is per 100-epoch finalization interval (finalize.rs), so it
                        // runs on interval boundaries only. Calling it every epoch bled dormant
                        // balances 100x faster than the 2-year half-life it is built for —
                        // which the catch-up of ~262k frozen epochs would have made real.
                        if e % 100 == 0 {
                            finalize::apply_entropy_decay(&chain_ref, e);
                        }
                        let _ = chain_ref.store.state_set(&done_key, b"1");
                        last_rewarded = e; // contiguous through e
                    }
                    state_healer::driver_exit(last_rewarded);
                    // Stalled well behind the tip on an epoch with no local finalize: peers
                    // finalized it while this node was cut off. Ask them for the meta.
                    // Decide-by rollout (Josh 2026-11-09): ask after ~3 epochs, not 40.
                    if last_rewarded < stop && safe_tip > last_rewarded.saturating_add(FIN_REQUEST_STALL_EPOCHS) {
                        epoch_sync::request_finalize_backfill(&chain_ref, &fin_sync_peers,
                            last_rewarded.saturating_add(1), safe_tip);
                        // No reachable HTTP peer (NAT): ask the clocks over gossip too.
                        epoch_sync::request(&fin_cmd_tx, &fin_node_id, "fin",
                            last_rewarded.saturating_add(1), safe_tip, 60_000);
                    }
                }
            }
        });
    }

    // Usefulness shadow: hone-decide answers logged next to the deterministic rule.
    if usefulness::shadow_enabled() {
        tokio::spawn(usefulness::shadow_loop());
    }

    // ── LoRaWAN transport — Phase 8 transport cascade ────────────────────────
    // Must be started before the seal handler so the handle can be captured.
    // LoRaWAN peers do NOT count toward peer_count — libp2p-only hardline intact.
    let lorawan_handle =
        lorawan::start_lorawan(chain.clone(), net_handle.cmd_tx.clone()).await;

    // Wire: clock sealed events → chain epoch advancement + MineReward emission + consensus proposal
    {
        let mut sealed_rx = clock.subscribe();
        let chain_ref = chain.clone();
        let clock_ref = clock.clone();
        let node_id_c = cfg.node_id.clone();
        let cmd_tx_for_seal = net_handle.cmd_tx.clone();
        let healer_s = healer.clone();
        let ckpt_sk = if cfg.is_clock { Arc::clone(&signing_key) } else { Arc::new(None) };
        let ckpt_dir = cfg.data_dir.clone();
        // Hardware conflict check: after each epoch seal we verify our fingerprint is still ours.
        let hw_fp  = hw_fingerprint_for_seal;
        let hw_acc = hw_account_for_seal;
        let lorawan_for_seal = lorawan_handle.clone();
        let sync_peers = epoch_sync::peers(&cfg.bootstrap_peers);
        let decide_busy = Arc::new(std::sync::atomic::AtomicBool::new(false));
        info!("[epoch-sync] backfill peers: {:?}", sync_peers);
        tokio::spawn(async move {
            loop {
                match sealed_rx.recv().await {
                    Ok(sealed) if sealed.sealed => {
                        let seal_hash = sealed.winner
                            .as_ref()
                            .map(|w| w.seal_hash.clone())
                            .unwrap_or_default();
                        let ts = sealed.winner
                            .as_ref()
                            .map(|w| w.timestamp)
                            .unwrap_or_else(now_ms);
                        let entry = LedgerEntry::EpochSeal {
                            node_id: node_id_c.clone(),
                            epoch: sealed.epoch,
                            timestamp: ts,
                            seal_hash: seal_hash.clone(),
                            signature: None,
                            node_version: Some(env!("CARGO_PKG_VERSION").to_owned()),
                        };
                        if let Err(e) = chain_ref.apply_entry(&entry) {
                            warn!("clock seal apply failed (epoch {}): {}", sealed.epoch, e);
                        }

                        // ── Apply pending user entries for this epoch ─────────────────
                        // All nodes sort by sha256(entry_bytes) — same gossip set = same order.
                        // This is the commit boundary: entries are "on-chain" from here.
                        let sealed_epoch = sealed.epoch;
                        // A solo self-seal (quorum 1: this clock alone, no peer agreed) still
                        // advances time, but it must not COMMIT anything: entries committed by
                        // one node alone exist nowhere else — a fork (beastly, 2026-10-29,
                        // committed its own HardwareClaim while its gossip was down). Pending
                        // entries wait for the next seal that at least 2 clocks agreed on.
                        // Reserved-name migration (inert until NAME_NFT_MIGRATION_EPOCH):
                        // once, at the first quorum seal at/after activation, before any of
                        // that epoch's entries.
                        // Restart-loss fix: commit what peers committed at the quorum seals
                        // this node missed (down, booting, transplanted, partitioned), BEFORE
                        // this epoch's entries — they may depend on those nonces. The backfill
                        // runs the name migration at its own epoch if the gap crosses it.
                        if sealed.quorum >= 2 && !setcert_apply::active(sealed.epoch) {
                            let prev = epoch_sync::last_committed(&chain_ref);
                            if prev > 0 && sealed_epoch > prev + 1 {
                                epoch_sync::backfill(&chain_ref, &sync_peers, prev + 1, sealed_epoch - 1,
                                    Some((&cmd_tx_for_seal, node_id_c.as_str()))).await;
                            }
                        }
                        if sealed.quorum >= 2 {
                            match identity_nft::migrate_reserved(&chain_ref, sealed_epoch) {
                                Ok(0) => {}
                                Ok(n) => info!("[epoch {}] reserved-name migration: {} names", sealed_epoch, n),
                                Err(e) => error!("[epoch {}] reserved-name migration failed: {}", sealed_epoch, e),
                            }
                        }
                        // Decide-by (SET_CERT_EPOCH): this epoch's entries are whatever the
                        // voters certify (setcert_node); the pool is not drained here.
                        let certified = setcert_apply::active(sealed_epoch);
                        if certified && sealed.quorum >= 2 {
                            setcert_node::on_seal(&chain_ref, &cmd_tx_for_seal, &node_id_c,
                                ckpt_sk.as_ref().as_ref(), sealed_epoch).await;
                        }
                        let pending = if certified {
                            Vec::new()
                        } else if sealed.quorum >= 2 {
                            chain_ref.drain_pending_for_seal(sealed_epoch)
                        } else {
                            if chain_ref.pending_count() > 0 {
                                info!("[epoch {}] solo seal — {} pending entries held for a quorum seal",
                                    sealed_epoch, chain_ref.pending_count());
                            }
                            Vec::new()
                        };
                        let mut committed_weight: u64 = 0;
                        if sealed.quorum >= 2 && pending.is_empty() && !certified {
                            epoch_sync::record(&chain_ref, sealed_epoch, &[]);
                        }
                        if !pending.is_empty() {
                            let total = pending.len();
                            // Hash order, then retry until no progress (epoch_sync::apply_set,
                            // shared with the restart backfill so both follow one rule).
                            let applied_set = epoch_sync::apply_set(&chain_ref, sealed_epoch, pending.clone(), None);
                            let applied = applied_set.len();
                            committed_weight = applied_set.iter().map(|(e, _)| entry_weight(e)).sum();
                            for (e, _) in &applied_set {
                                // Forward accepted non-system entry hashes to LoRaWAN devices.
                                if !tx::is_system_entry(e) {
                                    if let Some(ref lh) = lorawan_for_seal {
                                        if let Ok(hash_bytes) = hex::decode(e.hash()) {
                                            if let Ok(arr) = hash_bytes.try_into() { lh.queue_hash(arr); }
                                        }
                                    }
                                }
                            }
                            epoch_sync::record(&chain_ref, sealed_epoch, &applied_set);
                            info!("[epoch {}] committed {}/{} pending entries",
                                sealed_epoch, applied, total);
                        }

                        // Hardware conflict check: if our fingerprint is now claimed by
                        // a different account (lost the ordering race), exit immediately.
                        if !hw_fp.is_empty() {
                            let claim_key = format!("hw_claim:{}", hw_fp);
                            if let Some(bytes) = chain_ref.store.state_get(&claim_key) {
                                let claimer = String::from_utf8_lossy(&bytes);
                                if claimer != hw_acc.as_str() {
                                    eprintln!(
                                        "hone-node: hardware conflict at epoch {} — fingerprint \
                                         claimed by '{}'. Only one HONE account per physical \
                                         machine is allowed.", sealed_epoch, claimer
                                    );
                                    std::process::exit(1);
                                }
                            }
                        }

                        // Per-epoch seal-time processing (base fee, inference daemon, sweepers,
                        // unbonding/params/governance): quorum seals only, as a pure function of
                        // what was COMMITTED this epoch. It used to run on solo seals too and to
                        // weigh rejected entries, so a restarted or isolated node moved its
                        // base fee on its own and charged different fees afterwards (beastly
                        // vs grouchly, 2026-11-03: 15,000 hunits). epoch_sync runs the same
                        // tick for every epoch it backfills.
                        if sealed.quorum >= 2 {
                            if !certified { epoch_sync::epoch_tick(&chain_ref, sealed_epoch, committed_weight); }
                            // Decide jury, SHADOW: log outcomes (meta only), then vote on this
                            // epoch's judgment entries off the seal path — a slow or dead
                            // hone-decide can never block or crash the node.
                            decide_jury::shadow_tick(&chain_ref, sealed_epoch);
                            if decide_jury::shadow_enabled() && !decide_busy.swap(true, Ordering::SeqCst) {
                                let (c, t, me, busy) = (chain_ref.clone(), cmd_tx_for_seal.clone(), node_id_c.clone(), decide_busy.clone());
                                tokio::spawn(async move {
                                    decide_jury::vote_epoch(&c, &t, &me, sealed_epoch).await;
                                    busy.store(false, Ordering::SeqCst);
                                });
                            }
                        }

                        // Count unique active verifiers over last VERIFIER_ACTIVITY_TRACK_EPOCHS.
                        // Stored as `active_verifier_count` for auto-scaling min_verifiers per job.
                        {
                            use hone_types::VERIFIER_ACTIVITY_TRACK_EPOCHS;
                            let window_start = sealed_epoch.saturating_sub(VERIFIER_ACTIVITY_TRACK_EPOCHS);
                            let mut unique: std::collections::HashSet<String> = std::collections::HashSet::new();
                            for ep in window_start..=sealed_epoch {
                                for (k, _) in chain_ref.store.state_scan_prefix(&format!("infer_verify:{}:", ep)) {
                                    // key format: "infer_verify:{epoch}:{verifier}"
                                    if let Some(verifier) = k.strip_prefix(&format!("infer_verify:{}:", ep)) {
                                        unique.insert(verifier.to_string());
                                    }
                                }
                            }
                            let count = unique.len() as u64;
                            let _ = chain_ref.store.state_set("active_verifier_count", &count.to_le_bytes());
                        }

                        // Refresh the registered clock node set so quorum uses the live list.
                        let reg_clocks = clock::registered_clock_nodes(&chain_ref.store, sealed_epoch);
                        let reg_count = reg_clocks.len();
                        // Persist the validator snapshot for this epoch — used by fork choice
                        // and external auditors to verify quorum claims against the registered set.
                        let _ = chain_ref.store.state_set(
                            &format!("epoch_validators:{}", sealed_epoch),
                            &serde_json::to_vec(&reg_clocks).unwrap_or_default(),
                        );
                        // Reputation-weighted quorum (v1) — compute each registered clock's
                        // on-chain weight from committed-state-through-`sealed_epoch`, and anchor
                        // it to the NEXT epoch it governs (`sealed_epoch + 1`). Every node derives
                        // the identical weights for that epoch from the identical committed state,
                        // and a restarted node recomputes the same anchor (spec §9). Persist the
                        // snapshot like epoch_validators so the cohort can byte-diff it during the
                        // gate. Gate defaults OFF: until chain_param:weighted_quorum is set, the
                        // flat count rule governs and these weights are ignored. Branch-only until
                        // gated + Shin-in-person activation.
                        let govern_epoch = sealed_epoch + 1;
                        let wq_enabled = clock::weighted_quorum_active_for(&chain_ref.store, govern_epoch);
                        let clock_weights = clock::compute_clock_weights(&chain_ref.store, &reg_clocks);
                        let _ = chain_ref.store.state_set(
                            &format!("epoch_clock_weights:{}", govern_epoch),
                            &serde_json::to_vec(&clock_weights).unwrap_or_default(),
                        );
                        clock_ref.set_registered_clocks(reg_clocks);
                        clock_ref.set_clock_weights(govern_epoch, clock_weights, wq_enabled);

                        // Epoch entropy: XOR all winning seal hashes → SHA-256.
                        let seal_hashes: Vec<&str> = sealed.signing_clocks.iter().map(|_| {
                            // Use the winner seal_hash if present; fall back to empty string.
                            sealed.winner.as_ref().map(|w| w.seal_hash.as_str()).unwrap_or("")
                        }).collect();
                        let entropy = clock::compute_epoch_entropy(&seal_hashes);
                        let _ = chain_ref.store.state_set(
                            &format!("epoch_entropy:{}", sealed_epoch),
                            entropy.as_bytes(),
                        );

                        // REWARD FINALIZATION (BUG 6): rewards are NO LONGER emitted here at
                        // seal time off this node's LOCAL view of who sealed. Paying per-node
                        // at seal forks balances whenever two nodes cross the quorum threshold
                        // in different epochs (each pays a different set) — the fork we chased
                        // in DRYRUN_2CLOCK. Instead, emission is deferred to the finalized-epoch
                        // handler below, which fires only once this epoch's rewards_hash reaches
                        // quorum agreement across nodes, and pays from the DETERMINISTIC
                        // epoch_validators:{epoch} snapshot (identical on every node) — so all
                        // nodes emit byte-identical ClockReward and balances stay convergent.
                        // (reg_count kept for the diagnostic below.)
                        let quorum = clock::quorum();
                        if reg_count < quorum {
                            info!(
                                "[clock] epoch {}: {} registered clock(s) < quorum {} — sealing only, \
                                 rewards defer to finalization once quorum agrees",
                                sealed_epoch, reg_count, quorum
                            );
                        }

                        // Persist the sealed block — written after rewards so all entries are indexed.
                        chain_ref.write_sealed_block(sealed_epoch, seal_hash.as_str(), ts);

                        // State checkpoint (state_healer): after every seal-time mutation of
                        // this epoch, sign (E, reward cursor, balance root) and gossip it.
                        if sealed.quorum >= 2
                            && state_healer::checkpoint_due(sealed_epoch)
                            && state_healer::mode() != state_healer::Mode::Off
                        {
                            if let (Some(sk), true) = (ckpt_sk.as_ref().as_ref(), crate::sign_guard::ready()) {
                                match state_healer::take(&chain_ref, sealed_epoch) {
                                    Some(snap) => {
                                        if let Err(e) = state_healer::save(&ckpt_dir, &snap) {
                                            warn!("[healer] saving checkpoint {} failed: {}", sealed_epoch, e);
                                        }
                                        healer_s.own.lock().insert((snap.epoch, snap.cursor), snap.root.clone());
                                        let msg = state_healer::message(&chain_ref.chain_id, &node_id_c,
                                            snap.epoch, snap.cursor, &snap.root);
                                        let sig = {
                                            use ed25519_dalek::Signer;
                                            hex::encode(sk.sign(msg.as_bytes()).to_bytes())
                                        };
                                        let voters = catchup_voters(&chain_ref, snap.epoch);
                                        let v = healer_s.observe(snap.epoch, snap.cursor, &node_id_c, &snap.root, &node_id_c, &voters);
                                        // Peers' attestations may have arrived first.
                                        if let Some(state_healer::Verdict::Diverged { canonical, .. }) = v.clone() {
                                            if state_healer::on_verdict_at(v.as_ref().unwrap(), state_healer::mode(), snap.epoch)
                                                && state_healer::rate_ok(&healer_s.requested, (snap.epoch, snap.cursor))
                                            {
                                                if let Ok(data) = serde_json::to_vec(&serde_json::json!({
                                                    "type": "checkpoint_req", "node_id": node_id_c,
                                                    "epoch": snap.epoch, "cursor": snap.cursor, "root": canonical,
                                                })) {
                                                    let _ = cmd_tx_for_seal.send(NetCmd::Broadcast { topic: "hone/consensus", data }).await;
                                                }
                                            }
                                        }
                                        info!("[healer] checkpoint epoch {} cursor {} root {}", snap.epoch, snap.cursor, snap.root);
                                        if let Ok(data) = serde_json::to_vec(&serde_json::json!({
                                            "type": "checkpoint", "node_id": node_id_c, "epoch": snap.epoch,
                                            "cursor": snap.cursor, "root": snap.root, "sig": sig,
                                        })) {
                                            let _ = cmd_tx_for_seal.send(NetCmd::Broadcast { topic: "hone/consensus", data }).await;
                                        }
                                    }
                                    None => info!("[healer] checkpoint {} skipped (reward driver mid-walk)", sealed_epoch),
                                }
                            }
                        }

                        // Compute reward hash and broadcast consensus proposal.
                        let rewards_hash = clock::compute_rewards_hash(sealed_epoch, &chain_ref.store);
                        let proposal = clock::RewardProposal {
                            epoch: sealed_epoch,
                            node_id: node_id_c.clone(),
                            rewards_hash: rewards_hash.clone(),
                        };
                        clock_ref.receive_reward_proposal(proposal);
                        if state_healer::halted() { continue; }
                        if let Ok(data) = serde_json::to_vec(&serde_json::json!({
                            "epoch": sealed_epoch,
                            "node_id": node_id_c,
                            "rewards_hash": rewards_hash,
                        })) {
                            let _ = cmd_tx_for_seal.send(NetCmd::Broadcast {
                                topic: "hone/consensus",
                                data,
                            }).await; // tokio mpsc send is a no-op if not awaited (BUG 6)
                        }
                    }
                    Ok(_) => {}
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        warn!("clock sealed_rx lagged by {} events", n);
                    }
                    Err(_) => break,
                }
            }
        });
    }

    // Wire: finalized-epoch events → emit EpochFinalize entry
    {
        let mut finalized_rx = clock.subscribe_finalized();
        let chain_ref = chain.clone();
        let node_id_c = cfg.node_id.clone();
        let cmd_tx_fin = net_handle.cmd_tx.clone();
        tokio::spawn(async move {
            loop {
                match finalized_rx.recv().await {
                    Ok(fin) => {
                        // sealed_by comes from this node's epoch_validators:{E} snapshot,
                        // written by the seal handler. On a slow node (nebra) the peers'
                        // proposals can complete reward quorum BEFORE that snapshot exists:
                        // finalizing then wrote sealed_by=[] under a real rewards_hash, and
                        // the node paid nobody for the epoch while every other node paid
                        // (the nebra drift). A real hash is only finalized once the snapshot
                        // is present; we wait for it off the receive loop, and if it never
                        // appears the epoch stays unfinalized for catch-up/echo adoption.
                        if needs_validator_snapshot(&chain_ref.store, fin.epoch, &fin.rewards_hash) {
                            let (c, n, t) = (chain_ref.clone(), node_id_c.clone(), cmd_tx_fin.clone());
                            tokio::spawn(async move {
                                for _ in 0..180 {
                                    tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                                    if !needs_validator_snapshot(&c.store, fin.epoch, &fin.rewards_hash) {
                                        finalize_and_broadcast(&c, &n, &t, fin).await;
                                        return;
                                    }
                                }
                                warn!("[epoch {}] reward quorum reached but no validator snapshot after 90 s \
                                    — left unfinalized for catch-up", fin.epoch);
                            });
                            continue;
                        }
                        finalize_and_broadcast(&chain_ref, &node_id_c, &cmd_tx_fin, fin).await;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        warn!("finalized_rx lagged by {} events", n);
                    }
                    Err(_) => break,
                }
            }
        });
    }

    // ── Outbox re-gossip ──────────────────────────────────────────────────────
    // Gossip is fire-and-forget: an entry published before the mesh formed, or while a
    // peer was reconnecting, simply never reaches that peer, and nothing ever re-sent it
    // (the beastly HardwareClaim on 2026-10-29 was lost exactly this way). Re-send what
    // this node originated once per epoch for OUTBOX_EPOCHS; peers that already
    // committed it reject the repeat (tx.rs exactly-once), peers that missed it commit it.
    {
        let chain_c = chain.clone();
        let cmd_tx_c = net_handle.cmd_tx.clone();
        tokio::spawn(async move {
            let mut last_epoch = 0u64;
            loop {
                tokio::time::sleep(tokio::time::Duration::from_secs(5)).await;
                let cur = chain_c.current_epoch();
                if cur == last_epoch { continue; }
                last_epoch = cur;
                let items: Vec<(LedgerEntry, Option<String>, u64)> = {
                    let mut ob = chain_c.outbox.lock();
                    ob.retain(|(_, _, first)| cur <= first.saturating_add(chain::OUTBOX_EPOCHS));
                    ob.clone()
                };
                chain_c.outbox_persist();
                for (entry, sig, _) in items {
                    let Ok(entry_val) = serde_json::to_value(&entry) else { continue };
                    // "resend" varies the bytes so gossipsub does not drop it as a duplicate.
                    let envelope = serde_json::json!({"entry": entry_val, "sig": sig, "resend": cur});
                    if let Ok(data) = serde_json::to_vec(&envelope) {
                        let _ = cmd_tx_c.send(NetCmd::Broadcast { topic: "hone/entries", data }).await;
                    }
                }
            }
        });
    }

    // ── Catch-up reward consensus (sender) ────────────────────────────────────
    // Past epochs that never finalized block the contiguous reward driver forever. Every
    // clock re-votes them here, signed, in batches; each node tallies the votes with the
    // same rule as live finalization (clock.rs receive_catchup_votes) and emits the
    // EpochFinalize itself. Only epochs older than the live window are touched — recent
    // ones belong to the live seal-time consensus.
    if cfg.is_clock && signing_key.is_some() {
        let chain_c = chain.clone();
        let clock_c = clock.clone();
        let cmd_tx_c = net_handle.cmd_tx.clone();
        let node_id_c = cfg.node_id.clone();
        let sk_c = Arc::clone(&signing_key);
        tokio::spawn(async move {
            let batch: usize = mem_profile::get().catchup_batch;
            let interval = mem_profile::get().catchup_interval_secs;
            const LIVE_WINDOW: u64 = hone_types::NEGATIVE_ATTESTATION_WINDOW + 36;
            let mut cursor: u64 = 0;
            tokio::time::sleep(tokio::time::Duration::from_secs(60)).await;
            // Lowest epoch the reward driver still has to pay. reward_cursor() scans every
            // done key, so take it once and then advance with point reads.
            let mut floor = chain_c.store.reward_cursor().contiguous.saturating_add(1);
            loop {
                tokio::time::sleep(tokio::time::Duration::from_secs(interval)).await;
                let cur = chain_c.current_epoch();
                let upper = cur.saturating_sub(LIVE_WINDOW);
                while chain_c.store.state_get(&format!("epoch_finalized_done:{}", floor)).is_some() {
                    floor += 1;
                }
                if floor > upper { continue; }
                // Always start from the LOWEST unfinalized epoch: that is the one the
                // reward driver is blocked on, so it is re-voted every round until it
                // finalizes (a vote a peer missed costs one round, not a full sweep).
                if cursor < floor { cursor = floor; }
                while cursor <= upper && epoch_is_finalized(&chain_c, cursor) {
                    cursor += 1;
                }
                let mut votes: Vec<(u64, String)> = Vec::with_capacity(batch);
                let mut e = cursor;
                while e <= upper && votes.len() < batch {
                    if !epoch_is_finalized(&chain_c, e) {
                        // Catch-up votes "earned nothing" — never the local snapshot hash.
                        // The snapshot exists only where THIS node sealed the epoch (a solo
                        // seal writes one too), so after a partition the nodes' snapshot
                        // hashes differ and never reach quorum: the whole sweep then sticks
                        // on its first batch. The canonical hash is the same bytes on every
                        // node and finalizes with sealed_by=[] (finalize_sealers), so the
                        // epoch's reward recycles identically everywhere. See
                        // clock::no_reward_hash. The one exception, an epoch a peer already
                        // finalized live on our own snapshot hash, is co-signed from that
                        // peer's echo (adoptable_echoes).
                        votes.push((e, clock::no_reward_hash(e)));
                    }
                    e += 1;
                }
                if votes.is_empty() || state_healer::halted() || !crate::sign_guard::ready() { continue; }
                // Only clocks that are reward voters for these epochs count; others'
                // votes are ignored by every tally, so don't spam them.
                let Some(sk) = sk_c.as_ref().as_ref() else { continue };
                let msg = catchup_message(&chain_c.chain_id, &node_id_c, &votes);
                let sig = {
                    use ed25519_dalek::Signer;
                    hex::encode(sk.sign(msg.as_bytes()).to_bytes())
                };
                // Self-ingest, then gossip. "nonce" keeps re-sent batches from being
                // dropped as gossipsub duplicates.
                let n = clock_c.receive_catchup_votes(
                    &node_id_c, &votes,
                    |x| catchup_voters(&chain_c, x),
                    |x| epoch_is_finalized(&chain_c, x),
                );
                if n > 0 {
                    info!("[catchup] {} past epoch(s) reached reward quorum (own votes)", n);
                }
                if let Ok(data) = serde_json::to_vec(&serde_json::json!({
                    "type": "catchup",
                    "node_id": node_id_c,
                    "votes": votes,
                    "sig": sig,
                    "nonce": now_ms(),
                })) {
                    let _ = cmd_tx_c.send(NetCmd::Broadcast { topic: "hone/consensus", data }).await;
                }
            }
        });
    }

    // Auto-register as a clock node on startup if not already registered.
    // Holds this clock's own signed ClockNodeRegister envelope so the seal loop can
    // re-announce it to peers that connect AFTER the one-shot boot broadcast (which
    // hits an empty gossip mesh and is dropped, never retried). Populated on a
    // successful auto-register below. See DRYRUN_2CLOCK — registration propagation.
    let self_register_envelope: Arc<Option<Vec<u8>>>;
    if cfg.is_clock {
        let reg_key = format!("clock_reg:{}", cfg.node_id);
        let already_registered = chain.store.state_get(&reg_key).is_some();
        let mut captured_envelope: Option<Vec<u8>> = None;
        if !already_registered {
            let min_stake: u64 = chain.store.state_get("chain_param:clock_min_stake")
                .and_then(|b| serde_json::from_slice::<u64>(&b).ok())
                .unwrap_or(5 * 10_000_000_000);
            let balance = chain.store.get_balance(&cfg.node_id, hone_types::NATIVE_TOKEN);
            let epoch = chain.current_epoch();
            // During the bootstrap grace window the apply-layer (chain.rs) accepts a
            // stake-0 clock registration with no minimum and no debit — the POW-genesis
            // deadlock-breaker. The startup guard must honor grace too, or a fresh
            // zero-balance founder clock bails here before ever submitting, and never
            // registers ("0 registered clocks"). See DRYRUN_2CLOCK_2026-07-10.md, BUG 2.
            let in_grace = epoch <= hone_types::CLOCK_BOOTSTRAP_GRACE_END_EPOCH;
            if in_grace || balance >= min_stake {
                // In grace, offer whatever balance we have (may be 0); otherwise full min_stake.
                let stake = if in_grace { balance.min(min_stake) } else { min_stake };
                let pubkey = signing_pubkey_hex.as_deref().map(|s| s.to_owned());
                let entry = hone_types::LedgerEntry::ClockNodeRegister {
                    node_id: cfg.node_id.clone(),
                    stake,
                    epoch,
                    pubkey,
                    signature: None,
                };
                // Sign with posting key (accepted alongside active key for self-registration).
                let sig_hex: Option<String> = signing_key.as_ref().as_ref().and_then(|sk| {
                    crate::tx::canonical_signing_message(&entry, &chain.chain_id).ok().map(|msg| {
                        use ed25519_dalek::Signer;
                        hex::encode(sk.sign(msg.as_bytes()).to_bytes())
                    })
                });
                let sig_ref = sig_hex.as_deref();
                match crate::tx::validate_and_apply(&chain, &entry, sig_ref) {
                    Ok(hash) => {
                        info!("[clock] auto-registered '{}' as clock node (hash {})", cfg.node_id, hash);
                        // Broadcast WITH signature so peers can validate + apply it
                        // (a sig-less ClockNodeRegister is rejected on the receive side).
                        broadcast_signed_entry(&entry, sig_ref, &net_handle.cmd_tx).await;
                        // Capture for periodic re-announce to late-joining peers.
                        captured_envelope = signed_entry_envelope(&entry, sig_ref);
                    },
                    Err(e)   => warn!(
                        "[clock] auto-register failed for '{}': {} — \
                        check HONE_POSTING_KEY is the private key seed (not the public key) \
                        matching the posting key registered on-chain for this account, \
                        or call POST /api/clock/register manually with a signed payload",
                        cfg.node_id, e
                    ),
                }
            } else {
                warn!("[clock] '{}' has {} hunits, needs {} to register as clock node \
                    (bootstrap grace ended at epoch {}, now epoch {})",
                    cfg.node_id, balance, min_stake,
                    hone_types::CLOCK_BOOTSTRAP_GRACE_END_EPOCH, epoch);
            }
        } else {
            // Already registered on-chain (e.g. relaunch on an existing data dir).
            // Re-sign a ClockNodeRegister from the stored record so we can still
            // re-announce ourselves to peers that have never seen our registration.
            if let Some(sk) = signing_key.as_ref().as_ref() {
                if let Some(rec) = chain.store.state_get(&reg_key)
                    .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                {
                    let entry = hone_types::LedgerEntry::ClockNodeRegister {
                        node_id: cfg.node_id.clone(),
                        stake:   rec["stake"].as_u64().unwrap_or(0),
                        epoch:   rec["registered_epoch"].as_u64().unwrap_or(0),
                        pubkey:  rec["pubkey"].as_str().map(|s| s.to_owned()),
                        signature: None,
                    };
                    let sig_hex = crate::tx::canonical_signing_message(&entry, &chain.chain_id)
                        .ok()
                        .map(|msg| { use ed25519_dalek::Signer; hex::encode(sk.sign(msg.as_bytes()).to_bytes()) });
                    captured_envelope = signed_entry_envelope(&entry, sig_hex.as_deref());
                }
            }
        }
        self_register_envelope = Arc::new(captured_envelope);
    } else {
        self_register_envelope = Arc::new(None);
    }

    // Emit seals when this node is running as a clock peer
    if cfg.is_clock {
        let clock_ref = clock.clone();
        let cmd_tx = net_handle.cmd_tx.clone();
        let node_id_c = cfg.node_id.clone();
        let signing_key_c = Arc::clone(&signing_key);
        let signing_pubkey_c = Arc::clone(&signing_pubkey_hex);
        let self_reg_c = Arc::clone(&self_register_envelope);
        // Sync before submit (spec 6b): the signing guard knows who we are and our key.
        let chain_sg = chain.clone();
        crate::sign_guard::set_me(&node_id_c);
        if let Some(pk) = signing_pubkey_c.as_ref().as_ref() { crate::sign_guard::set_my_pubkey(pk); }
        // Epoch is relative to genesis, not Unix epoch.
        // genesis_ts is guaranteed set (init_genesis would have errored otherwise).
        let genesis_ts = cfg.genesis_timestamp.unwrap_or(0);
        tokio::spawn(async move {
            let mut last_sent: u64 = 0;
            let mut announced: u64 = 0; // epochs in which we re-announced our registration
            loop {
                tokio::time::sleep(tokio::time::Duration::from_millis(500)).await;
                let now = now_ms();
                let elapsed = now.saturating_sub(genesis_ts);
                let epoch = elapsed / hone_types::EPOCH_MS;
                if epoch > last_sent {
                    last_sent = epoch;

                    // Re-announce ourselves as a clock so peers that connected AFTER our
                    // one-shot boot broadcast still learn we exist (gossipsub does not
                    // replay to late joiners). This goes on the hone/clock-hello liveness
                    // topic, NOT hone/entries: a hello is applied WRITE-ONCE and never
                    // enters the pending pool, so repeating it every epoch cannot fork
                    // state_root — unlike the old re-broadcast that re-applied the
                    // registration with a grown stake. See DRYRUN_2CLOCK / BUG 6.
                    if let Some(hello_data) = self_reg_c.as_ref().as_ref() {
                        if announced < 20 || epoch % 20 == 0 {
                            announced += 1;
                            // `.await` REQUIRED: cmd_tx is a tokio mpsc::Sender, whose
                            // send() is a future that does NOTHING if dropped. `let _ =
                            // cmd_tx.send(..)` without .await silently no-ops — the clock
                            // never actually broadcast its hello, so peers never learned
                            // it was a clock and quorum never formed. (BUG 6 quorum block.)
                            let _ = cmd_tx.send(NetCmd::Broadcast {
                                topic: "hone/clock-hello",
                                data: hello_data.clone(),
                            }).await;
                        }
                    }

                    let seal_hash = {
                        use sha2::Digest;
                        let mut h = sha2::Sha256::new();
                        h.update(epoch.to_le_bytes());
                        hex::encode(h.finalize())
                    };
                    // node_id is the account name (for reward routing).
                    // pubkey is the ed25519 verifying key hex (for signature verification).
                    // Sync before submit (spec 6b): observe-only until synced and past the
                    // doppelganger wait; never a second seal for an epoch.
                    crate::sign_guard::tick(&chain_sg, &node_id_c, epoch);
                    if signing_key_c.as_ref().is_some() && !crate::sign_guard::may_sign(crate::sign_guard::SEAL, epoch) { continue; }
                    let sig_hex = signing_key_c.as_ref().as_ref().map(|sk| {
                        use ed25519_dalek::Signer;
                        let msg = format!("seal:{}:{}:{}:{}", epoch, seal_hash, node_id_c, now);
                        hex::encode(sk.sign(msg.as_bytes()).to_bytes())
                    });
                    if let Some(s) = &sig_hex { crate::sign_guard::signed(crate::sign_guard::SEAL, epoch, s); }
                    let seal = serde_json::json!({
                        "epoch_number": epoch,
                        "node_id": node_id_c,
                        "timestamp": now,
                        "seal_hash": seal_hash,
                        "signature": sig_hex,
                        "pubkey": *signing_pubkey_c,
                    });
                    // Healer halt: a node rebasing diverged state does not seal.
                    if state_healer::halted() { continue; }
                    // Self-ingest so we count toward quorum on single-node networks.
                    clock_ref.receive_seal(seal.clone());
                    if let Ok(data) = serde_json::to_vec(&seal) {
                        // `.await` REQUIRED — see clock-hello note above. Without it this
                        // seal broadcast was a silent no-op, so a peer clock never received
                        // this node's seal, never counted it toward quorum, and both nodes
                        // stayed "single clock, isolated" forever. (BUG 6 quorum block.)
                        let _ = cmd_tx.send(NetCmd::Broadcast {
                            topic: "hone/seals",
                            data,
                        }).await;
                    }
                }
            }
        });
    }

    // ── Finalizer ─────────────────────────────────────────────────────────────
    {
        let chain_ref = chain.clone();
        tokio::spawn(async move {
            finalize::run_finalizer(chain_ref, 10).await;
        });
    }

    // ── Cross-chain finality announcer ────────────────────────────────────────
    {
        let cc_module = Arc::new(cross_chain_finality::CrossChainFinalityModule::new(
            chain.clone(),
            cfg.data_dir.to_str().unwrap_or("."),
        ));
        let chain_id  = cfg.chain_id.clone();
        let account   = cfg.account.clone();
        tokio::spawn(async move {
            cross_chain_finality::run_announcer(cc_module, chain_id, account).await;
        });
    }

    // ── Inference marketplace daemon ──────────────────────────────────────────
    // No longer a free-running loop: it ran at a wall-clock moment inside each epoch, so
    // whether that epoch's sealed bids/completions were applied yet differed per node, and
    // awards/payments (balance moves) differed with it. It now runs in the seal handler,
    // right after the sealed epoch's entries are applied — the same point on every node.

    // Compute binary SHA-256 once at startup for software attestation in Mine entries.
    let software_hash = {
        use sha2::{Sha256, Digest};
        let self_path = std::env::current_exe().unwrap_or_default();
        match std::fs::read(&self_path) {
            Ok(bytes) => format!("sha256:{}", hex::encode(Sha256::digest(&bytes))),
            Err(e) => {
                tracing::warn!("software attestation: could not hash binary: {}", e);
                String::new()
            }
        }
    };

    // ── Hardware probe — auto-detect installed hardware, fill unset role flags ──
    // If an env var is explicitly set ("true"/"false"), that value wins.
    // If it is absent (not set at all), the probe result fills the gap.
    let capabilities = Arc::new(hardware_probe::probe(&cfg.data_dir).await);
    fn env_or_probe(var: &str, detected: bool) -> bool {
        match std::env::var(var) {
            Ok(v) => v == "true" || v == "1",
            Err(_) => detected,
        }
    }
    // Light (small-RAM) nodes default storage/worker off; an explicit env var still wins.
    let enable_storage = env_or_probe("HONE_STORAGE", prof.role_default(capabilities.disk_gb >= 10));
    let enable_service = env_or_probe("HONE_SERVICE", false);
    let enable_sensor  = env_or_probe("HONE_SENSOR",  capabilities.has_gnss);
    let enable_worker  = env_or_probe("HONE_WORKER",  prof.role_default(capabilities.has_ollama));
    let enable_mempool = env_or_probe("HONE_MEMPOOL", false);
    info!(
        "roles — miner={} clock={} storage={} service={} sensor={} worker={} mempool={}",
        cfg.is_miner, cfg.is_clock, enable_storage, enable_service,
        enable_sensor, enable_worker, enable_mempool,
    );

    // ── UDP multicast gossip — Phase 2 transport ────────────────────────────
    // Propagates light entries (bids) to LAN peers in <1ms via 239.1.1.1:6944.
    // Does NOT count toward peer_count — the zero-peers gate is libp2p-only.
    let udp_handle = {
        let (udp_gossip, handle) = udp_gossip::UdpGossip::new(
            chain.clone(),
            net_handle.cmd_tx.clone(),
            cfg.chain_id.clone(),
        );
        tokio::spawn(async move { udp_gossip.run().await });
        handle
    };

    // ── Mining (legacy direct-inference loop) ────────────────────────────────
    // NOTE: HONE_MINER submits Mine entries each epoch via a local Ollama call.
    // This bypasses the inference marketplace. New deployments should use
    // HONE_WORKER=true instead, which bids on posted jobs and earns job fees.
    if cfg.is_miner {
        let chain_ref = chain.clone();
        let account = cfg.account.clone();
        let genesis_ts = cfg.genesis_timestamp.unwrap_or(0);
        let cmd_for_miner = net_handle.cmd_tx.clone();
        let sw_hash_for_miner = software_hash.clone();
        tokio::spawn(async move {
            miner::run_miner(chain_ref, account, genesis_ts, cmd_for_miner, sw_hash_for_miner).await;
        });
    }

    // Shared counter: git packs served to remote clients this epoch.
    // Incremented by git_upload_pack in api.rs; consumed by storage.rs each heartbeat.
    let git_serve_queries = Arc::new(AtomicUsize::new(0));

    // ── Storage node (StorageHeartbeat each epoch) ───────────────────────────
    // HONE_STORAGE=true: proves bytes on disk each epoch, earns StorageReward.
    if enable_storage {
        let chain_ref   = chain.clone();
        let account     = cfg.account.clone();
        let data_dir    = cfg.data_dir.clone();
        let genesis_ts  = cfg.genesis_timestamp.unwrap_or(0);
        let cmd_storage = net_handle.cmd_tx.clone();
        let git_queries = git_serve_queries.clone();
        tokio::spawn(async move {
            storage::run_storage_node(chain_ref, account, data_dir, genesis_ts, cmd_storage, git_queries).await;
        });
    }

    // ── Service node (ServiceHeartbeat each epoch) ───────────────────────────
    // HONE_SERVICE=true: proves active container-hours, earns ServiceReward.
    // Covers general service nodes; LinkGit storage nodes set this flag too.
    if enable_service {
        let chain_ref   = chain.clone();
        let account     = cfg.account.clone();
        let genesis_ts  = cfg.genesis_timestamp.unwrap_or(0);
        let cmd_service = net_handle.cmd_tx.clone();
        tokio::spawn(async move {
            services::run_service_node(chain_ref, account, genesis_ts, cmd_service).await;
        });
    }

    // ── Sensor node (SensorDataCommit each epoch) ────────────────────────────
    // HONE_SENSOR=true: reads system sensors (CPU temp, uptime) and submits
    // SensorDataCommit each epoch, earning SensorReward.
    if enable_sensor {
        let chain_ref  = chain.clone();
        let account    = cfg.account.clone();
        let genesis_ts = cfg.genesis_timestamp.unwrap_or(0);
        let cmd_sensor = net_handle.cmd_tx.clone();
        tokio::spawn(async move {
            sensor::run_sensor_node(chain_ref, account, genesis_ts, cmd_sensor).await;
        });
    }

    // ── Worker (inference marketplace participant) ────────────────────────────
    // HONE_WORKER=true: watches the chain for posted inference jobs, bids on
    // them, calls Ollama when awarded, and submits InferenceJobComplete.
    if enable_worker {
        let chain_ref = chain.clone();
        let account = cfg.account.clone();
        let cmd_for_worker = net_handle.cmd_tx.clone();
        let udp_for_worker = udp_handle.clone();
        tokio::spawn(async move {
            worker::run_worker(chain_ref, account, cmd_for_worker, udp_for_worker).await;
        });
    }

    // ── TON wallet activation relay ───────────────────────────────────────────
    {
        let ton_cfg = crate::ton_relay::TonRelayConfig::from_env(&wallet_keys);
        if ton_cfg.enabled {
            let chain_c  = chain.clone();
            let cmd_tx_c = net_handle.cmd_tx.clone();
            tokio::spawn(async move {
                crate::ton_relay::run_ton_relay(chain_c, ton_cfg, cmd_tx_c).await;
            });
        }
    }

    // ── Broadcast channel (entries → net gossip) ──────────────────────────────
    let (tx_broadcast, _) = tokio::sync::broadcast::channel::<api::GossipEntry>(256);

    // Forward newly-accepted entries to gossip peers.
    // Wrap as {"entry": <json>, "sig": <hex_or_null>} so receiving nodes can
    // re-verify signatures for accounts that have registered keys.
    // For InferenceJobPost and InferenceJobComplete, also carry the actual
    // input_text / output_text so remote verifiers can assess quality.
    {
        let mut net_rx = tx_broadcast.subscribe();
        let cmd_tx = net_handle.cmd_tx.clone();
        let chain_ref = chain.clone();
        tokio::spawn(async move {
            loop {
                match net_rx.recv().await {
                    Ok((entry, sig)) => {
                        if let Ok(entry_val) = serde_json::to_value(&entry) {
                            let mut envelope = serde_json::json!({
                                "entry": entry_val,
                                "sig": sig,
                            });
                            // Attach plaintext so remote verifiers can judge quality.
                            match &entry {
                                LedgerEntry::InferenceJobPost { job_id, .. } => {
                                    if let Some(t) = chain_ref.store.state_get(
                                        &format!("infer_input:{}", job_id)
                                    ).and_then(|b| String::from_utf8(b).ok()) {
                                        envelope["input_text"] = serde_json::Value::String(t);
                                    }
                                }
                                LedgerEntry::InferenceJobComplete { job_id, .. } => {
                                    if let Some(t) = chain_ref.store.state_get(
                                        &format!("infer_output:{}", job_id)
                                    ).and_then(|b| String::from_utf8(b).ok()) {
                                        envelope["output_text"] = serde_json::Value::String(t);
                                    }
                                }
                                _ => {}
                            }
                            if let Ok(data) = serde_json::to_vec(&envelope) {
                                let _ = cmd_tx.send(NetCmd::Broadcast {
                                    topic: "hone/entries",
                                    data,
                                }).await; // tokio mpsc: no-op if not awaited (BUG 6)
                            }
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        warn!("net gossip tx lagged by {} entries", n);
                    }
                    Err(_) => break,
                }
            }
        });
    }

    // Shared peer count: updated by the net event loop, read by the API.
    let shared_peer_count = Arc::new(AtomicUsize::new(0));

    // Deferred HardwareClaim (see startup): wait for a peer, give gossipsub time to
    // exchange topic subscriptions, then queue it locally AND gossip it, exactly like
    // any other entry. Never committed while this node is alone.
    if let Some(hw_entry) = deferred_hw_claim.take() {
        let chain_c = chain.clone();
        let peers_c = shared_peer_count.clone();
        let txb = tx_broadcast.clone();
        let sk_c = Arc::clone(&signing_key);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(tokio::time::Duration::from_secs(5)).await;
                if peers_c.load(Ordering::Relaxed) > 0 { break; }
            }
            tokio::time::sleep(tokio::time::Duration::from_secs(45)).await;
            if peers_c.load(Ordering::Relaxed) == 0 {
                warn!("[hardware] lost peers before claim could be sent — not claiming this run");
                return;
            }
            // Re-stamp with the current epoch (stale-entry guard) and sign with the
            // account's posting key: every node verifies the claim before it can commit.
            let hw_entry = match hw_entry {
                LedgerEntry::HardwareClaim { account, fingerprint, hw_info, signed_by, .. } =>
                    LedgerEntry::HardwareClaim {
                        account, fingerprint, hw_info, signed_by,
                        epoch: chain_c.current_epoch(),
                    },
                other => other,
            };
            let sig = sk_c.as_ref().as_ref().and_then(|sk| {
                crate::tx::canonical_signing_message(&hw_entry, &chain_c.chain_id).ok().map(|msg| {
                    use ed25519_dalek::Signer;
                    hex::encode(sk.sign(msg.as_bytes()).to_bytes())
                })
            });
            if sig.is_none() {
                warn!("[hardware] no signing key — hardware claim not sent");
                return;
            }
            chain_c.push_pending(hw_entry.clone(), sig.clone());
            chain_c.outbox_push(hw_entry.clone(), sig.clone(), chain_c.current_epoch());
            let _ = txb.send((hw_entry, sig));
            info!("[hardware] signed claim queued and gossiped");
        });
    }

    // Shared relay counter: incremented each time a gossip entry is accepted into
    // the pending pool.  Consumed by the mempool heartbeat daemon each epoch.
    let mempool_relay_counter = Arc::new(AtomicUsize::new(0));

    // ── Storage sync (LinkGit object replication) ─────────────────────────────
    let (sync_tx, sync_rx) = tokio::sync::mpsc::channel::<storage_sync::RefAvailable>(256);
    {
        let store_for_sync = Arc::new(chain.store.clone());
        tokio::spawn(storage_sync::run(store_for_sync, sync_rx));
    }

    // Apply incoming network events to chain state
    {
        let chain_ref = chain.clone();
        let clock_ref = clock.clone();
        let peer_count_ref = shared_peer_count.clone();
        let relay_counter_ref = mempool_relay_counter.clone();
        let mut events = net_events;
        // Set-certificate messages get their own receiver: it skips everything else
        // cheaply, so it keeps up even when the main loop below falls behind.
        {
            let mut sc_events = events.resubscribe();
            let sc_chain = chain.clone();
            let sc_cmd_tx = net_handle.cmd_tx.clone();
            tokio::spawn(async move {
                loop {
                    match sc_events.recv().await {
                        Ok(NetworkEvent::SetCert { msg }) => {
                            setcert_node::on_msg(&sc_chain, &sc_cmd_tx, msg).await;
                        }
                        Ok(_) => {}
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                            warn!("setcert events lagged by {}", n);
                        }
                        Err(_) => break,
                    }
                }
            });
        }
        let gossip_genesis_ts = cfg.genesis_timestamp.unwrap_or(0);
        let echo_node_id = cfg.node_id.clone();
        let echo_sk = if cfg.is_clock { Arc::clone(&signing_key) } else { Arc::new(None) };
        let echo_cmd_tx = net_handle.cmd_tx.clone();
        let healer_n = healer.clone();
        let healer_dir = cfg.data_dir.clone();
        tokio::spawn(async move {
            loop {
                match events.recv().await {
                    Ok(NetworkEvent::PeerConnected { .. }) => {
                        let n = peer_count_ref.fetch_add(1, Ordering::Relaxed) + 1;
                        local_submit::PEER_COUNT.store(n, Ordering::Relaxed);
                        clock_ref.update_peers(n);
                    }
                    Ok(NetworkEvent::PeerDisconnected { .. }) => {
                        let prev = peer_count_ref.load(Ordering::Relaxed);
                        let n = prev.saturating_sub(1);
                        peer_count_ref.store(n, Ordering::Relaxed);
                        local_submit::PEER_COUNT.store(n, Ordering::Relaxed);
                        clock_ref.update_peers(n);
                    }
                    Ok(NetworkEvent::Entry { entry }) => {
                        // Extract and store any plaintext attached to the gossip envelope
                        // so the local verifier can access it later.
                        if let Some(job_id) = entry.get("entry")
                            .and_then(|e| e.get("InferenceJobPost"))
                            .and_then(|v| v.get("job_id"))
                            .and_then(|v| v.as_str())
                        {
                            if let Some(t) = entry.get("input_text").and_then(|v| v.as_str()) {
                                let _ = chain_ref.store.state_set(
                                    &format!("infer_input:{}", job_id), t.as_bytes());
                            }
                        }
                        if let Some(job_id) = entry.get("entry")
                            .and_then(|e| e.get("InferenceJobComplete"))
                            .and_then(|v| v.get("job_id"))
                            .and_then(|v| v.as_str())
                        {
                            if let Some(t) = entry.get("output_text").and_then(|v| v.as_str()) {
                                let _ = chain_ref.store.state_set(
                                    &format!("infer_output:{}", job_id), t.as_bytes());
                            }
                        }

                        // Unwrap gossip envelope {"entry": ..., "sig": ...}.
                        // Fall back to treating the whole value as the entry (legacy/direct format).
                        let (entry_val, sig) = if let Some(inner) = entry.get("entry") {
                            let sig = entry.get("sig")
                                .and_then(|v| v.as_str())
                                .filter(|s| !s.is_empty())
                                .map(str::to_owned);
                            (inner.clone(), sig)
                        } else {
                            (entry, None)
                        };
                        match tx::entry_from_json(&entry_val) {
                            Ok(e) => {
                                if tx::is_system_entry(&e) {
                                    // System entries (rewards, seals) are generated locally
                                    // on epoch seal — silently drop if received via gossip.
                                    tracing::trace!("ignoring gossiped system entry");
                                } else if matches!(e, hone_types::LedgerEntry::Mine { .. }) {
                                    // Mine entries must be in every node's DB before reward
                                    // hash is computed at epoch seal. Apply directly so the
                                    // reward consensus hash matches across all nodes.
                                    if let Err(err) = chain_ref.apply_entry(&e) {
                                        tracing::debug!("gossip Mine apply failed: {}", err);
                                    }
                                } else if let hone_types::LedgerEntry::ClockNodeRegister { node_id, .. } = &e {
                                    // Clock registration is WRITE-ONCE. A clock re-announces
                                    // itself every epoch (via hone/clock-hello and, for older
                                    // peers, re-broadcast on hone/entries), but the on-chain
                                    // record must be applied exactly once — re-applying it
                                    // later re-records the (by-then grown) stake on some nodes
                                    // but not others, forking state_root. If already in the
                                    // store, drop; otherwise apply write-once now (NOT via the
                                    // pending pool, whose per-epoch ordering also diverged).
                                    // See DRYRUN_2CLOCK / BUG 6.
                                    let reg_key = format!("clock_reg:{}", node_id);
                                    if chain_ref.store.state_get(&reg_key).is_some() {
                                        tracing::trace!("clock-register already applied for '{}', ignoring re-announce", node_id);
                                    } else if let Err(err) = tx::validate_and_apply(&chain_ref, &e, sig.as_deref()) {
                                        tracing::debug!("gossip ClockNodeRegister apply failed: {}", err);
                                    } else {
                                        info!("[clock] applied peer registration for '{}' (write-once)", node_id);
                                    }
                                } else {
                                    // User entries go into the pending pool and are applied
                                    // at epoch seal in deterministic hash order across all nodes.
                                    chain_ref.push_pending(e, sig);
                                    relay_counter_ref.fetch_add(1, Ordering::Relaxed);
                                }
                            }
                            Err(e) => tracing::debug!("net entry parse error: {}", e),
                        }
                    }
                    Ok(NetworkEvent::Block { .. }) => {
                        // Miners no longer produce blocks — block gossip is ignored.
                    }
                    Ok(NetworkEvent::EpochSeal { seal }) => {
                        // Drop seals from ghost peers that are more than 10 epochs stale.
                        let real_epoch = now_ms().saturating_sub(gossip_genesis_ts) / 30_000;
                        let stale = seal.get("epoch_number")
                            .and_then(|v| v.as_u64())
                            .map(|e| real_epoch > e + 10)
                            .unwrap_or(false);
                        if stale {
                            let seal_epoch = seal.get("epoch_number").and_then(|v| v.as_u64()).unwrap_or(0);
                            tracing::debug!("dropping stale seal epoch {} (real epoch {})", seal_epoch, real_epoch);
                        } else {
                            crate::sign_guard::observe_seal(&seal);
                            clock_ref.receive_seal(seal);
                        }
                    }
                    Ok(NetworkEvent::ClockHello { hello }) => {
                        // A clock liveness beacon: {"entry": <ClockNodeRegister>, "sig": ...}.
                        // Purely a propagation/liveness signal — it carries the sender's
                        // ORIGINAL signed registration so a late-joining peer can write it
                        // into its own store exactly once. It never re-applies (write-once
                        // guard below) and never enters the pending pool, so repeating it
                        // every epoch cannot fork state_root. See DRYRUN_2CLOCK / BUG 6.
                        let (inner, sig) = if let Some(e) = hello.get("entry") {
                            let s = hello.get("sig").and_then(|v| v.as_str())
                                .filter(|s| !s.is_empty()).map(str::to_owned);
                            (e.clone(), s)
                        } else {
                            (hello.clone(), None)
                        };
                        if let Ok(e @ hone_types::LedgerEntry::ClockNodeRegister { .. }) = tx::entry_from_json(&inner) {
                            if let hone_types::LedgerEntry::ClockNodeRegister { node_id, .. } = &e {
                                let reg_key = format!("clock_reg:{}", node_id);
                                if chain_ref.store.state_get(&reg_key).is_none() {
                                    match tx::validate_and_apply(&chain_ref, &e, sig.as_deref()) {
                                        Ok(_)  => info!("[clock] registered peer clock '{}' from hello (write-once)", node_id),
                                        Err(err) => tracing::debug!("clock-hello apply failed for '{}': {}", node_id, err),
                                    }
                                }
                            }
                        }
                    }
                    Ok(NetworkEvent::ConsensusProposal { epoch, rewards_hash, node_id }) => {
                        clock_ref.receive_reward_proposal(clock::RewardProposal {
                            epoch, rewards_hash, node_id,
                        });
                    }
                    Ok(NetworkEvent::StateCheckpoint { msg }) => {
                        let e = msg["epoch"].as_u64().unwrap_or(0);
                        let r = msg["cursor"].as_u64().unwrap_or(0);
                        let root = msg["root"].as_str().unwrap_or("").to_owned();
                        let voters = catchup_voters(&chain_ref, e);
                        match msg["type"].as_str().unwrap_or("") {
                            "checkpoint" => {
                                let node = msg["node_id"].as_str().unwrap_or("").to_owned();
                                let sig = msg["sig"].as_str().unwrap_or("");
                                let m = state_healer::message(&chain_ref.chain_id, &node, e, r, &root);
                                if let Err(err) = verify_clock_signature(&chain_ref, &node, m.as_bytes(), sig) {
                                    warn!("[healer] rejected checkpoint from '{}': {}", node, err);
                                    continue;
                                }
                                let v = healer_n.observe(e, r, &node, &root, &echo_node_id, &voters);
                                if let Some(state_healer::Verdict::Diverged { canonical, .. }) = v.clone() {
                                    if state_healer::on_verdict_at(v.as_ref().unwrap(), state_healer::mode(), e)
                                        && state_healer::rate_ok(&healer_n.requested, (e, r))
                                    {
                                        error!("[healer] requesting canonical snapshot {}/{} root {}", e, r, canonical);
                                        if let Ok(data) = serde_json::to_vec(&serde_json::json!({
                                            "type": "checkpoint_req", "node_id": echo_node_id,
                                            "epoch": e, "cursor": r, "root": canonical,
                                        })) {
                                            let _ = echo_cmd_tx.send(NetCmd::Broadcast { topic: "hone/consensus", data }).await;
                                        }
                                    }
                                }
                            }
                            "checkpoint_req" => {
                                // Serve only a snapshot whose root is the one asked for.
                                if let Some(snap) = state_healer::load(&healer_dir, e, r) {
                                    if snap.root == root && state_healer::rate_ok(&healer_n.served, (e, r)) {
                                        if let Ok(data) = serde_json::to_vec(&serde_json::json!({
                                            "type": "checkpoint_snap", "epoch": e, "cursor": r,
                                            "root": root, "snapshot": snap,
                                        })) {
                                            info!("[healer] serving checkpoint {}/{} ({} rows)", e, r, snap.rows.len());
                                            let _ = echo_cmd_tx.send(NetCmd::Broadcast { topic: "hone/consensus", data }).await;
                                        }
                                    }
                                }
                            }
                            "checkpoint_snap" if state_healer::mode() == state_healer::Mode::Heal => {
                                if e <= hone_types::SEAL_LAG_ACTIVATION_EPOCH + hone_types::SEAL_LAG_EPOCHS { continue; }
                                if !state_healer::halted() { continue; } // only a node that halted on a verdict rebases
                                let Some(canonical) = healer_n.diverged_from(e, r, &voters) else { continue };
                                let Ok(snap) = serde_json::from_value::<state_healer::Snapshot>(msg["snapshot"].clone()) else { continue };
                                if snap.epoch != e || snap.cursor != r { continue; }
                                match state_healer::heal(&chain_ref, &healer_dir, &canonical, &snap) {
                                    Ok(_) => { healer_n.own.lock().insert((e, r), canonical); }
                                    Err(err) => error!("[healer] snapshot {}/{} not applied: {}", e, r, err),
                                }
                            }
                            _ => {}
                        }
                    }
                    Ok(NetworkEvent::CatchupVotes { node_id, votes, sig, echo, snaps }) => {
                        // Signed by the voter's registered clock key, or ignored.
                        let msg = catchup_message(&chain_ref.chain_id, &node_id, &votes);
                        match verify_clock_signature(&chain_ref, &node_id, msg.as_bytes(), &sig) {
                            Ok(()) => {
                                // Validator snapshots for echoed epochs this node never sealed.
                                // Used only if one hashes to the quorum's rewards_hash.
                                if let Some(m) = snaps.as_object() {
                                    for (k, v) in m {
                                        if let Ok(e) = k.parse::<u64>() {
                                            if votes.iter().any(|(x, _)| *x == e) && !epoch_is_finalized(&chain_ref, e) {
                                                epoch_sync::offer_snapshot(e, v);
                                            }
                                        }
                                    }
                                }
                                // A peer is voting on epochs this node already finalized: it
                                // is missing votes (ours among them), and having finalized we
                                // no longer send them on our own. Echo our finalized hashes
                                // for those epochs once. Never echo an echo (no ping-pong).
                                if !echo {
                                    if let Some(sk) = echo_sk.as_ref().as_ref() {
                                        let mine: Vec<(u64, String)> = votes.iter()
                                            .filter_map(|(e, _)| chain_ref.store.get_epoch_meta(*e).ok().flatten()
                                                .filter(|m| m["finalized"].as_bool().unwrap_or(false))
                                                .and_then(|m| m["rewards_hash"].as_str().map(|h| (*e, h.to_owned()))))
                                            .collect();
                                        if !mine.is_empty() && node_id != echo_node_id && crate::sign_guard::ready() {
                                            let m = catchup_message(&chain_ref.chain_id, &echo_node_id, &mine);
                                            let esig = {
                                                use ed25519_dalek::Signer;
                                                hex::encode(sk.sign(m.as_bytes()).to_bytes())
                                            };
                                            if let Ok(data) = serde_json::to_vec(&serde_json::json!({
                                                "type": "catchup", "echo": true,
                                                "node_id": echo_node_id, "votes": mine,
                                                "sig": esig, "nonce": now_ms(),
                                            })) {
                                                let _ = echo_cmd_tx.send(NetCmd::Broadcast {
                                                    topic: "hone/consensus", data,
                                                }).await;
                                            }
                                        }
                                    }
                                }
                                // The converse: a peer echoes a hash it already FINALIZED for an
                                // epoch we have not. Our catch-up vote there is the no-reward
                                // hash, but if the echoed hash is exactly the rewards_hash over
                                // our own validator snapshot, the peer's finalize is the live
                                // seal-time quorum we took part in and missed applying (its
                                // EpochFinalize gossip was lost). Co-sign that hash instead of
                                // stalling on it forever. Only the snapshot hash is adopted,
                                // never an arbitrary one, and only from a reward voter.
                                if echo && node_id != echo_node_id {
                                    if let Some(sk) = echo_sk.as_ref().as_ref() {
                                        let adopt = adoptable_echoes(&chain_ref, &node_id, &votes);
                                        if !adopt.is_empty() && crate::sign_guard::ready() {
                                            let n = clock_ref.receive_catchup_votes(
                                                &echo_node_id, &adopt,
                                                |e| catchup_voters(&chain_ref, e),
                                                |e| epoch_is_finalized(&chain_ref, e),
                                            );
                                            info!("[catchup] co-signing {} epoch(s) {} finalized on our own \
                                                validator snapshot ({} reached quorum)", adopt.len(), node_id, n);
                                            let m = catchup_message(&chain_ref.chain_id, &echo_node_id, &adopt);
                                            let asig = {
                                                use ed25519_dalek::Signer;
                                                hex::encode(sk.sign(m.as_bytes()).to_bytes())
                                            };
                                            if let Ok(data) = serde_json::to_vec(&serde_json::json!({
                                                "type": "catchup", "echo": true,
                                                "node_id": echo_node_id, "votes": adopt,
                                                "sig": asig, "nonce": now_ms(),
                                            })) {
                                                let _ = echo_cmd_tx.send(NetCmd::Broadcast {
                                                    topic: "hone/consensus", data,
                                                }).await;
                                            }
                                        }
                                    }
                                }
                                let n = clock_ref.receive_catchup_votes(
                                    &node_id, &votes,
                                    |e| catchup_voters(&chain_ref, e),
                                    |e| epoch_is_finalized(&chain_ref, e),
                                );
                                if n > 0 {
                                    info!("[catchup] {} past epoch(s) reached reward quorum (votes from {})", n, node_id);
                                }
                            }
                            Err(err) => warn!("[catchup] rejected votes from '{}': {}", node_id, err),
                        }
                    }
                    // Handled by its own receiver (below), so votes and bodies never wait
                    // behind entry, seal or sync work and are not lost when this loop lags.
                    Ok(NetworkEvent::SetCert { .. }) => {}
                    Ok(NetworkEvent::SyncRequest { node_id, kind, from, to, hashes }) => {
                        // Clocks answer peers that missed epochs (gossip transport, see
                        // epoch_sync). "fin": a signed catch-up echo of our finalized hashes
                        // plus validator snapshots. "sets": our recorded entry sets.
                        // Bodies (checked by hash) and certs (voter signatures) verify themselves,
                        // so every node answers them, not only clocks: on 2026-11-11 the one node
                        // that had applied past 373,972 (ferryvps) is not a clock and never did.
                        if kind == "ents" || kind == "certs" {
                            if !epoch_sync::should_answer(&node_id, &kind, from) { continue; }
                            for m in setcert_node::answer(&chain_ref, &echo_node_id, &kind, from, to, &hashes) {
                                if let Ok(d) = serde_json::to_vec(&m) {
                                    let _ = echo_cmd_tx.send(NetCmd::Broadcast { topic: "hone/consensus", data: d }).await;
                                }
                            }
                            continue;
                        }
                        // "fin" / "sets" echoes are heavy and other clocks send the same:
                        // light nodes leave them to bigger nodes (mem_profile::serve_sync).
                        // Bodies and certs above are always answered (a light node may hold
                        // bodies nobody else does).
                        if !crate::mem_profile::get().serve_sync { continue; }
                        let Some(sk) = echo_sk.as_ref().as_ref() else { continue };
                        if !crate::sign_guard::ready() { continue; }
                        if !epoch_sync::should_answer(&node_id, &kind, from) { continue; }
                        let data = match kind.as_str() {
                            "fin" => {
                                let (votes, snaps) = epoch_sync::finalize_echo(&chain_ref, from, to);
                                if votes.is_empty() { continue; }
                                let m = catchup_message(&chain_ref.chain_id, &echo_node_id, &votes);
                                let esig = {
                                    use ed25519_dalek::Signer;
                                    hex::encode(sk.sign(m.as_bytes()).to_bytes())
                                };
                                info!("[epoch-sync] answering fin request from {} for {}..{}: {} epoch(s)",
                                    node_id, from, to, votes.len());
                                serde_json::to_vec(&serde_json::json!({
                                    "type": "catchup", "echo": true, "node_id": echo_node_id,
                                    "votes": votes, "sig": esig, "snaps": snaps, "nonce": now_ms(),
                                })).ok()
                            }
                            "sets" => {
                                let d = epoch_sync::sets_message(&chain_ref, &echo_node_id, from, to);
                                if d.is_some() { info!("[epoch-sync] answering sets request from {} for {}..{}", node_id, from, to); }
                                d
                            }
                            "ents" | "certs" => {
                                for m in setcert_node::answer(&chain_ref, &echo_node_id, &kind, from, to, &hashes) {
                                    if let Ok(d) = serde_json::to_vec(&m) {
                                        let _ = echo_cmd_tx.send(NetCmd::Broadcast { topic: "hone/consensus", data: d }).await;
                                    }
                                }
                                None
                            }
                            _ => None,
                        };
                        if let Some(data) = data {
                            let _ = echo_cmd_tx.send(NetCmd::Broadcast { topic: "hone/consensus", data }).await;
                        }
                    }
                    Ok(NetworkEvent::SyncSets { msg }) => {
                        let n = epoch_sync::receive_sets(&msg);
                        if n > 0 { info!("[epoch-sync] {} missed epoch set(s) received over gossip", n); }
                    }
                    Ok(NetworkEvent::GitRefAvailable { repo_id, owner, repo_name, commit_hash, peer_http }) => {
                        let _ = sync_tx.try_send(storage_sync::RefAvailable {
                            repo_id, owner, repo_name, commit_hash, peer_http,
                        });
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        warn!("net events lagged by {}", n);
                    }
                    Err(_) => break,
                }
            }
        });
    }

    // ── Contract engine ───────────────────────────────────────────────────────
    let contracts = Arc::new(ContractEngine::new(chain.clone()));

    // Deploy built-in system contracts on first start (idempotent).
    system_contracts::ensure_system_contracts(&chain, &contracts);

    // ── Testnet sim daemon ────────────────────────────────────────────────────
    // Runs on testnet by default (synthetic traffic for demos). MUST be disable-able:
    // it seeds balances and posts transfers independently on each node, which forks
    // state between two clocks and makes a real 2-clock consensus dry-run impossible
    // (see reports/DRYRUN_2CLOCK_2026-07-10.md fork observation). Set HONE_SIM=false
    // on any testnet node used to validate the actual clock/consensus path.
    let sim_enabled = std::env::var("HONE_SIM")
        .map(|v| !(v == "false" || v == "0"))
        .unwrap_or(true);
    if cfg.chain_id == TESTNET_CHAIN_ID && sim_enabled {
        let chain_ref = chain.clone();
        tokio::spawn(async move {
            sim::run(chain_ref).await;
        });
    } else if cfg.chain_id == TESTNET_CHAIN_ID {
        info!("[sim] disabled via HONE_SIM=false — no synthetic testnet traffic");
    }

    // ── Inference verifier ────────────────────────────────────────────────────
    {
        let chain_ref = chain.clone();
        let account   = cfg.account.clone();
        let cmd_tx    = net_handle.cmd_tx.clone();
        let bootstrap = cfg.bootstrap_peers.clone();
        tokio::spawn(async move {
            run_inference_verifier(chain_ref, account, cmd_tx, bootstrap).await;
        });
    }

    // ── Mempool heartbeat node ────────────────────────────────────────────────
    // HONE_MEMPOOL=true: reports entries relayed per epoch, earns MempoolReward.
    // Any running node already relays gossip — this just makes that work auditable.
    if enable_mempool {
        let chain_ref    = chain.clone();
        let account      = cfg.account.clone();
        let genesis_ts   = cfg.genesis_timestamp.unwrap_or(0);
        let cmd_mempool  = net_handle.cmd_tx.clone();
        let relay_ctr    = mempool_relay_counter.clone();
        tokio::spawn(async move {
            run_mempool_node(chain_ref, account, genesis_ts, cmd_mempool, relay_ctr).await;
        });
    }

    // ── Agent worker / verifier daemon ───────────────────────────────────────
    if std::env::var("HONE_AGENT_WORKER").map(|v| v == "true" || v == "1").unwrap_or(false)
        || std::env::var("HONE_AGENT_VERIFIER").map(|v| v == "true" || v == "1").unwrap_or(false)
    {
        let chain_ref = chain.clone();
        let account   = cfg.account.clone();
        let cmd_aw    = net_handle.cmd_tx.clone();
        let sk_ref    = signing_key.clone();
        tokio::spawn(async move {
            agent_worker::run(chain_ref, account, cmd_aw, sk_ref).await;
        });
    }

    // ── Work generator (synthetic inference demand) ───────────────────────────
    if std::env::var("HONE_WORK_GENERATOR").map(|v| v == "true" || v == "1").unwrap_or(false) {
        let chain_ref   = chain.clone();
        let account     = cfg.account.clone();
        let genesis_ts  = cfg.genesis_timestamp.unwrap_or(0);
        let cmd_wg      = net_handle.cmd_tx.clone();
        let sk_ref      = signing_key.clone();
        tokio::spawn(async move {
            work_generator::run(chain_ref, account, genesis_ts, cmd_wg, sk_ref).await;
        });
    }

    // ── Expiry sweepers (ensemble, session market, agent sessions, VRF) ─────────
    // Run in the seal handler at the sealed epoch (was a free-running 30 s timer whose
    // view of the state differed per node).

    // ── Model healer: REMOVED ───────────────────────────────────────────────────
    // The old healer polled an external Ollama daemon (pull/generate/tags) to keep
    // a named model resident. Ollama has been retired as HONE's inference engine —
    // the node runs the model itself via the embedded candle backend, which needs
    // no daemon to heal. The module and its HONE_MODEL_HEALER wiring are gone.

    // ── Chain health monitor ──────────────────────────────────────────────────
    let health_monitor = Arc::new(monitor::HealthMonitor::new());
    {
        let chain_ref  = chain.clone();
        let monitor_ref = health_monitor.clone();
        tokio::spawn(async move { monitor::run(chain_ref, monitor_ref).await; });
    }

    // ── Auto-updater ──────────────────────────────────────────────────────────
    {
        let data_dir = cfg.data_dir.clone();
        tokio::spawn(async move { updater::run(data_dir).await; });
    }

    // ── HTTP API ──────────────────────────────────────────────────────────────
    // The active model is the one the embedded engine serves (HONE_MODEL), or the
    // external INFERENCE_URL model — no Ollama tag query.
    let default_model = crate::miner::detect_model().await.unwrap_or_default();

    tracing::info!("software_hash: {}", &software_hash[..software_hash.len().min(24)]);

    let onion_address = tor::start_hidden_service(&chain, cfg.api_port, cfg.p2p_port).await;

    // ── Nostr relay transport — Phase 4 transport cascade ────────────────────
    // Propagates entries through the Nostr relay network for open-internet reach.
    // Nostr relay peers do NOT count toward peer_count — libp2p-only hardline intact.
    let nostr_handle =
        nostr_transport::start_nostr(chain.clone(), net_handle.cmd_tx.clone(), cfg.chain_id.clone()).await;

    // If Nostr is active, subscribe to the broadcast channel and forward every
    // accepted entry into the Nostr relay pool.
    if let Some(ref nh) = nostr_handle {
        let nh_clone = nh.clone();
        let mut nostr_rx = tx_broadcast.subscribe();
        tokio::spawn(async move {
            loop {
                match nostr_rx.recv().await {
                    Ok((entry, _sig)) => nh_clone.send_entry(entry),
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                        warn!("nostr broadcast rx lagged by {} entries", n);
                    }
                    Err(_) => break,
                }
            }
        });
    }

    // ── Matrix room transport — Phase 5 transport cascade ─────────────────────
    // Propagates entries through a federated Matrix room for global reach.
    // Matrix peers do NOT count toward peer_count — libp2p-only hardline intact.
    // Behind the optional `matrix` feature (off by default) — see
    // docs/PLAN_FABLE5_STABILIZATION.md Phase 0 for why (rustc ICE via matrix-sdk).
    #[cfg(feature = "matrix")]
    {
        let matrix_handle =
            matrix_transport::start_matrix(chain.clone(), net_handle.cmd_tx.clone()).await;

        // If Matrix is active, subscribe to the broadcast channel and forward every
        // accepted entry into the Matrix room.
        if let Some(ref mh) = matrix_handle {
            let mh_clone = mh.clone();
            let mut mx_rx = tx_broadcast.subscribe();
            tokio::spawn(async move {
                loop {
                    match mx_rx.recv().await {
                        Ok((entry, _sig)) => mh_clone.send_entry(entry),
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(n)) => {
                            warn!("matrix broadcast rx lagged by {} entries", n);
                        }
                        Err(_) => break,
                    }
                }
            });
        }
    }

    // ── I2P datagram transport — Phase 6 transport cascade ───────────────────
    // Propagates entries through the I2P garlic-routed mesh via SAM bridge.
    // I2P peers do NOT count toward peer_count — libp2p-only hardline intact.
    let i2p_handle =
        i2p::start_i2p(chain.clone(), net_handle.cmd_tx.clone()).await;

    let app_state = api::AppState {
        chain: chain.clone(),
        contracts,
        tx_broadcast,
        faucet_claims:     Arc::new(parking_lot::Mutex::new(std::collections::HashMap::new())),
        faucet_ip_claims:  Arc::new(parking_lot::Mutex::new(std::collections::HashMap::new())),
        agent_rate:        Arc::new(parking_lot::Mutex::new(std::collections::HashMap::new())),
        post_rate:         Arc::new(parking_lot::Mutex::new(std::collections::HashMap::new())),
        chain_challenges:  Arc::new(parking_lot::Mutex::new(std::collections::HashMap::new())),
        current_model:     Arc::new(tokio::sync::RwLock::new(default_model)),
        hw_fingerprint:    Arc::new(hw.fingerprint),
        hw_summary:        Arc::new(hw.summary),
        peer_count:        shared_peer_count,
        clock:             clock.clone(),
        software_hash:     Arc::new(software_hash),
        git_serve_queries: git_serve_queries.clone(),
        node_account:      Arc::new(cfg.account.clone()),
        signing_key:       signing_key.clone(),
        scientific:        Arc::new(scientific::ScientificEngine::new(chain.clone())),
        cross_chain:       Arc::new(cross_chain_finality::CrossChainFinalityModule::new(
            chain.clone(),
            cfg.data_dir.to_str().unwrap_or("."),
        )),
        secret_store: secret_store_arc,
        health_monitor,
        blob_bandwidth: Arc::new(blob_bandwidth::BlobBandwidthMeter::new()),
        capabilities,
        onion_address: Arc::new(onion_address),
        nostr_handle,
        #[cfg(feature = "matrix")]
        matrix_handle,
        i2p_handle,
        lorawan_handle,
    };
    api::serve(app_state, cfg.api_port).await?;

    Ok(())
}

use utils::now_ms;

// ── Inference verifier ────────────────────────────────────────────────────────
//
// Periodically scans for completed inference jobs from OTHER nodes, re-runs
// the same prompt via Ollama using the same model, and submits a verdict.
// Only verifies jobs whose model matches the locally configured HONE_MODEL.

async fn run_inference_verifier(
    chain:   Arc<Chain>,
    account: String,
    cmd_tx:  tokio::sync::mpsc::Sender<NetCmd>,
    bootstrap: Vec<String>,
) {
    use std::time::Duration;

    // The verifier re-evaluates other nodes' inference work with THIS node's own
    // embedded engine (or the sanctioned external INFERENCE_URL) — never a
    // separate Ollama daemon. Only jobs matching the locally selected model are
    // considered comparable.
    let local_model = crate::miner::detect_model().await.unwrap_or_default();

    let http = reqwest::Client::new();

    loop {
        tokio::time::sleep(Duration::from_secs(60)).await;

        let epoch = chain.current_epoch();
        let jobs = chain.store.state_scan_prefix("infer_job:");
        // Peers to try when IO text is not stored locally (the worker node has the actual
        // output): the live peer list, then the bootstrap peers; HONE_PEER_APIS overrides.
        let peer_apis = inference_peer_apis(&bootstrap);

        for (_, val) in jobs {
            use inference::JobState;
            let job: JobState = match serde_json::from_slice(&val) {
                Ok(v) => v, Err(_) => continue,
            };

            // Only verify completed jobs from other nodes.
            if job.winner.as_deref() == Some(account.as_str()) { continue; }
            if job.status != inference::JobStatus::Completed { continue; }

            let job_id = &job.job_id;
            let verdict_key = format!("infer_verdict:{}:{}", job_id, account);
            if chain.store.state_get(&verdict_key).is_some() { continue; }

            // Fetch IO text: check local store first, then fall back to peer APIs.
            let (input_text, output_text) = {
                let local_in = chain.store.state_get(&format!("infer_input:{}", job_id))
                    .and_then(|b| String::from_utf8(b).ok());
                let local_out = chain.store.state_get(&format!("infer_output:{}", job_id))
                    .and_then(|b| String::from_utf8(b).ok());

                if local_in.is_some() && local_out.is_some() {
                    (local_in.unwrap(), local_out.unwrap())
                } else {
                    let mut fetched_in = local_in;
                    let mut fetched_out = local_out;
                    for peer in &peer_apis {
                        if fetched_in.is_some() && fetched_out.is_some() { break; }
                        let url = format!("{}/api/inference/job/{}/io", peer, job_id);
                        if let Ok(r) = http.get(&url).timeout(Duration::from_secs(10)).send().await {
                            if let Ok(body) = r.json::<serde_json::Value>().await {
                                if fetched_in.is_none() {
                                    fetched_in = body["input_text"].as_str().map(str::to_owned);
                                }
                                if fetched_out.is_none() {
                                    fetched_out = body["output_text"].as_str().map(str::to_owned);
                                }
                            }
                        }
                    }
                    match (fetched_in, fetched_out) {
                        (Some(i), Some(o)) => (i, o),
                        _ => continue,
                    }
                }
            };

            // Ask the local model to evaluate whether the work was done.
            let meta_prompt = format!(
                "Task: {}\nResponse: {}\n\n\
                Did the AI assistant adequately complete the task?\n\
                Reply with exactly one word: APPROVED, REJECTED, or REVIEW.",
                input_text.chars().take(512).collect::<String>(),
                output_text.chars().take(512).collect::<String>(),
            );

            use crate::inference_engine::{self, ChatRequest, Message};
            let eng_req = ChatRequest {
                model: local_model.clone(),
                messages: vec![Message { role: "user".to_owned(), content: meta_prompt }],
                max_tokens: 20,
            };
            let verdict = match inference_engine::chat(eng_req).await {
                Ok(resp) => {
                    let text = resp.content.to_uppercase();
                    if text.contains("APPROVED") {
                        "approved"
                    } else if text.contains("REJECTED") || text.contains("REJECT") {
                        "rejected"
                    } else {
                        "review_required"
                    }
                }
                Err(_) => continue,
            };

            // Estimate value_score from output length + model (true score comes via claim flow)
            let output_tokens = (output_text.split_whitespace().count() as u64).max(1);
            let value_score = hone_types::inference_score(output_tokens, 0, &job.model);

            let entry = LedgerEntry::InferenceJobVerify {
                job_id:      job_id.clone(),
                verifier:    account.clone(),
                verdict:     verdict.to_owned(),
                value_score,
                reason:      None,
                reveal_salt: None,
                epoch,
                signed_by:   account.clone(),
            };
            // Signed and queued for consensus like any user entry (applied at seal on every node).
            if let Err(e) = local_submit::submit_own(&chain, &cmd_tx, &entry).await {
                warn!("verifier: verdict for job {} not submitted: {}", job_id, e);
                continue;
            }
            let _ = chain.store.state_set(&verdict_key, verdict.as_bytes());
            info!("verifier: job {} → {}", job_id, verdict);

            break; // one verdict per cycle
        }
    }
}

/// API base URLs of other nodes: HONE_PEER_APIS (comma list) if set, else the live peers'
/// ip4 addresses followed by the bootstrap peers'.
fn inference_peer_apis(bootstrap: &[String]) -> Vec<String> {
    if let Ok(v) = std::env::var("HONE_PEER_APIS") {
        return v.split(',').map(|s| s.trim().trim_end_matches('/').to_owned()).filter(|s| !s.is_empty()).collect();
    }
    let mut addrs: Vec<String> = peer_ident::list().into_iter().map(|p| p.address).collect();
    addrs.extend(bootstrap.iter().cloned());
    epoch_sync::api_urls(&addrs)
}

// ── reward driver restart recovery ────────────────────────────────────────────

/// Highest epoch E such that `epoch_finalized_done:{1..=E}` are ALL present — i.e. the
/// last epoch this node has contiguously applied rewards for.
///
/// BUG 6 residual (Grouchly `7c1f9e83`): the reward driver's `last_rewarded` lives in
/// memory and reset to 0 every restart, while `Chain::current_epoch` restores from
/// RocksDB. The driver's `start` floor (`safe_tip.saturating_sub(64)`) then skipped
/// everything below the window on the first tick after a restart — an ordinary deploy or
/// crash, no adversarial network needed. `epoch_finalized_done` is already persisted per
/// epoch, so the durable truth is right there; we just have to read it back.
///
/// CONTIGUOUS is the whole point, mirroring the driver's own advance rule: we stop at the
/// first missing epoch and return the one before it, so an unresolved gap is where we
/// resume, never something we start above. Returns 0 on a fresh node (no keys), which
/// correctly means "nothing rewarded yet."
/// Where the driver resumes after a restart: the highest epoch applied contiguously
/// **from this node's own reward floor**.
///
/// It used to walk up from epoch 1, and on a backdated chain that is catastrophic: epoch 1
/// is never applied (the driver aligns its start to the tracking window), so this returned
/// 0 on a node with real history. Returning 0 makes the driver treat the restart as a COLD
/// START, which jumps the floor to `cur - NEGATIVE_ATTESTATION_WINDOW` and **silently skips
/// the entire backlog below it** — exactly the silent fork the residual fix
/// (Grouchly 7c1f9e83) exists to prevent, reintroduced through the front door.
///
/// Observed on live mainnet after the quorum-loss deploy: floor 72768, contiguous 72790,
/// highest applied 73215, but only 152 epochs applied across a 447-epoch span. The driver
/// was paying the tip and had abandoned ~295 epochs, so the recycle divergence between the
/// two clocks stayed frozen at 3,139,6xx,xxx,xxx hunits instead of closing.
///
/// Floor-relative resume keeps the guarantee that matters — a restart can never outrun an
/// unresolved gap — while not mistaking "started above epoch 1" for "has done nothing".
/// Message a catch-up vote batch is signed over. Deterministic: votes re-serialize
/// identically from the parsed form on every node.
fn catchup_message(chain_id: &str, node_id: &str, votes: &[(u64, String)]) -> String {
    use sha2::Digest;
    let body = serde_json::to_string(votes).unwrap_or_default();
    let digest = hex::encode(sha2::Sha256::digest(body.as_bytes()));
    format!("hone-catchup:{}:{}:{}", chain_id, node_id, digest)
}

/// Who votes on a past epoch's rewards: that epoch's registered full-node clocks
/// (its epoch_validators snapshot). An epoch with no snapshot (nothing sealed it — the
/// network was down) is voted on by the current reward voters.
fn catchup_voters(chain: &Chain, epoch: u64) -> Vec<String> {
    let snap = chain.store
        .state_get(&format!("epoch_validators:{}", epoch))
        .and_then(|b| serde_json::from_slice::<Vec<String>>(&b).ok());
    match snap {
        Some(v) => clock::reward_voters(&v),
        None => clock::reward_voters(
            &clock::registered_clock_nodes(&chain.store, chain.current_epoch())),
    }
}

/// Verify a clock's signature against the keys the chain binds to that clock: the
/// pubkey in its on-chain clock registration (the key its seals are signed with), then
/// the account's posting and active keys.
fn verify_clock_signature(chain: &Chain, node_id: &str, msg: &[u8], sig_hex: &str) -> anyhow::Result<()> {
    use ed25519_dalek::{Signature, VerifyingKey};
    let mut keys: Vec<String> = Vec::new();
    if let Some(pk) = chain.store.state_get(&format!("clock_reg:{}", node_id))
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v["pubkey"].as_str().map(str::to_owned))
    {
        keys.push(pk);
    }
    if let Ok(Some(acct)) = chain.store.get_account(node_id) {
        for role in ["posting", "active"] {
            if let Some(k) = acct["keys"][role].as_str() { keys.push(k.to_owned()); }
        }
    }
    let sig: [u8; 64] = hex::decode(sig_hex)?.try_into()
        .map_err(|_| anyhow::anyhow!("signature must be 64 bytes"))?;
    let sig = Signature::from_bytes(&sig);
    let ok = keys.iter().any(|k| {
        hex::decode(k).ok()
            .and_then(|b| <[u8; 32]>::try_from(b).ok())
            .and_then(|a| VerifyingKey::from_bytes(&a).ok())
            .map(|vk| vk.verify_strict(msg, &sig).is_ok())
            .unwrap_or(false)
    });
    anyhow::ensure!(ok, "signature does not match clock '{}' registration or account keys", node_id);
    Ok(())
}

/// True when `rewards_hash` pays validators but this node has not yet written its
/// `epoch_validators:{epoch}` snapshot (see the finalized-epoch handler).
fn needs_validator_snapshot(store: &Store, epoch: u64, rewards_hash: &str) -> bool {
    if rewards_hash == clock::no_reward_hash(epoch) { return false; }
    let key = format!("epoch_validators:{}", epoch);
    if store.state_get(&key).is_some() { return false; }
    // Missed the seal: adopt the registered-clock snapshot only if it reproduces the hash.
    match clock::derive_validator_snapshot(store, epoch, rewards_hash)
        .or_else(|| epoch_sync::offered_snapshot(epoch, rewards_hash))
    {
        Some(bytes) => store.state_set(&key, &bytes).is_err(),
        None => true,
    }
}

/// Write this node's EpochFinalize for `fin` and gossip it (live epochs only).
async fn finalize_and_broadcast(
    chain_ref: &Arc<Chain>,
    node_id_c: &str,
    cmd_tx_fin: &tokio::sync::mpsc::Sender<NetCmd>,
    fin: clock::FinalizedEpoch,
) {
    let sealers = finalize_sealers(&chain_ref.store, fin.epoch, &fin.rewards_hash);
    let state_root = chain_ref.store.balance_merkle_root();
    let entry = LedgerEntry::EpochFinalize {
        epoch: fin.epoch,
        node_id: node_id_c.to_owned(),
        rewards_hash: fin.rewards_hash,
        quorum: fin.quorum as u64,
        sealed_by: sealers,
        state_root,
        timestamp: now_ms(),
    };
    if let Err(e) = chain_ref.apply_entry(&entry) {
        warn!("EpochFinalize apply failed (epoch {}): {}", fin.epoch, e);
    }
    // Catch-up finalizes are tallied by every node from the signed votes; not gossiped.
    if fin.epoch.saturating_add(hone_types::NEGATIVE_ATTESTATION_WINDOW + 36) < chain_ref.current_epoch() {
        return;
    }
    if let Ok(data) = serde_json::to_vec(&serde_json::json!({"entry": entry})) {
        let _ = cmd_tx_fin.send(NetCmd::Broadcast { topic: "hone/entries", data }).await;
    }
}

/// `sealed_by` for the EpochFinalize this node writes once `epoch` reaches reward quorum
/// on `rewards_hash`. The canonical no-reward hash pays nobody, whatever local snapshot
/// this node holds — otherwise a node that solo-sealed the epoch would pay its snapshot
/// while a node without one recycles, and state_root forks.
fn finalize_sealers(store: &Store, epoch: u64, rewards_hash: &str) -> Vec<String> {
    if rewards_hash == clock::no_reward_hash(epoch) {
        return Vec::new();
    }
    store.state_get(&format!("epoch_validators:{}", epoch))
        .and_then(|b| serde_json::from_slice::<Vec<String>>(&b).ok())
        .unwrap_or_default()
}

/// From a peer's echo of its finalized hashes, the (epoch, hash) pairs this node co-signs:
/// epochs not finalized here, echoed by a reward voter of that epoch, whose hash is the
/// rewards_hash over THIS node's own validator snapshot (never the no-reward hash, which
/// needs no adopting).
fn adoptable_echoes(chain: &Chain, from: &str, votes: &[(u64, String)]) -> Vec<(u64, String)> {
    votes.iter()
        .filter(|(e, h)| {
            !epoch_is_finalized(chain, *e)
                && *h != clock::no_reward_hash(*e)
                && !needs_validator_snapshot(&chain.store, *e, h)
                && *h == clock::compute_rewards_hash(*e, &chain.store)
                && catchup_voters(chain, *e).iter().any(|v| v == from)
        })
        .cloned()
        .collect()
}

fn epoch_is_finalized(chain: &Chain, epoch: u64) -> bool {
    chain.store.get_epoch_meta(epoch).ok().flatten()
        .map(|m| m["finalized"].as_bool().unwrap_or(false))
        .unwrap_or(false)
}

fn highest_contiguous_rewarded(chain: &Chain) -> u64 {
    chain.store.reward_cursor().contiguous
}

/// Retained for the tests that pin the old epoch-1-relative behaviour explicitly.
#[cfg(test)]
fn highest_contiguous_rewarded_from_epoch_one(chain: &Chain) -> u64 {
    let done: std::collections::HashSet<u64> = chain.store
        .state_scan_prefix("epoch_finalized_done:")
        .into_iter()
        .filter_map(|(k, _)| k.rsplit(':').next().and_then(|s| s.parse::<u64>().ok()))
        .collect();
    if done.is_empty() {
        return 0;
    }
    // Walk up from 1 while each epoch is present. Bounded by the highest key, so a
    // sparse/corrupt set can't spin.
    let max = done.iter().copied().max().unwrap_or(0);
    let mut e = 0u64;
    while e < max && done.contains(&(e + 1)) {
        e += 1;
    }
    e
}

// ── txglobal backfill ─────────────────────────────────────────────────────────

/// Scan txhist: and write any missing txglobal: entries.
/// Runs once at startup — safe to repeat, skips existing keys.
fn backfill_txglobal(chain: &Chain) {
    // A one-time index migration, but it re-scanned every txhist row on EVERY start:
    // minutes on a Pi (nebra), long enough for its health check to restart the node in
    // a loop. Index only (not in state_root), so a local done-marker is safe.
    const DONE: &str = "txglobal_backfill_done";
    if chain.store.state_get(DONE).is_some() { return; }
    let all: Vec<(String, Vec<u8>)> = chain.store.state_scan_prefix("txhist:");
    let mut written = 0usize;
    for (key, val) in all {
        // key: txhist:{account}:{epoch:016x}:{role}:{hash}
        let parts: Vec<&str> = key.splitn(5, ':').collect();
        if parts.len() < 5 { continue; }
        let epoch_hex  = parts[2];
        let hash_prefix = parts[4];
        let global_key = format!("txglobal:{}:{}", epoch_hex, hash_prefix);
        if chain.store.state_get(&global_key).is_some() { continue; }
        if let Err(e) = chain.store.state_set(&global_key, &val) {
            tracing::warn!("backfill_txglobal: {}", e);
        } else {
            written += 1;
        }
    }
    if written > 0 {
        tracing::info!("txglobal backfill: {} entries written", written);
    }
    let _ = chain.store.state_set(DONE, b"1");
}

// ── Epoch reward distribution ─────────────────────────────────────────────────

/// Distribute the epoch's reward pool: mandatory reserve split first, then
/// Layer D infrastructure base, then Layer B dynamic activity pools.
///
/// Layer A scalar and Layer C fee boost are computed here but the full EMA
/// state persistence comes in a follow-up; for now they fall back to 1.0.
/// Compute and APPLY this epoch's rewards (clock, testnet, work-pool) + recycle + decay
/// as a PURE SYNC function of `clock_sealers` (the winning EpochFinalize's `sealed_by`)
/// plus already-replicated store state. No network, no async.
///
/// BUG 6: this is called from apply_entry's winning-EpochFinalize branch (via a callback
/// registered identically on every node), so every node runs it in the same serialized
/// order off the same inputs → byte-identical balance mutation → convergent state_root.
/// The per-reward gossip broadcast that used to live here is REMOVED: once every node
/// replay-derives rewards from the winning entry, gossiping the ClockReward entries is
/// redundant AND dangerous — ClockReward's apply arm has no per-epoch idempotency guard,
/// so a received-then-recomputed reward would double-credit. The EpochFinalize entry is
/// the only thing that gossips; rewards are a pure function of it.
/// Credit the recycle fund AND advance the durable cumulative counter.
///
/// The fund's *balance* is not the same as "total ever recycled": from
/// RECYCLE_ERA onward the epoch budget is drawn FROM the fund, so the balance
/// falls again. Anyone reading liquidity history off the balance alone would see
/// recycling apparently reverse. `supply:recycled_cumulative` is monotonic and
/// survives restarts, so it is the honest lifetime figure.
fn recycle_credit(chain: &Chain, amount: u64) {
    let _ = recycle_credit_checked(chain, amount);
}

/// As `recycle_credit`, but surfaces the credit failure instead of swallowing it.
///
/// The genesis-gap caller needs this: it must only set its write-once guard if the
/// credit actually landed, because a guard set over a failed credit can never retry
/// and leaves that node permanently short against every node where it succeeded.
/// The counter is advanced only on a successful credit, so the two can never
/// disagree about whether the tokens exist.
fn recycle_credit_checked(chain: &Chain, amount: u64) -> anyhow::Result<()> {
    if amount == 0 { return Ok(()); }
    chain.store.credit(
        hone_types::RECYCLE_FUND_ACCOUNT, hone_types::NATIVE_TOKEN, amount)?;
    bump_recycled_cumulative(chain, amount as u128);
    Ok(())
}

fn bump_recycled_cumulative(chain: &Chain, amount: u128) {
    let prev = read_recycled_cumulative(chain);
    let _ = chain.store.state_set(
        "supply:recycled_cumulative",
        prev.saturating_add(amount).to_string().as_bytes());
}

fn read_recycled_cumulative(chain: &Chain) -> u128 {
    chain.store.state_get("supply:recycled_cumulative")
        .and_then(|v| String::from_utf8(v).ok())
        .and_then(|s| s.trim().parse::<u128>().ok())
        .unwrap_or(0)
}

/// One-time repair for chains where the genesis-gap credit landed WITHOUT being
/// counted (any chain that ran a binary before the bypass was fixed).
///
/// Live mainnet is such a chain: the gap credit fired at F and went straight to the
/// fund via `store.credit`, so `supply:recycled_cumulative` under-reported lifetime
/// recycling by exactly `genesis_gap_recycle_hunits(F)` — 145,534 HONE. The write-once
/// `genesis_gap_recycled` guard means the credit itself can never re-fire, so no code
/// change fixes the figure going forward; it has to be repaired once, explicitly.
///
/// Deterministic and node-independent: the amount is a pure function of `F`, which is
/// durable in `genesis_first_sealed_epoch`, so every node computes the same number
/// from its own state. Safe to run on every startup — `genesis_gap_counted` makes it
/// idempotent, and a chain that started on the fixed code sets that guard at credit
/// time and skips this entirely.
///
/// This does NOT touch balances, only the counter. The counter is not part of
/// `state_root` (which covers the balance tree) and has no consensus reader — it is
/// read by `/api/supply` alone — so repairing it cannot fork the chain. Balances were
/// already correct; it was only the record of them that was wrong.
fn repair_recycled_cumulative(chain: &Chain) {
    if chain.store.state_get("genesis_gap_counted").is_some() {
        return; // already counted, or credited by the fixed path
    }
    if chain.store.state_get("genesis_gap_recycled").is_none() {
        return; // gap credit has not fired yet — the fixed path will count it
    }
    let Some(f) = chain.store.state_get("genesis_first_sealed_epoch")
        .and_then(|v| String::from_utf8(v).ok())
        .and_then(|s| s.trim().parse::<u64>().ok())
    else {
        warn!("[supply] genesis gap credited but genesis_first_sealed_epoch is unreadable — \
               cannot compute the uncounted amount; recycled_cumulative stays low. \
               /api/supply will report accounting_ok=false rather than hide it.");
        return;
    };
    let missed = hone_types::genesis_gap_recycle_hunits(f) as u128;
    if missed == 0 {
        let _ = chain.store.state_set("genesis_gap_counted", b"1");
        return;
    }
    let before = read_recycled_cumulative(chain);
    bump_recycled_cumulative(chain, missed);
    if let Err(err) = chain.store.state_set("genesis_gap_counted", b"1") {
        error!("[supply] recycled_cumulative repaired ({} -> {}) but the guard write failed: {} \
                — MUST NOT repair twice; investigate before restart",
               before, before.saturating_add(missed), err);
        return;
    }
    info!("[supply] one-time repair: genesis-gap credit at F={} was applied but never counted; \
           recycled_cumulative {} -> {} (+{} hunits). Balances unchanged — the tokens were always \
           in the fund, only the lifetime record was short.",
          f, before, before.saturating_add(missed), missed);
}

fn emit_epoch_rewards(
    epoch: u64,
    clock_sealers: &[String],
    chain: &Arc<Chain>,
) {
    // Sweep expired pending token transfers → refund sender.
    sweep_expired_pending_transfers(epoch, chain);
    // Sweep expired agentic tasks → refund escrow.
    agent_task::sweep_expired(chain, epoch);

    let raw_pool = if era(epoch) >= RECYCLE_ERA {
        let fund = chain.store.get_balance(RECYCLE_FUND_ACCOUNT, NATIVE_TOKEN);
        ((fund as u128 * RECYCLE_REWARD_RATE) / RECYCLE_REWARD_DENOM) as u64
    } else {
        block_reward_at(epoch)
    };
    if raw_pool == 0 { return; }

    // ── Layer A: long-term global network health scalar ───────────────────────
    // Read both EMA values from the PREVIOUS epoch (cold-start default = full health).
    // The scalar is applied to raw_pool before the 2% reserve split so the entire
    // epoch ceiling — including reserve contributions — scales with long-run health.
    // Damped tokens (raw_pool − adjusted_pool) go to the recycle fund immediately.
    let read_layer_a_ema = |key: &str| -> u64 {
        chain.store.state_get(key)
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .and_then(|j| j["ema"].as_u64())
            .unwrap_or(LAYER_A_SCALAR_DENOM) // default: full health until EMAs warm up
    };
    let layer_a_fast_prev = read_layer_a_ema("layer_a:fast_ema");
    let layer_a_slow_prev = read_layer_a_ema("layer_a:slow_ema");
    let long_term_scalar  = layer_a_scalar(layer_a_fast_prev, layer_a_slow_prev);
    let adjusted_pool     = (raw_pool as u128 * long_term_scalar as u128 / LAYER_A_SCALAR_DENOM as u128) as u64;
    let layer_a_damped    = raw_pool.saturating_sub(adjusted_pool);
    if layer_a_damped > 0 {
        recycle_credit(chain, layer_a_damped);
    }
    let raw_pool = adjusted_pool; // shadow: all downstream logic operates on the scaled pool

    // ── Mandatory 2% reserve split (Layer D, always fires) ───────────────────
    // 1.5% → recycle fund  |  0.4% → testnet fund  |  0.1% → treasury (DAO)
    let reserve_total  = (raw_pool as u128 * 2 / 100) as u64;
    // Testnet is NOT a fixed skim off the ceiling any more (Shin, 2026-07-29): it is
    // sized on what was actually EARNED this epoch and paid at the bottom of this
    // function, once `distributed` is known. A budget-proportional top-up accrued
    // 0.4% every epoch whether or not a single testnet operator existed — tokens
    // emitted, nobody earned them, and they sat in a pool instead of recycling,
    // which is the one thing the conservation rule forbids.
    // Neither testnet nor treasury skims the ceiling any more (Shin, 2026-07-29).
    // Both are funded as a share of EARNINGS, carved from the earners' pool further
    // down, so a dead epoch funds neither. What used to be their 0.5% of the budget
    // now stays in the 2% reserve and recycles.
    let testnet_top_up = 0u64;
    let treasury_split = 0u64;
    let recycle_split  = reserve_total
        .saturating_sub(testnet_top_up)
        .saturating_sub(treasury_split);                                  // 1.5%
    // ── Layer D clock base: carved from the epoch budget, NOT minted on top ──
    // The clock reward is part of the capped block-reward emission (whitepaper
    // §1.2 Layer D), never an additive mint. Each SEALING clock node has a fixed
    // base_clock_reward allotment this epoch; the total is carved out of the budget
    // here so total emission can never exceed block_reward_at(epoch). Sealers earn
    // their allotment scaled by uptime; the unearned remainder recycles below.
    // Sized on sealers (not merely registered/staked nodes): bootstrapping nodes
    // hold zero stake until they earn it, so a stake-gated allotment would pay no
    // one at launch; gating on actual seals also stops idle/fake registrations from
    // inflating the carve.
    let base_clock_reward = clock_reward_at(epoch);
    let clock_allotment = base_clock_reward.saturating_mul(clock_sealers.len() as u64);
    let post_reserve = raw_pool.saturating_sub(reserve_total);
    if clock_allotment > post_reserve {
        warn!("clock: epoch {} clock_allotment {} exceeds post-reserve budget {} — \
activity pool starved (sealing clock-node count too high for era budget)",
            epoch, clock_allotment, post_reserve);
    }
    let activity_pool  = post_reserve.saturating_sub(clock_allotment);

    if recycle_split > 0 {
        recycle_credit(chain, recycle_split);
    }
    if testnet_top_up > 0 {
        let _ = chain.store.credit(TESTNET_FUND_ACCOUNT, NATIVE_TOKEN, testnet_top_up);
    }
    // treasury is paid from earnings at the bottom of this function, not here
    let _ = treasury_split;

    // ── Layer D: era-scaled clock reward (infrastructure base) ──────────────
    // Reward is scaled by uptime reputation: 0.5× (low uptime) → 1.0× (perfect).
    // Uptime is tracked as a sliding window (CLOCK_UPTIME_WINDOW epochs).
    // New nodes earn full reward for the first CLOCK_UPTIME_MIN_EPOCHS epochs.
    const CLOCK_UPTIME_WINDOW: u64 = 100;
    const CLOCK_UPTIME_MIN_EPOCHS: u64 = 10;

    // Collect all registered clock nodes for the uptime window update.
    let registered_nodes: Vec<String> = chain.store.state_scan_prefix("clock_reg:")
        .into_iter()
        .filter_map(|(_, v)| {
            let j = serde_json::from_slice::<serde_json::Value>(&v).ok()?;
            // Only track nodes that still have stake (not slashed) — EXCEPT during
            // the bootstrap grace, when no operator can be staked yet: staking
            // debits balance, balance comes from rewards, and rewards were gated on
            // stake. Observed live: both clocks sealed at quorum 2/2 for 19 epochs,
            // were counted for consensus, and earned nothing because this filter
            // dropped them — clock_uptime:<node> stayed null. Sealing was never
            // stake-gated; only earning was, which made the two disagree.
            let staked = j["stake"].as_u64().unwrap_or(0) > 0;
            if !staked && epoch > hone_types::CLOCK_BOOTSTRAP_GRACE_END_EPOCH { return None; }
            j["node_id"].as_str().map(|s| s.to_owned())
        })
        .collect();

    let sealer_set: std::collections::HashSet<&str> =
        clock_sealers.iter().map(|s| s.as_str()).collect();

    // Update uptime window for every registered node; compute multiplier for sealers.
    for node_id in &registered_nodes {
        let uptime_key = format!("clock_uptime:{}", node_id);
        let prev: serde_json::Value = chain.store.state_get(&uptime_key)
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or(serde_json::json!({"seals": 0, "epochs": 0}));
        let mut seals  = prev["seals"].as_u64().unwrap_or(0);
        let mut epochs = prev["epochs"].as_u64().unwrap_or(0);

        epochs = (epochs + 1).min(CLOCK_UPTIME_WINDOW);
        let sealed = sealer_set.contains(node_id.as_str());
        if sealed {
            seals = (seals + 1).min(epochs);
        } else if epochs == CLOCK_UPTIME_WINDOW {
            // Steady-state: missed seal leaks one point from the window.
            seals = seals.saturating_sub(1);
        }

        let _ = chain.store.state_set(&uptime_key, &serde_json::to_vec(
            &serde_json::json!({ "seals": seals, "epochs": epochs })
        ).unwrap_or_default());
    }

    // ── Real per-device attendance (seal-anchored) for reputation-weighted quorum ──
    // GATED behind the weighted-quorum chain param: this writes NEW state, so it stays
    // dormant until a coordinated, Shin-in-person activation — the live chain's state_root
    // is untouched while the param is off.
    //
    // clock_uptime above measures REGISTRATION, not reliability: it is fed by `sealer_set`
    // = the registered snapshot, so it sits at ~100% for every staked clock and cannot tell
    // a rock-solid box from a flaky laptop. This record instead reads the ACTUAL per-device
    // seal — `epoch_node_seal:{epoch}:{node}`, the equivocation-guarded, never-pruned entry
    // written on EpochSeal apply (chain.rs:1064). A registered device that goes dark has no
    // seal for those epochs → its attendance rate decays → its consensus weight sinks. That
    // is the "flaky sinks" signal registration-fed uptime can't provide.
    //
    // DETERMINISM: consumed HERE, inside the ordered contiguous reward walk, which runs at
    // REWARD_FINALITY_DEPTH (~10 min) behind the tip. By then `epoch`'s seals have long since
    // flood-propagated to every node, so this update is replay-identical across the cohort —
    // the same "settled and propagated ahead" bar the reward derivation already trusts. The
    // residual risk is a straggler seal for `epoch` arriving on one node after its walk passed
    // `epoch`; that is exactly what the cross-arch / cross-NAT gate must stress before
    // activation (§0 of docs/REPUTATION_WEIGHTED_QUORUM.md), and why this is gate-then-Shin,
    // not a live flip.
    // Epoch-anchored gate: accrue only for epochs at/after the agreed activation height (NOT a
    // bare "is the flag set now" — the walk runs behind the tip, so "now" is always past
    // activation and reading it here would fold a per-node pre-activation tail into the record).
    // Write-once per epoch (`device_attend_done:{epoch}`) so the accrual is idempotent regardless
    // of how emit_epoch_rewards is reached — it must never depend on an upstream caller's
    // dedup. Set derived from `registered_clock_nodes` — the SAME set the quorum denominator and
    // compute_clock_weights use — so a device never has weight without an attendance record or
    // vice versa.
    if clock::weighted_quorum_active_for(&chain.store, epoch) {
        let attend_done_key = format!("device_attend_done:{}", epoch);
        if chain.store.state_get(&attend_done_key).is_none() {
            // Set is EPOCH-ANCHORED: the `epoch_validators:{epoch}` snapshot persisted when this
            // epoch sealed (main.rs, seal handler) — the SAME bytes `sealed_by` and
            // compute_rewards_hash are built on, identical across nodes by the BUG-6 guarantee.
            // NOT a live registered_clock_nodes() scan, which reads today's registration state and
            // would diverge between nodes whose walks reach this epoch at different moments. If the
            // snapshot is absent, do NOT fall back to a live scan — skip accrual for this epoch
            // (deterministic: every node that finalized the epoch holds the snapshot).
            let attend_set: Vec<String> = chain.store
                .state_get(&format!("epoch_validators:{}", epoch))
                .and_then(|b| serde_json::from_slice::<Vec<String>>(&b).ok())
                .unwrap_or_default();
            for node_id in &attend_set {
                let attend_key = format!("device_attend:{}", node_id);
                let prev: serde_json::Value = chain.store.state_get(&attend_key)
                    .and_then(|b| serde_json::from_slice(&b).ok())
                    .unwrap_or(serde_json::json!({"sealed": 0, "epochs": 0}));
                let mut sealed_ct = prev["sealed"].as_u64().unwrap_or(0);
                let mut epochs = prev["epochs"].as_u64().unwrap_or(0);

                epochs = (epochs + 1).min(CLOCK_UPTIME_WINDOW);
                // ACTUAL attendance: did THIS device's own seal for `epoch` land on-chain?
                let attended = chain.store
                    .state_get(&format!("epoch_node_seal:{}:{}", epoch, node_id))
                    .is_some();
                if attended {
                    sealed_ct = (sealed_ct + 1).min(epochs);
                } else if epochs == CLOCK_UPTIME_WINDOW {
                    // Steady-state: a missed epoch leaks one point from the window.
                    sealed_ct = sealed_ct.saturating_sub(1);
                }

                let _ = chain.store.state_set(&attend_key, &serde_json::to_vec(
                    &serde_json::json!({ "sealed": sealed_ct, "epochs": epochs })
                ).unwrap_or_default());
            }
            let _ = chain.store.state_set(&attend_done_key, b"1");
        }
    }

    // Emit ClockReward for each sealer, scaled by uptime. Whatever of the carved
    // clock allotment is not earned here recycles below (paid-or-recycled).
    let mut clock_paid: u64 = 0;
    for node_id in clock_sealers {
        if base_clock_reward == 0 { break; }
        let uptime_key = format!("clock_uptime:{}", node_id);
        let uptime: serde_json::Value = chain.store.state_get(&uptime_key)
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or(serde_json::json!({"seals": 1, "epochs": 1}));
        let seals  = uptime["seals"].as_u64().unwrap_or(1).max(1);
        let epochs = uptime["epochs"].as_u64().unwrap_or(1).max(1);
        let multiplier = if epochs < CLOCK_UPTIME_MIN_EPOCHS {
            1_000u64 // grace period: full reward, millipct units
        } else {
            500 + 500 * seals / epochs // 500–1000 (0.5× – 1.0×)
        };
        let scaled_reward = (base_clock_reward as u128 * multiplier as u128 / 1_000) as u64;
        if scaled_reward == 0 { continue; }
        let entry = LedgerEntry::ClockReward { node_id: node_id.clone(), amount: scaled_reward, epoch };
        if let Err(e) = chain.apply_entry(&entry) {
            warn!("clock: clock reward failed for {} epoch {}: {}", node_id, epoch, e);
            continue;
        }
        clock_paid = clock_paid.saturating_add(scaled_reward);
        // No broadcast: rewards are replay-derived from the winning EpochFinalize on
        // every node; gossiping ClockReward would double-credit (no idempotency guard).
    }
    // Unearned clock allotment (uptime shortfall, skipped/failed payouts, or any
    // budget-capped remainder) recycles — the clock line is conserved and never
    // minted beyond the epoch budget carved above.
    let clock_recycle = clock_allotment.saturating_sub(clock_paid);
    if clock_recycle > 0 {
        recycle_credit(chain, clock_recycle);
    }

    // ── Layer E: testnet operator rewards (from testnet fund) ────────────────
    let testnet_ops: Vec<(String, String)> = chain.store.state_scan_prefix("testnet_op:")
        .into_iter()
        .filter_map(|(_, v)| {
            let j = serde_json::from_slice::<serde_json::Value>(&v).ok()?;
            Some((j["mainnet_account"].as_str()?.to_owned(), j["testnet_node_id"].as_str()?.to_owned()))
        }).collect();

    if !testnet_ops.is_empty() {
        let per_op   = testnet_reward_at(epoch);
        let fund     = chain.store.get_balance(TESTNET_FUND_ACCOUNT, NATIVE_TOKEN);
        let needed   = per_op.saturating_mul(testnet_ops.len() as u64);
        let actual   = if needed > 0 { (fund.min(needed)) / testnet_ops.len() as u64 } else { 0 };
        for (mainnet_account, testnet_node_id) in &testnet_ops {
            if actual == 0 { break; }
            let entry = LedgerEntry::TestnetReward {
                mainnet_account: mainnet_account.clone(),
                testnet_node_id: testnet_node_id.clone(),
                amount: actual,
                epoch,
            };
            if let Err(e) = chain.apply_entry(&entry) {
                warn!("clock: testnet reward failed for {} epoch {}: {}", mainnet_account, epoch, e);
                continue;
            }
            // No broadcast — replay-derived on every node (see clock-reward note above).
        }
        info!("clock: epoch {} testnet: {} ops × {} hunits", epoch, testnet_ops.len(), actual);
    }

    if activity_pool == 0 { return; }

    // ── T3-4: Read EMA critical-mass targets from previous epoch ─────────────
    // EMA is updated AFTER reward distribution so it doesn't influence itself this epoch.
    // Static CRITICAL_MASS_* constants serve as cold-start seeds when no EMA exists yet.
    // A stored value of 0 (EMA decayed to zero during a long gap with no participants)
    // is treated identically to "not set" — the static default acts as a floor.
    let read_ema_cm = |pool: &str, default: u64| -> u64 {
        chain.store.state_get(&format!("ema_critical_mass:{}", pool))
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .and_then(|j| j["ema"].as_u64())
            .filter(|&v| v > 0)
            .unwrap_or(default)
    };
    let cm_inference = read_ema_cm("inference", CRITICAL_MASS_INFERENCE);
    let cm_storage   = read_ema_cm("storage",   CRITICAL_MASS_STORAGE);
    let cm_sensor    = read_ema_cm("sensor",     CRITICAL_MASS_SENSOR);
    let cm_verifier  = read_ema_cm("verifier",   CRITICAL_MASS_VERIFIER);
    let cm_service   = read_ema_cm("service",    CRITICAL_MASS_SERVICE);
    let cm_mempool   = read_ema_cm("mempool",    CRITICAL_MASS_MEMPOOL);
    let cm_tracker   = read_ema_cm("tracker",    CRITICAL_MASS_TRACKER);
    let cm_linkgit   = read_ema_cm("linkgit",       CRITICAL_MASS_LINKGIT);
    let cm_build     = read_ema_cm("linkgit_build", CRITICAL_MASS_LINKGIT_BUILD);
    let cm_runtime   = read_ema_cm("runtime",       CRITICAL_MASS_RUNTIME);

    // ── Layer B: collect work contributors ────────────────────────────────────

    // Inference: score = output_tokens × hw_tier_weight × model_weight × stake_weight(stake)
    // Grace period (D8): unlinked Mine earns 20% during first MINE_GRACE_PERIOD_EPOCHS.
    // After grace period: unlinked Mine earns 0% (dropped from mines list entirely).
    // Linked Mine (job_id present): must have an approved InferenceJobVerify for the job.
    let in_grace_period = epoch < MINE_GRACE_PERIOD_EPOCHS;
    let mines: Vec<(String, u64)> = chain.store.state_scan_prefix(&format!("mine:{}:", epoch))
        .into_iter()
        .filter_map(|(_, v)| {
            let j = serde_json::from_slice::<serde_json::Value>(&v).ok()?;
            let out_toks = j["output_tokens"].as_u64().unwrap_or(0);
            let hw_tier  = j["hw_tier"].as_u64().unwrap_or(0) as u8;
            let model    = j["model"].as_str().unwrap_or("");
            let miner    = j["miner"].as_str()?.to_owned();
            let stake    = chain.store.get_stake(&miner);
            let sw       = stake_weight(stake);
            let raw_score = inference_score(out_toks, hw_tier, model).saturating_mul(sw);

            // Determine effective score based on job linkage.
            let job_id = j.get("job_id").and_then(|v| v.as_str()).filter(|s| !s.is_empty());
            let effective_score = if let Some(jid) = job_id {
                // Linked Mine: job must be Verified by the verifier board, and miner must
                // be the awarded worker. Load job state directly — the old infer_verify key
                // lookup was keyed by verifier account, not job_id, so it was always false.
                let job_ok = crate::inference::get_job(&chain, jid)
                    .map(|job| {
                        job.status == crate::inference::JobStatus::Verified
                            || job.status == crate::inference::JobStatus::Paid
                    })
                    .unwrap_or(false);
                if job_ok { raw_score } else {
                    // Job not yet verified (pending board quorum) — grace period rules apply.
                    if in_grace_period {
                        raw_score * MINE_GRACE_REWARD_BPS / 10_000
                    } else {
                        return None; // drop entirely after grace period
                    }
                }
            } else {
                // Unlinked Mine.
                if in_grace_period {
                    raw_score * MINE_GRACE_REWARD_BPS / 10_000
                } else {
                    return None; // unlinked Mine earns nothing after grace period
                }
            };
            if effective_score == 0 { return None; }
            Some((miner, effective_score))
        }).collect();

    // Storage: score = bytes_proven + query_bonus (up to 2× for active query traffic).
    // Nodes that include a valid Merkle range proof earn full score (T4-1, D10).
    // Nodes without a proof earn STORAGE_PROOF_NO_PROOF_BPS (20%) of normal score.
    let storage_nodes: Vec<(String, u64)> = chain.store.state_scan_prefix(&format!("storage_beat:{}:", epoch))
        .into_iter()
        .filter_map(|(_, v)| {
            let j = serde_json::from_slice::<serde_json::Value>(&v).ok()?;
            let bytes   = j["bytes_proven"].as_u64().unwrap_or(0);
            let queries = j["query_count"].as_u64().unwrap_or(0);
            let bonus   = (bytes as u128 * queries.min(100) as u128 / 100) as u64;
            let raw     = bytes.saturating_add(bonus);
            let proof_valid = j["proof_valid"].as_bool().unwrap_or(false);
            let score = if proof_valid { raw } else { raw * STORAGE_PROOF_NO_PROOF_BPS / 10_000 };
            if score == 0 { return None; }
            // P2-C: blob payout tier multiplier (1×, 2×, 5× based on reported tier).
            // Tier thresholds: tier 2 requires ≥ 10 GB, tier 3 requires ≥ 100 GB.
            let tier = j["tier"].as_u64().unwrap_or(1);
            let bytes_gb = bytes / (1024 * 1024 * 1024);
            let effective_tier = match tier {
                3 if bytes_gb >= 100 => 3,
                2 if bytes_gb >= 10  => 2,
                _ => 1,
            };
            let tier_mul = match effective_tier { 3 => 5, 2 => 2, _ => 1 };
            Some((j["node_id"].as_str()?.to_owned(), score.saturating_mul(tier_mul)))
        }).collect();

    // Sensors: type-aware sensor_score() per individual sensor, then grouped by owner.
    // Sensors with a registered location earn a 1.3× boost (T4-3, SENSOR_LOCATION_BOOST_BPS).
    // After SENSOR_LOCATION_REQUIRED_EPOCH, unlocated sensors are skipped entirely.
    // gateway_map: sensor_account → gateway_account (for 60/40 split)
    let mut sensor_gateway_map: std::collections::HashMap<String, String> = std::collections::HashMap::new();
    let sensor_nodes: Vec<(String, u64)> = {
        let mut by_owner: std::collections::HashMap<String, u64> = std::collections::HashMap::new();
        for (_, v) in chain.store.state_scan_prefix(&format!("sensor_commit:{}:", epoch)) {
            let Ok(j) = serde_json::from_slice::<serde_json::Value>(&v) else { continue };
            let Some(owner) = j["owner"].as_str() else { continue };
            // Usefulness scoring replaces volume scoring (spec 2026-11-02 §3).
            if epoch >= hone_types::USEFULNESS_SCORING_EPOCH { continue; }
            let sensor_id     = j["sensor_id"].as_str().unwrap_or("");
            let reading_count = j["reading_count"].as_u64().unwrap_or(0);
            let stype         = j["sensor_type"].as_str().unwrap_or("continuous");
            let has_location  = chain.store.get_meta(&format!("sensor:{}", sensor_id))
                .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                .and_then(|s| s.get("location").and_then(|l| l.as_str()).map(|l| !l.is_empty()))
                .unwrap_or(false);
            if SENSOR_LOCATION_REQUIRED_EPOCH > 0 && epoch >= SENSOR_LOCATION_REQUIRED_EPOCH && !has_location {
                continue; // location required after mainnet month 3; skip if absent
            }
            let base  = sensor_score(reading_count, stype);
            let score = if has_location {
                (base as u128 * SENSOR_LOCATION_BOOST_BPS as u128 / 10_000) as u64
            } else { base };
            *by_owner.entry(owner.to_owned()).or_default() += score;
            // Record gateway association for reward split
            if let Some(gw) = j["gateway_account"].as_str() {
                sensor_gateway_map.insert(owner.to_string(), gw.to_string());
            }
        }
        // Coverage reports: dead-spot reports earn more; corroborated cells earn 1.5× bonus.
        // Scores merged into sensor_nodes pool so coverage reporters share the sensor reward pool.
        use hone_types::{COVERAGE_SCORE_SIGNAL, COVERAGE_SCORE_DEAD_SPOT, COVERAGE_CORROBORATION_BONUS_BPS};
        for (_, v) in chain.store.state_scan_prefix(&format!("coverage_report:{}:", epoch)) {
            let Ok(j) = serde_json::from_slice::<serde_json::Value>(&v) else { continue };
            let Some(reporter) = j["reporter"].as_str() else { continue };
            let is_dead = j["is_dead_spot"].as_bool().unwrap_or(true);
            let lat_q   = j["lat_q"].as_i64().unwrap_or(0);
            let lon_q   = j["lon_q"].as_i64().unwrap_or(0);
            let carrier = j["carrier_mcc_mnc"].as_str().unwrap_or("");
            let base    = if is_dead { COVERAGE_SCORE_DEAD_SPOT } else { COVERAGE_SCORE_SIGNAL };
            let cell_key = format!("coverage_cell:{}:{}:{}:{}", epoch, lat_q, lon_q, carrier);
            let corroborated = chain.store.state_get(&cell_key)
                .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
                .and_then(|c| c["corroborated"].as_bool())
                .unwrap_or(false);
            let score = if corroborated {
                (base as u128 * COVERAGE_CORROBORATION_BONUS_BPS as u128 / 10_000) as u64
            } else { base };
            *by_owner.entry(reporter.to_owned()).or_default() += score;
            if let Some(gw) = j["gateway_account"].as_str().filter(|_| epoch >= hone_types::VERIFIED_WORK_REWARDS_EPOCH) {
                sensor_gateway_map.insert(reporter.to_string(), gw.to_string());
            }
        }
        // Usefulness points (SensorSummary, deterministic rule) share the sensor pool.
        if epoch >= hone_types::USEFULNESS_SCORING_EPOCH {
            for (owner, p) in crate::usefulness::points_for_epoch(&chain, epoch) {
                // usum_gw is only written from VERIFIED_WORK_REWARDS_EPOCH (chain.rs SensorSummary).
                if let Some(gw) = chain.store.state_get(&format!("usum_gw:{owner}")).and_then(|b| String::from_utf8(b).ok()).filter(|g| !g.is_empty() && epoch >= hone_types::VERIFIED_WORK_REWARDS_EPOCH) {
                    sensor_gateway_map.insert(owner.clone(), gw);
                }
                *by_owner.entry(owner).or_default() += p;
            }
        }
        by_owner.into_iter().collect()
    };

    // Verifiers: sum of value_scores from approved verdicts only; zero → excluded
    let verifiers: Vec<(String, u64)> = chain.store.state_scan_prefix(&format!("infer_verify:{}:", epoch))
        .into_iter()
        .filter_map(|(_, v)| {
            let j = serde_json::from_slice::<serde_json::Value>(&v).ok()?;
            let score = j["value_score_total"].as_u64().unwrap_or(0);
            if score == 0 { return None; }
            Some((j["verifier"].as_str()?.to_owned(), score))
        }).collect();

    // Services: score = container_hours
    let service_nodes: Vec<(String, u64)> = chain.store.state_scan_prefix(&format!("service_beat:{}:", epoch))
        .into_iter()
        .filter_map(|(_, v)| {
            let j = serde_json::from_slice::<serde_json::Value>(&v).ok()?;
            Some((j["node_id"].as_str()?.to_owned(), j["container_hours"].as_u64().unwrap_or(0)))
        }).collect();

    // Mempool: score inversely weighted by latency, proportional to relay throughput
    let mempool_ops: Vec<(String, u64)> = chain.store.state_scan_prefix(&format!("mempool_beat:{}:", epoch))
        .into_iter()
        .filter_map(|(_, v)| {
            let j = serde_json::from_slice::<serde_json::Value>(&v).ok()?;
            let latency  = j["latency_ms"].as_u64().unwrap_or(u64::MAX);
            let relayed  = j["entries_relayed"].as_u64().unwrap_or(0);
            if relayed == 0 { return None; }
            Some((j["operator"].as_str()?.to_owned(), mempool_relay_score(relayed, latency)))
        }).collect();

    // Tracker coverage: BLE observer nodes that submitted sighting commits this epoch.
    // Score = total sightings (all tag types count equally) treated as "event" sensor.
    // AcousticVerified observers get a 1.5× boost (witness_id present in any claim they hold).
    let tracker_nodes: Vec<(String, u64)> = {
        let mut by_observer: std::collections::HashMap<String, u64> = std::collections::HashMap::new();
        for (_, v) in chain.store.state_scan_prefix(&format!("tracker_sighting:{}:", epoch)) {
            let Ok(j) = serde_json::from_slice::<serde_json::Value>(&v) else { continue };
            let Some(observer) = j["observer_id"].as_str() else { continue };
            let count = j["airtag_count"].as_u64().unwrap_or(0)
                + j["android_fmd_count"].as_u64().unwrap_or(0)
                + j["tile_count"].as_u64().unwrap_or(0)
                + j["samsung_count"].as_u64().unwrap_or(0)
                + j["other_count"].as_u64().unwrap_or(0);
            if count == 0 { continue; }

            // T4-4: physical-presence gate. The observer must hold at least one
            // TrackerClaim that reached "Verified" status via TrackerAcousticProof.
            // Observers with only "Registered" claims earn zero sighting reward —
            // desk-based fake sightings are excluded from the reward pool.
            let observer_claims: Vec<serde_json::Value> = chain.store
                .state_scan_prefix(&format!("tracker_claim:{}:", observer))
                .into_iter()
                .filter_map(|(_, cv)| serde_json::from_slice(&cv).ok())
                .collect();
            let has_verified = observer_claims.iter()
                .any(|cr| cr["status"].as_str() == Some("Verified"));
            if !has_verified { continue; }

            // "event" sensor model: 100 points per event, capped at 20 events (2_000).
            let base_score = sensor_score(count, "event");
            // Acoustic witness multiplier: 3/2 if observer is a witness on any AcousticVerified claim.
            let has_acoustic_witness = chain.store.state_scan_prefix("tracker_claim:")
                .into_iter()
                .any(|(_, cv)| {
                    let Ok(cr) = serde_json::from_slice::<serde_json::Value>(&cv) else { return false };
                    cr["status"].as_str() == Some("AcousticVerified")
                        && cr["witness_id"].as_str() == Some(observer)
                });
            let score = if has_acoustic_witness { base_score * 3 / 2 } else { base_score };
            *by_observer.entry(observer.to_owned()).or_default() += score;
        }
        by_observer.into_iter().collect()
    };

    // LinkGit builders: accounts that pushed at least one ref update this epoch.
    let linkgit_builders: Vec<(String, u64)> = {
        let idx_key = format!("linkgit:builders:{}", epoch);
        let builders: Vec<String> = chain.store.state_get(&idx_key)
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        builders.into_iter().filter_map(|builder| {
            let build_key = format!("linkgit:build:{}:{}", epoch, builder);
            let push_count = chain.store.state_get(&build_key)
                .and_then(|b| <[u8; 8]>::try_from(b.as_slice()).ok())
                .map(u64::from_le_bytes)
                .unwrap_or(0);
            if push_count == 0 { return None; }
            Some((builder, push_count))
        }).collect()
    };

    // LinkGit: repos that were fetched by remote IPs this epoch.
    // Each entry is (repo_id, owner, serve_count).
    let linkgit_repos: Vec<(String, String, u64)> = {
        let index_key = format!("linkgit:served_repos:{}", epoch);
        let repo_ids: Vec<String> = chain.store.state_get(&index_key)
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        repo_ids.into_iter().filter_map(|repo_id| {
            let count_key = format!("linkgit:serve_count:{}:{}", epoch, repo_id);
            let serve_count = chain.store.state_get(&count_key)
                .and_then(|b| <[u8; 8]>::try_from(b.as_slice()).ok())
                .map(u64::from_le_bytes)
                .unwrap_or(0);
            if serve_count == 0 { return None; }
            let repo_json: serde_json::Value = chain.store
                .state_get(&format!("linkgit:repo:{}", repo_id))
                .and_then(|b| serde_json::from_slice(&b).ok())?;
            let owner = repo_json["owner"].as_str()?.to_owned();
            Some((repo_id, owner, serve_count))
        }).collect()
    };

    // ── Layer B: calibration-normalized utilization + activity-gating + scarcity ─
    let inference_total: u64 = mines.iter().map(|(_, s)| s).sum();
    let storage_total:   u64 = storage_nodes.iter().map(|(_, s)| s).sum();
    let sensor_total:    u64 = sensor_nodes.iter().map(|(_, s)| s).sum();
    let verify_total:    u64 = verifiers.iter().map(|(_, s)| s).sum();
    let service_total:   u64 = service_nodes.iter().map(|(_, s)| s).sum();
    let mempool_total:   u64 = mempool_ops.iter().map(|(_, s)| s).sum();
    let tracker_total:   u64 = tracker_nodes.iter().map(|(_, s)| s).sum();
    let linkgit_total:       u64 = linkgit_repos.iter().map(|(_, _, s)| s).sum();
    let linkgit_build_total: u64 = linkgit_builders.iter().map(|(_, s)| s).sum();

    // Normalize each pool's raw score by its calibration target → [0, 1.0]
    let norm = |work: u64, target: u64| -> u64 {
        if work == 0 { return 0; }
        ((work as u128 * ACTIVITY_RATIO_DENOM as u128) / target as u128)
            .min(ACTIVITY_RATIO_DENOM as u128) as u64
    };
    let util_inference = norm(inference_total, CALIBRATION_INFERENCE);
    let util_storage   = norm(storage_total,   CALIBRATION_STORAGE);
    let util_sensor    = norm(sensor_total,     CALIBRATION_SENSOR);
    let util_verify    = norm(verify_total,     CALIBRATION_VERIFIER);
    // Runtime pool: RuntimeAttest jobs completed per host this epoch (the same
    // service_attest counter the service fix scores). Empty, so every number below is
    // unchanged, before VERIFIED_WORK_REWARDS_EPOCH.
    let runtime_on = epoch >= hone_types::VERIFIED_WORK_REWARDS_EPOCH;
    let runtime_hosts: Vec<(String, u64)> = if runtime_on {
        let prefix = format!("service_attest:{epoch}:");
        chain.store.state_scan_prefix(&prefix).into_iter().filter_map(|(k, v)| {
            Some((k.strip_prefix(&prefix)?.to_owned(), serde_json::from_slice::<u64>(&v).ok()?))
        }).collect()
    } else { Vec::new() };
    let runtime_total: u64 = runtime_hosts.iter().map(|(_, s)| s).sum();
    let util_runtime   = norm(runtime_total, CALIBRATION_RUNTIME);
    let util_service   = norm(service_total,    CALIBRATION_SERVICE);
    let util_mempool   = norm(mempool_total,    CALIBRATION_MEMPOOL);
    let util_tracker   = norm(tracker_total,    CALIBRATION_TRACKER);
    let util_linkgit   = norm(linkgit_total,       CALIBRATION_LINKGIT);
    let util_build     = norm(linkgit_build_total, CALIBRATION_LINKGIT_BUILD);
    let total_util     = util_inference + util_storage + util_sensor
                       + util_verify + util_service + util_mempool + util_tracker
                       + util_linkgit + util_build + util_runtime;

    // Activity ratio = average utilization across active pools
    let active_pool_count = [util_inference, util_storage, util_sensor,
                             util_verify, util_service, util_mempool, util_tracker,
                             util_linkgit, util_build, util_runtime]
        .iter().filter(|&&u| u > 0).count() as u64;
    let activity_ratio_num = if total_util == 0 {
        0
    } else {
        (total_util / active_pool_count).max(MIN_ACTIVITY_RATIO_NUM)
    };
    let gated_pool_base = (activity_pool as u128 * activity_ratio_num as u128 / ACTIVITY_RATIO_DENOM as u128) as u64;
    let idle_before_c   = activity_pool.saturating_sub(gated_pool_base);

    // ── Layer C: fee-driven boost ─────────────────────────────────────────────
    // Verified fee flows from epoch-1 unlock idle rewards that would otherwise
    // recycle.  Net-flow accounting removes circular payments (A→B→A → 0).
    // Cap = idle_before_c: redirects idle tokens, never creates new supply.
    let fee_boost = if epoch > 0 {
        let prev_epoch = epoch - 1;
        let mut directed: std::collections::BTreeMap<(String, String), u64> =
            std::collections::BTreeMap::new();
        for (_, val) in chain.store.state_scan_prefix(&format!("fee_flow:{}:", prev_epoch)) {
            let Ok(j) = serde_json::from_slice::<serde_json::Value>(&val) else { continue };
            let from   = j["from"].as_str().unwrap_or("").to_owned();
            let to     = j["to"].as_str().unwrap_or("").to_owned();
            let amount = j["amount"].as_u64().unwrap_or(0);
            if from.is_empty() || to.is_empty() || from == to || amount == 0 { continue; }
            *directed.entry((from, to)).or_default() += amount;
        }
        // Build canonical (min, max) pair set — each unordered pair counted once.
        let canonical: std::collections::BTreeSet<(String, String)> = directed.keys()
            .map(|(f, t)| if f <= t { (f.clone(), t.clone()) } else { (t.clone(), f.clone()) })
            .collect();
        let net_total: u128 = canonical.iter().map(|(a, b)| {
            let a_to_b = directed.get(&(a.clone(), b.clone())).copied().unwrap_or(0) as u128;
            let b_to_a = directed.get(&(b.clone(), a.clone())).copied().unwrap_or(0) as u128;
            if a_to_b >= b_to_a { a_to_b - b_to_a } else { b_to_a - a_to_b }
        }).sum();
        let boost_raw = ((net_total * LAYER_C_FEE_BOOST_NUM as u128) / LAYER_C_FEE_BOOST_DENOM as u128) as u64;
        boost_raw.min(idle_before_c)
    } else {
        0
    };

    let gated_pool_pre_testnet = gated_pool_base.saturating_add(fee_boost);
    // ── Testnet's slice comes OUT of what earners share (Shin, 2026-07-29) ──────
    // 0.4% is carved off the earners' pool here, before the lanes divide it, so the
    // slice genuinely comes out of the earned 100 rather than being added on top or
    // skimmed off the ceiling. Only the portion matching what actually gets earned
    // is paid to testnet at the bottom of this function; the rest of the carve
    // recycles, so a quiet epoch funds testnet proportionally less and an epoch
    // that earns nothing funds it with nothing.
    let testnet_carve  = ((gated_pool_pre_testnet as u128 * 4) / 1000) as u64;   // 0.4%
    let treasury_carve = ((gated_pool_pre_testnet as u128 * 1) / 1000) as u64;   // 0.1%
    let gated_pool     = gated_pool_pre_testnet
        .saturating_sub(testnet_carve)
        .saturating_sub(treasury_carve);
    let idle_recycle = idle_before_c.saturating_sub(fee_boost);
    if idle_recycle > 0 {
        recycle_credit(chain, idle_recycle);
    }

    // Budget allocation: proportional to each pool's normalized utilization
    let alloc_pool = |util: u64| -> u64 {
        if total_util == 0 { return 0; }
        (gated_pool as u128 * util as u128 / total_util as u128) as u64
    };

    let inference_pool_raw = alloc_pool(util_inference);
    let storage_pool_raw   = alloc_pool(util_storage);
    let sensor_pool_raw    = alloc_pool(util_sensor);
    let verify_pool_raw    = alloc_pool(util_verify);
    let service_pool_raw   = alloc_pool(util_service);
    let mempool_pool_raw   = alloc_pool(util_mempool);
    let tracker_pool_raw   = alloc_pool(util_tracker);
    let linkgit_pool_raw   = alloc_pool(util_linkgit);
    let build_pool_raw     = alloc_pool(util_build);
    let runtime_pool_raw   = alloc_pool(util_runtime);

    // Scarcity divider: each pool pays at reduced rate if participant count < critical mass.
    // Remainder flows to recycle — prevents sparse networks from extracting full rewards.
    // critical_mass = 0 means EMA hasn't warmed up yet; treat as no gate (full payout).
    let payout_factor = |count: usize, critical_mass: u64| -> u64 {
        if critical_mass == 0 { return ACTIVITY_RATIO_DENOM; }
        (count as u64).min(critical_mass) * ACTIVITY_RATIO_DENOM / critical_mass
    };
    let apply_scarcity = |pool: u64, factor: u64| -> (u64, u64) {
        let effective = (pool as u128 * factor as u128 / ACTIVITY_RATIO_DENOM as u128) as u64;
        (effective, pool.saturating_sub(effective))
    };

    let (inference_pool, scatter_infer)  = apply_scarcity(inference_pool_raw, payout_factor(mines.len(),        cm_inference));
    let (storage_pool,   scatter_store)  = apply_scarcity(storage_pool_raw,   payout_factor(storage_nodes.len(), cm_storage));
    let (sensor_pool,    scatter_sensor) = apply_scarcity(sensor_pool_raw,    payout_factor(sensor_nodes.len(),  cm_sensor));
    let (verify_pool,    scatter_verify) = apply_scarcity(verify_pool_raw,    payout_factor(verifiers.len(),     cm_verifier));
    let (service_pool,   scatter_svc)   = apply_scarcity(service_pool_raw,    payout_factor(service_nodes.len(), cm_service));
    let (mempool_pool,   scatter_mem)   = apply_scarcity(mempool_pool_raw,    payout_factor(mempool_ops.len(),   cm_mempool));
    let (tracker_pool,   scatter_track) = apply_scarcity(tracker_pool_raw,    payout_factor(tracker_nodes.len(), cm_tracker));
    let (linkgit_pool,   scatter_git)   = apply_scarcity(linkgit_pool_raw,    payout_factor(linkgit_repos.len(),    cm_linkgit));
    let (build_pool,     scatter_build) = apply_scarcity(build_pool_raw,      payout_factor(linkgit_builders.len(), cm_build));

    let (runtime_pool,   scatter_runtime) = apply_scarcity(runtime_pool_raw,  payout_factor(runtime_hosts.len(), cm_runtime));

    let scarcity_recycle = scatter_runtime + scatter_infer + scatter_store + scatter_sensor
                         + scatter_verify + scatter_svc + scatter_mem + scatter_track
                         + scatter_git + scatter_build;
    if scarcity_recycle > 0 {
        recycle_credit(chain, scarcity_recycle);
    }

    distribute_rewards_desktop(epoch, &mines, inference_pool, chain, |miner, amount, ep| {
        LedgerEntry::MineReward { miner, amount, epoch: ep }
    });
    distribute_rewards_desktop(epoch, &storage_nodes, storage_pool, chain, |node_id, amount, ep| {
        LedgerEntry::StorageReward { node_id, amount, epoch: ep }
    });
    // Sensor rewards: split 60/40 when gateway is registered, plain SensorReward otherwise.
    {
        let total_score: u64 = sensor_nodes.iter().map(|(_, s)| s).sum();
        for (node_id, score) in &sensor_nodes {
            if total_score == 0 || *score == 0 { continue; }
            let amount = (sensor_pool as u128 * *score as u128 / total_score as u128) as u64;
            if amount == 0 { continue; }
            let entry = if let Some(gateway) = sensor_gateway_map.get(node_id) {
                const SENSOR_BPS: u128 = 6_000;
                const GATEWAY_BPS: u128 = 4_000;
                let sensor_amount = (amount as u128 * SENSOR_BPS / 10_000) as u64;
                let gateway_amount = (amount as u128 * GATEWAY_BPS / 10_000) as u64;
                LedgerEntry::GatewayRewardSplit {
                    sensor_account: node_id.clone(),
                    gateway_account: gateway.clone(),
                    sensor_amount,
                    gateway_amount,
                    epoch,
                }
            } else {
                LedgerEntry::SensorReward { node_id: node_id.clone(), amount, epoch }
            };
            let _ = chain.apply_entry(&entry);
            // No broadcast — replay-derived on every node (BUG 6).
        }
    }
    distribute_rewards_desktop(epoch, &runtime_hosts, runtime_pool, chain, |host_id, amount, ep| {
        LedgerEntry::RuntimeReward { host_id, amount, epoch: ep }
    });
    distribute_rewards_desktop(epoch, &verifiers, verify_pool, chain, |node_id, amount, ep| {
        LedgerEntry::VerifierReward { node_id, amount, epoch: ep }
    });
    distribute_rewards_desktop(epoch, &service_nodes, service_pool, chain, |node_id, amount, ep| {
        LedgerEntry::ServiceReward { node_id, amount, epoch: ep }
    });
    distribute_rewards_desktop(epoch, &mempool_ops, mempool_pool, chain, |operator, amount, ep| {
        LedgerEntry::MempoolReward { operator, amount, epoch: ep }
    });
    distribute_rewards_desktop(epoch, &tracker_nodes, tracker_pool, chain, |observer_id, amount, ep| {
        LedgerEntry::TrackerCoverageReward { observer_id, amount, epoch: ep }
    });

    // LinkGit serve rewards: split linkgit_pool proportionally across repos by serve count.
    if linkgit_pool > 0 && !linkgit_repos.is_empty() {
        for (repo_id, owner, serve_count) in &linkgit_repos {
            let amount = (linkgit_pool as u128 * *serve_count as u128 / linkgit_total as u128) as u64;
            if amount == 0 { continue; }
            let entry = LedgerEntry::LinkGitServeReward {
                repo_id: repo_id.clone(),
                owner: owner.clone(),
                amount,
                serve_count: *serve_count,
                epoch,
            };
            if let Err(e) = chain.apply_entry(&entry) {
                warn!("linkgit serve reward failed for {}: {}", repo_id, e);
            }
            // No broadcast — replay-derived on every node (BUG 6).
        }
    }

    // LinkGit build rewards: split build_pool proportionally by push count across builders.
    distribute_rewards_desktop(epoch, &linkgit_builders, build_pool, chain, |builder, amount, ep| {
        let push_count = linkgit_builders.iter()
            .find(|(b, _)| b == &builder)
            .map(|(_, c)| *c)
            .unwrap_or(0);
        LedgerEntry::LinkGitBuildReward { builder, amount, push_count, epoch: ep }
    });

    // ── T3-4: Update EMA critical-mass targets for next epoch ────────────────
    // alpha = EMA_ALPHA_NUM / EMA_ALPHA_DENOM ≈ 2/20161 ≈ 7-day smoothing window.
    let update_ema_cm = |pool: &str, current: u64, prev: u64| {
        let new_ema = (EMA_ALPHA_NUM * current + (EMA_ALPHA_DENOM - EMA_ALPHA_NUM) * prev) / EMA_ALPHA_DENOM;
        let _ = chain.store.state_set(
            &format!("ema_critical_mass:{}", pool),
            &serde_json::to_vec(&serde_json::json!({ "ema": new_ema })).unwrap_or_default(),
        );
    };
    update_ema_cm("inference", mines.len()        as u64, cm_inference);
    update_ema_cm("storage",   storage_nodes.len() as u64, cm_storage);
    update_ema_cm("sensor",    sensor_nodes.len()  as u64, cm_sensor);
    update_ema_cm("verifier",  verifiers.len()     as u64, cm_verifier);
    update_ema_cm("service",   service_nodes.len() as u64, cm_service);
    update_ema_cm("mempool",   mempool_ops.len()   as u64, cm_mempool);
    update_ema_cm("tracker",   tracker_nodes.len() as u64, cm_tracker);
    update_ema_cm("linkgit",       linkgit_repos.len()    as u64, cm_linkgit);
    update_ema_cm("linkgit_build", linkgit_builders.len() as u64, cm_build);
    if runtime_on { update_ema_cm("runtime", runtime_hosts.len() as u64, cm_runtime); }

    // ── Layer A: update EMAs with this epoch's total utilisation signal ───────
    // Signal = fraction of the theoretical maximum (all 9 pool types at 100%),
    // expressed in [0, LAYER_A_SCALAR_DENOM].  Normalising by the fixed pool
    // count (not active_pool_count) so a chain with only 3 active pool types
    // naturally settles below full scalar until the remaining pools organise.
    let util_signal = (total_util as u128 * LAYER_A_SCALAR_DENOM as u128
        / ((LAYER_A_POOL_COUNT + runtime_on as u64) as u128 * ACTIVITY_RATIO_DENOM as u128)) as u64;
    let layer_a_fast_new = (EMA_ALPHA_NUM * util_signal
        + (EMA_ALPHA_DENOM - EMA_ALPHA_NUM) * layer_a_fast_prev)
        / EMA_ALPHA_DENOM;
    let layer_a_slow_new = (LAYER_A_SLOW_ALPHA_NUM * util_signal
        + (LAYER_A_SLOW_ALPHA_DENOM - LAYER_A_SLOW_ALPHA_NUM) * layer_a_slow_prev)
        / LAYER_A_SLOW_ALPHA_DENOM;
    let _ = chain.store.state_set("layer_a:fast_ema",
        &serde_json::to_vec(&serde_json::json!({ "ema": layer_a_fast_new })).unwrap_or_default());
    let _ = chain.store.state_set("layer_a:slow_ema",
        &serde_json::to_vec(&serde_json::json!({ "ema": layer_a_slow_new })).unwrap_or_default());

    // ── Subscription fee release ───────────────────────────────────────────────
    sweep_tracker_subscription_fees(epoch, chain);

    let distributed  = inference_pool + storage_pool + sensor_pool
                     + verify_pool + service_pool + mempool_pool + tracker_pool
                     + linkgit_pool + build_pool + runtime_pool;
    let remainder    = gated_pool.saturating_sub(distributed).saturating_sub(scarcity_recycle);

    // ── Testnet share: 0.4% OF WHAT WAS EARNED ────────────────────────────────
    // earned = every hunit that actually reached a participant this epoch (clock
    // seals + all activity lanes). Testnet's entitlement is 0.4% of that, drawn
    // from `testnet_carve` which was already removed from the earners' pool above —
    // so it dilutes earners by 0.4% rather than being minted on top. Whatever the
    // carve holds beyond the earned-proportional share recycles, so testnet is
    // never funded for activity that did not happen.
    let earned_total   = clock_paid.saturating_add(distributed);
    let testnet_share  = ((earned_total as u128 * 4) / 1000) as u64;
    let treasury_share = ((earned_total as u128 * 1) / 1000) as u64;
    let testnet_paid   = testnet_share.min(testnet_carve);
    let treasury_paid  = treasury_share.min(treasury_carve);
    if testnet_paid > 0 {
        let _ = chain.store.credit(TESTNET_FUND_ACCOUNT, NATIVE_TOKEN, testnet_paid);
    }
    if treasury_paid > 0 {
        let _ = chain.store.credit(TREASURY_ACCOUNT, NATIVE_TOKEN, treasury_paid);
    }
    if testnet_paid > 0 || treasury_paid > 0 {
        info!("[earnings-share] epoch {} earned {} -> testnet {} (0.4%), treasury {} (0.1%); \
              carves {}/{}, {} recycled", epoch, earned_total, testnet_paid, treasury_paid,
              testnet_carve, treasury_carve,
              testnet_carve.saturating_sub(testnet_paid)
                  .saturating_add(treasury_carve.saturating_sub(treasury_paid)));
    }
    let carve_unused = testnet_carve.saturating_sub(testnet_paid)
        .saturating_add(treasury_carve.saturating_sub(treasury_paid));
    let remainder = remainder.saturating_add(carve_unused);
    if remainder > 0 {
        recycle_credit(chain, remainder);
    }

    info!(
        "clock: epoch {} raw_pre_a={} scalar_a={:.3} adjusted={} reserve={} \
         gated={}({:.0}%) fee_boost={} scarcity_recycle={} layer_a_ema(f={},s={}) \
         [infer={}/{} store={}/{} sensor={}/{} verify={}/{} svc={}/{} mem={}/{} tracker={}/{} git={}/{} build={}/{}]",
        epoch, adjusted_pool.saturating_add(layer_a_damped),
        long_term_scalar as f64 / LAYER_A_SCALAR_DENOM as f64,
        raw_pool, reserve_total, gated_pool,
        activity_ratio_num as f64 / ACTIVITY_RATIO_DENOM as f64 * 100.0,
        fee_boost, scarcity_recycle + idle_recycle,
        layer_a_fast_new, layer_a_slow_new,
        inference_pool, mines.len(),
        storage_pool, storage_nodes.len(),
        sensor_pool, sensor_nodes.len(),
        verify_pool, verifiers.len(),
        service_pool, service_nodes.len(),
        mempool_pool, mempool_ops.len(),
        tracker_pool, tracker_nodes.len(),
        linkgit_pool, linkgit_repos.len(),
        build_pool, linkgit_builders.len(),
    );

    // ── Protocol benchmark jobs (D8 grace period) ─────────────────────────────
    // Post MINE_GRACE_BENCHMARK_JOBS_PER_EPOCH jobs from __testnet_fund__ so miners
    // have real demand to serve during the 90-day grace period (D16: open model selection).
    if in_grace_period {
        for i in 0..MINE_GRACE_BENCHMARK_JOBS_PER_EPOCH {
            let job_id = format!("benchmark:{}:{}", epoch, i);
            // Only post if this job hasn't been posted yet (idempotent).
            let job_key = format!("job:{}", job_id);
            if chain.store.state_get(&job_key).is_some() { continue; }
            let max_fee: u64 = 1_000_000; // 0.0001 HONE — small fee from testnet fund
            let fund = chain.store.get_balance(TESTNET_FUND_ACCOUNT, NATIVE_TOKEN);
            if fund < max_fee { break; }
            let entry = LedgerEntry::InferenceJobPost {
                job_id: job_id.clone(),
                requester: TESTNET_FUND_ACCOUNT.to_owned(),
                model: "auto".to_owned(),
                mode: "solo".to_owned(),
                input_hash: format!("{:064x}", epoch * 1000 + i),
                max_fee,
                min_reputation: 0,
                bid_window_epochs: 2,
                deadline_epoch: epoch + 10,
                epoch,
                nonce: epoch * 1000 + i,
                signed_by: TESTNET_FUND_ACCOUNT.to_owned(),
                persist_on_fs: None,
                fs_fee: None,
                min_verifiers: None,
                node_fingerprint: None,
            };
            if let Err(e) = chain.apply_entry(&entry) {
                warn!("benchmark job {} failed: {}", job_id, e);
            } else {
                // Store the input text so the local worker can execute it.
                let prompt = format!("Summarise epoch {} of the HONE chain in one sentence.", epoch);
                let _ = chain.store.state_set(
                    &format!("infer_input:{}", job_id),
                    prompt.as_bytes(),
                );
                // No broadcast here — emit_epoch_rewards is now sync + replay-derived on
                // every node (BUG 6). NOTE for verify: benchmark InferenceJobPosts were
                // gossiped to workers; every node now apply_entry's them identically so
                // state is consistent, but if remote workers relied on this gossip to pick
                // up benchmark jobs, that worker-discovery path needs a separate non-
                // consensus hook. Flagged to Grouchly in the handoff.
            }
        }
    }

    // ── Inference proof pruning (D1) ──────────────────────────────────────────
    // After InferenceJobPay + INFERENCE_PRUNE_WINDOW_EPOCHS, clear proof payload fields.
    // Verdict and reward records are kept forever; only the raw proof data is cleared.
    if epoch >= INFERENCE_PRUNE_WINDOW_EPOCHS {
        let prune_epoch = epoch - INFERENCE_PRUNE_WINDOW_EPOCHS;
        let prefix = format!("prune_ready:{}", prune_epoch);
        for (key, val) in chain.store.state_scan_prefix(&prefix) {
            let job_id = match std::str::from_utf8(&val).ok().filter(|s| !s.is_empty()) {
                Some(s) => s.to_owned(),
                None => continue,
            };
            let job_key = format!("job:{}", job_id);
            if let Some(raw) = chain.store.state_get(&job_key) {
                if let Ok(mut j) = serde_json::from_slice::<serde_json::Value>(&raw) {
                    // Null out payload fields but preserve verdict/reward structure.
                    j["output_hash"]   = serde_json::json!(null);
                    j["input_hash"]    = serde_json::json!(null);
                    j["result_hash"]   = serde_json::json!(null);
                    j["pruned_epoch"]  = serde_json::json!(epoch);
                    if let Ok(bytes) = serde_json::to_vec(&j) {
                        let _ = chain.store.state_set(&job_key, &bytes);
                    }
                }
            }
            let _ = chain.store.state_delete(&key);
        }
    }
}

async fn broadcast_entry_desktop(
    entry: &LedgerEntry,
    cmd_tx: &tokio::sync::mpsc::Sender<NetCmd>,
) {
    let envelope = serde_json::json!({"entry": entry});
    if let Ok(data) = serde_json::to_vec(&envelope) {
        let _ = cmd_tx.send(NetCmd::Broadcast { topic: "hone/entries", data }).await;
    }
}

/// Broadcast an entry WITH its signature attached in the gossip envelope.
///
/// The plain `broadcast_entry_desktop` above sends `{"entry": ...}` with no `sig`.
/// That is fine for entries a peer will re-validate against on-chain keys, but
/// `ClockNodeRegister` from a key-less/self-auth account (or verified against the
/// account's posting key) REQUIRES the signature to be present in the envelope's
/// `"sig"` field — the receive path (main.rs NetworkEvent::Entry) pulls `sig` from
/// there and `validate_and_apply` rejects a ClockNodeRegister with no signature
/// ("signature required for ClockNodeRegister", tx.rs). Without this, a clock's
/// registration never applies on any *other* node, so peers never see it as
/// registered — the "registered_count stuck at 1" fork. See DRYRUN_2CLOCK.
fn signed_entry_envelope(entry: &LedgerEntry, sig_hex: Option<&str>) -> Option<Vec<u8>> {
    let mut envelope = serde_json::json!({"entry": entry});
    if let Some(s) = sig_hex.filter(|s| !s.is_empty()) {
        envelope["sig"] = serde_json::Value::String(s.to_owned());
    }
    serde_json::to_vec(&envelope).ok()
}

async fn broadcast_signed_entry(
    entry: &LedgerEntry,
    sig_hex: Option<&str>,
    cmd_tx: &tokio::sync::mpsc::Sender<NetCmd>,
) {
    if let Some(data) = signed_entry_envelope(entry, sig_hex) {
        let _ = cmd_tx.send(NetCmd::Broadcast { topic: "hone/entries", data }).await;
    }
}

fn sweep_expired_pending_transfers(epoch: u64, chain: &Arc<Chain>) {
    let prefix = "pending_transfer:";
    let entries = chain.store.state_scan_prefix(prefix);
    for (key, raw) in entries {
        let Ok(j) = serde_json::from_slice::<serde_json::Value>(&raw) else { continue };
        let expires = j["expires_epoch"].as_u64().unwrap_or(0);
        if expires > epoch { continue; }
        let from = j["from"].as_str().unwrap_or("").to_owned();
        let token = j["token"].as_str().unwrap_or("").to_owned();
        let amount = j["amount"].as_u64().unwrap_or(0);
        if from.is_empty() || token.is_empty() || amount == 0 { continue; }
        let _ = chain.store.state_delete(&key);
        let _ = chain.store.credit(&from, &token, amount);
    }
}

/// Release per-epoch subscription fees from escrow → observers (50%) + treasury (15%) + recycle (35%).
/// Called once per epoch seal after all other reward distributions.
// Sync (BUG 6): no broadcast — replay-derived on every node from the winning EpochFinalize.
fn sweep_tracker_subscription_fees(
    epoch: u64,
    chain: &Arc<Chain>,
) {
    let escrows = chain.store.state_scan_prefix("tracker_sub_escrow:");
    for (escrow_key, raw) in escrows {
        let Ok(mut rec) = serde_json::from_slice::<serde_json::Value>(&raw) else { continue };
        let expires  = rec["expires_epoch"].as_u64().unwrap_or(0);
        let start    = rec["start_epoch"].as_u64().unwrap_or(0);
        let fee      = rec["fee_per_epoch"].as_u64().unwrap_or(0);
        let escrowed = rec["total_escrowed"].as_u64().unwrap_or(0);
        let paid_out = rec["paid_out"].as_u64().unwrap_or(0);

        if expires < epoch || fee == 0 || paid_out >= escrowed { continue; }
        if epoch < start { continue; }

        let this_fee = fee.min(escrowed.saturating_sub(paid_out));
        if this_fee == 0 { continue; }

        // Split: 50% to observers who pushed data this epoch, 35% recycle, 15% treasury.
        let serial = match rec["serial_commitment"].as_str() { Some(s) => s.to_owned(), None => continue };
        let observer_cut = this_fee * 50 / 100;
        let treasury_cut = this_fee * 15 / 100;
        let recycle_cut  = this_fee.saturating_sub(observer_cut).saturating_sub(treasury_cut);

        // Find observers who pushed TrackerSightingData for this serial this epoch.
        let route_prefix = format!("tracker_route:{}:{:016x}", serial, epoch);
        let sighting_data: Vec<String> = chain.store.state_scan_prefix(&route_prefix)
            .into_iter()
            .filter_map(|(_, v)| {
                let j = serde_json::from_slice::<serde_json::Value>(&v).ok()?;
                j["observer_id"].as_str().map(str::to_owned)
            })
            .collect::<std::collections::HashSet<_>>()
            .into_iter()
            .collect();

        let n = sighting_data.len() as u64;
        if n > 0 {
            let per_observer = observer_cut / n;
            for obs in &sighting_data {
                if per_observer == 0 { break; }
                let entry = LedgerEntry::TrackerCoverageReward {
                    observer_id: obs.clone(),
                    amount: per_observer,
                    epoch,
                };
                if let Err(e) = chain.apply_entry(&entry) {
                    warn!("tracker sub fee: observer credit failed for {} epoch {}: {}", obs, epoch, e);
                    continue;
                }
                // No broadcast — replay-derived on every node (BUG 6).
            }
        } else {
            // No observers pushed data — treat observer cut as recycle too.
            let _ = chain.store.credit(hone_types::RECYCLE_FUND_ACCOUNT, hone_types::NATIVE_TOKEN, observer_cut);
        }

        if treasury_cut > 0 {
            let _ = chain.store.credit("treasury", hone_types::NATIVE_TOKEN, treasury_cut);
        }
        if recycle_cut > 0 {
            let _ = chain.store.credit(hone_types::RECYCLE_FUND_ACCOUNT, hone_types::NATIVE_TOKEN, recycle_cut);
        }

        // Update escrow paid_out.
        rec["paid_out"] = serde_json::json!(paid_out + this_fee);
        let _ = chain.store.state_set(&escrow_key, &serde_json::to_vec(&rec).unwrap_or_default());
    }
}

// Sync (BUG 6): applies each pool reward entry to local state, no broadcast — rewards
// are replay-derived from the winning EpochFinalize on every node, so gossiping the
// reward entries is redundant and would double-credit (no per-epoch idempotency guard).
fn distribute_rewards_desktop<F>(
    epoch: u64,
    nodes: &[(String, u64)],
    pool: u64,
    chain: &Arc<Chain>,
    make_entry: F,
) where
    F: Fn(String, u64, u64) -> LedgerEntry,
{
    if nodes.is_empty() || pool == 0 { return; }
    let total: u64 = nodes.iter().map(|(_, s)| s).sum();
    let n = nodes.len() as u64;
    for (account, score) in nodes {
        let amount = if total == 0 { pool / n }
            else { (pool as u128 * *score as u128 / total as u128) as u64 };
        if amount == 0 { continue; }
        let entry = make_entry(account.clone(), amount, epoch);
        if let Err(e) = chain.apply_entry(&entry) {
            warn!("clock: reward apply failed for {} epoch {}: {}", account, epoch, e);
            continue;
        }
    }
}

// ── Key helpers ───────────────────────────────────────────────────────────────

fn load_signing_key(hex_seed: &str) -> Option<ed25519_dalek::SigningKey> {
    let bytes = hex::decode(hex_seed.trim()).ok()?;
    let arr: [u8; 32] = bytes.try_into().ok()?;
    Some(ed25519_dalek::SigningKey::from_bytes(&arr))
}

// ── Mempool heartbeat daemon ──────────────────────────────────────────────────

async fn run_mempool_node(
    chain:          Arc<Chain>,
    account:        String,
    genesis_ts:     u64,
    cmd_tx:         tokio::sync::mpsc::Sender<NetCmd>,
    relay_counter:  Arc<AtomicUsize>,
) {
    use hone_types::EPOCH_MS;
    info!("mempool node started: account={}", account);

    let elapsed = utils::now_ms().saturating_sub(genesis_ts);
    let mut last_epoch = elapsed / EPOCH_MS;

    loop {
        tokio::time::sleep(std::time::Duration::from_secs(5)).await;

        let elapsed = utils::now_ms().saturating_sub(genesis_ts);
        let epoch = elapsed / EPOCH_MS;
        if epoch <= last_epoch { continue; }
        last_epoch = epoch;

        // Consume the relay counter atomically — no double-counting across epochs.
        let entries_relayed = relay_counter.swap(0, Ordering::Relaxed) as u64;
        if entries_relayed == 0 {
            // No entries relayed this epoch — skip heartbeat; idle nodes don't earn.
            continue;
        }

        // P99 latency estimate: 200 ms represents a well-connected broadband relay node.
        // Measured propagation timing would require per-message timestamping; this is a
        // conservative honest estimate for a direct gossipsub participant.
        let propagation_latency_ms: u64 = 200;

        let entry = LedgerEntry::MempoolHeartbeat {
            operator:               account.clone(),
            epoch,
            propagation_latency_ms,
            entries_relayed,
            signed_by:              account.clone(),
        };

        // Signed and queued for consensus (applied at seal on every node), never locally.
        if let Err(e) = local_submit::submit_own(&chain, &cmd_tx, &entry).await {
            warn!("mempool: heartbeat not submitted epoch {}: {}", epoch, e);
            continue;
        }

        info!("mempool: heartbeat epoch {} relayed={} latency={}ms",
            epoch, entries_relayed, propagation_latency_ms);
    }
}

// ── tests ─────────────────────────────────────────────────────────────────────

#[cfg(test)]
mod reward_driver_tests {
    use super::*;

    fn make_chain(label: &str) -> (Chain, tempfile::TempDir) {
        let dir = tempfile::Builder::new()
            .prefix(&format!("hone_test_{}_", label))
            .tempdir()
            .unwrap();
        let store = crate::store::Store::open(dir.path()).unwrap();
        let chain = Chain::new(store, format!("node-{}", label), "hone-test".to_string());
        (chain, dir)
    }

    fn mark_finalized(chain: &Chain, epoch: u64, sealers: &[&str]) {
        chain.store.set_epoch_meta(epoch, &serde_json::json!({
            "finalized": true,
            "sealed_by": sealers,
        })).unwrap();
    }

    // NOTE: the tests that pinned a "permanently unfinalizable" verdict were removed
    // with the rule itself (2026-07-30). They asserted the verdict was independent of
    // tip position, which was true — and irrelevant, because the verdict also has to be
    // independent of what each node LOCALLY holds, and it was not. Tests that check the
    // wrong property are worse than no tests: these were cited as evidence the rule was
    // safe. See the removal comment in the driver, and proposal p1a4f0c7.






    /// nebra 2026-11-03: reward quorum (from peers) arrived before this node wrote its
    /// epoch_validators snapshot, and it finalized a real hash with sealed_by=[] (paid
    /// nobody). Now: the snapshot is re-derived from the registered clocks and adopted only
    /// if it reproduces the quorum hash; a hash it cannot reproduce is never finalized.
    #[test]
    fn missing_validator_snapshot_is_derived_only_when_it_matches_the_hash() {
        let (live, _d1) = make_chain("snap-live");
        let (late, _d2) = make_chain("snap-late");
        let e = 351_330u64;
        let set = clock::registered_clock_nodes(&live.store, e);
        live.store.state_set(&format!("epoch_validators:{e}"), &serde_json::to_vec(&set).unwrap()).unwrap();
        let h = clock::compute_rewards_hash(e, &live.store);
        assert!(late.store.state_get(&format!("epoch_validators:{e}")).is_none());
        assert!(!needs_validator_snapshot(&late.store, e, &h), "derivable -> adopted");
        assert_eq!(finalize_sealers(&late.store, e, &h), finalize_sealers(&live.store, e, &h));
        // A hash over some other validator set is not reproducible: wait, never guess.
        let (other, _d3) = make_chain("snap-other");
        assert!(needs_validator_snapshot(&other.store, e + 1, "deadbeef"));
        assert!(other.store.state_get(&format!("epoch_validators:{}", e + 1)).is_none());
        assert!(!needs_validator_snapshot(&other.store, e, &clock::no_reward_hash(e)));
    }

    // ── recycled_cumulative repair ───────────────────────────────────────────────

    /// The live-mainnet case: the gap credit landed via a path that bypassed the
    /// counter, so the lifetime figure is short by exactly the gap. Repair once.
    #[test]
    fn repair_counts_a_genesis_gap_that_was_credited_but_never_counted() {
        let (chain, _d) = make_chain("repair-gap");
        let f = 5_000u64;
        let gap = hone_types::genesis_gap_recycle_hunits(f);
        assert!(gap > 0, "test needs a real gap");
        // Simulate the old bypass: credit applied, guard set, counter never advanced.
        chain.store.credit(hone_types::RECYCLE_FUND_ACCOUNT, hone_types::NATIVE_TOKEN, gap).unwrap();
        chain.store.state_set("genesis_gap_recycled", b"1").unwrap();
        chain.store.state_set("genesis_first_sealed_epoch", f.to_string().as_bytes()).unwrap();
        assert_eq!(read_recycled_cumulative(&chain), 0, "precondition: uncounted");

        repair_recycled_cumulative(&chain);
        assert_eq!(read_recycled_cumulative(&chain), gap as u128,
            "repair must add exactly the gap amount");

        // Idempotent — a restart must not double-count.
        repair_recycled_cumulative(&chain);
        repair_recycled_cumulative(&chain);
        assert_eq!(read_recycled_cumulative(&chain), gap as u128,
            "repair ran more than once — lifetime figure is now overstated");
    }

    /// Balances are NOT touched: the tokens were always in the fund, only the
    /// record of them was short.
    #[test]
    fn repair_does_not_move_any_tokens() {
        let (chain, _d) = make_chain("repair-nobalance");
        let f = 5_000u64;
        let gap = hone_types::genesis_gap_recycle_hunits(f);
        chain.store.credit(hone_types::RECYCLE_FUND_ACCOUNT, hone_types::NATIVE_TOKEN, gap).unwrap();
        chain.store.state_set("genesis_gap_recycled", b"1").unwrap();
        chain.store.state_set("genesis_first_sealed_epoch", f.to_string().as_bytes()).unwrap();
        let before = chain.store.total_supply(hone_types::NATIVE_TOKEN);
        repair_recycled_cumulative(&chain);
        assert_eq!(chain.store.total_supply(hone_types::NATIVE_TOKEN), before,
            "repair must be record-only — it altered issued supply");
    }

    /// A chain that never credited the gap must not be "repaired" — the fixed
    /// credit path will count it when it fires.
    #[test]
    fn repair_is_a_noop_before_the_gap_credit_has_fired() {
        let (chain, _d) = make_chain("repair-early");
        chain.store.state_set("genesis_first_sealed_epoch", b"5000").unwrap();
        repair_recycled_cumulative(&chain);
        assert_eq!(read_recycled_cumulative(&chain), 0);
        assert!(chain.store.state_get("genesis_gap_counted").is_none(),
            "must not latch the guard before the credit exists");
    }

    // ── reward cursor visibility ─────────────────────────────────────────────────

    /// The stall must be observable. A hole below applied work is the signature of
    /// an epoch the walk is waiting on.
    #[test]
    fn reward_cursor_reports_the_hole_the_walk_is_waiting_on() {
        let (chain, _d) = make_chain("cursor-gap");
        mark_done(&chain, &[1, 2, 3, 5, 6]);
        let c = chain.store.reward_cursor();
        assert_eq!(c.contiguous, 3, "frontier stops below the hole");
        assert_eq!(c.applied, 5);
        assert_eq!(c.first_gap, Some(4), "epoch 4 is what the walk is blocked on");
        assert!(c.stalled());
    }

    /// No hole → not stalled, and the frontier is the highest applied epoch.
    #[test]
    fn reward_cursor_reports_no_gap_when_contiguous() {
        let (chain, _d) = make_chain("cursor-clean");
        mark_done(&chain, &[1, 2, 3, 4, 5, 6, 7]);
        let c = chain.store.reward_cursor();
        assert_eq!((c.floor, c.contiguous, c.highest, c.applied), (1, 7, 7, 7));
        assert!(!c.stalled());

        let (empty, _d2) = make_chain("cursor-empty");
        let e = empty.store.reward_cursor();
        assert_eq!((e.floor, e.contiguous, e.applied), (0, 0, 0));
        assert!(!e.stalled(), "a node that has rewarded nothing is not stalled");
    }

    /// THE COLD-START CASE. On a backdated chain the driver aligns its start to the
    /// tracking window, so epochs 1..floor-1 were never applied by this node and never
    /// will be — the genesis-gap credit covers them. Measuring contiguity from epoch 1
    /// reported a phantom hole at epoch 1 and a frontier of 0 on a perfectly healthy
    /// node, which made /api/supply compare real issued supply against zero and declare
    /// `accounting_ok: false` permanently. Caught on a live gate node, not in review.
    #[test]
    fn reward_cursor_treats_a_cold_start_floor_as_healthy_not_stalled() {
        let (chain, _d) = make_chain("cursor-coldstart");
        mark_done(&chain, &[121, 122, 123, 124, 125]);
        let c = chain.store.reward_cursor();
        assert_eq!(c.floor, 121, "floor is the lowest epoch this node ever rewarded");
        assert_eq!(c.contiguous, 125, "contiguous is measured FROM the floor, not epoch 1");
        assert_eq!(c.highest, 125);
        assert_eq!(c.first_gap, None, "epochs below the floor are not a hole");
        assert!(!c.stalled(), "a cold-start floor must never read as a stall");
    }

    /// A hole ABOVE a cold-start floor is still a real stall.
    #[test]
    fn reward_cursor_still_detects_a_hole_above_a_cold_start_floor() {
        let (chain, _d) = make_chain("cursor-coldstart-gap");
        mark_done(&chain, &[121, 122, 124, 125]);
        let c = chain.store.reward_cursor();
        assert_eq!(c.floor, 121);
        assert_eq!(c.contiguous, 122);
        assert_eq!(c.first_gap, Some(123));
        assert!(c.stalled());
    }

    /// The holes must be enumerated, because supply conservation is stated against the
    /// epochs actually APPLIED, not against a contiguous range. While the driver holds a
    /// hole it has legitimately credited epochs above it, so a contiguous comparison
    /// shows a phantom surplus equal to exactly those credits — measured live on mainnet
    /// mid-recovery as a 2,319,539,999,948 hunit "surplus" on a perfectly conserved chain.
    #[test]
    fn reward_cursor_enumerates_holes_so_conservation_can_exclude_them() {
        let (chain, _d) = make_chain("cursor-missing");
        // Applied 100..110 except 103, 104 and 107.
        mark_done(&chain, &[100, 101, 102, 105, 106, 108, 109, 110]);
        let c = chain.store.reward_cursor();
        assert_eq!(c.floor, 100);
        assert_eq!(c.contiguous, 102, "frontier stops below the first hole");
        assert_eq!(c.highest, 110, "but work HAS been applied up to 110");
        assert_eq!(c.first_gap, Some(103));
        assert_eq!(c.missing, vec![103, 104, 107],
            "every hole in the applied span must be reported, not just the first");

        // The conservation correction: emission through `highest` minus the holes must
        // equal emission over exactly the applied set.
        let span = hone_types::cumulative_emission_through(c.highest);
        let holes: u64 = c.missing.iter().map(|e| hone_types::block_reward_at(*e)).sum();
        let applied_only: u64 = (1..=c.highest)
            .filter(|e| !c.missing.contains(e))
            .map(hone_types::block_reward_at)
            .sum();
        assert_eq!(span - holes, applied_only,
            "span-minus-holes must equal the emission of the applied set");
    }

    /// No hole → nothing to exclude.
    #[test]
    fn reward_cursor_reports_no_holes_when_contiguous() {
        let (chain, _d) = make_chain("cursor-nomissing");
        mark_done(&chain, &[200, 201, 202, 203]);
        let c = chain.store.reward_cursor();
        assert!(c.missing.is_empty());
        assert_eq!((c.contiguous, c.highest), (203, 203));
    }

    /// Mainnet 2026-11-02: during a partition grouchly solo-sealed epoch 339222 (writing
    /// an epoch_validators snapshot) and beastly did not. Catch-up votes must still be
    /// identical on both, reach quorum from two operators, and pay nobody on either node.
    #[test]
    fn catchup_no_reward_vote_is_node_independent_and_pays_nobody() {
        let e = 339_222u64;
        let (with_snap, _d1) = make_chain("catchup-snap");
        let (no_snap, _d2) = make_chain("catchup-nosnap");
        let set = vec!["josh".to_string(), "natoshisakamoto".to_string(), "shindevlin".to_string()];
        with_snap.store.state_set(&format!("epoch_validators:{e}"),
            &serde_json::to_vec(&set).unwrap()).unwrap();

        // The old vote (local snapshot hash) differs between the two — the stall.
        assert_ne!(clock::compute_rewards_hash(e, &with_snap.store),
                   clock::compute_rewards_hash(e, &no_snap.store));
        // The catch-up vote does not depend on the store at all.
        let h = clock::no_reward_hash(e);
        assert_eq!(h, clock::compute_rewards_hash(e, &no_snap.store));
        assert_ne!(h, clock::no_reward_hash(e + 1));
        // A real snapshot, even an empty one, never hashes to the no-reward hash.
        no_snap.store.state_set(&format!("epoch_validators:{}", e + 1), b"[]").unwrap();
        assert_ne!(clock::compute_rewards_hash(e + 1, &no_snap.store), clock::no_reward_hash(e + 1));

        // Both nodes tally the same votes to the same result.
        for chain in [&with_snap, &no_snap] {
            let c = clock::ClockConsensus::new();
            let mut fin = c.subscribe_finalized();
            let voters = |_: u64| set.clone();
            assert_eq!(c.receive_catchup_votes("natoshisakamoto", &[(e, h.clone())], voters, |_| false), 0);
            assert_eq!(c.receive_catchup_votes("shindevlin", &[(e, h.clone())], voters, |_| false), 1);
            let ev = fin.try_recv().unwrap();
            assert_eq!(ev.rewards_hash, h);
            // ...and write the same (empty) sealed_by, snapshot or not.
            assert!(finalize_sealers(&chain.store, e, &ev.rewards_hash).is_empty());
        }
        // A live quorum hash still pays the snapshot.
        let live = clock::compute_rewards_hash(e, &with_snap.store);
        assert_eq!(finalize_sealers(&with_snap.store, e, &live), set);
    }

    /// A peer's echo of a live finalize is co-signed only when it is the hash over our own
    /// snapshot, comes from a reward voter, and is not the no-reward hash.
    #[test]
    fn catchup_adopts_only_echoes_of_our_own_snapshot_hash() {
        let e = 340_063u64;
        let (chain, _d) = make_chain("catchup-adopt");
        let set = vec!["josh".to_string(), "natoshisakamoto".to_string(), "shindevlin".to_string()];
        chain.store.state_set(&format!("epoch_validators:{e}"),
            &serde_json::to_vec(&set).unwrap()).unwrap();
        let x = clock::compute_rewards_hash(e, &chain.store);
        assert_eq!(adoptable_echoes(&chain, "natoshisakamoto", &[(e, x.clone())]), vec![(e, x.clone())]);
        assert!(adoptable_echoes(&chain, "mallory", &[(e, x.clone())]).is_empty());
        assert!(adoptable_echoes(&chain, "natoshisakamoto", &[(e, "ff".into())]).is_empty());
        // No snapshot here: nothing to co-sign, the no-reward vote stands.
        let n = clock::no_reward_hash(e + 1);
        assert!(adoptable_echoes(&chain, "natoshisakamoto", &[(e + 1, n)]).is_empty());
    }

    /// One operator alone (several "josh" ids) never finalizes a catch-up epoch.
    #[test]
    fn catchup_no_reward_vote_still_needs_two_operators() {
        let e = 400_000u64;
        let h = clock::no_reward_hash(e);
        let c = clock::ClockConsensus::new();
        let voters = |_: u64| vec!["josh".to_string(), "josh@aa".to_string(), "natoshisakamoto".to_string()];
        assert_eq!(c.receive_catchup_votes("josh", &[(e, h.clone())], voters, |_| false), 0);
        assert_eq!(c.receive_catchup_votes("josh@aa", &[(e, h.clone())], voters, |_| false), 0);
    }


    // ── Native emission conservation (Beastly e5b9d2f74a13, Shin's framing) ──
    //
    // The chain has ONE emission rule, not a set of features: each epoch's budget
    // is block_reward_at(epoch), and every hunit of it is either PAID to something
    // that earned it or CREDITED to __recycle_fund__. Never more (no minting "just
    // for emitting"), never less (nothing forfeited). The genesis "reclaim" is not
    // a separate mechanism — it is this same rule applied to a run of epochs that
    // had zero earners.
    //
    // This asserts that invariant directly on total supply, so it covers every lane
    // at once — layer_a damping, reserve splits, the clock carve, idle/scarcity
    // recycle, rounding remainder, and all reward payouts — without enumerating
    // them. A new lane that mints outside the budget fails this test even if nobody
    // remembers to update it, which is the point: the clock lane was exactly such a
    // leak and no existing test caught it.
    fn total_supply(chain: &Chain) -> u128 {
        // Balances AND stake. CF_BALANCES alone undercounts: reserve pools hold
        // balances with no account record (so scan_account_ids() misses them), and
        // staked tokens have left CF_BALANCES entirely — during the clock bootstrap
        // grace a ClockReward is paid into stake, so a balances-only total reports
        // correctly-paid rewards as missing supply.
        chain.store.total_supply(hone_types::NATIVE_TOKEN) + chain.store.total_staked()
    }

    /// 2026-11-09: ferryvps missed epoch 354,945 (down across the boundary while it
    /// restarted) and its reward driver stalled there for days: no HTTP peer was reachable
    /// and no clock ever re-votes an epoch it has finalized. Two nodes, one missing an
    /// epoch: the gap node takes the clocks' signed echoes (the gossip "fin" answer),
    /// tallies them with the catch-up quorum (one operator is not enough), adopts the
    /// validator snapshot only if it hashes to the agreed rewards_hash, and after the
    /// reward replay both nodes hold identical state.
    #[test]
    fn missed_epoch_heals_from_gossip_finalize_echo() {
        let (a, _da) = make_chain("fe_a");
        let (b, _db) = make_chain("fe_b");
        let (a, b) = (std::sync::Arc::new(a), std::sync::Arc::new(b));
        let e = 354_945u64;
        let snap = serde_json::to_vec(&vec!["josh".to_string(), "natoshisakamoto".into(), "shindevlin".into()]).unwrap();
        for c in [&a, &b] {
            for x in [e - 1, e + 1] { c.store.state_set(&format!("epoch_validators:{x}"), &snap).unwrap(); }
        }
        a.store.state_set(&format!("epoch_validators:{e}"), &snap).unwrap();
        let fin = |c: &Chain, x: u64, hash: String| {
            let sealers = finalize_sealers(&c.store, x, &hash);
            c.apply_entry(&LedgerEntry::EpochFinalize { epoch: x, node_id: "natoshisakamoto".into(),
                rewards_hash: hash, quorum: 2, sealed_by: sealers, state_root: String::new(), timestamp: 0 }).unwrap();
        };
        for x in e - 1..=e + 1 { fin(&*a, x, clock::compute_rewards_hash(x, &a.store)); }
        for x in [e - 1, e + 1] { fin(&*b, x, clock::compute_rewards_hash(x, &b.store)); }
        assert!(!epoch_is_finalized(&b, e));
        let h = clock::compute_rewards_hash(e, &a.store);
        assert!(needs_validator_snapshot(&b.store, e, &h), "B cannot derive the snapshot alone");
        // A (a clock) answers the "fin" request.
        let (votes, snaps) = epoch_sync::finalize_echo(&a, e - 1, e + 1);
        assert_eq!(votes.len(), 3);
        // A forged snapshot is never adopted.
        epoch_sync::offer_snapshot(e, &serde_json::json!(["mallory"]));
        assert!(needs_validator_snapshot(&b.store, e, &h));
        epoch_sync::offer_snapshot(e, &snaps[&e.to_string()]);
        let clock = clock::ClockConsensus::new();
        let mut rx = clock.subscribe_finalized();
        let voters = |_x: u64| vec!["josh".to_string(), "natoshisakamoto".into(), "shindevlin".into()];
        let mine: Vec<(u64, String)> = votes.iter().filter(|(x, _)| *x == e).cloned().collect();
        assert_eq!(clock.receive_catchup_votes("natoshisakamoto", &mine, voters, |x| epoch_is_finalized(&b, x)), 0,
            "one operator cannot finalize");
        assert_eq!(clock.receive_catchup_votes("shindevlin", &mine, voters, |x| epoch_is_finalized(&b, x)), 1);
        let ev = rx.try_recv().unwrap();
        assert_eq!((ev.epoch, ev.rewards_hash.as_str()), (e, h.as_str()));
        assert!(!needs_validator_snapshot(&b.store, ev.epoch, &ev.rewards_hash), "snapshot adopted");
        fin(&*b, ev.epoch, ev.rewards_hash.clone());
        assert_eq!(b.store.get_epoch_meta(e).unwrap().unwrap()["sealed_by"],
            a.store.get_epoch_meta(e).unwrap().unwrap()["sealed_by"]);
        // Reward replay on both, in epoch order: identical state.
        for c in [&a, &b] {
            for x in e - 1..=e + 1 {
                let m = c.store.get_epoch_meta(x).unwrap().unwrap();
                let s: Vec<String> = serde_json::from_value(m["sealed_by"].clone()).unwrap();
                assert_eq!(s.len(), 3);
                emit_epoch_rewards(x, &s, c);
            }
        }
        assert_eq!(a.store.balance_merkle_root(), b.store.balance_merkle_root());
    }

    /// Runtime pool: attestations of THIS epoch pay their hosts via RuntimeReward, and
    /// nothing before VERIFIED_WORK_REWARDS_EPOCH.
    #[test]
    fn runtime_pool_pays_attested_hosts() {
        let gate = hone_types::VERIFIED_WORK_REWARDS_EPOCH;
        for (e, paid) in [(gate, true), (gate - 1, false)] {
            let (chain, _d) = make_chain("runtime_pool");
            let chain = std::sync::Arc::new(chain);
            chain.store.credit(hone_types::RECYCLE_FUND_ACCOUNT, hone_types::NATIVE_TOKEN, 1u64 << 50).unwrap();
            chain.store.state_set(&format!("service_attest:{e}:host1"), b"2").unwrap();
            chain.store.state_set(&format!("service_attest:{}:host2", e - 1), b"1").unwrap();
            emit_epoch_rewards(e, &[], &chain);
            assert_eq!(chain.store.get_balance("host1", hone_types::NATIVE_TOKEN) > 0, paid, "epoch {e}");
            assert_eq!(chain.store.get_balance("host2", hone_types::NATIVE_TOKEN), 0, "another epoch pays nothing now");
        }
    }

    /// A coverage report naming a gateway pays 60/40 from the gate; before it, all to the reporter.
    #[test]
    fn coverage_report_gateway_gets_forty_percent() {
        let gate = hone_types::VERIFIED_WORK_REWARDS_EPOCH;
        for (e, split) in [(gate, true), (gate - 1, false)] {
            let (chain, _d) = make_chain("cov_gateway");
            let chain = std::sync::Arc::new(chain);
            chain.store.credit(hone_types::RECYCLE_FUND_ACCOUNT, hone_types::NATIVE_TOKEN, 1u64 << 50).unwrap();
            chain.apply_entry(&LedgerEntry::CoverageReport {
                reporter: "rep".into(), lat: 53.3, lon: -6.2, signal_dbm: None,
                carrier_mcc_mnc: "272-01".into(), technology: "none".into(), data_hash: "h".into(),
                gateway_account: Some("gw".into()), epoch: e, signed_by: "rep".into(),
            }).unwrap();
            emit_epoch_rewards(e, &[], &chain);
            let (r, g) = (chain.store.get_balance("rep", hone_types::NATIVE_TOKEN), chain.store.get_balance("gw", hone_types::NATIVE_TOKEN));
            assert!(r > 0, "epoch {e}");
            assert_eq!(g > 0, split, "epoch {e}: reporter {r} gateway {g}");
            if split { assert!((g as u128 * 6_000).abs_diff(r as u128 * 4_000) <= 10_000, "60/40: {r}/{g}"); }
        }
    }

    /// The usefulness-points path: the owner's latest SensorSummary decides the gateway.
    #[test]
    fn latest_summary_decides_the_usefulness_gateway() {
        let (chain, _d) = make_chain("sum_gateway");
        let gate = hone_types::VERIFIED_WORK_REWARDS_EPOCH;
        let send = |gw: Option<&str>, w: u64, epoch: u64| chain.apply_entry(&LedgerEntry::SensorSummary {
            sensor_id: "s".into(), owner: "rep".into(), batch_hash: String::new(), cell: "896d75d960bffff".into(),
            window: w, metrics: [("wifi.ap_count".to_string(), 3i64)].into_iter().collect(),
            gateway_account: gw.map(str::to_owned), epoch, signed_by: "rep".into(),
        }).unwrap();
        let gw = || chain.store.state_get("usum_gw:rep");
        send(Some("gw"), 1, gate - 1);
        assert_eq!(gw(), None, "nothing recorded before the gate");
        send(Some("gw"), 2, gate);
        assert_eq!(gw().as_deref(), Some(&b"gw"[..]));
        send(None, 3, gate);
        assert_eq!(gw().as_deref(), Some(&b""[..]), "a direct summary clears it");
    }

    /// Verifier peers come from the peer/bootstrap addresses, de-duplicated, no fixed IPs.
    #[test]
    fn peer_api_urls_from_addresses() {
        let addrs = ["/ip4/10.0.0.1/tcp/6942/p2p/x", "/ip4/10.0.0.1/udp/1", "/dns4/h/tcp/1"].map(String::from);
        assert_eq!(epoch_sync::api_urls(&addrs), vec!["http://10.0.0.1:4242".to_string()]);
    }

    #[test]
    fn emission_conserves_epoch_budget_exactly() {
        let (chain, _d) = make_chain("emit_conserve");
        let chain = std::sync::Arc::new(chain);
        let sealers = vec!["clockA".to_string(), "clockB".to_string()];

        // Several epochs inside era < RECYCLE_ERA, where the budget is
        // block_reward_at(epoch) rather than drawn from the recycle fund.
        for e in [1u64, 5, 121, 1_000, 71_603] {
            assert!(hone_types::era(e) < hone_types::RECYCLE_ERA,
                    "epoch {e} must be pre-recycle-era for this assertion");
            let before = total_supply(&chain);
            emit_epoch_rewards(e, &sealers, &chain);
            let minted = total_supply(&chain) - before;
            let budget = hone_types::block_reward_at(e) as u128;
            assert_eq!(
                minted, budget,
                "epoch {e}: minted {minted} != budget {budget} (delta {}) — \
                 something minted outside the ceiling or forfeited tokens",
                minted as i128 - budget as i128
            );
        }
    }

    /// The same rule with NO sealers: nobody earned, so the entire budget must
    /// land in the recycle fund — identical to a pre-launch epoch. This is the
    /// genesis-gap case expressed as what it actually is.
    #[test]
    fn epoch_with_no_earners_recycles_whole_budget() {
        let (chain, _d) = make_chain("emit_empty");
        let chain = std::sync::Arc::new(chain);
        let before_total = total_supply(&chain);
        let before_recycle = chain.store.get_balance(
            hone_types::RECYCLE_FUND_ACCOUNT, hone_types::NATIVE_TOKEN);

        emit_epoch_rewards(500, &[], &chain);

        let budget = hone_types::block_reward_at(500) as u128;
        let minted = total_supply(&chain) - before_total;
        let recycled = (chain.store.get_balance(
            hone_types::RECYCLE_FUND_ACCOUNT, hone_types::NATIVE_TOKEN)
            .saturating_sub(before_recycle)) as u128;
        let treasury = chain.store.get_balance(
            hone_types::TREASURY_ACCOUNT, hone_types::NATIVE_TOKEN) as u128;
        let testnet = chain.store.get_balance(
            hone_types::TESTNET_FUND_ACCOUNT, hone_types::NATIVE_TOKEN) as u128;
        assert_eq!(minted, budget, "empty epoch still minted != budget");
        // Now that BOTH testnet and treasury are funded from earnings rather than
        // from the ceiling, an epoch with no earners must recycle the whole budget —
        // nothing is entitled to a cut of activity that did not happen.
        assert_eq!(treasury, 0, "empty epoch paid the treasury {treasury}");
        assert_eq!(testnet, 0, "empty epoch paid testnet {testnet}");
        assert_eq!(recycled, budget,
            "empty epoch: recycled {recycled} != budget {budget} — an epoch with no \
             earners must recycle all of it");
    }


    /// Seal-anchored attendance: gated ON, `emit_epoch_rewards` credits attendance from the
    /// ACTUAL per-device seal record — the device that sealed gets a point, the dark one does
    /// not — and gated OFF it writes nothing (live state_root untouched until activation).
    #[test]
    fn seal_anchored_attendance_credits_real_sealers_only_and_is_gated() {
        let (chain, _d) = make_chain("attend_gate");
        let chain = std::sync::Arc::new(chain);
        let epoch = 5_000u64; // past bootstrap grace

        // Two registered, staked clocks.
        for n in ["present", "dark"] {
            chain.store.state_set(
                &format!("clock_reg:{n}"),
                &serde_json::to_vec(&serde_json::json!({
                    "node_id": n, "stake": 100_000_000_000u64, "registered_epoch": 0, "pubkey": "aa"
                })).unwrap(),
            ).unwrap();
        }
        // Only `present` actually sealed this epoch (its EpochSeal landed on-chain).
        chain.store.state_set(
            &format!("epoch_node_seal:{epoch}:present"), b"seal_hash_hex").unwrap();

        // Epoch-anchored validator snapshot the accrual iterates (the same bytes the reward path
        // uses), persisted per epoch when the epoch sealed.
        chain.store.state_set(
            &format!("epoch_validators:{epoch}"),
            &serde_json::to_vec(&vec!["present".to_string(), "dark".to_string()]).unwrap(),
        ).unwrap();

        // ── Gated OFF (default): no device_attend is written at all. ──
        emit_epoch_rewards(epoch, &["present".to_string(), "dark".to_string()], &chain);
        assert!(chain.store.state_get("device_attend:present").is_none(),
            "attendance must NOT be recorded before the activation epoch");
        assert!(chain.store.state_get("device_attend:dark").is_none());

        // ── Activation epoch is an EPOCH: set it ABOVE this epoch → still OFF here. ──
        chain.store.state_set("chain_param:weighted_quorum",
            &serde_json::to_vec(&(epoch + 100)).unwrap()).unwrap();
        emit_epoch_rewards(epoch, &["present".to_string(), "dark".to_string()], &chain);
        assert!(chain.store.state_get("device_attend:present").is_none(),
            "epoch before the activation height must NOT accrue");

        // ── Activation at/below this epoch → attendance accrues from the real seal record. ──
        chain.store.state_set("chain_param:weighted_quorum",
            &serde_json::to_vec(&1u64).unwrap()).unwrap();
        emit_epoch_rewards(epoch, &["present".to_string(), "dark".to_string()], &chain);
        // Idempotency: a second call for the SAME epoch must NOT double-count (write-once guard).
        emit_epoch_rewards(epoch, &["present".to_string(), "dark".to_string()], &chain);

        let present: serde_json::Value = serde_json::from_slice(
            &chain.store.state_get("device_attend:present").expect("present attendance written")).unwrap();
        let dark: serde_json::Value = serde_json::from_slice(
            &chain.store.state_get("device_attend:dark").expect("dark attendance written")).unwrap();
        // One epoch counted (NOT two, despite two calls); only the real sealer got a seal credit.
        assert_eq!(present["epochs"].as_u64(), Some(1), "write-once guard must prevent double-count");
        assert_eq!(present["sealed"].as_u64(), Some(1), "the device that sealed must be credited");
        assert_eq!(dark["epochs"].as_u64(), Some(1));
        assert_eq!(dark["sealed"].as_u64(), Some(0), "a registered device that did NOT seal earns no attendance");
    }

    /// Testnet is funded from EARNED, not from the ceiling (Shin, 2026-07-29).
    ///
    /// An epoch where nobody earned anything must fund testnet with nothing — the
    /// old budget-proportional top-up paid 0.4% regardless, so the fund accrued
    /// tokens nobody earned while reading as "emitted" rather than recycled.
    #[test]
    fn testnet_share_is_zero_when_nothing_was_earned() {
        let (chain, _d) = make_chain("testnet_empty");
        let chain = std::sync::Arc::new(chain);
        let before = chain.store.get_balance(
            hone_types::TESTNET_FUND_ACCOUNT, hone_types::NATIVE_TOKEN);

        // No sealers, no registered workers -> nothing is earned this epoch.
        emit_epoch_rewards(600, &[], &chain);

        let after = chain.store.get_balance(
            hone_types::TESTNET_FUND_ACCOUNT, hone_types::NATIVE_TOKEN);
        assert_eq!(after, before,
            "an epoch that earned nothing funded testnet with {} hunits — testnet must \
             be a share of earnings, not a skim off the budget", after - before);
    }

    /// And it must never exceed its budget: whatever testnet receives comes out of
    /// the remainder that would otherwise recycle, so total minted is unchanged.
    #[test]
    fn testnet_share_never_breaks_conservation() {
        let (chain, _d) = make_chain("testnet_conserve");
        let chain = std::sync::Arc::new(chain);
        let sealers = vec!["clockA".to_string(), "clockB".to_string()];
        for e in [50u64, 121, 5_000] {
            let before = total_supply(&chain);
            emit_epoch_rewards(e, &sealers, &chain);
            let minted = total_supply(&chain) - before;
            assert_eq!(minted, hone_types::block_reward_at(e) as u128,
                "epoch {e}: testnet share pushed minted off the budget");
        }
    }


    /// Bootstrap grace: a clock with ZERO stake must still be tracked for uptime and
    /// earn, because during grace nobody can be staked — staking debits balance,
    /// balance comes from rewards, rewards were gated on stake. Observed live: both
    /// clocks sealed at 2/2 for 19 epochs and earned nothing.
    #[test]
    fn unstaked_clock_earns_during_bootstrap_grace() {
        let (chain, _d) = make_chain("clk_grace");
        let chain = std::sync::Arc::new(chain);
        // Register a clock with no stake, exactly as a fresh node does.
        chain.store.state_set("clock_reg:nodeA", br#"{"node_id":"nodeA","stake":0}"#).unwrap();
        let in_grace = hone_types::CLOCK_BOOTSTRAP_GRACE_END_EPOCH - 1;
        let before = total_supply(&chain);
        emit_epoch_rewards(in_grace, &["nodeA".to_string()], &chain);
        // It must now be in the uptime window at all — null was the live symptom.
        assert!(chain.store.state_get("clock_uptime:nodeA").is_some(),
            "unstaked clock was not tracked during grace — this is the live bug");
        // During grace the reward builds STAKE, not balance (CLOCK_BOOTSTRAP_GRACE).
        let reg = chain.store.state_get("clock_reg:nodeA")
            .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
            .expect("clock_reg should still exist");
        assert!(reg["stake"].as_u64().unwrap_or(0) > 0,
            "clock_reg record not kept in step with CF_STAKES — the eligibility filter reads it");
        // Conservation now HOLDS: the stake portion is credited via set_stake, so the
        // tokens are real and counted, and the spillover above the minimum goes to
        // balance. Previously this shortfell by exactly one clock allotment because the
        // amount was only written as a number into clock_reg JSON and never credited —
        // neither paid nor recycled.
        assert_eq!(total_supply(&chain) - before,
                   hone_types::block_reward_at(in_grace) as u128,
                   "grace-era epoch minted off-budget");
        // And the stake must be visible where stake_weight() looks — CF_STAKES —
        // not only in the clock_reg record the eligibility filter reads.
        assert!(chain.store.get_stake("nodeA") > 0,
            "stake top-up not visible via get_stake() — CF_STAKES must be canonical, \
             or stake_weight() cannot see it");
    }

    /// After grace the stake GATE returns (an unstaked clock stops being tracked) —
    /// but the earnings->stake top-up itself is permanent, so a clock that is tracked
    /// still refills its minimum from rewards at any height. These are two separate
    /// rules and only the gate is height-dependent.
    #[test]
    fn unstaked_clock_not_tracked_after_grace() {
        let (chain, _d) = make_chain("clk_postgrace");
        let chain = std::sync::Arc::new(chain);
        chain.store.state_set("clock_reg:nodeB", br#"{"node_id":"nodeB","stake":0}"#).unwrap();
        let post = hone_types::CLOCK_BOOTSTRAP_GRACE_END_EPOCH + 1;
        emit_epoch_rewards(post, &["nodeB".to_string()], &chain);
        assert!(chain.store.state_get("clock_uptime:nodeB").is_none(),
            "unstaked clock should be dropped once grace ends");
    }

    fn mark_done(chain: &Chain, epochs: &[u64]) {
        for e in epochs {
            chain.store.state_set(&format!("epoch_finalized_done:{}", e), b"1").unwrap();
        }
    }

    #[test]
    fn fresh_node_resumes_at_zero() {
        let (chain, _d) = make_chain("fresh");
        assert_eq!(highest_contiguous_rewarded_from_epoch_one(&chain), 0);
        assert_eq!(highest_contiguous_rewarded(&chain), 0);
    }

    #[test]
    fn resumes_at_highest_contiguous_epoch() {
        let (chain, _d) = make_chain("contig");
        mark_done(&chain, &[1, 2, 3, 4, 5]);
        assert_eq!(highest_contiguous_rewarded(&chain), 5);
    }

    /// The BUG 6 residual case (Grouchly 7c1f9e83): epoch 4 is an unresolved gap. We must
    /// resume at 3 and retry 4 — NOT jump to 9 and drop 4's reward forever (state_root
    /// fork). Restart must not be able to outrun a gap.
    #[test]
    fn stops_below_an_unresolved_gap() {
        let (chain, _d) = make_chain("gap");
        mark_done(&chain, &[1, 2, 3, 5, 6, 7, 8, 9]); // 4 missing
        assert_eq!(highest_contiguous_rewarded(&chain), 3);
    }

    /// A node that never applied epoch 1 has a FLOOR of 2 — it has not "done nothing".
    ///
    /// This test previously asserted 0, encoding the epoch-1-relative reading, and that
    /// premise is retired deliberately. Returning 0 here is what made a restarted mainnet
    /// node look fresh: the driver took the cold-start branch, jumped its floor to
    /// `cur - 64`, and silently abandoned ~295 epochs of backlog. On a backdated chain
    /// EVERY node has a floor above 1, so the old reading misfired on all of them.
    #[test]
    fn a_floor_above_epoch_one_is_not_a_fresh_node() {
        let (chain, _d) = make_chain("gap1");
        mark_done(&chain, &[2, 3, 4]);
        assert_eq!(highest_contiguous_rewarded_from_epoch_one(&chain), 0,
            "the old epoch-1-relative reading — retained only to document the bug");
        assert_eq!(highest_contiguous_rewarded(&chain), 4,
            "floor-relative: floor is 2, and 2..4 are contiguous, so resume at 4");
    }

    /// The guarantee that must survive the change: a restart can never outrun a gap
    /// ABOVE the floor. Skipping one would drop that epoch's reward permanently on this
    /// node while a node that finalized it sooner applies it → state_root fork.
    #[test]
    fn restart_cannot_outrun_a_gap_above_a_high_floor() {
        let (chain, _d) = make_chain("gap-high-floor");
        mark_done(&chain, &[72768, 72769, 72770, 72790, 72791]); // hole at 72771
        assert_eq!(highest_contiguous_rewarded(&chain), 72770,
            "must resume below the hole and retry it, not jump to the tip");
    }

    /// Restart recovery must survive a real reopen of the DB, not just an in-memory read —
    /// this is the whole point of deriving from persisted state.
    #[test]
    fn survives_store_reopen() {
        let dir = tempfile::Builder::new().prefix("hone_test_reopen_").tempdir().unwrap();
        {
            let store = crate::store::Store::open(dir.path()).unwrap();
            let chain = Chain::new(store, "n1".into(), "hone-test".into());
            mark_done(&chain, &[1, 2, 3]);
            assert_eq!(highest_contiguous_rewarded(&chain), 3);
        }
        // Reopen — simulates the process restart that caused the residual.
        let store = crate::store::Store::open(dir.path()).unwrap();
        let chain = Chain::new(store, "n1".into(), "hone-test".into());
        assert_eq!(highest_contiguous_rewarded(&chain), 3, "restart must resume, not reset to 0");
    }

    fn mark_epoch(chain: &Chain, epoch: u64, sealed: bool) {
        let sealed_by: Vec<&str> = if sealed { vec!["node-a"] } else { vec![] };
        chain.store.set_epoch_meta(epoch, &serde_json::json!({
            "finalized": true,
            "sealed_by": sealed_by,
        })).unwrap();
    }





}

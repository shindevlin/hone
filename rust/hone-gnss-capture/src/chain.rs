//! Hone chain recording for the GNSS base station.
//!
//! Every RTCM3 frame is hashed into a running batch. Once per `commit_secs`
//! (default 30 s = one epoch) the batch is committed as ONE signed
//! `SensorDataCommit` (batch_hash = SHA-256 over the per-frame SHA-256s,
//! reading_count = frames in the batch).
//!
//! Signing (hone-node `check_sensor_signature`): sensor commits are never
//! accepted unsigned. The commit is signed by this reader's own DEVICE key,
//! which the owner enrolls once with `hone-gnss-capture enroll` (a
//! `SensorKeyRegister` signed by the owner's posting key). The owner's posting
//! key never lives in this service.
//!
//! The signed message is hone-node's `canonical_signing_message` for the entry:
//! compact JSON with sorted keys (serde_json's default map), epoch excluded.

use crate::config::Config;
use anyhow::{Context, Result};
use ed25519_dalek::{Signer, SigningKey};
use reqwest::Client;
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tracing::{info, warn};

pub fn sensor_id_for(config: &Config) -> String {
    format!("{}/gnss-base", config.miner)
}

/// Where the reader's device key lives (hex ed25519 seed, mode 0600).
pub fn device_key_path(config: &Config) -> PathBuf {
    PathBuf::from(&config.key_file)
}

/// Load the device key, creating it on first use.
pub fn load_or_create_device_key(path: &Path) -> Result<SigningKey> {
    if let Ok(s) = std::fs::read_to_string(path) {
        let bytes = hex::decode(s.trim()).context("device key file is not hex")?;
        let seed: [u8; 32] = bytes.try_into()
            .map_err(|_| anyhow::anyhow!("device key must be a 32-byte hex seed"))?;
        return Ok(SigningKey::from_bytes(&seed));
    }
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).with_context(|| format!("creating {:?}", dir))?;
    }
    let key = SigningKey::generate(&mut rand::rngs::OsRng);
    std::fs::write(path, hex::encode(key.to_bytes()))
        .with_context(|| format!("writing {:?}", path))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    info!("created device key {:?}", path);
    Ok(key)
}

pub fn pubkey_hex(key: &SigningKey) -> String {
    hex::encode(key.verifying_key().to_bytes())
}

/// Sign hone-node's canonical message (`serde_json::to_string` of `msg`).
pub fn sign_canonical(key: &SigningKey, msg: &serde_json::Value) -> String {
    let text = serde_json::to_string(msg).expect("json");
    hex::encode(key.sign(text.as_bytes()).to_bytes())
}

pub struct ChainRecorder {
    client:        Client,
    config:        Config,
    sensor_id:     String,
    key:           Option<SigningKey>,
    batch:         Sha256,
    batch_frames:  u64,
    batch_started: Instant,
    last_warn:     Option<Instant>,
    committed:     u64,
}

impl ChainRecorder {
    pub fn new(config: Config) -> Self {
        let sensor_id = sensor_id_for(&config);
        let key = match load_or_create_device_key(&device_key_path(&config)) {
            Ok(k) => {
                info!("sensor {} device pubkey {}", sensor_id, pubkey_hex(&k));
                Some(k)
            }
            Err(e) => { warn!("device key unavailable ({e}) — chain commits disabled"); None }
        };
        Self {
            client: Client::builder()
                .timeout(Duration::from_secs(8))
                .build()
                .expect("reqwest client"),
            config,
            sensor_id,
            key,
            batch: Sha256::new(),
            batch_frames: 0,
            batch_started: Instant::now(),
            last_warn: None,
            committed: 0,
        }
    }

    /// Add one RTCM3 frame (raw bytes incl. framing) to the current batch and
    /// commit the batch when its window has elapsed.
    pub async fn add_frame(&mut self, raw: &[u8]) {
        self.batch.update(Sha256::digest(raw));
        self.batch_frames += 1;
        if self.batch_started.elapsed() >= Duration::from_secs(self.config.commit_secs) {
            self.flush().await;
        }
    }

    /// Commit whatever is in the batch now (also called on disconnect).
    pub async fn flush(&mut self) {
        if self.batch_frames == 0 { return; }
        let frames = self.batch_frames;
        let batch_hash = hex::encode(std::mem::replace(&mut self.batch, Sha256::new()).finalize());
        self.batch_frames = 0;
        self.batch_started = Instant::now();

        let Some(key) = self.key.as_ref() else { return; };
        let owner = self.config.miner.clone();
        let sensor_type = self.config.sensor_type.clone();
        let msg = serde_json::json!({
            "chain_id": self.config.chain_id,
            "type": "SENSOR_DATA_COMMIT",
            "sensor_id": self.sensor_id,
            "owner": owner,
            "batch_hash": batch_hash,
            "reading_count": frames,
            "sensor_type": sensor_type,
            "signed_by": owner,
        });
        let signature = sign_canonical(key, &msg);
        let body = serde_json::json!({
            "sensor_id": self.sensor_id,
            "owner": owner,
            "batch_hash": batch_hash,
            "reading_count": frames,
            "sensor_type": sensor_type,
            "signature": signature,
        });
        let url = format!("http://127.0.0.1:{}/api/sensor/commit", self.config.api_port);
        match self.client.post(&url).json(&body).send().await {
            Ok(r) if r.status().is_success() => {
                self.committed += 1;
                info!(frames, batch = &batch_hash[..16], total_commits = self.committed,
                    "GNSS batch committed to chain");
            }
            Ok(r) => {
                let status = r.status();
                let text = r.text().await.unwrap_or_default();
                // One warning per 10 minutes, not one per batch.
                let due = self.last_warn.map(|t| t.elapsed() >= Duration::from_secs(600)).unwrap_or(true);
                if due {
                    self.last_warn = Some(Instant::now());
                    warn!(%status, %text, frames,
                        "chain commit rejected — if this is a signature error, enroll the device key: \
                         `sudo hone-gnss-capture enroll --owner-key-file <file with {}'s posting key>`",
                        owner);
                }
            }
            Err(e) => warn!("chain commit: {e}"),
        }
    }
}

/// `hone-gnss-capture enroll --owner-key-file PATH`
///
/// Registers the sensor (if needed) and enrolls this reader's device key, both
/// signed ONCE with the owner's posting key read from PATH. PATH may hold the
/// raw 64-hex key, or an env file with a `HONE_POSTING_KEY=` line. The key is
/// only used in memory for these two signatures and is never written anywhere.
pub async fn enroll(config: &Config, owner_key_file: &str) -> Result<()> {
    let raw = std::fs::read_to_string(owner_key_file)
        .with_context(|| format!("reading {owner_key_file}"))?;
    let hex_key = raw.lines()
        .map(str::trim)
        .find_map(|l| l.strip_prefix("HONE_POSTING_KEY=").map(|v| v.trim_matches('"').to_owned()))
        .unwrap_or_else(|| raw.trim().to_owned());
    let seed: [u8; 32] = hex::decode(hex_key.trim())
        .context("owner posting key is not hex")?
        .try_into()
        .map_err(|_| anyhow::anyhow!("owner posting key must be 32 bytes (64 hex chars)"))?;
    let owner_key = SigningKey::from_bytes(&seed);
    let owner = config.miner.clone();
    let sensor_id = sensor_id_for(config);
    let device = load_or_create_device_key(&device_key_path(config))?;
    let device_pk = pubkey_hex(&device);
    let api = format!("http://127.0.0.1:{}", config.api_port);
    let client = Client::new();

    println!("owner:            {owner}");
    println!("owner posting pk: {}", pubkey_hex(&owner_key));
    println!("sensor:           {sensor_id}");
    println!("device pubkey:    {device_pk}");

    // 1. Register the sensor unless it already exists.
    let listed: serde_json::Value = client.get(format!("{api}/api/sensors")).send().await?.json().await?;
    let exists = listed["sensors"].as_array().map(|a| a.iter().any(|s| s["sensor_id"] == sensor_id)).unwrap_or(false);
    if exists {
        println!("sensor already registered");
    } else {
        let msg = serde_json::json!({
            "chain_id": config.chain_id, "type": "SENSOR_REGISTER",
            "sensor_id": sensor_id, "owner": owner, "sensor_type": config.sensor_type,
            "location": serde_json::Value::Null, "signed_by": owner,
        });
        let body = serde_json::json!({
            "sensor_id": sensor_id, "owner": owner, "sensor_type": config.sensor_type,
            "location": serde_json::Value::Null,
            "metadata": {"protocol": "rtcm3", "hardware": "hyfix-mobilecm"},
            "signature": sign_canonical(&owner_key, &msg),
        });
        let r: serde_json::Value = client.post(format!("{api}/api/sensor/register")).json(&body).send().await?.json().await?;
        println!("register: {r}");
        anyhow::ensure!(r["accepted"].as_bool() == Some(true), "sensor registration was not accepted");
    }

    // 2. Enroll the device key.
    let msg = serde_json::json!({
        "chain_id": config.chain_id, "type": "SENSOR_KEY_REGISTER",
        "sensor_id": sensor_id, "owner": owner, "device_pubkey": device_pk, "signed_by": owner,
    });
    let body = serde_json::json!({
        "sensor_id": sensor_id, "owner": owner, "device_pubkey": device_pk,
        "signature": sign_canonical(&owner_key, &msg),
    });
    let r: serde_json::Value = client.post(format!("{api}/api/sensor/key-register")).json(&body).send().await?.json().await?;
    println!("key-register: {r}");
    anyhow::ensure!(r["accepted"].as_bool() == Some(true), "device key enrollment was not accepted");
    println!("done — restart the reader: sudo systemctl restart gnss-capture");
    Ok(())
}

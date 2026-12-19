//! Inference job worker daemon.
//!
//! Scans the chain for Posted jobs, bids as a worker, executes the job via
//! inference_engine (embedded candle or external INFERENCE_URL), and submits
//! InferenceJobComplete with the result hash.
//!
//! This is the correct inference participation mechanism. miner.rs (direct
//! Mine entries) is the old self-directed approach and does not interact with
//! the marketplace.
//!
//! Env vars:
//!   HONE_WORKER          — "true" to activate this daemon
//!   INFERENCE_URL        — external inference server (default: embedded candle)
//!   HONE_MODEL           — default model hint; job specifies model to use
//!   HONE_WORKER_FEE_BPS  — fraction of max_fee to bid (default 9000 = 90%)

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use sha2::{Digest, Sha256};
use tracing::{info, warn};
use hone_types::LedgerEntry;

use crate::chain::Chain;
use crate::inference::{self, JobStatus};
use crate::inference_engine::{self, ChatRequest, Message};
use crate::net::NetCmd;
use crate::udp_gossip::UdpGossipHandle;

pub async fn run_worker(
    chain: Arc<Chain>,
    account: String,
    cmd_tx: tokio::sync::mpsc::Sender<NetCmd>,
    udp: UdpGossipHandle,
) {
    info!("worker daemon started: account={}", account);

    // Track jobs we've already completed to avoid re-submitting.
    let mut completed: HashSet<String> = HashSet::new();

    loop {
        let epoch = chain.current_epoch();

        bid_on_posted_jobs(&chain, &account, epoch, &cmd_tx, &udp).await;
        execute_awarded_jobs(&chain, &account, epoch, &cmd_tx, &mut completed).await;

        tokio::time::sleep(Duration::from_secs(10)).await;
    }
}

async fn bid_on_posted_jobs(
    chain: &Chain,
    account: &str,
    epoch: u64,
    cmd_tx: &tokio::sync::mpsc::Sender<NetCmd>,
    udp: &UdpGossipHandle,
) {
    let fee_bps: u64 = std::env::var("HONE_WORKER_FEE_BPS")
        .ok().and_then(|s| s.parse().ok()).unwrap_or(9000);

    let posted_jobs: Vec<inference::JobState> = chain.store
        .state_scan_prefix("infer_job:")
        .into_iter()
        .filter_map(|(_, v)| serde_json::from_slice(&v).ok())
        .filter(|j: &inference::JobState| {
            j.status == JobStatus::Posted
                && epoch < j.posted_epoch + j.bid_window_epochs
        })
        .collect();

    // Bids are numbered like any account entry. A timestamp here was refused at every seal, so
    // no automatic bid ever counted. Several bids in one round take consecutive numbers.
    let mut nonce = match crate::tx::next_nonce(chain, account) {
        Ok(n) => n,
        Err(e) => return warn!("worker: cannot read account nonce: {}", e),
    };

    for job in posted_jobs {
        // Skip if already bid on this job.
        let bid_key = format!("infer_bid:{}:{}", job.job_id, account);
        if chain.store.state_get(&bid_key).is_some() {
            continue;
        }

        // Check reputation gating.
        let rep = inference::get_reputation(chain, account);
        if rep.score < job.min_reputation {
            continue;
        }

        let bid_fee = job.max_fee.saturating_mul(fee_bps) / 10_000;

        let entry = LedgerEntry::InferenceJobBid {
            job_id:     job.job_id.clone(),
            bidder:     account.to_owned(),
            fee:        bid_fee,
            role:       "worker".to_owned(),
            epoch,
            nonce,
            signed_by:  account.to_owned(),
        };

        match crate::local_submit::submit_own(chain, cmd_tx, &entry).await {
            Ok(_) => {
                nonce += 1;
                udp.send_if_light(entry);
                info!("worker: bid on job {} fee={} model={}", job.job_id, bid_fee, job.model);
            }
            Err(e) => warn!("worker: bid failed for job {}: {}", job.job_id, e),
        }
    }
}

async fn execute_awarded_jobs(
    chain: &Chain,
    account: &str,
    epoch: u64,
    cmd_tx: &tokio::sync::mpsc::Sender<NetCmd>,
    completed: &mut HashSet<String>,
) {
    let awarded_jobs: Vec<inference::JobState> = chain.store
        .state_scan_prefix("infer_job:")
        .into_iter()
        .filter_map(|(_, v)| serde_json::from_slice(&v).ok())
        .filter(|j: &inference::JobState| {
            j.status == JobStatus::Awarded
                && j.winner.as_deref() == Some(account)
        })
        .collect();

    for job in awarded_jobs {
        if completed.contains(&job.job_id) {
            continue;
        }

        // The prompt is kept by the node the job was posted on. Try again next round if no peer has it yet.
        let Some(input_text) = inference::job_text(chain, &job, inference::JobText::Input).await else {
            warn!("worker: no input text for job {} yet", job.job_id);
            continue;
        };

        info!("worker: executing job {} model={}", job.job_id, job.model);

        let (result_hash, output_text, latency_ms) =
            run_inference(&job.model, &input_text).await;

        if result_hash.is_empty() {
            warn!("worker: inference returned empty result for job {}", job.job_id);
            continue;
        }

        // Store output for verifiers before submitting the completion entry.
        let _ = chain.store.state_set(
            &format!("infer_output:{}", job.job_id),
            output_text.as_bytes(),
        );

        let entry = LedgerEntry::InferenceJobComplete {
            job_id:      job.job_id.clone(),
            worker:      account.to_owned(),
            result_hash: result_hash.clone(),
            latency_ms,
            epoch,
            signed_by:   account.to_owned(),
        };

        match crate::local_submit::submit_own(chain, cmd_tx, &entry).await {
            Ok(_) => {
                completed.insert(job.job_id.clone());
                info!("worker: job {} complete — {}ms result={}", job.job_id, latency_ms, &result_hash[..8]);
            }
            Err(e) => warn!("worker: complete failed for job {}: {}", job.job_id, e),
        }
    }
}

async fn run_inference(model: &str, prompt: &str) -> (String, String, u64) {
    if !inference_engine::available() {
        warn!("worker: inference not available on this node");
        return (String::new(), String::new(), 0);
    }

    let start = std::time::Instant::now();
    let req = ChatRequest {
        model: model.to_owned(),
        messages: vec![Message { role: "user".to_owned(), content: prompt.to_owned() }],
        max_tokens: 512,
    };

    let latency_ms = match inference_engine::chat(req).await {
        // No answer is a failure, not a result: a thinking model can spend every token before answering.
        Ok(resp) if resp.content.trim().is_empty() => {
            warn!("worker: model returned an empty answer");
            start.elapsed().as_millis() as u64
        }
        Ok(resp) => {
            let latency_ms = start.elapsed().as_millis() as u64;
            let hash = hex::encode(Sha256::digest(resp.content.as_bytes()));
            return (hash, resp.content, latency_ms);
        }
        Err(e) => {
            let latency_ms = start.elapsed().as_millis() as u64;
            warn!("worker: inference failed ({}ms): {}", latency_ms, e);
            latency_ms
        }
    };

    (String::new(), String::new(), latency_ms)
}

#[allow(dead_code)]
async fn broadcast(entry: &LedgerEntry, cmd_tx: &tokio::sync::mpsc::Sender<NetCmd>) {
    let envelope = serde_json::json!({ "entry": entry });
    if let Ok(data) = serde_json::to_vec(&envelope) {
        let _ = cmd_tx.send(NetCmd::Broadcast {
            topic: "hone/entries",
            data,
        }).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::SigningKey;

    /// A worker's own bid must pass the check every node runs at the seal.
    #[tokio::test]
    async fn own_bid_is_accepted_at_the_seal() {
        use std::sync::atomic::Ordering::Relaxed;
        let _g = crate::state_healer::TEST_GLOBALS.lock();
        let dir = tempfile::tempdir().unwrap();
        let chain = Arc::new(Chain::new(crate::store::Store::open(dir.path()).unwrap(), "n".into(), "hone-test".into()));
        let sk = SigningKey::from_bytes(&[7u8; 32]); // the key every signing test installs: the signer is set once
        crate::local_submit::set_signer(&sk);
        let keys = [("posting".to_string(), hex::encode(sk.verifying_key().to_bytes()))];
        for a in ["ns", "shin"] {
            chain.apply_entry(&LedgerEntry::AccountCreate {
                account: a.into(), keys: keys.iter().cloned().collect(), chain_proofs: vec![], epoch: 0,
                funded_by: None, machine_fingerprint: None,
            }).unwrap();
        }
        chain.store.credit("ns", hone_types::NATIVE_TOKEN, 1_000).unwrap();
        for id in ["j1", "j2"] {
            chain.apply_entry(&LedgerEntry::InferenceJobPost {
                job_id: id.into(), requester: "ns".into(), model: "auto".into(), mode: "solo".into(),
                input_hash: "h".into(), max_fee: 100, min_reputation: 0, bid_window_epochs: 4, deadline_epoch: 40,
                epoch: 0, nonce: 1, signed_by: "ns".into(), persist_on_fs: None, fs_fee: None,
                min_verifiers: None, node_fingerprint: None,
            }).unwrap();
        }
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        let (_gossip, udp) = crate::udp_gossip::UdpGossip::new(chain.clone(), tx.clone(), "hone-test".into());
        crate::local_submit::PEER_COUNT.store(1, Relaxed);
        bid_on_posted_jobs(&chain, "shin", 0, &tx, &udp).await;
        crate::local_submit::PEER_COUNT.store(0, Relaxed);
        for _ in 0..2 {
            let NetCmd::Broadcast { data, .. } = rx.try_recv().unwrap() else { panic!("not a broadcast") };
            let v: serde_json::Value = serde_json::from_slice(&data).unwrap();
            let entry: LedgerEntry = serde_json::from_value(v["entry"].clone()).unwrap();
            crate::tx::validate_and_apply(&chain, &entry, v["sig"].as_str()).unwrap();
        }
        for id in ["j1", "j2"] {
            assert!(chain.store.state_get(&format!("infer_bid:{id}:shin")).is_some(), "{id}");
        }
    }
}

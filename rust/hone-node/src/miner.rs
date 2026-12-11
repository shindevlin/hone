//! Inference mining loop — submits a Mine entry every epoch by running a local LLM.
//!
//! work_value = number of tokens generated during the epoch.
//! output_hash = SHA-256 hex of the inference output text (binding commitment, not a reproducibility proof).
//!
//! Miners no longer produce blocks or self-award MineReward. Clock nodes
//! emit MineReward entries pro-rata after epoch seal quorum is reached.
//!
//! Job linkage (T2-1): each epoch the miner first checks for an awarded inference
//! job. If one is found, it runs inference on the job prompt, submits
//! InferenceJobComplete, then submits Mine { job_id } for full reward. Without a
//! real job the Mine is unlinked and earns only the grace-period rate (20%).
#![allow(dead_code)]

#![allow(dead_code)]
use std::sync::Arc;
use std::time::Duration;
use sha2::{Sha256, Digest};
use tracing::{info, warn};
use hone_types::{LedgerEntry, EPOCH_MS};

use crate::chain::Chain;
use crate::net::NetCmd;
use crate::utils::now_ms;

pub async fn run_miner(
    chain:   Arc<Chain>,
    account: String,
    genesis_ts: u64,
    cmd_tx:  tokio::sync::mpsc::Sender<NetCmd>,
    software_hash: String,
) {
    info!("miner started: account={}", account);

    let now = now_ms();
    if genesis_ts > now {
        let wait = genesis_ts - now;
        info!("miner waiting {}s for genesis", wait / 1000);
        tokio::time::sleep(Duration::from_millis(wait)).await;
    }

    // Start from the current time-based epoch so Mine entries land where the
    // clock seals, not sequentially from 0 after a state wipe.
    let elapsed = now_ms().saturating_sub(genesis_ts);
    let time_epoch = elapsed / EPOCH_MS;
    let mut last_produced: u64 = time_epoch.saturating_sub(1);

    loop {
        let next_epoch = last_produced + 1;
        tokio::time::sleep(wait_for_next_epoch(next_epoch, genesis_ts)).await;

        // Anti-cheat: the trusted node binary runs inference ITSELF via the
        // embedded candle engine (or the one sanctioned external INFERENCE_URL
        // opt-out) — never a separate Ollama daemon, which is a cheating surface.
        let model_id = match detect_model().await {
            Some(m) => m,
            None => {
                warn!("miner: no inference model available (set HONE_MODEL to a GGUF in the store) — skipping epoch {}", next_epoch);
                last_produced = next_epoch;
                continue;
            }
        };
        let hw_tier_val = std::env::var("HONE_HW_TIER")
            .ok().and_then(|v| v.parse::<u8>().ok())
            .unwrap_or(1);
        // No external daemon to query for a content digest; bind the Mine record
        // to the selected model id instead. Left None when unset.
        let model_hash = fetch_model_digest(&model_id).await;
        let start_ms = now_ms();

        // Check for an awarded inference job. Jobs in the "awarded" state are ready
        // for the miner to work on; "completed" means we already submitted a result.
        let pending_job = find_awarded_job(&chain, &account);

        let (input_tokens, output_tokens, output_hash, linked_job_id) =
            if let Some(ref jid) = pending_job {
                // Run inference for the real job. The prompt is derived from job_id + input_hash
                // so it's deterministic (actual off-chain data is fetched in future work, D1).
                let prompt = job_prompt(&chain, jid);
                let (inp, out, hash) = run_inference_prompt(next_epoch, &account, &prompt).await;
                info!("miner: running awarded job '{}' (epoch {})", jid, next_epoch);
                (inp, out, hash, Some(jid.clone()))
            } else {
                // No real job — run benchmark inference. Earns grace-period rate only.
                let (inp, out, hash) = run_inference(next_epoch, &account).await;
                (inp, out, hash, None)
            };

        let latency_ms = now_ms().saturating_sub(start_ms);

        // Slow models (e.g. 26B params) may take longer than one epoch (30 s).
        // Use whichever epoch is current AT SUBMISSION TIME so the mine record
        // lands in the right reward scan bucket — not the epoch we started targeting.
        let elapsed_at_submit = now_ms().saturating_sub(genesis_ts);
        let submit_epoch = (elapsed_at_submit / EPOCH_MS).max(next_epoch);

        // If we have a linked job, submit InferenceJobComplete before Mine.
        if let Some(ref jid) = linked_job_id {
            let complete = LedgerEntry::InferenceJobComplete {
                job_id:      jid.clone(),
                worker:      account.clone(),
                result_hash: output_hash.clone(),
                latency_ms,
                epoch:       submit_epoch,
                signed_by:   account.clone(),
            };
            // Signed and queued for seal on every node; a local apply put the completion
            // (and the job payment it unlocks) on this node only.
            if let Err(e) = crate::local_submit::submit_own(&chain, &cmd_tx, &complete).await {
                warn!("miner: InferenceJobComplete not submitted for job '{}': {}", jid, e);
            } else {
                info!("miner: submitted InferenceJobComplete for job '{}' (epoch {})", jid, submit_epoch);
            }
        }

        // Build and submit Mine entry.
        let entry = LedgerEntry::Mine {
            miner:         account.clone(),
            epoch:         submit_epoch,
            model:         model_id,
            input_tokens,
            output_tokens,
            tool_calls:    0,
            hw_tier:       hw_tier_val,
            output_hash:   output_hash.clone(),
            job_id:        linked_job_id,
            node_version:  Some(env!("CARGO_PKG_VERSION").to_owned()),
            software_hash: if software_hash.is_empty() { None } else { Some(software_hash.clone()) },
            model_hash,
        };
        // Signed and queued for seal: a local apply wrote this node's `mine:` row here only,
        // so the reward driver on this node alone paid it (balance fork).
        if let Err(e) = crate::local_submit::submit_own(&chain, &cmd_tx, &entry).await {
            warn!("miner: Mine not submitted (epoch {}): {}", submit_epoch, e);
        }

        {
            let mut cur = chain.current_epoch.write();
            if submit_epoch > *cur { *cur = submit_epoch; }
        }
        last_produced = submit_epoch;

        info!("miner: submitted Mine entry epoch {} out={} in={} tokens", submit_epoch, output_tokens, input_tokens);

        tokio::time::sleep(Duration::from_millis(100)).await;
    }
}

// ── Job discovery ─────────────────────────────────────────────────────────────

/// Return the first job_id this miner has been awarded but not yet completed.
fn find_awarded_job(chain: &Chain, miner: &str) -> Option<String> {
    let prefix = format!("mine_queue:{}:", miner);
    chain.store.state_scan_prefix(&prefix)
        .into_iter()
        .find_map(|(k, v)| {
            if v.as_slice() == b"awarded" {
                k.strip_prefix(&prefix).map(|jid| jid.to_owned())
            } else {
                None
            }
        })
}

/// Build a deterministic prompt for a job. Falls back to job_id hash until
/// off-chain input fetch (D1/hone-fs) is implemented.
fn job_prompt(chain: &Chain, job_id: &str) -> String {
    let input_hash = crate::inference::get_job(chain, job_id)
        .and_then(|j| j.result_hash.or(Some(j.input_hash)))
        .unwrap_or_else(|| job_id.to_owned());
    format!("hone inference job {} input {}", job_id, input_hash)
}

// ── Inference proof-of-work ───────────────────────────────────────────────────

async fn run_inference(epoch: u64, miner: &str) -> (u64, u64, String) {
    let prompt = format!("hone epoch {} miner {}", epoch, miner);
    run_inference_prompt(epoch, miner, &prompt).await
}

/// The model this node serves inference with, as it will claim it in Mine entries.
/// HONE is model-agnostic: the operator selects a GGUF via HONE_MODEL (the embedded
/// candle engine loads it), or points at an external server via INFERENCE_URL. With an
/// external server, the claim is checked against what the server reports serving
/// (GET /v1/models), so a node never claims a model it is not running.
pub async fn detect_model() -> Option<String> {
    let claimed = std::env::var("HONE_MODEL").ok()
        .map(|m| m.trim().to_owned()).filter(|m| !m.is_empty());
    if crate::inference_engine::backend_name() != "http" { return claimed; }
    resolve_served_model(claimed, crate::inference_engine::served_models().await)
}

/// Models the external server must be seen serving before the node claims them, even
/// when it does not answer /v1/models (others keep the old trust-the-operator rule).
fn must_verify(model: &str) -> bool {
    model.to_ascii_lowercase().contains("qwen4")
}

fn resolve_served_model(claimed: Option<String>, served: Option<Vec<String>>) -> Option<String> {
    match (claimed, served) {
        (Some(c), Some(s)) => {
            if s.iter().any(|m| crate::inference_engine::serves(m, &c)) { return Some(c); }
            warn!("miner: HONE_MODEL={} but INFERENCE_URL serves {:?}; not claiming work", c, s);
            None
        }
        (Some(c), None) if must_verify(&c) => {
            warn!("miner: HONE_MODEL={} needs INFERENCE_URL to report it at /v1/models; not claiming work", c);
            None
        }
        (Some(c), None) => Some(c),
        // No HONE_MODEL: report the model the server says it serves.
        (None, Some(s)) => Some(s.into_iter().next().unwrap_or_else(|| "external".to_owned())),
        (None, None) => Some("external".to_owned()),
    }
}

/// A content digest for the selected model. There is no external daemon to query
/// for a SHA-256 (that was the Ollama /api/show path); the model id itself is the
/// binding identifier now. Returns None (no separate digest).
pub async fn fetch_model_digest(_model: &str) -> Option<String> {
    None
}

async fn run_inference_prompt(epoch: u64, miner: &str, prompt: &str) -> (u64, u64, String) {
    use crate::inference_engine::{self, ChatRequest, Message};

    if !inference_engine::available() {
        warn!("miner: no inference backend available — skipping epoch {} inference", epoch);
        return (0, 0, String::new());
    }

    let model = detect_model().await.unwrap_or_default();
    // Greedy/deterministic per-epoch inference: the embedded engine is already
    // greedy (argmax), and we cap at 64 tokens to match the old num_predict.
    let req = ChatRequest {
        model: model.clone(),
        messages: vec![Message { role: "user".to_owned(), content: prompt.to_owned() }],
        max_tokens: 64,
    };

    match inference_engine::chat(req).await {
        Ok(resp) => {
            let text = resp.content;
            // The engine does not report token counts; approximate from
            // whitespace (same convention as the OpenAI-compatible API path).
            let output_toks = text.split_whitespace().count() as u64;
            let input_toks  = prompt.split_whitespace().count() as u64;
            let proof = hex::encode(Sha256::digest(text.as_bytes()));
            info!("inference: epoch {} miner {} — in={} out={} tokens (model={})", epoch, miner, input_toks, output_toks, model);
            (input_toks, output_toks, proof)
        }
        Err(e) => {
            warn!("inference: embedded engine failed for epoch {}: {}", epoch, e);
            (0, 0, String::new())
        }
    }
}

fn model_and_hw() -> (String, u8) {
    let model = std::env::var("HONE_MODEL")
        .unwrap_or_else(|_| "qwen2.5:0.5b".to_owned());
    let hw_tier = std::env::var("HONE_HW_TIER")
        .ok().and_then(|v| v.parse::<u8>().ok())
        .unwrap_or(1); // default: cpu-only desktop
    (model, hw_tier)
}

fn wait_for_next_epoch(next_epoch: u64, genesis_ts: u64) -> Duration {
    let epoch_start_ms = genesis_ts + next_epoch * EPOCH_MS;
    let now = now_ms();
    if epoch_start_ms > now {
        Duration::from_millis(epoch_start_ms - now)
    } else {
        Duration::ZERO
    }
}

#[allow(dead_code)]
async fn broadcast(cmd_tx: &tokio::sync::mpsc::Sender<NetCmd>, entry: &LedgerEntry) {
    let envelope = serde_json::json!({"entry": entry});
    if let Ok(data) = serde_json::to_vec(&envelope) {
        let _ = cmd_tx.send(NetCmd::Broadcast {
            topic: "hone/entries",
            data,
        }).await;
    }
}

#[cfg(test)]
mod served_model_tests {
    use super::resolve_served_model;
    fn v(x: &[&str]) -> Option<Vec<String>> { Some(x.iter().map(|s| s.to_string()).collect()) }
    fn c(x: &str) -> Option<String> { Some(x.to_owned()) }

    #[test]
    fn qwen4_is_claimed_only_when_served() {
        let gguf = "Qwen4-35B-A3B-UD-IQ4_XS-00001-of-00002.gguf";
        assert_eq!(resolve_served_model(c("qwen4-35b-a3b"), v(&[gguf])), c("qwen4-35b-a3b"));
        assert_eq!(resolve_served_model(c("qwen4-35b-a3b"), v(&["qwen3:30b-a3b"])), None);
        assert_eq!(resolve_served_model(c("qwen4-35b-a3b"), v(&[])), None);
        assert_eq!(resolve_served_model(c("qwen4-35b-a3b"), None), None);
    }

    #[test]
    fn other_models_and_unset_model() {
        assert_eq!(resolve_served_model(c("qwen3:8b"), v(&["qwen3:8b"])), c("qwen3:8b"));
        assert_eq!(resolve_served_model(c("qwen3:8b"), v(&["llama3:8b"])), None);
        assert_eq!(resolve_served_model(c("qwen3:8b"), None), c("qwen3:8b"));
        assert_eq!(resolve_served_model(None, v(&["qwen4-35b-a3b"])), c("qwen4-35b-a3b"));
        assert_eq!(resolve_served_model(None, None), c("external"));
    }
}

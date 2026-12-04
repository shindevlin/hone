use axum::{extract::State, http::StatusCode, Json};
use ed25519_dalek::{Signature, VerifyingKey};
use jsonwebtoken::{encode, EncodingKey, Header};
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::{SystemTime, UNIX_EPOCH};

use crate::{app::AppState, auth::Claims};

/// How long a sign-in nonce stays valid.
const NONCE_TTL_SECS: u64 = 300;

type ApiErr = (StatusCode, Json<Value>);

fn err(code: StatusCode, msg: &str) -> ApiErr {
    (code, Json(json!({ "error": msg })))
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()
}

fn clean_username(raw: &str) -> Result<String, ApiErr> {
    let u = raw.trim().to_lowercase();
    if u.is_empty() {
        return Err(err(StatusCode::BAD_REQUEST, "username required"));
    }
    if u.len() > 64 || !u.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-') {
        return Err(err(StatusCode::BAD_REQUEST, "username may only contain letters, numbers, _ and -"));
    }
    Ok(u)
}

/// The exact text the browser signs. Built by the client too, never taken from the
/// server, so the login can never be used to get a signature over a ledger entry.
pub fn login_message(username: &str, nonce: &str) -> String {
    format!("hone-market-login:{username}:{nonce}")
}

/// Verify an Ed25519 signature (hex) over the login message with a public key (hex).
pub fn verify_login(pubkey_hex: &str, username: &str, nonce: &str, sig_hex: &str) -> bool {
    let Ok(pk) = hex::decode(pubkey_hex) else { return false };
    let Ok(pk): Result<[u8; 32], _> = pk.try_into() else { return false };
    let Ok(vk) = VerifyingKey::from_bytes(&pk) else { return false };
    let Ok(sig) = hex::decode(sig_hex) else { return false };
    let Ok(sig): Result<[u8; 64], _> = sig.try_into() else { return false };
    vk.verify_strict(login_message(username, nonce).as_bytes(), &Signature::from_bytes(&sig)).is_ok()
}

#[derive(Deserialize)]
pub struct ChallengeRequest {
    pub username: String,
}

/// POST /api/commerce/auth/challenge — a one-time nonce for `username`, valid 5 minutes.
pub async fn challenge(
    State(app): State<AppState>,
    Json(body): Json<ChallengeRequest>,
) -> Result<Json<Value>, ApiErr> {
    let username = clean_username(&body.username)?;
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let t = now();
    {
        let mut nonces = app.login_nonces.lock();
        nonces.retain(|_, (_, exp)| *exp > t);
        if nonces.len() > 10_000 {
            return Err(err(StatusCode::TOO_MANY_REQUESTS, "too many pending sign-ins, try again shortly"));
        }
        nonces.insert(nonce.clone(), (username.clone(), t + NONCE_TTL_SECS));
    }
    Ok(Json(json!({
        "nonce": nonce,
        "message": login_message(&username, &nonce),
        "expires_in": NONCE_TTL_SECS,
    })))
}

#[derive(Deserialize)]
pub struct LoginRequest {
    pub username:  String,
    pub nonce:     String,
    pub signature: String,
}

/// POST /api/commerce/auth/login
/// Exchange a signature over a challenge nonce for a 24 h JWT. The signature must verify
/// against the account's posting key as registered on the Hone node; no key is ever sent.
pub async fn login(
    State(app): State<AppState>,
    Json(body): Json<LoginRequest>,
) -> Result<Json<Value>, ApiErr> {
    let username = clean_username(&body.username)?;
    let nonce = body.nonce.trim().to_lowercase();

    // Single use: the nonce is gone whether or not the signature checks out.
    let entry = app.login_nonces.lock().remove(&nonce);
    match entry {
        Some((u, exp)) if u == username && exp > now() => {}
        _ => return Err(err(StatusCode::UNAUTHORIZED, "sign-in challenge expired or unknown, try again")),
    }

    let pubkey = posting_pubkey(&app.cfg.node_url, &username).await?;
    if !verify_login(&pubkey, &username, &nonce, body.signature.trim()) {
        return Err(err(StatusCode::UNAUTHORIZED, "signature does not match this account's posting key"));
    }

    let claims = Claims { username: username.clone(), exp: now() + 86_400 };
    let token = encode(&Header::default(), &claims, &EncodingKey::from_secret(app.jwt_secret.as_bytes()))
        .map_err(|_| err(StatusCode::INTERNAL_SERVER_ERROR, "token signing failed"))?;

    Ok(Json(json!({
        "ok":         true,
        "token":      token,
        "username":   username,
        "expires_in": 86400,
        "key_type":   "posting",
    })))
}

/// The account's registered posting public key, read from the Hone node.
async fn posting_pubkey(node_url: &str, username: &str) -> Result<String, ApiErr> {
    let url = format!("{node_url}/api/account/{username}");
    let resp = reqwest::get(&url).await
        .map_err(|_| err(StatusCode::BAD_GATEWAY, "cannot reach the Hone node to check the key"))?;
    if resp.status() == reqwest::StatusCode::NOT_FOUND {
        return Err(err(StatusCode::UNAUTHORIZED, "unknown account"));
    }
    let v: Value = resp.json().await
        .map_err(|_| err(StatusCode::BAD_GATEWAY, "bad answer from the Hone node"))?;
    v["keys"]["posting"].as_str()
        .filter(|k| !k.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| err(StatusCode::UNAUTHORIZED, "account has no posting key registered"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    #[test]
    fn signed_challenge_verifies_and_nothing_else_does() {
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        let pk = hex::encode(sk.verifying_key().to_bytes());
        let sig = hex::encode(sk.sign(login_message("alice", "n1").as_bytes()).to_bytes());

        assert!(verify_login(&pk, "alice", "n1", &sig));
        // Another nonce, another user, or another key: refused.
        assert!(!verify_login(&pk, "alice", "n2", &sig));
        assert!(!verify_login(&pk, "mallory", "n1", &sig));
        let other = hex::encode(SigningKey::from_bytes(&[8u8; 32]).verifying_key().to_bytes());
        assert!(!verify_login(&other, "alice", "n1", &sig));
        // The old login accepted any 64-hex string; that is never a valid signature.
        assert!(!verify_login(&pk, "alice", "n1", &"00".repeat(32)));
        assert!(!verify_login(&pk, "alice", "n1", "not-hex"));
    }

    #[test]
    fn usernames_are_checked() {
        assert!(clean_username("  Alice ").is_ok());
        assert!(clean_username("").is_err());
        assert!(clean_username("a/b").is_err());
    }
}

//! Links this computer to the owner's username. hone-node makes the device key and signs the request
//! (rust/hone-node/src/device_link.rs); this only carries it to honemesh.net and shows the one-time code.
//! The owner approves in the phone app. Then the miner is switched on.
use serde::{Deserialize, Serialize};
use std::{process::Command, sync::Mutex, time::{Duration, Instant}};

const API: &str = "https://honemesh.net/chain/api/device/";

/// The last answer, so the page can ask often and the network is only asked for a new code when one ran out.
static ASKED: Mutex<Option<(Answer, Instant)>> = Mutex::new(None);

#[derive(Deserialize, Clone)]
struct Answer {
    approved: bool,
    seat: String,
    #[serde(default)]
    code: String,
    #[serde(default)]
    expires_in: u64,
}

#[derive(Serialize)]
pub struct Link {
    approved: bool,
    code: String,
    /// Start of the device key. The phone shows the same, so the owner sees it is this computer.
    check: String,
    minutes: u64,
}

fn check(seat: &str) -> String {
    let key = seat.split_once('@').map_or("", |(_, k)| k);
    key.as_bytes().chunks(4).take(4).map(String::from_utf8_lossy).collect::<Vec<_>>().join(" ")
}

/// What to tell the owner. `code` words are in app.js.
fn refusal(status: u16, body: &str) -> String {
    let why = serde_json::from_str::<serde_json::Value>(body).ok().and_then(|v| v["error"].as_str().map(str::to_owned));
    match (status, why.as_deref()) {
        (429, _) => "tooMany".into(),
        (_, Some("no such account")) => "noSuchAccount".into(),
        (_, Some("clock")) => "badClock".into(),
        // The public site does not pass this route on (yet).
        (403..=405, _) => "noLink".into(),
        (_, why) => format!("honemesh.net: {status} {}", why.unwrap_or("")),
    }
}

async fn read(r: Result<reqwest::Response, reqwest::Error>) -> Result<String, String> {
    let r = r.map_err(|_| "offline")?;
    let status = r.status();
    let body = r.text().await.map_err(|_| "offline")?;
    if status.is_success() { Ok(body) } else { Err(refusal(status.as_u16(), &body)) }
}

/// The signed request, from hone-node. The key stays in its own file.
fn request(account: &str) -> Result<String, String> {
    let mut cmd = Command::new(crate::miner::bin());
    cmd.args(["device-request", account]).env("HONE_CHAIN_ID", "hone").env("HONE_DATA_DIR", hone_license::default_data_dir());
    let out = crate::quiet(&mut cmd).output().map_err(|e| format!("hone-node: {e}"))?;
    if !out.status.success() {
        return Err(format!("hone-node: {}", String::from_utf8_lossy(&out.stderr).trim()));
    }
    String::from_utf8(out.stdout).map_err(|e| e.to_string())
}

/// Approved for the job it was installed for: the clock, or (once the chain allows it) storage or AI.
fn ready(v: &serde_json::Value, role: crate::miner::Role) -> bool {
    use crate::miner::Role;
    match role {
        Role::Clock => v["approved"].as_bool().unwrap_or(false),
        Role::Storage | Role::Inference => v["roles"].as_array()
            .is_some_and(|r| r.iter().any(|x| x.as_str() == Some(role.chain_role()))),
    }
}

/// Does the chain let a linked computer store data or do AI work yet (LINKED_DEVICE_ROLES_EPOCH)?
/// Any seat name gets the answer; this one is nobody's. No answer means no.
pub async fn roles_open() -> bool {
    let Ok(http) = reqwest::Client::builder().https_only(true).redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(20)).build() else { return false };
    let Ok(body) = read(http.get(format!("{API}approved/-")).send().await).await else { return false };
    serde_json::from_str::<serde_json::Value>(&body).is_ok_and(|v| v["roles_open"].as_bool() == Some(true))
}

/// Where the linking stands. Switches the miner on as soon as the owner has approved.
pub async fn link() -> Result<Link, String> {
    let miner = crate::miner::status();
    let installed = miner.installed.as_ref().ok_or("notInstalled")?;
    let http = reqwest::Client::builder().https_only(true).redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(20)).build().map_err(|e| e.to_string())?;

    let asked = ASKED.lock().unwrap().clone();
    let (mut answer, mut at) = match asked {
        Some((a, at)) => {
            let body = read(http.get(format!("{API}approved/{}", a.seat)).send().await).await?;
            let approved = serde_json::from_str::<serde_json::Value>(&body).is_ok_and(|v| ready(&v, installed.role));
            (Answer { approved, ..a }, at)
        }
        None => (Answer { approved: false, seat: String::new(), code: String::new(), expires_in: 0 }, Instant::now()),
    };
    if !answer.approved && at.elapsed().as_secs() + 5 >= answer.expires_in {
        let body = read(http.post(format!("{API}link")).header("content-type", "application/json").body(request(&installed.account)?).send().await).await?;
        answer = serde_json::from_str(&body).map_err(|e| format!("honemesh.net: {e}"))?;
        at = Instant::now();
    }
    *ASKED.lock().unwrap() = Some((answer.clone(), at));
    if answer.approved && !miner.running {
        crate::miner::switch_on()?;
    }
    Ok(Link { approved: answer.approved, check: check(&answer.seat), code: answer.code,
        minutes: answer.expires_in.saturating_sub(at.elapsed().as_secs()).div_ceil(60) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_jobs_count_only_when_the_node_lists_them() {
        use crate::miner::Role;
        let v = serde_json::json!({ "approved": false, "roles_open": true, "roles": ["storage"] });
        assert!(ready(&v, Role::Storage) && !ready(&v, Role::Inference) && !ready(&v, Role::Clock));
        let ai = serde_json::json!({ "approved": true, "roles": ["miner"] });
        assert!(ready(&ai, Role::Inference) && ready(&ai, Role::Clock));
        assert!(!ready(&serde_json::json!({ "approved": true }), Role::Storage), "an older node says nothing of jobs");
    }

    #[test]
    fn the_check_matches_the_phones() {
        assert_eq!(check(&format!("josh@{}", "0123456789abcdef".repeat(4))), "0123 4567 89ab cdef");
        assert_eq!(check(""), "");
    }

    #[test]
    fn answers_from_the_node_are_read_and_refusals_have_words() {
        let a: Answer = serde_json::from_str(r#"{"approved":false,"seat":"josh@ab","code":"AB23CD45","expires_in":600}"#).unwrap();
        assert_eq!((a.code.as_str(), a.expires_in), ("AB23CD45", 600));
        assert!(serde_json::from_str::<Answer>(r#"{"approved":true,"seat":"josh@ab"}"#).unwrap().approved);
        assert_eq!(refusal(403, "<html>"), "noLink");
        assert_eq!(refusal(404, "<html>"), "noLink");
        assert_eq!(refusal(404, r#"{"error":"no such account"}"#), "noSuchAccount");
        assert_eq!(refusal(400, r#"{"error":"clock"}"#), "badClock");
        assert_eq!(refusal(429, ""), "tooMany");
        assert_eq!(refusal(500, ""), "honemesh.net: 500 ");
    }
}

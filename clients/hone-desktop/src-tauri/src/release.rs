//! Downloads the hone-node release. Nothing is written to disk before the manifest's signature and
//! the file's hash have both been checked. Errors are short codes; the page has the words.
use ed25519_dalek::{Signature, VerifyingKey};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::{collections::HashMap, time::Duration};

const BASE: &str = "https://honemesh.net/downloads/";
const MANIFEST: &str = "hone-node.json";
/// The hone release key (ed25519), the one clients/hone-listener-mcp pins. Change only with a new app release.
const RELEASE_KEY: &str = "27ef54588674c3391e660056d873b89136e75125b5a433de0747191baa94a10d";
const MAX_BINARY: usize = 512 << 20;

#[derive(Deserialize)]
struct Manifest {
    name: String,
    version: String,
    files: HashMap<String, File>,
}

#[derive(Deserialize)]
struct File {
    sha256: String,
    size: usize,
}

pub struct Release {
    pub version: String,
    pub sha256: String,
    pub bytes: Vec<u8>,
}

/// "hone-node-windows-x86_64.exe", "hone-node-linux-aarch64", "hone-node-macos-aarch64"
fn file_name() -> String {
    format!("hone-node-{}-{}{}", std::env::consts::OS, std::env::consts::ARCH, std::env::consts::EXE_SUFFIX)
}

fn release_key() -> VerifyingKey {
    let raw: [u8; 32] = hex::decode(RELEASE_KEY).unwrap().try_into().unwrap();
    VerifyingKey::from_bytes(&raw).unwrap()
}

/// The signed version, hash and size of `file`, or why not.
fn check_manifest(key: &VerifyingKey, manifest: &[u8], sig_hex: &[u8], file: &str) -> Result<(String, File), String> {
    let sig = std::str::from_utf8(sig_hex).ok().and_then(|s| hex::decode(s.trim()).ok())
        .and_then(|b| Signature::from_slice(&b).ok())
        .ok_or("notSigned")?;
    key.verify_strict(manifest, &sig)
        .map_err(|_| "notSigned")?;
    let mut m: Manifest = serde_json::from_slice(manifest).map_err(|e| format!("release list: {e}"))?;
    if m.name != "hone-node" {
        return Err("notSigned".into());
    }
    let f = m.files.remove(file).ok_or("noBuild")?;
    if f.size > MAX_BINARY {
        return Err("badFile".into());
    }
    Ok((m.version, f))
}

fn check_file(f: &File, bytes: &[u8]) -> Result<(), String> {
    if bytes.len() != f.size || !hex::encode(Sha256::digest(bytes)).eq_ignore_ascii_case(&f.sha256) {
        return Err("badFile".into());
    }
    Ok(())
}

async fn get(client: &reqwest::Client, name: &str, max: usize) -> Result<Vec<u8>, String> {
    let offline = |_| "offline".to_string();
    let mut r = client.get(format!("{BASE}{name}")).send().await.map_err(offline)?;
    if r.status() == 404 {
        return Err("noRelease".into());
    }
    if !r.status().is_success() {
        return Err(format!("honemesh.net: {} {name}", r.status().as_u16()));
    }
    let mut body = Vec::new();
    while let Some(chunk) = r.chunk().await.map_err(offline)? {
        body.extend_from_slice(&chunk);
        if body.len() > max {
            return Err("badFile".into());
        }
    }
    Ok(body)
}

pub async fn fetch() -> Result<Release, String> {
    let client = reqwest::Client::builder()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(60))
        .build()
        .map_err(|e| e.to_string())?;
    let manifest = get(&client, MANIFEST, 64 << 10).await?;
    let sig = get(&client, &format!("{MANIFEST}.sig"), 1 << 10).await?;
    let name = file_name();
    let (version, file) = check_manifest(&release_key(), &manifest, &sig, &name)?;
    let bytes = get(&client, &name, file.size).await?;
    check_file(&file, &bytes)?;
    Ok(Release { version, sha256: file.sha256, bytes })
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    fn signed(name: &str) -> (VerifyingKey, Vec<u8>, String) {
        let key = SigningKey::from_bytes(&[7; 32]);
        let m = format!(r#"{{"name":"{name}","version":"2.1.0","released":"x","files":{{"f":{{"sha256":"{}","size":3}}}}}}"#,
            hex::encode(Sha256::digest(b"abc"))).into_bytes();
        let sig = hex::encode(key.sign(&m).to_bytes());
        (key.verifying_key(), m, sig)
    }

    #[test]
    fn a_signed_release_passes_and_a_changed_file_does_not() {
        let (key, m, sig) = signed("hone-node");
        let (version, f) = check_manifest(&key, &m, format!("{sig}\n").as_bytes(), "f").unwrap();
        assert_eq!(version, "2.1.0");
        assert!(check_file(&f, b"abc").is_ok());
        assert!(check_file(&f, b"abd").is_err());
        assert!(check_file(&f, b"abcd").is_err());
    }

    /// Run by hand against honemesh.net: `cargo test -- --ignored`. Downloads and checks, installs nothing.
    #[test]
    #[ignore]
    fn the_published_release_is_good() {
        let r = tauri::async_runtime::block_on(fetch()).map(|r| r.version);
        assert!(r.is_ok(), "{r:?}");
    }

    #[test]
    fn forged_wrong_or_missing_releases_are_refused() {
        let (key, mut m, sig) = signed("hone-node");
        assert!(check_manifest(&release_key(), &m, sig.as_bytes(), "f").is_err(), "signed by someone else");
        assert!(check_manifest(&key, &m, b"", "f").is_err(), "no signature");
        assert!(check_manifest(&key, &m, sig.as_bytes(), "g").is_err(), "not built for this computer");
        m[20] ^= 1;
        assert!(check_manifest(&key, &m, sig.as_bytes(), "f").is_err(), "changed after signing");
        let (key, m, sig) = signed("hone-listener");
        assert!(check_manifest(&key, &m, sig.as_bytes(), "f").is_err(), "another hone program");
    }
}

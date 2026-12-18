// Prevents additional console window on Windows in release.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]
//! hone desktop: the read-only dashboard, and the installer for the miner. It does no mining or
//! sensor work itself, and holds no keys.

use serde::Serialize;
use std::process::Command;

mod hardware;
mod link;
mod miner;
mod release;

// ── UFL 3.8 Decentralized acceptance gate (UFL Section 9) ─────────────────
// Nothing that installs HONE works until the user has accepted the license on
// the first-run screen. The record is the same file the Rust node reads
// (~/.hone/license-acceptance.json, or $HONE_DATA_DIR).
// See docs/LICENSE_ACCEPTANCE.md.

const LICENSE_REQUIRED: &str =
    "HONE's license has not been accepted. Accept it on the license screen first.";

fn license_accepted() -> bool {
    hone_license::require_acceptance(
        &hone_license::default_data_dir(),
        hone_license::Mode::Headless,
    )
    .is_ok()
}

#[derive(Serialize)]
struct LicenseTerms {
    accepted: bool,
    ruling: &'static str,
    spdx: &'static str,
    summary: String,
    text: &'static str,
}

#[tauri::command]
fn license_terms() -> LicenseTerms {
    LicenseTerms {
        accepted: license_accepted(),
        ruling: hone_license::RULING_LICENSE,
        spdx: hone_license::SPDX,
        summary: hone_license::summary(),
        text: hone_license::LICENSE_TEXT,
    }
}

#[tauri::command]
fn accept_license() -> Result<(), String> {
    let path = hone_license::record_path(&hone_license::default_data_dir());
    hone_license::write_record(&path, &hone_license::current_binary(), &hone_license::now_utc())
        .map_err(|e| format!("could not save the acceptance record at {}: {e}", path.display()))
}

#[tauri::command]
fn decline_license(app: tauri::AppHandle) {
    app.exit(hone_license::EXIT_NOT_ACCEPTED);
}

/// No console window flashes up on Windows.
fn quiet(cmd: &mut Command) -> &mut Command {
    #[cfg(windows)] {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    cmd
}

// async: these look at disks, ports and the network, which must not freeze the window.
#[tauri::command(async)]
fn hardware() -> hardware::Hardware {
    hardware::detect()
}

#[tauri::command(async)]
fn miner_status() -> miner::Status {
    miner::status()
}

#[tauri::command]
async fn install_miner(account: String, role: miner::Role) -> Result<(), String> {
    if !license_accepted() {
        return Err(LICENSE_REQUIRED.to_string());
    }
    miner::install(&account, role).await
}

/// Storage and AI work for linked computers: off until the chain allows it.
#[tauri::command]
async fn roles_open() -> bool {
    link::roles_open().await
}

/// The one-time code the owner approves in the phone app. Once approved, the miner is switched on.
#[tauri::command]
async fn link_miner() -> Result<link::Link, String> {
    if !license_accepted() {
        return Err(LICENSE_REQUIRED.to_string());
    }
    link::link().await
}

fn main() {
    tauri::Builder::default()
        .invoke_handler(tauri::generate_handler![
            license_terms,
            accept_license,
            decline_license,
            hardware,
            miner_status,
            install_miner,
            link_miner,
            roles_open
        ])
        .run(tauri::generate_context!())
        .expect("error while running tauri application");
}

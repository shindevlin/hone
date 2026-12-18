//! Puts the miner (hone-node) on this computer as a background service, and says how it is doing.
//! The miner runs without this app. The app never makes, reads or stores a key.
//!
//! hone-node runs as a device of the account (HONE_DEVICE_OF): it has a device key of its own and
//! never the account's. The service is installed switched OFF; link.rs switches it on once the owner
//! has approved this computer.
use serde::{Deserialize, Serialize};
use std::{fs, net::TcpStream, path::{Path, PathBuf}, process::Command, time::Duration};

#[derive(Serialize, Deserialize, Clone, Copy, PartialEq, Debug)]
#[serde(rename_all = "lowercase")]
pub enum Role { Clock, Storage, Inference }

impl Role {
    /// The chain's name for the job ("miner" is AI work).
    pub fn chain_role(self) -> &'static str {
        match self { Role::Clock => "clock", Role::Storage => "storage", Role::Inference => "miner" }
    }
}

#[derive(Serialize, Deserialize)]
pub struct Installed {
    pub account: String,
    pub role: Role,
    pub version: String,
    pub sha256: String,
}

#[derive(Serialize)]
pub struct Status {
    pub installed: Option<Installed>,
    pub running: bool,
    /// hone runs here already, put there by something else. The app leaves it alone.
    other: bool,
}

fn dir() -> PathBuf { hone_license::default_data_dir().join("miner") }

pub fn bin() -> PathBuf { dir().join(format!("hone-node{}", std::env::consts::EXE_SUFFIX)) }

fn installed(dir: &Path) -> Option<Installed> {
    serde_json::from_slice(&fs::read(dir.join("miner.json")).ok()?).ok()
}

fn answers() -> bool {
    TcpStream::connect_timeout(&([127, 0, 0, 1], 4242).into(), Duration::from_millis(400)).is_ok()
}

/// A wallet or chain data that this app did not put there means a node lives here already.
fn other(dir: &Path, installed: bool, answers: bool) -> bool {
    let data = dir.parent().unwrap_or(dir);
    !installed && (answers || ["wallet.key", "state"].iter().any(|f| data.join(f).exists()))
}

pub fn status() -> Status {
    let (dir, up) = (dir(), answers());
    let installed = installed(&dir);
    Status { running: installed.is_some() && up, other: other(&dir, installed.is_some(), up), installed }
}

/// The chain's own rule for names. It also keeps the name safe to write into a service file.
fn valid_name(n: &str) -> bool {
    !n.is_empty() && n.len() <= 63 && !n.starts_with('-') && !n.ends_with('-')
        && n.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

/// The extra job switches on hone-node's own loop for it; it stays idle until the owner approves it.
fn env(account: &str, role: Role) -> Vec<(&'static str, String)> {
    let mut env = vec![("HONE_DEVICE_OF", account.into()), ("HONE_CHAIN_ID", "hone".into())];
    match role {
        Role::Clock => {}
        Role::Storage => env.push(("HONE_STORAGE", "true".into())),
        Role::Inference => env.push(("HONE_WORKER", "true".into())),
    }
    env
}

pub async fn install(account: &str, role: Role) -> Result<(), String> {
    if !valid_name(account) {
        return Err("badName".into());
    }
    // The chain lets a linked device keep time, and storage or AI work only once it says so.
    if role != Role::Clock && !crate::link::roles_open().await {
        return Err("later".into());
    }
    let s = status();
    if s.other || s.installed.is_some() {
        return Err("already".into());
    }
    let release = crate::release::fetch().await?;
    let dir = dir();
    let put = || -> Result<(), String> {
        fs::create_dir_all(&dir).map_err(|e| format!("could not make {}: {e}", dir.display()))?;
        let bin = bin();
        fs::write(&bin, &release.bytes).map_err(|e| format!("could not write {}: {e}", bin.display()))?;
        #[cfg(unix)] {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).map_err(|e| e.to_string())?;
        }
        register(&dir, &bin, &env(account, role))?;
        let record = Installed { account: account.into(), role, version: release.version.clone(), sha256: release.sha256.clone() };
        fs::write(dir.join("miner.json"), serde_json::to_vec_pretty(&record).unwrap()).map_err(|e| e.to_string())
    };
    put().inspect_err(|_| { let _ = fs::remove_dir_all(&dir); })
}

#[allow(dead_code)] // used on Windows and macOS
fn xml(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

#[allow(dead_code)]
fn run(cmd: &mut Command) -> Result<(), String> {
    let out = crate::quiet(cmd).output().map_err(|e| format!("background service: {e}"))?;
    if out.status.success() { return Ok(()); }
    Err(format!("background service: {}", String::from_utf8_lossy(&out.stderr).trim()))
}

// ---------- Linux: a systemd user unit, written but not enabled ----------

#[allow(dead_code)]
fn unit(bin: &Path, env: &[(&str, String)]) -> String {
    let quoted = |p: &Path| p.display().to_string().replace('\\', "\\\\").replace('"', "\\\"").replace('%', "%%");
    // Only ExecStart expands "$".
    let (bin, data) = (quoted(bin).replace('$', "$$"), quoted(bin.parent().and_then(Path::parent).unwrap_or(bin)));
    let env: String = env.iter().map(|(k, v)| format!("Environment=\"{k}={v}\"\n")).collect();
    format!("[Unit]\nDescription=hone miner\nAfter=network-online.target\n\n[Service]\nExecStart=\"{bin}\"\n{env}Environment=\"HONE_DATA_DIR={data}\"\n\
             Restart=on-failure\nRestartSec=5\n# 3: hone's license is not accepted\nRestartPreventExitStatus=3\n\n\
             [Install]\nWantedBy=default.target\n")
}

#[cfg(target_os = "linux")]
fn register(_dir: &Path, bin: &Path, env: &[(&str, String)]) -> Result<(), String> {
    let home = std::env::var_os("HOME").ok_or("there is no home folder")?;
    let units = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).unwrap_or_else(|| Path::new(&home).join(".config")).join("systemd/user");
    if units.join("hone-node.service").exists() {
        return Err("already".into());
    }
    fs::create_dir_all(&units).map_err(|e| e.to_string())?;
    fs::write(units.join("hone-miner.service"), unit(bin, env)).map_err(|e| e.to_string())?;
    run(Command::new("systemctl").args(["--user", "daemon-reload"]))
}

/// Starts it now and at every login. Doing it twice changes nothing.
#[cfg(target_os = "linux")]
pub fn switch_on() -> Result<(), String> {
    run(Command::new("systemctl").args(["--user", "enable", "--now", "hone-miner.service"]))
}

// ---------- macOS: a launch agent, written but not loaded ----------

#[allow(dead_code)]
fn plist(bin: &Path, env: &[(&str, String)]) -> String {
    let env: String = env.iter().map(|(k, v)| format!("<key>{k}</key><string>{}</string>", xml(v))).collect();
    // Disabled: launchd would otherwise start it at the next login, before the owner has approved it.
    format!("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \
             \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n<plist version=\"1.0\"><dict><key>Label</key><string>net.hone.miner</string>\
             <key>Disabled</key><true/><key>ProgramArguments</key><array><string>{}</string></array>\
             <key>EnvironmentVariables</key><dict>{env}<key>HONE_DATA_DIR</key><string>{}</string></dict><key>RunAtLoad</key><true/>\
             <key>KeepAlive</key><dict><key>SuccessfulExit</key><false/></dict></dict></plist>\n",
             xml(&bin.display().to_string()), xml(&bin.parent().and_then(Path::parent).unwrap_or(bin).display().to_string()))
}

#[cfg(target_os = "macos")]
fn register(_dir: &Path, bin: &Path, env: &[(&str, String)]) -> Result<(), String> {
    let home = std::env::var_os("HOME").ok_or("there is no home folder")?;
    let agents = Path::new(&home).join("Library/LaunchAgents");
    if agents.join("net.hone.node.plist").exists() {
        return Err("already".into());
    }
    fs::create_dir_all(&agents).map_err(|e| e.to_string())?;
    fs::write(agents.join("net.hone.miner.plist"), plist(bin, env)).map_err(|e| e.to_string())
}

/// Starts it now and at every login. Doing it twice changes nothing.
#[cfg(target_os = "macos")]
pub fn switch_on() -> Result<(), String> {
    let id = Command::new("id").arg("-u").output().map_err(|e| e.to_string())?;
    let user = format!("gui/{}", String::from_utf8_lossy(&id.stdout).trim());
    let home = std::env::var_os("HOME").ok_or("there is no home folder")?;
    run(Command::new("launchctl").args(["enable", &format!("{user}/net.hone.miner")]))?;
    // Fails when it is loaded already; kickstart tells whether it is there.
    let _ = run(Command::new("launchctl").args(["bootstrap", &user]).arg(Path::new(&home).join("Library/LaunchAgents/net.hone.miner.plist")));
    run(Command::new("launchctl").args(["kickstart", &format!("{user}/net.hone.miner")]))
}

// ---------- Windows: a scheduled task for this user, disabled ----------
// Not a Windows service: that needs administrator rights and a hone-node that talks to the service
// manager. The bird listener runs the same way.

/// The task cannot set variables, so it runs this. "%~dp0" is the script's own folder.
#[allow(dead_code)]
fn script(env: &[(&str, String)]) -> String {
    let env: String = env.iter().map(|(k, v)| format!("set \"{k}={v}\"\r\n")).collect();
    format!("@echo off\r\n{env}set \"HONE_DATA_DIR=%~dp0..\"\r\n\"%~dp0hone-node.exe\"\r\n")
}

#[allow(dead_code)]
fn task(dir: &Path, user: &str) -> String {
    // conhost --headless: a console program with no window. ".\": plain "run.cmd" fails where
    // NoDefaultCurrentDirectoryInExePath is set.
    format!(r#"<?xml version="1.0" encoding="UTF-16"?>
<Task version="1.2" xmlns="http://schemas.microsoft.com/windows/2004/02/mit/task">
  <RegistrationInfo><Description>hone miner</Description></RegistrationInfo>
  <Triggers><LogonTrigger><UserId>{user}</UserId></LogonTrigger></Triggers>
  <Principals><Principal id="Author"><UserId>{user}</UserId><LogonType>InteractiveToken</LogonType><RunLevel>LeastPrivilege</RunLevel></Principal></Principals>
  <Settings>
    <MultipleInstancesPolicy>IgnoreNew</MultipleInstancesPolicy>
    <DisallowStartIfOnBatteries>false</DisallowStartIfOnBatteries>
    <StopIfGoingOnBatteries>false</StopIfGoingOnBatteries>
    <Enabled>false</Enabled>
    <ExecutionTimeLimit>PT0S</ExecutionTimeLimit>
    <RestartOnFailure><Interval>PT1M</Interval><Count>60</Count></RestartOnFailure>
  </Settings>
  <Actions Context="Author"><Exec><Command>conhost.exe</Command><Arguments>--headless cmd.exe /d /c .\run.cmd</Arguments><WorkingDirectory>{dir}</WorkingDirectory></Exec></Actions>
</Task>
"#, user = xml(user), dir = xml(&dir.display().to_string()))
}

#[cfg(target_os = "windows")]
fn register(dir: &Path, _bin: &Path, env: &[(&str, String)]) -> Result<(), String> {
    let user = format!("{}\\{}", std::env::var("USERDOMAIN").unwrap_or_default(), std::env::var("USERNAME").unwrap_or_default());
    fs::write(dir.join("run.cmd"), script(env)).map_err(|e| e.to_string())?;
    let file = dir.join("task.xml");
    let utf16: Vec<u8> = std::iter::once(0xFEFF).chain(task(dir, &user).encode_utf16()).flat_map(u16::to_le_bytes).collect();
    fs::write(&file, utf16).map_err(|e| e.to_string())?;
    run(Command::new("schtasks").args(["/Create", "/TN", "HONE miner", "/XML"]).arg(&file))
}

/// Starts it now and at every login. Doing it twice changes nothing.
#[cfg(target_os = "windows")]
pub fn switch_on() -> Result<(), String> {
    run(Command::new("schtasks").args(["/Change", "/TN", "HONE miner", "/ENABLE"]))?;
    run(Command::new("schtasks").args(["/Run", "/TN", "HONE miner"]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_chain_names_reach_a_service_file() {
        for ok in ["josh", "a", "utx4d4ts", "a-b"] { assert!(valid_name(ok), "{ok}"); }
        for bad in ["", "-a", "a-", "Josh", "a b", "a\"", "a%b", "a&b", "a\nb", "josh@phone", &"a".repeat(64)] { assert!(!valid_name(bad), "{bad}"); }
    }

    #[test]
    fn service_files_run_a_device_of_the_account_never_hold_a_key_and_start_switched_off() {
        assert_eq!(env("josh", Role::Storage).last().unwrap(), &("HONE_STORAGE", "true".to_string()));
        assert_eq!(env("josh", Role::Inference).last().unwrap(), &("HONE_WORKER", "true".to_string()));
        let env = env("josh", Role::Clock);
        let files = [unit(Path::new("/home/a b/100%/hone-node"), &env), plist(Path::new("/Users/a&b/hone-node"), &env), script(&env), task(Path::new("C:\\Users\\a&b"), "PC\\a&b")];
        for f in &files { assert!(!f.contains("KEY="), "{f}"); assert!(!f.contains("POSTING"), "{f}"); }
        for f in &files[..3] { for v in ["HONE_DEVICE_OF", "HONE_DATA_DIR", "josh"] { assert!(f.contains(v), "{v} in {f}"); } }
        assert!(files[0].contains("ExecStart=\"/home/a b/100%%/hone-node\"") && files[0].contains("HONE_DATA_DIR=/home/a b\""));
        // Starting it as the account itself would make it a wallet.
        for f in &files { assert!(!f.contains("HONE_ACCOUNT"), "{f}"); }
        assert!(files[1].contains("<key>Disabled</key><true/>") && files[1].contains("/Users/a&amp;b/"));
        assert!(files[3].contains("<Enabled>false</Enabled>") && files[3].contains("C:\\Users\\a&amp;b"));
    }

    #[test]
    fn a_node_from_somewhere_else_is_left_alone() {
        let data = std::env::temp_dir().join(format!("hone-desktop-test-{}", std::process::id()));
        let dir = data.join("miner");
        fs::create_dir_all(&dir).unwrap();
        assert!(!other(&dir, false, false));
        assert!(other(&dir, false, true), "something answers on the node's port");
        fs::write(data.join("wallet.key"), "").unwrap();
        assert!(other(&dir, false, false), "a wallet is there");
        assert!(!other(&dir, true, true), "our own miner");
        fs::remove_dir_all(&data).unwrap();
    }
}

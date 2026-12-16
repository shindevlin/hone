use crate::miner::Role;
use serde::Serialize;
use std::process::Command;
use sysinfo::{Disks, System};

#[derive(Serialize)]
pub struct Hardware {
    os: String,
    cpu: String,
    cores: usize,
    memory_gb: u64,
    /// Free space on the disk that holds the home folder.
    free_disk_gb: u64,
    gpu: Option<String>,
    gpu_memory_gb: u64,
    suggested: Role,
}

/// Enough graphics memory for the models hone pays for: ai work. Room to spare on disk: storage.
/// Everything else keeps time.
fn suggest(gpu_memory_gb: u64, free_disk_gb: u64) -> Role {
    if gpu_memory_gb >= 8 {
        Role::Inference
    } else if free_disk_gb >= 100 {
        Role::Storage
    } else {
        Role::Clock
    }
}

/// First line of `nvidia-smi --query-gpu=name,memory.total`: "NVIDIA GeForce RTX 3060, 12288".
fn parse_nvidia(out: &str) -> Option<(String, u64)> {
    let (name, mib) = out.lines().next()?.rsplit_once(',')?;
    Some((name.trim().to_string(), (mib.trim().parse::<f64>().ok()? / 1024.0).round() as u64))
}

fn gpu(memory_gb: u64) -> Option<(String, u64)> {
    if cfg!(all(target_os = "macos", target_arch = "aarch64")) {
        // Apple chips share memory with the graphics cores; leave half for everything else.
        return Some(("Apple".to_string(), memory_gb / 2));
    }
    // ponytail: NVIDIA only. An AMD card is not seen, so the owner picks "ai work" by hand.
    let smi = which::which("nvidia-smi").ok()?;
    let out = crate::quiet(Command::new(smi).args(["--query-gpu=name,memory.total", "--format=csv,noheader,nounits"])).output().ok()?;
    parse_nvidia(&String::from_utf8_lossy(&out.stdout))
}

pub fn detect() -> Hardware {
    let sys = System::new_all();
    let memory_gb = sys.total_memory() >> 30;
    let home = hone_license::default_data_dir();
    let free_disk_gb = Disks::new_with_refreshed_list()
        .iter()
        .filter(|d| home.starts_with(d.mount_point()))
        .max_by_key(|d| d.mount_point().as_os_str().len())
        .map_or(0, |d| d.available_space() >> 30);
    let (gpu, gpu_memory_gb) = gpu(memory_gb).map_or((None, 0), |(n, m)| (Some(n), m));
    Hardware {
        os: System::long_os_version().unwrap_or_else(|| std::env::consts::OS.to_string()),
        cpu: sys.cpus().first().map(|c| c.brand().trim().to_string()).unwrap_or_default(),
        cores: sys.cpus().len(),
        memory_gb,
        free_disk_gb,
        gpu,
        gpu_memory_gb,
        suggested: suggest(gpu_memory_gb, free_disk_gb),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn role_follows_the_hardware() {
        assert_eq!(suggest(24, 2000), Role::Inference);
        assert_eq!(suggest(4, 2000), Role::Storage);
        assert_eq!(suggest(0, 20), Role::Clock);
    }

    #[test]
    fn nvidia_output_is_read_and_junk_is_not() {
        assert_eq!(parse_nvidia("NVIDIA GeForce RTX 3060, 12288\nother, 1\n"), Some(("NVIDIA GeForce RTX 3060".into(), 12)));
        assert_eq!(parse_nvidia("No devices were found\n"), None);
    }
}

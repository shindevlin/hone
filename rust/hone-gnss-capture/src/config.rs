use std::env;

#[derive(Clone)]
pub struct Caster {
    pub name:       String,
    pub host:       String,
    pub port:       u16,
    pub username:   String,
    pub password:   String,
    pub mountpoint: String,
    pub enabled:    bool,
}

#[derive(Clone)]
pub struct Config {
    pub device_ip:      String,
    pub device_sn:      String,   // serial number — checked against NTRIP Authorization header
    pub geodnet_ip:     String,
    pub geodnet_port:   u16,
    pub listen_port:    u16,
    pub iface:          String,
    pub arp_spoof:      bool,
    pub gateway_ip:     String,
    pub miner:          String,
    /// Sensor type on chain (HONE_GNSS_SENSOR_TYPE). The installed reader
    /// defaults to "event"; keep that default so a deploy signs the same bytes.
    pub sensor_type:    String,
    pub api_port:       u16,
    pub auth_token:     String,
    pub forward:        bool,
    pub chain_interval: u32,
    pub casters:        Vec<Caster>,
    /// Seconds per signed chain commit (one batch of frames). Default 30 = one epoch.
    pub commit_secs:    u64,
    /// Chain id included in signed messages.
    pub chain_id:       String,
    /// Device key file (hex ed25519 seed) used to sign sensor commits.
    pub key_file:       String,
    /// Address the NTRIP listener binds. Production leaves the default.
    pub listen_addr:    String,
}

impl Config {
    pub fn from_env() -> Self {
        let device_ip = env::var("HONE_GNSS_DEVICE_IP")
            .or_else(|_| env::var("HONE_GNSS_HOST"))
            .unwrap_or_else(|_| "192.168.68.54".to_string());

        let device_sn = env::var("HONE_GNSS_DEVICE_SN").unwrap_or_default();

        let geodnet_ip = env::var("HONE_GNSS_GEODNET_IP")
            .unwrap_or_else(|_| "52.8.236.207".to_string());

        let geodnet_port: u16 = env::var("HONE_GNSS_GEODNET_PORT")
            .ok().and_then(|s| s.parse().ok()).unwrap_or(2201);

        let listen_port: u16 = env::var("HONE_GNSS_LISTEN_PORT")
            .ok().and_then(|s| s.parse().ok()).unwrap_or(geodnet_port);

        let gateway_ip = env::var("HONE_GNSS_GATEWAY_IP").unwrap_or_default();

        let arp_spoof = env::var("HONE_GNSS_ARP_SPOOF")
            .map(|v| v != "false")
            .unwrap_or(!gateway_ip.is_empty());

        let iface = env::var("HONE_GNSS_IFACE")
            .or_else(|_| env::var("HONE_GNSS_WIFI_IFACE"))
            .unwrap_or_else(|_| detect_iface(&device_ip));

        let miner = env::var("HONE_GNSS_MINER")
            .or_else(|_| env::var("HONE_MINER"))
            .unwrap_or_else(|_| "shindevlin".to_string());

        let sensor_type = env::var("HONE_GNSS_SENSOR_TYPE")
            .unwrap_or_else(|_| "event".to_string());

        let api_port: u16 = env::var("HONE_API_PORT")
            .ok().and_then(|s| s.parse().ok()).unwrap_or(4242);

        let auth_token = env::var("HONE_AUTH_TOKEN").unwrap_or_default();

        let forward = env::var("HONE_GNSS_FORWARD_CASTERS")
            .map(|s| s == "true").unwrap_or(false);

        let chain_interval: u32 = env::var("HONE_GNSS_CHAIN_INTERVAL")
            .ok().and_then(|s| s.parse().ok()).unwrap_or(30);

        let commit_secs: u64 = env::var("HONE_GNSS_COMMIT_SECS")
            .ok().and_then(|s| s.parse().ok()).filter(|n: &u64| *n >= 5).unwrap_or(30);
        let chain_id = env::var("HONE_CHAIN_ID").unwrap_or_else(|_| "hone".to_string());
        let key_file = env::var("HONE_GNSS_KEY_FILE")
            .unwrap_or_else(|_| "/var/lib/hone-gnss-capture/device.key".to_string());
        // Loopback-only bind is for test runs beside the live capture; the
        // production unit leaves this unset and keeps 0.0.0.0 (DNAT needs it).
        let listen_addr = env::var("HONE_GNSS_LISTEN_ADDR")
            .unwrap_or_else(|_| "0.0.0.0".to_string());

        let casters = vec![
            Caster {
                name:       "onocoy".to_string(),
                host:       env::var("HONE_ONOCOY_HOST").unwrap_or_else(|_| "servers.onocoy.com".to_string()),
                port:       env::var("HONE_ONOCOY_PORT").ok().and_then(|s| s.parse().ok()).unwrap_or(2121),
                username:   env::var("HONE_ONOCOY_USER").unwrap_or_default(),
                password:   env::var("HONE_ONOCOY_PASS").unwrap_or_default(),
                mountpoint: env::var("HONE_ONOCOY_MOUNT").unwrap_or_default(),
                enabled:    forward && env::var("HONE_ONOCOY_USER").map(|s| !s.is_empty()).unwrap_or(false),
            },
            Caster {
                name:       "rtkdirect".to_string(),
                host:       env::var("HONE_RTK_HOST").unwrap_or_else(|_| "ntrip.rtkdirect.com".to_string()),
                port:       env::var("HONE_RTK_PORT").ok().and_then(|s| s.parse().ok()).unwrap_or(2101),
                username:   env::var("HONE_RTK_USER").unwrap_or_default(),
                password:   env::var("HONE_RTK_PASS").unwrap_or_default(),
                mountpoint: env::var("HONE_RTK_MOUNT").unwrap_or_default(),
                enabled:    forward && env::var("HONE_RTK_USER").map(|s| !s.is_empty()).unwrap_or(false),
            },
        ];

        Self {
            device_ip, device_sn, geodnet_ip, geodnet_port, listen_port,
            iface, arp_spoof, gateway_ip, miner, api_port, auth_token,
            forward, chain_interval, casters, commit_secs, chain_id, key_file, listen_addr,
            sensor_type,
        }
    }
}

fn detect_iface(device_ip: &str) -> String {
    // Try ip route first
    if let Ok(out) = std::process::Command::new("ip")
        .args(["route", "get", device_ip])
        .output()
    {
        let s = String::from_utf8_lossy(&out.stdout);
        if let Some(pos) = s.find("dev ") {
            let rest = &s[pos + 4..];
            let iface = rest.split_whitespace().next().unwrap_or("").to_string();
            if !iface.is_empty() { return iface; }
        }
    }
    "enp0s31f6".to_string()
}

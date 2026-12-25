//! Strongly-typed TOML configuration with refreshed 2026 default network URLs.

use crate::StorageError;
use dc_proto::Pid;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Refreshed, live-verified public DC hublists (NMDC / ADC / ADCS).
pub const DEFAULT_HUBLIST_SERVERS: &[&str] = &[
    "https://dchublist.org/hublist.xml.bz2",
    "https://dchublist.org/adchublist.xml.bz2",
    "https://dcnf.github.io/Hublist/hublist.xml.bz2",
    "https://www.te-home.net/?do=hublist&get=hublist.xml.bz2",
    "https://hublist.pwiam.com/hublist.xml.bz2",
    "https://hublist.eu/hublist.xml.bz2",
    "https://dchublist.ru/hublist.xml.bz2",
    "https://dchublist.biz/?do=hublist&get=hublist.xml.bz2",
];

/// Refreshed, live-verified StrongDC++ DHT HTTP bootstrap endpoints.
/// Note: `dht-server-php` requires a `User-Agent` starting with `"StrongDC++ "`.
pub const DEFAULT_DHT_BOOTSTRAP_URLS: &[&str] = &["https://dht.hublist.eu/dcDHT.php"];

/// Refreshed IPv4/IPv6 GeoLite2 Country `.mmdb` database endpoints.
pub const DEFAULT_GEOIP_URLS: &[&str] = &[
    "https://github.com/iceman50/exp-geoip2/releases/latest/download/GeoLite2-Country.mmdb",
    "https://cdn.jsdelivr.net/npm/geolite2-country/GeoLite2-Country.mmdb.gz",
];

/// Clean plain-text HTTPS external IPv4 check endpoints.
pub const DEFAULT_EXTERNAL_IP_V4_URLS: &[&str] =
    &["https://api.ipify.org", "https://ipv4.icanhazip.com"];

/// Clean plain-text HTTPS external IPv6 check endpoints.
pub const DEFAULT_EXTERNAL_IP_V6_URLS: &[&str] =
    &["https://api64.ipify.org", "https://ipv6.icanhazip.com"];

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum IncomingMode {
    Direct,
    #[default]
    Upnp,
    Passive,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    // Identity
    pub nick: String,
    pub away: bool,
    pub away_message: String,
    pub ignored_users: Vec<(String, String)>,
    pub log_public_chats: bool,
    pub log_private_chats: bool,
    pub fdcx_address: String,
    pub fdcx_relay: String,
    pub description: String,
    pub email: String,
    pub upload_speed: String,
    pub pid: String,
    pub default_nmdc_encoding: String,
    pub detect_nmdc_encoding: bool,

    // Directories
    pub download_dir: String,
    pub incomplete_dir: String,

    // Network & ports
    pub incoming_mode: IncomingMode,
    pub tcp_port: u16,
    pub udp_port: u16,
    pub tls_port: u16,
    pub dht_port: u16,
    pub external_ip: String,
    pub external_ip6: String,
    pub nmdc_ip64: bool,
    pub nmdc_chat_only: bool,
    pub bind_address: String,
    pub use_tls: bool,
    pub require_tls: bool,
    pub allow_private_peers: bool,

    // SOCKS5 proxy
    pub socks_enabled: bool,
    pub socks_host: String,
    pub socks_port: u16,
    pub socks_user: String,
    pub socks_password: String,

    // Transfers & limits
    pub slots: u32,
    pub download_slots: u32,
    pub max_mcn_downloads: u32,
    pub max_mcn_uploads: u32,
    pub prefer_zstd: bool,
    pub overlap_chunks: bool,
    pub max_download_kibs: u64,
    pub max_upload_kibs: u64,

    // Share & hasher
    pub hash_threads: usize,
    pub hash_max_mibs: u64,
    pub watch_share: bool,
    pub skiplist: Vec<String>,

    // DHT & GeoIP & Hublists
    pub enable_dht: bool,
    pub enable_geoip: bool,
    pub auto_update_geoip: bool,
    pub hublist_servers: Vec<String>,
    pub dht_bootstrap_urls: Vec<String>,
    pub geoip_urls: Vec<String>,
    pub external_ip_v4_urls: Vec<String>,
    pub external_ip_v6_urls: Vec<String>,

    // Hardening limits (inspired by DC++ Experimental)
    pub max_queued_protocol_bytes: usize,
    pub max_concurrent_connections: usize,
    pub max_udp_packet_bytes: usize,

    // UI
    pub dark_theme: bool,
    pub compact_ui: bool,
    pub minimize_to_tray: bool,
    pub show_hub_images: bool,
    pub auto_user_avatars: bool,
    pub ui_scale_percent: u16,
    pub recent_hubs: Vec<String>,
    pub show_sidebar: bool,
    pub show_transfer_dock: bool,
    pub transfer_dock_height: u32,
    pub transfer_dock_eta: bool,
    pub transfer_dock_size: bool,

    // Auto-search, speed schedule, share refresh, IPGuard, ADL, session restore, notifications
    pub auto_search_alternatives: bool,
    pub auto_search_interval_secs: u64,
    pub alt_limit_enabled: bool,
    pub alt_limit_start_hour: u8,
    pub alt_limit_end_hour: u8,
    pub alt_download_kibs: u64,
    pub alt_upload_kibs: u64,
    pub share_refresh_minutes: u32,
    pub ip_filter_rules: Vec<String>,
    pub adl_rules: Vec<AdlRuleRecord>,
    pub reopen_hubs_on_start: bool,
    pub last_open_hubs: Vec<String>,
    pub notify_on_pm: bool,
    pub notify_on_download: bool,
    pub user_col_share: bool,
    pub user_col_country: bool,
    pub user_col_ip: bool,
    pub user_col_client: bool,
    pub user_col_description: bool,
    pub proxy_enabled: bool,
    pub proxy_host: String,
    pub proxy_port: u16,
    pub proxy_user: String,
    pub proxy_pass: String,
}

impl Default for AppConfig {
    fn default() -> Self {
        let mut cfg = Self {
            nick: "FrostDCUser".to_string(),
            away: false,
            away_message: String::new(),
            ignored_users: Vec::new(),
            log_public_chats: false,
            log_private_chats: false,
            fdcx_address: String::new(),
            fdcx_relay: String::new(),
            description: "FrostDC".to_string(),
            email: String::new(),
            upload_speed: "100".to_string(),
            pid: Pid::generate().to_base32(),
            default_nmdc_encoding: "UTF-8".to_string(),
            detect_nmdc_encoding: true,
            download_dir: String::new(),
            incomplete_dir: String::new(),
            incoming_mode: IncomingMode::Upnp,
            tcp_port: 3000,
            udp_port: 3000,
            tls_port: 3001,
            dht_port: 6250,
            external_ip: String::new(),
            external_ip6: String::new(),
            nmdc_ip64: false,
            nmdc_chat_only: false,
            bind_address: "0.0.0.0".to_string(),
            use_tls: true,
            require_tls: false,
            allow_private_peers: false,
            socks_enabled: false,
            socks_host: String::new(),
            socks_port: 1080,
            socks_user: String::new(),
            socks_password: String::new(),
            slots: 5,
            download_slots: 6,
            max_mcn_downloads: 2,
            max_mcn_uploads: 2,
            prefer_zstd: true,
            overlap_chunks: true,
            max_download_kibs: 0,
            max_upload_kibs: 0,
            hash_threads: 0, // 0 = auto (rayon default)
            hash_max_mibs: 0,
            watch_share: true,
            skiplist: vec![
                "*.~*".into(),
                "*.*~".into(),
                "*.dctmp".into(),
                "*.antifrag".into(),
            ],
            enable_dht: true,
            enable_geoip: true,
            auto_update_geoip: true,
            hublist_servers: DEFAULT_HUBLIST_SERVERS
                .iter()
                .map(|s| s.to_string())
                .collect(),
            dht_bootstrap_urls: DEFAULT_DHT_BOOTSTRAP_URLS
                .iter()
                .map(|s| s.to_string())
                .collect(),
            geoip_urls: DEFAULT_GEOIP_URLS.iter().map(|s| s.to_string()).collect(),
            external_ip_v4_urls: DEFAULT_EXTERNAL_IP_V4_URLS
                .iter()
                .map(|s| s.to_string())
                .collect(),
            external_ip_v6_urls: DEFAULT_EXTERNAL_IP_V6_URLS
                .iter()
                .map(|s| s.to_string())
                .collect(),
            max_queued_protocol_bytes: 16 * 1024 * 1024,
            max_concurrent_connections: 512,
            max_udp_packet_bytes: 8192,
            dark_theme: true,
            compact_ui: false,
            minimize_to_tray: true,
            show_hub_images: true,
            auto_user_avatars: true,
            ui_scale_percent: 100,
            recent_hubs: Vec::new(),
            show_sidebar: true,
            show_transfer_dock: false,
            transfer_dock_height: 136,
            transfer_dock_eta: true,
            transfer_dock_size: true,
            auto_search_alternatives: true,
            auto_search_interval_secs: 120,
            alt_limit_enabled: false,
            alt_limit_start_hour: 9,
            alt_limit_end_hour: 23,
            alt_download_kibs: 0,
            alt_upload_kibs: 0,
            share_refresh_minutes: 60,
            ip_filter_rules: Vec::new(),
            adl_rules: Vec::new(),
            reopen_hubs_on_start: true,
            last_open_hubs: Vec::new(),
            notify_on_pm: true,
            notify_on_download: true,
            user_col_share: true,
            user_col_country: true,
            user_col_ip: true,
            user_col_client: true,
            user_col_description: false,
            proxy_enabled: false,
            proxy_host: String::new(),
            proxy_port: 1080,
            proxy_user: String::new(),
            proxy_pass: String::new(),
        };
        cfg.randomize_ports();
        cfg
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct AdlRuleRecord {
    pub name: String,
    pub pattern: String,
    pub is_regex: bool,
    pub min_size: Option<u64>,
    pub max_size: Option<u64>,
    pub target_folder: String,
    pub enabled: bool,
}

impl AppConfig {
    /// Picks four distinct random high ports in `15000..=45000` for TCP, UDP, TLS, and DHT.
    pub fn randomize_ports(&mut self) {
        const MIN: u16 = 15_000;
        const SPAN: u32 = 30_001; // 15000..=45000
        let mut picked = [0u16; 4];
        let mut idx = 0;
        while idx < picked.len() {
            let bytes = Pid::generate().0;
            for chunk in bytes.0.as_chunks::<2>().0 {
                if idx >= picked.len() {
                    break;
                }
                let raw = u16::from_le_bytes([chunk[0], chunk[1]]);
                let candidate = MIN + (u32::from(raw) % SPAN) as u16;
                if !picked[..idx].contains(&candidate) {
                    picked[idx] = candidate;
                    idx += 1;
                }
            }
        }
        self.tcp_port = picked[0];
        self.udp_port = picked[1];
        self.tls_port = picked[2];
        self.dht_port = picked[3];
    }

    pub fn load_or_default(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), StorageError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = toml::to_string_pretty(self)?;
        std::fs::write(path, text)?;
        Ok(())
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FavoriteHub {
    pub name: String,
    pub address: String,
    pub failover_addresses: Vec<String>,
    pub description: String,
    pub nick: String,
    pub password: String,
    pub user_description: String,
    pub encoding: String,
    pub auto_connect: bool,
    pub share_profile: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FavoriteUser {
    pub cid: String,
    pub nick: String,
    pub hub_url: String,
    pub grant_slot: bool,
    pub description: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct FavoritesFile {
    pub hubs: Vec<FavoriteHub>,
    pub users: Vec<FavoriteUser>,
}

impl FavoritesFile {
    pub fn load_or_default(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).unwrap_or_default(),
            Err(_) => Self::default(),
        }
    }

    pub fn save(&self, path: &Path) -> Result<(), StorageError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let text = toml::to_string_pretty(self)?;
        std::fs::write(path, text)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn randomize_ports_picks_distinct_high_ports() {
        let mut cfg = AppConfig::default();
        cfg.randomize_ports();
        let ports = [cfg.tcp_port, cfg.udp_port, cfg.tls_port, cfg.dht_port];
        for p in ports {
            assert!((15_000..=45_000).contains(&p), "port {p} out of range");
        }
        let uniq: std::collections::HashSet<u16> = ports.into_iter().collect();
        assert_eq!(uniq.len(), 4);
    }
}

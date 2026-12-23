//! Strongly-typed TOML configuration with refreshed JSON/XML hublists,
//! AUTO NMDC UTF-8/CP1251 encoding, and full 16-page settings schema.

use crate::StorageError;
use dc_proto::Pid;
use serde::{Deserialize, Serialize};
use std::path::Path;

/// Refreshed, live-verified public DC hublists (JSON first for rich metadata, TLS URLs, and encoding).
pub const DEFAULT_HUBLIST_SERVERS: &[&str] = &[
    "https://www.te-home.net/?do=hublist&get=hublist.json.bz2",
    "https://dchublist.biz/?do=hublist&get=hublist.json.bz2",
    "https://dchublist.org/hublist.xml.bz2",
    "https://dchublist.org/adchublist.xml.bz2",
    "https://dcnf.github.io/Hublist/hublist.xml.bz2",
    "https://hublist.pwiam.com/hublist.xml.bz2",
    "https://hublist.eu/hublist.xml.bz2",
    "https://dchublist.ru/hublist.xml.bz2",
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
    pub config_version: u32,

    // Personal info
    pub nick: String,
    pub alt_nick: String,
    pub description: String,
    pub email: String,
    pub upload_speed: String,
    pub line_speed_mbps: String,
    pub away_message: String,
    pub away_enabled: bool,
    pub pid: String,
    pub default_nmdc_encoding: String,

    // Directories
    pub download_dir: String,
    pub incomplete_dir: String,

    // Connectivity & ports
    pub auto_detect_connection: bool,
    pub incoming_mode: IncomingMode,
    pub tcp_port: u16,
    pub udp_port: u16,
    pub tls_port: u16,
    pub dht_port: u16,
    pub external_ip: String,
    pub external_ip6: String,
    pub no_ip_override: bool,
    pub bind_address: String,
    pub http_proxy: String,
    pub use_tls: bool,
    pub require_tls: bool,
    pub allow_private_peers: bool,

    // SOCKS5 proxy
    pub socks_enabled: bool,
    pub socks_host: String,
    pub socks_port: u16,
    pub socks_user: String,
    pub socks_password: String,

    // Transfers & bandwidth limiting
    pub slots: u32,
    pub download_slots: u32,
    pub max_mcn_downloads: u32,
    pub max_mcn_uploads: u32,
    pub prefer_zstd: bool,
    pub overlap_chunks: bool,
    pub max_download_kibs: u64,
    pub max_upload_kibs: u64,
    pub throttle_enabled: bool,
    pub alt_download_kibs: u64,
    pub alt_upload_kibs: u64,
    pub schedule_enabled: bool,
    pub schedule_start_hour: u8,
    pub schedule_end_hour: u8,
    pub minislot_size_kib: u32,
    pub autoslot_speed_kibs: u32,

    // Downloads & Queue
    pub dont_dl_already_shared: bool,
    pub keep_filelists: bool,
    pub segmented_downloads: bool,
    pub auto_search_alt: bool,
    pub auto_search_interval_sec: u32,
    pub autodrop_enabled: bool,
    pub autodrop_speed_bps: u64,
    pub sfv_check: bool,

    // Share & hasher
    pub hash_threads: usize,
    pub hash_max_mibs: u64,
    pub watch_share: bool,
    pub auto_refresh_on_start: bool,
    pub refresh_interval_min: u32,
    pub share_hidden: bool,
    pub share_zero_byte: bool,
    pub min_share_file_bytes: u64,
    pub max_share_file_bytes: u64,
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

    // Appearance, Chat & Windows
    pub dark_theme: bool,
    pub theme_mode: String, // "dark" | "light" | "classic"
    pub ui_scale: f32,
    pub chat_font_size: f32,
    pub timestamp_format: String,
    pub show_timestamps: bool,
    pub show_joins: bool,
    pub ignore_hub_pms: bool,
    pub ignore_bot_pms: bool,
    pub highlight_mentions: bool,
    pub highlight_keywords: String,
    pub show_country_in_chat: bool,
    pub show_ip_in_chat: bool,
    pub show_bottom_transfers: bool,
    pub transfers_dock_height: f32,
    pub transfer_columns: Vec<String>,
    pub confirm_hub_close: bool,
    pub open_system_log_on_start: bool,
    pub open_favorites_on_start: bool,
    pub max_chat_lines: usize,

    // History & Logging
    pub log_main_chat: bool,
    pub log_pm: bool,
    pub log_downloads: bool,
    pub log_uploads: bool,
    pub log_system: bool,
    pub history_lines_on_open: usize,

    // Advanced & Hardening
    pub enable_sudp: bool,
    pub enable_hbri: bool,
    pub enable_ccpm: bool,
    pub reconnect_delay_sec: u32,
    pub max_queued_protocol_bytes: usize,
    pub max_concurrent_connections: usize,
    pub max_udp_packet_bytes: usize,
    pub ip_filter_rules: Vec<(String, String)>,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            config_version: 2,
            nick: "FrostDCUser".to_string(),
            alt_nick: "FrostDCUser_".to_string(),
            description: "FrostDC".to_string(),
            email: String::new(),
            upload_speed: "100".to_string(),
            line_speed_mbps: "100".to_string(),
            away_message: "Отошёл. Оставьте сообщение, отвечу позже.".to_string(),
            away_enabled: false,
            pid: Pid::generate().to_base32(),
            default_nmdc_encoding: "AUTO".to_string(),
            download_dir: String::new(),
            incomplete_dir: String::new(),
            auto_detect_connection: true,
            incoming_mode: IncomingMode::Upnp,
            tcp_port: 3000,
            udp_port: 3000,
            tls_port: 3001,
            dht_port: 6250,
            external_ip: String::new(),
            external_ip6: String::new(),
            no_ip_override: false,
            bind_address: "0.0.0.0".to_string(),
            http_proxy: String::new(),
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
            throttle_enabled: false,
            alt_download_kibs: 0,
            alt_upload_kibs: 0,
            schedule_enabled: false,
            schedule_start_hour: 9,
            schedule_end_hour: 23,
            minislot_size_kib: 64,
            autoslot_speed_kibs: 0,
            dont_dl_already_shared: false,
            keep_filelists: false,
            segmented_downloads: true,
            auto_search_alt: true,
            auto_search_interval_sec: 120,
            autodrop_enabled: true,
            autodrop_speed_bps: 1024,
            sfv_check: true,
            hash_threads: 0,
            hash_max_mibs: 0,
            watch_share: true,
            auto_refresh_on_start: true,
            refresh_interval_min: 60,
            share_hidden: false,
            share_zero_byte: false,
            min_share_file_bytes: 0,
            max_share_file_bytes: 0,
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
            dark_theme: true,
            theme_mode: "dark".to_string(),
            ui_scale: 1.0,
            chat_font_size: 13.5,
            timestamp_format: "%H:%M:%S".to_string(),
            show_timestamps: true,
            show_joins: false,
            ignore_hub_pms: false,
            ignore_bot_pms: false,
            highlight_mentions: true,
            highlight_keywords: String::new(),
            show_country_in_chat: true,
            show_ip_in_chat: false,
            show_bottom_transfers: true,
            transfers_dock_height: 195.0,
            transfer_columns: [
                "file",
                "path",
                "status",
                "user",
                "hub",
                "remaining",
                "speed",
                "transferred",
                "size",
                "cipher",
                "ip",
                "country",
            ]
            .iter()
            .map(|s| (*s).to_string())
            .collect(),
            confirm_hub_close: false,
            open_system_log_on_start: true,
            open_favorites_on_start: false,
            max_chat_lines: 2000,
            log_main_chat: false,
            log_pm: false,
            log_downloads: false,
            log_uploads: false,
            log_system: true,
            history_lines_on_open: 25,
            enable_sudp: true,
            enable_hbri: true,
            enable_ccpm: true,
            reconnect_delay_sec: 15,
            max_queued_protocol_bytes: 16 * 1024 * 1024,
            max_concurrent_connections: 512,
            max_udp_packet_bytes: 8192,
            ip_filter_rules: Vec::new(),
        }
    }
}

impl AppConfig {
    pub fn load_or_default(path: &Path) -> Self {
        match std::fs::read_to_string(path) {
            Ok(text) => {
                let mut cfg: Self = toml::from_str(&text).unwrap_or_default();
                if cfg.config_version < 2 {
                    cfg.config_version = 2;
                    if cfg.default_nmdc_encoding.eq_ignore_ascii_case("UTF-8") {
                        cfg.default_nmdc_encoding = "AUTO".to_string();
                    }
                    // Prepend rich JSON hublist endpoints if missing.
                    for url in DEFAULT_HUBLIST_SERVERS.iter().take(2).rev() {
                        if !cfg.hublist_servers.iter().any(|u| u == url) {
                            cfg.hublist_servers.insert(0, (*url).to_string());
                        }
                    }
                }
                if cfg.theme_mode.is_empty() {
                    cfg.theme_mode = if cfg.dark_theme {
                        "dark".into()
                    } else {
                        "light".into()
                    };
                }
                if cfg.transfers_dock_height < 95.0 {
                    cfg.transfers_dock_height = 195.0;
                }
                if cfg.transfer_columns.is_empty() {
                    cfg.transfer_columns = Self::default().transfer_columns;
                }
                cfg
            }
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

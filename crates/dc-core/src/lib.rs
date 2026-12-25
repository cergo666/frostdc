//! Async Tokio Direct Connect engine (`dc-core`):
//! NMDC/ADC/ADCS hubs, P2P transfers (TLS, `ZST1`, `MCN1`, `PFSR`, `OverlapChunks`),
//! StrongDC++ DHT (`dht.hublist.eu`), GeoLite2 `.mmdb` IPv4/IPv6 GeoIP, Hublists, UPnP/SOCKS5, and hardening.

pub mod connectivity;
pub mod dht;
pub mod engine;
pub mod geoip;
pub mod hub;
pub mod hublist;
pub mod ipfilter;
mod nmdc_ccpm;
mod nmdc_fdcx;
pub use nmdc_fdcx::{FdcxHubWallet, FdcxWallet};
mod nmdc_nat;
mod nmdc_search;
mod nmdc_zlib;
pub mod rate_limit;
pub mod search;
pub mod segments;
pub mod tls;
pub mod transfer;

pub use dc_storage::{
    DEFAULT_DHT_BOOTSTRAP_URLS, DEFAULT_EXTERNAL_IP_V4_URLS, DEFAULT_EXTERNAL_IP_V6_URLS,
    DEFAULT_GEOIP_URLS, DEFAULT_HUBLIST_SERVERS,
};
pub use engine::{
    ChatMessage, DcEngine, DcEngineHandle, EngineEvent, EngineSnapshot, HubSnapshot, OnlineUser,
    SearchSpyEntry, TransferSnapshot,
};
pub use geoip::{CountryInfo, GeoIpService};
pub use hublist::PublicHubEntry;
pub use ipfilter::IpFilter;
pub use search::{apply_adl_rules, AdlSearchRule, SearchQuery, SearchResultItem};
pub use segments::{SegmentAssignment, SegmentCoordinator};
pub use tls::TlsMaterial;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum CoreError {
    #[error("protocol error: {0}")]
    Proto(#[from] dc_proto::ProtoError),
    #[error("storage error: {0}")]
    Storage(#[from] dc_storage::StorageError),
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("HTTP error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("TLS error: {0}")]
    Tls(String),
    #[error("GeoIP error: {0}")]
    GeoIp(String),
    #[error("hublist error: {0}")]
    Hublist(String),
    #[error("hub error: {0}")]
    Hub(String),
    #[error("transfer error: {0}")]
    Transfer(String),
    #[error("Уже запрошено подключение к участнику NMDC")]
    NmdcPeerBusy,
    #[error("connectivity error: {0}")]
    Connectivity(String),
}

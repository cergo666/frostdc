//! Top-level async `DcEngine` coordinating hubs, DHT, GeoIP, Hublists, Storage, Indexer, and Transfers.

use crate::connectivity::discover_external_ip;
use crate::dht::{spawn_dht, DhtHandle};
use crate::geoip::GeoIpService;
use crate::hub::{spawn_hub, HubCommand, HubConfig};
use crate::hublist::{fetch_hublists, PublicHubEntry};
use crate::ipfilter::IpFilter;
use crate::search::{SearchQuery, SearchResultItem};
use crate::tls::TlsMaterial;
use crate::transfer::{build_own_filelist, TransferConfig, TransferManager};
use crate::CoreError;
use chrono::Utc;
use dc_proto::{Cid, MagnetLink, Pid};
use dc_storage::config::FavoritesFile;
use dc_storage::{
    import_legacy_xml, AppConfig, AppPaths, DirectoryNode, FavoriteHub, FileListFormat,
    FinishedTransfer, HashProgress, MigrationReport, QueueItemRecord, ShareIndexer, Storage,
};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::Path;
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::{broadcast, mpsc};
use tracing::{info, warn};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct OnlineUser {
    pub nick: String,
    pub cid: String,
    pub sid: Option<String>,
    pub description: String,
    #[serde(default)]
    pub client: String,
    #[serde(default)]
    pub connection: String,
    #[serde(default)]
    pub email: String,
    #[serde(default)]
    pub peer_tls: bool,
    pub share_bytes: u64,
    pub slots: u32,
    pub ip: String,
    pub country: String,
    pub flag: String,
    pub is_op: bool,
    pub is_bot: bool,
    #[serde(default)]
    pub avatar_tth: String,
    #[serde(default)]
    pub fdcx: Option<crate::FdcxWallet>,
    #[serde(default)]
    pub tcp_active: Option<bool>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChatMessage {
    pub hub_url: String,
    pub from: String,
    pub to: Option<String>,
    pub text: String,
    pub timestamp: i64,
    pub is_pm: bool,
    #[serde(default)]
    pub outgoing: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TransferSnapshot {
    pub tth: String,
    pub file_name: String,
    pub peer_nick: String,
    pub direction: String,
    pub size: u64,
    pub done_bytes: u64,
    pub speed_bps: u64,
    pub segments: usize,
    pub flags: String, // e.g. "TLS ZST1 MCN1"
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HubUserCommand {
    pub label: String,
    pub prompts: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HubSnapshot {
    pub url: String,
    pub name: String,
    pub status: String,
    pub connected: bool,
    pub users: Vec<OnlineUser>,
    pub messages: Vec<ChatMessage>,
    #[serde(default)]
    pub commands: Vec<HubUserCommand>,
    #[serde(default)]
    pub image_url: String,
    #[serde(default)]
    pub topic: String,
    #[serde(default)]
    pub avatar_extension: bool,
    #[serde(default)]
    pub nmdc_tls: bool,
    #[serde(default)]
    pub fdcx: Option<crate::FdcxHubWallet>,
    #[serde(default)]
    pub diagnostics: Vec<String>,
}

fn push_hub_diagnostic(hub: &mut HubSnapshot, message: &str) {
    if hub.diagnostics.len() >= 128 {
        hub.diagnostics.remove(0);
    }
    hub.diagnostics.push(format!(
        "{}  {message}",
        chrono::Local::now().format("%H:%M:%S")
    ));
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SearchSpyEntry {
    pub query: String,
    pub is_tth: bool,
    pub hub_url: String,
    pub count: u64,
    pub last_seen: String,
    pub last_seen_ts: i64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct EngineSnapshot {
    pub nick: String,
    pub cid: String,
    pub external_ip: String,
    #[serde(default)]
    pub upnp_status: String,
    #[serde(default)]
    pub active_mode: bool,
    pub keyprint: String,
    pub hubs: Vec<HubSnapshot>,
    pub public_hubs: Vec<PublicHubEntry>,
    pub search_results: Vec<SearchResultItem>,
    #[serde(default)]
    pub search_spy: Vec<SearchSpyEntry>,
    pub queue: Vec<QueueItemRecord>,
    pub transfers: Vec<TransferSnapshot>,
    pub share_files: u64,
    pub share_bytes: u64,
    pub hash_progress: HashProgress,
    pub dht_nodes: usize,
    pub geoip_loaded: bool,
    pub config: AppConfig,
    pub favorites: Vec<FavoriteHub>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum EngineEvent {
    HubStatus {
        hub_url: String,
        status: String,
        connected: bool,
    },
    FdcxHubWallet {
        hub_url: String,
        wallet: Option<crate::FdcxHubWallet>,
    },
    HubTopic {
        hub_url: String,
        topic: String,
    },
    HubImage {
        hub_url: String,
        url: String,
        preferred: bool,
    },
    NmdcFeatures {
        hub_url: String,
        avatar: bool,
        tls: bool,
    },
    HubName {
        hub_url: String,
        name: String,
    },
    Chat(ChatMessage),
    UsersUpdated {
        hub_url: String,
        users: Vec<OnlineUser>,
    },
    UserCommands {
        hub_url: String,
        commands: Vec<HubUserCommand>,
    },
    SearchResult(SearchResultItem),
    IncomingSearch {
        hub_url: String,
        query: String,
        is_tth: bool,
    },
    Log(String),
    HubDiagnostic {
        hub_url: String,
        message: String,
    },
}

fn queue_source(result: &SearchResultItem) -> Option<dc_storage::QueueSourceRecord> {
    if result.is_dir || result.nick.is_empty() || result.source_kind != "Hub" {
        return None;
    }
    let hub_url = dc_proto::HubUrl::parse(&result.hub_url).ok()?;
    let tth = result
        .tth
        .as_deref()?
        .parse::<dc_proto::TthValue>()
        .ok()?
        .to_base32();
    let cid = if hub_url.protocol.is_adc() {
        if result.cid.is_empty() {
            result.nick.clone()
        } else {
            result.cid.clone()
        }
    } else {
        Cid::from_nmdc_nick(&result.nick, &result.hub_url).to_base32()
    };
    Some(dc_storage::QueueSourceRecord {
        tth,
        cid,
        nick: result.nick.clone(),
        hub_url: result.hub_url.clone(),
    })
}

fn valid_download_component(component: &str) -> bool {
    if component.is_empty()
        || component.ends_with(['.', ' '])
        || component.contains(['/', '\\', ':', '\0', '<', '>', '"', '|', '?', '*'])
        || component.chars().any(|character| character.is_control())
    {
        return false;
    }
    let stem = component
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    !matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) && !stem
        .strip_prefix("COM")
        .or_else(|| stem.strip_prefix("LPT"))
        .is_some_and(|suffix| {
            suffix.chars().count() == 1
                && suffix
                    .chars()
                    .all(|c| matches!(c, '1'..='9' | '¹' | '²' | '³'))
        })
}

fn read_avatar(path: &Path) -> Option<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(64 * 1024 + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (!bytes.is_empty() && bytes.len() <= 64 * 1024).then_some(bytes)
}

fn write_avatar(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    let temporary = path.with_extension(format!("{}.tmp", Pid::generate().to_base32()));
    let result = std::fs::write(&temporary, bytes).and_then(|_| std::fs::rename(&temporary, path));
    if result.is_err() {
        let _ = std::fs::remove_file(temporary);
    }
    result
}

struct EngineState {
    config: AppConfig,
    favorites: FavoritesFile,
    hubs: HashMap<String, HubSnapshot>,
    hub_txs: HashMap<String, mpsc::Sender<HubCommand>>,
    public_hubs: Vec<PublicHubEntry>,
    search_results: Vec<SearchResultItem>,
    search_spy: Vec<SearchSpyEntry>,
    search_spy_paused: bool,
    filelists: HashMap<String, DirectoryNode>,
    filelist_sources: HashMap<String, (String, String)>,
    external_ip: String,
    upnp_status: String,
}

#[derive(Clone)]
pub struct DcEngineHandle {
    paths: AppPaths,
    storage: Storage,
    indexer: Arc<ShareIndexer>,
    geoip: GeoIpService,
    tls: TlsMaterial,
    transfers: TransferManager,
    ip_filter: Arc<RwLock<IpFilter>>,
    dht: Arc<RwLock<Option<DhtHandle>>>,
    state: Arc<RwLock<EngineState>>,
    hash_progress: Arc<RwLock<HashProgress>>,
    events: broadcast::Sender<EngineEvent>,
    queue_task: Arc<RwLock<Option<tokio::task::AbortHandle>>>,
    upnp_task: Arc<RwLock<Option<tokio::task::AbortHandle>>>,
    upnp_ports: Arc<RwLock<(u16, u16, u16, u16)>>,
    nmdc_udp: Arc<RwLock<Option<crate::nmdc_search::NmdcUdpSearch>>>,
}

pub struct DcEngine {
    handle: DcEngineHandle,
}

impl DcEngine {
    pub async fn start(paths: AppPaths) -> Result<Self, CoreError> {
        paths.ensure_dirs()?;
        let mut config = AppConfig::load_or_default(&paths.config_file);
        if config.download_dir.is_empty() {
            config.download_dir = paths.downloads_dir.to_string_lossy().into_owned();
        }
        if config.incomplete_dir.is_empty() {
            config.incomplete_dir = paths.incomplete_dir.to_string_lossy().into_owned();
        }
        let favorites = FavoritesFile::load_or_default(&paths.favorites_file);
        let storage = Storage::open(&paths.hash_db_path)?;
        let tls = TlsMaterial::load_or_generate(&paths.certs_dir)?;
        let geoip = GeoIpService::new(paths.geoip_db_path.clone());
        let indexer = Arc::new(ShareIndexer::new(storage.clone()));
        let (events, _) = broadcast::channel(512);
        let hash_progress = Arc::new(RwLock::new(HashProgress::default()));

        let pid = Pid::from_str(&config.pid).unwrap_or_else(|_| Pid::generate());
        let my_cid = pid.to_cid();
        let ip_filter = Arc::new(RwLock::new(IpFilter::new()));
        reload_ip_filter(&ip_filter, &config.ip_filter_rules);
        let (init_dl, init_ul) = effective_bandwidth_limits(&config);
        let transfers = TransferManager::new(TransferConfig {
            my_cid,
            nick: config.nick.clone(),
            storage: storage.clone(),
            indexer: indexer.clone(),
            tls: tls.clone(),
            ip_filter: ip_filter.clone(),
            filelists_dir: paths.filelists_dir.clone(),
            tcp_port: config.tcp_port,
            tls_port: config.tls_port,
            max_connections: config.max_concurrent_connections,
            max_download_kibs: init_dl,
            max_upload_kibs: init_ul,
        });
        let avatar_path = paths.config_dir.join("profile-avatar.png");
        transfers.set_profile_avatar(
            read_avatar(&avatar_path).filter(|bytes| bytes.starts_with(b"\x89PNG\r\n\x1a\n")),
        );
        transfers.set_fdcx_address(&config.fdcx_address);
        transfers.set_upload_slots(config.slots);
        let bind = if config.nmdc_ip64 && matches!(config.bind_address.as_str(), "0.0.0.0" | "") {
            "::"
        } else {
            &config.bind_address
        };
        let (tcp_bound, tls_bound) = transfers.start_listeners(bind).await;
        if matches!(config.incoming_mode, dc_storage::IncomingMode::Direct) {
            if let Ok(ip) = config.external_ip.parse::<std::net::Ipv4Addr>() {
                let address = |port: u16| std::net::SocketAddr::from((ip, port));
                transfers.set_nmdc_endpoints(false, tcp_bound.map(address), tls_bound.map(address));
            }
        }

        let nmdc_udp = if matches!(config.incoming_mode, dc_storage::IncomingMode::Passive) {
            None
        } else {
            crate::nmdc_search::NmdcUdpSearch::bind(
                bind,
                config.udp_port,
                config.allow_private_peers,
                events.clone(),
            )
            .await
            .ok()
        };
        if matches!(config.incoming_mode, dc_storage::IncomingMode::Direct) {
            if let (Some(udp), Ok(ip)) =
                (&nmdc_udp, config.external_ip.parse::<std::net::Ipv4Addr>())
            {
                udp.advertise(std::net::SocketAddr::from((ip, udp.port())));
            }
        }

        if config.nmdc_ip64
            && !matches!(config.incoming_mode, dc_storage::IncomingMode::Passive)
            && bind.parse::<std::net::Ipv6Addr>().is_ok()
        {
            if let Ok(ip) = config.external_ip6.trim().parse::<std::net::Ipv6Addr>() {
                if config.allow_private_peers
                    || !crate::rate_limit::is_private_or_local_ip(ip.into())
                {
                    let address = |port: u16| std::net::SocketAddr::from((ip, port));
                    transfers.set_nmdc_endpoints(
                        true,
                        tcp_bound.map(address),
                        tls_bound.map(address),
                    );
                    if let Some(udp) = &nmdc_udp {
                        udp.advertise(address(udp.port()));
                    }
                }
            }
        }

        let state = Arc::new(RwLock::new(EngineState {
            external_ip: config.external_ip.clone(),
            config: config.clone(),
            favorites: favorites.clone(),
            hubs: HashMap::new(),
            hub_txs: HashMap::new(),
            public_hubs: std::fs::read(paths.hublists_dir.join("catalog.json"))
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or_default(),
            search_results: Vec::new(),
            search_spy: Vec::new(),
            search_spy_paused: false,
            filelists: HashMap::new(),
            filelist_sources: HashMap::new(),
            upnp_status: String::new(),
        }));

        let dht_holder = Arc::new(RwLock::new(None));
        let handle = DcEngineHandle {
            paths,
            storage: storage.clone(),
            indexer,
            geoip: geoip.clone(),
            tls,
            transfers,
            ip_filter,
            dht: dht_holder.clone(),
            state: state.clone(),
            hash_progress,
            events: events.clone(),
            queue_task: Default::default(),
            upnp_task: Default::default(),
            upnp_ports: Default::default(),
            nmdc_udp: Arc::new(RwLock::new(nmdc_udp)),
        };

        // Spawn event aggregator to keep in-memory snapshots updated.
        let mut rx = events.subscribe();
        let st_agg = state.clone();
        let source_storage = storage.clone();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(EngineEvent::HubStatus {
                        hub_url,
                        status,
                        connected,
                    }) => {
                        let mut st = st_agg.write();
                        let Some(h) = st.hubs.get_mut(&hub_url) else {
                            continue;
                        };
                        push_hub_diagnostic(h, &status);
                        h.status = status;
                        h.connected = connected;
                        if !connected {
                            h.commands.clear();
                            h.users.clear();
                        }
                    }
                    Ok(EngineEvent::UserCommands { hub_url, commands }) => {
                        if let Some(h) = st_agg.write().hubs.get_mut(&hub_url) {
                            h.commands = commands;
                        }
                    }
                    Ok(EngineEvent::HubTopic { hub_url, topic }) => {
                        if let Some(h) = st_agg.write().hubs.get_mut(&hub_url) {
                            h.topic = topic;
                        }
                    }
                    Ok(EngineEvent::HubImage {
                        hub_url,
                        url,
                        preferred,
                    }) => {
                        if let Some(h) = st_agg.write().hubs.get_mut(&hub_url) {
                            if preferred || h.image_url.is_empty() {
                                h.image_url = url;
                            }
                        }
                    }
                    Ok(EngineEvent::NmdcFeatures {
                        hub_url,
                        avatar,
                        tls,
                    }) => {
                        if let Some(h) = st_agg.write().hubs.get_mut(&hub_url) {
                            h.avatar_extension = avatar;
                            h.nmdc_tls = tls;
                        }
                    }
                    Ok(EngineEvent::HubName { hub_url, name }) => {
                        if let Some(h) = st_agg.write().hubs.get_mut(&hub_url) {
                            h.name = name;
                        }
                    }
                    Ok(EngineEvent::Chat(msg)) => {
                        let save = {
                            let state = st_agg.read();
                            if msg.is_pm {
                                state.config.log_private_chats
                            } else {
                                state.config.log_public_chats
                            }
                        };
                        if save {
                            let _ = source_storage.record_chat_history(
                                &msg.hub_url,
                                &dc_storage::ChatHistoryRecord {
                                    from: msg.from.clone(),
                                    to: msg.to.clone(),
                                    text: msg.text.clone(),
                                    timestamp: msg.timestamp,
                                    private: msg.is_pm,
                                    outgoing: msg.outgoing,
                                },
                            );
                        }
                        let mut st = st_agg.write();
                        if let Some(h) = st.hubs.get_mut(&msg.hub_url) {
                            if h.messages.len() > 2000 {
                                h.messages.drain(..500);
                            }
                            h.messages.push(msg);
                        }
                    }
                    Ok(EngineEvent::UsersUpdated { hub_url, users }) => {
                        if let Some(h) = st_agg.write().hubs.get_mut(&hub_url) {
                            h.users = users;
                        }
                    }
                    Ok(EngineEvent::SearchResult(item)) => {
                        if let Some(source) = queue_source(&item) {
                            let _ = source_storage.add_queue_source(&source);
                        }

                        let mut st = st_agg.write();
                        if st.search_results.len() < 10_000 {
                            st.search_results.push(item);
                        }
                    }
                    Ok(EngineEvent::IncomingSearch {
                        hub_url,
                        query,
                        is_tth,
                    }) => {
                        let mut st = st_agg.write();
                        if !st.search_spy_paused {
                            let now_str = chrono::Local::now().format("%H:%M:%S").to_string();
                            let now_ts = chrono::Utc::now().timestamp();
                            record_search_spy(
                                &mut st.search_spy,
                                hub_url,
                                query,
                                is_tth,
                                now_str,
                                now_ts,
                            );
                        }
                    }
                    Ok(EngineEvent::FdcxHubWallet { hub_url, wallet }) => {
                        if let Some(hub) = st_agg.write().hubs.get_mut(&hub_url) {
                            hub.fdcx = wallet;
                        }
                    }
                    Ok(EngineEvent::HubDiagnostic { hub_url, message }) => {
                        if let Some(hub) = st_agg.write().hubs.get_mut(&hub_url) {
                            push_hub_diagnostic(hub, &message);
                        }
                    }
                    Ok(EngineEvent::Log(_)) => {}
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });

        // Background DHT startup
        if config.enable_dht {
            let pid = Pid::from_str(&config.pid).unwrap_or_else(|_| Pid::generate());
            let my_cid = pid.to_cid();
            let dht_key = Pid::generate().to_cid();
            let events_dht = events.clone();
            let on_source = Arc::new(move |_token: String, sources: Vec<dc_proto::DhtSource>| {
                for src in sources {
                    let _ = events_dht.send(EngineEvent::SearchResult(SearchResultItem {
                        nick: format!("DHT:{}", &src.cid.to_base32()[..8]),
                        cid: src.cid.to_base32(),
                        hub_url: "dht://".into(),
                        file_path: String::new(),
                        file_name: format!("DHT Source ({} B)", src.size),
                        size: src.size,
                        is_dir: false,
                        tth: None,
                        free_slots: 1,
                        total_slots: 1,
                        source_kind: "DHT".into(),
                    }));
                }
            });
            if let Some(dht) = spawn_dht(
                my_cid,
                dht_key,
                config.nick.clone(),
                config.dht_port,
                config.dht_bootstrap_urls.clone(),
                storage,
                on_source,
            )
            .await
            {
                *dht_holder.write() = Some(dht);
            }
        }

        // Background external IP discovery & periodic UPnP renewal (every 30 min)
        let h_net = handle.clone();
        let upnp_handle = tokio::spawn(async move {
            loop {
                h_net.apply_upnp_or_external_ip().await;
                if !matches!(
                    h_net.state.read().config.incoming_mode,
                    dc_storage::IncomingMode::Upnp
                ) {
                    break;
                }
                tokio::time::sleep(Duration::from_secs(1800)).await;
            }
        });
        *handle.upnp_task.write() = Some(upnp_handle.abort_handle());

        // Background GeoIP auto-update if missing
        if config.enable_geoip && config.auto_update_geoip && !geoip.is_loaded() {
            let geo_bg = geoip.clone();
            let urls = config.geoip_urls.clone();
            tokio::spawn(async move {
                match geo_bg.update_database(&urls).await {
                    Ok(sz) => info!("Downloaded GeoLite2-Country.mmdb ({sz} bytes)"),
                    Err(e) => warn!("GeoIP auto-update failed: {e}"),
                }
            });
        }

        // Auto-connect favorite hubs
        for fav in favorites.hubs.into_iter().filter(|h| h.auto_connect) {
            let _ = handle
                .connect_hub(&fav.address, fav.failover_addresses)
                .await;
        }

        let worker = handle.clone();
        let task = tokio::spawn(async move { worker.run_download_queue().await });
        *handle.queue_task.write() = Some(task.abort_handle());

        // Speed schedule & periodic share auto-refresh
        let sched_handle = handle.clone();
        tokio::spawn(async move {
            let mut last_refresh = std::time::Instant::now();
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(30)).await;
                let cfg = sched_handle.config();
                let (dl, ul) = effective_bandwidth_limits(&cfg);
                sched_handle.transfers.update_bandwidth_limits(dl, ul);
                if cfg.share_refresh_minutes > 0
                    && last_refresh.elapsed()
                        >= std::time::Duration::from_secs(u64::from(cfg.share_refresh_minutes) * 60)
                {
                    last_refresh = std::time::Instant::now();
                    sched_handle.refresh_share_async();
                }
            }
        });
        Ok(Self { handle })
    }

    pub fn handle(&self) -> DcEngineHandle {
        self.handle.clone()
    }
}

impl DcEngineHandle {
    pub fn subscribe(&self) -> broadcast::Receiver<EngineEvent> {
        self.events.subscribe()
    }

    pub fn paths(&self) -> &AppPaths {
        &self.paths
    }

    pub fn storage(&self) -> &Storage {
        &self.storage
    }

    pub fn geoip(&self) -> &GeoIpService {
        &self.geoip
    }

    pub fn transfer_manager(&self) -> &TransferManager {
        &self.transfers
    }

    pub fn finished_transfers(&self, limit: usize) -> Vec<FinishedTransfer> {
        self.storage
            .list_finished_transfers(limit)
            .unwrap_or_default()
    }

    pub fn loaded_filelists(&self) -> Vec<(String, DirectoryNode)> {
        self.state
            .read()
            .filelists
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect()
    }

    pub fn peer_filelist_label(hub: &str, nick: &str) -> String {
        format!("{nick} · {hub}")
    }

    async fn fetch_peer(
        &self,
        hub: &str,
        nick: &str,
        identifier: String,
    ) -> Result<Vec<u8>, CoreError> {
        let tx = self
            .state
            .read()
            .hub_txs
            .get(hub)
            .cloned()
            .ok_or_else(|| CoreError::Hub("Хаб отключён".into()))?;
        let (reply, result) = tokio::sync::oneshot::channel();
        tokio::time::timeout(std::time::Duration::from_secs(30), async {
            tx.send(HubCommand::Fetch {
                nick: nick.into(),
                identifier,
                download: None,
                reply,
            })
            .await
            .map_err(|_| CoreError::Hub("Хаб отключён".into()))?;
            result
                .await
                .map_err(|_| CoreError::Transfer("Соединение с участником прервано".into()))?
        })
        .await
        .map_err(|_| CoreError::Transfer("Участник не ответил за 30 секунд".into()))?
    }

    async fn run_download_queue(&self) {
        use std::time::{Duration, Instant};
        let mut retry = HashMap::new();
        let mut segment_fallback = std::collections::HashSet::new();
        let mut searched = HashMap::new();
        let mut next_search = Instant::now();
        loop {
            tokio::time::sleep(Duration::from_secs(2)).await;
            retry.retain(|_, deadline| *deadline > Instant::now());
            searched.retain(|_, deadline| *deadline > Instant::now());
            let Ok(queue) = self.storage.list_queue_items() else {
                continue;
            };
            segment_fallback.retain(|tth| queue.iter().any(|item| &item.tth == tth));
            let hubs: HashMap<_, _> = {
                let state = self.state.read();
                state
                    .hub_txs
                    .iter()
                    .filter(|(url, _)| state.hubs.get(*url).is_some_and(|hub| hub.connected))
                    .map(|(url, tx)| (url.clone(), tx.clone()))
                    .collect()
            };
            if hubs.is_empty() {
                continue;
            }
            for item in queue
                .into_iter()
                .filter(|item| item.priority > 0 && !Path::new(&item.target_path).exists())
            {
                let sources = self
                    .storage
                    .list_queue_sources(&item.tth)
                    .unwrap_or_default();
                let eligible: Vec<_> = sources
                    .into_iter()
                    .filter(|source| {
                        hubs.contains_key(&source.hub_url)
                            && !retry.contains_key(&(
                                item.tth.clone(),
                                source.hub_url.clone(),
                                source.nick.clone(),
                            ))
                    })
                    .collect();
                if item.size > crate::transfer::NMDC_SEGMENT_BYTES {
                    if let [first, second, ..] = eligible.as_slice() {
                        let both_nmdc = dc_proto::HubUrl::parse(&first.hub_url)
                            .is_ok_and(|u| !u.protocol.is_adc())
                            && dc_proto::HubUrl::parse(&second.hub_url)
                                .is_ok_and(|u| !u.protocol.is_adc());
                        let target = Path::new(&item.target_path);
                        let parent = target.parent().unwrap_or_else(|| Path::new("."));
                        let staged = parent.join(format!(".frostdc-{}.nmdc-part", item.tth));
                        if both_nmdc && !segment_fallback.contains(&item.tth) && !staged.exists() {
                            let sources = [
                                (first.clone(), hubs[&first.hub_url].clone()),
                                (second.clone(), hubs[&second.hub_url].clone()),
                            ];
                            self.transfers.report_nmdc_segments(
                                &item,
                                Some(format!("{}, {}", first.nick, second.nick)),
                            );
                            let download = self.transfers.download_nmdc_segments(&item, &sources);
                            tokio::pin!(download);
                            let result = loop {
                                tokio::select! {
                                    result = &mut download => break Some(result),
                                    _ = tokio::time::sleep(Duration::from_secs(1)) => {
                                        if matches!(self.storage.queue_item_enabled(&item.tth), Ok(false)) { break None; }
                                    }
                                }
                            };
                            self.transfers.report_nmdc_segments(&item, None);
                            if let Some(Err(error)) = result {
                                segment_fallback.insert(item.tth.clone());
                                let _ = self.events.send(EngineEvent::HubDiagnostic {
                                    hub_url: first.hub_url.clone(),
                                    message: error.to_string(),
                                });
                            }
                            break;
                        }
                    }
                }
                if let Some(source) = eligible.into_iter().next() {
                    let identifier = format!("TTH/{}", item.tth);
                    let key = (
                        item.tth.clone(),
                        source.hub_url.clone(),
                        source.nick.clone(),
                    );
                    let (reply, mut result) = tokio::sync::oneshot::channel();
                    let tx = &hubs[&source.hub_url];
                    let legacy_path = self
                        .state
                        .read()
                        .search_results
                        .iter()
                        .find(|result| {
                            result.hub_url == source.hub_url
                                && result.nick == source.nick
                                && result.tth.as_deref() == Some(&item.tth)
                        })
                        .map(|result| result.file_path.clone());
                    let scheduled = tx.try_send(HubCommand::Fetch {
                        nick: source.nick,
                        identifier,
                        download: Some(crate::transfer::NmdcDownload::Whole(item, legacy_path)),
                        reply,
                    });
                    if scheduled.is_ok() {
                        let completed = loop {
                            tokio::select! {
                                outcome = &mut result => break Some(outcome),
                                _ = tokio::time::sleep(Duration::from_secs(1)) => {
                                    if matches!(self.storage.queue_item_enabled(&key.0), Ok(false)) { break None; }
                                }
                            }
                        };
                        if completed.is_none() {
                            break;
                        }
                        if let Some(Ok(Err(error))) = completed {
                            if matches!(error, CoreError::NmdcPeerBusy) {
                                break;
                            }
                            let _ = self.events.send(EngineEvent::HubDiagnostic {
                                hub_url: source.hub_url,
                                message: error.to_string(),
                            });
                        }
                    }
                    retry.insert(key, Instant::now() + Duration::from_secs(90));
                    break;
                }
                let (auto_search, search_interval) = {
                    let st = self.state.read();
                    (
                        st.config.auto_search_alternatives,
                        st.config.auto_search_interval_secs.max(15),
                    )
                };
                if auto_search && next_search <= Instant::now() && !searched.contains_key(&item.tth)
                {
                    for tx in hubs.values() {
                        let _ = tx.try_send(HubCommand::Search {
                            text: String::new(),
                            tth: Some(item.tth.clone()),
                            token: String::new(),
                        });
                    }
                    next_search = Instant::now() + Duration::from_secs(8);
                    searched.insert(
                        item.tth,
                        Instant::now() + Duration::from_secs(search_interval),
                    );
                }
            }
        }
    }

    pub async fn fetch_peer_filelist(&self, hub: &str, nick: &str) -> Result<String, CoreError> {
        let bytes = self.fetch_peer(hub, nick, "files.xml.bz2".into()).await?;
        let label = Self::peer_filelist_label(hub, nick);
        let path = self.peer_filelist_path(hub, nick);
        let tree = tokio::task::spawn_blocking(move || -> Result<_, CoreError> {
            let tree = DirectoryNode::decode(&bytes, FileListFormat::Bz2)?;
            let temp = path.with_extension(format!("{}.tmp", Pid::generate().to_base32()));
            let saved = std::fs::write(&temp, &bytes).and_then(|_| std::fs::rename(&temp, &path));
            if let Err(error) = saved {
                let _ = std::fs::remove_file(&temp);
                return Err(error.into());
            }
            Ok(tree)
        })
        .await
        .map_err(|e| CoreError::Transfer(e.to_string()))??;
        let mut state = self.state.write();
        state.filelists.insert(label.clone(), tree);
        state
            .filelist_sources
            .insert(label.clone(), (hub.to_owned(), nick.to_owned()));
        Ok(label)
    }

    fn peer_filelist_path(&self, hub: &str, nick: &str) -> std::path::PathBuf {
        let id = Cid::from_nmdc_nick(nick, hub).to_base32();
        self.paths.filelists_dir.join(format!("{id}.xml.bz2"))
    }

    pub async fn browse_peer_filelist(&self, hub: &str, nick: &str) -> Result<String, CoreError> {
        let label = Self::peer_filelist_label(hub, nick);
        if self.state.read().filelists.contains_key(&label) {
            return Ok(label);
        }
        let path = self.peer_filelist_path(hub, nick);
        if path.is_file() {
            let cached = tokio::task::spawn_blocking(move || {
                let bytes = std::fs::read(path)?;
                DirectoryNode::decode(&bytes, FileListFormat::Bz2)
            })
            .await;
            if let Ok(Ok(tree)) = cached {
                let mut state = self.state.write();
                state.filelists.insert(label.clone(), tree);
                state
                    .filelist_sources
                    .insert(label.clone(), (hub.to_owned(), nick.to_owned()));
                return Ok(label);
            }
        }
        self.fetch_peer_filelist(hub, nick).await
    }

    pub async fn fetch_hub_image(&self, address: &str) -> Result<Vec<u8>, CoreError> {
        use std::net::IpAddr;
        let error = |message: &str| CoreError::Hublist(message.into());
        let mut current = address.to_owned();
        for _hop in 0..=3 {
            let url = reqwest::Url::parse(&current)
                .map_err(|_| error("Некорректный адрес изображения"))?;
            let host = url
                .host_str()
                .ok_or_else(|| error("Адрес изображения без хоста"))?
                .trim_matches(['[', ']'])
                .to_owned();
            if !matches!(url.scheme(), "http" | "https")
                || !url.username().is_empty()
                || url.password().is_some()
                || url.port().is_some_and(|port| {
                    !matches!((url.scheme(), port), ("http", 80) | ("https", 443))
                })
            {
                return Err(error("Недопустимый адрес изображения хаба"));
            }
            let port = url
                .port_or_known_default()
                .ok_or_else(|| error("Недопустимый порт изображения"))?;
            let addresses = tokio::time::timeout(
                std::time::Duration::from_secs(3),
                tokio::net::lookup_host((host.as_str(), port)),
            )
            .await
            .map_err(|_| error("Хост изображения не ответил"))??;
            let addresses: Vec<_> = addresses
                .filter(|addr| {
                    let ip = addr.ip().to_canonical();
                    !crate::rate_limit::is_private_or_local_ip(ip)
                        && !ip.is_multicast()
                        && match ip {
                            IpAddr::V4(ip) => !matches!(
                                ip.octets(),
                                [0, ..]
                                    | [100, 64..=127, ..]
                                    | [192, 0, 0, _]
                                    | [198, 18..=19, ..]
                                    | [240..=255, ..]
                            ),
                            IpAddr::V6(ip) => !ip.is_unicast_link_local(),
                        }
                })
                .collect();
            if addresses.is_empty() {
                return Err(error("Для изображения хаба нужен публичный адрес"));
            }
            let client = reqwest::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .resolve_to_addrs(&host, &addresses)
                .timeout(std::time::Duration::from_secs(8))
                .build()
                .map_err(|e| error(&e.to_string()))?;
            let mut response = client
                .get(url.clone())
                .send()
                .await
                .map_err(|e| error(&e.to_string()))?;
            if response.status().is_redirection() {
                let Some(loc) = response
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                else {
                    return Err(error("Пустое перенаправление изображения хаба"));
                };
                current = url
                    .join(loc)
                    .map_err(|_| error("Некорректное перенаправление изображения"))?
                    .to_string();
                continue;
            }
            response = response
                .error_for_status()
                .map_err(|e| error(&e.to_string()))?;
            const LIMIT: usize = 2 * 1024 * 1024;
            let mut data = Vec::new();
            while let Some(chunk) = response.chunk().await.map_err(|e| error(&e.to_string()))? {
                if data.len() + chunk.len() > LIMIT {
                    return Err(error("Изображение хаба больше 2 МиБ"));
                }
                data.extend_from_slice(&chunk);
            }
            return Ok(data);
        }
        Err(error("Слишком много перенаправлений изображения хаба"))
    }

    pub fn profile_avatar_path(&self) -> std::path::PathBuf {
        self.paths.config_dir.join("profile-avatar.png")
    }

    pub fn update_profile_avatar(&self, image: Option<Vec<u8>>) -> Result<(), CoreError> {
        let path = self.profile_avatar_path();
        if let Some(bytes) = &image {
            if bytes.len() > 64 * 1024 || !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
                return Err(CoreError::Transfer(
                    "Аватар должен быть PNG не больше 64 КиБ".into(),
                ));
            }
            write_avatar(&path, bytes)?;
        } else {
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
                Err(error) => return Err(error.into()),
            }
        }
        self.transfers.set_profile_avatar(image);
        Ok(())
    }

    pub fn cached_avatar_bytes(&self, hash: &str) -> Option<Vec<u8>> {
        let tth = hash.parse::<dc_proto::TthValue>().ok()?;
        let path = self.paths.data_dir.join("avatars").join(tth.to_base32());
        let cached = read_avatar(&path)?;
        (dc_proto::merkle::compute_subtree_root(&cached) == tth).then_some(cached)
    }

    pub async fn fetch_avatar(
        &self,
        hub: &str,
        nick: &str,
        hash: &str,
    ) -> Result<Vec<u8>, CoreError> {
        let tth = hash.parse::<dc_proto::TthValue>()?;
        let cache_dir = self.paths.data_dir.join("avatars");
        let path = cache_dir.join(tth.to_base32());
        if let Some(cached) = read_avatar(&path) {
            if dc_proto::merkle::compute_subtree_root(&cached) == tth {
                return Ok(cached);
            }
        }
        let bytes = self.fetch_peer(hub, nick, format!("TTH/{tth}")).await?;
        if dc_proto::merkle::compute_subtree_root(&bytes) != tth {
            return Err(CoreError::Transfer(
                "Контрольная сумма аватара не совпала".into(),
            ));
        }
        if std::fs::create_dir_all(&cache_dir).is_ok() && write_avatar(&path, &bytes).is_ok() {
            if let Ok(entries) = std::fs::read_dir(&cache_dir) {
                let mut files: Vec<_> = entries
                    .flatten()
                    .filter(|entry| {
                        entry
                            .file_name()
                            .to_str()
                            .is_some_and(|name| name.parse::<dc_proto::TthValue>().is_ok())
                    })
                    .filter_map(|entry| {
                        Some((entry.metadata().ok()?.modified().ok()?, entry.path()))
                    })
                    .collect();
                files.sort_unstable();
                let excess = files.len().saturating_sub(512);
                for (_, old) in files.into_iter().take(excess) {
                    let _ = std::fs::remove_file(old);
                }
            }
        }
        Ok(bytes)
    }

    pub fn preview_own_filelist(&self) -> Result<String, CoreError> {
        let tree = build_own_filelist(&self.storage)?;
        let label = "Моя шара".to_string();
        self.state.write().filelists.insert(label.clone(), tree);
        Ok(label)
    }

    pub fn open_local_filelist(&self, path: &Path) -> Result<String, CoreError> {
        let bytes = std::fs::read(path)?;
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "filelist".into());
        let fmt = FileListFormat::from_extension(&name);
        let tree = DirectoryNode::decode(&bytes, fmt)?;
        self.state.write().filelists.insert(name.clone(), tree);
        Ok(name)
    }

    pub fn snapshot(&self) -> EngineSnapshot {
        let st = self.state.read();
        let (share_files, share_bytes) = self.storage.share_stats().unwrap_or((0, 0));
        let queue = self.storage.list_queue_items().unwrap_or_default();
        let pid = Pid::from_str(&st.config.pid).unwrap_or_default();
        let dht_nodes = self
            .dht
            .read()
            .as_ref()
            .map(|d| d.node_count())
            .unwrap_or(0);
        EngineSnapshot {
            nick: st.config.nick.clone(),
            cid: pid.to_cid().to_base32(),
            external_ip: st.external_ip.clone(),
            upnp_status: st.upnp_status.clone(),
            active_mode: !matches!(st.config.incoming_mode, dc_storage::IncomingMode::Passive)
                && self.transfers.nmdc_endpoint(false, false).is_some(),
            keyprint: self.tls.keyprint.clone(),
            hubs: st.hubs.values().cloned().collect(),
            public_hubs: st.public_hubs.clone(),
            search_results: st.search_results.clone(),
            search_spy: st.search_spy.clone(),
            queue,
            transfers: self.transfers.active_snapshots(),
            share_files,
            share_bytes,
            hash_progress: self.hash_progress.read().clone(),
            dht_nodes,
            geoip_loaded: self.geoip.is_loaded(),
            config: st.config.clone(),
            favorites: st.favorites.hubs.clone(),
        }
    }

    pub async fn connect_hub(
        &self,
        url: &str,
        failover_urls: Vec<String>,
    ) -> Result<(), CoreError> {
        let trimmed = url.trim().to_string();
        dc_proto::HubUrl::parse(&trimmed)?;
        let mut st = self.state.write();
        let cfg = {
            if st
                .hub_txs
                .get(&trimmed)
                .is_some_and(|sender| !sender.is_closed())
            {
                return Ok(());
            }
            let (_, share_bytes) = self.storage.share_stats().unwrap_or((0, 0));
            let fav = st.favorites.hubs.iter().find(|f| f.address == trimmed);
            let catalog = st
                .public_hubs
                .iter()
                .find(|hub| hub.address == trimmed || hub.secure_address == trimmed);
            let pid = Pid::from_str(&st.config.pid).unwrap_or_else(|_| Pid::generate());
            let hub_cfg = HubConfig {
                udp_search: self.nmdc_udp.read().clone(),
                transfers: self.transfers.clone(),
                fdcx_relay: crate::nmdc_fdcx::relay_endpoint(&st.config.fdcx_relay),
                ip64: st.config.nmdc_ip64,
                chat_only: st.config.nmdc_chat_only,
                away: st.config.away,
                away_message: st.config.away_message.clone(),
                proxy: (st.config.proxy_enabled && !st.config.proxy_host.trim().is_empty()).then(
                    || crate::hub::Socks5Config {
                        host: st.config.proxy_host.trim().to_owned(),
                        port: st.config.proxy_port,
                        user: st.config.proxy_user.clone(),
                        pass: st.config.proxy_pass.clone(),
                    },
                ),
                url: trimmed.clone(),
                failover_urls,
                nick: fav
                    .filter(|f| !f.nick.is_empty())
                    .map(|f| f.nick.clone())
                    .unwrap_or_else(|| st.config.nick.clone()),
                password: fav.map(|f| f.password.clone()).unwrap_or_default(),
                description: fav
                    .filter(|f| !f.user_description.is_empty())
                    .map(|f| f.user_description.clone())
                    .unwrap_or_else(|| st.config.description.clone()),
                email: st.config.email.clone(),
                share_bytes,
                slots: st.config.slots,
                encoding: fav
                    .filter(|f| !f.encoding.is_empty())
                    .map(|f| f.encoding.clone())
                    .unwrap_or_else(|| {
                        let label = &st.config.default_nmdc_encoding;
                        if st.config.detect_nmdc_encoding && label.eq_ignore_ascii_case("UTF-8") {
                            catalog
                                .map(|hub| hub.encoding.trim())
                                .filter(|encoding| {
                                    !encoding.is_empty() && !encoding.eq_ignore_ascii_case("auto")
                                })
                                .map(|encoding| {
                                    dc_proto::NmdcEncoding::from_label(encoding)
                                        .label()
                                        .to_owned()
                                })
                                .unwrap_or_else(|| "auto".into())
                        } else {
                            label.clone()
                        }
                    }),
                pid,
                max_line_bytes: st.config.max_queued_protocol_bytes,
                allow_private_peers: st.config.allow_private_peers,
            };
            let history = if !st.hubs.contains_key(&trimmed)
                && (st.config.log_public_chats || st.config.log_private_chats)
            {
                self.storage
                    .chat_history(
                        &trimmed,
                        st.config.log_public_chats,
                        st.config.log_private_chats,
                    )
                    .unwrap_or_default()
                    .into_iter()
                    .map(|message| ChatMessage {
                        hub_url: trimmed.clone(),
                        from: message.from,
                        to: message.to,
                        text: message.text,
                        timestamp: message.timestamp,
                        is_pm: message.private,
                        outgoing: message.outgoing,
                    })
                    .collect()
            } else {
                Vec::new()
            };
            st.hubs
                .entry(trimmed.clone())
                .or_insert_with(|| HubSnapshot {
                    url: trimmed.clone(),
                    name: trimmed.clone(),
                    status: "Starting...".into(),
                    connected: false,
                    users: Vec::new(),
                    messages: history,
                    commands: Vec::new(),
                    image_url: String::new(),
                    topic: String::new(),
                    avatar_extension: false,
                    fdcx: None,
                    nmdc_tls: false,
                    diagnostics: Vec::new(),
                });
            hub_cfg
        };

        let dht_ref = self.dht.clone();
        let on_dht_peer = Arc::new(move |cid: Cid, ip: String, port: u16| {
            let dht_opt = dht_ref.read().clone();
            if let Some(dht) = dht_opt {
                tokio::spawn(async move {
                    dht.add_peer_node(cid, ip, port).await;
                });
            }
        });
        let tx = spawn_hub(
            cfg,
            self.tls.clone(),
            self.geoip.clone(),
            self.storage.clone(),
            self.indexer.clone(),
            self.events.clone(),
            on_dht_peer,
        );
        st.hub_txs.insert(trimmed.clone(), tx);
        if !st.config.last_open_hubs.contains(&trimmed) {
            st.config.last_open_hubs.push(trimmed);
            let _ = st.config.save(&self.paths.config_file);
        }
        Ok(())
    }

    pub async fn disconnect_hub(&self, url: &str) {
        let tx = {
            let mut state = self.state.write();
            state.hubs.remove(url);
            state.config.last_open_hubs.retain(|u| u != url);
            let _ = state.config.save(&self.paths.config_file);
            state.hub_txs.remove(url)
        };
        if let Some(tx) = tx {
            let _ = tx.send(HubCommand::Disconnect).await;
        }
    }

    pub async fn reconnect_saved_hubs(&self) {
        let (reopen, saved) = {
            let st = self.state.read();
            (
                st.config.reopen_hubs_on_start,
                st.config.last_open_hubs.clone(),
            )
        };
        if !reopen {
            return;
        }
        for url in saved {
            let _ = self.connect_hub(&url, Vec::new()).await;
        }
    }

    pub async fn request_hub_user_ips(&self, hub_url: &str) {
        let tx = self.state.read().hub_txs.get(hub_url).cloned();
        if let Some(tx) = tx {
            let _ = tx.send(HubCommand::RequestUserIps).await;
        }
    }

    pub async fn set_away(&self, away: bool, message: String) -> Result<(), CoreError> {
        let txs: Vec<_> = {
            let mut st = self.state.write();
            st.config.away = away;
            st.config.away_message = message.clone();
            st.config.save(&self.paths.config_file)?;
            st.hub_txs.values().cloned().collect()
        };
        for tx in txs {
            let _ = tx
                .send(HubCommand::SetAway {
                    away,
                    message: message.clone(),
                })
                .await;
        }
        Ok(())
    }

    pub async fn send_hub_message(&self, hub_url: &str, text: &str) -> Result<(), CoreError> {
        let tx = self.state.read().hub_txs.get(hub_url).cloned();
        if let Some(tx) = tx {
            let command = if let Some(nick) = text.strip_prefix("/nick ") {
                HubCommand::ChangeNick(nick.trim().to_owned())
            } else if let Some(nick) = text.strip_prefix("/kick ") {
                HubCommand::Kick(nick.trim().to_owned())
            } else if let Some(rest) = text.strip_prefix("/redirect ") {
                let mut parts = rest.splitn(3, ' ');
                let nick = parts.next().unwrap_or("").trim().to_owned();
                let address = parts.next().unwrap_or("").trim().to_owned();
                let reason = parts.next().unwrap_or("Redirected").trim().to_owned();
                HubCommand::Redirect {
                    nick,
                    address,
                    reason,
                }
            } else if let Some((target, message)) = text
                .strip_prefix("/mcto ")
                .and_then(|line| line.split_once(' '))
            {
                HubCommand::MainChatTo {
                    target: target.to_owned(),
                    message: message.to_owned(),
                }
            } else {
                HubCommand::Say(text.to_string())
            };
            tx.send(command)
                .await
                .map_err(|_| CoreError::Hub(format!("hub disconnected: {hub_url}")))
        } else {
            Err(CoreError::Hub(format!("hub not connected: {hub_url}")))
        }
    }

    pub async fn run_user_command(
        &self,
        hub: &str,
        nick: String,
        label: String,
        answers: Vec<String>,
    ) -> Result<(), CoreError> {
        let tx = self
            .state
            .read()
            .hub_txs
            .get(hub)
            .cloned()
            .ok_or_else(|| CoreError::Hub("Хаб отключён".into()))?;
        let (reply, result) = tokio::sync::oneshot::channel();
        tx.send(HubCommand::RunUserCommand {
            label,
            nick,
            answers,
            reply,
        })
        .await
        .map_err(|_| CoreError::Hub("Хаб отключён".into()))?;
        result
            .await
            .map_err(|_| CoreError::Hub("Хаб отключён".into()))?
    }

    pub async fn report_fdcx_tip(&self, hub: &str, txid: &str) -> Result<(), CoreError> {
        let tx = self
            .state
            .read()
            .hub_txs
            .get(hub)
            .cloned()
            .ok_or_else(|| CoreError::Hub("Хаб не подключён".into()))?;
        let (reply, result) = tokio::sync::oneshot::channel();
        tx.send(HubCommand::ReportFdcxTip {
            txid: txid.to_owned(),
            reply,
        })
        .await
        .map_err(|_| CoreError::Hub("Хаб отключён".into()))?;
        result
            .await
            .map_err(|_| CoreError::Hub("Хаб отключён".into()))?
    }

    pub async fn verify_fdcx_wallet(&self, hub: &str, target: &str) -> Result<String, CoreError> {
        let (tx, wallet, relay) = {
            let state = self.state.read();
            let tx = state
                .hub_txs
                .get(hub)
                .cloned()
                .ok_or_else(|| CoreError::Hub("Хаб не подключён".into()))?;
            let wallet = state
                .hubs
                .get(hub)
                .and_then(|hub| hub.users.iter().find(|user| user.nick == target))
                .and_then(|user| user.fdcx.clone())
                .ok_or_else(|| CoreError::Hub("Участник не объявил адрес FDCX".into()))?;
            (tx, wallet, !state.config.fdcx_relay.is_empty())
        };
        let (reply, result) = tokio::sync::oneshot::channel();
        tx.send(HubCommand::Fetch {
            nick: target.to_owned(),
            identifier: String::new(),
            download: Some(crate::transfer::NmdcDownload::Wallet(wallet.clone())),
            reply,
        })
        .await
        .map_err(|_| CoreError::Hub("Хаб отключён".into()))?;
        let direct = tokio::time::timeout(std::time::Duration::from_secs(30), result)
            .await
            .map_err(|_| {
                CoreError::Transfer("Участник не подтвердил адрес FDCX за 30 секунд".into())
            })
            .and_then(|result| {
                result.map_err(|_| CoreError::Transfer("Проверка адреса FDCX прервана".into()))
            })
            .and_then(|result| result.map(|_| ()));
        if let Err(error) = direct {
            if !relay {
                return Err(error);
            }
            let (reply, result) = tokio::sync::oneshot::channel();
            tx.send(HubCommand::VerifyFdcxRelay {
                nick: target.to_owned(),
                expected: wallet.clone(),
                reply,
            })
            .await
            .map_err(|_| CoreError::Hub("Хаб отключён".into()))?;
            tokio::time::timeout(std::time::Duration::from_secs(15), result)
                .await
                .map_err(|_| {
                    CoreError::Transfer(
                        "Проверка адреса FDCX через ретранслятор не завершилась".into(),
                    )
                })?
                .map_err(|_| CoreError::Transfer("Проверка адреса FDCX прервана".into()))??;
        }
        Ok(wallet.address)
    }

    pub async fn open_nmdc_private_channel(
        &self,
        hub: &str,
        target: &str,
    ) -> Result<(), CoreError> {
        let tx = self
            .state
            .read()
            .hub_txs
            .get(hub)
            .cloned()
            .ok_or_else(|| CoreError::Hub("Хаб не подключён".into()))?;
        let (reply, result) = tokio::sync::oneshot::channel();
        tx.send(HubCommand::OpenPrivateChannel {
            target: target.to_string(),
            reply,
        })
        .await
        .map_err(|_| CoreError::Hub("Хаб отключён".into()))?;
        result
            .await
            .map_err(|_| CoreError::Hub("Хаб отключён".into()))?
    }

    pub async fn send_pm(
        &self,
        hub_url: &str,
        target: &str,
        message: &str,
    ) -> Result<(), CoreError> {
        let tx = self.state.read().hub_txs.get(hub_url).cloned();
        if let Some(tx) = tx {
            tx.send(HubCommand::PrivateMessage {
                target: target.to_string(),
                message: message.to_string(),
            })
            .await
            .map_err(|_| CoreError::Hub(format!("hub disconnected: {hub_url}")))
        } else {
            Err(CoreError::Hub(format!("hub not connected: {hub_url}")))
        }
    }

    pub async fn probe_nmdc_ports(&self, hub: &str) -> Result<(), CoreError> {
        let tx = self
            .state
            .read()
            .hub_txs
            .get(hub)
            .cloned()
            .ok_or_else(|| CoreError::Hub("Хаб не подключён".into()))?;
        let (reply, result) = tokio::sync::oneshot::channel();
        tx.send(HubCommand::CheckPorts { reply })
            .await
            .map_err(|_| CoreError::Hub("Хаб отключён".into()))?;
        tokio::time::timeout(std::time::Duration::from_secs(5), result)
            .await
            .map_err(|_| CoreError::Hub("Хаб не готов к проверке портов".into()))?
            .map_err(|_| CoreError::Hub("Хаб отключён".into()))?
    }

    pub async fn search(&self, query: SearchQuery) {
        self.search_on_hub(query, None).await;
    }

    pub async fn search_on_hub(&self, query: SearchQuery, hub: Option<&str>) {
        let token = if query.token.is_empty() {
            format!("{}", Utc::now().timestamp_millis())
        } else {
            query.token.clone()
        };
        let txs: Vec<mpsc::Sender<HubCommand>> = self
            .state
            .read()
            .hub_txs
            .iter()
            .filter(|(url, _)| hub.is_none_or(|selected| selected == url.as_str()))
            .map(|(_, sender)| sender.clone())
            .collect();
        for tx in txs {
            let _ = tx
                .send(HubCommand::Search {
                    text: query.text.clone(),
                    tth: query.tth.clone(),
                    token: token.clone(),
                })
                .await;
        }
        if let Some(tth) = query.tth.filter(|_| hub.is_none()) {
            let dht_opt = self.dht.read().clone();
            if let Some(dht) = dht_opt {
                dht.find_file(tth, token).await;
            }
        }
    }

    pub fn clear_search_results(&self) {
        self.state.write().search_results.clear();
    }

    pub fn clear_search_spy(&self) {
        self.state.write().search_spy.clear();
    }

    pub fn set_search_spy_paused(&self, paused: bool) {
        self.state.write().search_spy_paused = paused;
    }

    pub fn search_spy_paused(&self) -> bool {
        self.state.read().search_spy_paused
    }

    pub async fn add_magnet_from_chat(
        &self,
        hub: &str,
        peer: &str,
        uri: &str,
    ) -> Result<bool, CoreError> {
        let link = MagnetLink::parse(uri)?;
        let hash = link.tth.to_base32();
        let direct = if !peer.is_empty()
            && link
                .size
                .is_some_and(|size| (1..=crate::nmdc_ccpm::MAX_ATTACHMENT).contains(&size))
        {
            let tx = self.state.read().hub_txs.get(hub).cloned();
            if let Some(tx) = tx {
                let (reply, result) = tokio::sync::oneshot::channel();
                if tx
                    .send(HubCommand::FetchCcpmAttachment {
                        target: peer.to_owned(),
                        hash: hash.clone(),
                        reply,
                    })
                    .await
                    .is_ok()
                {
                    tokio::time::timeout(std::time::Duration::from_secs(30), result)
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .and_then(Result::ok)
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        let Some(data) = direct else {
            self.add_magnet(uri).await?;
            return Ok(false);
        };
        let name = link
            .name
            .filter(|name| valid_download_component(name))
            .unwrap_or_else(|| format!("{hash}.bin"));
        let directory = std::path::PathBuf::from(&self.state.read().config.download_dir);
        tokio::fs::create_dir_all(&directory).await?;
        let path = directory.join(name);
        let staged = directory.join(format!(
            ".frostdc-{}.ccpm-part",
            Pid::generate().to_base32()
        ));
        use tokio::io::AsyncWriteExt;
        let mut file = tokio::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&staged)
            .await?;
        let published = async {
            file.write_all(&data).await?;
            file.sync_all().await?;
            drop(file);
            tokio::fs::hard_link(&staged, &path).await
        }
        .await;
        let _ = tokio::fs::remove_file(staged).await;
        published?;
        self.storage.record_finished_transfer(&FinishedTransfer {
            id: 0,
            direction: "download".into(),
            tth: Some(hash),
            path: path.to_string_lossy().into_owned(),
            size: data.len() as u64,
            peer_nick: Some(peer.to_owned()),
            hub_url: Some(hub.to_owned()),
            finished_at: chrono::Utc::now().timestamp(),
        })?;
        Ok(true)
    }

    pub async fn add_magnet(&self, uri: &str) -> Result<MagnetLink, CoreError> {
        let m = MagnetLink::parse(uri)?;
        let file_name = m
            .name
            .clone()
            .unwrap_or_else(|| format!("{}.bin", m.tth.to_base32()));
        self.add_queue_item(&m.tth.to_base32(), &file_name, m.size.unwrap_or(0))?;
        self.search(SearchQuery {
            tth: Some(m.tth.to_base32()),
            ..Default::default()
        })
        .await;
        Ok(m)
    }

    pub fn add_queue_item(&self, tth: &str, file_name: &str, size: u64) -> Result<(), CoreError> {
        let download_dir = self.state.read().config.download_dir.clone();
        self.add_queue_item_in(tth, file_name, size, Path::new(&download_dir))
    }

    pub fn add_queue_item_in(
        &self,
        tth: &str,
        file_name: &str,
        size: u64,
        directory: &Path,
    ) -> Result<(), CoreError> {
        if !valid_download_component(file_name) || size > i64::MAX as u64 {
            return Err(CoreError::Transfer(
                "Недопустимое имя или размер файла загрузки".into(),
            ));
        }
        let tth = dc_proto::TthValue::from_str(tth)?.to_base32();
        let target_path = directory.join(file_name);
        let temp_path =
            Path::new(&self.state.read().config.incomplete_dir).join(format!("{tth}.dctmp"));
        self.storage.insert_queue_item(&QueueItemRecord {
            tth: tth.clone(),
            target_path: target_path.to_string_lossy().into_owned(),
            temp_path: temp_path.to_string_lossy().into_owned(),
            size,
            priority: 3,
            added_at: Utc::now().timestamp(),
            completed_segments: Vec::new(),
        })?;
        let sources: Vec<_> = self
            .state
            .read()
            .search_results
            .iter()
            .filter(|result| result.tth.as_deref() == Some(tth.as_str()))
            .filter_map(queue_source)
            .collect();
        for source in sources {
            self.storage.add_queue_source(&source)?;
        }
        Ok(())
    }

    pub fn queue_filelist_entry(
        &self,
        list: &str,
        tth: &str,
        name: &str,
        size: u64,
        directory: Option<&Path>,
    ) -> Result<(), CoreError> {
        if let Some(directory) = directory {
            self.add_queue_item_in(tth, name, size, directory)?;
        } else {
            self.add_queue_item(tth, name, size)?;
        }
        let source = self.state.read().filelist_sources.get(list).cloned();
        if let Some((hub_url, nick)) = source {
            let tth = tth.parse::<dc_proto::TthValue>()?.to_base32();
            self.storage
                .add_queue_source(&dc_storage::QueueSourceRecord {
                    tth,
                    cid: Cid::from_nmdc_nick(&nick, &hub_url).to_base32(),
                    nick,
                    hub_url,
                })?;
        }
        Ok(())
    }

    pub fn queue_filelist_tree(&self, list: &str, directory: &DirectoryNode) -> (usize, usize) {
        let base = std::path::PathBuf::from(&self.state.read().config.download_dir);
        let mut pending = vec![(directory, base)];
        let mut queued = 0;
        let mut skipped = 0;
        while let Some((directory, mut path)) = pending.pop() {
            if directory.name != "/" {
                if !valid_download_component(&directory.name) {
                    skipped += directory.total_files();
                    continue;
                }
                path.push(&directory.name);
            }
            for file in &directory.files {
                if self
                    .queue_filelist_entry(list, &file.tth, &file.name, file.size, Some(&path))
                    .is_ok()
                {
                    queued += 1;
                } else {
                    skipped += 1;
                }
            }
            pending.extend(
                directory
                    .dirs
                    .iter()
                    .map(|directory| (directory, path.clone())),
            );
        }
        (queued, skipped)
    }

    pub fn remove_queue_item(&self, tth: &str) -> Result<usize, CoreError> {
        Ok(self.storage.remove_queue_item(tth)?)
    }

    pub fn add_share_dir(&self, virtual_name: &str, real_path: &str) -> Result<(), CoreError> {
        self.storage
            .add_share_root("default", virtual_name, real_path)?;
        Ok(())
    }

    pub fn remove_share_dir(&self, real_path: &str) -> Result<usize, CoreError> {
        Ok(self.storage.remove_share_root(real_path)?)
    }

    pub fn refresh_share_async(&self) {
        let indexer = self.indexer.clone();
        let skiplist = self.state.read().config.skiplist.clone();
        let progress = self.hash_progress.clone();
        std::thread::spawn(move || {
            let _ = indexer.refresh_all(&skiplist, Some(progress));
        });
    }

    pub fn add_temp_chat_share(&self, path: &Path, hub_url: &str) -> Result<MagnetLink, CoreError> {
        let entry = self
            .indexer
            .add_temp_share(path, Some(hub_url.to_string()), Some(86_400))?;
        let tth = dc_proto::Hash192::from_str(&entry.tth)?;
        Ok(MagnetLink::new(
            tth,
            Some(entry.size),
            Some(entry.file_name),
        ))
    }

    pub async fn refresh_hublists(&self) -> (usize, Vec<String>) {
        self.refresh_catalog_source(None).await
    }

    pub async fn refresh_catalog_source(&self, source: Option<usize>) -> (usize, Vec<String>) {
        let configured = self.state.read().config.hublist_servers.clone();
        let urls = match source {
            Some(index) => match configured.get(index) {
                Some(url) => vec![url.clone()],
                None => return (0, vec!["Источник каталога больше не настроен".to_owned()]),
            },
            None => configured,
        };
        let (mut entries, mut errors) = fetch_hublists(&urls).await;
        let count = entries.len();
        if count > 0 {
            let mut state = self.state.write();
            if source.is_some() {
                let displayed_addresses: std::collections::HashSet<_> = entries
                    .iter()
                    .map(|entry| entry.address.to_ascii_lowercase())
                    .collect();
                entries.extend(
                    state
                        .public_hubs
                        .iter()
                        .filter(|entry| {
                            entry.source_url != urls[0]
                                && !displayed_addresses
                                    .contains(&entry.address.to_ascii_lowercase())
                        })
                        .cloned(),
                );
                entries.sort_by(|a, b| b.users.cmp(&a.users).then_with(|| a.name.cmp(&b.name)));
            }
            let path = self.paths.hublists_dir.join("catalog.json");
            match serde_json::to_vec(&entries) {
                Ok(data) => {
                    let temporary = path.with_extension("tmp");
                    if let Err(error) = std::fs::write(&temporary, data)
                        .and_then(|()| std::fs::rename(temporary, path))
                    {
                        errors.push(format!("Не удалось сохранить каталог: {error}"));
                    }
                }
                Err(error) => errors.push(error.to_string()),
            }
            state.public_hubs = entries;
        }
        (count, errors)
    }

    pub async fn update_geoip(&self) -> Result<usize, CoreError> {
        let urls = self.state.read().config.geoip_urls.clone();
        self.geoip.update_database(&urls).await
    }

    pub fn add_favorite_hub(&self, hub: FavoriteHub) -> Result<(), CoreError> {
        let mut st = self.state.write();
        if !st.favorites.hubs.iter().any(|h| h.address == hub.address) {
            let mut favorites = st.favorites.clone();
            favorites.hubs.push(hub);
            favorites.save(&self.paths.favorites_file)?;
            st.favorites = favorites;
        }
        Ok(())
    }

    pub fn favorite_users(&self) -> Vec<dc_storage::FavoriteUser> {
        self.state.read().favorites.users.clone()
    }

    pub fn toggle_favorite_user(&self, hub: &str, user: &OnlineUser) -> Result<(), CoreError> {
        let mut state = self.state.write();
        let mut favorites = state.favorites.clone();
        if let Some(index) = favorites.users.iter().position(|f| {
            f.hub_url == hub
                && if f.cid.is_empty() {
                    f.nick == user.nick
                } else {
                    f.cid == user.cid
                }
        }) {
            favorites.users.remove(index);
        } else {
            favorites.users.push(dc_storage::FavoriteUser {
                nick: user.nick.clone(),
                cid: user.cid.clone(),
                hub_url: hub.to_owned(),
                ..Default::default()
            });
        }
        favorites.save(&self.paths.favorites_file)?;
        state.favorites = favorites;
        Ok(())
    }

    pub fn grant_upload_slot(&self, user: &OnlineUser) -> Result<(), CoreError> {
        let ip = user
            .ip
            .parse::<std::net::IpAddr>()
            .map_err(|_| CoreError::Transfer("Хаб не сообщил IP участника".into()))?;
        let identity = if user.sid.is_some() {
            if user.cid.is_empty() {
                return Err(CoreError::Transfer("Хаб не сообщил CID участника".into()));
            }
            format!("adc:{}:{ip}", user.cid)
        } else {
            format!("nmdc:{}:{ip}", user.nick)
        };
        self.transfers.grant_upload_slot(identity);
        Ok(())
    }

    pub fn config(&self) -> AppConfig {
        self.state.read().config.clone()
    }

    pub fn update_favorite_hub(
        &self,
        original: &str,
        updated: FavoriteHub,
    ) -> Result<(), CoreError> {
        dc_proto::HubUrl::parse(&updated.address)?;
        for address in &updated.failover_addresses {
            dc_proto::HubUrl::parse(address)?;
        }
        let mut state = self.state.write();
        let mut favorites = state.favorites.clone();
        let index = favorites
            .hubs
            .iter()
            .position(|hub| hub.address == original)
            .ok_or_else(|| CoreError::Hub("Хаб удалён из избранного".into()))?;
        if favorites
            .hubs
            .iter()
            .enumerate()
            .any(|(i, hub)| i != index && hub.address == updated.address)
        {
            return Err(CoreError::Hub("Этот адрес уже есть в избранном".into()));
        }
        favorites.hubs[index] = updated;
        favorites.save(&self.paths.favorites_file)?;
        state.favorites = favorites;
        Ok(())
    }

    pub fn remove_favorite_hub(&self, address: &str) -> Result<(), CoreError> {
        let mut state = self.state.write();
        let mut favorites = state.favorites.clone();
        favorites.hubs.retain(|hub| hub.address != address);
        favorites.save(&self.paths.favorites_file)?;
        state.favorites = favorites;
        Ok(())
    }

    pub fn save_config(&self, config: AppConfig) -> Result<(), CoreError> {
        if !config.fdcx_address.is_empty()
            && crate::nmdc_fdcx::address_network(&config.fdcx_address).is_none()
        {
            return Err(CoreError::Hub("Некорректный адрес FDCX".into()));
        }
        if !config.fdcx_relay.is_empty()
            && crate::nmdc_fdcx::relay_endpoint(&config.fdcx_relay).is_none()
        {
            return Err(CoreError::Hub(
                "Адрес ретранслятора FDCX должен использовать NMDCS с отпечатком SHA256".into(),
            ));
        }
        let mut state = self.state.write();
        config.save(&self.paths.config_file)?;
        self.transfers.set_fdcx_address(&config.fdcx_address);
        let (dl, ul) = effective_bandwidth_limits(&config);
        self.transfers.update_bandwidth_limits(dl, ul);
        reload_ip_filter(&self.ip_filter, &config.ip_filter_rules);
        self.transfers.set_upload_slots(config.slots);
        state.config = config;
        Ok(())
    }

    pub fn migrate_legacy(&self, legacy_dir: &Path) -> Result<MigrationReport, CoreError> {
        let mut guard = self.state.write();
        let st = &mut *guard;
        let report =
            import_legacy_xml(legacy_dir, &mut st.config, &mut st.favorites, &self.storage)?;
        st.config.save(&self.paths.config_file)?;
        st.favorites.save(&self.paths.favorites_file)?;
        Ok(report)
    }

    pub async fn reapply_network_ports(&self) -> String {
        let old_ports = *self.upnp_ports.read();
        if old_ports != (0, 0, 0, 0) {
            let _ = tokio::time::timeout(
                Duration::from_secs(3),
                crate::connectivity::unmap_upnp_ports(
                    old_ports.0,
                    old_ports.1,
                    old_ports.2,
                    old_ports.3,
                ),
            )
            .await;
            *self.upnp_ports.write() = (0, 0, 0, 0);
        }

        let cfg = self.state.read().config.clone();
        let bind = if cfg.nmdc_ip64 && matches!(cfg.bind_address.as_str(), "0.0.0.0" | "") {
            "::"
        } else {
            &cfg.bind_address
        };

        self.transfers.set_nmdc_endpoints(false, None, None);
        self.transfers.set_nmdc_endpoints(true, None, None);
        self.transfers.set_ports(cfg.tcp_port, cfg.tls_port);
        let (tcp_bound, tls_bound) = self.transfers.start_listeners(bind).await;

        if matches!(cfg.incoming_mode, dc_storage::IncomingMode::Passive) {
            if let Some(udp) = self.nmdc_udp.read().as_ref() {
                udp.clear_advertised();
            }
        } else {
            let existing_udp = self.nmdc_udp.read().clone();
            if let Some(udp) = existing_udp {
                let _ = udp
                    .rebind(bind, cfg.udp_port, cfg.allow_private_peers)
                    .await;
            } else if let Ok(udp) = crate::nmdc_search::NmdcUdpSearch::bind(
                bind,
                cfg.udp_port,
                cfg.allow_private_peers,
                self.events.clone(),
            )
            .await
            {
                *self.nmdc_udp.write() = Some(udp);
            }
        }

        if matches!(cfg.incoming_mode, dc_storage::IncomingMode::Direct) {
            if let Ok(ip) = cfg.external_ip.parse::<std::net::Ipv4Addr>() {
                let address = |port: u16| std::net::SocketAddr::from((ip, port));
                self.transfers.set_nmdc_endpoints(
                    false,
                    tcp_bound.map(address),
                    tls_bound.map(address),
                );
                if let Some(udp) = self.nmdc_udp.read().as_ref() {
                    udp.advertise(address(udp.port()));
                }
            }
        }

        let status = self.apply_upnp_or_external_ip().await;
        let txs: Vec<_> = self.state.read().hub_txs.values().cloned().collect();
        for tx in txs {
            let _ = tx
                .send(HubCommand::SetAway {
                    away: cfg.away,
                    message: cfg.away_message.clone(),
                })
                .await;
        }
        status
    }

    async fn apply_upnp_or_external_ip(&self) -> String {
        let cfg = self.state.read().config.clone();
        if !matches!(cfg.incoming_mode, dc_storage::IncomingMode::Upnp) {
            if self.state.read().external_ip.is_empty() {
                if let Some(ip) = discover_external_ip(&cfg.external_ip_v4_urls).await {
                    self.state.write().external_ip = ip.to_string();
                }
            }
            let status = if matches!(cfg.incoming_mode, dc_storage::IncomingMode::Direct) {
                format!(
                    "Прямое соединение (TCP:{}, TLS:{}, UDP:{})",
                    *self.transfers.tcp_port.read(),
                    *self.transfers.tls_port.read(),
                    self.nmdc_udp.read().as_ref().map_or(0, |u| u.port()),
                )
            } else {
                "Пассивный режим".to_owned()
            };
            self.state.write().upnp_status = status.clone();
            return status;
        }

        let tcp_p = *self.transfers.tcp_port.read();
        let tls_p = *self.transfers.tls_port.read();
        let udp_p = self.nmdc_udp.read().as_ref().map_or(0, |udp| udp.port());
        let dht_p = if cfg.enable_dht { cfg.dht_port } else { 0 };
        let res = crate::connectivity::map_upnp_ports(tcp_p, tls_p, udp_p, dht_p).await;
        let mut ext_ip = res.external_ip;
        if ext_ip.is_none_or(|ip| !ip.is_ipv4() || crate::rate_limit::is_private_or_local_ip(ip)) {
            if let Some(ip) = discover_external_ip(&cfg.external_ip_v4_urls).await {
                ext_ip = Some(ip);
            }
        }
        if let Some(ip) = ext_ip {
            let mapped = |label| {
                res.mapped_ports
                    .iter()
                    .find(|(kind, _)| kind == label)
                    .map(|(_, port)| std::net::SocketAddr::new(ip, *port))
            };
            if ip.is_ipv4() && !crate::rate_limit::is_private_or_local_ip(ip) {
                if let (Some(udp), Some(address)) = (self.nmdc_udp.read().as_ref(), mapped("UDP")) {
                    udp.advertise(address);
                }
                self.transfers.set_nmdc_endpoints(
                    false,
                    mapped("TCP").filter(|_| tcp_p != 0),
                    mapped("TLS").filter(|_| tls_p != 0),
                );
            }
            self.state.write().external_ip = ip.to_string();
        }
        let status = if !res.mapped_ports.is_empty() {
            *self.upnp_ports.write() = (tcp_p, tls_p, udp_p, dht_p);
            let summary = res
                .mapped_ports
                .iter()
                .map(|(k, p)| format!("{k}:{p}"))
                .collect::<Vec<_>>()
                .join(", ");
            let now = chrono::Local::now().format("%H:%M");
            if res.errors.is_empty() {
                format!("UPnP: {summary} (обновлено {now})")
            } else {
                format!("UPnP: {summary} · ошибки: {}", res.errors.join("; "))
            }
        } else if let Some(err) = res.errors.first() {
            format!("UPnP: {err}")
        } else {
            "UPnP: порты не настроены".to_owned()
        };
        self.state.write().upnp_status = status.clone();
        status
    }

    pub async fn shutdown(&self) {
        let udp_opt = self.nmdc_udp.read().clone();
        if let Some(udp) = udp_opt {
            udp.stop();
        }
        if let Some(task) = self.queue_task.write().take() {
            task.abort();
        }
        if let Some(task) = self.upnp_task.write().take() {
            task.abort();
        }
        let (tcp_p, tls_p, udp_p, dht_p) = *self.upnp_ports.read();
        if tcp_p != 0 || tls_p != 0 || udp_p != 0 || dht_p != 0 {
            let _ = tokio::time::timeout(
                Duration::from_secs(3),
                crate::connectivity::unmap_upnp_ports(tcp_p, tls_p, udp_p, dht_p),
            )
            .await;
        }
        let txs: Vec<mpsc::Sender<HubCommand>> = self
            .state
            .write()
            .hub_txs
            .drain()
            .map(|(_, tx)| tx)
            .collect();
        for tx in txs {
            let _ = tx.send(HubCommand::Disconnect).await;
        }
        let dht_opt = self.dht.write().take();
        if let Some(dht) = dht_opt {
            dht.shutdown().await;
        }
    }
}

fn effective_bandwidth_limits(cfg: &AppConfig) -> (u64, u64) {
    if !cfg.alt_limit_enabled {
        return (cfg.max_download_kibs, cfg.max_upload_kibs);
    }
    use chrono::Timelike;
    let hour = chrono::Local::now().hour() as u8;
    let start = cfg.alt_limit_start_hour % 24;
    let end = cfg.alt_limit_end_hour % 24;
    let active = if start <= end {
        hour >= start && hour < end
    } else {
        hour >= start || hour < end
    };
    if active {
        (cfg.alt_download_kibs, cfg.alt_upload_kibs)
    } else {
        (cfg.max_download_kibs, cfg.max_upload_kibs)
    }
}

fn reload_ip_filter(ip_filter: &Arc<RwLock<IpFilter>>, rules: &[String]) {
    let mut guard = ip_filter.write();
    guard.clear();
    for cidr in rules {
        guard.add_cidr(cidr, "User rule");
    }
}

fn record_search_spy(
    entries: &mut Vec<SearchSpyEntry>,
    hub_url: String,
    query: String,
    is_tth: bool,
    now_str: String,
    now_ts: i64,
) {
    let existing = if is_tth {
        entries.iter_mut().find(|e| e.is_tth && e.query == query)
    } else {
        entries
            .iter_mut()
            .find(|e| !e.is_tth && e.query.eq_ignore_ascii_case(&query))
    };
    if let Some(entry) = existing {
        entry.count = entry.count.saturating_add(1);
        entry.hub_url = hub_url;
        entry.last_seen = now_str;
        entry.last_seen_ts = now_ts;
        return;
    }
    if entries.len() >= 500 {
        if let Some((oldest_idx, _)) = entries
            .iter()
            .enumerate()
            .min_by_key(|(_, e)| e.last_seen_ts)
        {
            entries.swap_remove(oldest_idx);
        }
    }
    entries.push(SearchSpyEntry {
        query,
        is_tth,
        hub_url,
        count: 1,
        last_seen: now_str,
        last_seen_ts: now_ts,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_spy_deduplicates_and_caps_at_500() {
        let mut entries = Vec::new();
        record_search_spy(
            &mut entries,
            "dchub://a:411".into(),
            "Ubuntu".into(),
            false,
            "12:00:00".into(),
            100,
        );
        record_search_spy(
            &mut entries,
            "dchub://b:411".into(),
            "ubuntu".into(),
            false,
            "12:00:05".into(),
            105,
        );
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].count, 2);
        assert_eq!(entries[0].hub_url, "dchub://b:411");
        assert_eq!(entries[0].last_seen_ts, 105);

        for i in 0..520 {
            record_search_spy(
                &mut entries,
                "dchub://a:411".into(),
                format!("query-{i}"),
                false,
                "12:01:00".into(),
                200 + i as i64,
            );
        }
        assert_eq!(entries.len(), 500);
        assert!(!entries.iter().any(|e| e.last_seen_ts == 105));
    }
}

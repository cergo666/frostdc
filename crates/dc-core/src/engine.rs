//! Top-level async `DcEngine` coordinating hubs, DHT, GeoIP, Hublists, Storage, Indexer, and Transfers.

use crate::connectivity::{discover_external_ip, map_upnp_ports};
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
use tokio::sync::{broadcast, mpsc};
use tracing::{info, warn};

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct OnlineUser {
    pub nick: String,
    pub cid: String,
    pub sid: Option<String>,
    pub description: String,
    pub client: String,
    pub connection: String,
    pub email: String,
    pub share_bytes: u64,
    pub slots: u32,
    pub ip: String,
    pub country: String,
    pub country_name: String,
    pub flag: String,
    pub is_op: bool,
    pub is_bot: bool,
    pub is_active: bool,
    pub is_tls: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChatMessage {
    pub hub_url: String,
    pub from: String,
    pub to: Option<String>,
    pub text: String,
    pub timestamp: i64,
    pub is_pm: bool,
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
pub struct HubSnapshot {
    pub url: String,
    pub name: String,
    pub topic: String,
    pub encoding: String,
    pub is_tls: bool,
    pub status: String,
    pub connected: bool,
    pub users: Vec<OnlineUser>,
    pub messages: Vec<ChatMessage>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EngineSnapshot {
    pub nick: String,
    pub cid: String,
    pub external_ip: String,
    pub keyprint: String,
    pub hubs: Vec<HubSnapshot>,
    pub public_hubs: Vec<PublicHubEntry>,
    pub search_results: Vec<SearchResultItem>,
    pub queue: Vec<QueueItemRecord>,
    pub transfers: Vec<TransferSnapshot>,
    pub share_files: u64,
    pub share_bytes: u64,
    pub hash_progress: HashProgress,
    pub dht_nodes: usize,
    pub geoip_loaded: bool,
    pub config: AppConfig,
    pub favorites: Vec<FavoriteHub>,
    pub system_log: Vec<(i64, String)>,
    pub protocol_log: Vec<(i64, String, String)>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub enum EngineEvent {
    HubStatus {
        hub_url: String,
        status: String,
        connected: bool,
    },
    HubName {
        hub_url: String,
        name: String,
    },
    HubTopic {
        hub_url: String,
        topic: String,
    },
    HubEncoding {
        hub_url: String,
        encoding: String,
    },
    HubTls {
        hub_url: String,
        is_tls: bool,
    },
    Chat(ChatMessage),
    UsersUpdated {
        hub_url: String,
        users: Vec<OnlineUser>,
    },
    SearchResult(SearchResultItem),
    ProtocolLog {
        dir: String,
        line: String,
    },
    Log(String),
}

struct EngineState {
    config: AppConfig,
    favorites: FavoritesFile,
    hubs: HashMap<String, HubSnapshot>,
    hub_txs: HashMap<String, mpsc::Sender<HubCommand>>,
    public_hubs: Vec<PublicHubEntry>,
    search_results: Vec<SearchResultItem>,
    filelists: HashMap<String, DirectoryNode>,
    external_ip: String,
    system_log: Vec<(i64, String)>,
    protocol_log: Vec<(i64, String, String)>,
}

#[derive(Clone)]
pub struct DcEngineHandle {
    paths: AppPaths,
    storage: Storage,
    indexer: Arc<ShareIndexer>,
    geoip: GeoIpService,
    tls: TlsMaterial,
    transfers: TransferManager,
    dht: Arc<RwLock<Option<DhtHandle>>>,
    state: Arc<RwLock<EngineState>>,
    hash_progress: Arc<RwLock<HashProgress>>,
    events: broadcast::Sender<EngineEvent>,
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
        let transfers = TransferManager::new(TransferConfig {
            my_cid,
            nick: config.nick.clone(),
            storage: storage.clone(),
            indexer: indexer.clone(),
            tls: tls.clone(),
            ip_filter,
            filelists_dir: paths.filelists_dir.clone(),
            tcp_port: config.tcp_port,
            tls_port: config.tls_port,
            max_connections: config.max_concurrent_connections,
            max_download_kibs: config.max_download_kibs,
            max_upload_kibs: config.max_upload_kibs,
        });
        let _ = transfers.start_listeners(&config.bind_address).await;

        let state = Arc::new(RwLock::new(EngineState {
            external_ip: config.external_ip.clone(),
            config: config.clone(),
            favorites: favorites.clone(),
            hubs: HashMap::new(),
            hub_txs: HashMap::new(),
            public_hubs: Vec::new(),
            search_results: Vec::new(),
            filelists: HashMap::new(),
            system_log: vec![(Utc::now().timestamp(), "FrostDC запущен".to_string())],
            protocol_log: Vec::new(),
        }));

        let dht_holder = Arc::new(RwLock::new(None));
        let handle = DcEngineHandle {
            paths,
            storage: storage.clone(),
            indexer,
            geoip: geoip.clone(),
            tls,
            transfers,
            dht: dht_holder.clone(),
            state: state.clone(),
            hash_progress,
            events: events.clone(),
        };

        // Spawn event aggregator to keep in-memory snapshots updated.
        let mut rx = events.subscribe();
        let st_agg = state.clone();
        tokio::spawn(async move {
            loop {
                match rx.recv().await {
                    Ok(EngineEvent::HubStatus {
                        hub_url,
                        status,
                        connected,
                    }) => {
                        let mut st = st_agg.write();
                        let is_tls =
                            hub_url.starts_with("nmdcs://") || hub_url.starts_with("adcs://");
                        let h = st
                            .hubs
                            .entry(hub_url.clone())
                            .or_insert_with(|| HubSnapshot {
                                url: hub_url.clone(),
                                name: String::new(),
                                topic: String::new(),
                                encoding: "AUTO".into(),
                                is_tls,
                                status: String::new(),
                                connected: false,
                                users: Vec::new(),
                                messages: Vec::new(),
                            });
                        h.status = status.clone();
                        h.connected = connected;
                        if st.system_log.len() > 500 {
                            st.system_log.drain(..100);
                        }
                        st.system_log
                            .push((Utc::now().timestamp(), format!("[{hub_url}] {status}")));
                    }
                    Ok(EngineEvent::HubName { hub_url, name }) => {
                        if let Some(h) = st_agg.write().hubs.get_mut(&hub_url) {
                            h.name = name;
                        }
                    }
                    Ok(EngineEvent::HubTopic { hub_url, topic }) => {
                        if let Some(h) = st_agg.write().hubs.get_mut(&hub_url) {
                            h.topic = topic;
                        }
                    }
                    Ok(EngineEvent::HubEncoding { hub_url, encoding }) => {
                        if let Some(h) = st_agg.write().hubs.get_mut(&hub_url) {
                            h.encoding = encoding;
                        }
                    }
                    Ok(EngineEvent::HubTls { hub_url, is_tls }) => {
                        if let Some(h) = st_agg.write().hubs.get_mut(&hub_url) {
                            h.is_tls = is_tls;
                        }
                    }
                    Ok(EngineEvent::Chat(msg)) => {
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
                        let mut st = st_agg.write();
                        if st.search_results.len() < 10_000 {
                            st.search_results.push(item);
                        }
                    }
                    Ok(EngineEvent::ProtocolLog { dir, line }) => {
                        let mut st = st_agg.write();
                        if st.protocol_log.len() > 500 {
                            st.protocol_log.drain(..100);
                        }
                        st.protocol_log.push((Utc::now().timestamp(), dir, line));
                    }
                    Ok(EngineEvent::Log(msg)) => {
                        let mut st = st_agg.write();
                        if st.system_log.len() > 500 {
                            st.system_log.drain(..100);
                        }
                        st.system_log.push((Utc::now().timestamp(), msg));
                    }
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

        // Background external IP discovery & UPnP (non-blocking)
        let h_net = handle.clone();
        tokio::spawn(async move {
            let cfg = h_net.state.read().config.clone();
            if matches!(cfg.incoming_mode, dc_storage::IncomingMode::Upnp) {
                let res =
                    map_upnp_ports(cfg.tcp_port, cfg.tls_port, cfg.udp_port, cfg.dht_port).await;
                if let Some(ip) = res.external_ip {
                    h_net.state.write().external_ip = ip.to_string();
                }
            }
            if h_net.state.read().external_ip.is_empty() {
                if let Some(ip) = discover_external_ip(&cfg.external_ip_v4_urls).await {
                    h_net.state.write().external_ip = ip.to_string();
                }
            }
        });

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
            keyprint: self.tls.keyprint.clone(),
            hubs: st.hubs.values().cloned().collect(),
            public_hubs: st.public_hubs.clone(),
            search_results: st.search_results.clone(),
            queue,
            transfers: self.transfers.active_snapshots(),
            share_files,
            share_bytes,
            hash_progress: self.hash_progress.read().clone(),
            dht_nodes,
            geoip_loaded: self.geoip.is_loaded(),
            config: st.config.clone(),
            favorites: st.favorites.hubs.clone(),
            system_log: st.system_log.clone(),
            protocol_log: st.protocol_log.clone(),
        }
    }

    pub async fn connect_hub(
        &self,
        url: &str,
        failover_urls: Vec<String>,
    ) -> Result<(), CoreError> {
        self.connect_hub_with_hints(url, failover_urls, None).await
    }

    pub async fn connect_hub_with_hints(
        &self,
        url: &str,
        failover_urls: Vec<String>,
        encoding_hint: Option<String>,
    ) -> Result<(), CoreError> {
        let trimmed = url.trim().to_string();
        if trimmed.is_empty() {
            return Err(CoreError::Hub("empty hub URL".into()));
        }
        let cfg = {
            let mut st = self.state.write();
            if st.hub_txs.contains_key(&trimmed) {
                return Ok(());
            }
            let (_, share_bytes) = self.storage.share_stats().unwrap_or((0, 0));
            let fav = st.favorites.hubs.iter().find(|f| f.address == trimmed);
            let pid = Pid::from_str(&st.config.pid).unwrap_or_else(|_| Pid::generate());
            let encoding = encoding_hint
                .filter(|s| !s.is_empty())
                .or_else(|| {
                    fav.filter(|f| !f.encoding.is_empty())
                        .map(|f| f.encoding.clone())
                })
                .unwrap_or_else(|| st.config.default_nmdc_encoding.clone());
            let is_tls = trimmed.starts_with("nmdcs://") || trimmed.starts_with("adcs://");
            let line_speed = if st.config.line_speed_mbps.trim().is_empty() {
                "100".to_string()
            } else {
                st.config.line_speed_mbps.trim().to_string()
            };
            let hub_cfg = HubConfig {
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
                encoding: encoding.clone(),
                pid,
                max_line_bytes: st.config.max_queued_protocol_bytes,
                allow_private_peers: st.config.allow_private_peers,
                use_tls: st.config.use_tls,
                active_mode: !matches!(st.config.incoming_mode, dc_storage::IncomingMode::Passive),
                away_enabled: st.config.away_enabled,
                line_speed,
                connected_hubs: (st.hubs.len() as u32 + 1).max(1),
            };
            st.hubs
                .entry(trimmed.clone())
                .or_insert_with(|| HubSnapshot {
                    url: trimmed.clone(),
                    name: trimmed.clone(),
                    topic: String::new(),
                    encoding,
                    is_tls,
                    status: "Подключение...".into(),
                    connected: false,
                    users: Vec::new(),
                    messages: Vec::new(),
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
        self.state.write().hub_txs.insert(trimmed, tx);
        Ok(())
    }

    pub async fn set_hub_encoding(&self, hub_url: &str, encoding: &str) {
        let tx = self.state.read().hub_txs.get(hub_url).cloned();
        if let Some(tx) = tx {
            let _ = tx.send(HubCommand::SetEncoding(encoding.to_string())).await;
        }
    }

    pub async fn run_connectivity_detection(&self) -> Vec<String> {
        let cfg = self.state.read().config.clone();
        let mut lines = Vec::new();
        lines.push("Запуск автоопределения сети IPv4/IPv6...".to_string());
        let upnp = map_upnp_ports(cfg.tcp_port, cfg.tls_port, cfg.udp_port, cfg.dht_port).await;
        if let Some(ip) = upnp.external_ip {
            lines.push(format!("IPv4 UPnP внешний адрес: {ip}"));
            self.state.write().external_ip = ip.to_string();
        }
        if !upnp.mapped_ports.is_empty() {
            let summary: Vec<String> = upnp
                .mapped_ports
                .iter()
                .map(|(k, p)| format!("{k}: {p}"))
                .collect();
            lines.push(format!(
                "IPv4: успешно создан маппинг портов ({})",
                summary.join(", ")
            ));
        }
        for err in upnp.errors {
            lines.push(format!("UPnP: {err}"));
        }
        if let Some(ip4) = discover_external_ip(&cfg.external_ip_v4_urls).await {
            lines.push(format!("HTTPS проверка IPv4: {ip4}"));
            self.state.write().external_ip = ip4.to_string();
        }
        if let Some(ip6) = discover_external_ip(&cfg.external_ip_v6_urls).await {
            lines.push(format!("HTTPS проверка IPv6: {ip6}"));
        } else {
            lines.push("IPv6: публичный адрес не обнаружен (отключено)".to_string());
        }
        let mut st = self.state.write();
        for l in &lines {
            st.system_log.push((Utc::now().timestamp(), l.clone()));
        }
        lines
    }

    pub async fn disconnect_hub(&self, url: &str) {
        let tx = self.state.write().hub_txs.remove(url);
        if let Some(tx) = tx {
            let _ = tx.send(HubCommand::Disconnect).await;
        }
        self.state.write().hubs.remove(url);
    }

    pub async fn send_hub_message(&self, hub_url: &str, text: &str) -> Result<(), CoreError> {
        let tx = self.state.read().hub_txs.get(hub_url).cloned();
        if let Some(tx) = tx {
            let _ = tx.send(HubCommand::Say(text.to_string())).await;
            Ok(())
        } else {
            Err(CoreError::Hub(format!("hub not connected: {hub_url}")))
        }
    }

    pub async fn send_pm(
        &self,
        hub_url: &str,
        target: &str,
        message: &str,
    ) -> Result<(), CoreError> {
        let tx = self.state.read().hub_txs.get(hub_url).cloned();
        if let Some(tx) = tx {
            let _ = tx
                .send(HubCommand::PrivateMessage {
                    target: target.to_string(),
                    message: message.to_string(),
                })
                .await;
            Ok(())
        } else {
            Err(CoreError::Hub(format!("hub not connected: {hub_url}")))
        }
    }

    pub async fn search(&self, query: SearchQuery) {
        let token = if query.token.is_empty() {
            format!("{}", Utc::now().timestamp_millis())
        } else {
            query.token.clone()
        };
        let txs: Vec<mpsc::Sender<HubCommand>> =
            self.state.read().hub_txs.values().cloned().collect();
        for tx in txs {
            let _ = tx
                .send(HubCommand::Search {
                    text: query.text.clone(),
                    tth: query.tth.clone(),
                    token: token.clone(),
                })
                .await;
        }
        if let Some(tth) = query.tth {
            let dht_opt = self.dht.read().clone();
            if let Some(dht) = dht_opt {
                dht.find_file(tth, token).await;
            }
        }
    }

    pub fn clear_search_results(&self) {
        self.state.write().search_results.clear();
    }

    pub async fn add_magnet(&self, uri: &str) -> Result<MagnetLink, CoreError> {
        let m = MagnetLink::parse(uri)?;
        let file_name = m
            .name
            .clone()
            .unwrap_or_else(|| format!("{}.bin", m.tth.to_base32()));
        let download_dir = self.state.read().config.download_dir.clone();
        let target_path = Path::new(&download_dir).join(&file_name);
        let temp_path = self.paths.incomplete_dir.join(format!("{file_name}.dctmp"));
        self.storage.upsert_queue_item(&QueueItemRecord {
            tth: m.tth.to_base32(),
            target_path: target_path.to_string_lossy().into_owned(),
            temp_path: temp_path.to_string_lossy().into_owned(),
            size: m.size.unwrap_or(0),
            priority: 3,
            added_at: Utc::now().timestamp(),
            completed_segments: Vec::new(),
        })?;
        self.search(SearchQuery {
            tth: Some(m.tth.to_base32()),
            ..Default::default()
        })
        .await;
        Ok(m)
    }

    pub fn add_queue_item(&self, tth: &str, file_name: &str, size: u64) -> Result<(), CoreError> {
        let download_dir = self.state.read().config.download_dir.clone();
        let target_path = Path::new(&download_dir).join(file_name);
        let temp_path = self.paths.incomplete_dir.join(format!("{file_name}.dctmp"));
        self.storage.upsert_queue_item(&QueueItemRecord {
            tth: tth.to_string(),
            target_path: target_path.to_string_lossy().into_owned(),
            temp_path: temp_path.to_string_lossy().into_owned(),
            size,
            priority: 3,
            added_at: Utc::now().timestamp(),
            completed_segments: Vec::new(),
        })?;
        Ok(())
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
        let urls = self.state.read().config.hublist_servers.clone();
        let (entries, errors) = fetch_hublists(&urls).await;
        let count = entries.len();
        self.state.write().public_hubs = entries;
        (count, errors)
    }

    pub async fn update_geoip(&self) -> Result<usize, CoreError> {
        let urls = self.state.read().config.geoip_urls.clone();
        self.geoip.update_database(&urls).await
    }

    pub fn add_favorite_hub(&self, hub: FavoriteHub) -> Result<(), CoreError> {
        let mut st = self.state.write();
        if !st.favorites.hubs.iter().any(|h| h.address == hub.address) {
            st.favorites.hubs.push(hub);
        }
        st.favorites.save(&self.paths.favorites_file)?;
        Ok(())
    }

    pub fn update_favorite_hubs(&self, hubs: Vec<FavoriteHub>) -> Result<(), CoreError> {
        let mut st = self.state.write();
        st.favorites.hubs = hubs;
        st.favorites.save(&self.paths.favorites_file)?;
        Ok(())
    }

    pub fn remove_favorite_hub(&self, address: &str) -> Result<(), CoreError> {
        let mut st = self.state.write();
        st.favorites.hubs.retain(|h| h.address != address);
        st.favorites.save(&self.paths.favorites_file)?;
        Ok(())
    }

    pub async fn refresh_single_hublist(&self, url: &str) -> Result<usize, String> {
        let entries = crate::hublist::fetch_single_hublist(url).await?;
        let count = entries.len();
        self.state.write().public_hubs = entries;
        Ok(count)
    }

    pub fn save_config(&self, config: AppConfig) -> Result<(), CoreError> {
        config.save(&self.paths.config_file)?;
        self.state.write().config = config;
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

    pub async fn shutdown(&self) {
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

//! Async P2P transfer engine supporting ADC/ADCS (`CGET`/`CSND`) and NMDC (`$ADCGET`/`$ADCSND`)
//! with `ZST1` (Zstandard), `ZLIG`/`ZL1` (zlib), `TTHL` Merkle leaf verification,
//! `SegmentCoordinator` multi-block downloads, `.xml.zst`/`.xml.bz2` filelists, and bandwidth throttling.

use crate::engine::TransferSnapshot;
use crate::ipfilter::IpFilter;
use crate::segments::SegmentCoordinator;
use crate::tls::TlsMaterial;
use crate::CoreError;
use chrono::Utc;
use dc_proto::{
    is_extended_lock, lock_to_key, AdcCommand, AdcMessage, AdcType, Cid, NmdcCommand, NmdcEncoding,
    TigerTree,
};
use dc_storage::{
    DirectoryNode, FileEntry, FileListFormat, FinishedTransfer, QueueItemRecord, ShareIndexer,
    Storage,
};
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use parking_lot::RwLock;
use std::collections::HashMap;
use std::io::{Cursor, Read, Seek, SeekFrom, Write};
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex as AsyncMutex;
use tracing::{debug, warn};

trait PeerStream: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> PeerStream for T {}

pub const NMDC_SEGMENT_BYTES: u64 = 4 * 1024 * 1024;

#[derive(Debug)]
pub enum NmdcDownload {
    Whole(QueueItemRecord, Option<String>),
    Wallet(crate::FdcxWallet),
    Range { offset: u64, size: u64 },
}

const MAX_HEADER_BYTES: usize = 64 * 1024;
const MAX_FILELIST_BYTES: usize = 32 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TransferCompression {
    None,
    Zlib,
    Zstd,
}

impl TransferCompression {
    pub fn flag_name(self) -> Option<&'static str> {
        match self {
            Self::None => None,
            Self::Zlib => Some("ZL1"),
            Self::Zstd => Some("ZS1"),
        }
    }

    pub fn from_adc_flag(flag: &str) -> Self {
        match flag {
            "ZS1" | "ZST1" => Self::Zstd,
            "ZL1" | "ZLIG" => Self::Zlib,
            _ => Self::None,
        }
    }

    pub fn compress(self, data: &[u8]) -> Result<Vec<u8>, CoreError> {
        match self {
            Self::None => Ok(data.to_vec()),
            Self::Zlib => {
                let mut enc = ZlibEncoder::new(Vec::new(), Compression::fast());
                enc.write_all(data)?;
                Ok(enc.finish()?)
            }
            Self::Zstd => Ok(zstd::encode_all(Cursor::new(data), 1)?),
        }
    }

    pub fn decompress(self, data: &[u8]) -> Result<Vec<u8>, CoreError> {
        match self {
            Self::None => Ok(data.to_vec()),
            Self::Zlib => {
                let mut dec = ZlibDecoder::new(data);
                let mut out = Vec::new();
                dec.read_to_end(&mut out)?;
                Ok(out)
            }
            Self::Zstd => Ok(zstd::decode_all(Cursor::new(data))?),
        }
    }
}

/// Simple token-bucket rate limiter (0 KiB/s = unlimited).
#[derive(Clone)]
pub struct BandwidthLimiter {
    bytes_per_sec: Arc<std::sync::atomic::AtomicU64>,
    state: Arc<AsyncMutex<(f64, Instant)>>,
}

impl BandwidthLimiter {
    pub fn new(kibs_per_sec: u64) -> Self {
        let bps = kibs_per_sec.saturating_mul(1024);
        Self {
            bytes_per_sec: Arc::new(std::sync::atomic::AtomicU64::new(bps)),
            state: Arc::new(AsyncMutex::new((bps as f64, Instant::now()))),
        }
    }

    pub fn set_limit_kibs(&self, kibs_per_sec: u64) {
        self.bytes_per_sec
            .store(kibs_per_sec.saturating_mul(1024), Ordering::Relaxed);
    }

    pub async fn consume(&self, bytes: usize) {
        let bps = self.bytes_per_sec.load(Ordering::Relaxed);
        if bps == 0 || bytes == 0 {
            return;
        }
        let mut st = self.state.lock().await;
        let now = Instant::now();
        let elapsed = now.duration_since(st.1).as_secs_f64();
        st.1 = now;
        let cap = (bps as f64).max(bytes as f64);
        st.0 = (st.0 + elapsed * bps as f64).min(cap);
        if st.0 < bytes as f64 {
            let wait_secs = (bytes as f64 - st.0) / bps as f64;
            st.0 = 0.0;
            drop(st);
            tokio::time::sleep(Duration::from_secs_f64(wait_secs.min(2.0))).await;
        } else {
            st.0 -= bytes as f64;
        }
    }
}

/// Shared state for the async P2P transfer server and client.
#[derive(Default)]
struct UploadSlots {
    limit: usize,
    active: usize,
    grants: HashMap<String, Instant>,
    reserved_active: std::collections::HashSet<String>,
}

struct UploadPermit {
    slots: Arc<parking_lot::Mutex<UploadSlots>>,
    reserved: Option<String>,
}

impl Drop for UploadPermit {
    fn drop(&mut self) {
        let mut slots = self.slots.lock();
        if let Some(key) = &self.reserved {
            slots.reserved_active.remove(key);
        } else {
            slots.active -= 1;
        }
    }
}

struct NmdcUploadConnection<'a>(&'a AtomicUsize);

impl Drop for NmdcUploadConnection<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

struct ProfileAvatar {
    hash: String,
    bytes: Arc<[u8]>,
}

struct NmdcIncoming {
    ip: Option<std::net::IpAddr>,
    tls: bool,
    stream: tokio::sync::oneshot::Sender<TcpStream>,
}

enum AdcIncomingKind {
    Filelist,
    Download(QueueItemRecord),
    Ccpm {
        hub_url: String,
        events: tokio::sync::broadcast::Sender<crate::engine::EngineEvent>,
    },
}

struct AdcIncoming {
    cid: String,
    peer_nick: String,
    kind: AdcIncomingKind,
    reply: tokio::sync::oneshot::Sender<Result<Vec<u8>, CoreError>>,
    deadline: Instant,
}

#[derive(Clone)]
pub struct TransferManager {
    fdcx_address: Arc<RwLock<String>>,
    fdcx_hubs: Arc<RwLock<std::collections::HashSet<String>>>,
    profile_avatar: Arc<RwLock<Option<ProfileAvatar>>>,
    nmdc_incoming: Arc<parking_lot::Mutex<Option<NmdcIncoming>>>,
    adc_incoming: Arc<parking_lot::Mutex<HashMap<String, AdcIncoming>>>,
    nmdc_endpoints: Arc<RwLock<[[Option<SocketAddr>; 2]; 2]>>,
    upload_slots: Arc<parking_lot::Mutex<UploadSlots>>,
    my_cid: Cid,
    nick: String,
    storage: Storage,
    indexer: Arc<ShareIndexer>,
    tls: TlsMaterial,
    ip_filter: Arc<RwLock<IpFilter>>,
    max_connections: usize,
    active_connections: Arc<AtomicUsize>,
    transfers: Arc<RwLock<HashMap<String, TransferSnapshot>>>,
    filelists_dir: PathBuf,
    dl_limiter: BandwidthLimiter,
    ul_limiter: BandwidthLimiter,
    pub tcp_port: Arc<RwLock<u16>>,
    pub tls_port: Arc<RwLock<u16>>,
    listener_tasks: Arc<parking_lot::Mutex<Vec<tokio::task::AbortHandle>>>,
}

pub struct TransferConfig {
    pub my_cid: Cid,
    pub nick: String,
    pub storage: Storage,
    pub indexer: Arc<ShareIndexer>,
    pub tls: TlsMaterial,
    pub ip_filter: Arc<RwLock<IpFilter>>,
    pub filelists_dir: PathBuf,
    pub tcp_port: u16,
    pub tls_port: u16,
    pub max_connections: usize,
    pub max_download_kibs: u64,
    pub max_upload_kibs: u64,
}

impl TransferManager {
    pub fn new(cfg: TransferConfig) -> Self {
        Self {
            fdcx_address: Default::default(),
            fdcx_hubs: Default::default(),
            profile_avatar: Default::default(),
            nmdc_incoming: Default::default(),
            adc_incoming: Default::default(),
            nmdc_endpoints: Default::default(),
            upload_slots: Arc::new(parking_lot::Mutex::new(UploadSlots {
                limit: usize::MAX,
                ..Default::default()
            })),
            my_cid: cfg.my_cid,
            nick: cfg.nick,
            storage: cfg.storage,
            indexer: cfg.indexer,
            tls: cfg.tls,
            ip_filter: cfg.ip_filter,
            max_connections: cfg.max_connections.max(16),
            active_connections: Arc::new(AtomicUsize::new(0)),
            transfers: Arc::new(RwLock::new(HashMap::new())),
            filelists_dir: cfg.filelists_dir,
            dl_limiter: BandwidthLimiter::new(cfg.max_download_kibs),
            ul_limiter: BandwidthLimiter::new(cfg.max_upload_kibs),
            tcp_port: Arc::new(RwLock::new(cfg.tcp_port)),
            tls_port: Arc::new(RwLock::new(cfg.tls_port)),
            listener_tasks: Default::default(),
        }
    }

    pub fn set_ports(&self, tcp_port: u16, tls_port: u16) {
        *self.tcp_port.write() = tcp_port;
        *self.tls_port.write() = tls_port;
    }

    pub fn update_bandwidth_limits(&self, dl_kibs: u64, ul_kibs: u64) {
        self.dl_limiter.set_limit_kibs(dl_kibs);
        self.ul_limiter.set_limit_kibs(ul_kibs);
    }

    pub(crate) fn set_profile_avatar(&self, bytes: Option<Vec<u8>>) {
        *self.profile_avatar.write() = bytes.map(|bytes| ProfileAvatar {
            hash: dc_proto::merkle::compute_subtree_root(&bytes).to_base32(),
            bytes: bytes.into(),
        });
    }

    pub(crate) fn profile_avatar_hash(&self) -> Option<String> {
        self.profile_avatar
            .read()
            .as_ref()
            .map(|avatar| avatar.hash.clone())
    }

    pub(crate) fn set_nmdc_endpoints(
        &self,
        ipv6: bool,
        tcp: Option<SocketAddr>,
        tls: Option<SocketAddr>,
    ) {
        self.nmdc_endpoints.write()[usize::from(ipv6)] = [tcp, tls];
    }

    pub(crate) fn nmdc_endpoint(&self, tls: bool, ipv6: bool) -> Option<SocketAddr> {
        self.nmdc_endpoints.read()[usize::from(ipv6)][usize::from(tls)]
    }

    pub(crate) fn expect_nmdc(
        &self,
        ip: Option<std::net::IpAddr>,
        tls: bool,
    ) -> Result<tokio::sync::oneshot::Receiver<TcpStream>, CoreError> {
        let mut pending = self.nmdc_incoming.lock();
        if pending
            .as_ref()
            .is_some_and(|request| !request.stream.is_closed())
        {
            return Err(CoreError::NmdcPeerBusy);
        }
        let (stream, receiver) = tokio::sync::oneshot::channel();
        *pending = Some(NmdcIncoming { ip, tls, stream });
        Ok(receiver)
    }

    pub(crate) fn expect_adc(
        &self,
        token: &str,
        cid: &str,
        peer_nick: &str,
        download: Option<QueueItemRecord>,
    ) -> tokio::sync::oneshot::Receiver<Result<Vec<u8>, CoreError>> {
        let mut pending = self.adc_incoming.lock();
        let now = Instant::now();
        pending.retain(|_, entry| entry.deadline > now && !entry.reply.is_closed());
        let (reply, receiver) = tokio::sync::oneshot::channel();
        pending.insert(
            token.to_owned(),
            AdcIncoming {
                cid: cid.to_owned(),
                peer_nick: peer_nick.to_owned(),
                kind: match download {
                    Some(item) => AdcIncomingKind::Download(item),
                    None => AdcIncomingKind::Filelist,
                },
                reply,
                deadline: now + Duration::from_secs(30),
            },
        );
        receiver
    }

    pub(crate) fn expect_adc_ccpm(
        &self,
        token: &str,
        cid: &str,
        peer_nick: &str,
        hub_url: &str,
        events: tokio::sync::broadcast::Sender<crate::engine::EngineEvent>,
    ) -> tokio::sync::oneshot::Receiver<Result<Vec<u8>, CoreError>> {
        let mut pending = self.adc_incoming.lock();
        let now = Instant::now();
        pending.retain(|_, entry| entry.deadline > now && !entry.reply.is_closed());
        let (reply, receiver) = tokio::sync::oneshot::channel();
        pending.insert(
            token.to_owned(),
            AdcIncoming {
                cid: cid.to_owned(),
                peer_nick: peer_nick.to_owned(),
                kind: AdcIncomingKind::Ccpm {
                    hub_url: hub_url.to_owned(),
                    events,
                },
                reply,
                deadline: now + Duration::from_secs(30),
            },
        );
        receiver
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn fetch_nmdc_incoming(
        &self,
        receiver: tokio::sync::oneshot::Receiver<TcpStream>,
        tls: bool,
        nick: &str,
        peer: &str,
        encoding: &NmdcEncoding,
        identifier: &str,
        hub: &str,
        download: Option<&NmdcDownload>,
    ) -> Result<Vec<u8>, CoreError> {
        let mut socket = tokio::time::timeout(Duration::from_secs(12), receiver)
            .await
            .map_err(|_| {
                CoreError::Transfer("Участник не подключился к входящему порту NMDC".into())
            })?
            .map_err(|_| CoreError::Transfer("Входящий запрос NMDC отменён".into()))?;
        if tls {
            let mut socket = tokio::time::timeout(
                Duration::from_secs(12),
                self.nmdc_acceptor(hub, false)?.accept(socket),
            )
            .await
            .map_err(|_| CoreError::Tls("Ожидание рукопожатия NMDC истекло".into()))?
            .map_err(|e| CoreError::Tls(e.to_string()))?;
            let peer_pin = socket
                .get_ref()
                .1
                .peer_certificates()
                .and_then(|certs| certs.first())
                .map(|cert| dc_proto::compute_keyprint(cert.as_ref()));
            self.nmdc_download(
                &mut socket,
                nick,
                peer,
                encoding,
                identifier,
                hub,
                download,
                true,
                peer_pin.as_deref(),
                None,
            )
            .await
        } else {
            self.nmdc_download(
                &mut socket,
                nick,
                peer,
                encoding,
                identifier,
                hub,
                download,
                false,
                None,
                None,
            )
            .await
        }
    }

    pub(crate) fn set_fdcx_address(&self, address: &str) {
        *self.fdcx_address.write() = if crate::nmdc_fdcx::address_network(address).is_some() {
            address.to_owned()
        } else {
            String::new()
        };
    }

    pub(crate) fn fdcx_local_address(&self) -> String {
        self.fdcx_address.read().clone()
    }

    pub(crate) fn fdcx_hub(&self, hub: &str, enabled: bool) {
        if enabled {
            self.fdcx_hubs.write().insert(hub.to_owned());
        } else {
            self.fdcx_hubs.write().remove(hub);
        }
    }

    pub(crate) fn fdcx_peer_address(&self, hub: &str) -> Option<String> {
        self.fdcx_hubs
            .read()
            .contains(hub)
            .then(|| self.fdcx_local_address())
            .filter(|address| !address.is_empty())
    }

    pub(crate) fn nmdc_acceptor(
        &self,
        hub: &str,
        ipv6_nat: bool,
    ) -> Result<tokio_rustls::TlsAcceptor, CoreError> {
        if self.fdcx_peer_address(hub).is_some() {
            self.tls.nmdc_wallet_acceptor(ipv6_nat)
        } else if ipv6_nat {
            self.tls.nat_ip6_acceptor()
        } else {
            Ok(self.tls.acceptor())
        }
    }

    pub(crate) fn tls_material(&self) -> crate::tls::TlsMaterial {
        self.tls.clone()
    }

    pub(crate) fn keyprint(&self) -> &str {
        &self.tls.keyprint
    }

    pub(crate) fn set_upload_slots(&self, slots: u32) {
        self.upload_slots.lock().limit = slots as usize;
    }

    pub(crate) fn grant_upload_slot(&self, identity: String) {
        let mut slots = self.upload_slots.lock();
        slots.grants.retain(|_, expiry| *expiry > Instant::now());
        slots
            .grants
            .insert(identity, Instant::now() + Duration::from_secs(3600));
    }

    fn upload_permit(&self, identity: &str) -> Option<UploadPermit> {
        let mut slots = self.upload_slots.lock();
        let reserved = if slots.active < slots.limit {
            slots.active += 1;
            None
        } else if slots
            .grants
            .get(identity)
            .is_some_and(|expiry| *expiry > Instant::now())
            && slots.reserved_active.insert(identity.to_owned())
        {
            Some(identity.to_owned())
        } else {
            return None;
        };
        Some(UploadPermit {
            slots: self.upload_slots.clone(),
            reserved,
        })
    }

    pub fn active_snapshots(&self) -> Vec<TransferSnapshot> {
        self.transfers.read().values().cloned().collect()
    }

    /// Starts TCP and TLS peer transfer listeners on the configured ports (best-effort; skips if bind fails).
    pub async fn start_listeners(&self, bind_addr: &str) -> (Option<u16>, Option<u16>) {
        for handle in self.listener_tasks.lock().drain(..) {
            handle.abort();
        }
        let tcp_p = *self.tcp_port.read();
        let tcp_bound = self.spawn_listener(bind_addr, tcp_p, false).await;
        if let Some(p) = tcp_bound {
            *self.tcp_port.write() = p;
        }
        let tls_p = *self.tls_port.read();
        let tls_bound = self.spawn_listener(bind_addr, tls_p, true).await;
        if let Some(p) = tls_bound {
            *self.tls_port.write() = p;
        }
        (tcp_bound, tls_bound)
    }

    async fn spawn_listener(&self, bind_addr: &str, port: u16, use_tls: bool) -> Option<u16> {
        let listener = match bind_addr.parse::<std::net::Ipv6Addr>() {
            Ok(ip) => (|| {
                let sock = socket2::Socket::new(
                    socket2::Domain::IPV6,
                    socket2::Type::STREAM,
                    Some(socket2::Protocol::TCP),
                )?;
                sock.set_only_v6(!ip.is_unspecified())?;
                sock.set_nonblocking(true)?;
                sock.bind(&SocketAddr::from((ip, port)).into())?;
                sock.listen(128)?;
                TcpListener::from_std(sock.into())
            })(),
            Err(_) => TcpListener::bind((bind_addr, port)).await,
        };
        let listener = match listener {
            Ok(listener) => listener,
            Err(error) => {
                warn!("P2P listener failed to bind {bind_addr}:{port}: {error}");
                return None;
            }
        };
        let actual_port = listener.local_addr().ok()?.port();
        let mgr = self.clone();
        let handle = tokio::spawn(async move {
            loop {
                let Ok((stream, peer_addr)) = listener.accept().await else {
                    continue;
                };
                if mgr.ip_filter.read().is_blocked(peer_addr.ip()) {
                    continue;
                }
                let incoming = {
                    let mut pending = mgr.nmdc_incoming.lock();
                    if pending.as_ref().is_some_and(|r| {
                        r.tls == use_tls
                            && !r.stream.is_closed()
                            && r.ip
                                .is_none_or(|ip| ip.to_canonical() == peer_addr.ip().to_canonical())
                    }) {
                        pending.take()
                    } else {
                        None
                    }
                };
                let stream = if let Some(incoming) = incoming {
                    match incoming.stream.send(stream) {
                        Ok(()) => continue,
                        Err(stream) => stream,
                    }
                } else {
                    stream
                };
                if mgr.active_connections.load(Ordering::Relaxed) >= mgr.max_connections {
                    continue;
                }
                let mgr_conn = mgr.clone();
                tokio::spawn(async move {
                    mgr_conn.active_connections.fetch_add(1, Ordering::Relaxed);
                    let res = if use_tls {
                        match mgr_conn.tls.acceptor().accept(stream).await {
                            Ok(tls_stream) => {
                                mgr_conn
                                    .handle_incoming_stream(tls_stream, peer_addr, true)
                                    .await
                            }
                            Err(e) => Err(CoreError::Tls(e.to_string())),
                        }
                    } else {
                        mgr_conn
                            .handle_incoming_stream(stream, peer_addr, false)
                            .await
                    };
                    if let Err(e) = res {
                        debug!("Incoming peer {peer_addr} ended: {e}");
                    }
                    mgr_conn.active_connections.fetch_sub(1, Ordering::Relaxed);
                });
            }
        })
        .abort_handle();
        self.listener_tasks.lock().push(handle);
        Some(actual_port)
    }

    async fn handle_incoming_stream<S>(
        &self,
        mut stream: S,
        peer_addr: SocketAddr,
        is_tls: bool,
    ) -> Result<(), CoreError>
    where
        S: AsyncRead + AsyncWrite + Unpin,
    {
        let first = stream.read_u8().await?;
        let delim = if first == b'$' { b'|' } else { b'\n' };
        let first_line = read_line_delimited(&mut stream, delim, MAX_HEADER_BYTES)
            .await
            .map(|line| format!("{}{line}", char::from(first)));
        match first_line {
            Ok(line) if line.starts_with("CSUP ") => {
                self.serve_adc_peer(&mut stream, &line, peer_addr, is_tls)
                    .await
            }
            Ok(line) if line.starts_with("$MyNick ") => {
                self.serve_nmdc_peer(&mut stream, &line, peer_addr).await
            }
            Ok(_) => Ok(()),
            Err(e) => Err(e),
        }
    }

    /// Serves an incoming ADC/ADCS peer connection (`CGET tthl`, `CGET file TTH/...`, `CGET file files.xml.*`).
    async fn serve_adc_peer<S>(
        &self,
        stream: &mut S,
        first_csup: &str,
        peer_addr: SocketAddr,
        is_tls: bool,
    ) -> Result<(), CoreError>
    where
        S: AsyncRead + AsyncWrite + Unpin,
    {
        let peer_supports_zstd = first_csup.contains("ADZST1");
        let peer_supports_zlib = first_csup.contains("ADZLIG");
        stream
            .write_all(b"CSUP ADBAS0 ADBASE ADTIGR ADZLIG ADZST1 ADMCN1\n")
            .await?;
        let mut inf = AdcMessage::new(AdcType::Client, AdcCommand::Inf);
        inf.add_named("ID", &self.my_cid.to_base32());
        inf.add_named("NI", &self.nick);
        stream.write_all(inf.to_wire().as_bytes()).await?;

        let mut peer_nick = peer_addr.to_string();
        let mut identity = String::new();

        loop {
            let line = match read_line_delimited(stream, b'\n', MAX_HEADER_BYTES).await {
                Ok(l) => l,
                Err(_) => return Ok(()),
            };
            let Ok(msg) = AdcMessage::parse(&line) else {
                continue;
            };
            match msg.command {
                AdcCommand::Inf => {
                    let msg_cid = msg.get_named("ID");
                    if let Some(cid) = msg_cid.filter(|cid| cid.parse::<Cid>().is_ok()) {
                        identity = format!("adc:{cid}:{}", peer_addr.ip());
                    }
                    if let Some(ni) = msg.get_named("NI") {
                        peer_nick = ni.to_string();
                    }
                    if let Some(token) = msg.get_named("TO") {
                        let matched = {
                            let mut pending = self.adc_incoming.lock();
                            let ok = pending.get(token).is_some_and(|entry| {
                                entry.deadline > Instant::now()
                                    && msg_cid.is_some_and(|c| c == entry.cid)
                            });
                            if ok {
                                pending.remove(token)
                            } else {
                                None
                            }
                        };
                        if let Some(entry) = matched {
                            match entry.kind {
                                AdcIncomingKind::Download(item) => {
                                    let result = self
                                        .adc_download_file(
                                            stream,
                                            &item,
                                            &entry.peer_nick,
                                            is_tls,
                                            peer_supports_zstd,
                                            peer_supports_zlib,
                                        )
                                        .await
                                        .map(|()| Vec::new());
                                    let _ = entry.reply.send(result);
                                    return Ok(());
                                }
                                AdcIncomingKind::Filelist => {
                                    stream.write_all(b"CGET file files.xml.bz2 0 -1\n").await?;
                                    let result = self
                                        .receive_payload(stream, b'\n', "CSND", "files.xml.bz2")
                                        .await;
                                    let _ = entry.reply.send(result);
                                    return Ok(());
                                }
                                AdcIncomingKind::Ccpm { hub_url, events } => {
                                    let _ = entry.reply.send(Ok(Vec::new()));
                                    return self
                                        .serve_adc_ccpm_stream(
                                            stream,
                                            &hub_url,
                                            &entry.peer_nick,
                                            &events,
                                        )
                                        .await;
                                }
                            }
                        }
                    }
                }
                AdcCommand::Msg => {
                    let text = msg.params.first().cloned().unwrap_or_default();
                    if !text.is_empty() {
                        debug!("ADC direct CMSG from {peer_nick}: {} bytes", text.len());
                    }
                }
                AdcCommand::Pmi => {
                    if msg.has_flag("QU1") {
                        return Ok(());
                    }
                }
                AdcCommand::Gfi => {
                    let ident = msg.params.get(1).map(|s| s.as_str()).unwrap_or("");
                    if ident.starts_with("files.xml") {
                        let fmt = FileListFormat::from_extension(ident);
                        let tree = build_own_filelist(&self.storage)?;
                        let encoded = tree.encode(&self.my_cid.to_base32(), fmt)?;
                        let hdr = format!("CSND file {ident} 0 {}\n", encoded.len());
                        stream.write_all(hdr.as_bytes()).await?;
                        stream.flush().await?;
                    } else {
                        let tth = ident.strip_prefix("TTH/").unwrap_or(ident);
                        if let Some((_, size)) = self.lookup_file_path(tth) {
                            let hdr = format!("CSND file TTH/{tth} 0 {size}\n");
                            stream.write_all(hdr.as_bytes()).await?;
                            stream.flush().await?;
                        } else {
                            send_not_found(stream, false).await?;
                        }
                    }
                }
                AdcCommand::Get => {
                    let kind = msg.params.first().map(|s| s.as_str()).unwrap_or("");
                    let ident = msg.params.get(1).map(|s| s.as_str()).unwrap_or("");
                    let start = msg
                        .params
                        .get(2)
                        .and_then(|s| s.parse::<u64>().ok())
                        .unwrap_or(0);
                    let req_bytes = msg
                        .params
                        .get(3)
                        .and_then(|s| s.parse::<i64>().ok())
                        .unwrap_or(-1);
                    let compression = if msg.params.iter().any(|p| p == "ZS1" || p == "ZST1")
                        && peer_supports_zstd
                    {
                        TransferCompression::Zstd
                    } else if msg.params.iter().any(|p| p == "ZL1" || p == "ZLIG") {
                        TransferCompression::Zlib
                    } else {
                        TransferCompression::None
                    };

                    if !self
                        .handle_get_request(
                            stream,
                            kind,
                            ident,
                            start,
                            req_bytes,
                            compression,
                            &peer_nick,
                            &identity,
                            is_tls,
                            false,
                        )
                        .await?
                    {
                        // Compressed transfer or fatal error closes stream cleanly.
                        return Ok(());
                    }
                }
                _ => {}
            }
        }
    }

    /// Minimal NMDC peer transfer server (`$MyNick` / `$Lock` / `$Direction` / `$ADCGET`).
    async fn serve_nmdc_peer<S>(
        &self,
        stream: &mut S,
        first_mynick: &str,
        peer_addr: SocketAddr,
    ) -> Result<(), CoreError>
    where
        S: AsyncRead + AsyncWrite + Unpin,
    {
        let peer_nick = first_mynick
            .trim_start_matches("$MyNick ")
            .trim_end_matches('|');
        let encoding = NmdcEncoding::utf8();
        self.nmdc_greeting(stream, &self.nick, &encoding, "")
            .await?;
        self.serve_nmdc_requests(stream, peer_nick, peer_addr, &encoding, false, "", None)
            .await
    }

    async fn nmdc_greeting<S: AsyncWrite + Unpin>(
        &self,
        stream: &mut S,
        nick: &str,
        encoding: &NmdcEncoding,
        hub: &str,
    ) -> Result<(), CoreError> {
        let reference = dc_proto::HubUrl::parse(hub)
            .ok()
            .filter(|_| !hub.is_empty())
            .map(|url| format!("Ref={}", url.socket_addr_str()))
            .unwrap_or_default();
        stream
            .write_all(&encoding.encode(&format!(
                "$MyNick {nick}|$Lock EXTENDEDPROTOCOLABCABCABCABCABCABC Pk=FrostDC{reference}|"
            )))
            .await?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn serve_nmdc_requests<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        stream: &mut S,
        peer_nick: &str,
        peer_addr: SocketAddr,
        enc: &NmdcEncoding,
        tls: bool,
        hub: &str,
        actm: Option<u16>,
    ) -> Result<(), CoreError> {
        let identity = format!("nmdc:{peer_nick}:{}", peer_addr.ip());
        let mut actm_confirmed = actm.is_none();
        let mut legacy_list = None;
        let mut legacy_file = None;
        let wallet = if tls {
            self.fdcx_peer_address(hub)
        } else {
            None
        };
        let (mut peer_wallet, mut keyed, mut announced) = (false, false, false);
        loop {
            let Ok(Ok(line)) = tokio::time::timeout(
                Duration::from_secs(45),
                read_frame(stream, b'|', MAX_HEADER_BYTES),
            )
            .await
            else {
                return Ok(());
            };
            if !actm_confirmed {
                if let Some(id) = line.strip_prefix(b"$CTM ") {
                    let expected = format!("{:04X}", actm.expect("ACTM token"));
                    if id.eq_ignore_ascii_case(expected.as_bytes()) {
                        actm_confirmed = true;
                        continue;
                    }
                    stream.write_all(b"$Error Invalid ID|").await?;
                    return Ok(());
                }
                if !line.starts_with(b"$Lock ") && !line.starts_with(b"$Supports ") {
                    stream.write_all(b"$Error Invalid ID|").await?;
                    return Ok(());
                }
            }
            match NmdcCommand::parse_bytes(&line, enc) {
                NmdcCommand::Lock {
                    lock: peer_lock, ..
                } => {
                    if is_extended_lock(&peer_lock) {
                        let extension = if wallet.is_some() { " FDCX" } else { "" };
                        let features = format!(
                            "$Supports MiniSlots XmlBZList BZList CHUNK ADCGet TTHL TTHF ZLIG ZST1{extension}|"
                        );
                        stream.write_all(features.as_bytes()).await?;
                    }
                    stream.write_all(b"$Direction Upload 12345|").await?;
                    let key = lock_to_key(&peer_lock);
                    let mut out = b"$Key ".to_vec();
                    out.extend_from_slice(&key);
                    out.push(b'|');
                    stream.write_all(&out).await?;
                }
                NmdcCommand::Supports(features) => {
                    peer_wallet |= features.iter().any(|name| name == "FDCX")
                }
                NmdcCommand::Key(_) => keyed = true,
                NmdcCommand::AdcGet {
                    kind,
                    identifier,
                    start,
                    bytes,
                    zlib,
                } => {
                    let comp = if zlib {
                        TransferCompression::Zlib
                    } else {
                        TransferCompression::None
                    };
                    let _ = peer_addr;
                    if !self
                        .handle_get_request(
                            stream,
                            &kind,
                            &identifier,
                            start,
                            bytes,
                            comp,
                            peer_nick,
                            &identity,
                            tls,
                            true,
                        )
                        .await?
                    {
                        return Ok(());
                    }
                }
                NmdcCommand::Raw(command) if command == "$GetListLen" => {
                    let data = build_own_filelist(&self.storage)?
                        .encode(&self.my_cid.to_base32(), FileListFormat::Bz2)?;
                    stream
                        .write_all(format!("$ListLen {}|", data.len()).as_bytes())
                        .await?;
                }
                NmdcCommand::Raw(command) if command.starts_with("$Get ") => {
                    legacy_list = None;
                    legacy_file = None;
                    if let Some((name, offset)) = command[5..].rsplit_once('$') {
                        if matches!(name, "files.xml.bz2" | "MyList.bz2")
                            && matches!(offset, "0" | "1")
                        {
                            let tree = build_own_filelist(&self.storage)?;
                            let data = if name == "MyList.bz2" {
                                write_legacy_filelist(&tree, enc)?
                            } else {
                                tree.encode(&self.my_cid.to_base32(), FileListFormat::Bz2)?
                            };
                            stream
                                .write_all(format!("$FileLength {}|", data.len()).as_bytes())
                                .await?;
                            legacy_list = Some(data);
                            continue;
                        }
                    }
                    if let Some((name, offset)) = command[5..].rsplit_once('$') {
                        if let Some(offset) = offset
                            .parse::<u64>()
                            .ok()
                            .map(|offset| offset.saturating_sub(1))
                        {
                            if let Some((path, size)) = self.nmdc_shared_path(name)? {
                                if offset <= size {
                                    stream
                                        .write_all(format!("$FileLength {size}|").as_bytes())
                                        .await?;
                                    legacy_file = Some((path, offset, size));
                                    continue;
                                }
                            }
                        }
                    }
                    let mut fields = command[5..].rsplitn(3, '$');
                    let count = fields.next().and_then(|value| value.parse::<u64>().ok());
                    let offset = fields
                        .next()
                        .and_then(|value| value.parse::<u64>().ok())
                        .map(|offset| offset.saturating_sub(1));
                    if let (Some(name), Some(offset), Some(count)) = (fields.next(), offset, count)
                    {
                        if let Some((path, size)) = self.nmdc_shared_path(name)? {
                            if offset < size && count > 0 {
                                let count = count.min(size - offset);
                                stream
                                    .write_all(format!("$FileLength {count}|").as_bytes())
                                    .await?;
                                legacy_file = Some((path, offset, offset + count));
                                continue;
                            }
                        }
                    }
                    send_not_found(stream, true).await?;
                }
                NmdcCommand::Raw(command) if command == "$Send" => {
                    if let Some((path, offset, size)) = legacy_file.take() {
                        let Some(_slot) = self.upload_permit(&identity) else {
                            stream.write_all(b"$MaxedOut|").await?;
                            continue;
                        };
                        let mut file = tokio::fs::File::open(path).await?;
                        tokio::io::AsyncSeekExt::seek(&mut file, SeekFrom::Start(offset)).await?;
                        let mut remaining = size - offset;
                        let mut buffer = vec![0; 64 * 1024];
                        while remaining > 0 {
                            let count = remaining.min(buffer.len() as u64) as usize;
                            file.read_exact(&mut buffer[..count]).await?;
                            self.ul_limiter.consume(count).await;
                            stream.write_all(&buffer[..count]).await?;
                            remaining -= count as u64;
                        }
                        stream.flush().await?;
                    }
                    if let Some(data) = legacy_list.take() {
                        self.ul_limiter.consume(data.len()).await;
                        stream.write_all(&data).await?;
                        stream.flush().await?;
                    }
                }
                NmdcCommand::Raw(command) if command == "$Cancel" => {
                    legacy_list = None;
                    legacy_file = None;
                }
                _ => {}
            }
            if keyed && peer_wallet && !announced {
                if let Some(address) = &wallet {
                    stream
                        .write_all(format!("$FDCX {address}|").as_bytes())
                        .await?;
                    announced = true;
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn handle_get_request<S>(
        &self,
        stream: &mut S,
        kind: &str,
        ident: &str,
        start: u64,
        req_bytes: i64,
        compression: TransferCompression,
        peer_nick: &str,
        identity: &str,
        is_tls: bool,
        is_nmdc: bool,
    ) -> Result<bool, CoreError>
    where
        S: AsyncRead + AsyncWrite + Unpin,
    {
        match kind {
            "tthl" => {
                let tth = ident.strip_prefix("TTH/").unwrap_or(ident);
                let leaves = self.lookup_leaves(tth);
                match leaves {
                    Some(bytes) => {
                        let hdr = if is_nmdc {
                            format!("$ADCSND tthl TTH/{tth} 0 {}|", bytes.len())
                        } else {
                            format!("CSND tthl TTH/{tth} 0 {}\n", bytes.len())
                        };
                        stream.write_all(hdr.as_bytes()).await?;
                        stream.write_all(&bytes).await?;
                        stream.flush().await?;
                        Ok(true)
                    }
                    None => {
                        send_not_found(stream, is_nmdc).await?;
                        Ok(true)
                    }
                }
            }
            "list" if !is_nmdc => {
                let tree = build_own_filelist(&self.storage)?;
                let target_tree = find_subdir(&tree, ident).cloned().unwrap_or(tree);
                let encoded = target_tree.encode(&self.my_cid.to_base32(), FileListFormat::Bz2)?;
                let hdr = format!("CSND list {ident} 0 {}\n", encoded.len());
                stream.write_all(hdr.as_bytes()).await?;
                self.ul_limiter.consume(encoded.len()).await;
                stream.write_all(&encoded).await?;
                stream.flush().await?;
                Ok(true)
            }
            "file" if ident.starts_with("files.xml") => {
                let fmt = FileListFormat::from_extension(ident);
                let tree = build_own_filelist(&self.storage)?;
                let encoded = tree.encode(&self.my_cid.to_base32(), fmt)?;
                let hdr = if is_nmdc {
                    format!("$ADCSND file {ident} 0 {}|", encoded.len())
                } else {
                    format!("CSND file {ident} 0 {}\n", encoded.len())
                };
                stream.write_all(hdr.as_bytes()).await?;
                self.ul_limiter.consume(encoded.len()).await;
                stream.write_all(&encoded).await?;
                stream.flush().await?;
                Ok(true)
            }
            "file" => {
                let tth = ident.strip_prefix("TTH/").unwrap_or(ident);
                let avatar = if is_nmdc && ident.starts_with("TTH/") {
                    self.profile_avatar
                        .read()
                        .as_ref()
                        .filter(|avatar| avatar.hash == tth)
                        .map(|avatar| avatar.bytes.clone())
                } else {
                    None
                };
                if let Some(avatar) = avatar {
                    let offset = usize::try_from(start)
                        .ok()
                        .filter(|offset| *offset <= avatar.len())
                        .ok_or_else(|| {
                            CoreError::Transfer("Некорректное смещение аватара".into())
                        })?;
                    let available = avatar.len() - offset;
                    let len = if req_bytes < 0 {
                        available
                    } else {
                        (req_bytes as u64).min(available as u64) as usize
                    };
                    let header = format!("$ADCSND file TTH/{tth} {start} {len}|");
                    stream.write_all(header.as_bytes()).await?;
                    self.ul_limiter.consume(len).await;
                    stream.write_all(&avatar[offset..offset + len]).await?;
                    stream.flush().await?;
                    return Ok(true);
                }
                let Some((real_path, file_size)) = self.lookup_file_path(tth) else {
                    send_not_found(stream, is_nmdc).await?;
                    return Ok(true);
                };
                let Some(_slot) = self.upload_permit(identity) else {
                    if is_nmdc {
                        stream.write_all(b"$MaxedOut|").await?;
                    } else {
                        stream
                            .write_all(b"CSTA 253 No\\sslots\\savailable\n")
                            .await?;
                    }
                    return Ok(false);
                };
                let avail = file_size.saturating_sub(start);
                let to_send = if req_bytes < 0 {
                    avail
                } else {
                    (req_bytes as u64).min(avail)
                };
                let (payload, flag_opt) = if compression == TransferCompression::None {
                    (None, None)
                } else {
                    if to_send > 32 * 1024 * 1024 {
                        send_not_found(stream, is_nmdc).await?;
                        return Ok(false);
                    }
                    let mut file = tokio::fs::File::open(&real_path).await?;
                    tokio::io::AsyncSeekExt::seek(&mut file, SeekFrom::Start(start)).await?;
                    let mut plain = vec![0u8; to_send as usize];
                    file.read_exact(&mut plain).await?;
                    (Some(compression.compress(&plain)?), compression.flag_name())
                };

                // Framing convention: for compressed streams we include the compressed byte length
                // as `CL<len>` in ADC so persistent connections stay cleanly framed and never hang.
                let hdr = if is_nmdc {
                    match flag_opt {
                        Some(fl) => format!("$ADCSND file TTH/{tth} {start} {to_send} {fl}|"),
                        None => format!("$ADCSND file TTH/{tth} {start} {to_send}|"),
                    }
                } else {
                    match flag_opt {
                        Some(fl) => format!(
                            "CSND file TTH/{tth} {start} {to_send} {fl} CL{}\n",
                            payload.as_ref().map_or(0, Vec::len)
                        ),
                        None => format!("CSND file TTH/{tth} {start} {to_send}\n"),
                    }
                };

                let key = format!(
                    "UL:{tth}:{peer_nick}:{}",
                    dc_proto::Pid::generate().to_base32()
                );
                let file_name = real_path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| tth.to_string());
                let flags = format_flags(is_tls, compression, true);
                self.transfers.write().insert(
                    key.clone(),
                    TransferSnapshot {
                        tth: tth.to_string(),
                        file_name: file_name.clone(),
                        peer_nick: peer_nick.to_string(),
                        direction: "upload".into(),
                        size: to_send,
                        done_bytes: 0,
                        speed_bps: 0,
                        segments: 1,
                        flags,
                    },
                );

                let started = Instant::now();
                let result = async {
                    stream.write_all(hdr.as_bytes()).await?;
                    if let Some(payload) = payload {
                        self.ul_limiter.consume(payload.len()).await;
                        stream.write_all(&payload).await?;
                    } else {
                        let mut file = tokio::fs::File::open(&real_path).await?;
                        tokio::io::AsyncSeekExt::seek(&mut file, SeekFrom::Start(start)).await?;
                        let mut buffer = vec![0u8; 64 * 1024];
                        let mut sent = 0;
                        while sent < to_send {
                            let count = (to_send - sent).min(buffer.len() as u64) as usize;
                            file.read_exact(&mut buffer[..count]).await?;
                            self.ul_limiter.consume(count).await;
                            stream.write_all(&buffer[..count]).await?;
                            sent += count as u64;
                            if let Some(progress) = self.transfers.write().get_mut(&key) {
                                progress.done_bytes = sent;
                                progress.speed_bps = (sent as f64
                                    / started.elapsed().as_secs_f64().max(0.001))
                                    as u64;
                            }
                        }
                    }
                    stream.flush().await?;
                    Ok::<_, CoreError>(())
                }
                .await;
                self.transfers.write().remove(&key);
                result?;
                if start + to_send >= file_size {
                    let _ = self.storage.record_finished_transfer(&FinishedTransfer {
                        id: 0,
                        direction: "upload".into(),
                        tth: Some(tth.to_string()),
                        path: real_path.to_string_lossy().into_owned(),
                        size: file_size,
                        peer_nick: Some(peer_nick.to_string()),
                        hub_url: None,
                        finished_at: Utc::now().timestamp(),
                    });
                }
                Ok(true)
            }
            _ => {
                send_not_found(stream, is_nmdc).await?;
                Ok(true)
            }
        }
    }

    fn lookup_leaves(&self, tth: &str) -> Option<Vec<u8>> {
        if let Ok(recs) = self.storage.shared_files_by_tth(tth) {
            if let Some(rec) = recs.into_iter().next() {
                if !rec.leaves.is_empty() {
                    return Some(rec.leaves);
                }
            }
        }
        None
    }

    pub(crate) fn chat_attachment(&self, tth: &str, hub: &str) -> Option<(PathBuf, u64)> {
        let share = self.indexer.get_temp_share(tth)?;
        (share.hub_scope.as_deref() == Some(hub)).then_some((share.real_path, share.size))
    }

    fn nmdc_shared_path(&self, name: &str) -> Result<Option<(PathBuf, u64)>, CoreError> {
        let name = dc_proto::unescape_nmdc(name).replace('\\', "/");
        let Some((root, relative)) = name.trim_start_matches('/').split_once('/') else {
            return Ok(None);
        };
        if relative
            .split('/')
            .any(|part| part.is_empty() || matches!(part, "." | "..") || part.contains([':', '\0']))
        {
            return Ok(None);
        }
        let roots = self.storage.list_share_roots()?;
        let files = self.storage.shared_files()?;
        let mut matches = roots
            .iter()
            .filter(|entry| entry.virtual_name.eq_ignore_ascii_case(root))
            .flat_map(|entry| {
                files.iter().filter(move |file| {
                    Path::new(&file.path)
                        .strip_prefix(&entry.real_path)
                        .is_ok_and(|path| {
                            let path = path.to_string_lossy().replace('\\', "/");
                            path == relative || path.eq_ignore_ascii_case(relative)
                        })
                })
            });
        let Some(file) = matches.next() else {
            return Ok(None);
        };
        if matches.next().is_some() {
            return Ok(None);
        }
        Ok(Some((PathBuf::from(&file.path), file.size)))
    }

    fn lookup_file_path(&self, tth: &str) -> Option<(PathBuf, u64)> {
        if let Some(tmp) = self.indexer.get_temp_share(tth) {
            if tmp.real_path.exists() {
                return Some((tmp.real_path, tmp.size));
            }
        }
        if let Ok(recs) = self.storage.shared_files_by_tth(tth) {
            for rec in recs {
                let p = PathBuf::from(&rec.path);
                if p.exists() {
                    return Some((p, rec.size));
                }
            }
        }
        None
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn fetch_nmdc(
        &self,
        addr: SocketAddr,
        tls: bool,
        local_nick: &str,
        peer: &str,
        enc: &NmdcEncoding,
        identifier: &str,
        hub: &str,
        download: Option<&NmdcDownload>,
        actm: Option<u16>,
    ) -> Result<Vec<u8>, CoreError> {
        let mut tcp = tokio::time::timeout(Duration::from_secs(8), TcpStream::connect(addr))
            .await
            .map_err(|_| {
                CoreError::Transfer("Хаб передал адрес, но TCP-порт участника недоступен".into())
            })??;
        if tls {
            let connector = self.tls.nmdc_peer_connector()?;
            let sni =
                rustls::pki_types::ServerName::try_from("localhost").expect("valid server name");
            let mut stream =
                tokio::time::timeout(Duration::from_secs(12), connector.connect(sni, tcp))
                    .await
                    .map_err(|_| CoreError::Tls("Ожидание рукопожатия NMDC истекло".into()))?
                    .map_err(|e| CoreError::Tls(e.to_string()))?;
            let peer_pin = stream
                .get_ref()
                .1
                .peer_certificates()
                .and_then(|certs| certs.first())
                .map(|cert| dc_proto::compute_keyprint(cert.as_ref()));
            self.nmdc_download(
                &mut stream,
                local_nick,
                peer,
                enc,
                identifier,
                hub,
                download,
                true,
                peer_pin.as_deref(),
                actm,
            )
            .await
        } else {
            self.nmdc_download(
                &mut tcp, local_nick, peer, enc, identifier, hub, download, false, None, actm,
            )
            .await
        }
    }

    pub(crate) async fn serve_nmdc_outgoing(
        &self,
        addr: SocketAddr,
        tls: bool,
        nick: &str,
        peer: &str,
        enc: &NmdcEncoding,
        hub: &str,
    ) -> Result<(), CoreError> {
        let _permit = self.nmdc_upload_connection()?;
        let socket = tokio::time::timeout(Duration::from_secs(8), TcpStream::connect(addr))
            .await
            .map_err(|_| CoreError::Transfer("TCP-порт участника недоступен".into()))??;
        let stream: Box<dyn PeerStream> = if tls {
            let name =
                rustls::pki_types::ServerName::try_from("localhost").expect("valid server name");
            Box::new(
                self.tls
                    .nmdc_peer_connector()?
                    .connect(name, socket)
                    .await?,
            )
        } else {
            Box::new(socket)
        };
        self.serve_nmdc_identified(stream, addr, tls, nick, peer, enc, hub, None)
            .await
    }

    fn nmdc_upload_connection(&self) -> Result<NmdcUploadConnection<'_>, CoreError> {
        let mut active = self.active_connections.load(Ordering::Relaxed);
        loop {
            if active >= self.max_connections {
                return Err(CoreError::Transfer("Достигнут предел соединений".into()));
            }
            match self.active_connections.compare_exchange_weak(
                active,
                active + 1,
                Ordering::AcqRel,
                Ordering::Relaxed,
            ) {
                Ok(_) => break,
                Err(current) => active = current,
            }
        }
        Ok(NmdcUploadConnection(&self.active_connections))
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn serve_nmdc_incoming(
        &self,
        receiver: tokio::sync::oneshot::Receiver<TcpStream>,
        tls: bool,
        nick: &str,
        peer: &str,
        enc: &NmdcEncoding,
        hub: &str,
        actm: Option<u16>,
    ) -> Result<(), CoreError> {
        let _permit = self.nmdc_upload_connection()?;
        let socket = tokio::time::timeout(Duration::from_secs(12), receiver)
            .await
            .map_err(|_| CoreError::Transfer("Участник не подключился к порту NMDC".into()))?
            .map_err(|_| CoreError::Transfer("Ожидание NMDC отменено".into()))?;
        let address = socket.peer_addr()?;
        let stream: Box<dyn PeerStream> = if tls {
            Box::new(self.nmdc_acceptor(hub, false)?.accept(socket).await?)
        } else {
            Box::new(socket)
        };
        self.serve_nmdc_identified(stream, address, tls, nick, peer, enc, hub, actm)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn serve_nmdc_identified(
        &self,
        mut stream: Box<dyn PeerStream>,
        address: SocketAddr,
        tls: bool,
        nick: &str,
        peer: &str,
        enc: &NmdcEncoding,
        hub: &str,
        actm: Option<u16>,
    ) -> Result<(), CoreError> {
        self.nmdc_greeting(&mut stream, nick, enc, hub).await?;
        let greeting = read_frame(&mut stream, b'|', MAX_HEADER_BYTES).await?;
        if !matches!(NmdcCommand::parse_bytes(&greeting, enc), NmdcCommand::MyNick(received) if received == peer)
        {
            return Err(CoreError::Transfer(
                "Подключился другой участник NMDC".into(),
            ));
        }
        self.serve_nmdc_requests(&mut stream, peer, address, enc, tls, hub, actm)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn nmdc_nat_transfer(
        &self,
        candidates: Vec<(SocketAddr, SocketAddr, bool)>,
        server: bool,
        nick: &str,
        peer: &str,
        encoding: &NmdcEncoding,
        hub: &str,
        download: Option<(&str, Option<&NmdcDownload>)>,
    ) -> Result<Vec<u8>, CoreError> {
        let _permit = if download.is_none() {
            Some(self.nmdc_upload_connection()?)
        } else {
            None
        };
        use futures::{stream::FuturesUnordered, StreamExt};
        let mut attempts = FuturesUnordered::new();
        for (local, remote, secure) in candidates {
            attempts.push(async move {
                if remote.is_ipv4() {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                }
                let tcp = crate::nmdc_nat::dial(local, remote).await?;
                let connect = async {
                    let (stream, peer_pin): (Box<dyn PeerStream>, Option<String>) =
                        if secure && server {
                            let socket = self
                                .nmdc_acceptor(hub, remote.is_ipv6())?
                                .accept(tcp)
                                .await?;
                            let pin = socket
                                .get_ref()
                                .1
                                .peer_certificates()
                                .and_then(|certs| certs.first())
                                .map(|cert| dc_proto::compute_keyprint(cert.as_ref()));
                            (Box::new(socket), pin)
                        } else if secure {
                            let connector = if remote.is_ipv6() {
                                self.tls.nat_ip6_connector()?
                            } else {
                                self.tls.nmdc_peer_connector()?
                            };
                            let name = rustls::pki_types::ServerName::try_from("localhost")
                                .expect("valid server name");
                            let socket = connector.connect(name, tcp).await?;
                            let pin = socket
                                .get_ref()
                                .1
                                .peer_certificates()
                                .and_then(|certs| certs.first())
                                .map(|cert| dc_proto::compute_keyprint(cert.as_ref()));
                            (Box::new(socket), pin)
                        } else {
                            (Box::new(tcp), None)
                        };
                    Ok::<_, CoreError>((stream, remote, secure, peer_pin))
                };
                tokio::time::timeout(Duration::from_secs(7), connect)
                    .await
                    .map_err(|_| {
                        CoreError::Transfer("Согласование TLS для NMDC NAT истекло".into())
                    })?
            });
        }
        let mut last_error = CoreError::Transfer("Нет адреса для NMDC NAT".into());
        while let Some(attempt) = attempts.next().await {
            match attempt {
                Ok((mut stream, remote, secure, peer_pin)) => {
                    drop(attempts);
                    if let Some((identifier, item)) = download {
                        return self
                            .nmdc_download(
                                &mut stream,
                                nick,
                                peer,
                                encoding,
                                identifier,
                                hub,
                                item,
                                secure,
                                peer_pin.as_deref(),
                                None,
                            )
                            .await;
                    }
                    self.serve_nmdc_identified(
                        stream, remote, secure, nick, peer, encoding, hub, None,
                    )
                    .await?;
                    return Ok(Vec::new());
                }
                Err(error) => last_error = error,
            }
        }
        Err(last_error)
    }

    #[allow(clippy::too_many_arguments)]
    async fn nmdc_download<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        stream: &mut S,
        local_nick: &str,
        peer: &str,
        enc: &NmdcEncoding,
        identifier: &str,
        hub: &str,
        download: Option<&NmdcDownload>,
        tls: bool,
        peer_pin: Option<&str>,
        actm: Option<u16>,
    ) -> Result<Vec<u8>, CoreError> {
        use dc_proto::NmdcCommand::*;
        let local_wallet = if tls {
            self.fdcx_peer_address(hub)
        } else {
            None
        };
        let (legacy_list, supports_get, peer_wallet) = tokio::time::timeout(Duration::from_secs(15), async {
        self.nmdc_greeting(stream, local_nick, enc, hub).await?;
        let frame = read_frame(stream, b'|', MAX_HEADER_BYTES).await?;
        if !matches!(NmdcCommand::parse_bytes(&frame, enc), MyNick(nick) if nick == peer) {
            return Err(CoreError::Transfer("Подключился другой участник".into()));
        }
        let (mut ready, mut direction, mut key) = (false, false, false);
        let (mut xml_list, mut bz_list, mut adc_get, mut peer_wallet) = (false, false, false, false);
        for _ in 0..16 {
            let frame = read_frame(stream, b'|', MAX_HEADER_BYTES).await?;
            match NmdcCommand::parse_bytes(&frame, enc) {
                Lock { lock, .. } => {
                    let wallet_flag = if local_wallet.is_some() { " FDCX" } else { "" };
                                        let actm_flags = actm.map_or_else(|| "|".to_owned(), |id| format!(" ACTM|$CTM {id:04X}|"));
                    let mut answer = format!("$Supports MiniSlots XmlBZList BZList ADCGet TTHF{wallet_flag}{actm_flags}$Direction Download 12345|$Key ").into_bytes();
                    answer.extend_from_slice(&lock_to_key(&lock));
                    answer.push(b'|');
                    stream.write_all(&answer).await?;
                    ready = true;
                }
                Direction { .. } if frame.starts_with(b"$Direction Upload ") => direction = true,
                Key(_) => key = true,
                Supports(features) => {
                    xml_list |= features.iter().any(|name| name.eq_ignore_ascii_case("XmlBZList"));
                    peer_wallet |= features.iter().any(|name| name == "FDCX");
                    bz_list |= features.iter().any(|name| name.eq_ignore_ascii_case("BZList"));
                    adc_get |= features.iter().any(|name| name.eq_ignore_ascii_case("ADCGet"));
                }
                Error(e) => return Err(CoreError::Transfer(e)),
                _ => {}
            }
            if ready && direction && key {
                break;
            }
        }
        if !ready || !direction || !key {
            return Err(CoreError::Transfer(
                "Участник не согласовал скачивание NMDC".into(),
            ));
        }
            Ok::<_, CoreError>((if bz_list && !xml_list { Some("MyList.bz2") } else if xml_list && !adc_get { Some("files.xml.bz2") } else { None }, adc_get || (!xml_list && !bz_list), peer_wallet))
        }).await.map_err(|_| CoreError::Transfer("Участник не завершил рукопожатие NMDC".into()))??;
        let peer_address = if let Some(address) = local_wallet.as_ref().filter(|_| peer_wallet) {
            stream
                .write_all(format!("$FDCX {address}|").as_bytes())
                .await?;
            let frame = tokio::time::timeout(
                Duration::from_secs(8),
                read_frame(stream, b'|', MAX_HEADER_BYTES),
            )
            .await
            .map_err(|_| CoreError::Transfer("Участник не передал адрес FDCX".into()))??;
            std::str::from_utf8(&frame)
                .ok()
                .and_then(|line| line.strip_prefix("$FDCX "))
                .map(str::to_owned)
        } else {
            None
        };
        match download {
            Some(NmdcDownload::Whole(item, path)) => {
                self.receive_nmdc_file(
                    stream,
                    peer,
                    identifier,
                    hub,
                    item,
                    if supports_get { None } else { path.as_deref() },
                    enc,
                )
                .await?;
                return Ok(Vec::new());
            }
            Some(NmdcDownload::Wallet(wallet)) => {
                if peer_pin != Some(wallet.keyprint.as_str())
                    || peer_address.as_deref() != Some(wallet.address.as_str())
                {
                    return Err(CoreError::Transfer(
                        "Адрес FDCX или отпечаток участника не подтверждён".into(),
                    ));
                }
                return Ok(Vec::new());
            }
            Some(NmdcDownload::Range { offset, size }) => {
                return self
                    .receive_nmdc_range(stream, identifier, *offset, *size)
                    .await;
            }
            None => {}
        }
        if let Some(list) = legacy_list.filter(|_| identifier == "files.xml.bz2") {
            stream
                .write_all(format!("$Get {list}$1|").as_bytes())
                .await?;
            let frame = read_line_delimited(stream, b'|', MAX_HEADER_BYTES).await?;
            let len = frame
                .strip_prefix("$FileLength ")
                .and_then(|len| len.parse::<usize>().ok())
                .filter(|len| (1..=MAX_FILELIST_BYTES).contains(len))
                .ok_or_else(|| CoreError::Transfer("Некорректная длина файла XML.BZ2".into()))?;
            stream.write_all(b"$Send|").await?;
            let mut bytes = vec![0; len];
            stream.read_exact(&mut bytes).await?;
            self.dl_limiter.consume(len).await;
            if list == "MyList.bz2" {
                return read_legacy_filelist(&bytes, enc)?
                    .encode("", FileListFormat::Bz2)
                    .map_err(CoreError::from);
            }
            return Ok(bytes);
        }
        stream
            .write_all(format!("$ADCGET file {identifier} 0 -1|").as_bytes())
            .await?;
        self.receive_payload(stream, b'|', "$ADCSND", identifier)
            .await
    }

    pub(crate) async fn fetch_adc_list(
        &self,
        addr: SocketAddr,
        token: &str,
        cid: &str,
        keyprint: Option<String>,
    ) -> Result<Vec<u8>, CoreError> {
        let mut tcp = TcpStream::connect(addr).await?;
        if let Some(keyprint) = keyprint {
            let connector = self.tls.peer_connector(Some(keyprint))?;
            let sni =
                rustls::pki_types::ServerName::try_from("localhost").expect("valid server name");
            let mut stream = connector
                .connect(sni, tcp)
                .await
                .map_err(|e| CoreError::Tls(e.to_string()))?;
            self.adc_list_download(&mut stream, token, cid).await
        } else {
            self.adc_list_download(&mut tcp, token, cid).await
        }
    }

    async fn adc_list_download<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        stream: &mut S,
        token: &str,
        cid: &str,
    ) -> Result<Vec<u8>, CoreError> {
        stream.write_all(b"CSUP ADBAS0 ADBASE ADTIGR\n").await?;
        let sup = AdcMessage::parse(&read_line_delimited(stream, b'\n', MAX_HEADER_BYTES).await?)?;
        if sup.command != AdcCommand::Sup {
            return Err(CoreError::Transfer("Ожидался CSUP".into()));
        }
        let mut inf = AdcMessage::new(AdcType::Client, AdcCommand::Inf);
        inf.add_named("ID", &self.my_cid.to_base32());
        inf.add_named("TO", token);
        stream.write_all(inf.to_wire().as_bytes()).await?;
        let inf = AdcMessage::parse(&read_line_delimited(stream, b'\n', MAX_HEADER_BYTES).await?)?;
        if inf.command != AdcCommand::Inf || inf.get_named("ID") != Some(cid) {
            return Err(CoreError::Transfer("Подключился другой участник".into()));
        }
        stream.write_all(b"CGET file files.xml.bz2 0 -1\n").await?;
        self.receive_payload(stream, b'\n', "CSND", "files.xml.bz2")
            .await
    }

    #[allow(clippy::too_many_arguments)]
    pub(crate) async fn open_adc_ccpm(
        &self,
        addr: SocketAddr,
        token: &str,
        cid: &str,
        peer_nick: &str,
        hub_url: &str,
        keyprint: Option<String>,
        events: &tokio::sync::broadcast::Sender<crate::engine::EngineEvent>,
    ) -> Result<(), CoreError> {
        let mut tcp = TcpStream::connect(addr).await?;
        if let Some(keyprint) = keyprint {
            let connector = self.tls.peer_connector(Some(keyprint))?;
            let sni =
                rustls::pki_types::ServerName::try_from("localhost").expect("valid server name");
            let mut stream = connector
                .connect(sni, tcp)
                .await
                .map_err(|e| CoreError::Tls(e.to_string()))?;
            self.ccpm_handshake_and_spawn(&mut stream, token, cid, peer_nick, hub_url, events)
                .await?;
            let events = events.clone();
            let hub_url = hub_url.to_owned();
            let peer_nick = peer_nick.to_owned();
            tokio::spawn(async move {
                let _ = serve_adc_ccpm_loop(&mut stream, &hub_url, &peer_nick, &events).await;
            });
        } else {
            self.ccpm_handshake_and_spawn(&mut tcp, token, cid, peer_nick, hub_url, events)
                .await?;
            let events = events.clone();
            let hub_url = hub_url.to_owned();
            let peer_nick = peer_nick.to_owned();
            tokio::spawn(async move {
                let _ = serve_adc_ccpm_loop(&mut tcp, &hub_url, &peer_nick, &events).await;
            });
        }
        Ok(())
    }

    async fn ccpm_handshake_and_spawn<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        stream: &mut S,
        token: &str,
        cid: &str,
        _peer_nick: &str,
        _hub_url: &str,
        _events: &tokio::sync::broadcast::Sender<crate::engine::EngineEvent>,
    ) -> Result<(), CoreError> {
        stream
            .write_all(b"CSUP ADBAS0 ADBASE ADTIGR ADCCPM\n")
            .await?;
        let sup = AdcMessage::parse(&read_line_delimited(stream, b'\n', MAX_HEADER_BYTES).await?)?;
        if sup.command != AdcCommand::Sup {
            return Err(CoreError::Transfer("Ожидался CSUP".into()));
        }
        let mut inf = AdcMessage::new(AdcType::Client, AdcCommand::Inf);
        inf.add_named("ID", &self.my_cid.to_base32());
        inf.add_named("TO", token);
        stream.write_all(inf.to_wire().as_bytes()).await?;
        let peer_inf =
            AdcMessage::parse(&read_line_delimited(stream, b'\n', MAX_HEADER_BYTES).await?)?;
        if peer_inf.command != AdcCommand::Inf || peer_inf.get_named("ID") != Some(cid) {
            return Err(CoreError::Transfer("Подключился другой участник".into()));
        }
        Ok(())
    }

    async fn serve_adc_ccpm_stream<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        stream: &mut S,
        hub_url: &str,
        peer_nick: &str,
        events: &tokio::sync::broadcast::Sender<crate::engine::EngineEvent>,
    ) -> Result<(), CoreError> {
        serve_adc_ccpm_loop(stream, hub_url, peer_nick, events).await
    }

    pub(crate) async fn fetch_adc_download(
        &self,
        addr: SocketAddr,
        token: &str,
        cid: &str,
        peer_nick: &str,
        item: &QueueItemRecord,
        keyprint: Option<String>,
    ) -> Result<Vec<u8>, CoreError> {
        let mut tcp = TcpStream::connect(addr).await?;
        if let Some(keyprint) = keyprint {
            let connector = self.tls.peer_connector(Some(keyprint))?;
            let sni =
                rustls::pki_types::ServerName::try_from("localhost").expect("valid server name");
            let mut stream = connector
                .connect(sni, tcp)
                .await
                .map_err(|e| CoreError::Tls(e.to_string()))?;
            self.adc_handshake_and_download(&mut stream, token, cid, peer_nick, item, true)
                .await?;
        } else {
            self.adc_handshake_and_download(&mut tcp, token, cid, peer_nick, item, false)
                .await?;
        }
        Ok(Vec::new())
    }

    async fn adc_handshake_and_download<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        stream: &mut S,
        token: &str,
        cid: &str,
        peer_nick: &str,
        item: &QueueItemRecord,
        is_tls: bool,
    ) -> Result<(), CoreError> {
        stream
            .write_all(b"CSUP ADBAS0 ADBASE ADTIGR ADBZIP ADZLIG ADZST1\n")
            .await?;
        let sup_line = read_line_delimited(stream, b'\n', MAX_HEADER_BYTES).await?;
        let sup = AdcMessage::parse(&sup_line)?;
        if sup.command != AdcCommand::Sup {
            return Err(CoreError::Transfer("Ожидался CSUP".into()));
        }
        let peer_zstd = sup.params.iter().any(|p| p == "ADZST1");
        let peer_zlib = sup.params.iter().any(|p| p == "ADZLIG");
        let mut inf = AdcMessage::new(AdcType::Client, AdcCommand::Inf);
        inf.add_named("ID", &self.my_cid.to_base32());
        inf.add_named("TO", token);
        stream.write_all(inf.to_wire().as_bytes()).await?;
        let peer_inf =
            AdcMessage::parse(&read_line_delimited(stream, b'\n', MAX_HEADER_BYTES).await?)?;
        if peer_inf.command != AdcCommand::Inf || peer_inf.get_named("ID") != Some(cid) {
            return Err(CoreError::Transfer("Подключился другой участник".into()));
        }
        self.adc_download_file(stream, item, peer_nick, is_tls, peer_zstd, peer_zlib)
            .await
    }

    async fn adc_download_file<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        stream: &mut S,
        item: &QueueItemRecord,
        peer_nick: &str,
        is_tls: bool,
        peer_zstd: bool,
        peer_zlib: bool,
    ) -> Result<(), CoreError> {
        let tth = &item.tth;
        let target_path = Path::new(&item.target_path);
        let temp_path = if item.temp_path.is_empty() {
            let parent = target_path
                .parent()
                .filter(|p| !p.as_os_str().is_empty())
                .unwrap_or_else(|| Path::new("."));
            parent.join(format!(".frostdc-{tth}.adc-part"))
        } else {
            PathBuf::from(&item.temp_path)
        };
        if let Some(parent) = temp_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            tokio::fs::create_dir_all(parent).await?;
        }
        if let Some(parent) = target_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            tokio::fs::create_dir_all(parent).await?;
        }

        let compression = if peer_zstd {
            TransferCompression::Zstd
        } else if peer_zlib {
            TransferCompression::Zlib
        } else {
            TransferCompression::None
        };

        // 1. Try TTHL for segmented/resumable download.
        let tthl_req = format!("CGET tthl TTH/{tth} 0 -1\n");
        stream.write_all(tthl_req.as_bytes()).await?;
        let tthl_hdr = read_line_delimited(stream, b'\n', MAX_HEADER_BYTES).await?;
        let tthl_msg = AdcMessage::parse(&tthl_hdr)?;
        let tree = if tthl_msg.command == AdcCommand::Snd {
            let leaf_len = tthl_msg
                .params
                .get(3)
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(0);
            if leaf_len > 16 * 1024 * 1024 {
                return Err(CoreError::Transfer("TTHL payload too large".into()));
            }
            let mut leaf_bytes = vec![0u8; leaf_len];
            stream.read_exact(&mut leaf_bytes).await?;
            let block_size =
                dc_proto::merkle::calc_block_size(item.size, dc_proto::DEFAULT_MAX_LEVELS);
            let tree = TigerTree::from_leaf_bytes(item.size, block_size, &leaf_bytes)
                .ok_or_else(|| CoreError::Transfer("invalid TTHL leaf payload".into()))?;
            if tree.root.to_base32() != *tth {
                return Err(CoreError::Transfer("TTHL root mismatch".into()));
            }
            Some((tree, block_size))
        } else if tthl_msg.command == AdcCommand::Sta {
            None
        } else {
            return Err(CoreError::Transfer(format!(
                "unexpected TTHL reply: {tthl_hdr}"
            )));
        };

        let key = format!("DL:{tth}:{peer_nick}");
        let file_name = target_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| tth.clone());
        let flags = format_flags(is_tls, compression, true);

        if let Some((tree, block_size)) = tree {
            let mut coord = SegmentCoordinator::new(item.size, block_size, true);
            if !item.completed_segments.is_empty() && temp_path.exists() {
                coord.load_bitmap(&item.completed_segments);
            }
            self.transfers.write().insert(
                key.clone(),
                TransferSnapshot {
                    tth: tth.clone(),
                    file_name,
                    peer_nick: peer_nick.to_string(),
                    direction: "download".into(),
                    size: item.size,
                    done_bytes: coord.completed_bytes(),
                    speed_bps: 0,
                    segments: coord.total_blocks,
                    flags,
                },
            );
            let mut out_file = std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .read(true)
                .open(&temp_path)?;
            out_file.set_len(item.size)?;
            let started = Instant::now();
            while let Some(seg) = coord.assign_next(peer_nick) {
                let flag_str = compression
                    .flag_name()
                    .map(|f| format!(" {f}"))
                    .unwrap_or_default();
                let req = format!("CGET file TTH/{tth} {} {}{flag_str}\n", seg.offset, seg.len);
                stream.write_all(req.as_bytes()).await?;
                let snd_hdr = read_line_delimited(stream, b'\n', MAX_HEADER_BYTES).await?;
                let snd_msg = AdcMessage::parse(&snd_hdr)?;
                if snd_msg.command == AdcCommand::Sta {
                    self.transfers.write().remove(&key);
                    return Err(adc_csta_error(&snd_msg));
                }
                if snd_msg.command != AdcCommand::Snd {
                    self.transfers.write().remove(&key);
                    return Err(CoreError::Transfer(format!(
                        "peer denied segment: {snd_hdr}"
                    )));
                }
                let expected_plain_len = snd_msg
                    .params
                    .get(3)
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(seg.len as usize);
                let comp_mode = snd_msg
                    .params
                    .get(4)
                    .map(|s| TransferCompression::from_adc_flag(s))
                    .unwrap_or(TransferCompression::None);
                let wire_len = snd_msg
                    .get_named("CL")
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(expected_plain_len);
                let mut wire_buf = vec![0u8; wire_len];
                stream.read_exact(&mut wire_buf).await?;
                self.dl_limiter.consume(wire_len).await;
                let plain = comp_mode.decompress(&wire_buf)?;
                if plain.len() != expected_plain_len || !tree.verify_segment(seg.leaf_index, &plain)
                {
                    self.transfers.write().remove(&key);
                    return Err(CoreError::Transfer(format!(
                        "Merkle leaf verification failed at segment {}",
                        seg.leaf_index
                    )));
                }
                out_file.seek(SeekFrom::Start(seg.offset))?;
                out_file.write_all(&plain)?;
                coord.mark_completed(seg.leaf_index);
                let done = coord.completed_bytes();
                let elapsed = started.elapsed().as_secs_f64().max(0.001);
                if let Some(snap) = self.transfers.write().get_mut(&key) {
                    snap.done_bytes = done;
                    snap.speed_bps = (done as f64 / elapsed) as u64;
                }
                let _ = self.storage.upsert_queue_item(&QueueItemRecord {
                    tth: tth.clone(),
                    target_path: target_path.to_string_lossy().into_owned(),
                    temp_path: temp_path.to_string_lossy().into_owned(),
                    size: item.size,
                    priority: item.priority,
                    added_at: item.added_at,
                    completed_segments: coord.encode_bitmap(),
                });
            }
            out_file.flush()?;
            drop(out_file);
        } else {
            // Whole-file fallback (no TTHL)
            let req = format!("CGET file TTH/{tth} 0 -1\n");
            stream.write_all(req.as_bytes()).await?;
            let snd_hdr = read_line_delimited(stream, b'\n', MAX_HEADER_BYTES).await?;
            let snd_msg = AdcMessage::parse(&snd_hdr)?;
            if snd_msg.command == AdcCommand::Sta {
                return Err(adc_csta_error(&snd_msg));
            }
            if snd_msg.command != AdcCommand::Snd {
                return Err(CoreError::Transfer(format!("peer denied file: {snd_hdr}")));
            }
            let total_len = snd_msg
                .params
                .get(3)
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(item.size);
            let mut hasher = dc_proto::merkle::TigerTreeHasher::for_file_size(total_len);
            let mut out_file = tokio::fs::File::create(&temp_path).await?;
            let mut remaining = total_len;
            let mut buf = vec![0u8; 64 * 1024];
            while remaining > 0 {
                let n = remaining.min(buf.len() as u64) as usize;
                stream.read_exact(&mut buf[..n]).await?;
                self.dl_limiter.consume(n).await;
                hasher.update(&buf[..n]);
                out_file.write_all(&buf[..n]).await?;
                remaining -= n as u64;
            }
            out_file.flush().await?;
            drop(out_file);
            if hasher.finalize().root.to_base32() != *tth {
                let _ = tokio::fs::remove_file(&temp_path).await;
                return Err(CoreError::Transfer("TTH mismatch on ADC download".into()));
            }
        }

        std::fs::rename(&temp_path, target_path)?;
        self.transfers.write().remove(&key);
        let _ = self.storage.remove_queue_item(tth);
        let _ = self.storage.record_finished_transfer(&FinishedTransfer {
            id: 0,
            direction: "download".into(),
            tth: Some(tth.clone()),
            path: target_path.to_string_lossy().into_owned(),
            size: item.size,
            peer_nick: Some(peer_nick.to_string()),
            hub_url: None,
            finished_at: Utc::now().timestamp(),
        });
        Ok(())
    }

    pub(crate) async fn download_nmdc_segments(
        &self,
        item: &QueueItemRecord,
        sources: &[(
            dc_storage::QueueSourceRecord,
            tokio::sync::mpsc::Sender<crate::hub::HubCommand>,
        ); 2],
    ) -> Result<(), CoreError> {
        let target = Path::new(&item.target_path);
        let parent = target
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        tokio::fs::create_dir_all(parent).await?;
        let staged = parent.join(format!(".frostdc-{}.nmdc-part", item.tth));
        let mut file = tokio::fs::OpenOptions::new()
            .create_new(true)
            .write(true)
            .open(&staged)
            .await?;
        let mut hasher = dc_proto::merkle::TigerTreeHasher::for_file_size(item.size);
        let identifier = format!("TTH/{}", item.tth);
        let started = Instant::now();
        let mut offset = 0;
        while offset < item.size {
            let first = (item.size - offset).min(NMDC_SEGMENT_BYTES);
            let second_offset = offset + first;
            let second = (item.size - second_offset).min(NMDC_SEGMENT_BYTES);
            let (left, right) = tokio::try_join!(
                fetch_nmdc_segment(&sources[0], &identifier, offset, first),
                fetch_nmdc_segment(&sources[1], &identifier, second_offset, second),
            )?;
            for chunk in [left, right] {
                file.write_all(&chunk).await?;
                hasher.update(&chunk);
                offset += chunk.len() as u64;
            }
            if let Some(progress) = self
                .transfers
                .write()
                .get_mut(&format!("nmdc:{}", item.tth))
            {
                progress.done_bytes = offset;
                progress.speed_bps =
                    (offset as f64 / started.elapsed().as_secs_f64().max(0.001)) as u64;
            }
        }
        if hasher.finalize().root.to_base32() != item.tth {
            drop(file);
            tokio::fs::remove_file(&staged).await?;
            return Err(CoreError::Transfer(
                "Контрольная сумма сегментов NMDC не совпала".into(),
            ));
        }
        file.sync_all().await?;
        drop(file);
        self.storage.finish_queue_download(
            &staged,
            item,
            &FinishedTransfer {
                id: 0,
                direction: "download".into(),
                tth: Some(item.tth.clone()),
                path: item.target_path.clone(),
                size: item.size,
                peer_nick: Some(sources[0].0.nick.clone()),
                hub_url: Some(sources[0].0.hub_url.clone()),
                finished_at: Utc::now().timestamp(),
            },
        )?;
        let _ = tokio::fs::remove_file(staged).await;
        Ok(())
    }

    pub(crate) fn report_nmdc_segments(&self, item: &QueueItemRecord, peers: Option<String>) {
        let key = format!("nmdc:{}", item.tth);
        let mut transfers = self.transfers.write();
        if let Some(peer_nick) = peers {
            transfers.insert(
                key,
                TransferSnapshot {
                    tth: item.tth.clone(),
                    file_name: item.target_path.clone(),
                    peer_nick,
                    direction: "download".into(),
                    size: item.size,
                    done_bytes: 0,
                    speed_bps: 0,
                    segments: 2,
                    flags: "NMDC".into(),
                },
            );
        } else {
            transfers.remove(&key);
        }
    }

    async fn receive_nmdc_range<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        stream: &mut S,
        identifier: &str,
        offset: u64,
        size: u64,
    ) -> Result<Vec<u8>, CoreError> {
        if size == 0 || size > NMDC_SEGMENT_BYTES {
            return Err(CoreError::Transfer(
                "Недопустимый размер сегмента NMDC".into(),
            ));
        }
        stream
            .write_all(format!("$ADCGET file {identifier} {offset} {size}|").as_bytes())
            .await?;
        let header = tokio::time::timeout(
            Duration::from_secs(20),
            read_line_delimited(stream, b'|', MAX_HEADER_BYTES),
        )
        .await
        .map_err(|_| CoreError::Transfer("Участник не прислал заголовок сегмента".into()))??;
        if let Some(error) = nmdc_slot_error(&header) {
            return Err(error);
        }
        if header != format!("$ADCSND file {identifier} {offset} {size}") {
            return Err(CoreError::Transfer(
                "Участник отклонил диапазон сегмента NMDC".into(),
            ));
        }
        let mut bytes = vec![0; size as usize];
        for chunk in bytes.chunks_mut(64 * 1024) {
            tokio::time::timeout(Duration::from_secs(20), stream.read_exact(chunk))
                .await
                .map_err(|_| CoreError::Transfer("Передача сегмента NMDC остановилась".into()))??;
            self.dl_limiter.consume(chunk.len()).await;
        }
        Ok(bytes)
    }

    #[allow(clippy::too_many_arguments)]
    async fn receive_nmdc_file<S: AsyncRead + AsyncWrite + Unpin>(
        &self,
        stream: &mut S,
        peer: &str,
        identifier: &str,
        hub: &str,
        item: &QueueItemRecord,
        legacy_path: Option<&str>,
        enc: &NmdcEncoding,
    ) -> Result<(), CoreError> {
        let target = Path::new(&item.target_path);
        if target.exists() {
            return Err(CoreError::Transfer("Целевой файл уже существует".into()));
        }
        let parent = target
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        tokio::fs::create_dir_all(parent).await?;
        // Keep the staging file on the same filesystem as the final path.
        let staged = parent.join(format!(".frostdc-{}.nmdc-part", item.tth));
        let offset = match tokio::fs::symlink_metadata(&staged).await {
            Ok(meta) if !meta.file_type().is_file() => {
                return Err(CoreError::Transfer("Временный путь загрузки занят".into()));
            }
            Ok(meta) if item.size > 0 && meta.len() < item.size => meta.len(),
            Ok(_) => 0,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => 0,
            Err(error) => return Err(error.into()),
        };
        if let Some(path) = legacy_path {
            let path = dc_proto::escape_nmdc(&path.replace('/', "\\"));
            if path.contains(['|', '$', '\r', '\n', '\0']) {
                return Err(CoreError::Transfer("Недопустимый путь NMDC".into()));
            }
            stream
                .write_all(&enc.encode(&format!("$Get {path}{}{}|", '$', offset + 1)))
                .await?;
        } else {
            stream
                .write_all(format!("$ADCGET file {identifier} {offset} -1|").as_bytes())
                .await?;
        }
        let header = tokio::time::timeout(
            Duration::from_secs(20),
            read_line_delimited(stream, b'|', MAX_HEADER_BYTES),
        )
        .await
        .map_err(|_| CoreError::Transfer("Участник не прислал заголовок файла".into()))??;
        if let Some(error) = nmdc_slot_error(&header) {
            return Err(error);
        }
        let size = if legacy_path.is_some() {
            let size = header
                .strip_prefix("$FileLength ")
                .and_then(|value| value.parse::<u64>().ok())
                .filter(|&size| {
                    offset <= size
                        && size <= i64::MAX as u64
                        && (item.size == 0 || item.size == size)
                })
                .ok_or_else(|| CoreError::Transfer("Некорректная длина файла NMDC".into()))?;
            stream.write_all(b"$Send|").await?;
            size
        } else {
            let mut fields = header.split_ascii_whitespace();
            if fields.next() != Some("$ADCSND")
                || fields.next() != Some("file")
                || fields.next() != Some(identifier)
                || fields.next().and_then(|value| value.parse().ok()) != Some(offset)
            {
                return Err(CoreError::Transfer(
                    "Участник отклонил диапазон файла NMDC".into(),
                ));
            }
            fields
                .next()
                .and_then(|value| value.parse::<u64>().ok())
                .and_then(|remaining| offset.checked_add(remaining))
                .filter(|&size| {
                    size <= i64::MAX as u64
                        && (item.size == 0 || item.size == size)
                        && fields.next().is_none()
                })
                .ok_or_else(|| {
                    CoreError::Transfer("Некорректный размер или формат ответа NMDC".into())
                })?
        };
        struct DownloadGuard<'a> {
            key: String,
            manager: &'a TransferManager,
        }
        impl Drop for DownloadGuard<'_> {
            fn drop(&mut self) {
                self.manager.transfers.write().remove(&self.key);
            }
        }
        let guard = DownloadGuard {
            key: format!("nmdc:{}", item.tth),
            manager: self,
        };
        let mut file = tokio::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(offset == 0)
            .open(&staged)
            .await?;
        if file.metadata().await?.len() != offset {
            return Err(CoreError::Transfer(
                "Временный файл изменился во время подключения".into(),
            ));
        }
        let mut hasher = dc_proto::merkle::TigerTreeHasher::for_file_size(size);
        let mut buffer = vec![0u8; 64 * 1024];
        let mut done = 0;
        while done < offset {
            let count = (offset - done).min(buffer.len() as u64) as usize;
            file.read_exact(&mut buffer[..count]).await?;
            hasher.update(&buffer[..count]);
            done += count as u64;
        }
        self.transfers.write().insert(
            guard.key.clone(),
            TransferSnapshot {
                tth: item.tth.clone(),
                file_name: item.target_path.clone(),
                peer_nick: peer.to_owned(),
                direction: "download".into(),
                size,
                done_bytes: offset,
                speed_bps: 0,
                segments: 1,
                flags: "NMDC".into(),
            },
        );
        let started = Instant::now();
        while done < size {
            let capacity = (size - done).min(buffer.len() as u64) as usize;
            let count = tokio::time::timeout(
                Duration::from_secs(20),
                stream.read(&mut buffer[..capacity]),
            )
            .await
            .map_err(|_| CoreError::Transfer("Передача NMDC остановилась".into()))??;
            if count == 0 {
                return Err(CoreError::Transfer("Участник прервал передачу NMDC".into()));
            }
            self.dl_limiter.consume(count).await;
            file.write_all(&buffer[..count]).await?;
            hasher.update(&buffer[..count]);
            done += count as u64;
            if let Some(progress) = self.transfers.write().get_mut(&guard.key) {
                progress.done_bytes = done;
                progress.speed_bps =
                    ((done - offset) as f64 / started.elapsed().as_secs_f64().max(0.001)) as u64;
            }
        }
        if hasher.finalize().root.to_base32() != item.tth {
            drop(file);
            tokio::fs::remove_file(&staged).await?;
            return Err(CoreError::Transfer(
                "Контрольная сумма файла NMDC не совпала".into(),
            ));
        }
        file.sync_all().await?;
        drop(file);
        self.storage.finish_queue_download(
            &staged,
            item,
            &FinishedTransfer {
                id: 0,
                direction: "download".into(),
                tth: Some(item.tth.clone()),
                path: item.target_path.clone(),
                size,
                peer_nick: Some(peer.to_owned()),
                hub_url: Some(hub.to_owned()),
                finished_at: Utc::now().timestamp(),
            },
        )?;
        let _ = tokio::fs::remove_file(staged).await;
        Ok(())
    }

    async fn receive_payload<S: AsyncRead + Unpin>(
        &self,
        stream: &mut S,
        delimiter: u8,
        command: &str,
        identifier: &str,
    ) -> Result<Vec<u8>, CoreError> {
        let header = read_line_delimited(stream, delimiter, MAX_HEADER_BYTES).await?;
        if let Some(error) = nmdc_slot_error(&header) {
            return Err(error);
        }
        let fields: Vec<_> = header.split_ascii_whitespace().collect();
        let limit = if identifier.starts_with("TTH/") {
            64 * 1024
        } else {
            MAX_FILELIST_BYTES
        };
        let [kind, "file", name, "0", len] = fields.as_slice() else {
            return Err(CoreError::Transfer(format!(
                "Участник не передал данные: {header}"
            )));
        };
        let len = len
            .parse::<usize>()
            .ok()
            .filter(|len| (1..=limit).contains(len));
        let Some(len) = len.filter(|_| *kind == command && *name == identifier) else {
            return Err(CoreError::Transfer(
                "Некорректный заголовок передачи".into(),
            ));
        };
        let mut bytes = vec![0; len];
        stream.read_exact(&mut bytes).await?;
        self.dl_limiter.consume(len).await;
        Ok(bytes)
    }

    /// Connects to an ADC/ADCS peer and downloads its filelist (`.xml.zst` with `.xml.bz2` fallback).
    pub async fn download_filelist_from_adc_peer(
        &self,
        addr: SocketAddr,
        use_tls: bool,
        expected_keyprint: Option<String>,
        peer_label: &str,
    ) -> Result<DirectoryNode, CoreError> {
        let tcp = TcpStream::connect(addr).await?;
        if use_tls {
            let connector = self.tls.peer_connector(expected_keyprint)?;
            let sni = rustls::pki_types::ServerName::try_from("localhost".to_string())
                .map_err(|e| CoreError::Tls(e.to_string()))?;
            let mut tls_stream = connector
                .connect(sni, tcp)
                .await
                .map_err(|e| CoreError::Tls(e.to_string()))?;
            self.fetch_filelist_adc(&mut tls_stream, peer_label).await
        } else {
            let mut tcp = tcp;
            self.fetch_filelist_adc(&mut tcp, peer_label).await
        }
    }

    async fn fetch_filelist_adc<S>(
        &self,
        stream: &mut S,
        peer_label: &str,
    ) -> Result<DirectoryNode, CoreError>
    where
        S: AsyncRead + AsyncWrite + Unpin,
    {
        self.adc_client_handshake(stream).await?;
        for (name, fmt) in [
            ("files.xml.zst", FileListFormat::Zstd),
            ("files.xml.bz2", FileListFormat::Bz2),
        ] {
            let req = format!("CGET file {name} 0 -1\n");
            stream.write_all(req.as_bytes()).await?;
            let hdr = read_line_delimited(stream, b'\n', MAX_HEADER_BYTES).await?;
            let msg = AdcMessage::parse(&hdr)?;
            if msg.command == AdcCommand::Snd {
                let len = msg
                    .params
                    .get(3)
                    .and_then(|s| s.parse::<usize>().ok())
                    .unwrap_or(0);
                let mut data = vec![0u8; len];
                stream.read_exact(&mut data).await?;
                self.dl_limiter.consume(len).await;
                let tree = DirectoryNode::decode(&data, fmt)?;
                let _ = std::fs::create_dir_all(&self.filelists_dir);
                let safe_name: String = peer_label
                    .chars()
                    .map(|c| {
                        if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                            c
                        } else {
                            '_'
                        }
                    })
                    .collect();
                let ext = if fmt == FileListFormat::Zstd {
                    "zst"
                } else {
                    "bz2"
                };
                let _ = std::fs::write(
                    self.filelists_dir.join(format!("{safe_name}.xml.{ext}")),
                    &data,
                );
                return Ok(tree);
            }
        }
        Err(CoreError::Transfer("peer refused filelist request".into()))
    }

    /// Downloads a queued file from an ADC/ADCS peer using `TTHL` leaf verification,
    /// `SegmentCoordinator`, and optional `ZST1` (`ZS1`) compression.
    #[allow(clippy::too_many_arguments)]
    pub async fn download_from_adc_peer(
        &self,
        addr: SocketAddr,
        use_tls: bool,
        expected_keyprint: Option<String>,
        tth: &str,
        file_size: u64,
        target_path: &Path,
        temp_path: &Path,
        peer_nick: &str,
        prefer_zstd: bool,
    ) -> Result<(), CoreError> {
        let tcp = TcpStream::connect(addr).await?;
        if use_tls {
            let connector = self.tls.peer_connector(expected_keyprint)?;
            let sni = rustls::pki_types::ServerName::try_from("localhost".to_string())
                .map_err(|e| CoreError::Tls(e.to_string()))?;
            let mut tls_stream = connector
                .connect(sni, tcp)
                .await
                .map_err(|e| CoreError::Tls(e.to_string()))?;
            self.fetch_file_adc(
                &mut tls_stream,
                tth,
                file_size,
                target_path,
                temp_path,
                peer_nick,
                true,
                prefer_zstd,
            )
            .await
        } else {
            let mut tcp = tcp;
            self.fetch_file_adc(
                &mut tcp,
                tth,
                file_size,
                target_path,
                temp_path,
                peer_nick,
                false,
                prefer_zstd,
            )
            .await
        }
    }

    async fn adc_client_handshake<S>(&self, stream: &mut S) -> Result<bool, CoreError>
    where
        S: AsyncRead + AsyncWrite + Unpin,
    {
        stream
            .write_all(b"CSUP ADBAS0 ADBASE ADTIGR ADZLIF ADZST1 ADMCN1\n")
            .await?;
        let mut inf = AdcMessage::new(AdcType::Client, AdcCommand::Inf);
        inf.add_named("ID", &self.my_cid.to_base32());
        inf.add_named("NI", &self.nick);
        stream.write_all(inf.to_wire().as_bytes()).await?;

        let mut peer_zstd = false;
        let mut got_inf = false;
        for _ in 0..4 {
            let line = read_line_delimited(stream, b'\n', MAX_HEADER_BYTES).await?;
            if let Ok(msg) = AdcMessage::parse(&line) {
                match msg.command {
                    AdcCommand::Sup => {
                        peer_zstd = line.contains("ADZST1");
                    }
                    AdcCommand::Inf => {
                        got_inf = true;
                        break;
                    }
                    _ => {}
                }
            }
        }
        if !got_inf {
            return Err(CoreError::Transfer("incomplete ADC peer handshake".into()));
        }
        Ok(peer_zstd)
    }

    #[allow(clippy::too_many_arguments)]
    async fn fetch_file_adc<S>(
        &self,
        stream: &mut S,
        tth: &str,
        file_size: u64,
        target_path: &Path,
        temp_path: &Path,
        peer_nick: &str,
        is_tls: bool,
        prefer_zstd: bool,
    ) -> Result<(), CoreError>
    where
        S: AsyncRead + AsyncWrite + Unpin,
    {
        let peer_zstd = self.adc_client_handshake(stream).await?;
        let compression = if prefer_zstd && peer_zstd {
            TransferCompression::Zstd
        } else {
            TransferCompression::None
        };

        // 1. Fetch TTHL leaves and verify Merkle root.
        let tthl_req = format!("CGET tthl TTH/{tth} 0 -1\n");
        stream.write_all(tthl_req.as_bytes()).await?;
        let tthl_hdr = read_line_delimited(stream, b'\n', MAX_HEADER_BYTES).await?;
        let tthl_msg = AdcMessage::parse(&tthl_hdr)?;
        if tthl_msg.command != AdcCommand::Snd {
            return Err(CoreError::Transfer(format!("peer denied TTHL: {tthl_hdr}")));
        }
        let leaf_len = tthl_msg
            .params
            .get(3)
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(0);
        let mut leaf_bytes = vec![0u8; leaf_len];
        stream.read_exact(&mut leaf_bytes).await?;

        let block_size = dc_proto::merkle::calc_block_size(file_size, dc_proto::DEFAULT_MAX_LEVELS);
        let tree = TigerTree::from_leaf_bytes(file_size, block_size, &leaf_bytes)
            .ok_or_else(|| CoreError::Transfer("invalid TTHL leaf payload".into()))?;
        if tree.root.to_base32() != tth {
            return Err(CoreError::Transfer("TTHL root mismatch".into()));
        }

        // 2. Prepare temp file and SegmentCoordinator.
        if let Some(parent) = temp_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if let Some(parent) = target_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut coord = SegmentCoordinator::new(file_size, block_size, true);
        let file_name = target_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| tth.to_string());
        let key = format!("DL:{tth}:{peer_nick}");
        let flags = format_flags(is_tls, compression, true);

        self.transfers.write().insert(
            key.clone(),
            TransferSnapshot {
                tth: tth.to_string(),
                file_name: file_name.clone(),
                peer_nick: peer_nick.to_string(),
                direction: "download".into(),
                size: file_size,
                done_bytes: 0,
                speed_bps: 0,
                segments: coord.total_blocks,
                flags,
            },
        );

        let mut out_file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .read(true)
            .open(temp_path)?;
        out_file.set_len(file_size)?;

        let started = Instant::now();
        while let Some(seg) = coord.assign_next(peer_nick) {
            let flag_str = compression
                .flag_name()
                .map(|f| format!(" {f}"))
                .unwrap_or_default();
            let req = format!("CGET file TTH/{tth} {} {}{flag_str}\n", seg.offset, seg.len);
            stream.write_all(req.as_bytes()).await?;

            let snd_hdr = read_line_delimited(stream, b'\n', MAX_HEADER_BYTES).await?;
            let snd_msg = AdcMessage::parse(&snd_hdr)?;
            if snd_msg.command != AdcCommand::Snd {
                return Err(CoreError::Transfer(format!(
                    "peer denied segment: {snd_hdr}"
                )));
            }
            let expected_plain_len = snd_msg
                .params
                .get(3)
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(seg.len as usize);
            let comp_mode = snd_msg
                .params
                .get(4)
                .map(|s| TransferCompression::from_adc_flag(s))
                .unwrap_or(TransferCompression::None);
            let wire_len = snd_msg
                .get_named("CL")
                .and_then(|s| s.parse::<usize>().ok())
                .unwrap_or(expected_plain_len);

            let mut wire_buf = vec![0u8; wire_len];
            stream.read_exact(&mut wire_buf).await?;
            self.dl_limiter.consume(wire_len).await;

            let plain = comp_mode.decompress(&wire_buf)?;
            if plain.len() != expected_plain_len || !tree.verify_segment(seg.leaf_index, &plain) {
                self.transfers.write().remove(&key);
                return Err(CoreError::Transfer(format!(
                    "Merkle leaf verification failed at segment {}",
                    seg.leaf_index
                )));
            }

            out_file.seek(SeekFrom::Start(seg.offset))?;
            out_file.write_all(&plain)?;
            coord.mark_completed(seg.leaf_index);

            let done = coord.completed_bytes();
            let elapsed = started.elapsed().as_secs_f64().max(0.001);
            if let Some(snap) = self.transfers.write().get_mut(&key) {
                snap.done_bytes = done;
                snap.speed_bps = (done as f64 / elapsed) as u64;
            }
            let _ = self.storage.upsert_queue_item(&QueueItemRecord {
                tth: tth.to_string(),
                target_path: target_path.to_string_lossy().into_owned(),
                temp_path: temp_path.to_string_lossy().into_owned(),
                size: file_size,
                priority: 3,
                added_at: Utc::now().timestamp(),
                completed_segments: coord.encode_bitmap(),
            });
        }

        out_file.flush()?;
        drop(out_file);
        std::fs::rename(temp_path, target_path)?;
        self.transfers.write().remove(&key);
        let _ = self.storage.remove_queue_item(tth);
        let _ = self.storage.record_finished_transfer(&FinishedTransfer {
            id: 0,
            direction: "download".into(),
            tth: Some(tth.to_string()),
            path: target_path.to_string_lossy().into_owned(),
            size: file_size,
            peer_nick: Some(peer_nick.to_string()),
            hub_url: None,
            finished_at: Utc::now().timestamp(),
        });
        Ok(())
    }
}

/// Builds a `DirectoryNode` representing the user's current shared files from SQLite.
pub fn build_own_filelist(storage: &Storage) -> Result<DirectoryNode, CoreError> {
    let mut root = DirectoryNode::new("/");
    let roots = storage.list_share_roots()?;
    let all_files = storage.all_hashed_files()?;

    for sr in roots {
        let mut dir = DirectoryNode::new(sr.virtual_name.clone());
        for rec in &all_files {
            let Ok(relative) = Path::new(&rec.path).strip_prefix(&sr.real_path) else {
                continue;
            };
            let Some(name) = relative.file_name() else {
                continue;
            };
            let mut parent = &mut dir;
            for part in relative.parent().into_iter().flat_map(Path::components) {
                let name = part.as_os_str().to_string_lossy();
                let index = parent
                    .dirs
                    .iter()
                    .position(|dir| dir.name == name)
                    .unwrap_or_else(|| {
                        parent.dirs.push(DirectoryNode::new(name));
                        parent.dirs.len() - 1
                    });
                parent = &mut parent.dirs[index];
            }
            parent.files.push(FileEntry {
                name: name.to_string_lossy().into_owned(),
                size: rec.size,
                tth: rec.tth.clone(),
                timestamp: Some(rec.mtime_sec),
            });
        }
        root.dirs.push(dir);
    }
    Ok(root)
}

fn format_flags(is_tls: bool, comp: TransferCompression, mcn: bool) -> String {
    let mut parts = Vec::new();
    if is_tls {
        parts.push("TLS");
    }
    match comp {
        TransferCompression::Zstd => parts.push("ZST1"),
        TransferCompression::Zlib => parts.push("ZLIG"),
        TransferCompression::None => {}
    }
    if mcn {
        parts.push("MCN1");
    }
    parts.join(" ")
}

async fn fetch_nmdc_segment(
    (source, tx): &(
        dc_storage::QueueSourceRecord,
        tokio::sync::mpsc::Sender<crate::hub::HubCommand>,
    ),
    identifier: &str,
    offset: u64,
    size: u64,
) -> Result<Vec<u8>, CoreError> {
    if size == 0 {
        return Ok(Vec::new());
    }
    let deadline = Instant::now() + Duration::from_secs(31);
    loop {
        let (reply, result) = tokio::sync::oneshot::channel();
        tx.send(crate::hub::HubCommand::Fetch {
            nick: source.nick.clone(),
            identifier: identifier.to_owned(),
            download: Some(NmdcDownload::Range { offset, size }),
            reply,
        })
        .await
        .map_err(|_| CoreError::Hub("Хаб отключён".into()))?;
        match result.await {
            Ok(Err(CoreError::NmdcPeerBusy)) if Instant::now() < deadline => {
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
            Ok(outcome) => return outcome,
            Err(_) => return Err(CoreError::Transfer("Запрос сегмента NMDC прерван".into())),
        }
    }
}

fn write_legacy_filelist(tree: &DirectoryNode, enc: &NmdcEncoding) -> Result<Vec<u8>, CoreError> {
    use std::io::Write;
    fn emit(tree: &DirectoryNode, depth: usize, output: &mut String) {
        let indent = "\t".repeat(depth);
        for dir in &tree.dirs {
            if dir.name.contains(['\n', '\r', '\t', '|']) {
                continue;
            }
            output.push_str(&format!("{indent}{}\r\n", dir.name));
            emit(dir, depth + 1, output);
        }
        for file in &tree.files {
            if !file.name.contains(['\n', '\r', '\t', '|']) {
                output.push_str(&format!("{indent}{}|{}\r\n", file.name, file.size));
            }
        }
    }
    let mut list = String::new();
    emit(tree, 0, &mut list);
    let mut compressor = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::fast());
    compressor.write_all(&enc.encode(&list))?;
    Ok(compressor.finish()?)
}

fn read_legacy_filelist(data: &[u8], enc: &NmdcEncoding) -> Result<DirectoryNode, CoreError> {
    use std::io::Read;
    let mut bytes = Vec::new();
    bzip2::read::BzDecoder::new(data)
        .take(64 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > 64 * 1024 * 1024 {
        return Err(CoreError::Transfer(
            "Распакованный файллист BZList превышает лимит".into(),
        ));
    }
    let text = enc.decode(&bytes);
    let mut parents = vec![DirectoryNode::new("/")];
    for line in text.lines().filter(|line| !line.is_empty()) {
        let content = line.trim_start_matches('\t');
        let depth = line.len() - content.len();
        if depth >= 64
            || depth >= parents.len()
            || content.is_empty()
            || content.contains(['\r', '\t', '\0'])
        {
            return Err(CoreError::Transfer("Некорректная структура BZList".into()));
        }
        while parents.len() > depth + 1 {
            let child = parents.pop().expect("has parent");
            parents.last_mut().expect("has root").dirs.push(child);
        }
        if let Some((name, size)) = content.rsplit_once('|') {
            let size = size
                .parse()
                .map_err(|_| CoreError::Transfer("Некорректный размер BZList".into()))?;
            parents.last_mut().expect("has root").files.push(FileEntry {
                name: name.to_owned(),
                size,
                tth: String::new(),
                timestamp: None,
            });
        } else {
            parents.push(DirectoryNode::new(content));
        }
    }
    while parents.len() > 1 {
        let child = parents.pop().expect("has parent");
        parents.last_mut().expect("has root").dirs.push(child);
    }
    Ok(parents.pop().expect("has root"))
}

fn nmdc_slot_error(line: &str) -> Option<CoreError> {
    if line == "$MaxedOut" {
        return Some(CoreError::Transfer("Все слоты участника заняты".into()));
    }
    let position = line
        .strip_prefix("$MaxedOut ")?
        .trim()
        .parse::<u32>()
        .ok()?;
    Some(CoreError::Transfer(format!(
        "Все слоты участника заняты. Позиция в очереди: {position}"
    )))
}

async fn serve_adc_ccpm_loop<S: AsyncRead + AsyncWrite + Unpin>(
    stream: &mut S,
    hub_url: &str,
    peer_nick: &str,
    events: &tokio::sync::broadcast::Sender<crate::engine::EngineEvent>,
) -> Result<(), CoreError> {
    loop {
        let line = match read_line_delimited(stream, b'\n', MAX_HEADER_BYTES).await {
            Ok(l) => l,
            Err(_) => return Ok(()),
        };
        let Ok(msg) = AdcMessage::parse(&line) else {
            continue;
        };
        match msg.command {
            AdcCommand::Msg => {
                let raw = msg.params.first().cloned().unwrap_or_default();
                let text = if msg.has_flag("ME1") {
                    format!("/me {raw}")
                } else {
                    raw
                };
                let _ = events.send(crate::engine::EngineEvent::Chat(
                    crate::engine::ChatMessage {
                        hub_url: hub_url.to_owned(),
                        from: peer_nick.to_owned(),
                        to: None,
                        text,
                        timestamp: Utc::now().timestamp(),
                        is_pm: true,
                        outgoing: false,
                    },
                ));
            }
            AdcCommand::Pmi if msg.has_flag("QU1") => {
                return Ok(());
            }
            _ => {}
        }
    }
}

fn adc_csta_error(msg: &AdcMessage) -> CoreError {
    let code = msg.params.first().map(String::as_str).unwrap_or("000");
    let desc = msg.params.get(1).map(String::as_str).unwrap_or("");
    if matches!(code, "153" | "253") {
        if let Some(qp) = msg.get_named("QP").and_then(|s| s.parse::<u32>().ok()) {
            return CoreError::Transfer(format!(
                "Все слоты участника заняты. Позиция в очереди: {qp}"
            ));
        }
        return CoreError::NmdcPeerBusy;
    }
    if matches!(code, "151" | "251") {
        return CoreError::Transfer("Файл не найден у участника (ADC 251)".into());
    }
    CoreError::Transfer(if desc.is_empty() {
        format!("Ошибка передачи ADC {code}")
    } else {
        format!("ADC {code}: {desc}")
    })
}

fn find_subdir<'a>(node: &'a DirectoryNode, path: &str) -> Option<&'a DirectoryNode> {
    let trimmed = path.trim_matches('/');
    if trimmed.is_empty() {
        return Some(node);
    }
    let mut current = node;
    for part in trimmed.split('/').filter(|p| !p.is_empty()) {
        current = current.dirs.iter().find(|d| d.name == part)?;
    }
    Some(current)
}

async fn send_not_found<S: AsyncWrite + Unpin>(
    stream: &mut S,
    is_nmdc: bool,
) -> Result<(), CoreError> {
    if is_nmdc {
        stream.write_all(b"$Error File Not Available|").await?;
    } else {
        stream
            .write_all(b"CSTA 251 File\\sNot\\sAvailable\n")
            .await?;
    }
    Ok(())
}

async fn read_line_delimited<S: AsyncRead + Unpin>(
    stream: &mut S,
    delim: u8,
    max_len: usize,
) -> Result<String, CoreError> {
    let buf = read_frame(stream, delim, max_len).await?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

pub(crate) async fn read_frame<S: AsyncRead + Unpin>(
    stream: &mut S,
    delim: u8,
    max_len: usize,
) -> Result<Vec<u8>, CoreError> {
    let mut buf = Vec::with_capacity(128);
    let mut byte = [0u8; 1];
    loop {
        let n = stream.read(&mut byte).await?;
        if n == 0 {
            return Err(CoreError::Transfer("unexpected EOF".into()));
        }
        if byte[0] == delim {
            break;
        }
        buf.push(byte[0]);
        if buf.len() > max_len {
            return Err(CoreError::Transfer("protocol line exceeded limit".into()));
        }
    }
    Ok(buf)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zstd_and_zlib_transfer_roundtrip() {
        let payload = b"Direct Connect ZST1 transfer test payload ".repeat(64);
        for mode in [
            TransferCompression::None,
            TransferCompression::Zlib,
            TransferCompression::Zstd,
        ] {
            let compressed = mode.compress(&payload).unwrap();
            let restored = mode.decompress(&compressed).unwrap();
            assert_eq!(restored, payload);
        }
        assert!(TransferCompression::Zstd.compress(&payload).unwrap().len() < payload.len() / 2);
    }
}

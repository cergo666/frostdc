//! Async Tokio hub client supporting NMDC (`dchub://`, `nmdcs://`) and ADC/ADCS (`adc://`, `adcs://`)
//! with strict per-hub encoding, Hub Failover rotation, `DHT0` peer harvesting, and bounded buffers.

use crate::engine::{ChatMessage, EngineEvent, HubUserCommand, OnlineUser};
use crate::geoip::GeoIpService;
use crate::rate_limit::is_private_or_local_ip;
use crate::search::SearchResultItem;
use crate::tls::TlsMaterial;
use crate::transfer::TransferManager;
use crate::CoreError;
use chrono::Utc;
use dc_proto::{
    adc::CLIENT_ADC_FEATURES, decode_base32, encode_base32, is_extended_lock, lock_to_key,
    sega_matches_extension, sudp_encrypt, AdcCommand, AdcMessage, AdcType, Cid, HubUrl,
    NmdcCommand, NmdcEncoding, Pid,
};
use dc_storage::{HashedFileRecord, ShareIndexer, Storage};
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;
use std::time::Instant;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::{broadcast, mpsc, oneshot};
use tracing::{info, warn};

#[derive(Debug)]
pub enum HubCommand {
    Say(String),
    ChangeNick(String),
    SetAway {
        away: bool,
        message: String,
    },
    Kick(String),
    Redirect {
        nick: String,
        address: String,
        reason: String,
    },
    RequestUserIps,
    MainChatTo {
        target: String,
        message: String,
    },
    PrivateMessage {
        target: String,
        message: String,
    },
    OpenPrivateChannel {
        target: String,
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
    VerifyFdcxRelay {
        nick: String,
        expected: crate::FdcxWallet,
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
    FetchCcpmAttachment {
        target: String,
        hash: String,
        reply: oneshot::Sender<Result<Vec<u8>, CoreError>>,
    },
    ReportFdcxTip {
        txid: String,
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
    Search {
        text: String,
        tth: Option<String>,
        token: String,
    },
    Fetch {
        nick: String,
        identifier: String,
        download: Option<crate::transfer::NmdcDownload>,
        reply: oneshot::Sender<Result<Vec<u8>, CoreError>>,
    },
    RunUserCommand {
        label: String,
        nick: String,
        answers: Vec<String>,
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
    CheckPorts {
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
    Disconnect,
}

#[derive(Clone, Debug)]
pub struct Socks5Config {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub pass: String,
}

#[derive(Clone)]
pub struct HubConfig {
    pub url: String,
    pub transfers: TransferManager,
    pub(crate) udp_search: Option<crate::nmdc_search::NmdcUdpSearch>,
    pub failover_urls: Vec<String>,
    pub nick: String,
    pub password: String,
    pub description: String,
    pub email: String,
    pub share_bytes: u64,
    pub slots: u32,
    pub encoding: String,
    pub pid: Pid,
    pub max_line_bytes: usize,
    pub allow_private_peers: bool,
    pub ip64: bool,
    pub chat_only: bool,
    pub away: bool,
    pub away_message: String,
    pub fdcx_relay: Option<HubUrl>,
    pub proxy: Option<Socks5Config>,
}

pub fn spawn_hub(
    cfg: HubConfig,
    tls: TlsMaterial,
    geoip: GeoIpService,
    storage: Storage,
    indexer: Arc<ShareIndexer>,
    events: broadcast::Sender<EngineEvent>,
    on_dht_peer: Arc<dyn Fn(Cid, String, u16) + Send + Sync>,
) -> mpsc::Sender<HubCommand> {
    let (tx, rx) = mpsc::channel(128);
    tokio::spawn(run_hub_loop(
        cfg,
        tls,
        geoip,
        storage,
        indexer,
        events,
        on_dht_peer,
        rx,
    ));
    tx
}

#[allow(clippy::too_many_arguments)]
async fn run_hub_loop(
    cfg: HubConfig,
    tls: TlsMaterial,
    geoip: GeoIpService,
    storage: Storage,
    indexer: Arc<ShareIndexer>,
    events: broadcast::Sender<EngineEvent>,
    on_dht_peer: Arc<dyn Fn(Cid, String, u16) + Send + Sync>,
    mut rx: mpsc::Receiver<HubCommand>,
) {
    let mut configured = vec![cfg.url.clone()];
    for url in &cfg.failover_urls {
        if !url.is_empty() && !configured.contains(url) {
            configured.push(url.clone());
        }
    }
    let mut announced = Vec::<String>::new();
    let mut redirected_to = None;
    let mut redirects = std::collections::HashSet::new();
    let mut url_idx = 0usize;

    loop {
        let current_url_str = redirected_to.take().unwrap_or_else(|| {
            configured
                .iter()
                .chain(announced.iter())
                .nth(url_idx % (configured.len() + announced.len()))
                .unwrap()
                .clone()
        });
        let Ok(hub_url) = HubUrl::parse(&current_url_str) else {
            let _ = events.send(EngineEvent::HubStatus {
                hub_url: cfg.url.clone(),
                status: format!("Invalid hub URL: {current_url_str}"),
                connected: false,
            });
            break;
        };

        let _ = events.send(EngineEvent::HubStatus {
            hub_url: cfg.url.clone(),
            status: format!("Connecting to {}...", hub_url.normalized()),
            connected: false,
        });

        let connect_res = tokio::time::timeout(Duration::from_secs(12), async {
            if let Some(ref proxy) = cfg.proxy {
                return connect_socks5(proxy, &hub_url.host, hub_url.port).await;
            }
            if hub_url.protocol.is_adc() {
                return TcpStream::connect(hub_url.socket_addr_str()).await;
            }
            let mut last = std::io::Error::other("У хаба нет подходящего адреса");
            for address in tokio::net::lookup_host(hub_url.socket_addr_str()).await? {
                let socket = crate::nmdc_nat::socket(address.is_ipv6())?;
                match tokio::time::timeout(Duration::from_secs(5), socket.connect(address)).await {
                    Ok(Ok(stream)) => return Ok(stream),
                    Ok(Err(error)) => last = error,
                    Err(error) => last = std::io::Error::new(std::io::ErrorKind::TimedOut, error),
                }
            }
            Err(last)
        })
        .await;

        let tcp = match connect_res {
            Ok(Ok(stream)) => stream,
            Ok(Err(e)) => {
                let _ = events.send(EngineEvent::HubStatus {
                    hub_url: cfg.url.clone(),
                    status: format!("Connect failed ({current_url_str}): {e}"),
                    connected: false,
                });
                url_idx += 1;
                if wait_reconnect_or_stop(&mut rx, Duration::from_secs(10)).await {
                    break;
                }
                continue;
            }
            Err(_) => {
                let _ = events.send(EngineEvent::HubStatus {
                    hub_url: cfg.url.clone(),
                    status: format!("Connect timeout ({current_url_str})"),
                    connected: false,
                });
                url_idx += 1;
                if wait_reconnect_or_stop(&mut rx, Duration::from_secs(10)).await {
                    break;
                }
                continue;
            }
        };

        let local_addr = tcp.local_addr().ok();
        let remote_addr = tcp.peer_addr().ok();
        let mut routing = NmdcRouting::default();
        let should_stop = if hub_url.protocol.is_tls() {
            let connector = match tls.connector(hub_url.keyprint.clone()) {
                Ok(c) => c,
                Err(e) => {
                    warn!("TLS connector error: {e}");
                    break;
                }
            };
            let sni_host = rustls::pki_types::ServerName::try_from(hub_url.host.clone())
                .unwrap_or_else(|_| {
                    rustls::pki_types::ServerName::try_from("localhost".to_string()).unwrap()
                });
            match connector.connect(sni_host, tcp).await {
                Ok(tls_stream) => {
                    if hub_url.protocol.is_adc() {
                        run_adc_session(
                            tls_stream,
                            &cfg,
                            &hub_url,
                            &geoip,
                            &storage,
                            &mut routing,
                            &events,
                            &on_dht_peer,
                            &mut rx,
                        )
                        .await
                    } else {
                        run_nmdc_session(
                            tls_stream,
                            local_addr,
                            remote_addr,
                            &cfg,
                            &hub_url,
                            &geoip,
                            &storage,
                            &indexer,
                            &mut routing,
                            &events,
                            &mut rx,
                        )
                        .await
                    }
                }
                Err(e) => {
                    let _ = events.send(EngineEvent::HubStatus {
                        hub_url: cfg.url.clone(),
                        status: format!("TLS handshake failed: {e}"),
                        connected: false,
                    });
                    url_idx += 1;
                    if wait_reconnect_or_stop(&mut rx, Duration::from_secs(15)).await {
                        break;
                    }
                    continue;
                }
            }
        } else if hub_url.protocol.is_adc() {
            run_adc_session(
                tcp,
                &cfg,
                &hub_url,
                &geoip,
                &storage,
                &mut routing,
                &events,
                &on_dht_peer,
                &mut rx,
            )
            .await
        } else {
            run_nmdc_session(
                tcp,
                local_addr,
                remote_addr,
                &cfg,
                &hub_url,
                &geoip,
                &storage,
                &indexer,
                &mut routing,
                &events,
                &mut rx,
            )
            .await
        };

        cfg.transfers.fdcx_hub(&cfg.url, false);
        let _ = events.send(EngineEvent::FdcxHubWallet {
            hub_url: cfg.url.clone(),
            wallet: None,
        });
        if let Some(alternates) = routing.alternates.take() {
            announced = alternates
                .into_iter()
                .filter(|url| !configured.contains(url))
                .collect();
        }
        if let Some(next) = routing.redirect.take() {
            if redirects.len() < 5
                && next != current_url_str
                && redirects.insert(current_url_str.clone())
                && !redirects.contains(&next)
            {
                redirected_to = Some(next);
                continue;
            }
            routing.reason = Some("Хаб зациклил перенаправление NMDC".into());
        }
        redirects.clear();

        if should_stop {
            let _ = events.send(EngineEvent::HubStatus {
                hub_url: cfg.url.clone(),
                status: routing.reason.unwrap_or_else(|| "Disconnected".into()),
                connected: false,
            });
            break;
        }
        let _ = events.send(EngineEvent::HubStatus {
            hub_url: cfg.url.clone(),
            status: routing
                .reason
                .unwrap_or_else(|| "Connection closed by hub".into()),
            connected: false,
        });
        url_idx += 1;
        if wait_reconnect_or_stop(&mut rx, Duration::from_secs(15)).await {
            break;
        }
    }
}

async fn wait_reconnect_or_stop(rx: &mut mpsc::Receiver<HubCommand>, delay: Duration) -> bool {
    let sleep = tokio::time::sleep(delay);
    tokio::pin!(sleep);
    loop {
        tokio::select! {
            _ = &mut sleep => return false,
            cmd = rx.recv() => match cmd {
                Some(HubCommand::Disconnect) | None => return true,
                _ => {}
            }
        }
    }
}

// Select one charset for the whole connection. Lock and Key contain arbitrary
// binary bytes, so only text frames participate in detection.
fn detect_charset(frame: &[u8]) -> Option<NmdcEncoding> {
    let text;
    let frame = if let Some(status) = NmdcCommand::myinfo_status_offset(frame) {
        text = [&frame[..status], &frame[status + 1..]].concat();
        text.as_slice()
    } else {
        frame
    };
    if frame.is_ascii() || frame.starts_with(b"$Lock ") || frame.starts_with(b"$Key ") {
        return None;
    }
    Some(if std::str::from_utf8(frame).is_ok() {
        NmdcEncoding::utf8()
    } else {
        NmdcEncoding::windows_1251()
    })
}

fn publish_commands(
    events: &broadcast::Sender<EngineEvent>,
    hub: &str,
    commands: &std::collections::BTreeMap<String, String>,
) {
    let _ = events.send(EngineEvent::UserCommands {
        hub_url: hub.to_owned(),
        commands: commands
            .iter()
            .map(|(label, template)| HubUserCommand {
                label: label.to_owned(),
                prompts: template
                    .split("%[line:")
                    .skip(1)
                    .filter_map(|part| part.split_once(']').map(|(prompt, _)| prompt.to_owned()))
                    .collect(),
            })
            .collect(),
    });
}

fn user_command_text(
    template: &str,
    values: &[(&str, String)],
    answers: &[String],
    delimiter: char,
) -> Result<String, CoreError> {
    let bad_template = || CoreError::Hub("Команда хаба содержит неподдерживаемый шаблон".into());
    let mut remaining = template.strip_suffix(delimiter).unwrap_or(template);
    let mut result = String::new();
    let mut answers = answers.iter();
    while let Some((literal, rest)) = remaining.split_once("%[") {
        result.push_str(literal);
        let (name, tail) = rest.split_once(']').ok_or_else(bad_template)?;
        let value = if name.starts_with("line:") {
            let input = answers.next().ok_or_else(bad_template)?;
            if delimiter == '|' {
                dc_proto::escape_nmdc(input)
            } else {
                dc_proto::adc::escape_adc(input)
            }
        } else {
            values
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| value.clone())
                .unwrap_or_default()
        };
        result.push_str(&value);
        remaining = tail;
    }
    result.push_str(remaining);
    if answers.next().is_some()
        || result.is_empty()
        || result.len() > 8192
        || result.contains([delimiter, '\r', '\n', '\0'])
    {
        return Err(bad_template());
    }
    result.push(delimiter);
    Ok(result)
}

type PeerReply = oneshot::Sender<Result<Vec<u8>, CoreError>>;

struct PeerRequest {
    actm: bool,
    nick: String,
    identifier: String,
    download: Option<crate::transfer::NmdcDownload>,
    reply: PeerReply,
    deadline: Instant,
}

fn request_error(message: &str) -> CoreError {
    CoreError::Transfer(message.into())
}

fn peer_address(ip: &str, port: u16, allow_private: bool) -> Option<SocketAddr> {
    let ip = ip.parse::<IpAddr>().ok()?.to_canonical();
    (port != 0 && !ip.is_multicast() && (allow_private || !is_private_or_local_ip(ip)))
        .then_some(SocketAddr::new(ip, port))
}

fn report_hub_command(
    events: &broadcast::Sender<EngineEvent>,
    hub: &str,
    outbound: bool,
    command: &str,
) {
    let arrow = if outbound { "→" } else { "←" };
    let _ = events.send(EngineEvent::HubDiagnostic {
        hub_url: hub.to_owned(),
        message: format!("{arrow} {command}"),
    });
}

#[derive(Default)]
struct NmdcRouting {
    redirect: Option<String>,
    alternates: Option<Vec<String>>,
    reason: Option<String>,
}

fn nmdc_redirect(from: &HubUrl, address: &str) -> Option<String> {
    let candidate = HubUrl::parse(address.trim()).ok()?;
    (!candidate.protocol.is_adc() && (!from.protocol.is_tls() || candidate.protocol.is_tls()))
        .then(|| candidate.normalized())
}

fn adc_redirect(from: &HubUrl, address: &str) -> Option<String> {
    let candidate = HubUrl::parse(address.trim()).ok()?;
    (candidate.protocol.is_adc() && (!from.protocol.is_tls() || candidate.protocol.is_tls()))
        .then(|| candidate.normalized())
}

struct NatRound {
    nick: String,
    response: bool,
    start_at: Instant,
    candidates: Vec<(SocketAddr, SocketAddr, bool)>,
}

fn nmdc_myinfo(cfg: &HubConfig, active: bool, nat: bool, ip64: bool, ipv4: bool) -> String {
    let active = active && !cfg.chat_only;
    let mode_for = |v6| {
        if cfg.transfers.nmdc_endpoint(false, v6).is_some()
            || cfg.transfers.nmdc_endpoint(true, v6).is_some()
        {
            'A'
        } else {
            'P'
        }
    };
    let mode = if ip64 && !cfg.chat_only {
        format!(
            "{}{}",
            if ipv4 { mode_for(false) } else { 'N' },
            mode_for(true)
        )
    } else {
        if active {
            "A".to_owned()
        } else {
            "P".to_owned()
        }
    };
    let base_flag = if cfg.chat_only {
        0x01u8
    } else if nat {
        0x31u8
    } else {
        0x11u8
    };
    let flag = char::from(base_flag | if cfg.away { 0x02 } else { 0 });
    format!(
        "$MyINFO $ALL {} {}<FrostDC V:{},M:{mode},H:1/0/0,S:{}>$ $100{flag}${}${}$|",
        cfg.nick,
        dc_proto::escape_nmdc(&cfg.description),
        env!("CARGO_PKG_VERSION"),
        if cfg.chat_only { 0 } else { cfg.slots },
        dc_proto::escape_nmdc(&cfg.email),
        if cfg.chat_only { 0 } else { cfg.share_bytes }
    )
}

#[derive(Default)]
struct NmdcSearchRules {
    min_chars: usize,
    max_bytes: usize,
    min_share: u64,
    interval: i32,
    active_interval: i32,
    burst: usize,
    sent: std::collections::VecDeque<Instant>,
}

impl NmdcSearchRules {
    fn parse(payload: &str) -> Self {
        let mut rules = Self {
            burst: 1,
            ..Self::default()
        };
        for part in payload.split("$$") {
            let Some((key, value)) = part.split_once(' ') else {
                continue;
            };
            let value = value.trim();
            match key {
                "Min" => rules.min_chars = value.parse().unwrap_or_default(),
                "Max" => rules.max_bytes = value.parse().unwrap_or_default(),
                "Share" => rules.min_share = value.parse().unwrap_or_default(),
                "Int" => rules.active_interval = value.parse().unwrap_or_default(),
                "IntPas" => rules.interval = value.parse().unwrap_or_default(),
                "Num" => rules.burst = value.parse::<usize>().unwrap_or(1).clamp(1, 1000),
                _ => {}
            }
        }
        rules
    }

    fn allow(
        &mut self,
        chars: usize,
        bytes: usize,
        share: u64,
        active: bool,
    ) -> Result<(), &'static str> {
        let interval = if active {
            self.active_interval
        } else {
            self.interval
        };
        if interval < 0 {
            return Err("Хаб запретил поиск в этом режиме");
        }
        if share < self.min_share {
            return Err("Хаб требует больший объём общих файлов для поиска");
        }
        if chars < self.min_chars {
            return Err("Поисковый запрос короче допустимого на хабе");
        }
        if self.max_bytes != 0 && bytes > self.max_bytes {
            return Err("Команда поиска превышает ограничение хаба");
        }
        if interval != 0 {
            let window = Duration::from_secs(interval as u64);
            self.sent.retain(|instant| instant.elapsed() < window);
            if self.sent.len() >= self.burst {
                return Err("Хаб ограничивает частоту поиска");
            }
            self.sent.push_back(Instant::now());
        }
        Ok(())
    }
}

fn start_ccpm(
    cfg: &HubConfig,
    enc: &NmdcEncoding,
    nick: &str,
    route: crate::nmdc_ccpm::Transport,
    events: &broadcast::Sender<EngineEvent>,
    updates: &mpsc::Sender<crate::nmdc_ccpm::Update>,
    id: u64,
) -> crate::nmdc_ccpm::Channel {
    crate::nmdc_ccpm::spawn(
        crate::nmdc_ccpm::Context {
            tls: cfg.transfers.tls_material(),
            nick: cfg.nick.clone(),
            peer: nick.into(),
            hub: cfg.url.clone(),
            encoding: enc.clone(),
            events: events.clone(),
            transfers: cfg.transfers.clone(),
        },
        route,
        id,
        updates.clone(),
    )
}

fn valid_nmdc_command_nick(nick: &str) -> bool {
    !nick.is_empty()
        && nick.len() <= 160
        && !nick
            .chars()
            .any(|ch| ch.is_whitespace() || ch.is_control() || matches!(ch, '$' | '|' | '<' | '>'))
}

fn valid_ccpm_peer(cfg: &HubConfig, users: &HashMap<String, OnlineUser>, nick: &str) -> bool {
    nick != cfg.nick
        && !nick.contains([' ', '|', '$'])
        && users
            .get(nick)
            .is_some_and(|user| !user.is_bot && user.peer_tls)
}

fn ccpm_connect_frame(line: &str) -> Option<(&str, SocketAddr, &str, Option<char>)> {
    let mut fields = line.strip_prefix("$ConnectToMe ")?.split_ascii_whitespace();
    let target = fields.next()?;
    let endpoint = fields.next()?.strip_suffix("PS")?;
    let nick = fields.next()?;
    if fields.next().is_some() {
        return None;
    }
    for role in ['N', 'R'] {
        if let Some(address) = endpoint.strip_suffix(role) {
            return Some((target, address.parse().ok()?, nick, Some(role)));
        }
    }
    Some((target, endpoint.parse().ok()?, nick, None))
}

async fn send_nmdc_private<S: AsyncWrite + Unpin>(
    stream: &mut S,
    cfg: &HubConfig,
    enc: &NmdcEncoding,
    events: &broadcast::Sender<EngineEvent>,
    target: String,
    message: String,
) -> std::io::Result<()> {
    let line = format!(
        "$To: {target} From: {} $<{}> {}|",
        cfg.nick,
        cfg.nick,
        dc_proto::escape_nmdc(&message)
    );
    stream.write_all(&enc.encode(&line)).await?;
    let _ = events.send(EngineEvent::Chat(ChatMessage {
        hub_url: cfg.url.clone(),
        from: cfg.nick.clone(),
        to: Some(target),
        text: message,
        timestamp: Utc::now().timestamp(),
        is_pm: true,
        outgoing: true,
    }));
    Ok(())
}

#[allow(clippy::too_many_arguments)]
async fn run_nmdc_session<S>(
    mut stream: S,
    local_addr: Option<SocketAddr>,
    remote_addr: Option<SocketAddr>,
    cfg: &HubConfig,
    connected_url: &HubUrl,
    geoip: &GeoIpService,
    storage: &Storage,
    indexer: &ShareIndexer,
    routing: &mut NmdcRouting,
    events: &broadcast::Sender<EngineEvent>,
    rx: &mut mpsc::Receiver<HubCommand>,
) -> bool
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let cfg = &mut cfg.clone();
    let mut nick_change = false;
    let mut mcto = false;
    let mut proposed_nick: Option<(String, Instant)> = None;
    let mut away_replied: HashMap<String, Instant> = HashMap::new();
    let mut enc = NmdcEncoding::from_label(&cfg.encoding);
    let mut detecting = cfg.encoding.eq_ignore_ascii_case("auto");
    let mut operators = std::collections::HashSet::new();
    let mut bots = std::collections::HashSet::new();
    let mut read_buf = vec![0u8; 8192];
    let mut pending = Vec::<u8>::new();
    let mut compression_pipe: Option<crate::nmdc_zlib::Pipe> = None;
    let input_limit = cfg.max_line_bytes.max(1024 * 1024);

    let mut users: HashMap<String, OnlineUser> = HashMap::new();
    let mut sent_nick = false;
    let mut identify_at = None;
    let mut quicklist = false;
    let mut authenticated = false;
    let mut salted_login = false;
    let mut advertised_active = false;
    let mut search_rules = NmdcSearchRules::default();

    let mut commands = std::collections::BTreeMap::<String, String>::new();
    let mut avatar_supported = false;
    let mut published_avatar: Option<String> = None;
    let mut tls_supported = false;
    let mut short_tth = false;
    let mut actm = false;
    let mut actm_id = rand::random::<u16>();
    let mut peer_tls = std::collections::HashSet::new();
    let mut nat_peers = std::collections::HashSet::new();
    let mut nat_ip6 = false;
    use crate::nmdc_ccpm::{
        Channel as PrivateChannel, Transport as PrivateTransport, Update as PrivateUpdate,
        Waiting as PrivateWaiting,
    };
    let relay_slots = Arc::new(tokio::sync::Semaphore::new(4));
    let mut fdcx_supported = false;
    let mut fdcx_hub_wallet: Option<crate::FdcxHubWallet> = None;
    let mut fdcx_hub_name: Vec<u8> = Vec::new();
    let mut reported_tips = std::collections::BTreeSet::new();
    let mut fdcx_announced = String::new();
    let mut ccpm_supported = false;
    let mut ccpm_waiting = HashMap::<String, PrivateWaiting>::new();
    let mut ccpm_channels = HashMap::<String, PrivateChannel>::new();
    let mut ccpm_id: u64 = 0;
    let (ccpm_updates, mut ccpm_rx) = mpsc::channel(128);
    let mut ip64 = false;
    let hub_is_v6 = remote_addr.is_some_and(|address| address.ip().to_canonical().is_ipv6());
    let mut ipv4_available = !hub_is_v6;
    let mut sent_ipv4_probe = false;
    let mut failover_supported = false;
    let mut user_ip2_supported = false;
    let mut requested_ips = std::collections::HashSet::<String>::new();
    let mut pending_ip_batch = false;
    let mut port_test_supported = false;
    let mut last_port_test: Option<Instant> = None;
    let mut proved_v6 = None;
    let mut proof_started = false;
    let (proof_tx, mut proof_rx) = mpsc::channel(1);
    let mut offer: Option<(String, Instant, bool)> = None;
    let mut round: Option<NatRound> = None;
    let mut request: Option<PeerRequest> = None;
    let mut timeouts = tokio::time::interval(Duration::from_millis(100));
    timeouts.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            Some(address) = proof_rx.recv() => { proved_v6 = Some(address); }
            Some(update) = ccpm_rx.recv() => {
                match update {
                    PrivateUpdate::Ready(nick, id) => {
                        if let Some(channel) = ccpm_channels.get_mut(&nick).filter(|channel| channel.id == id) {
                            channel.ready = true;
                            if let Some(waiting) = ccpm_waiting.remove(&nick) {
                                for message in waiting.messages { let _ = channel.sender.try_send(crate::nmdc_ccpm::Command::Message(message)); }
                            }
                            let _ = events.send(EngineEvent::HubDiagnostic {
                                hub_url: cfg.url.clone(), message: format!("CCPM · прямой чат с {nick} открыт"),
                            });
                        }
                    }
                    PrivateUpdate::Ended(nick, id) => {
                        if ccpm_channels.get(&nick).is_some_and(|channel| channel.id == id) {
                            ccpm_channels.remove(&nick);
                            if let Some(waiting) = ccpm_waiting.get_mut(&nick) { waiting.until = Instant::now(); }
                        }
                    }
                }
            }
            _ = timeouts.tick() => {
                let expired = ccpm_waiting.iter().filter(|(_, pending)| pending.until <= Instant::now())
                    .map(|(nick, _)| nick.clone()).collect::<Vec<_>>();
                for nick in expired {
                    if ccpm_channels.get(&nick).is_some_and(|channel| !channel.ready) { ccpm_channels.remove(&nick); }
                    if let Some(waiting) = ccpm_waiting.remove(&nick) {
                        let _ = events.send(EngineEvent::HubDiagnostic {
                            hub_url: cfg.url.clone(), message: format!("CCPM · прямой чат с {nick} недоступен, используется хаб"),
                        });
                        for message in waiting.messages {
                            if send_nmdc_private(&mut stream, cfg, &enc, events, nick.clone(), message).await.is_err() { return false; }
                        }
                    }
                }

                if !sent_nick && identify_at.is_some_and(|deadline| deadline <= Instant::now()) {
                    advertised_active = cfg.transfers.nmdc_endpoint(false, ip64 && hub_is_v6).is_some() || cfg.transfers.nmdc_endpoint(true, ip64 && hub_is_v6).is_some();
                    let line = if quicklist {
                        nmdc_myinfo(cfg, advertised_active, local_addr.is_some(), ip64, ipv4_available)
                    } else {
                        format!("$ValidateNick {}|", cfg.nick)
                    };
                    if stream.write_all(&enc.encode(&line)).await.is_err() { return false; }
                    sent_nick = true;
                }
                if fdcx_supported && authenticated {
                    let address = cfg.transfers.fdcx_local_address();
                    if address != fdcx_announced {
                        let line = if address.is_empty() { "$FDCX |".to_owned() } else {
                            format!("$FDCX {address} {}|", cfg.transfers.keyprint())
                        };
                        if stream.write_all(line.as_bytes()).await.is_err() { return false; }
                        cfg.transfers.fdcx_hub(&cfg.url, !address.is_empty());
                        fdcx_announced = address;
                    }
                }
                if avatar_supported && sent_nick {
                    let current = cfg.transfers.profile_avatar_hash();
                    if current != published_avatar {
                        let line = format!("$Avatar {}|", current.as_deref().unwrap_or(""));
                        if stream.write_all(line.as_bytes()).await.is_err() { return false; }
                        published_avatar = current;
                    }
                }
                if authenticated && user_ip2_supported && pending_ip_batch {
                    pending_ip_batch = false;
                    let batch: Vec<String> = users
                        .values()
                        .filter(|u| u.ip.is_empty() && !requested_ips.contains(&u.nick))
                        .take(40)
                        .map(|u| u.nick.clone())
                        .collect();
                    if !batch.is_empty() {
                        for nick in &batch {
                            requested_ips.insert(nick.clone());
                        }
                        let line = format!("$UserIP {}$$|", batch.join("$$"));
                        report_hub_command(events, &cfg.url, true, "$UserIP");
                        if stream.write_all(&enc.encode(&line)).await.is_err() { return false; }
                    }
                }

                if round.as_ref().is_some_and(|round| round.start_at <= Instant::now()) {
                    if let Some(round) = round.take() {
                        let downloading = if round.response { None } else {
                            request.take().filter(|req| req.nick == round.nick && !req.reply.is_closed())
                        };
                        if round.response || downloading.is_some() {
                            if round.response { offer = None; }
                            let (manager, nick, hub, encoding, events) = (cfg.transfers.clone(), cfg.nick.clone(), cfg.url.clone(), enc.clone(), events.clone());
                            tokio::spawn(async move {
                                if let Some(mut req) = downloading {
                                    tokio::select! {
                                        _ = req.reply.closed() => {}
                                        result = tokio::time::timeout(Duration::from_secs(24 * 3600),
                                            manager.nmdc_nat_transfer(round.candidates, false, &nick, &round.nick, &encoding, &hub, Some((&req.identifier, req.download.as_ref())))) => {
                                            if result.as_ref().is_ok_and(|result| result.is_ok()) {
                                                let _ = events.send(EngineEvent::HubDiagnostic {
                                                    hub_url: hub.clone(), message: format!("NMDC NAT · передача от {} завершена", round.nick),
                                                });
                                            }
                                            let _ = req.reply.send(result.unwrap_or_else(|_| Err(request_error("Истекло время передачи NMDC NAT"))));
                                        }
                                    }
                                } else {
                                    let result = tokio::time::timeout(Duration::from_secs(300),
                                        manager.nmdc_nat_transfer(round.candidates, true, &nick, &round.nick, &encoding, &hub, None)).await;
                                    if let Ok(Err(error)) = result {
                                        let _ = events.send(EngineEvent::HubDiagnostic { hub_url: hub, message: error.to_string() });
                                    }
                                }
                            });
                        }
                    }
                }
                if request.as_ref().is_some_and(|req| req.reply.is_closed() || req.deadline <= Instant::now()) {
                    if let Some(req) = request.take() {
                        let _ = req.reply.send(Err(request_error("Хаб не передал адрес участника NMDC")));
                    }
                }
            }
            Some(cmd) = rx.recv() => {
                match cmd {
                    HubCommand::Disconnect => return true,
                    HubCommand::CheckPorts { reply } => {
                        let tcp = *cfg.transfers.tcp_port.read();
                        let tls = *cfg.transfers.tls_port.read();
                        let udp = cfg.udp_search.as_ref().map_or(0, |service| service.port());
                        let error = if !authenticated || !port_test_supported {
                            Some("Хаб не согласовал PortTest")
                        } else if tcp == 0 || udp == 0 {
                            Some("Проверке нужны настроенные входящие TCP и UDP")
                        } else if last_port_test.is_some_and(|last|last.elapsed() < Duration::from_secs(60)) {
                            Some("Хаб разрешает PortTest раз в минуту")
                        } else { None };
                        if let Some(error) = error {
                            let _ = reply.send(Err(request_error(error)));
                        } else {
                            let line = format!("$PortTest {tcp} {} {udp}|", if tls == 0 { tcp } else { tls });
                            if stream.write_all(line.as_bytes()).await.is_err() { return false; }
                            last_port_test = Some(Instant::now());
                            report_hub_command(events, &cfg.url, true, "$PortTest");
                            let _ = reply.send(Ok(()));
                        }
                    }
                    HubCommand::RunUserCommand { label, nick, answers, reply } => {
                        let line = commands.get(&label).zip(users.get(&nick))
                            .ok_or_else(|| CoreError::Hub("Команда или участник больше недоступны".into()))
                            .and_then(|(template, user)| user_command_text(template, &[
                                ("nick", dc_proto::escape_nmdc(&nick)), ("userNI", dc_proto::escape_nmdc(&nick)),
                                ("mynick", dc_proto::escape_nmdc(&cfg.nick)), ("myNI", dc_proto::escape_nmdc(&cfg.nick)),
                                ("userI4", user.ip.clone()), ("userDE", dc_proto::escape_nmdc(&user.description)),
                                ("userSS", user.share_bytes.to_string()),
                            ], &answers, '|'));
                        let response = match line {
                            Ok(line) => stream.write_all(&enc.encode(&line)).await.map_err(CoreError::from),
                            Err(error) => Err(error),
                        };
                        let disconnected = matches!(response, Err(CoreError::Io(_)));
                        let _ = reply.send(response);
                        if disconnected { return false; }
                    }
                    HubCommand::Fetch { nick, identifier, download, reply } => {
                        if cfg.chat_only {
                            let _ = reply.send(Err(request_error("Для NMDC включён режим «Только чат»")));
                            continue;
                        }
                        if let Some(crate::transfer::NmdcDownload::Wallet(wallet)) = download.as_ref() {
                            if let Some(channel) = ccpm_channels.get(&nick).filter(|channel| channel.ready) {
                                if let Err(error) = channel.sender.try_send(crate::nmdc_ccpm::Command::VerifyWallet(wallet.clone(), reply)) {
                                    if let crate::nmdc_ccpm::Command::VerifyWallet(_, reply) = error.into_inner() {
                                        let _ = reply.send(Err(request_error("Канал CCPM занят")));
                                    }
                                }
                                continue;
                            }
                        }
                        if let Some(channel) = ccpm_channels.get_mut(&nick).filter(|channel| channel.nat) {
                            if !channel.sender.is_closed() {
                                if channel.ready && channel.sender.try_send(crate::nmdc_ccpm::Command::Release).is_ok() {
                                    channel.ready = false;
                                }
                                let _ = reply.send(Err(CoreError::NmdcPeerBusy));
                                continue;
                            }
                        }
                        if request.as_ref().is_some_and(|r| r.deadline > Instant::now() && !r.reply.is_closed()) {
                            let _ = reply.send(Err(CoreError::NmdcPeerBusy));
                            continue;
                        }
                        if !users.contains_key(&nick) || nick == cfg.nick || nick.contains([' ', '|', '$']) {
                            let _ = reply.send(Err(request_error("Участник недоступен")));
                            continue;
                        }
                        let secure = tls_supported && peer_tls.contains(&nick);
                        if matches!(download, Some(crate::transfer::NmdcDownload::Wallet(_))) && (!secure || !fdcx_supported) {
                            let _ = reply.send(Err(request_error("Для проверки адреса FDCX нужно согласованное TLS-соединение")));
                            continue;
                        }
                        let peer_active = users.get(&nick).and_then(|u| u.tcp_active);
                        let endpoint = cfg.transfers.nmdc_endpoint(secure, ip64 && hub_is_v6).filter(|_| peer_active != Some(true));
                        if let Some(addr) = endpoint {
                            let ip = users.get(&nick).and_then(|u| u.ip.parse().ok());
                            if !advertised_active {
                                if stream.write_all(&enc.encode(&nmdc_myinfo(cfg, true, local_addr.is_some(), ip64, ipv4_available))).await.is_err() { return false; }
                                advertised_active = true;
                            }
                            match cfg.transfers.expect_nmdc(ip, secure) {
                                Ok(receiver) => {
                                    report_hub_command(events, &cfg.url, true, "$ConnectToMe");
                                    let suffix = if secure { "S" } else { "" };
                                    if stream.write_all(&enc.encode(&format!("$ConnectToMe {nick} {addr}{suffix}|"))).await.is_err() { return false; }
                                    let manager = cfg.transfers.clone();
                                    let local = cfg.nick.clone();
                                    let hub = cfg.url.clone();
                                    let encoding = enc.clone();
                                    let mut reply = reply;
                                    tokio::spawn(async move {
                                        tokio::select! {
                                            _ = reply.closed() => {}
                                            result = manager.fetch_nmdc_incoming(receiver, secure, &local, &nick, &encoding, &identifier, &hub, download.as_ref()) => { let _ = reply.send(result); }
                                        }
                                    });
                                }
                                Err(error) => { let _ = reply.send(Err(error)); }
                            }
                            continue;
                        }
                        if peer_active == Some(false) && (local_addr.is_none() || !nat_peers.contains(&nick)) {
                            let _ = reply.send(Err(request_error("Оба участника в пассивном режиме NMDC. Нужен доступный входящий порт")));
                            continue;
                        }
                        report_hub_command(events, &cfg.url, true, "$RevConnectToMe");
                        let line = if actm && !secure && peer_active != Some(false) { format!("$RCTM {nick}|") } else { format!("$RevConnectToMe {} {nick}|", cfg.nick) };
                        if stream.write_all(&enc.encode(&line)).await.is_err() { return false; }
                        request = Some(PeerRequest { actm: line.starts_with("$RCTM "), nick, identifier, download, reply, deadline: Instant::now() + Duration::from_secs(30) });
                    }
                    HubCommand::ChangeNick(new_nick) => {
                        if !authenticated || !nick_change || !valid_nmdc_command_nick(&new_nick)
                            || enc.decode(&enc.encode(&new_nick)) != new_nick || users.contains_key(&new_nick)
                        {
                            let _ = events.send(EngineEvent::HubDiagnostic {
                                hub_url: cfg.url.clone(), message: "Хаб не согласовал смену ника или ник недопустим".into(),
                            });
                            continue;
                        }
                        if proposed_nick.as_ref().is_some_and(|(_, expires)| *expires > Instant::now()) { continue; }
                        let line = format!("$NickChange {} {new_nick}|", cfg.nick);
                        if stream.write_all(&enc.encode(&line)).await.is_err() { return false; }
                        proposed_nick = Some((new_nick, Instant::now() + Duration::from_secs(15)));
                    }
                    HubCommand::SetAway { away, message } => {
                        cfg.away = away;
                        cfg.away_message = message;
                        if authenticated {
                            let line = nmdc_myinfo(cfg, advertised_active, local_addr.is_some(), ip64, ipv4_available);
                            if stream.write_all(&enc.encode(&line)).await.is_err() { return false; }
                        }
                    }
                    HubCommand::RequestUserIps => {
                        requested_ips.clear();
                        pending_ip_batch = true;
                    }
                    HubCommand::Kick(nick) => {
                        let nick = nick.trim();
                        if authenticated && valid_nmdc_command_nick(nick) {
                            report_hub_command(events, &cfg.url, true, "$Kick");
                            if stream.write_all(&enc.encode(&format!("$Kick {nick}|"))).await.is_err() { return false; }
                        }
                    }
                    HubCommand::Redirect { nick, address, reason } => {
                        let nick = nick.trim();
                        if authenticated && valid_nmdc_command_nick(nick) && !address.trim().is_empty() {
                            report_hub_command(events, &cfg.url, true, "$OpForceMove");
                            let line = format!("$OpForceMove $Who:{nick}$Where:{}$Msg:{}|", address.trim(), dc_proto::escape_nmdc(&reason));
                            if stream.write_all(&enc.encode(&line)).await.is_err() { return false; }
                        }
                    }
                    HubCommand::MainChatTo { target, message } => {
                        if !authenticated || !mcto || !valid_nmdc_command_nick(&target) || !users.contains_key(&target) {
                            let _ = events.send(EngineEvent::HubDiagnostic {
                                hub_url: cfg.url.clone(), message: "Хаб не согласовал MCTo или участник недоступен".into(),
                            });
                            continue;
                        }
                        let line = format!("$MCTo: {target} ${} {}|", cfg.nick, dc_proto::escape_nmdc(&message));
                        if stream.write_all(&enc.encode(&line)).await.is_err() { return false; }
                        let _ = events.send(EngineEvent::Chat(ChatMessage {
                            hub_url: cfg.url.clone(), from: cfg.nick.clone(), to: Some(target), text: message,
                            timestamp: Utc::now().timestamp(), is_pm: false, outgoing: true,
                        }));
                    }
                    HubCommand::Say(text) => {
                        let line = format!("<{}> {}|", cfg.nick, dc_proto::escape_nmdc(&text));
                        if stream.write_all(&enc.encode(&line)).await.is_err() {
                            return false;
                        }
                    }
                    HubCommand::ReportFdcxTip { txid, reply } => {
                        if !authenticated || !fdcx_supported || !crate::nmdc_fdcx::valid_txid(&txid)
                            || !fdcx_hub_wallet.as_ref().is_some_and(|wallet| wallet.minimum_tip > 0) {
                            let _ = reply.send(Err(request_error("Хаб не принимает уведомления FDCX или указан неверный TXID")));
                            continue;
                        }
                        if reported_tips.len() >= 256 || !reported_tips.insert(txid.clone()) {
                            let _ = reply.send(Err(request_error("Уже отправлено уведомление FDCX или достигнут лимит сессии")));
                            continue;
                        }
                        if stream.write_all(format!("$FDCXT {txid}|").as_bytes()).await.is_err() { return false; }
                        let _ = reply.send(Ok(()));
                    }
                    HubCommand::VerifyFdcxRelay { nick, expected, mut reply } => {
                        let address = cfg.transfers.fdcx_local_address();
                        let source = cfg.fdcx_relay.clone().filter(|_| authenticated && fdcx_supported && !address.is_empty()
                            && !nick.contains([' ', '|', '$'])
                            && users.get(&nick).and_then(|user| user.fdcx.as_ref()) == Some(&expected));
                        let Some(endpoint) = source else {
                            let _ = reply.send(Err(request_error("Ретранслятор FDCX недоступен")));
                            continue;
                        };
                        let Ok(slot) = relay_slots.clone().try_acquire_owned() else {
                            let _ = reply.send(Err(request_error("Ретранслятор FDCX занят")));
                            continue;
                        };
                        let token = rand::random::<[u8; 16]>().iter().map(|byte| format!("{byte:02x}")).collect::<String>();
                        let line = format!("$FDCXR {nick} {token}|");
                        if stream.write_all(&enc.encode(&line)).await.is_err() { return false; }
                        let request = crate::nmdc_fdcx::RelayRequest {
                            endpoint, token, nick: cfg.nick.clone(), peer: nick, address,
                            expected, encoding: enc.clone(), tls: cfg.transfers.tls_material(), checking: true,
                        };
                        tokio::spawn(async move {
                            let _slot = slot;
                            tokio::select! {
                                _ = reply.closed() => {}
                                result = request.exchange() => { let _ = reply.send(result); }
                            }
                        });
                    }
                    HubCommand::OpenPrivateChannel { target, reply } => {
                        if cfg.chat_only {
                            let _ = reply.send(Err(request_error("Для NMDC включён режим «Только чат»")));
                            continue;
                        }
                        if !authenticated || !ccpm_supported || !tls_supported || !valid_ccpm_peer(cfg, &users, &target) {
                            let _ = reply.send(Err(request_error("Прямой личный чат CCPM недоступен")));
                            continue;
                        }
                        if ccpm_channels.contains_key(&target) || ccpm_waiting.contains_key(&target) {
                            let _ = reply.send(Ok(()));
                            continue;
                        }
                        if ccpm_channels.len() + ccpm_waiting.len() >= 32 {
                            let _ = reply.send(Err(request_error("Слишком много прямых личных чатов")));
                            continue;
                        }
                        let endpoint = cfg.transfers.nmdc_endpoint(true, ip64 && hub_is_v6)
                            .filter(|_| users.get(&target).and_then(|user| user.tcp_active) != Some(true));
                        let mut offered = false;
                        let line = if let Some(address) = endpoint {
                            let ip = users.get(&target).and_then(|user| user.ip.parse().ok());
                            let receiver = match cfg.transfers.expect_nmdc(ip, true) {
                                Ok(receiver) => receiver,
                                Err(error) => { let _ = reply.send(Err(error)); continue; }
                            };
                            ccpm_id += 1;
                            ccpm_channels.insert(target.clone(), start_ccpm(cfg, &enc, &target,
                                PrivateTransport::Listen(receiver), events, &ccpm_updates, ccpm_id));
                            offered = true;
                            format!("$ConnectToMe {target} {address}PS|")
                        } else {
                            format!("$RevConnectToMe {} {target} P|", cfg.nick)
                        };
                        if stream.write_all(&enc.encode(&line)).await.is_err() { return false; }
                        ccpm_waiting.insert(target, PrivateWaiting::new(offered));
                        let _ = reply.send(Ok(()));
                    }
                    HubCommand::FetchCcpmAttachment { target, hash, reply } => {
                        if let Some(channel) = ccpm_channels.get(&target).filter(|channel| channel.ready) {
                            if let Err(error) = channel.sender.try_send(crate::nmdc_ccpm::Command::Download(hash, reply)) {
                                if let crate::nmdc_ccpm::Command::Download(_, reply) = error.into_inner() {
                                    let _ = reply.send(Err(request_error("Канал CCPM занят")));
                                }
                            }
                        } else {
                            let _ = reply.send(Err(request_error("Прямой чат CCPM закрыт")));
                        }
                    }
                    HubCommand::PrivateMessage { target, message } => {
                        if let Some(channel) = ccpm_channels.get(&target).filter(|channel| channel.ready && !channel.sender.is_closed()) {
                            if channel.sender.try_send(crate::nmdc_ccpm::Command::Message(message)).is_err() {
                                let _ = events.send(EngineEvent::HubDiagnostic {
                                    hub_url: cfg.url.clone(), message: "CCPM · буфер сообщений заполнен".into(),
                                });
                            }
                        } else if let Some(waiting) = ccpm_waiting.get_mut(&target) {
                            if waiting.messages.len() < 24 { waiting.messages.push(message); }
                            else {
                                let _ = events.send(EngineEvent::HubDiagnostic {
                                    hub_url: cfg.url.clone(), message: "CCPM · буфер сообщений заполнен".into(),
                                });
                            }
                        } else if send_nmdc_private(&mut stream, cfg, &enc, events, target, message).await.is_err() {
                            return false;
                        }
                    }
                    HubCommand::Search { text, tth, .. } => {
                        if cfg.chat_only { continue; }
                        let active = cfg.udp_search.as_ref().and_then(|udp| udp.endpoint(ip64 && hub_is_v6)).zip(remote_addr)
                            .filter(|_| cfg.transfers.nmdc_endpoint(false, ip64 && hub_is_v6).is_some());
                        let source = active.map(|(address, _)|address.to_string()).unwrap_or_else(|| format!("Hub:{}", cfg.nick));
                        if active.is_some() && !advertised_active {
                            if stream.write_all(&enc.encode(&nmdc_myinfo(cfg, true, local_addr.is_some(), ip64, ipv4_available))).await.is_err() { return false; }
                            advertised_active = true;
                        }
                        let line = if let Some(ref h) = tth {
                            if short_tth && h.parse::<dc_proto::TthValue>().is_ok() {
                                if active.is_some() { format!("$SA {h} {source}|") }
                                else { format!("$SP {h} {}|", cfg.nick) }
                            } else {
                            format!("$Search {source} F?T?0?9?TTH:{h}|")
                            }
                        } else {
                            let q = dc_proto::escape_nmdc(&text).replace(' ', "$");
                            format!("$Search {source} F?F?0?1?{q}|")
                        };
                        let bytes = enc.encode(&line);
                        let chars = tth.as_ref().map_or_else(|| text.trim().chars().count(), |hash| hash.len() + 4);
                        let share = storage.share_stats().map_or(cfg.share_bytes, |(_, bytes)| bytes);
                        if let Err(reason) = search_rules.allow(chars, bytes.len().saturating_sub(1), share, active.is_some()) {
                            let _ = events.send(EngineEvent::Chat(ChatMessage {
                                hub_url: cfg.url.clone(), from: "FrostDC".into(), to: None,
                                text: reason.into(), timestamp: Utc::now().timestamp(), is_pm: false, outgoing: false,
                            }));
                            continue;
                        }
                        if let Some((_, remote)) = active {
                            if let Some(udp) = &cfg.udp_search { udp.expect(&cfg.url, remote, &connected_url.host, &enc); }
                        }
                        if stream.write_all(&bytes).await.is_err() {
                            return false;
                        }
                    }
                }
            }
            res = stream.read(&mut read_buf) => {
                let n = match res {
                    Ok(0) | Err(_) => return false,
                    Ok(n) => n,
                };
                if let Some(pipe) = &mut compression_pipe {
                    match pipe.decode(&read_buf[..n], &mut pending, input_limit) {
                        Some(true) => compression_pipe = None,
                        Some(false) => {}
                        None => {
                            routing.reason = Some("Некорректный сжатый поток NMDC".into());
                            return false;
                        }
                    }
                } else {
                    pending.extend_from_slice(&read_buf[..n]);
                }
                if pending.len() > input_limit {
                    routing.reason = Some("Хаб превысил лимит входящих данных NMDC".into());
                    return false;
                }
                let mut expanded_blocks = 0;
                let mut changed = false;
                while let Some(pos) = pending.iter().position(|&b| b == b'|') {
                    let frame: Vec<u8> = pending.drain(..=pos).collect();
                    let frame = &frame[..frame.len() - 1];
                    if frame.is_empty() {
                        continue;
                    }
                    if frame == b"$ZOn" || frame.starts_with(b"$Z ") {
                        expanded_blocks += 1;
                        if expanded_blocks > 64 { return false; }
                        if frame == b"$ZOn" {
                            if compression_pipe.is_some() { return false; }
                            let mut pipe = crate::nmdc_zlib::Pipe::new();
                            let bytes = std::mem::take(&mut pending);
                            match pipe.decode(&bytes, &mut pending, input_limit) {
                                Some(true) => {}
                                Some(false) => compression_pipe = Some(pipe),
                                None => return false,
                            }
                        } else {
                            let Some(mut expanded) = crate::nmdc_zlib::line(&frame[3..], input_limit - pending.len()) else { return false; };
                            expanded.append(&mut pending);
                            pending = expanded;
                        }
                        continue;
                    }
                    if detecting && !frame.starts_with(b"$SR ") {
                        if let Some(selected) = detect_charset(frame) {
                            enc = selected;
                            detecting = false;
                        }
                    }
                    let name = frame.split(|&byte| byte == b' ').next().unwrap_or_default();
                    if matches!(name, b"$Lock" | b"$Supports" | b"$Hello" | b"$GetPass" | b"$BadPass" | b"$ConnectToMe" | b"$RevConnectToMe" | b"$SearchRule" | b"$GetHubURL" | b"$ForceMove" | b"$HubIsFull") {
                        if let Ok(name) = std::str::from_utf8(name) {
                            report_hub_command(events, &cfg.url, false, name);
                        }
                    }
                    let frame_encoding = if cfg.encoding.eq_ignore_ascii_case("auto") && frame.starts_with(b"$SR ") {
                        detect_charset(frame).unwrap_or_else(|| enc.clone())
                    } else { enc.clone() };
                    if cfg.chat_only && matches!(name, b"$Search" | b"$SR" | b"$SA" | b"$SP" | b"$ConnectToMe" | b"$RevConnectToMe") {
                        continue;
                    }
                    let command = NmdcCommand::parse_bytes(frame, &frame_encoding);
                    let command = if short_tth && matches!(name, b"$SA" | b"$SP") {
                        let decoded = frame_encoding.decode(frame);
                        let mut fields = decoded.split_ascii_whitespace();
                        let (kind, hash, requester) = (fields.next(), fields.next(), fields.next());
                        match (kind, hash, requester, fields.next()) {
                            (Some(kind), Some(hash), Some(requester), None) if hash.parse::<dc_proto::TthValue>().is_ok() => {
                                let source = if kind == "$SP" { format!("Hub:{requester}") } else { requester.to_owned() };
                                NmdcCommand::Search { source, params: format!("F?T?0?9?TTH:{hash}") }
                            }
                            _ => continue,
                        }
                    } else { command };
                    match command {
                        NmdcCommand::Lock { lock, .. } => {
                            if is_extended_lock(&lock) {
                                let addressing = if cfg.ip64 { "IPv4 IP64" } else { "NATIP6" };
                                let wallet_feature = if cfg.transfers.fdcx_local_address().is_empty() { "" } else { " FDCX" };
                                let chat_only = if cfg.chat_only { " ChatOnly" } else { "" };
                                let features = format!("$Supports NoGetINFO UserCommand UserIP2 MCTo IN NickChange ClientNick TTHSearch TTHS ACTM TLS Avatar HubTopic HubURL {addressing} CCPM FailOver NickRule ZPipe0 ZLine NoHello QuickList SaltPass PortTest{wallet_feature}{chat_only}|");
                                let _ = stream.write_all(features.as_bytes()).await;
                            }
                            let key = lock_to_key(&lock);
                            let mut key_cmd = b"$Key ".to_vec();
                            key_cmd.extend_from_slice(&key);
                            key_cmd.push(b'|');
                            let _ = stream.write_all(&key_cmd).await;
                            if !sent_nick {
                                let delay = if is_extended_lock(&lock) { 200 } else { 0 };
                                identify_at = Some(Instant::now() + Duration::from_millis(delay));
                            }
                        }
                        NmdcCommand::Supports(features) => {
                            salted_login |= features.iter().any(|feature| feature == "SaltPass");
                            if !sent_nick {
                                quicklist = features.iter().any(|feature| feature == "QuickList");
                                if identify_at.is_some() { identify_at = Some(Instant::now()); }
                            }
                            fdcx_supported |= !cfg.transfers.fdcx_local_address().is_empty()
                                && features.iter().any(|feature| feature == "FDCX");
                            ccpm_supported |= features.iter().any(|feature| feature == "CCPM");
                            avatar_supported |= features.iter().any(|feature| feature == "Avatar");
                            nick_change |= features.iter().any(|name| name == "NickChange") && features.iter().any(|name| name == "ClientNick");
                            mcto |= features.iter().any(|name| name == "MCTo");
                            actm |= features.iter().any(|feature| feature == "ACTM");
                            short_tth |= features.iter().any(|feature| feature == "TTHS");
                            tls_supported |= features.iter().any(|feature| feature == "TLS");
                            nat_ip6 |= !cfg.ip64 && features.iter().any(|feature| feature == "NATIP6");
                            ip64 |= cfg.ip64 && features.iter().any(|feature| feature == "IP64");
                            failover_supported |= features.iter().any(|feature| feature == "FailOver");
                            user_ip2_supported |= features.iter().any(|feature| feature == "UserIP2");
                            port_test_supported |= features.iter().any(|feature| feature == "PortTest");
                            tls_supported |= nat_ip6;
                            let _ = events.send(EngineEvent::NmdcFeatures { hub_url: cfg.url.clone(), avatar: avatar_supported, tls: tls_supported });
                            if cfg.encoding.eq_ignore_ascii_case("auto") && features.iter().any(|f| f.eq_ignore_ascii_case("UTF8")) {
                                enc = NmdcEncoding::utf8();
                                detecting = false;
                            }
                        }
                        NmdcCommand::GetPass => {
                            let is_original = HubUrl::parse(&cfg.url).ok().as_ref() == Some(connected_url);
                            if cfg.password.is_empty() || !is_original {
                                routing.reason = Some("Для входа нужен пароль из настроек этого хаба".into());
                                return true;
                            }
                            if cfg.password.contains(['|', '\r', '\n', '\0']) {
                                routing.reason = Some("Пароль содержит недопустимые символы NMDC".into());
                                return true;
                            }
                            let line = format!("$MyPass {}|", cfg.password);
                            if stream.write_all(&enc.encode(&line)).await.is_err() { return false; }
                        }
                        NmdcCommand::BadPass | NmdcCommand::ValidateDenied => {
                            routing.reason = Some("Хаб отклонил ник или пароль".into());
                            return true;
                        }
                        NmdcCommand::HubIsFull => {
                            routing.reason = Some("Хаб NMDC переполнен".into());
                            return false;
                        }
                        NmdcCommand::ForceMove(address) => {
                            routing.redirect = nmdc_redirect(connected_url, &address);
                            if routing.redirect.is_none() {
                                routing.reason = Some("Хаб предложил неподдерживаемый адрес перенаправления".into());
                                return true;
                            }
                            return false;
                        }
                        NmdcCommand::Hello(nick) => {
                            if nick == cfg.nick && !authenticated {
                                authenticated = true;
                                let _ = stream.write_all(b"$Version 1,0091|").await;
                                advertised_active = cfg.transfers.nmdc_endpoint(false, ip64 && hub_is_v6).is_some() || cfg.transfers.nmdc_endpoint(true, ip64 && hub_is_v6).is_some();
                                if !quicklist {
                                    let myinfo = format!("{}$GetNickList|", nmdc_myinfo(cfg, advertised_active, local_addr.is_some(), ip64, ipv4_available));
                                    if stream.write_all(&enc.encode(&myinfo)).await.is_err() { return false; }
                                }
                                let _ = events.send(EngineEvent::HubStatus {
                                    hub_url: cfg.url.clone(),
                                    status: "Connected (NMDC)".into(),
                                    connected: true,
                                });
                            }
                        }
                        NmdcCommand::RevConnectToMe { from, to }
                            if authenticated && ccpm_supported && tls_supported && to == format!("{} P", cfg.nick) =>
                        {
                            if !valid_ccpm_peer(cfg, &users, &from)
                                || ccpm_channels.contains_key(&from) || ccpm_waiting.len() >= 32 { continue; }
                            let line = if let Some(address) = cfg.transfers.nmdc_endpoint(true, ip64 && hub_is_v6) {
                                let ip = users.get(&from).and_then(|user| user.ip.parse().ok());
                                let Ok(receiver) = cfg.transfers.expect_nmdc(ip, true) else { continue; };
                                ccpm_id += 1;
                                ccpm_channels.insert(from.clone(), start_ccpm(cfg, &enc, &from,
                                    PrivateTransport::Listen(receiver), events, &ccpm_updates, ccpm_id));
                                format!("$ConnectToMe {from} {address}PS|")
                            } else if let Some(local) = local_addr.filter(|local| local.is_ipv4() && nat_peers.contains(&from)) {
                                format!("$ConnectToMe {from} {local}NPS {}|", cfg.nick)
                            } else { continue; };
                            ccpm_waiting.entry(from).or_insert_with(|| PrivateWaiting::new(true)).offered = true;
                            if stream.write_all(&enc.encode(&line)).await.is_err() { return false; }
                        }
                        NmdcCommand::RevConnectToMe { from, to } if to == cfg.nick => {
                            if from != cfg.nick && users.contains_key(&from) && !from.contains([' ', '|', '$']) {
                                let secure = tls_supported && peer_tls.contains(&from);
                                if let Some(address) = cfg.transfers.nmdc_endpoint(secure, ip64 && hub_is_v6) {
                                    let ip = users.get(&from).and_then(|u| u.ip.parse().ok());
                                    if let Ok(receiver) = cfg.transfers.expect_nmdc(ip, secure) {
                                        let suffix = if secure { "S" } else { "" };
                                        let line = format!("$ConnectToMe {from} {address}{suffix}|");
                                        if stream.write_all(&enc.encode(&line)).await.is_err() { return false; }
                                        let (manager, nick, encoding, hub) = (cfg.transfers.clone(), cfg.nick.clone(), enc.clone(), cfg.url.clone());
                                        tokio::spawn(async move {
                                            let _ = tokio::time::timeout(Duration::from_secs(300),
                                                manager.serve_nmdc_incoming(receiver, secure, &nick, &from, &encoding, &hub, None)).await;
                                        });
                                    }
                                } else if nat_peers.contains(&from) && offer.as_ref().is_none_or(|(_, deadline, _)| *deadline <= Instant::now()) {
                                    if let Some(local) = local_addr {
                                        let suffix = if secure { "NS" } else { "N" };
                                        let line = format!("$ConnectToMe {from} {local}{suffix} {}|", cfg.nick);
                                        if stream.write_all(&enc.encode(&line)).await.is_err() { return false; }
                                        offer = Some((from, Instant::now() + Duration::from_secs(15), secure));
                                    }
                                }
                            }
                        }
                        NmdcCommand::Raw(line) if actm && authenticated && !cfg.chat_only && line.starts_with("$RCTM ") => {
                            let peer = &line[6..];
                            if peer == cfg.nick || peer.contains([' ', '|', '$']) || !users.contains_key(peer) {
                                continue;
                            }
                            let Some(endpoint) = cfg.transfers.nmdc_endpoint(false, ip64 && hub_is_v6) else { continue; };
                            let ip = users.get(peer).and_then(|user| user.ip.parse().ok());
                            let Ok(receiver) = cfg.transfers.expect_nmdc(ip, false) else { continue; };
                            actm_id = actm_id.wrapping_add(1);
                            let token = actm_id;
                            let line = format!("$CTM {peer}${}${token:04X}|", endpoint.port());
                            if stream.write_all(&enc.encode(&line)).await.is_err() { return false; }
                            let (manager, nick, peer, encoding, hub) = (cfg.transfers.clone(), cfg.nick.clone(), peer.to_owned(), enc.clone(), cfg.url.clone());
                            tokio::spawn(async move {
                                let _ = tokio::time::timeout(Duration::from_secs(300),
                                    manager.serve_nmdc_incoming(receiver, false, &nick, &peer, &encoding, &hub, Some(token))).await;
                            });
                        }
                        NmdcCommand::Raw(line) if actm && authenticated && !cfg.chat_only && line.starts_with("$CTM ") => {
                            let mut fields = line[5..].split('$');
                            let (Some(ip), Some(port), Some(token), None) = (fields.next(), fields.next(), fields.next(), fields.next()) else { continue; };
                            let (Ok(port), Ok(id)) = (port.parse(), u16::from_str_radix(token, 16)) else { continue; };
                            if token.len() != 4 || !token.bytes().all(|byte| byte.is_ascii_hexdigit()) { continue; }
                            let Some(address) = peer_address(ip.trim_matches(['[', ']']), port, cfg.allow_private_peers) else { continue; };
                            if !request.as_ref().is_some_and(|request| request.actm) { continue; }
                            let Some(mut pending) = request.take().filter(|request| request.deadline > Instant::now() && !request.reply.is_closed()) else { continue; };
                            let (manager, nick, encoding, hub) = (cfg.transfers.clone(), cfg.nick.clone(), enc.clone(), cfg.url.clone());
                            tokio::spawn(async move {
                                tokio::select! {
                                    _ = pending.reply.closed() => {}
                                    result = manager.fetch_nmdc(address, false, &nick, &pending.nick, &encoding, &pending.identifier, &hub, pending.download.as_ref(), Some(id)) => {
                                        let _ = pending.reply.send(result);
                                    }
                                }
                            });
                        }
                        NmdcCommand::Raw(ref line) if line.starts_with("$ConnectToMe ") => {
                            if let Some((target, address, sender, role)) = ccpm_connect_frame(line) {
                                if !authenticated || !ccpm_supported || !tls_supported || target != cfg.nick
                                    || !valid_ccpm_peer(cfg, &users, sender)
                                    || peer_address(&address.ip().to_string(), address.port(), cfg.allow_private_peers).is_none() {
                                    continue;
                                }
                                let requested = ccpm_waiting.get(sender);
                                let ccpm_route = match role {
                                    None if address.is_ipv4() || ip64 => PrivateTransport::Connect(address),
                                    Some(role) if requested.is_some() && (role == 'N' || requested.is_some_and(|waiting| waiting.offered)) => {
                                        let local = if address.is_ipv6() {
                                            if nat_ip6 { proved_v6 } else { None }
                                        } else { local_addr.filter(|local| local.is_ipv4()) };
                                        let Some(local) = local else { continue; };
                                        if role == 'N' {
                                            let advertised = local_addr.unwrap_or(local);
                                            let line = format!("$ConnectToMe {sender} {advertised}RPS|");
                                            if stream.write_all(&enc.encode(&line)).await.is_err() { return false; }
                                        }
                                        PrivateTransport::Nat { local, remote: address, server: role == 'R' }
                                    }
                                    _ => continue,
                                };
                                let preferred_connector = enc.encode(&cfg.nick) > enc.encode(sender);
                                let connecting = !matches!(ccpm_route, PrivateTransport::Nat { server: true, .. });
                                if ccpm_channels.get(sender).is_some_and(|channel| channel.connecting == preferred_connector || connecting != preferred_connector) {
                                    continue;
                                }
                                if ccpm_channels.len() >= 32 && !ccpm_channels.contains_key(sender) { continue; }
                                ccpm_waiting.entry(sender.to_owned()).or_insert_with(|| PrivateWaiting::new(false));
                                ccpm_id += 1;
                                ccpm_channels.insert(sender.to_owned(), start_ccpm(cfg, &enc, sender,
                                    ccpm_route, events, &ccpm_updates, ccpm_id));
                                continue;
                            }
                            match crate::nmdc_nat::parse(line) {
                                Some(crate::nmdc_nat::Frame::Proof { target, address, token })
                                    if target == cfg.nick && nat_ip6 && !proof_started
                                    && peer_address(&address.ip().to_string(), address.port(), cfg.allow_private_peers).is_some() =>
                                {
                                    if let Some(local) = local_addr {
                                        proof_started = true;
                                        let token = token.to_owned();
                                        let tx = proof_tx.clone();
                                        let events = events.clone();
                                        let hub_url = cfg.url.clone();
                                        tokio::spawn(async move {
                                            let result = async {
                                                let socket = crate::nmdc_nat::socket(true)?;
                                                let bind = if local.is_ipv6() {
                                                    local
                                                } else {
                                                    let route = UdpSocket::bind("[::]:0").await?;
                                                    route.connect(address).await?;
                                                    let mut routed = route.local_addr()?;
                                                    routed.set_port(local.port());
                                                    routed
                                                };
                                                socket.bind(bind)?;
                                                let mut tcp = socket.connect(address).await?;
                                                let local = tcp.local_addr()?;
                                                tcp.write_all(format!("$MyNick {token}|").as_bytes()).await?;
                                                Ok::<_, std::io::Error>(local)
                                            };
                                            match tokio::time::timeout(Duration::from_secs(8), result).await {
                                                Ok(Ok(local)) => { let _ = tx.send(local).await; }
                                                failure => {
                                                    let message = match failure {
                                                        Ok(Err(error)) => format!("NATIP6: подтверждение IPv6 не удалось ({error})"),
                                                        _ => "NATIP6: время подтверждения IPv6 истекло".to_owned(),
                                                    };
                                                    let _ = events.send(EngineEvent::HubDiagnostic { hub_url, message });
                                                }
                                            }
                                        });
                                    }
                                }
                                Some(crate::nmdc_nat::Frame::Connect { target, address, sender, secure, response })
                                    if target == cfg.nick && (!secure || tls_supported)
                                    && peer_address(&address.ip().to_string(), address.port(), cfg.allow_private_peers).is_some() =>
                                {
                                    let local = if address.is_ipv6() {
                                        if nat_ip6 && secure { proved_v6 } else { None }
                                    } else { local_addr.filter(|local| local.is_ipv4()) };
                                    let Some(local) = local else { continue; };
                                    let expected = if response {
                                        offer.as_ref().filter(|(nick, deadline, offered_tls)| {
                                            *deadline > Instant::now() && *offered_tls == secure
                                            && sender.is_none_or(|sender| sender == nick) && (!address.is_ipv6() || sender.is_some())
                                        }).map(|(nick, _, _)| nick.as_str())
                                    } else {
                                        request.as_ref().filter(|req| !req.reply.is_closed() && req.deadline > Instant::now() && Some(req.nick.as_str()) == sender)
                                            .map(|req| req.nick.as_str())
                                    };
                                    let Some(expected) = expected else { continue; };
                                    if round.as_ref().is_none_or(|round| round.nick != expected || round.response != response) {
                                        if round.is_some() { continue; }
                                        if !response {
                                            let advertised = local_addr.unwrap_or(local);
                                            let suffix = if secure { "RS" } else { "R" };
                                            let line = format!("$ConnectToMe {expected} {advertised}{suffix}|");
                                            if stream.write_all(&enc.encode(&line)).await.is_err() { return false; }
                                        }
                                        round = Some(NatRound { nick: expected.to_owned(), response,
                                            start_at: Instant::now() + Duration::from_millis(400), candidates: Vec::new() });
                                    }
                                    if let Some(round) = &mut round {
                                        let candidate = (local, address, secure);
                                        if round.candidates.len() < 4 && !round.candidates.contains(&candidate) { round.candidates.push(candidate); }
                                    }
                                }
                                _ => {}
                            }
                        }
                        NmdcCommand::ConnectToMe { nick, address, port, tls } if nick == cfg.nick => {
                            if let Some(addr) = peer_address(&address, port, cfg.allow_private_peers) {
                                if addr.is_ipv6() && !ip64 { continue; }
                                if ip64 && hub_is_v6 && !sent_ipv4_probe && addr.is_ipv4()
                                    && !tls && addr.port() == connected_url.port
                                    && tokio::time::timeout(Duration::from_secs(2), tokio::net::lookup_host(connected_url.socket_addr_str()))
                                        .await.is_ok_and(|addrs| addrs.is_ok_and(|mut addrs| addrs.any(|candidate| candidate == addr)))
                                {
                                    sent_ipv4_probe = true;
                                    let greeting = enc.encode(&format!("$MyNick {}|", cfg.nick));
                                    tokio::spawn(async move {
                                        if let Ok(Ok(mut probe)) = tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(addr)).await {
                                            let _ = probe.write_all(&greeting).await;
                                        }
                                    });
                                    continue;
                                }
                                if let Some(mut r) = request.take().filter(|r| r.deadline > Instant::now() && !r.reply.is_closed()) {
                                    let manager = cfg.transfers.clone();
                                    let local_nick = cfg.nick.clone();
                                    let hub = cfg.url.clone();
                                    let encoding = enc.clone();
                                    tokio::spawn(async move {
                                        tokio::select! {
                                            _ = r.reply.closed() => {}
                                            result = manager.fetch_nmdc(addr, tls, &local_nick, &r.nick, &encoding, &r.identifier, &hub, r.download.as_ref(), None) => { let _ = r.reply.send(result); }
                                        }
                                    });
                                } else {
                                    let mut matches = users.values().filter(|user| {
                                        !user.is_bot && user.nick != cfg.nick && user.ip.parse::<IpAddr>().ok()
                                            .is_some_and(|ip| ip.to_canonical() == addr.ip().to_canonical())
                                    });
                                    if let (Some(peer), None) = (matches.next(), matches.next()) {
                                        let (manager, nick, peer, encoding, hub) = (cfg.transfers.clone(), cfg.nick.clone(), peer.nick.clone(), enc.clone(), cfg.url.clone());
                                        tokio::spawn(async move {
                                            let _ = tokio::time::timeout(Duration::from_secs(300),
                                                manager.serve_nmdc_outgoing(addr, tls, &nick, &peer, &encoding, &hub)).await;
                                        });
                                    }
                                }
                            }
                        }
                        NmdcCommand::UserCommand(raw) => {
                            let mut parts = raw.splitn(3, ' ');
                            let kind = parts.next().unwrap_or("");
                            let context: u8 = parts.next().and_then(|v| v.parse().ok()).unwrap_or(0);
                            if context & 2 != 0 {
                                if kind == "255" {
                                    commands.clear();
                                } else if matches!(kind, "1" | "2") && commands.len() < 64 {
                                    if let Some((label, template)) = parts.next().and_then(|rest| rest.split_once('$')) {
                                        let template = dc_proto::unescape_nmdc(template);
                                        if !label.is_empty() && label.len() <= 160 && template.len() <= 2048 {
                                            commands.insert(label.to_owned(), template);
                                        }
                                    }
                                }
                                publish_commands(events, &cfg.url, &commands);
                            }
                        }
                        NmdcCommand::Raw(line) if authenticated && fdcx_supported && line.starts_with("$FDCXR ") => {
                            let Some((peer, token)) = line[7..].split_once(' ') else { continue; };
                            let address = cfg.transfers.fdcx_local_address();
                            if address.is_empty() || !crate::nmdc_fdcx::relay_token(token) || peer == cfg.nick { continue; }
                            let (Some(endpoint), Some(expected)) = (
                                cfg.fdcx_relay.clone(),
                                users.get(peer).filter(|user| !user.is_bot).and_then(|user| user.fdcx.clone()),
                            ) else { continue; };
                            let Ok(slot) = relay_slots.clone().try_acquire_owned() else { continue; };
                            let request = crate::nmdc_fdcx::RelayRequest {
                                endpoint, token: token.to_owned(), nick: cfg.nick.clone(), peer: peer.to_owned(),
                                address, expected, encoding: enc.clone(), tls: cfg.transfers.tls_material(), checking: false,
                            };
                            tokio::spawn(async move { let _slot = slot; let _ = request.exchange().await; });
                        }
                        NmdcCommand::Raw(line) if fdcx_supported && line.starts_with("$FDCXH") => {
                            let own = cfg.transfers.fdcx_local_address();
                            let wallet = (|| {
                                let mut fields = line.strip_prefix("$FDCXH ")?.split_ascii_whitespace();
                                let address = fields.next()?;
                                let minimum_tip = fields.next()?.parse().ok()?;
                                if fields.next().is_some() || crate::nmdc_fdcx::address_network(address)? != crate::nmdc_fdcx::address_network(&own)? {
                                    return None;
                                }
                                Some(crate::FdcxHubWallet { address: address.to_owned(), minimum_tip,
                                    pinned_hub: connected_url.protocol.is_tls() && connected_url.keyprint.is_some(),
                                    payer_tag: crate::nmdc_fdcx::tip_tag(&fdcx_hub_name, &enc.encode(&cfg.nick)),
                                })
                            })();
                            fdcx_hub_wallet = wallet.clone();
                            let _ = events.send(EngineEvent::FdcxHubWallet { hub_url: cfg.url.clone(), wallet });
                        }
                        NmdcCommand::Raw(line) if fdcx_supported && line.starts_with("$FDCX ") => {
                            let own = cfg.transfers.fdcx_local_address();
                            for value in line[6..].split("$$").take(100_000) {
                                let mut fields = value.split_ascii_whitespace();
                                let Some(nick) = fields.next() else { continue; };
                                if nick.len() > 160 || nick.contains(['$', '|']) { continue; }
                                match (fields.next(), fields.next(), fields.next()) {
                                    (None, None, None) => {
                                        if let Some(user) = users.get_mut(nick) { user.fdcx = None; changed = true; }
                                    }
                                    (Some(address), Some(keyprint), None) => {
                                        if let Some(wallet) = crate::nmdc_fdcx::parse_wallet(address, keyprint, &own) {
                                            if users.len() < 100_000 || users.contains_key(nick) {
                                                users.entry(nick.to_owned()).or_insert_with(|| OnlineUser {
                                                    nick: nick.to_owned(), ..Default::default()
                                                }).fdcx = Some(wallet);
                                                changed = true;
                                            }
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                        NmdcCommand::Raw(line) if ccpm_supported && line.starts_with("$CCPM ") => {
                            if let Some((nick, reason)) = line[6..].split_once(' ') {
                                if matches!(reason, "off" | "unreachable" | "denied") {
                                    if let Some(waiting) = ccpm_waiting.get_mut(nick) { waiting.until = Instant::now(); }
                                }
                            }
                        }
                        NmdcCommand::Raw(line) if port_test_supported && line.starts_with("$PortTest ")
                            && last_port_test.is_some_and(|last| last.elapsed() < Duration::from_secs(30)) =>
                        {
                            let mut parts = line.trim_start_matches("$PortTest ").split_ascii_whitespace();
                            let first = parts.next().unwrap_or("");
                            let second = parts.next().unwrap_or("");
                            let message = if first == "busy" {
                                Some("PortTest · Хаб занят".to_owned())
                            } else if first == "ip" && second.parse::<IpAddr>().is_ok() {
                                Some(format!("PortTest · Внешний IP {second}"))
                            } else if let Ok(port) = first.parse::<u16>() {
                                match second {
                                    "ok" => Some(format!("PortTest · TCP {port} доступен")),
                                    "fail" => Some(format!("PortTest · TCP {port} недоступен")),
                                    "udp" => {
                                        if let (Some(udp), Some(remote), Some(token)) = (&cfg.udp_search, remote_addr, parts.next()) {
                                            if port == udp.port() {
                                                udp.expect_port_probe(remote.ip(), &cfg.url, token);
                                            }
                                        }
                                        None
                                    }
                                    _ => None,
                                }
                            } else { None };
                            if let Some(message) = message {
                                let _ = events.send(EngineEvent::HubDiagnostic { hub_url: cfg.url.clone(), message });
                            }
                        }
                        NmdcCommand::Raw(line) if salted_login && line.starts_with("$GetPass ") => {
                            let salt = line.trim_start_matches("$GetPass ").trim();
                            let is_original = HubUrl::parse(&cfg.url).ok().as_ref() == Some(connected_url);
                            if cfg.password.is_empty() || !is_original {
                                routing.reason = Some("Для входа нужен пароль из настроек этого хаба".into());
                                return true;
                            }
                            let Some(salt) = (salt.len() <= 1024).then(|| decode_base32(salt).ok()).flatten().filter(|salt| !salt.is_empty()) else {
                                routing.reason = Some("Хаб прислал некорректный SaltPass".into());
                                return true;
                            };
                            let mut password = enc.encode(&cfg.password);
                            password.extend_from_slice(&salt);
                            let response = dc_proto::encode_base32(&dc_proto::tiger_digest(&password));
                            let line = format!("$MyPass {response}|");
                            if stream.write_all(line.as_bytes()).await.is_err() { return false; }
                        }
                        NmdcCommand::Raw(line) if line == "$OpList" && quicklist && sent_nick && !authenticated => {
                            authenticated = true;
                            let _ = events.send(EngineEvent::HubStatus {
                                hub_url: cfg.url.clone(), status: "Connected (NMDC)".into(), connected: true,
                            });
                        }
                        NmdcCommand::Raw(line) if failover_supported && (line == "$FailOver" || line.starts_with("$FailOver ")) => {
                            let mut unique = std::collections::HashSet::new();
                            routing.alternates = Some(line.strip_prefix("$FailOver ").unwrap_or("")
                                .split(',').filter_map(|address| nmdc_redirect(connected_url, address))
                                .filter(|url| unique.insert(url.clone())).take(8).collect());
                        }
                        NmdcCommand::Raw(line) if line.starts_with("$NickRule ") => {
                            let rules = dc_proto::unescape_nmdc(line.trim_start_matches("$NickRule "));
                            let text: String = rules.chars().take(240).collect();
                            let _ = events.send(EngineEvent::HubDiagnostic {
                                hub_url: cfg.url.clone(), message: format!("Требования к нику · {text}"),
                            });
                        }
                        NmdcCommand::Raw(line) if line.starts_with("$BadNick ") => {
                            let rule = dc_proto::unescape_nmdc(line.trim_start_matches("$BadNick "));
                            let text: String = rule.chars().take(240).collect();
                            routing.reason = Some(format!("Ник отклонён хабом · {text}"));
                            return true;
                        }
                        NmdcCommand::Raw(line) if line == "$GetHubURL" => {
                            let mut address = connected_url.clone();
                            address.keyprint = None;
                            let line = format!("$MyHubURL {}|", address.normalized());
                            if stream.write_all(&enc.encode(&line)).await.is_err() { return false; }
                        }
                        NmdcCommand::Raw(line) if line == "$SearchRule" || line.starts_with("$SearchRule ") => {
                            search_rules = NmdcSearchRules::parse(line.strip_prefix("$SearchRule ").unwrap_or(""));
                        }
                        NmdcCommand::HubTopic(topic) => {
                            let _ = events.send(EngineEvent::HubTopic { hub_url: cfg.url.clone(), topic });
                        }
                        NmdcCommand::Raw(line) if line.starts_with("$SetIcon ") || line.starts_with("$SetLogo ") => {
                            if let Some((kind, url)) = line.split_once(' ') {
                                let _ = events.send(EngineEvent::HubImage { hub_url: cfg.url.clone(), url: url.trim().to_owned(), preferred: kind == "$SetIcon" });
                            }
                        }
                        NmdcCommand::Raw(line) if avatar_supported && line.starts_with("$Avatar ") => {
                            let payload = line.trim_start_matches("$Avatar ").trim();
                            if payload.is_empty() || payload.starts_with("https://") || payload.starts_with("http://") {
                                let _ = events.send(EngineEvent::HubImage { hub_url: cfg.url.clone(), url: payload.to_owned(), preferred: true });
                            } else {
                                let list = payload.strip_suffix("$$").unwrap_or(payload);
                                for item in list.split("$$").filter(|item| !item.is_empty()) {
                                    let (nick, hash) = item.rsplit_once(' ').filter(|(_, h)| h.parse::<dc_proto::TthValue>().is_ok()).unwrap_or((item, ""));
                                    if !nick.is_empty() && users.len() < 100_000 {
                                        users.entry(nick.to_owned()).or_insert_with(|| OnlineUser { nick: nick.into(), ..Default::default() }).avatar_tth = hash.to_owned();
                                        changed = true;
                                    }
                                }
                            }
                        }
                        NmdcCommand::HubName(name) => {
                            if let Some(raw) = frame.strip_prefix(b"$HubName ") {
                                fdcx_hub_name = raw[..raw.len().min(1024)].to_vec();
                                if let Some(wallet) = fdcx_hub_wallet.as_mut() {
                                    wallet.payer_tag = crate::nmdc_fdcx::tip_tag(&fdcx_hub_name, &enc.encode(&cfg.nick));
                                    let _ = events.send(EngineEvent::FdcxHubWallet {
                                        hub_url: cfg.url.clone(), wallet: Some(wallet.clone()),
                                    });
                                }
                            }
                            let _ = events.send(EngineEvent::HubName {
                                hub_url: cfg.url.clone(),
                                name,
                            });
                        }
                        NmdcCommand::Chat { nick, message } => {
                            let _ = events.send(EngineEvent::Chat(ChatMessage {
                                hub_url: cfg.url.clone(),
                                from: nick,
                                to: None,
                                text: message,
                                timestamp: Utc::now().timestamp(),
                                is_pm: false, outgoing: false,
                            }));
                        }
                        NmdcCommand::Raw(line) if authenticated && line.starts_with("$ClientNick ") => {
                            let new_nick = &line[12..];
                            if proposed_nick.as_ref().is_some_and(|(nick, expires)| nick == new_nick && *expires > Instant::now()) {
                                proposed_nick = None;
                                if let Some(mut own) = users.remove(&cfg.nick) {
                                    own.nick = new_nick.to_owned();
                                    own.cid = Cid::from_nmdc_nick(new_nick, &cfg.url).to_base32();
                                    users.insert(own.nick.clone(), own);
                                    changed = true;
                                }
                                cfg.nick = new_nick.to_owned();
                                let line = nmdc_myinfo(cfg, advertised_active, local_addr.is_some(), ip64, ipv4_available);
                                if stream.write_all(&enc.encode(&line)).await.is_err() { return false; }
                            }
                        }
                        NmdcCommand::Raw(line) if authenticated && line.starts_with("$MCTo: ") => {
                            if let Some((target, payload)) = line[7..].split_once(" $") {
                                if target == cfg.nick {
                                    if let Some((from, message)) = payload.split_once(' ') {
                                        let _ = events.send(EngineEvent::Chat(ChatMessage {
                                            hub_url: cfg.url.clone(), from: from.to_owned(), to: Some(target.to_owned()),
                                            text: dc_proto::unescape_nmdc(message), timestamp: Utc::now().timestamp(),
                                            is_pm: false, outgoing: false,
                                        }));
                                    }
                                }
                            }
                        }
                        NmdcCommand::Raw(line) if line.starts_with("$IN ") => {
                            if let Some((nick, updates)) = line[4..].split_once('$') {
                                if nick.is_empty() || nick.len() > 160 || users.len() >= 100_000 && !users.contains_key(nick) {
                                    continue;
                                }
                                let user = users.entry(nick.to_owned()).or_insert_with(|| OnlineUser {
                                    nick: nick.to_owned(), cid: Cid::from_nmdc_nick(nick, &cfg.url).to_base32(), ..Default::default()
                                });
                                for field in updates.split('$') {
                                    match field.as_bytes().first() {
                                        Some(b'D') => user.description = dc_proto::unescape_nmdc(&field[1..]),
                                        Some(b'C') => user.connection = dc_proto::unescape_nmdc(&field[1..]),
                                        Some(b'E') => user.email = dc_proto::unescape_nmdc(&field[1..]),
                                        Some(b'S') => user.share_bytes = field[1..].parse().unwrap_or(user.share_bytes),
                                        Some(b'T') => {
                                            for tag in field[1..].split_ascii_whitespace() {
                                                match tag.as_bytes().first() {
                                                    Some(b'c') => user.client = dc_proto::unescape_nmdc(&tag[1..]),
                                                    Some(b's') => user.slots = tag[1..].parse().unwrap_or(user.slots),
                                                    Some(b'm') => user.tcp_active = match tag.as_bytes()[1..].get(usize::from(ip64 && hub_is_v6)) {
                                                        Some(b'A') => Some(true), Some(b'P' | b'5') => Some(false), _ => None,
                                                    },
                                                    _ => {}
                                                }
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                                changed = true;
                            }
                        }
                        NmdcCommand::PrivateMessage { from, to, message } => {
                            let _ = events.send(EngineEvent::Chat(ChatMessage {
                                hub_url: cfg.url.clone(),
                                from: from.clone(),
                                to: Some(to),
                                text: message,
                                timestamp: Utc::now().timestamp(),
                                is_pm: true, outgoing: false,
                            }));
                            if authenticated && cfg.away && !cfg.away_message.is_empty() && from != cfg.nick {
                                let now = Instant::now();
                                let should_reply = away_replied
                                    .get(&from)
                                    .is_none_or(|last| now.duration_since(*last) > Duration::from_secs(300));
                                if should_reply {
                                    away_replied.insert(from.clone(), now);
                                    let reply_line = format!(
                                        "$To: {from} From: {} $<{}> {}|",
                                        cfg.nick,
                                        cfg.nick,
                                        dc_proto::escape_nmdc(&cfg.away_message)
                                    );
                                    if stream.write_all(&enc.encode(&reply_line)).await.is_err() { return false; }
                                }
                            }
                        }
                        NmdcCommand::OpList(names) => {
                            if quicklist && sent_nick && !authenticated {
                                authenticated = true;
                                let _ = events.send(EngineEvent::HubStatus {
                                    hub_url: cfg.url.clone(), status: "Connected (NMDC)".into(), connected: true,
                                });
                            }
                            operators = names.into_iter().collect();
                            for user in users.values_mut() {
                                user.is_op = operators.contains(&user.nick);
                            }
                            changed = true;
                        }
                        NmdcCommand::BotList(names) => {
                            bots = names.into_iter().collect();
                            for user in users.values_mut() {
                                user.is_bot = bots.contains(&user.nick);
                            }
                            changed = true;
                        }
                        NmdcCommand::NickList(names) => {
                            for nick in names {
                                users.entry(nick.clone()).or_insert_with(|| OnlineUser {
                                    cid: Cid::from_nmdc_nick(&nick,&cfg.url).to_base32(),
                                    is_op: operators.contains(&nick),
                                    is_bot: bots.contains(&nick),
                                    nick,
                                    ..Default::default()
                                });
                            }
                            changed = true;
                        }
                        NmdcCommand::MyInfo(info) => {
                            if ip64 && info.nick == cfg.nick && info.flag & 0x40 != 0 && !ipv4_available {
                                ipv4_available = true;
                                let line = nmdc_myinfo(cfg, advertised_active, local_addr.is_some(), ip64, ipv4_available);
                                if stream.write_all(&enc.encode(&line)).await.is_err() { return false; }
                            }
                            if quicklist && sent_nick && info.nick == cfg.nick && !authenticated {
                                authenticated = true;
                                let _ = events.send(EngineEvent::HubStatus {
                                    hub_url: cfg.url.clone(), status: "Connected (NMDC)".into(), connected: true,
                                });
                            }
                            if info.flag & 0x20 != 0 { nat_peers.insert(info.nick.clone()); } else { nat_peers.remove(&info.nick); }
                            if info.flag & 0x10 != 0 { peer_tls.insert(info.nick.clone()); }
                            else { peer_tls.remove(&info.nick); }
                            let cid = Cid::from_nmdc_nick(&info.nick, &cfg.url).to_base32();
                            let entry = OnlineUser {
                                nick: info.nick.clone(),
                                cid,
                                sid: None,
                                description: info.description,
                                client: info.tag.trim_matches(['<', '>']).to_owned(),
                                connection: info.connection,
                                email: info.email,
                                peer_tls: info.flag & 0x10 != 0,
                                share_bytes: info.share_size,
                                slots: info.slots.unwrap_or(0),
                                tcp_active: if ip64 && hub_is_v6 { info.active_ipv6 } else { info.active },
                                is_op: operators.contains(&info.nick),
                                is_bot: bots.contains(&info.nick),
                                ..users.remove(&info.nick).unwrap_or_default()
                            };
                            users.insert(info.nick, entry);
                            changed = true;
                        }
                        NmdcCommand::UserIp(pairs) => {
                            for (nick, ip) in pairs {
                                if let Some(u) = users.get_mut(&nick) {
                                    u.ip = ip.clone();
                                    if let Some(c) = geoip.lookup_str(&ip) {
                                        u.country = c.iso_code;
                                        u.flag = c.flag;
                                    }
                                }
                            }
                            changed = true;
                        }
                        NmdcCommand::Quit(nick) => {
                            ccpm_channels.remove(&nick);
                            ccpm_waiting.remove(&nick);
                            peer_tls.remove(&nick);
                            nat_peers.remove(&nick);
                            operators.remove(&nick);
                            bots.remove(&nick);
                            users.remove(&nick);
                            changed = true;
                        }
                        NmdcCommand::Search { source, params } => {
                            if !source
                                .strip_prefix("Hub:")
                                .is_some_and(|nick| nick == cfg.nick)
                            {
                                if let Some((query, is_tth)) = parse_nmdc_spy_query(&params) {
                                    let _ = events.send(EngineEvent::IncomingSearch {
                                        hub_url: cfg.url.clone(),
                                        query,
                                        is_tth,
                                    });
                                }
                            }
                            let matches = match_nmdc_search(storage, indexer, &params);
                            for rec in matches {
                                let name = std::path::Path::new(&rec.path)
                                    .file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_else(|| rec.path.clone());
                                let mut sr = format!(
                                    "$SR {} {}\x05{} {}/{}\x05TTH:{} ({})|",
                                    cfg.nick,
                                    dc_proto::escape_nmdc(&name),
                                    rec.size,
                                    cfg.slots,
                                    cfg.slots,
                                    rec.tth,
                                    remote_addr.map(|addr|addr.to_string()).unwrap_or_else(|| connected_url.socket_addr_str())
                                );
                                if let Some(target_nick) = source.strip_prefix("Hub:") {
                                    sr.pop();
                                    sr.push('\x05');
                                    sr.push_str(target_nick);
                                    sr.push('|');
                                    let _ = stream.write_all(&enc.encode(&sr)).await;
                                } else if let Ok(addr) = source.parse::<SocketAddr>() {
                                    if cfg.allow_private_peers || !is_private_or_local_ip(addr.ip())
                                    {
                                        if let Ok(udp) = UdpSocket::bind("0.0.0.0:0").await {
                                            let _ = udp.send_to(&enc.encode(&sr), addr).await;
                                        }
                                    }
                                }
                            }
                        }
                        result @ NmdcCommand::SearchResult { .. } => {
                            if let Some(result) = crate::nmdc_search::parse_result(result, &cfg.url) {
                                let _ = events.send(EngineEvent::SearchResult(result));
                            }
                        }
                        _ => {}
                    }
                }
                if changed {
                    let _ = events.send(EngineEvent::UsersUpdated {
                        hub_url: cfg.url.clone(),
                        users: users.values().cloned().collect(),
                    });
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_adc_session<S>(
    mut stream: S,
    cfg: &HubConfig,
    connected_url: &HubUrl,
    geoip: &GeoIpService,
    storage: &Storage,
    routing: &mut NmdcRouting,
    events: &broadcast::Sender<EngineEvent>,
    on_dht_peer: &Arc<dyn Fn(Cid, String, u16) + Send + Sync>,
    rx: &mut mpsc::Receiver<HubCommand>,
) -> bool
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let my_cid = cfg.pid.to_cid();
    let mut own_nick = cfg.nick.clone();
    let mut away_enabled = cfg.away;
    let mut away_msg = cfg.away_message.clone();
    let mut away_replied: HashMap<String, Instant> = HashMap::new();
    let mut nat0_peers = std::collections::HashSet::<String>::new();
    let mut sup = AdcMessage::new(AdcType::Hub, AdcCommand::Sup);
    sup.add_param("ADUCMD");
    for feat in CLIENT_ADC_FEATURES {
        sup.add_param(format!("AD{feat}"));
    }
    report_hub_command(events, &cfg.url, true, "HSUP");
    if stream.write_all(sup.to_wire().as_bytes()).await.is_err() {
        return false;
    }

    let max_pending = cfg.max_line_bytes.max(1024 * 1024);
    let mut read_buf = vec![0u8; 8192];
    let mut pending = Vec::<u8>::new();
    let mut zlif_pipe: Option<crate::nmdc_zlib::Pipe> = None;
    let mut hub_features = std::collections::HashSet::<String>::new();
    let mut my_sid: Option<String> = None;
    let mut users: HashMap<String, OnlineUser> = HashMap::new();

    let mut commands = std::collections::BTreeMap::<String, String>::new();
    let mut requests = HashMap::<String, (PeerRequest, Option<String>)>::new();
    let mut peer_keyprints = HashMap::<String, String>::new();
    loop {
        tokio::select! {
            Some(cmd) = rx.recv() => {
                match cmd {
                    HubCommand::Disconnect => return true,
                    HubCommand::FetchCcpmAttachment { reply, .. } => {
                        let _ = reply.send(Err(request_error("Вложения CCPM доступны для NMDC")));
                    }
                    HubCommand::ReportFdcxTip { reply, .. } => {
                        let _ = reply.send(Err(request_error("Уведомления FDCX доступны для NMDC")));
                    }
                    HubCommand::VerifyFdcxRelay { reply, .. } => {
                        let _ = reply.send(Err(request_error("Проверка FDCX доступна для NMDC")));
                    }
                    HubCommand::OpenPrivateChannel { target, reply } => {
                        let Some((from, (to, peer))) = my_sid.as_ref().zip(users.iter().find(|(_, u)| u.nick == target && u.nick != own_nick)) else {
                            let _ = reply.send(Err(request_error("Участник недоступен")));
                            continue;
                        };
                        let keyprint = peer_keyprints.get(to).cloned();
                        let peer_v6 = peer.ip.parse::<IpAddr>().is_ok_and(|ip| ip.is_ipv6());
                        let active_ep = if keyprint.is_some() {
                            cfg.transfers.nmdc_endpoint(true, peer_v6).or_else(|| cfg.transfers.nmdc_endpoint(true, false))
                        } else {
                            None
                        };
                        if let Some(ep) = active_ep {
                            let token = Pid::generate().to_base32();
                            let rx_res = cfg.transfers.expect_adc_ccpm(&token, &peer.cid, &peer.nick, &cfg.url, events.clone());
                            let mut ctm = AdcMessage::new(AdcType::Direct, AdcCommand::Ctm).with_from(from).with_to(to);
                            ctm.add_param("CCP/0.1");
                            ctm.add_param(ep.port().to_string());
                            ctm.add_param(&token);
                            report_hub_command(events, &cfg.url, true, "DCTM");
                            if stream.write_all(ctm.to_wire().as_bytes()).await.is_err() {
                                return false;
                            }
                            tokio::spawn(async move {
                                let res = match tokio::time::timeout(Duration::from_secs(15), rx_res).await {
                                    Ok(Ok(Ok(_))) => Ok(()),
                                    Ok(Ok(Err(e))) => Err(e),
                                    Ok(Err(_)) => Err(request_error("Канал CCPM отменён")),
                                    Err(_) => Err(request_error("Участник не открыл прямой канал CCPM")),
                                };
                                let _ = reply.send(res);
                            });
                        } else if peer.tcp_active != Some(false) {
                            let token = Pid::generate().to_base32();
                            let mut rcm = AdcMessage::new(AdcType::Direct, AdcCommand::Rcm).with_from(from).with_to(to);
                            rcm.add_param("CCP/0.1");
                            rcm.add_param(&token);
                            report_hub_command(events, &cfg.url, true, "DRCM");
                            if stream.write_all(rcm.to_wire().as_bytes()).await.is_err() {
                                return false;
                            }
                            let _ = reply.send(Ok(()));
                        } else {
                            let _ = reply.send(Err(request_error("Прямой чат CCPM требует активного участника или TLS-порта")));
                        }
                    }
                    HubCommand::CheckPorts { reply } => {
                        let _ = reply.send(Err(request_error("Эта проверка портов доступна для NMDC")));
                    }
                    HubCommand::RunUserCommand { label, nick, answers, reply } => {
                        let line = commands.get(&label).zip(my_sid.as_ref()).zip(users.values().find(|u| u.nick == nick))
                            .ok_or_else(|| CoreError::Hub("Команда или участник больше недоступны".into()))
                            .and_then(|((template, sid), user)| user_command_text(template, &[
                                ("mySID", sid.clone()), ("myCID", my_cid.to_base32()), ("myNI", dc_proto::adc::escape_adc(&cfg.nick)),
                                ("userSID", user.sid.clone().unwrap_or_default()), ("userCID", user.cid.clone()), ("userNI", dc_proto::adc::escape_adc(&user.nick)),
                                ("userI4", user.ip.clone()), ("userDE", dc_proto::adc::escape_adc(&user.description)),
                                ("userSS", user.share_bytes.to_string()),
                            ], &answers, '\n'));
                        let response = match line {
                            Ok(line) => stream.write_all(line.as_bytes()).await.map_err(CoreError::from),
                            Err(error) => Err(error),
                        };
                        let disconnected = matches!(response, Err(CoreError::Io(_)));
                        let _ = reply.send(response);
                        if disconnected { return false; }
                    }
                    HubCommand::Fetch { nick, identifier, download, reply } => {
                        let queue_item = match download {
                            None => None,
                            Some(crate::transfer::NmdcDownload::Whole(item, _)) => Some(item),
                            Some(_) => {
                                let _ = reply.send(Err(request_error("Этот тип загрузки требует NMDC")));
                                continue;
                            }
                        };
                        let Some((from, (to, peer))) = my_sid.as_ref().zip(users.iter().find(|(_, u)| u.nick != own_nick && (u.nick == nick || u.cid == nick))) else {
                            let _ = reply.send(Err(request_error("Участник недоступен")));
                            continue;
                        };
                        let keyprint = peer_keyprints.get(to).cloned();
                        let peer_v6 = peer.ip.parse::<IpAddr>().is_ok_and(|ip| ip.is_ipv6());
                        let active_ep = if keyprint.is_some() {
                            cfg.transfers.nmdc_endpoint(true, peer_v6).or_else(|| cfg.transfers.nmdc_endpoint(true, false))
                        } else {
                            None
                        }
                        .or_else(|| cfg.transfers.nmdc_endpoint(false, peer_v6))
                        .or_else(|| cfg.transfers.nmdc_endpoint(false, false));

                        if let Some(ep) = active_ep {
                            let use_tls = keyprint.is_some() && cfg.transfers.nmdc_endpoint(true, ep.is_ipv6()) == Some(ep);
                            let proto = if use_tls { "ADCS/0.10" } else { "ADC/1.0" };
                            let token = Pid::generate().to_base32();
                            let rx_res = cfg.transfers.expect_adc(&token, &peer.cid, &peer.nick, queue_item);
                            let mut ctm = AdcMessage::new(AdcType::Direct, AdcCommand::Ctm).with_from(from).with_to(to);
                            ctm.add_param(proto);
                            ctm.add_param(ep.port().to_string());
                            ctm.add_param(&token);
                            report_hub_command(events, &cfg.url, true, "DCTM");
                            if stream.write_all(ctm.to_wire().as_bytes()).await.is_err() {
                                return false;
                            }
                            tokio::spawn(async move {
                                let res = match tokio::time::timeout(Duration::from_secs(20), rx_res).await {
                                    Ok(Ok(outcome)) => outcome,
                                    Ok(Err(_)) => Err(request_error("Входящее подключение ADC отменено")),
                                    Err(_) => Err(request_error("Участник не подключился к порту ADC")),
                                };
                                let _ = reply.send(res);
                            });
                            continue;
                        }

                        if peer.tcp_active == Some(false) {
                            if nat0_peers.contains(to) {
                                let token = Pid::generate().to_base32();
                                let peer_v6 = peer.ip.parse::<IpAddr>().is_ok_and(|ip| ip.is_ipv6());
                                if let Ok(sock) = crate::nmdc_nat::socket(peer_v6) {
                                    if let Ok(local) = sock.local_addr() {
                                        let mut rnt = AdcMessage::new(AdcType::Direct, AdcCommand::Rnt).with_from(from).with_to(to);
                                        rnt.add_param(if keyprint.is_some() { "ADCS/0.10" } else { "ADC/1.0" });
                                        rnt.add_param(local.port().to_string());
                                        rnt.add_param(&token);
                                        report_hub_command(events, &cfg.url, true, "DRNT");
                                        if stream.write_all(rnt.to_wire().as_bytes()).await.is_err() { return false; }
                                        let download = queue_item.map(|item| crate::transfer::NmdcDownload::Whole(item, None));
                                        requests.insert(token, (PeerRequest { actm: false, nick, identifier, download, reply, deadline: Instant::now() + Duration::from_secs(30) }, keyprint));
                                        continue;
                                    }
                                }
                            }
                            let _ = reply.send(Err(request_error("Участник в пассивном режиме. Для передачи нужен активный участник")));
                            continue;
                        }
                        requests.retain(|_, (r, _)| r.deadline > Instant::now() && !r.reply.is_closed());
                        if requests.len() >= 4 {
                            let _ = reply.send(Err(request_error("Слишком много подключений к участникам")));
                            continue;
                        }
                        let token = Pid::generate().to_base32();
                        let mut rcm = AdcMessage::new(AdcType::Direct, AdcCommand::Rcm).with_from(from).with_to(to);
                        rcm.add_param(if keyprint.is_some() { "ADCS/0.10" } else { "ADC/1.0" });
                        rcm.add_param(&token);
                        report_hub_command(events, &cfg.url, true, "DRCM");
                        if stream.write_all(rcm.to_wire().as_bytes()).await.is_err() { return false; }
                        let download = queue_item.map(|item| crate::transfer::NmdcDownload::Whole(item, None));
                        requests.insert(token, (PeerRequest { actm: false, nick, identifier, download, reply, deadline: Instant::now() + Duration::from_secs(30) }, keyprint));
                    }
                    HubCommand::ChangeNick(new_nick) => {
                        let new_nick = new_nick.trim();
                        if !new_nick.is_empty() && new_nick.len() <= 160 {
                            if let Some(ref sid) = my_sid {
                                let mut inf = AdcMessage::new(AdcType::Broadcast, AdcCommand::Inf).with_from(sid);
                                inf.add_named("NI", new_nick);
                                report_hub_command(events, &cfg.url, true, "BINF");
                                if stream.write_all(inf.to_wire().as_bytes()).await.is_err() {
                                    return false;
                                }
                                own_nick = new_nick.to_owned();
                            }
                        }
                    }
                    HubCommand::SetAway { away, message } => {
                        away_enabled = away;
                        away_msg = message;
                        if let Some(ref sid) = my_sid {
                            let mut inf = AdcMessage::new(AdcType::Broadcast, AdcCommand::Inf).with_from(sid);
                            inf.add_named("AW", if away_enabled { "1" } else { "" });
                            report_hub_command(events, &cfg.url, true, "BINF");
                            if stream.write_all(inf.to_wire().as_bytes()).await.is_err() {
                                return false;
                            }
                        }
                    }
                    HubCommand::Kick(nick) => {
                        if let Some(target_sid) = users.values().find(|u| u.nick == nick.trim()).and_then(|u| u.sid.clone()) {
                            let mut qui = AdcMessage::new(AdcType::Hub, AdcCommand::Qui);
                            qui.add_param(&target_sid);
                            qui.add_named("MS", "Kicked");
                            report_hub_command(events, &cfg.url, true, "HQUI");
                            if stream.write_all(qui.to_wire().as_bytes()).await.is_err() {
                                return false;
                            }
                        }
                    }
                    HubCommand::Redirect { nick, address, reason } => {
                        if let Some(target_sid) = users.values().find(|u| u.nick == nick.trim()).and_then(|u| u.sid.clone()) {
                            let mut qui = AdcMessage::new(AdcType::Hub, AdcCommand::Qui);
                            qui.add_param(&target_sid);
                            qui.add_named("RD", address.trim());
                            if !reason.trim().is_empty() {
                                qui.add_named("MS", reason.trim());
                            }
                            report_hub_command(events, &cfg.url, true, "HQUI");
                            if stream.write_all(qui.to_wire().as_bytes()).await.is_err() {
                                return false;
                            }
                        }
                    }
                    HubCommand::RequestUserIps => {}
                    HubCommand::MainChatTo { .. } => {}
                    HubCommand::Say(text) => {
                        if let Some(ref sid) = my_sid {
                            let mut msg = AdcMessage::new(AdcType::Broadcast, AdcCommand::Msg).with_from(sid);
                            msg.add_param(text);
                            report_hub_command(events, &cfg.url, true, "BMSG");
                            if stream.write_all(msg.to_wire().as_bytes()).await.is_err() {
                                return false;
                            }
                        }
                    }
                    HubCommand::PrivateMessage { target, message } => {
                        if let Some(ref sid) = my_sid {
                            if let Some(target_sid) = users.values().find(|u| u.nick == target).and_then(|u| u.sid.clone()) {
                                let mut msg = AdcMessage::new(AdcType::Direct, AdcCommand::Msg)
                                    .with_from(sid)
                                    .with_to(&target_sid);
                                msg.add_param(&message);
                                msg.add_named("PM", sid);
                                report_hub_command(events, &cfg.url, true, "DMSG");
                                if stream.write_all(msg.to_wire().as_bytes()).await.is_err() {
                                    return false;
                                }
                                let _ = events.send(EngineEvent::Chat(ChatMessage {
                                    hub_url: cfg.url.clone(), from: own_nick.clone(), to: Some(target), text: message,
                                    timestamp: Utc::now().timestamp(), is_pm: true, outgoing: true,
                                }));
                            }
                        }
                    }
                    HubCommand::Search { text, tth, token } => {
                        if let Some(ref sid) = my_sid {
                            let active_udp = cfg
                                .udp_search
                                .as_ref()
                                .filter(|u| u.endpoint(false).is_some() || u.endpoint(true).is_some());
                            let mut msg = if let Some(udp) = active_udp {
                                let key: [u8; 16] = rand::random();
                                udp.expect_adc(&token, &cfg.url, Some(key));
                                let mut m = AdcMessage::new(AdcType::Broadcast, AdcCommand::Sch).with_from(sid);
                                m.add_named("KY", &encode_base32(&key));
                                m
                            } else {
                                let mut m = AdcMessage::new(AdcType::Feature, AdcCommand::Sch).with_from(sid);
                                m.features.push("+TCP4".into());
                                if cfg.ip64 {
                                    m.features.push("+TCP6".into());
                                }
                                m
                            };
                            msg.add_named("TO", &token);
                            if let Some(h) = tth {
                                msg.add_named("TR", &h);
                            } else {
                                for term in text.split_whitespace() {
                                    msg.add_named("AN", term);
                                }
                            }
                            let cmd_code = if msg.msg_type == AdcType::Feature { "FSCH" } else { "BSCH" };
                            report_hub_command(events, &cfg.url, true, cmd_code);
                            if stream.write_all(msg.to_wire().as_bytes()).await.is_err() {
                                return false;
                            }
                        }
                    }
                }
            }
            res = stream.read(&mut read_buf) => {
                let n = match res {
                    Ok(0) | Err(_) => return false,
                    Ok(n) => n,
                };
                if let Some(mut pipe) = zlif_pipe.take() {
                    match pipe.decode(&read_buf[..n], &mut pending, max_pending) {
                        Some(false) => zlif_pipe = Some(pipe),
                        Some(true) => {}
                        None => {
                            warn!("ADC hub ZLIF stream exceeded max buffered bytes or failed");
                            return false;
                        }
                    }
                } else {
                    pending.extend_from_slice(&read_buf[..n]);
                }
                if pending.len() > max_pending {
                    warn!("ADC hub exceeded max buffered bytes, disconnecting");
                    return false;
                }
                while let Some(pos) = pending.iter().position(|&b| b == b'\n') {
                    let frame: Vec<u8> = pending.drain(..=pos).collect();
                    let Ok(line) = std::str::from_utf8(&frame) else { continue; };
                    let Ok(msg) = AdcMessage::parse(line) else {
                        continue;
                    };
                    report_hub_command(
                        events,
                        &cfg.url,
                        false,
                        &format!("{}{}", msg.msg_type.as_char(), msg.command.as_str()),
                    );
                    match (msg.msg_type, msg.command) {
                        (AdcType::Info | AdcType::Hub, AdcCommand::Sup) => {
                            for feat in &msg.params {
                                if let Some(name) = feat.strip_prefix("AD") {
                                    hub_features.insert(name.to_owned());
                                } else if let Some(name) = feat.strip_prefix("RM") {
                                    hub_features.remove(name);
                                }
                            }
                        }
                        (AdcType::Info, AdcCommand::Zon) => {
                            let mut pipe = crate::nmdc_zlib::Pipe::new();
                            let trailing = std::mem::take(&mut pending);
                            if trailing.is_empty() {
                                zlif_pipe = Some(pipe);
                            } else {
                                match pipe.decode(&trailing, &mut pending, max_pending) {
                                    Some(false) => zlif_pipe = Some(pipe),
                                    Some(true) => {}
                                    None => {
                                        warn!("ADC hub ZLIF initial stream failed");
                                        return false;
                                    }
                                }
                            }
                        }
                        (AdcType::Info, AdcCommand::Zof) => {}
                        (AdcType::Info, AdcCommand::Gpa) => {
                            let Some(random) = msg.params.first() else { continue; };
                            let same_hub = HubUrl::parse(&cfg.url)
                                .map(|orig| orig.normalized() == connected_url.normalized())
                                .unwrap_or(false);
                            if cfg.password.is_empty() || !same_hub {
                                let _ = events.send(EngineEvent::HubDiagnostic {
                                    hub_url: cfg.url.clone(),
                                    message: "Хаб запросил пароль (IGPA), но пароль не задан".into(),
                                });
                                routing.reason = Some("Требуется пароль хаба".into());
                                return true;
                            }
                            match dc_proto::adc_gpa_password_hash(&cfg.password, random) {
                                Ok(hash) => {
                                    let mut pas = AdcMessage::new(AdcType::Hub, AdcCommand::Pas);
                                    pas.add_param(hash);
                                    report_hub_command(events, &cfg.url, true, "HPAS");
                                    if stream.write_all(pas.to_wire().as_bytes()).await.is_err() {
                                        return false;
                                    }
                                }
                                Err(error) => {
                                    let _ = events.send(EngineEvent::HubDiagnostic {
                                        hub_url: cfg.url.clone(),
                                        message: format!("Некорректный вызов IGPA: {error}"),
                                    });
                                    routing.reason = Some("Ошибка аутентификации IGPA".into());
                                    return true;
                                }
                            }
                        }
                        (AdcType::Info, AdcCommand::Sta) => {
                            let code_str = msg.params.first().map(String::as_str).unwrap_or("000");
                            let code = code_str.parse::<u16>().unwrap_or(0);
                            let severity = code / 100;
                            let desc = msg.params.get(1).map(String::as_str).unwrap_or("");
                            if let Some(rd) = msg.get_named("RD") {
                                routing.redirect = adc_redirect(connected_url, rd);
                                if routing.redirect.is_none() {
                                    routing.reason = Some(format!("Неподдерживаемый адрес перенаправления: {rd}"));
                                    return true;
                                }
                                return false;
                            }
                            let _ = events.send(EngineEvent::HubDiagnostic {
                                hub_url: cfg.url.clone(),
                                message: if desc.is_empty() {
                                    format!("ADC {code_str}")
                                } else {
                                    format!("ADC {code_str}: {desc}")
                                },
                            });
                            if severity >= 2 {
                                routing.reason = Some(if desc.is_empty() {
                                    format!("Ошибка хаба ADC {code_str}")
                                } else {
                                    desc.to_owned()
                                });
                                return true;
                            }
                        }
                        (AdcType::Info, AdcCommand::Sid) => {
                            if let Some(sid) = msg.params.first().cloned() {
                                my_sid = Some(sid.clone());
                                let shared_count = storage.shared_files().map(|f| f.len()).unwrap_or(0);
                                let tcp4 = cfg.transfers.nmdc_endpoint(false, false).or_else(|| cfg.transfers.nmdc_endpoint(true, false));
                                let tcp6 = cfg.transfers.nmdc_endpoint(false, true).or_else(|| cfg.transfers.nmdc_endpoint(true, true));
                                let udp4 = cfg.udp_search.as_ref().and_then(|u| u.endpoint(false));
                                let udp6 = cfg.udp_search.as_ref().and_then(|u| u.endpoint(true));

                                let mut su = vec![
                                    "ADC0", "ADCS", "SUDP", "NAT0", "ZST1", "ZLIF", "BLOM",
                                    "CCPM", "HBRI", "DHT0", "PFSR", "SEGA", "ASCH", "FAIL",
                                ];
                                if tcp4.is_some() { su.push("TCP4"); }
                                if tcp6.is_some() { su.push("TCP6"); }
                                if udp4.is_some() { su.push("UDP4"); }
                                if udp6.is_some() { su.push("UDP6"); }

                                let mut inf = AdcMessage::new(AdcType::Broadcast, AdcCommand::Inf).with_from(&sid);
                                inf.add_named("ID", &my_cid.to_base32());
                                inf.add_named("PD", &cfg.pid.to_base32());
                                inf.add_named("KP", cfg.transfers.keyprint());
                                inf.add_named("NI", &own_nick);
                                inf.add_named("DE", &cfg.description);
                                if !cfg.email.is_empty() {
                                    inf.add_named("EM", &cfg.email);
                                }
                                inf.add_named("AP", "FrostDC");
                                inf.add_named("VE", env!("CARGO_PKG_VERSION"));
                                inf.add_named("SS", &cfg.share_bytes.to_string());
                                inf.add_named("SF", &shared_count.to_string());
                                inf.add_named("SL", &cfg.slots.to_string());
                                inf.add_named("HN", "1");
                                inf.add_named("HR", "0");
                                inf.add_named("HO", "0");
                                if away_enabled {
                                    inf.add_named("AW", "1");
                                }
                                if let Some(addr) = tcp4 {
                                    inf.add_named("I4", &addr.ip().to_string());
                                }
                                if let Some(addr) = tcp6 {
                                    inf.add_named("I6", &addr.ip().to_string());
                                }
                                if let Some(addr) = udp4 {
                                    inf.add_named("U4", &addr.port().to_string());
                                }
                                if let Some(addr) = udp6 {
                                    inf.add_named("U6", &addr.port().to_string());
                                }
                                inf.add_named("SU", &su.join(","));
                                report_hub_command(events, &cfg.url, true, "BINF");
                                if stream.write_all(inf.to_wire().as_bytes()).await.is_err() {
                                    return false;
                                }
                                let _ = events.send(EngineEvent::HubStatus {
                                    hub_url: cfg.url.clone(),
                                    status: "Connected (ADC)".into(),
                                    connected: true,
                                });
                            }
                        }
                        (AdcType::Info, AdcCommand::Get) if msg.params.first().map(String::as_str) == Some("blom") => {
                            let bytes = msg.params.get(3).and_then(|s| s.parse::<usize>().ok()).unwrap_or(0);
                            let k = msg.get_named("BK").and_then(|s| s.parse::<u32>().ok()).unwrap_or(3);
                            let h = msg.get_named("BH").and_then(|s| s.parse::<u32>().ok()).unwrap_or(16);
                            if bytes > 0 && bytes <= 128 * 1024 && (1..=16).contains(&k) && (1..=64).contains(&h) {
                                let mut bloom = dc_proto::HashBloom::new(bytes * 8, k, h);
                                if let Ok(files) = storage.shared_files() {
                                    for rec in files {
                                        if let Ok(tth) = dc_proto::TthValue::from_str(&rec.tth) {
                                            bloom.insert(&tth);
                                        }
                                    }
                                }
                                let mut snd = AdcMessage::new(AdcType::Hub, AdcCommand::Snd);
                                snd.add_param("blom");
                                snd.add_param("/");
                                snd.add_param("0");
                                snd.add_param(bytes.to_string());
                                report_hub_command(events, &cfg.url, true, "HSND");
                                if stream.write_all(snd.to_wire().as_bytes()).await.is_err()
                                    || stream.write_all(bloom.as_bytes()).await.is_err()
                                {
                                    return false;
                                }
                            }
                        }
                        (AdcType::Info, AdcCommand::Hbr) => {
                            if let (Some(ip_str), Some(port), Some(token)) = (
                                msg.get_named("I4").or_else(|| msg.get_named("I6")),
                                msg.get_named("P4")
                                    .or_else(|| msg.get_named("P6"))
                                    .and_then(|s| s.parse::<u16>().ok()),
                                msg.get_named("TO"),
                            ) {
                                if let Some(addr) = peer_address(ip_str, port, cfg.allow_private_peers) {
                                    let token = token.to_owned();
                                    tokio::spawn(async move {
                                        if let Ok(Ok(mut s)) = tokio::time::timeout(
                                            Duration::from_secs(5),
                                            TcpStream::connect(addr),
                                        )
                                        .await
                                        {
                                            let mut hbr = AdcMessage::new(AdcType::Hub, AdcCommand::Hbr);
                                            hbr.add_named("TO", &token);
                                            let _ = s.write_all(hbr.to_wire().as_bytes()).await;
                                        }
                                    });
                                }
                            }
                        }
                        (AdcType::Info, AdcCommand::Cmd) => {
                            if let Some(name) = msg.params.first() {
                                if msg.get_named("RM") == Some("1") {
                                    commands.remove(name);
                                } else if commands.len() < 64 && name.len() <= 160 && msg.get_named("CT").and_then(|v| v.parse::<u8>().ok()).is_some_and(|v| v & 2 != 0) {
                                    if let Some(template) = msg.get_named("TT").filter(|v| v.len() <= 2048) {
                                        commands.insert(name.clone(), template.into());
                                    }
                                }
                                publish_commands(events, &cfg.url, &commands);
                            }
                        }
                        (AdcType::Direct, AdcCommand::Sta) if msg.to == my_sid => {
                            if let Some(peer) = msg.from.as_ref().and_then(|sid| users.get(sid)) {
                                if matches!(msg.get_named("FC"), Some("DRCM" | "RCM" | "DCTM" | "CTM")) {
                                    let reason = msg.params.get(1).map(String::as_str).unwrap_or("Участник отклонил запрос");
                                    let rejected = requests.iter().find(|(_, (r, _))| r.nick == peer.nick).map(|(token, _)|token.clone());
                                    if let Some((r, _)) = rejected.and_then(|token| requests.remove(&token)) {
                                        let _ = r.reply.send(Err(request_error(reason)));
                                    }
                                }
                            }
                        }
                        (AdcType::Direct, AdcCommand::Rnt) if msg.to == my_sid => {
                            if let (Some(from_sid), Some(my_sid_val), [protocol, port_str, token, ..]) =
                                (msg.from.as_ref(), my_sid.as_ref(), msg.params.as_slice())
                            {
                                if let (Some(peer), Ok(_port)) = (users.get(from_sid), port_str.parse::<u16>()) {
                                    let peer_v6 = peer.ip.parse::<IpAddr>().is_ok_and(|ip| ip.is_ipv6());
                                    if let Ok(sock) = crate::nmdc_nat::socket(peer_v6) {
                                        if let Ok(local) = sock.local_addr() {
                                            let mut nat = AdcMessage::new(AdcType::Direct, AdcCommand::Nat)
                                                .with_from(my_sid_val)
                                                .with_to(from_sid);
                                            nat.add_param(protocol);
                                            nat.add_param(local.port().to_string());
                                            nat.add_param(token);
                                            report_hub_command(events, &cfg.url, true, "DNAT");
                                            if stream.write_all(nat.to_wire().as_bytes()).await.is_err() {
                                                return false;
                                            }
                                        }
                                    }
                                }
                            }
                        }
                        (AdcType::Direct, AdcCommand::Nat) if msg.to == my_sid => {
                            if let (Some(peer), [protocol, port, token, ..]) =
                                (msg.from.as_ref().and_then(|sid| users.get(sid)), msg.params.as_slice())
                            {
                                if requests.get(token).is_some_and(|(r, keyprint)| {
                                    r.nick == peer.nick
                                        && r.deadline > Instant::now()
                                        && !r.reply.is_closed()
                                        && protocol == if keyprint.is_some() { "ADCS/0.10" } else { "ADC/1.0" }
                                }) {
                                    if let Some(addr) = port.parse().ok().and_then(|p| peer_address(&peer.ip, p, cfg.allow_private_peers)) {
                                        if let Some((mut r, keyprint)) = requests.remove(token) {
                                            let manager = cfg.transfers.clone();
                                            let cid = peer.cid.clone();
                                            let peer_nick = peer.nick.clone();
                                            let token = token.clone();
                                            let download = r.download.take();
                                            tokio::spawn(async move {
                                                let result = match download {
                                                    Some(crate::transfer::NmdcDownload::Whole(item, _)) => {
                                                        manager.fetch_adc_download(addr, &token, &cid, &peer_nick, &item, keyprint).await
                                                    }
                                                    _ => manager.fetch_adc_list(addr, &token, &cid, keyprint).await,
                                                };
                                                let _ = r.reply.send(result);
                                            });
                                        }
                                    }
                                }
                            }
                        }
                        (AdcType::Direct, AdcCommand::Rcm) if msg.to == my_sid => {
                            if let (Some(from_sid), Some(my_sid_val), [protocol, token, ..]) = (msg.from.as_ref(), my_sid.as_ref(), msg.params.as_slice()) {
                                let want_tls = matches!(protocol.as_str(), "ADCS/0.10" | "CCP/0.1");
                                let peer_v6 = users
                                    .get(from_sid)
                                    .and_then(|u| u.ip.parse::<IpAddr>().ok())
                                    .is_some_and(|ip| ip.is_ipv6());
                                let ep = cfg
                                    .transfers
                                    .nmdc_endpoint(want_tls, peer_v6)
                                    .or_else(|| cfg.transfers.nmdc_endpoint(want_tls, false));
                                if let Some(ep) = ep {
                                    let mut ctm = AdcMessage::new(AdcType::Direct, AdcCommand::Ctm)
                                        .with_from(my_sid_val)
                                        .with_to(from_sid);
                                    ctm.add_param(protocol);
                                    ctm.add_param(ep.port().to_string());
                                    ctm.add_param(token);
                                    report_hub_command(events, &cfg.url, true, "DCTM");
                                    if stream.write_all(ctm.to_wire().as_bytes()).await.is_err() {
                                        return false;
                                    }
                                } else {
                                    let mut sta = AdcMessage::new(AdcType::Direct, AdcCommand::Sta)
                                        .with_from(my_sid_val)
                                        .with_to(from_sid);
                                    sta.add_param("240");
                                    sta.add_param("Active TCP port unavailable");
                                    sta.add_named("FC", "DRCM");
                                    let _ = stream.write_all(sta.to_wire().as_bytes()).await;
                                }
                            }
                        }
                        (AdcType::Direct, AdcCommand::Ctm) => {
                            if let (Some(peer), [protocol, port, token, ..]) = (msg.from.as_ref().and_then(|sid| users.get(sid)), msg.params.as_slice()) {
                                if msg.to == my_sid && protocol == "CCP/0.1" {
                                    if let Some(addr) = port.parse().ok().and_then(|port| peer_address(&peer.ip, port, cfg.allow_private_peers)) {
                                        let keyprint = msg.from.as_ref().and_then(|sid| peer_keyprints.get(sid)).cloned();
                                        let manager = cfg.transfers.clone();
                                        let cid = peer.cid.clone();
                                        let peer_nick = peer.nick.clone();
                                        let token = token.clone();
                                        let hub_url = cfg.url.clone();
                                        let ev = events.clone();
                                        tokio::spawn(async move {
                                            let _ = manager.open_adc_ccpm(addr, &token, &cid, &peer_nick, &hub_url, keyprint, &ev).await;
                                        });
                                    }
                                    continue;
                                }
                                if msg.to == my_sid && requests.get(token).is_some_and(|(r, keyprint)| r.nick == peer.nick && r.deadline > Instant::now() && !r.reply.is_closed() && protocol == if keyprint.is_some() { "ADCS/0.10" } else { "ADC/1.0" }) {
                                    if let Some(addr) = port.parse().ok().and_then(|port| peer_address(&peer.ip, port, cfg.allow_private_peers)) {
                                        if let Some((mut r, keyprint)) = requests.remove(token) {
                                            let manager = cfg.transfers.clone();
                                            let cid = peer.cid.clone();
                                            let peer_nick = peer.nick.clone();
                                            let token = token.clone();
                                            let download = r.download.take();
                                            tokio::spawn(async move {
                                                tokio::select! {
                                                    _ = r.reply.closed() => {}
                                                    result = async {
                                                        match download {
                                                            Some(crate::transfer::NmdcDownload::Whole(item, _)) => {
                                                                manager.fetch_adc_download(addr, &token, &cid, &peer_nick, &item, keyprint).await
                                                            }
                                                            _ => manager.fetch_adc_list(addr, &token, &cid, keyprint).await,
                                                        }
                                                    } => { let _ = r.reply.send(result); }
                                                }
                                            });
                                        }
                                    }
                                }
                            }
                        }
                        (AdcType::Info, AdcCommand::Inf) => {
                            if let Some(name) = msg.get_named("NI") {
                                info!("ADC hub name: {name}");
                                let _ = events.send(EngineEvent::HubName {
                                    hub_url: cfg.url.clone(),
                                    name: name.to_string(),
                                });
                            }
                            if let Some(topic) = msg.get_named("DE").filter(|s| !s.is_empty()) {
                                let _ = events.send(EngineEvent::HubDiagnostic {
                                    hub_url: cfg.url.clone(),
                                    message: format!("Тема хаба: {topic}"),
                                });
                            }
                            if let Some(fo) = msg.get_named("FO") {
                                let mut unique = std::collections::HashSet::new();
                                routing.alternates = Some(
                                    fo.split(',')
                                        .filter_map(|addr| adc_redirect(connected_url, addr))
                                        .filter(|url| unique.insert(url.clone()))
                                        .take(8)
                                        .collect(),
                                );
                            }
                        }
                        (AdcType::Broadcast, AdcCommand::Inf) => {
                            if let Some(ref sid) = msg.from {
                                if let Some(kp) = msg.get_named("KP") {
                                    if kp.is_empty() {
                                        peer_keyprints.remove(sid);
                                    } else if kp.starts_with("SHA256/") {
                                        peer_keyprints.insert(sid.clone(), kp.to_owned());
                                    }
                                }
                                let entry = users.entry(sid.clone()).or_insert_with(|| OnlineUser {
                                    sid: Some(sid.clone()),
                                    ..Default::default()
                                });
                                if let Some(v) = msg.get_named("NI") { entry.nick = v.to_string(); }
                                if let Some(v) = msg.get_named("EM") { entry.email = v.to_string(); }
                                if let Some(v) = msg.get_named("DE") { entry.description = v.to_string(); }
                                if let Some(ap) = msg.get_named("AP") {
                                    let ve = msg.get_named("VE").unwrap_or("");
                                    entry.client = if ve.is_empty() { ap.to_string() } else { format!("{ap} {ve}") };
                                } else if let Some(ve) = msg.get_named("VE") {
                                    entry.client = ve.to_string();
                                }
                                if let Some(v) = msg.get_named("SU") {
                                    entry.tcp_active = Some(v.split(',').any(|feature| matches!(feature, "TCP4" | "TCP6")));
                                    entry.peer_tls = v.split(',').any(|feature| feature == "ADCS")
                                        || peer_keyprints.contains_key(sid);
                                    if v.split(',').any(|feature| feature == "NAT0") {
                                        nat0_peers.insert(sid.clone());
                                    } else {
                                        nat0_peers.remove(sid);
                                    }
                                } else if peer_keyprints.contains_key(sid) {
                                    entry.peer_tls = true;
                                }
                                if let Some(v) = msg.get_named("ID") { entry.cid = v.to_string(); }
                                if let Some(flags) = msg.get_named("CT").and_then(|v| v.parse::<u32>().ok()) {
                                    entry.is_bot = flags & 1 != 0;
                                    entry.is_op = flags & (4 | 8 | 16) != 0;
                                }
                                if let Some(v) = msg.get_named("SS") { entry.share_bytes = v.parse().unwrap_or(0); }
                                if let Some(v) = msg.get_named("SL") { entry.slots = v.parse().unwrap_or(0); }
                                if let Some(ip) = msg.get_named("I4").or_else(|| msg.get_named("I6")) {
                                    entry.ip = ip.to_string();
                                    if ip.is_empty() {
                                        entry.country.clear();
                                        entry.flag.clear();
                                    } else if let Some(c) = geoip.lookup_str(ip) {
                                        entry.country = c.iso_code;
                                        entry.flag = c.flag;
                                    }
                                    // Harvest DHT0 peers from ADC hubs!
                                    if msg.get_named("SU").is_some_and(|su| su.contains("DHT0")) {
                                        if let (Ok(cid), Some(u4)) = (
                                            Cid::from_str(&entry.cid),
                                            msg.get_named("U4").and_then(|s| s.parse::<u16>().ok()),
                                        ) {
                                            if u4 > 0 {
                                                on_dht_peer(cid, ip.to_string(), u4);
                                            }
                                        }
                                    }
                                }
                                let _ = events.send(EngineEvent::UsersUpdated {
                                    hub_url: cfg.url.clone(),
                                    users: users.values().cloned().collect(),
                                });
                            }
                        }
                        (AdcType::Info, AdcCommand::Qui) => {
                            if let Some(sid) = msg.params.first() {
                                if Some(sid) == my_sid.as_ref() {
                                    if let Some(rd) = msg.get_named("RD") {
                                        routing.redirect = adc_redirect(connected_url, rd);
                                        if routing.redirect.is_none() {
                                            routing.reason = Some(format!("Неподдерживаемый адрес перенаправления: {rd}"));
                                            return true;
                                        }
                                        return false;
                                    }
                                    let reason = msg
                                        .get_named("MS")
                                        .map(str::to_owned)
                                        .unwrap_or_else(|| "Отключено хабом (IQUI)".into());
                                    let _ = events.send(EngineEvent::HubDiagnostic {
                                        hub_url: cfg.url.clone(),
                                        message: reason.clone(),
                                    });
                                    routing.reason = Some(reason);
                                    return true;
                                }
                                peer_keyprints.remove(sid);
                                users.remove(sid);
                                let _ = events.send(EngineEvent::UsersUpdated {
                                    hub_url: cfg.url.clone(),
                                    users: users.values().cloned().collect(),
                                });
                            }
                        }
                        (AdcType::Info, AdcCommand::Msg) => {
                            let text = msg.params.first().cloned().unwrap_or_default();
                            let ts = msg.get_named("TS").and_then(|s| s.parse::<i64>().ok()).unwrap_or_else(|| Utc::now().timestamp());
                            let _ = events.send(EngineEvent::Chat(ChatMessage {
                                hub_url: cfg.url.clone(),
                                from: "Hub".into(),
                                to: None,
                                text,
                                timestamp: ts,
                                is_pm: false,
                                outgoing: false,
                            }));
                        }
                        (AdcType::Broadcast, AdcCommand::Msg) => {
                            let from = msg
                                .from
                                .as_deref()
                                .and_then(|s| users.get(s))
                                .map(|u| u.nick.clone())
                                .unwrap_or_default();
                            let raw_text = msg.params.first().cloned().unwrap_or_default();
                            let text = if msg.has_flag("ME1") {
                                format!("/me {raw_text}")
                            } else {
                                raw_text
                            };
                            let ts = msg.get_named("TS").and_then(|s| s.parse::<i64>().ok()).unwrap_or_else(|| Utc::now().timestamp());
                            let _ = events.send(EngineEvent::Chat(ChatMessage {
                                hub_url: cfg.url.clone(),
                                from,
                                to: None,
                                text,
                                timestamp: ts,
                                is_pm: false,
                                outgoing: false,
                            }));
                        }
                        (AdcType::Direct | AdcType::Echo, AdcCommand::Msg) => {
                            if msg.msg_type == AdcType::Echo && msg.from == my_sid {
                                continue;
                            }
                            let from = msg
                                .from
                                .as_deref()
                                .and_then(|s| users.get(s))
                                .map(|u| u.nick.clone())
                                .unwrap_or_default();
                            let raw_text = msg.params.first().cloned().unwrap_or_default();
                            let text = if msg.has_flag("ME1") {
                                format!("/me {raw_text}")
                            } else {
                                raw_text
                            };
                            let ts = msg.get_named("TS").and_then(|s| s.parse::<i64>().ok()).unwrap_or_else(|| Utc::now().timestamp());
                            let _ = events.send(EngineEvent::Chat(ChatMessage {
                                hub_url: cfg.url.clone(),
                                from: from.clone(),
                                to: Some(own_nick.clone()),
                                text,
                                timestamp: ts,
                                is_pm: true,
                                outgoing: false,
                            }));
                            if msg.msg_type == AdcType::Direct && away_enabled && !away_msg.is_empty() && !from.is_empty() && from != own_nick {
                                if let (Some(ref sid), Some(target_sid)) = (&my_sid, msg.from.as_ref()) {
                                    let now = Instant::now();
                                    let should_reply = away_replied
                                        .get(&from)
                                        .is_none_or(|last| now.duration_since(*last) > Duration::from_secs(300));
                                    if should_reply {
                                        away_replied.insert(from, now);
                                        let mut reply = AdcMessage::new(AdcType::Direct, AdcCommand::Msg)
                                            .with_from(sid)
                                            .with_to(target_sid);
                                        reply.add_param(&away_msg);
                                        reply.add_named("PM", sid);
                                        if stream.write_all(reply.to_wire().as_bytes()).await.is_err() {
                                            return false;
                                        }
                                    }
                                }
                            }
                        }
                        (AdcType::Direct | AdcType::Udp, AdcCommand::Psr) => {
                            if let (Some(from_user), Some(tth)) = (
                                msg.from.as_deref().and_then(|s| users.get(s)),
                                msg.get_named("TR"),
                            ) {
                                let size = msg.get_named("SI").and_then(|s| s.parse().ok()).unwrap_or(0);
                                let _ = events.send(EngineEvent::SearchResult(SearchResultItem {
                                    nick: from_user.nick.clone(),
                                    cid: from_user.cid.clone(),
                                    hub_url: cfg.url.clone(),
                                    file_path: format!("TTH/{tth}"),
                                    file_name: tth.to_owned(),
                                    size,
                                    is_dir: false,
                                    tth: Some(tth.to_owned()),
                                    free_slots: from_user.slots,
                                    total_slots: from_user.slots,
                                    source_kind: "Hub".into(),
                                }));
                            }
                        }
                        (AdcType::Broadcast, AdcCommand::Sch)
                        | (AdcType::Direct, AdcCommand::Sch)
                        | (AdcType::Feature, AdcCommand::Sch) => {
                            let Some(ref my_sid_val) = my_sid else { continue; };
                            let Some(ref requester_sid) = msg.from else { continue; };
                            if requester_sid == my_sid_val {
                                continue;
                            }
                            if let Some((query, is_tth)) = parse_adc_spy_query(&msg) {
                                let _ = events.send(EngineEvent::IncomingSearch {
                                    hub_url: cfg.url.clone(),
                                    query,
                                    is_tth,
                                });
                            }
                            let matches = match_adc_search(storage, &msg);
                            let token = msg.get_named("TO").unwrap_or_default();
                            let requester = users.get(requester_sid);
                            let sudp_key = msg
                                .get_named("KY")
                                .and_then(|k| decode_base32(k).ok())
                                .and_then(|b| <[u8; 16]>::try_from(b).ok());

                            for rec in matches {
                                let name = std::path::Path::new(&rec.path)
                                    .file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_else(|| rec.path.clone());
                                if let Some(req_user) = requester {
                                    if let Ok(ip) = req_user.ip.parse::<IpAddr>() {
                                        if cfg.allow_private_peers || !is_private_or_local_ip(ip) {
                                            if let Some(udp_port) = msg
                                                .get_named("U4")
                                                .or_else(|| msg.get_named("U6"))
                                                .and_then(|s| s.parse::<u16>().ok())
                                            {
                                                let mut ures =
                                                    AdcMessage::new(AdcType::Udp, AdcCommand::Res);
                                                ures.add_param(my_cid.to_base32());
                                                ures.add_named("FN", &name);
                                                ures.add_named("SI", &rec.size.to_string());
                                                ures.add_named("SL", &cfg.slots.to_string());
                                                ures.add_named("TR", &rec.tth);
                                                if !token.is_empty() {
                                                    ures.add_named("TO", token);
                                                }
                                                let wire = ures.to_wire();
                                                let payload = if let Some(ref key16) = sudp_key {
                                                    sudp_encrypt(key16, wire.as_bytes())
                                                } else {
                                                    wire.into_bytes()
                                                };
                                                let bind_addr = if ip.is_ipv6() { "[::]:0" } else { "0.0.0.0:0" };
                                                if let Ok(udp) = UdpSocket::bind(bind_addr).await
                                                {
                                                    let _ = udp
                                                        .send_to(&payload, SocketAddr::new(ip, udp_port))
                                                        .await;
                                                }
                                                continue;
                                            }
                                        }
                                    }
                                }
                                let mut dres = AdcMessage::new(AdcType::Direct, AdcCommand::Res)
                                    .with_from(my_sid_val)
                                    .with_to(requester_sid);
                                dres.add_named("FN", &name);
                                dres.add_named("SI", &rec.size.to_string());
                                dres.add_named("SL", &cfg.slots.to_string());
                                dres.add_named("TR", &rec.tth);
                                if !token.is_empty() {
                                    dres.add_named("TO", token);
                                }
                                report_hub_command(events, &cfg.url, true, "DRES");
                                let _ = stream.write_all(dres.to_wire().as_bytes()).await;
                            }
                        }
                        (AdcType::Direct, AdcCommand::Res)
                        | (AdcType::Broadcast, AdcCommand::Res) => {
                            let from_user = msg.from.as_deref().and_then(|s| users.get(s));
                            let file_path = msg.get_named("FN").unwrap_or_default().to_string();
                            let is_dir = file_path.ends_with('/');
                            let file_name = file_path
                                .rsplit(['/', '\\'])
                                .find(|s| !s.is_empty())
                                .unwrap_or(&file_path)
                                .to_string();
                            let size = msg.get_named("SI").and_then(|s| s.parse().ok()).unwrap_or(0);
                            let free_slots = msg.get_named("SL").and_then(|s| s.parse().ok()).unwrap_or(0);
                            let tth = msg.get_named("TR").map(|s| s.to_string());
                            let _ = events.send(EngineEvent::SearchResult(SearchResultItem {
                                nick: from_user.map(|u| u.nick.clone()).unwrap_or_default(),
                                cid: from_user.map(|u| u.cid.clone()).unwrap_or_default(),
                                hub_url: cfg.url.clone(),
                                file_path,
                                file_name,
                                size,
                                is_dir,
                                tth,
                                free_slots,
                                total_slots: free_slots,
                                source_kind: "Hub".into(),
                            }));
                        }
                        _ => {}
                    }
                }
            }
        }
    }
}

fn match_nmdc_search(
    storage: &Storage,
    indexer: &ShareIndexer,
    params: &str,
) -> Vec<HashedFileRecord> {
    let parts: Vec<&str> = params.splitn(5, '?').collect();
    if parts.len() < 5 {
        return Vec::new();
    }
    let query = parts[4];
    if let Some(tth) = query.strip_prefix("TTH:") {
        if let Ok(mut hits) = storage.shared_files_by_tth(tth.trim()) {
            if !hits.is_empty() {
                hits.truncate(10);
                return hits;
            }
        }
        if let Some(tmp) = indexer.get_temp_share(tth.trim()) {
            return vec![HashedFileRecord {
                path: tmp.real_path.to_string_lossy().into_owned(),
                size: tmp.size,
                mtime_sec: 0,
                tth: tmp.tth,
                block_size: 1024,
                leaves: Vec::new(),
            }];
        }
        return Vec::new();
    }
    let terms: Vec<String> = query
        .split('$')
        .filter(|s| !s.is_empty())
        .map(|s| s.to_ascii_lowercase())
        .collect();
    if terms.is_empty() {
        return Vec::new();
    }
    storage
        .shared_files()
        .unwrap_or_default()
        .into_iter()
        .filter(|rec| {
            let lower = rec.path.to_ascii_lowercase();
            terms.iter().all(|t| lower.contains(t))
        })
        .take(10)
        .collect()
}

fn match_adc_search(storage: &Storage, msg: &AdcMessage) -> Vec<HashedFileRecord> {
    if let Some(tth) = msg.get_named("TR") {
        let mut hits = storage.shared_files_by_tth(tth).unwrap_or_default();
        hits.truncate(10);
        return hits;
    }
    if msg.get_named("TY") == Some("2") {
        return Vec::new();
    }
    let terms: Vec<String> = msg
        .get_named_all("AN")
        .map(|s| s.to_ascii_lowercase())
        .collect();
    let excludes: Vec<String> = msg
        .get_named_all("NO")
        .map(|s| s.to_ascii_lowercase())
        .collect();
    let exts: Vec<String> = msg
        .get_named_all("EX")
        .map(|s| s.trim_start_matches('.').to_ascii_lowercase())
        .collect();
    let group_mask = msg
        .get_named("GR")
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|&m| m > 0);
    let exact_size = msg.get_named("EQ").and_then(|s| s.parse::<u64>().ok());
    let min_size = msg.get_named("GE").and_then(|s| s.parse::<u64>().ok());
    let max_size = msg.get_named("LE").and_then(|s| s.parse::<u64>().ok());
    let regex = msg
        .get_named("RX")
        .filter(|pat| !pat.is_empty() && pat.len() <= 128)
        .and_then(|pat| {
            regex::RegexBuilder::new(pat)
                .case_insensitive(true)
                .size_limit(64 * 1024)
                .build()
                .ok()
        });
    if terms.is_empty() && regex.is_none() && exts.is_empty() && group_mask.is_none() {
        return Vec::new();
    }
    storage
        .shared_files()
        .unwrap_or_default()
        .into_iter()
        .filter(|rec| {
            let lower = rec.path.to_ascii_lowercase();
            let file_ext = std::path::Path::new(&lower)
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("");
            let ok_terms = terms.iter().all(|t| lower.contains(t));
            let ok_no = !excludes.iter().any(|e| lower.contains(e));
            let ok_ext = exts.is_empty() || exts.iter().any(|e| e == file_ext);
            let ok_group = group_mask.is_none_or(|mask| sega_matches_extension(mask, file_ext));
            let ok_eq = exact_size.is_none_or(|s| rec.size == s);
            let ok_min = min_size.is_none_or(|m| rec.size >= m);
            let ok_max = max_size.is_none_or(|m| rec.size <= m);
            let ok_rx = regex.as_ref().is_none_or(|re| re.is_match(&rec.path));
            ok_terms && ok_no && ok_ext && ok_group && ok_eq && ok_min && ok_max && ok_rx
        })
        .take(10)
        .collect()
}

async fn connect_socks5(
    proxy: &Socks5Config,
    target_host: &str,
    target_port: u16,
) -> std::io::Result<TcpStream> {
    let mut stream = TcpStream::connect((proxy.host.as_str(), proxy.port)).await?;
    let has_auth = !proxy.user.is_empty();
    if has_auth {
        stream.write_all(&[0x05, 0x02, 0x00, 0x02]).await?;
    } else {
        stream.write_all(&[0x05, 0x01, 0x00]).await?;
    }
    let mut method_resp = [0u8; 2];
    stream.read_exact(&mut method_resp).await?;
    if method_resp[0] != 0x05 {
        return Err(std::io::Error::other("Неверный ответ SOCKS5"));
    }
    match method_resp[1] {
        0x00 => {}
        0x02 if has_auth => {
            let user = proxy.user.as_bytes();
            let pass = proxy.pass.as_bytes();
            if user.len() > 255 || pass.len() > 255 {
                return Err(std::io::Error::other(
                    "Слишком длинные логин или пароль SOCKS5",
                ));
            }
            let mut auth = Vec::with_capacity(3 + user.len() + pass.len());
            auth.push(0x01);
            auth.push(user.len() as u8);
            auth.extend_from_slice(user);
            auth.push(pass.len() as u8);
            auth.extend_from_slice(pass);
            stream.write_all(&auth).await?;
            let mut auth_resp = [0u8; 2];
            stream.read_exact(&mut auth_resp).await?;
            if auth_resp[1] != 0x00 {
                return Err(std::io::Error::other("SOCKS5 отклонил логин или пароль"));
            }
        }
        _ => {
            return Err(std::io::Error::other(
                "SOCKS5 не поддерживает выбранную аутентификацию",
            ))
        }
    }
    let host_bytes = target_host.as_bytes();
    if host_bytes.len() > 255 {
        return Err(std::io::Error::other(
            "Слишком длинное имя хоста для SOCKS5",
        ));
    }
    let mut req = Vec::with_capacity(7 + host_bytes.len());
    req.extend_from_slice(&[0x05, 0x01, 0x00, 0x03, host_bytes.len() as u8]);
    req.extend_from_slice(host_bytes);
    req.extend_from_slice(&target_port.to_be_bytes());
    stream.write_all(&req).await?;
    let mut hdr = [0u8; 4];
    stream.read_exact(&mut hdr).await?;
    if hdr[0] != 0x05 || hdr[1] != 0x00 {
        return Err(std::io::Error::other(format!(
            "SOCKS5 ошибка подключения: {}",
            hdr[1]
        )));
    }
    match hdr[3] {
        0x01 => {
            let mut buf = [0u8; 6];
            stream.read_exact(&mut buf).await?;
        }
        0x03 => {
            let len = stream.read_u8().await? as usize;
            let mut buf = vec![0u8; len + 2];
            stream.read_exact(&mut buf).await?;
        }
        0x04 => {
            let mut buf = [0u8; 18];
            stream.read_exact(&mut buf).await?;
        }
        _ => return Err(std::io::Error::other("Неизвестный тип адреса SOCKS5")),
    }
    Ok(stream)
}

fn parse_nmdc_spy_query(params: &str) -> Option<(String, bool)> {
    let mut parts = params.splitn(5, '?');
    let _size_restricted = parts.next()?;
    let _is_max = parts.next()?;
    let _size = parts.next()?;
    let data_type = parts.next()?;
    let pattern = parts.next()?;
    if data_type == "9" || pattern.starts_with("TTH:") {
        let cleaned = pattern.trim();
        return (!cleaned.is_empty()).then(|| (cleaned.to_owned(), true));
    }
    let cleaned = dc_proto::unescape_nmdc(&pattern.replace('$', " "));
    let trimmed = cleaned.trim();
    (!trimmed.is_empty()).then(|| (trimmed.to_owned(), false))
}

fn parse_adc_spy_query(msg: &AdcMessage) -> Option<(String, bool)> {
    if let Some(tr) = msg.get_named("TR").filter(|v| !v.is_empty()) {
        return Some((format!("TTH:{tr}"), true));
    }
    let terms: Vec<&str> = msg
        .params
        .iter()
        .filter_map(|p| p.strip_prefix("AN"))
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect();
    if terms.is_empty() {
        None
    } else {
        Some((terms.join(" "), false))
    }
}

#[cfg(test)]
mod charset_tests {
    use super::*;
    #[test]
    fn enforces_passive_search_rules_without_counting_rejected_queries() {
        let mut rules = NmdcSearchRules::parse("Min 4$$Max 60$$Share 10$$Num 2$$IntPas 20");
        assert!(rules.allow(3, 40, 10, false).is_err());
        assert!(rules.allow(4, 61, 10, false).is_err());
        assert!(rules.allow(4, 40, 9, false).is_err());
        assert!(rules.allow(4, 40, 10, false).is_ok());
        assert!(rules.allow(4, 40, 10, false).is_ok());
        assert!(rules.allow(4, 40, 10, false).is_err());
        assert!(NmdcSearchRules::parse("IntPas -1")
            .allow(10, 40, 10, false)
            .is_err());
    }

    #[test]
    fn detect_only_text_frames() {
        assert!(detect_charset(b"$Lock abc\xff").is_none());
        assert!(detect_charset(b"$Hello Alice").is_none());
        assert_eq!(
            detect_charset("<Иван> Привет".as_bytes()),
            Some(NmdcEncoding::utf8())
        );
        let cp = NmdcEncoding::windows_1251();
        let data = cp.encode("<Иван> Привет");
        let selected = detect_charset(&data).unwrap();
        assert_eq!(selected.decode(&data), "<Иван> Привет");
    }

    #[tokio::test]
    async fn socks5_userpass_handshake() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let server = tokio::spawn(async move {
            let (mut s, _) = listener.accept().await.unwrap();
            let mut greet = [0u8; 4];
            s.read_exact(&mut greet).await.unwrap();
            assert_eq!(greet, [0x05, 0x02, 0x00, 0x02]);
            s.write_all(&[0x05, 0x02]).await.unwrap();
            let mut ver = [0u8; 2];
            s.read_exact(&mut ver).await.unwrap();
            assert_eq!(ver, [0x01, 0x04]); // user "user"
            let mut u = [0u8; 4];
            s.read_exact(&mut u).await.unwrap();
            assert_eq!(&u, b"user");
            let plen = s.read_u8().await.unwrap();
            assert_eq!(plen, 4);
            let mut p = [0u8; 4];
            s.read_exact(&mut p).await.unwrap();
            assert_eq!(&p, b"pass");
            s.write_all(&[0x01, 0x00]).await.unwrap();

            let mut req_hdr = [0u8; 5];
            s.read_exact(&mut req_hdr).await.unwrap();
            assert_eq!(&req_hdr[..4], &[0x05, 0x01, 0x00, 0x03]);
            let mut rest = vec![0u8; req_hdr[4] as usize + 2];
            s.read_exact(&mut rest).await.unwrap();
            s.write_all(&[0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0x01, 0x9B])
                .await
                .unwrap();
        });
        let cfg = Socks5Config {
            host: addr.ip().to_string(),
            port: addr.port(),
            user: "user".into(),
            pass: "pass".into(),
        };
        let _stream = connect_socks5(&cfg, "example.org", 411).await.unwrap();
        server.await.unwrap();
    }

    #[test]
    fn parse_spy_queries() {
        assert_eq!(
            parse_nmdc_spy_query("F?T?0?1?ubuntu$24.04$iso"),
            Some(("ubuntu 24.04 iso".into(), false))
        );
        assert_eq!(
            parse_nmdc_spy_query("F?T?0?9?TTH:ABCDEFGHIJKLMNOPQRSTUVWXYZ23456789ABCDEFG"),
            Some(("TTH:ABCDEFGHIJKLMNOPQRSTUVWXYZ23456789ABCDEFG".into(), true))
        );
        assert_eq!(parse_nmdc_spy_query("F?T?0?1?   "), None);

        let mut adc_text = AdcMessage::new(AdcType::Broadcast, AdcCommand::Sch);
        adc_text.add_named("AN", "rust");
        adc_text.add_named("AN", "book");
        assert_eq!(
            parse_adc_spy_query(&adc_text),
            Some(("rust book".into(), false))
        );

        let mut adc_tth = AdcMessage::new(AdcType::Broadcast, AdcCommand::Sch);
        adc_tth.add_named("TR", "ABCDEFGHIJKLMNOPQRSTUVWXYZ23456789ABCDEFG");
        assert_eq!(
            parse_adc_spy_query(&adc_tth),
            Some(("TTH:ABCDEFGHIJKLMNOPQRSTUVWXYZ23456789ABCDEFG".into(), true))
        );
    }
}

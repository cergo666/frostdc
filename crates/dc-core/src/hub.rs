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
    adc::CLIENT_ADC_FEATURES, decode_base32, is_extended_lock, lock_to_key, sudp_encrypt,
    AdcCommand, AdcMessage, AdcType, Cid, HubUrl, NmdcCommand, NmdcEncoding, Pid,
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
    PrivateMessage {
        target: String,
        message: String,
    },
    Search {
        text: String,
        tth: Option<String>,
        token: String,
    },
    Fetch {
        nick: String,
        identifier: String,
        reply: oneshot::Sender<Result<Vec<u8>, CoreError>>,
    },
    RunUserCommand {
        label: String,
        nick: String,
        answers: Vec<String>,
        reply: oneshot::Sender<Result<(), CoreError>>,
    },
    Disconnect,
}

#[derive(Clone)]
pub struct HubConfig {
    pub url: String,
    pub transfers: TransferManager,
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
    let mut urls = vec![cfg.url.clone()];
    for f in &cfg.failover_urls {
        if !f.is_empty() && !urls.contains(f) {
            urls.push(f.clone());
        }
    }
    let mut url_idx = 0usize;

    loop {
        let current_url_str = urls[url_idx % urls.len()].clone();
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

        let connect_res = tokio::time::timeout(
            Duration::from_secs(12),
            TcpStream::connect(hub_url.socket_addr_str()),
        )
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
                            &geoip,
                            &storage,
                            &events,
                            &on_dht_peer,
                            &mut rx,
                        )
                        .await
                    } else {
                        run_nmdc_session(
                            tls_stream, &cfg, &hub_url, &geoip, &storage, &indexer, &events,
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
            run_adc_session(tcp, &cfg, &geoip, &storage, &events, &on_dht_peer, &mut rx).await
        } else {
            run_nmdc_session(
                tcp, &cfg, &hub_url, &geoip, &storage, &indexer, &events, &mut rx,
            )
            .await
        };

        if should_stop {
            let _ = events.send(EngineEvent::HubStatus {
                hub_url: cfg.url.clone(),
                status: "Disconnected".into(),
                connected: false,
            });
            break;
        }
        let _ = events.send(EngineEvent::HubStatus {
            hub_url: cfg.url.clone(),
            status: "Connection closed by hub".into(),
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
    nick: String,
    identifier: String,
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

fn nmdc_myinfo(cfg: &HubConfig, active: bool) -> String {
    let mode = if active { 'A' } else { 'P' };
    format!(
        "$MyINFO $ALL {} {}<FrostDC V:{},M:{mode},H:1/0/0,S:{}>$ $100\x11${}${}$|",
        cfg.nick,
        dc_proto::escape_nmdc(&cfg.description),
        env!("CARGO_PKG_VERSION"),
        cfg.slots,
        dc_proto::escape_nmdc(&cfg.email),
        cfg.share_bytes
    )
}

#[derive(Default)]
struct NmdcSearchRules {
    min_chars: usize,
    max_bytes: usize,
    min_share: u64,
    interval: i32,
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
                "IntPas" => rules.interval = value.parse().unwrap_or_default(),
                "Num" => rules.burst = value.parse::<usize>().unwrap_or(1).clamp(1, 1000),
                _ => {}
            }
        }
        rules
    }

    fn allow(&mut self, chars: usize, bytes: usize, share: u64) -> Result<(), &'static str> {
        if self.interval < 0 {
            return Err("Хаб отключил пассивный поиск");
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
        if self.interval != 0 {
            let window = Duration::from_secs(self.interval as u64);
            self.sent.retain(|instant| instant.elapsed() < window);
            if self.sent.len() >= self.burst {
                return Err("Хаб ограничивает частоту поиска");
            }
            self.sent.push_back(Instant::now());
        }
        Ok(())
    }
}

async fn run_nmdc_session<S>(
    mut stream: S,
    cfg: &HubConfig,
    connected_url: &HubUrl,
    geoip: &GeoIpService,
    storage: &Storage,
    indexer: &ShareIndexer,
    events: &broadcast::Sender<EngineEvent>,
    rx: &mut mpsc::Receiver<HubCommand>,
) -> bool
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut enc = NmdcEncoding::from_label(&cfg.encoding);
    let mut detecting = cfg.encoding.eq_ignore_ascii_case("auto");
    let mut operators = std::collections::HashSet::new();
    let mut bots = std::collections::HashSet::new();
    let mut read_buf = vec![0u8; 8192];
    let mut pending = Vec::<u8>::new();
    let mut users: HashMap<String, OnlineUser> = HashMap::new();
    let mut sent_nick = false;
    let mut advertised_active = false;
    let mut search_rules = NmdcSearchRules::default();

    let mut commands = std::collections::BTreeMap::<String, String>::new();
    let mut avatar_supported = false;
    let mut tls_supported = false;
    let mut peer_tls = std::collections::HashSet::new();
    let mut request: Option<PeerRequest> = None;
    loop {
        tokio::select! {
            Some(cmd) = rx.recv() => {
                match cmd {
                    HubCommand::Disconnect => return true,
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
                    HubCommand::Fetch { nick, identifier, reply } => {
                        if request.as_ref().is_some_and(|r| r.deadline > Instant::now() && !r.reply.is_closed()) {
                            let _ = reply.send(Err(request_error("Уже запрошено подключение к участнику этого хаба")));
                            continue;
                        }
                        if !users.contains_key(&nick) || nick == cfg.nick || nick.contains([' ', '|', '$']) {
                            let _ = reply.send(Err(request_error("Участник недоступен")));
                            continue;
                        }
                        let secure = tls_supported && peer_tls.contains(&nick);
                        let peer_active = users.get(&nick).and_then(|u| u.tcp_active);
                        let endpoint = cfg.transfers.nmdc_endpoint(secure).filter(|_| peer_active != Some(true));
                        if let Some(addr) = endpoint {
                            let ip = users.get(&nick).and_then(|u| u.ip.parse().ok());
                            if !advertised_active {
                                if stream.write_all(&enc.encode(&nmdc_myinfo(cfg, true))).await.is_err() { return false; }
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
                                            result = manager.fetch_nmdc_incoming(receiver, secure, &local, &nick, &encoding, &identifier, &hub) => { let _ = reply.send(result); }
                                        }
                                    });
                                }
                                Err(error) => { let _ = reply.send(Err(error)); }
                            }
                            continue;
                        }
                        if peer_active == Some(false) {
                            let _ = reply.send(Err(request_error("Оба участника в пассивном режиме NMDC. Нужен доступный входящий порт")));
                            continue;
                        }
                        report_hub_command(events, &cfg.url, true, "$RevConnectToMe");
                        let line = format!("$RevConnectToMe {} {nick}|", cfg.nick);
                        if stream.write_all(&enc.encode(&line)).await.is_err() { return false; }
                        request = Some(PeerRequest { nick, identifier, reply, deadline: Instant::now() + Duration::from_secs(30) });
                    }
                    HubCommand::Say(text) => {
                        let line = format!("<{}> {}|", cfg.nick, dc_proto::escape_nmdc(&text));
                        if stream.write_all(&enc.encode(&line)).await.is_err() {
                            return false;
                        }
                    }
                    HubCommand::PrivateMessage { target, message } => {
                        let line = format!(
                            "$To: {target} From: {} $<{}> {}|",
                            cfg.nick,
                            cfg.nick,
                            dc_proto::escape_nmdc(&message)
                        );
                        if stream.write_all(&enc.encode(&line)).await.is_err() {
                            return false;
                        }
                    }
                    HubCommand::Search { text, tth, .. } => {
                        let line = if let Some(ref h) = tth {
                            format!("$Search Hub:{} F?T?0?9?TTH:{h}|", cfg.nick)
                        } else {
                            let q = dc_proto::escape_nmdc(&text).replace(' ', "$");
                            format!("$Search Hub:{} F?F?0?1?{q}|", cfg.nick)
                        };
                        let bytes = enc.encode(&line);
                        let chars = tth.as_ref().map_or_else(|| text.trim().chars().count(), |hash| hash.len() + 4);
                        let share = storage.share_stats().map_or(cfg.share_bytes, |(_, bytes)| bytes);
                        if let Err(reason) = search_rules.allow(chars, bytes.len().saturating_sub(1), share) {
                            let _ = events.send(EngineEvent::Chat(ChatMessage {
                                hub_url: cfg.url.clone(), from: "FrostDC".into(), to: None,
                                text: reason.into(), timestamp: Utc::now().timestamp(), is_pm: false,
                            }));
                            continue;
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
                pending.extend_from_slice(&read_buf[..n]);
                if pending.len() > cfg.max_line_bytes.max(1024 * 1024) {
                    warn!("NMDC hub exceeded max buffered bytes, disconnecting");
                    return false;
                }
                let mut changed = false;
                while let Some(pos) = pending.iter().position(|&b| b == b'|') {
                    let frame: Vec<u8> = pending.drain(..=pos).collect();
                    let frame = &frame[..frame.len() - 1];
                    if frame.is_empty() {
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
                    match NmdcCommand::parse_bytes(frame, &frame_encoding) {
                        NmdcCommand::Lock { lock, .. } => {
                            if is_extended_lock(&lock) {
                                let _ = stream.write_all(b"$Supports NoGetINFO UserCommand UserIP2 TTHSearch TLS Avatar HubTopic HubURL SearchRule|").await;
                            }
                            let key = lock_to_key(&lock);
                            let mut key_cmd = b"$Key ".to_vec();
                            key_cmd.extend_from_slice(&key);
                            key_cmd.push(b'|');
                            let _ = stream.write_all(&key_cmd).await;
                            if !sent_nick {
                                let vn = format!("$ValidateNick {}|", cfg.nick);
                                let _ = stream.write_all(&enc.encode(&vn)).await;
                                sent_nick = true;
                            }
                        }
                        NmdcCommand::Supports(features) => {
                            avatar_supported |= features.iter().any(|feature| feature == "Avatar");
                            tls_supported |= features.iter().any(|feature| feature == "TLS");
                            let _ = events.send(EngineEvent::NmdcFeatures { hub_url: cfg.url.clone(), avatar: avatar_supported, tls: tls_supported });
                            if cfg.encoding.eq_ignore_ascii_case("auto") && features.iter().any(|f| f.eq_ignore_ascii_case("UTF8")) {
                                enc = NmdcEncoding::utf8();
                                detecting = false;
                            }
                        }
                        NmdcCommand::GetPass => {
                            let line = format!("$MyPass {}|", cfg.password);
                            let _ = stream.write_all(&enc.encode(&line)).await;
                        }
                        NmdcCommand::Hello(nick) => {
                            if nick == cfg.nick {
                                let _ = stream.write_all(b"$Version 1,0091|").await;
                                advertised_active = cfg.transfers.nmdc_endpoint(false).is_some() || cfg.transfers.nmdc_endpoint(true).is_some();
                                let myinfo = format!("{}$GetNickList|", nmdc_myinfo(cfg, advertised_active));
                                if stream.write_all(&enc.encode(&myinfo)).await.is_err() { return false; }
                                let _ = events.send(EngineEvent::HubStatus {
                                    hub_url: cfg.url.clone(),
                                    status: "Connected (NMDC)".into(),
                                    connected: true,
                                });
                            }
                        }
                        NmdcCommand::ConnectToMe { nick, address, port, tls } if nick == cfg.nick => {
                            if let Some(addr) = peer_address(&address, port, cfg.allow_private_peers) {
                                if let Some(mut r) = request.take().filter(|r| r.deadline > Instant::now() && !r.reply.is_closed()) {
                                    let manager = cfg.transfers.clone();
                                    let local_nick = cfg.nick.clone();
                                    let hub = cfg.url.clone();
                                    let encoding = enc.clone();
                                    tokio::spawn(async move {
                                        tokio::select! {
                                            _ = r.reply.closed() => {}
                                            result = manager.fetch_nmdc(addr, tls, &local_nick, &r.nick, &encoding, &r.identifier, &hub) => { let _ = r.reply.send(result); }
                                        }
                                    });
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
                        NmdcCommand::Raw(line) if line == "$GetHubURL" => {
                            let mut address = connected_url.clone();
                            address.keyprint = None;
                            let line = format!("$MyHubURL {}|", address.normalized());
                            if stream.write_all(&enc.encode(&line)).await.is_err() { return false; }
                        }
                        NmdcCommand::Raw(line) if line == "$SearchRule" || line.starts_with("$SearchRule ") => {
                            search_rules = NmdcSearchRules::parse(line.strip_prefix("$SearchRule ").unwrap_or(""));
                        }
                        NmdcCommand::Raw(line) if line.starts_with("$HubTopic ") => {
                            let topic = dc_proto::unescape_nmdc(line.trim_start_matches("$HubTopic "));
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
                            }
                            if let Some(list) = line.strip_prefix("$Avatar ").and_then(|line| line.strip_suffix("$$")) {
                                for item in list.split("$$") {
                                    let (nick, hash) = item.rsplit_once(' ').filter(|(_, h)| h.parse::<dc_proto::TthValue>().is_ok()).unwrap_or((item, ""));
                                    if !nick.is_empty() && users.len() < 100_000 {
                                        users.entry(nick.to_owned()).or_insert_with(|| OnlineUser { nick: nick.into(), ..Default::default() }).avatar_tth = hash.to_owned();
                                        changed = true;
                                    }
                                }
                            }
                        }
                        NmdcCommand::HubName(name) => {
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
                                is_pm: false,
                            }));
                        }
                        NmdcCommand::PrivateMessage { from, to, message } => {
                            let _ = events.send(EngineEvent::Chat(ChatMessage {
                                hub_url: cfg.url.clone(),
                                from,
                                to: Some(to),
                                text: message,
                                timestamp: Utc::now().timestamp(),
                                is_pm: true,
                            }));
                        }
                        NmdcCommand::OpList(names) => {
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
                                tcp_active: info.active,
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
                            peer_tls.remove(&nick);
                            operators.remove(&nick);
                            bots.remove(&nick);
                            users.remove(&nick);
                            changed = true;
                        }
                        NmdcCommand::Search { source, params } => {
                            let matches = match_nmdc_search(storage, indexer, &params);
                            for rec in matches {
                                let name = std::path::Path::new(&rec.path)
                                    .file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_else(|| rec.path.clone());
                                let mut sr = format!(
                                    "$SR {} {}\x05{} {}/{}\x05TTH:{} ({})|",
                                    cfg.nick,
                                    name,
                                    rec.size,
                                    cfg.slots,
                                    cfg.slots,
                                    rec.tth,
                                    cfg.url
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
                        NmdcCommand::SearchResult {
                            nick,
                            path,
                            size,
                            is_dir,
                            free_slots,
                            total_slots,
                            tth,
                            ..
                        } => {
                            let file_name = path
                                .rsplit(['\\', '/'])
                                .next()
                                .unwrap_or(&path)
                                .to_string();
                            let _ = events.send(EngineEvent::SearchResult(SearchResultItem {
                                nick,
                                cid: String::new(),
                                hub_url: cfg.url.clone(),
                                file_path: path,
                                file_name,
                                size,
                                is_dir,
                                tth,
                                free_slots,
                                total_slots,
                                source_kind: "Hub".into(),
                            }));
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

async fn run_adc_session<S>(
    mut stream: S,
    cfg: &HubConfig,
    geoip: &GeoIpService,
    storage: &Storage,
    events: &broadcast::Sender<EngineEvent>,
    on_dht_peer: &Arc<dyn Fn(Cid, String, u16) + Send + Sync>,
    rx: &mut mpsc::Receiver<HubCommand>,
) -> bool
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let my_cid = cfg.pid.to_cid();
    let mut sup = AdcMessage::new(AdcType::Hub, AdcCommand::Sup);
    sup.add_param("ADUCMD");
    for feat in CLIENT_ADC_FEATURES {
        sup.add_param(format!("AD{feat}"));
    }
    if stream.write_all(sup.to_wire().as_bytes()).await.is_err() {
        return false;
    }

    let mut read_buf = vec![0u8; 8192];
    let mut pending = Vec::<u8>::new();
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
                    HubCommand::Fetch { nick, identifier, reply } => {
                        let Some((from, (to, peer))) = my_sid.as_ref().zip(users.iter().find(|(_, u)| u.nick == nick && u.nick != cfg.nick)) else {
                            let _ = reply.send(Err(request_error("Участник недоступен")));
                            continue;
                        };
                        if peer.tcp_active == Some(false) {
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
                        let keyprint = peer_keyprints.get(to).cloned();
                        rcm.add_param(if keyprint.is_some() { "ADCS/0.10" } else { "ADC/1.0" });
                        rcm.add_param(&token);
                        if stream.write_all(rcm.to_wire().as_bytes()).await.is_err() { return false; }
                        requests.insert(token, (PeerRequest { nick, identifier, reply, deadline: Instant::now() + Duration::from_secs(30) }, keyprint));
                    }
                    HubCommand::Say(text) => {
                        if let Some(ref sid) = my_sid {
                            let mut msg = AdcMessage::new(AdcType::Broadcast, AdcCommand::Msg).with_from(sid);
                            msg.add_param(text);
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
                                msg.add_param(message);
                                msg.add_named("PM", sid);
                                if stream.write_all(msg.to_wire().as_bytes()).await.is_err() {
                                    return false;
                                }
                            }
                        }
                    }
                    HubCommand::Search { text, tth, token } => {
                        if let Some(ref sid) = my_sid {
                            let mut msg = AdcMessage::new(AdcType::Broadcast, AdcCommand::Sch).with_from(sid);
                            msg.add_named("TO", &token);
                            if let Some(h) = tth {
                                msg.add_named("TR", &h);
                            } else {
                                for term in text.split_whitespace() {
                                    msg.add_named("AN", term);
                                }
                            }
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
                pending.extend_from_slice(&read_buf[..n]);
                if pending.len() > cfg.max_line_bytes.max(1024 * 1024) {
                    warn!("ADC hub exceeded max buffered bytes, disconnecting");
                    return false;
                }
                while let Some(pos) = pending.iter().position(|&b| b == b'\n') {
                    let frame: Vec<u8> = pending.drain(..=pos).collect();
                    let Ok(line) = std::str::from_utf8(&frame) else { continue; };
                    let Ok(msg) = AdcMessage::parse(line) else {
                        continue;
                    };
                    match (msg.msg_type, msg.command) {
                        (AdcType::Info, AdcCommand::Sid) => {
                            if let Some(sid) = msg.params.first().cloned() {
                                my_sid = Some(sid.clone());
                                let mut inf = AdcMessage::new(AdcType::Broadcast, AdcCommand::Inf).with_from(&sid);
                                inf.add_named("ID", &my_cid.to_base32());
                                inf.add_named("PD", &cfg.pid.to_base32());
                                inf.add_named("KP", cfg.transfers.keyprint());
                                inf.add_named("NI", &cfg.nick);
                                inf.add_named("DE", &cfg.description);
                                inf.add_named("VE", "FrostDC/0.1");
                                inf.add_named("SS", &cfg.share_bytes.to_string());
                                inf.add_named("SL", &cfg.slots.to_string());
                                inf.add_named("SU", "ADC0,ADCS,UDP4,ZST1,SUDP,MCN1,CCPM,DMSG,HBRI,DHT0,PFSR");
                                let _ = stream.write_all(inf.to_wire().as_bytes()).await;
                                let _ = events.send(EngineEvent::HubStatus {
                                    hub_url: cfg.url.clone(),
                                    status: "Connected (ADC)".into(),
                                    connected: true,
                                });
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
                        (AdcType::Direct, AdcCommand::Ctm) => {
                            if let (Some(peer), [protocol, port, token, ..]) = (msg.from.as_ref().and_then(|sid| users.get(sid)), msg.params.as_slice()) {
                                if msg.to == my_sid && requests.get(token).is_some_and(|(r, keyprint)| r.nick == peer.nick && r.deadline > Instant::now() && !r.reply.is_closed() && protocol == if keyprint.is_some() { "ADCS/0.10" } else { "ADC/1.0" }) {
                                    if let Some(addr) = port.parse().ok().and_then(|port| peer_address(&peer.ip, port, cfg.allow_private_peers)) {
                                        if let Some((mut r, keyprint)) = requests.remove(token) {
                                            let manager = cfg.transfers.clone();
                                            let cid = peer.cid.clone();
                                            let token = token.clone();
                                            tokio::spawn(async move {
                                                tokio::select! {
                                                    _ = r.reply.closed() => {}
                                                    result = manager.fetch_adc_list(addr, &token, &cid, keyprint) => { let _ = r.reply.send(result); }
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
                        }
                        (AdcType::Broadcast, AdcCommand::Inf) => {
                            if let Some(ref sid) = msg.from {
                                if let Some(kp) = msg.get_named("KP") {
                                    if kp.is_empty() { peer_keyprints.remove(sid); }
                                    else if kp.starts_with("SHA256/") { peer_keyprints.insert(sid.clone(), kp.to_owned()); }
                                }
                                let entry = users.entry(sid.clone()).or_insert_with(|| OnlineUser {
                                    sid: Some(sid.clone()),
                                    ..Default::default()
                                });
                                if let Some(v) = msg.get_named("NI") { entry.nick = v.to_string(); }
                                if let Some(v) = msg.get_named("SU") { entry.tcp_active = Some(v.split(',').any(|feature| matches!(feature, "TCP4" | "TCP6"))); }
                                if let Some(v) = msg.get_named("ID") { entry.cid = v.to_string(); }
                                if let Some(flags) = msg.get_named("CT").and_then(|v|v.parse::<u32>().ok()) {
                                    entry.is_bot = flags & 1 != 0;
                                    entry.is_op = flags & (4 | 8 | 16) != 0;
                                }
                                if let Some(v) = msg.get_named("DE") { entry.description = v.to_string(); }
                                if let Some(v) = msg.get_named("SS") { entry.share_bytes = v.parse().unwrap_or(0); }
                                if let Some(v) = msg.get_named("SL") { entry.slots = v.parse().unwrap_or(0); }
                                if let Some(ip) = msg.get_named("I4").or_else(|| msg.get_named("I6")) {
                                    entry.ip = ip.to_string();
                                    if let Some(c) = geoip.lookup_str(ip) {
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
                                peer_keyprints.remove(sid);
                                users.remove(sid);
                                let _ = events.send(EngineEvent::UsersUpdated {
                                    hub_url: cfg.url.clone(),
                                    users: users.values().cloned().collect(),
                                });
                            }
                        }
                        (AdcType::Broadcast, AdcCommand::Msg) => {
                            let from = msg
                                .from
                                .as_deref()
                                .and_then(|s| users.get(s))
                                .map(|u| u.nick.clone())
                                .unwrap_or_default();
                            let text = msg.params.first().cloned().unwrap_or_default();
                            let _ = events.send(EngineEvent::Chat(ChatMessage {
                                hub_url: cfg.url.clone(),
                                from,
                                to: None,
                                text,
                                timestamp: Utc::now().timestamp(),
                                is_pm: false,
                            }));
                        }
                        (AdcType::Direct, AdcCommand::Msg) => {
                            let from = msg
                                .from
                                .as_deref()
                                .and_then(|s| users.get(s))
                                .map(|u| u.nick.clone())
                                .unwrap_or_default();
                            let text = msg.params.first().cloned().unwrap_or_default();
                            let _ = events.send(EngineEvent::Chat(ChatMessage {
                                hub_url: cfg.url.clone(),
                                from,
                                to: Some(cfg.nick.clone()),
                                text,
                                timestamp: Utc::now().timestamp(),
                                is_pm: true,
                            }));
                        }
                        (AdcType::Broadcast, AdcCommand::Sch)
                        | (AdcType::Direct, AdcCommand::Sch)
                        | (AdcType::Feature, AdcCommand::Sch) => {
                            let Some(ref my_sid_val) = my_sid else { continue; };
                            let Some(ref requester_sid) = msg.from else { continue; };
                            if requester_sid == my_sid_val {
                                continue;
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
                                if let (Some(req_user), Some(ref key16)) = (requester, sudp_key) {
                                    if let Ok(ip) = req_user.ip.parse::<IpAddr>() {
                                        if cfg.allow_private_peers || !is_private_or_local_ip(ip) {
                                            if let Some(u4) = msg
                                                .get_named("U4")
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
                                                let payload = sudp_encrypt(
                                                    key16,
                                                    ures.to_wire().as_bytes(),
                                                );
                                                if let Ok(udp) = UdpSocket::bind("0.0.0.0:0").await
                                                {
                                                    let _ = udp
                                                        .send_to(&payload, SocketAddr::new(ip, u4))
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
                                let _ = stream.write_all(dres.to_wire().as_bytes()).await;
                            }
                        }
                        (AdcType::Direct, AdcCommand::Res)
                        | (AdcType::Broadcast, AdcCommand::Res) => {
                            let from_user = msg.from.as_deref().and_then(|s| users.get(s));
                            let file_path = msg.get_named("FN").unwrap_or_default().to_string();
                            let file_name = file_path
                                .rsplit(['/', '\\'])
                                .next()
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
                                is_dir: false,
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
    let terms: Vec<String> = msg
        .get_named_all("AN")
        .map(|s| s.to_ascii_lowercase())
        .collect();
    let excludes: Vec<String> = msg
        .get_named_all("NO")
        .map(|s| s.to_ascii_lowercase())
        .collect();
    let min_size = msg.get_named("GE").and_then(|s| s.parse::<u64>().ok());
    let max_size = msg.get_named("LE").and_then(|s| s.parse::<u64>().ok());
    if terms.is_empty() {
        return Vec::new();
    }
    storage
        .shared_files()
        .unwrap_or_default()
        .into_iter()
        .filter(|rec| {
            let lower = rec.path.to_ascii_lowercase();
            let ok_terms = terms.iter().all(|t| lower.contains(t));
            let ok_no = !excludes.iter().any(|e| lower.contains(e));
            let ok_min = min_size.is_none_or(|m| rec.size >= m);
            let ok_max = max_size.is_none_or(|m| rec.size <= m);
            ok_terms && ok_no && ok_min && ok_max
        })
        .take(10)
        .collect()
}

#[cfg(test)]
mod charset_tests {
    use super::*;
    #[test]
    fn enforces_passive_search_rules_without_counting_rejected_queries() {
        let mut rules = NmdcSearchRules::parse("Min 4$$Max 60$$Share 10$$Num 2$$IntPas 20");
        assert!(rules.allow(3, 40, 10).is_err());
        assert!(rules.allow(4, 61, 10).is_err());
        assert!(rules.allow(4, 40, 9).is_err());
        assert!(rules.allow(4, 40, 10).is_ok());
        assert!(rules.allow(4, 40, 10).is_ok());
        assert!(rules.allow(4, 40, 10).is_err());
        assert!(NmdcSearchRules::parse("IntPas -1")
            .allow(10, 40, 10)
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
}

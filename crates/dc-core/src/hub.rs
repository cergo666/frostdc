//! Async Tokio hub client supporting NMDC (`dchub://`, `nmdcs://`) and ADC/ADCS (`adc://`, `adcs://`)
//! with strict per-hub encoding, Hub Failover rotation, `DHT0` peer harvesting, and bounded buffers.

use crate::engine::{ChatMessage, EngineEvent, OnlineUser};
use crate::geoip::{normalize_country, GeoIpService};
use crate::rate_limit::is_private_or_local_ip;
use crate::search::SearchResultItem;
use crate::tls::TlsMaterial;
use chrono::Utc;
use dc_proto::{
    adc::CLIENT_ADC_FEATURES, decode_base32, is_extended_lock, is_nmdc_tls_lock, lock_to_key,
    sudp_encrypt, AdcCommand, AdcMessage, AdcType, Cid, HubUrl, NmdcCommand, NmdcEncoding, Pid,
};
use dc_storage::{HashedFileRecord, ShareIndexer, Storage};
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr};
use std::str::FromStr;
use std::sync::Arc;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::{broadcast, mpsc};
use tracing::{info, warn};

#[derive(Clone, Debug)]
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
    SetEncoding(String),
    Disconnect,
}

#[derive(Clone, Debug)]
pub struct HubConfig {
    pub url: String,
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
    pub use_tls: bool,
    pub active_mode: bool,
    pub away_enabled: bool,
    pub line_speed: String,
    pub connected_hubs: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SessionExit {
    Reconnect,
    Stop,
    UpgradeToTls,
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
    let mut force_tls_upgrade = false;
    let mut tls_upgrade_failed = false;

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

        let use_tls_now = hub_url.protocol.is_tls() || (force_tls_upgrade && !tls_upgrade_failed);

        let _ = events.send(EngineEvent::HubStatus {
            hub_url: cfg.url.clone(),
            status: if force_tls_upgrade {
                format!("Переход на TLS ({})...", hub_url.socket_addr_str())
            } else {
                format!("Подключение к {}...", hub_url.normalized())
            },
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
                force_tls_upgrade = false;
                tls_upgrade_failed = false;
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
                force_tls_upgrade = false;
                tls_upgrade_failed = false;
                if wait_reconnect_or_stop(&mut rx, Duration::from_secs(10)).await {
                    break;
                }
                continue;
            }
        };

        let exit = if use_tls_now {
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
                    let _ = events.send(EngineEvent::HubTls {
                        hub_url: cfg.url.clone(),
                        is_tls: true,
                    });
                    if hub_url.protocol.is_adc() {
                        if run_adc_session(
                            tls_stream,
                            &cfg,
                            &geoip,
                            &storage,
                            &events,
                            &on_dht_peer,
                            &mut rx,
                        )
                        .await
                        {
                            SessionExit::Stop
                        } else {
                            SessionExit::Reconnect
                        }
                    } else {
                        run_nmdc_session(
                            tls_stream, &cfg, &geoip, &storage, &indexer, &events, &mut rx, true,
                            false,
                        )
                        .await
                    }
                }
                Err(e) => {
                    if force_tls_upgrade && !hub_url.protocol.is_tls() {
                        tls_upgrade_failed = true;
                        force_tls_upgrade = false;
                        continue;
                    }
                    let _ = events.send(EngineEvent::HubStatus {
                        hub_url: cfg.url.clone(),
                        status: format!("TLS handshake failed: {e}"),
                        connected: false,
                    });
                    SessionExit::Reconnect
                }
            }
        } else {
            let _ = events.send(EngineEvent::HubTls {
                hub_url: cfg.url.clone(),
                is_tls: false,
            });
            if hub_url.protocol.is_adc() {
                if run_adc_session(tcp, &cfg, &geoip, &storage, &events, &on_dht_peer, &mut rx)
                    .await
                {
                    SessionExit::Stop
                } else {
                    SessionExit::Reconnect
                }
            } else {
                run_nmdc_session(
                    tcp,
                    &cfg,
                    &geoip,
                    &storage,
                    &indexer,
                    &events,
                    &mut rx,
                    false,
                    cfg.use_tls && !tls_upgrade_failed,
                )
                .await
            }
        };

        match exit {
            SessionExit::UpgradeToTls => {
                force_tls_upgrade = true;
                continue;
            }
            SessionExit::Stop => {
                let _ = events.send(EngineEvent::HubStatus {
                    hub_url: cfg.url.clone(),
                    status: "Отключён".into(),
                    connected: false,
                });
                break;
            }
            SessionExit::Reconnect => {
                url_idx += 1;
                force_tls_upgrade = false;
                tls_upgrade_failed = false;
                if wait_reconnect_or_stop(&mut rx, Duration::from_secs(15)).await {
                    break;
                }
            }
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

#[allow(clippy::too_many_arguments)]
async fn run_nmdc_session<S>(
    mut stream: S,
    cfg: &HubConfig,
    geoip: &GeoIpService,
    storage: &Storage,
    indexer: &ShareIndexer,
    events: &broadcast::Sender<EngineEvent>,
    rx: &mut mpsc::Receiver<HubCommand>,
    is_tls_session: bool,
    can_upgrade_tls: bool,
) -> SessionExit
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let mut enc = NmdcEncoding::from_label(&cfg.encoding);
    let mut detected_cp1251 = false;
    let mut read_buf = vec![0u8; 8192];
    let mut pending = Vec::<u8>::new();
    let mut users: HashMap<String, OnlineUser> = HashMap::new();
    let mut ops: HashSet<String> = HashSet::new();
    let mut bots: HashSet<String> = HashSet::new();
    let mut users_dirty = false;
    let mut flush_tick = tokio::time::interval(Duration::from_millis(250));
    let mut sent_nick = false;

    let encode_out = |text: &str, enc: &NmdcEncoding, cp1251: bool| -> Vec<u8> {
        if enc.is_auto() && cp1251 {
            NmdcEncoding::windows_1251().encode(text)
        } else {
            enc.encode(text)
        }
    };

    loop {
        tokio::select! {
            _ = flush_tick.tick() => {
                if users_dirty {
                    users_dirty = false;
                    let _ = events.send(EngineEvent::UsersUpdated {
                        hub_url: cfg.url.clone(),
                        users: users.values().cloned().collect(),
                    });
                }
            }
            Some(cmd) = rx.recv() => {
                match cmd {
                    HubCommand::Disconnect => return SessionExit::Stop,
                    HubCommand::SetEncoding(label) => {
                        enc = NmdcEncoding::from_label(&label);
                        detected_cp1251 = false;
                        let _ = events.send(EngineEvent::HubEncoding {
                            hub_url: cfg.url.clone(),
                            encoding: enc.label().to_string(),
                        });
                    }
                    HubCommand::Say(text) => {
                        let line = format!("<{}> {}|", cfg.nick, dc_proto::escape_nmdc(&text));
                        if stream.write_all(&encode_out(&line, &enc, detected_cp1251)).await.is_err() {
                            return SessionExit::Reconnect;
                        }
                    }
                    HubCommand::PrivateMessage { target, message } => {
                        let line = format!(
                            "$To: {target} From: {} $<{}> {}|",
                            cfg.nick,
                            cfg.nick,
                            dc_proto::escape_nmdc(&message)
                        );
                        if stream.write_all(&encode_out(&line, &enc, detected_cp1251)).await.is_err() {
                            return SessionExit::Reconnect;
                        }
                    }
                    HubCommand::Search { text, tth, .. } => {
                        let line = if let Some(h) = tth {
                            format!("$Search Hub:{} F?T?0?9?TTH:{h}|", cfg.nick)
                        } else {
                            let q = text.replace(' ', "$");
                            format!("$Search Hub:{} F?F?0?1?{q}|", cfg.nick)
                        };
                        if stream.write_all(&encode_out(&line, &enc, detected_cp1251)).await.is_err() {
                            return SessionExit::Reconnect;
                        }
                    }
                }
            }
            res = stream.read(&mut read_buf) => {
                let n = match res {
                    Ok(0) | Err(_) => return SessionExit::Reconnect,
                    Ok(n) => n,
                };
                pending.extend_from_slice(&read_buf[..n]);
                if pending.len() > cfg.max_line_bytes.max(1024 * 1024) {
                    warn!("NMDC hub exceeded max buffered bytes, disconnecting");
                    return SessionExit::Reconnect;
                }
                while let Some(pos) = pending.iter().position(|&b| b == b'|') {
                    let frame: Vec<u8> = pending.drain(..=pos).collect();
                    let frame = &frame[..frame.len() - 1];
                    if frame.is_empty() {
                        continue;
                    }
                    let (parsed_cmd, detected) = NmdcCommand::parse_bytes_with_detect(frame, &enc);
                    if detected.is_some() && !detected_cp1251 {
                        detected_cp1251 = true;
                        let display = if enc.is_auto() { "AUTO (CP1251)" } else { "CP1251 (fallback)" };
                        let _ = events.send(EngineEvent::HubEncoding {
                            hub_url: cfg.url.clone(),
                            encoding: display.to_string(),
                        });
                    }
                    match parsed_cmd {
                        NmdcCommand::Lock { lock, .. } => {
                            if can_upgrade_tls && is_nmdc_tls_lock(&lock) {
                                return SessionExit::UpgradeToTls;
                            }
                            if is_extended_lock(&lock) {
                                let sup: &[u8] = if cfg.use_tls || is_tls_session {
                                    b"$Supports NoGetINFO UserCommand UserIP2 TTHSearch TLS ZPipe0|"
                                } else {
                                    b"$Supports NoGetINFO UserCommand UserIP2 TTHSearch ZPipe0|"
                                };
                                let _ = stream.write_all(sup).await;
                            }
                            let key = lock_to_key(&lock);
                            let mut key_cmd = b"$Key ".to_vec();
                            key_cmd.extend_from_slice(&key);
                            key_cmd.push(b'|');
                            let _ = stream.write_all(&key_cmd).await;
                            if !sent_nick {
                                let vn = format!("$ValidateNick {}|", cfg.nick);
                                let _ = stream.write_all(&encode_out(&vn, &enc, detected_cp1251)).await;
                                sent_nick = true;
                            }
                        }
                        NmdcCommand::Supports(list) => {
                            if can_upgrade_tls && list.iter().any(|f| f.eq_ignore_ascii_case("TLS")) {
                                return SessionExit::UpgradeToTls;
                            }
                        }
                        NmdcCommand::GetPass => {
                            let line = format!("$MyPass {}|", cfg.password);
                            let _ = stream.write_all(&encode_out(&line, &enc, detected_cp1251)).await;
                        }
                        NmdcCommand::Hello(nick) => {
                            if nick == cfg.nick {
                                let _ = stream.write_all(b"$Version 1,0091|$GetNickList|").await;
                                let mode_ch = if cfg.active_mode { 'A' } else { 'P' };
                                let mut flag: u8 = 0x01;
                                if cfg.away_enabled {
                                    flag |= 0x02;
                                }
                                if is_tls_session || cfg.use_tls {
                                    flag |= 0x10;
                                }
                                let flag_ch = flag as char;
                                let myinfo = format!(
                                    "$MyINFO $ALL {} {}<FrostDC V:0.1.0,M:{mode_ch},H:{}/0/0,S:{}>${}${}{flag_ch}${}${}$|",
                                    cfg.nick,
                                    dc_proto::escape_nmdc(&cfg.description),
                                    cfg.connected_hubs.max(1),
                                    cfg.slots,
                                    " ",
                                    dc_proto::escape_nmdc(&cfg.line_speed),
                                    dc_proto::escape_nmdc(&cfg.email),
                                    cfg.share_bytes
                                );
                                let _ = stream.write_all(&encode_out(&myinfo, &enc, detected_cp1251)).await;
                                let _ = events.send(EngineEvent::HubStatus {
                                    hub_url: cfg.url.clone(),
                                    status: if is_tls_session {
                                        "Подключён (NMDCS / TLS)".into()
                                    } else {
                                        "Подключён (NMDC)".into()
                                    },
                                    connected: true,
                                });
                            }
                        }
                        NmdcCommand::HubName(raw_name) => {
                            if let Some((short, rest)) = raw_name.split_once(" - ") {
                                if !short.trim().is_empty() && rest.chars().count() > 32 {
                                    let _ = events.send(EngineEvent::HubName {
                                        hub_url: cfg.url.clone(),
                                        name: short.trim().to_string(),
                                    });
                                    let _ = events.send(EngineEvent::HubTopic {
                                        hub_url: cfg.url.clone(),
                                        topic: rest.trim().to_string(),
                                    });
                                    continue;
                                }
                            }
                            let _ = events.send(EngineEvent::HubName {
                                hub_url: cfg.url.clone(),
                                name: raw_name.trim().to_string(),
                            });
                        }
                        NmdcCommand::ForceMove(target) => {
                            let _ = events.send(EngineEvent::Chat(ChatMessage {
                                hub_url: cfg.url.clone(),
                                from: String::new(),
                                to: None,
                                text: format!("*** Перенаправление хаба на: {target}"),
                                timestamp: Utc::now().timestamp(),
                                is_pm: false,
                            }));
                        }
                        NmdcCommand::HubTopic(topic) => {
                            let _ = events.send(EngineEvent::HubTopic {
                                hub_url: cfg.url.clone(),
                                topic,
                            });
                        }
                        NmdcCommand::OpList(list) => {
                            ops.clear();
                            for nick in list {
                                ops.insert(nick.clone());
                                if let Some(u) = users.get_mut(&nick) {
                                    u.is_op = true;
                                }
                            }
                            users_dirty = true;
                        }
                        NmdcCommand::BotList(list) => {
                            bots.clear();
                            for nick in list {
                                bots.insert(nick.clone());
                                if let Some(u) = users.get_mut(&nick) {
                                    u.is_bot = true;
                                }
                            }
                            users_dirty = true;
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
                        NmdcCommand::MyInfo(info) => {
                            let cid = Cid::from_nmdc_nick(&info.nick, &cfg.url).to_base32();
                            let prev = users.get(&info.nick);
                            let ip = prev.map(|p| p.ip.clone()).unwrap_or_default();
                            let country = prev.map(|p| p.country.clone()).unwrap_or_default();
                            let country_name = prev.map(|p| p.country_name.clone()).unwrap_or_default();
                            let flag = prev.map(|p| p.flag.clone()).unwrap_or_default();
                            let entry = OnlineUser {
                                is_op: ops.contains(&info.nick),
                                is_bot: bots.contains(&info.nick),
                                nick: info.nick.clone(),
                                cid,
                                sid: None,
                                description: info.description,
                                share_bytes: info.share_size,
                                slots: info.slots.unwrap_or(0),
                                client: info.client_version.unwrap_or_default(),
                                connection: info.connection,
                                email: info.email,
                                is_active: info.active.unwrap_or(false),
                                is_tls: info.is_tls,
                                ip,
                                country,
                                country_name,
                                flag,
                            };
                            users.insert(info.nick, entry);
                            users_dirty = true;
                        }
                        NmdcCommand::UserIp(pairs) => {
                            for (nick, ip) in pairs {
                                if let Some(u) = users.get_mut(&nick) {
                                    u.ip = ip.clone();
                                    if let Some(c) = geoip.lookup_str(&ip) {
                                        let (cc, cname) = normalize_country(&c.iso_code);
                                        u.country = cc;
                                        u.country_name = cname;
                                        u.flag = c.flag;
                                    }
                                }
                            }
                            users_dirty = true;
                        }
                        NmdcCommand::Quit(nick) => {
                            users.remove(&nick);
                            ops.remove(&nick);
                            bots.remove(&nick);
                            users_dirty = true;
                        }
                        NmdcCommand::Search { source, params } => {
                            let matches = match_nmdc_search(storage, indexer, &params);
                            for rec in matches {
                                let name = std::path::Path::new(&rec.path)
                                    .file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_else(|| rec.path.clone());
                                let sr = format!(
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
                                    let _ = target_nick;
                                    let _ = stream
                                        .write_all(&encode_out(&sr, &enc, detected_cp1251))
                                        .await;
                                } else if let Ok(addr) = source.parse::<SocketAddr>() {
                                    if cfg.allow_private_peers || !is_private_or_local_ip(addr.ip())
                                    {
                                        if let Ok(udp) = UdpSocket::bind("0.0.0.0:0").await {
                                            let _ = udp
                                                .send_to(
                                                    &encode_out(&sr, &enc, detected_cp1251),
                                                    addr,
                                                )
                                                .await;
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

    loop {
        tokio::select! {
            Some(cmd) = rx.recv() => {
                match cmd {
                    HubCommand::Disconnect => return true,
                    HubCommand::SetEncoding(_) => {}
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
                    let line = String::from_utf8_lossy(&frame);
                    let Ok(msg) = AdcMessage::parse(&line) else {
                        continue;
                    };
                    match (msg.msg_type, msg.command) {
                        (AdcType::Info, AdcCommand::Sid) => {
                            if let Some(sid) = msg.params.first().cloned() {
                                my_sid = Some(sid.clone());
                                let mut inf = AdcMessage::new(AdcType::Broadcast, AdcCommand::Inf).with_from(&sid);
                                inf.add_named("ID", &my_cid.to_base32());
                                inf.add_named("PD", &cfg.pid.to_base32());
                                inf.add_named("NI", &cfg.nick);
                                inf.add_named("DE", &cfg.description);
                                inf.add_named("VE", "FrostDC/0.1");
                                inf.add_named("SS", &cfg.share_bytes.to_string());
                                inf.add_named("SL", &cfg.slots.to_string());
                                inf.add_named("SU", "ADC0,TCP4,UDP4,ZST1,SUDP,MCN1,CCPM,DMSG,HBRI,DHT0,PFSR");
                                let _ = stream.write_all(inf.to_wire().as_bytes()).await;
                                let _ = events.send(EngineEvent::HubStatus {
                                    hub_url: cfg.url.clone(),
                                    status: "Connected (ADC)".into(),
                                    connected: true,
                                });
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
                                let entry = users.entry(sid.clone()).or_insert_with(|| OnlineUser {
                                    sid: Some(sid.clone()),
                                    ..Default::default()
                                });
                                if let Some(v) = msg.get_named("NI") { entry.nick = v.to_string(); }
                                if let Some(v) = msg.get_named("ID") { entry.cid = v.to_string(); }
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
        if let Ok(mut hits) = storage.lookup_by_tth(tth.trim()) {
            hits.truncate(10);
            return hits;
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
        .all_hashed_files()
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
        let mut hits = storage.lookup_by_tth(tth).unwrap_or_default();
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
        .all_hashed_files()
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

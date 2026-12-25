//! Async Tokio StrongDC++ Kademlia DHT service.
//! Uses refreshed HTTPS bootstrap (`https://dht.hublist.eu/dcDHT.php` with `StrongDC++` User-Agent),
//! SQLite node persistence, and `DHT0` peer harvesting from connected ADC hubs.

use crate::rate_limit::RateLimiter;
use dc_proto::{
    decode_dht_packet, dht_proto::parse_nodes_xml, encode_dht_packet, format_nodes_xml,
    get_udp_key, AdcCommand, AdcMessage, AdcType, Cid, DhtNode, DhtSource, KBucket,
    DEFAULT_K_BUCKET_SIZE,
};
use dc_storage::Storage;
use flate2::read::{GzDecoder, ZlibDecoder};
use parking_lot::Mutex;
use std::io::Read;
use std::net::SocketAddr;
use std::str::FromStr;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::net::UdpSocket;
use tokio::sync::mpsc;
use tracing::{debug, info, warn};

const BOOTSTRAP_USER_AGENT: &str = "StrongDC++ v2.43";

#[derive(Clone, Debug)]
pub enum DhtCommand {
    FindFile {
        tth: String,
        token: String,
    },
    PublishFile {
        tth: String,
        size: u64,
        partial: bool,
    },
    AddPeerNode {
        cid: Cid,
        ip: String,
        port: u16,
    },
    BootstrapNow,
    Shutdown,
}

#[derive(Clone)]
pub struct DhtHandle {
    tx: mpsc::Sender<DhtCommand>,
    bucket: Arc<Mutex<KBucket>>,
}

impl DhtHandle {
    pub fn node_count(&self) -> usize {
        self.bucket.lock().len()
    }

    pub fn nodes_snapshot(&self) -> Vec<DhtNode> {
        self.bucket.lock().all_nodes()
    }

    pub async fn find_file(&self, tth: String, token: String) {
        let _ = self.tx.send(DhtCommand::FindFile { tth, token }).await;
    }

    pub async fn publish_file(&self, tth: String, size: u64, partial: bool) {
        let _ = self
            .tx
            .send(DhtCommand::PublishFile { tth, size, partial })
            .await;
    }

    pub async fn add_peer_node(&self, cid: Cid, ip: String, port: u16) {
        let _ = self
            .tx
            .send(DhtCommand::AddPeerNode { cid, ip, port })
            .await;
    }

    pub async fn bootstrap_now(&self) {
        let _ = self.tx.send(DhtCommand::BootstrapNow).await;
    }

    pub async fn shutdown(&self) {
        let _ = self.tx.send(DhtCommand::Shutdown).await;
    }
}

pub struct DhtEventSink {
    pub on_sources: Box<dyn Fn(String, Vec<DhtSource>) + Send + Sync>,
    pub on_log: Box<dyn Fn(String) + Send + Sync>,
}

/// Spawns the async DHT actor on `0.0.0.0:<port>`.
pub async fn spawn_dht(
    my_cid: Cid,
    dht_key: Cid,
    nick: String,
    port: u16,
    bootstrap_urls: Vec<String>,
    storage: Storage,
    on_source: Arc<dyn Fn(String, Vec<DhtSource>) + Send + Sync>,
) -> Option<DhtHandle> {
    let bind_addr = format!("0.0.0.0:{port}");
    let socket = match UdpSocket::bind(&bind_addr).await {
        Ok(s) => Arc::new(s),
        Err(e) => {
            warn!("DHT bind failed on {bind_addr}: {e}");
            return None;
        }
    };
    let actual_port = socket.local_addr().map(|a| a.port()).unwrap_or(port);
    let bucket = Arc::new(Mutex::new(KBucket::new(my_cid, DEFAULT_K_BUCKET_SIZE)));

    // Load cached nodes from SQLite.
    if let Ok(cached) = storage.load_dht_nodes(256) {
        let mut kb = bucket.lock();
        for n in cached {
            kb.insert(n);
        }
    }

    let (tx, mut rx) = mpsc::channel(128);
    let limiter = RateLimiter::new(Duration::from_secs(10), 40, 1000, 2048);
    let bucket_task = bucket.clone();

    tokio::spawn(async move {
        let mut buf = vec![0u8; 8192];
        let mut bootstrap_tick = tokio::time::interval(Duration::from_secs(300));
        let mut save_tick = tokio::time::interval(Duration::from_secs(120));

        loop {
            tokio::select! {
                _ = bootstrap_tick.tick() => {
                    let need_bootstrap = bucket_task.lock().len() < 16;
                    if need_bootstrap {
                        let nodes = fetch_bootstrap_nodes(&bootstrap_urls, &my_cid, actual_port).await;
                        if !nodes.is_empty() {
                            info!("DHT bootstrap fetched {} nodes", nodes.len());
                            {
                                let mut kb = bucket_task.lock();
                                for n in &nodes {
                                    kb.insert(n.clone());
                                }
                            }
                            for n in nodes.into_iter().take(8) {
                                send_get_nodes(&socket, &my_cid, &dht_key, &n).await;
                            }
                        }
                    }
                }
                _ = save_tick.tick() => {
                    let all = bucket_task.lock().all_nodes();
                    if !all.is_empty() {
                        let _ = storage.save_dht_nodes(&all);
                    }
                }
                Some(cmd) = rx.recv() => {
                    match cmd {
                        DhtCommand::Shutdown => {
                            let all = bucket_task.lock().all_nodes();
                            if !all.is_empty() {
                                let _ = storage.save_dht_nodes(&all);
                            }
                            break;
                        }
                        DhtCommand::BootstrapNow => {
                            let nodes = fetch_bootstrap_nodes(&bootstrap_urls, &my_cid, actual_port).await;
                            {
                                let mut kb = bucket_task.lock();
                                for n in &nodes {
                                    kb.insert(n.clone());
                                }
                            }
                            for n in nodes.into_iter().take(8) {
                                send_get_nodes(&socket, &my_cid, &dht_key, &n).await;
                            }
                        }
                        DhtCommand::AddPeerNode { cid, ip, port } => {
                            let now = now_secs();
                            let node = DhtNode {
                                cid,
                                ip,
                                port,
                                udp_key: None,
                                verified: false,
                                last_seen: now,
                            };
                            bucket_task.lock().insert(node);
                        }
                        DhtCommand::FindFile { tth, token } => {
                            let Ok(target) = dc_proto::Hash192::from_str(&tth) else { continue; };
                            let closest = bucket_task.lock().get_closest(&target, 6);
                            for node in closest {
                                let mut msg = AdcMessage::new(AdcType::Udp, AdcCommand::Sch);
                                msg.add_param(my_cid.to_base32());
                                msg.add_named("TR", &tth);
                                msg.add_named("TO", &token);
                                msg.add_named("TY", "1");
                                send_dht_msg(&socket, &dht_key, &node, &mut msg).await;
                            }
                        }
                        DhtCommand::PublishFile { tth, size, partial } => {
                            let Ok(target) = dc_proto::Hash192::from_str(&tth) else { continue; };
                            let closest = bucket_task.lock().get_closest(&target, 4);
                            for node in closest {
                                let mut msg = AdcMessage::new(AdcType::Udp, AdcCommand::Pub);
                                msg.add_param(my_cid.to_base32());
                                msg.add_named("TR", &tth);
                                msg.add_named("SI", &size.to_string());
                                if partial {
                                    msg.add_named("PF", "1");
                                }
                                send_dht_msg(&socket, &dht_key, &node, &mut msg).await;
                            }
                        }
                    }
                }
                Ok((n, addr)) = socket.recv_from(&mut buf) => {
                    if !limiter.allow(addr.ip()) || n < 2 {
                        continue;
                    }
                    let ip_str = addr.ip().to_string();
                    let uk = get_udp_key(&dht_key, &ip_str);
                    let Ok((line, key_ok)) = decode_dht_packet(&buf[..n], &my_cid, &uk) else {
                        continue;
                    };
                    let Ok(msg) = AdcMessage::parse(&line) else {
                        continue;
                    };
                    let Some(cid_s) = msg.params.first() else { continue; };
                    let Ok(remote_cid) = Cid::from_str(cid_s) else { continue; };
                    if remote_cid == my_cid {
                        continue;
                    }
                    let remote_uk = msg.get_named("UK").and_then(|s| Cid::from_str(s).ok());
                    let node = DhtNode {
                        cid: remote_cid,
                        ip: ip_str.clone(),
                        port: addr.port(),
                        udp_key: remote_uk,
                        verified: key_ok,
                        last_seen: now_secs(),
                    };
                    bucket_task.lock().insert(node.clone());

                    match msg.command {
                        AdcCommand::Inf => {
                            if msg.get_named("TY") == Some("1") {
                                let mut reply = AdcMessage::new(AdcType::Udp, AdcCommand::Inf);
                                reply.add_param(my_cid.to_base32());
                                reply.add_named("TY", "2");
                                reply.add_named("VE", "FrostDC/0.1");
                                reply.add_named("NI", &nick);
                                reply.add_named("SU", "ADC0,TCP4,UDP4");
                                send_dht_msg(&socket, &dht_key, &node, &mut reply).await;
                            }
                        }
                        AdcCommand::Get => {
                            if msg.params.get(1).map(|s| s.as_str()) == Some("nodes") {
                                let closest = bucket_task.lock().get_closest(&remote_cid.0, 10);
                                let xml = format_nodes_xml(&closest);
                                let mut reply = AdcMessage::new(AdcType::Udp, AdcCommand::Snd);
                                reply.add_param(my_cid.to_base32());
                                reply.add_param("nodes");
                                reply.add_param("dht.xml");
                                reply.add_param(xml);
                                send_dht_msg(&socket, &dht_key, &node, &mut reply).await;
                            }
                        }
                        AdcCommand::Snd | AdcCommand::Res => {
                            if let Some(xml) = msg.get_named("NX").or_else(|| msg.params.get(3).map(|s| s.as_str())) {
                                if let Ok((nodes, sources)) = parse_nodes_xml(xml) {
                                    if !nodes.is_empty() {
                                        let mut kb = bucket_task.lock();
                                        for new_node in nodes {
                                            kb.insert(new_node);
                                        }
                                    }
                                    if !sources.is_empty() {
                                        let token = msg.get_named("TO").unwrap_or_default().to_string();
                                        on_source(token, sources);
                                    }
                                }
                            }
                        }
                        _ => debug!("DHT unhandled command {:?} from {addr}", msg.command),
                    }
                }
            }
        }
    });

    Some(DhtHandle { tx, bucket })
}

async fn send_get_nodes(socket: &UdpSocket, my_cid: &Cid, dht_key: &Cid, node: &DhtNode) {
    let mut msg = AdcMessage::new(AdcType::Udp, AdcCommand::Get);
    msg.add_param(my_cid.to_base32());
    msg.add_param("nodes");
    msg.add_param("dht.xml");
    send_dht_msg(socket, dht_key, node, &mut msg).await;
}

async fn send_dht_msg(socket: &UdpSocket, dht_key: &Cid, node: &DhtNode, msg: &mut AdcMessage) {
    let uk = get_udp_key(dht_key, &node.ip);
    msg.add_named("UK", &uk.to_base32());
    let line = msg.to_wire();
    let Ok(packet) = encode_dht_packet(&line, &node.cid, node.udp_key.as_ref()) else {
        return;
    };
    let Ok(addr) = format!("{}:{}", node.ip, node.port).parse::<SocketAddr>() else {
        return;
    };
    let _ = socket.send_to(&packet, addr).await;
}

async fn fetch_bootstrap_nodes(urls: &[String], my_cid: &Cid, udp_port: u16) -> Vec<DhtNode> {
    let client = match reqwest::Client::builder()
        .user_agent(BOOTSTRAP_USER_AGENT)
        .no_gzip()
        .timeout(Duration::from_secs(10))
        .build()
    {
        Ok(c) => c,
        Err(_) => return Vec::new(),
    };

    for base in urls {
        let sep = if base.contains('?') { '&' } else { '?' };
        let url = format!(
            "{base}{sep}cid={}&encryption=1&u4={udp_port}",
            my_cid.to_base32()
        );
        let Ok(resp) = client.get(&url).send().await else {
            continue;
        };
        if !resp.status().is_success() {
            continue;
        }
        let Ok(bytes) = resp.bytes().await else {
            continue;
        };
        let Some(xml) = decode_bootstrap_xml(&bytes) else {
            continue;
        };
        if let Ok((nodes, _)) = parse_nodes_xml(&xml) {
            if !nodes.is_empty() {
                return nodes;
            }
        }
    }
    Vec::new()
}

fn decode_bootstrap_xml(bytes: &[u8]) -> Option<String> {
    if bytes.starts_with(b"<?xml") || bytes.starts_with(b"<Nodes") {
        return Some(String::from_utf8_lossy(bytes).into_owned());
    }
    let mut zlib = ZlibDecoder::new(bytes);
    let mut out = Vec::new();
    if zlib.read_to_end(&mut out).is_ok() && !out.is_empty() {
        return Some(String::from_utf8_lossy(&out).into_owned());
    }
    let mut gzip = GzDecoder::new(bytes);
    out.clear();
    if gzip.read_to_end(&mut out).is_ok() && !out.is_empty() {
        return Some(String::from_utf8_lossy(&out).into_owned());
    }
    None
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::write::{GzEncoder, ZlibEncoder};
    use flate2::Compression;
    use std::io::Write;

    #[test]
    fn decode_bootstrap_xml_handles_plain_zlib_and_gzip() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?><Nodes><Node CID="L5DDYHM5ENIGMEAP5XMWQEQCKJPJMVNERTWRAOY" I4="2.26.68.146" U4="6250"/></Nodes>"#;
        assert_eq!(decode_bootstrap_xml(xml.as_bytes()).as_deref(), Some(xml));

        let mut z = ZlibEncoder::new(Vec::new(), Compression::default());
        z.write_all(xml.as_bytes()).unwrap();
        let z_bytes = z.finish().unwrap();
        assert_eq!(decode_bootstrap_xml(&z_bytes).as_deref(), Some(xml));

        let mut g = GzEncoder::new(Vec::new(), Compression::default());
        g.write_all(xml.as_bytes()).unwrap();
        let g_bytes = g.finish().unwrap();
        assert_eq!(decode_bootstrap_xml(&g_bytes).as_deref(), Some(xml));
    }

    #[tokio::test]
    #[ignore = "queries live StrongDC++ DHT bootstrap server"]
    async fn dht_bootstrap_live() {
        let cid = dc_proto::Pid::generate().to_cid();
        let nodes = fetch_bootstrap_nodes(
            &[dc_storage::DEFAULT_DHT_BOOTSTRAP_URLS[0].to_string()],
            &cid,
            26250,
        )
        .await;
        println!("DHT bootstrap nodes: {}", nodes.len());
        assert!(!nodes.is_empty());
    }
}

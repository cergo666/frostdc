use crate::{EngineEvent, SearchResultItem};
use dc_proto::{HubUrl, NmdcCommand, NmdcEncoding};
use parking_lot::RwLock;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::{net::UdpSocket, sync::broadcast, task::AbortHandle};

struct Route {
    hub: String,
    endpoint: SocketAddr,
    hostname: String,
    encoding: NmdcEncoding,
    until: Instant,
}

#[derive(Default)]
struct PortTests {
    received: Vec<(std::net::IpAddr, String, Instant)>,
    pending: Vec<(std::net::IpAddr, String, String, Instant)>,
}

#[derive(Clone)]
pub(crate) struct NmdcUdpSearch {
    local_port: u16,
    advertised: Arc<RwLock<[Option<SocketAddr>; 2]>>,
    routes: Arc<RwLock<Vec<Route>>>,
    task: AbortHandle,
    port_tests: Arc<RwLock<PortTests>>,
    events: broadcast::Sender<EngineEvent>,
}

impl NmdcUdpSearch {
    pub(crate) async fn bind(
        bind_address: &str,
        port: u16,
        allow_private: bool,
        events: broadcast::Sender<EngineEvent>,
    ) -> std::io::Result<Self> {
        let socket = match bind_address.parse::<std::net::Ipv6Addr>() {
            Ok(ip) => {
                let sock = socket2::Socket::new(
                    socket2::Domain::IPV6,
                    socket2::Type::DGRAM,
                    Some(socket2::Protocol::UDP),
                )?;
                sock.set_only_v6(!ip.is_unspecified())?;
                sock.set_nonblocking(true)?;
                sock.bind(&SocketAddr::from((ip, port)).into())?;
                UdpSocket::from_std(sock.into())?
            }
            Err(_) => UdpSocket::bind((bind_address, port)).await?,
        };
        let local_port = socket.local_addr()?.port();
        let routes = Arc::new(RwLock::new(Vec::<Route>::new()));
        let current = routes.clone();
        let port_tests = Arc::new(RwLock::new(PortTests::default()));
        let observations = port_tests.clone();
        let receiver_events = events.clone();
        let task = tokio::spawn(async move {
            let limits =
                crate::rate_limit::RateLimiter::new(Duration::from_secs(2), 200, 2000, 2048);
            let mut buffer = vec![0; 8193];
            loop {
                let Ok((length, sender)) = socket.recv_from(&mut buffer).await else {
                    break;
                };
                if length > 8192
                    || (!allow_private
                        && crate::rate_limit::is_private_or_local_ip(sender.ip().to_canonical()))
                {
                    continue;
                }
                if !limits.allow(sender.ip()) {
                    continue;
                }
                let frame = &buffer[..length];
                let Some(frame) = frame.strip_suffix(b"|") else {
                    continue;
                };
                if let Some(token) = frame
                    .strip_prefix(b"$PortTest ")
                    .and_then(|token| std::str::from_utf8(token).ok())
                    .filter(|token| valid_probe_token(token))
                {
                    let ip = sender.ip().to_canonical();
                    let now = Instant::now();
                    let mut state = observations.write();
                    state.pending.retain(|(_, _, _, deadline)| *deadline > now);
                    if let Some(index) = state
                        .pending
                        .iter()
                        .position(|(addr, expected, _, _)| *addr == ip && expected == token)
                    {
                        let (_, _, hub, _) = state.pending.swap_remove(index);
                        let _ = receiver_events.send(EngineEvent::HubDiagnostic {
                            hub_url: hub,
                            message: "PortTest · пакет UDP получен".into(),
                        });
                    } else {
                        state.received.retain(|(_, _, deadline)| *deadline > now);
                        if state.received.len() >= 128 {
                            state.received.remove(0);
                        }
                        state
                            .received
                            .push((ip, token.to_owned(), now + Duration::from_secs(8)));
                    }
                    continue;
                }
                let Some(address) = response_hub(frame) else {
                    continue;
                };
                let selected = current
                    .read()
                    .iter()
                    .find(|route| {
                        let host_matches = address.host.eq_ignore_ascii_case(&route.hostname)
                            || address
                                .host
                                .trim_matches(['[', ']'])
                                .parse::<std::net::IpAddr>()
                                .is_ok_and(|ip| {
                                    ip.to_canonical() == route.endpoint.ip().to_canonical()
                                });
                        route.until > Instant::now()
                            && address.port == route.endpoint.port()
                            && host_matches
                    })
                    .map(|route| (route.hub.clone(), route.encoding.clone()));
                let Some((hub, encoding)) = selected else {
                    continue;
                };
                let encoding = if std::str::from_utf8(frame).is_ok() {
                    NmdcEncoding::utf8()
                } else {
                    encoding
                };
                if let Some(result) = parse_result(NmdcCommand::parse_bytes(frame, &encoding), &hub)
                {
                    let _ = receiver_events.send(EngineEvent::SearchResult(result));
                }
            }
        })
        .abort_handle();
        Ok(Self {
            local_port,
            advertised: Default::default(),
            routes,
            task,
            port_tests,
            events,
        })
    }

    pub(crate) fn port(&self) -> u16 {
        self.local_port
    }

    pub(crate) fn advertise(&self, address: SocketAddr) {
        self.advertised.write()[usize::from(address.is_ipv6())] = Some(address);
    }

    pub(crate) fn endpoint(&self, ipv6: bool) -> Option<SocketAddr> {
        self.advertised.read()[usize::from(ipv6)]
    }

    pub(crate) fn expect(
        &self,
        hub: &str,
        endpoint: SocketAddr,
        hostname: &str,
        encoding: &NmdcEncoding,
    ) {
        let mut routes = self.routes.write();
        routes.retain(|route| route.until > Instant::now() && route.hub != hub);
        if routes.len() >= 128 {
            routes.remove(0);
        }
        routes.push(Route {
            hub: hub.to_owned(),
            endpoint,
            hostname: hostname.to_owned(),
            encoding: encoding.clone(),
            until: Instant::now() + Duration::from_secs(30),
        });
    }

    pub(crate) fn expect_port_probe(&self, sender: std::net::IpAddr, hub_url: &str, token: &str) {
        if !valid_probe_token(token) {
            return;
        }
        let sender = sender.to_canonical();
        let now = Instant::now();
        let mut state = self.port_tests.write();
        state.received.retain(|(_, _, deadline)| *deadline > now);
        if state
            .received
            .iter()
            .any(|(addr, observed, _)| *addr == sender && observed == token)
        {
            let _ = self.events.send(EngineEvent::HubDiagnostic {
                hub_url: hub_url.to_owned(),
                message: "PortTest · пакет UDP получен".into(),
            });
        } else {
            state.pending.retain(|(_, _, _, deadline)| *deadline > now);
            if state.pending.len() >= 128 {
                state.pending.remove(0);
            }
            state.pending.push((
                sender,
                token.to_owned(),
                hub_url.to_owned(),
                now + Duration::from_secs(8),
            ));
        }
    }

    pub(crate) fn stop(&self) {
        self.task.abort();
    }
}

fn valid_probe_token(token: &str) -> bool {
    token.len() == 32 && token.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn response_hub(frame: &[u8]) -> Option<HubUrl> {
    if !frame.starts_with(b"$SR ") {
        return None;
    }
    let end = frame.iter().rposition(|&b| b == b')')?;
    let start = frame[..end].iter().rposition(|&b| b == b'(')?;
    HubUrl::parse(std::str::from_utf8(&frame[start + 1..end]).ok()?).ok()
}

pub(crate) fn parse_result(command: NmdcCommand, hub: &str) -> Option<SearchResultItem> {
    let NmdcCommand::SearchResult {
        nick,
        path,
        size,
        is_dir,
        free_slots,
        total_slots,
        tth,
        ..
    } = command
    else {
        return None;
    };
    let file_name = path.rsplit(['\\', '/']).next().unwrap_or(&path).to_owned();
    Some(SearchResultItem {
        nick,
        cid: String::new(),
        hub_url: hub.to_owned(),
        file_path: path,
        file_name,
        size,
        is_dir,
        tth,
        free_slots,
        total_slots,
        source_kind: "Hub".into(),
    })
}

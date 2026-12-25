//! Network connectivity helpers: UPnP IGD port mapping (`igd-next`),
//! HTTPS external IPv4/IPv6 discovery, and async RFC 1928 SOCKS5 connector.

use crate::CoreError;
use igd_next::{PortMappingProtocol, SearchOptions};
use std::net::{IpAddr, SocketAddr, SocketAddrV4};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

#[derive(Clone, Debug, Default)]
pub struct UpnpResult {
    pub external_ip: Option<IpAddr>,
    pub mapped_ports: Vec<(String, u16)>,
    pub errors: Vec<String>,
}

/// Attempts UPnP IGD mapping for TCP, TLS, UDP search, and DHT UDP ports.
pub async fn map_upnp_ports(
    tcp_port: u16,
    tls_port: u16,
    udp_port: u16,
    dht_port: u16,
) -> UpnpResult {
    let mut res = UpnpResult::default();
    let local_ip = match detect_local_ipv4() {
        Some(ip) => ip,
        None => {
            res.errors.push("could not determine local IPv4".into());
            return res;
        }
    };
    let gw = match igd_next::aio::tokio::search_gateway(SearchOptions {
        timeout: Some(Duration::from_secs(3)),
        bind_addr: SocketAddr::V4(SocketAddrV4::new(local_ip, 0)),
        ..Default::default()
    })
    .await
    {
        Ok(g) => g,
        Err(e) => {
            res.errors.push(format!("UPnP gateway not found: {e}"));
            return res;
        }
    };

    if let Ok(ip) = gw.get_external_ip().await {
        res.external_ip = Some(ip);
    }

    let mappings = [
        ("TCP", PortMappingProtocol::TCP, tcp_port),
        ("TLS", PortMappingProtocol::TCP, tls_port),
        ("UDP", PortMappingProtocol::UDP, udp_port),
        ("DHT", PortMappingProtocol::UDP, dht_port),
    ];

    for (label, proto, port) in mappings {
        if port == 0 {
            continue;
        }
        let desc = format!("FrostDC {label}");
        let local_addr = SocketAddr::V4(SocketAddrV4::new(local_ip, port));
        match gw.add_port(proto, port, local_addr, 3600, &desc).await {
            Ok(()) => res.mapped_ports.push((label.to_string(), port)),
            Err(first_err) => match gw.add_port(proto, port, local_addr, 0, &desc).await {
                Ok(()) => res.mapped_ports.push((label.to_string(), port)),
                Err(e) => res
                    .errors
                    .push(format!("{label}:{port}: {first_err} / {e}")),
            },
        }
    }
    res
}

/// Removes previously mapped UPnP IGD ports on shutdown.
pub async fn unmap_upnp_ports(tcp_port: u16, tls_port: u16, udp_port: u16, dht_port: u16) {
    let bind_addr = detect_local_ipv4()
        .map(|ip| SocketAddr::V4(SocketAddrV4::new(ip, 0)))
        .unwrap_or_else(|| SocketAddr::V4(SocketAddrV4::new(std::net::Ipv4Addr::UNSPECIFIED, 0)));
    let Ok(gw) = igd_next::aio::tokio::search_gateway(SearchOptions {
        timeout: Some(Duration::from_secs(2)),
        bind_addr,
        ..Default::default()
    })
    .await
    else {
        return;
    };
    for (proto, port) in [
        (PortMappingProtocol::TCP, tcp_port),
        (PortMappingProtocol::TCP, tls_port),
        (PortMappingProtocol::UDP, udp_port),
        (PortMappingProtocol::UDP, dht_port),
    ] {
        if port != 0 {
            let _ = gw.remove_port(proto, port).await;
        }
    }
}

fn detect_local_ipv4() -> Option<std::net::Ipv4Addr> {
    let sock = std::net::UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("8.8.8.8:80").ok()?;
    match sock.local_addr().ok()?.ip() {
        IpAddr::V4(v4) => Some(v4),
        IpAddr::V6(_) => None,
    }
}

/// Discovers external IP via clean plain-text HTTPS endpoints.
pub async fn discover_external_ip(urls: &[String]) -> Option<IpAddr> {
    let client = reqwest::Client::builder()
        .user_agent("FrostDC/0.1.0")
        .timeout(Duration::from_secs(5))
        .build()
        .ok()?;
    for url in urls {
        if let Ok(resp) = client.get(url).send().await {
            if resp.status().is_success() {
                if let Ok(text) = resp.text().await {
                    if let Ok(ip) = text.trim().parse::<IpAddr>() {
                        return Some(ip);
                    }
                }
            }
        }
    }
    None
}

/// Connects to `target_host:target_port` via a SOCKS5 proxy (RFC 1928 + RFC 1929 auth).
pub async fn connect_socks5(
    proxy_host: &str,
    proxy_port: u16,
    username: Option<&str>,
    password: Option<&str>,
    target_host: &str,
    target_port: u16,
) -> Result<TcpStream, CoreError> {
    let mut stream = TcpStream::connect((proxy_host, proxy_port)).await?;

    let use_auth = username.is_some_and(|u| !u.is_empty());
    if use_auth {
        stream.write_all(&[0x05, 0x02, 0x00, 0x02]).await?;
    } else {
        stream.write_all(&[0x05, 0x01, 0x00]).await?;
    }
    let mut choice = [0u8; 2];
    stream.read_exact(&mut choice).await?;
    if choice[0] != 0x05 {
        return Err(CoreError::Connectivity("invalid SOCKS5 greeting".into()));
    }
    if choice[1] == 0x02 {
        let u = username.unwrap_or_default().as_bytes();
        let p = password.unwrap_or_default().as_bytes();
        let mut auth = Vec::with_capacity(3 + u.len() + p.len());
        auth.push(0x01);
        auth.push(u.len() as u8);
        auth.extend_from_slice(u);
        auth.push(p.len() as u8);
        auth.extend_from_slice(p);
        stream.write_all(&auth).await?;
        let mut resp = [0u8; 2];
        stream.read_exact(&mut resp).await?;
        if resp[1] != 0x00 {
            return Err(CoreError::Connectivity("SOCKS5 auth rejected".into()));
        }
    } else if choice[1] != 0x00 {
        return Err(CoreError::Connectivity("SOCKS5 method unsupported".into()));
    }

    let host_bytes = target_host.as_bytes();
    if host_bytes.len() > 255 {
        return Err(CoreError::Connectivity("target hostname too long".into()));
    }
    let mut req = Vec::with_capacity(7 + host_bytes.len());
    req.extend_from_slice(&[0x05, 0x01, 0x00, 0x03, host_bytes.len() as u8]);
    req.extend_from_slice(host_bytes);
    req.extend_from_slice(&target_port.to_be_bytes());
    stream.write_all(&req).await?;

    let mut hdr = [0u8; 4];
    stream.read_exact(&mut hdr).await?;
    if hdr[0] != 0x05 || hdr[1] != 0x00 {
        return Err(CoreError::Connectivity(format!(
            "SOCKS5 connect failed (code {})",
            hdr[1]
        )));
    }
    match hdr[3] {
        0x01 => {
            let mut rest = [0u8; 6];
            stream.read_exact(&mut rest).await?;
        }
        0x04 => {
            let mut rest = [0u8; 18];
            stream.read_exact(&mut rest).await?;
        }
        0x03 => {
            let mut len = [0u8; 1];
            stream.read_exact(&mut len).await?;
            let mut rest = vec![0u8; len[0] as usize + 2];
            stream.read_exact(&mut rest).await?;
        }
        _ => {}
    }

    Ok(stream)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "queries the local LAN UPnP IGD router"]
    async fn upnp_router_mapping_roundtrip() {
        let res = map_upnp_ports(43211, 43212, 43213, 0).await;
        println!(
            "UPnP result: external_ip={:?}, mapped={:?}, errors={:?}",
            res.external_ip, res.mapped_ports, res.errors
        );
        unmap_upnp_ports(43211, 43212, 43213, 0).await;
        assert!(
            !res.mapped_ports.is_empty(),
            "UPnP mapping failed: {:?}",
            res.errors
        );
    }
}

use std::io;
use std::net::SocketAddr;
use std::time::Duration;
use tokio::net::{TcpSocket, TcpStream};
use tokio::time::{timeout, Instant};

#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Frame<'a> {
    Proof {
        target: &'a str,
        address: SocketAddr,
        token: &'a str,
    },
    Connect {
        target: &'a str,
        address: SocketAddr,
        sender: Option<&'a str>,
        secure: bool,
        response: bool,
    },
}

pub(crate) fn parse(line: &str) -> Option<Frame<'_>> {
    let mut fields = line.strip_prefix("$ConnectToMe ")?.split_ascii_whitespace();
    let target = fields.next()?;
    let address = fields.next()?;
    let extra = fields.next();
    if fields.next().is_some() {
        return None;
    }
    if let (Ok(address), Some(token)) = (
        address.parse::<SocketAddr>(),
        extra.filter(|value| value.len() == 32 && value.bytes().all(|b| b.is_ascii_hexdigit())),
    ) {
        return address.is_ipv6().then_some(Frame::Proof {
            target,
            address,
            token,
        });
    }
    let (address, secure) = address
        .strip_suffix('S')
        .map_or((address, false), |address| (address, true));
    let (address, response) = if let Some(address) = address.strip_suffix('N') {
        extra?;
        (address, false)
    } else {
        (address.strip_suffix('R')?, true)
    };
    Some(Frame::Connect {
        target,
        address: address.parse().ok()?,
        sender: extra,
        secure,
        response,
    })
}

pub(crate) fn socket(ipv6: bool) -> io::Result<TcpSocket> {
    let socket = if ipv6 {
        let socket = socket2::Socket::new(
            socket2::Domain::IPV6,
            socket2::Type::STREAM,
            Some(socket2::Protocol::TCP),
        )?;
        socket.set_only_v6(true)?;
        socket.set_nonblocking(true)?;
        TcpSocket::from_std_stream(socket.into())
    } else {
        TcpSocket::new_v4()?
    };
    socket.set_reuseaddr(true)?;
    #[cfg(unix)]
    socket.set_reuseport(true)?;
    Ok(socket)
}

pub(crate) async fn dial(local: SocketAddr, remote: SocketAddr) -> io::Result<TcpStream> {
    let deadline = Instant::now() + Duration::from_secs(8);
    loop {
        let client = socket(local.is_ipv6())?;
        client.bind(local)?;
        match timeout(Duration::from_secs(2), client.connect(remote)).await {
            Ok(Ok(stream)) => return Ok(stream),
            Ok(Err(error)) if Instant::now() >= deadline => return Err(error),
            Err(_) if Instant::now() >= deadline => {
                return Err(io::Error::other("NMDC NAT timed out"))
            }
            _ => tokio::time::sleep(Duration::from_millis(180)).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn distinguishes_ipv6_proof_and_nat_roles() {
        assert!(matches!(
            parse("$ConnectToMe You [::1]:411 0123456789abcdef0123456789abcdef"),
            Some(Frame::Proof { .. })
        ));
        assert!(matches!(
            parse("$ConnectToMe You [::1]:411NS Peer"),
            Some(Frame::Connect {
                secure: true,
                response: false,
                sender: Some("Peer"),
                ..
            })
        ));
        assert!(matches!(
            parse("$ConnectToMe You 127.0.0.1:412R"),
            Some(Frame::Connect {
                secure: false,
                response: true,
                sender: None,
                ..
            })
        ));
        assert!(parse("$ConnectToMe You 127.0.0.1:412N").is_none());
        assert!(parse("$ConnectToMe You example.org:412N Peer").is_none());
    }
}

use dc_core::DcEngine;
use dc_proto::{merkle::compute_subtree_root, AdcMessage, Pid};
use dc_storage::{AppConfig, AppPaths, DirectoryNode, FileListFormat};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};

async fn engine_with_mode(active: bool) -> (tempfile::TempDir, DcEngine) {
    let dir = tempfile::tempdir().unwrap();
    let paths = AppPaths::discover(Some(dir.path()));
    paths.ensure_dirs().unwrap();
    let cfg = AppConfig {
        nick: "Tester".into(),
        incoming_mode: if active {
            dc_storage::IncomingMode::Direct
        } else {
            dc_storage::IncomingMode::Passive
        },
        external_ip: if active {
            "127.0.0.1".into()
        } else {
            String::new()
        },
        allow_private_peers: true,
        enable_dht: false,
        auto_update_geoip: false,
        tcp_port: 0,
        tls_port: 0,
        udp_port: 0,
        ..Default::default()
    };
    cfg.save(&paths.config_file).unwrap();
    (dir, DcEngine::start(paths).await.unwrap())
}

async fn engine() -> (tempfile::TempDir, DcEngine) {
    engine_with_mode(false).await
}

async fn read_until(stream: &mut BufReader<TcpStream>, delim: u8, prefix: &[u8]) -> Vec<u8> {
    loop {
        let mut frame = Vec::new();
        assert_ne!(stream.read_until(delim, &mut frame).await.unwrap(), 0);
        if frame.starts_with(prefix) {
            return frame;
        }
    }
}

fn list_payload(cid: &str) -> Vec<u8> {
    let mut list = DirectoryNode::new("/");
    list.dirs.push(DirectoryNode::new("Public sample"));
    list.encode(cid, FileListFormat::Bz2).unwrap()
}

#[tokio::test]
async fn nmdc_browser_fetches_filelist_and_advertised_avatar() {
    tokio::time::timeout(Duration::from_secs(8), async {
        let (_dir, engine) = engine().await;
        let handle = engine.handle();
        let hub = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let peer = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("dchub://{}", hub.local_addr().unwrap());
        let addr = peer.local_addr().unwrap();
        let avatar = b"fixture avatar bytes";
        let hash = compute_subtree_root(avatar).to_base32();
        let announced = hash.clone();
        let cid = Pid::generate().to_cid().to_base32();
        let list = list_payload(&cid);
        let reported_address = url.clone();
        let hub_task = tokio::spawn(async move {
            let mut socket = BufReader::new(hub.accept().await.unwrap().0);
            socket.get_mut().write_all(b"$Lock EXTENDEDPROTOCOLABCABCABCABCABCABC Pk=Test|").await.unwrap();
            read_until(&mut socket, b'|', b"$ValidateNick Tester").await;
            socket.get_mut().write_all(b"$Supports Avatar|$Hello Tester|").await.unwrap();
            let info = read_until(&mut socket, b'|', b"$MyINFO ").await;
            assert!(String::from_utf8_lossy(&info).contains(">$ $"));
            socket.get_mut().write_all(b"$GetHubURL|").await.unwrap();
            let response = read_until(&mut socket, b'|', b"$MyHubURL ").await;
            assert_eq!(response, format!("$MyHubURL {reported_address}|").as_bytes());
            socket.get_mut().write_all(format!("$Avatar Peer {announced}$$|$MyINFO $ALL Peer <Test V:1.0,M:A,H:1/0/0,S:1>$ $100\x01$$123$|").as_bytes()).await.unwrap();
            socket.get_mut().write_all(
                b"$UserCommand 1 2 Info$<Tester> +info %[nick] %[line:Reason]&#124;|"
            ).await.unwrap();
            for _ in 0..2 {
                read_until(&mut socket, b'|', b"$RevConnectToMe Tester Peer|").await;
                socket.get_mut().write_all(format!("$ConnectToMe Tester {addr}|").as_bytes()).await.unwrap();
            }
            let command = read_until(&mut socket, b'|', b"<Tester> +info ").await;
            assert_eq!(command, b"<Tester> +info Peer Why &#124; now?|");
        });
        let peer_task = tokio::spawn(async move {
            for (ident, payload) in [("files.xml.bz2".to_string(), list), (format!("TTH/{hash}"), avatar.to_vec())] {
                let mut socket = BufReader::new(peer.accept().await.unwrap().0);
                socket.get_mut().write_all(b"$MyNick Peer|$Lock EXTENDEDPROTOCOLABCABCABCABCABCABC Pk=Test|").await.unwrap();
                read_until(&mut socket, b'|', b"$Key ").await;
                socket.get_mut().write_all(b"$Direction Upload 42|$Key test|").await.unwrap();
                let request = read_until(&mut socket, b'|', b"$ADCGET ").await;
                assert_eq!(request, format!("$ADCGET file {ident} 0 -1|").as_bytes());
                socket.get_mut().write_all(format!("$ADCSND file {ident} 0 {}|", payload.len()).as_bytes()).await.unwrap();
                socket.get_mut().write_all(&payload).await.unwrap();
            }
        });
        handle.connect_hub(&url, Vec::new()).await.unwrap();
        let hash = loop {
            let snapshot = handle.snapshot();
            if let Some(user) = snapshot.hubs.iter().flat_map(|h| &h.users)
                .find(|u| u.nick == "Peer" && !u.avatar_tth.is_empty()) {
                break user.avatar_tth.clone();
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        };
        let label = handle.fetch_peer_filelist(&url, "Peer").await.unwrap();
        assert_eq!(handle.loaded_filelists()[0].1.dirs[0].name, "Public sample");
        assert_eq!(handle.browse_peer_filelist(&url, "Peer").await.unwrap(), label);
        assert_eq!(handle.fetch_avatar(&url, "Peer", &hash).await.unwrap(), avatar);
        peer_task.await.unwrap();
        assert_eq!(handle.snapshot().hubs[0].commands[0].prompts, ["Reason"]);
        handle.run_user_command(&url, "Peer".into(), "Info".into(), vec!["Why | now?".into()]).await.unwrap();
        hub_task.await.unwrap();
        handle.shutdown().await;
    }).await.unwrap();
}

#[tokio::test]
async fn adc_browser_uses_hub_token_and_matches_cid() {
    tokio::time::timeout(Duration::from_secs(8), async {
        let (_dir, engine) = engine().await;
        let handle = engine.handle();
        let hub = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let peer = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = peer.local_addr().unwrap();
        let url = format!("adc://{}", hub.local_addr().unwrap());
        let cid = Pid::generate().to_cid().to_base32();
        let peer_cid = cid.clone();
        let hub_task = tokio::spawn(async move {
            let mut socket = BufReader::new(hub.accept().await.unwrap().0);
            read_until(&mut socket, b'\n', b"HSUP").await;
            socket
                .get_mut()
                .write_all(b"ISUP ADBASE ADTIGR\nISID AAAA\n")
                .await
                .unwrap();
            read_until(&mut socket, b'\n', b"BINF AAAA").await;
            socket
                .get_mut()
                .write_all(format!("BINF AAAB ID{cid} NIPeer I4127.0.0.1 SUTCP4 SL2\n").as_bytes())
                .await
                .unwrap();
            let rcm = read_until(&mut socket, b'\n', b"DRCM AAAA AAAB ADC/1.0 ").await;
            let rcm = AdcMessage::parse(std::str::from_utf8(&rcm).unwrap()).unwrap();
            let token = &rcm.params[1];
            socket
                .get_mut()
                .write_all(format!("DCTM AAAB AAAA ADC/1.0 {} {token}\n", addr.port()).as_bytes())
                .await
                .unwrap();
            let mut peer = BufReader::new(peer.accept().await.unwrap().0);
            read_until(&mut peer, b'\n', b"CSUP").await;
            peer.get_mut()
                .write_all(b"CSUP ADBASE ADTIGR\n")
                .await
                .unwrap();
            let inf = read_until(&mut peer, b'\n', b"CINF ").await;
            assert_eq!(
                AdcMessage::parse(std::str::from_utf8(&inf).unwrap())
                    .unwrap()
                    .get_named("TO"),
                Some(token.as_str())
            );
            peer.get_mut()
                .write_all(format!("CINF ID{peer_cid}\n").as_bytes())
                .await
                .unwrap();
            read_until(&mut peer, b'\n', b"CGET file files.xml.bz2 0 -1").await;
            let list = list_payload(&peer_cid);
            peer.get_mut()
                .write_all(format!("CSND file files.xml.bz2 0 {}\n", list.len()).as_bytes())
                .await
                .unwrap();
            peer.get_mut().write_all(&list).await.unwrap();
        });
        handle.connect_hub(&url, Vec::new()).await.unwrap();
        while !handle
            .snapshot()
            .hubs
            .iter()
            .any(|h| h.users.iter().any(|u| u.nick == "Peer"))
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        handle.fetch_peer_filelist(&url, "Peer").await.unwrap();
        assert_eq!(handle.loaded_filelists()[0].1.dirs[0].name, "Public sample");
        hub_task.await.unwrap();
        handle.shutdown().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nmdc_active_client_accepts_filelist_from_passive_peer() {
    tokio::time::timeout(Duration::from_secs(8), async {
        let (_dir, engine) = engine_with_mode(true).await;
        let handle = engine.handle();
        let hub = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("dchub://{}", hub.local_addr().unwrap());
        let hub_task = tokio::spawn(async move {
            let mut socket = BufReader::new(hub.accept().await.unwrap().0);
            socket.get_mut().write_all(b"$Lock EXTENDEDPROTOCOLABCABCABCABCABCABC Pk=Test|").await.unwrap();
            read_until(&mut socket, b'|', b"$ValidateNick Tester").await;
            socket.get_mut().write_all(b"$Hello Tester|").await.unwrap();
            let info = read_until(&mut socket, b'|', b"$MyINFO ").await;
            assert!(String::from_utf8_lossy(&info).contains(",M:A,"));
            socket.get_mut().write_all(b"$MyINFO $ALL Peer <Test V:1.0,M:P,H:1/0/0,S:1>$ $100\x01$$123$|").await.unwrap();
            let ctm = read_until(&mut socket, b'|', b"$ConnectToMe Peer ").await;
            let addr = std::str::from_utf8(&ctm[b"$ConnectToMe Peer ".len()..ctm.len()-1]).unwrap();
            let mut peer = BufReader::new(TcpStream::connect(addr).await.unwrap());
            read_until(&mut peer, b'|', b"$Lock ").await;
            peer.get_mut().write_all(b"$MyNick Peer|$Lock EXTENDEDPROTOCOLABCABCABCABCABCABC Pk=Test|$Direction Upload 42|$Key Test|").await.unwrap();
            read_until(&mut peer, b'|', b"$ADCGET file files.xml.bz2").await;
            let list = list_payload(&Pid::generate().to_cid().to_base32());
            peer.get_mut().write_all(format!("$ADCSND file files.xml.bz2 0 {}|", list.len()).as_bytes()).await.unwrap();
            peer.get_mut().write_all(&list).await.unwrap();
        });
        handle.connect_hub(&url, Vec::new()).await.unwrap();
        while !handle.snapshot().hubs.iter().any(|h| h.users.iter().any(|u| u.nick == "Peer")) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        handle.fetch_peer_filelist(&url, "Peer").await.unwrap();
        assert_eq!(handle.loaded_filelists()[0].1.dirs[0].name, "Public sample");
        hub_task.await.unwrap();
        handle.shutdown().await;
    }).await.unwrap();
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum QueueRoute {
    Direct,
    Nat,
    NatIp6,
}

async fn check_nmdc_queue(route: QueueRoute, corrupt: bool) {
    tokio::time::timeout(Duration::from_secs(20), async {
        let (dir, engine) = engine().await;
        let handle = engine.handle();
        let hub = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let hub_addr = hub.local_addr().unwrap();
        let url = format!("dchub://{hub_addr}");
        let peer = TcpListener::bind(if route == QueueRoute::NatIp6 { "[::1]:0" } else { "127.0.0.1:0" }).await.unwrap();
        let peer_addr = peer.local_addr().unwrap();
        let proof = if route == QueueRoute::NatIp6 { Some(TcpListener::bind("[::1]:0").await.unwrap()) } else { None };
        let proof_addr = proof.as_ref().map(|listener| listener.local_addr().unwrap());
        let payload = vec![b'Q'; 300_000];
        let hash = compute_subtree_root(&payload).to_base32();
        let send_hash = hash.clone();
        let local_tcp = std::sync::Arc::new(std::sync::atomic::AtomicU16::new(0));
        let client_port = local_tcp.clone();
        let hub_task = tokio::spawn(async move {
            let mut socket = BufReader::new(hub.accept().await.unwrap().0);
            client_port.store(socket.get_ref().peer_addr().unwrap().port(), std::sync::atomic::Ordering::Release);
            socket.get_mut().write_all(b"$Lock EXTENDEDPROTOCOLABCABCABCABCABCABC Pk=Test|").await.unwrap();
            read_until(&mut socket, b'|', b"$ValidateNick Tester").await;
            socket.get_mut().write_all(b"$Supports TLS NATIP6|$Hello Tester|").await.unwrap();
            read_until(&mut socket, b'|', b"$MyINFO ").await;
            if let Some(address) = proof_addr {
                socket.get_mut().write_all(format!("$ConnectToMe Tester {address} 0123456789abcdef0123456789abcdef|").as_bytes()).await.unwrap();
            }
            let (mode, flags) = if route == QueueRoute::Direct { ("A", '\x01') } else { ("P", '\x31') };
            socket.get_mut().write_all(format!("$MyINFO $ALL Peer <Test V:1.0,M:{mode},H:1/0/0,S:1>$ $100{flags}$$123$|").as_bytes()).await.unwrap();
            let search = read_until(&mut socket, b'|', b"$Search Hub:Tester ").await;
            assert!(String::from_utf8_lossy(&search).contains(&send_hash));
            socket.get_mut().write_all(format!("$SR Peer sample.txt\x05300000 1/1\x05TTH:{send_hash} ({hub_addr})\x05Tester|").as_bytes()).await.unwrap();
            read_until(&mut socket, b'|', b"$RevConnectToMe Tester Peer|").await;
            let suffix = match route { QueueRoute::Direct => "", QueueRoute::Nat => "N Peer", QueueRoute::NatIp6 => "NS Peer" };
            socket.get_mut().write_all(format!("$ConnectToMe Tester {peer_addr}{suffix}|").as_bytes()).await.unwrap();
            if route != QueueRoute::Direct {
                let response = read_until(&mut socket, b'|', b"$ConnectToMe Peer ").await;
                assert!(String::from_utf8_lossy(&response).ends_with(if route == QueueRoute::NatIp6 { "RS|" } else { "R|" }));
            }
            std::future::pending::<()>().await;
        });
        let proof_task = tokio::spawn(async move {
            if let Some(listener) = proof {
                let (stream, _) = listener.accept().await.unwrap();
                assert_eq!(
                    read_until(&mut BufReader::new(stream), b'|', b"$MyNick ").await,
                    b"$MyNick 0123456789abcdef0123456789abcdef|"
                );
            }
        });
        let offer_hash = hash.clone();
        let tls = if route == QueueRoute::NatIp6 {
            Some(dc_core::tls::TlsMaterial::load_or_generate(&dir.path().join("peer-tls")).unwrap())
        } else { None };
        let peer_task = tokio::spawn(async move {
            async fn transfer<S: tokio::io::AsyncRead + tokio::io::AsyncWrite + Unpin>(
                stream: S, hash: String, mut bytes: Vec<u8>, corrupt: bool,
            ) {
                let mut stream = BufReader::new(stream);
                stream.get_mut().write_all(b"$MyNick Peer|$Lock EXTENDEDPROTOCOLABCABCABCABCABCABC Pk=Test|$Direction Upload 42|$Key test|").await.unwrap();
                let command = b"$ADCGET file ";
                let mut request = Vec::new();
                loop {
                    request.clear();
                    assert_ne!(stream.read_until(b'|', &mut request).await.unwrap(), 0);
                    if request.starts_with(command) { break; }
                }
                assert_eq!(request, format!("$ADCGET file TTH/{hash} 0 -1|").as_bytes());
                if corrupt { bytes[0] = b'X'; }
                stream.get_mut().write_all(format!("$ADCSND file TTH/{hash} 0 {}|", bytes.len()).as_bytes()).await.unwrap();
                stream.get_mut().write_all(&bytes).await.unwrap();
                stream.get_mut().flush().await.unwrap();
                stream.get_mut().shutdown().await.unwrap();
            }
            let (stream, remote) = peer.accept().await.unwrap();
            if route != QueueRoute::Direct {
                assert_eq!(remote.port(), local_tcp.load(std::sync::atomic::Ordering::Acquire));
            }
            if let Some(tls) = tls {
                let stream = tls.acceptor().accept(stream).await.unwrap();
                assert_eq!(stream.get_ref().1.protocol_version(), Some(rustls::ProtocolVersion::TLSv1_3));
                transfer(stream, offer_hash, payload, corrupt).await;
            } else {
                transfer(stream, offer_hash, payload, corrupt).await;
            }
        });
        let destination = dir.path().join("sample.txt");
        handle.add_queue_item_in(&hash, "sample.txt", 300_000, dir.path()).unwrap();
        handle.connect_hub(&url, Vec::new()).await.unwrap();
        tokio::time::timeout(Duration::from_secs(8), proof_task).await
            .unwrap_or_else(|_| panic!("NATIP6 proof missing: {:?}", handle.snapshot().hubs[0].diagnostics)).unwrap();
        tokio::time::timeout(Duration::from_secs(15), peer_task).await
            .unwrap_or_else(|_| panic!("NMDC peer transfer missing: {:?}", handle.snapshot().hubs[0].diagnostics)).unwrap();
        tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            let snapshot = handle.snapshot();
            if corrupt {
                if snapshot.hubs.iter().flat_map(|hub| &hub.diagnostics).any(|line| line.contains("Контрольная сумма")) {
                    assert!(!destination.exists());
                    assert_eq!(snapshot.queue.len(), 1);
                    assert!(handle.finished_transfers(1).is_empty());
                    break;
                }
            } else if snapshot.queue.is_empty() {
                assert_eq!(std::fs::read(&destination).unwrap(), vec![b'Q'; 300_000]);
                assert_eq!(handle.finished_transfers(1)[0].tth.as_deref(), Some(hash.as_str()));
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        }).await.unwrap_or_else(|_| panic!("Queue did not settle: {:?}", handle.snapshot().hubs[0].diagnostics));
        handle.shutdown().await;
        hub_task.abort();
    }).await.unwrap();
}

#[tokio::test]
async fn nmdc_queue_downloads_from_discovered_source() {
    check_nmdc_queue(QueueRoute::Direct, false).await;
}

#[tokio::test]
async fn nmdc_queue_rejects_corrupted_payload() {
    check_nmdc_queue(QueueRoute::Direct, true).await;
}

#[tokio::test]
async fn nmdc_nat_queue_reuses_hub_connection_port() {
    check_nmdc_queue(QueueRoute::Nat, false).await;
}

#[tokio::test]
async fn nmdc_nat_ip6_queue_proves_address_and_uses_tls13() {
    check_nmdc_queue(QueueRoute::NatIp6, false).await;
}

#[tokio::test]
async fn nmdc_nat_passive_uploader_serves_tth_after_reverse_response() {
    tokio::time::timeout(Duration::from_secs(12), async {
        let (dir, engine) = engine().await;
        let handle = engine.handle();
        let hub = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let peer = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = peer.local_addr().unwrap();
        let url = format!("dchub://{}", hub.local_addr().unwrap());
        let path = dir.path().join("sample.txt");
        let bytes = vec![b'N'; 200_000];
        std::fs::write(&path, &bytes).unwrap();
        let hash = handle.add_temp_chat_share(&path, &url).unwrap().tth.to_base32();
        let fixture = tokio::spawn(async move {
            let mut socket = BufReader::new(hub.accept().await.unwrap().0);
            let hub_client_port = socket.get_ref().peer_addr().unwrap().port();
            socket.get_mut().write_all(b"$Lock EXTENDEDPROTOCOLABCABCABCABCABCABC Pk=Test|").await.unwrap();
            read_until(&mut socket, b'|', b"$ValidateNick Tester").await;
            socket.get_mut().write_all(b"$Hello Tester|").await.unwrap();
            read_until(&mut socket, b'|', b"$MyINFO ").await;
            socket.get_mut().write_all(b"$MyINFO $ALL Peer <Test V:1.0,M:P,H:1/0/0,S:1>$ $100\x21$$123$|$RevConnectToMe Peer Tester|").await.unwrap();
            let offer = read_until(&mut socket, b'|', b"$ConnectToMe Peer ").await;
            assert_eq!(offer, format!("$ConnectToMe Peer 127.0.0.1:{hub_client_port}N Tester|").as_bytes());
            socket.get_mut().write_all(format!("$ConnectToMe Tester {address}R|").as_bytes()).await.unwrap();

            let (socket, remote) = peer.accept().await.unwrap();
            assert_eq!(remote.port(), hub_client_port);
            let mut socket = BufReader::new(socket);
            read_until(&mut socket, b'|', b"$Lock ").await;
            socket.get_mut().write_all(b"$MyNick Peer|$Lock EXTENDEDPROTOCOLABCABCABCABCABCABC Pk=Test|$Direction Download 42|$Key test|").await.unwrap();
            read_until(&mut socket, b'|', b"$Key ").await;
            socket.get_mut().write_all(format!("$ADCGET file TTH/{hash} 0 -1|").as_bytes()).await.unwrap();
            assert_eq!(
                read_until(&mut socket, b'|', b"$ADCSND ").await,
                format!("$ADCSND file TTH/{hash} 0 {}|", bytes.len()).as_bytes()
            );
            let mut received = vec![0; bytes.len()];
            socket.read_exact(&mut received).await.unwrap();
            assert_eq!(received, bytes);
        });
        handle.connect_hub(&url, Vec::new()).await.unwrap();
        fixture.await.unwrap();
        handle.shutdown().await;
    }).await.unwrap();
}

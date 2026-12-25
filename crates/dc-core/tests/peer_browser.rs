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
        download_dir: dir.path().join("download").to_string_lossy().into_owned(),
        incomplete_dir: dir.path().join("incomplete").to_string_lossy().into_owned(),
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
                if ident == "files.xml.bz2" {
                    socket.get_mut().write_all(b"$Supports XmlBZList|$Direction Upload 42|$Key test|").await.unwrap();
                    assert_eq!(read_until(&mut socket, b'|', b"$Get ").await, b"$Get files.xml.bz2$1|");
                    socket.get_mut().write_all(format!("$FileLength {}|", payload.len()).as_bytes()).await.unwrap();
                    read_until(&mut socket, b'|', b"$Send|").await;
                } else {
                    socket.get_mut().write_all(b"$Supports ADCGet|$Direction Upload 42|$Key test|").await.unwrap();
                    let request = read_until(&mut socket, b'|', b"$ADCGET ").await;
                    assert_eq!(request, format!("$ADCGET file {ident} 0 -1|").as_bytes());
                    socket.get_mut().write_all(format!("$ADCSND file {ident} 0 {}|", payload.len()).as_bytes()).await.unwrap();
                }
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

async fn check_nmdc_queue(route: QueueRoute, corrupt: bool, resume: bool) {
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
        let offset = if resume { 70_000 } else { 0 };
        if resume {
            std::fs::write(dir.path().join(format!(".frostdc-{hash}.nmdc-part")), &payload[..offset]).unwrap();
        }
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
                stream: S, hash: String, mut bytes: Vec<u8>, corrupt: bool, offset: usize,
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
                assert_eq!(request, format!("$ADCGET file TTH/{hash} {offset} -1|").as_bytes());
                if corrupt { bytes[offset] = b'X'; }
                stream.get_mut().write_all(format!("$ADCSND file TTH/{hash} {offset} {}|", bytes.len() - offset).as_bytes()).await.unwrap();
                stream.get_mut().write_all(&bytes[offset..]).await.unwrap();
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
                transfer(stream, offer_hash, payload, corrupt, offset).await;
            } else {
                transfer(stream, offer_hash, payload, corrupt, offset).await;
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
    check_nmdc_queue(QueueRoute::Direct, false, false).await;
}

#[tokio::test]
async fn nmdc_queue_rejects_corrupted_payload() {
    check_nmdc_queue(QueueRoute::Direct, true, false).await;
}

#[tokio::test]
async fn nmdc_nat_queue_reuses_hub_connection_port() {
    check_nmdc_queue(QueueRoute::Nat, false, false).await;
}

#[tokio::test]
async fn nmdc_nat_ip6_queue_proves_address_and_uses_tls13() {
    check_nmdc_queue(QueueRoute::NatIp6, false, false).await;
}

async fn check_nmdc_nat_upload(profile_avatar: bool) {
    tokio::time::timeout(Duration::from_secs(12), async {
        let (dir, engine) = engine().await;
        let handle = engine.handle();
        let hub = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let peer = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = peer.local_addr().unwrap();
        let url = format!("dchub://{}", hub.local_addr().unwrap());
        let path = dir.path().join("sample.txt");
        let bytes = if profile_avatar {
            vec![137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 1, 0, 0, 0, 1, 8, 4, 0, 0, 0, 181, 28, 12, 2, 0, 0, 0, 11, 73, 68, 65, 84, 120, 218, 99, 252, 255, 31, 0, 3, 3, 2, 0, 239, 191, 107, 159, 0, 0, 0, 0, 73, 69, 78, 68, 174, 66, 96, 130]
        } else {
            vec![b'N'; 200_000]
        };
        let hash = if profile_avatar {
            let mut config = handle.config();
            config.slots = 0;
            handle.save_config(config).unwrap();
            handle.update_profile_avatar(Some(bytes.clone())).unwrap();
            compute_subtree_root(&bytes).to_base32()
        } else {
            std::fs::write(&path, &bytes).unwrap();
            handle.add_temp_chat_share(&path, &url).unwrap().tth.to_base32()
        };
        let fixture = tokio::spawn(async move {
            let mut socket = BufReader::new(hub.accept().await.unwrap().0);
            let hub_client_port = socket.get_ref().peer_addr().unwrap().port();
            socket.get_mut().write_all(b"$Lock EXTENDEDPROTOCOLABCABCABCABCABCABC Pk=Test|").await.unwrap();
            read_until(&mut socket, b'|', b"$ValidateNick Tester").await;
            socket.get_mut().write_all(b"$Supports Avatar|$Hello Tester|").await.unwrap();
            read_until(&mut socket, b'|', b"$MyINFO ").await;
            if profile_avatar {
                let announced = read_until(&mut socket, b'|', b"$Avatar ").await;
                assert_eq!(announced, format!("$Avatar {hash}|").as_bytes());
            }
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
            if !profile_avatar {
                socket.get_mut().write_all(b"$GetListLen|$Get files.xml.bz2$1|").await.unwrap();
                let reported = read_until(&mut socket, b'|', b"$ListLen ").await;
                let length = std::str::from_utf8(&reported).unwrap()
                    .trim_end_matches('|').strip_prefix("$ListLen ").unwrap()
                    .parse::<usize>().unwrap();
                assert_eq!(
                    read_until(&mut socket, b'|', b"$FileLength ").await,
                    format!("$FileLength {length}|").as_bytes(),
                );
                socket.get_mut().write_all(b"$Send|").await.unwrap();
                let mut filelist = vec![0; length];
                socket.read_exact(&mut filelist).await.unwrap();
                assert!(filelist.starts_with(b"BZh"));
            }
        });
        handle.connect_hub(&url, Vec::new()).await.unwrap();
        fixture.await.unwrap();
        handle.shutdown().await;
    }).await.unwrap();
}

#[tokio::test]
async fn nmdc_queue_resumes_a_saved_partial_file() {
    check_nmdc_queue(QueueRoute::Direct, false, true).await;
}

#[tokio::test]
async fn nmdc_nat_passive_uploader_serves_tth_after_reverse_response() {
    check_nmdc_nat_upload(false).await;
}

#[tokio::test]
async fn nmdc_announces_and_serves_own_avatar_even_without_upload_slots() {
    check_nmdc_nat_upload(true).await;
}

#[tokio::test]
async fn nmdc_active_search_routes_udp_response_to_the_connected_hub() {
    tokio::time::timeout(Duration::from_secs(8), async {
        let (_dir, engine) = engine_with_mode(true).await;
        let handle = engine.handle();
        let hub = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = hub.local_addr().unwrap();
        let url = format!("dchub://{endpoint}");
        let fixture = tokio::spawn(async move {
            let mut socket = BufReader::new(hub.accept().await.unwrap().0);
            socket
                .get_mut()
                .write_all(b"$Lock EXTENDEDPROTOCOLABCABCABCABCABCABC Pk=Test|")
                .await
                .unwrap();
            read_until(&mut socket, b'|', b"$ValidateNick Tester").await;
            socket
                .get_mut()
                .write_all(
                    b"$Supports SearchRule PortTest|$Hello Tester|$SearchRule Min 3$$IntPas -1|",
                )
                .await
                .unwrap();
            read_until(&mut socket, b'|', b"$MyINFO ").await;
            let search = read_until(&mut socket, b'|', b"$Search ").await;
            let address = std::str::from_utf8(&search)
                .unwrap()
                .split_ascii_whitespace()
                .nth(1)
                .unwrap()
                .parse::<std::net::SocketAddr>()
                .unwrap();
            let dfs = tokio::net::UdpSocket::bind("127.0.0.1:0").await.unwrap();
            dfs.send_to(
                b"$SR Peer spoof.txt\x0542 1/5\x05TTH:ABC (127.0.0.1:1)|",
                address,
            )
            .await
            .unwrap();
            dfs.send_to(
                format!("$SR Peer sample.txt\x0542 1/5\x05TTH:ABC ({endpoint})|").as_bytes(),
                address,
            )
            .await
            .unwrap();
            let probe = read_until(&mut socket, b'|', b"$PortTest ").await;
            let probe = std::str::from_utf8(&probe).unwrap();
            assert!(probe.ends_with(&format!(" {}|", address.port())));
            let token = "abcd1234abcd1234abcd1234abcd1234";
            dfs.send_to(format!("$PortTest {token}|").as_bytes(), address)
                .await
                .unwrap();
            socket
                .get_mut()
                .write_all(format!("$PortTest {} udp {token}|", address.port()).as_bytes())
                .await
                .unwrap();
            std::future::pending::<()>().await;
        });
        handle.connect_hub(&url, Vec::new()).await.unwrap();
        while !handle.snapshot().hubs.iter().any(|hub| hub.connected) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        handle
            .search_on_hub(
                dc_core::SearchQuery {
                    text: "sample".into(),
                    ..Default::default()
                },
                Some(&url),
            )
            .await;
        loop {
            let search = handle.snapshot().search_results;
            if !search.is_empty() {
                assert_eq!(search.len(), 1);
                assert_eq!(search[0].file_name, "sample.txt");
                assert_eq!(search[0].hub_url, url);
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        handle.probe_nmdc_ports(&url).await.unwrap();
        while !handle.snapshot().hubs[0]
            .diagnostics
            .iter()
            .any(|line| line.contains("пакет UDP получен"))
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(handle.probe_nmdc_ports(&url).await.is_err());
        handle.shutdown().await;
        fixture.abort();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nmdc_quicklist_authenticates_with_salt_and_reads_zpipe() {
    tokio::time::timeout(Duration::from_secs(8), async {
        let (_dir, engine) = engine().await;
        let handle = engine.handle();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("dchub://{}", listener.local_addr().unwrap());
        handle.add_favorite_hub(dc_storage::FavoriteHub {
            address: url.clone(), password: "fixture-password".into(), ..Default::default()
        }).unwrap();
        let fixture = tokio::spawn(async move {
            use std::io::Write;
            let mut socket = BufReader::new(listener.accept().await.unwrap().0);
            socket.get_mut().write_all(b"$Lock EXTENDEDPROTOCOLABCABCABCABCABCABC Pk=Test|$Supports QuickList SaltPass ZPipe0|").await.unwrap();
            read_until(&mut socket, b'|', b"$Key ").await;
            let mut identity = Vec::new();
            socket.read_until(b'|', &mut identity).await.unwrap();
            assert!(identity.starts_with(b"$MyINFO $ALL Tester "));
            let salt = b"fixture-salt";
            socket.get_mut().write_all(format!("$GetPass {}|", dc_proto::encode_base32(salt)).as_bytes()).await.unwrap();
            let response = read_until(&mut socket, b'|', b"$MyPass ").await;
            let expected = dc_proto::encode_base32(&dc_proto::tiger_digest(b"fixture-passwordfixture-salt"));
            assert_eq!(response, format!("$MyPass {expected}|").as_bytes());
            let mut encoder = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
            encoder.write_all(b"$MyINFO $ALL Tester <Test V:1.0,M:P,H:1/0/0,S:1>$ $100\x01$$123$|$HubName Compressed fixture|").unwrap();
            let compressed = encoder.finish().unwrap();
            let mut wire = b"$ZOn|".to_vec();
            wire.extend_from_slice(&compressed);
            wire.extend_from_slice(b"$HubTopic Plain trailing bytes|");
            socket.get_mut().write_all(&wire).await.unwrap();
            std::future::pending::<()>().await;
        });
        handle.connect_hub(&url, Vec::new()).await.unwrap();
        loop {
            let snapshot = handle.snapshot();
            if snapshot.hubs.iter().any(|hub| hub.connected && hub.name == "Compressed fixture" && hub.topic == "Plain trailing bytes") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        handle.shutdown().await;
        fixture.abort();
    }).await.unwrap();
}

#[tokio::test]
async fn nmdc_redirect_requires_its_own_password() {
    tokio::time::timeout(Duration::from_secs(8), async {
        let (_dir, engine) = engine().await;
        let handle = engine.handle();
        let original = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let redirect = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("dchub://{}", original.local_addr().unwrap());
        let target = redirect.local_addr().unwrap();
        handle
            .add_favorite_hub(dc_storage::FavoriteHub {
                address: url.clone(),
                password: "original-only".into(),
                ..Default::default()
            })
            .unwrap();
        let from = tokio::spawn(async move {
            let mut socket = BufReader::new(original.accept().await.unwrap().0);
            socket
                .get_mut()
                .write_all(b"$Lock EXTENDEDPROTOCOLABCABCABCABCABCABC Pk=Test|")
                .await
                .unwrap();
            read_until(&mut socket, b'|', b"$ValidateNick Tester|").await;
            socket.get_mut().write_all(b"$GetPass|").await.unwrap();
            assert_eq!(
                read_until(&mut socket, b'|', b"$MyPass ").await,
                b"$MyPass original-only|"
            );
            socket
                .get_mut()
                .write_all(format!("$ForceMove dchub://{target}|").as_bytes())
                .await
                .unwrap();
        });
        let to = tokio::spawn(async move {
            let mut socket = BufReader::new(redirect.accept().await.unwrap().0);
            socket
                .get_mut()
                .write_all(b"$Lock EXTENDEDPROTOCOLABCABCABCABCABCABC Pk=Test|")
                .await
                .unwrap();
            read_until(&mut socket, b'|', b"$ValidateNick Tester|").await;
            socket.get_mut().write_all(b"$GetPass|").await.unwrap();
            assert_eq!(socket.read_to_end(&mut Vec::new()).await.unwrap(), 0);
        });
        handle.connect_hub(&url, Vec::new()).await.unwrap();
        from.await.unwrap();
        to.await.unwrap();
        handle.shutdown().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nmdc_queue_overlaps_two_ranges_on_the_same_hub() {
    tokio::time::timeout(Duration::from_secs(18), async {
        let (dir, engine) = engine().await;
        let handle = engine.handle();
        let hub = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let hub_addr = hub.local_addr().unwrap();
        let url = format!("dchub://{hub_addr}");
        let first = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let second = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let first_addr = first.local_addr().unwrap();
        let second_addr = second.local_addr().unwrap();
        let payload = std::sync::Arc::new((0..4 * 1024 * 1024 + 75_321).map(|i| (i / 263) as u8).collect::<Vec<_>>());
        let hash = compute_subtree_root(&payload).to_base32();
        let len = payload.len();
        let announce = hash.clone();
        let fixture = tokio::spawn(async move {
            let mut socket = BufReader::new(hub.accept().await.unwrap().0);
            login_fixture(&mut socket, "").await;
            for nick in ["Left", "Right"] {
                socket.get_mut().write_all(format!("$MyINFO $ALL {nick} <Test V:1.0,M:A,H:1/0/0,S:1>$ $100\x01$$123$|").as_bytes()).await.unwrap();
            }
            read_until(&mut socket, b'|', b"$Search Hub:Tester ").await;
            let response = ["Left", "Right"].map(|nick| format!("$SR {nick} data.bin\x05{len} 1/1\x05TTH:{announce} ({hub_addr})\x05Tester|")).concat();
            socket.get_mut().write_all(response.as_bytes()).await.unwrap();
            for _ in 0..2 {
                let request = read_until(&mut socket, b'|', b"$RevConnectToMe Tester ").await;
                let address = if request.ends_with(b" Left|") { first_addr } else { second_addr };
                socket.get_mut().write_all(format!("$ConnectToMe Tester {address}|").as_bytes()).await.unwrap();
            }
            std::future::pending::<()>().await;
        });
        let barrier = std::sync::Arc::new(tokio::sync::Barrier::new(2));
        let peers = [(first, "Left"), (second, "Right")].map(|(peer, nick)| {
            let (barrier, payload, hash) = (barrier.clone(), payload.clone(), hash.clone());
            tokio::spawn(async move {
                let mut socket = BufReader::new(peer.accept().await.unwrap().0);
                socket.get_mut().write_all(format!("$MyNick {nick}|$Lock EXTENDEDPROTOCOLABCABCABCABCABCABC Pk=Test|$Direction Upload 42|$Key test|").as_bytes()).await.unwrap();
                let request = read_until(&mut socket, b'|', b"$ADCGET file ").await;
                let request = std::str::from_utf8(&request).unwrap().trim_end_matches('|');
                let items = request.split_ascii_whitespace().collect::<Vec<_>>();
                assert_eq!(items[2], format!("TTH/{hash}"));
                let offset = items[3].parse::<usize>().unwrap();
                let size = items[4].parse::<usize>().unwrap();
                barrier.wait().await;
                socket.get_mut().write_all(format!("$ADCSND file TTH/{hash} {offset} {size}|").as_bytes()).await.unwrap();
                socket.get_mut().write_all(&payload[offset..offset+size]).await.unwrap();
                (offset, size)
            })
        });
        handle.add_queue_item_in(&hash, "parallel.bin", len as u64, dir.path()).unwrap();
        handle.connect_hub(&url, Vec::new()).await.unwrap();
        let [left, right] = peers;
        let mut ranges = [left.await.unwrap(), right.await.unwrap()];
        ranges.sort_unstable();
        assert_eq!(ranges, [(0, 4 * 1024 * 1024), (4 * 1024 * 1024, 75_321)]);
        while !handle.snapshot().queue.is_empty() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        assert_eq!(std::fs::read(dir.path().join("parallel.bin")).unwrap(), *payload);
        handle.shutdown().await;
        fixture.abort();
    }).await.unwrap();
}

async fn login_fixture(socket: &mut BufReader<TcpStream>, features: &str) {
    socket
        .get_mut()
        .write_all(b"$Lock EXTENDEDPROTOCOLABCABCABCABCABCABC Pk=Test|")
        .await
        .unwrap();
    read_until(socket, b'|', b"$ValidateNick Tester|").await;
    socket
        .get_mut()
        .write_all(format!("$Supports {features}|$Hello Tester|").as_bytes())
        .await
        .unwrap();
    read_until(socket, b'|', b"$MyINFO ").await;
}

#[tokio::test]
async fn nmdc_ccpm_sends_utf8_on_tls_and_falls_back_after_refusal() {
    tokio::time::timeout(Duration::from_secs(12), async {
        let (dir, engine) = engine().await;
        let handle = engine.handle();
        let hub = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("dchub://{}", hub.local_addr().unwrap());
        let peer = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = peer.local_addr().unwrap();
        let tls = dc_core::tls::TlsMaterial::load_or_generate(&dir.path().join("ccpm")).unwrap();
        let hub_task = tokio::spawn(async move {
            let mut socket = BufReader::new(hub.accept().await.unwrap().0);
            login_fixture(&mut socket, "TLS CCPM").await;
            for nick in ["Peer", "Refused"] {
                socket.get_mut().write_all(format!("$MyINFO $ALL {nick} <Test V:1.0,M:A,H:1/0/0,S:1>$ $100\x11$$123$|").as_bytes()).await.unwrap();
            }
            read_until(&mut socket, b'|', b"$RevConnectToMe Tester Peer P|").await;
            socket.get_mut().write_all(format!("$ConnectToMe Tester {address}PS Peer|").as_bytes()).await.unwrap();
            read_until(&mut socket, b'|', b"$RevConnectToMe Tester Refused P|").await;
            socket.get_mut().write_all(b"$CCPM Refused denied|").await.unwrap();
            assert_eq!(read_until(&mut socket, b'|', b"$To: ").await, b"$To: Refused From: Tester $<Tester> fallback|");
            std::future::pending::<()>().await;
        });
        let attachment = b"fixture with raw | separators $ and binary data".repeat(2200);
        let fixture_bytes = attachment.clone();
        let hash = compute_subtree_root(&attachment);
        let magnet = dc_proto::MagnetLink::new(hash, Some(attachment.len() as u64), Some("ccpm-fixture.bin".into())).to_uri();
        let peer_task = tokio::spawn(async move {
            let (socket, _) = peer.accept().await.unwrap();
            let socket = tls.acceptor().accept(socket).await.unwrap();
            let mut socket = BufReader::new(socket);
            let mut line = Vec::new();
            socket.read_until(b'|', &mut line).await.unwrap();
            assert_eq!(line, b"$MyNick Tester|");
            line.clear();
            socket.read_until(b'|', &mut line).await.unwrap();
            let lock = line.strip_prefix(b"$Lock ").unwrap().split(|byte| *byte == b' ').next().unwrap();
            let test_lock = b"EXTENDEDPROTOCOLABCABCABCABCABCABC";
            let mut greeting = b"$MyNick Peer|$Lock EXTENDEDPROTOCOLABCABCABCABCABCABC Pk=Test|$Supports ADCGet|$Direction Upload 1|$Key ".to_vec();
            greeting.extend_from_slice(&dc_proto::lock_to_key(lock));
            greeting.push(b'|');
            socket.get_mut().write_all(&greeting).await.unwrap();
            for expected in [b"$Supports CCPM|".to_vec(), b"$Direction PM 5678|".to_vec(), {
                let mut key = b"$Key ".to_vec();
                key.extend_from_slice(&dc_proto::lock_to_key(test_lock));
                key.push(b'|');
                key
            }] {
                line.clear();
                socket.read_until(b'|', &mut line).await.unwrap();
                assert_eq!(line, expected);
            }
            socket.get_mut().write_all(b"|").await.unwrap();
            line.clear();
            socket.read_until(b'|', &mut line).await.unwrap();
            assert_eq!(line, "$MSG Привет &#124; &#36;|".as_bytes());
            socket.get_mut().write_all("$MSG Получено &#36;|".as_bytes()).await.unwrap();
            socket.get_mut().write_all(format!("$FILE {hash} {} ccpm-fixture.bin|", fixture_bytes.len()).as_bytes()).await.unwrap();
            line.clear();
            socket.read_until(b'|', &mut line).await.unwrap();
            assert_eq!(line, format!("$FILEGET {hash}|").as_bytes());
            for (index, piece) in fixture_bytes.chunks(64 * 1024).enumerate() {
                let header = format!("$FILEDATA {hash} {} {}|", index * 64 * 1024, piece.len());
                socket.get_mut().write_all(header.as_bytes()).await.unwrap();
                socket.get_mut().write_all(piece).await.unwrap();
            }
            socket.get_mut().flush().await.unwrap();
            socket.get_mut().shutdown().await.unwrap();
        });
        handle.connect_hub(&url, Vec::new()).await.unwrap();
        while handle.snapshot().hubs[0].users.len() != 2 {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        handle.open_nmdc_private_channel(&url, "Peer").await.unwrap();
        handle.send_pm(&url, "Peer", "Привет | $").await.unwrap();
        while !handle.snapshot().hubs[0].messages.iter().any(|message| message.text == magnet) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(handle.add_magnet_from_chat(&url, "Peer", &magnet).await.unwrap());
        assert_eq!(std::fs::read(std::path::Path::new(&handle.config().download_dir).join("ccpm-fixture.bin")).unwrap(), attachment);
        peer_task.await.unwrap();
        handle.open_nmdc_private_channel(&url, "Refused").await.unwrap();
        handle.send_pm(&url, "Refused", "fallback").await.unwrap();
        loop {
            let messages = &handle.snapshot().hubs[0].messages;
            if messages.iter().any(|message| message.text == "Получено $")
                && messages.iter().any(|message| message.text == "fallback" && message.outgoing) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        handle.shutdown().await;
        hub_task.abort();
    }).await.unwrap();
}

#[tokio::test]
async fn nmdc_ip64_uses_ipv6_for_search_and_filelist() {
    tokio::time::timeout(Duration::from_secs(12), async {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::discover(Some(dir.path()));
        paths.ensure_dirs().unwrap();
        AppConfig {
            nick: "Tester".into(),
            nmdc_ip64: true,
            bind_address: "::".into(),
            external_ip6: "::1".into(),
            incoming_mode: dc_storage::IncomingMode::Direct,
            allow_private_peers: true,
            enable_dht: false,
            auto_update_geoip: false,
            tcp_port: 0, tls_port: 0, udp_port: 0,
            ..Default::default()
        }.save(&paths.config_file).unwrap();
        let engine = DcEngine::start(paths).await.unwrap();
        let handle = engine.handle();
        let hub = TcpListener::bind("[::1]:0").await.unwrap();
        let hub_addr = hub.local_addr().unwrap();
        let url = format!("dchub://{hub_addr}");
        let peer = TcpListener::bind("[::1]:0").await.unwrap();
        let peer_addr = peer.local_addr().unwrap();
        let fixture = tokio::spawn(async move {
            let mut socket = BufReader::new(hub.accept().await.unwrap().0);
            socket.get_mut().write_all(b"$Lock EXTENDEDPROTOCOLABCABCABCABCABCABC Pk=Test|$Supports IP64 IPv4|").await.unwrap();
            let features = read_until(&mut socket, b'|', b"$Supports ").await;
            assert!(String::from_utf8_lossy(&features).contains("IPv4 IP64"));
            assert!(!String::from_utf8_lossy(&features).contains("NATIP6"));
            read_until(&mut socket, b'|', b"$ValidateNick Tester|").await;
            socket.get_mut().write_all(b"$Hello Tester|").await.unwrap();
            let info = read_until(&mut socket, b'|', b"$MyINFO ").await;
            assert!(String::from_utf8_lossy(&info).contains(",M:NA,"));
            socket.get_mut().write_all(b"$MyINFO $ALL Peer <Test V:1.0,M:PA,H:1/0/0,S:1>$ $100\x81$$123$|").await.unwrap();
            let search = read_until(&mut socket, b'|', b"$Search ").await;
            let source: std::net::SocketAddr = std::str::from_utf8(&search).unwrap().split_ascii_whitespace().nth(1).unwrap().parse().unwrap();
            assert!(source.is_ipv6());
            let udp = tokio::net::UdpSocket::bind("[::1]:0").await.unwrap();
            udp.send_to(format!("$SR Peer sample.txt\x0542 1/5\x05TTH:ABC ({hub_addr})|").as_bytes(), source).await.unwrap();
            read_until(&mut socket, b'|', b"$RevConnectToMe Tester Peer|").await;
            socket.get_mut().write_all(format!("$ConnectToMe Tester {peer_addr}|").as_bytes()).await.unwrap();
            std::future::pending::<()>().await;
        });
        let peer_task = tokio::spawn(async move {
            let mut socket = BufReader::new(peer.accept().await.unwrap().0);
            socket.get_mut().write_all(b"$MyNick Peer|$Lock EXTENDEDPROTOCOLABCABCABCABCABCABC Pk=Test|$Direction Upload 42|$Key Test|").await.unwrap();
            read_until(&mut socket, b'|', b"$ADCGET file files.xml.bz2 ").await;
            let list = list_payload(&Pid::generate().to_cid().to_base32());
            socket.get_mut().write_all(format!("$ADCSND file files.xml.bz2 0 {}|", list.len()).as_bytes()).await.unwrap();
            socket.get_mut().write_all(&list).await.unwrap();
        });
        handle.connect_hub(&url, Vec::new()).await.unwrap();
        while !handle.snapshot().hubs[0].users.iter().any(|user| user.nick == "Peer" && user.tcp_active == Some(true)) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        handle.search_on_hub(dc_core::SearchQuery { text: "sample".into(), ..Default::default() }, Some(&url)).await;
        while handle.snapshot().search_results.is_empty() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        handle.fetch_peer_filelist(&url, "Peer").await.unwrap();
        peer_task.await.unwrap();
        handle.shutdown().await;
        fixture.abort();
    }).await.unwrap();
}

#[tokio::test]
async fn nmdc_fdcx_matches_address_and_peer_tls_pin() {
    tokio::time::timeout(Duration::from_secs(12), async {
        const ADDRESS: &str = "fdcx1qqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqqq98qp4q";
        let (dir, engine) = engine().await;
        let handle = engine.handle();
        let mut config = handle.config();
        config.fdcx_address = ADDRESS.into();
        handle.save_config(config).unwrap();
        let hub = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("dchub://{}", hub.local_addr().unwrap());
        let peer = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = peer.local_addr().unwrap();
        let tls = dc_core::tls::TlsMaterial::load_or_generate(&dir.path().join("fdcx")).unwrap();
        let pin = tls.keyprint.clone();
        let wrong_pin = dc_proto::compute_keyprint(b"other TLS certificate");
        let (offered, expected) = (pin.clone(), wrong_pin.clone());
        let fixture = tokio::spawn(async move {
            let mut socket = BufReader::new(hub.accept().await.unwrap().0);
            login_fixture(&mut socket, "TLS FDCX").await;
            let publish = read_until(&mut socket, b'|', b"$FDCX ").await;
            assert!(String::from_utf8_lossy(&publish).starts_with(&format!("$FDCX {ADDRESS} SHA256/")));
            socket.get_mut().write_all(format!("$FDCX Peer {ADDRESS} {offered}$$|$FDCXH {ADDRESS} 5|$MyINFO $ALL Peer <Test V:1.0,M:A,H:1/0/0,S:1>$ $100\x11$$123$|").as_bytes()).await.unwrap();
            for attempt in 0..2 {
                read_until(&mut socket, b'|', b"$RevConnectToMe Tester Peer|").await;
                socket.get_mut().write_all(format!("$ConnectToMe Tester {address}S|").as_bytes()).await.unwrap();
                if attempt == 0 {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                    socket.get_mut().write_all(format!("$FDCX Peer {ADDRESS} {expected}|").as_bytes()).await.unwrap();
                }
            }
            std::future::pending::<()>().await;
        });
        let peer_task = tokio::spawn(async move {
            for _ in 0..2 {
                let (client, _) = peer.accept().await.unwrap();
                let mut socket = BufReader::new(tls.acceptor().accept(client).await.unwrap());
                socket.get_mut().write_all(b"$MyNick Peer|$Lock EXTENDEDPROTOCOLABCABCABCABCABCABC Pk=Test|$Supports FDCX ADCGet|$Direction Upload 42|$Key Test|").await.unwrap();
                let mut frame = Vec::new();
                loop {
                    frame.clear();
                    assert_ne!(socket.read_until(b'|', &mut frame).await.unwrap(), 0);
                    if frame.starts_with(b"$FDCX ") { break; }
                }
                assert_eq!(frame, format!("$FDCX {ADDRESS}|").as_bytes());
                socket.get_mut().write_all(format!("$FDCX {ADDRESS}|").as_bytes()).await.unwrap();
                socket.get_mut().flush().await.unwrap();
                socket.get_mut().shutdown().await.unwrap();
            }
        });
        handle.connect_hub(&url, Vec::new()).await.unwrap();
        for (matches, expected) in [(true, pin), (false, wrong_pin)] {
            while !handle.snapshot().hubs[0].users.iter().any(|user| {
                user.peer_tls && user.fdcx.as_ref().is_some_and(|wallet| wallet.keyprint == expected)
            }) {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            let verified = handle.verify_fdcx_wallet(&url, "Peer").await;
            assert_eq!(handle.snapshot().hubs[0].fdcx.as_ref().unwrap().minimum_tip, 5);
            match verified {
                Ok(addr) => {
                    assert!(matches);
                    assert_eq!(addr, ADDRESS);
                }
                Err(err) => {
                    assert!(!matches);
                    assert!(err.to_string().contains("не подтверждён"));
                }
            }
        }
        peer_task.await.unwrap();
        handle.shutdown().await;
        fixture.abort();
    }).await.unwrap();
}

#[tokio::test]
async fn nmdc_chat_only_and_nick_mcto_commands() {
    tokio::time::timeout(Duration::from_secs(8), async {
        let (_dir, engine) = engine().await;
        let handle = engine.handle();
        let mut cfg = handle.config();
        cfg.nmdc_chat_only = true;
        handle.save_config(cfg).unwrap();

        let hub = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("dchub://{}", hub.local_addr().unwrap());
        let fixture = tokio::spawn(async move {
            let mut socket = BufReader::new(hub.accept().await.unwrap().0);
            socket
                .get_mut()
                .write_all(b"$Lock EXTENDEDPROTOCOLABCABCABCABCABCABC Pk=Test|")
                .await
                .unwrap();
            read_until(&mut socket, b'|', b"$ValidateNick Tester").await;
            socket
                .get_mut()
                .write_all(b"$Supports NickChange ClientNick MCTo|$Hello Tester|")
                .await
                .unwrap();
            let info_bytes = read_until(&mut socket, b'|', b"$MyINFO ").await;
            let info = String::from_utf8_lossy(&info_bytes).into_owned();
            assert!(
                info.contains(",S:0>$ $100\x01$$0$|"),
                "unexpected MyINFO: {info}"
            );
            socket
                .get_mut()
                .write_all(b"$MyINFO $ALL Bob <Test V:1.0,M:A,H:1/0/0,S:1>$ $100\x01$$123$|")
                .await
                .unwrap();

            let nick_cmd = read_until(&mut socket, b'|', b"$NickChange ").await;
            assert_eq!(nick_cmd, b"$NickChange Tester NewNick|");
            socket
                .get_mut()
                .write_all(b"$ClientNick NewNick|")
                .await
                .unwrap();
            let updated_bytes = read_until(&mut socket, b'|', b"$MyINFO $ALL NewNick ").await;
            let updated_info = String::from_utf8_lossy(&updated_bytes).into_owned();
            assert!(updated_info.contains(",S:0>$"));

            let mcto = read_until(&mut socket, b'|', b"$MCTo: ").await;
            assert_eq!(mcto, b"$MCTo: Bob $NewNick hello &#124; world|");
            socket
                .get_mut()
                .write_all(b"$MCTo: NewNick $Bob hi &#124; there|")
                .await
                .unwrap();
            std::future::pending::<()>().await;
        });

        handle.connect_hub(&url, Vec::new()).await.unwrap();
        while !handle
            .snapshot()
            .hubs
            .first()
            .is_some_and(|h| h.connected && h.users.iter().any(|u| u.nick == "Bob"))
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let fetch_err = handle
            .fetch_peer_filelist(&url, "Bob")
            .await
            .unwrap_err()
            .to_string();
        assert!(
            fetch_err.contains("Только чат"),
            "unexpected err: {fetch_err}"
        );

        handle
            .send_hub_message(&url, "/nick NewNick")
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        handle
            .send_hub_message(&url, "/mcto Bob hello | world")
            .await
            .unwrap();

        while !handle.snapshot().hubs.first().is_some_and(|h| {
            h.messages
                .iter()
                .any(|m| m.from == "Bob" && m.text == "hi | there")
        }) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        handle.shutdown().await;
        fixture.abort();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn nmdc_tths_short_search_and_maxed_out_position() {
    tokio::time::timeout(Duration::from_secs(8), async {
        let (_dir, engine) = engine().await;
        let handle = engine.handle();
        let hub = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let peer = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("dchub://{}", hub.local_addr().unwrap());
        let peer_addr = peer.local_addr().unwrap();
        let tth = compute_subtree_root(b"sample").to_base32();

        let fixture = tokio::spawn(async move {
            let mut socket = BufReader::new(hub.accept().await.unwrap().0);
            socket.get_mut().write_all(b"$Lock EXTENDEDPROTOCOLABCABCABCABCABCABC Pk=Test|").await.unwrap();
            read_until(&mut socket, b'|', b"$ValidateNick Tester").await;
            socket.get_mut().write_all(b"$Supports TTHSearch TTHS|$Hello Tester|").await.unwrap();
            read_until(&mut socket, b'|', b"$MyINFO ").await;
            socket.get_mut().write_all(b"$MyINFO $ALL Peer <Test V:1.0,M:A,H:1/0/0,S:1>$ $100\x11$$123$|").await.unwrap();

            let sp_bytes = read_until(&mut socket, b'|', b"$SP ").await;
            let sp = String::from_utf8_lossy(&sp_bytes).into_owned();
            assert!(sp.ends_with(" Tester|"), "expected $SP <tth> Tester|, got {sp}");

            read_until(&mut socket, b'|', b"$RevConnectToMe Tester Peer|").await;
            socket.get_mut().write_all(format!("$ConnectToMe Tester {peer_addr}|").as_bytes()).await.unwrap();
            std::future::pending::<()>().await;
        });

        let peer_task = tokio::spawn(async move {
            let mut socket = BufReader::new(peer.accept().await.unwrap().0);
            socket.get_mut().write_all(b"$MyNick Peer|$Lock EXTENDEDPROTOCOLABCABCABCABCABCABC Pk=Test|$Supports ADCGet|$Direction Upload 42|$Key Test|").await.unwrap();
            read_until(&mut socket, b'|', b"$ADCGET file files.xml.bz2 ").await;
            socket.get_mut().write_all(b"$MaxedOut 3|").await.unwrap();
        });

        handle.connect_hub(&url, Vec::new()).await.unwrap();
        while !handle.snapshot().hubs.first().is_some_and(|h| h.connected && h.users.iter().any(|u| u.nick == "Peer")) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        handle.search_on_hub(dc_core::SearchQuery { tth: Some(tth), ..Default::default() }, Some(&url)).await;
        let err = handle.fetch_peer_filelist(&url, "Peer").await.unwrap_err().to_string();
        assert!(err.contains("Позиция в очереди: 3"), "unexpected err: {err}");
        peer_task.await.unwrap();
        handle.shutdown().await;
        fixture.abort();
    }).await.unwrap();
}

#[tokio::test]
async fn nmdc_bzlist_legacy_filelist_roundtrip() {
    tokio::time::timeout(Duration::from_secs(8), async {
        let (_dir, engine) = engine().await;
        let handle = engine.handle();
        let hub = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let peer = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("dchub://{}", hub.local_addr().unwrap());
        let peer_addr = peer.local_addr().unwrap();

        let bzlist_data = {
            use std::io::Write;
            let mut enc = bzip2::write::BzEncoder::new(Vec::new(), bzip2::Compression::fast());
            enc.write_all(b"Docs\r\n\treadme.txt|42\r\n").unwrap();
            enc.finish().unwrap()
        };

        let fixture = tokio::spawn(async move {
            let mut socket = BufReader::new(hub.accept().await.unwrap().0);
            login_fixture(&mut socket, "BZList Hub").await;
            socket.get_mut().write_all(b"$MyINFO $ALL Peer <Test V:1.0,M:A,H:1/0/0,S:1>$ $100\x11$$42$|").await.unwrap();
            read_until(&mut socket, b'|', b"$RevConnectToMe Tester Peer|").await;
            socket.get_mut().write_all(format!("$ConnectToMe Tester {peer_addr}|").as_bytes()).await.unwrap();
            std::future::pending::<()>().await;
        });

        let peer_task = tokio::spawn(async move {
            let mut socket = BufReader::new(peer.accept().await.unwrap().0);
            socket.get_mut().write_all(b"$MyNick Peer|$Lock EXTENDEDPROTOCOLABCABCABCABCABCABC Pk=Test|$Supports BZList|$Direction Upload 42|$Key Test|").await.unwrap();
            let get = read_until(&mut socket, b'|', b"$Get ").await;
            assert_eq!(get, b"$Get MyList.bz2$1|");
            socket.get_mut().write_all(format!("$FileLength {}|", bzlist_data.len()).as_bytes()).await.unwrap();
            read_until(&mut socket, b'|', b"$Send|").await;
            socket.get_mut().write_all(&bzlist_data).await.unwrap();
        });

        handle.connect_hub(&url, Vec::new()).await.unwrap();
        while !handle.snapshot().hubs.first().is_some_and(|h| h.connected && h.users.iter().any(|u| u.nick == "Peer")) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let _list_key = handle.fetch_peer_filelist(&url, "Peer").await.unwrap();
        let lists = handle.loaded_filelists();
        let list = &lists[0].1;
        assert_eq!(list.dirs.len(), 1);
        assert_eq!(list.dirs[0].name, "Docs");
        assert_eq!(list.dirs[0].files[0].name, "readme.txt");
        assert_eq!(list.dirs[0].files[0].size, 42);
        peer_task.await.unwrap();
        handle.shutdown().await;
        fixture.abort();
    }).await.unwrap();
}

#[tokio::test]
async fn nmdc_single_avatar_away_and_operator_commands() {
    tokio::time::timeout(Duration::from_secs(8), async {
        let (_dir, engine) = engine().await;
        let handle = engine.handle();
        let hub = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("dchub://{}", hub.local_addr().unwrap());
        let tth = compute_subtree_root(b"single avatar").to_base32();
        let tth_hub = tth.clone();

        let fixture = tokio::spawn(async move {
            let mut socket = BufReader::new(hub.accept().await.unwrap().0);
            socket.get_mut().write_all(b"$Lock EXTENDEDPROTOCOLABCABCABCABCABCABC Pk=Test|").await.unwrap();
            read_until(&mut socket, b'|', b"$ValidateNick Tester").await;
            socket.get_mut().write_all(b"$Supports Avatar|$Hello Tester|").await.unwrap();
            read_until(&mut socket, b'|', b"$MyINFO ").await;
            // Single-user $Avatar without trailing $$
            socket.get_mut().write_all(format!("$Avatar Peer {tth_hub}|$MyINFO $ALL Peer <Test V:1.0,M:A,H:1/0/0,S:1>$ $100\x01$$42$|").as_bytes()).await.unwrap();

            let away_bytes = read_until(&mut socket, b'|', b"$MyINFO ").await;
            let away_info = String::from_utf8_lossy(&away_bytes).into_owned();
            assert!(away_info.contains("\x13$") || away_info.contains("\x03$"), "expected away bit in {away_info:?}");

            socket.get_mut().write_all(b"$To: Tester From: Peer $<Peer> ping|").await.unwrap();
            let auto_reply = read_until(&mut socket, b'|', b"$To: Peer ").await;
            assert_eq!(auto_reply, b"$To: Peer From: Tester $<Tester> Gone fishing|");

            let kick = read_until(&mut socket, b'|', b"$Kick ").await;
            assert_eq!(kick, b"$Kick Peer|");
            let op_move = read_until(&mut socket, b'|', b"$OpForceMove ").await;
            assert_eq!(op_move, b"$OpForceMove $Who:Peer$Where:dchub://other:411$Msg:Rule|");
            std::future::pending::<()>().await;
        });

        handle.connect_hub(&url, Vec::new()).await.unwrap();
        while !handle.snapshot().hubs.first().is_some_and(|h| {
            h.connected && h.users.iter().any(|u| u.nick == "Peer" && u.avatar_tth == tth)
        }) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        handle.set_away(true, "Gone fishing".into()).await.unwrap();
        tokio::time::sleep(Duration::from_millis(100)).await;
        handle.send_hub_message(&url, "/kick Peer").await.unwrap();
        handle.send_hub_message(&url, "/redirect Peer dchub://other:411 Rule").await.unwrap();

        handle.shutdown().await;
        fixture.abort();
    }).await.unwrap();
}

#[tokio::test]
async fn nmdc_batch_user_ip_populates_ip_and_country() {
    tokio::time::timeout(Duration::from_secs(8), async {
        let (_dir, engine) = engine().await;
        let handle = engine.handle();
        let hub = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("dchub://{}", hub.local_addr().unwrap());

        let fixture = tokio::spawn(async move {
            let mut socket = BufReader::new(hub.accept().await.unwrap().0);
            socket
                .get_mut()
                .write_all(b"$Lock EXTENDEDPROTOCOLABCABCABCABCABCABC Pk=Test|")
                .await
                .unwrap();
            read_until(&mut socket, b'|', b"$ValidateNick Tester").await;
            socket
                .get_mut()
                .write_all(b"$Supports UserIP2|$Hello Tester|")
                .await
                .unwrap();
            read_until(&mut socket, b'|', b"$MyINFO ").await;
            socket
                .get_mut()
                .write_all(b"$MyINFO $ALL Alice <Test V:1.0,M:A,H:1/0/0,S:1>$ $100\x01$$42$|")
                .await
                .unwrap();

            let req_bytes = read_until(&mut socket, b'|', b"$UserIP ").await;
            let req = String::from_utf8_lossy(&req_bytes).into_owned();
            assert!(
                req.contains("Alice$$"),
                "expected batch $UserIP for Alice, got {req}"
            );
            socket
                .get_mut()
                .write_all(b"$UserIP Alice 8.8.8.8$$|")
                .await
                .unwrap();
            std::future::pending::<()>().await;
        });

        handle.connect_hub(&url, Vec::new()).await.unwrap();
        while !handle
            .snapshot()
            .hubs
            .first()
            .is_some_and(|h| h.users.iter().any(|u| u.nick == "Alice"))
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        handle.request_hub_user_ips(&url).await;
        while !handle.snapshot().hubs.first().is_some_and(|h| {
            h.users
                .iter()
                .any(|u| u.nick == "Alice" && u.ip == "8.8.8.8")
        }) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        handle.shutdown().await;
        fixture.abort();
    })
    .await
    .unwrap();
}

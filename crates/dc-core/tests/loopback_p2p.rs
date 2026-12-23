//! End-to-end loopback integration tests for `dc-core`:
//! 1. Mock ADC hub handshake + chat + `SUDP` encrypted search response roundtrip.
//! 2. P2P TLS (`ADCS`) `.xml.zst` filelist download + `ZST1` multi-block file transfer with `TTHL` verification.

use dc_core::ipfilter::IpFilter;
use dc_core::tls::TlsMaterial;
use dc_core::transfer::{TransferConfig, TransferManager};
use dc_core::{DcEngine, SearchQuery};
use dc_proto::{encode_base32, sudp_decrypt, AdcMessage, Pid};
use dc_storage::{AppPaths, ShareIndexer, Storage};
use parking_lot::RwLock;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, UdpSocket};

#[tokio::test]
async fn adc_loopback_hub_handshake_chat_and_sudp_search() {
    let dir = TempDir::new().unwrap();
    let share_dir = dir.path().join("share");
    std::fs::create_dir_all(&share_dir).unwrap();
    let sample_path = share_dir.join("rust_sample.bin");
    let sample_data = b"hello from loopback adc sudp search test!".to_vec();
    std::fs::write(&sample_path, &sample_data).unwrap();

    // Start mock ADC hub on 127.0.0.1:0
    let hub_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let hub_addr = hub_listener.local_addr().unwrap();

    // Prepare UDP socket to receive SUDP-encrypted URES
    let udp_rx = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let udp_port = udp_rx.local_addr().unwrap().port();
    let sudp_key = [0x5Au8; 16];
    let sudp_key_b32 = encode_base32(&sudp_key);

    let hub_task = tokio::spawn(async move {
        let (stream, _) = hub_listener.accept().await.unwrap();
        let (rd, mut wr) = stream.into_split();
        let mut lines = BufReader::new(rd).lines();

        // Client sends HSUP
        let sup = lines.next_line().await.unwrap().unwrap();
        assert!(sup.starts_with("HSUP "));
        wr.write_all(b"ISUP ADBAS0 ADBASE ADTIGR ADSUDP\n")
            .await
            .unwrap();
        wr.write_all(b"ISID AAAA\n").await.unwrap();
        wr.write_all(b"IINF NIMockHub\n").await.unwrap();

        // Client sends BINF
        let inf = lines.next_line().await.unwrap().unwrap();
        assert!(inf.starts_with("BINF AAAA "));

        // Announce mock requester BBBB with IP 127.0.0.1
        wr.write_all(
            b"BINF BBBB IDBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB NIRequester I4127.0.0.1\n",
        )
        .await
        .unwrap();

        // Send broadcast chat message
        wr.write_all(b"BMSG BBBB Welcome\\sto\\sloopback\n")
            .await
            .unwrap();

        // Send SUDP-enabled search request matching "rust_sample"
        let sch = format!("BSCH BBBB ANrust_sample TOtok1 U4{udp_port} KY{sudp_key_b32}\n");
        wr.write_all(sch.as_bytes()).await.unwrap();

        // Keep hub alive while client replies
        tokio::time::sleep(Duration::from_millis(500)).await;
    });

    // Configure DcEngine with allow_private_peers = true & enable_dht = false for test isolation
    let paths = AppPaths::discover(Some(dir.path()));
    paths.ensure_dirs().unwrap();
    let mut cfg = dc_storage::AppConfig::load_or_default(&paths.config_file);
    cfg.enable_dht = false;
    cfg.auto_update_geoip = false;
    cfg.allow_private_peers = true;
    cfg.tcp_port = 0;
    cfg.tls_port = 0;
    cfg.udp_port = 0;
    cfg.save(&paths.config_file).unwrap();

    let engine = DcEngine::start(paths).await.unwrap();
    let handle = engine.handle();
    handle
        .add_share_dir("Share", &share_dir.to_string_lossy())
        .unwrap();
    let indexer = ShareIndexer::new(handle.storage().clone());
    indexer.refresh_all(&[], None).unwrap();
    let expected_tth = handle
        .storage()
        .all_hashed_files()
        .unwrap()
        .first()
        .unwrap()
        .tth
        .clone();

    let hub_url = format!("adc://127.0.0.1:{}", hub_addr.port());
    handle.connect_hub(&hub_url, Vec::new()).await.unwrap();

    // Receive and decrypt URES over UDP
    let mut buf = vec![0u8; 4096];
    let (n, _) = tokio::time::timeout(Duration::from_secs(5), udp_rx.recv_from(&mut buf))
        .await
        .expect("timed out waiting for SUDP URES")
        .unwrap();
    let plain = sudp_decrypt(&sudp_key, &buf[..n]).unwrap();
    let line = String::from_utf8(plain).unwrap();
    let res_msg = AdcMessage::parse(&line).unwrap();
    assert_eq!(res_msg.get_named("TR"), Some(expected_tth.as_str()));
    assert_eq!(
        res_msg.get_named("SI"),
        Some(sample_data.len().to_string().as_str())
    );

    // Wait briefly so chat event is recorded in snapshot
    tokio::time::sleep(Duration::from_millis(100)).await;
    let snap = handle.snapshot();
    let hub_snap = snap.hubs.iter().find(|h| h.url == hub_url).unwrap();
    assert!(hub_snap.connected);
    assert!(hub_snap
        .messages
        .iter()
        .any(|m| m.text.contains("Welcome to loopback")));

    // Exercise search API cleanly
    handle
        .search(SearchQuery {
            text: "anything".into(),
            ..Default::default()
        })
        .await;

    handle.shutdown().await;
    let _ = hub_task.await;
}

#[tokio::test]
async fn p2p_tls_zst1_multiblock_transfer_and_filelist_roundtrip() {
    let dir_a = TempDir::new().unwrap();
    let dir_b = TempDir::new().unwrap();

    // Peer A: create a ~64 KiB file (64 base TTH blocks) and index it
    let share_a = dir_a.path().join("share");
    std::fs::create_dir_all(&share_a).unwrap();
    let src_file = share_a.join("payload_64k.bin");
    let original: Vec<u8> = (0..(64 * 1024 + 133))
        .map(|i| ((i * 31) % 251) as u8)
        .collect();
    std::fs::write(&src_file, &original).unwrap();

    let store_a = Storage::open_in_memory().unwrap();
    store_a
        .add_share_root("default", "TestShare", &share_a.to_string_lossy())
        .unwrap();
    let idx_a = Arc::new(ShareIndexer::new(store_a.clone()));
    assert_eq!(idx_a.refresh_all(&[], None).unwrap(), 1);
    let rec_a = store_a
        .all_hashed_files()
        .unwrap()
        .into_iter()
        .next()
        .unwrap();

    let tls_a = TlsMaterial::load_or_generate(&dir_a.path().join("certs")).unwrap();
    let keyprint_a = tls_a.keyprint.clone();
    let mgr_a = TransferManager::new(TransferConfig {
        my_cid: Pid::generate().to_cid(),
        nick: "PeerA".into(),
        storage: store_a.clone(),
        indexer: idx_a,
        tls: tls_a,
        ip_filter: Arc::new(RwLock::new(IpFilter::new())),
        filelists_dir: dir_a.path().join("filelists"),
        tcp_port: 0,
        tls_port: 0,
        max_connections: 32,
        max_download_kibs: 0,
        max_upload_kibs: 0,
    });
    let (_, tls_port) = mgr_a.start_listeners("127.0.0.1").await;
    let peer_a_addr: SocketAddr = format!("127.0.0.1:{}", tls_port.unwrap()).parse().unwrap();

    // Peer B setup
    let store_b = Storage::open_in_memory().unwrap();
    let idx_b = Arc::new(ShareIndexer::new(store_b.clone()));
    let tls_b = TlsMaterial::load_or_generate(&dir_b.path().join("certs")).unwrap();
    let mgr_b = TransferManager::new(TransferConfig {
        my_cid: Pid::generate().to_cid(),
        nick: "PeerB".into(),
        storage: store_b.clone(),
        indexer: idx_b,
        tls: tls_b,
        ip_filter: Arc::new(RwLock::new(IpFilter::new())),
        filelists_dir: dir_b.path().join("filelists"),
        tcp_port: 0,
        tls_port: 0,
        max_connections: 32,
        max_download_kibs: 0,
        max_upload_kibs: 0,
    });

    // 1. Download Peer A's .xml.zst filelist over TLS (with KEYP pinning!)
    let list = mgr_b
        .download_filelist_from_adc_peer(peer_a_addr, true, Some(keyprint_a.clone()), "PeerA")
        .await
        .unwrap();
    assert_eq!(list.total_files(), 1);
    assert_eq!(list.dirs[0].files[0].tth, rec_a.tth);

    // 2. Download the 64 KiB file over TLS with ZST1 compression + TTHL leaf verification
    let target_path = dir_b.path().join("downloads").join("payload_64k.bin");
    let temp_path = dir_b
        .path()
        .join("incomplete")
        .join("payload_64k.bin.dctmp");
    mgr_b
        .download_from_adc_peer(
            peer_a_addr,
            true,
            Some(keyprint_a),
            &rec_a.tth,
            rec_a.size,
            &target_path,
            &temp_path,
            "PeerA",
            true,
        )
        .await
        .unwrap();

    let downloaded = std::fs::read(&target_path).unwrap();
    assert_eq!(downloaded, original);
    assert_eq!(store_b.list_finished_transfers(10).unwrap().len(), 1);
    assert_eq!(store_a.list_finished_transfers(10).unwrap().len(), 1);
}

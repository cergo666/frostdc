use dc_core::{DcEngine, SearchQuery};
use dc_proto::merkle::hash_bytes_parallel;
use dc_proto::{
    adc_gpa_password_hash, encode_base32, sudp_encrypt, AdcCommand, AdcMessage, AdcType, HashBloom,
    Pid, TthValue,
};
use dc_storage::{
    AppConfig, AppPaths, DirectoryNode, FavoriteHub, FileListFormat, IncomingMode, ShareIndexer,
};
use std::io::Write;
use std::str::FromStr;
use std::time::Duration;
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, UdpSocket};

async fn start_engine(active: bool) -> (TempDir, DcEngine) {
    let dir = TempDir::new().unwrap();
    let paths = AppPaths::discover(Some(dir.path()));
    paths.ensure_dirs().unwrap();
    let cfg = AppConfig {
        nick: "AdcTester".into(),
        download_dir: dir.path().join("download").to_string_lossy().into_owned(),
        incomplete_dir: dir.path().join("incomplete").to_string_lossy().into_owned(),
        incoming_mode: if active {
            IncomingMode::Direct
        } else {
            IncomingMode::Passive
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
    let engine = DcEngine::start(paths).await.unwrap();
    (dir, engine)
}

#[tokio::test]
async fn adc_gpa_auth_zlif_stream_chat_and_nick_change() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let (_dir, engine) = start_engine(false).await;
        let handle = engine.handle();

        let hub = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("adc://{}", hub.local_addr().unwrap());

        handle
            .add_favorite_hub(FavoriteHub {
                name: "Auth Hub".into(),
                address: url.clone(),
                nick: "AdcTester".into(),
                password: "hub-secret-password".into(),
                encoding: "UTF-8".into(),
                ..Default::default()
            })
            .unwrap();

        let random_b32 = encode_base32(&[0x10, 0x20, 0x30, 0x40, 0x50]);
        let expected_hash = adc_gpa_password_hash("hub-secret-password", &random_b32).unwrap();

        let fixture = tokio::spawn(async move {
            let (stream, _) = hub.accept().await.unwrap();
            let (rd, mut wr) = stream.into_split();
            let mut lines = BufReader::new(rd).lines();

            let sup = lines.next_line().await.unwrap().unwrap();
            assert!(sup.starts_with("HSUP "));
            assert!(sup.contains("ADZLIF"));
            assert!(sup.contains("ADSEGA"));

            wr.write_all(b"ISUP ADBAS0 ADBASE ADTIGR ADZLIF ADFAIL\n")
                .await
                .unwrap();
            wr.write_all(format!("IGPA {random_b32}\n").as_bytes())
                .await
                .unwrap();

            let pas = lines.next_line().await.unwrap().unwrap();
            assert_eq!(pas, format!("HPAS {expected_hash}"));

            // Switch to ZLIF zlib stream after IZON
            let zlif_payload = concat!(
                "ISID AAAA\n",
                "IINF NIZlifHub DEWelcome\\sTopic FOadc://127.0.0.1:19999\n",
                "IMSG System\\sNotice\n",
                "BINF BBBB IDBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB NIPeerBot CT1\n",
                "BMSG BBBB waves ME1\n",
            );
            let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::fast());
            enc.write_all(zlif_payload.as_bytes()).unwrap();
            let compressed = enc.finish().unwrap();

            wr.write_all(b"IZON\n").await.unwrap();
            wr.write_all(&compressed).await.unwrap();

            // Expect client BINF AAAA
            let binf = lines.next_line().await.unwrap().unwrap();
            assert!(binf.starts_with("BINF AAAA "));
            assert!(binf.contains("NIAdcTester"));

            // Expect nick change BINF
            let nick_binf = lines.next_line().await.unwrap().unwrap();
            assert_eq!(nick_binf, "BINF AAAA NINewAdcNick");

            // Send fatal error ISTA 243 -> client should disconnect cleanly
            wr.write_all(b"ISTA 243 Invalid\\spassword\n")
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
        });

        handle.connect_hub(&url, Vec::new()).await.unwrap();
        while !handle
            .snapshot()
            .hubs
            .first()
            .is_some_and(|h| h.connected && h.users.iter().any(|u| u.nick == "PeerBot"))
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        handle
            .send_hub_message(&url, "/nick NewAdcNick")
            .await
            .unwrap();

        while !handle.snapshot().hubs.first().is_some_and(|h| {
            h.name == "ZlifHub"
                && h.messages.iter().any(|m| m.text == "/me waves")
                && h.messages
                    .iter()
                    .any(|m| m.from == "Hub" && m.text == "System Notice")
        }) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        while handle.snapshot().hubs.first().is_some_and(|h| h.connected) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        fixture.await.unwrap();
        handle.shutdown().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn adc_redirect_preserves_password_isolation() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let (_dir, engine) = start_engine(false).await;
        let handle = engine.handle();

        let hub1 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let hub2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url1 = format!("adc://{}", hub1.local_addr().unwrap());
        let url2 = format!("adc://{}", hub2.local_addr().unwrap());

        handle
            .add_favorite_hub(FavoriteHub {
                name: "Hub1".into(),
                address: url1.clone(),
                nick: "AdcTester".into(),
                password: "secret-only-for-hub1".into(),
                encoding: "UTF-8".into(),
                ..Default::default()
            })
            .unwrap();

        let rd_url = url2.clone();
        let h1_task = tokio::spawn(async move {
            let (stream, _) = hub1.accept().await.unwrap();
            let (rd, mut wr) = stream.into_split();
            let mut lines = BufReader::new(rd).lines();
            let _sup = lines.next_line().await.unwrap().unwrap();
            wr.write_all(format!("ISTA 100 Redirect RD{rd_url}\n").as_bytes())
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
        });

        let h2_task = tokio::spawn(async move {
            let (stream, _) = hub2.accept().await.unwrap();
            let (rd, mut wr) = stream.into_split();
            let mut lines = BufReader::new(rd).lines();
            let _sup = lines.next_line().await.unwrap().unwrap();
            let random_b32 = encode_base32(&[1, 2, 3, 4]);
            wr.write_all(format!("IGPA {random_b32}\n").as_bytes())
                .await
                .unwrap();
            // Client must NOT send HPAS with hub1's password; it should disconnect.
            let next = lines.next_line().await.unwrap();
            assert!(
                next.is_none(),
                "client leaked HPAS to redirect hub: {next:?}"
            );
        });

        handle.connect_hub(&url1, Vec::new()).await.unwrap();
        h1_task.await.unwrap();
        h2_task.await.unwrap();
        handle.shutdown().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn adc_bloom_filter_and_search_filters() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let (dir, engine) = start_engine(false).await;
        let handle = engine.handle();
        let share_dir = dir.path().join("share");
        std::fs::create_dir_all(&share_dir).unwrap();
        let doc_path = share_dir.join("notes.txt");
        let skip_path = share_dir.join("skip_notes.txt");
        std::fs::write(&doc_path, b"important document content").unwrap();
        std::fs::write(&skip_path, b"excluded document content").unwrap();

        handle
            .add_share_dir("Docs", &share_dir.to_string_lossy())
            .unwrap();
        ShareIndexer::new(handle.storage().clone())
            .refresh_all(&[], None)
            .unwrap();
        let doc_tth = handle
            .storage()
            .all_hashed_files()
            .unwrap()
            .into_iter()
            .find(|f| f.path.ends_with("notes.txt") && !f.path.ends_with("skip_notes.txt"))
            .unwrap()
            .tth;

        let hub = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("adc://{}", hub.local_addr().unwrap());

        let fixture = tokio::spawn(async move {
            let (stream, _) = hub.accept().await.unwrap();
            let (rd, mut wr) = stream.into_split();
            let mut reader = BufReader::new(rd);

            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            assert!(line.starts_with("HSUP "));
            wr.write_all(b"ISUP ADBAS0 ADBASE ADTIGR ADBLOM ADSEGA\n")
                .await
                .unwrap();
            wr.write_all(b"ISID AAAA\n").await.unwrap();

            line.clear();
            reader.read_line(&mut line).await.unwrap();
            assert!(line.starts_with("BINF AAAA "));

            // 1. Test BLOM
            wr.write_all(b"IGET blom / 0 64 BK3 BH16\n").await.unwrap();
            line.clear();
            reader.read_line(&mut line).await.unwrap();
            assert_eq!(line.trim_end(), "HSND blom / 0 64");
            let mut raw_bloom = vec![0u8; 64];
            reader.read_exact(&mut raw_bloom).await.unwrap();
            let bloom = HashBloom::from_bytes(raw_bloom, 3, 16);
            assert!(bloom.may_contain(&TthValue::from_str(&doc_tth).unwrap()));

            // 2. Test SEGA (GR4 = document) + NO exclude filter
            wr.write_all(b"BINF BBBB IDBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB NISearcher\n")
                .await
                .unwrap();
            wr.write_all(b"BSCH BBBB GR4 NOskip TOtok_sega\n")
                .await
                .unwrap();

            line.clear();
            reader.read_line(&mut line).await.unwrap();
            let dres = AdcMessage::parse(&line).unwrap();
            assert_eq!(dres.command, AdcCommand::Res);
            assert_eq!(dres.get_named("FN"), Some("notes.txt"));
            assert_eq!(dres.get_named("TO"), Some("tok_sega"));
            tokio::time::sleep(Duration::from_millis(100)).await;
        });

        handle.connect_hub(&url, Vec::new()).await.unwrap();
        fixture.await.unwrap();
        handle.shutdown().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn adc_active_sudp_search_and_passive_fsch() {
    tokio::time::timeout(Duration::from_secs(10), async {
        // Active client: sends BSCH with KY and receives SUDP-encrypted URES
        let (_dir, engine) = start_engine(true).await;
        let handle = engine.handle();
        let hub = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("adc://{}", hub.local_addr().unwrap());
        let peer_cid = Pid::generate().to_cid().to_base32();
        let peer_cid_res = peer_cid.clone();
        let file_tth = hash_bytes_parallel(b"sudp payload").root.to_base32();
        let file_tth_res = file_tth.clone();

        let fixture = tokio::spawn(async move {
            let (stream, _) = hub.accept().await.unwrap();
            let (rd, mut wr) = stream.into_split();
            let mut lines = BufReader::new(rd).lines();
            let _sup = lines.next_line().await.unwrap().unwrap();
            wr.write_all(b"ISUP ADBAS0 ADBASE ADTIGR ADSUDP\n")
                .await
                .unwrap();
            wr.write_all(b"ISID AAAA\n").await.unwrap();
            let binf = AdcMessage::parse(&lines.next_line().await.unwrap().unwrap()).unwrap();
            let udp_port: u16 = binf.get_named("U4").unwrap().parse().unwrap();

            let sch_line = lines.next_line().await.unwrap().unwrap();
            let sch = AdcMessage::parse(&sch_line).unwrap();
            assert_eq!(sch.msg_type, AdcType::Broadcast);
            assert_eq!(sch.command, AdcCommand::Sch);
            let token = sch.get_named("TO").unwrap();
            let key_b32 = sch.get_named("KY").unwrap();
            let key: [u8; 16] = dc_proto::decode_base32(key_b32)
                .unwrap()
                .try_into()
                .unwrap();

            let mut ures = AdcMessage::new(AdcType::Udp, AdcCommand::Res);
            ures.add_param(&peer_cid_res);
            ures.add_named("FN", "Movies/clip.mkv");
            ures.add_named("SI", "12345");
            ures.add_named("SL", "2");
            ures.add_named("TR", &file_tth_res);
            ures.add_named("TO", token);

            let encrypted = sudp_encrypt(&key, ures.to_wire().as_bytes());
            let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
            udp.send_to(&encrypted, ("127.0.0.1", udp_port))
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(200)).await;
        });

        handle.connect_hub(&url, Vec::new()).await.unwrap();
        while !handle.snapshot().hubs.first().is_some_and(|h| h.connected) {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        handle
            .search_on_hub(
                SearchQuery {
                    text: "clip".into(),
                    ..Default::default()
                },
                Some(&url),
            )
            .await;

        while !handle
            .snapshot()
            .search_results
            .iter()
            .any(|r| r.file_name == "clip.mkv" && r.tth.as_deref() == Some(&file_tth))
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        fixture.await.unwrap();
        handle.shutdown().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn adc_active_dctm_filelist_gfi_and_queued_download() {
    tokio::time::timeout(Duration::from_secs(12), async {
        let (dir, engine) = start_engine(true).await;
        let handle = engine.handle();

        // Share a file so peer can test CGFI on us via incoming DRCM -> DCTM
        let share_dir = dir.path().join("share");
        std::fs::create_dir_all(&share_dir).unwrap();
        std::fs::write(share_dir.join("shared.bin"), b"shared-adc-data").unwrap();
        handle
            .add_share_dir("Share", &share_dir.to_string_lossy())
            .unwrap();
        ShareIndexer::new(handle.storage().clone())
            .refresh_all(&[], None)
            .unwrap();
        let shared_tth = handle
            .storage()
            .all_hashed_files()
            .unwrap()
            .first()
            .unwrap()
            .tth
            .clone();

        // Payload that peer will serve to our download queue
        let dl_payload = b"ADC queued file payload verified by TTH!".to_vec();
        let dl_tree = hash_bytes_parallel(&dl_payload);
        let dl_tth = dl_tree.root.to_base32();
        let dl_leaves = dl_tree.leaf_bytes();
        let dl_size = dl_payload.len() as u64;

        let peer_cid = Pid::generate().to_cid().to_base32();
        let mut peer_list = DirectoryNode::new("/");
        peer_list.dirs.push(DirectoryNode::new("AdcSampleDir"));
        let peer_list_bytes = peer_list.encode(&peer_cid, FileListFormat::Bz2).unwrap();

        let hub = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("adc://{}", hub.local_addr().unwrap());

        let peer_cid_hub = peer_cid.clone();
        let dl_tth_hub = dl_tth.clone();
        let shared_tth_hub = shared_tth.clone();
        let dl_payload_hub = dl_payload.clone();
        let fixture = tokio::spawn(async move {
            let (stream, _) = hub.accept().await.unwrap();
            let (rd, mut wr) = stream.into_split();
            let mut lines = BufReader::new(rd).lines();

            let _sup = lines.next_line().await.unwrap().unwrap();
            wr.write_all(b"ISUP ADBAS0 ADBASE ADTIGR\n").await.unwrap();
            wr.write_all(b"ISID AAAA\n").await.unwrap();
            let _binf = lines.next_line().await.unwrap().unwrap();

            // Announce Peer BBBB
            wr.write_all(
                format!("BINF BBBB ID{peer_cid_hub} NIPeer I4127.0.0.1 SUTCP4\n").as_bytes(),
            )
            .await
            .unwrap();

            // 1. Peer sends DRCM to us -> we reply DCTM -> peer connects and runs CGFI
            wr.write_all(b"DRCM BBBB AAAA ADC/1.0 gfi_tok\n")
                .await
                .unwrap();
            let dctm_gfi = AdcMessage::parse(&lines.next_line().await.unwrap().unwrap()).unwrap();
            assert_eq!(dctm_gfi.command, AdcCommand::Ctm);
            let our_port: u16 = dctm_gfi.params[1].parse().unwrap();

            let mut gfi_stream = BufReader::new(
                tokio::net::TcpStream::connect(("127.0.0.1", our_port))
                    .await
                    .unwrap(),
            );
            gfi_stream
                .get_mut()
                .write_all(b"CSUP ADBAS0 ADBASE ADTIGR\n")
                .await
                .unwrap();
            let mut resp = String::new();
            gfi_stream.read_line(&mut resp).await.unwrap();
            assert!(resp.starts_with("CSUP "));
            resp.clear();
            gfi_stream.read_line(&mut resp).await.unwrap(); // CINF
            gfi_stream
                .get_mut()
                .write_all(format!("CGFI file TTH/{shared_tth_hub} 0 -1\n").as_bytes())
                .await
                .unwrap();
            resp.clear();
            gfi_stream.read_line(&mut resp).await.unwrap();
            assert_eq!(
                resp.trim_end(),
                format!("CSND file TTH/{shared_tth_hub} 0 15")
            );
            gfi_stream
                .get_mut()
                .write_all(b"CGFI file TTH/AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA 0 -1\n")
                .await
                .unwrap();
            resp.clear();
            gfi_stream.read_line(&mut resp).await.unwrap();
            assert!(resp.starts_with("CSTA 251 "));
            drop(gfi_stream);

            // 2. Client fetches peer filelist via active DCTM
            let dctm_list = AdcMessage::parse(&lines.next_line().await.unwrap().unwrap()).unwrap();
            assert_eq!(dctm_list.command, AdcCommand::Ctm);
            let port_list: u16 = dctm_list.params[1].parse().unwrap();
            let tok_list = &dctm_list.params[2];
            let mut s_list = BufReader::new(
                tokio::net::TcpStream::connect(("127.0.0.1", port_list))
                    .await
                    .unwrap(),
            );
            s_list
                .get_mut()
                .write_all(b"CSUP ADBAS0 ADBASE ADTIGR\n")
                .await
                .unwrap();
            let mut l = String::new();
            s_list.read_line(&mut l).await.unwrap();
            l.clear();
            s_list.read_line(&mut l).await.unwrap();
            s_list
                .get_mut()
                .write_all(format!("CINF ID{peer_cid_hub} TO{tok_list}\n").as_bytes())
                .await
                .unwrap();
            l.clear();
            s_list.read_line(&mut l).await.unwrap();
            assert_eq!(l.trim_end(), "CGET file files.xml.bz2 0 -1");
            s_list
                .get_mut()
                .write_all(
                    format!("CSND file files.xml.bz2 0 {}\n", peer_list_bytes.len()).as_bytes(),
                )
                .await
                .unwrap();
            s_list.get_mut().write_all(&peer_list_bytes).await.unwrap();
            drop(s_list);

            // 3. Emit DRES search result so client records source and downloads queued file
            wr.write_all(
                format!("DRES BBBB AAAA FNqueued.bin SI{dl_size} SL2 TR{dl_tth_hub} TOqtok\n")
                    .as_bytes(),
            )
            .await
            .unwrap();

            let dctm_dl = AdcMessage::parse(&lines.next_line().await.unwrap().unwrap()).unwrap();
            assert_eq!(dctm_dl.command, AdcCommand::Ctm);
            let port_dl: u16 = dctm_dl.params[1].parse().unwrap();
            let tok_dl = &dctm_dl.params[2];
            let mut s_dl = BufReader::new(
                tokio::net::TcpStream::connect(("127.0.0.1", port_dl))
                    .await
                    .unwrap(),
            );
            s_dl.get_mut()
                .write_all(b"CSUP ADBAS0 ADBASE ADTIGR\n")
                .await
                .unwrap();
            l.clear();
            s_dl.read_line(&mut l).await.unwrap();
            l.clear();
            s_dl.read_line(&mut l).await.unwrap();
            s_dl.get_mut()
                .write_all(format!("CINF ID{peer_cid_hub} TO{tok_dl}\n").as_bytes())
                .await
                .unwrap();

            // Serve TTHL
            l.clear();
            s_dl.read_line(&mut l).await.unwrap();
            assert_eq!(l.trim_end(), format!("CGET tthl TTH/{dl_tth_hub} 0 -1"));
            s_dl.get_mut()
                .write_all(format!("CSND tthl TTH/{dl_tth_hub} 0 {}\n", dl_leaves.len()).as_bytes())
                .await
                .unwrap();
            s_dl.get_mut().write_all(&dl_leaves).await.unwrap();

            // Serve file
            l.clear();
            s_dl.read_line(&mut l).await.unwrap();
            assert_eq!(
                l.trim_end(),
                format!("CGET file TTH/{dl_tth_hub} 0 {dl_size}")
            );
            s_dl.get_mut()
                .write_all(format!("CSND file TTH/{dl_tth_hub} 0 {dl_size}\n").as_bytes())
                .await
                .unwrap();
            s_dl.get_mut().write_all(&dl_payload_hub).await.unwrap();
            tokio::time::sleep(Duration::from_millis(100)).await;
        });

        handle.connect_hub(&url, Vec::new()).await.unwrap();
        while !handle
            .snapshot()
            .hubs
            .first()
            .is_some_and(|h| h.connected && h.users.iter().any(|u| u.nick == "Peer"))
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }

        // Wait for Peer DRCM -> DCTM -> CGFI to complete, then fetch filelist
        tokio::time::sleep(Duration::from_millis(100)).await;
        handle.fetch_peer_filelist(&url, "Peer").await.unwrap();
        assert_eq!(handle.loaded_filelists()[0].1.dirs[0].name, "AdcSampleDir");

        // Wait for DRES search result, then enqueue the file
        while !handle
            .snapshot()
            .search_results
            .iter()
            .any(|r| r.file_name == "queued.bin")
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        let target = dir.path().join("download").join("queued.bin");
        handle
            .add_queue_item_in(&dl_tth, "queued.bin", dl_size, &dir.path().join("download"))
            .unwrap();

        while !target.exists() {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(std::fs::read(&target).unwrap(), dl_payload);

        fixture.await.unwrap();
        handle.shutdown().await;
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn adc_away_status_and_pfsr_source_recording() {
    tokio::time::timeout(Duration::from_secs(10), async {
        let (_dir, engine) = start_engine(false).await;
        let handle = engine.handle();
        let hub = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("adc://{}", hub.local_addr().unwrap());
        let psr_tth = hash_bytes_parallel(b"pfsr sample").root.to_base32();
        let psr_tth_hub = psr_tth.clone();

        let fixture = tokio::spawn(async move {
            let (stream, _) = hub.accept().await.unwrap();
            let (rd, mut wr) = stream.into_split();
            let mut lines = BufReader::new(rd).lines();

            let _sup = lines.next_line().await.unwrap().unwrap();
            wr.write_all(b"ISUP ADBAS0 ADBASE ADTIGR ADPFSR\n")
                .await
                .unwrap();
            wr.write_all(b"ISID AAAA\n").await.unwrap();
            let _binf = lines.next_line().await.unwrap().unwrap();
            wr.write_all(b"BINF BBBB IDBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB NIPeer\n")
                .await
                .unwrap();

            let aw_binf = lines.next_line().await.unwrap().unwrap();
            assert_eq!(aw_binf, "BINF AAAA AW1");

            wr.write_all(b"DMSG BBBB AAAA hello PMBBBB\n")
                .await
                .unwrap();
            let auto_reply = lines.next_line().await.unwrap().unwrap();
            assert!(auto_reply.starts_with("DMSG AAAA BBBB Busy\\sright\\snow"));

            wr.write_all(format!("DPSR BBBB AAAA TR{psr_tth_hub} SI512\n").as_bytes())
                .await
                .unwrap();
            tokio::time::sleep(Duration::from_millis(150)).await;
        });

        handle.connect_hub(&url, Vec::new()).await.unwrap();
        while !handle
            .snapshot()
            .hubs
            .first()
            .is_some_and(|h| h.connected && h.users.iter().any(|u| u.nick == "Peer"))
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        handle
            .set_away(true, "Busy right now".into())
            .await
            .unwrap();

        while !handle
            .snapshot()
            .search_results
            .iter()
            .any(|r| r.tth.as_deref() == Some(&psr_tth))
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        fixture.await.unwrap();
        handle.shutdown().await;
    })
    .await
    .unwrap();
}

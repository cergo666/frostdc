use dc_core::DcEngine;
use dc_storage::{AppConfig, AppPaths};
use std::time::Duration;

fn download_fixture(name: &str, size: u64) -> bool {
    let name = name.to_ascii_lowercase();
    (1..=1024 * 1024).contains(&size)
        && (matches!(
            name.as_str(),
            "sha256sums" | "sha256sums.txt" | "gpl-3.0.txt" | "gpl-2.0.txt"
        ) || (name.starts_with("ubuntu-") && name.ends_with(".iso.torrent")))
}

#[tokio::test]
#[ignore = "connects to public hubs configured via FROSTDC_LIVE_HUBS"]
async fn public_login() {
    if let Ok(source) = std::env::var("FROSTDC_LIVE_CATALOG") {
        let (entries, errors) = dc_core::hublist::fetch_hublists(&[source]).await;
        println!(
            "Catalog: {} entries, {} with encoding, {} with TLS address",
            entries.len(),
            entries
                .iter()
                .filter(|entry| !entry.encoding.is_empty())
                .count(),
            entries
                .iter()
                .filter(|entry| !entry.secure_address.is_empty())
                .count()
        );
        assert!(!entries.is_empty(), "{errors:?}");
    }
    let endpoints = std::env::var("FROSTDC_LIVE_HUBS").expect("set FROSTDC_LIVE_HUBS");
    let folder = tempfile::tempdir().unwrap();
    let paths = AppPaths::discover(Some(folder.path()));
    paths.ensure_dirs().unwrap();
    let config = AppConfig {
        nick: format!("FrostDC-{}", std::process::id()),
        description: "FrostDC".into(),
        download_dir: folder
            .path()
            .join("download")
            .to_string_lossy()
            .into_owned(),
        incomplete_dir: folder
            .path()
            .join("incomplete")
            .to_string_lossy()
            .into_owned(),
        enable_dht: false,
        tcp_port: 0,
        tls_port: 0,
        udp_port: 0,
        auto_update_geoip: false,
        ..Default::default()
    };
    config.save(&paths.config_file).unwrap();
    let engine = DcEngine::start(paths).await.unwrap();
    let handle = engine.handle();
    for url in endpoints.split_whitespace() {
        handle.connect_hub(url, vec![]).await.unwrap();
    }
    tokio::time::sleep(Duration::from_secs(16)).await;
    let snapshot = handle.snapshot();
    for hub in &snapshot.hubs {
        println!(
            "{} | {} | users={} | avatar announcements={} | Avatar={} | TLS={} | hub image={}",
            hub.url,
            hub.status,
            hub.users.len(),
            hub.users
                .iter()
                .filter(|u| !u.avatar_tth.is_empty())
                .count(),
            hub.avatar_extension,
            hub.nmdc_tls,
            !hub.image_url.is_empty()
        );
        if !hub.connected {
            for event in hub.diagnostics.iter().rev().take(6).rev() {
                println!("{} | диагностика: {event}", hub.url);
            }
        }
        for msg in hub
            .messages
            .iter()
            .filter(|m| m.text.contains("description tag"))
        {
            println!("Hub response: {}", msg.text);
        }
    }
    for hub in snapshot.hubs.iter().filter(|hub| !hub.image_url.is_empty()) {
        let origin = reqwest::Url::parse(&hub.image_url)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned));
        println!(
            "{} | hub image host={}",
            hub.url,
            origin.as_deref().unwrap_or("?")
        );
        match handle.fetch_hub_image(&hub.image_url).await {
            Ok(bytes) => println!("{} | hub image downloaded ({} bytes)", hub.url, bytes.len()),
            Err(error) => println!("{} | hub image: {error}", hub.url),
        }
    }
    let check_filelists = std::env::var_os("FROSTDC_LIVE_FILELISTS").is_some();
    let check_downloads = std::env::var_os("FROSTDC_LIVE_DOWNLOADS").is_some();
    if check_filelists || check_downloads {
        for hub in snapshot.hubs.iter().filter(|hub| hub.connected) {
            handle
                .search_on_hub(
                    dc_core::SearchQuery {
                        text: "ubuntu".into(),
                        ..Default::default()
                    },
                    Some(&hub.url),
                )
                .await;
        }
        tokio::time::sleep(Duration::from_secs(8)).await;
    }
    let results = handle.snapshot().search_results;
    let mut missing = Vec::new();
    let mut peer_lists = std::collections::HashMap::new();
    if check_filelists {
        let probes = snapshot
            .hubs
            .iter()
            .filter(|hub| hub.connected)
            .map(|hub| {
                let mut candidates: Vec<_> = hub
                    .users
                    .iter()
                    .filter(|u| {
                        u.tcp_active == Some(true) && !u.is_bot && u.slots > 0 && u.share_bytes > 0
                    })
                    .collect();
                candidates.sort_by_key(|u| {
                    (
                        u.ip.is_empty(),
                        !(2..=32).contains(&u.slots),
                        std::cmp::Reverse(u.share_bytes),
                    )
                });
                let mut seen = std::collections::HashSet::new();
                let candidates = results
                    .iter()
                    .filter(|result| result.hub_url == hub.url && result.free_slots > 0)
                    .map(|result| result.nick.clone())
                    .chain(candidates.into_iter().map(|user| user.nick.clone()))
                    .filter(|nick| seen.insert(nick.clone()))
                    .take(5)
                    .collect::<Vec<_>>();
                let (handle, url) = (handle.clone(), hub.url.clone());
                tokio::spawn(async move {
                    for nick in candidates {
                        let outcome = tokio::time::timeout(
                            Duration::from_secs(12),
                            handle.fetch_peer_filelist(&url, &nick),
                        )
                        .await;
                        match outcome {
                            Ok(Ok(list)) => {
                                println!("{url} | файллист получен");
                                return (url, Some(list));
                            }
                            Ok(Err(error)) => println!("{url} | файллист: {error}"),
                            Err(_) => println!("{url} | участник не ответил за 12 секунд"),
                        }
                    }
                    (url, None)
                })
            })
            .collect::<Vec<_>>();
        for probe in probes {
            let (url, list) = probe.await.unwrap();
            if let Some(list) = list {
                peer_lists.insert(url, list);
            } else {
                missing.push(format!("{url} · файллист"));
            }
        }
    }
    if check_downloads {
        let loaded = handle.loaded_filelists();
        for hub in snapshot.hubs.iter().filter(|hub| hub.connected) {
            let mut candidates: Vec<_> = results
                .iter()
                .filter(|result| {
                    result.hub_url == hub.url
                        && !result.is_dir
                        && result.tth.is_some()
                        && download_fixture(&result.file_name, result.size)
                })
                .collect();
            candidates.sort_by_key(|result| (result.free_slots == 0, result.size));

            let mut from_filelist = Vec::new();
            if let Some(label) = peer_lists.get(&hub.url) {
                if let Some((_, root)) = loaded.iter().find(|(name, _)| name == label) {
                    let mut dirs = vec![root];
                    while let Some(dir) = dirs.pop() {
                        from_filelist.extend(
                            dir.files
                                .iter()
                                .filter(|file| {
                                    download_fixture(&file.name, file.size)
                                        && file.tth.parse::<dc_proto::TthValue>().is_ok()
                                })
                                .map(|file| (Some(label.as_str()), file.tth.as_str(), file.size)),
                        );
                        dirs.extend(dir.dirs.iter());
                    }
                }
            }
            from_filelist.sort_by_key(|(_, _, size)| *size);
            let candidates = from_filelist.into_iter().take(1).chain(
                candidates
                    .into_iter()
                    .filter_map(|result| Some((None, result.tth.as_deref()?, result.size))),
            );
            let mut attempted = std::collections::HashSet::new();
            let mut downloaded = false;
            for (list, hash, size) in candidates {
                if !attempted.insert(hash) {
                    continue;
                }
                let name = format!("{hash}.fixture");
                if let Some(list) = list {
                    handle
                        .queue_filelist_entry(list, hash, &name, size, None)
                        .unwrap();
                } else {
                    handle.add_queue_item(hash, &name, size).unwrap();
                }
                let file = folder.path().join("download").join(name);
                let completed = tokio::time::timeout(Duration::from_secs(40), async {
                    loop {
                        if file.exists()
                            && handle.finished_transfers(10).iter().any(|entry| {
                                entry.tth.as_deref() == Some(hash)
                                    && entry.hub_url.as_deref() == Some(hub.url.as_str())
                            })
                        {
                            break;
                        }
                        tokio::time::sleep(Duration::from_millis(200)).await;
                    }
                })
                .await
                .is_ok();
                if completed {
                    println!("{} | очередь: файл получен, TTH проверен", hub.url);
                    downloaded = true;
                    break;
                }
                let _ = handle.remove_queue_item(hash);
                println!(
                    "{} | очередь: контрольный файл не получен ({size} байт)",
                    hub.url
                );
                if attempted.len() >= 2 {
                    break;
                }
            }
            if !downloaded {
                missing.push(format!("{} · очередь", hub.url));
                if !attempted.is_empty() {
                    if let Some(current) = handle
                        .snapshot()
                        .hubs
                        .into_iter()
                        .find(|h| h.url == hub.url)
                    {
                        for event in current.diagnostics.iter().rev().take(8).rev() {
                            println!("{} | диагностика очереди: {event}", hub.url);
                        }
                    }
                }
            }
            if attempted.is_empty() {
                println!(
                    "{} | очередь: не найден небольшой контрольный файл",
                    hub.url
                );
            }
        }
    }
    handle.shutdown().await;
    if !missing.is_empty() {
        println!("Передачи без подтверждения: {missing:?}");
        if std::env::var_os("FROSTDC_LIVE_REQUIRE_TRANSFERS").is_some() {
            panic!("Не все передачи подтверждены: {missing:?}");
        }
    }
    assert!(snapshot
        .hubs
        .iter()
        .all(|h| h.connected && !h.users.is_empty()));
}

#[tokio::test]
#[ignore = "requires two test hosts on different NATs and the same NMDC hub"]
async fn public_dual_nat_pair() {
    let url = std::env::var("FROSTDC_NAT_PAIR_HUB").expect("set FROSTDC_NAT_PAIR_HUB");
    let nick = std::env::var("FROSTDC_NAT_PAIR_NICK").expect("set FROSTDC_NAT_PAIR_NICK");
    let peer = std::env::var("FROSTDC_NAT_PAIR_PEER").expect("set FROSTDC_NAT_PAIR_PEER");
    let role = std::env::var("FROSTDC_NAT_PAIR_ROLE").expect("set FROSTDC_NAT_PAIR_ROLE");
    assert!(matches!(role.as_str(), "seed" | "receive"));
    assert_ne!(nick, peer);
    let temp = tempfile::tempdir().unwrap();
    let paths = AppPaths::discover(Some(temp.path()));
    paths.ensure_dirs().unwrap();
    let payload: Vec<_> = (0..256 * 1024).map(|i| (i / 71) as u8).collect();
    let tth = dc_proto::merkle::compute_subtree_root(&payload).to_base32();
    let download = temp.path().join("frost-nat-received.bin");
    AppConfig {
        nick,
        description: "FrostDC NAT interoperability fixture".into(),
        incoming_mode: dc_storage::IncomingMode::Passive,
        enable_dht: false,
        auto_update_geoip: false,
        tcp_port: 0,
        tls_port: 0,
        udp_port: 0,
        slots: 2,
        ..Default::default()
    }
    .save(&paths.config_file)
    .unwrap();
    let engine = DcEngine::start(paths).await.unwrap();
    let handle = engine.handle();
    let fixture_name = "frost-nat-controlled.bin";
    if role == "seed" {
        let share = temp.path().join("share");
        std::fs::create_dir(&share).unwrap();
        std::fs::write(share.join(fixture_name), &payload).unwrap();
        handle
            .add_share_dir("FrostNatFixture", share.to_str().unwrap())
            .unwrap();
        handle.refresh_share_async();
        tokio::time::timeout(Duration::from_secs(30), async {
            while handle.snapshot().share_bytes < payload.len() as u64 {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        })
        .await
        .expect("test file was not indexed");
    }
    handle.connect_hub(&url, Vec::new()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(120), async {
        while !handle.snapshot().hubs.iter().any(|hub| {
            hub.connected
                && hub
                    .users
                    .iter()
                    .any(|user| user.nick == peer && user.tcp_active == Some(false))
        }) {
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
    })
    .await
    .expect("other passive test client was not found");
    if role == "seed" {
        println!("NAT seed ready: {tth}");
        tokio::time::timeout(Duration::from_secs(120), async {
            while !handle.finished_transfers(20).iter().any(|entry| {
                entry.direction == "upload"
                    && entry.peer_nick.as_deref() == Some(peer.as_str())
                    && entry.tth.as_deref() == Some(tth.as_str())
            }) {
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        })
        .await
        .expect("test peer did not receive the fixture");
    } else {
        let label = handle
            .fetch_peer_filelist(&url, &peer)
            .await
            .expect("passive-to-passive filelist");
        let listed = handle.loaded_filelists().into_iter().any(|(name, tree)| {
            name == label
                && tree
                    .dirs
                    .iter()
                    .flat_map(|dir| &dir.files)
                    .any(|file| file.name == fixture_name && file.tth == tth)
        });
        assert!(listed, "filelist did not contain the expected fixture");
        handle
            .queue_filelist_entry(
                &label,
                &tth,
                download.file_name().unwrap().to_str().unwrap(),
                payload.len() as u64,
                Some(temp.path()),
            )
            .unwrap();
        tokio::time::timeout(Duration::from_secs(90), async {
            while !download.is_file() {
                tokio::time::sleep(Duration::from_millis(200)).await;
            }
        })
        .await
        .expect("queue transfer through NAT did not finish");
        assert_eq!(std::fs::read(&download).unwrap(), payload);
        let diagnostics = &handle.snapshot().hubs[0].diagnostics;
        assert!(
            diagnostics
                .iter()
                .any(|line| line.contains("NMDC NAT · передача")),
            "{diagnostics:?}"
        );
        println!("NAT filelist and queue transfer verified: {tth}");
    }
    handle.shutdown().await;
}

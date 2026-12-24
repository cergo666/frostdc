use dc_core::DcEngine;
use dc_storage::{AppConfig, AppPaths};
use std::time::Duration;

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
    let mut config = AppConfig::default();
    config.nick = format!("FrostDC-{}", std::process::id());
    config.description = "FrostDC".into();
    config.download_dir = folder
        .path()
        .join("download")
        .to_string_lossy()
        .into_owned();
    config.incomplete_dir = folder
        .path()
        .join("incomplete")
        .to_string_lossy()
        .into_owned();
    config.enable_dht = false;
    config.auto_update_geoip = false;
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
                            Ok(Ok(_)) => {
                                println!("{url} | файллист получен");
                                return (url, true);
                            }
                            Ok(Err(error)) => println!("{url} | файллист: {error}"),
                            Err(_) => println!("{url} | участник не ответил за 12 секунд"),
                        }
                    }
                    (url, false)
                })
            })
            .collect::<Vec<_>>();
        for probe in probes {
            let (url, passed) = probe.await.unwrap();
            if !passed {
                missing.push(format!("{url} · файллист"));
            }
        }
    }
    if check_downloads {
        for hub in snapshot.hubs.iter().filter(|hub| hub.connected) {
            let mut candidates: Vec<_> = results
                .iter()
                .filter(|result| {
                    let name = result.file_name.to_ascii_lowercase();
                    result.hub_url == hub.url
                        && !result.is_dir
                        && result.size > 0
                        && result.size <= 1024 * 1024
                        && result.tth.is_some()
                        && (name == "sha256sums"
                            || name == "sha256sums.txt"
                            || (name.starts_with("ubuntu-") && name.ends_with(".iso.torrent")))
                })
                .collect();
            candidates.sort_by_key(|result| (result.free_slots == 0, result.size));
            let mut attempted = std::collections::HashSet::new();
            let mut downloaded = false;
            for candidate in candidates {
                let hash = candidate.tth.as_deref().unwrap();
                if !attempted.insert(hash) {
                    continue;
                }
                let name = format!("{hash}.fixture");
                handle.add_queue_item(hash, &name, candidate.size).unwrap();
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
                    "{} | очередь: контрольный файл не получен ({} байт, {} свободных слотов)",
                    hub.url, candidate.size, candidate.free_slots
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
                    "{} | очередь: не найден небольшой контрольный файл Ubuntu",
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

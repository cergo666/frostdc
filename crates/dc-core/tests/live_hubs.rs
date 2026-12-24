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
    if std::env::var_os("FROSTDC_LIVE_FILELISTS").is_some() {
        let probes = snapshot
            .hubs
            .iter()
            .filter_map(|hub| {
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
                let candidates = candidates
                    .into_iter()
                    .take(3)
                    .map(|u| u.nick.clone())
                    .collect::<Vec<_>>();
                if candidates.is_empty() {
                    println!(
                        "{} | нет подходящих участников для проверки передачи",
                        hub.url
                    );
                    return None;
                }
                let (handle, url) = (handle.clone(), hub.url.clone());
                Some(tokio::spawn(async move {
                    for nick in candidates {
                        let outcome = tokio::time::timeout(
                            Duration::from_secs(12),
                            handle.fetch_peer_filelist(&url, &nick),
                        )
                        .await;
                        match outcome {
                            Ok(Ok(_)) => {
                                println!("{url} | файллист получен");
                                break;
                            }
                            Ok(Err(error)) => println!("{url} | файллист: {error}"),
                            Err(_) => println!("{url} | участник не ответил за 12 секунд"),
                        }
                    }
                }))
            })
            .collect::<Vec<_>>();
        for probe in probes {
            probe.await.unwrap();
        }
    }
    handle.shutdown().await;
    assert!(snapshot
        .hubs
        .iter()
        .all(|h| h.connected && !h.users.is_empty()));
}

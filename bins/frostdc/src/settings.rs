use crate::MainWindow;
use anyhow::{ensure, Result};
use dc_storage::{AppConfig, IncomingMode};

pub fn load(ui: &MainWindow, c: &AppConfig) {
    ui.set_fdcx_address(c.fdcx_address.clone().into());
    ui.set_fdcx_relay(c.fdcx_relay.clone().into());
    ui.set_nick(c.nick.clone().into());
    ui.set_away(c.away);
    ui.set_away_message(c.away_message.clone().into());
    ui.set_description(c.description.clone().into());
    ui.set_email(c.email.clone().into());
    ui.set_detect_encoding(
        c.detect_nmdc_encoding && c.default_nmdc_encoding.eq_ignore_ascii_case("UTF-8"),
    );
    ui.set_encoding(c.default_nmdc_encoding.clone().into());
    ui.set_download(c.download_dir.clone().into());
    ui.set_incomplete(c.incomplete_dir.clone().into());
    ui.set_slots(c.slots.to_string().into());
    ui.set_dl_limit(c.max_download_kibs.to_string().into());
    ui.set_ul_limit(c.max_upload_kibs.to_string().into());
    ui.set_auto_search(c.auto_search_alternatives);
    ui.set_alt_limit(c.alt_limit_enabled);
    ui.set_alt_start(c.alt_limit_start_hour.to_string().into());
    ui.set_alt_end(c.alt_limit_end_hour.to_string().into());
    ui.set_alt_dl(c.alt_download_kibs.to_string().into());
    ui.set_alt_ul(c.alt_upload_kibs.to_string().into());
    ui.set_share_refresh(c.share_refresh_minutes.to_string().into());
    ui.set_reopen_hubs(c.reopen_hubs_on_start);
    ui.set_notify_pm(c.notify_on_pm);
    ui.set_notify_dl(c.notify_on_download);
    ui.set_col_share(c.user_col_share);
    ui.set_col_country(c.user_col_country);
    ui.set_col_ip(c.user_col_ip);
    ui.set_col_client(c.user_col_client);
    ui.set_col_desc(c.user_col_description);
    ui.set_proxy_enabled(c.proxy_enabled);
    ui.set_proxy_host(c.proxy_host.clone().into());
    ui.set_proxy_port(c.proxy_port.to_string().into());
    ui.set_proxy_user(c.proxy_user.clone().into());
    ui.set_proxy_pass(c.proxy_pass.clone().into());
    ui.set_ip_rules(crate::models::strings(c.ip_filter_rules.iter().cloned()));
    ui.set_adl_rules(crate::models::strings(c.adl_rules.iter().map(|r| {
        if r.is_regex {
            format!("re: {}", r.pattern)
        } else {
            r.pattern.clone()
        }
    })));
    ui.set_tcp(c.tcp_port.to_string().into());
    ui.set_external_ip(c.external_ip.clone().into());
    ui.set_external_ip6(c.external_ip6.clone().into());
    ui.set_ip64(c.nmdc_ip64);
    ui.set_chat_only(c.nmdc_chat_only);
    ui.set_udp(c.udp_port.to_string().into());
    ui.set_tls(c.tls_port.to_string().into());
    ui.set_dht_port(c.dht_port.to_string().into());
    ui.set_mode(match c.incoming_mode {
        IncomingMode::Upnp => 0,
        IncomingMode::Direct => 1,
        IncomingMode::Passive => 2,
    });
    let mode_label = match c.incoming_mode {
        IncomingMode::Upnp => "UPnP",
        IncomingMode::Direct => "Прямой",
        IncomingMode::Passive => "Пассивный",
    };
    let ip4_label = if c.external_ip.is_empty() {
        "авто"
    } else {
        c.external_ip.as_str()
    };
    ui.set_port_summary(
        format!(
            "Режим: {mode_label} · IPv4: {ip4_label} · TCP: {} · TLS: {} · UDP: {}",
            c.tcp_port, c.tls_port, c.udp_port
        )
        .into(),
    );
    ui.set_dht(c.enable_dht);
    ui.set_zstd(c.prefer_zstd);
    ui.set_overlap(c.overlap_chunks);
    ui.set_dark(c.dark_theme);
    ui.set_compact(c.compact_ui);
    ui.set_minimize_to_tray(c.minimize_to_tray);
    ui.set_log_public_chats(c.log_public_chats);
    ui.set_log_private_chats(c.log_private_chats);
    ui.set_show_hub_images(c.show_hub_images);
    ui.set_auto_user_avatars(c.auto_user_avatars);
    ui.set_dock(c.show_transfer_dock);
    ui.set_dock_height(c.transfer_dock_height.clamp(88, 680) as f32);
    ui.set_dock_eta(c.transfer_dock_eta);
    ui.set_dock_size(c.transfer_dock_size);
    ui.set_catalog_sources(crate::models::strings(
        std::iter::once("Все источники".to_owned()).chain(
            c.hublist_servers.iter().enumerate().map(|(index, source)| {
                let host = source
                    .split("://")
                    .nth(1)
                    .unwrap_or(source)
                    .split('/')
                    .next()
                    .unwrap_or(source);
                format!("{} · {host}", index + 1)
            }),
        ),
    ));
    ui.set_recent(crate::models::strings(
        std::iter::once("Недавние".to_owned()).chain(c.recent_hubs.clone()),
    ));
}

pub fn read(ui: &MainWindow, mut c: AppConfig) -> Result<AppConfig> {
    ensure!(!ui.get_nick().trim().is_empty(), "Укажите ник");
    c.nick = ui.get_nick().trim().to_owned();
    c.away = ui.get_away();
    c.away_message = ui.get_away_message().trim().to_owned();
    c.description = ui.get_description().to_string();
    c.email = ui.get_email().to_string();
    c.detect_nmdc_encoding = ui.get_detect_encoding();
    c.default_nmdc_encoding = if c.detect_nmdc_encoding {
        "UTF-8".into()
    } else {
        ui.get_encoding().trim().to_owned()
    };
    c.download_dir = ui.get_download().trim().to_owned();
    c.incomplete_dir = ui.get_incomplete().trim().to_owned();
    ensure!(
        !c.download_dir.is_empty() && !c.incomplete_dir.is_empty(),
        "Укажите обе папки загрузки"
    );
    c.slots = ui.get_slots().parse()?;
    ensure!(c.slots > 0, "Нужен хотя бы один слот отдачи");
    c.max_download_kibs = ui.get_dl_limit().parse()?;
    c.max_upload_kibs = ui.get_ul_limit().parse()?;
    c.auto_search_alternatives = ui.get_auto_search();
    c.alt_limit_enabled = ui.get_alt_limit();
    if c.alt_limit_enabled {
        let s: u8 = ui.get_alt_start().parse().unwrap_or(9);
        let e: u8 = ui.get_alt_end().parse().unwrap_or(23);
        ensure!(s < 24 && e < 24, "Часы расписания должны быть от 0 до 23");
        c.alt_limit_start_hour = s;
        c.alt_limit_end_hour = e;
        c.alt_download_kibs = ui.get_alt_dl().parse().unwrap_or(0);
        c.alt_upload_kibs = ui.get_alt_ul().parse().unwrap_or(0);
    }
    c.share_refresh_minutes = ui.get_share_refresh().parse().unwrap_or(60);
    c.fdcx_address = ui.get_fdcx_address().trim().to_owned();
    c.fdcx_relay = ui.get_fdcx_relay().trim().to_owned();
    c.tcp_port = ui.get_tcp().parse()?;
    c.udp_port = ui.get_udp().parse()?;
    c.tls_port = ui.get_tls().parse()?;
    c.dht_port = ui.get_dht_port().parse()?;
    c.incoming_mode = match ui.get_mode() {
        1 => IncomingMode::Direct,
        2 => IncomingMode::Passive,
        _ => IncomingMode::Upnp,
    };
    c.nmdc_ip64 = ui.get_ip64();
    c.nmdc_chat_only = ui.get_chat_only();
    c.proxy_enabled = ui.get_proxy_enabled();
    c.proxy_host = ui.get_proxy_host().trim().to_owned();
    c.proxy_port = ui.get_proxy_port().parse().unwrap_or(1080);
    c.proxy_user = ui.get_proxy_user().to_string();
    c.proxy_pass = ui.get_proxy_pass().to_string();
    let ip6 = ui.get_external_ip6();
    c.external_ip6 = ip6.trim().to_owned();
    if c.nmdc_ip64 && !c.external_ip6.is_empty() {
        let ip: std::net::Ipv6Addr = c
            .external_ip6
            .parse()
            .map_err(|_| anyhow::anyhow!("Укажите корректный внешний IPv6"))?;
        ensure!(
            !ip.is_unspecified() && !ip.is_multicast() && ip.to_ipv4_mapped().is_none(),
            "Укажите IPv6, доступный участникам хаба"
        );
        c.external_ip6 = ip.to_string();
    }
    if matches!(c.incoming_mode, IncomingMode::Direct)
        && (!c.nmdc_ip64 || c.external_ip6.is_empty() || !ui.get_external_ip().trim().is_empty())
    {
        let ip = ui.get_external_ip();
        let ip: std::net::Ipv4Addr = ip
            .trim()
            .parse()
            .map_err(|_| anyhow::anyhow!("Укажите внешний IPv4 для прямого подключения"))?;
        ensure!(
            !ip.is_unspecified() && !ip.is_multicast(),
            "Укажите адрес, доступный участникам хаба"
        );
        c.external_ip = ip.to_string();
    }
    if matches!(c.incoming_mode, IncomingMode::Direct)
        && c.nmdc_ip64
        && !c.external_ip6.is_empty()
        && ui.get_external_ip().trim().is_empty()
    {
        c.external_ip.clear();
    }
    c.enable_dht = ui.get_dht();
    c.prefer_zstd = ui.get_zstd();
    c.overlap_chunks = ui.get_overlap();
    Ok(c)
}

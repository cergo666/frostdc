pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut val = bytes as f64;
    let mut idx = 0;
    while val >= 1024.0 && idx < UNITS.len() - 1 {
        val /= 1024.0;
        idx += 1;
    }
    if idx == 0 {
        format!("{bytes} B")
    } else {
        format!("{val:.2} {}", UNITS[idx])
    }
}

use crate::{Entry, MainWindow};
use dc_core::{DcEngineHandle, EngineSnapshot};
use slint::{Model, ModelRc, SharedString, VecModel};
use std::collections::{HashMap, HashSet};
use std::path::Path;

pub fn model<T: 'static + Clone>(items: Vec<T>) -> ModelRc<T> {
    ModelRc::new(VecModel::from(items))
}

pub fn strings(values: impl IntoIterator<Item = String>) -> ModelRc<SharedString> {
    model(values.into_iter().map(Into::into).collect())
}

fn name(path: &str) -> SharedString {
    Path::new(path)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(path)
        .into()
}

fn hub_row(title: &str, address: &str, description: &str, selected: bool) -> Entry {
    let title = if title.is_empty() { address } else { title };
    Entry {
        title: title.into(),
        key: address.into(),
        selected,
        detail: if description.is_empty() {
            address.into()
        } else {
            format!("{address}  ·  {description}").into()
        },
        mark: title
            .chars()
            .next()
            .unwrap_or('?')
            .to_uppercase()
            .to_string()
            .into(),
        tone: address.bytes().map(u32::from).sum::<u32>().wrapping_rem(5) as i32,
        ..Default::default()
    }
}

fn catalog(ui: &MainWindow, state: &crate::app::State, filter: &str) -> Vec<Entry> {
    let s = &state.snapshot;
    let matches = |title: &str, address: &str, country: &str, description: &str| {
        let adc = address.starts_with("adc:") || address.starts_with("adcs:");
        (match ui.get_protocol() {
            1 => !adc,
            2 => adc,
            _ => true,
        }) && (filter.is_empty()
            || [title, address, country, description]
                .iter()
                .any(|v| v.to_lowercase().contains(filter)))
    };
    let favorites: HashSet<_> = s.favorites.iter().map(|h| h.address.as_str()).collect();
    let mut list = Vec::new();
    let source = ui
        .get_catalog_source()
        .checked_sub(1)
        .and_then(|index| usize::try_from(index).ok())
        .and_then(|index| s.config.hublist_servers.get(index));
    for h in &s.public_hubs {
        if ui.get_page() == 0 && source.is_some_and(|url| h.source_url != *url) {
            continue;
        }
        let favorite = favorites.contains(h.address.as_str());
        if (ui.get_page() == 1 && !favorite)
            || !matches(&h.name, &h.address, &h.country, &h.description)
        {
            continue;
        }
        let mut row = hub_row(&h.name, &h.address, &h.description, favorite);
        row.secure_address = h.secure_address.clone().into();
        if !h.software.is_empty() {
            row.detail = format!("{} · {}", row.detail, h.software).into();
        }
        if ui.get_show_hub_images() {
            let norm = dc_proto::HubUrl::parse(&h.address)
                .map(|u| u.normalized())
                .unwrap_or_else(|_| h.address.clone());
            let img_url = if !h.image_url.is_empty() {
                Some(h.image_url.as_str())
            } else {
                state
                    .hub_images
                    .get(&norm)
                    .or_else(|| state.hub_images.get(&h.address))
                    .or_else(|| state.hub_images.get(&h.secure_address))
                    .map(String::as_str)
            };
            if let Some(url) = img_url {
                row.picture = state.avatars.get(url).cloned().unwrap_or_default();
            }
        }
        row.first = h.users.to_string().into();
        row.second = format_bytes(h.shared_bytes).into();
        row.third = dc_core::geoip::normalize_country(&h.country).1.into();
        row.number = h.shared_bytes.to_string().into();
        list.push(row);
    }
    if ui.get_page() == 1 {
        for h in &s.favorites {
            if matches(&h.name, &h.address, "", &h.description)
                && !s.public_hubs.iter().any(|p| p.address == h.address)
            {
                let mut row = hub_row(&h.name, &h.address, &h.description, true);
                if ui.get_show_hub_images() {
                    let norm = dc_proto::HubUrl::parse(&h.address)
                        .map(|u| u.normalized())
                        .unwrap_or_else(|_| h.address.clone());
                    if let Some(url) = state
                        .hub_images
                        .get(&norm)
                        .or_else(|| state.hub_images.get(&h.address))
                    {
                        row.picture = state.avatars.get(url).cloned().unwrap_or_default();
                    }
                }
                list.push(row);
            }
        }
    }
    list
}

fn results(
    ui: &MainWindow,
    search_items: &[dc_core::SearchResultItem],
    filter: &str,
) -> Vec<Entry> {
    let types = [
        "",
        "mp3 flac wav m4a ogg",
        "mkv mp4 webm avi mov",
        "7z zip gz rar bz2 zst",
        "doc docx pdf txt epub odt",
        "png jpg jpeg webp gif svg",
    ];
    let extensions = types[ui.get_file_type().max(0) as usize];
    let mib = |v: SharedString| v.parse::<u64>().unwrap_or_default().saturating_mul(1 << 20);
    let (min, max) = (mib(ui.get_min_size()), mib(ui.get_max_size()));
    let mut groups = HashMap::<&str, usize>::new();
    let mut rows: Vec<Entry> = Vec::new();
    let mut sources = HashSet::new();
    for r in search_items {
        if (ui.get_free_only() && r.free_slots == 0)
            || r.size < min
            || (max > 0 && r.size > max)
            || (!filter.is_empty() && !r.file_name.to_lowercase().contains(filter))
            || (!extensions.is_empty()
                && !r.file_name.rsplit_once('.').is_some_and(|(_, ext)| {
                    extensions
                        .split_whitespace()
                        .any(|e| ext.eq_ignore_ascii_case(e))
                }))
        {
            continue;
        }
        if let Some(tth) = r.tth.as_deref() {
            if !sources.insert((tth, &r.hub_url, &r.nick, &r.cid)) {
                continue;
            }
            if let Some(index) = groups.get(tth) {
                let row = &mut rows[*index];
                row.second = (row.second.parse::<usize>().unwrap_or(1) + 1)
                    .to_string()
                    .into();
                continue;
            }
            groups.insert(tth, rows.len());
        }
        rows.push(Entry {
            title: r.file_name.clone().into(),
            detail: format!("{}  ·  {}", r.nick, r.hub_url).into(),
            first: format_bytes(r.size).into(),
            second: "1".into(),
            third: format!("{}/{}", r.free_slots, r.total_slots).into(),
            key: r.tth.clone().unwrap_or_default().into(),
            mark: if r.tth.is_some() {
                "Скачать"
            } else {
                ""
            }
            .into(),
            number: r.size.to_string().into(),
            ..Default::default()
        });
    }
    rows.sort_by(|a, b| {
        let sa = a.second.parse::<usize>().unwrap_or(0);
        let sb = b.second.parse::<usize>().unwrap_or(0);
        let ba = a.number.parse::<u64>().unwrap_or(0);
        let bb = b.number.parse::<u64>().unwrap_or(0);
        sb.cmp(&sa)
            .then_with(|| bb.cmp(&ba))
            .then_with(|| a.title.cmp(&b.title))
    });
    rows
}

fn search_spy_rows(ui: &MainWindow, items: &[dc_core::SearchSpyEntry], filter: &str) -> Vec<Entry> {
    let ignore_tth = ui.get_search_spy_ignore_tth();
    let mut rows: Vec<(i64, Entry)> = items
        .iter()
        .filter(|e| !(ignore_tth && e.is_tth))
        .filter(|e| {
            filter.is_empty()
                || e.query.to_lowercase().contains(filter)
                || e.hub_url.to_lowercase().contains(filter)
        })
        .map(|e| {
            (
                e.last_seen_ts,
                Entry {
                    title: e.query.clone().into(),
                    detail: e.hub_url.clone().into(),
                    first: if e.is_tth { "TTH" } else { "Текст" }.into(),
                    second: e.count.to_string().into(),
                    third: e.last_seen.clone().into(),
                    key: e.query.clone().into(),
                    mark: "Найти".into(),
                    number: e.last_seen_ts.to_string().into(),
                    ..Default::default()
                },
            )
        })
        .collect();
    rows.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.title.cmp(&b.1.title)));
    rows.into_iter().map(|(_, entry)| entry).collect()
}

fn transfers(ui: &MainWindow, s: &EngineSnapshot, engine: &DcEngineHandle) -> Vec<Entry> {
    match ui.get_transfers_page() {
        0 => s
            .queue
            .iter()
            .map(|q| Entry {
                title: name(&q.target_path),
                detail: q.target_path.clone().into(),
                first: format_bytes(q.size).into(),
                second: if q.priority <= 0 {
                    "Пауза".into()
                } else if let Some(active) = s
                    .transfers
                    .iter()
                    .find(|t| t.tth == q.tth && t.direction == "download")
                {
                    format!(
                        "{} из {}",
                        format_bytes(active.done_bytes),
                        format_bytes(active.size)
                    )
                    .into()
                } else {
                    "В очереди".into()
                },
                third: match q.priority {
                    4.. => "Высокий",
                    3 => "Обычный",
                    _ => "Низкий",
                }
                .into(),
                key: q.tth.clone().into(),
                tone: q.priority,
                number: q.size.to_string().into(),
                ..Default::default()
            })
            .collect(),
        3 => engine
            .finished_transfers(500)
            .into_iter()
            .map(|f| Entry {
                title: name(&f.path),
                key: f.path.clone().into(),
                detail: f.path.into(),
                first: format_bytes(f.size).into(),
                second: if f.direction == "upload" {
                    "Отдано"
                } else {
                    "Скачано"
                }
                .into(),
                third: f.peer_nick.unwrap_or_default().into(),
                number: f.size.to_string().into(),
                ..Default::default()
            })
            .collect(),
        page => s
            .transfers
            .iter()
            .filter(|t| (t.direction == "download") == (page == 1))
            .map(|t| {
                let eta = t
                    .size
                    .saturating_sub(t.done_bytes)
                    .checked_div(t.speed_bps)
                    .map(|s| format!("{}:{:02}", s / 60, s % 60))
                    .unwrap_or_default();
                Entry {
                    title: t.file_name.clone().into(),
                    detail: format!("{} · {} · {}", t.peer_nick, t.flags, eta).into(),
                    first: format_bytes(t.size).into(),
                    second: format!("{}%", t.done_bytes.saturating_mul(100) / t.size.max(1)).into(),
                    third: format!("{}/с", format_bytes(t.speed_bps)).into(),
                    number: t.size.to_string().into(),
                    ..Default::default()
                }
            })
            .collect(),
    }
}

pub fn directory<'a>(
    tree: &'a dc_storage::DirectoryNode,
    path: &[String],
) -> Option<&'a dc_storage::DirectoryNode> {
    path.iter().try_fold(tree, |dir, part| {
        dir.dirs.iter().find(|child| &child.name == part)
    })
}

fn files(
    tree: Option<&dc_storage::DirectoryNode>,
    filter: &str,
    own_tths: Option<&HashSet<String>>,
) -> Vec<Entry> {
    let Some(dir) = tree else { return vec![] };
    let mut rows: Vec<_> = dir
        .dirs
        .iter()
        .map(|d| Entry {
            title: d.name.clone().into(),
            second: "Папка".into(),
            mark: "Открыть".into(),
            selected: true,
            ..Default::default()
        })
        .collect();
    let rule = dc_core::AdlSearchRule {
        name: String::new(),
        pattern: filter.strip_prefix("re:").unwrap_or(filter).to_owned(),
        is_regex: filter.starts_with("re:"),
        min_size: None,
        max_size: None,
        target_folder: String::new(),
        enabled: true,
    };
    let allow = |f: &dc_storage::FileEntry| {
        own_tths.is_none_or(|owned| f.tth.is_empty() || !owned.contains(&f.tth))
    };
    if filter.is_empty() {
        for f in &dir.files {
            if !allow(f) {
                continue;
            }
            rows.push(Entry {
                title: f.name.clone().into(),
                detail: f.tth.clone().into(),
                first: format_bytes(f.size).into(),
                key: f.tth.clone().into(),
                number: f.size.to_string().into(),
                mark: if f.tth.is_empty() {
                    ""
                } else {
                    "Скачать"
                }
                .into(),
                ..Default::default()
            });
        }
    } else {
        fn collect_matches(
            node: &dc_storage::DirectoryNode,
            rule: &dc_core::AdlSearchRule,
            own_tths: Option<&HashSet<String>>,
            rows: &mut Vec<Entry>,
        ) {
            for f in &node.files {
                let is_new =
                    own_tths.is_none_or(|owned| f.tth.is_empty() || !owned.contains(&f.tth));
                if is_new && rule.matches(f) && rows.len() < 500 {
                    rows.push(Entry {
                        title: f.name.clone().into(),
                        detail: f.tth.clone().into(),
                        first: format_bytes(f.size).into(),
                        key: f.tth.clone().into(),
                        number: f.size.to_string().into(),
                        mark: if f.tth.is_empty() {
                            ""
                        } else {
                            "Скачать"
                        }
                        .into(),
                        ..Default::default()
                    });
                }
            }
            for child in &node.dirs {
                collect_matches(child, rule, own_tths, rows);
            }
        }
        collect_matches(dir, &rule, own_tths, &mut rows);
    }
    rows
}

pub fn member_key(user: &dc_core::OnlineUser) -> &str {
    if user.cid.is_empty() {
        &user.nick
    } else {
        &user.cid
    }
}

fn private_peer(message: &dc_core::ChatMessage) -> Option<&str> {
    if !message.is_pm {
        return None;
    }
    if message.outgoing {
        message.to.as_deref()
    } else {
        Some(message.from.as_str())
    }
}

fn avatar(nick: &str) -> (SharedString, i32) {
    let name = nick.rsplit(']').next().unwrap_or(nick);
    let initial = name
        .chars()
        .chain(nick.chars())
        .find(|c| c.is_alphanumeric())
        .unwrap_or('?');
    let tone = nick
        .bytes()
        .fold(0u32, |acc, v| acc.wrapping_mul(31).wrapping_add(v as u32))
        % 5;
    (initial.to_uppercase().to_string().into(), tone as i32)
}

fn mentions(text: &str, nick: &str) -> bool {
    let lower = text.to_lowercase();
    !nick.is_empty()
        && lower.match_indices(nick).any(|(i, _)| {
            let boundary = |c: char| !c.is_alphanumeric() && c != '_';
            lower[..i].chars().next_back().is_none_or(boundary)
                && lower[i + nick.len()..].chars().next().is_none_or(boundary)
        })
}

pub fn render(ui: &MainWindow, state: &crate::app::State) {
    let s = &state.snapshot;
    let connected = s.hubs.iter().filter(|h| h.connected).count();
    ui.set_network(
        format!(
            "Хабы  {connected}/{}     DHT  {}",
            s.hubs.len(),
            s.dht_nodes
        )
        .into(),
    );
    ui.set_active_conn(s.active_mode);
    ui.set_conn_mode(
        if s.active_mode {
            if matches!(s.config.incoming_mode, dc_storage::IncomingMode::Upnp) {
                "Активный (UPnP)"
            } else {
                "Активный"
            }
        } else {
            "Пассивный"
        }
        .into(),
    );
    let hash = &s.hash_progress;
    ui.set_stats(
        if hash.active {
            format!("Индексирование  {} / {}", hash.done_files, hash.total_files)
        } else {
            format!(
                "Общие файлы  {}  ·  {}",
                s.share_files,
                format_bytes(s.share_bytes)
            )
        }
        .into(),
    );
    let speed = |kind: &str| {
        format_bytes(
            s.transfers
                .iter()
                .filter(|t| t.direction == kind)
                .map(|t| t.speed_bps)
                .sum(),
        )
    };
    ui.set_speed(format!("↓ {}/с     ↑ {}/с", speed("download"), speed("upload")).into());
    ui.set_activity(model(
        s.transfers
            .iter()
            .filter(|transfer| match ui.get_dock_filter() {
                1 => transfer.direction == "download",
                2 => transfer.direction == "upload",
                _ => true,
            })
            .map(|t| {
                let remaining = t.size.saturating_sub(t.done_bytes);
                let eta = if t.speed_bps == 0 {
                    "—".to_owned()
                } else {
                    let seconds = remaining.div_ceil(t.speed_bps);
                    format!(
                        "{:02}:{:02}:{:02}",
                        seconds / 3600,
                        seconds / 60 % 60,
                        seconds % 60
                    )
                };
                Entry {
                    title: std::path::Path::new(&t.file_name)
                        .file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or(&t.file_name)
                        .into(),
                    first: t.peer_nick.clone().into(),
                    second: format!("{}/с", format_bytes(t.speed_bps)).into(),
                    third: format_bytes(t.size).into(),
                    detail: eta.into(),
                    mark: if t.direction == "upload" {
                        "↑".into()
                    } else {
                        "↓".into()
                    },
                    progress: (t.done_bytes as f32 / t.size.max(1) as f32).min(1.),
                    ..Default::default()
                }
            })
            .collect(),
    ));
    let hubs: Vec<_> = s
        .hubs
        .iter()
        .map(|h| {
            let mut row = hub_row(&h.name, &h.url, "", h.connected);
            if ui.get_show_hub_images() {
                row.picture = state.avatars.get(&h.image_url).cloned().unwrap_or_default();
            }
            row.mark = if state.read.get(&h.url).copied().unwrap_or_default()
                < h.messages.last().map_or(0, |m| m.timestamp)
            {
                "•"
            } else {
                ""
            }
            .into();
            row
        })
        .collect();
    if !ui.get_hubs().iter().eq(hubs.iter().cloned()) {
        ui.set_hubs(model(hubs));
        ui.set_targets(strings(
            std::iter::once("Все хабы".to_owned())
                .chain(s.hubs.iter().filter(|h| h.connected).map(|h| h.url.clone())),
        ));
    }
    if ui.get_page() == 6 && ui.get_section() == 8 {
        if !s.upnp_status.is_empty() {
            let mode_label = match s.config.incoming_mode {
                dc_storage::IncomingMode::Upnp => "UPnP",
                dc_storage::IncomingMode::Direct => "Прямой",
                dc_storage::IncomingMode::Passive => "Пассивный",
            };
            let ip4_label = if s.external_ip.is_empty() {
                "авто"
            } else {
                s.external_ip.as_str()
            };
            ui.set_port_summary(
                format!(
                    "Режим: {mode_label} · IPv4: {ip4_label} · {}",
                    s.upnp_status
                )
                .into(),
            );
        }
        let diag_filter = ui.get_diagnostics_filter().trim().to_lowercase();
        let diag_dir = ui.get_diagnostics_direction();
        let records = s
            .hubs
            .iter()
            .filter(|hub| {
                ui.get_diagnostics_hub().is_empty() || hub.url == ui.get_diagnostics_hub().as_str()
            })
            .flat_map(|hub| {
                hub.diagnostics
                    .iter()
                    .rev()
                    .filter(|line| {
                        let ok_dir = match diag_dir {
                            1 => line.contains('←'),
                            2 => line.contains('→'),
                            _ => true,
                        };
                        ok_dir
                            && (diag_filter.is_empty()
                                || line.to_lowercase().contains(&diag_filter)
                                || hub.name.to_lowercase().contains(&diag_filter))
                    })
                    .map(move |line| format!("{} · {line}", hub.name))
            })
            .collect::<Vec<_>>();
        if !ui
            .get_diagnostics()
            .iter()
            .map(|line| line.to_string())
            .eq(records.iter().cloned())
        {
            ui.set_diagnostics(strings(records));
        }
    }
    let page = ui.get_page();
    let filter = ui.get_filter().trim().to_lowercase();
    ui.set_online(connected > 0);
    if page == 2 {
        if let Some(h) = s.hubs.iter().find(|h| h.url == ui.get_hub().as_str()) {
            ui.set_online(h.connected);
            ui.set_hub_topic(h.topic.clone().into());
            ui.set_hub_status(
                match h.status.as_str() {
                    "Connected (NMDC)" => "Подключено (NMDC)",
                    "Connected (ADC)" => "Подключено (ADC)",
                    "Disconnected" => "Отключено",
                    "Connection closed by hub" => "Соединение с хабом закрыто",
                    "Connecting" => "Подключение…",
                    status => status,
                }
                .into(),
            );
            let labels = h.commands.iter().map(|command| command.label.as_str());
            if !ui
                .get_user_commands()
                .iter()
                .map(|label| label.to_string())
                .eq(labels.clone())
            {
                ui.set_user_commands(strings(labels.map(str::to_owned)));
            }
            let query = ui.get_user_filter().to_lowercase();
            let favorites = state.engine.favorite_users();
            let mut members: Vec<_> = h
                .users
                .iter()
                .filter_map(|u| {
                    let favorite = favorites.iter().any(|f| {
                        f.hub_url == h.url
                            && if f.cid.is_empty() {
                                f.nick == u.nick
                            } else {
                                f.cid == u.cid
                            }
                    });
                    if (ui.get_only_favorites() && !favorite)
                        || (!query.is_empty()
                            && ![&u.nick, &u.country, &u.ip, &u.client, &u.description]
                                .iter()
                                .any(|v| v.to_lowercase().contains(&query)))
                    {
                        return None;
                    }
                    Some((u, favorite))
                })
                .collect();
            let sort = ui.get_user_sort();
            members.sort_by(|(a, _), (b, _)| {
                let order = match sort % 6 {
                    1 => a.share_bytes.cmp(&b.share_bytes),
                    2 => a.country.cmp(&b.country),
                    3 => a.ip.cmp(&b.ip),
                    4 => a.client.cmp(&b.client),
                    5 => a.description.cmp(&b.description),
                    _ => a.nick.cmp(&b.nick),
                }
                .then_with(|| a.nick.cmp(&b.nick));
                if sort >= 6 {
                    order.reverse()
                } else {
                    order
                }
            });
            let users: Vec<_> = members
                .into_iter()
                .map(|(u, favorite)| {
                    let (mark, tone) = avatar(&u.nick);
                    Entry {
                        mark,
                        tone,
                        avatar_available: !u.avatar_tth.is_empty(),
                        fdcx_available: u.fdcx.is_some(),
                        picture: state
                            .avatars
                            .get(&u.avatar_tth)
                            .cloned()
                            .unwrap_or_default(),
                        favorite,
                        role: if u.is_bot {
                            "bot"
                        } else if u.is_op {
                            "op"
                        } else {
                            ""
                        }
                        .into(),
                        muted: state.muted.contains(&(h.url.clone(), u.nick.clone())),
                        key: member_key(u).into(),
                        number: u.cid.clone().into(),
                        title: u.nick.clone().into(),
                        detail: u.description.clone().into(),
                        first: format_bytes(u.share_bytes).into(),
                        second: if u.country.is_empty() {
                            "—".into()
                        } else {
                            dc_core::geoip::normalize_country(&u.country).1.into()
                        },
                        third: u.ip.clone().into(),
                        client: u.client.clone().into(),
                        ..Default::default()
                    }
                })
                .collect();
            if !ui.get_users().iter().eq(users.iter().cloned()) {
                let selected = ui.get_member().key;
                ui.set_member(
                    users
                        .iter()
                        .find(|u| u.key == selected)
                        .cloned()
                        .unwrap_or_default(),
                );
                if ui.get_member().key.is_empty() {
                    ui.set_menu_open(false);
                }
                ui.set_users(model(users));
            }
            let recipient = ui.get_recipient();
            let mut tabs: std::collections::BTreeSet<_> = state
                .pinned_pm
                .iter()
                .filter(|(hub, _)| hub == &h.url)
                .map(|(_, nick)| nick.as_str())
                .collect();
            for message in &h.messages {
                if let Some(peer) = private_peer(message).filter(|peer| !peer.is_empty()) {
                    let key = (h.url.clone(), peer.to_owned());
                    if state
                        .closed_pm
                        .get(&key)
                        .is_none_or(|closed| message.timestamp > *closed)
                        && !state.muted.contains(&key)
                    {
                        tabs.insert(peer);
                    }
                }
            }
            let tabs: Vec<_> = tabs
                .into_iter()
                .map(|peer| Entry {
                    title: peer.into(),
                    key: peer.into(),
                    selected: recipient.as_str() == peer,
                    ..Default::default()
                })
                .collect();
            if !ui.get_private_tabs().iter().eq(tabs.iter().cloned()) {
                ui.set_private_tabs(model(tabs));
            }
            let query = ui.get_chat_filter().to_lowercase();
            let nick = s.nick.to_lowercase();
            let avatars: std::collections::HashMap<_, _> = h
                .users
                .iter()
                .filter_map(|u| {
                    state
                        .avatars
                        .get(&u.avatar_tth)
                        .map(|img| (u.nick.as_str(), img))
                })
                .collect();
            let messages = h
                .messages
                .iter()
                .filter(|m| !state.muted.contains(&(h.url.clone(), m.from.clone())))
                .filter(|m| match private_peer(m) {
                    Some(peer) => recipient.as_str() == peer,
                    None => recipient.is_empty(),
                })
                .filter(|m| {
                    query.is_empty()
                        || m.text.to_lowercase().contains(&query)
                        || m.from.to_lowercase().contains(&query)
                })
                .map(|m| {
                    let time = chrono::DateTime::from_timestamp(m.timestamp, 0)
                        .map(|t| t.with_timezone(&chrono::Local).format("%H:%M").to_string())
                        .unwrap_or_default();
                    let author = if m.from.is_empty() { "Хаб" } else { &m.from };
                    let (mark, tone) = avatar(author);
                    Entry {
                        title: m.text.clone().into(),
                        picture: avatars
                            .get(m.from.as_str())
                            .map(|img| (*img).clone())
                            .unwrap_or_default(),
                        detail: format!("{}{author}", if m.is_pm { "ЛС · " } else { "" }).into(),
                        mark,
                        tone,
                        first: time.into(),
                        key: m
                            .text
                            .split_whitespace()
                            .find(|v| v.starts_with("magnet:?"))
                            .unwrap_or("")
                            .into(),
                        selected: m.is_pm || mentions(&m.text, &nick),
                        ..Default::default()
                    }
                })
                .collect::<Vec<_>>();
            if !ui.get_messages().iter().eq(messages.iter().cloned()) {
                ui.set_messages(model(messages));
            }
        }
        return;
    }
    let tab_entries: Vec<Entry> = state
        .search_tabs
        .iter()
        .map(|tab| Entry {
            key: tab.id.to_string().into(),
            title: tab.title.clone().into(),
            selected: tab.id == state.active_search_tab,
            ..Default::default()
        })
        .collect();
    if !ui.get_search_tabs().iter().eq(tab_entries.iter().cloned()) {
        ui.set_search_tabs(model(tab_entries));
    }
    let spy_paused = state.engine.search_spy_paused();
    if ui.get_search_spy_paused() != spy_paused {
        ui.set_search_spy_paused(spy_paused);
    }

    let adl_tree = if page == 5 {
        state.current_dir_with_adl(ui)
    } else {
        None
    };

    let own_tths = (page == 5 && ui.get_filelist_only_new()).then(|| {
        state
            .engine
            .storage()
            .all_hashed_files()
            .unwrap_or_default()
            .into_iter()
            .map(|f| f.tth)
            .collect::<HashSet<_>>()
    });

    let spy_mode = page == 3 && ui.get_search_spy_mode();
    let mut rows = match page {
        0 | 1 => catalog(ui, state, &filter),
        3 if spy_mode => search_spy_rows(ui, &s.search_spy, &filter),
        3 => results(ui, state.active_search_results(), &filter),
        4 => transfers(ui, s, &state.engine),
        5 => files(
            adl_tree.as_ref().or_else(|| state.current_dir(ui)),
            &ui.get_filter(),
            own_tths.as_ref(),
        ),
        6 if ui.get_section() == 3 => state
            .engine
            .storage()
            .list_share_roots()
            .unwrap_or_default()
            .into_iter()
            .map(|r| Entry {
                title: r.virtual_name.into(),
                detail: r.real_path.clone().into(),
                key: r.real_path.into(),
                ..Default::default()
            })
            .collect(),
        _ => vec![],
    };
    let sort = ui.get_sort();
    if sort >= 0 {
        let numeric = |s: &SharedString| s.parse::<u64>().unwrap_or(0);
        rows.sort_by(|a, b| {
            let order = match sort % 4 {
                0 => a.title.cmp(&b.title),
                1 if page < 2 => numeric(&a.first).cmp(&numeric(&b.first)),
                1 if spy_mode => a.first.cmp(&b.first),
                1 => numeric(&a.number).cmp(&numeric(&b.number)),
                2 if page < 2 => numeric(&a.number).cmp(&numeric(&b.number)),
                2 if page == 3 => numeric(&a.second).cmp(&numeric(&b.second)),
                2 => a.second.cmp(&b.second),
                _ if spy_mode => numeric(&a.number).cmp(&numeric(&b.number)),
                _ => a.third.cmp(&b.third),
            };
            if sort < 4 {
                order.reverse()
            } else {
                order
            }
        });
    }
    ui.set_detail(format!("{} записей", rows.len()).into());
    ui.set_empty_text(
        if !filter.is_empty() {
            "Совпадений нет"
        } else {
            match page {
                0 if ui.get_busy() => "Загрузка хабов",
                0 => "Каталог пуст",
                1 => "Нет избранных хабов",
                3 if spy_mode => "Входящих поисковых запросов пока нет",
                3 if state.searched => "Пока нет ответов",
                3 => "Введите поисковый запрос",
                4 => "Нет передач в этом разделе",
                _ => "Нет файлов для отображения",
            }
        }
        .into(),
    );
    if !ui.get_rows().iter().eq(rows.iter().cloned()) {
        ui.set_rows(model(rows));
    }
}

#[cfg(test)]
mod chat_tests {
    use super::*;
    #[test]
    fn avatar_handles_tags_and_empty_names() {
        assert_eq!(avatar("[FLY] ёж").0.as_str(), "Ё");
        assert_eq!(avatar("[Max]").0.as_str(), "M");
        assert_eq!(avatar("").0.as_str(), "?");
    }
    #[test]
    fn highlight_whole_nicks_only() {
        assert!(mentions("Привет, Ёж!", "ёж"));
        assert!(!mentions("Ёжик и мой_ёж", "ёж"));
        assert!(!mentions("Служебное сообщение", ""));
    }

    #[test]
    fn search_results_sorted_descending_by_sources() {
        let ui = crate::MainWindow::new().unwrap();
        ui.set_file_type(0);
        let mut snap = EngineSnapshot::default();
        let tth1 = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA".to_string();
        let tth2 = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB".to_string();
        snap.search_results = vec![
            dc_core::SearchResultItem {
                nick: "u1".into(),
                cid: "c1".into(),
                hub_url: "dchub://a:411".into(),
                file_path: "rare.bin".into(),
                file_name: "rare.bin".into(),
                size: 1000,
                is_dir: false,
                tth: Some(tth1),
                free_slots: 1,
                total_slots: 1,
                source_kind: "Hub".into(),
            },
            dc_core::SearchResultItem {
                nick: "u1".into(),
                cid: "c1".into(),
                hub_url: "dchub://a:411".into(),
                file_path: "popular.bin".into(),
                file_name: "popular.bin".into(),
                size: 500,
                is_dir: false,
                tth: Some(tth2.clone()),
                free_slots: 1,
                total_slots: 1,
                source_kind: "Hub".into(),
            },
            dc_core::SearchResultItem {
                nick: "u2".into(),
                cid: "c2".into(),
                hub_url: "dchub://b:411".into(),
                file_path: "popular.bin".into(),
                file_name: "popular.bin".into(),
                size: 500,
                is_dir: false,
                tth: Some(tth2),
                free_slots: 1,
                total_slots: 1,
                source_kind: "Hub".into(),
            },
        ];
        let rows = results(&ui, &snap.search_results, "");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].title.as_str(), "popular.bin");
        assert_eq!(rows[0].second.as_str(), "2");
        assert_eq!(rows[1].title.as_str(), "rare.bin");
        assert_eq!(rows[1].second.as_str(), "1");
    }
}

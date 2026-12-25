use crate::{models, settings, MainWindow};
use anyhow::{ensure, Context, Result};
use dc_core::{DcEngineHandle, EngineSnapshot, SearchQuery};
use dc_storage::{DirectoryNode, FavoriteHub};
use slint::{ComponentHandle, Model, Timer, TimerMode};
use std::{cell::RefCell, collections::HashMap, path::Path, rc::Rc, sync::mpsc, time::Duration};

type Chat = (String, String);
enum Event {
    Notice(String),
    Connected(String),
    Catalog(usize, Vec<String>),
    Failed(Chat, String, String),
    List(String, bool),
    Avatar(String, Vec<u8>, bool),
    HubImage(Option<(String, Vec<u8>)>),
    AutoAvatar(Option<(String, Vec<u8>)>),
    PeerResult(Box<Event>),
}

struct PendingUserCommand {
    hub: String,
    nick: String,
    label: String,
    prompts: Vec<String>,
    answers: Vec<String>,
}

pub struct SearchTab {
    pub id: usize,
    pub title: String,
    pub query: String,
    pub results: Vec<dc_core::SearchResultItem>,
    pub searched: bool,
}

pub struct State {
    pub engine: DcEngineHandle,
    pub snapshot: EngineSnapshot,
    pub read: HashMap<String, i64>,
    pub searched: bool,
    pub search_tabs: Vec<SearchTab>,
    pub active_search_tab: usize,
    next_search_tab_id: usize,
    last_pm_ts: i64,
    last_finished_id: i64,
    pub avatars: HashMap<String, slint::Image>,
    pub hub_images: HashMap<String, String>,
    attempted_images: std::collections::HashSet<String>,
    attempted_avatars: std::collections::HashSet<String>,
    image_pending: bool,
    manual_peer_jobs: usize,
    avatar_jobs: usize,
    pub muted: std::collections::HashSet<Chat>,
    pub pinned_pm: std::collections::HashSet<Chat>,
    pub closed_pm: HashMap<Chat, i64>,
    drafts: HashMap<Chat, String>,
    files: HashMap<String, DirectoryNode>,
    path: Vec<String>,
    history: Vec<String>,
    tx: mpsc::Sender<Event>,
    clipboard: Option<arboard::Clipboard>,
    pending_command: Option<PendingUserCommand>,
}

fn chat_key(ui: &MainWindow) -> Chat {
    (ui.get_hub().to_string(), ui.get_recipient().to_string())
}

impl State {
    pub fn current_dir(&self, ui: &MainWindow) -> Option<&DirectoryNode> {
        models::directory(self.files.get(ui.get_list_name().as_str())?, &self.path)
    }
    pub fn current_dir_with_adl(&self, ui: &MainWindow) -> Option<DirectoryNode> {
        let raw = self.files.get(ui.get_list_name().as_str())?;
        let enriched = dc_core::apply_adl_rules(raw, &self.snapshot.config.adl_rules);
        models::directory(&enriched, &self.path).cloned()
    }
    pub fn active_search_results(&self) -> &[dc_core::SearchResultItem] {
        self.search_tabs
            .iter()
            .find(|t| t.id == self.active_search_tab)
            .map(|t| t.results.as_slice())
            .unwrap_or(&self.snapshot.search_results)
    }
    fn switch_chat(&mut self, ui: &MainWindow, url: &str, recipient: &str) {
        self.drafts.insert(chat_key(ui), ui.get_draft().to_string());
        ui.set_menu_open(false);
        ui.set_hub(url.into());
        if !recipient.is_empty() {
            let key = (url.to_owned(), recipient.to_owned());
            self.closed_pm.remove(&key);
            self.pinned_pm.insert(key);
        }
        ui.set_recipient(recipient.into());
        ui.set_draft(self.drafts.remove(&chat_key(ui)).unwrap_or_default().into());
        ui.set_chat_filter("".into());
        ui.set_user_filter("".into());
    }
    fn navigate(&mut self, ui: &MainWindow, page: i32) {
        if page != ui.get_page() {
            ui.set_page(page);
            ui.set_filter("".into());
            ui.set_sort(if page < 2 { 1 } else { -1 });
            ui.set_notice("".into());
        }
        models::render(ui, self);
    }
    fn event(&mut self, ui: &MainWindow, event: Event) -> Result<()> {
        match event {
            Event::Notice(message) => ui.set_notice(message.into()),
            Event::Connected(url) => {
                self.switch_chat(ui, &url, "");
                self.snapshot = self.engine.snapshot();
                self.navigate(ui, 2);
                let mut c = self.engine.config();
                c.recent_hubs.retain(|entry| entry != &url);
                c.recent_hubs.insert(0, url);
                c.recent_hubs.truncate(8);
                ui.set_recent(models::strings(
                    std::iter::once("Недавние".to_owned()).chain(c.recent_hubs.clone()),
                ));
                self.engine.save_config(c)?;
            }
            Event::Catalog(count, errors) => {
                ui.set_busy(false);
                ui.set_notice(
                    if count == 0 {
                        format!(
                            "Каталог не обновлён. {}",
                            errors
                                .first()
                                .map(String::as_str)
                                .unwrap_or("Источники не вернули хабов.")
                        )
                    } else {
                        format!(
                            "Обновлено в {}  ·  Получено хабов: {}  ·  Ошибок источников: {}",
                            chrono::Local::now().format("%H:%M"),
                            count,
                            errors.len()
                        )
                    }
                    .into(),
                );
            }
            Event::Failed(key, text, error) => {
                if key == chat_key(ui) {
                    ui.set_draft(format!("{text} {}", ui.get_draft()).trim_end().into());
                } else {
                    self.drafts
                        .entry(key)
                        .or_default()
                        .insert_str(0, &format!("{text} "));
                }
                ui.set_notice(error.into());
            }
            Event::PeerResult(result) => {
                self.manual_peer_jobs = self.manual_peer_jobs.saturating_sub(1);
                self.event(ui, *result)?;
            }
            Event::HubImage(image) => {
                self.image_pending = false;
                if let Some((key, bytes)) = image {
                    let _ = self.event(ui, Event::Avatar(key, bytes, false));
                }
            }
            Event::AutoAvatar(image) => {
                self.avatar_jobs = self.avatar_jobs.saturating_sub(1);
                if let Some((key, bytes)) = image {
                    let _ = self.event(ui, Event::Avatar(key, bytes, false));
                }
            }
            Event::Avatar(hash, bytes, report) => {
                let mut reader =
                    image::ImageReader::new(std::io::Cursor::new(bytes)).with_guessed_format()?;
                ensure!(
                    matches!(
                        reader.format(),
                        Some(
                            image::ImageFormat::Png
                                | image::ImageFormat::Jpeg
                                | image::ImageFormat::Gif
                                | image::ImageFormat::WebP
                                | image::ImageFormat::Bmp
                                | image::ImageFormat::Ico
                        )
                    ),
                    "Неподдерживаемый формат аватара"
                );
                let mut limits = image::Limits::default();
                limits.max_image_width = Some(2048);
                limits.max_image_height = Some(2048);
                limits.max_alloc = Some(16 * 1024 * 1024);
                reader.limits(limits);
                let rgba = reader.decode()?.thumbnail(96, 96).to_rgba8();
                let pixels = slint::SharedPixelBuffer::<slint::Rgba8Pixel>::clone_from_slice(
                    rgba.as_raw(),
                    rgba.width(),
                    rgba.height(),
                );
                if self.avatars.len() >= 256 {
                    self.avatars.clear();
                }
                self.avatars.insert(hash, slint::Image::from_rgba8(pixels));
                if report {
                    ui.set_notice("Аватар получен".into());
                }
            }
            Event::List(name, open) => {
                self.files = self.engine.loaded_filelists().into_iter().collect();
                let mut names: Vec<_> = self.files.keys().cloned().collect();
                names.sort();
                ui.set_lists(models::strings(names));
                if open {
                    self.navigate(ui, 5);
                    ui.set_list_name(name.into());
                    self.path.clear();
                    ui.set_folder("/".into());
                }
                ui.set_notice("Файллист получен".into());
            }
        }
        Ok(())
    }
    fn copy(&mut self, text: String) -> Result<()> {
        if self.clipboard.is_none() {
            self.clipboard = Some(arboard::Clipboard::new()?);
        }
        self.clipboard.as_mut().unwrap().set_text(text)?;
        Ok(())
    }

    fn member_action(&mut self, ui: &MainWindow, command: &str, key: &str) -> Result<()> {
        let hub = ui.get_hub().to_string();
        let user = self
            .snapshot
            .hubs
            .iter()
            .find(|h| h.url == hub)
            .and_then(|h| h.users.iter().find(|u| models::member_key(u) == key))
            .context("Пользователь покинул хаб")?;
        let nick = user.nick.clone();
        let cid = user.cid.clone();
        let ip = user.ip.clone();
        match command {
            "pm" => self.switch_chat(ui, &hub, &nick),
            "pm-direct" => {
                self.switch_chat(ui, &hub, &nick);
                let (engine, tx) = (self.engine.clone(), self.tx.clone());
                tokio::spawn(async move {
                    let notice = match engine.open_nmdc_private_channel(&hub, &nick).await {
                        Ok(()) => "Запрошен прямой личный чат".into(),
                        Err(error) => error.to_string(),
                    };
                    let _ = tx.send(Event::Notice(notice));
                });
            }
            "fdcx-verify" => {
                let (engine, tx) = (self.engine.clone(), self.tx.clone());
                let pinned_hub = dc_proto::HubUrl::parse(&hub)
                    .is_ok_and(|url| url.protocol.is_tls() && url.keyprint.is_some());
                tokio::spawn(async move {
                    let notice = match engine.verify_fdcx_wallet(&hub, &nick).await {
                        Ok(address) if pinned_hub => format!("Адрес FDCX подтверждён: {address}"),
                        Ok(address) => {
                            format!("Участник подтвердил {address}. Отпечаток хаба не закреплён.")
                        }
                        Err(error) => error.to_string(),
                    };
                    let _ = tx.send(Event::Notice(notice));
                });
            }
            "mention" => {
                self.switch_chat(ui, &hub, "");
                ui.set_draft(format!("{}{nick}, ", ui.get_draft()).into());
            }
            "favorite-user" => self.engine.toggle_favorite_user(&hub, user)?,
            "grant-slot" => {
                self.engine.grant_upload_slot(user)?;
                ui.set_notice(format!("Дополнительный слот для {nick} выдан на час").into());
            }
            "mute" => {
                let key = (hub, nick);
                let mut config = self.engine.config();
                if let Some(index) = config.ignored_users.iter().position(|entry| entry == &key) {
                    config.ignored_users.remove(index);
                } else {
                    config.ignored_users.push(key);
                }
                self.engine.save_config(config.clone())?;
                self.muted = config.ignored_users.into_iter().collect();
            }
            "get-list" | "browse-list" | "get-avatar" => {
                let hash = user.avatar_tth.clone();

                let engine = self.engine.clone();
                let tx = self.tx.clone();
                let open = command == "browse-list";
                let avatar = command == "get-avatar";
                let label = DcEngineHandle::peer_filelist_label(&hub, &nick);
                if open && self.files.contains_key(&label) {
                    return self.event(ui, Event::List(label, true));
                }
                ui.set_notice(
                    if avatar {
                        "Запрос аватара…"
                    } else {
                        "Запрос файллиста…"
                    }
                    .into(),
                );
                self.manual_peer_jobs += 1;
                tokio::spawn(async move {
                    let result = if avatar {
                        engine
                            .fetch_avatar(&hub, &nick, &hash)
                            .await
                            .map(|bytes| Event::Avatar(hash, bytes, true))
                    } else if open {
                        engine
                            .browse_peer_filelist(&hub, &nick)
                            .await
                            .map(|name| Event::List(name, true))
                    } else {
                        engine
                            .fetch_peer_filelist(&hub, &nick)
                            .await
                            .map(|name| Event::List(name, open))
                    };
                    let result = result.unwrap_or_else(|e| Event::Notice(e.to_string()));
                    let _ = tx.send(Event::PeerResult(Box::new(result)));
                });
            }
            _ => {
                let text = match command {
                    "nick" => nick,
                    "cid" => cid,
                    "ip" => ip,
                    _ => format!(
                        "{}\n{} · {}\nКлиент {} · {} · {}\n{} · {} слотов\nIP {} · {}\nCID {}\nEmail {}",
                        user.nick, hub, user.description, user.client, user.connection,
                        match (user.tcp_active, user.peer_tls) {
                            (Some(true), true) => "Активный · TLS",
                            (Some(false), true) => "Пассивный · TLS",
                            (Some(true), false) => "Активный",
                            (Some(false), false) => "Пассивный",
                            (None, true) => "TLS",
                            (None, false) => "Режим неизвестен",
                        },
                        models::format_bytes(user.share_bytes), user.slots, user.ip, user.country,
                        user.cid, user.email,
                    ),
                };
                ensure!(!text.is_empty(), "Хаб не передал эти сведения");
                self.copy(text)?;
                ui.set_notice("Скопировано".into());
            }
        }
        Ok(())
    }
    fn load_visible_images(&mut self, ui: &MainWindow) {
        for hub in &self.snapshot.hubs {
            if !hub.image_url.is_empty() {
                let norm = dc_proto::HubUrl::parse(&hub.url)
                    .map(|u| u.normalized())
                    .unwrap_or_else(|_| hub.url.clone());
                self.hub_images.insert(norm, hub.image_url.clone());
                self.hub_images
                    .insert(hub.url.clone(), hub.image_url.clone());
            }
        }
        if ui.get_show_hub_images() && !self.image_pending && self.attempted_images.len() < 512 {
            let from_catalog = self
                .snapshot
                .public_hubs
                .iter()
                .filter(|hub| ui.get_page() <= 1 && !hub.image_url.is_empty())
                .take(64)
                .map(|hub| hub.image_url.as_str());
            let next = self
                .snapshot
                .hubs
                .iter()
                .map(|hub| hub.image_url.as_str())
                .chain(from_catalog)
                .find(|url| !url.is_empty() && !self.attempted_images.contains(*url));
            if let Some(url) = next.map(str::to_owned) {
                self.attempted_images.insert(url.clone());
                self.image_pending = true;
                let (engine, tx) = (self.engine.clone(), self.tx.clone());
                tokio::spawn(async move {
                    let bytes = engine.fetch_hub_image(&url).await.ok();
                    let _ = tx.send(Event::HubImage(bytes.map(|bytes| (url, bytes))));
                });
            }
        }
        if !ui.get_auto_user_avatars() || !matches!(ui.get_page(), 2 | 3) || ui.get_menu_open() {
            return;
        }
        let Some(hub) = self
            .snapshot
            .hubs
            .iter()
            .find(|hub| hub.url == ui.get_hub().as_str() && hub.connected)
            .cloned()
        else {
            return;
        };
        let cached: Vec<(String, Vec<u8>)> = hub
            .users
            .iter()
            .filter(|u| {
                !u.avatar_tth.is_empty()
                    && !self.avatars.contains_key(&u.avatar_tth)
                    && !self.attempted_avatars.contains(&u.avatar_tth)
            })
            .take(32)
            .filter_map(|u| {
                let bytes = self.engine.cached_avatar_bytes(&u.avatar_tth)?;
                Some((u.avatar_tth.clone(), bytes))
            })
            .collect();
        for (hash, bytes) in cached {
            self.attempted_avatars.insert(hash.clone());
            let _ = self.event(ui, Event::Avatar(hash, bytes, false));
        }

        if self.manual_peer_jobs > 0 || self.attempted_avatars.len() >= 512 {
            return;
        }
        while self.avatar_jobs < 4 {
            let next = hub
                .messages
                .iter()
                .rev()
                .take(48)
                .filter_map(|msg| hub.users.iter().find(|u| u.nick == msg.from))
                .chain(hub.users.iter().filter(|u| !u.avatar_tth.is_empty()))
                .find(|u| {
                    !u.avatar_tth.is_empty()
                        && !self.attempted_avatars.contains(&u.avatar_tth)
                        && !self.avatars.contains_key(&u.avatar_tth)
                });
            let Some(user) = next else {
                break;
            };
            let (url, nick, hash) = (hub.url.clone(), user.nick.clone(), user.avatar_tth.clone());
            self.attempted_avatars.insert(hash.clone());
            self.avatar_jobs += 1;
            let (engine, tx) = (self.engine.clone(), self.tx.clone());
            tokio::spawn(async move {
                let image = tokio::time::timeout(
                    Duration::from_secs(8),
                    engine.fetch_avatar(&url, &nick, &hash),
                )
                .await
                .ok()
                .and_then(Result::ok)
                .map(|bytes| (hash, bytes));
                let _ = tx.send(Event::AutoAvatar(image));
            });
        }
    }

    fn advance_user_command(&mut self, ui: &MainWindow) {
        let Some(command) = &self.pending_command else {
            return;
        };
        if let Some(prompt) = command.prompts.get(command.answers.len()) {
            ui.set_command_prompt_label(command.label.clone().into());
            ui.set_command_prompt_question(prompt.clone().into());
            ui.set_command_prompt_value("".into());
            ui.set_command_prompt_open(true);
            return;
        }
        let Some(command) = self.pending_command.take() else {
            return;
        };
        ui.set_command_prompt_open(false);
        let engine = self.engine.clone();
        let tx = self.tx.clone();
        tokio::spawn(async move {
            let result = engine
                .run_user_command(&command.hub, command.nick, command.label, command.answers)
                .await;
            let _ = tx.send(Event::Notice(match result {
                Ok(()) => "Команда отправлена".to_owned(),
                Err(error) => error.to_string(),
            }));
        });
    }

    fn action(&mut self, ui: &MainWindow, command: &str, value: &str) -> Result<()> {
        let value = value.trim();
        let engine = self.engine.clone();
        let tx = self.tx.clone();
        match command {
            "grant-slot" | "get-list" | "browse-list" | "get-avatar" | "pm" | "pm-direct"
            | "mention" | "favorite-user" | "mute" | "nick" | "cid" | "ip" | "info"
            | "fdcx-verify" => {
                self.member_action(ui, command, value)?;
            }
            "hub-user-command" => {
                let hub = ui.get_hub().to_string();
                let nick = ui.get_member().title.to_string();
                let command = self
                    .snapshot
                    .hubs
                    .iter()
                    .find(|h| h.url == hub && h.connected)
                    .and_then(|h| h.commands.iter().find(|command| command.label == value))
                    .context("Команда хаба больше недоступна")?;
                self.pending_command = Some(PendingUserCommand {
                    hub,
                    nick,
                    label: command.label.clone(),
                    prompts: command.prompts.clone(),
                    answers: Vec::new(),
                });
                self.advance_user_command(ui);
            }
            "command-answer" => {
                if let Some(command) = &mut self.pending_command {
                    command
                        .answers
                        .push(ui.get_command_prompt_value().to_string());
                    self.advance_user_command(ui);
                }
            }
            "command-cancel" => {
                self.pending_command = None;
                ui.set_command_prompt_open(false);
            }
            "chat-magnet" => {
                let key = chat_key(ui);
                let uri = value.to_owned();
                tokio::spawn(async move {
                    let message = match engine.add_magnet_from_chat(&key.0, &key.1, &uri).await {
                        Ok(true) => "Вложение получено через CCPM".into(),
                        Ok(false) => "Файл в очереди".into(),
                        Err(error) => error.to_string(),
                    };
                    let _ = tx.send(Event::Notice(message));
                });
            }
            "connect" => {
                ensure!(!value.is_empty(), "Введите адрес хаба или magnet-ссылку");
                let url = value.to_owned();
                if url.starts_with("magnet:?") {
                    tokio::spawn(async move {
                        let message = match engine.add_magnet(&url).await {
                            Ok(_) => "Файл в очереди".into(),
                            Err(e) => e.to_string(),
                        };
                        let _ = tx.send(Event::Notice(message));
                    });
                } else {
                    dc_proto::HubUrl::parse(&url)?;
                    let backups = self
                        .snapshot
                        .favorites
                        .iter()
                        .find(|f| f.address == url)
                        .map(|h| h.failover_addresses.clone())
                        .unwrap_or_default();
                    tokio::spawn(async move {
                        let event = match engine.connect_hub(&url, backups).await {
                            Ok(()) => Event::Connected(url),
                            Err(e) => Event::Notice(e.to_string()),
                        };
                        let _ = tx.send(event);
                    });
                }
            }
            "hub" => {
                self.switch_chat(ui, value, "");
                self.navigate(ui, 2);
            }
            "disconnect" => {
                let url = value.to_owned();
                tokio::spawn(async move {
                    engine.disconnect_hub(&url).await;
                });
            }
            "pm-tab" => self.switch_chat(ui, &ui.get_hub(), value),
            "close-pm-tab" => {
                let hub = ui.get_hub().to_string();
                let key = (hub.clone(), value.to_owned());
                self.pinned_pm.remove(&key);
                self.closed_pm.insert(key, chrono::Utc::now().timestamp());
                if ui.get_recipient().as_str() == value {
                    self.switch_chat(ui, &hub, "");
                }
            }
            "public" => self.switch_chat(ui, &ui.get_hub(), ""),
            "send" => {
                ensure!(
                    !value.is_empty() && ui.get_online(),
                    "Для отправки нужны подключение и текст"
                );
                let key = chat_key(ui);
                if value == "/ccpm" && !key.1.is_empty() {
                    ui.set_draft("".into());
                    tokio::spawn(async move {
                        let notice = match engine.open_nmdc_private_channel(&key.0, &key.1).await {
                            Ok(()) => "Запрошен прямой личный чат".into(),
                            Err(error) => error.to_string(),
                        };
                        let _ = tx.send(Event::Notice(notice));
                    });
                    return Ok(());
                }
                if value == "/fdcx-hub" {
                    let wallet = self
                        .snapshot
                        .hubs
                        .iter()
                        .find(|hub| hub.url == key.0)
                        .and_then(|hub| hub.fdcx.clone())
                        .context("Хаб не объявил адрес FDCX")?;
                    let trust = if wallet.pinned_hub {
                        "Отпечаток хаба закреплён."
                    } else {
                        "Отпечаток хаба не закреплён."
                    };
                    self.copy(format!(
                        "{}\nOP_RETURN {}\nМинимум для объявления: {} FDCX\n{trust}",
                        wallet.address, wallet.payer_tag, wallet.minimum_tip
                    ))?;
                    ui.set_notice(format!("Скопировано {}. {trust}", wallet.address).into());
                    ui.set_draft("".into());
                    return Ok(());
                }
                if let Some(txid) = value.strip_prefix("/fdcx-tip ") {
                    let txid = txid.trim().to_owned();
                    ui.set_draft("".into());
                    tokio::spawn(async move {
                        let notice = match engine.report_fdcx_tip(&key.0, &txid).await {
                            Ok(()) => "Уведомление о платеже FDCX передано хабу".into(),
                            Err(error) => error.to_string(),
                        };
                        let _ = tx.send(Event::Notice(notice));
                    });
                    return Ok(());
                }
                let text = value.to_owned();
                ui.set_draft("".into());
                tokio::spawn(async move {
                    let sent = if key.1.is_empty() {
                        engine.send_hub_message(&key.0, &text).await
                    } else {
                        engine.send_pm(&key.0, &key.1, &text).await
                    };
                    if let Err(e) = sent {
                        let _ = tx.send(Event::Failed(key, text, e.to_string()));
                    }
                });
            }
            "attach" | "drop" => {
                if let Some(path) = if command == "drop" {
                    Some(std::path::PathBuf::from(value))
                } else {
                    rfd::FileDialog::new().pick_file()
                } {
                    let link = engine.add_temp_chat_share(&path, &ui.get_hub())?;
                    ui.set_draft(
                        format!("{} {}", ui.get_draft(), link.to_uri())
                            .trim_start()
                            .into(),
                    );
                }
            }
            "probe-ports" => {
                let hub = ui.get_diagnostics_hub().to_string();
                let hub = if hub.is_empty() {
                    ui.get_hub().to_string()
                } else {
                    hub
                };
                ensure!(!hub.is_empty(), "Выберите подключённый NMDC-хаб");
                tokio::spawn(async move {
                    let result = engine.probe_nmdc_ports(&hub).await;
                    let message = match result {
                        Ok(()) => "Проверка отправлена. Результат появится в журнале.".to_owned(),
                        Err(error) => error.to_string(),
                    };
                    let _ = tx.send(Event::Notice(message));
                });
            }
            "refresh" if !ui.get_busy() => {
                let source = if ui.get_page() == 0 {
                    ui.get_catalog_source()
                        .checked_sub(1)
                        .and_then(|index| usize::try_from(index).ok())
                } else {
                    None
                };
                ui.set_busy(true);
                tokio::spawn(async move {
                    let (count, errors) = engine.refresh_catalog_source(source).await;
                    let _ = tx.send(Event::Catalog(count, errors));
                });
            }
            "choose-profile-avatar" => {
                let Some(path) = rfd::FileDialog::new()
                    .add_filter(
                        "Изображения",
                        &["png", "jpg", "jpeg", "webp", "gif", "bmp", "ico"],
                    )
                    .pick_file()
                else {
                    return Ok(());
                };
                ensure!(
                    std::fs::metadata(&path)?.len() <= 16 * 1024 * 1024,
                    "Изображение больше 16 МиБ"
                );
                let mut reader = image::ImageReader::open(&path)?.with_guessed_format()?;
                let mut limits = image::Limits::default();
                limits.max_image_width = Some(4096);
                limits.max_image_height = Some(4096);
                limits.max_alloc = Some(64 * 1024 * 1024);
                reader.limits(limits);
                let mut picture = reader.decode()?;
                let side = picture.width().min(picture.height());
                ensure!(side > 0, "Пустое изображение");
                let cropped = picture.crop(
                    (picture.width() - side) / 2,
                    (picture.height() - side) / 2,
                    side,
                    side,
                );
                let avatar = cropped.resize_exact(96, 96, image::imageops::FilterType::Lanczos3);
                let mut encoded = std::io::Cursor::new(Vec::new());
                avatar.write_to(&mut encoded, image::ImageFormat::Png)?;
                engine.update_profile_avatar(Some(encoded.into_inner()))?;
                ui.set_profile_avatar(slint::Image::load_from_path(&engine.profile_avatar_path())?);
                ui.set_notice("Аватар сохранён".into());
            }
            "clear-profile-avatar" => {
                engine.update_profile_avatar(None)?;
                ui.set_profile_avatar(slint::Image::default());
                ui.set_notice("Аватар удалён".into());
            }
            "save-favorite" => {
                let key = ui.get_favorite_key().to_string();
                let mut hub = self
                    .snapshot
                    .favorites
                    .iter()
                    .find(|hub| hub.address == key)
                    .cloned()
                    .context("Хаб удалён из избранного")?;
                hub.name = ui.get_favorite_name().trim().to_owned();
                hub.address = ui.get_favorite_address().trim().to_owned();
                hub.nick = ui.get_favorite_nick().trim().to_owned();
                hub.password = ui.get_favorite_password().to_string();
                hub.encoding = ui.get_favorite_encoding().trim().to_owned();
                hub.failover_addresses = ui
                    .get_favorite_backups()
                    .split(',')
                    .map(str::trim)
                    .filter(|address| !address.is_empty())
                    .map(str::to_owned)
                    .collect();
                hub.auto_connect = ui.get_favorite_autoconnect();
                engine.update_favorite_hub(&key, hub)?;
                self.snapshot = engine.snapshot();
                ui.set_favorite_password("".into());
                ui.set_favorite_editor(false);
            }
            "favorite" => {
                ensure!(!value.is_empty(), "Введите адрес хаба в верхней строке");
                dc_proto::HubUrl::parse(value)?;
                engine.add_favorite_hub(FavoriteHub {
                    name: value.to_owned(),
                    address: value.to_owned(),
                    ..Default::default()
                })?;
                ui.set_notice("Хаб сохранён".into());
            }
            "search" => {
                ensure!(!value.is_empty(), "Введите поисковый запрос");
                let tth = value
                    .to_ascii_uppercase()
                    .parse::<dc_proto::TthValue>()
                    .ok()
                    .map(|t| t.to_base32());
                let target = ui.get_search_hub().to_string();
                let target = (!target.is_empty() && target != "Все хабы").then_some(target);
                ensure!(
                    self.snapshot
                        .hubs
                        .iter()
                        .any(|h| h.connected && target.as_ref().is_none_or(|url| url == &h.url))
                        || (target.is_none() && tth.is_some() && self.snapshot.dht_nodes > 0),
                    "Для этого запроса подключитесь к хабу"
                );
                let query = SearchQuery {
                    text: if tth.is_some() {
                        String::new()
                    } else {
                        value.to_owned()
                    },
                    tth,
                    ..Default::default()
                };
                self.history.retain(|q| q != value);
                self.history.insert(0, value.to_owned());
                self.history.truncate(16);
                ui.set_history(models::strings(
                    std::iter::once("История".to_owned()).chain(self.history.clone()),
                ));
                ui.set_notice("".into());
                ui.set_filter("".into());
                self.searched = true;
                if let Some(tab) = self
                    .search_tabs
                    .iter_mut()
                    .find(|t| t.id == self.active_search_tab)
                {
                    tab.title = value.chars().take(24).collect();
                    tab.query = value.to_owned();
                    tab.results.clear();
                    tab.searched = true;
                }
                engine.clear_search_results();
                self.snapshot.search_results.clear();
                tokio::spawn(async move {
                    engine.search_on_hub(query, target.as_deref()).await;
                });
            }
            "spy-toggle-pause" => {
                let next = !engine.search_spy_paused();
                engine.set_search_spy_paused(next);
                ui.set_search_spy_paused(next);
            }
            "spy-clear" => {
                engine.clear_search_spy();
                self.snapshot.search_spy.clear();
            }
            "new-search-tab" => {
                let id = self.next_search_tab_id;
                self.next_search_tab_id += 1;
                self.search_tabs.push(SearchTab {
                    id,
                    title: format!("Поиск {id}"),
                    query: String::new(),
                    results: Vec::new(),
                    searched: false,
                });
                self.active_search_tab = id;
                self.searched = false;
                ui.set_query("".into());
                ui.set_filter("".into());
            }
            "switch-search-tab" => {
                if let Ok(id) = value.parse::<usize>() {
                    if let Some(tab) = self.search_tabs.iter().find(|t| t.id == id) {
                        self.active_search_tab = id;
                        self.searched = tab.searched;
                        ui.set_query(tab.query.clone().into());
                        ui.set_filter("".into());
                    }
                }
            }
            "close-search-tab" => {
                if self.search_tabs.len() > 1 {
                    if let Ok(id) = value.parse::<usize>() {
                        self.search_tabs.retain(|t| t.id != id);
                        if self.active_search_tab == id {
                            if let Some(first) = self.search_tabs.first() {
                                self.active_search_tab = first.id;
                                self.searched = first.searched;
                                ui.set_query(first.query.clone().into());
                            }
                        }
                    }
                }
            }
            "add-ip-rule" => {
                let cidr = value.trim();
                ensure!(!cidr.is_empty(), "Введите IP или маску CIDR");
                let mut probe = dc_core::IpFilter::new();
                ensure!(probe.add_cidr(cidr, ""), "Некорректный формат IP/CIDR");
                let mut c = engine.config();
                if !c.ip_filter_rules.iter().any(|r| r == cidr) {
                    c.ip_filter_rules.push(cidr.to_owned());
                    engine.save_config(c)?;
                }
                ui.set_ip_rule("".into());
                settings::load(ui, &engine.config());
            }
            "remove-ip-rule" => {
                if let Ok(idx) = value.parse::<usize>() {
                    let mut c = engine.config();
                    if idx < c.ip_filter_rules.len() {
                        c.ip_filter_rules.remove(idx);
                        engine.save_config(c)?;
                        settings::load(ui, &engine.config());
                    }
                }
            }
            "add-adl-rule" => {
                let pattern = value.trim();
                ensure!(!pattern.is_empty(), "Введите шаблон ADL Search");
                let is_regex = ui.get_adl_regex();
                let mut c = engine.config();
                c.adl_rules.push(dc_storage::AdlRuleRecord {
                    name: pattern.chars().take(24).collect(),
                    pattern: pattern.to_owned(),
                    is_regex,
                    min_size: None,
                    max_size: None,
                    target_folder: pattern.chars().take(24).collect(),
                    enabled: true,
                });
                engine.save_config(c)?;
                ui.set_adl_pattern("".into());
                settings::load(ui, &engine.config());
            }
            "remove-adl-rule" => {
                if let Ok(idx) = value.parse::<usize>() {
                    let mut c = engine.config();
                    if idx < c.adl_rules.len() {
                        c.adl_rules.remove(idx);
                        engine.save_config(c)?;
                        settings::load(ui, &engine.config());
                    }
                }
            }
            "clear" => {
                engine.clear_search_results();
                self.snapshot.search_results.clear();
                self.searched = false;
                if let Some(tab) = self
                    .search_tabs
                    .iter_mut()
                    .find(|t| t.id == self.active_search_tab)
                {
                    tab.results.clear();
                    tab.searched = false;
                }
                ui.set_query("".into());
                ui.set_filter("".into());
            }
            "refresh-members" => {
                self.attempted_avatars.clear();
                let hub = ui.get_hub().to_string();
                if !hub.is_empty() {
                    tokio::spawn(async move {
                        engine.request_hub_user_ips(&hub).await;
                    });
                    ui.set_notice("Запрос IP и аватаров участников…".into());
                }
            }
            "layout" => {
                let mut c = engine.config();
                c.compact_ui = ui.get_compact();
                c.minimize_to_tray = ui.get_minimize_to_tray();
                c.reopen_hubs_on_start = ui.get_reopen_hubs();
                c.notify_on_pm = ui.get_notify_pm();
                c.notify_on_download = ui.get_notify_dl();
                c.user_col_share = ui.get_col_share();
                c.user_col_country = ui.get_col_country();
                c.user_col_ip = ui.get_col_ip();
                c.user_col_client = ui.get_col_client();
                c.user_col_description = ui.get_col_desc();
                c.log_public_chats = ui.get_log_public_chats();
                c.log_private_chats = ui.get_log_private_chats();
                c.show_hub_images = ui.get_show_hub_images();
                c.auto_user_avatars = ui.get_auto_user_avatars();
                c.dark_theme = ui.get_dark();
                c.show_transfer_dock = ui.get_dock();
                c.transfer_dock_height = ui.get_dock_height().round() as u32;
                c.transfer_dock_eta = ui.get_dock_eta();
                c.transfer_dock_size = ui.get_dock_size();
                engine.save_config(c)?;
            }
            "randomize-ports" => {
                let mut c = engine.config();
                c.randomize_ports();
                engine.save_config(c)?;
                settings::load(ui, &engine.config());
                ui.set_notice("Порты рандомизированы, обновляем UPnP…".into());
                tokio::spawn(async move {
                    let status = engine.reapply_network_ports().await;
                    let _ = tx.send(Event::Notice(status));
                });
            }
            "save" => {
                let prev = engine.config();
                let updated = settings::read(ui, prev.clone())?;
                let net_changed = updated.incoming_mode != prev.incoming_mode
                    || updated.tcp_port != prev.tcp_port
                    || updated.udp_port != prev.udp_port
                    || updated.tls_port != prev.tls_port
                    || updated.external_ip != prev.external_ip;
                let (away, away_message) = (updated.away, updated.away_message.clone());
                engine.save_config(updated)?;
                settings::load(ui, &engine.config());
                tokio::spawn(async move {
                    let _ = engine.set_away(away, away_message).await;
                    if net_changed {
                        let status = engine.reapply_network_ports().await;
                        let _ = tx.send(Event::Notice(status));
                    }
                });
                ui.set_notice("Настройки сохранены".into());
            }
            "reset" => {
                settings::load(ui, &engine.config());
                ui.set_notice("".into());
            }
            "geo" => {
                ui.set_notice("Обновление GeoIP…".into());
                tokio::spawn(async move {
                    let result = engine
                        .update_geoip()
                        .await
                        .map(|_| "GeoIP обновлена".to_owned())
                        .unwrap_or_else(|e| e.to_string());
                    let _ = tx.send(Event::Notice(result));
                });
            }
            "scan" => {
                engine.refresh_share_async();
                ui.set_notice("Начато индексирование".into());
            }
            "share" | "download" | "incomplete" | "import" => {
                if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                    let path = dir.to_string_lossy();
                    match command {
                        "share" => {
                            engine.add_share_dir(
                                dir.file_name().and_then(|v| v.to_str()).unwrap_or("Share"),
                                &path,
                            )?;
                            engine.refresh_share_async();
                        }
                        "download" => ui.set_download(path.as_ref().into()),
                        "incomplete" => ui.set_incomplete(path.as_ref().into()),
                        _ => {
                            let report = engine.migrate_legacy(&dir)?;
                            settings::load(ui, &engine.config());
                            ui.set_notice(
                                format!(
                                    "Импортировано папок: {}, хабов: {}, файлов: {}",
                                    report.share_dirs_imported,
                                    report.favorite_hubs_imported,
                                    report.queue_items_imported
                                )
                                .into(),
                            );
                        }
                    }
                }
            }
            "preview" | "open" => {
                let file = if command == "open" {
                    let Some(path) = rfd::FileDialog::new()
                        .add_filter("DC", &["xml", "bz2", "zst", "zstd"])
                        .pick_file()
                    else {
                        return Ok(());
                    };
                    Some(path)
                } else {
                    None
                };
                ui.set_notice("Чтение файллиста…".into());
                tokio::task::spawn_blocking(move || {
                    let result = match file {
                        Some(path) => engine.open_local_filelist(&path),
                        None => engine.preview_own_filelist(),
                    };
                    let _ = tx.send(
                        result
                            .map(|name| Event::List(name, true))
                            .unwrap_or_else(|e| Event::Notice(e.to_string())),
                    );
                });
            }
            "list" => {
                ui.set_list_name(value.into());
                self.path.clear();
                ui.set_folder("/".into());
            }
            "up" => {
                self.path.pop();
                ui.set_folder(format!("/{}", self.path.join("/")).into());
            }
            "batch" => {
                let directory = self.current_dir(ui).context("Откройте файллист")?.clone();
                let list = ui.get_list_name().to_string();
                ui.set_notice("Добавляю папку в очередь…".into());
                tokio::task::spawn_blocking(move || {
                    let (queued, skipped) = engine.queue_filelist_tree(&list, &directory);
                    let _ = tx.send(Event::Notice(format!(
                        "В очереди {queued} · Пропущено {skipped}"
                    )));
                });
            }
            _ => {}
        }
        Ok(())
    }

    fn row_action(&mut self, ui: &MainWindow, command: &str, index: usize) -> Result<()> {
        let row = ui.get_rows().row_data(index).context("Список обновился")?;
        let key = row.key.as_str();
        let engine = &self.engine;
        match command {
            "edit-favorite" => {
                let hub = self
                    .snapshot
                    .favorites
                    .iter()
                    .find(|hub| hub.address == key)
                    .context("Хаб удалён из избранного")?;
                ui.set_favorite_key(hub.address.clone().into());
                ui.set_favorite_name(hub.name.clone().into());
                ui.set_favorite_address(hub.address.clone().into());
                ui.set_favorite_nick(hub.nick.clone().into());
                ui.set_favorite_password(hub.password.clone().into());
                ui.set_favorite_encoding(hub.encoding.clone().into());
                ui.set_favorite_backups(hub.failover_addresses.join(", ").into());
                ui.set_favorite_autoconnect(hub.auto_connect);
                ui.set_favorite_editor(true);
            }
            "star" if row.selected => engine.remove_favorite_hub(key)?,
            "star" => engine.add_favorite_hub(FavoriteHub {
                name: row.title.to_string(),
                address: key.into(),
                ..Default::default()
            })?,
            "unshare" => {
                engine.remove_share_dir(key)?;
                engine.refresh_share_async();
            }
            "remove" => {
                engine.remove_queue_item(key)?;
            }
            "pause-queue" => {
                engine
                    .storage()
                    .set_queue_priority(key, if row.tone <= 0 { 3 } else { 0 })?;
            }
            "priority" => {
                engine.storage().set_queue_priority(
                    key,
                    match row.tone {
                        3 => 5,
                        4.. => 1,
                        _ => 3,
                    },
                )?;
            }
            "copy" => {
                let text = if ui.get_page() < 2 || (ui.get_page() == 3 && ui.get_search_spy_mode())
                {
                    key.to_owned()
                } else {
                    dc_proto::MagnetLink::new(
                        key.parse()?,
                        Some(row.number.parse()?),
                        Some(row.title.to_string()),
                    )
                    .to_uri()
                };
                self.copy(text)?;
                ui.set_notice("Скопировано".into());
                return Ok(());
            }
            "open" if ui.get_page() == 3 && ui.get_search_spy_mode() => {
                ui.set_search_spy_mode(false);
                ui.set_query(key.into());
                return self.action(ui, "search", key);
            }
            "open" if ui.get_page() < 2 => return self.action(ui, "connect", key),
            "open" if ui.get_page() == 5 && row.selected => {
                self.path.push(row.title.to_string());
                ui.set_folder(format!("/{}", self.path.join("/")).into());
            }
            "open" if ui.get_page() == 4 && ui.get_transfers_page() == 3 => {
                let parent = Path::new(key)
                    .parent()
                    .filter(|p| p.is_dir())
                    .context("Папка недоступна")?;
                let program = if cfg!(windows) {
                    "explorer.exe"
                } else if cfg!(target_os = "macos") {
                    "open"
                } else {
                    "xdg-open"
                };
                std::process::Command::new(program)
                    .arg(parent.canonicalize()?)
                    .spawn()?;
            }
            "open" | "save" if matches!(ui.get_page(), 3 | 5) && !key.is_empty() => {
                let size = row.number.parse()?;
                if command == "save" {
                    let Some(folder) = rfd::FileDialog::new().pick_folder() else {
                        return Ok(());
                    };
                    if ui.get_page() == 5 {
                        engine.queue_filelist_entry(
                            &ui.get_list_name(),
                            key,
                            &row.title,
                            size,
                            Some(&folder),
                        )?;
                    } else {
                        engine.add_queue_item_in(key, &row.title, size, &folder)?;
                    }
                } else if ui.get_page() == 5 {
                    engine.queue_filelist_entry(
                        &ui.get_list_name(),
                        key,
                        &row.title,
                        size,
                        None,
                    )?;
                } else {
                    engine.add_queue_item(key, &row.title, size)?;
                }
                ui.set_notice(format!("В очереди: {}", row.title).into());
            }
            _ => {}
        }
        self.snapshot = engine.snapshot();
        Ok(())
    }
}

fn report(ui: &MainWindow, result: Result<()>) {
    if let Err(error) = result {
        ui.set_notice(error.to_string().into());
    }
}

pub fn run(engine: DcEngineHandle) -> Result<()> {
    let ui = MainWindow::new()?;
    if let Ok(avatar) = slint::Image::load_from_path(&engine.profile_avatar_path()) {
        ui.set_profile_avatar(avatar);
    }
    let snapshot = engine.snapshot();
    settings::load(&ui, &snapshot.config);
    ui.set_version(env!("CARGO_PKG_VERSION").into());
    ui.set_sort(1);
    ui.set_folder("/".into());
    ui.set_targets(models::strings(["Все хабы".to_owned()]));
    ui.set_search_hub("Все хабы".into());
    let (tx, rx) = mpsc::channel();
    let last_finished_id = engine
        .finished_transfers(1)
        .first()
        .map(|f| f.id)
        .unwrap_or(0);
    let mut state = State {
        muted: snapshot.config.ignored_users.iter().cloned().collect(),
        snapshot,
        engine: engine.clone(),
        read: HashMap::new(),
        searched: false,
        search_tabs: vec![SearchTab {
            id: 1,
            title: "Поиск 1".into(),
            query: String::new(),
            results: Vec::new(),
            searched: false,
        }],
        active_search_tab: 1,
        next_search_tab_id: 2,
        last_pm_ts: chrono::Utc::now().timestamp(),
        last_finished_id,
        avatars: HashMap::new(),
        hub_images: HashMap::new(),
        attempted_images: Default::default(),
        attempted_avatars: Default::default(),
        image_pending: false,
        manual_peer_jobs: 0,
        pinned_pm: Default::default(),
        closed_pm: HashMap::new(),
        avatar_jobs: 0,
        drafts: HashMap::new(),
        files: HashMap::new(),
        path: vec![],
        history: vec![],
        tx,
        clipboard: None,
        pending_command: None,
    };
    if state.snapshot.config.reopen_hubs_on_start {
        let engine = engine.clone();
        tokio::spawn(async move {
            engine.reconnect_saved_hubs().await;
        });
    }
    if state.snapshot.public_hubs.is_empty() {
        state.action(&ui, "refresh", "")?;
    }
    for uri in std::env::args()
        .skip(1)
        .filter(|s| s.starts_with("magnet:?") || s.contains("://"))
    {
        report(&ui, state.action(&ui, "connect", &uri));
    }
    models::render(&ui, &state);
    let state = Rc::new(RefCell::new(state));
    let weak = ui.as_weak();
    let shared = state.clone();
    ui.on_navigate(move |page| shared.borrow_mut().navigate(&weak.unwrap(), page));
    let weak = ui.as_weak();
    let shared = state.clone();
    ui.on_action(move |command, value| {
        let ui = weak.unwrap();
        let mut state = shared.borrow_mut();
        report(&ui, state.action(&ui, &command, &value));
        models::render(&ui, &state);
    });
    let weak = ui.as_weak();
    ui.on_save_layout(move || weak.unwrap().invoke_action("layout".into(), "".into()));
    let weak = ui.as_weak();
    let shared = state.clone();
    ui.on_row_action(move |cmd, index| {
        let ui = weak.unwrap();
        let mut state = shared.borrow_mut();
        report(&ui, state.row_action(&ui, &cmd, index as usize));
        models::render(&ui, &state);
    });
    let (send, receive) = mpsc::sync_channel(1);
    let worker = tokio::spawn(async move {
        loop {
            if send
                .try_send(engine.snapshot())
                .is_err_and(|e| matches!(e, mpsc::TrySendError::Disconnected(_)))
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(450)).await;
        }
    });
    let tray = crate::tray::TrayHandle::start();
    let quitting = std::rc::Rc::new(std::cell::Cell::new(false));
    let timer = Timer::default();
    let weak = ui.as_weak();
    let quitting_timer = quitting.clone();
    timer.start(TimerMode::Repeated, Duration::from_millis(180), move || {
        let ui = weak.unwrap();
        while let Some(cmd) = tray.try_recv() {
            match cmd {
                crate::tray::TrayCommand::Toggle => {
                    let _ = slint::winit_030::WinitWindowAccessor::with_winit_window(
                        ui.window(),
                        |w| {
                            let show = !w.is_visible().unwrap_or(true);
                            w.set_visible(show);
                            if show {
                                w.set_minimized(false);
                                w.focus_window();
                            }
                        },
                    );
                }
                crate::tray::TrayCommand::Quit => {
                    quitting_timer.set(true);
                    let _ = slint::quit_event_loop();
                }
            }
        }
        let mut state = state.borrow_mut();
        if let Ok(mut snapshot) = receive.try_recv() {
            snapshot.hubs.sort_by(|a, b| a.url.cmp(&b.url));
            if ui.get_notify_pm() {
                let mut max_ts = state.last_pm_ts;
                for hub in &snapshot.hubs {
                    for m in &hub.messages {
                        if m.is_pm && !m.outgoing && m.timestamp > state.last_pm_ts {
                            max_ts = max_ts.max(m.timestamp);
                            let viewing = ui.get_page() == 2
                                && ui.get_hub().as_str() == hub.url
                                && ui.get_recipient().as_str() == m.from;
                            if !viewing {
                                tray.notify(&format!("ЛС от {}", m.from), &m.text);
                            }
                        }
                    }
                }
                state.last_pm_ts = max_ts;
            }
            if ui.get_notify_dl() {
                if let Some(latest) = state.engine.finished_transfers(1).first() {
                    if latest.id > state.last_finished_id && latest.direction == "download" {
                        state.last_finished_id = latest.id;
                        let name = std::path::Path::new(&latest.path)
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| latest.path.clone());
                        tray.notify("Загрузка завершена", &name);
                    }
                }
            }
            if !snapshot.search_results.is_empty() {
                let active_id = state.active_search_tab;
                if let Some(tab) = state.search_tabs.iter_mut().find(|t| t.id == active_id) {
                    tab.results = snapshot.search_results.clone();
                }
            }
            state.snapshot = snapshot;
            let hub = ui.get_hub();
            if !state.snapshot.hubs.iter().any(|h| h.url == hub.as_str()) {
                let url = state
                    .snapshot
                    .hubs
                    .first()
                    .map(|h| h.url.clone())
                    .unwrap_or_default();
                if url != hub.as_str() {
                    state.switch_chat(&ui, &url, "");
                }
            }
        }
        for event in rx.try_iter() {
            report(&ui, state.event(&ui, event));
        }
        state.load_visible_images(&ui);
        if ui.get_page() == 2 {
            let url = ui.get_hub().to_string();
            if let Some(ts) = state
                .snapshot
                .hubs
                .iter()
                .find(|h| h.url == url)
                .and_then(|h| h.messages.last())
                .map(|m| m.timestamp)
            {
                state.read.insert(url, ts);
            }
        }
        models::render(&ui, &state);
    });
    use slint::winit_030::{winit::event::WindowEvent, EventResult, WinitWindowAccessor};
    let weak = ui.as_weak();
    let quitting_close = quitting.clone();
    ui.window().on_close_requested(move || {
        if !quitting_close.get() {
            if let Some(ui) = weak.upgrade() {
                if ui.get_minimize_to_tray() {
                    let _ = ui.window().with_winit_window(|w| {
                        w.set_visible(false);
                    });
                    return slint::CloseRequestResponse::KeepWindowShown;
                }
            }
        }
        slint::CloseRequestResponse::HideWindow
    });
    let weak = ui.as_weak();
    let mut ctrl = false;
    ui.window().on_winit_window_event(move |_, event| {
        let Some(ui) = weak.upgrade() else {
            return EventResult::Propagate;
        };
        match event {
            WindowEvent::DroppedFile(path) if ui.get_page() == 2 && ui.get_online() => {
                ui.invoke_action("drop".into(), path.to_string_lossy().as_ref().into());
            }
            WindowEvent::ModifiersChanged(mods) => ctrl = mods.state().control_key(),
            WindowEvent::KeyboardInput { event, .. } if ctrl && event.state.is_pressed() => {
                use slint::winit_030::winit::keyboard::{KeyCode, PhysicalKey};
                match event.physical_key {
                    PhysicalKey::Code(KeyCode::KeyL) => ui.invoke_focus_address(),
                    PhysicalKey::Code(KeyCode::KeyK) => ui.invoke_navigate(3),
                    PhysicalKey::Code(KeyCode::KeyJ) => ui.invoke_navigate(4),
                    _ => return EventResult::Propagate,
                }
                return EventResult::PreventDefault;
            }
            _ => {}
        }
        EventResult::Propagate
    });
    let result = ui.run();
    worker.abort();
    result?;
    Ok(())
}

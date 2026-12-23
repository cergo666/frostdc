//! Comprehensive Hierarchical Tree Settings Window (Screenshot 5):
//! Left category tree with colored Phosphor icons, right config grid, bottom contextual help box,
//! live Connectivity Detection log (`Определить сейчас`), and OK / Применить / Отмена buttons.

use crate::app::{DcApp, SettingsPage};
use crate::icons::ic;
use crate::theme;
use dc_storage::IncomingMode;
use egui::{Color32, RichText, Rounding, Stroke};
use std::path::Path;
use std::sync::atomic::Ordering;

pub fn show_window(app: &mut DcApp, ctx: &egui::Context) {
    let mut open = app.settings_open;
    let mut action_save = false;
    let mut action_close = false;

    egui::Window::new(format!("{} Настройки", ic::GEAR))
        .open(&mut open)
        .default_size([900.0, 600.0])
        .min_size([720.0, 480.0])
        .resizable(true)
        .show(ctx, |ui| {
            // Bottom button bar
            egui::TopBottomPanel::bottom("settings_buttons").show_inside(ui, |ui| {
                ui.add_space(4.0);
                ui.horizontal(|ui| {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui.button(format!("{} Отмена", ic::X)).clicked() {
                            app.config_draft = app.snapshot.config.clone();
                            action_close = true;
                        }
                        if ui.button("Применить").clicked() {
                            action_save = true;
                        }
                        if ui.button(format!("{} ОК", ic::CHECK)).clicked() {
                            action_save = true;
                            action_close = true;
                        }
                    });
                });
            });

            // Left Tree Pane (Screenshot 5)
            egui::SidePanel::left("settings_tree_panel")
                .resizable(false)
                .exact_width(240.0)
                .show_inside(ui, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        let item = |ui: &mut egui::Ui,
                                    page: SettingsPage,
                                    cur: &mut SettingsPage,
                                    indent: f32,
                                    glyph: &str,
                                    color: Color32,
                                    label: &str| {
                            ui.horizontal(|ui| {
                                ui.add_space(indent);
                                let selected = *cur == page;
                                let resp =
                                    ui.selectable_label(selected, format!("{glyph}  {label}"));
                                if resp.clicked() {
                                    *cur = page;
                                }
                                let _ = color;
                            });
                        };

                        item(
                            ui,
                            SettingsPage::Personal,
                            &mut app.settings_page,
                            2.0,
                            ic::USER,
                            Color32::LIGHT_BLUE,
                            "Персональная информация",
                        );

                        item(
                            ui,
                            SettingsPage::ConnAuto,
                            &mut app.settings_page,
                            2.0,
                            ic::WIFI_HIGH,
                            Color32::LIGHT_BLUE,
                            "Подключение",
                        );
                        item(
                            ui,
                            SettingsPage::ConnManual,
                            &mut app.settings_page,
                            18.0,
                            ic::SLIDERS,
                            Color32::GRAY,
                            "Ручная конфигурация",
                        );
                        item(
                            ui,
                            SettingsPage::ConnBandwidth,
                            &mut app.settings_page,
                            18.0,
                            ic::GAUGE,
                            Color32::GRAY,
                            "Ограничение скорости",
                        );
                        item(
                            ui,
                            SettingsPage::ConnProxy,
                            &mut app.settings_page,
                            18.0,
                            ic::GLOBE,
                            Color32::GRAY,
                            "Прокси (SOCKS5)",
                        );

                        item(
                            ui,
                            SettingsPage::DownloadsFolders,
                            &mut app.settings_page,
                            2.0,
                            ic::ARROW_DOWN,
                            Color32::GREEN,
                            "Загрузки",
                        );
                        item(
                            ui,
                            SettingsPage::DownloadsLists,
                            &mut app.settings_page,
                            18.0,
                            ic::LIST_BULLETS,
                            Color32::GRAY,
                            "Хаблисты / DHT / GeoIP",
                        );
                        item(
                            ui,
                            SettingsPage::DownloadsQueue,
                            &mut app.settings_page,
                            18.0,
                            ic::STACK,
                            Color32::GRAY,
                            "Очередь и сегменты",
                        );

                        item(
                            ui,
                            SettingsPage::ShareFolders,
                            &mut app.settings_page,
                            2.0,
                            ic::ARROW_UP,
                            Color32::RED,
                            "Шара",
                        );
                        item(
                            ui,
                            SettingsPage::ShareFiltering,
                            &mut app.settings_page,
                            18.0,
                            ic::FUNNEL,
                            Color32::GRAY,
                            "Фильтрация (Skiplist)",
                        );

                        item(
                            ui,
                            SettingsPage::AppearTheme,
                            &mut app.settings_page,
                            2.0,
                            ic::PAINT_BRUSH,
                            Color32::YELLOW,
                            "Внешний вид",
                        );
                        item(
                            ui,
                            SettingsPage::AppearChat,
                            &mut app.settings_page,
                            18.0,
                            ic::CHAT_CIRCLE_TEXT,
                            Color32::GRAY,
                            "Стили и чат",
                        );
                        item(
                            ui,
                            SettingsPage::AppearWindows,
                            &mut app.settings_page,
                            18.0,
                            ic::APP_WINDOW,
                            Color32::GRAY,
                            "Вкладки и окна",
                        );

                        item(
                            ui,
                            SettingsPage::Logs,
                            &mut app.settings_page,
                            2.0,
                            ic::CLOCK_COUNTER_CLOCKWISE,
                            Color32::GRAY,
                            "История и Журналы",
                        );

                        item(
                            ui,
                            SettingsPage::AdvExpert,
                            &mut app.settings_page,
                            2.0,
                            ic::GEAR,
                            Color32::GRAY,
                            "Расширенные настройки",
                        );
                        item(
                            ui,
                            SettingsPage::AdvSecurity,
                            &mut app.settings_page,
                            18.0,
                            ic::SHIELD_CHECK,
                            Color32::GRAY,
                            "Безопасность и TLS",
                        );
                        item(
                            ui,
                            SettingsPage::AdvFilterMigrate,
                            &mut app.settings_page,
                            18.0,
                            ic::DATABASE,
                            Color32::GRAY,
                            "IP-фильтр и Миграция",
                        );
                    });
                });

            // Right Pane: Config card on top + Help box at bottom
            ui.vertical(|ui| {
                let help_text = page_help(app.settings_page);
                let top_h = (ui.available_height() - 78.0).max(200.0);
                egui::ScrollArea::vertical()
                    .max_height(top_h)
                    .show(ui, |ui| {
                        render_page(app, ui);
                    });
                ui.add_space(6.0);
                egui::Frame::none()
                    .fill(ui.visuals().extreme_bg_color)
                    .stroke(Stroke::new(
                        1.0_f32,
                        ui.visuals().widgets.noninteractive.bg_stroke.color,
                    ))
                    .rounding(Rounding::same(4.0))
                    .inner_margin(egui::Margin::same(8.0))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.set_min_height(46.0);
                        ui.label(RichText::new(help_text).small().weak());
                    });
            });
        });

    if action_save {
        let cfg = app.config_draft.clone();
        theme::apply_theme(ctx, &cfg.theme_mode, cfg.ui_scale);
        app.show_bottom_transfers = cfg.show_bottom_transfers;
        match app.engine.save_config(cfg) {
            Ok(()) => {
                app.refresh_snapshot();
                app.status_banner = "Настройки сохранены".into();
            }
            Err(e) => app.status_banner = format!("Ошибка сохранения: {e}"),
        }
    }
    if action_close || !open {
        app.settings_open = false;
    }
}

fn page_help(page: SettingsPage) -> &'static str {
    match page {
        SettingsPage::Personal => "Укажите ваш основной и резервный ник, описание, e-mail, скорость канала и кодировку NMDC-хабов по умолчанию (AUTO автоматически определяет UTF-8 и Windows-1251).",
        SettingsPage::ConnAuto => "Автоматическое определение параметров сети: UPnP-проброс портов TCP/TLS/UDP/DHT и проверка внешнего адреса IPv4/IPv6 по HTTPS.",
        SettingsPage::ConnManual => "Ручная настройка режима входящих соединений, портов TCP/UDP/TLS/DHT, внешнего IP и интерфейса привязки.",
        SettingsPage::ConnBandwidth => "Ограничение скорости загрузки/отдачи (0 = без ограничений), альтернативные лимиты по расписанию и размер минислота.",
        SettingsPage::ConnProxy => "Настройка прокси SOCKS5 (RFC 1928 / RFC 1929) и HTTP-прокси для исходящих соединений.",
        SettingsPage::DownloadsFolders => "Каталоги для завершённых и временных загрузок, а также опции проверки дубликатов.",
        SettingsPage::DownloadsLists => "Ссылки на публичные списки хабов (JSON/XML), серверы начальной загрузки DHT и базу GeoLite2-Country.mmdb.",
        SettingsPage::DownloadsQueue => "Параметры сегментной загрузки, MCN1, Zstandard (ZST1), Overlap Chunks и автоматического отсева медленных источников.",
        SettingsPage::ShareFolders => "Управление расшаренными папками и многопоточным SQLite HashStore (мгновенный старт без перехеширования).",
        SettingsPage::ShareFiltering => "Шаблоны исключения файлов (Skiplist) и ограничения по размеру при индексировании шары.",
        SettingsPage::AppearTheme => "Выбор темы оформления (Тёмная FearDC, Светлая, Классическая DC++), масштаба интерфейса и размера шрифта чата.",
        SettingsPage::AppearChat => "Параметры отображения меток времени, входов/выходов, стран, IP-адресов и подсветки упоминаний в чате.",
        SettingsPage::AppearWindows => "Управление панелью передач внизу, подтверждением закрытия вкладок и окнами при старте.",
        SettingsPage::Logs => "Настройка журналирования чатов, личных сообщений, передач и количества строк истории при открытии.",
        SettingsPage::AdvExpert => "Тонкие настройки протокола: SUDP, HBRI, CCPM, задержка переподключения и лимиты безопасности буферов.",
        SettingsPage::AdvSecurity => "Параметры шифрования TLS 1.2/1.3, ваши идентификаторы CID/PID и отпечаток сертификата KEYP.",
        SettingsPage::AdvFilterMigrate => "Правила CIDR IP-фильтра и неразрушающий импорт настроек, хабов, шар и очереди из старого EiskaltDC++ / DC++.",
    }
}

fn render_page(app: &mut DcApp, ui: &mut egui::Ui) {
    let cfg = &mut app.config_draft;
    match app.settings_page {
        SettingsPage::Personal => {
            ui.strong("Персональная информация");
            ui.separator();
            egui::Grid::new("p_grid")
                .num_columns(2)
                .spacing([14.0, 6.0])
                .show(ui, |ui| {
                    ui.label("Основной ник:");
                    ui.text_edit_singleline(&mut cfg.nick);
                    ui.end_row();
                    ui.label("Резервный ник:");
                    ui.text_edit_singleline(&mut cfg.alt_nick);
                    ui.end_row();
                    ui.label("Описание:");
                    ui.text_edit_singleline(&mut cfg.description);
                    ui.end_row();
                    ui.label("E-mail:");
                    ui.text_edit_singleline(&mut cfg.email);
                    ui.end_row();
                    ui.label("Скорость линии (Мбит/с):");
                    ui.text_edit_singleline(&mut cfg.line_speed_mbps);
                    ui.end_row();
                    ui.label("Сообщение «Отошёл»:");
                    ui.text_edit_singleline(&mut cfg.away_message);
                    ui.end_row();
                    ui.label("Кодировка NMDC по умолчанию:");
                    egui::ComboBox::from_id_salt("cfg_nmdc_enc")
                        .selected_text(&cfg.default_nmdc_encoding)
                        .show_ui(ui, |ui| {
                            for val in [
                                "AUTO",
                                "UTF-8",
                                "windows-1251",
                                "KOI8-R",
                                "IBM866",
                                "windows-1252",
                            ] {
                                ui.selectable_value(
                                    &mut cfg.default_nmdc_encoding,
                                    val.into(),
                                    val,
                                );
                            }
                        });
                    ui.end_row();
                });
        }
        SettingsPage::ConnAuto => {
            ui.strong("Automatic connectivity setup");
            ui.separator();
            ui.horizontal(|ui| {
                ui.checkbox(
                    &mut cfg.auto_detect_connection,
                    "Позволить FrostDC определить лучшие настройки подключения",
                );
                let running = app.detection_running.load(Ordering::Relaxed);
                if ui
                    .add_enabled(
                        !running,
                        egui::Button::new(if running {
                            "Определение..."
                        } else {
                            "Определить сейчас"
                        }),
                    )
                    .clicked()
                {
                    app.detection_running.store(true, Ordering::Relaxed);
                    app.detection_log.lock().clear();
                    let eng = app.engine.clone();
                    let log_arc = app.detection_log.clone();
                    let flag_arc = app.detection_running.clone();
                    app.rt.spawn(async move {
                        let lines = eng.run_connectivity_detection().await;
                        *log_arc.lock() = lines;
                        flag_arc.store(false, Ordering::Relaxed);
                    });
                }
            });
            ui.add_space(6.0);
            ui.strong("Журнал определения (Detection log)");
            egui::Frame::none()
                .fill(ui.visuals().extreme_bg_color)
                .stroke(Stroke::new(
                    1.0_f32,
                    ui.visuals().widgets.noninteractive.bg_stroke.color,
                ))
                .rounding(Rounding::same(4.0))
                .inner_margin(egui::Margin::same(8.0))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.set_min_height(180.0);
                    let lines = app.detection_log.lock().clone();
                    if lines.is_empty() {
                        ui.label(
                            RichText::new("Нажмите «Определить сейчас» для проверки UPnP и внешних IPv4/IPv6 адресов.")
                                .weak(),
                        );
                    } else {
                        for l in lines {
                            ui.label(l);
                        }
                    }
                });
            ui.add_space(8.0);
            if ui.button("Перейти к ручным настройкам...").clicked() {
                app.settings_page = SettingsPage::ConnManual;
            }
        }
        SettingsPage::ConnManual => {
            ui.strong("Ручная конфигурация сети");
            ui.separator();
            egui::Grid::new("cm_grid")
                .num_columns(2)
                .spacing([14.0, 6.0])
                .show(ui, |ui| {
                    ui.label("Режим входящих:");
                    egui::ComboBox::from_id_salt("cfg_incoming")
                        .selected_text(format!("{:?}", cfg.incoming_mode))
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut cfg.incoming_mode,
                                IncomingMode::Upnp,
                                "UPnP / NAT",
                            );
                            ui.selectable_value(
                                &mut cfg.incoming_mode,
                                IncomingMode::Direct,
                                "Прямое подключение",
                            );
                            ui.selectable_value(
                                &mut cfg.incoming_mode,
                                IncomingMode::Passive,
                                "Пассивный режим",
                            );
                        });
                    ui.end_row();
                    ui.label("TCP порт:");
                    ui.add(egui::DragValue::new(&mut cfg.tcp_port));
                    ui.end_row();
                    ui.label("UDP порт (поиск):");
                    ui.add(egui::DragValue::new(&mut cfg.udp_port));
                    ui.end_row();
                    ui.label("TLS порт:");
                    ui.add(egui::DragValue::new(&mut cfg.tls_port));
                    ui.end_row();
                    ui.label("DHT порт (UDP):");
                    ui.add(egui::DragValue::new(&mut cfg.dht_port));
                    ui.end_row();
                    ui.label("Внешний IPv4:");
                    ui.text_edit_singleline(&mut cfg.external_ip);
                    ui.end_row();
                    ui.label("Внешний IPv6:");
                    ui.text_edit_singleline(&mut cfg.external_ip6);
                    ui.end_row();
                    ui.label("Не перезаписывать IP:");
                    ui.checkbox(&mut cfg.no_ip_override, "");
                    ui.end_row();
                    ui.label("Адрес привязки:");
                    ui.text_edit_singleline(&mut cfg.bind_address);
                    ui.end_row();
                    ui.label("Включить DHT:");
                    ui.checkbox(&mut cfg.enable_dht, "");
                    ui.end_row();
                });
        }
        SettingsPage::ConnBandwidth => {
            ui.strong("Ограничение скорости и слоты");
            ui.separator();
            egui::Grid::new("bw_grid")
                .num_columns(2)
                .spacing([14.0, 6.0])
                .show(ui, |ui| {
                    ui.label("Слоты отдачи:");
                    ui.add(egui::DragValue::new(&mut cfg.slots).range(1..=200));
                    ui.end_row();
                    ui.label("Слоты загрузки:");
                    ui.add(egui::DragValue::new(&mut cfg.download_slots).range(1..=200));
                    ui.end_row();
                    ui.label("Лимит загрузки (КиБ/с, 0=нет):");
                    ui.add(egui::DragValue::new(&mut cfg.max_download_kibs));
                    ui.end_row();
                    ui.label("Лимит отдачи (КиБ/с, 0=нет):");
                    ui.add(egui::DragValue::new(&mut cfg.max_upload_kibs));
                    ui.end_row();
                    ui.label("Альтернативный лимит (расписание):");
                    ui.checkbox(&mut cfg.schedule_enabled, "");
                    ui.end_row();
                    ui.label("Часы (с / до):");
                    ui.horizontal(|ui| {
                        ui.add(egui::DragValue::new(&mut cfg.schedule_start_hour).range(0..=23));
                        ui.label("—");
                        ui.add(egui::DragValue::new(&mut cfg.schedule_end_hour).range(0..=23));
                    });
                    ui.end_row();
                    ui.label("Размер минислота (КиБ):");
                    ui.add(egui::DragValue::new(&mut cfg.minislot_size_kib));
                    ui.end_row();
                });
        }
        SettingsPage::ConnProxy => {
            ui.strong("Прокси-сервер (SOCKS5 / HTTP)");
            ui.separator();
            egui::Grid::new("px_grid")
                .num_columns(2)
                .spacing([14.0, 6.0])
                .show(ui, |ui| {
                    ui.label("Включить SOCKS5:");
                    ui.checkbox(&mut cfg.socks_enabled, "");
                    ui.end_row();
                    ui.label("Сервер:");
                    ui.text_edit_singleline(&mut cfg.socks_host);
                    ui.end_row();
                    ui.label("Порт:");
                    ui.add(egui::DragValue::new(&mut cfg.socks_port));
                    ui.end_row();
                    ui.label("Логин:");
                    ui.text_edit_singleline(&mut cfg.socks_user);
                    ui.end_row();
                    ui.label("Пароль:");
                    ui.add(egui::TextEdit::singleline(&mut cfg.socks_password).password(true));
                    ui.end_row();
                    ui.label("HTTP-прокси:");
                    ui.text_edit_singleline(&mut cfg.http_proxy);
                    ui.end_row();
                });
        }
        SettingsPage::DownloadsFolders => {
            ui.strong("Папки загрузок");
            ui.separator();
            egui::Grid::new("df_grid")
                .num_columns(2)
                .spacing([14.0, 6.0])
                .show(ui, |ui| {
                    ui.label("Папка загрузок:");
                    ui.horizontal(|ui| {
                        ui.text_edit_singleline(&mut cfg.download_dir);
                        if ui.small_button(ic::FOLDER_OPEN).clicked() {
                            if let Some(p) = rfd::FileDialog::new().pick_folder() {
                                cfg.download_dir = p.to_string_lossy().into_owned();
                            }
                        }
                    });
                    ui.end_row();
                    ui.label("Папка незавершённых:");
                    ui.horizontal(|ui| {
                        ui.text_edit_singleline(&mut cfg.incomplete_dir);
                        if ui.small_button(ic::FOLDER_OPEN).clicked() {
                            if let Some(p) = rfd::FileDialog::new().pick_folder() {
                                cfg.incomplete_dir = p.to_string_lossy().into_owned();
                            }
                        }
                    });
                    ui.end_row();
                    ui.label("Не качать уже расшаренное:");
                    ui.checkbox(&mut cfg.dont_dl_already_shared, "");
                    ui.end_row();
                    ui.label("Сохранять файллисты:");
                    ui.checkbox(&mut cfg.keep_filelists, "");
                    ui.end_row();
                });
        }
        SettingsPage::DownloadsLists => {
            ui.strong("Списки хабов, DHT Bootstrap и GeoIP");
            ui.separator();
            ui.label("Серверы списков хабов (по одному URL на строку):");
            let mut joined = cfg.hublist_servers.join("\n");
            if ui
                .add(
                    egui::TextEdit::multiline(&mut joined)
                        .desired_rows(6)
                        .desired_width(f32::INFINITY),
                )
                .changed()
            {
                cfg.hublist_servers = joined
                    .lines()
                    .map(|l| l.trim().to_string())
                    .filter(|l| !l.is_empty())
                    .collect();
            }
            ui.add_space(6.0);
            ui.label("DHT Bootstrap URL:");
            let mut dht_j = cfg.dht_bootstrap_urls.join("\n");
            if ui
                .add(
                    egui::TextEdit::multiline(&mut dht_j)
                        .desired_rows(2)
                        .desired_width(f32::INFINITY),
                )
                .changed()
            {
                cfg.dht_bootstrap_urls = dht_j
                    .lines()
                    .map(|l| l.trim().to_string())
                    .filter(|l| !l.is_empty())
                    .collect();
            }
            ui.add_space(6.0);
            ui.checkbox(&mut cfg.enable_geoip, "Включить GeoIP (.mmdb IPv4/IPv6)");
            ui.checkbox(
                &mut cfg.auto_update_geoip,
                "Автообновление GeoLite2-Country.mmdb",
            );
            if ui
                .button(format!("{} Обновить GeoIP сейчас", ic::MAP_PIN))
                .clicked()
            {
                let eng = app.engine.clone();
                app.rt.spawn(async move {
                    let _ = eng.update_geoip().await;
                });
                app.status_banner = "Загрузка GeoLite2-Country.mmdb...".into();
            }
        }
        SettingsPage::DownloadsQueue => {
            ui.strong("Очередь и сегментные загрузки");
            ui.separator();
            egui::Grid::new("dq_grid")
                .num_columns(2)
                .spacing([14.0, 6.0])
                .show(ui, |ui| {
                    ui.label("Сегментное скачивание:");
                    ui.checkbox(&mut cfg.segmented_downloads, "");
                    ui.end_row();
                    ui.label("Предпочитать Zstandard (ZST1):");
                    ui.checkbox(&mut cfg.prefer_zstd, "");
                    ui.end_row();
                    ui.label("Overlap Chunks (ускорение хвостов):");
                    ui.checkbox(&mut cfg.overlap_chunks, "");
                    ui.end_row();
                    ui.label("Макс. MCN1 загрузок на пира:");
                    ui.add(egui::DragValue::new(&mut cfg.max_mcn_downloads).range(1..=16));
                    ui.end_row();
                    ui.label("Макс. MCN1 отдач на пира:");
                    ui.add(egui::DragValue::new(&mut cfg.max_mcn_uploads).range(1..=16));
                    ui.end_row();
                    ui.label("Автопоиск альтернативных источников:");
                    ui.checkbox(&mut cfg.auto_search_alt, "");
                    ui.end_row();
                    ui.label("Автосброс медленных источников:");
                    ui.checkbox(&mut cfg.autodrop_enabled, "");
                    ui.end_row();
                    ui.label("SFV-проверка:");
                    ui.checkbox(&mut cfg.sfv_check, "");
                    ui.end_row();
                });
        }
        SettingsPage::ShareFolders => {
            ui.strong("Папки шары (SQLite HashStore)");
            ui.separator();
            ui.horizontal(|ui| {
                ui.add(
                    egui::TextEdit::singleline(&mut app.share_vname_input)
                        .hint_text("Вирт. имя")
                        .desired_width(110.0),
                );
                ui.add(
                    egui::TextEdit::singleline(&mut app.share_dir_input)
                        .hint_text("Путь к папке...")
                        .desired_width(250.0),
                );
                if ui.button(ic::FOLDER_OPEN).clicked() {
                    if let Some(p) = rfd::FileDialog::new().pick_folder() {
                        app.share_dir_input = p.to_string_lossy().into_owned();
                        if app.share_vname_input.is_empty() {
                            app.share_vname_input = p
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| "Share".into());
                        }
                    }
                }
                if ui.button("Добавить").clicked() && !app.share_dir_input.trim().is_empty()
                {
                    let vn = if app.share_vname_input.trim().is_empty() {
                        "Share"
                    } else {
                        app.share_vname_input.trim()
                    };
                    if app
                        .engine
                        .add_share_dir(vn, app.share_dir_input.trim())
                        .is_ok()
                    {
                        app.engine.refresh_share_async();
                        app.share_dir_input.clear();
                        app.share_vname_input.clear();
                    }
                }
            });
            ui.add_space(6.0);
            let roots = app.engine.storage().list_share_roots().unwrap_or_default();
            for r in roots {
                ui.horizontal(|ui| {
                    ui.strong(&r.virtual_name);
                    ui.label(&r.real_path);
                    if ui.small_button(ic::TRASH).clicked() {
                        let _ = app.engine.remove_share_dir(&r.real_path);
                    }
                });
            }
            ui.add_space(6.0);
            egui::Grid::new("sh_grid")
                .num_columns(2)
                .spacing([14.0, 6.0])
                .show(ui, |ui| {
                    ui.label("Потоки хеширования (0=авто):");
                    ui.add(egui::DragValue::new(&mut cfg.hash_threads).range(0..=64));
                    ui.end_row();
                    ui.label("Следить за изменениями (notify):");
                    ui.checkbox(&mut cfg.watch_share, "");
                    ui.end_row();
                    ui.label("Автообновление при запуске:");
                    ui.checkbox(&mut cfg.auto_refresh_on_start, "");
                    ui.end_row();
                });
        }
        SettingsPage::ShareFiltering => {
            ui.strong("Фильтрация шары (Skiplist)");
            ui.separator();
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut app.skiplist_input).hint_text("*.tmp"));
                if ui.button("Добавить").clicked() && !app.skiplist_input.trim().is_empty()
                {
                    cfg.skiplist.push(app.skiplist_input.trim().to_string());
                    app.skiplist_input.clear();
                }
            });
            let mut remove_idx = None;
            for (i, pat) in cfg.skiplist.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.monospace(pat);
                    if ui.small_button(ic::X).clicked() {
                        remove_idx = Some(i);
                    }
                });
            }
            if let Some(i) = remove_idx {
                cfg.skiplist.remove(i);
            }
            ui.separator();
            ui.checkbox(&mut cfg.share_hidden, "Шарить скрытые файлы");
            ui.checkbox(&mut cfg.share_zero_byte, "Шарить пустые файлы (0 Б)");
        }
        SettingsPage::AppearTheme => {
            ui.strong("Тема оформления и масштаб");
            ui.separator();
            egui::Grid::new("at_grid")
                .num_columns(2)
                .spacing([14.0, 6.0])
                .show(ui, |ui| {
                    ui.label("Тема:");
                    egui::ComboBox::from_id_salt("cfg_theme")
                        .selected_text(&cfg.theme_mode)
                        .show_ui(ui, |ui| {
                            ui.selectable_value(
                                &mut cfg.theme_mode,
                                "dark".into(),
                                "Тёмная (FearDC)",
                            );
                            ui.selectable_value(&mut cfg.theme_mode, "light".into(), "Светлая");
                            ui.selectable_value(
                                &mut cfg.theme_mode,
                                "classic".into(),
                                "Классическая DC++",
                            );
                        });
                    ui.end_row();
                    ui.label("Масштаб интерфейса:");
                    ui.add(egui::Slider::new(&mut cfg.ui_scale, 0.9..=1.6).suffix("×"));
                    ui.end_row();
                    ui.label("Размер шрифта чата:");
                    ui.add(egui::Slider::new(&mut cfg.chat_font_size, 10.5..=20.0).suffix(" pt"));
                    ui.end_row();
                });
        }
        SettingsPage::AppearChat => {
            ui.strong("Стили и чат");
            ui.separator();
            ui.checkbox(&mut cfg.show_timestamps, "Показывать время сообщений");
            ui.checkbox(
                &mut cfg.show_joins,
                "Показывать входы и выходы пользователей",
            );
            ui.checkbox(
                &mut cfg.show_country_in_chat,
                "Показывать страну пользователей",
            );
            ui.checkbox(&mut cfg.show_ip_in_chat, "Показывать IP пользователей");
            ui.checkbox(&mut cfg.ignore_hub_pms, "Игнорировать ЛС от хабов");
            ui.checkbox(&mut cfg.ignore_bot_pms, "Игнорировать ЛС от ботов");
            ui.checkbox(&mut cfg.highlight_mentions, "Подсвечивать упоминания ника");
            ui.horizontal(|ui| {
                ui.label("Ключевые слова:");
                ui.text_edit_singleline(&mut cfg.highlight_keywords);
            });
        }
        SettingsPage::AppearWindows => {
            ui.strong("Вкладки и окна");
            ui.separator();
            ui.checkbox(
                &mut cfg.show_bottom_transfers,
                "Показывать панель передач внизу",
            );
            ui.checkbox(
                &mut cfg.confirm_hub_close,
                "Подтверждать закрытие вкладок хабов",
            );
            ui.checkbox(
                &mut cfg.open_system_log_on_start,
                "Открывать Системный журнал при запуске",
            );
            ui.checkbox(
                &mut cfg.open_favorites_on_start,
                "Открывать Избранные хабы при запуске",
            );
            ui.horizontal(|ui| {
                ui.label("Максимум строк в чате:");
                ui.add(egui::DragValue::new(&mut cfg.max_chat_lines).range(200..=20000));
            });
        }
        SettingsPage::Logs => {
            ui.strong("История и Журналы");
            ui.separator();
            ui.checkbox(&mut cfg.log_main_chat, "Логировать общий чат хабов");
            ui.checkbox(&mut cfg.log_pm, "Логировать личные сообщения");
            ui.checkbox(&mut cfg.log_downloads, "Логировать загрузки");
            ui.checkbox(&mut cfg.log_uploads, "Логировать отдачи");
            ui.checkbox(&mut cfg.log_system, "Логировать системные сообщения");
            ui.horizontal(|ui| {
                ui.label("Строк истории при открытии чата:");
                ui.add(egui::DragValue::new(&mut cfg.history_lines_on_open).range(0..=500));
            });
        }
        SettingsPage::AdvExpert => {
            ui.strong("Для опытных");
            ui.separator();
            ui.checkbox(&mut cfg.enable_sudp, "Шифрованные UDP-ответы поиска (SUDP)");
            ui.checkbox(&mut cfg.enable_hbri, "Кросс-проверка IPv4/IPv6 (HBRI)");
            ui.checkbox(&mut cfg.enable_ccpm, "Прямые зашифрованные ЛС (CCPM)");
            egui::Grid::new("ex_grid")
                .num_columns(2)
                .spacing([14.0, 6.0])
                .show(ui, |ui| {
                    ui.label("Задержка переподключения (с):");
                    ui.add(egui::DragValue::new(&mut cfg.reconnect_delay_sec).range(3..=300));
                    ui.end_row();
                    ui.label("Макс. одновременных P2P:");
                    ui.add(
                        egui::DragValue::new(&mut cfg.max_concurrent_connections).range(16..=4096),
                    );
                    ui.end_row();
                });
        }
        SettingsPage::AdvSecurity => {
            ui.strong("Безопасность и сертификаты (TLS / rustls)");
            ui.separator();
            ui.checkbox(&mut cfg.use_tls, "Использовать TLS 1.2/1.3 для хабов и P2P");
            ui.checkbox(
                &mut cfg.require_tls,
                "Требовать TLS при подключении к ADC-хабам",
            );
            ui.checkbox(
                &mut cfg.allow_private_peers,
                "Разрешить пиров с приватными LAN-адресами",
            );
            ui.separator();
            ui.horizontal(|ui| {
                ui.label("CID:");
                ui.monospace(&app.snapshot.cid);
                if ui.small_button(ic::COPY).clicked() {
                    ui.output_mut(|o| o.copied_text = app.snapshot.cid.clone());
                }
            });
            ui.horizontal(|ui| {
                ui.label("KEYP:");
                ui.monospace(&app.snapshot.keyprint);
                if ui.small_button(ic::COPY).clicked() {
                    ui.output_mut(|o| o.copied_text = app.snapshot.keyprint.clone());
                }
            });
        }
        SettingsPage::AdvFilterMigrate => {
            ui.strong("IP-фильтр и Миграция");
            ui.separator();
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut app.ip_filter_cidr).hint_text("10.0.0.0/8"));
                ui.add(egui::TextEdit::singleline(&mut app.ip_filter_reason).hint_text("Причина"));
                if ui.button("Добавить").clicked() && !app.ip_filter_cidr.trim().is_empty()
                {
                    cfg.ip_filter_rules.push((
                        app.ip_filter_cidr.trim().to_string(),
                        app.ip_filter_reason.trim().to_string(),
                    ));
                    app.ip_filter_cidr.clear();
                    app.ip_filter_reason.clear();
                }
            });
            let mut rem = None;
            for (i, (cidr, reason)) in cfg.ip_filter_rules.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.monospace(cidr);
                    ui.label(reason);
                    if ui.small_button(ic::X).clicked() {
                        rem = Some(i);
                    }
                });
            }
            if let Some(i) = rem {
                cfg.ip_filter_rules.remove(i);
            }
            ui.separator();
            ui.strong("Импорт из старого EiskaltDC++ / DC++ (XML)");
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut app.legacy_dir_input).desired_width(340.0));
                if ui.button("Импортировать").clicked() && !app.legacy_dir_input.trim().is_empty()
                {
                    match app
                        .engine
                        .migrate_legacy(Path::new(app.legacy_dir_input.trim()))
                    {
                        Ok(rep) => {
                            app.refresh_snapshot();
                            app.config_draft = app.snapshot.config.clone();
                            app.status_banner = format!(
                                "Импорт OK: {} шар, {} хабов, {} в очереди",
                                rep.share_dirs_imported,
                                rep.favorite_hubs_imported,
                                rep.queue_items_imported
                            );
                        }
                        Err(e) => app.status_banner = format!("Ошибка импорта: {e}"),
                    }
                }
            });
        }
    }
}

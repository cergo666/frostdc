//! Modern spacious card-based Settings window inspired by clean desktop preferences:
//! Left sidebar with colored circular Phosphor icon badges, right rounded cards with `34px` inputs
//! and pill toggle switches, and clean bottom `Отмена` / `Применить` / `Сохранить` bar.

use crate::app::{DcApp, SettingsPage};
use crate::icons::{ic, paint_circle_icon_badge, paint_hub_avatar, paint_toggle_switch};
use crate::theme;
use dc_storage::IncomingMode;
use egui::{Align2, Color32, FontId, Margin, Pos2, RichText, Rounding, Sense, Stroke, Vec2};
use std::path::Path;
use std::sync::atomic::Ordering;

struct SidebarItem {
    page: SettingsPage,
    glyph: &'static str,
    color: Color32,
    label: &'static str,
}

const SIDEBAR_ITEMS: &[SidebarItem] = &[
    SidebarItem {
        page: SettingsPage::Personal,
        glyph: ic::USER,
        color: Color32::from_rgb(59, 130, 246),
        label: "Личное",
    },
    SidebarItem {
        page: SettingsPage::Connection,
        glyph: ic::PLUG,
        color: Color32::from_rgb(16, 185, 129),
        label: "Соединение",
    },
    SidebarItem {
        page: SettingsPage::Proxy,
        glyph: ic::SHIELD,
        color: Color32::from_rgb(100, 116, 139),
        label: "Прокси",
    },
    SidebarItem {
        page: SettingsPage::Downloads,
        glyph: ic::DOWNLOAD_SIMPLE,
        color: Color32::from_rgb(14, 165, 233),
        label: "Загрузки",
    },
    SidebarItem {
        page: SettingsPage::Share,
        glyph: ic::SHARE_NETWORK,
        color: Color32::from_rgb(249, 115, 22),
        label: "Шара",
    },
    SidebarItem {
        page: SettingsPage::Interface,
        glyph: ic::SLIDERS_HORIZONTAL,
        color: Color32::from_rgb(139, 92, 246),
        label: "Интерфейс",
    },
    SidebarItem {
        page: SettingsPage::Logs,
        glyph: ic::LIST_BULLETS,
        color: Color32::from_rgb(71, 85, 105),
        label: "Журналы",
    },
    SidebarItem {
        page: SettingsPage::Hashing,
        glyph: ic::HASH,
        color: Color32::from_rgb(234, 88, 12),
        label: "Хеширование",
    },
    SidebarItem {
        page: SettingsPage::Security,
        glyph: ic::LOCK_KEY,
        color: Color32::from_rgb(34, 197, 94),
        label: "Сертификаты",
    },
    SidebarItem {
        page: SettingsPage::Hublists,
        glyph: ic::STAR,
        color: Color32::from_rgb(234, 179, 8),
        label: "Списки хабов",
    },
    SidebarItem {
        page: SettingsPage::IpFilter,
        glyph: ic::FUNNEL,
        color: Color32::from_rgb(225, 29, 72),
        label: "Антифлуд и IP",
    },
    SidebarItem {
        page: SettingsPage::Advanced,
        glyph: ic::WRENCH,
        color: Color32::from_rgb(20, 184, 166),
        label: "Дополнительно",
    },
];

pub fn show_window(app: &mut DcApp, ctx: &egui::Context) {
    let mut open = app.settings_open;
    let mut action_save = false;
    let mut action_close = false;
    let visuals = ctx.style().visuals.clone();

    egui::Window::new("Настройки")
        .open(&mut open)
        .default_size([960.0, 660.0])
        .min_size([780.0, 520.0])
        .collapsible(false)
        .resizable(true)
        .frame(
            egui::Frame::window(&ctx.style())
                .fill(visuals.panel_fill)
                .inner_margin(Margin::same(0.0))
                .rounding(Rounding::same(12.0)),
        )
        .show(ctx, |ui| {
            // Bottom action bar
            egui::TopBottomPanel::bottom("settings_action_bar")
                .exact_height(58.0)
                .frame(
                    egui::Frame::none()
                        .fill(visuals.panel_fill)
                        .stroke(Stroke::new(
                            1.0_f32,
                            visuals.widgets.noninteractive.bg_stroke.color,
                        ))
                        .inner_margin(Margin::symmetric(20.0, 10.0)),
                )
                .show_inside(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new(page_help(app.settings_page))
                                    .size(12.5)
                                    .weak(),
                            )
                            .truncate(),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 10.0;
                            if ui
                                .add(
                                    egui::Button::new(
                                        RichText::new("Сохранить")
                                            .size(14.0)
                                            .strong()
                                            .color(Color32::WHITE),
                                    )
                                    .fill(Color32::from_rgb(37, 99, 235))
                                    .min_size(Vec2::new(116.0, 36.0))
                                    .rounding(Rounding::same(8.0)),
                                )
                                .clicked()
                            {
                                action_save = true;
                                action_close = true;
                            }
                            if ui
                                .add(
                                    egui::Button::new(RichText::new("Применить").size(14.0))
                                        .min_size(Vec2::new(108.0, 36.0))
                                        .rounding(Rounding::same(8.0)),
                                )
                                .clicked()
                            {
                                action_save = true;
                            }
                            if ui
                                .add(
                                    egui::Button::new(RichText::new("Отмена").size(14.0))
                                        .min_size(Vec2::new(96.0, 36.0))
                                        .rounding(Rounding::same(8.0)),
                                )
                                .clicked()
                            {
                                app.config_draft = app.snapshot.config.clone();
                                action_close = true;
                            }
                        });
                    });
                });

            // Left sidebar with vibrant circular icon badges
            egui::SidePanel::left("settings_sidebar")
                .resizable(false)
                .exact_width(252.0)
                .frame(
                    egui::Frame::none()
                        .fill(visuals.extreme_bg_color)
                        .stroke(Stroke::new(
                            1.0_f32,
                            visuals.widgets.noninteractive.bg_stroke.color,
                        ))
                        .inner_margin(Margin::symmetric(12.0, 14.0)),
                )
                .show_inside(ui, |ui| {
                    egui::ScrollArea::vertical().show(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 4.0;
                        for item in SIDEBAR_ITEMS {
                            let selected = app.settings_page == item.page;
                            let (rect, resp) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width(), 38.0),
                                Sense::click(),
                            );
                            if resp.hovered() {
                                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                            }
                            let p = ui.painter_at(rect);
                            let bg = if selected {
                                Color32::from_rgba_unmultiplied(37, 99, 235, 95)
                            } else if resp.hovered() {
                                visuals.faint_bg_color
                            } else {
                                Color32::TRANSPARENT
                            };
                            p.rect_filled(rect, Rounding::same(10.0), bg);
                            paint_circle_icon_badge(
                                &p,
                                Pos2::new(rect.left() + 20.0, rect.center().y),
                                12.0,
                                item.color,
                                item.glyph,
                            );
                            let text_col = if selected {
                                visuals.strong_text_color()
                            } else {
                                visuals.text_color()
                            };
                            p.text(
                                Pos2::new(rect.left() + 44.0, rect.center().y),
                                Align2::LEFT_CENTER,
                                item.label,
                                FontId::proportional(14.0),
                                text_col,
                            );
                            if resp.clicked() {
                                app.settings_page = item.page;
                            }
                        }
                    });
                });

            // Right spacious card canvas
            egui::Frame::none()
                .fill(visuals.panel_fill)
                .inner_margin(Margin::symmetric(22.0, 18.0))
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("settings_page_scroll")
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            render_page(app, ui);
                            ui.add_space(12.0);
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

fn settings_card(ui: &mut egui::Ui, title: &str, add_contents: impl FnOnce(&mut egui::Ui)) {
    let visuals = ui.visuals().clone();
    egui::Frame::none()
        .fill(visuals.window_fill)
        .stroke(Stroke::new(
            1.0_f32,
            visuals.widgets.noninteractive.bg_stroke.color,
        ))
        .rounding(Rounding::same(12.0))
        .inner_margin(Margin::same(18.0))
        .show(ui, |ui| {
            ui.set_min_width(ui.available_width());
            ui.label(RichText::new(title).size(15.5).strong());
            ui.add_space(10.0);
            add_contents(ui);
        });
    ui.add_space(14.0);
}

fn toggle_row(ui: &mut egui::Ui, label: &str, value: &mut bool) {
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).size(14.0));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            paint_toggle_switch(ui, value);
        });
    });
    ui.add_space(4.0);
}

fn labeled_input(ui: &mut egui::Ui, label: &str, value: &mut String, hint: &str) {
    ui.vertical(|ui| {
        ui.label(RichText::new(label).size(12.5).weak());
        ui.add_space(3.0);
        ui.add_sized(
            [ui.available_width(), 34.0],
            egui::TextEdit::singleline(value)
                .hint_text(hint)
                .margin(Margin::symmetric(10.0, 7.0)),
        );
    });
}

fn page_help(page: SettingsPage) -> &'static str {
    match page {
        SettingsPage::Personal => {
            "Ник, e-mail, описание, кодировка NMDC по умолчанию (AUTO определяет UTF-8 и CP1251) и статус «Отошёл»."
        }
        SettingsPage::Connection => {
            "Автоопределение UPnP / внешнего IPv4/IPv6 и ручные параметры портов TCP/UDP/TLS/DHT."
        }
        SettingsPage::Proxy => {
            "Настройка SOCKS5 (RFC 1928/1929) и HTTP-прокси для исходящих соединений."
        }
        SettingsPage::Downloads => {
            "Каталоги загрузок, слоты, ограничения скорости, сегментное скачивание и ZST1."
        }
        SettingsPage::Share => {
            "Расшаренные папки и шаблоны исключения файлов (Skiplist)."
        }
        SettingsPage::Interface => {
            "Тема оформления, масштаб интерфейса, параметры чата и поведение вкладок."
        }
        SettingsPage::Logs => {
            "Журналирование общего чата, ЛС, передач и количество строк истории."
        }
        SettingsPage::Hashing => {
            "Многопоточный индексатор и обслуживание SQLite HashStore.sqlite3."
        }
        SettingsPage::Security => {
            "Настройки TLS 1.2/1.3, идентификаторы CID/PID и отпечаток сертификата KEYP."
        }
        SettingsPage::Hublists => {
            "Источники публичных хаблистов (JSON/XML), DHT Bootstrap и GeoLite2-Country.mmdb."
        }
        SettingsPage::IpFilter => {
            "Правила фильтрации CIDR и лимиты защиты от флуда."
        }
        SettingsPage::Advanced => {
            "SUDP, HBRI, CCPM, интервал переподключения и импорт из EiskaltDC++ / DC++."
        }
    }
}

fn render_page(app: &mut DcApp, ui: &mut egui::Ui) {
    let cfg = &mut app.config_draft;
    match app.settings_page {
        SettingsPage::Personal => {
            settings_card(ui, "Личное", |ui| {
                ui.horizontal(|ui| {
                    paint_hub_avatar(ui, &cfg.nick, 44.0);
                    ui.add_space(12.0);
                    ui.columns(2, |cols| {
                        labeled_input(&mut cols[0], "Ник", &mut cfg.nick, "Ваш ник на хабах");
                        labeled_input(
                            &mut cols[1],
                            "Эл. почта",
                            &mut cfg.email,
                            "name@example.com",
                        );
                    });
                });
                ui.add_space(10.0);
                ui.columns(2, |cols| {
                    labeled_input(
                        &mut cols[0],
                        "Резервный ник",
                        &mut cfg.alt_nick,
                        "Запасной ник",
                    );
                    cols[1].vertical(|ui| {
                        ui.label(RichText::new("Кодировка NMDC").size(12.5).weak());
                        ui.add_space(3.0);
                        egui::ComboBox::from_id_salt("cfg_nmdc_enc")
                            .selected_text(&cfg.default_nmdc_encoding)
                            .width(ui.available_width())
                            .height(34.0)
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
                    });
                });
                ui.add_space(10.0);
                labeled_input(ui, "Описание", &mut cfg.description, "Описание клиента");
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Соединение: Мбит/с").size(14.0));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        egui::ComboBox::from_id_salt("cfg_line_speed")
                            .selected_text(&cfg.line_speed_mbps)
                            .width(120.0)
                            .show_ui(ui, |ui| {
                                for sp in ["10", "50", "100", "250", "500", "1000"] {
                                    ui.selectable_value(&mut cfg.line_speed_mbps, sp.into(), sp);
                                }
                            });
                    });
                });
            });

            settings_card(ui, "Сообщение «Отошёл»", |ui| {
                ui.add_sized(
                    [ui.available_width(), 74.0],
                    egui::TextEdit::multiline(&mut cfg.away_message)
                        .hint_text("Сообщение, которое увидят в ЛС в режиме «Отошёл»...")
                        .margin(Margin::same(10.0)),
                );
                ui.add_space(10.0);
                toggle_row(ui, "Режим «Отошёл» активен", &mut cfg.away_enabled);
            });
        }
        SettingsPage::Connection => {
            settings_card(
                ui,
                "Автоматическая настройка подключения",
                |ui| {
                    ui.horizontal(|ui| {
                        let mut auto = cfg.auto_detect_connection;
                        if paint_toggle_switch(ui, &mut auto).changed() {
                            cfg.auto_detect_connection = auto;
                        }
                        ui.label("Позволить FrostDC определить лучшие настройки сети");
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let running = app.detection_running.load(Ordering::Relaxed);
                            if ui
                                .add_enabled(
                                    !running,
                                    egui::Button::new(if running {
                                        "Определение..."
                                    } else {
                                        "Определить сейчас"
                                    })
                                    .min_size(Vec2::new(148.0, 32.0))
                                    .rounding(Rounding::same(8.0)),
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
                    });
                    ui.add_space(10.0);
                    egui::Frame::none()
                    .fill(ui.visuals().extreme_bg_color)
                    .stroke(Stroke::new(
                        1.0_f32,
                        ui.visuals().widgets.noninteractive.bg_stroke.color,
                    ))
                    .rounding(Rounding::same(8.0))
                    .inner_margin(Margin::same(12.0))
                    .show(ui, |ui| {
                        ui.set_min_width(ui.available_width());
                        ui.set_min_height(100.0);
                        let lines = app.detection_log.lock().clone();
                        if lines.is_empty() {
                            ui.label(
                                RichText::new("Нажмите «Определить сейчас» для проверки UPnP и внешних IPv4/IPv6 адресов.")
                                    .small()
                                    .weak(),
                            );
                        } else {
                            for l in lines {
                                ui.label(RichText::new(l).small());
                            }
                        }
                    });
                },
            );

            settings_card(
                ui,
                "Ручная конфигурация портов",
                |ui| {
                    ui.horizontal(|ui| {
                        ui.label("Режим входящих:");
                        egui::ComboBox::from_id_salt("cfg_incoming")
                            .selected_text(match cfg.incoming_mode {
                                IncomingMode::Upnp => "UPnP / NAT",
                                IncomingMode::Direct => "Прямое подключение",
                                IncomingMode::Passive => "Пассивный режим",
                            })
                            .width(190.0)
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
                    });
                    ui.add_space(10.0);
                    egui::Grid::new("ports_grid")
                        .num_columns(4)
                        .spacing([18.0, 10.0])
                        .show(ui, |ui| {
                            ui.label("TCP порт:");
                            ui.add(egui::DragValue::new(&mut cfg.tcp_port));
                            ui.label("UDP порт (поиск):");
                            ui.add(egui::DragValue::new(&mut cfg.udp_port));
                            ui.end_row();
                            ui.label("TLS порт:");
                            ui.add(egui::DragValue::new(&mut cfg.tls_port));
                            ui.label("DHT порт (UDP):");
                            ui.add(egui::DragValue::new(&mut cfg.dht_port));
                            ui.end_row();
                        });
                    ui.add_space(10.0);
                    ui.columns(2, |cols| {
                        labeled_input(&mut cols[0], "Внешний IPv4", &mut cfg.external_ip, "авто");
                        labeled_input(&mut cols[1], "Внешний IPv6", &mut cfg.external_ip6, "авто");
                    });
                    ui.add_space(8.0);
                    labeled_input(ui, "Адрес привязки", &mut cfg.bind_address, "0.0.0.0");
                    ui.add_space(10.0);
                    toggle_row(ui, "Не перезаписывать внешний IP", &mut cfg.no_ip_override);
                    toggle_row(ui, "Включить бестрекерную сеть DHT", &mut cfg.enable_dht);
                },
            );
        }
        SettingsPage::Proxy => {
            settings_card(ui, "SOCKS5 прокси", |ui| {
                toggle_row(ui, "Включить SOCKS5", &mut cfg.socks_enabled);
                ui.add_space(8.0);
                ui.columns(2, |cols| {
                    labeled_input(&mut cols[0], "Сервер", &mut cfg.socks_host, "127.0.0.1");
                    cols[1].vertical(|ui| {
                        ui.label(RichText::new("Порт").size(12.5).weak());
                        ui.add_space(3.0);
                        ui.add(egui::DragValue::new(&mut cfg.socks_port));
                    });
                });
                ui.add_space(10.0);
                ui.columns(2, |cols| {
                    labeled_input(&mut cols[0], "Логин", &mut cfg.socks_user, "");
                    cols[1].vertical(|ui| {
                        ui.label(RichText::new("Пароль").size(12.5).weak());
                        ui.add_space(3.0);
                        ui.add_sized(
                            [ui.available_width(), 34.0],
                            egui::TextEdit::singleline(&mut cfg.socks_password)
                                .password(true)
                                .margin(Margin::symmetric(10.0, 7.0)),
                        );
                    });
                });
            });
            settings_card(ui, "HTTP прокси", |ui| {
                labeled_input(
                    ui,
                    "Адрес HTTP-прокси",
                    &mut cfg.http_proxy,
                    "http://proxy:8080",
                );
            });
        }
        SettingsPage::Downloads => {
            settings_card(ui, "Каталоги загрузок", |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Папка загрузок:").size(13.5));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .button(format!("{}  Обзор...", ic::FOLDER_OPEN))
                            .clicked()
                        {
                            if let Some(p) = rfd::FileDialog::new().pick_folder() {
                                cfg.download_dir = p.to_string_lossy().into_owned();
                            }
                        }
                        ui.add_sized(
                            [ui.available_width(), 32.0],
                            egui::TextEdit::singleline(&mut cfg.download_dir)
                                .margin(Margin::symmetric(10.0, 6.0)),
                        );
                    });
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(RichText::new("Незавершённые:").size(13.5));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .button(format!("{}  Обзор...", ic::FOLDER_OPEN))
                            .clicked()
                        {
                            if let Some(p) = rfd::FileDialog::new().pick_folder() {
                                cfg.incomplete_dir = p.to_string_lossy().into_owned();
                            }
                        }
                        ui.add_sized(
                            [ui.available_width(), 32.0],
                            egui::TextEdit::singleline(&mut cfg.incomplete_dir)
                                .margin(Margin::symmetric(10.0, 6.0)),
                        );
                    });
                });
                ui.add_space(10.0);
                toggle_row(
                    ui,
                    "Не скачивать уже расшаренные файлы",
                    &mut cfg.dont_dl_already_shared,
                );
                toggle_row(ui, "Сохранять скачанные файллисты", &mut cfg.keep_filelists);
            });

            settings_card(
                ui,
                "Слоты и ограничение скорости",
                |ui| {
                    egui::Grid::new("bw_grid")
                        .num_columns(4)
                        .spacing([18.0, 10.0])
                        .show(ui, |ui| {
                            ui.label("Слоты отдачи:");
                            ui.add(egui::DragValue::new(&mut cfg.slots).range(1..=200));
                            ui.label("Слоты загрузки:");
                            ui.add(egui::DragValue::new(&mut cfg.download_slots).range(1..=200));
                            ui.end_row();
                            ui.label("Лимит загрузки (КиБ/с):");
                            ui.add(egui::DragValue::new(&mut cfg.max_download_kibs));
                            ui.label("Лимит отдачи (КиБ/с):");
                            ui.add(egui::DragValue::new(&mut cfg.max_upload_kibs));
                            ui.end_row();
                            ui.label("Минислот (КиБ):");
                            ui.add(egui::DragValue::new(&mut cfg.minislot_size_kib));
                            ui.label("Расписание (часы):");
                            ui.horizontal(|ui| {
                                ui.add(
                                    egui::DragValue::new(&mut cfg.schedule_start_hour)
                                        .range(0..=23),
                                );
                                ui.label("—");
                                ui.add(
                                    egui::DragValue::new(&mut cfg.schedule_end_hour).range(0..=23),
                                );
                            });
                            ui.end_row();
                        });
                    ui.add_space(8.0);
                    toggle_row(
                        ui,
                        "Альтернативные лимиты по расписанию",
                        &mut cfg.schedule_enabled,
                    );
                },
            );

            settings_card(ui, "Очередь и сегменты", |ui| {
                toggle_row(ui, "Сегментное скачивание", &mut cfg.segmented_downloads);
                toggle_row(ui, "Предпочитать Zstandard (ZST1)", &mut cfg.prefer_zstd);
                toggle_row(
                    ui,
                    "Overlap Chunks (ускорение хвостов)",
                    &mut cfg.overlap_chunks,
                );
                toggle_row(
                    ui,
                    "Автопоиск альтернативных источников",
                    &mut cfg.auto_search_alt,
                );
                toggle_row(
                    ui,
                    "Автосброс медленных источников",
                    &mut cfg.autodrop_enabled,
                );
                toggle_row(ui, "SFV-проверка", &mut cfg.sfv_check);
                ui.add_space(6.0);
                egui::Grid::new("mcn_grid")
                    .num_columns(4)
                    .spacing([18.0, 8.0])
                    .show(ui, |ui| {
                        ui.label("MCN1 загрузок:");
                        ui.add(egui::DragValue::new(&mut cfg.max_mcn_downloads).range(1..=16));
                        ui.label("MCN1 отдач:");
                        ui.add(egui::DragValue::new(&mut cfg.max_mcn_uploads).range(1..=16));
                        ui.end_row();
                    });
            });
        }
        SettingsPage::Share => {
            settings_card(ui, "Расшаренные папки", |ui| {
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [130.0, 32.0],
                        egui::TextEdit::singleline(&mut app.share_vname_input)
                            .hint_text("Вирт. имя")
                            .margin(Margin::symmetric(8.0, 6.0)),
                    );
                    ui.add_sized(
                        [260.0, 32.0],
                        egui::TextEdit::singleline(&mut app.share_dir_input)
                            .hint_text("Путь к папке...")
                            .margin(Margin::symmetric(8.0, 6.0)),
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
                ui.add_space(10.0);
                let roots = app.engine.storage().list_share_roots().unwrap_or_default();
                if roots.is_empty() {
                    ui.label(RichText::new("Нет добавленных папок.").small().weak());
                } else {
                    for r in roots {
                        ui.horizontal(|ui| {
                            ui.strong(&r.virtual_name);
                            ui.label(RichText::new(&r.real_path).weak());
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.small_button(ic::TRASH).clicked() {
                                        let _ = app.engine.remove_share_dir(&r.real_path);
                                    }
                                },
                            );
                        });
                    }
                }
                ui.add_space(10.0);
                toggle_row(ui, "Следить за изменениями (notify)", &mut cfg.watch_share);
                toggle_row(
                    ui,
                    "Автообновление шары при запуске",
                    &mut cfg.auto_refresh_on_start,
                );
                toggle_row(ui, "Индексировать скрытые файлы", &mut cfg.share_hidden);
                toggle_row(
                    ui,
                    "Индексировать пустые файлы (0 Б)",
                    &mut cfg.share_zero_byte,
                );
            });

            settings_card(ui, "Фильтрация шары (Skiplist)", |ui| {
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [220.0, 32.0],
                        egui::TextEdit::singleline(&mut app.skiplist_input)
                            .hint_text("*.tmp")
                            .margin(Margin::symmetric(8.0, 6.0)),
                    );
                    if ui.button("Добавить").clicked() && !app.skiplist_input.trim().is_empty()
                    {
                        cfg.skiplist.push(app.skiplist_input.trim().to_string());
                        app.skiplist_input.clear();
                    }
                });
                ui.add_space(8.0);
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
            });
        }
        SettingsPage::Interface => {
            settings_card(ui, "Тема и масштаб", |ui| {
                ui.horizontal(|ui| {
                    ui.label("Тема оформления:");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        egui::ComboBox::from_id_salt("cfg_theme")
                            .selected_text(match cfg.theme_mode.as_str() {
                                "light" => "Светлая",
                                "classic" => "Классическая DC++",
                                _ => "Тёмная",
                            })
                            .width(180.0)
                            .show_ui(ui, |ui| {
                                ui.selectable_value(&mut cfg.theme_mode, "dark".into(), "Тёмная");
                                ui.selectable_value(&mut cfg.theme_mode, "light".into(), "Светлая");
                                ui.selectable_value(
                                    &mut cfg.theme_mode,
                                    "classic".into(),
                                    "Классическая DC++",
                                );
                            });
                    });
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label("Масштаб интерфейса:");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add(egui::Slider::new(&mut cfg.ui_scale, 0.9..=1.6).suffix("×"));
                    });
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label("Размер шрифта чата:");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add(
                            egui::Slider::new(&mut cfg.chat_font_size, 11.5..=20.0).suffix(" pt"),
                        );
                    });
                });
            });

            settings_card(ui, "Окна и чат", |ui| {
                toggle_row(
                    ui,
                    "Показывать панель передач внизу",
                    &mut cfg.show_bottom_transfers,
                );
                toggle_row(
                    ui,
                    "Подтверждать закрытие вкладок хабов",
                    &mut cfg.confirm_hub_close,
                );
                toggle_row(
                    ui,
                    "Открывать Системный журнал при запуске",
                    &mut cfg.open_system_log_on_start,
                );
                toggle_row(
                    ui,
                    "Открывать Избранные хабы при запуске",
                    &mut cfg.open_favorites_on_start,
                );
                toggle_row(ui, "Показывать время сообщений", &mut cfg.show_timestamps);
                toggle_row(ui, "Показывать входы и выходы", &mut cfg.show_joins);
                toggle_row(
                    ui,
                    "Показывать страну в чате",
                    &mut cfg.show_country_in_chat,
                );
                toggle_row(
                    ui,
                    "Подсвечивать упоминания ника",
                    &mut cfg.highlight_mentions,
                );
                ui.add_space(6.0);
                labeled_input(
                    ui,
                    "Ключевые слова подсветки",
                    &mut cfg.highlight_keywords,
                    "слово1, слово2",
                );
            });
        }
        SettingsPage::Logs => {
            settings_card(ui, "Журналирование", |ui| {
                toggle_row(ui, "Логировать общий чат хабов", &mut cfg.log_main_chat);
                toggle_row(ui, "Логировать личные сообщения", &mut cfg.log_pm);
                toggle_row(ui, "Логировать загрузки", &mut cfg.log_downloads);
                toggle_row(ui, "Логировать отдачи", &mut cfg.log_uploads);
                toggle_row(ui, "Логировать системные сообщения", &mut cfg.log_system);
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label("Строк истории при открытии чата:");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add(egui::DragValue::new(&mut cfg.history_lines_on_open).range(0..=500));
                    });
                });
            });
        }
        SettingsPage::Hashing => {
            settings_card(ui, "Индексация SQLite HashStore.sqlite3", |ui| {
                ui.horizontal(|ui| {
                    ui.label("Потоки хеширования (0 = авто):");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add(egui::DragValue::new(&mut cfg.hash_threads).range(0..=64));
                    });
                });
                ui.add_space(8.0);
                ui.label(
                    RichText::new(format!(
                        "Проиндексировано: {} файлов ({})",
                        app.snapshot.share_files,
                        theme::format_bytes(app.snapshot.share_bytes)
                    ))
                    .weak(),
                );
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 10.0;
                    if ui
                        .button(format!("{}  Пересканировать шару", ic::ARROWS_CLOCKWISE))
                        .clicked()
                    {
                        app.engine.refresh_share_async();
                        app.status_banner = "Пересканирование шары запущено".into();
                    }
                    if ui.button(format!("{}  Очистить БД", ic::BROOM)).clicked() {
                        if let Ok(pruned) = app.engine.storage().verify_and_prune() {
                            app.status_banner = format!("Удалено устаревших записей: {pruned}");
                        }
                    }
                    if ui
                        .button(format!("{}  Сжать БД (VACUUM)", ic::DATABASE))
                        .clicked()
                        && app.engine.storage().compact().is_ok()
                    {
                        app.status_banner = "База HashStore.sqlite3 оптимизирована".into();
                    }
                });
            });
        }
        SettingsPage::Security => {
            settings_card(ui, "TLS и безопасность", |ui| {
                toggle_row(
                    ui,
                    "Использовать TLS 1.2/1.3 (автоапгрейд dchub:// при поддержке)",
                    &mut cfg.use_tls,
                );
                toggle_row(ui, "Требовать TLS для ADC-хабов", &mut cfg.require_tls);
                toggle_row(
                    ui,
                    "Разрешить пиров с приватными LAN-адресами",
                    &mut cfg.allow_private_peers,
                );
            });
            settings_card(ui, "Идентификаторы клиента", |ui| {
                ui.horizontal(|ui| {
                    ui.strong("CID:");
                    ui.add(
                        egui::Label::new(RichText::new(&app.snapshot.cid).monospace()).truncate(),
                    );
                    if ui.small_button(ic::COPY).clicked() {
                        ui.output_mut(|o| o.copied_text = app.snapshot.cid.clone());
                    }
                });
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.strong("KEYP:");
                    ui.add(
                        egui::Label::new(RichText::new(&app.snapshot.keyprint).monospace())
                            .truncate(),
                    );
                    if ui.small_button(ic::COPY).clicked() {
                        ui.output_mut(|o| o.copied_text = app.snapshot.keyprint.clone());
                    }
                });
            });
        }
        SettingsPage::Hublists => {
            settings_card(
                ui,
                "Источники списков хабов (JSON / XML)",
                |ui| {
                    let mut joined = cfg.hublist_servers.join("\n");
                    if ui
                        .add(
                            egui::TextEdit::multiline(&mut joined)
                                .desired_rows(7)
                                .desired_width(f32::INFINITY)
                                .margin(Margin::same(10.0)),
                        )
                        .changed()
                    {
                        cfg.hublist_servers = joined
                            .lines()
                            .map(|l| l.trim().to_string())
                            .filter(|l| !l.is_empty())
                            .collect();
                    }
                },
            );
            settings_card(ui, "DHT Bootstrap и GeoIP", |ui| {
                let mut dht_j = cfg.dht_bootstrap_urls.join("\n");
                if ui
                    .add(
                        egui::TextEdit::multiline(&mut dht_j)
                            .desired_rows(2)
                            .desired_width(f32::INFINITY)
                            .margin(Margin::same(10.0)),
                    )
                    .changed()
                {
                    cfg.dht_bootstrap_urls = dht_j
                        .lines()
                        .map(|l| l.trim().to_string())
                        .filter(|l| !l.is_empty())
                        .collect();
                }
                ui.add_space(10.0);
                toggle_row(
                    ui,
                    "Включить GeoIP (.mmdb IPv4/IPv6)",
                    &mut cfg.enable_geoip,
                );
                toggle_row(
                    ui,
                    "Автообновление GeoLite2-Country.mmdb",
                    &mut cfg.auto_update_geoip,
                );
                ui.add_space(6.0);
                if ui
                    .button(format!("{}  Обновить GeoIP сейчас", ic::MAP_PIN))
                    .clicked()
                {
                    let eng = app.engine.clone();
                    app.rt.spawn(async move {
                        let _ = eng.update_geoip().await;
                    });
                    app.status_banner = "Загрузка GeoLite2-Country.mmdb...".into();
                }
            });
        }
        SettingsPage::IpFilter => {
            settings_card(ui, "IP-фильтр (CIDR)", |ui| {
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [180.0, 32.0],
                        egui::TextEdit::singleline(&mut app.ip_filter_cidr)
                            .hint_text("10.0.0.0/8")
                            .margin(Margin::symmetric(8.0, 6.0)),
                    );
                    ui.add_sized(
                        [220.0, 32.0],
                        egui::TextEdit::singleline(&mut app.ip_filter_reason)
                            .hint_text("Причина")
                            .margin(Margin::symmetric(8.0, 6.0)),
                    );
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
                ui.add_space(8.0);
                let mut rem = None;
                for (i, (cidr, reason)) in cfg.ip_filter_rules.iter().enumerate() {
                    ui.horizontal(|ui| {
                        ui.monospace(cidr);
                        ui.label(RichText::new(reason).weak());
                        if ui.small_button(ic::X).clicked() {
                            rem = Some(i);
                        }
                    });
                }
                if let Some(i) = rem {
                    cfg.ip_filter_rules.remove(i);
                }
            });
            settings_card(ui, "Лимиты безопасности", |ui| {
                ui.horizontal(|ui| {
                    ui.label("Максимум строк в чате:");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add(egui::DragValue::new(&mut cfg.max_chat_lines).range(200..=20000));
                    });
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label("Максимум одновременных P2P:");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add(
                            egui::DragValue::new(&mut cfg.max_concurrent_connections)
                                .range(16..=4096),
                        );
                    });
                });
            });
        }
        SettingsPage::Advanced => {
            settings_card(ui, "Расширения протокола", |ui| {
                toggle_row(
                    ui,
                    "Шифрованные UDP-ответы поиска (SUDP)",
                    &mut cfg.enable_sudp,
                );
                toggle_row(ui, "Кросс-проверка IPv4/IPv6 (HBRI)", &mut cfg.enable_hbri);
                toggle_row(ui, "Прямые зашифрованные ЛС (CCPM)", &mut cfg.enable_ccpm);
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label("Задержка переподключения (с):");
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.add(egui::DragValue::new(&mut cfg.reconnect_delay_sec).range(3..=300));
                    });
                });
            });

            settings_card(ui, "Импорт из EiskaltDC++ / DC++ (XML)", |ui| {
                ui.horizontal(|ui| {
                    ui.add_sized(
                        [ui.available_width() - 140.0, 34.0],
                        egui::TextEdit::singleline(&mut app.legacy_dir_input)
                            .margin(Margin::symmetric(10.0, 7.0)),
                    );
                    if ui
                        .add(
                            egui::Button::new("Импортировать")
                                .min_size(Vec2::new(124.0, 34.0))
                                .rounding(Rounding::same(8.0)),
                        )
                        .clicked()
                        && !app.legacy_dir_input.trim().is_empty()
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
            });
        }
    }
}

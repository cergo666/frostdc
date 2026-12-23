//! Top 3-row classic DC++ / FearDC window chrome:
//! Menu bar, Phosphor vector icon toolbar, and unified open tabs strip.

use crate::app::{ActiveTab, DcApp, SettingsPage};
use crate::icons::ic;
use crate::theme;
use egui::{Color32, RichText, Rounding, Stroke, Vec2};

pub fn show_menu_bar(app: &mut DcApp, ui: &mut egui::Ui, ctx: &egui::Context) {
    egui::menu::bar(ui, |ui| {
        ui.menu_button("Файл", |ui| {
            if ui
                .button(format!("{}  Быстрое подключение...", ic::PLUGS_CONNECTED))
                .clicked()
            {
                app.active_tab = ActiveTab::Hublist;
                ui.close_menu();
            }
            if ui
                .button(format!("{}  Обновить шару", ic::ARROWS_CLOCKWISE))
                .clicked()
            {
                app.engine.refresh_share_async();
                app.status_banner = "Пересканирование шары запущено".into();
                ui.close_menu();
            }
            if ui
                .button(format!("{}  Открыть файллист...", ic::FOLDER_OPEN))
                .clicked()
            {
                app.active_tab = ActiveTab::Filelists;
                ui.close_menu();
            }
            ui.separator();
            if ui.button(format!("{}  Настройки", ic::GEAR)).clicked() {
                app.open_settings(SettingsPage::ConnAuto);
                ui.close_menu();
            }
            ui.separator();
            if ui.button(format!("{}  Выход", ic::SIGN_OUT)).clicked() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        });

        ui.menu_button("Вид", |ui| {
            ui.checkbox(&mut app.show_bottom_transfers, "Панель передач внизу");
            ui.separator();
            ui.label(RichText::new("Тема оформления").small().weak());
            for (id, label) in [
                ("dark", "Тёмная (FearDC)"),
                ("light", "Светлая"),
                ("classic", "Классическая DC++"),
            ] {
                let selected = app.snapshot.config.theme_mode == id;
                if ui.selectable_label(selected, label).clicked() {
                    let mut cfg = app.snapshot.config.clone();
                    cfg.theme_mode = id.to_string();
                    cfg.dark_theme = id == "dark";
                    theme::apply_theme(ctx, &cfg.theme_mode, cfg.ui_scale);
                    let _ = app.engine.save_config(cfg);
                    app.refresh_snapshot();
                    ui.close_menu();
                }
            }
        });

        ui.menu_button("Избранное", |ui| {
            if ui.button(format!("{}  Избранные хабы", ic::STAR)).clicked() {
                app.active_tab = ActiveTab::Favorites;
                ui.close_menu();
            }
            if ui
                .button(format!("{}  Публичные хабы", ic::GLOBE))
                .clicked()
            {
                app.active_tab = ActiveTab::Hublist;
                ui.close_menu();
            }
            let favs = app.snapshot.favorites.clone();
            if !favs.is_empty() {
                ui.separator();
                for f in favs.into_iter().take(12) {
                    if ui.button(&f.name).clicked() {
                        let enc = if f.encoding.is_empty() {
                            None
                        } else {
                            Some(f.encoding)
                        };
                        app.connect_hub(f.address, f.failover_addresses, enc);
                        ui.close_menu();
                    }
                }
            }
        });

        ui.menu_button("Инструменты", |ui| {
            if ui
                .button(format!("{}  Поиск", ic::MAGNIFYING_GLASS))
                .clicked()
            {
                app.active_tab = ActiveTab::Search;
                ui.close_menu();
            }
            if ui
                .button(format!("{}  Очередь загрузок", ic::DOWNLOAD_SIMPLE))
                .clicked()
            {
                app.active_tab = ActiveTab::Queue;
                ui.close_menu();
            }
            if ui
                .button(format!("{}  Ход хеширования", ic::HASH))
                .clicked()
            {
                app.active_tab = ActiveTab::Hashing;
                ui.close_menu();
            }
            if ui
                .button(format!("{}  Статистика сети", ic::CHART_LINE))
                .clicked()
            {
                app.active_tab = ActiveTab::NetStats;
                ui.close_menu();
            }
            if ui
                .button(format!("{}  Системный журнал", ic::LIST_BULLETS))
                .clicked()
            {
                app.active_tab = ActiveTab::SystemLog;
                ui.close_menu();
            }
            if ui
                .button(format!("{}  Журнал протокола", ic::TERMINAL_WINDOW))
                .clicked()
            {
                app.active_tab = ActiveTab::ProtocolLog;
                ui.close_menu();
            }
        });

        ui.menu_button("Помощь", |ui| {
            if ui
                .button(format!("{}  О программе FrostDC", ic::INFO))
                .clicked()
            {
                app.status_banner = format!(
                    "FrostDC v0.1.0 · CID: {}",
                    &app.snapshot.cid[..app.snapshot.cid.len().min(12)]
                );
                ui.close_menu();
            }
        });
    });
}

pub fn show_icon_toolbar(app: &mut DcApp, ui: &mut egui::Ui, ctx: &egui::Context) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(4.0, 2.0);
        let btn = |ui: &mut egui::Ui, glyph: &str, tip: &str, active: bool| -> bool {
            let text = if active {
                RichText::new(glyph).size(17.0).color(Color32::WHITE)
            } else {
                RichText::new(glyph).size(17.0)
            };
            ui.add(
                egui::Button::new(text)
                    .fill(if active {
                        Color32::from_rgb(37, 99, 235)
                    } else {
                        Color32::TRANSPARENT
                    })
                    .min_size(Vec2::new(30.0, 26.0))
                    .rounding(Rounding::same(4.0)),
            )
            .on_hover_text(tip)
            .clicked()
        };

        if btn(
            ui,
            ic::GLOBE,
            "Публичные хабы",
            app.active_tab == ActiveTab::Hublist,
        ) {
            app.active_tab = ActiveTab::Hublist;
        }
        if btn(
            ui,
            ic::STAR,
            "Избранные хабы",
            app.active_tab == ActiveTab::Favorites,
        ) {
            app.active_tab = ActiveTab::Favorites;
        }
        ui.separator();
        if btn(
            ui,
            ic::MAGNIFYING_GLASS,
            "Поиск",
            app.active_tab == ActiveTab::Search,
        ) {
            app.active_tab = ActiveTab::Search;
        }
        if btn(
            ui,
            ic::FOLDER_OPEN,
            "Файллисты",
            app.active_tab == ActiveTab::Filelists,
        ) {
            app.active_tab = ActiveTab::Filelists;
        }
        if btn(
            ui,
            ic::DOWNLOAD_SIMPLE,
            "Очередь загрузок",
            app.active_tab == ActiveTab::Queue,
        ) {
            app.active_tab = ActiveTab::Queue;
        }
        ui.separator();
        if btn(
            ui,
            ic::HASH,
            "Ход хеширования",
            app.active_tab == ActiveTab::Hashing,
        ) {
            app.active_tab = ActiveTab::Hashing;
        }
        if btn(ui, ic::ARROWS_CLOCKWISE, "Обновить шару", false) {
            app.engine.refresh_share_async();
            app.status_banner = "Пересканирование шары запущено".into();
        }
        if btn(
            ui,
            ic::CHART_LINE,
            "Статистика сети",
            app.active_tab == ActiveTab::NetStats,
        ) {
            app.active_tab = ActiveTab::NetStats;
        }
        if btn(
            ui,
            ic::LIST_BULLETS,
            "Системный журнал",
            app.active_tab == ActiveTab::SystemLog,
        ) {
            app.active_tab = ActiveTab::SystemLog;
        }
        if btn(
            ui,
            ic::TERMINAL_WINDOW,
            "Журнал протокола",
            app.active_tab == ActiveTab::ProtocolLog,
        ) {
            app.active_tab = ActiveTab::ProtocolLog;
        }
        ui.separator();
        if btn(ui, ic::GEAR, "Настройки", app.settings_open) {
            app.open_settings(SettingsPage::ConnAuto);
        }

        // Right-aligned quick connect URI bar + theme switcher
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let is_dark = app.snapshot.config.theme_mode == "dark";
            let theme_icon = if is_dark { ic::SUN } else { ic::MOON };
            if ui
                .button(RichText::new(theme_icon).size(15.0))
                .on_hover_text("Переключить тему")
                .clicked()
            {
                let mut cfg = app.snapshot.config.clone();
                cfg.theme_mode = if is_dark { "light" } else { "dark" }.into();
                cfg.dark_theme = !is_dark;
                theme::apply_theme(ctx, &cfg.theme_mode, cfg.ui_scale);
                let _ = app.engine.save_config(cfg);
                app.refresh_snapshot();
            }

            if ui
                .button(format!("{} Войти", ic::PLUGS_CONNECTED))
                .clicked()
            {
                submit_quick_connect(app);
            }
            let resp = ui.add(
                egui::TextEdit::singleline(&mut app.connect_input)
                    .hint_text("dchub:// | nmdcs:// | adcs:// | magnet:?...")
                    .desired_width(270.0),
            );
            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                submit_quick_connect(app);
            }
        });
    });
}

fn submit_quick_connect(app: &mut DcApp) {
    let uri = app.connect_input.trim().to_string();
    if uri.is_empty() {
        return;
    }
    if uri.starts_with("magnet:?") {
        let eng = app.engine.clone();
        app.rt.spawn(async move {
            let _ = eng.add_magnet(&uri).await;
        });
        app.status_banner = "Magnet добавлен в очередь".into();
        app.active_tab = ActiveTab::Queue;
    } else {
        app.connect_hub(uri, Vec::new(), None);
    }
    app.connect_input.clear();
}

pub fn show_tabs_bar(app: &mut DcApp, ui: &mut egui::Ui) {
    egui::ScrollArea::horizontal()
        .id_salt("open_tabs_scroll")
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(4.0, 2.0);
                let tool_tabs = [
                    (ActiveTab::SystemLog, ic::LIST_BULLETS, "Системный журнал"),
                    (ActiveTab::Favorites, ic::STAR, "Избранные хабы"),
                    (ActiveTab::Hublist, ic::GLOBE, "Список хабов"),
                    (ActiveTab::Search, ic::MAGNIFYING_GLASS, "Поиск"),
                    (ActiveTab::Filelists, ic::FOLDER_OPEN, "Файллисты"),
                    (ActiveTab::Queue, ic::DOWNLOAD_SIMPLE, "Очередь"),
                    (ActiveTab::Hashing, ic::HASH, "Хеширование"),
                    (ActiveTab::NetStats, ic::CHART_LINE, "Статистика"),
                    (ActiveTab::ProtocolLog, ic::TERMINAL_WINDOW, "Протокол"),
                ];
                for (tab, glyph, title) in tool_tabs {
                    let active = app.active_tab == tab;
                    let fill = if active {
                        Color32::from_rgb(37, 99, 235)
                    } else {
                        ui.visuals().faint_bg_color
                    };
                    let fg = if active {
                        Color32::WHITE
                    } else {
                        ui.visuals().text_color()
                    };
                    let r = egui::Button::new(
                        RichText::new(format!("{glyph} {title}"))
                            .size(12.0)
                            .color(fg),
                    )
                    .fill(fill)
                    .rounding(Rounding::same(12.0))
                    .min_size(Vec2::new(0.0, 22.0));
                    if ui.add(r).clicked() {
                        app.active_tab = tab;
                    }
                }

                if !app.snapshot.hubs.is_empty() {
                    ui.separator();
                }

                let mut to_close: Option<String> = None;
                let hubs = app.snapshot.hubs.clone();
                for hub in hubs {
                    let tab = ActiveTab::Hub(hub.url.clone());
                    let active = app.active_tab == tab;
                    let dot_color = if hub.connected {
                        Color32::from_rgb(52, 211, 153)
                    } else {
                        Color32::from_rgb(251, 191, 36)
                    };
                    let raw_name = if hub.name.is_empty() {
                        &hub.url
                    } else {
                        &hub.name
                    };
                    let short_name: String = raw_name.chars().take(24).collect();
                    let frame_fill = if active {
                        Color32::from_rgb(37, 99, 235)
                    } else {
                        ui.visuals().faint_bg_color
                    };
                    let stroke = if active {
                        Stroke::new(1.0_f32, Color32::from_rgb(96, 165, 250))
                    } else {
                        Stroke::new(1.0_f32, ui.visuals().widgets.noninteractive.bg_stroke.color)
                    };
                    egui::Frame::none()
                        .fill(frame_fill)
                        .stroke(stroke)
                        .rounding(Rounding::same(12.0))
                        .inner_margin(egui::Margin::symmetric(8.0, 2.0))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 4.0;
                                let text_col = if active {
                                    Color32::WHITE
                                } else {
                                    ui.visuals().text_color()
                                };
                                let (dot_rect, _) = ui.allocate_exact_size(
                                    egui::Vec2::splat(8.0),
                                    egui::Sense::hover(),
                                );
                                ui.painter()
                                    .circle_filled(dot_rect.center(), 3.5, dot_color);
                                if ui
                                    .add(
                                        egui::Label::new(
                                            RichText::new(format!(
                                                "{short_name} ({})",
                                                hub.users.len()
                                            ))
                                            .size(12.0)
                                            .color(text_col),
                                        )
                                        .sense(egui::Sense::click()),
                                    )
                                    .clicked()
                                {
                                    app.active_tab = tab;
                                }
                                if ui
                                    .add(
                                        egui::Label::new(
                                            RichText::new(ic::X).size(11.0).color(text_col),
                                        )
                                        .sense(egui::Sense::click()),
                                    )
                                    .on_hover_text("Закрыть хаб")
                                    .clicked()
                                {
                                    to_close = Some(hub.url.clone());
                                }
                            });
                        });
                }
                if let Some(url) = to_close {
                    let eng = app.engine.clone();
                    let url_bg = url.clone();
                    app.rt.spawn(async move {
                        eng.disconnect_hub(&url_bg).await;
                    });
                    if app.active_tab == ActiveTab::Hub(url) {
                        app.active_tab = ActiveTab::Hublist;
                    }
                }
            });
        });
}

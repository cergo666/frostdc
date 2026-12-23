//! Top 3-row classic DC++ / modern desktop window chrome:
//! Menu bar, spacious Phosphor vector icon toolbar, closable on-demand tabs strip, and About modal.

use crate::app::{ActiveTab, DcApp, SettingsPage};
use crate::icons::{ic, paint_circle_icon_badge};
use crate::theme;
use egui::{Color32, RichText, Rounding, Stroke, Vec2};

pub fn show_menu_bar(app: &mut DcApp, ui: &mut egui::Ui, ctx: &egui::Context) {
    egui::menu::bar(ui, |ui| {
        ui.spacing_mut().item_spacing.x = 10.0;

        ui.menu_button("Файл", |ui| {
            ui.set_min_width(220.0);
            if ui
                .button(format!("{}   Публичные хабы...", ic::GLOBE))
                .clicked()
            {
                app.open_tab(ActiveTab::Hublist);
                ui.close_menu();
            }
            if ui
                .button(format!("{}   Обновить шару", ic::ARROWS_CLOCKWISE))
                .clicked()
            {
                app.engine.refresh_share_async();
                app.status_banner = "Пересканирование шары запущено".into();
                ui.close_menu();
            }
            if ui
                .button(format!("{}   Открыть файллист...", ic::FOLDER_OPEN))
                .clicked()
            {
                app.open_tab(ActiveTab::Filelists);
                ui.close_menu();
            }
            ui.separator();
            if ui.button(format!("{}   Настройки", ic::GEAR)).clicked() {
                app.open_settings(SettingsPage::Personal);
                ui.close_menu();
            }
            ui.separator();
            if ui.button(format!("{}   Выход", ic::SIGN_OUT)).clicked() {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        });

        ui.menu_button("Вид", |ui| {
            ui.set_min_width(220.0);
            if ui
                .checkbox(&mut app.show_bottom_transfers, "Панель передач внизу")
                .changed()
            {
                let mut cfg = app.snapshot.config.clone();
                cfg.show_bottom_transfers = app.show_bottom_transfers;
                let _ = app.engine.save_config(cfg);
                app.refresh_snapshot();
            }
            ui.separator();
            ui.label(RichText::new("Тема оформления").small().weak());
            for (id, label) in [
                ("dark", "Тёмная"),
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
            ui.set_min_width(220.0);
            if ui
                .button(format!("{}   Избранные хабы", ic::STAR))
                .clicked()
            {
                app.open_tab(ActiveTab::Favorites);
                ui.close_menu();
            }
            if ui
                .button(format!("{}   Публичные хабы", ic::GLOBE))
                .clicked()
            {
                app.open_tab(ActiveTab::Hublist);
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
            ui.set_min_width(220.0);
            if ui
                .button(format!("{}   Поиск", ic::MAGNIFYING_GLASS))
                .clicked()
            {
                app.open_tab(ActiveTab::Search);
                ui.close_menu();
            }
            if ui
                .button(format!("{}   Очередь загрузок", ic::DOWNLOAD_SIMPLE))
                .clicked()
            {
                app.open_tab(ActiveTab::Queue);
                ui.close_menu();
            }
            if ui
                .button(format!("{}   Ход хеширования", ic::HASH))
                .clicked()
            {
                app.open_tab(ActiveTab::Hashing);
                ui.close_menu();
            }
            if ui
                .button(format!("{}   Статистика сети", ic::CHART_LINE))
                .clicked()
            {
                app.open_tab(ActiveTab::NetStats);
                ui.close_menu();
            }
            if ui
                .button(format!("{}   Системный журнал", ic::LIST_BULLETS))
                .clicked()
            {
                app.open_tab(ActiveTab::SystemLog);
                ui.close_menu();
            }
            if ui
                .button(format!("{}   Журнал протокола", ic::TERMINAL_WINDOW))
                .clicked()
            {
                app.open_tab(ActiveTab::ProtocolLog);
                ui.close_menu();
            }
        });

        ui.menu_button("Помощь", |ui| {
            ui.set_min_width(220.0);
            if ui
                .button(format!("{}   О программе FrostDC", ic::INFO))
                .clicked()
            {
                app.about_open = true;
                ui.close_menu();
            }
            if ui
                .button(format!("{}   Репозиторий GitHub", ic::GITHUB_LOGO))
                .clicked()
            {
                ctx.open_url(egui::OpenUrl::new_tab(
                    "https://github.com/cergo666/frostdc",
                ));
                ui.close_menu();
            }
        });
    });
}

pub fn show_icon_toolbar(app: &mut DcApp, ui: &mut egui::Ui, ctx: &egui::Context) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 4.0);
        let btn = |ui: &mut egui::Ui, glyph: &str, tip: &str, active: bool| -> bool {
            let fg = if active {
                Color32::WHITE
            } else {
                ui.visuals().text_color()
            };
            let fill = if active {
                Color32::from_rgb(37, 99, 235)
            } else {
                ui.visuals().faint_bg_color
            };
            let stroke = if active {
                Stroke::new(1.0_f32, Color32::from_rgb(96, 165, 250))
            } else {
                Stroke::NONE
            };
            ui.add(
                egui::Button::new(RichText::new(glyph).size(19.5).color(fg))
                    .fill(fill)
                    .stroke(stroke)
                    .min_size(Vec2::new(36.0, 34.0))
                    .rounding(Rounding::same(8.0)),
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
            app.open_tab(ActiveTab::Hublist);
        }
        if btn(
            ui,
            ic::STAR,
            "Избранные хабы",
            app.active_tab == ActiveTab::Favorites,
        ) {
            app.open_tab(ActiveTab::Favorites);
        }

        ui.add_space(4.0);
        ui.separator();
        ui.add_space(4.0);

        if btn(
            ui,
            ic::MAGNIFYING_GLASS,
            "Поиск",
            app.active_tab == ActiveTab::Search,
        ) {
            app.open_tab(ActiveTab::Search);
        }
        if btn(
            ui,
            ic::FOLDER_OPEN,
            "Файллисты",
            app.active_tab == ActiveTab::Filelists,
        ) {
            app.open_tab(ActiveTab::Filelists);
        }
        if btn(
            ui,
            ic::DOWNLOAD_SIMPLE,
            "Очередь загрузок",
            app.active_tab == ActiveTab::Queue,
        ) {
            app.open_tab(ActiveTab::Queue);
        }

        ui.add_space(4.0);
        ui.separator();
        ui.add_space(4.0);

        if btn(
            ui,
            ic::HASH,
            "Ход хеширования",
            app.active_tab == ActiveTab::Hashing,
        ) {
            app.open_tab(ActiveTab::Hashing);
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
            app.open_tab(ActiveTab::NetStats);
        }
        if btn(
            ui,
            ic::LIST_BULLETS,
            "Системный журнал",
            app.active_tab == ActiveTab::SystemLog,
        ) {
            app.open_tab(ActiveTab::SystemLog);
        }
        if btn(
            ui,
            ic::TERMINAL_WINDOW,
            "Журнал протокола",
            app.active_tab == ActiveTab::ProtocolLog,
        ) {
            app.open_tab(ActiveTab::ProtocolLog);
        }

        ui.add_space(4.0);
        ui.separator();
        ui.add_space(4.0);

        if btn(ui, ic::GEAR, "Настройки", app.settings_open) {
            app.open_settings(SettingsPage::Personal);
        }

        // Right-aligned quick connect URI bar + theme switcher
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let is_dark = app.snapshot.config.theme_mode == "dark";
            let theme_icon = if is_dark { ic::SUN } else { ic::MOON };
            if ui
                .add(
                    egui::Button::new(RichText::new(theme_icon).size(18.0))
                        .fill(ui.visuals().faint_bg_color)
                        .min_size(Vec2::new(34.0, 32.0))
                        .rounding(Rounding::same(8.0)),
                )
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
                .add(
                    egui::Button::new(
                        RichText::new(format!("{}  Подключить", ic::PLUGS_CONNECTED))
                            .color(Color32::WHITE),
                    )
                    .fill(Color32::from_rgb(37, 99, 235))
                    .min_size(Vec2::new(0.0, 32.0))
                    .rounding(Rounding::same(8.0)),
                )
                .clicked()
            {
                submit_quick_connect(app);
            }
            let resp = ui.add_sized(
                [280.0, 32.0],
                egui::TextEdit::singleline(&mut app.connect_input)
                    .hint_text("dchub:// | nmdcs:// | adcs:// | magnet:?...")
                    .margin(egui::Margin::symmetric(10.0, 6.0)),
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
        app.open_tab(ActiveTab::Queue);
    } else {
        app.connect_hub(uri, Vec::new(), None);
    }
    app.connect_input.clear();
}

fn tab_meta(tab: &ActiveTab) -> (&'static str, &'static str) {
    match tab {
        ActiveTab::SystemLog => (ic::LIST_BULLETS, "Системный журнал"),
        ActiveTab::Favorites => (ic::STAR, "Избранные хабы"),
        ActiveTab::Hublist => (ic::GLOBE, "Список хабов"),
        ActiveTab::Search => (ic::MAGNIFYING_GLASS, "Поиск"),
        ActiveTab::Filelists => (ic::FOLDER_OPEN, "Файллисты"),
        ActiveTab::Queue => (ic::DOWNLOAD_SIMPLE, "Очередь"),
        ActiveTab::Hashing => (ic::HASH, "Хеширование"),
        ActiveTab::NetStats => (ic::CHART_LINE, "Статистика"),
        ActiveTab::ProtocolLog => (ic::TERMINAL_WINDOW, "Протокол"),
        ActiveTab::Hub(_) => (ic::GLOBE, "Хаб"),
    }
}

pub fn show_tabs_bar(app: &mut DcApp, ui: &mut egui::Ui) {
    let mut tool_to_close: Option<ActiveTab> = None;
    let mut hub_to_close: Option<String> = None;

    egui::ScrollArea::horizontal()
        .id_salt("open_tabs_scroll")
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 4.0);

                let open_tabs = app.open_tabs.clone();
                for tab in open_tabs {
                    let active = app.active_tab == tab;
                    let (glyph, title) = tab_meta(&tab);
                    let fill = if active {
                        Color32::from_rgb(37, 99, 235)
                    } else {
                        ui.visuals().faint_bg_color
                    };
                    let stroke = if active {
                        Stroke::new(1.0_f32, Color32::from_rgb(96, 165, 250))
                    } else {
                        Stroke::new(1.0_f32, ui.visuals().widgets.noninteractive.bg_stroke.color)
                    };
                    let fg = if active {
                        Color32::WHITE
                    } else {
                        ui.visuals().text_color()
                    };
                    egui::Frame::none()
                        .fill(fill)
                        .stroke(stroke)
                        .rounding(Rounding::same(8.0))
                        .inner_margin(egui::Margin::symmetric(12.0, 5.0))
                        .show(ui, |ui| {
                            ui.set_min_height(20.0);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                let lbl = ui.add(
                                    egui::Label::new(
                                        RichText::new(format!("{glyph}  {title}"))
                                            .size(13.5)
                                            .color(fg),
                                    )
                                    .sense(egui::Sense::click()),
                                );
                                if lbl.clicked() {
                                    app.active_tab = tab.clone();
                                }
                                if lbl.middle_clicked() {
                                    tool_to_close = Some(tab.clone());
                                }
                                if ui
                                    .add(
                                        egui::Label::new(RichText::new(ic::X).size(12.0).color(fg))
                                            .sense(egui::Sense::click()),
                                    )
                                    .on_hover_text("Закрыть вкладку")
                                    .clicked()
                                {
                                    tool_to_close = Some(tab.clone());
                                }
                            });
                        });
                }

                if !app.open_tabs.is_empty() && !app.snapshot.hubs.is_empty() {
                    ui.add_space(2.0);
                    ui.separator();
                    ui.add_space(2.0);
                }

                let hubs = app.snapshot.hubs.clone();
                for hub in hubs {
                    let tab = ActiveTab::Hub(hub.url.clone());
                    let active = app.active_tab == tab;
                    let dot_color = if hub.connected {
                        if hub.is_tls {
                            Color32::from_rgb(52, 211, 153)
                        } else {
                            Color32::from_rgb(96, 165, 250)
                        }
                    } else {
                        Color32::from_rgb(251, 191, 36)
                    };
                    let raw_name = if hub.name.is_empty() {
                        &hub.url
                    } else {
                        &hub.name
                    };
                    let short_name: String = raw_name.chars().take(26).collect();
                    let fill = if active {
                        Color32::from_rgb(37, 99, 235)
                    } else {
                        ui.visuals().faint_bg_color
                    };
                    let stroke = if active {
                        Stroke::new(1.0_f32, Color32::from_rgb(96, 165, 250))
                    } else {
                        Stroke::new(1.0_f32, ui.visuals().widgets.noninteractive.bg_stroke.color)
                    };
                    let fg = if active {
                        Color32::WHITE
                    } else {
                        ui.visuals().text_color()
                    };
                    egui::Frame::none()
                        .fill(fill)
                        .stroke(stroke)
                        .rounding(Rounding::same(8.0))
                        .inner_margin(egui::Margin::symmetric(12.0, 5.0))
                        .show(ui, |ui| {
                            ui.set_min_height(20.0);
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 6.0;
                                let (dot_rect, _) = ui.allocate_exact_size(
                                    egui::Vec2::splat(9.0),
                                    egui::Sense::hover(),
                                );
                                ui.painter()
                                    .circle_filled(dot_rect.center(), 4.0, dot_color);
                                let lbl = ui.add(
                                    egui::Label::new(
                                        RichText::new(format!(
                                            "{short_name} ({})",
                                            hub.users.len()
                                        ))
                                        .size(13.5)
                                        .color(fg),
                                    )
                                    .sense(egui::Sense::click()),
                                );
                                if lbl.clicked() {
                                    app.active_tab = tab;
                                }
                                if lbl.middle_clicked() {
                                    hub_to_close = Some(hub.url.clone());
                                }
                                if ui
                                    .add(
                                        egui::Label::new(RichText::new(ic::X).size(12.0).color(fg))
                                            .sense(egui::Sense::click()),
                                    )
                                    .on_hover_text("Отключиться и закрыть хаб")
                                    .clicked()
                                {
                                    hub_to_close = Some(hub.url.clone());
                                }
                            });
                        });
                }
            });
        });

    if let Some(tab) = tool_to_close {
        app.close_tab(&tab);
    }
    if let Some(url) = hub_to_close {
        let eng = app.engine.clone();
        let url_bg = url.clone();
        app.rt.spawn(async move {
            eng.disconnect_hub(&url_bg).await;
        });
        if app.active_tab == ActiveTab::Hub(url) {
            app.active_tab = app.open_tabs.last().cloned().unwrap_or(ActiveTab::Hublist);
        }
    }
}

pub fn show_about_window(app: &mut DcApp, ctx: &egui::Context) {
    let mut open = app.about_open;
    let mut close_btn = false;

    egui::Window::new("О программе FrostDC")
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(480.0)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                let (rect, _) =
                    ui.allocate_exact_size(Vec2::splat(48.0), egui::Sense::hover());
                paint_circle_icon_badge(
                    &ui.painter_at(rect),
                    rect.center(),
                    24.0,
                    Color32::from_rgb(37, 99, 235),
                    ic::GLOBE,
                );
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    ui.heading("FrostDC v0.1.0");
                    ui.label(
                        RichText::new(
                            "Компактный мультиплатформенный DC++ клиент на Rust (NMDC / NMDCS / ADC / ADCS / DHT)",
                        )
                        .small()
                        .weak(),
                    );
                });
            });

            ui.add_space(10.0);
            ui.separator();
            ui.add_space(6.0);

            egui::Frame::none()
                .fill(ui.visuals().faint_bg_color)
                .rounding(Rounding::same(10.0))
                .inner_margin(egui::Margin::same(12.0))
                .show(ui, |ui| {
                    ui.set_min_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.strong("CID:");
                        ui.add(
                            egui::Label::new(
                                RichText::new(&app.snapshot.cid).monospace().small(),
                            )
                            .truncate(),
                        );
                        if ui
                            .small_button(ic::COPY)
                            .on_hover_text("Копировать CID")
                            .clicked()
                        {
                            ui.output_mut(|o| o.copied_text = app.snapshot.cid.clone());
                        }
                    });
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        ui.strong("KEYP:");
                        ui.add(
                            egui::Label::new(
                                RichText::new(&app.snapshot.keyprint).monospace().small(),
                            )
                            .truncate(),
                        );
                        if ui
                            .small_button(ic::COPY)
                            .on_hover_text("Копировать KEYP")
                            .clicked()
                        {
                            ui.output_mut(|o| o.copied_text = app.snapshot.keyprint.clone());
                        }
                    });
                });

            ui.add_space(10.0);
            ui.hyperlink_to(
                format!("{}  github.com/cergo666/frostdc", ic::GITHUB_LOGO),
                "https://github.com/cergo666/frostdc",
            );
            ui.add_space(8.0);
            ui.label(
                RichText::new(
                    "Стек: Rust, Tokio, rustls, SQLite WAL, egui/eframe, egui-phosphor.\nВдохновлено проектами: EiskaltDC++, DC++, DCPlusPlus-Experimental, FlylinkDC++, FearDC.",
                )
                .small()
                .weak(),
            );

            ui.add_space(12.0);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui
                    .add(
                        egui::Button::new(RichText::new("Закрыть").color(Color32::WHITE))
                            .fill(Color32::from_rgb(37, 99, 235))
                            .min_size(Vec2::new(104.0, 34.0))
                            .rounding(Rounding::same(8.0)),
                    )
                    .clicked()
                {
                    close_btn = true;
                }
            });
        });

    if !open || close_btn {
        app.about_open = false;
    }
}

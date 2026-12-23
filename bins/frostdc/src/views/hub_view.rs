//! Polished Hub Tab (Screenshot 4):
//! Left: hub header (name, topic, TLS badge, live Encoding selector, /find, favorite toggle) +
//!       colored timestamped chat with clickable `magnet:` links, drag-and-drop temp shares, and slash commands.
//! Right: resizable 7-column sortable virtualized User List with vector role icons & country flags.

use crate::app::{ActiveTab, DcApp, UserSortCol};
use crate::icons::{ic, paint_country_flag, paint_pill_badge, paint_user_role_icon};
use crate::theme::{format_bytes, format_count};
use chrono::{DateTime, Local};
use dc_storage::FavoriteHub;
use egui::{Color32, RichText};
use egui_extras::{Column, TableBuilder};

pub fn show(app: &mut DcApp, ui: &mut egui::Ui, hub_url: &str) {
    let Some(hub) = app.snapshot.hubs.iter().find(|h| h.url == hub_url).cloned() else {
        ui.label("Хаб отключён.");
        return;
    };

    // Drag-and-drop file sharing into chat
    let dropped = ui.ctx().input(|i| i.raw.dropped_files.clone());
    for file in dropped {
        if let Some(path) = file.path {
            match app.engine.add_temp_chat_share(&path, &hub.url) {
                Ok(magnet) => {
                    if !app.chat_input.is_empty() && !app.chat_input.ends_with(' ') {
                        app.chat_input.push(' ');
                    }
                    app.chat_input.push_str(&magnet.to_uri());
                    app.status_banner = format!(
                        "Временная шара создана для {}",
                        path.file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_default()
                    );
                }
                Err(e) => {
                    app.status_banner = format!("Ошибка создания временной шары: {e}");
                }
            }
        }
    }

    // Resizable right-side 7-column User List (Screenshot 4)
    egui::SidePanel::right(format!("users_panel_{}", hub.url))
        .resizable(true)
        .default_width(450.0)
        .width_range(260.0..=780.0)
        .show_inside(ui, |ui| {
            let filter_lower = app.user_filter.to_ascii_lowercase();
            let mut users: Vec<_> = hub
                .users
                .iter()
                .filter(|u| {
                    filter_lower.is_empty()
                        || u.nick.to_ascii_lowercase().contains(&filter_lower)
                        || u.country.to_ascii_lowercase().contains(&filter_lower)
                        || u.country_name.to_ascii_lowercase().contains(&filter_lower)
                        || u.client.to_ascii_lowercase().contains(&filter_lower)
                        || u.ip.contains(&filter_lower)
                })
                .cloned()
                .collect();

            let asc = app.user_sort_asc;
            users.sort_by(|a, b| {
                let ord = match app.user_sort_col {
                    UserSortCol::Nick => a
                        .nick
                        .to_ascii_lowercase()
                        .cmp(&b.nick.to_ascii_lowercase()),
                    UserSortCol::Share => a.share_bytes.cmp(&b.share_bytes),
                    UserSortCol::Description => a.description.cmp(&b.description),
                    UserSortCol::Client => a.client.cmp(&b.client),
                    UserSortCol::Slots => a.slots.cmp(&b.slots),
                    UserSortCol::Ip => a.ip.cmp(&b.ip),
                    UserSortCol::Country => a.country.cmp(&b.country),
                };
                if asc {
                    ord
                } else {
                    ord.reverse()
                }
            });
            let total_share: u64 = users.iter().map(|u| u.share_bytes).sum();

            // Footer filter bar (anchored at bottom)
            egui::TopBottomPanel::bottom(format!("users_footer_{}", hub.url)).show_inside(
                ui,
                |ui| {
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut app.user_filter)
                                .hint_text(format!(
                                    "{} Фильтр пользователей...",
                                    ic::MAGNIFYING_GLASS
                                ))
                                .desired_width(160.0),
                        );
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            ui.label(
                                RichText::new(format!(
                                    "{} польз. · {}",
                                    format_count(users.len() as u64),
                                    format_bytes(total_share)
                                ))
                                .small()
                                .weak(),
                            );
                        });
                    });
                },
            );

            let sort_btn = |ui: &mut egui::Ui,
                            label: &str,
                            col: UserSortCol,
                            cur: UserSortCol,
                            asc: bool|
             -> bool {
                let arrow = if cur == col {
                    if asc {
                        " ▲"
                    } else {
                        " ▼"
                    }
                } else {
                    ""
                };
                ui.add(
                    egui::Label::new(RichText::new(format!("{label}{arrow}")).strong().small())
                        .sense(egui::Sense::click()),
                )
                .clicked()
            };

            TableBuilder::new(ui)
                .id_salt(format!("user_table_{}", hub.url))
                .striped(true)
                .resizable(true)
                .column(
                    Column::initial(155.0)
                        .at_least(90.0)
                        .resizable(true)
                        .clip(true),
                )
                .column(
                    Column::initial(92.0)
                        .at_least(60.0)
                        .resizable(true)
                        .clip(true),
                )
                .column(
                    Column::initial(105.0)
                        .at_least(60.0)
                        .resizable(true)
                        .clip(true),
                )
                .column(
                    Column::initial(118.0)
                        .at_least(60.0)
                        .resizable(true)
                        .clip(true),
                )
                .column(
                    Column::initial(56.0)
                        .at_least(42.0)
                        .resizable(true)
                        .clip(true),
                )
                .column(
                    Column::initial(115.0)
                        .at_least(70.0)
                        .resizable(true)
                        .clip(true),
                )
                .column(Column::remainder().at_least(85.0).clip(true))
                .header(26.0, |mut h| {
                    for (label, col) in [
                        ("Ник", UserSortCol::Nick),
                        ("Шара", UserSortCol::Share),
                        ("Описание", UserSortCol::Description),
                        ("Клиент", UserSortCol::Client),
                        ("Слоты", UserSortCol::Slots),
                        ("IP", UserSortCol::Ip),
                        ("Страна", UserSortCol::Country),
                    ] {
                        h.col(|ui| {
                            if sort_btn(ui, label, col, app.user_sort_col, app.user_sort_asc) {
                                if app.user_sort_col == col {
                                    app.user_sort_asc = !app.user_sort_asc;
                                } else {
                                    app.user_sort_col = col;
                                    app.user_sort_asc =
                                        !matches!(col, UserSortCol::Share | UserSortCol::Slots);
                                }
                            }
                        });
                    }
                })
                .body(|body| {
                    body.rows(24.0, users.len(), |mut row| {
                        let u = &users[row.index()];
                        row.col(|ui| {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = 5.0;
                                paint_user_role_icon(ui, u);
                                let resp = ui.add(
                                    egui::Label::new(RichText::new(&u.nick).size(13.0).color(
                                        if u.is_op {
                                            Color32::from_rgb(250, 204, 21)
                                        } else {
                                            ui.visuals().text_color()
                                        },
                                    ))
                                    .truncate(),
                                );
                                resp.context_menu(|ui| {
                                    if ui
                                        .button(format!(
                                            "{} Личное сообщение",
                                            ic::CHAT_CIRCLE_TEXT
                                        ))
                                        .clicked()
                                    {
                                        app.chat_input = format!("/pm {} ", u.nick);
                                        ui.close_menu();
                                    }
                                    if ui.button(format!("{} Копировать ник", ic::COPY)).clicked()
                                    {
                                        ui.output_mut(|o| o.copied_text = u.nick.clone());
                                        ui.close_menu();
                                    }
                                    if ui.button(format!("{} Копировать CID", ic::COPY)).clicked()
                                    {
                                        ui.output_mut(|o| o.copied_text = u.cid.clone());
                                        ui.close_menu();
                                    }
                                    if !u.ip.is_empty()
                                        && ui
                                            .button(format!("{} Копировать IP", ic::COPY))
                                            .clicked()
                                    {
                                        ui.output_mut(|o| o.copied_text = u.ip.clone());
                                        ui.close_menu();
                                    }
                                });
                            });
                        });
                        row.col(|ui| {
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.label(RichText::new(format_bytes(u.share_bytes)).size(12.5));
                                },
                            );
                        });
                        row.col(|ui| {
                            ui.add(
                                egui::Label::new(RichText::new(&u.description).size(12.5).weak())
                                    .truncate(),
                            );
                        });
                        row.col(|ui| {
                            ui.add(
                                egui::Label::new(RichText::new(&u.client).size(12.5).weak())
                                    .truncate(),
                            );
                        });
                        row.col(|ui| {
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    ui.label(RichText::new(u.slots.to_string()).size(12.5));
                                },
                            );
                        });
                        row.col(|ui| {
                            ui.label(RichText::new(&u.ip).monospace().size(12.5));
                        });
                        row.col(|ui| {
                            if !u.country.is_empty() {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 5.0;
                                    paint_country_flag(ui, &u.country);
                                    let lbl = if u.country_name.is_empty() {
                                        u.country.clone()
                                    } else {
                                        format!("{} - {}", u.country, u.country_name)
                                    };
                                    ui.add(
                                        egui::Label::new(RichText::new(lbl).size(12.5)).truncate(),
                                    );
                                });
                            }
                        });
                    });
                });
        });

    // Left: Hub header + Chat log + Composer
    ui.vertical(|ui| {
        // Header bar with encoding selector, TLS badge, topic, chat filter, favorite button
        ui.horizontal(|ui| {
            let dot = if hub.connected {
                Color32::from_rgb(52, 211, 153)
            } else {
                Color32::from_rgb(251, 191, 36)
            };
            let (dot_rect, _) =
                ui.allocate_exact_size(egui::Vec2::splat(9.0), egui::Sense::hover());
            ui.painter().circle_filled(dot_rect.center(), 4.0, dot);
            if hub.is_tls {
                paint_pill_badge(
                    ui,
                    "TLS",
                    Color32::from_rgb(20, 83, 45),
                    Color32::from_rgb(134, 239, 172),
                );
            }
            let title = if hub.name.is_empty() {
                &hub.url
            } else {
                &hub.name
            };
            ui.add(egui::Label::new(RichText::new(title).strong()).truncate())
                .on_hover_text(if hub.topic.is_empty() {
                    &hub.url
                } else {
                    &hub.topic
                });

            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let is_fav = app.snapshot.favorites.iter().any(|f| f.address == hub.url);
                let star_col = if is_fav {
                    Color32::from_rgb(250, 204, 21)
                } else {
                    ui.visuals().weak_text_color()
                };
                if ui
                    .add(egui::Button::new(RichText::new(ic::STAR).color(star_col)).frame(false))
                    .on_hover_text("Добавить хаб в избранное")
                    .clicked()
                {
                    let _ = app.engine.add_favorite_hub(FavoriteHub {
                        name: title.to_string(),
                        address: hub.url.clone(),
                        encoding: hub.encoding.clone(),
                        ..Default::default()
                    });
                    app.refresh_snapshot();
                }

                ui.add(
                    egui::TextEdit::singleline(&mut app.chat_filter)
                        .hint_text(format!("{} /find", ic::MAGNIFYING_GLASS))
                        .desired_width(110.0),
                );

                // Live Encoding Switcher
                egui::ComboBox::from_id_salt(format!("enc_combo_{}", hub.url))
                    .selected_text(format!("{} {}", ic::TEXT_T, hub.encoding))
                    .width(125.0)
                    .show_ui(ui, |ui| {
                        for (val, label) in [
                            ("AUTO", "Авто (UTF-8 / CP1251)"),
                            ("windows-1251", "Windows-1251"),
                            ("UTF-8", "UTF-8"),
                            ("KOI8-R", "KOI8-R"),
                            ("IBM866", "IBM866 (DOS)"),
                            ("windows-1252", "Windows-1252"),
                        ] {
                            if ui
                                .selectable_label(hub.encoding.eq_ignore_ascii_case(val), label)
                                .clicked()
                            {
                                let eng = app.engine.clone();
                                let url = hub.url.clone();
                                let enc_s = val.to_string();
                                app.rt.spawn(async move {
                                    eng.set_hub_encoding(&url, &enc_s).await;
                                });
                                app.status_banner = format!("Кодировка хаба изменена: {val}");
                            }
                        }
                    });
            });
        });

        if !hub.topic.is_empty() {
            ui.add(egui::Label::new(RichText::new(&hub.topic).small().weak()).truncate());
        }
        ui.separator();

        // Scrollable chat area
        let chat_height = (ui.available_height() - 40.0).max(120.0);
        let chat_filter_l = app.chat_filter.to_ascii_lowercase();
        let show_ts = app.snapshot.config.show_timestamps;
        let my_nick = app.snapshot.nick.clone();
        let font_sz = app.snapshot.config.chat_font_size.clamp(10.0, 22.0);

        egui::ScrollArea::vertical()
            .id_salt(format!("chat_scroll_{}", hub.url))
            .max_height(chat_height)
            .stick_to_bottom(true)
            .show(ui, |ui| {
                for msg in &hub.messages {
                    if !chat_filter_l.is_empty()
                        && !msg.text.to_ascii_lowercase().contains(&chat_filter_l)
                        && !msg.from.to_ascii_lowercase().contains(&chat_filter_l)
                    {
                        continue;
                    }
                    let ts_prefix = if show_ts {
                        let dt = DateTime::from_timestamp(msg.timestamp, 0)
                            .map(|d| d.with_timezone(&Local).format("%H:%M:%S").to_string())
                            .unwrap_or_default();
                        format!("[{dt}] ")
                    } else {
                        String::new()
                    };
                    let nick_col = if msg.is_pm {
                        Color32::from_rgb(244, 114, 182)
                    } else if msg.from == my_nick {
                        Color32::from_rgb(96, 165, 250)
                    } else {
                        Color32::from_rgb(134, 239, 172)
                    };

                    if let Some(idx) = msg.text.find("magnet:?") {
                        let magnet_uri = msg.text[idx..]
                            .split_whitespace()
                            .next()
                            .unwrap_or("")
                            .to_string();
                        ui.horizontal_wrapped(|ui| {
                            if !ts_prefix.is_empty() {
                                ui.label(
                                    RichText::new(&ts_prefix)
                                        .monospace()
                                        .size(font_sz - 1.5)
                                        .weak(),
                                );
                            }
                            if !msg.from.is_empty() {
                                ui.label(
                                    RichText::new(format!("<{}>", msg.from))
                                        .size(font_sz)
                                        .color(nick_col)
                                        .strong(),
                                );
                            }
                            ui.label(RichText::new(&msg.text).size(font_sz));
                            if !magnet_uri.is_empty()
                                && ui.small_button(format!("{} Скачать", ic::MAGNET)).clicked()
                            {
                                let eng = app.engine.clone();
                                app.rt.spawn(async move {
                                    let _ = eng.add_magnet(&magnet_uri).await;
                                });
                                app.status_banner = "Magnet добавлен в очередь".into();
                                app.open_tab(ActiveTab::Queue);
                            }
                        });
                    } else {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            if !ts_prefix.is_empty() {
                                ui.label(
                                    RichText::new(&ts_prefix)
                                        .monospace()
                                        .size(font_sz - 1.5)
                                        .weak(),
                                );
                            }
                            if msg.is_pm {
                                ui.label(
                                    RichText::new(format!("[PM {}]", msg.from))
                                        .size(font_sz)
                                        .color(nick_col)
                                        .strong(),
                                );
                            } else if !msg.from.is_empty() {
                                ui.label(
                                    RichText::new(format!("<{}>", msg.from))
                                        .size(font_sz)
                                        .color(nick_col)
                                        .strong(),
                                );
                            }
                            ui.label(RichText::new(&msg.text).size(font_sz));
                        });
                    }
                }
            });

        ui.separator();
        ui.horizontal(|ui| {
            if ui
                .button(RichText::new(ic::PAPERCLIP).size(15.0))
                .on_hover_text("Прикрепить файл (создать временную magnet-шару)")
                .clicked()
            {
                if let Some(path) = rfd::FileDialog::new().pick_file() {
                    if let Ok(m) = app.engine.add_temp_chat_share(&path, &hub.url) {
                        if !app.chat_input.is_empty() && !app.chat_input.ends_with(' ') {
                            app.chat_input.push(' ');
                        }
                        app.chat_input.push_str(&m.to_uri());
                    }
                }
            }
            let edit = ui.add(
                egui::TextEdit::singleline(&mut app.chat_input)
                    .hint_text("Сообщение (/fav, /pm <ник> <текст>, /clear, /hubinfo)...")
                    .desired_width((ui.available_width() - 108.0).max(100.0)),
            );
            let send_now = ui
                .button(format!("{} Отправить", ic::PAPER_PLANE_RIGHT))
                .clicked()
                || (edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
            if send_now && !app.chat_input.trim().is_empty() {
                let text = app.chat_input.trim().to_string();
                app.chat_input.clear();
                handle_chat_submit(app, &hub, text);
            }
        });
    });
}

fn handle_chat_submit(app: &mut DcApp, hub: &dc_core::HubSnapshot, text: String) {
    if text == "/fav" {
        let _ = app.engine.add_favorite_hub(FavoriteHub {
            name: if hub.name.is_empty() {
                hub.url.clone()
            } else {
                hub.name.clone()
            },
            address: hub.url.clone(),
            encoding: hub.encoding.clone(),
            ..Default::default()
        });
        app.refresh_snapshot();
        app.status_banner = format!("Хаб добавлен в избранное: {}", hub.url);
    } else if text == "/hubinfo" {
        app.status_banner = format!(
            "{} | {} | кодировка: {} | юзеров: {}",
            hub.name,
            hub.url,
            hub.encoding,
            hub.users.len()
        );
    } else if let Some(rest) = text.strip_prefix("/pm ") {
        if let Some((target, msg)) = rest.split_once(' ') {
            let eng = app.engine.clone();
            let url = hub.url.clone();
            let t = target.to_string();
            let m = msg.to_string();
            app.rt.spawn(async move {
                let _ = eng.send_pm(&url, &t, &m).await;
            });
        }
    } else {
        let eng = app.engine.clone();
        let url = hub.url.clone();
        app.rt.spawn(async move {
            let _ = eng.send_hub_message(&url, &text).await;
        });
    }
}

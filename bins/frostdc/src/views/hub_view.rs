use crate::app::{ActiveTab, DcApp};
use crate::theme::format_bytes;
use egui_extras::{Column, TableBuilder};

pub fn show(app: &mut DcApp, ui: &mut egui::Ui) {
    if app.snapshot.hubs.is_empty() {
        ui.centered_and_justified(|ui| {
            ui.label(
                "Нет открытых хабов. Введите адрес сверху (dchub:// / adcs://) или выберите хаб во вкладке «Публичные хабы».",
            );
        });
        return;
    }

    // Hub tabs strip
    ui.horizontal_wrapped(|ui| {
        let mut to_close: Option<String> = None;
        for hub in &app.snapshot.hubs {
            let label = if hub.name.is_empty() {
                hub.url.clone()
            } else {
                hub.name.clone()
            };
            let dot = if hub.connected { "🟢" } else { "🟡" };
            let selected = app.selected_hub_url.as_deref() == Some(hub.url.as_str());
            if ui
                .selectable_label(selected, format!("{dot} {label}"))
                .clicked()
            {
                app.selected_hub_url = Some(hub.url.clone());
            }
            if ui.small_button("×").on_hover_text("Отключить").clicked() {
                to_close = Some(hub.url.clone());
            }
        }
        if let Some(url) = to_close {
            let eng = app.engine.clone();
            let url_bg = url.clone();
            app.rt.spawn(async move {
                eng.disconnect_hub(&url_bg).await;
            });
            if app.selected_hub_url.as_deref() == Some(url.as_str()) {
                app.selected_hub_url = None;
            }
        }
    });
    ui.separator();

    let Some(sel_url) = app.selected_hub_url.clone() else {
        return;
    };
    let Some(hub) = app.snapshot.hubs.iter().find(|h| h.url == sel_url).cloned() else {
        return;
    };

    // Drag-and-drop file sharing into chat: creates a temporary share and appends its magnet link.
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

    ui.columns(2, |cols| {
        // Left: Chat log + clickable magnet links + composer
        cols[0].vertical(|ui| {
            ui.label(
                egui::RichText::new(format!(
                    "Статус: {}  |  Перетащите файл для magnet-шары",
                    hub.status
                ))
                .small()
                .weak(),
            );
            let chat_height = (ui.available_height() - 40.0).max(120.0);
            egui::ScrollArea::vertical()
                .max_height(chat_height)
                .stick_to_bottom(true)
                .show(ui, |ui| {
                    for msg in &hub.messages {
                        let prefix = if msg.is_pm {
                            format!("[PM {}]: ", msg.from)
                        } else if msg.from.is_empty() {
                            String::new()
                        } else {
                            format!("<{}> ", msg.from)
                        };
                        if let Some(idx) = msg.text.find("magnet:?") {
                            let magnet_uri = msg.text[idx..]
                                .split_whitespace()
                                .next()
                                .unwrap_or("")
                                .to_string();
                            ui.horizontal_wrapped(|ui| {
                                ui.label(format!("{prefix}{}", msg.text));
                                if !magnet_uri.is_empty()
                                    && ui.small_button("🧲 Скачать magnet").clicked()
                                {
                                    let eng = app.engine.clone();
                                    app.rt.spawn(async move {
                                        let _ = eng.add_magnet(&magnet_uri).await;
                                    });
                                    app.status_banner = "Magnet добавлен в очередь".into();
                                    app.active_tab = ActiveTab::Transfers;
                                }
                            });
                        } else {
                            ui.label(format!("{prefix}{}", msg.text));
                        }
                    }
                });
            ui.separator();
            ui.horizontal(|ui| {
                let edit = ui.add(
                    egui::TextEdit::singleline(&mut app.chat_input)
                        .hint_text("Сообщение в чат...")
                        .desired_width(ui.available_width() - 95.0),
                );
                let send_now = ui.button("Отправить").clicked()
                    || (edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
                if send_now && !app.chat_input.trim().is_empty() {
                    let text = app.chat_input.clone();
                    let url = hub.url.clone();
                    let eng = app.engine.clone();
                    app.rt.spawn(async move {
                        let _ = eng.send_hub_message(&url, &text).await;
                    });
                    app.chat_input.clear();
                }
            });
        });

        // Right: Virtualized user list with context menu (50k+ rows at 60+ FPS)
        cols[1].vertical(|ui| {
            ui.horizontal(|ui| {
                ui.label(format!("Пользователи ({}):", hub.users.len()));
                ui.add(
                    egui::TextEdit::singleline(&mut app.user_filter)
                        .hint_text("Фильтр по нику / стране...")
                        .desired_width(180.0),
                );
            });
            let filter_lower = app.user_filter.to_ascii_lowercase();
            let filtered: Vec<_> = hub
                .users
                .iter()
                .filter(|u| {
                    filter_lower.is_empty()
                        || u.nick.to_ascii_lowercase().contains(&filter_lower)
                        || u.country.to_ascii_lowercase().contains(&filter_lower)
                })
                .collect();

            TableBuilder::new(ui)
                .striped(true)
                .resizable(true)
                .column(Column::remainder().at_least(120.0))
                .column(Column::initial(90.0))
                .column(Column::initial(48.0))
                .column(Column::initial(54.0))
                .header(20.0, |mut h| {
                    h.col(|ui| {
                        ui.strong("Ник");
                    });
                    h.col(|ui| {
                        ui.strong("Шара");
                    });
                    h.col(|ui| {
                        ui.strong("Слоты");
                    });
                    h.col(|ui| {
                        ui.strong("Страна");
                    });
                })
                .body(|body| {
                    body.rows(18.0, filtered.len(), |mut row| {
                        let u = filtered[row.index()];
                        row.col(|ui| {
                            let resp = ui.label(&u.nick);
                            resp.context_menu(|ui| {
                                if ui.button("💬 Личное сообщение").clicked() {
                                    app.chat_input = format!("/pm {} ", u.nick);
                                    ui.close_menu();
                                }
                                if ui.button("📋 Копировать ник").clicked() {
                                    ui.output_mut(|o| o.copied_text = u.nick.clone());
                                    ui.close_menu();
                                }
                                if ui.button("📋 Копировать CID").clicked() {
                                    ui.output_mut(|o| o.copied_text = u.cid.clone());
                                    ui.close_menu();
                                }
                            });
                        });
                        row.col(|ui| {
                            ui.label(format_bytes(u.share_bytes));
                        });
                        row.col(|ui| {
                            ui.label(u.slots.to_string());
                        });
                        row.col(|ui| {
                            ui.label(format!("{} {}", u.flag, u.country));
                        });
                    });
                });
        });
    });
}

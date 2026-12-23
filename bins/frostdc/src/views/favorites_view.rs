//! Favorite Hubs manager with inline add/edit dialog, move up/down, auto-connect toggle, and encoding.

use crate::app::DcApp;
use crate::icons::ic;
use dc_storage::FavoriteHub;
use egui_extras::{Column, TableBuilder};

pub fn show(app: &mut DcApp, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        ui.heading(format!("{} Избранные хабы", ic::STAR));
        if ui.button(format!("{} Добавить", ic::PLUS)).clicked() {
            app.fav_edit = Some((None, FavoriteHub::default()));
        }
    });
    ui.separator();

    let mut favs = app.snapshot.favorites.clone();
    let mut changed = false;
    let mut connect_req: Option<(String, Vec<String>, Option<String>)> = None;

    TableBuilder::new(ui)
        .id_salt("favorites_table")
        .striped(true)
        .resizable(true)
        .column(
            Column::initial(58.0)
                .at_least(46.0)
                .resizable(true)
                .clip(true),
        )
        .column(
            Column::initial(220.0)
                .at_least(120.0)
                .resizable(true)
                .clip(true),
        )
        .column(Column::remainder().at_least(180.0).clip(true))
        .column(
            Column::initial(100.0)
                .at_least(70.0)
                .resizable(true)
                .clip(true),
        )
        .column(
            Column::initial(120.0)
                .at_least(75.0)
                .resizable(true)
                .clip(true),
        )
        .column(
            Column::initial(175.0)
                .at_least(140.0)
                .resizable(true)
                .clip(true),
        )
        .header(26.0, |mut h| {
            h.col(|ui| {
                ui.strong("Авто");
            });
            h.col(|ui| {
                ui.strong("Название");
            });
            h.col(|ui| {
                ui.strong("Адрес");
            });
            h.col(|ui| {
                ui.strong("Кодировка");
            });
            h.col(|ui| {
                ui.strong("Ник");
            });
            h.col(|ui| {
                ui.strong("Действия");
            });
        })
        .body(|body| {
            body.rows(28.0, favs.len(), |mut row| {
                let i = row.index();
                row.set_selected(app.selected_favorite_idx == Some(i));
                row.col(|ui| {
                    if ui.checkbox(&mut favs[i].auto_connect, "").changed() {
                        changed = true;
                    }
                });
                row.col(|ui| {
                    let resp = ui.add(
                        egui::Label::new(&favs[i].name)
                            .truncate()
                            .sense(egui::Sense::click()),
                    );
                    if resp.clicked() {
                        app.selected_favorite_idx = Some(i);
                    }
                    if resp.double_clicked() {
                        let enc = if favs[i].encoding.is_empty() {
                            None
                        } else {
                            Some(favs[i].encoding.clone())
                        };
                        connect_req = Some((
                            favs[i].address.clone(),
                            favs[i].failover_addresses.clone(),
                            enc,
                        ));
                    }
                });
                row.col(|ui| {
                    let resp = ui.add(
                        egui::Label::new(&favs[i].address)
                            .truncate()
                            .sense(egui::Sense::click()),
                    );
                    if resp.clicked() {
                        app.selected_favorite_idx = Some(i);
                    }
                    if resp.double_clicked() {
                        let enc = if favs[i].encoding.is_empty() {
                            None
                        } else {
                            Some(favs[i].encoding.clone())
                        };
                        connect_req = Some((
                            favs[i].address.clone(),
                            favs[i].failover_addresses.clone(),
                            enc,
                        ));
                    }
                });
                row.col(|ui| {
                    ui.label(if favs[i].encoding.is_empty() {
                        "AUTO"
                    } else {
                        &favs[i].encoding
                    });
                });
                row.col(|ui| {
                    ui.label(if favs[i].nick.is_empty() {
                        &app.snapshot.nick
                    } else {
                        &favs[i].nick
                    });
                });
                row.col(|ui| {
                    ui.horizontal(|ui| {
                        if ui
                            .small_button(ic::SIGN_IN)
                            .on_hover_text("Войти")
                            .clicked()
                        {
                            let enc = if favs[i].encoding.is_empty() {
                                None
                            } else {
                                Some(favs[i].encoding.clone())
                            };
                            connect_req = Some((
                                favs[i].address.clone(),
                                favs[i].failover_addresses.clone(),
                                enc,
                            ));
                        }
                        if ui
                            .small_button(ic::PENCIL_SIMPLE)
                            .on_hover_text("Изменить")
                            .clicked()
                        {
                            app.fav_edit = Some((Some(i), favs[i].clone()));
                        }
                        if i > 0
                            && ui
                                .small_button(ic::ARROW_UP)
                                .on_hover_text("Выше")
                                .clicked()
                        {
                            favs.swap(i, i - 1);
                            changed = true;
                        }
                        if i + 1 < favs.len()
                            && ui
                                .small_button(ic::ARROW_DOWN)
                                .on_hover_text("Ниже")
                                .clicked()
                        {
                            favs.swap(i, i + 1);
                            changed = true;
                        }
                        if ui
                            .small_button(ic::TRASH)
                            .on_hover_text("Удалить")
                            .clicked()
                        {
                            favs.remove(i);
                            changed = true;
                        }
                    });
                });
            });
        });

    if changed {
        let _ = app.engine.update_favorite_hubs(favs);
        app.refresh_snapshot();
    }
    if let Some((addr, fo, enc)) = connect_req {
        app.connect_hub(addr, fo, enc);
    }

    // Inline edit dialog
    if let Some((idx_opt, mut draft)) = app.fav_edit.clone() {
        let mut keep_open = true;
        let mut save_it = false;
        egui::Window::new(if idx_opt.is_some() {
            "Редактирование хаба"
        } else {
            "Новый избранный хаб"
        })
        .collapsible(false)
        .resizable(false)
        .open(&mut keep_open)
        .show(ui.ctx(), |ui| {
            egui::Grid::new("fav_edit_grid")
                .num_columns(2)
                .spacing([10.0, 6.0])
                .show(ui, |ui| {
                    ui.label("Название:");
                    ui.text_edit_singleline(&mut draft.name);
                    ui.end_row();
                    ui.label("Адрес:");
                    ui.text_edit_singleline(&mut draft.address);
                    ui.end_row();
                    ui.label("Ник (опц.):");
                    ui.text_edit_singleline(&mut draft.nick);
                    ui.end_row();
                    ui.label("Пароль:");
                    ui.add(egui::TextEdit::singleline(&mut draft.password).password(true));
                    ui.end_row();
                    ui.label("Кодировка:");
                    ui.text_edit_singleline(&mut draft.encoding);
                    ui.end_row();
                    ui.label("Автовход:");
                    ui.checkbox(&mut draft.auto_connect, "");
                    ui.end_row();
                });
            ui.separator();
            ui.horizontal(|ui| {
                if ui.button("Сохранить").clicked() && !draft.address.trim().is_empty() {
                    save_it = true;
                }
            });
        });

        if save_it {
            let mut list = app.snapshot.favorites.clone();
            if let Some(i) = idx_opt {
                if i < list.len() {
                    list[i] = draft;
                }
            } else {
                list.push(draft);
            }
            let _ = app.engine.update_favorite_hubs(list);
            app.refresh_snapshot();
            app.fav_edit = None;
        } else if keep_open {
            app.fav_edit = Some((idx_opt, draft));
        } else {
            app.fav_edit = None;
        }
    }
}

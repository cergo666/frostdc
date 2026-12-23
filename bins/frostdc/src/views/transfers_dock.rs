//! Docked opaque manually-resizable bottom Transfers panel with editable & resizable columns.

use crate::app::DcApp;
use crate::icons::{ic, paint_country_flag};
use crate::theme::format_bytes;
use egui::{Color32, RichText, Rounding, Sense, Vec2};
use egui_extras::{Column, TableBuilder};

#[derive(Clone, Copy, Debug, PartialEq)]
struct ColDef {
    id: &'static str,
    title: &'static str,
    default_width: f32,
}

const ALL_COLUMNS: &[ColDef] = &[
    ColDef {
        id: "file",
        title: "Файл",
        default_width: 210.0,
    },
    ColDef {
        id: "path",
        title: "Путь",
        default_width: 170.0,
    },
    ColDef {
        id: "status",
        title: "Состояние",
        default_width: 145.0,
    },
    ColDef {
        id: "user",
        title: "Пользователь",
        default_width: 125.0,
    },
    ColDef {
        id: "hub",
        title: "Хаб",
        default_width: 145.0,
    },
    ColDef {
        id: "remaining",
        title: "Осталось",
        default_width: 82.0,
    },
    ColDef {
        id: "speed",
        title: "Скорость",
        default_width: 98.0,
    },
    ColDef {
        id: "transferred",
        title: "Передано",
        default_width: 92.0,
    },
    ColDef {
        id: "size",
        title: "Размер",
        default_width: 92.0,
    },
    ColDef {
        id: "cipher",
        title: "Шифр / Флаги",
        default_width: 112.0,
    },
    ColDef {
        id: "ip",
        title: "IP",
        default_width: 115.0,
    },
    ColDef {
        id: "country",
        title: "Страна",
        default_width: 105.0,
    },
    ColDef {
        id: "tth",
        title: "TTH",
        default_width: 165.0,
    },
];

pub fn show(app: &mut DcApp, ui: &mut egui::Ui) {
    // 1. Full-width 7px vertical splitter handle to stretch/shrink dock smoothly
    let handle_w = ui.available_width();
    let (handle_rect, handle_resp) =
        ui.allocate_exact_size(Vec2::new(handle_w, 7.0), Sense::click_and_drag());
    if handle_resp.hovered() || handle_resp.dragged() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }
    let grip_col = if handle_resp.dragged() || handle_resp.hovered() {
        Color32::from_rgb(96, 165, 250)
    } else {
        ui.visuals().widgets.noninteractive.bg_stroke.color
    };
    let grip_rect = egui::Rect::from_center_size(handle_rect.center(), Vec2::new(44.0, 3.0));
    ui.painter_at(handle_rect)
        .rect_filled(grip_rect, Rounding::same(2.0), grip_col);

    if handle_resp.dragged() {
        let max_h = (ui.ctx().screen_rect().height() * 0.62).max(160.0);
        app.transfers_dock_height =
            (app.transfers_dock_height - handle_resp.drag_delta().y).clamp(110.0, max_h);
    }
    if handle_resp.drag_stopped() {
        let mut cfg = app.snapshot.config.clone();
        cfg.transfers_dock_height = app.transfers_dock_height;
        let _ = app.engine.save_config(cfg);
        app.refresh_snapshot();
    }

    // Determine enabled columns (guarantee "file" if somehow empty)
    let enabled_ids: Vec<String> = if app.snapshot.config.transfer_columns.is_empty() {
        vec!["file".to_string()]
    } else {
        app.snapshot.config.transfer_columns.clone()
    };
    let active_cols: Vec<ColDef> = ALL_COLUMNS
        .iter()
        .copied()
        .filter(|c| enabled_ids.iter().any(|id| id == c.id))
        .collect();
    let active_cols = if active_cols.is_empty() {
        vec![ALL_COLUMNS[0]]
    } else {
        active_cols
    };
    let mut col_mask: u32 = 0;
    for (bit, def) in ALL_COLUMNS.iter().enumerate() {
        if active_cols.iter().any(|c| c.id == def.id) {
            col_mask |= 1 << bit;
        }
    }

    let mut toggle_col: Option<&'static str> = None;
    let mut reset_widths = false;

    // 2. Header toolbar
    let transfers_len = app.snapshot.transfers.len();
    let queue_len = app.snapshot.queue.len();
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        ui.strong(format!("{}  Передачи", ic::ARROWS_DOWN_UP));
        ui.label(
            RichText::new(format!(
                "Активных: {transfers_len}  ·  В очереди: {queue_len}"
            ))
            .small()
            .weak(),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            if ui
                .small_button(ic::X)
                .on_hover_text("Скрыть панель передач (Вид -> Панель передач внизу)")
                .clicked()
            {
                app.show_bottom_transfers = false;
                let mut cfg = app.snapshot.config.clone();
                cfg.show_bottom_transfers = false;
                let _ = app.engine.save_config(cfg);
                app.refresh_snapshot();
            }
            ui.menu_button(format!("{}  Столбцы", ic::COLUMNS), |ui| {
                ui.set_min_width(190.0);
                render_column_menu(ui, &active_cols, &mut toggle_col, &mut reset_widths);
            });
        });
    });

    ui.add_space(3.0);

    // 3. Opaque Table Area spanning remaining height
    let avail_h = ui.available_height().max(48.0);
    let table_id = format!(
        "transfers_dock_{col_mask:x}_{}",
        app.transfers_col_reset_gen
    );
    let transfers = app.snapshot.transfers.clone();
    let queue = app.snapshot.queue.clone();
    let hubs = app.snapshot.hubs.clone();

    let mut builder = TableBuilder::new(ui)
        .id_salt(table_id)
        .striped(true)
        .resizable(true)
        .vscroll(true)
        .min_scrolled_height(avail_h);

    let last_idx = active_cols.len() - 1;
    for (idx, col) in active_cols.iter().enumerate() {
        if idx == last_idx {
            builder = builder.column(Column::remainder().at_least(75.0).clip(true));
        } else {
            builder = builder.column(
                Column::initial(col.default_width)
                    .at_least(56.0)
                    .resizable(true)
                    .clip(true),
            );
        }
    }

    builder
        .header(26.0, |mut h| {
            for col in &active_cols {
                h.col(|ui| {
                    let resp = ui.add(
                        egui::Label::new(RichText::new(col.title).strong().small())
                            .sense(Sense::click()),
                    );
                    resp.context_menu(|ui| {
                        ui.set_min_width(190.0);
                        render_column_menu(ui, &active_cols, &mut toggle_col, &mut reset_widths);
                    });
                });
            }
        })
        .body(|body| {
            let total = transfers.len() + queue.len();
            if total == 0 {
                let placeholder_h = (avail_h - 30.0).max(28.0);
                body.rows(placeholder_h, 1, |mut row| {
                    for (ci, _) in active_cols.iter().enumerate() {
                        row.col(|ui| {
                            if ci == 0 {
                                ui.add_space(6.0);
                                ui.label(RichText::new("Нет активных передач").small().weak());
                            }
                        });
                    }
                });
                return;
            }

            body.rows(25.0, total, |mut row| {
                let idx = row.index();
                if idx < transfers.len() {
                    let t = &transfers[idx];
                    let peer_meta = hubs.iter().find_map(|h| {
                        h.users
                            .iter()
                            .find(|u| u.nick == t.peer_nick)
                            .map(|u| (h.name.as_str(), u.ip.as_str(), u.country.as_str()))
                    });
                    let hub_name = peer_meta.map(|m| m.0).unwrap_or("—");
                    let peer_ip = peer_meta.map(|m| m.1).unwrap_or("—");
                    let peer_cc = peer_meta.map(|m| m.2).unwrap_or("");
                    let frac = if t.size == 0 {
                        1.0
                    } else {
                        (t.done_bytes as f32 / t.size as f32).clamp(0.0, 1.0)
                    };
                    let eta_text = if t.speed_bps > 0 && t.size > t.done_bytes {
                        format_eta((t.size - t.done_bytes) / t.speed_bps)
                    } else {
                        "—".to_string()
                    };
                    let dir_glyph = if t.direction == "upload" {
                        RichText::new(ic::ARROW_UP).color(Color32::from_rgb(74, 222, 128))
                    } else {
                        RichText::new(ic::ARROW_DOWN).color(Color32::from_rgb(96, 165, 250))
                    };
                    for col in &active_cols {
                        row.col(|ui| match col.id {
                            "file" => {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 5.0;
                                    ui.label(dir_glyph.clone());
                                    ui.add(
                                        egui::Label::new(RichText::new(&t.file_name).small())
                                            .truncate(),
                                    );
                                });
                            }
                            "path" => {
                                ui.label(RichText::new("—").small().weak());
                            }
                            "status" => {
                                ui.add(egui::ProgressBar::new(frac).show_percentage());
                            }
                            "user" => {
                                ui.add(
                                    egui::Label::new(RichText::new(&t.peer_nick).small())
                                        .truncate(),
                                );
                            }
                            "hub" => {
                                ui.add(
                                    egui::Label::new(RichText::new(hub_name).small().weak())
                                        .truncate(),
                                );
                            }
                            "remaining" => {
                                ui.label(RichText::new(&eta_text).small().weak());
                            }
                            "speed" => {
                                ui.label(
                                    RichText::new(format!("{}/с", format_bytes(t.speed_bps)))
                                        .small(),
                                );
                            }
                            "transferred" => {
                                ui.label(RichText::new(format_bytes(t.done_bytes)).small());
                            }
                            "size" => {
                                ui.label(RichText::new(format_bytes(t.size)).small());
                            }
                            "cipher" => {
                                ui.label(RichText::new(&t.flags).monospace().small());
                            }
                            "ip" => {
                                ui.label(RichText::new(peer_ip).monospace().small());
                            }
                            "country" => {
                                if !peer_cc.is_empty() {
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 4.0;
                                        paint_country_flag(ui, peer_cc);
                                        ui.label(RichText::new(peer_cc).small());
                                    });
                                } else {
                                    ui.label(RichText::new("—").small().weak());
                                }
                            }
                            "tth" => {
                                ui.label(RichText::new(&t.tth).monospace().small().weak());
                            }
                            _ => {}
                        });
                    }
                } else {
                    let q = &queue[idx - transfers.len()];
                    let name = std::path::Path::new(&q.target_path)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| q.target_path.clone());
                    for col in &active_cols {
                        row.col(|ui| match col.id {
                            "file" => {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 5.0;
                                    ui.label(
                                        RichText::new(ic::CLOCK)
                                            .color(Color32::from_rgb(251, 191, 36)),
                                    );
                                    ui.add(
                                        egui::Label::new(RichText::new(&name).small()).truncate(),
                                    );
                                });
                            }
                            "path" => {
                                ui.add(
                                    egui::Label::new(RichText::new(&q.target_path).small().weak())
                                        .truncate(),
                                );
                            }
                            "status" => {
                                ui.label(RichText::new("В очереди").small().weak());
                            }
                            "speed" => {
                                ui.label(RichText::new("0 Б/с").small().weak());
                            }
                            "transferred" => {
                                ui.label(RichText::new("0 Б").small().weak());
                            }
                            "size" => {
                                ui.label(RichText::new(format_bytes(q.size)).small());
                            }
                            "tth" => {
                                ui.label(RichText::new(&q.tth).monospace().small().weak());
                            }
                            _ => {
                                ui.label(RichText::new("—").small().weak());
                            }
                        });
                    }
                }
            });
        });

    if let Some(col_id) = toggle_col {
        let mut cfg = app.snapshot.config.clone();
        if let Some(pos) = cfg.transfer_columns.iter().position(|c| c == col_id) {
            if cfg.transfer_columns.len() > 1 {
                cfg.transfer_columns.remove(pos);
            }
        } else {
            cfg.transfer_columns.push(col_id.to_string());
        }
        if cfg.transfer_columns.is_empty() {
            cfg.transfer_columns.push("file".to_string());
        }
        let _ = app.engine.save_config(cfg);
        app.refresh_snapshot();
    }
    if reset_widths {
        app.transfers_col_reset_gen = app.transfers_col_reset_gen.wrapping_add(1);
    }
}

fn render_column_menu(
    ui: &mut egui::Ui,
    active_cols: &[ColDef],
    toggle_col: &mut Option<&'static str>,
    reset_widths: &mut bool,
) {
    for def in ALL_COLUMNS {
        let mut checked = active_cols.iter().any(|c| c.id == def.id);
        let can_uncheck = !checked || active_cols.len() > 1;
        if ui
            .add_enabled(can_uncheck, egui::Checkbox::new(&mut checked, def.title))
            .changed()
        {
            *toggle_col = Some(def.id);
        }
    }
    ui.separator();
    if ui.button("Сбросить ширину столбцов").clicked() {
        *reset_widths = true;
        ui.close_menu();
    }
}

fn format_eta(secs: u64) -> String {
    let h = secs / 3600;
    let m = (secs % 3600) / 60;
    let s = secs % 60;
    if h > 0 {
        format!("{h}:{m:02}:{s:02}")
    } else {
        format!("{m}:{s:02}")
    }
}

//! Docked resizable bottom Transfers panel (Screenshot 4) — classic 11-column DC++ layout.

use crate::app::DcApp;
use crate::icons::ic;
use crate::theme::format_bytes;
use egui::{Color32, RichText};
use egui_extras::{Column, TableBuilder};

pub fn show(app: &mut DcApp, ui: &mut egui::Ui) {
    let transfers = &app.snapshot.transfers;
    let queue = &app.snapshot.queue;

    ui.horizontal(|ui| {
        ui.strong(format!("{} Передачи", ic::ARROWS_DOWN_UP));
        ui.label(
            RichText::new(format!(
                "(активных: {}, в очереди: {})",
                transfers.len(),
                queue.len()
            ))
            .small()
            .weak(),
        );
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui
                .small_button(ic::X)
                .on_hover_text("Скрыть панель передач (Вид -> Панель передач внизу)")
                .clicked()
            {
                app.show_bottom_transfers = false;
            }
        });
    });

    TableBuilder::new(ui)
        .id_salt("bottom_transfers_dock")
        .striped(true)
        .resizable(true)
        .column(Column::initial(180.0).at_least(110.0))
        .column(Column::initial(150.0).at_least(80.0))
        .column(Column::initial(150.0))
        .column(Column::initial(110.0))
        .column(Column::initial(95.0))
        .column(Column::initial(85.0))
        .column(Column::initial(85.0))
        .column(Column::initial(90.0))
        .column(Column::remainder().at_least(80.0))
        .header(18.0, |mut h| {
            for title in [
                "Файл",
                "Путь",
                "Состояние",
                "Пользователь",
                "Скорость",
                "Передано",
                "Размер",
                "Шифр / Флаги",
                "TTH",
            ] {
                h.col(|ui| {
                    ui.strong(RichText::new(title).small());
                });
            }
        })
        .body(|body| {
            let total = transfers.len() + queue.len();
            body.rows(18.0, total, |mut row| {
                let idx = row.index();
                if idx < transfers.len() {
                    let t = &transfers[idx];
                    let frac = if t.size == 0 {
                        1.0
                    } else {
                        (t.done_bytes as f32 / t.size as f32).clamp(0.0, 1.0)
                    };
                    let dir_glyph = if t.direction == "upload" {
                        RichText::new(ic::ARROW_UP).color(Color32::from_rgb(74, 222, 128))
                    } else {
                        RichText::new(ic::ARROW_DOWN).color(Color32::from_rgb(96, 165, 250))
                    };
                    row.col(|ui| {
                        ui.horizontal(|ui| {
                            ui.label(dir_glyph);
                            ui.add(
                                egui::Label::new(RichText::new(&t.file_name).small()).truncate(),
                            );
                        });
                    });
                    row.col(|ui| {
                        ui.label(RichText::new("—").small().weak());
                    });
                    row.col(|ui| {
                        ui.add(egui::ProgressBar::new(frac).show_percentage());
                    });
                    row.col(|ui| {
                        ui.label(RichText::new(&t.peer_nick).small());
                    });
                    row.col(|ui| {
                        ui.label(RichText::new(format!("{}/с", format_bytes(t.speed_bps))).small());
                    });
                    row.col(|ui| {
                        ui.label(RichText::new(format_bytes(t.done_bytes)).small());
                    });
                    row.col(|ui| {
                        ui.label(RichText::new(format_bytes(t.size)).small());
                    });
                    row.col(|ui| {
                        ui.label(RichText::new(&t.flags).monospace().small());
                    });
                    row.col(|ui| {
                        ui.label(RichText::new(&t.tth).monospace().small().weak());
                    });
                } else {
                    let q = &queue[idx - transfers.len()];
                    let name = std::path::Path::new(&q.target_path)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| q.target_path.clone());
                    row.col(|ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(ic::CLOCK).color(Color32::from_rgb(251, 191, 36)),
                            );
                            ui.add(egui::Label::new(RichText::new(name).small()).truncate());
                        });
                    });
                    row.col(|ui| {
                        ui.add(
                            egui::Label::new(RichText::new(&q.target_path).small().weak())
                                .truncate(),
                        );
                    });
                    row.col(|ui| {
                        ui.label(RichText::new("В очереди").small().weak());
                    });
                    row.col(|ui| {
                        ui.label(RichText::new("—").small().weak());
                    });
                    row.col(|ui| {
                        ui.label(RichText::new("0 Б/с").small().weak());
                    });
                    row.col(|ui| {
                        ui.label(RichText::new("0 Б").small().weak());
                    });
                    row.col(|ui| {
                        ui.label(RichText::new(format_bytes(q.size)).small());
                    });
                    row.col(|ui| {
                        ui.label(RichText::new("—").small().weak());
                    });
                    row.col(|ui| {
                        ui.label(RichText::new(&q.tth).monospace().small().weak());
                    });
                }
            });
        });
}

use crate::app::DcApp;
use crate::theme::format_bytes;
use egui_extras::{Column, TableBuilder};

pub fn show(app: &mut DcApp, ui: &mut egui::Ui) {
    ui.heading("Активные передачи");
    if app.snapshot.transfers.is_empty() {
        ui.label("Нет активных передач.");
    } else {
        let active = app.snapshot.transfers.clone();
        TableBuilder::new(ui)
            .id_salt("active_transfers")
            .striped(true)
            .resizable(true)
            .column(Column::remainder().at_least(160.0).clip(true))
            .column(
                Column::initial(120.0)
                    .at_least(70.0)
                    .resizable(true)
                    .clip(true),
            )
            .column(
                Column::initial(82.0)
                    .at_least(56.0)
                    .resizable(true)
                    .clip(true),
            )
            .column(
                Column::initial(135.0)
                    .at_least(85.0)
                    .resizable(true)
                    .clip(true),
            )
            .column(
                Column::initial(100.0)
                    .at_least(70.0)
                    .resizable(true)
                    .clip(true),
            )
            .column(
                Column::initial(115.0)
                    .at_least(75.0)
                    .resizable(true)
                    .clip(true),
            )
            .header(26.0, |mut h| {
                h.col(|ui| {
                    ui.strong("Файл");
                });
                h.col(|ui| {
                    ui.strong("Пир");
                });
                h.col(|ui| {
                    ui.strong("Напр.");
                });
                h.col(|ui| {
                    ui.strong("Прогресс");
                });
                h.col(|ui| {
                    ui.strong("Скорость");
                });
                h.col(|ui| {
                    ui.strong("Флаги");
                });
            })
            .body(|body| {
                body.rows(25.0, active.len(), |mut row| {
                    let t = &active[row.index()];
                    let frac = if t.size == 0 {
                        1.0
                    } else {
                        (t.done_bytes as f32 / t.size as f32).clamp(0.0, 1.0)
                    };
                    row.col(|ui| {
                        ui.label(&t.file_name);
                    });
                    row.col(|ui| {
                        ui.label(&t.peer_nick);
                    });
                    row.col(|ui| {
                        ui.label(&t.direction);
                    });
                    row.col(|ui| {
                        ui.add(egui::ProgressBar::new(frac).show_percentage());
                    });
                    row.col(|ui| {
                        ui.label(format!("{}/s", format_bytes(t.speed_bps)));
                    });
                    row.col(|ui| {
                        ui.monospace(&t.flags);
                    });
                });
            });
    }

    ui.separator();
    ui.heading("Очередь загрузок");
    if app.snapshot.queue.is_empty() {
        ui.label("Очередь пуста. Добавьте файл через Поиск, Файллисты или magnet-ссылку.");
    } else {
        let queue = app.snapshot.queue.clone();
        TableBuilder::new(ui)
            .id_salt("download_queue")
            .striped(true)
            .resizable(true)
            .column(Column::remainder().at_least(220.0).clip(true))
            .column(
                Column::initial(100.0)
                    .at_least(65.0)
                    .resizable(true)
                    .clip(true),
            )
            .column(
                Column::initial(260.0)
                    .at_least(120.0)
                    .resizable(true)
                    .clip(true),
            )
            .column(
                Column::initial(90.0)
                    .at_least(70.0)
                    .resizable(true)
                    .clip(true),
            )
            .header(26.0, |mut h| {
                h.col(|ui| {
                    ui.strong("Файл");
                });
                h.col(|ui| {
                    ui.strong("Размер");
                });
                h.col(|ui| {
                    ui.strong("TTH");
                });
                h.col(|ui| {
                    ui.strong("Удалить");
                });
            })
            .body(|body| {
                body.rows(25.0, queue.len(), |mut row| {
                    let item = &queue[row.index()];
                    let name = std::path::Path::new(&item.target_path)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| item.target_path.clone());
                    row.col(|ui| {
                        ui.label(name);
                    });
                    row.col(|ui| {
                        ui.label(format_bytes(item.size));
                    });
                    row.col(|ui| {
                        ui.monospace(&item.tth);
                    });
                    row.col(|ui| {
                        if ui.small_button("Удалить").clicked() {
                            let _ = app.engine.remove_queue_item(&item.tth);
                        }
                    });
                });
            });
    }

    ui.separator();
    ui.heading("Завершённые передачи");
    let finished = app.engine.finished_transfers(50);
    if finished.is_empty() {
        ui.label("Пока нет завершённых передач.");
    } else {
        TableBuilder::new(ui)
            .id_salt("finished_transfers")
            .striped(true)
            .resizable(true)
            .column(
                Column::initial(82.0)
                    .at_least(56.0)
                    .resizable(true)
                    .clip(true),
            )
            .column(Column::remainder().at_least(200.0).clip(true))
            .column(
                Column::initial(100.0)
                    .at_least(65.0)
                    .resizable(true)
                    .clip(true),
            )
            .column(
                Column::initial(130.0)
                    .at_least(75.0)
                    .resizable(true)
                    .clip(true),
            )
            .header(26.0, |mut h| {
                h.col(|ui| {
                    ui.strong("Тип");
                });
                h.col(|ui| {
                    ui.strong("Файл");
                });
                h.col(|ui| {
                    ui.strong("Размер");
                });
                h.col(|ui| {
                    ui.strong("Пир");
                });
            })
            .body(|body| {
                body.rows(25.0, finished.len(), |mut row| {
                    let f = &finished[row.index()];
                    let name = std::path::Path::new(&f.path)
                        .file_name()
                        .map(|n| n.to_string_lossy().into_owned())
                        .unwrap_or_else(|| f.path.clone());
                    row.col(|ui| {
                        ui.label(&f.direction);
                    });
                    row.col(|ui| {
                        ui.label(name);
                    });
                    row.col(|ui| {
                        ui.label(format_bytes(f.size));
                    });
                    row.col(|ui| {
                        ui.label(f.peer_nick.as_deref().unwrap_or("-"));
                    });
                });
            });
    }
}

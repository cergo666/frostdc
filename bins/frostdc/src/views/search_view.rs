use crate::app::{ActiveTab, DcApp};
use crate::icons::ic;
use crate::theme::format_bytes;
use dc_core::SearchQuery;
use egui_extras::{Column, TableBuilder};

pub fn show(app: &mut DcApp, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        let edit = ui.add(
            egui::TextEdit::singleline(&mut app.search_input)
                .hint_text("Поисковый запрос или TTH (39 символов)...")
                .desired_width(300.0),
        );
        let run_search = ui
            .button(format!("{} Найти", ic::MAGNIFYING_GLASS))
            .clicked()
            || (edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)));
        if run_search && !app.search_input.trim().is_empty() {
            let q = app.search_input.trim().to_string();
            let is_tth = q.len() == 39 && q.chars().all(|c| c.is_ascii_alphanumeric());
            let query = SearchQuery {
                text: if is_tth { String::new() } else { q.clone() },
                tth: if is_tth {
                    Some(q.to_ascii_uppercase())
                } else {
                    None
                },
                only_free_slots: app.search_only_free,
                ..Default::default()
            };
            let eng = app.engine.clone();
            app.rt.spawn(async move {
                eng.search(query).await;
            });
            app.status_banner = "Поиск отправлен на хабы и DHT".into();
        }
        ui.checkbox(&mut app.search_only_free, "Только со свободными слотами");
        if ui.button("Очистить").clicked() {
            app.engine.clear_search_results();
        }
        ui.add(
            egui::TextEdit::singleline(&mut app.search_filter)
                .hint_text("Фильтр результатов...")
                .desired_width(160.0),
        );
    });
    ui.separator();

    let filter = app.search_filter.to_ascii_lowercase();
    let results: Vec<_> = app
        .snapshot
        .search_results
        .iter()
        .filter(|r| {
            (!app.search_only_free || r.free_slots > 0)
                && (filter.is_empty() || r.file_name.to_ascii_lowercase().contains(&filter))
        })
        .cloned()
        .collect();

    TableBuilder::new(ui)
        .striped(true)
        .resizable(true)
        .column(Column::remainder().at_least(220.0))
        .column(Column::initial(95.0))
        .column(Column::initial(120.0))
        .column(Column::initial(64.0))
        .column(Column::initial(60.0))
        .column(Column::initial(100.0))
        .header(22.0, |mut h| {
            h.col(|ui| {
                ui.strong("Файл");
            });
            h.col(|ui| {
                ui.strong("Размер");
            });
            h.col(|ui| {
                ui.strong("Пользователь");
            });
            h.col(|ui| {
                ui.strong("Слоты");
            });
            h.col(|ui| {
                ui.strong("Источник");
            });
            h.col(|ui| {
                ui.strong("Действие");
            });
        })
        .body(|body| {
            body.rows(22.0, results.len(), |mut row| {
                let r = &results[row.index()];
                row.col(|ui| {
                    ui.label(&r.file_name);
                });
                row.col(|ui| {
                    ui.label(format_bytes(r.size));
                });
                row.col(|ui| {
                    ui.label(&r.nick);
                });
                row.col(|ui| {
                    ui.label(format!("{}/{}", r.free_slots, r.total_slots));
                });
                row.col(|ui| {
                    ui.label(&r.source_kind);
                });
                row.col(|ui| {
                    if let Some(ref tth) = r.tth {
                        if ui.small_button("Скачать").clicked() {
                            let _ = app.engine.add_queue_item(tth, &r.file_name, r.size);
                            app.status_banner = format!("В очереди: {}", r.file_name);
                            app.active_tab = ActiveTab::Queue;
                        }
                    }
                });
            });
        });
}

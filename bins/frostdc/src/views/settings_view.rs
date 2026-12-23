use crate::app::DcApp;
use std::path::Path;

pub fn show(app: &mut DcApp, ui: &mut egui::Ui) {
    egui::ScrollArea::vertical().show(ui, |ui| {
        ui.heading("Профиль и сеть");
        egui::Grid::new("settings_grid")
            .num_columns(2)
            .spacing([12.0, 6.0])
            .show(ui, |ui| {
                ui.label("Ник:");
                ui.text_edit_singleline(&mut app.config_draft.nick);
                ui.end_row();

                ui.label("Описание:");
                ui.text_edit_singleline(&mut app.config_draft.description);
                ui.end_row();

                ui.label("Кодировка NMDC по умолчанию:");
                ui.text_edit_singleline(&mut app.config_draft.default_nmdc_encoding);
                ui.end_row();

                ui.label("Слоты отдачи:");
                ui.add(egui::DragValue::new(&mut app.config_draft.slots).range(1..=100));
                ui.end_row();

                ui.label("Порт DHT (UDP):");
                ui.add(egui::DragValue::new(&mut app.config_draft.dht_port));
                ui.end_row();

                ui.label("Предпочитать Zstandard (ZST1):");
                ui.checkbox(&mut app.config_draft.prefer_zstd, "");
                ui.end_row();

                ui.label("Overlap Chunks (ускорение хвостов):");
                ui.checkbox(&mut app.config_draft.overlap_chunks, "");
                ui.end_row();

                ui.label("Включить DHT:");
                ui.checkbox(&mut app.config_draft.enable_dht, "");
                ui.end_row();
            });

        if ui.button("💾 Сохранить настройки").clicked() {
            match app.engine.save_config(app.config_draft.clone()) {
                Ok(()) => app.status_banner = "Настройки сохранены в config.toml".into(),
                Err(e) => app.status_banner = format!("Ошибка сохранения: {e}"),
            }
        }

        ui.separator();
        ui.heading("Шара (SQLite HashStore)");
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut app.share_vname_input)
                    .hint_text("Вирт. имя")
                    .desired_width(120.0),
            );
            ui.add(
                egui::TextEdit::singleline(&mut app.share_dir_input)
                    .hint_text("Путь к папке...")
                    .desired_width(300.0),
            );
            if ui.button("📂 Выбрать...").clicked() {
                if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                    app.share_dir_input = folder.to_string_lossy().into_owned();
                    if app.share_vname_input.is_empty() {
                        app.share_vname_input = folder
                            .file_name()
                            .map(|n| n.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "Share".into());
                    }
                }
            }
            if ui.button("Добавить").clicked() && !app.share_dir_input.trim().is_empty() {
                let vname = if app.share_vname_input.trim().is_empty() {
                    "Share"
                } else {
                    app.share_vname_input.trim()
                };
                if app
                    .engine
                    .add_share_dir(vname, app.share_dir_input.trim())
                    .is_ok()
                {
                    app.engine.refresh_share_async();
                    app.status_banner = "Папка добавлена, запущено хэширование".into();
                    app.share_dir_input.clear();
                    app.share_vname_input.clear();
                }
            }
            if ui.button("🔄 Пересканировать").clicked() {
                app.engine.refresh_share_async();
                app.status_banner = "Пересканирование шары запущено".into();
            }
        });

        ui.separator();
        ui.heading("GeoIP (.mmdb IPv4/IPv6)");
        if ui
            .button("🌍 Обновить GeoLite2-Country.mmdb сейчас")
            .clicked()
        {
            let eng = app.engine.clone();
            app.rt.spawn(async move {
                let _ = eng.update_geoip().await;
            });
            app.status_banner = "Загрузка GeoLite2-Country.mmdb...".into();
        }

        ui.separator();
        ui.heading("Импорт из старого EiskaltDC++ / DC++ (XML)");
        ui.horizontal(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut app.legacy_dir_input)
                    .hint_text("Путь к папке с DCPlusPlus.xml")
                    .desired_width(360.0),
            );
            if ui.button("Импортировать").clicked() && !app.legacy_dir_input.trim().is_empty()
            {
                let path = Path::new(app.legacy_dir_input.trim());
                match app.engine.migrate_legacy(path) {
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

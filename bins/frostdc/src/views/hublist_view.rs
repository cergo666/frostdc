use crate::app::{ActiveTab, DcApp};
use crate::theme::format_bytes;
use dc_storage::FavoriteHub;
use egui_extras::{Column, TableBuilder};

pub fn show(app: &mut DcApp, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        if ui.button("🔄 Обновить списки хабов").clicked() && !app.hublist_loading
        {
            app.hublist_loading = true;
            app.status_banner = "Загрузка публичных хаблистов...".into();
            let eng = app.engine.clone();
            app.rt.spawn(async move {
                let _ = eng.refresh_hublists().await;
            });
        }
        ui.add(
            egui::TextEdit::singleline(&mut app.hublist_filter)
                .hint_text("Поиск по названию, адресу, стране...")
                .desired_width(260.0),
        );
        ui.label(format!("Всего хабов: {}", app.snapshot.public_hubs.len()));
    });
    if !app.snapshot.public_hubs.is_empty() {
        app.hublist_loading = false;
    }
    ui.separator();

    let filter = app.hublist_filter.to_ascii_lowercase();
    let hubs: Vec<_> = app
        .snapshot
        .public_hubs
        .iter()
        .filter(|h| {
            filter.is_empty()
                || h.name.to_ascii_lowercase().contains(&filter)
                || h.address.to_ascii_lowercase().contains(&filter)
                || h.country.to_ascii_lowercase().contains(&filter)
        })
        .cloned()
        .collect();

    TableBuilder::new(ui)
        .striped(true)
        .resizable(true)
        .column(Column::initial(220.0).at_least(120.0))
        .column(Column::initial(64.0))
        .column(Column::initial(95.0))
        .column(Column::initial(55.0))
        .column(Column::remainder().at_least(180.0))
        .column(Column::initial(130.0))
        .header(22.0, |mut h| {
            h.col(|ui| {
                ui.strong("Название");
            });
            h.col(|ui| {
                ui.strong("Юзеры");
            });
            h.col(|ui| {
                ui.strong("Мин. шара");
            });
            h.col(|ui| {
                ui.strong("Страна");
            });
            h.col(|ui| {
                ui.strong("Адрес");
            });
            h.col(|ui| {
                ui.strong("Действия");
            });
        })
        .body(|body| {
            body.rows(22.0, hubs.len(), |mut row| {
                let h = &hubs[row.index()];
                row.col(|ui| {
                    ui.label(&h.name);
                });
                row.col(|ui| {
                    ui.label(h.users.to_string());
                });
                row.col(|ui| {
                    ui.label(format_bytes(h.min_share));
                });
                row.col(|ui| {
                    ui.label(&h.country);
                });
                row.col(|ui| {
                    ui.label(&h.address);
                });
                row.col(|ui| {
                    ui.horizontal(|ui| {
                        if ui.small_button("Войти").clicked() {
                            let url = h.address.clone();
                            let eng = app.engine.clone();
                            app.selected_hub_url = Some(url.clone());
                            app.rt.spawn(async move {
                                let _ = eng.connect_hub(&url, Vec::new()).await;
                            });
                            app.active_tab = ActiveTab::Hubs;
                        }
                        if ui.small_button("★").on_hover_text("В избранное").clicked() {
                            let _ = app.engine.add_favorite_hub(FavoriteHub {
                                name: h.name.clone(),
                                address: h.address.clone(),
                                description: h.description.clone(),
                                ..Default::default()
                            });
                            app.status_banner = format!("Добавлено в избранное: {}", h.name);
                        }
                    });
                });
            });
        });
}

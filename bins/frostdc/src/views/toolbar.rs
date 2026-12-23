use crate::app::{ActiveTab, DcApp};
use crate::theme;

pub fn show(app: &mut DcApp, ui: &mut egui::Ui, ctx: &egui::Context) {
    ui.horizontal(|ui| {
        ui.selectable_value(&mut app.active_tab, ActiveTab::Hubs, "💬 Хабы");
        ui.selectable_value(&mut app.active_tab, ActiveTab::Hublist, "🌐 Публичные хабы");
        ui.selectable_value(&mut app.active_tab, ActiveTab::Search, "🔍 Поиск");
        ui.selectable_value(&mut app.active_tab, ActiveTab::Filelists, "📂 Файллисты");
        ui.selectable_value(
            &mut app.active_tab,
            ActiveTab::Transfers,
            "⇅ Загрузки и очередь",
        );
        ui.selectable_value(&mut app.active_tab, ActiveTab::Settings, "⚙ Настройки");

        ui.separator();

        let resp = ui.add(
            egui::TextEdit::singleline(&mut app.connect_input)
                .hint_text("dchub:// | adcs:// | magnet:?...")
                .desired_width(280.0),
        );
        let enter_pressed = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
        if ui.button("Подключить").clicked() || enter_pressed {
            let uri = app.connect_input.trim().to_string();
            if !uri.is_empty() {
                let eng = app.engine.clone();
                if uri.starts_with("magnet:?") {
                    app.rt.spawn(async move {
                        let _ = eng.add_magnet(&uri).await;
                    });
                    app.status_banner = "Magnet добавлен в очередь".into();
                    app.active_tab = ActiveTab::Transfers;
                } else {
                    app.selected_hub_url = Some(uri.clone());
                    let uri_bg = uri.clone();
                    app.rt.spawn(async move {
                        let _ = eng.connect_hub(&uri_bg, Vec::new()).await;
                    });
                    app.status_banner = format!("Подключение к {uri}...");
                    app.active_tab = ActiveTab::Hubs;
                }
                app.connect_input.clear();
            }
        }

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            let theme_lbl = if app.dark_theme { "☀" } else { "🌙" };
            if ui
                .button(theme_lbl)
                .on_hover_text("Переключить тему")
                .clicked()
            {
                app.dark_theme = !app.dark_theme;
                if app.dark_theme {
                    theme::apply_dark(ctx);
                } else {
                    theme::apply_light(ctx);
                }
            }
        });
    });
}

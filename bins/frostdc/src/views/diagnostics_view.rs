//! Diagnostics tabs: System Log, Protocol Log, Hashing Progress (SQLite HashStore), and Network Stats.

use crate::app::DcApp;
use crate::icons::ic;
use crate::theme::format_bytes;
use chrono::{DateTime, Local};
use egui::{Color32, Pos2, RichText, Stroke};

pub fn show_system_log(app: &mut DcApp, ui: &mut egui::Ui) {
    ui.heading(format!("{} Системный журнал", ic::LIST_BULLETS));
    ui.separator();
    egui::ScrollArea::vertical()
        .stick_to_bottom(true)
        .show(ui, |ui| {
            for (ts, msg) in &app.snapshot.system_log {
                let dt = DateTime::from_timestamp(*ts, 0)
                    .map(|d| {
                        d.with_timezone(&Local)
                            .format("%Y-%m-%d %H:%M:%S")
                            .to_string()
                    })
                    .unwrap_or_default();
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("[{dt}]")).monospace().small().weak());
                    ui.label(msg);
                });
            }
        });
}

pub fn show_protocol_log(app: &mut DcApp, ui: &mut egui::Ui) {
    ui.heading(format!("{} Журнал протокола", ic::TERMINAL_WINDOW));
    ui.separator();
    if app.snapshot.protocol_log.is_empty() {
        ui.label("Событий протокола пока нет.");
        return;
    }
    egui::ScrollArea::vertical()
        .stick_to_bottom(true)
        .show(ui, |ui| {
            for (ts, dir, line) in &app.snapshot.protocol_log {
                let dt = DateTime::from_timestamp(*ts, 0)
                    .map(|d| d.with_timezone(&Local).format("%H:%M:%S").to_string())
                    .unwrap_or_default();
                ui.label(
                    RichText::new(format!("[{dt}] {dir} {line}"))
                        .monospace()
                        .small(),
                );
            }
        });
}

pub fn show_hashing(app: &mut DcApp, ui: &mut egui::Ui) {
    ui.heading(format!("{} Ход хеширования и HashStore.sqlite3", ic::HASH));
    ui.separator();
    let p = &app.snapshot.hash_progress;
    ui.label(format!(
        "Проиндексировано: {} файлов ({})",
        app.snapshot.share_files,
        format_bytes(app.snapshot.share_bytes)
    ));
    ui.add_space(6.0);
    if p.active {
        let frac = if p.total_bytes == 0 {
            0.0
        } else {
            (p.done_bytes as f32 / p.total_bytes as f32).clamp(0.0, 1.0)
        };
        ui.add(egui::ProgressBar::new(frac).show_percentage());
        ui.label(format!(
            "Файлы: {}/{} | Байт: {} / {}",
            p.done_files,
            p.total_files,
            format_bytes(p.done_bytes),
            format_bytes(p.total_bytes)
        ));
        ui.monospace(&p.current_file);
    } else {
        ui.label("Хеширование не активно.");
    }
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        if ui
            .button(format!("{} Пересканировать шару", ic::ARROWS_CLOCKWISE))
            .clicked()
        {
            app.engine.refresh_share_async();
            app.status_banner = "Запущено пересканирование шары".into();
        }
        if ui
            .button(format!("{} Проверить и очистить БД", ic::BROOM))
            .clicked()
        {
            if let Ok(pruned) = app.engine.storage().verify_and_prune() {
                app.status_banner = format!("Удалено устаревших записей: {pruned}");
            }
        }
        if ui
            .button(format!("{} Сжать БД (VACUUM)", ic::DATABASE))
            .clicked()
            && app.engine.storage().compact().is_ok()
        {
            app.status_banner = "База HashStore.sqlite3 оптимизирована".into();
        }
    });
}

pub fn show_net_stats(app: &mut DcApp, ui: &mut egui::Ui) {
    ui.heading(format!("{} Статистика сети", ic::CHART_LINE));
    ui.separator();
    let max_speed = app
        .speed_history
        .iter()
        .flat_map(|(d, u)| [*d, *u])
        .max()
        .unwrap_or(1024)
        .max(1024);

    let desired = egui::Vec2::new(ui.available_width(), 220.0);
    let (rect, _) = ui.allocate_exact_size(desired, egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, 4.0, ui.visuals().extreme_bg_color);
    p.rect_stroke(rect, 4.0, ui.visuals().widgets.noninteractive.bg_stroke);

    let n = app.speed_history.len().max(2);
    let step_x = rect.width() / (n - 1) as f32;
    let dl_pts: Vec<Pos2> = app
        .speed_history
        .iter()
        .enumerate()
        .map(|(i, (dl, _))| {
            let y = rect.bottom() - (*dl as f32 / max_speed as f32) * (rect.height() - 16.0) - 8.0;
            Pos2::new(rect.left() + i as f32 * step_x, y)
        })
        .collect();
    let ul_pts: Vec<Pos2> = app
        .speed_history
        .iter()
        .enumerate()
        .map(|(i, (_, ul))| {
            let y = rect.bottom() - (*ul as f32 / max_speed as f32) * (rect.height() - 16.0) - 8.0;
            Pos2::new(rect.left() + i as f32 * step_x, y)
        })
        .collect();

    p.add(egui::Shape::line(
        dl_pts,
        Stroke::new(2.0_f32, Color32::from_rgb(96, 165, 250)),
    ));
    p.add(egui::Shape::line(
        ul_pts,
        Stroke::new(2.0_f32, Color32::from_rgb(74, 222, 128)),
    ));

    ui.horizontal(|ui| {
        ui.label(RichText::new("● Загрузка").color(Color32::from_rgb(96, 165, 250)));
        ui.label(RichText::new("● Отдача").color(Color32::from_rgb(74, 222, 128)));
        ui.label(RichText::new(format!("Пик: {}/с", format_bytes(max_speed))).weak());
    });
}

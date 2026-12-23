//! Fonts (`Noto Sans` / `DejaVu Sans` / OS native + `egui-phosphor`),
//! 3 polished themes (`dark`, `light`, `classic`), and Russian size/number formatters.

use egui::{Color32, Context, FontData, FontDefinitions, FontFamily, Rounding, Stroke, Visuals};
use std::path::Path;

pub fn setup_fonts(ctx: &Context) {
    let mut fonts = FontDefinitions::default();

    let sans_candidates: &[&str] = &[
        "/usr/share/fonts/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
        "/usr/share/fonts/TTF/DejaVuSans.ttf",
        "C:\\Windows\\Fonts\\segoeui.ttf",
        "/System/Library/Fonts/SFNS.ttf",
    ];
    for path in sans_candidates {
        if Path::new(path).exists() {
            if let Ok(bytes) = std::fs::read(path) {
                fonts
                    .font_data
                    .insert("sys_sans".to_owned(), FontData::from_owned(bytes));
                fonts
                    .families
                    .entry(FontFamily::Proportional)
                    .or_default()
                    .insert(0, "sys_sans".to_owned());
                break;
            }
        }
    }

    let mono_candidates: &[&str] = &[
        "/usr/share/fonts/noto/NotoSansMono-Regular.ttf",
        "/usr/share/fonts/truetype/noto/NotoSansMono-Regular.ttf",
        "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
        "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
        "C:\\Windows\\Fonts\\consola.ttf",
        "/System/Library/Fonts/Menlo.ttc",
    ];
    for path in mono_candidates {
        if Path::new(path).exists() {
            if let Ok(bytes) = std::fs::read(path) {
                fonts
                    .font_data
                    .insert("sys_mono".to_owned(), FontData::from_owned(bytes));
                fonts
                    .families
                    .entry(FontFamily::Monospace)
                    .or_default()
                    .insert(0, "sys_mono".to_owned());
                break;
            }
        }
    }

    egui_phosphor::add_to_fonts(&mut fonts, egui_phosphor::Variant::Regular);
    ctx.set_fonts(fonts);
}

pub fn apply_theme(ctx: &Context, mode: &str, ui_scale: f32) {
    match mode {
        "light" => apply_light(ctx),
        "classic" => apply_classic(ctx),
        _ => apply_dark(ctx),
    }
    ctx.set_pixels_per_point(ui_scale.clamp(0.85, 2.0));
}

pub fn apply_dark(ctx: &Context) {
    let mut v = Visuals::dark();
    v.panel_fill = Color32::from_rgb(22, 24, 29);
    v.window_fill = Color32::from_rgb(26, 29, 36);
    v.extreme_bg_color = Color32::from_rgb(15, 17, 21);
    v.faint_bg_color = Color32::from_rgb(30, 34, 42);
    v.code_bg_color = Color32::from_rgb(28, 32, 40);
    v.window_rounding = Rounding::same(6.0);
    v.window_stroke = Stroke::new(1.0_f32, Color32::from_rgb(48, 54, 66));

    v.widgets.noninteractive.bg_fill = Color32::from_rgb(30, 34, 42);
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(44, 50, 62));
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(218, 224, 234));

    v.widgets.inactive.bg_fill = Color32::from_rgb(38, 43, 54);
    v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(56, 63, 78));
    v.widgets.inactive.rounding = Rounding::same(4.0);

    v.widgets.hovered.bg_fill = Color32::from_rgb(50, 58, 74);
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, Color32::from_rgb(80, 130, 210));
    v.widgets.hovered.rounding = Rounding::same(4.0);

    v.widgets.active.bg_fill = Color32::from_rgb(37, 99, 235);
    v.widgets.active.fg_stroke = Stroke::new(1.0_f32, Color32::WHITE);
    v.widgets.active.rounding = Rounding::same(4.0);

    v.selection.bg_fill = Color32::from_rgba_unmultiplied(37, 99, 235, 130);
    v.selection.stroke = Stroke::new(1.0_f32, Color32::from_rgb(96, 165, 250));
    v.striped = true;
    ctx.set_visuals(v);
}

pub fn apply_light(ctx: &Context) {
    let mut v = Visuals::light();
    v.panel_fill = Color32::from_rgb(245, 247, 250);
    v.window_fill = Color32::from_rgb(252, 253, 255);
    v.extreme_bg_color = Color32::WHITE;
    v.faint_bg_color = Color32::from_rgb(236, 240, 246);
    v.window_rounding = Rounding::same(6.0);
    v.selection.bg_fill = Color32::from_rgba_unmultiplied(37, 99, 235, 65);
    v.selection.stroke = Stroke::new(1.0_f32, Color32::from_rgb(37, 99, 235));
    v.striped = true;
    ctx.set_visuals(v);
}

pub fn apply_classic(ctx: &Context) {
    let mut v = Visuals::light();
    v.panel_fill = Color32::from_rgb(240, 240, 240);
    v.window_fill = Color32::from_rgb(240, 240, 240);
    v.extreme_bg_color = Color32::WHITE;
    v.faint_bg_color = Color32::from_rgb(245, 247, 250);
    v.window_rounding = Rounding::same(2.0);
    v.widgets.inactive.rounding = Rounding::same(2.0);
    v.widgets.hovered.rounding = Rounding::same(2.0);
    v.widgets.active.rounding = Rounding::same(2.0);
    v.selection.bg_fill = Color32::from_rgb(204, 232, 255);
    v.selection.stroke = Stroke::new(1.0_f32, Color32::from_rgb(0, 120, 215));
    v.striped = true;
    ctx.set_visuals(v);
}

pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["Б", "КБ", "МБ", "ГБ", "ТБ", "ПБ"];
    let mut val = bytes as f64;
    let mut idx = 0;
    while val >= 1024.0 && idx < UNITS.len() - 1 {
        val /= 1024.0;
        idx += 1;
    }
    if idx == 0 {
        format!("{bytes} Б")
    } else {
        format!("{val:.2} {}", UNITS[idx])
    }
}

pub fn format_count(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, c) in s.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            out.push(' ');
        }
        out.push(c);
    }
    out.chars().rev().collect()
}

//! Crisp Dark & Light themes inspired by DC++ Experimental.

use egui::{Color32, Context, Stroke, Visuals};

pub fn apply_dark(ctx: &Context) {
    let mut visuals = Visuals::dark();
    visuals.window_fill = Color32::from_rgb(28, 30, 34);
    visuals.panel_fill = Color32::from_rgb(24, 26, 30);
    visuals.extreme_bg_color = Color32::from_rgb(18, 19, 22);
    visuals.faint_bg_color = Color32::from_rgb(35, 38, 44);
    visuals.widgets.noninteractive.bg_fill = Color32::from_rgb(34, 37, 42);
    visuals.widgets.inactive.bg_fill = Color32::from_rgb(44, 48, 56);
    visuals.widgets.hovered.bg_fill = Color32::from_rgb(56, 62, 74);
    visuals.widgets.active.bg_fill = Color32::from_rgb(0, 120, 212);
    visuals.selection.bg_fill = Color32::from_rgba_unmultiplied(0, 120, 212, 160);
    visuals.selection.stroke = Stroke::new(1.0_f32, Color32::from_rgb(90, 180, 255));
    ctx.set_visuals(visuals);
}

pub fn apply_light(ctx: &Context) {
    ctx.set_visuals(Visuals::light());
}

pub fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 6] = ["B", "KiB", "MiB", "GiB", "TiB", "PiB"];
    let mut val = bytes as f64;
    let mut idx = 0;
    while val >= 1024.0 && idx < UNITS.len() - 1 {
        val /= 1024.0;
        idx += 1;
    }
    if idx == 0 {
        format!("{bytes} B")
    } else {
        format!("{val:.2} {}", UNITS[idx])
    }
}

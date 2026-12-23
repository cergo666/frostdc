//! Vector icons (`egui-phosphor`), crisp `egui::Painter` country flags,
//! circular hub avatars, pill badges, and user role icons — zero missing-glyph tofu.

use dc_core::OnlineUser;
use egui::{Align2, Color32, FontId, Rect, Rounding, Sense, Stroke, Ui, Vec2};

pub use egui_phosphor::regular as ic;

/// Draws a crisp `20×13` vector flag for 30+ countries, or a clean 2-letter badge fallback.
pub fn paint_country_flag(ui: &mut Ui, iso: &str) -> egui::Response {
    let size = Vec2::new(20.0, 13.0);
    let (rect, resp) = ui.allocate_exact_size(size, Sense::hover());
    paint_country_flag_rect(&ui.painter_at(rect), rect, iso);
    resp
}

/// Draws a crisp vector flag into an arbitrary `rect` using caller-supplied clipped painter.
pub fn paint_country_flag_rect(p: &egui::Painter, rect: Rect, iso: &str) {
    let code = iso.trim().to_ascii_uppercase();
    let r = Rounding::same(1.5);

    let h_stripes = |c1: Color32, c2: Color32, c3: Color32| {
        let h = rect.height() / 3.0;
        p.rect_filled(
            Rect::from_min_size(rect.min, Vec2::new(rect.width(), h)),
            0.0,
            c1,
        );
        p.rect_filled(
            Rect::from_min_size(rect.min + Vec2::new(0.0, h), Vec2::new(rect.width(), h)),
            0.0,
            c2,
        );
        p.rect_filled(
            Rect::from_min_size(
                rect.min + Vec2::new(0.0, h * 2.0),
                Vec2::new(rect.width(), h),
            ),
            0.0,
            c3,
        );
    };
    let h_two = |c1: Color32, c2: Color32| {
        let h = rect.height() / 2.0;
        p.rect_filled(
            Rect::from_min_size(rect.min, Vec2::new(rect.width(), h)),
            0.0,
            c1,
        );
        p.rect_filled(
            Rect::from_min_size(rect.min + Vec2::new(0.0, h), Vec2::new(rect.width(), h)),
            0.0,
            c2,
        );
    };
    let v_stripes = |c1: Color32, c2: Color32, c3: Color32| {
        let w = rect.width() / 3.0;
        p.rect_filled(
            Rect::from_min_size(rect.min, Vec2::new(w, rect.height())),
            0.0,
            c1,
        );
        p.rect_filled(
            Rect::from_min_size(rect.min + Vec2::new(w, 0.0), Vec2::new(w, rect.height())),
            0.0,
            c2,
        );
        p.rect_filled(
            Rect::from_min_size(
                rect.min + Vec2::new(w * 2.0, 0.0),
                Vec2::new(w, rect.height()),
            ),
            0.0,
            c3,
        );
    };
    let nordic_cross = |bg: Color32, cross: Color32| {
        p.rect_filled(rect, 0.0, bg);
        p.rect_filled(
            Rect::from_min_size(
                rect.min + Vec2::new(5.0, 0.0),
                Vec2::new(2.5, rect.height()),
            ),
            0.0,
            cross,
        );
        p.rect_filled(
            Rect::from_min_size(rect.min + Vec2::new(0.0, 4.7), Vec2::new(rect.width(), 2.5)),
            0.0,
            cross,
        );
    };

    let white = Color32::from_rgb(248, 250, 252);
    let red = Color32::from_rgb(213, 43, 30);
    let blue = Color32::from_rgb(0, 57, 166);
    let dark_blue = Color32::from_rgb(16, 42, 118);
    let sky = Color32::from_rgb(0, 122, 204);
    let yellow = Color32::from_rgb(255, 205, 0);
    let green = Color32::from_rgb(0, 136, 72);
    let black = Color32::from_rgb(22, 24, 28);

    match code.as_str() {
        "RU" => h_stripes(white, blue, red),
        "UA" => h_two(
            Color32::from_rgb(0, 87, 183),
            Color32::from_rgb(255, 215, 0),
        ),
        "PL" => h_two(white, Color32::from_rgb(220, 20, 60)),
        "BY" => {
            p.rect_filled(
                Rect::from_min_size(rect.min, Vec2::new(rect.width(), rect.height() * 0.66)),
                0.0,
                red,
            );
            p.rect_filled(
                Rect::from_min_size(
                    rect.min + Vec2::new(0.0, rect.height() * 0.66),
                    Vec2::new(rect.width(), rect.height() * 0.34),
                ),
                0.0,
                green,
            );
            p.rect_filled(
                Rect::from_min_size(rect.min, Vec2::new(3.0, rect.height())),
                0.0,
                white,
            );
        }
        "KZ" => {
            p.rect_filled(rect, 0.0, Color32::from_rgb(0, 175, 202));
            p.circle_filled(rect.center(), 2.8, yellow);
        }
        "DE" => h_stripes(black, red, yellow),
        "NL" => h_stripes(
            Color32::from_rgb(174, 28, 40),
            white,
            Color32::from_rgb(33, 70, 139),
        ),
        "HU" => h_stripes(
            Color32::from_rgb(206, 41, 57),
            white,
            Color32::from_rgb(71, 112, 80),
        ),
        "BG" => h_stripes(white, green, red),
        "EE" => h_stripes(Color32::from_rgb(0, 114, 206), black, white),
        "LT" => h_stripes(yellow, green, red),
        "LV" => h_stripes(
            Color32::from_rgb(158, 48, 57),
            white,
            Color32::from_rgb(158, 48, 57),
        ),
        "AT" => h_stripes(red, white, red),
        "RS" => h_stripes(red, blue, white),
        "LU" => h_stripes(red, white, sky),
        "FR" => v_stripes(dark_blue, white, red),
        "IT" => v_stripes(green, white, red),
        "BE" => v_stripes(black, yellow, red),
        "RO" => v_stripes(dark_blue, yellow, red),
        "MD" => v_stripes(dark_blue, yellow, red),
        "IE" => v_stripes(green, white, Color32::from_rgb(255, 130, 0)),
        "SE" => nordic_cross(Color32::from_rgb(0, 106, 167), yellow),
        "FI" => nordic_cross(white, dark_blue),
        "DK" => nordic_cross(red, white),
        "NO" => {
            nordic_cross(red, white);
            p.rect_filled(
                Rect::from_min_size(
                    rect.min + Vec2::new(5.6, 0.0),
                    Vec2::new(1.3, rect.height()),
                ),
                0.0,
                dark_blue,
            );
            p.rect_filled(
                Rect::from_min_size(rect.min + Vec2::new(0.0, 5.3), Vec2::new(rect.width(), 1.3)),
                0.0,
                dark_blue,
            );
        }
        "CH" => {
            p.rect_filled(rect, r, red);
            p.rect_filled(
                Rect::from_center_size(rect.center(), Vec2::new(7.0, 2.2)),
                0.0,
                white,
            );
            p.rect_filled(
                Rect::from_center_size(rect.center(), Vec2::new(2.2, 7.0)),
                0.0,
                white,
            );
        }
        "CZ" => {
            h_two(white, red);
            p.add(egui::Shape::convex_polygon(
                vec![rect.left_top(), rect.left_bottom(), rect.center()],
                blue,
                Stroke::NONE,
            ));
        }
        "ES" => {
            h_stripes(red, yellow, red);
        }
        "JP" => {
            p.rect_filled(rect, r, white);
            p.circle_filled(rect.center(), 3.2, Color32::from_rgb(188, 0, 45));
        }
        "CN" => {
            p.rect_filled(rect, r, Color32::from_rgb(222, 41, 16));
            p.circle_filled(rect.min + Vec2::new(4.8, 4.2), 1.8, yellow);
        }
        "US" => {
            p.rect_filled(rect, 0.0, white);
            for i in 0..4 {
                p.rect_filled(
                    Rect::from_min_size(
                        rect.min + Vec2::new(0.0, i as f32 * 3.0),
                        Vec2::new(rect.width(), 1.5),
                    ),
                    0.0,
                    red,
                );
            }
            p.rect_filled(
                Rect::from_min_size(rect.min, Vec2::new(8.0, 6.5)),
                0.0,
                dark_blue,
            );
        }
        "GB" => {
            p.rect_filled(rect, 0.0, dark_blue);
            p.rect_filled(
                Rect::from_center_size(rect.center(), Vec2::new(rect.width(), 3.4)),
                0.0,
                white,
            );
            p.rect_filled(
                Rect::from_center_size(rect.center(), Vec2::new(3.4, rect.height())),
                0.0,
                white,
            );
            p.rect_filled(
                Rect::from_center_size(rect.center(), Vec2::new(rect.width(), 1.8)),
                0.0,
                red,
            );
            p.rect_filled(
                Rect::from_center_size(rect.center(), Vec2::new(1.8, rect.height())),
                0.0,
                red,
            );
        }
        "CA" => {
            v_stripes(red, white, red);
            p.circle_filled(rect.center(), 2.2, red);
        }
        "TR" => {
            p.rect_filled(rect, r, red);
            p.circle_filled(rect.center() + Vec2::new(-1.0, 0.0), 3.0, white);
            p.circle_filled(rect.center() + Vec2::new(0.2, 0.0), 2.3, red);
        }
        "EU" => {
            p.rect_filled(rect, r, dark_blue);
            p.circle_stroke(rect.center(), 3.2, Stroke::new(1.0_f32, yellow));
        }
        _ => {
            p.rect_filled(rect, r, Color32::from_rgb(72, 82, 98));
            let label = if code.is_empty() { "??" } else { &code };
            p.text(
                rect.center(),
                Align2::CENTER_CENTER,
                &label[..label.len().min(2)],
                FontId::proportional(7.5),
                white,
            );
        }
    }

    p.rect_stroke(rect, r, Stroke::new(0.6_f32, Color32::from_black_alpha(90)));
}

/// Draws a vibrant circular hub avatar with centered initial letter (FearDC hublist style).
pub fn paint_hub_avatar(ui: &mut Ui, name: &str, diameter: f32) {
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(diameter), Sense::hover());
    paint_hub_avatar_rect(&ui.painter_at(rect), rect, name);
}

/// Draws a vibrant circular hub avatar into `rect` using caller-supplied clipped painter.
pub fn paint_hub_avatar_rect(p: &egui::Painter, rect: Rect, name: &str) {
    let diameter = rect.width().min(rect.height());
    let palette = [
        Color32::from_rgb(59, 130, 246),
        Color32::from_rgb(16, 185, 129),
        Color32::from_rgb(139, 92, 246),
        Color32::from_rgb(245, 158, 11),
        Color32::from_rgb(236, 72, 153),
        Color32::from_rgb(20, 184, 166),
        Color32::from_rgb(239, 68, 68),
        Color32::from_rgb(99, 102, 241),
    ];
    let hash = name.bytes().fold(0usize, |acc, b| {
        acc.wrapping_mul(31).wrapping_add(b as usize)
    });
    let bg = palette[hash % palette.len()];
    let initial = name
        .chars()
        .find(|c| c.is_alphanumeric())
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "H".to_string());

    p.circle_filled(rect.center(), diameter * 0.5, bg);
    p.text(
        rect.center(),
        Align2::CENTER_CENTER,
        initial,
        FontId::proportional(diameter * 0.44),
        Color32::WHITE,
    );
}

/// Draws a colored circular icon badge used in the modern Settings sidebar.
pub fn paint_circle_icon_badge(
    p: &egui::Painter,
    center: egui::Pos2,
    radius: f32,
    bg: Color32,
    glyph: &str,
) {
    p.circle_filled(center, radius, bg);
    p.text(
        center,
        Align2::CENTER_CENTER,
        glyph,
        FontId::proportional(radius * 1.15),
        Color32::WHITE,
    );
}

/// Draws a modern pill toggle switch (`42×22`).
pub fn paint_toggle_switch(ui: &mut Ui, on: &mut bool) -> egui::Response {
    let desired_size = Vec2::new(42.0, 22.0);
    let (rect, mut resp) = ui.allocate_exact_size(desired_size, Sense::click());
    if resp.clicked() {
        *on = !*on;
        resp.mark_changed();
    }
    if resp.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    let anim = ui.ctx().animate_bool(resp.id, *on);
    let bg = if *on {
        Color32::from_rgb(37, 99, 235)
    } else {
        Color32::from_rgb(68, 75, 88)
    };
    let p = ui.painter_at(rect);
    let r = rect.height() * 0.5;
    p.rect_filled(rect, Rounding::same(r), bg);
    let knob_x = egui::lerp((rect.left() + r)..=(rect.right() - r), anim);
    p.circle_filled(
        egui::Pos2::new(knob_x, rect.center().y),
        r - 3.0,
        Color32::WHITE,
    );
    resp
}

/// Draws a compact rounded pill badge (`TLS`, `Verlihub`, `OP`, etc.).
pub fn paint_pill_badge(ui: &mut Ui, text: &str, fill: Color32, text_col: Color32) {
    egui::Frame::none()
        .fill(fill)
        .rounding(Rounding::same(3.0))
        .inner_margin(egui::Margin::symmetric(4.5, 1.0))
        .show(ui, |ui| {
            ui.label(egui::RichText::new(text).size(9.5).strong().color(text_col));
        });
}

/// Colored Phosphor vector icon representing user role & connection status.
pub fn paint_user_role_icon(ui: &mut Ui, user: &OnlineUser) {
    let (glyph, color, tip) = if user.is_op {
        (ic::KEY, Color32::from_rgb(250, 204, 21), "Оператор")
    } else if user.is_bot {
        (ic::ROBOT, Color32::from_rgb(167, 139, 250), "Бот")
    } else if user.is_tls && user.is_active {
        (
            ic::SHIELD_CHECK,
            Color32::from_rgb(52, 211, 153),
            "Активный (TLS)",
        )
    } else if user.is_active {
        (ic::USER, Color32::from_rgb(96, 165, 250), "Активный")
    } else {
        (
            ic::USER_MINUS,
            Color32::from_rgb(156, 163, 175),
            "Пассивный",
        )
    };
    ui.label(egui::RichText::new(glyph).color(color).size(13.0))
        .on_hover_text(tip);
}

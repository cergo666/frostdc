//! FearDC-inspired public hublist browser:
//! Pure `ui.painter_at` virtualized selectable/clickable cards with circular avatars, vector flags,
//! TLS & software badges, strictly clipped two-line info, favorite star toggle, and ZERO bleed-through.

use crate::app::DcApp;
use crate::icons::{ic, paint_country_flag_rect, paint_hub_avatar_rect};
use crate::theme::{format_bytes, format_count};
use chrono::Local;
use dc_storage::FavoriteHub;
use egui::{Align2, Color32, FontId, Pos2, Rect, RichText, Rounding, Sense, Stroke, Vec2};

pub fn show(app: &mut DcApp, ui: &mut egui::Ui) {
    // Top filter & source bar
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 10.0;
        ui.heading(format!(
            "Список хабов · {}",
            format_count(app.snapshot.public_hubs.len() as u64)
        ));
        ui.separator();

        let src_label = if app.hublist_source_filter.is_empty() {
            "Все источники (объединённый)".to_string()
        } else {
            app.hublist_source_filter
                .trim_start_matches("https://")
                .trim_start_matches("http://")
                .chars()
                .take(36)
                .collect()
        };
        egui::ComboBox::from_id_salt("hublist_source_combo")
            .selected_text(src_label)
            .width(250.0)
            .show_ui(ui, |ui| {
                if ui
                    .selectable_label(app.hublist_source_filter.is_empty(), "Все источники")
                    .clicked()
                {
                    app.hublist_source_filter.clear();
                }
                for url in &app.snapshot.config.hublist_servers {
                    let short: String = url
                        .trim_start_matches("https://")
                        .trim_start_matches("http://")
                        .chars()
                        .take(44)
                        .collect();
                    if ui
                        .selectable_label(&app.hublist_source_filter == url, short)
                        .clicked()
                    {
                        app.hublist_source_filter = url.clone();
                    }
                }
            });

        if !app.hublist_updated_at.is_empty() {
            ui.label(RichText::new(&app.hublist_updated_at).small().weak());
        }

        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let refresh_label = if app.hublist_loading {
                format!("{}  Загрузка...", ic::SPINNER)
            } else {
                format!("{}  Обновить", ic::ARROWS_CLOCKWISE)
            };
            if ui
                .add(egui::Button::new(refresh_label).min_size(Vec2::new(0.0, 30.0)))
                .clicked()
                && !app.hublist_loading
            {
                app.hublist_loading = true;
                app.hublist_updated_at = Local::now().format("%Y-%m-%d %H:%M:%S").to_string();
                app.status_banner = "Загрузка публичных хаблистов...".into();
                let eng = app.engine.clone();
                let src = app.hublist_source_filter.clone();
                app.rt.spawn(async move {
                    if src.is_empty() {
                        let _ = eng.refresh_hublists().await;
                    } else {
                        let _ = eng.refresh_single_hublist(&src).await;
                    }
                });
            }
            ui.checkbox(&mut app.hublist_tls_only, "Только TLS");
            ui.add_sized(
                [230.0, 30.0],
                egui::TextEdit::singleline(&mut app.hublist_filter)
                    .hint_text(format!("{}  Фильтр хабов...", ic::MAGNIFYING_GLASS))
                    .margin(egui::Margin::symmetric(10.0, 5.0)),
            );
        });
    });

    if !app.snapshot.public_hubs.is_empty() && app.hublist_loading {
        app.hublist_loading = false;
    }
    ui.add_space(4.0);
    ui.separator();
    ui.add_space(4.0);

    let filter = app.hublist_filter.to_ascii_lowercase();
    let hubs: Vec<_> = app
        .snapshot
        .public_hubs
        .iter()
        .filter(|h| {
            (!app.hublist_tls_only || h.is_tls())
                && (filter.is_empty()
                    || h.name.to_ascii_lowercase().contains(&filter)
                    || h.address.to_ascii_lowercase().contains(&filter)
                    || h.description.to_ascii_lowercase().contains(&filter)
                    || h.country_code.to_ascii_lowercase().contains(&filter)
                    || h.country_name.to_ascii_lowercase().contains(&filter))
        })
        .cloned()
        .collect();

    if hubs.is_empty() {
        ui.centered_and_justified(|ui| {
            ui.label(
                "Нажмите «Обновить», чтобы загрузить актуальные списки хабов (Team Elite JSON, dchublist.biz, dchublist.org и др.).",
            );
        });
        return;
    }

    let mut to_connect: Option<(String, Vec<String>, Option<String>)> = None;
    let mut to_fav_add: Option<FavoriteHub> = None;
    let mut to_fav_remove: Option<String> = None;

    // Keyboard Enter connects to currently selected hub
    if ui.input(|i| i.key_pressed(egui::Key::Enter)) {
        if let Some(ref sel_addr) = app.selected_hublist_addr {
            if let Some(h) = hubs.iter().find(|h| h.preferred_address() == sel_addr) {
                let fo = if h.failover_address.is_empty() {
                    Vec::new()
                } else {
                    vec![h.failover_address.clone()]
                };
                let enc = if h.encoding.is_empty() {
                    None
                } else {
                    Some(h.encoding.clone())
                };
                to_connect = Some((h.preferred_address().to_string(), fo, enc));
            }
        }
    }

    let row_pitch = 62.0;
    let card_h = 56.0;
    let total_rows = hubs.len();
    let visuals = ui.visuals().clone();
    let is_dark = visuals.dark_mode;

    egui::ScrollArea::vertical()
        .id_salt("hublist_cards_scroll")
        .auto_shrink([false, false])
        .show_rows(ui, row_pitch, total_rows, |ui, range| {
            for idx in range {
                let h = &hubs[idx];
                let pref_addr = h.preferred_address().to_string();
                let is_fav = app
                    .snapshot
                    .favorites
                    .iter()
                    .any(|f| f.address == pref_addr || f.address == h.address);
                let is_selected = app.selected_hublist_addr.as_deref() == Some(pref_addr.as_str());

                let avail_w = ui.available_width().max(320.0);
                let (card_rect, row_resp) =
                    ui.allocate_exact_size(Vec2::new(avail_w, card_h), Sense::click());

                // Reserve star hit-rect on the far right before painting
                let star_rect = Rect::from_center_size(
                    Pos2::new(card_rect.right() - 24.0, card_rect.center().y),
                    Vec2::splat(28.0),
                );
                let star_resp = ui.interact(
                    star_rect,
                    ui.id().with(("hublist_star", idx)),
                    Sense::click(),
                );

                let hovered = row_resp.hovered() || star_resp.hovered();
                if hovered {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }

                // Strictly clipped painter — NEVER leaks over transfers_dock!
                let p = ui.painter_at(card_rect);

                let bg = if is_selected {
                    if is_dark {
                        Color32::from_rgba_unmultiplied(37, 99, 235, 70)
                    } else {
                        Color32::from_rgba_unmultiplied(37, 99, 235, 38)
                    }
                } else if hovered {
                    if is_dark {
                        Color32::from_rgb(42, 47, 58)
                    } else {
                        Color32::from_rgb(232, 238, 248)
                    }
                } else if idx % 2 == 0 {
                    visuals.faint_bg_color
                } else {
                    visuals.panel_fill
                };
                let stroke = if is_selected {
                    Stroke::new(1.5_f32, Color32::from_rgb(96, 165, 250))
                } else {
                    Stroke::new(0.8_f32, visuals.widgets.noninteractive.bg_stroke.color)
                };
                p.rect_filled(card_rect, Rounding::same(8.0), bg);
                p.rect_stroke(card_rect, Rounding::same(8.0), stroke);

                // 1. Left circular avatar (36×36)
                let avatar_rect = Rect::from_center_size(
                    Pos2::new(card_rect.left() + 30.0, card_rect.center().y),
                    Vec2::splat(36.0),
                );
                paint_hub_avatar_rect(&p, avatar_rect, &h.name);

                // 2. Right stats + favorite star
                let stats_text = if h.shared_bytes > 0 {
                    format!(
                        "{} польз.  ·  {}",
                        format_count(h.users),
                        format_bytes(h.shared_bytes)
                    )
                } else {
                    format!("{} польз.", format_count(h.users))
                };
                let right_reserve = 220.0;
                p.text(
                    Pos2::new(star_rect.left() - 10.0, card_rect.center().y),
                    Align2::RIGHT_CENTER,
                    stats_text,
                    FontId::proportional(13.0),
                    visuals.weak_text_color(),
                );
                let star_col = if is_fav {
                    Color32::from_rgb(250, 204, 21)
                } else if star_resp.hovered() {
                    visuals.text_color()
                } else {
                    visuals.weak_text_color()
                };
                p.text(
                    star_rect.center(),
                    Align2::CENTER_CENTER,
                    ic::STAR,
                    FontId::proportional(17.0),
                    star_col,
                );

                // 3. Strictly clipped middle two-line info
                let mid_rect = Rect::from_min_max(
                    Pos2::new(avatar_rect.right() + 14.0, card_rect.top() + 5.0),
                    Pos2::new(
                        (card_rect.right() - right_reserve).max(avatar_rect.right() + 60.0),
                        card_rect.bottom() - 5.0,
                    ),
                );
                let mp = ui.painter_at(mid_rect);

                let mut x = mid_rect.left();
                let top_y = mid_rect.top() + 11.0;

                if !h.country_code.is_empty() {
                    let flag_rect =
                        Rect::from_center_size(Pos2::new(x + 10.0, top_y), Vec2::new(20.0, 13.0));
                    paint_country_flag_rect(&mp, flag_rect, &h.country_code);
                    x = flag_rect.right() + 8.0;
                }
                if h.is_tls() {
                    x = paint_inline_badge(
                        &mp,
                        x,
                        top_y,
                        "TLS",
                        Color32::from_rgb(20, 83, 45),
                        Color32::from_rgb(134, 239, 172),
                    ) + 6.0;
                }
                if !h.software.is_empty() {
                    x = paint_inline_badge(
                        &mp,
                        x,
                        top_y,
                        &h.software,
                        Color32::from_rgb(45, 55, 72),
                        Color32::from_rgb(203, 213, 225),
                    ) + 8.0;
                }
                mp.text(
                    Pos2::new(x, top_y),
                    Align2::LEFT_CENTER,
                    &h.name,
                    FontId::proportional(14.5),
                    visuals.strong_text_color(),
                );

                let subtitle = if h.description.is_empty() {
                    pref_addr.clone()
                } else {
                    format!("{pref_addr}  ·  {}", h.description)
                };
                mp.text(
                    Pos2::new(mid_rect.left(), mid_rect.bottom() - 10.0),
                    Align2::LEFT_CENTER,
                    subtitle,
                    FontId::proportional(12.5),
                    visuals.weak_text_color(),
                );

                // Interactions
                if star_resp.clicked() {
                    if is_fav {
                        to_fav_remove = Some(
                            if app
                                .snapshot
                                .favorites
                                .iter()
                                .any(|f| f.address == pref_addr)
                            {
                                pref_addr.clone()
                            } else {
                                h.address.clone()
                            },
                        );
                    } else {
                        to_fav_add = Some(FavoriteHub {
                            name: h.name.clone(),
                            address: pref_addr.clone(),
                            failover_addresses: if h.failover_address.is_empty() {
                                Vec::new()
                            } else {
                                vec![h.failover_address.clone()]
                            },
                            description: h.description.clone(),
                            encoding: h.encoding.clone(),
                            ..Default::default()
                        });
                    }
                } else if row_resp.double_clicked() {
                    app.selected_hublist_addr = Some(pref_addr.clone());
                    let fo = if h.failover_address.is_empty() {
                        Vec::new()
                    } else {
                        vec![h.failover_address.clone()]
                    };
                    let enc = if h.encoding.is_empty() {
                        None
                    } else {
                        Some(h.encoding.clone())
                    };
                    to_connect = Some((pref_addr.clone(), fo, enc));
                } else if row_resp.clicked() {
                    app.selected_hublist_addr = Some(pref_addr.clone());
                }

                row_resp.context_menu(|ui| {
                    ui.set_min_width(210.0);
                    if ui
                        .button(format!("{}  Подключиться к хабу", ic::PLUGS_CONNECTED))
                        .clicked()
                    {
                        let fo = if h.failover_address.is_empty() {
                            Vec::new()
                        } else {
                            vec![h.failover_address.clone()]
                        };
                        let enc = if h.encoding.is_empty() {
                            None
                        } else {
                            Some(h.encoding.clone())
                        };
                        to_connect = Some((pref_addr.clone(), fo, enc));
                        ui.close_menu();
                    }
                    if is_fav {
                        if ui
                            .button(format!("{}  Удалить из избранного", ic::TRASH))
                            .clicked()
                        {
                            to_fav_remove = Some(pref_addr.clone());
                            ui.close_menu();
                        }
                    } else if ui
                        .button(format!("{}  Добавить в избранное", ic::STAR))
                        .clicked()
                    {
                        to_fav_add = Some(FavoriteHub {
                            name: h.name.clone(),
                            address: pref_addr.clone(),
                            failover_addresses: if h.failover_address.is_empty() {
                                Vec::new()
                            } else {
                                vec![h.failover_address.clone()]
                            },
                            description: h.description.clone(),
                            encoding: h.encoding.clone(),
                            ..Default::default()
                        });
                        ui.close_menu();
                    }
                    if ui
                        .button(format!("{}  Копировать адрес", ic::COPY))
                        .clicked()
                    {
                        ui.output_mut(|o| o.copied_text = pref_addr.clone());
                        ui.close_menu();
                    }
                });

                ui.add_space(6.0);
            }
        });

    if let Some((addr, fo, enc)) = to_connect {
        app.connect_hub(addr, fo, enc);
    }
    if let Some(fav) = to_fav_add {
        let name = fav.name.clone();
        let _ = app.engine.add_favorite_hub(fav);
        app.refresh_snapshot();
        app.status_banner = format!("Добавлено в избранное: {name}");
    }
    if let Some(addr) = to_fav_remove {
        let _ = app.engine.remove_favorite_hub(&addr);
        app.refresh_snapshot();
        app.status_banner = format!("Удалено из избранного: {addr}");
    }
}

fn paint_inline_badge(
    p: &egui::Painter,
    x: f32,
    center_y: f32,
    text: &str,
    fill: Color32,
    fg: Color32,
) -> f32 {
    let font = FontId::proportional(10.5);
    let galley = p.layout_no_wrap(text.to_string(), font, fg);
    let pad_x = 5.5;
    let w = galley.size().x + pad_x * 2.0;
    let h = 17.0;
    let rect = Rect::from_min_size(Pos2::new(x, center_y - h * 0.5), Vec2::new(w, h));
    p.rect_filled(rect, Rounding::same(4.0), fill);
    p.galley(
        Pos2::new(rect.left() + pad_x, center_y - galley.size().y * 0.5),
        galley,
        fg,
    );
    rect.right()
}

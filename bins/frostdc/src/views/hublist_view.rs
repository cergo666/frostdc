//! FearDC-inspired public hublist browser (Screenshot 3):
//! virtualized `54px` hub cards with circular avatars, vector country flags, `TLS` badges,
//! software tags, single-line clipped descriptions, and right-aligned stats.

use crate::app::DcApp;
use crate::icons::{ic, paint_country_flag, paint_hub_avatar, paint_pill_badge};
use crate::theme::{format_bytes, format_count};
use chrono::Local;
use dc_storage::FavoriteHub;
use egui::{Color32, RichText, Rounding, Stroke, Vec2};

pub fn show(app: &mut DcApp, ui: &mut egui::Ui) {
    // Top filter & source bar
    ui.horizontal(|ui| {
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
            .width(240.0)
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
            let refresh_label = if app.hublist_loading {
                format!("{} Загрузка...", ic::SPINNER)
            } else {
                format!("{} Обновить", ic::ARROWS_CLOCKWISE)
            };
            if ui.button(refresh_label).clicked() && !app.hublist_loading {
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
            ui.checkbox(&mut app.hublist_tls_only, "TLS");
            ui.add(
                egui::TextEdit::singleline(&mut app.hublist_filter)
                    .hint_text(format!("{} Фильтр хабов...", ic::MAGNIFYING_GLASS))
                    .desired_width(220.0),
            );
        });
    });

    if !app.snapshot.public_hubs.is_empty() && app.hublist_loading {
        app.hublist_loading = false;
    }
    ui.separator();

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

    let row_height = 54.0;
    let total_rows = hubs.len();
    let mut to_connect: Option<(String, Vec<String>, Option<String>)> = None;
    let mut to_fav: Option<FavoriteHub> = None;

    egui::ScrollArea::vertical()
        .auto_shrink([false, false])
        .show_rows(ui, row_height, total_rows, |ui, range| {
            for idx in range {
                let h = &hubs[idx];
                let is_fav = app
                    .snapshot
                    .favorites
                    .iter()
                    .any(|f| f.address == h.preferred_address() || f.address == h.address);
                let row_bg = if idx % 2 == 0 {
                    ui.visuals().faint_bg_color.linear_multiply(0.55)
                } else {
                    Color32::TRANSPARENT
                };

                let frame_resp = egui::Frame::none()
                    .fill(row_bg)
                    .stroke(Stroke::new(
                        0.5_f32,
                        ui.visuals().widgets.noninteractive.bg_stroke.color,
                    ))
                    .rounding(Rounding::same(4.0))
                    .inner_margin(egui::Margin::symmetric(10.0, 6.0))
                    .show(ui, |ui| {
                        ui.set_min_height(row_height - 14.0);
                        ui.horizontal(|ui| {
                            // 1. Circular avatar with hub initial
                            paint_hub_avatar(ui, &h.name, 34.0);
                            ui.add_space(6.0);

                            // 2. Center two-line info (strictly clipped before right stats column)
                            let right_col_w = 260.0;
                            let middle_w = (ui.available_width() - right_col_w).max(140.0);
                            ui.allocate_ui_with_layout(
                                Vec2::new(middle_w, 38.0),
                                egui::Layout::top_down(egui::Align::LEFT),
                                |ui| {
                                    ui.set_clip_rect(ui.max_rect());
                                    ui.horizontal(|ui| {
                                        ui.spacing_mut().item_spacing.x = 5.0;
                                        if !h.country_code.is_empty() {
                                            paint_country_flag(ui, &h.country_code)
                                                .on_hover_text(&h.country_name);
                                        }
                                        if h.is_tls() {
                                            paint_pill_badge(
                                                ui,
                                                "TLS",
                                                Color32::from_rgb(20, 83, 45),
                                                Color32::from_rgb(134, 239, 172),
                                            );
                                        }
                                        if !h.software.is_empty() {
                                            paint_pill_badge(
                                                ui,
                                                &h.software,
                                                Color32::from_rgb(45, 55, 72),
                                                Color32::from_rgb(203, 213, 225),
                                            );
                                        }
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(&h.name).size(13.5).strong(),
                                            )
                                            .truncate(),
                                        );
                                    });
                                    let subtitle = if h.description.is_empty() {
                                        h.preferred_address().to_string()
                                    } else {
                                        format!("{}  ·  {}", h.preferred_address(), h.description)
                                    };
                                    ui.add(
                                        egui::Label::new(RichText::new(subtitle).size(11.5).weak())
                                            .truncate(),
                                    );
                                },
                            );

                            // 3. Right-aligned users · share + star + connect
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| {
                                    if ui.small_button(format!("{} Войти", ic::SIGN_IN)).clicked()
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
                                        to_connect =
                                            Some((h.preferred_address().to_string(), fo, enc));
                                    }
                                    let star_col = if is_fav {
                                        Color32::from_rgb(250, 204, 21)
                                    } else {
                                        ui.visuals().weak_text_color()
                                    };
                                    if ui
                                        .add(
                                            egui::Button::new(
                                                RichText::new(ic::STAR).color(star_col).size(14.0),
                                            )
                                            .frame(false),
                                        )
                                        .on_hover_text("Добавить в избранное")
                                        .clicked()
                                    {
                                        to_fav = Some(FavoriteHub {
                                            name: h.name.clone(),
                                            address: h.preferred_address().to_string(),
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
                                    ui.add_space(6.0);
                                    let stats = if h.shared_bytes > 0 {
                                        format!(
                                            "{} польз.  ·  {}",
                                            format_count(h.users),
                                            format_bytes(h.shared_bytes)
                                        )
                                    } else {
                                        format!("{} польз.", format_count(h.users))
                                    };
                                    ui.label(RichText::new(stats).small().weak());
                                },
                            );
                        });
                    });

                if frame_resp
                    .response
                    .interact(egui::Sense::click())
                    .double_clicked()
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
                    to_connect = Some((h.preferred_address().to_string(), fo, enc));
                }
            }
        });

    if let Some((addr, fo, enc)) = to_connect {
        app.connect_hub(addr, fo, enc);
    }
    if let Some(fav) = to_fav {
        let name = fav.name.clone();
        let _ = app.engine.add_favorite_hub(fav);
        app.refresh_snapshot();
        app.status_banner = format!("Добавлено в избранное: {name}");
    }
}

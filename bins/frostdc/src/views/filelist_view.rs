use crate::app::{ActiveTab, DcApp};
use crate::icons::ic;
use crate::theme::format_bytes;
use dc_core::AdlSearchRule;
use dc_storage::DirectoryNode;
use egui_extras::{Column, TableBuilder};

pub fn show(app: &mut DcApp, ui: &mut egui::Ui) {
    ui.horizontal(|ui| {
        if ui
            .button(format!("{} Моя шара (предпросмотр)", ic::ARROWS_CLOCKWISE))
            .clicked()
        {
            match app.engine.preview_own_filelist() {
                Ok(name) => {
                    app.selected_filelist = Some(name);
                    app.selected_filelist_path.clear();
                    app.status_banner = "Загружен предпросмотр своей шары".into();
                }
                Err(e) => app.status_banner = format!("Ошибка: {e}"),
            }
        }
        if ui
            .button(format!(
                "{} Открыть (.xml / .bz2 / .zst)...",
                ic::FOLDER_OPEN
            ))
            .clicked()
        {
            if let Some(path) = rfd::FileDialog::new()
                .add_filter("DC Filelists", &["xml", "bz2", "zst", "zstd"])
                .pick_file()
            {
                match app.engine.open_local_filelist(&path) {
                    Ok(name) => {
                        app.selected_filelist = Some(name);
                        app.selected_filelist_path.clear();
                        app.status_banner = format!("Открыт файллист: {}", path.display());
                    }
                    Err(e) => app.status_banner = format!("Ошибка открытия: {e}"),
                }
            }
        }
        ui.separator();
        ui.label("ADL-фильтр:");
        ui.add(
            egui::TextEdit::singleline(&mut app.filelist_filter)
                .hint_text("regex или подстрока...")
                .desired_width(200.0),
        );
    });
    ui.separator();

    let lists = app.engine.loaded_filelists();
    if lists.is_empty() {
        ui.centered_and_justified(|ui| {
            ui.label("Нет загруженных файллистов. Нажмите «Моя шара» или откройте файл .xml / .xml.bz2 / .xml.zst.");
        });
        return;
    }

    if app.selected_filelist.is_none() {
        app.selected_filelist = lists.first().map(|(k, _)| k.clone());
    }

    let current_name = app.selected_filelist.clone().unwrap_or_default();
    egui::ComboBox::from_label("Файллист")
        .selected_text(&current_name)
        .show_ui(ui, |ui| {
            for (name, _) in &lists {
                if ui.selectable_label(name == &current_name, name).clicked() {
                    app.selected_filelist = Some(name.clone());
                    app.selected_filelist_path.clear();
                }
            }
        });

    let Some((_, root)) = lists.iter().find(|(n, _)| n == &current_name) else {
        return;
    };

    let adl = AdlSearchRule {
        name: "filter".into(),
        pattern: app.filelist_filter.clone(),
        is_regex: app.filelist_filter.starts_with("re:"),
        min_size: None,
        max_size: None,
        target_folder: String::new(),
        enabled: !app.filelist_filter.trim().is_empty(),
    };
    let adl_pat = app
        .filelist_filter
        .strip_prefix("re:")
        .unwrap_or(&app.filelist_filter)
        .to_string();
    let adl_rule = AdlSearchRule {
        pattern: adl_pat,
        ..adl
    };

    ui.columns(2, |cols| {
        // Left: directory tree
        cols[0].vertical(|ui| {
            ui.strong("Папки");
            egui::ScrollArea::vertical().show(ui, |ui| {
                render_dir_tree(ui, root, &mut Vec::new(), &mut app.selected_filelist_path);
            });
        });

        // Right: virtualized file list for selected folder
        let active_dir = find_dir(root, &app.selected_filelist_path).unwrap_or(root);
        cols[1].vertical(|ui| {
            ui.horizontal(|ui| {
                ui.strong(format!(
                    "/{} ({} файлов, {})",
                    app.selected_filelist_path.join("/"),
                    active_dir.files.len(),
                    format_bytes(active_dir.total_size())
                ));
                if !active_dir.files.is_empty() && ui.small_button("Скачать всю папку").clicked()
                {
                    let mut count = 0usize;
                    for f in &active_dir.files {
                        if !f.tth.is_empty()
                            && app.engine.add_queue_item(&f.tth, &f.name, f.size).is_ok()
                        {
                            count += 1;
                        }
                    }
                    app.status_banner = format!("Добавлено в очередь: {count} файлов");
                    app.open_tab(ActiveTab::Queue);
                }
            });

            let files: Vec<_> = active_dir
                .files
                .iter()
                .filter(|f| !adl_rule.enabled || adl_rule.matches(f))
                .cloned()
                .collect();

            TableBuilder::new(ui)
                .striped(true)
                .resizable(true)
                .column(Column::remainder().at_least(160.0).clip(true))
                .column(
                    Column::initial(95.0)
                        .at_least(65.0)
                        .resizable(true)
                        .clip(true),
                )
                .column(
                    Column::initial(195.0)
                        .at_least(100.0)
                        .resizable(true)
                        .clip(true),
                )
                .column(
                    Column::initial(95.0)
                        .at_least(75.0)
                        .resizable(true)
                        .clip(true),
                )
                .header(26.0, |mut h| {
                    h.col(|ui| {
                        ui.strong("Имя");
                    });
                    h.col(|ui| {
                        ui.strong("Размер");
                    });
                    h.col(|ui| {
                        ui.strong("TTH");
                    });
                    h.col(|ui| {
                        ui.strong("Действие");
                    });
                })
                .body(|body| {
                    body.rows(25.0, files.len(), |mut row| {
                        let f = &files[row.index()];
                        row.col(|ui| {
                            ui.label(&f.name);
                        });
                        row.col(|ui| {
                            ui.label(format_bytes(f.size));
                        });
                        row.col(|ui| {
                            ui.monospace(&f.tth);
                        });
                        row.col(|ui| {
                            if !f.tth.is_empty() && ui.small_button("Скачать").clicked() {
                                let _ = app.engine.add_queue_item(&f.tth, &f.name, f.size);
                                app.status_banner = format!("В очереди: {}", f.name);
                                app.open_tab(ActiveTab::Queue);
                            }
                        });
                    });
                });
        });
    });
}

fn render_dir_tree(
    ui: &mut egui::Ui,
    node: &DirectoryNode,
    current_path: &mut Vec<String>,
    selected: &mut Vec<String>,
) {
    let label = if current_path.is_empty() {
        "/ (корень)".to_string()
    } else {
        format!("{} {}", ic::FOLDER, node.name)
    };
    let is_sel = current_path == selected;
    if ui.selectable_label(is_sel, label).clicked() {
        *selected = current_path.clone();
    }
    ui.indent(current_path.join("/"), |ui| {
        for sub in &node.dirs {
            current_path.push(sub.name.clone());
            render_dir_tree(ui, sub, current_path, selected);
            current_path.pop();
        }
    });
}

fn find_dir<'a>(root: &'a DirectoryNode, path: &[String]) -> Option<&'a DirectoryNode> {
    let mut cur = root;
    for seg in path {
        cur = cur.dirs.iter().find(|d| &d.name == seg)?;
    }
    Some(cur)
}

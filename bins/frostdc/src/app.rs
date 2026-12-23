//! Main `egui` application state coordinating non-blocking views with `DcEngineHandle`.

use crate::theme;
use crate::views;
use dc_core::{DcEngineHandle, EngineSnapshot};
use dc_storage::AppConfig;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ActiveTab {
    Hubs,
    Hublist,
    Search,
    Filelists,
    Transfers,
    Settings,
}

pub struct DcApp {
    pub engine: DcEngineHandle,
    pub rt: tokio::runtime::Handle,
    pub active_tab: ActiveTab,
    pub snapshot: EngineSnapshot,
    last_refresh: Instant,

    // Quick connect bar
    pub connect_input: String,
    pub status_banner: String,

    // Hub view state
    pub selected_hub_url: Option<String>,
    pub chat_input: String,
    pub user_filter: String,

    // Hublist view state
    pub hublist_filter: String,
    pub hublist_loading: bool,

    // Search view state
    pub search_input: String,
    pub search_only_free: bool,
    pub search_filter: String,

    // Filelist view state
    pub selected_filelist: Option<String>,
    pub selected_filelist_path: Vec<String>,
    pub filelist_filter: String,

    // Settings editor draft
    pub config_draft: AppConfig,
    pub share_dir_input: String,
    pub share_vname_input: String,
    pub legacy_dir_input: String,
    pub dark_theme: bool,
}

impl DcApp {
    pub fn new(engine: DcEngineHandle, rt: tokio::runtime::Handle) -> Self {
        let snapshot = engine.snapshot();
        let config_draft = snapshot.config.clone();
        let dark_theme = config_draft.dark_theme;
        Self {
            engine,
            rt,
            active_tab: ActiveTab::Hubs,
            snapshot,
            last_refresh: Instant::now(),
            connect_input: String::new(),
            status_banner: String::new(),
            selected_hub_url: None,
            chat_input: String::new(),
            user_filter: String::new(),
            hublist_filter: String::new(),
            hublist_loading: false,
            search_input: String::new(),
            search_only_free: false,
            search_filter: String::new(),
            selected_filelist: None,
            selected_filelist_path: Vec::new(),
            filelist_filter: String::new(),
            config_draft,
            share_dir_input: String::new(),
            share_vname_input: String::new(),
            legacy_dir_input: dc_storage::AppPaths::detect_legacy_dir()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
            dark_theme,
        }
    }

    pub fn refresh_snapshot(&mut self) {
        self.snapshot = self.engine.snapshot();
        if self.selected_hub_url.is_none() {
            if let Some(first) = self.snapshot.hubs.first() {
                self.selected_hub_url = Some(first.url.clone());
            }
        }
        self.last_refresh = Instant::now();
    }
}

impl eframe::App for DcApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.last_refresh.elapsed() >= Duration::from_millis(250) {
            self.refresh_snapshot();
        }
        ctx.request_repaint_after(Duration::from_millis(250));

        // Top toolbar & quick-connect bar
        egui::TopBottomPanel::top("top_toolbar").show(ctx, |ui| {
            views::toolbar::show(self, ui, ctx);
        });

        // Bottom live status bar
        egui::TopBottomPanel::bottom("status_bar").show(ctx, |ui| {
            ui.horizontal(|ui| {
                let connected = self.snapshot.hubs.iter().filter(|h| h.connected).count();
                ui.label(format!("Хабы: {connected}/{}", self.snapshot.hubs.len()));
                ui.separator();
                ui.label(format!(
                    "Шара: {} ({} ф.)",
                    theme::format_bytes(self.snapshot.share_bytes),
                    self.snapshot.share_files
                ));
                if self.snapshot.hash_progress.active {
                    ui.separator();
                    let p = &self.snapshot.hash_progress;
                    ui.label(format!("Хэширование: {}/{}", p.done_files, p.total_files));
                }
                ui.separator();
                ui.label(format!("DHT: {} узлов", self.snapshot.dht_nodes));
                ui.separator();
                ui.label(if self.snapshot.geoip_loaded {
                    "GeoIP: MMDB ✓"
                } else {
                    "GeoIP: загрузка..."
                });
                if !self.snapshot.external_ip.is_empty() {
                    ui.separator();
                    ui.label(format!("IP: {}", self.snapshot.external_ip));
                }
                if !self.status_banner.is_empty() {
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.label(&self.status_banner);
                    });
                }
            });
        });

        // Main content area
        egui::CentralPanel::default().show(ctx, |ui| match self.active_tab {
            ActiveTab::Hubs => views::hub_view::show(self, ui),
            ActiveTab::Hublist => views::hublist_view::show(self, ui),
            ActiveTab::Search => views::search_view::show(self, ui),
            ActiveTab::Filelists => views::filelist_view::show(self, ui),
            ActiveTab::Transfers => views::transfers_view::show(self, ui),
            ActiveTab::Settings => views::settings_view::show(self, ui),
        });
    }
}

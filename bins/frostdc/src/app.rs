//! Main `FrostDC` application state implementing classic DC++ layout + FearDC tab/hublist polish.

use crate::icons::ic;
use crate::theme;
use crate::views;
use dc_core::{DcEngineHandle, EngineSnapshot};
use dc_storage::{AppConfig, FavoriteHub};
use std::collections::VecDeque;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ActiveTab {
    SystemLog,
    Favorites,
    Hublist,
    Search,
    Filelists,
    Queue,
    Hashing,
    NetStats,
    ProtocolLog,
    Hub(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UserSortCol {
    Nick,
    Share,
    Description,
    Client,
    Slots,
    Ip,
    Country,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsPage {
    Personal,
    Connection,
    Proxy,
    Downloads,
    Share,
    Interface,
    Logs,
    Hashing,
    Security,
    Hublists,
    IpFilter,
    Advanced,
}

pub struct DcApp {
    pub engine: DcEngineHandle,
    pub rt: tokio::runtime::Handle,
    pub active_tab: ActiveTab,
    pub open_tabs: Vec<ActiveTab>,
    pub snapshot: EngineSnapshot,
    last_refresh: Instant,
    last_stats_sample: Instant,

    // Quick connect & status
    pub connect_input: String,
    pub status_banner: String,
    pub show_bottom_transfers: bool,
    pub transfers_dock_height: f32,
    pub transfers_col_reset_gen: u32,
    pub about_open: bool,

    // Hub view state
    pub chat_input: String,
    pub chat_filter: String,
    pub user_filter: String,
    pub user_sort_col: UserSortCol,
    pub user_sort_asc: bool,

    // Hublist view state (FearDC style)
    pub hublist_filter: String,
    pub hublist_source_filter: String, // "" = all merged
    pub hublist_tls_only: bool,
    pub hublist_loading: bool,
    pub hublist_updated_at: String,
    pub selected_hublist_addr: Option<String>,

    // Favorites editor
    pub fav_edit: Option<(Option<usize>, FavoriteHub)>,
    pub selected_favorite_idx: Option<usize>,

    // Search view state
    pub search_input: String,
    pub search_only_free: bool,
    pub search_filter: String,

    // Filelist view state
    pub selected_filelist: Option<String>,
    pub selected_filelist_path: Vec<String>,
    pub filelist_filter: String,

    // Diagnostics
    pub speed_history: VecDeque<(u64, u64)>,

    // Dedicated Tree Settings window
    pub settings_open: bool,
    pub settings_page: SettingsPage,
    pub config_draft: AppConfig,
    pub share_dir_input: String,
    pub share_vname_input: String,
    pub skiplist_input: String,
    pub legacy_dir_input: String,
    pub detection_log: std::sync::Arc<parking_lot::Mutex<Vec<String>>>,
    pub detection_running: std::sync::Arc<std::sync::atomic::AtomicBool>,
    pub ip_filter_cidr: String,
    pub ip_filter_reason: String,
}

impl DcApp {
    pub fn new(engine: DcEngineHandle, rt: tokio::runtime::Handle) -> Self {
        let snapshot = engine.snapshot();
        let config_draft = snapshot.config.clone();
        let show_bottom_transfers = config_draft.show_bottom_transfers;
        let transfers_dock_height = config_draft.transfers_dock_height.max(185.0);
        let mut open_tabs = vec![ActiveTab::Hublist, ActiveTab::Favorites, ActiveTab::Search];
        if config_draft.open_system_log_on_start {
            open_tabs.push(ActiveTab::SystemLog);
        }
        Self {
            engine,
            rt,
            active_tab: ActiveTab::Hublist,
            open_tabs,
            snapshot,
            last_refresh: Instant::now(),
            last_stats_sample: Instant::now(),
            connect_input: String::new(),
            status_banner: String::new(),
            show_bottom_transfers,
            transfers_dock_height,
            transfers_col_reset_gen: 0,
            about_open: false,
            chat_input: String::new(),
            chat_filter: String::new(),
            user_filter: String::new(),
            user_sort_col: UserSortCol::Nick,
            user_sort_asc: true,
            hublist_filter: String::new(),
            hublist_source_filter: String::new(),
            hublist_tls_only: false,
            hublist_loading: false,
            hublist_updated_at: String::new(),
            fav_edit: None,
            selected_hublist_addr: None,
            selected_favorite_idx: None,
            search_input: String::new(),
            search_only_free: false,
            search_filter: String::new(),
            selected_filelist: None,
            selected_filelist_path: Vec::new(),
            filelist_filter: String::new(),
            speed_history: VecDeque::from(vec![(0, 0); 60]),
            settings_open: false,
            settings_page: SettingsPage::Personal,
            config_draft,
            share_dir_input: String::new(),
            share_vname_input: String::new(),
            skiplist_input: String::new(),
            legacy_dir_input: dc_storage::AppPaths::detect_legacy_dir()
                .map(|p| p.to_string_lossy().into_owned())
                .unwrap_or_default(),
            detection_log: std::sync::Arc::new(parking_lot::Mutex::new(Vec::new())),
            detection_running: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false)),
            ip_filter_cidr: String::new(),
            ip_filter_reason: String::new(),
        }
    }

    pub fn open_settings(&mut self, page: SettingsPage) {
        self.config_draft = self.snapshot.config.clone();
        self.settings_page = page;
        self.settings_open = true;
    }

    pub fn open_tab(&mut self, tab: ActiveTab) {
        if !matches!(tab, ActiveTab::Hub(_)) && !self.open_tabs.contains(&tab) {
            self.open_tabs.push(tab.clone());
        }
        self.active_tab = tab;
    }

    pub fn close_tab(&mut self, tab: &ActiveTab) {
        if let Some(pos) = self.open_tabs.iter().position(|t| t == tab) {
            self.open_tabs.remove(pos);
        }
        if self.open_tabs.is_empty() && self.snapshot.hubs.is_empty() {
            self.open_tabs.push(ActiveTab::Hublist);
        }
        if &self.active_tab == tab {
            if let Some(next) = self.open_tabs.last() {
                self.active_tab = next.clone();
            } else if let Some(h) = self.snapshot.hubs.first() {
                self.active_tab = ActiveTab::Hub(h.url.clone());
            } else {
                self.active_tab = ActiveTab::Hublist;
            }
        }
    }

    pub fn refresh_snapshot(&mut self) {
        self.snapshot = self.engine.snapshot();
        if let ActiveTab::Hub(ref url) = self.active_tab {
            if !self.snapshot.hubs.iter().any(|h| &h.url == url) {
                self.active_tab = ActiveTab::Hublist;
            }
        }
        self.last_refresh = Instant::now();
    }

    pub fn connect_hub(
        &mut self,
        url: String,
        failover: Vec<String>,
        encoding_hint: Option<String>,
    ) {
        let eng = self.engine.clone();
        let url_bg = url.clone();
        self.rt.spawn(async move {
            let _ = eng
                .connect_hub_with_hints(&url_bg, failover, encoding_hint)
                .await;
        });
        self.active_tab = ActiveTab::Hub(url.clone());
        self.status_banner = format!("Подключение к {url}...");
    }
}

impl eframe::App for DcApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.last_refresh.elapsed() >= Duration::from_millis(250) {
            self.refresh_snapshot();
        }
        if self.last_stats_sample.elapsed() >= Duration::from_secs(1) {
            let dl: u64 = self
                .snapshot
                .transfers
                .iter()
                .filter(|t| t.direction == "download")
                .map(|t| t.speed_bps)
                .sum();
            let ul: u64 = self
                .snapshot
                .transfers
                .iter()
                .filter(|t| t.direction == "upload")
                .map(|t| t.speed_bps)
                .sum();
            if self.speed_history.len() >= 120 {
                self.speed_history.pop_front();
            }
            self.speed_history.push_back((dl, ul));
            self.last_stats_sample = Instant::now();
        }
        ctx.request_repaint_after(Duration::from_millis(250));

        let visuals = ctx.style().visuals.clone();
        let panel_bg = visuals.panel_fill;
        let border_col = visuals.widgets.noninteractive.bg_stroke.color;
        let panel_frame = |margin: egui::Margin| {
            egui::Frame::none()
                .fill(panel_bg)
                .stroke(egui::Stroke::new(1.0_f32, border_col))
                .inner_margin(margin)
        };

        // Top 3 rows: Menu bar + Vector icon toolbar + Unified open tabs strip
        egui::TopBottomPanel::top("menu_bar_panel")
            .frame(panel_frame(egui::Margin::symmetric(12.0, 4.0)))
            .show(ctx, |ui| {
                views::toolbar::show_menu_bar(self, ui, ctx);
            });
        egui::TopBottomPanel::top("icon_toolbar_panel")
            .frame(panel_frame(egui::Margin::symmetric(12.0, 6.0)))
            .show(ctx, |ui| {
                views::toolbar::show_icon_toolbar(self, ui, ctx);
            });
        egui::TopBottomPanel::top("open_tabs_panel")
            .frame(panel_frame(egui::Margin::symmetric(12.0, 5.0)))
            .show(ctx, |ui| {
                views::toolbar::show_tabs_bar(self, ui);
            });

        // Bottom Status Bar (opaque & generously spaced)
        egui::TopBottomPanel::bottom("status_bar")
            .frame(panel_frame(egui::Margin::symmetric(12.0, 5.0)))
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let away_lbl = if self.snapshot.config.away_enabled {
                        format!("{}  Отошёл", ic::MOON)
                    } else {
                        format!("{}  В сети", ic::CIRCLE)
                    };
                    if ui
                        .small_button(away_lbl)
                        .on_hover_text("Переключить статус «Отошёл»")
                        .clicked()
                    {
                        let mut cfg = self.snapshot.config.clone();
                        cfg.away_enabled = !cfg.away_enabled;
                        let _ = self.engine.save_config(cfg);
                        self.refresh_snapshot();
                    }
                    ui.separator();

                    let last_msg = if !self.status_banner.is_empty() {
                        self.status_banner.as_str()
                    } else {
                        self.snapshot
                            .system_log
                            .last()
                            .map(|(_, m)| m.as_str())
                            .unwrap_or("Готов")
                    };
                    ui.add(
                        egui::Label::new(egui::RichText::new(last_msg).small().weak()).truncate(),
                    );

                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.spacing_mut().item_spacing.x = 8.0;
                        ui.label(egui::RichText::new("v0.1.0").small().weak());
                        ui.separator();
                        let ul: u64 = self
                            .snapshot
                            .transfers
                            .iter()
                            .filter(|t| t.direction == "upload")
                            .map(|t| t.speed_bps)
                            .sum();
                        let dl: u64 = self
                            .snapshot
                            .transfers
                            .iter()
                            .filter(|t| t.direction == "download")
                            .map(|t| t.speed_bps)
                            .sum();
                        ui.label(
                            egui::RichText::new(format!(
                                "{} {}/с",
                                ic::ARROW_UP,
                                theme::format_bytes(ul)
                            ))
                            .small()
                            .color(egui::Color32::from_rgb(74, 222, 128)),
                        );
                        ui.label(
                            egui::RichText::new(format!(
                                "{} {}/с",
                                ic::ARROW_DOWN,
                                theme::format_bytes(dl)
                            ))
                            .small()
                            .color(egui::Color32::from_rgb(96, 165, 250)),
                        );
                        ui.separator();
                        let geo_col = if self.snapshot.geoip_loaded {
                            egui::Color32::from_rgb(52, 211, 153)
                        } else {
                            egui::Color32::from_rgb(251, 191, 36)
                        };
                        ui.label(
                            egui::RichText::new(format!("{} GeoIP", ic::MAP_PIN))
                                .small()
                                .color(geo_col),
                        );
                        ui.separator();
                        ui.label(
                            egui::RichText::new(format!(
                                "{} DHT: {}",
                                ic::SHARE_NETWORK,
                                self.snapshot.dht_nodes
                            ))
                            .small(),
                        );
                        ui.separator();
                        ui.label(
                            egui::RichText::new(format!(
                                "{} {}",
                                ic::HARD_DRIVES,
                                theme::format_bytes(self.snapshot.share_bytes)
                            ))
                            .small(),
                        );
                        ui.separator();
                        let connected = self.snapshot.hubs.iter().filter(|h| h.connected).count();
                        ui.label(
                            egui::RichText::new(format!(
                                "{} {connected}/{}",
                                ic::GLOBE,
                                self.snapshot.hubs.len()
                            ))
                            .small(),
                        );
                    });
                });
            });

        // Docked Opaque Manually-Resizable Bottom Transfers Panel
        if self.show_bottom_transfers {
            let max_dock_h = (ctx.screen_rect().height() * 0.62).max(160.0);
            let clamped_h = self.transfers_dock_height.clamp(110.0, max_dock_h);
            self.transfers_dock_height = clamped_h;
            egui::TopBottomPanel::bottom("transfers_dock")
                .resizable(false)
                .exact_height(clamped_h)
                .frame(panel_frame(egui::Margin::symmetric(10.0, 3.0)))
                .show(ctx, |ui| {
                    views::transfers_dock::show(self, ui);
                });
        }

        // Main Central Tab View
        egui::CentralPanel::default()
            .frame(
                egui::Frame::none()
                    .fill(visuals.extreme_bg_color)
                    .inner_margin(egui::Margin::symmetric(14.0, 10.0)),
            )
            .show(ctx, |ui| match self.active_tab.clone() {
                ActiveTab::SystemLog => views::diagnostics_view::show_system_log(self, ui),
                ActiveTab::Favorites => views::favorites_view::show(self, ui),
                ActiveTab::Hublist => views::hublist_view::show(self, ui),
                ActiveTab::Search => views::search_view::show(self, ui),
                ActiveTab::Filelists => views::filelist_view::show(self, ui),
                ActiveTab::Queue => views::transfers_view::show(self, ui),
                ActiveTab::Hashing => views::diagnostics_view::show_hashing(self, ui),
                ActiveTab::NetStats => views::diagnostics_view::show_net_stats(self, ui),
                ActiveTab::ProtocolLog => views::diagnostics_view::show_protocol_log(self, ui),
                ActiveTab::Hub(url) => views::hub_view::show(self, ui, &url),
            });

        // Dedicated Modern Card Settings Window
        if self.settings_open {
            views::settings_view::show_window(self, ctx);
        }

        // Working About Modal Window
        if self.about_open {
            views::toolbar::show_about_window(self, ctx);
        }
    }
}

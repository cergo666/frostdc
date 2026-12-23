//! FrostDC: compact cross-platform `egui` desktop client for Direct Connect (NMDC/ADC/DHT).

mod app;
mod theme;
mod views;

use anyhow::Result;
use dc_core::DcEngine;
use dc_storage::AppPaths;

fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;

    let paths = AppPaths::discover(None);
    let engine = rt.block_on(DcEngine::start(paths))?;
    let handle = engine.handle();

    // Handle optional CLI URI arguments (dchub://, adcs://, magnet:?...)
    let cli_uris: Vec<String> = std::env::args().skip(1).collect();
    if !cli_uris.is_empty() {
        let h = handle.clone();
        rt.spawn(async move {
            for uri in cli_uris {
                if uri.starts_with("magnet:?") {
                    let _ = h.add_magnet(&uri).await;
                } else if uri.contains("://") {
                    let _ = h.connect_hub(&uri, Vec::new()).await;
                }
            }
        });
    }

    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1240.0, 760.0])
            .with_min_inner_size([860.0, 520.0])
            .with_title("FrostDC"),
        ..Default::default()
    };

    let rt_handle = rt.handle().clone();
    let app_handle = handle.clone();
    let res = eframe::run_native(
        "FrostDC",
        options,
        Box::new(move |cc| {
            theme::apply_dark(&cc.egui_ctx);
            Ok(Box::new(app::DcApp::new(app_handle, rt_handle)))
        }),
    );

    rt.block_on(handle.shutdown());
    res.map_err(|e| anyhow::anyhow!("eframe error: {e}"))?;
    Ok(())
}

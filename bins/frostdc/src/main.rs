#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]
mod app;
mod models;
#[cfg(test)]
mod screens;
mod settings;
mod tray;
slint::include_modules!();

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

    let _guard = rt.enter();
    let result = app::run(handle.clone());
    rt.block_on(handle.shutdown());
    result
}

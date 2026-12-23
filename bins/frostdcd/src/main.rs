//! `frostdcd`: FrostDC headless Direct Connect daemon, native CLI controller,
//! Tiger Tree Hash (TTH) calculator, and legacy EiskaltDC++ XML migrator.

use anyhow::{Context, Result};
use clap::{Parser, Subcommand};
use dc_core::DcEngine;
use dc_proto::{Hash192, MagnetLink};
use dc_storage::{
    config::FavoritesFile, hasher::hash_file, import_legacy_xml, AppConfig, AppPaths, Storage,
};
use serde_json::{json, Value};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::str::FromStr;
use std::sync::Arc;
use tokio::sync::Notify;
use tracing::info;

#[derive(Parser)]
#[command(
    name = "frostdcd",
    version,
    about = "FrostDC headless Direct Connect daemon, CLI controller & TTH tool"
)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Run the headless daemon with JSON-RPC 2.0 + WebSocket API
    Daemon {
        #[arg(long, default_value = "127.0.0.1:3121")]
        listen: SocketAddr,
        #[arg(long)]
        config_dir: Option<PathBuf>,
    },
    /// Send a command to a running frostdcd daemon via JSON-RPC
    Ctl {
        #[arg(long, default_value = "http://127.0.0.1:3121/jsonrpc")]
        rpc: String,
        #[command(subcommand)]
        action: CtlAction,
    },
    /// Compute Tiger Tree Hash (TTH) and print magnet links for files
    Tth {
        #[arg(required = true)]
        files: Vec<PathBuf>,
    },
    /// Import legacy EiskaltDC++ / DC++ XML settings, favorites, share dirs, and queue
    Migrate {
        legacy_dir: PathBuf,
        #[arg(long)]
        config_dir: Option<PathBuf>,
    },
}

#[derive(Subcommand)]
enum CtlAction {
    Status,
    Hubs,
    Connect { url: String },
    Disconnect { url: String },
    Say { url: String, message: String },
    Search { query: String },
    Results,
    Magnet { uri: String },
    Queue,
    ShareRefresh,
    Hublists,
    GeoipUpdate,
    Stop,
}

#[tokio::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let cli = Cli::parse();
    match cli.command {
        Commands::Daemon { listen, config_dir } => {
            let paths = AppPaths::discover(config_dir.as_deref());
            info!(
                "Starting frostdcd using config dir {}",
                paths.config_dir.display()
            );
            let engine = DcEngine::start(paths).await?;
            let shutdown = Arc::new(Notify::new());
            let app = dc_rpc::router(engine.handle(), shutdown.clone());

            let listener = tokio::net::TcpListener::bind(listen).await?;
            info!("JSON-RPC listening at http://{listen}/jsonrpc (WS: /ws)");

            let handle = engine.handle();
            axum::serve(listener, app)
                .with_graceful_shutdown(async move {
                    tokio::select! {
                        _ = tokio::signal::ctrl_c() => {}
                        _ = shutdown.notified() => {}
                    }
                    info!("Shutting down frostdcd...");
                    handle.shutdown().await;
                })
                .await?;
        }
        Commands::Ctl { rpc, action } => {
            let (method, params) = match action {
                CtlAction::Status => ("show.ratio", json!({})),
                CtlAction::Hubs => ("hub.list", json!({})),
                CtlAction::Connect { url } => ("hub.add", json!({ "huburl": url })),
                CtlAction::Disconnect { url } => ("hub.del", json!({ "huburl": url })),
                CtlAction::Say { url, message } => {
                    ("hub.say", json!({ "huburl": url, "message": message }))
                }
                CtlAction::Search { query } => ("search.send", json!({ "searchstring": query })),
                CtlAction::Results => ("search.getresults", json!({})),
                CtlAction::Magnet { uri } => ("magnet.add", json!({ "magnet": uri })),
                CtlAction::Queue => ("queue.list", json!({})),
                CtlAction::ShareRefresh => ("share.refresh", json!({})),
                CtlAction::Hublists => ("hublist.refresh", json!({})),
                CtlAction::GeoipUpdate => ("geoip.update", json!({})),
                CtlAction::Stop => ("daemon.stop", json!({})),
            };
            let client = reqwest::Client::new();
            let body = json!({ "jsonrpc": "2.0", "id": 1, "method": method, "params": params });
            let resp: Value = client
                .post(&rpc)
                .json(&body)
                .send()
                .await
                .with_context(|| format!("failed to contact {rpc}"))?
                .json()
                .await?;
            println!("{}", serde_json::to_string_pretty(&resp)?);
        }
        Commands::Tth { files } => {
            for file in files {
                let rec = hash_file(&file)
                    .with_context(|| format!("failed to hash {}", file.display()))?;
                let tth = Hash192::from_str(&rec.tth)?;
                let name = file
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_else(|| "file".into());
                let magnet = MagnetLink::new(tth, Some(rec.size), Some(name));
                println!("File:   {}", file.display());
                println!("Size:   {} bytes", rec.size);
                println!("TTH:    {}", rec.tth);
                println!(
                    "Leaves: {} (block {} B)",
                    rec.leaves.len() / 24,
                    rec.block_size
                );
                println!("Magnet: {}", magnet.to_uri());
                println!();
            }
        }
        Commands::Migrate {
            legacy_dir,
            config_dir,
        } => {
            let paths = AppPaths::discover(config_dir.as_deref());
            paths.ensure_dirs()?;
            let mut cfg = AppConfig::load_or_default(&paths.config_file);
            let mut favs = FavoritesFile::load_or_default(&paths.favorites_file);
            let store = Storage::open(&paths.hash_db_path)?;
            let rep = import_legacy_xml(&legacy_dir, &mut cfg, &mut favs, &store)?;
            cfg.save(&paths.config_file)?;
            favs.save(&paths.favorites_file)?;
            println!("{}", serde_json::to_string_pretty(&rep)?);
        }
    }
    Ok(())
}

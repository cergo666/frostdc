//! Cross-platform application directories (XDG on Linux, AppData on Windows, Application Support on macOS).

use directories::{ProjectDirs, UserDirs};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug)]
pub struct AppPaths {
    pub config_dir: PathBuf,
    pub data_dir: PathBuf,
    pub downloads_dir: PathBuf,
    pub incomplete_dir: PathBuf,
    pub filelists_dir: PathBuf,
    pub hublists_dir: PathBuf,
    pub certs_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub hash_db_path: PathBuf,
    pub geoip_db_path: PathBuf,
    pub config_file: PathBuf,
    pub favorites_file: PathBuf,
}

impl AppPaths {
    pub fn discover(config_override: Option<&Path>) -> Self {
        let (config_dir, data_dir) = if let Some(dir) = config_override {
            (dir.to_path_buf(), dir.to_path_buf())
        } else if let Some(proj) = ProjectDirs::from("org", "frostdc", "frostdc") {
            (
                proj.config_dir().to_path_buf(),
                proj.data_local_dir().to_path_buf(),
            )
        } else {
            let fallback = std::env::current_dir()
                .unwrap_or_else(|_| PathBuf::from("."))
                .join(".frostdc");
            (fallback.clone(), fallback)
        };

        let downloads_dir = UserDirs::new()
            .and_then(|u| u.download_dir().map(|p| p.to_path_buf()))
            .unwrap_or_else(|| data_dir.join("Downloads"));

        Self::from_dirs(config_dir, data_dir, downloads_dir)
    }

    pub fn from_dirs(config_dir: PathBuf, data_dir: PathBuf, downloads_dir: PathBuf) -> Self {
        let incomplete_dir = downloads_dir.join("Incomplete");
        let filelists_dir = data_dir.join("FileLists");
        let hublists_dir = data_dir.join("HubLists");
        let certs_dir = config_dir.join("Certificates");
        let logs_dir = data_dir.join("Logs");
        let hash_db_path = data_dir.join("HashStore.sqlite3");
        let geoip_db_path = data_dir.join("GeoLite2-Country.mmdb");
        let config_file = config_dir.join("config.toml");
        let favorites_file = config_dir.join("favorites.toml");

        Self {
            config_dir,
            data_dir,
            downloads_dir,
            incomplete_dir,
            filelists_dir,
            hublists_dir,
            certs_dir,
            logs_dir,
            hash_db_path,
            geoip_db_path,
            config_file,
            favorites_file,
        }
    }

    pub fn ensure_dirs(&self) -> std::io::Result<()> {
        for dir in [
            &self.config_dir,
            &self.data_dir,
            &self.downloads_dir,
            &self.incomplete_dir,
            &self.filelists_dir,
            &self.hublists_dir,
            &self.certs_dir,
            &self.logs_dir,
        ] {
            std::fs::create_dir_all(dir)?;
        }
        Ok(())
    }

    /// Best-effort detection of an existing EiskaltDC++ / DC++ legacy config directory.
    pub fn detect_legacy_dir() -> Option<PathBuf> {
        let mut candidates = Vec::new();
        if let Some(proj) = ProjectDirs::from("", "", "eiskaltdc++") {
            candidates.push(proj.config_dir().to_path_buf());
        }
        if let Some(user) = UserDirs::new() {
            candidates.push(user.home_dir().join(".config").join("eiskaltdc++"));
            candidates.push(user.home_dir().join(".eiskaltdc++"));
        }
        candidates
            .into_iter()
            .find(|p| p.join("DCPlusPlus.xml").exists())
    }
}

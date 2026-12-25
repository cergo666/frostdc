//! Storage layer: SQLite WAL `HashStore`, cross-platform paths, parallel `rayon` share indexer,
//! streaming `.xml`/`.xml.bz2`/`.xml.zst` filelists, TOML config, and non-destructive legacy XML migrator.

pub mod config;
pub mod db;
pub mod filelist;
pub mod hasher;
pub mod migrate;
pub mod paths;

pub use config::{
    AdlRuleRecord, AppConfig, FavoriteHub, FavoriteUser, IncomingMode, DEFAULT_DHT_BOOTSTRAP_URLS,
    DEFAULT_EXTERNAL_IP_V4_URLS, DEFAULT_EXTERNAL_IP_V6_URLS, DEFAULT_GEOIP_URLS,
    DEFAULT_HUBLIST_SERVERS,
};
pub use db::{
    ChatHistoryRecord, FinishedTransfer, HashedFileRecord, QueueItemRecord, QueueSourceRecord,
    ShareRoot, Storage,
};
pub use filelist::{DirectoryNode, FileEntry, FileListFormat};
pub use hasher::{HashProgress, ShareIndexer, TempShareEntry};
pub use migrate::{import_legacy_xml, MigrationReport};
pub use paths::AppPaths;

use thiserror::Error;

#[derive(Debug, Error)]
pub enum StorageError {
    #[error("SQLite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
    #[error("TOML serialize error: {0}")]
    TomlSer(#[from] toml::ser::Error),
    #[error("TOML deserialize error: {0}")]
    TomlDe(#[from] toml::de::Error),
    #[error("XML error: {0}")]
    Xml(String),
    #[error("protocol error: {0}")]
    Proto(#[from] dc_proto::ProtoError),
    #[error("invalid config or migration data: {0}")]
    InvalidData(String),
}

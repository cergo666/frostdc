//! Multi-threaded `rayon` share indexer with SQLite batch persistence and temporary chat shares.

use crate::db::{HashedFileRecord, Storage};
use crate::StorageError;
use chrono::Utc;
use dc_proto::TigerTreeHasher;
use globset::{Glob, GlobSet, GlobSetBuilder};
use parking_lot::RwLock;
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::UNIX_EPOCH;
use walkdir::WalkDir;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct HashProgress {
    pub active: bool,
    pub total_files: u64,
    pub done_files: u64,
    pub total_bytes: u64,
    pub done_bytes: u64,
    pub current_file: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TempShareEntry {
    pub tth: String,
    pub real_path: PathBuf,
    pub file_name: String,
    pub size: u64,
    pub hub_scope: Option<String>,
    pub expires_at: Option<i64>,
}

pub struct ShareIndexer {
    storage: Storage,
    temp_shares: Arc<RwLock<HashMap<String, TempShareEntry>>>,
    cancel: Arc<AtomicBool>,
}

impl ShareIndexer {
    pub fn new(storage: Storage) -> Self {
        Self {
            storage,
            temp_shares: Arc::new(RwLock::new(HashMap::new())),
            cancel: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }

    pub fn add_temp_share(
        &self,
        path: &Path,
        hub_scope: Option<String>,
        ttl_seconds: Option<i64>,
    ) -> Result<TempShareEntry, StorageError> {
        let rec = hash_file(path)?;
        let file_name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "file".to_string());
        let entry = TempShareEntry {
            tth: rec.tth.clone(),
            real_path: path.to_path_buf(),
            file_name,
            size: rec.size,
            hub_scope,
            expires_at: ttl_seconds.map(|s| Utc::now().timestamp() + s),
        };
        self.temp_shares
            .write()
            .insert(entry.tth.clone(), entry.clone());
        self.storage.upsert_hashed_files_batch(&[rec])?;
        Ok(entry)
    }

    pub fn get_temp_share(&self, tth: &str) -> Option<TempShareEntry> {
        let now = Utc::now().timestamp();
        let entry = self.temp_shares.read().get(tth).cloned()?;
        if entry.expires_at.is_some_and(|exp| exp < now) {
            self.temp_shares.write().remove(tth);
            return None;
        }
        Some(entry)
    }

    /// Scans all configured share roots, skips unchanged files already in `HashStore.sqlite3`,
    /// and hashes new/modified files in parallel on `rayon`.
    pub fn refresh_all(
        &self,
        skiplist: &[String],
        progress: Option<Arc<RwLock<HashProgress>>>,
    ) -> Result<u64, StorageError> {
        self.cancel.store(false, Ordering::Relaxed);
        let matcher = build_skiplist(skiplist);
        let roots = self.storage.list_share_roots()?;

        let mut to_hash: Vec<(PathBuf, u64, i64)> = Vec::new();
        for root in roots {
            let root_path = Path::new(&root.real_path);
            if !root_path.exists() {
                continue;
            }
            for entry in WalkDir::new(root_path).into_iter().filter_map(|e| e.ok()) {
                if !entry.file_type().is_file() {
                    continue;
                }
                let path = entry.path();
                if let Some(name) = path.file_name().and_then(|n| n.to_str()) {
                    if matcher.is_match(name) {
                        continue;
                    }
                }
                let meta = match entry.metadata() {
                    Ok(m) => m,
                    Err(_) => continue,
                };
                let size = meta.len();
                let mtime_sec = meta
                    .modified()
                    .ok()
                    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
                    .map(|d| d.as_secs() as i64)
                    .unwrap_or(0);
                let path_str = path.to_string_lossy();
                if let Ok(Some(existing)) = self.storage.lookup_by_path(&path_str) {
                    if existing.size == size && existing.mtime_sec == mtime_sec {
                        continue;
                    }
                }
                to_hash.push((path.to_path_buf(), size, mtime_sec));
            }
        }

        let total_files = to_hash.len() as u64;
        let total_bytes: u64 = to_hash.iter().map(|(_, s, _)| *s).sum();
        if let Some(ref p) = progress {
            *p.write() = HashProgress {
                active: total_files > 0,
                total_files,
                done_files: 0,
                total_bytes,
                done_bytes: 0,
                current_file: String::new(),
            };
        }

        let done_files = AtomicU64::new(0);
        let done_bytes = AtomicU64::new(0);

        let batch: Vec<HashedFileRecord> = to_hash
            .par_iter()
            .filter_map(|(path, size, _)| {
                if self.cancel.load(Ordering::Relaxed) {
                    return None;
                }
                if let Some(ref p) = progress {
                    p.write().current_file = path.to_string_lossy().into_owned();
                }
                let rec = hash_file(path).ok()?;
                let df = done_files.fetch_add(1, Ordering::Relaxed) + 1;
                let db = done_bytes.fetch_add(*size, Ordering::Relaxed) + *size;
                if let Some(ref p) = progress {
                    let mut guard = p.write();
                    guard.done_files = df;
                    guard.done_bytes = db;
                }
                Some(rec)
            })
            .collect();

        let count = batch.len() as u64;
        for chunk in batch.chunks(256) {
            self.storage.upsert_hashed_files_batch(chunk)?;
        }
        let _ = self.storage.verify_and_prune();

        if let Some(ref p) = progress {
            p.write().active = false;
        }
        Ok(count)
    }
}

fn build_skiplist(patterns: &[String]) -> GlobSet {
    let mut builder = GlobSetBuilder::new();
    for pat in patterns {
        if let Ok(g) = Glob::new(pat) {
            builder.add(g);
        }
    }
    builder.build().unwrap_or_else(|_| GlobSet::empty())
}

/// Computes the Tiger Tree Hash for a file on disk using streaming buffered I/O.
pub fn hash_file(path: &Path) -> Result<HashedFileRecord, StorageError> {
    let meta = std::fs::metadata(path)?;
    let size = meta.len();
    let mtime_sec = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);

    let file = File::open(path)?;
    let mut reader = BufReader::with_capacity(256 * 1024, file);
    let mut hasher = TigerTreeHasher::for_file_size(size);
    let mut buf = vec![0u8; 64 * 1024];

    loop {
        let n = reader.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }

    let tree = hasher.finalize();
    Ok(HashedFileRecord {
        path: path.to_string_lossy().into_owned(),
        size,
        mtime_sec,
        tth: tree.root.to_base32(),
        block_size: tree.block_size,
        leaves: tree.leaf_bytes(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn indexer_skips_unchanged_files() {
        let dir = TempDir::new().unwrap();
        let file_path = dir.path().join("hello.txt");
        std::fs::write(&file_path, b"hello world from rust dc").unwrap();

        let store = Storage::open_in_memory().unwrap();
        store
            .add_share_root("default", "Test", &dir.path().to_string_lossy())
            .unwrap();

        let indexer = ShareIndexer::new(store.clone());
        let first = indexer.refresh_all(&[], None).unwrap();
        assert_eq!(first, 1);

        let second = indexer.refresh_all(&[], None).unwrap();
        assert_eq!(second, 0);
        assert_eq!(store.share_stats().unwrap().0, 1);
    }
}

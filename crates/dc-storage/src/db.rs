//! SQLite WAL database (`HashStore.sqlite3`) replacing legacy `HashIndex.xml` + `HashData.dat`.

use crate::StorageError;
use dc_proto::{DhtNode, TthValue};
use parking_lot::Mutex;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::str::FromStr;
use std::sync::Arc;

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HashedFileRecord {
    pub path: String,
    pub size: u64,
    pub mtime_sec: i64,
    pub tth: String,
    pub block_size: u64,
    pub leaves: Vec<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ShareRoot {
    pub id: i64,
    pub profile_name: String,
    pub virtual_name: String,
    pub real_path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct QueueItemRecord {
    pub tth: String,
    pub target_path: String,
    pub temp_path: String,
    pub size: u64,
    pub priority: i32,
    pub added_at: i64,
    pub completed_segments: Vec<u8>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct QueueSourceRecord {
    pub tth: String,
    pub cid: String,
    pub nick: String,
    pub hub_url: String,
}

#[derive(Clone, Debug)]
pub struct ChatHistoryRecord {
    pub from: String,
    pub to: Option<String>,
    pub text: String,
    pub timestamp: i64,
    pub private: bool,
    pub outgoing: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FinishedTransfer {
    pub id: i64,
    pub direction: String,
    pub tth: Option<String>,
    pub path: String,
    pub size: u64,
    pub peer_nick: Option<String>,
    pub hub_url: Option<String>,
    pub finished_at: i64,
}

#[derive(Clone)]
pub struct Storage {
    conn: Arc<Mutex<Connection>>,
}

impl Storage {
    pub fn open(db_path: &Path) -> Result<Self, StorageError> {
        if let Some(parent) = db_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let conn = Connection::open(db_path)?;
        let storage = Self {
            conn: Arc::new(Mutex::new(conn)),
        };
        storage.init_schema()?;
        Ok(storage)
    }

    pub fn open_in_memory() -> Result<Self, StorageError> {
        let conn = Connection::open_in_memory()?;
        let storage = Self {
            conn: Arc::new(Mutex::new(conn)),
        };
        storage.init_schema()?;
        Ok(storage)
    }

    fn init_schema(&self) -> Result<(), StorageError> {
        let conn = self.conn.lock();
        conn.execute_batch(
            r#"
            PRAGMA journal_mode = WAL;
            PRAGMA synchronous = NORMAL;
            PRAGMA foreign_keys = ON;
            PRAGMA busy_timeout = 5000;

            CREATE TABLE IF NOT EXISTS hashed_files (
                path       TEXT PRIMARY KEY,
                size       INTEGER NOT NULL,
                mtime_sec  INTEGER NOT NULL,
                tth        TEXT NOT NULL,
                block_size INTEGER NOT NULL,
                leaves     BLOB NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_hashed_files_tth ON hashed_files(tth);

            CREATE TABLE IF NOT EXISTS share_profiles (
                id         INTEGER PRIMARY KEY AUTOINCREMENT,
                name       TEXT NOT NULL UNIQUE,
                is_default INTEGER NOT NULL DEFAULT 0
            );

            CREATE TABLE IF NOT EXISTS share_roots (
                id           INTEGER PRIMARY KEY AUTOINCREMENT,
                profile_id   INTEGER NOT NULL REFERENCES share_profiles(id) ON DELETE CASCADE,
                virtual_name TEXT NOT NULL,
                real_path    TEXT NOT NULL UNIQUE
            );

            CREATE TABLE IF NOT EXISTS queue_items (
                tth                TEXT PRIMARY KEY,
                target_path        TEXT NOT NULL,
                temp_path          TEXT NOT NULL,
                size               INTEGER NOT NULL,
                priority           INTEGER NOT NULL DEFAULT 3,
                added_at           INTEGER NOT NULL,
                completed_segments BLOB NOT NULL DEFAULT X''
            );

            CREATE TABLE IF NOT EXISTS queue_sources (
                tth     TEXT NOT NULL REFERENCES queue_items(tth) ON DELETE CASCADE,
                cid     TEXT NOT NULL,
                nick    TEXT NOT NULL,
                hub_url TEXT NOT NULL,
                PRIMARY KEY (tth, cid, hub_url)
            );

            CREATE TABLE IF NOT EXISTS chat_history (
                id        INTEGER PRIMARY KEY,
                hub_url   TEXT NOT NULL,
                sender    TEXT NOT NULL,
                recipient TEXT,
                message   TEXT NOT NULL,
                timestamp INTEGER NOT NULL,
                private   INTEGER NOT NULL,
                outgoing  INTEGER NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_chat_history_hub ON chat_history(hub_url, private, id);

            CREATE TABLE IF NOT EXISTS finished_transfers (
                id          INTEGER PRIMARY KEY AUTOINCREMENT,
                direction   TEXT NOT NULL,
                tth         TEXT,
                path        TEXT NOT NULL,
                size        INTEGER NOT NULL,
                peer_nick   TEXT,
                hub_url     TEXT,
                finished_at INTEGER NOT NULL
            );

            CREATE TABLE IF NOT EXISTS dht_nodes (
                cid       TEXT PRIMARY KEY,
                ip        TEXT NOT NULL,
                port      INTEGER NOT NULL,
                udp_key   TEXT,
                last_seen INTEGER NOT NULL
            );
            "#,
        )?;
        conn.execute(
            "INSERT OR IGNORE INTO share_profiles(name, is_default) VALUES ('default', 1)",
            [],
        )?;
        Ok(())
    }

    pub fn upsert_hashed_files_batch(
        &self,
        records: &[HashedFileRecord],
    ) -> Result<(), StorageError> {
        if records.is_empty() {
            return Ok(());
        }
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO hashed_files(path, size, mtime_sec, tth, block_size, leaves)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(path) DO UPDATE SET
                   size = excluded.size,
                   mtime_sec = excluded.mtime_sec,
                   tth = excluded.tth,
                   block_size = excluded.block_size,
                   leaves = excluded.leaves",
            )?;
            for rec in records {
                stmt.execute(params![
                    rec.path,
                    rec.size as i64,
                    rec.mtime_sec,
                    rec.tth,
                    rec.block_size as i64,
                    rec.leaves
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn lookup_by_path(&self, path: &str) -> Result<Option<HashedFileRecord>, StorageError> {
        let conn = self.conn.lock();
        let row = conn
            .query_row(
                "SELECT path, size, mtime_sec, tth, block_size, leaves FROM hashed_files WHERE path = ?1",
                params![path],
                |r| {
                    Ok(HashedFileRecord {
                        path: r.get(0)?,
                        size: r.get::<_, i64>(1)? as u64,
                        mtime_sec: r.get(2)?,
                        tth: r.get(3)?,
                        block_size: r.get::<_, i64>(4)? as u64,
                        leaves: r.get(5)?,
                    })
                },
            )
            .optional()?;
        Ok(row)
    }

    pub fn lookup_by_tth(&self, tth: &str) -> Result<Vec<HashedFileRecord>, StorageError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare_cached(
            "SELECT path, size, mtime_sec, tth, block_size, leaves FROM hashed_files WHERE tth = ?1",
        )?;
        let rows = stmt
            .query_map(params![tth], |r| {
                Ok(HashedFileRecord {
                    path: r.get(0)?,
                    size: r.get::<_, i64>(1)? as u64,
                    mtime_sec: r.get(2)?,
                    tth: r.get(3)?,
                    block_size: r.get::<_, i64>(4)? as u64,
                    leaves: r.get(5)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn shared_files_by_tth(&self, tth: &str) -> Result<Vec<HashedFileRecord>, StorageError> {
        self.keep_shared_files(self.lookup_by_tth(tth)?)
    }

    pub fn shared_files(&self) -> Result<Vec<HashedFileRecord>, StorageError> {
        self.keep_shared_files(self.all_hashed_files()?)
    }

    fn keep_shared_files(
        &self,
        mut files: Vec<HashedFileRecord>,
    ) -> Result<Vec<HashedFileRecord>, StorageError> {
        let roots = self.list_share_roots()?;
        files.retain(|file| {
            roots
                .iter()
                .any(|root| Path::new(&file.path).starts_with(&root.real_path))
        });
        Ok(files)
    }

    pub fn all_hashed_files(&self) -> Result<Vec<HashedFileRecord>, StorageError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare_cached(
            "SELECT path, size, mtime_sec, tth, block_size, leaves FROM hashed_files ORDER BY path",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok(HashedFileRecord {
                    path: r.get(0)?,
                    size: r.get::<_, i64>(1)? as u64,
                    mtime_sec: r.get(2)?,
                    tth: r.get(3)?,
                    block_size: r.get::<_, i64>(4)? as u64,
                    leaves: r.get(5)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn share_stats(&self) -> Result<(u64, u64), StorageError> {
        let conn = self.conn.lock();
        let (count, bytes): (i64, i64) = conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(size), 0) FROM hashed_files",
            [],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        Ok((count.max(0) as u64, bytes.max(0) as u64))
    }

    pub fn verify_and_prune(&self) -> Result<usize, StorageError> {
        let all = self.all_hashed_files()?;
        let missing: Vec<String> = all
            .into_iter()
            .filter(|rec| !Path::new(&rec.path).exists())
            .map(|rec| rec.path)
            .collect();
        if missing.is_empty() {
            return Ok(0);
        }
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached("DELETE FROM hashed_files WHERE path = ?1")?;
            for p in &missing {
                stmt.execute(params![p])?;
            }
        }
        tx.commit()?;
        Ok(missing.len())
    }

    pub fn compact(&self) -> Result<(), StorageError> {
        let conn = self.conn.lock();
        conn.execute_batch("PRAGMA optimize; VACUUM;")?;
        Ok(())
    }

    pub fn add_share_root(
        &self,
        profile_name: &str,
        virtual_name: &str,
        real_path: &str,
    ) -> Result<(), StorageError> {
        let conn = self.conn.lock();
        conn.execute(
            "INSERT OR IGNORE INTO share_profiles(name, is_default) VALUES (?1, 0)",
            params![profile_name],
        )?;
        let profile_id: i64 = conn.query_row(
            "SELECT id FROM share_profiles WHERE name = ?1",
            params![profile_name],
            |r| r.get(0),
        )?;
        conn.execute(
            "INSERT INTO share_roots(profile_id, virtual_name, real_path)
             VALUES (?1, ?2, ?3)
             ON CONFLICT(real_path) DO UPDATE SET virtual_name = excluded.virtual_name, profile_id = excluded.profile_id",
            params![profile_id, virtual_name, real_path],
        )?;
        Ok(())
    }

    pub fn remove_share_root(&self, real_path: &str) -> Result<usize, StorageError> {
        let conn = self.conn.lock();
        let removed = conn.execute(
            "DELETE FROM share_roots WHERE real_path = ?1",
            params![real_path],
        )?;
        Ok(removed)
    }

    pub fn list_share_roots(&self) -> Result<Vec<ShareRoot>, StorageError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare_cached(
            "SELECT sr.id, sp.name, sr.virtual_name, sr.real_path
             FROM share_roots sr
             JOIN share_profiles sp ON sp.id = sr.profile_id
             ORDER BY sr.virtual_name",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok(ShareRoot {
                    id: r.get(0)?,
                    profile_name: r.get(1)?,
                    virtual_name: r.get(2)?,
                    real_path: r.get(3)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn set_queue_priority(&self, tth: &str, priority: i32) -> Result<usize, StorageError> {
        Ok(self.conn.lock().execute(
            "UPDATE queue_items SET priority = ?1 WHERE tth = ?2",
            params![priority, tth],
        )?)
    }

    pub fn insert_queue_item(&self, item: &QueueItemRecord) -> Result<(), StorageError> {
        let conn = self.conn.lock();
        conn.execute(
            "INSERT OR IGNORE INTO queue_items(tth, target_path, temp_path, size, priority, added_at, completed_segments)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                item.tth,
                item.target_path,
                item.temp_path,
                item.size as i64,
                item.priority,
                item.added_at,
                item.completed_segments
            ],
        )?;
        Ok(())
    }

    pub fn upsert_queue_item(&self, item: &QueueItemRecord) -> Result<(), StorageError> {
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO queue_items(tth, target_path, temp_path, size, priority, added_at, completed_segments)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(tth) DO UPDATE SET
               target_path = excluded.target_path,
               temp_path = excluded.temp_path,
               size = excluded.size,
               priority = excluded.priority,
               completed_segments = excluded.completed_segments",
            params![
                item.tth,
                item.target_path,
                item.temp_path,
                item.size as i64,
                item.priority,
                item.added_at,
                item.completed_segments
            ],
        )?;
        Ok(())
    }

    pub fn add_queue_source(&self, src: &QueueSourceRecord) -> Result<(), StorageError> {
        let conn = self.conn.lock();
        conn.execute(
            "INSERT OR IGNORE INTO queue_sources(tth, cid, nick, hub_url) SELECT ?1, ?2, ?3, ?4 WHERE EXISTS (SELECT 1 FROM queue_items WHERE tth = ?1)",
            params![src.tth, src.cid, src.nick, src.hub_url],
        )?;
        Ok(())
    }

    pub fn queue_item_enabled(&self, tth: &str) -> Result<bool, StorageError> {
        let conn = self.conn.lock();
        Ok(conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM queue_items WHERE tth = ?1 AND priority > 0)",
            params![tth],
            |row| row.get(0),
        )?)
    }

    pub fn list_queue_sources(&self, tth: &str) -> Result<Vec<QueueSourceRecord>, StorageError> {
        let conn = self.conn.lock();
        let mut stmt = conn
            .prepare("SELECT cid, nick, hub_url FROM queue_sources WHERE tth = ?1 ORDER BY nick")?;
        let rows = stmt.query_map(params![tth], |row| {
            Ok(QueueSourceRecord {
                tth: tth.to_owned(),
                cid: row.get(0)?,
                nick: row.get(1)?,
                hub_url: row.get(2)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn finish_queue_download(
        &self,
        staged: &std::path::Path,
        item: &QueueItemRecord,
        finished: &FinishedTransfer,
    ) -> Result<(), StorageError> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        let remaining = tx.execute(
            "DELETE FROM queue_items WHERE tth = ?1 AND target_path = ?2 AND priority > 0",
            params![item.tth, item.target_path],
        )?;
        if remaining == 0 {
            return Err(StorageError::Io(std::io::Error::other(
                "Download removed or paused",
            )));
        }
        tx.execute(
            "INSERT INTO finished_transfers(direction, tth, path, size, peer_nick, hub_url, finished_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![finished.direction, finished.tth, finished.path, finished.size as i64,
                finished.peer_nick, finished.hub_url, finished.finished_at],
        )?;
        std::fs::hard_link(staged, &item.target_path)?;
        if let Err(error) = tx.commit() {
            let _ = std::fs::remove_file(&item.target_path);
            return Err(error.into());
        }
        Ok(())
    }

    pub fn list_queue_items(&self) -> Result<Vec<QueueItemRecord>, StorageError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare_cached(
            "SELECT tth, target_path, temp_path, size, priority, added_at, completed_segments
             FROM queue_items ORDER BY priority DESC, added_at ASC",
        )?;
        let rows = stmt
            .query_map([], |r| {
                Ok(QueueItemRecord {
                    tth: r.get(0)?,
                    target_path: r.get(1)?,
                    temp_path: r.get(2)?,
                    size: r.get::<_, i64>(3)? as u64,
                    priority: r.get(4)?,
                    added_at: r.get(5)?,
                    completed_segments: r.get(6)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn remove_queue_item(&self, tth: &str) -> Result<usize, StorageError> {
        let conn = self.conn.lock();
        let removed = conn.execute("DELETE FROM queue_items WHERE tth = ?1", params![tth])?;
        Ok(removed)
    }

    pub fn record_chat_history(
        &self,
        hub: &str,
        message: &ChatHistoryRecord,
    ) -> Result<(), StorageError> {
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO chat_history(hub_url, sender, recipient, message, timestamp, private, outgoing)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![hub, message.from, message.to, message.text, message.timestamp, message.private, message.outgoing],
        )?;
        conn.execute(
            "DELETE FROM chat_history WHERE hub_url = ?1 AND private = ?2 AND id < (
                SELECT id FROM chat_history WHERE hub_url = ?1 AND private = ?2 ORDER BY id DESC LIMIT 1 OFFSET 1999
            )",
            params![hub, message.private],
        )?;
        Ok(())
    }

    pub fn chat_history(
        &self,
        hub: &str,
        public: bool,
        private: bool,
    ) -> Result<Vec<ChatHistoryRecord>, StorageError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare(
            "SELECT sender, recipient, message, timestamp, private, outgoing FROM chat_history
             WHERE hub_url = ?1 AND ((private = 0 AND ?2) OR (private = 1 AND ?3))
             ORDER BY id ASC",
        )?;
        let rows = stmt.query_map(params![hub, public, private], |row| {
            Ok(ChatHistoryRecord {
                from: row.get(0)?,
                to: row.get(1)?,
                text: row.get(2)?,
                timestamp: row.get(3)?,
                private: row.get(4)?,
                outgoing: row.get(5)?,
            })
        })?;
        Ok(rows.collect::<Result<Vec<_>, _>>()?)
    }

    pub fn record_finished_transfer(&self, ft: &FinishedTransfer) -> Result<(), StorageError> {
        let conn = self.conn.lock();
        conn.execute(
            "INSERT INTO finished_transfers(direction, tth, path, size, peer_nick, hub_url, finished_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![
                ft.direction,
                ft.tth,
                ft.path,
                ft.size as i64,
                ft.peer_nick,
                ft.hub_url,
                ft.finished_at
            ],
        )?;
        Ok(())
    }

    pub fn list_finished_transfers(
        &self,
        limit: usize,
    ) -> Result<Vec<FinishedTransfer>, StorageError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare_cached(
            "SELECT id, direction, tth, path, size, peer_nick, hub_url, finished_at
             FROM finished_transfers ORDER BY finished_at DESC LIMIT ?1",
        )?;
        let rows = stmt
            .query_map(params![limit as i64], |r| {
                Ok(FinishedTransfer {
                    id: r.get(0)?,
                    direction: r.get(1)?,
                    tth: r.get(2)?,
                    path: r.get(3)?,
                    size: r.get::<_, i64>(4)? as u64,
                    peer_nick: r.get(5)?,
                    hub_url: r.get(6)?,
                    finished_at: r.get(7)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    }

    pub fn save_dht_nodes(&self, nodes: &[DhtNode]) -> Result<(), StorageError> {
        let mut conn = self.conn.lock();
        let tx = conn.transaction()?;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO dht_nodes(cid, ip, port, udp_key, last_seen)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(cid) DO UPDATE SET
                   ip = excluded.ip,
                   port = excluded.port,
                   udp_key = COALESCE(excluded.udp_key, dht_nodes.udp_key),
                   last_seen = excluded.last_seen",
            )?;
            for n in nodes {
                stmt.execute(params![
                    n.cid.to_base32(),
                    n.ip,
                    n.port as i64,
                    n.udp_key.map(|k| k.to_base32()),
                    n.last_seen as i64
                ])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn load_dht_nodes(&self, limit: usize) -> Result<Vec<DhtNode>, StorageError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare_cached(
            "SELECT cid, ip, port, udp_key, last_seen FROM dht_nodes ORDER BY last_seen DESC LIMIT ?1",
        )?;
        let rows = stmt
            .query_map(params![limit as i64], |r| {
                let cid_s: String = r.get(0)?;
                let ip: String = r.get(1)?;
                let port: i64 = r.get(2)?;
                let uk_s: Option<String> = r.get(3)?;
                let last_seen: i64 = r.get(4)?;
                Ok((cid_s, ip, port, uk_s, last_seen))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let mut out = Vec::new();
        for (cid_s, ip, port, uk_s, last_seen) in rows {
            if let Ok(cid) = dc_proto::Cid::from_str(&cid_s) {
                out.push(DhtNode {
                    cid,
                    ip,
                    port: port as u16,
                    udp_key: uk_s.and_then(|s| dc_proto::Cid::from_str(&s).ok()),
                    verified: false,
                    last_seen: last_seen.max(0) as u64,
                });
            }
        }
        Ok(out)
    }

    pub fn all_tths(&self) -> Result<Vec<TthValue>, StorageError> {
        let conn = self.conn.lock();
        let mut stmt = conn.prepare_cached("SELECT DISTINCT tth FROM hashed_files")?;
        let rows = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows
            .into_iter()
            .filter_map(|s| TthValue::from_str(&s).ok())
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hashstore_batch_and_queue_roundtrip() {
        let store = Storage::open_in_memory().unwrap();
        let rec = HashedFileRecord {
            path: "/tmp/nonexistent-file-for-test.bin".into(),
            size: 4096,
            mtime_sec: 123456,
            tth: "LWPNACQDBZRYXW3VHJVCJ64QBZNGHOHHHZWCLNQ".into(),
            block_size: 1024,
            leaves: vec![1, 2, 3],
        };
        store
            .upsert_hashed_files_batch(std::slice::from_ref(&rec))
            .unwrap();
        assert_eq!(store.lookup_by_path(&rec.path).unwrap().unwrap().size, 4096);
        assert_eq!(store.lookup_by_tth(&rec.tth).unwrap().len(), 1);
        assert_eq!(store.share_stats().unwrap(), (1, 4096));
        assert_eq!(store.verify_and_prune().unwrap(), 1);
        assert_eq!(store.share_stats().unwrap(), (0, 0));

        store
            .upsert_queue_item(&QueueItemRecord {
                tth: rec.tth.clone(),
                target_path: "/tmp/out.bin".into(),
                temp_path: "/tmp/out.bin.dctmp".into(),
                size: 4096,
                priority: 5,
                added_at: 100,
                completed_segments: vec![],
            })
            .unwrap();
        assert_eq!(store.list_queue_items().unwrap().len(), 1);
        store.remove_queue_item(&rec.tth).unwrap();
        assert!(store.list_queue_items().unwrap().is_empty());
    }
}

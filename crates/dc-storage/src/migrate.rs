//! Non-destructive migrator importing legacy EiskaltDC++ / DC++ XML files into Rust TOML + SQLite.

use crate::config::{AppConfig, FavoriteHub, FavoriteUser, FavoritesFile};
use crate::db::{QueueItemRecord, Storage};
use crate::StorageError;
use chrono::Utc;
use quick_xml::events::Event;
use quick_xml::Reader;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MigrationReport {
    pub settings_imported: bool,
    pub share_dirs_imported: usize,
    pub favorite_hubs_imported: usize,
    pub favorite_users_imported: usize,
    pub queue_items_imported: usize,
}

/// Imports legacy `DCPlusPlus.xml`, `Favorites.xml`, and `Queue.xml` without modifying or deleting them.
pub fn import_legacy_xml(
    legacy_dir: &Path,
    config: &mut AppConfig,
    favorites: &mut FavoritesFile,
    storage: &Storage,
) -> Result<MigrationReport, StorageError> {
    let mut report = MigrationReport::default();

    let dcpp_xml = legacy_dir.join("DCPlusPlus.xml");
    if dcpp_xml.exists() {
        let content = std::fs::read_to_string(&dcpp_xml)?;
        let shares = parse_dcpp_settings(&content, config);
        for (vname, rpath) in shares {
            if storage.add_share_root("default", &vname, &rpath).is_ok() {
                report.share_dirs_imported += 1;
            }
        }
        report.settings_imported = true;
    }

    let fav_xml = legacy_dir.join("Favorites.xml");
    if fav_xml.exists() {
        let content = std::fs::read_to_string(&fav_xml)?;
        let (hubs, users) = parse_favorites(&content);
        for h in hubs {
            if !favorites.hubs.iter().any(|e| e.address == h.address) {
                favorites.hubs.push(h);
                report.favorite_hubs_imported += 1;
            }
        }
        for u in users {
            if !favorites
                .users
                .iter()
                .any(|e| e.cid == u.cid && !u.cid.is_empty())
            {
                favorites.users.push(u);
                report.favorite_users_imported += 1;
            }
        }
    }

    let queue_xml = legacy_dir.join("Queue.xml");
    if queue_xml.exists() {
        let content = std::fs::read_to_string(&queue_xml)?;
        let items = parse_queue(&content);
        for item in items {
            if storage.upsert_queue_item(&item).is_ok() {
                report.queue_items_imported += 1;
            }
        }
    }

    Ok(report)
}

fn parse_dcpp_settings(xml: &str, cfg: &mut AppConfig) -> Vec<(String, String)> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut current_tag = String::new();
    let mut shares = Vec::new();

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) => {
                current_tag = String::from_utf8_lossy(e.name().as_ref()).into_owned();
                if current_tag == "Directory" {
                    let mut vname = String::new();
                    for attr in e.attributes().flatten() {
                        if attr.key.as_ref() == b"Virtual" {
                            vname = attr.unescape_value().unwrap_or_default().into_owned();
                        }
                    }
                    if let Ok(Event::Text(t)) = reader.read_event() {
                        let rpath = t.unescape().unwrap_or_default().into_owned();
                        if !rpath.is_empty() {
                            if vname.is_empty() {
                                vname = Path::new(&rpath)
                                    .file_name()
                                    .map(|n| n.to_string_lossy().into_owned())
                                    .unwrap_or_else(|| "Share".into());
                            }
                            shares.push((vname, rpath));
                        }
                    }
                }
            }
            Ok(Event::Text(t)) => {
                let val = t.unescape().unwrap_or_default().into_owned();
                match current_tag.as_str() {
                    "Nick" if !val.is_empty() => cfg.nick = val,
                    "Description" => cfg.description = val,
                    "Email" => cfg.email = val,
                    "UploadSpeed" if !val.is_empty() => cfg.upload_speed = val,
                    "PrivateID" if val.len() == 39 => cfg.pid = val,
                    "Slots" => {
                        if let Ok(v) = val.parse() {
                            cfg.slots = v;
                        }
                    }
                    "TCPPort" | "InPort" => {
                        if let Ok(v) = val.parse() {
                            cfg.tcp_port = v;
                        }
                    }
                    "UDPPort" => {
                        if let Ok(v) = val.parse() {
                            cfg.udp_port = v;
                        }
                    }
                    "TLSPort" => {
                        if let Ok(v) = val.parse() {
                            cfg.tls_port = v;
                        }
                    }
                    "DownloadDirectory" if !val.is_empty() => cfg.download_dir = val,
                    "TempDownloadDirectory" if !val.is_empty() => cfg.incomplete_dir = val,
                    _ => {}
                }
            }
            Ok(Event::End(_)) => current_tag.clear(),
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    shares
}

fn parse_favorites(xml: &str) -> (Vec<FavoriteHub>, Vec<FavoriteUser>) {
    let mut reader = Reader::from_str(xml);
    let mut hubs = Vec::new();
    let mut users = Vec::new();
    loop {
        match reader.read_event() {
            Ok(Event::Empty(e)) | Ok(Event::Start(e)) => {
                if e.name().as_ref() == b"Hub" {
                    let mut hub = FavoriteHub::default();
                    for attr in e.attributes().flatten() {
                        let v = attr.unescape_value().unwrap_or_default();
                        match attr.key.as_ref() {
                            b"Name" => hub.name = v.into_owned(),
                            b"Server" => hub.address = v.into_owned(),
                            b"Description" => hub.description = v.into_owned(),
                            b"Nick" => hub.nick = v.into_owned(),
                            b"Password" => hub.password = v.into_owned(),
                            b"UserDescription" => hub.user_description = v.into_owned(),
                            b"Encoding" => hub.encoding = v.into_owned(),
                            b"Connect" => hub.auto_connect = v == "1",
                            _ => {}
                        }
                    }
                    if !hub.address.is_empty() {
                        hubs.push(hub);
                    }
                } else if e.name().as_ref() == b"User" {
                    let mut user = FavoriteUser::default();
                    for attr in e.attributes().flatten() {
                        let v = attr.unescape_value().unwrap_or_default();
                        match attr.key.as_ref() {
                            b"CID" => user.cid = v.into_owned(),
                            b"Nick" => user.nick = v.into_owned(),
                            b"URL" => user.hub_url = v.into_owned(),
                            b"GrantSlot" => user.grant_slot = v == "1",
                            b"UserDescription" => user.description = v.into_owned(),
                            _ => {}
                        }
                    }
                    if !user.nick.is_empty() || !user.cid.is_empty() {
                        users.push(user);
                    }
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    (hubs, users)
}

fn parse_queue(xml: &str) -> Vec<QueueItemRecord> {
    let mut reader = Reader::from_str(xml);
    let mut items = Vec::new();
    let now = Utc::now().timestamp();
    loop {
        match reader.read_event() {
            Ok(Event::Empty(e)) | Ok(Event::Start(e)) if e.name().as_ref() == b"Download" => {
                let mut tth = String::new();
                let mut target = String::new();
                let mut temp = String::new();
                let mut size = 0u64;
                let mut priority = 3i32;
                for attr in e.attributes().flatten() {
                    let v = attr.unescape_value().unwrap_or_default();
                    match attr.key.as_ref() {
                        b"TTH" => tth = v.into_owned(),
                        b"Target" => target = v.into_owned(),
                        b"TempTarget" => temp = v.into_owned(),
                        b"Size" => size = v.parse().unwrap_or(0),
                        b"Priority" => priority = v.parse().unwrap_or(3),
                        _ => {}
                    }
                }
                if !tth.is_empty() && !target.is_empty() {
                    if temp.is_empty() {
                        temp = format!("{target}.dctmp");
                    }
                    items.push(QueueItemRecord {
                        tth,
                        target_path: target,
                        temp_path: temp,
                        size,
                        priority,
                        added_at: now,
                        completed_segments: Vec::new(),
                    });
                }
            }
            Ok(Event::Eof) | Err(_) => break,
            _ => {}
        }
    }
    items
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    #[test]
    fn imports_legacy_xml_without_deleting_originals() {
        let dir = TempDir::new().unwrap();
        std::fs::write(
            dir.path().join("DCPlusPlus.xml"),
            r#"<DCPlusPlus><Settings><Nick>LegacyNick</Nick><Slots>7</Slots><TCPPort>4123</TCPPort></Settings><Share><Directory Virtual="Docs">/tmp/docs</Directory></Share></DCPlusPlus>"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("Favorites.xml"),
            r#"<Favorites><Hubs><Hub Name="TestHub" Server="adcs://hub.example.org:16591" Connect="1" Encoding="UTF-8"/></Hubs></Favorites>"#,
        )
        .unwrap();
        std::fs::write(
            dir.path().join("Queue.xml"),
            r#"<Downloads><Download Target="/tmp/a.iso" Size="1024" TTH="LWPNACQDBZRYXW3VHJVCJ64QBZNGHOHHHZWCLNQ" Priority="5"/></Downloads>"#,
        )
        .unwrap();

        let mut cfg = AppConfig::default();
        let mut favs = FavoritesFile::default();
        let store = Storage::open_in_memory().unwrap();
        let rep = import_legacy_xml(dir.path(), &mut cfg, &mut favs, &store).unwrap();

        assert!(rep.settings_imported);
        assert_eq!(cfg.nick, "LegacyNick");
        assert_eq!(cfg.slots, 7);
        assert_eq!(cfg.tcp_port, 4123);
        assert_eq!(rep.share_dirs_imported, 1);
        assert_eq!(rep.favorite_hubs_imported, 1);
        assert_eq!(rep.queue_items_imported, 1);
        // Originals preserved
        assert!(dir.path().join("DCPlusPlus.xml").exists());
    }
}

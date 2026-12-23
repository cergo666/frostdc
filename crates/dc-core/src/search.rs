//! Unified search types (hub `RES`/`$SR`, `SUDP`, DHT) and `AdlSearch` regex rules.

use dc_storage::FileEntry;
use regex::Regex;
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum SearchFileType {
    #[default]
    Any = 0,
    Audio = 1,
    Compressed = 2,
    Document = 3,
    Executable = 4,
    Picture = 5,
    Video = 6,
    Directory = 7,
    Tth = 8,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SearchQuery {
    pub text: String,
    pub tth: Option<String>,
    pub file_type: SearchFileType,
    pub min_size: Option<u64>,
    pub max_size: Option<u64>,
    pub only_free_slots: bool,
    pub token: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchResultItem {
    pub nick: String,
    pub cid: String,
    pub hub_url: String,
    pub file_path: String,
    pub file_name: String,
    pub size: u64,
    pub is_dir: bool,
    pub tth: Option<String>,
    pub free_slots: u32,
    pub total_slots: u32,
    pub source_kind: String, // "Hub", "SUDP", "DHT"
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AdlSearchRule {
    pub name: String,
    pub pattern: String,
    pub is_regex: bool,
    pub min_size: Option<u64>,
    pub max_size: Option<u64>,
    pub target_folder: String,
    pub enabled: bool,
}

impl AdlSearchRule {
    pub fn matches(&self, file: &FileEntry) -> bool {
        if !self.enabled {
            return false;
        }
        if let Some(min) = self.min_size {
            if file.size < min {
                return false;
            }
        }
        if let Some(max) = self.max_size {
            if file.size > max {
                return false;
            }
        }
        if self.is_regex {
            Regex::new(&self.pattern)
                .map(|re| re.is_match(&file.name))
                .unwrap_or(false)
        } else {
            file.name
                .to_ascii_lowercase()
                .contains(&self.pattern.to_ascii_lowercase())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adl_search_regex_and_size() {
        let rule = AdlSearchRule {
            name: "FLAC albums".into(),
            pattern: r"\.flac$".into(),
            is_regex: true,
            min_size: Some(1000),
            max_size: None,
            target_folder: "Music".into(),
            enabled: true,
        };
        assert!(rule.matches(&FileEntry {
            name: "01 - Intro.flac".into(),
            size: 5000,
            tth: String::new(),
            timestamp: None,
        }));
        assert!(!rule.matches(&FileEntry {
            name: "cover.jpg".into(),
            size: 5000,
            tth: String::new(),
            timestamp: None,
        }));
    }
}

//! Unified search types (hub `RES`/`$SR`, `SUDP`, DHT) and `AdlSearch` regex rules.

use dc_storage::{AdlRuleRecord, DirectoryNode, FileEntry};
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
                .to_lowercase()
                .contains(&self.pattern.to_lowercase())
        }
    }
}

/// Applies enabled `AdlRuleRecord`s to a filelist tree, appending a virtual `«ADL Search»` folder
/// with matching files grouped by target folder.
pub fn apply_adl_rules(tree: &DirectoryNode, rules: &[AdlRuleRecord]) -> DirectoryNode {
    let active: Vec<AdlSearchRule> = rules
        .iter()
        .filter(|r| r.enabled && !r.pattern.trim().is_empty())
        .map(|r| AdlSearchRule {
            name: r.name.clone(),
            pattern: r.pattern.clone(),
            is_regex: r.is_regex,
            min_size: r.min_size,
            max_size: r.max_size,
            target_folder: if r.target_folder.trim().is_empty() {
                if r.name.trim().is_empty() {
                    r.pattern.clone()
                } else {
                    r.name.clone()
                }
            } else {
                r.target_folder.clone()
            },
            enabled: true,
        })
        .collect();
    if active.is_empty() {
        return tree.clone();
    }

    let mut out = tree.clone();
    let mut adl_root = DirectoryNode::new("«ADL Search»");
    fn visit(
        node: &DirectoryNode,
        active: &[AdlSearchRule],
        adl_root: &mut DirectoryNode,
    ) {
        for file in &node.files {
            for rule in active {
                if rule.matches(file) {
                    let folder = if let Some(existing) = adl_root
                        .dirs
                        .iter_mut()
                        .find(|d| d.name == rule.target_folder)
                    {
                        existing
                    } else {
                        adl_root.dirs.push(DirectoryNode::new(&rule.target_folder));
                        adl_root.dirs.last_mut().expect("just pushed")
                    };
                    if folder.files.len() < 1000 {
                        folder.files.push(file.clone());
                    }
                }
            }
        }
        for sub in &node.dirs {
            visit(sub, active, adl_root);
        }
    }
    visit(tree, &active, &mut adl_root);
    if !adl_root.dirs.is_empty() {
        out.dirs.insert(0, adl_root);
    }
    out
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

        let mut root = DirectoryNode::new("/");
        let mut sub = DirectoryNode::new("Album");
        sub.files.push(FileEntry {
            name: "01 - Intro.flac".into(),
            size: 5000,
            tth: "TTH1".into(),
            timestamp: None,
        });
        root.dirs.push(sub);
        let applied = apply_adl_rules(
            &root,
            &[AdlRuleRecord {
                name: "FLAC".into(),
                pattern: r"\.flac$".into(),
                is_regex: true,
                min_size: None,
                max_size: None,
                target_folder: "Lossless".into(),
                enabled: true,
            }],
        );
        assert_eq!(applied.dirs[0].name, "«ADL Search»");
        assert_eq!(applied.dirs[0].dirs[0].name, "Lossless");
        assert_eq!(applied.dirs[0].dirs[0].files[0].name, "01 - Intro.flac");
    }
}

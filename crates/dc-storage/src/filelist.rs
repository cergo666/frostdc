//! Streaming XML `<FileListing>` writer & reader supporting `.xml`, `.xml.bz2`, and `.xml.zst` (`ZST1`).

use crate::StorageError;
use bzip2::read::BzDecoder;
use bzip2::write::BzEncoder;
use bzip2::Compression as BzCompression;
use quick_xml::events::{BytesEnd, BytesStart, Event};
use quick_xml::{Reader, Writer};
use serde::{Deserialize, Serialize};
use std::io::{Cursor, Read, Write};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum FileListFormat {
    Xml,
    Bz2,
    Zstd,
}

impl FileListFormat {
    pub fn from_extension(name: &str) -> Self {
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".zst") || lower.ends_with(".zstd") {
            Self::Zstd
        } else if lower.ends_with(".bz2") {
            Self::Bz2
        } else {
            Self::Xml
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileEntry {
    pub name: String,
    pub size: u64,
    pub tth: String,
    pub timestamp: Option<i64>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectoryNode {
    pub name: String,
    pub timestamp: Option<i64>,
    pub dirs: Vec<DirectoryNode>,
    pub files: Vec<FileEntry>,
}

impl DirectoryNode {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            timestamp: None,
            dirs: Vec::new(),
            files: Vec::new(),
        }
    }

    pub fn total_size(&self) -> u64 {
        let files_sum: u64 = self.files.iter().map(|f| f.size).sum();
        let dirs_sum: u64 = self.dirs.iter().map(|d| d.total_size()).sum();
        files_sum + dirs_sum
    }

    pub fn total_files(&self) -> usize {
        self.files.len() + self.dirs.iter().map(|d| d.total_files()).sum::<usize>()
    }

    pub fn encode(&self, cid: &str, format: FileListFormat) -> Result<Vec<u8>, StorageError> {
        let mut xml_buf = Vec::new();
        let mut writer = Writer::new(Cursor::new(&mut xml_buf));
        let mut root = BytesStart::new("FileListing");
        root.push_attribute(("Version", "1"));
        root.push_attribute(("CID", cid));
        root.push_attribute(("Base", "/"));
        root.push_attribute(("Generator", "FrostDC 0.1.0"));
        writer
            .write_event(Event::Start(root))
            .map_err(|e| StorageError::Xml(e.to_string()))?;

        write_dir_contents(&mut writer, self)?;

        writer
            .write_event(Event::End(BytesEnd::new("FileListing")))
            .map_err(|e| StorageError::Xml(e.to_string()))?;

        match format {
            FileListFormat::Xml => Ok(xml_buf),
            FileListFormat::Bz2 => {
                let mut enc = BzEncoder::new(Vec::new(), BzCompression::default());
                enc.write_all(&xml_buf)?;
                Ok(enc.finish()?)
            }
            FileListFormat::Zstd => Ok(zstd::encode_all(Cursor::new(&xml_buf), 3)?),
        }
    }

    pub fn decode(data: &[u8], format: FileListFormat) -> Result<Self, StorageError> {
        const MAX_XML_BYTES: usize = 256 * 1024 * 1024;
        let mut xml_bytes = Vec::new();
        let limit = MAX_XML_BYTES as u64 + 1;
        match format {
            FileListFormat::Xml if data.len() > MAX_XML_BYTES => {
                return Err(StorageError::Xml("filelist exceeds XML size limit".into()))
            }
            FileListFormat::Xml => xml_bytes.extend_from_slice(data),
            FileListFormat::Bz2 => {
                BzDecoder::new(data)
                    .take(limit)
                    .read_to_end(&mut xml_bytes)?;
            }
            FileListFormat::Zstd => {
                zstd::stream::read::Decoder::new(Cursor::new(data))?
                    .take(limit)
                    .read_to_end(&mut xml_bytes)?;
            }
        }
        if xml_bytes.len() > MAX_XML_BYTES {
            return Err(StorageError::Xml("filelist exceeds XML size limit".into()));
        }
        let xml = String::from_utf8_lossy(&xml_bytes);
        parse_filelist_xml(&xml)
    }
}

fn write_dir_contents(
    writer: &mut Writer<Cursor<&mut Vec<u8>>>,
    dir: &DirectoryNode,
) -> Result<(), StorageError> {
    for sub in &dir.dirs {
        let mut elem = BytesStart::new("Directory");
        elem.push_attribute(("Name", sub.name.as_str()));
        if let Some(ts) = sub.timestamp {
            let ts_s = ts.to_string();
            elem.push_attribute(("TS", ts_s.as_str()));
        }
        writer
            .write_event(Event::Start(elem))
            .map_err(|e| StorageError::Xml(e.to_string()))?;
        write_dir_contents(writer, sub)?;
        writer
            .write_event(Event::End(BytesEnd::new("Directory")))
            .map_err(|e| StorageError::Xml(e.to_string()))?;
    }
    for file in &dir.files {
        let mut elem = BytesStart::new("File");
        elem.push_attribute(("Name", file.name.as_str()));
        let sz_s = file.size.to_string();
        elem.push_attribute(("Size", sz_s.as_str()));
        elem.push_attribute(("TTH", file.tth.as_str()));
        if let Some(ts) = file.timestamp {
            let ts_s = ts.to_string();
            elem.push_attribute(("TS", ts_s.as_str()));
        }
        writer
            .write_event(Event::Empty(elem))
            .map_err(|e| StorageError::Xml(e.to_string()))?;
    }
    Ok(())
}

fn parse_filelist_xml(xml: &str) -> Result<DirectoryNode, StorageError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut stack: Vec<DirectoryNode> = vec![DirectoryNode::new("/")];

    loop {
        match reader.read_event() {
            Ok(Event::Start(e)) if e.name().as_ref() == b"Directory" => {
                let mut node = DirectoryNode::new("");
                for attr in e.attributes().flatten() {
                    let v = attr.unescape_value().unwrap_or_default();
                    match attr.key.as_ref() {
                        b"Name" => node.name = v.into_owned(),
                        b"TS" => node.timestamp = v.parse::<i64>().ok(),
                        _ => {}
                    }
                }
                if stack.len() >= 128 {
                    return Err(StorageError::Xml(
                        "filelist directory nesting exceeds limit".into(),
                    ));
                }
                stack.push(node);
            }
            Ok(Event::Empty(e)) if e.name().as_ref() == b"Directory" => {
                let mut node = DirectoryNode::new("");
                for attr in e.attributes().flatten() {
                    let v = attr.unescape_value().unwrap_or_default();
                    match attr.key.as_ref() {
                        b"Name" => node.name = v.into_owned(),
                        b"TS" => node.timestamp = v.parse::<i64>().ok(),
                        _ => {}
                    }
                }
                if let Some(parent) = stack.last_mut() {
                    parent.dirs.push(node);
                }
            }
            Ok(Event::End(e)) if e.name().as_ref() == b"Directory" => {
                if stack.len() > 1 {
                    let finished = stack.pop().unwrap();
                    if let Some(parent) = stack.last_mut() {
                        parent.dirs.push(finished);
                    }
                }
            }
            Ok(Event::Empty(e)) if e.name().as_ref() == b"File" => {
                let mut entry = FileEntry::default();
                for attr in e.attributes().flatten() {
                    let v = attr.unescape_value().unwrap_or_default();
                    match attr.key.as_ref() {
                        b"Name" => entry.name = v.into_owned(),
                        b"Size" => entry.size = v.parse::<u64>().unwrap_or(0),
                        b"TTH" => entry.tth = v.into_owned(),
                        b"TS" => entry.timestamp = v.parse::<i64>().ok(),
                        _ => {}
                    }
                }
                if let Some(parent) = stack.last_mut() {
                    parent.files.push(entry);
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(StorageError::Xml(e.to_string())),
            _ => {}
        }
    }

    Ok(stack.pop().unwrap_or_else(|| DirectoryNode::new("/")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filelist_bz2_and_zstd_roundtrip() {
        let mut root = DirectoryNode::new("/");
        let mut music = DirectoryNode::new("Music");
        music.timestamp = Some(1700000000);
        music.files.push(FileEntry {
            name: "track.flac".into(),
            size: 30_000_000,
            tth: "LWPNACQDBZRYXW3VHJVCJ64QBZNGHOHHHZWCLNQ".into(),
            timestamp: Some(1700000001),
        });
        root.dirs.push(music);

        for fmt in [
            FileListFormat::Xml,
            FileListFormat::Bz2,
            FileListFormat::Zstd,
        ] {
            let encoded = root.encode("TESTCID", fmt).unwrap();
            let decoded = DirectoryNode::decode(&encoded, fmt).unwrap();
            assert_eq!(decoded, root);
        }
        assert_eq!(root.total_size(), 30_000_000);
        assert_eq!(root.total_files(), 1);
    }
}

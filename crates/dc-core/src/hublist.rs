//! Parallel multi-source public hublist downloader (`.xml`, `.xml.bz2`, `.xml.gz`, `.xml.zst`)
//! with automatic deduplication by normalized hub address.

use crate::CoreError;
use bzip2::read::BzDecoder;
use flate2::read::GzDecoder;
use futures::future::join_all;
use quick_xml::events::Event;
use quick_xml::Reader;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{Cursor, Read};
use std::time::Duration;

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublicHubEntry {
    pub name: String,
    pub address: String,
    pub description: String,
    pub users: u64,
    pub shared_bytes: u64,
    pub min_share: u64,
    pub min_slots: u32,
    pub country: String,
    pub reliability: String,
    pub source_url: String,
    #[serde(default)]
    pub image_url: String,
}

/// Fetches all configured hublist URLs in parallel, decompresses, parses, and deduplicates them.
pub async fn fetch_hublists(urls: &[String]) -> (Vec<PublicHubEntry>, Vec<String>) {
    let client = match reqwest::Client::builder()
        .user_agent("FrostDC/0.1.0")
        .timeout(Duration::from_secs(15))
        .build()
    {
        Ok(c) => c,
        Err(e) => return (Vec::new(), vec![e.to_string()]),
    };

    let futs = urls.iter().map(|url| {
        let client = client.clone();
        let url = url.clone();
        async move {
            let res = client
                .get(&url)
                .send()
                .await
                .map_err(|e| format!("{url}: {e}"))?;
            if !res.status().is_success() {
                return Err(format!("{url}: HTTP {}", res.status()));
            }
            let bytes = res.bytes().await.map_err(|e| format!("{url}: {e}"))?;
            let xml = decompress_hublist(&url, &bytes).map_err(|e| format!("{url}: {e}"))?;
            let entries = parse_hublist_xml(&xml, &url).map_err(|e| format!("{url}: {e}"))?;
            Ok::<_, String>(entries)
        }
    });

    let results = join_all(futs).await;
    let mut map: HashMap<String, PublicHubEntry> = HashMap::new();
    let mut errors = Vec::new();

    for res in results {
        match res {
            Ok(entries) => {
                for entry in entries {
                    let key = entry.address.trim().to_ascii_lowercase();
                    if key.is_empty() {
                        continue;
                    }
                    map.entry(key)
                        .and_modify(|existing| {
                            if entry.users > existing.users {
                                *existing = entry.clone();
                            }
                        })
                        .or_insert(entry);
                }
            }
            Err(e) => errors.push(e),
        }
    }

    let mut out: Vec<PublicHubEntry> = map.into_values().collect();
    out.sort_by(|a, b| b.users.cmp(&a.users).then_with(|| a.name.cmp(&b.name)));
    (out, errors)
}

fn decompress_hublist(url: &str, bytes: &[u8]) -> Result<String, CoreError> {
    let lower = url.to_ascii_lowercase();
    let decoded = if lower.contains(".bz2") || bytes.starts_with(b"BZh") {
        let mut dec = BzDecoder::new(bytes);
        let mut out = Vec::new();
        dec.read_to_end(&mut out)?;
        out
    } else if lower.contains(".gz") || bytes.starts_with(&[0x1f, 0x8b]) {
        let mut dec = GzDecoder::new(bytes);
        let mut out = Vec::new();
        dec.read_to_end(&mut out)?;
        out
    } else if lower.contains(".zst") || bytes.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) {
        zstd::decode_all(Cursor::new(bytes))?
    } else {
        bytes.to_vec()
    };
    Ok(String::from_utf8_lossy(&decoded).into_owned())
}

pub fn parse_hublist_xml(xml: &str, source_url: &str) -> Result<Vec<PublicHubEntry>, CoreError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut out = Vec::new();

    loop {
        match reader.read_event() {
            Ok(Event::Empty(e)) | Ok(Event::Start(e)) if e.name().as_ref() == b"Hub" => {
                let mut hub = PublicHubEntry {
                    source_url: source_url.to_string(),
                    ..Default::default()
                };
                for attr in e.attributes().flatten() {
                    let v = attr.unescape_value().unwrap_or_default();
                    match attr.key.as_ref() {
                        b"Icon" | b"Logo" | b"Image" if hub.image_url.is_empty() => {
                            hub.image_url = v.into_owned()
                        }
                        b"Name" => hub.name = v.into_owned(),
                        b"Address" => hub.address = v.into_owned(),
                        b"Description" => hub.description = v.into_owned(),
                        b"Users" => hub.users = v.parse().unwrap_or(0),
                        b"Shared" => hub.shared_bytes = v.parse().unwrap_or(0),
                        b"Minshare" => hub.min_share = v.parse().unwrap_or(0),
                        b"Minslots" => hub.min_slots = v.parse().unwrap_or(0),
                        b"Country" => hub.country = v.into_owned(),
                        b"Reliability" => hub.reliability = v.into_owned(),
                        _ => {}
                    }
                }
                if !hub.address.is_empty() {
                    out.push(hub);
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(CoreError::Hublist(e.to_string())),
            _ => {}
        }
    }

    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_standard_hublist_xml() {
        let xml = r#"<Hublist Name="Test"><Hubs><Hub Name="Demo Hub" Address="adcs://demo.example:16591" Description="Hello" Users="42" Shared="100000" Country="DE"/></Hubs></Hublist>"#;
        let hubs = parse_hublist_xml(xml, "https://example.org/hublist.xml").unwrap();
        assert_eq!(hubs.len(), 1);
        assert_eq!(hubs[0].name, "Demo Hub");
        assert_eq!(hubs[0].users, 42);
        assert_eq!(hubs[0].country, "DE");
    }
}

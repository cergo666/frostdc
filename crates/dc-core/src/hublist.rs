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
    #[serde(default)]
    pub software: String,
    #[serde(default)]
    pub max_users: u64,
    #[serde(default)]
    pub bots: u32,
    #[serde(default)]
    pub operators: u32,
    #[serde(default)]
    pub encoding: String,
    #[serde(default)]
    pub failover_addresses: Vec<String>,
    #[serde(default)]
    pub secure_address: String,
}

#[derive(Deserialize)]
struct JsonHublist {
    hublist: Vec<JsonHub>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct JsonHub {
    name: String,
    address: String,
    secure: String,
    failover: String,
    encoding: String,
    description: String,
    users: u64,
    operators: u32,
    bots: u32,
    maxusers: u64,
    shared: u64,
    minshare: u64,
    minslots: u32,
    country: String,
    reliability: Option<serde_json::Value>,
    software: String,
    icon: String,
    logo: String,
}

fn parse_hublist_json(json: &str, source: &str) -> Result<Vec<PublicHubEntry>, CoreError> {
    let list: JsonHublist =
        serde_json::from_str(json).map_err(|error| CoreError::Hublist(error.to_string()))?;
    Ok(list
        .hublist
        .into_iter()
        .filter_map(|hub| {
            let address = dc_proto::HubUrl::parse(&hub.address).ok()?;
            let secure = dc_proto::HubUrl::parse(&hub.secure).ok().filter(|url| {
                url.protocol.is_tls() && url.protocol.is_adc() == address.protocol.is_adc()
            });
            Some(PublicHubEntry {
                name: hub.name.split_whitespace().collect::<Vec<_>>().join(" "),
                address: address.normalized(),
                secure_address: secure.map(|url| url.normalized()).unwrap_or_default(),
                failover_addresses: hub
                    .failover
                    .split(',')
                    .filter(|entry| !entry.trim().is_empty())
                    .filter_map(|entry| dc_proto::HubUrl::parse(entry).ok())
                    .map(|url| url.normalized())
                    .collect(),
                encoding: hub.encoding,
                description: hub
                    .description
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" "),
                users: hub.users,
                operators: hub.operators,
                bots: hub.bots,
                max_users: hub.maxusers,
                shared_bytes: hub.shared,
                min_share: hub.minshare,
                min_slots: hub.minslots,
                country: hub.country,
                reliability: match hub.reliability {
                    Some(serde_json::Value::Number(n)) => format!("{n}%"),
                    Some(serde_json::Value::String(text)) => text,
                    _ => String::new(),
                },
                software: hub.software,
                source_url: source.to_owned(),
                image_url: if hub.icon.is_empty() {
                    hub.logo
                } else {
                    hub.icon
                },
            })
        })
        .collect())
}

pub fn catalog_source_url(url: &str) -> &str {
    const LEGACY: &str = "https://www.te-home.net/?do=hublist&get=hublist.xml.bz2";
    const JSON: &str = "https://www.te-home.net/?do=hublist&get=hublist.json.bz2";
    if url == LEGACY {
        JSON
    } else {
        url
    }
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
            let mut res = client
                .get(catalog_source_url(&url))
                .send()
                .await
                .map_err(|e| format!("{url}: {e}"))?;
            if !res.status().is_success() {
                return Err(format!("{url}: HTTP {}", res.status()));
            }
            let mut bytes = Vec::new();
            while let Some(chunk) = res.chunk().await.map_err(|e| format!("{url}: {e}"))? {
                if bytes.len() + chunk.len() > HUBLIST_LIMIT {
                    return Err(format!("{url}: каталог превышает 16 МиБ"));
                }
                bytes.extend_from_slice(&chunk);
            }
            let xml = decompress_hublist(&url, &bytes).map_err(|e| format!("{url}: {e}"))?;
            let entries = if xml
                .trim_start_matches(['\u{feff}', ' ', '\r', '\n', '\t'])
                .starts_with('{')
            {
                parse_hublist_json(xml.trim_start_matches('\u{feff}'), &url)
            } else {
                parse_hublist_xml(&xml, &url)
            }
            .map_err(|e| format!("{url}: {e}"))?;
            Ok::<_, String>(entries)
        }
    });

    let results = join_all(futs).await;
    let mut map = HashMap::<_, PublicHubEntry>::new();
    let mut errors = Vec::new();

    for res in results {
        match res {
            Ok(entries) => {
                for entry in entries {
                    let Ok(address) = dc_proto::HubUrl::parse(&entry.address) else {
                        continue;
                    };
                    let key = (
                        address.protocol.scheme(),
                        address.host.to_ascii_lowercase(),
                        address.port,
                        address.keyprint,
                    );
                    map.entry(key)
                        .and_modify(|existing| {
                            if entry.users > existing.users {
                                let mut preferred = entry.clone();
                                merge_metadata(&mut preferred, existing);
                                *existing = preferred;
                            } else {
                                merge_metadata(existing, &entry);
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

fn merge_metadata(entry: &mut PublicHubEntry, other: &PublicHubEntry) {
    // Preserve metadata from the richer source when XML has a fresher count.
    if entry.encoding.is_empty() {
        entry.encoding.clone_from(&other.encoding);
    }
    if entry.secure_address.is_empty() {
        entry.secure_address.clone_from(&other.secure_address);
    }
    if entry.failover_addresses.is_empty() {
        entry
            .failover_addresses
            .clone_from(&other.failover_addresses);
    }
    if entry.image_url.is_empty() {
        entry.image_url.clone_from(&other.image_url);
    }
    if entry.software.is_empty() {
        entry.software.clone_from(&other.software);
    }
    entry.max_users = entry.max_users.max(other.max_users);
    entry.operators = entry.operators.max(other.operators);
    entry.bots = entry.bots.max(other.bots);
}

const HUBLIST_LIMIT: usize = 16 * 1024 * 1024;

fn decompress_hublist(url: &str, bytes: &[u8]) -> Result<String, CoreError> {
    let lower = url.to_ascii_lowercase();
    let reader: Box<dyn Read> = if bytes.starts_with(b"BZh") {
        Box::new(BzDecoder::new(bytes))
    } else if bytes.starts_with(&[0x1f, 0x8b]) {
        Box::new(GzDecoder::new(bytes))
    } else if bytes.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) || lower.ends_with(".zst") {
        Box::new(zstd::stream::read::Decoder::new(Cursor::new(bytes))?)
    } else {
        Box::new(bytes)
    };
    let mut decoded = Vec::new();
    reader
        .take(HUBLIST_LIMIT as u64 + 1)
        .read_to_end(&mut decoded)?;
    if decoded.len() > HUBLIST_LIMIT {
        return Err(CoreError::Hublist(
            "Распакованный каталог превышает 16 МиБ".into(),
        ));
    }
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
    fn reads_feardc_metadata_and_keeps_old_cache_compatible() {
        let json = r#"{"hublist":[{"name":"Хаб","address":"example.org:411","secure":"nmdcs://example.org:1411","failover":"backup.example.org:411","encoding":"CP1251","software":"Verlihub","operators":2,"icon":"https://example.org/icon.png","logo":"https://example.org/logo.png"}]}"#;
        let entries = parse_hublist_json(json, "source").unwrap();
        assert_eq!(entries[0].address, "dchub://example.org:411");
        assert_eq!(entries[0].secure_address, "nmdcs://example.org:1411");
        assert_eq!(entries[0].image_url, "https://example.org/icon.png");
        assert_eq!(entries[0].encoding, "CP1251");
        assert_eq!(
            entries[0].failover_addresses,
            ["dchub://backup.example.org:411"]
        );
    }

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

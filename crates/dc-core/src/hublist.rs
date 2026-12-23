//! Parallel multi-source public hublist downloader supporting both rich **FearDC / Team Elite JSON**
//! (`hublist.json.bz2`) and classic **DC++ XML** (`.xml`, `.xml.bz2`, `.xml.gz`, `.xml.zst`) formats,
//! with automatic deduplication, newline sanitization, and country ISO normalization.

use crate::geoip::normalize_country;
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
    pub secure_address: String,
    pub failover_address: String,
    pub description: String,
    pub encoding: String,
    pub users: u64,
    pub operators: u32,
    pub bots: u32,
    pub max_users: u64,
    pub shared_bytes: u64,
    pub min_share: u64,
    pub min_slots: u32,
    pub country: String,
    pub country_code: String,
    pub country_name: String,
    pub reliability: String,
    pub software: String,
    pub source_url: String,
}

impl PublicHubEntry {
    /// Preferred connection URL (TLS `secure_address` when available, else plain `address`).
    pub fn preferred_address(&self) -> &str {
        if !self.secure_address.is_empty() {
            &self.secure_address
        } else {
            &self.address
        }
    }

    pub fn is_tls(&self) -> bool {
        !self.secure_address.is_empty()
            || self.address.starts_with("nmdcs://")
            || self.address.starts_with("adcs://")
    }
}

/// Fetches a single hublist URL, decompresses, parses (JSON or XML), and returns sorted entries.
pub async fn fetch_single_hublist(url: &str) -> Result<Vec<PublicHubEntry>, String> {
    let client = reqwest::Client::builder()
        .user_agent("FrostDC/0.1.0")
        .timeout(Duration::from_secs(15))
        .build()
        .map_err(|e| e.to_string())?;
    let res = client
        .get(url)
        .send()
        .await
        .map_err(|e| format!("{url}: {e}"))?;
    if !res.status().is_success() {
        return Err(format!("{url}: HTTP {}", res.status()));
    }
    let bytes = res.bytes().await.map_err(|e| format!("{url}: {e}"))?;
    let text = decompress_hublist(url, &bytes).map_err(|e| format!("{url}: {e}"))?;
    let trimmed = text.trim_start();
    let mut entries = if trimmed.starts_with('{') || url.contains(".json") {
        parse_hublist_json(trimmed, url).map_err(|e| format!("{url}: {e}"))?
    } else {
        parse_hublist_xml(trimmed, url).map_err(|e| format!("{url}: {e}"))?
    };
    entries.sort_by(|a, b| b.users.cmp(&a.users).then_with(|| a.name.cmp(&b.name)));
    Ok(entries)
}

/// Fetches all configured hublist URLs in parallel, preferring JSON metadata when deduplicating.
pub async fn fetch_hublists(urls: &[String]) -> (Vec<PublicHubEntry>, Vec<String>) {
    let futs = urls.iter().map(|url| {
        let url = url.clone();
        async move { fetch_single_hublist(&url).await }
    });

    let results = join_all(futs).await;
    let mut map: HashMap<String, PublicHubEntry> = HashMap::new();
    let mut errors = Vec::new();

    for res in results {
        match res {
            Ok(entries) => {
                for entry in entries {
                    let key = canonical_hub_key(&entry.address);
                    if key.is_empty() {
                        continue;
                    }
                    map.entry(key)
                        .and_modify(|existing| {
                            // Prefer entries with richer metadata (secure URL / encoding / software)
                            let existing_rich = !existing.secure_address.is_empty()
                                || !existing.encoding.is_empty()
                                || !existing.software.is_empty();
                            let entry_rich = !entry.secure_address.is_empty()
                                || !entry.encoding.is_empty()
                                || !entry.software.is_empty();
                            if (entry_rich && !existing_rich)
                                || (entry_rich == existing_rich && entry.users > existing.users)
                            {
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

fn canonical_hub_key(raw: &str) -> String {
    let s = raw.trim().to_ascii_lowercase();
    let without_scheme = s
        .strip_prefix("dchub://")
        .or_else(|| s.strip_prefix("nmdcs://"))
        .or_else(|| s.strip_prefix("adc://"))
        .or_else(|| s.strip_prefix("adcs://"))
        .unwrap_or(&s);
    let without_query = without_scheme.split('?').next().unwrap_or(without_scheme);
    let without_slash = without_query.trim_end_matches('/');
    without_slash
        .strip_suffix(":411")
        .unwrap_or(without_slash)
        .to_string()
}

fn sanitize_single_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn is_valid_hub_entry(address: &str) -> bool {
    let trimmed = address.trim();
    if trimmed.is_empty() {
        return false;
    }
    let upper = trimmed.to_ascii_uppercase();
    if upper.contains("DO NOT CONNECT") || upper == "LOCALHOST" {
        return false;
    }
    true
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

#[derive(Deserialize)]
struct JsonHublistRoot {
    #[serde(default)]
    hublist: Vec<JsonHubItem>,
}

#[derive(Deserialize)]
struct JsonHubItem {
    #[serde(default)]
    name: String,
    #[serde(default)]
    address: String,
    #[serde(default)]
    secure: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    country: String,
    #[serde(default)]
    encoding: String,
    #[serde(default)]
    users: u64,
    #[serde(default)]
    operators: u32,
    #[serde(default)]
    bots: u32,
    #[serde(default)]
    maxusers: u64,
    #[serde(default)]
    shared: u64,
    #[serde(default)]
    minshare: u64,
    #[serde(default)]
    minslots: u32,
    #[serde(default)]
    reliability: Option<serde_json::Value>,
    #[serde(default)]
    software: String,
    #[serde(default)]
    failover: String,
}

/// Parses FearDC / Team Elite JSON hublist (`{"about": ..., "hublist": [...]}`).
pub fn parse_hublist_json(
    json_str: &str,
    source_url: &str,
) -> Result<Vec<PublicHubEntry>, CoreError> {
    let parsed: JsonHublistRoot =
        serde_json::from_str(json_str).map_err(|e| CoreError::Hublist(e.to_string()))?;
    let mut out = Vec::with_capacity(parsed.hublist.len());
    for h in parsed.hublist {
        if !is_valid_hub_entry(&h.address) {
            continue;
        }
        let (cc, cname) = normalize_country(&h.country);
        let address = if h.address.contains("://") {
            h.address.trim().to_string()
        } else {
            format!("dchub://{}", h.address.trim())
        };
        let reliability = match h.reliability {
            Some(serde_json::Value::Number(n)) => format!("{n}%"),
            Some(serde_json::Value::String(s)) => s,
            _ => String::new(),
        };
        out.push(PublicHubEntry {
            name: sanitize_single_line(&h.name),
            address,
            secure_address: h.secure.trim().to_string(),
            failover_address: h.failover.trim().to_string(),
            description: sanitize_single_line(&h.description),
            encoding: h.encoding.trim().to_string(),
            users: h.users,
            operators: h.operators,
            bots: h.bots,
            max_users: h.maxusers,
            shared_bytes: h.shared,
            min_share: h.minshare,
            min_slots: h.minslots,
            country: h.country.trim().to_string(),
            country_code: cc,
            country_name: cname,
            reliability,
            software: h.software.trim().to_string(),
            source_url: source_url.to_string(),
        });
    }
    Ok(out)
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
                        b"Name" => hub.name = sanitize_single_line(&v),
                        b"Address" => hub.address = v.trim().to_string(),
                        b"Description" => hub.description = sanitize_single_line(&v),
                        b"Users" => hub.users = v.parse().unwrap_or(0),
                        b"Shared" => hub.shared_bytes = v.parse().unwrap_or(0),
                        b"Minshare" => hub.min_share = v.parse().unwrap_or(0),
                        b"Minslots" => hub.min_slots = v.parse().unwrap_or(0),
                        b"Country" => {
                            hub.country = v.trim().to_string();
                            let (cc, cname) = normalize_country(&v);
                            hub.country_code = cc;
                            hub.country_name = cname;
                        }
                        b"Reliability" => hub.reliability = v.into_owned(),
                        b"Encoding" => hub.encoding = v.trim().to_string(),
                        _ => {}
                    }
                }
                if is_valid_hub_entry(&hub.address) {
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
        let xml = r#"<Hublist Name="Test"><Hubs><Hub Name="Demo Hub" Address="adcs://demo.example:16591" Description="Hello\nWorld" Users="42" Shared="100000" Country="Russian Federation"/><Hub Name="Banner" Address="DO NOT CONNECT" Users="99999"/></Hubs></Hublist>"#;
        let hubs = parse_hublist_xml(xml, "https://example.org/hublist.xml").unwrap();
        assert_eq!(hubs.len(), 1);
        assert_eq!(hubs[0].name, "Demo Hub");
        assert_eq!(hubs[0].users, 42);
        assert_eq!(hubs[0].country_code, "RU");
        assert_eq!(hubs[0].country_name, "Россия");
    }

    #[test]
    fn parse_feardc_json_hublist() {
        let json = r##"{
            "about": {"name": "Team Elite Hublist", "hubs": 1},
            "hublist": [
                {
                    "name": "Россия 1",
                    "address": "russia.feardc.net",
                    "secure": "nmdcs://russia.feardc.net:411",
                    "description": "#1, Первый Российский",
                    "country": "RU",
                    "encoding": "CP1251",
                    "users": 1738,
                    "operators": 10,
                    "bots": 6,
                    "shared": 2461142010384131,
                    "software": "Verlihub",
                    "reliability": 99.91,
                    "failover": "nmdcs://nemesis.te-home.net:411"
                }
            ]
        }"##;
        let hubs = parse_hublist_json(
            json,
            "https://www.te-home.net/?do=hublist&get=hublist.json.bz2",
        )
        .unwrap();
        assert_eq!(hubs.len(), 1);
        assert_eq!(hubs[0].name, "Россия 1");
        assert_eq!(hubs[0].secure_address, "nmdcs://russia.feardc.net:411");
        assert_eq!(hubs[0].encoding, "CP1251");
        assert_eq!(hubs[0].country_code, "RU");
        assert_eq!(hubs[0].country_name, "Россия");
        assert_eq!(hubs[0].software, "Verlihub");
        assert!(hubs[0].is_tls());
    }
}

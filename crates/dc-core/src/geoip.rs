//! MaxMind DB (`.mmdb`) IPv4/IPv6 GeoIP lookup and HTTPS auto-updater.

use crate::CoreError;
use flate2::read::GzDecoder;
use maxminddb::{geoip2, Reader};
use parking_lot::RwLock;
use serde::{Deserialize, Serialize};
use std::io::Read;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CountryInfo {
    pub iso_code: String,
    pub name: String,
    pub flag: String,
}

#[derive(Clone)]
pub struct GeoIpService {
    db_path: PathBuf,
    reader: Arc<RwLock<Option<Reader<Vec<u8>>>>>,
}

impl GeoIpService {
    pub fn new(db_path: PathBuf) -> Self {
        let reader = if db_path.exists() {
            Reader::open_readfile(&db_path).ok()
        } else {
            None
        };
        Self {
            db_path,
            reader: Arc::new(RwLock::new(reader)),
        }
    }

    pub fn is_loaded(&self) -> bool {
        self.reader.read().is_some()
    }

    pub fn db_path(&self) -> &Path {
        &self.db_path
    }

    pub fn lookup(&self, ip: IpAddr) -> Option<CountryInfo> {
        let guard = self.reader.read();
        let reader = guard.as_ref()?;
        let country: geoip2::Country<'_> = reader.lookup(ip).ok()?;
        let c = country.country?;
        let iso_code = c.iso_code?.to_ascii_uppercase();
        let name = c
            .names
            .and_then(|m| m.get("en").copied())
            .unwrap_or(&iso_code)
            .to_string();
        let flag = iso_to_flag(&iso_code);
        Some(CountryInfo {
            iso_code,
            name,
            flag,
        })
    }

    pub fn lookup_str(&self, ip_str: &str) -> Option<CountryInfo> {
        let ip: IpAddr = ip_str.trim().parse().ok()?;
        self.lookup(ip)
    }

    /// Downloads the latest `.mmdb` or `.mmdb.gz` from the first reachable configured URL
    /// and atomically replaces the on-disk database.
    pub async fn update_database(&self, urls: &[String]) -> Result<usize, CoreError> {
        let client = reqwest::Client::builder()
            .user_agent("FrostDC/0.1.0")
            .timeout(Duration::from_secs(30))
            .build()?;

        let mut last_err = "no GeoIP URLs configured".to_string();
        for url in urls {
            match client.get(url).send().await {
                Ok(resp) if resp.status().is_success() => {
                    let bytes = match resp.bytes().await {
                        Ok(b) => b,
                        Err(e) => {
                            last_err = e.to_string();
                            continue;
                        }
                    };
                    let raw = if url.ends_with(".gz") || bytes.starts_with(&[0x1f, 0x8b]) {
                        let mut dec = GzDecoder::new(&bytes[..]);
                        let mut out = Vec::new();
                        if let Err(e) = dec.read_to_end(&mut out) {
                            last_err = format!("gzip decode failed: {e}");
                            continue;
                        }
                        out
                    } else {
                        bytes.to_vec()
                    };

                    // Validate before replacing.
                    let new_reader = match Reader::from_source(raw.clone()) {
                        Ok(r) => r,
                        Err(e) => {
                            last_err = format!("invalid mmdb: {e}");
                            continue;
                        }
                    };

                    if let Some(parent) = self.db_path.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    let tmp_path = self.db_path.with_extension("mmdb.tmp");
                    std::fs::write(&tmp_path, &raw)?;
                    std::fs::rename(&tmp_path, &self.db_path)?;
                    *self.reader.write() = Some(new_reader);
                    return Ok(raw.len());
                }
                Ok(resp) => last_err = format!("HTTP {} from {url}", resp.status()),
                Err(e) => last_err = format!("{url}: {e}"),
            }
        }
        Err(CoreError::GeoIp(last_err))
    }
}

/// Converts a 2-letter ISO 3166-1 alpha-2 code into regional indicator flag emoji.
pub fn iso_to_flag(iso: &str) -> String {
    let bytes = iso.as_bytes();
    if bytes.len() != 2 || !bytes[0].is_ascii_alphabetic() || !bytes[1].is_ascii_alphabetic() {
        return String::new();
    }
    let a = char::from_u32(0x1F1E6 + (bytes[0].to_ascii_uppercase() - b'A') as u32);
    let b = char::from_u32(0x1F1E6 + (bytes[1].to_ascii_uppercase() - b'A') as u32);
    match (a, b) {
        (Some(c1), Some(c2)) => {
            let mut s = String::with_capacity(8);
            s.push(c1);
            s.push(c2);
            s
        }
        _ => String::new(),
    }
}

/// Normalizes either a 2-letter ISO code (`"RU"`, `"DE"`) or a full English country name
/// from XML hublists (`"Russian Federation"`, `"Moldova, Republic of"`) into `(ISO, RussianName)`.
pub fn normalize_country(raw: &str) -> (String, String) {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return (String::new(), String::new());
    }
    let upper = trimmed.to_ascii_uppercase();
    let code = if upper.len() == 2 && upper.bytes().all(|b| b.is_ascii_alphabetic()) {
        upper.as_str()
    } else {
        match trimmed.to_ascii_lowercase().as_str() {
            "russian federation" | "russia" => "RU",
            "ukraine" => "UA",
            "belarus" => "BY",
            "kazakhstan" => "KZ",
            "germany" => "DE",
            "france" => "FR",
            "poland" => "PL",
            "italy" => "IT",
            "spain" => "ES",
            "netherlands" => "NL",
            "belgium" => "BE",
            "austria" => "AT",
            "switzerland" => "CH",
            "sweden" => "SE",
            "norway" => "NO",
            "finland" => "FI",
            "denmark" => "DK",
            "estonia" => "EE",
            "latvia" => "LV",
            "lithuania" => "LT",
            "moldova, republic of" | "moldova" => "MD",
            "romania" => "RO",
            "bulgaria" => "BG",
            "czech republic" | "czechia" => "CZ",
            "hungary" => "HU",
            "serbia" => "RS",
            "slovakia" => "SK",
            "slovenia" => "SI",
            "croatia" => "HR",
            "greece" => "GR",
            "portugal" => "PT",
            "united kingdom" | "great britain" => "GB",
            "ireland" => "IE",
            "united states" | "usa" => "US",
            "canada" => "CA",
            "brazil" => "BR",
            "turkey" => "TR",
            "israel" => "IL",
            "china" => "CN",
            "japan" => "JP",
            "south korea" | "korea, republic of" => "KR",
            "india" => "IN",
            "australia" => "AU",
            "armenia" => "AM",
            "georgia" => "GE",
            "azerbaijan" => "AZ",
            "uzbekistan" => "UZ",
            "kyrgyzstan" => "KG",
            "singapore" => "SG",
            "hong kong" => "HK",
            "luxembourg" => "LU",
            "iceland" => "IS",
            "european union" => "EU",
            _ => return (String::new(), trimmed.to_string()),
        }
    };

    let ru = match code {
        "RU" => "Россия",
        "UA" => "Украина",
        "BY" => "Беларусь",
        "KZ" => "Казахстан",
        "DE" => "Германия",
        "FR" => "Франция",
        "PL" => "Польша",
        "IT" => "Италия",
        "ES" => "Испания",
        "NL" => "Нидерланды",
        "BE" => "Бельгия",
        "AT" => "Австрия",
        "CH" => "Швейцария",
        "SE" => "Швеция",
        "NO" => "Норвегия",
        "FI" => "Финляндия",
        "DK" => "Дания",
        "EE" => "Эстония",
        "LV" => "Латвия",
        "LT" => "Литва",
        "MD" => "Молдова",
        "RO" => "Румыния",
        "BG" => "Болгария",
        "CZ" => "Чехия",
        "HU" => "Венгрия",
        "RS" => "Сербия",
        "SK" => "Словакия",
        "SI" => "Словения",
        "HR" => "Хорватия",
        "GR" => "Греция",
        "PT" => "Португалия",
        "GB" => "Великобритания",
        "IE" => "Ирландия",
        "US" => "США",
        "CA" => "Канада",
        "BR" => "Бразилия",
        "TR" => "Турция",
        "IL" => "Израиль",
        "CN" => "Китай",
        "JP" => "Япония",
        "KR" => "Южная Корея",
        "IN" => "Индия",
        "AU" => "Австралия",
        "AM" => "Армения",
        "GE" => "Грузия",
        "AZ" => "Азербайджан",
        "UZ" => "Узбекистан",
        "KG" => "Киргизия",
        "SG" => "Сингапур",
        "HK" => "Гонконг",
        "LU" => "Люксембург",
        "IS" => "Исландия",
        "EU" => "ЕС",
        other => other,
    };
    (code.to_string(), ru.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flag_emoji_conversion() {
        assert_eq!(iso_to_flag("RU"), "🇷🇺");
        assert_eq!(iso_to_flag("us"), "🇺🇸");
        assert_eq!(iso_to_flag("???"), "");
    }

    #[test]
    fn country_normalization() {
        assert_eq!(
            normalize_country("Russian Federation"),
            ("RU".into(), "Россия".into())
        );
        assert_eq!(
            normalize_country("Moldova, Republic of"),
            ("MD".into(), "Молдова".into())
        );
        assert_eq!(normalize_country("de"), ("DE".into(), "Германия".into()));
    }
}

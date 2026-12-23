//! Parsers and formatters for `magnet:` URIs and DC hub URLs (`dchub://`, `nmdcs://`, `adc://`, `adcs://`).

use crate::base32::Hash192;
use crate::merkle::TthValue;
use crate::ProtoError;
use percent_encoding::{percent_decode_str, utf8_percent_encode, NON_ALPHANUMERIC};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;
use url::Url;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MagnetLink {
    pub tth: TthValue,
    pub size: Option<u64>,
    pub name: Option<String>,
    pub keywords: Option<String>,
    pub exact_sources: Vec<String>,
}

impl MagnetLink {
    pub fn new(tth: TthValue, size: Option<u64>, name: Option<String>) -> Self {
        Self {
            tth,
            size,
            name,
            keywords: None,
            exact_sources: Vec::new(),
        }
    }

    pub fn parse(uri: &str) -> Result<Self, ProtoError> {
        let trimmed = uri.trim();
        let query = trimmed
            .strip_prefix("magnet:?")
            .ok_or_else(|| ProtoError::InvalidMagnet("missing magnet:? prefix".into()))?;
        let mut tth: Option<TthValue> = None;
        let mut size: Option<u64> = None;
        let mut name: Option<String> = None;
        let mut keywords: Option<String> = None;
        let mut exact_sources = Vec::new();

        for part in query.split('&') {
            if let Some((k, v)) = part.split_once('=') {
                let decoded = percent_decode_str(&v.replace('+', " "))
                    .decode_utf8_lossy()
                    .into_owned();
                match k {
                    "xt" => {
                        if let Some(h) = decoded
                            .strip_prefix("urn:tree:tiger:")
                            .or_else(|| decoded.strip_prefix("urn:bitprint:"))
                        {
                            let root = h.split('.').next().unwrap_or(h);
                            tth = Some(Hash192::from_str(root)?);
                        }
                    }
                    "xl" => size = decoded.parse::<u64>().ok(),
                    "dn" => name = Some(decoded),
                    "kt" => keywords = Some(decoded),
                    "xs" => exact_sources.push(decoded),
                    _ => {}
                }
            }
        }

        let tth =
            tth.ok_or_else(|| ProtoError::InvalidMagnet("missing urn:tree:tiger xt".into()))?;
        Ok(Self {
            tth,
            size,
            name,
            keywords,
            exact_sources,
        })
    }

    pub fn to_uri(&self) -> String {
        let mut s = format!("magnet:?xt=urn:tree:tiger:{}", self.tth.to_base32());
        if let Some(sz) = self.size {
            s.push_str(&format!("&xl={sz}"));
        }
        if let Some(ref dn) = self.name {
            let enc = utf8_percent_encode(dn, NON_ALPHANUMERIC);
            s.push_str(&format!("&dn={enc}"));
        }
        for xs in &self.exact_sources {
            let enc = utf8_percent_encode(xs, NON_ALPHANUMERIC);
            s.push_str(&format!("&xs={enc}"));
        }
        s
    }
}

impl fmt::Display for MagnetLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_uri())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum HubProtocol {
    Nmdc,
    Nmdcs,
    Adc,
    Adcs,
}

impl HubProtocol {
    pub fn is_adc(self) -> bool {
        matches!(self, Self::Adc | Self::Adcs)
    }

    pub fn is_tls(self) -> bool {
        matches!(self, Self::Nmdcs | Self::Adcs)
    }

    pub fn default_port(self) -> u16 {
        match self {
            Self::Nmdc => 411,
            Self::Nmdcs => 412,
            Self::Adc => 1511,
            Self::Adcs => 16591,
        }
    }

    pub fn scheme(self) -> &'static str {
        match self {
            Self::Nmdc => "dchub",
            Self::Nmdcs => "nmdcs",
            Self::Adc => "adc",
            Self::Adcs => "adcs",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HubUrl {
    pub protocol: HubProtocol,
    pub host: String,
    pub port: u16,
    /// Optional SHA-256 certificate keyprint (`kp=SHA256/<base32>`) for `adcs://`.
    pub keyprint: Option<String>,
}

impl HubUrl {
    pub fn parse(raw: &str) -> Result<Self, ProtoError> {
        let trimmed = raw.trim();
        let with_scheme = if trimmed.contains("://") {
            trimmed.to_string()
        } else {
            format!("dchub://{trimmed}")
        };

        let url = Url::parse(&with_scheme).map_err(|e| ProtoError::InvalidUrl(e.to_string()))?;
        let protocol = match url.scheme().to_ascii_lowercase().as_str() {
            "dchub" => HubProtocol::Nmdc,
            "nmdcs" => HubProtocol::Nmdcs,
            "adc" => HubProtocol::Adc,
            "adcs" => HubProtocol::Adcs,
            other => {
                return Err(ProtoError::InvalidUrl(format!(
                    "unsupported hub scheme: {other}"
                )))
            }
        };
        let host = url
            .host_str()
            .ok_or_else(|| ProtoError::InvalidUrl("missing host".into()))?
            .trim_matches(|c| c == '[' || c == ']')
            .to_string();
        let port = url.port().unwrap_or_else(|| protocol.default_port());
        let keyprint = url
            .query_pairs()
            .find(|(k, _)| k.eq_ignore_ascii_case("kp"))
            .map(|(_, v)| v.into_owned());

        Ok(Self {
            protocol,
            host,
            port,
            keyprint,
        })
    }

    pub fn normalized(&self) -> String {
        let host_fmt = if self.host.contains(':') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        let mut s = format!("{}://{}:{}", self.protocol.scheme(), host_fmt, self.port);
        if let Some(ref kp) = self.keyprint {
            s.push_str(&format!("?kp={kp}"));
        }
        s
    }

    pub fn socket_addr_str(&self) -> String {
        if self.host.contains(':') {
            format!("[{}]:{}", self.host, self.port)
        } else {
            format!("{}:{}", self.host, self.port)
        }
    }
}

impl fmt::Display for HubUrl {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.normalized())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn magnet_roundtrip() {
        let raw = "magnet:?xt=urn:tree:tiger:LWPNACQDBZRYXW3VHJVCJ64QBZNGHOHHHZWCLNQ&xl=0&dn=empty+file.txt";
        let m = MagnetLink::parse(raw).unwrap();
        assert_eq!(m.tth.to_base32(), "LWPNACQDBZRYXW3VHJVCJ64QBZNGHOHHHZWCLNQ");
        assert_eq!(m.size, Some(0));
        assert_eq!(m.name.as_deref(), Some("empty file.txt"));
        let again = MagnetLink::parse(&m.to_uri()).unwrap();
        assert_eq!(again, m);
    }

    #[test]
    fn hub_url_parsing() {
        let h1 = HubUrl::parse("example.org").unwrap();
        assert_eq!(h1.protocol, HubProtocol::Nmdc);
        assert_eq!(h1.port, 411);

        let h2 = HubUrl::parse("adcs://hub.example.org:16591/?kp=SHA256/ABCDEF").unwrap();
        assert_eq!(h2.protocol, HubProtocol::Adcs);
        assert_eq!(h2.port, 16591);
        assert_eq!(h2.keyprint.as_deref(), Some("SHA256/ABCDEF"));
    }
}

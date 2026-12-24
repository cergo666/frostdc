//! ADC/1.0 message parser/serializer, extension flags, and `KEYP` certificate fingerprint helpers.

use crate::base32::encode_base32;
use crate::ProtoError;
use sha2::{Digest, Sha256};
use std::fmt;
use std::str::FromStr;

/// Standard feature list advertised by this client during ADC `INF` / `SUP`.
pub const CLIENT_ADC_FEATURES: &[&str] = &[
    "BAS0", "BASE", "TIGR", "PING", "UCM0", "BLOM", "ZLIF", "ZST1", "SUDP", "MCN1", "CCPM", "DMSG",
    "HBRI", "DHT0", "PFSR", "RTF0",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AdcType {
    Broadcast, // B
    Client,    // C
    Direct,    // D
    Echo,      // E
    Feature,   // F
    Hub,       // H
    Info,      // I
    Udp,       // U
}

impl AdcType {
    pub fn as_char(self) -> char {
        match self {
            Self::Broadcast => 'B',
            Self::Client => 'C',
            Self::Direct => 'D',
            Self::Echo => 'E',
            Self::Feature => 'F',
            Self::Hub => 'H',
            Self::Info => 'I',
            Self::Udp => 'U',
        }
    }

    pub fn from_byte(b: u8) -> Result<Self, ProtoError> {
        match b {
            b'B' => Ok(Self::Broadcast),
            b'C' => Ok(Self::Client),
            b'D' => Ok(Self::Direct),
            b'E' => Ok(Self::Echo),
            b'F' => Ok(Self::Feature),
            b'H' => Ok(Self::Hub),
            b'I' => Ok(Self::Info),
            b'U' => Ok(Self::Udp),
            other => Err(ProtoError::InvalidAdc(format!(
                "unknown message type {:?}",
                other as char
            ))),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum AdcCommand {
    Sta,
    Sup,
    Inf,
    Msg,
    Sch,
    Res,
    Ctm,
    Rcm,
    Gpa,
    Pas,
    Qui,
    Get,
    Gfi,
    Snd,
    Sid,
    Cmd,
    Pub,
    Psr,
    Pmi, // CCPM typing/seen notices
    Other([u8; 3]),
}

impl AdcCommand {
    pub fn from_three(s: &str) -> Result<Self, ProtoError> {
        let b = s.as_bytes();
        if b.len() != 3 {
            return Err(ProtoError::InvalidAdc(format!(
                "command must be 3 ASCII chars, got {s:?}"
            )));
        }
        let arr = [b[0], b[1], b[2]];
        Ok(match &arr {
            b"STA" => Self::Sta,
            b"SUP" => Self::Sup,
            b"INF" => Self::Inf,
            b"MSG" => Self::Msg,
            b"SCH" => Self::Sch,
            b"RES" => Self::Res,
            b"CTM" => Self::Ctm,
            b"RCM" => Self::Rcm,
            b"GPA" => Self::Gpa,
            b"PAS" => Self::Pas,
            b"QUI" => Self::Qui,
            b"GET" => Self::Get,
            b"GFI" => Self::Gfi,
            b"SND" => Self::Snd,
            b"SID" => Self::Sid,
            b"CMD" => Self::Cmd,
            b"PUB" => Self::Pub,
            b"PSR" => Self::Psr,
            b"PMI" => Self::Pmi,
            _ => Self::Other(arr),
        })
    }

    pub fn as_str(&self) -> &str {
        match self {
            Self::Sta => "STA",
            Self::Sup => "SUP",
            Self::Inf => "INF",
            Self::Msg => "MSG",
            Self::Sch => "SCH",
            Self::Res => "RES",
            Self::Ctm => "CTM",
            Self::Rcm => "RCM",
            Self::Gpa => "GPA",
            Self::Pas => "PAS",
            Self::Qui => "QUI",
            Self::Get => "GET",
            Self::Gfi => "GFI",
            Self::Snd => "SND",
            Self::Sid => "SID",
            Self::Cmd => "CMD",
            Self::Pub => "PUB",
            Self::Psr => "PSR",
            Self::Pmi => "PMI",
            Self::Other(arr) => std::str::from_utf8(arr).unwrap_or("UNK"),
        }
    }
}

pub fn escape_adc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            ' ' => out.push_str("\\s"),
            '\n' => out.push_str("\\n"),
            '\\' => out.push_str("\\\\"),
            _ => out.push(c),
        }
    }
    out
}

pub fn unescape_adc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('s') => out.push(' '),
                Some('n') => out.push('\n'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Parsed ADC protocol line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdcMessage {
    pub msg_type: AdcType,
    pub command: AdcCommand,
    pub from: Option<String>,
    pub to: Option<String>,
    pub features: Vec<String>,
    pub params: Vec<String>,
}

impl AdcMessage {
    pub fn new(msg_type: AdcType, command: AdcCommand) -> Self {
        Self {
            msg_type,
            command,
            from: None,
            to: None,
            features: Vec::new(),
            params: Vec::new(),
        }
    }

    pub fn with_from(mut self, sid: impl Into<String>) -> Self {
        self.from = Some(sid.into());
        self
    }

    pub fn with_to(mut self, sid: impl Into<String>) -> Self {
        self.to = Some(sid.into());
        self
    }

    pub fn add_param(&mut self, param: impl Into<String>) -> &mut Self {
        self.params.push(param.into());
        self
    }

    pub fn add_named(&mut self, key: &str, value: &str) -> &mut Self {
        self.params.push(format!("{key}{value}"));
        self
    }

    pub fn get_named(&self, key: &str) -> Option<&str> {
        self.params.iter().find_map(|p| p.strip_prefix(key))
    }

    pub fn get_named_all<'a>(&'a self, key: &'a str) -> impl Iterator<Item = &'a str> {
        self.params.iter().filter_map(move |p| p.strip_prefix(key))
    }

    pub fn has_flag(&self, flag: &str) -> bool {
        self.params.iter().any(|p| p == flag)
    }

    /// Serializes message including trailing `\n`.
    pub fn to_wire(&self) -> String {
        let mut s = format!("{}{}", self.msg_type.as_char(), self.command.as_str());
        if let Some(ref from) = self.from {
            s.push(' ');
            s.push_str(from);
        }
        if let Some(ref to) = self.to {
            s.push(' ');
            s.push_str(to);
        }
        for feat in &self.features {
            s.push(' ');
            s.push_str(feat);
        }
        for param in &self.params {
            s.push(' ');
            s.push_str(&escape_adc(param));
        }
        s.push('\n');
        s
    }

    pub fn parse(line: &str) -> Result<Self, ProtoError> {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if !trimmed
            .as_bytes()
            .get(..4)
            .is_some_and(|header| header.is_ascii())
        {
            return Err(ProtoError::InvalidAdc(format!(
                "invalid ADC header: {trimmed:?}"
            )));
        }
        let msg_type = AdcType::from_byte(trimmed.as_bytes()[0])?;
        let command = AdcCommand::from_three(&trimmed[1..4])?;
        let rest = trimmed[4..].trim_start();
        let mut tokens = rest.split(' ').filter(|t| !t.is_empty());

        let mut from = None;
        let mut to = None;
        let mut features = Vec::new();
        let mut params = Vec::new();

        match msg_type {
            AdcType::Broadcast | AdcType::Echo | AdcType::Direct | AdcType::Feature => {
                from = tokens.next().map(|s| s.to_string());
                if matches!(msg_type, AdcType::Echo | AdcType::Direct) {
                    to = tokens.next().map(|s| s.to_string());
                }
                if msg_type == AdcType::Feature {
                    for tok in tokens.by_ref() {
                        if tok.starts_with('+') || tok.starts_with('-') {
                            features.push(tok.to_string());
                        } else {
                            params.push(unescape_adc(tok));
                            break;
                        }
                    }
                }
            }
            AdcType::Hub | AdcType::Info | AdcType::Client | AdcType::Udp => {}
        }

        for tok in tokens {
            params.push(unescape_adc(tok));
        }

        Ok(Self {
            msg_type,
            command,
            from,
            to,
            features,
            params,
        })
    }
}

impl FromStr for AdcMessage {
    type Err = ProtoError;
    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s)
    }
}

impl fmt::Display for AdcMessage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.to_wire().trim_end_matches('\n'))
    }
}

/// Computes an ADC `KEYP` fingerprint (`SHA256/<base32>`) from a DER-encoded X.509 certificate.
pub fn compute_keyprint(der_cert: &[u8]) -> String {
    let digest = Sha256::digest(der_cert);
    format!("SHA256/{}", encode_base32(&digest))
}

/// Verifies a peer DER certificate against an expected `SHA256/<base32>` keyprint (case-insensitive).
pub fn verify_keyprint(der_cert: &[u8], expected: &str) -> bool {
    let actual = compute_keyprint(der_cert);
    actual.eq_ignore_ascii_case(expected.trim())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_non_ascii_header() {
        assert!(AdcMessage::parse("IST� AB").is_err());
    }

    #[test]
    fn adc_roundtrip_and_escaping() {
        let mut msg = AdcMessage::new(AdcType::Broadcast, AdcCommand::Msg).with_from("AAAA");
        msg.add_param("hello world\nline2\\end");
        msg.add_named("FO", "adcs://backup.example.org:16591");
        let wire = msg.to_wire();
        assert!(wire.ends_with('\n'));
        let parsed = AdcMessage::parse(&wire).unwrap();
        assert_eq!(parsed.msg_type, AdcType::Broadcast);
        assert_eq!(parsed.command, AdcCommand::Msg);
        assert_eq!(parsed.from.as_deref(), Some("AAAA"));
        assert_eq!(parsed.params[0], "hello world\nline2\\end");
        assert_eq!(
            parsed.get_named("FO"),
            Some("adcs://backup.example.org:16591")
        );
    }

    #[test]
    fn keyprint_roundtrip() {
        let fake_der = b"X509-DER-CERT-TEST";
        let kp = compute_keyprint(fake_der);
        assert!(kp.starts_with("SHA256/"));
        assert!(verify_keyprint(fake_der, &kp.to_ascii_lowercase()));
        assert!(!verify_keyprint(b"other", &kp));
    }
}

//! NMDC protocol codec: `$Lock`/`$Key`, entity escaping, strict per-hub encoding, and command parsing.

use crate::ProtoError;
use encoding_rs::Encoding;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;

/// Per-hub text encoding (enforced strictly to prevent UTF-8 nick spoofing).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NmdcEncoding {
    label: String,
}

impl Default for NmdcEncoding {
    fn default() -> Self {
        Self::utf8()
    }
}

impl NmdcEncoding {
    pub fn utf8() -> Self {
        Self {
            label: "UTF-8".to_string(),
        }
    }

    pub fn windows_1251() -> Self {
        Self {
            label: "windows-1251".to_string(),
        }
    }

    pub fn from_label(label: &str) -> Self {
        let trimmed = label.trim();
        let canonical = match trimmed.to_ascii_lowercase().as_str() {
            "" | "utf-8" | "utf8" => "UTF-8",
            "cp1251" | "windows-1251" | "win1251" => "windows-1251",
            "cp1252" | "windows-1252" | "latin1" | "iso-8859-1" => "windows-1252",
            "cp1250" | "windows-1250" => "windows-1250",
            "cp866" | "ibm866" => "IBM866",
            "koi8-r" | "koi8r" => "KOI8-R",
            _ => {
                if let Some(enc) = Encoding::for_label(trimmed.as_bytes()) {
                    return Self {
                        label: enc.name().to_string(),
                    };
                }
                "UTF-8"
            }
        };
        Self {
            label: canonical.to_string(),
        }
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    pub fn encoding(&self) -> &'static Encoding {
        Encoding::for_label(self.label.as_bytes()).unwrap_or(encoding_rs::UTF_8)
    }

    pub fn decode(&self, bytes: &[u8]) -> String {
        let (cow, _, _) = self.encoding().decode(bytes);
        cow.into_owned()
    }

    pub fn encode(&self, text: &str) -> Vec<u8> {
        let (cow, _, _) = self.encoding().encode(text);
        match cow {
            Cow::Borrowed(b) => b.to_vec(),
            Cow::Owned(v) => v,
        }
    }
}

#[inline]
fn is_extra_key_byte(b: u8) -> bool {
    matches!(b, 0 | 5 | 36 | 96 | 124 | 126)
}

/// Checks whether a `$Lock` string advertises extended protocol support.
pub fn is_extended_lock(lock: &[u8]) -> bool {
    lock.starts_with(b"EXTENDEDPROTOCOL")
}

/// Computes the NMDC `$Key` response for a given `$Lock` challenge.
pub fn lock_to_key(lock: &[u8]) -> Vec<u8> {
    if lock.len() < 3 {
        return Vec::new();
    }
    let mut raw = vec![0u8; lock.len()];
    let mut v = lock[0] ^ 5;
    raw[0] = v.rotate_left(4);
    for i in 1..lock.len() {
        v = lock[i] ^ lock[i - 1];
        raw[i] = v.rotate_left(4);
    }
    raw[0] ^= raw[lock.len() - 1];

    let mut out = Vec::with_capacity(raw.len() + 16);
    for b in raw {
        if is_extra_key_byte(b) {
            out.extend_from_slice(format!("/%DCN{b:03}%/").as_bytes());
        } else {
            out.push(b);
        }
    }
    out
}

/// Escapes NMDC control characters (`&`, `$`, `|`).
pub fn escape_nmdc(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for c in input.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '$' => out.push_str("&#36;"),
            '|' => out.push_str("&#124;"),
            _ => out.push(c),
        }
    }
    out
}

/// Unescapes NMDC entities (`&amp;`, `&#36;`, `&#124;`).
pub fn unescape_nmdc(input: &str) -> String {
    input
        .replace("&#36;", "$")
        .replace("&#124;", "|")
        .replace("&amp;", "&")
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NmdcMyInfo {
    pub nick: String,
    pub description: String,
    pub tag: String,
    pub connection: String,
    pub flag: u8,
    pub email: String,
    pub share_size: u64,
    pub slots: Option<u32>,
    pub active: Option<bool>,
    pub active_ipv6: Option<bool>,
    pub client_version: Option<String>,
}

impl NmdcMyInfo {
    /// Parses the payload after `$MyINFO $ALL `.
    pub fn parse(payload: &str) -> Result<Self, ProtoError> {
        let (nick, rest) = payload
            .split_once(' ')
            .ok_or_else(|| ProtoError::InvalidNmdc("MyINFO missing nick".into()))?;
        let parts: Vec<&str> = rest.split('$').collect();
        if parts.len() < 5 {
            return Err(ProtoError::InvalidNmdc("MyINFO too few $ segments".into()));
        }
        let desc_raw = parts[0];
        let (description, tag) = if let Some(idx) = desc_raw.rfind('<') {
            if desc_raw.ends_with('>') {
                (desc_raw[..idx].to_string(), desc_raw[idx..].to_string())
            } else {
                (desc_raw.to_string(), String::new())
            }
        } else {
            (desc_raw.to_string(), String::new())
        };

        let conn_raw = parts[2];
        let (connection, flag) = if let Some((last_idx, _)) = conn_raw.char_indices().last() {
            let b = conn_raw.as_bytes()[conn_raw.len() - 1];
            if b <= 15 {
                (conn_raw[..last_idx].to_string(), b)
            } else {
                (conn_raw.to_string(), 1)
            }
        } else {
            (String::new(), 1)
        };

        let email = parts[3].to_string();
        let share_size = parts[4].trim().parse::<u64>().unwrap_or(0);

        let mut slots = None;
        let mut active = None;
        let mut active_ipv6 = None;
        let mut client_version = None;
        if tag.starts_with('<') && tag.ends_with('>') {
            let inner = &tag[1..tag.len() - 1];
            if let Some((ver, meta)) = inner.split_once(' ') {
                client_version = Some(ver.to_string());
                for item in meta.split(',') {
                    if let Some(m) = item.strip_prefix("M:") {
                        let mut modes = m.bytes();
                        active = modes.next().and_then(|mode| match mode {
                            b'A' | b'a' => Some(true),
                            b'P' | b'p' | b'5' => Some(false),
                            _ => None,
                        });
                        active_ipv6 = modes.next().and_then(|mode| match mode {
                            b'A' | b'a' => Some(true),
                            b'P' | b'p' | b'5' => Some(false),
                            _ => None,
                        });
                    } else if let Some(s) = item.strip_prefix("S:") {
                        slots = s.parse::<u32>().ok();
                    }
                }
            }
        }

        Ok(Self {
            nick: nick.to_string(),
            description: unescape_nmdc(&description),
            tag,
            connection,
            flag,
            email: unescape_nmdc(&email),
            share_size,
            slots,
            active,
            active_ipv6,
            client_version,
        })
    }

    pub fn format_wire(&self) -> String {
        let desc = escape_nmdc(&self.description);
        let email = escape_nmdc(&self.email);
        let flag_char = (self.flag.max(1)) as char;
        format!(
            "$MyINFO $ALL {} {}{}$ ${}{}${}${}$|",
            self.nick, desc, self.tag, self.connection, flag_char, email, self.share_size
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum NmdcCommand {
    Lock {
        lock: Vec<u8>,
        pk: String,
    },
    Supports(Vec<String>),
    Key(Vec<u8>),
    ValidateNick(String),
    GetPass,
    MyPass(String),
    BadPass,
    LogedIn(String),
    Version(String),
    GetNickList,
    Hello(String),
    Quit(String),
    NickList(Vec<String>),
    OpList(Vec<String>),
    BotList(Vec<String>),
    HubName(String),
    HubTopic(String),
    MyInfo(NmdcMyInfo),
    UserIp(Vec<(String, String)>),
    ConnectToMe {
        nick: String,
        address: String,
        port: u16,
        tls: bool,
    },
    RevConnectToMe {
        from: String,
        to: String,
    },
    Search {
        source: String,
        params: String,
    },
    SearchResult {
        nick: String,
        path: String,
        size: u64,
        is_dir: bool,
        free_slots: u32,
        total_slots: u32,
        tth: Option<String>,
        hub_info: String,
    },
    Chat {
        nick: String,
        message: String,
    },
    PrivateMessage {
        to: String,
        from: String,
        message: String,
    },
    ForceMove(String),
    HubIsFull,
    ValidateDenied,
    MyNick(String),
    Direction {
        dir: String,
        number: u32,
    },
    AdcGet {
        kind: String,
        identifier: String,
        start: u64,
        bytes: i64,
        zlib: bool,
    },
    AdcSnd {
        kind: String,
        identifier: String,
        start: u64,
        bytes: u64,
        zlib: bool,
    },
    MaxedOut,
    Error(String),
    UserCommand(String),
    Raw(String),
}

impl NmdcCommand {
    /// Parses a single NMDC command frame (without trailing `|`) using the hub's strict encoding.
    pub fn myinfo_status_offset(frame: &[u8]) -> Option<usize> {
        let payload = frame.strip_prefix(b"$MyINFO $ALL ")?;
        let offset = frame.len() - payload.len();
        let mut separators = payload
            .iter()
            .enumerate()
            .filter(|(_, byte)| **byte == b'$');
        let (before, _) = separators.nth(1)?;
        let (after, _) = separators.next()?;
        (after > before + 1).then_some(offset + after - 1)
    }

    pub fn parse_bytes(frame: &[u8], encoding: &NmdcEncoding) -> Self {
        if let Some(rest) = frame.strip_prefix(b"$Lock ") {
            let (lock, pk) = match rest.windows(4).position(|w| w == b" Pk=") {
                Some(idx) => (&rest[..idx], encoding.decode(&rest[idx + 4..])),
                None => (rest, String::new()),
            };
            return Self::Lock {
                lock: lock.to_vec(),
                pk,
            };
        }
        if let Some(rest) = frame.strip_prefix(b"$Key ") {
            return Self::Key(rest.to_vec());
        }

        if let Some(offset) = Self::myinfo_status_offset(frame) {
            let mut text = frame.to_vec();
            text[offset] = 1;
            let decoded = encoding.decode(&text);
            if let Some(Ok(mut info)) = decoded.strip_prefix("$MyINFO $ALL ").map(NmdcMyInfo::parse)
            {
                info.flag = frame[offset];
                return Self::MyInfo(info);
            }
        }
        let line = encoding.decode(frame);
        Self::parse_str(&line)
    }

    pub fn parse_str(line: &str) -> Self {
        if !line.starts_with('$') {
            if let Some(rest) = line.strip_prefix('<') {
                if let Some((nick, msg)) = rest.split_once("> ") {
                    return Self::Chat {
                        nick: nick.to_string(),
                        message: unescape_nmdc(msg),
                    };
                }
            }
            return Self::Chat {
                nick: String::new(),
                message: unescape_nmdc(line),
            };
        }

        if let Some(rest) = line.strip_prefix("$Supports ") {
            let list = rest.split_whitespace().map(|s| s.to_string()).collect();
            return Self::Supports(list);
        }
        if let Some(rest) = line.strip_prefix("$Hello ") {
            return Self::Hello(rest.trim().to_string());
        }
        if let Some(rest) = line.strip_prefix("$Quit ") {
            return Self::Quit(rest.trim().to_string());
        }
        if let Some(rest) = line.strip_prefix("$NickList ") {
            let list = rest
                .split("$$")
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .collect();
            return Self::NickList(list);
        }
        if let Some(rest) = line.strip_prefix("$OpList ") {
            let list = rest
                .split("$$")
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .collect();
            return Self::OpList(list);
        }
        if let Some(rest) = line.strip_prefix("$BotList ") {
            let list = rest
                .split("$$")
                .filter(|s| !s.is_empty())
                .map(|s| s.to_string())
                .collect();
            return Self::BotList(list);
        }
        if let Some(rest) = line.strip_prefix("$HubName ") {
            return Self::HubName(unescape_nmdc(rest));
        }
        if let Some(rest) = line.strip_prefix("$HubTopic ") {
            return Self::HubTopic(unescape_nmdc(rest));
        }
        if let Some(rest) = line.strip_prefix("$MyINFO $ALL ") {
            if let Ok(info) = NmdcMyInfo::parse(rest) {
                return Self::MyInfo(info);
            }
        }
        if let Some(rest) = line.strip_prefix("$UserIP ") {
            let pairs = rest
                .split("$$")
                .filter_map(|entry| entry.split_once(' '))
                .map(|(n, ip)| (n.to_string(), ip.trim().to_string()))
                .collect();
            return Self::UserIp(pairs);
        }
        if let Some(rest) = line.strip_prefix("$ConnectToMe ") {
            let mut parts = rest.split_whitespace();
            if let (Some(nick), Some(addr_port), None) = (parts.next(), parts.next(), parts.next())
            {
                let tls = addr_port.ends_with('S');
                let clean = addr_port.trim_end_matches('S');
                if let Some((addr, port_s)) = clean.rsplit_once(':') {
                    if let Ok(port) = port_s.parse::<u16>() {
                        return Self::ConnectToMe {
                            nick: nick.to_string(),
                            address: addr.trim_matches(|c| c == '[' || c == ']').to_string(),
                            port,
                            tls,
                        };
                    }
                }
            }
        }
        if let Some(rest) = line.strip_prefix("$RevConnectToMe ") {
            if let Some((from, to)) = rest.split_once(' ') {
                return Self::RevConnectToMe {
                    from: from.to_string(),
                    to: to.trim().to_string(),
                };
            }
        }
        if let Some(rest) = line.strip_prefix("$Search ") {
            if let Some((source, params)) = rest.split_once(' ') {
                return Self::Search {
                    source: source.to_string(),
                    params: params.to_string(),
                };
            }
        }
        if let Some(rest) = line.strip_prefix("$SR ") {
            if let Some(sr) = parse_sr(rest) {
                return sr;
            }
        }
        if let Some(rest) = line.strip_prefix("$To: ") {
            // $To: <to> From: <from> $<from> <msg>
            if let Some((to, after_to)) = rest.split_once(" From: ") {
                if let Some((from, msg_part)) = after_to.split_once(" $") {
                    let msg = msg_part
                        .strip_prefix(&format!("<{from}> "))
                        .unwrap_or(msg_part);
                    return Self::PrivateMessage {
                        to: to.to_string(),
                        from: from.to_string(),
                        message: unescape_nmdc(msg),
                    };
                }
            }
        }
        if let Some(rest) = line.strip_prefix("$ForceMove ") {
            return Self::ForceMove(rest.trim().to_string());
        }
        if let Some(rest) = line.strip_prefix("$LogedIn ") {
            return Self::LogedIn(rest.trim().to_string());
        }
        if line == "$GetPass" {
            return Self::GetPass;
        }
        if line == "$BadPass" {
            return Self::BadPass;
        }
        if line == "$HubIsFull" {
            return Self::HubIsFull;
        }
        if line == "$ValidateDenide" {
            return Self::ValidateDenied;
        }
        if let Some(rest) = line.strip_prefix("$MyNick ") {
            return Self::MyNick(rest.trim().to_string());
        }
        if let Some(rest) = line.strip_prefix("$Direction ") {
            if let Some((dir, num)) = rest.split_once(' ') {
                return Self::Direction {
                    dir: dir.to_string(),
                    number: num.trim().parse().unwrap_or(0),
                };
            }
        }
        if let Some(rest) = line.strip_prefix("$ADCGET ") {
            let parts: Vec<&str> = rest.split_whitespace().collect();
            if parts.len() >= 4 {
                return Self::AdcGet {
                    kind: parts[0].to_string(),
                    identifier: parts[1].to_string(),
                    start: parts[2].parse().unwrap_or(0),
                    bytes: parts[3].parse().unwrap_or(-1),
                    zlib: parts.get(4).is_some_and(|&s| s == "ZL1"),
                };
            }
        }
        if let Some(rest) = line.strip_prefix("$ADCSND ") {
            let parts: Vec<&str> = rest.split_whitespace().collect();
            if parts.len() >= 4 {
                return Self::AdcSnd {
                    kind: parts[0].to_string(),
                    identifier: parts[1].to_string(),
                    start: parts[2].parse().unwrap_or(0),
                    bytes: parts[3].parse().unwrap_or(0),
                    zlib: parts.get(4).is_some_and(|&s| s == "ZL1"),
                };
            }
        }
        if line == "$MaxedOut" || line.starts_with("$MaxedOut ") {
            return Self::MaxedOut;
        }
        if let Some(rest) = line.strip_prefix("$Error ") {
            return Self::Error(rest.to_string());
        }
        if let Some(rest) = line.strip_prefix("$UserCommand ") {
            return Self::UserCommand(rest.to_string());
        }
        Self::Raw(line.to_string())
    }
}

fn parse_sr(rest: &str) -> Option<NmdcCommand> {
    let (nick, after_nick) = rest.split_once(' ')?;
    let (first, rest) = after_nick.split_once('\x05')?;
    // In a file result the size follows the first separator. Directory results put
    // the slot counts immediately after the path and omit the size separator.
    let (path, size, slots, hub_part) =
        match rest.split_once('\x05').and_then(|(size_slots, hub)| {
            let (size, slots) = size_slots.split_once(' ')?;
            Some((size.parse::<u64>().ok()?, slots, hub))
        }) {
            Some((size, slots, hub)) => (first, Some(size), slots, hub),
            None => {
                let (path, slots) = first.rsplit_once(' ')?;
                (path, None, slots, rest)
            }
        };
    let (free, total) = slots.split_once('/')?;
    let free_slots = free.parse().ok()?;
    let total_slots = total.parse().ok()?;
    let path = unescape_nmdc(path);

    let tth = hub_part
        .strip_prefix("TTH:")
        .and_then(|s| s.split_whitespace().next())
        .map(|s| s.to_string());

    Some(NmdcCommand::SearchResult {
        nick: nick.to_string(),
        path,
        size: size.unwrap_or(0),
        is_dir: size.is_none(),
        free_slots,
        total_slots,
        tth,
        hub_info: hub_part.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn myinfo_status_is_binary_under_utf8() {
        let command = NmdcCommand::parse_bytes(
            b"$MyINFO $ALL Peer <Test V:1,M:A,H:1/0/0,S:1>$ $100\x91$$0$",
            &NmdcEncoding::utf8(),
        );
        assert!(
            matches!(command, NmdcCommand::MyInfo(info) if info.flag == 0x91 && info.connection == "100")
        );
    }

    #[test]
    fn parses_file_and_directory_search_results() {
        let file = NmdcCommand::parse_str(
            "$SR peer Открытые данные\\пример.txt\x0542 1/5\x05TTH:ABC (hub:411)\x05me",
        );
        assert!(matches!(
            file,
            NmdcCommand::SearchResult {
                size: 42,
                is_dir: false,
                free_slots: 1,
                total_slots: 5,
                ..
            }
        ));
        let dir =
            NmdcCommand::parse_str("$SR peer Открытые данные 2/5\x05Example Hub (hub:411)\x05me");
        assert!(
            matches!(dir, NmdcCommand::SearchResult { path, size: 0, is_dir: true, free_slots: 2, .. } if path == "Открытые данные")
        );
    }

    #[test]
    fn lock_to_key_and_extended_check() {
        let lock = b"EXTENDEDPROTOCOLABCABCABCABCABCABC";
        assert!(is_extended_lock(lock));
        let key = lock_to_key(lock);
        assert!(!key.is_empty());
        assert!(!key.contains(&b'$'));
        assert!(!key.contains(&b'|'));
    }

    #[test]
    fn nmdc_escaping_roundtrip() {
        let raw = "hello $world | foo & bar";
        let esc = escape_nmdc(raw);
        assert_eq!(esc, "hello &#36;world &#124; foo &amp; bar");
        assert_eq!(unescape_nmdc(&esc), raw);
    }

    #[test]
    fn cp1251_strict_encoding() {
        let enc = NmdcEncoding::from_label("cp1251");
        let text = "Привет";
        let bytes = enc.encode(text);
        assert_eq!(enc.decode(&bytes), text);
        // Must differ from UTF-8 bytes so spoofing is impossible
        assert_ne!(bytes, text.as_bytes());
    }

    #[test]
    fn parse_myinfo_and_chat() {
        let cmd = NmdcCommand::parse_str(
            "$MyINFO $ALL Alice Hi!<DC++ V:0.884,M:A,H:1/0/0,S:5>$ $100\x01$a@b.c$123456$",
        );
        match cmd {
            NmdcCommand::MyInfo(info) => {
                assert_eq!(info.nick, "Alice");
                assert_eq!(info.share_size, 123456);
                assert_eq!(info.slots, Some(5));
                assert_eq!(info.active, Some(true));
            }
            _ => panic!("expected MyInfo"),
        }

        let pm = NmdcCommand::parse_str("$To: Alice From: Bob $<Bob> hello &#124; world");
        match pm {
            NmdcCommand::PrivateMessage { to, from, message } => {
                assert_eq!(to, "Alice");
                assert_eq!(from, "Bob");
                assert_eq!(message, "hello | world");
            }
            _ => panic!("expected PM"),
        }
    }
}

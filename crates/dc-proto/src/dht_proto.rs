//! StrongDC++ Kademlia DHT packet codec (zlib + RC4 + UDP key), XML node lists, and KBucket routing.

use crate::base32::Hash192;
use crate::cid::Cid;
use crate::tiger::tiger_digest;
use crate::ProtoError;
use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::Compression;
use quick_xml::events::Event;
use quick_xml::Reader;
use rand::Rng;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::Ipv4Addr;
use std::str::FromStr;

pub const ADC_PACKET_HEADER: u8 = b'U';
pub const ADC_PACKED_PACKET_HEADER: u8 = 0xC1;
pub const ADC_PACKET_FOOTER: u8 = b'\n';
pub const MAGICVALUE_UDP: u8 = 0x5B;
pub const DEFAULT_K_BUCKET_SIZE: usize = 10;

/// Minimal safe-Rust RC4 stream cipher solely for StrongDC++ DHT wire compatibility.
fn rc4_apply(key: &[u8], data: &mut [u8]) {
    let mut s = [0u8; 256];
    for (i, item) in s.iter_mut().enumerate() {
        *item = i as u8;
    }
    let mut j: u8 = 0;
    for i in 0..256 {
        j = j.wrapping_add(s[i]).wrapping_add(key[i % key.len()]);
        s.swap(i, j as usize);
    }
    let mut i: u8 = 0;
    j = 0;
    for b in data.iter_mut() {
        i = i.wrapping_add(1);
        j = j.wrapping_add(s[i as usize]);
        s.swap(i as usize, j as usize);
        let k = s[(s[i as usize].wrapping_add(s[j as usize])) as usize];
        *b ^= k;
    }
}

/// Derives the per-peer UDP key sent in StrongDC++ DHT `UK` parameter.
pub fn get_udp_key(my_dht_key: &Cid, target_ip: &str) -> Cid {
    let mut buf = Vec::with_capacity(24 + target_ip.len());
    buf.extend_from_slice(my_dht_key.as_bytes());
    buf.extend_from_slice(target_ip.as_bytes());
    Cid(Hash192(tiger_digest(&buf)))
}

/// Encodes an ADC UDP DHT command line (optionally zlib-compressed and RC4-encrypted).
pub fn encode_dht_packet(
    adc_line: &str,
    target_cid: &Cid,
    udp_key: Option<&Cid>,
) -> Result<Vec<u8>, ProtoError> {
    let mut payload = adc_line.as_bytes().to_vec();
    if !payload.ends_with(&[ADC_PACKET_FOOTER]) {
        payload.push(ADC_PACKET_FOOTER);
    }

    // Attempt zlib compression; only keep if strictly smaller.
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    encoder.write_all(&payload)?;
    let compressed = encoder.finish()?;
    let mut frame = if compressed.len() + 1 < payload.len() {
        let mut v = Vec::with_capacity(1 + compressed.len());
        v.push(ADC_PACKED_PACKET_HEADER);
        v.extend_from_slice(&compressed);
        v
    } else {
        payload
    };

    if let Some(uk) = udp_key {
        let mut key_in = [0u8; 48];
        key_in[..24].copy_from_slice(uk.as_bytes());
        key_in[24..].copy_from_slice(target_cid.as_bytes());
        let rc4_key = tiger_digest(&key_in);

        let mut rng = rand::thread_rng();
        let mut marker: u8 = rng.gen();
        if marker == ADC_PACKET_HEADER || marker == ADC_PACKED_PACKET_HEADER {
            marker = marker.wrapping_add(1);
        }

        let mut encrypted = Vec::with_capacity(2 + frame.len());
        encrypted.push(marker);
        encrypted.push(MAGICVALUE_UDP);
        encrypted.extend_from_slice(&frame);
        rc4_apply(&rc4_key, &mut encrypted[1..]);
        frame = encrypted;
    }

    Ok(frame)
}

/// Decodes an incoming StrongDC++ DHT packet. Returns `(adc_line, udp_key_was_valid)`.
pub fn decode_dht_packet(
    raw: &[u8],
    my_cid: &Cid,
    my_udp_key_for_remote: &Cid,
) -> Result<(String, bool), ProtoError> {
    if raw.len() < 2 {
        return Err(ProtoError::InvalidDhtPacket("packet too short".into()));
    }

    let (plaintext, udp_key_valid) =
        if raw[0] == ADC_PACKET_HEADER || raw[0] == ADC_PACKED_PACKET_HEADER {
            (raw.to_vec(), false)
        } else {
            // Attempt 1: Tiger(udp_key || my_cid)
            let mut key1_in = [0u8; 48];
            key1_in[..24].copy_from_slice(my_udp_key_for_remote.as_bytes());
            key1_in[24..].copy_from_slice(my_cid.as_bytes());
            let key1 = tiger_digest(&key1_in);
            let mut buf1 = raw[1..].to_vec();
            rc4_apply(&key1, &mut buf1);
            if buf1.first() == Some(&MAGICVALUE_UDP) {
                (buf1[1..].to_vec(), true)
            } else {
                // Attempt 2: Tiger(my_cid) fallback
                let key2 = tiger_digest(my_cid.as_bytes());
                let mut buf2 = raw[1..].to_vec();
                rc4_apply(&key2, &mut buf2);
                if buf2.first() == Some(&MAGICVALUE_UDP) {
                    (buf2[1..].to_vec(), false)
                } else {
                    return Err(ProtoError::InvalidDhtPacket(
                        "failed to decrypt DHT packet".into(),
                    ));
                }
            }
        };

    let decompressed = if plaintext.first() == Some(&ADC_PACKED_PACKET_HEADER) {
        let mut decoder = ZlibDecoder::new(&plaintext[1..]);
        let mut out = Vec::new();
        decoder
            .read_to_end(&mut out)
            .map_err(|e| ProtoError::InvalidDhtPacket(format!("zlib error: {e}")))?;
        out
    } else {
        plaintext
    };

    if decompressed.first() != Some(&ADC_PACKET_HEADER)
        || decompressed.last() != Some(&ADC_PACKET_FOOTER)
    {
        return Err(ProtoError::InvalidDhtPacket(
            "missing U header or LF footer".into(),
        ));
    }

    let s = String::from_utf8(decompressed[..decompressed.len() - 1].to_vec())
        .map_err(|e| ProtoError::InvalidDhtPacket(format!("invalid utf8: {e}")))?;
    Ok((s, udp_key_valid))
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DhtNode {
    pub cid: Cid,
    pub ip: String,
    pub port: u16,
    pub udp_key: Option<Cid>,
    pub verified: bool,
    pub last_seen: u64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DhtSource {
    pub cid: Cid,
    pub ip: String,
    pub port: u16,
    pub size: u64,
    pub partial: bool,
}

/// Parses `<Nodes><Node CID="..." I4="..." U4="..."/><Source .../></Nodes>` XML payloads.
pub fn parse_nodes_xml(xml: &str) -> Result<(Vec<DhtNode>, Vec<DhtSource>), ProtoError> {
    let mut reader = Reader::from_str(xml);
    reader.config_mut().trim_text(true);
    let mut nodes = Vec::new();
    let mut sources = Vec::new();

    loop {
        match reader.read_event() {
            Ok(Event::Empty(e)) | Ok(Event::Start(e)) => {
                let name = e.name();
                if name.as_ref() == b"Node" || name.as_ref() == b"Source" {
                    let mut cid = None;
                    let mut ip = None;
                    let mut port = None;
                    let mut size = 0u64;
                    let mut partial = false;
                    for attr in e.attributes().flatten() {
                        let val = attr.unescape_value().unwrap_or_default();
                        match attr.key.as_ref() {
                            b"CID" => cid = Cid::from_str(&val).ok(),
                            b"I4" => ip = Some(val.into_owned()),
                            b"U4" => port = val.parse::<u16>().ok(),
                            b"SI" => size = val.parse::<u64>().unwrap_or(0),
                            b"PF" => partial = val == "1",
                            _ => {}
                        }
                    }
                    if let (Some(cid), Some(ip), Some(port)) = (cid, ip, port) {
                        if ip.parse::<Ipv4Addr>().is_ok() && port > 0 {
                            if name.as_ref() == b"Node" {
                                nodes.push(DhtNode {
                                    cid,
                                    ip,
                                    port,
                                    udp_key: None,
                                    verified: false,
                                    last_seen: 0,
                                });
                            } else {
                                sources.push(DhtSource {
                                    cid,
                                    ip,
                                    port,
                                    size,
                                    partial,
                                });
                            }
                        }
                    }
                }
            }
            Ok(Event::Eof) => break,
            Err(e) => return Err(ProtoError::Xml(e.to_string())),
            _ => {}
        }
    }

    Ok((nodes, sources))
}

/// Formats a list of nodes as `<Nodes><Node CID="..." I4="..." U4="..."/></Nodes>`.
pub fn format_nodes_xml(nodes: &[DhtNode]) -> String {
    let mut s = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?><Nodes>");
    for n in nodes {
        s.push_str(&format!(
            "<Node CID=\"{}\" I4=\"{}\" U4=\"{}\"/>",
            n.cid, n.ip, n.port
        ));
    }
    s.push_str("</Nodes>");
    s
}

/// Compact Kademlia routing table keyed by XOR distance bucket.
pub struct KBucket {
    self_cid: Cid,
    k: usize,
    nodes: BTreeMap<Cid, DhtNode>,
}

impl KBucket {
    pub fn new(self_cid: Cid, k: usize) -> Self {
        Self {
            self_cid,
            k: k.max(1),
            nodes: BTreeMap::new(),
        }
    }

    pub fn insert(&mut self, node: DhtNode) -> bool {
        if node.cid == self.self_cid || node.port == 0 {
            return false;
        }
        if let Some(existing) = self.nodes.get_mut(&node.cid) {
            existing.ip = node.ip;
            existing.port = node.port;
            if node.udp_key.is_some() {
                existing.udp_key = node.udp_key;
            }
            existing.verified |= node.verified;
            existing.last_seen = existing.last_seen.max(node.last_seen);
            return true;
        }
        // Keep bounded memory footprint (up to 192 * k, practically capped at 1024).
        let cap = (self.k * 64).max(256);
        if self.nodes.len() >= cap {
            if let Some(oldest_cid) = self
                .nodes
                .iter()
                .filter(|(_, n)| !n.verified)
                .min_by_key(|(_, n)| n.last_seen)
                .map(|(cid, _)| *cid)
            {
                self.nodes.remove(&oldest_cid);
            } else {
                return false;
            }
        }
        self.nodes.insert(node.cid, node);
        true
    }

    pub fn remove(&mut self, cid: &Cid) {
        self.nodes.remove(cid);
    }

    pub fn get_closest(&self, target: &Hash192, limit: usize) -> Vec<DhtNode> {
        let mut all: Vec<(&DhtNode, Hash192)> = self
            .nodes
            .values()
            .map(|n| (n, n.cid.0.xor_distance(target)))
            .collect();
        all.sort_by_key(|(_, dist)| *dist);
        all.into_iter()
            .take(limit)
            .map(|(n, _)| n.clone())
            .collect()
    }

    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    pub fn all_nodes(&self) -> Vec<DhtNode> {
        self.nodes.values().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cid::Pid;

    #[test]
    fn dht_packet_rc4_zlib_roundtrip() {
        let my_cid = Pid::generate().to_cid();
        let my_key = Pid::generate().to_cid();
        let udp_key = get_udp_key(&my_key, "127.0.0.1");
        let cmd = format!("UINF {my_cid} VE/0.1 NI/tester SU/ADC0,TCP4,UDP4 UK/{udp_key}");
        let wire = encode_dht_packet(&cmd, &my_cid, Some(&udp_key)).unwrap();
        assert_ne!(wire[0], ADC_PACKET_HEADER);
        assert_ne!(wire[0], ADC_PACKED_PACKET_HEADER);

        let (decoded, key_ok) = decode_dht_packet(&wire, &my_cid, &udp_key).unwrap();
        assert!(key_ok);
        assert_eq!(decoded, cmd);
    }

    #[test]
    fn nodes_xml_and_kbucket() {
        let xml = r#"<?xml version="1.0" encoding="UTF-8"?><Nodes><Node CID="RYJ7IVPRQT7UXC2MQ4TCOCYZTIOJQZUNSSFDU5Q" I4="77.37.136.185" U4="6250"/><Node CID="AMRQ2I3GPCH7FQX46YRVYY2OGHDP3VQ7TKNG2BA" I4="95.246.232.148" U4="6250"/></Nodes>"#;
        let (nodes, sources) = parse_nodes_xml(xml).unwrap();
        assert_eq!(nodes.len(), 2);
        assert!(sources.is_empty());

        let me = Pid::generate().to_cid();
        let mut kb = KBucket::new(me, DEFAULT_K_BUCKET_SIZE);
        for n in nodes {
            kb.insert(n);
        }
        assert_eq!(kb.len(), 2);
        let closest = kb.get_closest(&me.0, 1);
        assert_eq!(closest.len(), 1);
    }
}

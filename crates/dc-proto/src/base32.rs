//! RFC 4648 Base32 (no padding) and 192-bit digest wrapper used for Tiger/TTH/CID/PID.

use crate::ProtoError;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::fmt;
use std::str::FromStr;

const ALPHABET: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// Encodes arbitrary bytes into uppercase unpadded RFC 4648 Base32.
pub fn encode_base32(input: &[u8]) -> String {
    if input.is_empty() {
        return String::new();
    }
    let out_len = (input.len() * 8).div_ceil(5);
    let mut out = String::with_capacity(out_len);
    let mut buf: u32 = 0;
    let mut bits: u32 = 0;
    for &byte in input {
        buf = (buf << 8) | byte as u32;
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(ALPHABET[((buf >> bits) & 0x1F) as usize] as char);
        }
    }
    if bits > 0 {
        out.push(ALPHABET[((buf << (5 - bits)) & 0x1F) as usize] as char);
    }
    out
}

/// Decodes unpadded RFC 4648 Base32 (case-insensitive, ignores trailing `=`).
pub fn decode_base32(input: &str) -> Result<Vec<u8>, ProtoError> {
    let trimmed = input.trim().trim_end_matches('=');
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::with_capacity((trimmed.len() * 5) / 8);
    let mut buf: u32 = 0;
    let mut bits: u32 = 0;
    for b in trimmed.bytes() {
        let val = match b {
            b'A'..=b'Z' => (b - b'A') as u32,
            b'a'..=b'z' => (b - b'a') as u32,
            b'2'..=b'7' => (b - b'2' + 26) as u32,
            _ => {
                return Err(ProtoError::InvalidBase32(format!(
                    "unexpected character {:?}",
                    b as char
                )))
            }
        };
        buf = (buf << 5) | val;
        bits += 5;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    Ok(out)
}

/// Fixed 24-byte (192-bit) digest with 39-char Base32 formatting and Kademlia XOR distance.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Hash192(pub [u8; 24]);

impl Hash192 {
    pub const BYTES: usize = 24;
    pub const BASE32_LEN: usize = 39;

    pub const fn zero() -> Self {
        Self([0u8; 24])
    }

    pub fn is_zero(&self) -> bool {
        self.0.iter().all(|&b| b == 0)
    }

    pub fn as_bytes(&self) -> &[u8; 24] {
        &self.0
    }

    pub fn from_slice(slice: &[u8]) -> Result<Self, ProtoError> {
        if slice.len() != Self::BYTES {
            return Err(ProtoError::InvalidLength {
                expected: Self::BYTES,
                got: slice.len(),
            });
        }
        let mut arr = [0u8; 24];
        arr.copy_from_slice(slice);
        Ok(Self(arr))
    }

    pub fn to_base32(&self) -> String {
        encode_base32(&self.0)
    }

    pub fn to_hex(&self) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut s = String::with_capacity(Self::BYTES * 2);
        for &b in &self.0 {
            s.push(HEX[(b >> 4) as usize] as char);
            s.push(HEX[(b & 0x0F) as usize] as char);
        }
        s
    }

    /// Kademlia XOR distance between two 192-bit identifiers.
    pub fn xor_distance(&self, other: &Self) -> Self {
        let mut out = [0u8; 24];
        for (o, (&a, &b)) in out.iter_mut().zip(self.0.iter().zip(other.0.iter())) {
            *o = a ^ b;
        }
        Self(out)
    }

    /// Index of the most significant differing bit (0..192), or `None` if equal.
    pub fn leading_diff_bit(&self, other: &Self) -> Option<usize> {
        for i in 0..24 {
            let x = self.0[i] ^ other.0[i];
            if x != 0 {
                return Some(i * 8 + x.leading_zeros() as usize);
            }
        }
        None
    }
}

impl fmt::Debug for Hash192 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.to_base32())
    }
}

impl fmt::Display for Hash192 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_base32())
    }
}

impl FromStr for Hash192 {
    type Err = ProtoError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let trimmed = s.trim();
        if trimmed.len() != Self::BASE32_LEN {
            return Err(ProtoError::InvalidBase32(format!(
                "expected {} base32 chars, got {}",
                Self::BASE32_LEN,
                trimmed.len()
            )));
        }
        let bytes = decode_base32(trimmed)?;
        Self::from_slice(&bytes)
    }
}

impl Serialize for Hash192 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_base32())
    }
}

impl<'de> Deserialize<'de> for Hash192 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let s = String::deserialize(deserializer)?;
        Self::from_str(&s).map_err(serde::de::Error::custom)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base32_roundtrip() {
        let data = b"Direct Connect TTH test";
        let enc = encode_base32(data);
        let dec = decode_base32(&enc).unwrap();
        assert_eq!(dec, data);
    }

    #[test]
    fn hash192_xor_and_serde() {
        let a = Hash192([0xAA; 24]);
        let b = Hash192([0x55; 24]);
        assert_eq!(a.xor_distance(&b), Hash192([0xFF; 24]));
        assert_eq!(a.leading_diff_bit(&b), Some(0));
        assert_eq!(a.leading_diff_bit(&a), None);

        let s = a.to_base32();
        assert_eq!(s.len(), 39);
        assert_eq!(Hash192::from_str(&s).unwrap(), a);
    }
}

//! Pure-Rust Direct Connect protocol library:
//! Tiger-192, Merkle/TTH, Base32, CID/PID, NMDC, ADC/ADCS, SUDP, StrongDC++ DHT, Bloom, and Magnet/Hub URLs.

pub mod adc;
pub mod base32;
pub mod bloom;
pub mod cid;
pub mod dht_proto;
pub mod magnet;
pub mod merkle;
pub mod nmdc;
pub mod sudp;
pub mod tiger;
mod tiger_sboxes;

pub use adc::{
    adc_gpa_password_hash, compute_keyprint, sega_group_extensions, sega_matches_extension,
    verify_keyprint, AdcCommand, AdcMessage, AdcType,
};
pub use base32::{decode_base32, encode_base32, Hash192};
pub use bloom::HashBloom;
pub use cid::{Cid, Pid};
pub use dht_proto::{
    decode_dht_packet, encode_dht_packet, format_nodes_xml, get_udp_key, DhtNode, DhtSource,
    KBucket, DEFAULT_K_BUCKET_SIZE,
};
pub use magnet::{HubProtocol, HubUrl, MagnetLink};
pub use merkle::{
    hash_bytes_parallel, TigerTree, TigerTreeHasher, TthValue, BASE_BLOCK_SIZE, DEFAULT_MAX_LEVELS,
};
pub use nmdc::{
    escape_nmdc, is_extended_lock, lock_to_key, unescape_nmdc, NmdcCommand, NmdcEncoding,
    NmdcMyInfo,
};
pub use sudp::{sudp_decrypt, sudp_encrypt};
pub use tiger::{tiger_digest, TigerHash, TIGER_BYTES};

use thiserror::Error;

#[derive(Debug, Error)]
pub enum ProtoError {
    #[error("invalid base32 input: {0}")]
    InvalidBase32(String),
    #[error("invalid hash length: expected {expected} bytes, got {got}")]
    InvalidLength { expected: usize, got: usize },
    #[error("invalid NMDC command: {0}")]
    InvalidNmdc(String),
    #[error("invalid ADC command: {0}")]
    InvalidAdc(String),
    #[error("invalid DHT packet: {0}")]
    InvalidDhtPacket(String),
    #[error("SUDP crypto error: {0}")]
    SudpCrypto(String),
    #[error("invalid URL: {0}")]
    InvalidUrl(String),
    #[error("invalid magnet URI: {0}")]
    InvalidMagnet(String),
    #[error("XML error: {0}")]
    Xml(String),
    #[error("IO error: {0}")]
    Io(#[from] std::io::Error),
}

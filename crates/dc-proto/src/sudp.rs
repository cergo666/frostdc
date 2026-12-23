//! ADC `SUDP` (Encrypted UDP Search Result) using AES-128-CBC with random 16-byte IV prefix.

use crate::ProtoError;
use aes::cipher::{block_padding::Pkcs7, BlockDecryptMut, BlockEncryptMut, KeyIvInit};
use rand::RngCore;

type Aes128CbcEnc = cbc::Encryptor<aes::Aes128>;
type Aes128CbcDec = cbc::Decryptor<aes::Aes128>;

/// Encrypts an ADC UDP `RES` payload with a 16-byte random IV prepended.
pub fn sudp_encrypt(key: &[u8; 16], plaintext: &[u8]) -> Vec<u8> {
    let mut iv = [0u8; 16];
    rand::thread_rng().fill_bytes(&mut iv);

    let msg_len = plaintext.len();
    let padded_len = (msg_len / 16 + 1) * 16;
    let mut buf = vec![0u8; 16 + padded_len];
    buf[..16].copy_from_slice(&iv);
    buf[16..16 + msg_len].copy_from_slice(plaintext);

    let enc = Aes128CbcEnc::new(key.into(), (&iv).into());
    enc.encrypt_padded_mut::<Pkcs7>(&mut buf[16..], msg_len)
        .expect("buffer sized for PKCS7 padding");
    buf
}

/// Decrypts an ADC `SUDP` payload expecting `[16-byte IV || AES-128-CBC-PKCS7 ciphertext]`.
pub fn sudp_decrypt(key: &[u8; 16], packet: &[u8]) -> Result<Vec<u8>, ProtoError> {
    if packet.len() < 32 || !packet.len().is_multiple_of(16) {
        return Err(ProtoError::SudpCrypto("invalid SUDP packet length".into()));
    }
    let (iv, ciphertext) = packet.split_at(16);
    let mut buf = ciphertext.to_vec();
    let dec = Aes128CbcDec::new(key.into(), iv.into());
    let plain = dec
        .decrypt_padded_mut::<Pkcs7>(&mut buf)
        .map_err(|_| ProtoError::SudpCrypto("decryption or padding check failed".into()))?;
    Ok(plain.to_vec())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sudp_roundtrip_and_tamper_check() {
        let key = [0x42u8; 16];
        let payload =
            b"URES AAAA FNSample.mkv SI12345 SL3/5 TRLWPNACQDBZRYXW3VHJVCJ64QBZNGHOHHHZWCLNQ\n";
        let enc = sudp_encrypt(&key, payload);
        let dec = sudp_decrypt(&key, &enc).unwrap();
        assert_eq!(dec, payload);

        let wrong_key = [0x99u8; 16];
        assert!(sudp_decrypt(&wrong_key, &enc).is_err());
    }
}

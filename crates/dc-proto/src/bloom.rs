//! ADC `BLOM` Bloom filter for compact hub-side TTH search filtering.

use crate::merkle::TthValue;

/// Bloom filter compatible with DC++ / ADC `BLOM` extension.
#[derive(Clone, Debug)]
pub struct HashBloom {
    bits: Vec<u8>,
    k: u32,
    h: u32,
}

impl HashBloom {
    pub fn new(m_bits: usize, k: u32, h: u32) -> Self {
        let bytes = m_bits.div_ceil(8).max(1);
        Self {
            bits: vec![0u8; bytes],
            k,
            h,
        }
    }

    pub fn from_bytes(bits: Vec<u8>, k: u32, h: u32) -> Self {
        Self { bits, k, h }
    }

    pub fn recommended(n_items: usize, h: u32) -> Self {
        // Choose power-of-2 bit size targeting low false positive rate.
        let k = 3u32;
        let target = (n_items.max(1) * 16).next_power_of_two().max(64);
        let max_bits = 1usize << 20; // 128 KiB cap
        Self::new(target.min(max_bits), k, h)
    }

    pub fn insert(&mut self, tth: &TthValue) {
        let bytes = tth.as_bytes();
        let bit_len = self.bits.len() * 8;
        for i in 0..self.k as usize {
            let pos = extract_pos(bytes, i, self.h as usize) % bit_len;
            self.bits[pos / 8] |= 1 << (pos % 8);
        }
    }

    pub fn may_contain(&self, tth: &TthValue) -> bool {
        let bytes = tth.as_bytes();
        let bit_len = self.bits.len() * 8;
        for i in 0..self.k as usize {
            let pos = extract_pos(bytes, i, self.h as usize) % bit_len;
            if (self.bits[pos / 8] & (1 << (pos % 8))) == 0 {
                return false;
            }
        }
        true
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bits
    }

    pub fn k(&self) -> u32 {
        self.k
    }

    pub fn h(&self) -> u32 {
        self.h
    }
}

fn extract_pos(tth: &[u8; 24], index: usize, h: usize) -> usize {
    let start_bit = (index * h) % 192;
    let mut val = 0u64;
    for b in 0..h.min(64) {
        let bit_idx = (start_bit + b) % 192;
        let bit = (tth[bit_idx / 8] >> (bit_idx % 8)) & 1;
        val |= (bit as u64) << b;
    }
    val as usize
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base32::Hash192;

    #[test]
    fn bloom_insert_and_query() {
        let mut bloom = HashBloom::recommended(100, 16);
        let a = Hash192([0x11; 24]);
        let b = Hash192([0x22; 24]);
        let c = Hash192([0x33; 24]);
        bloom.insert(&a);
        bloom.insert(&b);
        assert!(bloom.may_contain(&a));
        assert!(bloom.may_contain(&b));
        // Very unlikely false positive with 1600+ bits and 2 items
        assert!(!bloom.may_contain(&c));
    }
}

//! Eli Biham & Ross Anderson Tiger-192 hash (original Tiger-1 padding `0x01` used by DC++).

use crate::tiger_sboxes::TIGER_TABLE;

pub const TIGER_BYTES: usize = 24;
const BLOCK_SIZE: usize = 64;

#[derive(Clone)]
pub struct TigerHash {
    state: [u64; 3],
    buf: [u8; BLOCK_SIZE],
    buf_len: usize,
    total_len: u64,
}

impl Default for TigerHash {
    fn default() -> Self {
        Self::new()
    }
}

impl TigerHash {
    pub fn new() -> Self {
        Self {
            state: [
                0x0123_4567_89AB_CDEF_u64,
                0xFEDC_BA98_7654_3210_u64,
                0xF096_A5B4_C3B2_E187_u64,
            ],
            buf: [0u8; BLOCK_SIZE],
            buf_len: 0,
            total_len: 0,
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.total_len += data.len() as u64;

        if self.buf_len > 0 {
            let need = BLOCK_SIZE - self.buf_len;
            if data.len() < need {
                self.buf[self.buf_len..self.buf_len + data.len()].copy_from_slice(data);
                self.buf_len += data.len();
                return;
            }
            self.buf[self.buf_len..BLOCK_SIZE].copy_from_slice(&data[..need]);
            let block = self.buf;
            self.compress(&block);
            self.buf_len = 0;
            data = &data[need..];
        }

        while data.len() >= BLOCK_SIZE {
            let block: &[u8; BLOCK_SIZE] = data[..BLOCK_SIZE].try_into().unwrap();
            self.compress(block);
            data = &data[BLOCK_SIZE..];
        }

        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    pub fn finalize(mut self) -> [u8; TIGER_BYTES] {
        // Tiger-1 padding byte is 0x01 (Tiger-2 uses 0x80 and is NOT compatible with DC++ TTH).
        self.buf[self.buf_len] = 0x01;
        let mut i = self.buf_len + 1;

        // Zero-pad up to 56 bytes (or compress full 64-byte block first if > 56).
        if i > 56 {
            self.buf[i..BLOCK_SIZE].fill(0);
            let block = self.buf;
            self.compress(&block);
            i = 0;
        }
        self.buf[i..56].fill(0);

        let bit_len = self.total_len << 3;
        self.buf[56..64].copy_from_slice(&bit_len.to_le_bytes());
        let block = self.buf;
        self.compress(&block);

        let mut out = [0u8; TIGER_BYTES];
        out[0..8].copy_from_slice(&self.state[0].to_le_bytes());
        out[8..16].copy_from_slice(&self.state[1].to_le_bytes());
        out[16..24].copy_from_slice(&self.state[2].to_le_bytes());
        out
    }

    #[inline(always)]
    fn round(a: &mut u64, b: &mut u64, c: &mut u64, x: u64, mul: u64) {
        *c ^= x;
        let cb = c.to_le_bytes();
        let t1 = TIGER_TABLE[cb[0] as usize];
        let t2 = TIGER_TABLE[256 + cb[2] as usize];
        let t3 = TIGER_TABLE[512 + cb[4] as usize];
        let t4 = TIGER_TABLE[768 + cb[6] as usize];
        *a = a.wrapping_sub(t1 ^ t2 ^ t3 ^ t4);

        let t1b = TIGER_TABLE[768 + cb[1] as usize];
        let t2b = TIGER_TABLE[512 + cb[3] as usize];
        let t3b = TIGER_TABLE[256 + cb[5] as usize];
        let t4b = TIGER_TABLE[cb[7] as usize];
        *b = b.wrapping_add(t1b ^ t2b ^ t3b ^ t4b);
        *b = b.wrapping_mul(mul);
    }

    #[inline(always)]
    fn pass(a: &mut u64, b: &mut u64, c: &mut u64, x: &[u64; 8], mul: u64) {
        Self::round(a, b, c, x[0], mul);
        Self::round(b, c, a, x[1], mul);
        Self::round(c, a, b, x[2], mul);
        Self::round(a, b, c, x[3], mul);
        Self::round(b, c, a, x[4], mul);
        Self::round(c, a, b, x[5], mul);
        Self::round(a, b, c, x[6], mul);
        Self::round(b, c, a, x[7], mul);
    }

    #[inline(always)]
    fn key_schedule(x: &mut [u64; 8]) {
        x[0] = x[0].wrapping_sub(x[7] ^ 0xA5A5_A5A5_A5A5_A5A5);
        x[1] ^= x[0];
        x[2] = x[2].wrapping_add(x[1]);
        x[3] = x[3].wrapping_sub(x[2] ^ ((!x[1]) << 19));
        x[4] ^= x[3];
        x[5] = x[5].wrapping_add(x[4]);
        x[6] = x[6].wrapping_sub(x[5] ^ ((!x[4]) >> 23));
        x[7] ^= x[6];
        x[0] = x[0].wrapping_add(x[7]);
        x[1] = x[1].wrapping_sub(x[0] ^ ((!x[7]) << 19));
        x[2] ^= x[1];
        x[3] = x[3].wrapping_add(x[2]);
        x[4] = x[4].wrapping_sub(x[3] ^ ((!x[2]) >> 23));
        x[5] ^= x[4];
        x[6] = x[6].wrapping_add(x[5]);
        x[7] = x[7].wrapping_sub(x[6] ^ 0x0123_4567_89AB_CDEF);
    }

    fn compress(&mut self, block: &[u8; BLOCK_SIZE]) {
        let mut x = [0u64; 8];
        for i in 0..8 {
            x[i] = u64::from_le_bytes(block[i * 8..(i + 1) * 8].try_into().unwrap());
        }

        let (mut a, mut b, mut c) = (self.state[0], self.state[1], self.state[2]);
        let (aa, bb, cc) = (a, b, c);

        Self::pass(&mut a, &mut b, &mut c, &x, 5);
        Self::key_schedule(&mut x);
        Self::pass(&mut c, &mut a, &mut b, &x, 7);
        Self::key_schedule(&mut x);
        Self::pass(&mut b, &mut c, &mut a, &x, 9);

        self.state[0] = a ^ aa;
        self.state[1] = b.wrapping_sub(bb);
        self.state[2] = c.wrapping_add(cc);
    }
}

/// Convenience one-shot Tiger-192 digest.
pub fn tiger_digest(data: &[u8]) -> [u8; TIGER_BYTES] {
    let mut h = TigerHash::new();
    h.update(data);
    h.finalize()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|b| format!("{b:02x}")).collect()
    }

    #[test]
    fn official_tiger_vectors() {
        assert_eq!(
            hex(&tiger_digest(b"")),
            "3293ac630c13f0245f92bbb1766e16167a4e58492dde73f3"
        );
        assert_eq!(
            hex(&tiger_digest(b"abc")),
            "2aab1484e8c158f2bfb8c5ff41b57a525129131c957b5f93"
        );
        assert_eq!(
            hex(&tiger_digest(b"Tiger")),
            "dd00230799f5009fec6debc838bb6a27df2b9d6f110c7937"
        );
        assert_eq!(
            hex(&tiger_digest(
                b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+-"
            )),
            "f71c8583902afb879edfe610f82c0d4786a3a534504486b5"
        );
        assert_eq!(
            hex(&tiger_digest(b"message digest")),
            "d981f8cb78201a950dcf3048751e441c517fca1aa55a29f6"
        );
        assert_eq!(
            hex(&tiger_digest(
                b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789"
            )),
            "8dcea680a17583ee502ba38a3c368651890ffbccdc49a8cc"
        );
        let million_a = vec![b'a'; 1_000_000];
        assert_eq!(
            hex(&tiger_digest(&million_a)),
            "6db0e2729cbead93d715c6a7d36302e9b3cee0d2bc314b41"
        );
    }

    #[test]
    fn incremental_matches_single_shot() {
        let msg = b"The quick brown fox jumps over the lazy dog";
        let expected = tiger_digest(msg);

        let mut h = TigerHash::new();
        for chunk in msg.chunks(1) {
            h.update(chunk);
        }
        assert_eq!(h.finalize(), expected);

        let data = vec![b'X'; 128];
        let mut h2 = TigerHash::new();
        h2.update(&data[..64]);
        h2.update(&data[64..]);
        assert_eq!(h2.finalize(), tiger_digest(&data));
    }
}

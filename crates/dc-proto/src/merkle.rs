//! Tiger Tree Hash (TTH) Merkle tree compatible with DC++ / ADC / NMDC / DHT.

use crate::base32::Hash192;
use crate::tiger::{TigerHash, TIGER_BYTES};
use rayon::prelude::*;

pub type TthValue = Hash192;

/// Base leaf chunk size in bytes for TTH.
pub const BASE_BLOCK_SIZE: u64 = 1024;
/// Standard DC++ maximum stored tree depth (512 leaves = 2^(10-1)).
pub const DEFAULT_MAX_LEVELS: u32 = 10;

/// Computes the leaf hash: `Tiger(0x00 || data)`.
#[inline]
pub fn hash_leaf(data: &[u8]) -> TthValue {
    let mut h = TigerHash::new();
    h.update(&[0x00]);
    h.update(data);
    Hash192(h.finalize())
}

/// Computes an internal Merkle node hash: `Tiger(0x01 || left || right)`.
#[inline]
pub fn combine_nodes(left: &TthValue, right: &TthValue) -> TthValue {
    let mut h = TigerHash::new();
    h.update(&[0x01]);
    h.update(left.as_bytes());
    h.update(right.as_bytes());
    Hash192(h.finalize())
}

/// Calculates the leaf block size stored for a file of `file_size` bytes with `max_levels`.
pub fn calc_block_size(file_size: u64, max_levels: u32) -> u64 {
    let mut tmp = BASE_BLOCK_SIZE;
    let max_hashes = 1u64 << max_levels.saturating_sub(1);
    while max_hashes.saturating_mul(tmp) < file_size {
        tmp = tmp.saturating_mul(2);
    }
    tmp
}

/// Number of blocks needed for `file_size` at `block_size` (always >= 1).
pub fn calc_blocks(file_size: u64, block_size: u64) -> usize {
    if file_size == 0 || block_size == 0 {
        return 1;
    }
    file_size.div_ceil(block_size) as usize
}

/// Complete Tiger Tree Hash with stored leaves for `TTHL` exchange and segment verification.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TigerTree {
    pub file_size: u64,
    pub block_size: u64,
    pub root: TthValue,
    pub leaves: Vec<TthValue>,
}

impl TigerTree {
    /// Builds a tree from serialized raw leaf bytes (multiples of 24 bytes).
    pub fn from_leaf_bytes(file_size: u64, block_size: u64, data: &[u8]) -> Option<Self> {
        let count = calc_blocks(file_size, block_size);
        if data.len() != count * TIGER_BYTES {
            return None;
        }
        let mut leaves = Vec::with_capacity(count);
        for &chunk in data.as_chunks::<TIGER_BYTES>().0 {
            leaves.push(Hash192(chunk));
        }
        let root = calc_root(&leaves, file_size, block_size);
        Some(Self {
            file_size,
            block_size,
            root,
            leaves,
        })
    }

    pub fn leaf_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.leaves.len() * TIGER_BYTES);
        for leaf in &self.leaves {
            out.extend_from_slice(leaf.as_bytes());
        }
        out
    }

    /// Verifies a full segment corresponding to `leaves[leaf_index]`.
    pub fn verify_segment(&self, leaf_index: usize, data: &[u8]) -> bool {
        let Some(expected) = self.leaves.get(leaf_index) else {
            return false;
        };
        let computed = compute_subtree_root(data);
        &computed == expected
    }
}

/// Computes the Merkle root of a byte slice (treating it as 1024-byte base leaves).
pub fn compute_subtree_root(data: &[u8]) -> TthValue {
    if data.is_empty() {
        return hash_leaf(&[]);
    }
    let mut nodes: Vec<TthValue> = data
        .chunks(BASE_BLOCK_SIZE as usize)
        .map(hash_leaf)
        .collect();
    reduce_all(&mut nodes)
}

fn reduce_all(nodes: &mut Vec<TthValue>) -> TthValue {
    if nodes.is_empty() {
        return hash_leaf(&[]);
    }
    while nodes.len() > 1 {
        let mut next = Vec::with_capacity(nodes.len().div_ceil(2));
        let (pairs, rem) = nodes.as_chunks::<2>();
        for pair in pairs {
            next.push(combine_nodes(&pair[0], &pair[1]));
        }
        if let Some(last) = rem.first() {
            next.push(*last);
        }
        *nodes = next;
    }
    nodes[0]
}

fn calc_root(leaves: &[TthValue], file_size: u64, block_size: u64) -> TthValue {
    fn inner(leaves: &[TthValue], start: u64, length: u64, block_size: u64) -> TthValue {
        if length <= block_size || leaves.len() == 1 {
            let idx = (start / block_size) as usize;
            return leaves[idx.min(leaves.len() - 1)];
        }
        let mut left_len = block_size;
        while left_len.saturating_mul(2) < length {
            left_len = left_len.saturating_mul(2);
        }
        let l = inner(leaves, start, left_len, block_size);
        let r = inner(leaves, start + left_len, length - left_len, block_size);
        combine_nodes(&l, &r)
    }
    if leaves.is_empty() {
        return hash_leaf(&[]);
    }
    inner(leaves, 0, file_size, block_size)
}

/// Computes the full `TigerTree` for an in-memory buffer using `rayon` parallelism.
pub fn hash_bytes_parallel(data: &[u8]) -> TigerTree {
    let file_size = data.len() as u64;
    let block_size = calc_block_size(file_size, DEFAULT_MAX_LEVELS);
    if data.is_empty() {
        let root = hash_leaf(&[]);
        return TigerTree {
            file_size: 0,
            block_size,
            root,
            leaves: vec![root],
        };
    }
    let chunk_size = block_size as usize;
    let leaves: Vec<TthValue> = data
        .par_chunks(chunk_size)
        .map(compute_subtree_root)
        .collect();
    let root = calc_root(&leaves, file_size, block_size);
    TigerTree {
        file_size,
        block_size,
        root,
        leaves,
    }
}

/// Streaming Tiger Tree hasher for arbitrary files without loading them into memory.
pub struct TigerTreeHasher {
    file_size: u64,
    block_size: u64,
    blocks: Vec<(TthValue, u64)>,
    leaves: Vec<TthValue>,
    pending: Vec<u8>,
}

impl TigerTreeHasher {
    pub fn new(block_size: u64) -> Self {
        Self {
            file_size: 0,
            block_size: block_size.max(BASE_BLOCK_SIZE),
            blocks: Vec::new(),
            leaves: Vec::new(),
            pending: Vec::with_capacity(BASE_BLOCK_SIZE as usize),
        }
    }

    pub fn for_file_size(expected_size: u64) -> Self {
        Self::new(calc_block_size(expected_size, DEFAULT_MAX_LEVELS))
    }

    pub fn update(&mut self, mut data: &[u8]) {
        self.file_size += data.len() as u64;
        let base = BASE_BLOCK_SIZE as usize;

        if !self.pending.is_empty() {
            let need = base - self.pending.len();
            if data.len() < need {
                self.pending.extend_from_slice(data);
                return;
            }
            self.pending.extend_from_slice(&data[..need]);
            let leaf = hash_leaf(&self.pending);
            self.pending.clear();
            self.push_base_leaf(leaf);
            data = &data[need..];
        }

        while data.len() >= base {
            let leaf = hash_leaf(&data[..base]);
            self.push_base_leaf(leaf);
            data = &data[base..];
        }

        if !data.is_empty() {
            self.pending.extend_from_slice(data);
        }
    }

    fn push_base_leaf(&mut self, leaf: TthValue) {
        if BASE_BLOCK_SIZE < self.block_size {
            self.blocks.push((leaf, BASE_BLOCK_SIZE));
            self.reduce_blocks();
        } else {
            self.leaves.push(leaf);
        }
    }

    fn reduce_blocks(&mut self) {
        while self.blocks.len() > 1 {
            let len = self.blocks.len();
            if self.blocks[len - 2].1 == self.blocks[len - 1].1 {
                let b = self.blocks.pop().unwrap();
                let a = self.blocks.pop().unwrap();
                let combined = combine_nodes(&a.0, &b.0);
                if a.1 * 2 == self.block_size {
                    self.leaves.push(combined);
                } else {
                    self.blocks.push((combined, a.1 * 2));
                }
            } else {
                break;
            }
        }
    }

    pub fn finalize(mut self) -> TigerTree {
        if !self.pending.is_empty() {
            let leaf = hash_leaf(&self.pending);
            self.pending.clear();
            self.push_base_leaf(leaf);
        }
        if self.leaves.is_empty() && self.blocks.is_empty() {
            self.leaves.push(hash_leaf(&[]));
        }
        while self.blocks.len() > 1 {
            let b = self.blocks.pop().unwrap();
            let a = self.blocks.pop().unwrap();
            let combined = combine_nodes(&a.0, &b.0);
            self.blocks.push((combined, a.1 + b.1));
        }
        if let Some((h, _)) = self.blocks.pop() {
            self.leaves.push(h);
        }
        let root = calc_root(&self.leaves, self.file_size, self.block_size);
        TigerTree {
            file_size: self.file_size,
            block_size: self.block_size,
            root,
            leaves: self.leaves,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_file_tth_is_canonical() {
        let tree = TigerTreeHasher::new(BASE_BLOCK_SIZE).finalize();
        assert_eq!(tree.file_size, 0);
        assert_eq!(tree.leaves.len(), 1);
        assert_eq!(
            tree.root.to_base32(),
            "LWPNACQDBZRYXW3VHJVCJ64QBZNGHOHHHZWCLNQ"
        );
        let parallel = hash_bytes_parallel(&[]);
        assert_eq!(parallel.root, tree.root);
    }

    #[test]
    fn streaming_and_parallel_match() {
        let data: Vec<u8> = (0..(1024 * 600 + 37)).map(|i| (i % 251) as u8).collect();
        let expected_bs = calc_block_size(data.len() as u64, DEFAULT_MAX_LEVELS);
        let mut streaming = TigerTreeHasher::new(expected_bs);
        for chunk in data.chunks(777) {
            streaming.update(chunk);
        }
        let s_tree = streaming.finalize();
        let p_tree = hash_bytes_parallel(&data);
        assert_eq!(s_tree.block_size, p_tree.block_size);
        assert_eq!(s_tree.root, p_tree.root);
        assert_eq!(s_tree.leaves, p_tree.leaves);
        assert!(p_tree.verify_segment(0, &data[..expected_bs as usize]));
        assert!(!p_tree.verify_segment(0, &data[..100]));
    }

    #[test]
    fn calc_blocks_and_block_size() {
        assert_eq!(calc_blocks(0, 1024), 1);
        assert_eq!(calc_blocks(1, 1024), 1);
        assert_eq!(calc_blocks(1024, 1024), 1);
        assert_eq!(calc_blocks(1025, 1024), 2);
        assert_eq!(calc_block_size(1024, 10), 1024);
        let huge = 10u64 * 1024 * 1024 * 1024;
        let bs = calc_block_size(huge, 10);
        assert!(bs > 1024);
        assert_eq!(bs % 1024, 0);
        assert!((bs / 1024).is_power_of_two());
    }
}

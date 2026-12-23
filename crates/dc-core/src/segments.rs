//! Multi-source segmented download coordinator with `OverlapChunks` and `PFSR` partial-file support.

use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SegmentAssignment {
    pub leaf_index: usize,
    pub offset: u64,
    pub len: u64,
    pub peer_id: String,
    pub is_overlap: bool,
}

#[derive(Clone, Debug)]
pub struct SegmentCoordinator {
    pub file_size: u64,
    pub block_size: u64,
    pub total_blocks: usize,
    completed: HashSet<usize>,
    in_flight: HashMap<usize, Vec<String>>,
    overlap_enabled: bool,
}

impl SegmentCoordinator {
    pub fn new(file_size: u64, block_size: u64, overlap_enabled: bool) -> Self {
        let bs = block_size.max(1024);
        let total_blocks = if file_size == 0 {
            1
        } else {
            file_size.div_ceil(bs) as usize
        };
        Self {
            file_size,
            block_size: bs,
            total_blocks,
            completed: HashSet::new(),
            in_flight: HashMap::new(),
            overlap_enabled,
        }
    }

    /// Assigns the next uncompleted block to `peer_id`.
    /// When all blocks are already in-flight and `overlap_enabled` is true,
    /// allows a faster peer to overlap the tail block.
    pub fn assign_next(&mut self, peer_id: &str) -> Option<SegmentAssignment> {
        // 1. Prefer strictly unassigned blocks.
        for idx in 0..self.total_blocks {
            if !self.completed.contains(&idx) && !self.in_flight.contains_key(&idx) {
                self.in_flight
                    .entry(idx)
                    .or_default()
                    .push(peer_id.to_string());
                return Some(self.make_assignment(idx, peer_id, false));
            }
        }

        // 2. Overlap tail blocks if enabled and peer isn't already downloading that block.
        if self.overlap_enabled {
            for idx in 0..self.total_blocks {
                if !self.completed.contains(&idx) {
                    let peers = self.in_flight.entry(idx).or_default();
                    if !peers.iter().any(|p| p == peer_id) && peers.len() < 2 {
                        peers.push(peer_id.to_string());
                        return Some(self.make_assignment(idx, peer_id, true));
                    }
                }
            }
        }
        None
    }

    fn make_assignment(&self, idx: usize, peer_id: &str, is_overlap: bool) -> SegmentAssignment {
        let offset = idx as u64 * self.block_size;
        let len = self.file_size.saturating_sub(offset).min(self.block_size);
        SegmentAssignment {
            leaf_index: idx,
            offset,
            len,
            peer_id: peer_id.to_string(),
            is_overlap,
        }
    }

    pub fn mark_completed(&mut self, leaf_index: usize) {
        if leaf_index < self.total_blocks {
            self.in_flight.remove(&leaf_index);
            self.completed.insert(leaf_index);
        }
    }

    pub fn release_peer(&mut self, peer_id: &str) {
        self.in_flight.retain(|_, peers| {
            peers.retain(|p| p != peer_id);
            !peers.is_empty()
        });
    }

    pub fn is_complete(&self) -> bool {
        self.completed.len() >= self.total_blocks
    }

    pub fn completed_bytes(&self) -> u64 {
        self.completed
            .iter()
            .map(|&idx| {
                let offset = idx as u64 * self.block_size;
                self.file_size.saturating_sub(offset).min(self.block_size)
            })
            .sum()
    }

    /// Exports completed block indices for PFSR (`PSR`) partial-file sharing and resume.
    pub fn completed_indices(&self) -> Vec<usize> {
        let mut v: Vec<usize> = self.completed.iter().copied().collect();
        v.sort_unstable();
        v
    }

    /// Encodes completed block bitmap as compact bytes for SQLite persistence.
    pub fn encode_bitmap(&self) -> Vec<u8> {
        let mut bytes = vec![0u8; self.total_blocks.div_ceil(8)];
        for &idx in &self.completed {
            if idx < self.total_blocks {
                bytes[idx / 8] |= 1 << (idx % 8);
            }
        }
        bytes
    }

    pub fn load_bitmap(&mut self, bitmap: &[u8]) {
        self.completed.clear();
        for idx in 0..self.total_blocks {
            if let Some(&b) = bitmap.get(idx / 8) {
                if (b & (1 << (idx % 8))) != 0 {
                    self.completed.insert(idx);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segmented_swarm_and_overlap() {
        let mut coord = SegmentCoordinator::new(2500, 1024, true);
        assert_eq!(coord.total_blocks, 3);

        let a = coord.assign_next("peerA").unwrap();
        let b = coord.assign_next("peerB").unwrap();
        let c = coord.assign_next("peerC").unwrap();
        assert_eq!((a.leaf_index, b.leaf_index, c.leaf_index), (0, 1, 2));
        assert!(!a.is_overlap);

        // Tail overlap allowed for peerB on block 0
        let ov = coord.assign_next("peerB").unwrap();
        assert!(ov.is_overlap);
        assert_eq!(ov.leaf_index, 0);

        coord.mark_completed(0);
        coord.mark_completed(1);
        assert!(!coord.is_complete());
        let bitmap = coord.encode_bitmap();
        let mut restored = SegmentCoordinator::new(2500, 1024, true);
        restored.load_bitmap(&bitmap);
        assert_eq!(restored.completed_indices(), vec![0, 1]);
        restored.mark_completed(2);
        assert!(restored.is_complete());
        assert_eq!(restored.completed_bytes(), 2500);
    }
}

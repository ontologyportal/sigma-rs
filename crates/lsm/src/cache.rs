//! The block cache and the read counters, shared by every run of a store.

use std::collections::{BTreeMap, HashMap};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

/// A block's identity: its run's file number and its offset in that file.
type BlockId = (u64, u64);

/// Decoded blocks, least recently used first out.
#[derive(Default)]
struct Blocks {
    held: HashMap<BlockId, (Arc<Vec<u8>>, u64)>,
    by_age: BTreeMap<u64, BlockId>,
    clock: u64,
    bytes: usize,
}

/// What reads need besides the run itself.
pub(crate) struct ReadContext {
    blocks: Mutex<Blocks>,
    capacity: usize,
    /// Blocks larger than this are not cached.
    largest_cached: usize,
    pub(crate) block_reads: AtomicU64,
    pub(crate) cache_hits: AtomicU64,
    pub(crate) filter_skips: AtomicU64,
}

impl ReadContext {
    pub(crate) fn new(capacity: usize, block_bytes: usize) -> Self {
        Self {
            blocks: Mutex::new(Blocks::default()),
            capacity,
            largest_cached: block_bytes.saturating_mul(4),
            block_reads: AtomicU64::new(0),
            cache_hits: AtomicU64::new(0),
            filter_skips: AtomicU64::new(0),
        }
    }

    fn blocks(&self) -> std::sync::MutexGuard<'_, Blocks> {
        self.blocks.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The cached block, marked as just used.
    pub(crate) fn cached(&self, run: u64, offset: u64) -> Option<Arc<Vec<u8>>> {
        let mut blocks = self.blocks();
        blocks.clock += 1;
        let now = blocks.clock;
        let (block, age) = blocks.held.get_mut(&(run, offset))?;
        let (block, was) = (block.clone(), std::mem::replace(age, now));
        blocks.by_age.remove(&was);
        blocks.by_age.insert(now, (run, offset));
        self.cache_hits.fetch_add(1, Ordering::Relaxed);
        Some(block)
    }

    /// Keep `block`, dropping the least recently used ones to make room.
    pub(crate) fn keep(&self, run: u64, offset: u64, block: &Arc<Vec<u8>>) {
        if block.len() > self.largest_cached || block.len() > self.capacity {
            return;
        }
        let mut blocks = self.blocks();
        blocks.clock += 1;
        let now = blocks.clock;
        if let Some((old, age)) = blocks.held.insert((run, offset), (block.clone(), now)) {
            blocks.by_age.remove(&age);
            blocks.bytes -= old.len();
        }
        blocks.by_age.insert(now, (run, offset));
        blocks.bytes += block.len();
        while blocks.bytes > self.capacity {
            let Some((_, oldest)) = blocks.by_age.pop_first() else {
                break;
            };
            if let Some((dropped, _)) = blocks.held.remove(&oldest) {
                blocks.bytes -= dropped.len();
            }
        }
    }

    /// Drop every cached block of `run`.
    pub(crate) fn forget(&self, run: u64) {
        let mut blocks = self.blocks();
        let gone: Vec<(BlockId, u64)> = blocks
            .held
            .iter()
            .filter(|(id, _)| id.0 == run)
            .map(|(id, (_, age))| (*id, *age))
            .collect();
        for (id, age) in gone {
            if let Some((dropped, _)) = blocks.held.remove(&id) {
                blocks.bytes -= dropped.len();
            }
            blocks.by_age.remove(&age);
        }
    }

    pub(crate) fn cached_bytes(&self) -> u64 {
        self.blocks().bytes as u64
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(len: usize) -> Arc<Vec<u8>> {
        Arc::new(vec![0; len])
    }

    #[test]
    fn the_least_recently_used_block_goes_first() {
        let cache = ReadContext::new(300, 100);
        for offset in 0..3 {
            cache.keep(1, offset, &block(100));
        }
        assert!(cache.cached(1, 0).is_some(), "0 is now the most recent");
        cache.keep(1, 3, &block(100));
        assert!(cache.cached(1, 1).is_none(), "1 was the oldest");
        assert!(cache.cached(1, 0).is_some());
        assert_eq!(cache.cached_bytes(), 300);
        assert_eq!(cache.cache_hits.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn oversized_blocks_and_a_zero_capacity_cache_nothing() {
        let cache = ReadContext::new(10_000, 100);
        cache.keep(1, 0, &block(401));
        assert!(cache.cached(1, 0).is_none());
        let none = ReadContext::new(0, 100);
        none.keep(1, 0, &block(1));
        assert_eq!(none.cached_bytes(), 0);
    }

    #[test]
    fn forgetting_a_run_drops_only_its_blocks() {
        let cache = ReadContext::new(10_000, 100);
        cache.keep(1, 0, &block(50));
        cache.keep(2, 0, &block(70));
        cache.keep(1, 0, &block(60));
        assert_eq!(cache.cached_bytes(), 130);
        cache.forget(1);
        assert_eq!(cache.cached_bytes(), 70);
        assert!(cache.cached(2, 0).is_some());
    }
}

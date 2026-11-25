//! Performance properties that can be checked exactly, by counting what
//! the store reads and writes.

mod common;

use common::*;
use sigmakee_rs_lsm::{MemDir, Options, Store};

const VALUE: usize = 100;
/// Key, value and a few bytes of framing.
const ENTRY: u64 = 8 + VALUE as u64 + 4;

fn deferred() -> Options {
    Options {
        inline_merge: false,
        ..Options::default()
    }
}

/// A store holding `count` entries in one run.
fn loaded(count: u64, options: &Options) -> (MemDir, Store) {
    let dir = MemDir::new();
    let store = open(&dir, options);
    commit_sorted(&store, "t", &entries(0, count, VALUE));
    (dir, store)
}

#[test]
fn a_bulk_load_writes_little_more_than_its_payload_in_large_sequential_writes() {
    let count = 50_000;
    let (dir, store) = loaded(count, &deferred());
    let io = dir.io();
    let payload = count * ENTRY;
    assert!(
        io.bytes_appended < payload * 5 / 4,
        "{} bytes written for {payload} bytes of entries",
        io.bytes_appended
    );
    assert!(
        io.appends < 3 * payload / deferred().block_bytes as u64,
        "{} separate writes",
        io.appends
    );
    assert!(io.syncs <= 4, "{} syncs", io.syncs);
    assert!(
        io.bytes_read < 64 * 1024,
        "a load into an empty store read {} bytes",
        io.bytes_read
    );
    assert_eq!(store.stats().runs, 1);
}

#[test]
fn a_small_commit_costs_in_proportion_to_itself_not_to_the_store() {
    let (dir, store) = loaded(100_000, &deferred());
    let before = dir.io();
    commit_sorted(&store, "t", &entries(1_000_000, 200, VALUE));
    let io = dir.io();
    let written = io.bytes_appended - before.bytes_appended;
    assert!(
        written < 200 * ENTRY * 2 + 64 * 1024,
        "{written} bytes written for 200 entries"
    );
    assert!(
        io.bytes_read - before.bytes_read < 64 * 1024,
        "{} bytes read for a write",
        io.bytes_read - before.bytes_read
    );
    assert!(io.syncs - before.syncs <= 4);
    assert_eq!(
        io.dir_syncs - before.dir_syncs,
        1,
        "one directory sync a commit"
    );
}

#[test]
fn equal_commits_cost_the_same_however_large_the_store_has_grown() {
    let dir = MemDir::new();
    let store = open(&dir, &deferred());
    let mut costs = Vec::new();
    for round in 0..8u64 {
        let before = dir.io();
        commit_sorted(&store, "t", &entries(round * 20_000, 20_000, VALUE));
        let after = dir.io();
        costs.push((
            after.bytes_appended - before.bytes_appended,
            after.bytes_read - before.bytes_read,
        ));
    }
    let (first, last) = (costs[0], costs[7]);
    assert!(
        last.0 <= first.0 * 11 / 10,
        "bytes written grew from {} to {}",
        first.0,
        last.0
    );
    assert!(
        last.1 <= first.1 + 64 * 1024,
        "bytes read grew from {} to {}",
        first.1,
        last.1
    );
}

#[test]
fn merging_rewrites_each_entry_only_a_few_times() {
    let dir = MemDir::new();
    let store = open(&dir, &Options::default());
    let rounds = 16u64;
    let per_round = 10_000;
    for round in 0..rounds {
        commit_sorted(&store, "t", &entries(round * per_round, per_round, VALUE));
    }
    let payload = rounds * per_round * ENTRY;
    let written = dir.io().bytes_appended;
    assert!(
        written < payload * 4,
        "{written} bytes written in all for {payload} bytes of entries"
    );
    assert!(store.stats().runs <= 6, "{} runs", store.stats().runs);
}

#[test]
fn opening_a_store_reads_its_indexes_not_its_data() {
    let (dir, store) = loaded(100_000, &deferred());
    let data = store.stats().run_bytes;
    drop(store);
    let before = dir.io().bytes_read;
    let store = open(&dir, &deferred());
    let read = dir.io().bytes_read - before;
    assert!(read < data / 20, "open read {read} of {data} bytes");
    assert_eq!(store.stats().block_reads, 0);
}

#[test]
fn memory_held_while_open_is_a_small_fraction_of_the_data() {
    let (_, store) = loaded(100_000, &deferred());
    let stats = store.stats();
    assert!(stats.resident_bytes > 0);
    assert!(
        stats.resident_bytes < stats.run_bytes * 3 / 100,
        "{} bytes resident for {} bytes of data",
        stats.resident_bytes,
        stats.run_bytes
    );
}

#[test]
fn a_lookup_of_a_present_key_reads_one_block() {
    let (dir, store) = loaded(100_000, &deferred());
    drop(store);
    let store = open(&dir, &deferred());
    let before = dir.io();
    for n in (0..100_000u64).step_by(997) {
        assert!(store.get("t", &key(n)).unwrap().is_some());
    }
    let lookups = 100_000u64.div_ceil(997);
    let io = dir.io();
    assert!(
        io.reads - before.reads <= lookups,
        "{} reads for {lookups} lookups",
        io.reads - before.reads
    );
    assert!(
        io.bytes_read - before.bytes_read <= lookups * 2 * deferred().block_bytes as u64,
        "{} bytes read",
        io.bytes_read - before.bytes_read
    );
}

#[test]
fn a_lookup_of_an_absent_key_rarely_reads_anything() {
    let dir = MemDir::new();
    let store = open(&dir, &deferred());
    for round in 0..6u64 {
        commit_sorted(&store, "t", &entries(round * 20_000, 20_000, VALUE));
    }
    assert_eq!(store.stats().runs, 6);
    let before = store.stats();
    let lookups = 5000u64;
    for n in 0..lookups {
        assert_eq!(store.get("t", &key(10_000_000 + n)).unwrap(), None);
    }
    let after = store.stats();
    let reads = after.block_reads - before.block_reads;
    assert!(
        reads < lookups * 6 * 3 / 100,
        "{reads} block reads for {lookups} absent keys in 6 runs"
    );
    assert!(after.filter_skips - before.filter_skips > lookups * 5);
}

#[test]
fn a_repeated_lookup_is_served_from_the_block_cache() {
    let (dir, store) = loaded(50_000, &deferred());
    let keys: Vec<Vec<u8>> = (0..200u64).map(|n| key(n * 37)).collect();
    for k in &keys {
        store.get("t", k).unwrap();
    }
    let before = (dir.io().reads, store.stats().cache_hits);
    for k in &keys {
        store.get("t", k).unwrap();
    }
    assert_eq!(dir.io().reads, before.0, "the second pass reads no file");
    assert!(store.stats().cache_hits - before.1 >= 200);
}

#[test]
fn the_block_cache_stays_within_its_bound() {
    let options = Options {
        cache_bytes: 256 << 10,
        ..deferred()
    };
    let (_, store) = loaded(50_000, &options);
    assert_eq!(contents(&store, "t").len(), 50_000);
    for n in 0..50_000u64 {
        store.get("t", &key(n)).unwrap();
    }
    let cached = store.stats().cached_bytes;
    assert!(cached <= 256 << 10, "{cached} bytes cached");
    assert!(cached > 0);
}

#[test]
fn a_scan_of_a_prefix_reads_only_the_blocks_it_covers() {
    let (dir, store) = loaded(100_000, &deferred());
    let before = dir.io().bytes_read;
    let found = keys_under(&store, "t", &[0x42, 0x10]);
    let read = dir.io().bytes_read - before;
    assert!(found.len() < 20);
    assert!(
        read <= 3 * deferred().block_bytes as u64,
        "{read} bytes read for a narrow prefix"
    );
}

#[test]
fn a_blob_is_written_once_and_read_without_touching_the_runs() {
    let (dir, store) = loaded(20_000, &deferred());
    let blob = value(7, 2 << 20);
    let before = dir.io();
    let mut batch = store.begin().unwrap();
    put_blob(&mut batch, "big", &blob);
    batch.commit().unwrap();
    let written = dir.io().bytes_appended - before.bytes_appended;
    assert!(
        written < (2 << 20) + 64 * 1024,
        "{written} bytes written for a 2 MiB blob"
    );

    let block_reads = store.stats().block_reads;
    assert_eq!(store.blob("big").unwrap(), Some(blob));
    assert_eq!(store.stats().block_reads, block_reads);
}

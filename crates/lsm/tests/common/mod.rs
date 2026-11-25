//! Shared helpers for the integration tests.
#![allow(dead_code)]

use std::collections::BTreeMap;
use std::sync::Arc;

use sigmakee_rs_lsm::{MemDir, Options, Store};

/// A small deterministic generator, so a failing case can be replayed.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        mix(self.0)
    }

    /// A value in `0..n`.
    pub fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }

    pub fn bytes(&mut self, len: usize) -> Vec<u8> {
        (0..len).map(|_| self.next() as u8).collect()
    }
}

fn mix(mut z: u64) -> u64 {
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

/// The `n`-th key: eight bytes that look like a content hash.
pub fn key(n: u64) -> Vec<u8> {
    mix(n.wrapping_add(1)).to_be_bytes().to_vec()
}

/// A value of `len` bytes determined by `n`.
pub fn value(n: u64, len: usize) -> Vec<u8> {
    Rng::new(n ^ 0xA5A5).bytes(len)
}

/// Options with small blocks, so a few hundred entries span many blocks
/// and several runs.
pub fn small() -> Options {
    Options {
        block_bytes: 256,
        cache_bytes: 64 << 10,
        ..Options::default()
    }
}

pub fn open(dir: &MemDir, options: &Options) -> Store {
    Store::open(Arc::new(dir.clone()), options.clone()).expect("open store")
}

/// Every key and value of `table`, as a scan returns them.
pub fn contents(store: &Store, table: &str) -> Vec<(Vec<u8>, Vec<u8>)> {
    let mut out = Vec::new();
    store
        .scan(table, &mut |k, v| {
            out.push((k.to_vec(), v.to_vec()));
            true
        })
        .expect("scan");
    out
}

/// Every key of `table` starting with `prefix`, as a prefix scan returns them.
pub fn keys_under(store: &Store, table: &str, prefix: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    store
        .scan_prefix(table, prefix, &mut |k, _| {
            out.push(k.to_vec());
            true
        })
        .expect("prefix scan");
    out
}

/// What the tables of a store should hold.
pub type Model = BTreeMap<String, BTreeMap<Vec<u8>, Vec<u8>>>;

/// Check `store` against `model`: each table's scan, a lookup of every
/// key, and lookups of keys the model does not hold.
pub fn assert_matches(store: &Store, model: &Model, tables: &[&str]) {
    for table in tables {
        let want: Vec<(Vec<u8>, Vec<u8>)> = model
            .get(*table)
            .map(|t| t.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default();
        assert_eq!(contents(store, table), want, "scan of `{table}`");
        for (k, v) in &want {
            assert_eq!(
                store.get(table, k).expect("get").as_ref(),
                Some(v),
                "get in `{table}`"
            );
        }
        for n in 0..50u64 {
            let absent = key(1_000_000_000 + n);
            if model.get(*table).is_none_or(|t| !t.contains_key(&absent)) {
                assert_eq!(
                    store.get(table, &absent).expect("get"),
                    None,
                    "absent key in `{table}`"
                );
            }
        }
    }
}

/// Commit `entries` to `table` through a sorted writer.
pub fn commit_sorted(store: &Store, table: &str, entries: &BTreeMap<Vec<u8>, Vec<u8>>) {
    let mut batch = store.begin().expect("begin");
    {
        let mut writer = batch.sorted(table).expect("sorted writer");
        for (k, v) in entries {
            writer.put(k, v).expect("sorted put");
        }
    }
    batch.commit().expect("commit");
}

/// `count` entries numbered from `first`, each with a `value_len`-byte value.
pub fn entries(first: u64, count: u64, value_len: usize) -> BTreeMap<Vec<u8>, Vec<u8>> {
    (first..first + count)
        .map(|n| (key(n), value(n, value_len)))
        .collect()
}

/// Store a blob from a byte slice.
pub fn put_blob(batch: &mut sigmakee_rs_lsm::Batch<'_>, name: &str, bytes: &[u8]) {
    batch
        .put_blob(name, bytes.len() as u64, &mut |sink| sink.write_all(bytes))
        .expect("put blob");
}

/// Run every pending merge to completion.
pub fn merge_fully(store: &Store) {
    while store.maintain(u64::MAX).expect("maintain").more {}
}

/// Merge every run into one.
pub fn compact_fully(store: &Store) {
    store.compact();
    merge_fully(store);
}

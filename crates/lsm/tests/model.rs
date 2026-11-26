//! Random operations checked against an in-memory model.

mod common;

use common::*;
use sigmakee_rs_lsm::{MemDir, Options, Store};

const TABLES: [&str; 3] = ["sentences", "symbols", "side"];

/// Apply one random batch to `store` and to `model`.
fn random_batch(rng: &mut Rng, store: &Store, model: &mut Model, key_space: u64) {
    let mut batch = store.begin().expect("begin");
    for table in TABLES {
        if rng.below(40) == 0 {
            batch.clear(table).expect("clear");
            model.remove(table);
        }
        let rows = model.entry(table.to_owned()).or_default();
        if rng.below(2) == 0 {
            let fresh = entries(
                rng.below(key_space),
                rng.below(120),
                1 + rng.below(60) as usize,
            );
            let mut writer = batch.sorted(table).expect("sorted");
            for (k, v) in &fresh {
                writer.put(k, v).expect("sorted put");
            }
            rows.extend(fresh);
        }
        for _ in 0..rng.below(30) {
            let k = key(rng.below(key_space));
            match rng.below(3) {
                0 => {
                    batch.delete(table, &k).expect("delete");
                    rows.remove(&k);
                }
                _ => {
                    let len = if rng.below(50) == 0 {
                        5000
                    } else {
                        rng.below(80) as usize
                    };
                    let v = rng.bytes(len);
                    if rng.below(2) == 0 {
                        batch.put(table, &k, &v).expect("put");
                    } else {
                        batch.append(table, &k, &v).expect("append");
                    }
                    rows.insert(k, v);
                }
            }
        }
    }
    batch.commit().expect("commit");
}

fn run(seed: u64, options: Options, rounds: u64, idle_merges: bool) {
    let dir = MemDir::new();
    let mut rng = Rng::new(seed);
    let mut model = Model::new();
    let mut store = open(&dir, &options);
    for round in 0..rounds {
        random_batch(&mut rng, &store, &mut model, 600);
        if idle_merges && rng.below(3) == 0 {
            store.maintain(1 + rng.below(4000)).expect("maintain");
        }
        if round % 7 == 6 {
            assert_matches(&store, &model, &TABLES);
        }
        if rng.below(9) == 0 {
            drop(store);
            store = open(&dir, &options);
        }
    }
    assert_matches(&store, &model, &TABLES);
    merge_fully(&store);
    assert_matches(&store, &model, &TABLES);
    drop(store);
    assert_matches(&open(&dir, &options), &model, &TABLES);
}

#[test]
fn random_batches_with_inline_merges() {
    for seed in 0..12 {
        run(seed, small(), 60, false);
    }
}

#[test]
fn random_batches_with_merges_left_to_maintain() {
    let options = Options {
        inline_merge: false,
        ..small()
    };
    for seed in 100..112 {
        run(seed, options.clone(), 60, true);
    }
}

#[test]
fn random_batches_with_an_aggressive_merge_policy() {
    let options = Options {
        merge_fan_in: 2,
        max_runs: 3,
        ..small()
    };
    for seed in 200..208 {
        run(seed, options.clone(), 60, false);
    }
}

#[test]
fn random_batches_with_default_options() {
    for seed in 300..304 {
        run(seed, Options::default(), 40, false);
    }
}

#[test]
fn random_batches_with_no_block_cache() {
    let options = Options {
        cache_bytes: 0,
        ..small()
    };
    for seed in 400..404 {
        run(seed, options.clone(), 40, false);
    }
}

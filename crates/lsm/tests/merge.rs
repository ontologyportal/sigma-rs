//! Merging keeps the number of runs bounded, reclaims space, and never
//! changes what a reader sees.

mod common;

use common::*;
use sigmakee_rs_lsm::{Dir, MemDir, Options};

fn deferred() -> Options {
    Options {
        inline_merge: false,
        ..small()
    }
}

#[test]
fn inline_merges_keep_the_run_count_bounded() {
    let dir = MemDir::new();
    let options = small();
    let store = open(&dir, &options);
    let mut most = 0;
    for round in 0..64u64 {
        commit_sorted(&store, "t", &entries(round * 40, 40, 30));
        most = most.max(store.stats().runs);
    }
    assert!(most <= options.max_runs, "{most} runs");
    assert!(
        store.stats().runs < 16,
        "64 equal commits end as few runs: {}",
        store.stats().runs
    );
    assert!(store.stats().merges > 0);
    assert_eq!(contents(&store, "t").len(), 64 * 40);
}

#[test]
fn without_inline_merges_runs_accumulate_up_to_the_cap_only() {
    let dir = MemDir::new();
    let options = deferred();
    let store = open(&dir, &options);
    for round in 0..5u64 {
        commit_sorted(&store, "t", &entries(round * 40, 40, 30));
    }
    assert_eq!(store.stats().runs, 5, "nothing merges before the cap");
    assert_eq!(store.stats().merges, 0);
    for round in 5..40u64 {
        commit_sorted(&store, "t", &entries(round * 40, 40, 30));
        assert!(store.stats().runs <= options.max_runs);
    }
    assert_eq!(contents(&store, "t").len(), 40 * 40);
}

#[test]
fn maintain_merges_what_the_policy_calls_for_and_then_reports_no_more() {
    let dir = MemDir::new();
    let store = open(&dir, &deferred());
    for round in 0..8u64 {
        commit_sorted(&store, "t", &entries(round * 40, 40, 30));
    }
    let before = contents(&store, "t");
    assert_eq!(store.stats().runs, 8);

    merge_fully(&store);
    assert!(store.stats().runs < 8);
    assert_eq!(contents(&store, "t"), before);
    let quiet = dir.io().mutations();
    let step = store.maintain(u64::MAX).unwrap();
    assert!(!step.more);
    assert_eq!(step.bytes_written, 0);
    assert_eq!(dir.io().mutations(), quiet, "nothing to do writes nothing");
}

#[test]
fn maintain_respects_its_budget_and_readers_see_the_same_data_throughout() {
    let dir = MemDir::new();
    let options = deferred();
    let store = open(&dir, &options);
    for round in 0..8u64 {
        commit_sorted(&store, "t", &entries(round * 100, 100, 50));
    }
    let want = contents(&store, "t");
    let runs_before = store.stats().runs;

    let budget = 2000;
    let mut steps = 0;
    loop {
        let step = store.maintain(budget).unwrap();
        assert!(
            step.bytes_written <= budget + 2 * options.block_bytes as u64,
            "a step wrote {} against a budget of {budget}",
            step.bytes_written
        );
        assert_eq!(contents(&store, "t"), want, "unchanged after step {steps}");
        steps += 1;
        assert!(steps < 10_000, "maintain makes progress");
        if !step.more {
            break;
        }
    }
    assert!(steps > 3, "the work was spread over several steps");
    assert!(store.stats().runs < runs_before);
}

#[test]
fn a_commit_made_part_way_through_a_merge_is_kept() {
    let dir = MemDir::new();
    let options = deferred();
    let store = open(&dir, &options);
    for round in 0..8u64 {
        commit_sorted(&store, "t", &entries(round * 100, 100, 50));
    }
    assert!(store.maintain(1500).unwrap().more);

    let mut batch = store.begin().unwrap();
    batch
        .put("t", &key(5), b"written during the merge")
        .unwrap();
    batch.delete("t", &key(6)).unwrap();
    batch
        .put("t", &key(99_999), b"new during the merge")
        .unwrap();
    batch.commit().unwrap();
    merge_fully(&store);

    assert_eq!(
        store.get("t", &key(5)).unwrap().as_deref(),
        Some(&b"written during the merge"[..])
    );
    assert_eq!(store.get("t", &key(6)).unwrap(), None);
    assert_eq!(
        store.get("t", &key(99_999)).unwrap().as_deref(),
        Some(&b"new during the merge"[..])
    );
    assert_eq!(contents(&store, "t").len(), 800);
    drop(store);
    assert_eq!(contents(&open(&dir, &options), "t").len(), 800);
}

#[test]
fn removed_entries_give_their_space_back() {
    let dir = MemDir::new();
    let store = open(&dir, &deferred());
    commit_sorted(&store, "t", &entries(0, 2000, 100));
    let full = store.stats().run_bytes;
    assert!(full > 200_000);

    let mut batch = store.begin().unwrap();
    for n in 0..2000u64 {
        batch.delete("t", &key(n)).unwrap();
    }
    batch.commit().unwrap();
    compact_fully(&store);

    assert!(contents(&store, "t").is_empty());
    assert!(
        store.stats().run_bytes < full / 20,
        "{} bytes left of {full}",
        store.stats().run_bytes
    );
    assert!(
        dir.total_bytes() < full / 10,
        "the old files are gone: {} bytes",
        dir.total_bytes()
    );
}

#[test]
fn a_cleared_table_gives_its_space_back() {
    let dir = MemDir::new();
    let store = open(&dir, &deferred());
    commit_sorted(&store, "big", &entries(0, 2000, 100));
    commit_sorted(&store, "small", &entries(0, 20, 100));
    let full = store.stats().run_bytes;

    let mut batch = store.begin().unwrap();
    batch.clear("big").unwrap();
    batch.commit().unwrap();
    compact_fully(&store);

    assert_eq!(contents(&store, "small").len(), 20);
    assert!(
        store.stats().run_bytes < full / 20,
        "{} bytes left of {full}",
        store.stats().run_bytes
    );
}

#[test]
fn overwritten_values_are_kept_once() {
    let dir = MemDir::new();
    let store = open(&dir, &deferred());
    for round in 0..6u64 {
        let rewritten = (0..500u64)
            .map(|n| (key(n), value(n + round * 1000, 100)))
            .collect();
        commit_sorted(&store, "t", &rewritten);
    }
    let one_copy = 500 * 108;
    compact_fully(&store);
    assert_eq!(contents(&store, "t").len(), 500);
    assert_eq!(store.get("t", &key(3)).unwrap(), Some(value(3 + 5000, 100)));
    assert!(
        store.stats().run_bytes < one_copy * 3 / 2,
        "{} bytes for one copy of about {one_copy}",
        store.stats().run_bytes
    );
}

#[test]
fn a_merge_does_not_rewrite_blobs() {
    let dir = MemDir::new();
    let store = open(&dir, &deferred());
    let blob = value(1, 400_000);
    let mut batch = store.begin().unwrap();
    put_blob(&mut batch, "big", &blob);
    batch.commit().unwrap();
    for round in 0..8u64 {
        commit_sorted(&store, "t", &entries(round * 40, 40, 30));
    }
    let before = dir.io().bytes_appended;
    merge_fully(&store);
    let written = dir.io().bytes_appended - before;
    assert!(written < 100_000, "the merge wrote {written} bytes");
    assert_eq!(store.blob("big").unwrap(), Some(blob));
}

#[test]
fn files_on_disk_are_exactly_the_live_ones() {
    let dir = MemDir::new();
    let store = open(&dir, &small());
    for round in 0..30u64 {
        let mut batch = store.begin().unwrap();
        {
            let mut writer = batch.sorted("t").unwrap();
            for (k, v) in entries(round * 40, 40, 30) {
                writer.put(&k, &v).unwrap();
            }
        }
        put_blob(&mut batch, "b", &value(round, 500));
        batch.commit().unwrap();
        let stats = store.stats();
        let files = dir.list().unwrap().len();
        assert!(
            files <= stats.runs + stats.blobs + 2,
            "{files} files for {} runs and {} blobs",
            stats.runs,
            stats.blobs
        );
    }
    let stats = store.stats();
    assert!(dir.total_bytes() <= stats.run_bytes + stats.blob_bytes + 64 * 1024);
}

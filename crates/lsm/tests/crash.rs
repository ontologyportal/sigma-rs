//! A write interrupted at any point leaves exactly the state before it or
//! the state after it.

mod common;

use std::sync::Arc;

use common::*;
use sigmakee_rs_lsm::{Dir, MemDir, Options, Store, Unsynced};

const TABLES: [&str; 2] = ["t", "u"];
const BLOBS: [&str; 2] = ["kept", "replaced"];

/// Everything a store holds: its tables and its blobs.
#[derive(Debug, PartialEq, Eq)]
struct State {
    tables: Vec<Vec<(Vec<u8>, Vec<u8>)>>,
    blobs: Vec<Option<Vec<u8>>>,
}

fn state_of(store: &Store) -> State {
    State {
        tables: TABLES.iter().map(|t| contents(store, t)).collect(),
        blobs: BLOBS.iter().map(|b| store.blob(b).expect("blob")).collect(),
    }
}

/// A store with three committed runs and two blobs.
fn base(dir: &MemDir, options: &Options) -> Store {
    let store = open(dir, options);
    for round in 0..3u64 {
        let mut batch = store.begin().unwrap();
        {
            let mut writer = batch.sorted("t").unwrap();
            for (k, v) in entries(round * 50, 50, 40) {
                writer.put(&k, &v).unwrap();
            }
        }
        batch.put("u", &key(round), b"u").unwrap();
        if round == 0 {
            put_blob(&mut batch, "kept", &value(1, 3000));
            put_blob(&mut batch, "replaced", &value(2, 3000));
        }
        batch.commit().unwrap();
    }
    store
}

/// A commit that touches everything: new and overwritten entries, removals,
/// a cleared table, a replaced blob.
fn change(store: &Store) -> sigmakee_rs_lsm::Result<()> {
    let mut batch = store.begin()?;
    batch.clear("u")?;
    batch.put("u", b"after-clear", b"1")?;
    {
        let mut writer = batch.sorted("t")?;
        for (k, v) in entries(120, 80, 40) {
            writer.put(&k, &v)?;
        }
    }
    for n in 0..20u64 {
        batch.delete("t", &key(n))?;
    }
    batch.put_blob("replaced", 5000, &mut |sink| {
        sink.write_all(&value(3, 5000))
    })?;
    batch.commit()
}

/// Interrupt `step` after each number of mutating operations in turn and
/// check what a reopen finds.  `step` must be all-or-nothing.
fn interrupted_everywhere(options: &Options, step: impl Fn(&Store) -> sigmakee_rs_lsm::Result<()>) {
    let (before, after, mutations, clean_files) = {
        let dir = MemDir::new();
        let store = base(&dir, options);
        let before = state_of(&store);
        let start = dir.io().mutations();
        step(&store).expect("the uninterrupted step succeeds");
        let mutations = dir.io().mutations() - start;
        let files = dir.list().unwrap().len();
        (before, state_of(&store), mutations, files)
    };
    assert_ne!(before, after, "the step changes something");
    assert!(mutations > 3, "the step writes several times");

    for allowed in 0..=mutations {
        let dir = MemDir::new();
        let store = base(&dir, options);
        dir.fail_after(allowed);
        let outcome = step(&store);
        drop(store);
        if allowed == mutations {
            assert!(
                outcome.is_ok(),
                "uninterrupted after {allowed} of {mutations}"
            );
        }

        for unsynced in [Unsynced::Lost, Unsynced::Kept, Unsynced::Torn] {
            let what =
                format!("after {allowed} of {mutations} operations, unsynced bytes {unsynced:?}");
            let left = dir.crashed(unsynced);
            let store = Store::open(Arc::new(left.clone()), options.clone())
                .unwrap_or_else(|e| panic!("reopen {what}: {e}"));
            let found = state_of(&store);
            assert!(
                found == before || found == after,
                "neither the old nor the new state {what}"
            );
            if outcome.is_ok() {
                assert_eq!(found, after, "a reported commit is durable {what}");
            }
            assert!(
                left.list().unwrap().len() <= clean_files.max(8),
                "leftover files are removed at open {what}"
            );

            // The recovered store takes further commits.
            let mut batch = store.begin().unwrap();
            batch.put("t", b"post-recovery", b"ok").unwrap();
            batch.commit().unwrap();
            drop(store);
            let store = open(&left, options);
            assert_eq!(
                store.get("t", b"post-recovery").unwrap().as_deref(),
                Some(&b"ok"[..]),
                "{what}"
            );
        }
    }
}

/// Fail each mutating operation of `step` in turn, once, as a disk reporting
/// a single I/O error would, with every later operation succeeding.  The
/// open store must show exactly what the outcome says, a crash right after
/// must leave a store that opens, and the store must take further commits.
fn one_failure_everywhere(options: &Options, step: impl Fn(&Store) -> sigmakee_rs_lsm::Result<()>) {
    let (before, after, mutations) = {
        let dir = MemDir::new();
        let store = base(&dir, options);
        let before = state_of(&store);
        let start = dir.io().mutations();
        step(&store).expect("the uninterrupted step succeeds");
        (before, state_of(&store), dir.io().mutations() - start)
    };

    for failed in 0..mutations {
        let what = format!("operation {failed} of {mutations} failed");
        let dir = MemDir::new();
        let store = base(&dir, options);
        dir.fail_once(failed);
        let outcome = step(&store);
        let seen = state_of(&store);
        match &outcome {
            Ok(()) => assert_eq!(seen, after, "a reported commit is visible, {what}"),
            Err(_) => assert_eq!(seen, before, "a failed commit changes nothing, {what}"),
        }

        for unsynced in [Unsynced::Lost, Unsynced::Kept, Unsynced::Torn] {
            let left = dir.crashed(unsynced);
            let reopened = Store::open(Arc::new(left), options.clone())
                .unwrap_or_else(|e| panic!("reopen after {what}, unsynced {unsynced:?}: {e}"));
            let found = state_of(&reopened);
            assert!(
                found == before || found == after,
                "neither the old nor the new state after {what}, unsynced {unsynced:?}"
            );
            if outcome.is_ok() {
                assert_eq!(
                    found, after,
                    "a reported commit is durable, {what}, {unsynced:?}"
                );
            }
        }

        let mut batch = store.begin().unwrap();
        batch.put("t", b"next", b"ok").unwrap();
        batch
            .commit()
            .unwrap_or_else(|e| panic!("the next commit after {what}: {e}"));
        drop(store);
        let store = open(&dir.crashed(Unsynced::Lost), options);
        assert_eq!(
            store.get("t", b"next").unwrap().as_deref(),
            Some(&b"ok"[..]),
            "the next commit is durable after {what}"
        );
    }
}

#[test]
fn a_commit_with_one_failed_operation_reports_what_it_did() {
    let options = Options {
        inline_merge: false,
        ..small()
    };
    one_failure_everywhere(&options, change);
}

#[test]
fn a_commit_that_merges_with_one_failed_operation_reports_what_it_did() {
    let options = Options {
        merge_fan_in: 2,
        max_runs: 2,
        ..small()
    };
    one_failure_everywhere(&options, change);
}

#[test]
fn an_interrupted_commit_is_all_or_nothing() {
    let options = Options {
        inline_merge: false,
        ..small()
    };
    interrupted_everywhere(&options, change);
}

#[test]
fn an_interrupted_commit_that_merges_is_all_or_nothing() {
    let options = Options {
        merge_fan_in: 2,
        max_runs: 2,
        ..small()
    };
    interrupted_everywhere(&options, change);
}

#[test]
fn an_interrupted_merge_changes_nothing_a_reader_can_see() {
    let options = Options {
        inline_merge: false,
        merge_fan_in: 2,
        ..small()
    };
    let (want, mutations) = {
        let dir = MemDir::new();
        let store = base(&dir, &options);
        let start = dir.io().mutations();
        merge_fully(&store);
        (state_of(&store), dir.io().mutations() - start)
    };
    assert!(mutations > 3, "the merge writes several times");

    for allowed in 0..=mutations {
        let dir = MemDir::new();
        let store = base(&dir, &options);
        dir.fail_after(allowed);
        let _ = store.maintain(u64::MAX);
        drop(store);
        for unsynced in [Unsynced::Lost, Unsynced::Kept, Unsynced::Torn] {
            let left = dir.crashed(unsynced);
            let store = open(&left, &options);
            assert_eq!(
                state_of(&store),
                want,
                "after {allowed} of {mutations}, {unsynced:?}"
            );
            merge_fully(&store);
            assert_eq!(state_of(&store), want);
        }
    }
}

#[test]
fn a_failed_commit_leaves_the_open_store_on_its_old_state() {
    let options = small();
    let dir = MemDir::new();
    let store = base(&dir, &options);
    let before = state_of(&store);
    dir.fail_after(2);
    assert!(change(&store).is_err());
    // Reads fail while the directory does; the state is intact underneath.
    let left = dir.crashed(Unsynced::Kept);
    assert_eq!(state_of(&open(&left, &options)), before);
}

#[test]
fn a_merge_spread_over_several_calls_is_lost_whole_if_interrupted() {
    let options = Options {
        inline_merge: false,
        merge_fan_in: 2,
        ..small()
    };
    let dir = MemDir::new();
    let store = base(&dir, &options);
    let want = state_of(&store);
    let step = store.maintain(600).unwrap();
    assert!(step.more, "the merge is larger than one step");
    drop(store);

    let left = dir.crashed(Unsynced::Kept);
    let store = open(&left, &options);
    assert_eq!(state_of(&store), want);
    merge_fully(&store);
    assert_eq!(state_of(&store), want);
}

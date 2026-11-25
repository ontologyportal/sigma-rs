//! What the API promises, one behaviour per test.

mod common;

use common::*;
use sigmakee_rs_lsm::{Dir, Error, MemDir, Options, Store, MAX_KEY_BYTES, MAX_NAME_BYTES};

fn usage<T: std::fmt::Debug>(result: sigmakee_rs_lsm::Result<T>) {
    assert!(
        matches!(result, Err(Error::Usage(_))),
        "expected a usage error, got {result:?}"
    );
}

fn store() -> (MemDir, Store) {
    let dir = MemDir::new();
    let store = open(&dir, &small());
    (dir, store)
}

// -- An empty store ------------------------------------------------------------

#[test]
fn an_empty_store_holds_nothing() {
    let (_, store) = store();
    assert_eq!(store.get("t", b"k").unwrap(), None);
    assert!(contents(&store, "t").is_empty());
    assert!(keys_under(&store, "t", b"").is_empty());
    assert_eq!(store.blob("b").unwrap(), None);
    assert_eq!(store.blob_len("b").unwrap(), None);
    let stats = store.stats();
    assert_eq!((stats.runs, stats.blobs), (0, 0));
}

#[test]
fn opening_twice_gives_the_same_empty_store() {
    let dir = MemDir::new();
    drop(open(&dir, &small()));
    let files = dir.list().unwrap();
    drop(open(&dir, &small()));
    assert_eq!(dir.list().unwrap(), files);
}

// -- Commit, abort, reopen ------------------------------------------------------

#[test]
fn a_put_is_visible_after_commit_and_not_before() {
    let (_, store) = store();
    let mut batch = store.begin().unwrap();
    batch.put("t", b"k", b"v").unwrap();
    assert_eq!(store.get("t", b"k").unwrap(), None, "uncommitted");
    batch.commit().unwrap();
    assert_eq!(store.get("t", b"k").unwrap().as_deref(), Some(&b"v"[..]));
}

#[test]
fn erasing_removes_the_store_and_nothing_else() {
    let (dir, store) = store();
    let mut batch = store.begin().unwrap();
    batch.put("t", b"k", b"v").unwrap();
    put_blob(&mut batch, "b", b"blob");
    batch.commit().unwrap();
    drop(store);
    dir.create("notes.txt").unwrap().sync().unwrap();

    Store::erase(&dir).unwrap();
    assert_eq!(dir.list().unwrap(), vec!["notes.txt".to_owned()]);
    let store = open(&dir, &small());
    assert_eq!(store.get("t", b"k").unwrap(), None);
    assert_eq!(store.blob("b").unwrap(), None);
}

#[test]
fn a_dropped_batch_changes_nothing_and_leaves_no_files() {
    let (dir, store) = store();
    let mut names = dir.list().unwrap();
    names.sort();
    {
        let mut batch = store.begin().unwrap();
        batch.put("t", b"k", b"v").unwrap();
        let mut writer = batch.sorted("u").unwrap();
        writer.put(b"a", &[7; 4096]).unwrap();
        put_blob(&mut batch, "b", &[1; 4096]);
    }
    assert_eq!(store.get("t", b"k").unwrap(), None);
    assert_eq!(store.get("u", b"a").unwrap(), None);
    assert_eq!(store.blob("b").unwrap(), None);
    let mut after = dir.list().unwrap();
    after.sort();
    assert_eq!(after, names, "an abandoned batch removes what it wrote");
}

#[test]
fn committed_data_survives_a_reopen() {
    let dir = MemDir::new();
    {
        let store = open(&dir, &small());
        let mut batch = store.begin().unwrap();
        batch.put("t", b"k", b"v").unwrap();
        put_blob(&mut batch, "b", b"blob");
        batch.commit().unwrap();
    }
    let store = open(&dir, &small());
    assert_eq!(store.get("t", b"k").unwrap().as_deref(), Some(&b"v"[..]));
    assert_eq!(store.blob("b").unwrap().as_deref(), Some(&b"blob"[..]));
}

#[test]
fn an_empty_commit_writes_nothing() {
    let (dir, store) = store();
    let before = dir.io().mutations();
    store.begin().unwrap().commit().unwrap();
    assert_eq!(dir.io().mutations(), before);
}

#[test]
fn only_one_batch_is_open_at_a_time() {
    let (_, store) = store();
    let first = store.begin().unwrap();
    usage(store.begin().map(|_| ()));
    drop(first);
    store.begin().unwrap().commit().unwrap();
    store.begin().unwrap();
}

// -- Overwrites and removals -----------------------------------------------------

#[test]
fn a_later_commit_overwrites_an_earlier_one() {
    let (_, store) = store();
    for v in [&b"one"[..], b"two", b"three"] {
        let mut batch = store.begin().unwrap();
        batch.put("t", b"k", v).unwrap();
        batch.commit().unwrap();
    }
    assert_eq!(
        store.get("t", b"k").unwrap().as_deref(),
        Some(&b"three"[..])
    );
    assert_eq!(contents(&store, "t").len(), 1);
}

#[test]
fn a_removed_key_is_gone_and_can_come_back() {
    let (_, store) = store();
    let mut batch = store.begin().unwrap();
    batch.put("t", b"a", b"1").unwrap();
    batch.put("t", b"b", b"2").unwrap();
    batch.commit().unwrap();

    let mut batch = store.begin().unwrap();
    batch.delete("t", b"a").unwrap();
    batch.delete("t", b"never-there").unwrap();
    batch.commit().unwrap();
    assert_eq!(store.get("t", b"a").unwrap(), None);
    assert_eq!(contents(&store, "t"), [(b"b".to_vec(), b"2".to_vec())]);

    let mut batch = store.begin().unwrap();
    batch.put("t", b"a", b"again").unwrap();
    batch.commit().unwrap();
    assert_eq!(
        store.get("t", b"a").unwrap().as_deref(),
        Some(&b"again"[..])
    );
}

#[test]
fn the_last_write_to_a_key_in_one_batch_wins() {
    let (_, store) = store();
    let mut batch = store.begin().unwrap();
    batch.put("t", b"a", b"1").unwrap();
    batch.put("t", b"a", b"2").unwrap();
    batch.put("t", b"b", b"1").unwrap();
    batch.delete("t", b"b").unwrap();
    batch.delete("t", b"c").unwrap();
    batch.put("t", b"c", b"3").unwrap();
    batch.commit().unwrap();
    assert_eq!(
        contents(&store, "t"),
        [
            (b"a".to_vec(), b"2".to_vec()),
            (b"c".to_vec(), b"3".to_vec())
        ]
    );
}

// -- Tables ----------------------------------------------------------------------

#[test]
fn tables_are_independent() {
    let (_, store) = store();
    let mut batch = store.begin().unwrap();
    batch.put("t", b"k", b"in t").unwrap();
    batch.put("u", b"k", b"in u").unwrap();
    batch.put("t2", b"k", b"in t2").unwrap();
    batch.commit().unwrap();
    let mut batch = store.begin().unwrap();
    batch.delete("u", b"k").unwrap();
    batch.commit().unwrap();

    assert_eq!(store.get("t", b"k").unwrap().as_deref(), Some(&b"in t"[..]));
    assert_eq!(store.get("u", b"k").unwrap(), None);
    assert_eq!(
        store.get("t2", b"k").unwrap().as_deref(),
        Some(&b"in t2"[..])
    );
    assert_eq!(contents(&store, "t").len(), 1);
    assert!(contents(&store, "missing").is_empty());
}

// -- Scans -----------------------------------------------------------------------

#[test]
fn a_scan_is_in_ascending_key_order_across_runs() {
    let (_, store) = store();
    for round in 0..5u64 {
        commit_sorted(&store, "t", &entries(round * 100, 100, 20));
    }
    let scanned = contents(&store, "t");
    assert_eq!(scanned.len(), 500);
    assert!(scanned.windows(2).all(|w| w[0].0 < w[1].0));
}

#[test]
fn a_scan_stops_when_told_to() {
    let (_, store) = store();
    commit_sorted(&store, "t", &entries(0, 300, 20));
    let mut seen = 0;
    store
        .scan("t", &mut |_, _| {
            seen += 1;
            seen < 7
        })
        .unwrap();
    assert_eq!(seen, 7);
}

#[test]
fn a_prefix_scan_returns_exactly_the_matching_keys() {
    let (_, store) = store();
    let mut batch = store.begin().unwrap();
    for k in [
        &b"a"[..],
        b"ab",
        b"ab\x00",
        b"ab\xff",
        b"ab\xff\xff",
        b"ac",
        b"b",
        b"\xff",
        b"\xff\xff",
    ] {
        batch.put("t", k, b"v").unwrap();
    }
    batch.put("u", b"ab-other-table", b"v").unwrap();
    batch.commit().unwrap();

    assert_eq!(
        keys_under(&store, "t", b"ab"),
        [&b"ab"[..], b"ab\x00", b"ab\xff", b"ab\xff\xff"]
    );
    assert_eq!(
        keys_under(&store, "t", b"ab\xff"),
        [&b"ab\xff"[..], b"ab\xff\xff"]
    );
    assert_eq!(
        keys_under(&store, "t", b"\xff"),
        [&b"\xff"[..], b"\xff\xff"]
    );
    assert_eq!(
        keys_under(&store, "t", b"").len(),
        9,
        "an empty prefix is the whole table"
    );
    assert!(keys_under(&store, "t", b"abc").is_empty());
    assert!(keys_under(&store, "t", b"c").is_empty());
}

#[test]
fn scans_skip_removed_keys_and_show_the_newest_value() {
    let (_, store) = store();
    commit_sorted(&store, "t", &entries(0, 200, 20));
    let mut batch = store.begin().unwrap();
    for n in (0..200u64).step_by(2) {
        batch.delete("t", &key(n)).unwrap();
    }
    batch.put("t", &key(1), b"new").unwrap();
    batch.commit().unwrap();

    let scanned = contents(&store, "t");
    assert_eq!(scanned.len(), 100);
    assert!(scanned.iter().any(|(k, v)| *k == key(1) && v == b"new"));
    assert!(scanned.iter().all(|(k, _)| *k != key(0)));
}

// -- Sorted writers --------------------------------------------------------------

#[test]
fn a_sorted_writer_stores_what_it_is_given() {
    let (_, store) = store();
    let want = entries(0, 1000, 40);
    commit_sorted(&store, "t", &want);
    let got = contents(&store, "t");
    assert_eq!(got.len(), 1000);
    assert!(got.iter().all(|(k, v)| want.get(k) == Some(v)));
}

#[test]
fn a_sorted_writer_rejects_keys_out_of_order_or_repeated() {
    let (_, store) = store();
    let mut batch = store.begin().unwrap();
    let mut writer = batch.sorted("t").unwrap();
    writer.put(b"b", b"1").unwrap();
    usage(writer.put(b"a", b"2"));
    usage(writer.put(b"b", b"3"));
}

#[test]
fn a_table_has_one_sorted_writer_per_batch() {
    let (_, store) = store();
    let mut batch = store.begin().unwrap();
    batch.sorted("t").unwrap().put(b"a", b"1").unwrap();
    usage(batch.sorted("t").map(|_| ()));
    batch.sorted("u").unwrap().put(b"a", b"1").unwrap();
    batch.commit().unwrap();
    assert_eq!(store.get("u", b"a").unwrap().as_deref(), Some(&b"1"[..]));
}

#[test]
fn a_buffered_write_overrides_a_sorted_one_in_the_same_batch() {
    let (_, store) = store();
    let mut batch = store.begin().unwrap();
    batch.put("t", b"b", b"buffered first").unwrap();
    {
        let mut writer = batch.sorted("t").unwrap();
        for k in [&b"a"[..], b"b", b"c", b"d"] {
            writer.put(k, b"sorted").unwrap();
        }
    }
    batch.put("t", b"c", b"buffered after").unwrap();
    batch.delete("t", b"d").unwrap();
    batch.commit().unwrap();

    assert_eq!(
        contents(&store, "t"),
        [
            (b"a".to_vec(), b"sorted".to_vec()),
            (b"b".to_vec(), b"buffered first".to_vec()),
            (b"c".to_vec(), b"buffered after".to_vec()),
        ]
    );
    assert_eq!(store.get("t", b"d").unwrap(), None);
}

// -- Clearing a table ------------------------------------------------------------

#[test]
fn clearing_a_table_removes_its_entries_and_no_others() {
    let (_, store) = store();
    commit_sorted(&store, "t", &entries(0, 300, 20));
    commit_sorted(&store, "u", &entries(0, 300, 20));

    let mut batch = store.begin().unwrap();
    batch.clear("t").unwrap();
    batch.clear("never-written").unwrap();
    batch.commit().unwrap();

    assert!(contents(&store, "t").is_empty());
    assert_eq!(store.get("t", &key(5)).unwrap(), None);
    assert_eq!(contents(&store, "u").len(), 300);
}

#[test]
fn writes_after_a_clear_in_the_same_batch_survive() {
    let (_, store) = store();
    commit_sorted(&store, "t", &entries(0, 300, 20));
    let mut batch = store.begin().unwrap();
    batch.clear("t").unwrap();
    batch.put("t", b"fresh", b"1").unwrap();
    batch.sorted("t").unwrap().put(b"also", b"2").unwrap();
    batch.commit().unwrap();
    assert_eq!(
        contents(&store, "t"),
        [
            (b"also".to_vec(), b"2".to_vec()),
            (b"fresh".to_vec(), b"1".to_vec())
        ]
    );
}

#[test]
fn a_clear_discards_what_the_same_batch_wrote_before_it() {
    let (_, store) = store();
    commit_sorted(&store, "t", &entries(0, 50, 20));
    let mut batch = store.begin().unwrap();
    batch.put("t", b"buffered", b"lost").unwrap();
    batch.sorted("t").unwrap().put(b"sorted", b"lost").unwrap();
    batch.append("u", b"appended", b"lost").unwrap();
    batch.clear("t").unwrap();
    batch.clear("u").unwrap();
    batch.put("t", b"kept", b"1").unwrap();
    batch.sorted("t").unwrap().put(b"also kept", b"2").unwrap();
    batch.append("u", b"a", b"3").unwrap();
    batch.commit().unwrap();
    assert_eq!(
        contents(&store, "t"),
        [
            (b"also kept".to_vec(), b"2".to_vec()),
            (b"kept".to_vec(), b"1".to_vec())
        ]
    );
    assert_eq!(contents(&store, "u"), [(b"a".to_vec(), b"3".to_vec())]);
}

// -- Appends ---------------------------------------------------------------------

#[test]
fn appends_in_any_order_store_the_last_value_given() {
    let (_, store) = store();
    let mut batch = store.begin().unwrap();
    for k in [&b"b"[..], b"d", b"a", b"c", b"e", b"d"] {
        batch.append("t", k, k).unwrap();
    }
    batch.append("t", b"a", b"second a").unwrap();
    batch.append("u", b"x", b"other table in between").unwrap();
    batch.append("t", b"f", b"f").unwrap();
    batch.commit().unwrap();
    assert_eq!(contents(&store, "t").len(), 6);
    assert_eq!(
        store.get("t", b"a").unwrap().as_deref(),
        Some(&b"second a"[..])
    );
    assert_eq!(store.get("t", b"d").unwrap().as_deref(), Some(&b"d"[..]));
    assert_eq!(store.get("t", b"f").unwrap().as_deref(), Some(&b"f"[..]));
    assert_eq!(contents(&store, "u").len(), 1);
}

#[test]
fn appends_puts_and_removals_of_one_key_resolve_to_the_last() {
    let (_, store) = store();
    let mut batch = store.begin().unwrap();
    batch.append("t", b"a", b"appended").unwrap();
    batch.delete("t", b"a").unwrap();
    batch.delete("t", b"b").unwrap();
    batch
        .append("t", b"b", b"appended after a removal")
        .unwrap();
    batch.put("t", b"c", b"put").unwrap();
    batch.append("t", b"c", b"appended after a put").unwrap();
    batch.append("t", b"d", b"appended").unwrap();
    batch.put("t", b"d", b"put after an append").unwrap();
    batch.commit().unwrap();
    assert_eq!(
        contents(&store, "t"),
        [
            (b"b".to_vec(), b"appended after a removal".to_vec()),
            (b"c".to_vec(), b"appended after a put".to_vec()),
            (b"d".to_vec(), b"put after an append".to_vec()),
        ]
    );
}

#[test]
fn ascending_appends_are_not_held_in_memory() {
    let (dir, store) = store();
    let mut batch = store.begin().unwrap();
    for (k, v) in entries(0, 2000, 100) {
        batch.append("t", &k, &v).unwrap();
    }
    assert!(
        dir.io().bytes_appended > 150_000,
        "most entries are in the file before the commit: {} bytes",
        dir.io().bytes_appended
    );
    batch.commit().unwrap();
    assert_eq!(contents(&store, "t").len(), 2000);
}

#[test]
fn a_table_is_appended_to_or_given_a_sorted_writer_not_both() {
    let (_, store) = store();
    let mut batch = store.begin().unwrap();
    batch.append("t", b"a", b"1").unwrap();
    usage(batch.sorted("t").map(|_| ()));
    batch.sorted("u").unwrap().put(b"m", b"sorted").unwrap();
    batch.append("u", b"z", b"buffered instead").unwrap();
    batch.commit().unwrap();
    assert_eq!(contents(&store, "u").len(), 2);
}

#[test]
fn a_cleared_table_stays_cleared_after_reopen_and_merge() {
    let dir = MemDir::new();
    {
        let store = open(&dir, &small());
        commit_sorted(&store, "t", &entries(0, 300, 20));
        let mut batch = store.begin().unwrap();
        batch.clear("t").unwrap();
        batch.put("t", &key(7), b"after").unwrap();
        batch.commit().unwrap();
        compact_fully(&store);
        assert_eq!(contents(&store, "t"), [(key(7), b"after".to_vec())]);
    }
    assert_eq!(
        contents(&open(&dir, &small()), "t"),
        [(key(7), b"after".to_vec())]
    );
}

// -- Keys, values and names ------------------------------------------------------

#[test]
fn an_empty_value_is_not_an_absent_key() {
    let (_, store) = store();
    let mut batch = store.begin().unwrap();
    batch.put("t", b"k", b"").unwrap();
    batch.commit().unwrap();
    assert_eq!(store.get("t", b"k").unwrap(), Some(Vec::new()));
    assert_eq!(contents(&store, "t"), [(b"k".to_vec(), Vec::new())]);
}

#[test]
fn an_empty_key_is_a_key() {
    let (_, store) = store();
    let mut batch = store.begin().unwrap();
    batch.put("t", b"", b"empty").unwrap();
    batch.put("t", b"\x00", b"zero").unwrap();
    batch.commit().unwrap();
    assert_eq!(store.get("t", b"").unwrap().as_deref(), Some(&b"empty"[..]));
    assert_eq!(keys_under(&store, "t", b""), [&b""[..], b"\x00"]);
}

#[test]
fn values_far_larger_than_a_block_round_trip() {
    let (_, store) = store();
    let big = value(1, 1 << 20);
    let mut batch = store.begin().unwrap();
    batch.put("t", b"buffered", &big).unwrap();
    {
        let mut writer = batch.sorted("u").unwrap();
        writer.put(b"a", b"small").unwrap();
        writer.put(b"b", &big).unwrap();
        writer.put(b"c", b"small").unwrap();
    }
    batch.commit().unwrap();
    assert_eq!(store.get("t", b"buffered").unwrap().as_ref(), Some(&big));
    assert_eq!(store.get("u", b"b").unwrap().as_ref(), Some(&big));
    assert_eq!(
        store.get("u", b"c").unwrap().as_deref(),
        Some(&b"small"[..])
    );
    assert_eq!(contents(&store, "u").len(), 3);
}

#[test]
fn keys_up_to_the_limit_are_accepted_and_longer_ones_refused() {
    let (_, store) = store();
    let longest = vec![b'k'; MAX_KEY_BYTES];
    let too_long = vec![b'k'; MAX_KEY_BYTES + 1];
    let mut batch = store.begin().unwrap();
    batch.put("t", &longest, b"v").unwrap();
    usage(batch.put("t", &too_long, b"v"));
    usage(batch.delete("t", &too_long));
    usage(batch.sorted("u").unwrap().put(&too_long, b"v"));
    batch.commit().unwrap();
    assert_eq!(
        store.get("t", &longest).unwrap().as_deref(),
        Some(&b"v"[..])
    );
}

#[test]
fn names_must_be_non_empty_and_within_the_limit() {
    let (_, store) = store();
    let longest = "n".repeat(MAX_NAME_BYTES);
    let too_long = "n".repeat(MAX_NAME_BYTES + 1);
    let mut batch = store.begin().unwrap();
    batch.put(&longest, b"k", b"v").unwrap();
    usage(batch.put("", b"k", b"v"));
    usage(batch.put(&too_long, b"k", b"v"));
    usage(batch.clear(""));
    usage(batch.sorted(&too_long).map(|_| ()));
    usage(batch.put_blob("", 0, &mut |_| Ok(())));
    usage(batch.put_blob(&too_long, 0, &mut |_| Ok(())));
}

// -- Blobs -----------------------------------------------------------------------

#[test]
fn a_blob_can_be_stored_replaced_and_removed() {
    let (_, store) = store();
    let first = value(1, 300_000);
    let second = value(2, 10);

    let mut batch = store.begin().unwrap();
    put_blob(&mut batch, "b", &first);
    put_blob(&mut batch, "empty", b"");
    batch.commit().unwrap();
    assert_eq!(store.blob("b").unwrap().as_ref(), Some(&first));
    assert_eq!(store.blob_len("b").unwrap(), Some(300_000));
    assert_eq!(store.blob("empty").unwrap(), Some(Vec::new()));
    assert_eq!(store.stats().blobs, 2);

    let mut batch = store.begin().unwrap();
    put_blob(&mut batch, "b", &second);
    batch.remove_blob("empty").unwrap();
    batch.remove_blob("never-there").unwrap();
    batch.commit().unwrap();
    assert_eq!(store.blob("b").unwrap().as_ref(), Some(&second));
    assert_eq!(store.blob("empty").unwrap(), None);
    assert_eq!(store.stats().blobs, 1);
    assert_eq!(store.stats().blob_bytes, 10);
}

#[test]
fn a_batch_reads_its_own_blobs() {
    let (_, store) = store();
    let mut batch = store.begin().unwrap();
    put_blob(&mut batch, "kept", b"old");
    put_blob(&mut batch, "gone", b"old");
    batch.commit().unwrap();

    let mut batch = store.begin().unwrap();
    put_blob(&mut batch, "kept", b"new");
    put_blob(&mut batch, "added", b"added");
    batch.remove_blob("gone").unwrap();
    assert_eq!(batch.blob("kept").unwrap().as_deref(), Some(&b"new"[..]));
    assert_eq!(batch.blob("added").unwrap().as_deref(), Some(&b"added"[..]));
    assert_eq!(batch.blob("gone").unwrap(), None);
    assert_eq!(
        store.blob("kept").unwrap().as_deref(),
        Some(&b"old"[..]),
        "not yet committed"
    );
    assert_eq!(store.blob("added").unwrap(), None);
}

#[test]
fn a_blob_must_be_exactly_the_length_declared() {
    let (_, store) = store();
    let mut batch = store.begin().unwrap();
    usage(batch.put_blob("short", 10, &mut |sink| sink.write_all(b"abc")));
    usage(batch.put_blob("long", 2, &mut |sink| sink.write_all(b"abc")));
    batch.commit().unwrap();
    assert_eq!(store.blob("short").unwrap(), None);
    assert_eq!(store.blob("long").unwrap(), None);
}

#[test]
fn a_failing_blob_writer_fails_the_put_and_stores_nothing() {
    let (_, store) = store();
    let mut batch = store.begin().unwrap();
    let result = batch.put_blob("b", 3, &mut |_| Err(std::io::Error::other("no")));
    assert!(matches!(result, Err(Error::Io(_))), "{result:?}");
    batch.commit().unwrap();
    assert_eq!(store.blob("b").unwrap(), None);
}

#[test]
fn the_blobs_of_one_commit_share_a_file() {
    let (dir, store) = store();
    let blob_files = || {
        dir.list()
            .unwrap()
            .iter()
            .filter(|name| name.starts_with("blob-"))
            .count()
    };
    let mut batch = store.begin().unwrap();
    for n in 0..20u64 {
        put_blob(
            &mut batch,
            &format!("blob {n}"),
            &value(n, 1000 + n as usize),
        );
    }
    batch.commit().unwrap();
    assert_eq!(blob_files(), 1);
    for n in 0..20u64 {
        assert_eq!(
            store.blob(&format!("blob {n}")).unwrap(),
            Some(value(n, 1000 + n as usize))
        );
    }
    assert_eq!(store.blobs().len(), 20);

    // Rewriting all of them frees the old file; rewriting one keeps it.
    let mut batch = store.begin().unwrap();
    for n in 0..20u64 {
        put_blob(&mut batch, &format!("blob {n}"), &value(n + 100, 500));
    }
    batch.commit().unwrap();
    assert_eq!(blob_files(), 1);
    let mut batch = store.begin().unwrap();
    put_blob(&mut batch, "blob 3", b"alone");
    batch.commit().unwrap();
    assert_eq!(blob_files(), 2);
    assert_eq!(
        store.blob("blob 3").unwrap().as_deref(),
        Some(&b"alone"[..])
    );
    assert_eq!(store.blob("blob 4").unwrap(), Some(value(104, 500)));
}

#[test]
fn tables_and_blobs_can_be_listed() {
    let (_, store) = store();
    assert!(store.tables().is_empty() && store.blobs().is_empty());
    let mut batch = store.begin().unwrap();
    batch.put("zebra", b"k", b"v").unwrap();
    batch.put("apple", b"k", b"v").unwrap();
    put_blob(&mut batch, "two", b"2");
    put_blob(&mut batch, "one", b"1");
    batch.commit().unwrap();
    assert_eq!(store.tables(), ["apple", "zebra"]);
    assert_eq!(store.blobs(), ["one", "two"]);
}

#[test]
fn blobs_and_tables_do_not_share_names() {
    let (_, store) = store();
    let mut batch = store.begin().unwrap();
    batch.put("same", b"k", b"table").unwrap();
    put_blob(&mut batch, "same", b"blob");
    batch.commit().unwrap();
    let mut batch = store.begin().unwrap();
    batch.clear("same").unwrap();
    batch.commit().unwrap();
    assert_eq!(store.blob("same").unwrap().as_deref(), Some(&b"blob"[..]));
    assert!(contents(&store, "same").is_empty());
}

// -- Options ---------------------------------------------------------------------

#[test]
fn a_store_opens_under_different_options_than_it_was_written_with() {
    let dir = MemDir::new();
    let want = entries(0, 500, 30);
    commit_sorted(&open(&dir, &small()), "t", &want);
    let store = open(&dir, &Options::default());
    assert_eq!(contents(&store, "t").len(), 500);
    commit_sorted(&store, "t", &entries(500, 500, 30));
    assert_eq!(contents(&open(&dir, &small()), "t").len(), 1000);
}

/// A directory that notes when it and the files it opened are dropped.
struct Watched {
    files: MemDir,
    log: std::sync::Arc<std::sync::Mutex<Vec<&'static str>>>,
}

struct WatchedFile {
    file: std::sync::Arc<dyn sigmakee_rs_lsm::ReadFile>,
    log: std::sync::Arc<std::sync::Mutex<Vec<&'static str>>>,
}

impl Drop for Watched {
    fn drop(&mut self) {
        self.log.lock().unwrap().push("dir");
    }
}

impl Drop for WatchedFile {
    fn drop(&mut self) {
        self.log.lock().unwrap().push("file");
    }
}

impl sigmakee_rs_lsm::ReadFile for WatchedFile {
    fn len(&self) -> sigmakee_rs_lsm::Result<u64> {
        self.file.len()
    }
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> sigmakee_rs_lsm::Result<()> {
        self.file.read_at(offset, buf)
    }
}

impl Dir for Watched {
    fn create(&self, name: &str) -> sigmakee_rs_lsm::Result<Box<dyn sigmakee_rs_lsm::AppendFile>> {
        self.files.create(name)
    }
    fn open(
        &self,
        name: &str,
    ) -> sigmakee_rs_lsm::Result<std::sync::Arc<dyn sigmakee_rs_lsm::ReadFile>> {
        Ok(std::sync::Arc::new(WatchedFile {
            file: self.files.open(name)?,
            log: self.log.clone(),
        }))
    }
    fn remove(&self, name: &str) -> sigmakee_rs_lsm::Result<()> {
        self.files.remove(name)
    }
    fn list(&self) -> sigmakee_rs_lsm::Result<Vec<String>> {
        self.files.list()
    }
}

#[test]
fn a_dropped_store_closes_its_files_before_its_directory() {
    let files = MemDir::new();
    {
        let store = open(&files, &small());
        commit_sorted(&store, "t", &entries(0, 10, 8));
    }
    let log = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let dir = Watched {
        files,
        log: log.clone(),
    };
    let store = Store::open(std::sync::Arc::new(dir), small()).unwrap();
    assert_eq!(store.get("t", &key(3)).unwrap().map(|v| v.len()), Some(8));
    drop(store);
    let log = log.lock().unwrap();
    assert_eq!(log.last(), Some(&"dir"), "{log:?}");
    assert!(log.contains(&"file"), "{log:?}");
}

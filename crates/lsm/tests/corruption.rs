//! A damaged file is reported; it never produces wrong data or a panic.

mod common;

use std::sync::Arc;

use common::*;
use sigmakee_rs_lsm::{Dir, Error, MemDir, Options, Store, Unsynced};

const BLOB: &str = "blob";

/// What the store held after its first commit and after its second.
struct Expected {
    earlier: Held,
    latest: Held,
}

/// A table's rows and the blob.
type Held = (Vec<(Vec<u8>, Vec<u8>)>, Option<Vec<u8>>);

fn options() -> Options {
    Options {
        inline_merge: false,
        ..small()
    }
}

/// A store of two commits: two runs and a blob.
fn build() -> (MemDir, Expected) {
    let dir = MemDir::new();
    let store = open(&dir, &options());
    let mut batch = store.begin().unwrap();
    {
        let mut writer = batch.sorted("t").unwrap();
        for (k, v) in entries(0, 60, 30) {
            writer.put(&k, &v).unwrap();
        }
    }
    put_blob(&mut batch, BLOB, &value(9, 2000));
    batch.commit().unwrap();
    let earlier = (contents(&store, "t"), store.blob(BLOB).unwrap());

    let mut batch = store.begin().unwrap();
    batch.put("t", &key(1000), &value(1000, 700)).unwrap();
    batch.delete("t", &key(3)).unwrap();
    batch.commit().unwrap();
    let latest = (contents(&store, "t"), store.blob(BLOB).unwrap());
    (dir, Expected { earlier, latest })
}

fn is_damage(error: &Error) -> bool {
    matches!(
        error,
        Error::Corrupt { .. } | Error::Io(_) | Error::Format { .. }
    )
}

/// Read everything from a damaged copy.  Every answer must be an error or
/// exactly right; a damaged manifest may also fall back to the commit
/// before.
fn read_everything(dir: &MemDir, expected: &Expected, damaged: &str, what: &str) {
    let store = match Store::open(Arc::new(dir.clone()), options()) {
        Ok(store) => store,
        Err(e) => {
            assert!(is_damage(&e), "open {what}: {e}");
            return;
        }
    };
    let manifest = damaged.starts_with("MANIFEST");
    let mut rows = Vec::new();
    let scanned = store.scan("t", &mut |k, v| {
        rows.push((k.to_vec(), v.to_vec()));
        true
    });
    match scanned {
        Ok(()) => assert!(
            rows == expected.latest.0 || (manifest && rows == expected.earlier.0),
            "a scan returned wrong rows {what}"
        ),
        Err(e) => assert!(is_damage(&e), "scan {what}: {e}"),
    }
    for (k, v) in &expected.latest.0 {
        match store.get("t", k) {
            Ok(found) => assert!(
                found.as_ref() == Some(v) || manifest,
                "a lookup returned a wrong value {what}"
            ),
            Err(e) => assert!(is_damage(&e), "get {what}: {e}"),
        }
    }
    match store.blob(BLOB) {
        Ok(found) => assert_eq!(
            found, expected.latest.1,
            "a blob read returned wrong bytes {what}"
        ),
        Err(e) => assert!(is_damage(&e), "blob {what}: {e}"),
    }
}

#[test]
fn a_flipped_byte_anywhere_is_detected() {
    let (dir, expected) = build();
    let mut flipped = 0;
    for name in dir.list().unwrap() {
        let len = dir.file_len(&name).unwrap();
        for offset in 0..len {
            let copy = dir.crashed(Unsynced::Kept);
            assert!(copy.corrupt(&name, offset));
            read_everything(
                &copy,
                &expected,
                &name,
                &format!("with byte {offset} of `{name}` flipped"),
            );
            flipped += 1;
        }
    }
    assert!(
        flipped > 4000,
        "the store is big enough to be a real test: {flipped} bytes"
    );
}

#[test]
fn a_truncated_file_is_detected() {
    let (dir, expected) = build();
    for name in dir.list().unwrap() {
        let len = dir.file_len(&name).unwrap();
        for keep in (0..len).step_by(7) {
            let copy = dir.crashed(Unsynced::Kept);
            assert!(copy.truncate(&name, keep));
            read_everything(
                &copy,
                &expected,
                &name,
                &format!("with `{name}` cut to {keep} bytes"),
            );
        }
    }
}

#[test]
fn a_missing_file_is_detected() {
    let (dir, expected) = build();
    for name in dir.list().unwrap() {
        let copy = dir.crashed(Unsynced::Kept);
        copy.remove(&name).unwrap();
        read_everything(&copy, &expected, &name, &format!("with `{name}` missing"));
    }
}

#[test]
fn an_undamaged_copy_reads_back_in_full() {
    let (dir, expected) = build();
    let copy = dir.crashed(Unsynced::Kept);
    let store = open(&copy, &options());
    assert_eq!(contents(&store, "t"), expected.latest.0);
    assert_eq!(store.blob(BLOB).unwrap(), expected.latest.1);
}

#[test]
fn a_directory_of_unrelated_files_is_not_mistaken_for_a_store() {
    let dir = MemDir::new();
    let mut file = dir.create("MANIFEST-A").unwrap();
    file.append(b"this is not a manifest").unwrap();
    file.sync().unwrap();
    drop(file);
    match Store::open(Arc::new(dir.clone()), options()) {
        Ok(store) => assert!(contents(&store, "t").is_empty()),
        Err(e) => assert!(is_damage(&e), "{e}"),
    }
}

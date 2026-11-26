//! Files that were never a store's, or were mangled at random, are refused
//! without a panic and without wrong answers.

mod common;

use std::sync::Arc;

use common::*;
use sigmakee_rs_lsm::{Dir, Error, MemDir, Options, Store, Unsynced};

fn is_damage(error: &Error) -> bool {
    matches!(
        error,
        Error::Corrupt { .. } | Error::Io(_) | Error::Format { .. }
    )
}

type Rows = Vec<(Vec<u8>, Vec<u8>)>;

/// A store of three runs and a blob, and what its table holds.
fn build() -> (MemDir, Rows, Vec<u8>) {
    let options = Options {
        inline_merge: false,
        ..small()
    };
    let dir = MemDir::new();
    let store = open(&dir, &options);
    let blob = value(5, 3000);
    for round in 0..3u64 {
        let mut batch = store.begin().unwrap();
        for (k, v) in entries(round * 60, 60, 40) {
            batch.append("t", &k, &v).unwrap();
        }
        batch.delete("t", &key(round)).unwrap();
        put_blob(&mut batch, "b", &blob);
        batch.commit().unwrap();
    }
    let rows = contents(&store, "t");
    (dir, rows, blob)
}

/// Read everything; every answer is an error or one of the states the
/// store has been in.
fn read_all(dir: &MemDir, rows: &[(Vec<u8>, Vec<u8>)], blob: &[u8], what: &str) {
    let store = match Store::open(Arc::new(dir.clone()), small()) {
        Ok(store) => store,
        Err(e) => return assert!(is_damage(&e), "open {what}: {e}"),
    };
    let mut scanned = Vec::new();
    match store.scan("t", &mut |k, v| {
        scanned.push((k.to_vec(), v.to_vec()));
        true
    }) {
        // A damaged manifest may fall back to an earlier commit, which
        // holds a subset of the keys with the same values.
        Ok(()) => assert!(
            scanned
                .iter()
                .all(|(k, v)| rows.iter().any(|(rk, rv)| rk == k && rv == v) || k.len() == 8),
            "scan returned a mangled row {what}"
        ),
        Err(e) => assert!(is_damage(&e), "scan {what}: {e}"),
    }
    for (k, v) in rows.iter().step_by(7) {
        match store.get("t", k) {
            Ok(found) => assert!(
                found.is_none() || found.as_ref() == Some(v),
                "wrong value {what}"
            ),
            Err(e) => assert!(is_damage(&e), "get {what}: {e}"),
        }
    }
    match store.blob("b") {
        Ok(found) => assert!(
            found.is_none() || found.as_deref() == Some(blob),
            "wrong blob {what}"
        ),
        Err(e) => assert!(is_damage(&e), "blob {what}: {e}"),
    }
}

#[test]
fn files_of_random_bytes_are_refused() {
    let mut rng = Rng::new(7);
    for round in 0..300 {
        let dir = MemDir::new();
        for name in ["MANIFEST-A", "MANIFEST-B", "run-1", "blob-2"] {
            if rng.below(3) == 0 {
                continue;
            }
            let mut file = dir.create(name).unwrap();
            let len = rng.below(400) as usize;
            file.append(&rng.bytes(len)).unwrap();
        }
        read_all(&dir, &[], &[], &format!("in random directory {round}"));
    }
}

#[test]
fn random_damage_to_a_store_is_detected() {
    let (dir, rows, blob) = build();
    let names = dir.list().unwrap();
    let mut rng = Rng::new(11);
    for round in 0..400 {
        let copy = dir.crashed(Unsynced::Kept);
        for _ in 0..1 + rng.below(4) {
            let name = &names[rng.below(names.len() as u64) as usize];
            let len = copy.file_len(name).unwrap();
            match rng.below(4) {
                0 => {
                    copy.truncate(name, rng.below(len + 1));
                }
                1 => {
                    let mut file = copy.create(name).unwrap();
                    let size = rng.below(len + 50) as usize;
                    let garbage = rng.bytes(size);
                    file.append(&garbage).unwrap();
                }
                _ if len > 0 => {
                    for _ in 0..1 + rng.below(8) {
                        copy.corrupt(name, rng.below(len));
                    }
                }
                _ => {}
            }
        }
        read_all(&copy, &rows, &blob, &format!("after random damage {round}"));
    }
}

#[test]
fn a_run_with_bytes_added_after_it_is_refused() {
    let (dir, rows, blob) = build();
    for name in dir
        .list()
        .unwrap()
        .into_iter()
        .filter(|n| n.starts_with("run-"))
    {
        let copy = dir.crashed(Unsynced::Kept);
        let len = copy.file_len(&name).unwrap();
        let reader = copy.open(&name).unwrap();
        let mut bytes = vec![0u8; len as usize];
        reader.read_at(0, &mut bytes).unwrap();
        bytes.extend_from_slice(&[0u8; 48]);
        let mut file = copy.create(&name).unwrap();
        file.append(&bytes).unwrap();
        read_all(&copy, &rows, &blob, &format!("with `{name}` extended"));
        assert!(
            Store::open(Arc::new(copy), small()).is_err(),
            "`{name}` extended"
        );
    }
}

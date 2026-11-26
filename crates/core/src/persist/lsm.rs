// crates/core/src/persist/lsm.rs
//
// Record store over `sigmakee-rs-lsm`: a directory of immutable sorted files.
//
// Whole-cache blobs are the engine's named blobs, each paged cache's record
// table is one of its tables, and the format stamp is a blob of its own.
// One persist is one engine batch, so it is all-or-nothing.

use std::sync::Arc;

use sigmakee_rs_lsm::{Batch, Dir, Options, Store};

use super::backend::{PersistenceBackend, RecordSource, ValueWriter};
use super::FORMAT_VERSION;
use crate::{DiagResult, Diagnostic};

/// The blob holding the format stamp.  Cache names never start with a dot.
const FORMAT_BLOB: &str = ".format";

fn store_error(e: impl std::fmt::Display) -> Box<Diagnostic> {
    Box::new(Diagnostic::new_error(
        "db",
        "error",
        format!("record store error: {e}"),
    ))
}

/// An opened directory store; the counterpart of `LmdbEnv`.
pub(crate) struct LsmStore {
    store: Store,
}

impl LsmStore {
    /// Open the store kept in `dir`, creating it in an empty directory.  A
    /// store written by another format revision is emptied for a cold
    /// rebuild.
    pub(crate) fn open(dir: Arc<dyn Dir>) -> DiagResult<Self> {
        let store = match Store::open(Arc::clone(&dir), Options::default()) {
            Err(sigmakee_rs_lsm::Error::Format { .. }) => {
                crate::log!(
                    Warn,
                    "sigmakee_rs_core::persist",
                    "record store format is stale; clearing for a cold rebuild".to_string()
                );
                Store::erase(&*dir).map_err(store_error)?;
                Store::open(dir, Options::default())
            }
            opened => opened,
        }
        .map_err(store_error)?;
        let stamp = store.blob(FORMAT_BLOB).map_err(store_error)?;
        if stamp.as_deref() != Some(&FORMAT_VERSION.to_le_bytes()[..]) {
            let mut batch = store.begin().map_err(store_error)?;
            if stamp.is_some() {
                crate::log!(
                    Warn,
                    "sigmakee_rs_core::persist",
                    "persisted cache format is stale; clearing for a cold rebuild".to_string()
                );
                for table in store.tables() {
                    batch.clear(&table).map_err(store_error)?;
                }
                for blob in store.blobs() {
                    batch.remove_blob(&blob).map_err(store_error)?;
                }
            }
            let bytes = FORMAT_VERSION.to_le_bytes();
            batch
                .put_blob(FORMAT_BLOB, bytes.len() as u64, &mut |sink| {
                    sink.write_all(&bytes)
                })
                .map_err(store_error)?;
            batch.commit().map_err(store_error)?;
        }
        Ok(Self { store })
    }
}

impl RecordSource for LsmStore {
    fn get_record(&self, table: &str, key: &[u8]) -> DiagResult<Option<Vec<u8>>> {
        self.store.get(table, key).map_err(store_error)
    }

    fn scan_records(&self, table: &str, visit: &mut dyn FnMut(&[u8]) -> bool) -> DiagResult<()> {
        self.store
            .scan(table, &mut |_, value| visit(value))
            .map_err(store_error)
    }
}

/// Writes against an [`LsmStore`] in one batch, opened on the first write
/// and committed by `commit`; dropping the backend uncommitted leaves the
/// store as it was.
pub(crate) struct LsmBackend<'a> {
    store: &'a LsmStore,
    batch: Option<Batch<'a>>,
}

impl<'a> LsmBackend<'a> {
    /// A backend that writes against `store`.
    pub(crate) fn new(store: &'a LsmStore) -> Self {
        Self { store, batch: None }
    }

    fn batch(&mut self) -> DiagResult<&mut Batch<'a>> {
        let batch = match self.batch.take() {
            Some(batch) => batch,
            None => self.store.store.begin().map_err(store_error)?,
        };
        Ok(self.batch.insert(batch))
    }
}

impl PersistenceBackend for LsmBackend<'_> {
    fn put_with(&mut self, key: &str, len: usize, write: ValueWriter<'_>) -> DiagResult<()> {
        self.batch()?
            .put_blob(key, len as u64, write)
            .map_err(|e| store_error(format!("{key}: {e}")))
    }

    fn get(&self, key: &str) -> DiagResult<Option<Vec<u8>>> {
        match &self.batch {
            Some(batch) => batch.blob(key),
            None => self.store.store.blob(key),
        }
        .map_err(store_error)
    }

    fn remove(&mut self, key: &str) -> DiagResult<()> {
        self.batch()?.remove_blob(key).map_err(store_error)
    }

    fn put_record(&mut self, table: &str, key: &[u8], value: &[u8]) -> DiagResult<()> {
        // A cache writes its records in ascending key order, which `append`
        // passes straight through to the store's files.
        self.batch()?.append(table, key, value).map_err(store_error)
    }

    fn delete_record(&mut self, table: &str, key: &[u8]) -> DiagResult<()> {
        self.batch()?.delete(table, key).map_err(store_error)
    }

    fn clear_records(&mut self, table: &str) -> DiagResult<()> {
        self.batch()?.clear(table).map_err(store_error)
    }

    fn commit(&mut self) -> DiagResult<()> {
        match self.batch.take() {
            Some(batch) => batch.commit().map_err(store_error),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sigmakee_rs_lsm::MemDir;

    fn open(dir: &MemDir) -> LsmStore {
        LsmStore::open(Arc::new(dir.clone())).expect("open")
    }

    fn scan(store: &LsmStore, table: &str) -> Vec<Vec<u8>> {
        let mut values = Vec::new();
        store
            .scan_records(table, &mut |value| {
                values.push(value.to_vec());
                true
            })
            .unwrap();
        values
    }

    #[test]
    fn a_store_of_another_engine_revision_is_emptied() {
        use sigmakee_rs_lsm::Dir;

        let dir = MemDir::new();
        {
            let store = open(&dir);
            let mut backend = LsmBackend::new(&store);
            backend.put_record("t", b"k", b"v").unwrap();
            backend.commit().unwrap();
        }
        let mut other = dir.create("unrelated").unwrap();
        other.append(b"kept").unwrap();
        other.sync().unwrap();
        drop(other);
        for name in dir.list().unwrap() {
            if !name.starts_with("MANIFEST-") {
                continue;
            }
            let len = dir.file_len(&name).unwrap() as usize;
            let mut bytes = vec![0u8; len];
            dir.open(&name).unwrap().read_at(0, &mut bytes).unwrap();
            if len < 20 {
                continue;
            }
            bytes.truncate(len - 8);
            bytes[8] = bytes[8].wrapping_add(1);
            let sum = xxhash_rust::xxh64::xxh64(&bytes, 0);
            bytes.extend_from_slice(&sum.to_le_bytes());
            dir.remove(&name).unwrap();
            let mut file = dir.create(&name).unwrap();
            file.append(&bytes).unwrap();
            file.sync().unwrap();
        }

        let store = open(&dir);
        assert_eq!(
            store.get_record("t", b"k").unwrap(),
            None,
            "old records gone"
        );
        assert!(dir.file_len("unrelated").is_some(), "other files untouched");
        let mut backend = LsmBackend::new(&store);
        backend.put_record("t", b"k", b"new").unwrap();
        backend.commit().unwrap();
        drop(backend);
        drop(store);
        assert_eq!(
            open(&dir).get_record("t", b"k").unwrap(),
            Some(b"new".to_vec())
        );
    }

    #[test]
    fn records_and_blobs_commit_together_and_survive_a_reopen() {
        let dir = MemDir::new();
        {
            let store = open(&dir);
            assert_eq!(store.get_record("t", b"k").unwrap(), None, "empty store");
            let mut backend = LsmBackend::new(&store);
            backend.put_record("t", b"k2", b"v2").unwrap();
            backend.put_record("t", b"k", b"v").unwrap();
            backend.put_record("u", b"k", b"other").unwrap();
            backend.delete_record("t", b"absent").unwrap();
            backend.put("blob", b"hello").unwrap();
            assert_eq!(
                backend.get("blob").unwrap().as_deref(),
                Some(&b"hello"[..]),
                "a backend reads its own uncommitted blob"
            );
            assert_eq!(store.get_record("t", b"k").unwrap(), None, "uncommitted");
            backend.commit().unwrap();
        }
        let store = open(&dir);
        assert_eq!(
            store.get_record("t", b"k").unwrap().as_deref(),
            Some(&b"v"[..])
        );
        assert_eq!(
            store.get_record("u", b"k").unwrap().as_deref(),
            Some(&b"other"[..])
        );
        assert_eq!(scan(&store, "t"), vec![b"v".to_vec(), b"v2".to_vec()]);
        assert_eq!(
            LsmBackend::new(&store).get("blob").unwrap().as_deref(),
            Some(&b"hello"[..])
        );
    }

    #[test]
    fn the_last_write_to_a_key_wins_and_a_clear_drops_what_came_before() {
        let dir = MemDir::new();
        let store = open(&dir);
        let mut backend = LsmBackend::new(&store);
        backend.put_record("t", b"a", b"1").unwrap();
        backend.delete_record("t", b"a").unwrap();
        backend.put_record("t", b"b", b"1").unwrap();
        backend.put_record("t", b"b", b"2").unwrap();
        backend.put_record("u", b"gone", b"1").unwrap();
        backend.clear_records("u").unwrap();
        backend.put_record("u", b"kept", b"1").unwrap();
        backend.commit().unwrap();
        assert_eq!(store.get_record("t", b"a").unwrap(), None);
        assert_eq!(
            store.get_record("t", b"b").unwrap().as_deref(),
            Some(&b"2"[..])
        );
        assert_eq!(scan(&store, "u"), vec![b"1".to_vec()]);
        assert_eq!(store.get_record("u", b"gone").unwrap(), None);
    }

    #[test]
    fn a_backend_dropped_uncommitted_changes_nothing() {
        let dir = MemDir::new();
        let store = open(&dir);
        {
            let mut backend = LsmBackend::new(&store);
            backend.put_record("t", b"k", b"v").unwrap();
            backend.put("blob", b"hello").unwrap();
        }
        assert_eq!(store.get_record("t", b"k").unwrap(), None);
        let mut backend = LsmBackend::new(&store);
        assert_eq!(backend.get("blob").unwrap(), None);
        backend.remove("blob").unwrap();
        backend.commit().unwrap();
    }

    #[test]
    fn a_store_of_another_format_revision_is_emptied() {
        let dir = MemDir::new();
        {
            let store = open(&dir);
            let mut backend = LsmBackend::new(&store);
            backend.put_record("t", b"k", b"v").unwrap();
            backend.put("blob", b"hello").unwrap();
            backend
                .put(FORMAT_BLOB, &(FORMAT_VERSION + 1).to_le_bytes())
                .unwrap();
            backend.commit().unwrap();
        }
        let store = open(&dir);
        assert_eq!(store.get_record("t", b"k").unwrap(), None);
        assert_eq!(LsmBackend::new(&store).get("blob").unwrap(), None);
        let mut backend = LsmBackend::new(&store);
        backend.put_record("t", b"k", b"again").unwrap();
        backend.commit().unwrap();
        assert_eq!(
            open(&dir).get_record("t", b"k").unwrap().as_deref(),
            Some(&b"again"[..])
        );
    }
}

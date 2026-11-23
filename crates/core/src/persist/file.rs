// crates/core/src/persist/file.rs
//
// Single-file record store for targets without LMDB (the browser).
//
// The same layout as `env.rs` -- one keyed `caches` table of whole-cache
// blobs, a `meta` table holding the format stamp, and one record table per
// paged cache -- kept in a redb database over a caller-supplied `StoreFile`.
// redb pages the file through a bounded cache, so the store's size never
// shows up in memory.

use std::fmt::Debug;
use std::io;

use redb::{
    BackendError, Builder, Database, ReadableDatabase, ReadableTable, StorageBackend,
    TableDefinition, TableError, WriteTransaction,
};

use super::backend::{PersistenceBackend, RecordSource, ValueWriter};
use super::FORMAT_VERSION;
use crate::{DiagResult, Diagnostic};

/// A random-access file a [`KnowledgeBase`](crate::KnowledgeBase) can keep
/// its store in.  Every call is synchronous; `read` and `write` transfer the
/// whole buffer or fail.
pub trait StoreFile: Debug + Send + Sync + 'static {
    /// The file's length in bytes.
    fn size(&self) -> io::Result<u64>;
    /// Fill `out` from `offset`.
    fn read(&self, offset: u64, out: &mut [u8]) -> io::Result<()>;
    /// Write `data` at `offset`.
    fn write(&self, offset: u64, data: &[u8]) -> io::Result<()>;
    /// Truncate or zero-extend the file to `len` bytes.
    fn set_size(&self, len: u64) -> io::Result<()>;
    /// Make every completed write durable.
    fn sync(&self) -> io::Result<()>;
}

#[derive(Debug)]
struct Adapter<F>(F);

impl<F: StoreFile> StorageBackend for Adapter<F> {
    fn len(&self) -> Result<u64, BackendError> {
        self.0.size().map_err(BackendError::Io)
    }
    fn read(&self, offset: u64, out: &mut [u8]) -> Result<(), BackendError> {
        self.0.read(offset, out).map_err(BackendError::Io)
    }
    fn set_len(&self, len: u64) -> Result<(), BackendError> {
        self.0.set_size(len).map_err(BackendError::Io)
    }
    fn sync_data(&self) -> Result<(), BackendError> {
        self.0.sync().map_err(BackendError::Io)
    }
    fn write(&self, offset: u64, data: &[u8]) -> Result<(), BackendError> {
        self.0.write(offset, data).map_err(BackendError::Io)
    }
}

/// Bytes of the file redb keeps in memory.
const PAGE_CACHE_BYTES: usize = 64 << 20;

/// Record writes buffered before they are sorted and applied.  Keys are
/// content hashes, so applying them in key order is what keeps a write from
/// touching every page of the table.
const STAGED_BYTES: usize = 32 << 20;

const CACHES: TableDefinition<&str, &[u8]> = TableDefinition::new("caches");
const META: TableDefinition<&str, u64> = TableDefinition::new("meta");
const META_KEY_FORMAT: &str = "format_version";

fn store_error(e: impl std::fmt::Display) -> Box<Diagnostic> {
    Box::new(Diagnostic::new_error(
        "db",
        "error",
        format!("store error: {e}"),
    ))
}

/// The redb table holding the records of the cache table `name`; prefixed so
/// no cache name can collide with `caches` or `meta`.
fn record_table(name: &str) -> String {
    format!("records/{name}")
}

type Records<'n> = TableDefinition<'n, &'static [u8], &'static [u8]>;

/// An opened single-file store; the counterpart of `LmdbEnv`.
pub(crate) struct FileStore {
    db: Database,
}

impl FileStore {
    /// Open the store kept in `file`, creating it in an empty file.  A store
    /// written by another format revision is emptied for a cold rebuild.
    pub(crate) fn open(file: impl StoreFile) -> DiagResult<Self> {
        let db = Builder::new()
            .set_cache_size(PAGE_CACHE_BYTES)
            .create_with_backend(Adapter(file))
            .map_err(store_error)?;
        let txn = db.begin_write().map_err(store_error)?;
        let stamp = txn
            .open_table(META)
            .map_err(store_error)?
            .get(META_KEY_FORMAT)
            .map_err(store_error)?
            .map(|v| v.value());
        if stamp != Some(FORMAT_VERSION) {
            if stamp.is_some() {
                crate::log!(
                    Warn,
                    "sigmakee_rs_core::persist",
                    "persisted cache format is stale; clearing for a cold rebuild".to_string()
                );
                let tables: Vec<_> = txn.list_tables().map_err(store_error)?.collect();
                for table in tables {
                    txn.delete_table(table).map_err(store_error)?;
                }
            }
            txn.open_table(META)
                .map_err(store_error)?
                .insert(META_KEY_FORMAT, FORMAT_VERSION)
                .map_err(store_error)?;
        }
        txn.open_table(CACHES).map_err(store_error)?;
        txn.commit().map_err(store_error)?;
        Ok(Self { db })
    }
}

impl RecordSource for FileStore {
    fn get_record(&self, table: &str, key: &[u8]) -> DiagResult<Option<Vec<u8>>> {
        let name = record_table(table);
        let txn = self.db.begin_read().map_err(store_error)?;
        match txn.open_table(Records::new(&name)) {
            Ok(records) => Ok(records
                .get(key)
                .map_err(store_error)?
                .map(|v| v.value().to_vec())),
            Err(TableError::TableDoesNotExist(_)) => Ok(None),
            Err(e) => Err(store_error(e)),
        }
    }

    fn scan_records(&self, table: &str, visit: &mut dyn FnMut(&[u8]) -> bool) -> DiagResult<()> {
        let name = record_table(table);
        let txn = self.db.begin_read().map_err(store_error)?;
        let records = match txn.open_table(Records::new(&name)) {
            Ok(records) => records,
            Err(TableError::TableDoesNotExist(_)) => return Ok(()),
            Err(e) => return Err(store_error(e)),
        };
        for row in records.iter().map_err(store_error)? {
            let (_, value) = row.map_err(store_error)?;
            if !visit(value.value()) {
                break;
            }
        }
        Ok(())
    }
}

fn blob(
    caches: &impl ReadableTable<&'static str, &'static [u8]>,
    key: &str,
) -> DiagResult<Option<Vec<u8>>> {
    Ok(caches
        .get(key)
        .map_err(store_error)?
        .map(|v| v.value().to_vec()))
}

/// Writes against a [`FileStore`] in one transaction, opened on the first
/// write and committed by `commit`; dropping the backend uncommitted leaves
/// the store as it was.
pub(crate) struct FileBackend<'a> {
    store: &'a FileStore,
    txn: Option<WriteTransaction>,
    /// The record table `staged` belongs to.
    table: String,
    /// Record writes (`None` = delete) not yet applied, in arrival order.
    staged: Vec<(Vec<u8>, Option<Vec<u8>>)>,
    staged_bytes: usize,
}

impl<'a> FileBackend<'a> {
    /// A backend that writes against `store`.
    pub(crate) fn new(store: &'a FileStore) -> Self {
        Self {
            store,
            txn: None,
            table: String::new(),
            staged: Vec::new(),
            staged_bytes: 0,
        }
    }

    fn txn(&mut self) -> DiagResult<&WriteTransaction> {
        let txn = match self.txn.take() {
            Some(txn) => txn,
            None => self.store.db.begin_write().map_err(store_error)?,
        };
        Ok(self.txn.insert(txn))
    }

    fn stage(&mut self, table: &str, key: &[u8], value: Option<&[u8]>) -> DiagResult<()> {
        if self.table != table {
            self.apply_staged()?;
            table.clone_into(&mut self.table);
        }
        self.staged_bytes += key.len() + value.map_or(0, <[u8]>::len);
        self.staged.push((key.to_vec(), value.map(<[u8]>::to_vec)));
        if self.staged_bytes >= STAGED_BYTES {
            self.apply_staged()?;
        }
        Ok(())
    }

    /// Apply the staged record writes in key order.  The sort is stable, so
    /// the last write to a key wins.
    fn apply_staged(&mut self) -> DiagResult<()> {
        self.staged_bytes = 0;
        if self.staged.is_empty() {
            return Ok(());
        }
        let mut staged = std::mem::take(&mut self.staged);
        staged.sort_by(|a, b| a.0.cmp(&b.0));
        let name = record_table(&self.table);
        let mut records = self
            .txn()?
            .open_table(Records::new(&name))
            .map_err(store_error)?;
        for (key, value) in &staged {
            match value {
                Some(value) => records
                    .insert(key.as_slice(), value.as_slice())
                    .map(drop)
                    .map_err(store_error)?,
                None => records
                    .remove(key.as_slice())
                    .map(drop)
                    .map_err(store_error)?,
            }
        }
        Ok(())
    }
}

impl PersistenceBackend for FileBackend<'_> {
    fn put_with(&mut self, key: &str, len: usize, write: ValueWriter<'_>) -> DiagResult<()> {
        let mut caches = self.txn()?.open_table(CACHES).map_err(store_error)?;
        let mut reserved = caches.insert_reserve(key, len).map_err(store_error)?;
        let mut sink: &mut [u8] = reserved.as_mut();
        write(&mut sink).map_err(|e| store_error(format!("{key}: {e}")))?;
        if !sink.is_empty() {
            return Err(store_error(format!(
                "{key}: declared {len} bytes, left {} unwritten",
                sink.len()
            )));
        }
        Ok(())
    }

    fn get(&self, key: &str) -> DiagResult<Option<Vec<u8>>> {
        match &self.txn {
            Some(txn) => blob(&txn.open_table(CACHES).map_err(store_error)?, key),
            None => {
                let txn = self.store.db.begin_read().map_err(store_error)?;
                blob(&txn.open_table(CACHES).map_err(store_error)?, key)
            }
        }
    }

    fn remove(&mut self, key: &str) -> DiagResult<()> {
        let mut caches = self.txn()?.open_table(CACHES).map_err(store_error)?;
        caches.remove(key).map_err(store_error)?;
        Ok(())
    }

    fn put_record(&mut self, table: &str, key: &[u8], value: &[u8]) -> DiagResult<()> {
        self.stage(table, key, Some(value))
    }

    fn delete_record(&mut self, table: &str, key: &[u8]) -> DiagResult<()> {
        self.stage(table, key, None)
    }

    fn clear_records(&mut self, table: &str) -> DiagResult<()> {
        if self.table == table {
            self.staged.clear();
            self.staged_bytes = 0;
        }
        let name = record_table(table);
        self.txn()?
            .delete_table(Records::new(&name))
            .map_err(store_error)?;
        Ok(())
    }

    fn commit(&mut self) -> DiagResult<()> {
        self.apply_staged()?;
        if let Some(txn) = self.txn.take() {
            txn.commit().map_err(store_error)?;
        }
        Ok(())
    }
}

/// An in-memory [`StoreFile`] whose clones share one buffer, so a test can
/// reopen what an earlier store wrote.
#[cfg(test)]
#[derive(Debug, Clone, Default)]
pub(crate) struct MemoryFile(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

#[cfg(test)]
impl MemoryFile {
    fn bytes(&self) -> std::sync::MutexGuard<'_, Vec<u8>> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
impl StoreFile for MemoryFile {
    fn size(&self) -> io::Result<u64> {
        Ok(self.bytes().len() as u64)
    }
    fn read(&self, offset: u64, out: &mut [u8]) -> io::Result<()> {
        let bytes = self.bytes();
        let start = offset as usize;
        let from = bytes
            .get(start..start + out.len())
            .ok_or_else(|| io::Error::from(io::ErrorKind::UnexpectedEof))?;
        out.copy_from_slice(from);
        Ok(())
    }
    fn write(&self, offset: u64, data: &[u8]) -> io::Result<()> {
        let mut bytes = self.bytes();
        let end = offset as usize + data.len();
        if bytes.len() < end {
            bytes.resize(end, 0);
        }
        bytes[offset as usize..end].copy_from_slice(data);
        Ok(())
    }
    fn set_size(&self, len: u64) -> io::Result<()> {
        self.bytes().resize(len as usize, 0);
        Ok(())
    }
    fn sync(&self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scan(store: &FileStore, table: &str) -> Vec<Vec<u8>> {
        let mut seen = Vec::new();
        store
            .scan_records(table, &mut |value| {
                seen.push(value.to_vec());
                true
            })
            .unwrap();
        seen
    }

    #[test]
    fn records_and_blobs_survive_a_reopen() {
        let file = MemoryFile::default();
        {
            let store = FileStore::open(file.clone()).unwrap();
            assert_eq!(store.get_record("t", b"k").unwrap(), None, "empty store");
            assert!(scan(&store, "t").is_empty());
            let mut backend = FileBackend::new(&store);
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
            backend.commit().unwrap();
        }
        let store = FileStore::open(file).unwrap();
        assert_eq!(
            store.get_record("t", b"k").unwrap().as_deref(),
            Some(&b"v"[..])
        );
        assert_eq!(
            store.get_record("u", b"k").unwrap().as_deref(),
            Some(&b"other"[..])
        );
        assert_eq!(scan(&store, "t"), vec![b"v".to_vec(), b"v2".to_vec()]);
        let backend = FileBackend::new(&store);
        assert_eq!(backend.get("blob").unwrap().as_deref(), Some(&b"hello"[..]));
        assert_eq!(backend.get("absent").unwrap(), None);
    }

    #[test]
    fn the_last_staged_write_to_a_key_wins() {
        let store = FileStore::open(MemoryFile::default()).unwrap();
        let mut backend = FileBackend::new(&store);
        backend.put_record("t", b"a", b"1").unwrap();
        backend.delete_record("t", b"a").unwrap();
        backend.put_record("t", b"b", b"1").unwrap();
        backend.put_record("t", b"b", b"2").unwrap();
        backend.put_record("t", b"c", b"1").unwrap();
        backend.commit().unwrap();
        assert_eq!(store.get_record("t", b"a").unwrap(), None);
        assert_eq!(
            store.get_record("t", b"b").unwrap().as_deref(),
            Some(&b"2"[..])
        );

        let mut backend = FileBackend::new(&store);
        backend.put_record("t", b"d", b"1").unwrap();
        backend.clear_records("t").unwrap();
        backend.put_record("t", b"e", b"1").unwrap();
        backend.remove("absent").unwrap();
        backend.commit().unwrap();
        assert_eq!(scan(&store, "t"), vec![b"1".to_vec()], "only e survives");
    }

    #[test]
    fn an_uncommitted_backend_leaves_the_store_untouched() {
        let store = FileStore::open(MemoryFile::default()).unwrap();
        let mut backend = FileBackend::new(&store);
        backend.put_record("t", b"k", b"v").unwrap();
        backend.put("blob", b"x").unwrap();
        drop(backend);
        assert_eq!(store.get_record("t", b"k").unwrap(), None);
        assert_eq!(FileBackend::new(&store).get("blob").unwrap(), None);
    }

    #[test]
    fn a_short_blob_writer_is_rejected() {
        let store = FileStore::open(MemoryFile::default()).unwrap();
        let mut backend = FileBackend::new(&store);
        backend
            .put_with("k", 5, &mut |sink| sink.write_all(b"abc"))
            .expect_err("short write");
    }

    #[test]
    fn a_stale_format_stamp_empties_the_store() {
        let file = MemoryFile::default();
        {
            let store = FileStore::open(file.clone()).unwrap();
            let mut backend = FileBackend::new(&store);
            backend.put_record("t", b"k", b"v").unwrap();
            backend.put("blob", b"x").unwrap();
            backend.commit().unwrap();
            let txn = store.db.begin_write().unwrap();
            txn.open_table(META)
                .unwrap()
                .insert(META_KEY_FORMAT, FORMAT_VERSION - 1)
                .unwrap();
            txn.commit().unwrap();
        }
        let store = FileStore::open(file).unwrap();
        assert_eq!(store.get_record("t", b"k").unwrap(), None);
        assert_eq!(FileBackend::new(&store).get("blob").unwrap(), None);
    }

    #[test]
    fn a_file_that_is_not_a_store_is_an_error() {
        let file = MemoryFile::default();
        file.write(0, &[7u8; 8192]).unwrap();
        assert!(FileStore::open(file).is_err());
    }
}

// crates/core/src/persist/backend.rs
//
// Persistence backends + the engine that selects among them.
//
//   - `PersistenceBackend` — the common string-keyed blob-store API every
//     backend implements (`put`/`get`/`remove`/`commit`).
//   - `MemoryBackend`      — in-memory KV (tests / ephemeral).
//   - `LmdbBackend`        — heed/LMDB on disk (`cfg(feature = "persist")`).
//                            Writes go straight into one open write
//                            transaction; `commit` commits it.
//   - `PersistenceEngine`  — the closed enum of the above, chosen at the call
//                            site.
//   - `RecordSource`       -- shared read access to a backend's per-table
//                            records, for caches that fetch entries on demand.
//
// The trait, the engine, and the in-memory / no-op backends are always
// compiled so the snapshot API exists without the `persist` feature; only the
// heed-touching `LmdbBackend` is feature-gated.

use std::collections::{BTreeMap, HashMap};
use std::io::Write;
use std::sync::{Arc, RwLock};

use crate::{DiagResult, Diagnostic};

/// A value writer for [`PersistenceBackend::put_with`]: emits exactly the
/// declared number of bytes into the sink it is handed.
pub(crate) type ValueWriter<'w> = &'w mut dyn FnMut(&mut dyn Write) -> std::io::Result<()>;

fn write_error(key: &str, e: impl std::fmt::Display) -> Box<Diagnostic> {
    Box::new(Diagnostic::new_error(
        "persist",
        "write",
        format!("{key}: {e}"),
    ))
}

/// A string-keyed blob store.  Cache freeze/thaw is written against this trait,
/// never against a concrete backend.
pub(crate) trait PersistenceBackend {
    /// Stage a write of exactly `len` bytes under `key`, produced by `write`
    /// directly into the backend's own storage (no intermediate buffer).
    /// Fails if `write` emits a different number of bytes.  Not durable until
    /// `commit`.
    // Only called from `cache/persistence.rs` code that is `cfg(feature =
    // "snapshot")`, but the impls exist unconditionally -- don't cfg out.
    #[cfg_attr(not(feature = "snapshot"), allow(dead_code))]
    fn put_with(&mut self, key: &str, len: usize, write: ValueWriter<'_>) -> DiagResult<()>;
    /// Stage a write of `bytes` under `key`.  Not durable until `commit`.
    #[allow(dead_code)]
    fn put(&mut self, key: &str, bytes: &[u8]) -> DiagResult<()> {
        self.put_with(key, bytes.len(), &mut |sink| sink.write_all(bytes))
    }
    /// Read the bytes under `key`, or `None` if absent.  A backend may expose
    /// its own uncommitted writes here.
    #[cfg_attr(not(feature = "persist"), allow(dead_code))]
    fn get(&self, key: &str) -> DiagResult<Option<Vec<u8>>>;
    // TODO: implement incremental rewrites, right now, persistence is ALL OR NOTHING
    /// Stage a removal of `key`.  May be buffered until `commit`.
    #[allow(dead_code)]
    fn remove(&mut self, key: &str) -> DiagResult<()>;
    /// Stage a write of one record under `key` in `table`.
    #[cfg_attr(not(feature = "snapshot"), allow(dead_code))]
    fn put_record(&mut self, table: &str, key: &[u8], value: &[u8]) -> DiagResult<()>;
    /// Stage the removal of one record (absent keys are ignored).
    #[cfg_attr(not(feature = "snapshot"), allow(dead_code))]
    fn delete_record(&mut self, table: &str, key: &[u8]) -> DiagResult<()>;
    /// Stage the removal of every record in `table`.
    #[cfg_attr(not(feature = "snapshot"), allow(dead_code))]
    fn clear_records(&mut self, table: &str) -> DiagResult<()>;
    /// Make all staged writes durable atomically.  No-op for backends that
    /// write eagerly (e.g. the in-memory one).
    fn commit(&mut self) -> DiagResult<()>;
    /// After a write or commit failed: drop what is staged and ready the
    /// store to take it again, returning whether to repeat the whole write.
    /// By default every failure is final.
    #[cfg_attr(not(any(feature = "persist", feature = "lsm-store")), allow(dead_code))]
    fn recover(&mut self) -> DiagResult<bool> {
        Ok(false)
    }
}

/// Shared, read-only access to the committed records of a keyed store.  A
/// cache attached to one fetches single entries from it on demand instead of
/// holding them all in memory.
pub(crate) trait RecordSource: Send + Sync {
    /// The record under `key` in `table`, or `None` if absent.
    fn get_record(&self, table: &str, key: &[u8]) -> DiagResult<Option<Vec<u8>>>;
    /// Visit every record value in `table` until `visit` returns `false`.
    fn scan_records(&self, table: &str, visit: &mut dyn FnMut(&[u8]) -> bool) -> DiagResult<()>;
}

/// Record tables by name, each ordered by record key.
type RecordTables = HashMap<String, BTreeMap<Vec<u8>, Vec<u8>>>;

/// The record tables of a [`MemoryBackend`], shareable as a [`RecordSource`].
#[derive(Debug, Default)]
pub(crate) struct MemoryRecords {
    tables: RwLock<RecordTables>,
}

impl MemoryRecords {
    fn write(&self) -> std::sync::RwLockWriteGuard<'_, RecordTables> {
        self.tables.write().unwrap_or_else(|e| e.into_inner())
    }
}

impl RecordSource for MemoryRecords {
    fn get_record(&self, table: &str, key: &[u8]) -> DiagResult<Option<Vec<u8>>> {
        let tables = self.tables.read().unwrap_or_else(|e| e.into_inner());
        Ok(tables.get(table).and_then(|t| t.get(key)).cloned())
    }
    fn scan_records(&self, table: &str, visit: &mut dyn FnMut(&[u8]) -> bool) -> DiagResult<()> {
        // Copy the values out so `visit` runs without the lock held.
        let values: Vec<Vec<u8>> = {
            let tables = self.tables.read().unwrap_or_else(|e| e.into_inner());
            tables
                .get(table)
                .map(|t| t.values().cloned().collect())
                .unwrap_or_default()
        };
        for value in &values {
            if !visit(value) {
                break;
            }
        }
        Ok(())
    }
}

/// In-memory blob store — tests and ephemeral use.  Writes are eager; `commit`
/// is a no-op.
#[derive(Debug, Default)]
pub(crate) struct MemoryBackend {
    map: HashMap<String, Vec<u8>>,
    records: Arc<MemoryRecords>,
}

impl MemoryBackend {
    /// Build a backend pre-seeded with a blob map (thaw a byte snapshot).
    #[cfg(feature = "snapshot")]
    pub(crate) fn from_map(map: HashMap<String, Vec<u8>>) -> Self {
        Self {
            map,
            records: Arc::default(),
        }
    }
    /// Consume the backend, yielding its blob map (freeze to a byte snapshot).
    #[cfg(feature = "snapshot")]
    pub(crate) fn into_map(self) -> HashMap<String, Vec<u8>> {
        self.map
    }
    /// This backend's record tables, for attaching caches to it.
    #[allow(dead_code)]
    pub(crate) fn records(&self) -> Arc<MemoryRecords> {
        Arc::clone(&self.records)
    }
}

impl PersistenceBackend for MemoryBackend {
    fn put_with(&mut self, key: &str, len: usize, write: ValueWriter<'_>) -> DiagResult<()> {
        let mut bytes = Vec::with_capacity(len);
        write(&mut bytes).map_err(|e| write_error(key, e))?;
        if bytes.len() != len {
            return Err(write_error(
                key,
                format!("declared {len} bytes, wrote {}", bytes.len()),
            ));
        }
        self.map.insert(key.to_owned(), bytes);
        Ok(())
    }
    fn get(&self, key: &str) -> DiagResult<Option<Vec<u8>>> {
        Ok(self.map.get(key).cloned())
    }
    fn remove(&mut self, key: &str) -> DiagResult<()> {
        self.map.remove(key);
        Ok(())
    }
    fn put_record(&mut self, table: &str, key: &[u8], value: &[u8]) -> DiagResult<()> {
        self.records
            .write()
            .entry(table.to_owned())
            .or_default()
            .insert(key.to_vec(), value.to_vec());
        Ok(())
    }
    fn delete_record(&mut self, table: &str, key: &[u8]) -> DiagResult<()> {
        if let Some(t) = self.records.write().get_mut(table) {
            t.remove(key);
        }
        Ok(())
    }
    fn clear_records(&mut self, table: &str) -> DiagResult<()> {
        self.records.write().remove(table);
        Ok(())
    }
    fn commit(&mut self) -> DiagResult<()> {
        Ok(())
    }
}

/// LMDB-backed blob store over an existing [`LmdbEnv`]'s keyed-cache table.
/// Writes go straight into a single write transaction, opened on the first
/// write and committed by `commit`; dropping the backend uncommitted aborts
/// it, leaving the store as it was.
///
/// [`LmdbEnv`]: super::LmdbEnv
#[cfg(feature = "persist")]
pub(crate) struct LmdbBackend<'a> {
    env: &'a super::LmdbEnv,
    wtxn: Option<super::env::Txn<'a, heed::RwTxn<'a>>>,
    /// Record tables this backend's transaction created; shared with the
    /// environment once it commits.
    created: HashMap<String, heed::Database<heed::types::Bytes, heed::types::Bytes>>,
    /// The environment's writer lock, from the first write until the commit
    /// or the drop.  Declared after `wtxn`, so the transaction ends first.
    writing: Option<std::sync::MutexGuard<'a, ()>>,
    /// A write or commit failed for want of room in the map.
    map_full: bool,
    /// Times [`PersistenceBackend::recover`] has grown the map.
    grows: u32,
}

#[cfg(feature = "persist")]
impl<'a> LmdbBackend<'a> {
    /// Creates a backend that writes against `env`.
    pub(crate) fn new(env: &'a super::LmdbEnv) -> Self {
        Self {
            env,
            wtxn: None,
            created: HashMap::new(),
            writing: None,
            map_full: false,
            grows: 0,
        }
    }

    /// `result` as a diagnostic, noting a failure for want of map.
    fn check<T>(&mut self, result: heed::Result<T>) -> DiagResult<T> {
        if matches!(result, Err(heed::Error::Mdb(heed::MdbError::MapFull))) {
            self.map_full = true;
        }
        Ok(result.map_err(Diagnostic::from)?)
    }

    /// The record table `name`, created if it does not exist yet -- inside
    /// this backend's own transaction once one is open, since a second write
    /// transaction would wait on the first forever.
    fn table(
        &mut self,
        name: &str,
    ) -> DiagResult<heed::Database<heed::types::Bytes, heed::types::Bytes>> {
        if let Some(db) = self.env.existing_table(name) {
            return Ok(db);
        }
        if let Some(db) = self.created.get(name) {
            return Ok(*db);
        }
        if self.wtxn.is_none() {
            return self.env.table(name);
        }
        let env = self.env;
        let created = env.create_table_in(self.wtxn()?, name);
        let db = self.check(created)?;
        self.created.insert(name.to_owned(), db);
        Ok(db)
    }

    fn wtxn(&mut self) -> DiagResult<&mut heed::RwTxn<'a>> {
        if self.wtxn.is_none() {
            if self.writing.is_none() {
                self.writing = Some(self.env.lock_writer());
            }
            self.env.make_room()?;
            self.wtxn = Some(self.env.write_txn()?);
        }
        Ok(&mut **self.wtxn.as_mut().expect("opened above"))
    }
}

#[cfg(feature = "persist")]
impl PersistenceBackend for LmdbBackend<'_> {
    fn put_with(&mut self, key: &str, len: usize, write: ValueWriter<'_>) -> DiagResult<()> {
        let caches = self.env.caches;
        let written = caches.put_reserved(self.wtxn()?, key, len, |reserved| {
            write(reserved)?;
            if reserved.remaining() != 0 {
                return Err(std::io::Error::other(format!(
                    "{key}: declared {len} bytes, left {} unwritten",
                    reserved.remaining()
                )));
            }
            Ok(())
        });
        self.check(written)
    }
    fn get(&self, key: &str) -> DiagResult<Option<Vec<u8>>> {
        let caches = self.env.caches;
        let read = |txn: &heed::RoTxn<'_>| -> DiagResult<Option<Vec<u8>>> {
            Ok(caches
                .get(txn, key)
                .map_err(Diagnostic::from)?
                .map(|b| b.to_vec()))
        };
        match &self.wtxn {
            Some(wtxn) => read(wtxn),
            None => read(&*self.env.read_txn()?),
        }
    }
    fn remove(&mut self, key: &str) -> DiagResult<()> {
        let caches = self.env.caches;
        let removed = caches.delete(self.wtxn()?, key);
        self.check(removed).map(drop)
    }
    fn put_record(&mut self, table: &str, key: &[u8], value: &[u8]) -> DiagResult<()> {
        let db = self.table(table)?;
        let written = db.put(self.wtxn()?, key, value);
        self.check(written)
    }
    fn delete_record(&mut self, table: &str, key: &[u8]) -> DiagResult<()> {
        let db = self.table(table)?;
        let removed = db.delete(self.wtxn()?, key);
        self.check(removed).map(drop)
    }
    fn clear_records(&mut self, table: &str) -> DiagResult<()> {
        let db = self.table(table)?;
        let cleared = db.clear(self.wtxn()?);
        self.check(cleared)
    }
    fn commit(&mut self) -> DiagResult<()> {
        if let Some(wtxn) = self.wtxn.take() {
            let committed = wtxn.commit();
            self.check(committed)?;
            for (name, db) in self.created.drain() {
                self.env.adopt_table(name, db);
            }
        }
        self.writing = None;
        Ok(())
    }
    /// A write that ran out of map is dropped, the map doubled, and the
    /// write repeated, up to [`MAX_GROWS`](super::env::MAX_GROWS) times.
    fn recover(&mut self) -> DiagResult<bool> {
        if !std::mem::take(&mut self.map_full) || self.grows >= super::env::MAX_GROWS {
            return Ok(false);
        }
        self.wtxn = None;
        self.created.clear();
        self.grows += 1;
        self.env.grow()?;
        Ok(true)
    }
}

/// The closed set of persistence backends.  `Noop` carries the lifetime so the
/// enum is valid whether or not the `persist`-only `Lmdb` variant is compiled.
pub(crate) enum PersistenceEngine<'a> {
    /// Does nothing — the default when persistence is disabled or unwanted.
    Noop(std::marker::PhantomData<&'a ()>),
    /// In-memory KV.
    Memory(MemoryBackend),
    /// LMDB on disk.
    #[cfg(feature = "persist")]
    Lmdb(LmdbBackend<'a>),
    #[cfg(feature = "lsm-store")]
    Lsm(Box<super::LsmBackend<'a>>),
}

#[allow(dead_code)]
impl<'a> PersistenceEngine<'a> {
    /// A no-op engine that stores nothing.
    pub(crate) fn noop() -> Self {
        Self::Noop(std::marker::PhantomData)
    }
    /// An in-memory engine.
    pub(crate) fn memory() -> Self {
        Self::Memory(MemoryBackend::default())
    }
    /// An LMDB-on-disk engine backed by `env`.
    #[cfg(feature = "persist")]
    pub(crate) fn lmdb(env: &'a super::LmdbEnv) -> Self {
        Self::Lmdb(LmdbBackend::new(env))
    }
}

impl PersistenceBackend for PersistenceEngine<'_> {
    fn put_with(&mut self, key: &str, len: usize, write: ValueWriter<'_>) -> DiagResult<()> {
        match self {
            Self::Noop(_) => Ok(()),
            Self::Memory(m) => m.put_with(key, len, write),
            #[cfg(feature = "persist")]
            Self::Lmdb(l) => l.put_with(key, len, write),
            #[cfg(feature = "lsm-store")]
            Self::Lsm(l) => l.put_with(key, len, write),
        }
    }
    fn get(&self, key: &str) -> DiagResult<Option<Vec<u8>>> {
        match self {
            Self::Noop(_) => Ok(None),
            Self::Memory(m) => m.get(key),
            #[cfg(feature = "persist")]
            Self::Lmdb(l) => l.get(key),
            #[cfg(feature = "lsm-store")]
            Self::Lsm(l) => l.get(key),
        }
    }
    fn remove(&mut self, key: &str) -> DiagResult<()> {
        match self {
            Self::Noop(_) => Ok(()),
            Self::Memory(m) => m.remove(key),
            #[cfg(feature = "persist")]
            Self::Lmdb(l) => l.remove(key),
            #[cfg(feature = "lsm-store")]
            Self::Lsm(l) => l.remove(key),
        }
    }
    fn put_record(&mut self, table: &str, key: &[u8], value: &[u8]) -> DiagResult<()> {
        match self {
            Self::Noop(_) => Ok(()),
            Self::Memory(m) => m.put_record(table, key, value),
            #[cfg(feature = "persist")]
            Self::Lmdb(l) => l.put_record(table, key, value),
            #[cfg(feature = "lsm-store")]
            Self::Lsm(l) => l.put_record(table, key, value),
        }
    }
    fn delete_record(&mut self, table: &str, key: &[u8]) -> DiagResult<()> {
        match self {
            Self::Noop(_) => Ok(()),
            Self::Memory(m) => m.delete_record(table, key),
            #[cfg(feature = "persist")]
            Self::Lmdb(l) => l.delete_record(table, key),
            #[cfg(feature = "lsm-store")]
            Self::Lsm(l) => l.delete_record(table, key),
        }
    }
    fn clear_records(&mut self, table: &str) -> DiagResult<()> {
        match self {
            Self::Noop(_) => Ok(()),
            Self::Memory(m) => m.clear_records(table),
            #[cfg(feature = "persist")]
            Self::Lmdb(l) => l.clear_records(table),
            #[cfg(feature = "lsm-store")]
            Self::Lsm(l) => l.clear_records(table),
        }
    }
    fn commit(&mut self) -> DiagResult<()> {
        match self {
            Self::Noop(_) => Ok(()),
            Self::Memory(m) => m.commit(),
            #[cfg(feature = "persist")]
            Self::Lmdb(l) => l.commit(),
            #[cfg(feature = "lsm-store")]
            Self::Lsm(l) => l.commit(),
        }
    }
    fn recover(&mut self) -> DiagResult<bool> {
        match self {
            Self::Noop(_) => Ok(false),
            Self::Memory(m) => m.recover(),
            #[cfg(feature = "persist")]
            Self::Lmdb(l) => l.recover(),
            #[cfg(feature = "lsm-store")]
            Self::Lsm(l) => l.recover(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_backend_roundtrips() {
        let mut b = MemoryBackend::default();
        assert_eq!(b.get("k").unwrap(), None);
        b.put("k", b"hello").unwrap();
        assert_eq!(b.get("k").unwrap().as_deref(), Some(&b"hello"[..]));
        b.remove("k").unwrap();
        assert_eq!(b.get("k").unwrap(), None);
        b.commit().unwrap();
    }

    #[test]
    fn put_with_rejects_a_writer_that_misses_its_declared_length() {
        let mut b = MemoryBackend::default();
        let err = b
            .put_with("k", 5, &mut |sink| sink.write_all(b"abc"))
            .expect_err("short write");
        assert_eq!(err.code, "write");
        assert_eq!(b.get("k").unwrap(), None, "nothing stored on failure");

        b.put_with("k", 0, &mut |_| Ok(())).unwrap();
        assert_eq!(b.get("k").unwrap().as_deref(), Some(&b""[..]));
    }

    #[cfg(feature = "persist")]
    mod lmdb {
        use super::*;
        use crate::persist::LmdbEnv;

        fn tmp_env(name: &str) -> (std::path::PathBuf, LmdbEnv) {
            let dir =
                std::env::temp_dir().join(format!("sigma_backend_{}_{}", name, std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            let env = LmdbEnv::open(&dir).expect("open");
            (dir, env)
        }

        #[test]
        fn writes_are_durable_only_after_commit() {
            let (dir, env) = tmp_env("commit");
            {
                let mut b = LmdbBackend::new(&env);
                b.put("k", b"hello").unwrap();
                assert_eq!(
                    b.get("k").unwrap().as_deref(),
                    Some(&b"hello"[..]),
                    "a backend reads its own staged write"
                );
            }
            assert_eq!(
                LmdbBackend::new(&env).get("k").unwrap(),
                None,
                "dropping uncommitted aborts"
            );

            let mut b = LmdbBackend::new(&env);
            b.put("k", b"hello").unwrap();
            b.put("empty", b"").unwrap();
            b.commit().unwrap();
            let fresh = LmdbBackend::new(&env);
            assert_eq!(fresh.get("k").unwrap().as_deref(), Some(&b"hello"[..]));
            assert_eq!(fresh.get("empty").unwrap().as_deref(), Some(&b""[..]));

            let mut b = LmdbBackend::new(&env);
            b.remove("k").unwrap();
            b.commit().unwrap();
            assert_eq!(LmdbBackend::new(&env).get("k").unwrap(), None);
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn a_table_first_written_mid_transaction_is_created_within_it() {
            use crate::persist::RecordSource;

            let (dir, env) = tmp_env("midtxn");
            let mut b = LmdbBackend::new(&env);
            b.put("blob", b"x").unwrap();
            b.put_record("never_read", b"k", b"v").unwrap();
            drop(b);
            assert_eq!(
                env.get_record("never_read", b"k").unwrap(),
                None,
                "the aborted transaction's record is gone"
            );

            let mut b = LmdbBackend::new(&env);
            b.put("blob", b"x").unwrap();
            b.put_record("fresh", b"k", b"v").unwrap();
            b.put_record("fresh", b"k2", b"v2").unwrap();
            b.commit().unwrap();
            assert_eq!(
                env.get_record("fresh", b"k2").unwrap().as_deref(),
                Some(&b"v2"[..])
            );
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn a_short_or_long_writer_fails_and_leaves_the_store_unchanged() {
            let (dir, env) = tmp_env("len");
            let mut b = LmdbBackend::new(&env);
            b.put("k", b"old").unwrap();
            b.commit().unwrap();

            let mut b = LmdbBackend::new(&env);
            assert!(b
                .put_with("k", 8, &mut |sink| sink.write_all(b"abc"))
                .is_err());
            assert!(b
                .put_with("k", 2, &mut |sink| sink.write_all(b"abc"))
                .is_err());
            drop(b);
            assert_eq!(
                LmdbBackend::new(&env).get("k").unwrap().as_deref(),
                Some(&b"old"[..])
            );
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    #[test]
    fn noop_engine_is_inert() {
        let mut e = PersistenceEngine::noop();
        e.put("k", b"v").unwrap();
        assert_eq!(e.get("k").unwrap(), None, "Noop stores nothing");
        e.commit().unwrap();
    }
}

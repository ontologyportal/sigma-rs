// crates/core/src/persist/env.rs
//
// LMDB environment for the unified cache-snapshot persistence.
//
// Persistence is a single backend-agnostic blob store: every cache freezes its
// value under its `NAME` key and thaws it back (see `cache::persistence` and
// `persist::backend`).  LMDB backs that with ONE keyed table (`caches`); a tiny
// `meta` table holds a format-version stamp.
//
// Caches that page their entries (`EagerMapBehavior::PAGED`) additionally get
// one record table each, named after the cache and created on first use: one
// row per entry, read on demand through `RecordSource`.
//
// The legacy per-sentence `Stored*` tables + `write_axioms`/`load_from_db` are
// gone — the wholesale cache snapshot IS the on-disk format.  Because every
// cache is snapshotted together, the blobs are mutually consistent by
// construction, so there is no per-blob `kb_version` gating: a single
// `FORMAT_VERSION` guards the serialized shape, and a mismatch just clears the
// table for a cold rebuild.

use std::collections::HashMap;
use std::path::Path;
use std::sync::RwLock;

use heed::types::{Bytes, DecodeIgnore, Str};
use heed::{Database, Env, EnvOpenOptions, RoTxn, RwTxn};

use super::FORMAT_VERSION;
use crate::{DiagResult, Diagnostic};

/// LMDB/heed errors surface as `db`-kind diagnostics so `?` works throughout
/// the persistence path.
impl From<heed::Error> for Diagnostic {
    fn from(e: heed::Error) -> Self {
        Diagnostic::new_error("db", "error", format!("LMDB error: {e}"))
    }
}

const MAX_DBS: u32 = 64;
const MAP_SIZE: usize = 10 * 1024 * 1024 * 1024; // 10 GiB virtual

const DB_CACHES: &str = "caches"; // cache NAME -> bincode blob
const DB_META: &str = "meta"; // "format_version" -> 8-byte LE u64

const META_KEY_FORMAT: &str = "format_version";

pub(crate) struct LmdbEnv {
    pub env: Env,
    /// The single keyed cache table.  Every persistable cache freezes/thaws its
    /// blob here under its `NAME` (see [`crate::persist::backend::LmdbBackend`]).
    pub caches: Database<Str, Bytes>,
    #[allow(dead_code)]
    /// Tiny side table for the format-version stamp.
    pub meta: Database<Str, Bytes>,
    /// Record tables opened so far, by name (see [`Self::table`]).
    tables: RwLock<HashMap<String, Database<Bytes, Bytes>>>,
    /// Declared last, so the environment is closed before its slot frees.
    #[cfg(test)]
    _slot: open_limit::Slot,
}

/// A cap on the environments the test process holds open at once.  macOS
/// gives a process ten semaphore-undo entries and LMDB takes two per open
/// environment; past that every LMDB call fails with `EINVAL`, which tests
/// running in parallel would otherwise hit at random.
#[cfg(test)]
mod open_limit {
    use std::sync::{Condvar, Mutex};

    const MAX_OPEN: usize = 4;
    static OPEN: Mutex<usize> = Mutex::new(0);
    static FREED: Condvar = Condvar::new();

    /// One open environment's share of the cap, returned on drop.
    pub(super) struct Slot;

    impl Slot {
        /// Wait until fewer than `MAX_OPEN` environments are open.
        pub(super) fn take() -> Self {
            let mut open = OPEN.lock().unwrap_or_else(|e| e.into_inner());
            while *open >= MAX_OPEN {
                open = FREED.wait(open).unwrap_or_else(|e| e.into_inner());
            }
            *open += 1;
            Self
        }
    }

    impl Drop for Slot {
        fn drop(&mut self) {
            *OPEN.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
            FREED.notify_one();
        }
    }
}

impl LmdbEnv {
    /// Open an LMDB environment or create a new one if it does not already
    /// exist
    pub(crate) fn open(path: &Path) -> DiagResult<Self> {
        crate::log!(
            Info,
            "sigmakee_rs_core::persist",
            format!("opening LMDB at {}", path.display())
        );
        std::fs::create_dir_all(path).map_err(|e| {
            Diagnostic::new_error(
                "db",
                "error",
                format!("cannot create DB directory {}: {}", path.display(), e),
            )
        })?;

        #[cfg(test)]
        let slot = open_limit::Slot::take();
        let mut options = EnvOpenOptions::new();
        options.max_dbs(MAX_DBS).map_size(MAP_SIZE);
        // Without `WRITE_MAP` LMDB copies every page a transaction dirties
        // onto the heap and keeps that pool after the commit; content-hash
        // keys dirty pages across the whole store, so the pool grows with the
        // store.  Not on Windows, where it allocates the full map size on disk.
        // SAFETY: the store is only written through heed, never through raw
        // pointers into the map, and no nested write transactions are opened.
        #[cfg(not(windows))]
        unsafe {
            options.flags(heed::EnvFlags::WRITE_MAP);
        }
        // SAFETY: callers open at most one Env per path per process.
        let env = unsafe { options.open(path) }.map_err(|e| {
            Diagnostic::new_error(
                "db",
                "error",
                format!("cannot open LMDB at {}: {}", path.display(), e),
            )
        })?;

        let mut wtxn = env.write_txn().map_err(Diagnostic::from)?;
        let caches: Database<Str, Bytes> = env
            .create_database(&mut wtxn, Some(DB_CACHES))
            .map_err(Diagnostic::from)?;
        let meta: Database<Str, Bytes> = env
            .create_database(&mut wtxn, Some(DB_META))
            .map_err(Diagnostic::from)?;

        // Format-version gate.  Fresh DB → stamp it.  Stale stamp → wipe the
        // cache table so the caller cold-loads (the blobs are an incompatible
        // shape).  Matching stamp → fast path.
        match meta
            .get(&wtxn, META_KEY_FORMAT)
            .map_err(Diagnostic::from)?
            .and_then(read_u64)
        {
            Some(v) if v == FORMAT_VERSION => {}
            Some(_) => {
                crate::log!(
                    Warn,
                    "sigmakee_rs_core::persist",
                    "persisted cache format is stale; clearing for a cold rebuild".to_string()
                );
                caches.clear(&mut wtxn).map_err(Diagnostic::from)?;
                let names: Database<Str, DecodeIgnore> = env
                    .open_database(&wtxn, None)
                    .map_err(Diagnostic::from)?
                    .ok_or_else(|| {
                        Diagnostic::new_error("db", "error", "LMDB has no main database")
                    })?;
                let record_tables: Vec<String> = names
                    .iter(&wtxn)
                    .map_err(Diagnostic::from)?
                    .filter_map(|row| row.ok().map(|(name, ())| name.to_owned()))
                    .filter(|name| name != DB_CACHES && name != DB_META)
                    .collect();
                for name in record_tables {
                    let table: Option<Database<Bytes, Bytes>> = env
                        .open_database(&wtxn, Some(&name))
                        .map_err(Diagnostic::from)?;
                    if let Some(table) = table {
                        table.clear(&mut wtxn).map_err(Diagnostic::from)?;
                    }
                }
                meta.put(&mut wtxn, META_KEY_FORMAT, &FORMAT_VERSION.to_le_bytes())
                    .map_err(Diagnostic::from)?;
            }
            None => {
                meta.put(&mut wtxn, META_KEY_FORMAT, &FORMAT_VERSION.to_le_bytes())
                    .map_err(Diagnostic::from)?;
            }
        }
        wtxn.commit().map_err(Diagnostic::from)?;

        Ok(Self {
            env,
            caches,
            meta,
            tables: RwLock::new(HashMap::new()),
            #[cfg(test)]
            _slot: slot,
        })
    }

    /// The record table `name`, created on first use.  Creation commits its
    /// own short write transaction, so a table must first be requested while
    /// no other write transaction is open (caches do so when they attach).
    pub(crate) fn table(&self, name: &str) -> DiagResult<Database<Bytes, Bytes>> {
        if let Some(db) = self
            .tables
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(name)
        {
            return Ok(*db);
        }
        let mut tables = self.tables.write().unwrap_or_else(|e| e.into_inner());
        if let Some(db) = tables.get(name) {
            return Ok(*db);
        }
        let mut wtxn = self.env.write_txn().map_err(Diagnostic::from)?;
        let db: Database<Bytes, Bytes> = self
            .env
            .create_database(&mut wtxn, Some(name))
            .map_err(Diagnostic::from)?;
        wtxn.commit().map_err(Diagnostic::from)?;
        tables.insert(name.to_owned(), db);
        Ok(db)
    }

    /// The record table `name` if it has already been opened or created.
    pub(crate) fn existing_table(&self, name: &str) -> Option<Database<Bytes, Bytes>> {
        self.tables
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .get(name)
            .copied()
    }

    /// Create the record table `name` inside the caller's write transaction.
    /// The handle is usable by that transaction at once; pass it to
    /// [`Self::adopt_table`] after the transaction commits to share it.
    pub(crate) fn create_table_in(
        &self,
        wtxn: &mut RwTxn<'_>,
        name: &str,
    ) -> DiagResult<Database<Bytes, Bytes>> {
        Ok(self
            .env
            .create_database(wtxn, Some(name))
            .map_err(Diagnostic::from)?)
    }

    /// Share a table handle created by a transaction that has committed.
    pub(crate) fn adopt_table(&self, name: String, db: Database<Bytes, Bytes>) {
        self.tables
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(name, db);
    }

    pub(crate) fn read_txn(&self) -> DiagResult<RoTxn<'_>> {
        Ok(self.env.read_txn().map_err(Diagnostic::from)?)
    }

    pub(crate) fn write_txn(&self) -> DiagResult<RwTxn<'_>> {
        Ok(self.env.write_txn().map_err(Diagnostic::from)?)
    }
}

impl super::backend::RecordSource for LmdbEnv {
    fn get_record(&self, table: &str, key: &[u8]) -> DiagResult<Option<Vec<u8>>> {
        let db = self.table(table)?;
        let rtxn = self.read_txn()?;
        Ok(db
            .get(&rtxn, key)
            .map_err(Diagnostic::from)?
            .map(|b| b.to_vec()))
    }

    fn scan_records(&self, table: &str, visit: &mut dyn FnMut(&[u8]) -> bool) -> DiagResult<()> {
        let db = self.table(table)?;
        let rtxn = self.read_txn()?;
        for row in db.iter(&rtxn).map_err(Diagnostic::from)? {
            let (_, value) = row.map_err(Diagnostic::from)?;
            if !visit(value) {
                break;
            }
        }
        Ok(())
    }
}

fn read_u64(bytes: &[u8]) -> Option<u64> {
    bytes.try_into().ok().map(u64::from_le_bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_creates_and_stamps_format_version() {
        let dir = std::env::temp_dir().join(format!("sigma_env_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let env = LmdbEnv::open(&dir).expect("open");
        let rtxn = env.read_txn().expect("rtxn");
        let stamp = env
            .meta
            .get(&rtxn, META_KEY_FORMAT)
            .unwrap()
            .and_then(read_u64);
        assert_eq!(stamp, Some(FORMAT_VERSION));
        drop(rtxn);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn record_tables_round_trip_and_a_stale_format_clears_them() {
        use crate::persist::backend::{LmdbBackend, PersistenceBackend, RecordSource};

        let dir = std::env::temp_dir().join(format!("sigma_env_records_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        {
            let env = LmdbEnv::open(&dir).expect("open");
            assert_eq!(env.get_record("t", b"k").unwrap(), None, "empty table");
            let mut backend = LmdbBackend::new(&env);
            backend.put_record("t", b"k", b"v").unwrap();
            backend.put_record("t", b"k2", b"v2").unwrap();
            backend.delete_record("t", b"absent").unwrap();
            backend.commit().unwrap();
            assert_eq!(
                env.get_record("t", b"k").unwrap().as_deref(),
                Some(&b"v"[..])
            );
            let mut seen = Vec::new();
            env.scan_records("t", &mut |value| {
                seen.push(value.to_vec());
                true
            })
            .unwrap();
            assert_eq!(seen, vec![b"v".to_vec(), b"v2".to_vec()]);

            let mut backend = LmdbBackend::new(&env);
            backend.put_record("t", b"k3", b"v3").unwrap();
            drop(backend);
            assert_eq!(env.get_record("t", b"k3").unwrap(), None, "uncommitted");

            let mut wtxn = env.write_txn().unwrap();
            env.meta
                .put(
                    &mut wtxn,
                    META_KEY_FORMAT,
                    &(FORMAT_VERSION - 1).to_le_bytes(),
                )
                .unwrap();
            wtxn.commit().unwrap();
        }
        let env = LmdbEnv::open(&dir).expect("reopen stale");
        assert_eq!(
            env.get_record("t", b"k").unwrap(),
            None,
            "stale records cleared"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

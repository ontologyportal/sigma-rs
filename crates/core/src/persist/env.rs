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
use std::ops::{Deref, DerefMut};
use std::path::Path;
use std::sync::{Condvar, Mutex, MutexGuard, RwLock};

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
/// The smallest memory map, and the step map sizes are rounded up to: a
/// multiple of every page size LMDB runs with.
const MAP_STEP: usize = 64 * 1024 * 1024;
/// How many times one write-back may grow the map and start over.
pub(crate) const MAX_GROWS: u32 = 12;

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
    /// Bytes per page of the store.
    page: usize,
    /// The smallest map, which map sizes are a multiple of.
    floor: usize,
    /// Keeps the map from being resized under an open transaction.
    gate: MapGate,
    /// Held by a backend from its first write until it commits or drops, so
    /// one backend writes at a time and only it resizes the map.
    writer: Mutex<()>,
    /// Declared last, so the environment is closed before its slot frees.
    #[cfg(test)]
    _slot: open_limit::Slot,
}

/// Counts this process's open transactions so the map is resized only
/// between them.  A pending resize never holds back a new transaction, as an
/// `RwLock` writer would, so a thread may open one transaction inside another
/// (a read inside the write-back's write) without deadlocking against it.
#[derive(Default)]
struct MapGate {
    open: Mutex<usize>,
    closed: Condvar,
}

impl MapGate {
    fn open(&self) -> MutexGuard<'_, usize> {
        self.open.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn enter(&self) -> GateHold<'_> {
        *self.open() += 1;
        GateHold(self)
    }

    /// Run `resize` once no transaction is open, keeping new ones out until
    /// it returns.
    fn exclusive<R>(&self, resize: impl FnOnce() -> R) -> R {
        let mut open = self.open();
        while *open > 0 {
            open = self.closed.wait(open).unwrap_or_else(|e| e.into_inner());
        }
        resize()
    }

    /// [`Self::exclusive`], or `None` without waiting if a transaction is open.
    fn try_exclusive<R>(&self, resize: impl FnOnce() -> R) -> Option<R> {
        let open = self.open();
        (*open == 0).then(resize)
    }
}

/// One open transaction's place in a [`MapGate`], given up on drop.
struct GateHold<'g>(&'g MapGate);

impl Drop for GateHold<'_> {
    fn drop(&mut self) {
        let mut open = self.0.open();
        *open -= 1;
        if *open == 0 {
            self.0.closed.notify_all();
        }
    }
}

/// A transaction of an [`LmdbEnv`]; the map is not resized until it ends.
pub(crate) struct Txn<'e, T> {
    txn: T,
    /// Declared after `txn`, so the transaction ends before the hold does.
    _hold: GateHold<'e>,
}

impl<T> Deref for Txn<'_, T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.txn
    }
}

impl<T> DerefMut for Txn<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        &mut self.txn
    }
}

impl<'e> Txn<'e, RwTxn<'e>> {
    pub(crate) fn commit(self) -> heed::Result<()> {
        let Txn { txn, _hold } = self;
        txn.commit()
    }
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
        Self::open_sized(path, MAP_STEP)
    }

    /// [`Self::open`] with a 1 MiB map floor, so small stores outgrow it.
    #[cfg(test)]
    pub(crate) fn open_small(path: &Path) -> DiagResult<Self> {
        Self::open_sized(path, 1024 * 1024)
    }

    fn open_sized(path: &Path, floor: usize) -> DiagResult<Self> {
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
        // LMDB raises a map smaller than the data already stored to fit it.
        options.max_dbs(MAX_DBS).map_size(floor);
        // Without `WRITE_MAP` LMDB copies every page a transaction dirties
        // onto the heap and keeps that pool after the commit; content-hash
        // keys dirty pages across the whole store, so the pool grows with the
        // store.  With it the data file is as long as the map: sparse on
        // Linux and macOS, allocated in full on Windows, which goes without.
        // So the map starts small and grows with the store (`make_room`).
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
        // Free the reader slots of processes that died with the store open;
        // LMDB keeps them otherwise, and they run out (`MDB_READERS_FULL`).
        let stale = env.clear_stale_readers().map_err(Diagnostic::from)?;
        if stale > 0 {
            crate::log!(
                Info,
                "sigmakee_rs_core::persist",
                format!("cleared {stale} stale LMDB reader slot(s)")
            );
        }
        let page = {
            let rtxn = env.read_txn().map_err(Diagnostic::from)?;
            let main: Database<DecodeIgnore, DecodeIgnore> = env
                .open_database(&rtxn, None)
                .map_err(Diagnostic::from)?
                .ok_or_else(|| Diagnostic::new_error("db", "error", "LMDB has no main database"))?;
            main.stat(&rtxn).map_err(Diagnostic::from)?.page_size as usize
        };
        let wanted = room_for(&env.info(), page, floor);
        if wanted > env.info().map_size {
            // SAFETY: no transaction is open; the environment is not shared yet.
            unsafe { env.resize(wanted) }.map_err(Diagnostic::from)?;
        }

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
            page,
            floor,
            gate: MapGate::default(),
            writer: Mutex::new(()),
            #[cfg(test)]
            _slot: slot,
        })
    }

    /// Exclusive right to write, held until the guard drops.
    pub(crate) fn lock_writer(&self) -> MutexGuard<'_, ()> {
        self.writer.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Grow the map ahead of a write if the store has outgrown half of it.
    /// Call holding [`Self::lock_writer`] with no write transaction open.
    /// Best effort: it gives way to open reads, and a write that still runs
    /// out of map grows it and starts over (see [`Self::grow`]).
    pub(crate) fn make_room(&self) -> DiagResult<()> {
        let info = self.env.info();
        let wanted = room_for(&info, self.page, self.floor);
        if wanted <= info.map_size {
            return Ok(());
        }
        // SAFETY: the gate admits the resize only while no transaction of
        // this process is open, and holds new ones off until it is done.
        if let Some(resized) = self
            .gate
            .try_exclusive(|| unsafe { self.env.resize(wanted) })
        {
            resized.map_err(Diagnostic::from)?;
        }
        Ok(())
    }

    /// Double the map after a write ran out of it.  Call holding
    /// [`Self::lock_writer`] with no transaction open on this thread.
    pub(crate) fn grow(&self) -> DiagResult<()> {
        let size = (2 * self.env.info().map_size).next_multiple_of(self.floor);
        crate::log!(
            Info,
            "sigmakee_rs_core::persist",
            format!("LMDB map full; growing it to {} MiB", size >> 20)
        );
        // SAFETY: as in `make_room`.
        self.gate
            .exclusive(|| unsafe { self.env.resize(size) })
            .map_err(Diagnostic::from)?;
        Ok(())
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
        let mut wtxn = self.write_txn()?;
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
    ) -> heed::Result<Database<Bytes, Bytes>> {
        self.env.create_database(wtxn, Some(name))
    }

    /// Share a table handle created by a transaction that has committed.
    pub(crate) fn adopt_table(&self, name: String, db: Database<Bytes, Bytes>) {
        self.tables
            .write()
            .unwrap_or_else(|e| e.into_inner())
            .insert(name, db);
    }

    pub(crate) fn read_txn(&self) -> DiagResult<Txn<'_, RoTxn<'_>>> {
        let hold = self.gate.enter();
        Ok(Txn {
            txn: self.env.read_txn().map_err(Diagnostic::from)?,
            _hold: hold,
        })
    }

    pub(crate) fn write_txn(&self) -> DiagResult<Txn<'_, RwTxn<'_>>> {
        let hold = self.gate.enter();
        Ok(Txn {
            txn: self.env.write_txn().map_err(Diagnostic::from)?,
            _hold: hold,
        })
    }
}

/// The map to give a store described by `info` so it fills at most half of
/// it, rounded up to a multiple of `floor` and leaving room to grow by half
/// before the next resize; the current map when the store already does.
fn room_for(info: &heed::EnvInfo, page: usize, floor: usize) -> usize {
    let used = (info.last_page_number + 1) * page;
    if info.map_size >= 2 * used {
        return info.map_size;
    }
    (3 * used).max(floor).next_multiple_of(floor)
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

    const STALE_READER_DIR: &str = "SIGMA_TEST_STALE_READER_DIR";

    /// Child half of `open_clears_a_killed_process_reader_slot`: holds a read
    /// transaction until it is killed.  A no-op when run on its own.
    #[test]
    fn stale_reader_child() {
        let Some(dir) = std::env::var_os(STALE_READER_DIR) else {
            return;
        };
        let dir = std::path::PathBuf::from(dir);
        let env = LmdbEnv::open(&dir).expect("open");
        let _rtxn = env.read_txn().expect("rtxn");
        std::fs::write(dir.join("ready"), b"").expect("ready");
        std::thread::sleep(std::time::Duration::from_secs(120));
    }

    #[cfg(unix)]
    #[test]
    fn open_clears_a_killed_process_reader_slot() {
        let dir = std::env::temp_dir().join(format!("sigma_env_stale_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        drop(LmdbEnv::open(&dir).expect("create"));
        let mut child = std::process::Command::new(std::env::current_exe().expect("exe"))
            .args(["--exact", "persist::env::tests::stale_reader_child"])
            .env(STALE_READER_DIR, &dir)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .expect("spawn");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !dir.join("ready").exists() {
            assert!(std::time::Instant::now() < deadline, "child never opened");
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        child.kill().expect("kill");
        child.wait().expect("wait");

        let env = LmdbEnv::open(&dir).expect("reopen");
        assert_eq!(env.env.clear_stale_readers().expect("check"), 0);
        drop(env);
        let _ = std::fs::remove_dir_all(&dir);
    }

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

    fn used(env: &LmdbEnv) -> usize {
        (env.env.info().last_page_number + 1) * env.page
    }

    /// Write `rows` records of `len` bytes as one write-back, starting over
    /// as `persist` does, and return how many attempts it took.
    fn write_back(env: &LmdbEnv, rows: u32, len: usize) -> u32 {
        use crate::persist::backend::{LmdbBackend, PersistenceBackend};

        let mut backend = LmdbBackend::new(env);
        let mut attempts = 0;
        loop {
            attempts += 1;
            let written = (0..rows)
                .try_for_each(|i| backend.put_record("t", &i.to_be_bytes(), &vec![i as u8; len]))
                .and_then(|()| backend.commit());
            if written.is_ok() || !backend.recover().expect("recover") {
                written.expect("write-back");
                return attempts;
            }
        }
    }

    #[test]
    fn a_write_back_that_overflows_the_map_grows_it_and_starts_over() {
        use super::super::backend::RecordSource;

        let dir = std::env::temp_dir().join(format!("sigma_env_grow_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let env = LmdbEnv::open_small(&dir).expect("open");
        let before = env.env.info().map_size;
        assert!(before <= 1024 * 1024, "starts small: {before}");

        assert!(
            write_back(&env, 256, 16 * 1024) > 1,
            "overflowed and retried"
        );
        let map = env.env.info().map_size;
        assert!(
            map > before && map >= used(&env),
            "{map} holds {}",
            used(&env)
        );
        assert_eq!(
            env.get_record("t", &255u32.to_be_bytes()).unwrap(),
            Some(vec![255; 16 * 1024])
        );

        assert_eq!(write_back(&env, 1, 8), 1, "a small write fits");
        assert!(
            env.env.info().map_size >= 2 * used(&env),
            "grown ahead of the write to leave room"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reopening_shrinks_an_oversized_map_to_the_store() {
        use super::super::backend::RecordSource;

        let dir = std::env::temp_dir().join(format!("sigma_env_shrink_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let huge = 1024 * 1024 * 1024;
        {
            let env = LmdbEnv::open_small(&dir).expect("open");
            write_back(&env, 4, 1024);
            env.gate
                .exclusive(|| unsafe { env.env.resize(huge) })
                .expect("resize");
            // heed keeps an environment open until told to close it.
            let closed = env.env.clone().prepare_for_closing();
            drop(env);
            closed.wait();
        }
        let env = LmdbEnv::open_small(&dir).expect("reopen");
        let map = env.env.info().map_size;
        assert!(map < huge, "map shrank: {map}");
        assert!(map >= 2 * used(&env));
        #[cfg(not(windows))]
        assert_eq!(
            std::fs::metadata(dir.join("data.mdb")).unwrap().len(),
            map as u64,
            "the file is as long as the map"
        );
        assert_eq!(
            env.get_record("t", &3u32.to_be_bytes()).unwrap(),
            Some(vec![3; 1024])
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}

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
//
// The trait, the engine, and the in-memory / no-op backends are always
// compiled so the snapshot API exists without the `persist` feature; only the
// heed-touching `LmdbBackend` is feature-gated.

use std::collections::HashMap;
use std::io::Write;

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
    // "snapshot")`, but the impls exist unconditionally — don't cfg out.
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
    /// Make all staged writes durable atomically.  No-op for backends that
    /// write eagerly (e.g. the in-memory one).
    fn commit(&mut self) -> DiagResult<()>;
}

/// In-memory blob store — tests and ephemeral use.  Writes are eager; `commit`
/// is a no-op.
#[derive(Debug, Default)]
pub(crate) struct MemoryBackend {
    map: HashMap<String, Vec<u8>>,
}

impl MemoryBackend {
    /// Build a backend pre-seeded with a blob map (thaw a byte snapshot).
    #[cfg(feature = "snapshot")]
    pub(crate) fn from_map(map: HashMap<String, Vec<u8>>) -> Self {
        Self { map }
    }
    /// Consume the backend, yielding its blob map (freeze to a byte snapshot).
    #[cfg(feature = "snapshot")]
    pub(crate) fn into_map(self) -> HashMap<String, Vec<u8>> {
        self.map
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
    wtxn: Option<heed::RwTxn<'a>>,
}

#[cfg(feature = "persist")]
impl<'a> LmdbBackend<'a> {
    /// Creates a backend that writes against `env`.
    pub(crate) fn new(env: &'a super::LmdbEnv) -> Self {
        Self { env, wtxn: None }
    }

    fn wtxn(&mut self) -> DiagResult<&mut heed::RwTxn<'a>> {
        if self.wtxn.is_none() {
            self.wtxn = Some(self.env.write_txn()?);
        }
        Ok(self.wtxn.as_mut().expect("opened above"))
    }
}

#[cfg(feature = "persist")]
impl PersistenceBackend for LmdbBackend<'_> {
    fn put_with(&mut self, key: &str, len: usize, write: ValueWriter<'_>) -> DiagResult<()> {
        let caches = self.env.caches;
        let wtxn = self.wtxn()?;
        caches
            .put_reserved(wtxn, key, len, |reserved| {
                write(reserved)?;
                if reserved.remaining() != 0 {
                    return Err(std::io::Error::other(format!(
                        "{key}: declared {len} bytes, left {} unwritten",
                        reserved.remaining()
                    )));
                }
                Ok(())
            })
            .map_err(Diagnostic::from)?;
        Ok(())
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
            None => read(&self.env.read_txn()?),
        }
    }
    fn remove(&mut self, key: &str) -> DiagResult<()> {
        let caches = self.env.caches;
        caches.delete(self.wtxn()?, key).map_err(Diagnostic::from)?;
        Ok(())
    }
    fn commit(&mut self) -> DiagResult<()> {
        match self.wtxn.take() {
            Some(wtxn) => Ok(wtxn.commit().map_err(Diagnostic::from)?),
            None => Ok(()),
        }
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
        }
    }
    fn get(&self, key: &str) -> DiagResult<Option<Vec<u8>>> {
        match self {
            Self::Noop(_) => Ok(None),
            Self::Memory(m) => m.get(key),
            #[cfg(feature = "persist")]
            Self::Lmdb(l) => l.get(key),
        }
    }
    fn remove(&mut self, key: &str) -> DiagResult<()> {
        match self {
            Self::Noop(_) => Ok(()),
            Self::Memory(m) => m.remove(key),
            #[cfg(feature = "persist")]
            Self::Lmdb(l) => l.remove(key),
        }
    }
    fn commit(&mut self) -> DiagResult<()> {
        match self {
            Self::Noop(_) => Ok(()),
            Self::Memory(m) => m.commit(),
            #[cfg(feature = "persist")]
            Self::Lmdb(l) => l.commit(),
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

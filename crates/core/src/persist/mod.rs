// crates/core/src/persist/mod.rs
//
// Persistence module.
//
// All persistence flows through the cache-snapshot seam: each cache freezes its
// value to / thaws it from a `PersistenceBackend` keyed by its `NAME` (see
// `crate::cache::persistence`), driven by `Layer::snapshot_caches` /
// `Layer::restore_caches_from`.  This module provides the backends.
//
// `backend` (the `PersistenceBackend` trait, the `PersistenceEngine` enum, and
// the in-memory / no-op / LMDB backends) is ALWAYS compiled so the snapshot API
// exists (as a no-op) without the `persist` feature.  The heed/LMDB-backed
// `LmdbEnv` is gated behind `--features persist`.

pub(crate) mod backend;

#[cfg(feature = "persist")]
mod env;
#[cfg(feature = "file-store")]
mod file;
#[cfg(feature = "lsm-store")]
mod lsm;

// -- backend abstraction (always available) ---------------------------------
pub(crate) use backend::{PersistenceBackend, RecordSource};
// The engine enum + in-memory backend are compiled unconditionally (see
// above), but only feature-gated code imports them through this module.
#[cfg(any(feature = "snapshot", all(test, feature = "persist")))]
pub(crate) use backend::MemoryBackend;
#[cfg(any(feature = "snapshot", feature = "persist"))]
pub(crate) use backend::PersistenceEngine;

// -- LMDB storage (persist feature only) ------------------------------------
#[cfg(feature = "persist")]
pub(crate) use env::LmdbEnv;

// -- single-file storage (file-store feature only) --------------------------
#[cfg(all(test, feature = "file-store"))]
pub(crate) use file::MemoryFile;
#[cfg(feature = "file-store")]
pub use file::StoreFile;
#[cfg(feature = "file-store")]
pub(crate) use file::{FileBackend, FileStore};

// -- directory storage (lsm-store feature only) -----------------------------
#[cfg(feature = "lsm-store")]
pub(crate) use lsm::{LsmBackend, LsmStore};

/// On-disk format revision shared by every record store.  Bump on an
/// incompatible change to any persisted cache's serialized shape; a mismatched
/// stamp means "ignore the persisted blobs and rebuild from a cold load".
#[cfg(any(feature = "persist", feature = "file-store", feature = "lsm-store"))]
pub(crate) const FORMAT_VERSION: u64 = 13;

/// The record store a knowledge base is attached to.
#[cfg(any(feature = "persist", feature = "file-store", feature = "lsm-store"))]
#[derive(Clone)]
pub(crate) enum Store {
    #[cfg(feature = "persist")]
    Lmdb(std::sync::Arc<LmdbEnv>),
    #[cfg(feature = "file-store")]
    File(std::sync::Arc<FileStore>),
    #[cfg(feature = "lsm-store")]
    Lsm(std::sync::Arc<LsmStore>),
}

#[cfg(any(feature = "persist", feature = "file-store", feature = "lsm-store"))]
impl Store {
    /// Read access to the store's records, for caches that page from it.
    pub(crate) fn records(&self) -> std::sync::Arc<dyn RecordSource> {
        match self {
            #[cfg(feature = "persist")]
            Self::Lmdb(env) => env.clone(),
            #[cfg(feature = "file-store")]
            Self::File(store) => store.clone(),
            #[cfg(feature = "lsm-store")]
            Self::Lsm(store) => store.clone(),
        }
    }

    /// A backend writing to the store in one transaction.
    pub(crate) fn backend(&self) -> PersistenceEngine<'_> {
        match self {
            #[cfg(feature = "persist")]
            Self::Lmdb(env) => PersistenceEngine::lmdb(env),
            #[cfg(feature = "file-store")]
            Self::File(store) => PersistenceEngine::File(Box::new(FileBackend::new(store))),
            #[cfg(feature = "lsm-store")]
            Self::Lsm(store) => PersistenceEngine::Lsm(Box::new(LsmBackend::new(store))),
        }
    }
}

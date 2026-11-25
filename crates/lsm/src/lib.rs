//! An embedded, synchronous, single-writer log-structured key-value store.
//!
//! A store keeps keyed tables and named blobs in a directory of immutable
//! files supplied by the caller, so the same engine runs over the native
//! file system and over a browser's origin-private file system.  Each commit
//! writes one sorted run file from start to end; runs of similar size are
//! merged as they accumulate.  There are no background threads.
//!
//! The design and build order are in `PLAN.md` at the crate root.

#![forbid(unsafe_code)]

mod block;
mod cache;
mod dir;
mod error;
mod filter;
mod format;
mod manifest;
mod run;
mod store;

#[cfg(not(target_arch = "wasm32"))]
pub use dir::FsDir;
pub use dir::{AppendFile, Dir, IoCounts, MemDir, ReadFile, Unsynced};
pub use error::{Error, Result};
pub use store::{
    Batch, Maintenance, Options, SortedWriter, Stats, Store, MAX_KEY_BYTES, MAX_NAME_BYTES,
};

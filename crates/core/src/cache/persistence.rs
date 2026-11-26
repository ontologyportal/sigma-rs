//! The cache side of persistence: `PersistableCache` lets a cache freeze its
//! value to / thaw it from a [`PersistenceBackend`] under its `NAME`. The
//! backends themselves live in `crate::persist::backend`.
//!
//! `freeze`/`thaw` are full-snapshot persistence: every `freeze` writes the
//! cache's whole value as one blob.  `attach`/`flush` are the open-store path:
//! a cache whose behavior is `PAGED` keeps one record per entry, reads entries
//! on demand, and writes back only what changed; every other cache falls back
//! to its blob.
//!
//! Serialization (bincode) lives behind `cfg(feature = "snapshot")`, so without
//! it `freeze`/`thaw` compile to no-ops and the whole snapshot API is inert.
//! `persist` (heed/LMDB) implies `snapshot`; `snapshot` alone gives the
//! heed-free in-memory byte snapshot used on wasm32.

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde::Serialize;

use crate::persist::{PersistenceBackend, RecordSource};
use crate::DiagResult;
#[cfg(feature = "snapshot")]
use crate::Diagnostic;

#[cfg(feature = "snapshot")]
use super::backends::{ColdTier, RecordCodec};

use super::{
    Cache, CacheBehavior, Eager, EagerBehavior, EagerMap, EagerMapBehavior, WholeCache,
    WholeCacheBehavior,
};

/// Serialize `value` straight into the backend's storage under `key`: one
/// pass to size it, one to write it, no intermediate buffer.  No-op without
/// `snapshot`.
#[cfg(feature = "snapshot")]
fn freeze_value<T: Serialize + ?Sized>(
    backend: &mut dyn PersistenceBackend,
    key: &str,
    value: &T,
) -> DiagResult<()> {
    let len = bincode::serialized_size(value)
        .map_err(|e| Diagnostic::new_error("persist", "serialize", format!("{key}: {e}")))?;
    let len = usize::try_from(len)
        .map_err(|e| Diagnostic::new_error("persist", "serialize", format!("{key}: {e}")))?;
    backend.put_with(key, len, &mut |sink| {
        bincode::serialize_into(sink, value).map_err(std::io::Error::other)
    })
}

#[cfg(not(feature = "snapshot"))]
fn freeze_value<T: Serialize + ?Sized>(
    _backend: &mut dyn PersistenceBackend,
    _key: &str,
    _value: &T,
) -> DiagResult<()> {
    Ok(())
}

/// Read + deserialize the blob under `key`, or `None` if absent.  Always
/// `None` without `persist`.
#[cfg(feature = "snapshot")]
fn thaw_value<T: DeserializeOwned>(
    backend: &dyn PersistenceBackend,
    key: &str,
) -> DiagResult<Option<T>> {
    match backend.get(key)? {
        Some(bytes) => bincode::deserialize(&bytes).map(Some).map_err(|e| {
            Diagnostic::new_error("persist", "deserialize", format!("{key}: {e}")).into()
        }),
        None => Ok(None),
    }
}

#[cfg(not(feature = "snapshot"))]
fn thaw_value<T: DeserializeOwned>(
    _backend: &dyn PersistenceBackend,
    _key: &str,
) -> DiagResult<Option<T>> {
    Ok(None)
}

// -- Records -----------------------------------------------------------------

/// Longest record key stored verbatim.  LMDB caps keys at 511 bytes, so a
/// longer one keeps a prefix and ends in a hash of the whole key.
#[cfg(feature = "snapshot")]
const MAX_RECORD_KEY: usize = 400;

#[cfg(feature = "snapshot")]
fn codec_error(e: bincode::Error) -> Box<Diagnostic> {
    Box::new(Diagnostic::new_error("persist", "record", e.to_string()))
}

#[cfg(feature = "snapshot")]
fn record_key<K: Serialize>(key: &K) -> DiagResult<Vec<u8>> {
    let mut bytes = bincode::serialize(key).map_err(codec_error)?;
    if bytes.len() > MAX_RECORD_KEY {
        let digest = xxhash_rust::xxh64::xxh64(&bytes, 0);
        bytes.truncate(MAX_RECORD_KEY - 8);
        bytes.extend_from_slice(&digest.to_le_bytes());
    }
    Ok(bytes)
}

#[cfg(feature = "snapshot")]
fn encode_record<K: Serialize, V: Serialize>(key: &K, value: &V) -> DiagResult<Vec<u8>> {
    bincode::serialize(&(key, value)).map_err(codec_error)
}

#[cfg(feature = "snapshot")]
fn decode_record<K: DeserializeOwned, V: DeserializeOwned>(bytes: &[u8]) -> DiagResult<(K, V)> {
    bincode::deserialize(bytes).map_err(codec_error)
}

/// The key leads the record value, and `bincode::deserialize` ignores what
/// follows it.
#[cfg(feature = "snapshot")]
fn decode_record_key<K: DeserializeOwned>(bytes: &[u8]) -> DiagResult<K> {
    bincode::deserialize(bytes).map_err(codec_error)
}

#[cfg(feature = "snapshot")]
fn record_codec<K, V>() -> RecordCodec<K, V>
where
    K: Serialize + DeserializeOwned + 'static,
    V: Serialize + DeserializeOwned + 'static,
{
    RecordCodec {
        key: record_key::<K>,
        encode: encode_record::<K, V>,
        decode: Arc::new(decode_record::<K, V>),
        decode_key: decode_record_key::<K>,
        spill: Some(super::backends::SpillCodec {
            encode_head: |head| bincode::serialize(head).map_err(codec_error),
            decode_head: |bytes| bincode::deserialize(bytes).map_err(codec_error),
            encode_delta: |delta| bincode::serialize(delta).map_err(codec_error),
            decode_delta: |bytes| bincode::deserialize(bytes).map_err(codec_error),
        }),
    }
}

/// Runs a record decode inside whatever context a cache's values need.
#[cfg(feature = "snapshot")]
pub(crate) type DecodeScope = dyn Fn(&mut dyn FnMut()) + Send + Sync;

#[cfg(feature = "snapshot")]
impl<B> EagerMap<B>
where
    B: EagerMapBehavior,
    B::Key: Serialize + DeserializeOwned + Eq + Hash + 'static,
    B::Value: Serialize + DeserializeOwned + 'static,
{
    /// Attach this cache to `records` and load its side state from `backend`.
    /// With a `scope`, every on-demand record decode runs inside it.
    pub(crate) fn attach_records(
        &self,
        backend: &dyn PersistenceBackend,
        records: &Arc<dyn RecordSource>,
        scope: Option<Arc<DecodeScope>>,
    ) -> DiagResult<()> {
        let mut codec = record_codec::<B::Key, B::Value>();
        if let Some(scope) = scope {
            codec.decode = Arc::new(move |bytes| {
                let mut decoded = None;
                scope(&mut || decoded = Some(decode_record(bytes)));
                decoded.unwrap_or_else(|| {
                    Err(Box::new(Diagnostic::new_error(
                        "persist",
                        "record",
                        format!("{}: decode scope did not run", B::NAME),
                    )))
                })
            });
        }
        let limits = self.entries().config();
        self.entries()
            .attach_cold(ColdTier::new(Arc::clone(records), B::NAME, codec, limits));
        for (table, side_table) in self.side_tables() {
            side_table.attach_table(records, table, limits);
        }
        if let Some(side) = thaw_value::<B::SideSnapshot>(backend, &side_key(B::NAME))? {
            self.restore_side(side);
        }
        Ok(())
    }
}

impl<K, V> super::backends::RecordTable for super::EntryCache<K, V>
where
    K: Serialize + DeserializeOwned + Eq + Hash + Clone + Send + Sync + 'static,
    V: Serialize + DeserializeOwned + Clone + Send + Sync + 'static,
{
    #[cfg(feature = "snapshot")]
    fn attach_table(
        &self,
        records: &Arc<dyn RecordSource>,
        table: &'static str,
        limits: &super::CacheConfig,
    ) {
        self.attach_cold(ColdTier::new(
            Arc::clone(records),
            table,
            record_codec(),
            limits,
        ));
    }
    #[cfg(feature = "snapshot")]
    fn flush_table(&self, backend: &mut dyn PersistenceBackend, table: &str) -> DiagResult<()> {
        self.write_records(backend, table, &record_codec())
    }
    #[cfg(feature = "snapshot")]
    fn mark_table_clean(&self) {
        self.mark_clean();
    }

    #[cfg(not(feature = "snapshot"))]
    fn attach_table(
        &self,
        _records: &Arc<dyn RecordSource>,
        _table: &'static str,
        _limits: &super::CacheConfig,
    ) {
    }
    #[cfg(not(feature = "snapshot"))]
    fn flush_table(&self, _backend: &mut dyn PersistenceBackend, _table: &str) -> DiagResult<()> {
        Ok(())
    }
    #[cfg(not(feature = "snapshot"))]
    fn mark_table_clean(&self) {}
}

/// Blob key for the side state of a paged cache (its entries are records).
#[cfg(feature = "snapshot")]
fn side_key(name: &str) -> String {
    format!("{name}#side")
}

// -- PersistableCache --------------------------------------------------------

/// A cache that can freeze its value to / thaw it from a backend, keyed by its
/// `NAME`.  Object-safe, so a layer registers caches as `&dyn PersistableCache`.
pub(crate) trait PersistableCache {
    /// The blob key (the cache's `NAME`).
    fn cache_key(&self) -> &'static str;
    /// Write this cache's current value to `backend`.
    fn freeze(&self, backend: &mut dyn PersistenceBackend) -> DiagResult<()>;
    /// Load this cache's value from `backend` (no-op if the key is absent).
    fn thaw(&self, backend: &dyn PersistenceBackend) -> DiagResult<()>;

    /// Bring this cache up over an opened store.  A paged cache attaches to
    /// `records` and loads only its side state; any other cache thaws its blob.
    fn attach(
        &self,
        backend: &dyn PersistenceBackend,
        _records: &Arc<dyn RecordSource>,
    ) -> DiagResult<()> {
        self.thaw(backend)
    }
    /// Write this cache back to the store it was attached from.  A paged cache
    /// writes only the records that changed; any other cache freezes its blob.
    fn flush(&self, backend: &mut dyn PersistenceBackend) -> DiagResult<()> {
        self.freeze(backend)
    }
    /// The last [`flush`](Self::flush) is durable: forget what it wrote.
    fn mark_clean(&self) {}
}

impl<B> PersistableCache for Cache<B>
where
    B: CacheBehavior,
    B::Key: Serialize + DeserializeOwned + Eq + Hash,
    B::Value: Serialize + DeserializeOwned,
{
    fn cache_key(&self) -> &'static str {
        B::NAME
    }
    fn freeze(&self, backend: &mut dyn PersistenceBackend) -> DiagResult<()> {
        freeze_value(backend, B::NAME, &(self.store(), &self.snapshot_side()))
    }
    fn thaw(&self, backend: &dyn PersistenceBackend) -> DiagResult<()> {
        if let Some((map, side)) =
            thaw_value::<(HashMap<B::Key, B::Value>, B::SideSnapshot)>(backend, B::NAME)?
        {
            self.restore(map);
            self.restore_side(side);
        }
        Ok(())
    }
}

impl<B> PersistableCache for EagerMap<B>
where
    B: EagerMapBehavior,
    B::Key: Serialize + DeserializeOwned + Eq + Hash + 'static,
    B::Value: Serialize + DeserializeOwned + 'static,
{
    fn cache_key(&self) -> &'static str {
        B::NAME
    }
    fn freeze(&self, backend: &mut dyn PersistenceBackend) -> DiagResult<()> {
        freeze_value(backend, B::NAME, &(self.entries(), &self.snapshot_side()))
    }
    fn thaw(&self, backend: &dyn PersistenceBackend) -> DiagResult<()> {
        if let Some((map, side)) =
            thaw_value::<(HashMap<B::Key, B::Value>, B::SideSnapshot)>(backend, B::NAME)?
        {
            self.restore(map);
            self.restore_side(side);
        }
        Ok(())
    }
    #[cfg(feature = "snapshot")]
    fn attach(
        &self,
        backend: &dyn PersistenceBackend,
        records: &Arc<dyn RecordSource>,
    ) -> DiagResult<()> {
        if !B::PAGED {
            return self.thaw(backend);
        }
        self.attach_records(backend, records, None)
    }
    #[cfg(feature = "snapshot")]
    fn flush(&self, backend: &mut dyn PersistenceBackend) -> DiagResult<()> {
        if !B::PAGED {
            return self.freeze(backend);
        }
        self.entries()
            .write_records(backend, B::NAME, &record_codec())?;
        for (table, side_table) in self.side_tables() {
            side_table.flush_table(backend, table)?;
        }
        freeze_value(backend, &side_key(B::NAME), &self.snapshot_resident_side())
    }
    #[cfg(feature = "snapshot")]
    fn mark_clean(&self) {
        if B::PAGED {
            self.entries().mark_clean();
            for (_, side_table) in self.side_tables() {
                side_table.mark_table_clean();
            }
        }
    }
}

impl<B> PersistableCache for WholeCache<B>
where
    B: WholeCacheBehavior,
    B::Value: Serialize + DeserializeOwned,
{
    fn cache_key(&self) -> &'static str {
        B::NAME
    }
    fn freeze(&self, backend: &mut dyn PersistenceBackend) -> DiagResult<()> {
        self.with_ref(|value| freeze_value(backend, B::NAME, &value))
    }
    fn thaw(&self, backend: &dyn PersistenceBackend) -> DiagResult<()> {
        if let Some(Some(value)) = thaw_value::<Option<B::Value>>(backend, B::NAME)? {
            self.install(value);
        }
        Ok(())
    }
}

impl<B> PersistableCache for Eager<B>
where
    B: EagerBehavior,
    B::Value: Serialize + DeserializeOwned,
{
    fn cache_key(&self) -> &'static str {
        B::NAME
    }
    fn freeze(&self, backend: &mut dyn PersistenceBackend) -> DiagResult<()> {
        self.with_ref(|value| freeze_value(backend, B::NAME, value))
    }
    fn thaw(&self, backend: &dyn PersistenceBackend) -> DiagResult<()> {
        if let Some(value) = thaw_value::<B::Value>(backend, B::NAME)? {
            self.install(value);
        }
        Ok(())
    }
}

#[cfg(all(test, feature = "snapshot"))]
mod tests {
    use super::*;

    #[test]
    fn short_record_keys_are_the_encoded_key() {
        assert_eq!(record_key(&7u64).unwrap(), 7u64.to_le_bytes().to_vec());
    }

    #[test]
    fn long_record_keys_are_capped_and_stay_distinct() {
        let a = "x".repeat(2000);
        let b = format!("{}y", "x".repeat(1999));
        let (ka, kb) = (record_key(&a).unwrap(), record_key(&b).unwrap());
        assert_eq!(ka.len(), MAX_RECORD_KEY);
        assert_eq!(kb.len(), MAX_RECORD_KEY);
        assert_ne!(ka, kb, "keys sharing a long prefix must not collide");
        assert_eq!(record_key(&a).unwrap(), ka, "the key is deterministic");
    }

    #[test]
    fn a_record_decodes_to_its_entry_and_its_key_alone() {
        let key = "Animal".to_string();
        let value = vec![1u64, 2, 3];
        let bytes = encode_record(&key, &value).unwrap();
        assert_eq!(
            decode_record::<String, Vec<u64>>(&bytes).unwrap(),
            (key.clone(), value)
        );
        assert_eq!(decode_record_key::<String>(&bytes).unwrap(), key);
        assert!(decode_record::<String, Vec<u64>>(&bytes[..bytes.len() - 1]).is_err());
    }
}

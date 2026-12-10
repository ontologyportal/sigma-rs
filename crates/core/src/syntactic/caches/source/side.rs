//! Companion state (`Side`) for the `syntactic::source` store: per-source
//! fingerprint membership, cross-source reference counts/spans, session→source
//! grouping, the inline-source registry, and the staged-removal recycle bin,
//! plus its serializable snapshot.

use std::collections::{HashMap, HashSet};

use dashmap::DashMap;
use serde::{Deserialize, Serialize};

use crate::cache::EntryCache;
use crate::types::FileOrigin;
use crate::Span;

/// Companion state for the `syntactic::source` store.
#[derive(Debug, Default)]
pub(crate) struct SourceSide {
    /// Per-source fingerprint membership, used for the source-replacement diff
    /// (which formulas a re-ingested source added / kept / dropped).  A "source"
    /// is one file (keyed by path) or one inline `tell` (keyed by a per-call
    /// unique `__inline(N)__` id); distinct tells never reconcile against each
    /// other.
    pub(super) file_hashes: DashMap<String, HashSet<u64>>,
    /// Provenance recorded at the most recent ingest of each source key — its
    /// mtime/content-hash (`Local`) or branch/commit (`Git`) at that time.
    /// Overwritten on every re-ingest; this is a freshness *baseline*, not a
    /// history. Consulted by a later "has this changed since I loaded it"
    /// check (`sumo check`), not by ingest itself.
    pub(super) origins: DashMap<String, FileOrigin>,
    /// Every occurrence's span, keyed by fingerprint.  `len()` is the cross-source
    /// reference count.  A formula is gone from the KB exactly when its set
    /// becomes empty.
    pub(super) references: EntryCache<u64, HashSet<Span>>,
    /// Session → the source keys ingested under it.  A session is an eviction
    /// group over sources; `flush_session` reconciles each of these sources to
    /// empty.
    pub(super) session_sources: DashMap<String, HashSet<String>>,
    /// Monotonic id generator for inline (`tell`) source keys.
    pub(super) inline_counter: std::sync::atomic::AtomicU64,
    /// Source keys whose origin is `Inline` (a `tell`).  Inline assertions can
    /// never be lifted to axioms, so promotion refuses any session that holds
    /// one.
    pub(super) inline_sources: dashmap::DashSet<String>,
    /// Recycle bin: per-source, the fingerprints of promoted axioms a staged
    /// re-ingest would remove.  Removal is deferred (the formula stays live)
    /// until the caller commits (`accept_kif_update`) or keeps them
    /// (`reject_kif_update`).  Only promoted axioms land here.
    pub(super) recycle: DashMap<String, HashSet<u64>>,
    /// Per-source, the fingerprints an unfinished batched ingest has newly
    /// referenced.  Persisted with every batch and cleared when the ingest
    /// finishes, so a source still listed when a store is opened was
    /// interrupted mid-load and its additions must be retracted.
    pub(super) pending: DashMap<String, HashSet<u64>>,
    /// Per-source, every fingerprint a batched ingest in progress has seen so
    /// far: the membership it will have when finished.  Not persisted.
    pub(super) loading: DashMap<String, HashSet<u64>>,
}

impl SourceSide {
    /// Allocate the next unique scratch source key (`__{kind}(N)__`).
    pub(crate) fn next_scratch_key(&self, kind: &str) -> String {
        let n = self
            .inline_counter
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        format!("__{kind}({n})__")
    }

    /// True if `key` is a scratch source key (`__{kind}(N)__`: inline tells,
    /// ask/query staging) rather than a real file.
    pub(crate) fn is_scratch_key(key: &str) -> bool {
        key.starts_with("__") && key.ends_with(")__")
    }

    /// True if `key` is a conjecture's scratch source key (`__query(N)__`).
    pub(crate) fn is_query_key(key: &str) -> bool {
        Self::is_scratch_key(key) && key.starts_with("__query(")
    }

    /// The source keys ingested under `session` (empty if unknown).
    pub(crate) fn sources_of_session(&self, session: &str) -> Vec<String> {
        self.session_sources
            .get(session)
            .map(|s| s.iter().cloned().collect())
            .unwrap_or_default()
    }

    /// Whether a source of `session` references fingerprint `fp`.
    pub(crate) fn session_references(&self, session: &str, fp: u64) -> bool {
        let Some(sources) = self.session_sources.get(session) else {
            return false;
        };
        self.references
            .get(&fp)
            .is_some_and(|refs| refs.iter().any(|sp| sources.contains(&*sp.file)))
    }

    /// A copy of the set of fingerprints a source currently contributes.
    pub(super) fn membership_of(&self, source_key: &str) -> HashSet<u64> {
        self.file_hashes
            .get(source_key)
            .map(|r| r.value().clone())
            .unwrap_or_default()
    }

    /// The sources left unfinished by an interrupted batched ingest, each with
    /// the fingerprints it had newly referenced.
    #[cfg_attr(not(feature = "persist"), allow(dead_code))]
    pub(crate) fn unfinished(&self) -> Vec<(String, Vec<u64>)> {
        self.pending
            .iter()
            .map(|e| (e.key().clone(), e.value().iter().copied().collect()))
            .collect()
    }

    /// Forget `source_key`'s unfinished-ingest record.
    #[cfg_attr(not(feature = "persist"), allow(dead_code))]
    pub(crate) fn clear_unfinished(&self, source_key: &str) {
        self.pending.remove(source_key);
        self.loading.remove(source_key);
    }

    /// The fingerprints a source currently contributes (its `file_hashes` set).
    pub(crate) fn fingerprints_of(&self, source_key: &str) -> Vec<u64> {
        self.file_hashes
            .get(source_key)
            .map(|s| s.iter().copied().collect())
            .unwrap_or_default()
    }

    /// Mark a source key as inline-origin (a `tell`).
    pub(crate) fn mark_inline(&self, source_key: &str) {
        self.inline_sources.insert(source_key.to_string());
    }

    /// Record `source_key`'s provenance as of this ingest, replacing whatever
    /// was recorded before (a baseline, not a history).
    pub(crate) fn set_origin(&self, source_key: &str, origin: FileOrigin) {
        self.origins.insert(source_key.to_string(), origin);
    }

    /// The provenance recorded at `source_key`'s most recent ingest, if any.
    pub(crate) fn origin_of(&self, source_key: &str) -> Option<FileOrigin> {
        self.origins.get(source_key).map(|o| o.clone())
    }

    /// Whether `source_key` is an inline (`tell`) source.
    pub(crate) fn is_inline_source(&self, source_key: &str) -> bool {
        self.inline_sources.contains(source_key)
    }

    /// Record a deferred (recycle-bin) removal for `source_key`.
    pub(crate) fn recycle(&self, source_key: &str, fp: u64) {
        self.recycle
            .entry(source_key.to_string())
            .or_default()
            .insert(fp);
    }

    /// Drop a fingerprint from `source_key`'s recycle bin, called when a later
    /// reload retains the formula so it is no longer a pending removal.  Evicts
    /// an emptied bin.
    pub(crate) fn unrecycle(&self, source_key: &str, fp: u64) {
        let now_empty = match self.recycle.get_mut(source_key) {
            Some(mut set) => {
                set.remove(&fp);
                set.is_empty()
            }
            None => false,
        };
        if now_empty {
            self.recycle.remove(source_key);
        }
    }

    /// The fingerprints currently in `source_key`'s recycle bin.
    pub(crate) fn recycled_of(&self, source_key: &str) -> Vec<u64> {
        self.recycle
            .get(source_key)
            .map(|s| s.iter().copied().collect())
            .unwrap_or_default()
    }

    /// Clear `source_key`'s recycle bin (the deferred formulas were either
    /// committed for removal or kept).
    pub(crate) fn clear_recycle(&self, source_key: &str) {
        self.recycle.remove(source_key);
    }

    /// Drop `source_key`'s reference to fingerprint `fp` and forget `fp` from
    /// the source's `file_hashes`.  Returns `true` if no reference remains (the
    /// formula is now gone KB-wide).
    pub(crate) fn drop_ref(&self, source_key: &str, fp: u64) -> bool {
        if let Some(mut set) = self.file_hashes.get_mut(source_key) {
            set.remove(&fp);
        }
        self.retract_span(source_key, fp).unwrap_or(false)
    }

    /// Remove `source_key`'s span from `fp`'s reference set, dropping the set
    /// once it is empty.  `None` if `fp` has no reference set; otherwise
    /// whether the last reference just went.
    pub(super) fn retract_span(&self, source_key: &str, fp: u64) -> Option<bool> {
        let mut refs = self.references.get(&fp)?;
        refs.retain(|sp| &*sp.file != source_key);
        let now_empty = refs.is_empty();
        if now_empty {
            self.references.evict_keys(&[fp]);
        } else {
            self.references.update(fp, refs);
        }
        Some(now_empty)
    }

    /// Forget a session's source-group bookkeeping (the sources themselves are
    /// reconciled separately).
    pub(crate) fn forget_session(&self, session: &str) {
        self.session_sources.remove(session);
    }
}

/// Serializable snapshot of [`SourceSide`] for whole-cache persistence
/// (`DashMap` doesn't serialize directly, so flatten to `HashMap`).
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct SourceSideSnapshot {
    pub(super) file_hashes: HashMap<String, HashSet<u64>>,
    pub(super) references: HashMap<u64, HashSet<Span>>,
    /// `#[serde(default)]` so a store persisted before this field existed
    /// restores cleanly (empty — the next ingest repopulates it).
    #[serde(default)]
    pub(super) origins: HashMap<String, FileOrigin>,
    #[serde(default)]
    pub(super) pending: HashMap<String, HashSet<u64>>,
}

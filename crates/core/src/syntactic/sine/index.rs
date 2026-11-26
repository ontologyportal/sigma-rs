//! The [`SineIndex`] data structure and its incremental maintenance (add /
//! remove / rebuild). Store-agnostic: operates on `SentenceId` / `SymbolId`
//! only.
//!
//! The index is a paged keyed cache: one record per symbol and per axiom,
//! read on demand, so a KB attached to a record store neither loads the
//! index when it opens nor rewrites it when a few axioms change.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard};

use serde::{Deserialize, Serialize};

use crate::cache::{CacheConfig, Delta, EagerMap, EntryCache, Members};
use crate::syntactic::caches::sine_index::SineCache;
use crate::types::{SentenceId, SymbolId};

use super::params::default_tolerance;

// -- SineIndex ---------------------------------------------------------------

/// How an axiom is pinned: the symbol that owns it and whether the symbols
/// reached through it are traversed outside the depth limit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Pin {
    pub owner: SymbolId,
    pub depth_exempt: bool,
}

/// What the index keeps per axiom.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct AxiomEntry {
    /// The axiom's symbols, ascending.  Tolerance-independent.
    pub(in crate::syntactic::sine) syms: Vec<SymbolId>,
    /// Cached minimum generality `min{ occ(s) : s in syms }`; 0 while the
    /// axiom has no trigger entries.
    pub(in crate::syntactic::sine) g_min: usize,
    /// How the axiom is pinned (see [`SineIndex::pin`]).  Independent of
    /// generality, so it never needs recomputing when `occ` changes.
    pub(in crate::syntactic::sine) pin: Option<Pin>,
    /// Unset on an entry that only carries a pin registered ahead of the
    /// axiom's own indexing (a deferred promotion).
    pub(in crate::syntactic::sine) indexed: bool,
}

/// A symbol's trigger list: `(g_min, axiom)` for every axiom containing it,
/// sorted **descending** by `g_min`.  During selection for symbol `s` with
/// generality `occ`, an axiom with entry `(gm, aid)` is triggered iff
/// `occ/gm <= tolerance`; the descending order lets the scan stop at the
/// first entry that fails.
pub(crate) type Triggers = Arc<Vec<(usize, SentenceId)>>;

/// A trigger joins its list ahead of the entries sharing its g_min.
impl Members for Triggers {
    type Member = (usize, SentenceId);

    fn insert_member(&mut self, (g_min, aid): (usize, SentenceId)) {
        let v = Arc::make_mut(self);
        let pos = v.partition_point(|&(gm, _)| gm > g_min);
        v.insert(pos, (g_min, aid));
    }

    fn remove_member(&mut self, &(g_min, aid): &(usize, SentenceId)) {
        let lo = self.partition_point(|&(gm, _)| gm > g_min);
        let hi = self.partition_point(|&(gm, _)| gm >= g_min);
        if let Some(i) = self[lo..hi].iter().position(|&(_, a)| a == aid) {
            Arc::make_mut(self).remove(lo + i);
        }
    }

    fn has_no_members(&self) -> bool {
        self.is_empty()
    }

    fn absorb(&mut self, added: &Self) {
        if added.is_empty() {
            return;
        }
        let mut merged = Vec::with_capacity(self.len() + added.len());
        let mut held = self.iter().copied().peekable();
        for &arrival in added.iter() {
            while let Some(&entry) = held.peek() {
                if entry.0 <= arrival.0 {
                    break;
                }
                merged.push(entry);
                held.next();
            }
            merged.push(arrival);
        }
        merged.extend(held);
        *self = Arc::new(merged);
    }

    fn shed(&mut self, removed: &Self) {
        if removed.is_empty() || self.is_empty() {
            return;
        }
        let gone: HashSet<(usize, SentenceId)> = removed.iter().copied().collect();
        Arc::make_mut(self).retain(|entry| !gone.contains(entry));
    }
}

/// The small part of the index that is always in memory.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct SineState {
    /// Last-used tolerance factor.
    tolerance: f32,
    /// How many axioms are indexed.
    axiom_count: usize,
    /// Higher-order axioms (a variable in head position, see
    /// `SyntacticLayer::sentence_has_variable_head`).  Under pinned selection
    /// they seed every selection: no symbol of theirs is specific enough to
    /// trigger them, yet they state how the language itself behaves.
    higher_order: HashSet<SentenceId>,
    /// Relations the KB declares transitive, as last reported by the
    /// `TransitiveRelationsChanged` event.  Their ground facts are pinned
    /// like the static pinned relations.
    transitive: HashSet<SymbolId>,
    /// Promotions deferred by the `AxiomsPromoted` reactor, folded in by
    /// [`SineIndex::flush_pending`] at the next read.  Persisted like the
    /// rest: a snapshot taken mid-load carries the queue and flushes at the
    /// first read after thaw.
    pending: Vec<(SentenceId, HashSet<SymbolId>)>,
}

impl Default for SineState {
    fn default() -> Self {
        Self {
            tolerance: default_tolerance(),
            axiom_count: 0,
            higher_order: HashSet::new(),
            transitive: HashSet::new(),
            pending: Vec::new(),
        }
    }
}

/// Everything the index keeps beside its per-symbol generality counts.
#[derive(Debug)]
pub(crate) struct SineSide {
    pub(crate) axioms: EntryCache<SentenceId, AxiomEntry>,
    pub(crate) triggers: EntryCache<SymbolId, Triggers>,
    /// Per-symbol ownership: the axioms where the symbol currently achieves
    /// the minimum generality.  When `occ(s)` changes only these axioms'
    /// `g_min` can change.
    pub(crate) owned: EntryCache<SymbolId, Arc<HashSet<SentenceId>>>,
    /// The axioms pinned to each owner symbol.
    pub(crate) pinned: EntryCache<SymbolId, Arc<Vec<SentenceId>>>,
    state: RwLock<SineState>,
    /// Which-code-path counters, used by unit tests to verify that the bulk
    /// and incremental paths fire as expected.
    stats: Mutex<AddAxiomStats>,
    /// Held exclusively while deferred promotions are folded in, shared by
    /// every read that must not observe that half done.
    gate: RwLock<()>,
}

impl Default for SineSide {
    fn default() -> Self {
        Self {
            axioms: EntryCache::default(),
            triggers: EntryCache::default().with_members(),
            owned: EntryCache::default().with_members(),
            pinned: EntryCache::default(),
            state: RwLock::default(),
            stats: Mutex::default(),
            gate: RwLock::default(),
        }
    }
}

/// Serializable form of [`SineSide`].
#[derive(Debug, Default, Serialize, Deserialize)]
pub(crate) struct SineSideSnapshot {
    state: SineState,
    axioms: Vec<(SentenceId, AxiomEntry)>,
    triggers: Vec<(SymbolId, Triggers)>,
    owned: Vec<(SymbolId, Vec<SentenceId>)>,
    pinned: Vec<(SymbolId, Vec<SentenceId>)>,
}

impl SineSide {
    /// The side's state alone (`tables` unset: the maps are stored as record
    /// tables) or with every map.
    pub(crate) fn snapshot(&self, tables: bool) -> SineSideSnapshot {
        let state = read(&self.state).clone();
        if !tables {
            return SineSideSnapshot {
                state,
                ..SineSideSnapshot::default()
            };
        }
        SineSideSnapshot {
            state,
            axioms: self.axioms.snapshot().into_iter().collect(),
            triggers: self.triggers.snapshot().into_iter().collect(),
            owned: self
                .owned
                .snapshot()
                .into_iter()
                .map(|(s, set)| (s, set.iter().copied().collect()))
                .collect(),
            pinned: self
                .pinned
                .snapshot()
                .into_iter()
                .map(|(s, sids)| (s, sids.to_vec()))
                .collect(),
        }
    }

    /// Install a snapshot.  One without maps leaves the record tables alone.
    pub(crate) fn restore(&self, snap: SineSideSnapshot) {
        *write(&self.state) = snap.state;
        for (sid, entry) in snap.axioms {
            self.axioms.update(sid, entry);
        }
        for (s, list) in snap.triggers {
            self.triggers.update(s, list);
        }
        for (s, sids) in snap.owned {
            self.owned.update(s, Arc::new(sids.into_iter().collect()));
        }
        for (s, sids) in snap.pinned {
            self.pinned.update(s, Arc::new(sids));
        }
    }
}

fn read<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(|e| e.into_inner())
}

fn write<T>(lock: &RwLock<T>) -> RwLockWriteGuard<'_, T> {
    lock.write().unwrap_or_else(|e| e.into_inner())
}

/// Eagerly-maintained SInE index.
///
/// Owned by [`SyntacticLayer`] as the `sine` field. Use the
/// `SyntacticLayer::sine_*` wrapper methods for all mutation -- they handle
/// symbol extraction before forwarding to the index.
///
/// The D-relation is tolerance-independent, so queries at different
/// tolerances can be interleaved freely without any index rebuild; the
/// stored tolerance only records the last value passed to [`Self::select`]
/// for introspection.
///
/// [`SyntacticLayer`]: crate::syntactic::SyntacticLayer
pub struct SineIndex {
    /// Per-symbol generality `occ(s)` (how many axioms contain `s`) as the
    /// cache's own entries; everything else is its side.
    cache: EagerMap<SineCache>,
}

impl Default for SineIndex {
    fn default() -> Self {
        Self::new(&CacheConfig::default())
    }
}

impl std::fmt::Debug for SineIndex {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SineIndex")
            .field("axioms", &self.axiom_count())
            .finish()
    }
}

/// Counters for which code paths `SineIndex` took since the last
/// [`SineIndex::take_stats`] call. Used only by unit-test assertions.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct AddAxiomStats {
    /// Number of `add_axiom` calls.
    pub calls: usize,
    /// Number of full threshold-recompute calls (entry insertions / updates).
    pub recompute_calls: usize,
    /// Number of bulk additions (a large deferred batch, or `rebuild_from`).
    pub bulk_rebuilds: usize,
    /// Number of `remove_axiom` calls.
    pub removes: usize,
}

impl SineIndex {
    /// An empty index sharing `config`.
    pub(crate) fn new(config: &CacheConfig) -> Self {
        Self {
            cache: EagerMap::new(config, SineCache),
        }
    }

    /// The cache this index is stored in, for the reactor schedule and
    /// persistence.
    pub(crate) fn cache(&self) -> &EagerMap<SineCache> {
        &self.cache
    }

    fn occ(&self) -> &EntryCache<SymbolId, usize> {
        self.cache.entries()
    }

    fn side(&self) -> &SineSide {
        self.cache.side()
    }

    fn stats(&self) -> MutexGuard<'_, AddAxiomStats> {
        self.side().stats.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Take-and-reset the which-path counters.  Test-only.
    #[allow(dead_code)]
    pub(crate) fn take_stats(&self) -> AddAxiomStats {
        std::mem::take(&mut *self.stats())
    }

    /// Run `f` with deferred promotions folded in and no fold in progress.
    pub(crate) fn current<R>(&self, f: impl FnOnce(&Self) -> R) -> R {
        if self.has_pending() {
            let _folding = write(&self.side().gate);
            self.flush_pending();
        }
        let _reading = read(&self.side().gate);
        f(self)
    }

    /// The last tolerance factor used in a [`Self::select`] call, or
    /// `default_tolerance()` if no query has been run yet.
    #[inline]
    pub fn tolerance(&self) -> f32 {
        read(&self.side().state).tolerance
    }

    /// Record `tolerance` as the last one used.
    pub(crate) fn set_tolerance(&self, tolerance: f32) {
        write(&self.side().state).tolerance = tolerance.max(1.0);
    }

    /// Number of axioms currently tracked.
    #[inline]
    pub fn axiom_count(&self) -> usize {
        read(&self.side().state).axiom_count
    }

    /// The sids of every axiom currently tracked, ascending.  Reads every
    /// axiom record.
    pub(crate) fn axiom_sids(&self) -> Vec<SentenceId> {
        let mut v: Vec<SentenceId> = Vec::new();
        self.side().axioms.for_each(|(sid, entry)| {
            if entry.indexed {
                v.push(*sid);
            }
        });
        v.sort_unstable();
        v
    }

    /// Is `sid` currently tracked as an axiom in this index?
    #[inline]
    pub fn contains(&self, sid: SentenceId) -> bool {
        self.axiom(sid).is_some()
    }

    /// Generality of `s`: number of axioms in which it appears.  `0` for
    /// symbols absent from the axiom set.
    #[inline]
    pub fn generality(&self, s: SymbolId) -> usize {
        self.occ().get(&s).unwrap_or(0)
    }

    /// Every tracked axiom containing symbol `s`, with the axiom's cached
    /// g_min, in descending g_min order. Empty for unknown symbols.
    #[inline]
    pub(crate) fn axioms_of_symbol(&self, s: SymbolId) -> Triggers {
        self.side().triggers.get(&s).unwrap_or_default()
    }

    /// The symbol set of an indexed axiom. `None` if `sid` is not tracked.
    pub fn symbols_of_axiom(&self, sid: SentenceId) -> Option<HashSet<SymbolId>> {
        self.axiom(sid).map(|e| e.syms.into_iter().collect())
    }

    /// The entry of an indexed axiom.
    pub(in crate::syntactic::sine) fn axiom(&self, sid: SentenceId) -> Option<AxiomEntry> {
        self.side().axioms.get(&sid).filter(|e| e.indexed)
    }

    /// The axioms pinned to `owner`.
    pub(in crate::syntactic::sine) fn pinned_by(&self, owner: SymbolId) -> Arc<Vec<SentenceId>> {
        self.side().pinned.get(&owner).unwrap_or_default()
    }

    /// The higher-order axioms, ascending.
    pub(in crate::syntactic::sine) fn higher_order(&self) -> Vec<SentenceId> {
        let mut sids: Vec<SentenceId> = read(&self.side().state)
            .higher_order
            .iter()
            .copied()
            .collect();
        sids.sort_unstable();
        sids
    }

    /// The relations currently declared transitive.
    pub(crate) fn transitive(&self) -> HashSet<SymbolId> {
        read(&self.side().state).transitive.clone()
    }

    /// Pin `sid`: under pinned selection only `pin.owner` triggers the axiom,
    /// and it does so regardless of tolerance and generality.  Idempotent;
    /// re-pinning to a different owner moves the pin.
    pub(crate) fn pin(&self, sid: SentenceId, pin: Pin) {
        let old = self.side().axioms.get(&sid).and_then(|e| e.pin);
        if old == Some(pin) {
            return;
        }
        self.side().axioms.modify_entry(sid, |e| e.pin = Some(pin));
        match old {
            Some(old) if old.owner == pin.owner => return,
            Some(old) => self.drop_from_inverse(old.owner, sid),
            None => {}
        }
        self.side()
            .pinned
            .modify_entry(pin.owner, |v| Arc::make_mut(v).push(sid));
    }

    /// How `sid` is pinned, if it is.
    #[inline]
    pub(crate) fn pinned_of(&self, sid: SentenceId) -> Option<Pin> {
        self.side().axioms.get(&sid).and_then(|e| e.pin)
    }

    fn drop_from_inverse(&self, owner: SymbolId, sid: SentenceId) {
        if !self.side().pinned.contains_key(&owner) {
            return;
        }
        let mut emptied = false;
        self.side().pinned.modify_entry(owner, |v| {
            let v = Arc::make_mut(v);
            v.retain(|&a| a != sid);
            emptied = v.is_empty();
        });
        if emptied {
            self.side().pinned.evict_keys(&[owner]);
        }
    }

    /// Apply a change to the set of transitive relations and re-pin every
    /// indexed fact that mentions an affected relation: `pin_for` gives each
    /// sentence's pin under the updated set (`None` unpins it).
    pub(crate) fn update_transitive(
        &self,
        added: &[SymbolId],
        removed: &[SymbolId],
        pin_for: impl Fn(SentenceId, &HashSet<SymbolId>) -> Option<Pin>,
    ) {
        // Promotions still deferred are invisible to the trigger lists.
        self.flush_pending();
        let transitive = {
            let mut state = write(&self.side().state);
            for r in removed {
                state.transitive.remove(r);
            }
            state.transitive.extend(added.iter().copied());
            state.transitive.clone()
        };
        let mut affected: Vec<SentenceId> = added
            .iter()
            .chain(removed)
            .flat_map(|r| {
                let list = self.axioms_of_symbol(*r);
                list.iter().map(|&(_, sid)| sid).collect::<Vec<_>>()
            })
            .collect();
        affected.sort_unstable();
        affected.dedup();
        for sid in affected {
            match pin_for(sid, &transitive) {
                Some(pin) => self.pin(sid, pin),
                None => self.unpin(sid),
            }
        }
    }

    /// Mark `sid` as a higher-order axiom.  Idempotent.
    pub(crate) fn mark_higher_order(&self, sid: SentenceId) {
        write(&self.side().state).higher_order.insert(sid);
    }

    pub(crate) fn unpin(&self, sid: SentenceId) {
        let Some(entry) = self.side().axioms.get(&sid) else {
            return;
        };
        let Some(pin) = entry.pin else { return };
        if entry.indexed {
            self.side().axioms.modify_entry(sid, |e| e.pin = None);
        } else {
            self.side().axioms.evict_keys(&[sid]);
        }
        self.drop_from_inverse(pin.owner, sid);
    }

    // -- Per-symbol record helpers -------------------------------------------

    fn set_occ(&self, s: SymbolId, occ: usize) {
        if occ == 0 {
            self.occ().evict_keys(&[s]);
        } else {
            self.occ().update(s, occ);
        }
    }

    fn sta_insert(&self, s: SymbolId, g_min: usize, aid: SentenceId) {
        self.side().triggers.add_member(s, (g_min, aid));
    }

    fn sta_remove(&self, s: SymbolId, g_min: usize, aid: SentenceId) {
        self.side().triggers.drop_member(&s, &(g_min, aid));
    }

    fn sta_reposition(&self, s: SymbolId, old_g_min: usize, new_g_min: usize, aid: SentenceId) {
        self.sta_remove(s, old_g_min, aid);
        self.sta_insert(s, new_g_min, aid);
    }

    fn owns(&self, s: SymbolId, a: SentenceId) -> bool {
        self.side()
            .owned
            .get(&s)
            .is_some_and(|set| set.contains(&a))
    }

    fn own(&self, s: SymbolId, a: SentenceId) {
        self.side().owned.add_member(s, a);
    }

    fn disown(&self, s: SymbolId, a: SentenceId) {
        self.side().owned.drop_member(&s, &a);
    }

    /// The axioms `s` owns, ascending.
    fn owned_by(&self, s: SymbolId) -> Vec<SentenceId> {
        let mut owned: Vec<SentenceId> = self
            .side()
            .owned
            .get(&s)
            .map(|set| set.iter().copied().collect())
            .unwrap_or_default();
        owned.sort_unstable();
        owned
    }

    /// Start tracking `sid` with `syms`, keeping a pin registered earlier.
    fn track(&self, sid: SentenceId, syms: &[SymbolId], g_min: usize) {
        self.side().axioms.modify_entry(sid, |e| {
            e.syms = syms.to_vec();
            e.g_min = g_min;
            e.indexed = true;
        });
        write(&self.side().state).axiom_count += 1;
    }

    fn set_g_min(&self, sid: SentenceId, g_min: usize) {
        self.side().axioms.modify_entry(sid, |e| e.g_min = g_min);
    }

    // -- Mutation ------------------------------------------------------------

    /// Are there deferred promotions not yet folded into the index?
    #[inline]
    pub(crate) fn has_pending(&self) -> bool {
        !read(&self.side().state).pending.is_empty()
    }

    /// The batch size at or above which an axiom addition takes the bulk
    /// path instead of per-axiom incremental g_min updates.
    ///
    /// This is the single definition of the heuristic: the promotion reactor,
    /// [`Self::flush_pending`], and `sine_add_axioms` must all consult it, or a
    /// batch deferred by one is mis-sized by another.
    #[inline]
    pub(crate) fn bulk_threshold(&self) -> usize {
        (self.axiom_count() / 10).clamp(50, 500)
    }

    /// Defer axioms for indexing at the next [`Self::flush_pending`].
    ///
    /// Readers must go through a flushing accessor
    /// (`SyntacticLayer::sine_current`) to observe these.
    pub(crate) fn defer_axioms<I>(&self, pairs: I)
    where
        I: IntoIterator<Item = (SentenceId, HashSet<SymbolId>)>,
    {
        write(&self.side().state).pending.extend(pairs);
    }

    /// Fold any deferred promotions into the index.  No-op when nothing is
    /// pending.  Applies the same batch heuristic as the reactor: a large
    /// pending set takes the bulk path, a small one the incremental
    /// per-axiom path.  Either way only the entries of the symbols involved
    /// are read or written.
    pub(crate) fn flush_pending(&self) {
        let pending = std::mem::take(&mut write(&self.side().state).pending);
        if pending.is_empty() {
            return;
        }
        if pending.len() >= self.bulk_threshold() {
            self.stats().bulk_rebuilds += 1;
            self.add_bulk(pending);
        } else {
            for (sid, syms) in pending {
                self.add_axiom(sid, syms);
            }
        }
    }

    /// Incrementally register an axiom with pre-computed symbol set.
    ///
    /// Idempotent: re-adding an already-tracked sid is a no-op.
    /// Callers should use [`SyntacticLayer::sine_add_axiom`] instead,
    /// which handles symbol extraction from the store.
    ///
    /// [`SyntacticLayer::sine_add_axiom`]: crate::syntactic::SyntacticLayer
    pub(crate) fn add_axiom(&self, sid: SentenceId, syms: HashSet<SymbolId>) {
        self.stats().calls += 1;
        if self.contains(sid) {
            return;
        }
        let mut syms: Vec<SymbolId> = syms.into_iter().collect();
        syms.sort_unstable();
        self.track(sid, &syms, 0);
        if syms.is_empty() {
            return;
        }

        // The axioms a symbol owned before its count moved are the only
        // existing ones whose g_min can change.
        let mut stale: Vec<SentenceId> = syms.iter().flat_map(|&s| self.owned_by(s)).collect();
        stale.sort_unstable();
        stale.dedup();

        for &s in &syms {
            self.set_occ(s, self.generality(s) + 1);
        }
        for a in stale {
            self.update_entry_g_min(a);
        }

        self.place_entry(sid, &syms);
        self.stats().recompute_calls += 1;
    }

    /// Register many new axioms at once.  Equivalent to adding them one by
    /// one, but each trigger list involved is rewritten once instead of once
    /// per axiom, and only the entries of the batch's own symbols are touched.
    ///
    /// Among triggers with equal g_min, later arrivals precede earlier ones
    /// and anything added here precedes what the list already held.
    fn add_bulk(&self, pairs: Vec<(SentenceId, HashSet<SymbolId>)>) {
        let side = self.side();
        let mut fresh: Vec<(SentenceId, Vec<SymbolId>)> = Vec::new();
        let mut delta: HashMap<SymbolId, usize> = HashMap::new();
        let mut seen: HashSet<SentenceId> = HashSet::new();
        for (sid, syms) in pairs {
            if !seen.insert(sid) || self.contains(sid) {
                continue;
            }
            let mut syms: Vec<SymbolId> = syms.into_iter().collect();
            syms.sort_unstable();
            for &s in &syms {
                *delta.entry(s).or_insert(0) += 1;
            }
            fresh.push((sid, syms));
        }

        let mut bumped: Vec<SymbolId> = delta.keys().copied().collect();
        bumped.sort_unstable();
        let mut stale: Vec<SentenceId> = bumped.iter().flat_map(|&s| self.owned_by(s)).collect();
        stale.sort_unstable();
        stale.dedup();

        let mut occ: HashMap<SymbolId, usize> = HashMap::new();
        for &s in &bumped {
            let now = self.generality(s) + delta[&s];
            self.set_occ(s, now);
            occ.insert(s, now);
        }
        let mut occ_of = |s: SymbolId| *occ.entry(s).or_insert_with(|| self.generality(s));

        let mut dropped: HashMap<SymbolId, Vec<(usize, SentenceId)>> = HashMap::new();
        let mut added: HashMap<SymbolId, Vec<(usize, SentenceId)>> = HashMap::new();
        let mut gained: HashMap<SymbolId, Vec<SentenceId>> = HashMap::new();
        let mut lost: HashMap<SymbolId, Vec<SentenceId>> = HashMap::new();

        for a in stale {
            let Some(entry) = self.axiom(a) else { continue };
            let old = entry.g_min;
            let new = entry.syms.iter().map(|&s| occ_of(s)).min().unwrap_or(0);
            if new != old {
                self.set_g_min(a, new);
            }
            for &s in &entry.syms {
                let now = occ_of(s);
                if new != old {
                    dropped.entry(s).or_default().push((old, a));
                    added.entry(s).or_default().push((new, a));
                }
                let before = now - delta.get(&s).copied().unwrap_or(0);
                match (before == old, now == new) {
                    (false, true) => gained.entry(s).or_default().push(a),
                    (true, false) => lost.entry(s).or_default().push(a),
                    _ => {}
                }
            }
        }

        for (sid, syms) in &fresh {
            let g_min = syms.iter().map(|&s| occ_of(s)).min().unwrap_or(0);
            self.track(*sid, syms, g_min);
            for &s in syms {
                added.entry(s).or_default().push((g_min, *sid));
                if occ_of(s) == g_min {
                    gained.entry(s).or_default().push(*sid);
                }
            }
        }

        for (s, mut arrivals) in added {
            // Later arrivals go ahead of earlier ones with the same g_min.
            arrivals.reverse();
            arrivals.sort_by_key(|&(g_min, _)| std::cmp::Reverse(g_min));
            let change = Delta {
                removed: Arc::new(dropped.remove(&s).unwrap_or_default()),
                added: Arc::new(arrivals),
            };
            side.triggers.amend(s, &change);
        }
        for (s, sids) in lost {
            for a in sids {
                self.disown(s, a);
            }
        }
        for (s, sids) in gained {
            let change = Delta {
                removed: Arc::default(),
                added: Arc::new(sids.into_iter().collect()),
            };
            side.owned.amend(s, &change);
        }
    }

    /// Remove `sid` from the index.  Idempotent.
    pub(crate) fn remove_axiom(&self, sid: SentenceId) {
        self.stats().removes += 1;
        // A retraction can race a deferred promotion, so drop sid from the
        // pending queue as well as the live index.
        {
            let mut state = write(&self.side().state);
            if !state.pending.is_empty() {
                state.pending.retain(|(p, _)| *p != sid);
            }
            state.higher_order.remove(&sid);
        }
        self.unpin(sid);
        let Some(entry) = self.axiom(sid) else {
            return;
        };
        self.side().axioms.evict_keys(&[sid]);
        {
            let mut state = write(&self.side().state);
            state.axiom_count = state.axiom_count.saturating_sub(1);
        }

        for &s in &entry.syms {
            if entry.g_min > 0 {
                self.sta_remove(s, entry.g_min, sid);
            }
            self.disown(s, sid);
        }

        // With `occ(s)` one lower, the axioms `s` owned get a lower g_min and
        // the ones whose g_min equals the new count become co-owned by `s`;
        // no other axiom containing `s` is affected.
        let mut to_update: Vec<SentenceId> = Vec::new();
        for &s in &entry.syms {
            let now = self.generality(s).saturating_sub(1);
            to_update.extend(self.owned_by(s));
            if now > 0 {
                let list = self.axioms_of_symbol(s);
                let lo = list.partition_point(|&(gm, _)| gm > now);
                let hi = list.partition_point(|&(gm, _)| gm >= now);
                to_update.extend(list[lo..hi].iter().map(|&(_, a)| a));
            }
            self.set_occ(s, now);
        }
        to_update.sort_unstable();
        to_update.dedup();

        for a in to_update {
            self.update_entry_g_min(a);
            self.stats().recompute_calls += 1;
        }
    }

    /// Bulk-remove sids.  Delegates to [`Self::remove_axiom`] in a loop.
    #[allow(dead_code)]
    pub(crate) fn remove_axioms<I>(&self, sids: I)
    where
        I: IntoIterator<Item = SentenceId>,
    {
        for sid in sids {
            self.remove_axiom(sid);
        }
    }

    /// Clear the index and rebuild from pre-computed `(SentenceId, symbols)`
    /// pairs.  Pins survive for the axioms the rebuilt index still tracks.
    ///
    /// The tie-break among axioms sharing a symbol's g_min follows the order
    /// of `pairs`, and the given-clause search order ultimately depends on
    /// it: callers pass a content-determined order (sorted sids) when
    /// reproducibility matters.
    pub(crate) fn rebuild_from<I>(&self, pairs: I)
    where
        I: IntoIterator<Item = (SentenceId, HashSet<SymbolId>)>,
    {
        self.stats().bulk_rebuilds += 1;
        let side = self.side();
        let mut pins: Vec<(SentenceId, Pin)> = Vec::new();
        side.axioms.for_each(|(sid, entry)| {
            if let Some(pin) = entry.pin {
                pins.push((*sid, pin));
            }
        });
        pins.sort_unstable_by_key(|&(sid, pin)| (sid, pin.owner));

        // The index becomes exactly `pairs`; deferred promotions from before
        // the rebuild must not resurface.
        {
            let mut state = write(&side.state);
            state.pending.clear();
            state.axiom_count = 0;
        }
        self.occ().clear();
        side.axioms.clear();
        side.triggers.clear();
        side.owned.clear();
        side.pinned.clear();

        self.add_bulk(pairs.into_iter().collect());

        for (sid, pin) in pins {
            if self.contains(sid) {
                self.pin(sid, pin);
            }
        }
        let higher_order = self.higher_order();
        let kept: HashSet<SentenceId> = higher_order
            .into_iter()
            .filter(|&sid| self.contains(sid))
            .collect();
        write(&side.state).higher_order = kept;

        crate::emit_event!(crate::progress::ProgressEvent::Log {
            level: crate::progress::LogLevel::Debug,
            target: "sigmakee_rs_core::sine",
            message: format!("SineIndex::rebuild_from: {} axioms", self.axiom_count()),
        });
    }

    /// Drop all state.
    #[allow(dead_code)]
    pub(crate) fn clear(&self) {
        let side = self.side();
        self.occ().clear();
        side.axioms.clear();
        side.triggers.clear();
        side.owned.clear();
        side.pinned.clear();
        let mut state = write(&side.state);
        state.axiom_count = 0;
        state.higher_order.clear();
        state.transitive.clear();
    }

    // -- Internal helpers ----------------------------------------------------

    /// Give the tracked axiom `sid` its trigger entries.
    fn place_entry(&self, sid: SentenceId, syms: &[SymbolId]) {
        let g_min = syms.iter().map(|&s| self.generality(s)).min().unwrap_or(0);
        if g_min == 0 {
            return;
        }
        self.set_g_min(sid, g_min);
        for &s in syms {
            self.sta_insert(s, g_min, sid);
            if self.generality(s) == g_min {
                self.own(s, sid);
            }
        }
    }

    fn update_entry_g_min(&self, a: SentenceId) {
        let Some(entry) = self.axiom(a) else {
            return;
        };
        if entry.syms.is_empty() {
            return;
        }

        let new_g_min = entry
            .syms
            .iter()
            .map(|&s| self.generality(s))
            .min()
            .unwrap_or(0);
        let old_g_min = entry.g_min;

        if new_g_min == 0 {
            if old_g_min > 0 {
                for &s in &entry.syms {
                    self.sta_remove(s, old_g_min, a);
                    self.disown(s, a);
                }
                self.set_g_min(a, 0);
            }
            return;
        }

        if new_g_min != old_g_min {
            self.set_g_min(a, new_g_min);
            for &s in &entry.syms {
                if old_g_min > 0 {
                    self.sta_reposition(s, old_g_min, new_g_min, a);
                } else {
                    self.sta_insert(s, new_g_min, a);
                }
            }
        }

        for &s in &entry.syms {
            let should_own = self.generality(s) == new_g_min;
            match (self.owns(s, a), should_own) {
                (false, true) => self.own(s, a),
                (true, false) => self.disown(s, a),
                _ => {}
            }
        }
    }
}

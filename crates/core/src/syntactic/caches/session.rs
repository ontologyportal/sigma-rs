//! `syntactic::sessions` — per-session sentence membership and axiom status.
//!
//! A *session* is an ingest tag (a file name, `__query(N)__`, ...). This cache maps
//! each session to the root sentences it produced and whether it has been
//! axiomatized.
//!
//!   * **membership** is written imperatively by the sentence build path
//!     (`register`, through a shared `&`).
//!   * **axiom status** is event-driven. `SessionAxiomatized` promotes a
//!     session's members: each newly-promoted sid (not already in the cache-wide
//!     `promoted` map) is emitted as `AxiomsPromoted`, consumed by the
//!     `axiom_index` and `sine` reactors. `SessionRetracted` drops a
//!     non-axiomatic session wholesale; `RootRemoved` clears an individual sid
//!     from every session's membership and the `promoted` map, dropping emptied
//!     sessions.
//!
//! A root is an *axiom* iff it is in the `promoted` map. New sentences are
//! transient until their session is axiomatized.

use std::collections::HashSet;

use dashmap::mapref::entry::Entry;
use dashmap::DashMap;
use serde::{Deserialize, Serialize};

use crate::cache::events::{Event, EventKind};
use crate::cache::{EagerMap, EagerMapBehavior, EntryCache};
use crate::syntactic::SyntacticLayer;
use crate::types::{SentenceId, Symbol};

/// A session identifier: the content hash of the (unique) session name.
pub(crate) type SessionId = u64;

/// Hash a session name to its [`SessionId`].
pub(crate) fn session_id(name: &str) -> SessionId {
    Symbol::hash_name(name)
}

/// Per-session record: the roots it produced and whether it is axiomatized.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub(crate) struct SessionEntry {
    /// Root sentence ids this session produced or references.
    pub sentences: HashSet<SentenceId>,
    /// `true` once the session has been promoted to axioms. Sticky: a session
    /// never un-axiomatizes (individual axioms still retract via `RootRemoved`).
    pub axiomatized: bool,
}

/// The sessions an axiom was promoted from.  Never empty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Promoters {
    /// The usual case: one session.
    One(SessionId),
    /// Two or more sessions, in the order they promoted.
    Many(Box<[SessionId]>),
}

impl Promoters {
    fn ids(&self) -> &[SessionId] {
        match self {
            Self::One(id) => std::slice::from_ref(id),
            Self::Many(ids) => ids,
        }
    }

    /// Record `id` as a promoter.  Idempotent.
    fn add(&mut self, id: SessionId) {
        if !self.ids().contains(&id) {
            let mut ids = self.ids().to_vec();
            ids.push(id);
            *self = Self::Many(ids.into_boxed_slice());
        }
    }

    /// Forget `id` as a promoter.  `false` when no promoter would remain, in
    /// which case `self` is left as it was and must be discarded.
    fn remove(&mut self, id: SessionId) -> bool {
        let rest: Vec<SessionId> = self.ids().iter().copied().filter(|&p| p != id).collect();
        match rest.as_slice() {
            [] => return false,
            [only] => *self = Self::One(*only),
            _ => *self = Self::Many(rest.into_boxed_slice()),
        }
        true
    }
}

/// Cache-wide companion state.
#[derive(Debug, Default)]
pub(crate) struct SessionSide {
    /// Every sid currently promoted to an axiom, with the session(s) it was
    /// promoted from.  A sentence shared across sessions promotes at most
    /// once.  Cleared per-sid on `RootRemoved`.
    promoted: DashMap<SentenceId, Promoters>,
    /// Negative overlay: per session (by [`SessionId`]), the axiom sids a staged
    /// file update would remove. The axiom stays globally live but is hidden from
    /// this session's scoped view, provided no *other* session promoted it (see
    /// `tombstone_active`). Cleared on accept/reject, same-session re-assert, the
    /// sid's `RootRemoved`, and session retract.
    tombstones: DashMap<SessionId, HashSet<SentenceId>>,
}

impl SessionSide {
    /// Record that session `s` (by id) would remove axiom `sid`.
    fn add_tombstone(&self, s: SessionId, sid: SentenceId) {
        self.tombstones.entry(s).or_default().insert(sid);
    }

    /// Drop `sid` from session `s`'s tombstones (re-asserted / committed / kept).
    fn untombstone(&self, s: SessionId, sid: SentenceId) {
        let empty = match self.tombstones.get_mut(&s) {
            Some(mut set) => {
                set.remove(&sid);
                set.is_empty()
            }
            None => false,
        };
        if empty {
            self.tombstones.remove(&s);
        }
    }

    /// Drop `sid` from every session's tombstones (the formula is truly gone).
    fn untombstone_everywhere(&self, sid: SentenceId) {
        self.tombstones.iter_mut().for_each(|mut e| {
            e.remove(&sid);
        });
        self.tombstones.retain(|_, set| !set.is_empty());
    }

    /// Take and clear session `s`'s tombstones (accept/reject consume them).
    fn take_tombstones(&self, s: SessionId) -> Vec<SentenceId> {
        self.tombstones
            .remove(&s)
            .map(|(_, set)| set.into_iter().collect())
            .unwrap_or_default()
    }

    /// Session `s`'s tombstoned sids (without clearing).
    fn tombstoned_sids(&self, s: SessionId) -> Vec<SentenceId> {
        self.tombstones
            .get(&s)
            .map(|set| set.iter().copied().collect())
            .unwrap_or_default()
    }

    /// Whether session `s`'s tombstone of `sid` is **active** (would actually
    /// take effect): no session other than `s` promoted `sid`, so committing the
    /// removal would truly drop it from Base.
    fn tombstone_active(&self, s: SessionId, sid: SentenceId) -> bool {
        match self.promoted.get(&sid) {
            Some(promoters) => promoters.ids().iter().all(|&p| p == s),
            None => true,
        }
    }
}

/// Behavior for the `syntactic::sessions` store.
#[derive(Debug, Default)]
pub(crate) struct SessionCache;

impl EagerMapBehavior for SessionCache {
    type Parent = SyntacticLayer;
    type Key = String;
    type Value = SessionEntry;
    type Side = SessionSide;
    type SideSnapshot = Vec<(SentenceId, Promoters)>;

    const NAME: &'static str = "syntactic::sessions";

    fn consumes(&self) -> &'static [EventKind] {
        &[
            EventKind::SessionAxiomatized,
            EventKind::SessionRetracted,
            EventKind::RootRemoved,
        ]
    }

    fn produces(&self) -> &'static [EventKind] {
        &[EventKind::AxiomsPromoted, EventKind::AxiomsRetracted]
    }

    fn snapshot_side(&self, side: &SessionSide) -> Vec<(SentenceId, Promoters)> {
        side.promoted
            .iter()
            .map(|r| (*r.key(), r.value().clone()))
            .collect()
    }

    fn restore_side(&self, side: &SessionSide, snap: Vec<(SentenceId, Promoters)>) {
        for (sid, promoters) in snap {
            side.promoted.insert(sid, promoters);
        }
    }

    fn react(
        &self,
        _parent: &SyntacticLayer,
        events: &[&Event],
        store: &EntryCache<String, SessionEntry>,
        side: &SessionSide,
    ) -> Vec<Event> {
        let mut out = Vec::new();
        let mut retracted = Vec::new();
        for e in events {
            match e {
                // ── Promotion ────────────────────────────────────────────────
                Event::SessionAxiomatized { session } => {
                    // No entry ⇒ nothing to promote. Don't `modify_entry` an
                    // absent key — it `or_default`s a phantom empty session.
                    let Some(entry) = store.get(session) else {
                        continue;
                    };
                    // Sorted (not the `HashSet`'s RandomState order): this list
                    // becomes the `AxiomsPromoted` event's `sids`, which drives
                    // both the SInE index's axiom-registration order (tie-break
                    // among same-g_min entries in `sym_to_axioms`) and the
                    // axiom-occurrence index — both must be a pure function of
                    // KB content for the native prover's search to be
                    // reproducible.  SentenceIds are content hashes, so sorting
                    // gives a stable, KB-content-determined order.
                    let mut promoted_now: Vec<SentenceId> =
                        entry.sentences.iter().copied().collect();
                    promoted_now.sort_unstable();
                    let id = session_id(session);
                    let mut newly: Vec<SentenceId> = Vec::new();
                    for &sid in &promoted_now {
                        match side.promoted.entry(sid) {
                            Entry::Occupied(mut promoters) => promoters.get_mut().add(id),
                            Entry::Vacant(slot) => {
                                slot.insert(Promoters::One(id));
                                newly.push(sid);
                            }
                        }
                    }
                    store.modify_entry(session.clone(), |entry| {
                        entry.axiomatized = true;
                        entry.sentences.clear();
                    });
                    if !newly.is_empty() {
                        out.push(Event::AxiomsPromoted { sids: newly });
                    }
                }

                // ── Wholesale session retraction ─────────────────────────────
                // An axiomatic session must not be dropped wholesale; its axioms
                // only retract individually.
                Event::SessionRetracted { session } => {
                    side.tombstones.remove(&session_id(session));
                    let is_axiom_session = store.get(session).is_some_and(|e| e.axiomatized);
                    if !is_axiom_session {
                        store.evict_keys(std::slice::from_ref(session));
                    }
                }

                // ── Individual retraction ────────────────────────────────────
                Event::RootRemoved { sid, .. } => {
                    if side.promoted.remove(sid).is_some() {
                        retracted.push(*sid);
                    }
                    side.untombstone_everywhere(*sid);
                    let containing: Vec<String> = {
                        let mut v = Vec::new();
                        store.for_each(|(name, entry)| {
                            if entry.sentences.contains(sid) {
                                v.push(name.clone());
                            }
                        });
                        v
                    };
                    for name in containing {
                        store.modify_entry(name.clone(), |entry| {
                            entry.sentences.remove(sid);
                        });
                        // An axiomatized session stays: its entry is what names
                        // it as a promoter.
                        if store
                            .get(&name)
                            .is_some_and(|e| e.sentences.is_empty() && !e.axiomatized)
                        {
                            store.evict_keys(&[name]);
                        }
                    }
                }

                _ => {}
            }
        }
        if !retracted.is_empty() {
            out.push(Event::AxiomsRetracted { sids: retracted });
        }
        out
    }
}

impl EagerMap<SessionCache> {
    /// Record that `session` produced root `sid`.
    ///
    /// Returns `true` iff `session` did not previously reference `sid` — i.e.
    /// this call newly associates the content-addressed root with the session.
    pub(crate) fn register(&self, session: &str, sid: SentenceId) -> bool {
        let mut newly = false;
        self.entries().modify_entry(session.to_string(), |entry| {
            newly = entry.sentences.insert(sid);
        });
        newly
    }

    /// Forget that `session` references root `sid`, dropping the session once
    /// it holds nothing and was never promoted (as a root's removal does).
    /// Returns `true` iff it did reference it.
    pub(crate) fn unregister(&self, session: &str, sid: SentenceId) -> bool {
        let key = session.to_string();
        let Some(entry) = self.entries().get(&key) else {
            return false;
        };
        if !entry.sentences.contains(&sid) {
            return false;
        }
        if entry.sentences.len() == 1 && !entry.axiomatized {
            self.entries().evict_keys(&[key]);
        } else {
            self.entries().modify_entry(key, |entry| {
                entry.sentences.remove(&sid);
            });
        }
        true
    }

    /// The root sids recorded for `session` (empty if the session is unknown).
    ///
    /// Sorted (not the `HashSet`'s RandomState order): the native prover
    /// registers these sids as SUPPORT clauses in this exact order
    /// (`add_support_root`, via `prove.rs`'s `session_sids`), so an unsorted
    /// return would make the given-clause search depend on process-local
    /// hash seeding instead of KB content. SentenceIds are content hashes,
    /// so sorting gives a stable, KB-content-determined order.
    pub(crate) fn session_sentences(&self, session: &str) -> Vec<SentenceId> {
        let mut v: Vec<SentenceId> = self
            .entries()
            .get(&session.to_string())
            .map(|e| e.sentences.iter().copied().collect())
            .unwrap_or_default();
        v.sort_unstable();
        v
    }

    /// The root sids of the (unique) session whose name hashes to `sid`.
    ///
    /// Empty for an unknown id.
    pub(crate) fn session_sentences_by_id(&self, sid: SessionId) -> HashSet<SentenceId> {
        let mut out = HashSet::new();
        self.entries().for_each(|(name, entry)| {
            if session_id(name) == sid {
                out.extend(entry.sentences.iter().copied());
            }
        });
        out
    }

    /// The sessions (by [`SessionId`]) that reference root `sid`.
    ///
    /// Empty for an unknown or axiom-only sid.
    pub(crate) fn sessions_of(&self, sid: SentenceId) -> Vec<SessionId> {
        let mut out = Vec::new();
        self.entries().for_each(|(name, entry)| {
            if entry.sentences.contains(&sid) {
                out.push(session_id(name));
            }
        });
        out
    }

    /// Whether `session` is among the sessions `sid` was promoted from.
    pub(crate) fn promoted_by(&self, sid: SentenceId, session: &str) -> bool {
        self.side()
            .promoted
            .get(&sid)
            .is_some_and(|p| p.ids().contains(&session_id(session)))
    }

    /// `true` if `sid` is currently a promoted axiom; otherwise it is a transient
    /// assertion.
    pub(crate) fn is_axiom(&self, sid: SentenceId) -> bool {
        self.side().promoted.contains_key(&sid)
    }

    // -- Tombstones (scoped staged removals) — keyed by `SessionId` -----------

    /// Record that session `s` (by id) would remove axiom `sid`.
    pub(crate) fn add_tombstone(&self, s: SessionId, sid: SentenceId) {
        self.side().add_tombstone(s, sid);
    }

    /// Clear `sid` from session `s`'s tombstones (re-asserted in the same session).
    pub(crate) fn untombstone(&self, s: SessionId, sid: SentenceId) {
        self.side().untombstone(s, sid);
    }

    /// Take and clear session `s`'s tombstones (accept/reject).
    pub(crate) fn take_tombstones(&self, s: SessionId) -> Vec<SentenceId> {
        self.side().take_tombstones(s)
    }

    /// Whether session `s` has any tombstone (→ its scoped view is "active" even
    /// with no additive overlay).
    pub(crate) fn has_tombstones(&self, s: SessionId) -> bool {
        self.side()
            .tombstones
            .get(&s)
            .is_some_and(|set| !set.is_empty())
    }

    /// The sids session `s` actively hides (tombstoned AND the removal would
    /// take effect — no other session promoted them).
    pub(crate) fn active_tombstones(&self, s: SessionId) -> Vec<SentenceId> {
        let side = self.side();
        side.tombstoned_sids(s)
            .into_iter()
            .filter(|sid| side.tombstone_active(s, *sid))
            .collect()
    }

    /// Demote `sid` for promoting-session `name`: drop it from the axiom's
    /// provenance. Returns `true` if no promoter remains, in which case it
    /// ceases to be a Base axiom.
    pub(crate) fn demote(&self, name: &str, sid: SentenceId) -> bool {
        match self.side().promoted.entry(sid) {
            Entry::Occupied(mut promoters) => {
                if promoters.get_mut().remove(session_id(name)) {
                    return false;
                }
                promoters.remove();
                true
            }
            Entry::Vacant(_) => true,
        }
    }

    /// The session(s) an axiom was promoted from (lineage), by name and
    /// sorted. Empty for a non-axiom or unknown sid.
    pub(crate) fn provenance_of(&self, sid: SentenceId) -> Vec<String> {
        let Some(promoters) = self.side().promoted.get(&sid).map(|p| p.value().clone()) else {
            return Vec::new();
        };
        let mut names = Vec::new();
        self.entries().for_each(|(name, _)| {
            if promoters.ids().contains(&session_id(name)) {
                names.push(name.clone());
            }
        });
        names.sort_unstable();
        names
    }
}

impl SyntacticLayer {
    /// `true` if `sid` is an axiom (see [`EagerMap::<SessionCache>::is_axiom`]).
    #[allow(dead_code)]
    pub(crate) fn is_axiom(&self, sid: SentenceId) -> bool {
        self.sessions.is_axiom(sid)
    }

    /// The sessions (by [`SessionId`]) that reference root `sid`.
    #[allow(dead_code)]
    pub(crate) fn sessions_of(&self, sid: SentenceId) -> Vec<SessionId> {
        self.sessions.sessions_of(sid)
    }

    /// The session(s) an axiom was promoted from (lineage); see
    /// [`EagerMap::<SessionCache>::provenance_of`].
    #[allow(dead_code)]
    pub(crate) fn axiom_provenance(&self, sid: SentenceId) -> Vec<String> {
        self.sessions.provenance_of(sid)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn removing_an_axiom_reports_its_retraction() {
        use crate::layer::Layer;
        let mut layer = SyntacticLayer::default();
        layer.load_kif("(subclass Dog Animal)", "a");
        layer.load_kif_assert("(instance Rex Dog)", "t");
        let told = layer.sessions.session_sentences("t")[0];
        let axiom = *layer
            .root_sids()
            .iter()
            .find(|&&sid| layer.is_axiom(sid))
            .unwrap();
        let removed = |sid| Event::RootRemoved {
            sid,
            sentences: vec![(*layer.sentence(sid).unwrap()).clone()],
        };
        let retracted = |outcome: crate::cache::router::RouteOutcome| -> Vec<SentenceId> {
            outcome
                .emitted
                .into_iter()
                .flat_map(|e| match e {
                    Event::AxiomsRetracted { sids } => sids,
                    _ => Vec::new(),
                })
                .collect()
        };

        assert!(retracted(layer.cascade(vec![removed(told)])).is_empty());
        assert_eq!(retracted(layer.cascade(vec![removed(axiom)])), [axiom]);
    }

    #[test]
    fn promoters_stay_two_words() {
        assert_eq!(std::mem::size_of::<Promoters>(), 16);
    }

    #[test]
    fn promoters_add_and_remove() {
        let mut p = Promoters::One(1);
        p.add(1);
        assert_eq!(p, Promoters::One(1));
        p.add(2);
        p.add(3);
        p.add(2);
        assert_eq!(p.ids(), &[1, 2, 3]);

        assert!(p.remove(9), "an unknown session changes nothing");
        assert_eq!(p.ids(), &[1, 2, 3]);
        assert!(p.remove(2));
        assert!(p.remove(1));
        assert_eq!(p, Promoters::One(3));
        assert!(!p.remove(3), "the last promoter cannot be removed in place");
        assert_eq!(p, Promoters::One(3));
    }
}

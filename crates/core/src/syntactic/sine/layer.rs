//! `SyntacticLayer` integration for SInE: symbol extraction, forwarding to the
//! index, and the public selection entry points.

use std::collections::HashSet;

use crate::types::{Element, SentenceId, SymbolId};

use super::super::SyntacticLayer;
use super::select::Budget;
use super::Pin;

// -- SyntacticLayer wrapper methods ------------------------------------------

impl SyntacticLayer {
    /// Read the SInE index with any deferred promotions folded in first.
    ///
    /// Every selection / introspection read goes through here to observe
    /// deferred promotions; a cheap no-op when nothing is pending.
    pub(crate) fn sine_current<R>(&self, f: impl FnOnce(&super::SineIndex) -> R) -> R {
        self.sine.current(f)
    }

    /// How `sid` is pinned under pinned selection, given the relations
    /// currently declared transitive: the owner named by its head's entry in
    /// the always-pinned groups ([`TAXONOMY_PINS`], [`SIGNATURE_PINS`]), or
    /// the owning argument of a fact of a transitive relation.  `None` for
    /// every other sentence, and for pinned heads whose owner argument is not
    /// a plain symbol.
    pub(crate) fn pin_for(&self, sid: SentenceId, transitive: &HashSet<SymbolId>) -> Option<Pin> {
        use super::pins::{
            always_pinned_by_head, owner_at, TRANSITIVE_PIN_DEPTH_EXEMPT, TRANSITIVE_PIN_OWNER_ARG,
        };
        let sentence = self.sentence(sid)?;
        let Some(Element::Symbol(head)) = sentence.elements.first() else {
            return None;
        };
        if let Some(relation) = always_pinned_by_head().get(&head.id()) {
            return relation.owner_of(&sentence).map(|owner| Pin {
                owner,
                depth_exempt: relation.depth_exempt,
            });
        }
        if !transitive.contains(&head.id()) {
            return None;
        }
        owner_at(&sentence, TRANSITIVE_PIN_OWNER_ARG).map(|owner| Pin {
            owner,
            depth_exempt: TRANSITIVE_PIN_DEPTH_EXEMPT,
        })
    }

    /// [`Self::pin_for`] under the index's current set of transitive
    /// relations.  Not for use inside a `sine` update closure.
    pub(crate) fn pinned_of(&self, sid: SentenceId) -> Option<Pin> {
        self.pin_for(sid, &self.sine.transitive())
    }

    /// Add `sid` to the SInE index and register its symbols in
    /// `Symbol.all_sentences`. Both updates happen atomically from the
    /// caller's perspective. Idempotent.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn sine_add_axiom(&mut self, sid: SentenceId) {
        if !self.has_sentence(sid) {
            return;
        }
        let syms = self.sentence_symbols(sid);
        for &s in &syms {
            self.axiom_index.entries().add_member(s, sid);
        }
        let pin = self.pinned_of(sid);
        let higher_order = self.sentence_has_variable_head(sid);
        self.sine.add_axiom(sid, syms);
        if let Some(pin) = pin {
            self.sine.pin(sid, pin);
        }
        if higher_order {
            self.sine.mark_higher_order(sid);
        }
    }

    /// Remove `sid` from the SInE index and unregister its symbols from
    /// `Symbol.all_sentences`. Both updates happen atomically. Idempotent.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn sine_remove_axiom(&mut self, sid: SentenceId) {
        // Sentence body must still be intact for symbol extraction.
        let syms = self.sentence_symbols(sid);
        for &s in &syms {
            self.axiom_index.entries().drop_member(&s, &sid);
        }
        self.sine.remove_axiom(sid);
    }

    /// Bulk-add many axioms, choosing between incremental and bulk-rebuild
    /// paths based on the batch size relative to the current index size.
    ///
    /// When the batch is a non-trivial fraction of the final axiom count the
    /// incremental path goes quadratic; a from-scratch rebuild is
    /// O(N · avg_syms).  Heuristic: if batch ≥ `max(current/10, 50)`
    /// (clamped to 500), do a bulk rebuild.
    #[cfg_attr(not(test), allow(dead_code))]
    pub(crate) fn sine_add_axioms<I>(&mut self, sids: I)
    where
        I: IntoIterator<Item = SentenceId>,
    {
        let sids: Vec<SentenceId> = sids.into_iter().collect();
        if sids.is_empty() {
            return;
        }

        // The size heuristic and the `axiom_sids` collection below must see the
        // full index, so fold in any deferred promotions first.
        self.sine.flush_pending();
        if sids.len() >= self.sine.bulk_threshold() {
            let mut all: Vec<SentenceId> = self.sine.axiom_sids();
            all.extend(sids.iter().copied());
            self.sine_rebuild_from(all);
        } else {
            for sid in sids {
                self.sine_add_axiom(sid);
            }
        }
    }

    /// Rebuild the SInE index from scratch using the given axiom sid list.
    ///
    /// Also registers any sids that are not yet in `Symbol.all_sentences`.
    /// Safe to call with a mix of existing and new sids — `HashSet::insert`
    /// is idempotent.
    fn sine_rebuild_from<I>(&mut self, sids: I)
    where
        I: IntoIterator<Item = SentenceId>,
    {
        let pairs: Vec<(SentenceId, HashSet<SymbolId>)> = {
            // Collect unique sids first to avoid duplicate symbol extraction.
            let mut seen = HashSet::new();
            sids.into_iter()
                .filter(|sid| seen.insert(*sid) && self.has_sentence(*sid))
                .map(|sid| (sid, self.sentence_symbols(sid)))
                .collect()
        };
        // Keep the axiom-occurrence index in sync for every sid in this rebuild.
        for (sid, syms) in &pairs {
            for &s in syms {
                self.axiom_index.entries().add_member(s, *sid);
            }
        }
        let transitive = self.sine.transitive();
        let pins: Vec<(SentenceId, Pin)> = pairs
            .iter()
            .filter_map(|(sid, _)| self.pin_for(*sid, &transitive).map(|p| (*sid, p)))
            .collect();
        let higher_order: Vec<SentenceId> = pairs
            .iter()
            .map(|(sid, _)| *sid)
            .filter(|sid| self.sentence_has_variable_head(*sid))
            .collect();
        self.sine.rebuild_from(pairs);
        for (sid, pin) in pins {
            self.sine.pin(sid, pin);
        }
        for sid in higher_order {
            self.sine.mark_higher_order(sid);
        }
    }

    /// Rebuild the SInE index from scratch over all current root sentences.
    #[allow(dead_code)]
    pub(crate) fn sine_rebuild(&mut self) {
        let sids: Vec<SentenceId> = self.root_sids();
        self.sine_rebuild_from(sids);
    }

    /// Run SInE axiom selection: BFS from `seed_syms`, returning every
    /// triggered axiom SentenceId.  Returns an empty set when the SInE
    /// index is disabled.
    ///
    /// Records `tolerance` in [`SineIndex::tolerance`] so that
    /// [`KnowledgeBase::sine_tolerance`] reflects the last-used value.
    /// `pinned` enables pinned-owner selection (see `SineParams::pinned_ownership`).
    pub fn select_axioms(
        &self,
        seed_syms: &HashSet<SymbolId>,
        tolerance: f32,
        depth_limit: Option<usize>,
        pinned: bool,
    ) -> HashSet<SentenceId> {
        let result = self.sine_current(|idx| idx.select(seed_syms, tolerance, depth_limit, pinned));
        self.sine.set_tolerance(tolerance);
        result
    }

    /// Auto-tolerance SInE selection: pick the largest tolerance whose
    /// selected set stays within `budget` (see
    /// [`SineIndex::select_within_budget`]) and return the selected sids.
    ///
    /// Records the chosen tolerance in [`SineIndex::tolerance`] so that
    /// [`KnowledgeBase::sine_tolerance`] reflects the value actually used.
    /// Returns an empty set when the SInE index is disabled.
    pub(crate) fn select_axioms_within_budget(
        &self,
        seed_syms: &HashSet<SymbolId>,
        budget: Budget<'_>,
        depth_limit: Option<usize>,
        pinned: bool,
    ) -> (f32, HashSet<SentenceId>) {
        let (chosen_t, result) = self.sine_current(|idx| {
            idx.select_within_budget_by(seed_syms, budget, depth_limit, pinned)
        });
        self.sine.set_tolerance(chosen_t);
        (chosen_t, result)
    }

    /// Whether `sid` is headed by a bookkeeping predicate the prover input is
    /// stripped of (see [`Self::filter_excluded_heads`]).
    pub(crate) fn has_excluded_head(&self, sid: SentenceId) -> bool {
        let Some(sentence) = self.sentence(sid) else {
            return false;
        };
        match sentence.elements.first() {
            Some(Element::Symbol(sym)) => {
                crate::semantics::consts::excluded_heads_set().contains(&*sym.name())
            }
            _ => false,
        }
    }
}

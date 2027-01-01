//! Semantic-layer query helpers: taxonomy walks, scope resolution, and scoped
//! sentence lookups.

use std::collections::HashSet;

use super::taxonomy::TaxDirection;
use super::types::{RelationRange, Scope, Scoped};
use crate::types::SentenceId;
use crate::Element;
use crate::{types::TaxRelation, SymbolId};

use super::SemanticLayer;

impl SemanticLayer {
    /// Check if a given symbol has an ancestor with a given name (`Base` scope).
    pub(crate) fn has_ancestor_by_name(&self, sym: SymbolId, ancestor: &str) -> bool {
        self.has_ancestor_by_name_scoped(sym, ancestor, Scope::Base)
    }

    /// [`Self::has_ancestor_by_name`] in an explicit [`Scope`].
    pub(crate) fn has_ancestor_by_name_scoped(
        &self,
        sym: SymbolId,
        ancestor: &str,
        scope: Scope,
    ) -> bool {
        let anc_id = match self.syntactic.sym_id(ancestor) {
            Some(id) => id,
            None => return false,
        };
        self.has_ancestor_scoped(sym, anc_id, scope)
    }

    /// Depth-first walk over the strict subclass-closure of `start` — upward
    /// through `parents_of` when `up`, else downward through `children_of` —
    /// calling `visit` on each newly reached symbol (`start` itself is NOT
    /// visited).  `visit` returns `false` to stop the walk early.
    pub(crate) fn walk_subclass_closure(
        &self,
        start: SymbolId,
        up: bool,
        mut visit: impl FnMut(SymbolId) -> bool,
    ) {
        let mut stack = vec![start];
        let mut seen: HashSet<SymbolId> = HashSet::new();
        seen.insert(start);
        while let Some(n) = stack.pop() {
            let next = if up {
                self.parents_of(n)
            } else {
                self.children_of(n)
            };
            for (m, rel) in next {
                if !matches!(rel, crate::TaxRelation::Subclass) || !seen.insert(m) {
                    continue;
                }
                if !visit(m) {
                    return;
                }
                stack.push(m);
            }
        }
    }

    /// Collect the `subclass`/`instance` fact sentences along the taxonomy
    /// ancestor closure of `seed_syms`, walking upward from every seed symbol
    /// and returning the fact sentence for each edge, plus every disjointness
    /// fact (`disjoint`, `partition`, `disjointDecomposition`) that declares
    /// two classes of that closure disjoint, together with the axioms those
    /// disjointness relations trigger at strict SInE tolerance (the rules
    /// that interpret them).  Bounded by `cap` total sentences.  The upward
    /// walk follows `Base` plus the session overlay (via `parents_of_scoped`) so
    /// a session-local class chains up to its base ancestors.  Only `Base`
    /// axioms are returned.
    // Callers: the external prover's SInE seeding and the selected TPTP
    // export (both prover-feature-gated).
    #[cfg(any(feature = "external-prover", feature = "native-prover"))]
    pub(crate) fn taxonomy_closure_facts_scoped(
        &self,
        seed_syms: &HashSet<SymbolId>,
        cap: usize,
        scope: Scope,
    ) -> HashSet<SentenceId> {
        let mut out: HashSet<SentenceId> = HashSet::new();
        let roles = self.recognized_roles();
        let subclass_id = roles
            .map(|r| r.subclass)
            .or_else(|| self.syntactic.sym_id("subclass"));
        let instance_id = roles
            .map(|r| r.instance)
            .or_else(|| self.syntactic.sym_id("instance"));
        if subclass_id.is_none() && instance_id.is_none() {
            return out;
        }

        let mut seen: HashSet<SymbolId> = HashSet::new();
        let mut frontier: Vec<SymbolId> = seed_syms.iter().copied().collect();
        while let Some(c) = frontier.pop() {
            if !seen.insert(c) {
                continue;
            }
            if out.len() >= cap {
                break;
            }
            for (parent, rel) in self.parents_of_scoped(c, scope) {
                if !matches!(rel, TaxRelation::Subclass | TaxRelation::Instance) {
                    continue;
                }
                let head_id = match rel {
                    TaxRelation::Subclass => subclass_id,
                    TaxRelation::Instance => instance_id,
                    _ => None,
                };
                let Some(head_id) = head_id else { continue };
                // Find the fact sentence `(head c parent)` among `c`'s sentences.
                for sid in self.syntactic.axiom_sentences_of(c).iter().copied() {
                    let Some(s) = self.syntactic.sentence(sid) else {
                        continue;
                    };
                    if s.elements.len() == 3
                        && matches!(s.elements.first(), Some(Element::Symbol(sym)) if sym.id() == head_id)
                        && matches!(s.elements.get(1), Some(Element::Symbol(sym)) if sym.id() == c)
                        && matches!(s.elements.get(2), Some(Element::Symbol(sym)) if sym.id() == parent)
                    {
                        out.insert(sid);
                    }
                }
                frontier.push(parent);
            }
        }
        // Disjointness between two classes of the closure: SInE rarely
        // reaches such a fact, since it is triggered only by ancestors far
        // from the seed.
        let mut disjointness_heads: HashSet<SymbolId> = HashSet::new();
        for &c in &seen {
            for &(other, sid) in self.disjoint_with_scoped(c, scope).iter() {
                if out.len() >= cap {
                    return out;
                }
                if seen.contains(&other) && self.syntactic.is_axiom(sid) && out.insert(sid) {
                    disjointness_heads
                        .extend(self.syntactic.sentence(sid).and_then(|s| s.head_symbol()));
                }
            }
        }
        // The rules that give those facts their meaning: the axioms a
        // disjointness relation triggers at strict tolerance, in one step.
        // Taken from SInE rather than by seeding it, since a relation this
        // general would pull in its unrelated facts at a lenient tolerance.
        if !disjointness_heads.is_empty() {
            let rules: Vec<SentenceId> = self
                .syntactic
                .sine_current(|idx| idx.select(&disjointness_heads, 1.0, Some(1), false))
                .into_iter()
                .collect();
            for sid in self.syntactic.filter_excluded_heads(&rules) {
                if out.len() >= cap {
                    break;
                }
                out.insert(sid);
            }
        }
        out
    }

    /// Return the name of the nearest ancestor of `sym` that appears in
    /// `candidates` (a slice of symbol names), or `None` if no candidate is
    /// reachable.
    ///
    /// The symbol itself is considered its own ancestor: if `sym`'s name is in
    /// `candidates` it is returned immediately.  Among reachable candidates the
    /// one reached soonest in a BFS over the `subclass` / `subrelation` /
    /// `subAttribute` edges is returned.
    #[allow(dead_code)]
    pub(crate) fn nearest_ancestor_among(
        &self,
        sym: SymbolId,
        candidates: &[&str],
    ) -> Option<String> {
        if candidates.is_empty() {
            return None;
        }

        let cand_ids: Vec<(SymbolId, &str)> = candidates
            .iter()
            .filter_map(|n| self.syntactic.sym_id(n).map(|id| (id, *n)))
            .collect();
        if cand_ids.is_empty() {
            return None;
        }

        // BFS via `parents_of`, which manages the `tax_edges` lock internally —
        // do not nest a second `tax_edges` read-lock here.
        let mut visited: HashSet<SymbolId> = HashSet::new();
        let mut queue: std::collections::VecDeque<SymbolId> = std::collections::VecDeque::new();
        queue.push_back(sym);
        while let Some(cur) = queue.pop_front() {
            if !visited.insert(cur) {
                continue;
            }
            if let Some((_, name)) = cand_ids.iter().find(|(id, _)| *id == cur) {
                return Some((*name).to_string());
            }
            for (from, _rel) in self.parents_of(cur) {
                queue.push_back(from);
            }
        }
        None
    }

    /// Immediate taxonomy parents of `sym` as `(parent_id, relation)` pairs —
    /// `sym`'s incoming edges.  `Base` (axiom) only; the `_scoped` form adds a
    /// session overlay.
    pub(crate) fn parents_of(&self, sym: SymbolId) -> Vec<(SymbolId, TaxRelation)> {
        self.parents_of_scoped(sym, Scope::Base)
    }

    /// `parents_of` in an explicit [`Scope`]: `Base` axioms unioned with the
    /// session's transient overlay when `scope` is a session.
    pub(crate) fn parents_of_scoped(
        &self,
        sym: SymbolId,
        scope: Scope,
    ) -> Vec<(SymbolId, TaxRelation)> {
        self.tax_neighbours(TaxDirection::To(sym), scope)
    }

    /// Immediate taxonomy children of `sym` as `(child_id, relation)` pairs —
    /// `sym`'s outgoing edges.  `Base` only; the `_scoped` form adds an overlay.
    pub(crate) fn children_of(&self, sym: SymbolId) -> Vec<(SymbolId, TaxRelation)> {
        self.children_of_scoped(sym, Scope::Base)
    }

    /// `children_of` in an explicit [`Scope`] (see [`Self::parents_of_scoped`]).
    pub(crate) fn children_of_scoped(
        &self,
        sym: SymbolId,
        scope: Scope,
    ) -> Vec<(SymbolId, TaxRelation)> {
        self.tax_neighbours(TaxDirection::From(sym), scope)
    }

    /// The cache scope to key a *transitive* taxonomy query under — `has_ancestor`
    /// and the relation-kind caches (`is_relation` / `is_predicate` / `is_function`).
    ///
    /// Unlike [`Self::direct_scope`], these depend on `sym`'s whole upward
    /// closure, so a per-symbol overlay check is unsound.  The fall-through is
    /// per-session: a session that declares no taxonomy overlay (and hides
    /// nothing) is keyed under `Base`; only sessions that extend or hide part of
    /// the taxonomy get their own entries.
    pub(crate) fn closure_scope(&self, scope: Scope) -> Scope {
        let hides = matches!(scope, Scope::Session(s) if !self.syntactic.sessions.active_tombstones(s).is_empty());
        if self.tax_session_active(scope) || hides {
            scope
        } else {
            Scope::Base
        }
    }

    /// Given a candidate set of root sids, keep only those visible in `scope`:
    ///   * **Base** — axioms only.
    ///   * **Session(s)** — axioms *plus* the session's own transient roots,
    ///     minus this session's *active* tombstones (staged removals not held
    ///     alive by another promoter).
    pub(crate) fn scope_filter_sids(
        &self,
        candidates: impl IntoIterator<Item = SentenceId>,
        scope: Scope,
    ) -> Vec<SentenceId> {
        match scope {
            Scope::Base => candidates
                .into_iter()
                .filter(|sid| self.syntactic.is_axiom(*sid))
                .collect(),
            Scope::Session(s) => {
                let tombstoned: HashSet<SentenceId> = self
                    .syntactic
                    .sessions
                    .active_tombstones(s)
                    .into_iter()
                    .collect();
                candidates
                    .into_iter()
                    .filter(|sid| !tombstoned.contains(sid))
                    .filter(|sid| {
                        self.syntactic.is_axiom(*sid)
                            || self.syntactic.sessions_of(*sid).contains(&s)
                    })
                    .collect()
            }
        }
    }

    /// Scoped subject lookup: root sids headed by `head` with first argument
    /// `subject`, [scope-filtered].
    ///
    /// [scope-filtered]: Self::scope_filter_sids
    pub(crate) fn subject_sids_scoped(
        &self,
        head: SymbolId,
        subject: SymbolId,
        scope: Scope,
    ) -> Vec<SentenceId> {
        self.scope_filter_sids(self.syntactic.by_head_arg1(head, subject), scope)
    }

    /// Whether `rel` is a propositional-attitude relation (`believes`,
    /// `knows`, ...): an instance of `PropositionalAttitude` in `scope`.
    pub(crate) fn is_attitude_scoped(&self, rel: SymbolId, scope: Scope) -> bool {
        use crate::semantics::consts::PROPOSITIONAL_ATTITUDE_CLASS;
        rel != PROPOSITIONAL_ATTITUDE_CLASS.id()
            && self.is_instance_scoped(rel, scope)
            && self.has_ancestor_scoped(rel, PROPOSITIONAL_ATTITUDE_CLASS.id(), scope)
    }

    /// Every asserted root `(R agent P)` with `R` in `attitude`'s family --
    /// `attitude` itself and every relation declared (transitively) its
    /// subrelation -- as `(content P, root)` pairs, sorted. Only compound
    /// contents count: a bare-symbol content has no store-resident structure.
    /// A rule antecedent `(believes ?A ?P)` is not an asserted root, so it
    /// never contributes.
    pub(crate) fn attitude_facts_scoped(
        &self,
        attitude: SymbolId,
        agent: SymbolId,
        scope: Scope,
    ) -> Vec<(SentenceId, SentenceId)> {
        let mut out: Vec<(SentenceId, SentenceId)> = self
            .attitude_family_scoped(attitude, scope)
            .into_iter()
            .flat_map(|rel| self.subject_sids_scoped(rel, agent, scope))
            .filter_map(|root| {
                let s = self.syntactic.sentence(root)?;
                match s.elements.as_slice() {
                    [_, _, Element::Sub(content)] => Some((*content, root)),
                    _ => None,
                }
            })
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    /// `attitude` and every relation declared (transitively) its subrelation.
    pub(crate) fn attitude_family_scoped(&self, attitude: SymbolId, scope: Scope) -> Vec<SymbolId> {
        let mut family = vec![attitude];
        let mut seen: HashSet<SymbolId> = HashSet::from([attitude]);
        let mut i = 0;
        while let Some(&rel) = family.get(i) {
            i += 1;
            for (child, tax) in self.children_of_scoped(rel, scope) {
                if matches!(tax, TaxRelation::Subrelation) && seen.insert(child) {
                    family.push(child);
                }
            }
        }
        family
    }

    /// The relations whose facts `(head class M ...)` decompose `class`
    /// exhaustively.
    pub(crate) fn exhaustive_decomposition_heads(&self) -> [SymbolId; 2] {
        [
            self.partition_role(),
            crate::types::Symbol::hash_name("exhaustiveDecomposition"),
        ]
    }

    /// The ground exhaustive decompositions of `class` visible in `scope` --
    /// its `(partition class M ...)` and `(exhaustiveDecomposition class M ...)`
    /// facts -- as `(fact sid, members)`, in sid order.
    pub(crate) fn exhaustive_decompositions_scoped(
        &self,
        class: SymbolId,
        scope: Scope,
    ) -> Vec<(SentenceId, Vec<SymbolId>)> {
        let mut out: Vec<(SentenceId, Vec<SymbolId>)> = self
            .exhaustive_decomposition_heads()
            .into_iter()
            .flat_map(|head| self.subject_sids_scoped(head, class, scope))
            .filter_map(|sid| {
                let s = self.syntactic.sentence(sid)?;
                let members: Option<Vec<SymbolId>> = s
                    .elements
                    .get(2..)
                    .filter(|m| !m.is_empty())?
                    .iter()
                    .map(|el| match el {
                        Element::Symbol(sym) => Some(sym.id()),
                        _ => None,
                    })
                    .collect();
                Some((sid, members?))
            })
            .collect();
        out.sort_unstable_by_key(|(sid, _)| *sid);
        out
    }

    /// The neighbours of one adjacency `dir` in `scope`: the `Base` (axiom) edges
    /// unioned with the session overlay's edges when `scope` is a session.
    fn tax_neighbours(&self, dir: TaxDirection, scope: Scope) -> Vec<(SymbolId, TaxRelation)> {
        // Own the base edge set so the overlay can be unioned and tombstones
        // subtracted below.
        let mut out: HashSet<(SymbolId, TaxRelation)> = self
            .tax_edges
            .get(&Scoped {
                scope: Scope::Base,
                key: dir.clone(),
            })
            .map(|a| (*a).clone())
            .unwrap_or_default();
        if let Scope::Session(s) = scope {
            // Additive overlay.
            if let Some(overlay) = self.tax_edges.get(&Scoped {
                scope,
                key: dir.clone(),
            }) {
                out.extend(overlay.iter().cloned());
            }
            // Tombstones: subtract the edges this session's staged removals would
            // drop, but only the *active* ones.
            for tsid in self.syntactic.sessions.active_tombstones(s) {
                if let Some((from, to, rel)) = self.tax_edge_of(tsid) {
                    match &dir {
                        TaxDirection::To(x) if *x == to => {
                            out.remove(&(from, rel));
                        }
                        TaxDirection::From(x) if *x == from => {
                            out.remove(&(to, rel));
                        }
                        _ => {}
                    }
                }
            }
        }
        out.into_iter().collect()
    }

    /// The class a complex term denotes, when its head is a function declared
    /// with `rangeSubclass`.
    ///
    /// A `range` (rather than `rangeSubclass`) function denotes an individual,
    /// not a class, and resolves to `None`.
    pub(crate) fn class_denoted_by(&self, el: Option<&Element>, scope: Scope) -> Option<SymbolId> {
        let Element::Sub(sub) = el? else {
            return None;
        };
        let head = self.syntactic.sentence(*sub)?.head_symbol()?;
        match self.range_scoped(head, scope) {
            RelationRange::RangeSubclass(class) => Some(class),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::semantics::caches::test_support::{base_layer, kif_layer};

    // -- nearest_ancestor_among -----------------------------------------------

    #[test]
    fn nearest_ancestor_among_finds_closest() {
        let layer = kif_layer(
            "
            (subclass A B)
            (subclass B C)
            (subclass C D)
        ",
        );
        let a = layer.syntactic.sym_id("A").unwrap();
        let result = layer.nearest_ancestor_among(a, &["C", "B", "D"]);
        assert_eq!(
            result.as_deref(),
            Some("B"),
            "B is the immediate parent of A, the closest among {{B, C, D}}"
        );
    }

    #[test]
    fn nearest_ancestor_among_returns_self_when_in_list() {
        let layer = kif_layer("(subclass A B)");
        let a = layer.syntactic.sym_id("A").unwrap();
        assert_eq!(
            layer.nearest_ancestor_among(a, &["A", "B"]).as_deref(),
            Some("A"),
        );
    }

    #[test]
    fn nearest_ancestor_among_empty_list_returns_none() {
        let layer = base_layer();
        let human = layer.syntactic.sym_id("Human").unwrap();
        assert_eq!(layer.nearest_ancestor_among(human, &[]), None);
    }

    #[test]
    fn nearest_ancestor_among_unknown_candidate_returns_none() {
        let layer = kif_layer("(subclass Dog Animal)");
        let dog = layer.syntactic.sym_id("Dog").unwrap();
        assert_eq!(layer.nearest_ancestor_among(dog, &["Galaxy"]), None);
    }

    #[test]
    fn nearest_ancestor_among_unreachable_candidate_returns_none() {
        let layer = kif_layer(
            "
            (subclass Dog Animal)
            (subclass Cat Animal)
        ",
        );
        let dog = layer.syntactic.sym_id("Dog").unwrap();
        assert_eq!(layer.nearest_ancestor_among(dog, &["Cat"]), None);
    }

    // -- has_ancestor ---------------------------------------------------------

    #[test]
    fn has_ancestor_true_across_multi_hop_chain() {
        let layer = base_layer();
        let human = layer.syntactic.sym_id("Human").unwrap();
        assert!(layer.has_ancestor_by_name(human, "Entity"));
        assert!(layer.has_ancestor_by_name(human, "Animal"));
    }

    #[test]
    fn has_ancestor_false_for_non_existent_name() {
        let layer = base_layer();
        let human = layer.syntactic.sym_id("Human").unwrap();
        assert!(!layer.has_ancestor_by_name(human, "Unicorn"));
    }
}

#[cfg(all(test, any(feature = "external-prover", feature = "native-prover")))]
mod taxonomy_closure_tests {
    use std::collections::HashSet;

    use crate::semantics::caches::test_support::kif_layer;
    use crate::semantics::types::Scope;
    use crate::semantics::SemanticLayer;
    use crate::syntactic::display::sentence_to_plain_kif;

    const KIF: &str = "
        (subclass Cell BodyPart)
        (subclass BodyPart CorpuscularObject)
        (subclass Beef Meat)
        (subclass Meat Substance)
        (disjoint CorpuscularObject Substance)
        (disjoint CorpuscularObject Process)
        (partition Physical Object Process)
        (subclass Object Physical)
        (subclass CorpuscularObject Object)
        (subclass Substance Object)
        (disjoint Rock Water)
    ";

    fn closure(layer: &SemanticLayer, seed: &[&str], cap: usize) -> HashSet<String> {
        let seed: HashSet<_> = seed
            .iter()
            .map(|s| layer.syntactic.sym_id(s).unwrap())
            .collect();
        layer
            .taxonomy_closure_facts_scoped(&seed, cap, Scope::Base)
            .into_iter()
            .map(|sid| sentence_to_plain_kif(sid, &layer.syntactic))
            .collect()
    }

    #[test]
    fn disjointness_of_two_ancestors_comes_with_the_closure() {
        let layer = kif_layer(KIF);
        let got = closure(&layer, &["Cell", "Beef"], 4000);
        assert!(got.contains("(subclass Cell BodyPart)"), "{got:?}");
        assert!(
            got.contains("(disjoint CorpuscularObject Substance)"),
            "{got:?}"
        );
    }

    #[test]
    fn disjointness_with_a_class_outside_the_closure_is_left_out() {
        let layer = kif_layer(KIF);
        let got = closure(&layer, &["Cell", "Beef"], 4000);
        assert!(
            !got.contains("(disjoint CorpuscularObject Process)"),
            "{got:?}"
        );
        assert!(!got.contains("(partition Physical Object Process)"));
        assert!(!got.contains("(disjoint Rock Water)"));
    }

    #[test]
    fn one_ancestor_alone_brings_no_disjointness() {
        let layer = kif_layer(KIF);
        let got = closure(&layer, &["Cell"], 4000);
        assert!(got.iter().all(|s| !s.starts_with("(disjoint")), "{got:?}");
    }

    #[test]
    fn partition_members_in_the_closure_bring_the_partition() {
        let layer = kif_layer(&format!("{KIF}(subclass Running Process)"));
        let got = closure(&layer, &["Cell", "Running"], 4000);
        assert!(
            got.contains("(partition Physical Object Process)"),
            "{got:?}"
        );
        assert!(
            got.contains("(disjoint CorpuscularObject Process)"),
            "{got:?}"
        );
    }

    #[test]
    fn the_cap_bounds_the_disjointness_facts_too() {
        let layer = kif_layer(KIF);
        assert!(closure(&layer, &["Cell", "Beef"], 2).len() <= 2);
    }

    #[test]
    fn the_rules_of_an_added_disjointness_relation_come_with_it() {
        let rule =
            "(=> (disjoint ?X ?Y) (not (exists (?I) (and (instance ?I ?X) (instance ?I ?Y)))))";
        let layer = kif_layer(&format!(
            "{KIF}{rule}\n(instance A1 Alpha)\n(instance B1 Beta)\n(instance C1 Gamma)\n(instance D1 Delta)\n(instance E1 Epsilon)"
        ));
        let got = closure(&layer, &["Cell", "Beef"], 4000);
        assert!(
            got.iter().any(|s| s.starts_with("(=> (disjoint ?X ?Y)")),
            "{got:?}"
        );
        assert!(
            !got.contains("(disjoint Rock Water)"),
            "the relation's unrelated facts stay out: {got:?}"
        );
        let got = closure(&layer, &["Cell"], 4000);
        assert!(
            got.iter().all(|s| !s.starts_with("(=>")),
            "no disjointness fact, no rule: {got:?}"
        );
    }

    #[test]
    fn an_empty_seed_gives_nothing() {
        let layer = kif_layer(KIF);
        assert!(closure(&layer, &[], 4000).is_empty());
    }
}

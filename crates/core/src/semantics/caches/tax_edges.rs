//! `semantic::tax_edges` — the taxonomy as a bidirectional adjacency index.
//!
//! Keyed by `TaxDirection` (`To(sym)` / `From(sym)`) so both neighbour lookups
//! are O(1):
//!   * `To(sym)`   → `{(parent, rel)}`  — `sym`'s incoming edges  (its parents)
//!   * `From(sym)` → `{(child,  rel)}`  — `sym`'s outgoing edges  (its children)
//!
//! Event-driven: consumes `RelationAdded` / `RelationRemoved` and filters them
//! in O(1) on `head_id`, so only `subclass` / `instance` / `subrelation` /
//! `subAttribute` relations become edges.  Each change emits `TaxonomyChanged`
//! so the derived `is_*` / `has_ancestor` caches invalidate.

use std::collections::HashSet;
use std::sync::Arc;

use dashmap::DashMap;

use crate::cache::events::{Event, EventKind};
use crate::cache::EagerMapBehavior;
use crate::semantics::consts::ROOT_SYMBOL;
use crate::semantics::errors::BoxedError;
use crate::semantics::taxonomy::TaxDirection;
use crate::semantics::types::{Scope, Scoped};
use crate::semantics::validate::validators::arity::ArityMismatch;
use crate::semantics::validate::validators::domain::DomainMismatch;
use crate::semantics::SemanticLayer;
use crate::syntactic::caches::session::session_id;
use crate::{Element, Sentence, SentenceId, SymbolId, TaxRelation, ToDiagnostic};

/// The keyed store: `(scope, direction) → {(neighbour, rel)}`.  `Scope::Base`
/// holds promoted-axiom edges; `Scope::Session(X)` holds X's un-promoted
/// transient edges (the delta only — never base ∪ overlay).
type EdgeStore =
    crate::cache::EntryCache<Scoped<TaxDirection>, Arc<HashSet<(SymbolId, TaxRelation)>>>;

/// Where one tax-edge root's edge currently lives, recorded so removal and
/// promotion-graduation touch exactly the right scope entries without a full-map
/// scan.
#[derive(Debug, Clone, PartialEq, Eq)]
struct EdgeRecord {
    from: SymbolId,
    to: SymbolId,
    rel: TaxRelation,
    scopes: HashSet<Scope>,
}

/// A root can resolve to different parents in different session scopes.
/// Companion side state: `sid → EdgeRecord` for every tax-edge root — the
/// authoritative "where does this edge live" index.
#[derive(Debug, Default)]
pub(crate) struct TaxEdgesSide {
    edges: DashMap<SentenceId, Vec<EdgeRecord>>,
    /// Refcount of overlay edges per session scope: `session_overlay[S] > 0` ⇔
    /// session `S` carries at least one transient taxonomy edge.  Lets the
    /// transitive `has_ancestor` / `is_relation` / `is_predicate` / `is_function`
    /// caches fall through to `Base` for sessions that declare no taxonomy at all.
    /// Derived state, rebuilt from `edges` in `restore_side`.
    session_overlay: DashMap<Scope, usize>,
    /// Every root whose parent seat is a function term, with the function
    /// heading that term.  Such a root's edge is decided by the function's
    /// range, so a range change revisits exactly these roots whether or not
    /// they currently resolve to an edge.
    term_parents: DashMap<SentenceId, SymbolId>,
}

impl TaxEdgesSide {
    /// The base taxonomy edge `(from, to, rel)` a tracked sentence produced.
    pub(crate) fn edge_of(&self, sid: SentenceId) -> Option<(SymbolId, SymbolId, TaxRelation)> {
        self.edges
            .get(&sid)?
            .iter()
            .find(|r| r.scopes.contains(&Scope::Base))
            .map(|r| (r.from, r.to, r.rel.clone()))
    }

    /// `true` iff `scope` is a session with ≥1 transient taxonomy edge.
    pub(crate) fn session_active(&self, scope: Scope) -> bool {
        matches!(scope, Scope::Session(_))
            && self.session_overlay.get(&scope).is_some_and(|c| *c > 0)
    }

    /// Drop all edge records and overlay refcounts, resetting the side to empty.
    #[cfg(feature = "native-prover")]
    pub(crate) fn clear(&self) {
        self.edges.clear();
        self.session_overlay.clear();
        self.term_parents.clear();
    }
}

impl SemanticLayer {
    /// `true` iff `scope` is a session carrying its own transient taxonomy edges.
    pub(crate) fn tax_session_active(&self, scope: Scope) -> bool {
        self.tax_edges.side().session_active(scope)
    }

    /// The base taxonomy edge `(from, to, rel)` a tracked sentence produced.
    pub(crate) fn tax_edge_of(&self, sid: SentenceId) -> Option<(SymbolId, SymbolId, TaxRelation)> {
        self.tax_edges.side().edge_of(sid)
    }
}

/// Bump the per-session overlay refcount (no-op for `Base`).
fn bump_overlay(side: &TaxEdgesSide, scope: Scope) {
    if matches!(scope, Scope::Session(_)) {
        *side.session_overlay.entry(scope).or_insert(0) += 1;
    }
}

/// Drop one from the per-session overlay refcount, evicting the key at zero.
fn unbump_overlay(side: &TaxEdgesSide, scope: Scope) {
    if !matches!(scope, Scope::Session(_)) {
        return;
    }
    let now_zero = match side.session_overlay.get_mut(&scope) {
        Some(mut c) => {
            *c = c.saturating_sub(1);
            *c == 0
        }
        None => false,
    };
    if now_zero {
        side.session_overlay.remove(&scope);
    }
}

/// Flat, serializable form of one `EdgeRecord`.
type EdgeSnap = (SentenceId, SymbolId, SymbolId, TaxRelation, Vec<Scope>);

/// Serializable form of [`TaxEdgesSide`]: the edge records, then the
/// `term_parents` pairs.
type TaxEdgesSnap = (Vec<EdgeSnap>, Vec<(SentenceId, SymbolId)>);

/// Insert edge `(from, to, rel)` into `scope`'s `To`/`From` adjacency entries.
fn add_edge(store: &EdgeStore, scope: Scope, from: SymbolId, to: SymbolId, rel: TaxRelation) {
    store.modify_entry(
        Scoped {
            scope,
            key: TaxDirection::To(to),
        },
        |s| {
            Arc::make_mut(s).insert((from, rel.clone()));
        },
    );
    store.modify_entry(
        Scoped {
            scope,
            key: TaxDirection::From(from),
        },
        |s| {
            Arc::make_mut(s).insert((to, rel.clone()));
        },
    );
}

/// Remove edge `(from, to, rel)` from `scope`, evicting now-empty adjacency keys.
fn remove_edge(store: &EdgeStore, scope: Scope, from: SymbolId, to: SymbolId, rel: TaxRelation) {
    let to_key = Scoped {
        scope,
        key: TaxDirection::To(to),
    };
    store.modify_entry(to_key.clone(), |s| {
        Arc::make_mut(s).remove(&(from, rel.clone()));
    });
    if store.get(&to_key).is_some_and(|s| s.is_empty()) {
        store.evict_keys(&[to_key]);
    }
    let from_key = Scoped {
        scope,
        key: TaxDirection::From(from),
    };
    store.modify_entry(from_key.clone(), |s| {
        Arc::make_mut(s).remove(&(to, rel.clone()));
    });
    if store.get(&from_key).is_some_and(|s| s.is_empty()) {
        store.evict_keys(&[from_key]);
    }
}

/// The changed endpoints and all descendants of changed children across scopes.
/// Parent endpoints are included but not expanded into unrelated sibling trees.
fn widen_with_descendants(
    store: &EdgeStore,
    include: &[SymbolId],
    children: &[SymbolId],
    scopes: &[Scope],
) -> Vec<SymbolId> {
    let mut affected: HashSet<SymbolId> = include.iter().copied().collect();
    affected.extend(children.iter().copied());
    let mut frontier: Vec<SymbolId> = children.to_vec();
    let mut expanded = HashSet::new();
    while let Some(sym) = frontier.pop() {
        if !expanded.insert(sym) {
            continue;
        }
        for scope in scopes {
            let key = Scoped {
                scope: *scope,
                key: TaxDirection::From(sym),
            };
            let Some(kids) = store.get(&key) else {
                continue;
            };
            for (child, _) in kids.iter() {
                affected.insert(*child);
                if !expanded.contains(child) {
                    frontier.push(*child);
                }
            }
        }
    }
    affected.into_iter().collect()
}

/// The scope(s) a root `sid`'s edge belongs to: `Base` once promoted, else every
/// session that references it (transient overlay).
fn edge_scopes(parent: &SemanticLayer, sid: SentenceId) -> Vec<Scope> {
    if parent.syntactic.is_axiom(sid) {
        vec![Scope::Base]
    } else {
        parent
            .syntactic
            .sessions_of(sid)
            .into_iter()
            .map(Scope::Session)
            .collect()
    }
}

/// `Base` plus every session scope that carries transient taxonomy edges.
fn overlay_scopes(side: &TaxEdgesSide) -> Vec<Scope> {
    std::iter::once(Scope::Base)
        .chain(side.session_overlay.iter().map(|e| *e.key()))
        .collect()
}

/// Behavior for the `semantic::tax_edges` adjacency index.
#[derive(Debug, Default)]
pub(crate) struct TaxEdges;

impl EagerMapBehavior for TaxEdges {
    type Parent = SemanticLayer;
    type Key = Scoped<TaxDirection>;
    type Value = Arc<HashSet<(SymbolId, TaxRelation)>>;
    type Side = TaxEdgesSide;
    type SideSnapshot = TaxEdgesSnap;

    const NAME: &'static str = "semantic::tax_edges";

    fn consumes(&self) -> &'static [EventKind] {
        &[
            EventKind::RelationAdded,
            EventKind::RelationRemoved,
            EventKind::DomainRangeChanged,
            EventKind::AxiomsPromoted,
            EventKind::AxiomsRetracted,
            EventKind::SessionRetracted,
            EventKind::SessionScopeChanged,
        ]
    }

    fn produces(&self) -> &'static [EventKind] {
        &[EventKind::TaxonomyChanged]
    }

    fn reads(&self) -> &'static [&'static str] {
        &[
            "syntactic::sentences",
            "syntactic::sessions",
            "semantic::range",
        ]
    }

    fn snapshot_side(&self, side: &TaxEdgesSide) -> TaxEdgesSnap {
        let term_parents = side
            .term_parents
            .iter()
            .map(|e| (*e.key(), *e.value()))
            .collect();
        let edges = side
            .edges
            .iter()
            .flat_map(|e| {
                e.value()
                    .iter()
                    .map(|r| {
                        (
                            *e.key(),
                            r.from,
                            r.to,
                            r.rel.clone(),
                            r.scopes.iter().copied().collect(),
                        )
                    })
                    .collect::<Vec<_>>()
            })
            .collect();
        (edges, term_parents)
    }

    fn restore_side(&self, side: &TaxEdgesSide, (edges, term_parents): TaxEdgesSnap) {
        for (sid, head) in term_parents {
            side.term_parents.insert(sid, head);
        }
        for (sid, from, to, rel, scopes) in edges {
            for scope in &scopes {
                bump_overlay(side, *scope);
            }
            side.edges.entry(sid).or_default().push(EdgeRecord {
                from,
                to,
                rel,
                scopes: scopes.into_iter().collect(),
            });
        }
    }

    fn react(
        &self,
        parent: &SemanticLayer,
        events: &[&Event],
        store: &EdgeStore,
        side: &TaxEdgesSide,
    ) -> Vec<Event> {
        let mut out = Vec::new();
        let mut sids = HashSet::new();
        let mut ranged = Vec::new();
        for event in events {
            match event {
                Event::RelationAdded { sid, head_id } if parent.tax_role_of(*head_id).is_some() => {
                    sids.insert(*sid);
                }
                Event::RelationRemoved { sid, .. } => {
                    sids.insert(*sid);
                }
                Event::AxiomsPromoted { sids: changed }
                | Event::AxiomsRetracted { sids: changed }
                | Event::SessionScopeChanged { sids: changed, .. } => {
                    sids.extend(changed.iter().copied());
                }
                Event::SessionRetracted { session } => {
                    let scope = Scope::Session(session_id(session));
                    for entry in &side.edges {
                        if entry.value().iter().any(|r| r.scopes.contains(&scope)) {
                            sids.insert(*entry.key());
                        }
                    }
                }
                Event::DomainRangeChanged { syms } => ranged.extend(syms.iter().copied()),
                _ => {}
            }
        }
        if !ranged.is_empty() && !side.term_parents.is_empty() {
            // A range is inherited down the subrelation lattice.
            let affected: HashSet<SymbolId> =
                widen_with_descendants(store, &ranged, &ranged, &overlay_scopes(side))
                    .into_iter()
                    .collect();
            for entry in &side.term_parents {
                if affected.contains(entry.value()) {
                    sids.insert(*entry.key());
                }
            }
        }

        let mut removed = HashSet::new();
        let mut syms = Vec::new();
        let mut children = Vec::new();
        for sid in sids {
            let sentence = parent.syntactic.sentence(sid);
            let scopes = edge_scopes(parent, sid);
            let term_head = sentence
                .as_deref()
                .filter(|_| !scopes.is_empty())
                .and_then(|sentence| parent_term_head(parent, sentence));
            match term_head {
                Some(head) => {
                    side.term_parents.insert(sid, head);
                }
                None => {
                    side.term_parents.remove(&sid);
                }
            }
            let mut next: Vec<EdgeRecord> = Vec::new();
            for scope in scopes {
                let Some(sentence) = sentence.as_deref() else {
                    break;
                };
                match try_extract_edge_from(parent, sid, sentence, scope) {
                    Some(Ok((from, to, rel))) => {
                        if let Some(rec) = next
                            .iter_mut()
                            .find(|r| r.from == from && r.to == to && r.rel == rel)
                        {
                            rec.scopes.insert(scope);
                        } else {
                            next.push(EdgeRecord {
                                from,
                                to,
                                rel,
                                scopes: HashSet::from([scope]),
                            });
                        }
                    }
                    Some(Err(err)) => {
                        out.push(Event::Diagnostic(err.to_diagnostic()));
                        break;
                    }
                    None => {}
                }
            }
            let previous = side.edges.get(&sid).map(|r| r.clone()).unwrap_or_default();
            if previous.len() == next.len() && previous.iter().all(|r| next.contains(r)) {
                continue;
            }
            for rec in previous {
                for scope in rec.scopes {
                    remove_edge(store, scope, rec.from, rec.to, rec.rel.clone());
                    unbump_overlay(side, scope);
                    removed.insert((scope, rec.from, rec.to, rec.rel.clone()));
                }
                syms.extend([rec.from, rec.to]);
                children.push(rec.to);
            }
            if next.is_empty() {
                side.edges.remove(&sid);
            } else {
                for rec in &next {
                    for scope in &rec.scopes {
                        add_edge(store, *scope, rec.from, rec.to, rec.rel.clone());
                        bump_overlay(side, *scope);
                    }
                    syms.extend([rec.from, rec.to]);
                    children.push(rec.to);
                }
                side.edges.insert(sid, next);
            }
        }
        if !removed.is_empty() {
            // Several assertions can support the same adjacency entry.
            for entry in &side.edges {
                for rec in entry.value() {
                    for scope in &rec.scopes {
                        if removed.contains(&(*scope, rec.from, rec.to, rec.rel.clone())) {
                            add_edge(store, *scope, rec.from, rec.to, rec.rel.clone());
                        }
                    }
                }
            }
        }
        if !syms.is_empty() {
            out.push(Event::TaxonomyChanged {
                syms: widen_with_descendants(store, &syms, &children, &overlay_scopes(side)),
            });
        }
        out
    }

    /// Build the adjacency from scratch by scanning the sentence store — the
    /// one-time prime for a `SemanticLayer` wrapping an already-populated
    /// `SyntacticLayer`.  Self-guards on `is_empty`, so a restored adjacency is
    /// left untouched.  Each edge is scoped from the session cache so the
    /// base/overlay split is rebuilt faithfully.
    fn initialize(&self, parent: &SemanticLayer, store: &EdgeStore, side: &TaxEdgesSide) {
        if !store.is_empty() {
            return;
        }
        // ROOTS ONLY — must match the reactive path, which fires `RelationAdded`
        // only for root symbol-headed sentences.  Sub-sentences would pull edges
        // out of rule hypotheses.
        let sids: Vec<SentenceId> = parent.syntactic.root_sids();
        for sid in sids {
            let Some(sentence) = parent.syntactic.sentence(sid) else {
                continue;
            };
            let scopes = edge_scopes(parent, sid);
            if !scopes.is_empty() {
                if let Some(head) = parent_term_head(parent, &sentence) {
                    side.term_parents.insert(sid, head);
                }
            }
            for scope in scopes {
                if let Some(Ok((from, to, rel))) =
                    try_extract_edge_from(parent, sid, &sentence, scope)
                {
                    add_edge(store, scope, from, to, rel.clone());
                    bump_overlay(side, scope);
                    side.edges.entry(sid).or_default().push(EdgeRecord {
                        from,
                        to,
                        rel,
                        scopes: HashSet::from([scope]),
                    });
                }
            }
        }
    }
}

/// One taxonomy argument, classified for edge extraction.
enum EdgeArg {
    /// A symbol or (non-row) variable: a usable endpoint id.
    Id(SymbolId),
    /// A complex term (sub-sentence, e.g. `(UnionFn A B)`) or anything else not
    /// representable as a flat endpoint — legitimate, but not a simple edge.  Skip
    /// silently rather than flag it.
    Skip,
    /// A literal where a class/term is expected — a genuine malformation.
    Bad,
}

fn classify_arg(el: Option<&Element>) -> EdgeArg {
    match el {
        Some(Element::Symbol(sym)) => EdgeArg::Id(sym.id()),
        Some(Element::Variable {
            id, is_row: false, ..
        }) => EdgeArg::Id(*id),
        Some(Element::Literal(_)) => EdgeArg::Bad,
        _ => EdgeArg::Skip, // sub-term, row-variable, op, or missing
    }
}

/// The function heading the parent seat of taxonomy root `sentence`, when
/// that seat is a term the edge could resolve through: the relation whose
/// range decides the root's edge.
fn parent_term_head(layer: &SemanticLayer, sentence: &Sentence) -> Option<SymbolId> {
    layer.tax_role_of(sentence.head_symbol()?)?;
    if sentence.elements.len() != 3
        || !matches!(classify_arg(sentence.elements.get(1)), EdgeArg::Id(_))
    {
        return None;
    }
    let Some(Element::Sub(term)) = sentence.elements.get(2) else {
        return None;
    };
    layer.syntactic.sentence(*term)?.head_symbol()
}

/// Extract a taxonomy edge directly from a sentence body.
///
/// Once the head filter confirms a taxonomy predicate, the two arguments are
/// validated: a well-formed binary `(rel child parent)` yields the edge
/// `(from = parent, to = child, rel)`; bad arity or a literal argument yields a
/// `SemanticError`.  Returns `None` when the sentence is not a taxonomy edge at
/// all (or carries a complex-term argument, which is skipped silently).
fn try_extract_edge_from(
    layer: &SemanticLayer,
    sid: SentenceId,
    sentence: &Sentence,
    scope: Scope,
) -> Option<Result<(SymbolId, SymbolId, TaxRelation), BoxedError>> {
    let head_sym = sentence.head_symbol()?;
    let rel = layer.tax_role_of(head_sym)?; // not a taxonomy edge → skip
    let rel_name = || rel.as_sym().name().to_string();

    // Taxonomy predicates are binary: exactly two arguments after the head.
    if sentence.elements.len() != 3 {
        return Some(Err(Box::new(ArityMismatch {
            sid,
            rel: rel_name(),
            expected: 2,
            got: sentence.elements.len().saturating_sub(1),
        })));
    }

    // arg 1 (child / specific) and arg 2 (parent / general).
    let to = match classify_arg(sentence.elements.get(1)) {
        EdgeArg::Id(id) => id,
        EdgeArg::Skip => return None,
        // A number or string is an individual, so `(instance 5 Number)` is
        // well formed; it just has no symbol to hang an edge on.
        EdgeArg::Bad if rel == TaxRelation::Instance => return None,
        EdgeArg::Bad => {
            return Some(Err(Box::new(DomainMismatch {
                sid,
                rel: rel_name(),
                arg: 0,
                domain: ROOT_SYMBOL.name().to_string(),
            })))
        }
    };
    let from = match classify_arg(sentence.elements.get(2)) {
        EdgeArg::Id(id) => id,
        EdgeArg::Skip => layer.class_denoted_by(sentence.elements.get(2), scope)?,
        EdgeArg::Bad => {
            return Some(Err(Box::new(DomainMismatch {
                sid,
                rel: rel_name(),
                arg: 1,
                domain: "Entity".to_string(),
            })))
        }
    };
    Some(Ok((from, to, rel)))
}

#[cfg(test)]
mod widen_tests {
    use super::*;

    #[test]
    fn widen_with_descendants_includes_the_whole_downstream_chain() {
        // A <- B <- C <- D (subclass chain): D isa C isa B isa A.
        let store = EdgeStore::default();
        add_edge(&store, Scope::Base, 1, 2, TaxRelation::Subclass); // A -> B
        add_edge(&store, Scope::Base, 2, 3, TaxRelation::Subclass); // B -> C
        add_edge(&store, Scope::Base, 3, 4, TaxRelation::Subclass); // C -> D

        // Simulate "B's own edge to A changed": the raw event names the two
        // endpoints A (parent) and B (child); only B seeds the walk.
        let widened: HashSet<SymbolId> =
            widen_with_descendants(&store, &[1, 2], &[2], &[Scope::Base])
                .into_iter()
                .collect();
        assert_eq!(
            widened,
            HashSet::from([1, 2, 3, 4]),
            "must include B's transitive descendants C and D, not just A and B"
        );
    }

    #[test]
    fn widen_with_descendants_does_not_sweep_in_the_parents_other_children() {
        // A has two children, B and E; only B's edge changed.  E (and its
        // own descendant F) is a sibling of B, unaffected by B's edge, and
        // must NOT appear in the widened set even though A (their shared
        // parent) is one of the two named symbols.
        let store = EdgeStore::default();
        add_edge(&store, Scope::Base, 1, 2, TaxRelation::Subclass); // A -> B
        add_edge(&store, Scope::Base, 1, 5, TaxRelation::Subclass); // A -> E (sibling)
        add_edge(&store, Scope::Base, 5, 6, TaxRelation::Subclass); // E -> F

        let widened: HashSet<SymbolId> =
            widen_with_descendants(&store, &[1, 2], &[2], &[Scope::Base])
                .into_iter()
                .collect();
        assert_eq!(
            widened,
            HashSet::from([1, 2]),
            "A's sibling subtree (E, F) must not be swept in by A's mere presence"
        );
    }

    #[test]
    fn widen_with_descendants_ignores_unrelated_subtrees() {
        let store = EdgeStore::default();
        add_edge(&store, Scope::Base, 1, 2, TaxRelation::Subclass);
        add_edge(&store, Scope::Base, 10, 20, TaxRelation::Subclass); // unrelated

        let widened: HashSet<SymbolId> =
            widen_with_descendants(&store, &[1, 2], &[2], &[Scope::Base])
                .into_iter()
                .collect();
        assert_eq!(widened, HashSet::from([1, 2]));
    }

    #[test]
    fn widen_with_descendants_terminates_on_a_cycle() {
        let store = EdgeStore::default();
        add_edge(&store, Scope::Base, 1, 2, TaxRelation::Subclass);
        add_edge(&store, Scope::Base, 2, 1, TaxRelation::Subclass); // malformed cycle

        let widened: HashSet<SymbolId> = widen_with_descendants(&store, &[1], &[1], &[Scope::Base])
            .into_iter()
            .collect();
        assert_eq!(widened, HashSet::from([1, 2]));
    }
}

#[cfg(test)]
mod class_term_tests {
    use super::super::test_support::kif_layer;
    use crate::semantics::types::Scope;

    const FIXTURE: &str = "
        (subclass Abstract Entity)
        (subclass Relation Abstract)
        (subclass Function Relation)
        (subclass BinaryFunction Function)
        (subclass Object Entity)
        (subclass BodyPart Object)
        (subclass Hand BodyPart)
        (instance BodySideFn BinaryFunction)
        (rangeSubclass BodySideFn BodyPart)
        (subclass LeftHand (BodySideFn Left Hand))
    ";

    #[test]
    fn range_subclass_function_term_yields_a_parent_edge() {
        let layer = kif_layer(FIXTURE);
        let left_hand = layer.syntactic.sym_id("LeftHand").unwrap();
        let body_part = layer.syntactic.sym_id("BodyPart").unwrap();
        assert!(
            layer.has_ancestor_scoped(left_hand, body_part, Scope::Base),
            "`(subclass LeftHand (BodySideFn Left Hand))` should place LeftHand \
             under the function's rangeSubclass"
        );
        assert!(
            layer.has_ancestor_by_name_scoped(left_hand, "Entity", Scope::Base),
            "and therefore give it a derivation to Entity"
        );
    }

    #[test]
    fn function_term_without_range_subclass_yields_no_edge() {
        let layer = kif_layer(
            "
            (subclass Abstract Entity)
            (subclass Relation Abstract)
            (subclass Function Relation)
            (subclass Object Entity)
            (subclass Hand Object)
            (instance MysteryFn Function)
            (subclass LeftHand (MysteryFn Left Hand))
        ",
        );
        let left_hand = layer.syntactic.sym_id("LeftHand").unwrap();
        assert!(
            !layer.has_ancestor_by_name_scoped(left_hand, "Entity", Scope::Base),
            "with no rangeSubclass there is nothing to resolve the term to"
        );
    }

    #[test]
    fn function_term_in_the_child_position_is_still_skipped() {
        let layer = kif_layer(
            "
            (subclass Abstract Entity)
            (subclass Relation Abstract)
            (subclass Function Relation)
            (subclass Object Entity)
            (subclass BodyPart Object)
            (subclass Hand BodyPart)
            (instance BodySideFn Function)
            (rangeSubclass BodySideFn BodyPart)
            (subclass (BodySideFn Left Hand) Hand)
        ",
        );
        let body_part = layer.syntactic.sym_id("BodyPart").unwrap();
        let hand = layer.syntactic.sym_id("Hand").unwrap();
        assert!(
            !layer.has_ancestor_scoped(body_part, hand, Scope::Base),
            "resolving a child-position term would wrongly place the whole \
             range class beneath the parent"
        );
    }
}

#[cfg(test)]
mod term_parent_tests {
    use super::*;
    use crate::types::SourceFile;
    use crate::{KnowledgeBase, TranslationLayer};
    use std::path::PathBuf;

    const TAXONOMY: &str = "
        (subclass Abstract Entity)
        (subclass Relation Abstract)
        (subclass Function Relation)
        (subclass Object Entity)
        (subclass BodyPart Object)
        (subclass Organ Object)
        (subclass Hand BodyPart)
        (instance BodySideFn Function)
        (subclass LeftHand (BodySideFn Left Hand))
    ";

    fn reload(kb: &mut KnowledgeBase<TranslationLayer>, file: &str, text: &str) {
        let source = SourceFile::kif(PathBuf::from(file), text.to_string());
        let r = kb.load_and_promote(source, file);
        assert!(r.ok, "load of {file} failed: {:?}", r.diagnostics);
    }

    fn under(kb: &KnowledgeBase<TranslationLayer>, child: &str, ancestor: &str) -> bool {
        let sem = &kb.layer.semantic;
        let child = sem.syntactic.sym_id(child).expect("child interned");
        sem.has_ancestor_by_name_scoped(child, ancestor, Scope::Base)
    }

    fn tracked(kb: &KnowledgeBase<TranslationLayer>) -> usize {
        kb.layer.semantic.tax_edges.side().term_parents.len()
    }

    #[test]
    fn a_literal_instance_is_no_domain_mismatch_but_a_literal_subclass_is() {
        let mut kb = KnowledgeBase::<TranslationLayer>::new();
        reload(&mut kb, "tax.kif", TAXONOMY);
        let mismatches = |kb: &mut KnowledgeBase<TranslationLayer>, file: &str, text: &str| {
            let source = SourceFile::kif(PathBuf::from(file), text.to_string());
            let r = kb.load_and_promote(source, file);
            r.diagnostics
                .iter()
                .filter(|d| d.code == "domain-mismatch")
                .count()
        };
        assert_eq!(
            mismatches(
                &mut kb,
                "num.kif",
                "(instance 5 Entity)\n(instance \"a\" Entity)"
            ),
            0,
            "a number or a string is an individual"
        );
        assert_eq!(
            mismatches(&mut kb, "bad.kif", "(subclass 5 Entity)"),
            1,
            "a number is not a class"
        );
    }

    #[test]
    fn a_range_declared_later_resolves_the_waiting_root() {
        let mut kb = KnowledgeBase::<TranslationLayer>::new();
        reload(&mut kb, "tax.kif", TAXONOMY);
        assert_eq!(tracked(&kb), 1, "the function-term root is tracked");
        assert!(!under(&kb, "LeftHand", "BodyPart"));

        reload(&mut kb, "range.kif", "(rangeSubclass BodySideFn BodyPart)");
        assert!(under(&kb, "LeftHand", "BodyPart"));
    }

    #[test]
    fn a_changed_or_removed_range_moves_then_drops_the_edge() {
        let mut kb = KnowledgeBase::<TranslationLayer>::new();
        reload(&mut kb, "tax.kif", TAXONOMY);
        reload(&mut kb, "range.kif", "(rangeSubclass BodySideFn BodyPart)");
        assert!(under(&kb, "LeftHand", "BodyPart"));

        reload(&mut kb, "range.kif", "(rangeSubclass BodySideFn Organ)");
        assert!(under(&kb, "LeftHand", "Organ"));
        assert!(!under(&kb, "LeftHand", "BodyPart"));

        reload(&mut kb, "range.kif", "(instance Unrelated Object)");
        assert!(!under(&kb, "LeftHand", "Organ"));
        assert_eq!(tracked(&kb), 1, "the root stays tracked while unresolved");
    }

    #[test]
    fn a_range_inherited_through_subrelation_resolves_the_root() {
        let mut kb = KnowledgeBase::<TranslationLayer>::new();
        reload(
            &mut kb,
            "tax.kif",
            "
            (subclass Object Entity)
            (subclass BodyPart Object)
            (subclass Hand BodyPart)
            (subrelation NearSideFn BodySideFn)
            (subclass LeftHand (NearSideFn Left Hand))
            ",
        );
        assert!(!under(&kb, "LeftHand", "BodyPart"));

        reload(&mut kb, "range.kif", "(rangeSubclass BodySideFn BodyPart)");
        assert!(under(&kb, "LeftHand", "BodyPart"));
    }

    #[test]
    fn removing_the_root_stops_tracking_it() {
        let mut kb = KnowledgeBase::<TranslationLayer>::new();
        reload(&mut kb, "tax.kif", TAXONOMY);
        assert_eq!(tracked(&kb), 1);

        reload(&mut kb, "tax.kif", "(subclass Object Entity)");
        assert_eq!(tracked(&kb), 0);
    }

    #[test]
    fn a_session_root_follows_base_ranges_and_is_dropped_on_retraction() {
        let mut kb = KnowledgeBase::<TranslationLayer>::new();
        reload(
            &mut kb,
            "tax.kif",
            "
            (subclass Object Entity)
            (subclass BodyPart Object)
            (subclass Hand BodyPart)
            ",
        );
        let draft = SourceFile::kif(
            PathBuf::from("draft.kif"),
            "(subclass LeftHand (BodySideFn Left Hand))".to_string(),
        );
        assert!(kb.load(draft, "draft").ok);
        let scope = Scope::Session(session_id("draft"));
        let in_draft = |kb: &KnowledgeBase<TranslationLayer>| {
            let sem = &kb.layer.semantic;
            let left_hand = sem.syntactic.sym_id("LeftHand").expect("interned");
            sem.has_ancestor_by_name_scoped(left_hand, "BodyPart", scope)
        };
        assert_eq!(tracked(&kb), 1);
        assert!(!in_draft(&kb));

        reload(&mut kb, "range.kif", "(rangeSubclass BodySideFn BodyPart)");
        assert!(in_draft(&kb), "a base range resolves the session's root");
        assert!(!under(&kb, "LeftHand", "BodyPart"), "but not in Base");

        reload(&mut kb, "range.kif", "(instance Unrelated Object)");
        assert!(!in_draft(&kb));

        kb.flush_session("draft");
        assert_eq!(tracked(&kb), 0);
    }

    #[test]
    fn only_parent_seat_terms_under_a_taxonomy_head_are_tracked() {
        let mut kb = KnowledgeBase::<TranslationLayer>::new();
        reload(
            &mut kb,
            "tax.kif",
            "
            (subclass Object Entity)
            (subclass (BodySideFn Left Hand) Object)
            (subclass (BodySideFn Left Hand) (BodySideFn Right Hand))
            (part LeftHand (BodySideFn Left Hand))
            (=> (subclass ?X (BodySideFn Left Hand)) (subclass ?X Object))
            ",
        );
        assert_eq!(tracked(&kb), 0);
    }

    #[test]
    fn term_parents_survive_a_side_snapshot_round_trip() {
        let mut kb = KnowledgeBase::<TranslationLayer>::new();
        reload(&mut kb, "tax.kif", TAXONOMY);
        let snap = TaxEdges.snapshot_side(kb.layer.semantic.tax_edges.side());

        let restored = TaxEdgesSide::default();
        TaxEdges.restore_side(&restored, snap);
        assert_eq!(restored.term_parents.len(), 1);
        assert_eq!(
            restored.edges.len(),
            kb.layer.semantic.tax_edges.side().edges.len()
        );
    }
}

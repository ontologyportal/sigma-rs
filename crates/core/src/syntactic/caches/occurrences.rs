//! `syntactic::occurrences` -- reverse index from a symbol *name* to the
//! formulas that mention it (`String -> HashSet<fingerprint>`).
//!
//! Reacts to `FormulaAdded` / `FormulaRemoved` (keyed by formula fingerprint),
//! resolves each fingerprint to its `AstNode` via the `SourceStore`, and
//! records the fingerprint under every symbol name the tree mentions.
//!
//! The positions of a name's occurrences are not stored: they are read off
//! the listed formulas' trees on demand ([`SyntacticLayer::occurrences_of`]).
//!
//! Keyed by symbol *name* (not `SymbolId`): the raw AST carries names.
//! Variables are skipped.
//!
//! There is no compute-on-miss -- a missing key means "no occurrences".

use std::collections::HashSet;
use std::sync::Arc;

use crate::cache::events::{Event, EventKind};
use crate::cache::{EagerMapBehavior, EntryCache};
use crate::syntactic::caches::source::SourceCache;
use crate::syntactic::SyntacticLayer;
use crate::types::Occurrence;
use crate::{AstNode, OccurrenceKind, Span};

/// Behavior for the `syntactic::occurrences` eager keyed index.
#[derive(Debug, Default)]
pub(crate) struct OccurrenceIndex;

impl EagerMapBehavior for OccurrenceIndex {
    type Parent = SyntacticLayer;
    type Key = String;
    type Value = Arc<HashSet<u64>>;
    type Side = ();
    type SideSnapshot = ();

    const NAME: &'static str = "syntactic::occurrences";
    const PAGED: bool = true;

    fn member_ops(&self) -> Option<crate::cache::MemberOps<Self::Value>> {
        Some(crate::cache::MemberOps::new())
    }

    fn consumes(&self) -> &'static [EventKind] {
        &[EventKind::FormulaAdded, EventKind::FormulaRemoved]
    }

    fn reads(&self) -> &'static [&'static str] {
        &[SourceCache::NAME]
    }

    fn react(
        &self,
        parent: &SyntacticLayer,
        events: &[&Event],
        store: &EntryCache<String, Arc<HashSet<u64>>>,
        _side: &(),
    ) -> Vec<Event> {
        for e in events {
            match e {
                Event::FormulaAdded { node, ast, .. } => {
                    let stored;
                    let ast: &AstNode = match ast {
                        Some(ast) => ast,
                        None => match parent.source_ast(*node) {
                            Some(ast) => {
                                stored = ast;
                                &stored
                            }
                            None => continue,
                        },
                    };
                    for name in names_in(ast) {
                        store.add_member(name.to_owned(), *node);
                    }
                }
                Event::FormulaRemoved {
                    node,
                    ast: Some(ast),
                } => {
                    for name in names_in(ast) {
                        store.drop_member(&name.to_owned(), node);
                    }
                }
                Event::FormulaRemoved { node, ast: None } => {
                    // The formula body is unknown: sweep every name.
                    store.retain(|_, formulas| {
                        if formulas.contains(node) {
                            Arc::make_mut(formulas).remove(node);
                        }
                        !formulas.is_empty()
                    });
                }
                _ => {}
            }
        }
        Vec::new()
    }
}

/// Call `visit` with the name, range and role of every non-synthetic
/// `AstNode::Symbol` under `ast`.  The role is `Head` for the first element
/// of a list and `Arg` otherwise.  Lists recurse; variables, operators and
/// literals are passed over.
fn for_each_symbol<'a>(
    ast: &'a AstNode,
    visit: &mut impl FnMut(&'a str, &'a Span, OccurrenceKind),
) {
    let AstNode::List { elements, .. } = ast else {
        return;
    };
    for (i, el) in elements.iter().enumerate() {
        match el {
            AstNode::Symbol { name, span } if !span.is_synthetic() => {
                let kind = if i == 0 {
                    OccurrenceKind::Head
                } else {
                    OccurrenceKind::Arg
                };
                visit(name, span, kind);
            }
            AstNode::List { .. } => for_each_symbol(el, visit),
            _ => {}
        }
    }
}

/// The distinct symbol names `ast` mentions, sorted.
fn names_in(ast: &AstNode) -> Vec<&str> {
    let mut names = Vec::new();
    for_each_symbol(ast, &mut |name, _, _| names.push(name));
    names.sort_unstable();
    names.dedup();
    names
}

impl SyntacticLayer {
    /// Every occurrence of the symbol `name`, read off the formulas that
    /// mention it, in no particular order.
    pub(crate) fn occurrences_of(&self, name: &str) -> Vec<Occurrence> {
        let Some(formulas) = self.occurrences.get(&name.to_owned()) else {
            return Vec::new();
        };
        let mut out = Vec::new();
        for &node in formulas.iter() {
            let Some(ast) = self.source_ast(node) else {
                continue;
            };
            for_each_symbol(&ast, &mut |found, span, kind| {
                if found == name {
                    out.push(Occurrence {
                        node,
                        span: span.clone(),
                        kind,
                    });
                }
            });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    use crate::parse::{OpKind, Span};

    // -- builders -------------------------------------------------------------
    // Each token gets a distinct `offset`, as tokens of a real file have.

    fn sp(file: &str, offset: usize) -> Span {
        Span {
            file: file.into(),
            line: 1,
            col: 1,
            offset,
            end_line: 1,
            end_col: 1,
            end_offset: offset + 1,
        }
    }
    fn sym(name: &str, file: &str, offset: usize) -> AstNode {
        AstNode::Symbol {
            name: name.into(),
            span: sp(file, offset),
        }
    }
    fn var(name: &str, file: &str, offset: usize) -> AstNode {
        AstNode::Variable {
            name: name.into(),
            span: sp(file, offset),
        }
    }
    fn op(kind: OpKind, file: &str, offset: usize) -> AstNode {
        AstNode::Operator {
            op: kind,
            span: sp(file, offset),
        }
    }
    fn list(elems: Vec<AstNode>) -> AstNode {
        AstNode::List {
            elements: elems,
            span: sp("x", 0),
        }
    }

    /// The role `name` plays at its first mention in `ast`.
    fn kind_of(ast: &AstNode, name: &str) -> OccurrenceKind {
        let mut kind = None;
        for_each_symbol(ast, &mut |found, _, k| {
            if found == name && kind.is_none() {
                kind = Some(k);
            }
        });
        kind.expect("name is mentioned")
    }

    // -- the source walk --------------------------------------------------------

    #[test]
    fn names_head_and_args() {
        // (subclass Human Animal)
        let ast = list(vec![
            sym("subclass", "f", 1),
            sym("Human", "f", 2),
            sym("Animal", "f", 3),
        ]);
        assert_eq!(names_in(&ast), ["Animal", "Human", "subclass"]);
        assert_eq!(kind_of(&ast, "subclass"), OccurrenceKind::Head);
        assert_eq!(kind_of(&ast, "Human"), OccurrenceKind::Arg);
        assert_eq!(kind_of(&ast, "Animal"), OccurrenceKind::Arg);
    }

    #[test]
    fn recurses_into_nested_lists_skipping_operators_and_variables() {
        // (=> (instance ?X Dog) (barks ?X))
        let inner1 = list(vec![
            sym("instance", "f", 10),
            var("X", "f", 11),
            sym("Dog", "f", 12),
        ]);
        let inner2 = list(vec![sym("barks", "f", 13), var("X", "f", 14)]);
        let ast = list(vec![op(OpKind::Implies, "f", 9), inner1, inner2]);

        assert_eq!(names_in(&ast), ["Dog", "barks", "instance"]);
        assert_eq!(kind_of(&ast, "instance"), OccurrenceKind::Head);
        assert_eq!(kind_of(&ast, "barks"), OccurrenceKind::Head);
        assert_eq!(kind_of(&ast, "Dog"), OccurrenceKind::Arg);
    }

    #[test]
    fn skips_literals_and_synthetic_spans() {
        // (foo "str" 42 Ghost) where Ghost carries a synthetic span.
        let ast = list(vec![
            sym("foo", "f", 1),
            AstNode::Str {
                value: "str".into(),
                span: sp("f", 2),
            },
            AstNode::Number {
                value: "42".into(),
                span: sp("f", 3),
            },
            AstNode::Symbol {
                name: "Ghost".into(),
                span: Span::synthetic(),
            },
        ]);
        assert_eq!(names_in(&ast), ["foo"]);
    }

    #[test]
    fn a_name_mentioned_twice_is_listed_once() {
        // (equal Dog Dog)
        let ast = list(vec![
            sym("equal", "f", 1),
            sym("Dog", "f", 2),
            sym("Dog", "f", 3),
        ]);
        assert_eq!(names_in(&ast), ["Dog", "equal"]);
    }

    // -- the reactor (FormulaAdded / FormulaRemoved) --------------------------

    /// A layer whose `source` store already holds `nodes` (fingerprint → AST),
    /// as if the `source` reactor had run.
    fn layer_with(nodes: &[(u64, AstNode)]) -> SyntacticLayer {
        let layer = SyntacticLayer::default();
        for (h, ast) in nodes {
            layer.source.update(
                *h,
                crate::syntactic::caches::source::SourceFormula::Tree(Box::new(ast.clone())),
            );
        }
        layer
    }
    fn sess() -> Arc<String> {
        Arc::new("t".to_string())
    }

    #[test]
    fn formula_added_indexes_the_resolved_ast() {
        let layer = layer_with(&[(
            1,
            list(vec![
                sym("subclass", "a", 1),
                sym("Human", "a", 2),
                sym("Animal", "a", 3),
            ]),
        )]);
        let store: EntryCache<String, Arc<HashSet<u64>>> = EntryCache::default();

        OccurrenceIndex.react(
            &layer,
            &[&Event::FormulaAdded {
                node: 1,
                session: sess(),
                ast: None,
            }],
            &store,
            &(),
        );

        assert_eq!(store.get(&"subclass".to_string()).unwrap().len(), 1);
        assert_eq!(store.get(&"Animal".to_string()).unwrap().len(), 1);
        let human = store.get(&"Human".to_string()).expect("Human indexed");
        assert_eq!(human.len(), 1);
        assert!(human.contains(&1), "the name lists its formula");
    }

    #[test]
    fn formula_added_for_unknown_node_is_a_noop() {
        let layer = layer_with(&[]);
        let store: EntryCache<String, Arc<HashSet<u64>>> = EntryCache::default();

        // The formula was removed between emit and now — nothing to index.
        OccurrenceIndex.react(
            &layer,
            &[&Event::FormulaAdded {
                node: 99,
                session: sess(),
                ast: None,
            }],
            &store,
            &(),
        );

        assert!(store.is_empty());
    }

    #[test]
    fn formula_removed_purges_only_that_node() {
        removing_formula_one_leaves_formula_two(None);
    }

    /// With the removed body on the event, only the names it mentions are
    /// visited; the outcome must match the whole-store sweep.
    #[test]
    fn formula_removed_with_its_body_purges_only_that_node() {
        let removed = list(vec![
            sym("subclass", "a", 1),
            sym("Human", "a", 2),
            sym("Animal", "a", 3),
        ]);
        removing_formula_one_leaves_formula_two(Some(Arc::new(removed)));
    }

    fn removing_formula_one_leaves_formula_two(ast: Option<Arc<AstNode>>) {
        // Two formulas both mention `Human`.
        let layer = layer_with(&[
            (
                1,
                list(vec![
                    sym("subclass", "a", 1),
                    sym("Human", "a", 2),
                    sym("Animal", "a", 3),
                ]),
            ),
            (
                2,
                list(vec![
                    sym("instance", "b", 10),
                    sym("Human", "b", 11),
                    sym("Thing", "b", 12),
                ]),
            ),
        ]);
        let store: EntryCache<String, Arc<HashSet<u64>>> = EntryCache::default();
        OccurrenceIndex.react(
            &layer,
            &[
                &Event::FormulaAdded {
                    node: 1,
                    session: sess(),
                    ast: None,
                },
                &Event::FormulaAdded {
                    node: 2,
                    session: sess(),
                    ast: None,
                },
            ],
            &store,
            &(),
        );
        assert_eq!(
            store.get(&"Human".to_string()).unwrap().len(),
            2,
            "Human referenced by both formulas"
        );

        // Drop formula 1.
        OccurrenceIndex.react(
            &layer,
            &[&Event::FormulaRemoved { node: 1, ast }],
            &store,
            &(),
        );

        let human = store
            .get(&"Human".to_string())
            .expect("Human still referenced by formula 2");
        assert_eq!(human.len(), 1);
        assert!(human.contains(&2));
        assert!(
            store.get(&"Animal".to_string()).is_none(),
            "Animal was only in formula 1 -- its now-empty key is dropped"
        );
        assert!(store.get(&"subclass".to_string()).is_none());
        assert!(
            store.get(&"Thing".to_string()).is_some(),
            "formula 2's symbols are untouched"
        );
    }

    // -- full load pipeline (cascade-driven indexing) -------------------------

    #[test]
    fn occurrences_indexed_for_root_symbols() {
        let mut store = SyntacticLayer::default();
        store.load_kif("(subclass Human Animal)", "t.kif");
        let occs = store.occurrences_of("Human");
        assert_eq!(occs.len(), 1);
        assert_eq!(occs[0].kind, OccurrenceKind::Arg);
        assert_eq!((occs[0].span.offset, occs[0].span.end_offset), (10, 15));
        assert_eq!(&*occs[0].span.file, "t.kif");

        assert_eq!(
            store.occurrences_of("subclass")[0].kind,
            OccurrenceKind::Head
        );
    }

    #[test]
    fn occurrences_indexed_through_sub_sentences() {
        let mut store = SyntacticLayer::default();
        store.load_kif("(=> (P ?X) (Q ?X))", "t.kif");
        let p_occs = store.occurrences_of("P");
        let q_occs = store.occurrences_of("Q");
        assert_eq!(p_occs.len(), 1);
        assert_eq!(q_occs.len(), 1);
        assert_eq!(p_occs[0].kind, OccurrenceKind::Head);
        assert_eq!(q_occs[0].kind, OccurrenceKind::Head);
    }

    #[test]
    fn every_mention_in_one_formula_is_an_occurrence() {
        let mut store = SyntacticLayer::default();
        store.load_kif(
            "(instance Rex Dog)\n  (=> (instance ?X Dog) (likes ?X Dog))",
            "t.kif",
        );
        assert_eq!(
            store.occurrences.get(&"Dog".to_string()).map(|f| f.len()),
            Some(2),
            "two formulas mention Dog"
        );
        let mut at: Vec<(u32, u32)> = store
            .occurrences_of("Dog")
            .iter()
            .map(|o| (o.span.line, o.span.col))
            .collect();
        at.sort_unstable();
        assert_eq!(at, [(1, 15), (2, 20), (2, 35)]);
        assert!(store.occurrences_of("Cat").is_empty());
    }

    #[test]
    fn cache_config_disables_occurrences() {
        use crate::cache::CacheConfig;
        let cfg = CacheConfig::default();
        cfg.disable(OccurrenceIndex::NAME);
        let mut store = SyntacticLayer::with_config(&cfg);
        store.load_kif("(subclass Human Animal)", "test");
        // Cache is disabled: occurrences stay empty even after indexing.
        assert!(store.occurrences.get(&"Human".to_string()).is_none());
    }
}

// Unit tests for the source store / reactor and its `Side` reconcile.

use super::*;

// -- builders -------------------------------------------------------------

fn sp(file: &str, line: u32) -> Span {
    Span {
        file: file.into(),
        line,
        col: 1,
        offset: 0,
        end_line: line,
        end_col: 1,
        end_offset: 0,
    }
}
fn node() -> AstNode {
    AstNode::Symbol {
        name: "x".into(),
        span: Span::default(),
    }
}
/// Build a deduped parse from `(fingerprint, file, line)` triples, along with
/// its first-occurrence order (input order, matching `dedup_parse`'s `order`).
fn parse(items: &[(u64, &str, u32)]) -> (HashMap<u64, (AstNode, Span)>, Vec<u64>) {
    let current = items
        .iter()
        .map(|&(h, f, l)| (h, (node(), sp(f, l))))
        .collect();
    let order = items.iter().map(|&(h, _, _)| h).collect();
    (current, order)
}
fn sess() -> Arc<String> {
    Arc::new("sess".to_string())
}

// -- event extractors (Event isn't `PartialEq`, so match on variants) -----

fn added(evs: &[Event]) -> Vec<u64> {
    let mut v: Vec<u64> = evs
        .iter()
        .filter_map(|e| match e {
            Event::FormulaAdded { node, .. } => Some(*node),
            _ => None,
        })
        .collect();
    v.sort_unstable();
    v
}
fn removed(evs: &[Event]) -> Vec<u64> {
    let mut v: Vec<u64> = evs
        .iter()
        .filter_map(|e| match e {
            Event::FormulaRemoved { node, .. } => Some(*node),
            _ => None,
        })
        .collect();
    v.sort_unstable();
    v
}

// -- dedup ----------------------------------------------------------------

#[test]
fn dedup_keeps_first_occurrence_and_warns_on_repeat() {
    let parsed = vec![
        (1u64, node(), sp("a", 1)),
        (1u64, node(), sp("a", 5)), // same fingerprint again within this parse
        (2u64, node(), sp("a", 9)),
    ];
    let (current, order, warnings) = dedup_parse(parsed);
    assert_eq!(current.len(), 2, "the duplicate of formula 1 is dropped");
    assert_eq!(warnings.len(), 1, "exactly one duplicate warning");
    assert!(matches!(&warnings[0], Event::Diagnostic(d) if d.code == "duplicate-formula"));
    assert_eq!(
        current[&1].1.line, 1,
        "the first occurrence (line 1) is canonical"
    );
    assert_eq!(
        order,
        vec![1, 2],
        "first-occurrence order, not insertion-then-dropped order"
    );
}

// -- apply_source: refcount / replacement transitions ---------------------

/// A fresh (nodes store, side) pair.
fn store_side() -> (EntryCache<u64, SourceFormula>, SourceSide) {
    (EntryCache::default(), SourceSide::default())
}

/// Test shim: ordinary (immediate, nothing protected) `apply_source`.
fn apply(
    store: &EntryCache<u64, SourceFormula>,
    side: &SourceSide,
    key: &str,
    session: &Arc<String>,
    parsed: (HashMap<u64, (AstNode, Span)>, Vec<u64>),
) -> Vec<Event> {
    let (current, order) = parsed;
    let parse = Parse {
        formulas: current,
        order: &order,
        text: &SourceText::NONE,
    };
    let parent = crate::syntactic::SyntacticLayer::default();
    apply_source(&parent, store, side, key, session, parse, &HashSet::new())
}

#[test]
fn new_formula_adds_and_stores() {
    let (store, side) = store_side();
    let evs = apply(&store, &side, "a", &sess(), parse(&[(1, "a", 1)]));
    assert_eq!(added(&evs), vec![1]);
    assert!(removed(&evs).is_empty());
    assert!(store.contains_key(&1));
    assert_eq!(side.references.get(&1).unwrap().len(), 1);
    assert!(side.file_hashes.get("a").unwrap().contains(&1));
}

#[test]
fn reingest_unchanged_emits_nothing() {
    let (store, side) = store_side();
    apply(&store, &side, "a", &sess(), parse(&[(1, "a", 1)]));
    let evs = apply(&store, &side, "a", &sess(), parse(&[(1, "a", 1)]));
    assert!(added(&evs).is_empty() && removed(&evs).is_empty());
    assert_eq!(
        side.references.get(&1).unwrap().len(),
        1,
        "still a single reference"
    );
}

#[test]
fn reingest_without_formula_removes_it() {
    let (store, side) = store_side();
    apply(&store, &side, "a", &sess(), parse(&[(1, "a", 1)]));
    let evs = apply(&store, &side, "a", &sess(), parse(&[]));
    assert_eq!(removed(&evs), vec![1]);
    assert!(
        store.is_empty(),
        "node pruned once the last reference is gone"
    );
    assert!(side.references.is_empty());
}

#[test]
fn move_within_file_updates_span_without_event() {
    let (store, side) = store_side();
    apply(&store, &side, "a", &sess(), parse(&[(1, "a", 1)]));
    let evs = apply(&store, &side, "a", &sess(), parse(&[(1, "a", 5)])); // same formula, new line
    assert!(
        added(&evs).is_empty() && removed(&evs).is_empty(),
        "a move is not a KB change"
    );
    let refs = side.references.get(&1).unwrap();
    assert_eq!(refs.len(), 1, "old span retracted, new span added");
    assert!(
        refs.iter().all(|sp| sp.line == 5),
        "reference now points at the new location"
    );
}

#[test]
fn cross_file_share_adds_once_and_removes_when_last_ref_gone() {
    let (store, side) = store_side();
    // file "a" defines formula 1
    assert_eq!(
        added(&apply(&store, &side, "a", &sess(), parse(&[(1, "a", 1)]))),
        vec![1]
    );
    // file "b" also defines formula 1 — already in the KB, so no second add
    let e2 = apply(&store, &side, "b", &sess(), parse(&[(1, "b", 1)]));
    assert!(added(&e2).is_empty(), "shared formula is not re-added");
    assert_eq!(
        side.references.get(&1).unwrap().len(),
        2,
        "referenced by both a and b"
    );
    // remove from a — b still references it, so no FormulaRemoved
    let e3 = apply(&store, &side, "a", &sess(), parse(&[]));
    assert!(removed(&e3).is_empty(), "still referenced by b");
    assert_eq!(side.references.get(&1).unwrap().len(), 1);
    // remove from b — last reference gone — removed
    let e4 = apply(&store, &side, "b", &sess(), parse(&[]));
    assert_eq!(removed(&e4), vec![1]);
    assert!(!store.contains_key(&1) && !side.references.contains_key(&1));
}

// -- parse-error recovery (full load pipeline) ----------------------------
// The KIF parser is error-recovering: the source reactor commits every
// well-formed sentence it recovered, surfacing a diagnostic for the bad one.

#[test]
fn parse_error_preserves_recovered_sentences() {
    let mut store = SyntacticLayer::default();
    let errors = store.load_kif(
        "(subclass Human Animal)\n(\"bad\" head)\n(subclass Dog Animal)",
        "mixed",
    );
    assert!(!errors.is_empty(), "expected a parse error");
    assert_eq!(
        store.by_head("subclass").len(),
        2,
        "recovered sentences should be committed despite the parse error"
    );
    assert!(store.sym_id("Human").is_some());
    assert!(store.sym_id("Dog").is_some());
}

#[test]
fn parse_error_leaves_earlier_files_intact() {
    let mut store = SyntacticLayer::default();
    let ok = store.load_kif("(subclass Human Animal)", "good");
    assert!(ok.is_empty());
    assert_eq!(store.by_head("subclass").len(), 1);

    let errs = store.load_kif("(\"broken\"", "bad");
    assert!(!errs.is_empty());
    assert_eq!(
        store.by_head("subclass").len(),
        1,
        "good file's roots disturbed by bad file's parse failure"
    );
}

// -- what the store keeps per formula (full load pipeline) -----------------

use crate::layer::Layer;

/// How each of `file`'s formulas is kept, in source order.
fn kept(layer: &SyntacticLayer, file: &str) -> Vec<SourceFormula> {
    let mut formulas: Vec<SourceFormula> = layer
        .file_fingerprints(file)
        .into_iter()
        .filter_map(|fp| layer.source.get(&fp))
        .collect();
    formulas.sort_by_key(|formula| formula.span().offset);
    formulas
}

const LAYOUT: &str =
    "; header\n(instance Rex Dog)\n\n  (=> (instance ?X Dog)\n      (attribute ?X Loyal)) (subclass Dog Animal)\n";

#[test]
fn kif_text_is_kept_as_text_and_reproduces_the_parse() {
    let mut layer = SyntacticLayer::default();
    assert!(layer.load_kif(LAYOUT, "t.kif").is_empty());

    let (parsed, errors) = crate::Parser::default().parse(LAYOUT, "t.kif");
    assert!(errors.is_empty());
    let parsed: Vec<AstNode> = parsed
        .into_iter()
        .filter_map(|item| match item {
            DocItem::Stmt(node) => Some(node),
            _ => None,
        })
        .collect();

    let kept = kept(&layer, "t.kif");
    assert_eq!(kept.len(), 3);
    for (formula, node) in kept.into_iter().zip(parsed) {
        let SourceFormula::Text { text, span } = &formula else {
            panic!("kept as a tree: {formula:?}");
        };
        assert_eq!(&**text, &LAYOUT[span.offset..span.end_offset]);
        assert_eq!(layer.source_ast(node.fingerprint()), Some(node));
    }
}

#[test]
fn positions_inside_a_formula_survive_the_text_round_trip() {
    let mut layer = SyntacticLayer::default();
    assert!(layer.load_kif(LAYOUT, "t.kif").is_empty());

    let offset = LAYOUT.find("Loyal").expect("present");
    let rule = layer
        .source_node_at("t.kif", offset)
        .expect("a formula covers it");
    let AstNode::List { elements, span } = &rule else {
        panic!("not a list: {rule:?}");
    };
    assert_eq!((span.line, span.col), (4, 3), "the rule starts mid-line");
    let AstNode::List { elements: then, .. } = &elements[2] else {
        panic!("no consequent");
    };
    let loyal = then[2].span();
    assert_eq!(loyal.offset, offset);
    assert_eq!((loyal.line, loyal.col), (5, 21));
    assert!(
        layer.source_node_at("t.kif", 0).is_none(),
        "a comment is no formula"
    );
}

#[test]
fn a_formula_span_is_read_without_its_tree() {
    let mut layer = SyntacticLayer::default();
    assert!(layer.load_kif(LAYOUT, "t.kif").is_empty());
    let sid = layer.by_head("subclass")[0];
    let span = layer.source_span_of(sid).expect("has a source");
    assert_eq!(
        &LAYOUT[span.offset..span.end_offset],
        "(subclass Dog Animal)"
    );
}

#[test]
fn formulas_without_kif_text_are_kept_as_trees() {
    let (tokens, _) = crate::parse::kif::tokenize("(instance Rex Dog)", "p.kif");
    let (nodes, _) = crate::parse::kif::parse(tokens, "p.kif");
    let mut prebuilt = crate::types::SourceFile::kif("p.kif".into(), String::new());
    prebuilt.prebuilt = Some(nodes);
    let tptp = crate::types::SourceFile {
        parser: crate::Parser::Tptp { options: None },
        ..crate::types::SourceFile::kif("q.p".into(), "fof(a, axiom, p(c)).".to_string())
    };

    let layer = SyntacticLayer::default();
    for source in [prebuilt, tptp] {
        let key = source.key();
        let _ = layer.cascade(vec![Event::SourceAdded {
            session: sess(),
            file: source,
            staged: false,
            part: SourcePart::Whole,
        }]);
        let kept = kept(&layer, &key);
        assert_eq!(kept.len(), 1, "{key}");
        assert!(matches!(kept[0], SourceFormula::Tree(_)), "{key}: {kept:?}");
    }
}

#[test]
fn a_batch_keeps_text_from_the_stretch_it_carries() {
    let (tokens, _) = crate::parse::kif::tokenize(LAYOUT, "t.kif");
    let (nodes, _) = crate::parse::kif::parse(tokens, "t.kif");
    let later: Vec<AstNode> = nodes[1..].to_vec();
    let start = later[0].span().offset;
    let mut batch = crate::types::SourceFile::kif("t.kif".into(), LAYOUT[start..].to_string());
    batch.prebuilt = Some(later.clone());

    let layer = SyntacticLayer::default();
    let _ = layer.cascade(vec![Event::SourceAdded {
        session: sess(),
        file: batch,
        staged: false,
        part: SourcePart::Whole,
    }]);
    let kept = kept(&layer, "t.kif");
    assert_eq!(kept.len(), 2);
    for (formula, node) in kept.into_iter().zip(later) {
        assert!(matches!(formula, SourceFormula::Text { .. }), "{formula:?}");
        assert_eq!(formula.into_tree(), Some(node));
    }
}

#[test]
fn formula_added_carries_the_parsed_tree() {
    let layer = SyntacticLayer::default();
    let outcome = layer.cascade(vec![Event::SourceAdded {
        session: sess(),
        file: crate::types::SourceFile::kif("t.kif".into(), "(instance Rex Dog)".to_string()),
        staged: false,
        part: SourcePart::Whole,
    }]);
    let trees: Vec<_> = outcome
        .emitted
        .iter()
        .filter_map(|event| match event {
            Event::FormulaAdded { node, ast, .. } => Some((*node, ast.clone())),
            _ => None,
        })
        .collect();
    assert_eq!(trees.len(), 1);
    let (fingerprint, tree) = &trees[0];
    assert_eq!(
        tree.as_ref().map(|tree| tree.fingerprint()),
        Some(*fingerprint)
    );
}

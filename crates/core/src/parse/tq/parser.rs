// crates/core/src/parse/tq/parser.rs
//
// TQ (test-query) parser.  A `.kif.tq` file is KIF plus a few harness
// directives.  The parser **reuses the KIF grammar** (`Parser::Kif`) for the
// raw structure — the KIF parser itself stays directive-blind, emitting
// `(query …)`/`(time …)` as ordinary lists — and then classifies each top-level
// form into a [`DocItem`]:
//
//   * `(query F)`         → `DocItem::Stmt(Annotated { Conjecture })`.
//   * `(note ...)`, `(time N)`, `(answer ...)`, `(include ...)`, and the other
//     `DIRECTIVES` -> `DocItem::Meta`.
//   * everything else     → `DocItem::Stmt(Annotated { Hypothesis })`.
//
// [`parse_tq`] returns that `Vec<DocItem>`; [`TestCase::from_doc_items`]
// interprets the directives into harness fields.  Keeping directives as
// `MetaNode`s (not `AstNode` variants) means the logical content never carries
// non-formula nodes into the store.

use crate::parse::ast::{AstNode, OpKind, Role};
use crate::parse::doc::{CommentBlock, DocItem, MetaNode};
use crate::parse::kif;
use crate::parse::kif::error::KifParseError;
use crate::parse::Span;
use crate::TptpLang;
use crate::{DiagResult, ToDiagnostic};

/// Directive head keywords that classify a top-level `(kw …)` list as a
/// [`MetaNode`] rather than a logical statement.  `query` is **not** here —
/// it carries a formula, so it becomes a `Conjecture` statement.  Mirrors
/// SigmaKEE's `InferenceTest.readTestFile`: most translation/prover switches
/// (`regen`, `modusPonens`, ...) have no effect here, but must still never be
/// asserted as hypotheses.  `minLang` and `holUseModals` are honoured.
const DIRECTIVES: &[&str] = &[
    "note",
    "time",
    "answer",
    "include",
    "file",
    "category",
    "minLang",
    "regen",
    "closedWorldAssumption",
    "modusPonens",
    "dropOnePremise",
    "holUseModals",
];

/// True when `name` heads a `.kif.tq` harness form: a [`MetaNode`] directive
/// (see [`DIRECTIVES`]) or the formula-bearing `query` / `ask`.  For editor
/// tooling -- these deserve keyword-class highlighting in test files, where
/// the KB can never classify them.
pub fn is_tq_directive(name: &str) -> bool {
    DIRECTIVES.contains(&name) || matches!(name, "query" | "ask")
}

/// A parsed `.kif.tq` test: its logical content (as role-tagged statements) plus
/// the harness directives.
#[derive(Debug, Clone)]
pub struct TestCase {
    pub file_name: String,
    /// `(note ...)`, else the file name.
    pub note: String,
    /// `(time N)` in seconds, else the harness default.
    pub timeout: u32,
    /// Whether the source carried a `(note ...)` directive (`note` is the file
    /// name otherwise).
    pub note_given: bool,
    /// Whether the source carried a `(time N)` directive (`timeout` is the
    /// harness default otherwise).
    pub time_given: bool,
    /// Every `(category ...)` value, in source order (a directive may name
    /// several, and may repeat).
    pub categories: Vec<String>,
    /// The conjecture, as `Annotated { role: Conjecture, … }` (its `name` is the
    /// query's KIF text, for citations).  `None` if the file has no `(query …)`.
    pub query: Option<AstNode>,
    pub expected_proof: Option<bool>, // true = yes, false = no
    pub expected_answer: Option<Vec<String>>,
    /// Hypotheses, each `Annotated { role: Hypothesis, … }`.
    pub axioms: Vec<AstNode>,
    /// Paths from repeated `include` / `file` directives, in source order,
    /// preserved as metadata without loading files.
    pub includes: Vec<String>,
    /// Minimum external-prover translation language declared by `(minLang ...)`.
    pub min_lang: Option<TptpLang>,
    /// `(holUseModals true)`: translate with the modal (possible-worlds) THF
    /// encoding (`trans/lower_modal.rs`), as SigmaKEE's directive of that name.
    pub use_modals: bool,
    /// The TPTP `% Status : <word>` header pragma, verbatim (`Theorem` /
    /// `Unsatisfiable` / `Satisfiable` / `CounterSatisfiable` / `Open` /
    /// `Unknown` / …), when the source carried a `status` [`MetaNode`].
    /// `None` for `.tq` sources (no such directive) and TPTP files with no
    /// recognized header.
    pub expected_status: Option<String>,
    /// `true` iff the query came from a proper (positive) `conjecture` role —
    /// a TPTP FOF `conjecture`, or a `.tq` `(query …)` directive (also
    /// annotated `Conjecture`) — as opposed to a CNF `negated_conjecture`
    /// (re-wrapped by [`renegate`]) or no conjecture at all.  Distinguishes
    /// the SZS naming convention a caller should use for the outcome:
    /// proper-conjecture reports `Theorem`/`CounterSatisfiable`; CNF /
    /// no-conjecture reports `Unsatisfiable`/`Satisfiable`.
    pub has_fof_conjecture: bool,
    /// Total number of parsed top-level FORMULAS (statements, not harness
    /// directives) in the source document.  The input-completeness gate
    /// compares this against what actually got accounted into the case
    /// (query + support + background) — see `unaccounted_inputs`.
    pub input_formulas: usize,
    /// How many parsed formulas did NOT land in any bucket (query /
    /// support / background) during assembly.  Structurally 0 for
    /// [`from_doc_items`]; a nonzero value poisons any confident
    /// Disproved/Satisfiable verdict downstream (a silently dropped input
    /// formula could be the one that makes the set unsatisfiable).
    pub unaccounted_inputs: usize,
}

impl TestCase {
    /// A synthetic case: one bare conjecture, no hypotheses, no expectations
    /// -- what an ad hoc `ask` builds around a parsed query.
    pub fn conjecture(file_name: impl Into<String>, query: AstNode) -> Self {
        Self {
            file_name: file_name.into(),
            note: String::new(),
            timeout: 0,
            note_given: false,
            time_given: false,
            categories: Vec::new(),
            query: Some(query),
            expected_proof: None,
            expected_answer: None,
            axioms: Vec::new(),
            includes: Vec::new(),
            min_lang: None,
            use_modals: false,
            expected_status: None,
            has_fof_conjecture: false,
            input_formulas: 0,
            unaccounted_inputs: 0,
        }
    }

    /// The hypotheses rendered as newline-joined KIF — for string-based
    /// consumers (TPTP translation, sweep).  Byte-identical to the old
    /// `axioms.join("\n")` since each hypothesis is its bare formula.
    pub fn axiom_kif(&self) -> String {
        self.axioms
            .iter()
            .map(|a| a.formula().to_string())
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The conjecture's KIF text, if any.
    pub fn query_kif(&self) -> Option<String> {
        self.query.as_ref().map(|q| q.formula().to_string())
    }

    /// Assemble a test case from a classified document — `.tq` ([`parse_tq`])
    /// or a role-tagged TPTP parse.  Partition is by logical role:
    ///
    ///   * `Conjecture`        → the query (proved by refutation — negated, then
    ///     saturated against the KB);
    ///   * `NegatedConjecture` → the query too, but re-wrapped in `not` (see
    ///     [`renegate`]) so the prover's refutation negation restores the
    ///     original already-negated goal clause — no "already negated" flag to
    ///     thread through the prove path;
    ///   * `Hypothesis`        → force-included **support** (`axioms`);
    ///   * `Meta`              → harness directives.
    ///
    /// Multiple goal-role statements are ALL kept (TPTP CNF problems
    /// routinely carry many `negated_conjecture` clauses — they are jointly
    /// the negation of the conjecture): the effective query is
    /// `(and C₁ … Cₘ (not (and NC₁ … NCₖ)))`, degenerating to the single
    /// statement / plain [`renegate`] shapes when only one is present.
    /// Overwriting (keeping only the last) would silently drop goal clauses
    /// and turn Unsatisfiable problems into false Satisfiable verdicts.
    ///
    /// Every *other* statement (TPTP `axiom` / `plain` / `definition` / …) is
    /// **not** part of the test obligation — it is the background theory.  Those
    /// `DocItem`s are returned verbatim in the second tuple element for the
    /// caller (e.g. the SDK's TPTP loader) to ingest into the KB as ordinary,
    /// SInE-selectable axioms.  For a `.tq` source — which only ever emits
    /// `Conjecture` / `Hypothesis` — that leftover vec is empty.
    pub fn from_doc_items(items: &[DocItem], file_name: &str) -> (TestCase, Vec<DocItem>) {
        let mut tc = TestCase {
            file_name: file_name.to_string(),
            note: file_name.to_string(),
            timeout: 30,
            note_given: false,
            time_given: false,
            categories: Vec::new(),
            query: None,
            expected_answer: None,
            expected_proof: None,
            axioms: Vec::new(),
            includes: Vec::new(),
            min_lang: None,
            use_modals: false,
            expected_status: None,
            has_fof_conjecture: false,
            input_formulas: 0,
            unaccounted_inputs: 0,
        };
        let mut leftover: Vec<DocItem> = Vec::new();
        let mut conjectures: Vec<AstNode> = Vec::new();
        let mut negated: Vec<AstNode> = Vec::new();
        for item in items {
            match item {
                DocItem::Stmt(node) => {
                    tc.input_formulas += 1;
                    match node.role() {
                        Some(Role::Conjecture) => conjectures.push(node.clone()),
                        Some(Role::NegatedConjecture) => negated.push(node.clone()),
                        Some(Role::Hypothesis) => tc.axioms.push(node.clone()),
                        // Background theory (`axiom`, `plain`, `definition`, …) is
                        // not part of the obligation — hand it back to be ingested
                        // as an ordinary, selectable KB axiom.  A role-less
                        // statement (bare KIF) is tagged `axiom` on the way out so
                        // downstream partitioning sees a uniform annotation.
                        None => leftover.push(DocItem::Stmt(annotate(
                            Role::Axiom,
                            node.clone().strip_annotation(),
                            file_name,
                        ))),
                        Some(_) => leftover.push(item.clone()),
                    }
                }
                DocItem::Meta(m) => tc.apply_directive(m),
            }
        }
        tc.has_fof_conjecture = !conjectures.is_empty();
        let query_stmts = conjectures.len() + negated.len();
        tc.query = match (conjectures.len(), negated.len()) {
            (0, 0) => None,
            // Single goal statement: the long-standing exact shapes.
            (1, 0) => Some(conjectures.pop().unwrap()),
            (0, 1) => Some(renegate(&negated[0], file_name)),
            // Multiple goal statements.  The conjecture is the conjunction of
            // the positive conjectures AND the negation of the conjunction of
            // the `negated_conjecture` statements (per TPTP semantics the NC
            // set is JOINTLY ¬conjecture, so conjecture = ¬(NC₁ ∧ … ∧ NCₖ) —
            // the prover's refutation negation then restores every NC clause
            // into the clause set).
            (_, n) => {
                let mut parts: Vec<AstNode> =
                    conjectures.iter().map(|c| c.formula().clone()).collect();
                if n > 0 {
                    parts.push(negate(conjoin(
                        negated.iter().map(|c| c.formula().clone()).collect(),
                    )));
                }
                Some(annotate(Role::Conjecture, conjoin(parts), file_name))
            }
        };
        // Conservation audit: every parsed formula must be accounted into
        // exactly one bucket.  Structurally 0 today; nonzero would mean a
        // future partition bug silently dropped inputs — recorded so the
        // proving path can withhold confident Disproved/Satisfiable verdicts.
        let accounted = query_stmts + tc.axioms.len() + leftover.len();
        tc.unaccounted_inputs = tc.input_formulas.saturating_sub(accounted);
        (tc, leftover)
    }

    /// Fold one harness directive into the test case.
    fn apply_directive(&mut self, m: &MetaNode) {
        match m.key.as_str() {
            "minLang" => {
                if let Some(lang) = minimum_language(&m.args) {
                    self.min_lang = Some(self.min_lang.map_or(lang, |old| old.at_least(lang)));
                }
            }
            "holUseModals" => {
                self.use_modals = m.args.first().is_some_and(|a| {
                    matches!(
                        directive_text(a).to_ascii_lowercase().as_str(),
                        "true" | "yes"
                    )
                });
            }
            "note" => {
                if let Some(first) = m.args.first() {
                    self.note = directive_text(first);
                    self.note_given = true;
                }
            }
            "time" => {
                let secs = match m.args.first() {
                    Some(AstNode::Number { value, .. }) => value.parse::<f64>().ok(),
                    _ => None,
                };
                if let Some(secs) = secs.filter(|s| s.is_finite() && *s >= 0.0) {
                    self.timeout = secs.round().min(f64::from(u32::MAX)) as u32;
                    self.time_given = true;
                }
            }
            "category" => self.categories.extend(m.args.iter().map(directive_text)),
            "answer" if let Some(AstNode::Symbol { name, .. }) = m.args.first() => {
                match name.to_lowercase().as_str() {
                    "yes" => self.expected_proof = Some(true),
                    "no" => self.expected_proof = Some(false),
                    _ => {
                        self.expected_proof = Some(true);
                        let mut answers = vec![name.clone()];
                        for el in &m.args[1..] {
                            if let AstNode::Symbol { name, .. } = el {
                                answers.push(name.clone());
                            }
                        }
                        self.expected_answer = Some(answers);
                    }
                }
            }
            "include" | "file" if let Some(el) = m.args.first() => {
                self.includes.push(directive_text(el));
            }
            // The TPTP `% Status : <word>` header pragma (see the tokenizer's
            // `record_status_pragma`) — first match wins, mirroring the
            // TPTP convention of one `Status` line per problem file.
            "status"
                if self.expected_status.is_none()
                    && let Some(AstNode::Symbol { name, .. }) = m.args.first() =>
            {
                self.expected_status = Some(name.clone());
            }
            _ => {}
        }
    }
}

/// A directive argument as plain text: a string without its quotes, a symbol
/// by name, anything else as KIF.
fn minimum_language(args: &[AstNode]) -> Option<TptpLang> {
    match args {
        [arg] => match directive_text(arg).as_str() {
            "fof" => Some(TptpLang::Fof),
            "tff" => Some(TptpLang::Tff),
            "thf" => Some(TptpLang::Thf),
            _ => None,
        },
        _ => None,
    }
}

fn directive_text(node: &AstNode) -> String {
    match node {
        AstNode::Str { value, .. } => value.trim_matches('"').to_string(),
        AstNode::Symbol { name, .. } => name.clone(),
        other => other.to_string(),
    }
}

/// Re-present an already-negated `negated_conjecture` (logically ¬C) as a
/// positive `Conjecture` by wrapping its formula in `not`.  The prover negates
/// the query exactly once during refutation, so the stored `(not ¬C)` becomes
/// `¬¬¬C ≡ ¬C` — the original goal clause — back in the refutation set.  This
/// keeps CNF `negated_conjecture` problems on the ordinary conjecture path
/// without an "already negated" flag threaded through `ask` → `prove`.
fn renegate(node: &AstNode, file: &str) -> AstNode {
    let negated = AstNode::List {
        elements: vec![
            AstNode::Operator {
                op: OpKind::Not,
                span: Span::synthetic(),
            },
            node.formula().clone(),
        ],
        span: Span::synthetic(),
    };
    annotate(Role::Conjecture, negated, file)
}

/// The conjunction of `formulas` — the single formula itself when there is
/// exactly one, else `(and f₁ … fₙ)`.  Callers guarantee non-empty.
fn conjoin(mut formulas: Vec<AstNode>) -> AstNode {
    if formulas.len() == 1 {
        return formulas.pop().unwrap();
    }
    let mut elements = vec![AstNode::Operator {
        op: OpKind::And,
        span: Span::synthetic(),
    }];
    elements.extend(formulas);
    AstNode::List {
        elements,
        span: Span::synthetic(),
    }
}

/// `(not f)`.
fn negate(formula: AstNode) -> AstNode {
    AstNode::List {
        elements: vec![
            AstNode::Operator {
                op: OpKind::Not,
                span: Span::synthetic(),
            },
            formula,
        ],
        span: Span::synthetic(),
    }
}

/// Wrap `formula` as a top-level statement with `role`, tagging its source.
fn annotate(role: Role, formula: AstNode, file: &str) -> AstNode {
    let span = formula.span().clone();
    AstNode::Annotated {
        role,
        name: None,
        source: Some(crate::parse::ast::Source::Input {
            file: file.to_string(),
            name: None,
        }),
        formula: Box::new(formula),
        span,
    }
}

/// Parse a `.kif.tq` source into a classified document.  Reuses the KIF grammar
/// (`Parser::Kif`) for the raw nodes, then sorts each top-level form into a
/// [`DocItem`].  Parse errors are forwarded verbatim (positionally independent
/// of the returned items, like every other parser).  The third element is the
/// source's consolidated comment blocks (same side channel as the KIF path).
pub fn parse_tq(
    content: &str,
    file: &str,
) -> (Vec<DocItem>, Vec<KifParseError>, Vec<CommentBlock>) {
    let (tokens, tok_err) = kif::tokenize(content, file);
    let comments = kif::comment_blocks(&tokens);
    let (nodes, parse_err) = kif::parse(tokens, file);
    let items: Vec<_> = nodes.into_iter().map(|n| classify(n, file)).collect();
    let mut errors = tok_err;
    errors.extend(parse_err);
    for item in &items {
        match item {
            DocItem::Meta(m) if m.key == "minLang" && minimum_language(&m.args).is_none() => {
                errors.push(KifParseError::Other {
                    msg: "minLang expects exactly one language: fof, tff, or thf".into(),
                    span: m.span.clone(),
                });
            }
            _ => {}
        }
    }
    (items, errors, comments)
}

/// Classify one raw KIF top-level node into a [`DocItem`].
fn classify(node: AstNode, file: &str) -> DocItem {
    if let AstNode::List { elements, span } = &node {
        if let Some(AstNode::Symbol { name, .. }) = elements.first() {
            match name.as_str() {
                // `(query F)` / `(ask F)` is formula-bearing → a Conjecture
                // statement whose `name` is the query's KIF text (for
                // proof-step citations).
                "query" | "ask" => {
                    if let Some(q) = elements.get(1) {
                        let qname = q.to_string();
                        let mut ann = annotate(Role::Conjecture, q.clone(), file);
                        if let AstNode::Annotated { name, .. } = &mut ann {
                            *name = Some(qname);
                        }
                        return DocItem::Stmt(ann);
                    }
                }
                // Harness directives carry no formula → `Meta`.
                k if DIRECTIVES.contains(&k) => {
                    return DocItem::Meta(MetaNode {
                        key: k.to_string(),
                        args: elements[1..].to_vec(),
                        span: span.clone(),
                    });
                }
                _ => {}
            }
        }
    }
    DocItem::Stmt(annotate(Role::Hypothesis, node, file))
}

/// Parse a `.kif.tq` source straight into a [`TestCase`] — `parse_tq` followed
/// by [`TestCase::from_doc_items`].  Aborts on the first hard parse error.
pub fn parse_test_content(content: &str, file_name: &str) -> DiagResult<TestCase> {
    let (items, mut errors, _) = parse_tq(content, file_name);
    if !errors.is_empty() {
        return Err(errors.remove(0).to_diagnostic().into());
    }
    // `.tq` sources emit only `Conjecture` / `Hypothesis`, so the leftover
    // (background-axiom) vec is always empty here — discard it.
    Ok(TestCase::from_doc_items(&items, file_name).0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parse::Parser;

    #[test]
    fn min_lang_preserves_the_strongest_requirement() {
        for (directives, expected) in [
            ("", None),
            ("(minLang fof)", Some(TptpLang::Fof)),
            ("(minLang tff)", Some(TptpLang::Tff)),
            ("(minLang thf) (minLang tff)", Some(TptpLang::Thf)),
            ("(minLang tff) (minLang fof)", Some(TptpLang::Tff)),
        ] {
            let tc =
                parse_test_content(&format!("{directives} (query (p a))"), "T.kif.tq").unwrap();
            assert_eq!(tc.min_lang, expected);
            assert!(tc.axioms.is_empty());
        }
    }

    #[test]
    fn min_lang_rejects_invalid_or_missing_languages() {
        for directive in [
            "(minLang auto)",
            "(minLang typo)",
            "(minLang tff fof)",
            "(minLang)",
        ] {
            assert!(
                parse_test_content(&format!("{directive} (query (p a))"), "T.kif.tq").is_err(),
                "{directive}"
            );
        }
    }

    #[test]
    fn classifies_axioms_query_and_metadata() {
        let src = "(note \"a test\") (time 12) (answer yes) \
                   (subclass A B) (query (instance x B))";
        let tc = parse_test_content(src, "T.kif.tq").unwrap();
        assert_eq!(tc.note, "a test");
        assert_eq!(tc.timeout, 12);
        assert_eq!(tc.expected_proof, Some(true));
        // One hypothesis, role-tagged.
        assert_eq!(tc.axioms.len(), 1);
        assert!(matches!(tc.axioms[0].role(), Some(Role::Hypothesis)));
        // Query is a Conjecture-tagged statement.
        let q = tc.query.expect("query");
        assert!(matches!(q.role(), Some(Role::Conjecture)));
        assert_eq!(q.formula().to_string(), "(instance x B)");
    }

    // Role-aware partition (the TPTP path): `hypothesis` → support, `axiom`
    // (and other background roles) → leftover for the KB, `conjecture` → query.
    #[test]
    fn from_doc_items_partitions_by_role() {
        let f = |kif: &str| parse_tq(kif, "t").0.into_iter().next().unwrap();
        let k = |kif: &str| {
            Parser::Kif { options: None }
                .parse(kif, "t")
                .0
                .into_iter()
                .next()
                .unwrap()
        };
        let items = vec![
            k("(subclass A B)"),
            f("(instance x A)"),
            f("(ask (instance x B))"),
        ];
        let (tc, leftover) = TestCase::from_doc_items(&items, "t");
        // Only the hypothesis is force-included support.
        assert_eq!(tc.axioms.len(), 1);
        assert!(matches!(tc.axioms[0].role(), Some(Role::Hypothesis)));
        // The `axiom`-role statement is background theory → handed back.
        assert_eq!(leftover.len(), 1);
        assert!(matches!(
            leftover[0].as_stmt().and_then(|n| n.role()),
            Some(Role::Axiom)
        ));
        assert_eq!(tc.query.unwrap().formula().to_string(), "(instance x B)");
    }

    // A `negated_conjecture` (already ¬C) becomes a `Conjecture` query wrapped
    // in an extra `not`, so the prover's refutation negation restores ¬C.
    #[test]
    fn negated_conjecture_is_re_negated_into_the_query() {
        let f = |kif: &str| {
            Parser::Kif { options: None }
                .parse(kif, "t")
                .0
                .into_iter()
                .next()
                .unwrap()
        };
        let neg = f("(not (mammal rex))");
        let s = neg.as_stmt().cloned().unwrap().strip_annotation();
        let items = vec![DocItem::Stmt(annotate(Role::NegatedConjecture, s, "t"))];
        let (tc, leftover) = TestCase::from_doc_items(&items, "t");
        assert!(leftover.is_empty());
        let q = tc.query.expect("query");
        assert!(matches!(q.role(), Some(Role::Conjecture)));
        assert_eq!(q.formula().to_string(), "(not (not (mammal rex)))");
    }

    #[test]
    fn parse_tq_yields_docitems_with_meta_and_stmts() {
        let src = "(note \"a test\") (time 12) (subclass A B) (query (instance x B))";
        let (items, errors, _) = parse_tq(src, "T.kif.tq");
        assert!(errors.is_empty());
        // note + time → Meta; subclass → Stmt(Hypothesis); query → Stmt(Conjecture).
        let metas: Vec<&str> = items
            .iter()
            .filter_map(|i| i.as_meta().map(|m| m.key.as_str()))
            .collect();
        assert_eq!(metas, vec!["note", "time"]);
        let roles: Vec<_> = items
            .iter()
            .filter_map(|i| i.as_stmt().and_then(|n| n.role()))
            .cloned()
            .collect();
        assert_eq!(roles, vec![Role::Hypothesis, Role::Conjecture]);
        // The `time` directive keeps its raw operand for the consumer.
        let time = items
            .iter()
            .find_map(|i| i.as_meta().filter(|m| m.key == "time"))
            .unwrap();
        assert!(matches!(time.args.first(), Some(AstNode::Number { value, .. }) if value == "12"));
    }

    #[test]
    fn sigmakee_switch_directives_are_not_hypotheses() {
        let src = "(minLang thf) (regen true) (holUseModals true) \
                   (closedWorldAssumption yes) (modusPonens no) (dropOnePremise no) \
                   (modalAttribute ?B Obligation) (query (modalAttribute ?B Permission))";
        let tc = parse_test_content(src, "T.kif.tq").unwrap();
        assert_eq!(tc.axioms.len(), 1);
        assert_eq!(
            tc.axioms[0].formula().to_string(),
            "(modalAttribute ?B Obligation)"
        );
        assert_eq!(tc.input_formulas, 2);
        assert!(tc.use_modals);
    }

    #[test]
    fn hol_use_modals_defaults_off_and_reads_its_switch() {
        let off = parse_test_content("(query (p a))", "T.kif.tq").unwrap();
        assert!(!off.use_modals);
        let no = parse_test_content("(holUseModals false) (query (p a))", "T.kif.tq").unwrap();
        assert!(!no.use_modals);
        let yes = parse_test_content("(holUseModals yes) (query (p a))", "T.kif.tq").unwrap();
        assert!(yes.use_modals);
    }

    #[test]
    fn unknown_heads_are_still_hypotheses() {
        let tc = parse_test_content("(minLanguage thf) (query (p a))", "T.kif.tq").unwrap();
        assert_eq!(tc.axioms.len(), 1);
    }
}

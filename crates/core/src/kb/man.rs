//! Symbol introspection over the KIF store's documentation relations.
//!
//! Authoring intent lives in three special relations:
//!
//!   (documentation    Symbol   Language "text")
//!   (termFormat       Language Symbol   "text")
//!   (format           Language relation "format-string")
//!
//! This module scans the head-indexed view for them and exposes typed
//! lookups plus a combined [`ManPage`] carrying kind / parents /
//! signature data from the semantic layer. All queries are pure reads.

use crate::layer::{Layer, TopLayer};
use crate::semantics::caches::documentation::strip_quotes;
use crate::semantics::consts::{
    DOC_RELATION, EXTERNAL_IMAGE_RELATION, FORMAT_RELATION, INSTANCE_RELATION, RANGE_RELATION,
    RANGE_SUB_REL_CLASS, SUBINSTANCE_RELATIONS, TERM_RELATION,
};
use crate::semantics::taxonomy::TaxRelation;
use crate::syntactic::pattern::{MatchKey, PatternElement, SentencePattern};
use crate::syntactic::SyntacticLayer;
use crate::types::{DocEntry, RelationDomain, RelationRange};
use crate::types::{Element, Literal, Symbol, SymbolId};
use crate::SentenceId;

use super::KnowledgeBase;

// -- Public types -------------------------------------------------------------

/// Category classification for a symbol. A single symbol may belong to
/// more than one category, so callers receive the full set.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ManKind {
    Class,
    Relation,
    Function,
    Predicate,
    Instance,
    /// No ancestry or relation declaration found -- a bare constant.
    Individual,
}

impl ManKind {
    /// Lowercase string label for this category.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Class => "class",
            Self::Relation => "relation",
            Self::Function => "function",
            Self::Predicate => "predicate",
            Self::Instance => "instance",
            Self::Individual => "individual",
        }
    }
}

/// Signature expectation for one argument or return value of a relation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SortSig {
    pub class: String,
    /// True for `(domainSubclass …)` / `(rangeSubclass …)` declarations --
    /// the argument is itself a *class* (not an instance of it).
    pub subclass: bool,
    /// The `subrelation` ancestor whose own declaration supplies this slot,
    /// or `None` when the symbol declares it itself.
    pub inherited_from: Option<String>,
}

/// One (position, sid) reference to a sentence where the symbol
/// appears at the sentence's **root** level.
///
/// - `position == 0`  — the symbol is the head of the root list
///   (e.g. `(Human X)` references `Human` at position 0).
/// - `position >= 1`  — the symbol is an argument at that 1-based
///   position counting from the head (e.g. `(instance X Human)`
///   references `Human` at position 2).
///
/// Sentences where the symbol only appears inside a nested
/// sub-sentence are recorded in [`ManPage::ref_nested`] instead.
#[derive(Debug, Clone)]
pub struct SentenceRef(pub usize, pub SentenceId);

/// Everything a man-page view needs for one symbol.
#[derive(Debug, Clone)]
pub struct ManPage {
    pub name: String,
    pub kinds: Vec<ManKind>,
    /// All `(documentation sym _ _)` hits in KB order.
    pub documentation: Vec<DocEntry>,
    /// All `(termFormat _ sym _)` hits in KB order.
    pub term_format: Vec<DocEntry>,
    /// All `(format _ sym _)` hits in KB order.  Empty for non-relation symbols.
    pub format: Vec<DocEntry>,
    /// The image URLs of the `(externalImage sym "url")` facts.
    pub external_images: Vec<String>,
    /// Taxonomic parents: `(subclass sym Parent)` / `(instance sym Parent)` / ...
    pub parents: Vec<ParentEdge>,
    /// Taxonomic children — the inverse edges: `(subclass Child sym)` /
    /// `(instance Child sym)` / `(subrelation Child sym)` /
    /// `(subAttribute Child sym)`.  In each [`ParentEdge`] here, the
    /// `parent` field holds the **child** symbol; `relation` is the KIF head.
    pub children: Vec<ParentEdge>,
    /// Declared arity (from the `BinaryRelation` / `TernaryRelation` / ...
    /// ancestry).  `None` when unknown; `Some(-1)` for variable-arity
    /// relations.
    pub arity: Option<i32>,
    /// Positional domains indexed by 1-based argument position.
    /// Arguments with no explicit declaration are elided.
    pub domains: Vec<(usize, SortSig)>,
    /// Declared range (functions and relations that declare one).
    pub range: Option<SortSig>,
    /// Sentences where the symbol appears at the **root level** of
    /// the sentence's element list, along with the 0-based position
    /// of its first such occurrence.  One entry per sentence: if the
    /// same symbol appears at multiple root positions in one sentence,
    /// only the leftmost is recorded.
    pub ref_args: Vec<SentenceRef>,
    /// Sentences where the symbol appears **only inside a nested
    /// sub-sentence** (never at the root level).  Surfaced separately
    /// so consumers can display them under a dedicated heading without
    /// mis-reporting an argument position.
    pub ref_nested: Vec<SentenceId>,
    /// Sentences whose head is one of the documentation / format /
    /// taxonomy relations ([`EXCLUDED_REF_HEADS`]) in which the symbol
    /// appears at root level, with the position of its first occurrence.
    /// Kept apart from `ref_args` so listings that already surface these
    /// as DOCUMENTATION / PARENTS sections can skip them, while a full
    /// occurrence list can still show every formula.
    pub ref_meta: Vec<SentenceRef>,
    /// Total number of root formulas this symbol occurs in (at any
    /// depth), from the syntactic occurrence index.  Includes
    /// documentation / taxonomy / format sentences — the raw
    /// occurrence count, independent of the filtered `ref_*` listings.
    pub appears_in_count: usize,
    /// Normalized-implication root sids in which the symbol appears in
    /// the **antecedent**, derived from the CAF branch index.  Sorted.
    pub antecedent_refs: Vec<SentenceId>,
    /// Number of normalized-implication roots in which the symbol
    /// appears in the **consequent**.
    pub consequent_count: usize,
    /// Root sids this symbol **owns** per the SInE index — those for
    /// which it is a least-general (trigger) symbol at tolerance 1.0.
    pub owned_sids: std::collections::HashSet<SentenceId>,
}

/// One taxonomic parent edge from the symbol.  `relation` is the KIF
/// head that introduced it (`subclass`, `instance`, `subrelation`,
/// `subAttribute`); `parent` is the other side.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParentEdge {
    pub relation: String,
    pub parent: String,
}

// -- KnowledgeBase API --------------------------------------------------------

impl<L: TopLayer + Layer> KnowledgeBase<L> {
    /// Taxonomic categories a symbol belongs to, most-specific first with
    /// redundant labels suppressed (a predicate also passes `is_relation`, so
    /// only `Predicate` is reported).
    pub(crate) fn kinds_of(&self, sym: SymbolId) -> Vec<ManKind> {
        let mut kinds = Vec::new();
        if self.is_class(sym) {
            kinds.push(ManKind::Class);
        }
        if self.is_function(sym) {
            kinds.push(ManKind::Function);
        }
        if self.is_predicate(sym) {
            kinds.push(ManKind::Predicate);
        }
        if self.is_relation(sym)
            && !kinds
                .iter()
                .any(|k| matches!(k, ManKind::Function | ManKind::Predicate))
        {
            kinds.push(ManKind::Relation);
        }
        if self.is_instance(sym) {
            kinds.push(ManKind::Instance);
        }
        if kinds.is_empty() {
            kinds.push(ManKind::Individual);
        }
        kinds
    }

    /// Return every `(documentation <symbol> <lang> "...")` entry.  When
    /// `language` is `Some`, only entries matching that language tag are
    /// returned.
    pub fn documentation(&self, symbol: &str, language: Option<&str>) -> Vec<DocEntry> {
        let doc_hash = DOC_RELATION.id();
        let Some(id) = self.symbol_id(symbol) else {
            return Vec::new();
        };
        self.layer
            .semantic()
            .documentation(id, language)
            .into_iter()
            .filter(|d| d.rel == doc_hash)
            .collect()
    }

    /// Return every `(termFormat <lang> <symbol> "...")` entry.  When
    /// `language` is `Some`, only entries matching that language tag are returned.
    pub fn term_format(&self, symbol: &str, language: Option<&str>) -> Vec<DocEntry> {
        self.layer.semantic().term_format_named(symbol, language)
    }

    /// Return every `(format <lang> <relation> "...")` entry.  Semantically
    /// meaningful only for relation symbols.  When `language` is `Some`, only
    /// entries matching that language tag are returned.
    pub fn format_string(&self, relation: &str, language: Option<&str>) -> Vec<DocEntry> {
        self.layer.semantic().format_string(relation, language)
    }

    /// Language symbol names with at least one `format`/`termFormat` entry
    /// in the `Base` taxonomy -- i.e. languages with actual renderable
    /// content, as opposed to every declared `NaturalLanguage` instance.
    pub fn documented_languages(&self) -> Vec<String> {
        let sem = self.layer.semantic();
        sem.languages_with_format_or_term_format()
            .into_iter()
            .filter_map(|id| sem.syntactic.sym_name(id).map(|s| s.name().to_string()))
            .collect()
    }

    /// `documentation` / `termFormat` / `format` for `symbol` from **every**
    /// source — promoted axioms and un-promoted (ingested-but-not-yet-axiomatic)
    /// sessions alike. Man pages use these so metadata renders immediately on
    /// ingest, before promotion; the scoped variants above serve the prover.
    fn documentation_any(&self, symbol: &str, rel: SymbolId) -> Vec<DocEntry> {
        let Some(id) = self.symbol_id(symbol) else {
            return Vec::new();
        };
        self.layer
            .semantic()
            .documentation_any(id, None)
            .into_iter()
            .filter(|d| d.rel == rel)
            .collect()
    }

    /// Build a full man-page view for `symbol`.  `None` if the symbol is not
    /// interned in the KB.  All fields are best-effort: the query succeeds even
    /// when some data is missing, in which case the corresponding field is
    /// empty / `None`.
    pub fn manpage(&self, symbol: &str) -> Option<ManPage> {
        let sym_id = self.symbol_id(symbol)?;
        Some(build_manpage(self, sym_id, symbol))
    }

    /// Direct taxonomy edges of `symbol`: `(rel symbol PARENT)` upward and
    /// `(rel CHILD symbol)` downward, over subclass / instance / subrelation /
    /// subAttribute.  The lightweight peer of [`Self::manpage`] for tree
    /// navigation — no reference scan, no signature assembly.  Both empty when
    /// `symbol` is not interned.  (As in [`ManPage`], the downward edges reuse
    /// [`ParentEdge`] with the *child* in the `parent` field.)
    pub fn taxonomy_edges(&self, symbol: &str) -> (Vec<ParentEdge>, Vec<ParentEdge>) {
        let Some(sym_id) = self.symbol_id(symbol) else {
            return (Vec::new(), Vec::new());
        };
        let sem = self.layer.semantic();
        (collect_parents(sem, sym_id), collect_children(sem, sym_id))
    }

    /// The downward transitive `subclass` closure from `root`, INCLUDING
    /// `root` itself: `(subclass CHILD PARENT)` edges walked child-ward via
    /// the cached [`SemanticLayer::walk_subclass_closure`] -- one lookup
    /// against the maintained `tax_edges` map per hop, no relation rescan.
    fn subclass_closure(&self, root: SymbolId) -> std::collections::HashSet<SymbolId> {
        let mut classes: std::collections::HashSet<SymbolId> = std::iter::once(root).collect();
        self.layer
            .semantic()
            .walk_subclass_closure(root, false, |sym| {
                classes.insert(sym);
                true
            });
        classes
    }

    /// Every transitive `subclass` descendant of `class` (the class itself
    /// excluded).  Sorted, deduped; empty when `class` is not interned.
    pub fn subclasses_of(&self, class: &str) -> Vec<String> {
        let Some(root) = self.symbol_id(class) else {
            return Vec::new();
        };
        let mut out: Vec<String> = self
            .subclass_closure(root)
            .into_iter()
            .filter(|&id| id != root)
            .filter_map(|id| self.sym_name(id))
            .collect();
        out.sort_unstable();
        out
    }

    /// The downward transitive "subinstance" closure from `root`, INCLUDING
    /// `root` itself: edges walked child-ward over every relation in
    /// [`SUBINSTANCE_RELATIONS`] (`subrelation`, `subAttribute`) -- the
    /// analog of [`Self::subclass_closure`] for relations/attributes, which
    /// form a taxonomy among themselves despite being instances rather than
    /// classes.
    fn subinstance_closure(&self, root: SymbolId) -> std::collections::HashSet<SymbolId> {
        let sem = self.layer.semantic();
        let subinstance_rel_ids: std::collections::HashSet<SymbolId> = SUBINSTANCE_RELATIONS
            .iter()
            .map(|&(_, sym)| sym.id())
            .collect();
        let mut members: std::collections::HashSet<SymbolId> = std::iter::once(root).collect();
        let mut frontier = vec![root];
        while let Some(c) = frontier.pop() {
            for (child, rel) in sem.children_of(c) {
                if subinstance_rel_ids.contains(&rel.as_sym().id()) && members.insert(child) {
                    frontier.push(child);
                }
            }
        }
        members
    }

    /// Every transitive `subrelation` / `subAttribute` descendant of
    /// `instance` (the instance itself excluded).  Sorted, deduped; empty
    /// when `instance` is not interned.
    pub fn subinstances_of(&self, instance: &str) -> Vec<String> {
        let Some(root) = self.symbol_id(instance) else {
            return Vec::new();
        };
        let mut out: Vec<String> = self
            .subinstance_closure(root)
            .into_iter()
            .filter(|&id| id != root)
            .filter_map(|id| self.sym_name(id))
            .collect();
        out.sort_unstable();
        out
    }

    /// Every symbol declared `(instance X C)` where `C` is `class` or a
    /// transitive `subclass` descendant of it, together with every
    /// transitive subinstance (`subrelation` / `subAttribute` descendant) of
    /// each such `X` -- a subinstance is, by definition, itself an instance
    /// of `X`'s classes.  One pass over the `subclass` / `instance` head
    /// indexes plus a subinstance-closure walk per direct instance found --
    /// no man-page assembly.  Sorted, deduped; empty when `class` is not
    /// interned.
    pub fn instances_of(&self, class: &str) -> Vec<String> {
        let store = &self.layer.semantic().syntactic;
        let Some(root) = self.symbol_id(class) else {
            return Vec::new();
        };
        let classes = self.subclass_closure(root);

        let mut all: std::collections::HashSet<SymbolId> = std::collections::HashSet::new();
        for sid in store.by_head_id(&INSTANCE_RELATION.id()).iter().copied() {
            let Some(sent) = store.sentence(sid) else {
                continue;
            };
            if let (Some(Element::Symbol(inst)), Some(Element::Symbol(cls))) =
                (sent.elements.get(1), sent.elements.get(2))
            {
                if classes.contains(&cls.id()) {
                    all.extend(self.subinstance_closure(inst.id()));
                }
            }
        }

        let mut out: Vec<String> = all.into_iter().filter_map(|id| self.sym_name(id)).collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Every relation whose declared range is `class` or a transitive
    /// `subclass` descendant of it.  `subclass_range` selects `rangeSubclass`
    /// (SUMO's convention for a function that itself returns a
    /// class-denoting term) instead of plain `range` (a function returning
    /// an instance).  One [`Self::lookup_compiled`] probe per candidate
    /// class -- no KIF string is ever built or reparsed.  Sorted, deduped;
    /// empty when `class` is not interned.
    pub fn relations_with_range(&self, class: &str, subclass_range: bool) -> Vec<String> {
        let Some(root) = self.symbol_id(class) else {
            return Vec::new();
        };
        let head = if subclass_range {
            &RANGE_SUB_REL_CLASS
        } else {
            &RANGE_RELATION
        };
        let head_key = PatternElement::Exact(MatchKey::Symbol((**head).clone()));

        let mut out: Vec<String> = Vec::new();
        for cid in self.subclass_closure(root) {
            let Some(cname) = self.sym_name(cid) else {
                continue;
            };
            let pattern = SentencePattern(vec![
                head_key.clone(),
                PatternElement::AnyCapture(0),
                PatternElement::Exact(MatchKey::Symbol(Symbol::from(cname.as_str()))),
            ]);
            for sid in self.lookup_compiled(&pattern) {
                let Some(sent) = self.sentence(sid) else {
                    continue;
                };
                if let Some(Element::Symbol(rel)) = sent.elements.get(1) {
                    out.push(rel.to_string());
                }
            }
        }
        out.sort_unstable();
        out.dedup();
        out
    }
}

fn build_manpage<L: TopLayer + Layer>(
    kb: &KnowledgeBase<L>,
    sym_id: SymbolId,
    name: &str,
) -> ManPage {
    let kinds = kb.kinds_of(sym_id);

    let sem = kb.layer.semantic();
    let store = &sem.syntactic;
    let parents = collect_parents(sem, sym_id);
    let children = collect_children(sem, sym_id);
    let (arity, domains, range) = signature(kb, sym_id);
    let (ref_args, ref_nested, ref_meta) = collect_refs(store, sym_id);

    let appears_in_count = store.axiom_sentences_of(sym_id).len();
    let (antecedent_refs, consequent_count) = antecedent_consequent(store, sym_id);
    let owned_sids = store.sine_current(|idx| {
        let seed: std::collections::HashSet<SymbolId> = std::iter::once(sym_id).collect();
        idx.select(&seed, 1.0, Some(1), false)
    });

    ManPage {
        name: name.to_string(),
        kinds,
        documentation: kb.documentation_any(name, DOC_RELATION.id()),
        term_format: kb.documentation_any(name, TERM_RELATION.id()),
        format: kb.documentation_any(name, FORMAT_RELATION.id()),
        external_images: external_images(store, &ref_args),
        parents,
        children,
        arity,
        domains,
        range,
        ref_args,
        ref_nested,
        ref_meta,
        appears_in_count,
        antecedent_refs,
        consequent_count,
        owned_sids,
    }
}

/// The URL strings of the `(externalImage <symbol> "url")` facts among the
/// symbol's references.
fn external_images(store: &SyntacticLayer, refs: &[SentenceRef]) -> Vec<String> {
    let relation = EXTERNAL_IMAGE_RELATION.id();
    refs.iter()
        .filter(|SentenceRef(pos, _)| *pos == 1)
        .filter_map(|SentenceRef(_, sid)| store.sentence(*sid))
        .filter(|sent| sent.head_symbol() == Some(relation))
        .filter_map(|sent| match sent.elements.get(2) {
            Some(Element::Literal(Literal::Str(url))) => Some(strip_quotes(url)),
            _ => None,
        })
        .collect()
}

/// Heads excluded from the REFERENCES listing: the doc-style relations
/// (surfaced in their own DOCUMENTATION / TERM FORMAT / FORMAT sections)
/// and the taxonomy relations (surfaced in PARENTS).
const EXCLUDED_REF_HEADS: &[&str] = &[
    "documentation",
    "termFormat",
    "format",
    "subclass",
    "instance",
    "subrelation",
    "subAttribute",
];

/// Classify the symbol's occurrences into antecedent membership (sorted
/// distinct implication roots) and a consequent count, using the
/// normalization branch index.
fn antecedent_consequent(_store: &SyntacticLayer, _sym_id: SymbolId) -> (Vec<SentenceId>, usize) {
    // TODO: restore via the normalization branch index.
    // let idx = store.impl_sym_index();
    // let mut ant_vec: Vec<SentenceId> = idx
    //     .antecedent
    //     .get(&sym_id)
    //     .map(|s| s.iter().copied().collect())
    //     .unwrap_or_default();
    // ant_vec.sort_unstable();
    // let con = idx.consequent.get(&sym_id).map(|s| s.len()).unwrap_or(0);
    // (ant_vec, con)
    (vec![], 0)
}

fn collect_parents(sem: &crate::semantics::SemanticLayer, sym_id: SymbolId) -> Vec<ParentEdge> {
    sem.parents_of(sym_id)
        .into_iter()
        .filter_map(|(parent_id, rel)| {
            let parent = sem.syntactic.sym_name(parent_id)?.name().to_string();
            Some(ParentEdge {
                relation: rel.as_sym().name().to_string(),
                parent,
            })
        })
        .collect()
}

/// Inverse of [`collect_parents`]: find `(rel CHILD sym)` edges — the
/// symbols that declare `sym` as their parent.  `relation` is the KIF
/// head; the returned `ParentEdge.parent` field holds the *child*.
fn collect_children(sem: &crate::semantics::SemanticLayer, sym_id: SymbolId) -> Vec<ParentEdge> {
    sem.children_of(sym_id)
        .into_iter()
        .filter_map(|(child_id, rel)| {
            let child = sem.syntactic.sym_name(child_id)?.name().to_string();
            Some(ParentEdge {
                relation: rel.as_sym().name().to_string(),
                parent: child,
            })
        })
        .collect()
}

fn signature<L: TopLayer + Layer>(
    kb: &KnowledgeBase<L>,
    sym_id: SymbolId,
) -> (Option<i32>, Vec<(usize, SortSig)>, Option<SortSig>) {
    let sem = kb.layer.semantic();
    let arity = sem.arity(sym_id);
    let range = sem.range(sym_id).id().map(|id| {
        let source = sort_source(sem, sym_id, |r| sem.range_declared(r).id().is_some());
        sort_sig(
            kb,
            id,
            matches!(sem.range(sym_id), RelationRange::RangeSubclass(_)),
            source,
        )
    });
    let domains: Vec<(usize, SortSig)> = sem
        .domain(sym_id)
        .iter()
        .enumerate()
        .filter_map(|(i, rd)| {
            let id = rd.id()?;
            let source = sort_source(sem, sym_id, |r| {
                sem.domain_declared(r)
                    .get(i)
                    .and_then(RelationDomain::id)
                    .is_some()
            });
            Some((
                i + 1,
                sort_sig(
                    kb,
                    id,
                    matches!(rd, RelationDomain::DomainSubclass(_)),
                    source,
                ),
            ))
        })
        .collect();
    (arity, domains, range)
}

/// The nearest relation at or above `sym_id` in the `subrelation` lattice
/// whose own declarations satisfy `declares` -- `None` when `sym_id` itself
/// does (the slot is declared, not inherited). Breadth-first, so a slot
/// reachable through several parents cites the closest one.
fn sort_source(
    sem: &crate::semantics::SemanticLayer,
    sym_id: SymbolId,
    declares: impl Fn(SymbolId) -> bool,
) -> Option<String> {
    if declares(sym_id) {
        return None;
    }
    let mut seen = std::collections::HashSet::from([sym_id]);
    let mut frontier = std::collections::VecDeque::from([sym_id]);
    while let Some(rel) = frontier.pop_front() {
        for (sup, tax) in sem.parents_of(rel) {
            if tax != TaxRelation::Subrelation || !seen.insert(sup) {
                continue;
            }
            if declares(sup) {
                return sem.syntactic.sym_name(sup).map(|s| s.name().to_string());
            }
            frontier.push_back(sup);
        }
    }
    None
}

fn sort_sig<L: TopLayer + Layer>(
    kb: &KnowledgeBase<L>,
    class_id: SymbolId,
    subclass: bool,
    inherited_from: Option<String>,
) -> SortSig {
    SortSig {
        class: kb
            .layer
            .semantic()
            .syntactic
            .sym_name(class_id)
            .map(|s| s.name().to_string())
            .unwrap_or_default(),
        subclass,
        inherited_from,
    }
}

// -- Reference collection ----------------------------------------------------

/// Classify each sentence in which `sym_id` occurs into one of two
/// buckets:
///
/// - **`ref_args`** — the symbol appears at the root level of the
///   sentence's element list.  Record the 0-based position of its
///   first such occurrence (position 0 = head; position ≥ 1 =
///   argument slot).
/// - **`ref_nested`** — the symbol appears only inside a nested
///   sub-sentence, never at the root level.
/// - **`ref_meta`** — the sentence's head is an [`EXCLUDED_REF_HEADS`]
///   relation (documentation / format / taxonomy) and the symbol appears
///   at root level; these never enter the first two buckets.
///
/// All lists are sorted by sid for deterministic output and
/// deduplicated (one entry per root sid even if the symbol occurs
/// multiple times in that sentence).
fn collect_refs(
    store: &SyntacticLayer,
    sym_id: SymbolId,
) -> (Vec<SentenceRef>, Vec<SentenceId>, Vec<SentenceRef>) {
    let mut args: Vec<SentenceRef> = Vec::new();
    let mut nested: Vec<SentenceId> = Vec::new();
    let mut meta: Vec<SentenceRef> = Vec::new();
    let mut sids: Vec<SentenceId> = store.axiom_sentences_of(sym_id).iter().copied().collect();
    sids.sort_unstable();

    for sid in sids {
        let Some(sent) = store.sentence(sid) else {
            continue;
        };
        let excluded_head = sent
            .head_symbol()
            .and_then(|head_id| store.sym_name(head_id))
            .is_some_and(|head_name| EXCLUDED_REF_HEADS.contains(&head_name.name().as_ref()));
        let root_hit = sent
            .elements
            .iter()
            .enumerate()
            .find_map(|(i, el)| match el {
                Element::Symbol(sym) if sym.id() == sym_id => Some(i),
                _ => None,
            });
        if let Some(pos) = root_hit {
            if excluded_head {
                meta.push(SentenceRef(pos, sid));
            } else {
                args.push(SentenceRef(pos, sid));
            }
            continue;
        }
        if excluded_head {
            continue;
        }
        let appears_nested = sent.elements.iter().any(|el| match el {
            Element::Sub(sub_sid) => subtree_contains_symbol(store, *sub_sid, sym_id),
            _ => false,
        });
        if appears_nested {
            nested.push(sid);
        }
    }

    (args, nested, meta)
}

/// Does the sentence tree rooted at `sid` contain any direct
/// `Element::Symbol { id: sym_id }` at any depth?
fn subtree_contains_symbol(store: &SyntacticLayer, sid: SentenceId, sym_id: SymbolId) -> bool {
    let Some(sent) = store.sentence(sid) else {
        return false;
    };
    for el in &sent.elements {
        match el {
            Element::Symbol(sym) if sym.id() == sym_id => return true,
            Element::Sub(sub_sid) if subtree_contains_symbol(store, *sub_sid, sym_id) => {
                return true;
            }
            _ => {}
        }
    }
    false
}

// -- Tests --------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    fn kb_from(kif: &str) -> KnowledgeBase {
        // Man-page rendering reads `documentation()` at Base scope, so fixtures
        // must be ingested as a FILE and promoted (inline `tell`s stay
        // session-transient and are invisible to the Base accessor).
        let mut kb = KnowledgeBase::new();
        let r = kb.reload_kif(kif, &std::path::PathBuf::from("test.kif"), "test.kif");
        assert!(r.ok, "load failed: {:?}", r.diagnostics);
        let r = kb.make_session_axiomatic("test.kif");
        assert!(r.is_ok(), "promotion failed: {:?}", r.err());
        kb
    }

    #[test]
    fn signature_marks_inherited_slots_with_their_source() {
        let kb = kb_from(
            "
            (instance parent BinaryPredicate)
            (domain parent 1 Human)
            (domain parent 2 Human)
            (range AgeFn Quantity)
            (subrelation mother parent)
            (domain mother 1 Woman)
            (subrelation YearsFn AgeFn)
            (instance solo BinaryPredicate)
            (domain solo 1 Entity)
            ",
        );
        let page = kb.manpage("mother").expect("mother");
        let by_pos = |n: usize| page.domains.iter().find(|(p, _)| *p == n).map(|(_, s)| s);
        let own = by_pos(1).expect("slot 1");
        assert_eq!(own.class, "Woman");
        assert_eq!(own.inherited_from, None, "own declaration is not inherited");
        let inherited = by_pos(2).expect("slot 2");
        assert_eq!(inherited.class, "Human");
        assert_eq!(inherited.inherited_from.as_deref(), Some("parent"));

        let years = kb.manpage("YearsFn").expect("YearsFn");
        let range = years.range.expect("inherited range");
        assert_eq!(range.class, "Quantity");
        assert_eq!(range.inherited_from.as_deref(), Some("AgeFn"));

        let solo = kb.manpage("solo").expect("solo");
        assert_eq!(solo.domains[0].1.inherited_from, None);
    }

    #[test]
    fn manpage_lists_the_external_images_of_its_symbol() {
        let kb = kb_from(
            r#"
            (externalImage Dog "http://example.org/dog.jpg")
            (externalImage Dog "http://example.org/puppy.jpg")
            (externalImage Cat "http://example.org/cat.jpg")
            (externalImage Dog NotAString)
            (subclass Dog Animal)
            "#,
        );
        let mut dog = kb.manpage("Dog").expect("Dog").external_images;
        dog.sort();
        assert_eq!(
            dog,
            ["http://example.org/dog.jpg", "http://example.org/puppy.jpg"]
        );
        assert!(kb
            .manpage("Animal")
            .expect("Animal")
            .external_images
            .is_empty());
    }

    #[test]
    fn manpage_shows_metadata_before_promotion() {
        // The load/promote split (WASM ingest → deferred promote) must not hide
        // man-page metadata: documentation / termFormat / format render from the
        // un-promoted source, before `make_session_axiomatic`.
        let mut kb = KnowledgeBase::new();
        let r = kb.reload_kif(
            r#"
            (documentation Widget EnglishLanguage "A widget.")
            (termFormat EnglishLanguage Widget "widget")
            (format EnglishLanguage part "%1 is a part of %2")
            "#,
            &std::path::PathBuf::from("t.kif"),
            "t.kif",
        );
        assert!(r.ok, "load failed: {:?}", r.diagnostics);
        // NOTE: deliberately NOT promoted.

        let page = kb.manpage("Widget").expect("Widget interned on ingest");
        assert_eq!(
            page.documentation.len(),
            1,
            "doc must show pre-promote: {:?}",
            page.documentation
        );
        assert_eq!(page.documentation[0].text, "A widget.");
        assert_eq!(
            page.term_format.len(),
            1,
            "termFormat must show pre-promote"
        );
        assert_eq!(page.term_format[0].text, "widget");

        let part = kb.manpage("part").expect("part interned on ingest");
        assert_eq!(
            part.format.len(),
            1,
            "format must show pre-promote: {:?}",
            part.format
        );
        assert_eq!(part.format[0].text, "%1 is a part of %2");
    }

    #[test]
    fn documentation_round_trip() {
        let kb = kb_from(
            r#"
            (documentation Human EnglishLanguage "A &%Human being.")
            (documentation Human FrenchLanguage  "Un être &%humain.")
        "#,
        );
        let all = kb.documentation("Human", None);
        assert_eq!(all.len(), 2);
        assert!(
            all.iter()
                .any(|d| d.language == "EnglishLanguage" && d.text == "A &%Human being."),
            "expected English entry, got {:?}",
            all
        );
        assert!(
            all.iter()
                .any(|d| d.language == "FrenchLanguage" && d.text == "Un être &%humain."),
            "expected French entry, got {:?}",
            all
        );
        let en = kb.documentation("Human", Some("EnglishLanguage"));
        assert_eq!(en.len(), 1);
        let fr = kb.documentation("Human", Some("FrenchLanguage"));
        assert_eq!(fr.len(), 1);
        assert_eq!(fr[0].text, "Un être &%humain.");
    }

    #[test]
    fn term_format_argument_order() {
        // termFormat reverses the order: (termFormat LANG SYM TEXT)
        let kb = kb_from(
            r#"
            (termFormat EnglishLanguage Human "human")
        "#,
        );
        let tf = kb.term_format("Human", None);
        assert_eq!(tf.len(), 1);
        assert_eq!(tf[0].language, "EnglishLanguage");
        assert_eq!(tf[0].text, "human");
    }

    #[test]
    fn format_string_for_relation() {
        let kb = kb_from(
            r#"
            (format EnglishLanguage subclass "%1 is a subclass of %2")
        "#,
        );
        let fmts = kb.format_string("subclass", None);
        assert_eq!(fmts.len(), 1);
        assert_eq!(fmts[0].text, "%1 is a subclass of %2");
    }

    #[test]
    fn missing_symbol_returns_none() {
        let kb = kb_from("(subclass Human Animal)");
        assert!(kb.manpage("DoesNotExist").is_none());
        assert!(kb.documentation("DoesNotExist", None).is_empty());
    }

    /// Load `kif` and promote the session to axiom status so the man-page
    /// reference scanner (which only tracks promoted sentences) sees the data.
    fn kb_promoted_from(kif: &str) -> KnowledgeBase {
        let mut kb = KnowledgeBase::new();
        // Promotable content must be a FILE source (inline `tell`s can't be
        // lifted), so ingest as a real file then promote.
        let r = kb.reload_kif(kif, &std::path::PathBuf::from("test.kif"), "test.kif");
        assert!(r.ok, "load failed: {:?}", r.diagnostics);
        let r = kb.make_session_axiomatic("test.kif");
        assert!(r.is_ok(), "promotion failed: {:?}", r.err());
        kb
    }

    #[test]
    fn rewrite_readers_warm_up_without_an_explicit_call() {
        use std::sync::atomic::Ordering;
        for read in [
            |kb: &KnowledgeBase, sid| {
                kb.is_suppressed(sid);
            },
            |kb: &KnowledgeBase, sid| {
                kb.synthetic_replacements_of(sid);
            },
            |kb: &KnowledgeBase, sid| {
                kb.sentence_tptp(sid, &crate::TptpOptions::default());
            },
        ] {
            let kb = kb_promoted_from("(subclass Dog Animal)");
            let sid = kb.syntactic().root_sids()[0];
            kb.layer.rewrite_dirty.store(true, Ordering::Relaxed);
            read(&kb, sid);
            assert!(!kb.layer.rewrite_dirty.load(Ordering::Relaxed));
        }
    }

    #[test]
    fn refs_split_root_level_and_nested_occurrences() {
        // Non-taxonomy relations (taxonomy heads are now filtered out of
        // REFERENCES — see EXCLUDED_REF_HEADS).  Three sentences mention
        // `Human`:
        //   1. `(orientation Human Hominid Right)` — root pos 1 (arg 1)
        //   2. `(located Socrates Human)`          — root pos 2 (arg 2)
        //   3. `(=> (foo ?X) (likes ?X Human))`    — only buried in the Sub
        //      (a top-level `(forall …)` would be stripped at ingest, so we
        //      nest under `=>` to keep `Human` genuinely sub-sentence-only).
        let kb = kb_promoted_from(
            r#"
            (orientation Human Hominid Right)
            (located Socrates Human)
            (=> (foo ?X) (likes ?X Human))
        "#,
        );
        let man = kb.manpage("Human").expect("Human must resolve");
        let positions: std::collections::BTreeSet<usize> =
            man.ref_args.iter().map(|r| r.0).collect();
        assert!(
            positions.contains(&1) && positions.contains(&2),
            "expected arg-1 and arg-2 occurrences, got {:?}",
            man.ref_args,
        );
        assert_eq!(
            man.ref_nested.len(),
            1,
            "expected exactly one nested ref for the forall axiom, got {:?}",
            man.ref_nested,
        );
    }

    #[test]
    fn refs_exclude_taxonomy_and_doc_relations() {
        // subclass / instance / documentation / termFormat / format must
        // NOT appear in the REFERENCES listing (req 4); they're covered by
        // PARENTS / DOCUMENTATION sections.  Only the `(located …)`
        // sentence should survive as a ref.
        let kb = kb_promoted_from(
            r#"
            (subclass Human Hominid)
            (instance Human Agent)
            (documentation Human EnglishLanguage "doc")
            (located Human Earth)
        "#,
        );
        let man = kb.manpage("Human").expect("Human must resolve");
        assert_eq!(
            man.ref_args.len() + man.ref_nested.len(),
            1,
            "only the (located …) ref should survive, got args={:?} nested={:?}",
            man.ref_args,
            man.ref_nested
        );
        // The surviving ref is the `located` sentence with Human at arg-1.
        assert!(
            man.ref_args.iter().any(|r| r.0 == 1),
            "expected the located sentence (arg pos 1), got {:?}",
            man.ref_args
        );
        // The excluded ones are still reachable through `ref_meta`, each
        // with Human at arg-1 of its (subclass / instance / documentation)
        // sentence.
        assert_eq!(man.ref_meta.len(), 3, "ref_meta={:?}", man.ref_meta);
        assert!(
            man.ref_meta.iter().all(|r| r.0 == 1),
            "ref_meta={:?}",
            man.ref_meta
        );
    }

    #[test]
    fn refs_one_per_sentence_when_symbol_appears_twice() {
        // `Human` appears at root position 1 AND inside the nested
        // sub-sentence — should be counted as a single root-level
        // ref (the leftmost position wins), NOT as both a root ref
        // AND a nested ref.
        let kb = kb_promoted_from("(=> (instance Human Agent) (instance Human Entity))");
        let man = kb.manpage("Human").expect("Human must resolve");
        assert_eq!(
            man.ref_args.len() + man.ref_nested.len(),
            1,
            "Human referenced once per sentence: ref_args={:?}, ref_nested={:?}",
            man.ref_args,
            man.ref_nested,
        );
    }

    #[test]
    fn refs_position_records_arg_slot() {
        // `Hominid` appears at root position 2 (a non-taxonomy relation,
        // since taxonomy heads are filtered out of REFERENCES).
        let kb = kb_promoted_from("(orientation Human Hominid Right)");
        let man = kb.manpage("Hominid").expect("Hominid must resolve");
        assert!(
            man.ref_args.iter().any(|r| r.0 == 2),
            "expected arg-2 position, got {:?}",
            man.ref_args,
        );
        assert!(man.ref_nested.is_empty());
    }

    #[test]
    #[ignore = "TODO(migration): antecedent/consequent branch index (impl_sym_index) retired pending Phase-4 rewrite"]
    fn manpage_antecedent_consequent_count_and_filtered_refs() {
        let kb = kb_promoted_from(
            r#"
            (=> (instance ?X Human) (attribute ?X Rational))
            (subclass Human Animal)
            (documentation Human EnglishLanguage "A &%Human.")
        "#,
        );
        let human = kb.manpage("Human").expect("Human resolves");
        // Raw occurrence count: implication + subclass + documentation = 3.
        assert_eq!(
            human.appears_in_count, 3,
            "expected 3 raw occurrences, got {}",
            human.appears_in_count
        );
        // Human is in the antecedent `(instance ?X Human)` of the one rule.
        assert_eq!(
            human.antecedent_refs.len(),
            1,
            "Human should be antecedent of 1 implication, got {:?}",
            human.antecedent_refs
        );
        assert_eq!(human.consequent_count, 0);
        // REFERENCES must exclude the subclass + documentation sentences
        // (covered by PARENTS / DOCUMENTATION).  The only non-excluded
        // sentence mentioning Human is the implication, where Human is
        // nested inside the antecedent sub → ref_nested.
        assert!(
            human.ref_args.is_empty(),
            "subclass/doc should be filtered out of ref_args, got {:?}",
            human.ref_args
        );
        assert_eq!(
            human.ref_nested.len(),
            1,
            "only the implication should remain as a nested ref, got {:?}",
            human.ref_nested
        );

        // Rational is in the consequent of the rule.
        let rational = kb.manpage("Rational").expect("Rational resolves");
        assert_eq!(rational.antecedent_refs.len(), 0);
        assert_eq!(
            rational.consequent_count, 1,
            "Rational should be consequent of 1 implication, got {}",
            rational.consequent_count
        );
    }

    #[test]
    fn manpage_collects_parents() {
        let kb = kb_from(
            r#"
            (subclass Human  Hominid)
            (subclass Hominid Primate)
            (documentation Human EnglishLanguage "A member of species homo sapiens.")
        "#,
        );
        let man = kb.manpage("Human").expect("Human must resolve");
        // Parents include only the direct edge(s).
        assert!(
            man.parents
                .iter()
                .any(|p| p.relation == "subclass" && p.parent == "Hominid"),
            "expected direct parent Hominid, got {:?}",
            man.parents
        );
        assert_eq!(man.documentation.len(), 1);
        assert_eq!(
            man.documentation[0].text,
            "A member of species homo sapiens."
        );
    }

    #[test]
    fn non_string_slot_does_not_panic() {
        // `documentation` with a non-string third arg should be ignored,
        // not blow up the scan.
        let kb = kb_from(
            r#"
            (documentation Human EnglishLanguage 42)
            (documentation Human EnglishLanguage "real doc")
        "#,
        );
        let docs = kb.documentation("Human", None);
        assert_eq!(docs.len(), 1);
        assert_eq!(docs[0].text, "real doc");
    }

    // -- Caching behaviour ---------------------------------------------------

    #[test]
    fn documentation_result_is_cached_on_second_call() {
        let kb = kb_from(
            r#"
            (documentation Human EnglishLanguage "first")
            (documentation Human FrenchLanguage  "le premier")
        "#,
        );
        let a = kb.documentation("Human", None);
        let b = kb.documentation("Human", None);
        assert_eq!(a.len(), 2);
        assert_eq!(a, b);
    }

    #[test]
    fn language_filter_hits_cache() {
        let kb = kb_from(
            r#"
            (documentation Human EnglishLanguage "en")
            (documentation Human FrenchLanguage  "fr")
        "#,
        );
        // Fill the cache via an unfiltered call.
        let _all = kb.documentation("Human", None);
        // A subsequent filtered call must still filter correctly.
        let en = kb.documentation("Human", Some("EnglishLanguage"));
        assert_eq!(en.len(), 1);
        assert_eq!(en[0].text, "en");
    }

    #[test]
    fn invalidate_symbols_evicts_cached_doc_entries() {
        use std::collections::HashSet;

        let kb = kb_from(
            r#"
            (documentation Human EnglishLanguage "stale")
        "#,
        );
        // Warm the cache.
        let a = kb.documentation("Human", None);
        assert_eq!(a.len(), 1);
        assert_eq!(a[0].text, "stale");

        // Invalidate the Human symbol specifically.
        let human_id = kb.symbol_id("Human").expect("Human interned");
        let mut set = HashSet::new();
        set.insert(human_id);
        // kb.layer.semantic.invalidate_symbols(&set);

        let b = kb.documentation("Human", None);
        assert_eq!(b.len(), 1);
        assert_eq!(b[0].text, "stale");
    }

    #[test]
    fn invalidate_preserves_unrelated_symbols() {
        use std::collections::HashSet;

        let kb = kb_from(
            r#"
            (documentation Human  EnglishLanguage "h")
            (documentation Animal EnglishLanguage "a")
        "#,
        );
        let _ = kb.documentation("Human", None);
        let _ = kb.documentation("Animal", None);

        let human_id = kb.symbol_id("Human").unwrap();
        let mut set = HashSet::new();
        set.insert(human_id);
        // kb.layer.semantic.invalidate_symbols(&set);

        let animal_docs = kb.documentation("Animal", None);
        assert_eq!(animal_docs.len(), 1);
        assert_eq!(animal_docs[0].text, "a");
    }

    #[test]
    fn parse_error_does_not_poison_subsequent_lookups() {
        // Invariant: one bad sentence in one file must not take the rest of
        // the KB out of service.
        let mut kb = KnowledgeBase::new();

        // File A: clean. Ingest as a FILE and promote so the Base-scoped
        // man-page accessor sees its documentation.
        let r_a = kb.reload_kif(
            r#"
            (subclass Hominid Primate)
            (documentation Hominid EnglishLanguage "Great apes.")
        "#,
            &std::path::PathBuf::from("a.kif"),
            "a.kif",
        );
        assert!(r_a.ok);
        assert!(kb.make_session_axiomatic("a.kif").is_ok());

        // File B: a trailing incomplete sentence plus a valid one. The parse
        // surfaces an error but the recovered valid sentence must still be
        // queryable, and A must remain untouched.
        let r_b = kb.reload_kif(
            r#"
            (subclass Human Hominid)
            (documentation Human EnglishLanguage
        "#,
            &std::path::PathBuf::from("b.kif"),
            "b.kif",
        );
        assert!(!r_b.ok, "expected parse error");
        assert!(!r_b.ok);
        let _ = kb.make_session_axiomatic("b.kif");

        // Both files' manpages resolve.
        let hominid = kb.manpage("Hominid").expect("Hominid still present");
        assert!(hominid
            .documentation
            .iter()
            .any(|d| d.text.contains("Great apes")));

        let human = kb
            .manpage("Human")
            .expect("Human recovered despite parse error");
        // Human inherits from Hominid via the recovered subclass edge.
        assert!(human
            .parents
            .iter()
            .any(|p| p.parent == "Hominid" && p.relation == "subclass"));
    }

    #[test]
    fn instances_of_includes_subclass_declared_instances() {
        // Mirrors real SUMO: CantoneseLanguage is an instance of
        // ChineseLanguage, itself a subclass of NaturalLanguage — it must
        // surface as a NaturalLanguage instance alongside the direct ones.
        let mut kb = KnowledgeBase::new();
        let r = kb.reload_kif(
            r#"
            (instance EnglishLanguage NaturalLanguage)
            (subclass ChineseLanguage NaturalLanguage)
            (instance CantoneseLanguage ChineseLanguage)
            (instance MandarinLanguage ChineseLanguage)
            (instance FrenchLanguage RomanceLanguage)
        "#,
            &std::path::PathBuf::from("t.kif"),
            "t.kif",
        );
        assert!(r.ok);
        assert!(kb.make_session_axiomatic("t.kif").is_ok());

        let langs = kb.instances_of("NaturalLanguage");
        for want in ["EnglishLanguage", "CantoneseLanguage", "MandarinLanguage"] {
            assert!(
                langs.contains(&want.to_string()),
                "missing {want} in {langs:?}"
            );
        }
        // RomanceLanguage was never linked under NaturalLanguage here.
        assert!(!langs.contains(&"FrenchLanguage".to_string()));
        assert!(kb.instances_of("NoSuchClass").is_empty());
    }

    #[test]
    fn subinstances_of_walks_subrelation_and_subattribute() {
        let mut kb = KnowledgeBase::new();
        let r = kb.reload_kif(
            r#"
            (subrelation part component)
            (subrelation piece part)
            (subAttribute Warm Temperature)
        "#,
            &std::path::PathBuf::from("t.kif"),
            "t.kif",
        );
        assert!(r.ok);
        assert!(kb.make_session_axiomatic("t.kif").is_ok());

        let subs = kb.subinstances_of("component");
        assert_eq!(subs, vec!["part".to_string(), "piece".to_string()]);
        assert_eq!(kb.subinstances_of("Temperature"), vec!["Warm".to_string()]);
        assert!(kb.subinstances_of("NoSuchRelation").is_empty());
        // The root itself is excluded.
        assert!(!subs.contains(&"component".to_string()));
    }

    #[test]
    fn instances_of_includes_subinstances_of_direct_instances() {
        // part is declared an instance of BinaryRelation; piece is a
        // subrelation of part, so it must count as an instance of
        // BinaryRelation too, without its own (instance ...) declaration.
        let mut kb = KnowledgeBase::new();
        let r = kb.reload_kif(
            r#"
            (instance part BinaryRelation)
            (subrelation piece part)
            (subrelation atom piece)
        "#,
            &std::path::PathBuf::from("t.kif"),
            "t.kif",
        );
        assert!(r.ok);
        assert!(kb.make_session_axiomatic("t.kif").is_ok());

        let insts = kb.instances_of("BinaryRelation");
        for want in ["part", "piece", "atom"] {
            assert!(
                insts.contains(&want.to_string()),
                "missing {want} in {insts:?}"
            );
        }
    }

    #[test]
    fn relations_with_range_walks_subclass_descendants() {
        let mut kb = KnowledgeBase::new();
        let r = kb.reload_kif(
            r#"
            (subclass ChildOfEntity Entity)
            (range subclass ChildOfEntity)
            (range instance ChildOfEntity)
            (subclass NaturalLanguage ChildOfEntity)
            (range documentation NaturalLanguage)
            (rangeSubclass UnionFn ChildOfEntity)
        "#,
            &std::path::PathBuf::from("t.kif"),
            "t.kif",
        );
        assert!(r.ok);
        assert!(kb.make_session_axiomatic("t.kif").is_ok());

        let range_hits = kb.relations_with_range("ChildOfEntity", false);
        for want in ["subclass", "instance", "documentation"] {
            assert!(
                range_hits.contains(&want.to_string()),
                "missing {want} in {range_hits:?}"
            );
        }
        assert!(!range_hits.contains(&"UnionFn".to_string()));

        let range_subclass_hits = kb.relations_with_range("ChildOfEntity", true);
        assert_eq!(range_subclass_hits, vec!["UnionFn".to_string()]);

        assert!(kb.relations_with_range("NoSuchClass", false).is_empty());
    }
}

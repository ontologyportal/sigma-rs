//! `semantic::validate` cache: memoises the semantic-validation result of each
//! sentence in the base KB -- the findings (warnings and hard errors alike)
//! the validator raises for it, as [`Diagnostic`]s; empty means "valid".
//!
//! Lazy by key: `generate(sid)` runs the validator over that one sentence.
//! `ValidateSentence { sid }` validates one sentence, and `ValidateKB` every
//! root left without a result -- promotion seeds it, so the base KB's findings
//! are current after each promotion.  Emits no events.
//!
//! Each result keeps the upstream facts its validation read (the [`Read`]s
//! the validation context records).  A change drops exactly the results that
//! read a fact it changed, so validating after an edit reruns only the
//! sentences the edit could have changed.
//!
//! Kept in the store, so a KB opened from its store validates without
//! re-running the validators.  A session's scope
//! (`Base` plus its transient overlay) is validated afresh each time and never
//! cached: sessions come and go with every query and buffer edit.

use std::collections::HashSet;
use std::sync::Arc;

use crate::cache::events::{Event, EventKind};
use crate::cache::{CacheBehavior, EntryCache};
use crate::semantics::caches::disjoint::disjoint_members_of;
use crate::semantics::caches::doc_coverage::covered_symbol;
use crate::semantics::types::Scope;
use crate::semantics::validate::cx::Read;
use crate::semantics::SemanticLayer;
use crate::syntactic::sentence::Sentence;
use crate::{Diagnostic, Element, SentenceId, ToDiagnostic};

/// One sentence's validation: what the validators found, and the upstream
/// facts they read to find it.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
pub(crate) struct Validation {
    pub findings: Vec<Diagnostic>,
    pub reads: Vec<Read>,
}

/// Behavior for the `semantic::validate` cache.
#[derive(Debug, Default)]
pub(crate) struct Validate;

impl CacheBehavior for Validate {
    type Parent = SemanticLayer;
    type Key = SentenceId;
    type Value = Arc<Validation>;
    type Side = ();
    type SideSnapshot = ();
    type Tag = ();

    const NAME: &'static str = "semantic::validate";

    /// Compute-on-miss: validate `sid` in the base KB.
    fn generate(&self, parent: &SemanticLayer, &sid: &SentenceId) -> Arc<Validation> {
        parent.validate_afresh(sid, Scope::Base)
    }

    fn consumes(&self) -> &'static [EventKind] {
        &[
            EventKind::ValidateKB,
            EventKind::ValidateSentence,
            EventKind::RootAdded,
            EventKind::RootRemoved,
            EventKind::AxiomsPromoted,
            EventKind::AxiomsRetracted,
            EventKind::FormulaAdded,
            EventKind::TaxonomyChanged,
            EventKind::DomainRangeChanged,
            EventKind::SourceReferencesChanged,
        ]
    }

    fn reads(&self) -> &'static [&'static str] {
        &[
            "semantic::is_class",
            "semantic::is_instance",
            "semantic::is_relation",
            "semantic::is_predicate",
            "semantic::is_function",
            "semantic::has_ancestor",
            "semantic::disjoint",
            "semantic::defining_sentences",
            "semantic::doc_coverage",
            "semantic::arity",
            "semantic::domain",
            "semantic::range",
            "semantic::tax_edges",
            "syntactic::sentences",
            "syntactic::sessions",
            "syntactic::source",
        ]
    }

    fn react(
        &self,
        parent: &SemanticLayer,
        events: &[&Event],
        store: &EntryCache<SentenceId, Arc<Validation>>,
        _side: &Self::Side,
    ) -> Vec<Event> {
        // Drop first, so a `Validate*` request in the same batch recomputes
        // against the new state.
        let changed = Changed::by(parent, events);
        if !changed.is_empty() {
            store.retain(|sid, v| !changed.drops(*sid, v));
        }
        for event in events {
            match event {
                Event::ValidateSentence { sid } => {
                    store.update(*sid, parent.validate_afresh(*sid, Scope::Base));
                }
                Event::ValidateKB if store.config().is_enabled(Self::NAME) => {
                    let missing: Vec<SentenceId> = parent
                        .syntactic
                        .root_sids()
                        .into_iter()
                        .filter(|sid| !store.contains_key(sid))
                        .collect();
                    let validate =
                        |&sid: &SentenceId| (sid, parent.validate_afresh(sid, Scope::Base));
                    #[cfg(feature = "parallel")]
                    let done: Vec<_> = {
                        use rayon::prelude::*;
                        missing.par_iter().map(validate).collect()
                    };
                    #[cfg(not(feature = "parallel"))]
                    let done: Vec<_> = missing.iter().map(validate).collect();
                    for (sid, validation) in done {
                        store.update(sid, validation);
                    }
                }
                _ => {}
            }
        }
        Vec::new()
    }
}

/// What a batch of events changed: the upstream facts, and the sentences
/// whose own results go regardless.
#[derive(Default)]
struct Changed {
    reads: HashSet<Read>,
    sentences: HashSet<SentenceId>,
}

impl Changed {
    fn by(parent: &SemanticLayer, events: &[&Event]) -> Self {
        let syn = &parent.syntactic;
        let mut out = Self::default();
        for event in events {
            match event {
                Event::TaxonomyChanged { syms } => {
                    out.reads.extend(syms.iter().map(|&s| Read::Taxonomy(s)));
                }
                Event::DomainRangeChanged { syms } => {
                    out.reads.extend(syms.iter().map(|&s| Read::Signature(s)));
                }
                Event::RootAdded { sid } => {
                    out.sentences.insert(*sid);
                    if let Some(root) = syn.sentence(*sid) {
                        out.root(parent, &root);
                        out.tree(*sid, |sub| syn.sentence(sub).map(|s| (*s).clone()));
                    }
                }
                Event::RootRemoved { sid, sentences } => {
                    out.sentences.insert(*sid);
                    let root = sentences
                        .iter()
                        .find(|s| s.hash() == *sid)
                        .cloned()
                        .or_else(|| syn.sentence(*sid).map(|s| (*s).clone()));
                    if let Some(root) = root {
                        out.root(parent, &root);
                    }
                    for s in sentences {
                        out.covered(s);
                    }
                }
                Event::AxiomsPromoted { sids } | Event::AxiomsRetracted { sids } => {
                    for root in sids.iter().filter_map(|&sid| syn.sentence(sid)) {
                        out.root(parent, &root);
                    }
                }
                Event::SourceReferencesChanged { sids } => {
                    out.sources(parent, sids.iter().copied());
                }
                Event::FormulaAdded { node, .. } => {
                    out.sources(parent, syn.roots_of_fingerprint(*node));
                }
                _ => {}
            }
        }
        out
    }

    fn is_empty(&self) -> bool {
        self.reads.is_empty() && self.sentences.is_empty()
    }

    fn drops(&self, sid: SentenceId, validation: &Validation) -> bool {
        self.sentences.contains(&sid) || validation.reads.iter().any(|r| self.reads.contains(r))
    }

    /// A root came, went or was promoted: the facts it states.
    fn root(&mut self, parent: &SemanticLayer, root: &Sentence) {
        if let (Some(head), Some(Element::Symbol(subject))) =
            (root.head_symbol(), root.elements.get(1))
        {
            self.reads.insert(Read::Facts(head, subject.id()));
        }
        for class in disjoint_members_of(parent, root).into_iter().flatten() {
            self.reads.insert(Read::Disjoint(class));
        }
        self.definitions(parent, root);
        self.covered(root);
    }

    /// The documentation a sentence gives, nested ones included.
    fn covered(&mut self, s: &Sentence) {
        if let Some(sym) = covered_symbol(s) {
            self.reads.insert(Read::Definition(sym));
        }
    }

    /// Every sentence of the tree under `sid`, for the documentation each
    /// gives.
    fn tree(&mut self, sid: SentenceId, sentence: impl Fn(SentenceId) -> Option<Sentence>) {
        let mut todo = vec![sid];
        let mut seen = HashSet::from([sid]);
        while let Some(at) = todo.pop() {
            let Some(s) = sentence(at) else { continue };
            self.covered(&s);
            for el in s.elements.iter() {
                if let Element::Sub(sub) = el {
                    if seen.insert(*sub) {
                        todo.push(*sub);
                    }
                }
            }
        }
    }

    fn definitions(&mut self, parent: &SemanticLayer, root: &Sentence) {
        self.reads.extend(
            parent
                .definition_candidates(root)
                .into_iter()
                .map(Read::Definition),
        );
    }

    /// Roots whose source occurrences changed, which also decides whether
    /// each is located and so may define a symbol.
    fn sources(&mut self, parent: &SemanticLayer, sids: impl IntoIterator<Item = SentenceId>) {
        for sid in sids {
            self.reads.insert(Read::Sources(sid));
            if let Some(root) = parent.syntactic.sentence(sid) {
                self.definitions(parent, &root);
            }
        }
    }
}

impl SemanticLayer {
    /// Validate `sid` reasoning in `scope`, past the cache.
    pub(crate) fn validate_afresh(&self, sid: SentenceId, scope: Scope) -> Arc<Validation> {
        let cx = self.validator_scoped(scope);
        let findings = cx
            .validate_sentence_collect(sid)
            .iter()
            .map(|e| e.to_diagnostic())
            .collect();
        Arc::new(Validation {
            findings,
            reads: cx.into_reads(),
        })
    }

    /// The semantic validation of sentence `sid` in `scope` -- every finding
    /// the validator raises, none meaning valid.  The base KB's are read
    /// through the `semantic::validate` cache; a session's are computed.
    pub(crate) fn validation_scoped(&self, sid: SentenceId, scope: Scope) -> Arc<Validation> {
        match scope {
            Scope::Base => self.validate.get(self, sid),
            Scope::Session(_) => self.validate_afresh(sid, scope),
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::cache::{events::Event, CacheConfig};
    use crate::layer::Layer;
    use crate::semantics::types::Scope;
    use crate::semantics::validate::cx::Read;
    use crate::semantics::SemanticLayer;
    use crate::syntactic::SyntacticLayer;

    fn base(sid: crate::SentenceId) -> crate::SentenceId {
        sid
    }

    /// Build a layer over `kif`.  `CacheConfig::default()` leaves every cache on.
    fn layer(kif: &str) -> SemanticLayer {
        let mut store = SyntacticLayer::default();
        store.load_kif(kif, "t");
        SemanticLayer::with_config(store, &CacheConfig::default())
    }

    #[test]
    fn validation_memoises_per_sentence() {
        // `(Foo Bar Baz)` is headed by an undeclared relation → a warning-level
        // `HeadNotRelation`, which `validate_sentence_collect` surfaces.
        let layer = layer(
            r#"
            (subclass Foo Entity)
            (Foo Bar Baz)
        "#,
        );
        let sid = *layer.syntactic.by_head("Foo").first().unwrap();
        let errs = layer.validation_scoped(sid, Scope::Base);
        assert!(
            !errs.findings.is_empty(),
            "undeclared-relation head should raise a diagnostic"
        );
        // Cached after first access (under the Base scope).
        assert!(
            layer.validate.peek(&base(sid)).is_some(),
            "validation cache should be populated after first access"
        );
    }

    #[test]
    fn validate_sentence_event_stores_result() {
        let layer = layer(
            r#"
            (subclass Foo Entity)
            (Foo Bar Baz)
        "#,
        );
        let sid = *layer.syntactic.by_head("Foo").first().unwrap();
        assert!(
            layer.validate.peek(&base(sid)).is_none(),
            "not validated yet"
        );

        layer.cascade(vec![Event::ValidateSentence { sid }]);
        assert!(
            layer.validate.peek(&base(sid)).is_some(),
            "ValidateSentence should have memoised the result"
        );
    }

    #[test]
    fn validate_kb_event_validates_all_roots() {
        let layer = layer(
            r#"
            (subclass Animal Entity)
            (Foo Bar Baz)
        "#,
        );
        layer.cascade(vec![Event::ValidateKB]);
        for sid in layer.syntactic.root_sids().into_iter() {
            assert!(
                layer.validate.peek(&base(sid)).is_some(),
                "ValidateKB should validate every root sentence"
            );
        }
    }

    #[test]
    fn a_new_root_drops_the_result_kept_under_its_id() {
        let layer = layer("(subclass Animal Entity)");
        let missing = 12345;
        let _ = layer.validation_scoped(missing, Scope::Base);
        assert!(layer.validate.peek(&missing).is_some());

        layer.cascade(vec![Event::RootAdded { sid: missing }]);
        assert!(layer.validate.peek(&missing).is_none());
    }

    #[test]
    fn a_result_keeps_the_upstream_facts_it_read() {
        let layer = layer("(subclass Dog Animal)\n(instance Fido Dog)");
        let sid = *layer.syntactic.by_head("instance").first().unwrap();
        let reads = &layer.validation_scoped(sid, Scope::Base).reads;
        let fido = layer.syntactic.sym_id("Fido").unwrap();
        let dog = layer.syntactic.sym_id("Dog").unwrap();
        assert!(reads.contains(&Read::Taxonomy(fido)), "{reads:?}");
        assert!(reads.contains(&Read::Taxonomy(dog)), "{reads:?}");
        assert!(reads.contains(&Read::Definition(fido)), "{reads:?}");
    }

    #[test]
    fn a_taxonomy_change_drops_only_the_results_that_read_it() {
        let layer = layer("(subclass Dog Animal)\n(loves Fido Rex)");
        let edge = *layer.syntactic.by_head("subclass").first().unwrap();
        let fact = *layer.syntactic.by_head("loves").first().unwrap();
        let _ = layer.validation_scoped(edge, Scope::Base);
        let _ = layer.validation_scoped(fact, Scope::Base);
        let loves = layer.syntactic.sym_id("loves").unwrap();

        layer.cascade(vec![Event::TaxonomyChanged { syms: vec![loves] }]);
        assert!(layer.validate.peek(&fact).is_none(), "read loves");
        assert!(layer.validate.peek(&edge).is_some(), "never read loves");
    }
}

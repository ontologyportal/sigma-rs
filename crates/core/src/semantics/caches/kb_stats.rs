//! `semantic::kb_stats` -- summary counts of the promoted axioms, for an
//! overview page.
//!
//! Only promoted axioms count: session content (an ask's conjecture, a told
//! buffer) never does, so the value changes only when the axiom set does,
//! with `AxiomsPromoted` and `AxiomsRetracted`.  Kept in the store, so a KB
//! opened from its store answers without reading its sentences.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::cache::events::{Event, EventKind};
use crate::cache::{LayerCache, WholeCacheBehavior};
use crate::semantics::consts::HIGHER_ORDER_CATEGORIES;
use crate::semantics::SemanticLayer;
use crate::types::{Element, OpKind, SentenceId, SymbolId};

/// Summary counts of the promoted axioms.
///
/// `symbols` is the vocabulary the axioms use -- KIF variables,
/// scope-qualified variable symbols and skolem constants excluded -- and
/// `classes` .. `functions` classify it (a symbol may land in several, and
/// `relations` covers predicates and functions too).  `rules` are axioms whose
/// top-level connective is `=>` or `<=>`; `rules_higher_order` the rules a
/// formula occurs in as an argument (see [`SemanticLayer::is_higher_order`]),
/// broken down by [`HIGHER_ORDER_CATEGORIES`] (a rule may land in several;
/// `rules_higher_order_other` counts those in none).  `documented` /
/// `labeled` count the symbols a `documentation` / `termFormat` axiom covers,
/// also per language, most-covered first.
#[derive(Debug, Clone, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct KbStats {
    /// Source files contributing at least one axiom.
    pub files: usize,
    pub symbols: usize,
    pub axioms: usize,
    pub rules: usize,
    pub rules_higher_order: usize,
    /// One `(category, rules)` per [`HIGHER_ORDER_CATEGORIES`] entry, in order.
    pub rules_higher_order_categories: Vec<(String, usize)>,
    pub rules_higher_order_other: usize,
    pub classes: usize,
    pub instances: usize,
    pub relations: usize,
    pub predicates: usize,
    pub functions: usize,
    pub documented: usize,
    pub labeled: usize,
    pub doc_languages: Vec<(String, usize)>,
    pub term_languages: Vec<(String, usize)>,
}

/// Behavior for the `semantic::kb_stats` cache.
#[derive(Debug, Default)]
pub(crate) struct KbStatsCache;

impl WholeCacheBehavior for KbStatsCache {
    type Parent = SemanticLayer;
    type Value = Arc<KbStats>;

    const NAME: &'static str = "semantic::kb_stats";

    fn generate(&self, parent: &SemanticLayer) -> Arc<KbStats> {
        let syn = &parent.syntactic;
        let axioms: Vec<SentenceId> = syn
            .root_sids()
            .into_iter()
            .filter(|&sid| syn.is_axiom(sid))
            .collect();
        let axiom_set: HashSet<SentenceId> = axioms.iter().copied().collect();
        let mut out = KbStats {
            axioms: axioms.len(),
            rules_higher_order_categories: HIGHER_ORDER_CATEGORIES
                .iter()
                .map(|(category, _)| ((*category).to_string(), 0))
                .collect(),
            ..KbStats::default()
        };

        out.files = syn
            .source_files()
            .into_iter()
            .filter(|f| !f.starts_with("__"))
            .filter(|f| {
                syn.file_root_sids(f)
                    .iter()
                    .any(|sid| axiom_set.contains(sid))
            })
            .count();

        for &sid in &axioms {
            let rule = syn.sentence(sid).is_some_and(|s| {
                matches!(
                    s.elements.first(),
                    Some(Element::Op(OpKind::Implies | OpKind::Iff))
                )
            });
            if !rule {
                continue;
            }
            out.rules += 1;
            if !parent.is_higher_order(sid) {
                continue;
            }
            out.rules_higher_order += 1;
            let categories = parent.higher_order_categories(sid);
            if categories.is_empty() {
                out.rules_higher_order_other += 1;
            }
            for (category, rules) in out.rules_higher_order_categories.iter_mut() {
                if categories.contains(&category.as_str()) {
                    *rules += 1;
                }
            }
        }

        for id in parent.real_symbol_ids() {
            if syn.axiom_sentences_of(id).is_empty() {
                continue;
            }
            out.symbols += 1;
            out.classes += usize::from(parent.is_class(id));
            out.instances += usize::from(parent.is_instance(id));
            let predicate = parent.is_predicate(id);
            let function = parent.is_function(id);
            out.predicates += usize::from(predicate);
            out.functions += usize::from(function);
            out.relations += usize::from(parent.is_relation(id) || predicate || function);
        }

        // (documentation SUBJECT LANG "..."), (termFormat LANG SUBJECT "...").
        let coverage = |head: &str, subject: usize, language: usize| {
            let mut union: HashSet<SymbolId> = HashSet::new();
            let mut per_language: HashMap<String, HashSet<SymbolId>> = HashMap::new();
            for sid in syn
                .by_head(head)
                .into_iter()
                .filter(|s| axiom_set.contains(s))
            {
                let Some(s) = syn.sentence(sid) else {
                    continue;
                };
                let (Some(Element::Symbol(subj)), Some(Element::Symbol(lang))) =
                    (s.elements.get(subject), s.elements.get(language))
                else {
                    continue;
                };
                union.insert(subj.id());
                per_language
                    .entry(lang.to_string())
                    .or_default()
                    .insert(subj.id());
            }
            let mut languages: Vec<(String, usize)> = per_language
                .into_iter()
                .map(|(l, set)| (l, set.len()))
                .collect();
            languages.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            (union.len(), languages)
        };
        (out.documented, out.doc_languages) = coverage("documentation", 1, 2);
        (out.labeled, out.term_languages) = coverage("termFormat", 2, 1);
        Arc::new(out)
    }

    fn consumes(&self) -> &'static [EventKind] {
        &[EventKind::AxiomsPromoted, EventKind::AxiomsRetracted]
    }

    fn react(
        &self,
        _parent: &SemanticLayer,
        events: &[&Event],
        store: &LayerCache<Arc<KbStats>>,
    ) -> Vec<Event> {
        if !events.is_empty() {
            store.invalidate();
        }
        Vec::new()
    }
}

impl SemanticLayer {
    /// Summary counts of the promoted axioms (see [`KbStats`]).
    pub(crate) fn kb_stats(&self) -> Arc<KbStats> {
        self.kb_stats.get(self)
    }

    /// True if `sid` denotes a truth-valued sentence (an operator
    /// application, a predicate-variable application, or a relation/
    /// predicate-headed atom) rather than a term.
    fn sentence_is_logical(&self, sid: SentenceId) -> bool {
        let Some(sentence) = self.syntactic.sentence(sid) else {
            return false;
        };
        if sentence.is_operator() {
            return true;
        }
        match sentence.elements.first() {
            Some(Element::Symbol(sym)) => !self.is_function(sym.id()),
            Some(Element::Variable { .. }) => true,
            _ => false,
        }
    }

    /// True if a formula appears anywhere as an argument to a relation or
    /// function in `sid`'s sentence tree -- i.e. `sid` is a higher-order
    /// sentence rather than a first-order one.
    ///
    /// A formula nested inside a *logical operator*'s own arguments (an
    /// `=>`'s antecedent, an `and`'s conjuncts, a quantifier's body, ...) is
    /// ordinary first-order structure, not higher-order -- operators expect
    /// formula arguments by definition. It's higher-order when a formula
    /// occupies an argument slot of a relation or function instead, or when
    /// a predicate-variable application (`(?REL ?X ?Y)`) occurs anywhere,
    /// including at the root.
    pub(crate) fn is_higher_order(&self, sid: SentenceId) -> bool {
        let Some(sentence) = self.syntactic.sentence(sid) else {
            return false;
        };
        if matches!(sentence.elements.first(), Some(Element::Variable { .. })) {
            return true;
        }
        let is_operator = sentence.is_operator();
        let args_start = if matches!(sentence.op(), Some(OpKind::ForAll) | Some(OpKind::Exists)) {
            2
        } else {
            1
        };
        sentence.elements[args_start..].iter().any(|e| match e {
            Element::Sub(sub_id) => {
                (!is_operator && self.sentence_is_logical(*sub_id)) || self.is_higher_order(*sub_id)
            }
            _ => false,
        })
    }

    /// Names of the [`HIGHER_ORDER_CATEGORIES`] whose predicates occur
    /// anywhere in `sid`'s sentence tree, in declaration order.  A sentence
    /// may fall into several categories, or none.  Does not itself check
    /// [`Self::is_higher_order`].
    pub(crate) fn higher_order_categories(&self, sid: SentenceId) -> Vec<&'static str> {
        let syn = &self.syntactic;
        let syms = syn.sentence_symbols(sid);
        HIGHER_ORDER_CATEGORIES
            .iter()
            .filter(|(_, preds)| {
                preds
                    .split(',')
                    .filter_map(|p| syn.sym_id(p.trim()))
                    .any(|id| syms.contains(&id))
            })
            .map(|(name, _)| *name)
            .collect()
    }

    /// Every interned symbol that counts as real KB vocabulary: KIF
    /// variables (`?x`/`@row`), scope-qualified variable interning keys, and
    /// CNF skolem constants are excluded.
    pub(crate) fn real_symbol_ids(&self) -> Vec<SymbolId> {
        let syn = &self.syntactic;
        let mut ids: Vec<SymbolId> = Vec::new();
        syn.symbols.entries().for_each(|(&sym_id, sym)| {
            let name = sym.name();
            if name.starts_with('?') || name.starts_with('@') {
                return;
            }
            if syn.is_skolem(sym_id) {
                return;
            }
            if crate::syntactic::sentence::is_scoped_variable_name(&name) {
                return;
            }
            ids.push(sym_id);
        });
        ids
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use crate::cache::events::Event;
    use crate::layer::Layer;
    use crate::semantics::caches::test_support::kif_layer;
    use crate::{KnowledgeBase, SourceFile};

    #[test]
    fn counts_promoted_axioms_only() {
        let mut kb = KnowledgeBase::new();
        let kif = "(subclass Dog Animal)\n\
                   (documentation Dog EnglishLanguage \"A dog.\")\n\
                   (=> (instance ?X Dog) (instance ?X Animal))";
        kb.load_and_promote(SourceFile::kif(PathBuf::from("a.kif"), kif.into()), "a.kif");
        let stats = kb.layer.semantic.kb_stats();
        assert_eq!(
            (stats.files, stats.axioms, stats.rules, stats.documented),
            (1, 3, 1, 1)
        );

        let told = "(instance Rex Dog)\n(documentation Rex EnglishLanguage \"x\")";
        assert!(kb.tell(told, "t").ok);
        kb.load(
            SourceFile::kif(PathBuf::from("b.kif"), told.into()),
            "b.kif",
        );
        assert!(
            kb.layer.semantic.kb_stats.is_populated(),
            "session content leaves the counts cached"
        );
        assert_eq!(*kb.layer.semantic.kb_stats(), *stats);

        kb.make_session_axiomatic("b.kif").unwrap();
        let promoted = kb.layer.semantic.kb_stats();
        assert_eq!((promoted.files, promoted.axioms), (2, 5));
        kb.remove_file("a.kif");
        assert_eq!(kb.layer.semantic.kb_stats().axioms, 2);
    }

    #[test]
    fn promotion_and_retraction_drop_the_counts() {
        let layer = kif_layer("(subclass Dog Animal)");
        let _ = layer.kb_stats();
        layer.cascade(vec![Event::AxiomsRetracted { sids: vec![1] }]);
        assert!(!layer.kb_stats.is_populated());
        let _ = layer.kb_stats();
        layer.cascade(vec![Event::AxiomsPromoted { sids: vec![1] }]);
        assert!(!layer.kb_stats.is_populated());
    }
}

//! `semantic::defining_sentences` -- the sentence that defines each symbol.
//!
//! A symbol's defining sentence is its first `(subclass S _)`,
//! `(instance S _)`, `(subrelation S _)`, `(subAttribute S _)`, or
//! `(documentation S _ _)` root with a source location, in that priority
//! order; failing those, the first such root headed by `S`. The lowest sid wins
//! within a tier, so the choice is deterministic. Every root counts, promoted
//! or not, so an editor buffer's own declarations anchor its symbols.

use std::collections::HashMap;
use std::sync::Arc;

use crate::cache::events::{Event, EventKind};
use crate::cache::{LayerCache, WholeCacheBehavior};
use crate::semantics::consts::{
    DOC_RELATION, INSTANCE_RELATION, SUBATTRIBUTE_RELATION, SUBCLASS_RELATION, SUBRELATION_RELATION,
};
use crate::semantics::SemanticLayer;
use crate::syntactic::sentence::Sentence;
use crate::types::{Element, SentenceId, SymbolId};

/// The relations whose roots `(R S ...)` define `S`, in priority order.
fn defining_heads() -> [SymbolId; 5] {
    [
        SUBCLASS_RELATION.id(),
        INSTANCE_RELATION.id(),
        SUBRELATION_RELATION.id(),
        SUBATTRIBUTE_RELATION.id(),
        DOC_RELATION.id(),
    ]
}

/// Behavior for the `semantic::defining_sentences` cache.
#[derive(Debug, Default)]
pub(crate) struct DefiningSentences;

impl WholeCacheBehavior for DefiningSentences {
    type Parent = SemanticLayer;
    type Value = Arc<HashMap<SymbolId, SentenceId>>;

    const NAME: &'static str = "semantic::defining_sentences";

    fn generate(&self, parent: &SemanticLayer) -> Arc<HashMap<SymbolId, SentenceId>> {
        let syn = &parent.syntactic;
        let located = syn.source_span_index();
        let mut out: HashMap<SymbolId, SentenceId> = HashMap::new();
        for head in defining_heads() {
            let mut sids = syn.by_head_id(&head);
            sids.sort_unstable();
            for sid in sids.into_iter().filter(|sid| located.contains_key(sid)) {
                let Some(s) = syn.sentence(sid) else {
                    continue;
                };
                if let Some(Element::Symbol(sym)) = s.elements.get(1) {
                    out.entry(sym.id()).or_insert(sid);
                }
            }
        }
        let mut roots = syn.root_sids();
        roots.sort_unstable();
        for sid in roots.into_iter().filter(|sid| located.contains_key(sid)) {
            if let Some(head) = syn.sentence(sid).and_then(|s| s.head_symbol()) {
                out.entry(head).or_insert(sid);
            }
        }
        Arc::new(out)
    }

    fn consumes(&self) -> &'static [EventKind] {
        &[
            EventKind::RootAdded,
            EventKind::RootRemoved,
            EventKind::SourceReferencesChanged,
        ]
    }

    fn reads(&self) -> &'static [&'static str] {
        &[
            "syntactic::sentences",
            "syntactic::residue_index",
            "syntactic::source",
        ]
    }

    fn react(
        &self,
        _parent: &SemanticLayer,
        events: &[&Event],
        store: &LayerCache<Arc<HashMap<SymbolId, SentenceId>>>,
    ) -> Vec<Event> {
        if events.iter().any(|e| {
            matches!(
                e,
                Event::RootAdded { .. }
                    | Event::RootRemoved { .. }
                    | Event::SourceReferencesChanged { .. }
            )
        }) {
            store.invalidate();
        }
        Vec::new()
    }
}

impl SemanticLayer {
    /// The symbols whose defining sentence `root` may become or stop being
    /// when it is added, removed or its source location changes.  A root
    /// defines its head only as the fallback, so the head counts only while no
    /// located root defines it ahead of the fallback.
    pub(crate) fn definition_candidates(&self, root: &Sentence) -> Vec<SymbolId> {
        let syn = &self.syntactic;
        let Some(head) = root.head_symbol() else {
            return Vec::new();
        };
        let mut out = Vec::new();
        let heads = defining_heads();
        if heads.contains(&head) {
            if let Some(Element::Symbol(sym)) = root.elements.get(1) {
                out.push(sym.id());
            }
        }
        let defined_ahead = heads.iter().any(|&r| {
            syn.by_head_arg1(r, head)
                .into_iter()
                .any(|sid| syn.is_located(sid))
        });
        if !defined_ahead {
            out.push(head);
        }
        out
    }

    /// The sentence that defines `sym` (see the module docs), if any.
    pub(crate) fn defining_sentence(&self, sym: SymbolId) -> Option<SentenceId> {
        self.defining_sentences.get(self).get(&sym).copied()
    }
}

#[cfg(test)]
mod tests {
    use crate::semantics::caches::test_support::kif_layer;

    fn defining(kif: &str, sym: &str) -> Option<String> {
        let layer = kif_layer(kif);
        let id = layer.syntactic.sym_id(sym)?;
        let sid = layer.defining_sentence(id)?;
        Some(crate::syntactic::display::sentence_to_plain_kif(
            sid,
            &layer.syntactic,
        ))
    }

    #[test]
    fn declarations_win_in_priority_order() {
        let kif = "(documentation Dog EnglishLanguage \"A dog.\")\n\
                   (instance Dog Class)\n\
                   (subclass Dog Animal)";
        assert_eq!(
            defining(kif, "Dog").as_deref(),
            Some("(subclass Dog Animal)")
        );
    }

    #[test]
    fn a_headed_root_is_the_fallback() {
        let kif = "(likes John Mary)";
        assert_eq!(defining(kif, "likes").as_deref(), Some("(likes John Mary)"));
        assert_eq!(
            defining(kif, "John"),
            None,
            "an argument alone defines nothing"
        );
    }
}

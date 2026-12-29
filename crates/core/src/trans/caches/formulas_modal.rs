// crates/core/src/trans/caches/formulas_modal.rs
//
// `translation::formulas_modal` -- per-root-sentence modal (possible-worlds)
// THF: the `formulas_thf` lowering, world-indexed by
// [`TranslationLayer::lower_root_modal`] (`trans/lower_modal.rs`).  Sentences
// that cannot be world-indexed cache a structured `ThfDrop` reason.

use crate::cache::{CacheBehavior, EntryCache};
use crate::trans::lower_thf::ThfEntry;
use crate::trans::TranslationLayer;
use crate::types::SentenceId;

/// Behavior for the `translation::formulas_modal` cache.
#[derive(Debug, Default)]
pub(crate) struct FormulasModal;

impl CacheBehavior for FormulasModal {
    type Parent = TranslationLayer;
    type Key = SentenceId;
    type Value = ThfEntry;
    type Side = ();
    type SideSnapshot = ();
    type Tag = ();

    const NAME: &'static str = "translation::formulas_modal";

    fn generate(&self, parent: &TranslationLayer, &sid: &SentenceId) -> ThfEntry {
        parent.lower_root_modal(sid)
    }

    fn consumes(&self) -> &'static [crate::cache::events::EventKind] {
        &[
            crate::cache::events::EventKind::TaxonomyChanged,
            crate::cache::events::EventKind::DomainRangeChanged,
            crate::cache::events::EventKind::PureAddition,
            crate::cache::events::EventKind::RootAdded,
            crate::cache::events::EventKind::RootRemoved,
        ]
    }

    // World-indexes the plain THF lowering of the same sentence.
    fn reads(&self) -> &'static [&'static str] {
        &["translation::formulas_thf"]
    }

    fn react(
        &self,
        _parent: &TranslationLayer,
        events: &[&crate::cache::events::Event],
        store: &EntryCache<SentenceId, ThfEntry>,
        _side: &Self::Side,
    ) -> Vec<crate::cache::events::Event> {
        use crate::cache::events::Event;
        // Exactly the invalidation of `formulas_thf`, whose entries these
        // are derived from.
        let tax = events
            .iter()
            .any(|e| matches!(e, Event::TaxonomyChanged { .. }));
        let pure = events.iter().any(|e| matches!(e, Event::PureAddition));
        let dr = events
            .iter()
            .any(|e| matches!(e, Event::DomainRangeChanged { .. }));
        if (tax && !pure) || dr {
            store.clear();
        }
        for ev in events {
            if let Event::RootRemoved { sid, .. } = ev {
                store.evict_keys(&[*sid]);
            }
        }
        Vec::new()
    }
}

impl TranslationLayer {
    /// The modal [`ThfEntry`] for `sid`, lowering and caching on miss.
    #[cfg(feature = "external-prover")]
    pub(crate) fn formula_modal(&self, sid: SentenceId) -> ThfEntry {
        self.formulas_modal.get(self, sid)
    }
}

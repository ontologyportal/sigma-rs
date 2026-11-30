// crates/core/src/syntactic/caches/sine_index.rs
//
// `syntactic::sine_index` -- the eagerly-maintained SInE (Sine Qua Non) axiom
// selection index.
//
// The index itself (`SineIndex`) and its mechanics -- generality queries,
// `add_axiom` / `remove_axiom` / `rebuild_from` -- live in the `sine` subsystem.
// This file holds the cache behavior, which is *event-driven*: the index tracks
// exactly the promoted axioms.
//
//   * `AxiomsPromoted` -- a session's sentences became axioms -> `add_axiom` each
//     (symbols derived from the store, which still holds the bodies).
//   * `RootRemoved`    -- an axiom was retracted -> `remove_axiom` (idempotent;
//     a no-op for sentences that were never axioms).
//
// The cache's own entries are the per-symbol generality counts; the trigger
// lists, ownership sets, pins and per-axiom entries are side record tables.

use crate::cache::events::{Event, EventKind};
use crate::cache::{EagerMapBehavior, EntryCache, RecordTable};
use crate::syntactic::sine::{SineSide, SineSideSnapshot};
use crate::syntactic::SyntacticLayer;
use crate::types::SymbolId;

/// Behavior for the `syntactic::sine_index` eager keyed index.
#[derive(Debug, Default)]
pub(crate) struct SineCache;

impl EagerMapBehavior for SineCache {
    type Parent = SyntacticLayer;
    type Key = SymbolId;
    type Value = usize;
    type Side = SineSide;
    type SideSnapshot = SineSideSnapshot;

    const NAME: &'static str = "syntactic::sine_index";
    const PAGED: bool = true;

    fn side_tables<'a>(&self, side: &'a SineSide) -> Vec<(&'static str, &'a dyn RecordTable)> {
        vec![
            ("syntactic::sine_index#axioms", &side.axioms),
            ("syntactic::sine_index#triggers", &side.triggers),
            ("syntactic::sine_index#owned", &side.owned),
            ("syntactic::sine_index#pinned", &side.pinned),
        ]
    }

    fn snapshot_resident_side(&self, side: &SineSide) -> SineSideSnapshot {
        side.snapshot(false)
    }

    fn snapshot_side(&self, side: &SineSide) -> SineSideSnapshot {
        side.snapshot(true)
    }

    fn restore_side(&self, side: &SineSide, snap: SineSideSnapshot) {
        side.restore(snap);
    }

    fn consumes(&self) -> &'static [EventKind] {
        &[
            EventKind::AxiomsPromoted,
            EventKind::AxiomsRetracted,
            EventKind::RootRemoved,
            EventKind::TransitiveRelationsChanged,
        ]
    }

    // `react` derives each promoted sid's symbols via `parent.sentence_symbols`,
    // which reads the sentence store; the sentence reactor must run first.
    fn reads(&self) -> &'static [&'static str] {
        &[crate::syntactic::caches::sentences::SentenceCache::NAME]
    }

    fn react(
        &self,
        parent: &SyntacticLayer,
        events: &[&Event],
        // The index methods reach the counts and the side through
        // `parent.sine`, so the split views are unused.
        _store: &EntryCache<SymbolId, usize>,
        _side: &SineSide,
    ) -> Vec<Event> {
        let idx = &parent.sine;
        // The transitive set is settled before promotions are indexed, so
        // facts promoted in the same batch pin under the up-to-date set.
        for e in events {
            if let Event::TransitiveRelationsChanged { added, removed } = e {
                idx.update_transitive(added, removed, |sid, transitive| {
                    parent.pin_for(sid, transitive)
                });
            }
        }
        let transitive = idx.transitive();
        for e in events {
            match e {
                Event::AxiomsPromoted { sids } => {
                    // Per-axiom incremental g_min updates for small edits
                    // (~9 s of a full-SUMO load was once 50k `add_axiom`
                    // threshold recomputes), bulk handling for large
                    // promotions.  A large batch is DEFERRED, not indexed
                    // here: the deferred pairs fold in via `flush_pending`
                    // at the first read (`SyntacticLayer::sine_current`) --
                    // one bulk addition per load, and symbol sets are
                    // captured now while the bodies are guaranteed present.
                    if sids.len() >= idx.bulk_threshold() {
                        idx.defer_axioms(
                            sids.iter().map(|&sid| (sid, parent.sentence_symbols(sid))),
                        );
                    } else {
                        for sid in sids {
                            idx.add_axiom(*sid, parent.sentence_symbols(*sid));
                        }
                    }
                    // Pins do not depend on generality, so they are
                    // registered now even for deferred axioms.
                    for &sid in sids {
                        if let Some(pin) = parent.pin_for(sid, &transitive) {
                            idx.pin(sid, pin);
                        }
                        if parent.sentence_has_variable_head(sid) {
                            idx.mark_higher_order(sid);
                        }
                    }
                }
                Event::RootRemoved { sid, .. } => idx.remove_axiom(*sid),
                Event::AxiomsRetracted { sids } => {
                    for &sid in sids {
                        idx.remove_axiom(sid);
                    }
                }
                _ => {}
            }
        }
        Vec::new()
    }
}

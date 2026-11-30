//! Source AST store and the source reactor.
//!
//! Consumes `SourceAdded` (raw file contents), parses them, and maintains the
//! canonical AST node per formula keyed by content fingerprint. Emits
//! `FormulaAdded` / `FormulaRemoved` (by fingerprint) for the downstream
//! sentence reactor, and `Diagnostic` events for parse errors and duplicate
//! formulas.
//!
//! File ingestion is a replacement: re-ingesting a file diffs its previous
//! fingerprint set against the new parse. A formula's reference set
//! (`references[hash]`) holds the span of every occurrence across all files —
//! it is both the cross-file reference count (gone ⇒ empty) and the set of
//! debug locations. `FormulaAdded` fires when that set goes empty→non-empty
//! (first occurrence anywhere); `FormulaRemoved` fires only when it goes
//! non-empty→empty (last occurrence gone).

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use crate::cache::events::{Event, EventKind, SourcePart};
use crate::cache::{EagerMapBehavior, EntryCache};
use crate::parse::doc::DocItem;
use crate::syntactic::SyntacticLayer;
use crate::{AstNode, Diagnostic, Severity, Span};

mod formula;
mod side;
#[cfg(test)]
mod tests;

pub(crate) use formula::SourceFormula;
pub(crate) use side::{SourceSide, SourceSideSnapshot};
/// Warning event for a formula that appears more than once in a single file.
fn duplicate_warning(dup: &Span, first: &Span) -> Event {
    Event::Diagnostic(Diagnostic {
        kind: "parse",
        range: dup.clone(),
        severity: Severity::Warning,
        code: "duplicate-formula",
        message: format!(
            "duplicate formula ignored; first occurrence at {}:{}",
            first.file, first.line,
        ),
        related: Vec::new(),
        sids: Vec::new(),
        highlight_arg: -1,
        highlight_var: None,
    })
}

/// Dedup one parse by fingerprint: keep the first occurrence of each formula,
/// and emit a `duplicate-formula` warning (citing both spans) for any repeat
/// within the same parse.  Pure — no store access, so it runs outside the lock.
///
/// Returns the deduped map AND the first-occurrence hashes in FILE ORDER —
/// `current` alone (a `HashMap`, `RandomState`) cannot answer "what order were
/// these seen in" without re-scrambling it; `order` is what lets
/// [`apply_source`] emit `FormulaAdded`/`FormulaReferenced` in source order
/// instead of process-random hash-bucket order.  That order ultimately seeds
/// each root's variable-scope-disambiguation counter
/// ([`crate::syntactic::sentence::ScopeCtx`]), which is baked into the
/// sentence's content hash — so an unordered emission here would make the
/// SAME axiom text hash differently from run to run, breaking content
/// addressing (and, downstream, native-prover search reproducibility).
/// Deduplicated formulas by content hash, their first-occurrence order, and
/// the duplicate warnings raised along the way.
type DedupedParse = (HashMap<u64, (AstNode, Span)>, Vec<u64>, Vec<Event>);

fn dedup_parse(parsed: Vec<(u64, AstNode, Span)>) -> DedupedParse {
    let mut current: HashMap<u64, (AstNode, Span)> = HashMap::with_capacity(parsed.len());
    let mut order: Vec<u64> = Vec::with_capacity(parsed.len());
    let mut warnings = Vec::new();
    for (hash, node, span) in parsed {
        match current.get(&hash) {
            Some((_, first)) => warnings.push(duplicate_warning(&span, first)),
            None => {
                current.insert(hash, (node, span));
                order.push(hash);
            }
        }
    }
    (current, order, warnings)
}

/// Apply one file's deduped parse to the store as a *replacement* of that
/// file's prior contents, returning the `FormulaAdded` / `FormulaRemoved`
/// follow-ons.  `FormulaAdded` fires when a fingerprint's reference set goes
/// empty→non-empty (first occurrence anywhere); `FormulaRemoved` fires only
/// when it goes non-empty→empty (last occurrence gone).
///
/// The two halves are also usable apart: a source ingested in batches runs
/// [`add_formulas`] per batch and [`finish_source`] once at the end.
fn apply_source(
    parent: &SyntacticLayer,
    store: &EntryCache<u64, SourceFormula>,
    side: &SourceSide,
    file_key: &str,
    session: &Arc<String>,
    parse: Parse<'_>,
    // Fingerprints whose removal must be deferred (staged update of a promoted
    // axiom): kept live and in the file's membership, recorded in the recycle
    // bin, no `FormulaRemoved`. Empty for ordinary (immediate) ingests.
    protect: &HashSet<u64>,
) -> Vec<Event> {
    let current_hashes: HashSet<u64> = parse.formulas.keys().copied().collect();
    // The file's previous membership, snapshotted before we mutate.
    let prev = side.membership_of(file_key);
    let added = add_formulas(store, side, file_key, session, parse, &prev);
    let finished = finish_source(
        store,
        side,
        file_key,
        session,
        &prev,
        current_hashes,
        protect,
    );
    let mut evs = added.events;
    evs.extend(finished.events);
    evs.extend(closing_events(
        parent,
        added.retained,
        finished.deferred,
        added.new_refs.into_iter().chain(finished.retracted),
    ));
    evs
}

/// Remove from one batch's parse the formulas an earlier batch of the same
/// ingest already carried, returning a duplicate warning for each.
fn drop_seen_in_earlier_batches(
    side: &SourceSide,
    file_key: &str,
    current: &mut HashMap<u64, (AstNode, Span)>,
    order: &mut Vec<u64>,
) -> Vec<Event> {
    let Some(seen) = side.loading.get(file_key) else {
        return Vec::new();
    };
    let mut warnings = Vec::new();
    order.retain(|hash| {
        if !seen.contains(hash) {
            return true;
        }
        if let Some((_, dup)) = current.remove(hash) {
            let first = side
                .references
                .get(hash)
                .and_then(|refs| refs.iter().find(|sp| &*sp.file == file_key).cloned())
                .unwrap_or_else(|| dup.clone());
            warnings.push(duplicate_warning(&dup, &first));
        }
        false
    });
    warnings
}

/// Add one batch of a source being ingested in pieces.  Nothing the source
/// dropped is retracted and its recorded membership is untouched until
/// [`finish_batched`]; what the batch newly references is noted as pending so
/// an interrupted ingest can be undone.
fn add_batch(
    parent: &SyntacticLayer,
    store: &EntryCache<u64, SourceFormula>,
    side: &SourceSide,
    file_key: &str,
    session: &Arc<String>,
    parse: Parse<'_>,
) -> Vec<Event> {
    let prev = side.membership_of(file_key);
    let order = parse.order;
    let added = add_formulas(store, side, file_key, session, parse, &prev);
    side.loading
        .entry(file_key.to_string())
        .or_default()
        .extend(order.iter().copied());
    if !added.new_refs.is_empty() {
        side.pending
            .entry(file_key.to_string())
            .or_default()
            .extend(added.new_refs.iter().copied());
    }
    let mut evs = added.events;
    evs.extend(closing_events(
        parent,
        added.retained,
        Vec::new(),
        added.new_refs,
    ));
    evs
}

/// Close a batched ingest of `file_key`: its new contents are everything the
/// batches carried.
fn finish_batched(
    parent: &SyntacticLayer,
    store: &EntryCache<u64, SourceFormula>,
    side: &SourceSide,
    file_key: &str,
    session: &Arc<String>,
) -> Vec<Event> {
    let prev = side.membership_of(file_key);
    let seen = side
        .loading
        .remove(file_key)
        .map(|(_, seen)| seen)
        .unwrap_or_default();
    let finished = finish_source(store, side, file_key, session, &prev, seen, &HashSet::new());
    side.pending.remove(file_key);
    let mut evs = finished.events;
    evs.extend(closing_events(
        parent,
        Vec::new(),
        finished.deferred,
        finished.retracted,
    ));
    evs
}

/// The batched tallies that close a reconcile step.  `references` are the
/// fingerprints whose source occurrences changed, resolved to their roots
/// while the sentence store still maps them: a retracted formula's are gone
/// once the store reacts, and a brand-new one's are not there yet.
fn closing_events(
    parent: &SyntacticLayer,
    retained: Vec<u64>,
    deferred: Vec<u64>,
    references: impl IntoIterator<Item = u64>,
) -> Vec<Event> {
    let mut evs = Vec::new();
    if !retained.is_empty() {
        evs.push(Event::FormulasUnchanged { nodes: retained });
    }
    if !deferred.is_empty() {
        evs.push(Event::FormulasRecycled { nodes: deferred });
    }
    let mut references = references.into_iter().peekable();
    if references.peek().is_some() {
        let mut sids: Vec<crate::SentenceId> = references
            .flat_map(|fp| parent.roots_of_fingerprint(fp))
            .collect();
        sids.sort_unstable();
        sids.dedup();
        evs.push(Event::SourceReferencesChanged { sids });
    }
    evs
}

/// What [`finish_source`] did.
struct Finished {
    /// `FormulaRemoved` for each formula whose last reference went.
    events: Vec<Event>,
    /// Fingerprints whose removal was deferred into the recycle bin.
    deferred: Vec<u64>,
    /// Fingerprints that lost one of their references.
    retracted: Vec<u64>,
}

/// What [`add_formulas`] did with one parse.
struct Added {
    /// `FormulaAdded` / `FormulaReferenced`, in file order.
    events: Vec<Event>,
    /// Fingerprints carried over unchanged (present in both the previous
    /// membership and this parse).
    retained: Vec<u64>,
    /// Fingerprints this source did not reference before.
    new_refs: Vec<u64>,
}

/// One deduped parse on its way into the store.
struct Parse<'a> {
    /// The formulas, by content hash.
    formulas: HashMap<u64, (AstNode, Span)>,
    /// First-occurrence hashes in FILE order (see `dedup_parse`) -- iterated
    /// instead of `formulas`' own (RandomState) key order so `FormulaAdded`
    /// fires in a KB-content-determined sequence.
    order: &'a [u64],
    /// The text the formulas were read from.
    text: &'a SourceText<'a>,
}

/// The text a parse was read from, for keeping each formula as its own text.
struct SourceText<'a> {
    contents: &'a str,
    /// Byte offset in the whole source at which `contents` begins.
    origin: usize,
    kif: bool,
}

impl SourceText<'static> {
    /// No text: every formula is kept as its tree.
    #[cfg(test)]
    const NONE: Self = Self {
        contents: "",
        origin: 0,
        kif: false,
    };
}

impl<'a> SourceText<'a> {
    /// A source's `contents` is its whole text, or, when it also carries
    /// ready-made `nodes`, the stretch of text beginning at the first of them.
    fn of_source(file: &'a crate::types::SourceFile, nodes: &[AstNode]) -> Self {
        let origin = match &file.prebuilt {
            Some(_) => nodes.first().map_or(0, |node| node.span().offset),
            None => 0,
        };
        Self {
            contents: &file.contents,
            origin,
            kif: matches!(file.parser, crate::Parser::Kif { .. }),
        }
    }

    /// The text `span` covers, when this is KIF text that reaches it.
    fn of(&self, span: &Span) -> Option<&'a str> {
        if !self.kif {
            return None;
        }
        let start = span.offset.checked_sub(self.origin)?;
        let end = span.end_offset.checked_sub(self.origin)?;
        self.contents.get(start..end)
    }
}

/// Add one parse of `file_key` to the store: reference every formula in it,
/// storing those seen for the first time anywhere.  `prev` is the source's
/// membership before this ingest.  Removes nothing.
fn add_formulas(
    store: &EntryCache<u64, SourceFormula>,
    side: &SourceSide,
    file_key: &str,
    session: &Arc<String>,
    parse: Parse<'_>,
    prev: &HashSet<u64>,
) -> Added {
    let Parse {
        formulas: mut current,
        order,
        text,
    } = parse;
    let mut added = Added {
        events: Vec::new(),
        retained: Vec::new(),
        new_refs: Vec::new(),
    };
    for hash in order.iter().copied() {
        let Some((node, span)) = current.remove(&hash) else {
            continue;
        };
        let mut refs = side.references.get(&hash).unwrap_or_default();
        if prev.contains(&hash) {
            // Retained (unchanged or moved within this file): refresh this
            // file's span; the reference set stays non-empty, so no KB event.
            refs.retain(|sp| &*sp.file != file_key);
            refs.insert(span);
            side.references.update(hash, refs);
            // Present in the new content, so clear any stale "pending deletion"
            // mark a prior staged reload left in the recycle bin.
            side.unrecycle(file_key, hash);
            added.retained.push(hash);
        } else {
            let was_empty = refs.is_empty();
            refs.insert(span);
            side.references.update(hash, refs);
            added.new_refs.push(hash);
            if was_empty {
                // First occurrence anywhere. `nodes` are keyed by content
                // fingerprint, so the canonical AST is immutable; insert once.
                let written = text.of(node.span());
                store.insert_new(hash, SourceFormula::capture(&node, hash, written));
                let ast = Arc::new(node);
                added.events.push(Event::FormulaAdded {
                    node: hash,
                    session: session.clone(),
                    ast: Some(ast),
                });
            } else {
                // Already referenced elsewhere, so no `FormulaAdded` — but this
                // session newly references it, and the session/scope indices need
                // to learn that ownership.
                added.events.push(Event::FormulaReferenced {
                    node: hash,
                    session: session.clone(),
                });
            }
        }
    }
    added
}

/// Close a reconcile of `file_key` whose new contents are `current_hashes`:
/// retract what the source dropped since `prev` and record its new membership.
fn finish_source(
    store: &EntryCache<u64, SourceFormula>,
    side: &SourceSide,
    file_key: &str,
    session: &Arc<String>,
    prev: &HashSet<u64>,
    mut current_hashes: HashSet<u64>,
    protect: &HashSet<u64>,
) -> Finished {
    let mut evs = Vec::new();
    let mut retracted = Vec::new();

    // Formulas this file dropped: retract this file's span, and emit
    // FormulaRemoved ONLY when the last reference is gone.
    let dropped: Vec<u64> = prev.difference(&current_hashes).copied().collect();
    let mut deferred: Vec<u64> = Vec::new();
    for hash in dropped {
        // Staged removal of a promoted axiom: defer, leaving the formula intact
        // (ref + membership) and recording it in the recycle bin instead.
        if protect.contains(&hash) {
            side.recycle(file_key, hash);
            deferred.push(hash);
            continue;
        }
        let now_empty = match side.retract_span(file_key, hash) {
            Some(now_empty) => {
                retracted.push(hash);
                now_empty
            }
            None => false,
        };
        if !now_empty && !side.session_references(session, hash) {
            evs.push(Event::FormulaDereferenced {
                node: hash,
                session: session.clone(),
            });
        }
        if now_empty {
            let ast = store
                .get(&hash)
                .and_then(SourceFormula::into_tree)
                .map(Arc::new);
            store.evict_keys(&[hash]);
            evs.push(Event::FormulaRemoved { node: hash, ast });
        }
    }
    // Deferred (recycled) formulas stay part of the file's membership so a later
    // reconcile still sees them; they leave only on `accept_kif_update`.
    current_hashes.extend(deferred.iter().copied());

    // The file's set is now exactly this parse.
    side.file_hashes
        .insert(file_key.to_string(), current_hashes);
    // Record the source under its session's eviction group so `flush_session`
    // can reconcile every source the session produced.
    side.session_sources
        .entry(session.to_string())
        .or_default()
        .insert(file_key.to_string());
    Finished {
        events: evs,
        deferred,
        retracted,
    }
}

/// Behavior for the `syntactic::source` AST store / reactor.
#[derive(Debug, Default)]
pub(crate) struct SourceCache;

impl SourceCache {
    /// The side snapshot minus the reference table a record store keeps
    /// separately.
    fn snapshot_small_side(&self, side: &SourceSide) -> SourceSideSnapshot {
        SourceSideSnapshot {
            file_hashes: side
                .file_hashes
                .iter()
                .map(|e| (e.key().clone(), e.value().clone()))
                .collect(),
            references: HashMap::new(),
            origins: side
                .origins
                .iter()
                .map(|e| (e.key().clone(), e.value().clone()))
                .collect(),
            pending: side
                .pending
                .iter()
                .map(|e| (e.key().clone(), e.value().clone()))
                .collect(),
        }
    }
}

impl EagerMapBehavior for SourceCache {
    type Parent = SyntacticLayer;
    type Key = u64;
    type Value = SourceFormula;
    type Side = SourceSide;
    type SideSnapshot = SourceSideSnapshot;

    const NAME: &'static str = "syntactic::source";
    const PAGED: bool = true;

    fn consumes(&self) -> &'static [EventKind] {
        &[EventKind::SourceAdded]
    }

    fn produces(&self) -> &'static [EventKind] {
        &[
            EventKind::FormulaAdded,
            EventKind::FormulaRemoved,
            EventKind::FormulaReferenced,
            EventKind::SourceReferencesChanged,
        ]
    }

    fn side_tables<'a>(
        &self,
        side: &'a SourceSide,
    ) -> Vec<(&'static str, &'a dyn crate::cache::RecordTable)> {
        vec![("syntactic::source#references", &side.references)]
    }

    fn snapshot_resident_side(&self, side: &SourceSide) -> SourceSideSnapshot {
        self.snapshot_small_side(side)
    }

    fn snapshot_side(&self, side: &SourceSide) -> SourceSideSnapshot {
        SourceSideSnapshot {
            references: side.references.snapshot(),
            ..self.snapshot_small_side(side)
        }
    }

    fn restore_side(&self, side: &SourceSide, snap: SourceSideSnapshot) {
        for (k, v) in snap.file_hashes {
            side.file_hashes.insert(k, v);
        }
        for (k, v) in snap.references {
            side.references.update(k, v);
        }
        for (k, v) in snap.origins {
            side.origins.insert(k, v);
        }
        for (k, v) in snap.pending {
            side.pending.insert(k, v);
        }
    }

    fn react(
        &self,
        parent: &SyntacticLayer,
        events: &[&Event],
        store: &EntryCache<Self::Key, Self::Value>,
        side: &SourceSide,
    ) -> Vec<Event> {
        events
            .iter()
            .filter_map(|event| {
                match event {
                    Event::SourceAdded {
                        file,
                        session,
                        staged,
                        part,
                    } => {
                        let parser = &file.parser;
                        // Source identity used to reconcile a source against its own
                        // previous contents. File ingests carry a real `path`; inline
                        // sources (`tell`, and the empty truncation `flush_session`
                        // re-ingests) carry an empty path but the same `session`, so
                        // inline content is keyed by session to keep distinct sessions
                        // isolated.
                        let file_key = file.key();
                        if matches!(file.origin, crate::types::FileOrigin::Inline) {
                            side.mark_inline(&file_key);
                        }
                        // Baseline for a later "has this changed since I loaded
                        // it" check — replaced on every re-ingest, including a
                        // staged truncate, which is fine: a truncated source's
                        // membership goes empty too, so a stale/unknown baseline
                        // for it is inert.
                        if *part != SourcePart::Batch {
                            side.set_origin(&file_key, file.origin.clone());
                        }
                        if *part == SourcePart::Finish {
                            return Some(finish_batched(parent, store, side, &file_key, session));
                        }
                        let mut out = Vec::new();
                        let nodes: Vec<AstNode> = if file.prebuilt.is_none() {
                            // -- Outside the lock: parse + fingerprint + dedup ----------
                            let (nodes, errs) = parser.parse(file.contents.as_str(), &file_key);
                            out.extend(
                                errs.iter()
                                    .map(|(_, e)| Event::Diagnostic(e.to_diagnostic())),
                            );
                            nodes
                                .into_iter()
                                .filter_map(|doc| match doc {
                                    DocItem::Stmt(node) => Some(node),
                                    _ => None,
                                })
                                .collect()
                        } else {
                            // Filed under this source, so flushing or
                            // re-ingesting it finds them, whatever file the
                            // tree was parsed as.
                            let mut nodes = file.prebuilt.clone().unwrap();
                            for node in &mut nodes {
                                node.attribute_to(&file_key);
                            }
                            nodes
                        };

                        let text = SourceText::of_source(file, &nodes);
                        let parsed = nodes
                            .into_iter()
                            .map(|node| {
                                // Strip top-level statement metadata (role/name/source
                                // from a dialect parser) so only the bare formula is
                                // fingerprinted, stored, and built into a sentence.
                                let node = node.strip_annotation();
                                let hash = node.fingerprint();
                                let span = node.span().clone();
                                (hash, node, span)
                            })
                            .collect();
                        let (mut current, mut order, mut dup_warnings) = dedup_parse(parsed);
                        out.append(&mut dup_warnings);
                        if *part == SourcePart::Batch {
                            out.extend(drop_seen_in_earlier_batches(
                                side,
                                &file_key,
                                &mut current,
                                &mut order,
                            ));
                        }

                        // The new parse, captured before `apply_source` mutates it,
                        // for tombstone bookkeeping.
                        let new_fps: HashSet<u64> = current.keys().copied().collect();
                        // For a staged file update, defer removal of any promoted axiom
                        // currently in this source: those go to the recycle bin (commit)
                        // and a session tombstone (scoped view).
                        let protect: HashSet<u64> = if *staged {
                            side.fingerprints_of(&file_key)
                                .into_iter()
                                .filter(|fp| {
                                    parent
                                        .roots_of_fingerprint(*fp)
                                        .iter()
                                        .any(|s| parent.sessions.is_axiom(*s))
                                })
                                .collect()
                        } else {
                            HashSet::new()
                        };

                        // -- Under the lock: pure map ops on the store --------------
                        let session = session.clone();
                        let parse = Parse {
                            formulas: current,
                            order: &order,
                            text: &text,
                        };
                        let follow_on = if *part == SourcePart::Batch {
                            add_batch(parent, store, side, &file_key, &session, parse)
                        } else {
                            apply_source(parent, store, side, &file_key, &session, parse, &protect)
                        };

                        // -- Negative overlay (session tombstones), scoped to this
                        //    review session. Operates only on fingerprints that already
                        //    existed (deferred axioms + retained formulas); brand-new
                        //    additions have no `forward` entry yet.
                        let sid = crate::syntactic::caches::session::session_id(&session);
                        let sids_of = |fp: u64| parent.roots_of_fingerprint(fp);
                        if *staged {
                            // Promoted axioms this update drops → tombstone in `session`.
                            for fp in protect.iter().filter(|fp| !new_fps.contains(fp)) {
                                for s in sids_of(*fp) {
                                    parent.sessions.add_tombstone(sid, s);
                                }
                            }
                        }
                        // A formula present in the new content is kept/re-asserted, so
                        // it leaves this session's tombstones.
                        if parent.sessions.has_tombstones(sid) {
                            for fp in &new_fps {
                                for s in sids_of(*fp) {
                                    parent.sessions.untombstone(sid, s);
                                }
                            }
                        }

                        out.extend(follow_on);
                        Some(out)
                    }
                    _ => None,
                }
            })
            .flatten()
            .collect()
    }
}

impl SyntacticLayer {
    /// Whether `session` holds any inline (`tell`) assertion.  Inline content is
    /// never liftable, so `make_session_axiomatic` rejects such a session.
    pub(crate) fn session_has_inline_assertions(&self, session: &str) -> bool {
        let side = self.source.side();
        side.sources_of_session(session)
            .iter()
            .any(|k| side.is_inline_source(k))
    }

    /// Whether root `sid` exists only as something told: every occurrence is
    /// in a scratch source (an inline `tell`, query staging) and it was never
    /// promoted.  A sentence with no recorded source counts as a file's.
    #[cfg(feature = "lexicon")]
    pub(crate) fn is_told_only(&self, sid: crate::SentenceId) -> bool {
        if self.sessions.is_axiom(sid) {
            return false;
        }
        let fingerprints = self.fingerprints_producing(sid);
        let side = self.source.side();
        !fingerprints.is_empty()
            && fingerprints.iter().all(|fp| {
                side.references.get(fp).is_some_and(|spans| {
                    spans
                        .iter()
                        .all(|span| SourceSide::is_scratch_key(&span.file))
                })
            })
    }

    /// True if `session` promoted a root sentence `source_key` produces.
    ///
    /// Used by session flush so a source whose session committed knowledge
    /// from it is not reconciled away.  A source that only restates an axiom
    /// some other session promoted is flushed: the axiom lives on through its
    /// own source.
    pub(crate) fn source_promoted_by(&self, source_key: &str, session: &str) -> bool {
        self.source
            .side()
            .fingerprints_of(source_key)
            .into_iter()
            .flat_map(|fp| self.roots_of_fingerprint(fp))
            .any(|sid| self.sessions.promoted_by(sid, session))
    }

    /// A fresh, unique source key (`__{kind}(N)__`): `inline` for a `tell`,
    /// or a per-call tag for a source staged and rolled back within one call
    /// (an ask's hypotheses or conjecture), so concurrent calls never
    /// reconcile against each other.  The leading `__` keeps it out of
    /// user-visible source attribution.
    pub(crate) fn unique_source_key(&self, kind: &str) -> String {
        self.source.side().next_scratch_key(kind)
    }

    /// The fingerprints currently recycled (staged for removal) for `source_key`.
    pub(crate) fn recycled_fingerprints_of(&self, source_key: &str) -> Vec<u64> {
        self.source.side().recycled_of(source_key)
    }

    /// How many reference-table entries are held in memory.
    #[cfg(all(test, feature = "persist"))]
    pub(crate) fn loaded_source_references(&self) -> usize {
        self.source.side().references.loaded_len()
    }

    /// Drop one `source_key → fp` reference; returns `true` when the last
    /// reference is gone (the formula is now unreferenced KB-wide).
    pub(crate) fn drop_source_ref(&self, source_key: &str, fp: u64) -> bool {
        self.source.side().drop_ref(source_key, fp)
    }

    /// Clear `source_key`'s recycle bin (its staged removals).
    pub(crate) fn clear_source_recycle(&self, source_key: &str) {
        self.source.side().clear_recycle(source_key)
    }

    /// Forget all source bookkeeping for `session`.
    pub(crate) fn forget_source_session(&self, session: &str) {
        self.source.side().forget_session(session)
    }

    /// The source keys belonging to `session`.
    pub(crate) fn sources_of_session(&self, session: &str) -> Vec<String> {
        self.source.side().sources_of_session(session)
    }

    /// The canonical source `AstNode` for a formula fingerprint, if still
    /// present.
    pub(crate) fn source_ast(&self, fp: u64) -> Option<AstNode> {
        self.source.get(&fp)?.into_tree()
    }

    /// The canonical source range of a formula fingerprint, if still present.
    pub(crate) fn source_formula_span(&self, fp: u64) -> Option<Span> {
        self.source.get(&fp).map(|formula| formula.span().clone())
    }

    /// The source formula whose canonical range covers byte `offset` in `file`.
    ///
    /// The store keeps one canonical `AstNode` per fingerprint (carrying its
    /// first occurrence's spans), so this resolves offsets against that first
    /// occurrence: correct for a singly-loaded file, but a formula duplicated
    /// across files is located only at its canonical site.
    pub(crate) fn source_node_at(&self, file: &str, offset: usize) -> Option<AstNode> {
        self.file_fingerprints(file).into_iter().find_map(|fp| {
            let formula = self.source.get(&fp)?;
            let sp = formula.span();
            (!sp.is_synthetic()
                && &*sp.file == file
                && offset >= sp.offset
                && offset < sp.end_offset)
                .then(|| formula.into_tree())
                .flatten()
        })
    }

    /// Every file tag currently loaded (the source store's per-file membership).
    pub(crate) fn source_files(&self) -> Vec<String> {
        self.source
            .side()
            .file_hashes
            .iter()
            .map(|e| e.key().clone())
            .collect()
    }

    /// The content fingerprints a file contributed (its formulas).
    pub(crate) fn file_fingerprints(&self, file: &str) -> Vec<u64> {
        self.source
            .side()
            .file_hashes
            .get(file)
            .map(|set| set.iter().copied().collect())
            .unwrap_or_default()
    }

    /// The provenance recorded at `file`'s most recent ingest (its
    /// mtime/content-hash or branch/commit at that time), if any — the
    /// baseline a later freshness check compares the current file/repo state
    /// against.
    pub(crate) fn file_origin(&self, file: &str) -> Option<crate::types::FileOrigin> {
        self.source.side().origin_of(file)
    }

    /// The root sentence ids a file produced — its fingerprints resolved through
    /// the sentence store's `forward` (`fingerprint → roots`) map.
    pub(crate) fn file_root_sids(&self, file: &str) -> Vec<crate::SentenceId> {
        let mut sids = Vec::new();
        for fp in self.file_fingerprints(file) {
            sids.extend(self.roots_of_fingerprint(fp));
        }
        sids
    }

    /// The source `AstNode` that produced root `sid` (its first source
    /// fingerprint), if any — the source-side provenance of a stored root.
    #[cfg(any(feature = "external-prover", feature = "native-prover"))]
    pub(crate) fn source_node_of(&self, sid: crate::SentenceId) -> Option<AstNode> {
        let fp = self.fingerprints_producing(sid).into_iter().next()?;
        self.source_ast(fp)
    }

    /// Source range of root `sid` (from its source AST); `None` for synthetic
    /// sentences with no source fingerprint.
    pub(crate) fn source_span_of(&self, sid: crate::SentenceId) -> Option<Span> {
        let fp = self.fingerprints_producing(sid).into_iter().next()?;
        self.source_formula_span(fp)
    }

    /// Whether a source of `session` references fingerprint `fp`.
    pub(crate) fn session_references(&self, session: &str, fp: u64) -> bool {
        self.source.side().session_references(session, fp)
    }

    /// Every real source occurrence of root `sid`, ordered by file and source
    /// position. Identical formulas in different sources share a fingerprint,
    /// so this returns every source reference rather than only the canonical AST.
    /// Synthetic spans and scratch sources (`__inline(N)__`, query staging)
    /// are not occurrences.
    pub(crate) fn source_spans(&self, sid: crate::SentenceId) -> Vec<Span> {
        let mut spans = Vec::new();
        for fp in self.fingerprints_producing(sid) {
            if let Some(references) = self.source.side().references.get(&fp) {
                spans.extend(
                    references
                        .iter()
                        .filter(|span| {
                            !span.is_synthetic() && !SourceSide::is_scratch_key(&span.file)
                        })
                        .cloned(),
                );
            }
        }
        spans.sort_by(|a, b| {
            a.file
                .cmp(&b.file)
                .then(a.offset.cmp(&b.offset))
                .then(a.end_offset.cmp(&b.end_offset))
        });
        spans.dedup();
        spans
    }
}

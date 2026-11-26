//! Bottom layer of the KB stack.  The [`SyntacticLayer`] provides the
//! syntactical construction structure and methods for KIF-based symbol
//! tables.  This is the primary persistent layer, constructed following
//! parsing of input strings.
//!
//! Submodules split the impl across responsibilities:
//!   intern.rs   -- symbol interning + name/id lookup
//!   sentence.rs -- sentence allocation, AST -> Sentence build, ScopeCtx
//!   index.rs    -- occurrence + head + axiom-symbol indices
//!   remove.rs   -- sentence/file removal + orphaned-symbol pruning
//!   lookup.rs   -- head-based sentence lookup (`by_head`)
//!   pattern.rs  -- typed structural pattern matching (`SentencePattern`, `find_by_pattern`)
//!   position.rs -- position-based queries (byte offset -> element)
//!   display.rs  -- ANSI / plain KIF rendering
//!   load.rs     -- top-level `load_kif` driver
//!   persist.rs  -- LMDB persistence helpers (cfg `persist`)

use std::collections::HashMap;

use crate::cache::events::Event;
use crate::cache::{Cache, CacheBehavior, CacheConfig, Eager, EagerMap};
use crate::layer::{Layer, NoLayer};
use crate::semantics::SemanticLayer;
use crate::types::{ElementVec, SentenceId};
use crate::DiagResult;

use caches::axiom_index::AxiomIndex;
use caches::occurrences::OccurrenceIndex;
use caches::residue_index::ResidueCache;
use caches::search_text::SearchText;
use caches::sentence_symbols::SentenceSymbols;
use caches::sentence_vars::SentenceVars;
use caches::sentences::SentenceCache;
use caches::session::SessionCache;
use caches::source::SourceCache;
use caches::symbol::SymbolCache;
use caches::term_facts::TermFactsCache;

pub mod collect;
pub mod display;
#[cfg(test)]
#[path = "tests.rs"]
mod e2e;
pub mod position;
mod select;
pub mod sentence;
pub(crate) mod session_tags;
pub mod sine;
#[cfg(any(feature = "external-prover", feature = "native-prover"))]
pub(crate) use select::SelectionParams;
pub mod caches;
pub(crate) mod pattern;

pub(crate) use display::{sentence_to_plain_kif, SourceMode};

/// The parsed store containing parsed sentences, symbols, and literals.
///
/// Populated incrementally by [`Self::load_kif`].  Symbol and sentence IDs are
/// stable `u64` values driven by explicit atomic-style counters that can be
/// seeded from LMDB on `open()`, ensuring no ID collision between in-memory
/// and persisted data.
#[derive(Debug)]
pub(crate) struct SyntacticLayer {
    /// Store for all AST Source node information.  Disabled when source caching
    /// is off.
    pub source: EagerMap<SourceCache>,
    /// Primary sentence store: content-addressed `EagerMap`
    /// (`SentenceId → Arc<Sentence>`) with provenance / refcount / scope
    /// companion state in its `Side`.
    pub sentences: EagerMap<SentenceCache>,
    /// Symbol table: content-addressed (`SymbolId = hash(name)`) name store with
    /// sparse Skolem side-data.  Written imperatively by the sentence build path
    /// (`intern`); reacts to no events.
    pub symbols: EagerMap<SymbolCache>,
    /// Per-session sentence membership + axiom status.  Membership is written
    /// imperatively by the build path (`register`); the cache reacts to
    /// `SessionAxiomatized` to flip a session's axiom flag.
    pub(crate) sessions: EagerMap<SessionCache>,
    /// Reverse index: SymbolId -> every occurrence of that symbol in the KB.
    pub occurrences: EagerMap<OccurrenceIndex>,
    /// Root sentences indexed by residue fingerprints — the view lattice
    /// unifying head/subject/partial-pattern lookup, with decodable two-word
    /// sketches.  See [`caches::residue_index`].
    pub residue: Eager<ResidueCache>,
    /// Each symbol's natural-language text (`termFormat` / `documentation` /
    /// `format`), the table search scans.  See [`caches::search_text`].
    pub(crate) search_text: EagerMap<SearchText>,
    /// Axiom-occurrence reverse index: symbol -> axiom SentenceIds it appears in.
    pub(crate) axiom_index: EagerMap<AxiomIndex>,
    /// Compute cache listing all symbols inside a sentence (recursive).
    /// Memoization and persistence disabled by default.
    pub(crate) sentence_symbols: Cache<SentenceSymbols>,
    /// Compute cache listing all variables inside a sentence (recursive).
    /// Memoization and persistence disabled by default.
    pub(crate) sentence_vars: Cache<SentenceVars>,
    /// Lazy per-sid structural term facts (ground / size / depth /
    /// symbol Bloom), content-addressed and reactive on `RootRemoved`.
    /// See [`caches::term_facts`].
    pub(crate) term_facts: Cache<TermFactsCache>,
    /// Synthetic SentenceId → origin root.
    pub(crate) synthetic_origin: HashMap<SentenceId, SentenceId>,

    /// Eagerly-maintained SInE (Sine Qua Non) axiom-selection index.
    ///
    /// Participates in [`CacheConfig`] (can be disabled in tests) and is
    /// persisted.
    ///
    /// Use the `sine_add_axiom` / `sine_remove_axiom` / `sine_add_axioms` /
    /// `sine_rebuild` wrapper methods, which handle symbol extraction.
    /// For reads use [`Self::sine_current`].  See [`caches::sine_index`].
    pub(crate) sine: sine::SineIndex,

    /// Shared cache config (an `Arc`-backed clone every cache here also holds).
    pub(crate) config: CacheConfig,
}

impl SyntacticLayer {
    /// Load `text` (tagged `file`) as base-KB **axioms**: ingest, then
    /// axiomatize the session so its roots are permanent.  Returns hard parse
    /// errors.
    ///
    /// Formulas containing row variables (`@VAR`) are automatically expanded into
    /// up to [`crate::row_vars::MAX_ARITY`] concrete variants before being stored.
    ///
    /// ## Error-recovery semantics
    ///
    /// The KIF parser is error-recovering: it returns every top-level
    /// sentence it *could* parse alongside a diagnostic for each bad
    /// one.  Recovered nodes are committed, so a mid-edit file keeps the
    /// rest of its symbols even when one sentence fails to parse.
    pub(crate) fn load_kif(&mut self, text: &str, file: &str) -> Vec<crate::Diagnostic> {
        let errors = self.load_kif_assert(text, file);
        let _ = self.cascade(vec![Event::SessionAxiomatized {
            session: file.to_owned(),
        }]);
        errors
    }

    /// Load `text` (tagged `file`) as transient **assertions** — ingest only,
    /// no axiomatization.  Roots stay transient (and are evictable when the
    /// session is dropped, unless another session also produced them).
    ///
    /// Hands the raw file to the source reactor as a single `SourceAdded`; the
    /// cascade does the rest: `source` parses + macro-expands + dedups by
    /// fingerprint and emits `FormulaAdded`/`FormulaRemoved`; `store` builds
    /// + CAF-normalizes and emits `RootAdded`; the occurrence / head / axiom
    ///   indices react.  Parse errors and duplicate-formula warnings surface as
    ///   `Event::Diagnostic`.
    pub(crate) fn load_kif_assert(&mut self, text: &str, file: &str) -> Vec<crate::Diagnostic> {
        let source = crate::types::SourceFile {
            parser: crate::Parser::Kif { options: None },
            name: file.to_owned(),
            // `path` is stamped into each node's `span.file`; keep it equal to
            // the file tag.
            path: std::path::PathBuf::from(file),
            origin: crate::types::FileOrigin::Inline,
            contents: text.to_owned(),
            prebuilt: None,
        };
        let outcome = self.cascade(vec![Event::SourceAdded {
            session: std::sync::Arc::new(file.to_owned()),
            file: source,
            staged: false,
            part: crate::cache::events::SourcePart::Whole,
        }]);
        let errors = outcome.errors;

        crate::log!(
            Info,
            "sigmakee_rs_core::syntactic",
            format!(
                "loaded '{}': {} root sentences, {} errors",
                file,
                self.num_roots(),
                errors.len()
            )
        );
        errors
    }

    /// Create an empty `SyntacticLayer` with caches configured by `cfg`.
    pub(crate) fn with_config(cfg: &CacheConfig) -> Self {
        // The per-sentence symbol/variable scans are disabled by default;
        // enable via `cfg.enable("syntactic::sentence_*")`.
        cfg.disable(SentenceSymbols::NAME);
        cfg.disable(SentenceVars::NAME);
        Self {
            source: EagerMap::new(cfg, SourceCache),
            sentences: EagerMap::new(cfg, SentenceCache),
            symbols: EagerMap::new(cfg, SymbolCache),
            sessions: EagerMap::new(cfg, SessionCache),
            occurrences: EagerMap::new(cfg, OccurrenceIndex),
            residue: Eager::new(cfg, ResidueCache),
            search_text: EagerMap::new(cfg, SearchText),
            axiom_index: EagerMap::new(cfg, AxiomIndex),
            sentence_symbols: Cache::new(cfg, SentenceSymbols),
            sentence_vars: Cache::new(cfg, SentenceVars),
            term_facts: Cache::new(cfg, TermFactsCache),
            synthetic_origin: HashMap::new(),
            sine: sine::SineIndex::new(cfg),
            config: cfg.clone(),
        }
    }
}

impl Default for SyntacticLayer {
    fn default() -> Self {
        Self::with_config(&CacheConfig::default())
    }
}

// -- Rewrite / session support ----------------------------------------------
impl SyntacticLayer {
    /// All implication-shaped roots.  Every root is CAF-normalized, so this is a
    /// straight scan for `(=> …)`-headed roots.
    pub(crate) fn normal_implications(&self) -> Vec<SentenceId> {
        self.root_sids()
            .into_iter()
            .filter(|&sid| {
                self.sentence(sid)
                    .is_some_and(|s| matches!(s.op(), Some(crate::parse::OpKind::Implies)))
            })
            .collect()
    }

    /// The id the ingest-normalized negation of stored sentence `sid` would
    /// have. Ingest keeps every stored formula negation-normalized
    /// (parse/macros/caf.rs `push_negation_inward`: `not` over `and`/`or`
    /// pushed by De Morgan, double negations cancelled), so the negation must
    /// be computed in that same normal form for a content-hash probe to find
    /// it:
    ///
    ///   * not (not X)      = X
    ///   * not (and A B ..) = (or (not A) (not B) ..)  (children recursively)
    ///   * not (or A B ..)  = (and (not A) (not B) ..)
    ///   * not other        = (not other)  (atoms, `=>`, `<=>`, quantifiers --
    ///     the fragments ingest leaves un-pushed)
    ///
    /// Hash-only: nothing is interned or stored. `None` for unresolvable ids
    /// or element shapes ingest cannot produce in formula position.
    pub(crate) fn negation_id(&self, sid: SentenceId) -> Option<SentenceId> {
        use crate::parse::OpKind;
        use crate::types::{Element, Sentence};
        let wrap = |el: Element| -> SentenceId {
            Sentence {
                parent: Vec::new(),
                elements: [Element::Op(OpKind::Not), el].into_iter().collect(),
            }
            .hash()
        };
        let s = self.sentence(sid)?;
        match s.elements.first() {
            Some(Element::Op(OpKind::Not)) if s.elements.len() == 2 => match &s.elements[1] {
                Element::Sub(inner) => Some(*inner),
                // `(not <bare atom>)`: its negation is the bare element, which
                // is not a sentence.
                _ => None,
            },
            Some(Element::Op(op @ (OpKind::And | OpKind::Or))) => {
                let dual = if *op == OpKind::And {
                    OpKind::Or
                } else {
                    OpKind::And
                };
                let mut elements = Vec::with_capacity(s.elements.len());
                elements.push(Element::Op(dual));
                for el in s.elements.iter().skip(1) {
                    elements.push(match el {
                        Element::Sub(c) => Element::Sub(self.negation_id(*c)?),
                        // A bare propositional atom child: ingest negates it as
                        // the sub-sentence `(not <atom>)`.
                        Element::Symbol(_) | Element::Variable { .. } => {
                            Element::Sub(wrap(el.clone()))
                        }
                        _ => return None,
                    });
                }
                Some(
                    Sentence {
                        parent: Vec::new(),
                        elements: elements.into_iter().collect(),
                    }
                    .hash(),
                )
            }
            _ => Some(wrap(Element::Sub(sid))),
        }
    }

    /// Allocate a synthetic (rewritten) sentence from `elements` into the main
    /// sentence store, returning its content-hash id.  `_origin` is the root the
    /// rewrite derived it from; the synthetic is stored parent-less.
    pub(crate) fn push_synthetic_sentence(
        &self,
        elements: ElementVec,
        _origin: SentenceId,
    ) -> SentenceId {
        self.sentences.push_sentence(elements)
    }
}

impl Layer for SyntacticLayer {
    type Inner = NoLayer;
    type Outer = SemanticLayer;

    fn inner(&self) -> Option<&NoLayer> {
        None
    }
    fn outer(&self) -> Option<&SemanticLayer> {
        None
    }

    fn schedule_cell(&self) -> &'static crate::layer::ScheduleCell {
        static CELL: crate::layer::ScheduleCell = std::sync::OnceLock::new();
        &CELL
    }

    fn cache_config(&self) -> &CacheConfig {
        &self.config
    }

    fn initialize_own_caches(&self) {
        // The residue index is persisted with the store; this completes it
        // from the sentence store for whatever a snapshot did not carry.
        self.residue.initialize(self);
    }

    fn own_reactors(&self) -> Vec<crate::cache::router::ReactorEntry<'_>> {
        use crate::cache::router::bind;
        // The cascade, in schedule order:
        //   source  SourceAdded            -> FormulaAdded / FormulaRemoved
        //   store   FormulaAdded/Removed   -> RootAdded / RootRemoved / SentencesChanged
        //   occurrences / residue_index react to RootAdded/Removed
        //   (residue_index re-emits RelationAdded/Removed for the semantic layer).
        //   search_text reacts to RelationAdded/Removed.
        //   sessions  SessionAxiomatized -> AxiomsPromoted; RootRemoved cleanup.
        //   axiom_index / sine  react to AxiomsPromoted (add) / RootRemoved (drop).
        vec![
            bind(&self.source, self),
            bind(&self.sentences, self),
            bind(&self.sessions, self),
            bind(&self.occurrences, self),
            bind(&self.residue, self),
            bind(&self.search_text, self),
            bind(&self.axiom_index, self),
            bind(self.sine.cache(), self),
            bind(&self.term_facts, self),
        ]
    }

    fn own_persistable(&self) -> Vec<&dyn crate::cache::persistence::PersistableCache> {
        // `symbols` is the dedup source the sentence store resolves
        // `Element::Symbol` ids against on thaw.  Freeze order is irrelevant;
        // thaw order is enforced by `restore_caches_from`.
        vec![
            &self.symbols,
            &self.source,
            &self.sentences,
            &self.sessions,
            &self.occurrences,
            &self.residue,
            &self.search_text,
            &self.axiom_index,
            self.sine.cache(),
        ]
    }

    /// Thaw the syntactic caches, symbol table first.
    ///
    /// `Element::Symbol` serializes as a bare [`crate::SymbolId`]; the name lives
    /// once in the `syntactic::symbols` table.  The symbol table is thawed first
    /// to seed the deserialize-time [`crate::syntactic::sentence`] pool, so the
    /// sentence store's `Element::Symbol` leaves resolve each id to the one shared
    /// `Arc<str>` rather than a fresh string per occurrence.  The pool is torn
    /// down once this layer is restored, success or failure.
    fn restore_caches_from(
        &self,
        backend: &dyn crate::persist::PersistenceBackend,
    ) -> DiagResult<()> {
        self.load_symbols_first(|cache| cache.thaw(backend))
    }

    /// As [`Self::restore_caches_from`], symbol table first.
    fn attach_caches(
        &self,
        backend: &dyn crate::persist::PersistenceBackend,
        records: &std::sync::Arc<dyn crate::persist::RecordSource>,
    ) -> DiagResult<()> {
        self.load_symbols_first(|cache| {
            #[cfg(feature = "snapshot")]
            if cache.cache_key() == <SentenceCache as crate::cache::EagerMapBehavior>::NAME {
                // A sentence record names its symbols by id; each on-demand
                // decode resolves them against the live symbol table.
                let symbols = self.symbols.shared_entries();
                return self.sentences.attach_records(
                    backend,
                    records,
                    Some(std::sync::Arc::new(move |decode: &mut dyn FnMut()| {
                        crate::syntactic::sentence::with_thaw_pool(&symbols, decode)
                    })),
                );
            }
            cache.attach(backend, records)
        })
    }
}

impl SyntacticLayer {
    /// Run `load` over every persistable cache, the symbol table first and
    /// the rest inside a thaw pool seeded from it.
    fn load_symbols_first(
        &self,
        load: impl Fn(&dyn crate::cache::persistence::PersistableCache) -> DiagResult<()>,
    ) -> DiagResult<()> {
        use crate::cache::persistence::PersistableCache;

        load(&self.symbols)?;

        let symbols_key = self.symbols.cache_key();
        crate::syntactic::sentence::with_thaw_pool(&self.symbols.shared_entries(), || {
            for cache in self.own_persistable() {
                if cache.cache_key() == symbols_key {
                    continue;
                }
                load(cache)?;
            }
            Ok(())
        })
    }
}

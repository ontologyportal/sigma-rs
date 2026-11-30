//! Semantic query and validation layer.

pub mod caches;
pub mod consts;
pub mod errors;
pub mod query;
pub(crate) mod render;
pub mod taxonomy;
pub mod types;
pub mod validate;
// Only the native prover's theory oracle reaches most of this module, but
// `TaxonomyRoles` itself (the field below, `tax_role_of`, `domain_role`,
// `range_role`, `query.rs`) is referenced unconditionally, so the module
// cannot be cfg'd out wholesale — suppress dead_code instead.
#[cfg_attr(not(feature = "native-prover"), allow(dead_code))]
pub(crate) mod roles;

use crate::cache::{Cache, CacheConfig, Eager, EagerMap, WholeCache};
use crate::layer::Layer;
use crate::semantics::taxonomy::TaxRelation;
use crate::syntactic::SyntacticLayer;
use crate::types::{Element, Sentence, SentenceId, SymbolId};

use caches::arity::Arity;
#[cfg(any(feature = "external-prover", feature = "native-prover"))]
use caches::audit_findings::AuditFindings;
use caches::defining_sentences::DefiningSentences;
use caches::disjoint::Disjoint;
use caches::doc_coverage::DocCoverageCache;
use caches::documentation::Documentation;
use caches::domain::Domain;
use caches::has_ancestor::HasAncestor;
use caches::inferred_class::InferredClass;
use caches::is_class::IsClass;
use caches::is_function::IsFunction;
use caches::is_instance::IsInstance;
use caches::is_predicate::IsPredicate;
use caches::is_relation::IsRelation;
use caches::kb_stats::KbStatsCache;
use caches::range::Range;
use caches::subrel_lattice::SubrelLattice;
use caches::tax_edges::TaxEdges;
use caches::trans_reach::TransReach;
use caches::transitive_relations::TransitiveRelations;
use caches::validate::Validate;

/// Middle layer of the KB stack, owning the [`SyntacticLayer`] and providing
/// the semantic queries built on top of it.
///
/// Nominally `pub` but unnameable outside the crate (the `semantics` module
/// is `pub(crate)`): the pub-in-private-module pattern, so the `pub`
/// [`TopLayer`](crate::layer::TopLayer) methods can mention it without
/// tripping `private_interfaces`.
#[derive(Debug)]
pub struct SemanticLayer {
    /// Inner layer: raw parse store.
    pub(crate) syntactic: SyntacticLayer,

    /// Taxonomy edges, eagerly maintained.  See [`caches::tax_edges`].
    pub(crate) tax_edges: EagerMap<TaxEdges>,

    /// Whether a symbol is an instance.  See [`caches::is_instance`].
    pub(crate) is_instance: Cache<IsInstance>,
    /// Whether a symbol is a class.  See [`caches::is_class`].
    pub(crate) is_class: Cache<IsClass>,
    /// Whether a symbol is a relation.  See [`caches::is_relation`].
    pub(crate) is_relation: Cache<IsRelation>,
    /// Whether a symbol is a predicate.  See [`caches::is_predicate`].
    pub(crate) is_predicate: Cache<IsPredicate>,
    /// Whether a symbol is a function.  See [`caches::is_function`].
    pub(crate) is_function: Cache<IsFunction>,
    /// Whether `ancestor` lies in `sym`'s taxonomy chain.  See [`caches::has_ancestor`].
    pub(crate) has_ancestor: Cache<HasAncestor>,
    /// Classes declared disjoint with a class.  See [`caches::disjoint`].
    pub(crate) disjoint: Cache<Disjoint>,
    /// Relation arity.  See [`caches::arity`].
    pub(crate) arity: Cache<Arity>,
    /// Relation argument-domain sorts.  See [`caches::domain`].
    pub(crate) domain: Cache<Domain>,
    /// Relation range sort(s).  See [`caches::range`].
    pub(crate) range: Cache<Range>,
    /// `(documentation …)` entries.  See [`caches::documentation`].
    pub(crate) documentation: Cache<Documentation>,
    /// Each symbol's defining sentence.  See [`caches::defining_sentences`].
    pub(crate) defining_sentences: WholeCache<DefiningSentences>,
    /// Whole-KB documentation coverage.  See [`caches::doc_coverage`].
    pub(crate) doc_coverage: WholeCache<DocCoverageCache>,
    /// Summary counts of the promoted axioms.  See [`caches::kb_stats`].
    pub(crate) kb_stats: WholeCache<KbStatsCache>,
    /// Memoized type inference.  See [`caches::inferred_class`].
    pub(crate) inferred_class: Cache<InferredClass>,
    /// Validation cache. See [`caches::validate`].
    pub(crate) validate: Cache<Validate>,
    /// Contradictions found by consistency audits.  See
    /// [`caches::audit_findings`].
    #[cfg(any(feature = "external-prover", feature = "native-prover"))]
    pub(crate) audit_findings: EagerMap<AuditFindings>,

    /// A relation's below-set (subrelation lattice incl. mined
    /// rule-edges), with witness pointers.  See [`caches::subrel_lattice`].
    pub(crate) subrel_lattice: Cache<SubrelLattice>,
    /// Ground-fact reachability per (relation, start), with witness
    /// pointers.  See [`caches::trans_reach`].
    pub(crate) trans_reach: Cache<TransReach>,
    /// Relations the KB declares transitive.  See [`caches::transitive_relations`].
    pub(crate) transitive_relations: Eager<TransitiveRelations>,

    /// Shape-recognized taxonomy roles (`SIGMA_RECOGNIZE_ROLES`).  When set,
    /// `tax_role_of` classifies edges against these ids instead of the
    /// hard-coded English names, so a renamed dialect still builds its
    /// taxonomy.  Unset (the default) uses the global names.  Installed once
    /// via [`Self::ensure_taxonomy_roles`].
    pub(crate) tax_roles: std::sync::OnceLock<crate::semantics::roles::TaxonomyRoles>,
}

impl SemanticLayer {
    /// Create a new SemanticLayer with a default (all-enabled) cache config.
    pub(crate) fn new(syntactic: SyntacticLayer) -> Self {
        Self::with_config(syntactic, &CacheConfig::default())
    }

    /// Create a SemanticLayer where all caches share `cfg`.
    pub(crate) fn with_config(syntactic: SyntacticLayer, cfg: &CacheConfig) -> Self {
        let layer = Self {
            syntactic,
            tax_edges: EagerMap::new(cfg, TaxEdges),
            is_instance: Cache::new(cfg, IsInstance),
            is_class: Cache::new(cfg, IsClass),
            is_relation: Cache::new(cfg, IsRelation),
            is_predicate: Cache::new(cfg, IsPredicate),
            is_function: Cache::new(cfg, IsFunction),
            has_ancestor: Cache::new(cfg, HasAncestor),
            disjoint: Cache::new(cfg, Disjoint),
            arity: Cache::new(cfg, Arity),
            domain: Cache::new(cfg, Domain),
            range: Cache::new(cfg, Range),
            validate: Cache::new(cfg, Validate),
            #[cfg(any(feature = "external-prover", feature = "native-prover"))]
            audit_findings: EagerMap::new(cfg, AuditFindings),

            documentation: Cache::new(cfg, Documentation),
            defining_sentences: WholeCache::new(cfg, DefiningSentences),
            doc_coverage: WholeCache::new(cfg, DocCoverageCache),
            kb_stats: WholeCache::new(cfg, KbStatsCache),
            inferred_class: Cache::new(cfg, InferredClass),
            subrel_lattice: Cache::new(cfg, SubrelLattice),
            trans_reach: Cache::new(cfg, TransReach),
            transitive_relations: Eager::new(cfg, TransitiveRelations),
            tax_roles: std::sync::OnceLock::new(),
        };
        use crate::layer::Layer;
        layer.initialize_caches();
        layer
    }
}

impl Default for SemanticLayer {
    fn default() -> Self {
        Self::new(SyntacticLayer::default())
    }
}

impl SemanticLayer {
    // -- Shape-recognized taxonomy roles ---------------------------------------

    /// Classify a head symbol as a taxonomy edge relation.  Consults the
    /// recognized roles when installed, else the hard-coded global names;
    /// recognized ids that miss fall through to the globals too.
    pub(crate) fn tax_role_of(&self, head_id: SymbolId) -> Option<TaxRelation> {
        if let Some(roles) = self.tax_roles.get() {
            if let Some(rel) = roles.classify(head_id) {
                return Some(rel);
            }
        }
        TaxRelation::from_id(head_id)
    }

    /// The child relation of a `(subrelation child parent)` root, or `None`
    /// for any other sentence. Head-based, so it holds before `tax_edges` has
    /// recorded the edge (the domain/range caches react ahead of it in the
    /// cascade).
    pub(crate) fn subrelation_child_of(&self, sentence: &Sentence) -> Option<SymbolId> {
        let head = sentence.head_symbol()?;
        if self.tax_role_of(head) != Some(TaxRelation::Subrelation) {
            return None;
        }
        match sentence.elements.get(1) {
            Some(Element::Symbol(child)) => Some(child.id()),
            _ => None,
        }
    }

    /// [`Self::subrelation_child_of`] for a stored root.
    pub(crate) fn subrelation_child(&self, sid: SentenceId) -> Option<SymbolId> {
        self.syntactic
            .sentence(sid)
            .and_then(|s| self.subrelation_child_of(&s))
    }

    /// Recognize and install the taxonomy roles once (if not already
    /// installed), then rebuild the taxonomy so the renamed edges are
    /// classified.  Idempotent.  Must run after the ontology is loaded, as it
    /// scans the full root set.
    #[cfg(feature = "native-prover")]
    pub(crate) fn ensure_taxonomy_roles(&self) {
        if self.tax_roles.get().is_some() {
            return;
        }
        let roles = crate::semantics::roles::TaxonomyRoles::recognize(
            &self.syntactic,
            self.syntactic.root_sids(),
        );
        if self.tax_roles.set(roles).is_ok() {
            self.rebuild_taxonomy();
        }
    }

    /// The recognized roles, if installed.
    // Called unconditionally from `query.rs` (a path only live under
    // native-prover), so it must stay compiled in every build.
    #[cfg_attr(not(feature = "native-prover"), allow(dead_code))]
    pub(crate) fn recognized_roles(&self) -> Option<crate::semantics::roles::TaxonomyRoles> {
        self.tax_roles.get().copied()
    }

    /// The `domain` relation head id — recognized (renamed dialect) or the
    /// default `hash_name("domain")`.
    pub(crate) fn domain_role(&self) -> SymbolId {
        self.tax_roles.get().map_or_else(
            || crate::semantics::roles::TaxonomyRoles::default().domain,
            |r| r.domain,
        )
    }

    /// The `range` relation head id — recognized or the default.
    pub(crate) fn range_role(&self) -> SymbolId {
        self.tax_roles.get().map_or_else(
            || crate::semantics::roles::TaxonomyRoles::default().range,
            |r| r.range,
        )
    }

    /// The binary `disjoint` relation head id -- recognized or the default.
    pub(crate) fn disjoint_role(&self) -> SymbolId {
        self.tax_roles.get().map_or_else(
            || crate::semantics::roles::TaxonomyRoles::default().disjoint,
            |r| r.disjoint,
        )
    }

    /// The `partition` relation head id -- recognized or the default.
    pub(crate) fn partition_role(&self) -> SymbolId {
        self.tax_roles.get().map_or_else(
            || crate::semantics::roles::TaxonomyRoles::default().partition,
            |r| r.partition,
        )
    }

    /// Re-prime the taxonomy adjacency (and drop the lazy caches derived
    /// from it) so a newly-installed role vocabulary takes effect.
    #[cfg(feature = "native-prover")]
    fn rebuild_taxonomy(&self) {
        self.tax_edges.side().clear();
        self.tax_edges.clear();
        self.is_instance.clear();
        self.is_class.clear();
        self.is_relation.clear();
        self.is_predicate.clear();
        self.is_function.clear();
        self.has_ancestor.clear();
        self.disjoint.clear();
        self.domain.clear();
        self.range.clear();
        self.documentation.clear();
        self.inferred_class.clear();
        self.subrel_lattice.clear();
        self.trans_reach.clear();
        self.validate.clear();
        self.kb_stats.invalidate();
        self.transitive_relations
            .modify(|set| *set = Default::default());
        self.tax_edges.initialize(self);
        self.transitive_relations.initialize(self);
    }
}

impl Layer for SemanticLayer {
    type Inner = SyntacticLayer;
    type Outer = crate::layer::NoLayer;

    fn inner(&self) -> Option<&SyntacticLayer> {
        Some(&self.syntactic)
    }
    fn outer(&self) -> Option<&crate::layer::NoLayer> {
        None
    }

    fn schedule_cell(&self) -> &'static crate::layer::ScheduleCell {
        static CELL: crate::layer::ScheduleCell = std::sync::OnceLock::new();
        &CELL
    }

    fn cache_config(&self) -> &crate::cache::CacheConfig {
        self.syntactic.cache_config()
    }

    fn own_reactors(&self) -> Vec<crate::cache::router::ReactorEntry<'_>> {
        use crate::cache::router::bind;
        vec![
            bind(&self.tax_edges, self),
            bind(&self.is_instance, self),
            bind(&self.is_class, self),
            bind(&self.is_relation, self),
            bind(&self.is_predicate, self),
            bind(&self.is_function, self),
            bind(&self.has_ancestor, self),
            bind(&self.disjoint, self),
            bind(&self.arity, self),
            bind(&self.domain, self),
            bind(&self.range, self),
            bind(&self.documentation, self),
            bind(&self.defining_sentences, self),
            bind(&self.doc_coverage, self),
            bind(&self.kb_stats, self),
            bind(&self.inferred_class, self),
            bind(&self.subrel_lattice, self),
            bind(&self.trans_reach, self),
            bind(&self.transitive_relations, self),
            bind(&self.validate, self),
            #[cfg(any(feature = "external-prover", feature = "native-prover"))]
            bind(&self.audit_findings, self),
        ]
    }

    fn own_persistable(&self) -> Vec<&dyn crate::cache::persistence::PersistableCache> {
        vec![
            &self.tax_edges,
            &self.validate,
            &self.kb_stats,
            #[cfg(any(feature = "external-prover", feature = "native-prover"))]
            &self.audit_findings,
        ]
    }

    fn initialize_own_caches(&self) {
        self.tax_edges.initialize(self);
        self.transitive_relations.initialize(self);
    }
}

/// Trivial (identity) top-layer view: a bare `SemanticLayer` with neither
/// translation nor proving on top of it — the default inner layer for
/// [`ProverLayer`](crate::prover::saturate::ProverLayer)'s generic parameter,
/// so the plain, unparameterized `ProverLayer` keeps behaving exactly as it
/// did before that type gained a type parameter.
impl crate::layer::TopLayer for SemanticLayer {
    fn from_semantic(semantic: SemanticLayer) -> Self {
        semantic
    }
    fn semantic(&self) -> &SemanticLayer {
        self
    }
    fn semantic_mut(&mut self) -> &mut SemanticLayer {
        self
    }
}

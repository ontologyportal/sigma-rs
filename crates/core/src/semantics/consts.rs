use crate::types::Symbol;
use once_cell::sync::Lazy;

// Defines every env-derived symbol.  `static` (not `const`) is required: only
// a `static` can be referenced with the `'static` lifetime the iterable holds,
// and it preserves the once-only `Lazy` init.
macro_rules! define_symbols_from_env {
    ($( $(#[$meta:meta])* $name:ident => $env_var:expr ),+ $(,)?) => {
        $(
            $(#[$meta])*
            pub(crate) static $name: Lazy<Symbol> =
                Lazy::new(|| Symbol::from(env!($env_var)));
        )+
    };
}

// Build a named subset iterable from symbols already defined above, as
// `(identifier, &symbol)` pairs.
macro_rules! symbol_set {
    ($(#[$meta:meta])* $coll:ident => $( $name:ident ),+ $(,)?) => {
        $(#[$meta])*
        pub(crate) static $coll: &[(&'static str, &'static Lazy<Symbol>)] = &[
            $( (stringify!($name), &$name) ),+
        ];
    };
}

define_symbols_from_env! {
    // --- Relation Classes ---
    RELATION_CLASS        => "SUMO_RELATION_CLASS",
    PREDICATE_CLASS       => "SUMO_PREDICATE_CLASS",
    FUNCTION_CLASS        => "SUMO_FUNCTION_CLASS",
    TRANSITIVE_RELATION_CLASS => "SUMO_TRANSITIVE_RELATION_CLASS",

    // --- Taxonomy Relations ---
    SUBCLASS_RELATION     => "SUMO_SUBCLASS_RELATION",
    INSTANCE_RELATION     => "SUMO_INSTANCE_RELATION",
    SUBRELATION_RELATION  => "SUMO_SUBRELATION_RELATION",
    SUBATTRIBUTE_RELATION => "SUMO_SUBATTRIBUTE_RELATION",

    // --- Domain/Range Relations ---
    DOMAIN_SUBCLASS_RELATION => "SUMO_DOMAIN_SUBCLASS_RELATION",
    RANGE_SUB_REL_CLASS      => "SUMO_RANGE_SUBCLASS_RELATION",
    DOMAIN_RELATION          => "SUMO_DOMAIN_RELATION",
    RANGE_RELATION           => "SUMO_RANGE_RELATION",

    // --- List/function term definitions used by signature-rule reduction ---
    #[cfg(feature = "external-prover")]
    LIST_FN                  => "SUMO_LIST_FN",
    #[cfg(feature = "external-prover")]
    LIST_ORDER_FN            => "SUMO_LIST_ORDER_FN",
    ASSIGNMENT_FN            => "SUMO_ASSIGNMENT_FN",

    // --- Metadata Relations ---
    DOC_RELATION          => "SUMO_DOC_RELATION",
    TERM_RELATION         => "SUMO_TERM_RELATION",
    FORMAT_RELATION       => "SUMO_FORMAT_RELATION",
    EXTERNAL_IMAGE_RELATION => "SUMO_EXTERNAL_IMAGE_RELATION",

    // --- Propositional Attitudes ---
    PROPOSITIONAL_ATTITUDE_CLASS => "SUMO_PROPOSITIONAL_ATTITUDE_CLASS",
    #[cfg(feature = "native-prover")]
    BELIEF_RELATION              => "SUMO_BELIEF_RELATION",

    // --- Root Symbol ---
    ROOT_SYMBOL           => "SUMO_ROOT_SYMBOL",

    // --- Meta Symbol ---
    FORMULA_SYMBOL        => "SUMO_FORMULA_SYMBOL",
    CLASS_SYMBOL          => "SUMO_CLASS_SYMBOL",
}

symbol_set!(
    /// The documentation/metadata relations (`documentation`, `format`,
    /// `termFormat`) - the subset of the env-derived symbols carrying
    /// human-facing descriptions, for code that processes only those.
    DOCUMENTATION_RELATIONS => DOC_RELATION, FORMAT_RELATION, TERM_RELATION
);

symbol_set!(
    SUBINSTANCE_RELATIONS => SUBATTRIBUTE_RELATION, SUBRELATION_RELATION
);

/// The class whose instances are the languages `documentation` / `format` /
/// `termFormat` entries are written in.
pub const NATURAL_LANGUAGE_CLASS: &str = env!("SUMO_NATURAL_LANGUAGE_CLASS");

/// The language assumed for rendering and documentation lookups when a caller
/// names none.
pub const DEFAULT_LANGUAGE: &str = env!("SUMO_DEFAULT_LANGUAGE");

/// Maps SUMO arity-constant symbol names to their integer arity (`-1` = variable).
pub(crate) const ARITY: &[(&str, i32)] = &[
    (env!("SUMO_ARITY_TWO"), 2),
    (env!("SUMO_ARITY_THREE"), 3),
    (env!("SUMO_ARITY_FOUR"), 4),
    (env!("SUMO_ARITY_FIVE"), 5),
    (env!("SUMO_ARITY_VAR"), -1),
];

/// Comma-separated predicates marking a higher-order rule as temporal.
pub const HIGHER_TEMPORAL: &str = env!("HIGHER_TEMPORAL");

/// Comma-separated predicates marking a higher-order rule as deontic.
pub const HIGHER_DEONTIC: &str = env!("HIGHER_DEONTIC");

/// Comma-separated predicates marking a higher-order rule as epistemic.
pub const HIGHER_EPISTEMIC: &str = env!("HIGHER_EPISTEMIC");

/// Comma-separated symbols marking a higher-order rule as another modal
/// (purpose, alethic and probabilistic modalities).
pub const HIGHER_OTHER_MODAL: &str = env!("HIGHER_OTHER_MODAL");

/// Higher-order rule categories as `(name, comma-separated predicates)`, in
/// display order.  See `KnowledgeBase::higher_order_categories`.
pub const HIGHER_ORDER_CATEGORIES: &[(&str, &str)] = &[
    ("temporal", HIGHER_TEMPORAL),
    ("deontic", HIGHER_DEONTIC),
    ("epistemic", HIGHER_EPISTEMIC),
    ("other modal", HIGHER_OTHER_MODAL),
];

/// Modal systems for the Kripke translation (`trans/modal.rs`): each entry
/// is `(system, comma-separated operators or modalities)`.
pub const MODAL_SYSTEMS: &[(&str, &str)] = &[
    ("T", env!("MODAL_SYSTEM_T")),
    ("D", env!("MODAL_SYSTEM_D")),
    ("D4", env!("MODAL_SYSTEM_D4")),
    ("B", env!("MODAL_SYSTEM_B")),
    ("S4", env!("MODAL_SYSTEM_S4")),
    ("S5", env!("MODAL_SYSTEM_S5")),
    ("D45", env!("MODAL_SYSTEM_D45")),
];

/// Comma-separated higher-order relations the Kripke translation does not
/// read as box operators (not closed under logical consequence).
pub const MODAL_NON_NORMAL: &str = env!("MODAL_NON_NORMAL");

/// Comma-separated `modalAttribute` modalities the Kripke translation reads
/// with neighborhood semantics, as `NAME:AXIOMS` (letters `D` consistency,
/// `M` monotonicity, `N` necessitation): no aggregation, so two Likely
/// formulas need not be Likely together.
pub const MODAL_NEIGHBORHOOD: &str = env!("MODAL_NEIGHBORHOOD");

/// Comma-separated derived modalities for the Kripke translation:
/// `NAME:<>BASE` (diamond of BASE) or `NAME:[]~BASE` (box of the negation).
pub const MODAL_DERIVED: &str = env!("MODAL_DERIVED");

/// Comma-separated relations and functions that take no world argument in
/// the Kripke translation.
pub const MODAL_RIGID_RELATIONS: &str = env!("MODAL_RIGID_RELATIONS");

/// Canonical SUMO bookkeeping predicates that are noise for a theorem
/// prover: filtered out of exported TPTP and out of SInE / prover axiom
/// selection.
///
/// Both `TptpOptions::default` and the selection-layer excluded-head filter
/// source their exclusion set from this list. Per-call overrides for
/// non-default exclusion sets stay on `TptpOptions::excluded`.
pub(crate) const DEFAULT_EXCLUDED_HEADS: &[&str] = &[
    // Signature metadata -- redundant once translation has emitted a
    // `tff(..., type, ...)` declaration for the head.
    "domain",
    "domainSubclass",
    "range",
    "rangeSubclass",
    // Documentation / surface-form metadata.
    "documentation",
    "format",
    "termFormat",
    "externalImage",
    "relatedExternalConcept",
    "relatedInternalConcept",
    "formerName",
    "abbreviation",
    "conventionalShortName",
    "conventionalLongName",
];

/// Lazy `HashSet` view of [`DEFAULT_EXCLUDED_HEADS`] for fast lookup.
pub(crate) fn excluded_heads_set() -> &'static std::collections::HashSet<&'static str> {
    static SET: std::sync::OnceLock<std::collections::HashSet<&'static str>> =
        std::sync::OnceLock::new();
    SET.get_or_init(|| DEFAULT_EXCLUDED_HEADS.iter().copied().collect())
}

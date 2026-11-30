//! Per-cache behavior objects for the SemanticLayer.
//!
//! Each file defines one cache: its `*Behavior` implementer plus the thin
//! `impl SemanticLayer` accessor that delegates to it. `SemanticLayer` holds
//! the corresponding `Cache<B>` / `WholeCache<B>` / `Eager<B>` fields.

// Taxonomy structure
pub(crate) mod tax_edges;

// Validation cache
pub(crate) mod validate;

// Contradictions found by consistency audits, kept across runs
#[cfg(any(feature = "external-prover", feature = "native-prover"))]
pub(crate) mod audit_findings;

// IS-A queries
pub(crate) mod disjoint;
pub(crate) mod has_ancestor;
pub(crate) mod is_class;
pub(crate) mod is_function;
pub(crate) mod is_instance;
pub(crate) mod is_predicate;
pub(crate) mod is_relation;

// Relation metadata
pub(crate) mod arity;
pub(crate) mod domain;
pub(crate) mod range;
pub(crate) mod subrel_lattice;
pub(crate) mod trans_reach;
pub(crate) mod transitive_relations;

// Documentation
pub(crate) mod defining_sentences;
pub(crate) mod doc_coverage;
pub(crate) mod documentation;
pub(crate) mod kb_stats;

// Type inference
pub(crate) mod inferred_class;

#[cfg(test)]
pub(crate) mod test_support;

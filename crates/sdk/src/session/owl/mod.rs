//! OWL export: the fragment of the session's KB that OWL 2 DL can express.
//!
//! [`extract`] reads the KB into a small axiom IR ([`Ontology`])
//! and [`render`] prints it as RDF/XML or OWL 2 Functional Syntax.  Only
//! sentences with an exact OWL 2 DL counterpart are kept; everything else
//! is counted in [`OwlStats::skipped`].  IRIs follow the SigmaKEE
//! `OWLtranslator` convention: `<ontology IRI>#<SUMO term>`.

mod extract;
mod render;

use std::collections::BTreeSet;

use sigmakee_rs_core::TopLayer;

use super::Session;

/// The ontology IRI used when [`OwlOptions::ontology_iri`] is not overridden.
pub const DEFAULT_ONTOLOGY_IRI: &str = "http://www.ontologyportal.org/SUMO.owl";

/// Concrete syntax of an OWL export.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OwlSyntax {
    /// RDF/XML, the exchange syntax every conforming OWL 2 tool must read.
    #[default]
    RdfXml,
    /// OWL 2 Functional-Style Syntax.
    Functional,
}

/// Options for [`Session::to_owl`].
#[derive(Debug, Clone)]
pub struct OwlOptions {
    /// Output syntax.
    pub syntax: OwlSyntax,
    /// Ontology IRI; entity IRIs are `<ontology_iri>#<term>`.
    pub ontology_iri: String,
}

impl Default for OwlOptions {
    fn default() -> Self {
        Self {
            syntax: OwlSyntax::default(),
            ontology_iri: DEFAULT_ONTOLOGY_IRI.to_string(),
        }
    }
}

/// What an OWL export kept and dropped.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OwlStats {
    /// Promoted root sentences examined.
    pub sentences: usize,
    /// Sentences that produced at least one OWL axiom.
    pub translated: usize,
    /// Of `translated`, the rules (`=>` sentences) mapped to class axioms.
    pub rules: usize,
    /// Sentences with no OWL 2 DL counterpart.
    pub skipped: usize,
    /// Property characteristics dropped because OWL 2 DL forbids them on
    /// non-simple (transitive or transitively-composed) properties, or
    /// because a global reflexivity axiom would contradict a domain.
    pub characteristics_dropped: usize,
    /// Declared classes.
    pub classes: usize,
    /// Declared object properties.
    pub object_properties: usize,
    /// Declared named individuals.
    pub individuals: usize,
    /// Logical and annotation axioms emitted, excluding declarations.
    pub axioms: usize,
}

/// The rendered ontology plus its [`OwlStats`].
#[derive(Debug, Clone)]
pub struct OwlExport {
    /// The ontology document.
    pub text: String,
    /// Translation counts.
    pub stats: OwlStats,
}

impl<L: TopLayer> Session<L> {
    /// Export the fragment of the KB that OWL 2 DL can express.
    ///
    /// Taxonomy, domain/range, disjointness and decomposition facts,
    /// property characteristics, ground binary facts, `documentation` /
    /// `termFormat` strings, and a few `=>` rule shapes that are class
    /// restrictions are translated; every other sentence is counted in
    /// [`OwlStats::skipped`].  Property characteristics OWL 2 DL forbids on
    /// non-simple properties are dropped, so the result is always in the
    /// OWL 2 DL profile.
    pub fn to_owl(&self, opts: &OwlOptions) -> OwlExport {
        let (onto, stats) = extract::build(&self.kb, &opts.ontology_iri);
        OwlExport {
            text: onto.render(opts.syntax),
            stats,
        }
    }
}

/// An object property expression.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Prop {
    Named(String),
    Inverse(String),
}

/// A class expression.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum ClassExpr {
    Named(String),
    Thing,
    Union(Vec<String>),
    Some(Prop, Box<ClassExpr>),
    All(Prop, Box<ClassExpr>),
    HasValue(Prop, String),
}

/// An object property characteristic.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum PropTrait {
    Functional,
    InverseFunctional,
    Transitive,
    Symmetric,
    Asymmetric,
    Reflexive,
    Irreflexive,
}

impl PropTrait {
    /// OWL 2 DL allows this characteristic only on simple properties.
    fn needs_simple(self) -> bool {
        matches!(
            self,
            PropTrait::Functional
                | PropTrait::InverseFunctional
                | PropTrait::Asymmetric
                | PropTrait::Irreflexive
        )
    }
}

/// An annotation property from the RDFS vocabulary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum AnnProp {
    Label,
    Comment,
}

/// One OWL axiom over SUMO term names.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(super) enum Axiom {
    SubClassOf(ClassExpr, ClassExpr),
    EquivalentClasses(ClassExpr, ClassExpr),
    DisjointClasses(Vec<String>),
    DisjointUnion(String, Vec<String>),
    SubPropertyOf(String, String),
    InverseProperties(String, String),
    Domain(String, String),
    Range(String, String),
    Characteristic(PropTrait, String),
    /// `(class, individual)`.
    ClassAssertion(String, String),
    /// `(property, subject, object)`.
    PropertyAssertion(String, String, String),
    /// `(subject, property, text, language tag)`.
    Annotation(String, AnnProp, String, Option<&'static str>),
}

/// The OWL ontology extracted from a KB, ready to render.
#[derive(Debug, Default)]
pub(super) struct Ontology {
    pub(super) iri: String,
    pub(super) classes: BTreeSet<String>,
    pub(super) properties: BTreeSet<String>,
    pub(super) individuals: BTreeSet<String>,
    pub(super) axioms: BTreeSet<Axiom>,
}

impl Ontology {
    /// Render in `syntax`.
    pub(super) fn render(&self, syntax: OwlSyntax) -> String {
        match syntax {
            OwlSyntax::RdfXml => render::rdf_xml(self),
            OwlSyntax::Functional => render::functional(self),
        }
    }
}

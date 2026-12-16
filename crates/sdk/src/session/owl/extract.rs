//! KB -> [`Ontology`]: picks out the sentences with an exact OWL 2 DL
//! counterpart and enforces the OWL 2 DL global restrictions on what is
//! emitted.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use sigmakee_rs_core::types::Symbol;
use sigmakee_rs_core::{
    Element, KnowledgeBase, Literal, OpKind, Sentence, SentenceId, SymbolId, TaxRelation, TopLayer,
};

use super::{AnnProp, Axiom, ClassExpr, Ontology, OwlStats, Prop, PropTrait};
use crate::session::man::{parse_doc_spans, DocSpan};

/// SUMO's root class, equated with `owl:Thing`.
const ROOT_SYMBOL: &str = "Entity";
const TRANSITIVE_RELATION_CLASS: &str = "TransitiveRelation";
/// Ancestor class of every two-place relation (and so of every one-place
/// function, whose last place is its value).
const BINARY_RELATION_CLASS: &str = "BinaryRelation";
const DOC_RELATION: &str = "documentation";
const TERM_RELATION: &str = "termFormat";

/// Relations rendered as OWL constructs rather than object properties.
const STRUCTURAL_RELATIONS: &[&str] = &[
    "instance",
    "subclass",
    "subrelation",
    "domain",
    "range",
    "domainSubclass",
    "rangeSubclass",
    "disjoint",
    "partition",
    "disjointDecomposition",
    "exhaustiveDecomposition",
    "inverse",
    DOC_RELATION,
    TERM_RELATION,
    "format",
];

/// Relation classes whose instances get an OWL property characteristic.
/// Transitivity is keyed off `TRANSITIVE_RELATION_CLASS` instead.
const CHARACTERISTIC_CLASSES: &[(&str, PropTrait)] = &[
    ("SymmetricRelation", PropTrait::Symmetric),
    ("AsymmetricRelation", PropTrait::Asymmetric),
    ("ReflexiveRelation", PropTrait::Reflexive),
    ("IrreflexiveRelation", PropTrait::Irreflexive),
    ("SingleValuedRelation", PropTrait::Functional),
    ("OneToOneFunction", PropTrait::InverseFunctional),
];

/// SUMO language-instance stems mapped to BCP 47 tags.  A language term is
/// looked up after removing its `WrittenLanguage` / `Language` / `Writing`
/// suffix; unknown languages get untagged literals.
const LANGUAGE_TAGS: &[(&str, &str)] = &[
    ("English", "en"),
    ("French", "fr"),
    ("German", "de"),
    ("Spanish", "es"),
    ("Italian", "it"),
    ("Portuguese", "pt"),
    ("Dutch", "nl"),
    ("Swedish", "sv"),
    ("Finnish", "fi"),
    ("Polish", "pl"),
    ("Czech", "cs"),
    ("Russian", "ru"),
    ("Greek", "el"),
    ("Turkish", "tr"),
    ("Arabic", "ar"),
    ("Hebrew", "he"),
    ("Hindi", "hi"),
    ("Japanese", "ja"),
    ("Korean", "ko"),
    ("Vietnamese", "vi"),
    ("Indonesian", "id"),
    ("Chinese", "zh"),
    ("ChineseTraditional", "zh-Hant"),
    ("ChineseSimplified", "zh-Hans"),
    ("ChinesePinyin", "zh-Latn-pinyin"),
];

/// Extract the OWL-expressible fragment of every root sentence of every
/// file loaded in `kb`.
pub(super) fn build<L: TopLayer>(kb: &KnowledgeBase<L>, iri: &str) -> (Ontology, OwlStats) {
    let mut sids: Vec<SentenceId> = kb
        .iter_files()
        .iter()
        .flat_map(|f| kb.file_roots(f))
        .collect();
    sids.sort_unstable();
    sids.dedup();

    let mut ex = Extractor::new(kb);
    let mut stats = OwlStats {
        sentences: sids.len(),
        ..OwlStats::default()
    };
    for sid in sids {
        let Some(s) = kb.sentence(sid) else {
            stats.skipped += 1;
            continue;
        };
        let axioms = ex.translate(&s);
        if axioms.is_empty() {
            stats.skipped += 1;
            continue;
        }
        stats.translated += 1;
        if s.op() == Some(&OpKind::Implies) {
            stats.rules += 1;
        }
        for ax in axioms {
            ex.add(ax);
        }
    }
    stats.characteristics_dropped = ex.add_characteristics();

    let mut onto = ex.onto;
    onto.iri = iri.to_string();
    stats.classes = onto.classes.len();
    stats.object_properties = onto.properties.len();
    stats.individuals = onto.individuals.len();
    stats.axioms = onto.axioms.len();
    (onto, stats)
}

/// `true` when `name` can be used both as an IRI fragment and as the local
/// part of an RDF/XML property element or a Functional Syntax prefixed name
/// (an ASCII XML NCName that does not end in `.`).
fn is_ncname(name: &str) -> bool {
    let mut chars = name.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
        && !name.ends_with('.')
}

/// BCP 47 tag for a SUMO language instance, if known.
fn language_tag(lang: &str) -> Option<&'static str> {
    let stem = ["WrittenLanguage", "Language", "Writing"]
        .iter()
        .find_map(|suffix| lang.strip_suffix(suffix))
        .unwrap_or(lang);
    LANGUAGE_TAGS
        .iter()
        .find(|(name, _)| *name == stem)
        .map(|(_, tag)| *tag)
}

/// Annotation text: the KIF string without its quotes, with `&%` term links
/// as plain names.
fn annotation_text(el: &Element) -> Option<String> {
    let Element::Literal(Literal::Str(s)) = el else {
        return None;
    };
    let inner = s
        .strip_prefix('"')
        .and_then(|s| s.strip_suffix('"'))
        .unwrap_or(s);
    let text: String = parse_doc_spans(inner)
        .into_iter()
        .map(|span| match span {
            DocSpan::Text(t) => t,
            DocSpan::Link { text, .. } => text,
        })
        .collect();
    Some(text.trim().to_string())
}

fn variable(el: &Element) -> Option<SymbolId> {
    match el {
        Element::Variable {
            id, is_row: false, ..
        } => Some(*id),
        _ => None,
    }
}

struct Extractor<'a, L: TopLayer> {
    kb: &'a KnowledgeBase<L>,
    onto: Ontology,
    structural: HashSet<SymbolId>,
    domain: SymbolId,
    range: SymbolId,
    disjoint: SymbolId,
    partition: SymbolId,
    inverse: SymbolId,
    disjoint_decomposition: SymbolId,
    exhaustive_decomposition: SymbolId,
    doc: SymbolId,
    term: SymbolId,
}

impl<'a, L: TopLayer> Extractor<'a, L> {
    fn new(kb: &'a KnowledgeBase<L>) -> Self {
        Self {
            kb,
            onto: Ontology::default(),
            structural: STRUCTURAL_RELATIONS
                .iter()
                .map(|n| Symbol::hash_name(n))
                .collect(),
            domain: Symbol::hash_name("domain"),
            range: Symbol::hash_name("range"),
            disjoint: Symbol::hash_name("disjoint"),
            partition: Symbol::hash_name("partition"),
            inverse: Symbol::hash_name("inverse"),
            disjoint_decomposition: Symbol::hash_name("disjointDecomposition"),
            exhaustive_decomposition: Symbol::hash_name("exhaustiveDecomposition"),
            doc: Symbol::hash_name(DOC_RELATION),
            term: Symbol::hash_name(TERM_RELATION),
        }
    }

    fn symbol<'e>(&self, el: &'e Element) -> Option<(SymbolId, &'e str)> {
        match el {
            Element::Symbol(s) if is_ncname(s.0.as_str()) => Some((s.id(), s.0.as_str())),
            _ => None,
        }
    }

    fn individual(&self, el: &Element) -> Option<String> {
        self.symbol(el).map(|(_, n)| n.to_string())
    }

    fn class(&self, el: &Element) -> Option<String> {
        let (id, name) = self.symbol(el)?;
        self.kb.is_class(id).then(|| name.to_string())
    }

    /// Binary predicates and unary functions are object properties.
    fn is_property(&self, id: SymbolId) -> bool {
        if self.structural.contains(&id) {
            return false;
        }
        self.kb.has_ancestor(id, BINARY_RELATION_CLASS)
            && (self.kb.is_predicate(id) || self.kb.is_function(id))
    }

    fn property(&self, el: &Element) -> Option<String> {
        let (id, name) = self.symbol(el)?;
        self.is_property(id).then(|| name.to_string())
    }

    fn sub(&self, el: &Element) -> Option<Arc<Sentence>> {
        match el {
            Element::Sub(sid) => self.kb.sentence(*sid),
            _ => None,
        }
    }

    fn translate(&self, s: &Sentence) -> Vec<Axiom> {
        if s.is_operator() {
            return self.rule(s).into_iter().collect();
        }
        let Some(head) = s.head_symbol() else {
            return Vec::new();
        };
        let args = &s.elements[1..];
        let arg = |i: usize| args.get(i);
        let classes = |from: usize| -> Option<Vec<String>> {
            args.get(from..)?.iter().map(|e| self.class(e)).collect()
        };

        let ax = match TaxRelation::from_id(head) {
            Some(TaxRelation::Instance) if args.len() == 2 => self
                .class(&args[1])
                .zip(self.individual(&args[0]))
                .map(|(c, i)| Axiom::ClassAssertion(c, i)),
            Some(TaxRelation::Subclass) if args.len() == 2 => self
                .class(&args[0])
                .zip(self.class(&args[1]))
                .map(|(a, b)| Axiom::SubClassOf(ClassExpr::Named(a), ClassExpr::Named(b))),
            Some(TaxRelation::Subrelation) if args.len() == 2 => self
                .property(&args[0])
                .zip(self.property(&args[1]))
                .map(|(p, q)| Axiom::SubPropertyOf(p, q)),
            _ => None,
        };
        if let Some(ax) = ax {
            return vec![ax];
        }

        if head == self.domain && args.len() == 3 {
            return self
                .domain(&args[0], &args[1], &args[2])
                .into_iter()
                .collect();
        }
        if head == self.range && args.len() == 2 {
            let range = self
                .symbol(&args[0])
                .filter(|(id, _)| self.is_property(*id) && self.kb.is_function(*id))
                .zip(self.class(&args[1]))
                .map(|((_, f), c)| Axiom::Range(f.to_string(), c));
            return range.into_iter().collect();
        }
        if head == self.disjoint && args.len() == 2 {
            return classes(0)
                .filter(|cs| cs[0] != cs[1])
                .map(|mut cs| {
                    cs.sort();
                    Axiom::DisjointClasses(cs)
                })
                .into_iter()
                .collect();
        }
        if head == self.inverse && args.len() == 2 {
            return self
                .property(&args[0])
                .zip(self.property(&args[1]))
                .map(|(p, q)| Axiom::InverseProperties(p, q))
                .into_iter()
                .collect();
        }
        if head == self.partition
            || head == self.disjoint_decomposition
            || head == self.exhaustive_decomposition
        {
            return classes(0)
                .map(|cs| self.decomposition(head, cs))
                .unwrap_or_default();
        }
        if head == self.doc && args.len() == 3 {
            return self
                .annotation(arg(0), arg(1), arg(2), AnnProp::Comment)
                .into_iter()
                .collect();
        }
        if head == self.term && args.len() == 3 {
            return self
                .annotation(arg(1), arg(0), arg(2), AnnProp::Label)
                .into_iter()
                .collect();
        }
        if args.len() == 2 && self.is_property(head) {
            let fact = self
                .property(&s.elements[0])
                .zip(self.individual(&args[0]))
                .zip(self.individual(&args[1]))
                .map(|((p, a), b)| Axiom::PropertyAssertion(p, a, b));
            return fact.into_iter().collect();
        }
        Vec::new()
    }

    /// `(domain r n C)`: argument 1 is the OWL domain, argument 2 of a
    /// binary predicate the OWL range.
    fn domain(&self, rel: &Element, n: &Element, class: &Element) -> Option<Axiom> {
        let (id, name) = self.symbol(rel).filter(|(id, _)| self.is_property(*id))?;
        let class = self.class(class)?;
        match n {
            Element::Literal(Literal::Number(n)) if n == "1" => {
                Some(Axiom::Domain(name.to_string(), class))
            }
            Element::Literal(Literal::Number(n)) if n == "2" && self.kb.is_predicate(id) => {
                Some(Axiom::Range(name.to_string(), class))
            }
            _ => None,
        }
    }

    /// `(partition A B ...)`, `(disjointDecomposition A B ...)` and
    /// `(exhaustiveDecomposition A B ...)`.
    fn decomposition(&self, head: SymbolId, mut classes: Vec<String>) -> Vec<Axiom> {
        if classes.len() < 2 {
            return Vec::new();
        }
        let whole = classes.remove(0);
        let mut parts = classes;
        parts.sort();
        parts.dedup();
        let disjoint = head != self.exhaustive_decomposition;
        let exhaustive = head != self.disjoint_decomposition;
        if parts.contains(&whole) {
            return Vec::new();
        }
        match (parts.len(), disjoint, exhaustive) {
            (1, _, true) => vec![Axiom::SubClassOf(
                ClassExpr::Named(whole),
                ClassExpr::Named(parts.remove(0)),
            )],
            (1, _, false) => Vec::new(),
            (_, true, true) => vec![Axiom::DisjointUnion(whole, parts)],
            (_, true, false) => vec![Axiom::DisjointClasses(parts)],
            (_, false, _) => vec![Axiom::SubClassOf(
                ClassExpr::Named(whole),
                ClassExpr::Union(parts),
            )],
        }
    }

    fn annotation(
        &self,
        subject: Option<&Element>,
        lang: Option<&Element>,
        text: Option<&Element>,
        prop: AnnProp,
    ) -> Option<Axiom> {
        let subject = self.individual(subject?)?;
        let (_, lang) = self.symbol(lang?)?;
        let text = annotation_text(text?).filter(|t| !t.is_empty())?;
        Some(Axiom::Annotation(subject, prop, text, language_tag(lang)))
    }

    /// `(instance ?X C)` with `C` a class.
    fn instance_of_var(&self, s: &Sentence) -> Option<(SymbolId, String)> {
        if TaxRelation::from_id(s.head_symbol()?) != Some(TaxRelation::Instance) || s.arity() != 2 {
            return None;
        }
        Some((variable(&s.elements[1])?, self.class(&s.elements[2])?))
    }

    /// `(r ?X t)` or `(r t ?X)` with `r` an object property: the property
    /// expression read from `?X`, and `t`.
    fn role_atom<'s>(&self, s: &'s Sentence, x: SymbolId) -> Option<(Prop, &'s Element)> {
        if s.arity() != 2 {
            return None;
        }
        let p = self.property(&s.elements[0])?;
        let (a, b) = (&s.elements[1], &s.elements[2]);
        match (variable(a) == Some(x), variable(b) == Some(x)) {
            (true, false) => Some((Prop::Named(p), b)),
            (false, true) => Some((Prop::Inverse(p), a)),
            _ => None,
        }
    }

    fn conjuncts(&self, s: &Sentence) -> Option<Vec<Arc<Sentence>>> {
        if s.op() == Some(&OpKind::And) {
            s.elements[1..].iter().map(|e| self.sub(e)).collect()
        } else {
            Some(vec![Arc::new(s.clone())])
        }
    }

    /// Recognized rule shapes, each a `SubClassOf` axiom on `A`:
    ///
    /// - `(=> (instance ?X A) (instance ?X B))` -> `B`
    /// - `(=> (instance ?X A) (r ?X i))` -> `r value i`
    /// - `(=> (instance ?X A) (exists (?Y) (and (instance ?Y B) (r ?X ?Y))))`
    ///   -> `r some B`
    /// - `(=> (and (instance ?X A) (r ?X ?Y)) (instance ?Y B))` -> `r only B`
    ///
    /// with `(r ?Y ?X)` read as the inverse of `r` throughout.
    fn rule(&self, s: &Sentence) -> Option<Axiom> {
        if s.op() != Some(&OpKind::Implies) || s.arity() != 2 {
            return None;
        }
        let ante = self.sub(&s.elements[1])?;
        let cons = self.sub(&s.elements[2])?;

        if let Some((x, a)) = self.instance_of_var(&ante) {
            let sup = self.consequent(&cons, x)?;
            return Some(Axiom::SubClassOf(ClassExpr::Named(a), sup));
        }

        let parts = self.conjuncts(&ante)?;
        let [c1, c2] = parts.as_slice() else {
            return None;
        };
        let (instance, role) = if self.instance_of_var(c1).is_some() {
            (c1, c2)
        } else {
            (c2, c1)
        };
        let (x, a) = self.instance_of_var(instance)?;
        let (p, y) = self.role_atom(role, x)?;
        let y = variable(y)?;
        let (y2, b) = self.instance_of_var(&cons)?;
        (y == y2).then(|| {
            Axiom::SubClassOf(
                ClassExpr::Named(a),
                ClassExpr::All(p, Box::new(ClassExpr::Named(b))),
            )
        })
    }

    /// The superclass expression a consequent gives the class of `?x`.
    fn consequent(&self, cons: &Sentence, x: SymbolId) -> Option<ClassExpr> {
        if let Some((x2, b)) = self.instance_of_var(cons) {
            return (x2 == x).then_some(ClassExpr::Named(b));
        }
        if cons.op() != Some(&OpKind::Exists) {
            let (p, value) = self.role_atom(cons, x)?;
            return Some(ClassExpr::HasValue(p, self.individual(value)?));
        }

        let vars = self.sub(cons.elements.get(1)?)?;
        let [y] = vars.elements.as_slice() else {
            return None;
        };
        let y = variable(y)?;
        let body = self.sub(cons.elements.get(2)?)?;
        let parts = self.conjuncts(&body)?;
        let mut filler = None;
        let mut prop = None;
        for part in &parts {
            if let Some((v, b)) = self.instance_of_var(part) {
                if v != y || filler.replace(b).is_some() {
                    return None;
                }
            } else {
                let (p, other) = self.role_atom(part, x)?;
                if variable(other) != Some(y) || prop.replace(p).is_some() {
                    return None;
                }
            }
        }
        let filler = filler.map_or(ClassExpr::Thing, ClassExpr::Named);
        Some(ClassExpr::Some(prop?, Box::new(filler)))
    }

    /// Record `ax` and declare the entities it uses.
    fn add(&mut self, ax: Axiom) {
        let instance_property = match &ax {
            Axiom::ClassAssertion(_, i) => self.is_property(Symbol::hash_name(i)),
            _ => false,
        };
        let o = &mut self.onto;
        fn class_expr(o: &mut Ontology, ce: &ClassExpr) {
            match ce {
                ClassExpr::Named(n) => {
                    o.classes.insert(n.clone());
                }
                ClassExpr::Thing => {}
                ClassExpr::Union(ns) => o.classes.extend(ns.iter().cloned()),
                ClassExpr::Some(p, f) | ClassExpr::All(p, f) => {
                    let (Prop::Named(n) | Prop::Inverse(n)) = p;
                    o.properties.insert(n.clone());
                    class_expr(o, f);
                }
                ClassExpr::HasValue(p, i) => {
                    let (Prop::Named(n) | Prop::Inverse(n)) = p;
                    o.properties.insert(n.clone());
                    o.individuals.insert(i.clone());
                }
            }
        }
        match &ax {
            Axiom::SubClassOf(a, b) | Axiom::EquivalentClasses(a, b) => {
                class_expr(o, a);
                class_expr(o, b);
            }
            Axiom::DisjointClasses(cs) => o.classes.extend(cs.iter().cloned()),
            Axiom::DisjointUnion(c, cs) => {
                o.classes.insert(c.clone());
                o.classes.extend(cs.iter().cloned());
            }
            Axiom::SubPropertyOf(p, q) | Axiom::InverseProperties(p, q) => {
                o.properties.insert(p.clone());
                o.properties.insert(q.clone());
            }
            Axiom::Domain(p, c) | Axiom::Range(p, c) => {
                o.properties.insert(p.clone());
                o.classes.insert(c.clone());
            }
            Axiom::Characteristic(_, p) => {
                o.properties.insert(p.clone());
            }
            Axiom::ClassAssertion(c, i) => {
                o.classes.insert(c.clone());
                o.individuals.insert(i.clone());
                if instance_property {
                    o.properties.insert(i.clone());
                }
            }
            Axiom::PropertyAssertion(p, a, b) => {
                o.properties.insert(p.clone());
                o.individuals.insert(a.clone());
                o.individuals.insert(b.clone());
            }
            Axiom::Annotation(..) => {}
        }
        o.axioms.insert(ax);
    }

    /// Add the characteristics of every declared property, plus
    /// `Entity == owl:Thing`, returning how many characteristics OWL 2 DL
    /// forced us to drop.
    fn add_characteristics(&mut self) -> usize {
        let root = ROOT_SYMBOL.to_string();
        if self.onto.classes.contains(&root) {
            self.add(Axiom::EquivalentClasses(
                ClassExpr::Named(root.clone()),
                ClassExpr::Thing,
            ));
        }

        // A relation's characteristics come from the classes it is an
        // instance of; `has_ancestor` on the relation itself would also
        // climb `subrelation` edges, which do not inherit them.
        let mut instance_of: HashMap<&String, Vec<SymbolId>> = HashMap::new();
        for ax in &self.onto.axioms {
            if let Axiom::ClassAssertion(c, i) = ax {
                if self.onto.properties.contains(i) {
                    instance_of.entry(i).or_default().push(Symbol::hash_name(c));
                }
            }
        }
        let is_a = |p: &String, class: &str| {
            instance_of
                .get(p)
                .is_some_and(|cs| cs.iter().any(|&c| self.kb.has_ancestor(c, class)))
        };
        let transitive = TRANSITIVE_RELATION_CLASS;
        let mut traits: Vec<(PropTrait, String)> = Vec::new();
        for p in &self.onto.properties {
            if is_a(p, transitive) {
                traits.push((PropTrait::Transitive, p.clone()));
            }
            if self.kb.is_function(Symbol::hash_name(p)) {
                traits.push((PropTrait::Functional, p.clone()));
            }
            for (class, t) in CHARACTERISTIC_CLASSES {
                if is_a(p, class) {
                    traits.push((*t, p.clone()));
                }
            }
        }
        traits.sort();
        traits.dedup();

        let non_simple = non_simple_properties(&self.onto.axioms, &traits);
        let constrained: HashSet<&String> = self
            .onto
            .axioms
            .iter()
            .filter_map(|ax| match ax {
                Axiom::Domain(p, c) | Axiom::Range(p, c) if *c != root => Some(p),
                _ => None,
            })
            .collect();

        let mut dropped = 0;
        let mut kept = Vec::new();
        for (t, p) in traits {
            // Global reflexivity on a property with a domain or range would
            // force every individual into that class.
            let forbidden = (t.needs_simple() && non_simple.contains(&p))
                || (t == PropTrait::Reflexive && constrained.contains(&p));
            if forbidden {
                dropped += 1;
            } else {
                kept.push(Axiom::Characteristic(t, p));
            }
        }
        for ax in kept {
            self.add(ax);
        }
        dropped
    }
}

/// The properties OWL 2 DL counts as non-simple: transitive ones and every
/// property with a non-simple sub-property, following sub-property,
/// inverse, and symmetry edges over both a property and its inverse.
fn non_simple_properties(
    axioms: &std::collections::BTreeSet<Axiom>,
    traits: &[(PropTrait, String)],
) -> HashSet<String> {
    type Node = (String, bool);
    let mut supers: HashMap<Node, Vec<Node>> = HashMap::new();
    let mut edge = |a: Node, b: Node| supers.entry(a).or_default().push(b);
    for ax in axioms {
        match ax {
            Axiom::SubPropertyOf(p, q) => {
                edge((p.clone(), false), (q.clone(), false));
                edge((p.clone(), true), (q.clone(), true));
            }
            Axiom::InverseProperties(p, q) => {
                for (a, b) in [((p, false), (q, true)), ((q, false), (p, true))] {
                    edge((a.0.clone(), a.1), (b.0.clone(), b.1));
                    edge((b.0.clone(), b.1), (a.0.clone(), a.1));
                }
            }
            _ => {}
        }
    }
    for (t, p) in traits {
        if *t == PropTrait::Symmetric {
            edge((p.clone(), false), (p.clone(), true));
            edge((p.clone(), true), (p.clone(), false));
        }
    }

    let mut seen: HashSet<Node> = HashSet::new();
    let mut queue: VecDeque<Node> = traits
        .iter()
        .filter(|(t, _)| *t == PropTrait::Transitive)
        .flat_map(|(_, p)| [(p.clone(), false), (p.clone(), true)])
        .collect();
    while let Some(n) = queue.pop_front() {
        if !seen.insert(n.clone()) {
            continue;
        }
        if let Some(next) = supers.get(&n) {
            queue.extend(next.iter().cloned());
        }
    }
    seen.into_iter().map(|(p, _)| p).collect()
}

#[cfg(test)]
mod tests {
    use sigmakee_rs_core::TranslationLayer;

    use super::*;
    use crate::{Session, Source};

    fn session(kif: &str) -> Session<TranslationLayer> {
        let mut s = Session::<TranslationLayer>::new("t".into());
        let errors = s.ingest(Source::Reader {
            name: "t.kif".into(),
            reader: Box::new(std::io::Cursor::new(kif.as_bytes().to_vec())),
        });
        assert!(errors.is_empty(), "{errors:?}");
        s
    }

    const BASE: &str = "
        (subclass Relation Entity)
        (subclass BinaryRelation Relation)
        (subclass Predicate Relation)
        (subclass BinaryPredicate Predicate)
        (subclass BinaryPredicate BinaryRelation)
        (subclass Function Relation)
        (subclass UnaryFunction Function)
        (subclass UnaryFunction BinaryRelation)
        (subclass TransitiveRelation BinaryRelation)
        (subclass SymmetricRelation BinaryRelation)
        (subclass IrreflexiveRelation BinaryRelation)
        (subclass AsymmetricRelation IrreflexiveRelation)
        (subclass ReflexiveRelation BinaryRelation)
        (subclass SingleValuedRelation Relation)
        (instance instance BinaryPredicate)
        (instance subclass BinaryPredicate)
        (instance domain TernaryPredicate)
        (subclass Object Entity)
        (subclass Process Entity)
        (subclass Animal Object)
        (subclass Human Animal)
        (subclass Organ Object)
    ";

    fn owl(kif: &str) -> (Ontology, OwlStats) {
        build(
            session(&format!("{BASE}{kif}")).kb(),
            super::super::DEFAULT_ONTOLOGY_IRI,
        )
    }

    fn named(n: &str) -> ClassExpr {
        ClassExpr::Named(n.to_string())
    }

    fn has(o: &Ontology, ax: Axiom) -> bool {
        o.axioms.contains(&ax)
    }

    #[test]
    fn taxonomy_and_instances() {
        let (o, _) = owl("(instance Fido Animal)");
        assert!(has(&o, Axiom::SubClassOf(named("Human"), named("Animal"))));
        assert!(has(
            &o,
            Axiom::ClassAssertion("Animal".into(), "Fido".into())
        ));
        assert!(has(
            &o,
            Axiom::EquivalentClasses(named("Entity"), ClassExpr::Thing)
        ));
        assert!(o.individuals.contains("Fido"));
        assert!(o.classes.contains("Animal"));
    }

    #[test]
    fn properties_domain_range_and_facts() {
        let (o, _) = owl("(instance part BinaryPredicate)
             (instance part TransitiveRelation)
             (instance part ReflexiveRelation)
             (domain part 1 Object)
             (domain part 2 Object)
             (instance properPart BinaryPredicate)
             (instance properPart AsymmetricRelation)
             (subrelation properPart part)
             (instance Heart1 Organ)
             (instance Bob Human)
             (part Heart1 Bob)");
        assert!(o.properties.contains("part"));
        assert!(has(&o, Axiom::Domain("part".into(), "Object".into())));
        assert!(has(&o, Axiom::Range("part".into(), "Object".into())));
        assert!(has(
            &o,
            Axiom::SubPropertyOf("properPart".into(), "part".into())
        ));
        assert!(has(
            &o,
            Axiom::Characteristic(PropTrait::Transitive, "part".into())
        ));
        assert!(has(
            &o,
            Axiom::PropertyAssertion("part".into(), "Heart1".into(), "Bob".into())
        ));
        // Global reflexivity would contradict the domain.
        assert!(!has(
            &o,
            Axiom::Characteristic(PropTrait::Reflexive, "part".into())
        ));
        // properPart is simple (no transitive sub-property), so it keeps its
        // asymmetry.
        assert!(has(
            &o,
            Axiom::Characteristic(PropTrait::Asymmetric, "properPart".into())
        ));
        assert!(!o.properties.contains("instance"));
        assert!(!o.properties.contains("domain"));
    }

    #[test]
    fn non_simple_properties_lose_simple_only_characteristics() {
        let (o, stats) = owl("(instance before BinaryPredicate)
             (instance before TransitiveRelation)
             (instance before IrreflexiveRelation)
             (instance after BinaryPredicate)
             (instance after IrreflexiveRelation)
             (inverse after before)
             (instance near BinaryPredicate)
             (instance near IrreflexiveRelation)");
        assert!(has(
            &o,
            Axiom::Characteristic(PropTrait::Transitive, "before".into())
        ));
        assert!(!has(
            &o,
            Axiom::Characteristic(PropTrait::Irreflexive, "before".into())
        ));
        // `after` is the inverse of a transitive property, so non-simple too.
        assert!(!has(
            &o,
            Axiom::Characteristic(PropTrait::Irreflexive, "after".into())
        ));
        assert!(has(
            &o,
            Axiom::Characteristic(PropTrait::Irreflexive, "near".into())
        ));
        assert_eq!(stats.characteristics_dropped, 2);
    }

    #[test]
    fn unary_functions_are_functional_properties() {
        let (o, _) = owl("(instance MotherFn UnaryFunction)
             (domain MotherFn 1 Animal)
             (range MotherFn Animal)");
        assert!(has(&o, Axiom::Domain("MotherFn".into(), "Animal".into())));
        assert!(has(&o, Axiom::Range("MotherFn".into(), "Animal".into())));
        assert!(has(
            &o,
            Axiom::Characteristic(PropTrait::Functional, "MotherFn".into())
        ));
    }

    #[test]
    fn decompositions() {
        let (o, _) = owl("(partition Animal Vertebrate Invertebrate)
             (disjointDecomposition Object Animal Organ)
             (exhaustiveDecomposition Process Motion Change)
             (disjoint Animal Process)
             (partition Animal Animal Organ)");
        assert!(has(
            &o,
            Axiom::DisjointUnion(
                "Animal".into(),
                vec!["Invertebrate".into(), "Vertebrate".into()]
            )
        ));
        assert!(has(
            &o,
            Axiom::DisjointClasses(vec!["Animal".into(), "Organ".into()])
        ));
        assert!(has(
            &o,
            Axiom::SubClassOf(
                named("Process"),
                ClassExpr::Union(vec!["Change".into(), "Motion".into()])
            )
        ));
        assert!(has(
            &o,
            Axiom::DisjointClasses(vec!["Animal".into(), "Process".into()])
        ));
        // A class partitioned into itself is malformed and skipped.
        assert!(!o.axioms.iter().any(|a| matches!(
            a,
            Axiom::DisjointUnion(w, ps) if ps.contains(w)
        )));
    }

    #[test]
    fn annotations() {
        let (o, _) = owl(
            "(documentation Animal EnglishLanguage \"An &%Object that lives.\")
             (termFormat ChineseTraditionalLanguage Animal \"dong wu\")
             (termFormat KlingonLanguage Animal \"tlhIngan\")",
        );
        assert!(has(
            &o,
            Axiom::Annotation(
                "Animal".into(),
                AnnProp::Comment,
                "An Object that lives.".into(),
                Some("en")
            )
        ));
        assert!(has(
            &o,
            Axiom::Annotation(
                "Animal".into(),
                AnnProp::Label,
                "dong wu".into(),
                Some("zh-Hant")
            )
        ));
        assert!(has(
            &o,
            Axiom::Annotation("Animal".into(), AnnProp::Label, "tlhIngan".into(), None)
        ));
    }

    #[test]
    fn rules_become_class_restrictions() {
        let (o, stats) = owl("(instance part BinaryPredicate)
             (instance located BinaryPredicate)
             (instance Earth Object)
             (=> (instance ?X Animal)
                 (exists (?Y) (and (instance ?Y Organ) (part ?Y ?X))))
             (=> (and (instance ?X Human) (part ?Y ?X)) (instance ?Y Object))
             (=> (instance ?X Human) (located ?X Earth))
             (=> (instance ?X Human) (instance ?X Object))
             (=> (instance ?X Human) (exists (?Y) (located ?X ?Y)))");
        let part_inv = || Prop::Inverse("part".into());
        assert!(has(
            &o,
            Axiom::SubClassOf(
                named("Animal"),
                ClassExpr::Some(part_inv(), Box::new(named("Organ")))
            )
        ));
        assert!(has(
            &o,
            Axiom::SubClassOf(
                named("Human"),
                ClassExpr::All(part_inv(), Box::new(named("Object")))
            )
        ));
        assert!(has(
            &o,
            Axiom::SubClassOf(
                named("Human"),
                ClassExpr::HasValue(Prop::Named("located".into()), "Earth".into())
            )
        ));
        assert!(has(&o, Axiom::SubClassOf(named("Human"), named("Object"))));
        assert!(has(
            &o,
            Axiom::SubClassOf(
                named("Human"),
                ClassExpr::Some(Prop::Named("located".into()), Box::new(ClassExpr::Thing))
            )
        ));
        assert_eq!(stats.rules, 5);
    }

    #[test]
    fn untranslatable_sentences_are_skipped() {
        let (o, stats) = owl("(instance part BinaryPredicate)
             (=> (and (instance ?X Animal) (part ?X ?Y) (part ?Y ?Z)) (instance ?Z Object))
             (=> (instance ?X Animal) (exists (?Y ?Z) (part ?Y ?Z)))
             (part ?X Earth)
             (instance between TernaryPredicate)
             (between A B C)
             (part \"text\" Earth)
             (=> (instance ?X Animal) (part ?X ?X))");
        assert!(!o.axioms.iter().any(|a| matches!(
            a,
            Axiom::SubClassOf(
                _,
                ClassExpr::Some(..) | ClassExpr::All(..) | ClassExpr::HasValue(..)
            )
        )));
        assert!(!o
            .axioms
            .iter()
            .any(|a| matches!(a, Axiom::PropertyAssertion(..))));
        assert!(!o.properties.contains("between"));
        assert_eq!(stats.skipped, 6);
        assert_eq!(stats.rules, 0);
    }

    #[test]
    fn empty_kb_yields_an_empty_ontology() {
        let (o, stats) = build(session("").kb(), "http://example.org/x");
        assert!(o.axioms.is_empty());
        assert_eq!(stats, OwlStats::default());
    }

    #[test]
    fn language_tags_and_names() {
        assert_eq!(language_tag("EnglishLanguage"), Some("en"));
        assert_eq!(language_tag("EnglishWrittenLanguage"), Some("en"));
        assert_eq!(language_tag("ChineseSimplifiedWriting"), Some("zh-Hans"));
        assert_eq!(language_tag("Elvish"), None);
        assert!(is_ncname("part-of_2.x"));
        assert!(!is_ncname("2part"));
        assert!(!is_ncname("a/b"));
        assert!(!is_ncname(""));
        assert!(!is_ncname("Inc."));
    }
}

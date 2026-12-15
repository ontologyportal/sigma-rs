//! [`Ontology`] -> OWL 2 Functional-Style Syntax and RDF/XML.
//!
//! RDF/XML follows the W3C "OWL 2 Mapping to RDF Graphs" (table 1 for
//! expressions, table 2 for axioms): each axiom becomes its triples, which
//! are then grouped by subject into `rdf:Description` elements.

use std::collections::HashMap;
use std::fmt::Write;

use super::{AnnProp, Axiom, ClassExpr, Ontology, Prop, PropTrait};

const OWL: &str = "http://www.w3.org/2002/07/owl#";
const RDF: &str = "http://www.w3.org/1999/02/22-rdf-syntax-ns#";
const RDFS: &str = "http://www.w3.org/2000/01/rdf-schema#";
const XSD: &str = "http://www.w3.org/2001/XMLSchema#";

const ONTOLOGY_COMMENT: &str = "The fragment of SUMO expressible in OWL 2 DL, \
translated from SUO-KIF by sigmakee-rs.  The SUO-KIF source at \
www.ontologyportal.org is authoritative; axioms with no OWL 2 DL counterpart \
are omitted.";

fn characteristic_name(t: PropTrait) -> &'static str {
    match t {
        PropTrait::Functional => "Functional",
        PropTrait::InverseFunctional => "InverseFunctional",
        PropTrait::Transitive => "Transitive",
        PropTrait::Symmetric => "Symmetric",
        PropTrait::Asymmetric => "Asymmetric",
        PropTrait::Reflexive => "Reflexive",
        PropTrait::Irreflexive => "Irreflexive",
    }
}

fn annotation_name(p: AnnProp) -> &'static str {
    match p {
        AnnProp::Label => "label",
        AnnProp::Comment => "comment",
    }
}

/// Drop the characters XML 1.0 cannot carry at all.
fn xml_chars(s: &str) -> impl Iterator<Item = char> + '_ {
    s.chars()
        .filter(|&c| c >= ' ' || matches!(c, '\t' | '\n' | '\r'))
}

fn xml_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in xml_chars(s) {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\r' => out.push_str("&#13;"),
            c => out.push(c),
        }
    }
    out
}

// -- Functional-Style Syntax ------------------------------------------------

fn fs_literal(text: &str, lang: Option<&str>) -> String {
    let mut out = String::from("\"");
    for c in xml_chars(text) {
        if matches!(c, '"' | '\\') {
            out.push('\\');
        }
        out.push(c);
    }
    out.push('"');
    if let Some(lang) = lang {
        out.push('@');
        out.push_str(lang);
    }
    out
}

fn fs_prop(p: &Prop) -> String {
    match p {
        Prop::Named(n) => format!(":{n}"),
        Prop::Inverse(n) => format!("ObjectInverseOf(:{n})"),
    }
}

fn fs_names(names: &[String]) -> String {
    names
        .iter()
        .map(|n| format!(":{n}"))
        .collect::<Vec<_>>()
        .join(" ")
}

fn fs_class(ce: &ClassExpr) -> String {
    match ce {
        ClassExpr::Named(n) => format!(":{n}"),
        ClassExpr::Thing => "owl:Thing".to_string(),
        ClassExpr::Union(ns) => format!("ObjectUnionOf({})", fs_names(ns)),
        ClassExpr::Some(p, f) => format!("ObjectSomeValuesFrom({} {})", fs_prop(p), fs_class(f)),
        ClassExpr::All(p, f) => format!("ObjectAllValuesFrom({} {})", fs_prop(p), fs_class(f)),
        ClassExpr::HasValue(p, i) => format!("ObjectHasValue({} :{i})", fs_prop(p)),
    }
}

fn fs_axiom(ax: &Axiom) -> String {
    match ax {
        Axiom::SubClassOf(a, b) => format!("SubClassOf({} {})", fs_class(a), fs_class(b)),
        Axiom::EquivalentClasses(a, b) => {
            format!("EquivalentClasses({} {})", fs_class(a), fs_class(b))
        }
        Axiom::DisjointClasses(cs) => format!("DisjointClasses({})", fs_names(cs)),
        Axiom::DisjointUnion(c, cs) => format!("DisjointUnion(:{c} {})", fs_names(cs)),
        Axiom::SubPropertyOf(p, q) => format!("SubObjectPropertyOf(:{p} :{q})"),
        Axiom::InverseProperties(p, q) => format!("InverseObjectProperties(:{p} :{q})"),
        Axiom::Domain(p, c) => format!("ObjectPropertyDomain(:{p} :{c})"),
        Axiom::Range(p, c) => format!("ObjectPropertyRange(:{p} :{c})"),
        Axiom::Characteristic(t, p) => {
            format!("{}ObjectProperty(:{p})", characteristic_name(*t))
        }
        Axiom::ClassAssertion(c, i) => format!("ClassAssertion(:{c} :{i})"),
        Axiom::PropertyAssertion(p, a, b) => format!("ObjectPropertyAssertion(:{p} :{a} :{b})"),
        Axiom::Annotation(s, p, text, lang) => format!(
            "AnnotationAssertion(rdfs:{} :{s} {})",
            annotation_name(*p),
            fs_literal(text, *lang)
        ),
    }
}

/// Render `o` in OWL 2 Functional-Style Syntax.
pub(super) fn functional(o: &Ontology) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "Prefix(:=<{}#>)", o.iri);
    for (p, iri) in [("owl", OWL), ("rdf", RDF), ("rdfs", RDFS), ("xsd", XSD)] {
        let _ = writeln!(out, "Prefix({p}:=<{iri}>)");
    }
    let _ = writeln!(out, "\nOntology(<{}>", o.iri);
    let _ = writeln!(
        out,
        "Annotation(rdfs:comment {})\n",
        fs_literal(ONTOLOGY_COMMENT, Some("en"))
    );
    for (kind, names) in [
        ("Class", &o.classes),
        ("ObjectProperty", &o.properties),
        ("NamedIndividual", &o.individuals),
    ] {
        for n in names {
            let _ = writeln!(out, "Declaration({kind}(:{n}))");
        }
    }
    out.push('\n');
    for ax in &o.axioms {
        out.push_str(&fs_axiom(ax));
        out.push('\n');
    }
    out.push_str(")\n");
    out
}

// -- RDF/XML ----------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum Node {
    Iri(String),
    Blank(usize),
}

#[derive(Debug)]
enum Object {
    Node(Node),
    Literal(String, Option<&'static str>),
}

/// Triples under construction, keyed by subject in first-use order.
struct Graph<'a> {
    base: &'a str,
    subjects: Vec<Node>,
    props: HashMap<Node, Vec<(String, Object)>>,
    blanks: usize,
    /// Blocks already serialized by [`Self::flush`].
    body: String,
}

impl<'a> Graph<'a> {
    fn new(base: &'a str) -> Self {
        Self {
            base,
            subjects: Vec::new(),
            props: HashMap::new(),
            blanks: 0,
            body: String::new(),
        }
    }

    fn term(&self, name: &str) -> Node {
        Node::Iri(format!("{}#{name}", self.base))
    }

    fn blank(&mut self) -> Node {
        self.blanks += 1;
        Node::Blank(self.blanks)
    }

    fn add(&mut self, s: &Node, p: &str, o: Object) {
        let entry = self.props.entry(s.clone()).or_insert_with(|| {
            self.subjects.push(s.clone());
            Vec::new()
        });
        entry.push((p.to_string(), o));
    }

    fn link(&mut self, s: &Node, p: &str, o: Node) {
        self.add(s, p, Object::Node(o));
    }

    fn typed(&mut self, s: &Node, owl_class: &str) {
        self.link(s, "rdf:type", Node::Iri(format!("{OWL}{owl_class}")));
    }

    fn list(&mut self, items: Vec<Node>) -> Node {
        let mut rest = Node::Iri(format!("{RDF}nil"));
        for item in items.into_iter().rev() {
            let cell = self.blank();
            self.link(&cell, "rdf:first", item);
            self.link(&cell, "rdf:rest", rest);
            rest = cell;
        }
        rest
    }

    fn names(&mut self, names: &[String]) -> Node {
        let items = names.iter().map(|n| self.term(n)).collect();
        self.list(items)
    }

    fn prop(&mut self, p: &Prop) -> Node {
        match p {
            Prop::Named(n) => self.term(n),
            Prop::Inverse(n) => {
                let x = self.blank();
                self.typed(&x, "ObjectProperty");
                let target = self.term(n);
                self.link(&x, "owl:inverseOf", target);
                x
            }
        }
    }

    fn class(&mut self, ce: &ClassExpr) -> Node {
        let restriction = |g: &mut Self, p: &Prop, key: &str, filler: Node| {
            // The `owl:Class` typing is redundant (every restriction is a
            // class) but the OWL API's strict RDF parser requires it.
            let x = g.blank();
            g.typed(&x, "Restriction");
            g.typed(&x, "Class");
            let p = g.prop(p);
            g.link(&x, "owl:onProperty", p);
            g.link(&x, key, filler);
            x
        };
        match ce {
            ClassExpr::Named(n) => self.term(n),
            ClassExpr::Thing => Node::Iri(format!("{OWL}Thing")),
            ClassExpr::Union(ns) => {
                let x = self.blank();
                self.typed(&x, "Class");
                let list = self.names(ns);
                self.link(&x, "owl:unionOf", list);
                x
            }
            ClassExpr::Some(p, f) => {
                let f = self.class(f);
                restriction(self, p, "owl:someValuesFrom", f)
            }
            ClassExpr::All(p, f) => {
                let f = self.class(f);
                restriction(self, p, "owl:allValuesFrom", f)
            }
            ClassExpr::HasValue(p, i) => {
                let i = self.term(i);
                restriction(self, p, "owl:hasValue", i)
            }
        }
    }

    fn axiom(&mut self, ax: &Axiom) {
        match ax {
            Axiom::SubClassOf(a, b) => {
                let (a, b) = (self.class(a), self.class(b));
                self.link(&a, "rdfs:subClassOf", b);
            }
            Axiom::EquivalentClasses(a, b) => {
                let (a, b) = (self.class(a), self.class(b));
                self.link(&a, "owl:equivalentClass", b);
            }
            Axiom::DisjointClasses(cs) if cs.len() == 2 => {
                let (a, b) = (self.term(&cs[0]), self.term(&cs[1]));
                self.link(&a, "owl:disjointWith", b);
            }
            Axiom::DisjointClasses(cs) => {
                let x = self.blank();
                self.typed(&x, "AllDisjointClasses");
                let list = self.names(cs);
                self.link(&x, "owl:members", list);
            }
            Axiom::DisjointUnion(c, cs) => {
                let c = self.term(c);
                let list = self.names(cs);
                self.link(&c, "owl:disjointUnionOf", list);
            }
            Axiom::SubPropertyOf(p, q) => {
                let (p, q) = (self.term(p), self.term(q));
                self.link(&p, "rdfs:subPropertyOf", q);
            }
            Axiom::InverseProperties(p, q) => {
                let (p, q) = (self.term(p), self.term(q));
                self.link(&p, "owl:inverseOf", q);
            }
            Axiom::Domain(p, c) => {
                let (p, c) = (self.term(p), self.term(c));
                self.link(&p, "rdfs:domain", c);
            }
            Axiom::Range(p, c) => {
                let (p, c) = (self.term(p), self.term(c));
                self.link(&p, "rdfs:range", c);
            }
            Axiom::Characteristic(t, p) => {
                let p = self.term(p);
                self.typed(&p, &format!("{}Property", characteristic_name(*t)));
            }
            Axiom::ClassAssertion(c, i) => {
                let (c, i) = (self.term(c), self.term(i));
                self.link(&i, "rdf:type", c);
            }
            Axiom::PropertyAssertion(p, a, b) => {
                let (a, b) = (self.term(a), self.term(b));
                self.link(&a, &format!("sumo:{p}"), b);
            }
            Axiom::Annotation(s, p, text, lang) => {
                let s = self.term(s);
                let pred = format!("rdfs:{}", annotation_name(*p));
                self.add(&s, &pred, Object::Literal(text.clone(), *lang));
            }
        }
    }

    /// Serialize the triples so far as `rdf:Description` blocks and start
    /// new blocks for any later triples, even about the same subjects.
    fn flush(&mut self) {
        for s in std::mem::take(&mut self.subjects) {
            let props = self.props.remove(&s).unwrap_or_default();
            let _ = writeln!(self.body, "  <rdf:Description {}>", node_attr("about", &s));
            for (p, o) in props {
                match o {
                    Object::Node(n) => {
                        let _ = writeln!(self.body, "    <{p} {}/>", node_attr("resource", &n));
                    }
                    Object::Literal(text, lang) => {
                        let lang = lang.map_or(String::new(), |l| format!(" xml:lang=\"{l}\""));
                        let _ = writeln!(self.body, "    <{p}{lang}>{}</{p}>", xml_escape(&text));
                    }
                }
            }
            self.body.push_str("  </rdf:Description>\n");
        }
    }

    fn write(mut self) -> String {
        self.flush();
        let mut out = String::new();
        let base = xml_escape(self.base);
        out.push_str("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n");
        let _ = writeln!(out, "<rdf:RDF xmlns=\"{base}#\"");
        let _ = writeln!(out, "     xml:base=\"{base}\"");
        let _ = writeln!(out, "     xmlns:sumo=\"{base}#\"");
        for (p, iri) in [("owl", OWL), ("rdf", RDF), ("rdfs", RDFS), ("xsd", XSD)] {
            let _ = writeln!(out, "     xmlns:{p}=\"{iri}\"");
        }
        out.truncate(out.len() - 1);
        out.push_str(">\n");
        out.push_str(&self.body);
        out.push_str("</rdf:RDF>\n");
        out
    }
}

fn node_attr(attr: &str, n: &Node) -> String {
    match n {
        Node::Iri(iri) => format!("rdf:{attr}=\"{}\"", xml_escape(iri)),
        Node::Blank(b) => format!("rdf:nodeID=\"b{b}\""),
    }
}

/// Render `o` as RDF/XML.
pub(super) fn rdf_xml(o: &Ontology) -> String {
    let mut g = Graph::new(&o.iri);
    let onto = Node::Iri(o.iri.clone());
    g.typed(&onto, "Ontology");
    g.add(
        &onto,
        "rdfs:comment",
        Object::Literal(ONTOLOGY_COMMENT.to_string(), Some("en")),
    );
    for (kind, names) in [
        ("Class", &o.classes),
        ("ObjectProperty", &o.properties),
        ("NamedIndividual", &o.individuals),
    ] {
        for n in names {
            let node = g.term(n);
            g.typed(&node, kind);
        }
    }
    // Declarations precede every use, so a streaming or strict parser
    // never meets an untyped IRI.
    g.flush();
    for ax in &o.axioms {
        g.axiom(ax);
    }
    g.write()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> Ontology {
        let s = |x: &str| x.to_string();
        let mut o = Ontology {
            iri: s("http://example.org/t.owl"),
            ..Ontology::default()
        };
        o.classes.extend([s("A"), s("B"), s("C")]);
        o.properties.insert(s("p"));
        o.individuals.insert(s("i"));
        o.axioms.extend([
            Axiom::SubClassOf(
                ClassExpr::Named(s("A")),
                ClassExpr::Some(Prop::Inverse(s("p")), Box::new(ClassExpr::Named(s("B")))),
            ),
            Axiom::DisjointClasses(vec![s("A"), s("B"), s("C")]),
            Axiom::Characteristic(PropTrait::Transitive, s("p")),
            Axiom::PropertyAssertion(s("p"), s("i"), s("i")),
            Axiom::Annotation(
                s("A"),
                AnnProp::Comment,
                s("x < \"y\" & z\u{1}"),
                Some("en"),
            ),
        ]);
        o
    }

    #[test]
    fn functional_syntax() {
        let text = functional(&sample());
        assert!(text.starts_with("Prefix(:=<http://example.org/t.owl#>)"));
        assert!(text.contains("Declaration(Class(:A))"));
        assert!(text.contains("SubClassOf(:A ObjectSomeValuesFrom(ObjectInverseOf(:p) :B))"));
        assert!(text.contains("DisjointClasses(:A :B :C)"));
        assert!(text.contains("TransitiveObjectProperty(:p)"));
        assert!(text.contains("ObjectPropertyAssertion(:p :i :i)"));
        assert!(text.contains(r#"AnnotationAssertion(rdfs:comment :A "x < \"y\" & z"@en)"#));
        assert!(text.trim_end().ends_with(')'));
    }

    #[test]
    fn rdf_xml_mapping() {
        let text = rdf_xml(&sample());
        let a = r#"rdf:about="http://example.org/t.owl#A""#;
        assert!(text.contains(&format!("<rdf:Description {a}>")));
        assert!(text
            .contains(r#"<rdf:type rdf:resource="http://www.w3.org/2002/07/owl#Restriction"/>"#));
        assert!(text.contains(r#"<owl:inverseOf rdf:resource="http://example.org/t.owl#p"/>"#));
        assert!(text.contains(
            r#"<rdf:type rdf:resource="http://www.w3.org/2002/07/owl#AllDisjointClasses"/>"#
        ));
        assert!(text.contains(
            r#"<rdf:rest rdf:resource="http://www.w3.org/1999/02/22-rdf-syntax-ns#nil"/>"#
        ));
        assert!(text.contains(r#"<sumo:p rdf:resource="http://example.org/t.owl#i"/>"#));
        assert!(text.contains(
            r#"<rdfs:comment xml:lang="en">x &lt; &quot;y&quot; &amp; z</rdfs:comment>"#
        ));
        assert!(text.trim_end().ends_with("</rdf:RDF>"));
        // Every declaration is written before the first axiom triple.
        let last_decl = text.rfind("owl#NamedIndividual").unwrap();
        assert!(last_decl < text.find("rdfs:subClassOf").unwrap());
        assert_eq!(text.matches(&format!("<rdf:Description {a}>")).count(), 2);
    }

    #[test]
    fn empty_ontology_is_well_formed() {
        let o = Ontology {
            iri: "http://example.org/e".into(),
            ..Ontology::default()
        };
        assert!(functional(&o).contains("Ontology(<http://example.org/e>"));
        let xml = rdf_xml(&o);
        assert!(xml.contains("http://www.w3.org/2002/07/owl#Ontology"));
        assert!(!xml.contains("owl#Class\""));
    }
}

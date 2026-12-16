//! Neo4j export: the session's KB as a property graph, written as a Cypher
//! script for an empty database (`cypher-shell -f FILE`).
//!
//! Every SUMO term is a `:Term` node, labelled `:Class`, `:Relation`
//! (`:Predicate` / `:Function`) or `:Individual` by its kind, with its
//! English `termFormat` as `label`, its English `documentation` as
//! `documentation`, and its Sigma browser page as `url`.  A ground binary
//! fact `(r a b)` between two terms is an `a -[:r]-> b` relationship.  Every
//! other sentence is an `:Axiom` node (`:Fact` when ground and atomic,
//! `:Rule` otherwise) holding its SUO-KIF text and source position, with an
//! `inAxiom` relationship from each term it mentions.  `format` statements
//! and non-English `documentation` / `termFormat` strings are skipped.
//!
//! The script creates uniqueness constraints, then the nodes, then the
//! relationships, in `UNWIND` batches of [`Neo4jOptions::batch_size`] rows.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write;

use sigmakee_rs_core::{
    parse_document, DiagnosticSource, Element, KnowledgeBase, Literal, Parser, Sentence,
    SentenceForm, SentenceId, TopLayer,
};

use super::man::{parse_doc_spans, DocSpan};
use super::Session;

/// Sigma's term-browser URL prefix, the default for [`Neo4jOptions::browse_url`].
pub const DEFAULT_BROWSE_URL: &str = "https://sigma.ontologyportal.org:8443/sigma/Browse.jsp?\
lang=EnglishLanguage&flang=SUO-KIF&kb=SUMO&term=";

/// How [`Session::to_neo4j`] writes the graph.
#[derive(Debug, Clone)]
pub struct Neo4jOptions {
    /// Rows per `UNWIND` statement.  `0` is treated as `1`.
    pub batch_size: usize,
    /// When set, each term node gets a `url` property: this prefix followed
    /// by the term's name.
    pub browse_url: Option<String>,
}

impl Default for Neo4jOptions {
    fn default() -> Self {
        Self {
            batch_size: 1000,
            browse_url: Some(DEFAULT_BROWSE_URL.to_string()),
        }
    }
}

/// Counts from one export.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Neo4jStats {
    /// Root sentences considered.
    pub sentences: usize,
    /// Ground binary facts written as relationships between terms.
    pub fact_edges: usize,
    /// Sentences written as `:Axiom` nodes.
    pub axioms: usize,
    /// `documentation` / `termFormat` sentences written as node properties.
    pub annotations: usize,
    /// Sentences not written (`format`, non-English strings, a second
    /// English label or documentation for the same term).
    pub skipped: usize,
    /// `:Term` nodes.
    pub terms: usize,
    /// Relationships of every type, `inAxiom` included.
    pub relationships: usize,
    /// Distinct relationship types.
    pub relationship_types: usize,
}

/// The Cypher script and its counts.
#[derive(Debug, Clone)]
pub struct Neo4jExport {
    pub text: String,
    pub stats: Neo4jStats,
}

impl<L: TopLayer> Session<L> {
    /// Export the KB as a Neo4j property graph (see the [module docs](self)).
    pub fn to_neo4j(&self, opts: &Neo4jOptions) -> Neo4jExport {
        let (graph, stats) = Graph::build(&self.kb);
        Neo4jExport {
            text: graph.render(opts, &stats),
            stats,
        }
    }
}

#[derive(Debug, Default)]
struct TermNode {
    id: u64,
    /// Neo4j labels after `Term`.
    labels: Vec<&'static str>,
    label: Option<String>,
    documentation: Option<String>,
}

#[derive(Debug)]
struct AxiomNode {
    kif: String,
    /// Source file name (no directory) and 1-based line, when known.
    file: Option<String>,
    line: Option<u32>,
    /// Ground and atomic (`:Fact`) rather than anything else (`:Rule`).
    fact: bool,
    terms: BTreeSet<String>,
}

#[derive(Debug, Default)]
struct Graph {
    terms: BTreeMap<String, TermNode>,
    /// Relationship type -> (from, to) pairs.
    edges: BTreeMap<String, BTreeSet<(String, String)>>,
    axioms: Vec<AxiomNode>,
}

type Sym = (u64, String);

enum Kind {
    Skip,
    /// English `documentation` (`doc`) or `termFormat` text for a term.
    Annotation {
        term: Sym,
        text: String,
        doc: bool,
    },
    Edge {
        rel: Sym,
        from: Sym,
        to: Sym,
    },
    Axiom,
}

impl Graph {
    fn term(&mut self, id: u64, name: &str) -> &mut TermNode {
        self.terms
            .entry(name.to_string())
            .or_insert_with(|| TermNode {
                id,
                ..TermNode::default()
            })
    }

    /// The graph of every root sentence of every loaded file, in sentence-id
    /// order.
    fn build<L: TopLayer>(kb: &KnowledgeBase<L>) -> (Self, Neo4jStats) {
        let mut sids: Vec<SentenceId> = kb
            .iter_files()
            .iter()
            .flat_map(|f| kb.file_roots(f))
            .collect();
        sids.sort_unstable();
        sids.dedup();

        let mut g = Graph::default();
        let mut stats = Neo4jStats {
            sentences: sids.len(),
            ..Neo4jStats::default()
        };
        for sid in sids {
            let Some(s) = kb.sentence(sid) else {
                stats.skipped += 1;
                continue;
            };
            match classify(&s) {
                Kind::Skip => stats.skipped += 1,
                Kind::Annotation { term, text, doc } => {
                    let node = g.term(term.0, &term.1);
                    let slot = if doc {
                        &mut node.documentation
                    } else {
                        &mut node.label
                    };
                    if slot.is_none() {
                        *slot = Some(text);
                        stats.annotations += 1;
                    } else {
                        stats.skipped += 1;
                    }
                }
                Kind::Edge { rel, from, to } => {
                    g.term(rel.0, &rel.1);
                    g.term(from.0, &from.1);
                    g.term(to.0, &to.1);
                    g.edges.entry(rel.1).or_default().insert((from.1, to.1));
                    stats.fact_edges += 1;
                }
                Kind::Axiom => {
                    let mut symbols = BTreeMap::new();
                    collect_symbols(kb, &s, &mut symbols);
                    for (name, id) in &symbols {
                        g.term(*id, name);
                    }
                    let span = kb.sentence_location(sid);
                    g.axioms.push(AxiomNode {
                        kif: source_kif(kb, sid),
                        file: span.as_ref().map(|sp| file_name(&sp.file)),
                        line: span.as_ref().map(|sp| sp.line),
                        fact: !s.is_operator() && is_ground(kb, &s),
                        terms: symbols.into_keys().collect(),
                    });
                    stats.axioms += 1;
                }
            }
        }

        for node in g.terms.values_mut() {
            node.labels = labels(kb, node.id);
        }
        stats.terms = g.terms.len();
        let in_axiom: usize = g.axioms.iter().map(|a| a.terms.len()).sum();
        stats.relationships = in_axiom + g.edges.values().map(BTreeSet::len).sum::<usize>();
        stats.relationship_types = g.edges.len() + usize::from(in_axiom > 0);
        (g, stats)
    }

    /// The Cypher script that creates this graph in an empty database.
    fn render(&self, opts: &Neo4jOptions, stats: &Neo4jStats) -> String {
        let batch = opts.batch_size.max(1);
        let mut out = String::new();
        let _ = writeln!(
            out,
            "// SUMO as a Neo4j property graph, written by sigmakee-rs.\n\
             // {} terms, {} axioms, {} relationships of {} types.\n\
             // Load into an empty database: cypher-shell -f FILE\n",
            stats.terms, stats.axioms, stats.relationships, stats.relationship_types
        );
        out.push_str(
            "CREATE CONSTRAINT term_name IF NOT EXISTS FOR (t:Term) REQUIRE t.name IS UNIQUE;\n\
             CREATE CONSTRAINT axiom_id IF NOT EXISTS FOR (a:Axiom) REQUIRE a.id IS UNIQUE;\n",
        );

        let mut by_labels: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (name, node) in &self.terms {
            let mut props = vec![format!("name: {}", string(name))];
            if let Some(label) = &node.label {
                props.push(format!("label: {}", string(label)));
            }
            if let Some(doc) = &node.documentation {
                props.push(format!("documentation: {}", string(doc)));
            }
            if let Some(url) = &opts.browse_url {
                props.push(format!("url: {}", string(&format!("{url}{name}"))));
            }
            let labels: String = node.labels.iter().map(|l| format!(":{l}")).collect();
            by_labels
                .entry(labels)
                .or_default()
                .push(format!("{{{}}}", props.join(", ")));
        }
        for (labels, rows) in &by_labels {
            write_batches(
                &mut out,
                rows,
                batch,
                &format!("CREATE (t:Term{labels}) SET t = row"),
            );
        }

        let mut facts = Vec::new();
        let mut rules = Vec::new();
        let mut mentions = Vec::new();
        for (i, ax) in self.axioms.iter().enumerate() {
            let id = i + 1;
            let mut props = vec![format!("id: {id}"), format!("kif: {}", string(&ax.kif))];
            if let Some(file) = &ax.file {
                props.push(format!("file: {}", string(file)));
            }
            if let Some(line) = ax.line {
                props.push(format!("line: {line}"));
            }
            let row = format!("{{{}}}", props.join(", "));
            if ax.fact {
                facts.push(row);
            } else {
                rules.push(row);
            }
            let terms: Vec<String> = ax.terms.iter().map(|t| string(t)).collect();
            mentions.push(format!("[{id}, [{}]]", terms.join(", ")));
        }
        write_batches(&mut out, &facts, batch, "CREATE (a:Axiom:Fact) SET a = row");
        write_batches(&mut out, &rules, batch, "CREATE (a:Axiom:Rule) SET a = row");

        for (rel, pairs) in &self.edges {
            let rows: Vec<String> = pairs
                .iter()
                .map(|(a, b)| format!("[{}, {}]", string(a), string(b)))
                .collect();
            write_batches(
                &mut out,
                &rows,
                batch,
                &format!(
                    "MATCH (a:Term {{name: row[0]}}) MATCH (b:Term {{name: row[1]}}) \
                     CREATE (a)-[:{}]->(b)",
                    rel_type(rel)
                ),
            );
        }
        write_batches(
            &mut out,
            &mentions,
            batch,
            "MATCH (a:Axiom {id: row[0]}) UNWIND row[1] AS name \
             MATCH (t:Term {name: name}) CREATE (t)-[:inAxiom]->(a)",
        );
        out
    }
}

fn symbol(el: Option<&Element>) -> Option<Sym> {
    match el? {
        Element::Symbol(s) => Some((s.id(), s.name().to_string())),
        _ => None,
    }
}

fn classify(s: &Sentence) -> Kind {
    let Some((_, head)) = symbol(s.elements.first()) else {
        return Kind::Axiom;
    };
    let arg = |i: usize| s.elements.get(i);
    let annotation = match (head.as_str(), s.arity()) {
        ("format", _) => return Kind::Skip,
        ("documentation", 3) => Some((arg(1), arg(2), true)),
        ("termFormat", 3) => Some((arg(2), arg(1), false)),
        _ => None,
    };
    if let Some((term, lang, doc)) = annotation {
        let english = symbol(lang).is_some_and(|(_, l)| l.starts_with("English"));
        return match (symbol(term), annotation_text(arg(3))) {
            (Some(term), Some(text)) if english => Kind::Annotation { term, text, doc },
            _ => Kind::Skip,
        };
    }
    if s.arity() == 2 {
        if let (Some(rel), Some(from), Some(to)) = (symbol(arg(0)), symbol(arg(1)), symbol(arg(2)))
        {
            return Kind::Edge { rel, from, to };
        }
    }
    Kind::Axiom
}

/// A KIF string literal's text on one line, with `&%` links as plain names.
fn annotation_text(el: Option<&Element>) -> Option<String> {
    let Element::Literal(Literal::Str(s)) = el? else {
        return None;
    };
    let inner = s
        .strip_prefix('"')
        .and_then(|t| t.strip_suffix('"'))
        .unwrap_or(s);
    let words: Vec<&str> = inner.split_whitespace().collect();
    Some(
        parse_doc_spans(&words.join(" "))
            .into_iter()
            .map(|span| match span {
                DocSpan::Text(t) => t,
                DocSpan::Link { text, .. } => text,
            })
            .collect(),
    )
}

fn collect_symbols<L: TopLayer>(
    kb: &KnowledgeBase<L>,
    s: &Sentence,
    out: &mut BTreeMap<String, u64>,
) {
    for el in &s.elements {
        match el {
            Element::Symbol(sym) => {
                out.insert(sym.name().to_string(), sym.id());
            }
            Element::Sub(sid) => {
                if let Some(sub) = kb.sentence(*sid) {
                    collect_symbols(kb, &sub, out);
                }
            }
            _ => {}
        }
    }
}

fn is_ground<L: TopLayer>(kb: &KnowledgeBase<L>, s: &Sentence) -> bool {
    s.elements.iter().all(|el| match el {
        Element::Variable { .. } => false,
        Element::Sub(sid) => kb.sentence(*sid).is_none_or(|sub| is_ground(kb, &sub)),
        _ => true,
    })
}

/// The sentence as written in its first source (row variables and macro
/// sugar intact), on one line; the normalized form when it has no source.
fn source_kif<L: TopLayer>(kb: &KnowledgeBase<L>, sid: SentenceId) -> String {
    let shown = kb.render_sentence(sid, SentenceForm::Source, false, 0);
    parse_document("neo4j", shown, Parser::Kif { options: None })
        .ast
        .iter()
        .find_map(|item| item.as_stmt().map(ToString::to_string))
        .unwrap_or_else(|| kb.sentence_kif_str(sid))
}

fn file_name(path: &str) -> String {
    std::path::Path::new(path)
        .file_name()
        .map(|f| f.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string())
}

fn labels<L: TopLayer>(kb: &KnowledgeBase<L>, id: u64) -> Vec<&'static str> {
    let mut out = Vec::new();
    if kb.is_class(id) {
        out.push("Class");
    }
    if kb.is_relation(id) {
        out.push("Relation");
        if kb.is_predicate(id) {
            out.push("Predicate");
        }
        if kb.is_function(id) {
            out.push("Function");
        }
    }
    if out.is_empty() {
        out.push("Individual");
    }
    out
}

/// `UNWIND [rows] AS row <body>;`, `batch` rows per statement.
fn write_batches(out: &mut String, rows: &[String], batch: usize, body: &str) {
    for chunk in rows.chunks(batch) {
        out.push_str("UNWIND [\n");
        out.push_str(&chunk.join(",\n"));
        let _ = writeln!(out, "\n] AS row {body};");
    }
}

/// A Cypher string literal.
fn string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// A relationship type, quoted so any SUMO relation name is valid.
fn rel_type(name: &str) -> String {
    format!("`{}`", name.replace('`', "``"))
}

#[cfg(test)]
mod tests {
    use sigmakee_rs_core::TranslationLayer;

    use super::*;
    use crate::Source;

    fn session(kif: &str) -> Session<TranslationLayer> {
        let mut s = Session::<TranslationLayer>::new("t".into());
        let errors = s.ingest(Source::Reader {
            name: "t.kif".into(),
            reader: Box::new(std::io::Cursor::new(kif.as_bytes().to_vec())),
        });
        assert!(errors.is_empty(), "{errors:?}");
        s
    }

    fn graph(kif: &str) -> (Graph, Neo4jStats) {
        Graph::build(session(kif).kb())
    }

    const BASE: &str = "
        (subclass Relation Entity)
        (subclass Predicate Relation)
        (subclass Function Relation)
        (subclass BinaryPredicate Predicate)
        (subclass UnaryFunction Function)
        (instance subclass BinaryPredicate)
        (instance instance BinaryPredicate)
        (instance parent BinaryPredicate)
        (domain parent 1 Organism)
        (subclass Organism Entity)
        (subclass Animal Organism)
        (instance Fido Animal)";

    #[test]
    fn binary_facts_become_relationships() {
        let (g, stats) = graph(BASE);
        assert!(g.edges["subclass"].contains(&("Animal".into(), "Organism".into())));
        assert!(g.edges["instance"].contains(&("Fido".into(), "Animal".into())));
        assert_eq!(stats.fact_edges, 11);
        assert_eq!(g.terms["Animal"].labels, vec!["Class"]);
        assert_eq!(g.terms["Fido"].labels, vec!["Individual"]);
        assert_eq!(g.terms["parent"].labels, vec!["Relation", "Predicate"]);
    }

    #[test]
    fn other_sentences_become_axiom_nodes() {
        let kif = format!(
            "{BASE}
            (=> (instance ?X Animal) (exists (?P) (parent ?X ?P)))
            (age Fido 3)"
        );
        let (g, stats) = graph(&kif);
        // `domain` is ternary, so it is an axiom too.
        assert_eq!(stats.axioms, 3);
        let rule = g
            .axioms
            .iter()
            .find(|a| !a.fact && a.kif.contains("=>"))
            .unwrap();
        assert_eq!(
            rule.terms,
            BTreeSet::from(["Animal", "instance", "parent"].map(String::from))
        );
        assert_eq!(rule.file.as_deref(), Some("t.kif"));
        assert_eq!(rule.line, Some(14));
        let age = g.axioms.iter().find(|a| a.kif.contains("age")).unwrap();
        let (g, _) = graph(
            "(=> (and (instance ?R Predicate) (?R @ROW)) (exists (?X) (inList ?X (ListFn @ROW))))",
        );
        assert_eq!(
            g.axioms[0].kif,
            "(=> (and (instance ?R Predicate) (?R @ROW)) (exists (?X) (inList ?X (ListFn @ROW))))"
        );
        assert!(age.fact);
        assert_eq!(age.terms, BTreeSet::from(["Fido", "age"].map(String::from)));
    }

    #[test]
    fn english_annotations_become_properties() {
        let kif = format!(
            "{BASE}
            (documentation Animal EnglishLanguage \"A living &%Organism
               that moves.\")
            (documentation Animal FrenchLanguage \"Un etre vivant.\")
            (termFormat EnglishLanguage Animal \"animal\")
            (termFormat EnglishLanguage Animal \"beast\")
            (format EnglishLanguage parent \"%2 is a parent of %1\")"
        );
        let (g, stats) = graph(&kif);
        let animal = &g.terms["Animal"];
        assert_eq!(
            animal.documentation.as_deref(),
            Some("A living Organism that moves.")
        );
        assert!(animal.label.is_some());
        assert_eq!(stats.annotations, 2);
        // French documentation, the second English label, and `format`.
        assert_eq!(stats.skipped, 3);
        assert_eq!(stats.axioms, 1);
    }

    #[test]
    fn counts_add_up() {
        let (g, stats) = graph(&format!(
            "{BASE} (=> (instance ?X Animal) (instance ?X Organism))"
        ));
        assert_eq!(
            stats.sentences,
            stats.fact_edges + stats.axioms + stats.annotations + stats.skipped
        );
        let in_axiom: usize = g.axioms.iter().map(|a| a.terms.len()).sum();
        assert_eq!(stats.relationships, stats.fact_edges + in_axiom);
        assert_eq!(stats.relationship_types, 2 + 1);
    }

    #[test]
    fn empty_kb_is_only_constraints() {
        let export =
            Session::<TranslationLayer>::new("t".into()).to_neo4j(&Neo4jOptions::default());
        assert_eq!(export.stats, Neo4jStats::default());
        assert!(!export.text.contains("UNWIND"));
        assert_eq!(export.text.matches("CREATE CONSTRAINT").count(), 2);
    }

    #[test]
    fn strings_are_escaped() {
        assert_eq!(string("a\"b\\c\nd"), "\"a\\\"b\\\\c\\nd\"");
        assert_eq!(string("\u{1}"), "\"\\u0001\"");
        assert_eq!(string("caf\u{e9}"), "\"caf\u{e9}\"");
        assert_eq!(rel_type("part`of"), "`part``of`");
    }

    #[test]
    fn script_creates_constraints_nodes_then_relationships() {
        let kif = "(subclass Animal Entity)
                   (instance Fido Animal)
                   (documentation Animal EnglishLanguage \"A 'living' thing.\")
                   (=> (instance ?X Animal) (instance ?X Entity))";
        let text = session(kif).to_neo4j(&Neo4jOptions::default()).text;
        let pos = |needle: &str| {
            text.find(needle)
                .unwrap_or_else(|| panic!("missing {needle:?} in\n{text}"))
        };
        assert!(pos("CREATE CONSTRAINT term_name") < pos("CREATE (t:Term"));
        assert!(pos("CREATE (t:Term") < pos("CREATE (a:Axiom:Rule)"));
        assert!(pos("CREATE (a:Axiom:Rule)") < pos("CREATE (a)-[:`subclass`]->(b)"));
        assert!(pos("CREATE (a)-[:`subclass`]->(b)") < pos("[:inAxiom]"));
        assert!(text.contains("url: \"https://sigma.ontologyportal.org"));
        assert!(
            text.contains("documentation: \"A 'living' thing.\""),
            "{text}"
        );
        assert!(text.contains("[\"Fido\", \"Animal\"]"));
        assert!(
            text.contains("[1, [\"Animal\", \"Entity\", \"instance\"]]"),
            "{text}"
        );
    }

    #[test]
    fn batches_split_rows() {
        let opts = Neo4jOptions {
            batch_size: 2,
            browse_url: None,
        };
        let text = session("(instance A C) (instance B C) (instance D C)")
            .to_neo4j(&opts)
            .text;
        assert_eq!(text.matches("CREATE (a)-[:`instance`]->(b);").count(), 2);
        assert!(!text.contains("url:"));
    }
}

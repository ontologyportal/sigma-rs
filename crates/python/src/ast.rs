//! Python views over the SDK's AST: [`PyNode`] and [`PySpan`].
//!
//! A node does not own its subtree.  It holds the shared root plus the path
//! from that root, so walking the tree (`elements`, `head`, `formula`) never
//! copies AST data.

use std::hash::{Hash, Hasher};
use std::sync::Arc;

use pyo3::prelude::*;
use pyo3::types::PyString;
use sigmakee_rs_sdk::{sentence_fingerprint, AstKif, AstNode, Role, Span};

use crate::types::to_py;

/// A source range: 1-based line/column, 0-based byte offsets, end exclusive.
#[pyclass(
    name = "Span",
    frozen,
    skip_from_py_object,
    eq,
    hash,
    module = "sigmakee"
)]
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct PySpan(Span);

impl From<&Span> for PySpan {
    fn from(span: &Span) -> Self {
        Self(span.clone())
    }
}

impl PySpan {
    fn slice_bytes(&self, text: &str) -> String {
        let bytes = text.as_bytes();
        let end = self.0.end_offset.min(bytes.len());
        let start = self.0.offset.min(end);
        String::from_utf8_lossy(&bytes[start..end]).into_owned()
    }
}

#[pymethods]
impl PySpan {
    #[getter]
    fn file(&self) -> &str {
        &self.0.file
    }
    #[getter]
    fn line(&self) -> u32 {
        self.0.line
    }
    #[getter]
    fn col(&self) -> u32 {
        self.0.col
    }
    #[getter]
    fn offset(&self) -> usize {
        self.0.offset
    }
    #[getter]
    fn end_line(&self) -> u32 {
        self.0.end_line
    }
    #[getter]
    fn end_col(&self) -> u32 {
        self.0.end_col
    }
    #[getter]
    fn end_offset(&self) -> usize {
        self.0.end_offset
    }

    /// The part of `text` this span covers.  Offsets are byte offsets, so
    /// this slices by bytes, not characters.
    fn slice(&self, text: &str) -> String {
        self.slice_bytes(text)
    }

    fn __repr__(&self) -> String {
        let s = &self.0;
        format!(
            "Span(file={:?}, line={}, col={}, end_line={}, end_col={}, offset={}, end_offset={})",
            s.file, s.line, s.col, s.end_line, s.end_col, s.offset, s.end_offset
        )
    }
}

/// One step from a node to a child: a list element, or the formula wrapped
/// by an annotated statement.
#[derive(Clone, Copy, Debug)]
enum Step {
    Element(usize),
    Formula,
}

/// A node of the parsed AST.
#[pyclass(
    name = "Node",
    frozen,
    skip_from_py_object,
    eq,
    hash,
    module = "sigmakee"
)]
#[derive(Clone, Debug)]
pub struct PyNode {
    root: Arc<AstNode>,
    path: Vec<Step>,
}

impl PyNode {
    pub(crate) fn from_ast(node: AstNode) -> Self {
        Self {
            root: Arc::new(node),
            path: Vec::new(),
        }
    }

    fn node(&self) -> &AstNode {
        let mut cur: &AstNode = &self.root;
        for step in &self.path {
            cur = match (cur, step) {
                (AstNode::List { elements, .. }, Step::Element(i)) => &elements[*i],
                (AstNode::Annotated { formula, .. }, Step::Formula) => formula,
                _ => unreachable!("node paths are only built from this tree"),
            };
        }
        cur
    }

    fn child(&self, step: Step) -> Self {
        let mut path = self.path.clone();
        path.push(step);
        Self {
            root: Arc::clone(&self.root),
            path,
        }
    }

    pub(crate) fn kind_name(&self) -> &'static str {
        match self.node() {
            AstNode::List { .. } => "list",
            AstNode::Symbol { .. } => "symbol",
            AstNode::Variable { .. } => "variable",
            AstNode::RowVariable { .. } => "row_variable",
            AstNode::Str { .. } => "string",
            AstNode::Number { .. } => "number",
            AstNode::Operator { .. } => "operator",
            AstNode::Annotated { .. } => "annotated",
        }
    }

    /// Symbol and variable names; variables keep their `?` / `@` sigil.
    fn name_text(&self) -> Option<String> {
        match self.node() {
            AstNode::Symbol { name, .. } => Some(name.clone()),
            AstNode::Variable { name, .. } => Some(format!("?{name}")),
            AstNode::RowVariable { name, .. } => Some(format!("@{name}")),
            _ => None,
        }
    }

    /// String contents without the surrounding quotes, or the number's text.
    fn value_text(&self) -> Option<String> {
        match self.node() {
            AstNode::Str { value, .. } => Some(
                value
                    .strip_prefix('"')
                    .and_then(|v| v.strip_suffix('"'))
                    .unwrap_or(value)
                    .to_string(),
            ),
            AstNode::Number { value, .. } => Some(value.clone()),
            _ => None,
        }
    }

    fn elements_vec(&self) -> Vec<Self> {
        match self.node() {
            AstNode::List { elements, .. } => (0..elements.len())
                .map(|i| self.child(Step::Element(i)))
                .collect(),
            _ => Vec::new(),
        }
    }

    fn role_name(&self) -> Option<String> {
        match self.node() {
            AstNode::Annotated { role, .. } => Some(role_str(role)),
            _ => None,
        }
    }

    /// Structural hash of the formula (an annotated statement hashes as the
    /// formula it wraps; spans never contribute).
    pub(crate) fn fingerprint(&self) -> u64 {
        sentence_fingerprint(self.node().formula())
    }
}

fn role_str(role: &Role) -> String {
    match role {
        Role::Axiom => "axiom".into(),
        Role::Hypothesis => "hypothesis".into(),
        Role::Definition => "definition".into(),
        Role::Lemma => "lemma".into(),
        Role::Conjecture => "conjecture".into(),
        Role::NegatedConjecture => "negated_conjecture".into(),
        Role::Plain => "plain".into(),
        Role::Type => "type".into(),
        Role::Other(s) => s.clone(),
    }
}

/// Parse a number literal's text to the narrowest Python-friendly form.
#[derive(Debug, PartialEq)]
enum Num {
    Int(i128),
    Float(f64),
}

fn parse_number(text: &str) -> Option<Num> {
    text.parse::<i128>()
        .map(Num::Int)
        .or_else(|_| text.parse::<f64>().map(Num::Float))
        .ok()
}

impl PartialEq for PyNode {
    fn eq(&self, other: &Self) -> bool {
        self.fingerprint() == other.fingerprint()
    }
}

impl Eq for PyNode {}

impl Hash for PyNode {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.fingerprint().hash(state);
    }
}

#[pymethods]
impl PyNode {
    /// One of `list`, `symbol`, `variable`, `row_variable`, `string`,
    /// `number`, `operator`, `annotated`.
    #[getter]
    fn kind(&self) -> &'static str {
        self.kind_name()
    }

    /// Symbol, variable (`?X`) or row variable (`@R`) name; `None` otherwise.
    #[getter]
    fn name(&self) -> Option<String> {
        self.name_text()
    }

    /// A string literal's contents (unquoted) or a number literal's text.
    #[getter]
    fn value(&self) -> Option<String> {
        self.value_text()
    }

    /// A number literal as `int` or `float`; `None` for other nodes.
    #[getter]
    fn number<'py>(&self, py: Python<'py>) -> PyResult<Option<Bound<'py, PyAny>>> {
        let AstNode::Number { value, .. } = self.node() else {
            return Ok(None);
        };
        Ok(match parse_number(value) {
            Some(Num::Int(i)) => Some(i.into_pyobject(py)?.into_any()),
            Some(Num::Float(f)) => Some(f.into_pyobject(py)?.into_any()),
            None => None,
        })
    }

    /// The operator keyword (`and`, `=>`, `forall`, ...) of an operator node.
    #[getter]
    fn op(&self) -> Option<&'static str> {
        match self.node() {
            AstNode::Operator { op, .. } => Some(op.name()),
            _ => None,
        }
    }

    /// The children of a list node; empty for every other kind.
    #[getter]
    fn elements(&self) -> Vec<Self> {
        self.elements_vec()
    }

    /// The first element of a non-empty list.
    #[getter]
    fn head(&self) -> Option<Self> {
        match self.node() {
            AstNode::List { elements, .. } if !elements.is_empty() => {
                Some(self.child(Step::Element(0)))
            }
            _ => None,
        }
    }

    /// The statement role of an annotated node (`axiom`, `conjecture`, ...).
    #[getter]
    fn role(&self) -> Option<String> {
        self.role_name()
    }

    /// The statement name of an annotated node.
    #[getter]
    fn label(&self) -> Option<String> {
        match self.node() {
            AstNode::Annotated { name, .. } => name.clone(),
            _ => None,
        }
    }

    /// Provenance of an annotated node as plain data, or `None`.
    #[getter]
    fn source<'py>(&self, py: Python<'py>) -> PyResult<Option<Bound<'py, PyAny>>> {
        match self.node() {
            AstNode::Annotated {
                source: Some(source),
                ..
            } => Ok(Some(to_py(py, source)?)),
            _ => Ok(None),
        }
    }

    /// The formula wrapped by an annotated node.
    #[getter]
    fn formula(&self) -> Option<Self> {
        match self.node() {
            AstNode::Annotated { .. } => Some(self.child(Step::Formula)),
            _ => None,
        }
    }

    #[getter]
    fn span(&self) -> PySpan {
        PySpan::from(self.node().span())
    }

    /// Render back to single-line KIF.
    pub(crate) fn to_kif(&self) -> String {
        self.node().flat()
    }

    /// Render as indented KIF in the SUMO layout.
    #[pyo3(signature = (indent=0))]
    fn pretty(&self, indent: usize) -> String {
        self.node().format_plain(indent)
    }

    /// The whole subtree as plain dicts and lists (serde's externally tagged
    /// form, e.g. `{"List": {"elements": [...], "span": {...}}}`).
    fn to_dict<'py>(&self, py: Python<'py>) -> PyResult<Bound<'py, PyAny>> {
        to_py(py, self.node())
    }

    fn __str__(&self) -> String {
        self.to_kif()
    }

    fn __repr__(&self) -> String {
        const MAX: usize = 60;
        let kif = self.to_kif();
        let shown = if kif.chars().count() > MAX {
            let cut: String = kif.chars().take(MAX).collect();
            format!("{cut}...")
        } else {
            kif
        };
        format!("Node(kind={:?}, kif={:?})", self.kind_name(), shown)
    }

    #[classattr]
    fn __match_args__(py: Python<'_>) -> PyResult<Bound<'_, pyo3::types::PyTuple>> {
        pyo3::types::PyTuple::new(py, [PyString::new(py, "kind")])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use sigmakee_rs_sdk::{parse_document, Parser};
    use std::collections::hash_map::DefaultHasher;

    fn hash_of(node: &PyNode) -> u64 {
        let mut h = DefaultHasher::new();
        node.hash(&mut h);
        h.finish()
    }

    fn parse_one(kif: &str) -> PyNode {
        let doc = parse_document("t.kif", kif, Parser::Kif { options: None });
        assert!(!doc.has_errors(), "fixture must parse: {kif}");
        let node = doc.ast[0].as_stmt().expect("statement").clone();
        PyNode::from_ast(node)
    }

    #[test]
    fn list_kinds_and_children() {
        let n = parse_one("(subclass Human Animal)");
        assert_eq!(n.kind_name(), "list");
        let kids = n.elements_vec();
        assert_eq!(kids.len(), 3);
        assert_eq!(kids[0].name_text().as_deref(), Some("subclass"));
        assert_eq!(kids[2].kind_name(), "symbol");
    }

    #[test]
    fn variables_keep_their_sigil() {
        let n = parse_one("(instance ?X Human)");
        let kids = n.elements_vec();
        assert_eq!(kids[1].kind_name(), "variable");
        assert_eq!(kids[1].name_text().as_deref(), Some("?X"));

        let row = parse_one("(f @ROW)");
        assert_eq!(row.elements_vec()[1].name_text().as_deref(), Some("@ROW"));
    }

    #[test]
    fn operators_and_nesting() {
        let n = parse_one("(=> (p ?X) (q ?X))");
        let head = n.elements_vec().remove(0);
        assert_eq!(head.kind_name(), "operator");
        assert_eq!(n.elements_vec()[1].elements_vec().len(), 2);
    }

    #[test]
    fn strings_are_unquoted_and_numbers_keep_text() {
        let n = parse_one("(documentation Human EnglishLanguage \"A human.\")");
        let kids = n.elements_vec();
        assert_eq!(kids[3].kind_name(), "string");
        assert_eq!(kids[3].value_text().as_deref(), Some("A human."));
        assert!(kids[3].to_kif().contains("\"A human.\""));

        let num = parse_one("(age Bob 1.50)");
        assert_eq!(num.elements_vec()[2].value_text().as_deref(), Some("1.50"));
    }

    #[test]
    fn number_parsing() {
        assert_eq!(parse_number("30"), Some(Num::Int(30)));
        assert_eq!(parse_number("-4"), Some(Num::Int(-4)));
        assert_eq!(parse_number("1.5"), Some(Num::Float(1.5)));
        assert_eq!(parse_number("1e3"), Some(Num::Float(1000.0)));
        assert_eq!(parse_number("abc"), None);
    }

    #[test]
    fn leaf_nodes_have_no_children() {
        let n = parse_one("(f a)");
        let leaf = n.elements_vec().remove(1);
        assert!(leaf.elements_vec().is_empty());
        assert_eq!(leaf.role_name(), None);
    }

    #[test]
    fn spans_point_at_source() {
        let n = parse_one("(subclass Human Animal)");
        let span = PySpan::from(n.node().span());
        assert_eq!(
            span.slice_bytes("(subclass Human Animal)"),
            "(subclass Human Animal)"
        );
        let kid = n.elements_vec().remove(1);
        let kspan = PySpan::from(kid.node().span());
        assert_eq!(kspan.slice_bytes("(subclass Human Animal)"), "Human");
    }

    #[test]
    fn span_slice_is_byte_based_and_clamped() {
        let s = PySpan(Span {
            file: "f".into(),
            line: 1,
            col: 1,
            offset: 2,
            end_line: 1,
            end_col: 9,
            end_offset: 100,
        });
        assert_eq!(s.slice_bytes("abcd"), "cd");
    }

    #[test]
    fn equality_ignores_spans() {
        let a = parse_one("(subclass Human Animal)");
        let b = parse_one("\n\n   (subclass   Human   Animal)");
        let c = parse_one("(subclass Human Mammal)");
        assert_eq!(a, b);
        assert_ne!(a, c);
        assert_eq!(hash_of(&a), hash_of(&b));
    }

    #[test]
    fn child_paths_share_the_root() {
        let n = parse_one("(a (b c))");
        let inner = n.elements_vec().remove(1);
        let c = inner.elements_vec().remove(1);
        assert!(Arc::ptr_eq(&n.root, &c.root));
        assert_eq!(c.name_text().as_deref(), Some("c"));
    }

    #[test]
    fn annotated_nodes_expose_role_and_formula() {
        let doc = parse_document("t.tq", "(query (subclass Human Animal))", Parser::Tq);
        let node = doc
            .ast
            .iter()
            .find_map(|i| i.as_stmt())
            .expect("a statement")
            .clone();
        let n = PyNode::from_ast(node);
        assert_eq!(n.kind_name(), "annotated");
        assert_eq!(n.role_name().as_deref(), Some("conjecture"));
        assert_eq!(n.node().formula().flat(), "(subclass Human Animal)");
        // Annotated statements hash as their formula, not by panicking.
        let _ = n.fingerprint();
    }

    #[test]
    fn role_names() {
        assert_eq!(role_str(&Role::NegatedConjecture), "negated_conjecture");
        assert_eq!(role_str(&Role::Other("assumption".into())), "assumption");
    }
}

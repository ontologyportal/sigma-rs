//! Standalone parsing: pure functions over text, no knowledge base.
//!
//! Mirrors `sigmakee_rs_sdk::parse_document` and friends.  Findings (parse
//! errors) ride in the returned document; `strict=True` turns them into a
//! [`ParseError`](crate::types::ParseError) instead.

use pyo3::prelude::*;
use pyo3::types::PyList;
use sigmakee_rs_sdk::{
    format_document, parse_document, parse_test_content, parse_tptp_test_content, CommentBlock,
    DocItem, KifParseOptions, MetaNode, ParsedDocument, Parser, TestCaseView, TptpParseOptions,
};

use crate::ast::{PyNode, PySpan};
use crate::types::{to_py, ParseError, PyDiagnostic, SigmaError};

const DEFAULT_SOURCE: &str = "<string>";

/// A consolidated block of `;` comments (lexical trivia, never in the AST).
#[pyclass(name = "Comment", frozen, skip_from_py_object, module = "sigmakee")]
#[derive(Clone, Debug)]
pub struct PyComment {
    #[pyo3(get)]
    text: String,
    #[pyo3(get)]
    span: PySpan,
}

impl From<&CommentBlock> for PyComment {
    fn from(c: &CommentBlock) -> Self {
        Self {
            text: c.text.clone(),
            span: PySpan::from(&c.span),
        }
    }
}

#[pymethods]
impl PyComment {
    fn __repr__(&self) -> String {
        format!("Comment(text={:?})", self.text)
    }
}

/// A non-logical document directive (`.tq` harness keywords and TPTP header
/// pragmas): a head keyword plus its parsed, uninterpreted operands.
#[pyclass(name = "Meta", frozen, skip_from_py_object, module = "sigmakee")]
#[derive(Clone, Debug)]
pub struct PyMeta {
    #[pyo3(get)]
    key: String,
    #[pyo3(get)]
    args: Vec<PyNode>,
    #[pyo3(get)]
    span: PySpan,
}

impl From<&MetaNode> for PyMeta {
    fn from(m: &MetaNode) -> Self {
        Self {
            key: m.key.clone(),
            args: m.args.iter().cloned().map(PyNode::from_ast).collect(),
            span: PySpan::from(&m.span),
        }
    }
}

#[pymethods]
impl PyMeta {
    fn __repr__(&self) -> String {
        let args: Vec<String> = self.args.iter().map(PyNode::to_kif).collect();
        format!("Meta(key={:?}, args={:?})", self.key, args)
    }
}

/// The result of parsing one document.
#[pyclass(name = "ParsedDocument", frozen, module = "sigmakee")]
#[derive(Debug)]
pub struct PyParsedDocument {
    #[pyo3(get)]
    source: String,
    text: String,
    #[pyo3(get)]
    statements: Vec<PyNode>,
    #[pyo3(get)]
    meta: Vec<PyMeta>,
    #[pyo3(get)]
    comments: Vec<PyComment>,
    #[pyo3(get)]
    errors: Vec<PyDiagnostic>,
    #[pyo3(get)]
    root_hashes: Vec<u64>,
}

impl PyParsedDocument {
    fn from_parsed(doc: ParsedDocument) -> Self {
        let errors = doc.diagnostics().iter().map(PyDiagnostic::from).collect();
        let comments = doc.comments.iter().map(PyComment::from).collect();
        let mut statements = Vec::new();
        let mut meta = Vec::new();
        for item in &doc.ast {
            match item {
                DocItem::Stmt(node) => statements.push(PyNode::from_ast(node.clone())),
                DocItem::Meta(m) => meta.push(PyMeta::from(m)),
            }
        }
        Self {
            source: doc.source,
            text: doc.text.to_string(),
            statements,
            meta,
            comments,
            errors,
            root_hashes: doc.root_hashes,
        }
    }
}

#[pymethods]
impl PyParsedDocument {
    /// The original source text.
    #[getter]
    fn text(&self) -> &str {
        &self.text
    }

    #[getter]
    fn has_errors(&self) -> bool {
        !self.errors.is_empty()
    }

    fn __repr__(&self) -> String {
        format!(
            "ParsedDocument(source={:?}, statements={}, errors={})",
            self.source,
            self.statements.len(),
            self.errors.len()
        )
    }
}

fn parser_for(dialect: &str, skip_comments: bool) -> PyResult<Parser> {
    match dialect {
        "kif" => Ok(Parser::Kif {
            options: Some(KifParseOptions { skip_comments }),
        }),
        "tptp" => Ok(Parser::Tptp {
            options: skip_comments.then(|| TptpParseOptions {
                skip_comments,
                ..TptpParseOptions::default()
            }),
        }),
        "tq" => Ok(Parser::Tq),
        other => Err(pyo3::exceptions::PyValueError::new_err(format!(
            "unknown dialect {other:?} (expected \"kif\", \"tptp\" or \"tq\")"
        ))),
    }
}

/// The dialect a file name implies: `.tq` test files, TPTP problems and
/// axiom files, otherwise KIF.
fn infer_dialect(path: &str) -> &'static str {
    let lower = path.to_ascii_lowercase();
    if lower.ends_with(".tq") {
        "tq"
    } else if [".p", ".tptp", ".ax"].iter().any(|e| lower.ends_with(e)) {
        "tptp"
    } else {
        "kif"
    }
}

fn strict_error(py: Python<'_>, errors: &[PyDiagnostic]) -> PyErr {
    let message = errors
        .iter()
        .map(PyDiagnostic::summary)
        .collect::<Vec<_>>()
        .join("\n");
    let err = ParseError::new_err(message);
    if let Ok(list) = PyList::new(py, errors.iter().cloned()) {
        // Best effort: the message already carries every finding.
        let _ = err.value(py).setattr("diagnostics", list);
    }
    err
}

fn parse_with(
    py: Python<'_>,
    text: &str,
    file: &str,
    dialect: &str,
    skip_comments: bool,
    strict: bool,
) -> PyResult<PyParsedDocument> {
    let parser = parser_for(dialect, skip_comments)?;
    let doc = py.detach(|| PyParsedDocument::from_parsed(parse_document(file, text, parser)));
    if strict && doc.has_errors() {
        return Err(strict_error(py, &doc.errors));
    }
    Ok(doc)
}

/// Parse `text` into a document.  `dialect` is `"kif"`, `"tptp"` or `"tq"`.
/// Parse errors are returned in `.errors` unless `strict` is set.
#[pyfunction]
#[pyo3(signature = (text, file=DEFAULT_SOURCE, dialect="kif", skip_comments=false, strict=false))]
pub fn parse(
    py: Python<'_>,
    text: &str,
    file: &str,
    dialect: &str,
    skip_comments: bool,
    strict: bool,
) -> PyResult<PyParsedDocument> {
    parse_with(py, text, file, dialect, skip_comments, strict)
}

/// Read and parse a file; the path is the source tag.  The dialect is
/// inferred from the extension unless given.
#[pyfunction]
#[pyo3(signature = (path, dialect=None, skip_comments=false, strict=false))]
pub fn parse_file(
    py: Python<'_>,
    path: std::path::PathBuf,
    dialect: Option<&str>,
    skip_comments: bool,
    strict: bool,
) -> PyResult<PyParsedDocument> {
    let tag = path.to_string_lossy().into_owned();
    let text = std::fs::read_to_string(&path)?;
    let dialect = dialect.unwrap_or_else(|| infer_dialect(&tag));
    parse_with(py, &text, &tag, dialect, skip_comments, strict)
}

/// Reformat KIF source with canonical layout, keeping comments.  Raises
/// `ParseError` when the text has parse errors.
#[pyfunction]
#[pyo3(signature = (text, file=DEFAULT_SOURCE))]
pub fn format_kif(py: Python<'_>, text: &str, file: &str) -> PyResult<String> {
    let (formatted, errors) = py.detach(|| {
        let doc = parse_document(file, text, Parser::Kif { options: None });
        let errors: Vec<PyDiagnostic> = doc.diagnostics().iter().map(PyDiagnostic::from).collect();
        (format_document(&doc), errors)
    });
    formatted.ok_or_else(|| strict_error(py, &errors))
}

/// Structural 64-bit hash of a node (an annotated statement hashes as its
/// formula).  Spans never contribute.
#[pyfunction]
pub fn fingerprint(node: &PyNode) -> u64 {
    node.fingerprint()
}

/// Parse a `.kif.tq` test file into a dict.  Raises `SigmaError` on
/// malformed input.
#[pyfunction]
pub fn parse_test<'py>(py: Python<'py>, name: &str, text: &str) -> PyResult<Bound<'py, PyAny>> {
    let case = parse_test_content(text, name).map_err(|d| SigmaError::new_err(d.to_string()))?;
    to_py(py, &TestCaseView::from(&case))
}

/// Parse a TPTP problem as a test file into a dict.  `remap` decodes
/// SUMO-mangled symbol names back to their SUMO names.
#[pyfunction]
#[pyo3(signature = (name, text, remap=false))]
pub fn parse_tptp_test<'py>(
    py: Python<'py>,
    name: &str,
    text: &str,
    remap: bool,
) -> PyResult<Bound<'py, PyAny>> {
    let case = parse_tptp_test_content(text, name, remap)
        .map_err(|d| SigmaError::new_err(d.to_string()))?;
    to_py(py, &TestCaseView::from(&case))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn build(text: &str, dialect: &str, skip_comments: bool) -> PyParsedDocument {
        let parser = parser_for(dialect, skip_comments).expect("known dialect");
        PyParsedDocument::from_parsed(parse_document("t", text, parser))
    }

    #[test]
    fn parses_statements_and_hashes() {
        let doc = build("(subclass Human Animal)\n(instance Rex Dog)", "kif", false);
        assert_eq!(doc.statements.len(), 2);
        assert_eq!(doc.root_hashes.len(), 2);
        assert!(!doc.has_errors());
        assert_eq!(doc.source, "t");
    }

    #[test]
    fn recovers_around_unbalanced_input() {
        let doc = build("(subclass Human Animal)\n(subclass Human", "kif", false);
        assert_eq!(doc.statements.len(), 1);
        assert!(doc.has_errors());
        assert_eq!(doc.errors[0].code, "kif/unbalanced-parens");
    }

    #[test]
    fn empty_input_is_an_empty_document() {
        let doc = build("", "kif", false);
        assert!(doc.statements.is_empty() && !doc.has_errors());
    }

    #[test]
    fn comments_are_a_side_list() {
        let doc = build("; hello\n(subclass A B)", "kif", false);
        assert_eq!(doc.comments.len(), 1);
        assert_eq!(doc.comments[0].text, "hello");
        assert_eq!(doc.statements.len(), 1);
        assert!(build("; hello\n(subclass A B)", "kif", true)
            .comments
            .is_empty());
    }

    #[test]
    fn tq_documents_carry_meta_and_annotated_statements() {
        let doc = build("(note \"n\")\n(query (p a))\n(answer yes)", "tq", false);
        assert!(!doc.has_errors(), "{:?}", doc.errors);
        assert!(doc.meta.iter().any(|m| m.key == "note"));
        assert!(doc.statements.iter().any(|s| s.kind_name() == "annotated"));
    }

    #[test]
    fn unknown_dialect_is_rejected() {
        assert!(parser_for("owl", false).is_err());
    }

    #[test]
    fn dialect_inference_from_extension() {
        assert_eq!(infer_dialect("Merge.kif"), "kif");
        assert_eq!(infer_dialect("x.kif.tq"), "tq");
        assert_eq!(infer_dialect("prob.P"), "tptp");
        assert_eq!(infer_dialect("axioms.ax"), "tptp");
        assert_eq!(infer_dialect("noext"), "kif");
    }
}

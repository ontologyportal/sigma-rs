//! Shared glue for the Python boundary: exceptions, the serde bridge, and
//! the diagnostic class.
//!
//! The DTO shapes live in the SDK as view types
//! (`sigmakee_rs_sdk::session::views`); this module only carries the
//! `pythonize` conversion helper and the Python-facing diagnostic.

use pyo3::create_exception;
use pyo3::exceptions::PyException;
use pyo3::prelude::*;
use sigmakee_rs_sdk::{Diagnostic, DiagnosticView};

create_exception!(
    sigmakee,
    SigmaError,
    PyException,
    "Base class for sigmakee errors."
);
create_exception!(
    sigmakee,
    ParseError,
    SigmaError,
    "Raised by strict parsing; `.diagnostics` holds the findings."
);

/// Serialize any view or AST struct into plain Python objects (dicts, lists,
/// strings, numbers).
pub(crate) fn to_py<'py, T: serde::Serialize>(
    py: Python<'py>,
    value: &T,
) -> PyResult<Bound<'py, PyAny>> {
    pythonize::pythonize(py, value).map_err(|e| SigmaError::new_err(e.to_string()))
}

/// A parse or validation finding with its source location (1-based line and
/// column, end exclusive).
#[pyclass(name = "Diagnostic", frozen, skip_from_py_object, module = "sigmakee")]
#[derive(Clone, Debug)]
pub struct PyDiagnostic {
    #[pyo3(get)]
    severity: String,
    #[pyo3(get)]
    kind: String,
    #[pyo3(get)]
    pub(crate) code: String,
    #[pyo3(get)]
    message: String,
    #[pyo3(get)]
    file: String,
    #[pyo3(get)]
    line: u32,
    #[pyo3(get)]
    col: u32,
    #[pyo3(get)]
    end_line: u32,
    #[pyo3(get)]
    end_col: u32,
}

impl From<DiagnosticView> for PyDiagnostic {
    fn from(v: DiagnosticView) -> Self {
        Self {
            severity: v.severity,
            kind: v.kind,
            code: v.code,
            message: v.message,
            file: v.file,
            line: v.line,
            col: v.col,
            end_line: v.end_line,
            end_col: v.end_col,
        }
    }
}

impl From<&Diagnostic> for PyDiagnostic {
    fn from(d: &Diagnostic) -> Self {
        DiagnosticView::from(d).into()
    }
}

impl PyDiagnostic {
    pub(crate) fn summary(&self) -> String {
        format!(
            "{}:{}:{}: {}: {}",
            self.file, self.line, self.col, self.severity, self.message
        )
    }
}

#[pymethods]
impl PyDiagnostic {
    fn __str__(&self) -> String {
        self.summary()
    }

    fn __repr__(&self) -> String {
        format!(
            "Diagnostic(severity={:?}, code={:?}, message={:?}, file={:?}, line={}, col={})",
            self.severity, self.code, self.message, self.file, self.line, self.col
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view() -> DiagnosticView {
        DiagnosticView {
            severity: "error".into(),
            kind: "parse".into(),
            code: "unbalanced-parens".into(),
            message: "unbalanced parentheses".into(),
            file: "a.kif".into(),
            line: 3,
            col: 1,
            end_line: 3,
            end_col: 5,
        }
    }

    #[test]
    fn diagnostic_summary_is_compiler_style() {
        let d = PyDiagnostic::from(view());
        assert_eq!(d.summary(), "a.kif:3:1: error: unbalanced parentheses");
    }

    #[test]
    fn diagnostic_preserves_location() {
        let d = PyDiagnostic::from(view());
        assert_eq!((d.line, d.col, d.end_line, d.end_col), (3, 1, 3, 5));
        assert_eq!(d.code, "unbalanced-parens");
    }
}

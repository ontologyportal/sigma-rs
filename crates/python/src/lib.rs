//! Python bindings for sigmakee-rs.
//!
//! The extension is imported as `sigmakee._native`; the pure-Python package
//! in `python/sigmakee/` re-exports it.  Like `crates/wasm`, this crate is a
//! thin binding layer: the SDK owns the behavior and the view types, and
//! nothing here reaches into the prover internals.

use pyo3::prelude::*;

mod ast;
mod parse;
mod types;

#[pymodule]
fn _native(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add("__version__", env!("CARGO_PKG_VERSION"))?;

    m.add_class::<ast::PyNode>()?;
    m.add_class::<ast::PySpan>()?;
    m.add_class::<types::PyDiagnostic>()?;
    m.add_class::<parse::PyParsedDocument>()?;
    m.add_class::<parse::PyComment>()?;
    m.add_class::<parse::PyMeta>()?;

    m.add("SigmaError", m.py().get_type::<types::SigmaError>())?;
    m.add("ParseError", m.py().get_type::<types::ParseError>())?;

    m.add_function(wrap_pyfunction!(parse::parse, m)?)?;
    m.add_function(wrap_pyfunction!(parse::parse_file, m)?)?;
    m.add_function(wrap_pyfunction!(parse::format_kif, m)?)?;
    m.add_function(wrap_pyfunction!(parse::fingerprint, m)?)?;
    m.add_function(wrap_pyfunction!(parse::parse_test, m)?)?;
    m.add_function(wrap_pyfunction!(parse::parse_tptp_test, m)?)?;
    Ok(())
}

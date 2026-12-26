//! Pure-Rust intermediate representation for theorem-prover problems.
//!
//! This module defines [`Term`], [`Formula`], [`Sort`], [`Function`], [`Predicate`],
//! and [`Problem`] as plain Rust data structures with no dependency on any C++ prover
//! library.  It is the canonical representation for:
//!
//! - Serialising problems to TPTP (via [`Formula::to_tptp`], [`Problem::to_tptp`]).
//! - Parsing TPTP text back into structured IR (via [`parse_tptp`]).
//! - Passing problems to the embedded Vampire backend (via `crate::prover::vampire::lower`).
//! - Consumers that construct problems without solving them.
//!
//! The IR is intentionally minimal: it models the logical structure of a TPTP
//! problem and nothing else.  Proof-search options and C-ABI types stay out of
//! this module.

pub mod clause;
pub mod formula;
pub mod ho;
pub mod problem;
pub mod symbol;
pub mod term;
pub(crate) mod tptp_emit;
#[cfg(feature = "external-prover")]
pub mod tptp_parse;

pub use formula::Formula;

/// A fully assembled problem in either representation, as handed to a
/// [`ProverRunner`](crate::prover::ProverRunner): first-order (`Problem`,
/// FOF or TFF) or higher-order (`HoProblem`, THF).  The text runners
/// serialise whichever it is through the shared assembler; the embedded
/// backend lowers each into the solver's native structures.
#[cfg(feature = "external-prover")]
#[derive(Debug, Clone)]
pub enum ProblemIr {
    Fo(Box<Problem>),
    Ho(Box<HoProblem>),
}

#[cfg(feature = "external-prover")]
impl ProblemIr {
    /// Number of axioms in the problem, whichever representation.
    pub fn axiom_count(&self) -> usize {
        match self {
            ProblemIr::Fo(p) => p.axioms().len(),
            ProblemIr::Ho(p) => p.axioms().len(),
        }
    }

    /// Whether the problem has a conjecture, whichever representation.
    pub fn has_conjecture(&self) -> bool {
        match self {
            ProblemIr::Fo(p) => p.conjecture_ref().is_some(),
            ProblemIr::Ho(p) => p.conjecture_ref().is_some(),
        }
    }
}
pub use symbol::{Function, Interp, Predicate, Sort};
pub use term::{Term, VarId};
// `Clause`/`Literal`/`LitKind` are the native TPTP IR clause types.
#[allow(unused_imports)]
pub use clause::{Clause, LitKind, Literal as IrLiteral};
#[cfg(feature = "external-prover")]
pub use ho::HoProblem;
#[cfg(any(feature = "modal", feature = "integrated-prover"))]
pub use ho::WORLD_SORT;
pub use ho::{HoSort, ThfConst, ThfExpr};
pub use problem::{LogicMode, Problem};
#[cfg(feature = "external-prover")]
pub use tptp_parse::{ParseError as TptpParseError, TptpParser};

/// Parse a TPTP string into an [`Problem`].
///
/// This is the primary entry point for the TPTP→IR parser.  Handles both
/// FOF and TFF dialects.  Returns an error if the input is syntactically
/// invalid.
#[cfg(feature = "external-prover")]
pub fn parse_tptp(input: &str) -> Result<Problem, TptpParseError> {
    TptpParser::parse(input)
}

#[cfg(all(test, feature = "external-prover"))]
mod tests {
    use super::*;

    #[test]
    fn has_conjecture_reports_either_representation() {
        let mut ho = HoProblem::new();
        assert!(!ProblemIr::Ho(Box::new(ho.clone())).has_conjecture());
        ho.conjecture(ThfExpr::Const("s__q".into()));
        assert!(ProblemIr::Ho(Box::new(ho)).has_conjecture());
        assert!(!ProblemIr::Fo(Box::new(Problem::default())).has_conjecture());
    }
}

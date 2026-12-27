// crates/core/src/prover/proof/mod.rs
//
// Proof representation, emission, and parsing — the backend-agnostic proof
// vocabulary shared by the native (`saturate`) and external (subprocess)
// provers.  Submodules:
//
//   * `model` — the proof step types (`KifProofStep`, `IrProofStep`) and the
//     `kb_<sid>` source-name decoder;
//   * `emit`  — TPTP-formula → KIF/AST conversion and dialect emission
//     (`formula_to_ast`/`formula_to_kif`, `proof_to_ast`/`emit_proof`,
//     `proof_steps_to_kif`);
//   * `tstp`  — TSTP transcript parsing + SUO-KIF binding extraction, consumed
//     by the subprocess backends (previously `prover::tptp_proof`).
//   * `thf`   — THF proof steps rewritten as first-order TFF where they are
//     first-order, so a THF refutation gets a SUO-KIF proof view;
//   * `graphviz` — `render_graphviz`, proof → Graphviz DOT digraph.
//
// Everything is re-exported flat at `crate::prover::proof::*`, so the module
// split is internal — callers' existing `crate::prover::proof::{…}` paths are
// unchanged.

mod emit;
mod graphviz;
mod model;
// TSTP transcript parsing pulls in `regex` — a hard dependency (compiles on
// every target including wasm32): consumed by the subprocess backends and
// by `prover::vampire_proof`, which the browser bridge shares.
#[cfg(feature = "external-prover")]
pub(crate) mod tstp;
// THF proof steps, read back into the first-order form `tstp` consumes.
#[cfg(feature = "external-prover")]
pub(crate) mod thf;

pub use model::{IrProofStep, KifProofStep};
// Only `tstp::proof_steps_to_ir` (ask-only: needs `IrProofStep`) consumes
// this re-export; `emit.rs` imports `parse_kb_axiom_name` from `model`
// directly.
pub use emit::{emit_proof, formula_to_ast, formula_to_kif, proof_steps_to_kif, proof_to_ast};
pub use graphviz::render_graphviz;
#[cfg(feature = "external-prover")]
pub(crate) use model::parse_kb_axiom_name;

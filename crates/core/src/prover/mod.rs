//! Prover subsystem: the external provers (and their backends) and the native
//! prover (`saturate`).

#[cfg(any(feature = "external-prover", feature = "native-prover"))]
use crate::layer::TopLayer;
#[cfg(any(feature = "external-prover", feature = "native-prover"))]
use crate::SineParams;

// The external (subprocess) prover spawns `vampire`/`E` — `std::process`
// doesn't exist on wasm32, so the whole module (CLI construction, spawning,
// `ProverRunner` impls) is gated on `ask`. The native saturation prover
// (`saturate`) shares none of it. TSTP/SZS transcript *parsing* (regex over
// an already-captured string, no process spawning) is NOT gated the same
// way — see `proof::tstp` / `vampire_proof` below.
#[cfg(feature = "external-prover")]
pub mod external;
#[cfg(feature = "native-prover")]
pub mod saturate;

pub mod result;

pub mod proof;
// Backend-agnostic TSTP transcript parsing (regex over an already-captured
// string) — no subprocess spawning, so unlike `external` this compiles on
// every target including wasm32. Ungated: consumed by the `ask`-gated
// subprocess backends AND by the wasm-safe `vampire_proof` wrapper below.
#[cfg(feature = "external-prover")]
pub(crate) use proof::tstp as tptp_proof;
// Pure SZS/TSTP parsing for a captured Vampire transcript — status
// classification + proof-step extraction, no subprocess spawning. See the
// module doc for how this relates to `external`'s `ask`-gated
// `VampireRunner`.
#[cfg(feature = "external-prover")]
pub mod vampire_proof;

pub(crate) mod scale;

/// Marks intentionally-parked items — written for a planned prover
/// capability but not wired into the live search yet — so they compile
/// warning-free while staying grep-able. Unwrapping an item is the
/// signal that it went live.
#[cfg(any(feature = "native-prover", feature = "ask"))]
macro_rules! parked {
    ($($item:item)*) => { $(#[allow(dead_code)] $item)* };
}
#[cfg(any(feature = "native-prover", feature = "ask"))]
pub(crate) use parked;

#[cfg(feature = "external-prover")]
pub use external::backends::{Prover, ProverMode, ProverOpts, ProverRunner};
#[cfg(feature = "external-prover")]
pub use external::{ExternalOpts, ExternalProverLayer};
pub use result::*;
#[cfg(feature = "native-prover")]
pub use saturate::ProverLayer;

/// A [`TopLayer`] that can discharge a proof obligation — the single seam
/// behind `KnowledgeBase::ask` that unifies the native (`ProverLayer`) and
/// external (`ExternalProverLayer`) backends.
///
/// The shared, backend-agnostic autoscaling loop lives here as the default
/// [`prove`](ProvingLayer::prove) method (it drives [`crate::prover::scale::drive`]
/// over [`prove_once`](ProvingLayer::prove_once)).  Each backend supplies only:
///
///  * [`prepare`](ProvingLayer::prepare) — turn the conjecture AST into the
///    form its engine consumes (native: detached atoms; external: store-interned
///    query sids + a rollback guard), once per ask;
///  * [`prove_once`](ProvingLayer::prove_once) — one select → build → run at a
///    fixed budget + time slice;
///  * [`check_consistency`](ProvingLayer::check_consistency).
///
/// The whole trait is `&self`: every backend's mutation goes through interior
/// mutability, so `prove` is read-only at the `&self` level and one loaded KB
/// can be shared across threads. [`ProveCtx`](crate::ProveCtx) carries the
/// progress/log sink.
#[cfg(any(feature = "external-prover", feature = "native-prover"))]
#[allow(dead_code)]
pub trait ProvingLayer: TopLayer {
    /// Backend-specific prover options (native: `NativeOpts`; external:
    /// `ProverOpts`).
    type Opts: Default + Clone + CommonProverOpts;

    /// One-time warm-up run at the top of [`prove`](ProvingLayer::prove)
    /// (rewrite pass, predicate-variable schema detection).  Idempotent.
    /// Default no-op (the native layer needs none).
    fn warm_up(&self) {}

    /// A short label for the engine behind this layer (`"native"`,
    /// `"vampire"`, `"eprover"`, ...), recorded on the contradictions it
    /// finds.  Default: the native saturation prover.
    fn backend_name(&self) -> &'static str {
        "native"
    }

    /// Intern the normalized conjecture where this backend's engine resolves it
    /// — native into its prover-local atom table, external into the shared
    /// store under a query tag — returning the conjecture roots as
    /// `(sentence, content-hash id)`.  The only per-backend step of
    /// [`prepare`](ProvingLayer::prepare).
    fn intern_conjecture(
        &self,
        asts: &[crate::AstNode],
    ) -> Vec<(std::sync::Arc<crate::types::Sentence>, crate::SentenceId)>;

    /// Normalize the conjecture, collect its SInE seed, and intern it (via
    /// [`intern_conjecture`](ProvingLayer::intern_conjecture)).  Shared across
    /// backends; runs once per ask.  `Err` short-circuits the whole proof
    /// (e.g. a parse error / empty query) with the carried result.
    fn prepare(
        &self,
        conjecture: Vec<crate::AstNode>,
    ) -> Result<Conjecture, Box<result::ProverResult>> {
        let (normalized, norm_dropped) = Conjecture::normalize(conjecture);
        let seed_syms = Conjecture::seed(&normalized);
        let sents = self.intern_conjecture(&normalized);
        if sents.is_empty() {
            return Err(Box::new(result::ProverResult {
                status: ProverStatus::Unknown,
                raw_output: "No query sentence parsed".into(),
                ..Default::default()
            }));
        }
        // Intern/build failures surface as a shortfall (`intern_conjecture`
        // yields at most one entry per normalized ast, skipping failures).
        let dropped = norm_dropped + normalized.len().saturating_sub(sents.len());
        Ok(Conjecture {
            sents,
            seed_syms,
            dropped,
        })
    }

    /// Undo anything [`prepare`](ProvingLayer::prepare) staged, after the proof
    /// completes.  Default no-op (the native layer interns into its atom table
    /// — nothing in the shared store to undo); the external layer truncates the
    /// conjecture's query tag here.
    fn cleanup(&self, _conj: Conjecture) {}

    /// One fixed-selection attempt at `params` (its `auto_budget` is the
    /// budget) with a `slice`-second per-run timeout (`0` = unbounded).
    /// The cross-iteration inputs (session, TPTP mode) live on `opts`.  Returns
    /// the result and the raw SInE selection size.
    fn prove_once(
        &self,
        conj: &Conjecture,
        params: SineParams,
        slice: u32,
        opts: &Self::Opts,
        ctx: &crate::ProveCtx,
    ) -> (result::ProverResult, usize);

    /// Adjust a result's termination reason before the planner classifies it.
    /// Identity by default; the native layer maps step-exhaustion `GaveUp`.
    fn remap(_status: ProverStatus, term: Option<TerminationReason>) -> Option<TerminationReason> {
        term
    }

    /// Hook for a backend-specific STRATEGY schedule in place of the plain
    /// budget-autoscaling loop (see [`crate::prover::scale::drive_portfolio`]).
    /// Default: `None` (no portfolio) — [`prove`](Self::prove) falls through
    /// to its ordinary single-shot / `drive` behavior, so every backend
    /// without an override (the external/`ExternalProverLayer` path, and the
    /// native path outside the TPTP regime) is completely unaffected. The
    /// native backend overrides this to race
    /// [`Strategy::tptp_lanes`](crate::prover::saturate::strategy::Strategy::tptp_lanes)
    /// when `opts` is configured for a standalone TPTP problem
    /// (`full_saturation` — see `set_tptp_problem`) and
    /// `SIGMA_NO_PORTFOLIO` isn't set.  Only called when
    /// `opts.selection().autoscaling()` is true (same gate as the plain
    /// autoscale loop).
    fn try_portfolio(
        &self,
        _prepared: &Conjecture,
        _total_timeout: u32,
        _opts: &Self::Opts,
        _ctx: &crate::ProveCtx,
    ) -> Option<result::ProverResult> {
        None
    }

    /// Prove `conjecture` under `opts`.  Backend-agnostic: warm up, prepare
    /// once, then run either a single shot (fixed scope / `--no-autoscale`),
    /// a backend's strategy-schedule portfolio ([`try_portfolio`](Self::try_portfolio),
    /// when it opts in), or the shared prover-feedback autoscaling loop.  The
    /// selection seed and total budget come off `opts` via
    /// [`CommonProverOpts`].  **Not meant to be overridden** — backends hook
    /// in via `try_portfolio` instead.
    fn prove(
        &self,
        conjecture: Vec<crate::AstNode>,
        opts: &Self::Opts,
        ctx: &crate::ProveCtx,
    ) -> result::ProverResult {
        self.warm_up();
        let prepared = match self.prepare(conjecture) {
            Ok(p) => p,
            Err(r) => return *r,
        };
        let selection = opts.selection();
        let total_timeout = opts.timeout().min(u64::from(u32::MAX)) as u32;
        let result = if !selection.autoscaling() {
            self.prove_once(&prepared, selection, total_timeout, opts, ctx)
                .0
        } else if let Some(r) = self.try_portfolio(&prepared, total_timeout, opts, ctx) {
            r
        } else {
            use crate::prover::scale::{
                adaptive_start_budget, drive, effective_max_time_runs, ScaleConfig,
            };
            use crate::syntactic::sine::{
                default_budget, scale_factor, scale_max_disproofs, scale_max_time_runs,
                scale_min_budget,
            };
            // A small indexed universe has no budget search worth running:
            // start the climb where it can be filled and give the one
            // attempt that matters the whole slice (see the helpers' docs).
            let total_axioms = self
                .semantic()
                .syntactic
                .sine_current(|idx| idx.axiom_count());
            let min_budget = scale_min_budget();
            let cfg = ScaleConfig {
                factor: scale_factor(),
                max_disproofs: scale_max_disproofs(),
                max_time_runs: effective_max_time_runs(
                    scale_max_time_runs(),
                    total_axioms,
                    min_budget,
                ),
                min_budget,
                total_timeout,
            };
            let requested = selection.auto_budget.unwrap_or_else(default_budget);
            let selection = SineParams {
                auto_budget: Some(adaptive_start_budget(requested, total_axioms, &cfg)),
                ..selection
            };
            drive(selection, cfg, Self::remap, |params, slice| {
                self.prove_once(&prepared, params, slice, opts, ctx)
            })
        };
        self.cleanup(prepared);
        result
    }

    /// Saturate the (selected) axiom base looking for a contradiction — no
    /// conjecture attached.  Selection / session come off `opts`.
    fn check_consistency(&self, opts: &Self::Opts, ctx: &crate::ProveCtx) -> result::ProverResult;

    /// Saturate the selected base (plus `opts`' session support) for up to
    /// `limit` distinct contradictions over `focus` (empty ⇒ whole base).
    /// Default: the single-shot [`check_consistency`](Self::check_consistency)
    /// (`focus`/`limit` ignored — the external backend has no enumerator yet);
    /// the native backend overrides with its enumerating driver.
    fn audit_consistency(
        &self,
        _focus: &[crate::SentenceId],
        opts: &Self::Opts,
        _limit: usize,
        ctx: &crate::ProveCtx,
    ) -> result::ProverResult {
        self.check_consistency(opts, ctx)
    }
}

/// The cross-backend knobs the autoscaling [`ProvingLayer::prove`] loop reads
/// off whichever concrete `Opts` it is handed.  Each prover layer's single
/// consolidated opts struct (`NativeOpts`, `ExternalOpts`) implements it.  The
/// per-backend `session` and TPTP-`mode` fields are read concretely inside each
/// engine's `prove_once`, so they stay off this shared accessor.
#[cfg(any(feature = "external-prover", feature = "native-prover"))]
pub trait CommonProverOpts {
    /// The SInE axiom-selection seed the autoscaling loop perturbs per slice.
    fn selection(&self) -> SineParams;
    /// Wall-clock budget in seconds (0 = unlimited).
    fn timeout(&self) -> u64;
    /// Override the wall-clock budget (seconds).  The test runner uses this to
    /// stamp each case's `(time N)` directive onto the opts when the caller
    /// hasn't pinned an explicit `--timeout`.
    fn set_timeout(&mut self, secs: u64);
    /// Scope the prover to `session`'s overlay (its assertions ride in as
    /// force-included hypotheses).  `kb.ask` calls this so the engine reasons in
    /// the same session its conjecture's support was staged under.
    fn set_session(&mut self, session: Option<String>);
    /// The session whose assertions ride in as hypotheses, if any.
    fn session(&self) -> Option<&str>;
    /// Require at least this translation language for a TQ case. Native
    /// backends consume KIF directly and need no translation override.
    fn require_min_lang(&mut self, _minimum: crate::TptpLang) {}
    /// Require the modal (possible-worlds) THF translation for a TQ case
    /// (`(holUseModals true)`).  Native backends ignore it.
    fn require_modal(&mut self) {}
    /// Reconfigure for a standalone TPTP problem (`.p` / `.tptp`).  The native
    /// backend swaps in its complete-calculus, full-saturation strategy: the
    /// KIF path's set-of-support tiering is structurally unable to prove
    /// problems whose refutation needs axiom×axiom inference, and its
    /// incomplete equality calculus must not report saturation as a confident
    /// "no".  Default: no-op — the external backends already run complete
    /// calculi.
    fn set_tptp_problem(&mut self) {}
}

/// A parsed, normalized conjecture: the interned conjecture roots plus the SInE
/// seed symbols.  Produced once per ask by [`ProvingLayer::prepare`] and reused
/// across every autoscale iteration.
///
/// Backend-neutral: each backend's
/// [`intern_conjecture`](ProvingLayer::intern_conjecture) fills `sents` from
/// wherever its engine resolves the conjecture (native: the prover-local atom
/// table; external: the shared store).  The `SentenceId`s are content hashes,
/// so the same conjecture yields the same ids in either store.
#[cfg(any(feature = "external-prover", feature = "native-prover"))]
pub struct Conjecture {
    /// The conjecture root sentences: `(sentence, content-hash id)`.
    pub sents: Vec<(std::sync::Arc<crate::types::Sentence>, crate::SentenceId)>,
    /// The conjecture's concrete symbols — the SInE seed for `select_axioms`.
    pub seed_syms: std::collections::HashSet<crate::SymbolId>,
    /// How many conjecture input formulas were DROPPED on the way in — a
    /// normalization that yielded nothing for an ast, or an intern/build
    /// failure (`sents` shorter than the normalized list).  Nonzero poisons
    /// any confident Disproved/Satisfiable verdict (the refutation set is
    /// missing part of the goal); a Proved verdict stays sound.
    pub dropped: usize,
}

#[cfg(any(feature = "external-prover", feature = "native-prover"))]
impl Conjecture {
    /// Parse a query in `dialect` into the bare conjecture formulas a prover
    /// takes.  `Err` carries the `InputError` result for a malformed query,
    /// which must leave no residue (the parse never reached any store).
    pub(crate) fn parse(
        query: &str,
        dialect: crate::Parser,
    ) -> Result<Vec<crate::AstNode>, Box<result::ProverResult>> {
        // A query is never an axiom-library ingest, so a TPTP-framed query
        // must keep `conjecture`-role formulas
        let dialect = match dialect {
            crate::Parser::Tptp { options } => {
                let mut options = options.unwrap_or_default();
                options.keep_conjectures = true;
                crate::Parser::Tptp {
                    options: Some(options),
                }
            }
            other => other,
        };
        let doc = crate::parse_document("ask_query", query.to_string(), dialect);
        if doc.has_errors() {
            return Err(Box::new(result::ProverResult {
                status: ProverStatus::InputError,
                raw_output: format!(
                    "query parse error ({} diagnostic(s))",
                    doc.parse_errors.len()
                ),
                ..Default::default()
            }));
        }
        // `as_stmt()` keeps a TPTP `fof(name, role, formula)`'s `Annotated`
        // framing; the provers (like every KIF-parsed query, which never
        // carries that framing) want the bare formula.
        Ok(doc
            .ast
            .into_iter()
            .filter_map(|d| d.as_stmt().map(|n| n.formula().clone()))
            .collect())
    }

    /// Macro-expand + normalize the raw conjecture ASTs (preserving a leading
    /// `(forall …)` so the refutation negation skolemizes).  The second
    /// return counts input asts whose normalization yielded NOTHING — a
    /// silently dropped conjecture formula (feeds [`Conjecture::dropped`]).
    pub(crate) fn normalize(asts: Vec<crate::AstNode>) -> (Vec<crate::AstNode>, usize) {
        let mut out = Vec::with_capacity(asts.len());
        let mut dropped = 0usize;
        for n in asts {
            let before = out.len();
            for e in crate::parse::macros::expand_node_conjecture(n) {
                out.extend(crate::parse::macros::normalize_ast(&e));
            }
            if out.len() == before {
                dropped += 1;
            }
        }
        (out, dropped)
    }

    /// The conjecture's concrete symbols — its SInE seed.
    pub(crate) fn seed(
        normalized: &[crate::AstNode],
    ) -> std::collections::HashSet<crate::SymbolId> {
        let mut out = std::collections::HashSet::new();
        for n in normalized {
            collect_ast_symbols(n, &mut out);
        }
        out
    }
}

/// Collect every concrete symbol mentioned in `node` into `out` — the
/// conjecture's SInE seed.
#[cfg(any(feature = "external-prover", feature = "native-prover"))]
fn collect_ast_symbols(
    node: &crate::AstNode,
    out: &mut std::collections::HashSet<crate::SymbolId>,
) {
    use crate::parse::AstNode;
    match node {
        AstNode::Symbol { name, .. } => {
            out.insert(crate::types::Symbol::hash_name(name));
        }
        AstNode::List { elements, .. } => {
            for el in elements {
                collect_ast_symbols(el, out);
            }
        }
        _ => {}
    }
}

#[cfg(all(test, any(feature = "external-prover", feature = "native-prover")))]
mod tests {
    use super::{Conjecture, ProverStatus};
    use crate::Parser;

    #[test]
    fn parse_kif_query_yields_its_formulas() {
        let asts = Conjecture::parse("(subclass Dog Animal)", Parser::Kif { options: None })
            .expect("well-formed KIF");
        assert_eq!(asts.len(), 1);
    }

    #[test]
    fn parse_tptp_keeps_the_conjecture_and_strips_its_framing() {
        let tptp = Conjecture::parse(
            "fof(g, conjecture, subclass('Dog', 'Animal')).",
            Parser::Tptp { options: None },
        )
        .expect("well-formed TPTP");
        let kif = Conjecture::parse("(subclass Dog Animal)", Parser::Kif { options: None })
            .expect("well-formed KIF");
        assert_eq!(tptp.len(), 1, "the conjecture-role formula is kept");
        assert_eq!(
            tptp[0].fingerprint(),
            kif[0].fingerprint(),
            "a TPTP query reaches the prover as the same bare formula as KIF"
        );
    }

    #[test]
    fn parse_malformed_query_is_an_input_error() {
        let err = Conjecture::parse("(subclass Dog", Parser::Kif { options: None })
            .expect_err("unbalanced parens");
        assert_eq!(err.status, ProverStatus::InputError);
    }
}

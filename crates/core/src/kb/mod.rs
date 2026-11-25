//! `KnowledgeBase` -- the single public API type for sigmakee-rs-core.
//!
//! The modules in this folder are divided by which API they expose
//! (e.g. `semantics.rs` -> `../semantics/*`).

use crate::layer::{Layer, TopLayer};
use crate::semantics::SemanticLayer;
use crate::syntactic::SyntacticLayer;
#[cfg(feature = "external-prover")]
use crate::trans::HasTranslation;
use crate::trans::TranslationLayer;

#[macro_use]
pub mod progress;
#[cfg(feature = "native-prover")]
pub mod clausify;
pub mod dis;
#[cfg(feature = "native-prover")]
pub mod doxastic;
pub mod export;
#[cfg(any(feature = "external-prover", feature = "native-prover"))]
pub mod findings;
pub mod ingest;
pub mod man;
#[cfg(feature = "snapshot")]
pub mod persist;
#[cfg(any(feature = "external-prover", feature = "native-prover"))]
pub mod prove;
pub mod search;
pub mod semantics;
pub mod sine;
pub mod store;
// Pure prose/AST rendering (no subprocess or regex deps); `proof_prose` below
// consumes it to narrate proofs, which the native prover also produces.  Both
// need a prover backend present (they import `KifProofStep`), so
// they ride the same `any(ask, native-prover)` gate.
#[cfg(any(feature = "external-prover", feature = "native-prover"))]
pub(crate) mod natural_lang;
#[cfg(any(feature = "external-prover", feature = "native-prover"))]
pub(crate) mod proof_prose;

/// The base structure defining a knowledge base.
///
/// Generic over the top layer of the stack: `L` defaults to
/// [`TranslationLayer`] (the TPTP/Vampire pipeline); the native prover
/// instantiates `KnowledgeBase<ProverLayer>`. Layer-agnostic methods live in
/// `impl<L: TopLayer> KnowledgeBase<L>` blocks; pipeline-specific methods live
/// on the concrete instantiations.
pub struct KnowledgeBase<L = TranslationLayer> {
    /// Top of the layer chain. Owns the entire
    /// `SyntacticLayer` → `SemanticLayer` → `<top>` stack; callers reach the
    /// inner layers via [`Self::syntactic`] and [`Self::semantic`].
    pub(crate) layer: L,

    /// The attached record store. None = purely in-memory.
    #[cfg(any(feature = "persist", feature = "file-store", feature = "lsm-store"))]
    pub(in crate::kb) db: Option<crate::persist::Store>,

    /// Optional progress sink. When set, the KB's internal instrumentation
    /// emits `ProgressEvent`s through it, including phase-timing events
    /// (`PhaseStarted` / `PhaseFinished`).
    ///
    /// `None` by default; set via [`KnowledgeBase::set_progress_sink`].
    pub(in crate::kb) progress: Option<crate::progress::DynSink>,
}

impl<L: TopLayer + Layer> KnowledgeBase<L> {
    // -- Layer accessors -------------------------------------------------------

    /// Middle layer (semantic), for test suites.
    #[cfg(test)]
    pub(crate) fn semantic(&self) -> &SemanticLayer {
        self.layer.semantic()
    }

    /// Bottom layer (raw parse store).
    #[cfg(any(test, feature = "external-prover", feature = "native-prover"))]
    pub(crate) fn syntactic(&self) -> &SyntacticLayer {
        &self.layer.semantic().syntactic
    }

    /// Test-only alias of [`Self::syntactic`], kept for existing test suites.
    #[cfg(test)]
    pub(crate) fn store_for_testing(&self) -> &SyntacticLayer {
        self.syntactic()
    }

    /// The stack's shared cache/parallelism config. Public so embedders that
    /// spin up their own thread pool (wasm-bindgen-rayon on a threads-enabled
    /// wasm32 build) can call [`crate::cache::CacheConfig::set_max_threads`]
    /// with `navigator.hardwareConcurrency` — `std::thread::available_parallelism`,
    /// the non-wasm default, is unavailable there and falls back to `1`.
    pub fn cache_config(&self) -> &crate::cache::CacheConfig {
        self.layer.cache_config()
    }

    // -- Construction ----------------------------------------------------------

    /// Initializes the shared KB fields over an already-built top layer.
    /// Concrete constructors (`new`, `new_native`, `open`) delegate here.
    pub(in crate::kb) fn from_layer(layer: L) -> Self {
        Self {
            layer,
            #[cfg(any(feature = "persist", feature = "file-store", feature = "lsm-store"))]
            db: None,
            progress: None,
        }
    }
}

impl KnowledgeBase {
    /// Constructs a new KnowledgeBase over the translation (TPTP) stack.
    pub fn new() -> Self {
        Self::from_layer(TranslationLayer::new(SemanticLayer::new(
            SyntacticLayer::default(),
        )))
    }
}

impl Default for KnowledgeBase {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(feature = "native-prover")]
impl KnowledgeBase<crate::prover::ProverLayer> {
    /// Constructs a new KnowledgeBase over the native-prover stack:
    /// the same syntactic/semantic layers, topped by [`ProverLayer`]
    /// instead of the TPTP translation layer.
    ///
    /// [`ProverLayer`]: crate::saturate::ProverLayer
    pub fn new_native() -> Self {
        Self::from_layer(crate::prover::ProverLayer::new(SemanticLayer::new(
            SyntacticLayer::default(),
        )))
    }
}

#[cfg(feature = "native-prover")]
impl KnowledgeBase<crate::prover::ProverLayer<TranslationLayer>> {
    /// Constructs a new KnowledgeBase over the native-prover stack, with
    /// [`TranslationLayer`] as [`ProverLayer`]'s inner layer instead of a bare
    /// [`SemanticLayer`] — native proving AND `to_tptp`/TPTP export off one
    /// shared KB, since [`ProverLayer<S>`] forwards [`HasTranslation`] to any
    /// `S` that has it. Same syntactic/semantic layers underneath either way.
    ///
    /// [`ProverLayer`]: crate::saturate::ProverLayer
    /// [`ProverLayer<S>`]: crate::saturate::ProverLayer
    pub fn new_native_translating() -> Self {
        Self::from_layer(crate::prover::ProverLayer::new(TranslationLayer::new(
            SemanticLayer::new(SyntacticLayer::default()),
        )))
    }
}

#[cfg(feature = "external-prover")]
impl KnowledgeBase<crate::prover::ExternalProverLayer> {
    /// Constructs a new KnowledgeBase over the external-prover stack: the
    /// translation layer topped by an [`ExternalProverLayer`] driving `backend`.
    ///
    /// [`ExternalProverLayer`]: crate::prover::ExternalProverLayer
    pub fn new_external(backend: crate::prover::external::Prover) -> Self {
        Self::from_layer(crate::prover::ExternalProverLayer::new(
            backend,
            TranslationLayer::new(SemanticLayer::new(SyntacticLayer::default())),
        ))
    }
}

#[cfg(all(feature = "external-prover", feature = "native-prover"))]
impl
    KnowledgeBase<crate::prover::ExternalProverLayer<crate::prover::ProverLayer<TranslationLayer>>>
{
    /// Constructs a KnowledgeBase carrying BOTH provers over one store: the
    /// native saturation prover (with TPTP export, as in
    /// [`new_native_translating`](KnowledgeBase::new_native_translating))
    /// topped by an [`ExternalProverLayer`] driving `backend`.  [`ask`] runs
    /// the external backend; [`ask_query_dialect_native`] and the `*_with`
    /// entry points given [`native`] run the native one.
    ///
    /// [`ExternalProverLayer`]: crate::prover::ExternalProverLayer
    /// [`ask`]: KnowledgeBase::ask
    /// [`ask_query_dialect_native`]: KnowledgeBase::ask_query_dialect_native
    /// [`native`]: KnowledgeBase::native
    pub fn new_external_native(backend: crate::prover::external::Prover) -> Self {
        Self::from_layer(crate::prover::ExternalProverLayer::new(
            backend,
            crate::prover::ProverLayer::new(TranslationLayer::new(SemanticLayer::new(
                SyntacticLayer::default(),
            ))),
        ))
    }
}

#[cfg(feature = "external-prover")]
impl<T: HasTranslation + 'static> KnowledgeBase<crate::prover::ExternalProverLayer<T>> {
    /// Swaps the external prover backend (e.g. E or a custom Vampire path)
    /// without rebuilding the KB.
    pub fn set_prover(&mut self, backend: crate::prover::external::Prover) {
        self.layer.set_backend(backend);
    }
}

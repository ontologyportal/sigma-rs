//! `sigmakee-rs-sdk` — a programmatic Rust API over [`sigmakee_rs_core`].
//!
//! The SDK's single entry point is a [`Session`]: pick a [`Backend`] — the
//! native saturation prover, an external subprocess prover, or
//! translation-only — then ingest / assert / prove / test / translate /
//! validate against it.  No clap, no stdout, no exit codes: the SDK is meant to
//! be embedded inside larger applications (language servers, daemons, custom
//! CLIs, scripted pipelines, test harnesses).
//!
//! Inputs come from a [`Source`]: a local file or directory, an open reader
//! (e.g. stdin), or — behind the `http` / `git` features — a remote URL or
//! repository.  The parser is auto-detected from each file's name and content.
//!
//! ```no_run
//! use sigmakee_rs_sdk::{Session, Source};
//! # #[cfg(feature = "native-prover")] {
//! use sigmakee_rs_core::{NativeOpts, ProverLayer};
//!
//! let mut s = Session::<ProverLayer>::new("demo".into());        // native prover backend
//! let errs = s.ingest(Source::Local(vec!["Merge.kif".into()]));  // file or dir
//! assert!(errs.is_empty());
//! let r = s.ask("(instance Rex Animal)", Some(NativeOpts::default())).unwrap();
//! println!("{:?}", r.status);
//! # }
//! ```
//!
//! # I/O posture
//!
//! Operations return core types directly — proofs as `ProverResult`,
//! diagnostics as [`Diagnostic`], TPTP as `String`, test verdicts as
//! `TestCaseOutcome`.  *Findings* (parse errors, semantic warnings, prover
//! verdicts) ride in the returned value; only *infrastructural* failures
//! (unreadable file, parse failure, missing prover) surface as [`SdkError`].
//!
//! The SDK never opens a [`KnowledgeBase`] behind your back — `Session::new`
//! constructs an in-memory one, and `Session::open` attaches an LMDB-backed
//! store.  Inline KIF asserted via `Session::tell` / [`Session::ingest`] is
//! promoted to axiomatic status, matching the CLI.
//!
//! Symbol introspection is a session op too: [`Session::manpage`]
//! projects a [`ManPage`] with cross-references pre-resolved into typed
//! [`DocSpan`]s, so consumers never parse the `&%Symbol` marker syntax.
//!
//! # Progress events
//!
//! Install a sink with [`Session::set_progress_sink`]; both core and SDK
//! operations emit through it (HTTP fetches, load phases, prover spans).  See
//! the [`sigmakee_rs_core::progress`] module for the event taxonomy.
//!
//! # Feature flags
//!
//! | Flag | Default | Adds |
//! |---|---|---|
//! | `persist` | ✓ | LMDB-backed `Session::open` / `Session::load` |
//! | `external-prover` |   | the `Backend::External` selector over any `ProverRunner` (`Prover::Custom`); wasm-safe |
//! | `ask` | ✓ | `external-prover` plus the shipped subprocess runners (Vampire / E) |
//! | `native-prover` |   | the in-process `Backend::Native` saturation prover + the proving ops (`ask` / `tell` / `audit` / `test`) |
//! | `parallel` | ✓ | rayon-backed hot paths inside `sigmakee-rs-core` |
//! | `http` | ✓ | `Source::Http` remote fetch (native targets only) |
//! | `git` | ✓ | `Source::Git` sparse checkout (native targets only) |
//!
//! # See also
//!
//! - [`sigmakee_rs_core`] — the core knowledge-base library this SDK wraps.
//!   Public types ([`KnowledgeBase`], [`Diagnostic`], [`TptpLang`], [`ManPage`],
//!   [`ProgressSink`], …) are re-exported here for convenience.

// `http` (ureq, blocking sockets) and `git` (git2/libgit2 C bindings) cannot
// build on `wasm32`; refuse to compile rather than fail deep in a dependency.
#[cfg(all(feature = "http", target_arch = "wasm32"))]
compile_error!(
    "The 'http' feature (ureq) is not supported on wasm32 targets. \
     Browser wasm cannot do blocking HTTP — fetch in JS and ingest the bytes \
     via `Source::Reader`. Remove 'http' from the SDK features for wasm builds."
);
#[cfg(all(feature = "git", target_arch = "wasm32"))]
compile_error!(
    "The 'git' feature (git2/libgit2) is not supported on wasm32 targets. \
     Remove 'git' from the SDK features for wasm builds."
);

pub mod error;
pub mod freshness;
#[cfg(all(feature = "external-prover", feature = "native-prover"))]
pub mod frontend;
#[cfg(feature = "lexicon")]
pub mod lexicon;
#[cfg(feature = "lexicon")]
pub mod celt {
    //! Controlled English to SUO-KIF translation (`sigmakee_rs_core::celt`,
    //! re-exported in full).
    pub use sigmakee_rs_core::celt::*;
}
pub mod manager;
pub mod session;
pub mod source;

// -- Re-exports (crate root) -------------------------------------------------

pub use error::{SdkError, SdkResult};
pub use freshness::{
    check_freshness, check_git_freshness, check_git_tracked, check_local_freshness,
    snapshot_git_tracked, Freshness, FreshnessReport,
};
pub use session::man::{
    parse_doc_spans, view_from_manpage, DocBlock, DocSpan, ManPageView, ReferenceSet, SignatureView,
};
#[cfg(feature = "owl")]
pub use session::owl::{OwlExport, OwlOptions, OwlStats, OwlSyntax, DEFAULT_ONTOLOGY_IRI};
#[cfg(feature = "lsm-store")]
pub use sigmakee_rs_core::lsm;
pub use sigmakee_rs_core::{DynSink, LogLevel, ProgressEvent, ProgressSink};

// FFI-safe view projections (see `session::views`): boundary-safe serde
// structs a JS/RPC facade can serialize directly.
#[cfg(any(feature = "external-prover", feature = "native-prover"))]
pub use session::findings::{
    finding_key, parse_contradiction_report, parse_sids, AuditCulpritView, AuditFindingView,
    ImportOutcome, RejectedContradiction, ReportedContradiction,
};
pub use session::views::{
    man_kind_from_str, DiagnosticView, DocLangView, DocView, DomainView, EdgeView,
    HigherOrderCategoryView, KbStatsView, LangView, ManPageDetail, ManPageRefView,
    RankComponentView, ScratchValidationView, SearchHitView, SortView, TaxonomyView, TestCaseView,
};
#[cfg(any(feature = "external-prover", feature = "native-prover"))]
pub use session::views::{
    AskResultView, AuditFocusView, AuditResultView, AuditTarget, ContradictionView, ProofStepView,
};
#[cfg(feature = "lexicon")]
pub use session::views::{
    CappedView, WordNetAnchorView, WordNetDiagnosticsView, WordNetMappingCountsView,
    WordNetSenseFilter, WordNetSenseView, WordNetSynsetRowView, WordNetTaxonomyMismatchView,
    WordNetUnsynsetTermView,
};
#[cfg(any(feature = "external-prover", feature = "native-prover"))]
pub use sigmakee_rs_core::{AuditFinding, CitedAxiom, ImportRejection, ReportedStep};

#[cfg(feature = "native-prover")]
pub use session::{
    szs_status, ExpectedOutcome, OpenSession, SzsStatus, TestCaseOutcome, TestOutcome,
};
pub use session::{Backend, Session};
pub use source::Source;

pub use sigmakee_rs_core::{
    Diagnostic, DiagnosticSource, Instant, KnowledgeBase, ManKind, ManPage, ParentEdge,
    SemanticError, SentenceForm, SentenceId, SortSig, TptpLang, TptpOptions, ValidationTarget,
    DEFAULT_LANGUAGE, NATURAL_LANGUAGE_CLASS,
};

// Layer stack: the concrete top layers plus the traits downstream backend
// dispatch bounds on.
#[cfg(feature = "external-prover")]
pub use sigmakee_rs_core::ExternalProverLayer;
#[cfg(feature = "native-prover")]
pub use sigmakee_rs_core::ProverLayer;
#[cfg(any(feature = "external-prover", feature = "native-prover"))]
pub use sigmakee_rs_core::ProvingLayer;
pub use sigmakee_rs_core::{HasTranslation, TopLayer, TranslationLayer};

// Parsing / AST surface: document parsing, the KIF renderer, and the node types.
pub use sigmakee_rs_core::{
    is_tq_directive, parse_document, parse_test_content, parse_tptp_test_content, AstKif, AstNode,
    DocEntry, Parser, SourceFile, Span, TestCase,
};

// Editor-tooling surface: the retained parse (spans + per-document findings),
// the raw KIF tokenizer for syntax-highlighting-grade consumers (semantic
// tokens, completion contexts), and file provenance for hand-built
// `SourceFile`s.  Lets an editor front-end (e.g. sumo-lsp) build on the SDK
// alone, without a direct sigmakee-rs-core dependency.
pub use sigmakee_rs_core::{
    format_document, format_forms, tokenize_kif, CommentBlock, DocItem, FileOrigin,
    KifParseOptions, LocalProvenance, MetaNode, OpTok, ParsedDocument, Token, TokenKind,
    TptpParseOptions,
};

// Semantic Types
pub use sigmakee_rs_core::types::{
    ClassInference, RelationDomain, RelationRange, TaxDirection, TaxRelation,
};

// Diagnostics machinery beyond the `Diagnostic` type itself. Severity is now
// intrinsic to each `SemanticError` variant (`SemanticError::severity`) —
// there is no more process-global promotion state to re-export; a caller
// wanting `-Wall`-style promotion applies it as an explicit, stateless
// transform over the returned `Diagnostic`s (see `crates/cli`).
pub use sigmakee_rs_core::{DiagResult, IngestResult, Severity, ToDiagnostic};

// Proof-source indexing + search + shared prover opts.
#[cfg(feature = "native-prover")]
pub use sigmakee_rs_core::Strategy;
#[cfg(any(feature = "external-prover", feature = "native-prover"))]
pub use sigmakee_rs_core::{AuditBatch, AuditSample, CommonProverOpts, SampledAudit};
#[cfg(any(feature = "external-prover", feature = "native-prover"))]
pub use sigmakee_rs_core::{RenderReport, RenderStyle};
pub use sigmakee_rs_core::{
    SearchHit, SearchOpts, SearchSource, TaxConstraint, DEFAULT_CANDIDATE_LIMIT,
};

// The whole prover module (backends, runners, result types) for path-style
// access (`sigmakee_rs_sdk::prover::external::backends::…`).
#[cfg(any(feature = "external-prover", feature = "native-prover"))]
pub use sigmakee_rs_core::prover;

// The external-backend selector + the trait for plugging in a custom runner.
#[cfg(feature = "external-prover")]
pub use sigmakee_rs_core::prover::ProverOpts;
#[cfg(feature = "external-prover")]
pub use sigmakee_rs_core::prover::ProverRunner;
#[cfg(feature = "external-prover")]
pub use sigmakee_rs_core::Prover;
#[cfg(any(feature = "external-prover", feature = "native-prover"))]
pub use sigmakee_rs_core::ProverMode;
#[cfg(feature = "external-prover")]
pub use sigmakee_rs_core::{result_from_transcript, vampire_cli_args, ExternalOpts};

// Prover-facing types for the native-prover proving ops.
#[cfg(feature = "native-prover")]
pub use sigmakee_rs_core::{
    Binding, KifProofStep, MatchMode, MatchOpts, MatchPolarity, NativeOpts, ProverResult,
    ProverStatus, SineParams,
};

// Proof-emission dialect seam — lets callers (e.g. the `--proof tptp` CLI
// path) reconstruct a TPTP transcript from `proof_kif` when a backend has no
// verbatim prover transcript of its own (native `ProverLayer`, embedded FFI
// Vampire).
#[cfg(feature = "native-prover")]
pub use sigmakee_rs_core::prover::proof::emit_proof;
#[cfg(feature = "native-prover")]
pub use sigmakee_rs_core::prover::ProverTimings;
#[cfg(feature = "native-prover")]
pub use sigmakee_rs_core::render_graphviz;
#[cfg(feature = "native-prover")]
pub use sigmakee_rs_core::{tptp_highlight, ConvertedStmt, Emitter};

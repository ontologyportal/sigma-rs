//! The SDK's single entry point: a [`Session`] over a chosen [`Backend`].
//!
//! A `Session` owns one `KnowledgeBase` whose top layer is picked at
//! construction: the native saturation prover, an external subprocess prover
//! (Vampire/E or a custom [`ProverRunner`](sigmakee_rs_core::ProverRunner)), or
//! translation-only.  Every op dispatches on the layer; ops that don't apply to
//! the chosen backend (e.g. proving on [`Backend::TranslationOnly`]) return an
//! [`SdkError`](crate::SdkError) rather than silently no-op'ing.
//!
//! Ingestion accepts a local path or directory, an arbitrary reader (e.g.
//! stdin), or — behind the `http` / `git` features — a remote URL or
//! repository.  The parser is auto-detected from each file's name and content
//! ([`Parser::from_filename`](sigmakee_rs_core::Parser::from_filename) /
//! [`from_contents`](sigmakee_rs_core::Parser::from_contents)), and a parse
//! failure is a hard error.

mod ingest;
// WordNet lexicon installation, separate from KIF ingestion
#[cfg(feature = "lexicon")]
mod lexicon;
// Non-proving ops: validate / translate / load / open.
mod ops;
// Symbol introspection: `Session::manpage` + the `ManPageView` projection.
pub mod man;
// FFI-safe view projections of core results (diagnostics, search, man pages,
// stats, prover outcomes) for JS/RPC facades.
pub mod views;
// Recorded contradictions: audit-findings views and report import.
pub mod findings;
// Proving ops (`ask`/`tell`/`audit`/`test`) currently take `NativeOpts`, so the
// module is native-prover-specific (the external arm errors as "unwired").
#[cfg(feature = "native-prover")]
mod ask;

#[cfg(feature = "native-prover")]
pub use ask::{szs_status, ExpectedOutcome, OpenSession, SzsStatus, TestCaseOutcome, TestOutcome};

#[cfg(feature = "native-prover")]
use sigmakee_rs_core::ProverLayer;
use sigmakee_rs_core::TopLayer;
use sigmakee_rs_core::{DynSink, KnowledgeBase, TranslationLayer};
#[cfg(feature = "external-prover")]
use sigmakee_rs_core::{ExternalProverLayer, Prover};
use sigmakee_rs_core::{SystemTime, UNIX_EPOCH};

/// Which top layer (and prover) backs a [`Session`].
pub enum Backend {
    /// The native saturation prover (`KnowledgeBase<ProverLayer>`).
    #[cfg(feature = "native-prover")]
    Native,
    /// An external subprocess prover — built-in Vampire/E or, via the
    /// `Prover` selector, a custom [`ProverRunner`](sigmakee_rs_core::ProverRunner).
    #[cfg(feature = "external-prover")]
    External(Prover),
    /// Parsing / translation / validation only.  Proving ops error.
    TranslationOnly,
}

/// The unified, backend-agnostic entry point.  Construct with a [`Backend`],
/// then ingest / assert / prove / translate / validate against it.
pub struct Session<L: TopLayer> {
    kb: KnowledgeBase<L>,
    #[cfg_attr(
        not(any(
            feature = "external-prover",
            feature = "native-prover",
            feature = "snapshot"
        )),
        allow(dead_code)
    )]
    name: String,
    /// The WordNet lexicon, if loaded (see [`Session::load_lexicon`] /
    /// [`Session::set_lexicon`] in `session::lexicon`). `Arc`, not owned: a
    /// ~30 MB static sidecar shared cheaply across a [`fork`](Session::fork)
    /// or any other place a `Session` gets cloned/duplicated, and never
    /// mutated once loaded.
    #[cfg(feature = "lexicon")]
    lexicon: Option<std::sync::Arc<sigmakee_rs_core::lexicon::WordNet>>,
}

#[cfg(feature = "native-prover")]
impl Session<ProverLayer> {
    /// Open a new session of a KB using the native prover backend
    pub fn new(session: String) -> Self {
        Self {
            kb: KnowledgeBase::new_native(),
            name: session,
            #[cfg(feature = "lexicon")]
            lexicon: None,
        }
    }
}

#[cfg(feature = "external-prover")]
impl Session<ExternalProverLayer> {
    /// Open a new session of a KB using the external prover backend
    pub fn new(session: String, prover: Prover) -> Self {
        Self {
            kb: KnowledgeBase::new_external(prover),
            name: session,
            #[cfg(feature = "lexicon")]
            lexicon: None,
        }
    }
}

#[cfg(feature = "external-prover")]
impl<T: sigmakee_rs_core::HasTranslation + 'static> Session<ExternalProverLayer<T>> {
    /// Override the prover backend on an external session — e.g. after
    /// [`from_kb`](Session::from_kb) on an opened DB, whose layer carries the
    /// default runner.
    pub fn set_runner(&mut self, prover: Prover) {
        self.kb.set_prover(prover);
    }
}

#[cfg(all(feature = "external-prover", feature = "native-prover"))]
impl Session<ExternalProverLayer<ProverLayer<TranslationLayer>>> {
    /// Open a session carrying BOTH provers over one KB: `prover` (external)
    /// behind [`ask`](Session::ask) / [`ask_view`](Session::ask_view), the
    /// native saturation prover behind the `*_native` twins.
    pub fn new_with_native(session: String, prover: Prover) -> Self {
        Self {
            kb: KnowledgeBase::new_external_native(prover),
            name: session,
            #[cfg(feature = "lexicon")]
            lexicon: None,
        }
    }
}

impl Session<TranslationLayer> {
    /// Open a new session of a KB without a prover backend
    pub fn new(session: String) -> Self {
        Self {
            kb: KnowledgeBase::new(),
            name: session,
            #[cfg(feature = "lexicon")]
            lexicon: None,
        }
    }
}

impl<L: TopLayer> Session<L> {
    /// Install a progress sink to the current session. See [`DynSink`]
    /// for more information on progress sinks
    pub fn set_progress_sink(&mut self, sink: DynSink) -> &Self {
        self.kb.set_progress_sink(sink);
        self
    }

    pub(crate) fn sink(&self) -> Option<DynSink> {
        self.kb.progress_sink().cloned()
    }

    /// Borrow the underlying [`KnowledgeBase`] — e.g. for a consumer that
    /// renders proofs / man pages against the same loaded KB the session proved
    /// against.
    pub fn kb(&self) -> &KnowledgeBase<L> {
        &self.kb
    }

    /// Borrow the underlying [`KnowledgeBase`] — e.g. for a consumer that
    /// renders proofs / man pages against the same loaded KB the session proved
    /// against.
    pub fn kb_mut(&mut self) -> &mut KnowledgeBase<L> {
        &mut self.kb
    }

    /// Wrap an already-constructed [`KnowledgeBase`] in a session — e.g. one
    /// returned by [`KnowledgeBase::open`](sigmakee_rs_core::KnowledgeBase) on a
    /// persistent DB.  The layer-specific `Session::new` constructors build an
    /// *empty* KB; this is the generic "I already have a loaded KB" entry point.
    pub fn from_kb(kb: KnowledgeBase<L>, name: Option<String>) -> Self {
        let session_name = name.unwrap_or_else(|| Self::uuid());
        Self {
            kb,
            name: session_name,
            #[cfg(feature = "lexicon")]
            lexicon: None,
        }
    }

    /// Fork an independent, in-memory copy of this session for isolated work —
    /// e.g. running one test without its ingested axioms leaking into the next.
    ///
    /// Snapshots the KB's caches into memory and thaws them into a detached
    /// clone (see [`KnowledgeBase::snapshot_clone`]).  The fork keeps this
    /// session's name, progress sink, and — for an external backend — its
    /// configured prover, but carries no DB handle, so ingesting / promoting /
    /// proving on it leaves *this* session untouched.  Requires `snapshot`.
    #[cfg(feature = "snapshot")]
    pub fn fork(&self) -> crate::SdkResult<Self> {
        let kb = self.kb.snapshot_clone().map_err(crate::SdkError::from)?;
        Ok(Self {
            kb,
            name: self.name.clone(),
            #[cfg(feature = "lexicon")]
            lexicon: self.lexicon.clone(),
        })
    }

    fn uuid() -> String {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        format!("{nanos:x}")
    }
}

#[cfg(all(test, feature = "native-prover"))]
mod tests {
    use super::super::Source;
    use super::*;
    use sigmakee_rs_core::NativeOpts;

    static SESSION: &str = "test-session";

    fn reader(name: &str, kif: &str) -> Source {
        Source::Reader {
            name: name.into(),
            reader: Box::new(std::io::Cursor::new(Vec::from(kif))),
        }
    }
    fn fast() -> NativeOpts {
        NativeOpts {
            time_limit_secs: 10,
            ..Default::default()
        }
    }

    #[test]
    fn native_session_ingests_then_proves() {
        let mut s = Session::<ProverLayer>::new(SESSION.to_string());
        s.ingest(reader(
            "t.kif",
            "(subclass Dog Mammal) (subclass Mammal Animal) (instance Rex Dog)",
        ));
        let r = s.ask("(instance Rex Animal)", Some(fast())).unwrap();
        assert_eq!(
            r.status,
            sigmakee_rs_core::ProverStatus::Proved,
            "{}",
            r.raw_output
        );
    }

    #[test]
    fn doxastic_ask_closes_belief_context_and_stays_read_only() {
        let mut s = Session::<ProverLayer>::new(SESSION.to_string());
        s.ingest(reader(
            "dox.kif",
            "(instance believes PropositionalAttitude)\n\
             (domain believes 2 Formula)\n\
             (believes John (p a))\n\
             (believes John (=> (p a) (q a)))",
        ));
        // Full closure inside the context: modus ponens over the beliefs.
        let r = s.doxastic_ask("John", "(q a)", Some(fast())).unwrap();
        assert_eq!(
            r.status,
            sigmakee_rs_core::ProverStatus::Proved,
            "{}",
            r.raw_output
        );
        // Outer control: `(believes John (q a))` is NOT derivable outside
        // the projection — inner conclusions are never fed back.
        let outer = s.ask("(believes John (q a))", Some(fast())).unwrap();
        assert_ne!(
            outer.status,
            sigmakee_rs_core::ProverStatus::Proved,
            "guardrail: outer ask must stay unproven: {}",
            outer.raw_output
        );
        // Consistency surface.
        let c = s.doxastic_consistent("John", Some(fast())).unwrap();
        assert_eq!(
            c.status,
            sigmakee_rs_core::ProverStatus::Consistent,
            "{}",
            c.raw_output
        );
    }

    #[test]
    fn matching_axioms_returns_matching_axiom_ids() {
        use sigmakee_rs_core::{MatchMode, MatchOpts, MatchPolarity, SentenceId};
        let mut s = Session::<ProverLayer>::new(SESSION.to_string());
        s.ingest(reader(
            "m.kif",
            "(instance Rex Dog) (=> (instance ?X Dog) (instance ?X Animal)) (subclass Dog Mammal)",
        ));
        let kifs = |sids: Vec<SentenceId>| {
            let mut out: Vec<_> = sids
                .into_iter()
                .map(|sid| s.kb().sentence_kif_str(sid))
                .collect();
            out.sort();
            out
        };
        assert_eq!(
            kifs(s.matching_axioms("(instance ?Z Dog)", None).unwrap()),
            vec![
                "(=> (instance ?X Dog) (instance ?X Animal))",
                "(instance Rex Dog)"
            ]
        );
        let same = MatchOpts {
            mode: MatchMode::Instances,
            polarity: MatchPolarity::Same,
        };
        assert_eq!(
            kifs(s.matching_axioms("(instance ?Z Dog)", Some(same)).unwrap()),
            vec!["(instance Rex Dog)"]
        );
        assert!(s.matching_axioms("(instance ?Z", None).is_err());
    }

    #[test]
    fn tell_accumulates_hypotheses_then_ask() {
        // No base axioms — the chained hypotheses alone must discharge the goal.
        let mut s = Session::<ProverLayer>::new(SESSION.to_string());
        let r = s
            .tell("(=> (p ?x) (q ?x))")
            .unwrap()
            .tell("(p a)")
            .unwrap()
            .ask("(q a)", Some(fast()))
            .unwrap();
        assert_eq!(
            r.status,
            sigmakee_rs_core::ProverStatus::Proved,
            "{}",
            r.raw_output
        );
    }

    #[test]
    fn test_runs_a_tq_file() {
        let dir = std::env::temp_dir().join("sdk_session_tq");
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("t.kif.tq");
        std::fs::write(&p, "(subclass A B) (instance x A) (query (instance x B))").unwrap();
        let mut s = Session::<ProverLayer>::new(SESSION.to_string());
        let r = s.test(Source::Local(vec![p]), None).unwrap();
        assert_eq!(r.outcome, TestOutcome::Passed, "{}", r.result.raw_output);
    }

    #[test]
    fn test_reports_contradictory_axioms_when_the_proof_skips_the_conjecture() {
        let mut s = Session::<ProverLayer>::new(SESSION.to_string());
        let r = s
            .test(
                reader(
                    "contra.kif.tq",
                    "(instance x A) (not (instance x A)) (query (instance y B))",
                ),
                Some(fast()),
            )
            .unwrap();
        assert_eq!(
            r.outcome,
            TestOutcome::ContradictoryAxioms,
            "{:?}: {}",
            r.result.status,
            r.result.raw_output
        );
        assert_eq!(r.szs, SzsStatus::ContradictoryAxioms);
        assert_eq!(r.result.proof_uses_conjecture(), Some(false));
    }

    #[test]
    fn test_passes_a_proof_that_uses_the_conjecture() {
        let mut s = Session::<ProverLayer>::new(SESSION.to_string());
        let opts = NativeOpts {
            want_proof: true,
            ..fast()
        };
        let r = s
            .test(
                reader(
                    "uses.kif.tq",
                    "(subclass A B) (instance x A) (query (instance x B))",
                ),
                Some(opts),
            )
            .unwrap();
        assert_eq!(r.outcome, TestOutcome::Passed, "{}", r.result.raw_output);
        assert_eq!(r.szs, SzsStatus::Theorem);
        assert_eq!(r.result.proof_uses_conjecture(), Some(true));
    }

    #[test]
    fn test_passes_an_unsatisfiable_problem_without_a_conjecture() {
        let mut s = Session::<ProverLayer>::new(SESSION.to_string());
        let r = s
            .test(
                reader(
                    "unsat.p",
                    "% Status   : Unsatisfiable\n\
fof(h1, hypothesis, p(a)).\n\
fof(h2, hypothesis, ~p(a)).\n",
                ),
                Some(fast()),
            )
            .unwrap();
        assert_eq!(
            r.outcome,
            TestOutcome::Passed,
            "{:?}: {}",
            r.result.status,
            r.result.raw_output
        );
        assert_eq!(r.szs, SzsStatus::Unsatisfiable);
    }

    #[test]
    fn test_solves_tptp_problem_with_cross_file_include() {
        // A `.p` problem whose axioms live in a sibling `.ax`, pulled in by an
        // `include(...)` directive — exercises the cross-file handler end to end:
        // `Source::read` splices the include, `test` routes the TPTP problem
        // through `tptp::solve`, and the conjecture is proved from the included
        // theory.
        let dir = std::env::temp_dir().join("sdk_session_tptp_include");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("zoo.ax"),
            "\
fof(a1, axiom, ![X] : (dog(X) => mammal(X))).\n\
fof(a2, axiom, ![X] : (mammal(X) => animal(X))).\n\
fof(a3, axiom, dog(rex)).\n",
        )
        .unwrap();
        let prob = dir.join("zoo.p");
        std::fs::write(
            &prob,
            "\
include('zoo.ax').\n\
fof(goal, conjecture, animal(rex)).\n",
        )
        .unwrap();

        let mut s = Session::<ProverLayer>::new(SESSION.to_string());
        let r = s.test(Source::Local(vec![prob]), None).unwrap();
        assert_eq!(r.outcome, TestOutcome::Passed, "{}", r.result.raw_output);
    }

    // End-to-end of the `run_test` machinery: fork the master, run a
    // self-contained TPTP problem on the fork (its `axiom`-role statements are
    // background → ingested + bulk-promoted → the conjecture proves), and
    // confirm none of that leaked back into the master.
    #[test]
    #[cfg(feature = "snapshot")]
    fn fork_runs_a_tptp_test_in_isolation() {
        let master = Session::<ProverLayer>::new("master".to_string());

        let mut fork = master.fork().expect("fork the master");
        let problem = "\
fof(a1, axiom, ![X] : (dog(X) => mammal(X))).\n\
fof(a2, axiom, ![X] : (mammal(X) => animal(X))).\n\
fof(a3, axiom, dog(rex)).\n\
fof(goal, conjecture, animal(rex)).\n";
        let r = fork
            .test(reader("zoo.p", problem), Some(fast()))
            .expect("test ran");
        assert_eq!(
            r.outcome,
            TestOutcome::Passed,
            "fork proves animal(rex) from its promoted background: {}",
            r.result.raw_output
        );

        // Isolation: the fork's promoted axioms never reached the master.
        let m = master.ask("(animal rex)", Some(fast())).expect("ask ran");
        assert_ne!(
            m.status,
            sigmakee_rs_core::ProverStatus::Proved,
            "master must not see the fork's axioms; got {:?}",
            m.status
        );
    }

    #[test]
    fn parser_autodetect_picks_tptp_by_extension() {
        // A `.p` source routes through the TPTP parser (KIF would reject `fof`).
        let mut s = Session::<ProverLayer>::new(SESSION.to_string());
        s.ingest(reader("p.p", "fof(a, axiom, mammal(rex))."));
    }

    #[test]
    fn undetectable_source_is_an_error() {
        let mut s = Session::<ProverLayer>::new(SESSION.to_string());
        // No extension, no `(`/`fof(` head → detection fails → hard error.
        assert!(s
            .ingest(reader("noext", "just some prose"))
            .iter()
            .any(|e| e.is_err()));
    }

    #[test]
    fn check_consistency_passes_a_clean_kb() {
        let mut s = Session::<ProverLayer>::new(SESSION.to_string());
        s.ingest(reader(
            "c.kif",
            "(instance Rex Dog)\n(=> (instance ?X Dog) (barks ?X))",
        ));
        let r = s.check_consistency(fast()).unwrap();
        assert_eq!(
            r.status,
            sigmakee_rs_core::ProverStatus::Consistent,
            "{}",
            r.raw_output
        );
    }

    #[test]
    fn check_consistency_flags_a_contradiction() {
        let mut s = Session::<ProverLayer>::new(SESSION.to_string());
        s.ingest(reader("c.kif", "(barks Rex)\n(not (barks Rex))"));
        let r = s.check_consistency(fast()).unwrap();
        assert_eq!(
            r.status,
            sigmakee_rs_core::ProverStatus::Inconsistent,
            "{}",
            r.raw_output
        );
    }

    #[test]
    fn audit_enumerates_contradictions() {
        let mut s = Session::<ProverLayer>::new(SESSION.to_string());
        s.ingest(reader("c.kif", "(barks Rex)\n(not (barks Rex))"));
        let r = s.audit(fast(), 4).unwrap();
        assert_eq!(
            r.status,
            sigmakee_rs_core::ProverStatus::Inconsistent,
            "{}",
            r.raw_output
        );
    }

    #[test]
    fn sampled_audit_view_reports_per_subproblem_outcomes() {
        use crate::session::views::{AuditStopReason, AuditTarget};
        let mut s = Session::<ProverLayer>::new(SESSION.to_string());
        s.ingest(reader(
            "c.kif",
            "(p a)\n(p b)\n(=> (p ?X) (q ?X))\n(=> (q ?X) (r ?X))\n\
                 (=> (r ?X) (s ?X))\n(=> (s ?X) (t ?X))",
        ));
        let whole = |batch| sigmakee_rs_core::AuditSample {
            seed: 3,
            step: 0,
            count: 100,
            batch,
            limit: 5,
        };
        let capped = NativeOpts {
            max_steps: 1,
            time_limit_secs: 0,
            forward_close: false,
            ..Default::default()
        };
        let v = s.audit_view(capped, whole(100), AuditTarget::Sweep(None));
        assert_eq!(v.status, "Unknown", "{}", v.raw_output);
        assert_eq!(v.batches.len(), 1);
        assert_eq!(
            v.batches[0].stop_reason,
            Some(AuditStopReason::StepLimit),
            "{}",
            v.raw_output
        );

        let default_cap = NativeOpts {
            time_limit_secs: 10,
            forward_close: false,
            ..Default::default()
        };
        let v = s.audit_view(default_cap, whole(1), AuditTarget::Sweep(None));
        assert_eq!(
            v.status, "Unknown",
            "a sampled audit never claims Consistent"
        );
        assert_eq!(v.seed, 3);
        assert_eq!(v.total, 6);
        assert_eq!(v.next_step, 6);
        assert_eq!(v.batches.len(), 6);
        for b in &v.batches {
            assert_eq!(b.status, "Consistent", "{}", v.raw_output);
            assert_eq!(b.stop_reason, None);
            assert_eq!(b.focus.len(), 1);
            assert_eq!(b.focus[0].file.as_deref(), Some("c.kif"));
        }
    }

    #[test]
    fn focused_audit_view_checks_only_the_given_sentence() {
        use crate::session::views::{AuditFocusView, AuditTarget};
        let text = "(p a)\n(barks Rex)\n(not (barks Rex))\n";
        let mut s = Session::<ProverLayer>::new(SESSION.to_string());
        s.ingest(reader("c.kif", text));
        let offset = text.find("(not").unwrap() + 2;
        let sid = s
            .kb()
            .sentence_at("c.kif", offset)
            .expect("sentence at offset");
        assert!(AuditFocusView::of(s.kb(), sid).kif.contains("barks"));

        let sample = sigmakee_rs_core::AuditSample {
            seed: 0,
            step: 0,
            count: 1,
            batch: 1,
            limit: 5,
        };
        let opts = NativeOpts {
            time_limit_secs: 10,
            ..Default::default()
        };
        let v = s.audit_view(opts, sample, AuditTarget::Sentences(&[sid]));
        assert_eq!(v.status, "Inconsistent", "{}", v.raw_output);
        assert_eq!(v.total, 1);
        assert_eq!(v.batches.len(), 1);
        assert_eq!(v.batches[0].focus[0].line, Some(3));

        assert!(s.kb().sentence_at("c.kif", text.len() + 10).is_none());
        let empty = s.audit_view(NativeOpts::default(), sample, AuditTarget::Sentences(&[]));
        assert!(empty.batches.is_empty());
        assert_eq!(empty.total, 0);
    }

    #[test]
    fn validate_formula_on_native_session_flags_parse_error() {
        let mut s = Session::<ProverLayer>::new(SESSION.to_string());
        let diags = s.validate_formula("(broken (").unwrap();
        assert!(!diags.is_empty());
    }

    #[test]
    fn tell_then_ask_is_disproved_without_the_hypothesis() {
        // Guards the session-scoping fix: the goal must NOT prove when the
        // enabling hypothesis was never told.
        let mut s = Session::<ProverLayer>::new(SESSION.to_string());
        let r = s.tell("(p a)").unwrap().ask("(q a)", Some(fast())).unwrap();
        assert_ne!(
            r.status,
            sigmakee_rs_core::ProverStatus::Proved,
            "{}",
            r.raw_output
        );
    }
}

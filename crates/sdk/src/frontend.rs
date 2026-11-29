//! Settings and requests of the interactive front-ends over a [`Session`]:
//! the browser binding (`crates/wasm`) and the desktop app
//! (`crates/desktop`).
//!
//! Both front-ends drive the same layer stack ([`FrontendStack`]) with the
//! same UI input -- the Ask/Tell settings form, audit and recheck requests,
//! controlled-English options -- so the resolution of that input into
//! engine calls lives here once, and each front-end only adds its own
//! transport (JS values or JSON) and its own external-prover runner.

use std::sync::atomic::AtomicBool;
use std::sync::Arc;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use sigmakee_rs_core::{
    AuditSample, ExternalOpts, ExternalProverLayer, NativeOpts, ProverLayer, SentenceForm,
    SentenceId, SineParams, Strategy, TptpLang, TranslationLayer,
};

use crate::manager::NativeProverConfig;
use crate::session::views::{AskResultView, AuditFocusView, AuditResultView, AuditTarget};
use crate::{SdkError, Session};

/// The layer stack behind both front-ends: the external layer (Vampire / E
/// through the front-end's runner) over the native prover over TPTP
/// translation -- both provers and TPTP export off one shared KB.
pub type FrontendStack = ExternalProverLayer<ProverLayer<TranslationLayer>>;

// -- Prover settings -----------------------------------------------------------

/// Which prover an ask or audit runs against.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ProverChoice {
    /// The in-process saturation prover.
    #[default]
    Native,
    /// Vampire, through the front-end's external runner.
    Vampire,
    /// E, through the front-end's external runner.
    E,
}

impl ProverChoice {
    /// The choice named `name` (`"native"`, `"vampire"` or `"e"`).
    pub fn parse(name: &str) -> Result<Self, String> {
        match name {
            "native" => Ok(Self::Native),
            "vampire" => Ok(Self::Vampire),
            "e" => Ok(Self::E),
            other => Err(format!(
                "unknown backend {other:?}: expected \"native\", \"vampire\", or \"e\""
            )),
        }
    }

    /// This choice's name, the inverse of [`parse`](Self::parse).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Native => "native",
            Self::Vampire => "vampire",
            Self::E => "e",
        }
    }
}

/// The Ask/Tell settings form: the native prover's
/// [`NativeProverConfig`] plus the front-end knobs layered over it. The
/// serde shape is the form's own camelCase object (`timeLimitSecs`,
/// `selectionTolerancePct`, `backend`, ...); `selection` and `strategy` are
/// partial objects over their defaults.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", from = "ProverSettingsForm")]
pub struct ProverSettings {
    #[serde(flatten)]
    pub native: NativeProverConfig,
    /// SInE budget as a percentage (0-100) of the KB's axiom count; `None`
    /// keeps the engine's fixed default budget, 100 selects the whole KB.
    pub selection_tolerance_pct: Option<f64>,
    pub backend: ProverChoice,
    /// Extra command-line arguments for Vampire.
    pub vampire_args: String,
    /// Keep the external prover's problem text for the UI to offer.
    pub keep_tptp: bool,
    /// Minimum TPTP language for external proving (`""` when unspecified).
    #[serde(with = "min_lang_serde")]
    pub min_lang: Option<TptpLang>,
    /// A fixed selection budget, overriding the percentage when positive.
    pub selection_budget: u32,
    pub audit_axfilter: bool,
    pub audit_subset_limit: u32,
    pub selection_time_limit_secs: u32,
}

impl Default for ProverSettings {
    /// The native prover's defaults, except `want_proof`, which is on: a UI
    /// always shows the proof.
    fn default() -> Self {
        Self {
            native: NativeProverConfig {
                want_proof: true,
                ..NativeProverConfig::default()
            },
            selection_tolerance_pct: None,
            backend: ProverChoice::Native,
            vampire_args: String::new(),
            keep_tptp: false,
            min_lang: None,
            selection_budget: 0,
            audit_axfilter: false,
            audit_subset_limit: 20,
            selection_time_limit_secs: 10,
        }
    }
}

/// [`ProverSettings`] as the form sends it. A flattened struct fills its
/// missing keys from its own `Default`, where `wantProof` is off, so the form
/// reads `wantProof` itself and an unset one keeps the UI default.
#[derive(Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ProverSettingsForm {
    want_proof: Option<bool>,
    #[serde(flatten)]
    native: NativeProverConfig,
    selection_tolerance_pct: Option<f64>,
    backend: ProverChoice,
    vampire_args: String,
    keep_tptp: bool,
    #[serde(with = "min_lang_serde")]
    min_lang: Option<TptpLang>,
    selection_budget: Option<u32>,
    audit_axfilter: bool,
    audit_subset_limit: Option<u32>,
    selection_time_limit_secs: Option<u32>,
}

impl Default for ProverSettingsForm {
    fn default() -> Self {
        let d = ProverSettings::default();
        Self {
            want_proof: None,
            native: d.native,
            selection_tolerance_pct: d.selection_tolerance_pct,
            backend: d.backend,
            vampire_args: d.vampire_args,
            keep_tptp: d.keep_tptp,
            min_lang: d.min_lang,
            selection_budget: None,
            audit_axfilter: d.audit_axfilter,
            audit_subset_limit: None,
            selection_time_limit_secs: None,
        }
    }
}

impl From<ProverSettingsForm> for ProverSettings {
    fn from(form: ProverSettingsForm) -> Self {
        let d = ProverSettings::default();
        let mut settings = Self {
            native: NativeProverConfig {
                want_proof: form.want_proof.unwrap_or(d.native.want_proof),
                ..form.native
            },
            selection_tolerance_pct: form.selection_tolerance_pct,
            backend: form.backend,
            vampire_args: form.vampire_args,
            keep_tptp: form.keep_tptp,
            min_lang: form.min_lang,
            selection_budget: form.selection_budget.unwrap_or(d.selection_budget),
            audit_axfilter: form.audit_axfilter,
            audit_subset_limit: form.audit_subset_limit.unwrap_or(d.audit_subset_limit),
            selection_time_limit_secs: form
                .selection_time_limit_secs
                .unwrap_or(d.selection_time_limit_secs),
        };
        settings.clamp_limits();
        settings
    }
}

/// A named native-prover strategy, as [`ProverSettings::strategy_presets`]
/// lists them.
#[derive(Clone, Debug, Serialize)]
pub struct StrategyPreset {
    pub name: String,
    pub strategy: Strategy,
}

impl ProverSettings {
    /// Bound the filter limits to their supported ranges.
    pub fn clamp_limits(&mut self) {
        self.audit_subset_limit = self.audit_subset_limit.clamp(1, 1000);
        self.selection_time_limit_secs = self.selection_time_limit_secs.clamp(1, 3600);
    }

    /// Parse a minimum TPTP language (`""` for unspecified).
    pub fn parse_min_lang(value: &str) -> Result<Option<TptpLang>, String> {
        match value {
            "" => Ok(None),
            "fof" => Ok(Some(TptpLang::Fof)),
            "tff" => Ok(Some(TptpLang::Tff)),
            "thf" => Ok(Some(TptpLang::Thf)),
            _ => Err("minLang must be fof, tff, or thf".to_string()),
        }
    }

    /// `selection` with `selection_tolerance_pct`, when set, resolved
    /// against `axiom_count` into the starting budget (or whole-KB mode at
    /// 100), and a positive `selection_budget` then fixing the budget with
    /// autoscaling off; the other selection fields are kept.
    pub fn resolved_selection(&self, axiom_count: usize) -> SineParams {
        let mut sel = self.native.selection;
        if let Some(pct) = self.selection_tolerance_pct {
            let budget = SineParams::auto_pct(axiom_count, pct);
            sel.auto_budget = budget.auto_budget;
            sel.select_all = budget.select_all;
            sel.autoscale &= !budget.select_all;
        }
        if self.selection_budget > 0 {
            sel.auto_budget = Some(self.selection_budget as usize);
            sel.select_all = false;
            sel.autoscale = false;
        }
        sel
    }

    /// The native prover's options for a KB of `axiom_count` axioms.
    pub fn to_native_opts(&self, axiom_count: usize) -> NativeOpts {
        let mut opts = self.native.to_native_opts();
        opts.selection = self.resolved_selection(axiom_count);
        opts
    }

    /// The external prover's options: the same time limit and selection the
    /// native backend reads.
    pub fn to_external_opts(&self, axiom_count: usize) -> ExternalOpts {
        ExternalOpts {
            timeout_secs: self.native.time_limit_secs,
            selection: self.resolved_selection(axiom_count),
            mode: self.min_lang.map_or_else(
                || ExternalOpts::default().mode,
                |minimum| ExternalOpts::default().mode.at_least(minimum),
            ),
            ..ExternalOpts::default()
        }
    }

    /// The built-in native strategies: the shipping default first, then the
    /// portfolio lanes and the TPTP regime.
    pub fn strategy_presets() -> Vec<StrategyPreset> {
        let mut presets: Vec<StrategyPreset> = Vec::new();
        for strategy in Strategy::default_portfolio()
            .into_iter()
            .chain([Strategy::tptp().named("tptp")])
        {
            if presets.iter().all(|p| p.name != strategy.name) {
                presets.push(StrategyPreset {
                    name: strategy.name.clone(),
                    strategy,
                });
            }
        }
        presets
    }
}

/// `min_lang` as the form's string: `""` for none, else the language name.
mod min_lang_serde {
    use super::*;

    pub fn serialize<S: Serializer>(value: &Option<TptpLang>, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(value.map_or("", TptpLang::as_str))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Option<TptpLang>, D::Error> {
        let value = Option::<String>::deserialize(d)?.unwrap_or_default();
        ProverSettings::parse_min_lang(&value).map_err(serde::de::Error::custom)
    }
}

// -- Proving -------------------------------------------------------------------

/// The outcome of a `tell`: whether it parsed, and its diagnostics.
#[derive(Clone, Debug, Serialize)]
pub struct TellView {
    pub ok: bool,
    pub errors: Vec<String>,
}

impl Session<FrontendStack> {
    /// Assert `text` (SUO-KIF, or TPTP with `tptp`) under `session`
    /// (default `"default"`).
    pub fn tell_view(&mut self, text: &str, session: Option<&str>, tptp: bool) -> TellView {
        let session = session.unwrap_or("default");
        let result = if tptp {
            self.kb_mut().tell_tptp(text, session)
        } else {
            self.kb_mut().tell(text, session)
        };
        TellView {
            ok: result.ok,
            errors: result.diagnostics.iter().map(|e| e.to_string()).collect(),
        }
    }

    /// Prove `query` with the prover `settings` select. The external path's
    /// problem text is the runner's to report (`input_tptp`). Raising
    /// `cancel` stops a native proof early, as its time limit would;
    /// external provers run to their own limit.
    pub fn ask_with(
        &self,
        settings: &ProverSettings,
        query: &str,
        session: Option<&str>,
        tptp: bool,
        cancel: Option<Arc<AtomicBool>>,
    ) -> AskResultView {
        let dialect = if tptp {
            crate::Parser::Tptp { options: None }
        } else {
            crate::Parser::Kif { options: None }
        };
        let axiom_count = self.kb().sine_axiom_count();
        match settings.backend {
            ProverChoice::Native => self.ask_view_dialect_native(
                query,
                session,
                NativeOpts {
                    cancel,
                    ..settings.to_native_opts(axiom_count)
                },
                dialect,
            ),
            ProverChoice::Vampire | ProverChoice::E => self.ask_view_dialect(
                query,
                session,
                &settings.to_external_opts(axiom_count),
                dialect,
            ),
        }
    }

    /// Sampled or targeted consistency audit (see [`AuditRequest`]) with the
    /// prover `settings` select. An external audit first hands
    /// `prepare_external` the contradiction limit and the selection budget,
    /// for runners that size their own filtering by them.
    pub fn audit_with(
        &self,
        settings: &ProverSettings,
        request: &AuditRequest,
        prepare_external: impl FnOnce(usize, usize),
    ) -> Result<AuditResultView, String> {
        let plan = self.plan_audit(request)?;
        let axiom_count = self.kb().sine_axiom_count();
        Ok(match settings.backend {
            ProverChoice::Native => {
                let mut opts = settings.to_native_opts(axiom_count);
                request.size(&mut opts.selection);
                self.audit_view_native(opts, plan.sample, plan.target())
            }
            ProverChoice::Vampire | ProverChoice::E => {
                if plan.focused {
                    return Err("Targeted audit rechecks require the native backend.".into());
                }
                let mut opts = settings.to_external_opts(axiom_count);
                request.size(&mut opts.selection);
                prepare_external(
                    plan.sample.limit,
                    opts.selection.auto_budget.unwrap_or(axiom_count),
                );
                self.audit_view(opts, plan.sample, plan.target())
            }
        })
    }

    /// Resolve `request` against the live KB: its sweep sample, or the
    /// sentences it targets.
    pub fn plan_audit(&self, request: &AuditRequest) -> Result<AuditPlan, String> {
        let kb = self.kb();
        let mut sample = AuditSample {
            seed: request.seed,
            step: request.step,
            count: request.count,
            batch: request.batch.max(1),
            limit: request.limit.max(1),
        };
        let focus = request
            .focus
            .as_ref()
            .map(|focus| resolve_audit_focus(kb, focus))
            .transpose()?;
        let at = request
            .at
            .as_ref()
            .map(|at| {
                kb.sentence_at(&at.file, at.offset)
                    .ok_or_else(|| format!("no sentence at byte {} of {}", at.offset, at.file))
            })
            .transpose()?;
        let culprits: Vec<SentenceId> = match &request.culprits {
            Some(keys) => {
                let sids = crate::parse_sids(keys.iter().map(String::as_str))?;
                if sids.is_empty() {
                    return Err("culprits names no sentences".into());
                }
                if let Some(gone) = sids.iter().find(|&&sid| kb.sentence(sid).is_none()) {
                    return Err(format!(
                        "cited axiom {gone:016x} is no longer in the knowledge base"
                    ));
                }
                sids
            }
            None => Vec::new(),
        };
        let focused = focus.is_some();
        let targeted: Vec<SentenceId> = focus.or(at).into_iter().chain(culprits).collect();
        if !targeted.is_empty() {
            sample.step = 0;
            sample.count = targeted.len();
            sample.batch = targeted.len();
        }
        Ok(AuditPlan {
            sample,
            targeted,
            scope: request.scope.clone(),
            focused,
        })
    }

    /// The live engine's source identities per loaded file, including
    /// unsaved editor changes.
    pub fn audit_sources_view(&self) -> Vec<AuditSourceView> {
        let kb = self.kb();
        kb.iter_files()
            .into_iter()
            .map(|file| {
                let keys = kb
                    .file_hashes(&file)
                    .into_iter()
                    .map(|fp| format!("{fp:016x}"))
                    .collect();
                AuditSourceView { file, keys }
            })
            .collect()
    }

    /// Resolve reported sweep positions to source-backed recheck targets.
    pub fn recheck_targets_view(
        &self,
        positions: &[AuditPosition],
    ) -> Result<Vec<RecheckTargetView>, String> {
        let kb = self.kb();
        let mut orders = std::collections::HashMap::new();
        let mut out = Vec::new();
        for position in positions {
            let order = orders
                .entry(position.seed)
                .or_insert_with(|| kb.audit_sweep_order(None, position.seed));
            let sid = *order
                .get(position.step)
                .ok_or("Reported audit target is missing.")?;
            let mut sources = kb.sentence_source_hashes(sid);
            sources.sort_unstable();
            let source = *sources
                .first()
                .ok_or("Audit target has no source formula.")?;
            out.push(RecheckTargetView {
                source: format!("{source:016x}"),
                kif: kb.render_sentence(sid, SentenceForm::Normalized, false, 0),
                roots: kb.source_roots(source).len(),
            });
        }
        Ok(out)
    }

    /// The root sentence enclosing UTF-8 byte `offset` of loaded file `file`.
    pub fn sentence_at_view(&self, file: &str, offset: usize) -> Option<AuditFocusView> {
        let kb = self.kb();
        kb.sentence_at(file, offset)
            .map(|sid| AuditFocusView::of(kb, sid))
    }

    /// The promoted axioms with a clause unifying with a clause of
    /// `formula`, best matches first; the parse errors, one per line, when
    /// `formula` does not parse.
    pub fn matching_axioms_view(&self, formula: &str) -> Result<Vec<AuditFocusView>, String> {
        let sids = self.matching_axioms(formula, None).map_err(|errs| {
            errs.iter()
                .map(|e| match e {
                    SdkError::Kb(d) => d.message.clone(),
                    other => other.to_string(),
                })
                .collect::<Vec<_>>()
                .join("\n")
        })?;
        let kb = self.kb();
        Ok(sids
            .into_iter()
            .map(|sid| AuditFocusView::of(kb, sid))
            .collect())
    }
}

/// The formula identities of `text` in source order, without touching any
/// KB -- what a recheck compares the live sources against.
pub fn audit_document_keys(file: &str, text: &str) -> Result<Vec<String>, String> {
    let doc = sigmakee_rs_core::parse_document(
        file,
        text,
        sigmakee_rs_core::Parser::Kif { options: None },
    );
    if doc.has_errors() {
        return Err("Fix parse errors before rechecking contradictions.".into());
    }
    Ok(doc
        .root_hashes
        .iter()
        .map(|fp| format!("{fp:016x}"))
        .collect())
}

// -- Audit requests ------------------------------------------------------------

/// An audit request: a slice of the seeded sweep, or the sentences named by
/// `focus`, `at` or `culprits`.
#[derive(Clone, Debug, Deserialize)]
#[serde(default)]
pub struct AuditRequest {
    /// A tracked source formula to recheck (native only).
    pub focus: Option<AuditFocusRef>,
    pub seed: u32,
    pub step: usize,
    pub count: usize,
    pub batch: usize,
    /// Distinct contradictions to stop at.
    pub limit: usize,
    /// A loaded file tag to restrict the sweep to.
    pub scope: Option<String>,
    /// The most axioms a neighborhood may select.
    pub budget: Option<usize>,
    /// SInE expansion depth.
    pub depth: Option<usize>,
    /// The sentence enclosing a byte offset of a loaded file.
    pub at: Option<FocusAt>,
    /// Recorded finding keys whose cited axioms to audit together.
    pub culprits: Option<Vec<String>>,
}

impl Default for AuditRequest {
    fn default() -> Self {
        Self {
            focus: None,
            seed: 0,
            step: 0,
            count: 1,
            batch: 1,
            limit: 5,
            scope: None,
            budget: None,
            depth: None,
            at: None,
            culprits: None,
        }
    }
}

impl AuditRequest {
    /// Apply the requested subproblem size to a prover's selection params.
    pub fn size(&self, selection: &mut SineParams) {
        if let Some(budget) = self.budget {
            selection.auto_budget = Some(budget.max(1));
            selection.select_all = false;
        }
        if self.depth.is_some() {
            selection.depth_limit = self.depth;
        }
    }
}

/// A tracked source formula: its file, its source identity (hex), and the
/// normalized formula it expanded to when the report was taken.
#[derive(Clone, Debug, Deserialize)]
pub struct AuditFocusRef {
    pub file: String,
    pub source: String,
    pub kif: String,
    /// The formula is unchanged since the report, so its expansion must be too.
    pub unchanged: bool,
}

/// A position in a loaded file, the offset in UTF-8 bytes.
#[derive(Clone, Debug, Deserialize)]
pub struct FocusAt {
    pub file: String,
    pub offset: usize,
}

/// A reported sweep position.
#[derive(Clone, Copy, Debug, Deserialize)]
pub struct AuditPosition {
    pub seed: u32,
    pub step: usize,
}

/// A recheck target: its source identity, normalized formula, and how many
/// root sentences that source expands to.
#[derive(Clone, Debug, Serialize)]
pub struct RecheckTargetView {
    pub source: String,
    pub kif: String,
    pub roots: usize,
}

/// One loaded file's source identities.
#[derive(Clone, Debug, Serialize)]
pub struct AuditSourceView {
    pub file: String,
    pub keys: Vec<String>,
}

/// An [`AuditRequest`] resolved against the KB.
#[derive(Clone, Debug)]
pub struct AuditPlan {
    pub sample: AuditSample,
    /// The targeted sentences; empty for a sweep.
    pub targeted: Vec<SentenceId>,
    pub scope: Option<String>,
    /// The request rechecks a tracked formula.
    pub focused: bool,
}

impl AuditPlan {
    /// The sentences this plan audits.
    pub fn target(&self) -> AuditTarget<'_> {
        if self.targeted.is_empty() {
            AuditTarget::Sweep(self.scope.as_deref())
        } else {
            AuditTarget::Sentences(&self.targeted)
        }
    }
}

/// The one root sentence `focus` names in the live KB, still eligible for
/// an audit; an error when it is gone, ambiguous, or re-expanded.
fn resolve_audit_focus(
    kb: &sigmakee_rs_core::KnowledgeBase<FrontendStack>,
    focus: &AuditFocusRef,
) -> Result<SentenceId, String> {
    let source = u64::from_str_radix(&focus.source, 16)
        .map_err(|_| "Invalid audit source identity.".to_string())?;
    if !kb.file_hashes(&focus.file).contains(&source) {
        return Err("The tracked audit formula is no longer loaded.".into());
    }
    let roots = kb.source_roots(source);
    let candidates: Vec<_> = if focus.unchanged {
        roots
            .into_iter()
            .filter(|&sid| kb.render_sentence(sid, SentenceForm::Normalized, false, 0) == focus.kif)
            .collect()
    } else {
        roots
    };
    if candidates.len() != 1 {
        return Err(
            "The edited audit target is ambiguous or has changed its expansion. Load a new report."
                .into(),
        );
    }
    let sid = candidates[0];
    if !kb.audit_sweep_order(None, 0).contains(&sid) {
        return Err("The tracked formula is no longer eligible for an audit.".into());
    }
    Ok(sid)
}

// -- Controlled English --------------------------------------------------------

#[cfg(feature = "lexicon")]
pub use celt_view::*;

#[cfg(feature = "lexicon")]
mod celt_view {
    use serde::{Deserialize, Serialize};
    use sigmakee_rs_core::{celt, AstKif};

    use super::FrontendStack;
    use crate::Session;

    /// A proper name from `FirstNames.csv`, with its gender when known.
    pub type FirstName = (String, Option<celt::Gender>);

    /// The Translate tab's options.
    #[derive(Clone, Debug, Deserialize)]
    #[serde(default, rename_all = "camelCase")]
    pub struct CeltOptions {
        /// The KB instance "I"/"me"/"my" refers to.
        pub speaker: Option<String>,
        /// The KB instance "you"/"your" refers to.
        pub addressee: Option<String>,
        /// Read "you" as an arbitrary instance of this class (ignored with an
        /// addressee).
        pub generic_you: Option<String>,
        /// The time point the text is spoken at, for the past tense.
        pub now: Option<String>,
        /// Accept an unknown capitalized word as the name of a Human.
        pub assume_names: bool,
        /// Read a bare-plural or indefinite action-verb subject as universal.
        pub generic: bool,
        /// Read the installed `FirstNames.csv` names as proper names.
        pub use_names: bool,
        /// Translate each line as a separate document.
        pub lines: bool,
        /// Render each accepted sentence back to English.
        pub parrot: bool,
    }

    impl Default for CeltOptions {
        fn default() -> Self {
            Self {
                speaker: None,
                addressee: None,
                generic_you: None,
                now: None,
                assume_names: false,
                generic: false,
                use_names: true,
                lines: false,
                parrot: false,
            }
        }
    }

    impl CeltOptions {
        /// The core options, with `names` as the proper-name list when
        /// `use_names` is set. Blank strings count as unset.
        pub fn to_opts(&self, names: &[FirstName]) -> celt::Opts {
            let term = |s: &Option<String>| {
                s.as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_string)
            };
            let names = if self.use_names { names } else { &[] };
            let addressee = term(&self.addressee);
            celt::Opts {
                assume_human_names: self.assume_names,
                names: names.iter().map(|(n, _)| n.clone()).collect(),
                generic_subjects: self.generic,
                name_genders: names
                    .iter()
                    .filter_map(|(n, g)| g.map(|g| (n.clone(), g)))
                    .collect(),
                speaker: term(&self.speaker),
                generic_you: if addressee.is_some() {
                    None
                } else {
                    term(&self.generic_you)
                },
                addressee,
                now: term(&self.now),
                ..celt::Opts::default()
            }
        }
    }

    /// A controlled-English translation, or why none was possible.
    #[derive(Debug, Serialize)]
    pub struct CeltTranslationView {
        pub available: bool,
        pub error: Option<String>,
        pub sentences: Vec<CeltSentenceView>,
    }

    /// One sentence's outcome. An accepted sentence fills `kind`, `kif`,
    /// `rule`, `choices` and `declared`; a refused one fills `code`,
    /// `reason` and `span`.
    #[derive(Debug, Serialize)]
    pub struct CeltSentenceView {
        pub text: String,
        pub offset: usize,
        pub kind: Option<String>,
        pub kif: Option<String>,
        /// The sentence rule that produced the reading.
        pub rule: Option<String>,
        /// Lexical decisions, in the order they were taken.
        pub choices: Vec<CeltChoiceView>,
        /// Side assertions the reading relies on, as KIF.
        pub declared: Vec<String>,
        /// Refusal code (`unknown-name`).
        pub code: Option<String>,
        /// Refusal message, without the code.
        pub reason: Option<String>,
        /// Char span of the refused word or construct within `text`.
        pub span: Option<CeltSpanView>,
        /// The KIF rendered back to English, when asked for.
        pub parrot: Option<String>,
    }

    #[derive(Debug, Serialize)]
    pub struct CeltChoiceView {
        pub word: String,
        pub term: String,
        pub sense: String,
        /// The WordNet synset id (`02084071-n`), `None` for a label.
        pub synset: Option<String>,
        pub alternatives: Vec<String>,
    }

    #[derive(Debug, Serialize)]
    pub struct CeltSpanView {
        pub start: usize,
        pub end: usize,
    }

    impl From<celt::Translation> for CeltTranslationView {
        fn from(translation: celt::Translation) -> Self {
            Self {
                available: true,
                error: None,
                sentences: translation
                    .sentences
                    .into_iter()
                    .map(CeltSentenceView::from)
                    .collect(),
            }
        }
    }

    impl From<celt::SentenceResult> for CeltSentenceView {
        fn from(sentence: celt::SentenceResult) -> Self {
            let mut view = Self {
                text: sentence.text,
                offset: sentence.offset,
                kind: None,
                kif: None,
                rule: None,
                choices: Vec::new(),
                declared: Vec::new(),
                code: None,
                reason: None,
                span: None,
                parrot: None,
            };
            match sentence.outcome {
                Ok(logic) => {
                    view.kind = Some(
                        match logic.kind {
                            celt::Kind::Assert => "assertion",
                            celt::Kind::Query => "question",
                        }
                        .to_string(),
                    );
                    view.kif = Some(logic.formula().format_plain(0));
                    view.rule = Some(logic.rule.to_string());
                    view.declared = logic
                        .declared
                        .conjuncts()
                        .iter()
                        .map(ToString::to_string)
                        .collect();
                    view.choices = logic
                        .choices
                        .into_iter()
                        .map(|c| CeltChoiceView {
                            word: c.word,
                            term: c.term,
                            sense: c.sense,
                            synset: c.synset.map(|id| id.to_string()),
                            alternatives: c.alternatives,
                        })
                        .collect();
                }
                Err(refused) => {
                    view.code = Some(refused.reason.code());
                    view.reason = Some(refused.reason.to_string());
                    view.span = Some(CeltSpanView {
                        start: refused.start,
                        end: refused.end,
                    });
                }
            }
            view
        }
    }

    impl Session<FrontendStack> {
        /// Translate controlled English to SUO-KIF with the loaded KB and
        /// WordNet lexicon; `names` are the installed proper names.
        pub fn translate_celt_view(
            &self,
            text: &str,
            options: &CeltOptions,
            names: &[FirstName],
        ) -> CeltTranslationView {
            self.translate_celt_in(text, options, names, None)
        }

        /// [`translate_celt_view`](Self::translate_celt_view) read in a
        /// context: `context` (KIF, such as a chat's told statements) is
        /// told into a scratch session for the translation and flushed
        /// after, so its terms, its class and instance statements and its
        /// English labels count -- a word it labels means only its terms.
        /// Context that does not parse is the translation's error.
        pub fn translate_celt_in_context(
            &mut self,
            text: &str,
            context: &str,
            options: &CeltOptions,
            names: &[FirstName],
        ) -> CeltTranslationView {
            if context.trim().is_empty() {
                return self.translate_celt_view(text, options, names);
            }
            let read = self.tell(context).and_then(|mut open| {
                open.in_context(|session, scratch| {
                    session.translate_celt_in(text, options, names, Some(scratch))
                })
            });
            read.unwrap_or_else(|errors| {
                let errors: Vec<String> = errors.iter().take(3).map(|e| e.to_string()).collect();
                CeltTranslationView {
                    available: true,
                    error: Some(format!("The context did not parse: {}", errors.join("; "))),
                    sentences: Vec::new(),
                }
            })
        }

        fn translate_celt_in(
            &self,
            text: &str,
            options: &CeltOptions,
            names: &[FirstName],
            context: Option<&str>,
        ) -> CeltTranslationView {
            let Some(lexicon) = self.lexicon() else {
                return CeltTranslationView {
                    available: false,
                    error: Some("The WordNet-SUMO lexicon is not loaded.".to_string()),
                    sentences: Vec::new(),
                };
            };
            let opts = celt::Opts {
                context: context.map(str::to_string),
                ..options.to_opts(names)
            };
            let kb = self.kb();
            let translation = if options.lines {
                let mut all = celt::Translation::default();
                for line in text.lines().filter(|l| !l.trim().is_empty()) {
                    all.sentences
                        .extend(celt::translate(kb, lexicon, line, &opts).sentences);
                }
                all
            } else {
                celt::translate(kb, lexicon, text, &opts)
            };
            let mut view = CeltTranslationView::from(translation);
            if options.parrot {
                for sentence in view.sentences.iter_mut() {
                    sentence.parrot = sentence.kif.as_deref().map(|k| self.parrot(k));
                }
            }
            view
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use sigmakee_rs_core::celt::ir::{Drs, Term};
        use sigmakee_rs_core::celt::{Choice, Kind, Logic, Refusal, Refused, SentenceResult};
        use sigmakee_rs_core::lexicon::{Pos, SynsetId};

        fn accepted() -> SentenceResult {
            let mut drs = Drs::default();
            drs.atom(
                "instance",
                vec![Term::Const("Rex".into()), Term::Const("Dog".into())],
            );
            let mut declared = Drs::default();
            declared.atom(
                "instance",
                vec![Term::Const("Rex".into()), Term::Const("Animal".into())],
            );
            SentenceResult {
                text: "Rex is a dog.".into(),
                offset: 4,
                outcome: Ok(Logic {
                    kind: Kind::Assert,
                    drs,
                    choices: vec![Choice {
                        word: "dog".into(),
                        term: "Dog".into(),
                        sense: "dog#n#1=".into(),
                        synset: Some(SynsetId {
                            pos: Pos::Noun,
                            offset: 2084071,
                        }),
                        alternatives: vec!["Canine".into()],
                    }],
                    rule: "copula",
                    declared,
                }),
            }
        }

        #[test]
        fn accepted_sentence_carries_rule_choices_and_declared() {
            let view = CeltSentenceView::from(accepted());
            assert_eq!(view.offset, 4);
            assert_eq!(view.kind.as_deref(), Some("assertion"));
            assert_eq!(view.kif.as_deref(), Some("(instance Rex Dog)"));
            assert_eq!(view.rule.as_deref(), Some("copula"));
            assert_eq!(view.declared, vec!["(instance Rex Animal)".to_string()]);
            assert_eq!(view.choices.len(), 1);
            assert_eq!(view.choices[0].term, "Dog");
            assert_eq!(view.choices[0].synset.as_deref(), Some("02084071-n"));
            assert_eq!(view.choices[0].alternatives, vec!["Canine".to_string()]);
            assert!(view.code.is_none() && view.reason.is_none() && view.span.is_none());
        }

        #[test]
        fn refused_sentence_splits_code_from_message_and_keeps_span() {
            let view = CeltSentenceView::from(SentenceResult {
                text: "Florp the zib.".into(),
                offset: 0,
                outcome: Err(Refused::new(
                    Refusal::UnknownName {
                        name: "Florp".into(),
                    },
                    0,
                    5,
                )),
            });
            assert_eq!(view.code.as_deref(), Some("unknown-name"));
            let reason = view.reason.expect("refusal message");
            assert!(reason.contains("Florp"));
            assert!(!reason.contains("[unknown-name]"));
            let span = view.span.expect("refusal span");
            assert_eq!((span.start, span.end), (0, 5));
            assert!(view.kind.is_none() && view.kif.is_none() && view.rule.is_none());
            assert!(view.choices.is_empty() && view.declared.is_empty());
        }

        fn names() -> Vec<FirstName> {
            vec![
                ("Mike".into(), Some(celt::Gender::Male)),
                ("Sam".into(), None),
            ]
        }

        #[test]
        fn default_options_use_installed_names_and_bind_no_pronouns() {
            let opts = CeltOptions::default().to_opts(&names());
            assert_eq!(opts.names, vec!["Mike".to_string(), "Sam".to_string()]);
            assert_eq!(
                opts.name_genders,
                vec![("Mike".to_string(), celt::Gender::Male)]
            );
            assert!(opts.speaker.is_none() && opts.addressee.is_none());
            assert!(opts.generic_you.is_none() && opts.now.is_none());
            assert!(!opts.assume_human_names && !opts.generic_subjects);
        }

        #[test]
        fn options_map_onto_core_opts() {
            let opts = CeltOptions {
                speaker: Some(" Rex ".into()),
                generic_you: Some("Human".into()),
                now: Some("Today".into()),
                assume_names: true,
                generic: true,
                use_names: false,
                ..CeltOptions::default()
            }
            .to_opts(&names());
            assert_eq!(opts.speaker.as_deref(), Some("Rex"));
            assert_eq!(opts.generic_you.as_deref(), Some("Human"));
            assert_eq!(opts.now.as_deref(), Some("Today"));
            assert!(opts.assume_human_names && opts.generic_subjects);
            assert!(opts.names.is_empty() && opts.name_genders.is_empty());
        }

        #[test]
        fn blank_terms_are_unset_and_addressee_overrides_generic_you() {
            let opts = CeltOptions {
                speaker: Some("   ".into()),
                addressee: Some("Mary".into()),
                generic_you: Some("Human".into()),
                ..CeltOptions::default()
            }
            .to_opts(&[]);
            assert!(opts.speaker.is_none());
            assert_eq!(opts.addressee.as_deref(), Some("Mary"));
            assert!(opts.generic_you.is_none());
        }

        #[test]
        fn options_deserialize_from_camel_case_with_defaults() {
            let options: CeltOptions =
                serde_json::from_str(r#"{"genericYou":"Human","assumeNames":true,"parrot":true}"#)
                    .expect("valid options");
            assert_eq!(options.generic_you.as_deref(), Some("Human"));
            assert!(options.assume_names && options.parrot);
            assert!(options.use_names && !options.lines);
        }

        #[test]
        fn empty_translation_is_available_with_no_sentences() {
            let view = CeltTranslationView::from(celt::Translation::default());
            assert!(view.available);
            assert!(view.error.is_none());
            assert!(view.sentences.is_empty());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{KnowledgeBase, Prover, ProverOpts, ProverResult, ProverRunner};

    fn with_depth(depth: usize) -> ProverSettings {
        let mut settings = ProverSettings::default();
        settings.native.selection.depth_limit = Some(depth);
        settings
    }

    #[test]
    fn minimum_language_is_applied_to_external_options() {
        let mut settings = ProverSettings::default();
        assert_eq!(
            settings.to_external_opts(0).mode,
            ExternalOpts::default().mode
        );
        settings.min_lang = ProverSettings::parse_min_lang("tff").unwrap();
        assert_eq!(settings.to_external_opts(0).mode, TptpLang::Tff);
        settings.min_lang = ProverSettings::parse_min_lang("thf").unwrap();
        assert_eq!(settings.to_external_opts(0).mode, TptpLang::Thf);
        settings.min_lang = ProverSettings::parse_min_lang("").unwrap();
        assert_eq!(
            settings.to_external_opts(0).mode,
            ExternalOpts::default().mode
        );
        assert!(ProverSettings::parse_min_lang("cnf").is_err());
    }

    #[test]
    fn unset_pct_keeps_the_configured_selection() {
        let settings = with_depth(3);
        assert_eq!(settings.resolved_selection(1000), settings.native.selection);
        assert_eq!(
            settings.to_external_opts(1000).selection.depth_limit,
            Some(3)
        );
        assert_eq!(settings.to_native_opts(1000).selection.depth_limit, Some(3));
    }

    #[test]
    fn pct_sets_only_the_budget() {
        let mut settings = with_depth(3);
        settings.selection_tolerance_pct = Some(10.0);
        let sel = settings.resolved_selection(1000);
        assert_eq!(sel.auto_budget, Some(100));
        assert!(!sel.select_all);
        assert!(sel.autoscale);
        assert_eq!(sel.depth_limit, Some(3));
    }

    #[test]
    fn full_pct_selects_the_whole_kb_without_autoscaling() {
        let settings = ProverSettings {
            selection_tolerance_pct: Some(100.0),
            ..ProverSettings::default()
        };
        let sel = settings.resolved_selection(1000);
        assert!(sel.select_all);
        assert!(!sel.autoscale);
        assert_eq!(settings.to_external_opts(1000).selection, sel);
    }

    #[test]
    fn explicit_selection_target_overrides_percentage_for_all_backends() {
        let mut settings = ProverSettings {
            selection_tolerance_pct: Some(100.0),
            selection_budget: 7,
            backend: ProverChoice::E,
            ..ProverSettings::default()
        };
        settings.clamp_limits();
        let external = settings.to_external_opts(100);
        let native = settings.to_native_opts(100);
        assert_eq!(external.selection.auto_budget, Some(7));
        assert_eq!(native.selection.auto_budget, Some(7));
        assert!(!external.selection.autoscale);
        assert!(!native.selection.autoscale);
    }

    #[test]
    fn filter_limits_are_bounded() {
        let mut settings = ProverSettings {
            audit_subset_limit: 0,
            selection_time_limit_secs: u32::MAX,
            ..ProverSettings::default()
        };
        settings.clamp_limits();
        assert_eq!(settings.audit_subset_limit, 1);
        assert_eq!(settings.selection_time_limit_secs, 3600);
    }

    #[test]
    fn settings_read_the_form_object_over_the_defaults() {
        let settings: ProverSettings = serde_json::from_str(
            r#"{"timeLimitSecs":7,"backend":"vampire","minLang":"tff",
                "selection":{"depth_limit":2},"strategy":{"name":"x"}}"#,
        )
        .expect("valid settings");
        assert_eq!(settings.native.time_limit_secs, 7);
        assert_eq!(settings.backend, ProverChoice::Vampire);
        assert_eq!(settings.min_lang, Some(TptpLang::Tff));
        assert_eq!(settings.native.selection.depth_limit, Some(2));
        assert_eq!(settings.native.strategy.name, "x");
        assert!(
            settings.native.want_proof,
            "unset keys keep the UI defaults"
        );
        assert_eq!(settings.audit_subset_limit, 20);
        assert!(serde_json::from_str::<ProverSettings>(r#"{"minLang":"cnf"}"#).is_err());
        assert!(serde_json::from_str::<ProverSettings>(r#"{"backend":"z3"}"#).is_err());
    }

    #[test]
    fn presets_start_with_the_default_and_are_unique() {
        let presets = ProverSettings::strategy_presets();
        assert_eq!(presets[0].name, Strategy::default_portfolio()[0].name);
        assert!(presets.iter().any(|p| p.name == "tptp"));
        let mut names: Vec<_> = presets.iter().map(|p| &p.name).collect();
        names.dedup();
        assert_eq!(names.len(), presets.len());
    }

    struct NoRunner;

    impl ProverRunner for NoRunner {
        fn prove(&self, _tptp: &str, _opts: &ProverOpts) -> ProverResult {
            ProverResult::default()
        }
    }

    fn kb(text: &str) -> KnowledgeBase<FrontendStack> {
        let mut kb =
            KnowledgeBase::new_external_native(Prover::Custom(std::sync::Arc::new(NoRunner)));
        assert!(
            kb.load(
                sigmakee_rs_core::SourceFile::kif(
                    std::path::PathBuf::from("test.kif"),
                    text.to_string()
                ),
                "test.kif"
            )
            .ok
        );
        kb.make_session_axiomatic("test.kif").expect("promote");
        kb
    }

    fn focus(kb: &KnowledgeBase<FrontendStack>, text: &str, unchanged: bool) -> AuditFocusRef {
        let doc = sigmakee_rs_core::parse_document(
            "test.kif",
            text,
            sigmakee_rs_core::Parser::Kif { options: None },
        );
        let fp = doc.root_hashes[0];
        let sid = kb.source_roots(fp)[0];
        AuditFocusRef {
            file: "test.kif".into(),
            source: format!("{fp:016x}"),
            kif: kb.render_sentence(sid, SentenceForm::Normalized, false, 0),
            unchanged,
        }
    }

    #[test]
    fn recheck_resolves_current_source_not_original_sweep_position() {
        let before = kb("(instance Alice Human)");
        let original = focus(&before, "(instance Alice Human)", true);
        assert!(resolve_audit_focus(&before, &original).is_ok());
        let after = kb("(instance Alice Animal)");
        assert!(resolve_audit_focus(&after, &original).is_err());
        let mut edited = focus(&after, "(instance Alice Animal)", false);
        edited.kif = original.kif;
        let sid = resolve_audit_focus(&after, &edited).expect("edited target");
        assert!(after
            .render_sentence(sid, SentenceForm::Normalized, false, 0)
            .contains("Animal"));
        edited.file = "missing.kif".into();
        assert!(resolve_audit_focus(&after, &edited).is_err());
    }

    #[test]
    fn recheck_rejects_expansion_changes_and_ineligible_targets() {
        let expanded = kb("(<=> (instance Alice Human) (instance Alice Animal))");
        let target = focus(
            &expanded,
            "(<=> (instance Alice Human) (instance Alice Animal))",
            false,
        );
        assert!(resolve_audit_focus(&expanded, &target).is_err());
        let docs = kb("(documentation Alice EnglishLanguage \"A person\")");
        let target = focus(
            &docs,
            "(documentation Alice EnglishLanguage \"A person\")",
            false,
        );
        assert!(resolve_audit_focus(&docs, &target).is_err());
    }

    #[test]
    fn a_targeted_plan_audits_exactly_its_sentences() {
        let session = Session::from_kb(kb("(instance Alice Human)\n(instance Bob Human)"), None);
        let sweep = session.plan_audit(&AuditRequest::default()).expect("sweep");
        assert!(sweep.targeted.is_empty() && !sweep.focused);
        assert!(matches!(sweep.target(), AuditTarget::Sweep(None)));
        let at = AuditRequest {
            at: Some(FocusAt {
                file: "test.kif".into(),
                offset: 1,
            }),
            ..AuditRequest::default()
        };
        let plan = session.plan_audit(&at).expect("at");
        assert_eq!(plan.targeted.len(), 1);
        assert_eq!((plan.sample.step, plan.sample.count), (0, 1));
        let missing = AuditRequest {
            at: Some(FocusAt {
                file: "nope.kif".into(),
                offset: 0,
            }),
            ..AuditRequest::default()
        };
        assert!(session.plan_audit(&missing).is_err());
    }

    #[test]
    fn document_keys_match_the_loaded_sources() {
        let text = "(instance Alice Human)";
        let session = Session::from_kb(kb(text), None);
        let keys = audit_document_keys("test.kif", text).expect("parses");
        let sources = session.audit_sources_view();
        let loaded = sources.iter().find(|s| s.file == "test.kif").expect("file");
        assert_eq!(loaded.keys, keys);
        assert!(audit_document_keys("bad.kif", "(instance").is_err());
    }

    #[cfg(feature = "lexicon")]
    #[test]
    fn translation_reads_a_context_and_forgets_it_after() {
        use sigmakee_rs_core::lexicon::{Pos, WordNet};
        let mut s = Session::from_kb(
            kb("(subclass Object Entity)\n\
                (subclass Animal Object)\n\
                (subclass Canine Animal)\n\
                (subclass Rock Object)\n\
                (termFormat EnglishLanguage Rock \"rock\")"),
            None,
        );
        let noun = "02084071 05 n 01 dog 0 000 | a domesticated canine &%Canine+\n";
        s.set_lexicon(Some(std::sync::Arc::new(WordNet::from_texts(
            [(noun, Pos::Noun, "WordNetMappings30-noun.txt")],
            None,
            None,
        ))));
        let read = |s: &mut Session<FrontendStack>, context: &str| {
            let v = s.translate_celt_in_context(
                "An aquarium is a rock.",
                context,
                &CeltOptions::default(),
                &[],
            );
            (
                v.error,
                v.sentences[0].kif.clone(),
                v.sentences[0].code.clone(),
            )
        };
        let context =
            "(subclass Aquarium Object)\n(termFormat EnglishLanguage Aquarium \"aquarium\")";
        assert_eq!(
            read(&mut s, context),
            (None, Some("(subclass Aquarium Rock)".into()), None)
        );
        let (_, kif, code) = read(&mut s, "");
        assert_eq!((kif, code.as_deref()), (None, Some("unknown-word")));
        // An open session reads its own hypotheses the same way.
        let opts = sigmakee_rs_core::celt::Opts::default();
        let mut open = s.tell(context).expect("parses");
        let told = open
            .translate("An aquarium is a rock.", &opts)
            .expect("lexicon");
        let read = told.sentences[0].outcome.as_ref().expect("read");
        assert_eq!(read.formula().to_string(), "(subclass Aquarium Rock)");
        let none = s.open_session().translate("An aquarium is a rock.", &opts);
        assert!(none.expect("lexicon").sentences[0].outcome.is_err());
        let bad = s.translate_celt_in_context(
            "A dog is a rock.",
            "(subclass",
            &CeltOptions::default(),
            &[],
        );
        assert!(bad
            .error
            .is_some_and(|e| e.starts_with("The context did not parse")));
    }

    #[test]
    fn validating_an_open_session_reads_it_together_and_leaves_nothing() {
        let mut s = Session::from_kb(kb("(subclass Object Entity)"), None);
        let told = "(subclass Aquarium Object)\n\
                    (instance Shedd Aquarium)\n\
                    (termFormat EnglishLanguage Aquarium \"aquarium\")";
        let mut open = s.tell(told).expect("parses");
        let errors: Vec<String> = open.validate().iter().map(|e| e.to_string()).collect();
        assert!(
            !errors
                .iter()
                .any(|e| e.contains("derivation")
                    && (e.contains("'Shedd'") || e.contains("'Aquarium'"))),
            "Shedd's class is declared beside it: {errors:?}"
        );
        assert_eq!(
            open.validate().len(),
            errors.len(),
            "validating again finds the same"
        );
        let hits = s.kb().search(
            "aquarium",
            &sigmakee_rs_core::SearchOpts {
                limit: None,
                ..Default::default()
            },
        );
        assert!(hits.is_empty(), "left in the KB: {hits:?}");
    }
}

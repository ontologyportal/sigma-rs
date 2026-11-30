// crates/wasm/src/session/ask.rs
//
// Proving ops: tell / ask / audit / clausify, plus parsing captured Vampire
// transcripts into the same shapes -- the wasm face of the SDK's
// `session/ask.rs`.

use wasm_bindgen::prelude::*;

use sigmakee_rs_sdk::frontend::{audit_document_keys, AuditPosition, AuditRequest, ProverChoice};

use crate::types::to_js;

use super::Session;

#[wasm_bindgen]
impl Session {
    /// Assert a single formula into the KB under the given session key.
    ///
    /// `session` defaults to `"default"` if omitted. `tptp` (default
    /// `false`) parses `text` as TPTP instead of SUO-KIF -- the entry point
    /// for the web UI's proof-language toggle.
    /// Returns `{ ok: bool, errors: string[] }`.
    #[wasm_bindgen]
    pub fn tell(
        &mut self,
        text: &str,
        session: Option<String>,
        tptp: Option<bool>,
    ) -> Result<JsValue, JsValue> {
        let mut session_guard = self.session.write().expect("kb lock not poisoned");
        to_js(&session_guard.tell_view(text, session.as_deref(), tptp.unwrap_or(false)))
    }

    /// Prove `query_kif` (a single KIF conjecture) against the KB plus
    /// optional `session` support, with the backend the active [`Config`]
    /// selects (set via [`configure`](Session::configure)): the in-browser
    /// native prover, or the Emscripten Vampire through the page's bridge
    /// (see [`crate::external_prover`]).
    ///
    /// The wall-clock deadline (`Config.timeLimitSecs`) is enforced through
    /// `Date.now()` for the native prover and passed as `-t` to Vampire;
    /// native termination is also bounded by the step budget
    /// (`Config.maxSteps`), so a query cannot run unbounded.
    ///
    /// Returns a JS object describing the outcome:
    ///
    /// * `status` -- one of `"Proved"`, `"Disproved"`, `"Consistent"`,
    ///   `"Inconsistent"`, `"Timeout"`, `"InputError"`, `"Unknown"`;
    /// * `proved` -- `true` iff `status === "Proved"`;
    /// * `given_steps` -- given-clause steps the native loop executed (or `null`);
    /// * `raw_output` -- the engine's human-readable trace (Vampire: its
    ///   captured stdout + stderr);
    /// * `proof` -- on `Proved`, the SUO-KIF proof as `{ index, rule,
    ///   premises, kif, tptp, file, line }[]` (empty otherwise); `tptp` is
    ///   that same step reconstructed as TPTP (framed `cnf`/`fof`/`tff`/...
    ///   text, dialect chosen per the whole proof), or an inline `;`
    ///   comment explaining why the step couldn't be represented;
    /// * `proof_tptp_prologue` -- whole-proof TPTP material that doesn't
    ///   belong to any single step (e.g. TFF's type-declaration preamble),
    ///   to show once ahead of the per-step `tptp` text; empty for untyped
    ///   dialects or when `proof` is empty;
    /// * `graphviz` -- the same proof rendered as a Graphviz DOT digraph
    ///   (always a syntactically valid graph, even when `proof` is empty);
    /// * `input_tptp` -- Vampire backend with `Config.keepTptp` only: the
    ///   exact problem text handed to Vampire on the last run.
    ///
    /// `tptp` (default `false`) parses `query` as TPTP instead of SUO-KIF --
    /// the entry point for the web UI's proof-language toggle; the reported
    /// proof steps still carry both `kif` and `tptp` renderings either way.
    ///
    /// [`Config`]: crate::Config
    #[wasm_bindgen]
    pub fn ask(
        &self,
        query: &str,
        session: Option<String>,
        tptp: Option<bool>,
    ) -> Result<JsValue, JsValue> {
        let session_guard = self.session.read().expect("kb lock not poisoned");
        let mut view = session_guard.ask_with(
            &self.config.settings,
            query,
            session.as_deref(),
            tptp.unwrap_or(false),
            None,
        );
        if self.config.selected_backend() != ProverChoice::Native {
            view.input_tptp = self.runner.last_tptp();
        }
        to_js(&view)
    }

    /// Sampled consistency audit with the backend the active [`Config`]
    /// selects: walk a seeded pseudorandom sweep of the KB's eligible axioms
    /// (bookkeeping heads excluded) and, for each group of `batch` of them,
    /// check their SInE neighborhood -- sized by the config's selection
    /// budget -- for a contradiction.  Uses the active config's time limit per
    /// subproblem, and (native) its step cap.
    ///
    /// `request` is `{ seed?, step?, count?, batch?, limit?, scope?, budget?,
    /// depth?, focus?, at? }`: sweep seed (default 0), start position (0),
    /// sentences to check (1), sentences per subproblem (1), distinct
    /// contradictions to stop at (5), an optional loaded file tag to restrict
    /// the sweep to, and the subproblem size -- the most axioms a
    /// neighborhood may select and the SInE expansion depth -- overriding the
    /// config's selection budget when given. `focus` (a tracked source
    /// formula, native only) or `at: { file, offset }` (the sentence enclosing
    /// UTF-8 byte `offset` of loaded file `file`) audits that one sentence
    /// instead of a sweep (`seed` and `scope` are then ignored), and fails
    /// when it can't be resolved.
    ///
    /// Returns a JS object:
    ///
    /// * `status` -- `"Inconsistent"` or `"Unknown"` (never `"Consistent"`:
    ///   unchecked neighborhoods remain);
    /// * `inconsistent` -- `true` iff `status === "Inconsistent"`;
    /// * `raw_output` -- the engine's human-readable trace, one line per
    ///   subproblem;
    /// * `seed`, `step`, `next_step`, `total` -- the sweep position checked
    ///   and where to resume (`total` is the sweep's size);
    /// * `batches` -- one per subproblem: `{ focus: { kif, file, line }[],
    ///   status, stop_reason, elapsed_ms }`, where `status` `"Consistent"`
    ///   means that neighborhood saturated clean and `stop_reason` is
    ///   `"TimeLimit"`, `"StepLimit"`, `"IncompleteLoad"`, `"GaveUp"` or `null`;
    /// * `contradictions` -- one entry per distinct contradiction found, each
    ///   `{ steps: { index, rule, premises, kif, tptp, file, line }[],
    ///   graphviz, prose, prose_missing, proof_tptp_prologue }` (see
    ///   [`ask`](Session::ask) for `tptp`/`proof_tptp_prologue`).
    ///
    /// [`Config`]: crate::Config
    #[wasm_bindgen(js_name = auditConsistency)]
    pub fn audit_consistency(&self, request: JsValue) -> Result<JsValue, JsValue> {
        let request: AuditRequest = if request.is_undefined() || request.is_null() {
            AuditRequest::default()
        } else {
            serde_wasm_bindgen::from_value(request)
                .map_err(|e| JsValue::from_str(&format!("audit request: {e}")))?
        };
        let session_guard = self.session.read().expect("kb lock not poisoned");
        let view = session_guard
            .audit_with(&self.config.settings, &request, |limit, budget| {
                self.runner.set_audit_limit(limit);
                self.runner.set_selection_budget(budget);
            })
            .map_err(|e| JsValue::from_str(&e))?;
        to_js(&view)
    }

    /// Every contradiction recorded in the KB's audit-findings cache, newest
    /// first: `{ key, culprits: { sid, kif, file, line }[], complete,
    /// session, origin, found_at_ms, contradiction }` where `contradiction`
    /// has the shape of an [`auditConsistency`](Session::audit_consistency)
    /// contradiction.  Findings are recorded by every audit and by
    /// [`importContradictions`](Session::import_contradictions), and dropped
    /// as soon as one of their cited axioms leaves the KB.  `key` replays
    /// through `auditConsistency({ culprits: [key] })`.
    #[wasm_bindgen(js_name = auditFindings)]
    pub fn audit_findings(&self) -> Result<JsValue, JsValue> {
        let guard = self.session.read().expect("kb lock not poisoned");
        to_js(&guard.audit_findings_view())
    }

    /// The recorded finding with `key`, or `null`.
    #[wasm_bindgen(js_name = auditFinding)]
    pub fn audit_finding(&self, key: &str) -> Result<JsValue, JsValue> {
        let guard = self.session.read().expect("kb lock not poisoned");
        let view = guard
            .audit_finding_view(key)
            .map_err(|e| JsValue::from_str(&e))?;
        to_js(&view)
    }

    /// Import a contradiction report (`json`: a version 3 sigma-proof-report
    /// audit, the nightly `latest-contradictions.json`, or `sumo audit
    /// --json` output) under the label `origin`.  Each reported
    /// contradiction whose cited axioms are all present is recorded; the
    /// rest come back in `rejected` with the missing axioms.  Returns
    /// `{ imported: AuditFinding[], rejected: { axioms, reason, missing }[] }`.
    #[wasm_bindgen(js_name = importContradictions)]
    pub fn import_contradictions(&self, json: &str, origin: &str) -> Result<JsValue, JsValue> {
        let guard = self.session.read().expect("kb lock not poisoned");
        let outcome = guard
            .import_contradiction_report(json, origin)
            .map_err(|e| JsValue::from_str(&e.to_string()))?;
        to_js(&outcome)
    }

    /// Forget every recorded contradiction.
    #[wasm_bindgen(js_name = clearAuditFindings)]
    pub fn clear_audit_findings(&self) {
        let guard = self.session.read().expect("kb lock not poisoned");
        guard.clear_audit_findings();
    }

    /// Parse formula identities in source order, without mutating the KB.
    #[wasm_bindgen(js_name = auditDocument)]
    pub fn audit_document(&self, file: &str, text: &str) -> Result<JsValue, JsValue> {
        to_js(&audit_document_keys(file, text).map_err(|e| JsValue::from_str(&e))?)
    }

    /// The live engine's source identities, including unsaved editor changes.
    #[wasm_bindgen(js_name = auditSources)]
    pub fn audit_sources(&self) -> Result<JsValue, JsValue> {
        let guard = self.session.read().expect("kb lock not poisoned");
        to_js(&guard.audit_sources_view())
    }

    /// Resolve reported sweep positions to source-backed targets before editing.
    #[wasm_bindgen(js_name = auditTargets)]
    pub fn audit_targets(&self, positions: JsValue) -> Result<JsValue, JsValue> {
        let positions: Vec<AuditPosition> = serde_wasm_bindgen::from_value(positions)
            .map_err(|e| JsValue::from_str(&e.to_string()))?;
        let guard = self.session.read().expect("kb lock not poisoned");
        to_js(
            &guard
                .recheck_targets_view(&positions)
                .map_err(|e| JsValue::from_str(&e))?,
        )
    }

    /// The root sentence enclosing UTF-8 byte `offset` of loaded file `file`,
    /// as `{ kif, file, line }`, or `null` when none does (the file isn't
    /// loaded, or the offset is outside every sentence).
    #[wasm_bindgen(js_name = sentenceAt)]
    pub fn sentence_at(&self, file: &str, offset: usize) -> Result<JsValue, JsValue> {
        let session_guard = self.session.read().expect("kb lock not poisoned");
        match session_guard.sentence_at_view(file, offset) {
            Some(view) => to_js(&view),
            None => Ok(JsValue::NULL),
        }
    }

    /// Clausify the KB and return its CNF form as SUO-KIF, via the native
    /// prover's own clausifier -- one clause string per array entry. `formula`
    /// clausifies just that ad hoc KIF text instead of the whole KB when
    /// given (the loaded KB is untouched either way).
    #[wasm_bindgen(js_name = clausify)]
    pub fn clausify(&self, formula: Option<String>) -> Result<JsValue, JsValue> {
        let session_guard = self.session.read().expect("kb lock not poisoned");
        let inner = session_guard.kb();
        let clauses = match formula {
            Some(kif) => inner
                .clausify_formula(&kif)
                .map_err(|e| JsValue::from_str(&e.to_string()))?,
            None => inner.clausify_all(),
        };
        serde_wasm_bindgen::to_value(&clauses).map_err(|e| JsValue::from_str(&e.to_string()))
    }

    /// The promoted axioms whose clauses unify with a clause of `formula`
    /// (clausified as an axiom, polarity ignored), each as
    /// `{ kif, file, line }`, best matches first. Throws the parse error
    /// messages, one per line, when `formula` does not parse.
    #[wasm_bindgen(js_name = matchingAxioms)]
    pub fn matching_axioms(&self, formula: &str) -> Result<JsValue, JsValue> {
        let session_guard = self.session.read().expect("kb lock not poisoned");
        to_js(
            &session_guard
                .matching_axioms_view(formula)
                .map_err(|e| JsValue::from_str(&e))?,
        )
    }
}

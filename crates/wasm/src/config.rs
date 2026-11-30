//! WASM bindings for Prover Options
use serde::de::DeserializeOwned;
use serde::Serialize;
use sigmakee_rs_core::SineParams;
use sigmakee_rs_sdk::frontend::{ProverChoice, ProverSettings};
use sigmakee_rs_sdk::TptpLang;
use wasm_bindgen::prelude::*;

// -- Config --------------------------------------------------------------------

/// Prover configuration exposed to JavaScript.
///
/// A wasm-bindgen property surface over the SDK's front-end
/// [`ProverSettings`]: the native prover's config (the serde-able subset of
/// [`NativeOpts`](sigmakee_rs_core::NativeOpts)); camelCase properties map
/// 1:1 to the `<prover type="native">` preference keys (`timeLimitSecs`,
/// `maxSteps`, `forwardClose`, `wantProof`, ...).  Per-query runtime fields
/// (`session`, `cancel`) are excluded.
///
/// On top of the wrapped config, one UI-facing selection knob
/// ([`selectionTolerancePct`](Self::selection_tolerance_pct)) expresses SInE
/// selection KB-relatively; it resolves to concrete
/// [`SineParams`](sigmakee_rs_core::SineParams) against the live KB's axiom
/// count at ask time (100 = the whole KB, no selection).
///
/// ```js
/// const cfg = new Config();
/// cfg.timeLimitSecs = 10;
/// cfg.wantProof = true;
/// prover.configure(cfg);
/// ```
#[wasm_bindgen]
#[derive(Clone)]
pub struct Config {
    pub(crate) settings: ProverSettings,
}

impl Config {
    pub(crate) fn selected_backend(&self) -> ProverChoice {
        self.settings.backend
    }
}

/// Serialize for JS with `None` as `null` (not `undefined`), so the object
/// survives `JSON.stringify` and reads back unchanged -- the strategy and
/// selection objects double as the CLI's JSON files.
fn to_plain_js<T: Serialize>(value: &T) -> Result<JsValue, JsValue> {
    value
        .serialize(&serde_wasm_bindgen::Serializer::json_compatible())
        .map_err(|e| JsValue::from_str(&e.to_string()))
}

/// Deserialize a partial JS object over `T`'s defaults (`#[serde(default)]`);
/// `null`/`undefined` yields the defaults.
fn from_partial_js<T: DeserializeOwned + Default>(v: JsValue, what: &str) -> Result<T, JsValue> {
    if v.is_null() || v.is_undefined() {
        return Ok(T::default());
    }
    serde_wasm_bindgen::from_value(v).map_err(|e| JsValue::from_str(&format!("{what}: {e}")))
}

#[wasm_bindgen]
impl Config {
    /// Construct a config with the native prover's defaults, except `wantProof`
    /// which is on (proofs are cheap to surface and useful in a UI).
    #[allow(
        clippy::new_without_default,
        reason = "wasm_bindgen constructor; a Default impl is unreachable from JS"
    )]
    #[wasm_bindgen(constructor)]
    pub fn new() -> Self {
        Self {
            settings: ProverSettings::default(),
        }
    }

    /// Minimum TPTP language for external proving; empty means unspecified.
    #[wasm_bindgen(getter, js_name = minLang)]
    pub fn min_lang(&self) -> String {
        self.settings.min_lang.map_or("", TptpLang::as_str).into()
    }

    #[wasm_bindgen(setter, js_name = minLang)]
    pub fn set_min_lang(&mut self, value: &str) -> Result<(), JsValue> {
        self.settings.min_lang =
            ProverSettings::parse_min_lang(value).map_err(|e| JsValue::from_str(&e))?;
        Ok(())
    }

    /// Which prover `ask` / `auditConsistency` run: `"native"` (default) or
    /// `"vampire"` or `"e"` (through the page's worker bridge). Any
    /// other value is rejected.
    #[wasm_bindgen(getter)]
    pub fn backend(&self) -> String {
        self.settings.backend.as_str().into()
    }
    #[wasm_bindgen(setter)]
    pub fn set_backend(&mut self, v: &str) -> Result<(), JsValue> {
        self.settings.backend = ProverChoice::parse(v).map_err(|e| JsValue::from_str(&e))?;
        Ok(())
    }

    /// Axiom selection target. Zero keeps the percentage/default setting.
    /// A positive target disables automatic widening. Required premises remain included.
    #[wasm_bindgen(getter = selectionBudget)]
    pub fn selection_budget_js(&self) -> u32 {
        self.settings.selection_budget
    }
    #[wasm_bindgen(setter = selectionBudget)]
    pub fn set_selection_budget(&mut self, value: u32) {
        self.settings.selection_budget = value;
    }

    /// Use symbol-seeded e_axfilter subsets for E consistency audits.
    #[wasm_bindgen(getter = auditAxfilter)]
    pub fn audit_axfilter_js(&self) -> bool {
        self.settings.audit_axfilter
    }
    #[wasm_bindgen(setter = auditAxfilter)]
    pub fn set_audit_axfilter(&mut self, value: bool) {
        self.settings.audit_axfilter = value;
    }

    /// Maximum number of distinct generated subsets to audit.
    #[wasm_bindgen(getter = auditSubsetLimit)]
    pub fn audit_subset_limit_js(&self) -> u32 {
        self.settings.audit_subset_limit
    }
    #[wasm_bindgen(setter = auditSubsetLimit)]
    pub fn set_audit_subset_limit(&mut self, value: u32) {
        self.settings.audit_subset_limit = value;
        self.settings.clamp_limits();
    }

    /// Wall-clock deadline for e_axfilter, in seconds.
    #[wasm_bindgen(getter = selectionTimeLimitSecs)]
    pub fn selection_time_limit_secs_js(&self) -> u32 {
        self.settings.selection_time_limit_secs
    }
    #[wasm_bindgen(setter = selectionTimeLimitSecs)]
    pub fn set_selection_time_limit_secs(&mut self, value: u32) {
        self.settings.selection_time_limit_secs = value;
        self.settings.clamp_limits();
    }

    /// Extra Vampire CLI text appended after the fixed arguments (Vampire
    /// backend only; later flags win).
    #[wasm_bindgen(getter = vampireArgs)]
    pub fn vampire_args_js(&self) -> String {
        self.settings.vampire_args.clone()
    }
    #[wasm_bindgen(setter = vampireArgs)]
    pub fn set_vampire_args(&mut self, v: String) {
        self.settings.vampire_args = v;
    }

    /// Keep the problem text handed to the external backend on the last run.
    /// Filtered audits retain the input used to generate subsets.
    #[wasm_bindgen(getter = keepTptp)]
    pub fn keep_tptp_js(&self) -> bool {
        self.settings.keep_tptp
    }
    #[wasm_bindgen(setter = keepTptp)]
    pub fn set_keep_tptp(&mut self, v: bool) {
        self.settings.keep_tptp = v;
    }

    /// Wall-clock budget in seconds (0 = unlimited; the step cap still bounds it).
    #[wasm_bindgen(getter = timeLimitSecs)]
    pub fn time_limit_secs(&self) -> u32 {
        self.settings.native.time_limit_secs as u32
    }
    #[wasm_bindgen(setter = timeLimitSecs)]
    pub fn set_time_limit_secs(&mut self, v: u32) {
        self.settings.native.time_limit_secs = v as u64;
    }

    /// Maximum given-clause steps before the loop gives up.
    #[wasm_bindgen(getter = maxSteps)]
    pub fn max_steps(&self) -> u32 {
        self.settings.native.max_steps as u32
    }
    #[wasm_bindgen(setter = maxSteps)]
    pub fn set_max_steps(&mut self, v: u32) {
        self.settings.native.max_steps = v as usize;
    }

    /// Maximum literals per retained clause.
    #[wasm_bindgen(getter = maxLits)]
    pub fn max_lits(&self) -> u32 {
        self.settings.native.max_lits as u32
    }
    #[wasm_bindgen(setter = maxLits)]
    pub fn set_max_lits(&mut self, v: u32) {
        self.settings.native.max_lits = v as usize;
    }

    /// Run forward-closure over the theory before the given-clause loop.
    #[wasm_bindgen(getter = forwardClose)]
    pub fn forward_close(&self) -> bool {
        self.settings.native.forward_close
    }
    #[wasm_bindgen(setter = forwardClose)]
    pub fn set_forward_close(&mut self, v: bool) {
        self.settings.native.forward_close = v;
    }

    /// Populate the `proof` array on a `Proved` result.
    #[wasm_bindgen(getter = wantProof)]
    pub fn want_proof(&self) -> bool {
        self.settings.native.want_proof
    }
    #[wasm_bindgen(setter = wantProof)]
    pub fn set_want_proof(&mut self, v: bool) {
        self.settings.native.want_proof = v;
    }

    /// Emit phase-timing spans into `raw_output`.
    #[wasm_bindgen(getter)]
    pub fn profile(&self) -> bool {
        self.settings.native.profile
    }
    #[wasm_bindgen(setter)]
    pub fn set_profile(&mut self, v: bool) {
        self.settings.native.profile = v;
    }

    /// SInE selection budget, as a percentage (0-100) of the KB's total
    /// axiom count -- how much of the ontology a query-relevant selection is
    /// allowed to admit. `null`/`undefined` (the default) uses the engine's
    /// own default budget (a fixed axiom count, not a percentage -- see
    /// `SineParams::default`) instead of a KB-relative one; `100` emits the
    /// whole KB with no selection. Applies to BOTH the
    /// native backend, Vampire, and E, as the autoscaling loop's starting
    /// budget (it may still widen from there).
    #[wasm_bindgen(getter = selectionTolerancePct)]
    pub fn selection_tolerance_pct(&self) -> Option<f64> {
        self.settings.selection_tolerance_pct
    }
    #[wasm_bindgen(setter = selectionTolerancePct)]
    pub fn set_selection_tolerance_pct(&mut self, v: Option<f64>) {
        self.settings.selection_tolerance_pct = v;
    }

    /// SInE selection parameters (`SineParams`, snake_case keys:
    /// `tolerance`, `depth_limit`, `auto_budget`, `select_all`, `autoscale`),
    /// applied to both backends. The setter takes a partial object over the
    /// defaults (`null` resets); a set
    /// [`selectionTolerancePct`](Self::selection_tolerance_pct) still
    /// overrides the budget.
    #[wasm_bindgen(getter = selection)]
    pub fn selection_js(&self) -> Result<JsValue, JsValue> {
        to_plain_js(&self.settings.native.selection)
    }
    #[wasm_bindgen(setter = selection)]
    pub fn set_selection_js(&mut self, v: JsValue) -> Result<(), JsValue> {
        self.settings.native.selection = from_partial_js(v, "selection")?;
        Ok(())
    }

    /// The native prover's search strategy (`Strategy`, snake_case keys),
    /// the same object the CLI's `--strategy` JSON file holds. The setter
    /// takes a partial object over the default strategy (`null` resets);
    /// Vampire ignores it.
    #[wasm_bindgen(getter = strategy)]
    pub fn strategy_js(&self) -> Result<JsValue, JsValue> {
        to_plain_js(&self.settings.native.strategy)
    }
    #[wasm_bindgen(setter = strategy)]
    pub fn set_strategy_js(&mut self, v: JsValue) -> Result<(), JsValue> {
        self.settings.native.strategy = from_partial_js(v, "strategy")?;
        Ok(())
    }

    /// The default [`selection`](Self::selection_js) object.
    #[wasm_bindgen(js_name = selectionDefaults)]
    pub fn selection_defaults() -> Result<JsValue, JsValue> {
        to_plain_js(&SineParams::default())
    }

    /// The built-in native strategies as `{ name, strategy }[]`: the shipping
    /// default first, then the portfolio lanes and the TPTP regime.
    #[wasm_bindgen(js_name = strategyPresets)]
    pub fn strategy_presets() -> Result<JsValue, JsValue> {
        to_plain_js(&ProverSettings::strategy_presets())
    }
}

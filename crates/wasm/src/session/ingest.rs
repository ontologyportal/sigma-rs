// crates/wasm/src/session/ingest.rs
//
// Loading KIF into the KB and managing session assertions -- the wasm face
// of the SDK's `session/ingest.rs` (fetch-based `Source` handling lives in
// the JS facade, which hands the fetched text down to these).

use wasm_bindgen::prelude::*;

use super::Session;

#[wasm_bindgen]
impl Session {
    /// Load KIF text into the KB under `file_tag` as **axioms**.
    ///
    /// The native prover searches over a promoted axiom base, so this loads the
    /// text and then promotes it into the axiomatic theory
    /// (`make_session_axiomatic`) -- the loaded KIF becomes background theory
    /// every subsequent [`ask`](Session::ask) sees.
    ///
    /// Returns a JSON array of error strings, or an empty array on success.
    #[wasm_bindgen(js_name = loadKif)]
    pub fn load_kif(&mut self, kif_text: &str, file_tag: &str) -> Result<JsValue, JsValue> {
        let mut session_guard = self.session.write().expect("kb lock not poisoned");
        let inner = session_guard.kb_mut();
        let result = inner.load_and_promote(
            sigmakee_rs_core::SourceFile::kif(
                std::path::PathBuf::from(file_tag),
                kif_text.to_string(),
            ),
            file_tag,
        );
        let errors: Vec<String> = result
            .diagnostics
            .iter()
            .map(|e: &sigmakee_rs_core::Diagnostic| e.to_string())
            .collect();
        serde_wasm_bindgen::to_value(&errors).map_err(|e| JsValue::from_str(&e.to_string()))
    }

    /// Load KIF under `file_tag` WITHOUT promoting it to axioms.
    ///
    /// Enables search / man pages / editing immediately (they read the ingested
    /// store); proving and the full man-page taxonomy require a later
    /// [`promote`](Session::promote). Returns parse-error strings ([] on success).
    #[wasm_bindgen(js_name = ingest)]
    pub fn ingest(&mut self, kif_text: &str, file_tag: &str) -> Result<JsValue, JsValue> {
        let mut session_guard = self.session.write().expect("kb lock not poisoned");
        let inner = session_guard.kb_mut();
        let result = inner.load(
            sigmakee_rs_core::SourceFile::kif(
                std::path::PathBuf::from(file_tag),
                kif_text.to_string(),
            ),
            file_tag,
        );
        let errors: Vec<String> = result
            .diagnostics
            .iter()
            .map(|e: &sigmakee_rs_core::Diagnostic| e.to_string())
            .collect();
        serde_wasm_bindgen::to_value(&errors).map_err(|e| JsValue::from_str(&e.to_string()))
    }

    /// Promote a previously-[`ingest`](Session::ingest)ed source into the axiom
    /// base (`make_session_axiomatic`) -- the deferred, heavier step that enables
    /// proving. Returns error strings ([] on success).
    #[wasm_bindgen(js_name = promote)]
    pub fn promote(&mut self, file_tag: &str) -> Result<JsValue, JsValue> {
        let mut session_guard = self.session.write().expect("kb lock not poisoned");
        let inner = session_guard.kb_mut();
        let mut errors: Vec<String> = Vec::new();
        if let Err(e) = inner.make_session_axiomatic(file_tag) {
            errors.push(format!("promote failed: {:?}", e));
        }
        serde_wasm_bindgen::to_value(&errors).map_err(|e| JsValue::from_str(&e.to_string()))
    }

    /// Promote previously-ingested sources (by tag) into the axiom base in one
    /// step, which also validates the base KB, so its findings
    /// ([`validate`](Session::validate)) are current afterwards. Returns error
    /// strings ([] on success).
    #[wasm_bindgen(js_name = promoteAll)]
    pub fn promote_all(&mut self, file_tags: Vec<String>) -> Result<JsValue, JsValue> {
        let mut session_guard = self.session.write().expect("kb lock not poisoned");
        let tags: Vec<&str> = file_tags.iter().map(String::as_str).collect();
        let errors: Vec<String> = session_guard
            .kb_mut()
            .promote_sessions(&tags)
            .into_iter()
            .map(|e| format!("promote failed: {e:?}"))
            .collect();
        serde_wasm_bindgen::to_value(&errors).map_err(|e| JsValue::from_str(&e.to_string()))
    }

    /// Remove assertions for a specific session only.
    #[wasm_bindgen(js_name = flushSession)]
    pub fn flush_session(&mut self, session: &str) {
        let mut session_guard = self.session.write().expect("kb lock not poisoned");
        let inner = session_guard.kb_mut();
        inner.flush_session(session);
    }

    /// Load the WordNet-SUMO lexicon from the contents of the four
    /// `WordNetMappings30-*.txt` files. To be WASM safe the browser
    /// fetches the bytes and passes strings here. `indexSense`
    /// (most-frequent-sense ordering) and `exceptions` (`noun.exc` +
    /// `verb.exc` concatenated) are optional refinements. `firstNames` is
    /// `FirstNames.csv`, the proper names CELT reads as Humans (and their
    /// genders, for "he"/"she").
    /// Returns the number of synsets indexed.
    #[allow(
        clippy::too_many_arguments,
        reason = "wasm_bindgen export; positional args mirror the WordNetFiles fields"
    )]
    #[wasm_bindgen(js_name = loadWordNet)]
    pub fn load_wordnet(
        &mut self,
        noun: &str,
        verb: &str,
        adj: &str,
        adv: &str,
        index_sense: Option<String>,
        exceptions: Option<String>,
        first_names: Option<String>,
    ) -> u32 {
        self.first_names = first_names
            .as_deref()
            .map(sigmakee_rs_core::celt::name_genders_from_csv)
            .unwrap_or_default();
        let wn = sigmakee_rs_sdk::lexicon::from_texts(
            [noun, verb, adj, adv],
            index_sense.as_deref(),
            exceptions.as_deref(),
        );
        let n = wn.len() as u32;
        let mut session_guard = self.session.write().expect("kb lock not poisoned");
        session_guard.set_lexicon(Some(std::sync::Arc::new(wn)));
        n
    }

    /// Drop the currently installed WordNet lexicon, if any -- the inverse
    /// of [`loadWordNet`](Session::load_wordnet). Subsequent
    /// [`search`](Session::search) calls stop returning WordNet hits, same
    /// as if none had ever been loaded. A no-op if none was loaded.
    #[wasm_bindgen(js_name = clearWordNet)]
    pub fn clear_wordnet(&mut self) {
        let mut session_guard = self.session.write().expect("kb lock not poisoned");
        session_guard.set_lexicon(None);
        self.first_names.clear();
    }
}

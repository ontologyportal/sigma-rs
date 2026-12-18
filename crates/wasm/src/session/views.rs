// crates/wasm/src/session/views.rs
//
// Query projections: search / man pages / taxonomy / stats / NL rendering /
// pattern lookup -- the wasm face of the SDK's `session/views.rs` ops.

use sigmakee_rs_sdk::{man_kind_from_str, SearchOpts, TaxConstraint};
use wasm_bindgen::prelude::*;

use crate::types::to_js;

use super::Session;

#[wasm_bindgen]
impl Session {
    /// Pattern-based lookup.  Returns a JSON array of matched sentence strings.
    #[wasm_bindgen]
    pub fn lookup(&self, pattern: &str) -> Result<JsValue, JsValue> {
        let session_guard = self.session.read().expect("kb lock not poisoned");
        let inner = session_guard.kb();
        let sids = inner.lookup(pattern);
        let results: Vec<String> = sids
            .iter()
            .map(|&sid| inner.sentence_kif_str(sid))
            .collect();
        serde_wasm_bindgen::to_value(&results).map_err(|e| JsValue::from_str(&e.to_string()))
    }

    /// Full-text / symbol search over the KB. `kind` filters by
    /// `"class"|"relation"|"function"|"predicate"|"instance"|"individual"`,
    /// `language` by tag (e.g. `"EnglishLanguage"`), `limit` caps results.
    /// With a lexicon loaded ([`loadWordNet`](Session::load_wordnet)),
    /// results include WordNet synonym hits (`source: "wn"`); `wordnetOnly:
    /// true` returns only those. `taxonomy` ANDs a list of taxonomic
    /// constraints (all satisfied to keep a hit), each one of
    /// `{subclassOf}`/`{instanceOf}`/`{rangeOf}`/`{rangeSubclassOf}` keyed to
    /// a class name, e.g. `[{subclassOf: "Animal"}]` -- `undefined`/`null`/
    /// `[]` means unconstrained. `subclassOf`/`instanceOf` are also
    /// expressible inline in `query` itself (`-subclass->Class` /
    /// `-instance->Class`); a non-empty `taxonomy` here wins over that
    /// inline form rather than combining with it. Returns `{ symbol, kinds,
    /// source, language, text, sense, rank }[]`.
    #[wasm_bindgen]
    pub fn search(
        &self,
        query: &str,
        kind: Option<String>,
        language: Option<String>,
        limit: Option<u32>,
        wordnet_only: Option<bool>,
        taxonomy: JsValue,
    ) -> Result<JsValue, JsValue> {
        let taxonomy: Vec<TaxConstraint> = if taxonomy.is_undefined() || taxonomy.is_null() {
            Vec::new()
        } else {
            serde_wasm_bindgen::from_value(taxonomy)
                .map_err(|e| JsValue::from_str(&format!("invalid taxonomy: {e}")))?
        };
        let session_guard = self.session.read().expect("kb lock not poisoned");
        let opts = SearchOpts {
            kind: kind.as_deref().and_then(man_kind_from_str),
            language: language.as_deref(),
            limit: limit.map(|n| n as usize),
            taxonomy,
            lexicon: None, // overridden by `search_view` from the session's own installed lexicon
            wordnet_only: wordnet_only.unwrap_or(false),
        };
        to_js(&session_guard.search_view(query, &opts))
    }

    /// WordNet<->KB diagnostics report over this session's installed
    /// lexicon and current KB: mapping-kind counts, synsets with no SUMO
    /// mapping, synsets mapped to a term not in the loaded KB, loaded KB
    /// terms with no WordNet synset, and hypernym/taxonomy mismatches. Each
    /// itemized report capped at `limit` rows. Returns `null` if no
    /// lexicon is installed ([`loadWordNet`](Session::load_wordnet)).
    #[wasm_bindgen(js_name = wordnetDiagnostics)]
    pub fn wordnet_diagnostics(&self, limit: u32) -> Result<JsValue, JsValue> {
        let session_guard = self.session.read().expect("kb lock not poisoned");
        to_js(&session_guard.wordnet_diagnostics_view(limit as usize))
    }

    /// Synsets for the WordNet mapping editor: one page (`offset`, `limit`)
    /// of the matches as `{ items, total }`. An empty `query` browses every
    /// synset; with `byTerm`, every synset anchored to SUMO term `query`;
    /// otherwise `query` is a synset id (`02084071`, `02084071-n`) or a word
    /// (its senses, else the senses of every lemma it prefixes). `kinds`
    /// keeps synsets with an anchor of one of the named kinds (`equivalent`,
    /// `subsuming`, `instance`, `anti_equivalent`, `anti_subsuming`,
    /// `anti_instance`, `other`) or with none (`unmapped`); `pos` keeps one
    /// part of speech; `exact` keeps a word's own senses only, without the
    /// longer lemmas or nearby spellings looked up when it has none. Each
    /// item is `{ id, pos, offset, label, words, gloss, mappings: {term,
    /// suffix}[], file, line }`.
    #[allow(
        clippy::too_many_arguments,
        reason = "wasm_bindgen export; positional args mirror the JS SDK's wordnetSenses options"
    )]
    #[wasm_bindgen(js_name = wordnetSenses)]
    pub fn wordnet_senses(
        &self,
        query: &str,
        by_term: bool,
        kinds: Option<Vec<String>>,
        pos: Option<String>,
        offset: u32,
        limit: u32,
        exact: Option<bool>,
    ) -> Result<JsValue, JsValue> {
        let filter = sigmakee_rs_sdk::WordNetSenseFilter {
            by_term,
            kinds: kinds.unwrap_or_default(),
            pos,
            offset: offset as usize,
            limit: limit as usize,
            exact: exact.unwrap_or(false),
        };
        let session_guard = self.session.read().expect("kb lock not poisoned");
        to_js(&session_guard.wordnet_senses_view(query, &filter))
    }

    /// Structured "man page" for a symbol: kinds, documentation, taxonomy
    /// (parents/children), signature (arity/domains/range), and the full
    /// list of referencing formulas. Returns `null` if the symbol is unknown.
    #[wasm_bindgen]
    pub fn manpage(&self, symbol: &str) -> Result<JsValue, JsValue> {
        let session_guard = self.session.read().expect("kb lock not poisoned");
        match session_guard.manpage_detail(symbol) {
            Some(detail) => to_js(&detail),
            None => Ok(JsValue::NULL),
        }
    }

    /// Direct taxonomy edges of `symbol` -- `{ parents, children }` -- without
    /// the man page's reference scan. Powers lazy taxonomy-tree expansion.
    #[wasm_bindgen]
    pub fn taxonomy(&self, symbol: &str) -> Result<JsValue, JsValue> {
        let session_guard = self.session.read().expect("kb lock not poisoned");
        to_js(&session_guard.taxonomy_view(symbol))
    }

    /// Every root sentence of every loaded file, once each, as a term tree:
    /// each term is `{Sym}`, `{Var: {name, index, row}}`, `{Str}`, `{Num}`,
    /// `{Op}` or `{List: [...]}`.
    #[wasm_bindgen(js_name = rootSentences)]
    pub fn root_sentences(&self) -> Result<JsValue, JsValue> {
        let session_guard = self.session.read().expect("kb lock not poisoned");
        to_js(&session_guard.root_sentences_view())
    }

    /// The source text and position of each root sentence --
    /// `{kif, file, line}` -- in the same order as `rootSentences`.
    #[wasm_bindgen(js_name = rootSentenceSources)]
    pub fn root_sentence_sources(&self) -> Result<JsValue, JsValue> {
        let session_guard = self.session.read().expect("kb lock not poisoned");
        to_js(&session_guard.root_sentence_sources())
    }

    /// The kinds of `symbol` as `manpage` lists them (`class`, `function`,
    /// `predicate`, ...), without the man page's reference scan.
    #[wasm_bindgen(js_name = symbolKinds)]
    pub fn symbol_kinds(&self, symbol: &str) -> Vec<String> {
        let session_guard = self.session.read().expect("kb lock not poisoned");
        session_guard.symbol_kinds(symbol)
    }

    /// `true` when `ancestor` is somewhere in `symbol`'s taxonomy.
    #[wasm_bindgen(js_name = hasAncestor)]
    pub fn has_ancestor(&self, symbol: &str, ancestor: &str) -> bool {
        let session_guard = self.session.read().expect("kb lock not poisoned");
        session_guard.has_ancestor(symbol, ancestor)
    }

    /// The `(instance ? NaturalLanguage)` symbols with renderable content,
    /// each labeled from its `termFormat` (falling back to the bare symbol
    /// name). Sorted by label; a lone `EnglishLanguage` placeholder when the
    /// KB documents nothing. Powers the UI language selector.
    #[wasm_bindgen(js_name = naturalLanguages)]
    pub fn natural_languages(&self) -> Result<JsValue, JsValue> {
        let session_guard = self.session.read().expect("kb lock not poisoned");
        to_js(&session_guard.natural_languages_view())
    }

    /// Natural-language paraphrase of a single KIF formula in `language`. Empty
    /// when the KIF doesn't parse to a statement. When `generic_vars` is set,
    /// variables render as generic noun phrases ("an entity" / "the entity")
    /// instead of `?Var`.
    #[wasm_bindgen(js_name = renderNl)]
    pub fn render_nl(&self, kif: &str, language: &str, generic_vars: bool) -> String {
        let session_guard = self.session.read().expect("kb lock not poisoned");
        session_guard.render_nl(kif, language, generic_vars)
    }

    /// Summary counts describing the loaded KB, for an overview page.
    ///
    /// Returns `{ files, symbols, axioms, rules }`:
    /// * `symbols` -- interned names a reader would recognise: KIF variables
    ///   (`?x` / `@row`) and the prover's skolem constants are excluded;
    /// * `axioms` -- top-level formulas contributed by the loaded files;
    /// * `rules` -- those whose top-level connective is `=>` or `<=>`.
    #[wasm_bindgen]
    pub fn stats(&self) -> Result<JsValue, JsValue> {
        let session_guard = self.session.read().expect("kb lock not poisoned");
        to_js(&session_guard.stats_view())
    }

    /// One file's edit-relevant KB footprint -- axiom count and type
    /// breakdown (documentation/typing/conditionals/facts), term count,
    /// terms unique to the file, and the other loaded files it depends on.
    /// `null` when `file` has no root sentences.
    #[wasm_bindgen(js_name = fileStats)]
    pub fn file_stats(&self, file: &str) -> Result<JsValue, JsValue> {
        let session_guard = self.session.read().expect("kb lock not poisoned");
        to_js(&session_guard.file_stats_view(file))
    }
}

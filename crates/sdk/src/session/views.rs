// crates/sdk/src/session/views.rs
//
// FFI-safe view projections of core results.
//
// Core types carry `SentenceId`/`SymbolId` fields -- u64 content hashes that
// overflow JavaScript's safe-integer range -- and their `Serialize` impls
// double as the bincode snapshot encoding, so they cannot be reshaped for a
// JS consumer.  Each view here is a curated serde struct of boundary-safe
// types (String/usize/bool/f32) built from `(core value, &kb)`, with ids
// resolved to names, rendered KIF text, or source locations.  The wasm crate
// (and any future IDE/RPC facade) serializes these directly.
//
// Field names are part of the wire contract consumed by the web front end --
// do not rename or add `rename_all` attributes.

use sigmakee_rs_core::{
    parse_document, Diagnostic, DiagnosticSource, Element, KnowledgeBase, Literal, ManKind,
    ManPage, Parser, SearchHit, SentenceForm, SentenceId, TopLayer, DEFAULT_LANGUAGE,
    NATURAL_LANGUAGE_CLASS,
};

#[cfg(any(feature = "external-prover", feature = "native-prover"))]
use sigmakee_rs_core::{
    AstKif as _, ConvertedStmt, EmitResult, Emitter, KifProofStep, ProverStatus, Span, TptpLang,
};

use super::Session;

// -- Diagnostics ---------------------------------------------------------------

/// A boundary-safe diagnostic: severity/kind/code/message plus the source
/// location (`file`, 1-based `line`/`col` and end position) from the
/// diagnostic's span.  The internal sentence-id list is dropped.
#[derive(serde::Serialize)]
pub struct DiagnosticView {
    pub severity: String,
    pub kind: String,
    pub code: String,
    pub message: String,
    pub file: String,
    pub line: u32,
    pub col: u32,
    pub end_line: u32,
    pub end_col: u32,
}

impl From<&Diagnostic> for DiagnosticView {
    fn from(d: &Diagnostic) -> Self {
        Self {
            severity: d.severity.as_str().to_string(),
            kind: d.kind.to_string(),
            code: d.code.to_string(),
            message: d.message.clone(),
            file: d.range.file.to_string(),
            line: d.range.line,
            col: d.range.col,
            end_line: d.range.end_line,
            end_col: d.range.end_col,
        }
    }
}

impl DiagnosticView {
    /// Project a diagnostics slice wholesale.
    pub fn from_slice(diags: &[Diagnostic]) -> Vec<Self> {
        diags.iter().map(Self::from).collect()
    }
}

/// Paired findings from [`Session::validate_scratch`]: the assertions'
/// diagnostics and the query's, in one boundary-safe object.
#[derive(serde::Serialize)]
pub struct ScratchValidationView {
    pub assertions: Vec<DiagnosticView>,
    pub query: Vec<DiagnosticView>,
}

// -- Search --------------------------------------------------------------------

/// One labeled contribution to a [`SearchHitView::rank`] score -- the
/// boundary-safe projection of [`sigmakee_rs_core::RankComponent`].
#[derive(serde::Serialize)]
pub struct RankComponentView {
    pub label: String,
    pub value: f32,
}

impl From<&sigmakee_rs_core::RankComponent> for RankComponentView {
    fn from(c: &sigmakee_rs_core::RankComponent) -> Self {
        Self {
            label: c.label.to_string(),
            value: c.value,
        }
    }
}

/// One WordNet synset anchored to a SUMO symbol -- e.g. for `Canine`:
/// `{ words: "dog, domestic dog, Canis familiaris", pos: "n", mapping:
/// "subsuming", suffix: "+", gloss: "a member of the genus Canis..." }`
/// (`words` has the mapping files' own underscored multi-word lemmas, e.g.
/// `domestic_dog`, converted to spaces for display).
/// Every synset anchored to the symbol is listed (see
/// [`SearchHitView::wordnet`] / [`ManPageDetail::wordnet`]), independent of
/// any particular search query -- unlike [`SearchHitView::sense`] (one
/// specific matched sense on a WordNet-*sourced* hit), this is the full
/// reverse mapping, shown for every symbol that has one regardless of how
/// it was found.
#[derive(serde::Serialize)]
pub struct WordNetMappingView {
    /// The synset's id, `"<offset>-<pos>"` (see [`WordNetSenseView::id`]).
    pub id: String,
    /// The synset's word(s) (near-synonyms share one synset), comma-joined.
    pub words: String,
    /// WordNet part-of-speech tag: `"n"`, `"v"`, `"a"`, or `"r"`.
    pub pos: String,
    /// How this synset is anchored to the symbol: `"equivalent"`,
    /// `"subsuming"`, `"instance"`, or `"other"`.
    pub mapping: String,
    /// The mapping-kind suffix in the mappings files' own notation (`=`,
    /// `+`, `@`, or another character), for compact rendering.
    pub suffix: String,
    /// The synset's gloss (definition), e.g. `"a domesticated carnivorous
    /// mammal..."`.
    pub gloss: String,
}

/// Every WordNet synset anchored to `symbol`, boundary-safe -- the reverse
/// lookup behind [`SearchHitView::wordnet`] / [`ManPageDetail::wordnet`].
/// Empty when no lexicon is loaded or `symbol` has no WordNet mapping.
#[cfg(feature = "lexicon")]
fn wordnet_mappings_for(
    wn: &sigmakee_rs_core::lexicon::WordNet,
    symbol: &str,
) -> Vec<WordNetMappingView> {
    use sigmakee_rs_core::lexicon::MappingKind;
    let mapping_label = |k: MappingKind| match k {
        MappingKind::Equivalent => "equivalent",
        MappingKind::Subsuming => "subsuming",
        MappingKind::Instance => "instance",
        MappingKind::Other(_) => "other",
    };
    wn.synsets_of_term(symbol)
        .into_iter()
        .flat_map(|synset| {
            synset
                .sumo
                .iter()
                .filter(move |a| a.term == symbol)
                .map(move |anchor| WordNetMappingView {
                    id: synset.id().to_string(),
                    words: synset
                        .words
                        .iter()
                        .map(|w| w.replace('_', " "))
                        .collect::<Vec<_>>()
                        .join(", "),
                    pos: synset.pos.as_char().to_string(),
                    mapping: mapping_label(anchor.kind).to_string(),
                    suffix: anchor.kind.suffix().to_string(),
                    gloss: synset.gloss.clone(),
                })
        })
        .collect()
}

/// One `&%Term<suffix>` anchor on a [`WordNetSenseView`].
#[cfg(feature = "lexicon")]
#[derive(serde::Serialize)]
pub struct WordNetAnchorView {
    pub term: String,
    /// The mapping-kind suffix in the mappings files' own notation (`=`,
    /// `+`, `@`, or another character).
    pub suffix: String,
}

/// One synset as the WordNet mapping editor shows it: identity, words,
/// gloss, every SUMO anchor, and the record's location in its mapping file.
#[cfg(feature = "lexicon")]
#[derive(serde::Serialize)]
pub struct WordNetSenseView {
    /// `"<offset>-<pos>"`, e.g. `"02084071-n"` -- unique across the four files.
    pub id: String,
    /// WordNet part-of-speech tag: `"n"`, `"v"`, `"a"`, or `"r"`.
    pub pos: String,
    /// The synset's 8-digit offset, zero-padded as in the mapping files.
    pub offset: String,
    /// Sense tag (`"dog#n#1"`) when found by word; empty for term/id lookups.
    pub label: String,
    /// Surface words, underscores converted to spaces.
    pub words: Vec<String>,
    pub gloss: String,
    pub mappings: Vec<WordNetAnchorView>,
    /// The `WordNetMappings30-*.txt` file this record came from.
    pub file: String,
    /// 1-based line number within `file`.
    pub line: u32,
}

#[cfg(feature = "lexicon")]
impl WordNetSenseView {
    fn new(synset: &sigmakee_rs_core::lexicon::Synset, label: String) -> Self {
        let pos = synset.pos.as_char();
        Self {
            id: synset.id().to_string(),
            pos: pos.to_string(),
            offset: format!("{:08}", synset.offset),
            label,
            words: synset.words.iter().map(|w| w.replace('_', " ")).collect(),
            gloss: synset.gloss.clone(),
            mappings: synset
                .sumo
                .iter()
                .map(|a| WordNetAnchorView {
                    term: a.term.clone(),
                    suffix: a.kind.suffix().to_string(),
                })
                .collect(),
            file: synset.span.file.to_string(),
            line: synset.span.line,
        }
    }
}

/// Parse a synset id query: `02084071`, `02084071-n`, or `02084071n`. A bare
/// offset yields every part of speech, since offsets are only unique per file.
#[cfg(feature = "lexicon")]
fn parse_synset_query(query: &str) -> Option<Vec<sigmakee_rs_core::lexicon::SynsetId>> {
    use sigmakee_rs_core::lexicon::{Pos, SynsetId};
    let digits = query
        .find(|c: char| !c.is_ascii_digit())
        .unwrap_or(query.len());
    if digits == 0 {
        return None;
    }
    let offset: u32 = query[..digits].parse().ok()?;
    let rest = query[digits..].trim_start_matches('-');
    let poses = match rest.chars().collect::<Vec<_>>().as_slice() {
        [] => vec![Pos::Noun, Pos::Verb, Pos::Adj, Pos::Adv],
        [c] => vec![Pos::from_ss_type(c.to_ascii_lowercase())?],
        _ => return None,
    };
    Some(
        poses
            .into_iter()
            .map(|pos| SynsetId { pos, offset })
            .collect(),
    )
}

/// Lookup options for [`Session::wordnet_senses_view`].
#[cfg(feature = "lexicon")]
#[derive(Debug, Clone, Default)]
pub struct WordNetSenseFilter {
    /// Treat the query as a SUMO term and list the synsets anchored to it.
    pub by_term: bool,
    /// Keep only synsets with an anchor of one of these kinds (see
    /// [`mapping_kind_name`]), or with none when `"unmapped"` is listed.
    /// Empty keeps everything.
    pub kinds: Vec<String>,
    /// Keep only this part of speech (`"n"`, `"v"`, `"a"`, `"r"`).
    pub pos: Option<String>,
    /// Matches to skip, for paging.
    pub offset: usize,
    /// Most matches to return.
    pub limit: usize,
    /// Only the word's own senses: when it has none, no longer lemmas it
    /// prefixes and no nearby spellings.
    pub exact: bool,
}

/// The [`WordNetSenseFilter::kinds`] name of a mapping kind, matching the
/// diagnostics report's count names.
#[cfg(feature = "lexicon")]
fn mapping_kind_name(kind: sigmakee_rs_core::lexicon::MappingKind) -> &'static str {
    use sigmakee_rs_core::lexicon::MappingKind;
    match kind {
        MappingKind::Equivalent => "equivalent",
        MappingKind::Subsuming => "subsuming",
        MappingKind::Instance => "instance",
        MappingKind::Other(':') => "anti_equivalent",
        MappingKind::Other('[') => "anti_subsuming",
        MappingKind::Other(']') => "anti_instance",
        MappingKind::Other(_) => "other",
    }
}

#[cfg(feature = "lexicon")]
fn sense_passes(synset: &sigmakee_rs_core::lexicon::Synset, filter: &WordNetSenseFilter) -> bool {
    if let Some(pos) = filter.pos.as_deref() {
        if !pos.is_empty() && !pos.starts_with(synset.pos.as_char()) {
            return false;
        }
    }
    if filter.kinds.is_empty() {
        return true;
    }
    let wants = |name: &str| filter.kinds.iter().any(|k| k == name);
    if synset.sumo.is_empty() {
        wants("unmapped")
    } else {
        synset.sumo.iter().any(|a| wants(mapping_kind_name(a.kind)))
    }
}

/// Candidate synsets for `query` before filtering, each with its sense label
/// (empty unless found by word) -- see [`Session::wordnet_senses_view`].
#[cfg(feature = "lexicon")]
fn sense_candidates<'a>(
    wn: &'a sigmakee_rs_core::lexicon::WordNet,
    query: &str,
    by_term: bool,
    exact: bool,
) -> Vec<(&'a sigmakee_rs_core::lexicon::Synset, String)> {
    let unlabeled = |s| (s, String::new());
    if query.is_empty() {
        let mut all: Vec<_> = wn.synsets().collect();
        all.sort_by_key(|s| (s.pos, s.offset));
        return all.into_iter().map(unlabeled).collect();
    }
    if by_term {
        return wn
            .synsets_of_term(query)
            .into_iter()
            .map(unlabeled)
            .collect();
    }
    if let Some(ids) = parse_synset_query(query) {
        return ids
            .into_iter()
            .filter_map(|id| wn.synset(id))
            .map(unlabeled)
            .collect();
    }
    let own = wn.senses(query);
    if !own.is_empty() || exact {
        return own.iter().map(|s| (s.synset, s.label())).collect();
    }
    let prefix = query.to_lowercase().replace(' ', "_");
    let mut lemmas: Vec<&str> = wn.lemmas().filter(|l| l.starts_with(&prefix)).collect();
    lemmas.sort_by(|a, b| a.len().cmp(&b.len()).then(a.cmp(b)));
    if lemmas.is_empty() {
        lemmas = near_spellings(wn, &prefix);
    }
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for lemma in lemmas {
        for sense in wn.senses(lemma) {
            if seen.insert((sense.synset.pos, sense.synset.offset)) {
                out.push((sense.synset, sense.label()));
            }
        }
    }
    out
}

/// Lemmas most nearly spelled like `word` (lower-case, `_` for spaces), for
/// a word WordNet does not know: within one edit for words of up to four
/// letters, two otherwise; closest first, at most five.
#[cfg(feature = "lexicon")]
fn near_spellings<'a>(wn: &'a sigmakee_rs_core::lexicon::WordNet, word: &str) -> Vec<&'a str> {
    const MOST: usize = 5;
    let max = if word.chars().count() <= 4 { 1 } else { 2 };
    let mut near: Vec<(usize, &str)> = wn
        .lemmas()
        .filter(|l| l.len().abs_diff(word.len()) <= max)
        .filter_map(|l| edit_distance_within(word, l, max).map(|d| (d, l)))
        .collect();
    near.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then(a.1.len().cmp(&b.1.len()))
            .then(a.1.cmp(b.1))
    });
    near.into_iter().take(MOST).map(|(_, l)| l).collect()
}

/// The edit distance from `a` to `b` -- insertions, deletions,
/// substitutions and swaps of adjacent letters -- when it is at most `max`.
#[cfg(feature = "lexicon")]
fn edit_distance_within(a: &str, b: &str, max: usize) -> Option<usize> {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.len().abs_diff(b.len()) > max {
        return None;
    }
    let mut before: Vec<usize> = Vec::new();
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    for i in 1..=a.len() {
        let mut row = vec![i; b.len() + 1];
        for j in 1..=b.len() {
            let cost = usize::from(a[i - 1] != b[j - 1]);
            row[j] = (prev[j] + 1).min(row[j - 1] + 1).min(prev[j - 1] + cost);
            if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                row[j] = row[j].min(before[j - 2] + 1);
            }
        }
        if row.iter().min().is_some_and(|&m| m > max) {
            return None;
        }
        before = std::mem::replace(&mut prev, row);
    }
    Some(prev[b.len()]).filter(|&d| d <= max)
}

/// The synsets matching `query` and `filter` -- see
/// [`Session::wordnet_senses_view`].
#[cfg(feature = "lexicon")]
fn wordnet_senses(
    wn: &sigmakee_rs_core::lexicon::WordNet,
    query: &str,
    filter: &WordNetSenseFilter,
) -> CappedView<WordNetSenseView> {
    let matches: Vec<_> = sense_candidates(wn, query.trim(), filter.by_term, filter.exact)
        .into_iter()
        .filter(|(s, _)| sense_passes(s, filter))
        .collect();
    CappedView {
        total: matches.len(),
        items: matches
            .into_iter()
            .skip(filter.offset)
            .take(filter.limit)
            .map(|(s, label)| WordNetSenseView::new(s, label))
            .collect(),
    }
}

// -- WordNet diagnostics ---------------------------------------------------

/// One synset row in a WordNet diagnostics report ([`unmapped_synsets`] /
/// [`missing_terms`] shapes) -- boundary-safe: `words` is comma-joined with
/// underscores converted to spaces, `pos` is the one-letter tag.
///
/// [`unmapped_synsets`]: WordNetDiagnosticsView::unmapped_synsets
/// [`missing_terms`]: WordNetDiagnosticsView::missing_terms
#[cfg(feature = "lexicon")]
#[derive(serde::Serialize)]
pub struct WordNetSynsetRowView {
    pub words: String,
    pub pos: String,
    /// The SUMO anchor's term name -- empty for an
    /// [`WordNetDiagnosticsView::unmapped_synsets`] row, which has none.
    pub term: String,
    /// The mapping-kind suffix (`=`, `+`, `@`, ...) -- empty for an
    /// [`WordNetDiagnosticsView::unmapped_synsets`] row.
    pub suffix: String,
    /// The `WordNetMappings30-*.txt` (or local-extension) file this record
    /// came from, from the synset's [`Span`](sigmakee_rs_core::Span).
    pub file: String,
    /// 1-based line number within `file`.
    pub line: u32,
}

#[cfg(feature = "lexicon")]
impl From<&sigmakee_rs_core::lexicon::diagnostics::UnmappedSynset> for WordNetSynsetRowView {
    fn from(s: &sigmakee_rs_core::lexicon::diagnostics::UnmappedSynset) -> Self {
        Self {
            words: s.words.join(", ").replace('_', " "),
            pos: s.pos.as_char().to_string(),
            term: String::new(),
            suffix: String::new(),
            file: s.span.file.to_string(),
            line: s.span.line,
        }
    }
}

#[cfg(feature = "lexicon")]
impl From<&sigmakee_rs_core::lexicon::diagnostics::MissingTerm> for WordNetSynsetRowView {
    fn from(s: &sigmakee_rs_core::lexicon::diagnostics::MissingTerm) -> Self {
        Self {
            words: s.words.join(", ").replace('_', " "),
            pos: s.pos.as_char().to_string(),
            term: s.term.clone(),
            suffix: s.kind.suffix().to_string(),
            file: s.span.file.to_string(),
            line: s.span.line,
        }
    }
}

/// A loaded KB term with no WordNet synset mapped to it.
#[cfg(feature = "lexicon")]
#[derive(serde::Serialize)]
pub struct WordNetUnsynsetTermView {
    pub symbol: String,
    pub kinds: Vec<String>,
}

#[cfg(feature = "lexicon")]
impl From<&sigmakee_rs_core::lexicon::diagnostics::UnsynsetTerm> for WordNetUnsynsetTermView {
    fn from(t: &sigmakee_rs_core::lexicon::diagnostics::UnsynsetTerm) -> Self {
        Self {
            symbol: t.symbol.clone(),
            kinds: t.kinds.iter().map(|k| k.as_str().to_string()).collect(),
        }
    }
}

/// A noun synset's hypernym edge whose SUMO anchors disagree with the KB's
/// own subclass taxonomy.
#[cfg(feature = "lexicon")]
#[derive(serde::Serialize)]
pub struct WordNetTaxonomyMismatchView {
    pub word: String,
    pub term: String,
    pub hypernym_word: String,
    pub hypernym_term: String,
    /// The `WordNetMappings30-*.txt` file `word`'s (the offending, not the
    /// hypernym's) synset came from -- from its
    /// [`Span`](sigmakee_rs_core::Span).
    pub file: String,
    /// 1-based line number within `file`.
    pub line: u32,
}

#[cfg(feature = "lexicon")]
impl From<&sigmakee_rs_core::lexicon::diagnostics::TaxonomyMismatch>
    for WordNetTaxonomyMismatchView
{
    fn from(m: &sigmakee_rs_core::lexicon::diagnostics::TaxonomyMismatch) -> Self {
        Self {
            word: m.word.clone(),
            term: m.term.clone(),
            hypernym_word: m.hypernym_word.clone(),
            hypernym_term: m.hypernym_term.clone(),
            file: m.span.file.to_string(),
            line: m.span.line,
        }
    }
}

/// A capped report list: `items` holds up to the caller's `limit` rows,
/// `total` is the true count.
#[cfg(feature = "lexicon")]
#[derive(serde::Serialize)]
pub struct CappedView<T> {
    pub items: Vec<T>,
    pub total: usize,
}

#[cfg(feature = "lexicon")]
impl<T, U: for<'a> From<&'a T>> From<&sigmakee_rs_core::lexicon::diagnostics::Capped<T>>
    for CappedView<U>
{
    fn from(c: &sigmakee_rs_core::lexicon::diagnostics::Capped<T>) -> Self {
        Self {
            items: c.items.iter().map(U::from).collect(),
            total: c.total,
        }
    }
}

/// Mapping-kind x part-of-speech counts across the whole lexicon.
#[cfg(feature = "lexicon")]
#[derive(serde::Serialize)]
pub struct WordNetMappingCountsView {
    pub equivalent: usize,
    pub subsuming: usize,
    pub instance: usize,
    pub anti_subsuming: usize,
    pub anti_instance: usize,
    pub anti_equivalent: usize,
    pub nouns: usize,
    pub verbs: usize,
    pub adjectives: usize,
    pub adverbs: usize,
}

/// Boundary-safe WordNet<->KB diagnostics report (see
/// `sigmakee_rs_core::lexicon::diagnostics` for what each field covers and
/// `Session::wordnet_diagnostics_view` for how it's produced).
#[cfg(feature = "lexicon")]
#[derive(serde::Serialize)]
pub struct WordNetDiagnosticsView {
    pub counts: WordNetMappingCountsView,
    pub unmapped_synsets: CappedView<WordNetSynsetRowView>,
    pub missing_terms: CappedView<WordNetSynsetRowView>,
    pub terms_without_synsets: CappedView<WordNetUnsynsetTermView>,
    pub taxonomy_mismatches: CappedView<WordNetTaxonomyMismatchView>,
}

/// A boundary-safe search hit (the internal `sid` is dropped).
#[derive(serde::Serialize)]
pub struct SearchHitView {
    pub symbol: String,
    pub kinds: Vec<String>,
    pub source: String,
    pub language: String,
    pub text: String,
    /// For a WordNet-sourced hit (`source == "wn"`): the sense tag, e.g.
    /// `"dog#n#1+"`. Empty for every other source.
    pub sense: String,
    pub rank: f32,
    /// The named contributions [`rank`](Self::rank) sums to -- see
    /// [`sigmakee_rs_core::SearchHit::rank_breakdown`].
    pub rank_breakdown: Vec<RankComponentView>,
    /// Every WordNet synset anchored to [`symbol`](Self::symbol), regardless
    /// of this hit's own [`source`](Self::source) -- populated by
    /// [`Session::search_view`] when a lexicon is installed, empty
    /// otherwise. Not query-scoped, unlike [`sense`](Self::sense): a hit
    /// found via plain documentation text still lists every sense the
    /// symbol has, if any.
    pub wordnet: Vec<WordNetMappingView>,
}

impl From<&SearchHit> for SearchHitView {
    fn from(h: &SearchHit) -> Self {
        Self {
            symbol: h.symbol.clone(),
            kinds: h.kinds.iter().map(|k| k.as_str().to_string()).collect(),
            source: h.source.as_str().to_string(),
            language: h.language.clone(),
            text: h.text.clone(),
            sense: h.sense.clone(),
            rank: h.rank,
            rank_breakdown: h
                .rank_breakdown
                .iter()
                .map(RankComponentView::from)
                .collect(),
            wordnet: Vec::new(), // filled in by Session::search_view, which has the lexicon
        }
    }
}

impl SearchHitView {
    /// Project a search-result slice wholesale.
    pub fn from_slice(hits: &[SearchHit]) -> Vec<Self> {
        hits.iter().map(Self::from).collect()
    }
}

/// Parse a UI-facing kind filter string (`"class"`, `"relation"`, ...) into a
/// [`ManKind`] for [`SearchOpts`](sigmakee_rs_core::SearchOpts).
pub fn man_kind_from_str(s: &str) -> Option<ManKind> {
    match s.to_ascii_lowercase().as_str() {
        "class" => Some(ManKind::Class),
        "relation" => Some(ManKind::Relation),
        "function" => Some(ManKind::Function),
        "predicate" => Some(ManKind::Predicate),
        "instance" => Some(ManKind::Instance),
        "individual" => Some(ManKind::Individual),
        _ => None,
    }
}

// -- Man page / taxonomy -------------------------------------------------------

/// One documentation / format string in a given language.
#[derive(serde::Serialize)]
pub struct DocView {
    pub language: String,
    pub text: String,
}

/// One taxonomy edge: `relation` names the edge kind (`subclass`,
/// `instance`, ...), `parent` the symbol on the far side (for downward edges
/// that is the *child*, matching [`ManPageDetail::children`]).
#[derive(serde::Serialize)]
pub struct EdgeView {
    pub relation: String,
    pub parent: String,
}

/// A domain/range slot: the class (`None` for an undeclared argument
/// position within the arity), whether the argument is the class itself vs.
/// a subclass position (`domainSubclass` / `rangeSubclass`), and where the
/// declaration comes from -- `"declared"` on the symbol, `"inherited"` from
/// the named `subrelation` ancestor, or `"undeclared"`.
#[derive(serde::Serialize)]
pub struct SortView {
    #[serde(rename = "type")]
    pub class: Option<String>,
    pub subclass: bool,
    pub status: &'static str,
    pub inherited_from: Option<String>,
}

/// One argument-position sort signature entry: a [`SortView`] plus its
/// 1-based `position`. The slot fields are repeated rather than nested or
/// `#[serde(flatten)]`ed: flatten serializes as a map, which
/// `serde_wasm_bindgen` turns into a JS `Map` instead of a plain object.
#[derive(serde::Serialize)]
pub struct DomainView {
    pub position: usize,
    #[serde(rename = "type")]
    pub class: Option<String>,
    pub subclass: bool,
    pub status: &'static str,
    pub inherited_from: Option<String>,
}

impl DomainView {
    fn new(position: usize, sort: Option<SortView>) -> Self {
        let sort = sort.unwrap_or(SortView {
            class: None,
            subclass: false,
            status: "undeclared",
            inherited_from: None,
        });
        DomainView {
            position,
            class: sort.class,
            subclass: sort.subclass,
            status: sort.status,
            inherited_from: sort.inherited_from,
        }
    }
}

/// One formula that references the man-paged symbol: its rendered KIF text
/// plus source location (when the sentence has one -- synthetic/CNF sentences
/// don't). `position` is the symbol's 0-based root-level position in the
/// sentence, or `None` when it only occurs nested inside a sub-sentence.
///
/// `kind` / `arg_pos` classify the formula's top-level shape for the reference
/// filter: `kind` is `"fact"` (a relation atom, possibly under `not`), `"=>"`,
/// `"<=>"`, `"and"`, `"or"`, or `"other"`; for a fact, `arg_pos` is the
/// symbol's argument index in the atom (0 = the relation itself), after
/// peeling one top-level `not`, or `None` when it isn't a direct argument.
#[derive(serde::Serialize)]
pub struct ManPageRefView {
    pub position: Option<usize>,
    pub kif: String,
    pub file: Option<String>,
    pub line: Option<u32>,
    /// `"fact"`, a top-level operator (`"=>"`, `"<=>"`, `"and"`, `"or"`),
    /// `"doc"` (a documentation / termFormat / format sentence),
    /// `"taxonomy"` (a subclass / instance / subrelation / subAttribute
    /// sentence), or `"other"`.
    pub kind: String,
    pub arg_pos: Option<usize>,
    /// The sentence's head relation, when it has one.
    pub head: Option<String>,
    /// For a rule (`=>` / `<=>`): which side(s) the symbol occurs on,
    /// `"antecedent"` and/or `"consequent"`. Empty for every other kind.
    pub roles: Vec<String>,
}

/// The full symbol card, boundary-safe: the human-facing [`ManPage`] fields
/// with the raw `SentenceId`/`SymbolId` reference lists resolved to rendered
/// KIF + source location (see [`ManPageRefView`]) rather than dropped.
///
/// Named `ManPageDetail` (not `*View`) to keep it distinct from
/// [`ManPageView`](crate::ManPageView), the hover/doc-span projection.
#[derive(serde::Serialize)]
pub struct ManPageDetail {
    pub name: String,
    pub kinds: Vec<String>,
    pub documentation: Vec<DocView>,
    /// Every WordNet synset anchored to this symbol -- see
    /// [`SearchHitView::wordnet`]'s doc comment for the shape. Populated by
    /// [`Session::manpage_detail`] when a lexicon is installed, empty
    /// otherwise.
    pub wordnet: Vec<WordNetMappingView>,
    pub term_format: Vec<DocView>,
    pub format: Vec<DocView>,
    /// The image URLs of the symbol's `externalImage` facts.
    pub external_images: Vec<String>,
    pub parents: Vec<EdgeView>,
    pub children: Vec<EdgeView>,
    pub arity: Option<i32>,
    pub domains: Vec<DomainView>,
    pub range: Option<SortView>,
    pub appears_in_count: usize,
    pub consequent_count: usize,
    pub references: Vec<ManPageRefView>,
}

/// Direct taxonomy edges of a symbol, without the man page's reference scan.
/// The lightweight peer of [`ManPageDetail`] for lazily-expanded taxonomy
/// trees.
#[derive(serde::Serialize)]
pub struct TaxonomyView {
    pub parents: Vec<EdgeView>,
    pub children: Vec<EdgeView>,
}

// -- Sentence trees ------------------------------------------------------------

/// One term of a root sentence as a plain tree (see
/// [`Session::root_sentences_view`]): the structure a consumer outside Rust
/// needs to pattern-match KIF without parsing it again.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub enum KifTermView {
    /// A ground symbol.
    Sym(String),
    /// A variable, named without its `?` (or, when `row`, `@`).  `index` is its
    /// ordinal among the distinct scoped variables of the root sentence, so
    /// two occurrences denote the same variable exactly when their indices
    /// match.
    Var { name: String, index: u32, row: bool },
    /// A string literal, surrounding quotes included.
    Str(String),
    /// A numeric literal as written.
    Num(String),
    /// A logical operator keyword (`and`, `=>`, `exists`, ...).
    Op(String),
    /// A parenthesized sentence or quantifier variable list.
    List(Vec<KifTermView>),
}

fn kif_term_list<L: TopLayer>(kb: &KnowledgeBase<L>, sid: SentenceId) -> Option<KifTermView> {
    let s = kb.sentence(sid)?;
    Some(KifTermView::List(
        s.elements.iter().map(|e| kif_term(kb, e)).collect(),
    ))
}

fn kif_term<L: TopLayer>(kb: &KnowledgeBase<L>, el: &Element) -> KifTermView {
    match el {
        Element::Symbol(s) => KifTermView::Sym(s.0.as_str().to_string()),
        Element::Variable {
            name,
            is_row,
            var_index,
            ..
        } => KifTermView::Var {
            name: name.clone(),
            index: *var_index,
            row: *is_row,
        },
        Element::Literal(Literal::Str(s)) => KifTermView::Str(s.clone()),
        Element::Literal(Literal::Number(n)) => KifTermView::Num(n.clone()),
        Element::Sub(sid) => kif_term_list(kb, *sid).unwrap_or(KifTermView::List(Vec::new())),
        Element::Op(op) => KifTermView::Op(op.name().to_string()),
    }
}

/// Where a root sentence came from (see [`Session::root_sentence_sources`]).
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct SentenceSourceView {
    /// The sentence as written in its first source (row variables and macro
    /// sugar intact) on one line; its normalized form when it has no source.
    pub kif: String,
    /// The source file's path as it was loaded.
    pub file: Option<String>,
    /// The 1-based line the sentence starts on.
    pub line: Option<u32>,
}

impl SentenceSourceView {
    fn of<L: TopLayer>(kb: &KnowledgeBase<L>, sid: SentenceId) -> Self {
        let shown = kb.render_sentence(sid, SentenceForm::Source, false, 0);
        let kif = parse_document("source", shown, Parser::Kif { options: None })
            .ast
            .iter()
            .find_map(|item| item.as_stmt().map(ToString::to_string))
            .unwrap_or_else(|| kb.sentence_kif_str(sid));
        let span = kb.sentence_location(sid);
        Self {
            kif,
            file: span.as_ref().map(|sp| sp.file.to_string()),
            line: span.as_ref().map(|sp| sp.line),
        }
    }
}

/// One `NaturalLanguage` instance with its display label (the English
/// `termFormat`, falling back to the bare symbol name).
#[derive(serde::Serialize)]
pub struct LangView {
    pub symbol: String,
    pub label: String,
}

/// Classify a reference formula's top-level shape for the man-page filter.
/// Returns `(kind, arg_pos)` as documented on [`ManPageRefView`].
/// Does the sentence tree rooted at `sid` mention `target` at any depth?
fn subtree_mentions<L: TopLayer>(
    kb: &KnowledgeBase<L>,
    sid: sigmakee_rs_core::SentenceId,
    target: sigmakee_rs_core::SymbolId,
) -> bool {
    use sigmakee_rs_core::Element;
    let Some(sent) = kb.sentence(sid) else {
        return false;
    };
    sent.elements.iter().any(|el| match el {
        Element::Symbol(s) => s.id() == target,
        Element::Sub(inner) => subtree_mentions(kb, *inner, target),
        _ => false,
    })
}

/// Which side(s) of a rule (`=>` / `<=>`) mention `target`: the element
/// after the operator is the antecedent, the one after that the consequent
/// (a biconditional reports both sides it mentions, the same way Sigma's
/// browser lists such a rule under both headings).
fn rule_roles<L: TopLayer>(
    kb: &KnowledgeBase<L>,
    sid: sigmakee_rs_core::SentenceId,
    target: sigmakee_rs_core::SymbolId,
) -> Vec<String> {
    use sigmakee_rs_core::Element;
    let Some(root) = kb.sentence(sid) else {
        return Vec::new();
    };
    let side_mentions = |el: Option<&Element>| match el {
        Some(Element::Symbol(s)) => s.id() == target,
        Some(Element::Sub(inner)) => subtree_mentions(kb, *inner, target),
        _ => false,
    };
    let mut roles = Vec::new();
    if side_mentions(root.elements.get(1)) {
        roles.push("antecedent".to_string());
    }
    if side_mentions(root.elements.get(2)) {
        roles.push("consequent".to_string());
    }
    roles
}

fn classify_reference<L: TopLayer>(
    kb: &KnowledgeBase<L>,
    sid: sigmakee_rs_core::SentenceId,
    target: sigmakee_rs_core::SymbolId,
) -> (String, Option<usize>) {
    use sigmakee_rs_core::{Element, OpKind};
    let Some(root) = kb.sentence(sid) else {
        return ("other".into(), None);
    };
    // A leading `not` wraps its operand as a nested sub-sentence; peel one.
    let atom = if matches!(root.op(), Some(OpKind::Not)) {
        match root.elements.get(1) {
            Some(Element::Sub(inner)) => kb.sentence(*inner),
            _ => Some(root.clone()),
        }
    } else {
        Some(root.clone())
    };
    let Some(atom) = atom else {
        return ("other".into(), None);
    };
    match atom.elements.first() {
        Some(Element::Symbol(_)) => {
            let pos = atom
                .elements
                .iter()
                .position(|el| matches!(el, Element::Symbol(s) if s.id() == target));
            ("fact".into(), pos)
        }
        Some(Element::Op(op)) => {
            let k = match op {
                OpKind::Implies => "=>",
                OpKind::Iff => "<=>",
                OpKind::And => "and",
                OpKind::Or => "or",
                _ => "other",
            };
            (k.into(), None)
        }
        _ => ("other".into(), None),
    }
}

impl ManPageDetail {
    /// Project a [`ManPage`] against the KB it came from, resolving reference
    /// sids to rendered KIF text + source locations.
    pub fn project<L: TopLayer>(kb: &KnowledgeBase<L>, p: &ManPage) -> Self {
        let docs = |v: &[sigmakee_rs_core::DocEntry]| -> Vec<DocView> {
            v.iter()
                .map(|d| DocView {
                    language: d.language.clone(),
                    text: d.text.clone(),
                })
                .collect()
        };
        let edges = |v: &[sigmakee_rs_core::ParentEdge]| -> Vec<EdgeView> {
            v.iter()
                .map(|e| EdgeView {
                    relation: e.relation.clone(),
                    parent: e.parent.clone(),
                })
                .collect()
        };
        let sort = |s: &sigmakee_rs_core::SortSig| SortView {
            class: Some(s.class.clone()),
            subclass: s.subclass,
            status: if s.inherited_from.is_some() {
                "inherited"
            } else {
                "declared"
            },
            inherited_from: s.inherited_from.clone(),
        };
        let target = kb.symbol_id(&p.name);
        let head_of = |sid: sigmakee_rs_core::SentenceId| -> Option<String> {
            kb.sentence(sid)?
                .head_symbol()
                .and_then(|id| kb.sym_name(id))
        };
        // A per-sid location is a scan of the whole source map; past a few
        // dozen references the one-off bulk index is cheaper than the scans.
        let ref_count = p.ref_args.len() + p.ref_nested.len() + p.ref_meta.len();
        let spans = if ref_count > 64 {
            Some(sigmakee_rs_core::DiagnosticSource::sentence_locations(kb))
        } else {
            None
        };
        let reference = |sid: sigmakee_rs_core::SentenceId,
                         position: Option<usize>|
         -> ManPageRefView {
            let span = match &spans {
                Some(index) => index.get(&sid).cloned(),
                None => sigmakee_rs_core::DiagnosticSource::sentence_location(kb, sid),
            };
            let head = head_of(sid);
            let (kind, arg_pos) = match target {
                Some(t) => classify_reference(kb, sid, t),
                None => ("other".to_string(), None),
            };
            // Documentation / format / taxonomy sentences are facts too,
            // but readers want them grouped by role rather than shape.
            let kind = match head.as_deref() {
                Some("documentation" | "termFormat" | "format") => "doc".to_string(),
                Some("subclass" | "instance" | "subrelation" | "subAttribute") => {
                    "taxonomy".to_string()
                }
                _ => kind,
            };
            let roles = match (kind.as_str(), target) {
                ("=>" | "<=>", Some(t)) => rule_roles(kb, sid, t),
                _ => Vec::new(),
            };
            ManPageRefView {
                position,
                kif: kb.render_sentence(sid, sigmakee_rs_core::SentenceForm::Normalized, false, 0),
                file: span.as_ref().map(|s| s.file.to_string()),
                line: span.as_ref().map(|s| s.line),
                kind,
                arg_pos,
                head,
                roles,
            }
        };
        let mut references: Vec<ManPageRefView> = p
            .ref_args
            .iter()
            .map(|sigmakee_rs_core::SentenceRef(pos, sid)| reference(*sid, Some(*pos)))
            .collect();
        references.extend(p.ref_nested.iter().map(|&sid| reference(sid, None)));
        references.extend(
            p.ref_meta
                .iter()
                .map(|sigmakee_rs_core::SentenceRef(pos, sid)| reference(*sid, Some(*pos))),
        );
        Self {
            name: p.name.clone(),
            kinds: p.kinds.iter().map(|k| k.as_str().to_string()).collect(),
            documentation: docs(&p.documentation),
            wordnet: Vec::new(),
            term_format: docs(&p.term_format),
            format: docs(&p.format),
            external_images: p.external_images.clone(),
            parents: edges(&p.parents),
            children: edges(&p.children),
            arity: p.arity,
            // One row per argument position up to the declared arity, so an
            // undeclared slot shows as such rather than vanishing.
            domains: {
                let declared_len = p.domains.last().map_or(0, |(pos, _)| *pos);
                let arity = usize::try_from(p.arity.unwrap_or(0)).unwrap_or(0);
                (1..=declared_len.max(arity))
                    .map(|position| {
                        DomainView::new(
                            position,
                            p.domains
                                .iter()
                                .find(|(pos, _)| *pos == position)
                                .map(|(_, s)| sort(s)),
                        )
                    })
                    .collect()
            },
            range: p.range.as_ref().map(sort),
            appears_in_count: p.appears_in_count,
            consequent_count: p.consequent_count,
            references,
        }
    }
}

// -- KB stats ------------------------------------------------------------------

/// One language's documentation coverage (see [`KbStatsView`]).
#[derive(serde::Serialize)]
pub struct DocLangView {
    pub language: String,
    pub documented: usize,
}

/// Higher-order rules falling into one of the configured
/// `HIGHER_ORDER_CATEGORIES` (see [`KbStatsView`]).
#[derive(serde::Serialize)]
pub struct HigherOrderCategoryView {
    pub category: String,
    pub rules: usize,
}

/// Summary counts of the promoted axioms, for an overview page (see
/// `KnowledgeBase::kb_stats`); `documented`/`labeled` divide by `symbols` for a coverage percentage.
/// `rules_first_order` + `rules_higher_order` always sum to `rules` -- a
/// rule is higher-order when a formula (a relation/operator/predicate-
/// variable application) occurs anywhere as an argument in its tree; see
/// `KnowledgeBase::is_higher_order`.  `rules_higher_order_categories`
/// breaks the higher-order rules down by the predicates they mention (a rule
/// may land in several categories); `rules_higher_order_other` counts those
/// in none.
#[derive(serde::Serialize)]
pub struct KbStatsView {
    pub files: usize,
    pub symbols: usize,
    pub axioms: usize,
    pub rules: usize,
    pub rules_first_order: usize,
    pub rules_higher_order: usize,
    pub rules_higher_order_categories: Vec<HigherOrderCategoryView>,
    pub rules_higher_order_other: usize,
    pub classes: usize,
    pub instances: usize,
    pub relations: usize,
    pub predicates: usize,
    pub functions: usize,
    pub documented: usize,
    pub labeled: usize,
    pub doc_languages: Vec<DocLangView>,
    pub term_languages: Vec<DocLangView>,
}

// -- File stats ------------------------------------------------------------------

/// How a file's top-level formulas break down by shape (see
/// [`FileStatsView::axiom_kinds`]): `documentation` is a `documentation` /
/// `termFormat` / `format` entry, `typing` a taxonomy declaration
/// (`instance`/`subclass`/`subrelation`/`subAttribute`/`domain`/
/// `domainSubclass`/`range`/`disjoint`/`disjointDecomposition`/`partition`/
/// `exhaustiveDecomposition`/`inverse`), `conditionals` a rule (top-level
/// `=>`/`<=>`), and `facts` everything else. Every formula counted in
/// [`FileStatsView::axioms`] falls into exactly one bucket.
#[derive(serde::Serialize)]
pub struct FileAxiomKindCountsView {
    pub documentation: usize,
    pub typing: usize,
    pub conditionals: usize,
    pub facts: usize,
}

/// A file's edit-relevant KB footprint, for the Edit tab's file-info panel.
///
/// `terms_unique` counts symbols from `terms` that occur in no other loaded
/// file's formulas. `depends_on` lists other files this one relies on: for
/// each term the file uses without itself declaring a type for it
/// (`instance`/`subclass`/... -- see [`FileAxiomKindCountsView`]), the
/// file(s) elsewhere in the KB that do declare one.
#[derive(serde::Serialize)]
pub struct FileStatsView {
    pub file: String,
    pub axioms: usize,
    pub axiom_kinds: FileAxiomKindCountsView,
    pub terms: usize,
    pub terms_unique: usize,
    pub depends_on: Vec<String>,
}

/// The taxonomy/type-declaration predicates [`classify_axiom_kind`] groups
/// as `"typing"` -- also what [`Session::file_stats_view`] treats as a
/// term's "declared here" site for `depends_on`.
const TYPING_HEADS: &[&str] = &[
    "instance",
    "subclass",
    "subrelation",
    "subAttribute",
    "domain",
    "domainSubclass",
    "range",
    "disjoint",
    "disjointDecomposition",
    "partition",
    "exhaustiveDecomposition",
    "inverse",
];

const DOC_HEADS: &[&str] = &["documentation", "termFormat", "format"];

/// Classify a root sentence's shape for [`FileStatsView::axiom_kinds`], by
/// head predicate first and its top-level connective otherwise.
fn classify_axiom_kind(sent: &sigmakee_rs_core::Sentence) -> &'static str {
    use sigmakee_rs_core::{Element, OpKind};
    if let Some(head) = sent.head_symbol_name() {
        let head = head.as_str();
        if DOC_HEADS.contains(&head) {
            return "documentation";
        }
        if TYPING_HEADS.contains(&head) {
            return "typing";
        }
    }
    if matches!(
        sent.elements.first(),
        Some(Element::Op(OpKind::Implies | OpKind::Iff))
    ) {
        "conditionals"
    } else {
        "facts"
    }
}

/// Every symbol occurring anywhere in `sid`'s formula, recursing through
/// nested sub-sentences (`Element::Sub`). `seen` guards against revisiting a
/// shared sub-sentence twice within the same walk.
fn deep_symbols<L: TopLayer>(
    kb: &KnowledgeBase<L>,
    sid: sigmakee_rs_core::SentenceId,
    seen: &mut std::collections::HashSet<sigmakee_rs_core::SentenceId>,
    out: &mut std::collections::HashSet<String>,
) {
    use sigmakee_rs_core::Element;
    if !seen.insert(sid) {
        return;
    }
    let Some(sent) = kb.sentence(sid) else {
        return;
    };
    for el in sent.elements.iter() {
        match el {
            Element::Symbol(sym) => {
                out.insert(sym.as_str().to_string());
            }
            Element::Sub(sub_sid) => deep_symbols(kb, *sub_sid, seen, out),
            _ => {}
        }
    }
}

// -- Test cases ----------------------------------------------------------------

/// A parsed `.kif.tq` test file, boundary-safe.  camelCase because the JS
/// test-editor consumes it verbatim.
#[derive(serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TestCaseView {
    pub name: String,
    pub note: String,
    pub timeout: u32,
    /// Whether `note` / `timeout` came from directives rather than defaults.
    pub note_given: bool,
    pub time_given: bool,
    pub categories: Vec<String>,
    pub query_kif: Option<String>,
    pub axiom_kif: String,
    pub expected_proof: Option<bool>,
    pub expected_answer: Option<Vec<String>>,
    pub includes: Vec<String>,
    pub min_lang: Option<&'static str>,
}

impl From<&sigmakee_rs_core::TestCase> for TestCaseView {
    fn from(tc: &sigmakee_rs_core::TestCase) -> Self {
        Self {
            name: tc.file_name.clone(),
            note: tc.note.clone(),
            timeout: tc.timeout,
            note_given: tc.note_given,
            time_given: tc.time_given,
            categories: tc.categories.clone(),
            query_kif: tc.query_kif(),
            axiom_kif: tc.axiom_kif(),
            expected_proof: tc.expected_proof,
            expected_answer: tc.expected_answer.clone(),
            includes: tc.includes.clone(),
            min_lang: tc.min_lang.map(|lang| lang.as_str()),
        }
    }
}

// -- Prover results ------------------------------------------------------------

/// One step of a cited derivation -- a refutation proof or an audit
/// contradiction; both project to this single shape.
#[cfg(any(feature = "external-prover", feature = "native-prover"))]
#[derive(Debug, Clone, serde::Serialize)]
pub struct ProofStepView {
    pub index: usize,
    pub rule: String,
    pub premises: Vec<usize>,
    pub kif: String,
    /// Optional TPTP translation of the proof step
    pub tptp: Option<String>,
    pub file: Option<String>,
    pub line: Option<u32>,
}

#[cfg(any(feature = "external-prover", feature = "native-prover"))]
impl ProofStepView {
    /// Project a proof/contradiction transcript, citing each step's source
    /// axiom where it has one. `locations` is the KB's sentence location map
    /// ([`sigmakee_rs_core::DiagnosticSource::sentence_locations`]).
    pub fn project(
        steps: &[KifProofStep],
        locations: &std::collections::HashMap<SentenceId, Span>,
        tptp: EmitResult,
    ) -> Vec<Self> {
        steps
            .iter()
            .enumerate()
            .map(|(i, s)| {
                let loc = s.source_sid.and_then(|sid| locations.get(&sid));
                let kif = s.formula.format_plain(0);
                Self {
                    index: s.index,
                    rule: s.rule.clone(),
                    premises: s.premises.clone(),
                    file: loc.map(|a| a.file.to_string()),
                    line: loc.map(|a| a.line),
                    tptp: match tptp.converted.get(i) {
                        Some(ConvertedStmt::Converted(s)) => Some(s.to_owned()),
                        Some(ConvertedStmt::Dropped { reason, .. }) => {
                            Some(format!("; could not convert to TPTP: {}: {}", reason, kif))
                        }
                        None => Some(format!(
                            "; could not convert to TPTP: unknown reason: {}",
                            kif
                        )),
                    },
                    kif,
                }
            })
            .collect()
    }
}

/// Curated prover ask result: SZS-ish status, the cited proof, and three
/// renderings of it (Graphviz DOT, English prose, raw engine trace).
#[cfg(any(feature = "external-prover", feature = "native-prover"))]
#[derive(serde::Serialize)]
pub struct AskResultView {
    pub status: String,
    pub proved: bool,
    pub given_steps: Option<usize>,
    pub raw_output: String,
    pub proof: Vec<ProofStepView>,
    /// The proof rendered as a Graphviz DOT digraph (one node per step, one
    /// edge per premise) -- always a syntactically valid graph, even when
    /// `proof` is empty.  Safe to hand straight to a DOT renderer.
    pub graphviz: String,
    /// The proof narrated as connected English prose (goal restatement, the
    /// axioms/hypotheses used, then the derivation chain).  Empty when there
    /// is no proof to narrate.
    pub prose: String,
    /// Symbols the prose showed by bare name because they have no
    /// `format`/`termFormat` in the rendering language.  Sorted, de-duplicated.
    pub prose_missing: Vec<String>,
    /// Whole-document TPTP material that doesn't map to a single proof step
    /// -- e.g. TFF's `$i`-monomorphic type-declaration preamble -- to render
    /// once, ahead of `proof`'s per-step `tptp` text, when the proof
    /// language is TPTP. Empty for untyped dialects or when there is no
    /// proof.
    pub proof_tptp_prologue: String,
    /// The exact problem text handed to an external prover for the last
    /// run, when the caller asked to keep it (the browser's "download the
    /// TPTP" affordance).  Absent otherwise.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub input_tptp: Option<String>,
}

#[cfg(any(feature = "external-prover", feature = "native-prover"))]
impl AskResultView {
    /// Project a prover outcome (from the native engine or a parsed external
    /// transcript) against the KB that ran it.  `query_kif` is reparsed only
    /// for the prose's goal restatement; a parse failure just drops that
    /// opener line, it never fails the projection.
    ///
    /// Building the axiom source index walks and fingerprints every root
    /// sentence, so it happens once and only when there is actually a proof
    /// to cite -- an unproved ask (Timeout/Unknown) doesn't pay a whole-KB
    /// pass to project an empty vec.
    pub fn project<L: TopLayer>(
        kb: &KnowledgeBase<L>,
        status: ProverStatus,
        given_steps: Option<usize>,
        raw_output: String,
        proof_kif: &[KifProofStep],
        query_kif: &str,
    ) -> Self {
        let status_str = format!("{:?}", status);
        let graphviz = sigmakee_rs_core::render_graphviz(proof_kif, "ask", &status_str);
        let tptp = Emitter::Tptp(TptpLang::Auto).emit(
            &proof_kif
                .iter()
                .map(|s| s.formula.clone())
                .collect::<Vec<_>>(),
        );
        let proof_tptp_prologue = tptp.preamble.join("\n");
        let (proof, prose, prose_missing) = if proof_kif.is_empty() {
            (Vec::new(), String::new(), Vec::new())
        } else {
            let locations = sigmakee_rs_core::DiagnosticSource::sentence_locations(kb);
            let proof = ProofStepView::project(proof_kif, &locations, tptp);
            let goal_doc = sigmakee_rs_core::parse_document(
                "__prose_goal__",
                query_kif.to_string(),
                sigmakee_rs_core::Parser::Kif { options: None },
            );
            let goal_ast = goal_doc.ast.iter().find_map(|d| d.as_stmt());
            let report =
                kb.render_proof_prose_with(goal_ast, proof_kif, DEFAULT_LANGUAGE, &locations);
            (proof, report.rendered, report.missing)
        };
        Self {
            status: status_str,
            proved: status == ProverStatus::Proved,
            given_steps,
            raw_output,
            proof,
            graphviz,
            prose,
            prose_missing,
            proof_tptp_prologue,
            input_tptp: None,
        }
    }
}

/// One distinct contradiction an audit found -- a full derivation to `FALSE`,
/// with the same three renderings as [`AskResultView`].
#[cfg(any(feature = "external-prover", feature = "native-prover"))]
#[derive(Debug, Clone, serde::Serialize)]
pub struct ContradictionView {
    pub steps: Vec<ProofStepView>,
    pub graphviz: String,
    pub prose: String,
    pub prose_missing: Vec<String>,
    /// See [`AskResultView::proof_tptp_prologue`].
    pub proof_tptp_prologue: String,
}

#[cfg(any(feature = "external-prover", feature = "native-prover"))]
impl ContradictionView {
    /// Render one contradiction derivation against the KB it refutes.
    /// `locations` is the KB's sentence location map (built once per batch)
    /// and `name` the graphviz digraph name.
    pub fn of<L: TopLayer>(
        kb: &KnowledgeBase<L>,
        steps: &[KifProofStep],
        locations: &std::collections::HashMap<SentenceId, Span>,
        name: &str,
    ) -> Self {
        // A contradiction has no conjecture to restate -- it refutes the KB
        // itself -- so the prose opens straight into the derivation.
        let prose_report = kb.render_proof_prose_with(None, steps, DEFAULT_LANGUAGE, locations);
        let tptp = Emitter::Tptp(TptpLang::Auto)
            .emit(&steps.iter().map(|s| s.formula.clone()).collect::<Vec<_>>());
        let proof_tptp_prologue = tptp.preamble.join("\n");
        Self {
            graphviz: sigmakee_rs_core::render_graphviz(steps, name, "Inconsistent"),
            prose: prose_report.rendered,
            prose_missing: prose_report.missing,
            steps: ProofStepView::project(steps, locations, tptp),
            proof_tptp_prologue,
        }
    }
}

/// Why one audit subproblem ended without a `Consistent` / `Inconsistent`
/// verdict.
#[cfg(any(feature = "external-prover", feature = "native-prover"))]
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize)]
pub enum AuditStopReason {
    /// The wall-clock time limit ran out.
    TimeLimit,
    /// The native prover's given-clause step cap ran out.
    StepLimit,
    /// The search saturated, but some axioms never entered it (failed
    /// clausification or a dropped clause), so consistency is not certified.
    IncompleteLoad,
    /// The prover stopped without a verdict for any other reason.
    GaveUp,
}

#[cfg(any(feature = "external-prover", feature = "native-prover"))]
impl AuditStopReason {
    /// Classify a native-prover audit result.  The native driver reports a
    /// step-cap stop as `Unknown`/`GaveUp` with no saturation outcome, and an
    /// incomplete load as saturation that was not complete.
    pub fn from_native(r: &sigmakee_rs_core::ProverResult) -> Option<Self> {
        use sigmakee_rs_core::prover::TerminationReason as TR;
        match r.status {
            ProverStatus::Consistent | ProverStatus::Inconsistent => None,
            ProverStatus::Timeout => Some(Self::TimeLimit),
            _ if r.termination == Some(TR::TimeLimit) => Some(Self::TimeLimit),
            _ if r.complete_saturation == Some(false) => Some(Self::IncompleteLoad),
            _ if r.termination == Some(TR::GaveUp) && r.complete_saturation.is_none() => {
                Some(Self::StepLimit)
            }
            _ => Some(Self::GaveUp),
        }
    }

    /// Classify an external-prover (Vampire) audit result, which has no step
    /// cap.
    pub fn from_external(r: &sigmakee_rs_core::ProverResult) -> Option<Self> {
        match r.status {
            ProverStatus::Consistent | ProverStatus::Inconsistent => None,
            ProverStatus::Timeout => Some(Self::TimeLimit),
            _ if r.termination == Some(sigmakee_rs_core::prover::TerminationReason::TimeLimit) => {
                Some(Self::TimeLimit)
            }
            _ => Some(Self::GaveUp),
        }
    }
}

/// One sentence a sampled-audit subproblem was focused on.
#[cfg(any(feature = "external-prover", feature = "native-prover"))]
#[derive(Debug, serde::Serialize)]
pub struct AuditFocusView {
    pub kif: String,
    pub file: Option<String>,
    pub line: Option<u32>,
}

#[cfg(any(feature = "external-prover", feature = "native-prover"))]
impl AuditFocusView {
    /// Render `sid` as an audit focus: its plain KIF and source location.
    pub fn of<L: TopLayer>(kb: &KnowledgeBase<L>, sid: sigmakee_rs_core::SentenceId) -> Self {
        let span = sigmakee_rs_core::DiagnosticSource::sentence_location(kb, sid);
        Self {
            kif: kb.render_sentence(sid, sigmakee_rs_core::SentenceForm::Normalized, false, 0),
            file: span.as_ref().map(|s| s.file.to_string()),
            line: span.as_ref().map(|s| s.line),
        }
    }
}

/// What a sampled audit walks: the seeded sweep over the KB (or over one
/// loaded file tag), or an explicit list of focus sentences, checked in the
/// order given.
#[cfg(any(feature = "external-prover", feature = "native-prover"))]
#[derive(Debug, Clone, Copy)]
pub enum AuditTarget<'a> {
    /// The pseudorandom sweep (`KnowledgeBase::audit_sweep_order`), whole KB
    /// when `None`.
    Sweep(Option<&'a str>),
    /// Exactly these sentences; the sample's seed is ignored.
    Sentences(&'a [sigmakee_rs_core::SentenceId]),
}

#[cfg(any(feature = "external-prover", feature = "native-prover"))]
impl<'a> AuditTarget<'a> {
    /// The sentence order to audit; `sweep` builds the sweep for a scope.
    fn order(
        self,
        sweep: impl FnOnce(Option<&'a str>) -> Vec<sigmakee_rs_core::SentenceId>,
    ) -> Vec<sigmakee_rs_core::SentenceId> {
        match self {
            Self::Sweep(scope) => sweep(scope),
            Self::Sentences(sids) => sids.to_vec(),
        }
    }
}

/// One subproblem of a sampled audit: its focus sentences and how the check
/// of their SInE neighborhood ended (`Consistent` here means only that the
/// neighborhood saturated clean).
#[cfg(any(feature = "external-prover", feature = "native-prover"))]
#[derive(serde::Serialize)]
pub struct AuditBatchView {
    pub focus: Vec<AuditFocusView>,
    pub status: String,
    pub stop_reason: Option<AuditStopReason>,
    pub elapsed_ms: u64,
}

/// Curated sampled consistency-audit result (see
/// `KnowledgeBase::audit_sampled_with`).  `status` is `Inconsistent` or
/// `Unknown`, never `Consistent`.  `seed` + `next_step` resume the sweep.
#[cfg(any(feature = "external-prover", feature = "native-prover"))]
#[derive(serde::Serialize)]
pub struct AuditResultView {
    pub status: String,
    pub inconsistent: bool,
    pub raw_output: String,
    pub seed: u32,
    pub step: usize,
    pub next_step: usize,
    /// Size of the whole sweep (eligible sentences).
    pub total: usize,
    pub batches: Vec<AuditBatchView>,
    pub contradictions: Vec<ContradictionView>,
}

#[cfg(any(feature = "external-prover", feature = "native-prover"))]
impl AuditResultView {
    /// Project a sampled audit against the KB that ran it; `classify` names
    /// each subproblem's stop reason for its backend.  The axiom source index
    /// is built once and shared across all contradictions -- rendering N
    /// contradictions would otherwise repeat a whole-KB fingerprint pass N
    /// times.
    pub fn project<L: TopLayer>(
        kb: &KnowledgeBase<L>,
        sample: sigmakee_rs_core::AuditSample,
        audit: sigmakee_rs_core::SampledAudit,
        classify: fn(&sigmakee_rs_core::ProverResult) -> Option<AuditStopReason>,
    ) -> Self {
        let result = audit.result;
        let contradiction_proofs = &result.contradiction_proofs;
        let locations = if contradiction_proofs.is_empty() {
            Default::default()
        } else {
            sigmakee_rs_core::DiagnosticSource::sentence_locations(kb)
        };
        let contradictions: Vec<ContradictionView> = contradiction_proofs
            .iter()
            .enumerate()
            .map(|(i, steps)| {
                ContradictionView::of(kb, steps, &locations, &format!("contradiction-{}", i + 1))
            })
            .collect();
        let batches = audit
            .batches
            .iter()
            .map(|b| AuditBatchView {
                focus: b
                    .focus
                    .iter()
                    .map(|&sid| AuditFocusView::of(kb, sid))
                    .collect(),
                status: format!("{:?}", b.outcome.status),
                stop_reason: classify(&b.outcome),
                elapsed_ms: u64::try_from(b.elapsed.as_millis()).unwrap_or(u64::MAX),
            })
            .collect();
        let mut raw_output = result.raw_output.clone();
        for (i, b) in audit.batches.iter().enumerate() {
            raw_output.push_str(&format!("\n[{}] {}", i + 1, b.outcome.raw_output));
        }
        Self {
            status: format!("{:?}", result.status),
            inconsistent: result.status == ProverStatus::Inconsistent,
            raw_output,
            seed: sample.seed,
            step: sample.step,
            next_step: audit.next_step,
            total: audit.total,
            batches,
            contradictions,
        }
    }
}

// -- Session view ops ----------------------------------------------------------

impl<L: TopLayer> Session<L> {
    /// The full symbol card for `symbol` (see [`ManPageDetail`]), or `None`
    /// when the symbol is unknown.
    pub fn manpage_detail(&self, symbol: &str) -> Option<ManPageDetail> {
        #[allow(unused_mut)]
        let mut detail = self
            .kb
            .manpage(symbol)
            .map(|p| ManPageDetail::project(&self.kb, &p))?;
        #[cfg(feature = "lexicon")]
        if let Some(wn) = self.lexicon.as_deref() {
            detail.wordnet = wordnet_mappings_for(wn, symbol);
        }
        Some(detail)
    }

    /// Direct taxonomy edges of `symbol` (see [`TaxonomyView`]).
    pub fn taxonomy_view(&self, symbol: &str) -> TaxonomyView {
        let (parents, children) = self.kb.taxonomy_edges(symbol);
        let edge = |e: sigmakee_rs_core::ParentEdge| EdgeView {
            relation: e.relation,
            parent: e.parent,
        };
        TaxonomyView {
            parents: parents.into_iter().map(edge).collect(),
            children: children.into_iter().map(edge).collect(),
        }
    }

    /// Every root sentence of every loaded file, once each and in
    /// sentence-id order, as [`KifTermView`] trees.
    pub fn root_sentences_view(&self) -> Vec<KifTermView> {
        self.root_sids()
            .into_iter()
            .filter_map(|sid| kif_term_list(&self.kb, sid))
            .collect()
    }

    /// The source text and position of each root sentence, in the same
    /// order as [`Session::root_sentences_view`].
    pub fn root_sentence_sources(&self) -> Vec<SentenceSourceView> {
        self.root_sids()
            .into_iter()
            .map(|sid| SentenceSourceView::of(&self.kb, sid))
            .collect()
    }

    /// The ids behind [`Session::root_sentences_view`] and
    /// [`Session::root_sentence_sources`]: every root sentence of every
    /// loaded file, once each, in sentence-id order.
    fn root_sids(&self) -> Vec<SentenceId> {
        let kb = &self.kb;
        let mut sids: Vec<SentenceId> = kb
            .iter_files()
            .iter()
            .flat_map(|f| kb.file_roots(f))
            .collect();
        sids.sort_unstable();
        sids.dedup();
        sids.retain(|&sid| kb.sentence(sid).is_some());
        sids
    }

    /// The kinds of `symbol` as [`ManPageDetail::kinds`] lists them, without
    /// building the man page; empty when the symbol is unknown.
    pub fn symbol_kinds(&self, symbol: &str) -> Vec<String> {
        self.kb.symbol_id(symbol).map_or_else(Vec::new, |id| {
            self.kb
                .kinds_of(id)
                .into_iter()
                .map(|k| k.as_str().to_string())
                .collect()
        })
    }

    /// `true` when `ancestor` is somewhere in `symbol`'s taxonomy.
    pub fn has_ancestor(&self, symbol: &str, ancestor: &str) -> bool {
        self.kb
            .symbol_id(symbol)
            .is_some_and(|id| self.kb.has_ancestor(id, ancestor))
    }

    /// Full-text / symbol search projected to boundary-safe hits.
    ///
    /// `opts.lexicon` is always overridden with this session's own
    /// installed lexicon (see [`Session::load_lexicon`] /
    /// [`Session::set_lexicon`]) -- a caller never threads it through by
    /// hand; `opts.wordnet_only` still applies as given. Every hit's
    /// [`SearchHitView::wordnet`] is populated when a lexicon is installed,
    /// independent of `wordnet_only` and of the hit's own source -- a plain
    /// documentation match still lists the symbol's WordNet senses, if any.
    pub fn search_view(
        &self,
        query: &str,
        opts: &sigmakee_rs_core::SearchOpts,
    ) -> Vec<SearchHitView> {
        #[cfg(feature = "lexicon")]
        let opts = &sigmakee_rs_core::SearchOpts {
            lexicon: self.lexicon.as_deref(),
            ..opts.clone()
        };
        #[allow(unused_mut)]
        let mut hits = SearchHitView::from_slice(&self.kb.search(query, opts));
        #[cfg(feature = "lexicon")]
        if let Some(wn) = self.lexicon.as_deref() {
            for hit in &mut hits {
                hit.wordnet = wordnet_mappings_for(wn, &hit.symbol);
            }
        }
        hits
    }

    /// WordNet<->KB diagnostics report over this session's installed
    /// lexicon and current KB (see `sigmakee_rs_core::lexicon::diagnostics`
    /// for what each report covers). `None` when no lexicon is installed
    /// (see [`Session::load_lexicon`] / [`Session::set_lexicon`]). Each of
    /// the four itemized reports is capped at `limit` rows.
    #[cfg(feature = "lexicon")]
    pub fn wordnet_diagnostics_view(&self, limit: usize) -> Option<WordNetDiagnosticsView> {
        let wn = self.lexicon.as_deref()?;
        let diag = sigmakee_rs_core::lexicon::diagnostics::diagnose(wn, &self.kb, limit);
        Some(WordNetDiagnosticsView {
            counts: WordNetMappingCountsView {
                equivalent: diag.counts.equivalent,
                subsuming: diag.counts.subsuming,
                instance: diag.counts.instance,
                anti_subsuming: diag.counts.anti_subsuming,
                anti_instance: diag.counts.anti_instance,
                anti_equivalent: diag.counts.anti_equivalent,
                nouns: diag.counts.nouns,
                verbs: diag.counts.verbs,
                adjectives: diag.counts.adjectives,
                adverbs: diag.counts.adverbs,
            },
            unmapped_synsets: (&diag.unmapped_synsets).into(),
            missing_terms: (&diag.missing_terms).into(),
            terms_without_synsets: (&diag.terms_without_synsets).into(),
            taxonomy_mismatches: (&diag.taxonomy_mismatches).into(),
        })
    }

    /// Synsets for the WordNet mapping editor: one page (`filter.offset`,
    /// `filter.limit`) of the matches plus their total. An empty `query`
    /// browses every synset in file order. With `filter.by_term`, every
    /// synset anchored to SUMO term `query`. Otherwise `query` is a synset
    /// id (`02084071`, `02084071-n`) or a word: its senses (with inflection
    /// fallback, see `WordNet::senses`), else the senses of every lemma it
    /// prefixes, shortest lemma first. `filter.kinds`/`filter.pos` narrow
    /// the matches before paging. Empty when no lexicon is installed.
    #[cfg(feature = "lexicon")]
    pub fn wordnet_senses_view(
        &self,
        query: &str,
        filter: &WordNetSenseFilter,
    ) -> CappedView<WordNetSenseView> {
        match self.lexicon.as_deref() {
            Some(wn) => wordnet_senses(wn, query, filter),
            None => CappedView {
                items: Vec::new(),
                total: 0,
            },
        }
    }

    /// Summary counts of the promoted axioms (see [`KbStatsView`]): session
    /// content and unpromoted files are not counted.  Read from a cache the
    /// KB keeps up to date and stores, so it costs nothing to ask again.
    pub fn stats_view(&self) -> KbStatsView {
        let s = self.kb.kb_stats();
        let languages = |v: &[(String, usize)]| -> Vec<DocLangView> {
            v.iter()
                .map(|(language, documented)| DocLangView {
                    language: language.clone(),
                    documented: *documented,
                })
                .collect()
        };
        KbStatsView {
            files: s.files,
            symbols: s.symbols,
            axioms: s.axioms,
            rules: s.rules,
            rules_first_order: s.rules - s.rules_higher_order,
            rules_higher_order: s.rules_higher_order,
            rules_higher_order_categories: s
                .rules_higher_order_categories
                .iter()
                .map(|(category, rules)| HigherOrderCategoryView {
                    category: category.clone(),
                    rules: *rules,
                })
                .collect(),
            rules_higher_order_other: s.rules_higher_order_other,
            classes: s.classes,
            instances: s.instances,
            relations: s.relations,
            predicates: s.predicates,
            functions: s.functions,
            documented: s.documented,
            labeled: s.labeled,
            doc_languages: languages(&s.doc_languages),
            term_languages: languages(&s.term_languages),
        }
    }

    /// One file's edit-relevant KB footprint (see [`FileStatsView`]), for the
    /// Edit tab's file-info panel. `None` when `file` has no root sentences
    /// (not loaded, or loaded but empty).
    ///
    /// Walks every loaded file's root sentences once to build a term ->
    /// {declaring files, occurring files} picture, so cost scales with the
    /// whole KB, not just `file` -- fine for an on-demand info panel, not
    /// something to call per keystroke.
    pub fn file_stats_view(&self, file: &str) -> Option<FileStatsView> {
        let kb = &self.kb;
        let roots = kb.file_roots(file);
        if roots.is_empty() {
            return None;
        }

        // term -> files it occurs in at all; term -> files that declare its
        // type (a typing-kind root sentence's own subject, elements[1]).
        let mut occurs_in: std::collections::HashMap<String, std::collections::HashSet<String>> =
            std::collections::HashMap::new();
        let mut typed_in: std::collections::HashMap<String, std::collections::HashSet<String>> =
            std::collections::HashMap::new();
        for f in kb.iter_files() {
            if f.starts_with("__") {
                continue;
            }
            for sid in kb.file_roots(&f) {
                let Some(sent) = kb.sentence(sid) else {
                    continue;
                };
                let mut seen = std::collections::HashSet::new();
                let mut syms = std::collections::HashSet::new();
                deep_symbols(kb, sid, &mut seen, &mut syms);
                for s in &syms {
                    occurs_in.entry(s.clone()).or_default().insert(f.clone());
                }
                if classify_axiom_kind(&sent) == "typing" {
                    if let Some(sigmakee_rs_core::Element::Symbol(subject)) = sent.elements.get(1) {
                        typed_in
                            .entry(subject.as_str().to_string())
                            .or_default()
                            .insert(f.clone());
                    }
                }
            }
        }

        let mut terms: std::collections::HashSet<String> = std::collections::HashSet::new();
        let mut kinds = FileAxiomKindCountsView {
            documentation: 0,
            typing: 0,
            conditionals: 0,
            facts: 0,
        };
        for &sid in &roots {
            let Some(sent) = kb.sentence(sid) else {
                continue;
            };
            let mut seen = std::collections::HashSet::new();
            deep_symbols(kb, sid, &mut seen, &mut terms);
            match classify_axiom_kind(&sent) {
                "documentation" => kinds.documentation += 1,
                "typing" => kinds.typing += 1,
                "conditionals" => kinds.conditionals += 1,
                _ => kinds.facts += 1,
            }
        }

        let terms_unique = terms
            .iter()
            .filter(|t| occurs_in.get(*t).is_some_and(|files| files.len() == 1))
            .count();

        let mut depends_on: std::collections::HashSet<String> = std::collections::HashSet::new();
        for t in &terms {
            let declared_in = typed_in.get(t);
            if declared_in.is_some_and(|files| files.contains(file)) {
                continue; // declared in this file -- not a dependency on itself
            }
            if let Some(files) = declared_in {
                depends_on.extend(files.iter().filter(|f| f.as_str() != file).cloned());
            }
        }
        let mut depends_on: Vec<String> = depends_on.into_iter().collect();
        depends_on.sort();

        Some(FileStatsView {
            file: file.to_string(),
            axioms: roots.len(),
            axiom_kinds: kinds,
            terms: terms.len(),
            terms_unique,
            depends_on,
        })
    }

    /// The `(instance ? NaturalLanguage)` symbols -- including instances of
    /// `NaturalLanguage` subclasses -- restricted to those with at least one
    /// `format`/`termFormat` entry of their own (a declared language with no
    /// renderable content isn't a usable UI choice), each labeled by its own
    /// `termFormat` (then the [`DEFAULT_LANGUAGE`] one, then the bare
    /// symbol).  Sorted by label.  A KB with no renderable language at all
    /// yields a lone [`DEFAULT_LANGUAGE`] placeholder so a selector is never
    /// empty; a KB that has one never gets a placeholder that could shadow it
    /// (upstream SUMO names its language `EnglishWrittenLanguage`).  Powers a
    /// UI language selector.
    pub fn natural_languages_view(&self) -> Vec<LangView> {
        let documented = self.kb.documented_languages();
        let mut langs: Vec<LangView> = Vec::new();
        for symbol in self.kb.instances_of(NATURAL_LANGUAGE_CLASS) {
            if !documented.iter().any(|l| l == &symbol) {
                continue;
            }
            let labels = self.kb.term_format(&symbol, None);
            let label = labels
                .iter()
                .find(|d| d.language == symbol)
                .or_else(|| labels.iter().find(|d| d.language == DEFAULT_LANGUAGE))
                .map(|d| d.text.clone())
                .unwrap_or_else(|| symbol.clone());
            langs.push(LangView { symbol, label });
        }
        if langs.is_empty() {
            langs.push(LangView {
                symbol: DEFAULT_LANGUAGE.into(),
                label: DEFAULT_LANGUAGE.into(),
            });
        }
        langs.sort_by_key(|a| a.label.to_lowercase());
        langs
    }

    /// Natural-language paraphrase of a single KIF formula in `language`,
    /// using the KB's format / termFormat templates.  Empty string when the
    /// KIF does not parse to a statement.  When `generic_vars` is set,
    /// variables render as generic noun phrases ("an entity" / "the
    /// entity") instead of `?Var`.
    #[cfg(any(feature = "external-prover", feature = "native-prover"))]
    pub fn render_nl(&self, kif: &str, language: &str, generic_vars: bool) -> String {
        let doc = sigmakee_rs_core::parse_document(
            "__sdk:render_nl__",
            kif.to_string(),
            sigmakee_rs_core::Parser::Kif { options: None },
        );
        match doc.ast.iter().find_map(|d| d.as_stmt()) {
            Some(ast) => {
                let style = if generic_vars {
                    sigmakee_rs_core::RenderStyle::Paraphrase
                } else {
                    sigmakee_rs_core::RenderStyle::Plain
                };
                self.kb.render_formula(ast, language, style).rendered
            }
            None => String::new(),
        }
    }

    /// English for a formula through the KB's own English templates,
    /// variables as generic noun phrases -- how a CELT translation is
    /// parroted back for checking against the original sentence.  Uses the
    /// documented English language with the most templates (falling back
    /// to `EnglishLanguage`).
    #[cfg(any(feature = "external-prover", feature = "native-prover"))]
    pub fn parrot(&self, kif: &str) -> String {
        let language = sigmakee_rs_core::celt::english_languages(&self.kb)
            .into_iter()
            .last()
            .unwrap_or_else(|| "EnglishLanguage".into());
        self.render_nl(kif, &language, true)
    }
}

#[cfg(feature = "native-prover")]
impl<S: TopLayer + 'static> Session<sigmakee_rs_core::ProverLayer<S>> {
    /// Prove `query_kif` (a single KIF conjecture) with the native saturation
    /// prover and project the outcome (see [`AskResultView`]).  `session`
    /// names optional in-memory support assertions; `opts` carries the budget
    /// and SInE selection.
    pub fn ask_view(
        &self,
        query_kif: &str,
        session: Option<&str>,
        opts: sigmakee_rs_core::NativeOpts,
    ) -> AskResultView {
        self.ask_view_dialect(
            query_kif,
            session,
            opts,
            sigmakee_rs_core::Parser::Kif { options: None },
        )
    }

    /// Same as [`ask_view`](Self::ask_view) but parses `query` in `dialect`
    /// instead of always assuming SUO-KIF -- the entry point for a TPTP-mode
    /// query (see the web UI's proof-language toggle). The prose narration
    /// still restates the goal from a SUO-KIF reparse of `query` regardless
    /// of `dialect`; a TPTP-framed query just drops that opener line (same
    /// best-effort fallback as any other prose parse failure).
    pub fn ask_view_dialect(
        &self,
        query: &str,
        session: Option<&str>,
        opts: sigmakee_rs_core::NativeOpts,
        dialect: sigmakee_rs_core::Parser,
    ) -> AskResultView {
        let opts = sigmakee_rs_core::NativeOpts {
            session: session.map(str::to_string),
            ..opts
        };
        let result = self.kb.ask_query_dialect(query, &opts, dialect);
        AskResultView::project(
            &self.kb,
            result.status,
            result.given_steps,
            result.raw_output,
            &result.proof_kif,
            query,
        )
    }

    /// Sampled consistency audit with the native saturation prover over
    /// `target` (a sweep of a loaded file tag or the whole KB, or explicit
    /// sentences) and `sample`'s slice of it; `opts.selection` sizes each subproblem's neighborhood and
    /// `opts`' time limit and step cap bound each one.
    pub fn audit_view(
        &self,
        opts: sigmakee_rs_core::NativeOpts,
        sample: sigmakee_rs_core::AuditSample,
        target: AuditTarget<'_>,
    ) -> AuditResultView {
        let order = target.order(|scope| self.kb.audit_sweep_order(scope, sample.seed));
        let audit = self.kb.audit_sampled(&order, sample, &opts);
        AuditResultView::project(&self.kb, sample, audit, AuditStopReason::from_native)
    }
}

#[cfg(feature = "external-prover")]
impl<T: sigmakee_rs_core::HasTranslation + 'static>
    Session<sigmakee_rs_core::ExternalProverLayer<T>>
{
    /// Prove `query_kif` with the external prover and project the outcome
    /// (see [`AskResultView`]).  `session` names optional in-memory support
    /// assertions; `opts` carries the budget and SInE selection.
    pub fn ask_view(
        &self,
        query_kif: &str,
        session: Option<&str>,
        opts: &sigmakee_rs_core::ExternalOpts,
    ) -> AskResultView {
        self.ask_view_dialect(
            query_kif,
            session,
            opts,
            sigmakee_rs_core::Parser::Kif { options: None },
        )
    }

    /// [`ask_view`](Self::ask_view) with the query parsed in `dialect`.
    pub fn ask_view_dialect(
        &self,
        query: &str,
        session: Option<&str>,
        opts: &sigmakee_rs_core::ExternalOpts,
        dialect: sigmakee_rs_core::Parser,
    ) -> AskResultView {
        let opts = sigmakee_rs_core::ExternalOpts {
            session: session.map(str::to_string),
            ..opts.clone()
        };
        let result = self.kb.ask_query_dialect(query, &opts, dialect);
        AskResultView::project(
            &self.kb,
            result.status,
            result.given_steps,
            result.raw_output,
            &result.proof_kif,
            query,
        )
    }

    /// Sampled consistency audit with the external prover (at most one
    /// contradiction per subproblem); see the native `audit_view`.
    pub fn audit_view(
        &self,
        opts: sigmakee_rs_core::ExternalOpts,
        sample: sigmakee_rs_core::AuditSample,
        target: AuditTarget<'_>,
    ) -> AuditResultView {
        let order = target.order(|scope| self.kb.audit_sweep_order(scope, sample.seed));
        let audit = self.kb.audit_sampled(&order, sample, &opts);
        AuditResultView::project(&self.kb, sample, audit, AuditStopReason::from_external)
    }
}

#[cfg(all(feature = "external-prover", feature = "native-prover"))]
impl<S: sigmakee_rs_core::HasTranslation + 'static>
    Session<sigmakee_rs_core::ExternalProverLayer<sigmakee_rs_core::ProverLayer<S>>>
{
    /// [`ask_view_dialect`](Self::ask_view_dialect) on the nested native
    /// prover instead of the external backend.
    pub fn ask_view_dialect_native(
        &self,
        query: &str,
        session: Option<&str>,
        opts: sigmakee_rs_core::NativeOpts,
        dialect: sigmakee_rs_core::Parser,
    ) -> AskResultView {
        let opts = sigmakee_rs_core::NativeOpts {
            session: session.map(str::to_string),
            ..opts
        };
        let result = self.kb.ask_query_dialect_native(query, &opts, dialect);
        AskResultView::project(
            &self.kb,
            result.status,
            result.given_steps,
            result.raw_output,
            &result.proof_kif,
            query,
        )
    }

    /// [`audit_view`](Self::audit_view) on the nested native prover.
    pub fn audit_view_native(
        &self,
        opts: sigmakee_rs_core::NativeOpts,
        sample: sigmakee_rs_core::AuditSample,
        target: AuditTarget<'_>,
    ) -> AuditResultView {
        let order = target.order(|scope| self.kb.audit_sweep_order(scope, sample.seed));
        let audit = self
            .kb
            .audit_sampled_with(self.kb.native(), &order, sample, &opts);
        AuditResultView::project(&self.kb, sample, audit, AuditStopReason::from_native)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Source;
    use sigmakee_rs_core::TranslationLayer;

    #[test]
    fn test_case_view_preserves_minimum_language() {
        let tc = sigmakee_rs_core::parse_test_content(
            "(minLang tff) (query (lessThan -5.0 0.0))",
            "arithmetic.kif.tq",
        )
        .unwrap();
        let view = TestCaseView::from(&tc);
        assert_eq!(view.min_lang, Some("tff"));
        let json = serde_json::to_value(view).unwrap();
        assert_eq!(json["minLang"], "tff");
    }

    fn session_with(kif: &str) -> Session<TranslationLayer> {
        let mut s = Session::<TranslationLayer>::new("views-test".into());
        s.ingest(Source::Reader {
            name: "t.kif".into(),
            reader: Box::new(std::io::Cursor::new(Vec::from(kif))),
        });
        s
    }

    #[test]
    fn root_sentences_are_term_trees() {
        let s = session_with(
            "(subclass Animal Entity)
             (documentation Animal EnglishLanguage \"A living &%Object.\")
             (domain part 1 Object)
             (=> (instance ?X Animal) (exists (?X) (part ?X ?X)))",
        );
        let roots = s.root_sentences_view();
        let sym = |n: &str| KifTermView::Sym(n.into());
        let list = |items: Vec<KifTermView>| KifTermView::List(items);
        assert_eq!(roots.len(), 4);
        assert!(roots.contains(&list(vec![sym("subclass"), sym("Animal"), sym("Entity")])));
        assert!(roots.contains(&list(vec![
            sym("documentation"),
            sym("Animal"),
            sym("EnglishLanguage"),
            KifTermView::Str("\"A living &%Object.\"".into()),
        ])));
        assert!(roots.contains(&list(vec![
            sym("domain"),
            sym("part"),
            KifTermView::Num("1".into()),
            sym("Object"),
        ])));

        let rule = roots
            .iter()
            .find(|t| matches!(t, KifTermView::List(e) if e[0] == KifTermView::Op("=>".into())))
            .expect("the rule is a root");
        let KifTermView::List(rule) = rule else {
            unreachable!()
        };
        let var = |t: &KifTermView| match t {
            KifTermView::Var { name, index, row } => {
                assert_eq!((name.as_str(), *row), ("X", false));
                *index
            }
            other => panic!("not a variable: {other:?}"),
        };
        let KifTermView::List(ante) = &rule[1] else {
            panic!("antecedent is not a list")
        };
        let KifTermView::List(cons) = &rule[2] else {
            panic!("consequent is not a list")
        };
        assert_eq!(cons[0], KifTermView::Op("exists".into()));
        let KifTermView::List(body) = &cons[2] else {
            panic!("exists body is not a list")
        };
        // The quantifier rebinds ?X, so the two scopes get distinct indices.
        assert_ne!(var(&ante[1]), var(&body[1]));
        assert_eq!(var(&body[1]), var(&body[2]));
    }

    #[test]
    fn root_sentences_of_an_empty_kb() {
        assert!(session_with("").root_sentences_view().is_empty());
    }

    #[test]
    fn root_sentence_sources_follow_root_sentences() {
        let s = session_with(
            "(subclass Animal Entity)

             (=> (and (instance ?R Predicate) (?R @ROW))
                 (exists (?X) (inList ?X (ListFn @ROW))))",
        );
        let roots = s.root_sentences_view();
        let sources = s.root_sentence_sources();
        assert_eq!(sources.len(), roots.len());
        let rule = roots
            .iter()
            .position(|t| matches!(t, KifTermView::List(e) if e[0] == KifTermView::Op("=>".into())))
            .expect("the rule is a root");
        assert_eq!(
            sources[rule],
            SentenceSourceView {
                kif: "(=> (and (instance ?R Predicate) (?R @ROW)) \
                      (exists (?X) (inList ?X (ListFn @ROW))))"
                    .into(),
                file: Some("t.kif".into()),
                line: Some(3),
            }
        );
        let fact = sources.iter().find(|v| v.kif.starts_with("(subclass"));
        assert_eq!(fact.and_then(|v| v.line), Some(1));
    }

    #[test]
    fn root_sentence_sources_of_an_empty_kb() {
        assert!(session_with("").root_sentence_sources().is_empty());
    }

    #[test]
    fn symbol_kinds_and_ancestors() {
        let s = session_with(
            "(subclass Relation Entity)
             (subclass BinaryRelation Relation)
             (subclass Predicate Relation)
             (subclass BinaryPredicate BinaryRelation)
             (subclass BinaryPredicate Predicate)
             (instance part BinaryPredicate)
             (subclass Animal Entity)",
        );
        assert_eq!(s.symbol_kinds("Animal"), vec!["class"]);
        assert!(s.symbol_kinds("part").contains(&"predicate".to_string()));
        assert!(s.symbol_kinds("NoSuchTerm").is_empty());
        assert!(s.has_ancestor("part", "BinaryRelation"));
        assert!(!s.has_ancestor("Animal", "Relation"));
        assert!(!s.has_ancestor("NoSuchTerm", "Entity"));
    }

    #[cfg(any(feature = "external-prover", feature = "native-prover"))]
    #[test]
    fn parrot_uses_the_last_documented_english_language() {
        let s = session_with(
            "(documentation part EnglishLanguage \"Parthood.\")
             (documentation part EnglishWrittenLanguage \"Parthood.\")
             (format EnglishLanguage part \"%1 belongs to %2\")
             (format EnglishWrittenLanguage part \"%1 is a part of %2\")",
        );
        let english = s.parrot("(part Wheel Car)");
        assert!(english.contains("is a part of"), "{english}");
    }

    #[cfg(any(feature = "external-prover", feature = "native-prover"))]
    #[test]
    fn parrot_falls_back_to_english_language() {
        let s = session_with("(format EnglishLanguage part \"%1 is a part of %2\")");
        let english = s.parrot("(part Wheel Car)");
        assert!(english.contains("is a part of"), "{english}");
    }

    #[cfg(feature = "lexicon")]
    #[test]
    fn search_view_carries_wordnet_sense_and_uses_installed_lexicon() {
        use sigmakee_rs_core::lexicon::{Pos, WordNet};

        let mut s =
            session_with("(documentation Canine EnglishLanguage \"A carnivorous mammal.\")");
        let wn = std::sync::Arc::new(WordNet::from_texts(
            [(
                "02084071 05 n 01 dog 0 001 @ 02083346 n 0000 | a dog &%Canine+\n",
                Pos::Noun,
                "WordNetMappings30-noun.txt",
            )],
            None,
            None,
        ));
        s.set_lexicon(Some(wn));

        let hits = s.search_view("dog", &sigmakee_rs_core::SearchOpts::default());
        let hit = hits
            .iter()
            .find(|h| h.symbol == "Canine")
            .expect("WordNet-sourced Canine hit");
        assert_eq!(hit.source, "wn");
        assert_eq!(hit.sense, "dog#n#1+");

        let summed: f32 = hit.rank_breakdown.iter().map(|c| c.value).sum();
        assert!(
            (hit.rank - summed).abs() < 1e-4,
            "rank {} != breakdown sum {summed}",
            hit.rank
        );
        assert!(
            hit.rank_breakdown
                .iter()
                .any(|c| c.label == "subsuming WordNet anchor"),
            "breakdown missing anchor-strength label: {:?}",
            hit.rank_breakdown
                .iter()
                .map(|c| &c.label)
                .collect::<Vec<_>>()
        );
    }

    #[cfg(feature = "lexicon")]
    fn session_with_senses() -> Session<TranslationLayer> {
        use sigmakee_rs_core::lexicon::{Pos, WordNet};

        let mut s = session_with("(subclass Canine Animal)");
        let noun = "\
;; header comment
02084071 05 n 03 dog 0 domestic_dog 0 Canis_familiaris 0 000 | a domesticated canine &%Canine+ &%DomesticDog=
02085374 05 n 01 doghouse 0 000 | outbuilding for a dog &%Building+
03100490 06 n 01 car 0 000 | a motor vehicle &%Automobile=
03100500 06 n 01 widget 0 000 | an unnamed gadget
03100510 06 n 01 rex 0 000 | a particular dog &%Dog@ &%Cat]
";
        let verb = "02084071 38 v 01 dog 0 000 | go after with the intent to catch &%Pursuing+\n";
        let wn = std::sync::Arc::new(WordNet::from_texts(
            [
                (noun, Pos::Noun, "WordNetMappings30-noun.txt"),
                (verb, Pos::Verb, "WordNetMappings30-verb.txt"),
            ],
            None,
            None,
        ));
        s.set_lexicon(Some(wn));
        s
    }

    #[cfg(feature = "lexicon")]
    fn page(limit: usize) -> WordNetSenseFilter {
        WordNetSenseFilter {
            limit,
            ..Default::default()
        }
    }

    #[cfg(feature = "lexicon")]
    fn ids(view: &CappedView<WordNetSenseView>) -> Vec<&str> {
        view.items.iter().map(|v| v.id.as_str()).collect()
    }

    #[cfg(feature = "lexicon")]
    #[test]
    fn wordnet_senses_view_by_word_carries_location_and_every_anchor() {
        let s = session_with_senses();
        let senses = s.wordnet_senses_view("dog", &page(10));
        assert_eq!(senses.total, 2);
        let noun = senses
            .items
            .iter()
            .find(|v| v.pos == "n")
            .expect("noun sense");
        assert_eq!(noun.id, "02084071-n");
        assert_eq!(noun.offset, "02084071");
        assert_eq!(noun.label, "dog#n#1");
        assert_eq!(noun.words, ["dog", "domestic dog", "Canis familiaris"]);
        assert_eq!(noun.gloss, "a domesticated canine");
        assert_eq!(
            noun.mappings
                .iter()
                .map(|m| format!("{}{}", m.term, m.suffix))
                .collect::<Vec<_>>(),
            ["Canine+", "DomesticDog="]
        );
        assert_eq!(noun.file, "WordNetMappings30-noun.txt");
        assert_eq!(noun.line, 2);
        assert!(senses.items.iter().any(|v| v.id == "02084071-v"));

        let first = s.wordnet_senses_view("dog", &page(1));
        assert_eq!((first.items.len(), first.total), (1, 2));
    }

    #[cfg(feature = "lexicon")]
    #[test]
    fn wordnet_senses_view_prefix_term_and_id_lookups() {
        let s = session_with_senses();

        let prefix = s.wordnet_senses_view("doghou", &page(10));
        assert_eq!(prefix.items.len(), 1);
        assert_eq!(prefix.items[0].words, ["doghouse"]);

        let by_term = s.wordnet_senses_view(
            "DomesticDog",
            &WordNetSenseFilter {
                by_term: true,
                ..page(10)
            },
        );
        assert_eq!(ids(&by_term), ["02084071-n"]);
        assert!(by_term.items[0].label.is_empty());

        assert_eq!(s.wordnet_senses_view("02084071", &page(10)).total, 2);
        let verb = s.wordnet_senses_view("02084071-v", &page(10));
        assert_eq!(verb.items[0].mappings[0].term, "Pursuing");

        assert_eq!(s.wordnet_senses_view("02084071-x", &page(10)).total, 0);
        assert_eq!(s.wordnet_senses_view("zzz", &page(10)).total, 0);
    }

    #[cfg(feature = "lexicon")]
    #[test]
    fn wordnet_senses_view_offers_near_spellings_of_an_unknown_word() {
        let s = session_with_senses();
        let swapped = s.wordnet_senses_view("dgo", &page(10));
        assert_eq!(ids(&swapped), ["02084071-n", "02084071-v"]);
        assert_eq!(swapped.items[0].label, "dog#n#1");
        let typo = s.wordnet_senses_view("Doghoose", &page(10));
        assert_eq!(typo.items[0].words, ["doghouse"]);
        assert_eq!(s.wordnet_senses_view("widgettt", &page(10)).total, 1);
        assert_eq!(s.wordnet_senses_view("wodgettt", &page(10)).total, 0);
        // Exact: a word's own senses, or nothing.
        let exact = WordNetSenseFilter {
            exact: true,
            ..page(10)
        };
        assert_eq!(s.wordnet_senses_view("dgo", &exact).total, 0);
        assert_eq!(s.wordnet_senses_view("dogh", &exact).total, 0);
        assert_eq!(
            ids(&s.wordnet_senses_view("dog", &exact)),
            ["02084071-n", "02084071-v"]
        );
    }

    #[cfg(feature = "lexicon")]
    #[test]
    fn edit_distance_counts_each_kind_of_edit_up_to_the_bound() {
        assert_eq!(edit_distance_within("monterey", "monterey", 2), Some(0));
        assert_eq!(edit_distance_within("montery", "monterey", 2), Some(1));
        assert_eq!(edit_distance_within("montreey", "monterey", 2), Some(1));
        assert_eq!(edit_distance_within("mantery", "monterey", 2), Some(2));
        assert_eq!(edit_distance_within("mxntxry", "monterey", 2), None);
        assert_eq!(edit_distance_within("dog", "doghouse", 2), None);
        assert_eq!(edit_distance_within("", "ab", 2), Some(2));
    }

    #[cfg(feature = "lexicon")]
    #[test]
    fn wordnet_senses_view_browses_everything_in_file_order_with_paging() {
        let s = session_with_senses();
        let all = s.wordnet_senses_view("  ", &page(100));
        assert_eq!(all.total, 6);
        assert_eq!(
            ids(&all),
            [
                "02084071-n",
                "02085374-n",
                "03100490-n",
                "03100500-n",
                "03100510-n",
                "02084071-v"
            ]
        );
        let second = s.wordnet_senses_view(
            "",
            &WordNetSenseFilter {
                offset: 2,
                ..page(2)
            },
        );
        assert_eq!(second.total, 6);
        assert_eq!(ids(&second), ["03100490-n", "03100500-n"]);
    }

    #[cfg(feature = "lexicon")]
    #[test]
    fn wordnet_senses_view_filters_by_mapping_kind_and_pos() {
        let s = session_with_senses();
        let kinds = |kinds: &[&str]| WordNetSenseFilter {
            kinds: kinds.iter().map(|k| k.to_string()).collect(),
            ..page(100)
        };
        assert_eq!(
            ids(&s.wordnet_senses_view("", &kinds(&["unmapped"]))),
            ["03100500-n"]
        );
        assert_eq!(
            ids(&s.wordnet_senses_view("", &kinds(&["equivalent"]))),
            ["02084071-n", "03100490-n"]
        );
        assert_eq!(
            ids(&s.wordnet_senses_view("", &kinds(&["instance", "anti_instance"]))),
            ["03100510-n"]
        );
        assert_eq!(
            ids(&s.wordnet_senses_view("dog", &kinds(&["subsuming"]))),
            ["02084071-n", "02084071-v"]
        );
        let verbs = WordNetSenseFilter {
            pos: Some("v".into()),
            ..kinds(&["subsuming"])
        };
        assert_eq!(ids(&s.wordnet_senses_view("", &verbs)), ["02084071-v"]);
    }

    #[cfg(feature = "lexicon")]
    #[test]
    fn wordnet_senses_view_is_empty_without_a_lexicon() {
        let s = session_with("(subclass Canine Animal)");
        assert_eq!(s.wordnet_senses_view("dog", &page(10)).total, 0);
    }

    /// The key behavior the WordNet-mappings field exists for: a hit found
    /// purely by plain documentation text (source "doc", nothing to do with
    /// WordNet) still lists the symbol's WordNet senses when it has any --
    /// `wordnet` is populated for every hit, not just WordNet-*sourced*
    /// ones, and independent of `wordnet_only`.
    #[cfg(feature = "lexicon")]
    #[test]
    fn search_view_lists_wordnet_mappings_on_a_non_wordnet_sourced_hit() {
        use sigmakee_rs_core::lexicon::{Pos, WordNet};

        let mut s =
            session_with("(documentation Canine EnglishLanguage \"A carnivorous mammal.\")");
        let wn = std::sync::Arc::new(WordNet::from_texts(
            [(
                "02084071 05 n 03 dog 0 domestic_dog 0 Canis_familiaris 0 001 @ 02083346 n 0000 | a domesticated canine &%Canine+\n",
                Pos::Noun,
                "WordNetMappings30-noun.txt",
            )],
            None,
            None,
        ));
        s.set_lexicon(Some(wn));

        // "canine" matches Canine's own documentation text directly -- a
        // plain "doc" hit, not routed through WordNet expansion at all.
        let hits = s.search_view("canine", &sigmakee_rs_core::SearchOpts::default());
        let hit = hits
            .iter()
            .find(|h| h.symbol == "Canine")
            .expect("Canine hit");
        assert_eq!(
            hit.source, "doc",
            "this hit must come from the text scan, not WordNet"
        );
        assert_eq!(
            hit.sense, "",
            "no particular sense matched -- this wasn't a WordNet hit"
        );

        assert_eq!(
            hit.wordnet.len(),
            1,
            "{:?}",
            hit.wordnet.iter().map(|w| &w.words).collect::<Vec<_>>()
        );
        let m = &hit.wordnet[0];
        assert_eq!(m.words, "dog, domestic dog, Canis familiaris");
        assert_eq!(m.pos, "n");
        assert_eq!(m.mapping, "subsuming");
        assert_eq!(m.suffix, "+");
        assert_eq!(m.gloss, "a domesticated canine");
    }

    #[cfg(feature = "lexicon")]
    #[test]
    fn search_view_wordnet_mappings_empty_without_a_lexicon() {
        let s = session_with("(documentation Canine EnglishLanguage \"A carnivorous mammal.\")");
        let hits = s.search_view("canine", &sigmakee_rs_core::SearchOpts::default());
        let hit = hits
            .iter()
            .find(|h| h.symbol == "Canine")
            .expect("Canine hit");
        assert!(hit.wordnet.is_empty());
    }

    #[test]
    fn stats_view_counts_files_axioms_and_rules() {
        let s =
            session_with("(subclass Dog Mammal)\n(=> (instance ?X Dog) (instance ?X Mammal))\n");
        let v = s.stats_view();
        assert_eq!(v.files, 1);
        assert_eq!(v.axioms, 2);
        assert_eq!(v.rules, 1);
        assert_eq!(v.rules_first_order, 1);
        assert_eq!(v.rules_higher_order, 0);
        assert!(v.symbols >= 2, "Dog and Mammal at least; got {}", v.symbols);
    }

    #[test]
    fn stats_view_splits_first_order_and_higher_order_rules() {
        let s = session_with(
            r#"
            (instance Relation Class)
            (=> (instance ?X Dog) (instance ?X Mammal))
            (=> (instance ?REL Relation) (?REL Fido Fido))
        "#,
        );
        let v = s.stats_view();
        assert_eq!(v.rules, 2);
        assert_eq!(v.rules_first_order, 1);
        assert_eq!(v.rules_higher_order, 1);
        assert_eq!(v.rules_first_order + v.rules_higher_order, v.rules);
    }

    #[test]
    fn stats_view_breaks_higher_order_rules_into_categories() {
        let s = session_with(
            r#"
            (instance Relation Class)
            (=> (holdsDuring ?T (attribute ?X Happy)) (holdsDuring ?T (attribute ?X Alive)))
            (=> (holdsDuring ?T (knows ?A (attribute ?X Happy))) (believes ?A (attribute ?X Happy)))
            (=> (instance ?REL Relation) (?REL Fido Fido))
            (=> (holdsDuring ?T (instance ?X Dog)) (instance ?X Mammal))
        "#,
        );
        let v = s.stats_view();
        let count = |name: &str| {
            v.rules_higher_order_categories
                .iter()
                .find(|c| c.category == name)
                .map(|c| c.rules)
        };
        assert_eq!(v.rules_higher_order, 4);
        assert_eq!(count("temporal"), Some(3));
        assert_eq!(count("epistemic"), Some(1));
        assert_eq!(count("deontic"), Some(0));
        assert_eq!(v.rules_higher_order_other, 1);
    }

    #[test]
    fn file_stats_view_buckets_kinds_terms_and_dependencies() {
        let mut s = Session::<TranslationLayer>::new("views-test".into());
        s.ingest(Source::Reader {
            name: "types.kif".into(),
            reader: Box::new(std::io::Cursor::new(Vec::from(
                "(subclass Dog Mammal)\n\
                     (documentation Dog EnglishLanguage \"A dog.\")\n",
            ))),
        });
        s.ingest(Source::Reader {
            name: "rules.kif".into(),
            reader: Box::new(std::io::Cursor::new(Vec::from(
                "(=> (instance ?X Dog) (instance ?X Mammal))\n\
                     (partOf Rex Rex)\n",
            ))),
        });

        let types = s.file_stats_view("types.kif").expect("types.kif loaded");
        assert_eq!(types.axioms, 2);
        assert_eq!(types.axiom_kinds.typing, 1);
        assert_eq!(types.axiom_kinds.documentation, 1);
        assert!(types.depends_on.is_empty());

        let rules = s.file_stats_view("rules.kif").expect("rules.kif loaded");
        assert_eq!(rules.axioms, 2);
        assert_eq!(rules.axiom_kinds.conditionals, 1);
        assert_eq!(rules.axiom_kinds.facts, 1);
        // Dog is typed in types.kif, not here -- rules.kif depends on it.
        assert_eq!(rules.depends_on, vec!["types.kif".to_string()]);
        // Rex is used but never typed anywhere, so it isn't a dependency.
        assert!(!rules.depends_on.contains(&"__missing__".to_string()));

        assert!(s.file_stats_view("nope.kif").is_none());
    }

    #[test]
    fn manpage_detail_projects_references_with_kif_text() {
        // The rule is an ordinary reference; the `subclass` sentence rides
        // along as a `taxonomy`-kind reference (the core keeps it out of its
        // own REFERENCES bucket, the detail view lists every occurrence).
        let s =
            session_with("(subclass Dog Mammal)\n(=> (instance ?X Dog) (instance ?X Mammal))\n");
        let d = s.manpage_detail("Dog").expect("Dog has a man page");
        assert_eq!(d.name, "Dog");
        assert!(
            d.references.iter().any(|r| r.kif.contains("Dog")),
            "references should carry rendered KIF; got {:?}",
            d.references.iter().map(|r| &r.kif).collect::<Vec<_>>()
        );
        let taxonomy: Vec<_> = d
            .references
            .iter()
            .filter(|r| r.kind == "taxonomy")
            .collect();
        assert_eq!(taxonomy.len(), 1, "one subclass reference expected");
        assert_eq!(taxonomy[0].head.as_deref(), Some("subclass"));
        assert_eq!(taxonomy[0].arg_pos, Some(1));
        let rule = d
            .references
            .iter()
            .find(|r| r.kind == "=>")
            .expect("the rule is a reference");
        // `(=> (instance ?X Dog) (instance ?X Mammal))`: Dog only on the left.
        assert_eq!(rule.roles, vec!["antecedent".to_string()]);
        let mammal = s.manpage_detail("Mammal").expect("Mammal has a man page");
        let rule = mammal
            .references
            .iter()
            .find(|r| r.kind == "=>")
            .expect("rule");
        assert_eq!(rule.roles, vec!["consequent".to_string()]);
        assert!(s.manpage_detail("NoSuchSymbol__").is_none());
    }

    #[cfg(feature = "lexicon")]
    #[test]
    fn manpage_detail_lists_wordnet_mappings_when_a_lexicon_is_installed() {
        use sigmakee_rs_core::lexicon::{Pos, WordNet};

        let mut s = session_with("(instance Canine SetOrClass)");
        let wn = std::sync::Arc::new(WordNet::from_texts(
            [(
                "02084071 05 n 01 dog 0 001 @ 02083346 n 0000 | a domesticated canine &%Canine+\n",
                Pos::Noun,
                "WordNetMappings30-noun.txt",
            )],
            None,
            None,
        ));
        s.set_lexicon(Some(wn));

        let d = s.manpage_detail("Canine").expect("Canine has a man page");
        assert_eq!(d.wordnet.len(), 1);
        assert_eq!(d.wordnet[0].words, "dog");
        assert_eq!(d.wordnet[0].id, "02084071-n");
        assert_eq!(d.wordnet[0].mapping, "subsuming");
        assert_eq!(d.wordnet[0].gloss, "a domesticated canine");

        // A symbol with no WordNet anchor gets an empty list, not an error.
        let unrelated = s.manpage_detail("SetOrClass").expect("core SUMO symbol");
        assert!(unrelated.wordnet.is_empty());
    }

    /// Project a captured Vampire transcript the way the external layer's
    /// runners do (shared parser, then the ask view).
    #[cfg(feature = "external-prover")]
    fn transcript_view(s: &Session<TranslationLayer>, raw: &str, query: &str) -> AskResultView {
        let r = sigmakee_rs_core::result_from_transcript(
            raw,
            "",
            sigmakee_rs_core::ProverMode::Prove,
            std::time::Duration::ZERO,
        );
        AskResultView::project(s.kb(), r.status, None, r.raw_output, &r.proof_kif, query)
    }

    #[cfg(feature = "external-prover")]
    #[test]
    fn ask_result_view_reconstructs_proof_as_tptp() {
        let s = session_with("(subclass Dog Mammal)\n");
        let raw = "\
% SZS status Theorem for input
% SZS output start Proof for input
fof(f1,axiom,(
  s__subclass(s__Dog,s__Mammal)),
  file('/work/input.p',kb_1)).
fof(f2,axiom,(
  $false),
  inference(resolution,[],[f1])).
% SZS output end Proof for input
";
        let view = transcript_view(&s, raw, "(subclass Dog Mammal)");
        assert_eq!(view.proof.len(), 2);
        // Both steps are ground clausal literals, so `Auto` reconstructs
        // them as `cnf(...)`, not `fof(...)` -- either is a correctly
        // reconstructed framed statement.
        assert!(
            view.proof.iter().all(|s| {
                s.tptp
                    .as_deref()
                    .is_some_and(|t| t.contains("cnf(") || t.contains("fof("))
            }),
            "expected each step's tptp field to carry a reconstructed TPTP statement, got: {:?}",
            view.proof.iter().map(|s| &s.tptp).collect::<Vec<_>>()
        );
        assert!(
            view.proof_tptp_prologue.is_empty(),
            "untyped FOF has no preamble"
        );
    }

    #[cfg(feature = "external-prover")]
    #[test]
    fn ask_result_view_proof_tptp_empty_without_a_proof() {
        let s = session_with("(subclass Dog Mammal)\n");
        // No SZS proof section -- Unknown/no proof.
        let view = transcript_view(
            &s,
            "% SZS status Unknown for input\n",
            "(subclass Dog Mammal)",
        );
        assert!(view.proof.is_empty());
        assert!(view.proof_tptp_prologue.is_empty());
    }

    #[test]
    fn taxonomy_view_carries_edges_both_ways() {
        let s = session_with("(subclass Dog Mammal)\n");
        let up = s.taxonomy_view("Dog");
        assert!(up.parents.iter().any(|e| e.parent == "Mammal"));
        let down = s.taxonomy_view("Mammal");
        assert!(down.children.iter().any(|e| e.parent == "Dog"));
    }

    #[test]
    fn natural_languages_view_falls_back_to_english_when_nothing_is_documented() {
        let s = session_with("(subclass Dog Mammal)\n");
        let langs = s.natural_languages_view();
        let symbols: Vec<&str> = langs.iter().map(|l| l.symbol.as_str()).collect();
        assert_eq!(symbols, [DEFAULT_LANGUAGE]);
    }

    #[test]
    fn natural_languages_view_never_shadows_a_documented_language_with_the_placeholder() {
        let s = session_with(&format!(
            "(instance OtherLanguage {cls})\n\
             (format OtherLanguage subclass \"%1 is %n a subclass of %2\")\n\
             (termFormat OtherLanguage OtherLanguage \"other language\")\n",
            cls = NATURAL_LANGUAGE_CLASS
        ));
        let langs = s.natural_languages_view();
        let symbols: Vec<&str> = langs.iter().map(|l| l.symbol.as_str()).collect();
        assert_eq!(symbols, ["OtherLanguage"]);
        assert_eq!(langs[0].label, "other language");
    }

    #[test]
    fn natural_languages_view_excludes_languages_without_format_or_term_format() {
        let s = session_with(&format!(
            "(instance FooLanguage {cls})\n\
             (instance BarLanguage {cls})\n\
             (format BarLanguage subclass \"%1 is %n a subclass of %2\")\n",
            cls = NATURAL_LANGUAGE_CLASS
        ));
        let langs = s.natural_languages_view();
        let symbols: Vec<&str> = langs.iter().map(|l| l.symbol.as_str()).collect();
        assert!(
            symbols.contains(&"BarLanguage"),
            "BarLanguage has a format entry and should be listed: {symbols:?}"
        );
        assert!(
            !symbols.contains(&"FooLanguage"),
            "FooLanguage has no format/termFormat entry and should be excluded: {symbols:?}"
        );
    }

    #[test]
    fn diagnostic_view_preserves_span_fields() {
        let mut s = session_with("(subclass Dog Mammal)\n");
        let diags = s.validate_formula("(subclass Dog)").unwrap();
        let views = DiagnosticView::from_slice(&diags);
        assert_eq!(views.len(), diags.len());
        if let (Some(v), Some(d)) = (views.first(), diags.first()) {
            assert_eq!(v.line, d.range.line);
            assert_eq!(v.message, d.message);
        }
    }

    #[test]
    fn manpage_domains_serialize_as_flat_rows_with_arity_gaps() {
        let s = session_with(
            "(instance MeasureFn BinaryFunction)
             (domain MeasureFn 1 RealNumber)
             (domain MeasureFn 2 UnitOfMeasure)
             (range MeasureFn PhysicalQuantity)
             (instance sparse BinaryPredicate)
             (domain sparse 2 Entity)
             (subrelation narrow sparse)",
        );
        let json = |name: &str| {
            let detail = s.manpage_detail(name).expect(name);
            serde_json::to_value(&detail).expect("serializable")
        };
        let measure = json("MeasureFn");
        let rows = measure["domains"].as_array().expect("array");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["position"], 1);
        assert_eq!(rows[0]["type"], "RealNumber");
        assert_eq!(rows[0]["status"], "declared");
        assert_eq!(rows[0]["inherited_from"], serde_json::Value::Null);
        assert_eq!(measure["range"]["type"], "PhysicalQuantity");

        let sparse = json("sparse");
        let rows = sparse["domains"].as_array().expect("array");
        assert_eq!(rows[0]["status"], "undeclared", "arity gap is a row");
        assert_eq!(rows[0]["type"], serde_json::Value::Null);
        assert_eq!(rows[1]["type"], "Entity");

        let narrow = json("narrow");
        let rows = narrow["domains"].as_array().expect("array");
        assert_eq!(rows[1]["status"], "inherited");
        assert_eq!(rows[1]["inherited_from"], "sparse");
    }

    #[cfg(any(feature = "external-prover", feature = "native-prover"))]
    mod audit_stop_reason {
        use super::super::AuditStopReason;
        use sigmakee_rs_core::prover::TerminationReason as TR;
        use sigmakee_rs_core::{ProverResult, ProverStatus};

        fn result(
            status: ProverStatus,
            termination: Option<TR>,
            complete: Option<bool>,
        ) -> ProverResult {
            ProverResult {
                status,
                termination,
                complete_saturation: complete,
                ..Default::default()
            }
        }

        #[test]
        fn verdicts_have_no_stop_reason() {
            for st in [ProverStatus::Consistent, ProverStatus::Inconsistent] {
                let r = result(st, Some(TR::Saturation), Some(true));
                assert_eq!(AuditStopReason::from_native(&r), None);
                assert_eq!(AuditStopReason::from_external(&r), None);
            }
        }

        #[test]
        fn native_distinguishes_step_limit_from_incomplete_load() {
            let steps = result(ProverStatus::Unknown, Some(TR::GaveUp), None);
            assert_eq!(
                AuditStopReason::from_native(&steps),
                Some(AuditStopReason::StepLimit)
            );
            let load = result(ProverStatus::Unknown, Some(TR::GaveUp), Some(false));
            assert_eq!(
                AuditStopReason::from_native(&load),
                Some(AuditStopReason::IncompleteLoad)
            );
            let time = result(ProverStatus::Timeout, Some(TR::TimeLimit), None);
            assert_eq!(
                AuditStopReason::from_native(&time),
                Some(AuditStopReason::TimeLimit)
            );
        }

        #[test]
        fn external_never_reports_a_step_limit() {
            let r = result(ProverStatus::Unknown, Some(TR::GaveUp), None);
            assert_eq!(
                AuditStopReason::from_external(&r),
                Some(AuditStopReason::GaveUp)
            );
            let t = result(ProverStatus::Unknown, Some(TR::TimeLimit), None);
            assert_eq!(
                AuditStopReason::from_external(&t),
                Some(AuditStopReason::TimeLimit)
            );
        }
    }
}

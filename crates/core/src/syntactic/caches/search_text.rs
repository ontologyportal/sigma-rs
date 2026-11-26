//! `syntactic::search_text` -- the natural-language text attached to each
//! symbol, kept apart from the sentence store so search scans one compact
//! table instead of fetching every text-bearing sentence:
//!
//! ```text
//! (termFormat    Language Symbol   "short name")
//! (documentation Symbol   Language "long text...")
//! (format        Language Relation "format-string")
//! ```
//!
//! Keyed by the described symbol.  Maintained from `RelationAdded` /
//! `RelationRemoved`; there is no compute-on-miss -- a missing key means the
//! symbol has no text.

use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::cache::events::{Event, EventKind};
use crate::cache::{EagerMapBehavior, EntryCache};
use crate::syntactic::caches::sentences::SentenceCache;
use crate::syntactic::sentence::Sentence;
use crate::syntactic::SyntacticLayer;
use crate::types::{Element, Literal, SentenceId, SymbolId};

/// Which predicate a [`TextField`] came from.  Ordered by how good a
/// description of the symbol the field is as a search citation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub(crate) enum TextKind {
    TermFormat,
    Documentation,
    Format,
}

impl TextKind {
    /// `(kind, symbol seat, language seat, text seat)` for a head name;
    /// seats index `Sentence::elements`, where seat 0 is the head.
    fn schema(head: &str) -> Option<(Self, usize, usize, usize)> {
        match head {
            "termFormat" => Some((Self::TermFormat, 2, 1, 3)),
            "documentation" => Some((Self::Documentation, 1, 2, 3)),
            "format" => Some((Self::Format, 2, 1, 3)),
            _ => None,
        }
    }
}

/// One piece of text describing a symbol.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct TextField {
    pub(crate) kind: TextKind,
    /// The root sentence that states it.
    pub(crate) sid: SentenceId,
    pub(crate) language: SymbolId,
    /// The string literal as written, surrounding quotes included.
    pub(crate) text: String,
}

/// The symbol a text-bearing `sentence` describes, and the field it carries.
/// `None` for any other sentence, or one whose seats hold the wrong kinds.
fn text_field(sid: SentenceId, sentence: &Sentence) -> Option<(SymbolId, TextField)> {
    let Some(Element::Symbol(head)) = sentence.elements.first() else {
        return None;
    };
    let (kind, symbol_seat, language_seat, text_seat) = TextKind::schema(&head.name())?;
    let Some(Element::Symbol(symbol)) = sentence.elements.get(symbol_seat) else {
        return None;
    };
    let Some(Element::Symbol(language)) = sentence.elements.get(language_seat) else {
        return None;
    };
    let Some(Element::Literal(Literal::Str(text))) = sentence.elements.get(text_seat) else {
        return None;
    };
    Some((
        symbol.id(),
        TextField {
            kind,
            sid,
            language: language.id(),
            text: text.clone(),
        },
    ))
}

/// Behavior for the `syntactic::search_text` eager keyed index.
#[derive(Debug, Default)]
pub(crate) struct SearchText;

impl EagerMapBehavior for SearchText {
    type Parent = SyntacticLayer;
    type Key = SymbolId;
    /// A symbol's fields, ordered by `(kind, sid)`.
    type Value = Arc<Vec<TextField>>;
    type Side = ();
    type SideSnapshot = ();

    const NAME: &'static str = "syntactic::search_text";

    fn consumes(&self) -> &'static [EventKind] {
        &[EventKind::RelationAdded, EventKind::RelationRemoved]
    }

    fn reads(&self) -> &'static [&'static str] {
        &[SentenceCache::NAME]
    }

    fn react(
        &self,
        parent: &SyntacticLayer,
        events: &[&Event],
        store: &EntryCache<SymbolId, Arc<Vec<TextField>>>,
        _side: &(),
    ) -> Vec<Event> {
        for event in events {
            match event {
                Event::RelationAdded { sid, .. } => {
                    let Some((symbol, field)) = parent
                        .sentence(*sid)
                        .and_then(|sentence| text_field(*sid, &sentence))
                    else {
                        continue;
                    };
                    store.modify_entry(symbol, |fields| {
                        let fields = Arc::make_mut(fields);
                        let order = (field.kind, field.sid);
                        if let Err(at) = fields.binary_search_by_key(&order, |f| (f.kind, f.sid)) {
                            fields.insert(at, field);
                        }
                    });
                }
                Event::RelationRemoved { sid, sentence } => {
                    let Some((symbol, _)) = text_field(*sid, sentence) else {
                        continue;
                    };
                    store.modify_entry(symbol, |fields| {
                        Arc::make_mut(fields).retain(|f| f.sid != *sid);
                    });
                    if store.get(&symbol).is_some_and(|fields| fields.is_empty()) {
                        store.evict_keys(&[symbol]);
                    }
                }
                _ => {}
            }
        }
        Vec::new()
    }
}

impl SyntacticLayer {
    /// Visit every symbol that has search text, with its fields ordered by
    /// `(kind, sid)`.
    pub(crate) fn for_each_search_text(&self, mut visit: impl FnMut(SymbolId, &[TextField])) {
        self.search_text
            .for_each(|(symbol, fields)| visit(*symbol, fields));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{KnowledgeBase, TranslationLayer};
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    const KIF: &str = r#"
        (documentation Dog EnglishLanguage "A loyal animal.")
        (termFormat EnglishLanguage Dog "dog")
        (termFormat FrenchLanguage Dog "chien")
        (format EnglishLanguage owns "%1 owns %2")
        (instance Rex Dog)
    "#;

    /// `symbol name -> [(kind, text)]` for every indexed symbol.
    fn indexed(kb: &KnowledgeBase<TranslationLayer>) -> BTreeMap<String, Vec<(TextKind, String)>> {
        let syn = &kb.layer.semantic.syntactic;
        let mut out = BTreeMap::new();
        syn.for_each_search_text(|symbol, fields| {
            let name = syn.sym_name(symbol).expect("interned").name().to_string();
            let mut texts: Vec<(TextKind, String)> =
                fields.iter().map(|f| (f.kind, f.text.clone())).collect();
            texts.sort();
            out.insert(name, texts);
        });
        out
    }

    fn load(text: &str) -> KnowledgeBase<TranslationLayer> {
        let mut kb = KnowledgeBase::<TranslationLayer>::new();
        let r = kb.reload_kif(text, &PathBuf::from("t.kif"), "t.kif");
        assert!(r.ok, "ingest failed: {:?}", r.diagnostics);
        kb
    }

    #[test]
    fn indexes_the_three_text_predicates_under_the_described_symbol() {
        let kb = load(KIF);
        let got = indexed(&kb);
        assert_eq!(
            got.keys().map(String::as_str).collect::<Vec<_>>(),
            ["Dog", "owns"],
            "only symbols with text are indexed"
        );
        assert_eq!(
            got["Dog"],
            [
                (TextKind::TermFormat, "\"chien\"".to_string()),
                (TextKind::TermFormat, "\"dog\"".to_string()),
                (TextKind::Documentation, "\"A loyal animal.\"".to_string()),
            ]
        );
        assert_eq!(
            got["owns"],
            [(TextKind::Format, "\"%1 owns %2\"".to_string())]
        );
    }

    #[test]
    fn fields_follow_edits_and_empty_symbols_are_dropped() {
        let mut kb = load(KIF);
        let r = kb.reload_kif(
            r#"(termFormat EnglishLanguage Dog "hound")"#,
            &PathBuf::from("t.kif"),
            "t.kif",
        );
        assert!(r.ok, "reload failed: {:?}", r.diagnostics);
        let got = indexed(&kb);
        assert_eq!(got.len(), 1, "owns lost its only field: {got:?}");
        assert_eq!(
            got["Dog"],
            [(TextKind::TermFormat, "\"hound\"".to_string())]
        );
    }

    #[test]
    fn malformed_text_sentences_are_ignored() {
        let kb = load(
            r#"
            (termFormat EnglishLanguage Dog Cat)
            (documentation "Dog" EnglishLanguage "text")
            (format EnglishLanguage)
            "#,
        );
        assert!(indexed(&kb).is_empty());
    }
}

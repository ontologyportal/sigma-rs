//! `semantic::documentation` cache: memoises the documentation-style entries for
//! a symbol across every relation in the `DOCUMENTATION_RELATIONS` set —
//! `documentation`, `format`, and `termFormat`.  Each entry records its source
//! relation (`DocEntry::rel`) plus the language and text.  All languages are
//! stored; the wrapper filters by language.

use crate::cache::{CacheBehavior, EntryCache};
use crate::semantics::consts::{
    DOCUMENTATION_RELATIONS, DOC_RELATION, FORMAT_RELATION, TERM_RELATION,
};
use crate::semantics::types::{DocEntry, Scope, Scoped};
use crate::semantics::SemanticLayer;
use crate::syntactic::caches::session::session_id;
use crate::{Element, Literal, SentenceId, SymbolId};

/// Behavior for the `semantic::documentation` cache.
#[derive(Debug, Default)]
pub(crate) struct Documentation;

impl CacheBehavior for Documentation {
    type Parent = SemanticLayer;
    type Key = Scoped<SymbolId>;
    type Value = Vec<DocEntry>;
    type Side = ();
    type SideSnapshot = ();
    type Tag = ();

    const NAME: &'static str = "semantic::documentation";

    fn generate(
        &self,
        parent: &SemanticLayer,
        &Scoped { scope, key: sym }: &Scoped<SymbolId>,
    ) -> Vec<DocEntry> {
        let mut out = Vec::new();
        for (_, rel) in DOCUMENTATION_RELATIONS {
            out.extend(collect_doc_entries(parent, rel.id(), sym, scope));
        }
        out
    }

    fn consumes(&self) -> &'static [crate::cache::events::EventKind] {
        use crate::cache::events::EventKind;
        &[
            EventKind::OtherRootsChanged,
            EventKind::AxiomsPromoted,
            EventKind::AxiomsRetracted,
            EventKind::SessionScopeChanged,
            EventKind::SessionRetracted,
        ]
    }

    fn reads(&self) -> &'static [&'static str] {
        &[
            "syntactic::sentences",
            "syntactic::residue_index",
            "syntactic::sessions",
        ]
    }

    fn react(
        &self,
        parent: &SemanticLayer,
        events: &[&crate::cache::events::Event],
        store: &EntryCache<Scoped<SymbolId>, Vec<DocEntry>>,
        _side: &Self::Side,
    ) -> Vec<crate::cache::events::Event> {
        use crate::cache::events::Event;
        for event in events {
            match event {
                Event::OtherRootsChanged { .. } => {
                    store.clear();
                    return Vec::new();
                }
                // Promotion moves a sentence into `Base` and retraction out
                // of it, so a `Base` entry memoised before is now wrong.
                Event::AxiomsPromoted { sids } | Event::AxiomsRetracted { sids } => {
                    for sid in sids {
                        for sym in doc_symbols(parent, *sid) {
                            store.evict_keys(&[Scoped {
                                scope: Scope::Base,
                                key: sym,
                            }]);
                        }
                    }
                }
                Event::SessionScopeChanged { session, sids } => {
                    let s = Scope::Session(session_id(session));
                    for sid in sids {
                        for sym in doc_symbols(parent, *sid) {
                            store.evict_keys(&[Scoped { scope: s, key: sym }]);
                        }
                    }
                }
                Event::SessionRetracted { session } => {
                    let s = Scope::Session(session_id(session));
                    store.retain(|scoped, _| scoped.scope != s);
                }
                _ => {}
            }
        }
        Vec::new()
    }
}

impl SemanticLayer {
    /// Documentation entries for `sym` in the `Base` taxonomy (promoted/global
    /// metadata only), optionally filtered by language.
    pub(crate) fn documentation(&self, sym: SymbolId, language: Option<&str>) -> Vec<DocEntry> {
        self.documentation_scoped(sym, language, Scope::Base)
    }

    /// Documentation entries for `sym` in an explicit [`Scope`]: a session
    /// additionally sees its own transient (un-promoted) `documentation`/
    /// `format`/`termFormat` entries. Optionally filtered by language.
    pub(crate) fn documentation_scoped(
        &self,
        sym: SymbolId,
        language: Option<&str>,
        scope: Scope,
    ) -> Vec<DocEntry> {
        filter_lang(
            &self.documentation.get(self, Scoped { scope, key: sym }),
            language,
        )
    }

    /// Documentation entries for `sym` from **every** source, promoted or not.
    /// Man-page rendering uses this so metadata (`documentation` / `format` /
    /// `termFormat`) is visible immediately after ingest, before promotion.
    /// Not cached — man-page rendering is cold and this bypasses the scoped cache.
    pub(crate) fn documentation_any(&self, sym: SymbolId, language: Option<&str>) -> Vec<DocEntry> {
        let mut out = Vec::new();
        for (_, rel) in DOCUMENTATION_RELATIONS {
            out.extend(collect_doc_entries_any(self, rel.id(), sym));
        }
        filter_lang(&out, language)
    }

    /// Every language symbol that is the first argument of at least one
    /// `(format <lang> ...)` or `(termFormat <lang> ...)` fact in the `Base`
    /// taxonomy -- i.e. a language with actual renderable content, as
    /// opposed to every declared `instance`/`subclass` of `NaturalLanguage`.
    pub(crate) fn languages_with_format_or_term_format(
        &self,
    ) -> std::collections::BTreeSet<SymbolId> {
        let store = &self.syntactic;
        let mut out = std::collections::BTreeSet::new();
        for head in [FORMAT_RELATION.id(), TERM_RELATION.id()] {
            let sids = self.scope_filter_sids(store.by_head_id(&head).iter().copied(), Scope::Base);
            for sid in sids {
                let Some(sent) = store.sentence(sid) else {
                    continue;
                };
                if let Some(Element::Symbol(lang)) = sent.elements.get(1) {
                    out.insert(lang.id());
                }
            }
        }
        out
    }
}

/// The symbol arguments of `sid` iff it is a documentation-style root, else an
/// empty vector.
fn doc_symbols(parent: &SemanticLayer, sid: SentenceId) -> Vec<SymbolId> {
    let Some(sent) = parent.syntactic.sentence(sid) else {
        return Vec::new();
    };
    let Some(head) = sent.head_symbol() else {
        return Vec::new();
    };
    if !DOCUMENTATION_RELATIONS
        .iter()
        .any(|(_, rel)| rel.id() == head)
    {
        return Vec::new();
    }
    sent.elements
        .iter()
        .skip(1)
        .filter_map(|el| match el {
            Element::Symbol(sym) => Some(sym.id()),
            _ => None,
        })
        .collect()
}

/// Scan head-indexed root sentences for a documentation-style relation,
/// collecting `(language, text)` entries describing `target`.
///
/// Subject-position aware: `target` must occupy the *subject* slot, which
/// differs by relation (subject-first for `documentation`, subject-second for
/// `termFormat` / `format`).  Matching any slot would let a language symbol such
/// as `EnglishLanguage` — present in the language slot of nearly every entry —
/// pull in every documented symbol's text.
pub(crate) fn collect_doc_entries(
    parent: &SemanticLayer,
    head: SymbolId,
    target: SymbolId,
    scope: Scope,
) -> Vec<DocEntry> {
    let store = &parent.syntactic;
    let sids = parent.scope_filter_sids(store.by_head_id(&head).iter().copied(), scope);
    collect_from_sids(store, head, target, sids)
}

/// Documentation-style entries for `target` from **every** source headed by
/// `head` — promoted axioms and un-promoted (ingested-but-not-yet-axiomatic)
/// sessions alike, no scope filtering. Man pages use this so `documentation` /
/// `format` / `termFormat` render immediately on ingest, before promotion.
pub(crate) fn collect_doc_entries_any(
    parent: &SemanticLayer,
    head: SymbolId,
    target: SymbolId,
) -> Vec<DocEntry> {
    let store = &parent.syntactic;
    collect_from_sids(store, head, target, store.by_head_id(&head).iter().copied())
}

fn collect_from_sids(
    store: &crate::syntactic::SyntacticLayer,
    head: SymbolId,
    target: SymbolId,
    sids: impl IntoIterator<Item = SentenceId>,
) -> Vec<DocEntry> {
    let mut out = Vec::new();
    for sid in sids {
        let Some(sent) = store.sentence(sid) else {
            continue;
        };
        let mut syms = Vec::new();
        let mut text = None;
        for el in sent.elements.iter().skip(1) {
            match el {
                Element::Symbol(sym) => syms.push(sym.id()),
                Element::Literal(Literal::Str(s)) if text.is_none() => {
                    text = Some(strip_quotes(s));
                }
                _ => {}
            }
        }
        let Some(text) = text else { continue };
        // The subject occupies a different slot per relation:
        //   (documentation Subject  Language "text")   -- subject first
        //   (termFormat    Language Subject  "text")   -- subject second
        //   (format        Language Subject  "format") -- subject second
        // Match on the *subject* slot alone; matching any slot makes a language
        // symbol (e.g. EnglishLanguage, which sits in the language slot of nearly
        // every entry) spuriously pull in every documented symbol's text.
        let (subject, lang_id) = if head == DOC_RELATION.id() {
            (syms.first().copied(), syms.get(1).copied())
        } else {
            (syms.get(1).copied(), syms.first().copied())
        };
        if subject != Some(target) {
            continue;
        }
        let Some(lang_id) = lang_id else { continue };
        let Some(lang_sym) = store.sym_name(lang_id) else {
            continue;
        };
        out.push(DocEntry {
            rel: head,
            language: lang_sym.name().to_string(),
            text,
        });
    }
    out
}

/// Filter doc entries by language (`None` = all).
pub(crate) fn filter_lang(entries: &[DocEntry], want: Option<&str>) -> Vec<DocEntry> {
    match want {
        None => entries.to_vec(),
        Some(l) => entries
            .iter()
            .filter(|e| e.language == l)
            .cloned()
            .collect(),
    }
}

/// Strip the surrounding double-quotes from a KIF string literal.
pub(crate) fn strip_quotes(s: &str) -> String {
    let bytes = s.as_bytes();
    if bytes.len() >= 2 && bytes[0] == b'"' && bytes[bytes.len() - 1] == b'"' {
        s[1..s.len() - 1].to_string()
    } else {
        s.to_string()
    }
}

#[cfg(test)]
mod tests {
    use crate::semantics::caches::test_support::kif_layer;
    use crate::semantics::consts::{DOC_RELATION, FORMAT_RELATION, TERM_RELATION};
    use crate::semantics::types::DocEntry;

    #[test]
    fn documentation_single_entry() {
        let layer = kif_layer(
            r#"
            (documentation Animal EnglishLanguage "A living organism.")
        "#,
        );
        let animal = layer.syntactic.sym_id("Animal").unwrap();
        assert_eq!(
            layer.documentation(animal, None),
            vec![DocEntry {
                rel: DOC_RELATION.id(),
                language: "EnglishLanguage".into(),
                text: "A living organism.".into(),
            }]
        );
    }

    #[test]
    fn documentation_language_filter() {
        let layer = kif_layer(
            r#"
            (documentation Animal EnglishLanguage "A living organism.")
            (documentation Animal GermanLanguage "Ein Lebewesen.")
        "#,
        );
        let animal = layer.syntactic.sym_id("Animal").unwrap();
        assert_eq!(layer.documentation(animal, None).len(), 2);
        let german = layer.documentation(animal, Some("GermanLanguage"));
        assert_eq!(german.len(), 1);
        assert_eq!(german[0].text, "Ein Lebewesen.");
        assert!(layer
            .documentation(animal, Some("FrenchLanguage"))
            .is_empty());
    }

    #[test]
    fn base_entry_refreshes_after_promotion() {
        use crate::cache::events::Event;
        use crate::layer::Layer;
        use crate::semantics::SemanticLayer;
        use crate::syntactic::SyntacticLayer;

        let mut store = SyntacticLayer::default();
        store.load_kif_assert(
            r#"(format EnglishLanguage domain "the number %2 argument of %1 is %n an &%instance of %3")"#,
            "t.kif",
        );
        let layer = SemanticLayer::new(store);
        let domain = layer.syntactic.sym_id("domain").unwrap();
        assert!(layer.documentation(domain, None).is_empty());

        let _ = layer.cascade(vec![Event::SessionAxiomatized {
            session: "t.kif".into(),
        }]);
        let entries = layer.documentation(domain, Some("EnglishLanguage"));
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].rel, FORMAT_RELATION.id());
    }

    #[test]
    fn format_entry_flipped_layout() {
        let layer = kif_layer(
            r#"
            (format EnglishLanguage instance "%1 is an instance of %2")
        "#,
        );
        let instance = layer.syntactic.sym_id("instance").unwrap();
        assert_eq!(
            layer.documentation(instance, None),
            vec![DocEntry {
                rel: FORMAT_RELATION.id(),
                language: "EnglishLanguage".into(),
                text: "%1 is an instance of %2".into(),
            }]
        );
    }

    #[test]
    fn term_format_entry_flipped_layout() {
        let layer = kif_layer(
            r#"
            (termFormat EnglishLanguage Entity "entity")
        "#,
        );
        let entity = layer.syntactic.sym_id("Entity").unwrap();
        assert_eq!(
            layer.documentation(entity, None),
            vec![DocEntry {
                rel: TERM_RELATION.id(),
                language: "EnglishLanguage".into(),
                text: "entity".into(),
            }]
        );
    }

    #[test]
    fn language_symbol_matches_only_its_own_subject_entries() {
        // EnglishLanguage sits in the language slot of every entry below, but is
        // the *subject* of only the last one. Looking it up must return that one
        // entry, not everyone else's documentation.
        let layer = kif_layer(
            r#"
            (documentation Animal EnglishLanguage "A living organism.")
            (documentation Plant EnglishLanguage "A photosynthesizing organism.")
            (termFormat EnglishLanguage Animal "animal")
            (format EnglishLanguage instance "%1 is an instance of %2")
            (documentation EnglishLanguage EnglishLanguage "A natural language.")
        "#,
        );
        let english = layer.syntactic.sym_id("EnglishLanguage").unwrap();
        let entries = layer.documentation(english, None);
        assert_eq!(
            entries.len(),
            1,
            "expected only EnglishLanguage's own doc, got: {entries:?}"
        );
        assert_eq!(entries[0].rel, DOC_RELATION.id());
        assert_eq!(entries[0].text, "A natural language.");

        // The real subjects still resolve, unaffected by the shared language slot.
        let animal = layer.syntactic.sym_id("Animal").unwrap();
        assert_eq!(
            layer.documentation(animal, None).len(),
            2,
            "documentation + termFormat"
        );
    }

    #[test]
    fn collects_across_all_doc_relations() {
        let layer = kif_layer(
            r#"
            (documentation Entity EnglishLanguage "The root class.")
            (termFormat EnglishLanguage Entity "entity")
            (format EnglishLanguage Entity "%1 entity")
        "#,
        );
        let entity = layer.syntactic.sym_id("Entity").unwrap();
        let entries = layer.documentation(entity, None);
        assert_eq!(entries.len(), 3, "one entry per doc relation");

        let by_rel = |rel: u64| entries.iter().find(|e| e.rel == rel);
        assert_eq!(
            by_rel(DOC_RELATION.id()).map(|e| e.text.as_str()),
            Some("The root class.")
        );
        assert_eq!(
            by_rel(TERM_RELATION.id()).map(|e| e.text.as_str()),
            Some("entity")
        );
        assert_eq!(
            by_rel(FORMAT_RELATION.id()).map(|e| e.text.as_str()),
            Some("%1 entity")
        );
    }
}

//! `textDocument/hover` handler.  Maps the cursor offset to a symbol via
//! `KnowledgeBase::symbol_at_offset`, then renders the symbol's man-page
//! view as CommonMark for the client.
//!
//! The markdown surfaces the most useful fields: kind, direct parents, one
//! documentation paragraph, and a signature summary.

use lsp_types::{Hover, HoverContents, HoverParams, MarkupContent, MarkupKind};

use sigmakee_rs_sdk::{DocBlock, DocSpan, ManPageView, SortSig, TopLayer};

use crate::conv::{position_to_offset, span_to_range, uri_to_tag};
use crate::state::GlobalState;

/// Handle a `textDocument/hover` request.
///
/// Returns `None` when the cursor isn't on a recognisable symbol or when the
/// document hasn't been opened in the server yet.
pub fn handle_hover<L: TopLayer>(state: &GlobalState<L>, params: HoverParams) -> Option<Hover> {
    let uri = params.text_document_position_params.text_document.uri;
    let position = params.text_document_position_params.position;

    let docs = state.docs.read().ok()?;
    let doc = docs.get(&uri)?;
    let offset = position_to_offset(&doc.rope, position);
    let tag = uri_to_tag(&uri);

    let session = state.session.read().ok()?;
    let kb = session.kb();
    let sym_name = kb.symbol_at_offset(&tag, offset)?;
    let sym_span = kb.element_at_offset(&tag, offset).map(|h| h.span);
    let view = session.manpage(&sym_name)?;

    let markdown = render_manpage_markdown(&view);

    Some(Hover {
        contents: HoverContents::Markup(MarkupContent {
            kind: MarkupKind::Markdown,
            value: markdown,
        }),
        range: sym_span.as_ref().map(|s| span_to_range(&doc.rope, s)),
    })
}

// -- Markdown rendering -------------------------------------------------------

fn render_manpage_markdown(view: &ManPageView) -> String {
    let mut out = String::new();

    // Heading: name + kind badges
    out.push_str("### ");
    out.push_str(&view.name);
    out.push('\n');
    if !view.kinds.is_empty() {
        out.push('`');
        for (i, k) in view.kinds.iter().enumerate() {
            if i > 0 {
                out.push_str(" · ");
            }
            out.push_str(k.as_str());
        }
        out.push('`');
        out.push('\n');
    }
    out.push('\n');

    // Parents (taxonomic).
    if !view.parents.is_empty() {
        out.push_str("**Parents**\n\n");
        for p in &view.parents {
            out.push_str(&format!("- `{}` → `{}`\n", p.relation, p.parent));
        }
        out.push('\n');
    }

    // Signature: arity / domains / range.
    let sig = &view.signature;
    let has_sig = sig.arity.is_some() || !sig.domains.is_empty() || sig.range.is_some();
    if has_sig {
        out.push_str("**Signature**\n\n");
        if let Some(a) = sig.arity {
            let rendered = if a < 0 {
                "variable".to_string()
            } else {
                a.to_string()
            };
            out.push_str(&format!("- arity: {}\n", rendered));
        }
        for (pos, s) in &sig.domains {
            out.push_str(&format!("- arg {}: `{}`{}\n", pos, s.class, sort_suffix(s)));
        }
        if let Some(s) = &sig.range {
            out.push_str(&format!("- range: `{}`{}\n", s.class, sort_suffix(s)));
        }
        out.push('\n');
    }

    // Documentation (first paragraph per language).
    if !view.documentation.is_empty() {
        out.push_str("**Documentation**\n\n");
        for d in &view.documentation {
            out.push_str(&format!(
                "*{}*\n\n{}\n\n",
                d.language,
                render_spans(d).trim()
            ));
        }
    }

    // termFormat -- one line per language.
    if !view.term_format.is_empty() {
        out.push_str("**Term format**\n\n");
        for t in &view.term_format {
            out.push_str(&format!("- `{}`: {}\n", t.language, render_spans(t)));
        }
        out.push('\n');
    }

    // Format
    if !view.format.is_empty() {
        out.push_str("**Format**\n\n");
        for f in &view.format {
            out.push_str(&format!("- `{}`: {}\n", f.language, render_spans(f)));
        }
        out.push('\n');
    }

    out
}

/// Render a [`DocBlock`]'s spans as inline markdown.  Plain text passes
/// through verbatim; cross-ref links render as `**Symbol**`.
fn render_spans(block: &DocBlock) -> String {
    let mut out = String::new();
    for span in &block.spans {
        match span {
            DocSpan::Text(t) => out.push_str(t),
            DocSpan::Link { target, .. } => {
                out.push_str("**");
                out.push_str(target);
                out.push_str("**");
            }
        }
    }
    out
}

// -- Tests --------------------------------------------------------------------

/// `*(subclass-of)*` / `*(inherited from X)*` markers for a signature slot.
fn sort_suffix(s: &SortSig) -> String {
    let mut out = String::new();
    if s.subclass {
        out.push_str(" *(subclass-of)*");
    }
    if let Some(from) = &s.inherited_from {
        out.push_str(&format!(" *(inherited from {from})*"));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use sigmakee_rs_sdk::view_from_manpage;
    use sigmakee_rs_sdk::{DocEntry, ManKind, ManPage, ParentEdge, SortSig};

    fn fixture_view() -> ManPageView {
        view_from_manpage(ManPage {
            name: "Human".to_string(),
            kinds: vec![ManKind::Instance],
            documentation: vec![DocEntry {
                rel: 0,
                language: "EnglishLanguage".to_string(),
                text: "A member of the species &%HomoSapiens.".to_string(),
            }],
            term_format: vec![DocEntry {
                rel: 0,
                language: "EnglishLanguage".to_string(),
                text: "human".to_string(),
            }],
            format: vec![],
            external_images: Vec::new(),
            parents: vec![ParentEdge {
                relation: "subclass".to_string(),
                parent: "Hominid".to_string(),
            }],
            children: Vec::new(),
            arity: None,
            domains: vec![],
            range: None,
            ref_args: Vec::new(),
            ref_nested: Vec::new(),
            ref_meta: Vec::new(),
            appears_in_count: 0,
            antecedent_refs: Vec::new(),
            consequent_count: 0,
            owned_sids: Default::default(),
        })
    }

    #[test]
    fn rendered_markdown_contains_all_sections() {
        let md = render_manpage_markdown(&fixture_view());
        assert!(md.contains("### Human"));
        assert!(md.contains("`instance`"));
        assert!(md.contains("Parents"));
        assert!(md.contains("`subclass` → `Hominid`"));
        assert!(md.contains("Documentation"));
        assert!(md.contains("species"));
        assert!(md.contains("Term format"));
        assert!(md.contains("human"));
    }

    #[test]
    fn cross_refs_in_doc_render_as_bold() {
        // The fixture's doc text is "A member of the species &%HomoSapiens."
        // SDK's `manpage_view` resolves that &% marker into a
        // `DocSpan::Link`, and we render it as **HomoSapiens** —
        // raw `&%` markers must NOT appear in the output.
        let md = render_manpage_markdown(&fixture_view());
        assert!(
            md.contains("**HomoSapiens**"),
            "expected bold cross-ref, markdown was:\n{md}"
        );
        assert!(
            !md.contains("&%HomoSapiens"),
            "raw cross-ref marker leaked into markdown:\n{md}"
        );
    }

    #[test]
    fn signature_section_renders_arity_and_domains() {
        let view = view_from_manpage(ManPage {
            name: "subclass".to_string(),
            kinds: vec![ManKind::Predicate],
            documentation: vec![],
            term_format: vec![],
            format: vec![DocEntry {
                rel: 0,
                language: "EnglishLanguage".to_string(),
                text: "%1 is a subclass of %2".to_string(),
            }],
            external_images: Vec::new(),
            parents: vec![],
            children: Vec::new(),
            arity: Some(2),
            domains: vec![
                (
                    1,
                    SortSig {
                        class: "Class".into(),
                        subclass: true,
                        inherited_from: None,
                    },
                ),
                (
                    2,
                    SortSig {
                        class: "Class".into(),
                        subclass: true,
                        inherited_from: None,
                    },
                ),
            ],
            range: None,
            ref_args: Vec::new(),
            ref_nested: Vec::new(),
            ref_meta: Vec::new(),
            appears_in_count: 0,
            antecedent_refs: Vec::new(),
            consequent_count: 0,
            owned_sids: Default::default(),
        });
        let md = render_manpage_markdown(&view);
        assert!(md.contains("Signature"));
        assert!(md.contains("arity: 2"));
        assert!(md.contains("arg 1"));
        assert!(md.contains("subclass-of"));
        assert!(md.contains("Format"));
        assert!(md.contains("%1 is a subclass of %2"));
    }

    #[test]
    fn empty_manpage_renders_minimally() {
        let view = view_from_manpage(ManPage {
            name: "X".to_string(),
            kinds: vec![ManKind::Individual],
            documentation: vec![],
            term_format: vec![],
            format: vec![],
            external_images: Vec::new(),
            parents: vec![],
            children: Vec::new(),
            arity: None,
            domains: vec![],
            range: None,
            ref_args: Vec::new(),
            ref_nested: Vec::new(),
            ref_meta: Vec::new(),
            appears_in_count: 0,
            antecedent_refs: Vec::new(),
            consequent_count: 0,
            owned_sids: Default::default(),
        });
        let md = render_manpage_markdown(&view);
        assert!(md.contains("### X"));
        assert!(md.contains("individual"));
        assert!(!md.contains("Parents"));
        assert!(!md.contains("Documentation"));
    }
}

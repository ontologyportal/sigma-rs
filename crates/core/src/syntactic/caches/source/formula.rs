//! The value the `syntactic::source` store keeps per formula.
//!
//! A formula read from KIF text is kept as that text plus the position it
//! was read at; its tree is rebuilt by parsing the text again.  A formula
//! that arrived with no text behind it (a prebuilt tree, another dialect)
//! is kept as the tree.

use serde::{Deserialize, Serialize};

use crate::parse::kif;
use crate::{AstNode, Span};

/// One source formula, in the most compact form that reproduces its tree.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum SourceFormula {
    /// KIF text as written; `span` is the formula's range in its source.
    Text { text: Box<str>, span: Span },
    /// A formula with no reproducible text.
    Tree(Box<AstNode>),
}

impl SourceFormula {
    /// Keep `node` as `text` when parsing `text` at `node`'s position gives
    /// `node` back (same content fingerprint), and as the tree otherwise.
    pub(crate) fn capture(node: &AstNode, fingerprint: u64, text: Option<&str>) -> Self {
        let span = node.span();
        let reproducible = text.is_some_and(|text| {
            !span.is_synthetic()
                && parse_at(text, span).is_some_and(|tree| tree.fingerprint() == fingerprint)
        });
        match text {
            Some(text) if reproducible => Self::Text {
                text: text.into(),
                span: span.clone(),
            },
            _ => Self::Tree(Box::new(node.clone())),
        }
    }

    /// The formula's range in its source.
    pub(crate) fn span(&self) -> &Span {
        match self {
            Self::Text { span, .. } => span,
            Self::Tree(node) => node.span(),
        }
    }

    /// The formula's tree, positioned where it was read.
    pub(crate) fn into_tree(self) -> Option<AstNode> {
        match self {
            Self::Text { text, span } => parse_at(&text, &span),
            Self::Tree(node) => Some(*node),
        }
    }
}

/// Parse `text` as exactly one KIF formula that starts at `origin`, giving
/// every node the position it has in `origin`'s source.
fn parse_at(text: &str, origin: &Span) -> Option<AstNode> {
    let (tokens, token_errors) = kif::tokenize(text, &origin.file);
    if !token_errors.is_empty() {
        return None;
    }
    let (mut nodes, parse_errors) = kif::parse(tokens, &origin.file);
    if !parse_errors.is_empty() || nodes.len() != 1 {
        return None;
    }
    let mut node = nodes.pop()?;
    rebase(&mut node, origin);
    Some(node)
}

/// Move `node` and everything under it from text-relative positions to
/// positions in `origin`'s source.
fn rebase(node: &mut AstNode, origin: &Span) {
    match node {
        AstNode::List { elements, span } => {
            rebase_span(span, origin);
            for element in elements {
                rebase(element, origin);
            }
        }
        AstNode::Annotated { formula, span, .. } => {
            rebase_span(span, origin);
            rebase(formula, origin);
        }
        AstNode::Symbol { span, .. }
        | AstNode::Variable { span, .. }
        | AstNode::RowVariable { span, .. }
        | AstNode::Str { span, .. }
        | AstNode::Number { span, .. }
        | AstNode::Operator { span, .. } => rebase_span(span, origin),
    }
}

/// A column on the text's first line follows `origin`'s column; later lines
/// start at their own column 1.
fn rebase_span(span: &mut Span, origin: &Span) {
    let column = |line: u32, col: u32| {
        if line == 1 {
            col + origin.col - 1
        } else {
            col
        }
    };
    span.col = column(span.line, span.col);
    span.end_col = column(span.end_line, span.end_col);
    span.line += origin.line - 1;
    span.end_line += origin.line - 1;
    span.offset += origin.offset;
    span.end_offset += origin.offset;
    span.file = origin.file.clone();
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "; header\n(instance Rex Dog)\n  (=> (instance ?X Dog)\n      ; inner note\n      (attribute ?X \"loyal (very)\"))  (subclass Dog Animal)\nstray\n";

    /// Every top-level formula of `src`, with the text it spans.
    fn formulas(src: &str) -> Vec<(AstNode, &str)> {
        let (tokens, errors) = kif::tokenize(src, "t.kif");
        assert!(errors.is_empty(), "{errors:?}");
        let (nodes, errors) = kif::parse(tokens, "t.kif");
        assert!(errors.is_empty(), "{errors:?}");
        nodes
            .into_iter()
            .map(|node| {
                let span = node.span().clone();
                (node, &src[span.offset..span.end_offset])
            })
            .collect()
    }

    #[test]
    fn text_reproduces_the_tree_and_every_position() {
        let parsed = formulas(FILE);
        assert_eq!(parsed.len(), 4);
        for (node, text) in parsed {
            let kept = SourceFormula::capture(&node, node.fingerprint(), Some(text));
            assert!(
                matches!(kept, SourceFormula::Text { .. }),
                "kept as a tree: {text}"
            );
            assert_eq!(kept.span(), node.span());
            assert_eq!(kept.into_tree(), Some(node), "positions drifted: {text}");
        }
    }

    #[test]
    fn a_formula_without_matching_text_is_kept_as_its_tree() {
        let (node, _) = formulas("(instance Rex Dog)").remove(0);
        let fingerprint = node.fingerprint();
        for text in [
            None,
            Some("(instance Rex Cat)"),
            Some("(instance Rex"),
            Some(""),
        ] {
            let kept = SourceFormula::capture(&node, fingerprint, text);
            assert!(matches!(kept, SourceFormula::Tree(_)), "{text:?}");
            assert_eq!(kept.into_tree(), Some(node.clone()));
        }
    }

    #[test]
    fn text_holding_two_formulas_is_not_trusted() {
        let (node, _) = formulas("(a b)").remove(0);
        let kept = SourceFormula::capture(&node, node.fingerprint(), Some("(a b) (a b)"));
        assert!(matches!(kept, SourceFormula::Tree(_)));
    }

    #[test]
    fn a_synthetic_position_keeps_the_tree() {
        let (tokens, _) = kif::tokenize("(a b)", "<synthetic>");
        let (mut nodes, _) = kif::parse(tokens, "<synthetic>");
        let node = nodes.remove(0);
        let kept = SourceFormula::capture(&node, node.fingerprint(), Some("(a b)"));
        assert!(matches!(kept, SourceFormula::Tree(_)));
    }
}

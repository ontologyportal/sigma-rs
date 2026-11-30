use std::cell::RefCell;
use std::sync::Arc;

use serde::{Deserialize, Deserializer, Serialize};

thread_local! {
    static LAST_FILE: RefCell<Arc<str>> = RefCell::new(Arc::from(""));
}

/// Deserialize a span's file name, sharing one allocation across consecutive
/// spans of the same file.
fn shared_file<'de, D: Deserializer<'de>>(deserializer: D) -> Result<Arc<str>, D::Error> {
    struct FileVisitor;

    impl serde::de::Visitor<'_> for FileVisitor {
        type Value = Arc<str>;

        fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            f.write_str("a file name")
        }

        fn visit_str<E: serde::de::Error>(self, name: &str) -> Result<Arc<str>, E> {
            Ok(LAST_FILE.with(|last| {
                let mut last = last.borrow_mut();
                if &**last != name {
                    *last = Arc::from(name);
                }
                Arc::clone(&last)
            }))
        }
    }

    deserializer.deserialize_str(FileVisitor)
}

/// Source range (1-based line / column, byte offset at both ends).
///
/// `line` / `col` / `offset` describe the START of the range (backward
/// compatible with older single-point spans).  `end_line` / `end_col` /
/// `end_offset` describe the END (exclusive byte offset, one past the
/// last byte of the token or node).  For point-spans (no known width)
/// `end_*` equals the start fields — the helpers
/// [`Span::point`] and [`Span::is_point`] make that explicit.
///
/// The byte offsets are half-open `[offset, end_offset)` — i.e.
/// `end_offset - offset == byte_len` and a zero-width span has
/// `end_offset == offset`.  LSP consumers want this exact semantic
/// when mapping to `Range { start, end }`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default, Hash)]
pub struct Span {
    /// Source file tag, shared by every span of the same file.
    #[serde(deserialize_with = "shared_file")]
    pub file: Arc<str>,
    /// Start line (1-based).
    pub line: u32,
    /// Start column (1-based).
    pub col: u32,
    /// Start byte offset (0-based, inclusive).
    pub offset: usize,
    /// End line (1-based).  Point-spans have `end_line == line`.
    pub end_line: u32,
    /// End column (1-based, exclusive -- one past the last byte).
    pub end_col: u32,
    /// End byte offset (0-based, exclusive).
    pub end_offset: usize,
}

impl Span {
    /// Construct a zero-width span at a single position.  Useful when
    /// only a start position is known (e.g. synthetic / placeholder
    /// spans).
    pub fn point(file: impl Into<Arc<str>>, line: u32, col: u32, offset: usize) -> Self {
        Self {
            file: file.into(),
            line,
            col,
            offset,
            end_line: line,
            end_col: col,
            end_offset: offset,
        }
    }

    /// Sentinel span for synthesised Elements that have no source
    /// origin (CNF clausifier output, macro expansions, test
    /// fixtures, rehydrated-from-LMDB sentences).  Position queries
    /// (`element_at_offset`, goto, hover) treat these as invisible
    /// so bogus ranges never leak to downstream tooling.
    ///
    /// The sentinel is a distinctive `file` tag; actual positions
    /// are zero.  Equality is by `file` only -- any span with
    /// `file == "<synthetic>"` is synthetic.
    pub fn synthetic() -> Self {
        Self {
            file: Arc::from("<synthetic>"),
            ..Default::default()
        }
    }

    /// Span for file-level parse errors (no specific line)
    pub fn whole_file(filename: impl Into<Arc<str>>) -> Self {
        Self {
            file: filename.into(),
            ..Default::default()
        }
    }

    /// True if this span has no real source location.  Covers both
    /// [`Span::synthetic`] (`<synthetic>`) and LMDB-rehydrated
    /// placeholders (`<lmdb:N>`) -- every caller of this predicate
    /// wants to treat "no real origin" the same way regardless of
    /// which sentinel was used.
    pub fn is_synthetic(&self) -> bool {
        &*self.file == "<synthetic>" || self.file.starts_with("<lmdb:")
    }

    /// True if the span covers zero bytes (a point span).
    pub fn is_point(&self) -> bool {
        self.offset == self.end_offset
    }

    /// Byte length of the span.
    pub fn byte_len(&self) -> usize {
        self.end_offset.saturating_sub(self.offset)
    }

    /// Combine two spans into one that covers both.  The resulting
    /// span's file is taken from `self`; if the two differ the call
    /// still returns `self`'s file unchanged -- merging across files
    /// is meaningless.
    pub fn join(&self, other: &Span) -> Span {
        let (s_line, s_col, s_off) = if (self.line, self.col) <= (other.line, other.col) {
            (self.line, self.col, self.offset)
        } else {
            (other.line, other.col, other.offset)
        };
        let (e_line, e_col, e_off) =
            if (self.end_line, self.end_col) >= (other.end_line, other.end_col) {
                (self.end_line, self.end_col, self.end_offset)
            } else {
                (other.end_line, other.end_col, other.end_offset)
            };
        Span {
            file: self.file.clone(),
            line: s_line,
            col: s_col,
            offset: s_off,
            end_line: e_line,
            end_col: e_col,
            end_offset: e_off,
        }
    }
}

impl std::fmt::Display for Span {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Keep the common case compact: point-spans and same-line
        // ranges elide the redundant end.
        if self.is_point() || (self.line == self.end_line && self.col == self.end_col) {
            write!(f, "{}:{}:{}", self.file, self.line, self.col)
        } else if self.line == self.end_line {
            write!(
                f,
                "{}:{}:{}-{}",
                self.file, self.line, self.col, self.end_col
            )
        } else {
            write!(
                f,
                "{}:{}:{}-{}:{}",
                self.file, self.line, self.col, self.end_line, self.end_col
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deserialized_spans_of_one_file_share_the_file_allocation() {
        let spans = vec![
            Span::point("a.kif", 1, 1, 0),
            Span::point("a.kif", 2, 1, 10),
            Span::point("b.kif", 1, 1, 0),
            Span::point("b.kif", 3, 1, 20),
        ];
        let json = serde_json::to_string(&spans).unwrap();
        let back: Vec<Span> = serde_json::from_str(&json).unwrap();

        assert_eq!(back, spans);
        assert!(Arc::ptr_eq(&back[0].file, &back[1].file));
        assert!(Arc::ptr_eq(&back[2].file, &back[3].file));
        assert!(!Arc::ptr_eq(&back[1].file, &back[2].file));
    }

    #[test]
    fn file_serializes_as_a_plain_string() {
        let json = serde_json::to_value(Span::point("a.kif", 1, 1, 0)).unwrap();
        assert_eq!(json["file"], "a.kif");
    }

    #[test]
    fn empty_and_escaped_file_names_round_trip() {
        for name in ["", "dir\\\"quoted\".kif"] {
            let span = Span::whole_file(name);
            let json = serde_json::to_string(&span).unwrap();
            let back: Span = serde_json::from_str(&json).unwrap();
            assert_eq!(&*back.file, name);
        }
    }

    #[test]
    fn synthetic_spans_are_recognized() {
        assert!(Span::synthetic().is_synthetic());
        assert!(Span::point("<lmdb:7>", 0, 0, 0).is_synthetic());
        assert!(!Span::point("a.kif", 1, 1, 0).is_synthetic());
    }
}

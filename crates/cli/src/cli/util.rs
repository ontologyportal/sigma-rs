use std::io::{self, IsTerminal, Read};
use std::path::{Path, PathBuf};

use sigmakee_rs_sdk::{DiagResult, Diagnostic, Span, TptpLang};

// #[cfg(feature = "server")]
// use crate::cli::args::KbArgs;
// #[cfg(feature = "server")]
// use crate::parse_error;

// -- Internal helpers ----------------------------------------------------------

// // Only the JSON-RPC server (`serve`) ingests loose kif files this way.
// #[cfg(feature = "server")]
// pub(crate) fn collect_kif_files(args: &KbArgs) -> Result<Vec<PathBuf>, ()> {
//     let mut all_files: Vec<PathBuf> = args.files.clone();
//     for dir in &args.dirs {
//         match kif_files_in_dir(dir) {
//             Ok(f) => all_files.extend(f),
//             Err((span, e)) => {
//                 parse_error!(span, e);
//                 return Err(());
//             }
//         }
//     }
//     log::debug!("collect_kif_files: {} file(s)", all_files.len());
//     Ok(all_files)
// }
//
// #[cfg(feature = "server")]
// pub(crate) fn read_kif_file(path: &Path) -> Result<String, ()> {
//     std::fs::read_to_string(path).map_err(|e| {
//         log::error!("cannot read '{}': {}", path.display(), e);
//     })
// }

// -- Directory helpers ---------------------------------------------------------

/// Collect all `*.kif` files in a directory, sorted for deterministic ordering.
pub fn kif_files_in_dir(dir: &Path) -> DiagResult<Vec<PathBuf>> {
    let entries = std::fs::read_dir(dir).map_err(|e| {
        let mut diag = Diagnostic::new_error(
            "kb",
            "io-error",
            format!("cannot read directory '{}': {}", dir.display(), e),
        );
        diag.range = Span::point(format!("{}", dir.display()), 0, 0, 0);
        Box::new(diag)
    })?;
    let mut files: Vec<PathBuf> = entries
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().and_then(|e| e.to_str()) == Some("kif"))
        .collect();
    files.sort();
    Ok(files)
}

// -- stdin / source tag --------------------------------------------------------

/// The formula argument that reads its text from stdin.
pub const STDIN_ARG: &str = "-";

/// A command's optional formula argument, with [`STDIN_ARG`] replaced by the
/// text read from stdin (`None` if that text is blank).
///
/// Stdin is read only when asked for: reading it whenever it is not a
/// terminal blocks forever when the caller's stdin is a pipe that never
/// closes, as under CI runners, cron and `ssh` without `-n`.
pub fn formula_arg(formula: Option<String>) -> Option<String> {
    formula_from(formula, io::stdin())
}

fn formula_from(formula: Option<String>, mut input: impl Read) -> Option<String> {
    if formula.as_deref() != Some(STDIN_ARG) {
        return formula;
    }
    let mut buf = String::new();
    input.read_to_string(&mut buf).ok();
    (!buf.trim().is_empty()).then_some(buf)
}

/// File tag used for formulas supplied inline or via stdin.
pub fn source_tag() -> &'static str {
    if io::stdin().is_terminal() {
        "<inline>"
    } else {
        "<stdin>"
    }
}

pub fn parse_lang(s: &str) -> TptpLang {
    match s {
        "tff" => TptpLang::Tff,
        _ => TptpLang::Fof,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stdin that fails the test if anything reads it, standing in for a
    /// pipe that never closes.
    struct NeverRead;

    impl Read for NeverRead {
        fn read(&mut self, _: &mut [u8]) -> io::Result<usize> {
            panic!("stdin read without an explicit `-`");
        }
    }

    #[test]
    fn omitted_formula_does_not_read_stdin() {
        assert_eq!(formula_from(None, NeverRead), None);
    }

    #[test]
    fn inline_formula_does_not_read_stdin() {
        let f = Some("(instance Fido Dog)".to_string());
        assert_eq!(formula_from(f.clone(), NeverRead), f);
    }

    #[test]
    fn dash_reads_stdin() {
        let input = "(subclass Dog Animal)\n".as_bytes();
        assert_eq!(
            formula_from(Some(STDIN_ARG.to_string()), input),
            Some("(subclass Dog Animal)\n".to_string())
        );
    }

    #[test]
    fn dash_with_blank_stdin_is_no_formula() {
        assert_eq!(
            formula_from(Some(STDIN_ARG.to_string()), " \n".as_bytes()),
            None
        );
        assert_eq!(formula_from(Some(STDIN_ARG.to_string()), io::empty()), None);
    }
}

//! The user's shell environment, for an app started from the desktop.
//!
//! Finder, the Dock and Linux desktop entries start the app without reading
//! the shell's startup files, so `SIGMA_HOME` and the `PATH` entries they add
//! are missing -- and with them the config.xml the CLI finds and the Vampire
//! and E binaries on the `PATH`. [`import`] takes both from the user's
//! interactive login shell.

use std::collections::HashMap;
use std::ffi::OsString;
use std::io::{IsTerminal, Read};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

/// Precedes the environment in the shell's output, after whatever its
/// startup files print.
const MARKER: &str = "__SIGMAKEE_ENV__";

/// How long a slow shell startup may hold up the app's.
const TIMEOUT: Duration = Duration::from_secs(3);

/// Set `SIGMA_HOME` from the login shell unless the launcher set it, and
/// put the shell's `PATH` entries ahead of the launcher's. Skipped when
/// started from a terminal, whose environment is already the shell's; a
/// shell that fails, hangs or prints nothing changes nothing.
///
/// Call it before starting any thread that reads the environment.
pub fn import() {
    if std::io::stdin().is_terminal() {
        return;
    }
    let Some(shell) = login_shell_env() else {
        return;
    };
    if std::env::var_os("SIGMA_HOME").is_none() {
        if let Some(home) = shell.get("SIGMA_HOME").filter(|h| !h.is_empty()) {
            std::env::set_var("SIGMA_HOME", home);
        }
    }
    if let Some(path) = shell.get("PATH") {
        let current = std::env::var_os("PATH").unwrap_or_default();
        if let Some(merged) = merged_path(path.as_ref(), &current) {
            std::env::set_var("PATH", merged);
        }
    }
}

/// The environment `$SHELL -i -l` ends up with, or `None` when it could not
/// be read within [`TIMEOUT`].
fn login_shell_env() -> Option<HashMap<String, String>> {
    let shell = std::env::var_os("SHELL").filter(|s| !s.is_empty())?;
    let mut child = Command::new(shell)
        .args(["-i", "-l", "-c", &format!("echo {MARKER}; env -0")])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let (send, receive) = mpsc::channel();
    // A startup file may leave a background process holding the pipe open,
    // so the read gets a deadline rather than waiting for end of file.
    std::thread::spawn(move || {
        let mut out = Vec::new();
        let _ = stdout.read_to_end(&mut out);
        let _ = send.send(out);
    });
    let out = receive.recv_timeout(TIMEOUT);
    let _ = child.kill();
    let _ = child.wait();
    parse_env(&out.ok()?)
}

/// The `KEY=value` pairs `env -0` printed after [`MARKER`]'s last line.
fn parse_env(output: &[u8]) -> Option<HashMap<String, String>> {
    let text = String::from_utf8_lossy(output);
    let start = text.rfind(&format!("{MARKER}\n"))? + MARKER.len() + 1;
    let vars: HashMap<String, String> = text[start..]
        .split('\0')
        .filter_map(|pair| pair.split_once('='))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    (!vars.is_empty()).then_some(vars)
}

/// `shell`'s entries, then those of `current` it lacks; `None` when that
/// adds nothing to `current`.
fn merged_path(shell: &std::ffi::OsStr, current: &std::ffi::OsStr) -> Option<OsString> {
    let mut entries: Vec<PathBuf> = Vec::new();
    for entry in std::env::split_paths(shell).chain(std::env::split_paths(current)) {
        if !entry.as_os_str().is_empty() && !entries.contains(&entry) {
            entries.push(entry);
        }
    }
    let current: Vec<PathBuf> = std::env::split_paths(current).collect();
    if entries == current {
        return None;
    }
    std::env::join_paths(entries).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::OsStr;

    #[test]
    fn parse_env_reads_past_startup_noise() {
        let out = format!(
            "welcome!\n{MARKER}\nnot this\n{MARKER}\nSIGMA_HOME=/h/.sigmakee\0PATH=/a:/b\0EQ=x=y\0"
        );
        let vars = parse_env(out.as_bytes()).expect("parsed");
        assert_eq!(vars["SIGMA_HOME"], "/h/.sigmakee");
        assert_eq!(vars["PATH"], "/a:/b");
        assert_eq!(vars["EQ"], "x=y", "only the first = separates");
        assert!(!vars.contains_key("not this"));
    }

    #[test]
    fn parse_env_needs_the_marker_and_a_variable() {
        assert!(parse_env(b"PATH=/a\0").is_none());
        assert!(parse_env(format!("{MARKER}\n").as_bytes()).is_none());
        assert!(parse_env(b"").is_none());
    }

    #[test]
    fn merged_path_puts_the_shell_first_and_keeps_the_rest() {
        let merged = merged_path(
            OsStr::new("/opt/homebrew/bin:/usr/bin"),
            OsStr::new("/usr/bin:/bin"),
        );
        assert_eq!(
            merged.as_deref(),
            Some(OsStr::new("/opt/homebrew/bin:/usr/bin:/bin"))
        );
    }

    #[test]
    fn merged_path_is_none_when_nothing_is_added() {
        assert_eq!(
            merged_path(OsStr::new("/usr/bin"), OsStr::new("/usr/bin:/bin")),
            None
        );
        assert_eq!(merged_path(OsStr::new(""), OsStr::new("/usr/bin")), None);
    }
}

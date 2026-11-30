// crates/sdk/src/manager/locate.rs
//
// Where config.xml lives, and loading / saving it as a whole file -- shared
// by the CLI (`sumo`, `sumo config`) and the desktop app.

use std::path::{Path, PathBuf};

use crate::{SdkError, SdkResult};

use super::KBManager;

/// The config.xml to read: `manual` if given (a directory means its
/// `config.xml`; a leading `~/` is expanded), else the first that exists of
/// `$SIGMA_HOME/KBs/config.xml` and `~/.sigmakee/KBs/config.xml`.
///
/// `manual` is returned whether or not it exists; the fallbacks only when
/// they do. Pair with [`default_config_write_path`] to find where a missing
/// config.xml should be created.
pub fn resolve_config_path(manual: Option<&Path>) -> Option<PathBuf> {
    if let Some(p) = manual {
        let p = expand_tilde(p);
        if p.is_dir() {
            return Some(p.join("config.xml"));
        }
        return Some(p);
    }
    if let Ok(sigma_home) = std::env::var("SIGMA_HOME") {
        let p = PathBuf::from(sigma_home).join("KBs").join("config.xml");
        if p.exists() {
            return Some(p);
        }
    }
    let p = home_dir()?.join(".sigmakee").join("KBs").join("config.xml");
    p.exists().then_some(p)
}

/// Where a new config.xml goes when [`resolve_config_path`] found none:
/// `$SIGMA_HOME/KBs/config.xml`, else `~/.sigmakee/KBs/config.xml`.
pub fn default_config_write_path() -> Option<PathBuf> {
    if let Ok(sigma_home) = std::env::var("SIGMA_HOME") {
        return Some(PathBuf::from(sigma_home).join("KBs").join("config.xml"));
    }
    home_dir().map(|home| home.join(".sigmakee").join("KBs").join("config.xml"))
}

/// Replace a leading `~/` (or a bare `~`) with the home directory, as a
/// shell would; `~user/` is left alone.
pub fn expand_tilde(p: &Path) -> PathBuf {
    let Some(s) = p.to_str() else {
        return p.to_path_buf();
    };
    let rest = match s.strip_prefix("~/") {
        Some(rest) => rest,
        None if s == "~" => "",
        None => return p.to_path_buf(),
    };
    match home_dir() {
        Some(home) if rest.is_empty() => home,
        Some(home) => home.join(rest),
        None => p.to_path_buf(),
    }
}

/// The user's home directory (`$HOME`, or `%USERPROFILE%` on Windows).
pub fn home_dir() -> Option<PathBuf> {
    #[cfg(not(windows))]
    let var = "HOME";
    #[cfg(windows)]
    let var = "USERPROFILE";
    std::env::var_os(var).map(PathBuf::from)
}

impl KBManager {
    /// The config.xml at `path` read leniently (see
    /// [`parse_config_xml_lenient`](Self::parse_config_xml_lenient)), or the
    /// built-in defaults when there is no file yet -- the starting point for
    /// an edit that [`save_config_xml`](Self::save_config_xml) writes back.
    pub fn load_or_default(path: &Path) -> SdkResult<Self> {
        if path.exists() {
            Self::from_config_xml_path_lenient(path)
        } else {
            Ok(Self::default())
        }
    }

    /// Write this manager to `path` as config.xml (see
    /// [`to_config_xml`](Self::to_config_xml)), creating its directory if
    /// needed.
    pub fn save_config_xml(&self, path: &Path) -> SdkResult<()> {
        let io = |path: &Path| {
            let path = path.to_path_buf();
            move |source| SdkError::Io { path, source }
        };
        if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
            std::fs::create_dir_all(dir).map_err(io(dir))?;
        }
        std::fs::write(path, self.to_config_xml()).map_err(io(path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sigma-locate-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    #[test]
    fn a_manual_directory_means_its_config_xml() {
        let dir = scratch("manual");
        assert_eq!(
            resolve_config_path(Some(&dir)),
            Some(dir.join("config.xml"))
        );
        let file = dir.join("other.xml");
        assert_eq!(resolve_config_path(Some(&file)), Some(file));
    }

    #[test]
    fn tilde_expands_against_home() {
        let Some(home) = home_dir() else { return };
        assert_eq!(expand_tilde(Path::new("~/a/b")), home.join("a/b"));
        assert_eq!(expand_tilde(Path::new("~")), home);
        assert_eq!(expand_tilde(Path::new("~x/a")), PathBuf::from("~x/a"));
        assert_eq!(expand_tilde(Path::new("/abs")), PathBuf::from("/abs"));
    }

    #[test]
    fn a_missing_config_is_created_on_save_and_round_trips() {
        let dir = scratch("save");
        let path = dir.join("KBs").join("config.xml");
        let mut m = KBManager::load_or_default(&path).expect("defaults");
        assert_eq!(m, KBManager::default());
        m.language = "FrenchLanguage".into();
        m.unknown_preferences
            .insert("legacyKey".into(), "kept".into());
        m.save_config_xml(&path).expect("save");
        let back = KBManager::load_or_default(&path).expect("reload");
        assert_eq!(back.language, "FrenchLanguage");
        assert_eq!(back.unknown_preferences["legacyKey"], "kept");
    }

    #[test]
    fn an_unparsable_config_is_an_error_not_defaults() {
        let dir = scratch("bad");
        let path = dir.join("config.xml");
        std::fs::write(&path, "<configuration><preference").expect("write");
        assert!(KBManager::load_or_default(&path).is_err());
    }
}

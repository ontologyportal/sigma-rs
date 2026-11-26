// crates/sdk/src/manager/sources.rs
//
// Resolve a KBManager's selected KB into an ingestible source list.

use std::path::PathBuf;

use crate::source::read_dir_sources;
use crate::{SdkResult, Source};

use super::KBManager;

impl KBManager {
    /// Resolve the selected KB's constituents into concrete [`Source`]s for
    /// ingestion.  `git = Some(uri)` re-roots the `Named` constituents to that
    /// repo (a wholesale swap); `None` resolves them locally against
    /// `base_dir`/`kb_dir`.  Pinned (absolute / `..`) constituents stay local
    /// either way.  `branch` is only meaningful with `git = Some(..)`: `None`
    /// defers to the remote's own default branch, `Some(name)` pins it.  See
    /// [`KB::resolve`](super::KB::resolve).
    pub fn resolve_sources(&self, git: Option<&str>, branch: Option<&str>) -> Vec<Source> {
        self.current_kb()
            .map(|kb| kb.resolve(&self.base_dir, &self.kb_dir, git, branch))
            .unwrap_or_default()
    }

    /// Owned, ingestible sources for the selected KB, resolved locally (no git
    /// re-rooting).  Convenience for the common ingest path; pass `--git`
    /// explicitly through [`resolve_sources`](Self::resolve_sources) when a
    /// repo swap is wanted.
    pub fn current_sources_owned(&self) -> Vec<Source> {
        self.resolve_sources(None, None)
    }

    /// The files the selected KB's local constituents name, as ingest reads
    /// them: a directory stands for its parseable children (non-recursive,
    /// sorted). Files are listed whether or not they exist.
    pub fn current_local_files(&self) -> SdkResult<Vec<PathBuf>> {
        let mut out = Vec::new();
        for source in self.current_sources_owned() {
            let Source::Local(paths) = source else {
                continue;
            };
            for path in paths {
                if path.is_dir() {
                    out.extend(read_dir_sources(&path)?);
                } else {
                    out.push(path);
                }
            }
        }
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_files_expand_directories_and_keep_listed_files() {
        let dir = std::env::temp_dir().join(format!("sigma-local-files-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("extra")).expect("dirs");
        for name in ["extra/b.kif", "extra/a.kif", "extra/README.md", "Merge.kif"] {
            std::fs::write(dir.join(name), "").expect("file");
        }
        let xml = format!(
            r#"<configuration>
  <preference name="kbDir" value="{}"/>
  <preference name="sumokbname" value="K"/>
  <kb name="K">
    <constituent filename="Merge.kif"/>
    <constituent filename="extra"/>
    <constituent filename="Missing.kif"/>
  </kb>
</configuration>"#,
            dir.display()
        );
        let mut m = KBManager::parse_config_xml_lenient(&xml).expect("parses");
        m.set_current_kb("K");
        assert_eq!(
            m.current_local_files().expect("lists"),
            vec![
                dir.join("Merge.kif"),
                dir.join("extra/a.kif"),
                dir.join("extra/b.kif"),
                dir.join("Missing.kif"),
            ]
        );
        std::fs::remove_dir_all(dir).expect("cleanup");
    }
}

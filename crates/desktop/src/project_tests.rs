//! Local inference tests are read-only inputs, separate from KB constituents.
use std::collections::BTreeMap;
use std::path::Path;

/// Keep the previous snapshot if a network share is temporarily unreadable.
pub fn snapshot(root: &Path) -> Option<BTreeMap<String, String>> {
    let mut files = BTreeMap::new();
    let tests = root.join("tests");
    match tests.symlink_metadata() {
        Ok(meta) if meta.is_dir() => (),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Some(files),
        _ => return None,
    }
    let mut pending = vec![tests];
    while let Some(dir) = pending.pop() {
        for entry in dir.read_dir().ok()? {
            let entry = entry.ok()?;
            let kind = entry.file_type().ok()?;
            let path = entry.path();
            if kind.is_dir() {
                pending.push(path);
            } else if kind.is_file() && path.to_string_lossy().ends_with(".kif.tq") {
                let name = path.strip_prefix(root).ok()?.to_str()?.replace('\\', "/");
                let bytes = std::fs::read(path).ok()?;
                if let Ok(text) = String::from_utf8(bytes) {
                    files.insert(name, text);
                }
            }
        }
    }
    Some(files)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn discovers_nested_tests_and_tracks_edits_and_removals() {
        let root = std::env::temp_dir().join(format!("sigma-tests-{}", std::process::id()));
        let path = root.join("tests/nested/example.kif.tq");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(root.join("tests/ontology.kif"), "ignored").unwrap();
        for text in ["first", "edited"] {
            fs::write(&path, text).unwrap();
            let files = snapshot(&root).unwrap();
            assert_eq!(files.len(), 1);
            assert_eq!(files["tests/nested/example.kif.tq"], text);
        }
        fs::remove_file(path).unwrap();
        assert!(snapshot(&root).unwrap().is_empty());
        fs::remove_dir_all(root).unwrap();
    }
}

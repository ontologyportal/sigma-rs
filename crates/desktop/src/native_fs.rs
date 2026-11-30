//! The UI's file storage as ordinary files, under one folder on disk.
//!
//! The browser build keeps its files (library, local edits, recorded
//! findings) in the origin private file system. The native builds hand the
//! UI a stand-in directory handle (`packages/web/src/services/native-fs.ts`)
//! whose operations arrive here, so the same files live in the app's data
//! folder where other tools, backups and the user can reach them.
//!
//! A request is `{ op, path, create?, recursive?, data? }`, `path` being the
//! entry's components below the root. Errors carry the DOMException name the
//! browser API would throw (`NotFoundError: ...`).

use std::path::{Path, PathBuf};

use base64::Engine as _;
use serde_json::{json, Value};

const B64: base64::engine::GeneralPurpose = base64::engine::general_purpose::STANDARD;
/// Prefix of a file being written, renamed into place once complete.
const PARTIAL: &str = ".sigma-partial-";

/// The storage root and the operations on it.
pub struct NativeFs {
    root: PathBuf,
}

fn not_found(path: &[String]) -> String {
    format!("NotFoundError: {} does not exist", path.join("/"))
}

/// Replace `target`'s contents with `data`, via a temporary file beside it
/// renamed into place, so a crash never leaves a half-written file.
pub fn write_atomic(target: &Path, data: &[u8]) -> std::io::Result<()> {
    let parent = target.parent().unwrap_or(Path::new("."));
    let name = target.file_name().unwrap_or_default().to_string_lossy();
    let partial = parent.join(format!("{PARTIAL}{}-{name}", std::process::id()));
    std::fs::write(&partial, data)?;
    std::fs::rename(&partial, target).inspect_err(|_| {
        let _ = std::fs::remove_file(&partial);
    })
}

fn kind_of(path: &Path) -> Option<&'static str> {
    let meta = std::fs::metadata(path).ok()?;
    Some(if meta.is_dir() { "directory" } else { "file" })
}

impl NativeFs {
    /// Storage under `root`, which is created if missing.
    pub fn new(root: PathBuf) -> Result<Self, String> {
        std::fs::create_dir_all(&root).map_err(|e| format!("{}: {e}", root.display()))?;
        let root = root
            .canonicalize()
            .map_err(|e| format!("{}: {e}", root.display()))?;
        Ok(Self { root })
    }

    /// Answer one request from the UI.
    pub fn call(&self, request: &Value) -> Result<Value, String> {
        if request["op"] == "root" {
            return Ok(json!(self.root.display().to_string()));
        }
        let path: Vec<String> = serde_json::from_value(request["path"].clone())
            .map_err(|e| format!("TypeError: bad path: {e}"))?;
        let create = request["create"].as_bool().unwrap_or(false);
        let target = self.resolve(&path)?;
        match request["op"].as_str().unwrap_or_default() {
            "dir" => {
                match kind_of(&target) {
                    Some("directory") => {}
                    Some(_) => {
                        return Err(format!("TypeMismatchError: {} is a file", path.join("/")))
                    }
                    None if create => {
                        std::fs::create_dir(&target).map_err(|e| self.io_error(&path, e))?
                    }
                    None => return Err(not_found(&path)),
                }
                Ok(Value::Null)
            }
            "file" => {
                match kind_of(&target) {
                    Some("file") => {}
                    Some(_) => {
                        return Err(format!(
                            "TypeMismatchError: {} is a directory",
                            path.join("/")
                        ))
                    }
                    None if create => self.write(&path, &target, &[])?,
                    None => return Err(not_found(&path)),
                }
                Ok(Value::Null)
            }
            "read" => {
                if kind_of(&target) != Some("file") {
                    return Err(not_found(&path));
                }
                let bytes = std::fs::read(&target).map_err(|e| self.io_error(&path, e))?;
                Ok(json!(B64.encode(bytes)))
            }
            "write" => {
                let data = B64
                    .decode(request["data"].as_str().unwrap_or_default())
                    .map_err(|e| format!("TypeError: bad file data: {e}"))?;
                if kind_of(&target) == Some("directory") {
                    return Err(format!(
                        "TypeMismatchError: {} is a directory",
                        path.join("/")
                    ));
                }
                self.write(&path, &target, &data)?;
                Ok(Value::Null)
            }
            "remove" => {
                let removed = match kind_of(&target) {
                    None => return Err(not_found(&path)),
                    Some("file") => std::fs::remove_file(&target),
                    Some(_) if request["recursive"].as_bool().unwrap_or(false) => {
                        std::fs::remove_dir_all(&target)
                    }
                    Some(_) => std::fs::remove_dir(&target),
                };
                removed.map_err(|e| match e.kind() {
                    std::io::ErrorKind::DirectoryNotEmpty => {
                        format!("InvalidModificationError: {} is not empty", path.join("/"))
                    }
                    _ => self.io_error(&path, e),
                })?;
                Ok(Value::Null)
            }
            "list" => {
                if kind_of(&target) != Some("directory") {
                    return Err(not_found(&path));
                }
                let mut entries = Vec::new();
                for entry in std::fs::read_dir(&target).map_err(|e| self.io_error(&path, e))? {
                    let entry = entry.map_err(|e| self.io_error(&path, e))?;
                    let name = entry.file_name().to_string_lossy().into_owned();
                    if name.starts_with(PARTIAL) || name == ".DS_Store" {
                        continue;
                    }
                    if let Some(kind) = kind_of(&entry.path()) {
                        entries.push(json!({ "name": name, "kind": kind }));
                    }
                }
                entries.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
                Ok(Value::Array(entries))
            }
            other => Err(format!("TypeError: unknown file operation {other:?}")),
        }
    }

    /// The on-disk path of `path`, refusing anything that would leave the
    /// root: empty, `.`/`..` or separator-bearing components, and symlinks
    /// pointing outside.
    /// `path` under the storage folder: each part a plain name, and no link
    /// leading out of the folder.
    pub fn resolve(&self, path: &[String]) -> Result<PathBuf, String> {
        let mut out = self.root.clone();
        for part in path {
            let bad = part.is_empty()
                || part == "."
                || part == ".."
                || part.contains(['/', '\\', '\0'])
                || part.starts_with(PARTIAL);
            if bad {
                return Err(format!("TypeError: invalid name {part:?}"));
            }
            out.push(part);
        }
        // Only an existing entry can be a link; check where it really is.
        if let Ok(real) = out.canonicalize() {
            if !real.starts_with(&self.root) {
                return Err(format!(
                    "SecurityError: {} leaves the storage folder",
                    path.join("/")
                ));
            }
        }
        Ok(out)
    }

    fn write(&self, path: &[String], target: &Path, data: &[u8]) -> Result<(), String> {
        let parent = target.parent().ok_or_else(|| not_found(path))?;
        if kind_of(parent) != Some("directory") {
            return Err(not_found(path));
        }
        write_atomic(target, data).map_err(|e| self.io_error(path, e))
    }

    fn io_error(&self, path: &[String], e: std::io::Error) -> String {
        match e.kind() {
            std::io::ErrorKind::NotFound => not_found(path),
            _ => format!("UnknownError: {}: {e}", path.join("/")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fs() -> (NativeFs, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "sigmakee-fs-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        (NativeFs::new(dir.clone()).expect("a root"), dir)
    }

    fn call(fs: &NativeFs, request: Value) -> Result<Value, String> {
        fs.call(&request)
    }

    #[test]
    fn files_round_trip_as_ordinary_files() {
        let (fs, dir) = fs();
        call(
            &fs,
            json!({ "op": "dir", "path": ["library"], "create": true }),
        )
        .unwrap();
        call(
            &fs,
            json!({ "op": "file", "path": ["library", "a.kif"], "create": true }),
        )
        .unwrap();
        let text = "(instance Rex Dog)\n";
        call(
            &fs,
            json!({ "op": "write", "path": ["library", "a.kif"], "data": B64.encode(text) }),
        )
        .unwrap();
        assert_eq!(
            std::fs::read_to_string(dir.join("library/a.kif")).unwrap(),
            text,
            "a real file on disk"
        );
        let read = call(&fs, json!({ "op": "read", "path": ["library", "a.kif"] })).unwrap();
        assert_eq!(B64.decode(read.as_str().unwrap()).unwrap(), text.as_bytes());
        let listed = call(&fs, json!({ "op": "list", "path": ["library"] })).unwrap();
        assert_eq!(listed, json!([{ "name": "a.kif", "kind": "file" }]));
        let root = call(&fs, json!({ "op": "list", "path": [] })).unwrap();
        assert_eq!(root, json!([{ "name": "library", "kind": "directory" }]));
        let shown = call(&fs, json!({ "op": "root" })).unwrap();
        assert_eq!(
            shown,
            json!(dir.canonicalize().unwrap().display().to_string())
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn missing_entries_and_kind_mismatches_name_their_error() {
        let (fs, dir) = fs();
        let missing = call(&fs, json!({ "op": "file", "path": ["nope.kif"] }));
        assert!(missing.unwrap_err().starts_with("NotFoundError:"));
        assert!(call(&fs, json!({ "op": "dir", "path": ["nope"] }))
            .unwrap_err()
            .starts_with("NotFoundError:"));
        assert!(call(&fs, json!({ "op": "read", "path": ["nope.kif"] }))
            .unwrap_err()
            .starts_with("NotFoundError:"));
        call(&fs, json!({ "op": "dir", "path": ["d"], "create": true })).unwrap();
        assert!(call(&fs, json!({ "op": "file", "path": ["d"] }))
            .unwrap_err()
            .starts_with("TypeMismatchError:"));
        let orphan = json!({ "op": "write", "path": ["no-dir", "x"], "data": "" });
        assert!(call(&fs, orphan).unwrap_err().starts_with("NotFoundError:"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn removal_needs_recursive_for_a_full_folder() {
        let (fs, dir) = fs();
        call(
            &fs,
            json!({ "op": "dir", "path": ["cache"], "create": true }),
        )
        .unwrap();
        call(
            &fs,
            json!({ "op": "file", "path": ["cache", "f"], "create": true }),
        )
        .unwrap();
        assert!(call(&fs, json!({ "op": "remove", "path": ["cache"] }))
            .unwrap_err()
            .starts_with("InvalidModificationError:"));
        call(
            &fs,
            json!({ "op": "remove", "path": ["cache"], "recursive": true }),
        )
        .unwrap();
        assert!(!dir.join("cache").exists());
        assert!(call(&fs, json!({ "op": "remove", "path": ["cache"] }))
            .unwrap_err()
            .starts_with("NotFoundError:"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn nothing_escapes_the_root() {
        let (fs, dir) = fs();
        for bad in [
            json!([".."]),
            json!(["a/b"]),
            json!([""]),
            json!(["."]),
            json!(["x\\y"]),
        ] {
            let request = json!({ "op": "dir", "path": bad, "create": true });
            assert!(
                call(&fs, request).unwrap_err().starts_with("TypeError:"),
                "{bad} is refused"
            );
        }
        #[cfg(unix)]
        {
            let outside = std::env::temp_dir();
            std::os::unix::fs::symlink(&outside, dir.join("link")).unwrap();
            let escape = json!({ "op": "list", "path": ["link"] });
            assert!(call(&fs, escape).unwrap_err().starts_with("SecurityError:"));
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_write_replaces_the_file_whole_and_leaves_no_partials() {
        let (fs, dir) = fs();
        for text in ["first version, longer", "second"] {
            call(
                &fs,
                json!({ "op": "write", "path": ["f.json"], "data": B64.encode(text) }),
            )
            .unwrap();
        }
        assert_eq!(
            std::fs::read_to_string(dir.join("f.json")).unwrap(),
            "second"
        );
        let names: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["f.json".to_string()]);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

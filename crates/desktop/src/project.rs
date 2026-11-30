//! The KB project: config.xml read with the SDK's `KBManager`, as the CLI
//! reads it, and the KB's files on disk.
//!
//! The config.xml is the one in the folder the user chose (remembered in
//! the app's data folder), else the CLI's: `$SIGMA_HOME/KBs/config.xml`,
//! then `~/.sigmakee/KBs/config.xml`. Where there is none, the first
//! settings change creates it where the CLI would. Relative paths in it
//! resolve against its own folder (the CLI resolves them against the
//! working directory, which an app does not have).
//!
//! A KB file is named by its path below `kbDir`, or by its absolute path
//! when it lies elsewhere. Requests are `{ op, ... }`:
//! - `info`: where config.xml is and which KB it selects;
//! - `open`: the KB's files with their text, the settings and the git state
//!   (it also points the engine at the configured Vampire and E);
//! - `status`: each file's content hash and git state, to notice changes
//!   made outside the app;
//! - `read { name }`, `save { name, text }`: one file's text and hash, or
//!   write it;
//! - `remove { names }`: drop files from the KB in config.xml;
//! - `version { name, at: "head" | "upstream" }`: a file as last committed,
//!   or as on the branch's upstream;
//! - `settings { backend?, language?, native? }`: change config.xml;
//! - `choose` / `forget`: pick a project folder, or go back to the lookup.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use git2::{BranchType, ObjectType, Oid, Repository, Tree};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sigmakee_rs_sdk::manager::{default_config_write_path, resolve_config_path, KBManager};

use crate::engine::{Engine, ProverPaths};
use crate::native_fs::write_atomic;

/// Asks the user for a folder; `None` when they cancel.
pub type PickFolder = Box<dyn Fn() -> Option<PathBuf> + Send + Sync>;

/// The project and the operations on it.
pub struct Project {
    /// Where the chosen config.xml's path is remembered.
    choice: PathBuf,
    engine: Arc<Engine>,
    pick: PickFolder,
    /// The files of the KB last opened, by name.
    files: Mutex<BTreeMap<String, PathBuf>>,
}

/// Where config.xml is and what it selects.
#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct Info {
    /// The config.xml in use, or where one would be created.
    config: Option<String>,
    exists: bool,
    /// Whether the user chose it, rather than the CLI's lookup finding it.
    chosen: bool,
    kb: Option<String>,
    kb_dir: Option<String>,
}

#[derive(Serialize)]
struct FileText {
    name: String,
    text: Option<String>,
    sha: Option<String>,
    error: Option<String>,
}

/// config.xml's settings, in the UI's terms.
#[derive(Serialize)]
struct Settings {
    backend: &'static str,
    language: String,
    native: Value,
}

#[derive(Serialize, Default, Debug, PartialEq)]
struct FileGit {
    head: Option<String>,
    upstream: Option<String>,
}

/// The KB folder's repository: each file's blob in `HEAD` and in the
/// current branch's upstream (as last fetched).
#[derive(Serialize, Debug)]
struct GitState {
    branch: Option<String>,
    upstream: Option<String>,
    files: BTreeMap<String, FileGit>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SettingsPatch {
    backend: Option<String>,
    language: Option<String>,
    native: Option<serde_json::Map<String, Value>>,
}

/// The UI's backend for config.xml's `defaultBackend`.
fn backend_choice(default_backend: &str) -> &'static str {
    match default_backend.trim().to_ascii_lowercase().as_str() {
        "e" | "eprover" => "e",
        "subprocess" | "embedded" | "vampire" => "vampire",
        _ => "native",
    }
}

fn to_json<T: Serialize>(value: &T) -> Result<Value, String> {
    serde_json::to_value(value).map_err(|e| e.to_string())
}

/// The git blob id of `data`, as `git hash-object` prints it.
fn blob_sha(data: &[u8]) -> Option<String> {
    Oid::hash_object(ObjectType::Blob, data)
        .ok()
        .map(|oid| oid.to_string())
}

/// The config.xml for a chosen folder: its own, or a `KBs/config.xml`
/// below it (a SIGMA_HOME), else a new one listing the folder's `.kif`
/// files as a KB named after the folder.
fn config_in(dir: &Path) -> Result<PathBuf, String> {
    for candidate in [dir.join("config.xml"), dir.join("KBs").join("config.xml")] {
        if candidate.is_file() {
            return Ok(candidate);
        }
    }
    let mut kif: Vec<PathBuf> = std::fs::read_dir(dir)
        .map_err(|e| format!("{}: {e}", dir.display()))?
        .flatten()
        .map(|entry| PathBuf::from(entry.file_name()))
        .filter(|name| name.extension().is_some_and(|ext| ext == "kif"))
        .collect();
    kif.sort();
    let name = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "KB".to_string());
    let mut manager = KBManager::default();
    manager.kb_dir = dir.to_path_buf();
    manager.create_kb(&name);
    manager
        .add_constituents_to_kb(&name, kif, Vec::new(), true)
        .map_err(|e| e.to_string())?;
    let config = dir.join("config.xml");
    manager
        .save_config_xml(&config)
        .map_err(|e| e.to_string())?;
    Ok(config)
}

/// The tree a reference points at, if any.
fn tree_of<'r>(reference: Option<git2::Reference<'r>>) -> Option<Tree<'r>> {
    reference?.peel_to_tree().ok()
}

fn blob_in(tree: Option<&Tree>, rel: &Path) -> Option<String> {
    let entry = tree?.get_path(rel).ok()?;
    (entry.kind() == Some(ObjectType::Blob)).then(|| entry.id().to_string())
}

/// The repository holding `kb_dir`, else the first one a file is in -- a
/// KB folder may hold links into a checkout rather than be one.
fn repository_for(kb_dir: &Path, files: &BTreeMap<String, PathBuf>) -> Option<Repository> {
    Repository::discover(kb_dir).ok().or_else(|| {
        files
            .values()
            .find_map(|path| Repository::discover(canonical(path)?.parent()?).ok())
    })
}

/// The git state of `files`, from the repository holding them (see
/// [`repository_for`]).
fn git_state(kb_dir: &Path, files: &BTreeMap<String, PathBuf>) -> Option<GitState> {
    let repo = repository_for(kb_dir, files)?;
    let workdir = repo.workdir()?.canonicalize().ok()?;
    let head = repo.head().ok();
    let branch = head
        .as_ref()
        .filter(|h| h.is_branch())
        .and_then(|h| h.shorthand().ok())
        .map(str::to_string);
    let upstream = branch
        .as_deref()
        .and_then(|b| repo.find_branch(b, BranchType::Local).ok())
        .and_then(|b| b.upstream().ok());
    let upstream_name = upstream
        .as_ref()
        .and_then(|u| u.name().ok().flatten())
        .map(str::to_string);
    let head_tree = tree_of(head);
    let upstream_tree = tree_of(upstream.map(git2::Branch::into_reference));
    let files = files
        .iter()
        .map(|(name, path)| {
            let state = canonical(path)
                .and_then(|real| real.strip_prefix(&workdir).ok().map(Path::to_path_buf))
                .map(|rel| FileGit {
                    head: blob_in(head_tree.as_ref(), &rel),
                    upstream: blob_in(upstream_tree.as_ref(), &rel),
                })
                .unwrap_or_default();
            (name.clone(), state)
        })
        .collect();
    Some(GitState {
        branch,
        upstream: upstream_name,
        files,
    })
}

/// `path` with its links resolved; a missing file through its folder.
fn canonical(path: &Path) -> Option<PathBuf> {
    path.canonicalize()
        .ok()
        .or_else(|| Some(path.parent()?.canonicalize().ok()?.join(path.file_name()?)))
}

/// `manager`'s `kbDir`, resolved as its files are.
fn kb_dir_of(manager: &KBManager) -> PathBuf {
    if manager.kb_dir.is_absolute() {
        manager.kb_dir.clone()
    } else {
        manager.base_dir.join(&manager.kb_dir)
    }
}

impl Project {
    /// A project whose chosen config.xml is remembered in `choice`, and
    /// which asks for folders with `pick`.
    pub fn new(choice: PathBuf, engine: Arc<Engine>, pick: PickFolder) -> Self {
        Self {
            choice,
            engine,
            pick,
            files: Mutex::new(BTreeMap::new()),
        }
    }

    /// Answer one request from the UI.
    pub fn call(&self, request: &Value) -> Result<Value, String> {
        let name = || request["name"].as_str().unwrap_or_default().to_string();
        match request["op"].as_str().unwrap_or_default() {
            "info" => to_json(&self.info()),
            "open" => self.open(),
            "status" => self.status(),
            "read" => {
                let path = self.path_of(&name())?;
                let bytes = std::fs::read(&path).map_err(|e| format!("{}: {e}", name()))?;
                let sha = blob_sha(&bytes);
                let text =
                    String::from_utf8(bytes).map_err(|_| format!("{}: not UTF-8 text", name()))?;
                Ok(json!({ "text": text, "sha": sha }))
            }
            "save" => self.save(&name(), request["text"].as_str().unwrap_or_default()),
            "remove" => {
                let names: Vec<PathBuf> = serde_json::from_value(request["names"].clone())
                    .map_err(|e| format!("bad names: {e}"))?;
                self.remove(names).map(|n| json!(n))
            }
            "version" => self.version(&name(), request["at"].as_str() == Some("upstream")),
            "settings" => {
                let patch: SettingsPatch = serde_json::from_value(request.clone())
                    .map_err(|e| format!("bad settings: {e}"))?;
                self.apply_settings(patch).map(|()| Value::Null)
            }
            "choose" => match (self.pick)() {
                Some(dir) => {
                    let config = config_in(&dir)?;
                    if let Some(parent) = self.choice.parent() {
                        std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                    }
                    std::fs::write(&self.choice, config.display().to_string())
                        .map_err(|e| e.to_string())?;
                    to_json(&self.info())
                }
                None => Ok(Value::Null),
            },
            "forget" => {
                match std::fs::remove_file(&self.choice) {
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.to_string()),
                    _ => {}
                }
                to_json(&self.info())
            }
            other => Err(format!("unknown project operation {other:?}")),
        }
    }

    /// The config.xml in use, whether it exists, and whether it was chosen.
    fn located(&self) -> Option<(PathBuf, bool)> {
        let chosen = std::fs::read_to_string(&self.choice)
            .ok()
            .map(|s| PathBuf::from(s.trim()))
            .filter(|p| !p.as_os_str().is_empty());
        match chosen {
            Some(path) => Some((path, true)),
            None => resolve_config_path(None)
                .or_else(default_config_write_path)
                .map(|path| (path, false)),
        }
    }

    /// The config.xml at `config` with its KB selected and its relative
    /// paths anchored at its folder; defaults when there is none yet.
    fn manager(config: &Path) -> Result<KBManager, String> {
        let mut manager = KBManager::load_or_default(config).map_err(|e| e.to_string())?;
        let folder = config.parent().unwrap_or(Path::new(""));
        if manager.base_dir.is_relative() {
            manager.base_dir = folder.join(&manager.base_dir);
        }
        let kb = manager.sumokbname.clone();
        manager.set_current_kb(&kb);
        Ok(manager)
    }

    fn info(&self) -> Info {
        let Some((config, chosen)) = self.located() else {
            return Info {
                config: None,
                exists: false,
                chosen: false,
                kb: None,
                kb_dir: None,
            };
        };
        let manager = Self::manager(&config).ok();
        let kb = manager.as_ref().and_then(|m| m.current_kb());
        Info {
            exists: config.is_file(),
            chosen,
            kb: kb.map(|kb| kb.name().to_string()),
            kb_dir: kb
                .and(manager.as_ref())
                .map(|m| kb_dir_of(m).display().to_string()),
            config: Some(config.display().to_string()),
        }
    }

    /// The selected KB's files by name, and its folder.
    fn kb_files(manager: &KBManager) -> Result<(BTreeMap<String, PathBuf>, Vec<String>), String> {
        let kb_dir = kb_dir_of(manager);
        let mut files = BTreeMap::new();
        let mut order = Vec::new();
        for path in manager.current_local_files().map_err(|e| e.to_string())? {
            let name = match path.strip_prefix(&kb_dir) {
                Ok(rel) => rel
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/"),
                Err(_) => path.display().to_string(),
            };
            if files.insert(name.clone(), path).is_none() {
                order.push(name);
            }
        }
        Ok((files, order))
    }

    fn open(&self) -> Result<Value, String> {
        let info = self.info();
        let Some(config) = info.config.as_ref().filter(|_| info.exists) else {
            *self.files.lock().expect("project files") = BTreeMap::new();
            return Ok(json!({ "info": info, "files": [], "settings": null, "git": null }));
        };
        let manager = Self::manager(Path::new(config))?;
        self.engine.set_prover_paths(ProverPaths {
            vampire: manager.resolve_vampire().ok(),
            eprover: manager.resolve_eprover().ok(),
        });
        let (files, order) = if manager.current_kb().is_some() {
            Self::kb_files(&manager)?
        } else {
            Default::default()
        };
        let texts: Vec<FileText> = order
            .iter()
            .map(|name| match std::fs::read(&files[name]) {
                Ok(bytes) => {
                    let sha = blob_sha(&bytes);
                    match String::from_utf8(bytes) {
                        Ok(text) => FileText {
                            name: name.clone(),
                            text: Some(text),
                            sha,
                            error: None,
                        },
                        Err(_) => FileText {
                            name: name.clone(),
                            text: None,
                            sha: None,
                            error: Some("not UTF-8 text".into()),
                        },
                    }
                }
                Err(e) => FileText {
                    name: name.clone(),
                    text: None,
                    sha: None,
                    error: Some(e.to_string()),
                },
            })
            .collect();
        let git = git_state(&kb_dir_of(&manager), &files);
        let settings = Settings {
            backend: backend_choice(&manager.default_backend),
            language: manager.language.clone(),
            native: serde_json::to_value(&manager.native_prover).map_err(|e| e.to_string())?,
        };
        *self.files.lock().expect("project files") = files;
        Ok(json!({ "info": info, "files": texts, "settings": settings, "git": git }))
    }

    /// Each opened file's current content hash (null when unreadable), and
    /// the git state.
    fn status(&self) -> Result<Value, String> {
        let files = self.files.lock().expect("project files").clone();
        let shas: BTreeMap<&String, Option<String>> = files
            .iter()
            .map(|(name, path)| (name, std::fs::read(path).ok().and_then(|b| blob_sha(&b))))
            .collect();
        let git = self
            .located()
            .and_then(|(config, _)| Self::manager(&config).ok())
            .and_then(|m| git_state(&kb_dir_of(&m), &files));
        Ok(json!({ "files": shas, "git": git }))
    }

    fn path_of(&self, name: &str) -> Result<PathBuf, String> {
        self.files
            .lock()
            .expect("project files")
            .get(name)
            .cloned()
            .ok_or_else(|| format!("{name} is not a file of the project's KB"))
    }

    /// Write `text` to the KB file `name` -- through a link, to the file it
    /// points at; returns its new content hash.
    fn save(&self, name: &str, text: &str) -> Result<Value, String> {
        let path = self.path_of(name)?;
        let path = canonical(&path).unwrap_or(path);
        write_atomic(&path, text.as_bytes()).map_err(|e| format!("{name}: {e}"))?;
        Ok(json!(blob_sha(text.as_bytes())))
    }

    /// `name` as committed in `HEAD`, or on the upstream branch; null when
    /// it is not there.
    fn version(&self, name: &str, upstream: bool) -> Result<Value, String> {
        let path = self.path_of(name)?;
        let files = BTreeMap::from([(name.to_string(), path.clone())]);
        let parent = path.parent().unwrap_or(Path::new("."));
        let Some(state) = git_state(parent, &files) else {
            return Ok(Value::Null);
        };
        let sha = match state.files.into_values().next() {
            Some(FileGit { head, upstream: up }) => {
                if upstream {
                    up
                } else {
                    head
                }
            }
            None => None,
        };
        let Some(sha) = sha else {
            return Ok(Value::Null);
        };
        let repo = repository_for(parent, &files).ok_or("the file is not in a git repository")?;
        let oid = Oid::from_str(&sha).map_err(|e| e.to_string())?;
        let blob = repo.find_blob(oid).map_err(|e| e.to_string())?;
        String::from_utf8(blob.content().to_vec())
            .map(Value::String)
            .map_err(|_| format!("{name}: not UTF-8 text"))
    }

    /// Drop the constituents named `names` from the KB in config.xml;
    /// returns how many there were. A file a folder constituent brings in
    /// is not a constituent of its own, and stays.
    fn remove(&self, names: Vec<PathBuf>) -> Result<usize, String> {
        let (config, _) = self.located().ok_or("there is no config.xml")?;
        let mut manager = KBManager::load_or_default(&config).map_err(|e| e.to_string())?;
        let kb = manager.sumokbname.clone();
        let removed = manager
            .remove_constituents_from_kb(&kb, names)
            .map_err(|e| e.to_string())?;
        if removed > 0 {
            manager
                .save_config_xml(&config)
                .map_err(|e| e.to_string())?;
        }
        Ok(removed)
    }

    /// Change config.xml, writing it (creating it if needed) only when
    /// something actually changed. `wantProof` and `step` stay as they are:
    /// the app always wants the proof, the CLI may not.
    fn apply_settings(&self, patch: SettingsPatch) -> Result<(), String> {
        let (config, _) = self
            .located()
            .ok_or("no place for config.xml (no home folder)")?;
        let mut manager = KBManager::load_or_default(&config).map_err(|e| e.to_string())?;
        let before = manager.to_config_xml();
        if let Some(backend) = patch.backend {
            if backend_choice(&manager.default_backend) != backend_choice(&backend) {
                manager.default_backend = match backend_choice(&backend) {
                    "vampire" => "subprocess".into(),
                    other => other.into(),
                };
            }
        }
        if let Some(language) = patch.language.filter(|l| !l.is_empty()) {
            manager.language = language;
        }
        if let Some(native) = patch.native {
            let mut merged =
                serde_json::to_value(&manager.native_prover).map_err(|e| e.to_string())?;
            for (key, v) in native {
                if key == "wantProof" || key == "step" {
                    continue;
                }
                // A nested section (selection, strategy) changes key by key,
                // so its keys the UI does not show keep their values.
                match (merged.get_mut(&key), v) {
                    (Some(Value::Object(current)), Value::Object(new)) => current.extend(new),
                    (_, v) => merged[key] = v,
                }
            }
            manager.native_prover =
                serde_json::from_value(merged).map_err(|e| format!("bad prover settings: {e}"))?;
        }
        if manager.to_config_xml() != before {
            manager
                .save_config_xml(&config)
                .map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "sigmakee-project-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir.canonicalize().unwrap()
    }

    /// A project whose chosen config.xml is `config` (never the user's).
    fn project_at(dir: &Path, config: &Path, pick: Option<PathBuf>) -> Project {
        let choice = dir.join("app-data").join("project");
        std::fs::create_dir_all(choice.parent().unwrap()).unwrap();
        std::fs::write(&choice, config.display().to_string()).unwrap();
        Project::new(
            choice,
            Arc::new(Engine::default()),
            Box::new(move || pick.clone()),
        )
    }

    fn call(project: &Project, request: Value) -> Value {
        project.call(&request).expect("the call succeeds")
    }

    const CONFIG: &str = r#"<configuration>
  <preference name="kbDir" value="kb"/>
  <preference name="sumokbname" value="SUMO"/>
  <preference name="defaultBackend" value="embedded"/>
  <preference name="language" value="FrenchLanguage"/>
  <preference name="legacyKey" value="kept"/>
  <prover type="native">
    <preference name="maxSteps" value="1234"/>
    <preference name="wantProof" value="no"/>
  </prover>
  <kb name="SUMO">
    <constituent filename="Merge.kif"/>
    <constituent filename="sub/Extra.kif"/>
    <constituent filename="Missing.kif"/>
  </kb>
</configuration>"#;

    /// A config.xml in `dir` with its KB in `dir/kb`.
    fn sample(dir: &Path) -> PathBuf {
        std::fs::create_dir_all(dir.join("kb/sub")).unwrap();
        std::fs::write(dir.join("kb/Merge.kif"), "(subclass Dog Animal)\n").unwrap();
        std::fs::write(dir.join("kb/sub/Extra.kif"), "(instance Rex Dog)\n").unwrap();
        let config = dir.join("config.xml");
        std::fs::write(&config, CONFIG).unwrap();
        config
    }

    #[test]
    fn open_reads_the_kb_config_xml_names() {
        let dir = scratch("open");
        let config = sample(&dir);
        let project = project_at(&dir, &config, None);
        let opened = call(&project, json!({ "op": "open" }));
        assert_eq!(opened["info"]["kb"], "SUMO");
        assert_eq!(opened["info"]["chosen"], true);
        assert_eq!(
            opened["info"]["kbDir"],
            json!(dir.join("kb").display().to_string()),
            "a relative kbDir hangs off config.xml's folder"
        );
        let files = opened["files"].as_array().unwrap();
        let names: Vec<_> = files.iter().map(|f| f["name"].as_str().unwrap()).collect();
        assert_eq!(names, ["Merge.kif", "sub/Extra.kif", "Missing.kif"]);
        assert_eq!(files[0]["text"], "(subclass Dog Animal)\n");
        assert_eq!(
            files[0]["sha"],
            json!(blob_sha(b"(subclass Dog Animal)\n")),
            "the hash git gives the file"
        );
        assert!(files[2]["error"].is_string(), "a missing file is reported");
        assert_eq!(opened["settings"]["backend"], "vampire");
        assert_eq!(opened["settings"]["language"], "FrenchLanguage");
        assert_eq!(opened["settings"]["native"]["maxSteps"], 1234);
        assert!(opened["git"].is_null(), "not a repository");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn saving_writes_only_the_kb_files() {
        let dir = scratch("save");
        let config = sample(&dir);
        let project = project_at(&dir, &config, None);
        assert!(
            project
                .call(&json!({ "op": "save", "name": "Merge.kif", "text": "x" }))
                .is_err(),
            "nothing is open yet"
        );
        call(&project, json!({ "op": "open" }));
        let sha = call(
            &project,
            json!({ "op": "save", "name": "sub/Extra.kif", "text": "(instance Fido Dog)\n" }),
        );
        assert_eq!(sha, json!(blob_sha(b"(instance Fido Dog)\n")));
        assert_eq!(
            std::fs::read_to_string(dir.join("kb/sub/Extra.kif")).unwrap(),
            "(instance Fido Dog)\n"
        );
        for name in ["../config.xml", "config.xml", "Other.kif"] {
            assert!(
                project
                    .call(&json!({ "op": "save", "name": name, "text": "x" }))
                    .is_err(),
                "{name} is refused"
            );
        }
        let status = call(&project, json!({ "op": "status" }));
        assert_eq!(status["files"]["sub/Extra.kif"], sha);
        assert!(status["files"]["Missing.kif"].is_null());
        let read = call(&project, json!({ "op": "read", "name": "sub/Extra.kif" }));
        assert_eq!(read, json!({ "text": "(instance Fido Dog)\n", "sha": sha }));

        let removed = call(
            &project,
            json!({ "op": "remove", "names": ["Missing.kif", "Nope.kif"] }),
        );
        assert_eq!(removed, 1);
        let written = KBManager::from_config_xml_path_lenient(&config).unwrap();
        assert_eq!(written.kbs[0].constituents().len(), 2);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn settings_change_config_xml_only_when_they_differ() {
        let dir = scratch("settings");
        let config = dir.join("KBs").join("config.xml");
        let project = project_at(&dir, &config, None);
        let same = json!({ "op": "settings", "backend": "native", "native": { "maxSteps": 4000 } });
        call(&project, same);
        assert!(!config.exists(), "nothing changed, nothing created");

        let change = json!({
            "op": "settings",
            "backend": "vampire",
            "language": "GermanLanguage",
            "native": { "maxSteps": 77, "wantProof": true },
        });
        call(&project, change);
        let written = KBManager::from_config_xml_path_lenient(&config).unwrap();
        assert_eq!(written.default_backend, "subprocess");
        assert_eq!(written.language, "GermanLanguage");
        assert_eq!(written.native_prover.max_steps, 77);
        assert!(!written.native_prover.want_proof, "wantProof is the CLI's");

        let config = sample(&dir);
        let project = project_at(&dir, &config, None);
        call(
            &project,
            json!({ "op": "settings", "backend": "vampire", "native": { "maxLits": 5 } }),
        );
        let written = KBManager::from_config_xml_path_lenient(&config).unwrap();
        assert_eq!(written.default_backend, "embedded", "still a Vampire");
        assert_eq!(written.native_prover.max_steps, 1234);
        assert_eq!(written.native_prover.max_lits, 5);
        assert_eq!(written.unknown_preferences["legacyKey"], "kept");
        let selection =
            json!({ "op": "settings", "native": { "selection": { "tolerance": 3.5 } } });
        call(&project, selection);
        let written = KBManager::from_config_xml_path_lenient(&config).unwrap();
        assert_eq!(written.native_prover.selection.tolerance, 3.5);
        assert_eq!(
            written.native_prover.selection.auto_budget,
            sigmakee_rs_sdk::SineParams::default().auto_budget,
            "the section's other keys are untouched"
        );
        assert_eq!(written.kbs[0].constituents().len(), 3);
        assert!(project
            .call(&json!({ "op": "settings", "native": { "maxSteps": "many" } }))
            .is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn commit(
        repo: &Repository,
        text: &str,
        update: Option<&str>,
        parents: &[&git2::Commit],
    ) -> Oid {
        let sig = git2::Signature::now("t", "t@example.invalid").unwrap();
        let blob = repo.blob(text.as_bytes()).unwrap();
        let mut tree = repo.treebuilder(None).unwrap();
        tree.insert("Merge.kif", blob, 0o100644).unwrap();
        let tree = repo.find_tree(tree.write().unwrap()).unwrap();
        repo.commit(update, &sig, &sig, "m", &tree, parents)
            .unwrap()
    }

    #[test]
    fn git_state_reports_head_and_upstream_blobs() {
        let dir = scratch("git");
        let config = sample(&dir);
        let repo = Repository::init(dir.join("kb")).unwrap();
        let first = commit(&repo, "v1\n", Some("HEAD"), &[]);
        let first = repo.find_commit(first).unwrap();
        let second = commit(&repo, "v2\n", None, &[&first]);
        repo.remote("origin", "https://example.invalid/sumo.git")
            .unwrap();
        repo.reference("refs/remotes/origin/main", second, true, "fetch")
            .unwrap();
        let branch = repo.head().unwrap().shorthand().unwrap().to_string();
        repo.find_branch(&branch, BranchType::Local)
            .unwrap()
            .set_upstream(Some("origin/main"))
            .unwrap();

        let project = project_at(&dir, &config, None);
        let opened = call(&project, json!({ "op": "open" }));
        let git = &opened["git"];
        assert_eq!(git["branch"], json!(branch));
        assert_eq!(git["upstream"], "origin/main");
        assert_eq!(git["files"]["Merge.kif"]["head"], json!(blob_sha(b"v1\n")));
        assert_eq!(
            git["files"]["Merge.kif"]["upstream"],
            json!(blob_sha(b"v2\n"))
        );
        assert_eq!(
            git["files"]["sub/Extra.kif"],
            json!({ "head": null, "upstream": null })
        );
        assert_eq!(
            call(
                &project,
                json!({ "op": "version", "name": "Merge.kif", "at": "head" })
            ),
            "v1\n"
        );
        assert_eq!(
            call(
                &project,
                json!({ "op": "version", "name": "Merge.kif", "at": "upstream" })
            ),
            "v2\n"
        );
        assert!(call(
            &project,
            json!({ "op": "version", "name": "sub/Extra.kif" })
        )
        .is_null());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A KB folder of links into a checkout, as `~/.sigmakee/KBs` often is.
    #[cfg(unix)]
    #[test]
    fn linked_kb_files_save_through_the_link_and_report_the_checkout_git_state() {
        let dir = scratch("linked");
        let checkout = dir.join("checkout");
        std::fs::create_dir_all(&checkout).unwrap();
        std::fs::write(checkout.join("Merge.kif"), "v1\n").unwrap();
        let repo = Repository::init(&checkout).unwrap();
        commit(&repo, "v1\n", Some("HEAD"), &[]);
        let kbs = dir.join("KBs");
        std::fs::create_dir_all(&kbs).unwrap();
        let link = kbs.join("Merge.kif");
        std::os::unix::fs::symlink(checkout.join("Merge.kif"), &link).unwrap();
        let config = kbs.join("config.xml");
        std::fs::write(
            &config,
            r#"<configuration><preference name="sumokbname" value="SUMO"/>
<kb name="SUMO"><constituent filename="Merge.kif"/></kb></configuration>"#,
        )
        .unwrap();

        let project = project_at(&dir, &config, None);
        let opened = call(&project, json!({ "op": "open" }));
        assert_eq!(
            opened["git"]["files"]["Merge.kif"]["head"],
            json!(blob_sha(b"v1\n")),
            "the checkout's git state, though the KB folder is no repository"
        );
        call(
            &project,
            json!({ "op": "save", "name": "Merge.kif", "text": "v2\n" }),
        );
        assert!(
            std::fs::symlink_metadata(&link)
                .unwrap()
                .file_type()
                .is_symlink(),
            "the link survives the save"
        );
        assert_eq!(
            std::fs::read_to_string(checkout.join("Merge.kif")).unwrap(),
            "v2\n"
        );
        assert_eq!(
            call(
                &project,
                json!({ "op": "version", "name": "Merge.kif", "at": "head" })
            ),
            "v1\n"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn choosing_a_folder_without_config_xml_makes_one_of_its_files() {
        let dir = scratch("choose");
        let folder = dir.join("MyOntology");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("b.kif"), "(instance B Entity)\n").unwrap();
        std::fs::write(folder.join("a.kif"), "(instance A Entity)\n").unwrap();
        std::fs::write(folder.join("notes.txt"), "").unwrap();
        let project = project_at(&dir, &dir.join("unused.xml"), Some(folder.clone()));
        let info = call(&project, json!({ "op": "choose" }));
        assert_eq!(
            info["config"],
            json!(folder.join("config.xml").display().to_string())
        );
        assert_eq!(info["kb"], "MyOntology");
        let opened = call(&project, json!({ "op": "open" }));
        let names: Vec<_> = opened["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["name"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(names, ["a.kif", "b.kif"]);

        let home = dir.join("Home");
        std::fs::create_dir_all(home.join("KBs")).unwrap();
        std::fs::write(home.join("KBs/config.xml"), CONFIG).unwrap();
        let project = project_at(&dir, &dir.join("unused.xml"), Some(home.clone()));
        let info = call(&project, json!({ "op": "choose" }));
        assert_eq!(
            info["config"],
            json!(home.join("KBs/config.xml").display().to_string()),
            "a SIGMA_HOME is found through its KBs folder"
        );
        let info = call(&project, json!({ "op": "forget" }));
        assert_eq!(info["chosen"], false);
        std::fs::remove_dir_all(dir).unwrap();
    }
}

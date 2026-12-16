//! The KB project: config.xml read with the SDK's `KBManager`, as the CLI
//! reads it, and the KB's files on disk.
//!
//! The config.xml is the one the user chose on the app's first run
//! (remembered in the app's data folder), or none -- the KB is then the
//! app's own. Until they choose, it is the CLI's: `$SIGMA_HOME/KBs/config.xml`,
//! then `~/.sigmakee/KBs/config.xml`. Relative paths in it resolve against
//! its own folder (the CLI resolves them against the working directory,
//! which an app does not have).
//!
//! A KB file is named by its path below `kbDir`, or by its absolute path
//! when it lies elsewhere. Requests are `{ op, ... }`:
//! - `info`: where config.xml is, which KB it selects, and whether the
//!   choice is still to be made;
//! - `inspect { config?, kbDir? }`: what choosing `config` (by default the
//!   CLI's) with its kbDir moved to `kbDir` would load; changes nothing;
//! - `pick { what: "config" | "folder" | "file", from? }`: ask the user for a
//!   config.xml, a folder or a file, starting from `from`;
//! - `choose { config?, kbDir? }`: use that config.xml, writing a changed
//!   kbDir into it, or making one listing kbDir's `.kif` files where there
//!   is none; `choose { none: true }`: no project;
//! - `forget`: undo the choice, so the next start asks again;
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
//! - `options { set? }`: config.xml's other preferences (the KB Manager
//!   settings), after setting those in `set` (by option, as shown); with
//!   `info`, which moves when a preference moves the KB.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use git2::{BranchType, ObjectType, Oid, Repository, Tree};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sigmakee_rs_sdk::manager::meta::{Kind, OptionMeta};
use sigmakee_rs_sdk::manager::{
    default_config_write_path, resolve_config_path, ElevateWarnings, KBManager,
};
use sigmakee_rs_sdk::SdkError;

use crate::engine::{Engine, ProverPaths};
use crate::native_fs::write_atomic;

/// Asks the user for a file or folder, starting in the folder given;
/// `None` when they cancel.
pub type Picker = Box<dyn Fn(Pick, Option<&Path>) -> Option<PathBuf> + Send + Sync>;

/// What a [`Picker`] asks for.
#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Pick {
    #[serde(rename = "config")]
    ConfigXml,
    Folder,
    File,
}

/// The user's choice of project, as remembered: nothing yet (no file), no
/// project (an empty file), or a config.xml (its path).
#[derive(Debug, PartialEq)]
enum Choice {
    Unmade,
    NoProject,
    Config(PathBuf),
}

/// `choose`'s request.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChooseRequest {
    config: Option<PathBuf>,
    kb_dir: Option<PathBuf>,
    #[serde(default)]
    none: bool,
}

/// What choosing a config.xml would load.
#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
struct Candidate {
    /// The config.xml, or where a new one would be made.
    config: String,
    exists: bool,
    kb: Option<String>,
    kb_dir: Option<String>,
    kb_dir_exists: bool,
    /// The KB's files, by name.
    files: Vec<String>,
    /// Those of `files` not on disk.
    missing: Vec<String>,
}

/// The project and the operations on it.
pub struct Project {
    /// Where the user's [`Choice`] is remembered.
    choice: PathBuf,
    engine: Arc<Engine>,
    pick: Picker,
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
    /// Whether the user has yet to choose (the app asks on its first run).
    first_run: bool,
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

/// A config.xml preference as Settings shows it: its entry in the option
/// table ([`KBManager::options`]) and its value in config.xml.
#[derive(Serialize, Debug)]
#[serde(rename_all = "camelCase")]
struct OptionRow {
    field: &'static str,
    /// Its name: the long flag, for one the `sumo` command takes.
    name: &'static str,
    /// Whether the `sumo` command takes it as a flag (`--name`).
    flag: bool,
    env: Option<&'static str>,
    help: &'static str,
    kind: &'static str,
    value: Value,
    /// Whether it may be unset, leaving the choice to the `sumo` command.
    nullable: bool,
    /// What a path names.
    pick: Option<Pick>,
    /// Whether the app reads it, rather than only the `sumo` command.
    app: bool,
    /// Where the prover the option names was found.
    found: Option<String>,
    /// Why it was not.
    problem: Option<String>,
}

/// The options the app reads, in the order shown (before the others);
/// config.xml's other preferences are the `sumo` command's.
const APP_OPTIONS: &[&str] = &["vampire", "eprover", "systems_dir", "base_dir"];

const NO_PROJECT: &str = "no config.xml: the KB is not a project";

/// Whether another part of Settings edits `option`: the KB (Project), the
/// language (General) or the prover's options.
fn shown_elsewhere(option: &OptionMeta) -> bool {
    option.json_paths.iter().any(|path| {
        path.starts_with("native_prover.")
            || matches!(
                *path,
                "default_backend" | "language" | "kb_dir" | "sumokbname"
            )
    })
}

fn kind_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Bool => "bool",
        Kind::Int => "int",
        Kind::Float => "float",
        Kind::Str => "str",
        Kind::Path => "path",
        Kind::List => "list",
        Kind::Json => "json",
    }
}

/// An option's config value as Settings edits it: the warning policy (the
/// one list option) as its tokens.
fn shown_value(kind: Kind, value: Value) -> Value {
    if kind != Kind::List {
        return value;
    }
    match serde_json::from_value::<ElevateWarnings>(value.clone()) {
        Ok(ElevateWarnings::None) => json!([]),
        Ok(ElevateWarnings::All) => json!(["all"]),
        Ok(ElevateWarnings::Codes(codes)) => json!(codes),
        Err(_) => value,
    }
}

/// The inverse of [`shown_value`].
fn config_value(kind: Kind, value: Value) -> Result<Value, String> {
    if kind != Kind::List {
        return Ok(value);
    }
    let tokens: Vec<String> = serde_json::from_value(value).map_err(|e| e.to_string())?;
    to_json(&ElevateWarnings::from_tokens(tokens))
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

/// A config for the `.kif` files in `dir`: one KB, named after the folder,
/// with `dir` as its kbDir.
fn folder_kb(dir: &Path) -> Result<KBManager, String> {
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
    manager.set_current_kb(&name);
    Ok(manager)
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
    /// A project whose [`Choice`] is remembered in `choice`, and which asks
    /// for files and folders with `pick`.
    pub fn new(choice: PathBuf, engine: Arc<Engine>, pick: Picker) -> Self {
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
            "inspect" => {
                let config = request["config"].as_str().map(PathBuf::from);
                let kb_dir = request["kbDir"].as_str().map(PathBuf::from);
                to_json(&Self::inspect(config, kb_dir)?)
            }
            "pick" => {
                let what: Pick = serde_json::from_value(request["what"].clone())
                    .map_err(|e| format!("bad pick: {e}"))?;
                let from = request["from"]
                    .as_str()
                    .and_then(|from| Path::new(from).ancestors().find(|dir| dir.is_dir()));
                Ok(json!(
                    (self.pick)(what, from).map(|p| p.display().to_string())
                ))
            }
            "choose" => {
                let request: ChooseRequest = serde_json::from_value(request.clone())
                    .map_err(|e| format!("bad choice: {e}"))?;
                to_json(&self.choose(request)?)
            }
            "options" => {
                if let Some(set) = request["set"].as_object() {
                    self.set_options(set.clone())?;
                }
                Ok(json!({ "options": self.options()?, "info": self.info() }))
            }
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

    fn choice(&self) -> Choice {
        match std::fs::read_to_string(&self.choice) {
            Err(_) => Choice::Unmade,
            Ok(text) if text.trim().is_empty() => Choice::NoProject,
            Ok(text) => Choice::Config(PathBuf::from(text.trim())),
        }
    }

    fn remember(&self, config: Option<&Path>) -> Result<(), String> {
        if let Some(parent) = self.choice.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let text = config.map(|c| c.display().to_string()).unwrap_or_default();
        std::fs::write(&self.choice, text).map_err(|e| e.to_string())
    }

    /// The CLI's config.xml, else where the CLI would make one.
    fn cli_config() -> Option<PathBuf> {
        resolve_config_path(None).or_else(default_config_write_path)
    }

    /// The config.xml in use and whether the user chose it; `None` when
    /// they chose no project.
    fn located(&self) -> Option<(PathBuf, bool)> {
        match self.choice() {
            Choice::Config(path) => Some((path, true)),
            Choice::NoProject => None,
            Choice::Unmade => Self::cli_config().map(|path| (path, false)),
        }
    }

    /// `config` (by default the CLI's) with its kbDir moved to `kb_dir`;
    /// where there is no config.xml, a new one for `kb_dir`'s `.kif` files.
    fn candidate(
        config: Option<PathBuf>,
        kb_dir: Option<PathBuf>,
    ) -> Result<(PathBuf, KBManager), String> {
        let config = config
            .or_else(Self::cli_config)
            .ok_or("no place for config.xml (no home folder)")?;
        let manager = if config.is_file() {
            let mut manager = Self::manager(&config)?;
            if let Some(dir) = kb_dir {
                manager.kb_dir = dir;
            }
            manager
        } else if let Some(dir) = kb_dir {
            folder_kb(&dir)?
        } else {
            KBManager::default()
        };
        Ok((config, manager))
    }

    fn inspect(config: Option<PathBuf>, kb_dir: Option<PathBuf>) -> Result<Candidate, String> {
        let (config, manager) = Self::candidate(config, kb_dir)?;
        let kb = manager.current_kb().map(|kb| kb.name().to_string());
        let (files, order) = if kb.is_some() {
            Self::kb_files(&manager)?
        } else {
            Default::default()
        };
        let dir = kb_dir_of(&manager);
        Ok(Candidate {
            exists: config.is_file(),
            config: config.display().to_string(),
            kb,
            kb_dir_exists: dir.is_dir(),
            kb_dir: (!dir.as_os_str().is_empty()).then(|| dir.display().to_string()),
            missing: order
                .iter()
                .filter(|name| !files[*name].is_file())
                .cloned()
                .collect(),
            files: order,
        })
    }

    fn choose(&self, request: ChooseRequest) -> Result<Info, String> {
        if request.none {
            self.remember(None)?;
            return Ok(self.info());
        }
        let (config, manager) = Self::candidate(request.config, request.kb_dir.clone())?;
        let Some(kb) = manager.current_kb() else {
            return Err(if config.is_file() {
                format!("{} names no KB", config.display())
            } else {
                format!(
                    "there is no {}: choose a config.xml or the KB's folder",
                    config.display()
                )
            });
        };
        if Self::kb_files(&manager)?.1.is_empty() {
            return Err(format!("the KB {} has no files", kb.name()));
        }
        if !config.is_file() {
            manager
                .save_config_xml(&config)
                .map_err(|e| e.to_string())?;
        } else if let Some(dir) = request.kb_dir {
            if kb_dir_of(&Self::manager(&config)?) != dir {
                let mut saved = KBManager::load_or_default(&config).map_err(|e| e.to_string())?;
                saved.kb_dir = dir;
                saved.save_config_xml(&config).map_err(|e| e.to_string())?;
            }
        }
        self.remember(Some(&config))?;
        Ok(self.info())
    }

    /// The config.xml at `config` with its KB selected and its relative
    /// paths anchored at its folder; defaults when there is none yet.
    fn manager(config: &Path) -> Result<KBManager, String> {
        let mut manager = KBManager::load_or_default(config).map_err(|e| e.to_string())?;
        let folder = config.parent().unwrap_or(Path::new(""));
        if manager.base_dir.is_relative() {
            manager.base_dir = folder.join(&manager.base_dir);
        }
        let systems = &manager.systems_dir;
        if systems.is_relative() && !systems.as_os_str().is_empty() {
            manager.systems_dir = manager.base_dir.join(systems);
        }
        let kb = manager.sumokbname.clone();
        manager.set_current_kb(&kb);
        Ok(manager)
    }

    fn info(&self) -> Info {
        let first_run = self.choice() == Choice::Unmade;
        let Some((config, chosen)) = self.located() else {
            return Info {
                config: None,
                exists: false,
                chosen: false,
                first_run,
                kb: None,
                kb_dir: None,
            };
        };
        let manager = Self::manager(&config).ok();
        let kb = manager.as_ref().and_then(|m| m.current_kb());
        Info {
            exists: config.is_file(),
            chosen,
            first_run,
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
        self.point_engine(&manager);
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
        let tests = crate::project_tests::snapshot(&kb_dir_of(&manager));
        Ok(
            json!({ "info": info, "tests": tests, "files": texts, "settings": settings, "git": git }),
        )
    }

    /// Each opened file's current content hash (null when unreadable), and
    /// the git state.
    fn status(&self) -> Result<Value, String> {
        let files = self.files.lock().expect("project files").clone();
        let shas: BTreeMap<&String, Option<String>> = files
            .iter()
            .map(|(name, path)| (name, std::fs::read(path).ok().and_then(|b| blob_sha(&b))))
            .collect();
        let manager = self
            .located()
            .and_then(|(config, _)| Self::manager(&config).ok());
        let dir = manager.as_ref().map(kb_dir_of);
        let git = dir.as_ref().and_then(|d| git_state(d, &files));
        let tests = dir.as_deref().and_then(crate::project_tests::snapshot);
        Ok(json!({ "files": shas, "git": git, "tests": tests }))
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

    /// Run the external provers `manager` names (by default `vampire` and
    /// `eprover` on the PATH).
    fn point_engine(&self, manager: &KBManager) {
        self.engine.set_prover_paths(ProverPaths {
            vampire: manager.resolve_vampire().ok(),
            eprover: manager.resolve_eprover().ok(),
        });
    }

    /// config.xml's preferences that no other part of Settings edits.
    fn options(&self) -> Result<Vec<OptionRow>, String> {
        let (config, _) = self.located().ok_or(NO_PROJECT)?;
        let saved = to_json(&KBManager::load_or_default(&config).map_err(|e| e.to_string())?)?;
        let manager = Self::manager(&config)?;
        let mut rows = KBManager::options()
            .iter()
            .filter(|option| !shown_elsewhere(option))
            .map(|option| {
                let value = option
                    .json_paths
                    .first()
                    .and_then(|path| saved.pointer(&format!("/{}", path.replace('.', "/"))))
                    .cloned()
                    .unwrap_or(Value::Null);
                let prover = match option.field {
                    "vampire" => Some(manager.resolve_vampire()),
                    "eprover" => Some(manager.resolve_eprover()),
                    _ => None,
                };
                let (found, problem) = match prover {
                    Some(Ok(path)) => (Some(path.display().to_string()), None),
                    Some(Err(SdkError::Config(why))) => (None, Some(why)),
                    Some(Err(e)) => (None, Some(e.to_string())),
                    None => (None, None),
                };
                OptionRow {
                    field: option.field,
                    name: option.long,
                    flag: option.scope.is_cli(),
                    env: option.env,
                    help: option.help,
                    kind: kind_name(option.kind),
                    value: shown_value(option.kind, value),
                    // Only an optional field takes null.
                    nullable: KBManager::default()
                        .apply_overrides([(option, Value::Null)])
                        .is_ok(),
                    pick: (option.kind == Kind::Path).then_some(if option.field.ends_with("dir") {
                        Pick::Folder
                    } else {
                        Pick::File
                    }),
                    app: APP_OPTIONS.contains(&option.field),
                    found,
                    problem,
                }
            })
            .collect::<Vec<_>>();
        rows.sort_by_key(|row| {
            APP_OPTIONS
                .iter()
                .position(|field| *field == row.field)
                .unwrap_or(APP_OPTIONS.len())
        });
        Ok(rows)
    }

    /// Set the [`Self::options`] in `values` (by field, as shown), writing
    /// config.xml only when one changed, and run the provers it now names.
    fn set_options(&self, values: serde_json::Map<String, Value>) -> Result<(), String> {
        let (config, _) = self.located().ok_or(NO_PROJECT)?;
        let overrides = values
            .into_iter()
            .map(|(field, value)| {
                let option = KBManager::options()
                    .iter()
                    .find(|option| option.field == field && !shown_elsewhere(option))
                    .ok_or_else(|| format!("{field} is not one of the KB Manager settings"))?;
                let value = config_value(option.kind, value)?;
                KBManager::default()
                    .apply_overrides([(option, value.clone())])
                    .map_err(|_| format!("{value} is not a valid {}", option.long))?;
                Ok((option, value))
            })
            .collect::<Result<Vec<_>, String>>()?;
        let mut manager = KBManager::load_or_default(&config).map_err(|e| e.to_string())?;
        let before = manager.to_config_xml();
        manager
            .apply_overrides(overrides)
            .map_err(|e| e.to_string())?;
        if manager.to_config_xml() != before {
            manager
                .save_config_xml(&config)
                .map_err(|e| e.to_string())?;
        }
        self.point_engine(&Self::manager(&config)?);
        Ok(())
    }

    /// Change config.xml, writing it (creating it if needed) only when
    /// something actually changed. `wantProof` and `step` stay as they are:
    /// the app always wants the proof, the CLI may not.
    fn apply_settings(&self, patch: SettingsPatch) -> Result<(), String> {
        let (config, _) = self.located().ok_or(NO_PROJECT)?;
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
        project_in(dir, pick)
    }

    /// A project on its first run: no choice made yet.
    fn project_in(dir: &Path, pick: Option<PathBuf>) -> Project {
        Project::new(
            dir.join("app-data").join("project"),
            Arc::new(Engine::default()),
            Box::new(move |_, _| pick.clone()),
        )
    }

    fn names(list: &Value) -> Vec<String> {
        list.as_array()
            .unwrap()
            .iter()
            .map(|f| f.as_str().or(f["name"].as_str()).unwrap().to_string())
            .collect()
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
    fn the_first_run_lasts_until_a_choice_is_made() {
        let dir = scratch("first-run");
        let project = project_in(&dir, None);
        assert_eq!(call(&project, json!({ "op": "info" }))["firstRun"], true);

        let info = call(&project, json!({ "op": "choose", "none": true }));
        assert_eq!(info["firstRun"], false);
        assert!(info["config"].is_null(), "no project, no config.xml");
        let opened = call(&project, json!({ "op": "open" }));
        assert_eq!(opened["files"], json!([]));
        let write = project.call(&json!({ "op": "settings", "language": "FrenchLanguage" }));
        assert!(write.is_err(), "no config.xml to write settings to");

        let info = call(&project, json!({ "op": "forget" }));
        assert_eq!(info["firstRun"], true, "the next start asks again");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn inspect_reports_what_a_config_would_load_and_changes_nothing() {
        let dir = scratch("inspect");
        let config = sample(&dir);
        let project = project_in(&dir, None);
        let found = call(&project, json!({ "op": "inspect", "config": config }));
        assert_eq!(found["exists"], true);
        assert_eq!(found["kb"], "SUMO");
        assert_eq!(found["kbDir"], json!(dir.join("kb").display().to_string()));
        assert_eq!(found["kbDirExists"], true);
        assert_eq!(
            names(&found["files"]),
            ["Merge.kif", "sub/Extra.kif", "Missing.kif"]
        );
        assert_eq!(names(&found["missing"]), ["Missing.kif"]);

        let elsewhere = dir.join("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::write(elsewhere.join("Merge.kif"), "").unwrap();
        let moved = call(
            &project,
            json!({ "op": "inspect", "config": config, "kbDir": elsewhere }),
        );
        assert_eq!(moved["kbDir"], json!(elsewhere.display().to_string()));
        assert_eq!(
            names(&moved["files"]),
            ["Merge.kif", "sub/Extra.kif", "Missing.kif"]
        );
        assert_eq!(names(&moved["missing"]), ["sub/Extra.kif", "Missing.kif"]);

        let gone = call(
            &project,
            json!({ "op": "inspect", "config": config, "kbDir": dir.join("gone") }),
        );
        assert_eq!(gone["kbDirExists"], false);

        assert_eq!(std::fs::read_to_string(&config).unwrap(), CONFIG);
        assert_eq!(call(&project, json!({ "op": "info" }))["firstRun"], true);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn choosing_a_config_writes_a_moved_kb_dir_into_it() {
        let dir = scratch("choose-config");
        let config = sample(&dir);
        let project = project_in(&dir, None);
        let same = call(
            &project,
            json!({ "op": "choose", "config": config, "kbDir": dir.join("kb") }),
        );
        assert_eq!(same["chosen"], true);
        assert_eq!(same["firstRun"], false);
        assert_eq!(
            std::fs::read_to_string(&config).unwrap(),
            CONFIG,
            "an unchanged kbDir is not written"
        );

        let elsewhere = dir.join("elsewhere");
        std::fs::create_dir_all(elsewhere.join("sub")).unwrap();
        std::fs::write(elsewhere.join("Merge.kif"), "(instance Fido Dog)\n").unwrap();
        std::fs::write(elsewhere.join("sub/Extra.kif"), "").unwrap();
        let info = call(
            &project,
            json!({ "op": "choose", "config": config, "kbDir": elsewhere }),
        );
        assert_eq!(info["config"], json!(config.display().to_string()));
        assert_eq!(info["kbDir"], json!(elsewhere.display().to_string()));
        let written = KBManager::load_or_default(&config).unwrap();
        assert_eq!(written.kb_dir, elsewhere);
        assert_eq!(written.unknown_preferences["legacyKey"], "kept");
        let opened = call(&project, json!({ "op": "open" }));
        assert_eq!(opened["files"][0]["text"], "(instance Fido Dog)\n");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn choosing_without_a_config_xml_makes_one_for_the_kb_folder() {
        let dir = scratch("choose-folder");
        let folder = dir.join("MyOntology");
        std::fs::create_dir_all(&folder).unwrap();
        std::fs::write(folder.join("b.kif"), "(instance B Entity)\n").unwrap();
        std::fs::write(folder.join("a.kif"), "(instance A Entity)\n").unwrap();
        std::fs::write(folder.join("notes.txt"), "").unwrap();
        let config = dir.join("home/KBs/config.xml");
        let project = project_in(&dir, None);

        let nothing = project.call(&json!({ "op": "choose", "config": config }));
        assert!(nothing.is_err(), "neither a config.xml nor a KB folder");
        let empty = dir.join("empty");
        std::fs::create_dir_all(&empty).unwrap();
        let no_files = project.call(&json!({ "op": "choose", "config": config, "kbDir": empty }));
        assert!(no_files.is_err(), "a folder without .kif files");
        assert!(!config.exists());

        let planned = call(
            &project,
            json!({ "op": "inspect", "config": config, "kbDir": folder }),
        );
        assert_eq!(planned["exists"], false);
        assert_eq!(planned["kb"], "MyOntology");
        assert_eq!(names(&planned["files"]), ["a.kif", "b.kif"]);

        let info = call(
            &project,
            json!({ "op": "choose", "config": config, "kbDir": folder }),
        );
        assert_eq!(
            info["exists"], true,
            "config.xml is made where it was planned"
        );
        assert_eq!(info["kb"], "MyOntology");
        assert!(
            !folder.join("config.xml").exists(),
            "the KB folder is left alone"
        );
        let opened = call(&project, json!({ "op": "open" }));
        assert_eq!(names(&opened["files"]), ["a.kif", "b.kif"]);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn pick_starts_in_the_nearest_existing_folder() {
        let dir = scratch("pick");
        let project = Project::new(
            dir.join("app-data").join("project"),
            Arc::new(Engine::default()),
            Box::new(|_, from| from.map(Path::to_path_buf)),
        );
        let reply = call(
            &project,
            json!({ "op": "pick", "what": "config", "from": dir.join("no/such/config.xml") }),
        );
        assert_eq!(reply, json!(dir.display().to_string()));
        let reply = call(&project, json!({ "op": "pick", "what": "folder" }));
        assert!(reply.is_null(), "no starting folder, and the user cancels");
        assert!(project
            .call(&json!({ "op": "pick", "what": "nothing" }))
            .is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    fn row<'a>(reply: &'a Value, field: &str) -> &'a Value {
        reply["options"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["field"] == field)
            .unwrap_or_else(|| panic!("no {field} row"))
    }

    /// The sample project with its provers configured: Vampire under a
    /// relative systemsDir, E at a path where there is none.
    fn with_provers(dir: &Path) -> PathBuf {
        let config = sample(dir);
        let xml = CONFIG.replace(
            "<preference name=\"legacyKey\" value=\"kept\"/>",
            "<preference name=\"legacyKey\" value=\"kept\"/>\n  \
             <preference name=\"systemsDir\" value=\"tools\"/>\n  \
             <preference name=\"vampireExec\" value=\"vampire\"/>\n  \
             <preference name=\"eproverExec\" value=\"/no/such/eprover\"/>",
        );
        std::fs::write(&config, xml).unwrap();
        std::fs::create_dir_all(dir.join("tools")).unwrap();
        std::fs::write(dir.join("tools/vampire"), "").unwrap();
        config
    }

    #[test]
    fn options_are_the_preferences_no_other_setting_shows() {
        let dir = scratch("options");
        let config = with_provers(&dir);
        let project = project_at(&dir, &config, None);
        let reply = call(&project, json!({ "op": "options" }));
        let fields: Vec<&str> = reply["options"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["field"].as_str().unwrap())
            .collect();
        for shown in [
            "vampire",
            "eprover",
            "systems_dir",
            "log_level",
            "warning",
            "graphviz_dir",
        ] {
            assert!(fields.contains(&shown), "{shown} is shown");
        }
        for elsewhere in [
            "language",
            "sumokbname",
            "kb_dir",
            "backend",
            "timeout",
            "max_steps",
        ] {
            assert!(!fields.contains(&elsewhere), "{elsewhere} is not");
        }

        let vampire = row(&reply, "vampire");
        assert_eq!(vampire["value"], "vampire", "as config.xml says");
        assert_eq!(
            vampire["found"],
            json!(dir.join("tools/vampire").display().to_string()),
            "a relative systemsDir hangs off config.xml's folder"
        );
        assert_eq!(vampire["pick"], "file");
        assert_eq!(vampire["app"], true);
        let eprover = row(&reply, "eprover");
        assert!(eprover["found"].is_null());
        let problem = eprover["problem"].as_str().unwrap();
        assert!(problem.starts_with("eprover binary not found"), "{problem}");
        assert!(problem.contains("/no/such/eprover"));

        assert_eq!(row(&reply, "systems_dir")["pick"], "folder");
        assert_eq!(row(&reply, "log_level")["app"], false);
        assert_eq!(row(&reply, "warning")["value"], json!([]));
        assert_eq!(row(&reply, "real_numbers")["nullable"], true);
        assert_eq!(row(&reply, "cache")["nullable"], false);
        assert_eq!(row(&reply, "graphviz_dir")["flag"], false);
        assert_eq!(row(&reply, "disable_selection")["name"], "full-kb");
        assert_eq!(
            &fields[..4],
            ["vampire", "eprover", "systems_dir", "base_dir"]
        );
        assert_eq!(reply["info"]["kb"], "SUMO");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn setting_options_writes_config_xml_only_when_one_changes() {
        let dir = scratch("set-options");
        let config = sample(&dir);
        let project = project_at(&dir, &config, None);
        let set = |values: Value| project.call(&json!({ "op": "options", "set": values }));

        set(json!({ "vampire": "", "warning": [], "real_numbers": null })).unwrap();
        assert_eq!(
            std::fs::read_to_string(&config).unwrap(),
            CONFIG,
            "the values it has are not written back"
        );

        let vampire = dir.join("vampire");
        std::fs::write(&vampire, "").unwrap();
        let reply = set(json!({
            "vampire": vampire,
            "log_level": "debug",
            "warning": ["E005", "E010"],
            "real_numbers": true,
        }))
        .unwrap();
        assert_eq!(
            row(&reply, "vampire")["found"],
            json!(vampire.display().to_string())
        );
        assert_eq!(
            project.engine.prover_paths().vampire,
            Some(vampire.clone()),
            "the engine runs it from now on"
        );
        let written = KBManager::from_config_xml_path_lenient(&config).unwrap();
        assert_eq!(written.vampire, vampire);
        assert_eq!(to_json(&written).unwrap()["log_level"], "debug");
        assert_eq!(
            written.elevate_warnings,
            ElevateWarnings::Codes(vec!["E005".into(), "E010".into()])
        );
        assert_eq!(written.real_numbers, Some(true));
        assert_eq!(written.unknown_preferences["legacyKey"], "kept");
        assert_eq!(written.native_prover.max_steps, 1234);
        assert_eq!(written.kbs[0].constituents().len(), 3);

        let moved = set(json!({ "base_dir": "elsewhere" })).unwrap();
        assert_eq!(
            moved["info"]["kbDir"],
            json!(dir.join("elsewhere/kb").display().to_string()),
            "the KB moves with baseDir"
        );

        let before = std::fs::read_to_string(&config).unwrap();
        assert!(
            set(json!({ "language": "GermanLanguage" })).is_err(),
            "General's"
        );
        assert_eq!(
            set(json!({ "limit": -1 })).unwrap_err(),
            "-1 is not a valid limit"
        );
        assert_eq!(std::fs::read_to_string(&config).unwrap(), before);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn options_need_a_project() {
        let dir = scratch("options-none");
        let project = project_in(&dir, None);
        call(&project, json!({ "op": "choose", "none": true }));
        assert!(project.call(&json!({ "op": "options" })).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}

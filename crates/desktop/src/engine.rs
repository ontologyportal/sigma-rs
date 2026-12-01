//! The engine behind the desktop app's web UI: the session surface the
//! browser build's wasm binding exports (`crates/wasm`), served natively.
//!
//! The UI's engine worker calls it synchronously, one JSON request per
//! call: `{ target, id, method, args }`, where `target` is `"engine"`
//! (construction and the pure functions), `"session"` or `"lsp"` (methods
//! of the object `id` names), and `args` are the binding method's
//! positional arguments. The reply is `{ "ok": value }` or `{ "err":
//! message }` -- the value the binding would return, or the message it
//! would throw.
//!
//! One difference: where the browser build hands `openStoreDir` an OPFS
//! directory, the page here names the store's path among the app's files
//! (see [`Engine::set_files`]), and the engine opens it on disk.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sigmakee_rs_sdk::celt::name_genders_from_csv;
use sigmakee_rs_sdk::frontend::{
    audit_document_keys, AuditPosition, AuditRequest, CeltOptions, FirstName, FrontendStack,
    ProverChoice, ProverSettings,
};
use sigmakee_rs_sdk::lsm::FsDir;
use sigmakee_rs_sdk::prover::external::backends::{EproverRunner, VampireRunner};
use sigmakee_rs_sdk::{
    man_kind_from_str, DiagnosticView, KnowledgeBase, Prover, ScratchValidationView, SearchOpts,
    Session, SineParams, SourceFile, TaxConstraint, TestCaseView, WordNetSenseFilter,
};
use sumo_lsp::state::GlobalState;

use crate::native_fs::NativeFs;

/// Session name for the shared desktop KB.
const DESKTOP_SESSION: &str = "sumo-desktop";

type Shared = Arc<RwLock<Session<FrontendStack>>>;

/// One of the UI's sessions: the KB, the active prover settings, and the
/// proper names installed with the lexicon.
struct EngineSession {
    session: Shared,
    settings: Mutex<ProverSettings>,
    first_names: Mutex<Vec<FirstName>>,
    /// Raised by `cancelProofs` to stop the session's native proof in
    /// flight; lowered when the next proof starts.
    cancel: Arc<AtomicBool>,
}

/// Where the external provers are, from the project's config.xml; unset
/// means `vampire` / `eprover` on the `PATH`.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ProverPaths {
    pub vampire: Option<PathBuf>,
    pub eprover: Option<PathBuf>,
}

/// Every live session and language server, by the id the UI holds.
#[derive(Default)]
pub struct Engine {
    next_id: AtomicU32,
    sessions: Mutex<HashMap<u32, Arc<EngineSession>>>,
    lsps: Mutex<HashMap<u32, Arc<GlobalState<FrontendStack>>>>,
    prover_paths: RwLock<ProverPaths>,
    files: RwLock<Option<Arc<NativeFs>>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Target {
    Engine,
    Session,
    Lsp,
}

#[derive(Deserialize)]
struct Call {
    target: Target,
    #[serde(default)]
    id: u32,
    method: String,
    #[serde(default)]
    args: Vec<Value>,
}

/// A call's positional arguments; a missing one reads as `null`.
struct Args(Vec<Value>);

impl Args {
    fn get<T: DeserializeOwned>(&self, index: usize) -> Result<T, String> {
        let value = self.0.get(index).cloned().unwrap_or(Value::Null);
        serde_json::from_value(value).map_err(|e| format!("argument {index}: {e}"))
    }
}

type Reply = Result<Value, String>;

fn to_value<T: Serialize>(value: &T) -> Reply {
    serde_json::to_value(value).map_err(|e| e.to_string())
}

fn diagnostics(diags: &[sigmakee_rs_sdk::Diagnostic]) -> Vec<String> {
    diags.iter().map(ToString::to_string).collect()
}

/// The external runner `settings` select, at `paths`; the native prover
/// needs none, so Vampire stands in.
fn runner_for(settings: &ProverSettings, paths: &ProverPaths) -> Prover {
    match settings.backend {
        ProverChoice::E => {
            let mut runner = EproverRunner::default();
            if let Some(path) = &paths.eprover {
                runner.eprover_path = path.clone();
            }
            Prover::Eprover(runner)
        }
        ProverChoice::Native | ProverChoice::Vampire => {
            let mut runner = VampireRunner::default();
            if let Some(path) = &paths.vampire {
                runner.vampire_path = path.clone();
            }
            Prover::VampireSubprocess(runner)
        }
    }
}

impl Engine {
    /// Run the external provers from `paths` in sessions configured from now on.
    pub fn set_prover_paths(&self, paths: ProverPaths) {
        *self.prover_paths.write().expect("prover paths") = paths;
    }

    /// Where the external provers are run from.
    pub(crate) fn prover_paths(&self) -> ProverPaths {
        self.prover_paths.read().expect("prover paths").clone()
    }

    /// Keep session stores among the app's `files`; until set, `openStoreDir`
    /// fails.
    pub fn set_files(&self, files: Arc<NativeFs>) {
        *self.files.write().expect("files") = Some(files);
    }

    /// `args` with each `{ "file": path }` -- a file among the app's files,
    /// which the page kept there and names rather than sends -- replaced by
    /// that file's text, and each list of them by their texts joined by
    /// newlines.
    fn read_file_args(&self, args: Args) -> Result<Args, String> {
        let files = self.files.read().expect("files").clone();
        let read = |arg: &Value| -> Result<Option<String>, String> {
            let Some(path) = arg
                .as_object()
                .filter(|o| o.len() == 1)
                .and_then(|o| o.get("file"))
                .and_then(Value::as_str)
            else {
                return Ok(None);
            };
            let files = files.as_ref().ok_or("this app keeps no files")?;
            let parts: Vec<String> = path.split('/').map(str::to_string).collect();
            let at = files.resolve(&parts)?;
            std::fs::read_to_string(&at)
                .map(Some)
                .map_err(|e| format!("{}: {e}", at.display()))
        };
        args.0
            .into_iter()
            .map(|arg| {
                if let Some(text) = read(&arg)? {
                    return Ok(Value::String(text));
                }
                let Some(list) = arg.as_array() else {
                    return Ok(arg);
                };
                let texts = list
                    .iter()
                    .map(|a| read(a)?.ok_or_else(|| "a list of files only".to_string()))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(Value::String(texts.join("\n")))
            })
            .collect::<Result<_, String>>()
            .map(Args)
    }

    /// A session's store: `openStoreDir` (`{ path, reset }`: a directory
    /// among the app's files, emptied first when `reset`), `closeStore` and
    /// `persist`.
    fn store_call(&self, engine: &EngineSession, method: &str, args: &Args) -> Reply {
        match method {
            "openStoreDir" => {
                #[derive(Deserialize)]
                struct StoreAt {
                    path: String,
                    #[serde(default)]
                    reset: bool,
                }
                let at: StoreAt = args.get(0)?;
                let files = self
                    .files
                    .read()
                    .expect("files")
                    .clone()
                    .ok_or("this app keeps no knowledge base store")?;
                let parts: Vec<String> = at.path.split('/').map(str::to_string).collect();
                let dir = files.resolve(&parts)?;
                let io = |e: std::io::Error| format!("{}: {e}", dir.display());
                let mut session = engine.session.write().expect("kb lock not poisoned");
                session.close_store();
                if at.reset {
                    match std::fs::remove_dir_all(&dir) {
                        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(e)),
                        _ => {}
                    }
                }
                let store = FsDir::new(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
                session.open_dir(store).map_err(|e| e.to_string())?;
                Ok(Value::Null)
            }
            "closeStore" => {
                engine
                    .session
                    .write()
                    .expect("kb lock not poisoned")
                    .close_store();
                Ok(Value::Null)
            }
            _ => {
                engine
                    .session
                    .read()
                    .expect("kb lock not poisoned")
                    .persist()
                    .map_err(|e| e.to_string())?;
                Ok(Value::Null)
            }
        }
    }

    /// Answer one request body with its JSON reply. With `SIGMA_ENGINE_LOG`
    /// set, each call's method and time go to stderr.
    pub fn handle(&self, body: &[u8]) -> Vec<u8> {
        let started = std::time::Instant::now();
        let mut name = String::new();
        let reply = serde_json::from_slice::<Call>(body)
            .map_err(|e| format!("malformed engine call: {e}"))
            .and_then(|call| {
                name = call.method.clone();
                self.dispatch(call)
            });
        if std::env::var_os("SIGMA_ENGINE_LOG").is_some() {
            let outcome = match &reply {
                Ok(_) => "ok".to_string(),
                Err(e) => format!("err: {e}"),
            };
            eprintln!("engine {name} {:?} {outcome}", started.elapsed());
        }
        let out = match reply {
            Ok(value) => json!({ "ok": value }),
            Err(message) => json!({ "err": message }),
        };
        serde_json::to_vec(&out).expect("a JSON value serializes")
    }

    fn dispatch(&self, call: Call) -> Reply {
        let args = Args(call.args);
        match call.target {
            Target::Engine => self.engine_call(&call.method, &args),
            Target::Session => {
                let session = self
                    .sessions
                    .lock()
                    .expect("session table")
                    .get(&call.id)
                    .cloned()
                    .ok_or("this session was freed")?;
                match call.method.as_str() {
                    "openStoreDir" | "closeStore" | "persist" => {
                        self.store_call(&session, &call.method, &args)
                    }
                    method @ "loadWordNet" => session_call(
                        &session,
                        &self.prover_paths(),
                        method,
                        &self.read_file_args(args)?,
                    ),
                    method => session_call(&session, &self.prover_paths(), method, &args),
                }
            }
            Target::Lsp => {
                let lsp = self
                    .lsps
                    .lock()
                    .expect("lsp table")
                    .get(&call.id)
                    .cloned()
                    .ok_or("this language server was freed")?;
                match call.method.as_str() {
                    "handleMessage" => to_value(&sumo_lsp::server::handle_message_json(
                        &lsp,
                        &args.get::<String>(0)?,
                    )?),
                    "flushReloads" => to_value(&sumo_lsp::server::flush_reloads_json(
                        &lsp,
                        args.get::<Option<bool>>(0)?.unwrap_or(false),
                    )),
                    other => Err(format!("unknown language-server method {other:?}")),
                }
            }
        }
    }

    fn engine_call(&self, method: &str, args: &Args) -> Reply {
        match method {
            "newSession" => {
                let settings = ProverSettings::default();
                let kb =
                    KnowledgeBase::new_external_native(runner_for(&settings, &self.prover_paths()));
                let session = EngineSession {
                    session: Arc::new(RwLock::new(Session::from_kb(
                        kb,
                        Some(DESKTOP_SESSION.to_string()),
                    ))),
                    settings: Mutex::new(settings),
                    first_names: Mutex::new(Vec::new()),
                    cancel: Arc::new(AtomicBool::new(false)),
                };
                let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
                self.sessions
                    .lock()
                    .expect("session table")
                    .insert(id, Arc::new(session));
                Ok(json!(id))
            }
            "cancelProofs" => {
                for session in self.sessions.lock().expect("session table").values() {
                    session.cancel.store(true, Ordering::Relaxed);
                }
                Ok(Value::Null)
            }
            "freeSession" => {
                self.sessions
                    .lock()
                    .expect("session table")
                    .remove(&args.get::<u32>(0)?);
                Ok(Value::Null)
            }
            "newLsp" => {
                let session = self
                    .sessions
                    .lock()
                    .expect("session table")
                    .get(&args.get::<u32>(0)?)
                    .cloned()
                    .ok_or("this session was freed")?;
                let state = GlobalState::with_session(session.session.clone());
                let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
                self.lsps
                    .lock()
                    .expect("lsp table")
                    .insert(id, Arc::new(state));
                Ok(json!(id))
            }
            "freeLsp" => {
                self.lsps
                    .lock()
                    .expect("lsp table")
                    .remove(&args.get::<u32>(0)?);
                Ok(Value::Null)
            }
            "sumoSymbols" => Ok(json!({
                "defaultLanguage": sigmakee_rs_sdk::DEFAULT_LANGUAGE,
                "naturalLanguageClass": sigmakee_rs_sdk::NATURAL_LANGUAGE_CLASS,
            })),
            "parseTest" => {
                let (name, text) = (args.get::<String>(0)?, args.get::<String>(1)?);
                let test =
                    sigmakee_rs_sdk::parse_test_content(&text, &name).map_err(|d| d.to_string())?;
                to_value(&TestCaseView::from(&test))
            }
            "parseTptpTest" => {
                let (name, text) = (args.get::<String>(0)?, args.get::<String>(1)?);
                let remap = args.get::<Option<bool>>(2)?.unwrap_or(false);
                let test = sigmakee_rs_sdk::parse_tptp_test_content(&text, &name, remap)
                    .map_err(|d| d.to_string())?;
                to_value(&TestCaseView::from(&test))
            }
            "selectionDefaults" => to_value(&SineParams::default()),
            "strategyPresets" => to_value(&ProverSettings::strategy_presets()),
            other => Err(format!("unknown engine method {other:?}")),
        }
    }
}

fn session_call(engine: &EngineSession, paths: &ProverPaths, method: &str, args: &Args) -> Reply {
    let read = || engine.session.read().expect("kb lock not poisoned");
    let write = || engine.session.write().expect("kb lock not poisoned");
    match method {
        "configure" => {
            let settings: ProverSettings = args.get(0)?;
            let runner = runner_for(&settings, paths);
            *engine.settings.lock().expect("settings") = settings;
            write().set_runner(runner);
            Ok(Value::Null)
        }
        "loadKif" | "ingest" => {
            let (text, tag) = (args.get::<String>(0)?, args.get::<String>(1)?);
            let source = SourceFile::kif(std::path::PathBuf::from(&tag), text);
            let mut guard = write();
            let kb = guard.kb_mut();
            let result = if method == "loadKif" {
                kb.load_and_promote(source, &tag)
            } else {
                kb.load(source, &tag)
            };
            to_value(&diagnostics(&result.diagnostics))
        }
        "promote" => {
            let tag = args.get::<String>(0)?;
            let errors: Vec<String> = write()
                .kb_mut()
                .make_session_axiomatic(&tag)
                .err()
                .map(|e| format!("promote failed: {e:?}"))
                .into_iter()
                .collect();
            to_value(&errors)
        }
        "promoteAll" => {
            let tags: Vec<String> = args.get(0)?;
            let tags: Vec<&str> = tags.iter().map(String::as_str).collect();
            let errors: Vec<String> = write()
                .kb_mut()
                .promote_sessions(&tags)
                .into_iter()
                .map(|e| format!("promote failed: {e:?}"))
                .collect();
            to_value(&errors)
        }
        "flushSession" => {
            write().kb_mut().flush_session(&args.get::<String>(0)?);
            Ok(Value::Null)
        }
        "loadWordNet" => {
            let texts: [String; 4] = [args.get(0)?, args.get(1)?, args.get(2)?, args.get(3)?];
            let index_sense = args.get::<Option<String>>(4)?;
            let exceptions = args.get::<Option<String>>(5)?;
            let first_names = args.get::<Option<String>>(6)?;
            let wordnet = sigmakee_rs_sdk::lexicon::from_texts(
                texts.each_ref().map(String::as_str),
                index_sense.as_deref(),
                exceptions.as_deref(),
            );
            let synsets = wordnet.len();
            *engine.first_names.lock().expect("first names") = first_names
                .as_deref()
                .map(name_genders_from_csv)
                .unwrap_or_default();
            write().set_lexicon(Some(Arc::new(wordnet)));
            Ok(json!(synsets))
        }
        "clearWordNet" => {
            write().set_lexicon(None);
            engine.first_names.lock().expect("first names").clear();
            Ok(Value::Null)
        }
        "tell" => {
            let text = args.get::<String>(0)?;
            let session = args.get::<Option<String>>(1)?;
            let tptp = args.get::<Option<bool>>(2)?.unwrap_or(false);
            to_value(&write().tell_view(&text, session.as_deref(), tptp))
        }
        "ask" => {
            let query = args.get::<String>(0)?;
            let session = args.get::<Option<String>>(1)?;
            let tptp = args.get::<Option<bool>>(2)?.unwrap_or(false);
            let settings = engine.settings.lock().expect("settings").clone();
            engine.cancel.store(false, Ordering::Relaxed);
            to_value(&read().ask_with(
                &settings,
                &query,
                session.as_deref(),
                tptp,
                Some(Arc::clone(&engine.cancel)),
            ))
        }
        "auditConsistency" => {
            let request = args.get::<Option<AuditRequest>>(0)?.unwrap_or_default();
            let settings = engine.settings.lock().expect("settings").clone();
            to_value(&read().audit_with(&settings, &request, |_, _| {})?)
        }
        "auditFindings" => to_value(&read().audit_findings_view()),
        "auditFinding" => to_value(&read().audit_finding_view(&args.get::<String>(0)?)?),
        "importContradictions" => to_value(
            &read()
                .import_contradiction_report(&args.get::<String>(0)?, &args.get::<String>(1)?)
                .map_err(|e| e.to_string())?,
        ),
        "clearAuditFindings" => {
            read().clear_audit_findings();
            Ok(Value::Null)
        }
        "auditDocument" => to_value(&audit_document_keys(
            &args.get::<String>(0)?,
            &args.get::<String>(1)?,
        )?),
        "auditSources" => to_value(&read().audit_sources_view()),
        "auditTargets" => {
            to_value(&read().recheck_targets_view(&args.get::<Vec<AuditPosition>>(0)?)?)
        }
        "sentenceAt" => to_value(&read().sentence_at_view(&args.get::<String>(0)?, args.get(1)?)),
        "matchingAxioms" => to_value(&read().matching_axioms_view(&args.get::<String>(0)?)?),
        "translateCelt" => {
            let text = args.get::<String>(0)?;
            let options = args.get::<Option<CeltOptions>>(1)?.unwrap_or_default();
            let context = args.get::<Option<String>>(2)?.unwrap_or_default();
            let names = engine.first_names.lock().expect("first names").clone();
            if context.trim().is_empty() {
                to_value(&read().translate_celt_view(&text, &options, &names))
            } else {
                to_value(&write().translate_celt_in_context(&text, &context, &options, &names))
            }
        }
        "validate" => to_value(&DiagnosticView::from_slice(&read().validate())),
        "validateFormula" => {
            let diags = write()
                .validate_formula(&args.get::<String>(0)?)
                .map_err(|e| e.to_string())?;
            to_value(&DiagnosticView::from_slice(&diags))
        }
        "validateScratch" => {
            let (assertions, query) = (args.get::<String>(0)?, args.get::<String>(1)?);
            let (a, q) = write().validate_scratch(&assertions, &query);
            to_value(&ScratchValidationView {
                assertions: DiagnosticView::from_slice(&a),
                query: DiagnosticView::from_slice(&q),
            })
        }
        "search" => {
            let query = args.get::<String>(0)?;
            let kind = args.get::<Option<String>>(1)?;
            let language = args.get::<Option<String>>(2)?;
            let limit = args.get::<Option<usize>>(3)?;
            let wordnet_only = args.get::<Option<bool>>(4)?.unwrap_or(false);
            let taxonomy = args
                .get::<Option<Vec<TaxConstraint>>>(5)?
                .unwrap_or_default();
            let opts = SearchOpts {
                kind: kind.as_deref().and_then(man_kind_from_str),
                language: language.as_deref(),
                limit,
                taxonomy,
                lexicon: None,
                wordnet_only,
            };
            to_value(&read().search_view(&query, &opts))
        }
        "wordnetDiagnostics" => to_value(&read().wordnet_diagnostics_view(args.get(0)?)),
        "wordnetSenses" => {
            let query = args.get::<String>(0)?;
            let filter = WordNetSenseFilter {
                by_term: args.get::<Option<bool>>(1)?.unwrap_or(false),
                kinds: args.get::<Option<Vec<String>>>(2)?.unwrap_or_default(),
                pos: args.get(3)?,
                offset: args.get::<Option<usize>>(4)?.unwrap_or(0),
                limit: args.get::<Option<usize>>(5)?.unwrap_or(100),
                exact: args.get::<Option<bool>>(6)?.unwrap_or(false),
            };
            to_value(&read().wordnet_senses_view(&query, &filter))
        }
        "manpage" => to_value(&read().manpage_detail(&args.get::<String>(0)?)),
        "taxonomy" => to_value(&read().taxonomy_view(&args.get::<String>(0)?)),
        "naturalLanguages" => to_value(&read().natural_languages_view()),
        "renderNl" => {
            let (kif, language) = (args.get::<String>(0)?, args.get::<String>(1)?);
            let generic = args.get::<Option<bool>>(2)?.unwrap_or(false);
            to_value(&read().render_nl(&kif, &language, generic))
        }
        "stats" => to_value(&read().stats_view()),
        "fileStats" => to_value(&read().file_stats_view(&args.get::<String>(0)?)),
        other => Err(format!("unknown session method {other:?}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn call(engine: &Engine, target: &str, id: u32, method: &str, args: Value) -> Reply {
        let body = json!({ "target": target, "id": id, "method": method, "args": args });
        let reply: Value = serde_json::from_slice(&engine.handle(body.to_string().as_bytes()))
            .expect("the reply is JSON");
        match reply.get("err") {
            Some(err) => Err(err.as_str().expect("an error message").to_string()),
            None => Ok(reply["ok"].clone()),
        }
    }

    fn session_with(engine: &Engine, kif: &str) -> u32 {
        let id = call(engine, "engine", 0, "newSession", json!([]))
            .expect("session")
            .as_u64()
            .expect("an id") as u32;
        let errors =
            call(engine, "session", id, "loadKif", json!([kif, "test.kif"])).expect("load");
        assert_eq!(errors, json!([]), "the KB loads cleanly");
        id
    }

    const KB: &str = "(subclass Dog Animal)\n(instance Rex Dog)\n\
                      (documentation Dog EnglishLanguage \"A dog.\")\n";

    #[test]
    fn wordnet_texts_can_be_read_from_the_apps_files() {
        let root = std::env::temp_dir().join(format!(
            "sigmakee-wn-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .expect("a clock")
                .as_nanos()
        ));
        let cache = root.join("sumo-cache");
        std::fs::create_dir_all(&cache).expect("the cache folder");
        std::fs::write(
            cache.join("WordNetMappings%2Fnoun.txt"),
            "02084071 05 n 01 dog 0 000 | a domesticated canine &%Canine+\n",
        )
        .expect("a cached file");
        let engine = Engine::default();
        engine.set_files(Arc::new(NativeFs::new(root.clone()).expect("a root")));
        let id = session_with(&engine, KB);
        let load = |noun: Value| {
            call(
                &engine,
                "session",
                id,
                "loadWordNet",
                json!([noun, "", "", "", null, null, null]),
            )
        };

        let synsets = load(json!({ "file": "sumo-cache/WordNetMappings%2Fnoun.txt" }))
            .expect("loads from the cached file");
        assert_eq!(synsets, json!(1));
        assert_eq!(
            load(json!("02084071 05 n 01 dog 0 000 | a canine &%Canine+\n")).expect("text"),
            json!(1),
            "a text is still taken as is"
        );
        assert!(load(json!({ "file": "sumo-cache/missing.txt" })).is_err());
        std::fs::write(cache.join("noun.exc"), "dogs dog\n").expect("an exception list");
        let listed = call(
            &engine,
            "session",
            id,
            "loadWordNet",
            json!([
                { "file": "sumo-cache/WordNetMappings%2Fnoun.txt" },
                "",
                "",
                "",
                null,
                [{ "file": "sumo-cache/noun.exc" }, { "file": "sumo-cache/noun.exc" }],
                null
            ]),
        );
        assert_eq!(listed.expect("a list of exception files"), json!(1));
        assert!(
            load(json!({ "file": "../outside.txt" })).is_err(),
            "only the app's own files"
        );
        std::fs::remove_dir_all(root).ok();
    }

    #[test]
    fn a_session_proves_with_the_configured_settings() {
        let engine = Engine::default();
        let id = session_with(&engine, KB);
        call(
            &engine,
            "session",
            id,
            "configure",
            json!([{ "timeLimitSecs": 5 }]),
        )
        .expect("configure");
        let result = call(
            &engine,
            "session",
            id,
            "ask",
            json!(["(instance Rex Animal)", null, null]),
        )
        .expect("ask");
        assert_eq!(result["status"], "Proved", "{result}");
        assert!(
            !result["proof"].as_array().expect("proof steps").is_empty(),
            "wantProof stays on"
        );
    }

    #[test]
    fn cancel_proofs_stops_a_proof_in_flight() {
        // A long chain the query runs against: transitivity keeps deriving
        // connections, none of them the one asked for.
        let mut endless = String::from(
            "(instance Rex Animal)\n\
             (=> (and (connected ?X ?Y) (connected ?Y ?Z)) (connected ?X ?Z))\n",
        );
        for i in 0..300 {
            endless.push_str(&format!("(connected Node{i} Node{})\n", i + 1));
        }
        let engine = Arc::new(Engine::default());
        let id = session_with(&engine, &endless);
        call(
            &engine,
            "session",
            id,
            "configure",
            json!([{ "timeLimitSecs": 120, "maxSteps": 100_000_000 }]),
        )
        .expect("configure");
        let asking = Arc::clone(&engine);
        let proof = std::thread::spawn(move || {
            call(
                &asking,
                "session",
                id,
                "ask",
                json!(["(connected Node300 Node0)", null, null]),
            )
        });
        std::thread::sleep(std::time::Duration::from_secs(1));
        assert!(!proof.is_finished(), "the proof is still running");
        let cancelled = std::time::Instant::now();
        call(&engine, "engine", 0, "cancelProofs", json!([])).expect("cancel");
        let result = proof.join().expect("the proof thread").expect("ask");
        assert!(
            cancelled.elapsed().as_secs() < 5,
            "stopped soon after the cancel"
        );
        assert_ne!(result["status"], "Proved", "{result}");

        let next = call(
            &engine,
            "session",
            id,
            "ask",
            json!(["(instance Rex Animal)", null, null]),
        )
        .expect("ask");
        assert_eq!(next["status"], "Proved", "the next proof runs: {next}");
    }

    #[test]
    fn tell_reports_parse_errors_without_failing_the_call() {
        let engine = Engine::default();
        let id = session_with(&engine, KB);
        let told = call(
            &engine,
            "session",
            id,
            "tell",
            json!(["(instance", "s", false]),
        )
        .expect("tell");
        assert_eq!(told["ok"], false);
        assert!(!told["errors"].as_array().expect("errors").is_empty());
    }

    #[test]
    fn views_read_the_loaded_kb() {
        let engine = Engine::default();
        let id = session_with(&engine, KB);
        let hits = call(
            &engine,
            "session",
            id,
            "search",
            json!(["Dog", null, null, 10, false, null]),
        )
        .expect("search");
        assert!(hits
            .as_array()
            .expect("hits")
            .iter()
            .any(|h| h["symbol"] == "Dog"));
        let page = call(&engine, "session", id, "manpage", json!(["Dog"])).expect("manpage");
        assert!(page.is_object(), "Dog has a man page");
        let unknown = call(&engine, "session", id, "manpage", json!(["Nope"])).expect("manpage");
        assert!(unknown.is_null());
        let stats = call(&engine, "session", id, "stats", json!([])).expect("stats");
        assert!(
            stats["axioms"].as_u64().expect("axiom count") >= 3,
            "{stats}"
        );
    }

    #[test]
    fn audit_document_keys_match_the_live_sources() {
        let engine = Engine::default();
        let id = session_with(&engine, KB);
        let keys = call(
            &engine,
            "session",
            id,
            "auditDocument",
            json!(["test.kif", KB]),
        )
        .expect("keys");
        let sources = call(&engine, "session", id, "auditSources", json!([])).expect("sources");
        let loaded = sources
            .as_array()
            .expect("files")
            .iter()
            .find(|s| s["file"] == "test.kif")
            .expect("the loaded file");
        let set = |v: &Value| {
            let mut keys: Vec<String> = serde_json::from_value(v.clone()).expect("keys");
            keys.sort();
            keys
        };
        assert_eq!(
            set(&loaded["keys"]),
            set(&keys),
            "the same identities, in any order"
        );
    }

    #[test]
    fn translation_needs_the_lexicon() {
        let engine = Engine::default();
        let id = session_with(&engine, KB);
        let view = call(
            &engine,
            "session",
            id,
            "translateCelt",
            json!(["Rex is a dog.", null]),
        )
        .expect("celt");
        assert_eq!(view["available"], false);
    }

    #[test]
    fn the_language_server_shares_the_session_kb() {
        let engine = Engine::default();
        let id = session_with(&engine, KB);
        let lsp = call(&engine, "engine", 0, "newLsp", json!([id]))
            .expect("lsp")
            .as_u64()
            .expect("id") as u32;
        let init = json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": { "capabilities": {} } });
        let out = call(
            &engine,
            "lsp",
            lsp,
            "handleMessage",
            json!([init.to_string()]),
        )
        .expect("init");
        assert!(out[0].as_str().expect("a message").contains("sumo-lsp"));
        let open = json!({ "jsonrpc": "2.0", "method": "textDocument/didOpen", "params": { "textDocument": {
            "uri": "file:///extra.kif", "languageId": "kif", "version": 1, "text": "(subclass Cat Animal)\n" } } });
        call(
            &engine,
            "lsp",
            lsp,
            "handleMessage",
            json!([open.to_string()]),
        )
        .expect("didOpen");
        call(&engine, "lsp", lsp, "flushReloads", json!([true])).expect("flush");
        let page = call(&engine, "session", id, "manpage", json!(["Cat"])).expect("manpage");
        assert!(
            page.is_object(),
            "a file opened in the editor reaches the session's KB"
        );
    }

    #[test]
    fn a_store_on_disk_outlives_its_session() {
        let root = std::env::temp_dir().join(format!("sigma-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let engine = Engine::default();
        engine.set_files(Arc::new(NativeFs::new(root.clone()).expect("files")));
        let at = |reset| json!([{ "path": "sumo-cache/kb.lsm", "reset": reset }]);

        let id = call(&engine, "engine", 0, "newSession", json!([]))
            .expect("session")
            .as_u64()
            .expect("an id") as u32;
        call(&engine, "session", id, "openStoreDir", at(true)).expect("open");
        let errors =
            call(&engine, "session", id, "loadKif", json!([KB, "test.kif"])).expect("load");
        assert_eq!(errors, json!([]));
        call(&engine, "session", id, "persist", json!([])).expect("persist");
        call(&engine, "session", id, "closeStore", json!([])).expect("close");
        assert!(
            root.join("sumo-cache/kb.lsm").is_dir(),
            "kept among the files"
        );

        let next = call(&engine, "engine", 0, "newSession", json!([]))
            .expect("session")
            .as_u64()
            .expect("an id") as u32;
        call(&engine, "session", next, "openStoreDir", at(false)).expect("reopen");
        let page = call(&engine, "session", next, "manpage", json!(["Dog"])).expect("manpage");
        assert!(page.is_object(), "the reopened store has the KB");
        call(&engine, "session", next, "closeStore", json!([])).expect("close");

        call(&engine, "session", next, "openStoreDir", at(true)).expect("reset");
        let stats = call(&engine, "session", next, "stats", json!([])).expect("stats");
        assert_eq!(stats["files"], 0, "reset empties it");
        let escape = json!([{ "path": "../outside", "reset": false }]);
        assert!(call(&engine, "session", next, "openStoreDir", escape).is_err());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn errors_come_back_as_messages() {
        let engine = Engine::default();
        let id = session_with(&engine, KB);
        let bad = call(
            &engine,
            "session",
            id,
            "configure",
            json!([{ "backend": "z3" }]),
        );
        assert!(bad.expect_err("unknown backend").contains("z3"));
        assert!(call(&engine, "session", id, "nope", json!([])).is_err());
        assert!(
            call(
                &engine,
                "session",
                id,
                "openStoreDir",
                json!([{ "path": "kb" }])
            )
            .is_err(),
            "no store folder is set"
        );
        assert!(call(
            &engine,
            "engine",
            0,
            "parseTest",
            json!(["t.kif.tq", "(query"])
        )
        .is_err());
        call(&engine, "engine", 0, "freeSession", json!([id])).expect("free");
        let freed = call(&engine, "session", id, "stats", json!([]));
        assert!(freed.expect_err("freed").contains("freed"));
        let garbage = engine.handle(b"not json");
        assert!(String::from_utf8_lossy(&garbage).contains("malformed engine call"));
    }

    /// Load every `*.kif` in `SIGMA_BENCH_DIR` the way the UI does (ingest
    /// each, promote each, validate) and print the time of each phase:
    /// `SIGMA_BENCH_DIR=~/sumo cargo test --release bench -- --ignored --nocapture`.
    #[test]
    #[ignore = "a benchmark over a local KB checkout"]
    fn bench_load_a_kb_directory() {
        let dir = std::env::var("SIGMA_BENCH_DIR").expect("SIGMA_BENCH_DIR names a KB checkout");
        let mut files: Vec<_> = std::fs::read_dir(&dir)
            .expect("a readable directory")
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "kif"))
            .collect();
        files.sort();
        let engine = Engine::default();
        let id = call(&engine, "engine", 0, "newSession", json!([]))
            .expect("session")
            .as_u64()
            .expect("an id") as u32;
        let names: Vec<String> = files
            .iter()
            .map(|p| {
                p.file_name()
                    .expect("a file")
                    .to_string_lossy()
                    .into_owned()
            })
            .collect();
        let timed = |phase: &str, run: &mut dyn FnMut()| {
            let started = std::time::Instant::now();
            run();
            println!(
                "{phase:8} {:>8.0} ms",
                started.elapsed().as_secs_f64() * 1e3
            );
        };
        timed("ingest", &mut || {
            for (path, name) in files.iter().zip(&names) {
                let text = std::fs::read_to_string(path).expect("a KIF file");
                call(&engine, "session", id, "ingest", json!([text, name])).expect("ingest");
            }
        });
        timed("promote", &mut || {
            call(&engine, "session", id, "promoteAll", json!([names])).expect("promote");
        });
        timed("validate", &mut || {
            call(&engine, "session", id, "validate", json!([])).expect("validate");
        });
        println!("{} files", files.len());
    }

    #[test]
    fn pure_functions_need_no_session() {
        let engine = Engine::default();
        let symbols = call(&engine, "engine", 0, "sumoSymbols", json!([])).expect("symbols");
        assert_eq!(
            symbols["defaultLanguage"],
            sigmakee_rs_sdk::DEFAULT_LANGUAGE
        );
        let presets = call(&engine, "engine", 0, "strategyPresets", json!([])).expect("presets");
        assert!(!presets.as_array().expect("presets").is_empty());
        let test = call(
            &engine,
            "engine",
            0,
            "parseTest",
            json!([
                "t.kif.tq",
                "(instance Rex Dog)\n(query (instance Rex Animal))\n(answer yes)\n"
            ]),
        )
        .expect("parses");
        assert_eq!(test["expectedProof"], true, "{test}");
    }
}

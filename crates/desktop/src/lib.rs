//! SUMO browser as a native app: the web UI (`packages/web`, built in its
//! `desktop` mode) in the system webview, over the native engine.
//!
//! The UI reaches the app over the `engine` URI scheme: the engine worker
//! with synchronous requests to `/call` (a worker may block, so the browser
//! build's synchronous engine calls keep their shape and the UI code above
//! them is shared unchanged), and the page with requests to `/github` for
//! GitHub sign-in, `/fs` for its file storage, `/project` for the KB
//! project (config.xml and the KB's files), `/site` for the hosted site's
//! API and `/cli` for installing the bundled `sumo` command-line tool.

#[cfg(desktop)]
mod cli_tool;
mod engine;
mod github_auth;
mod native_fs;
mod project;
mod site;
mod url_body;

use std::sync::Arc;

use github_auth::{GitHubAuth, TokenStore};
use native_fs::NativeFs;
use project::Project;
use site::Site;
use tauri::http::Response;
use tauri::Manager;
#[cfg(desktop)]
use tauri_plugin_dialog::DialogExt;
use tauri_plugin_opener::OpenerExt;
use url_body::{Body, UrlBodies};

/// The engine spends much of its time allocating; on a phone mimalloc loads
/// a KB about 20% and proves about 8% faster than Android's system allocator.
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

/// The platform's credential store: the OS keychain on desktop.
#[cfg(not(target_os = "android"))]
fn token_store(_app: &tauri::App) -> Result<Box<dyn TokenStore>, Box<dyn std::error::Error>> {
    Ok(Box::new(github_auth::KeychainStore))
}

/// The app's private data directory on Android.
#[cfg(target_os = "android")]
fn token_store(app: &tauri::App) -> Result<Box<dyn TokenStore>, Box<dyn std::error::Error>> {
    Ok(Box::new(github_auth::FileStore(
        app.path().app_data_dir()?.join("github-token"),
    )))
}

/// The system's folder picker; the mobile apps have no project folder.
#[cfg(desktop)]
fn folder_picker(app: &tauri::App) -> project::PickFolder {
    let handle = app.handle().clone();
    Box::new(move || {
        let folder = handle.dialog().file().blocking_pick_folder()?;
        folder.into_path().ok()
    })
}

#[cfg(mobile)]
fn folder_picker(_app: &tauri::App) -> project::PickFolder {
    Box::new(|| None)
}

/// Answer a JSON request `body` with `handle`, as `{ ok }` or `{ err }`.
/// With `SIGMA_ENGINE_LOG` set, each request's `method` or `op` goes to
/// stderr under `channel`.
fn json_call(
    body: &[u8],
    channel: &str,
    handle: impl FnOnce(&serde_json::Value) -> Result<serde_json::Value, String>,
) -> Vec<u8> {
    let reply = serde_json::from_slice::<serde_json::Value>(body)
        .map_err(|e| format!("malformed {channel} call: {e}"))
        .and_then(|call| {
            if std::env::var_os("SIGMA_ENGINE_LOG").is_some() {
                let name = call["method"].as_str().or(call["op"].as_str());
                eprintln!("{channel} {}", name.unwrap_or("?"));
            }
            handle(&call)
        });
    let reply = match reply {
        Ok(value) => serde_json::json!({ "ok": value }),
        Err(message) => serde_json::json!({ "err": message }),
    };
    serde_json::to_vec(&reply).expect("JSON serializes")
}

/// A JSON reply the UI's pages and workers may read.
fn reply_with(body: Vec<u8>) -> Response<Vec<u8>> {
    Response::builder()
        .header("Access-Control-Allow-Origin", "*")
        // Readable from the cross-origin-isolated dev server too.
        .header("Cross-Origin-Resource-Policy", "cross-origin")
        .header("Content-Type", "application/json")
        .body(body)
        .expect("a static response builds")
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let engine = Arc::new(engine::Engine::default());
    let bodies = Arc::new(UrlBodies::default());
    let project_engine = Arc::clone(&engine);
    let site = Arc::new(Site::default());
    tauri::Builder::default()
        .plugin(tauri_plugin_opener::init())
        .plugin(tauri_plugin_dialog::init())
        .setup(move |app| {
            let handle = app.handle().clone();
            let open = move |url: &str| {
                if let Err(e) = handle.opener().open_url(url, None::<&str>) {
                    eprintln!("could not open {url}: {e}");
                }
            };
            let auth = GitHubAuth::new(token_store(app)?, Box::new(open));
            app.manage(Arc::new(auth));
            let files = Arc::new(NativeFs::new(app.path().app_data_dir()?.join("files"))?);
            project_engine.set_files(Arc::clone(&files));
            app.manage(files);
            let project = Project::new(
                app.path().app_data_dir()?.join("project"),
                project_engine,
                folder_picker(app),
            );
            app.manage(Arc::new(project));
            #[cfg(desktop)]
            app.manage(Arc::new(cli_tool::CliTool::new()));
            Ok(())
        })
        .register_asynchronous_uri_scheme_protocol("engine", move |ctx, request, responder| {
            let engine = Arc::clone(&engine);
            let site = Arc::clone(&site);
            let auth = Arc::clone(ctx.app_handle().state::<Arc<GitHubAuth>>().inner());
            let files = Arc::clone(ctx.app_handle().state::<Arc<NativeFs>>().inner());
            let project = Arc::clone(ctx.app_handle().state::<Arc<Project>>().inner());
            #[cfg(desktop)]
            let cli = Arc::clone(ctx.app_handle().state::<Arc<cli_tool::CliTool>>().inner());
            let call = match bodies.accept(request.uri().query()) {
                Body::Own => request.body().clone(),
                Body::Whole(body) => body,
                Body::Partial => {
                    responder.respond(reply_with(b"{\"ok\":null}".to_vec()));
                    return;
                }
            };
            // Engine calls run for as long as a proof does, sign-in calls
            // wait on GitHub, file calls on the disk and the folder picker
            // on the user; keep them all off the event loop.
            std::thread::spawn(move || {
                let body = match request.uri().path() {
                    "/github" => json_call(&call, "github", |c| auth.call(c)),
                    "/fs" => json_call(&call, "fs", |c| files.call(c)),
                    "/project" => json_call(&call, "project", |c| project.call(c)),
                    "/site" => json_call(&call, "site", |c| site.call(c)),
                    #[cfg(desktop)]
                    "/cli" => json_call(&call, "cli", |c| cli.call(c)),
                    _ => engine.handle(&call),
                };
                responder.respond(reply_with(body));
            });
        })
        .run(tauri::generate_context!())
        .expect("the app runs");
}

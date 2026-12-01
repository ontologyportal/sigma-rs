//! The app's own updates, with Tauri's updater: the newest `sigmakee-v*`
//! GitHub release that carries an update manifest (`latest.json`, made by
//! the release workflow), whose download is verified against the public
//! key the build was made with before it is installed.
//!
//! The key is compiled in from `SIGMA_UPDATER_PUBKEY` (the base64 key
//! `tauri signer generate` prints); the same variable at run time
//! overrides it. A build without one cannot update itself.
//! `SIGMA_UPDATER_MANIFEST` names a manifest to use in place of the newest
//! release's (a test server).
//!
//! Requests are `{ op }`:
//! - `status`: this version, whether the build can update, and the update
//!   found: its version and notes, and how much of it is downloaded;
//! - `check`: look for a newer release; replies with the status;
//! - `download`: fetch the update found and verify its signature (the
//!   status shows the progress meanwhile); replies with the status;
//! - `install`: install the download and restart the app.
//!
//! A download not installed by the time the app quits is installed then.
//! Only an installed copy installs (a development build would have its own
//! folder replaced).

use std::sync::Mutex;

use serde::Serialize;
use serde_json::{json, Value};
use tauri::{AppHandle, Runtime, Url, Wry};
use tauri_plugin_updater::{Update, UpdaterExt};

/// The repository's releases, newest first.
const RELEASES: &str = "https://api.github.com/repos/ontologyportal/sigma-rs/releases?per_page=30";
/// The app's release tags; the repository releases other components too.
const TAG_PREFIX: &str = "sigmakee-v";
/// The update manifest's asset name.
const MANIFEST: &str = "latest.json";

const NO_KEY: &str =
    "This build has no update key (SIGMA_UPDATER_PUBKEY), so it cannot update itself.";
const NOT_INSTALLED: &str =
    "This is a development build, not an installed copy of the app, so it cannot update itself.";

/// The update found, and how much of it is downloaded.
#[derive(Default)]
struct Found {
    update: Option<Update>,
    downloading: bool,
    downloaded: u64,
    total: Option<u64>,
    /// The download, verified.
    bytes: Option<Vec<u8>>,
}

#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
struct Status {
    /// This build's version.
    version: String,
    /// Why this build cannot update itself, when it cannot.
    unavailable: Option<&'static str>,
    /// The newer release found: `{ version, notes, date }`.
    update: Option<Value>,
    downloading: bool,
    downloaded: u64,
    total: Option<u64>,
    /// Whether the update is downloaded and verified, ready to install.
    ready: bool,
}

/// The app's updates.
pub struct Updater<R: Runtime = Wry> {
    app: AppHandle<R>,
    pubkey: Option<String>,
    manifest: Option<String>,
    found: Mutex<Found>,
}

/// A setting from the environment, else as the build was made.
fn setting(name: &str, built: Option<&str>) -> Option<String> {
    std::env::var(name)
        .ok()
        .or(built.map(str::to_string))
        .filter(|value| !value.trim().is_empty())
}

/// The manifest of the newest release of this app that has one. GitHub
/// lists releases newest first; drafts, pre-releases and other components'
/// releases are passed over.
fn manifest_of(releases: &Value) -> Option<String> {
    releases
        .as_array()?
        .iter()
        .filter(|release| {
            release["tag_name"]
                .as_str()
                .is_some_and(|tag| tag.starts_with(TAG_PREFIX))
                && release["draft"] != true
                && release["prerelease"] != true
        })
        .find_map(|release| {
            let asset = release["assets"]
                .as_array()?
                .iter()
                .find(|asset| asset["name"] == MANIFEST)?;
            asset["browser_download_url"].as_str().map(str::to_string)
        })
}

/// The newest release's update manifest, from GitHub.
fn newest_manifest() -> Result<String, String> {
    let releases: Value = ureq::get(RELEASES)
        .header("Accept", "application/vnd.github+json")
        .call()
        .map_err(|e| format!("Could not reach GitHub: {e}"))?
        .body_mut()
        .read_json()
        .map_err(|e| format!("GitHub's list of releases is unreadable: {e}"))?;
    manifest_of(&releases).ok_or_else(|| "No release of the app offers updates yet.".to_string())
}

/// Whether this is an installed copy of the app, which an update replaces:
/// inside a macOS `.app` bundle, or put in place by an installer or
/// package (which marks the binary). A development build is neither.
fn installed() -> bool {
    if cfg!(target_os = "macos") {
        std::env::current_exe().is_ok_and(|exe| {
            exe.parent()
                .is_some_and(|dir| dir.ends_with("Contents/MacOS"))
        })
    } else {
        tauri::utils::platform::bundle_type().is_some()
    }
}

fn update_error(e: tauri_plugin_updater::Error) -> String {
    match e {
        tauri_plugin_updater::Error::TargetsNotFound(_) => {
            "The newest release has no update for this kind of install; \
             download it from the release page instead."
                .into()
        }
        e => e.to_string(),
    }
}

impl<R: Runtime> Updater<R> {
    pub fn new(app: AppHandle<R>) -> Self {
        Self::with(
            app,
            setting("SIGMA_UPDATER_PUBKEY", option_env!("SIGMA_UPDATER_PUBKEY")),
            setting("SIGMA_UPDATER_MANIFEST", None),
        )
    }

    /// Updates verified with `pubkey`, from `manifest` (by default the
    /// newest release's).
    fn with(app: AppHandle<R>, pubkey: Option<String>, manifest: Option<String>) -> Self {
        Self {
            app,
            pubkey,
            manifest,
            found: Mutex::new(Found::default()),
        }
    }

    /// Answer one request from the UI.
    pub fn call(&self, request: &Value) -> Result<Value, String> {
        match request["op"].as_str().unwrap_or_default() {
            "status" => {}
            "check" => self.check()?,
            "download" => self.download()?,
            "install" => return self.install().map(|()| Value::Null),
            other => return Err(format!("unknown update operation {other:?}")),
        }
        serde_json::to_value(self.status()).map_err(|e| e.to_string())
    }

    fn status(&self) -> Status {
        let found = self.found.lock().expect("update state");
        Status {
            version: self.app.package_info().version.to_string(),
            unavailable: if self.pubkey.is_none() {
                Some(NO_KEY)
            } else if !installed() {
                Some(NOT_INSTALLED)
            } else {
                None
            },
            update: found.update.as_ref().map(|update| {
                json!({
                    "version": update.version,
                    "notes": update.body,
                    "date": update.raw_json.get("pub_date"),
                })
            }),
            downloading: found.downloading,
            downloaded: found.downloaded,
            total: found.total,
            ready: found.bytes.is_some(),
        }
    }

    /// Look for a release newer than this build; keep what is downloaded
    /// of one already found.
    fn check(&self) -> Result<(), String> {
        let pubkey = self.pubkey.clone().ok_or(NO_KEY)?;
        let manifest = match &self.manifest {
            Some(url) => url.clone(),
            None => newest_manifest()?,
        };
        let url = Url::parse(&manifest).map_err(|e| format!("{manifest}: {e}"))?;
        let update = tauri::async_runtime::block_on(
            self.app
                .updater_builder()
                .pubkey(pubkey)
                .endpoints(vec![url])
                .map_err(update_error)?
                .build()
                .map_err(update_error)?
                .check(),
        )
        .map_err(update_error)?;
        let mut found = self.found.lock().expect("update state");
        let known = |update: &Update| {
            found
                .update
                .as_ref()
                .is_some_and(|had| had.version == update.version)
        };
        if !update.as_ref().is_some_and(known) {
            *found = Found {
                update,
                ..Found::default()
            };
        }
        Ok(())
    }

    /// Download the update found and verify it; one download at a time.
    fn download(&self) -> Result<(), String> {
        let update = {
            let mut found = self.found.lock().expect("update state");
            if found.downloading || found.bytes.is_some() {
                return Ok(());
            }
            let update = found
                .update
                .clone()
                .ok_or("There is no update to download.")?;
            found.downloading = true;
            found.downloaded = 0;
            update
        };
        let bytes = tauri::async_runtime::block_on(update.download(
            |chunk, total| {
                let mut found = self.found.lock().expect("update state");
                found.downloaded += chunk as u64;
                found.total = total;
            },
            || {},
        ));
        let mut found = self.found.lock().expect("update state");
        found.downloading = false;
        let bytes = bytes.map_err(update_error)?;
        if found
            .update
            .as_ref()
            .is_some_and(|now| now.version == update.version)
        {
            found.bytes = Some(bytes);
        }
        Ok(())
    }

    /// The verified download and its update, taken to install.
    fn take_download(&self) -> Option<(Update, Vec<u8>)> {
        let mut found = self.found.lock().expect("update state");
        let bytes = found.bytes.take()?;
        Some((found.update.clone()?, bytes))
    }

    /// Install the download and start the new version. On Windows the
    /// installer ends the app and starts it again itself.
    fn install(&self) -> Result<(), String> {
        if !installed() {
            return Err(NOT_INSTALLED.into());
        }
        let (update, bytes) = self
            .take_download()
            .ok_or("The update is not downloaded yet.")?;
        update.install(&bytes).map_err(update_error)?;
        self.app.restart()
    }

    /// Install a finished download as the app quits, without starting it
    /// again.
    pub fn install_on_quit(&self) {
        if !installed() {
            return;
        }
        if let Some((update, bytes)) = self.take_download() {
            if let Err(e) = update.restart_after_install(false).install(&bytes) {
                eprintln!("the update was not installed: {e}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str, assets: &[&str]) -> Value {
        json!({
            "tag_name": tag,
            "draft": false,
            "prerelease": false,
            "assets": assets
                .iter()
                .map(|name| json!({
                    "name": name,
                    "browser_download_url": format!("https://example.org/{tag}/{name}"),
                }))
                .collect::<Vec<_>>(),
        })
    }

    #[test]
    fn the_manifest_is_the_newest_app_release_with_one() {
        let mut draft = release("sigmakee-v3.0.0", &["latest.json"]);
        draft["draft"] = json!(true);
        let mut pre = release("sigmakee-v2.9.0-rc.1", &["latest.json"]);
        pre["prerelease"] = json!(true);
        let releases = json!([
            draft,
            pre,
            release("sumo-lsp-v0.2.0", &["latest.json"]),
            release("sigmakee-v2.5.0", &["sigmakee-2.5.0-darwin-arm64.dmg"]),
            release("sigmakee-v2.4.1", &["latest.json", "notes.md"]),
            release("sigmakee-v2.4.0", &["latest.json"]),
        ]);
        assert_eq!(
            manifest_of(&releases).as_deref(),
            Some("https://example.org/sigmakee-v2.4.1/latest.json")
        );
        assert_eq!(manifest_of(&json!([release("sigmakee-v1.0.0", &[])])), None);
        assert_eq!(manifest_of(&json!({ "message": "rate limited" })), None);
    }

    /// A public key, and an update signed with its private half: a
    /// throwaway pair made with `tauri signer generate`.
    const PUBKEY: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IDc5MTlERDhBREM0OEU0NUIKUldSYjVFamNpdDBaZVdjc2ZoMkRRR2ZtVkRCUTErcnk3STJBK0R1K0swTXVFOEdBMVA0U0J3YTAK";
    const PAYLOAD: &[u8] = b"sigmakee test update\n";
    const SIGNATURE: &str = "dW50cnVzdGVkIGNvbW1lbnQ6IHNpZ25hdHVyZSBmcm9tIHRhdXJpIHNlY3JldCBrZXkKUlVSYjVFamNpdDBaZVJXanlyRDhWZmdaN0l5Y3VKVktnWW9Tdk1ZTnRqcDU3MUVZWGpRN0FKdjRSKzY1QU1Jcm5zUnducDlmMC85NHl3SlNHS3ozbnVrMW9kUnJNeFJuMkFvPQp0cnVzdGVkIGNvbW1lbnQ6IHRpbWVzdGFtcDoxNzk2MTAyMjgzCWZpbGU6cGF5bG9hZC5iaW4KYy90MGR5c0dnRFd4M2JtTjgyVTVleldydTA5U1JnMlc5RklPdm92THB0N3F0NW9MaFNVMzVad21ybzd5Zm1ydXdkTTNqZ2FKZ1hkTWpZLzN5QkZIQ2c9PQo=";

    fn mock_app() -> tauri::App<tauri::test::MockRuntime> {
        let mut context = tauri::test::mock_context(tauri::test::noop_assets());
        context
            .config_mut()
            .plugins
            .0
            .insert("updater".into(), json!({ "pubkey": "" }));
        tauri::test::mock_builder()
            .plugin(tauri_plugin_updater::Builder::new().build())
            .build(context)
            .expect("a mock app")
    }

    /// This platform's plain entry in a manifest (`<os>-<arch>`).
    fn target() -> String {
        let os = match std::env::consts::OS {
            "macos" => "darwin",
            os => os,
        };
        format!("{os}-{}", std::env::consts::ARCH)
    }

    /// Serve a manifest announcing `version` for this platform, and
    /// `payload` as its update; returns the manifest's URL.
    fn serve(version: &str, payload: &'static [u8]) -> String {
        let server = tiny_http::Server::http("127.0.0.1:0").expect("a test server");
        let base = format!(
            "http://{}",
            server.server_addr().to_ip().expect("an IP address")
        );
        let manifest = json!({
            "version": version,
            "platforms": { target(): { "signature": SIGNATURE, "url": format!("{base}/update") } },
        })
        .to_string();
        std::thread::spawn(move || {
            for request in server.incoming_requests() {
                let body = if request.url() == "/latest.json" {
                    manifest.clone().into_bytes()
                } else {
                    payload.to_vec()
                };
                let _ = request.respond(tiny_http::Response::from_data(body));
            }
        });
        format!("{base}/latest.json")
    }

    fn call(updater: &Updater<tauri::test::MockRuntime>, op: &str) -> Result<Value, String> {
        updater.call(&json!({ "op": op }))
    }

    #[test]
    fn a_newer_release_is_found_and_its_download_verified() {
        assert!(!installed(), "a test binary is no installed app");
        let app = mock_app();
        let manifest = serve("9.9.9", PAYLOAD);
        let updater = Updater::with(app.handle().clone(), Some(PUBKEY.into()), Some(manifest));
        let status = call(&updater, "status").unwrap();
        assert_eq!(status["unavailable"], NOT_INSTALLED);
        assert!(status["update"].is_null());

        let status = call(&updater, "check").unwrap();
        assert_eq!(status["update"]["version"], "9.9.9");
        assert_eq!(status["ready"], false);
        let status = call(&updater, "download").unwrap();
        assert_eq!(status["ready"], true);
        assert_eq!(status["downloaded"], PAYLOAD.len());
        assert_eq!(status["downloading"], false);
        let status = call(&updater, "check").unwrap();
        assert_eq!(status["ready"], true, "checking again keeps the download");

        assert_eq!(call(&updater, "install").unwrap_err(), NOT_INSTALLED);
        updater.install_on_quit();
        assert_eq!(
            call(&updater, "status").unwrap()["ready"],
            true,
            "nothing was installed, or taken"
        );
    }

    #[test]
    fn a_download_that_does_not_match_its_signature_is_refused() {
        let app = mock_app();
        let manifest = serve("9.9.9", b"something else\n");
        let updater = Updater::with(app.handle().clone(), Some(PUBKEY.into()), Some(manifest));
        call(&updater, "check").unwrap();
        assert!(call(&updater, "download").is_err());
        let status = call(&updater, "status").unwrap();
        assert_eq!(status["ready"], false);
        assert_eq!(status["downloading"], false);
    }

    #[test]
    fn an_older_release_is_no_update() {
        let app = mock_app();
        let manifest = serve("0.0.1", PAYLOAD);
        let updater = Updater::with(app.handle().clone(), Some(PUBKEY.into()), Some(manifest));
        assert!(call(&updater, "check").unwrap()["update"].is_null());
        assert!(call(&updater, "download").is_err(), "nothing to download");
    }

    #[test]
    fn without_a_key_nothing_is_checked() {
        let app = mock_app();
        let manifest = serve("9.9.9", PAYLOAD);
        let updater = Updater::with(app.handle().clone(), None, Some(manifest));
        assert_eq!(call(&updater, "status").unwrap()["unavailable"], NO_KEY);
        assert_eq!(call(&updater, "check").unwrap_err(), NO_KEY);
    }

    #[test]
    fn a_setting_comes_from_the_environment_else_the_build() {
        assert_eq!(
            setting("SIGMA_TEST_UNSET_SETTING", Some("built")).as_deref(),
            Some("built")
        );
        assert_eq!(setting("SIGMA_TEST_UNSET_SETTING", Some("  ")), None);
        assert_eq!(setting("SIGMA_TEST_UNSET_SETTING", None), None);
    }
}

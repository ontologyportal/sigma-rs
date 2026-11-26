//! GitHub sign-in for the native apps: the OAuth device flow (RFC 8628).
//!
//! A native app cannot keep a client secret, and GitHub's code exchange
//! still requires one, so the app uses the device flow, which needs only
//! the client id: the user enters the code the app displays on GitHub's
//! device page (which the app opens when asked, so the code is on screen
//! first), while the app polls for the token. The token is kept in the
//! platform's credential store and handed to the UI, which calls the GitHub
//! API with it as the web build does.
//!
//! The OAuth app's client id is compiled in from `SIGMA_GITHUB_CLIENT_ID`
//! (the app must have "Enable Device Flow" checked); the same variable at
//! run time overrides it.

use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// What the token may do: the web build's scope, for saving changes to the
/// user's repositories.
const SCOPE: &str = "repo";
const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
/// GitHub's API rejects requests without a User-Agent.
const USER_AGENT: &str = "sigmakee-desktop";

/// Where a signed-in token is kept between launches.
pub trait TokenStore: Send + Sync {
    fn load(&self) -> Option<String>;
    fn save(&self, token: &str) -> Result<(), String>;
    fn clear(&self) -> Result<(), String>;
}

/// The signed-in user, in the shape the web build's `/api/me` returns.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Profile {
    pub token: String,
    pub login: String,
    pub name: String,
    pub avatar_url: String,
}

/// A started sign-in: the code to show and the page to enter it on.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceStart {
    pub user_code: String,
    pub verification_uri: String,
    pub expires_in: u64,
    /// Seconds to wait between polls.
    pub interval: u64,
}

/// One poll of a started sign-in.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum PollOutcome {
    /// Not approved yet: poll again after `interval` seconds.
    Pending {
        interval: u64,
    },
    Done {
        profile: Profile,
    },
    /// The code expired before it was approved.
    Expired,
    /// The user declined.
    Denied,
}

struct Pending {
    device_code: String,
    verification_uri: String,
    interval: u64,
    expires_at: Instant,
}

/// The device-flow client.
pub struct GitHubAuth {
    client_id: Option<String>,
    web: String,
    api: String,
    agent: ureq::Agent,
    store: Box<dyn TokenStore>,
    open: Box<dyn Fn(&str) + Send + Sync>,
    pending: Mutex<Option<Pending>>,
}

#[derive(Deserialize)]
struct DeviceCodeResponse {
    device_code: String,
    user_code: String,
    verification_uri: String,
    expires_in: u64,
    interval: u64,
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
    interval: Option<u64>,
}

#[derive(Deserialize)]
struct User {
    login: String,
    name: Option<String>,
    avatar_url: String,
}

impl GitHubAuth {
    /// A client for github.com with the configured client id, keeping the
    /// token in `store` and opening the device page with `open`.
    pub fn new(store: Box<dyn TokenStore>, open: Box<dyn Fn(&str) + Send + Sync>) -> Self {
        let client_id = std::env::var("SIGMA_GITHUB_CLIENT_ID")
            .ok()
            .or(option_env!("SIGMA_GITHUB_CLIENT_ID").map(str::to_string))
            .filter(|id| !id.trim().is_empty());
        Self::with_endpoints(
            client_id,
            "https://github.com",
            "https://api.github.com",
            store,
            open,
        )
    }

    /// A client against other endpoints (a GitHub Enterprise server, a test
    /// double).
    pub fn with_endpoints(
        client_id: Option<String>,
        web: &str,
        api: &str,
        store: Box<dyn TokenStore>,
        open: Box<dyn Fn(&str) + Send + Sync>,
    ) -> Self {
        // GitHub reports flow errors in JSON bodies, some with error statuses.
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(30)))
            .build()
            .into();
        Self {
            client_id,
            web: web.trim_end_matches('/').to_string(),
            api: api.trim_end_matches('/').to_string(),
            agent,
            store,
            open,
            pending: Mutex::new(None),
        }
    }

    /// Answer one request from the UI: `{ method, token? }` -> the reply
    /// value, or the message to show.
    pub fn call(&self, request: &Value) -> Result<Value, String> {
        fn to<T: Serialize>(value: &T) -> Result<Value, String> {
            serde_json::to_value(value).map_err(|e| e.to_string())
        }
        match request["method"].as_str().unwrap_or_default() {
            "start" => to(&self.start()?),
            "poll" => to(&self.poll()?),
            "open" => {
                self.open_page()?;
                Ok(Value::Null)
            }
            "cancel" => {
                self.cancel();
                Ok(Value::Null)
            }
            "me" => to(&self.me()?),
            "save" => to(&self.save(request["token"].as_str().unwrap_or_default())?),
            "logout" => {
                self.logout()?;
                Ok(Value::Null)
            }
            other => Err(format!("unknown sign-in method {other:?}")),
        }
    }

    /// Start a sign-in: the code to show. The device page opens only on
    /// [`open_page`](Self::open_page), once the user has seen the code.
    pub fn start(&self) -> Result<DeviceStart, String> {
        let client_id = self.client_id.as_deref().ok_or(
            "GitHub sign-in is not configured in this build (SIGMA_GITHUB_CLIENT_ID is unset).",
        )?;
        let mut response = self
            .agent
            .post(format!("{}/login/device/code", self.web))
            .header("Accept", "application/json")
            .send_form([("client_id", client_id), ("scope", SCOPE)])
            .map_err(|e| format!("Could not reach GitHub: {e}"))?;
        if response.status() == 404 {
            return Err("GitHub does not recognize this app's client ID.".into());
        }
        let body: Value = response
            .body_mut()
            .read_json()
            .map_err(|e| format!("Unexpected answer from GitHub: {e}"))?;
        if let Some(error) = body["error"].as_str() {
            return Err(describe(error, body["error_description"].as_str()));
        }
        let code: DeviceCodeResponse = serde_json::from_value(body)
            .map_err(|e| format!("Unexpected answer from GitHub: {e}"))?;
        *self.pending.lock().expect("pending sign-in") = Some(Pending {
            device_code: code.device_code,
            verification_uri: code.verification_uri.clone(),
            interval: code.interval.max(1),
            expires_at: Instant::now() + Duration::from_secs(code.expires_in),
        });
        Ok(DeviceStart {
            user_code: code.user_code,
            verification_uri: code.verification_uri,
            expires_in: code.expires_in,
            interval: code.interval.max(1),
        })
    }

    /// Ask GitHub once whether the started sign-in was approved.
    pub fn poll(&self) -> Result<PollOutcome, String> {
        let client_id = self
            .client_id
            .as_deref()
            .ok_or("GitHub sign-in is not configured.")?;
        let (device_code, interval, expired) = {
            let pending = self.pending.lock().expect("pending sign-in");
            let p = pending.as_ref().ok_or("No sign-in is in progress.")?;
            (
                p.device_code.clone(),
                p.interval,
                Instant::now() >= p.expires_at,
            )
        };
        if expired {
            self.cancel();
            return Ok(PollOutcome::Expired);
        }
        let mut response = self
            .agent
            .post(format!("{}/login/oauth/access_token", self.web))
            .header("Accept", "application/json")
            .send_form([
                ("client_id", client_id),
                ("device_code", device_code.as_str()),
                ("grant_type", DEVICE_GRANT),
            ])
            .map_err(|e| format!("Could not reach GitHub: {e}"))?;
        let token: TokenResponse = response
            .body_mut()
            .read_json()
            .map_err(|e| format!("Unexpected answer from GitHub: {e}"))?;
        if let Some(access) = token.access_token {
            self.cancel();
            let profile = self.profile(&access).map_err(|e| match e {
                ProfileError::Rejected => "GitHub rejected the new token.".to_string(),
                ProfileError::Failed(e) => e,
            })?;
            self.store.save(&access)?;
            return Ok(PollOutcome::Done { profile });
        }
        match token.error.as_deref() {
            Some("authorization_pending") => Ok(PollOutcome::Pending { interval }),
            Some("slow_down") => {
                let slower = token.interval.unwrap_or(interval + 5);
                if let Some(p) = self.pending.lock().expect("pending sign-in").as_mut() {
                    p.interval = slower;
                }
                Ok(PollOutcome::Pending { interval: slower })
            }
            Some("expired_token") => {
                self.cancel();
                Ok(PollOutcome::Expired)
            }
            Some("access_denied") => {
                self.cancel();
                Ok(PollOutcome::Denied)
            }
            Some(other) => {
                self.cancel();
                Err(describe(other, token.error_description.as_deref()))
            }
            None => Err("Unexpected answer from GitHub.".into()),
        }
    }

    /// Open the device page of the sign-in in progress.
    pub fn open_page(&self) -> Result<(), String> {
        let pending = self.pending.lock().expect("pending sign-in");
        let p = pending.as_ref().ok_or("No sign-in is in progress.")?;
        (self.open)(&p.verification_uri);
        Ok(())
    }

    /// Abandon the sign-in in progress, if any.
    pub fn cancel(&self) {
        self.pending.lock().expect("pending sign-in").take();
    }

    /// The signed-in user, from the stored token; `None` when signed out or
    /// when GitHub no longer accepts the token (which is then forgotten).
    pub fn me(&self) -> Result<Option<Profile>, String> {
        let Some(token) = self.store.load() else {
            return Ok(None);
        };
        match self.profile(&token) {
            Ok(profile) => Ok(Some(profile)),
            Err(ProfileError::Rejected) => {
                self.store.clear()?;
                Ok(None)
            }
            Err(ProfileError::Failed(e)) => Err(e),
        }
    }

    /// Check a personal access token with GitHub and keep it.
    pub fn save(&self, token: &str) -> Result<Profile, String> {
        let token = token.trim();
        if token.is_empty() {
            return Err("Enter a GitHub access token.".into());
        }
        let profile = self.profile(token).map_err(|e| match e {
            ProfileError::Rejected => "GitHub did not accept this token.".to_string(),
            ProfileError::Failed(e) => e,
        })?;
        self.store.save(token)?;
        Ok(profile)
    }

    /// Forget the stored token.
    pub fn logout(&self) -> Result<(), String> {
        self.cancel();
        self.store.clear()
    }

    /// The user `token` belongs to.
    fn profile(&self, token: &str) -> Result<Profile, ProfileError> {
        let mut response = self
            .agent
            .get(format!("{}/user", self.api))
            .header("Accept", "application/vnd.github+json")
            .header("Authorization", &format!("Bearer {token}"))
            .header("User-Agent", USER_AGENT)
            .call()
            .map_err(|e| ProfileError::Failed(format!("Could not reach GitHub: {e}")))?;
        if response.status() == 401 {
            return Err(ProfileError::Rejected);
        }
        if !response.status().is_success() {
            return Err(ProfileError::Failed(format!(
                "GitHub answered {}",
                response.status()
            )));
        }
        let user: User = response
            .body_mut()
            .read_json()
            .map_err(|e| ProfileError::Failed(format!("Unexpected answer from GitHub: {e}")))?;
        Ok(Profile {
            token: token.to_string(),
            name: user
                .name
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| user.login.clone()),
            login: user.login,
            avatar_url: user.avatar_url,
        })
    }
}

/// Why a token's profile could not be read.
enum ProfileError {
    /// GitHub refuses the token (revoked, expired, mistyped).
    Rejected,
    Failed(String),
}

/// A device-flow error code as a message for the user.
fn describe(error: &str, description: Option<&str>) -> String {
    match error {
        "device_flow_disabled" => {
            "Device sign-in is turned off for this app on GitHub (Enable Device Flow).".into()
        }
        "incorrect_client_credentials" => "GitHub does not recognize this app's client ID.".into(),
        "unsupported_grant_type" | "incorrect_device_code" => {
            "GitHub rejected the sign-in request; start again.".into()
        }
        _ => description.map_or_else(
            || format!("GitHub sign-in failed ({error})."),
            str::to_string,
        ),
    }
}

/// Keeps the token in the platform credential store (macOS Keychain,
/// Windows Credential Manager, the Secret Service on Linux).
#[cfg(not(target_os = "android"))]
pub struct KeychainStore;

#[cfg(not(target_os = "android"))]
impl KeychainStore {
    fn entry() -> Result<keyring::Entry, String> {
        keyring::Entry::new("org.ontologyportal.sigmakee", "github").map_err(|e| e.to_string())
    }
}

#[cfg(not(target_os = "android"))]
impl TokenStore for KeychainStore {
    fn load(&self) -> Option<String> {
        Self::entry().ok()?.get_password().ok()
    }

    fn save(&self, token: &str) -> Result<(), String> {
        Self::entry()?
            .set_password(token)
            .map_err(|e| format!("Could not store the GitHub token: {e}"))
    }

    fn clear(&self) -> Result<(), String> {
        match Self::entry()?.delete_credential() {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(format!("Could not remove the GitHub token: {e}")),
        }
    }
}

/// Keeps the token in a file in the app's private data directory, which
/// only the app can read; Android's Keystore is not wired in yet.
#[cfg(any(target_os = "android", test))]
pub struct FileStore(pub std::path::PathBuf);

#[cfg(any(target_os = "android", test))]
impl TokenStore for FileStore {
    fn load(&self) -> Option<String> {
        std::fs::read_to_string(&self.0)
            .ok()
            .map(|t| t.trim().to_string())
            .filter(|t| !t.is_empty())
    }

    fn save(&self, token: &str) -> Result<(), String> {
        if let Some(dir) = self.0.parent() {
            std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
        }
        std::fs::write(&self.0, token).map_err(|e| format!("Could not store the GitHub token: {e}"))
    }

    fn clear(&self) -> Result<(), String> {
        match std::fs::remove_file(&self.0) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(format!("Could not remove the GitHub token: {e}")),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::Arc;

    /// A token store the test can inspect.
    #[derive(Clone, Default)]
    struct Memory(Arc<Mutex<Option<String>>>);

    impl TokenStore for Memory {
        fn load(&self) -> Option<String> {
            self.0.lock().unwrap().clone()
        }
        fn save(&self, token: &str) -> Result<(), String> {
            *self.0.lock().unwrap() = Some(token.to_string());
            Ok(())
        }
        fn clear(&self) -> Result<(), String> {
            self.0.lock().unwrap().take();
            Ok(())
        }
    }

    /// A request the stand-in GitHub received.
    #[derive(Clone, Debug)]
    struct Seen {
        path: String,
        body: String,
        authorization: Option<String>,
        user_agent: Option<String>,
    }

    /// A stand-in for github.com and api.github.com: answers each path with
    /// the next of its queued `(status, body)` replies.
    struct FakeGitHub {
        url: String,
        seen: Arc<Mutex<Vec<Seen>>>,
    }

    impl FakeGitHub {
        fn start(replies: Vec<(&'static str, u16, Value)>) -> Self {
            let server = tiny_http::Server::http("127.0.0.1:0").expect("a local port");
            let url = format!(
                "http://{}",
                server.server_addr().to_ip().expect("an IP address")
            );
            let seen = Arc::new(Mutex::new(Vec::new()));
            let log = Arc::clone(&seen);
            std::thread::spawn(move || {
                let mut replies = replies;
                for mut request in server.incoming_requests() {
                    let header = |name: &str| {
                        request
                            .headers()
                            .iter()
                            .find(|h| h.field.to_string().eq_ignore_ascii_case(name))
                            .map(|h| h.value.to_string())
                    };
                    let mut body = String::new();
                    let (authorization, user_agent) =
                        (header("Authorization"), header("User-Agent"));
                    request
                        .as_reader()
                        .read_to_string(&mut body)
                        .expect("a body");
                    let path = request.url().to_string();
                    log.lock().unwrap().push(Seen {
                        path: path.clone(),
                        body,
                        authorization,
                        user_agent,
                    });
                    let at = replies.iter().position(|(p, _, _)| *p == path);
                    let (status, reply) = match at {
                        Some(i) => {
                            let (_, status, reply) = replies.remove(i);
                            (status, reply)
                        }
                        None => (500, json!({ "error": "unexpected request" })),
                    };
                    let response = tiny_http::Response::from_string(reply.to_string())
                        .with_status_code(status);
                    let _ = request.respond(response);
                }
            });
            Self { url, seen }
        }

        fn auth(&self, store: Memory, opened: Arc<Mutex<Vec<String>>>) -> GitHubAuth {
            GitHubAuth::with_endpoints(
                Some("client-1".into()),
                &self.url,
                &self.url,
                Box::new(store),
                Box::new(move |url| opened.lock().unwrap().push(url.to_string())),
            )
        }
    }

    fn device_code() -> (&'static str, u16, Value) {
        (
            "/login/device/code",
            200,
            json!({ "device_code": "dev-1", "user_code": "ABCD-1234",
                    "verification_uri": "https://github.com/login/device",
                    "expires_in": 900, "interval": 5 }),
        )
    }

    fn token(reply: Value) -> (&'static str, u16, Value) {
        ("/login/oauth/access_token", 200, reply)
    }

    fn user(status: u16) -> (&'static str, u16, Value) {
        (
            "/user",
            status,
            json!({ "login": "octo", "name": "Octo Cat", "avatar_url": "https://a/octo.png" }),
        )
    }

    #[test]
    fn a_sign_in_runs_from_code_to_stored_token() {
        let github = FakeGitHub::start(vec![
            device_code(),
            token(json!({ "error": "authorization_pending" })),
            token(json!({ "error": "slow_down", "interval": 10 })),
            token(json!({ "access_token": "tok-1", "token_type": "bearer", "scope": "repo" })),
            user(200),
        ]);
        let store = Memory::default();
        let opened = Arc::new(Mutex::new(Vec::new()));
        let auth = github.auth(store.clone(), Arc::clone(&opened));

        let started = auth.start().expect("started");
        assert_eq!(started.user_code, "ABCD-1234");
        assert_eq!(started.interval, 5);
        assert!(opened.lock().unwrap().is_empty(), "the code shows first");
        auth.open_page().expect("a sign-in is pending");
        assert_eq!(
            *opened.lock().unwrap(),
            vec!["https://github.com/login/device".to_string()]
        );

        assert_eq!(auth.poll().unwrap(), PollOutcome::Pending { interval: 5 });
        assert_eq!(auth.poll().unwrap(), PollOutcome::Pending { interval: 10 });
        let PollOutcome::Done { profile } = auth.poll().expect("approved") else {
            panic!("the sign-in finishes");
        };
        assert_eq!(
            (profile.login.as_str(), profile.name.as_str()),
            ("octo", "Octo Cat")
        );
        assert_eq!(store.load().as_deref(), Some("tok-1"), "the token is kept");
        assert!(auth.poll().is_err(), "nothing is pending once done");

        let seen = github.seen.lock().unwrap().clone();
        assert!(seen[0].body.contains("client_id=client-1") && seen[0].body.contains("scope=repo"));
        assert!(seen[1].body.contains("device_code=dev-1"));
        assert!(seen[1]
            .body
            .contains("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Adevice_code"));
        let profile_request = seen
            .iter()
            .find(|s| s.path == "/user")
            .expect("profile read");
        assert_eq!(
            profile_request.authorization.as_deref(),
            Some("Bearer tok-1")
        );
        assert_eq!(profile_request.user_agent.as_deref(), Some(USER_AGENT));
    }

    #[test]
    fn a_declined_or_expired_code_ends_the_sign_in() {
        for (error, outcome) in [
            ("access_denied", PollOutcome::Denied),
            ("expired_token", PollOutcome::Expired),
        ] {
            let github = FakeGitHub::start(vec![device_code(), token(json!({ "error": error }))]);
            let store = Memory::default();
            let auth = github.auth(store.clone(), Arc::default());
            auth.start().expect("started");
            assert_eq!(auth.poll().unwrap(), outcome);
            assert!(auth.poll().is_err(), "{error} clears the sign-in");
            assert!(store.load().is_none());
        }
    }

    #[test]
    fn github_refusals_read_as_messages() {
        let github = FakeGitHub::start(vec![(
            "/login/device/code",
            404,
            json!({ "error": "Not Found" }),
        )]);
        let auth = github.auth(Memory::default(), Arc::default());
        assert!(auth.start().unwrap_err().contains("client ID"));

        let github = FakeGitHub::start(vec![(
            "/login/device/code",
            200,
            json!({ "error": "device_flow_disabled" }),
        )]);
        let auth = github.auth(Memory::default(), Arc::default());
        assert!(auth.start().unwrap_err().contains("Enable Device Flow"));

        let unconfigured = GitHubAuth::with_endpoints(
            None,
            &github.url,
            &github.url,
            Box::new(Memory::default()),
            Box::new(|_| {}),
        );
        assert!(unconfigured
            .start()
            .unwrap_err()
            .contains("SIGMA_GITHUB_CLIENT_ID"));
    }

    #[test]
    fn a_stored_token_restores_the_session_until_github_refuses_it() {
        let github = FakeGitHub::start(vec![user(200), user(401)]);
        let store = Memory::default();
        let auth = github.auth(store.clone(), Arc::default());
        assert_eq!(auth.me().unwrap(), None, "signed out without a token");
        store.save("tok-2").unwrap();
        assert_eq!(auth.me().unwrap().expect("restored").login, "octo");
        assert_eq!(auth.me().unwrap(), None, "a refused token signs out");
        assert!(store.load().is_none(), "and is forgotten");
    }

    #[test]
    fn a_personal_token_is_checked_before_it_is_kept() {
        let github = FakeGitHub::start(vec![user(401), user(200)]);
        let store = Memory::default();
        let auth = github.auth(store.clone(), Arc::default());
        assert!(auth.save("  ").is_err());
        assert!(auth.save("bad").unwrap_err().contains("did not accept"));
        assert!(store.load().is_none());
        assert_eq!(auth.save(" good ").unwrap().token, "good");
        assert_eq!(store.load().as_deref(), Some("good"));
        auth.logout().unwrap();
        assert!(store.load().is_none());
    }

    #[test]
    fn calls_dispatch_by_method() {
        let github = FakeGitHub::start(vec![]);
        let auth = github.auth(Memory::default(), Arc::default());
        assert_eq!(auth.call(&json!({ "method": "me" })).unwrap(), Value::Null);
        assert!(
            auth.call(&json!({ "method": "open" })).is_err(),
            "no device page to open"
        );
        assert!(auth.call(&json!({ "method": "nope" })).is_err());
    }

    /// Against the real github.com. Without `SIGMA_GITHUB_CLIENT_ID`, checks
    /// that an unknown client id reads as such; with it, runs a whole sign-in:
    /// enter the printed code at github.com/login/device to finish.
    /// `cargo test live_device_flow -- --ignored --nocapture`
    #[test]
    #[ignore = "talks to github.com"]
    fn live_device_flow() {
        let store = Memory::default();
        let Some(client_id) = std::env::var("SIGMA_GITHUB_CLIENT_ID").ok() else {
            let auth = GitHubAuth::with_endpoints(
                Some("Iv1.0000000000000000".into()),
                "https://github.com",
                "https://api.github.com",
                Box::new(store),
                Box::new(|_| {}),
            );
            let message = auth.start().expect_err("an unknown client id");
            println!("unknown client id -> {message}");
            assert!(message.contains("client ID"));
            return;
        };
        let auth = GitHubAuth::with_endpoints(
            Some(client_id),
            "https://github.com",
            "https://api.github.com",
            Box::new(store.clone()),
            Box::new(|url| println!("open {url}")),
        );
        let started = auth.start().expect("started");
        println!(
            "enter {} at {}",
            started.user_code, started.verification_uri
        );
        let mut interval = started.interval;
        loop {
            std::thread::sleep(Duration::from_secs(interval));
            match auth.poll().expect("polled") {
                PollOutcome::Pending { interval: next } => interval = next,
                PollOutcome::Done { profile } => {
                    println!("signed in as {}", profile.login);
                    assert_eq!(auth.me().unwrap().expect("restored").login, profile.login);
                    return;
                }
                other => panic!("sign-in ended: {other:?}"),
            }
        }
    }

    #[test]
    fn the_file_store_round_trips() {
        let path = std::env::temp_dir()
            .join(format!("sigmakee-token-{}", std::process::id()))
            .join("github-token");
        let store = FileStore(path.clone());
        assert!(store.load().is_none());
        store.save("tok-3").unwrap();
        assert_eq!(store.load().as_deref(), Some("tok-3"));
        store.clear().unwrap();
        store.clear().expect("clearing twice is fine");
        assert!(store.load().is_none());
        let _ = std::fs::remove_dir_all(path.parent().unwrap());
    }
}

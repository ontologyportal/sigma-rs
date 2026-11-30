//! The hosted site's API for the native apps, whose pages have no server of
//! their own: the page hands a request here and the app makes it to the
//! site, as the site's own page would.
//!
//! The site refuses cross-origin requests (its CSRF guard), which a webview
//! page is; a request from the app is not a browser's, so it carries the
//! site's own origin. Only the paths in [`PATHS`] are relayed.

use std::time::Duration;

use serde::Serialize;
use serde_json::Value;

/// The hosted site, overridable with `SIGMA_SITE_URL` at run time.
const SITE: &str = "https://sigmakee.dev";
/// The site API paths a page may reach through the app.
const PATHS: &[&str] = &["/api/explain", "/api/define"];
const USER_AGENT: &str = "sigmakee-desktop";

/// The site's answer, for the page to read as a `Response`.
#[derive(Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SiteReply {
    pub status: u16,
    pub body: String,
    pub retry_after: Option<String>,
}

/// The relay to the hosted site.
pub struct Site {
    origin: String,
    agent: ureq::Agent,
}

impl Default for Site {
    fn default() -> Self {
        let origin = std::env::var("SIGMA_SITE_URL").unwrap_or_else(|_| SITE.into());
        Self::with_origin(&origin)
    }
}

impl Site {
    /// A relay to the site at `origin` (a test double, a preview deploy).
    pub fn with_origin(origin: &str) -> Self {
        let agent = ureq::Agent::config_builder()
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(90)))
            .build()
            .into();
        Self {
            origin: origin.trim_end_matches('/').to_string(),
            agent,
        }
    }

    /// Answer one request from the UI: `{ path, body?, token? }`, a GET
    /// without a body and a JSON POST with one, `token` as a bearer token.
    pub fn call(&self, request: &Value) -> Result<Value, String> {
        let path = request["path"].as_str().unwrap_or_default();
        if !PATHS.contains(&path) {
            return Err(format!("the app does not relay {path:?}"));
        }
        let url = format!("{}{path}", self.origin);
        let token = request["token"].as_str().filter(|t| !t.is_empty());
        let bearer = token.map(|t| format!("Bearer {t}"));
        let sent = match request["body"].as_str() {
            Some(body) => {
                let mut post = self
                    .agent
                    .post(&url)
                    .header("Origin", &self.origin)
                    .header("Accept", "application/json")
                    .header("Content-Type", "application/json")
                    .header("User-Agent", USER_AGENT);
                if let Some(bearer) = &bearer {
                    post = post.header("Authorization", bearer);
                }
                post.send(body)
            }
            None => {
                let mut get = self
                    .agent
                    .get(&url)
                    .header("Origin", &self.origin)
                    .header("Accept", "application/json")
                    .header("User-Agent", USER_AGENT);
                if let Some(bearer) = &bearer {
                    get = get.header("Authorization", bearer);
                }
                get.call()
            }
        };
        let mut response = sent.map_err(|e| format!("Could not reach {}: {e}", self.origin))?;
        let retry_after = response
            .headers()
            .get("Retry-After")
            .and_then(|v| v.to_str().ok())
            .map(str::to_string);
        let reply = SiteReply {
            status: response.status().as_u16(),
            body: response
                .body_mut()
                .read_to_string()
                .map_err(|e| format!("Unexpected answer from {}: {e}", self.origin))?,
            retry_after,
        };
        serde_json::to_value(reply).map_err(|e| e.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::{Arc, Mutex};

    /// What the stand-in site received: method, path, origin, authorization, body.
    type Seen = (String, String, Option<String>, Option<String>, String);

    /// A stand-in site answering every request with `status` and `reply`.
    fn fake_site(status: u16, reply: &'static str) -> (String, Arc<Mutex<Vec<Seen>>>) {
        let server = tiny_http::Server::http("127.0.0.1:0").expect("a local port");
        let url = format!("http://{}", server.server_addr().to_ip().expect("an IP"));
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        std::thread::spawn(move || {
            for mut request in server.incoming_requests() {
                let header = |name: &str| {
                    request
                        .headers()
                        .iter()
                        .find(|h| h.field.to_string().eq_ignore_ascii_case(name))
                        .map(|h| h.value.to_string())
                };
                let (origin, authorization) = (header("Origin"), header("Authorization"));
                let mut body = String::new();
                request
                    .as_reader()
                    .read_to_string(&mut body)
                    .expect("a body");
                log.lock().unwrap().push((
                    request.method().to_string(),
                    request.url().to_string(),
                    origin,
                    authorization,
                    body,
                ));
                let retry: tiny_http::Header = "Retry-After: 30".parse().expect("a header");
                let response = tiny_http::Response::from_string(reply)
                    .with_status_code(status)
                    .with_header(retry);
                let _ = request.respond(response);
            }
        });
        (url, seen)
    }

    #[test]
    fn a_post_carries_the_site_origin_and_the_token() {
        let (url, seen) = fake_site(200, r#"{"text":"because"}"#);
        let site = Site::with_origin(&url);
        let reply = site
            .call(&json!({ "path": "/api/explain", "body": "{\"a\":1}", "token": "t1" }))
            .unwrap();
        assert_eq!(reply["status"], 200);
        assert_eq!(reply["body"], r#"{"text":"because"}"#);
        assert_eq!(reply["retryAfter"], "30");
        let seen = seen.lock().unwrap();
        assert_eq!(
            seen[0],
            (
                "POST".into(),
                "/api/explain".into(),
                Some(url.clone()),
                Some("Bearer t1".into()),
                "{\"a\":1}".into()
            )
        );
    }

    #[test]
    fn a_get_passes_error_statuses_through() {
        let (url, seen) = fake_site(503, r#"{"enabled":false}"#);
        let reply = Site::with_origin(&url)
            .call(&json!({ "path": "/api/explain" }))
            .unwrap();
        assert_eq!(reply["status"], 503);
        let seen = seen.lock().unwrap();
        assert_eq!(seen[0].0, "GET");
        assert_eq!(seen[0].3, None);
    }

    #[test]
    fn only_listed_paths_are_relayed() {
        let site = Site::with_origin("http://127.0.0.1:9");
        for path in ["/api/me", "/api/explain/../me", ""] {
            assert!(site.call(&json!({ "path": path })).is_err(), "{path}");
        }
    }
}

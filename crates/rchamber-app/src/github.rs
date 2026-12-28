//! GitHub pull-request integration, credential helper protocol and token
//! storage.
//!
//! The token is stored only in the OS keychain through `rchamber-trust` and is
//! never written to logs, audit records or error messages. All HTTP calls go
//! through [`HttpTransport`], which lets tests exercise the API with recorded
//! fixtures without touching the network.

use std::collections::{BTreeMap, HashMap, VecDeque};
use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;
use std::time::Duration;

use rchamber_trust::SecretStore;
use serde_json::{Value, json};

use crate::attachments::MAX_CONTEXT_BYTES;

pub const GITHUB_TOKEN_ACCOUNT: &str = "git:github-pat";
pub const GITHUB_API_BASE: &str = "https://api.github.com";
pub const DEFAULT_API_TIMEOUT: Duration = Duration::from_secs(20);

pub fn now_ms() -> i64 {
    crate::state::now_ms() as i64
}

/// Replaces every occurrence of `token` with `***`. Used on any text that may
/// originate from an HTTP transport or error before it reaches logs or the UI.
pub fn redact_token(text: &str, token: &str) -> String {
    let token = token.trim();
    if token.is_empty() {
        return text.to_string();
    }
    text.replace(token, "***")
}

pub fn validate_token(token: &str) -> Result<String, String> {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return Err("Enter a GitHub token.".into());
    }
    if trimmed.len() > 512
        || trimmed.chars().any(char::is_control)
        || trimmed.contains(char::is_whitespace)
    {
        return Err("That GitHub token does not look valid.".into());
    }
    Ok(trimmed.to_string())
}

pub fn store_pat(store: &dyn SecretStore, token: &str) -> Result<(), String> {
    let token = validate_token(token)?;
    store
        .set(GITHUB_TOKEN_ACCOUNT, &token)
        .map_err(|error| redact_token(&format!("Could not save the GitHub token: {error}"), &token))
}

pub fn load_pat(store: &dyn SecretStore) -> Result<Option<String>, String> {
    let value = store
        .get(GITHUB_TOKEN_ACCOUNT)
        .map_err(|error| redact_token(&format!("Could not read the GitHub token: {error}"), ""))?;
    Ok(value
        .map(|token| token.trim().to_string())
        .filter(|token| !token.is_empty()))
}

pub fn delete_pat(store: &dyn SecretStore) -> Result<bool, String> {
    store
        .delete(GITHUB_TOKEN_ACCOUNT)
        .map_err(|error| format!("Could not remove the GitHub token: {error}"))
}

// ---------------------------------------------------------------------------
// Credential helper protocol
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CredentialAction {
    Get,
    Store,
    Erase,
}

impl CredentialAction {
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "get" => Some(Self::Get),
            "store" => Some(Self::Store),
            "erase" => Some(Self::Erase),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Get => "get",
            Self::Store => "store",
            Self::Erase => "erase",
        }
    }
}

/// Parses the `key=value` lines Git sends to a credential helper. Lines
/// without `=` and blank values are ignored.
pub fn parse_credential_input(input: &str) -> BTreeMap<String, String> {
    let mut map = BTreeMap::new();
    for line in input.lines() {
        let line = line.trim_end_matches(['\r', '\n']);
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty() || value.is_empty() {
            continue;
        }
        map.insert(key.to_string(), value.to_string());
    }
    map
}

fn credential_is_github(input: &BTreeMap<String, String>) -> bool {
    let protocol = input.get("protocol").map(String::as_str);
    let host = input.get("host").map(String::as_str);
    if let (Some(protocol), Some(host)) = (protocol, host) {
        return protocol.eq_ignore_ascii_case("https") && host.eq_ignore_ascii_case("github.com");
    }
    if let Some(url) = input.get("url")
        && let Ok(parsed) = url::Url::parse(url)
    {
        return parsed.scheme().eq_ignore_ascii_case("https")
            && parsed
                .host_str()
                .is_some_and(|host| host.eq_ignore_ascii_case("github.com"));
    }
    false
}

/// Runs one credential-helper action. Returns `(exit_code, stdout, stderr)`.
/// The token is only ever written to stdout for a `get` request targeting
/// `https://github.com`; errors are redacted.
pub fn run_credential_helper(
    args: &[String],
    input: &str,
    store: &dyn SecretStore,
) -> (i32, String, String) {
    let Some(action) = args
        .first()
        .and_then(|value| CredentialAction::parse(value))
    else {
        return (
            2,
            String::new(),
            format!(
                "usage: rchamber credential-helper <{}|{}|{}>",
                "get", "store", "erase"
            ),
        );
    };
    let fields = parse_credential_input(input);
    let secret_present = fields
        .get("password")
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty());
    let sanitize = |message: String| -> String {
        match secret_present.as_deref() {
            Some(secret) => redact_token(&message, secret),
            None => message,
        }
    };
    match action {
        CredentialAction::Get => {
            if !credential_is_github(&fields) {
                return (0, String::new(), String::new());
            }
            match load_pat(store) {
                Ok(Some(token)) => (
                    0,
                    format!("username=x-access-token\npassword={token}\n"),
                    String::new(),
                ),
                Ok(None) => (0, String::new(), String::new()),
                Err(error) => (1, String::new(), sanitize(error)),
            }
        }
        CredentialAction::Store => {
            if !credential_is_github(&fields) {
                return (0, String::new(), String::new());
            }
            let Some(token) = secret_present.clone() else {
                return (
                    1,
                    String::new(),
                    "The credential helper received no password.".into(),
                );
            };
            match store_pat(store, &token) {
                Ok(()) => (0, String::new(), String::new()),
                Err(error) => (1, String::new(), sanitize(error)),
            }
        }
        CredentialAction::Erase => match delete_pat(store) {
            Ok(_) => (0, String::new(), String::new()),
            Err(error) => (1, String::new(), sanitize(error)),
        },
    }
}

// ---------------------------------------------------------------------------
// Remote URL parsing
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubRepo {
    pub owner: String,
    pub name: String,
}

impl GitHubRepo {
    pub fn full_name(&self) -> String {
        format!("{}/{}", self.owner, self.name)
    }
}

fn valid_repo_segment(value: &str) -> bool {
    !value.is_empty()
        && value.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '-' | '_' | '.')
        })
        && value != "."
        && value != ".."
}

/// Recognises HTTPS and SSH GitHub remote URLs (`https://github.com/o/r.git`,
/// `git@github.com:o/r.git`, `ssh://git@github.com/o/r.git`).
pub fn parse_github_remote(url: &str) -> Option<GitHubRepo> {
    let url = url.trim();
    let rest = if let Some(rest) = url.strip_prefix("https://") {
        let (host, path) = rest.split_once('/')?;
        if !host.eq_ignore_ascii_case("github.com") && !host.eq_ignore_ascii_case("www.github.com")
        {
            return None;
        }
        path
    } else if let Some(rest) = url.strip_prefix("ssh://") {
        let (authority, path) = rest.split_once('/')?;
        let host = authority
            .rsplit_once('@')
            .map(|(_, host)| host)
            .unwrap_or(authority);
        let host = host.split(':').next().unwrap_or(host);
        if !host.eq_ignore_ascii_case("github.com") {
            return None;
        }
        path
    } else {
        url.strip_prefix("git@github.com:")?
    };
    let rest = rest.trim_start_matches('/');
    let rest = rest.split(['?', '#']).next().unwrap_or(rest);
    let (owner, name) = rest.split_once('/')?;
    let name = name.strip_suffix(".git").unwrap_or(name);
    if name.contains('/') || !valid_repo_segment(owner) || !valid_repo_segment(name) {
        return None;
    }
    Some(GitHubRepo {
        owner: owner.to_string(),
        name: name.to_string(),
    })
}

// ---------------------------------------------------------------------------
// HTTP abstraction
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HttpRequest {
    pub method: String,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct HttpResponse {
    pub status: u16,
    pub headers: HashMap<String, String>,
    pub body: String,
}

pub trait HttpTransport: Send + Sync {
    fn send<'a>(
        &'a self,
        request: HttpRequest,
    ) -> Pin<Box<dyn Future<Output = Result<HttpResponse, String>> + Send + 'a>>;
}

#[derive(Clone)]
pub struct ReqwestTransport {
    client: reqwest::Client,
}

impl Default for ReqwestTransport {
    fn default() -> Self {
        Self::new()
    }
}

impl ReqwestTransport {
    pub fn new() -> Self {
        let client = reqwest::Client::builder()
            .timeout(DEFAULT_API_TIMEOUT)
            .user_agent("RustChamber")
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { client }
    }
}

impl HttpTransport for ReqwestTransport {
    fn send<'a>(
        &'a self,
        request: HttpRequest,
    ) -> Pin<Box<dyn Future<Output = Result<HttpResponse, String>> + Send + 'a>> {
        Box::pin(async move {
            let method = reqwest::Method::from_bytes(request.method.as_bytes())
                .map_err(|error| error.to_string())?;
            let mut builder = self.client.request(method, &request.url);
            for (name, value) in &request.headers {
                builder = builder.header(name, value);
            }
            if let Some(body) = request.body {
                builder = builder.body(body);
            }
            let response = builder.send().await.map_err(|error| error.to_string())?;
            let status = response.status().as_u16();
            let mut headers = HashMap::new();
            for (name, value) in response.headers() {
                if let Ok(text) = value.to_str() {
                    headers.insert(name.as_str().to_ascii_lowercase(), text.to_string());
                }
            }
            let body = response.text().await.map_err(|error| error.to_string())?;
            Ok(HttpResponse {
                status,
                headers,
                body,
            })
        })
    }
}

/// Deterministic in-memory transport for tests. Each queued response is
/// returned in order, and every request is recorded for assertions.
pub struct MockTransport {
    responses: Mutex<VecDeque<Result<HttpResponse, String>>>,
    pub requests: Mutex<Vec<HttpRequest>>,
}

impl MockTransport {
    pub fn new(responses: Vec<Result<HttpResponse, String>>) -> Self {
        Self {
            responses: Mutex::new(responses.into()),
            requests: Mutex::new(Vec::new()),
        }
    }

    pub fn json(status: u16, body: Value) -> Result<HttpResponse, String> {
        Ok(HttpResponse {
            status,
            headers: HashMap::new(),
            body: body.to_string(),
        })
    }

    pub fn response(
        status: u16,
        headers: &[(&str, &str)],
        body: Value,
    ) -> Result<HttpResponse, String> {
        Ok(HttpResponse {
            status,
            headers: headers
                .iter()
                .map(|(key, value)| (key.to_ascii_lowercase(), value.to_string()))
                .collect(),
            body: body.to_string(),
        })
    }

    pub fn requests(&self) -> Vec<HttpRequest> {
        self.requests
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .clone()
    }
}

impl HttpTransport for MockTransport {
    fn send<'a>(
        &'a self,
        request: HttpRequest,
    ) -> Pin<Box<dyn Future<Output = Result<HttpResponse, String>> + Send + 'a>> {
        self.requests
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .push(request.clone());
        let response = self
            .responses
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .pop_front()
            .unwrap_or_else(|| Err("mock transport has no queued response".into()));
        Box::pin(async move { response })
    }
}

// ---------------------------------------------------------------------------
// API models and parsers
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GitHubError {
    pub message: String,
    pub status: Option<u16>,
    pub rate_limited: bool,
}

impl std::fmt::Display for GitHubError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl GitHubError {
    fn api(status: u16, message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            status: Some(status),
            rate_limited: false,
        }
    }

    fn network(message: String) -> Self {
        Self {
            message: format!("Could not reach GitHub: {message}"),
            status: None,
            rate_limited: false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CheckFailure {
    pub name: String,
    pub url: Option<String>,
    pub summary: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ChecksSummary {
    pub total: usize,
    pub passed: usize,
    pub failed: usize,
    pub pending: usize,
    pub failed_checks: Vec<CheckFailure>,
}

impl ChecksSummary {
    pub fn label(&self) -> String {
        if self.total == 0 {
            return "No checks reported".into();
        }
        if self.failed > 0 {
            format!("{} of {} checks failed", self.failed, self.total)
        } else if self.pending > 0 {
            format!("{} checks running", self.pending)
        } else {
            format!("{} of {} checks passed", self.passed, self.total)
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewComment {
    pub author: String,
    pub path: String,
    pub line: Option<u32>,
    pub body: String,
    pub url: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PullStatus {
    pub repo: GitHubRepo,
    pub number: u64,
    pub title: String,
    pub url: String,
    /// `open`, `closed` or `merged`.
    pub state: String,
    pub draft: bool,
    pub mergeable: Option<bool>,
    pub mergeable_state: Option<String>,
    pub head_ref: String,
    pub base_ref: String,
    pub head_sha: String,
    pub checks: ChecksSummary,
    pub review_comments: Vec<ReviewComment>,
    pub fetched_at_ms: i64,
}

impl PullStatus {
    pub fn state_label(&self) -> &'static str {
        if self.state == "merged" {
            "Merged"
        } else if self.draft && self.state == "open" {
            "Draft"
        } else if self.state == "open" {
            "Open"
        } else {
            "Closed"
        }
    }

    pub fn mergeable_label(&self) -> &'static str {
        if self.state != "open" {
            return "—";
        }
        match self.mergeable {
            Some(true) => "Mergeable",
            Some(false) => "Conflicts",
            None => match self.mergeable_state.as_deref() {
                Some("dirty") => "Conflicts",
                Some("unknown") | None => "Unknown",
                Some("blocked") => "Blocked",
                Some("unstable") => "Unstable",
                Some("clean") => "Mergeable",
                _ => "Checking",
            },
        }
    }
}

fn truncate_chars(value: &str, limit: usize) -> String {
    if value.chars().count() <= limit {
        return value.to_string();
    }
    let mut short: String = value.chars().take(limit.saturating_sub(1)).collect();
    short.push('…');
    short
}

fn truncate_bytes(text: &mut String, limit: usize) {
    if text.len() <= limit {
        return;
    }
    let mut boundary = limit;
    while boundary > 0 && !text.is_char_boundary(boundary) {
        boundary -= 1;
    }
    text.truncate(boundary);
}

pub fn parse_check_runs(value: &Value) -> ChecksSummary {
    let mut summary = ChecksSummary::default();
    let Some(runs) = value.get("check_runs").and_then(|runs| runs.as_array()) else {
        return summary;
    };
    for run in runs {
        summary.total += 1;
        let name = run
            .get("name")
            .and_then(|value| value.as_str())
            .unwrap_or("check")
            .to_string();
        let status = run
            .get("status")
            .and_then(|value| value.as_str())
            .unwrap_or("");
        let conclusion = run
            .get("conclusion")
            .and_then(|value| value.as_str())
            .unwrap_or("");
        match conclusion {
            "success" => summary.passed += 1,
            "failure" | "timed_out" | "cancelled" | "action_required" | "startup_failure" => {
                summary.failed += 1;
                let output = run.get("output");
                let title = output
                    .and_then(|output| output.get("title"))
                    .and_then(|value| value.as_str())
                    .unwrap_or("");
                let detail = output
                    .and_then(|output| output.get("summary"))
                    .and_then(|value| value.as_str())
                    .unwrap_or("");
                let combined = match (title.trim().is_empty(), detail.trim().is_empty()) {
                    (false, false) => format!("{} — {}", title.trim(), detail.trim()),
                    (false, true) => title.trim().to_string(),
                    (true, false) => detail.trim().to_string(),
                    (true, true) => String::new(),
                };
                summary.failed_checks.push(CheckFailure {
                    name: truncate_chars(&name, 120),
                    url: run
                        .get("html_url")
                        .and_then(|value| value.as_str())
                        .map(str::to_string),
                    summary: truncate_chars(&combined, 400),
                });
            }
            "neutral" | "skipped" => {}
            _ => {
                if status != "completed" || conclusion.is_empty() {
                    summary.pending += 1;
                }
            }
        }
    }
    summary
}

pub fn parse_review_comments(value: &Value) -> Vec<ReviewComment> {
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    let mut comments = Vec::new();
    for item in items {
        if comments.len() >= 100 {
            break;
        }
        let author = item
            .get("user")
            .and_then(|user| user.get("login"))
            .and_then(|value| value.as_str())
            .unwrap_or("reviewer")
            .to_string();
        let path = item
            .get("path")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .to_string();
        let body = item
            .get("body")
            .and_then(|value| value.as_str())
            .unwrap_or("")
            .trim()
            .to_string();
        if body.is_empty() {
            continue;
        }
        let line = item
            .get("line")
            .or_else(|| item.get("original_line"))
            .and_then(|value| value.as_u64())
            .and_then(|value| u32::try_from(value).ok());
        comments.push(ReviewComment {
            author,
            path,
            line,
            body: truncate_chars(&body, 2000),
            url: item
                .get("html_url")
                .and_then(|value| value.as_str())
                .map(str::to_string),
        });
    }
    comments
}

pub fn parse_pull_status(
    repo: &GitHubRepo,
    pull: &Value,
    checks: Option<&Value>,
    comments: Option<&Value>,
    fetched_at_ms: i64,
) -> Result<PullStatus, String> {
    let number = pull
        .get("number")
        .and_then(|value| value.as_u64())
        .ok_or_else(|| "The pull request response did not include a number.".to_string())?;
    let title = pull
        .get("title")
        .and_then(|value| value.as_str())
        .unwrap_or("")
        .to_string();
    let url = pull
        .get("html_url")
        .and_then(|value| value.as_str())
        .unwrap_or("")
        .to_string();
    let raw_state = pull
        .get("state")
        .and_then(|value| value.as_str())
        .unwrap_or("open");
    let merged = pull
        .get("merged_at")
        .map(|value| !value.is_null())
        .unwrap_or(false)
        || pull
            .get("merged")
            .and_then(|value| value.as_bool())
            .unwrap_or(false);
    let state = if merged {
        "merged".to_string()
    } else {
        raw_state.to_string()
    };
    let draft = pull
        .get("draft")
        .and_then(|value| value.as_bool())
        .unwrap_or(false);
    let mergeable = pull.get("mergeable").and_then(|value| value.as_bool());
    let mergeable_state = pull
        .get("mergeable_state")
        .and_then(|value| value.as_str())
        .map(str::to_string);
    let head_ref = pull
        .get("head")
        .and_then(|head| head.get("ref"))
        .and_then(|value| value.as_str())
        .unwrap_or("")
        .to_string();
    let base_ref = pull
        .get("base")
        .and_then(|base| base.get("ref"))
        .and_then(|value| value.as_str())
        .unwrap_or("")
        .to_string();
    let head_sha = pull
        .get("head")
        .and_then(|head| head.get("sha"))
        .and_then(|value| value.as_str())
        .unwrap_or("")
        .to_string();
    Ok(PullStatus {
        repo: repo.clone(),
        number,
        title,
        url,
        state,
        draft,
        mergeable,
        mergeable_state,
        head_ref,
        base_ref,
        head_sha,
        checks: checks.map(parse_check_runs).unwrap_or_default(),
        review_comments: comments.map(parse_review_comments).unwrap_or_default(),
        fetched_at_ms,
    })
}

fn percent_encode(value: &str) -> String {
    url::form_urlencoded::byte_serialize(value.as_bytes()).collect()
}

pub struct GitHubClient<T: HttpTransport> {
    transport: T,
    base: String,
    token: String,
}

impl<T: HttpTransport> GitHubClient<T> {
    pub fn new(transport: T, token: impl Into<String>) -> Self {
        Self::with_base(transport, token, GITHUB_API_BASE)
    }

    pub fn with_base(transport: T, token: impl Into<String>, base: impl Into<String>) -> Self {
        Self {
            transport,
            base: base.into().trim_end_matches('/').to_string(),
            token: token.into(),
        }
    }

    fn request(&self, method: &str, path: &str, accept: &str, body: Option<Value>) -> HttpRequest {
        let mut headers = vec![
            (
                "Authorization".to_string(),
                format!("Bearer {}", self.token),
            ),
            ("Accept".to_string(), accept.to_string()),
            ("X-GitHub-Api-Version".to_string(), "2022-11-28".to_string()),
            ("User-Agent".to_string(), "RustChamber".to_string()),
        ];
        if body.is_some() {
            headers.push(("Content-Type".to_string(), "application/json".to_string()));
        }
        HttpRequest {
            method: method.to_string(),
            url: format!("{}{}", self.base, path),
            headers,
            body: body.map(|value| value.to_string()),
        }
    }

    fn error_from_response(&self, response: &HttpResponse) -> GitHubError {
        let status = response.status;
        let body_text = redact_token(&response.body, &self.token);
        let parsed: Option<Value> = serde_json::from_str(&response.body).ok();
        let api_message = parsed
            .as_ref()
            .and_then(|value| value.get("message"))
            .and_then(|value| value.as_str())
            .map(|value| redact_token(value, &self.token));
        if status == 401 {
            return GitHubError::api(
                401,
                "GitHub rejected the token (401). Check that it is valid and has repository access.",
            );
        }
        let remaining = response
            .headers
            .get("x-ratelimit-remaining")
            .map(String::as_str);
        let rate_limited = status == 429
            || (matches!(status, 403 | 429)
                && (remaining == Some("0")
                    || api_message.as_deref().is_some_and(|message| {
                        message.to_ascii_lowercase().contains("rate limit")
                    })
                    || body_text.to_ascii_lowercase().contains("rate limit")));
        if rate_limited {
            let reset = response
                .headers
                .get("x-ratelimit-reset")
                .and_then(|value| value.parse::<i64>().ok());
            let message = match reset {
                Some(reset) => {
                    let when = chrono::DateTime::from_timestamp(reset, 0)
                        .map(|time| time.format("%H:%M UTC").to_string())
                        .unwrap_or_else(|| format!("Unix time {reset}"));
                    format!("GitHub rate limit reached. Try again after {when}.")
                }
                None => "GitHub rate limit reached. Try again later.".to_string(),
            };
            return GitHubError {
                message,
                status: Some(status),
                rate_limited: true,
            };
        }
        if status == 404 {
            let message = match api_message {
                Some(message) if !message.trim().is_empty() => {
                    format!("GitHub returned 404: {}", message.trim())
                }
                _ => "GitHub returned 404. The repository may be missing or the token may lack access.".into(),
            };
            return GitHubError::api(404, message);
        }
        if status == 422 {
            let message = match api_message {
                Some(message) if !message.trim().is_empty() => format!("GitHub could not create the pull request: {}", message.trim()),
                _ => "GitHub could not create the pull request (422). Check the branch names and that a pull request does not already exist.".into(),
            };
            return GitHubError::api(422, message);
        }
        if status >= 400 {
            let message = match api_message {
                Some(message) if !message.trim().is_empty() => {
                    format!("GitHub returned {status}: {}", message.trim())
                }
                _ => format!("GitHub returned {status}."),
            };
            return GitHubError::api(status, truncate_chars(&message, 600));
        }
        GitHubError {
            message: format!("GitHub returned an unexpected status {status}."),
            status: Some(status),
            rate_limited: false,
        }
    }

    async fn send(
        &self,
        method: &str,
        path: &str,
        accept: &str,
        body: Option<Value>,
    ) -> Result<Value, GitHubError> {
        let request = self.request(method, path, accept, body);
        let response = self
            .transport
            .send(request)
            .await
            .map_err(|error| GitHubError::network(redact_token(&error, &self.token)))?;
        if response.status >= 400 {
            return Err(self.error_from_response(&response));
        }
        if response.body.trim().is_empty() {
            return Ok(Value::Null);
        }
        serde_json::from_str(&response.body).map_err(|_| GitHubError {
            message: "GitHub sent a response that could not be read.".into(),
            status: Some(response.status),
            rate_limited: false,
        })
    }

    /// Verifies the token by reading the authenticated user.
    pub async fn test_connection(&self) -> Result<String, GitHubError> {
        let value = self
            .send("GET", "/user", "application/vnd.github+json", None)
            .await?;
        let login = value
            .get("login")
            .and_then(|value| value.as_str())
            .or_else(|| value.get("name").and_then(|value| value.as_str()))
            .unwrap_or("GitHub user");
        Ok(login.to_string())
    }

    /// Finds the pull request whose head branch is `branch`, then loads its
    /// check runs and review comments.
    pub async fn pull_for_branch(
        &self,
        repo: &GitHubRepo,
        branch: &str,
    ) -> Result<Option<PullStatus>, GitHubError> {
        let owner = percent_encode(&repo.owner);
        let name = percent_encode(&repo.name);
        let query = format!(
            "/repos/{owner}/{name}/pulls?state=all&head={}:{}&per_page=20",
            percent_encode(&repo.owner),
            percent_encode(branch)
        );
        let list = self
            .send("GET", &query, "application/vnd.github+json", None)
            .await?;
        let Some(items) = list.as_array() else {
            return Ok(None);
        };
        let matching: Vec<&Value> = items
            .iter()
            .filter(|item| {
                item.get("head")
                    .and_then(|head| head.get("ref"))
                    .and_then(|value| value.as_str())
                    == Some(branch)
            })
            .collect();
        let chosen = matching
            .iter()
            .find(|item| {
                item.get("state").and_then(|value| value.as_str()) == Some("open")
                    && item.get("merged_at").is_none_or(|value| value.is_null())
            })
            .or_else(|| matching.first())
            .copied();
        let Some(pull) = chosen else {
            return Ok(None);
        };
        let number = pull
            .get("number")
            .and_then(|value| value.as_u64())
            .unwrap_or(0);
        let head_sha = pull
            .get("head")
            .and_then(|head| head.get("sha"))
            .and_then(|value| value.as_str())
            .unwrap_or("");
        let checks = if head_sha.is_empty() {
            None
        } else {
            let path = format!(
                "/repos/{owner}/{name}/commits/{}/check-runs?per_page=50",
                percent_encode(head_sha)
            );
            self.send("GET", &path, "application/vnd.github+json", None)
                .await
                .ok()
        };
        let comments = if number == 0 {
            None
        } else {
            let path = format!("/repos/{owner}/{name}/pulls/{number}/comments?per_page=100");
            self.send("GET", &path, "application/vnd.github+json", None)
                .await
                .ok()
        };
        let status = parse_pull_status(repo, pull, checks.as_ref(), comments.as_ref(), now_ms())
            .map_err(|message| GitHubError {
                message,
                status: None,
                rate_limited: false,
            })?;
        Ok(Some(status))
    }

    pub async fn create_pull(
        &self,
        repo: &GitHubRepo,
        request: &CreatePullRequest,
    ) -> Result<PullStatus, GitHubError> {
        let owner = percent_encode(&repo.owner);
        let name = percent_encode(&repo.name);
        let path = format!("/repos/{owner}/{name}/pulls");
        let body = json!({
            "title": request.title.trim(),
            "head": request.head.trim(),
            "base": request.base.trim(),
            "body": request.body,
            "draft": request.draft,
        });
        let value = self
            .send("POST", &path, "application/vnd.github+json", Some(body))
            .await?;
        parse_pull_status(repo, &value, None, None, now_ms()).map_err(|message| GitHubError {
            message,
            status: None,
            rate_limited: false,
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CreatePullRequest {
    pub title: String,
    pub body: String,
    pub head: String,
    pub base: String,
    pub draft: bool,
}

impl CreatePullRequest {
    pub fn validate(&self) -> Result<(), String> {
        if self.title.trim().is_empty() {
            return Err("Enter a pull request title.".into());
        }
        if self.head.trim().is_empty() {
            return Err("The source branch is missing.".into());
        }
        if self.base.trim().is_empty() {
            return Err("Choose a base branch.".into());
        }
        if self.head.trim() == self.base.trim() {
            return Err("The source and base branches are the same.".into());
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Context attachment builders
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextText {
    pub text: String,
    pub name: String,
    pub description: String,
}

/// Builds the "Attach failed checks" context text, bounded to 48 KiB.
/// Returns `None` when the pull request has no failed checks.
pub fn build_failed_checks_context(status: &PullStatus) -> Option<ContextText> {
    if status.checks.failed_checks.is_empty() {
        return None;
    }
    let description = format!(
        "Failed checks · PR #{} · {}",
        status.number,
        status.repo.full_name()
    );
    let mut text = format!(
        "{description}\nBranch: {} → {}\n{}\n",
        status.head_ref,
        status.base_ref,
        status.checks.label()
    );
    for check in &status.checks.failed_checks {
        text.push_str(&format!("\n- {}\n", check.name));
        if !check.summary.is_empty() {
            text.push_str(&format!("  {}\n", check.summary));
        }
        if let Some(url) = check.url.as_deref() {
            text.push_str(&format!("  {url}\n"));
        }
    }
    text = cap_context(
        text,
        MAX_CONTEXT_BYTES,
        "[failed checks truncated to 48 KiB]\n",
    );
    Some(ContextText {
        text,
        name: format!("failed-checks-pr-{}.txt", status.number),
        description,
    })
}

/// Builds the "Attach review comments" context text, bounded to 48 KiB.
/// Returns `None` when there are no review comments.
pub fn build_review_comments_context(status: &PullStatus) -> Option<ContextText> {
    if status.review_comments.is_empty() {
        return None;
    }
    let description = format!(
        "Review comments · PR #{} · {}",
        status.number,
        status.repo.full_name()
    );
    let mut text = format!("{description}\nTitle: {}\n", status.title);
    for comment in &status.review_comments {
        let location = match comment.line {
            Some(line) => format!("{}:{}", comment.path, line),
            None => comment.path.clone(),
        };
        text.push_str(&format!("\n- {} on {}\n", comment.author, location));
        for line in comment.body.lines() {
            text.push_str(&format!("  {line}\n"));
        }
        if let Some(url) = comment.url.as_deref() {
            text.push_str(&format!("  {url}\n"));
        }
    }
    text = cap_context(
        text,
        MAX_CONTEXT_BYTES,
        "[review comments truncated to 48 KiB]\n",
    );
    Some(ContextText {
        text,
        name: format!("review-comments-pr-{}.txt", status.number),
        description,
    })
}

fn cap_context(mut text: String, limit: usize, notice: &str) -> String {
    if text.len() <= limit {
        return text;
    }
    let reserve = notice.len();
    truncate_bytes(&mut text, limit.saturating_sub(reserve));
    text.push_str(notice);
    text
}

#[cfg(test)]
mod tests {
    use super::*;
    use rchamber_trust::MemoryStore;

    fn repo() -> GitHubRepo {
        GitHubRepo {
            owner: "octo".into(),
            name: "hello-world".into(),
        }
    }

    #[test]
    fn credential_helper_stores_reads_and_erases_pat() {
        let store = MemoryStore::new();
        let args = |action: &str| vec![action.to_string()];
        let input = "protocol=https\nhost=github.com\npath=octo/repo.git\n";
        let (code, out, err) = run_credential_helper(
            &args("store"),
            &format!("{input}username=octo\npassword=ghp_secret123456\n"),
            &store,
        );
        assert_eq!((code, out.as_str(), err.as_str()), (0, "", ""));
        assert_eq!(
            load_pat(&store).unwrap().as_deref(),
            Some("ghp_secret123456")
        );

        let (code, out, err) = run_credential_helper(&args("get"), input, &store);
        assert_eq!(code, 0);
        assert_eq!(out, "username=x-access-token\npassword=ghp_secret123456\n");
        assert!(err.is_empty());

        // Other hosts get no credentials.
        let (code, out, _) =
            run_credential_helper(&args("get"), "protocol=https\nhost=example.com\n", &store);
        assert_eq!(code, 0);
        assert!(out.is_empty());

        // URL form is understood too.
        let (_, out, _) = run_credential_helper(
            &args("get"),
            "url=https://github.com/octo/hello-world.git\n",
            &store,
        );
        assert!(out.contains("password=ghp_secret123456"));

        let (code, _, _) = run_credential_helper(&args("erase"), "", &store);
        assert_eq!(code, 0);
        assert!(load_pat(&store).unwrap().is_none());
    }

    struct LeakyStore;
    impl SecretStore for LeakyStore {
        fn backend_label(&self) -> &'static str {
            "leaky"
        }
        fn availability(&self) -> rchamber_trust::Availability {
            rchamber_trust::Availability::Available
        }
        fn get(&self, _account: &str) -> Result<Option<String>, rchamber_trust::SecretError> {
            Ok(None)
        }
        fn set(&self, _account: &str, value: &str) -> Result<(), rchamber_trust::SecretError> {
            Err(rchamber_trust::SecretError::Backend {
                account: GITHUB_TOKEN_ACCOUNT.into(),
                detail: format!("failed while saving {value}"),
            })
        }
        fn delete(&self, _account: &str) -> Result<bool, rchamber_trust::SecretError> {
            Ok(false)
        }
    }

    #[test]
    fn credential_helper_errors_never_include_the_token() {
        let args = vec!["store".to_string()];
        let token = "ghp_super_secret_value";
        let (code, out, err) = run_credential_helper(
            &args,
            &format!("protocol=https\nhost=github.com\npassword={token}\n"),
            &LeakyStore,
        );
        assert_eq!(code, 1);
        assert!(out.is_empty());
        assert!(!err.contains(token), "stderr leaked token: {err}");
        assert!(err.contains("***"));
        let direct = store_pat(&LeakyStore, token).unwrap_err();
        assert!(!direct.contains(token));
    }

    #[test]
    fn parses_github_remote_urls() {
        assert_eq!(
            parse_github_remote("https://github.com/octo/hello-world.git"),
            Some(repo())
        );
        assert_eq!(
            parse_github_remote("git@github.com:octo/hello-world.git"),
            Some(repo())
        );
        assert_eq!(
            parse_github_remote("ssh://git@github.com/octo/hello-world"),
            Some(repo())
        );
        assert_eq!(
            parse_github_remote("https://gitlab.com/octo/hello-world.git"),
            None
        );
        assert_eq!(parse_github_remote("C:/work/repo"), None);
        assert_eq!(parse_github_remote("https://github.com/octo"), None);
    }

    fn fixture_pull() -> Value {
        json!({
            "number": 42,
            "title": "Add journal",
            "html_url": "https://github.com/octo/hello-world/pull/42",
            "state": "open",
            "draft": false,
            "merged_at": null,
            "mergeable": true,
            "mergeable_state": "clean",
            "head": {"ref": "feature/journal", "sha": "abc123"},
            "base": {"ref": "main"}
        })
    }

    fn fixture_checks() -> Value {
        json!({
            "total_count": 3,
            "check_runs": [
                {"name": "build", "status": "completed", "conclusion": "success", "html_url": "https://github.com/checks/1"},
                {"name": "tests", "status": "completed", "conclusion": "failure", "html_url": "https://github.com/checks/2", "output": {"title": "2 tests failed", "summary": "git::journal failed"}},
                {"name": "lint", "status": "in_progress", "conclusion": null, "html_url": "https://github.com/checks/3"}
            ]
        })
    }

    fn fixture_comments() -> Value {
        json!([
            {"user": {"login": "reviewer"}, "path": "src/lib.rs", "line": 12, "body": "Please add a test for this path.", "html_url": "https://github.com/octo/hello-world/pull/42#r1"},
            {"user": {"login": "other"}, "path": "README.md", "body": ""}
        ])
    }

    #[tokio::test]
    async fn mocked_pull_lookup_parses_state_checks_and_comments() {
        let transport = MockTransport::new(vec![
            MockTransport::json(200, json!([fixture_pull()])),
            MockTransport::json(200, fixture_checks()),
            MockTransport::json(200, fixture_comments()),
        ]);
        let client = GitHubClient::new(transport, "ghp_token");
        let pull = client
            .pull_for_branch(&repo(), "feature/journal")
            .await
            .unwrap()
            .expect("pull found");
        assert_eq!(pull.number, 42);
        assert_eq!(pull.state_label(), "Open");
        assert_eq!(pull.mergeable_label(), "Mergeable");
        assert_eq!(pull.checks.total, 3);
        assert_eq!(pull.checks.passed, 1);
        assert_eq!(pull.checks.failed, 1);
        assert_eq!(pull.checks.pending, 1);
        assert_eq!(pull.review_comments.len(), 1);
        assert_eq!(pull.review_comments[0].author, "reviewer");
        assert!(pull.checks.label().contains("1 of 3 checks failed"));

        let requests = client.transport.requests();
        assert_eq!(requests.len(), 3);
        assert!(
            requests[0]
                .url
                .contains("/repos/octo/hello-world/pulls?state=all&head=octo:feature%2Fjournal")
        );
        assert!(
            requests[0]
                .headers
                .iter()
                .any(|(k, v)| k == "Authorization" && v == "Bearer ghp_token")
        );
        assert!(requests[1].url.contains("/commits/abc123/check-runs"));
        assert!(requests[2].url.contains("/pulls/42/comments"));
    }

    #[tokio::test]
    async fn mocked_pull_lookup_returns_none_when_no_branch_matches() {
        let transport = MockTransport::new(vec![MockTransport::json(200, json!([]))]);
        let client = GitHubClient::new(transport, "ghp_token");
        assert!(
            client
                .pull_for_branch(&repo(), "missing")
                .await
                .unwrap()
                .is_none()
        );
    }

    #[tokio::test]
    async fn rate_limit_and_auth_errors_are_readable_and_never_leak_token() {
        let token = "ghp_very_secret_token";
        let transport = MockTransport::new(vec![
            MockTransport::response(
                403,
                &[
                    ("x-ratelimit-remaining", "0"),
                    ("x-ratelimit-reset", "1700000000"),
                ],
                json!({"message": "API rate limit exceeded for user"}),
            ),
            MockTransport::json(401, json!({"message": "Bad credentials"})),
        ]);
        let client = GitHubClient::new(transport, token);
        let error = client.test_connection().await.unwrap_err();
        assert!(error.rate_limited);
        assert!(error.message.contains("rate limit"));
        assert!(!error.message.contains(token));
        let error = client.test_connection().await.unwrap_err();
        assert!(error.message.contains("401"));
        assert!(!error.message.contains(token));
    }

    #[tokio::test]
    async fn network_errors_redact_the_token() {
        let token = "ghp_network_secret";
        let transport = MockTransport::new(vec![Err(format!("connection reset with {token}"))]);
        let client = GitHubClient::new(transport, token);
        let error = client.test_connection().await.unwrap_err();
        assert!(!error.message.contains(token));
        assert!(error.message.contains("***"));
    }

    #[tokio::test]
    async fn mocked_create_pull_sends_expected_body_and_parses_response() {
        let transport = MockTransport::new(vec![MockTransport::json(
            201,
            json!({
                "number": 43,
                "title": "New PR",
                "html_url": "https://github.com/octo/hello-world/pull/43",
                "state": "open",
                "draft": true,
                "mergeable": null,
                "head": {"ref": "feature/x", "sha": "def456"},
                "base": {"ref": "main"}
            }),
        )]);
        let client = GitHubClient::new(transport, "ghp_token");
        let request = CreatePullRequest {
            title: "New PR".into(),
            body: "Body text".into(),
            head: "feature/x".into(),
            base: "main".into(),
            draft: true,
        };
        request.validate().unwrap();
        let pull = client.create_pull(&repo(), &request).await.unwrap();
        assert_eq!(pull.number, 43);
        assert_eq!(pull.state_label(), "Draft");
        let requests = client.transport.requests();
        assert_eq!(requests[0].method, "POST");
        assert_eq!(
            requests[0].url,
            "https://api.github.com/repos/octo/hello-world/pulls"
        );
        let body: Value = serde_json::from_str(requests[0].body.as_deref().unwrap()).unwrap();
        assert_eq!(body["head"], "feature/x");
        assert_eq!(body["base"], "main");
        assert_eq!(body["draft"], true);

        let bad = CreatePullRequest {
            title: " ".into(),
            body: String::new(),
            head: "x".into(),
            base: "main".into(),
            draft: false,
        };
        assert!(bad.validate().is_err());
    }

    #[tokio::test]
    async fn mocked_create_pull_surfaces_validation_errors() {
        let transport = MockTransport::new(vec![MockTransport::json(
            422,
            json!({"message": "Validation Failed", "errors": [{"message": "No commits between main and feature"}]}),
        )]);
        let client = GitHubClient::new(transport, "ghp_token");
        let request = CreatePullRequest {
            title: "Title".into(),
            body: String::new(),
            head: "feature".into(),
            base: "main".into(),
            draft: false,
        };
        let error = client.create_pull(&repo(), &request).await.unwrap_err();
        assert!(error.message.contains("Validation Failed"));
    }

    #[tokio::test]
    async fn mocked_test_connection_returns_login() {
        let transport =
            MockTransport::new(vec![MockTransport::json(200, json!({"login": "octocat"}))]);
        let client = GitHubClient::new(transport, "ghp_token");
        assert_eq!(client.test_connection().await.unwrap(), "octocat");
    }

    #[test]
    fn context_builders_are_clear_when_empty_and_bounded_when_large() {
        let pull = parse_pull_status(
            &repo(),
            &fixture_pull(),
            Some(&fixture_checks()),
            Some(&fixture_comments()),
            1000,
        )
        .unwrap();
        let checks = build_failed_checks_context(&pull).unwrap();
        assert!(checks.text.contains("tests"));
        assert!(checks.text.contains("git::journal failed"));
        assert_eq!(
            checks.description,
            "Failed checks · PR #42 · octo/hello-world"
        );
        assert!(checks.name.contains("failed-checks"));
        let comments = build_review_comments_context(&pull).unwrap();
        assert!(comments.text.contains("Please add a test"));
        assert!(comments.text.contains("src/lib.rs:12"));
        assert!(!comments.text.contains("other"));

        let clean = parse_pull_status(
            &repo(),
            &fixture_pull(),
            Some(&json!({"check_runs": [{"name": "build", "status": "completed", "conclusion": "success"}]})),
            Some(&json!([])),
            1000,
        )
        .unwrap();
        assert!(build_failed_checks_context(&clean).is_none());
        assert!(build_review_comments_context(&clean).is_none());

        let mut large = pull.clone();
        large.review_comments = (0..200)
            .map(|index| ReviewComment {
                author: "reviewer".into(),
                path: "src/lib.rs".into(),
                line: Some(index),
                body: "x".repeat(1500),
                url: None,
            })
            .collect();
        let bounded = build_review_comments_context(&large).unwrap();
        assert!(bounded.text.len() <= MAX_CONTEXT_BYTES);
        assert!(bounded.text.contains("truncated"));
    }
}

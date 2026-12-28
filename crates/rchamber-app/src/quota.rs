//! Opt-in provider quota cards.
//!
//! Quota windows come from unofficial, provider-specific usage endpoints. Each
//! adapter turns a recorded request/response shape into zero or more windows
//! (label, used, limit, reset time). Network access happens only for providers
//! the user explicitly enables in Settings -> Usage; the backend checks that
//! list before building or sending a request. Nothing is uploaded and no
//! prompts are sent. Tokens are read from the provider's own local credential
//! files (or the RustChamber keychain) and are never logged, returned in errors
//! or written to the cache.
//!
//! Because the endpoints are unofficial they can change or disappear. Every
//! state is explicit: `Unknown` (no credentials, request failed, unreadable
//! response), `NoWindows` (the provider answered but reported no quota
//! windows), or `Windows`. The last successful or failed result is cached in
//! `quota_cache.json` under the config folder so the cards can show last-known
//! values offline.
//!
//! Endpoints implemented:
//! - Claude: `GET https://api.anthropic.com/api/oauth/usage` (OAuth usage endpoint).
//! - Codex: `GET https://chatgpt.com/backend-api/wham/usage` (ChatGPT account usage).
//! - Copilot: `GET https://api.github.com/copilot_internal/user`.
//!
//! Whenever a provider changes its endpoint the adapter simply reports
//! `Unknown` and the card keeps showing the cached values with their timestamp.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::Duration;

use chrono::{DateTime, Local, TimeZone};
use rchamber_trust::SecretStore;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::connections::config_dir;

/// File name of the quota cache inside the config folder.
pub const QUOTA_CACHE_FILE: &str = "quota_cache.json";
/// Version of the cache file schema.
pub const QUOTA_CACHE_VERSION: u32 = 1;
/// Keychain accounts optionally holding provider tokens for quota lookups.
pub const CLAUDE_TOKEN_ACCOUNT: &str = "quota:claude";
pub const CODEX_TOKEN_ACCOUNT: &str = "quota:codex";
pub const COPILOT_TOKEN_ACCOUNT: &str = "quota:copilot";
/// How long a cached snapshot is considered fresh.
pub const QUOTA_FRESH_MS: i64 = 5 * 60 * 1000;
/// HTTP timeout for quota requests.
pub const QUOTA_TIMEOUT: Duration = Duration::from_secs(10);

/// Providers with a quota adapter.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum QuotaProvider {
    Claude,
    Codex,
    Copilot,
}

impl QuotaProvider {
    pub const ALL: [QuotaProvider; 3] = [
        QuotaProvider::Claude,
        QuotaProvider::Codex,
        QuotaProvider::Copilot,
    ];

    pub fn id(self) -> &'static str {
        match self {
            QuotaProvider::Claude => "claude",
            QuotaProvider::Codex => "codex",
            QuotaProvider::Copilot => "copilot",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        QuotaProvider::ALL
            .into_iter()
            .find(|provider| provider.id().eq_ignore_ascii_case(value.trim()))
    }

    pub fn label(self) -> &'static str {
        match self {
            QuotaProvider::Claude => "Claude",
            QuotaProvider::Codex => "Codex",
            QuotaProvider::Copilot => "GitHub Copilot",
        }
    }

    pub fn keychain_account(self) -> &'static str {
        match self {
            QuotaProvider::Claude => CLAUDE_TOKEN_ACCOUNT,
            QuotaProvider::Codex => CODEX_TOKEN_ACCOUNT,
            QuotaProvider::Copilot => COPILOT_TOKEN_ACCOUNT,
        }
    }
}

/// Unit of a quota window's used/limit values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum QuotaUnit {
    Percent,
    Requests,
    Credits,
}

impl QuotaUnit {
    pub fn suffix(self) -> &'static str {
        match self {
            QuotaUnit::Percent => "%",
            QuotaUnit::Requests => " requests",
            QuotaUnit::Credits => " credits",
        }
    }
}

/// One quota window reported by a provider adapter.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct QuotaWindow {
    pub id: String,
    pub label: String,
    /// `None` when the provider reported a window without a value.
    pub used: Option<f64>,
    pub limit: Option<f64>,
    pub unit: QuotaUnit,
    /// Window reset time in epoch milliseconds.
    pub resets_at_ms: Option<i64>,
    /// Total window length in seconds, used for pace prediction.
    pub window_seconds: Option<i64>,
}

impl QuotaWindow {
    pub fn fraction(&self) -> Option<f64> {
        let used = self.used?;
        let limit = self.limit?;
        if limit <= 0.0 {
            return None;
        }
        Some((used / limit).clamp(0.0, 1.0))
    }

    pub fn percent_used(&self) -> Option<f64> {
        let used = self.used?;
        let limit = self.limit?;
        if limit <= 0.0 {
            return None;
        }
        Some((used / limit * 100.0).clamp(0.0, 100.0))
    }

    pub fn remaining(&self) -> Option<f64> {
        Some((self.limit? - self.used?).max(0.0))
    }
}

/// Result of a quota lookup for one provider.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum QuotaStatus {
    /// Credentials missing, request failed or payload unreadable.
    Unknown { detail: String },
    /// The provider answered but reported no quota windows.
    NoWindows,
    /// One or more quota windows, ordered as reported.
    Windows { windows: Vec<QuotaWindow> },
}

impl QuotaStatus {
    pub fn windows(&self) -> &[QuotaWindow] {
        match self {
            QuotaStatus::Windows { windows } => windows,
            _ => &[],
        }
    }

    /// Short status label for chips and tests.
    pub fn label(&self) -> String {
        match self {
            QuotaStatus::Unknown { .. } => "Unknown".into(),
            QuotaStatus::NoWindows => "No quota windows reported".into(),
            QuotaStatus::Windows { windows } if windows.is_empty() => {
                "No quota windows reported".into()
            }
            QuotaStatus::Windows { windows } => {
                if windows.len() == 1 {
                    "1 window".into()
                } else {
                    format!("{} windows", windows.len())
                }
            }
        }
    }
}

/// Credentials resolved from local provider config; never serialized or logged.
#[derive(Clone, Default)]
pub struct QuotaCredentials {
    pub token: Option<String>,
    pub account_id: Option<String>,
}

impl QuotaCredentials {
    pub fn with_token(token: impl Into<String>) -> Self {
        Self {
            token: Some(token.into()),
            account_id: None,
        }
    }

    pub fn token(&self) -> Option<&str> {
        self.token
            .as_deref()
            .map(str::trim)
            .filter(|token| !token.is_empty())
    }
}

impl std::fmt::Debug for QuotaCredentials {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("QuotaCredentials")
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .field(
                "account_id",
                &self.account_id.as_ref().map(|_| "<redacted>"),
            )
            .finish()
    }
}

/// HTTP request an adapter wants the backend to perform. Headers may contain
/// credentials and must never be logged.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuotaRequest {
    pub url: String,
    pub headers: Vec<(String, String)>,
}

/// Provider-specific quota adapter. Pure request building and payload parsing,
/// so every adapter is testable against recorded fixtures without a network.
pub trait QuotaAdapter: Send + Sync {
    fn provider(&self) -> QuotaProvider;
    /// Builds the request for `credentials`. An error is a user-readable status
    /// (for example "Sign in to Claude Code...").
    fn build_request(&self, credentials: &QuotaCredentials) -> Result<QuotaRequest, QuotaStatus>;
    /// Parses a provider payload into windows. `now_ms` anchors any relative
    /// reset durations the payload reports.
    fn parse(&self, payload: &Value, now_ms: i64) -> QuotaStatus;
}

/// Returns the adapter for a provider.
pub fn adapter(provider: QuotaProvider) -> &'static dyn QuotaAdapter {
    match provider {
        QuotaProvider::Claude => &ClaudeAdapter,
        QuotaProvider::Codex => &CodexAdapter,
        QuotaProvider::Copilot => &CopilotAdapter,
    }
}

fn unknown(detail: impl Into<String>) -> QuotaStatus {
    QuotaStatus::Unknown {
        detail: detail.into(),
    }
}

fn parse_timestamp_ms(value: &Value) -> Option<i64> {
    match value {
        Value::Number(number) => number.as_f64().and_then(epoch_to_ms),
        Value::String(text) => parse_timestamp_str(text),
        _ => None,
    }
}

fn parse_timestamp_str(text: &str) -> Option<i64> {
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return None;
    }
    if let Ok(number) = trimmed.parse::<f64>() {
        return epoch_to_ms(number);
    }
    DateTime::parse_from_rfc3339(trimmed)
        .ok()
        .map(|datetime| datetime.timestamp_millis())
        .or_else(|| {
            chrono::NaiveDateTime::parse_from_str(trimmed, "%Y-%m-%dT%H:%M:%S%.f")
                .ok()
                .and_then(|naive| Local.from_local_datetime(&naive).single())
                .map(|datetime| datetime.timestamp_millis())
        })
}

/// Epoch numbers below 10^11 are seconds, above are milliseconds.
fn epoch_to_ms(value: f64) -> Option<i64> {
    if !value.is_finite() || value <= 0.0 {
        return None;
    }
    if value < 100_000_000_000.0 {
        Some((value * 1000.0).round() as i64)
    } else {
        Some(value.round() as i64)
    }
}

fn number(value: &Value, key: &str) -> Option<f64> {
    value.get(key).and_then(Value::as_f64)
}

// ---------------------------------------------------------------------------
// Pace prediction and reset labels
// ---------------------------------------------------------------------------

/// Pace compared with an even burn across the window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Pace {
    OnTrack,
    SlightlyFast,
    TooFast,
    UsedUp,
}

impl Pace {
    pub fn label(self) -> &'static str {
        match self {
            Pace::OnTrack => "On track",
            Pace::SlightlyFast => "Slightly fast",
            Pace::TooFast => "Too fast",
            Pace::UsedUp => "Used up",
        }
    }
}

/// Compares `used fraction` with `elapsed fraction` of the window:
/// projected end usage is `used / elapsed`. Needs a reset time and a window
/// length; returns `None` when either is missing.
pub fn pace_for_window(window: &QuotaWindow, now_ms: i64) -> Option<Pace> {
    let used = window.fraction()?;
    if used >= 1.0 {
        return Some(Pace::UsedUp);
    }
    let resets_at = window.resets_at_ms?;
    let span_ms = window.window_seconds?;
    if span_ms <= 0 {
        return None;
    }
    let span_ms = span_ms * 1000;
    if now_ms >= resets_at || now_ms <= resets_at - span_ms {
        // Window already ended or has not been observed as started; only a
        // nearly-exhausted window is worth flagging.
        return Some(if used >= 0.9 {
            Pace::TooFast
        } else {
            Pace::OnTrack
        });
    }
    let elapsed = (now_ms - (resets_at - span_ms)) as f64 / span_ms as f64;
    if elapsed <= 0.02 {
        return Some(if used > 0.1 {
            Pace::TooFast
        } else {
            Pace::OnTrack
        });
    }
    let projected = used / elapsed;
    if projected <= 1.0 {
        Some(Pace::OnTrack)
    } else if projected <= 1.25 {
        Some(Pace::SlightlyFast)
    } else {
        Some(Pace::TooFast)
    }
}

/// Human duration like `2h 15m`, `3d 4h`, `45m`, `under a minute`.
pub fn format_duration(ms: i64) -> String {
    if ms <= 0 {
        return "now".into();
    }
    let total_minutes = ms / 60_000;
    if total_minutes < 1 {
        return "under a minute".into();
    }
    let days = total_minutes / 1_440;
    let hours = (total_minutes % 1_440) / 60;
    let minutes = total_minutes % 60;
    if days > 0 {
        if hours > 0 {
            format!("{days}d {hours}h")
        } else {
            format!("{days}d")
        }
    } else if hours > 0 {
        if minutes > 0 {
            format!("{hours}h {minutes}m")
        } else {
            format!("{hours}h")
        }
    } else {
        format!("{minutes}m")
    }
}

/// Reset label for a window: either relative ("Resets in 2h 15m") or an
/// absolute local date/time.
pub fn reset_label(window: &QuotaWindow, now_ms: i64, absolute: bool) -> Option<String> {
    let resets_at = window.resets_at_ms?;
    if absolute {
        let local = Local.timestamp_millis_opt(resets_at).single()?;
        Some(format!("Resets {}", local.format("%b %-d, %H:%M")))
    } else if resets_at <= now_ms {
        Some("Resets now".into())
    } else {
        Some(format!("Resets in {}", format_duration(resets_at - now_ms)))
    }
}

// ---------------------------------------------------------------------------
// Claude adapter
// ---------------------------------------------------------------------------

/// Claude OAuth usage endpoint adapter.
pub struct ClaudeAdapter;

impl QuotaAdapter for ClaudeAdapter {
    fn provider(&self) -> QuotaProvider {
        QuotaProvider::Claude
    }

    fn build_request(&self, credentials: &QuotaCredentials) -> Result<QuotaRequest, QuotaStatus> {
        let Some(token) = credentials.token() else {
            return Err(unknown(
                "No Claude sign-in found. Sign in with Claude Code on this machine to enable quota lookups.",
            ));
        };
        Ok(QuotaRequest {
            url: "https://api.anthropic.com/api/oauth/usage".into(),
            headers: vec![
                ("Authorization".into(), format!("Bearer {token}")),
                ("anthropic-beta".into(), "oauth-2025-04-20".into()),
                ("Accept".into(), "application/json".into()),
            ],
        })
    }

    fn parse(&self, payload: &Value, _now_ms: i64) -> QuotaStatus {
        const FIVE_HOURS: i64 = 5 * 3600;
        const SEVEN_DAYS: i64 = 7 * 24 * 3600;
        let mut windows = Vec::new();
        let mut push = |id: &str, label: &str, window_seconds: i64| {
            let Some(entry) = payload.get(id).filter(|entry| !entry.is_null()) else {
                return;
            };
            let used = number(entry, "utilization");
            let resets_at_ms = entry.get("resets_at").and_then(parse_timestamp_ms);
            if used.is_none() && resets_at_ms.is_none() {
                return;
            }
            windows.push(QuotaWindow {
                id: id.into(),
                label: label.into(),
                used,
                limit: Some(100.0),
                unit: QuotaUnit::Percent,
                resets_at_ms,
                window_seconds: Some(window_seconds),
            });
        };
        push("five_hour", "Session (5h)", FIVE_HOURS);
        push("seven_day", "Weekly", SEVEN_DAYS);
        push("seven_day_opus", "Weekly (Opus)", SEVEN_DAYS);
        push("seven_day_sonnet", "Weekly (Sonnet)", SEVEN_DAYS);
        if windows.is_empty() {
            QuotaStatus::NoWindows
        } else {
            QuotaStatus::Windows { windows }
        }
    }
}

// ---------------------------------------------------------------------------
// Codex adapter
// ---------------------------------------------------------------------------

/// Codex / ChatGPT account usage endpoint adapter.
pub struct CodexAdapter;

impl QuotaAdapter for CodexAdapter {
    fn provider(&self) -> QuotaProvider {
        QuotaProvider::Codex
    }

    fn build_request(&self, credentials: &QuotaCredentials) -> Result<QuotaRequest, QuotaStatus> {
        let Some(token) = credentials.token() else {
            return Err(unknown(
                "No Codex sign-in found. Sign in with the Codex CLI on this machine to enable quota lookups.",
            ));
        };
        let mut headers = vec![
            ("Authorization".into(), format!("Bearer {token}")),
            ("Accept".into(), "application/json".into()),
            ("User-Agent".into(), "RustChamber".into()),
        ];
        if let Some(account) = credentials
            .account_id
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            headers.push(("ChatGPT-Account-Id".into(), account.to_string()));
        }
        Ok(QuotaRequest {
            url: "https://chatgpt.com/backend-api/wham/usage".into(),
            headers,
        })
    }

    fn parse(&self, payload: &Value, now_ms: i64) -> QuotaStatus {
        let mut windows = Vec::new();
        let rate_limit = payload.get("rate_limit");
        let mut push_window = |id: &str, fallback_label: &str, fallback_seconds: i64| {
            let Some(entry) = rate_limit
                .and_then(|limit| limit.get(id))
                .filter(|entry| !entry.is_null())
            else {
                return;
            };
            let used = number(entry, "used_percent");
            let window_seconds = number(entry, "limit_window_seconds")
                .filter(|seconds| *seconds > 0.0)
                .map(|seconds| seconds.round() as i64)
                .unwrap_or(fallback_seconds);
            let resets_at_ms = entry
                .get("reset_at")
                .and_then(parse_timestamp_ms)
                .or_else(|| {
                    number(entry, "reset_after_seconds")
                        .filter(|seconds| *seconds > 0.0)
                        .map(|seconds| now_ms + (seconds * 1000.0).round() as i64)
                });
            if used.is_none() && resets_at_ms.is_none() {
                return;
            }
            let label = window_label(fallback_label, window_seconds);
            windows.push(QuotaWindow {
                id: format!("rate_limit.{id}"),
                label,
                used,
                limit: Some(100.0),
                unit: QuotaUnit::Percent,
                resets_at_ms,
                window_seconds: Some(window_seconds),
            });
        };
        push_window("primary_window", "Session", 5 * 3600);
        push_window("secondary_window", "Weekly", 7 * 24 * 3600);
        if windows.is_empty() {
            QuotaStatus::NoWindows
        } else {
            QuotaStatus::Windows { windows }
        }
    }
}

fn window_label(fallback: &str, window_seconds: i64) -> String {
    match window_seconds {
        0..=18000 => format!("{fallback} (5h)"),
        604_800 => format!("{fallback} (weekly)"),
        seconds if seconds % 86_400 == 0 => format!("{fallback} ({}d)", seconds / 86_400),
        seconds => format!("{fallback} ({}h)", (seconds / 3600).max(1)),
    }
}

// ---------------------------------------------------------------------------
// Copilot adapter
// ---------------------------------------------------------------------------

/// GitHub Copilot premium-request usage adapter.
pub struct CopilotAdapter;

impl QuotaAdapter for CopilotAdapter {
    fn provider(&self) -> QuotaProvider {
        QuotaProvider::Copilot
    }

    fn build_request(&self, credentials: &QuotaCredentials) -> Result<QuotaRequest, QuotaStatus> {
        let Some(token) = credentials.token() else {
            return Err(unknown(
                "No GitHub token found. Set GH_TOKEN or save a GitHub token to enable Copilot quota lookups.",
            ));
        };
        Ok(QuotaRequest {
            url: "https://api.github.com/copilot_internal/user".into(),
            headers: vec![
                ("Authorization".into(), format!("token {token}")),
                ("Accept".into(), "application/json".into()),
                ("Editor-Version".into(), "RustChamber".into()),
                ("User-Agent".into(), "RustChamber".into()),
            ],
        })
    }

    fn parse(&self, payload: &Value, _now_ms: i64) -> QuotaStatus {
        const THIRTY_DAYS: i64 = 30 * 24 * 3600;
        let resets_at_ms = payload
            .get("quota_reset_date_utc")
            .and_then(parse_timestamp_ms);
        let snapshots = payload.get("quota_snapshots");
        let mut windows = Vec::new();
        let mut push = |id: &str, label: &str| {
            let Some(entry) = snapshots
                .and_then(|snapshots| snapshots.get(id))
                .filter(|entry| !entry.is_null())
            else {
                return;
            };
            let unlimited = entry
                .get("unlimited")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let entitlement = number(entry, "entitlement");
            let remaining = number(entry, "remaining");
            if unlimited || entitlement.is_none() && remaining.is_none() {
                return;
            }
            let (used, limit) = match (entitlement, remaining) {
                (Some(limit), Some(remaining)) if limit > 0.0 => {
                    (Some((limit - remaining).max(0.0)), Some(limit))
                }
                _ => {
                    let percent_remaining = number(entry, "percent_remaining");
                    (
                        percent_remaining.map(|percent| (100.0 - percent).clamp(0.0, 100.0)),
                        Some(100.0),
                    )
                }
            };
            if used.is_none() {
                return;
            }
            windows.push(QuotaWindow {
                id: format!("quota_snapshots.{id}"),
                label: label.into(),
                used,
                limit,
                unit: if limit == Some(100.0) && entitlement.is_none() {
                    QuotaUnit::Percent
                } else {
                    QuotaUnit::Requests
                },
                resets_at_ms,
                window_seconds: Some(THIRTY_DAYS),
            });
        };
        push("premium_interactions", "Premium requests");
        push("chat", "Chat requests");
        push("completions", "Completions");
        if windows.is_empty() {
            QuotaStatus::NoWindows
        } else {
            QuotaStatus::Windows { windows }
        }
    }
}

/// Turns an HTTP response into a quota status. Non-2xx responses become
/// `Unknown` without echoing the body (it could contain account data).
pub fn status_from_response(
    provider: QuotaProvider,
    http_status: u16,
    payload: Result<Value, String>,
    now_ms: i64,
) -> QuotaStatus {
    if !(200..300).contains(&http_status) {
        let detail = match http_status {
            401 | 403 => "Sign-in expired or not allowed for quota lookup.".to_string(),
            404 => "Quota endpoint not available for this account.".to_string(),
            429 => "Rate limited by the provider. Try again later.".to_string(),
            code => format!("Provider request failed (HTTP {code})."),
        };
        return unknown(detail);
    }
    match payload {
        Ok(payload) => adapter(provider).parse(&payload, now_ms),
        Err(_) => unknown("Provider returned an unreadable response."),
    }
}

// ---------------------------------------------------------------------------
// Credential discovery
// ---------------------------------------------------------------------------

fn home_dir() -> Option<PathBuf> {
    directories::BaseDirs::new().map(|base| base.home_dir().to_path_buf())
}

fn read_json(path: &Path) -> Option<Value> {
    let text = std::fs::read_to_string(path).ok()?;
    serde_json::from_str(&text).ok()
}

fn env_non_empty(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn keychain_token(provider: QuotaProvider) -> Option<String> {
    crate::vault::keychain_store()
        .get(provider.keychain_account())
        .ok()
        .flatten()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

/// Resolves credentials for `provider` from local provider configuration.
/// Lookup order: an explicit environment override, the RustChamber keychain
/// (`quota:<provider>`), then the provider tool's own credential file.
/// Errors are user-readable and never include token material.
pub fn resolve_credentials(provider: QuotaProvider) -> Result<QuotaCredentials, String> {
    match provider {
        QuotaProvider::Claude => {
            if let Some(token) =
                env_non_empty("CLAUDE_CODE_OAUTH_TOKEN").or_else(|| keychain_token(provider))
            {
                return Ok(QuotaCredentials::with_token(token));
            }
            let dir = env_non_empty("CLAUDE_CONFIG_DIR")
                .map(PathBuf::from)
                .or_else(|| home_dir().map(|home| home.join(".claude")));
            let Some(dir) = dir else {
                return Err("No home folder found for Claude credentials.".into());
            };
            let Some(payload) = read_json(&dir.join(".credentials.json")) else {
                return Err(
                    "No Claude sign-in found. Sign in with Claude Code on this machine.".into(),
                );
            };
            let oauth = payload.get("claudeAiOauth");
            let token = oauth
                .and_then(|value| value.get("accessToken"))
                .and_then(Value::as_str)
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty());
            let Some(token) = token else {
                return Err("Claude credentials file has no access token.".into());
            };
            if let Some(expires_at) = oauth.and_then(|value| number(value, "expiresAt")) {
                let now = crate::state::now_ms();
                if expires_at > 0.0 && expires_at < now {
                    return Err("Claude sign-in expired. Sign in again with Claude Code.".into());
                }
            }
            Ok(QuotaCredentials::with_token(token))
        }
        QuotaProvider::Codex => {
            if let Some(token) =
                env_non_empty("CODEX_ACCESS_TOKEN").or_else(|| keychain_token(provider))
            {
                return Ok(QuotaCredentials::with_token(token));
            }
            let dir = env_non_empty("CODEX_HOME")
                .map(PathBuf::from)
                .or_else(|| home_dir().map(|home| home.join(".codex")));
            let Some(payload) = dir.and_then(|dir| read_json(&dir.join("auth.json"))) else {
                return Err(
                    "No Codex sign-in found. Sign in with the Codex CLI on this machine.".into(),
                );
            };
            let tokens = payload.get("tokens");
            let token = tokens
                .and_then(|value| value.get("access_token"))
                .and_then(Value::as_str)
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty());
            let Some(token) = token else {
                return Err("Codex credentials file has no access token.".into());
            };
            let account_id = tokens
                .and_then(|value| value.get("account_id"))
                .and_then(Value::as_str)
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty());
            Ok(QuotaCredentials {
                token: Some(token),
                account_id,
            })
        }
        QuotaProvider::Copilot => {
            if let Some(token) = env_non_empty("GH_TOKEN")
                .or_else(|| env_non_empty("GITHUB_TOKEN"))
                .or_else(|| keychain_token(provider))
            {
                return Ok(QuotaCredentials::with_token(token));
            }
            let Some(hosts) = home_dir()
                .map(|home| {
                    home.join(".config")
                        .join("github-copilot")
                        .join("hosts.json")
                })
                .and_then(|path| read_json(&path))
            else {
                return Err(
                    "No GitHub token found. Set GH_TOKEN or save a GitHub token to enable Copilot quota lookups."
                        .into(),
                );
            };
            let token = hosts
                .as_object()
                .and_then(|object| {
                    object.values().find_map(|entry| {
                        entry
                            .get("oauth_token")
                            .and_then(Value::as_str)
                            .map(str::to_string)
                    })
                })
                .map(|value| value.trim().to_string())
                .filter(|value| !value.is_empty());
            match token {
                Some(token) => Ok(QuotaCredentials::with_token(token)),
                None => Err("GitHub Copilot hosts file has no OAuth token.".into()),
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Cache
// ---------------------------------------------------------------------------

/// Cached last-known quota result for one provider.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CachedQuota {
    pub provider: QuotaProvider,
    pub status: QuotaStatus,
    pub fetched_at_ms: i64,
}

impl CachedQuota {
    pub fn is_fresh(&self, now_ms: i64) -> bool {
        now_ms - self.fetched_at_ms < QUOTA_FRESH_MS
    }
}

/// Last-known quota values persisted locally as JSON.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct QuotaCache {
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub snapshots: BTreeMap<String, CachedQuota>,
}

impl QuotaCache {
    pub fn path() -> Option<PathBuf> {
        Some(config_dir()?.join(QUOTA_CACHE_FILE))
    }

    pub fn load() -> Self {
        Self::path()
            .map(|path| Self::load_from(&path))
            .unwrap_or_default()
    }

    pub fn load_from(path: &Path) -> Self {
        std::fs::read_to_string(path)
            .ok()
            .and_then(|text| serde_json::from_str::<Self>(&text).ok())
            .map(|mut cache| {
                cache.version = QUOTA_CACHE_VERSION;
                cache
            })
            .unwrap_or_default()
    }

    pub fn save(&self) -> bool {
        Self::path().is_some_and(|path| self.save_to(&path))
    }

    pub fn save_to(&self, path: &Path) -> bool {
        let Some(parent) = path.parent() else {
            return false;
        };
        if let Err(error) = create_private_dir(parent) {
            tracing::warn!(%error, "could not create config folder for quota cache");
            return false;
        }
        let Ok(text) = serde_json::to_string_pretty(self) else {
            return false;
        };
        let temp = path.with_extension("json.tmp");
        if std::fs::write(&temp, text).is_err() {
            return false;
        }
        ensure_private_file(&temp);
        if std::fs::rename(&temp, path).is_err() {
            let _ = std::fs::remove_file(&temp);
            return false;
        }
        ensure_private_file(path);
        true
    }

    pub fn record(&mut self, provider: QuotaProvider, status: QuotaStatus, now_ms: i64) {
        self.version = QUOTA_CACHE_VERSION;
        self.snapshots.insert(
            provider.id().to_string(),
            CachedQuota {
                provider,
                status,
                fetched_at_ms: now_ms,
            },
        );
    }

    pub fn snapshot(&self, provider: QuotaProvider) -> Option<&CachedQuota> {
        self.snapshots.get(provider.id())
    }
}

fn create_private_dir(dir: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    Ok(())
}

fn ensure_private_file(path: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600));
    }
    #[cfg(not(unix))]
    let _ = path;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const NOW: i64 = 1_780_000_000_000;

    #[test]
    fn provider_ids_round_trip() {
        for provider in QuotaProvider::ALL {
            assert_eq!(QuotaProvider::parse(provider.id()), Some(provider));
        }
        assert_eq!(QuotaProvider::parse("nope"), None);
        assert_eq!(QuotaProvider::Claude.label(), "Claude");
    }

    #[test]
    fn claude_fixture_parses_windows_and_resets() {
        let payload = json!({
            "five_hour": {
                "utilization": 23.5,
                "resets_at": "2026-05-01T15:00:00+00:00"
            },
            "seven_day": {
                "utilization": 41.0,
                "resets_at": "2026-05-04T09:30:00+00:00"
            },
            "seven_day_opus": null,
            "seven_day_sonnet": {
                "utilization": 12.0,
                "resets_at": "2026-05-04T09:30:00+00:00"
            },
            "extra_usage": { "is_enabled": false }
        });
        let status = ClaudeAdapter.parse(&payload, NOW);
        let windows = status.windows();
        assert_eq!(windows.len(), 3);
        assert_eq!(windows[0].id, "five_hour");
        assert_eq!(windows[0].label, "Session (5h)");
        assert_eq!(windows[0].used, Some(23.5));
        assert_eq!(windows[0].limit, Some(100.0));
        assert_eq!(windows[0].unit, QuotaUnit::Percent);
        assert_eq!(windows[0].window_seconds, Some(18000));
        assert_eq!(
            windows[0].resets_at_ms,
            parse_timestamp_str("2026-05-01T15:00:00+00:00")
        );
        assert!(windows[0].percent_used().unwrap() - 23.5 < 1e-9);
        assert_eq!(windows[1].id, "seven_day");
        assert_eq!(windows[2].label, "Weekly (Sonnet)");
    }

    #[test]
    fn claude_reset_iso_with_offset_and_fractional_seconds() {
        let payload = json!({
            "five_hour": { "utilization": 10.0, "resets_at": "2026-05-01T15:00:00.123456+02:00" }
        });
        let status = ClaudeAdapter.parse(&payload, NOW);
        let window = &status.windows()[0];
        let expected = parse_timestamp_str("2026-05-01T15:00:00.123456+02:00");
        assert_eq!(window.resets_at_ms, expected);
    }

    #[test]
    fn claude_empty_payload_reports_no_windows() {
        assert_eq!(ClaudeAdapter.parse(&json!({}), NOW), QuotaStatus::NoWindows);
        assert_eq!(
            ClaudeAdapter.parse(&json!({"five_hour": null}), NOW),
            QuotaStatus::NoWindows
        );
        assert_eq!(QuotaStatus::NoWindows.label(), "No quota windows reported");
    }

    #[test]
    fn claude_request_uses_bearer_token_and_never_when_missing() {
        let request = ClaudeAdapter
            .build_request(&QuotaCredentials::with_token("tok-secret"))
            .unwrap();
        assert_eq!(request.url, "https://api.anthropic.com/api/oauth/usage");
        assert!(
            request
                .headers
                .contains(&("Authorization".into(), "Bearer tok-secret".into()))
        );
        assert!(
            request
                .headers
                .contains(&("anthropic-beta".into(), "oauth-2025-04-20".into()))
        );
        let err = ClaudeAdapter.build_request(&QuotaCredentials::default());
        assert!(matches!(err, Err(QuotaStatus::Unknown { .. })));
        // Credentials debug output must never expose the token.
        assert!(
            !format!("{:?}", QuotaCredentials::with_token("tok-secret")).contains("tok-secret")
        );
    }

    #[test]
    fn codex_fixture_parses_primary_and_secondary_windows() {
        let payload = json!({
            "plan_type": "plus",
            "rate_limit": {
                "allowed": true,
                "limit_reached": false,
                "primary_window": {
                    "used_percent": 12.5,
                    "limit_window_seconds": 18000,
                    "reset_after_seconds": 3600,
                    "reset_at": 1780003600
                },
                "secondary_window": {
                    "used_percent": 64.0,
                    "limit_window_seconds": 604800,
                    "reset_at": 1780500000
                }
            },
            "credits": { "has_credits": false, "unlimited": false, "balance": null }
        });
        let status = CodexAdapter.parse(&payload, NOW);
        let windows = status.windows();
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].id, "rate_limit.primary_window");
        assert_eq!(windows[0].label, "Session (5h)");
        assert_eq!(windows[0].used, Some(12.5));
        assert_eq!(windows[0].resets_at_ms, Some(1_780_003_600_000));
        assert_eq!(windows[0].window_seconds, Some(18000));
        assert_eq!(windows[1].label, "Weekly (weekly)");
        assert_eq!(windows[1].used, Some(64.0));
        assert_eq!(windows[1].window_seconds, Some(604800));
        assert_eq!(windows[1].resets_at_ms, Some(1_780_500_000_000));
    }

    #[test]
    fn codex_relative_reset_uses_now() {
        let payload = json!({
            "rate_limit": {
                "primary_window": { "used_percent": 5.0, "limit_window_seconds": 18000, "reset_after_seconds": 1200 }
            }
        });
        let status = CodexAdapter.parse(&payload, NOW);
        assert_eq!(status.windows()[0].resets_at_ms, Some(NOW + 1_200_000));
    }

    #[test]
    fn codex_empty_payload_and_request_headers() {
        assert_eq!(
            CodexAdapter.parse(&json!({"rate_limit": null}), NOW),
            QuotaStatus::NoWindows
        );
        let credentials = QuotaCredentials {
            token: Some("codex-token".into()),
            account_id: Some("acct-1".into()),
        };
        let request = CodexAdapter.build_request(&credentials).unwrap();
        assert_eq!(request.url, "https://chatgpt.com/backend-api/wham/usage");
        assert!(
            request
                .headers
                .contains(&("Authorization".into(), "Bearer codex-token".into()))
        );
        assert!(
            request
                .headers
                .contains(&("ChatGPT-Account-Id".into(), "acct-1".into()))
        );
        assert!(
            CodexAdapter
                .build_request(&QuotaCredentials::default())
                .is_err()
        );
    }

    #[test]
    fn copilot_fixture_parses_premium_and_chat_requests() {
        let payload = json!({
            "copilot_plan": "individual",
            "quota_reset_date_utc": "2026-06-01T00:00:00.000Z",
            "quota_snapshots": {
                "premium_interactions": {
                    "entitlement": 300,
                    "remaining": 210,
                    "percent_remaining": 70.0,
                    "unlimited": false,
                    "overage_count": 0
                },
                "chat": {
                    "entitlement": 50,
                    "remaining": 20,
                    "percent_remaining": 40.0,
                    "unlimited": false
                },
                "completions": {
                    "entitlement": 0,
                    "remaining": 0,
                    "unlimited": true,
                    "percent_remaining": 100.0
                }
            }
        });
        let status = CopilotAdapter.parse(&payload, NOW);
        let windows = status.windows();
        assert_eq!(windows.len(), 2);
        assert_eq!(windows[0].label, "Premium requests");
        assert_eq!(windows[0].used, Some(90.0));
        assert_eq!(windows[0].limit, Some(300.0));
        assert_eq!(windows[0].unit, QuotaUnit::Requests);
        assert_eq!(windows[0].remaining(), Some(210.0));
        assert_eq!(
            windows[0].resets_at_ms,
            parse_timestamp_str("2026-06-01T00:00:00.000Z")
        );
        assert_eq!(windows[0].window_seconds, Some(30 * 24 * 3600));
        assert_eq!(windows[1].label, "Chat requests");
        assert_eq!(windows[1].used, Some(30.0));
        assert_eq!(windows[1].limit, Some(50.0));
        // `completions` is unlimited and therefore not shown as a window.
        assert!(windows.iter().all(|window| window.label != "Completions"));
    }

    #[test]
    fn copilot_unlimited_only_reports_no_windows() {
        let payload = json!({
            "quota_snapshots": {
                "premium_interactions": { "unlimited": true, "entitlement": 0, "remaining": 0 }
            }
        });
        assert_eq!(CopilotAdapter.parse(&payload, NOW), QuotaStatus::NoWindows);
        let request = CopilotAdapter
            .build_request(&QuotaCredentials::with_token("gh-token"))
            .unwrap();
        assert_eq!(request.url, "https://api.github.com/copilot_internal/user");
        assert!(
            request
                .headers
                .contains(&("Authorization".into(), "token gh-token".into()))
        );
        assert!(
            CopilotAdapter
                .build_request(&QuotaCredentials::default())
                .is_err()
        );
    }

    #[test]
    fn http_errors_become_explicit_unknown_states_without_body() {
        let auth =
            status_from_response(QuotaProvider::Claude, 401, Ok(json!({"secret": "x"})), NOW);
        assert!(matches!(auth, QuotaStatus::Unknown { .. }));
        assert_eq!(auth.label(), "Unknown");
        let limited = status_from_response(QuotaProvider::Codex, 429, Err("body tok".into()), NOW);
        assert!(matches!(limited, QuotaStatus::Unknown { .. }));
        if let QuotaStatus::Unknown { detail } = limited {
            assert!(!detail.contains("tok"));
        }
        let malformed =
            status_from_response(QuotaProvider::Copilot, 200, Err("not json".into()), NOW);
        assert!(matches!(malformed, QuotaStatus::Unknown { .. }));
        let ok = status_from_response(QuotaProvider::Claude, 200, Ok(json!({})), NOW);
        assert_eq!(ok, QuotaStatus::NoWindows);
    }

    #[test]
    fn pace_compares_used_fraction_with_elapsed_fraction() {
        let window = |used: f64| QuotaWindow {
            id: "w".into(),
            label: "Window".into(),
            used: Some(used),
            limit: Some(100.0),
            unit: QuotaUnit::Percent,
            resets_at_ms: Some(5 * 3600 * 1000),
            window_seconds: Some(5 * 3600),
        };
        // Halfway through a 5h window (elapsed 50%): 40% used projects to 80%.
        let half = 5 * 3600 * 1000 / 2;
        assert_eq!(pace_for_window(&window(40.0), half), Some(Pace::OnTrack));
        // 55% used at the midpoint projects to 110% -> slightly fast.
        assert_eq!(
            pace_for_window(&window(55.0), half),
            Some(Pace::SlightlyFast)
        );
        // 80% used at the midpoint projects to 160% -> too fast.
        assert_eq!(pace_for_window(&window(80.0), half), Some(Pace::TooFast));
        // Fully used is used up regardless of elapsed time.
        assert_eq!(pace_for_window(&window(100.0), 1000), Some(Pace::UsedUp));
        // Quarter elapsed, 5% used projects to 20% -> on track.
        assert_eq!(
            pace_for_window(&window(5.0), 5 * 3600 * 1000 / 4),
            Some(Pace::OnTrack)
        );
        // Missing data or window length -> no pace line.
        let mut missing_reset = window(10.0);
        missing_reset.resets_at_ms = None;
        assert_eq!(pace_for_window(&missing_reset, half), None);
        let mut missing_span = window(10.0);
        missing_span.window_seconds = None;
        assert_eq!(pace_for_window(&missing_span, half), None);
        assert_eq!(Pace::OnTrack.label(), "On track");
        assert_eq!(Pace::SlightlyFast.label(), "Slightly fast");
        assert_eq!(Pace::TooFast.label(), "Too fast");
        assert_eq!(Pace::UsedUp.label(), "Used up");
    }

    #[test]
    fn reset_labels_relative_and_absolute() {
        let window = QuotaWindow {
            id: "w".into(),
            label: "Window".into(),
            used: Some(10.0),
            limit: Some(100.0),
            unit: QuotaUnit::Percent,
            resets_at_ms: Some(NOW + 2 * 3600 * 1000 + 15 * 60 * 1000),
            window_seconds: Some(18000),
        };
        assert_eq!(
            reset_label(&window, NOW, false).as_deref(),
            Some("Resets in 2h 15m")
        );
        let absolute = reset_label(&window, NOW, true).unwrap();
        assert!(absolute.starts_with("Resets "));
        let past = QuotaWindow {
            resets_at_ms: Some(NOW - 1000),
            ..window.clone()
        };
        assert_eq!(
            reset_label(&past, NOW, false).as_deref(),
            Some("Resets now")
        );
        let none = QuotaWindow {
            resets_at_ms: None,
            ..window
        };
        assert_eq!(reset_label(&none, NOW, false), None);
        assert_eq!(format_duration(30_000), "under a minute");
        assert_eq!(format_duration(45 * 60_000), "45m");
        assert_eq!(format_duration(3 * 86_400_000 + 4 * 3_600_000), "3d 4h");
    }

    #[test]
    fn cache_round_trips_private_file_and_keeps_last_known() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("quota_cache.json");
        let mut cache = QuotaCache::default();
        assert!(cache.snapshot(QuotaProvider::Claude).is_none());
        let windows = ClaudeAdapter.parse(
            &json!({"five_hour": {"utilization": 10.0, "resets_at": "2026-05-01T15:00:00+00:00"}}),
            NOW,
        );
        cache.record(QuotaProvider::Claude, windows.clone(), NOW);
        cache.record(QuotaProvider::Codex, unknown("offline"), NOW + 1);
        assert!(cache.save_to(&path));
        assert!(path.exists());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        let restored = QuotaCache::load_from(&path);
        assert_eq!(restored.version, QUOTA_CACHE_VERSION);
        assert_eq!(
            restored.snapshot(QuotaProvider::Claude).unwrap().status,
            windows
        );
        assert_eq!(
            restored
                .snapshot(QuotaProvider::Claude)
                .unwrap()
                .fetched_at_ms,
            NOW
        );
        assert!(
            restored
                .snapshot(QuotaProvider::Claude)
                .unwrap()
                .is_fresh(NOW + 1000)
        );
        assert!(
            !restored
                .snapshot(QuotaProvider::Claude)
                .unwrap()
                .is_fresh(NOW + QUOTA_FRESH_MS + 1)
        );
        assert!(matches!(
            restored.snapshot(QuotaProvider::Codex).unwrap().status,
            QuotaStatus::Unknown { .. }
        ));
        // No token material ever reaches the cache file.
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(!text.contains("Bearer"));
        assert!(!text.contains("token"));
    }

    #[test]
    fn cache_tolerates_corrupt_files() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("quota_cache.json");
        std::fs::write(&path, "{ not json").unwrap();
        let cache = QuotaCache::load_from(&path);
        assert!(cache.snapshots.is_empty());
    }

    #[test]
    fn adapters_share_provider_trait_lookup() {
        for provider in QuotaProvider::ALL {
            let adapter = adapter(provider);
            assert_eq!(adapter.provider(), provider);
        }
    }
}

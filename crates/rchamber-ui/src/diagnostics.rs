//! Diagnostics snapshot for Settings → About.
//!
//! Collects app/OS/server versions, the connection kind with a redacted
//! target URL, the config folder, and the most recent log lines. Every value
//! passes through `rchamber_trust::redact_text`; URLs lose credentials, query
//! strings, and fragments before they are printed. Works offline and while
//! disconnected because it only reads in-memory model state and a bounded
//! in-process log buffer.

use std::collections::VecDeque;
use std::sync::{Mutex, OnceLock};

use rchamber_trust::redact_text;

/// Maximum characters kept per buffered log line.
const LOG_LINE_MAX_CHARS: usize = 500;
/// Number of recent log lines included in diagnostics.
pub const RECENT_LOG_LIMIT: usize = 40;

static RECENT_LOGS: OnceLock<Mutex<VecDeque<String>>> = OnceLock::new();

fn recent_logs() -> &'static Mutex<VecDeque<String>> {
    RECENT_LOGS.get_or_init(|| Mutex::new(VecDeque::with_capacity(RECENT_LOG_LIMIT)))
}

/// Records one formatted log line in the bounded in-process buffer. Called by
/// the binary's tracing writer; safe to call from any thread.
pub fn push_log_line(line: &str) {
    let cleaned = strip_ansi(line);
    let trimmed = cleaned.trim_end_matches(['\r', '\n']).trim();
    if trimmed.is_empty() {
        return;
    }
    let bounded: String = trimmed.chars().take(LOG_LINE_MAX_CHARS).collect();
    let mut queue = recent_logs()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    while queue.len() >= RECENT_LOG_LIMIT {
        queue.pop_front();
    }
    queue.push_back(bounded);
}

/// Snapshot of the buffered log lines, oldest first.
pub fn recent_log_lines() -> Vec<String> {
    recent_logs()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .iter()
        .cloned()
        .collect()
}

/// Clears the recent log buffer (used by tests).
pub fn clear_recent_logs() {
    recent_logs()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clear();
}

/// Everything the diagnostics builder needs; assembled from model state so it
/// never performs I/O or network requests.
#[derive(Clone, Debug, Default)]
pub struct DiagnosticsInput {
    pub app_version: String,
    pub os: String,
    pub server_version: Option<String>,
    pub connection_kind: String,
    pub connection_target: Option<String>,
    pub connection_state: String,
    pub config_dir: Option<String>,
    pub index_summary: Option<String>,
    pub log_lines: Vec<String>,
}

/// Redacts a connection target: HTTP(S) URLs drop credentials, query strings,
/// and fragments so tokens never appear; SSH targets and other strings pass
/// through `redact_text`.
pub fn redact_connection_target(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(mut url) = url::Url::parse(trimmed)
        && matches!(url.scheme(), "http" | "https")
    {
        let _ = url.set_username("");
        let _ = url.set_password(None);
        url.set_query(None);
        url.set_fragment(None);
        return redact_text(url.as_str());
    }
    redact_text(trimmed)
}

/// Builds the plain-text diagnostics block copied to the clipboard.
pub fn build_diagnostics(input: &DiagnosticsInput) -> String {
    let mut out = String::new();
    out.push_str("RustChamber diagnostics\n");
    out.push_str(&format!(
        "App version: {}\n",
        redact_text(input.app_version.trim())
    ));
    out.push_str(&format!("OS: {}\n", redact_text(input.os.trim())));
    out.push_str(&format!(
        "Server version: {}\n",
        redact_text(input.server_version.as_deref().unwrap_or("Unknown").trim())
    ));
    out.push_str(&format!(
        "Connection kind: {}\n",
        redact_text(input.connection_kind.trim())
    ));
    if let Some(target) = input.connection_target.as_deref() {
        out.push_str(&format!(
            "Connection target: {}\n",
            redact_connection_target(target)
        ));
    }
    out.push_str(&format!(
        "Connection state: {}\n",
        redact_text(input.connection_state.trim())
    ));
    out.push_str(&format!(
        "Config folder: {}\n",
        redact_text(input.config_dir.as_deref().unwrap_or("unavailable"))
    ));
    if let Some(summary) = input.index_summary.as_deref() {
        out.push_str(&format!("Search index: {}\n", redact_text(summary)));
    }
    out.push_str(&format!("Recent log lines (last {}):\n", RECENT_LOG_LIMIT));
    let skip = input.log_lines.len().saturating_sub(RECENT_LOG_LIMIT);
    let mut count = 0usize;
    for line in input.log_lines.iter().skip(skip) {
        let redacted = redact_text(&strip_ansi(line));
        let trimmed = redacted.trim_end();
        if trimmed.is_empty() {
            continue;
        }
        out.push_str("  ");
        out.push_str(trimmed);
        out.push('\n');
        count += 1;
    }
    if count == 0 {
        out.push_str("  (no log lines captured yet)\n");
    }
    out
}

/// Removes ANSI escape sequences (CSI and simple two-byte escapes).
fn strip_ansi(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(character) = chars.next() {
        if character == '\u{1b}' {
            match chars.peek().copied() {
                Some('[') => {
                    chars.next();
                    for next in chars.by_ref() {
                        if ('\u{40}'..='\u{7e}').contains(&next) {
                            break;
                        }
                    }
                }
                Some(_) => {
                    chars.next();
                }
                None => {}
            }
        } else {
            out.push(character);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostics_redact_tokens_and_url_credentials() {
        let input = DiagnosticsInput {
            app_version: "0.4.0".into(),
            os: "windows x86_64".into(),
            server_version: Some("2.1.0".into()),
            connection_kind: "Saved HTTP endpoint".into(),
            connection_target: Some(
                "https://alice:hunter2@example.com:8443/v1?token=sk-live-abcdef123456&x=1#frag"
                    .into(),
            ),
            connection_state: "Ready".into(),
            config_dir: Some("/home/alice/.config/rustchamber".into()),
            index_summary: Some("3 sessions · 12 messages".into()),
            log_lines: vec![
                "GET /api/session Authorization: Bearer eyJhbGciOiJIUzI1NiJ9.payload.sig".into(),
                "export GITHUB_TOKEN=ghp_abcdefghijklmnopqrstuvwxyz0123456789".into(),
                "connect password=hunter2 host=127.0.0.1".into(),
                "api_key=abcd1234 request ok".into(),
                "desktop notifications ready".into(),
            ],
        };
        let text = build_diagnostics(&input);
        assert!(text.contains("RustChamber diagnostics"));
        assert!(text.contains("App version: 0.4.0"));
        assert!(text.contains("Server version: 2.1.0"));
        assert!(text.contains("Connection kind: Saved HTTP endpoint"));
        assert!(text.contains("https://example.com:8443/v1"));
        assert!(text.contains("desktop notifications ready"));
        for secret in [
            "hunter2",
            "sk-live-abcdef123456",
            "eyJhbGciOiJIUzI1NiJ9",
            "ghp_abcdefghijklmnopqrstuvwxyz",
            "abcd1234",
            "frag",
        ] {
            assert!(!text.contains(secret), "leaked {secret} in:\n{text}");
        }
    }

    #[test]
    fn diagnostics_work_offline_and_without_logs() {
        let input = DiagnosticsInput {
            app_version: "0.4.0".into(),
            os: "linux x86_64".into(),
            server_version: None,
            connection_kind: "Managed local server".into(),
            connection_target: None,
            connection_state: "Disconnected".into(),
            config_dir: None,
            index_summary: None,
            log_lines: Vec::new(),
        };
        let text = build_diagnostics(&input);
        assert!(text.contains("Server version: Unknown"));
        assert!(text.contains("Connection state: Disconnected"));
        assert!(text.contains("Config folder: unavailable"));
        assert!(text.contains("(no log lines captured yet)"));
    }

    #[test]
    fn log_buffer_is_bounded_and_strips_ansi() {
        clear_recent_logs();
        for index in 0..(RECENT_LOG_LIMIT + 10) {
            push_log_line(&format!("\u{1b}[31mline {index}\u{1b}[0m\n"));
        }
        let lines = recent_log_lines();
        assert_eq!(lines.len(), RECENT_LOG_LIMIT);
        assert!(lines[0].contains("line 10"));
        assert!(!lines[0].contains('\u{1b}'));
        assert!(
            lines
                .last()
                .unwrap()
                .contains(&format!("line {}", RECENT_LOG_LIMIT + 9))
        );
        clear_recent_logs();
    }
}

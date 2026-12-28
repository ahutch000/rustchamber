//! Shared worktree data passed between the backend and the UI, plus helpers
//! for setup/teardown command lists and audit redaction.

use rchamber_git::WorktreeCheckout;

/// Result of listing a repository's checkouts and branches.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorktreeListing {
    pub root: String,
    pub checkouts: Vec<WorktreeCheckout>,
    pub branches: Vec<String>,
    pub current_branch: Option<String>,
    pub head_sha: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorktreeCreatedInfo {
    pub path: String,
    pub branch: String,
    pub head: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorktreeArchiveInfo {
    pub path: String,
    pub head_sha: Option<String>,
    pub dirty_count: usize,
    pub removed: bool,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WorktreeCheckInfo {
    pub dirty: bool,
    pub count: usize,
    pub branch: Option<String>,
    pub head: Option<String>,
}

/// Splits a multi-line command list from a settings textarea into trimmed,
/// non-empty lines.
pub fn parse_command_lines(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(str::to_string)
        .collect()
}

/// Formats command lines back into textarea text.
pub fn command_lines_text(lines: &[String]) -> String {
    lines.join("\n")
}

/// Flags whose following value (or inline `=value`) is sensitive and must be
/// redacted before a command is written to the audit log.
const SENSITIVE_FLAGS: &[&str] = &[
    "token",
    "password",
    "passwd",
    "secret",
    "api-key",
    "apikey",
    "api_key",
    "auth",
    "authorization",
    "header",
    "key",
    "credential",
    "credentials",
    "bearer",
    "passphrase",
    "cookie",
];

const REDACTED: &str = "[redacted]";

fn sensitive_flag(flag: &str) -> bool {
    let name = flag.trim_start_matches('-').to_ascii_lowercase();
    if name.is_empty() {
        return false;
    }
    SENSITIVE_FLAGS
        .iter()
        .any(|sensitive| name == *sensitive || name.ends_with(sensitive))
}

fn sensitive_env(name: &str) -> bool {
    let upper = name.to_ascii_uppercase();
    [
        "TOKEN",
        "SECRET",
        "PASSWORD",
        "PASSWD",
        "API_KEY",
        "APIKEY",
        "AUTH",
        "CREDENTIAL",
    ]
    .iter()
    .any(|needle| upper.contains(needle))
}

/// Splits a shell-ish command into whitespace-separated words while keeping
/// quoted segments together. Quotes are preserved in the returned pieces so
/// redaction does not reformat the command.
fn split_words(command: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    for ch in command.chars() {
        if let Some(active) = quote {
            current.push(ch);
            if ch == active {
                quote = None;
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
            current.push(ch);
            continue;
        }
        if ch.is_whitespace() {
            if !current.is_empty() {
                words.push(std::mem::take(&mut current));
            }
        } else {
            current.push(ch);
        }
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

/// Redacts secret-looking flag values and environment assignments from a
/// command line before it is recorded in the audit log.
pub fn redact_command(command: &str) -> String {
    let words = split_words(command);
    let mut output: Vec<String> = Vec::with_capacity(words.len());
    let mut redact_next = false;
    for word in words {
        if redact_next {
            output.push(REDACTED.to_string());
            redact_next = false;
            continue;
        }
        // `--flag=value` form.
        if word.starts_with('-') {
            if let Some((flag, _value)) = word.split_once('=')
                && sensitive_flag(flag)
            {
                output.push(format!("{flag}={REDACTED}"));
                continue;
            }
            output.push(word.clone());
            if sensitive_flag(&word) {
                redact_next = true;
            }
            continue;
        }
        // `KEY=value` environment assignment.
        if let Some((name, value)) = word.split_once('=')
            && !name.is_empty()
            && name
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
            && sensitive_env(name)
            && !value.is_empty()
        {
            output.push(format!("{name}={REDACTED}"));
            continue;
        }
        // Userinfo in a URL (`scheme://user:password@host`).
        if let Some(scheme) = word.find("://")
            && let Some(at) = word[scheme + 3..].find('@')
        {
            let authority = &word[scheme + 3..scheme + 3 + at];
            if let Some(colon) = authority.find(':') {
                let user = &authority[..colon];
                let redacted = format!(
                    "{}{user}:{REDACTED}@{}",
                    &word[..scheme + 3],
                    &word[scheme + 3 + at + 1..]
                );
                output.push(redacted);
                continue;
            }
        }
        output.push(word);
    }
    output.join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn command_lists_roundtrip_lines() {
        let lines = parse_command_lines("  npm install \n\n npm run build\r\n");
        assert_eq!(lines, vec!["npm install", "npm run build"]);
        assert_eq!(command_lines_text(&lines), "npm install\nnpm run build");
        assert!(parse_command_lines("  \n\t").is_empty());
    }

    #[test]
    fn redaction_masks_flags_env_and_url_passwords() {
        assert_eq!(
            redact_command("deploy --token abc123 --verbose"),
            "deploy --token [redacted] --verbose"
        );
        assert_eq!(
            redact_command("tool --api-key=xyz --password \"hunter 2\""),
            "tool --api-key=[redacted] --password [redacted]"
        );
        assert_eq!(
            redact_command("API_TOKEN=secret npm run build"),
            "API_TOKEN=[redacted] npm run build"
        );
        assert_eq!(
            redact_command("git clone https://user:pass@example.com/repo"),
            "git clone https://user:[redacted]@example.com/repo"
        );
        assert_eq!(
            redact_command("npm run build -- --watch"),
            "npm run build -- --watch"
        );
    }
}

//! Read-only scanning and consented, backed-up edits of the managed local
//! OpenCode configuration (`opencode.json` / `opencode.jsonc`).
//!
//! Reads are JSONC tolerant (line/block comments and trailing commas) and
//! never write anything. Writes are prepared as a [`ConfigEditPlan`] first so
//! the UI can show the exact file, key and a masked diff, then applied as a
//! backup copy followed by an atomic rename. A failed edit never touches the
//! existing file.
//!
//! Only the local machine is ever touched: remote/SSH configs are out of
//! scope and the backend refuses writes when a remote connection is active.

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rchamber_trust::{
    ProjectConfigFingerprint, ProjectConfigStatus, ProjectTrustStore, REDACTED, redact_text,
    redact_value, sensitive_key,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::integrations::Integration;

/// Marker embedded in backup file names next to the config file.
pub const BACKUP_MARKER: &str = ".rchamber-backup-";
/// Suffix of backup files.
pub const BACKUP_SUFFIX: &str = ".bak";
pub const MAX_CONFIG_BYTES: usize = 2 * 1024 * 1024;

/// Which OpenCode config file an operation targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ConfigScope {
    /// `~/.config/opencode/opencode.json(c)` (or `$OPENCODE_CONFIG_DIR`).
    Global,
    /// `<project>/.opencode/opencode.json(c)`.
    Project,
}

impl ConfigScope {
    pub fn label(self) -> &'static str {
        match self {
            Self::Global => "Global config",
            Self::Project => "Project config",
        }
    }

    pub fn key(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Project => "project",
        }
    }
}

/// Typed config failure. Messages never include config values or secrets.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ConfigError {
    #[error("no home directory is available for the global OpenCode config")]
    NoConfigDir,
    #[error("no local project is active, so the project OpenCode config cannot be located")]
    NoProject,
    #[error("could not read {path}: {message}")]
    Read { path: String, message: String },
    #[error("could not write {path}: {message}")]
    Write { path: String, message: String },
    #[error("{path} is not a valid OpenCode config: {message}")]
    InvalidConfig { path: String, message: String },
    #[error("{key} is not present in {path}")]
    NotConfigured { key: String, path: String },
    #[error("{0}")]
    InvalidEntry(String),
    #[error("{0}")]
    InvalidBackup(String),
}

fn display_path(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

fn read_error(path: &Path, error: std::io::Error) -> ConfigError {
    ConfigError::Read {
        path: display_path(path),
        message: error.to_string(),
    }
}

fn write_error(path: &Path, message: impl Into<String>) -> ConfigError {
    ConfigError::Write {
        path: display_path(path),
        message: message.into(),
    }
}

// ---------------------------------------------------------------------------
// Paths
// ---------------------------------------------------------------------------

/// Default OpenCode config folder: `$OPENCODE_CONFIG_DIR`, else
/// `$XDG_CONFIG_HOME/opencode`, else `~/.config/opencode`.
pub fn opencode_config_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("OPENCODE_CONFIG_DIR").filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    if let Some(dir) = std::env::var_os("XDG_CONFIG_HOME").filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(dir).join("opencode"));
    }
    directories::BaseDirs::new().map(|base| base.home_dir().join(".config").join("opencode"))
}

/// Resolve which config file inside `dir` an edit should target: an existing
/// `opencode.json` wins, then an existing `opencode.jsonc`, else a new
/// `opencode.json` is chosen.
pub fn resolve_config_path_in(dir: &Path) -> PathBuf {
    let json = dir.join("opencode.json");
    if json.is_file() {
        return json;
    }
    let jsonc = dir.join("opencode.jsonc");
    if jsonc.is_file() {
        return jsonc;
    }
    json
}

/// Path of the global config file (existing or intended).
pub fn global_config_path() -> Option<PathBuf> {
    opencode_config_dir().map(|dir| resolve_config_path_in(&dir))
}

/// Directory holding a project's `.opencode` config files.
pub fn project_config_dir(project_dir: &Path) -> PathBuf {
    project_dir.join(".opencode")
}

/// Path of a project's config file (existing or intended).
pub fn project_config_path(project_dir: &Path) -> PathBuf {
    resolve_config_path_in(&project_config_dir(project_dir))
}

/// Resolve the exact file path for `scope`.
pub fn target_path(scope: ConfigScope, project_dir: Option<&Path>) -> Result<PathBuf, ConfigError> {
    match scope {
        ConfigScope::Global => global_config_path().ok_or(ConfigError::NoConfigDir),
        ConfigScope::Project => {
            let project = project_dir
                .filter(|path| !path.as_os_str().is_empty())
                .ok_or(ConfigError::NoProject)?;
            Ok(project_config_path(project))
        }
    }
}

// ---------------------------------------------------------------------------
// JSONC
// ---------------------------------------------------------------------------

/// Strip `//` and `/* */` comments and trailing commas from JSONC text while
/// preserving string literals (URLs such as `https://…` are left intact).
pub fn strip_jsonc(input: &str) -> Result<String, String> {
    let input = input.strip_prefix('\u{feff}').unwrap_or(input);
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut index = 0;
    let mut in_string = false;
    let mut escaped = false;
    while index < chars.len() {
        let current = chars[index];
        if in_string {
            out.push(current);
            if escaped {
                escaped = false;
            } else if current == '\\' {
                escaped = true;
            } else if current == '"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        if current == '"' {
            in_string = true;
            out.push(current);
            index += 1;
            continue;
        }
        if current == '/' && chars.get(index + 1) == Some(&'/') {
            index += 2;
            while index < chars.len() && chars[index] != '\n' {
                index += 1;
            }
            continue;
        }
        if current == '/' && chars.get(index + 1) == Some(&'*') {
            index += 2;
            let mut closed = false;
            while index < chars.len() {
                if chars[index] == '*' && chars.get(index + 1) == Some(&'/') {
                    index += 2;
                    closed = true;
                    break;
                }
                if chars[index] == '\n' {
                    out.push('\n');
                }
                index += 1;
            }
            if !closed {
                return Err("unterminated block comment".into());
            }
            out.push(' ');
            continue;
        }
        out.push(current);
        index += 1;
    }

    let chars: Vec<char> = out.chars().collect();
    let mut cleaned = String::with_capacity(out.len());
    let mut in_string = false;
    let mut escaped = false;
    let mut pending_comma: Option<usize> = None;
    for current in chars {
        if in_string {
            cleaned.push(current);
            if escaped {
                escaped = false;
            } else if current == '\\' {
                escaped = true;
            } else if current == '"' {
                in_string = false;
            }
            continue;
        }
        match current {
            '"' => {
                in_string = true;
                pending_comma = None;
                cleaned.push(current);
            }
            ',' => {
                pending_comma = Some(cleaned.len());
                cleaned.push(current);
            }
            '}' | ']' => {
                if let Some(position) = pending_comma.take() {
                    cleaned.remove(position);
                }
                cleaned.push(current);
            }
            ' ' | '\t' | '\r' | '\n' => cleaned.push(current),
            _ => {
                pending_comma = None;
                cleaned.push(current);
            }
        }
    }
    Ok(cleaned)
}

/// Parse JSONC config text into a root object. An empty (or comment-only)
/// file is treated as `{}`.
pub fn parse_config_text(text: &str) -> Result<Map<String, Value>, String> {
    let stripped = strip_jsonc(text)?;
    if stripped.trim().is_empty() {
        return Ok(Map::new());
    }
    let value: Value =
        serde_json::from_str(&stripped).map_err(|error| format!("invalid JSON: {error}"))?;
    match value {
        Value::Object(map) => Ok(map),
        _ => Err("the config root must be a JSON object".into()),
    }
}

/// SHA-256 hex of raw bytes.
pub fn hash_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = String::with_capacity(digest.len() * 2);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

// ---------------------------------------------------------------------------
// Read-only scanning
// ---------------------------------------------------------------------------

/// One `mcp.<id>` entry found in a config file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpSummary {
    pub id: String,
    /// `remote`, `local` or `unknown`.
    pub kind: String,
    /// Remote URL with any credentials/query secrets redacted.
    pub url: Option<String>,
    pub enabled: bool,
    pub has_headers: bool,
}

impl McpSummary {
    pub fn kind_label(&self) -> &'static str {
        match self.kind.as_str() {
            "remote" => "Remote",
            "local" => "Local",
            _ => "Unknown",
        }
    }
}

/// Read-only summary of one config file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigFileScan {
    pub path: PathBuf,
    pub exists: bool,
    /// Parse/read error; when set there are no parsed entries.
    pub error: Option<String>,
    pub mcp: Vec<McpSummary>,
    pub plugins: Vec<String>,
    /// SHA-256 of the raw file bytes (`hash_bytes(b"")` when missing).
    pub hash: String,
}

impl ConfigFileScan {
    pub fn has_mcp(&self, id: &str) -> bool {
        self.mcp.iter().any(|entry| entry.id == id)
    }

    pub fn mcp_ids(&self) -> Vec<String> {
        self.mcp.iter().map(|entry| entry.id.clone()).collect()
    }

    /// True when the file exists and could be parsed.
    pub fn readable(&self) -> bool {
        self.exists && self.error.is_none()
    }
}

fn summarize_scan(path: &Path, bytes: &[u8]) -> ConfigFileScan {
    let hash = hash_bytes(bytes);
    let text = match std::str::from_utf8(bytes) {
        Ok(text) => text,
        Err(_) => {
            return ConfigFileScan {
                path: path.to_path_buf(),
                exists: true,
                error: Some("the file is not valid UTF-8".into()),
                mcp: Vec::new(),
                plugins: Vec::new(),
                hash,
            };
        }
    };
    let map = match parse_config_text(text) {
        Ok(map) => map,
        Err(message) => {
            return ConfigFileScan {
                path: path.to_path_buf(),
                exists: true,
                error: Some(message),
                mcp: Vec::new(),
                plugins: Vec::new(),
                hash,
            };
        }
    };
    let mut mcp = Vec::new();
    if let Some(entries) = map.get("mcp").and_then(Value::as_object) {
        let mut ids: Vec<&String> = entries.keys().collect();
        ids.sort();
        for id in ids {
            let value = &entries[id];
            let object = value.as_object();
            let kind = match object
                .and_then(|object| object.get("type"))
                .and_then(Value::as_str)
            {
                Some("remote") => "remote",
                Some("local") => "local",
                _ if object.is_some_and(|object| object.contains_key("command")) => "local",
                _ => "unknown",
            };
            let url = object
                .and_then(|object| object.get("url"))
                .and_then(Value::as_str)
                .map(redact_text);
            let enabled = object
                .and_then(|object| object.get("enabled"))
                .and_then(Value::as_bool)
                .unwrap_or(true);
            let has_headers = object
                .and_then(|object| object.get("headers"))
                .is_some_and(Value::is_object);
            mcp.push(McpSummary {
                id: id.clone(),
                kind: kind.into(),
                url,
                enabled,
                has_headers,
            });
        }
    }
    let mut plugins = Vec::new();
    match map.get("plugin") {
        Some(Value::Array(items)) => {
            for item in items {
                if let Some(text) = item.as_str() {
                    plugins.push(redact_text(text));
                }
            }
        }
        Some(Value::String(text)) => plugins.push(redact_text(text)),
        _ => {}
    }
    ConfigFileScan {
        path: path.to_path_buf(),
        exists: true,
        error: None,
        mcp,
        plugins,
        hash,
    }
}

/// Scan one config file without writing anything.
pub fn scan_config_file(path: &Path) -> ConfigFileScan {
    let empty_hash = hash_bytes(b"");
    if let Ok(metadata) = fs::metadata(path)
        && metadata.is_file()
        && metadata.len() > MAX_CONFIG_BYTES as u64
    {
        return ConfigFileScan {
            path: path.to_path_buf(),
            exists: true,
            error: Some(format!(
                "the file is larger than {} KiB and was not parsed",
                MAX_CONFIG_BYTES / 1024
            )),
            mcp: Vec::new(),
            plugins: Vec::new(),
            hash: empty_hash,
        };
    }
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return ConfigFileScan {
                path: path.to_path_buf(),
                exists: false,
                error: None,
                mcp: Vec::new(),
                plugins: Vec::new(),
                hash: empty_hash,
            };
        }
        Err(error) => {
            return ConfigFileScan {
                path: path.to_path_buf(),
                exists: true,
                error: Some(format!("could not read the file: {error}")),
                mcp: Vec::new(),
                plugins: Vec::new(),
                hash: empty_hash,
            };
        }
    };
    if bytes.len() > MAX_CONFIG_BYTES {
        return ConfigFileScan {
            path: path.to_path_buf(),
            exists: true,
            error: Some(format!(
                "the file is larger than {} KiB and was not parsed",
                MAX_CONFIG_BYTES / 1024
            )),
            mcp: Vec::new(),
            plugins: Vec::new(),
            hash: hash_bytes(&bytes),
        };
    }
    summarize_scan(path, &bytes)
}

/// Read-only scan of the local global config plus the active project's config.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LocalScan {
    pub config_dir: Option<PathBuf>,
    pub global: Option<ConfigFileScan>,
    pub project: Option<ConfigFileScan>,
    /// Set when the global config folder cannot be resolved.
    pub error: Option<String>,
}

impl LocalScan {
    /// True when `id` appears as an MCP server in any scanned config.
    pub fn has_mcp(&self, id: &str) -> bool {
        self.global.as_ref().is_some_and(|scan| scan.has_mcp(id))
            || self.project.as_ref().is_some_and(|scan| scan.has_mcp(id))
    }
}

/// Read-only local scan. Passing a project directory also scans its config.
pub fn scan_local(project_dir: Option<&Path>) -> LocalScan {
    let config_dir = opencode_config_dir();
    let global = config_dir
        .as_ref()
        .map(|dir| scan_config_file(&resolve_config_path_in(dir)));
    let project = project_dir
        .filter(|path| !path.as_os_str().is_empty())
        .map(|dir| scan_config_file(&project_config_path(dir)));
    let error = if config_dir.is_none() {
        Some("No home directory was found, so the global OpenCode config cannot be located.".into())
    } else {
        None
    };
    LocalScan {
        config_dir,
        global,
        project,
        error,
    }
}

/// Trust fingerprint of a project's local OpenCode config.
pub fn fingerprint_from_scan(scan: &ConfigFileScan) -> ProjectConfigFingerprint {
    ProjectConfigFingerprint {
        path: display_path(&scan.path),
        hash: scan.hash.clone(),
        mcp_servers: scan.mcp_ids(),
        plugins: scan.plugins.clone(),
    }
}

/// Scan a project config and evaluate it against the trust store.
pub fn evaluate_project(
    project_dir: &Path,
    project_key: &str,
    trust: &ProjectTrustStore,
) -> (ConfigFileScan, ProjectConfigStatus) {
    let scan = scan_config_file(&project_config_path(project_dir));
    let status = trust.evaluate(project_key, &fingerprint_from_scan(&scan));
    (scan, status)
}

/// Gate for writes into a project config: the exact current config hash must
/// have an explicit Trusted decision. Returns the fingerprint or a visible
/// reason explaining why the write is blocked.
pub fn check_project_write(
    project_dir: &Path,
    project_key: &str,
    trust: &ProjectTrustStore,
) -> Result<ProjectConfigFingerprint, String> {
    let scan = scan_config_file(&project_config_path(project_dir));
    let fingerprint = fingerprint_from_scan(&scan);
    if let Some(error) = &scan.error {
        return Err(format!(
            "This project's OpenCode config cannot be parsed ({error}). Fix it before writing to it."
        ));
    }
    let status = trust.evaluate(project_key, &fingerprint);
    match status.write_block_reason() {
        Some(reason) => Err(reason),
        None => Ok(fingerprint),
    }
}

// ---------------------------------------------------------------------------
// Masking + diff
// ---------------------------------------------------------------------------

/// Mask values under credential-looking keys (and every header value) so a
/// preview or diff never shows secrets.
pub fn mask_config(value: &Value) -> Value {
    mask_config_inner(value, None)
}

fn mask_config_inner(value: &Value, parent_key: Option<&str>) -> Value {
    match value {
        Value::Object(map) => {
            let in_headers = parent_key.is_some_and(|key| key.eq_ignore_ascii_case("headers"));
            Value::Object(
                map.iter()
                    .map(|(key, item)| {
                        let masked = if in_headers || sensitive_key(key) {
                            match item {
                                Value::Null => Value::Null,
                                _ => Value::String(REDACTED.to_string()),
                            }
                        } else {
                            mask_config_inner(item, Some(key))
                        };
                        (key.clone(), masked)
                    })
                    .collect(),
            )
        }
        Value::Array(items) => Value::Array(
            items
                .iter()
                .map(|item| mask_config_inner(item, parent_key))
                .collect(),
        ),
        other => redact_value(other),
    }
}

fn pretty(value: &Value) -> String {
    serde_json::to_string_pretty(value).unwrap_or_default()
}

/// One line of a readable diff.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DiffKind {
    Same,
    Added,
    Removed,
}

/// One masked diff line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffKind,
    pub text: String,
}

impl DiffLine {
    pub fn marker(&self) -> &'static str {
        match self.kind {
            DiffKind::Same => " ",
            DiffKind::Added => "+",
            DiffKind::Removed => "-",
        }
    }
}

/// Line-based LCS diff of two texts. Large inputs fall back to remove-all /
/// add-all so memory stays bounded.
pub fn line_diff(before: &str, after: &str) -> Vec<DiffLine> {
    let left: Vec<&str> = if before.is_empty() {
        Vec::new()
    } else {
        before.lines().collect()
    };
    let right: Vec<&str> = if after.is_empty() {
        Vec::new()
    } else {
        after.lines().collect()
    };
    let mut lines = Vec::new();
    if left.len().saturating_mul(right.len()) > 4_000_000 {
        lines.extend(left.iter().map(|text| DiffLine {
            kind: DiffKind::Removed,
            text: (*text).to_string(),
        }));
        lines.extend(right.iter().map(|text| DiffLine {
            kind: DiffKind::Added,
            text: (*text).to_string(),
        }));
        return lines;
    }
    let rows = left.len() + 1;
    let cols = right.len() + 1;
    let mut table = vec![0u32; rows * cols];
    for i in (0..left.len()).rev() {
        for j in (0..right.len()).rev() {
            table[i * cols + j] = if left[i] == right[j] {
                table[(i + 1) * cols + j + 1] + 1
            } else {
                table[(i + 1) * cols + j].max(table[i * cols + j + 1])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < left.len() && j < right.len() {
        if left[i] == right[j] {
            lines.push(DiffLine {
                kind: DiffKind::Same,
                text: left[i].to_string(),
            });
            i += 1;
            j += 1;
        } else if table[(i + 1) * cols + j] >= table[i * cols + j + 1] {
            lines.push(DiffLine {
                kind: DiffKind::Removed,
                text: left[i].to_string(),
            });
            i += 1;
        } else {
            lines.push(DiffLine {
                kind: DiffKind::Added,
                text: right[j].to_string(),
            });
            j += 1;
        }
    }
    while i < left.len() {
        lines.push(DiffLine {
            kind: DiffKind::Removed,
            text: left[i].to_string(),
        });
        i += 1;
    }
    while j < right.len() {
        lines.push(DiffLine {
            kind: DiffKind::Added,
            text: right[j].to_string(),
        });
        j += 1;
    }
    lines
}

// ---------------------------------------------------------------------------
// Preview + apply
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EditOperation {
    Install,
    Replace,
    Uninstall,
    Restore,
}

impl EditOperation {
    pub fn label(self) -> &'static str {
        match self {
            Self::Install => "Install",
            Self::Replace => "Replace",
            Self::Uninstall => "Remove",
            Self::Restore => "Restore backup",
        }
    }

    pub fn audit_verb(self) -> &'static str {
        match self {
            Self::Install | Self::Replace => "installed",
            Self::Uninstall => "removed",
            Self::Restore => "restored",
        }
    }
}

/// Everything the consent sheet shows before a config write happens.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigEditPlan {
    pub scope: ConfigScope,
    pub path: PathBuf,
    /// Primary config key, e.g. `mcp.github`.
    pub key: String,
    /// Every key added, replaced or removed.
    pub keys: Vec<String>,
    pub operation: EditOperation,
    /// True when the config file existed before this edit (a backup is made).
    pub existed_before: bool,
    /// Set when rewriting normalizes comments/formatting of the existing file.
    pub normalized_notice: Option<String>,
    /// Masked before/after text and their line diff.
    pub diff: Vec<DiffLine>,
    pub before: String,
    pub after: String,
}

impl ConfigEditPlan {
    pub fn has_changes(&self) -> bool {
        self.diff.iter().any(|line| line.kind != DiffKind::Same)
    }
}

/// Result of an applied edit.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigEditOutcome {
    pub scope: ConfigScope,
    pub path: PathBuf,
    pub key: String,
    pub keys: Vec<String>,
    pub operation: EditOperation,
    pub existed_before: bool,
    pub backup: Option<PathBuf>,
}

#[derive(Debug)]
struct BuiltEdit {
    plan: ConfigEditPlan,
    new_text: String,
    original_bytes: Option<Vec<u8>>,
}

fn validate_mcp_id(id: &str) -> Result<(), ConfigError> {
    if id.is_empty()
        || id.len() > 40
        || id.starts_with('-')
        || id.ends_with('-')
        || !id.chars().all(|character| {
            character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-'
        })
    {
        return Err(ConfigError::InvalidEntry(format!(
            "\"{id}\" is not a valid MCP server key"
        )));
    }
    Ok(())
}

fn build_install(
    scope: ConfigScope,
    path: &Path,
    entry: &Integration,
) -> Result<BuiltEdit, ConfigError> {
    validate_mcp_id(&entry.id)?;
    let (existed, raw, mut map) = read_existing(path)?;
    let before_value = Value::Object(map.clone());
    let key = format!("mcp.{}", entry.id);
    let replace = map
        .get("mcp")
        .and_then(Value::as_object)
        .is_some_and(|mcp| mcp.contains_key(&entry.id));
    if let Some(existing) = map.get("mcp")
        && !existing.is_object()
    {
        return Err(ConfigError::InvalidConfig {
            path: display_path(path),
            message: "the existing mcp value is not an object".into(),
        });
    }
    let mcp = map
        .entry("mcp")
        .or_insert_with(|| Value::Object(Map::new()))
        .as_object_mut()
        .ok_or_else(|| ConfigError::InvalidConfig {
            path: display_path(path),
            message: "the existing mcp value is not an object".into(),
        })?;
    mcp.insert(entry.id.clone(), entry.config_value());
    let operation = if replace {
        EditOperation::Replace
    } else {
        EditOperation::Install
    };
    let after_value = Value::Object(map);
    let new_text = format!("{}\n", pretty(&after_value));
    let normalized_notice = normalize_notice(existed, &raw, &before_value);
    let before_masked = pretty(&mask_config(&before_value));
    let after_masked = pretty(&mask_config(&after_value));
    let diff = line_diff(&before_masked, &after_masked);
    Ok(BuiltEdit {
        plan: ConfigEditPlan {
            scope,
            path: path.to_path_buf(),
            key,
            keys: vec![format!("mcp.{}", entry.id)],
            operation,
            existed_before: existed,
            normalized_notice,
            diff,
            before: before_masked,
            after: after_masked,
        },
        new_text,
        original_bytes: existed.then(|| raw.into_bytes()),
    })
}

fn build_uninstall(scope: ConfigScope, path: &Path, id: &str) -> Result<BuiltEdit, ConfigError> {
    validate_mcp_id(id)?;
    let (existed, raw, mut map) = read_existing(path)?;
    let key = format!("mcp.{id}");
    if !existed {
        return Err(ConfigError::NotConfigured {
            key,
            path: display_path(path),
        });
    }
    let before_value = Value::Object(map.clone());
    let Some(mcp) = map.get_mut("mcp").and_then(Value::as_object_mut) else {
        return Err(ConfigError::NotConfigured {
            key,
            path: display_path(path),
        });
    };
    if mcp.remove(id).is_none() {
        return Err(ConfigError::NotConfigured {
            key,
            path: display_path(path),
        });
    }
    let mut keys = vec![format!("mcp.{id}")];
    if mcp.is_empty() {
        map.remove("mcp");
        keys.push("mcp".into());
    }
    let after_value = Value::Object(map);
    let new_text = format!("{}\n", pretty(&after_value));
    let normalized_notice = normalize_notice(existed, &raw, &before_value);
    let before_masked = pretty(&mask_config(&before_value));
    let after_masked = pretty(&mask_config(&after_value));
    let diff = line_diff(&before_masked, &after_masked);
    Ok(BuiltEdit {
        plan: ConfigEditPlan {
            scope,
            path: path.to_path_buf(),
            key,
            keys,
            operation: EditOperation::Uninstall,
            existed_before: existed,
            normalized_notice,
            diff,
            before: before_masked,
            after: after_masked,
        },
        new_text,
        original_bytes: Some(raw.into_bytes()),
    })
}

fn normalize_notice(existed: bool, raw: &str, before: &Value) -> Option<String> {
    if !existed {
        return None;
    }
    let canonical = format!("{}\n", pretty(before));
    (raw != canonical).then(|| {
        "Comments and formatting in the existing file are normalized when RustChamber rewrites it. A backup of the current file is created first.".into()
    })
}

fn read_existing(path: &Path) -> Result<(bool, String, Map<String, Value>), ConfigError> {
    let bytes = match fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok((false, String::new(), Map::new()));
        }
        Err(error) => return Err(read_error(path, error)),
    };
    if bytes.len() > MAX_CONFIG_BYTES {
        return Err(ConfigError::InvalidConfig {
            path: display_path(path),
            message: format!("the file is larger than {} KiB", MAX_CONFIG_BYTES / 1024),
        });
    }
    let raw = String::from_utf8(bytes).map_err(|_| ConfigError::InvalidConfig {
        path: display_path(path),
        message: "the file is not valid UTF-8".into(),
    })?;
    let map = parse_config_text(&raw).map_err(|message| ConfigError::InvalidConfig {
        path: display_path(path),
        message,
    })?;
    Ok((true, raw, map))
}

/// Preview installing (or replacing) a curated remote MCP server. Read-only.
pub fn preview_install(
    scope: ConfigScope,
    project_dir: Option<&Path>,
    entry: &Integration,
) -> Result<ConfigEditPlan, ConfigError> {
    let path = target_path(scope, project_dir)?;
    Ok(build_install(scope, &path, entry)?.plan)
}

/// Preview removing `mcp.<id>`. Read-only.
pub fn preview_uninstall(
    scope: ConfigScope,
    project_dir: Option<&Path>,
    id: &str,
) -> Result<ConfigEditPlan, ConfigError> {
    let path = target_path(scope, project_dir)?;
    Ok(build_uninstall(scope, &path, id)?.plan)
}

/// Install a curated remote MCP server: refresh plan from disk, back up the
/// existing file, write atomically. On any failure the existing file is
/// untouched.
pub fn apply_install(
    scope: ConfigScope,
    project_dir: Option<&Path>,
    entry: &Integration,
    now_ms: i64,
) -> Result<ConfigEditOutcome, ConfigError> {
    let path = target_path(scope, project_dir)?;
    let built = build_install(scope, &path, entry)?;
    commit_edit(&built, now_ms)
}

/// Remove `mcp.<id>` with the same backup + atomic guarantees.
pub fn apply_uninstall(
    scope: ConfigScope,
    project_dir: Option<&Path>,
    id: &str,
    now_ms: i64,
) -> Result<ConfigEditOutcome, ConfigError> {
    let path = target_path(scope, project_dir)?;
    let built = build_uninstall(scope, &path, id)?;
    commit_edit(&built, now_ms)
}

fn commit_edit(built: &BuiltEdit, now_ms: i64) -> Result<ConfigEditOutcome, ConfigError> {
    let plan = &built.plan;
    let backup = if plan.existed_before {
        let bytes = built.original_bytes.as_deref().unwrap_or_default();
        let backup_path = unique_backup_path(&plan.path, now_ms);
        write_new_file(&backup_path, bytes)?;
        Some(backup_path)
    } else {
        None
    };
    atomic_write(&plan.path, built.new_text.as_bytes())?;
    Ok(ConfigEditOutcome {
        scope: plan.scope,
        path: plan.path.clone(),
        key: plan.key.clone(),
        keys: plan.keys.clone(),
        operation: plan.operation,
        existed_before: plan.existed_before,
        backup,
    })
}

fn write_new_file(path: &Path, bytes: &[u8]) -> Result<(), ConfigError> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    let mut file = options
        .open(path)
        .map_err(|error| write_error(path, format!("could not create the backup: {error}")))?;
    let result = (|| -> std::io::Result<()> {
        file.write_all(bytes)?;
        file.sync_all()
    })();
    if let Err(error) = result {
        let _ = fs::remove_file(path);
        return Err(write_error(
            path,
            format!("could not write the backup: {error}"),
        ));
    }
    Ok(())
}

fn atomic_write(path: &Path, bytes: &[u8]) -> Result<(), ConfigError> {
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)
        .map_err(|error| write_error(path, format!("could not create the folder: {error}")))?;
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("opencode.json");
    let tmp = parent.join(format!(".{name}.tmp-{}-{stamp}", std::process::id()));
    let result = (|| -> std::io::Result<()> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true);
        let mut file = options.open(&tmp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp, path)
    })();
    if let Err(error) = result {
        let _ = fs::remove_file(&tmp);
        return Err(write_error(
            path,
            format!("the file was left unchanged: {error}"),
        ));
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Backups
// ---------------------------------------------------------------------------

fn backup_prefix(path: &Path) -> Option<String> {
    let name = path.file_name()?.to_str()?;
    Some(format!("{name}{BACKUP_MARKER}"))
}

fn backup_stamp(now_ms: i64) -> String {
    chrono::DateTime::from_timestamp_millis(now_ms)
        .unwrap_or_else(|| chrono::DateTime::from_timestamp_millis(0).unwrap_or_default())
        .format("%Y%m%d-%H%M%S-%3f")
        .to_string()
}

fn unique_backup_path(path: &Path, now_ms: i64) -> PathBuf {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("opencode.json");
    let base = format!(
        "{name}{BACKUP_MARKER}{}{BACKUP_SUFFIX}",
        backup_stamp(now_ms)
    );
    let mut candidate = parent.join(&base);
    let mut counter = 1u32;
    while candidate.exists() {
        let stem = base.strip_suffix(BACKUP_SUFFIX).unwrap_or(&base);
        candidate = parent.join(format!("{stem}-{counter}{BACKUP_SUFFIX}"));
        counter += 1;
    }
    candidate
}

/// Existing backups for `path`, newest first.
pub fn list_backups(path: &Path) -> Vec<PathBuf> {
    let Some(prefix) = backup_prefix(path) else {
        return Vec::new();
    };
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let Ok(entries) = fs::read_dir(parent) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .flatten()
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .filter_map(|entry| entry.file_name().to_str().map(str::to_string))
        .filter(|name| name.starts_with(&prefix) && name.ends_with(BACKUP_SUFFIX))
        .collect();
    names.sort();
    names.reverse();
    names.into_iter().map(|name| parent.join(name)).collect()
}

/// True when `name` is a plain file name of an existing backup of `path`.
pub fn is_backup_name(path: &Path, name: &str) -> bool {
    if name.is_empty() || name.contains(['/', '\\']) || name.contains("..") {
        return false;
    }
    backup_prefix(path)
        .is_some_and(|prefix| name.starts_with(&prefix) && name.ends_with(BACKUP_SUFFIX))
        && list_backups(path)
            .iter()
            .any(|backup| backup.file_name().and_then(|value| value.to_str()) == Some(name))
}

/// Restore a backup by plain file name. The current file is backed up first,
/// then the backup bytes are written atomically. Only backup files belonging
/// to this exact config path are accepted.
pub fn apply_restore(
    scope: ConfigScope,
    project_dir: Option<&Path>,
    backup_name: &str,
    now_ms: i64,
) -> Result<ConfigEditOutcome, ConfigError> {
    let path = target_path(scope, project_dir)?;
    let mut outcome = restore_backup_at(&path, backup_name, now_ms)?;
    outcome.scope = scope;
    Ok(outcome)
}

/// Restore a backup for an explicit config file path (shared by
/// [`apply_restore`] and tests).
pub fn restore_backup_at(
    path: &Path,
    backup_name: &str,
    now_ms: i64,
) -> Result<ConfigEditOutcome, ConfigError> {
    let path = path.to_path_buf();
    if !is_backup_name(&path, backup_name) {
        return Err(ConfigError::InvalidBackup(format!(
            "\"{backup_name}\" is not a backup of {}",
            display_path(&path)
        )));
    }
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let backup_path = parent.join(backup_name);
    let bytes = fs::read(&backup_path).map_err(|error| read_error(&backup_path, error))?;
    if bytes.len() > MAX_CONFIG_BYTES {
        return Err(ConfigError::InvalidBackup(format!(
            "{backup_name} is larger than {} KiB",
            MAX_CONFIG_BYTES / 1024
        )));
    }
    let existing = fs::read(&path).ok();
    let previous_backup = if let Some(existing_bytes) = existing {
        let previous = unique_backup_path(&path, now_ms);
        write_new_file(&previous, &existing_bytes)?;
        Some(previous)
    } else {
        None
    };
    atomic_write(&path, &bytes)?;
    Ok(ConfigEditOutcome {
        scope: ConfigScope::Global,
        path,
        key: backup_name.to_string(),
        keys: vec![backup_name.to_string()],
        operation: EditOperation::Restore,
        existed_before: true,
        backup: previous_backup,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::integrations::find;

    fn entry(id: &str) -> &'static Integration {
        find(id).expect("catalog entry")
    }

    #[test]
    fn jsonc_strips_comments_and_trailing_commas_but_keeps_strings() {
        use serde_json::json;
        let text = r#"
        {
            // line comment
            "$schema": "https://opencode.ai/config.json",
            /* block
               comment */
            "mcp": {
                "github": {
                    "type": "remote",
                    "url": "https://api.githubcopilot.com/mcp/", // trailing note
                    "enabled": true,
                },
            },
            "plugin": ["a",],
            "escaped": "quote \" // not a comment",
        }
        "#;
        let map = parse_config_text(text).unwrap();
        assert_eq!(map["$schema"], "https://opencode.ai/config.json");
        assert_eq!(map["mcp"]["github"]["enabled"], true);
        assert_eq!(map["escaped"], "quote \" // not a comment");
        assert_eq!(map["plugin"], json!(["a"]));
    }

    #[test]
    fn jsonc_rejects_unterminated_comments_and_non_object_roots() {
        assert!(
            strip_jsonc("{ /* open")
                .unwrap_err()
                .contains("unterminated")
        );
        assert!(parse_config_text("[1, 2]").unwrap_err().contains("root"));
        assert!(parse_config_text("{ \"a\": }").is_err());
        assert_eq!(parse_config_text("  // only a comment\n").unwrap().len(), 0);
        assert_eq!(parse_config_text("").unwrap().len(), 0);
        let bom = parse_config_text("\u{feff}{\"a\": 1,}").unwrap();
        assert_eq!(bom["a"], 1);
    }

    #[test]
    fn config_paths_prefer_existing_files_and_default_to_json() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(
            resolve_config_path_in(dir.path()),
            dir.path().join("opencode.json")
        );
        fs::write(dir.path().join("opencode.jsonc"), "{}").unwrap();
        assert_eq!(
            resolve_config_path_in(dir.path()),
            dir.path().join("opencode.jsonc")
        );
        fs::write(dir.path().join("opencode.json"), "{}").unwrap();
        assert_eq!(
            resolve_config_path_in(dir.path()),
            dir.path().join("opencode.json")
        );

        let project = tempfile::tempdir().unwrap();
        assert_eq!(
            project_config_path(project.path()),
            project.path().join(".opencode").join("opencode.json")
        );
        fs::create_dir_all(project.path().join(".opencode")).unwrap();
        fs::write(project.path().join(".opencode/opencode.jsonc"), "{}").unwrap();
        assert_eq!(
            project_config_path(project.path()),
            project.path().join(".opencode").join("opencode.jsonc")
        );
        assert!(matches!(
            target_path(ConfigScope::Project, None),
            Err(ConfigError::NoProject)
        ));
    }

    #[test]
    fn scan_reads_remote_local_entries_and_plugins_read_only() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("opencode.jsonc");
        let text = r#"{
            // config
            "mcp": {
                "github": { "type": "remote", "url": "https://api.githubcopilot.com/mcp/", "enabled": true },
                "notes": { "type": "remote", "url": "https://example.com/mcp?token=supersecret123", "enabled": false },
                "shell": { "type": "local", "command": ["sh", "-c", "echo hi"] },
            },
            "plugin": ["plugin-one", "plugin-two"],
        }"#;
        fs::write(&path, text).unwrap();
        let scan = scan_config_file(&path);
        assert!(scan.exists && scan.error.is_none() && scan.readable());
        assert_eq!(scan.mcp.len(), 3);
        assert!(scan.has_mcp("github"));
        assert!(scan.has_mcp("notes"));
        let notes = scan.mcp.iter().find(|entry| entry.id == "notes").unwrap();
        assert!(!notes.enabled);
        assert!(!notes.url.as_deref().unwrap().contains("supersecret123"));
        let shell = scan.mcp.iter().find(|entry| entry.id == "shell").unwrap();
        assert_eq!(shell.kind, "local");
        assert_eq!(scan.mcp_ids(), vec!["github", "notes", "shell"]);
        assert_eq!(scan.plugins, vec!["plugin-one", "plugin-two"]);
        assert_eq!(scan.hash, hash_bytes(text.as_bytes()));

        // Missing and malformed files report honestly.
        let missing = scan_config_file(&dir.path().join("nope.json"));
        assert!(!missing.exists && missing.error.is_none() && missing.mcp.is_empty());
        let broken = dir.path().join("broken.json");
        fs::write(&broken, "{ nope").unwrap();
        let broken_scan = scan_config_file(&broken);
        assert!(broken_scan.exists);
        assert!(broken_scan.error.is_some());
        assert!(!broken_scan.readable());
    }

    #[test]
    fn preview_install_is_read_only_and_masks_header_values() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("opencode.json");
        fs::write(
            &path,
            "{\n  \"mcp\": {\n    \"existing\": { \"type\": \"remote\", \"url\": \"https://example.com/mcp\", \"headers\": { \"Authorization\": \"Bearer sk-live-secret-123456\" } }\n  }\n}\n",
        )
        .unwrap();
        // Build directly on `path` so the test never depends on the real home.
        let built = build_install(ConfigScope::Global, &path, entry("apify")).unwrap();
        let plan = &built.plan;
        assert_eq!(plan.key, "mcp.apify");
        assert_eq!(plan.keys, vec!["mcp.apify"]);
        assert_eq!(plan.operation, EditOperation::Install);
        assert!(plan.existed_before);
        assert!(plan.has_changes());
        let rendered = format!("{:?}", plan.diff);
        assert!(!rendered.contains("sk-live-secret-123456"));
        assert!(!rendered.contains("APIFY_TOKEN"));
        assert!(plan.diff.iter().any(|line| line.kind == DiffKind::Added));
        // Original file untouched.
        assert!(
            fs::read_to_string(&path)
                .unwrap()
                .contains("sk-live-secret-123456")
        );

        // New file preview has no normalization notice and adds the entry.
        let fresh_dir = tempfile::tempdir().unwrap();
        let fresh_path = fresh_dir.path().join("opencode.json");
        let plan = build_install(ConfigScope::Global, &fresh_path, entry("github"))
            .unwrap()
            .plan;
        assert!(!plan.existed_before);
        assert!(plan.normalized_notice.is_none());
        assert!(plan.after.contains("https://api.githubcopilot.com/mcp/"));
        assert!(!fresh_path.exists());
    }

    #[test]
    fn preview_install_writes_env_reference_for_token_entries_and_replaces_existing() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("opencode.json");
        let first = build_install(ConfigScope::Global, &path, entry("apify")).unwrap();
        assert!(first.new_text.contains("{env:APIFY_TOKEN}"));
        assert!(
            first
                .new_text
                .contains("\"Authorization\": \"Bearer {env:APIFY_TOKEN}\"")
        );
        fs::write(&path, &first.new_text).unwrap();

        // Same id again is a replace with an unchanged masked preview.
        let second = build_install(ConfigScope::Global, &path, entry("apify")).unwrap();
        assert_eq!(second.plan.operation, EditOperation::Replace);
        assert!(!second.plan.has_changes());
        // Existing JSONC comments trigger the normalization notice.
        fs::write(&path, "{\n// keep me\n\"mcp\": {},\n}\n").unwrap();
        let third = build_install(ConfigScope::Global, &path, entry("linear")).unwrap();
        assert!(third.plan.normalized_notice.unwrap().contains("Comments"));
    }

    #[test]
    fn apply_install_creates_backup_and_new_file_atomically() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("opencode.json");
        let outcome = commit_edit(
            &build_install(ConfigScope::Global, &path, entry("github")).unwrap(),
            1_700_000_000_000,
        )
        .unwrap();
        assert!(outcome.backup.is_none());
        assert!(!outcome.existed_before);
        let text = fs::read_to_string(&path).unwrap();
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["mcp"]["github"]["type"], "remote");
        assert_eq!(
            value["mcp"]["github"]["url"],
            "https://api.githubcopilot.com/mcp/"
        );
        assert_eq!(value["mcp"]["github"]["enabled"], true);
        assert!(text.ends_with('\n'));
        // No temp files left behind.
        let names: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["opencode.json".to_string()]);

        // A second install keeps the first entry and creates a backup of the first bytes.
        let original = text.clone();
        let outcome = commit_edit(
            &build_install(ConfigScope::Global, &path, entry("linear")).unwrap(),
            1_700_000_001_000,
        )
        .unwrap();
        let backup = outcome.backup.expect("backup path");
        assert!(outcome.existed_before);
        assert_eq!(fs::read_to_string(&backup).unwrap(), original);
        assert!(
            backup
                .file_name()
                .unwrap()
                .to_string_lossy()
                .contains(BACKUP_MARKER)
        );
        let value: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert!(value["mcp"]["github"].is_object());
        assert!(value["mcp"]["linear"].is_object());
        let backups = list_backups(&path);
        assert_eq!(backups.len(), 1);
        assert_eq!(backups[0], backup);
        assert!(is_backup_name(
            &path,
            backup.file_name().unwrap().to_str().unwrap()
        ));
        assert!(!is_backup_name(&path, "../opencode.json"));
        assert!(list_backups(&dir.path().join("other.json")).is_empty());
    }

    #[test]
    fn apply_uninstall_removes_exact_key_and_empty_container() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("opencode.json");
        fs::write(
            &path,
            "{\n  \"mcp\": {\n    \"github\": { \"type\": \"remote\", \"url\": \"https://api.githubcopilot.com/mcp/\", \"enabled\": true },\n    \"linear\": { \"type\": \"remote\", \"url\": \"https://mcp.linear.app/mcp\", \"enabled\": true }\n  },\n  \"theme\": \"dark\"\n}\n",
        )
        .unwrap();
        let plan = build_uninstall(ConfigScope::Global, &path, "github")
            .unwrap()
            .plan;
        assert_eq!(plan.operation, EditOperation::Uninstall);
        assert_eq!(plan.key, "mcp.github");
        assert_eq!(plan.keys, vec!["mcp.github"]);
        assert!(
            plan.diff
                .iter()
                .any(|line| line.kind == DiffKind::Removed && line.text.contains("github"))
        );

        let outcome = commit_edit(
            &build_uninstall(ConfigScope::Global, &path, "github").unwrap(),
            1_700_000_002_000,
        )
        .unwrap();
        assert!(outcome.backup.is_some());
        let value: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert!(value["mcp"].get("github").is_none());
        assert!(value["mcp"]["linear"].is_object());
        assert_eq!(value["theme"], "dark");

        // Removing the last server also removes the now-empty mcp object and lists it.
        let plan = build_uninstall(ConfigScope::Global, &path, "linear")
            .unwrap()
            .plan;
        assert_eq!(plan.keys, vec!["mcp.linear", "mcp"]);
        commit_edit(
            &build_uninstall(ConfigScope::Global, &path, "linear").unwrap(),
            1_700_000_003_000,
        )
        .unwrap();
        let value: Value = serde_json::from_str(&fs::read_to_string(&path).unwrap()).unwrap();
        assert!(value.get("mcp").is_none());
        assert_eq!(value["theme"], "dark");

        // Missing key is an error and leaves the file untouched.
        let before = fs::read(&path).unwrap();
        assert!(matches!(
            build_uninstall(ConfigScope::Global, &path, "linear").unwrap_err(),
            ConfigError::NotConfigured { .. }
        ));
        assert_eq!(fs::read(&path).unwrap(), before);
    }

    #[test]
    fn invalid_config_fails_install_and_uninstall_without_touching_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("opencode.jsonc");
        let broken = "{ \"mcp\": { broken";
        fs::write(&path, broken).unwrap();
        let error = build_install(ConfigScope::Global, &path, entry("github")).unwrap_err();
        assert!(matches!(error, ConfigError::InvalidConfig { .. }));
        assert!(build_uninstall(ConfigScope::Global, &path, "github").is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), broken);
        assert!(list_backups(&path).is_empty());

        // A non-object mcp value is rejected too.
        let odd = dir.path().join("odd.json");
        fs::write(&odd, "{\"mcp\": []}").unwrap();
        assert!(build_install(ConfigScope::Global, &odd, entry("github")).is_err());
        assert_eq!(fs::read_to_string(&odd).unwrap(), "{\"mcp\": []}");
    }

    #[test]
    fn backups_restore_and_reject_foreign_paths() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("opencode.json");
        let original = "{\n  \"theme\": \"dark\"\n}\n";
        fs::write(&path, original).unwrap();
        let first = commit_edit(
            &build_install(ConfigScope::Global, &path, entry("github")).unwrap(),
            1_700_000_010_000,
        )
        .unwrap();
        let first_backup = first.backup.unwrap();
        let second = commit_edit(
            &build_install(ConfigScope::Global, &path, entry("linear")).unwrap(),
            1_700_000_020_000,
        )
        .unwrap();
        let after_second = fs::read_to_string(&path).unwrap();
        let backups = list_backups(&path);
        assert_eq!(backups.len(), 2);
        assert_eq!(backups[0], second.backup.unwrap());
        assert_eq!(backups[1], first_backup);

        let name = first_backup.file_name().unwrap().to_str().unwrap();
        let restored = restore_backup_at(&path, name, 1_700_000_030_000).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
        assert!(restored.backup.is_some());
        assert!(restored.existed_before);
        // The restore itself was backed up, so restoring that backup returns
        // to the two-server state.
        let restore_backup = restored.backup.unwrap();
        let restore_backup_name = restore_backup.file_name().unwrap().to_str().unwrap();
        restore_backup_at(&path, restore_backup_name, 1_700_000_040_000).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), after_second);
        // Restoring an older backup (the pre-github original) still works.
        restore_backup_at(&path, name, 1_700_000_050_000).unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), original);

        // Foreign backup names and traversal attempts are rejected even when
        // the referenced file exists on disk.
        let bad_name = "other.json.rchamber-backup-19990101-000000-000.bak";
        fs::write(dir.path().join(bad_name), "{}").unwrap();
        let evil = dir.path().join("evil.json");
        fs::write(&evil, "{}").unwrap();
        let traversal = format!("../{}", evil.file_name().unwrap().to_str().unwrap());
        assert!(restore_backup_at(&path, &traversal, 1).is_err());
        assert!(restore_backup_at(&path, bad_name, 1).is_err());
        assert!(restore_backup_at(&path, "missing.bak", 1).is_err());
        // The restored bytes are still the original backup, not the foreign files.
        assert_eq!(fs::read_to_string(&path).unwrap(), original);
    }

    #[test]
    fn diff_marks_added_removed_and_same_lines() {
        let diff = line_diff("a\nb\n", "a\nc\n");
        assert_eq!(
            diff.iter()
                .map(|line| (line.kind, line.text.as_str()))
                .collect::<Vec<_>>(),
            vec![
                (DiffKind::Same, "a"),
                (DiffKind::Removed, "b"),
                (DiffKind::Added, "c")
            ]
        );
        assert!(
            line_diff("", "x")
                .iter()
                .all(|line| line.kind == DiffKind::Added)
        );
        assert!(
            line_diff("x", "")
                .iter()
                .all(|line| line.kind == DiffKind::Removed)
        );
    }

    #[test]
    fn project_write_gate_requires_trust_for_the_exact_hash() {
        use rchamber_trust::TrustDecision;

        let project = tempfile::tempdir().unwrap();
        fs::create_dir_all(project.path().join(".opencode")).unwrap();
        let config = project.path().join(".opencode/opencode.json");
        fs::write(
            &config,
            r#"{"mcp": {"github": {"type": "remote", "url": "https://api.githubcopilot.com/mcp/"}}}"#,
        )
        .unwrap();
        let key = "dir:local:project";
        let mut store = ProjectTrustStore::new();

        // Untrusted: blocked with a visible reason.
        let (scan, status) = evaluate_project(project.path(), key, &store);
        assert!(status.needs_prompt());
        assert_eq!(scan.mcp_ids(), vec!["github"]);
        let error = check_project_write(project.path(), key, &store).unwrap_err();
        assert!(error.contains("not been trusted"));

        // Trusting the current hash allows writes.
        let fingerprint = fingerprint_from_scan(&scan);
        store.record(key, &fingerprint, TrustDecision::Trusted, 1);
        let allowed = check_project_write(project.path(), key, &store).unwrap();
        assert_eq!(allowed.hash, fingerprint.hash);

        // Changing the config re-prompts and blocks writes again.
        fs::write(
            &config,
            r#"{"mcp": {"github": {"type": "remote", "url": "https://api.githubcopilot.com/mcp/"}, "linear": {"type": "remote", "url": "https://mcp.linear.app/mcp"}}}"#,
        )
        .unwrap();
        let (_, status) = evaluate_project(project.path(), key, &store);
        assert!(status.needs_prompt());
        assert!(matches!(status, ProjectConfigStatus::Changed { .. }));
        let error = check_project_write(project.path(), key, &store).unwrap_err();
        assert!(error.contains("changed"));

        // Invalid configs cannot be trusted or written.
        fs::write(&config, "{ broken").unwrap();
        let error = check_project_write(project.path(), key, &store).unwrap_err();
        assert!(error.contains("cannot be parsed"));
    }

    #[test]
    fn local_scan_reports_missing_and_present_entries() {
        let project = tempfile::tempdir().unwrap();
        fs::create_dir_all(project.path().join(".opencode")).unwrap();
        fs::write(
            project.path().join(".opencode/opencode.json"),
            r#"{"mcp": {"linear": {"type": "remote", "url": "https://mcp.linear.app/mcp"}}}"#,
        )
        .unwrap();
        let custom = tempfile::tempdir().unwrap();
        let scan = LocalScan {
            config_dir: Some(custom.path().to_path_buf()),
            global: Some(scan_config_file(&custom.path().join("opencode.json"))),
            project: Some(scan_config_file(&project_config_path(project.path()))),
            error: None,
        };
        assert!(!scan.has_mcp("github"));
        assert!(scan.has_mcp("linear"));
        assert!(!scan.global.as_ref().unwrap().readable());
        assert!(scan.project.as_ref().unwrap().readable());
        // No env mutation: the live scan uses the real environment and must not panic.
        let live = scan_local(Some(project.path()));
        assert!(live.global.is_some());
        assert!(live.project.unwrap().has_mcp("linear"));
    }
}

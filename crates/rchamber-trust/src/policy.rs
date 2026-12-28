//! Read-only enterprise policy file.
//!
//! Administrators place `policy.json` at the OS program-data path:
//! Windows `%ProgramData%\RustChamber\policy.json`, macOS
//! `/Library/Application Support/RustChamber/policy.json`, Linux
//! `/etc/rustchamber/policy.json`. `RCHAMBER_POLICY_PATH` overrides the path
//! for tests and portable setups.
//!
//! Fields are optional. A present field locks the matching control:
//!
//! - `organization`: label shown in Settings (advisory text).
//! - `allow_network`: when `false`, remote endpoints and SSH connections cannot
//!   be saved or used.
//! - `allow_ssh`: when `false`, SSH connections cannot be saved or used.
//! - `allowed_extensions`: when present, only these extension ids may be
//!   installed or enabled (matched case-insensitively).
//! - `allow_local_extensions`: when `false`, folder and archive side-loading is
//!   disabled.
//! - `opencode_binary`: pins the OpenCode binary path; the custom binary picker
//!   becomes read-only.
//!
//! Failure mode: if the policy file exists but cannot be read, is larger than
//! [`POLICY_BYTES_LIMIT`], is not UTF-8, or is not valid JSON with the expected
//! field types, the policy **fails closed**: network access, SSH, local
//! extension side-loading and all extensions are disabled, and an error is
//! reported. A missing file means no managed policy.

use std::path::{Path, PathBuf};

use serde::Deserialize;

pub const POLICY_ENV: &str = "RCHAMBER_POLICY_PATH";
pub const POLICY_BYTES_LIMIT: usize = 64 * 1024;

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default)]
struct PolicyFile {
    organization: Option<String>,
    allow_network: Option<bool>,
    allow_ssh: Option<bool>,
    allowed_extensions: Option<Vec<String>>,
    allow_local_extensions: Option<bool>,
    opencode_binary: Option<String>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Policy {
    /// Path the policy was read from, or `None` when no file exists.
    pub source: Option<PathBuf>,
    /// Set when the policy file exists but is unusable; all locked fields
    /// fail closed in that case.
    pub error: Option<String>,
    /// Advisory label shown in Settings.
    pub organization: Option<String>,
    pub allow_network: Option<bool>,
    pub allow_ssh: Option<bool>,
    pub allowed_extensions: Option<Vec<String>>,
    pub allow_local_extensions: Option<bool>,
    pub opencode_binary: Option<String>,
}

impl Policy {
    /// Platform program-data path, overridable with `RCHAMBER_POLICY_PATH`.
    pub fn path() -> Option<PathBuf> {
        if let Some(path) = std::env::var_os(POLICY_ENV).filter(|value| !value.is_empty()) {
            return Some(PathBuf::from(path));
        }
        #[cfg(windows)]
        {
            let base = std::env::var_os("ProgramData")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
            Some(base.join("RustChamber").join("policy.json"))
        }
        #[cfg(target_os = "macos")]
        {
            Some(PathBuf::from(
                "/Library/Application Support/RustChamber/policy.json",
            ))
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            Some(PathBuf::from("/etc/rustchamber/policy.json"))
        }
    }

    /// Loads the policy from [`Self::path`].
    pub fn load() -> Self {
        match Self::path() {
            Some(path) => Self::load_from(&path),
            None => Self::default(),
        }
    }

    /// Loads a policy from an explicit path. A missing file is not an error.
    pub fn load_from(path: &Path) -> Self {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Self::default(),
            Err(error) => {
                return Self::invalid(path, format!("could not read the policy file: {error}"));
            }
        };
        if bytes.len() > POLICY_BYTES_LIMIT {
            return Self::invalid(
                path,
                format!(
                    "the policy file is larger than {} KiB",
                    POLICY_BYTES_LIMIT / 1024
                ),
            );
        }
        let text = match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(_) => return Self::invalid(path, "the policy file is not valid UTF-8".into()),
        };
        Self::parse(path, &text)
    }

    /// Parses policy JSON from `text`, associating it with `path`.
    pub fn parse(path: &Path, text: &str) -> Self {
        let file: PolicyFile = match serde_json::from_str(text) {
            Ok(file) => file,
            Err(error) => {
                return Self::invalid(path, format!("the policy file is invalid: {error}"));
            }
        };
        let organization = file
            .organization
            .map(|value| value.trim().to_string())
            .filter(|value| !value.is_empty());
        let opencode_binary = match file.opencode_binary {
            Some(value) => {
                let trimmed = value.trim();
                if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
                    return Self::invalid(
                        path,
                        "opencode_binary must be a non-empty path without control characters"
                            .into(),
                    );
                }
                Some(trimmed.to_string())
            }
            None => None,
        };
        let allowed_extensions = match file.allowed_extensions {
            Some(list) => {
                let mut ids: Vec<String> = Vec::new();
                for id in list {
                    let trimmed = id.trim();
                    if trimmed.is_empty() || trimmed.chars().any(char::is_control) {
                        continue;
                    }
                    if !ids
                        .iter()
                        .any(|existing| existing.eq_ignore_ascii_case(trimmed))
                    {
                        ids.push(trimmed.to_string());
                    }
                }
                Some(ids)
            }
            None => None,
        };
        Self {
            source: Some(path.to_path_buf()),
            error: None,
            organization,
            allow_network: file.allow_network,
            allow_ssh: file.allow_ssh,
            allowed_extensions,
            allow_local_extensions: file.allow_local_extensions,
            opencode_binary,
        }
    }

    fn invalid(path: &Path, message: String) -> Self {
        let reason = format!(
            "Managed policy is invalid ({message}). Network connections, SSH, local extension installs and all extensions are disabled until the file is fixed."
        );
        Self {
            source: Some(path.to_path_buf()),
            error: Some(reason),
            organization: None,
            allow_network: Some(false),
            allow_ssh: Some(false),
            allowed_extensions: Some(Vec::new()),
            allow_local_extensions: Some(false),
            opencode_binary: None,
        }
    }

    pub fn is_present(&self) -> bool {
        self.source.is_some()
    }

    pub fn is_valid(&self) -> bool {
        self.source.is_some() && self.error.is_none()
    }

    pub fn network_allowed(&self) -> bool {
        self.allow_network.unwrap_or(true)
    }

    pub fn ssh_allowed(&self) -> bool {
        self.allow_ssh.unwrap_or(true) && self.network_allowed()
    }

    pub fn local_extensions_allowed(&self) -> bool {
        self.allow_local_extensions.unwrap_or(true)
    }

    /// Whether extension id `id` is permitted. When `allowed_extensions` is
    /// absent every id is permitted (subject to `allow_local_extensions` for
    /// side-loaded extensions).
    pub fn extension_allowed(&self, id: &str) -> bool {
        match &self.allowed_extensions {
            Some(list) => list
                .iter()
                .any(|allowed| allowed.eq_ignore_ascii_case(id.trim())),
            None => true,
        }
    }

    /// Human-readable startup summary of every managed override. Never
    /// contains secrets; logged once at startup.
    pub fn override_summary(&self) -> Vec<String> {
        let Some(source) = &self.source else {
            return Vec::new();
        };
        let mut lines = vec![format!("policy file {} is active", source.display())];
        if let Some(error) = &self.error {
            lines.push(format!("policy error (fail-closed): {error}"));
            return lines;
        }
        if let Some(organization) = &self.organization {
            lines.push(format!("policy organization: {organization}"));
        }
        if let Some(value) = self.allow_network {
            lines.push(format!(
                "policy allow_network={value} (remote endpoints and SSH {})",
                if value { "permitted" } else { "blocked" }
            ));
        }
        if let Some(value) = self.allow_ssh {
            lines.push(format!(
                "policy allow_ssh={value} (SSH {})",
                if value { "permitted" } else { "blocked" }
            ));
        }
        if let Some(list) = &self.allowed_extensions {
            lines.push(format!(
                "policy allowed_extensions=[{}] (only listed extensions may run)",
                list.join(", ")
            ));
        }
        if let Some(value) = self.allow_local_extensions {
            lines.push(format!(
                "policy allow_local_extensions={value} (folder and archive installs {})",
                if value { "permitted" } else { "blocked" }
            ));
        }
        if let Some(binary) = &self.opencode_binary {
            lines.push(format!(
                "policy opencode_binary={binary} (custom binary picker is read-only)"
            ));
        }
        lines
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_policy(dir: &Path, text: &str) -> PathBuf {
        let path = dir.join("policy.json");
        std::fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn missing_file_means_no_managed_policy() {
        let dir = tempfile::tempdir().unwrap();
        let policy = Policy::load_from(&dir.path().join("policy.json"));
        assert!(!policy.is_present());
        assert!(policy.network_allowed());
        assert!(policy.ssh_allowed());
        assert!(policy.local_extensions_allowed());
        assert!(policy.extension_allowed("anything"));
        assert!(policy.override_summary().is_empty());
    }

    #[test]
    fn parses_fields_and_locks_controls() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_policy(
            dir.path(),
            r#"{
                "organization": "  Acme Corp  ",
                "allow_network": true,
                "allow_ssh": false,
                "allowed_extensions": ["acme.tools", " Acme.Tools ", "deploy"],
                "allow_local_extensions": false,
                "opencode_binary": "/opt/opencode/bin/opencode"
            }"#,
        );
        let policy = Policy::load_from(&path);
        assert!(policy.is_valid());
        assert_eq!(policy.source.as_deref(), Some(path.as_path()));
        assert_eq!(policy.organization.as_deref(), Some("Acme Corp"));
        assert_eq!(policy.allow_network, Some(true));
        assert!(policy.network_allowed());
        assert!(!policy.ssh_allowed());
        assert_eq!(
            policy.allowed_extensions.as_deref(),
            Some(&["acme.tools".to_string(), "deploy".to_string()][..])
        );
        assert!(policy.extension_allowed("ACME.TOOLS"));
        assert!(!policy.extension_allowed("other"));
        assert!(!policy.local_extensions_allowed());
        assert_eq!(
            policy.opencode_binary.as_deref(),
            Some("/opt/opencode/bin/opencode")
        );
        let summary = policy.override_summary().join("\n");
        assert!(summary.contains("organization"));
        assert!(summary.contains("allow_ssh=false"));
        assert!(summary.contains("opencode_binary"));
    }

    #[test]
    fn partial_policy_only_locks_present_fields() {
        let dir = tempfile::tempdir().unwrap();
        let path = write_policy(dir.path(), r#"{ "organization": "Umbrella" }"#);
        let policy = Policy::load_from(&path);
        assert!(policy.is_valid());
        assert_eq!(policy.organization.as_deref(), Some("Umbrella"));
        assert_eq!(policy.allow_network, None);
        assert!(policy.network_allowed());
        assert!(policy.ssh_allowed());
        assert!(policy.local_extensions_allowed());
        assert!(policy.extension_allowed("x"));
        assert!(policy.opencode_binary.is_none());
    }

    #[test]
    fn invalid_policy_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        for text in [
            "{ not json",
            r#"{ "allow_network": "yes" }"#,
            r#"{ "allowed_extensions": "acme" }"#,
            r#"{ "organization": "Acme", "opencode_binary": "   " }"#,
        ] {
            let path = write_policy(dir.path(), text);
            let policy = Policy::load_from(&path);
            assert!(policy.is_present(), "source recorded for {text}");
            assert!(!policy.is_valid(), "invalid for {text}");
            assert!(policy.error.is_some());
            assert!(!policy.network_allowed());
            assert!(!policy.ssh_allowed());
            assert!(!policy.local_extensions_allowed());
            assert!(!policy.extension_allowed("anything"));
            let summary = policy.override_summary().join("\n");
            assert!(summary.contains("fail-closed"));
        }
    }

    #[test]
    fn oversized_policy_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        let padding = " ".repeat(POLICY_BYTES_LIMIT + 1);
        let path = write_policy(dir.path(), &padding);
        let policy = Policy::load_from(&path);
        assert!(!policy.is_valid());
        assert!(!policy.network_allowed());
        assert!(!policy.extension_allowed("x"));
    }

    #[test]
    fn parse_reports_invalid_utf8() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("policy.json");
        std::fs::write(&path, [0xff, 0xfe, 0xfd]).unwrap();
        let policy = Policy::load_from(&path);
        assert!(!policy.is_valid());
        assert!(!policy.ssh_allowed());
    }
}

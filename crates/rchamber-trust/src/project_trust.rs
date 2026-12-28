//! Per-repository trust decisions for project-level OpenCode configuration.
//!
//! A repository's `.opencode/opencode.json(c)` can declare MCP servers and
//! plugins that the agent will load when working in that folder. RustChamber
//! records an explicit user decision per project directory, keyed by the
//! SHA-256 of the exact config bytes the decision was made for. When the file
//! changes, the stored decision no longer matches and the user is asked again.
//!
//! Persisted shape: `{ "version": 1, "projects": { "<dir>": { ... } } }`.
//! Unknown fields are tolerated; a corrupt file loads as an empty store so
//! every project config fails closed (untrusted) instead of being trusted.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Current on-disk format version.
pub const PROJECT_TRUST_VERSION: u32 = 1;

fn default_version() -> u32 {
    PROJECT_TRUST_VERSION
}

/// Explicit user decision for one project configuration snapshot.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "kebab-case")]
pub enum TrustDecision {
    Trusted,
    Blocked,
}

impl TrustDecision {
    pub fn label(self) -> &'static str {
        match self {
            Self::Trusted => "Trusted",
            Self::Blocked => "Blocked",
        }
    }

    pub fn is_trusted(self) -> bool {
        matches!(self, Self::Trusted)
    }
}

/// Stored decision for one project directory.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectConfigDecision {
    /// SHA-256 hex of the exact config bytes the decision applies to.
    pub config_hash: String,
    pub decision: TrustDecision,
    /// Config file path shown in the review list.
    #[serde(default)]
    pub config_path: String,
    /// MCP server keys declared by the config at decision time.
    #[serde(default)]
    pub mcp_servers: Vec<String>,
    /// Plugin entries declared by the config at decision time.
    #[serde(default)]
    pub plugins: Vec<String>,
    /// Decision time as Unix milliseconds.
    pub decided_at_ms: i64,
}

/// Fingerprint of a project's OpenCode config at the moment it is checked.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectConfigFingerprint {
    /// Path of the project config file (existing or intended).
    pub path: String,
    /// SHA-256 hex of the raw config bytes (empty input when missing).
    pub hash: String,
    /// MCP server keys under `mcp`.
    #[serde(default)]
    pub mcp_servers: Vec<String>,
    /// Entries of the `plugin` key.
    #[serde(default)]
    pub plugins: Vec<String>,
}

impl ProjectConfigFingerprint {
    /// True when the config adds anything the trust prompt should mention.
    pub fn has_vectors(&self) -> bool {
        !self.mcp_servers.is_empty() || !self.plugins.is_empty()
    }
}

/// Evaluation of a project's current config against the trust store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProjectConfigStatus {
    /// No decision matches this exact config hash.
    Untrusted(ProjectConfigFingerprint),
    /// Trusted at this exact config hash.
    Trusted(ProjectConfigFingerprint),
    /// Explicitly blocked at this exact config hash.
    Blocked(ProjectConfigFingerprint),
    /// A decision exists but the config changed since it was recorded.
    Changed {
        fingerprint: ProjectConfigFingerprint,
        previous_hash: String,
        previous: TrustDecision,
    },
}

impl ProjectConfigStatus {
    pub fn fingerprint(&self) -> &ProjectConfigFingerprint {
        match self {
            Self::Untrusted(fingerprint)
            | Self::Trusted(fingerprint)
            | Self::Blocked(fingerprint)
            | Self::Changed { fingerprint, .. } => fingerprint,
        }
    }

    pub fn decision(&self) -> Option<TrustDecision> {
        match self {
            Self::Trusted(_) => Some(TrustDecision::Trusted),
            Self::Blocked(_) => Some(TrustDecision::Blocked),
            Self::Untrusted(_) | Self::Changed { .. } => None,
        }
    }

    /// True when the user must be prompted before trusting this config:
    /// there is no matching decision (or it changed) and the config actually
    /// declares MCP servers or plugins.
    pub fn needs_prompt(&self) -> bool {
        matches!(self, Self::Untrusted(_) | Self::Changed { .. })
            && self.fingerprint().has_vectors()
    }

    /// Only an exact, current Trusted decision allows RustChamber to write
    /// into the project config.
    pub fn allows_write(&self) -> bool {
        matches!(self, Self::Trusted(_))
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Untrusted(_) => "Not reviewed",
            Self::Trusted(_) => "Trusted",
            Self::Blocked(_) => "Blocked",
            Self::Changed { previous, .. } => match previous {
                TrustDecision::Trusted => "Changed since trusted",
                TrustDecision::Blocked => "Changed since blocked",
            },
        }
    }

    /// Short human reason shown when a write is refused.
    pub fn write_block_reason(&self) -> Option<String> {
        if self.allows_write() {
            return None;
        }
        Some(match self {
            Self::Untrusted(_) => {
                "This project's OpenCode config has not been trusted yet. Review it and choose Trust before installing into the project config.".into()
            }
            Self::Blocked(_) => {
                "This project's OpenCode config is blocked. Revoke the block or trust the reviewed snapshot before installing into the project config.".into()
            }
            Self::Changed { .. } => {
                "This project's OpenCode config changed since you last reviewed it. Review the new fingerprint before installing into the project config.".into()
            }
            Self::Trusted(_) => unreachable!("trusted configs are writable"),
        })
    }
}

/// Persistent per-project config trust decisions.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectTrustStore {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub projects: BTreeMap<String, ProjectConfigDecision>,
}

impl Default for ProjectTrustStore {
    fn default() -> Self {
        Self {
            version: PROJECT_TRUST_VERSION,
            projects: BTreeMap::new(),
        }
    }
}

/// Typed store failure. Messages never include config contents.
#[derive(Debug, thiserror::Error)]
pub enum TrustStoreError {
    #[error("could not {action} {path}: {source}")]
    Io {
        action: &'static str,
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("could not encode the project trust store: {0}")]
    Encode(String),
}

impl ProjectTrustStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Parse a store from JSON text. Unknown fields are ignored.
    pub fn from_json(text: &str) -> Result<Self, String> {
        let store: Self = serde_json::from_str(text).map_err(|error| error.to_string())?;
        if store.version != PROJECT_TRUST_VERSION {
            return Err(format!(
                "unsupported project trust store version {}",
                store.version
            ));
        }
        Ok(store)
    }

    /// Load from `path`. A missing, unreadable, corrupt or newer file fails
    /// closed to an empty store so no project config is trusted accidentally.
    pub fn load(path: &Path) -> Self {
        let text = match std::fs::read_to_string(path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Self::default(),
            Err(error) => {
                tracing::warn!(%error, path = %path.display(), "could not read project trust store");
                return Self::default();
            }
        };
        match Self::from_json(&text) {
            Ok(store) => store,
            Err(error) => {
                tracing::warn!(%error, path = %path.display(), "ignoring invalid project trust store");
                Self::default()
            }
        }
    }

    /// Save atomically with private permissions, creating parent folders.
    pub fn save(&self, path: &Path) -> Result<(), TrustStoreError> {
        let mut bytes = serde_json::to_vec_pretty(self)
            .map_err(|error| TrustStoreError::Encode(error.to_string()))?;
        bytes.push(b'\n');
        crate::atomic::write_atomic_private(path, &bytes).map_err(|source| TrustStoreError::Io {
            action: "write",
            path: path.to_path_buf(),
            source,
        })
    }

    pub fn decision_for(&self, project_key: &str) -> Option<&ProjectConfigDecision> {
        self.projects.get(project_key)
    }

    pub fn is_empty(&self) -> bool {
        self.projects.is_empty()
    }

    /// Compare `fingerprint` with the stored decision for `project_key`.
    pub fn evaluate(
        &self,
        project_key: &str,
        fingerprint: &ProjectConfigFingerprint,
    ) -> ProjectConfigStatus {
        match self.projects.get(project_key) {
            None => ProjectConfigStatus::Untrusted(fingerprint.clone()),
            Some(stored) if stored.config_hash == fingerprint.hash => match stored.decision {
                TrustDecision::Trusted => ProjectConfigStatus::Trusted(fingerprint.clone()),
                TrustDecision::Blocked => ProjectConfigStatus::Blocked(fingerprint.clone()),
            },
            Some(stored) => ProjectConfigStatus::Changed {
                fingerprint: fingerprint.clone(),
                previous_hash: stored.config_hash.clone(),
                previous: stored.decision,
            },
        }
    }

    /// Record (or replace) the decision for `project_key` at this fingerprint.
    /// Returns true when the stored decision changed.
    pub fn record(
        &mut self,
        project_key: &str,
        fingerprint: &ProjectConfigFingerprint,
        decision: TrustDecision,
        now_ms: i64,
    ) -> bool {
        if project_key.trim().is_empty() {
            return false;
        }
        let mut mcp_servers = fingerprint.mcp_servers.clone();
        mcp_servers.sort();
        mcp_servers.dedup();
        let mut plugins = fingerprint.plugins.clone();
        plugins.sort();
        plugins.dedup();
        let next = ProjectConfigDecision {
            config_hash: fingerprint.hash.clone(),
            decision,
            config_path: fingerprint.path.clone(),
            mcp_servers,
            plugins,
            decided_at_ms: now_ms,
        };
        if let Some(existing) = self.projects.get(project_key)
            && existing.config_hash == next.config_hash
            && existing.decision == next.decision
            && existing.config_path == next.config_path
            && existing.mcp_servers == next.mcp_servers
            && existing.plugins == next.plugins
        {
            return false;
        }
        self.projects.insert(project_key.to_string(), next);
        true
    }

    /// Remove the decision for `project_key`. Returns true when one existed.
    pub fn revoke(&mut self, project_key: &str) -> bool {
        self.projects.remove(project_key).is_some()
    }
}

/// First 12 hex characters of a hash, for compact display.
pub fn short_hash(hash: &str) -> String {
    hash.chars().take(12).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fingerprint(hash: &str, mcp: &[&str], plugins: &[&str]) -> ProjectConfigFingerprint {
        ProjectConfigFingerprint {
            path: "/work/repo/.opencode/opencode.json".into(),
            hash: hash.into(),
            mcp_servers: mcp.iter().map(|value| (*value).to_string()).collect(),
            plugins: plugins.iter().map(|value| (*value).to_string()).collect(),
        }
    }

    #[test]
    fn unknown_configs_are_untrusted_and_need_a_prompt_when_they_add_vectors() {
        let store = ProjectTrustStore::new();
        let risky = store.evaluate("dir:/work/repo", &fingerprint("aaa", &["github"], &[]));
        assert_eq!(
            risky,
            ProjectConfigStatus::Untrusted(fingerprint("aaa", &["github"], &[]))
        );
        assert!(risky.needs_prompt());
        assert!(!risky.allows_write());
        assert_eq!(risky.label(), "Not reviewed");
        assert!(
            risky
                .write_block_reason()
                .unwrap()
                .contains("not been trusted")
        );

        let clean = store.evaluate("dir:/work/repo", &fingerprint("bbb", &[], &[]));
        assert!(!clean.needs_prompt());
        assert!(!clean.allows_write());
    }

    #[test]
    fn trusted_and_blocked_decisions_apply_only_to_the_exact_hash() {
        let mut store = ProjectTrustStore::new();
        let current = fingerprint("aaa", &["github", "linear"], &["plugin-a"]);
        assert!(store.record("dir:/work/repo", &current, TrustDecision::Trusted, 10));
        assert!(!store.record("dir:/work/repo", &current, TrustDecision::Trusted, 20));

        let status = store.evaluate("dir:/work/repo", &current);
        assert!(matches!(status, ProjectConfigStatus::Trusted(_)));
        assert!(status.allows_write());
        assert!(!status.needs_prompt());
        assert_eq!(status.decision(), Some(TrustDecision::Trusted));
        assert_eq!(status.label(), "Trusted");
        assert_eq!(status.write_block_reason(), None);

        // Another directory does not inherit the decision.
        let other = store.evaluate("dir:/work/other", &current);
        assert!(matches!(other, ProjectConfigStatus::Untrusted(_)));
        assert!(!other.allows_write());

        // A different hash is "Changed" and blocks writes until reviewed again.
        let changed_fp = fingerprint("ccc", &["github", "linear", "sentry"], &[]);
        let changed = store.evaluate("dir:/work/repo", &changed_fp);
        assert_eq!(
            changed,
            ProjectConfigStatus::Changed {
                fingerprint: changed_fp.clone(),
                previous_hash: "aaa".into(),
                previous: TrustDecision::Trusted,
            }
        );
        assert!(changed.needs_prompt());
        assert!(!changed.allows_write());
        assert!(changed.write_block_reason().unwrap().contains("changed"));
        assert_eq!(changed.label(), "Changed since trusted");

        // Re-prompting records the new hash.
        assert!(store.record("dir:/work/repo", &changed_fp, TrustDecision::Trusted, 30));
        assert!(store.evaluate("dir:/work/repo", &changed_fp).allows_write());

        // Blocking is explicit and prevents prompts until the file changes again.
        assert!(store.record("dir:/work/repo", &changed_fp, TrustDecision::Blocked, 40));
        let blocked = store.evaluate("dir:/work/repo", &changed_fp);
        assert!(matches!(blocked, ProjectConfigStatus::Blocked(_)));
        assert!(!blocked.needs_prompt());
        assert!(!blocked.allows_write());
        assert_eq!(blocked.label(), "Blocked");
        assert!(blocked.write_block_reason().unwrap().contains("blocked"));
        let changed_again = store.evaluate("dir:/work/repo", &fingerprint("ddd", &["x"], &[]));
        assert_eq!(changed_again.label(), "Changed since blocked");
        assert!(changed_again.needs_prompt());
    }

    #[test]
    fn revoke_removes_the_decision_and_returns_to_untrusted() {
        let mut store = ProjectTrustStore::new();
        let fp = fingerprint("aaa", &["github"], &[]);
        store.record("dir:/work/repo", &fp, TrustDecision::Trusted, 10);
        assert!(store.decision_for("dir:/work/repo").is_some());
        assert!(!store.is_empty());
        assert!(store.revoke("dir:/work/repo"));
        assert!(!store.revoke("dir:/work/repo"));
        assert!(store.is_empty());
        assert!(matches!(
            store.evaluate("dir:/work/repo", &fp),
            ProjectConfigStatus::Untrusted(_)
        ));
    }

    #[test]
    fn empty_project_keys_are_never_recorded() {
        let mut store = ProjectTrustStore::new();
        let fp = fingerprint("aaa", &["github"], &[]);
        assert!(!store.record("", &fp, TrustDecision::Trusted, 10));
        assert!(!store.record("   ", &fp, TrustDecision::Trusted, 10));
        assert!(store.is_empty());
    }

    #[test]
    fn record_sorts_and_dedups_vectors_for_stable_display() {
        let mut store = ProjectTrustStore::new();
        let fp = fingerprint("aaa", &["linear", "github", "linear"], &["b", "a", "b"]);
        store.record("dir:/work/repo", &fp, TrustDecision::Trusted, 10);
        let stored = store.decision_for("dir:/work/repo").unwrap();
        assert_eq!(
            stored.mcp_servers,
            vec!["github".to_string(), "linear".to_string()]
        );
        assert_eq!(stored.plugins, vec!["a".to_string(), "b".to_string()]);
        assert_eq!(stored.config_path, "/work/repo/.opencode/opencode.json");
        assert_eq!(stored.decided_at_ms, 10);
    }

    #[test]
    fn store_roundtrips_through_a_private_atomic_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("project-trust.json");
        let mut store = ProjectTrustStore::new();
        store.record(
            "dir:/work/repo",
            &fingerprint("aaa", &["github"], &[]),
            TrustDecision::Trusted,
            1_700_000_000_000,
        );
        store.save(&path).unwrap();
        let loaded = ProjectTrustStore::load(&path);
        assert_eq!(loaded, store);
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"decision\": \"trusted\""));
        assert!(!text.contains("\"packages\""));
        let leftovers: Vec<String> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(leftovers, vec!["project-trust.json".to_string()]);
    }

    #[test]
    fn serialized_shape_is_version_plus_projects_and_tolerates_unknown_fields() {
        let json = r#"{
            "version": 1,
            "future_field": true,
            "projects": {
                "dir:/work/repo": {
                    "config_hash": "aaa",
                    "decision": "blocked",
                    "config_path": "/work/repo/.opencode/opencode.json",
                    "mcp_servers": ["github"],
                    "plugins": [],
                    "decided_at_ms": 42,
                    "extra": "ignored"
                }
            }
        }"#;
        let store = ProjectTrustStore::from_json(json).unwrap();
        let decision = store.decision_for("dir:/work/repo").unwrap();
        assert_eq!(decision.decision, TrustDecision::Blocked);
        assert_eq!(decision.config_hash, "aaa");
        assert_eq!(decision.decided_at_ms, 42);

        let value = serde_json::to_value(&store).unwrap();
        assert_eq!(value["version"], 1);
        assert!(value["projects"]["dir:/work/repo"].is_object());
        assert_eq!(short_hash("abcdef1234567890"), "abcdef123456");
    }

    #[test]
    fn corrupt_or_newer_store_files_fail_closed_to_empty() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("project-trust.json");
        std::fs::write(&path, b"{ not json").unwrap();
        assert!(ProjectTrustStore::load(&path).is_empty());
        std::fs::write(&path, br#"{"version": 99, "projects": {}}"#).unwrap();
        assert!(ProjectTrustStore::load(&path).is_empty());
        assert!(ProjectTrustStore::from_json(r#"{"version": 2, "projects": {}}"#).is_err());
        assert!(ProjectTrustStore::load(&dir.path().join("missing.json")).is_empty());
    }
}

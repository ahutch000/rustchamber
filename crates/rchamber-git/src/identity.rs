//! Git identity profiles and repo-local config application.
//!
//! Applying an identity always writes repository-local configuration
//! (`git config --local`); the user's global Git configuration is never
//! modified.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::GitError;
use crate::repo::run;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct IdentityProfile {
    pub id: String,
    pub name: String,
    pub email: String,
    #[serde(default)]
    pub color: String,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub default: bool,
    /// Repo-local `commit.gpgsign=true` for commits made with this identity.
    #[serde(default)]
    pub sign_commits: bool,
    /// Repo-local `user.signingkey` value (key id or path to a key file).
    #[serde(default)]
    pub signing_key: Option<String>,
}

impl IdentityProfile {
    pub fn validate(&self) -> Result<(), String> {
        validate_identity(&self.name, &self.email)?;
        if self.sign_commits {
            let key = self
                .signing_key
                .as_deref()
                .filter(|value| !value.trim().is_empty())
                .ok_or_else(|| {
                    "A signing key is required when commit signing is enabled.".to_string()
                })?;
            validate_signing_key(key)?;
        } else if let Some(key) = self
            .signing_key
            .as_deref()
            .filter(|value| !value.trim().is_empty())
        {
            validate_signing_key(key)?;
        }
        Ok(())
    }

    pub fn signing_key_trimmed(&self) -> Option<&str> {
        self.signing_key
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty())
    }
}

pub fn validate_identity(name: &str, email: &str) -> Result<(), String> {
    let name = name.trim();
    let email = email.trim();
    if name.is_empty() {
        return Err("A name is required.".into());
    }
    if name.len() > 120 || name.chars().any(char::is_control) {
        return Err("The name is invalid.".into());
    }
    if email.is_empty() {
        return Err("An email address is required.".into());
    }
    let valid_email = email.len() <= 254
        && !email.contains(char::is_whitespace)
        && !email.chars().any(char::is_control)
        && email.split_once('@').is_some_and(|(local, domain)| {
            !local.is_empty()
                && domain.contains('.')
                && !domain.starts_with('.')
                && !domain.ends_with('.')
        });
    if !valid_email {
        return Err("Enter a valid email address.".into());
    }
    Ok(())
}

/// Accepts a key id or a path to an existing key file. Rejects options that
/// would be parsed as flags and control characters.
pub fn validate_signing_key(value: &str) -> Result<(), String> {
    let value = value.trim();
    if value.is_empty() {
        return Err("A signing key is required.".into());
    }
    if value.len() > 512 || value.chars().any(char::is_control) {
        return Err("The signing key is invalid.".into());
    }
    if value.starts_with('-') {
        return Err("The signing key must not start with '-'.".into());
    }
    let looks_like_path = value.contains('/') || value.contains('\\') || value.contains(':');
    if looks_like_path {
        let path = Path::new(value);
        if !path.is_file() {
            return Err(format!("The signing key file does not exist: {value}"));
        }
    }
    Ok(())
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LocalIdentity {
    pub name: Option<String>,
    pub email: Option<String>,
    pub signing_key: Option<String>,
    pub gpgsign: Option<bool>,
}

fn local_get(repo: &Path, key: &str) -> Option<String> {
    run(repo, &["config", "--local", "--get", key])
        .ok()
        .map(|value| value.trim().to_string())
        .filter(|value| !value.is_empty())
}

fn set_local(repo: &Path, key: &str, value: &str) -> Result<(), GitError> {
    run(repo, &["config", "--local", key, value]).map(|_| ())
}

fn unset_local(repo: &Path, key: &str) -> Result<(), GitError> {
    match run(repo, &["config", "--local", "--unset-all", key]) {
        Ok(_) => Ok(()),
        Err(_) => Ok(()),
    }
}

pub fn read_local(repo: &Path) -> Result<LocalIdentity, GitError> {
    Ok(LocalIdentity {
        name: local_get(repo, "user.name"),
        email: local_get(repo, "user.email"),
        signing_key: local_get(repo, "user.signingkey"),
        gpgsign: local_get(repo, "commit.gpgsign").map(|value| value == "true"),
    })
}

/// Writes only repo-local `user.name`, `user.email` and signing settings.
pub fn apply_local(repo: &Path, profile: &IdentityProfile) -> Result<(), String> {
    profile.validate()?;
    set_local(repo, "user.name", profile.name.trim()).map_err(|error| error.to_string())?;
    set_local(repo, "user.email", profile.email.trim()).map_err(|error| error.to_string())?;
    set_local_signing(repo, profile.sign_commits, profile.signing_key_trimmed())
        .map_err(|error| error.to_string())?;
    Ok(())
}

/// Toggles commit signing repo-locally. Turning it off writes
/// `commit.gpgsign=false` and clears `user.signingkey`.
pub fn set_local_signing(
    repo: &Path,
    enabled: bool,
    signing_key: Option<&str>,
) -> Result<(), GitError> {
    if enabled {
        let key = signing_key
            .map(str::trim)
            .filter(|value| !value.is_empty())
            .ok_or_else(|| GitError::Failed("a signing key is required".into()))?;
        validate_signing_key(key).map_err(|message| GitError::Failed(message.to_lowercase()))?;
        set_local(repo, "commit.gpgsign", "true")?;
        set_local(repo, "user.signingkey", key)?;
    } else {
        set_local(repo, "commit.gpgsign", "false")?;
        unset_local(repo, "user.signingkey")?;
    }
    Ok(())
}

/// True when the repository-local identity no longer matches the assigned
/// profile (for example because it was edited with another tool).
pub fn drifted(repo: &Path, profile: &IdentityProfile) -> Result<bool, GitError> {
    let local = read_local(repo)?;
    let name_matches = local.name.as_deref().map(str::trim) == Some(profile.name.trim());
    let email_matches = local.email.as_deref().map(str::trim) == Some(profile.email.trim());
    let signing_matches = local.gpgsign.unwrap_or(false) == profile.sign_commits;
    let key_matches = if profile.sign_commits {
        local.signing_key.as_deref().map(str::trim) == profile.signing_key_trimmed()
    } else {
        true
    };
    Ok(!(name_matches && email_matches && signing_matches && key_matches))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    fn global_config_snapshot() -> String {
        let output = Command::new("git")
            .args(["config", "--global", "--list", "--show-origin"])
            .output()
            .unwrap();
        String::from_utf8_lossy(&output.stdout).to_string()
    }

    fn profile(name: &str, email: &str) -> IdentityProfile {
        IdentityProfile {
            id: "id-1".into(),
            name: name.into(),
            email: email.into(),
            color: "blue".into(),
            icon: "user".into(),
            default: true,
            sign_commits: false,
            signing_key: None,
        }
    }

    fn init_repo(dir: &Path) {
        let status = Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(["init", "--quiet", "-b", "main"])
            .status()
            .unwrap();
        assert!(status.success());
    }

    #[test]
    fn validation_requires_name_and_email() {
        assert!(validate_identity("", "a@example.com").is_err());
        assert!(validate_identity("Sam", "").is_err());
        assert!(validate_identity("Sam", "not-an-email").is_err());
        assert!(validate_identity("Sam", "sam@example.com").is_ok());
        assert!(validate_signing_key("").is_err());
        assert!(validate_signing_key("--flag").is_err());
        assert!(validate_signing_key("ABC123").is_ok());
        assert!(validate_signing_key("C:/missing/key.gpg").is_err());
    }

    #[test]
    fn apply_writes_only_repo_local_config_and_global_stays_untouched() {
        let before_global = global_config_snapshot();
        let dir = tempfile::tempdir().unwrap();
        let repo = dir.path();
        init_repo(repo);

        let profile = profile("Repo Person", "repo@example.com");
        apply_local(repo, &profile).unwrap();
        let local = read_local(repo).unwrap();
        assert_eq!(local.name.as_deref(), Some("Repo Person"));
        assert_eq!(local.email.as_deref(), Some("repo@example.com"));
        assert!(!drifted(repo, &profile).unwrap());

        let local_name = Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(["config", "--local", "--get", "user.name"])
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&local_name.stdout).trim(),
            "Repo Person"
        );
        // The repository config file holds the identity; the global config
        // shown by git (user-wide ~/.gitconfig) is byte-for-byte unchanged and
        // never contains the repo-local identity.
        let repo_config = std::fs::read_to_string(repo.join(".git").join("config")).unwrap();
        assert!(repo_config.contains("Repo Person"));
        let after_global = global_config_snapshot();
        assert_eq!(
            before_global, after_global,
            "global gitconfig must not change"
        );
        assert!(!after_global.contains("Repo Person"));
    }

    #[test]
    fn drift_detects_external_edits() {
        let repo_dir = tempfile::tempdir().unwrap();
        let repo = repo_dir.path();
        init_repo(repo);
        let profile = profile("Sam", "sam@example.com");
        apply_local(repo, &profile).unwrap();
        assert!(!drifted(repo, &profile).unwrap());
        Command::new("git")
            .arg("-C")
            .arg(repo)
            .args(["config", "--local", "user.email", "changed@example.com"])
            .status()
            .unwrap();
        assert!(drifted(repo, &profile).unwrap());
    }

    #[test]
    fn signing_toggle_is_readable_back() {
        let repo_dir = tempfile::tempdir().unwrap();
        let repo = repo_dir.path();
        init_repo(repo);
        let mut profile = profile("Sam", "sam@example.com");
        profile.sign_commits = true;
        profile.signing_key = Some("ABC123".into());
        apply_local(repo, &profile).unwrap();
        let get = |key: &str| {
            let output = Command::new("git")
                .arg("-C")
                .arg(repo)
                .args(["config", "--local", "--get", key])
                .output()
                .unwrap();
            String::from_utf8_lossy(&output.stdout).trim().to_string()
        };
        assert_eq!(get("commit.gpgsign"), "true");
        assert_eq!(get("user.signingkey"), "ABC123");
        let local = read_local(repo).unwrap();
        assert_eq!(local.gpgsign, Some(true));
        assert_eq!(local.signing_key.as_deref(), Some("ABC123"));

        profile.sign_commits = false;
        apply_local(repo, &profile).unwrap();
        assert_eq!(get("commit.gpgsign"), "false");
        assert!(get("user.signingkey").is_empty());
    }
}

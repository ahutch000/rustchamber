//! Local vault policy for plaintext state files (`workspace.json`,
//! `drafts.json`).
//!
//! When the vault is enabled and the OS keychain is reachable, state is
//! written as AES-256-GCM envelopes keyed by a keychain-backed master key and
//! bound to the file's kind and logical path. When the vault is off, or the
//! keychain is unavailable, state stays plaintext and the UI says so instead of
//! claiming encryption.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use rchamber_trust::sealed::{
    Aad, SealError, load_sealed_with_keychain, quarantine_unreadable, write_sealed_with_keychain,
};
use rchamber_trust::{Availability, KeychainStore, SecretStore};

pub const DRAFTS_KIND: &str = "drafts";
pub const WORKSPACE_KIND: &str = "workspace";
pub const DRAFTS_LOGICAL_PATH: &str = "rustchamber/drafts.json";
pub const WORKSPACE_LOGICAL_PATH: &str = "rustchamber/workspace.json";

static VAULT_ENABLED: AtomicBool = AtomicBool::new(false);
static NOTICES: Mutex<Vec<String>> = Mutex::new(Vec::new());
static BLOCKED_SAVES: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();
static RECENT_NOTICES: Mutex<Vec<String>> = Mutex::new(Vec::new());
static LAST_NOTICE: Mutex<Option<(String, std::time::Instant)>> = Mutex::new(None);
const NOTICE_DEDUPE: std::time::Duration = std::time::Duration::from_secs(60);
const RECENT_NOTICE_LIMIT: usize = 64;

/// Vault desired state (mirrors `settings.vault_enabled`).
pub fn set_enabled(enabled: bool) {
    VAULT_ENABLED.store(enabled, Ordering::Relaxed);
}

pub fn enabled() -> bool {
    VAULT_ENABLED.load(Ordering::Relaxed)
}

/// Process-wide OS keychain handle. Constructing it probes once; operations
/// update the cached availability if the platform store changes state.
pub fn keychain_store() -> &'static KeychainStore {
    static STORE: OnceLock<KeychainStore> = OnceLock::new();
    STORE.get_or_init(KeychainStore::new)
}

pub fn keychain_available() -> bool {
    keychain_store().availability().is_available()
}

pub fn keychain_unavailable_reason() -> Option<String> {
    match keychain_store().availability() {
        Availability::Available => None,
        Availability::Unavailable(detail) => Some(detail),
    }
}

pub fn drafts_aad() -> Aad {
    Aad::new(DRAFTS_KIND, DRAFTS_LOGICAL_PATH)
}

pub fn workspace_aad() -> Aad {
    Aad::new(WORKSPACE_KIND, WORKSPACE_LOGICAL_PATH)
}

/// Queue a user-visible notice about vault state. The app drains these into
/// toasts after startup and after any save that produces one.
pub fn push_notice(notice: impl Into<String>) {
    let notice = notice.into();
    {
        let mut last = LAST_NOTICE
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        if let Some((previous, at)) = last.as_ref()
            && previous == &notice
            && at.elapsed() < NOTICE_DEDUPE
        {
            return;
        }
        *last = Some((notice.clone(), std::time::Instant::now()));
    }
    tracing::warn!(%notice, "vault state notice");
    {
        let mut recent = RECENT_NOTICES
            .lock()
            .unwrap_or_else(|error| error.into_inner());
        recent.push(notice.clone());
        if recent.len() > RECENT_NOTICE_LIMIT {
            let overflow = recent.len() - RECENT_NOTICE_LIMIT;
            recent.drain(..overflow);
        }
    }
    NOTICES
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .push(notice);
}

/// Recent notices kept for assertions (never drained by `take_notices`).
#[cfg(test)]
pub(crate) fn recent_notices() -> Vec<String> {
    RECENT_NOTICES
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .clone()
}

pub fn take_notices() -> Vec<String> {
    std::mem::take(&mut *NOTICES.lock().unwrap_or_else(|error| error.into_inner()))
}

/// True when the bytes look like a sealed envelope or a damaged envelope.
///
/// Valid JSON carrying any envelope-only key (`format`, `cipher`, `kdf`,
/// `ciphertext`, `nonce`, `kdf_params`) counts, and so does truncated JSON
/// whose raw text still contains one of those markers. Plaintext workspace and
/// draft files never use these keys.
pub fn looks_like_envelope(bytes: &[u8]) -> bool {
    if let Ok(value) = serde_json::from_slice::<serde_json::Value>(bytes) {
        return value.as_object().is_some_and(|object| {
            object.contains_key("format")
                || object.contains_key("cipher")
                || object.contains_key("kdf")
                || object.contains_key("ciphertext")
                || object.contains_key("nonce")
                || object.contains_key("kdf_params")
        });
    }
    let text = String::from_utf8_lossy(bytes);
    text.contains(rchamber_trust::ENVELOPE_FORMAT)
        || text.contains("\"cipher\"")
        || text.contains("\"kdf\"")
        || text.contains("\"ciphertext\"")
        || text.contains("\"nonce\"")
}

/// True when the file exists and currently holds a sealed envelope.
pub fn file_is_envelope(path: &Path) -> bool {
    std::fs::read(path)
        .map(|bytes| looks_like_envelope(&bytes))
        .unwrap_or(false)
}

/// True when a state file could not be loaded safely in this process, so
/// saving must refuse to overwrite it even if the keychain recovers later.
pub fn save_blocked(path: &Path) -> bool {
    BLOCKED_SAVES
        .get_or_init(|| Mutex::new(HashSet::new()))
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .contains(path)
}

fn set_save_blocked(path: &Path, blocked: bool) {
    mark_save_blocked(path, blocked);
}

/// Mark or unmark a state path as blocked from saving this session.
pub fn mark_save_blocked(path: &Path, blocked: bool) {
    let mut set = BLOCKED_SAVES
        .get_or_init(|| Mutex::new(HashSet::new()))
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    if blocked {
        set.insert(path.to_path_buf());
    } else {
        set.remove(path);
    }
}

/// User-visible notice for a refused overwrite of a blocked state file.
pub fn blocked_save_notice(path: &Path) -> String {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("state file");
    format!(
        "Refusing to overwrite {name}: it could not be loaded safely earlier. Restart RustChamber after unlocking the OS keychain or restoring the vault master key."
    )
}

/// Result of applying the vault policy while reading a state file.
#[derive(Debug)]
pub enum LoadedState {
    /// The file does not exist.
    Missing,
    /// JSON bytes ready to parse (decrypted or legacy plaintext).
    Bytes(Vec<u8>),
    /// The file exists but is unreadable/undecryptable; use defaults without
    /// overwriting the file (it was quarantined or left in place).
    Failed,
}

/// Read state bytes under the vault policy.
///
/// - Plaintext files that satisfy `valid_plaintext` always load, even when the
///   vault is on; the next save rewrites them sealed.
/// - Anything that is not valid plaintext for this state type is treated as an
///   envelope when the vault is enabled (or whenever it carries any envelope
///   marker), even if the vault toggle is off, so corrupt envelopes can never
///   parse as empty plaintext state and be overwritten.
/// - Envelope format/authentication failures quarantine to
///   `*.undecryptable-<stamp>` and unblock the path (the original bytes are
///   preserved aside).
/// - A missing master key entry also quarantines the undecryptable envelope; a
///   transient keychain failure leaves the file in place and keeps saving
///   blocked for the session.
pub fn load_state(
    path: &Path,
    aad: &Aad,
    vault_enabled: bool,
    store: &dyn SecretStore,
) -> LoadedState {
    load_state_with_validator(path, aad, vault_enabled, store, |bytes| {
        serde_json::from_slice::<serde_json::Value>(bytes).is_ok()
    })
}

/// [`load_state`] with a caller-supplied plaintext validator for the concrete
/// state type (so a corrupt file that happens to be valid JSON for another
/// type still cannot be misread as empty plaintext).
pub fn load_state_with_validator(
    path: &Path,
    aad: &Aad,
    vault_enabled: bool,
    store: &dyn SecretStore,
    valid_plaintext: impl Fn(&[u8]) -> bool,
) -> LoadedState {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            set_save_blocked(path, false);
            return LoadedState::Missing;
        }
        Err(error) => {
            set_save_blocked(path, true);
            push_notice(format!("Could not read {}: {error}", path.display()));
            return LoadedState::Failed;
        }
    };
    let valid_plain = valid_plaintext(&bytes);
    let envelope_like = looks_like_envelope(&bytes) || (vault_enabled && !valid_plain);
    if !envelope_like {
        set_save_blocked(path, false);
        return LoadedState::Bytes(bytes);
    }
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("state file");
    if !vault_enabled {
        tracing::warn!(
            path = %path.display(),
            "found a sealed state file while the vault toggle is off; opening it with the keychain"
        );
    }
    if !store.availability().is_available() {
        set_save_blocked(path, true);
        push_notice(format!(
            "{name} is sealed with the OS keychain, but the keychain is unavailable. The file was left in place and its encrypted state was not loaded."
        ));
        return LoadedState::Failed;
    }
    match load_sealed_with_keychain(store, path, aad) {
        Ok(Some(plaintext)) => {
            set_save_blocked(path, false);
            LoadedState::Bytes(plaintext)
        }
        Ok(None) => {
            set_save_blocked(path, false);
            LoadedState::Missing
        }
        Err(SealError::Quarantined {
            moved_to, source, ..
        }) => {
            set_save_blocked(path, false);
            push_notice(format!(
                "Could not decrypt {name}; preserved the unreadable file as {} ({source}). Starting from empty state.",
                moved_to.display()
            ));
            LoadedState::Failed
        }
        Err(SealError::MasterKeyMissing(reason)) => {
            // The keychain is reachable but has no usable master key for this
            // file. Preserve the undecryptable envelope so a fresh key can
            // never overwrite it in place.
            match quarantine_unreadable(path) {
                Ok(moved_to) => {
                    set_save_blocked(path, false);
                    push_notice(format!(
                        "Could not decrypt {name}: {reason}. Preserved the unreadable file as {} and started from empty state.",
                        moved_to.display()
                    ));
                }
                Err(error) => {
                    set_save_blocked(path, true);
                    push_notice(format!(
                        "Could not decrypt {name}: {reason}. The file could not be moved aside ({error}) and was left in place; saving is blocked."
                    ));
                }
            }
            LoadedState::Failed
        }
        Err(SealError::KeyUnavailable(reason)) => {
            // Transient keychain failure: the file may be perfectly valid, so
            // leave it untouched and keep saving blocked for this session.
            set_save_blocked(path, true);
            push_notice(format!(
                "Could not read the master key for {name}: {reason}. The file was left in place and saving is blocked so it is not overwritten."
            ));
            LoadedState::Failed
        }
        Err(error) => {
            set_save_blocked(path, true);
            push_notice(format!(
                "Could not decrypt {name}: {error}. The file was left in place and saving is blocked."
            ));
            LoadedState::Failed
        }
    }
}

/// Seal and atomically write `plaintext` when the vault is enabled and the
/// keychain is available. Returns `true` when the sealed file was written;
/// `false` means the caller should write plaintext (vault off, keychain
/// unavailable, or sealing failed — a failure queues a notice).
pub fn try_save_sealed(
    path: &Path,
    aad: &Aad,
    plaintext: &[u8],
    vault_enabled: bool,
    store: &dyn SecretStore,
) -> bool {
    if !vault_enabled || !store.availability().is_available() {
        return false;
    }
    match write_sealed_with_keychain(store, path, aad, plaintext) {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!(
                path = %path.display(),
                %error,
                "could not seal state; falling back to plaintext"
            );
            let name = path
                .file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("state file");
            push_notice(format!(
                "Could not seal {name}: {error}. The file was saved as plaintext instead."
            ));
            false
        }
    }
}

/// True when writing plaintext to `path` would clobber a sealed file that we
/// could not reseal. That happens while the vault is on but sealing failed or
/// the keychain is unavailable, and when the vault is off with no reachable
/// keychain to read the sealed file. With the vault off and a working keychain
/// the caller has the decrypted state in memory, so a plaintext downgrade is
/// allowed.
pub fn must_preserve_sealed_file(
    path: &Path,
    vault_enabled: bool,
    store: &dyn SecretStore,
) -> bool {
    if !vault_enabled && store.availability().is_available() {
        return false;
    }
    std::fs::read(path)
        .map(|bytes| looks_like_envelope(&bytes))
        .unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rchamber_trust::{MemoryStore, save_envelope, seal_for_keychain};

    fn json_valid(bytes: &[u8]) -> bool {
        serde_json::from_slice::<serde_json::Value>(bytes).is_ok()
    }

    #[test]
    fn envelope_detection_distinguishes_plaintext_and_sealed_bytes() {
        let store = MemoryStore::new();
        let sealed = seal_for_keychain(&store, &workspace_aad(), b"{\"version\":3}").unwrap();
        assert!(looks_like_envelope(sealed.to_json().unwrap().as_bytes()));
        assert!(!looks_like_envelope(b"{\"version\":3}"));
        assert!(!looks_like_envelope(b"not json"));
        assert!(!looks_like_envelope(b"[]"));
    }

    #[test]
    fn plaintext_files_stay_readable_when_the_vault_is_on() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        std::fs::write(&path, b"{\"plain\":true}").unwrap();
        let store = MemoryStore::new();
        let LoadedState::Bytes(bytes) =
            load_state_with_validator(&path, &workspace_aad(), true, &store, json_valid)
        else {
            panic!("expected plaintext bytes");
        };
        assert_eq!(bytes, b"{\"plain\":true}");
        assert!(path.exists());
    }

    #[test]
    fn sealed_bytes_roundtrip_through_try_save_and_load() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let store = MemoryStore::new();
        assert!(try_save_sealed(
            &path,
            &workspace_aad(),
            b"{\"secret\":1}",
            true,
            &store
        ));
        assert!(looks_like_envelope(&std::fs::read(&path).unwrap()));
        let LoadedState::Bytes(bytes) =
            load_state_with_validator(&path, &workspace_aad(), true, &store, json_valid)
        else {
            panic!("expected decrypted bytes");
        };
        assert_eq!(bytes, b"{\"secret\":1}");
    }

    #[test]
    fn vault_off_or_unavailable_keeps_plaintext() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let store = MemoryStore::new();
        assert!(!try_save_sealed(
            &path,
            &workspace_aad(),
            b"x",
            false,
            &store
        ));
        assert!(!path.exists());

        struct Down;
        impl SecretStore for Down {
            fn backend_label(&self) -> &'static str {
                "down"
            }
            fn availability(&self) -> Availability {
                Availability::Unavailable("locked".into())
            }
            fn get(&self, _: &str) -> Result<Option<String>, rchamber_trust::SecretError> {
                Err(rchamber_trust::SecretError::Unavailable {
                    detail: "locked".into(),
                })
            }
            fn set(&self, a: &str, _: &str) -> Result<(), rchamber_trust::SecretError> {
                Err(rchamber_trust::SecretError::Unavailable {
                    detail: a.to_string(),
                })
            }
            fn delete(&self, a: &str) -> Result<bool, rchamber_trust::SecretError> {
                Err(rchamber_trust::SecretError::Unavailable {
                    detail: a.to_string(),
                })
            }
        }
        let down = Down;
        assert!(!try_save_sealed(&path, &workspace_aad(), b"x", true, &down));
        assert!(!path.exists());
    }

    #[test]
    fn sealed_file_with_unavailable_keychain_is_left_in_place_with_a_notice() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let store = MemoryStore::new();
        let envelope = seal_for_keychain(&store, &workspace_aad(), b"{\"secret\":1}").unwrap();
        save_envelope(&path, &envelope).unwrap();
        let original = std::fs::read(&path).unwrap();

        struct Down;
        impl SecretStore for Down {
            fn backend_label(&self) -> &'static str {
                "down"
            }
            fn availability(&self) -> Availability {
                Availability::Unavailable("keychain locked".into())
            }
            fn get(&self, _: &str) -> Result<Option<String>, rchamber_trust::SecretError> {
                Err(rchamber_trust::SecretError::Unavailable {
                    detail: "keychain locked".into(),
                })
            }
            fn set(&self, _: &str, _: &str) -> Result<(), rchamber_trust::SecretError> {
                Err(rchamber_trust::SecretError::Unavailable {
                    detail: "keychain locked".into(),
                })
            }
            fn delete(&self, _: &str) -> Result<bool, rchamber_trust::SecretError> {
                Err(rchamber_trust::SecretError::Unavailable {
                    detail: "keychain locked".into(),
                })
            }
        }
        let down = Down;
        assert!(matches!(
            load_state_with_validator(&path, &workspace_aad(), true, &down, json_valid),
            LoadedState::Failed
        ));
        assert_eq!(std::fs::read(&path).unwrap(), original);
        let notices = recent_notices();
        assert!(
            notices
                .iter()
                .any(|notice| notice.contains("state.json is sealed")
                    && notice.contains("keychain is unavailable")),
            "expected sealed-file notice, got {notices:?}"
        );
    }

    #[test]
    fn missing_master_key_quarantines_the_unreadable_envelope() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let owner = MemoryStore::new();
        let envelope = seal_for_keychain(&owner, &workspace_aad(), b"body").unwrap();
        save_envelope(&path, &envelope).unwrap();
        let original = std::fs::read(&path).unwrap();

        // A reachable keychain without the master key cannot open the file.
        let fresh = MemoryStore::new();
        assert!(matches!(
            load_state_with_validator(&path, &workspace_aad(), true, &fresh, json_valid),
            LoadedState::Failed
        ));
        assert!(!path.exists());
        let notices = recent_notices();
        assert!(
            notices
                .iter()
                .any(|notice| notice.contains("state.json") && notice.contains("Preserved")),
            "expected preserve notice, got {notices:?}"
        );
        let quarantined: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|entry| {
                entry
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .contains(".undecryptable-")
            })
            .collect();
        assert_eq!(quarantined.len(), 1);
        assert_eq!(std::fs::read(&quarantined[0]).unwrap(), original);
    }

    #[test]
    fn decrypt_failure_quarantines_and_reports() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let original_store = MemoryStore::new();
        let envelope = seal_for_keychain(&original_store, &workspace_aad(), b"body").unwrap();
        save_envelope(&path, &envelope).unwrap();
        let original = std::fs::read(&path).unwrap();

        // Give another store its own (different) master key so opening fails
        // authentication rather than missing the key.
        let other = MemoryStore::new();
        let _ = seal_for_keychain(&other, &drafts_aad(), b"other").unwrap();
        let loaded = load_state_with_validator(&path, &workspace_aad(), true, &other, json_valid);
        assert!(matches!(loaded, LoadedState::Failed));
        assert!(!path.exists());
        let notices = recent_notices();
        assert!(
            notices
                .iter()
                .any(|notice| notice.contains("state.json") && notice.contains("preserved")),
            "expected quarantine notice, got {notices:?}"
        );
        let quarantined: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|entry| {
                entry
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .contains(".undecryptable-")
            })
            .collect();
        assert_eq!(quarantined.len(), 1);
        assert_eq!(std::fs::read(&quarantined[0]).unwrap(), original);
    }

    #[test]
    fn envelopes_missing_any_required_key_are_quarantined_not_parsed_as_plaintext() {
        let store = MemoryStore::new();
        let envelope =
            seal_for_keychain(&store, &workspace_aad(), b"{\"version\":3,\"projects\":[]}")
                .unwrap();
        let json = envelope.to_json().unwrap();
        let base: serde_json::Value = serde_json::from_str(&json).unwrap();
        for key in ["format", "version", "kdf", "cipher", "nonce", "ciphertext"] {
            for vault_enabled in [true, false] {
                let dir = tempfile::tempdir().unwrap();
                let path = dir.path().join("workspace.json");
                let mut value = base.clone();
                value.as_object_mut().unwrap().remove(key);
                let bytes = serde_json::to_vec_pretty(&value).unwrap();
                std::fs::write(&path, &bytes).unwrap();
                let loaded = load_state_with_validator(
                    &path,
                    &workspace_aad(),
                    vault_enabled,
                    &store,
                    json_valid,
                );
                assert!(
                    matches!(loaded, LoadedState::Failed),
                    "missing {key} vault={vault_enabled}"
                );
                assert!(!path.exists(), "missing {key} must be quarantined");
                let quarantined: Vec<_> = std::fs::read_dir(dir.path())
                    .unwrap()
                    .map(|entry| entry.unwrap().path())
                    .filter(|entry| {
                        entry
                            .file_name()
                            .unwrap()
                            .to_string_lossy()
                            .contains(".undecryptable-")
                    })
                    .collect();
                assert_eq!(quarantined.len(), 1, "missing {key}");
                assert_eq!(std::fs::read(&quarantined[0]).unwrap(), bytes);
                let _ = take_notices();
            }
        }
        // Mid-JSON truncation that keeps the format marker is quarantined too.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("drafts.json");
        let truncated = &json[..json.len() / 2];
        std::fs::write(&path, truncated).unwrap();
        assert!(matches!(
            load_state_with_validator(&path, &workspace_aad(), true, &store, json_valid),
            LoadedState::Failed
        ));
        assert!(!path.exists());
        let _ = take_notices();
    }

    #[test]
    fn transient_master_key_failure_leaves_file_and_blocks_saves() {
        struct Flaky;
        impl SecretStore for Flaky {
            fn backend_label(&self) -> &'static str {
                "flaky"
            }
            fn availability(&self) -> Availability {
                Availability::Available
            }
            fn get(&self, account: &str) -> Result<Option<String>, rchamber_trust::SecretError> {
                Err(rchamber_trust::SecretError::Backend {
                    account: account.to_string(),
                    detail: "temporary keychain failure".into(),
                })
            }
            fn set(&self, account: &str, _value: &str) -> Result<(), rchamber_trust::SecretError> {
                Err(rchamber_trust::SecretError::Backend {
                    account: account.to_string(),
                    detail: "temporary keychain failure".into(),
                })
            }
            fn delete(&self, account: &str) -> Result<bool, rchamber_trust::SecretError> {
                Err(rchamber_trust::SecretError::Backend {
                    account: account.to_string(),
                    detail: "temporary keychain failure".into(),
                })
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        let owner = MemoryStore::new();
        let envelope = seal_for_keychain(&owner, &workspace_aad(), b"{\"secret\":1}").unwrap();
        save_envelope(&path, &envelope).unwrap();
        let original = std::fs::read(&path).unwrap();

        assert!(matches!(
            load_state_with_validator(&path, &workspace_aad(), true, &Flaky, json_valid),
            LoadedState::Failed
        ));
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert!(
            save_blocked(&path),
            "transient failure must keep saving blocked for this session"
        );
        let notices = recent_notices();
        assert!(
            notices
                .iter()
                .any(|notice| notice.contains("state.json") && notice.contains("saving is blocked")),
            "expected blocked notice, got {notices:?}"
        );

        // Once the keychain works again, loading clears the block.
        assert!(matches!(
            load_state_with_validator(&path, &workspace_aad(), true, &owner, json_valid),
            LoadedState::Bytes(_)
        ));
        assert!(!save_blocked(&path));
        let _ = take_notices();
    }
}

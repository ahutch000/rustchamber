use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

pub use rchamber_trust::SecretPlacement;
use rchamber_trust::{MigrationOutcome, SecretStore, migrate_inline_secret, store_or_keep_inline};
use serde::{Deserialize, Serialize};

/// Version 3 stores passwords in the OS keychain when available; inline
/// `password` remains as a plaintext fallback when the keychain is unavailable.
pub const CONNECTIONS_VERSION: u32 = 3;
/// Version of `connection-secrets.json`, the keychain reference metadata file.
pub const SECRETS_VERSION: u32 = 1;

/// RustChamber config folder, honoring `RCHAMBER_CONFIG_DIR` for portable
/// runs and tests.
pub(crate) fn config_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("RCHAMBER_CONFIG_DIR").filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    let base = directories::BaseDirs::new()?;
    Some(base.config_dir().join("rustchamber"))
}
/// Storage marker for references that point at the OS keychain.
pub const SECRET_STORAGE_KEYCHAIN: &str = "keychain";
/// Keychain account used by the old app-side legacy settings password path.
/// Kept for source compatibility; [`adopt_legacy_settings_password`] replaces
/// this dead migration by attaching a leftover password to a connection.
pub const LEGACY_SETTINGS_SECRET_ACCOUNT: &str = "legacy:settings-password";

/// Keychain account for a saved connection's password.
pub fn connection_secret_account(connection_id: &str) -> String {
    format!("connection:{connection_id}")
}

fn pending_problem() -> &'static std::sync::Mutex<Option<String>> {
    static PENDING: std::sync::OnceLock<std::sync::Mutex<Option<String>>> =
        std::sync::OnceLock::new();
    PENDING.get_or_init(|| std::sync::Mutex::new(None))
}

fn remember_load_problem(message: &str) {
    *pending_problem()
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = Some(message.to_string());
}

/// Take a load problem reported by an earlier [`ConnectionSecrets::load_from`]
/// in this process (for example the UI reading the file before the backend
/// starts). The backend surfaces it once so a quarantined file is not silent.
pub fn take_pending_secret_problem() -> Option<String> {
    pending_problem()
        .lock()
        .unwrap_or_else(|error| error.into_inner())
        .take()
}

fn secret_backup_path(path: &Path, label: &str) -> PathBuf {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    path.with_file_name(format!("connection-secrets.{label}-{stamp}.json"))
}

/// One persisted reference from a connection id to its keychain entry.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct StoredSecretRef {
    pub account: String,
    pub storage: String,
}

/// Reference metadata for passwords held outside `connections.json`.
///
/// `connections.json` keeps its historical shape (so import/export and older
/// readers stay compatible); this sidecar records which connections have a
/// keychain-backed secret. `password: Some(..)` in `connections.json` is always
/// the plaintext fallback and is only kept when the keychain is unavailable.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ConnectionSecrets {
    pub version: u32,
    pub refs: BTreeMap<String, StoredSecretRef>,
    /// True when the on-disk file was unreadable or from a newer version:
    /// never overwrite it this session.
    #[serde(skip)]
    pub read_only: bool,
    /// Human-readable description of a load problem, surfaced to the user.
    #[serde(skip)]
    pub load_problem: Option<String>,
}

impl Default for ConnectionSecrets {
    fn default() -> Self {
        Self {
            version: SECRETS_VERSION,
            refs: BTreeMap::new(),
            read_only: false,
            load_problem: None,
        }
    }
}

impl ConnectionSecrets {
    pub fn path() -> Option<PathBuf> {
        Some(config_dir()?.join("connection-secrets.json"))
    }

    pub fn load() -> Self {
        let Some(path) = Self::path() else {
            return Self::default();
        };
        Self::load_from(&path)
    }

    pub fn load_from(path: &Path) -> Self {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Self::default(),
            Err(error) => {
                tracing::warn!(path = %path.display(), %error, "could not read connection secret references");
                return Self {
                    read_only: true,
                    load_problem: Some(format!(
                        "Could not read {}: {error}. Saved password references are read-only this session so the file is not overwritten.",
                        path.display()
                    )),
                    ..Self::default()
                };
            }
        };
        let text = match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(_) => {
                return Self::recover_corrupt(path, "not valid UTF-8".to_string());
            }
        };
        let mut secrets: Self = match serde_json::from_str(&text) {
            Ok(secrets) => secrets,
            Err(error) => {
                return Self::recover_corrupt(path, format!("not valid JSON: {error}"));
            }
        };
        if secrets.version > SECRETS_VERSION {
            tracing::warn!(
                path = %path.display(),
                version = secrets.version,
                "refusing to overwrite connection secret references from a newer version"
            );
            return Self {
                read_only: true,
                load_problem: Some(format!(
                    "{} was written by a newer RustChamber (version {}; this build supports {}); it is read-only this session and was not overwritten.",
                    path.display(),
                    secrets.version,
                    SECRETS_VERSION
                )),
                ..Self::default()
            };
        }
        secrets.version = SECRETS_VERSION;
        secrets.read_only = false;
        secrets.load_problem = None;
        secrets
    }

    /// Move a corrupt reference file aside (never overwrite it) and report the
    /// problem. If moving fails, keep saving disabled for the session.
    fn recover_corrupt(path: &Path, detail: String) -> Self {
        let backup = secret_backup_path(path, "corrupt");
        let mut secrets = Self::default();
        match std::fs::rename(path, &backup) {
            Ok(()) => {
                tracing::warn!(path = %path.display(), %detail, backup = %backup.display(), "moved corrupt connection secret references aside");
                let problem = format!(
                    "{} was corrupt ({detail}) and was moved aside to {}; keychain-backed passwords may need to be re-entered.",
                    path.display(),
                    backup.display()
                );
                remember_load_problem(&problem);
                secrets.load_problem = Some(problem);
            }
            Err(error) => {
                tracing::warn!(path = %path.display(), %detail, %error, "could not move corrupt connection secret references aside");
                let problem = format!(
                    "{} was corrupt ({detail}) and could not be moved aside ({error}); saving is disabled so it is not overwritten.",
                    path.display()
                );
                remember_load_problem(&problem);
                secrets.read_only = true;
                secrets.load_problem = Some(problem);
            }
        }
        secrets
    }

    pub fn save(&self) -> bool {
        let Some(path) = Self::path() else {
            return false;
        };
        self.save_to(&path)
    }

    pub fn save_to(&self, path: &Path) -> bool {
        if self.read_only {
            tracing::warn!(path = %path.display(), "refusing to overwrite read-only connection secret references");
            return false;
        }
        let Ok(bytes) = serde_json::to_vec_pretty(self) else {
            return false;
        };
        if let Err(error) = rchamber_trust::write_atomic_private(path, &bytes) {
            tracing::warn!(path = %path.display(), %error, "could not write connection secret references");
            return false;
        }
        true
    }

    /// Reference for `connection_id`, if one is recorded.
    pub fn find(&self, connection_id: &str) -> Option<&StoredSecretRef> {
        self.refs
            .get(connection_id)
            .filter(|secret| !secret.account.trim().is_empty())
    }

    pub fn set_keychain(&mut self, connection_id: &str) {
        self.refs.insert(
            connection_id.to_string(),
            StoredSecretRef {
                account: connection_secret_account(connection_id),
                storage: SECRET_STORAGE_KEYCHAIN.into(),
            },
        );
    }

    pub fn remove(&mut self, connection_id: &str) -> Option<StoredSecretRef> {
        self.refs.remove(connection_id)
    }

    /// Number of connections with a keychain reference.
    pub fn keychain_count(&self) -> usize {
        self.refs.len()
    }
}

/// Outcome of syncing inline passwords with the OS keychain.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SecretSyncReport {
    pub keychain_available: bool,
    /// Inline passwords written and verified in the keychain (inline cleared).
    pub migrated: usize,
    /// Connections whose password is already referenced in the keychain.
    pub already_in_keychain: usize,
    /// Inline passwords left untouched because the keychain failed.
    pub kept_inline: usize,
    /// Empty inline passwords cleared without touching the keychain.
    pub empty_inline: usize,
    /// Stale references removed (deleted or SSH connections).
    pub removed_refs: usize,
    /// Why inline values were kept, if any.
    pub reason: Option<String>,
}

impl SecretSyncReport {
    pub fn changed(&self) -> bool {
        self.migrated > 0 || self.empty_inline > 0 || self.removed_refs > 0
    }

    pub fn all_migrated(&self) -> bool {
        self.kept_inline == 0
    }
}

/// Summary of where saved server passwords currently live.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SecretStorageStatus {
    pub keychain: usize,
    pub inline: usize,
    pub keychain_available: bool,
    pub keychain_detail: Option<String>,
    /// True when `connection-secrets.json` could not be read safely and is
    /// read-only for this session.
    pub secrets_read_only: bool,
    /// Description of a corrupt/future reference file or a failed read.
    pub secrets_problem: Option<String>,
}

impl SecretStorageStatus {
    pub fn keychain_summary(&self) -> String {
        if self.keychain == 0 {
            "No saved server passwords are stored in the OS keychain yet.".to_string()
        } else if self.keychain == 1 {
            "1 saved server password is stored in the OS keychain.".to_string()
        } else {
            format!(
                "{} saved server passwords are stored in the OS keychain.",
                self.keychain
            )
        }
    }

    pub fn inline_summary(&self) -> Option<String> {
        if self.inline == 0 {
            None
        } else if self.inline == 1 {
            Some(
                "1 saved server password is stored as plaintext inline because the OS keychain was unavailable."
                    .to_string(),
            )
        } else {
            Some(format!(
                "{} saved server passwords are stored as plaintext inline because the OS keychain was unavailable.",
                self.inline
            ))
        }
    }
}

/// Where saved connection passwords currently live.
pub fn secret_storage_status(
    connections: &ConnectionsStore,
    secrets: &ConnectionSecrets,
    store: &dyn SecretStore,
) -> SecretStorageStatus {
    let inline = connections
        .connections
        .iter()
        .filter(|connection| {
            !connection.is_ssh()
                && connection
                    .password
                    .as_deref()
                    .is_some_and(|password| !password.is_empty())
        })
        .count();
    let keychain = connections
        .connections
        .iter()
        .filter(|connection| {
            !connection.is_ssh()
                && connection.password.as_deref().is_none_or(str::is_empty)
                && secrets.find(&connection.id).is_some()
        })
        .count();
    let (keychain_available, keychain_detail) = match store.availability() {
        rchamber_trust::Availability::Available => (true, None),
        rchamber_trust::Availability::Unavailable(detail) => (false, Some(detail)),
    };
    SecretStorageStatus {
        keychain,
        inline,
        keychain_available,
        keychain_detail,
        secrets_read_only: secrets.read_only,
        secrets_problem: secrets.load_problem.clone(),
    }
}

/// Resolve the password used to launch `connection`: the keychain entry named
/// by its reference first, otherwise the inline plaintext fallback.
pub fn resolve_connection_password(
    connection: &SavedConnection,
    secrets: &ConnectionSecrets,
    store: &dyn SecretStore,
) -> Option<String> {
    if connection.is_ssh() {
        return None;
    }
    if let Some(secret) = secrets.find(&connection.id) {
        let account = if secret.account.trim().is_empty() {
            connection_secret_account(&connection.id)
        } else {
            secret.account.clone()
        };
        match store.get(&account) {
            Ok(Some(password)) if !password.is_empty() => return Some(password),
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(
                    connection = %connection.id,
                    %error,
                    "could not read saved server password from the OS keychain; trying inline fallback"
                );
            }
        }
    }
    connection
        .password
        .clone()
        .filter(|password| !password.is_empty())
}

/// Store one password for `connection_id`, verified by read-back.
///
/// When the keychain is available the value is written and verified there and
/// `SecretPlacement::Keychain` is returned (the inline field should be cleared).
/// Otherwise the inline plaintext value must stay and its reason is returned.
pub fn store_connection_password(
    secrets: &mut ConnectionSecrets,
    store: &dyn SecretStore,
    connection_id: &str,
    password: &str,
) -> SecretPlacement {
    let account = connection_secret_account(connection_id);
    let placement = store_or_keep_inline(store, &account, password);
    match &placement {
        SecretPlacement::Keychain => secrets.set_keychain(connection_id),
        SecretPlacement::InlinePlaintext { .. } => {
            secrets.remove(connection_id);
        }
    }
    placement
}

/// Migrate inline passwords into the OS keychain and tidy stale references.
///
/// An inline value is cleared ONLY when `migrate_inline_secret` reports it
/// migrated (write + identical read-back) or empty. If the keychain is
/// unavailable or fails verification, the inline value is left untouched and
/// the failure reason is included in [`SecretSyncReport`].
pub fn sync_secrets(
    connections: &mut ConnectionsStore,
    secrets: &mut ConnectionSecrets,
    store: &dyn SecretStore,
) -> SecretSyncReport {
    let availability = store.availability();
    let mut report = SecretSyncReport {
        keychain_available: availability.is_available(),
        ..SecretSyncReport::default()
    };
    if secrets.read_only {
        report.reason = Some(
            "connection-secret references are read-only because the file could not be read safely"
                .into(),
        );
        return report;
    }
    let ids: BTreeSet<&str> = connections
        .connections
        .iter()
        .map(|connection| connection.id.as_str())
        .collect();
    let stale: Vec<String> = secrets
        .refs
        .keys()
        .filter(|id| !ids.contains(id.as_str()))
        .cloned()
        .collect();
    for id in stale {
        if let Some(secret) = secrets.refs.remove(&id) {
            let account = if secret.account.trim().is_empty() {
                connection_secret_account(&id)
            } else {
                secret.account
            };
            if let Err(error) = store.delete(&account) {
                tracing::warn!(connection = %id, %error, "could not delete keychain entry for stale connection secret");
            }
            report.removed_refs += 1;
        }
    }
    for connection in &mut connections.connections {
        if connection.is_ssh() {
            if let Some(secret) = secrets.refs.remove(&connection.id) {
                let account = if secret.account.trim().is_empty() {
                    connection_secret_account(&connection.id)
                } else {
                    secret.account
                };
                if let Err(error) = store.delete(&account) {
                    tracing::warn!(connection = %connection.id, %error, "could not delete keychain entry for SSH connection secret");
                }
                report.removed_refs += 1;
            }
            if connection.password.take().is_some() {
                report.empty_inline += 1;
            }
            continue;
        }
        let account = connection_secret_account(&connection.id);
        let inline = connection.password.clone().unwrap_or_default();
        if inline.is_empty() {
            if connection.password.is_some() {
                connection.password = None;
                report.empty_inline += 1;
            }
            if secrets.find(&connection.id).is_some_and(|secret| {
                secret.account == account && secret.storage == SECRET_STORAGE_KEYCHAIN
            }) {
                report.already_in_keychain += 1;
            }
            continue;
        }
        match migrate_inline_secret(store, &account, &inline) {
            MigrationOutcome::Migrated => {
                connection.password = None;
                secrets.set_keychain(&connection.id);
                report.migrated += 1;
            }
            MigrationOutcome::NothingToMigrate => {
                connection.password = None;
                report.empty_inline += 1;
            }
            MigrationOutcome::KeptInline { reason } => {
                // Never claim a keychain reference for a value we could not verify.
                secrets.refs.remove(&connection.id);
                report.kept_inline += 1;
                if report.reason.is_none() {
                    report.reason = Some(reason);
                }
            }
        }
    }
    connections.version = CONNECTIONS_VERSION;
    report
}

/// True when a stored password must not be carried over to the edited
/// connection because its target (kind or endpoint) changed.
pub fn connection_target_changed(previous: &SavedConnection, next: &SavedConnection) -> bool {
    match (previous.kind, next.kind) {
        (ConnectionKind::Endpoint, ConnectionKind::Endpoint) => {
            previous.endpoint.trim() != next.endpoint.trim()
        }
        // SSH connections never store passwords; converting to SSH is handled
        // by sync_secrets removing the reference.
        (ConnectionKind::Ssh, ConnectionKind::Ssh) => false,
        _ => true,
    }
}

/// Result of [`apply_connection_save`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SecretSaveOutcome {
    pub report: SecretSyncReport,
    pub target_changed: bool,
    /// Account whose old keychain entry was deleted because the target changed.
    pub invalidated_account: Option<String>,
}

/// Reconcile stored secrets after a connection was inserted or updated.
///
/// If the connection's target changed (kind or endpoint), any existing keychain
/// reference is removed and its actual account deleted before the new inline
/// value (if any) is migrated, so an old password can never be sent to a new
/// host. Inline values are then synced/verified as usual.
pub fn apply_connection_save(
    connections: &mut ConnectionsStore,
    secrets: &mut ConnectionSecrets,
    store: &dyn SecretStore,
    previous: Option<&SavedConnection>,
    id: &str,
) -> SecretSaveOutcome {
    let target_changed = previous
        .zip(connections.find(id))
        .is_some_and(|(previous, next)| connection_target_changed(previous, next));
    let mut outcome = SecretSaveOutcome {
        target_changed,
        ..SecretSaveOutcome::default()
    };
    if target_changed && let Some(secret) = secrets.remove(id) {
        let account = if secret.account.trim().is_empty() {
            connection_secret_account(id)
        } else {
            secret.account
        };
        if let Err(error) = store.delete(&account) {
            tracing::warn!(
                connection = %id,
                %error,
                "could not delete old keychain entry after the connection target changed"
            );
        }
        outcome.invalidated_account = Some(account);
    }
    outcome.report = sync_secrets(connections, secrets, store);
    outcome
}

/// Remove a connection's secret reference and delete the referenced keychain
/// account (using the stored account name, falling back to the derived one).
pub fn delete_connection_secret(
    secrets: &mut ConnectionSecrets,
    store: &dyn SecretStore,
    connection_id: &str,
) -> String {
    let account = secrets
        .remove(connection_id)
        .map(|secret| {
            if secret.account.trim().is_empty() {
                connection_secret_account(connection_id)
            } else {
                secret.account
            }
        })
        .unwrap_or_else(|| connection_secret_account(connection_id));
    if let Err(error) = store.delete(&account) {
        tracing::warn!(
            connection = %connection_id,
            %error,
            "could not delete keychain entry for removed connection"
        );
    }
    account
}

/// Outcome of [`adopt_legacy_settings_password`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum LegacySettingsSecretOutcome {
    /// No legacy password was supplied.
    None,
    /// The password was attached to an existing endpoint connection without
    /// one and migrated/kept inline per keychain availability.
    Attached {
        connection_id: String,
        placement: SecretPlacement,
    },
    /// Nothing was changed; the reason explains why the leftover value is stale.
    Stale { reason: String },
}

/// Adopt a leftover legacy `settings.json` password into an existing saved
/// endpoint connection instead of writing it to a dead keychain account.
///
/// Chooses the active endpoint connection, or the only endpoint connection.
/// If that connection already has a saved password nothing is overwritten and
/// the outcome is `Stale`. On `Attached` the caller should save both
/// `connections` and `secrets` and then clear the legacy settings field.
pub fn adopt_legacy_settings_password(
    connections: &mut ConnectionsStore,
    secrets: &mut ConnectionSecrets,
    store: &dyn SecretStore,
    password: &str,
) -> LegacySettingsSecretOutcome {
    let password = password.trim();
    if password.is_empty() {
        return LegacySettingsSecretOutcome::None;
    }
    let active_index = connections.active.as_deref().and_then(|active| {
        connections
            .connections
            .iter()
            .position(|connection| connection.id == active && !connection.is_ssh())
    });
    let target_index = active_index.or_else(|| {
        let mut endpoints = connections
            .connections
            .iter()
            .enumerate()
            .filter(|(_, connection)| !connection.is_ssh());
        let first = endpoints.next()?;
        endpoints.next().is_none().then_some(first.0)
    });
    let Some(index) = target_index else {
        return LegacySettingsSecretOutcome::Stale {
            reason: "there is no saved endpoint connection to attach the legacy password to".into(),
        };
    };
    let target = &connections.connections[index];
    let has_inline = target
        .password
        .as_deref()
        .is_some_and(|value| !value.is_empty());
    let has_ref = secrets.find(&target.id).is_some();
    if has_inline || has_ref {
        return LegacySettingsSecretOutcome::Stale {
            reason: format!(
                "connection \"{}\" already has a saved password",
                target.display_name()
            ),
        };
    }
    let connection_id = target.id.clone();
    connections.connections[index].password = Some(password.to_string());
    let report = sync_secrets(connections, secrets, store);
    let placement = match report.reason {
        Some(reason)
            if connections
                .find(&connection_id)
                .is_some_and(|connection| connection.password.is_some()) =>
        {
            SecretPlacement::InlinePlaintext { reason }
        }
        _ => SecretPlacement::Keychain,
    };
    LegacySettingsSecretOutcome::Attached {
        connection_id,
        placement,
    }
}

/// Key used for projects that belong to the managed local server rather than a
/// saved connection.
pub const LOCAL_SERVER_KEY: &str = "local";

pub fn server_key(connection: Option<&str>) -> String {
    connection.unwrap_or(LOCAL_SERVER_KEY).to_string()
}

fn default_version() -> u32 {
    0
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConnectionKind {
    #[default]
    Endpoint,
    Ssh,
}

#[derive(Clone, Default, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct SavedConnection {
    pub id: String,
    pub name: String,
    pub kind: ConnectionKind,
    pub endpoint: String,
    pub ssh: String,
    pub remote_directory: String,
    pub password: Option<String>,
    pub created_at: f64,
    pub last_used: f64,
}

impl fmt::Debug for SavedConnection {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("SavedConnection")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("kind", &self.kind)
            .field("endpoint", &self.endpoint)
            .field("ssh", &self.ssh)
            .field("remote_directory", &self.remote_directory)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .field("created_at", &self.created_at)
            .field("last_used", &self.last_used)
            .finish()
    }
}

impl SavedConnection {
    pub fn display_name(&self) -> String {
        if self.name.trim().is_empty() {
            self.summary()
        } else {
            self.name.clone()
        }
    }

    pub fn summary(&self) -> String {
        match self.kind {
            ConnectionKind::Endpoint => self.endpoint.clone(),
            ConnectionKind::Ssh => {
                if self.ssh.trim().is_empty() {
                    "ssh server".into()
                } else {
                    rchamber_api::parse_target(&self.ssh)
                        .map(|target| target.summary())
                        .unwrap_or_else(|_| self.ssh.clone())
                }
            }
        }
    }

    pub fn is_ssh(&self) -> bool {
        self.kind == ConnectionKind::Ssh
    }
}

/// A dialog value before the backend assigns or updates the stored entry.
#[derive(Clone)]
pub struct ConnectionDraft {
    pub id: Option<String>,
    pub name: String,
    pub kind: ConnectionKind,
    pub value: String,
    pub remote_directory: String,
    pub password: Option<String>,
}

impl fmt::Debug for ConnectionDraft {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ConnectionDraft")
            .field("id", &self.id)
            .field("name", &self.name)
            .field("kind", &self.kind)
            .field("value", &self.value)
            .field("remote_directory", &self.remote_directory)
            .field("password", &self.password.as_ref().map(|_| "<redacted>"))
            .finish()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct ConnectionsStore {
    #[serde(default = "default_version")]
    pub version: u32,
    pub active: Option<String>,
    pub connections: Vec<SavedConnection>,
    #[serde(skip)]
    pub read_only: bool,
}

impl Default for ConnectionsStore {
    fn default() -> Self {
        Self {
            version: CONNECTIONS_VERSION,
            active: None,
            connections: Vec::new(),
            read_only: false,
        }
    }
}

impl ConnectionsStore {
    pub fn path() -> Option<PathBuf> {
        Some(config_dir()?.join("connections.json"))
    }

    pub fn load() -> Self {
        let Some(path) = Self::path() else {
            return Self::default();
        };
        Self::load_path(&path)
    }

    /// Loads saved connections from an explicit path.
    ///
    /// Mirrors [`Self::load`]: a missing file yields defaults, while corrupt or
    /// future-version files move aside or mark the store read-only.
    pub fn load_from(path: &Path) -> Self {
        Self::load_path(path)
    }

    fn load_path(path: &Path) -> Self {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Self::default(),
            Err(error) => {
                tracing::warn!(path = %path.display(), %error, "could not read connections");
                return Self {
                    read_only: true,
                    ..Self::default()
                };
            }
        };
        let text = match String::from_utf8(bytes) {
            Ok(text) => text,
            Err(_) => {
                tracing::warn!(path = %path.display(), "connections file is not valid UTF-8");
                let corrupt =
                    path.with_file_name(format!("connections.corrupt-{}.json", now_ms() as u64));
                let _ = std::fs::rename(path, corrupt);
                return Self::default();
            }
        };
        match serde_json::from_str::<Self>(&text) {
            Ok(store) => match accept_version(store) {
                Some(store) => store,
                None => {
                    tracing::warn!(path = %path.display(), "connections file is from a newer version");
                    let backup =
                        path.with_file_name(format!("connections.future-{}.json", now_ms() as u64));
                    let _ = std::fs::copy(path, backup);
                    Self {
                        read_only: true,
                        ..Self::default()
                    }
                }
            },
            Err(error) => {
                tracing::warn!(path = %path.display(), %error, "connections file is corrupt");
                let corrupt =
                    path.with_file_name(format!("connections.corrupt-{}.json", now_ms() as u64));
                let _ = std::fs::rename(path, corrupt);
                Self::default()
            }
        }
    }

    /// Seed `connections.json` from the legacy settings endpoint once.
    ///
    /// The settings fields are not consulted again after the file exists.
    pub fn migrate_legacy(&mut self, endpoint: Option<&str>, password: Option<&str>) -> bool {
        let Some(path) = Self::path() else {
            return false;
        };
        self.migrate_legacy_path(&path, endpoint, password)
    }

    fn migrate_legacy_path(
        &mut self,
        path: &Path,
        endpoint: Option<&str>,
        password: Option<&str>,
    ) -> bool {
        if path.exists() {
            return false;
        }
        let mut migrated = false;
        if let Some(endpoint) = endpoint.map(str::trim).filter(|value| !value.is_empty()) {
            let id = self.fresh_id(now_ms());
            let entry = SavedConnection {
                id: id.clone(),
                name: fallback_name(ConnectionKind::Endpoint, endpoint),
                kind: ConnectionKind::Endpoint,
                endpoint: endpoint.to_string(),
                ssh: String::new(),
                remote_directory: String::new(),
                password: password
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(str::to_string),
                created_at: now_ms(),
                last_used: now_ms(),
            };
            self.connections.push(entry);
            self.active = Some(id);
            migrated = true;
        }
        if migrated {
            self.save_path(path)
        } else {
            false
        }
    }

    pub fn save(&self) -> bool {
        let Some(path) = Self::path() else {
            return false;
        };
        self.save_path(&path)
    }

    /// Saves connections atomically and privately to an explicit path.
    pub fn save_to(&self, path: &Path) -> bool {
        self.save_path(path)
    }

    fn save_path(&self, path: &Path) -> bool {
        if self.read_only {
            tracing::warn!(path = %path.display(), "refusing to overwrite an unreadable connections file");
            return false;
        }
        static SAVE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = SAVE.lock().unwrap_or_else(|error| error.into_inner());
        let Some(parent) = path.parent() else {
            return false;
        };
        if let Err(error) = std::fs::create_dir_all(parent) {
            tracing::warn!(path = %path.display(), %error, "could not create connections directory");
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
        let text = match serde_json::to_string_pretty(self) {
            Ok(text) => text,
            Err(error) => {
                tracing::warn!(%error, "could not serialize connections");
                return false;
            }
        };
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default();
        let tmp = path.with_extension(format!("json.tmp-{}-{stamp}", std::process::id()));
        let mut options = std::fs::OpenOptions::new();
        options.create_new(true).truncate(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let write = options.open(&tmp).and_then(|mut file| {
            use std::io::Write;
            file.write_all(text.as_bytes())?;
            file.sync_all()
        });
        if let Err(error) = write {
            tracing::warn!(path = %path.display(), %error, "could not write connections");
            let _ = std::fs::remove_file(&tmp);
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        if let Err(error) = std::fs::rename(&tmp, path) {
            tracing::warn!(path = %path.display(), %error, "could not replace connections");
            let _ = std::fs::remove_file(&tmp);
            return false;
        }
        true
    }

    pub fn connections(&self) -> &[SavedConnection] {
        &self.connections
    }

    pub fn catalog(&self) -> Vec<SavedConnection> {
        self.connections.clone()
    }

    pub fn find(&self, id: &str) -> Option<&SavedConnection> {
        self.connections
            .iter()
            .find(|connection| connection.id == id)
    }

    pub fn active_id(&self) -> Option<&str> {
        self.active.as_deref()
    }

    pub fn active_connection(&self) -> Option<&SavedConnection> {
        self.active.as_deref().and_then(|id| self.find(id))
    }

    pub fn set_active(&mut self, id: Option<String>, now: f64) {
        let id = id.filter(|id| self.find(id).is_some());
        if let Some(id) = &id
            && let Some(connection) = self.connections.iter_mut().find(|entry| entry.id == *id)
        {
            connection.last_used = now;
        }
        self.active = id;
    }

    pub fn upsert(&mut self, draft: ConnectionDraft, now: f64) -> String {
        let value = draft.value.trim().to_string();
        let name = draft.name.trim().to_string();
        let name = if name.is_empty() {
            fallback_name(draft.kind, &value)
        } else {
            name
        };
        let password = match draft.kind {
            ConnectionKind::Endpoint => draft
                .password
                .map(|password| password.trim().to_string())
                .filter(|password| !password.is_empty()),
            ConnectionKind::Ssh => None,
        };
        let remote_directory = if draft.kind == ConnectionKind::Ssh {
            draft.remote_directory.trim().to_string()
        } else {
            String::new()
        };
        if let Some(id) = draft.id.as_deref()
            && let Some(connection) = self.connections.iter_mut().find(|entry| entry.id == id)
        {
            connection.name = name;
            connection.kind = draft.kind;
            connection.endpoint = if draft.kind == ConnectionKind::Endpoint {
                value.clone()
            } else {
                String::new()
            };
            connection.ssh = if draft.kind == ConnectionKind::Ssh {
                value
            } else {
                String::new()
            };
            connection.remote_directory = remote_directory;
            connection.password = password;
            return connection.id.clone();
        }
        let id = self.fresh_id(now);
        self.connections.push(SavedConnection {
            id: id.clone(),
            name,
            kind: draft.kind,
            endpoint: if draft.kind == ConnectionKind::Endpoint {
                value.clone()
            } else {
                String::new()
            },
            ssh: if draft.kind == ConnectionKind::Ssh {
                value
            } else {
                String::new()
            },
            remote_directory,
            password,
            created_at: now,
            last_used: 0.0,
        });
        id
    }

    pub fn remove(&mut self, id: &str) {
        self.connections.retain(|connection| connection.id != id);
        if self.active.as_deref() == Some(id) {
            self.active = None;
        }
    }

    pub fn replace_entries(&mut self, entries: Vec<SavedConnection>, active: Option<String>) {
        self.connections = entries;
        self.active = active.filter(|id| self.connections.iter().any(|entry| entry.id == *id));
    }

    fn fresh_id(&self, now: f64) -> String {
        let stamp = now as u64;
        let mut sequence = 0u64;
        loop {
            let candidate = format!("conn:{stamp}:{sequence}");
            if !self
                .connections
                .iter()
                .any(|connection| connection.id == candidate)
            {
                return candidate;
            }
            sequence += 1;
        }
    }
}

fn accept_version(mut store: ConnectionsStore) -> Option<ConnectionsStore> {
    if store.version > CONNECTIONS_VERSION {
        return None;
    }
    store.version = CONNECTIONS_VERSION;
    if let Some(active) = store.active.clone()
        && !store.connections.iter().any(|entry| entry.id == active)
    {
        store.active = None;
    }
    Some(store)
}

fn fallback_name(kind: ConnectionKind, value: &str) -> String {
    match kind {
        ConnectionKind::Endpoint => {
            let without_scheme = value
                .split_once("://")
                .map(|(_, rest)| rest)
                .unwrap_or(value);
            let host = without_scheme
                .split('/')
                .next()
                .unwrap_or(without_scheme)
                .trim();
            if host.is_empty() {
                "Server".into()
            } else {
                host.to_string()
            }
        }
        ConnectionKind::Ssh => rchamber_api::parse_target(value)
            .map(|target| target.summary())
            .unwrap_or_else(|_| "SSH server".into()),
    }
}

fn now_ms() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as f64)
        .unwrap_or(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn draft(value: &str) -> ConnectionDraft {
        ConnectionDraft {
            id: None,
            name: String::new(),
            kind: ConnectionKind::Endpoint,
            value: value.into(),
            remote_directory: String::new(),
            password: Some("secret".into()),
        }
    }

    #[test]
    fn roundtrip_preserves_entries_and_active_connection() {
        let mut store = ConnectionsStore::default();
        let id = store.upsert(draft("http://127.0.0.1:4100"), 10.0);
        store.set_active(Some(id.clone()), 11.0);

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("connections.json");
        store.save_path(&path);
        let restored = ConnectionsStore::load_path(&path);

        assert_eq!(restored.version, CONNECTIONS_VERSION);
        assert_eq!(restored.connections.len(), 1);
        assert_eq!(restored.connections[0].id, id);
        assert_eq!(restored.connections[0].endpoint, "http://127.0.0.1:4100");
        assert_eq!(restored.connections[0].password.as_deref(), Some("secret"));
        assert_eq!(restored.active_id(), Some(id.as_str()));
        assert_eq!(
            restored.active_connection().map(|entry| entry.last_used),
            Some(11.0)
        );
    }

    #[test]
    fn old_files_load_with_defaults() {
        let text = r#"{
            "version": 1,
            "connections": [
                {"id":"conn:1:0","name":"Old","kind":"endpoint","endpoint":"http://127.0.0.1:1"}
            ]
        }"#;
        let store: ConnectionsStore = serde_json::from_str(text).unwrap();
        assert!(store.active.is_none());
        assert_eq!(store.connections[0].endpoint, "http://127.0.0.1:1");
        assert!(store.connections[0].ssh.is_empty());
        assert!(store.connections[0].remote_directory.is_empty());
        assert_eq!(store.connections[0].last_used, 0.0);
    }

    #[test]
    fn ssh_drafts_store_no_password_and_keep_the_raw_command() {
        let mut store = ConnectionsStore::default();
        let id = store.upsert(
            ConnectionDraft {
                id: None,
                name: "Remote".into(),
                kind: ConnectionKind::Ssh,
                value: "ssh -p 2222 me@example.com".into(),
                remote_directory: "/srv/project".into(),
                password: Some("ignored".into()),
            },
            5.0,
        );
        let entry = store.find(&id).unwrap();
        assert!(entry.is_ssh());
        assert_eq!(entry.ssh, "ssh -p 2222 me@example.com");
        assert!(entry.endpoint.is_empty());
        assert_eq!(entry.remote_directory, "/srv/project");
        assert!(entry.password.is_none());
        assert_eq!(entry.name, "Remote");
    }

    #[test]
    fn upsert_updates_existing_and_remove_clears_active() {
        let mut store = ConnectionsStore::default();
        let id = store.upsert(draft("http://127.0.0.1:4100"), 1.0);
        store.set_active(Some(id.clone()), 2.0);
        store.upsert(
            ConnectionDraft {
                id: Some(id.clone()),
                name: "Renamed".into(),
                kind: ConnectionKind::Endpoint,
                value: "http://127.0.0.1:4200".into(),
                remote_directory: String::new(),
                password: None,
            },
            3.0,
        );
        assert_eq!(store.connections.len(), 1);
        assert_eq!(store.connections[0].name, "Renamed");
        assert_eq!(store.connections[0].endpoint, "http://127.0.0.1:4200");
        assert!(store.connections[0].password.is_none());
        store.remove(&id);
        assert!(store.connections.is_empty());
        assert!(store.active.is_none());
    }

    #[test]
    fn corrupt_and_future_files_move_aside() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("connections.json");
        std::fs::write(&path, "not json").unwrap();
        let store = ConnectionsStore::load_path(&path);
        assert!(store.connections.is_empty());
        assert!(!path.exists());
        let moved: Vec<_> = std::fs::read_dir(directory.path())
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("connections.corrupt-"))
            .collect();
        assert_eq!(moved.len(), 1);

        let future = ConnectionsStore {
            version: CONNECTIONS_VERSION + 1,
            ..ConnectionsStore::default()
        };
        std::fs::write(&path, serde_json::to_string(&future).unwrap()).unwrap();
        let store = ConnectionsStore::load_path(&path);
        assert!(store.connections.is_empty());
        let backups: Vec<_> = std::fs::read_dir(directory.path())
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("connections.future-"))
            .collect();
        assert_eq!(backups.len(), 1);
    }

    #[test]
    fn legacy_settings_endpoint_becomes_the_only_initial_entry() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("connections.json");
        let mut store = ConnectionsStore::default();
        assert!(store.migrate_legacy_path(&path, Some("http://127.0.0.1:5100"), Some("legacy")));

        let restored = ConnectionsStore::load_path(&path);
        assert_eq!(restored.connections.len(), 1);
        assert_eq!(restored.connections[0].name, "127.0.0.1:5100");
        assert_eq!(restored.connections[0].password.as_deref(), Some("legacy"));
        assert_eq!(
            restored.active_id(),
            Some(restored.connections[0].id.as_str())
        );

        // Once the file exists the legacy settings values never seed again.
        assert!(!store.migrate_legacy_path(&path, Some("http://127.0.0.1:5200"), Some("other")));
        let restored = ConnectionsStore::load_path(&path);
        assert_eq!(restored.connections.len(), 1);
    }

    #[test]
    fn replacing_entries_adopts_and_cleans_the_active_id() {
        let mut store = ConnectionsStore::default();
        let id = store.upsert(draft("http://127.0.0.1:4100"), 1.0);
        store.set_active(Some(id.clone()), 2.0);
        store.replace_entries(store.connections().to_vec(), Some(id.clone()));
        assert_eq!(store.active_id(), Some(id.as_str()));
        store.replace_entries(Vec::new(), Some(id));
        assert!(store.active.is_none());
    }

    #[test]
    fn a_failed_atomic_write_leaves_the_existing_file_alone() {
        let directory = tempfile::tempdir().unwrap();
        let blocked = directory.path().join("blocked");
        std::fs::write(&blocked, "occupied").unwrap();
        let store = ConnectionsStore::default();
        assert!(!store.save_path(&blocked.join("connections.json")));
        assert_eq!(std::fs::read_to_string(&blocked).unwrap(), "occupied");
    }

    #[test]
    fn unversioned_files_load_and_sanitize_a_dangling_active_id() {
        let text = r#"{
            "connections": [
                {"id":"conn:1:0","name":"Old","kind":"endpoint","endpoint":"http://127.0.0.1:1"}
            ],
            "active": "conn:missing"
        }"#;
        let parsed: ConnectionsStore = serde_json::from_str(text).unwrap();
        assert_eq!(parsed.version, 0);
        let store = accept_version(parsed).unwrap();
        assert_eq!(store.version, CONNECTIONS_VERSION);
        assert!(store.active.is_none());
        assert_eq!(store.connections.len(), 1);
    }

    #[test]
    fn migration_reports_failure_when_the_file_cannot_be_written() {
        let directory = tempfile::tempdir().unwrap();
        let blocked = directory.path().join("blocked");
        std::fs::write(&blocked, "occupied").unwrap();
        let mut store = ConnectionsStore::default();
        assert!(!store.migrate_legacy_path(
            &blocked.join("connections.json"),
            Some("http://127.0.0.1:5100"),
            None
        ));
        assert_eq!(std::fs::read_to_string(&blocked).unwrap(), "occupied");
    }

    #[test]
    fn invalid_utf8_moves_aside_instead_of_overwriting() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("connections.json");
        std::fs::write(&path, [0xff, 0xfe, 0x00]).unwrap();
        let store = ConnectionsStore::load_path(&path);
        assert!(store.connections.is_empty());
        assert!(!path.exists());
        let moved: Vec<_> = std::fs::read_dir(directory.path())
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with("connections.corrupt-"))
            .collect();
        assert_eq!(moved.len(), 1);
    }

    #[cfg(unix)]
    #[test]
    fn saved_files_are_private() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("connections.json");
        let store = ConnectionsStore::default();
        assert!(store.save_path(&path));
        assert_eq!(
            std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            std::fs::metadata(directory.path())
                .unwrap()
                .permissions()
                .mode()
                & 0o777,
            0o700
        );
    }

    #[test]
    fn version_three_migrates_inline_passwords_into_the_keychain() {
        use rchamber_trust::MemoryStore;

        assert_eq!(CONNECTIONS_VERSION, 3);
        let mut store = ConnectionsStore::default();
        let id = store.upsert(draft("http://127.0.0.1:4100"), 10.0);
        let second = store.upsert(
            ConnectionDraft {
                id: None,
                name: "No password".into(),
                kind: ConnectionKind::Endpoint,
                value: "http://127.0.0.1:4200".into(),
                remote_directory: String::new(),
                password: None,
            },
            11.0,
        );
        let mut secrets = ConnectionSecrets::default();
        let keychain = MemoryStore::new();

        let report = sync_secrets(&mut store, &mut secrets, &keychain);
        assert!(report.keychain_available);
        assert_eq!(report.migrated, 1);
        assert_eq!(report.kept_inline, 0);
        assert!(report.changed());
        assert!(report.all_migrated());

        let connection = store.find(&id).unwrap();
        assert!(
            connection.password.is_none(),
            "inline secret is cleared after verified migration"
        );
        let account = connection_secret_account(&id);
        assert_eq!(
            secrets.find(&id).map(|secret| secret.account.as_str()),
            Some(account.as_str())
        );
        assert_eq!(secrets.find(&id).unwrap().storage, SECRET_STORAGE_KEYCHAIN);
        assert_eq!(keychain.get(&account).unwrap().as_deref(), Some("secret"));
        assert!(secrets.find(&second).is_none());

        assert_eq!(
            resolve_connection_password(connection, &secrets, &keychain).as_deref(),
            Some("secret")
        );

        // A second sync is idempotent and reports the keychain reference.
        let again = sync_secrets(&mut store, &mut secrets, &keychain);
        assert_eq!(again.migrated, 0);
        assert_eq!(again.already_in_keychain, 1);
        assert!(!again.changed());

        // References persist in their own metadata file, connections stay v3.
        let directory = tempfile::tempdir().unwrap();
        let connections_path = directory.path().join("connections.json");
        let secrets_path = directory.path().join("connection-secrets.json");
        assert!(store.save_to(&connections_path));
        assert!(secrets.save_to(&secrets_path));
        let saved: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&connections_path).unwrap()).unwrap();
        assert_eq!(saved["version"], 3);
        assert!(saved["connections"][0]["password"].is_null());
        let restored = ConnectionsStore::load_from(&connections_path);
        let restored_secrets = ConnectionSecrets::load_from(&secrets_path);
        let restored_connection = restored.find(&id).unwrap();
        assert!(restored_connection.password.is_none());
        assert_eq!(
            resolve_connection_password(restored_connection, &restored_secrets, &keychain)
                .as_deref(),
            Some("secret")
        );

        let status = secret_storage_status(&restored, &restored_secrets, &keychain);
        assert_eq!(status.keychain, 1);
        assert_eq!(status.inline, 0);
        assert!(status.keychain_available);
        assert!(
            status
                .keychain_summary()
                .contains("1 saved server password")
        );
        assert!(status.inline_summary().is_none());
    }

    #[test]
    fn unavailable_keychain_keeps_inline_passwords_and_falls_back() {
        use rchamber_trust::{Availability, SecretError};

        struct Down;
        impl SecretStore for Down {
            fn backend_label(&self) -> &'static str {
                "down"
            }
            fn availability(&self) -> Availability {
                Availability::Unavailable("keychain locked".into())
            }
            fn get(&self, _account: &str) -> Result<Option<String>, SecretError> {
                Err(SecretError::Unavailable {
                    detail: "keychain locked".into(),
                })
            }
            fn set(&self, _account: &str, _value: &str) -> Result<(), SecretError> {
                Err(SecretError::Unavailable {
                    detail: "keychain locked".into(),
                })
            }
            fn delete(&self, _account: &str) -> Result<bool, SecretError> {
                Err(SecretError::Unavailable {
                    detail: "keychain locked".into(),
                })
            }
        }

        let mut store = ConnectionsStore::default();
        let id = store.upsert(draft("http://127.0.0.1:4100"), 10.0);
        let mut secrets = ConnectionSecrets::default();
        let report = sync_secrets(&mut store, &mut secrets, &Down);
        assert!(!report.keychain_available);
        assert_eq!(report.migrated, 0);
        assert_eq!(report.kept_inline, 1);
        assert!(!report.all_migrated());
        assert_eq!(report.reason.as_deref(), Some("keychain locked"));
        assert!(secrets.refs.is_empty());

        let connection = store.find(&id).unwrap();
        assert_eq!(connection.password.as_deref(), Some("secret"));
        assert_eq!(
            resolve_connection_password(connection, &secrets, &Down).as_deref(),
            Some("secret"),
            "inline plaintext remains the fallback"
        );

        let status = secret_storage_status(&store, &secrets, &Down);
        assert_eq!(status.keychain, 0);
        assert_eq!(status.inline, 1);
        assert!(!status.keychain_available);
        assert!(
            status
                .inline_summary()
                .unwrap()
                .contains("plaintext inline")
        );
    }

    #[test]
    fn sync_removes_stale_references_for_deleted_and_ssh_connections() {
        use rchamber_trust::MemoryStore;

        let mut store = ConnectionsStore::default();
        store.upsert(
            ConnectionDraft {
                id: None,
                name: "Remote".into(),
                kind: ConnectionKind::Ssh,
                value: "ssh me@example.com".into(),
                remote_directory: String::new(),
                password: Some("ignored".into()),
            },
            1.0,
        );
        let ssh_id = store.connections[0].id.clone();
        let mut secrets = ConnectionSecrets::default();
        secrets.set_keychain("conn:deleted:0");
        secrets.set_keychain(&ssh_id);

        let report = sync_secrets(&mut store, &mut secrets, &MemoryStore::new());
        assert_eq!(report.removed_refs, 2);
        assert!(secrets.refs.is_empty());
        assert!(store.connections[0].password.is_none());
    }

    #[test]
    fn keychain_reference_wins_over_inline_and_falls_back_when_missing() {
        use rchamber_trust::MemoryStore;

        let mut store = ConnectionsStore::default();
        let id = store.upsert(draft("http://127.0.0.1:4100"), 10.0);
        let connection = store.find(&id).unwrap();
        let mut secrets = ConnectionSecrets::default();
        let keychain = MemoryStore::new();
        secrets.set_keychain(&id);
        keychain
            .set(&connection_secret_account(&id), "from-keychain")
            .unwrap();

        assert_eq!(
            resolve_connection_password(connection, &secrets, &keychain).as_deref(),
            Some("from-keychain")
        );
        // Missing keychain entry falls back to the inline value.
        assert_eq!(
            resolve_connection_password(connection, &secrets, &MemoryStore::new()).as_deref(),
            Some("secret")
        );
        // Without a reference the inline plaintext fallback is used.
        assert_eq!(
            resolve_connection_password(connection, &ConnectionSecrets::default(), &keychain)
                .as_deref(),
            Some("secret")
        );
        // Without either source there is no password.
        let mut bare = connection.clone();
        bare.password = None;
        assert_eq!(
            resolve_connection_password(&bare, &ConnectionSecrets::default(), &keychain),
            None
        );
    }

    #[test]
    fn storing_one_password_verifies_it_or_reports_inline_fallback() {
        use rchamber_trust::MemoryStore;

        let mut secrets = ConnectionSecrets::default();
        let keychain = MemoryStore::new();
        let placement = store_connection_password(&mut secrets, &keychain, "conn:1:0", " pa55 ");
        // store_connection_password does not trim; the caller trims input.
        assert!(placement.is_keychain());
        assert_eq!(
            keychain
                .get(&connection_secret_account("conn:1:0"))
                .unwrap()
                .as_deref(),
            Some(" pa55 ")
        );
        assert!(secrets.find("conn:1:0").is_some());
    }

    #[test]
    fn secret_reference_file_quarantines_corrupt_and_blocks_future_overwrite() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("connection-secrets.json");
        std::fs::write(&path, "not json").unwrap();
        let corrupt = ConnectionSecrets::load_from(&path);
        assert!(corrupt.refs.is_empty());
        assert!(!corrupt.read_only);
        let problem = corrupt.load_problem.as_deref().unwrap();
        assert!(problem.contains("moved aside"), "{problem}");
        assert!(!path.exists(), "corrupt references must be moved aside");
        let moved: Vec<_> = std::fs::read_dir(directory.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|entry| {
                entry
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("connection-secrets.corrupt-")
            })
            .collect();
        assert_eq!(moved.len(), 1);
        assert_eq!(std::fs::read_to_string(&moved[0]).unwrap(), "not json");
        // New metadata can be written now that the corrupt file moved aside.
        assert!(ConnectionSecrets::default().save_to(&path));

        let future = serde_json::json!({
            "version": SECRETS_VERSION + 1,
            "refs": {"conn:1:0": {"account": "connection:conn:1:0", "storage": "keychain"}}
        });
        std::fs::write(&path, future.to_string()).unwrap();
        let ignored = ConnectionSecrets::load_from(&path);
        assert!(ignored.refs.is_empty());
        assert!(ignored.read_only, "future references must be read-only");
        assert!(
            ignored
                .load_problem
                .as_deref()
                .is_some_and(|problem| problem.contains("newer RustChamber"))
        );
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            future.to_string(),
            "future file is never overwritten"
        );
        assert!(!ignored.save_to(&path), "read-only save must be refused");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), future.to_string());

        // Read-only secret references must not migrate or clear inline passwords,
        // otherwise the inline value would be lost when the file refuses saving.
        use rchamber_trust::MemoryStore;
        let mut store = ConnectionsStore::default();
        let mut draft = draft("http://127.0.0.1:4100");
        draft.password = Some("inline-pass".into());
        let id = store.upsert(draft, 1.0);
        let mut read_only = ignored.clone();
        let keychain = MemoryStore::new();
        let report = sync_secrets(&mut store, &mut read_only, &keychain);
        assert_eq!(report.migrated, 0);
        assert!(report.reason.is_some());
        assert_eq!(
            store.find(&id).unwrap().password.as_deref(),
            Some("inline-pass"),
            "inline password must stay on the connection while references are read-only"
        );
        assert!(
            keychain
                .get(&connection_secret_account(&id))
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn changing_the_endpoint_invalidates_the_stored_keychain_password() {
        use rchamber_trust::MemoryStore;

        let mut store = ConnectionsStore::default();
        let id = store.upsert(draft("http://127.0.0.1:4100"), 10.0);
        let mut secrets = ConnectionSecrets::default();
        let keychain = MemoryStore::new();
        let first = apply_connection_save(&mut store, &mut secrets, &keychain, None, &id);
        assert!(!first.target_changed);
        assert_eq!(first.report.migrated, 1);
        let account = connection_secret_account(&id);
        assert_eq!(keychain.get(&account).unwrap().as_deref(), Some("secret"));

        // Same endpoint, new name, blank password: keep the keychain secret.
        let previous = store.find(&id).unwrap().clone();
        store.upsert(
            ConnectionDraft {
                id: Some(id.clone()),
                name: "Renamed".into(),
                kind: ConnectionKind::Endpoint,
                value: "http://127.0.0.1:4100".into(),
                remote_directory: String::new(),
                password: None,
            },
            11.0,
        );
        let kept = apply_connection_save(&mut store, &mut secrets, &keychain, Some(&previous), &id);
        assert!(!kept.target_changed);
        assert_eq!(kept.report.already_in_keychain, 1);
        assert!(secrets.find(&id).is_some());
        assert_eq!(keychain.get(&account).unwrap().as_deref(), Some("secret"));

        // New endpoint with a blank password field: old secret is deleted.
        let previous = store.find(&id).unwrap().clone();
        store.upsert(
            ConnectionDraft {
                id: Some(id.clone()),
                name: "Renamed".into(),
                kind: ConnectionKind::Endpoint,
                value: "http://127.0.0.1:9999".into(),
                remote_directory: String::new(),
                password: None,
            },
            12.0,
        );
        let invalidated =
            apply_connection_save(&mut store, &mut secrets, &keychain, Some(&previous), &id);
        assert!(invalidated.target_changed);
        assert_eq!(
            invalidated.invalidated_account.as_deref(),
            Some(account.as_str())
        );
        assert!(secrets.find(&id).is_none());
        assert_eq!(
            keychain.get(&account).unwrap(),
            None,
            "old keychain entry must be deleted"
        );
        let edited = store.find(&id).unwrap();
        assert!(edited.password.is_none());
        assert_eq!(
            resolve_connection_password(edited, &secrets, &keychain),
            None
        );

        // New endpoint with a new password stores the new value.
        let previous = edited.clone();
        store.upsert(
            ConnectionDraft {
                id: Some(id.clone()),
                name: "Renamed".into(),
                kind: ConnectionKind::Endpoint,
                value: "http://127.0.0.1:8888".into(),
                remote_directory: String::new(),
                password: Some("new-password".into()),
            },
            13.0,
        );
        let replaced =
            apply_connection_save(&mut store, &mut secrets, &keychain, Some(&previous), &id);
        assert!(replaced.target_changed);
        assert_eq!(replaced.report.migrated, 1);
        assert_eq!(
            keychain.get(&account).unwrap().as_deref(),
            Some("new-password")
        );
        assert_eq!(
            resolve_connection_password(store.find(&id).unwrap(), &secrets, &keychain).as_deref(),
            Some("new-password")
        );
    }

    #[test]
    fn sync_deletes_actual_accounts_for_stale_and_ssh_references() {
        use rchamber_trust::MemoryStore;

        let mut store = ConnectionsStore::default();
        store.upsert(
            ConnectionDraft {
                id: None,
                name: "Remote".into(),
                kind: ConnectionKind::Ssh,
                value: "ssh me@example.com".into(),
                remote_directory: String::new(),
                password: None,
            },
            1.0,
        );
        let ssh_id = store.connections[0].id.clone();
        let mut secrets = ConnectionSecrets::default();
        secrets.refs.insert(
            "conn:deleted:0".into(),
            StoredSecretRef {
                account: "connection:custom-stale-account".into(),
                storage: SECRET_STORAGE_KEYCHAIN.into(),
            },
        );
        secrets.set_keychain(&ssh_id);
        let keychain = MemoryStore::new();
        keychain
            .set("connection:custom-stale-account", "old-stale")
            .unwrap();
        keychain
            .set(&connection_secret_account(&ssh_id), "old-ssh")
            .unwrap();

        let report = sync_secrets(&mut store, &mut secrets, &keychain);
        assert_eq!(report.removed_refs, 2);
        assert!(secrets.refs.is_empty());
        assert_eq!(
            keychain.get("connection:custom-stale-account").unwrap(),
            None,
            "stale reference's actual account must be deleted"
        );
        assert_eq!(
            keychain.get(&connection_secret_account(&ssh_id)).unwrap(),
            None
        );
    }

    #[test]
    fn deleting_a_connection_secret_uses_the_stored_account_name() {
        use rchamber_trust::MemoryStore;

        let keychain = MemoryStore::new();
        let mut secrets = ConnectionSecrets::default();
        secrets.refs.insert(
            "conn:old:0".into(),
            StoredSecretRef {
                account: "connection:legacy-account".into(),
                storage: SECRET_STORAGE_KEYCHAIN.into(),
            },
        );
        keychain.set("connection:legacy-account", "secret").unwrap();
        keychain
            .set("connection:conn:old:0", "derived-wrong")
            .unwrap();

        let deleted = delete_connection_secret(&mut secrets, &keychain, "conn:old:0");
        assert_eq!(deleted, "connection:legacy-account");
        assert!(secrets.refs.is_empty());
        assert_eq!(keychain.get("connection:legacy-account").unwrap(), None);
        assert_eq!(
            keychain.get("connection:conn:old:0").unwrap().as_deref(),
            Some("derived-wrong"),
            "derived account is only the fallback when no reference exists"
        );

        // Without a reference the derived account is deleted (cleans old orphans).
        delete_connection_secret(&mut secrets, &keychain, "conn:old:0");
        assert_eq!(keychain.get("connection:conn:old:0").unwrap(), None);
    }

    #[test]
    fn legacy_settings_password_attaches_only_to_an_endpoint_without_one() {
        use rchamber_trust::{Availability, MemoryStore, SecretError};

        let mut store = ConnectionsStore::default();
        let id = store.upsert(
            ConnectionDraft {
                id: None,
                name: "Existing".into(),
                kind: ConnectionKind::Endpoint,
                value: "http://127.0.0.1:4100".into(),
                remote_directory: String::new(),
                password: None,
            },
            1.0,
        );
        let mut secrets = ConnectionSecrets::default();
        let keychain = MemoryStore::new();
        let outcome =
            adopt_legacy_settings_password(&mut store, &mut secrets, &keychain, "legacy-pass");
        assert!(matches!(
            outcome,
            LegacySettingsSecretOutcome::Attached {
                placement: SecretPlacement::Keychain,
                ..
            }
        ));
        assert_eq!(
            keychain
                .get(&connection_secret_account(&id))
                .unwrap()
                .as_deref(),
            Some("legacy-pass")
        );
        assert_eq!(
            resolve_connection_password(store.find(&id).unwrap(), &secrets, &keychain).as_deref(),
            Some("legacy-pass")
        );
        // Calling again never overwrites a connection that now has a password.
        let again =
            adopt_legacy_settings_password(&mut store, &mut secrets, &keychain, "other-pass");
        assert!(matches!(again, LegacySettingsSecretOutcome::Stale { .. }));

        // Empty stores report the value as stale instead of hiding it in a dead account.
        let mut empty = ConnectionsStore::default();
        let stale = adopt_legacy_settings_password(
            &mut empty,
            &mut ConnectionSecrets::default(),
            &keychain,
            "legacy-pass",
        );
        assert!(matches!(stale, LegacySettingsSecretOutcome::Stale { .. }));
        assert!(matches!(
            adopt_legacy_settings_password(
                &mut empty,
                &mut ConnectionSecrets::default(),
                &keychain,
                "  "
            ),
            LegacySettingsSecretOutcome::None
        ));

        // Keychain unavailable: attached inline to the connection so it is not lost.
        struct Down;
        impl SecretStore for Down {
            fn backend_label(&self) -> &'static str {
                "down"
            }
            fn availability(&self) -> Availability {
                Availability::Unavailable("locked".into())
            }
            fn get(&self, _: &str) -> Result<Option<String>, SecretError> {
                Err(SecretError::Unavailable {
                    detail: "locked".into(),
                })
            }
            fn set(&self, _: &str, _: &str) -> Result<(), SecretError> {
                Err(SecretError::Unavailable {
                    detail: "locked".into(),
                })
            }
            fn delete(&self, _: &str) -> Result<bool, SecretError> {
                Err(SecretError::Unavailable {
                    detail: "locked".into(),
                })
            }
        }
        let mut offline = ConnectionsStore::default();
        let offline_id = offline.upsert(
            ConnectionDraft {
                id: None,
                name: "Offline".into(),
                kind: ConnectionKind::Endpoint,
                value: "http://127.0.0.1:4200".into(),
                remote_directory: String::new(),
                password: None,
            },
            1.0,
        );
        let mut offline_secrets = ConnectionSecrets::default();
        let attached = adopt_legacy_settings_password(
            &mut offline,
            &mut offline_secrets,
            &Down,
            "legacy-pass",
        );
        assert!(matches!(
            attached,
            LegacySettingsSecretOutcome::Attached {
                placement: SecretPlacement::InlinePlaintext { .. },
                ..
            }
        ));
        assert_eq!(
            offline.find(&offline_id).unwrap().password.as_deref(),
            Some("legacy-pass")
        );
        assert!(offline_secrets.refs.is_empty());
    }

    #[test]
    fn explicit_path_helpers_roundtrip() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("nested").join("connections.json");
        let mut store = ConnectionsStore::default();
        let id = store.upsert(draft("http://127.0.0.1:4100"), 10.0);
        store.set_active(Some(id.clone()), 11.0);
        assert!(store.save_to(&path));
        let restored = ConnectionsStore::load_from(&path);
        assert_eq!(restored.connections.len(), 1);
        assert_eq!(restored.connections[0].id, id);
        assert_eq!(restored.active_id(), Some(id.as_str()));
        assert!(
            ConnectionsStore::load_from(&directory.path().join("missing.json"))
                .connections
                .is_empty()
        );
    }
}

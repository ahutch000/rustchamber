//! Secret storage: OS keychain backend, honest fallback reporting and pure
//! helpers for migrating plaintext inline values into the keychain.

use std::collections::BTreeMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Service name used for every OS keychain entry RustChamber owns.
pub const KEYCHAIN_SERVICE: &str = "dev.rustchamber.RustChamber";

const MAX_ACCOUNT_LEN: usize = 200;
const PROBE_ACCOUNT: &str = "__rustchamber_availability_probe__";

/// Typed secret-storage failure. Messages never include the secret value.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SecretError {
    #[error("no secret is stored for {account}")]
    NotFound { account: String },
    #[error("the OS keychain is unavailable: {detail}")]
    Unavailable { detail: String },
    #[error("the OS keychain rejected the secret for {account}: {detail}")]
    Rejected { account: String, detail: String },
    #[error("the secret for {account} is too large for the OS keychain: {detail}")]
    TooLarge { account: String, detail: String },
    #[error("the OS keychain failed for {account}: {detail}")]
    Backend { account: String, detail: String },
    #[error("invalid secret account name: {detail}")]
    InvalidAccount { detail: String },
}

impl SecretError {
    /// True when retrying later, or falling back to inline storage, is the right response.
    pub fn is_unavailable(&self) -> bool {
        matches!(self, Self::Unavailable { .. })
    }
}

/// Whether the backing store can be reached right now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Availability {
    Available,
    Unavailable(String),
}

impl Availability {
    pub fn is_available(&self) -> bool {
        matches!(self, Self::Available)
    }

    pub fn status_label(&self) -> &'static str {
        match self {
            Self::Available => "Available",
            Self::Unavailable(_) => "Unavailable",
        }
    }

    pub fn detail(&self) -> Option<&str> {
        match self {
            Self::Available => None,
            Self::Unavailable(detail) => Some(detail),
        }
    }
}

/// Storage backend for named UTF-8 secrets.
///
/// Account ids are stable caller-defined names such as `connection:<id>` or
/// `master-key`. Implementations must not panic when the OS store is missing.
pub trait SecretStore: Send + Sync {
    /// Human-readable backend name, e.g. "Windows Credential Manager".
    fn backend_label(&self) -> &'static str;
    /// Last known reachability of the backend.
    fn availability(&self) -> Availability;
    /// Read a secret; `Ok(None)` means no value is stored for `account`.
    fn get(&self, account: &str) -> Result<Option<String>, SecretError>;
    /// Write or replace a secret.
    fn set(&self, account: &str, value: &str) -> Result<(), SecretError>;
    /// Delete a secret; `Ok(true)` when a value existed, `Ok(false)` when absent.
    fn delete(&self, account: &str) -> Result<bool, SecretError>;
}

fn validate_account(account: &str) -> Result<(), SecretError> {
    if account.trim().is_empty() {
        return Err(SecretError::InvalidAccount {
            detail: "the account name is empty".into(),
        });
    }
    if account.len() > MAX_ACCOUNT_LEN {
        return Err(SecretError::InvalidAccount {
            detail: format!("the account name is longer than {MAX_ACCOUNT_LEN} characters"),
        });
    }
    if account.chars().any(char::is_control) {
        return Err(SecretError::InvalidAccount {
            detail: "the account name contains control characters".into(),
        });
    }
    Ok(())
}

fn backend_label_for_platform() -> &'static str {
    #[cfg(target_os = "windows")]
    {
        "Windows Credential Manager"
    }
    #[cfg(target_os = "macos")]
    {
        "macOS Keychain"
    }
    #[cfg(target_os = "linux")]
    {
        "Secret Service (D-Bus)"
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        "OS keychain (not compiled for this platform)"
    }
}

/// Low-level platform backend used by [`KeychainStore`]. Public so tests can
/// inject a deterministic fake without touching the real OS keychain.
pub trait KeychainBackend: Send + Sync {
    fn probe(&self, service: &str) -> Availability;
    fn get(&self, service: &str, account: &str) -> Result<Option<String>, SecretError>;
    fn set(&self, service: &str, account: &str, value: &str) -> Result<(), SecretError>;
    fn delete(&self, service: &str, account: &str) -> Result<bool, SecretError>;
}

/// Real OS keychain backend backed by `keyring::Entry`.
#[derive(Clone, Copy, Debug, Default)]
pub struct OsKeychainBackend;

impl KeychainBackend for OsKeychainBackend {
    fn probe(&self, service: &str) -> Availability {
        probe_keychain(service)
    }

    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
    fn get(&self, service: &str, account: &str) -> Result<Option<String>, SecretError> {
        validate_account(account)?;
        let entry = keyring::Entry::new(service, account)
            .map_err(|error| classify_keyring(account, error))?;
        match entry.get_password() {
            Ok(value) => Ok(Some(value)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(error) => Err(classify_keyring(account, error)),
        }
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    fn get(&self, _service: &str, account: &str) -> Result<Option<String>, SecretError> {
        validate_account(account)?;
        Err(SecretError::Unavailable {
            detail: "no OS keychain backend is compiled for this platform".into(),
        })
    }

    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
    fn set(&self, service: &str, account: &str, value: &str) -> Result<(), SecretError> {
        validate_account(account)?;
        let entry = keyring::Entry::new(service, account)
            .map_err(|error| classify_keyring(account, error))?;
        entry
            .set_password(value)
            .map_err(|error| classify_keyring(account, error))
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    fn set(&self, _service: &str, account: &str, _value: &str) -> Result<(), SecretError> {
        validate_account(account)?;
        Err(SecretError::Unavailable {
            detail: "no OS keychain backend is compiled for this platform".into(),
        })
    }

    #[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
    fn delete(&self, service: &str, account: &str) -> Result<bool, SecretError> {
        validate_account(account)?;
        let entry = keyring::Entry::new(service, account)
            .map_err(|error| classify_keyring(account, error))?;
        match entry.delete_credential() {
            Ok(()) => Ok(true),
            Err(keyring::Error::NoEntry) => Ok(false),
            Err(error) => Err(classify_keyring(account, error)),
        }
    }

    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    fn delete(&self, _service: &str, account: &str) -> Result<bool, SecretError> {
        validate_account(account)?;
        Err(SecretError::Unavailable {
            detail: "no OS keychain backend is compiled for this platform".into(),
        })
    }
}

/// How long an `Unavailable` probe result is trusted before `availability()`
/// re-probes the backend. Operations always try the backend directly.
pub const DEFAULT_REPROBE_INTERVAL: Duration = Duration::from_secs(3);

struct KeychainCache {
    availability: Availability,
    probed_at: Option<Instant>,
}

/// OS keychain store backed by `keyring::Entry`.
///
/// Construction probes once. While the cached status is `Unavailable`,
/// `availability()` lazily re-probes after [`DEFAULT_REPROBE_INTERVAL`] (so
/// unlocking the keychain later recovers without a restart) and every
/// operation retries the real backend directly. No operation panics when the
/// keychain is locked or missing.
pub struct KeychainStore<B: KeychainBackend = OsKeychainBackend> {
    service: String,
    backend: B,
    cache: Mutex<KeychainCache>,
    reprobe_interval: Duration,
}

impl KeychainStore<OsKeychainBackend> {
    /// Create a store for the RustChamber service name.
    pub fn new() -> Self {
        Self::with_service(KEYCHAIN_SERVICE)
    }

    /// Create a store for a custom service name (tests and isolated profiles).
    pub fn with_service(service: impl Into<String>) -> Self {
        Self::with_backend_and_interval(service, OsKeychainBackend, DEFAULT_REPROBE_INTERVAL)
    }
}

impl<B: KeychainBackend> KeychainStore<B> {
    /// Use a custom backend (tests). Probes once with the default interval.
    pub fn with_backend(service: impl Into<String>, backend: B) -> Self {
        Self::with_backend_and_interval(service, backend, DEFAULT_REPROBE_INTERVAL)
    }

    /// Use a custom backend and re-probe interval (tests).
    pub fn with_backend_and_interval(
        service: impl Into<String>,
        backend: B,
        reprobe_interval: Duration,
    ) -> Self {
        let service = service.into();
        let availability = backend.probe(&service);
        Self {
            service,
            backend,
            cache: Mutex::new(KeychainCache {
                availability,
                probed_at: Some(Instant::now()),
            }),
            reprobe_interval,
        }
    }

    pub fn service(&self) -> &str {
        &self.service
    }

    fn lock_cache(&self) -> std::sync::MutexGuard<'_, KeychainCache> {
        self.cache.lock().unwrap_or_else(|error| error.into_inner())
    }

    fn mark_available(&self) {
        let mut cache = self.lock_cache();
        cache.availability = Availability::Available;
        cache.probed_at = Some(Instant::now());
    }

    fn mark_unavailable(&self, detail: &str) {
        let mut cache = self.lock_cache();
        if cache.availability != Availability::Unavailable(detail.to_string()) {
            tracing::warn!(
                detail,
                "OS keychain unavailable; secrets stay in plaintext inline storage or fail"
            );
        }
        cache.availability = Availability::Unavailable(detail.to_string());
        cache.probed_at = Some(Instant::now());
    }

    fn note_result<T>(&self, result: Result<T, SecretError>) -> Result<T, SecretError> {
        match &result {
            Ok(_) => self.mark_available(),
            Err(SecretError::Unavailable { detail }) => self.mark_unavailable(detail),
            Err(_) => {}
        }
        result
    }
}

impl Default for KeychainStore<OsKeychainBackend> {
    fn default() -> Self {
        Self::new()
    }
}

impl<B: KeychainBackend> SecretStore for KeychainStore<B> {
    fn backend_label(&self) -> &'static str {
        backend_label_for_platform()
    }

    fn availability(&self) -> Availability {
        let mut cache = self.lock_cache();
        if cache.availability.is_available() {
            return Availability::Available;
        }
        let due = cache
            .probed_at
            .is_none_or(|at| at.elapsed() >= self.reprobe_interval);
        if due {
            let probed = self.backend.probe(&self.service);
            if let Availability::Unavailable(detail) = &probed
                && cache.availability != probed
            {
                tracing::debug!(detail, "OS keychain still unavailable after re-probe");
            }
            cache.availability = probed;
            cache.probed_at = Some(Instant::now());
        }
        cache.availability.clone()
    }

    fn get(&self, account: &str) -> Result<Option<String>, SecretError> {
        validate_account(account)?;
        let result = self.backend.get(&self.service, account);
        self.note_result(result)
    }

    fn set(&self, account: &str, value: &str) -> Result<(), SecretError> {
        validate_account(account)?;
        let result = self.backend.set(&self.service, account, value);
        self.note_result(result)
    }

    fn delete(&self, account: &str) -> Result<bool, SecretError> {
        validate_account(account)?;
        let result = self.backend.delete(&self.service, account);
        self.note_result(result)
    }
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
fn probe_keychain(service: &str) -> Availability {
    match keyring::Entry::new(service, PROBE_ACCOUNT).and_then(|entry| entry.get_password()) {
        Ok(_) | Err(keyring::Error::NoEntry) => Availability::Available,
        Err(error) => Availability::Unavailable(error.to_string()),
    }
}

#[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
fn probe_keychain(_service: &str) -> Availability {
    Availability::Unavailable("no OS keychain backend is compiled for this platform".into())
}

#[cfg(any(target_os = "windows", target_os = "macos", target_os = "linux"))]
fn classify_keyring(account: &str, error: keyring::Error) -> SecretError {
    match error {
        keyring::Error::NoEntry => SecretError::NotFound {
            account: account.to_string(),
        },
        keyring::Error::PlatformFailure(error) | keyring::Error::NoStorageAccess(error) => {
            SecretError::Unavailable {
                detail: error.to_string(),
            }
        }
        keyring::Error::TooLong(field, limit) => SecretError::TooLarge {
            account: account.to_string(),
            detail: format!("{field} exceeds the platform limit of {limit}"),
        },
        keyring::Error::Invalid(field, reason) => SecretError::Rejected {
            account: account.to_string(),
            detail: format!("{field}: {reason}"),
        },
        keyring::Error::BadEncoding(_) => SecretError::Rejected {
            account: account.to_string(),
            detail: "the stored value is not valid UTF-8".into(),
        },
        keyring::Error::Ambiguous(_) => SecretError::Rejected {
            account: account.to_string(),
            detail: "more than one keychain entry matches this account".into(),
        },
        other => SecretError::Backend {
            account: account.to_string(),
            detail: other.to_string(),
        },
    }
}

/// In-memory [`SecretStore`] for tests and ephemeral use. It never touches the
/// OS keychain and is always available.
#[derive(Default)]
pub struct MemoryStore {
    entries: Mutex<BTreeMap<String, String>>,
}

impl MemoryStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock_entries(&self) -> std::sync::MutexGuard<'_, BTreeMap<String, String>> {
        self.entries
            .lock()
            .unwrap_or_else(|error| error.into_inner())
    }
}

impl SecretStore for MemoryStore {
    fn backend_label(&self) -> &'static str {
        "In-memory store (not persistent)"
    }

    fn availability(&self) -> Availability {
        Availability::Available
    }

    fn get(&self, account: &str) -> Result<Option<String>, SecretError> {
        validate_account(account)?;
        Ok(self.lock_entries().get(account).cloned())
    }

    fn set(&self, account: &str, value: &str) -> Result<(), SecretError> {
        validate_account(account)?;
        self.lock_entries()
            .insert(account.to_string(), value.to_string());
        Ok(())
    }

    fn delete(&self, account: &str) -> Result<bool, SecretError> {
        validate_account(account)?;
        Ok(self.lock_entries().remove(account).is_some())
    }
}

/// Write `value` and confirm the platform returns the exact same bytes.
///
/// Callers may drop an inline plaintext copy only after this returns `Ok(())`.
pub fn store_verified(
    store: &dyn SecretStore,
    account: &str,
    value: &str,
) -> Result<(), SecretError> {
    store.set(account, value)?;
    match store.get(account)? {
        Some(read_back) if read_back == value => Ok(()),
        Some(_) => Err(SecretError::Rejected {
            account: account.to_string(),
            detail: "read-back did not match the written secret".into(),
        }),
        None => Err(SecretError::Rejected {
            account: account.to_string(),
            detail: "the written secret could not be read back".into(),
        }),
    }
}

/// Where a secret actually ended up. Only `Keychain` means the inline copy can
/// be removed; `InlinePlaintext` means the caller must keep the plaintext value
/// in its own file and surface that honestly.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SecretPlacement {
    Keychain,
    InlinePlaintext { reason: String },
}

impl SecretPlacement {
    pub fn is_keychain(&self) -> bool {
        matches!(self, Self::Keychain)
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Keychain => "OS keychain",
            Self::InlinePlaintext { .. } => "Plaintext inline fallback",
        }
    }

    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Keychain => None,
            Self::InlinePlaintext { reason } => Some(reason),
        }
    }
}

/// Store a secret in the keychain when possible; otherwise report that the
/// caller must keep the plaintext inline value. Never panics.
pub fn store_or_keep_inline(
    store: &dyn SecretStore,
    account: &str,
    value: &str,
) -> SecretPlacement {
    if let Availability::Unavailable(detail) = store.availability() {
        return SecretPlacement::InlinePlaintext { reason: detail };
    }
    match store_verified(store, account, value) {
        Ok(()) => SecretPlacement::Keychain,
        Err(error) => SecretPlacement::InlinePlaintext {
            reason: error.to_string(),
        },
    }
}

/// Result of migrating one inline plaintext value into a secret store.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MigrationOutcome {
    /// The value was written and verified by read-back; remove the inline copy.
    Migrated,
    /// There was no inline value to migrate.
    NothingToMigrate,
    /// The store was unavailable or verification failed; keep the inline copy.
    KeptInline { reason: String },
}

impl MigrationOutcome {
    pub fn is_migrated(&self) -> bool {
        matches!(self, Self::Migrated)
    }
}

/// Migrate one inline plaintext value into `store`.
///
/// The caller may drop the inline value only on [`MigrationOutcome::Migrated`],
/// which requires a successful write followed by an identical read-back.
pub fn migrate_inline_secret(
    store: &dyn SecretStore,
    account: &str,
    inline: &str,
) -> MigrationOutcome {
    if inline.is_empty() {
        return MigrationOutcome::NothingToMigrate;
    }
    if let Availability::Unavailable(detail) = store.availability() {
        return MigrationOutcome::KeptInline { reason: detail };
    }
    match store_verified(store, account, inline) {
        Ok(()) => MigrationOutcome::Migrated,
        Err(error) => MigrationOutcome::KeptInline {
            reason: error.to_string(),
        },
    }
}

/// Aggregate result of migrating a batch of inline values.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MigrationReport {
    /// Accounts verified in the keychain; their inline copies may be removed.
    pub migrated: Vec<String>,
    /// Accounts that still hold plaintext inline values, with the reason.
    pub kept_inline: Vec<(String, String)>,
    /// Accounts whose inline value was empty; nothing was written.
    pub empty: Vec<String>,
}

impl MigrationReport {
    pub fn all_migrated(&self) -> bool {
        self.kept_inline.is_empty()
    }

    pub fn is_migrated(&self, account: &str) -> bool {
        self.migrated.iter().any(|item| item == account)
    }
}

/// Migrate a batch of `(account, inline_value)` pairs. Only accounts listed in
/// [`MigrationReport::migrated`] or [`MigrationReport::empty`] may be cleared.
pub fn migrate_inline_secrets<'a>(
    store: &dyn SecretStore,
    items: impl IntoIterator<Item = (&'a str, &'a str)>,
) -> MigrationReport {
    let mut report = MigrationReport::default();
    for (account, inline) in items {
        match migrate_inline_secret(store, account, inline) {
            MigrationOutcome::Migrated => report.migrated.push(account.to_string()),
            MigrationOutcome::NothingToMigrate => report.empty.push(account.to_string()),
            MigrationOutcome::KeptInline { reason } => {
                report.kept_inline.push((account.to_string(), reason));
            }
        }
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

    #[derive(Default)]
    struct FakeBackend {
        available: AtomicBool,
        probes: AtomicUsize,
        entries: Mutex<BTreeMap<String, String>>,
    }

    impl FakeBackend {
        fn new(available: bool) -> Self {
            Self {
                available: AtomicBool::new(available),
                probes: AtomicUsize::new(0),
                entries: Mutex::new(BTreeMap::new()),
            }
        }

        fn set_available(&self, available: bool) {
            self.available.store(available, Ordering::Relaxed);
        }

        fn probes(&self) -> usize {
            self.probes.load(Ordering::Relaxed)
        }
    }

    impl KeychainBackend for FakeBackend {
        fn probe(&self, _service: &str) -> Availability {
            self.probes.fetch_add(1, Ordering::Relaxed);
            if self.available.load(Ordering::Relaxed) {
                Availability::Available
            } else {
                Availability::Unavailable("fake keychain locked".into())
            }
        }

        fn get(&self, _service: &str, account: &str) -> Result<Option<String>, SecretError> {
            validate_account(account)?;
            if !self.available.load(Ordering::Relaxed) {
                return Err(SecretError::Unavailable {
                    detail: "fake keychain locked".into(),
                });
            }
            Ok(self
                .entries
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .get(account)
                .cloned())
        }

        fn set(&self, _service: &str, account: &str, value: &str) -> Result<(), SecretError> {
            validate_account(account)?;
            if !self.available.load(Ordering::Relaxed) {
                return Err(SecretError::Unavailable {
                    detail: "fake keychain locked".into(),
                });
            }
            self.entries
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .insert(account.to_string(), value.to_string());
            Ok(())
        }

        fn delete(&self, _service: &str, account: &str) -> Result<bool, SecretError> {
            validate_account(account)?;
            if !self.available.load(Ordering::Relaxed) {
                return Err(SecretError::Unavailable {
                    detail: "fake keychain locked".into(),
                });
            }
            Ok(self
                .entries
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .remove(account)
                .is_some())
        }
    }

    #[test]
    fn keychain_store_reprobes_after_the_interval_and_recovers_without_restart() {
        let backend = std::sync::Arc::new(FakeBackend::new(false));
        let store = KeychainStore::with_backend_and_interval(
            "svc",
            SharedBackend(backend.clone()),
            Duration::from_millis(60),
        );
        assert!(!store.availability().is_available());
        assert_eq!(
            backend.probes(),
            1,
            "construction probes once and is throttled"
        );

        backend.set_available(true);
        assert!(!store.availability().is_available());
        assert_eq!(backend.probes(), 1, "re-probe is still throttled");
        std::thread::sleep(Duration::from_millis(80));
        assert!(
            store.availability().is_available(),
            "availability must re-probe after the backoff interval"
        );
        assert_eq!(backend.probes(), 2);
        assert!(migrate_inline_secret(&store, "connection:one", "secret").is_migrated());
        assert_eq!(
            store.get("connection:one").unwrap().as_deref(),
            Some("secret")
        );
    }

    #[test]
    fn keychain_store_throttles_reprobes_but_operations_retry_the_backend() {
        let backend = std::sync::Arc::new(FakeBackend::new(false));
        let store = KeychainStore::with_backend_and_interval(
            "svc",
            SharedBackend(backend.clone()),
            Duration::from_secs(3600),
        );
        assert!(!store.availability().is_available());
        assert_eq!(backend.probes(), 1);
        assert!(!store.availability().is_available());
        assert_eq!(backend.probes(), 1, "re-probe is throttled");

        // Unlocking the keychain is noticed by the next real operation.
        backend.set_available(true);
        store.set("account", "value").unwrap();
        assert!(store.availability().is_available());
        assert_eq!(store.get("account").unwrap().as_deref(), Some("value"));

        // A failing operation marks the cache unavailable again.
        backend.set_available(false);
        assert!(matches!(
            store.get("account"),
            Err(SecretError::Unavailable { .. })
        ));
        assert!(!store.availability().is_available());
    }

    /// Arc-backed handle implementing KeychainBackend by delegating to FakeBackend.
    struct SharedBackend(std::sync::Arc<FakeBackend>);
    impl KeychainBackend for SharedBackend {
        fn probe(&self, service: &str) -> Availability {
            self.0.probe(service)
        }
        fn get(&self, service: &str, account: &str) -> Result<Option<String>, SecretError> {
            self.0.get(service, account)
        }
        fn set(&self, service: &str, account: &str, value: &str) -> Result<(), SecretError> {
            self.0.set(service, account, value)
        }
        fn delete(&self, service: &str, account: &str) -> Result<bool, SecretError> {
            self.0.delete(service, account)
        }
    }

    struct FixedStore {
        available: bool,
        get_value: Option<String>,
        set_ok: bool,
        calls: Mutex<Vec<String>>,
    }

    impl FixedStore {
        fn new(available: bool) -> Self {
            Self {
                available,
                get_value: None,
                set_ok: true,
                calls: Mutex::new(Vec::new()),
            }
        }

        fn calls(&self) -> Vec<String> {
            self.calls
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .clone()
        }
    }

    impl SecretStore for FixedStore {
        fn backend_label(&self) -> &'static str {
            "fixed test store"
        }

        fn availability(&self) -> Availability {
            if self.available {
                Availability::Available
            } else {
                Availability::Unavailable("keychain locked".into())
            }
        }

        fn get(&self, account: &str) -> Result<Option<String>, SecretError> {
            self.calls
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push(format!("get:{account}"));
            if !self.available {
                return Err(SecretError::Unavailable {
                    detail: "keychain locked".into(),
                });
            }
            Ok(self.get_value.clone())
        }

        fn set(&self, account: &str, _value: &str) -> Result<(), SecretError> {
            self.calls
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push(format!("set:{account}"));
            if !self.set_ok {
                return Err(SecretError::Backend {
                    account: account.to_string(),
                    detail: "write refused".into(),
                });
            }
            Ok(())
        }

        fn delete(&self, account: &str) -> Result<bool, SecretError> {
            self.calls
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .push(format!("delete:{account}"));
            Ok(false)
        }
    }

    #[test]
    fn memory_store_roundtrips_and_reports_availability() {
        let store = MemoryStore::new();
        assert_eq!(store.availability(), Availability::Available);
        assert_eq!(store.availability().status_label(), "Available");
        assert!(store.availability().detail().is_none());
        assert_eq!(store.get("connection:one").unwrap(), None);
        store.set("connection:one", "hunter2").unwrap();
        assert_eq!(
            store.get("connection:one").unwrap().as_deref(),
            Some("hunter2")
        );
        assert!(store.delete("connection:one").unwrap());
        assert!(!store.delete("connection:one").unwrap());
        assert_eq!(store.get("connection:one").unwrap(), None);
    }

    #[test]
    fn availability_labels_unavailable_detail() {
        let status = Availability::Unavailable("session bus missing".into());
        assert!(!status.is_available());
        assert_eq!(status.status_label(), "Unavailable");
        assert_eq!(status.detail(), Some("session bus missing"));
    }

    #[test]
    fn invalid_account_names_are_rejected_without_panicking() {
        let store = MemoryStore::new();
        for account in ["", "   ", "bad\nname", &"x".repeat(MAX_ACCOUNT_LEN + 1)] {
            let error = store.get(account).unwrap_err();
            assert!(matches!(error, SecretError::InvalidAccount { .. }));
        }
    }

    #[test]
    fn store_verified_requires_matching_read_back() {
        let store = MemoryStore::new();
        store_verified(&store, "account", "value").unwrap();
        assert_eq!(store.get("account").unwrap().as_deref(), Some("value"));
    }

    #[test]
    fn store_verified_fails_when_read_back_differs_or_is_missing() {
        let mut lying = FixedStore::new(true);
        lying.get_value = Some("something else".into());
        let error = store_verified(&lying, "account", "value").unwrap_err();
        assert!(matches!(error, SecretError::Rejected { .. }));

        let missing = FixedStore::new(true);
        let error = store_verified(&missing, "account", "value").unwrap_err();
        assert!(matches!(error, SecretError::Rejected { .. }));
    }

    #[test]
    fn migrating_an_inline_value_writes_then_reads_back() {
        let store = MemoryStore::new();
        assert_eq!(
            migrate_inline_secret(&store, "connection:one", "hunter2"),
            MigrationOutcome::Migrated
        );
        assert_eq!(
            store.get("connection:one").unwrap().as_deref(),
            Some("hunter2")
        );
        assert_eq!(
            migrate_inline_secret(&store, "connection:empty", ""),
            MigrationOutcome::NothingToMigrate
        );

        let mut fixed = FixedStore::new(true);
        fixed.get_value = Some("hunter2".into());
        assert_eq!(
            migrate_inline_secret(&fixed, "connection:one", "hunter2"),
            MigrationOutcome::Migrated
        );
        assert_eq!(
            fixed.calls(),
            vec!["set:connection:one", "get:connection:one"]
        );
    }

    #[test]
    fn unavailable_store_keeps_the_inline_value_and_does_not_write() {
        let store = FixedStore::new(false);
        let outcome = migrate_inline_secret(&store, "connection:one", "hunter2");
        assert_eq!(
            outcome,
            MigrationOutcome::KeptInline {
                reason: "keychain locked".into()
            }
        );
        assert!(!outcome.is_migrated());
        assert!(store.calls().is_empty());
    }

    #[test]
    fn failed_read_back_keeps_the_inline_value() {
        let mut store = FixedStore::new(true);
        store.get_value = Some("different".into());
        let outcome = migrate_inline_secret(&store, "connection:one", "hunter2");
        let MigrationOutcome::KeptInline { reason } = outcome else {
            panic!("expected inline fallback");
        };
        assert!(reason.contains("read-back"));
        assert_eq!(
            store.calls(),
            vec!["set:connection:one", "get:connection:one"]
        );
    }

    #[test]
    fn failed_write_keeps_the_inline_value() {
        let mut store = FixedStore::new(true);
        store.set_ok = false;
        let outcome = migrate_inline_secret(&store, "connection:one", "hunter2");
        assert!(matches!(outcome, MigrationOutcome::KeptInline { .. }));
        assert_eq!(store.calls(), vec!["set:connection:one"]);
    }

    #[test]
    fn inline_fallback_placement_reports_the_reason() {
        let available = MemoryStore::new();
        assert_eq!(
            store_or_keep_inline(&available, "connection:one", "hunter2"),
            SecretPlacement::Keychain
        );
        let unavailable = FixedStore::new(false);
        let placement = store_or_keep_inline(&unavailable, "connection:one", "hunter2");
        assert!(!placement.is_keychain());
        assert_eq!(placement.label(), "Plaintext inline fallback");
        assert_eq!(placement.reason(), Some("keychain locked"));
    }

    #[test]
    fn batch_migration_lists_what_can_be_cleared() {
        let store = MemoryStore::new();
        let report = migrate_inline_secrets(
            &store,
            [
                ("connection:one", "secret-one"),
                ("connection:two", ""),
                ("connection:three", "secret-three"),
            ],
        );
        assert_eq!(
            report.migrated,
            vec!["connection:one".to_string(), "connection:three".to_string()]
        );
        assert_eq!(report.empty, vec!["connection:two".to_string()]);
        assert!(report.kept_inline.is_empty());
        assert!(report.all_migrated());
        assert!(report.is_migrated("connection:one"));
        assert!(!report.is_migrated("connection:two"));

        let unavailable = FixedStore::new(false);
        let report = migrate_inline_secrets(&unavailable, [("connection:one", "secret-one")]);
        assert!(report.migrated.is_empty());
        assert_eq!(report.kept_inline.len(), 1);
        assert!(!report.all_migrated());
    }

    #[test]
    #[ignore = "requires a real OS keychain session"]
    fn keychain_roundtrip_set_get_delete() {
        let store = KeychainStore::new();
        let error = store.get("bad\naccount").unwrap_err();
        assert!(matches!(error, SecretError::InvalidAccount { .. }));
        if let Availability::Unavailable(detail) = store.availability() {
            eprintln!("OS keychain unavailable ({detail}); nothing to roundtrip");
            return;
        }
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_nanos())
            .unwrap_or_default();
        let account = format!("__rchamber_test_{}_{}", std::process::id(), stamp);
        store.set(&account, "roundtrip-secret").unwrap();
        assert_eq!(
            store.get(&account).unwrap().as_deref(),
            Some("roundtrip-secret")
        );
        store_verified(&store, &account, "roundtrip-secret").unwrap();
        assert!(store.delete(&account).unwrap());
        assert_eq!(store.get(&account).unwrap(), None);
        assert!(!store.delete(&account).unwrap());
    }
}

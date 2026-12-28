//! Local-first trust primitives for RustChamber: OS keychain secret storage
//! with honest plaintext fallback, sealed local state (AES-256-GCM with
//! keychain or Argon2id passphrase keys), per-project capability policy, and
//! the tamper-evident agent action audit log.

mod atomic;
pub mod audit;
pub mod grants;
pub mod origin;
pub mod policy;
pub mod project_trust;
pub mod sealed;
pub mod secrets;

pub use audit::{
    AuditEntry, AuditError, AuditLog, AuditRecord, AuditVerify, GENESIS_HASH, LogFileInfo,
    REDACTED, RetentionPolicy, audit_dir_from_config_dir, default_audit_dir, log_file_name,
    read_entries, record_hash, redact_command, redact_text, redact_value, retention_candidates,
    sensitive_key, verify_chain,
};
pub use grants::{
    CapabilityDecision, CapabilityPolicy, CapabilityResolution, GrantScope, grant_covers,
};
pub use origin::{
    NETWORK_PREFIX, canonical_capability, canonical_network_capability, canonical_network_origin,
    canonical_origin, is_network_capability,
};
pub use policy::{POLICY_BYTES_LIMIT, POLICY_ENV, Policy};
pub use project_trust::{
    PROJECT_TRUST_VERSION, ProjectConfigDecision, ProjectConfigFingerprint, ProjectConfigStatus,
    ProjectTrustStore, TrustDecision, TrustStoreError, short_hash,
};
pub use sealed::{
    Aad, Cipher, ENVELOPE_FORMAT, ENVELOPE_VERSION, Envelope, KEY_LEN, KdfKind, KdfParams,
    MASTER_KEY_ACCOUNT, MasterKey, NONCE_LEN, ProtectionStatus, SALT_LEN, SealError, derive_key,
    load_master_key, load_or_create_master_key, load_sealed_with_key, load_sealed_with_keychain,
    load_sealed_with_passphrase, open_bytes, open_for_keychain, open_passphrase, protection_status,
    quarantine_unreadable, save_envelope, seal_bytes, seal_bytes_with_nonce, seal_for_keychain,
    seal_passphrase, seal_passphrase_with, write_atomic_private, write_sealed_with_key,
    write_sealed_with_keychain, write_sealed_with_passphrase,
};
pub use secrets::{
    Availability, KEYCHAIN_SERVICE, KeychainStore, MemoryStore, MigrationOutcome, MigrationReport,
    SecretError, SecretPlacement, SecretStore, migrate_inline_secret, migrate_inline_secrets,
    store_or_keep_inline, store_verified,
};

//! Versioned AES-256-GCM envelopes for sealed local state.
//!
//! The pure crypto API takes keys and [`Aad`] contexts directly; file helpers
//! add atomic private writes and quarantine unreadable files instead of ever
//! overwriting them.

use std::path::{Path, PathBuf};

use aes_gcm::aead::{Aead, KeyInit, Payload};
use aes_gcm::{Aes256Gcm, Nonce};
use argon2::{Algorithm, Argon2, Params, Version};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use rand::RngCore;
use serde::{Deserialize, Serialize};

use crate::secrets::{Availability, SecretError, SecretStore, store_verified};

/// Envelope format version. Bound into the AAD and stored in every envelope.
pub const ENVELOPE_VERSION: u32 = 1;
/// Unambiguous marker stored in every sealed envelope (`"format"` field).
pub const ENVELOPE_FORMAT: &str = "rustchamber-sealed";
/// AES-256 key size.
pub const KEY_LEN: usize = 32;
/// AES-GCM nonce size.
pub const NONCE_LEN: usize = 12;
/// Argon2id salt size generated for passphrase mode.
pub const SALT_LEN: usize = 16;
/// Secret-store account that holds the keychain master key.
pub const MASTER_KEY_ACCOUNT: &str = "master-key";

const AES_GCM_TAG_LEN: usize = 16;
const AAD_DOMAIN: &[u8] = b"dev.rustchamber.sealed.v1";
const CIPHER_NAME: &str = "aes-256-gcm";

/// Typed sealing failure. Wrong key, wrong passphrase, wrong AAD and tampered
/// ciphertext all surface as [`SealError::Decrypt`] because AES-GCM cannot tell
/// them apart without weakening authentication.
#[derive(Debug, thiserror::Error)]
pub enum SealError {
    #[error("unsupported sealed envelope version {0}")]
    UnsupportedVersion(u32),
    #[error("unsupported seal cipher \"{0}\"")]
    UnsupportedCipher(String),
    #[error("unsupported seal key derivation \"{0}\"")]
    UnsupportedKdf(String),
    #[error("the sealed envelope is malformed: {0}")]
    Malformed(String),
    #[error("invalid seal context: {0}")]
    InvalidContext(&'static str),
    #[error(
        "sealed data failed authentication (wrong key or passphrase, wrong context, or tampered data)"
    )]
    Decrypt,
    #[error("could not derive the sealing key: {0}")]
    KeyDerivation(String),
    #[error("could not encrypt the sealed data: {0}")]
    Encrypt(String),
    /// The secret store was reachable but failed transiently (locked, backend
    /// error). The file was not proven undecryptable and must be left in place.
    #[error("the OS keychain could not read the master key: {0}")]
    KeyUnavailable(String),
    /// No master key is stored, or the stored value is not a usable 32-byte
    /// key. Sealed files cannot be decrypted with a different key.
    #[error("the master key is missing: {0}")]
    MasterKeyMissing(String),
    #[error("a sealed master key must be exactly 32 bytes")]
    InvalidKey,
    #[error("could not {action} {path}: {source}")]
    Io {
        action: &'static str,
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("could not decrypt {path}; preserved the unreadable file as {moved_to}: {source}")]
    Quarantined {
        path: PathBuf,
        moved_to: PathBuf,
        #[source]
        source: Box<SealError>,
    },
}

impl SealError {
    /// True for failures caused by the file's contents (or the key/AAD used to
    /// open it), as opposed to a transient keychain or I/O problem.
    fn is_envelope_failure(&self) -> bool {
        matches!(
            self,
            Self::UnsupportedVersion(_)
                | Self::UnsupportedCipher(_)
                | Self::UnsupportedKdf(_)
                | Self::Malformed(_)
                | Self::Decrypt
        )
    }
}

/// Additional authenticated data binding an envelope to one logical state file.
///
/// The envelope version is mixed in automatically, so changing `version`, the
/// state `kind`, or the logical `path` makes decryption fail authentication.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Aad {
    pub kind: String,
    pub path: String,
}

impl Aad {
    pub fn new(kind: impl Into<String>, path: impl Into<String>) -> Self {
        Self {
            kind: kind.into(),
            path: path.into(),
        }
    }

    fn encode(&self, version: u32) -> Result<Vec<u8>, SealError> {
        if self.kind.trim().is_empty() {
            return Err(SealError::InvalidContext("the state kind is empty"));
        }
        if self.path.trim().is_empty() {
            return Err(SealError::InvalidContext("the state path is empty"));
        }
        let kind = self.kind.as_bytes();
        let path = self.path.as_bytes();
        let mut bytes =
            Vec::with_capacity(AAD_DOMAIN.len() + 1 + 4 + 8 + kind.len() + 8 + path.len());
        bytes.extend_from_slice(AAD_DOMAIN);
        bytes.push(0);
        bytes.extend_from_slice(&version.to_be_bytes());
        bytes.extend_from_slice(&(kind.len() as u64).to_be_bytes());
        bytes.extend_from_slice(kind);
        bytes.extend_from_slice(&(path.len() as u64).to_be_bytes());
        bytes.extend_from_slice(path);
        Ok(bytes)
    }
}

/// How the encryption key is obtained for an envelope.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KdfKind {
    /// A 256-bit master key stored in (or derived for) the OS keychain entry.
    Keychain,
    /// Argon2id over a user passphrase with a per-envelope salt.
    Argon2id,
}

/// Envelope cipher. Only AES-256-GCM is accepted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Cipher {
    #[serde(rename = "aes-256-gcm")]
    Aes256Gcm,
}

impl Cipher {
    pub fn name(self) -> &'static str {
        CIPHER_NAME
    }
}

/// Argon2id cost parameters stored alongside a passphrase-sealed envelope.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct KdfParams {
    /// Memory cost in KiB.
    pub m_cost: u32,
    /// Iterations.
    pub t_cost: u32,
    /// Parallelism lanes.
    pub p_cost: u32,
}

impl Default for KdfParams {
    fn default() -> Self {
        Self {
            m_cost: 19_456,
            t_cost: 2,
            p_cost: 1,
        }
    }
}

impl KdfParams {
    pub const MIN_M_COST: u32 = 8;
    /// Upper bound accepted from stored envelopes to prevent memory-exhaustion
    /// abuse from a hand-crafted file.
    pub const MAX_M_COST: u32 = 262_144;
    pub const MAX_T_COST: u32 = 64;
    pub const MAX_P_COST: u32 = 16;

    pub fn validate(&self) -> Result<(), SealError> {
        if self.m_cost < Self::MIN_M_COST || self.m_cost > Self::MAX_M_COST {
            return Err(SealError::Malformed(format!(
                "Argon2id memory cost {} KiB is outside {}..={} KiB",
                self.m_cost,
                Self::MIN_M_COST,
                Self::MAX_M_COST
            )));
        }
        if self.t_cost == 0 || self.t_cost > Self::MAX_T_COST {
            return Err(SealError::Malformed(format!(
                "Argon2id time cost {} is outside 1..={}",
                self.t_cost,
                Self::MAX_T_COST
            )));
        }
        if self.p_cost == 0 || self.p_cost > Self::MAX_P_COST {
            return Err(SealError::Malformed(format!(
                "Argon2id parallelism {} is outside 1..={}",
                self.p_cost,
                Self::MAX_P_COST
            )));
        }
        if self.m_cost < 8 * self.p_cost {
            return Err(SealError::Malformed(
                "Argon2id memory cost is below 8 KiB per lane".into(),
            ));
        }
        Ok(())
    }

    fn argon2_params(self) -> Result<Params, SealError> {
        self.validate()?;
        Params::new(self.m_cost, self.t_cost, self.p_cost, Some(KEY_LEN))
            .map_err(|error| SealError::KeyDerivation(error.to_string()))
    }
}

/// Serialized sealed envelope. Fields are stable JSON; `salt` and `kdf_params`
/// appear only for passphrase-sealed envelopes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Envelope {
    /// Unambiguous vault marker. Envelopes without it are rejected as
    /// malformed (and quarantined by vault state loaders).
    pub format: String,
    pub version: u32,
    pub kdf: KdfKind,
    pub cipher: Cipher,
    /// Base64 of the 12-byte AES-GCM nonce.
    pub nonce: String,
    /// Base64 of ciphertext concatenated with the 16-byte GCM tag.
    pub ciphertext: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub salt: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kdf_params: Option<KdfParams>,
}

impl Envelope {
    pub fn to_json(&self) -> Result<String, SealError> {
        serde_json::to_string_pretty(self)
            .map_err(|error| SealError::Malformed(format!("could not encode envelope: {error}")))
    }

    pub fn from_json(text: &str) -> Result<Self, SealError> {
        let raw: serde_json::Value = serde_json::from_str(text)
            .map_err(|error| SealError::Malformed(format!("not JSON: {error}")))?;
        let object = raw
            .as_object()
            .ok_or_else(|| SealError::Malformed("the envelope is not a JSON object".into()))?;
        let version = object
            .get("version")
            .and_then(serde_json::Value::as_u64)
            .ok_or_else(|| SealError::Malformed("missing numeric version".into()))?;
        let version =
            u32::try_from(version).map_err(|_| SealError::UnsupportedVersion(u32::MAX))?;
        if version != ENVELOPE_VERSION {
            return Err(SealError::UnsupportedVersion(version));
        }
        if let Some(cipher) = object.get("cipher").and_then(serde_json::Value::as_str)
            && cipher != CIPHER_NAME
        {
            return Err(SealError::UnsupportedCipher(cipher.to_string()));
        }
        if let Some(kdf) = object.get("kdf").and_then(serde_json::Value::as_str)
            && !matches!(kdf, "keychain" | "argon2id")
        {
            return Err(SealError::UnsupportedKdf(kdf.to_string()));
        }
        let envelope: Self =
            serde_json::from_value(raw).map_err(|error| SealError::Malformed(error.to_string()))?;
        if envelope.format != ENVELOPE_FORMAT {
            return Err(SealError::Malformed(format!(
                "unexpected envelope format \"{}\"",
                envelope.format
            )));
        }
        Ok(envelope)
    }

    pub fn is_keychain(&self) -> bool {
        self.kdf == KdfKind::Keychain
    }

    pub fn is_passphrase(&self) -> bool {
        self.kdf == KdfKind::Argon2id
    }
}

/// 256-bit master key. Zeroed on drop and never printed.
#[derive(Clone)]
pub struct MasterKey {
    bytes: [u8; KEY_LEN],
}

impl MasterKey {
    pub fn generate() -> Self {
        let mut bytes = [0u8; KEY_LEN];
        rand::rng().fill_bytes(&mut bytes);
        Self { bytes }
    }

    pub fn from_bytes(bytes: [u8; KEY_LEN]) -> Self {
        Self { bytes }
    }

    pub fn decode_base64(text: &str) -> Result<Self, SealError> {
        let decoded = BASE64
            .decode(text.trim())
            .map_err(|_| SealError::InvalidKey)?;
        let bytes: [u8; KEY_LEN] = decoded.try_into().map_err(|_| SealError::InvalidKey)?;
        Ok(Self { bytes })
    }

    pub fn encode_base64(&self) -> String {
        BASE64.encode(self.bytes)
    }

    pub fn as_bytes(&self) -> &[u8; KEY_LEN] {
        &self.bytes
    }
}

impl Drop for MasterKey {
    fn drop(&mut self) {
        self.bytes.fill(0);
    }
}

impl std::fmt::Debug for MasterKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("MasterKey(<redacted>)")
    }
}

fn read_master_key(store: &dyn SecretStore) -> Result<Option<MasterKey>, SealError> {
    let value = match store.get(MASTER_KEY_ACCOUNT) {
        Ok(value) => value,
        Err(SecretError::NotFound { .. }) => None,
        Err(error) => return Err(SealError::KeyUnavailable(error.to_string())),
    };
    let Some(text) = value else {
        return Ok(None);
    };
    MasterKey::decode_base64(&text).map(Some).map_err(|_| {
        SealError::MasterKeyMissing("the stored master key is not a 32-byte base64 value".into())
    })
}

/// Load the master key from the secret store without creating one. A missing
/// or unusable key entry is [`SealError::MasterKeyMissing`]; transient store
/// failures are [`SealError::KeyUnavailable`].
pub fn load_master_key(store: &dyn SecretStore) -> Result<MasterKey, SealError> {
    read_master_key(store)?.ok_or_else(|| {
        SealError::MasterKeyMissing("no master key is stored in the OS keychain".into())
    })
}

/// Load the master key from the secret store, generating and verifying a new
/// random key on first use.
///
/// Creation only succeeds after a write + read-back roundtrip; if the store is
/// unavailable this returns [`SealError::KeyUnavailable`] and no key is created.
pub fn load_or_create_master_key(store: &dyn SecretStore) -> Result<MasterKey, SealError> {
    if let Some(key) = read_master_key(store)? {
        return Ok(key);
    }
    let key = MasterKey::generate();
    let encoded = key.encode_base64();
    store_verified(store, MASTER_KEY_ACCOUNT, &encoded)
        .map_err(|error| SealError::KeyUnavailable(error.to_string()))?;
    Ok(key)
}

/// Derive a 32-byte key from a passphrase with Argon2id (v0x13).
pub fn derive_key(
    passphrase: &str,
    salt: &[u8],
    params: &KdfParams,
) -> Result<[u8; KEY_LEN], SealError> {
    if passphrase.is_empty() {
        return Err(SealError::KeyDerivation("the passphrase is empty".into()));
    }
    if salt.len() < 8 {
        return Err(SealError::KeyDerivation(
            "the salt must be at least 8 bytes".into(),
        ));
    }
    let argon = Argon2::new(Algorithm::Argon2id, Version::V0x13, params.argon2_params()?);
    let mut key = [0u8; KEY_LEN];
    argon
        .hash_password_into(passphrase.as_bytes(), salt, &mut key)
        .map_err(|error| SealError::KeyDerivation(error.to_string()))?;
    Ok(key)
}

fn random_nonce() -> [u8; NONCE_LEN] {
    let mut nonce = [0u8; NONCE_LEN];
    rand::rng().fill_bytes(&mut nonce);
    nonce
}

fn random_salt() -> [u8; SALT_LEN] {
    let mut salt = [0u8; SALT_LEN];
    rand::rng().fill_bytes(&mut salt);
    salt
}

fn encrypt_parts(
    key: &[u8; KEY_LEN],
    nonce: [u8; NONCE_LEN],
    aad: &Aad,
    plaintext: &[u8],
    kdf: KdfKind,
    salt: Option<String>,
    kdf_params: Option<KdfParams>,
) -> Result<Envelope, SealError> {
    let aad_bytes = aad.encode(ENVELOPE_VERSION)?;
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| SealError::InvalidKey)?;
    let ciphertext = cipher
        .encrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: plaintext,
                aad: &aad_bytes,
            },
        )
        .map_err(|_| SealError::Encrypt("AES-256-GCM encryption failed".into()))?;
    Ok(Envelope {
        format: ENVELOPE_FORMAT.to_string(),
        version: ENVELOPE_VERSION,
        kdf,
        cipher: Cipher::Aes256Gcm,
        nonce: BASE64.encode(nonce),
        ciphertext: BASE64.encode(ciphertext),
        salt,
        kdf_params,
    })
}

fn decrypt_parts(
    key: &[u8; KEY_LEN],
    aad: &Aad,
    envelope: &Envelope,
) -> Result<Vec<u8>, SealError> {
    if envelope.version != ENVELOPE_VERSION {
        return Err(SealError::UnsupportedVersion(envelope.version));
    }
    if envelope.cipher != Cipher::Aes256Gcm {
        return Err(SealError::UnsupportedCipher(envelope.cipher.name().into()));
    }
    let nonce = BASE64
        .decode(&envelope.nonce)
        .map_err(|_| SealError::Malformed("the nonce is not base64".into()))?;
    if nonce.len() != NONCE_LEN {
        return Err(SealError::Malformed(format!(
            "the nonce must be {NONCE_LEN} bytes"
        )));
    }
    let ciphertext = BASE64
        .decode(&envelope.ciphertext)
        .map_err(|_| SealError::Malformed("the ciphertext is not base64".into()))?;
    if ciphertext.len() < AES_GCM_TAG_LEN {
        return Err(SealError::Malformed(
            "the ciphertext is shorter than the authentication tag".into(),
        ));
    }
    let aad_bytes = aad.encode(envelope.version)?;
    let cipher = Aes256Gcm::new_from_slice(key).map_err(|_| SealError::InvalidKey)?;
    cipher
        .decrypt(
            Nonce::from_slice(&nonce),
            Payload {
                msg: &ciphertext,
                aad: &aad_bytes,
            },
        )
        .map_err(|_| SealError::Decrypt)
}

/// Encrypt with a raw 32-byte key and a fresh random nonce.
pub fn seal_bytes(key: &[u8; KEY_LEN], aad: &Aad, plaintext: &[u8]) -> Result<Envelope, SealError> {
    seal_bytes_with_nonce(key, random_nonce(), aad, plaintext)
}

/// Deterministic variant for test vectors and fixtures. Production writes use
/// [`seal_bytes`], which generates a fresh nonce every time.
pub fn seal_bytes_with_nonce(
    key: &[u8; KEY_LEN],
    nonce: [u8; NONCE_LEN],
    aad: &Aad,
    plaintext: &[u8],
) -> Result<Envelope, SealError> {
    encrypt_parts(key, nonce, aad, plaintext, KdfKind::Keychain, None, None)
}

/// Decrypt an envelope with a raw 32-byte key.
pub fn open_bytes(
    key: &[u8; KEY_LEN],
    aad: &Aad,
    envelope: &Envelope,
) -> Result<Vec<u8>, SealError> {
    decrypt_parts(key, aad, envelope)
}

/// Encrypt with a passphrase-derived key using default Argon2id parameters and
/// fresh random salt + nonce.
pub fn seal_passphrase(
    passphrase: &str,
    aad: &Aad,
    plaintext: &[u8],
) -> Result<Envelope, SealError> {
    seal_passphrase_with(
        passphrase,
        random_salt(),
        &KdfParams::default(),
        random_nonce(),
        aad,
        plaintext,
    )
}

/// Deterministic passphrase sealing for fixtures and tests.
pub fn seal_passphrase_with(
    passphrase: &str,
    salt: [u8; SALT_LEN],
    params: &KdfParams,
    nonce: [u8; NONCE_LEN],
    aad: &Aad,
    plaintext: &[u8],
) -> Result<Envelope, SealError> {
    let key = derive_key(passphrase, &salt, params)?;
    encrypt_parts(
        &key,
        nonce,
        aad,
        plaintext,
        KdfKind::Argon2id,
        Some(BASE64.encode(salt)),
        Some(*params),
    )
}

/// Decrypt a passphrase-sealed envelope. Wrong passphrase yields
/// [`SealError::Decrypt`].
pub fn open_passphrase(
    passphrase: &str,
    aad: &Aad,
    envelope: &Envelope,
) -> Result<Vec<u8>, SealError> {
    if envelope.version != ENVELOPE_VERSION {
        return Err(SealError::UnsupportedVersion(envelope.version));
    }
    if envelope.kdf != KdfKind::Argon2id {
        return Err(SealError::Malformed(
            "the envelope is not sealed with a passphrase".into(),
        ));
    }
    let salt_text = envelope.salt.as_deref().ok_or_else(|| {
        SealError::Malformed("the passphrase envelope is missing its salt".into())
    })?;
    let salt = BASE64
        .decode(salt_text)
        .map_err(|_| SealError::Malformed("the salt is not base64".into()))?;
    if salt.len() < 8 {
        return Err(SealError::Malformed(
            "the salt is shorter than 8 bytes".into(),
        ));
    }
    let params = envelope.kdf_params.ok_or_else(|| {
        SealError::Malformed("the passphrase envelope is missing KDF parameters".into())
    })?;
    params.validate()?;
    let key = derive_key(passphrase, &salt, &params)?;
    decrypt_parts(&key, aad, envelope)
}

/// Seal with the keychain master key, loading or creating it on first use.
pub fn seal_for_keychain(
    store: &dyn SecretStore,
    aad: &Aad,
    plaintext: &[u8],
) -> Result<Envelope, SealError> {
    let key = load_or_create_master_key(store)?;
    seal_bytes(key.as_bytes(), aad, plaintext)
}

/// Open an envelope that was sealed with the keychain master key. Never creates
/// a key: a missing keychain entry is [`SealError::KeyUnavailable`].
pub fn open_for_keychain(
    store: &dyn SecretStore,
    aad: &Aad,
    envelope: &Envelope,
) -> Result<Vec<u8>, SealError> {
    if envelope.version != ENVELOPE_VERSION {
        return Err(SealError::UnsupportedVersion(envelope.version));
    }
    if envelope.kdf != KdfKind::Keychain {
        return Err(SealError::Malformed(
            "the envelope is not sealed with the OS keychain".into(),
        ));
    }
    let key = load_master_key(store)?;
    decrypt_parts(key.as_bytes(), aad, envelope)
}

/// Honest protection status for writes under the current settings.
///
/// The keychain is preferred when it is available. `Passphrase` applies only
/// when the vault is enabled, the keychain is unavailable, and a non-empty
/// passphrase is supplied. Everything else reports plaintext with a reason.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProtectionStatus {
    Keychain,
    Passphrase,
    Plaintext { reason: String },
}

impl ProtectionStatus {
    pub fn is_encrypted(&self) -> bool {
        !matches!(self, Self::Plaintext { .. })
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Keychain => "Encrypted with OS keychain",
            Self::Passphrase => "Encrypted with passphrase",
            Self::Plaintext { .. } => "Plaintext (not encrypted)",
        }
    }

    pub fn reason(&self) -> Option<&str> {
        match self {
            Self::Plaintext { reason } => Some(reason),
            _ => None,
        }
    }
}

/// Resolve what protection actually applies when writing sealed state now.
pub fn protection_status(
    vault_enabled: bool,
    store: &dyn SecretStore,
    passphrase: Option<&str>,
) -> ProtectionStatus {
    if !vault_enabled {
        return ProtectionStatus::Plaintext {
            reason: "encrypted local state is turned off".into(),
        };
    }
    match store.availability() {
        Availability::Available => ProtectionStatus::Keychain,
        Availability::Unavailable(detail) => match passphrase {
            Some(passphrase) if !passphrase.is_empty() => ProtectionStatus::Passphrase,
            _ => ProtectionStatus::Plaintext {
                reason: format!(
                    "the OS keychain is unavailable ({detail}) and no passphrase is set"
                ),
            },
        },
    }
}

/// Atomically write private bytes: unique temp file, `sync_all`, rename; `0600`
/// file and `0700` directory on Unix.
pub fn write_atomic_private(path: &Path, bytes: &[u8]) -> Result<(), SealError> {
    crate::atomic::write_atomic_private(path, bytes).map_err(|source| SealError::Io {
        action: "write",
        path: path.to_path_buf(),
        source,
    })
}

/// Serialize an envelope and write it atomically to `path`.
pub fn save_envelope(path: &Path, envelope: &Envelope) -> Result<(), SealError> {
    let text = envelope.to_json()?;
    write_atomic_private(path, text.as_bytes())
}

/// Read and parse an envelope without decrypting or modifying the file.
/// Returns `Ok(None)` when the file does not exist.
pub fn load_envelope(path: &Path) -> Result<Option<Envelope>, SealError> {
    match std::fs::read_to_string(path) {
        Ok(text) => Envelope::from_json(&text).map(Some),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(source) => Err(SealError::Io {
            action: "read",
            path: path.to_path_buf(),
            source,
        }),
    }
}

/// Move an unreadable file aside to `<name>.undecryptable-<stamp>` without
/// overwriting any existing file. Returns the new path.
pub fn quarantine_unreadable(path: &Path) -> Result<PathBuf, SealError> {
    let io_error = |source: std::io::Error| SealError::Io {
        action: "quarantine",
        path: path.to_path_buf(),
        source,
    };
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| {
            io_error(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "the path has no file name",
            ))
        })?;
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let stamp = chrono::Utc::now().format("%Y%m%dT%H%M%SZ");
    let mut candidate = parent.join(format!("{file_name}.undecryptable-{stamp}"));
    let mut counter = 1u32;
    while candidate.exists() {
        candidate = parent.join(format!("{file_name}.undecryptable-{stamp}-{counter}"));
        counter += 1;
        if counter > 1000 {
            let nanos = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|duration| duration.as_nanos())
                .unwrap_or_default();
            candidate = parent.join(format!(
                "{file_name}.undecryptable-{stamp}-{}-{nanos}",
                std::process::id()
            ));
            break;
        }
    }
    std::fs::rename(path, &candidate).map_err(io_error)?;
    Ok(candidate)
}

fn read_and_open(
    path: &Path,
    quarantine_decrypt_failure: bool,
    open: impl FnOnce(&Envelope) -> Result<Vec<u8>, SealError>,
) -> Result<Option<Vec<u8>>, SealError> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(SealError::Io {
                action: "read",
                path: path.to_path_buf(),
                source,
            });
        }
    };
    let result = std::str::from_utf8(&bytes)
        .map_err(|_| SealError::Malformed("the envelope is not UTF-8 text".into()))
        .and_then(Envelope::from_json)
        .and_then(|envelope| open(&envelope));
    match result {
        Ok(plaintext) => Ok(Some(plaintext)),
        Err(error) => {
            let should_quarantine = error.is_envelope_failure()
                && (quarantine_decrypt_failure || !matches!(error, SealError::Decrypt));
            if should_quarantine {
                let moved_to = quarantine_unreadable(path)?;
                Err(SealError::Quarantined {
                    path: path.to_path_buf(),
                    moved_to,
                    source: Box::new(error),
                })
            } else {
                Err(error)
            }
        }
    }
}

/// Seal `plaintext` with a raw key and atomically write the envelope to `path`.
pub fn write_sealed_with_key(
    key: &[u8; KEY_LEN],
    path: &Path,
    aad: &Aad,
    plaintext: &[u8],
) -> Result<(), SealError> {
    let envelope = seal_bytes(key, aad, plaintext)?;
    save_envelope(path, &envelope)
}

/// Read and decrypt a key-sealed file. `Ok(None)` when absent. Any envelope or
/// authentication failure moves the file to `*.undecryptable-<stamp>` (never
/// overwrites it) and returns [`SealError::Quarantined`].
pub fn load_sealed_with_key(
    key: &[u8; KEY_LEN],
    path: &Path,
    aad: &Aad,
) -> Result<Option<Vec<u8>>, SealError> {
    read_and_open(path, true, |envelope| open_bytes(key, aad, envelope))
}

/// Seal with a passphrase and atomically write the envelope to `path`.
pub fn write_sealed_with_passphrase(
    passphrase: &str,
    path: &Path,
    aad: &Aad,
    plaintext: &[u8],
) -> Result<(), SealError> {
    let envelope = seal_passphrase(passphrase, aad, plaintext)?;
    save_envelope(path, &envelope)
}

/// Read and decrypt a passphrase-sealed file. A wrong passphrase returns
/// [`SealError::Decrypt`] and leaves the file untouched so it can be retried;
/// structurally corrupt or unsupported envelopes are quarantined.
pub fn load_sealed_with_passphrase(
    passphrase: &str,
    path: &Path,
    aad: &Aad,
) -> Result<Option<Vec<u8>>, SealError> {
    read_and_open(path, false, |envelope| {
        open_passphrase(passphrase, aad, envelope)
    })
}

/// Seal with the keychain master key and atomically write the envelope.
pub fn write_sealed_with_keychain(
    store: &dyn SecretStore,
    path: &Path,
    aad: &Aad,
    plaintext: &[u8],
) -> Result<(), SealError> {
    let key = load_or_create_master_key(store)?;
    write_sealed_with_key(key.as_bytes(), path, aad, plaintext)
}

/// Read and decrypt a keychain-sealed file. A missing key or unavailable
/// keychain returns [`SealError::KeyUnavailable`] and leaves the file in place;
/// envelope/authentication failures quarantine it.
pub fn load_sealed_with_keychain(
    store: &dyn SecretStore,
    path: &Path,
    aad: &Aad,
) -> Result<Option<Vec<u8>>, SealError> {
    read_and_open(path, true, |envelope| {
        open_for_keychain(store, aad, envelope)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secrets::{MemoryStore, SecretError};

    const TEST_KEY: [u8; KEY_LEN] = [
        0x00, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08, 0x09, 0x0a, 0x0b, 0x0c, 0x0d, 0x0e,
        0x0f, 0x10, 0x11, 0x12, 0x13, 0x14, 0x15, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x1b, 0x1c, 0x1d,
        0x1e, 0x1f,
    ];
    const TEST_NONCE: [u8; NONCE_LEN] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
    const FAST_KDF: KdfParams = KdfParams {
        m_cost: 64,
        t_cost: 1,
        p_cost: 1,
    };

    fn workspace_aad() -> Aad {
        Aad::new("workspace", "state/workspace.json")
    }

    fn test_plaintext() -> &'static [u8] {
        br#"{"title":"RustChamber sealed workspace","items":[1,2,3]}"#
    }

    #[test]
    fn fixed_key_and_nonce_produce_a_stable_vector_that_opens() {
        let envelope =
            seal_bytes_with_nonce(&TEST_KEY, TEST_NONCE, &workspace_aad(), b"sealed vector")
                .unwrap();
        assert_eq!(envelope.version, ENVELOPE_VERSION);
        assert_eq!(envelope.kdf, KdfKind::Keychain);
        assert_eq!(envelope.cipher, Cipher::Aes256Gcm);
        assert_eq!(envelope.nonce, "AAECAwQFBgcICQoL");
        // Independently computed with Node's OpenSSL AES-256-GCM implementation
        // over the same key, nonce, AAD encoding and plaintext.
        assert_eq!(
            envelope.ciphertext,
            "NGe3d6CB4m3oIuPkw9T9LOdgOD+TBaQ2zAAaifw="
        );
        assert!(envelope.salt.is_none());
        assert!(envelope.kdf_params.is_none());

        let opened = open_bytes(&TEST_KEY, &workspace_aad(), &envelope).unwrap();
        assert_eq!(opened, b"sealed vector");
    }

    #[test]
    fn envelope_json_uses_the_documented_field_names() {
        let envelope = seal_bytes(&TEST_KEY, &workspace_aad(), test_plaintext()).unwrap();
        let text = envelope.to_json().unwrap();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["format"], "rustchamber-sealed");
        assert_eq!(value["version"], 1);
        assert_eq!(value["kdf"], "keychain");
        assert_eq!(value["cipher"], "aes-256-gcm");
        assert!(
            value["nonce"]
                .as_str()
                .is_some_and(|nonce| !nonce.is_empty())
        );
        assert!(
            value["ciphertext"]
                .as_str()
                .is_some_and(|ciphertext| !ciphertext.is_empty())
        );
        assert!(value.get("salt").is_none());
        assert!(value.get("kdf_params").is_none());

        let restored = Envelope::from_json(&text).unwrap();
        assert_eq!(restored, envelope);
        let opened = open_bytes(&TEST_KEY, &workspace_aad(), &restored).unwrap();
        assert_eq!(opened, test_plaintext());
    }

    #[test]
    fn roundtrip_uses_a_fresh_nonce_for_every_write() {
        let first = seal_bytes(&TEST_KEY, &workspace_aad(), test_plaintext()).unwrap();
        let second = seal_bytes(&TEST_KEY, &workspace_aad(), test_plaintext()).unwrap();
        assert_ne!(first.nonce, second.nonce);
        assert_ne!(first.ciphertext, second.ciphertext);
        assert_eq!(
            open_bytes(&TEST_KEY, &workspace_aad(), &first).unwrap(),
            test_plaintext()
        );
        assert_eq!(
            open_bytes(&TEST_KEY, &workspace_aad(), &second).unwrap(),
            test_plaintext()
        );
    }

    #[test]
    fn empty_plaintext_roundtrips() {
        let envelope = seal_bytes(&TEST_KEY, &workspace_aad(), b"").unwrap();
        assert_eq!(
            open_bytes(&TEST_KEY, &workspace_aad(), &envelope).unwrap(),
            Vec::<u8>::new()
        );
    }

    #[test]
    fn wrong_key_returns_decrypt_error() {
        let envelope = seal_bytes(&TEST_KEY, &workspace_aad(), test_plaintext()).unwrap();
        let mut other_key = TEST_KEY;
        other_key[0] ^= 0xff;
        assert!(matches!(
            open_bytes(&other_key, &workspace_aad(), &envelope),
            Err(SealError::Decrypt)
        ));
    }

    #[test]
    fn wrong_aad_path_kind_or_version_returns_decrypt_error() {
        let envelope = seal_bytes(&TEST_KEY, &workspace_aad(), test_plaintext()).unwrap();
        let wrong_path = Aad::new("workspace", "state/drafts.json");
        assert!(matches!(
            open_bytes(&TEST_KEY, &wrong_path, &envelope),
            Err(SealError::Decrypt)
        ));
        let wrong_kind = Aad::new("drafts", "state/workspace.json");
        assert!(matches!(
            open_bytes(&TEST_KEY, &wrong_kind, &envelope),
            Err(SealError::Decrypt)
        ));
        let other_version = Aad::new("workspace", "state/workspace.json");
        let mut changed = envelope.clone();
        changed.version = ENVELOPE_VERSION + 1;
        assert!(matches!(
            open_bytes(&TEST_KEY, &other_version, &changed),
            Err(SealError::UnsupportedVersion(2))
        ));
    }

    #[test]
    fn tampering_with_ciphertext_nonce_or_tag_fails() {
        let envelope = seal_bytes(&TEST_KEY, &workspace_aad(), test_plaintext()).unwrap();
        let mut ciphertext = BASE64.decode(&envelope.ciphertext).unwrap();

        ciphertext[0] ^= 0x01;
        let mut tampered = envelope.clone();
        tampered.ciphertext = BASE64.encode(&ciphertext);
        assert!(matches!(
            open_bytes(&TEST_KEY, &workspace_aad(), &tampered),
            Err(SealError::Decrypt)
        ));

        ciphertext[0] ^= 0x01;
        let last = ciphertext.len() - 1;
        ciphertext[last] ^= 0x80;
        let mut tag_tampered = envelope.clone();
        tag_tampered.ciphertext = BASE64.encode(&ciphertext);
        assert!(matches!(
            open_bytes(&TEST_KEY, &workspace_aad(), &tag_tampered),
            Err(SealError::Decrypt)
        ));

        let mut nonce = BASE64.decode(&envelope.nonce).unwrap();
        nonce[0] ^= 0x01;
        let mut nonce_tampered = envelope.clone();
        nonce_tampered.nonce = BASE64.encode(&nonce);
        assert!(matches!(
            open_bytes(&TEST_KEY, &workspace_aad(), &nonce_tampered),
            Err(SealError::Decrypt)
        ));

        let mut truncated = envelope.clone();
        truncated.ciphertext = BASE64.encode([0u8; 4]);
        assert!(matches!(
            open_bytes(&TEST_KEY, &workspace_aad(), &truncated),
            Err(SealError::Malformed(_))
        ));
    }

    #[test]
    fn unsupported_cipher_kdf_and_malformed_json_are_typed() {
        let envelope = seal_bytes(&TEST_KEY, &workspace_aad(), b"payload").unwrap();
        let text = envelope.to_json().unwrap();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();

        let mut next_version = value.clone();
        next_version["version"] = serde_json::json!(2);
        assert!(matches!(
            Envelope::from_json(&next_version.to_string()),
            Err(SealError::UnsupportedVersion(2))
        ));

        let mut bad_cipher = value.clone();
        bad_cipher["cipher"] = serde_json::json!("chacha20-poly1305");
        assert!(matches!(
            Envelope::from_json(&bad_cipher.to_string()),
            Err(SealError::UnsupportedCipher(_))
        ));

        let mut bad_kdf = value.clone();
        bad_kdf["kdf"] = serde_json::json!("scrypt");
        assert!(matches!(
            Envelope::from_json(&bad_kdf.to_string()),
            Err(SealError::UnsupportedKdf(_))
        ));

        let mut bad_format = value.clone();
        bad_format["format"] = serde_json::json!("something-else");
        assert!(matches!(
            Envelope::from_json(&bad_format.to_string()),
            Err(SealError::Malformed(_))
        ));

        let mut missing_format = value;
        missing_format.as_object_mut().unwrap().remove("format");
        assert!(matches!(
            Envelope::from_json(&missing_format.to_string()),
            Err(SealError::Malformed(_))
        ));

        assert!(matches!(
            Envelope::from_json("not json"),
            Err(SealError::Malformed(_))
        ));
        assert!(matches!(
            Envelope::from_json("[]"),
            Err(SealError::Malformed(_))
        ));
    }

    #[test]
    fn empty_context_parts_are_rejected() {
        let aad = Aad::new("", "state/workspace.json");
        assert!(matches!(
            seal_bytes(&TEST_KEY, &aad, b"payload"),
            Err(SealError::InvalidContext(_))
        ));
        let aad = Aad::new("workspace", "  ");
        assert!(matches!(
            seal_bytes(&TEST_KEY, &aad, b"payload"),
            Err(SealError::InvalidContext(_))
        ));
    }

    #[test]
    fn passphrase_roundtrip_stores_salt_and_params_and_rejects_wrong_passphrase() {
        let salt = [7u8; SALT_LEN];
        let envelope = seal_passphrase_with(
            "correct horse battery staple",
            salt,
            &FAST_KDF,
            TEST_NONCE,
            &workspace_aad(),
            test_plaintext(),
        )
        .unwrap();
        assert_eq!(envelope.kdf, KdfKind::Argon2id);
        assert_eq!(envelope.kdf_params, Some(FAST_KDF));
        assert_eq!(envelope.salt.as_deref(), Some(BASE64.encode(salt).as_str()));
        let json: serde_json::Value = serde_json::from_str(&envelope.to_json().unwrap()).unwrap();
        assert_eq!(json["kdf"], "argon2id");
        assert_eq!(json["kdf_params"]["m_cost"], 64);
        assert_eq!(json["kdf_params"]["t_cost"], 1);
        assert_eq!(json["kdf_params"]["p_cost"], 1);

        assert_eq!(
            open_passphrase("correct horse battery staple", &workspace_aad(), &envelope).unwrap(),
            test_plaintext()
        );
        assert!(matches!(
            open_passphrase("wrong passphrase", &workspace_aad(), &envelope),
            Err(SealError::Decrypt)
        ));
        assert!(matches!(
            open_passphrase(
                "correct horse battery staple",
                &Aad::new("workspace", "other"),
                &envelope
            ),
            Err(SealError::Decrypt)
        ));

        let mut tampered_salt = envelope.clone();
        tampered_salt.salt = Some(BASE64.encode([8u8; SALT_LEN]));
        assert!(matches!(
            open_passphrase(
                "correct horse battery staple",
                &workspace_aad(),
                &tampered_salt
            ),
            Err(SealError::Decrypt)
        ));
    }

    #[test]
    fn passphrase_envelopes_are_unique_per_write_and_reject_empty_passphrases() {
        let first = seal_passphrase("passphrase", &workspace_aad(), b"payload").unwrap();
        let second = seal_passphrase("passphrase", &workspace_aad(), b"payload").unwrap();
        assert_ne!(first.nonce, second.nonce);
        assert_ne!(first.salt, second.salt);
        assert_eq!(first.kdf_params, Some(KdfParams::default()));
        assert_eq!(
            open_passphrase("passphrase", &workspace_aad(), &first).unwrap(),
            b"payload"
        );
        assert!(matches!(
            seal_passphrase("", &workspace_aad(), b"payload"),
            Err(SealError::KeyDerivation(_))
        ));
    }

    #[test]
    fn hostile_or_missing_kdf_parameters_are_rejected_before_deriving() {
        let envelope = seal_passphrase_with(
            "passphrase",
            [3u8; SALT_LEN],
            &FAST_KDF,
            TEST_NONCE,
            &workspace_aad(),
            b"payload",
        )
        .unwrap();

        let mut huge = envelope.clone();
        huge.kdf_params = Some(KdfParams {
            m_cost: u32::MAX,
            t_cost: 1,
            p_cost: 1,
        });
        assert!(matches!(
            open_passphrase("passphrase", &workspace_aad(), &huge),
            Err(SealError::Malformed(_))
        ));

        let mut missing = envelope.clone();
        missing.kdf_params = None;
        assert!(matches!(
            open_passphrase("passphrase", &workspace_aad(), &missing),
            Err(SealError::Malformed(_))
        ));

        let mut missing_salt = envelope.clone();
        missing_salt.salt = None;
        assert!(matches!(
            open_passphrase("passphrase", &workspace_aad(), &missing_salt),
            Err(SealError::Malformed(_))
        ));

        assert!(matches!(
            open_bytes(&TEST_KEY, &workspace_aad(), &envelope),
            Err(SealError::Decrypt)
        ));
    }

    #[test]
    fn master_key_is_created_once_verified_and_reloaded() {
        let store = MemoryStore::new();
        let first = load_or_create_master_key(&store).unwrap();
        let encoded = store.get(MASTER_KEY_ACCOUNT).unwrap().unwrap();
        assert_eq!(encoded, first.encode_base64());
        assert_eq!(first.as_bytes().len(), KEY_LEN);

        let second = load_or_create_master_key(&store).unwrap();
        assert_eq!(first.as_bytes(), second.as_bytes());
        let loaded = load_master_key(&store).unwrap();
        assert_eq!(first.as_bytes(), loaded.as_bytes());
        assert_eq!(format!("{first:?}"), "MasterKey(<redacted>)");
    }

    #[test]
    fn missing_corrupt_or_unavailable_master_keys_are_typed_errors() {
        let empty = MemoryStore::new();
        assert!(matches!(
            load_master_key(&empty),
            Err(SealError::MasterKeyMissing(_))
        ));

        let corrupt = MemoryStore::new();
        corrupt.set(MASTER_KEY_ACCOUNT, "not-32-bytes").unwrap();
        assert!(matches!(
            load_or_create_master_key(&corrupt),
            Err(SealError::MasterKeyMissing(_))
        ));

        struct Down;
        impl SecretStore for Down {
            fn backend_label(&self) -> &'static str {
                "down"
            }
            fn availability(&self) -> Availability {
                Availability::Unavailable("keychain locked".into())
            }
            fn get(&self, account: &str) -> Result<Option<String>, SecretError> {
                Err(SecretError::Unavailable {
                    detail: account.to_string(),
                })
            }
            fn set(&self, account: &str, _value: &str) -> Result<(), SecretError> {
                Err(SecretError::Unavailable {
                    detail: account.to_string(),
                })
            }
            fn delete(&self, account: &str) -> Result<bool, SecretError> {
                Err(SecretError::Unavailable {
                    detail: account.to_string(),
                })
            }
        }
        let down = Down;
        assert!(matches!(
            load_or_create_master_key(&down),
            Err(SealError::KeyUnavailable(_))
        ));
        // A transient backend error must not look like a missing key.
        struct Flaky;
        impl SecretStore for Flaky {
            fn backend_label(&self) -> &'static str {
                "flaky"
            }
            fn availability(&self) -> Availability {
                Availability::Available
            }
            fn get(&self, account: &str) -> Result<Option<String>, SecretError> {
                Err(SecretError::Backend {
                    account: account.to_string(),
                    detail: "temporary failure".into(),
                })
            }
            fn set(&self, account: &str, _value: &str) -> Result<(), SecretError> {
                Err(SecretError::Backend {
                    account: account.to_string(),
                    detail: "temporary failure".into(),
                })
            }
            fn delete(&self, account: &str) -> Result<bool, SecretError> {
                Err(SecretError::Backend {
                    account: account.to_string(),
                    detail: "temporary failure".into(),
                })
            }
        }
        assert!(matches!(
            load_master_key(&Flaky),
            Err(SealError::KeyUnavailable(_))
        ));
    }

    #[test]
    fn keychain_seal_and_open_roundtrip() {
        let store = MemoryStore::new();
        let envelope = seal_for_keychain(&store, &workspace_aad(), test_plaintext()).unwrap();
        assert!(envelope.is_keychain());
        assert_eq!(
            open_for_keychain(&store, &workspace_aad(), &envelope).unwrap(),
            test_plaintext()
        );

        let other_store = MemoryStore::new();
        let other_envelope =
            seal_for_keychain(&other_store, &workspace_aad(), test_plaintext()).unwrap();
        assert!(matches!(
            open_for_keychain(&store, &workspace_aad(), &other_envelope),
            Err(SealError::Decrypt)
        ));
    }

    #[test]
    fn protection_status_never_claims_encryption_when_unavailable() {
        struct AvailabilityStore(Availability);
        impl SecretStore for AvailabilityStore {
            fn backend_label(&self) -> &'static str {
                "test"
            }
            fn availability(&self) -> Availability {
                self.0.clone()
            }
            fn get(&self, _account: &str) -> Result<Option<String>, SecretError> {
                Ok(None)
            }
            fn set(&self, _account: &str, _value: &str) -> Result<(), SecretError> {
                Ok(())
            }
            fn delete(&self, _account: &str) -> Result<bool, SecretError> {
                Ok(false)
            }
        }
        let available = AvailabilityStore(Availability::Available);
        let down = AvailabilityStore(Availability::Unavailable("locked".into()));

        let off = protection_status(false, &available, None);
        assert!(!off.is_encrypted());
        assert_eq!(off.label(), "Plaintext (not encrypted)");

        let keychain = protection_status(true, &available, None);
        assert_eq!(keychain, ProtectionStatus::Keychain);
        assert!(keychain.is_encrypted());

        let passphrase = protection_status(true, &down, Some("passphrase"));
        assert_eq!(passphrase, ProtectionStatus::Passphrase);
        assert!(passphrase.is_encrypted());

        let fallback = protection_status(true, &down, None);
        assert!(!fallback.is_encrypted());
        assert!(
            fallback
                .reason()
                .is_some_and(|reason| reason.contains("locked"))
        );
        let fallback = protection_status(true, &down, Some(""));
        assert!(!fallback.is_encrypted());
    }

    #[test]
    fn sealed_files_roundtrip_atomically_and_missing_files_are_none() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("nested").join("workspace.sealed.json");
        assert!(
            load_sealed_with_key(&TEST_KEY, &path, &workspace_aad())
                .unwrap()
                .is_none()
        );
        write_sealed_with_key(&TEST_KEY, &path, &workspace_aad(), test_plaintext()).unwrap();
        assert_eq!(
            load_sealed_with_key(&TEST_KEY, &path, &workspace_aad())
                .unwrap()
                .unwrap(),
            test_plaintext()
        );
        // Rewriting replaces the sealed file in place.
        write_sealed_with_key(&TEST_KEY, &path, &workspace_aad(), b"second revision").unwrap();
        assert_eq!(
            load_sealed_with_key(&TEST_KEY, &path, &workspace_aad())
                .unwrap()
                .unwrap(),
            b"second revision"
        );
        let entries: Vec<String> = std::fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        assert_eq!(entries, vec!["workspace.sealed.json".to_string()]);
    }

    #[test]
    fn keychain_sealed_files_roundtrip_with_memory_store() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.sealed.json");
        let store = MemoryStore::new();
        write_sealed_with_keychain(&store, &path, &workspace_aad(), test_plaintext()).unwrap();
        assert_eq!(
            load_sealed_with_keychain(&store, &path, &workspace_aad())
                .unwrap()
                .unwrap(),
            test_plaintext()
        );
        let envelope = load_envelope(&path).unwrap().unwrap();
        assert!(envelope.is_keychain());
    }

    #[test]
    fn undecryptable_file_is_quarantined_with_original_bytes_preserved() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workspace.sealed.json");
        write_sealed_with_key(&TEST_KEY, &path, &workspace_aad(), test_plaintext()).unwrap();
        let original = std::fs::read(&path).unwrap();

        let mut wrong_key = TEST_KEY;
        wrong_key[31] ^= 0x01;
        let error = load_sealed_with_key(&wrong_key, &path, &workspace_aad()).unwrap_err();
        let SealError::Quarantined {
            path: failed_path,
            moved_to,
            source,
        } = error
        else {
            panic!("expected quarantine, got {error:?}");
        };
        assert_eq!(failed_path, path);
        assert!(matches!(*source, SealError::Decrypt));
        let name = moved_to.file_name().unwrap().to_string_lossy().into_owned();
        assert!(name.starts_with("workspace.sealed.json.undecryptable-"));
        assert!(!path.exists(), "the original path is not overwritten");
        assert_eq!(std::fs::read(&moved_to).unwrap(), original);
        // The sealed file was never replaced with fresh plaintext or empty data.
        assert!(
            load_sealed_with_key(&TEST_KEY, &path, &workspace_aad())
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn corrupt_json_is_quarantined_rather_than_overwritten() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workspace.sealed.json");
        std::fs::write(&path, b"{not an envelope").unwrap();
        let error = load_sealed_with_key(&TEST_KEY, &path, &workspace_aad()).unwrap_err();
        assert!(matches!(error, SealError::Quarantined { .. }));
        assert!(!path.exists());
        let quarantined: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .contains(".undecryptable-")
            })
            .collect();
        assert_eq!(quarantined.len(), 1);
        assert_eq!(std::fs::read(&quarantined[0]).unwrap(), b"{not an envelope");
    }

    #[test]
    fn repeated_quarantine_never_overwrites_an_earlier_copy() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("state.json");
        std::fs::write(&path, b"first corrupt").unwrap();
        let moved_first = quarantine_unreadable(&path).unwrap();
        std::fs::write(&path, b"second corrupt").unwrap();
        let moved_second = quarantine_unreadable(&path).unwrap();
        assert_ne!(moved_first, moved_second);
        assert_eq!(std::fs::read(&moved_first).unwrap(), b"first corrupt");
        assert_eq!(std::fs::read(&moved_second).unwrap(), b"second corrupt");
    }

    #[test]
    fn wrong_passphrase_leaves_the_file_in_place_for_retry() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("drafts.sealed.json");
        let aad = Aad::new("drafts", "state/drafts.json");
        write_sealed_with_passphrase("right-passphrase", &path, &aad, b"draft body").unwrap();
        let original = std::fs::read(&path).unwrap();

        let error = load_sealed_with_passphrase("wrong-passphrase", &path, &aad).unwrap_err();
        assert!(matches!(error, SealError::Decrypt));
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert_eq!(
            load_sealed_with_passphrase("right-passphrase", &path, &aad)
                .unwrap()
                .unwrap(),
            b"draft body"
        );

        // Structural corruption still quarantines instead of being overwritten.
        std::fs::write(&path, b"garbage").unwrap();
        let error = load_sealed_with_passphrase("right-passphrase", &path, &aad).unwrap_err();
        assert!(matches!(error, SealError::Quarantined { .. }));
        assert!(!path.exists());
    }

    #[test]
    fn unavailable_keychain_keeps_the_sealed_file_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workspace.sealed.json");
        write_sealed_with_key(&TEST_KEY, &path, &workspace_aad(), test_plaintext()).unwrap();
        let original = std::fs::read(&path).unwrap();

        struct Down;
        impl SecretStore for Down {
            fn backend_label(&self) -> &'static str {
                "down"
            }
            fn availability(&self) -> Availability {
                Availability::Unavailable("locked".into())
            }
            fn get(&self, _account: &str) -> Result<Option<String>, SecretError> {
                Err(SecretError::Unavailable {
                    detail: "locked".into(),
                })
            }
            fn set(&self, _account: &str, _value: &str) -> Result<(), SecretError> {
                Err(SecretError::Unavailable {
                    detail: "locked".into(),
                })
            }
            fn delete(&self, _account: &str) -> Result<bool, SecretError> {
                Err(SecretError::Unavailable {
                    detail: "locked".into(),
                })
            }
        }
        let error = load_sealed_with_keychain(&Down, &path, &workspace_aad()).unwrap_err();
        assert!(matches!(error, SealError::KeyUnavailable(_)));
        assert_eq!(std::fs::read(&path).unwrap(), original);

        // A different AAD with a readable store is an authentication failure and quarantines.
        let store = MemoryStore::new();
        let key_text = MasterKey::from_bytes(TEST_KEY).encode_base64();
        store.set(MASTER_KEY_ACCOUNT, &key_text).unwrap();
        let error =
            load_sealed_with_keychain(&store, &path, &Aad::new("workspace", "state/other.json"))
                .unwrap_err();
        assert!(matches!(error, SealError::Quarantined { .. }));
    }

    #[test]
    fn missing_keychain_master_key_does_not_quarantine() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("workspace.sealed.json");
        write_sealed_with_key(&TEST_KEY, &path, &workspace_aad(), test_plaintext()).unwrap();
        let empty = MemoryStore::new();
        let error = load_sealed_with_keychain(&empty, &path, &workspace_aad()).unwrap_err();
        assert!(matches!(error, SealError::MasterKeyMissing(_)));
        assert!(path.exists());
    }
}

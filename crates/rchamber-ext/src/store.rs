//! Signed extension store index and package verification.
//!
//! The public store publishes `index.json` plus a detached `index.json.sig`.
//! The signature is an Ed25519 signature over the exact bytes of the index
//! file. Every entry also carries a signature over its id, version and
//! archive digest, and the downloaded archive must hash to that digest.

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

pub const STORE_SCHEMA: u32 = 1;
pub const DEFAULT_STORE_URL: &str = "https://rustchamber.dev/extensions/index.json";
/// Keys trusted by this build, newest first. Rotate by adding a key and
/// publishing an index signed with it.
pub const TRUSTED_KEYS: &[(&str, &str)] = &[(
    "rustchamber-2026",
    "4njNfMt9sBldRWEJF9e0FZdZUQ7B1SanG4guK0DYyCM=",
)];
pub const DEFAULT_KEY_ID: &str = "rustchamber-2026";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StoreEntry {
    pub id: String,
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub icon: Option<String>,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default)]
    pub contributes: Vec<String>,
    pub download: String,
    pub sha256: String,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub published_at: u64,
    pub signature: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct StoreIndex {
    #[serde(default = "default_schema")]
    pub schema: u32,
    #[serde(default)]
    pub generated_at: u64,
    #[serde(default)]
    pub entries: Vec<StoreEntry>,
}

fn default_schema() -> u32 {
    STORE_SCHEMA
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("the extension index is not valid JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("the extension index uses an unsupported schema version {0}")]
    Schema(u32),
    #[error("the extension index signature is invalid")]
    IndexSignature,
    #[error("the signature for extension {0} is invalid")]
    EntrySignature(String),
    #[error("the extension index is not valid: {0}")]
    Invalid(String),
    #[error("the extension signature is not valid base64")]
    Base64,
}

impl StoreEntry {
    pub fn signature_payload(&self) -> String {
        entry_signature_payload(&self.id, &self.version, &self.sha256)
    }

    pub fn validate(&self) -> Result<(), StoreError> {
        if !is_kebab(&self.id) || self.id.len() > 64 {
            return Err(StoreError::Invalid(format!(
                "extension id \"{}\" is not kebab-case",
                self.id
            )));
        }
        if self.name.trim().is_empty() || self.name.chars().count() > 80 {
            return Err(StoreError::Invalid(format!(
                "{} has an empty or overlong name",
                self.id
            )));
        }
        semver::Version::parse(&self.version).map_err(|error| {
            StoreError::Invalid(format!("{} has an invalid version: {error}", self.id))
        })?;
        if self.sha256.len() != 64 || !self.sha256.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(StoreError::Invalid(format!(
                "{} has an invalid sha256 digest",
                self.id
            )));
        }
        if self.download.is_empty()
            || self.download.contains("://")
            || self.download.starts_with('/')
            || self.download.contains('\\')
            || self
                .download
                .split('/')
                .any(|part| part.is_empty() || part == "." || part == "..")
            || self.download.contains('\0')
        {
            return Err(StoreError::Invalid(format!(
                "{} has an unsafe download path",
                self.id
            )));
        }
        if self.size > 40 * 1024 * 1024 {
            return Err(StoreError::Invalid(format!(
                "{} is larger than 40 MiB",
                self.id
            )));
        }
        Ok(())
    }

    /// The archive URL resolved against the store index URL.
    pub fn download_url(&self, index_url: &str) -> Result<url::Url, StoreError> {
        let base = url::Url::parse(index_url)
            .map_err(|error| StoreError::Invalid(format!("store URL: {error}")))?;
        base.join(&self.download)
            .map_err(|error| StoreError::Invalid(format!("download URL: {error}")))
    }

    pub fn is_newer_than(&self, installed: &str) -> bool {
        match (
            semver::Version::parse(&self.version),
            semver::Version::parse(installed),
        ) {
            (Ok(store), Ok(local)) => store > local,
            _ => false,
        }
    }
}

impl StoreIndex {
    pub fn find(&self, id: &str) -> Option<&StoreEntry> {
        self.entries.iter().find(|entry| entry.id == id)
    }

    pub fn validate(&self) -> Result<(), StoreError> {
        if self.schema != STORE_SCHEMA {
            return Err(StoreError::Schema(self.schema));
        }
        let mut seen = BTreeSet::new();
        for entry in &self.entries {
            entry.validate()?;
            if !seen.insert(entry.id.as_str()) {
                return Err(StoreError::Invalid(format!(
                    "extension {} is listed more than once",
                    entry.id
                )));
            }
        }
        Ok(())
    }
}

pub fn entry_signature_payload(id: &str, version: &str, sha256: &str) -> String {
    format!("{id}\n{version}\n{sha256}")
}

/// Parses and authenticates an index using a trusted base64 public key and a
/// detached base64 Ed25519 signature over the raw index bytes.
pub fn verify_index(
    bytes: &[u8],
    signature: &str,
    public_key: &str,
) -> Result<StoreIndex, StoreError> {
    verify_signature(bytes, signature, public_key).map_err(|_| StoreError::IndexSignature)?;
    let index: StoreIndex = serde_json::from_slice(bytes)?;
    index.validate()?;
    for entry in &index.entries {
        verify_entry(entry, public_key)?;
    }
    Ok(index)
}

pub fn verify_entry(entry: &StoreEntry, public_key: &str) -> Result<(), StoreError> {
    let payload = entry.signature_payload();
    verify_signature(payload.as_bytes(), &entry.signature, public_key)
        .map_err(|_| StoreError::EntrySignature(entry.id.clone()))?;
    entry.validate()
}

fn verify_signature(bytes: &[u8], signature: &str, public_key: &str) -> Result<(), StoreError> {
    let key_bytes: [u8; 32] = BASE64
        .decode(public_key.trim())
        .map_err(|_| StoreError::Base64)?
        .try_into()
        .map_err(|_| StoreError::Base64)?;
    let key = VerifyingKey::from_bytes(&key_bytes).map_err(|_| StoreError::Base64)?;
    let signature_bytes: [u8; 64] = BASE64
        .decode(signature.trim())
        .map_err(|_| StoreError::Base64)?
        .try_into()
        .map_err(|_| StoreError::Base64)?;
    let signature = Signature::from_bytes(&signature_bytes);
    key.verify(bytes, &signature)
        .map_err(|_| StoreError::Base64)
}

pub fn trusted_public_key(key_id: &str) -> Option<&'static str> {
    TRUSTED_KEYS
        .iter()
        .find(|(id, _)| *id == key_id)
        .map(|(_, key)| *key)
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut out = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn is_kebab(value: &str) -> bool {
    let mut chars = value.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !first.is_ascii_lowercase() || value.ends_with('-') || value.contains("--") {
        return false;
    }
    value
        .chars()
        .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    fn keypair() -> (SigningKey, String) {
        let signing = SigningKey::from_bytes(&[7u8; 32]);
        let public = BASE64.encode(signing.verifying_key().to_bytes());
        (signing, public)
    }

    fn entry(signing: &SigningKey) -> StoreEntry {
        let mut entry = StoreEntry {
            id: "deploys".into(),
            name: "Deploys".into(),
            version: "1.2.0".into(),
            description: Some("Track rollouts".into()),
            author: Some("lipecode".into()),
            icon: Some("puzzle".into()),
            categories: vec!["devops".into()],
            capabilities: vec!["storage".into()],
            contributes: vec!["Panel".into()],
            download: "packages/deploys-1.2.0.zip".into(),
            sha256: sha256_hex(b"archive"),
            size: 7,
            published_at: 1_700_000_000,
            signature: String::new(),
        };
        entry.signature = BASE64.encode(
            signing
                .sign(entry.signature_payload().as_bytes())
                .to_bytes(),
        );
        entry
    }

    fn signed_index(signing: &SigningKey) -> (Vec<u8>, String) {
        let index = StoreIndex {
            schema: STORE_SCHEMA,
            generated_at: 1_700_000_000,
            entries: vec![entry(signing)],
        };
        let bytes = serde_json::to_vec_pretty(&index).unwrap();
        let signature = BASE64.encode(signing.sign(&bytes).to_bytes());
        (bytes, signature)
    }

    #[test]
    fn verifies_a_signed_index_and_entries() {
        let (signing, public) = keypair();
        let (bytes, signature) = signed_index(&signing);
        let index = verify_index(&bytes, &signature, &public).unwrap();
        assert_eq!(index.entries.len(), 1);
        assert_eq!(index.find("deploys").unwrap().version, "1.2.0");
        assert_eq!(trusted_public_key(DEFAULT_KEY_ID), Some(TRUSTED_KEYS[0].1));
        assert!(verify_index(&bytes, &signature, TRUSTED_KEYS[0].1).is_err());
    }

    #[test]
    fn rejects_tampered_index_bytes() {
        let (signing, public) = keypair();
        let (mut bytes, signature) = signed_index(&signing);
        bytes.extend_from_slice(b" ");
        assert!(matches!(
            verify_index(&bytes, &signature, &public),
            Err(StoreError::IndexSignature)
        ));
    }

    #[test]
    fn rejects_a_tampered_entry_version() {
        let (signing, public) = keypair();
        let (bytes, _signature) = signed_index(&signing);
        let text = String::from_utf8(bytes).unwrap().replace("1.2.0", "1.2.1");
        let bytes = text.into_bytes();
        let signature = BASE64.encode(signing.sign(&bytes).to_bytes());
        let error = verify_index(&bytes, &signature, &public).unwrap_err();
        assert!(matches!(error, StoreError::EntrySignature(id) if id == "deploys"));
    }

    #[test]
    fn rejects_unsafe_download_paths_and_duplicates() {
        let (signing, _) = keypair();
        let mut bad = entry(&signing);
        bad.download = "../evil.zip".into();
        bad.signature = BASE64.encode(signing.sign(bad.signature_payload().as_bytes()).to_bytes());
        assert!(bad.validate().is_err());

        let mut index = StoreIndex {
            schema: STORE_SCHEMA,
            generated_at: 0,
            entries: vec![entry(&signing), entry(&signing)],
        };
        assert!(index.validate().is_err());
        index.entries.pop();
        assert!(index.validate().is_ok());
    }

    #[test]
    fn compares_versions_with_semver() {
        let (signing, _) = keypair();
        let entry = entry(&signing);
        assert!(entry.is_newer_than("1.1.9"));
        assert!(!entry.is_newer_than("1.2.0"));
        assert!(!entry.is_newer_than("2.0.0"));
        assert!(!entry.is_newer_than("not-a-version"));
    }

    #[test]
    fn resolves_download_urls_against_the_index() {
        let (signing, _) = keypair();
        let entry = entry(&signing);
        let url = entry
            .download_url("https://rustchamber.dev/extensions/index.json")
            .unwrap();
        assert_eq!(
            url.as_str(),
            "https://rustchamber.dev/extensions/packages/deploys-1.2.0.zip"
        );
    }
}

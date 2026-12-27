use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use rchamber_trust::{CapabilityPolicy, canonical_capability, grant_covers};

use crate::manifest::{Manifest, ManifestError};
use crate::storage::{ExtensionStorage, StorageError};

const REGISTRY_FILE: &str = "extensions.json";
const PACKAGES_DIR: &str = "extensions";
const STORAGE_DIR: &str = "extension-storage";
const ZIP_MAX_FILES: usize = 500;
const ZIP_MAX_BYTES: u64 = 40 * 1024 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum InstallSource {
    Path { path: PathBuf },
    Zip,
    Builtin,
    Store { index: String },
}

impl InstallSource {
    pub fn label(&self) -> &'static str {
        match self {
            InstallSource::Path { .. } => "folder",
            InstallSource::Zip => "archive",
            InstallSource::Builtin => "built-in",
            InstallSource::Store { .. } => "store",
        }
    }

    pub fn is_managed(&self) -> bool {
        matches!(self, InstallSource::Zip | InstallSource::Store { .. })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct InstalledExtension {
    pub manifest: Manifest,
    pub root: PathBuf,
    pub source: InstallSource,
    #[serde(default)]
    pub enabled: bool,
    /// Legacy flat grant list, kept in sync with `policy`'s global grants so
    /// older readers still understand approved capabilities.
    #[serde(default)]
    pub grants: Vec<String>,
    /// Per-project capability policy. Older files without this field migrate
    /// every legacy grant into a global grant when loaded.
    #[serde(default)]
    pub policy: CapabilityPolicy,
    #[serde(default)]
    pub installed_at: u64,
    #[serde(default)]
    pub settings: serde_json::Value,
}

impl InstalledExtension {
    pub fn is_active(&self) -> bool {
        self.enabled && self.granted_all()
    }

    /// Policy with legacy `grants` folded in for extension values built by
    /// hand or deserialized outside [`Registry::load`].
    fn active_policy(&self) -> CapabilityPolicy {
        let mut policy = if self.policy.is_empty() && !self.grants.is_empty() {
            CapabilityPolicy::from_legacy_grants(self.grants.iter().cloned())
        } else {
            self.policy.clone()
        };
        canonicalize_policy(&mut policy);
        policy
    }

    /// Migrate legacy grants into the policy, canonicalize network origins and
    /// keep `grants` synced.
    pub fn normalize_policy(&mut self) {
        self.policy = self.active_policy();
        self.grants = self.policy.legacy_grants();
    }

    /// Global grants in legacy flat form.
    pub fn legacy_grants(&self) -> Vec<String> {
        self.active_policy().legacy_grants()
    }

    /// Capabilities handed to the sandboxed worker: every grant from any
    /// scope. The backend still enforces the active project before running
    /// host calls, so project-scoped grants only work inside their project.
    pub fn worker_grants(&self) -> Vec<String> {
        self.active_policy().all_grants()
    }

    pub fn granted_all(&self) -> bool {
        let policy = self.active_policy();
        self.manifest
            .requested_capabilities()
            .iter()
            .all(|capability| policy.covered_anywhere(capability))
    }

    pub fn needs_approval(&self) -> bool {
        !self.granted_all()
    }

    /// Global capability check without project context.
    pub fn capability(&self, name: &str) -> bool {
        if !self.is_active() {
            return false;
        }
        let policy = self.active_policy();
        policy.global_covers(name)
            || policy
                .global_grants
                .iter()
                .any(|grant| grant == name || grant.starts_with(&format!("{name}:")))
    }

    /// Project-aware capability check: global grants apply everywhere and
    /// project grants apply only inside their project.
    pub fn capability_in(&self, name: &str, project: Option<&str>) -> bool {
        self.is_active() && self.active_policy().allows(name, project)
    }

    pub fn storage_path(&self, registry_root: &Path) -> PathBuf {
        registry_root
            .join(STORAGE_DIR)
            .join(format!("{}.json", self.manifest.id))
    }
}

#[derive(Debug, thiserror::Error)]
pub enum RegistryError {
    #[error("{0}")]
    Manifest(#[from] ManifestError),
    #[error("extension {0} is already installed")]
    AlreadyInstalled(String),
    #[error("extension {0} is not installed")]
    NotFound(String),
    #[error("the package is too large")]
    TooLarge,
    #[error("the package has too many files")]
    TooManyFiles,
    #[error("the package contains an unsafe path")]
    UnsafePath,
    #[error("could not read {path}: {source}")]
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("could not read the archive: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("extension storage: {0}")]
    Storage(#[from] StorageError),
    #[error("{0}")]
    Invalid(String),
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct SavedRegistry {
    #[serde(default)]
    extensions: Vec<InstalledExtension>,
}

pub struct Registry {
    root: PathBuf,
    extensions: Vec<InstalledExtension>,
}

impl Registry {
    pub fn load(root: impl Into<PathBuf>) -> Self {
        let root = root.into();
        let path = root.join(REGISTRY_FILE);
        let mut extensions = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice::<SavedRegistry>(&bytes)
                .map(|saved| saved.extensions)
                .unwrap_or_else(|error| {
                    tracing::warn!("ignoring corrupt {}: {error}", path.display());
                    Vec::new()
                }),
            Err(_) => Vec::new(),
        };
        for extension in &mut extensions {
            extension.normalize_policy();
            if let InstallSource::Path { path } = &extension.source
                && let Ok(manifest) = Manifest::load(path)
            {
                extension.manifest = manifest;
            }
        }
        let packages = root.join(PACKAGES_DIR);
        extensions.retain(|extension| {
            let valid = match &extension.source {
                InstallSource::Path { .. } => true,
                InstallSource::Zip | InstallSource::Store { .. } => {
                    extension.manifest.validate(&extension.root).is_ok()
                        && extension.root.starts_with(&packages)
                }
                InstallSource::Builtin => extension.manifest.validate(&extension.root).is_ok(),
            };
            if !valid {
                tracing::warn!(
                    "ignoring extension {} at {}",
                    extension.manifest.id,
                    extension.root.display()
                );
            }
            valid
        });
        Self { root, extensions }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn list(&self) -> &[InstalledExtension] {
        &self.extensions
    }

    pub fn get(&self, id: &str) -> Option<&InstalledExtension> {
        self.extensions
            .iter()
            .find(|extension| extension.manifest.id == id)
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut InstalledExtension> {
        self.extensions
            .iter_mut()
            .find(|extension| extension.manifest.id == id)
    }

    pub fn save(&self) -> Result<(), RegistryError> {
        std::fs::create_dir_all(&self.root).map_err(|source| RegistryError::Io {
            path: self.root.clone(),
            source,
        })?;
        let path = self.root.join(REGISTRY_FILE);
        let tmp = path.with_extension(format!("json.tmp-{}", std::process::id()));
        let bytes = serde_json::to_vec_pretty(&SavedRegistry {
            extensions: self.extensions.clone(),
        })
        .map_err(|error| RegistryError::Invalid(error.to_string()))?;
        std::fs::write(&tmp, bytes).map_err(|source| RegistryError::Io {
            path: tmp.clone(),
            source,
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        std::fs::rename(&tmp, &path).map_err(|source| RegistryError::Io { path, source })?;
        Ok(())
    }

    pub fn install_path(&mut self, path: &Path) -> Result<InstalledExtension, RegistryError> {
        let path = expand_home(path);
        let path = path.canonicalize().map_err(|source| RegistryError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        if !path.is_dir() {
            return Err(RegistryError::Invalid(
                "the path must point to an extension folder".into(),
            ));
        }
        let manifest = Manifest::load(&path)?;
        crate::check::check_syntax(&path, &manifest).map_err(RegistryError::Invalid)?;
        if self.get(&manifest.id).is_some() {
            return Err(RegistryError::AlreadyInstalled(manifest.id));
        }
        let extension = InstalledExtension {
            manifest,
            root: path.clone(),
            source: InstallSource::Path { path },
            enabled: false,
            grants: Vec::new(),
            policy: CapabilityPolicy::default(),
            installed_at: now_millis(),
            settings: serde_json::Value::Null,
        };
        self.extensions.push(extension.clone());
        self.save()?;
        Ok(extension)
    }

    pub fn install_zip_path(
        &mut self,
        archive: &Path,
    ) -> Result<InstalledExtension, RegistryError> {
        self.install_archive(archive, InstallSource::Zip)
    }

    pub fn install_store_zip_path(
        &mut self,
        archive: &Path,
        index: &str,
    ) -> Result<InstalledExtension, RegistryError> {
        self.install_archive(
            archive,
            InstallSource::Store {
                index: index.to_string(),
            },
        )
    }

    fn install_archive(
        &mut self,
        archive: &Path,
        source: InstallSource,
    ) -> Result<InstalledExtension, RegistryError> {
        let (staging, manifest) = self.unpack_archive(archive)?;
        if self.get(&manifest.id).is_some() {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(RegistryError::AlreadyInstalled(manifest.id));
        }
        let target = match self.place_staging(&staging, &manifest.id) {
            Ok(target) => target,
            Err(error) => {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(error);
            }
        };
        let extension = InstalledExtension {
            manifest,
            root: target,
            source,
            enabled: false,
            grants: Vec::new(),
            policy: CapabilityPolicy::default(),
            installed_at: now_millis(),
            settings: serde_json::Value::Null,
        };
        self.extensions.push(extension.clone());
        self.save()?;
        Ok(extension)
    }

    /// Replaces an installed archive or store package with a signed update.
    /// Existing grants are kept only when the new manifest asks for no new
    /// capabilities; otherwise the extension returns to Needs approval.
    pub fn update_store_zip_path(
        &mut self,
        id: &str,
        archive: &Path,
        index: &str,
    ) -> Result<InstalledExtension, RegistryError> {
        let position = self
            .extensions
            .iter()
            .position(|extension| extension.manifest.id == id)
            .ok_or_else(|| RegistryError::NotFound(id.to_string()))?;
        match &self.extensions[position].source {
            InstallSource::Store { .. } | InstallSource::Zip => {}
            InstallSource::Path { .. } => {
                return Err(RegistryError::Invalid(
                    "folder installs update from their folder".into(),
                ));
            }
            InstallSource::Builtin => {
                return Err(RegistryError::Invalid(
                    "built-in extensions update with RustChamber".into(),
                ));
            }
        }
        let (staging, manifest) = self.unpack_archive(archive)?;
        if manifest.id != id {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(RegistryError::Invalid(format!(
                "the update for {id} declares a different id: {}",
                manifest.id
            )));
        }
        let previous = self.extensions[position].clone();
        let was_enabled = previous.enabled;
        let prior_policy = previous.active_policy();
        let installed_at = previous.installed_at;
        let settings = previous.settings.clone();
        let target_root = previous.root.clone();
        let packages = self.root.join(PACKAGES_DIR);
        if !target_root.starts_with(&packages) {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(RegistryError::Invalid(
                "the installed package is outside the managed folder".into(),
            ));
        }
        let backup = packages.join(format!(".old-{}-{id}", std::process::id()));
        if backup.exists() {
            let _ = std::fs::remove_dir_all(&backup);
        }
        if target_root.exists() {
            std::fs::rename(&target_root, &backup).map_err(|source| RegistryError::Io {
                path: target_root.clone(),
                source,
            })?;
        }
        if let Err(source) = std::fs::rename(&staging, &target_root) {
            if backup.exists() {
                let _ = std::fs::rename(&backup, &target_root);
            }
            let _ = std::fs::remove_dir_all(&staging);
            return Err(RegistryError::Io {
                path: target_root,
                source,
            });
        }
        let requested: Vec<String> = manifest.requested_capabilities();
        let still_requested = |grant: &String| {
            requested
                .iter()
                .any(|capability| grant == capability || grant_covers(grant, capability))
        };
        let mut policy = CapabilityPolicy::new();
        for grant in prior_policy.global_grants {
            if still_requested(&grant) {
                policy.grant_global(grant);
            }
        }
        for (project, grants) in prior_policy.project_grants {
            for grant in grants {
                if still_requested(&grant) {
                    policy.grant_for_project(&project, grant);
                }
            }
        }
        let grants = policy.legacy_grants();
        let extension = InstalledExtension {
            manifest,
            root: target_root,
            source: InstallSource::Store {
                index: index.to_string(),
            },
            enabled: was_enabled,
            grants,
            policy,
            installed_at,
            settings,
        };
        let replacement = extension.clone();
        self.extensions[position] = extension;
        if let Err(error) = self.save() {
            let _ = std::fs::remove_dir_all(&replacement.root);
            if backup.exists() {
                let _ = std::fs::rename(&backup, &replacement.root);
            }
            self.extensions[position] = previous;
            return Err(error);
        }
        if backup.exists() {
            let _ = std::fs::remove_dir_all(&backup);
        }
        Ok(replacement)
    }

    fn unpack_archive(&self, archive: &Path) -> Result<(PathBuf, Manifest), RegistryError> {
        let archive = expand_home(archive);
        let archive = archive.as_path();
        let file = std::fs::File::open(archive).map_err(|source| RegistryError::Io {
            path: archive.to_path_buf(),
            source,
        })?;
        let mut zip = zip::ZipArchive::new(file)?;
        if zip.len() > ZIP_MAX_FILES {
            return Err(RegistryError::TooManyFiles);
        }
        let staging = self
            .root
            .join(PACKAGES_DIR)
            .join(format!(".staging-{}", std::process::id()));
        if staging.exists() {
            let _ = std::fs::remove_dir_all(&staging);
        }
        std::fs::create_dir_all(&staging).map_err(|source| RegistryError::Io {
            path: staging.clone(),
            source,
        })?;
        let mut total = 0u64;
        for index in 0..zip.len() {
            let mut entry = zip.by_index(index)?;
            let Some(relative) = entry.enclosed_name() else {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(RegistryError::UnsafePath);
            };
            if entry.is_dir() {
                continue;
            }
            let target = staging.join(&relative);
            if let Some(parent) = target.parent() {
                std::fs::create_dir_all(parent).map_err(|source| RegistryError::Io {
                    path: parent.to_path_buf(),
                    source,
                })?;
            }
            let mut output =
                std::fs::File::create(&target).map_err(|source| RegistryError::Io {
                    path: target.clone(),
                    source,
                })?;
            let remaining = ZIP_MAX_BYTES.saturating_sub(total);
            let copied = std::io::copy(
                &mut std::io::Read::take(&mut entry, remaining.saturating_add(1)),
                &mut output,
            )
            .map_err(|source| RegistryError::Io {
                path: target,
                source,
            })?;
            if copied > remaining {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(RegistryError::TooLarge);
            }
            total = total.saturating_add(copied);
        }
        let manifest = match Manifest::load(&staging) {
            Ok(manifest) => manifest,
            Err(error) => {
                let _ = std::fs::remove_dir_all(&staging);
                return Err(error.into());
            }
        };
        if let Err(error) = crate::check::check_syntax(&staging, &manifest) {
            let _ = std::fs::remove_dir_all(&staging);
            return Err(RegistryError::Invalid(error));
        }
        Ok((staging, manifest))
    }

    fn place_staging(&self, staging: &Path, id: &str) -> Result<PathBuf, RegistryError> {
        let target = self.root.join(PACKAGES_DIR).join(id);
        if target.exists() {
            let _ = std::fs::remove_dir_all(&target);
        }
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent).map_err(|source| RegistryError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        std::fs::rename(staging, &target).map_err(|source| RegistryError::Io {
            path: target.clone(),
            source,
        })?;
        Ok(target)
    }

    pub fn approve(&mut self, id: &str, grants: Vec<String>) -> Result<(), RegistryError> {
        let requested: BTreeSet<String> = {
            let Some(extension) = self.get(id) else {
                return Err(RegistryError::NotFound(id.into()));
            };
            extension
                .manifest
                .requested_capabilities()
                .into_iter()
                .collect()
        };
        let grants: Vec<String> = grants
            .into_iter()
            .map(|capability| canonical_capability(&capability))
            .filter(|capability| requested.contains(capability))
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if !grants.is_empty() && grants.len() != requested.len() {
            return Err(RegistryError::Invalid(
                "approve the whole permission list or none of it".into(),
            ));
        }
        let Some(extension) = self.get_mut(id) else {
            return Err(RegistryError::NotFound(id.into()));
        };
        // Whole-list approval grants every listed capability globally. Project
        // grants that are still requested stay in place.
        let previous_projects = std::mem::take(&mut extension.policy.project_grants);
        let mut policy = CapabilityPolicy::from_legacy_grants(grants);
        for (project, project_grants) in previous_projects {
            for grant in project_grants {
                if requested
                    .iter()
                    .any(|capability| grant == *capability || grant_covers(&grant, capability))
                {
                    policy.grant_for_project(&project, grant);
                }
            }
        }
        extension.policy = policy;
        extension.normalize_policy();
        extension.enabled = extension.granted_all();
        self.save()
    }

    /// Grant one requested capability for `project` only, or for every project
    /// when `global` is true. Persists the updated policy.
    pub fn approve_capability(
        &mut self,
        id: &str,
        capability: &str,
        project: Option<&str>,
        global: bool,
    ) -> Result<(), RegistryError> {
        let capability = canonical_capability(capability);
        let capability = capability.as_str();
        let Some(extension) = self.get(id) else {
            return Err(RegistryError::NotFound(id.into()));
        };
        let requested = extension.manifest.requested_capabilities();
        let known = requested
            .iter()
            .any(|candidate| candidate == capability || grant_covers(capability, candidate));
        if !known {
            return Err(RegistryError::Invalid(format!(
                "\"{capability}\" is not requested by extension {id}"
            )));
        }
        let project = project.map(str::trim).filter(|project| !project.is_empty());
        if !global && project.is_none() {
            return Err(RegistryError::Invalid(
                "a project is required for a project-scoped grant".into(),
            ));
        }
        let Some(extension) = self.get_mut(id) else {
            return Err(RegistryError::NotFound(id.into()));
        };
        let was_granted = extension.granted_all();
        if global {
            extension.policy.grant_global(capability);
        } else if let Some(project) = project {
            extension.policy.grant_for_project(project, capability);
        }
        extension.normalize_policy();
        if !was_granted && extension.granted_all() {
            extension.enabled = true;
        }
        self.save()
    }

    /// Revoke one global (`project == None`) or project-scoped grant.
    pub fn revoke_capability(
        &mut self,
        id: &str,
        capability: &str,
        project: Option<&str>,
    ) -> Result<(), RegistryError> {
        let capability = canonical_capability(capability);
        let Some(extension) = self.get_mut(id) else {
            return Err(RegistryError::NotFound(id.into()));
        };
        let removed = match project.map(str::trim).filter(|project| !project.is_empty()) {
            Some(project) => extension.policy.revoke_for_project(project, &capability),
            None => extension.policy.revoke_global(&capability),
        };
        if !removed {
            let scope = project.unwrap_or("all projects");
            return Err(RegistryError::Invalid(format!(
                "\"{capability}\" is not granted for {scope}"
            )));
        }
        extension.normalize_policy();
        if !extension.granted_all() {
            extension.enabled = false;
        }
        self.save()
    }

    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> Result<(), RegistryError> {
        let Some(extension) = self.get_mut(id) else {
            return Err(RegistryError::NotFound(id.into()));
        };
        if enabled && !extension.granted_all() {
            return Err(RegistryError::Invalid(
                "the extension needs its permissions approved first".into(),
            ));
        }
        extension.enabled = enabled;
        self.save()
    }

    pub fn remove(&mut self, id: &str) -> Result<(), RegistryError> {
        let position = self
            .extensions
            .iter()
            .position(|extension| extension.manifest.id == id)
            .ok_or_else(|| RegistryError::NotFound(id.into()))?;
        let extension = self.extensions.remove(position);
        if extension.source.is_managed() && extension.root.starts_with(self.root.join(PACKAGES_DIR))
        {
            let _ = std::fs::remove_dir_all(&extension.root);
        }
        let storage = extension.storage_path(&self.root);
        let _ = std::fs::remove_file(storage);
        self.save()
    }

    pub fn reload(&mut self, id: &str) -> Result<(), RegistryError> {
        let Some(position) = self
            .extensions
            .iter()
            .position(|extension| extension.manifest.id == id)
        else {
            return Err(RegistryError::NotFound(id.into()));
        };
        let root = self.extensions[position].root.clone();
        let manifest = Manifest::load(&root)?;
        if manifest.id != id {
            return Err(RegistryError::Invalid(format!(
                "the package now declares a different id: {}",
                manifest.id
            )));
        }
        self.extensions[position].manifest = manifest;
        self.save()
    }

    pub fn storage(&self, id: &str) -> Result<ExtensionStorage, RegistryError> {
        let Some(extension) = self.get(id) else {
            return Err(RegistryError::NotFound(id.into()));
        };
        Ok(ExtensionStorage::load(&extension.storage_path(&self.root))?)
    }

    pub fn save_storage(&self, id: &str, storage: &ExtensionStorage) -> Result<(), RegistryError> {
        let Some(extension) = self.get(id) else {
            return Err(RegistryError::NotFound(id.into()));
        };
        storage.save(&extension.storage_path(&self.root))?;
        Ok(())
    }

    pub fn active(&self) -> impl Iterator<Item = &InstalledExtension> {
        self.extensions
            .iter()
            .filter(|extension| extension.is_active())
    }
}

pub fn default_root() -> PathBuf {
    directories::BaseDirs::new()
        .map(|base| base.config_dir().join("rustchamber"))
        .unwrap_or_else(|| PathBuf::from("."))
        .join("extensions")
}

pub fn expand_home(path: &Path) -> PathBuf {
    let Some(text) = path.to_str() else {
        return path.to_path_buf();
    };
    let Some(rest) = text.strip_prefix('~') else {
        return path.to_path_buf();
    };
    if !(rest.is_empty() || rest.starts_with('/')) {
        return path.to_path_buf();
    }
    let Some(home) = directories::BaseDirs::new().map(|base| base.home_dir().to_path_buf()) else {
        return path.to_path_buf();
    };
    if rest.is_empty() {
        home
    } else {
        home.join(rest.trim_start_matches('/'))
    }
}

fn canonicalize_policy(policy: &mut CapabilityPolicy) {
    let global_grants = std::mem::take(&mut policy.global_grants);
    policy.global_grants = global_grants
        .into_iter()
        .map(|grant| canonical_capability(&grant))
        .collect();
    let project_grants = std::mem::take(&mut policy.project_grants);
    for (project, grants) in project_grants {
        let normalized: BTreeSet<String> = grants
            .into_iter()
            .map(|grant| canonical_capability(&grant))
            .collect();
        if !normalized.is_empty() {
            policy.project_grants.insert(project, normalized);
        }
    }
}

fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn package(dir: &Path, id: &str, capabilities: &[&str]) -> PathBuf {
        let root = dir.join(id);
        std::fs::create_dir_all(&root).unwrap();
        let manifest = serde_json::json!({
            "id": id,
            "name": id,
            "version": "1.0.0",
            "capabilities": capabilities,
            "runtime": { "entry": "main.lua" },
            "contributes": { "statusSection": { "title": "Demo", "method": "status" } }
        });
        std::fs::write(root.join("rchamber.json"), manifest.to_string()).unwrap();
        std::fs::write(root.join("main.lua"), "function status() return {} end").unwrap();
        root
    }

    #[test]
    fn installs_and_requires_approval() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("registry");
        let source = package(dir.path(), "demo", &["storage"]);
        let mut registry = Registry::load(&root);
        let extension = registry.install_path(&source).unwrap();
        assert!(extension.needs_approval());
        assert!(!extension.is_active());
        registry.approve("demo", vec!["storage".into()]).unwrap();
        assert!(registry.get("demo").unwrap().is_active());
        assert!(registry.get("demo").unwrap().capability("storage"));
    }

    #[test]
    fn refuses_partial_approval() {
        let dir = tempfile::tempdir().unwrap();
        let source = package(dir.path(), "demo", &["storage", "prompt"]);
        let mut registry = Registry::load(dir.path().join("registry"));
        registry.install_path(&source).unwrap();
        assert!(registry.approve("demo", vec!["storage".into()]).is_err());
        registry
            .approve("demo", vec!["storage".into(), "prompt".into()])
            .unwrap();
    }

    #[test]
    fn persists_across_loads() {
        let dir = tempfile::tempdir().unwrap();
        let source = package(dir.path(), "demo", &[]);
        let root = dir.path().join("registry");
        let mut registry = Registry::load(&root);
        registry.install_path(&source).unwrap();
        registry.approve("demo", Vec::new()).unwrap();
        let reloaded = Registry::load(&root);
        assert!(reloaded.get("demo").unwrap().enabled);
    }

    #[test]
    fn a_missing_folder_stays_listed_for_removal() {
        let dir = tempfile::tempdir().unwrap();
        let source = package(dir.path(), "demo", &[]);
        let root = dir.path().join("registry");
        let mut registry = Registry::load(&root);
        registry.install_path(&source).unwrap();
        std::fs::remove_dir_all(&source).unwrap();
        let reloaded = Registry::load(&root);
        assert!(reloaded.get("demo").is_some());
    }

    #[test]
    fn installs_a_zip_and_removes_its_copy() {
        let dir = tempfile::tempdir().unwrap();
        let source = package(dir.path(), "zipped", &[]);
        let archive = dir.path().join("zipped.zip");
        let file = std::fs::File::create(&archive).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("rchamber.json", options).unwrap();
        std::io::Write::write_all(
            &mut zip,
            std::fs::read(source.join("rchamber.json"))
                .unwrap()
                .as_slice(),
        )
        .unwrap();
        zip.start_file("main.lua", options).unwrap();
        std::io::Write::write_all(&mut zip, b"function status() return {} end").unwrap();
        zip.finish().unwrap();
        let root = dir.path().join("registry");
        let mut registry = Registry::load(&root);
        let installed = registry.install_zip_path(&archive).unwrap();
        assert!(installed.root.starts_with(root.join(PACKAGES_DIR)));
        registry.approve("zipped", Vec::new()).unwrap();
        registry.remove("zipped").unwrap();
        assert!(registry.get("zipped").is_none());
        assert!(!installed.root.exists());
    }

    fn archive(
        dir: &Path,
        name: &str,
        id: &str,
        version: &str,
        capabilities: &[&str],
        body: &str,
    ) -> PathBuf {
        let path = dir.join(format!("{name}.zip"));
        let file = std::fs::File::create(&path).unwrap();
        let mut zip = zip::ZipWriter::new(file);
        let options = zip::write::SimpleFileOptions::default();
        let manifest = serde_json::json!({
            "id": id,
            "name": id,
            "version": version,
            "capabilities": capabilities,
            "contributes": { "statusSection": { "title": "Demo", "method": "status" } }
        });
        zip.start_file("rchamber.json", options).unwrap();
        std::io::Write::write_all(&mut zip, manifest.to_string().as_bytes()).unwrap();
        zip.start_file("main.lua", options).unwrap();
        std::io::Write::write_all(&mut zip, body.as_bytes()).unwrap();
        zip.finish().unwrap();
        path
    }

    #[test]
    fn updates_a_store_package_and_keeps_grants_without_new_capabilities() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("registry");
        let first = archive(
            dir.path(),
            "first",
            "demo",
            "1.0.0",
            &["storage"],
            "function status() return {} end",
        );
        let second = archive(
            dir.path(),
            "second",
            "demo",
            "1.1.0",
            &["storage"],
            "function status() return { { kind = \"text\", text = \"v2\" } } end",
        );
        let mut registry = Registry::load(&root);
        registry
            .install_store_zip_path(&first, "https://store.test/extensions/index.json")
            .unwrap();
        registry.approve("demo", vec!["storage".into()]).unwrap();
        let updated = registry
            .update_store_zip_path("demo", &second, "https://store.test/extensions/index.json")
            .unwrap();
        assert_eq!(updated.manifest.version, "1.1.0");
        assert!(updated.enabled);
        assert!(updated.is_active());
        assert!(matches!(updated.source, InstallSource::Store { .. }));
        assert!(
            std::fs::read_to_string(updated.root.join("main.lua"))
                .unwrap()
                .contains("v2")
        );
    }

    #[test]
    fn updates_that_add_capabilities_require_approval_again() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("registry");
        let first = archive(
            dir.path(),
            "first",
            "demo",
            "1.0.0",
            &["storage"],
            "function status() return {} end",
        );
        let second = archive(
            dir.path(),
            "second",
            "demo",
            "2.0.0",
            &["storage", "prompt"],
            "function status() return {} end",
        );
        let mut registry = Registry::load(&root);
        registry
            .install_store_zip_path(&first, "https://store.test")
            .unwrap();
        registry.approve("demo", vec!["storage".into()]).unwrap();
        let updated = registry
            .update_store_zip_path("demo", &second, "https://store.test")
            .unwrap();
        assert!(updated.needs_approval());
        assert!(!updated.is_active());
        registry
            .approve("demo", vec!["storage".into(), "prompt".into()])
            .unwrap();
        assert!(registry.get("demo").unwrap().is_active());
    }

    #[test]
    fn a_store_update_must_keep_the_same_id() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("registry");
        let first = archive(
            dir.path(),
            "first",
            "demo",
            "1.0.0",
            &[],
            "function status() return {} end",
        );
        let second = archive(
            dir.path(),
            "second",
            "other",
            "1.0.0",
            &[],
            "function status() return {} end",
        );
        let mut registry = Registry::load(&root);
        registry
            .install_store_zip_path(&first, "https://store.test")
            .unwrap();
        assert!(
            registry
                .update_store_zip_path("demo", &second, "https://store.test")
                .is_err()
        );
        assert_eq!(registry.get("demo").unwrap().manifest.version, "1.0.0");
    }

    #[test]
    fn folder_installs_are_never_overwritten_by_store_updates() {
        let dir = tempfile::tempdir().unwrap();
        let source = package(dir.path(), "demo", &[]);
        let update = archive(
            dir.path(),
            "update",
            "demo",
            "2.0.0",
            &[],
            "function status() return {} end",
        );
        let mut registry = Registry::load(dir.path().join("registry"));
        registry.install_path(&source).unwrap();
        assert!(
            registry
                .update_store_zip_path("demo", &update, "https://store.test")
                .is_err()
        );
    }

    #[test]
    fn legacy_grants_migrate_into_global_policy_on_load() {
        let dir = tempfile::tempdir().unwrap();
        let source = package(dir.path(), "demo", &["storage", "prompt"]);
        let root = dir.path().join("registry");
        let mut registry = Registry::load(&root);
        let extension = registry.install_path(&source).unwrap();
        // Rewrite the saved registry in the old shape: no policy, flat grants.
        let mut value = serde_json::to_value(&extension).unwrap();
        let object = value.as_object_mut().unwrap();
        object.remove("policy");
        object.insert("enabled".into(), serde_json::json!(true));
        object.insert("grants".into(), serde_json::json!(["storage", "prompt"]));
        std::fs::write(
            root.join(REGISTRY_FILE),
            serde_json::to_string(&serde_json::json!({ "extensions": [value] })).unwrap(),
        )
        .unwrap();

        let mut loaded = Registry::load(&root);
        let migrated = loaded.get("demo").unwrap();
        assert!(migrated.is_active());
        assert_eq!(migrated.legacy_grants(), vec!["prompt", "storage"]);
        assert_eq!(migrated.grants, vec!["prompt", "storage"]);
        assert_eq!(migrated.policy.global_grants.len(), 2);
        assert!(migrated.policy.project_grants.is_empty());
        assert!(migrated.capability("storage"));
        assert!(migrated.capability_in("prompt", None));
        assert_eq!(migrated.worker_grants(), vec!["prompt", "storage"]);

        // A fresh full approval still works on the migrated extension.
        loaded
            .approve("demo", vec!["storage".into(), "prompt".into()])
            .unwrap();
        assert!(loaded.get("demo").unwrap().is_active());
    }

    #[test]
    fn project_grants_cover_only_that_project_and_persist() {
        let dir = tempfile::tempdir().unwrap();
        let source = package(dir.path(), "demo", &["storage", "exec"]);
        let root = dir.path().join("registry");
        let mut registry = Registry::load(&root);
        registry.install_path(&source).unwrap();
        registry
            .approve("demo", vec!["storage".into(), "exec".into()])
            .unwrap();
        assert!(registry.get("demo").unwrap().capability_in("exec", None));

        registry.revoke_capability("demo", "exec", None).unwrap();
        let after_revoke = registry.get("demo").unwrap();
        assert!(
            !after_revoke.enabled,
            "losing coverage disables the extension"
        );
        assert!(!after_revoke.capability_in("exec", None));

        registry
            .approve_capability("demo", "exec", Some("dir:/work/alpha"), false)
            .unwrap();
        let scoped = registry.get("demo").unwrap();
        assert!(
            scoped.enabled,
            "all requested capabilities are covered again"
        );
        assert!(scoped.capability_in("exec", Some("dir:/work/alpha")));
        assert!(!scoped.capability_in("exec", Some("dir:/work/beta")));
        assert!(!scoped.capability_in("exec", None));
        assert!(!scoped.capability("exec"), "legacy check only sees globals");
        assert!(scoped.capability("storage"));
        assert_eq!(scoped.legacy_grants(), vec!["storage"]);
        assert_eq!(scoped.grants, vec!["storage"]);
        assert_eq!(scoped.worker_grants(), vec!["exec", "storage"]);
        assert_eq!(
            scoped.policy.decide("exec", Some("dir:/work/alpha")),
            rchamber_trust::CapabilityDecision::AllowedProject
        );
        assert_eq!(
            scoped.policy.decide("exec", Some("dir:/work/beta")),
            rchamber_trust::CapabilityDecision::NeedsRequest
        );

        let reloaded = Registry::load(&root);
        let persisted = reloaded.get("demo").unwrap();
        assert!(persisted.capability_in("exec", Some("dir:/work/alpha")));
        assert!(!persisted.capability_in("exec", Some("dir:/work/beta")));
        assert_eq!(persisted.legacy_grants(), vec!["storage"]);

        // Revoking the only covering grant disables the extension again.
        registry
            .revoke_capability("demo", "exec", Some("dir:/work/alpha"))
            .unwrap();
        let revoked = registry.get("demo").unwrap();
        assert!(!revoked.enabled);
        assert!(!revoked.capability_in("exec", Some("dir:/work/alpha")));
    }

    #[test]
    fn approving_a_global_capability_prefers_globals_and_resyncs_legacy_grants() {
        let dir = tempfile::tempdir().unwrap();
        let source = package(dir.path(), "demo", &["storage", "exec"]);
        let root = dir.path().join("registry");
        let mut registry = Registry::load(&root);
        registry.install_path(&source).unwrap();
        registry
            .approve_capability("demo", "storage", None, true)
            .unwrap();
        assert!(!registry.get("demo").unwrap().enabled);
        assert!(registry.get("demo").unwrap().needs_approval());

        registry
            .approve_capability("demo", "exec", Some("dir:/work/alpha"), false)
            .unwrap();
        let extension = registry.get("demo").unwrap();
        assert!(extension.enabled);
        assert_eq!(extension.grants, vec!["storage"]);

        // Whole-list approval keeps the project grant and makes exec global too.
        registry
            .approve("demo", vec!["storage".into(), "exec".into()])
            .unwrap();
        let extension = registry.get("demo").unwrap();
        assert_eq!(extension.grants, vec!["exec", "storage"]);
        assert!(
            extension
                .policy
                .project_grants
                .contains_key("dir:/work/alpha")
        );
        assert!(extension.capability_in("exec", Some("dir:/work/beta")));

        // Project-only approval needs a project; unrequested capabilities fail.
        assert!(
            registry
                .approve_capability("demo", "prompt", Some("dir:/work/alpha"), false)
                .is_err()
        );
        assert!(
            registry
                .approve_capability("demo", "exec", Some("  "), false)
                .is_err()
        );
        assert!(registry.revoke_capability("demo", "files", None).is_err());
    }

    #[test]
    fn disabled_extensions_never_report_capabilities() {
        let dir = tempfile::tempdir().unwrap();
        let source = package(dir.path(), "demo", &["storage"]);
        let mut registry = Registry::load(dir.path().join("registry"));
        registry.install_path(&source).unwrap();
        registry.approve("demo", vec!["storage".into()]).unwrap();
        registry.set_enabled("demo", false).unwrap();
        let extension = registry.get("demo").unwrap();
        assert!(!extension.capability("storage"));
        assert!(!extension.capability_in("storage", None));
    }

    #[test]
    fn network_grants_are_canonical_and_never_carry_to_another_origin_or_port() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("registry");
        let package_dir = dir.path().join("net");
        std::fs::create_dir_all(&package_dir).unwrap();
        std::fs::write(
            package_dir.join("rchamber.json"),
            serde_json::json!({
                "id": "net",
                "name": "Net",
                "version": "1.0.0",
                "capabilities": ["network:HTTPS://API.Example.COM:443/"],
                "contributes": { "statusSection": { "title": "Net" } }
            })
            .to_string(),
        )
        .unwrap();
        std::fs::write(
            package_dir.join("main.lua"),
            "function status() return {} end",
        )
        .unwrap();
        let mut registry = Registry::load(&root);
        registry.install_path(&package_dir).unwrap();
        assert_eq!(
            registry
                .get("net")
                .unwrap()
                .manifest
                .requested_capabilities(),
            vec!["network:https://api.example.com".to_string()]
        );
        registry
            .approve("net", vec!["network:https://api.example.com".into()])
            .unwrap();
        assert!(registry.get("net").unwrap().is_active());
        assert!(
            registry
                .get("net")
                .unwrap()
                .capability_in("network:https://api.example.com", None)
        );
        assert!(
            !registry
                .get("net")
                .unwrap()
                .capability_in("network:https://api.example.com:8443", None)
        );

        // Whole-list approval also canonicalizes a differently-cased grant.
        registry
            .approve("net", vec!["network:HTTPS://API.EXAMPLE.COM:443/".into()])
            .unwrap();
        assert_eq!(
            registry.get("net").unwrap().legacy_grants(),
            vec!["network:https://api.example.com".to_string()]
        );

        // A store update that only changes the port is a different capability.
        let first = archive(
            dir.path(),
            "net-first",
            "net-update",
            "1.0.0",
            &["network:https://api.example.com"],
            "function status() return {} end",
        );
        let second = archive(
            dir.path(),
            "net-second",
            "net-update",
            "1.1.0",
            &["network:https://api.example.com:8443"],
            "function status() return {} end",
        );
        let update_root = dir.path().join("store-registry");
        let mut store = Registry::load(&update_root);
        store
            .install_store_zip_path(&first, "https://store.test")
            .unwrap();
        store
            .approve("net-update", vec!["network:https://api.example.com".into()])
            .unwrap();
        let updated = store
            .update_store_zip_path("net-update", &second, "https://store.test")
            .unwrap();
        assert!(
            updated.needs_approval(),
            "old port grant must not carry over"
        );
        assert!(updated.policy.global_grants.is_empty());
        assert!(updated.legacy_grants().is_empty());
        assert!(
            store
                .approve_capability("net-update", "network:https://api.example.com", None, true)
                .is_err(),
            "the old origin is no longer requested"
        );
        store
            .approve_capability(
                "net-update",
                "network:https://api.example.com:8443",
                None,
                true,
            )
            .unwrap();
        assert!(store.get("net-update").unwrap().is_active());
    }

    #[test]
    fn expands_a_home_prefixed_path() {
        let home = directories::BaseDirs::new()
            .expect("a home directory")
            .home_dir()
            .to_path_buf();
        assert_eq!(
            expand_home(Path::new("~/extensions/lab")),
            home.join("extensions/lab")
        );
        assert_eq!(expand_home(Path::new("~")), home);
        assert_eq!(
            expand_home(Path::new("relative/lab")),
            PathBuf::from("relative/lab")
        );
        assert_eq!(
            expand_home(Path::new("~someone/lab")),
            PathBuf::from("~someone/lab")
        );
    }
}

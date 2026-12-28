use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub const WORKSPACE_VERSION: u32 = 5;

/// Shared key format for reviewed files: one set per workspace root and scope
/// fingerprint, so switching scope or workspace starts from an empty set and
/// the same key can be reused by future walkthrough progress.
pub fn reviewed_key(workspace: &str, scope_fingerprint: &str) -> String {
    format!("v1:{}:{workspace}:{scope_fingerprint}", workspace.len())
}

fn default_version() -> u32 {
    WORKSPACE_VERSION
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum ProjectSort {
    #[default]
    Manual,
    Recent,
    Name,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub enum SessionGrouping {
    #[default]
    Project,
    Time,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct DisplayPrefs {
    pub grouping: SessionGrouping,
    pub project_sort: ProjectSort,
    pub detailed_rows: bool,
    pub show_projects: bool,
    pub show_chats: bool,
    pub show_in_progress: bool,
}

impl Default for DisplayPrefs {
    fn default() -> Self {
        Self {
            grouping: SessionGrouping::Project,
            project_sort: ProjectSort::Manual,
            detailed_rows: false,
            show_projects: true,
            show_chats: true,
            show_in_progress: true,
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ProjectEntry {
    pub id: String,
    pub canonical: String,
    pub name: String,
    pub name_override: Option<String>,
    pub color: Option<String>,
    pub hidden: bool,
    pub added_at: f64,
    /// Saved server the project lives on. `None` means the local server.
    #[serde(default)]
    pub server: Option<String>,
}

impl ProjectEntry {
    pub fn display_name(&self) -> &str {
        self.name_override.as_deref().unwrap_or(&self.name)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SessionFolder {
    pub id: String,
    pub project_id: String,
    pub name: String,
    pub collapsed: bool,
}

/// A user-named list of pinned sessions shown above projects in the sidebar.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct PinnedList {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub session_ids: Vec<String>,
}

/// A Git worktree created through RustChamber and shown under its project.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct WorktreeRecord {
    pub id: String,
    pub project_id: String,
    /// Repository root the checkout belongs to.
    pub repo: String,
    pub name: String,
    pub path: String,
    pub branch: String,
    #[serde(default)]
    pub base: Option<String>,
    /// True when RustChamber created `branch`; false when checking out an
    /// existing branch.
    #[serde(default)]
    pub created_branch: bool,
    pub created_at: f64,
}

/// An archived worktree. The checkout folder was removed but the branch and
/// saved commit let the user restore it later.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct ArchivedWorktree {
    pub id: String,
    pub project_id: String,
    pub repo: String,
    pub name: String,
    pub path: String,
    pub branch: String,
    #[serde(default)]
    pub head_sha: Option<String>,
    #[serde(default)]
    pub session_ids: Vec<String>,
    pub archived_at: f64,
    /// True when uncommitted changes were discarded with explicit confirmation.
    #[serde(default)]
    pub discarded_changes: bool,
}

/// Per-project setup and teardown commands run in a terminal tab when a
/// worktree is created or archived.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectCommands {
    #[serde(default)]
    pub setup: Vec<String>,
    #[serde(default)]
    pub teardown: Vec<String>,
}

impl ProjectCommands {
    pub fn is_empty(&self) -> bool {
        self.setup.is_empty() && self.teardown.is_empty()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct WorkspaceStore {
    #[serde(default = "default_version")]
    pub version: u32,
    #[serde(default)]
    pub projects: Vec<ProjectEntry>,
    #[serde(default)]
    pub folders: Vec<SessionFolder>,
    #[serde(default)]
    pub folder_sessions: HashMap<String, Vec<String>>,
    #[serde(default)]
    pub order: Vec<String>,
    #[serde(default)]
    pub active_project_id: Option<String>,
    #[serde(default)]
    pub new_session_drafts: HashMap<String, String>,
    #[serde(default)]
    pub collapsed_projects: HashSet<String>,
    #[serde(default)]
    pub collapsed_sections: HashSet<String>,
    #[serde(default)]
    pub hidden_sections: Vec<String>,
    #[serde(default)]
    pub display: DisplayPrefs,
    /// Sessions explicitly marked unread by the user. Cleared when a session
    /// is opened or marked read, and persisted across restarts.
    #[serde(default)]
    pub unread_sessions: HashSet<String>,
    /// Pinned session lists in display order.
    #[serde(default)]
    pub pinned_lists: Vec<PinnedList>,
    /// Reviewed file paths keyed by [`reviewed_key`], stored sorted for
    /// deterministic files on disk.
    #[serde(default)]
    pub reviewed_files: std::collections::BTreeMap<String, Vec<String>>,
    /// Git identity profile id assigned to each repository root path.
    #[serde(default)]
    pub git_identities: std::collections::BTreeMap<String, String>,
    /// Registered worktrees in creation order.
    #[serde(default)]
    pub worktrees: Vec<WorktreeRecord>,
    /// Archived worktrees that can be restored from their branch or commit.
    #[serde(default)]
    pub archived_worktrees: Vec<ArchivedWorktree>,
    /// Per-project setup/teardown commands keyed by project id.
    #[serde(default)]
    pub project_commands: HashMap<String, ProjectCommands>,
}

impl Default for WorkspaceStore {
    fn default() -> Self {
        Self {
            version: WORKSPACE_VERSION,
            projects: Vec::new(),
            folders: Vec::new(),
            folder_sessions: HashMap::new(),
            order: Vec::new(),
            active_project_id: None,
            new_session_drafts: HashMap::new(),
            collapsed_projects: HashSet::new(),
            collapsed_sections: HashSet::new(),
            hidden_sections: Vec::new(),
            display: DisplayPrefs::default(),
            unread_sessions: HashSet::new(),
            pinned_lists: Vec::new(),
            reviewed_files: std::collections::BTreeMap::new(),
            git_identities: std::collections::BTreeMap::new(),
            worktrees: Vec::new(),
            archived_worktrees: Vec::new(),
            project_commands: HashMap::new(),
        }
    }
}

impl WorkspaceStore {
    /// Returns the assigned Git identity profile id for a repository root.
    pub fn git_identity_for(&self, root: &str) -> Option<&str> {
        self.git_identities.get(root).map(String::as_str)
    }

    pub fn set_git_identity(&mut self, root: &str, profile_id: Option<&str>) {
        match profile_id.filter(|value| !value.trim().is_empty()) {
            Some(id) => {
                self.git_identities.insert(root.to_string(), id.to_string());
            }
            None => {
                self.git_identities.remove(root);
            }
        }
    }

    fn config_dir() -> Option<PathBuf> {
        if let Some(dir) = std::env::var_os("RCHAMBER_CONFIG_DIR").filter(|value| !value.is_empty())
        {
            return Some(PathBuf::from(dir));
        }
        let base = directories::BaseDirs::new()?;
        Some(base.config_dir().join("rustchamber"))
    }

    pub fn path() -> Option<PathBuf> {
        Some(Self::config_dir()?.join("workspace.json"))
    }

    pub fn chats_directory() -> Option<PathBuf> {
        let path = Self::config_dir()?.join("chats");
        std::fs::create_dir_all(&path).ok()?;
        Some(path)
    }

    pub fn load() -> Self {
        let Some(path) = Self::path() else {
            return Self::default();
        };
        Self::load_path(&path)
    }

    /// Loads the workspace from an explicit path.
    ///
    /// Mirrors [`Self::load`]: a missing file yields defaults, a corrupt file is
    /// moved aside, and a future-version file is copied aside before defaults load.
    pub fn load_from(path: &Path) -> Self {
        Self::load_path(path)
    }

    /// Loads with an explicit vault mode and secret store (tests and embedders).
    pub fn load_from_with_vault(
        path: &Path,
        vault_enabled: bool,
        store: &dyn rchamber_trust::SecretStore,
    ) -> Self {
        Self::load_path_with(path, vault_enabled, store)
    }

    fn load_path(path: &Path) -> Self {
        if crate::vault::enabled() {
            return Self::load_path_with(path, true, crate::vault::keychain_store());
        }
        // Vault off: plaintext load unless the file on disk is a sealed envelope
        // (vault was turned off without a rewrite); never treat sealed bytes as
        // corrupt plaintext.
        match std::fs::read(path) {
            Ok(bytes) if crate::vault::looks_like_envelope(&bytes) => {
                Self::load_path_with(path, false, crate::vault::keychain_store())
            }
            _ => Self::load_plain_path(path),
        }
    }

    fn load_path_with(
        path: &Path,
        vault_enabled: bool,
        store: &dyn rchamber_trust::SecretStore,
    ) -> Self {
        let bytes = match crate::vault::load_state_with_validator(
            path,
            &crate::vault::workspace_aad(),
            vault_enabled,
            store,
            |bytes| serde_json::from_slice::<WorkspaceStore>(bytes).is_ok(),
        ) {
            crate::vault::LoadedState::Missing | crate::vault::LoadedState::Failed => {
                return Self::default();
            }
            crate::vault::LoadedState::Bytes(bytes) => bytes,
        };
        match String::from_utf8(bytes) {
            Ok(text) => Self::parse_text(path, &text),
            Err(_) => {
                Self::quarantine_corrupt_plaintext(path, "workspace.json was not valid UTF-8");
                Self::default()
            }
        }
    }

    fn load_plain_path(path: &Path) -> Self {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                crate::vault::mark_save_blocked(path, false);
                return Self::default();
            }
            Err(error) => {
                crate::vault::mark_save_blocked(path, true);
                crate::vault::push_notice(format!(
                    "Could not read {}: {error}. Saving is blocked so the unreadable file is not overwritten.",
                    path.display()
                ));
                return Self::default();
            }
        };
        match String::from_utf8(bytes) {
            Ok(text) => Self::parse_text(path, &text),
            Err(_) => {
                Self::quarantine_corrupt_plaintext(path, "workspace.json was not valid UTF-8");
                Self::default()
            }
        }
    }

    /// Move a corrupt plaintext workspace aside; if moving fails, block saving
    /// so the unreadable file is never overwritten by defaults.
    fn quarantine_corrupt_plaintext(path: &Path, reason: &str) {
        let corrupt = corrupt_path(path);
        match std::fs::rename(path, &corrupt) {
            Ok(()) => crate::vault::push_notice(format!(
                "{reason}; preserved it as {} and started with an empty workspace.",
                corrupt.display()
            )),
            Err(error) => {
                crate::vault::mark_save_blocked(path, true);
                crate::vault::push_notice(format!(
                    "{reason} and could not be moved aside ({error}); saving is blocked so the file is not overwritten."
                ));
            }
        }
    }

    fn parse_text(path: &Path, text: &str) -> Self {
        match serde_json::from_str::<Self>(text) {
            Ok(store) => match accept_version(store) {
                Some(store) => store,
                None => {
                    let backup =
                        path.with_file_name(format!("workspace.future-{}.json", now_ms() as u64));
                    let _ = std::fs::copy(path, backup);
                    Self::default()
                }
            },
            Err(_) => {
                Self::quarantine_corrupt_plaintext(path, "workspace.json was not valid JSON");
                Self::default()
            }
        }
    }

    pub fn save(&self) {
        let Some(path) = Self::path() else {
            return;
        };
        self.save_path(&path);
    }

    /// Saves the workspace atomically to an explicit path. Returns `true` when
    /// the file was replaced.
    pub fn save_to(&self, path: &Path) -> bool {
        self.save_path(path)
    }

    /// Saves with an explicit vault mode and secret store (tests and embedders).
    pub fn save_to_with_vault(
        &self,
        path: &Path,
        vault_enabled: bool,
        store: &dyn rchamber_trust::SecretStore,
    ) -> bool {
        self.save_path_with(path, vault_enabled, store)
    }

    fn save_path(&self, path: &Path) -> bool {
        if crate::vault::save_blocked(path) {
            crate::vault::push_notice(crate::vault::blocked_save_notice(path));
            return false;
        }
        if crate::vault::enabled() {
            return self.save_path_with(path, true, crate::vault::keychain_store());
        }
        if crate::vault::file_is_envelope(path)
            && crate::vault::must_preserve_sealed_file(path, false, crate::vault::keychain_store())
        {
            crate::vault::push_notice(
                "Could not save workspace.json: the OS keychain is unavailable and the existing file is sealed. The sealed file was left untouched.",
            );
            return false;
        }
        self.save_plain_path(path)
    }

    fn save_path_with(
        &self,
        path: &Path,
        vault_enabled: bool,
        store: &dyn rchamber_trust::SecretStore,
    ) -> bool {
        if crate::vault::save_blocked(path) {
            crate::vault::push_notice(crate::vault::blocked_save_notice(path));
            return false;
        }
        let Ok(text) = serde_json::to_string_pretty(self) else {
            return false;
        };
        if crate::vault::try_save_sealed(
            path,
            &crate::vault::workspace_aad(),
            text.as_bytes(),
            vault_enabled,
            store,
        ) {
            return true;
        }
        if crate::vault::must_preserve_sealed_file(path, vault_enabled, store) {
            crate::vault::push_notice(format!(
                "Could not save {}: the OS keychain is unavailable and the existing file is sealed. The sealed file was left untouched.",
                path.file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("workspace file")
            ));
            return false;
        }
        self.write_plain_text(path, &text)
    }

    fn save_plain_path(&self, path: &Path) -> bool {
        let Ok(text) = serde_json::to_string_pretty(self) else {
            return false;
        };
        self.write_plain_text(path, &text)
    }

    fn write_plain_text(&self, path: &Path, text: &str) -> bool {
        static SAVE: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _guard = SAVE.lock().unwrap_or_else(|error| error.into_inner());
        let Some(parent) = path.parent() else {
            return false;
        };
        if std::fs::create_dir_all(parent).is_err() {
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(parent, std::fs::Permissions::from_mode(0o700));
        }
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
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
        if write.is_err() {
            let _ = std::fs::remove_file(&tmp);
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        if std::fs::rename(&tmp, path).is_err() {
            let _ = std::fs::remove_file(&tmp);
            return false;
        }
        true
    }

    pub fn add_local_project(&mut self, directory: &str, name: Option<&str>) -> String {
        self.add_project_at(directory, name, None)
    }

    pub fn add_remote_project(
        &mut self,
        directory: &str,
        name: Option<&str>,
        server: &str,
    ) -> String {
        self.add_project_at(directory, name, Some(server))
    }

    fn add_project_at(
        &mut self,
        directory: &str,
        name: Option<&str>,
        server: Option<&str>,
    ) -> String {
        let canonical = normalize_path(directory);
        let name = name
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| directory_name(&canonical));
        if let Some(entry) = self.projects.iter_mut().find(|entry| {
            paths_match(&entry.canonical, &canonical)
                && (entry.server.as_deref() == server
                    // Adopt entries saved before projects tracked their server.
                    || (server.is_some() && entry.server.is_none() && !Path::new(&canonical).is_dir()))
        }) {
            if server.is_some() && entry.server.is_none() {
                entry.server = server.map(str::to_string);
            }
            if name != directory_name(&entry.canonical) {
                entry.name_override = Some(name);
            }
            return entry.id.clone();
        }
        let id = match server {
            Some(server) => format!("dir:{server}:{canonical}"),
            None => format!("dir:{canonical}"),
        };
        self.projects.push(ProjectEntry {
            id: id.clone(),
            canonical,
            name,
            name_override: None,
            color: None,
            hidden: false,
            added_at: now_ms(),
            server: server.map(str::to_string),
        });
        self.order.push(id.clone());
        id
    }

    pub fn remove_project(&mut self, id: &str) {
        let folder_ids: Vec<String> = self
            .folders
            .iter()
            .filter(|folder| folder.project_id == id)
            .map(|folder| folder.id.clone())
            .collect();
        for folder_id in folder_ids {
            self.delete_folder(&folder_id);
        }
        self.projects.retain(|project| project.id != id);
        self.order.retain(|project| project != id);
        self.collapsed_projects.remove(id);
        if self.active_project_id.as_deref() == Some(id) {
            self.active_project_id = None;
        }
    }

    pub fn create_folder(&mut self, project_id: &str, name: &str) -> String {
        let stamp = now_ms() as u64;
        let mut seq = 0u64;
        let id = loop {
            let candidate = format!("folder:{stamp}:{seq}");
            if !self.folders.iter().any(|folder| folder.id == candidate)
                && !self.folder_sessions.contains_key(&candidate)
            {
                break candidate;
            }
            seq += 1;
        };
        let name = name.trim();
        self.folders.push(SessionFolder {
            id: id.clone(),
            project_id: project_id.to_string(),
            name: if name.is_empty() {
                "New folder".into()
            } else {
                name.to_string()
            },
            collapsed: false,
        });
        id
    }

    pub fn rename_folder(&mut self, id: &str, name: &str) {
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        if let Some(folder) = self.folders.iter_mut().find(|folder| folder.id == id) {
            folder.name = name.to_string();
        }
    }

    pub fn delete_folder(&mut self, id: &str) {
        self.folders.retain(|folder| folder.id != id);
        self.folder_sessions.remove(id);
    }

    pub fn set_folder_collapsed(&mut self, id: &str, collapsed: bool) {
        if let Some(folder) = self.folders.iter_mut().find(|folder| folder.id == id) {
            folder.collapsed = collapsed;
        }
    }

    pub fn assign_session(&mut self, folder_id: &str, session_id: &str) {
        if !self.folders.iter().any(|folder| folder.id == folder_id) {
            return;
        }
        for (id, sessions) in &mut self.folder_sessions {
            if id != folder_id {
                sessions.retain(|session| session != session_id);
            }
        }
        self.folder_sessions
            .retain(|id, sessions| !sessions.is_empty() || id == folder_id);
        let sessions = self
            .folder_sessions
            .entry(folder_id.to_string())
            .or_default();
        sessions.retain(|session| session != session_id);
        sessions.push(session_id.to_string());
    }

    pub fn unassign_session(&mut self, session_id: &str) {
        for sessions in self.folder_sessions.values_mut() {
            sessions.retain(|session| session != session_id);
        }
        self.folder_sessions
            .retain(|_, sessions| !sessions.is_empty());
    }

    pub fn folder_for_session(&self, session_id: &str) -> Option<&SessionFolder> {
        self.folders.iter().find(|folder| {
            self.folder_sessions
                .get(&folder.id)
                .is_some_and(|sessions| sessions.iter().any(|session| session == session_id))
        })
    }

    pub fn folders_for_project(&self, project_id: &str) -> Vec<&SessionFolder> {
        self.folders
            .iter()
            .filter(|folder| folder.project_id == project_id)
            .collect()
    }

    pub fn sessions_in_folder(&self, folder_id: &str) -> &[String] {
        match self.folder_sessions.get(folder_id) {
            Some(sessions) => sessions,
            None => &[],
        }
    }

    pub fn ordered_projects(&self) -> Vec<&ProjectEntry> {
        let mut projects: Vec<&ProjectEntry> = self
            .projects
            .iter()
            .filter(|project| !project.hidden)
            .collect();
        match self.display.project_sort {
            ProjectSort::Manual => {
                let rank: HashMap<&str, usize> = self
                    .order
                    .iter()
                    .enumerate()
                    .map(|(index, id)| (id.as_str(), index))
                    .collect();
                projects.sort_by(|a, b| {
                    match (
                        rank.get(a.id.as_str()).copied(),
                        rank.get(b.id.as_str()).copied(),
                    ) {
                        (Some(a), Some(b)) => a.cmp(&b),
                        (Some(_), None) => std::cmp::Ordering::Less,
                        (None, Some(_)) => std::cmp::Ordering::Greater,
                        (None, None) => std::cmp::Ordering::Equal,
                    }
                });
            }
            ProjectSort::Recent => projects.sort_by(|a, b| {
                b.added_at
                    .partial_cmp(&a.added_at)
                    .unwrap_or(std::cmp::Ordering::Equal)
            }),
            ProjectSort::Name => projects.sort_by(|a, b| {
                a.display_name()
                    .to_lowercase()
                    .cmp(&b.display_name().to_lowercase())
            }),
        }
        projects
    }

    pub fn is_reviewed(&self, key: &str, path: &str) -> bool {
        self.reviewed_files.get(key).is_some_and(|paths| {
            paths
                .binary_search_by(|probe| probe.as_str().cmp(path))
                .is_ok()
        })
    }

    pub fn reviewed_paths(&self, key: &str) -> &[String] {
        self.reviewed_files
            .get(key)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn set_reviewed(&mut self, key: &str, path: &str, reviewed: bool) {
        let paths = self.reviewed_files.entry(key.to_string()).or_default();
        let existing = paths.binary_search_by(|probe| probe.as_str().cmp(path));
        match (reviewed, existing) {
            (true, Err(index)) => paths.insert(index, path.to_string()),
            (false, Ok(index)) => {
                paths.remove(index);
            }
            _ => return,
        }
        if paths.is_empty() {
            self.reviewed_files.remove(key);
        }
    }

    /// Replaces the reviewed set for `key`, keeping it sorted and removing the
    /// entry when empty.
    pub fn replace_reviewed(&mut self, key: &str, paths: impl IntoIterator<Item = String>) {
        let mut next: Vec<String> = paths.into_iter().collect();
        next.sort();
        next.dedup();
        if next.is_empty() {
            self.reviewed_files.remove(key);
        } else {
            self.reviewed_files.insert(key.to_string(), next);
        }
    }

    /// Drops reviewed paths that are no longer part of the scope, keeping the
    /// persisted sets bounded as files change.
    pub fn retain_reviewed(&mut self, key: &str, present: &HashSet<String>) -> bool {
        let Some(paths) = self.reviewed_files.get_mut(key) else {
            return false;
        };
        let before = paths.len();
        paths.retain(|path| present.contains(path));
        if paths.len() != before {
            if paths.is_empty() {
                self.reviewed_files.remove(key);
            }
            return true;
        }
        false
    }

    pub fn mark_active_project(&mut self, id: &str) {
        self.active_project_id = Some(id.to_string());
    }

    pub fn project_for_directory(&self, directory: &str) -> Option<&ProjectEntry> {
        self.projects
            .iter()
            .find(|project| paths_match(&project.canonical, directory))
    }

    pub fn project_for_session(
        &self,
        session: &rchamber_api::models::Session,
    ) -> Option<&ProjectEntry> {
        if let Some(project) = self
            .projects
            .iter()
            .find(|project| project.id == session.project_id)
        {
            return Some(project);
        }
        let directory = session.directory()?;
        if let Some(project) = self.project_for_directory(directory) {
            return Some(project);
        }
        let project_id = self.project_for_worktree_path(directory)?;
        self.projects
            .iter()
            .find(|project| project.id == project_id)
    }

    // ----- Worktree registry -------------------------------------------------

    pub fn worktrees_for_project(&self, project_id: &str) -> Vec<&WorktreeRecord> {
        self.worktrees
            .iter()
            .filter(|worktree| worktree.project_id == project_id)
            .collect()
    }

    pub fn worktrees_for_repo(&self, repo: &str) -> Vec<&WorktreeRecord> {
        self.worktrees
            .iter()
            .filter(|worktree| paths_match(&worktree.repo, repo))
            .collect()
    }

    pub fn worktree_for_path(&self, path: &str) -> Option<&WorktreeRecord> {
        self.worktrees
            .iter()
            .find(|worktree| paths_match(&worktree.path, path))
    }

    pub fn project_for_worktree_path(&self, path: &str) -> Option<&str> {
        self.worktrees
            .iter()
            .find(|worktree| paths_match(&worktree.path, path))
            .map(|worktree| worktree.project_id.as_str())
    }

    /// Adds or replaces a worktree registry record, returning its id.
    pub fn register_worktree(&mut self, mut record: WorktreeRecord) -> String {
        if record.id.trim().is_empty() {
            let stamp = now_ms() as u64;
            let mut seq = 0u64;
            record.id = loop {
                let candidate = format!("wt:{stamp}:{seq}");
                if !self.worktrees.iter().any(|entry| entry.id == candidate)
                    && !self
                        .archived_worktrees
                        .iter()
                        .any(|entry| entry.id == candidate)
                {
                    break candidate;
                }
                seq += 1;
            };
        }
        if let Some(existing) = self
            .worktrees
            .iter_mut()
            .find(|entry| entry.id == record.id || paths_match(&entry.path, &record.path))
        {
            *existing = record;
            return existing.id.clone();
        }
        let id = record.id.clone();
        self.worktrees.push(record);
        id
    }

    pub fn remove_worktree(&mut self, id: &str) -> Option<WorktreeRecord> {
        let index = self
            .worktrees
            .iter()
            .position(|worktree| worktree.id == id)?;
        Some(self.worktrees.remove(index))
    }

    pub fn archived_worktrees_for_project(&self, project_id: &str) -> Vec<&ArchivedWorktree> {
        self.archived_worktrees
            .iter()
            .filter(|worktree| worktree.project_id == project_id)
            .collect()
    }

    /// Moves a registered worktree into the archive list and returns the
    /// removed registry record.
    pub fn archive_worktree(
        &mut self,
        id: &str,
        head_sha: Option<String>,
        session_ids: Vec<String>,
        archived_at: f64,
        discarded_changes: bool,
    ) -> Option<ArchivedWorktree> {
        let record = self.remove_worktree(id)?;
        let archived = ArchivedWorktree {
            id: record.id.clone(),
            project_id: record.project_id.clone(),
            repo: record.repo.clone(),
            name: record.name.clone(),
            path: record.path.clone(),
            branch: record.branch.clone(),
            head_sha,
            session_ids,
            archived_at,
            discarded_changes,
        };
        self.archived_worktrees
            .retain(|entry| !paths_match(&entry.path, &archived.path));
        self.archived_worktrees.push(archived.clone());
        Some(archived)
    }

    /// Removes an archive record (used after a successful restore).
    pub fn take_archived_worktree(&mut self, id: &str) -> Option<ArchivedWorktree> {
        let index = self
            .archived_worktrees
            .iter()
            .position(|entry| entry.id == id)?;
        Some(self.archived_worktrees.remove(index))
    }

    pub fn drop_archived_worktree(&mut self, id: &str) -> bool {
        let before = self.archived_worktrees.len();
        self.archived_worktrees.retain(|entry| entry.id != id);
        self.archived_worktrees.len() != before
    }

    /// Setup/teardown commands for a project, empty when none are configured.
    pub fn project_commands(&self, project_id: &str) -> ProjectCommands {
        self.project_commands
            .get(project_id)
            .cloned()
            .unwrap_or_default()
    }

    /// Stores normalized command lists (trimmed, blanks dropped, duplicates
    /// removed while keeping order). Empty lists remove the entry.
    pub fn set_project_commands(&mut self, project_id: &str, commands: ProjectCommands) {
        let normalize = |lines: Vec<String>| {
            let mut output: Vec<String> = Vec::new();
            for line in lines {
                let trimmed = line.trim();
                if !trimmed.is_empty() && !output.iter().any(|existing| existing == trimmed) {
                    output.push(trimmed.to_string());
                }
            }
            output
        };
        let setup = normalize(commands.setup);
        let teardown = normalize(commands.teardown);
        if setup.is_empty() && teardown.is_empty() {
            self.project_commands.remove(project_id);
        } else {
            self.project_commands
                .insert(project_id.to_string(), ProjectCommands { setup, teardown });
        }
    }

    // ----- Local unread flags ------------------------------------------------

    pub fn is_marked_unread(&self, id: &str) -> bool {
        self.unread_sessions.contains(id)
    }

    pub fn mark_unread(&mut self, id: &str) {
        if !id.trim().is_empty() {
            self.unread_sessions.insert(id.to_string());
        }
    }

    pub fn mark_read(&mut self, id: &str) -> bool {
        self.unread_sessions.remove(id)
    }

    /// Clears every explicit unread flag and returns the ids that were set.
    pub fn mark_all_read(&mut self) -> Vec<String> {
        let mut ids: Vec<String> = self.unread_sessions.drain().collect();
        ids.sort();
        ids
    }

    // ----- Pinned lists ------------------------------------------------------

    pub fn create_pinned_list(&mut self, name: &str) -> String {
        let stamp = now_ms() as u64;
        let mut seq = 0u64;
        let id = loop {
            let candidate = format!("list:{stamp}:{seq}");
            if !self.pinned_lists.iter().any(|list| list.id == candidate) {
                break candidate;
            }
            seq += 1;
        };
        let name = name.trim();
        self.pinned_lists.push(PinnedList {
            id: id.clone(),
            name: if name.is_empty() {
                "New list".into()
            } else {
                name.to_string()
            },
            session_ids: Vec::new(),
        });
        id
    }

    /// Creates a list containing `session_id` (used by "Pin to → New list…").
    pub fn create_pinned_list_with_session(&mut self, name: &str, session_id: &str) -> String {
        let id = self.create_pinned_list(name);
        self.pin_session_to_list(&id, session_id);
        id
    }

    pub fn rename_pinned_list(&mut self, id: &str, name: &str) -> bool {
        let name = name.trim();
        if name.is_empty() {
            return false;
        }
        match self.pinned_lists.iter_mut().find(|list| list.id == id) {
            Some(list) => {
                list.name = name.to_string();
                true
            }
            None => false,
        }
    }

    pub fn remove_pinned_list(&mut self, id: &str) -> bool {
        let before = self.pinned_lists.len();
        self.pinned_lists.retain(|list| list.id != id);
        self.pinned_lists.len() != before
    }

    pub fn pin_session_to_list(&mut self, list_id: &str, session_id: &str) -> bool {
        if session_id.trim().is_empty() {
            return false;
        }
        let Some(list) = self.pinned_lists.iter_mut().find(|list| list.id == list_id) else {
            return false;
        };
        if list.session_ids.iter().any(|id| id == session_id) {
            return false;
        }
        list.session_ids.push(session_id.to_string());
        true
    }

    pub fn unpin_session_from_list(&mut self, list_id: &str, session_id: &str) -> bool {
        let Some(list) = self.pinned_lists.iter_mut().find(|list| list.id == list_id) else {
            return false;
        };
        let before = list.session_ids.len();
        list.session_ids.retain(|id| id != session_id);
        list.session_ids.len() != before
    }

    pub fn is_session_in_list(&self, list_id: &str, session_id: &str) -> bool {
        self.pinned_lists
            .iter()
            .find(|list| list.id == list_id)
            .is_some_and(|list| list.session_ids.iter().any(|id| id == session_id))
    }

    /// Removes a session from every pinned list (used when a session is deleted).
    pub fn forget_pinned_session(&mut self, session_id: &str) {
        for list in &mut self.pinned_lists {
            list.session_ids.retain(|id| id != session_id);
        }
    }

    /// Moves a pinned list up (`delta < 0`) or down (`delta > 0`), clamped to
    /// the ends. Returns true when the order changed.
    pub fn move_pinned_list(&mut self, id: &str, delta: i32) -> bool {
        let Some(index) = self.pinned_lists.iter().position(|list| list.id == id) else {
            return false;
        };
        let target = index as i64 + delta as i64;
        let target = target.clamp(0, self.pinned_lists.len().saturating_sub(1) as i64) as usize;
        if target == index {
            return false;
        }
        let list = self.pinned_lists.remove(index);
        self.pinned_lists.insert(target, list);
        true
    }

    /// Visible pinned lists after dropping unknown session ids and empty
    /// lists. Each entry carries the resolved session ids in stored order.
    pub fn visible_pinned_lists<'a>(
        &'a self,
        known_sessions: &HashSet<String>,
    ) -> Vec<(&'a PinnedList, Vec<&'a str>)> {
        self.pinned_lists
            .iter()
            .filter_map(|list| {
                let sessions: Vec<&str> = list
                    .session_ids
                    .iter()
                    .filter(|id| known_sessions.contains(*id))
                    .map(String::as_str)
                    .collect();
                (!sessions.is_empty()).then_some((list, sessions))
            })
            .collect()
    }
}

/// Removes the `\\?\` verbatim prefix that `canonicalize` adds on Windows.
///
/// Verbatim drive paths (`\\?\C:\...`) become plain drive paths and verbatim
/// UNC paths (`\\?\UNC\server\share`) become `\\server\share`. Device paths
/// without a drive or share keep their prefix. Other inputs are unchanged.
pub fn strip_verbatim_prefix(path: &str) -> String {
    if let Some(rest) = path.strip_prefix(r"\\?\UNC\") {
        return format!(r"\\{rest}");
    }
    if let Some(rest) = path.strip_prefix(r"\\?\") {
        let bytes = rest.as_bytes();
        if bytes.len() >= 3
            && bytes[0].is_ascii_alphabetic()
            && bytes[1] == b':'
            && matches!(bytes[2], b'\\' | b'/')
        {
            return rest.to_string();
        }
    }
    path.to_string()
}

/// Canonicalizes a path without leaking the Windows verbatim prefix.
pub fn canonical_path(path: &Path) -> PathBuf {
    match path.canonicalize() {
        Ok(canonical) => match canonical.to_str() {
            Some(text) => PathBuf::from(strip_verbatim_prefix(text)),
            None => canonical,
        },
        Err(_) => path.to_path_buf(),
    }
}

pub fn normalize_path(path: &str) -> String {
    let trimmed = path.trim();
    let mut normalized = trimmed;
    while normalized.len() > 1
        && (normalized.ends_with('/') || normalized.ends_with('\\'))
        && !normalized.ends_with(":\\")
    {
        normalized = &normalized[..normalized.len() - 1];
    }
    if normalized.is_empty() {
        return String::new();
    }
    canonical_path(Path::new(normalized))
        .to_string_lossy()
        .into_owned()
}

pub fn paths_match(left: &str, right: &str) -> bool {
    normalize_path(left) == normalize_path(right)
}

fn directory_name(path: &str) -> String {
    Path::new(path)
        .file_name()
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| path.to_string())
}

fn corrupt_path(path: &Path) -> PathBuf {
    path.with_file_name(format!("workspace.corrupt-{}.json", now_ms() as u64))
}

fn accept_version(mut store: WorkspaceStore) -> Option<WorkspaceStore> {
    if store.version > WORKSPACE_VERSION {
        return None;
    }
    let from_version = store.version;
    migrate(&mut store, from_version);
    store.version = WORKSPACE_VERSION;
    Some(store)
}

/// Explicit schema migrations between workspace versions.
///
/// Version 4 added local unread flags, pinned lists, and reviewed file sets.
/// Version 5 added Git identity assignments, the worktree registry, archived
/// worktrees, and per-project setup/teardown commands. Older stores have none
/// of them, so they start empty; duplicate list/session/worktree ids and
/// unsorted reviewed paths are normalised so the in-memory invariants hold for
/// hand-edited or merged files too.
fn migrate(store: &mut WorkspaceStore, from_version: u32) {
    if from_version < 4 {
        store.unread_sessions.clear();
        store.pinned_lists.clear();
        store.reviewed_files.clear();
    }
    if from_version < 5 {
        store.git_identities.clear();
    }
    let mut worktree_ids = HashSet::new();
    let mut worktree_paths: Vec<String> = Vec::new();
    store.worktrees.retain(|worktree| {
        let valid = !worktree.id.trim().is_empty()
            && !worktree.path.trim().is_empty()
            && !worktree.name.trim().is_empty()
            && worktree_ids.insert(worktree.id.clone())
            && !worktree_paths
                .iter()
                .any(|path| paths_match(path, &worktree.path));
        if valid {
            worktree_paths.push(worktree.path.clone());
        }
        valid
    });
    let mut archived_ids = HashSet::new();
    store.archived_worktrees.retain(|worktree| {
        !worktree.id.trim().is_empty()
            && !worktree.path.trim().is_empty()
            && archived_ids.insert(worktree.id.clone())
    });
    for archived in &mut store.archived_worktrees {
        let mut seen = HashSet::new();
        archived
            .session_ids
            .retain(|id| !id.trim().is_empty() && seen.insert(id.clone()));
    }
    store.project_commands.retain(|project, commands| {
        let clean = |lines: &mut Vec<String>| {
            let mut seen = HashSet::new();
            lines.retain(|line| {
                let trimmed = line.trim();
                !trimmed.is_empty() && seen.insert(trimmed.to_string())
            });
            for line in lines.iter_mut() {
                *line = line.trim().to_string();
            }
        };
        clean(&mut commands.setup);
        clean(&mut commands.teardown);
        !project.trim().is_empty() && !commands.is_empty()
    });
    store.reviewed_files.retain(|_, paths| {
        paths.sort();
        paths.dedup();
        !paths.is_empty()
    });
    store.unread_sessions.retain(|id| !id.trim().is_empty());
    let mut list_ids = HashSet::new();
    store
        .pinned_lists
        .retain(|list| !list.id.is_empty() && list_ids.insert(list.id.clone()));
    for list in &mut store.pinned_lists {
        let mut session_ids = HashSet::new();
        list.session_ids
            .retain(|id| !id.trim().is_empty() && session_ids.insert(id.clone()));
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

    fn entry(id: &str, canonical: &str, name: &str, added_at: f64) -> ProjectEntry {
        ProjectEntry {
            id: id.into(),
            canonical: canonical.into(),
            name: name.into(),
            name_override: None,
            color: None,
            hidden: false,
            added_at,
            server: None,
        }
    }

    #[test]
    fn roundtrip_preserves_store_fields() {
        let mut store = WorkspaceStore::default();
        store
            .projects
            .push(entry("p1", "/tmp/alpha", "Alpha", 10.0));
        store.order.push("p1".into());
        store.active_project_id = Some("p1".into());
        store.new_session_drafts.insert("p1".into(), "draft".into());
        store.collapsed_projects.insert("p1".into());
        store.collapsed_sections.insert("pinned".into());
        store.hidden_sections.push("chats".into());
        store.display.grouping = SessionGrouping::Time;
        store.display.project_sort = ProjectSort::Name;
        store.display.detailed_rows = true;

        let text = serde_json::to_string(&store).unwrap();
        let restored: WorkspaceStore = serde_json::from_str(&text).unwrap();
        assert_eq!(restored.version, WORKSPACE_VERSION);
        assert_eq!(restored.projects.len(), 1);
        assert_eq!(restored.order, vec!["p1"]);
        assert_eq!(restored.active_project_id.as_deref(), Some("p1"));
        assert_eq!(
            restored.new_session_drafts.get("p1").map(String::as_str),
            Some("draft")
        );
        assert!(restored.collapsed_projects.contains("p1"));
        assert!(restored.collapsed_sections.contains("pinned"));
        assert_eq!(restored.hidden_sections, vec!["chats"]);
        assert_eq!(restored.display.grouping, SessionGrouping::Time);
        assert_eq!(restored.display.project_sort, ProjectSort::Name);
        assert!(restored.display.detailed_rows);
    }

    #[test]
    fn strips_the_windows_verbatim_prefix_from_canonical_paths() {
        assert_eq!(
            strip_verbatim_prefix(r"\\?\C:\Users\me\project"),
            r"C:\Users\me\project"
        );
        assert_eq!(
            strip_verbatim_prefix(r"\\?\UNC\server\share\project"),
            r"\\server\share\project"
        );
        assert_eq!(
            strip_verbatim_prefix(r"\\?\Volume{1234}\project"),
            r"\\?\Volume{1234}\project"
        );
        assert_eq!(
            strip_verbatim_prefix("/home/me/project"),
            "/home/me/project"
        );
        assert_eq!(strip_verbatim_prefix(r"C:\Users\me"), r"C:\Users\me");
    }

    #[test]
    fn canonical_paths_are_not_verbatim() {
        let canonical = canonical_path(&std::env::temp_dir());
        assert!(canonical.is_absolute());
        assert!(!canonical.to_string_lossy().starts_with(r"\\?\"));
        assert_eq!(canonical, canonical_path(&canonical));
    }

    #[test]
    fn manual_order_uses_order_then_appends_unknown() {
        let mut store = WorkspaceStore::default();
        store.projects.push(entry("a", "/tmp/a", "A", 1.0));
        store.projects.push(entry("b", "/tmp/b", "B", 2.0));
        store.projects.push(entry("c", "/tmp/c", "C", 3.0));
        store.order = vec!["c".into(), "a".into()];

        let ordered: Vec<&str> = store
            .ordered_projects()
            .into_iter()
            .map(|project| project.id.as_str())
            .collect();
        assert_eq!(ordered, vec!["c", "a", "b"]);
    }

    #[test]
    fn path_normalization_matches_trailing_slashes_and_projects() {
        assert_eq!(
            normalize_path("/tmp/example/"),
            normalize_path("/tmp/example")
        );
        assert!(paths_match("/tmp/example/", "/tmp/example"));

        let mut store = WorkspaceStore::default();
        store
            .projects
            .push(entry("p1", "/tmp/example/", "Example", 1.0));
        assert_eq!(
            store
                .project_for_directory("/tmp/example")
                .map(|project| project.id.as_str()),
            Some("p1")
        );
    }

    #[test]
    fn remote_projects_keep_their_server() {
        let mut store = WorkspaceStore::default();
        let local = store.add_local_project("/tmp/alpha", None);
        let remote =
            store.add_remote_project("/home/ubuntu/portfolio", Some("portfolio"), "conn:1");
        assert_ne!(local, remote);
        let entry = store
            .projects
            .iter()
            .find(|project| project.id == remote)
            .unwrap();
        assert_eq!(entry.server.as_deref(), Some("conn:1"));
        assert_eq!(entry.display_name(), "portfolio");

        let other = store.add_remote_project("/home/ubuntu/portfolio", Some("portfolio"), "conn:2");
        assert_ne!(remote, other, "same path on two servers stays separate");

        assert_eq!(
            store.add_remote_project("/home/ubuntu/portfolio", None, "conn:1"),
            remote,
            "re-adding on the same server reuses the entry"
        );
        assert_eq!(store.projects.len(), 3);
    }

    #[test]
    fn projects_saved_without_a_server_still_load() {
        let json = r#"{"version":3,"projects":[{"id":"dir:/tmp/alpha","canonical":"/tmp/alpha","name":"Alpha","name_override":null,"color":null,"hidden":false,"added_at":1.0}]}"#;
        let store: WorkspaceStore = serde_json::from_str(json).unwrap();
        assert_eq!(store.projects.len(), 1);
        assert!(store.projects[0].server.is_none());
    }

    #[test]
    fn folders_create_rename_and_delete() {
        let mut store = WorkspaceStore::default();
        store.projects.push(entry("p1", "/tmp/a", "A", 1.0));
        store.projects.push(entry("p2", "/tmp/b", "B", 2.0));
        let first = store.create_folder("p1", "  Alpha  ");
        let second = store.create_folder("p1", "Beta");
        let chat = store.create_folder("chats", "Quick chats");

        assert!(first.starts_with("folder:"));
        assert_ne!(first, second);
        assert_eq!(store.folders[0].name, "Alpha");
        assert_eq!(store.folders[0].project_id, "p1");
        let ids: Vec<&str> = store
            .folders_for_project("p1")
            .into_iter()
            .map(|folder| folder.id.as_str())
            .collect();
        assert_eq!(ids, vec![first.as_str(), second.as_str()]);
        assert_eq!(store.folders_for_project("chats")[0].id, chat);

        store.rename_folder(&first, "Renamed");
        assert_eq!(store.folders[0].name, "Renamed");
        store.rename_folder(&first, "   ");
        assert_eq!(store.folders[0].name, "Renamed");

        store.assign_session(&first, "ses_1");
        store.assign_session(&second, "ses_2");
        store.delete_folder(&first);
        assert!(
            store
                .folders_for_project("p1")
                .iter()
                .all(|f| f.id != first)
        );
        assert!(!store.folder_sessions.contains_key(&first));
        assert_eq!(store.sessions_in_folder(&second), ["ses_2".to_string()]);
    }

    #[test]
    fn assigning_a_session_moves_it_between_folders() {
        let mut store = WorkspaceStore::default();
        let first = store.create_folder("p1", "First");
        let second = store.create_folder("p1", "Second");

        store.assign_session(&first, "ses_1");
        assert_eq!(
            store
                .folder_for_session("ses_1")
                .map(|folder| folder.id.as_str()),
            Some(first.as_str())
        );

        store.assign_session(&second, "ses_1");
        assert!(store.sessions_in_folder(&first).is_empty());
        assert_eq!(store.sessions_in_folder(&second), ["ses_1".to_string()]);
        assert_eq!(
            store
                .folder_for_session("ses_1")
                .map(|folder| folder.id.as_str()),
            Some(second.as_str())
        );

        store.assign_session(&second, "ses_1");
        assert_eq!(store.sessions_in_folder(&second).len(), 1);

        store.unassign_session("ses_1");
        assert!(store.folder_for_session("ses_1").is_none());
        assert!(store.folder_sessions.is_empty());
    }

    #[test]
    fn deleting_a_project_cleans_up_its_folders() {
        let mut store = WorkspaceStore::default();
        store.projects.push(entry("p1", "/tmp/a", "A", 1.0));
        store.projects.push(entry("p2", "/tmp/b", "B", 2.0));
        let first = store.create_folder("p1", "First");
        let second = store.create_folder("p2", "Second");
        store.assign_session(&first, "ses_1");
        store.assign_session(&second, "ses_2");

        store.remove_project("p1");

        assert!(store.folders_for_project("p1").is_empty());
        assert!(!store.folder_sessions.contains_key(&first));
        assert_eq!(store.sessions_in_folder(&second), ["ses_2".to_string()]);
    }

    #[test]
    fn version_one_loads_with_empty_folders() {
        let text = r#"{
            "version": 1,
            "projects": [],
            "order": ["p1"],
            "collapsed_projects": ["p1"],
            "display": {}
        }"#;
        let parsed: WorkspaceStore = serde_json::from_str(text).unwrap();
        let store = accept_version(parsed).expect("v1 is accepted");

        assert_eq!(store.version, WORKSPACE_VERSION);
        assert_eq!(store.order, vec!["p1"]);
        assert!(store.collapsed_projects.contains("p1"));
        assert!(store.folders.is_empty());
        assert!(store.folder_sessions.is_empty());
    }

    #[test]
    fn newer_versions_are_rejected() {
        let store = WorkspaceStore {
            version: WORKSPACE_VERSION + 1,
            ..WorkspaceStore::default()
        };
        assert!(accept_version(store).is_none());
    }

    #[test]
    fn folder_roundtrip_preserves_assignments_and_collapse() {
        let mut store = WorkspaceStore::default();
        store.projects.push(entry("p1", "/tmp/a", "A", 1.0));
        let folder = store.create_folder("p1", "Alpha");
        store.assign_session(&folder, "ses_1");
        store.set_folder_collapsed(&folder, true);

        let directory = std::env::temp_dir().join(format!(
            "rchamber-workspace-{}-{}",
            std::process::id(),
            now_ms() as u64
        ));
        let path = directory.join("workspace.json");
        store.save_path(&path);
        let restored = WorkspaceStore::load_path(&path);
        let _ = std::fs::remove_dir_all(&directory);

        assert_eq!(restored.version, WORKSPACE_VERSION);
        assert_eq!(restored.folders.len(), 1);
        assert_eq!(restored.folders[0].name, "Alpha");
        assert!(restored.folders[0].collapsed);
        assert_eq!(
            restored
                .folder_for_session("ses_1")
                .map(|entry| entry.id.as_str()),
            Some(folder.as_str())
        );
        assert_eq!(restored.sessions_in_folder(&folder), ["ses_1".to_string()]);
    }

    #[test]
    fn vault_seals_workspace_files_and_roundtrips_with_the_same_store() {
        use rchamber_trust::{MemoryStore, SecretStore};

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("workspace.json");
        let mut store = WorkspaceStore::default();
        store.projects.push(entry("p1", "/tmp/alpha", "Alpha", 1.0));
        store.order.push("p1".into());
        store.active_project_id = Some("p1".into());

        let secrets = MemoryStore::new();
        assert!(store.save_to_with_vault(&path, true, &secrets));
        let text = std::fs::read_to_string(&path).unwrap();
        let value: serde_json::Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["cipher"], "aes-256-gcm");
        assert_eq!(value["kdf"], "keychain");
        assert!(
            !text.contains("/tmp/alpha"),
            "plaintext project path must not leak"
        );
        assert!(secrets.get("master-key").unwrap().is_some());

        let restored = WorkspaceStore::load_from_with_vault(&path, true, &secrets);
        assert_eq!(restored.projects.len(), 1);
        assert_eq!(restored.projects[0].canonical, "/tmp/alpha");
        assert_eq!(restored.order, vec!["p1"]);
        assert_eq!(restored.active_project_id.as_deref(), Some("p1"));
    }

    #[test]
    fn vault_off_writes_plaintext_and_plaintext_migrates_on_next_save() {
        use rchamber_trust::MemoryStore;

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("workspace.json");
        let mut store = WorkspaceStore::default();
        store.projects.push(entry("p1", "/tmp/alpha", "Alpha", 1.0));
        let secrets = MemoryStore::new();

        assert!(store.save_to_with_vault(&path, false, &secrets));
        let plaintext = std::fs::read(&path).unwrap();
        assert!(!crate::vault::looks_like_envelope(&plaintext));

        // Turning the vault on keeps the existing plaintext file readable and
        // does not quarantine it; the next save seals it.
        let restored = WorkspaceStore::load_from_with_vault(&path, true, &secrets);
        assert_eq!(restored.projects.len(), 1);
        assert!(path.exists());
        assert_eq!(std::fs::read(&path).unwrap(), plaintext);

        assert!(restored.save_to_with_vault(&path, true, &secrets));
        assert!(crate::vault::looks_like_envelope(
            &std::fs::read(&path).unwrap()
        ));

        // Sealed files still open when the toggle is off (no data loss).
        let reopened = WorkspaceStore::load_from_with_vault(&path, false, &secrets);
        assert_eq!(reopened.projects.len(), 1);
        assert_eq!(reopened.projects[0].id, "p1");
    }

    #[test]
    fn vault_wrong_master_key_quarantines_the_file_without_overwriting_it() {
        use rchamber_trust::MemoryStore;
        use rchamber_trust::sealed::seal_for_keychain;

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("workspace.json");
        let mut store = WorkspaceStore::default();
        store.projects.push(entry("p1", "/tmp/alpha", "Alpha", 1.0));
        let owner = MemoryStore::new();
        assert!(store.save_to_with_vault(&path, true, &owner));
        let sealed = std::fs::read(&path).unwrap();

        let other = MemoryStore::new();
        let _ = seal_for_keychain(&other, &crate::vault::drafts_aad(), b"other").unwrap();

        let restored = WorkspaceStore::load_from_with_vault(&path, true, &other);
        assert!(restored.projects.is_empty());
        assert!(
            !path.exists(),
            "the unreadable file is moved aside, not overwritten"
        );
        let quarantined: Vec<_> = std::fs::read_dir(directory.path())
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
        assert_eq!(std::fs::read(&quarantined[0]).unwrap(), sealed);
        let notices = crate::vault::recent_notices();
        assert!(
            notices
                .iter()
                .any(|notice| notice.contains("preserved") && notice.contains("workspace.json")),
            "expected quarantine notice, got {notices:?}"
        );
        // The original owner can still recover from the quarantined file later.
        std::fs::rename(&quarantined[0], &path).unwrap();
        let recovered = WorkspaceStore::load_from_with_vault(&path, true, &owner);
        assert_eq!(recovered.projects.len(), 1);
    }

    #[test]
    fn sealed_workspace_is_not_overwritten_when_the_keychain_is_unavailable() {
        use rchamber_trust::{Availability, MemoryStore, SecretError, SecretStore};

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

        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("workspace.json");
        let mut store = WorkspaceStore::default();
        store.projects.push(entry("p1", "/tmp/alpha", "Alpha", 1.0));
        let owner = MemoryStore::new();
        assert!(store.save_to_with_vault(&path, true, &owner));
        let sealed = std::fs::read(&path).unwrap();

        let loaded = WorkspaceStore::load_from_with_vault(&path, true, &Down);
        assert!(loaded.projects.is_empty());
        assert_eq!(std::fs::read(&path).unwrap(), sealed);

        let mut replacement = WorkspaceStore::default();
        replacement
            .projects
            .push(entry("p2", "/tmp/beta", "Beta", 2.0));
        assert!(!replacement.save_to_with_vault(&path, true, &Down));
        assert_eq!(
            std::fs::read(&path).unwrap(),
            sealed,
            "unreadable sealed state must never be replaced by plaintext defaults"
        );

        // A successful load with the real store clears the block; saving works again.
        let recovered = WorkspaceStore::load_from_with_vault(&path, true, &owner);
        assert_eq!(recovered.projects.len(), 1);
        assert!(replacement.save_to_with_vault(&path, true, &owner));
        let reloaded = WorkspaceStore::load_from_with_vault(&path, true, &owner);
        assert_eq!(reloaded.projects.len(), 1);
        assert_eq!(reloaded.projects[0].id, "p2");
    }

    #[test]
    fn plaintext_corrupt_utf8_workspace_is_quarantined_and_reported() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("workspace.json");
        let bytes = [0xff, 0xfe, 0x00, 0x7b];
        std::fs::write(&path, bytes).unwrap();
        let _ = crate::vault::take_notices();
        let restored = WorkspaceStore::load_from(&path);
        assert!(restored.projects.is_empty());
        assert!(!path.exists(), "non-UTF-8 workspace must be moved aside");
        let moved: Vec<_> = std::fs::read_dir(directory.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|entry| {
                entry
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("workspace.corrupt-")
            })
            .collect();
        assert_eq!(moved.len(), 1);
        assert_eq!(std::fs::read(&moved[0]).unwrap(), bytes);
        let notices = crate::vault::recent_notices();
        assert!(
            notices
                .iter()
                .any(|notice| notice.contains("not valid UTF-8") && notice.contains("workspace")),
            "expected corrupt workspace notice, got {notices:?}"
        );
        // The original was preserved elsewhere, so a fresh save is allowed.
        assert!(!crate::vault::save_blocked(&path));
        let mut replacement = WorkspaceStore::default();
        replacement.projects.push(entry("p1", "/tmp/a", "A", 1.0));
        assert!(replacement.save_to(&path));
        let reloaded = WorkspaceStore::load_from(&path);
        assert_eq!(reloaded.projects.len(), 1);
    }

    #[test]
    fn unreadable_plaintext_workspace_blocks_saves_until_resolved() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("workspace.json");
        std::fs::create_dir(&path).unwrap();
        let _ = crate::vault::take_notices();
        let restored = WorkspaceStore::load_from(&path);
        assert!(restored.projects.is_empty());
        assert!(
            crate::vault::save_blocked(&path),
            "an unreadable file must block saves instead of being overwritten"
        );
        let store = WorkspaceStore::default();
        assert!(!store.save_to(&path));
        let notices = crate::vault::recent_notices();
        assert!(
            notices
                .iter()
                .any(|notice| notice.contains("Could not read")
                    && notice.contains("Saving is blocked")),
            "expected unreadable notice, got {notices:?}"
        );
    }

    #[test]
    fn unread_flags_roundtrip_and_mark_all_read_clears_them() {
        let mut store = WorkspaceStore::default();
        store.mark_unread("ses_1");
        store.mark_unread("ses_2");
        store.mark_unread("ses_1");
        assert_eq!(store.unread_sessions.len(), 2);
        assert!(store.is_marked_unread("ses_1"));

        let text = serde_json::to_string(&store).unwrap();
        let mut restored: WorkspaceStore = serde_json::from_str(&text).unwrap();
        assert!(restored.is_marked_unread("ses_2"));
        assert!(restored.mark_read("ses_1"));
        assert!(!restored.is_marked_unread("ses_1"));
        assert_eq!(restored.mark_all_read(), vec!["ses_2"]);
        assert!(restored.unread_sessions.is_empty());
    }

    #[test]
    fn pinned_lists_create_rename_reorder_remove_and_resolve() {
        let mut store = WorkspaceStore::default();
        let first = store.create_pinned_list("Focus");
        let second = store.create_pinned_list_with_session("Review", "ses_2");
        let third = store.create_pinned_list("   ");
        assert_eq!(store.pinned_lists[0].name, "Focus");
        assert_eq!(store.pinned_lists[2].name, "New list");
        assert!(store.is_session_in_list(&second, "ses_2"));
        assert!(store.pin_session_to_list(&first, "ses_1"));
        assert!(!store.pin_session_to_list(&first, "ses_1"));
        assert_eq!(store.pinned_lists[0].session_ids, vec!["ses_1"]);

        assert!(store.rename_pinned_list(&first, "  Today  "));
        assert!(!store.rename_pinned_list(&first, "   "));
        assert_eq!(store.pinned_lists[0].name, "Today");

        assert!(store.move_pinned_list(&third, -1));
        let order: Vec<&str> = store
            .pinned_lists
            .iter()
            .map(|list| list.id.as_str())
            .collect();
        assert_eq!(order, vec![first.as_str(), third.as_str(), second.as_str()]);
        assert!(!store.move_pinned_list(&first, -1), "clamped at the top");

        let known: HashSet<String> = ["ses_1".to_string(), "ses_3".to_string()].into();
        let visible = store.visible_pinned_lists(&known);
        assert_eq!(visible.len(), 1, "empty lists and unknown ids are hidden");
        assert_eq!(visible[0].0.id, first);
        assert_eq!(visible[0].1, vec!["ses_1"]);

        store.forget_pinned_session("ses_1");
        assert!(store.visible_pinned_lists(&known).is_empty());
        assert!(store.remove_pinned_list(&first));
        assert!(!store.remove_pinned_list(&first));
    }

    #[test]
    fn pinned_lists_and_unread_flags_persist_through_save_and_load() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("workspace.json");
        let mut store = WorkspaceStore::default();
        store.projects.push(entry("p1", "/tmp/a", "A", 1.0));
        let list = store.create_pinned_list_with_session("Focus", "ses_1");
        store.mark_unread("ses_1");
        assert!(store.save_to(&path));

        let restored = WorkspaceStore::load_from(&path);
        assert_eq!(restored.version, WORKSPACE_VERSION);
        assert!(restored.is_marked_unread("ses_1"));
        assert_eq!(restored.pinned_lists.len(), 1);
        assert_eq!(restored.pinned_lists[0].id, list);
        assert_eq!(restored.pinned_lists[0].name, "Focus");
        assert_eq!(restored.pinned_lists[0].session_ids, vec!["ses_1"]);
    }

    #[test]
    fn version_three_fixture_migrates_to_current_workspace_shape() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("workspace.json");
        let fixture = r#"{
            "version": 3,
            "projects": [{"id":"p1","canonical":"/tmp/alpha","name":"Alpha","name_override":null,"color":null,"hidden":false,"added_at":10.0,"server":null}],
            "order": ["p1"],
            "active_project_id": "p1",
            "collapsed_sections": ["chats"],
            "display": {"grouping":"Time"}
        }"#;
        std::fs::write(&path, fixture).unwrap();
        let store = WorkspaceStore::load_from(&path);

        assert_eq!(store.version, WORKSPACE_VERSION);
        assert_eq!(store.projects.len(), 1);
        assert_eq!(store.active_project_id.as_deref(), Some("p1"));
        assert!(store.collapsed_sections.contains("chats"));
        assert_eq!(store.display.grouping, SessionGrouping::Time);
        assert!(store.unread_sessions.is_empty());
        assert!(store.pinned_lists.is_empty());
        assert!(store.reviewed_files.is_empty());
    }

    #[test]
    fn current_version_fixture_loads_unread_and_pinned_lists() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("workspace.json");
        let fixture = r#"{
            "version": 4,
            "projects": [],
            "unread_sessions": ["ses_9"],
            "pinned_lists": [
                {"id":"list:1","name":"Focus","session_ids":["ses_1","ses_2"]},
                {"id":"list:2","name":"Later","session_ids":[]}
            ]
        }"#;
        std::fs::write(&path, fixture).unwrap();
        let store = WorkspaceStore::load_from(&path);
        // Version 4 migrated forward to the current schema; unread and pinned
        // lists are preserved and the new version-5 collections start empty.
        assert_eq!(store.version, WORKSPACE_VERSION);
        assert!(store.git_identities.is_empty());
        assert!(store.worktrees.is_empty());
        assert!(store.archived_worktrees.is_empty());
        assert!(store.project_commands.is_empty());
        assert!(store.is_marked_unread("ses_9"));
        assert_eq!(store.pinned_lists.len(), 2);
        assert_eq!(store.pinned_lists[0].name, "Focus");

        let known: HashSet<String> = ["ses_1".to_string()].into();
        let visible = store.visible_pinned_lists(&known);
        assert_eq!(visible.len(), 1);
        assert_eq!(visible[0].1, vec!["ses_1"]);
        assert!(store.reviewed_files.is_empty());
    }

    #[test]
    fn git_identity_assignments_roundtrip_and_clear() {
        let mut store = WorkspaceStore::default();
        store.set_git_identity("/tmp/repo", Some("identity-1"));
        assert_eq!(store.git_identity_for("/tmp/repo"), Some("identity-1"));
        let text = serde_json::to_string(&store).unwrap();
        let restored: WorkspaceStore = serde_json::from_str(&text).unwrap();
        assert_eq!(restored.git_identity_for("/tmp/repo"), Some("identity-1"));
        store.set_git_identity("/tmp/repo", None);
        assert_eq!(store.git_identity_for("/tmp/repo"), None);
        let legacy = r#"{"version":4,"projects":[]}"#;
        let parsed: WorkspaceStore = serde_json::from_str(legacy).unwrap();
        assert!(accept_version(parsed).is_some());
    }

    #[test]
    fn current_version_fixture_loads_reviewed_files() {
        let key = reviewed_key("/tmp/a", "changed");
        let fixture = format!(
            r#"{{"version":4,"projects":[],"unread_sessions":["ses_1"],"reviewed_files":{{"{key}":["b.rs","a.rs","a.rs"]}}}}"#
        );
        let parsed: WorkspaceStore = serde_json::from_str(&fixture).unwrap();
        let store = accept_version(parsed).expect("current version is accepted");
        assert_eq!(store.version, WORKSPACE_VERSION);
        assert!(store.is_marked_unread("ses_1"));
        assert_eq!(
            store.reviewed_paths(&key),
            ["a.rs".to_string(), "b.rs".to_string()]
        );
    }

    #[test]
    fn reviewed_files_persist_per_workspace_and_scope_and_prune_stale_paths() {
        use crate::workspace::reviewed_key;

        let mut store = WorkspaceStore::default();
        let changed = reviewed_key("C:/work/app", "changed");
        let turn = reviewed_key("C:/work/app", "turn:ses_1");
        let other = reviewed_key("D:/work/other", "changed");
        assert_ne!(changed, turn);
        assert_ne!(changed, other);

        store.set_reviewed(&changed, "src/main.rs", true);
        store.set_reviewed(&changed, "src/lib.rs", true);
        store.set_reviewed(&changed, "src/main.rs", true);
        assert!(store.is_reviewed(&changed, "src/main.rs"));
        assert_eq!(
            store.reviewed_paths(&changed),
            ["src/lib.rs".to_string(), "src/main.rs".to_string()]
        );
        // Switching scope or workspace starts from an empty set.
        assert!(!store.is_reviewed(&turn, "src/main.rs"));
        assert!(!store.is_reviewed(&other, "src/main.rs"));

        let directory = std::env::temp_dir().join(format!(
            "rchamber-workspace-reviewed-{}-{}",
            std::process::id(),
            now_ms() as u64
        ));
        let path = directory.join("workspace.json");
        assert!(store.save_to(&path));
        let mut restored = WorkspaceStore::load_from(&path);
        assert!(restored.is_reviewed(&changed, "src/main.rs"));
        assert!(!restored.is_reviewed(&turn, "src/main.rs"));
        assert_eq!(restored.version, WORKSPACE_VERSION);

        let present: HashSet<String> = ["src/main.rs".to_string()].into_iter().collect();
        assert!(restored.retain_reviewed(&changed, &present));
        assert!(!restored.is_reviewed(&changed, "src/lib.rs"));
        assert!(restored.is_reviewed(&changed, "src/main.rs"));
        assert!(!restored.retain_reviewed(&changed, &present));

        restored.set_reviewed(&changed, "src/main.rs", false);
        assert!(!restored.is_reviewed(&changed, "src/main.rs"));
        assert!(!restored.reviewed_files.contains_key(&changed));
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn older_workspaces_without_reviewed_files_load_empty() {
        let json = r#"{"version":3,"projects":[],"order":[]}"#;
        let parsed: WorkspaceStore = serde_json::from_str(json).unwrap();
        let store = accept_version(parsed).expect("v3 is accepted");
        assert_eq!(store.version, WORKSPACE_VERSION);
        assert!(store.unread_sessions.is_empty());
        assert!(store.pinned_lists.is_empty());
        assert!(store.reviewed_files.is_empty());
        assert!(
            store
                .reviewed_paths(&reviewed_key("/tmp/a", "changed"))
                .is_empty()
        );
    }

    #[test]
    fn explicit_path_helpers_roundtrip_and_report_write_success() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("nested").join("workspace.json");
        let mut store = WorkspaceStore::default();
        store.projects.push(entry("p1", "/tmp/a", "A", 1.0));
        store.order.push("p1".into());
        assert!(store.save_to(&path));
        let restored = WorkspaceStore::load_from(&path);
        assert_eq!(restored.projects.len(), 1);
        assert_eq!(restored.order, vec!["p1"]);

        assert!(
            WorkspaceStore::load_from(&directory.path().join("missing.json"))
                .projects
                .is_empty()
        );
        let blocked = directory.path().join("blocked");
        std::fs::write(&blocked, "occupied").unwrap();
        assert!(!store.save_to(&blocked.join("workspace.json")));
    }
}

#[cfg(test)]
mod worktree_store_tests {
    use super::*;

    fn record(id: &str, project: &str, name: &str, path: &str) -> WorktreeRecord {
        WorktreeRecord {
            id: id.into(),
            project_id: project.into(),
            repo: "/repo".into(),
            name: name.into(),
            path: path.into(),
            branch: format!("wt-{name}"),
            base: Some("main".into()),
            created_branch: true,
            created_at: 1.0,
        }
    }

    #[test]
    fn worktree_registry_roundtrips_and_migrates_from_v4() {
        let mut store = WorkspaceStore::default();
        let id = store.register_worktree(record("", "p1", "auth", "/tmp/repo-worktrees/auth"));
        assert!(id.starts_with("wt:"));
        assert_eq!(store.worktrees_for_project("p1").len(), 1);
        assert!(
            store
                .worktree_for_path("/tmp/repo-worktrees/auth")
                .is_some()
        );
        assert_eq!(
            store.project_for_worktree_path("/tmp/repo-worktrees/auth"),
            Some("p1")
        );
        let archived = store
            .archive_worktree(&id, Some("abc123".into()), vec!["s1".into()], 10.0, false)
            .expect("archived record");
        assert_eq!(archived.branch, "wt-auth");
        assert_eq!(archived.head_sha.as_deref(), Some("abc123"));
        assert!(store.worktrees.is_empty());
        assert_eq!(store.archived_worktrees_for_project("p1").len(), 1);

        let text = serde_json::to_string_pretty(&store).unwrap();
        let restored: WorkspaceStore = serde_json::from_str(&text).unwrap();
        assert_eq!(restored.version, WORKSPACE_VERSION);
        assert_eq!(restored.archived_worktrees, store.archived_worktrees);
        let taken = restored.archived_worktrees_for_project("p1")[0].id.clone();
        assert!(restored.clone().take_archived_worktree(&taken).is_some());

        // A version-4 workspace loads and migrates to version 5 with empty
        // worktree collections and no commands.
        let v4 = r#"{"version":4,"projects":[],"folders":[],"folder_sessions":{},"order":[],"active_project_id":null,"new_session_drafts":{},"collapsed_projects":[],"collapsed_sections":[],"hidden_sections":[],"unread_sessions":[],"pinned_lists":[],"reviewed_files":{}}"#;
        let migrated: WorkspaceStore = serde_json::from_str(v4).unwrap();
        assert_eq!(migrated.version, 4);
        let migrated = accept_version(migrated).expect("accepted");
        assert_eq!(migrated.version, WORKSPACE_VERSION);
        assert!(migrated.worktrees.is_empty());
        assert!(migrated.archived_worktrees.is_empty());
        assert!(migrated.project_commands.is_empty());
    }

    #[test]
    fn project_commands_persist_and_normalize() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("workspace.json");
        let mut store = WorkspaceStore::default();
        store.set_project_commands(
            "p1",
            ProjectCommands {
                setup: vec![
                    "  npm install  ".into(),
                    "".into(),
                    "npm install".into(),
                    "npm run build".into(),
                ],
                teardown: vec!["npm run clean".into(), "   ".into()],
            },
        );
        let saved = store.project_commands("p1");
        assert_eq!(saved.setup, vec!["npm install", "npm run build"]);
        assert_eq!(saved.teardown, vec!["npm run clean"]);
        assert!(store.save_to(&path));

        let loaded = WorkspaceStore::load_from(&path);
        assert_eq!(loaded.project_commands("p1"), saved);
        assert!(loaded.project_commands("missing").is_empty());

        store.set_project_commands("p1", ProjectCommands::default());
        assert!(store.project_commands("p1").is_empty());
        assert!(!store.project_commands.contains_key("p1"));
    }
}

#[cfg(test)]
mod worktree_grouping_tests {
    use super::*;
    use rchamber_api::models::Session;
    use serde_json::json;

    fn session_in(id: &str, directory: &str) -> Session {
        serde_json::from_value(json!({
            "id": id,
            "projectID": "p1",
            "time": { "created": 1.0, "updated": 2.0 },
            "location": { "directory": directory }
        }))
        .expect("session")
    }

    #[test]
    fn worktree_sessions_group_under_their_project() {
        let mut store = WorkspaceStore::default();
        store.projects.push(ProjectEntry {
            id: "p1".into(),
            canonical: "/repo".into(),
            name: "repo".into(),
            name_override: None,
            color: None,
            hidden: false,
            added_at: 1.0,
            server: None,
        });
        store.register_worktree(WorktreeRecord {
            id: String::new(),
            project_id: "p1".into(),
            repo: "/repo".into(),
            name: "feature".into(),
            path: "/repo-worktrees/feature".into(),
            branch: "wt/feature".into(),
            base: Some("main".into()),
            created_branch: true,
            created_at: 2.0,
        });
        let session = session_in("s1", "/repo-worktrees/feature");
        let project = store.project_for_session(&session).expect("project");
        assert_eq!(project.id, "p1");
        assert!(store.worktree_for_path("/repo-worktrees/feature").is_some());
        let main_session = session_in("s2", "/repo");
        assert_eq!(
            store
                .project_for_session(&main_session)
                .map(|p| p.id.as_str()),
            Some("p1")
        );
    }
}

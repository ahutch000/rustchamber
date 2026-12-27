use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub const WORKSPACE_VERSION: u32 = 3;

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
        }
    }
}

impl WorkspaceStore {
    pub fn path() -> Option<PathBuf> {
        let base = directories::BaseDirs::new()?;
        Some(base.config_dir().join("rustchamber").join("workspace.json"))
    }

    pub fn chats_directory() -> Option<PathBuf> {
        let base = directories::BaseDirs::new()?;
        let path = base.config_dir().join("rustchamber").join("chats");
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
        self.project_for_directory(directory)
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
    store.version = WORKSPACE_VERSION;
    Some(store)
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

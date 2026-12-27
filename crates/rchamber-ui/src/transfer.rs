//! Import and export of workspaces.
//!
//! The module is a pure plan/apply engine plus small filesystem helpers:
//!
//! 1. [`load_source`] detects a folder ([`SourceKind`]) and reads its data without
//!    modifying the source folder.
//! 2. [`plan`] merges the source against the current local state and returns an
//!    [`ImportPlan`] with one item per decision (add, replace, or skip with a reason).
//! 3. [`apply_plan`] backs up the target files, writes the merged state atomically
//!    and privately, copies opted-in snippets, and stores a secret-free report in
//!    `<config>/backups/import-<unix_ms>/report.json`.
//! 4. [`export_bundle`] writes a portable bundle with secrets stripped.
//!
//! Import is additive by default: projects, folders, prompts, hidden providers and
//! connections are unioned, local values win on conflict, and appearance is only
//! replaced when the caller opts in. Passwords are never exported or imported.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use rchamber_app::connections::CONNECTIONS_VERSION;
use rchamber_app::workspace::{SessionFolder, WORKSPACE_VERSION};
use rchamber_app::{
    ConnectionKind, ConnectionsStore, ProjectEntry, SavedConnection, WorkspaceStore,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::keybindings::{Binding, Command, Keymap};
use crate::persist::{DraftStore, Settings};
use crate::theme;
use crate::theme_store::{self, ThemeSettings};

pub const EXPORT_FORMAT: &str = "rustchamber-export";
pub const EXPORT_VERSION: u32 = 1;
const REPORT_FORMAT: &str = "rustchamber-import-report";
const EXPORT_REPORT_FORMAT: &str = "rustchamber-export-report";
const REPORT_VERSION: u32 = 1;
const MAX_SNIPPET_BYTES: u64 = 256 * 1024;
const MAX_SCAN_FILES: usize = 200;

/// Minimum and maximum panel sizes accepted by the UI shell. Imported sizes are
/// clamped into these ranges so a hand-edited bundle cannot break the layout.
const SIDEBAR_WIDTH_RANGE: (f32, f32) = (248.0, 420.0);
const ZONE_WIDTH_RANGE: (f32, f32) = (320.0, 1200.0);
const BOTTOM_HEIGHT_RANGE: (f32, f32) = (160.0, 800.0);

const CHATS_TARGET: &str = "chats";

const EXCLUDED_FROM_EXPORT: [&str; 5] = [
    "extensions",
    "settings.workspace",
    "settings.endpoint",
    "settings.password",
    "connections[].password",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SourceKind {
    Bundle,
    RustChamberConfig,
    OpenCode,
    OpenChamber,
    Unknown,
}

impl SourceKind {
    pub fn label(self) -> &'static str {
        match self {
            SourceKind::Bundle => "RustChamber export bundle",
            SourceKind::RustChamberConfig => "RustChamber config folder",
            SourceKind::OpenCode => "OpenCode config folder",
            SourceKind::OpenChamber => "OpenChamber data (best effort)",
            SourceKind::Unknown => "Unrecognized folder",
        }
    }

    pub fn export_name(self) -> &'static str {
        match self {
            SourceKind::Bundle => "bundle",
            SourceKind::RustChamberConfig => "rustchamber-config",
            SourceKind::OpenCode => "opencode",
            SourceKind::OpenChamber => "openchamber",
            SourceKind::Unknown => "unknown",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlanAction {
    Add,
    Replace,
    Skip(String),
}

impl PlanAction {
    pub fn badge(&self) -> &'static str {
        match self {
            PlanAction::Add => "Add",
            PlanAction::Replace => "Replace",
            PlanAction::Skip(_) => "Skip",
        }
    }

    pub fn reason(&self) -> Option<&str> {
        match self {
            PlanAction::Skip(reason) => Some(reason),
            PlanAction::Add | PlanAction::Replace => None,
        }
    }

    pub fn is_change(&self) -> bool {
        !matches!(self, PlanAction::Skip(_))
    }

    fn report_label(&self) -> String {
        match self {
            PlanAction::Add => "add".into(),
            PlanAction::Replace => "replace".into(),
            PlanAction::Skip(reason) => format!("skip: {reason}"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlanItem {
    pub group: &'static str,
    pub label: String,
    pub action: PlanAction,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ImportOptions {
    /// Replace the whole appearance group (theme, accent, fonts, density and
    /// localization) instead of keeping the local appearance.
    pub replace_appearance: bool,
    /// Include new-session drafts and unsent chat drafts.
    pub include_drafts: bool,
    /// Copy markdown prompt snippets into the OpenCode global snippets folder.
    pub copy_snippets: bool,
    /// Keep projects whose local folder does not exist on this machine.
    pub keep_missing_paths: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportOptions {
    pub include_drafts: bool,
    pub include_snippets: bool,
}

impl Default for ExportOptions {
    fn default() -> Self {
        Self {
            include_drafts: false,
            include_snippets: true,
        }
    }
}

/// Snapshot of local state used to compute an import plan.
#[derive(Clone, Debug, Default)]
pub struct CurrentState {
    pub settings: Settings,
    pub workspace: WorkspaceStore,
    pub connections: ConnectionsStore,
    pub drafts: HashMap<String, String>,
    /// Lowercased snippet names already present in the target snippets folder.
    pub existing_snippets: HashSet<String>,
}

/// The files RustChamber owns on this machine. Kept explicit so tests never touch
/// the real config directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ApplyTargets {
    /// `.../rustchamber` config folder (settings.json, workspace.json, ...).
    pub config_root: PathBuf,
    /// OpenCode global `snippets` folder for opted-in snippet copies.
    pub snippets_dir: PathBuf,
}

#[derive(Clone, Debug)]
pub struct SourceSnippet {
    pub name: String,
    pub content: String,
}

#[derive(Clone, Debug, Default)]
struct SourceSettings {
    /// Full appearance group from a RustChamber settings file.
    appearance: Option<ThemeSettings>,
    /// `Some(value)` when the source had an `accent` key (`None` clears it).
    accent: Option<Option<String>>,
    /// Partial theme selection mapped from OpenCode or OpenChamber.
    theme_slots: Vec<(bool, String)>,
    /// Theme ids seen in a partial source that are not built-in.
    unknown_themes: Vec<String>,
    sidebar_width: Option<f32>,
    zone_width: Option<f32>,
    bottom_height: Option<f32>,
    draft_starters: Vec<String>,
    hidden_providers: Vec<String>,
    keybindings: BTreeMap<String, String>,
}

#[derive(Clone, Debug, Default)]
struct SourceData {
    settings: Option<SourceSettings>,
    workspace: Option<WorkspaceStore>,
    connections: Option<ConnectionsStore>,
    drafts: HashMap<String, String>,
    snippets: Vec<SourceSnippet>,
    extensions_path: Option<PathBuf>,
    extensions_count: usize,
    passwords_stripped: usize,
    has_legacy_secret: bool,
    unrecognized_files: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct LoadedSource {
    pub kind: SourceKind,
    pub folder: PathBuf,
    pub warnings: Vec<String>,
    data: SourceData,
}

#[derive(Clone, Debug, Default)]
struct MergeResult {
    settings: Option<Settings>,
    workspace: Option<WorkspaceStore>,
    connections: Option<ConnectionsStore>,
    drafts: Option<HashMap<String, String>>,
    snippets: Vec<SourceSnippet>,
    changed: bool,
}

#[derive(Clone, Debug)]
pub struct ImportPlan {
    pub detected: SourceKind,
    pub source_folder: PathBuf,
    pub items: Vec<PlanItem>,
    pub warnings: Vec<String>,
    pub options: ImportOptions,
    source: LoadedSource,
    merge: MergeResult,
}

impl ImportPlan {
    pub fn additions(&self) -> usize {
        self.items
            .iter()
            .filter(|item| matches!(item.action, PlanAction::Add))
            .count()
    }

    pub fn replacements(&self) -> usize {
        self.items
            .iter()
            .filter(|item| matches!(item.action, PlanAction::Replace))
            .count()
    }

    pub fn skips(&self) -> usize {
        self.items
            .iter()
            .filter(|item| matches!(item.action, PlanAction::Skip(_)))
            .count()
    }

    /// True when applying the plan writes at least one change.
    pub fn has_changes(&self) -> bool {
        self.merge.changed
    }

    pub fn source(&self) -> &LoadedSource {
        &self.source
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReportItem {
    pub group: String,
    pub label: String,
    pub action: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ApplyReport {
    #[serde(default)]
    pub format: String,
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub created_at_ms: u64,
    #[serde(default)]
    pub source_kind: String,
    #[serde(default)]
    pub changed: bool,
    #[serde(default)]
    pub added: usize,
    #[serde(default)]
    pub replaced: usize,
    #[serde(default)]
    pub skipped: usize,
    #[serde(default)]
    pub items: Vec<ReportItem>,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub files_written: Vec<String>,
    #[serde(default)]
    pub snippets_copied: Vec<String>,
    #[serde(default)]
    pub snippets_skipped: Vec<String>,
    #[serde(default)]
    pub backup: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ApplyOutcome {
    pub report: ApplyReport,
    pub backup_dir: Option<PathBuf>,
    pub message: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ExportManifest {
    #[serde(default)]
    pub format: String,
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub exported_at_ms: u64,
    #[serde(default)]
    pub app_version: String,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub excluded: Vec<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct ExportReport {
    #[serde(default)]
    pub format: String,
    #[serde(default)]
    pub version: u32,
    #[serde(default)]
    pub created_at_ms: u64,
    #[serde(default)]
    pub app_version: String,
    #[serde(default)]
    pub projects: usize,
    #[serde(default)]
    pub folders: usize,
    #[serde(default)]
    pub connections: usize,
    #[serde(default)]
    pub passwords_removed: usize,
    #[serde(default)]
    pub snippets: usize,
    #[serde(default)]
    pub drafts: usize,
    #[serde(default)]
    pub dark_theme: String,
    #[serde(default)]
    pub light_theme: String,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub excluded: Vec<String>,
    #[serde(default)]
    pub warnings: Vec<String>,
    #[serde(default)]
    pub contains_secrets: bool,
}

#[derive(Clone, Debug)]
pub struct ExportOutcome {
    pub dir: PathBuf,
    pub manifest: ExportManifest,
    pub report: ExportReport,
    pub warnings: Vec<String>,
}

pub struct ExportRequest<'a> {
    pub settings: &'a Settings,
    pub workspace: &'a WorkspaceStore,
    pub connections: &'a ConnectionsStore,
    pub drafts: &'a HashMap<String, String>,
    pub snippets: &'a [SourceSnippet],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredSource {
    pub kind: SourceKind,
    pub path: PathBuf,
}

// ---------------------------------------------------------------------------
// Detection and discovery
// ---------------------------------------------------------------------------

pub fn detect_source(folder: &Path) -> SourceKind {
    if !folder.is_dir() {
        return SourceKind::Unknown;
    }
    if is_bundle_dir(folder) {
        return SourceKind::Bundle;
    }
    // OpenChamber folders are recognized by name or install layout before the
    // RustChamber settings-key heuristic: OpenChamber's own settings.json may use
    // overlapping key names such as `keybindings`.
    if is_openchamber_dir(folder) {
        return SourceKind::OpenChamber;
    }
    if is_rustchamber_dir(folder) {
        return SourceKind::RustChamberConfig;
    }
    if is_opencode_dir(folder) {
        return SourceKind::OpenCode;
    }
    SourceKind::Unknown
}

fn is_bundle_dir(folder: &Path) -> bool {
    let manifest = folder.join("manifest.json");
    if !manifest.is_file() {
        return false;
    }
    std::fs::read_to_string(manifest)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| {
            value
                .get("format")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .is_some_and(|format| format == EXPORT_FORMAT)
}

fn is_rustchamber_dir(folder: &Path) -> bool {
    for name in ["workspace.json", "connections.json", "drafts.json"] {
        if folder.join(name).is_file() {
            return true;
        }
    }
    if folder
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("rustchamber"))
    {
        return true;
    }
    let settings = folder.join("settings.json");
    if !settings.is_file() {
        return false;
    }
    let Ok(text) = std::fs::read_to_string(settings) else {
        return false;
    };
    let Ok(Value::Object(object)) = serde_json::from_str::<Value>(&text) else {
        return false;
    };
    [
        "appearance",
        "draft_starters",
        "keybindings",
        "hidden_providers",
        "sidebar_width",
        "zone_width",
        "bottom_height",
        "compact_density",
        "editor_highlight",
        "desktop_tray",
    ]
    .iter()
    .any(|key| object.contains_key(*key))
}

fn is_openchamber_dir(folder: &Path) -> bool {
    if folder
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.to_ascii_lowercase().contains("openchamber"))
    {
        return true;
    }
    if folder.join("openchamber.json").is_file()
        || folder.join("resources").join("opencode-cli").is_dir()
        || folder.join("openchamber").is_dir()
    {
        return true;
    }
    let Ok(entries) = std::fs::read_dir(folder) else {
        return false;
    };
    entries.flatten().any(|entry| {
        entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.to_ascii_lowercase().contains("openchamber"))
    })
}

fn is_opencode_dir(folder: &Path) -> bool {
    if folder.join("opencode.json").is_file() || folder.join("opencode.jsonc").is_file() {
        return true;
    }
    if folder
        .file_name()
        .and_then(|name| name.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("opencode"))
    {
        return true;
    }
    for name in ["snippets", "snippet"] {
        let dir = folder.join(name);
        if dir.is_dir()
            && std::fs::read_dir(&dir)
                .map(|entries| {
                    entries.flatten().any(|entry| {
                        entry.path().extension().and_then(|ext| ext.to_str()) == Some("md")
                            && entry.file_type().is_ok_and(|kind| kind.is_file())
                    })
                })
                .unwrap_or(false)
        {
            return true;
        }
    }
    false
}

/// Keeps only existing, recognized source folders and removes duplicates.
pub fn discover_in(candidates: &[PathBuf]) -> Vec<DiscoveredSource> {
    let mut seen = HashSet::new();
    let mut found = Vec::new();
    for path in candidates {
        let key = path.to_string_lossy().to_ascii_lowercase();
        if !seen.insert(key) || !path.is_dir() {
            continue;
        }
        let kind = detect_source(path);
        if kind != SourceKind::Unknown {
            found.push(DiscoveredSource {
                kind,
                path: path.clone(),
            });
        }
    }
    found
}

/// Candidate source folders on this machine: RustChamber config, OpenCode config,
/// and OpenChamber install/data locations. Only existing, recognized folders are
/// returned. The caller decides whether to load one.
pub fn discover_sources() -> Vec<DiscoveredSource> {
    let Some(base) = directories::BaseDirs::new() else {
        return Vec::new();
    };
    let mut candidates = vec![base.config_dir().join("rustchamber")];
    if let Some(opencode) = opencode_config_dir() {
        candidates.push(opencode);
    }
    candidates.extend([
        base.home_dir().join(".config").join("opencode"),
        base.config_dir().join("openchamber"),
        base.config_dir().join("OpenChamber"),
        base.home_dir().join(".config").join("openchamber"),
        base.home_dir()
            .join(".local")
            .join("share")
            .join("openchamber"),
        base.home_dir().join(".openchamber"),
        base.data_local_dir().join("OpenChamber"),
        base.data_local_dir().join("Programs").join("OpenChamber"),
    ]);
    #[cfg(target_os = "linux")]
    candidates.push(PathBuf::from("/opt/OpenChamber"));
    discover_in(&candidates)
}

/// The OpenCode global config folder used for snippets, matching
/// `rchamber-app::snippets` (`OPENCODE_CONFIG_DIR`, `XDG_CONFIG_HOME`, `~/.config`).
pub fn opencode_config_dir() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("OPENCODE_CONFIG_DIR").filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME").filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(xdg).join("opencode"));
    }
    directories::BaseDirs::new().map(|base| base.home_dir().join(".config").join("opencode"))
}

/// The RustChamber config folder (`RCHAMBER_CONFIG_DIR` wins, then the platform
/// config directory joined with `rustchamber`), matching the single-instance
/// bridge's config directory.
pub fn default_config_root() -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os("RCHAMBER_CONFIG_DIR").filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(dir));
    }
    directories::BaseDirs::new().map(|base| base.config_dir().join("rustchamber"))
}

/// Default targets for the current user (never used by tests).
pub fn default_targets() -> Option<ApplyTargets> {
    let config_root = default_config_root()?;
    let snippets_dir = opencode_config_dir()?.join("snippets");
    Some(ApplyTargets {
        config_root,
        snippets_dir,
    })
}

/// Lowercased snippet names that already exist in a snippets folder.
pub fn existing_snippet_names(dir: &Path) -> HashSet<String> {
    let mut names = HashSet::new();
    let Ok(entries) = std::fs::read_dir(dir) else {
        return names;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !entry.file_type().is_ok_and(|kind| kind.is_file()) {
            continue;
        }
        if path.extension().and_then(|ext| ext.to_str()) != Some("md") {
            continue;
        }
        if let Some(stem) = path.file_stem().and_then(|stem| stem.to_str())
            && valid_snippet_name(stem)
        {
            names.insert(stem.to_ascii_lowercase());
        }
    }
    names
}

/// Global prompt snippets for export. Reads the raw markdown files backing the
/// global snippets `rchamber-app::snippets::load(None)` reports, so frontmatter
/// is preserved.
pub fn global_snippets_for_export() -> Vec<SourceSnippet> {
    let mut snippets = Vec::new();
    for snippet in rchamber_app::snippets::load(None) {
        if !valid_snippet_name(&snippet.name) {
            continue;
        }
        let content = std::fs::read_to_string(&snippet.file_path).unwrap_or(snippet.content);
        push_snippet(
            &mut snippets,
            SourceSnippet {
                name: snippet.name,
                content,
            },
        );
    }
    snippets.sort_by(|left, right| {
        left.name
            .to_ascii_lowercase()
            .cmp(&right.name.to_ascii_lowercase())
    });
    snippets
}

// ---------------------------------------------------------------------------
// Loading sources (read-only)
// ---------------------------------------------------------------------------

pub fn load_source(folder: &Path) -> Result<LoadedSource, String> {
    if !folder.is_dir() {
        return Err(format!("{} is not a folder.", folder.display()));
    }
    match detect_source(folder) {
        SourceKind::Bundle => load_bundle(folder),
        SourceKind::RustChamberConfig => load_rustchamber_config(folder),
        SourceKind::OpenCode => load_opencode(folder),
        SourceKind::OpenChamber => load_openchamber(folder),
        SourceKind::Unknown => {
            let mut warnings = Vec::new();
            let manifest = folder.join("manifest.json");
            if manifest.is_file() {
                let detail = match std::fs::read_to_string(&manifest) {
                    Ok(text) => match serde_json::from_str::<Value>(&text) {
                        Ok(value) => {
                            let format = value
                                .get("format")
                                .and_then(Value::as_str)
                                .unwrap_or("(missing)");
                            format!("its format is \"{format}\" instead of \"{EXPORT_FORMAT}\"")
                        }
                        Err(error) => format!("it is not valid JSON: {error}"),
                    },
                    Err(error) => format!("it could not be read: {error}"),
                };
                warnings.push(format!(
                    "manifest.json was found in {} but it is not a usable RustChamber export manifest: {detail}.",
                    folder.display()
                ));
            }
            warnings.push(format!(
                "{} does not contain a RustChamber export bundle, RustChamber settings (workspace.json, connections.json, or settings.json), an OpenCode config (opencode.json or snippets), or OpenChamber data.",
                folder.display()
            ));
            Ok(LoadedSource {
                kind: SourceKind::Unknown,
                folder: folder.to_path_buf(),
                warnings,
                data: SourceData::default(),
            })
        }
    }
}

fn inspect_extensions(folder: &Path, data: &mut SourceData) {
    let extensions = folder.join("extensions");
    if !extensions.is_dir() {
        return;
    }
    let count = std::fs::read_dir(&extensions)
        .map(|entries| entries.flatten().count())
        .unwrap_or(0);
    data.extensions_path = Some(extensions);
    data.extensions_count = count;
}

fn load_bundle(folder: &Path) -> Result<LoadedSource, String> {
    let manifest_path = folder.join("manifest.json");
    let manifest_text = std::fs::read_to_string(&manifest_path)
        .map_err(|error| format!("Could not read manifest.json: {error}"))?;
    let manifest_value: Value = serde_json::from_str(&manifest_text)
        .map_err(|error| format!("manifest.json is not valid JSON: {error}"))?;
    let format = manifest_value
        .get("format")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if format != EXPORT_FORMAT {
        return Err("manifest.json is not a RustChamber export manifest.".into());
    }
    let version = manifest_value
        .get("version")
        .and_then(Value::as_u64)
        .ok_or("The export bundle manifest has no valid version.")?;
    if version > u64::from(EXPORT_VERSION) {
        return Err(format!(
            "This export bundle uses format version {version}, but this RustChamber only supports version {EXPORT_VERSION}. Update RustChamber to import it."
        ));
    }
    if version != u64::from(EXPORT_VERSION) {
        return Err(format!("Export bundle version {version} is not supported."));
    }

    let mut warnings = Vec::new();
    let mut data = SourceData::default();

    if let Some(text) = read_optional(&folder.join("settings.json"), &mut warnings) {
        match parse_source_settings(&text) {
            Ok((settings, legacy_secret)) => {
                data.has_legacy_secret |= legacy_secret;
                data.settings = Some(settings);
            }
            Err(error) => {
                return Err(format!(
                    "settings.json in the export bundle is damaged: {error}"
                ));
            }
        }
    }
    if let Some(text) = read_optional(&folder.join("workspace.json"), &mut warnings) {
        match parse_workspace_text(&text) {
            Ok(workspace) => data.workspace = Some(workspace),
            Err(error) => {
                return Err(format!(
                    "workspace.json in the export bundle is unusable: {}",
                    error.message()
                ));
            }
        }
    }
    if let Some(text) = read_optional(&folder.join("connections.json"), &mut warnings) {
        match parse_connections_text(&text) {
            Ok((connections, stripped)) => {
                data.passwords_stripped += stripped;
                data.connections = Some(connections);
            }
            Err(error) => {
                return Err(format!(
                    "connections.json in the export bundle is unusable: {}",
                    error.message()
                ));
            }
        }
    }
    if let Some(text) = read_optional(&folder.join("drafts.json"), &mut warnings) {
        match parse_drafts_text(&text) {
            Ok(drafts) => data.drafts = drafts,
            Err(error) => {
                return Err(format!(
                    "drafts.json in the export bundle is damaged: {error}"
                ));
            }
        }
    }
    read_snippets_dir(&folder.join("snippets"), &mut data.snippets, &mut warnings);
    data.snippets.sort_by(|left, right| {
        left.name
            .to_ascii_lowercase()
            .cmp(&right.name.to_ascii_lowercase())
    });
    inspect_extensions(folder, &mut data);

    Ok(LoadedSource {
        kind: SourceKind::Bundle,
        folder: folder.to_path_buf(),
        warnings,
        data,
    })
}

fn load_rustchamber_config(folder: &Path) -> Result<LoadedSource, String> {
    let mut warnings = Vec::new();
    let mut data = SourceData::default();

    if let Some(text) = read_optional(&folder.join("settings.json"), &mut warnings) {
        match parse_source_settings(&text) {
            Ok((settings, legacy_secret)) => {
                data.has_legacy_secret |= legacy_secret;
                data.settings = Some(settings);
            }
            Err(error) => warnings.push(format!(
                "settings.json could not be imported: {error}. Your local settings are unchanged."
            )),
        }
    }
    if let Some(text) = read_optional(&folder.join("workspace.json"), &mut warnings) {
        match parse_workspace_text(&text) {
            Ok(workspace) => data.workspace = Some(workspace),
            Err(VersionedError::Future(message)) => return Err(message),
            Err(VersionedError::Corrupt(error)) => warnings.push(format!(
                "workspace.json could not be imported: {error}. Projects and folders from it were skipped."
            )),
        }
    }
    if let Some(text) = read_optional(&folder.join("connections.json"), &mut warnings) {
        match parse_connections_text(&text) {
            Ok((connections, stripped)) => {
                data.passwords_stripped += stripped;
                data.connections = Some(connections);
            }
            Err(VersionedError::Future(message)) => return Err(message),
            Err(VersionedError::Corrupt(error)) => warnings.push(format!(
                "connections.json could not be imported: {error}. Saved connections from it were skipped."
            )),
        }
    }
    if let Some(text) = read_optional(&folder.join("drafts.json"), &mut warnings) {
        match parse_drafts_text(&text) {
            Ok(drafts) => data.drafts = drafts,
            Err(error) => warnings.push(format!(
                "drafts.json could not be imported: {error}. Drafts from it were skipped."
            )),
        }
    }
    inspect_extensions(folder, &mut data);

    Ok(LoadedSource {
        kind: SourceKind::RustChamberConfig,
        folder: folder.to_path_buf(),
        warnings,
        data,
    })
}

fn load_opencode(folder: &Path) -> Result<LoadedSource, String> {
    let mut warnings = Vec::new();
    let mut data = SourceData::default();
    let mut settings = SourceSettings::default();

    for name in ["opencode.json", "opencode.jsonc"] {
        let path = folder.join(name);
        if !path.is_file() {
            continue;
        }
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) => {
                warnings.push(format!("{name} could not be read: {error}."));
                continue;
            }
        };
        match parse_jsonc(&text) {
            Ok(value) => apply_opencode_config(&value, &mut settings, &mut warnings),
            Err(error) => warnings.push(format!(
                "{name} could not be parsed: {error}. It was skipped."
            )),
        }
    }

    let themes_dir = folder.join("themes");
    if themes_dir.is_dir() {
        let count = std::fs::read_dir(&themes_dir)
            .map(|entries| entries.flatten().count())
            .unwrap_or(0);
        if count > 0 {
            warnings.push(format!(
                "{count} custom theme file(s) in {} were not imported. RustChamber maps OpenCode themes only when the id is a built-in theme.",
                themes_dir.display()
            ));
        }
    }

    for dir in ["snippets", "snippet"] {
        read_snippets_dir(&folder.join(dir), &mut data.snippets, &mut warnings);
    }
    data.snippets.sort_by(|left, right| {
        left.name
            .to_ascii_lowercase()
            .cmp(&right.name.to_ascii_lowercase())
    });

    if settings.theme_slots.is_empty()
        && settings.unknown_themes.is_empty()
        && data.snippets.is_empty()
    {
        warnings.push(
            "No built-in theme selection or prompt snippets were found. OpenCode provider keys and opencode.json are never imported."
                .into(),
        );
    } else {
        warnings.push(
            "OpenCode provider credentials and opencode.json are never imported or modified."
                .into(),
        );
    }
    if !settings.theme_slots.is_empty() || !settings.unknown_themes.is_empty() {
        data.settings = Some(settings);
    }

    Ok(LoadedSource {
        kind: SourceKind::OpenCode,
        folder: folder.to_path_buf(),
        warnings,
        data,
    })
}

fn apply_opencode_config(value: &Value, settings: &mut SourceSettings, warnings: &mut Vec<String>) {
    let Some(object) = value.as_object() else {
        warnings.push("The OpenCode config is not a JSON object; it was skipped.".into());
        return;
    };
    let Some(theme_value) = object.get("theme") else {
        return;
    };
    match theme_value {
        Value::String(id) => map_partial_theme(id, None, settings, warnings),
        Value::Object(theme) => {
            for (key, dark) in [("dark", true), ("light", false)] {
                if let Some(Value::String(id)) = theme.get(key) {
                    map_partial_theme(id, Some(dark), settings, warnings);
                }
            }
        }
        _ => {}
    }
}

fn map_partial_theme(
    raw: &str,
    variant_hint: Option<bool>,
    settings: &mut SourceSettings,
    warnings: &mut Vec<String>,
) {
    let id = raw.trim();
    if id.is_empty() {
        return;
    }
    let slot = match variant_hint {
        Some(dark) => theme_store::theme_palette(id, dark)
            .is_some()
            .then(|| (dark, id.to_string())),
        None => {
            if theme_store::theme_palette(id, true).is_some() {
                Some((true, id.to_string()))
            } else if theme_store::theme_palette(id, false).is_some() {
                Some((false, id.to_string()))
            } else {
                None
            }
        }
    };
    match slot {
        Some(slot) => {
            if !settings.theme_slots.contains(&slot) {
                settings.theme_slots.push(slot);
            }
        }
        None => {
            if !settings.unknown_themes.iter().any(|known| known == id) {
                settings.unknown_themes.push(id.to_string());
                warnings.push(format!(
                    "Theme \"{id}\" does not match a built-in RustChamber theme and was skipped."
                ));
            }
        }
    }
}

fn load_openchamber(folder: &Path) -> Result<LoadedSource, String> {
    let mut warnings = Vec::new();
    let mut data = SourceData::default();
    let mut settings = SourceSettings::default();
    let mut scanned = 0usize;
    let mut unrecognized = Vec::new();

    let mut dirs: Vec<PathBuf> = vec![folder.to_path_buf()];
    for sub in ["config", "data", "settings"] {
        let dir = folder.join(sub);
        if dir.is_dir() {
            dirs.push(dir);
        }
    }
    let mut json_paths: Vec<PathBuf> = Vec::new();
    for dir in &dirs {
        let Ok(entries) = std::fs::read_dir(dir) else {
            continue;
        };
        let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
        paths.sort();
        for path in paths {
            if scanned >= MAX_SCAN_FILES {
                break;
            }
            let Ok(file_type) = std::fs::symlink_metadata(&path).map(|meta| meta.file_type())
            else {
                continue;
            };
            if !file_type.is_file() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            let lower = name.to_ascii_lowercase();
            if lower.ends_with(".db") || lower.ends_with(".sqlite") || lower.ends_with(".sqlite3") {
                scanned += 1;
                if unrecognized.len() < 20 {
                    unrecognized.push(name.to_string());
                }
                continue;
            }
            if lower == "package.json"
                || lower == "package-lock.json"
                || lower == "tsconfig.json"
                || lower.ends_with(".map")
            {
                continue;
            }
            if lower.ends_with(".json") || lower.ends_with(".jsonc") {
                scanned += 1;
                json_paths.push(path);
            }
        }
    }

    for path in json_paths {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("settings")
            .to_string();
        let Ok(text) = std::fs::read_to_string(&path) else {
            warnings.push(format!("{name} could not be read and was skipped."));
            continue;
        };
        let value = match parse_jsonc(&text) {
            Ok(value) => value,
            Err(error) => {
                warnings.push(format!(
                    "{name} could not be parsed: {error}. It was skipped."
                ));
                continue;
            }
        };
        let recognisable = apply_openchamber_json(&name, &value, &mut settings, &mut warnings);
        if !recognisable && unrecognized.len() < 20 {
            unrecognized.push(name);
        }
    }

    for dir in ["snippets", "snippet", "prompts"] {
        read_snippets_dir(&folder.join(dir), &mut data.snippets, &mut warnings);
    }
    data.snippets.sort_by(|left, right| {
        left.name
            .to_ascii_lowercase()
            .cmp(&right.name.to_ascii_lowercase())
    });
    inspect_extensions(folder, &mut data);

    data.unrecognized_files = unrecognized;
    if !data.unrecognized_files.is_empty() {
        warnings.push(format!(
            "OpenChamber import is best effort. These files were not understood and were not imported: {}.",
            data.unrecognized_files.join(", ")
        ));
    }
    if settings.theme_slots.is_empty()
        && settings.unknown_themes.is_empty()
        && data.snippets.is_empty()
        && settings.draft_starters.is_empty()
        && settings.hidden_providers.is_empty()
        && settings.keybindings.is_empty()
    {
        warnings.push(
            "No OpenChamber preferences, OpenCode theme, or prompt snippets could be read. OpenChamber databases and custom themes are not imported."
                .into(),
        );
    } else {
        warnings.push(
            "OpenChamber import is best effort: only built-in theme ids, prompt snippets, and RustChamber-compatible preference keys are read. Databases and custom themes are not imported."
                .into(),
        );
    }
    if !settings.theme_slots.is_empty()
        || !settings.unknown_themes.is_empty()
        || !settings.draft_starters.is_empty()
        || !settings.hidden_providers.is_empty()
        || !settings.keybindings.is_empty()
    {
        data.settings = Some(settings);
    }

    Ok(LoadedSource {
        kind: SourceKind::OpenChamber,
        folder: folder.to_path_buf(),
        warnings,
        data,
    })
}

/// Maps whatever recognizable keys an OpenChamber JSON file has onto our
/// source model. Returns `true` when at least one key was recognized.
fn apply_openchamber_json(
    name: &str,
    value: &Value,
    settings: &mut SourceSettings,
    warnings: &mut Vec<String>,
) -> bool {
    let Some(object) = value.as_object() else {
        return false;
    };
    let mut recognized = false;

    if name.to_ascii_lowercase().starts_with("opencode") && object.contains_key("theme") {
        apply_opencode_config(value, settings, warnings);
        recognized = true;
    }

    for (key, dark) in [
        ("darkTheme", Some(true)),
        ("dark_theme", Some(true)),
        ("lightTheme", Some(false)),
        ("light_theme", Some(false)),
        ("theme", None),
        ("themeId", None),
    ] {
        if let Some(Value::String(id)) = object.get(key) {
            map_partial_theme(id, dark, settings, warnings);
            recognized = true;
        }
    }
    if let Some(Value::Object(appearance)) = object.get("appearance") {
        for (key, dark) in [
            ("darkTheme", Some(true)),
            ("dark_theme", Some(true)),
            ("lightTheme", Some(false)),
            ("light_theme", Some(false)),
            ("theme", None),
        ] {
            if let Some(Value::String(id)) = appearance.get(key) {
                map_partial_theme(id, dark, settings, warnings);
                recognized = true;
            }
        }
    }
    for (key, target) in [
        ("draftStarters", 0usize),
        ("draft_starters", 0usize),
        ("hiddenProviders", 1usize),
        ("hidden_providers", 1usize),
    ] {
        if let Some(Value::Array(values)) = object.get(key) {
            recognized = true;
            for value in values {
                if let Some(text) = value
                    .as_str()
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                {
                    let list = if target == 0 {
                        &mut settings.draft_starters
                    } else {
                        &mut settings.hidden_providers
                    };
                    if !list.iter().any(|existing| existing == text) {
                        list.push(text.to_string());
                    }
                }
            }
        }
    }
    if let Some(Value::Object(bindings)) = object.get("keybindings") {
        recognized = true;
        for (id, value) in bindings {
            if let Some(text) = value.as_str() {
                settings.keybindings.insert(id.clone(), text.to_string());
            }
        }
    }
    recognized
}

fn read_optional(path: &Path, warnings: &mut Vec<String>) -> Option<String> {
    if !path.is_file() {
        return None;
    }
    match std::fs::read_to_string(path) {
        Ok(text) => Some(text),
        Err(error) => {
            warnings.push(format!(
                "{} could not be read: {error}.",
                path.file_name()
                    .and_then(|name| name.to_str())
                    .unwrap_or("File")
            ));
            None
        }
    }
}

// ---------------------------------------------------------------------------
// Source parsing and sanitising
// ---------------------------------------------------------------------------

enum VersionedError {
    Corrupt(String),
    Future(String),
}

impl VersionedError {
    fn message(&self) -> &str {
        match self {
            VersionedError::Corrupt(message) | VersionedError::Future(message) => message,
        }
    }
}

fn parse_workspace_text(text: &str) -> Result<WorkspaceStore, VersionedError> {
    let value: Value = serde_json::from_str(text)
        .map_err(|error| VersionedError::Corrupt(format!("not valid JSON: {error}")))?;
    if let Some(version) = value.get("version").and_then(Value::as_u64)
        && version > u64::from(WORKSPACE_VERSION)
    {
        return Err(VersionedError::Future(format!(
            "workspace.json was written by a newer RustChamber (workspace version {version}; this build supports up to version {WORKSPACE_VERSION}). Update RustChamber to import it."
        )));
    }
    let mut store: WorkspaceStore = serde_json::from_value(value).map_err(|error| {
        VersionedError::Corrupt(format!("unexpected workspace format: {error}"))
    })?;
    if store.version > WORKSPACE_VERSION {
        return Err(VersionedError::Future(format!(
            "workspace.json was written by a newer RustChamber (workspace version {}; this build supports up to version {WORKSPACE_VERSION}). Update RustChamber to import it.",
            store.version
        )));
    }
    store.version = WORKSPACE_VERSION;
    Ok(store)
}

fn parse_connections_text(text: &str) -> Result<(ConnectionsStore, usize), VersionedError> {
    let value: Value = serde_json::from_str(text)
        .map_err(|error| VersionedError::Corrupt(format!("not valid JSON: {error}")))?;
    if let Some(version) = value.get("version").and_then(Value::as_u64)
        && version > u64::from(CONNECTIONS_VERSION)
    {
        return Err(VersionedError::Future(format!(
            "connections.json was written by a newer RustChamber (connections version {version}; this build supports up to version {CONNECTIONS_VERSION}). Update RustChamber to import it."
        )));
    }
    let mut store: ConnectionsStore = serde_json::from_value(value).map_err(|error| {
        VersionedError::Corrupt(format!("unexpected connections format: {error}"))
    })?;
    if store.version > CONNECTIONS_VERSION {
        return Err(VersionedError::Future(format!(
            "connections.json was written by a newer RustChamber (connections version {}; this build supports up to version {CONNECTIONS_VERSION}). Update RustChamber to import it.",
            store.version
        )));
    }
    store.version = CONNECTIONS_VERSION;
    if store
        .active
        .as_ref()
        .is_some_and(|id| !store.connections.iter().any(|entry| &entry.id == id))
    {
        store.active = None;
    }
    let mut stripped = 0usize;
    for connection in &mut store.connections {
        if connection.password.take().is_some() {
            stripped += 1;
        }
    }
    Ok((store, stripped))
}

fn parse_drafts_text(text: &str) -> Result<HashMap<String, String>, String> {
    let store: DraftStore =
        serde_json::from_str(text).map_err(|error| format!("not valid JSON: {error}"))?;
    Ok(store
        .drafts
        .into_iter()
        .filter(|(key, value)| !key.trim().is_empty() && !value.trim().is_empty())
        .collect())
}

fn parse_source_settings(text: &str) -> Result<(SourceSettings, bool), String> {
    let value: Value =
        serde_json::from_str(text).map_err(|error| format!("not valid JSON: {error}"))?;
    let object = value
        .as_object()
        .ok_or("settings must be a JSON object")?
        .clone();
    let settings: Settings = serde_json::from_value(value)
        .map_err(|error| format!("unexpected settings format: {error}"))?;
    let mut source = SourceSettings::default();
    if object.contains_key("appearance") {
        source.appearance = Some(settings.appearance.clone());
    }
    if object.contains_key("accent") {
        source.accent = Some(settings.accent.clone());
    }
    if object.contains_key("sidebar_width") {
        source.sidebar_width = Some(settings.sidebar_width);
    }
    if object.contains_key("zone_width") {
        source.zone_width = Some(settings.zone_width);
    }
    if object.contains_key("bottom_height") {
        source.bottom_height = Some(settings.bottom_height);
    }
    if object.contains_key("draft_starters") {
        source.draft_starters = settings.draft_starters.clone();
    }
    if object.contains_key("hidden_providers") {
        source.hidden_providers = settings.hidden_providers.clone();
    }
    if object.contains_key("keybindings") {
        source.keybindings = settings.keybindings.clone();
    }
    let legacy_secret = settings
        .endpoint
        .as_deref()
        .is_some_and(|value| !value.trim().is_empty())
        || settings
            .password
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty());
    Ok((source, legacy_secret))
}

fn valid_snippet_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 80
        && name
            .chars()
            .next()
            .is_some_and(|character| character.is_ascii_alphanumeric())
        && name.chars().all(|character| {
            character.is_ascii_alphanumeric() || character == '_' || character == '-'
        })
}

fn push_snippet(snippets: &mut Vec<SourceSnippet>, snippet: SourceSnippet) {
    if let Some(existing) = snippets
        .iter_mut()
        .find(|existing| existing.name.eq_ignore_ascii_case(&snippet.name))
    {
        *existing = snippet;
    } else {
        snippets.push(snippet);
    }
}

fn read_snippets_dir(dir: &Path, out: &mut Vec<SourceSnippet>, warnings: &mut Vec<String>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let mut paths = Vec::new();
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_file() {
            continue;
        }
        let path = entry.path();
        if !path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("md"))
        {
            continue;
        }
        paths.push(path);
    }
    paths.sort();
    for path in paths {
        let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
            warnings.push(format!(
                "Snippet \"{file_name}\" was ignored because its name is not valid UTF-8."
            ));
            continue;
        };
        if !valid_snippet_name(stem) {
            warnings.push(format!(
                "Snippet \"{file_name}\" was ignored: names may only use letters, digits, `_` and `-` (up to 80 characters)."
            ));
            continue;
        }
        let size = std::fs::metadata(&path).map(|meta| meta.len()).unwrap_or(0);
        if size > MAX_SNIPPET_BYTES {
            warnings.push(format!(
                "Snippet \"{file_name}\" was ignored because it is larger than 256 KiB."
            ));
            continue;
        }
        match std::fs::read_to_string(&path) {
            Ok(content) => push_snippet(
                out,
                SourceSnippet {
                    name: stem.to_string(),
                    content,
                },
            ),
            Err(error) => {
                warnings.push(format!(
                    "Snippet \"{file_name}\" could not be read: {error}."
                ));
            }
        }
    }
}

fn parse_jsonc(text: &str) -> Result<Value, String> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let stripped = strip_jsonc(text);
    serde_json::from_str(&stripped).map_err(|error| error.to_string())
}

fn strip_jsonc(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut index = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    while index < chars.len() {
        let current = chars[index];
        if in_string {
            out.push(current);
            if escaped {
                escaped = false;
            } else if current == '\\' {
                escaped = true;
            } else if current == '"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        if current == '"' {
            in_string = true;
            out.push(current);
            index += 1;
            continue;
        }
        if current == '/' && chars.get(index + 1) == Some(&'/') {
            index += 2;
            while index < chars.len() && chars[index] != '\n' {
                index += 1;
            }
            continue;
        }
        if current == '/' && chars.get(index + 1) == Some(&'*') {
            index += 2;
            while index + 1 < chars.len() && !(chars[index] == '*' && chars[index + 1] == '/') {
                index += 1;
            }
            index = (index + 2).min(chars.len());
            continue;
        }
        out.push(current);
        index += 1;
    }
    strip_trailing_commas(&out)
}

fn strip_trailing_commas(input: &str) -> String {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut index = 0usize;
    let mut in_string = false;
    let mut escaped = false;
    while index < chars.len() {
        let current = chars[index];
        if in_string {
            out.push(current);
            if escaped {
                escaped = false;
            } else if current == '\\' {
                escaped = true;
            } else if current == '"' {
                in_string = false;
            }
            index += 1;
            continue;
        }
        if current == '"' {
            in_string = true;
            out.push(current);
            index += 1;
            continue;
        }
        if current == ',' {
            let mut next = index + 1;
            while next < chars.len() && chars[next].is_whitespace() {
                next += 1;
            }
            if next < chars.len() && matches!(chars[next], '}' | ']') {
                index += 1;
                continue;
            }
        }
        out.push(current);
        index += 1;
    }
    out
}

// ---------------------------------------------------------------------------
// Planning
// ---------------------------------------------------------------------------

struct PlanBuilder {
    items: Vec<PlanItem>,
    warnings: Vec<String>,
}

impl PlanBuilder {
    fn item(&mut self, group: &'static str, label: impl Into<String>, action: PlanAction) {
        self.items.push(PlanItem {
            group,
            label: label.into(),
            action,
        });
    }

    fn warn(&mut self, message: impl Into<String>) {
        let message = message.into();
        if !self.warnings.iter().any(|existing| existing == &message) {
            self.warnings.push(message);
        }
    }
}

fn group_rank(group: &str) -> u8 {
    match group {
        "Appearance" => 0,
        "Settings" => 1,
        "Projects" => 2,
        "Folders" => 3,
        "Prompts" => 4,
        "Connections" => 5,
        "Extensions" => 6,
        _ => 7,
    }
}

/// Builds an additive import plan. Pure: reads no files and does not modify state.
pub fn plan(source: &LoadedSource, current: &CurrentState, options: &ImportOptions) -> ImportPlan {
    let mut builder = PlanBuilder {
        items: Vec::new(),
        warnings: source.warnings.clone(),
    };

    if source.data.passwords_stripped > 0 {
        builder.warn(format!(
            "{} saved password(s) in the source were ignored. Passwords are never imported; enter them in Settings › General after importing.",
            source.data.passwords_stripped
        ));
    }
    if source.data.has_legacy_secret {
        builder.warn(
            "The legacy server endpoint and password in the source settings were ignored. Use Settings › General to add a server connection.",
        );
    }

    let mut merge = MergeResult::default();

    // Connections first: workspace projects on remote servers are remapped to
    // the local connection ids that survive in this workspace.
    let (connections, connection_map) = match source.data.connections.as_ref() {
        Some(connections) => {
            merge_connections(connections, &current.connections, now_ms(), &mut builder)
        }
        None => (None, HashMap::new()),
    };
    merge.connections = connections;

    if let Some(workspace) = source.data.workspace.as_ref() {
        merge.workspace = merge_workspace(
            workspace,
            &current.workspace,
            &connection_map,
            options,
            now_ms(),
            &mut builder,
        );
    }

    if let Some(settings) = source.data.settings.as_ref() {
        merge.settings = merge_settings(settings, &current.settings, options, &mut builder);
    }

    merge.drafts = merge_drafts(
        source.data.workspace.as_ref(),
        &source.data.drafts,
        &current.drafts,
        options,
        &mut builder,
    );

    merge.snippets = merge_snippets(
        &source.data.snippets,
        &current.existing_snippets,
        options,
        &mut builder,
    );

    if let Some(path) = &source.data.extensions_path {
        builder.item(
            "Extensions",
            format!("Extensions ({})", source.data.extensions_count),
            PlanAction::Skip("Not imported; extensions are machine-specific".into()),
        );
        builder.warn(format!(
            "Extensions were not imported ({} entries in {}). Reinstall them from Settings › Extensions on this machine.",
            source.data.extensions_count,
            path.display()
        ));
    }

    merge.changed = merge.settings.is_some()
        || merge.workspace.is_some()
        || merge.connections.is_some()
        || merge.drafts.is_some()
        || !merge.snippets.is_empty();

    let mut items = builder.items;
    items.sort_by_key(|item| group_rank(item.group));
    ImportPlan {
        detected: source.kind,
        source_folder: source.folder.clone(),
        items,
        warnings: builder.warnings,
        options: options.clone(),
        source: source.clone(),
        merge,
    }
}

fn merge_connections(
    source: &ConnectionsStore,
    current: &ConnectionsStore,
    now: f64,
    builder: &mut PlanBuilder,
) -> (Option<ConnectionsStore>, HashMap<String, String>) {
    let mut map: HashMap<String, String> = HashMap::new();
    let mut merged = current.clone();
    let mut changed = false;
    let mut used_ids: HashSet<String> = current
        .connections
        .iter()
        .map(|connection| connection.id.clone())
        .collect();

    for src in &source.connections {
        let target_label = if src.name.trim().is_empty() {
            connection_fallback_name(src.kind, &src.endpoint, &src.ssh)
        } else {
            src.name.trim().to_string()
        };
        let label = format!("Connection \"{target_label}\"");

        let (kind, endpoint, ssh, remote_directory) = match src.kind {
            ConnectionKind::Endpoint => {
                let endpoint = src.endpoint.trim().to_string();
                if let Err(error) = rchamber_api::ClientConfig::new(&endpoint) {
                    builder.item(
                        "Connections",
                        label,
                        PlanAction::Skip(format!("Invalid server URL: {error}")),
                    );
                    builder.warn(format!(
                        "Connection \"{target_label}\" was skipped: {error}."
                    ));
                    continue;
                }
                (
                    ConnectionKind::Endpoint,
                    endpoint,
                    String::new(),
                    String::new(),
                )
            }
            ConnectionKind::Ssh => {
                let ssh = src.ssh.trim().to_string();
                if let Err(error) = rchamber_api::parse_target(&ssh) {
                    builder.item(
                        "Connections",
                        label,
                        PlanAction::Skip(format!("Invalid SSH target: {error}")),
                    );
                    builder.warn(format!(
                        "Connection \"{target_label}\" was skipped: {error}."
                    ));
                    continue;
                }
                (
                    ConnectionKind::Ssh,
                    String::new(),
                    ssh,
                    src.remote_directory.trim().to_string(),
                )
            }
        };

        let is_same = |connection: &SavedConnection| match kind {
            ConnectionKind::Endpoint => {
                connection.kind == ConnectionKind::Endpoint
                    && connection.endpoint.trim() == endpoint
            }
            ConnectionKind::Ssh => {
                connection.kind == ConnectionKind::Ssh && connection.ssh.trim() == ssh
            }
        };
        if let Some(existing) = current
            .connections
            .iter()
            .find(|connection| is_same(connection))
        {
            builder.item(
                "Connections",
                label,
                PlanAction::Skip("Already saved".into()),
            );
            if !src.id.trim().is_empty() {
                map.entry(src.id.clone())
                    .or_insert_with(|| existing.id.clone());
            }
            continue;
        }
        if let Some(existing) = merged
            .connections
            .iter()
            .find(|connection| is_same(connection))
        {
            builder.item(
                "Connections",
                label,
                PlanAction::Skip("Duplicate in source".into()),
            );
            if !src.id.trim().is_empty() {
                map.entry(src.id.clone())
                    .or_insert_with(|| existing.id.clone());
            }
            continue;
        }
        if current.read_only {
            builder.item(
                "Connections",
                label,
                PlanAction::Skip("Connections file is read-only; fix or remove it first".into()),
            );
            continue;
        }

        let id = if !src.id.trim().is_empty() && used_ids.insert(src.id.clone()) {
            src.id.clone()
        } else {
            let id = fresh_connection_id(&used_ids, now);
            used_ids.insert(id.clone());
            id
        };
        let name = if src.name.trim().is_empty() {
            connection_fallback_name(kind, &endpoint, &ssh)
        } else {
            src.name.trim().to_string()
        };
        let entry = SavedConnection {
            id: id.clone(),
            name,
            kind,
            endpoint,
            ssh,
            remote_directory,
            password: None,
            created_at: if src.created_at.is_finite() && src.created_at > 0.0 {
                src.created_at
            } else {
                now
            },
            last_used: 0.0,
        };
        if !src.id.trim().is_empty() {
            map.entry(src.id.clone()).or_insert_with(|| id.clone());
        }
        merged.connections.push(entry);
        changed = true;
        builder.item("Connections", label, PlanAction::Add);
        if kind == ConnectionKind::Endpoint {
            builder.warn(format!(
                "Connection \"{target_label}\" was imported without a password. Enter the password in Settings › General before connecting."
            ));
        }
    }

    if !source.connections.is_empty() {
        builder.item(
            "Connections",
            "Active server",
            PlanAction::Skip(
                "Keeps your current server; imported connections never connect automatically"
                    .into(),
            ),
        );
    }

    if changed {
        merged.active = current.active.clone();
        (Some(merged), map)
    } else {
        (None, map)
    }
}

fn fresh_connection_id(used: &HashSet<String>, now: f64) -> String {
    let stamp = now.max(0.0) as u64;
    let mut sequence = 0u64;
    loop {
        let candidate = format!("conn:{stamp}:{sequence}");
        if !used.contains(&candidate) {
            return candidate;
        }
        sequence += 1;
    }
}

fn connection_fallback_name(kind: ConnectionKind, endpoint: &str, ssh: &str) -> String {
    match kind {
        ConnectionKind::Endpoint => {
            let without_scheme = endpoint
                .split_once("://")
                .map(|(_, rest)| rest)
                .unwrap_or(endpoint);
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
        ConnectionKind::Ssh => rchamber_api::parse_target(ssh)
            .map(|target| target.summary())
            .unwrap_or_else(|_| "SSH server".into()),
    }
}

fn fresh_folder_id(store: &WorkspaceStore, now: f64) -> String {
    let stamp = now.max(0.0) as u64;
    let mut sequence = 0u64;
    loop {
        let candidate = format!("folder:{stamp}:{sequence}");
        if !store.folders.iter().any(|folder| folder.id == candidate)
            && !store.folder_sessions.contains_key(&candidate)
        {
            return candidate;
        }
        sequence += 1;
    }
}

fn merge_workspace(
    source: &WorkspaceStore,
    current: &WorkspaceStore,
    connection_map: &HashMap<String, String>,
    options: &ImportOptions,
    now: f64,
    builder: &mut PlanBuilder,
) -> Option<WorkspaceStore> {
    let mut merged = current.clone();
    let mut changed = false;
    let mut project_map: HashMap<String, String> = HashMap::new();
    let mut added_projects: Vec<String> = Vec::new();

    for src in &source.projects {
        let display = if src.name.trim().is_empty() {
            src.canonical.clone()
        } else {
            src.name.trim().to_string()
        };
        let label_name = src
            .name_override
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty())
            .unwrap_or(&display)
            .to_string();
        let label = format!("Project \"{label_name}\"");
        let canonical = rchamber_app::workspace::normalize_path(&src.canonical);
        if canonical.is_empty() {
            builder.item(
                "Projects",
                label,
                PlanAction::Skip("Project has no folder path".into()),
            );
            continue;
        }

        let mut server: Option<String> = None;
        if let Some(src_server) = src
            .server
            .as_deref()
            .map(str::trim)
            .filter(|value| !value.is_empty() && *value != rchamber_app::LOCAL_SERVER_KEY)
        {
            if let Some(local_id) = connection_map.get(src_server) {
                server = Some(local_id.clone());
            } else {
                builder.warn(format!(
                    "Project \"{label_name}\" belonged to a server connection that is not in the source. It was remapped to the local server."
                ));
            }
        }

        if let Some(existing) = merged.projects.iter().find(|project| {
            rchamber_app::workspace::paths_match(&project.canonical, &canonical)
                && project.server == server
        }) {
            if !src.id.trim().is_empty() {
                project_map.insert(src.id.clone(), existing.id.clone());
            }
            builder.item(
                "Projects",
                label,
                PlanAction::Skip("Already in your workspace".into()),
            );
            continue;
        }

        let path_exists = Path::new(&canonical).is_dir();
        if server.is_none() && !path_exists && !options.keep_missing_paths {
            builder.item(
                "Projects",
                label,
                PlanAction::Skip("Path not found on this machine".into()),
            );
            continue;
        }

        let base_id = match &server {
            Some(server) => format!("dir:{server}:{canonical}"),
            None => format!("dir:{canonical}"),
        };
        let mut id = base_id.clone();
        let mut suffix = 2u32;
        while merged.projects.iter().any(|project| project.id == id) {
            id = format!("{base_id}#{suffix}");
            suffix += 1;
        }
        let name = if src.name.trim().is_empty() {
            Path::new(&canonical)
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| canonical.clone())
        } else {
            src.name.trim().to_string()
        };
        let entry = ProjectEntry {
            id: id.clone(),
            canonical: canonical.clone(),
            name,
            name_override: src
                .name_override
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string),
            color: src
                .color
                .as_deref()
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_string),
            hidden: src.hidden,
            added_at: if src.added_at.is_finite() && src.added_at > 0.0 {
                src.added_at
            } else {
                now
            },
            server: server.clone(),
        };
        if !src.id.trim().is_empty() {
            project_map.insert(src.id.clone(), id.clone());
        }
        added_projects.push(id.clone());
        merged.projects.push(entry);
        changed = true;
        builder.item("Projects", label, PlanAction::Add);
        if server.is_none() && !path_exists {
            builder.warn(format!(
                "Project \"{label_name}\" was added even though {canonical} does not exist on this machine."
            ));
        }
    }

    if !added_projects.is_empty() {
        let mut desired: Vec<String> = Vec::new();
        for src_id in &source.order {
            if let Some(local_id) = project_map.get(src_id)
                && added_projects.contains(local_id)
                && !desired.contains(local_id)
            {
                desired.push(local_id.clone());
            }
        }
        for id in &added_projects {
            if !desired.contains(id) {
                desired.push(id.clone());
            }
        }
        let mut appended = 0usize;
        for id in desired {
            if !merged.order.contains(&id) {
                merged.order.push(id);
                appended += 1;
            }
        }
        if appended > 0 {
            builder.item(
                "Projects",
                format!("Project order ({appended} new)"),
                PlanAction::Add,
            );
        }
    }

    if let Some(src_active) = source
        .active_project_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
    {
        let current_active = merged
            .active_project_id
            .clone()
            .filter(|id| merged.projects.iter().any(|project| &project.id == id));
        if let Some(current_active) = current_active {
            let name = merged
                .projects
                .iter()
                .find(|project| project.id == current_active)
                .map(|project| project.display_name().to_string())
                .unwrap_or(current_active);
            builder.item(
                "Projects",
                "Active project",
                PlanAction::Skip(format!("Keeps your active project \"{name}\"")),
            );
        } else if let Some(local_id) = project_map.get(src_active) {
            let name = merged
                .projects
                .iter()
                .find(|project| &project.id == local_id)
                .map(|project| project.display_name().to_string())
                .unwrap_or_else(|| local_id.clone());
            merged.active_project_id = Some(local_id.clone());
            changed = true;
            builder.item(
                "Projects",
                format!("Active project: \"{name}\""),
                PlanAction::Replace,
            );
        } else {
            builder.item(
                "Projects",
                "Active project",
                PlanAction::Skip("Source active project was not imported".into()),
            );
        }
    }

    let mut folder_map: HashMap<String, String> = HashMap::new();
    for src_folder in &source.folders {
        let Some(local_project) = project_map.get(&src_folder.project_id) else {
            continue;
        };
        let project_name = merged
            .projects
            .iter()
            .find(|project| &project.id == local_project)
            .map(|project| project.display_name().to_string())
            .unwrap_or_else(|| local_project.clone());
        let name = src_folder.name.trim();
        let name = if name.is_empty() { "New folder" } else { name };
        let label = format!("Folder \"{name}\" in \"{project_name}\"");
        let exists = merged.folders.iter().any(|folder| {
            &folder.project_id == local_project && folder.name.trim().eq_ignore_ascii_case(name)
        });
        if exists {
            builder.item(
                "Folders",
                label,
                PlanAction::Skip("Folder already exists".into()),
            );
            continue;
        }
        let source_id = src_folder.id.trim();
        let id = if !source_id.is_empty()
            && !merged.folders.iter().any(|folder| folder.id == source_id)
            && !merged.folder_sessions.contains_key(source_id)
        {
            source_id.to_string()
        } else {
            fresh_folder_id(&merged, now)
        };
        merged.folders.push(SessionFolder {
            id: id.clone(),
            project_id: local_project.clone(),
            name: name.to_string(),
            collapsed: src_folder.collapsed,
        });
        if !source_id.is_empty() {
            folder_map.insert(source_id.to_string(), id);
        }
        changed = true;
        builder.item("Folders", label, PlanAction::Add);
    }

    if !folder_map.is_empty() {
        let mut source_folder_ids: Vec<&String> = source.folder_sessions.keys().collect();
        source_folder_ids.sort();
        let mut total_added = 0usize;
        for src_folder_id in source_folder_ids {
            let Some(new_folder_id) = folder_map.get(src_folder_id) else {
                continue;
            };
            let Some(sessions) = source.folder_sessions.get(src_folder_id) else {
                continue;
            };
            for session in sessions {
                let session = session.trim();
                if session.is_empty() {
                    continue;
                }
                let already_assigned = merged
                    .folder_sessions
                    .values()
                    .any(|list| list.iter().any(|existing| existing == session));
                if already_assigned {
                    continue;
                }
                merged
                    .folder_sessions
                    .entry(new_folder_id.clone())
                    .or_default()
                    .push(session.to_string());
                changed = true;
                total_added += 1;
            }
        }
        if total_added > 0 {
            builder.item(
                "Folders",
                format!("Folder sessions ({total_added})"),
                PlanAction::Add,
            );
        }
    }

    if options.include_drafts {
        let mut targets: Vec<(&String, &String)> = source.new_session_drafts.iter().collect();
        targets.sort_by(|left, right| left.0.cmp(right.0));
        for (target, text) in targets {
            if text.trim().is_empty() {
                continue;
            }
            let local_target = if target == CHATS_TARGET {
                Some(CHATS_TARGET.to_string())
            } else {
                project_map.get(target).cloned()
            };
            let Some(local_target) = local_target else {
                builder.item(
                    "Prompts",
                    "New-session draft",
                    PlanAction::Skip("Project was not imported".into()),
                );
                continue;
            };
            let label = if local_target == CHATS_TARGET {
                "New-session draft for Chats".to_string()
            } else {
                let project_name = merged
                    .projects
                    .iter()
                    .find(|project| project.id == local_target)
                    .map(|project| project.display_name().to_string())
                    .unwrap_or_else(|| local_target.clone());
                format!("New-session draft for \"{project_name}\"")
            };
            match merged.new_session_drafts.entry(local_target) {
                std::collections::hash_map::Entry::Occupied(_) => {
                    builder.item(
                        "Prompts",
                        label,
                        PlanAction::Skip("Keeps your local draft".into()),
                    );
                }
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert(text.clone());
                    changed = true;
                    builder.item("Prompts", label, PlanAction::Add);
                }
            }
        }
    }

    changed.then_some(merged)
}

fn merge_settings(
    source: &SourceSettings,
    current: &Settings,
    options: &ImportOptions,
    builder: &mut PlanBuilder,
) -> Option<Settings> {
    let mut merged = current.clone();
    let mut changed = false;

    let has_partial =
        source.appearance.is_none() && (!source.theme_slots.is_empty() || source.accent.is_some());
    for unknown in &source.unknown_themes {
        builder.item(
            "Appearance",
            format!("Theme \"{unknown}\""),
            PlanAction::Skip("Not a built-in RustChamber theme".into()),
        );
    }
    if source.appearance.is_some() || has_partial {
        let mut candidate = current.appearance.clone();
        let mut accent = current.accent.clone();
        let mut valid = false;
        let mut label = "Theme, accent, fonts and layout".to_string();
        let replace = options.replace_appearance;

        if let Some(src_appearance) = source.appearance.as_ref() {
            valid = true;
            if replace {
                let mut next = src_appearance.clone();
                let dark_raw = next.dark_theme.trim().to_string();
                if theme_store::theme_palette(&dark_raw, true).is_some() {
                    next.dark_theme = dark_raw;
                } else {
                    let fallback =
                        if theme_store::theme_palette(&current.appearance.dark_theme, true)
                            .is_some()
                        {
                            current.appearance.dark_theme.clone()
                        } else {
                            ThemeSettings::default().dark_theme
                        };
                    builder.warn(format!(
                        "Theme \"{}\" is not a built-in dark theme; kept your current dark theme.",
                        next.dark_theme.trim()
                    ));
                    next.dark_theme = fallback;
                }
                let light_raw = next.light_theme.trim().to_string();
                if theme_store::theme_palette(&light_raw, false).is_some() {
                    next.light_theme = light_raw;
                } else {
                    let fallback =
                        if theme_store::theme_palette(&current.appearance.light_theme, false)
                            .is_some()
                        {
                            current.appearance.light_theme.clone()
                        } else {
                            ThemeSettings::default().light_theme
                        };
                    builder.warn(format!(
                        "Theme \"{}\" is not a built-in light theme; kept your current light theme.",
                        next.light_theme.trim()
                    ));
                    next.light_theme = fallback;
                }
                next.normalize();
                candidate = next;
            } else {
                candidate = src_appearance.clone();
            }
        } else {
            let mut slot_names = Vec::new();
            for (dark, id) in &source.theme_slots {
                let id = id.trim();
                let is_valid = theme_store::theme_palette(id, *dark).is_some();
                if !is_valid {
                    continue;
                }
                if *dark {
                    candidate.dark_theme = id.to_string();
                } else {
                    candidate.light_theme = id.to_string();
                }
                let name = theme_store::theme_name(id).unwrap_or_else(|| id.to_string());
                slot_names.push(format!(
                    "{name} ({} theme)",
                    if *dark { "dark" } else { "light" }
                ));
                valid = true;
            }
            if valid {
                candidate.normalize();
            }
            if !slot_names.is_empty() {
                label = format!("Theme: {}", slot_names.join(", "));
            } else if source.accent.is_some() {
                label = "Accent color".into();
            }
        }

        if replace && let Some(accent_source) = &source.accent {
            match accent_source {
                None => {
                    accent = None;
                    valid = true;
                }
                Some(raw) => {
                    let trimmed = raw.trim();
                    if trimmed.is_empty() {
                        accent = None;
                        valid = true;
                    } else if theme::accent_color(trimmed).is_some() {
                        accent = Some(trimmed.to_string());
                        valid = true;
                    } else {
                        builder.warn(format!(
                            "Accent \"{raw}\" is not a valid #RRGGBB color; kept your current accent."
                        ));
                        builder.item(
                            "Appearance",
                            "Accent color",
                            PlanAction::Skip(format!("\"{raw}\" is not a valid color")),
                        );
                    }
                }
            }
        }

        if valid {
            if !replace {
                builder.item(
                    "Appearance",
                    label,
                    PlanAction::Skip("Replace appearance is off".into()),
                );
            } else if candidate == current.appearance && accent == current.accent {
                builder.item(
                    "Appearance",
                    label,
                    PlanAction::Skip("Already matches your appearance".into()),
                );
            } else {
                merged.appearance = candidate;
                merged.accent = accent;
                changed = true;
                builder.item("Appearance", label, PlanAction::Replace);
            }
        }
    }

    if let Some(value) = merge_size(
        builder,
        "Sidebar width",
        source.sidebar_width,
        current.sidebar_width,
        SIDEBAR_WIDTH_RANGE,
    ) {
        merged.sidebar_width = value;
        changed = true;
    }
    if let Some(value) = merge_size(
        builder,
        "Secondary panel width",
        source.zone_width,
        current.zone_width,
        ZONE_WIDTH_RANGE,
    ) {
        merged.zone_width = value;
        changed = true;
    }
    if let Some(value) = merge_size(
        builder,
        "Bottom panel height",
        source.bottom_height,
        current.bottom_height,
        BOTTOM_HEIGHT_RANGE,
    ) {
        merged.bottom_height = value;
        changed = true;
    }

    let mut added_hidden = 0usize;
    for provider in &source.hidden_providers {
        let provider = provider.trim();
        if provider.is_empty() {
            continue;
        }
        if !merged
            .hidden_providers
            .iter()
            .any(|existing| existing == provider)
        {
            merged.hidden_providers.push(provider.to_string());
            added_hidden += 1;
        }
    }
    if added_hidden > 0 {
        changed = true;
        builder.item(
            "Settings",
            format!("Hidden providers (+{added_hidden})"),
            PlanAction::Add,
        );
    } else if source
        .hidden_providers
        .iter()
        .any(|provider| !provider.trim().is_empty())
    {
        builder.item(
            "Settings",
            "Hidden providers",
            PlanAction::Skip("Already hidden".into()),
        );
    }

    let mut added_starters = 0usize;
    for starter in &source.draft_starters {
        let starter = starter.trim();
        if starter.is_empty() {
            continue;
        }
        if !merged
            .draft_starters
            .iter()
            .any(|existing| existing == starter)
        {
            merged.draft_starters.push(starter.to_string());
            added_starters += 1;
        }
    }
    if added_starters > 0 {
        changed = true;
        builder.item(
            "Prompts",
            format!("Draft starters (+{added_starters})"),
            PlanAction::Add,
        );
    } else if source
        .draft_starters
        .iter()
        .any(|starter| !starter.trim().is_empty())
    {
        builder.item(
            "Prompts",
            "Draft starters",
            PlanAction::Skip("Already present".into()),
        );
    }

    if !source.keybindings.is_empty() {
        // Surface-scoped keymaps are not imported; global bindings only.
        let keymap = Keymap::from_settings(&current.keybindings, &current.key_surfaces);
        let mut chords: HashMap<String, String> = HashMap::new();
        for command in Command::ALL {
            chords.insert(
                keymap.binding(command).text().to_ascii_lowercase(),
                command.id().to_string(),
            );
        }
        for (id, text) in &source.keybindings {
            let Some(command) = Command::from_id(id) else {
                builder.warn(format!(
                    "Shortcut \"{id}\" is not a RustChamber command and was skipped."
                ));
                builder.item(
                    "Settings",
                    format!("Shortcut \"{id}\""),
                    PlanAction::Skip("Unknown command".into()),
                );
                continue;
            };
            let label = format!("Shortcut: {}", command.label());
            let Some(binding) = Binding::parse(text) else {
                builder.warn(format!(
                    "Shortcut \"{}\" in the source has an invalid key combination and was skipped.",
                    command.label()
                ));
                builder.item(
                    "Settings",
                    label,
                    PlanAction::Skip("Invalid key combination".into()),
                );
                continue;
            };
            let typed = binding.text();
            if merged.keybindings.contains_key(id) {
                builder.item(
                    "Settings",
                    label,
                    PlanAction::Skip("Keeps your local shortcut".into()),
                );
                continue;
            }
            let current_binding = keymap.binding(command);
            if current_binding == binding {
                builder.item(
                    "Settings",
                    label,
                    PlanAction::Skip("Already your shortcut".into()),
                );
                continue;
            }
            let chord = typed.to_ascii_lowercase();
            if let Some(owner) = chords.get(&chord)
                && owner != id
            {
                let owner_label = Command::ALL
                    .iter()
                    .find(|command| command.id() == owner)
                    .map(|command| command.label())
                    .unwrap_or(owner.as_str());
                builder.warn(format!(
                    "Shortcut \"{}\" ({typed}) conflicts with \"{owner_label}\" and was skipped; your local shortcut was kept.",
                    command.label()
                ));
                builder.item(
                    "Settings",
                    label,
                    PlanAction::Skip(format!("Conflicts with \"{owner_label}\"")),
                );
                continue;
            }
            let old_chord = current_binding.text().to_ascii_lowercase();
            if chords.get(&old_chord).is_some_and(|owner| owner == id) {
                chords.remove(&old_chord);
            }
            chords.insert(chord, id.clone());
            merged.keybindings.insert(id.clone(), typed.clone());
            changed = true;
            builder.item("Settings", format!("{label} → {typed}"), PlanAction::Add);
        }
    }

    changed.then_some(merged)
}

fn merge_size(
    builder: &mut PlanBuilder,
    name: &str,
    source: Option<f32>,
    current: f32,
    range: (f32, f32),
) -> Option<f32> {
    let source = source?;
    if !source.is_finite() || source <= 0.0 {
        builder.warn(format!(
            "{name} in the source is not a valid size; kept yours."
        ));
        builder.item(
            "Settings",
            name.to_string(),
            PlanAction::Skip("Invalid size".into()),
        );
        return None;
    }
    let clamped = source.clamp(range.0, range.1);
    if (clamped - source).abs() > 0.01 {
        builder.warn(format!(
            "{name} was adjusted from {source:.0}px to {clamped:.0}px to fit the allowed range."
        ));
    }
    if (clamped - current).abs() < 0.01 {
        builder.item(
            "Settings",
            name.to_string(),
            PlanAction::Skip("Already matches your layout".into()),
        );
        None
    } else {
        builder.item(
            "Settings",
            format!("{name}: {current:.0}px → {clamped:.0}px"),
            PlanAction::Replace,
        );
        Some(clamped)
    }
}

fn merge_drafts(
    source_workspace: Option<&WorkspaceStore>,
    source_drafts: &HashMap<String, String>,
    current: &HashMap<String, String>,
    options: &ImportOptions,
    builder: &mut PlanBuilder,
) -> Option<HashMap<String, String>> {
    let workspace_drafts = source_workspace
        .map(|workspace| workspace.new_session_drafts.len())
        .unwrap_or(0);
    let total = workspace_drafts + source_drafts.len();
    if total == 0 {
        return None;
    }
    if !options.include_drafts {
        builder.item(
            "Prompts",
            format!("Drafts ({total})"),
            PlanAction::Skip("Include drafts is off".into()),
        );
        return None;
    }
    let mut merged = current.clone();
    let mut changed = false;
    let mut keys: Vec<&String> = source_drafts.keys().collect();
    keys.sort();
    for key in keys {
        let Some(text) = source_drafts.get(key) else {
            continue;
        };
        if text.trim().is_empty() {
            continue;
        }
        let label = format!("Chat draft (session {})", short_id(key));
        if merged.contains_key(key) {
            builder.item(
                "Prompts",
                label,
                PlanAction::Skip("Keeps your local draft".into()),
            );
        } else {
            merged.insert(key.clone(), text.clone());
            changed = true;
            builder.item("Prompts", label, PlanAction::Add);
        }
    }
    changed.then_some(merged)
}

fn short_id(id: &str) -> String {
    if id.chars().count() <= 12 {
        id.to_string()
    } else {
        let prefix: String = id.chars().take(8).collect();
        format!("{prefix}…")
    }
}

fn merge_snippets(
    source: &[SourceSnippet],
    existing_snippets: &HashSet<String>,
    options: &ImportOptions,
    builder: &mut PlanBuilder,
) -> Vec<SourceSnippet> {
    let mut to_copy = Vec::new();
    let mut existing = existing_snippets.clone();
    for snippet in source {
        let label = format!("Snippet \"#{}\"", snippet.name);
        if !options.copy_snippets {
            builder.item(
                "Prompts",
                label,
                PlanAction::Skip("Copy snippets is off".into()),
            );
            continue;
        }
        let key = snippet.name.to_ascii_lowercase();
        if existing.contains(&key) {
            builder.item(
                "Prompts",
                label,
                PlanAction::Skip("Snippet already exists".into()),
            );
            continue;
        }
        existing.insert(key);
        to_copy.push(snippet.clone());
        builder.item("Prompts", label, PlanAction::Add);
    }
    to_copy
}

// ---------------------------------------------------------------------------
// Apply
// ---------------------------------------------------------------------------

/// Saves imported drafts through the vault-aware path, mirroring
/// `persist::save_drafts_at` but returning errors so an import never reports
/// success after refusing to overwrite a sealed or blocked file.
fn save_drafts_vault_aware(
    path: &Path,
    drafts: &HashMap<String, String>,
    vault_enabled: bool,
    store: &dyn rchamber_trust::SecretStore,
) -> Result<(), String> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("drafts.json");
    if rchamber_app::vault::save_blocked(path) {
        return Err(format!(
            "Refusing to overwrite {name}: it could not be loaded safely earlier. Restart RustChamber after unlocking the OS keychain or restoring the vault master key."
        ));
    }
    let document = DraftStore {
        drafts: drafts.clone(),
    };
    let text = serde_json::to_string_pretty(&document)
        .map_err(|error| format!("Could not serialize {name}: {error}"))?;
    if rchamber_app::vault::try_save_sealed(
        path,
        &rchamber_app::vault::drafts_aad(),
        text.as_bytes(),
        vault_enabled,
        store,
    ) {
        return Ok(());
    }
    if rchamber_app::vault::must_preserve_sealed_file(path, vault_enabled, store) {
        return Err(format!(
            "Could not write {name} sealed: the OS keychain is unavailable and the existing file is sealed. The sealed file was left untouched."
        ));
    }
    write_private(path, &text).map_err(|error| format!("Could not write {name}: {error}"))
}

/// Applies a plan to the given state and target folder.
///
/// Copies existing target files into `<config_root>/backups/import-<unix_ms>/`
/// before writing anything. If a core write fails, the backup is restored and
/// the in-memory state is left unchanged. Drafts and workspace files follow the
/// vault policy (`rchamber_app::vault`): sealed installs stay sealed and a
/// blocked or sealed-unreadable file is refused with a clear error instead of
/// being overwritten in plaintext.
pub fn apply_plan(
    plan: &ImportPlan,
    targets: &ApplyTargets,
    settings: &mut Settings,
    workspace: &mut WorkspaceStore,
    connections: &mut ConnectionsStore,
    drafts: &mut HashMap<String, String>,
) -> Result<ApplyOutcome, String> {
    if !plan.has_changes() {
        let report = ApplyReport {
            format: REPORT_FORMAT.into(),
            version: REPORT_VERSION,
            created_at_ms: unix_ms(),
            source_kind: plan.detected.export_name().into(),
            changed: false,
            added: plan.additions(),
            replaced: 0,
            skipped: plan.skips(),
            items: report_items(plan),
            warnings: plan.warnings.clone(),
            files_written: Vec::new(),
            snippets_copied: Vec::new(),
            snippets_skipped: Vec::new(),
            backup: None,
        };
        return Ok(ApplyOutcome {
            report,
            backup_dir: None,
            message: "Nothing to import. Your workspace already matches this source.".into(),
        });
    }
    if plan.merge.connections.is_some() && connections.read_only {
        return Err(
            "Your connections file could not be read earlier and is read-only. Fix or remove connections.json, then import again."
                .into(),
        );
    }

    let backup_dir = create_backup(&targets.config_root)?;
    let mut written: Vec<String> = Vec::new();
    let core_result = (|| -> Result<(), String> {
        if let Some(next) = &plan.merge.settings {
            write_json_private(&targets.config_root.join("settings.json"), next)?;
            written.push("settings.json".into());
        }
        if let Some(next) = &plan.merge.workspace {
            let path = targets.config_root.join("workspace.json");
            if rchamber_app::vault::save_blocked(&path) {
                return Err(
                    "Refusing to overwrite workspace.json: it could not be loaded safely earlier. Restart RustChamber after unlocking the OS keychain or restoring the vault master key."
                        .into(),
                );
            }
            if !next.save_to(&path) {
                return Err("Could not write workspace.json.".into());
            }
            written.push("workspace.json".into());
        }
        if let Some(next) = &plan.merge.connections {
            if !next.save_to(&targets.config_root.join("connections.json")) {
                return Err("Could not write connections.json.".into());
            }
            written.push("connections.json".into());
        }
        if let Some(next) = &plan.merge.drafts {
            save_drafts_vault_aware(
                &targets.config_root.join("drafts.json"),
                next,
                rchamber_app::vault::enabled(),
                rchamber_app::vault::keychain_store(),
            )?;
            written.push("drafts.json".into());
        }
        Ok(())
    })();
    if let Err(error) = core_result {
        restore_backup(&targets.config_root, &backup_dir, &written);
        return Err(format!(
            "{error} Your existing files were restored from the backup at {}.",
            backup_dir.display()
        ));
    }

    let mut warnings = plan.warnings.clone();
    let mut snippets_copied = Vec::new();
    let mut snippets_skipped = Vec::new();
    if !plan.merge.snippets.is_empty() {
        match copy_snippets(&plan.merge.snippets, &targets.snippets_dir) {
            Ok((copied, skipped)) => {
                for name in &skipped {
                    warnings.push(format!(
                        "Snippet \"#{name}\" was not copied because a file with that name already exists. Existing snippets are never overwritten."
                    ));
                }
                snippets_copied = copied;
                snippets_skipped = skipped;
            }
            Err(error) => {
                warnings.push(format!(
                    "Settings and projects were imported, but prompt snippets could not be copied: {error}"
                ));
            }
        }
    }

    let added = plan.additions();
    let replaced = plan.replacements();
    let mut files_written = written.clone();
    for name in &snippets_copied {
        files_written.push(format!("snippets/{name}.md"));
    }
    let report = ApplyReport {
        format: REPORT_FORMAT.into(),
        version: REPORT_VERSION,
        created_at_ms: unix_ms(),
        source_kind: plan.detected.export_name().into(),
        changed: true,
        added,
        replaced,
        skipped: plan.skips(),
        items: report_items(plan),
        warnings: warnings.clone(),
        files_written,
        snippets_copied: snippets_copied.clone(),
        snippets_skipped: snippets_skipped.clone(),
        backup: backup_dir
            .file_name()
            .map(|name| name.to_string_lossy().into_owned()),
    };
    if let Err(error) = write_json_private(&backup_dir.join("report.json"), &report) {
        restore_backup(&targets.config_root, &backup_dir, &written);
        for name in &snippets_copied {
            let _ = std::fs::remove_file(targets.snippets_dir.join(format!("{name}.md")));
        }
        return Err(format!(
            "{error} Your existing files were restored from the backup at {}.",
            backup_dir.display()
        ));
    }

    if let Some(next) = &plan.merge.settings {
        *settings = next.clone();
    }
    if let Some(next) = &plan.merge.workspace {
        *workspace = next.clone();
    }
    if let Some(next) = &plan.merge.connections {
        *connections = next.clone();
    }
    if let Some(next) = &plan.merge.drafts {
        *drafts = next.clone();
    }

    let changes = added + replaced;
    let mut message = format!(
        "Imported {changes} change{} from {}.",
        if changes == 1 { "" } else { "s" },
        plan.detected.label()
    );
    if !snippets_copied.is_empty() {
        message.push_str(" Prompt snippets were copied and become available after the next reconnect or app restart.");
    }
    if plan.detected == SourceKind::Bundle || plan.detected == SourceKind::RustChamberConfig {
        // Passwords are always dropped; remind the user when endpoint connections arrived.
        if report
            .warnings
            .iter()
            .any(|warning| warning.contains("without a password"))
        {
            message.push_str(
                " Enter passwords for imported endpoint connections in Settings › General.",
            );
        }
    }

    Ok(ApplyOutcome {
        report,
        backup_dir: Some(backup_dir),
        message,
    })
}

fn report_items(plan: &ImportPlan) -> Vec<ReportItem> {
    plan.items
        .iter()
        .map(|item| ReportItem {
            group: item.group.to_string(),
            label: item.label.clone(),
            action: item.action.report_label(),
        })
        .collect()
}

fn create_backup(config_root: &Path) -> Result<PathBuf, String> {
    let backups_root = config_root.join("backups");
    std::fs::create_dir_all(&backups_root)
        .map_err(|error| format!("Could not create backup folder: {error}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&backups_root, std::fs::Permissions::from_mode(0o700));
    }
    let stamp = unix_ms();
    let mut dir = backups_root.join(format!("import-{stamp}"));
    let mut sequence = 2u32;
    while dir.exists() {
        dir = backups_root.join(format!("import-{stamp}-{sequence}"));
        sequence += 1;
    }
    std::fs::create_dir(&dir)
        .map_err(|error| format!("Could not create backup folder: {error}"))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700));
    }
    for name in [
        "settings.json",
        "workspace.json",
        "connections.json",
        "drafts.json",
    ] {
        let source = config_root.join(name);
        if !source.is_file() {
            continue;
        }
        let target = dir.join(name);
        std::fs::copy(&source, &target)
            .map_err(|error| format!("Could not back up {name}: {error}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o600));
        }
    }
    Ok(dir)
}

fn restore_backup(config_root: &Path, backup_dir: &Path, written: &[String]) {
    for name in written {
        let target = config_root.join(name);
        let backup = backup_dir.join(name);
        if backup.is_file() {
            let _ = std::fs::copy(&backup, &target);
        } else {
            let _ = std::fs::remove_file(&target);
        }
    }
}

fn copy_snippets(
    snippets: &[SourceSnippet],
    snippets_dir: &Path,
) -> Result<(Vec<String>, Vec<String>), String> {
    std::fs::create_dir_all(snippets_dir)
        .map_err(|error| format!("could not create {}: {error}", snippets_dir.display()))?;
    let mut copied = Vec::new();
    let mut skipped = Vec::new();
    for snippet in snippets {
        if !valid_snippet_name(&snippet.name) {
            skipped.push(snippet.name.clone());
            continue;
        }
        let target = snippets_dir.join(format!("{}.md", snippet.name));
        let mut options = std::fs::OpenOptions::new();
        options.create_new(true).write(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&target) {
            Ok(mut file) => {
                use std::io::Write;
                let write = file
                    .write_all(snippet.content.as_bytes())
                    .and_then(|_| file.sync_all());
                match write {
                    Ok(()) => {
                        #[cfg(unix)]
                        {
                            use std::os::unix::fs::PermissionsExt;
                            let _ = std::fs::set_permissions(
                                &target,
                                std::fs::Permissions::from_mode(0o600),
                            );
                        }
                        copied.push(snippet.name.clone());
                    }
                    Err(error) => {
                        let _ = std::fs::remove_file(&target);
                        return Err(format!("could not write {}: {error}", target.display()));
                    }
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                skipped.push(snippet.name.clone());
            }
            Err(error) => {
                return Err(format!("could not write {}: {error}", target.display()));
            }
        }
    }
    Ok((copied, skipped))
}

fn write_json_private<T: Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let text = serde_json::to_string_pretty(value)
        .map_err(|error| format!("Could not serialize {}: {error}", path.display()))?;
    write_private(path, &text)
        .map_err(|error| format!("Could not write {}: {error}", path.display()))
}

fn write_private(path: &Path, text: &str) -> std::io::Result<()> {
    let Some(parent) = path.parent() else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "path has no parent folder",
        ));
    };
    std::fs::create_dir_all(parent)?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("file");
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or_default();
    let tmp = parent.join(format!(".{file_name}.tmp-{}-{stamp}", std::process::id()));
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
        let _ = std::fs::remove_file(&tmp);
        return Err(error);
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
    }
    if let Err(error) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(error);
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Local state and CLI entry points
// ---------------------------------------------------------------------------

/// Local state loaded read-only from explicit config paths. Used by the CLI
/// entry points; the UI keeps its state in `AppModel`/`Settings`.
#[derive(Clone, Debug)]
pub struct LocalState {
    pub settings: Settings,
    pub workspace: WorkspaceStore,
    pub connections: ConnectionsStore,
    pub drafts: HashMap<String, String>,
    pub existing_snippets: HashSet<String>,
}

impl LocalState {
    pub fn current(&self) -> CurrentState {
        CurrentState {
            settings: self.settings.clone(),
            workspace: self.workspace.clone(),
            connections: self.connections.clone(),
            drafts: self.drafts.clone(),
            existing_snippets: self.existing_snippets.clone(),
        }
    }
}

struct TargetFiles {
    settings: Settings,
    workspace: WorkspaceStore,
    connections: ConnectionsStore,
    drafts: HashMap<String, String>,
}

fn read_optional_strict(path: &Path) -> Result<Option<String>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("Could not read {}: {error}.", path.display())),
    }
}

/// Target connections keep their plaintext passwords in memory so existing
/// local endpoints survive an import; source connections never do.
fn parse_local_connections_text(text: &str) -> Result<ConnectionsStore, String> {
    let value: Value =
        serde_json::from_str(text).map_err(|error| format!("not valid JSON: {error}"))?;
    if let Some(version) = value.get("version").and_then(Value::as_u64)
        && version > u64::from(CONNECTIONS_VERSION)
    {
        return Err(format!(
            "connections.json was written by a newer RustChamber (connections version {version}; this build supports up to version {CONNECTIONS_VERSION}). Update RustChamber."
        ));
    }
    let mut store: ConnectionsStore = serde_json::from_value(value)
        .map_err(|error| format!("unexpected connections format: {error}"))?;
    if store.version > CONNECTIONS_VERSION {
        return Err(format!(
            "connections.json was written by a newer RustChamber (connections version {}; this build supports up to version {CONNECTIONS_VERSION}). Update RustChamber.",
            store.version
        ));
    }
    store.version = CONNECTIONS_VERSION;
    if store
        .active
        .as_ref()
        .is_some_and(|id| !store.connections.iter().any(|entry| &entry.id == id))
    {
        store.active = None;
    }
    Ok(store)
}

/// Loads `workspace.json` through the vault policy (plaintext, sealed, or
/// missing) without moving or overwriting a file it cannot read.
fn load_local_workspace(path: &Path) -> Result<WorkspaceStore, String> {
    use rchamber_app::vault::{LoadedState, enabled, keychain_store, load_state, workspace_aad};

    match load_state(path, &workspace_aad(), enabled(), keychain_store()) {
        LoadedState::Missing => Ok(WorkspaceStore::default()),
        LoadedState::Failed => Err(
            "workspace.json could not be read safely (it may be sealed for the vault or undecryptable) and was left in place. Unlock the OS keychain or fix the file, then try again."
                .to_string(),
        ),
        LoadedState::Bytes(bytes) => {
            let text = std::str::from_utf8(&bytes)
                .map_err(|_| "workspace.json is not valid UTF-8.".to_string())?;
            match parse_workspace_text(text) {
                Ok(workspace) => Ok(workspace),
                Err(VersionedError::Future(message)) => Err(message),
                Err(VersionedError::Corrupt(error)) => Err(format!(
                    "workspace.json could not be read: {error}. Fix or remove it, then try again."
                )),
            }
        }
    }
}

/// Loads `drafts.json` through the vault policy (plaintext, sealed, or
/// missing) without overwriting a sealed file that cannot be opened.
fn load_local_drafts(path: &Path) -> Result<HashMap<String, String>, String> {
    use rchamber_app::vault::{LoadedState, drafts_aad, enabled, keychain_store, load_state};

    match load_state(path, &drafts_aad(), enabled(), keychain_store()) {
        LoadedState::Missing => Ok(HashMap::new()),
        LoadedState::Failed => Err(
            "drafts.json could not be read safely (it may be sealed for the vault or undecryptable) and was left in place. Unlock the OS keychain or fix the file, then try again."
                .to_string(),
        ),
        LoadedState::Bytes(bytes) => {
            let text = std::str::from_utf8(&bytes)
                .map_err(|_| "drafts.json is not valid UTF-8.".to_string())?;
            let store: DraftStore = serde_json::from_str(text).map_err(|error| {
                format!("drafts.json could not be read: {error}. Fix or remove it, then try again.")
            })?;
            Ok(store.drafts)
        }
    }
}

fn load_target_files(config_root: &Path, include_drafts: bool) -> Result<TargetFiles, String> {
    let settings = match read_optional_strict(&config_root.join("settings.json"))? {
        Some(text) => serde_json::from_str::<Settings>(&text).map_err(|error| {
            format!("settings.json could not be read: {error}. Fix or remove it, then try again.")
        })?,
        None => Settings::default(),
    };
    let workspace = load_local_workspace(&config_root.join("workspace.json"))?;
    let connections = match read_optional_strict(&config_root.join("connections.json"))? {
        Some(text) => parse_local_connections_text(&text).map_err(|error| {
            format!(
                "connections.json could not be read: {error}. Fix or remove it, then try again."
            )
        })?,
        None => ConnectionsStore::default(),
    };
    // Drafts are opt-in: skip reading (and unsealing) them unless the caller
    // actually needs them for an import or export.
    let drafts = if include_drafts {
        load_local_drafts(&config_root.join("drafts.json"))?
    } else {
        HashMap::new()
    };
    Ok(TargetFiles {
        settings,
        workspace,
        connections,
        drafts,
    })
}

/// Loads the local RustChamber state from explicit paths without moving or
/// modifying any file. Corrupt or future-version target files are reported as
/// errors so the caller can refuse instead of overwriting them. Drafts and
/// workspace files follow the vault policy (`rchamber_app::vault`).
pub fn load_local_state(config_root: &Path, snippets_dir: &Path) -> Result<LocalState, String> {
    let files = load_target_files(config_root, true)?;
    Ok(LocalState {
        settings: files.settings,
        workspace: files.workspace,
        connections: files.connections,
        drafts: files.drafts,
        existing_snippets: existing_snippet_names(snippets_dir),
    })
}

/// Request for the headless `rchamber import` entry point.
pub struct CliImportRequest<'a> {
    pub source: &'a Path,
    pub apply: bool,
    pub options: ImportOptions,
    pub config_root: &'a Path,
    /// Overrides the OpenCode global snippets folder for tests. `None` uses the
    /// default (`OPENCODE_CONFIG_DIR`, `XDG_CONFIG_HOME`, or `~/.config/opencode`).
    pub snippets_dir: Option<&'a Path>,
}

/// Result of [`cli_import`]. Dry runs return the plan only; apply returns both
/// the plan and the apply outcome (including the backup path and report).
#[derive(Clone, Debug)]
pub enum CliImportOutcome {
    Plan(Box<ImportPlan>),
    Applied {
        plan: Box<ImportPlan>,
        outcome: Box<ApplyOutcome>,
    },
}

impl CliImportOutcome {
    pub fn plan(&self) -> &ImportPlan {
        match self {
            CliImportOutcome::Plan(plan) => plan,
            CliImportOutcome::Applied { plan, .. } => plan,
        }
    }

    pub fn outcome(&self) -> Option<&ApplyOutcome> {
        match self {
            CliImportOutcome::Plan(_) => None,
            CliImportOutcome::Applied { outcome, .. } => Some(outcome),
        }
    }
}

fn default_snippets_dir(config_root: &Path) -> PathBuf {
    opencode_config_dir()
        .map(|dir| dir.join("snippets"))
        .unwrap_or_else(|| config_root.join("snippets"))
}

/// Headless import used by `rchamber import`. With `apply == false` it only
/// computes the plan and writes nothing. Unrecognized sources are refused.
pub fn cli_import(request: &CliImportRequest<'_>) -> Result<CliImportOutcome, String> {
    let source = load_source(request.source)?;
    if source.kind == SourceKind::Unknown {
        return Err(source.warnings.into_iter().next().unwrap_or_else(|| {
            format!(
                "{} is not a recognized import source.",
                request.source.display()
            )
        }));
    }
    let snippets_dir = match request.snippets_dir {
        Some(dir) => dir.to_path_buf(),
        None => default_snippets_dir(request.config_root),
    };
    let targets = ApplyTargets {
        config_root: request.config_root.to_path_buf(),
        snippets_dir: snippets_dir.clone(),
    };
    // Only read/unseal target drafts when drafts are opted in; otherwise the
    // import never touches drafts.json and must not fail on an unreadable one.
    let files = load_target_files(request.config_root, request.options.include_drafts)?;
    let state = LocalState {
        settings: files.settings,
        workspace: files.workspace,
        connections: files.connections,
        drafts: files.drafts,
        existing_snippets: existing_snippet_names(&snippets_dir),
    };
    let current = state.current();
    let plan = plan(&source, &current, &request.options);
    if !request.apply {
        return Ok(CliImportOutcome::Plan(Box::new(plan)));
    }
    let LocalState {
        mut settings,
        mut workspace,
        mut connections,
        mut drafts,
        ..
    } = state;
    let outcome = apply_plan(
        &plan,
        &targets,
        &mut settings,
        &mut workspace,
        &mut connections,
        &mut drafts,
    )?;
    Ok(CliImportOutcome::Applied {
        plan: Box::new(plan),
        outcome: Box::new(outcome),
    })
}

/// Request for the headless `rchamber export` entry point.
pub struct CliExportRequest<'a> {
    pub destination: &'a Path,
    pub config_root: &'a Path,
    pub options: ExportOptions,
    /// Overrides where global snippets are read from for tests. `None` uses the
    /// same global snippets `rchamber-app::snippets` resolves.
    pub snippets_dir: Option<&'a Path>,
}

/// Headless export used by `rchamber export`. Writes the bundle directly into
/// `destination`, which must not exist yet or must be an empty folder. Existing
/// manifests or any other entries are refused rather than overwritten.
pub fn cli_export(request: &CliExportRequest<'_>) -> Result<ExportOutcome, String> {
    // Drafts (both drafts.json and workspace new-session drafts) are excluded
    // from exported bundles unless explicitly opted in.
    let files = load_target_files(request.config_root, request.options.include_drafts)?;
    let mut extra_warnings = Vec::new();
    let snippets = if request.options.include_snippets {
        match request.snippets_dir {
            Some(dir) => {
                let mut snippets = Vec::new();
                read_snippets_dir(dir, &mut snippets, &mut extra_warnings);
                snippets.sort_by(|left, right| {
                    left.name
                        .to_ascii_lowercase()
                        .cmp(&right.name.to_ascii_lowercase())
                });
                snippets
            }
            None => global_snippets_for_export(),
        }
    } else {
        Vec::new()
    };
    let export_request = ExportRequest {
        settings: &files.settings,
        workspace: &files.workspace,
        connections: &files.connections,
        drafts: &files.drafts,
        snippets: &snippets,
    };
    export_bundle_into_with_warnings(
        request.destination,
        &export_request,
        &request.options,
        &extra_warnings,
    )
}

// ---------------------------------------------------------------------------
// Export
// ---------------------------------------------------------------------------

/// Writes a portable bundle into a new `RustChamber-export-<timestamp>` folder
/// inside `destination`. Never writes passwords, server endpoints or workspace
/// paths; returns the created folder and counts in the outcome.
pub fn export_bundle(
    destination: &Path,
    request: &ExportRequest<'_>,
    options: &ExportOptions,
) -> Result<ExportOutcome, String> {
    if !destination.exists() {
        std::fs::create_dir_all(destination)
            .map_err(|error| format!("Could not create export folder: {error}"))?;
    }
    if !destination.is_dir() {
        return Err(format!("{} is not a folder.", destination.display()));
    }
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let mut dir = destination.join(format!("RustChamber-export-{stamp}"));
    let mut sequence = 2u32;
    while dir.exists() {
        dir = destination.join(format!("RustChamber-export-{stamp}-{sequence}"));
        sequence += 1;
    }
    export_bundle_into(&dir, request, options)
}

/// Writes a portable bundle directly into `dir`. The folder must be new (it is
/// created) or an existing empty folder; any existing entry, including a prior
/// `manifest.json`, is refused.
pub fn export_bundle_into(
    dir: &Path,
    request: &ExportRequest<'_>,
    options: &ExportOptions,
) -> Result<ExportOutcome, String> {
    export_bundle_into_with_warnings(dir, request, options, &[])
}

fn export_bundle_into_with_warnings(
    dir: &Path,
    request: &ExportRequest<'_>,
    options: &ExportOptions,
    initial_warnings: &[String],
) -> Result<ExportOutcome, String> {
    let created = !dir.exists();
    if created {
        std::fs::create_dir_all(dir)
            .map_err(|error| format!("Could not create export folder: {error}"))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
        }
    } else if !dir.is_dir() {
        return Err(format!("{} is not a folder.", dir.display()));
    } else {
        let mut entries = std::fs::read_dir(dir)
            .map_err(|error| format!("Could not read {}: {error}", dir.display()))?;
        if entries.next().is_some() {
            return Err(format!(
                "{} is not empty. Choose an empty folder or a new path for the export.",
                dir.display()
            ));
        }
    }
    match write_bundle(dir, request, options, initial_warnings) {
        Ok(outcome) => Ok(outcome),
        Err(error) => {
            if created {
                let _ = std::fs::remove_dir_all(dir);
            } else {
                for name in [
                    "manifest.json",
                    "report.json",
                    "settings.json",
                    "workspace.json",
                    "connections.json",
                    "drafts.json",
                ] {
                    let _ = std::fs::remove_file(dir.join(name));
                }
                let _ = std::fs::remove_dir_all(dir.join("snippets"));
            }
            Err(error)
        }
    }
}

fn write_bundle(
    dir: &Path,
    request: &ExportRequest<'_>,
    options: &ExportOptions,
    initial_warnings: &[String],
) -> Result<ExportOutcome, String> {
    let mut warnings = initial_warnings.to_vec();
    let mut files: Vec<String> = Vec::new();

    let mut settings = request.settings.clone();
    settings.workspace = None;
    settings.endpoint = None;
    settings.password = None;
    settings.theme_migrated = false;
    write_json_private(&dir.join("settings.json"), &settings)?;
    files.push("settings.json".into());

    let mut workspace = request.workspace.clone();
    workspace.version = WORKSPACE_VERSION;
    if !options.include_drafts {
        // New-session drafts live in workspace.json; the drafts gate covers
        // both them and drafts.json so default exports contain no draft text.
        workspace.new_session_drafts.clear();
    }
    write_json_private(&dir.join("workspace.json"), &workspace)?;
    files.push("workspace.json".into());

    let mut connections = request.connections.clone();
    connections.version = CONNECTIONS_VERSION;
    connections.read_only = false;
    connections.active = None;
    let mut passwords_removed = 0usize;
    for connection in &mut connections.connections {
        if connection.password.take().is_some() {
            passwords_removed += 1;
        }
    }
    write_json_private(&dir.join("connections.json"), &connections)?;
    files.push("connections.json".into());

    let mut drafts_count = 0usize;
    if options.include_drafts {
        let drafts = request
            .drafts
            .iter()
            .filter(|(key, value)| !key.trim().is_empty() && !value.trim().is_empty())
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect::<HashMap<_, _>>();
        drafts_count = drafts.len();
        if drafts_count > 0 {
            let store = DraftStore { drafts };
            write_json_private(&dir.join("drafts.json"), &store)?;
            files.push("drafts.json".into());
        }
    }

    let mut snippets_written = 0usize;
    if options.include_snippets && !request.snippets.is_empty() {
        let mut unique: Vec<&SourceSnippet> = Vec::new();
        for snippet in request.snippets {
            if !valid_snippet_name(&snippet.name) {
                warnings.push(format!(
                    "Snippet \"{}\" was skipped because its name is not valid.",
                    snippet.name
                ));
                continue;
            }
            if let Some(existing) = unique
                .iter_mut()
                .find(|existing| existing.name.eq_ignore_ascii_case(&snippet.name))
            {
                *existing = snippet;
            } else {
                unique.push(snippet);
            }
        }
        unique.sort_by(|left, right| {
            left.name
                .to_ascii_lowercase()
                .cmp(&right.name.to_ascii_lowercase())
        });
        if !unique.is_empty() {
            let snippets_dir = dir.join("snippets");
            std::fs::create_dir(&snippets_dir)
                .map_err(|error| format!("Could not create snippets folder: {error}"))?;
            for snippet in unique {
                let name = format!("snippets/{}.md", snippet.name);
                write_private(&dir.join(&name), &snippet.content)
                    .map_err(|error| format!("Could not write {name}: {error}"))?;
                files.push(name);
                snippets_written += 1;
            }
        }
    }

    let exported_at_ms = unix_ms();
    let app_version = env!("CARGO_PKG_VERSION").to_string();
    let manifest = ExportManifest {
        format: EXPORT_FORMAT.into(),
        version: EXPORT_VERSION,
        exported_at_ms,
        app_version: app_version.clone(),
        files: files.clone(),
        excluded: EXCLUDED_FROM_EXPORT
            .iter()
            .map(|entry| (*entry).to_string())
            .collect(),
    };
    write_json_private(&dir.join("manifest.json"), &manifest)?;
    files.push("manifest.json".into());

    let mut report_files = files.clone();
    report_files.push("report.json".into());
    let report = ExportReport {
        format: EXPORT_REPORT_FORMAT.into(),
        version: REPORT_VERSION,
        created_at_ms: exported_at_ms,
        app_version,
        projects: request.workspace.projects.len(),
        folders: request.workspace.folders.len(),
        connections: connections.connections.len(),
        passwords_removed,
        snippets: snippets_written,
        drafts: drafts_count,
        dark_theme: settings.appearance.dark_theme.clone(),
        light_theme: settings.appearance.light_theme.clone(),
        files: report_files,
        excluded: manifest.excluded.clone(),
        warnings: warnings.clone(),
        contains_secrets: false,
    };
    write_json_private(&dir.join("report.json"), &report)?;

    Ok(ExportOutcome {
        dir: dir.to_path_buf(),
        manifest,
        report,
        warnings,
    })
}

// ---------------------------------------------------------------------------
// Small time helpers
// ---------------------------------------------------------------------------

fn unix_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or(0)
}

fn now_ms() -> f64 {
    unix_ms() as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jsonc_strips_comments_and_trailing_commas_without_touching_strings() {
        let value = parse_jsonc(
            r#"{
                // line comment
                "theme": "dracula-dark", /* block */
                "note": "http://example.com // not a comment, }",
            }"#,
        )
        .unwrap();
        assert_eq!(value["theme"], "dracula-dark");
        assert_eq!(value["note"], "http://example.com // not a comment, }");
    }

    #[test]
    fn snippet_names_are_confined_to_safe_file_stems() {
        assert!(valid_snippet_name("review"));
        assert!(valid_snippet_name("release_1-2"));
        assert!(!valid_snippet_name("../evil"));
        assert!(!valid_snippet_name("has space"));
        assert!(!valid_snippet_name(""));
        assert!(!valid_snippet_name("-leading"));
    }

    #[test]
    fn planning_a_second_time_keeps_everything_already_present() {
        let directory = tempfile::tempdir().unwrap();
        let project_dir = directory.path().join("alpha");
        std::fs::create_dir_all(&project_dir).unwrap();
        let mut workspace = WorkspaceStore::default();
        let id = workspace.add_local_project(&project_dir.to_string_lossy(), Some("Alpha"));
        let mut settings = Settings::default();
        settings.appearance.dark_theme = "nord-dark".into();
        settings.draft_starters = vec!["command:deploy".into()];
        let mut connections = ConnectionsStore::default();
        connections.upsert(
            rchamber_app::ConnectionDraft {
                id: None,
                name: "Dev".into(),
                kind: ConnectionKind::Endpoint,
                value: "http://127.0.0.1:4100".into(),
                remote_directory: String::new(),
                password: Some("hunter2".into()),
            },
            10.0,
        );
        let mut drafts = HashMap::new();
        drafts.insert("ses_1".into(), "hello".into());
        let source_snippets = vec![SourceSnippet {
            name: "review".into(),
            content: "Review this".into(),
        }];
        let request = ExportRequest {
            settings: &settings,
            workspace: &workspace,
            connections: &connections,
            drafts: &drafts,
            snippets: &source_snippets,
        };
        let export = export_bundle(
            directory.path(),
            &request,
            &ExportOptions {
                include_drafts: true,
                include_snippets: true,
            },
        )
        .unwrap();
        let source = load_source(&export.dir).unwrap();
        let state = CurrentState {
            settings,
            workspace,
            connections,
            drafts,
            existing_snippets: HashSet::from(["review".to_string()]),
        };
        let options = ImportOptions {
            replace_appearance: true,
            include_drafts: true,
            copy_snippets: true,
            keep_missing_paths: false,
        };
        let plan = plan(&source, &state, &options);
        assert!(!plan.has_changes(), "items: {:?}", plan.items);
        assert_eq!(plan.additions(), 0);
        assert_eq!(plan.replacements(), 0);
        // id is used so the workspace has a stable reference.
        assert_eq!(state.workspace.projects[0].id, id);
    }

    struct UnavailableStore;

    impl rchamber_trust::SecretStore for UnavailableStore {
        fn backend_label(&self) -> &'static str {
            "unavailable-test"
        }

        fn availability(&self) -> rchamber_trust::Availability {
            rchamber_trust::Availability::Unavailable("keychain locked in test".into())
        }

        fn get(&self, _: &str) -> Result<Option<String>, rchamber_trust::SecretError> {
            Err(rchamber_trust::SecretError::Unavailable {
                detail: "keychain locked in test".into(),
            })
        }

        fn set(&self, _: &str, _: &str) -> Result<(), rchamber_trust::SecretError> {
            Err(rchamber_trust::SecretError::Unavailable {
                detail: "keychain locked in test".into(),
            })
        }

        fn delete(&self, _: &str) -> Result<bool, rchamber_trust::SecretError> {
            Err(rchamber_trust::SecretError::Unavailable {
                detail: "keychain locked in test".into(),
            })
        }
    }

    #[test]
    fn vault_aware_drafts_save_seals_plaintext_and_refuses_blocked_or_sealed_files() {
        use rchamber_app::vault;
        use rchamber_trust::MemoryStore;

        let dir = tempfile::tempdir().unwrap();
        let mut drafts = HashMap::new();
        drafts.insert("ses_1".to_string(), "private imported draft".to_string());

        // Vault off: plaintext JSON like persist::save_drafts_at.
        let plain_path = dir.path().join("plain-drafts.json");
        save_drafts_vault_aware(&plain_path, &drafts, false, &MemoryStore::new()).unwrap();
        let plain = std::fs::read(&plain_path).unwrap();
        assert!(!vault::looks_like_envelope(&plain));
        assert!(String::from_utf8_lossy(&plain).contains("private imported draft"));

        // Vault on: sealed envelope, no plaintext body, decrypts with the same
        // loader the app uses.
        let sealed_path = dir.path().join("sealed-drafts.json");
        let store = MemoryStore::new();
        save_drafts_vault_aware(&sealed_path, &drafts, true, &store).unwrap();
        let sealed = std::fs::read(&sealed_path).unwrap();
        assert!(vault::looks_like_envelope(&sealed));
        assert!(!String::from_utf8_lossy(&sealed).contains("private imported draft"));
        assert_eq!(
            crate::persist::load_drafts_at(&sealed_path, true, &store),
            drafts
        );

        // A sealed file whose keychain was unavailable when loaded is marked
        // blocked (vault::load_state); import must refuse to overwrite it.
        let unavailable = UnavailableStore;
        let _ = vault::load_state(&sealed_path, &vault::drafts_aad(), true, &unavailable);
        assert!(vault::save_blocked(&sealed_path));
        let mut replacement = HashMap::new();
        replacement.insert("ses_2".to_string(), "replacement".to_string());
        let error = save_drafts_vault_aware(&sealed_path, &replacement, true, &store).unwrap_err();
        assert!(
            error.contains("Refusing to overwrite sealed-drafts.json"),
            "{error}"
        );
        assert_eq!(std::fs::read(&sealed_path).unwrap(), sealed);
        let error = save_drafts_vault_aware(&sealed_path, &replacement, false, &store).unwrap_err();
        assert!(
            error.contains("Refusing to overwrite sealed-drafts.json"),
            "{error}"
        );
        assert_eq!(std::fs::read(&sealed_path).unwrap(), sealed);

        // Vault enabled with an unavailable keychain falls back to plaintext
        // only when there is no sealed file to clobber (mirrors persist.rs).
        let fallback_path = dir.path().join("fallback-drafts.json");
        save_drafts_vault_aware(&fallback_path, &drafts, true, &unavailable).unwrap();
        let fallback = std::fs::read(&fallback_path).unwrap();
        assert!(!vault::looks_like_envelope(&fallback));
        assert!(String::from_utf8_lossy(&fallback).contains("private imported draft"));

        // Vault enabled, keychain unavailable, existing sealed file: refuse
        // instead of downgrading the sealed file to plaintext.
        let preserve_path = dir.path().join("preserve-drafts.json");
        save_drafts_vault_aware(&preserve_path, &drafts, true, &store).unwrap();
        let preserve_before = std::fs::read(&preserve_path).unwrap();
        let error =
            save_drafts_vault_aware(&preserve_path, &replacement, true, &unavailable).unwrap_err();
        assert!(
            error.contains("Could not write preserve-drafts.json sealed"),
            "{error}"
        );
        assert_eq!(std::fs::read(&preserve_path).unwrap(), preserve_before);
        let _ = vault::take_notices();
    }
}

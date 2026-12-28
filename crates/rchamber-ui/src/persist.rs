use std::path::PathBuf;

use rchamber_git::IdentityProfile;
use serde::{Deserialize, Serialize};

use crate::theme::ThemeMode;
use crate::theme_store::ThemeSettings;

/// Version written when the first-run flow is completed.
pub const ONBOARDING_VERSION: u32 = 1;
/// Version of the built-in product tour.
pub const TOUR_VERSION: u32 = 1;

/// Custom notification copy. Empty fields fall back to built-in per-event text.
/// Only `{session}`, `{project}`, and `{app}` are interpolated; message text is
/// never available to templates.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationTemplates {
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub body: String,
}

/// Per-event desktop notification switches plus optional templates.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationSettings {
    #[serde(default = "default_true")]
    pub turns: bool,
    #[serde(default = "default_true")]
    pub permissions: bool,
    #[serde(default = "default_true")]
    pub errors: bool,
    #[serde(default = "default_true")]
    pub connection: bool,
    #[serde(default)]
    pub templates: NotificationTemplates,
}

impl Default for NotificationSettings {
    fn default() -> Self {
        Self {
            turns: true,
            permissions: true,
            errors: true,
            connection: true,
            templates: NotificationTemplates::default(),
        }
    }
}

/// Speech-synthesis provider for read-aloud.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TtsProvider {
    /// Offline OS voice (`System.Speech`, `say`, `espeak-ng`/`spd-say`).
    #[default]
    System,
    /// OpenAI-compatible `/audio/speech` endpoint.
    Http,
}

impl TtsProvider {
    pub fn label(self) -> &'static str {
        match self {
            Self::System => "System voice",
            Self::Http => "HTTP endpoint",
        }
    }
}

/// Opt-in voice settings. API keys are never stored here; they live in the OS
/// keychain through [`rchamber_app::voice`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VoiceSettings {
    #[serde(default)]
    pub dictation_enabled: bool,
    #[serde(default = "default_stt_base_url")]
    pub stt_base_url: String,
    #[serde(default = "default_stt_model")]
    pub stt_model: String,
    #[serde(default)]
    pub read_aloud_enabled: bool,
    #[serde(default)]
    pub tts_provider: TtsProvider,
    #[serde(default = "default_tts_base_url")]
    pub tts_base_url: String,
    #[serde(default = "default_tts_model")]
    pub tts_model: String,
    #[serde(default = "default_tts_voice")]
    pub tts_voice: String,
}

fn default_stt_base_url() -> String {
    rchamber_app::voice::DEFAULT_STT_BASE_URL.to_string()
}

fn default_stt_model() -> String {
    rchamber_app::voice::DEFAULT_STT_MODEL.to_string()
}

fn default_tts_base_url() -> String {
    rchamber_app::voice::DEFAULT_TTS_BASE_URL.to_string()
}

fn default_tts_model() -> String {
    rchamber_app::voice::DEFAULT_TTS_MODEL.to_string()
}

fn default_tts_voice() -> String {
    rchamber_app::voice::DEFAULT_TTS_VOICE.to_string()
}

impl Default for VoiceSettings {
    fn default() -> Self {
        Self {
            dictation_enabled: false,
            stt_base_url: default_stt_base_url(),
            stt_model: default_stt_model(),
            read_aloud_enabled: false,
            tts_provider: TtsProvider::System,
            tts_base_url: default_tts_base_url(),
            tts_model: default_tts_model(),
            tts_voice: default_tts_voice(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Settings {
    #[serde(default = "default_theme")]
    pub theme: ThemeMode,
    #[serde(default)]
    pub appearance: ThemeSettings,
    #[serde(default)]
    pub workspace: Option<String>,
    #[serde(default)]
    pub endpoint: Option<String>,
    #[serde(default)]
    pub password: Option<String>,
    #[serde(default = "default_scale")]
    pub ui_scale: f32,
    #[serde(default)]
    pub compact_density: bool,
    #[serde(default)]
    pub reduce_motion: bool,
    #[serde(default)]
    pub accent: Option<String>,
    #[serde(default = "default_sidebar_width")]
    pub sidebar_width: f32,
    #[serde(default = "default_zone_width")]
    pub zone_width: f32,
    #[serde(default = "default_bottom_height")]
    pub bottom_height: f32,
    #[serde(default)]
    pub draft_starters: Vec<String>,
    #[serde(default)]
    pub keybindings: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub hidden_providers: Vec<String>,
    #[serde(default)]
    pub high_contrast: bool,
    #[serde(default)]
    pub key_surfaces:
        std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>,
    #[serde(default = "default_true")]
    pub editor_highlight: bool,
    #[serde(default)]
    pub editor_format_on_save: bool,
    #[serde(default)]
    pub editor_formatters: std::collections::BTreeMap<String, String>,
    #[serde(default)]
    pub desktop_tray: bool,
    #[serde(default)]
    pub close_to_tray: bool,
    #[serde(default)]
    pub summon_hotkey: Option<String>,
    /// Opt-in second global shortcut that drops the main window from the top
    /// of the current display and hides it again.
    #[serde(default)]
    pub quake_enabled: bool,
    #[serde(default)]
    pub quake_hotkey: Option<String>,
    /// Keep the compact Quick Chat viewport above other windows.
    #[serde(default = "default_true")]
    pub quick_chat_pinned: bool,
    /// Opt-in dictation and read-aloud settings.
    #[serde(default)]
    pub voice: VoiceSettings,
    #[serde(default = "default_true")]
    pub desktop_notifications: bool,
    #[serde(default)]
    pub notifications: NotificationSettings,
    #[serde(default)]
    pub vault_enabled: bool,
    #[serde(default = "default_true")]
    pub audit_enabled: bool,
    #[serde(default)]
    pub onboarding_done: bool,
    #[serde(default)]
    pub onboarding_skipped: bool,
    #[serde(default)]
    pub onboarding_version: Option<u32>,
    #[serde(default)]
    pub onboarding_last_step: Option<String>,
    #[serde(default)]
    pub tour_seen_version: Option<u32>,
    #[serde(default)]
    pub opencode_binary: Option<String>,
    /// Favourite model keys (`provider/id`) in the order the user starred them.
    #[serde(default)]
    pub favorite_models: Vec<String>,
    /// Recently used model keys (`provider/id`), most recent first.
    #[serde(default)]
    pub recent_models: Vec<String>,
    /// Last chosen thinking effort per model key (`None`/`default` stored as
    /// an empty value).
    #[serde(default)]
    pub effort_by_model: std::collections::BTreeMap<String, String>,
    /// Explicit shell path for new terminal tabs; `None` uses the platform
    /// default. Validated against the available shells before use.
    #[serde(default)]
    pub terminal_shell: Option<String>,
    /// Small model used for housekeeping calls such as walkthrough generation
    /// when the user has not picked a model explicitly.
    #[serde(default)]
    pub housekeeping_model: Option<rchamber_api::models::ModelRef>,
    /// Start new terminal shells as login shells (`-l`, macOS/Linux only).
    #[serde(default)]
    pub terminal_login_shell: bool,
    /// Optional folder that holds worktrees instead of the default sibling
    /// `<repo>-worktrees` directory.
    #[serde(default)]
    pub worktree_root: Option<String>,
    /// Show the gitmoji picker in the commit form. Off by default.
    #[serde(default)]
    pub gitmoji_enabled: bool,
    /// Git identity profiles applied per repository with repo-local config.
    #[serde(default)]
    pub git_identities: Vec<IdentityProfile>,
    /// Session cost warning threshold in dollars where the cost turns yellow.
    /// Both thresholds are set together or both are `None` (warnings off).
    #[serde(default)]
    pub cost_warn_yellow: Option<f64>,
    /// Session cost warning threshold in dollars where the cost turns red.
    #[serde(default)]
    pub cost_warn_red: Option<f64>,
    /// Providers whose quota endpoints may be contacted (opt-in). Empty by
    /// default: no provider is contacted until it is switched on.
    #[serde(default)]
    pub quota_providers: Vec<String>,
    /// Show quota reset times as absolute local times instead of relative.
    #[serde(default)]
    pub quota_reset_absolute: bool,
    #[serde(skip)]
    pub theme_migrated: bool,
}

impl Settings {
    /// Clears model-picker favourites, recent models, and effort memory.
    pub fn reset_model_picker(&mut self) {
        self.favorite_models.clear();
        self.recent_models.clear();
        self.effort_by_model.clear();
    }
}

fn default_true() -> bool {
    true
}

fn default_theme() -> ThemeMode {
    ThemeMode::System
}

fn default_scale() -> f32 {
    1.0
}

fn default_sidebar_width() -> f32 {
    248.0
}

fn default_zone_width() -> f32 {
    340.0
}

fn default_bottom_height() -> f32 {
    210.0
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            theme: ThemeMode::System,
            appearance: ThemeSettings::default(),
            workspace: None,
            endpoint: None,
            password: None,
            ui_scale: 1.0,
            compact_density: false,
            reduce_motion: false,
            accent: None,
            sidebar_width: 248.0,
            zone_width: 340.0,
            bottom_height: 210.0,
            draft_starters: Vec::new(),
            keybindings: std::collections::BTreeMap::new(),
            hidden_providers: Vec::new(),
            high_contrast: false,
            key_surfaces: std::collections::BTreeMap::new(),
            editor_highlight: true,
            editor_format_on_save: false,
            editor_formatters: std::collections::BTreeMap::new(),
            desktop_tray: false,
            close_to_tray: false,
            summon_hotkey: None,
            quake_enabled: false,
            quake_hotkey: None,
            quick_chat_pinned: true,
            voice: VoiceSettings::default(),
            desktop_notifications: true,
            notifications: NotificationSettings::default(),
            vault_enabled: false,
            audit_enabled: true,
            onboarding_done: false,
            onboarding_skipped: false,
            onboarding_version: None,
            onboarding_last_step: None,
            tour_seen_version: None,
            opencode_binary: None,
            favorite_models: Vec::new(),
            recent_models: Vec::new(),
            effort_by_model: std::collections::BTreeMap::new(),
            terminal_shell: None,
            housekeeping_model: None,
            terminal_login_shell: false,
            worktree_root: None,
            gitmoji_enabled: false,
            git_identities: Vec::new(),
            cost_warn_yellow: None,
            cost_warn_red: None,
            quota_providers: Vec::new(),
            quota_reset_absolute: false,
            theme_migrated: false,
        }
    }
}

/// Signals used to decide whether a profile without first-run keys belongs to
/// an existing user. Upgraded profiles must not be shown onboarding or the
/// automatic tour again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FirstRunSignals {
    /// A `settings.json` file existed on disk.
    pub had_file: bool,
    /// The parsed settings file already contained an `onboarding_done` key.
    pub had_onboarding_key: bool,
    /// `workspace.json` lists at least one project.
    pub has_projects: bool,
    /// `connections.json` has saved entries or an active connection.
    pub has_connections: bool,
    /// The settings file was an empty JSON object `{}`.
    pub empty_object: bool,
}

/// Applies the one-time upgrade inference for a settings profile.
///
/// A profile that already has `onboarding_done` is left untouched. A missing
/// settings file or an empty `{}` stays fresh. Any existing profile with
/// projects or saved connections (or legacy `endpoint` / `workspace` values in
/// the settings itself) is treated as already onboarded and as having seen the
/// current tour.
pub fn migrate_first_run(settings: &mut Settings, signals: FirstRunSignals) -> bool {
    if !signals.had_file || signals.had_onboarding_key || signals.empty_object {
        return false;
    }
    let legacy_target = settings.endpoint.is_some() || settings.workspace.is_some();
    if !(signals.has_projects || signals.has_connections || legacy_target) {
        return false;
    }
    settings.onboarding_done = true;
    settings.onboarding_skipped = false;
    settings.tour_seen_version = Some(TOUR_VERSION);
    true
}

/// Detects a legacy profile from raw `workspace.json` / `connections.json`
/// bytes without loading either store (and without touching the keychain).
pub fn profile_file_signals(
    workspace_json: Option<&[u8]>,
    connections_json: Option<&[u8]>,
) -> (bool, bool) {
    let has_projects = workspace_json.is_some_and(|bytes| {
        if rchamber_app::vault::looks_like_envelope(bytes) {
            return true;
        }
        serde_json::from_slice::<serde_json::Value>(bytes)
            .ok()
            .and_then(|value| {
                value
                    .get("projects")
                    .and_then(|v| v.as_array())
                    .map(|projects| !projects.is_empty())
            })
            .unwrap_or(false)
    });
    let has_connections = connections_json.is_some_and(|bytes| {
        let Ok(value) = serde_json::from_slice::<serde_json::Value>(bytes) else {
            return false;
        };
        let entries = value
            .get("connections")
            .and_then(|v| v.as_array())
            .is_some_and(|connections| !connections.is_empty());
        let active = value
            .get("active")
            .and_then(|v| v.as_str())
            .is_some_and(|active| !active.trim().is_empty());
        entries || active
    });
    (has_projects, has_connections)
}

impl Settings {
    pub fn load() -> Self {
        let (mut settings, legacy) = match path() {
            Some(path) => match std::fs::read_to_string(&path) {
                Ok(text) => {
                    let parsed = serde_json::from_str::<serde_json::Value>(&text).ok();
                    let has_appearance = parsed
                        .as_ref()
                        .is_some_and(|value| value.get("appearance").is_some());
                    let has_onboarding_key = parsed
                        .as_ref()
                        .is_some_and(|value| value.get("onboarding_done").is_some());
                    let is_empty_object = parsed
                        .as_ref()
                        .is_some_and(|value| value.as_object().is_some_and(|map| map.is_empty()));
                    let mut settings = serde_json::from_str::<Self>(&text).unwrap_or_default();
                    if !has_onboarding_key && !is_empty_object {
                        let workspace_bytes = rchamber_app::WorkspaceStore::path()
                            .and_then(|path| std::fs::read(path).ok());
                        let connections_bytes = rchamber_app::ConnectionsStore::path()
                            .and_then(|path| std::fs::read(path).ok());
                        let (has_projects, has_connections) = profile_file_signals(
                            workspace_bytes.as_deref(),
                            connections_bytes.as_deref(),
                        );
                        migrate_first_run(
                            &mut settings,
                            FirstRunSignals {
                                had_file: true,
                                had_onboarding_key: has_onboarding_key,
                                has_projects,
                                has_connections,
                                empty_object: is_empty_object,
                            },
                        );
                    }
                    (settings, !has_appearance)
                }
                Err(_) => (Self::default(), true),
            },
            None => (Self::default(), true),
        };
        settings.theme_migrated = legacy;
        settings.migrate_shell_widths();
        crate::motion::set_reduced_motion(settings.reduce_motion);
        settings
    }

    fn migrate_shell_widths(&mut self) {
        if (self.sidebar_width - 280.0).abs() < f32::EPSILON {
            self.sidebar_width = default_sidebar_width();
        }
        if (self.zone_width - 640.0).abs() < f32::EPSILON {
            self.zone_width = default_zone_width();
        }
        if (self.bottom_height - 320.0).abs() < f32::EPSILON {
            self.bottom_height = default_bottom_height();
        }
    }

    pub fn resolve_theme_migration(&mut self, system_dark: bool) {
        if !self.theme_migrated {
            return;
        }
        self.theme_migrated = false;
        self.appearance.brightness = match self.theme {
            ThemeMode::Dark => 0.0,
            ThemeMode::Light => 1.0,
            ThemeMode::System => {
                if system_dark {
                    0.0
                } else {
                    1.0
                }
            }
        };
    }

    pub fn save(&self) {
        let Some(path) = path() else {
            return;
        };
        if let Ok(text) = serde_json::to_string_pretty(self) {
            write_private(&path, &text);
        }
    }
}

fn write_private(path: &std::path::Path, text: &str) {
    let Some(parent) = path.parent() else {
        return;
    };
    if std::fs::create_dir_all(parent).is_err() {
        return;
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
    let tmp = path.with_extension(format!("tmp-{}-{stamp}", std::process::id()));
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
        return;
    }
    let _ = std::fs::rename(tmp, path);
}

pub fn path() -> Option<PathBuf> {
    Some(crate::os_integration::config_dir()?.join("settings.json"))
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct DraftStore {
    #[serde(default)]
    pub drafts: std::collections::HashMap<String, String>,
}

pub fn load_drafts() -> std::collections::HashMap<String, String> {
    let Some(path) = drafts_path() else {
        return Default::default();
    };
    if rchamber_app::vault::enabled() {
        return load_drafts_at(&path, true, rchamber_app::vault::keychain_store());
    }
    match std::fs::read(&path) {
        // A sealed file left from when the vault was on is still opened if possible.
        Ok(bytes) if rchamber_app::vault::looks_like_envelope(&bytes) => {
            load_drafts_at(&path, false, rchamber_app::vault::keychain_store())
        }
        _ => load_plain_drafts(&path),
    }
}

fn load_plain_drafts(path: &std::path::Path) -> std::collections::HashMap<String, String> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            rchamber_app::vault::mark_save_blocked(path, false);
            return Default::default();
        }
        Err(error) => {
            rchamber_app::vault::mark_save_blocked(path, true);
            rchamber_app::vault::push_notice(format!(
                "Could not read {}: {error}. Saving is blocked so the unreadable drafts file is not overwritten.",
                path.display()
            ));
            return Default::default();
        }
    };
    let text = match String::from_utf8(bytes) {
        Ok(text) => text,
        Err(_) => {
            quarantine_corrupt_drafts(path, "drafts.json was not valid UTF-8");
            return Default::default();
        }
    };
    match serde_json::from_str::<DraftStore>(&text) {
        Ok(store) => {
            rchamber_app::vault::mark_save_blocked(path, false);
            store.drafts
        }
        Err(_) => {
            quarantine_corrupt_drafts(path, "drafts.json was not valid JSON");
            Default::default()
        }
    }
}

fn quarantine_corrupt_drafts(path: &std::path::Path, reason: &str) {
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_millis() as u64)
        .unwrap_or_default();
    let corrupt = path.with_file_name(format!("drafts.corrupt-{stamp}.json"));
    match std::fs::rename(path, &corrupt) {
        Ok(()) => {
            rchamber_app::vault::mark_save_blocked(path, false);
            rchamber_app::vault::push_notice(format!(
                "{reason}; preserved it as {} and started with empty drafts.",
                corrupt.display()
            ));
        }
        Err(error) => {
            rchamber_app::vault::mark_save_blocked(path, true);
            rchamber_app::vault::push_notice(format!(
                "{reason} and could not be moved aside ({error}); saving is blocked so the file is not overwritten."
            ));
        }
    }
}

/// Vault-aware draft load with an explicit path and secret store.
pub fn load_drafts_at(
    path: &std::path::Path,
    vault_enabled: bool,
    store: &dyn rchamber_trust::SecretStore,
) -> std::collections::HashMap<String, String> {
    match rchamber_app::vault::load_state_with_validator(
        path,
        &rchamber_app::vault::drafts_aad(),
        vault_enabled,
        store,
        |bytes| serde_json::from_slice::<DraftStore>(bytes).is_ok(),
    ) {
        rchamber_app::vault::LoadedState::Missing | rchamber_app::vault::LoadedState::Failed => {
            Default::default()
        }
        rchamber_app::vault::LoadedState::Bytes(bytes) => match std::str::from_utf8(&bytes) {
            Ok(text) => match serde_json::from_str::<DraftStore>(text) {
                Ok(store) => store.drafts,
                Err(_) => {
                    quarantine_corrupt_drafts(path, "drafts.json was not valid JSON");
                    Default::default()
                }
            },
            Err(_) => {
                quarantine_corrupt_drafts(path, "drafts.json was not valid UTF-8");
                Default::default()
            }
        },
    }
}

pub fn save_drafts(drafts: &std::collections::HashMap<String, String>) {
    let Some(path) = drafts_path() else {
        return;
    };
    if rchamber_app::vault::save_blocked(&path) {
        rchamber_app::vault::push_notice(rchamber_app::vault::blocked_save_notice(&path));
        return;
    }
    if rchamber_app::vault::enabled() {
        save_drafts_at(&path, drafts, true, rchamber_app::vault::keychain_store());
        return;
    }
    if rchamber_app::vault::file_is_envelope(&path)
        && rchamber_app::vault::must_preserve_sealed_file(
            &path,
            false,
            rchamber_app::vault::keychain_store(),
        )
    {
        rchamber_app::vault::push_notice(
            "Could not save drafts.json: the OS keychain is unavailable and the existing file is sealed. The sealed file was left untouched.",
        );
        return;
    }
    save_plain_drafts(&path, drafts);
}

fn save_plain_drafts(path: &std::path::Path, drafts: &std::collections::HashMap<String, String>) {
    let store = DraftStore {
        drafts: drafts.clone(),
    };
    if let Ok(text) = serde_json::to_string_pretty(&store) {
        write_private(path, &text);
    }
}

/// Vault-aware draft save with an explicit path and secret store.
pub fn save_drafts_at(
    path: &std::path::Path,
    drafts: &std::collections::HashMap<String, String>,
    vault_enabled: bool,
    store: &dyn rchamber_trust::SecretStore,
) {
    if rchamber_app::vault::save_blocked(path) {
        rchamber_app::vault::push_notice(rchamber_app::vault::blocked_save_notice(path));
        return;
    }
    let document = DraftStore {
        drafts: drafts.clone(),
    };
    let Ok(text) = serde_json::to_string_pretty(&document) else {
        return;
    };
    if rchamber_app::vault::try_save_sealed(
        path,
        &rchamber_app::vault::drafts_aad(),
        text.as_bytes(),
        vault_enabled,
        store,
    ) {
        return;
    }
    if rchamber_app::vault::must_preserve_sealed_file(path, vault_enabled, store) {
        rchamber_app::vault::push_notice(format!(
            "Could not save {}: the OS keychain is unavailable and the existing file is sealed. The sealed file was left untouched.",
            path.file_name()
                .and_then(|name| name.to_str())
                .unwrap_or("drafts file")
        ));
        return;
    }
    write_private(path, &text);
}

fn drafts_path() -> Option<PathBuf> {
    Some(crate::os_integration::config_dir()?.join("drafts.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn draft_starters_persist_and_default_to_empty() {
        let mut settings = Settings::default();
        assert!(settings.draft_starters.is_empty());
        settings.draft_starters = vec!["command:deploy".into(), "skill:code-review".into()];
        let text = serde_json::to_string(&settings).unwrap();
        let restored: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(restored.draft_starters, settings.draft_starters);
        let legacy: Settings = serde_json::from_str("{}").unwrap();
        assert!(legacy.draft_starters.is_empty());
    }

    #[test]
    fn housekeeping_model_defaults_to_none_and_round_trips() {
        let fresh = Settings::default();
        assert!(fresh.housekeeping_model.is_none());
        let legacy: Settings = serde_json::from_str("{}").unwrap();
        assert!(legacy.housekeeping_model.is_none());

        let mut settings = Settings::default();
        let model = rchamber_api::models::ModelRef {
            id: "small".into(),
            provider_id: "prov".into(),
            variant: Some("low".into()),
        };
        settings.housekeeping_model = Some(model.clone());
        let text = serde_json::to_string(&settings).unwrap();
        assert!(text.contains("\"housekeeping_model\""));
        let restored: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(restored.housekeeping_model, Some(model));
    }

    #[test]
    fn appearance_persists_without_the_migration_marker() {
        let mut settings = Settings::default();
        settings.appearance.brightness = 0.25;
        settings.appearance.dark_theme = "nord-dark".into();
        let text = serde_json::to_string(&settings).unwrap();
        assert!(!text.contains("theme_migrated"));
        let restored: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(restored.appearance, settings.appearance);
        assert!(!restored.theme_migrated);
    }

    #[test]
    fn vault_drafts_roundtrip_and_migrate_plaintext_on_next_save() {
        use rchamber_trust::MemoryStore;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("drafts.json");
        let mut drafts = std::collections::HashMap::new();
        drafts.insert("ses_1".to_string(), "unsent private draft".to_string());
        let secrets = MemoryStore::new();

        // Plaintext mode keeps the old format.
        save_drafts_at(&path, &drafts, false, &secrets);
        let plaintext = std::fs::read(&path).unwrap();
        assert!(
            std::str::from_utf8(&plaintext)
                .unwrap()
                .contains("unsent private draft")
        );

        // Turning the vault on reads the plaintext file and seals the next save.
        assert_eq!(load_drafts_at(&path, true, &secrets), drafts);
        assert!(path.exists());
        save_drafts_at(&path, &drafts, true, &secrets);
        let sealed = std::fs::read(&path).unwrap();
        assert!(rchamber_app::vault::looks_like_envelope(&sealed));
        assert!(
            !std::str::from_utf8(&sealed)
                .unwrap()
                .contains("unsent private draft")
        );
        assert_eq!(load_drafts_at(&path, true, &secrets), drafts);
        // Still readable if the toggle is off but the file is sealed.
        assert_eq!(load_drafts_at(&path, false, &secrets), drafts);
    }

    #[test]
    fn corrupt_drafts_are_quarantined_and_unreadable_drafts_block_saving() {
        use rchamber_trust::MemoryStore;

        let dir = tempfile::tempdir().unwrap();
        let store = MemoryStore::new();
        let _ = rchamber_app::vault::take_notices();

        // Invalid UTF-8 with the vault off is moved aside, not overwritten.
        let utf8 = dir.path().join("drafts-utf8.json");
        let bytes = [0xff, 0xfe, 0xfd];
        std::fs::write(&utf8, bytes).unwrap();
        assert!(load_drafts_at(&utf8, false, &store).is_empty());
        assert!(!utf8.exists());
        let moved: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|path| {
                path.file_name()
                    .unwrap()
                    .to_string_lossy()
                    .starts_with("drafts.corrupt-")
            })
            .collect();
        assert_eq!(moved.len(), 1);
        assert_eq!(std::fs::read(&moved[0]).unwrap(), bytes);
        let notices = rchamber_app::vault::take_notices();
        assert!(
            notices
                .iter()
                .any(|notice| notice.contains("not valid UTF-8")),
            "expected corrupt drafts notice, got {notices:?}"
        );

        // Invalid JSON is moved aside too and saving is not blocked.
        let json = dir.path().join("drafts-json.json");
        std::fs::write(&json, "{\"drafts\": [broken").unwrap();
        assert!(load_drafts_at(&json, false, &store).is_empty());
        assert!(!json.exists());
        assert!(!rchamber_app::vault::save_blocked(&json));
        let notices = rchamber_app::vault::take_notices();
        assert!(
            notices
                .iter()
                .any(|notice| notice.contains("not valid JSON")),
            "expected corrupt drafts notice, got {notices:?}"
        );

        // An unreadable path (a directory here) blocks saves until resolved.
        assert!(load_drafts_at(dir.path(), false, &store).is_empty());
        assert!(rchamber_app::vault::save_blocked(dir.path()));
        let _ = rchamber_app::vault::take_notices();
        rchamber_app::vault::mark_save_blocked(dir.path(), false);
    }

    #[test]
    fn vault_drafts_wrong_key_quarantines_instead_of_losing_bytes() {
        use rchamber_trust::MemoryStore;
        use rchamber_trust::sealed::seal_for_keychain;

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("drafts.json");
        let mut drafts = std::collections::HashMap::new();
        drafts.insert("ses_1".to_string(), "draft body".to_string());
        let owner = MemoryStore::new();
        save_drafts_at(&path, &drafts, true, &owner);
        let sealed = std::fs::read(&path).unwrap();

        let other = MemoryStore::new();
        let _ = seal_for_keychain(&other, &rchamber_app::vault::workspace_aad(), b"other").unwrap();
        let loaded = load_drafts_at(&path, true, &other);
        assert!(loaded.is_empty());
        assert!(!path.exists());
        let moved: Vec<_> = std::fs::read_dir(dir.path())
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
        assert_eq!(moved.len(), 1);
        assert_eq!(std::fs::read(&moved[0]).unwrap(), sealed);
        let _ = rchamber_app::vault::take_notices();
    }

    #[test]
    fn terminal_shell_settings_default_off_and_round_trip() {
        let fresh = Settings::default();
        assert_eq!(fresh.terminal_shell, None);
        assert!(!fresh.terminal_login_shell);
        let legacy: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(legacy.terminal_shell, None);
        assert!(!legacy.terminal_login_shell);

        let settings = Settings {
            terminal_shell: Some("/bin/zsh".into()),
            terminal_login_shell: true,
            ..Settings::default()
        };
        let text = serde_json::to_string(&settings).unwrap();
        let back: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(back.terminal_shell.as_deref(), Some("/bin/zsh"));
        assert!(back.terminal_login_shell);
    }

    #[test]
    fn first_run_fields_default_off_and_round_trip() {
        let fresh = Settings::default();
        assert!(!fresh.onboarding_done);
        assert!(!fresh.onboarding_skipped);
        assert_eq!(fresh.onboarding_version, None);
        assert_eq!(fresh.onboarding_last_step, None);
        assert_eq!(fresh.tour_seen_version, None);
        assert_eq!(fresh.opencode_binary, None);

        let empty: Settings = serde_json::from_str("{}").unwrap();
        assert!(!empty.onboarding_done);
        assert!(!empty.onboarding_skipped);

        let settings = Settings {
            onboarding_done: true,
            onboarding_skipped: true,
            onboarding_version: Some(ONBOARDING_VERSION),
            onboarding_last_step: Some("remote".into()),
            tour_seen_version: Some(TOUR_VERSION),
            opencode_binary: Some("/opt/opencode/bin/opencode".into()),
            ..Settings::default()
        };
        let text = serde_json::to_string(&settings).unwrap();
        let back: Settings = serde_json::from_str(&text).unwrap();
        assert!(back.onboarding_done);
        assert!(back.onboarding_skipped);
        assert_eq!(back.onboarding_version, Some(ONBOARDING_VERSION));
        assert_eq!(back.onboarding_last_step.as_deref(), Some("remote"));
        assert_eq!(back.tour_seen_version, Some(TOUR_VERSION));
        assert_eq!(
            back.opencode_binary.as_deref(),
            Some("/opt/opencode/bin/opencode")
        );
    }

    #[test]
    fn upgrade_migration_marks_existing_profiles_but_keeps_fresh_profiles_fresh() {
        let mut upgraded =
            serde_json::from_str::<Settings>(include_str!("../tests/fixtures/settings-0.4.0.json"))
                .unwrap();
        assert!(!upgraded.onboarding_done);
        assert!(migrate_first_run(
            &mut upgraded,
            FirstRunSignals {
                had_file: true,
                had_onboarding_key: false,
                has_projects: true,
                has_connections: false,
                ..Default::default()
            }
        ));
        assert!(upgraded.onboarding_done);
        assert!(!upgraded.onboarding_skipped);
        assert_eq!(upgraded.tour_seen_version, Some(TOUR_VERSION));

        // Explicit onboarding keys are never overwritten.
        let mut explicit = Settings::default();
        assert!(!migrate_first_run(
            &mut explicit,
            FirstRunSignals {
                had_file: true,
                had_onboarding_key: true,
                has_projects: true,
                has_connections: true,
                ..Default::default()
            }
        ));
        assert!(!explicit.onboarding_done);

        // Absent file or `{}` stay fresh even if files exist beside it.
        let mut absent = Settings::default();
        assert!(!migrate_first_run(
            &mut absent,
            FirstRunSignals {
                had_file: false,
                has_projects: true,
                has_connections: true,
                ..Default::default()
            }
        ));
        assert!(!absent.onboarding_done);
        let mut empty = serde_json::from_str::<Settings>("{}").unwrap();
        assert!(!migrate_first_run(
            &mut empty,
            FirstRunSignals {
                had_file: true,
                has_projects: true,
                has_connections: true,
                empty_object: true,
                ..Default::default()
            }
        ));
        assert!(!empty.onboarding_done);

        // Legacy endpoint or workspace values also mark the profile as upgraded.
        for legacy in [
            Settings {
                endpoint: Some("http://127.0.0.1:4096".into()),
                ..Settings::default()
            },
            Settings {
                workspace: Some("/tmp/project".into()),
                ..Settings::default()
            },
        ] {
            let mut settings = legacy;
            assert!(migrate_first_run(
                &mut settings,
                FirstRunSignals {
                    had_file: true,
                    had_onboarding_key: false,
                    has_projects: false,
                    has_connections: false,
                    ..Default::default()
                }
            ));
            assert!(settings.onboarding_done);
            assert_eq!(settings.tour_seen_version, Some(TOUR_VERSION));
        }
    }

    #[test]
    fn profile_file_signals_read_projects_and_connections_without_loading_stores() {
        let workspace = br#"{"projects":[{"id":"p1"}]}"#;
        let connections = br#"{"active":"conn:1","connections":[{"id":"conn:1"}]}"#;
        assert_eq!(
            profile_file_signals(Some(workspace), Some(connections)),
            (true, true)
        );
        assert_eq!(
            profile_file_signals(Some(br#"{"projects":[]}"#), Some(br#"{}"#)),
            (false, false)
        );
        assert_eq!(
            profile_file_signals(None, Some(br#"{"active":"conn:2"}"#)),
            (false, true)
        );
        assert_eq!(profile_file_signals(None, None), (false, false));
    }

    #[test]
    fn legacy_theme_mode_seeds_brightness_once() {
        let mut settings = Settings {
            theme: ThemeMode::Light,
            theme_migrated: true,
            ..Settings::default()
        };
        settings.resolve_theme_migration(true);
        assert_eq!(settings.appearance.brightness, 1.0);
        assert!(!settings.theme_migrated);
        settings.theme = ThemeMode::Dark;
        settings.resolve_theme_migration(false);
        assert_eq!(settings.appearance.brightness, 1.0);
        settings.theme_migrated = true;
        settings.resolve_theme_migration(true);
        assert_eq!(settings.appearance.brightness, 0.0);
        settings.theme = ThemeMode::System;
        settings.theme_migrated = true;
        settings.resolve_theme_migration(false);
        assert_eq!(settings.appearance.brightness, 1.0);
    }
}

#[cfg(test)]
mod worktree_settings_tests {
    use super::*;
    use rchamber_api::models::ModelRef;

    #[test]
    fn worktree_root_and_housekeeping_model_roundtrip_with_defaults() {
        let legacy: Settings = serde_json::from_str("{}").unwrap();
        assert!(legacy.worktree_root.is_none());
        assert!(legacy.housekeeping_model.is_none());

        let settings = Settings {
            worktree_root: Some("/tmp/worktrees".into()),
            housekeeping_model: Some(ModelRef {
                id: "judge".into(),
                provider_id: "provider".into(),
                variant: None,
            }),
            ..Settings::default()
        };
        let text = serde_json::to_string_pretty(&settings).unwrap();
        let restored: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(restored.worktree_root.as_deref(), Some("/tmp/worktrees"));
        let model = restored.housekeeping_model.expect("housekeeping model");
        assert_eq!(model.key(), "provider/judge");
        // Older settings files without the new keys still load.
        let fixture: Settings =
            serde_json::from_str(include_str!("../tests/fixtures/settings-0.4.0.json")).unwrap();
        assert!(fixture.worktree_root.is_none());
        assert!(fixture.housekeeping_model.is_none());
    }

    #[test]
    fn usage_and_quota_settings_default_safely_and_round_trip() {
        let fresh = Settings::default();
        assert!(fresh.cost_warn_yellow.is_none());
        assert!(fresh.cost_warn_red.is_none());
        assert!(fresh.quota_providers.is_empty());
        assert!(!fresh.quota_reset_absolute);
        // Legacy settings files without the keys load with warnings off and
        // every quota provider opt-out.
        let legacy: Settings = serde_json::from_str("{}").unwrap();
        assert!(legacy.cost_warn_yellow.is_none());
        assert!(legacy.cost_warn_red.is_none());
        assert!(legacy.quota_providers.is_empty());

        let settings = Settings {
            cost_warn_yellow: Some(2.5),
            cost_warn_red: Some(10.0),
            quota_providers: vec!["claude".into(), "codex".into()],
            quota_reset_absolute: true,
            ..Settings::default()
        };
        let text = serde_json::to_string(&settings).unwrap();
        assert!(text.contains("\"cost_warn_yellow\""));
        assert!(text.contains("\"quota_providers\""));
        let restored: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(restored.cost_warn_yellow, Some(2.5));
        assert_eq!(restored.cost_warn_red, Some(10.0));
        assert_eq!(
            restored.quota_providers,
            vec!["claude".to_string(), "codex".to_string()]
        );
        assert!(restored.quota_reset_absolute);
    }

    #[test]
    fn cost_threshold_settings_validation_rejects_yellow_at_or_above_red() {
        use rchamber_app::{CostLevel, classify_cost, validate_cost_thresholds};

        assert!(validate_cost_thresholds(Some(2.0), Some(10.0)).is_ok());
        assert_eq!(
            validate_cost_thresholds(Some(10.0), Some(10.0)).unwrap_err(),
            "Yellow must be lower than red."
        );
        assert!(validate_cost_thresholds(Some(12.0), Some(10.0)).is_err());
        assert!(validate_cost_thresholds(Some(2.0), None).is_err());
        assert!(validate_cost_thresholds(None, Some(10.0)).is_err());
        assert!(validate_cost_thresholds(Some(-1.0), Some(10.0)).is_err());
        assert!(validate_cost_thresholds(None, None).is_ok());

        assert_eq!(classify_cost(1.0, Some(2.0), Some(10.0)), CostLevel::Normal);
        assert_eq!(classify_cost(2.0, Some(2.0), Some(10.0)), CostLevel::Yellow);
        assert_eq!(classify_cost(10.5, Some(2.0), Some(10.0)), CostLevel::Red);
        assert_eq!(classify_cost(50.0, None, None), CostLevel::Normal);
    }
}

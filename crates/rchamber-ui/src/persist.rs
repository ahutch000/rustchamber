use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::theme::ThemeMode;
use crate::theme_store::ThemeSettings;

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
    #[serde(default = "default_true")]
    pub desktop_notifications: bool,
    #[serde(default)]
    pub vault_enabled: bool,
    #[serde(default = "default_true")]
    pub audit_enabled: bool,
    #[serde(skip)]
    pub theme_migrated: bool,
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
            desktop_notifications: true,
            vault_enabled: false,
            audit_enabled: true,
            theme_migrated: false,
        }
    }
}

impl Settings {
    pub fn load() -> Self {
        let (mut settings, legacy) = match path() {
            Some(path) => match std::fs::read_to_string(path) {
                Ok(text) => {
                    let has_appearance = serde_json::from_str::<serde_json::Value>(&text)
                        .ok()
                        .is_some_and(|value| value.get("appearance").is_some());
                    (
                        serde_json::from_str::<Self>(&text).unwrap_or_default(),
                        !has_appearance,
                    )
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
    let base = directories::BaseDirs::new()?;
    Some(base.config_dir().join("rustchamber").join("settings.json"))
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
    let base = directories::BaseDirs::new()?;
    Some(base.config_dir().join("rustchamber").join("drafts.json"))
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

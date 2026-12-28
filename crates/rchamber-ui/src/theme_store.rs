use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use eframe::egui::Color32;
use serde::Deserialize;

use crate::theme::{self, Palette};

pub const MAX_IMPORTED_THEME_BYTES: usize = 512 * 1024;
const MAX_IMPORTED_THEME_FILES: usize = 64;
const THEME_PAIR_DARK_TEMPLATE: &str = include_str!("../assets/themes/rustchamber-dark.json");
const THEME_PAIR_LIGHT_TEMPLATE: &str = include_str!("../assets/themes/rustchamber-light.json");

pub const UI_SCALE_MIN: f32 = 0.85;
pub const UI_SCALE_MAX: f32 = 1.25;
pub const SPACING_SCALE_MIN: f32 = 0.9;
pub const SPACING_SCALE_MAX: f32 = 1.15;
pub const CODE_SIZE_MIN: f32 = 9.0;
pub const CODE_SIZE_MAX: f32 = 22.0;
pub const TERMINAL_SIZE_MIN: f32 = 9.0;
pub const TERMINAL_SIZE_MAX: f32 = 24.0;
pub const CHAT_SCALE_MIN: f32 = 0.8;
pub const CHAT_SCALE_MAX: f32 = 1.4;
pub const DEFAULT_CODE_SIZE: f32 = 13.0;
pub const DEFAULT_TERMINAL_SIZE: f32 = 14.0;

pub const UI_WEIGHTS: [(&str, &str); 3] = [
    ("normal", "Normal"),
    ("balanced", "Balanced"),
    ("strong", "Strong"),
];

pub const UI_FONTS: [(&str, &str); 3] = [
    ("inter", "Inter"),
    ("mono", "JetBrains Mono"),
    ("serif", "Instrument Serif"),
];

pub const CODE_FONTS: [(&str, &str); 3] = [
    ("jetbrains-mono", "JetBrains Mono"),
    ("inter", "Inter"),
    ("serif", "Instrument Serif"),
];

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct ThemeSettings {
    pub dark_theme: String,
    pub light_theme: String,
    pub brightness: f32,
    pub ui_scale: f32,
    pub ui_weight: String,
    pub ui_font: String,
    pub code_font: String,
    pub code_size: f32,
    pub terminal_size: f32,
    pub chat_scale: f32,
    pub spacing_scale: f32,
    pub animated: bool,
    pub language: String,
    pub time_format: String,
    pub week_start: String,
}

impl Default for ThemeSettings {
    fn default() -> Self {
        Self {
            dark_theme: "rustchamber-dark".into(),
            light_theme: "rustchamber-light".into(),
            brightness: 0.0,
            ui_scale: 1.0,
            ui_weight: "normal".into(),
            ui_font: "inter".into(),
            code_font: "jetbrains-mono".into(),
            code_size: DEFAULT_CODE_SIZE,
            terminal_size: DEFAULT_TERMINAL_SIZE,
            chat_scale: 1.0,
            spacing_scale: 1.0,
            animated: true,
            language: "en".into(),
            time_format: "auto".into(),
            week_start: "auto".into(),
        }
    }
}

impl ThemeSettings {
    pub fn is_dark(&self) -> bool {
        self.brightness < 0.5
    }

    pub fn active_theme(&self) -> &str {
        if self.is_dark() {
            &self.dark_theme
        } else {
            &self.light_theme
        }
    }

    pub fn zoom(&self) -> f32 {
        self.ui_scale.clamp(UI_SCALE_MIN, UI_SCALE_MAX)
    }

    pub fn spacing(&self) -> f32 {
        self.spacing_scale
            .clamp(SPACING_SCALE_MIN, SPACING_SCALE_MAX)
    }

    pub fn code_scale(&self) -> f32 {
        (self.code_size.clamp(CODE_SIZE_MIN, CODE_SIZE_MAX) / DEFAULT_CODE_SIZE).clamp(0.6, 2.0)
    }

    pub fn terminal_scale(&self) -> f32 {
        (self
            .terminal_size
            .clamp(TERMINAL_SIZE_MIN, TERMINAL_SIZE_MAX)
            / DEFAULT_TERMINAL_SIZE)
            .clamp(0.6, 2.0)
    }

    pub fn weight(&self) -> &str {
        match self.ui_weight.as_str() {
            "balanced" | "strong" => self.ui_weight.as_str(),
            _ => "normal",
        }
    }

    pub fn normalize(&mut self) {
        self.brightness = self.brightness.clamp(0.0, 1.0);
        self.ui_scale = self.zoom();
        self.spacing_scale = self.spacing();
        self.code_size = self.code_size.clamp(CODE_SIZE_MIN, CODE_SIZE_MAX);
        self.terminal_size = self
            .terminal_size
            .clamp(TERMINAL_SIZE_MIN, TERMINAL_SIZE_MAX);
        self.chat_scale = self.chat_scale.clamp(CHAT_SCALE_MIN, CHAT_SCALE_MAX);
        if theme_palette(&self.dark_theme, true).is_none() {
            self.dark_theme = ThemeSettings::default().dark_theme;
        }
        if theme_palette(&self.light_theme, false).is_none() {
            self.light_theme = ThemeSettings::default().light_theme;
        }
    }
}

#[derive(Clone, Debug)]
struct ThemeDoc {
    id: String,
    name: String,
    variant: String,
    colors: Colors,
}

#[derive(Clone, Debug, Default, Deserialize)]
struct Metadata {
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    variant: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Colors {
    primary: PrimaryColors,
    surface: SurfaceColors,
    interactive: InteractiveColors,
    status: StatusColors,
    chat: ChatColors,
    markdown: MarkdownColors,
    tools: ToolColors,
    syntax: SyntaxColors,
    pr: PrColors,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct PrimaryColors {
    base: String,
    hover: String,
    active: String,
    muted: String,
    foreground: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct SurfaceColors {
    background: String,
    foreground: String,
    muted: String,
    muted_foreground: String,
    elevated: String,
    subtle: String,
    overlay: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct InteractiveColors {
    border: String,
    selection: String,
    selection_foreground: String,
    border_hover: String,
    border_focus: String,
    focus: String,
    focus_ring: String,
    hover: String,
    active: String,
    cursor: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct StatusColors {
    error: String,
    warning: String,
    success: String,
    info: String,
    error_foreground: String,
    warning_foreground: String,
    success_foreground: String,
    info_foreground: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ChatColors {
    user_message_background: String,
    divider: String,
    background: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct MarkdownColors {
    link: String,
    link_hover: String,
    inline_code: String,
    inline_code_background: String,
    blockquote: String,
    blockquote_border: String,
    list_marker: String,
    bold: String,
    italic: String,
    hr: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct ToolColors {
    border: String,
    icon: String,
    title: String,
    description: String,
    edit: EditColors,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct EditColors {
    added_background: String,
    removed_background: String,
    modified_background: String,
    line_number: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct SyntaxColors {
    base: SyntaxBaseColors,
    tokens: SyntaxTokenColors,
    highlights: SyntaxHighlightColors,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct SyntaxBaseColors {
    background: String,
    comment: String,
    keyword: String,
    string: String,
    number: String,
    function: String,
    variable: String,
    #[serde(rename = "type")]
    type_name: String,
    operator: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct SyntaxTokenColors {
    class_name: String,
    punctuation: String,
    variable_property: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct SyntaxHighlightColors {
    diff_added: String,
    diff_removed: String,
    diff_modified: String,
    diff_modified_background: String,
}

#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct PrColors {
    open: String,
    blocked: String,
    merged: String,
    closed: String,
}

#[derive(Deserialize)]
struct ThemeFile {
    metadata: Metadata,
    colors: Colors,
}

const THEME_SOURCES: &[&str] = &[
    include_str!("../assets/themes/aura-dark.json"),
    include_str!("../assets/themes/aura-light.json"),
    include_str!("../assets/themes/ayu-dark.json"),
    include_str!("../assets/themes/ayu-light.json"),
    include_str!("../assets/themes/carbonfox-dark.json"),
    include_str!("../assets/themes/carbonfox-light.json"),
    include_str!("../assets/themes/catppuccin-dark.json"),
    include_str!("../assets/themes/catppuccin-light.json"),
    include_str!("../assets/themes/cursor-dark.json"),
    include_str!("../assets/themes/cursor-light.json"),
    include_str!("../assets/themes/dracula-dark.json"),
    include_str!("../assets/themes/dracula-light.json"),
    include_str!("../assets/themes/everforest-dark.json"),
    include_str!("../assets/themes/everforest-light.json"),
    include_str!("../assets/themes/flexoki-dark.json"),
    include_str!("../assets/themes/flexoki-light.json"),
    include_str!("../assets/themes/github-dark.json"),
    include_str!("../assets/themes/github-light.json"),
    include_str!("../assets/themes/gruvbox-dark.json"),
    include_str!("../assets/themes/gruvbox-light.json"),
    include_str!("../assets/themes/jetbrains-dark.json"),
    include_str!("../assets/themes/jetbrains-light.json"),
    include_str!("../assets/themes/kanagawa-dark.json"),
    include_str!("../assets/themes/kanagawa-light.json"),
    include_str!("../assets/themes/material-dark.json"),
    include_str!("../assets/themes/material-light.json"),
    include_str!("../assets/themes/mono-dark.json"),
    include_str!("../assets/themes/mono-light.json"),
    include_str!("../assets/themes/mono-plus-dark.json"),
    include_str!("../assets/themes/mono-plus-light.json"),
    include_str!("../assets/themes/monokai-dark.json"),
    include_str!("../assets/themes/monokai-light.json"),
    include_str!("../assets/themes/nightowl-dark.json"),
    include_str!("../assets/themes/nightowl-light.json"),
    include_str!("../assets/themes/nord-dark.json"),
    include_str!("../assets/themes/nord-light.json"),
    include_str!("../assets/themes/onedarkpro-dark.json"),
    include_str!("../assets/themes/onedarkpro-light.json"),
    include_str!("../assets/themes/patina-dark.json"),
    include_str!("../assets/themes/patina-light.json"),
    include_str!("../assets/themes/rustchamber-dark.json"),
    include_str!("../assets/themes/rustchamber-light.json"),
    include_str!("../assets/themes/opencode-dark.json"),
    include_str!("../assets/themes/opencode-light.json"),
    include_str!("../assets/themes/osaka-jade-refined-dark.json"),
    include_str!("../assets/themes/osaka-jade-refined-light.json"),
    include_str!("../assets/themes/rosepine-dark.json"),
    include_str!("../assets/themes/rosepine-light.json"),
    include_str!("../assets/themes/solarized-dark.json"),
    include_str!("../assets/themes/solarized-light.json"),
    include_str!("../assets/themes/tokyonight-dark.json"),
    include_str!("../assets/themes/tokyonight-light.json"),
    include_str!("../assets/themes/vercel-dark.json"),
    include_str!("../assets/themes/vercel-light.json"),
    include_str!("../assets/themes/vesper-dark.json"),
    include_str!("../assets/themes/vesper-light.json"),
    include_str!("../assets/themes/vitesse-dark-dark.json"),
    include_str!("../assets/themes/vitesse-light-light.json"),
];

fn catalog() -> &'static [ThemeDoc] {
    static CATALOG: OnceLock<Vec<ThemeDoc>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        THEME_SOURCES
            .iter()
            .filter_map(|source| {
                let file: ThemeFile = serde_json::from_str(source).ok()?;
                Some(ThemeDoc {
                    id: file.metadata.id,
                    name: file.metadata.name,
                    variant: file.metadata.variant,
                    colors: file.colors,
                })
            })
            .collect()
    })
}

fn user_themes_cell() -> &'static Mutex<Vec<ThemeDoc>> {
    static USER: OnceLock<Mutex<Vec<ThemeDoc>>> = OnceLock::new();
    USER.get_or_init(|| Mutex::new(load_user_themes_from(&user_themes_dir())))
}

fn user_themes_dir() -> PathBuf {
    crate::os_integration::config_dir()
        .map(|dir| dir.join("themes"))
        .unwrap_or_else(|| PathBuf::from("themes"))
}

fn load_user_themes_from(dir: &Path) -> Vec<ThemeDoc> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut docs = Vec::new();
    for entry in entries.flatten() {
        if docs.len() >= MAX_IMPORTED_THEME_FILES {
            break;
        }
        let path = entry.path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("json") {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        if bytes.len() > MAX_IMPORTED_THEME_BYTES {
            continue;
        }
        let Ok(text) = String::from_utf8(bytes) else {
            continue;
        };
        let Ok(file) = serde_json::from_str::<ThemeFile>(&text) else {
            continue;
        };
        if file.metadata.id.is_empty()
            || !matches!(file.metadata.variant.as_str(), "dark" | "light")
            || catalog()
                .iter()
                .any(|builtin| builtin.id == file.metadata.id)
        {
            continue;
        }
        docs.push(ThemeDoc {
            id: file.metadata.id,
            name: if file.metadata.name.trim().is_empty() {
                "Imported theme".into()
            } else {
                file.metadata.name
            },
            variant: file.metadata.variant,
            colors: file.colors,
        });
    }
    docs
}

/// Re-reads imported user themes from the config directory.
pub fn reload_user_themes() {
    let dir = user_themes_dir();
    let loaded = load_user_themes_from(&dir);
    *user_themes_cell()
        .lock()
        .unwrap_or_else(|error| error.into_inner()) = loaded;
}

fn with_user_themes<T>(f: impl FnOnce(&[ThemeDoc]) -> T) -> T {
    let guard = user_themes_cell()
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    f(&guard)
}

pub fn theme_count() -> usize {
    catalog().len() + with_user_themes(|user| user.len())
}

pub fn theme_options(dark: bool) -> Vec<(String, String)> {
    let variant = if dark { "dark" } else { "light" };
    let mut options: Vec<(String, String)> = catalog()
        .iter()
        .filter(|theme| theme.variant == variant && !theme.id.is_empty())
        .map(|theme| (theme.id.clone(), theme.name.clone()))
        .collect();
    with_user_themes(|user| {
        options.extend(
            user.iter()
                .filter(|theme| theme.variant == variant && !theme.id.is_empty())
                .map(|theme| (theme.id.clone(), theme.name.clone())),
        );
    });
    options.sort_by(|left, right| {
        left.1
            .to_lowercase()
            .cmp(&right.1.to_lowercase())
            .then_with(|| left.0.cmp(&right.0))
    });
    options.dedup_by(|left, right| left.0 == right.0);
    options
}

pub fn theme_name(id: &str) -> Option<String> {
    catalog()
        .iter()
        .find(|theme| theme.id == id)
        .map(|theme| theme.name.clone())
        .or_else(|| {
            with_user_themes(|user| {
                user.iter()
                    .find(|theme| theme.id == id)
                    .map(|theme| theme.name.clone())
            })
        })
}

pub fn theme_palette(id: &str, dark: bool) -> Option<Palette> {
    let variant = if dark { "dark" } else { "light" };
    if let Some(theme) = catalog()
        .iter()
        .find(|theme| theme.id == id && theme.variant == variant)
    {
        return Some(build_palette(theme));
    }
    with_user_themes(|user| {
        user.iter()
            .find(|theme| theme.id == id && theme.variant == variant)
            .map(build_palette)
    })
}

/// Result of importing a color theme file as a user theme pair.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportedTheme {
    pub id: String,
    pub name: String,
    pub dark_id: String,
    pub light_id: String,
    pub variant: String,
}

/// Imports a VS Code-style color theme file into the user theme directory.
pub fn import_vscode_theme(file_name: &str, bytes: &[u8]) -> Result<ImportedTheme, String> {
    let dir = user_themes_dir();
    let imported = import_vscode_theme_into(&dir, file_name, bytes)?;
    reload_user_themes();
    Ok(imported)
}

/// Pure import helper with an explicit destination directory (used by tests).
pub fn import_vscode_theme_into(
    dir: &Path,
    file_name: &str,
    bytes: &[u8],
) -> Result<ImportedTheme, String> {
    if bytes.len() > MAX_IMPORTED_THEME_BYTES {
        return Err(format!(
            "That theme file is larger than {} KiB.",
            MAX_IMPORTED_THEME_BYTES / 1024
        ));
    }
    if bytes.is_empty() {
        return Err("The theme file is empty.".into());
    }
    let text =
        std::str::from_utf8(bytes).map_err(|_| "The theme file is not UTF-8 text.".to_string())?;
    let cleaned = strip_jsonc(text)?;
    let value: serde_json::Value = serde_json::from_str(&cleaned)
        .map_err(|error| format!("The theme file is not valid JSON: {error}"))?;
    let root = value
        .as_object()
        .ok_or_else(|| "The theme file must contain a JSON object.".to_string())?;
    let colors = root
        .get("colors")
        .and_then(serde_json::Value::as_object)
        .ok_or_else(|| "The theme file is missing a colors object.".to_string())?;
    let bg = colors
        .get("editor.background")
        .and_then(serde_json::Value::as_str)
        .and_then(normalize_hex)
        .ok_or_else(|| "The theme is missing a valid colors.\"editor.background\".".to_string())?;
    let fg = colors
        .get("editor.foreground")
        .and_then(serde_json::Value::as_str)
        .and_then(normalize_hex)
        .ok_or_else(|| "The theme is missing a valid colors.\"editor.foreground\".".to_string())?;
    let explicit_variant = match root.get("type") {
        Some(value) => match value.as_str().map(str::trim) {
            Some(text) if text.eq_ignore_ascii_case("dark") => Some("dark"),
            Some(text) if text.eq_ignore_ascii_case("light") => Some("light"),
            Some(text)
                if text.eq_ignore_ascii_case("hc")
                    || text.eq_ignore_ascii_case("hcdark")
                    || text.eq_ignore_ascii_case("hc-dark") =>
            {
                Some("dark")
            }
            Some(text)
                if text.eq_ignore_ascii_case("hclight")
                    || text.eq_ignore_ascii_case("hc-light") =>
            {
                Some("light")
            }
            _ => {
                return Err("The theme type must be \"dark\" or \"light\".".to_string());
            }
        },
        None => None,
    };
    let bg_color =
        color_hex(&bg).ok_or_else(|| "The editor.background color is invalid.".to_string())?;
    let variant = explicit_variant.unwrap_or_else(|| {
        let [r, g, b, _] = bg_color.to_srgba_unmultiplied();
        let luminance = 0.2126 * r as f32 + 0.7152 * g as f32 + 0.0722 * b as f32;
        if luminance < 128.0 { "dark" } else { "light" }
    });
    let name = root
        .get("name")
        .and_then(serde_json::Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| value.chars().take(60).collect::<String>())
        .unwrap_or_else(|| {
            Path::new(file_name)
                .file_stem()
                .and_then(|stem| stem.to_str())
                .map(|stem| stem.chars().take(60).collect::<String>())
                .filter(|stem| !stem.trim().is_empty())
                .unwrap_or_else(|| "Imported theme".into())
        });
    if name.chars().any(char::is_control) {
        return Err("The theme name contains control characters.".into());
    }
    let tokens = parse_token_colors(root.get("tokenColors"))?;
    let pick_color = |keys: &[&str]| -> Option<String> {
        keys.iter().find_map(|key| {
            colors
                .get(*key)
                .and_then(serde_json::Value::as_str)
                .and_then(normalize_hex)
        })
    };
    let base_dark = parse_theme_template(THEME_PAIR_DARK_TEMPLATE)?;
    let base_light = parse_theme_template(THEME_PAIR_LIGHT_TEMPLATE)?;
    let slug = slugify(&name);
    let dark_id = format!("user-{slug}-dark");
    let light_id = format!("user-{slug}-light");
    std::fs::create_dir_all(dir)
        .map_err(|error| format!("Could not create the themes folder: {error}"))?;
    for (doc_variant, template, id) in [
        ("dark", &base_dark, dark_id.as_str()),
        ("light", &base_light, light_id.as_str()),
    ] {
        let doc = build_imported_doc(
            template,
            id,
            &name,
            doc_variant,
            variant,
            &bg,
            &fg,
            &tokens,
            &pick_color,
        );
        let text = serde_json::to_string_pretty(&doc)
            .map_err(|error| format!("Could not encode the theme: {error}"))?;
        write_theme_file(&dir.join(format!("{id}.json")), &text)?;
    }
    Ok(ImportedTheme {
        id: if variant == "dark" {
            dark_id.clone()
        } else {
            light_id.clone()
        },
        name,
        dark_id,
        light_id,
        variant: variant.to_string(),
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TokenCategory {
    Comment,
    Keyword,
    String,
    Number,
    Function,
    Variable,
    Type,
    Operator,
    Punctuation,
    VariableProperty,
    Error,
}

impl TokenCategory {
    fn key(self) -> &'static str {
        match self {
            TokenCategory::Comment => "comment",
            TokenCategory::Keyword => "keyword",
            TokenCategory::String => "string",
            TokenCategory::Number => "number",
            TokenCategory::Function => "function",
            TokenCategory::Variable => "variable",
            TokenCategory::Type => "type",
            TokenCategory::Operator => "operator",
            TokenCategory::Punctuation => "punctuation",
            TokenCategory::VariableProperty => "variableProperty",
            TokenCategory::Error => "error",
        }
    }
}

fn parse_theme_template(source: &str) -> Result<serde_json::Value, String> {
    serde_json::from_str(source)
        .map_err(|error| format!("Could not load the built-in theme template: {error}"))
}

fn parse_token_colors(
    value: Option<&serde_json::Value>,
) -> Result<std::collections::BTreeMap<&'static str, String>, String> {
    let mut found: std::collections::BTreeMap<&'static str, String> =
        std::collections::BTreeMap::new();
    let Some(value) = value else {
        return Ok(found);
    };
    let entries: Vec<&serde_json::Value> = match value {
        serde_json::Value::Array(items) => items.iter().collect(),
        serde_json::Value::Object(map) => map.values().collect(),
        _ => return Err("tokenColors must be an array or object.".into()),
    };
    for entry in entries {
        let Some(object) = entry.as_object() else {
            return Err("Each tokenColors entry must be an object.".into());
        };
        let settings = object
            .get("settings")
            .and_then(serde_json::Value::as_object);
        let Some(foreground) = settings
            .and_then(|settings| settings.get("foreground"))
            .and_then(serde_json::Value::as_str)
            .and_then(normalize_hex)
        else {
            continue;
        };
        let scopes: Vec<&str> = match object.get("scope") {
            Some(serde_json::Value::String(text)) => text
                .split(',')
                .map(str::trim)
                .filter(|scope| !scope.is_empty())
                .collect(),
            Some(serde_json::Value::Array(items)) => items
                .iter()
                .filter_map(serde_json::Value::as_str)
                .map(str::trim)
                .filter(|scope| !scope.is_empty())
                .collect(),
            _ => continue,
        };
        for scope in scopes {
            if let Some(category) = categorize_scope(scope) {
                found
                    .entry(category.key())
                    .or_insert_with(|| foreground.clone());
            }
        }
    }
    Ok(found)
}

fn categorize_scope(scope: &str) -> Option<TokenCategory> {
    let lower = scope.to_ascii_lowercase();
    let under = |prefix: &str| lower == prefix || lower.starts_with(&format!("{prefix}."));
    if under("comment") {
        return Some(TokenCategory::Comment);
    }
    if under("keyword.operator") {
        return Some(TokenCategory::Operator);
    }
    if under("keyword") || under("storage") {
        return Some(TokenCategory::Keyword);
    }
    if under("string.regexp") || under("constant.regexp") {
        return Some(TokenCategory::String);
    }
    if under("string") {
        return Some(TokenCategory::String);
    }
    if under("constant.numeric") || lower == "constant" {
        return Some(TokenCategory::Number);
    }
    if under("entity.name.function") || under("support.function") || under("meta.function-call") {
        return Some(TokenCategory::Function);
    }
    if under("entity.name.type")
        || under("entity.name.class")
        || under("entity.name.struct")
        || under("entity.name.enum")
        || under("support.type")
        || under("support.class")
        || under("entity.name.namespace")
    {
        return Some(TokenCategory::Type);
    }
    if under("entity.name.tag") {
        return Some(TokenCategory::Keyword);
    }
    if under("variable.other.property")
        || under("variable.other.member")
        || under("variable.property")
    {
        return Some(TokenCategory::VariableProperty);
    }
    if under("variable") || under("support.variable") {
        return Some(TokenCategory::Variable);
    }
    if under("punctuation") {
        return Some(TokenCategory::Punctuation);
    }
    if under("invalid") {
        return Some(TokenCategory::Error);
    }
    None
}

#[allow(clippy::too_many_arguments)]
fn build_imported_doc(
    template: &serde_json::Value,
    id: &str,
    name: &str,
    doc_variant: &str,
    source_variant: &str,
    bg: &str,
    fg: &str,
    tokens: &std::collections::BTreeMap<&'static str, String>,
    pick_color: &dyn Fn(&[&str]) -> Option<String>,
) -> serde_json::Value {
    let mut doc = template.clone();
    let display_name = if doc_variant == source_variant {
        name.to_string()
    } else {
        format!("{name} (derived {doc_variant})")
    };
    let description = if doc_variant == source_variant {
        "Imported from a color theme file.".to_string()
    } else {
        format!(
            "Derived {doc_variant} companion for the imported {source_variant} theme \"{name}\"."
        )
    };
    set_json(&mut doc, &["metadata", "id"], serde_json::json!(id));
    set_json(
        &mut doc,
        &["metadata", "name"],
        serde_json::json!(display_name),
    );
    set_json(
        &mut doc,
        &["metadata", "variant"],
        serde_json::json!(doc_variant),
    );
    set_json(
        &mut doc,
        &["metadata", "description"],
        serde_json::json!(description),
    );
    set_json(
        &mut doc,
        &["metadata", "author"],
        serde_json::json!("Imported"),
    );
    set_json(
        &mut doc,
        &["metadata", "version"],
        serde_json::json!("1.0.0"),
    );

    // Surfaces follow the imported theme for its own variant; the derived
    // companion keeps the template's surfaces and inherits accents/syntax.
    if doc_variant == source_variant {
        let bg_color = pick(bg, Color32::BLACK);
        let fg_color = pick(fg, Color32::WHITE);
        set_color(&mut doc, &["colors", "surface", "background"], bg);
        set_color(&mut doc, &["colors", "surface", "foreground"], fg);
        set_color(&mut doc, &["colors", "chat", "background"], bg);
        set_color(&mut doc, &["colors", "syntax", "base", "background"], bg);
        let elevated = pick_color(&[
            "sideBar.background",
            "activityBar.background",
            "editorGroupHeader.tabsBackground",
        ]);
        if let Some(elevated) = elevated {
            set_color(&mut doc, &["colors", "surface", "elevated"], &elevated);
        } else {
            let mixed = hex_color(mix(bg_color, fg_color, 0.05));
            set_color(&mut doc, &["colors", "surface", "elevated"], &mixed);
        }
        let muted = pick_color(&[
            "panel.background",
            "editorGroupHeader.tabsBackground",
            "sideBar.background",
        ])
        .unwrap_or_else(|| hex_color(mix(bg_color, fg_color, 0.03)));
        set_color(&mut doc, &["colors", "surface", "muted"], &muted);
        let muted_fg = pick_color(&[
            "descriptionForeground",
            "editorLineNumber.foreground",
            "tab.inactiveForeground",
        ])
        .unwrap_or_else(|| hex_color(mix(fg_color, bg_color, 0.35)));
        set_color(
            &mut doc,
            &["colors", "surface", "mutedForeground"],
            &muted_fg,
        );
        if let Some(border) = pick_color(&["focusBorder", "panel.border", "contrastBorder"]) {
            set_color(&mut doc, &["colors", "interactive", "border"], &border);
            set_color(&mut doc, &["colors", "interactive", "borderHover"], &border);
            set_color(&mut doc, &["colors", "interactive", "focusRing"], &border);
        }
        if let Some(selection) = pick_color(&["editor.selectionBackground"]) {
            set_color(
                &mut doc,
                &["colors", "interactive", "selection"],
                &selection,
            );
        }
        if let Some(hover) = pick_color(&["list.hoverBackground"]) {
            set_color(&mut doc, &["colors", "interactive", "hover"], &hover);
        }
        if let Some(active) = pick_color(&["list.activeSelectionBackground"]) {
            set_color(&mut doc, &["colors", "interactive", "active"], &active);
        }
    }
    if let Some(primary) = pick_color(&[
        "button.background",
        "activityBarBadge.background",
        "textLink.foreground",
        "editorCursor.foreground",
    ]) {
        set_color(&mut doc, &["colors", "primary", "base"], &primary);
        set_json(
            &mut doc,
            &["colors", "primary", "hover"],
            serde_json::json!(""),
        );
        set_json(
            &mut doc,
            &["colors", "primary", "active"],
            serde_json::json!(""),
        );
        if let Some(foreground) = pick_color(&["button.foreground"]) {
            set_color(&mut doc, &["colors", "primary", "foreground"], &foreground);
        }
    }
    if let Some(p) = pick_color(&[
        "editorError.foreground",
        "gitDecoration.deletedResourceForeground",
        "terminal.ansiRed",
    ]) {
        set_color(&mut doc, &["colors", "status", "error"], &p);
    }
    if let Some(p) = pick_color(&[
        "editorWarning.foreground",
        "gitDecoration.modifiedResourceForeground",
        "terminal.ansiYellow",
    ]) {
        set_color(&mut doc, &["colors", "status", "warning"], &p);
    }
    if let Some(p) = pick_color(&[
        "gitDecoration.addedResourceForeground",
        "terminal.ansiGreen",
    ]) {
        set_color(&mut doc, &["colors", "status", "success"], &p);
    }
    if let Some(p) = pick_color(&["editorInfo.foreground", "terminal.ansiBlue"]) {
        set_color(&mut doc, &["colors", "status", "info"], &p);
    }
    for (category, path) in [
        (TokenCategory::Comment, "comment"),
        (TokenCategory::Keyword, "keyword"),
        (TokenCategory::String, "string"),
        (TokenCategory::Number, "number"),
        (TokenCategory::Function, "function"),
        (TokenCategory::Variable, "variable"),
        (TokenCategory::Type, "type"),
        (TokenCategory::Operator, "operator"),
    ] {
        if let Some(value) = tokens.get(category.key()) {
            set_color(&mut doc, &["colors", "syntax", "base", path], value);
        }
    }
    if let Some(value) = tokens.get(TokenCategory::Punctuation.key()) {
        set_color(
            &mut doc,
            &["colors", "syntax", "tokens", "punctuation"],
            value,
        );
    }
    if let Some(value) = tokens.get(TokenCategory::VariableProperty.key()) {
        set_color(
            &mut doc,
            &["colors", "syntax", "tokens", "variableProperty"],
            value,
        );
    }
    if let Some(value) = tokens.get(TokenCategory::Type.key()) {
        set_color(
            &mut doc,
            &["colors", "syntax", "tokens", "className"],
            value,
        );
    }
    if let Some(value) = pick_color(&[
        "gitDecoration.addedResourceForeground",
        "terminal.ansiGreen",
        "editorGutter.addedBackground",
    ]) {
        set_color(
            &mut doc,
            &["colors", "syntax", "highlights", "diffAdded"],
            &value,
        );
    }
    if let Some(value) = pick_color(&[
        "gitDecoration.deletedResourceForeground",
        "terminal.ansiRed",
        "editorGutter.deletedBackground",
    ]) {
        set_color(
            &mut doc,
            &["colors", "syntax", "highlights", "diffRemoved"],
            &value,
        );
    }
    if let Some(value) = pick_color(&[
        "gitDecoration.modifiedResourceForeground",
        "terminal.ansiYellow",
        "editorGutter.modifiedBackground",
    ]) {
        set_color(
            &mut doc,
            &["colors", "syntax", "highlights", "diffModified"],
            &value,
        );
    }
    if let Some(value) = pick_color(&["diffEditor.insertedTextBackground"]) {
        set_color(
            &mut doc,
            &["colors", "tools", "edit", "addedBackground"],
            &value,
        );
    }
    if let Some(value) = pick_color(&["diffEditor.removedTextBackground"]) {
        set_color(
            &mut doc,
            &["colors", "tools", "edit", "removedBackground"],
            &value,
        );
    }
    if let Some(value) = pick_color(&["textLink.foreground"]) {
        set_color(&mut doc, &["colors", "markdown", "link"], &value);
    }
    doc
}

fn set_json(doc: &mut serde_json::Value, path: &[&str], value: serde_json::Value) {
    if path.is_empty() {
        return;
    }
    let mut target = doc;
    for key in &path[..path.len() - 1] {
        let Some(object) = target.as_object_mut() else {
            return;
        };
        target = object
            .entry((*key).to_string())
            .or_insert_with(|| serde_json::json!({}));
    }
    if let Some(object) = target.as_object_mut() {
        object.insert(path[path.len() - 1].to_string(), value);
    }
}

fn set_color(doc: &mut serde_json::Value, path: &[&str], value: &str) {
    if let Some(normalized) = normalize_hex(value) {
        set_json(doc, path, serde_json::json!(normalized));
    }
}

fn hex_color(color: Color32) -> String {
    let [r, g, b, a] = color.to_srgba_unmultiplied();
    if a == 255 {
        format!("#{r:02x}{g:02x}{b:02x}")
    } else {
        format!("#{r:02x}{g:02x}{b:02x}{a:02x}")
    }
}

fn normalize_hex(value: &str) -> Option<String> {
    let trimmed = value.trim();
    let body = trimmed.strip_prefix('#')?;
    if !body.chars().all(|character| character.is_ascii_hexdigit()) {
        return None;
    }
    let expanded = match body.len() {
        3 | 4 => body
            .chars()
            .flat_map(|character| [character, character])
            .collect::<String>(),
        6 | 8 => body.to_string(),
        _ => return None,
    };
    Some(format!("#{}", expanded.to_ascii_lowercase()))
}

fn slugify(name: &str) -> String {
    let mut slug = String::new();
    let mut last_dash = false;
    for character in name.chars() {
        if character.is_ascii_alphanumeric() {
            slug.push(character.to_ascii_lowercase());
            last_dash = false;
        } else if !last_dash && !slug.is_empty() {
            slug.push('-');
            last_dash = true;
        }
    }
    let slug = slug.trim_matches('-');
    let trimmed: String = slug.chars().take(40).collect();
    if trimmed.is_empty() {
        "theme".into()
    } else {
        trimmed
    }
}

fn write_theme_file(path: &Path, text: &str) -> Result<(), String> {
    let tmp = path.with_extension(format!("json.tmp-{}", std::process::id()));
    std::fs::write(&tmp, text)
        .map_err(|error| format!("Could not write the theme file: {error}"))?;
    if path.exists() {
        let _ = std::fs::remove_file(path);
    }
    std::fs::rename(&tmp, path).map_err(|error| {
        let _ = std::fs::remove_file(&tmp);
        format!("Could not save the theme file: {error}")
    })
}

/// Removes comments and trailing commas from JSONC so serde_json can read it.
pub fn strip_jsonc(text: &str) -> Result<String, String> {
    let mut without_comments = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut in_string = false;
    let mut escaped = false;
    while let Some(character) = chars.next() {
        if in_string {
            without_comments.push(character);
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                in_string = false;
            }
            continue;
        }
        match character {
            '"' => {
                in_string = true;
                without_comments.push(character);
            }
            '/' if chars.peek() == Some(&'/') => {
                chars.next();
                for next in chars.by_ref() {
                    if next == '\n' {
                        without_comments.push('\n');
                        break;
                    }
                }
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                let mut closed = false;
                let mut previous = '\0';
                for next in chars.by_ref() {
                    if previous == '*' && next == '/' {
                        closed = true;
                        break;
                    }
                    previous = next;
                }
                if !closed {
                    return Err("The theme file has an unterminated comment.".into());
                }
                without_comments.push(' ');
            }
            _ => without_comments.push(character),
        }
    }
    if in_string {
        return Err("The theme file has an unterminated string.".into());
    }
    let mut cleaned = String::with_capacity(without_comments.len());
    let mut chars = without_comments.chars().peekable();
    let mut in_string = false;
    let mut escaped = false;
    while let Some(character) = chars.next() {
        if in_string {
            cleaned.push(character);
            if escaped {
                escaped = false;
            } else if character == '\\' {
                escaped = true;
            } else if character == '"' {
                in_string = false;
            }
            continue;
        }
        if character == '"' {
            in_string = true;
            cleaned.push(character);
            continue;
        }
        if character == ',' {
            let mut lookahead = chars.clone();
            for next in lookahead.by_ref() {
                if next.is_whitespace() {
                    continue;
                }
                if next != '}' && next != ']' {
                    cleaned.push(character);
                }
                break;
            }
            if chars.clone().all(|next| next.is_whitespace()) {
                cleaned.push(character);
            }
            continue;
        }
        cleaned.push(character);
    }
    Ok(cleaned)
}

pub fn palette_for(settings: &ThemeSettings) -> Palette {
    let dark = theme_palette(&settings.dark_theme, true).unwrap_or_else(Palette::dark);
    let light = theme_palette(&settings.light_theme, false).unwrap_or_else(Palette::light);
    dark.lerp(&light, settings.brightness)
}

fn build_palette(theme: &ThemeDoc) -> Palette {
    let dark = theme.variant == "dark";
    let base = if dark {
        Palette::dark()
    } else {
        Palette::light()
    };
    let c = &theme.colors;

    let bg = pick(&c.surface.background, base.bg);
    let fg = pick(&c.surface.foreground, base.fg);
    let fg_muted = pick(&c.surface.muted_foreground, base.fg_muted);
    let card = pick(
        &c.surface.elevated,
        mix(bg, fg, if dark { 0.05 } else { 0.03 }),
    );
    let bg_soft = pick(&c.surface.muted, mix(bg, card, 0.35));
    let subtle = pick(&c.surface.subtle, mix(bg, card, 0.5));
    let fg_faint = mix(fg_muted, bg, 0.30);

    let primary = pick(&c.primary.base, base.primary);
    let primary_hover = pick(&c.primary.hover, mix(primary, tint_target(dark), 0.12));
    let primary_active = pick(&c.primary.active, mix(primary, tint_target(dark), 0.22));
    let on_primary = if c.primary.foreground.trim().is_empty() {
        best_on(primary)
    } else {
        pick(&c.primary.foreground, best_on(primary))
    };
    let primary_text = readable_on(bg, primary, dark);

    let border = theme::readable_edge(pick(&c.interactive.border, base.border), bg);
    let border_hover = pick(&c.interactive.border_hover, base.border_hover);
    let border_focus = pick(
        &c.interactive.border_focus,
        pick(&c.interactive.focus, primary),
    );
    let focus_ring = pick(
        &c.interactive.focus_ring,
        Color32::from_rgba_unmultiplied(primary.r(), primary.g(), primary.b(), 0x55),
    );
    let selection = pick(&c.interactive.selection, base.selection);
    let selection_fg = pick(&c.interactive.selection_foreground, fg);

    let red = pick(&c.status.error, base.red);
    let coral = pick(&c.status.warning, base.coral);
    let green = pick(&c.status.success, base.green);
    let blue = pick(&c.status.info, base.blue);
    let error_text = readable_on(bg, red, dark);
    let status_error_text = readable_on(bg, red, dark);
    let status_warning_text = readable_on(bg, coral, dark);
    let status_success_text = readable_on(bg, green, dark);
    let status_info_text = readable_on(bg, blue, dark);
    let warning_text = status_warning_text;
    let success_text = status_success_text;
    let info_text = status_info_text;

    let purple = pick(
        &c.pr.merged,
        pick(&c.pr.closed, pick(&c.syntax.tokens.class_name, base.purple)),
    );
    let code_bg = pick(&c.syntax.base.background, base.code_bg);
    let user_bg = pick(
        &c.chat.user_message_background,
        mix(bg, primary, if dark { 0.14 } else { 0.10 }),
    );
    let hr = pick(&c.markdown.hr, pick(&c.markdown.blockquote_border, base.hr));

    let scrollbar = theme::fade(fg_muted, 0.18);
    let scrollbar_hover = theme::fade(fg_muted, 0.36);

    let diff_added = diff_color(
        &c.syntax.highlights.diff_added,
        &c.tools.edit.added_background,
        code_bg,
        base.diff_added,
    );
    let diff_removed = diff_color(
        &c.syntax.highlights.diff_removed,
        &c.tools.edit.removed_background,
        code_bg,
        base.diff_removed,
    );
    let diff_modified = diff_color(
        &c.syntax.highlights.diff_modified,
        &c.tools.edit.modified_background,
        code_bg,
        base.diff_modified,
    );

    Palette {
        dark,
        high_contrast: false,
        bg,
        bg_soft,
        card,
        popover: card,
        hover: pick(&c.interactive.hover, base.hover),
        active: pick(&c.interactive.active, base.active),
        border,
        border_soft: theme::fade(border, theme::EDGE_MUTED_ALPHA),
        fg,
        fg_muted,
        fg_faint,
        primary,
        on_primary,
        primary_text,
        red,
        error_text,
        green,
        blue,
        coral,
        purple,
        code_bg,
        user_bg,
        selection,
        shadow: base.shadow,
        subtle,
        overlay: pick(&c.surface.overlay, base.overlay),
        border_hover,
        border_focus,
        focus_ring,
        selection_fg,
        disabled: theme::fade(fg, 0.5),
        body: theme::fade(fg, 0.9),
        primary_hover,
        primary_active,
        markdown_link: pick(&c.markdown.link, base.markdown_link),
        markdown_link_hover: pick(&c.markdown.link_hover, base.markdown_link_hover),
        inline_code: pick(&c.markdown.inline_code, base.inline_code),
        inline_code_bg: pick(&c.markdown.inline_code_background, base.inline_code_bg),
        blockquote: pick(&c.markdown.blockquote, base.blockquote),
        blockquote_border: pick(&c.markdown.blockquote_border, base.blockquote_border),
        list_marker: pick(&c.markdown.list_marker, base.list_marker),
        bold: pick(&c.markdown.bold, base.bold),
        italic: pick(&c.markdown.italic, base.italic),
        hr,
        scrollbar,
        scrollbar_hover,
        info_text,
        success_text,
        warning_text,
        status_error_text,
        status_warning_text,
        status_success_text,
        status_info_text,
        diff_added,
        diff_removed,
        diff_modified,
        tool_border: pick(&c.tools.border, base.tool_border),
        tool_icon: pick(&c.tools.icon, base.tool_icon),
        tool_title: pick(&c.tools.title, base.tool_title),
        tool_description: pick(&c.tools.description, base.tool_description),
        chat_divider: pick(&c.chat.divider, hr),
        elevation_ring: base.elevation_ring,
        accent_soft: theme::fade(primary, if dark { 0.15 } else { 0.11 }),
        accent_border: theme::fade(primary, if dark { 0.38 } else { 0.32 }),
        warning_soft: theme::fade(coral, if dark { 0.15 } else { 0.12 }),
        warning_border: theme::fade(coral, if dark { 0.34 } else { 0.30 }),
        error_soft: theme::fade(red, if dark { 0.15 } else { 0.10 }),
        error_border: theme::fade(red, if dark { 0.34 } else { 0.28 }),
        success_soft: theme::fade(green, if dark { 0.14 } else { 0.11 }),
        success_border: theme::fade(green, if dark { 0.32 } else { 0.28 }),
        info_soft: theme::fade(blue, if dark { 0.14 } else { 0.10 }),
        info_border: theme::fade(blue, if dark { 0.34 } else { 0.28 }),
        tag_bg: theme::fade(fg, if dark { 0.07 } else { 0.06 }),
        diff_added_bg: theme::fade(diff_added, if dark { 0.14 } else { 0.10 }),
        diff_added_emph: theme::fade(diff_added, if dark { 0.28 } else { 0.22 }),
        diff_removed_bg: theme::fade(diff_removed, if dark { 0.15 } else { 0.10 }),
        diff_removed_emph: theme::fade(diff_removed, if dark { 0.30 } else { 0.22 }),
    }
}

fn tint_target(dark: bool) -> Color32 {
    if dark { Color32::WHITE } else { Color32::BLACK }
}

fn diff_color(
    highlight: &str,
    edit_background: &str,
    surface: Color32,
    fallback: Color32,
) -> Color32 {
    if let Some(color) = color_hex(highlight) {
        return color;
    }
    if let Some(color) = color_hex(edit_background) {
        return surface.blend(color);
    }
    fallback
}

fn best_on(color: Color32) -> Color32 {
    if theme::contrast_ratio(Color32::WHITE, color) >= theme::contrast_ratio(Color32::BLACK, color)
    {
        Color32::WHITE
    } else {
        Color32::BLACK
    }
}

fn readable_on(bg: Color32, color: Color32, dark: bool) -> Color32 {
    if theme::contrast_ratio(color, bg) >= 4.5 {
        return color;
    }
    let target = tint_target(dark);
    let mut low = 0.0;
    let mut high = 1.0;
    let mut best = target;
    for _ in 0..12 {
        let mid = (low + high) * 0.5;
        let candidate = mix(color, target, mid);
        if theme::contrast_ratio(candidate, bg) >= 4.6 {
            best = candidate;
            high = mid;
        } else {
            low = mid;
        }
    }
    best
}

fn pick(value: &str, fallback: Color32) -> Color32 {
    color_hex(value).unwrap_or(fallback)
}

fn mix(left: Color32, right: Color32, t: f32) -> Color32 {
    let [lr, lg, lb, la] = left.to_srgba_unmultiplied();
    let [rr, rg, rb, ra] = right.to_srgba_unmultiplied();
    let t = t.clamp(0.0, 1.0);
    let channel = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
    Color32::from_rgba_unmultiplied(
        channel(lr, rr),
        channel(lg, rg),
        channel(lb, rb),
        channel(la, ra),
    )
}

pub fn color_hex(value: &str) -> Option<Color32> {
    let hex = value.trim().trim_start_matches('#');
    let channel = |start: usize| u8::from_str_radix(hex.get(start..start + 2)?, 16).ok();
    match hex.len() {
        6 => Some(Color32::from_rgb(channel(0)?, channel(2)?, channel(4)?)),
        8 => Some(Color32::from_rgba_unmultiplied(
            channel(0)?,
            channel(2)?,
            channel(4)?,
            channel(6)?,
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_has_the_house_theme_in_both_variants() {
        let dark = theme_options(true);
        let light = theme_options(false);
        assert!(
            dark.iter()
                .any(|(id, name)| id == "rustchamber-dark" && name == "RustChamber")
        );
        assert!(
            light
                .iter()
                .any(|(id, name)| id == "rustchamber-light" && name == "RustChamber")
        );
        assert!(theme_count() >= 56);
        assert!(dark.len() >= 28);
        assert!(light.len() >= 28);
        assert!(dark.windows(2).all(|pair| pair[0].1 <= pair[1].1));
        assert!(light.windows(2).all(|pair| pair[0].1 <= pair[1].1));
    }

    #[test]
    fn theme_palette_follows_the_variant() {
        let dark = theme_palette("rustchamber-dark", true).unwrap();
        assert!(dark.dark);
        assert_eq!(dark.bg, Color32::from_rgb(0x12, 0x0f, 0x0e));
        assert_eq!(dark.primary, Color32::from_rgb(0xda, 0x7c, 0x47));
        let light = theme_palette("rustchamber-light", false).unwrap();
        assert!(!light.dark);
        assert_eq!(light.bg, Color32::from_rgb(0xfd, 0xfc, 0xfa));
        assert!(theme_palette("rustchamber-light", true).is_none());
        assert!(theme_palette("rustchamber-dark", false).is_none());
    }

    #[test]
    fn every_catalog_entry_builds_a_palette() {
        for dark in [true, false] {
            for (id, _) in theme_options(dark) {
                let palette = theme_palette(&id, dark).unwrap_or_else(|| panic!("{id}"));
                assert_eq!(palette.dark, dark, "{id}");
                assert_ne!(palette.bg, palette.fg, "{id}");
                assert!(theme::contrast_ratio(palette.fg, palette.bg) >= 2.0, "{id}");
            }
        }
    }

    #[test]
    fn every_theme_keeps_a_visible_divider() {
        for dark in [true, false] {
            for (id, _) in theme_options(dark) {
                let palette = theme_palette(&id, dark).unwrap_or_else(|| panic!("{id}"));
                let shown = palette.bg.blend(palette.border);
                assert!(
                    theme::contrast_ratio(shown, palette.bg) >= theme::EDGE_CONTRAST - 0.01,
                    "{id} draws a divider at {:.2}:1",
                    theme::contrast_ratio(shown, palette.bg)
                );
            }
        }
    }

    #[test]
    fn pair_selection_resolves_both_sides() {
        let settings = ThemeSettings::default();
        let dark = palette_for(&ThemeSettings {
            brightness: 0.0,
            ..settings.clone()
        });
        let light = palette_for(&ThemeSettings {
            brightness: 1.0,
            ..settings
        });
        assert!(dark.dark);
        assert!(!light.dark);
        assert_eq!(dark.bg, theme_palette("rustchamber-dark", true).unwrap().bg);
        assert_eq!(
            light.bg,
            theme_palette("rustchamber-light", false).unwrap().bg
        );
    }

    #[test]
    fn defaults_are_sane() {
        let settings = ThemeSettings::default();
        assert_eq!(settings.brightness, 0.0);
        assert!(settings.is_dark());
        assert_eq!(settings.ui_scale, 1.0);
        assert_eq!(settings.spacing_scale, 1.0);
        assert_eq!(settings.code_size, 13.0);
        assert_eq!(settings.terminal_size, 14.0);
        assert!(settings.animated);
        assert_eq!(settings.language, "en");
        assert_eq!(settings.time_format, "auto");
        assert_eq!(settings.week_start, "auto");
        assert_eq!(settings.weight(), "normal");
        assert!(theme_palette(&settings.dark_theme, true).is_some());
        assert!(theme_palette(&settings.light_theme, false).is_some());
        let restored: ThemeSettings = serde_json::from_str("{}").unwrap();
        assert_eq!(restored, settings);
    }

    #[test]
    fn brightness_blends_between_the_two_themes() {
        let settings = ThemeSettings::default();
        let blender = ThemeSettings {
            brightness: 0.5,
            dark_theme: "nord-dark".into(),
            light_theme: "nord-light".into(),
            ..settings
        };
        let dark = theme_palette("nord-dark", true).unwrap();
        let light = theme_palette("nord-light", false).unwrap();
        let middle = palette_for(&blender);
        assert!(!middle.dark);
        for (value, low, high) in [
            (middle.bg, dark.bg, light.bg),
            (middle.card, dark.card, light.card),
            (middle.primary, dark.primary, light.primary),
        ] {
            let [r, g, b, _] = value.to_srgba_unmultiplied();
            let low = low.to_srgba_unmultiplied();
            let high = high.to_srgba_unmultiplied();
            for (index, channel) in [r, g, b].into_iter().enumerate() {
                assert!(channel >= low[index].min(high[index]));
                assert!(channel <= low[index].max(high[index]));
            }
        }
    }

    #[test]
    fn malformed_colors_fall_back() {
        assert!(color_hex("#12").is_none());
        assert_eq!(color_hex("#DA7C47"), Some(Color32::from_rgb(218, 124, 71)));
        assert_eq!(
            color_hex("#c8c6c52b"),
            Some(Color32::from_rgba_unmultiplied(200, 198, 197, 43))
        );
    }

    #[test]
    fn normalization_keeps_settings_in_range() {
        let mut settings = ThemeSettings {
            brightness: 3.0,
            ui_scale: 9.0,
            spacing_scale: 0.1,
            code_size: 1.0,
            terminal_size: 99.0,
            dark_theme: "missing-dark".into(),
            light_theme: "missing-light".into(),
            ..ThemeSettings::default()
        };
        settings.normalize();
        assert_eq!(settings.brightness, 1.0);
        assert_eq!(settings.ui_scale, UI_SCALE_MAX);
        assert_eq!(settings.spacing_scale, SPACING_SCALE_MIN);
        assert_eq!(settings.code_size, CODE_SIZE_MIN);
        assert_eq!(settings.terminal_size, TERMINAL_SIZE_MAX);
        assert_eq!(settings.dark_theme, "rustchamber-dark");
        assert_eq!(settings.light_theme, "rustchamber-light");
    }

    const THEME_FIXTURE: &str = r##"{
        // A compact theme fixture in JSONC form.
        "name": "Fixture Harbor",
        "type": "dark",
        "colors": {
            "editor.background": "#101418",
            "editor.foreground": "#d8dee9",
            "sideBar.background": "#141a20",
            "panel.background": "#0c1014",
            "focusBorder": "#3b82f6",
            "editor.selectionBackground": "#28405aff",
            "button.background": "#2563eb",
            "button.foreground": "#ffffff",
            "editorError.foreground": "#ef4444",
            "editorWarning.foreground": "#f59e0b",
            "gitDecoration.addedResourceForeground": "#22c55e",
            "gitDecoration.deletedResourceForeground": "#ef4444",
            "gitDecoration.modifiedResourceForeground": "#eab308",
            "diffEditor.insertedTextBackground": "#22c55e33",
            "diffEditor.removedTextBackground": "#ef444433",
            "textLink.foreground": "#60a5fa",
        },
        "tokenColors": [
            { "scope": "comment, punctuation.definition.comment", "settings": { "foreground": "#6b7280" } },
            { "scope": ["keyword", "storage.type"], "settings": { "foreground": "#c084fc" } },
            { "scope": "keyword.operator", "settings": { "foreground": "#f472b6" } },
            { "scope": "string", "settings": { "foreground": "#86efac" } },
            { "scope": "constant.numeric", "settings": { "foreground": "#fbbf24" } },
            { "scope": "entity.name.function", "settings": { "foreground": "#60a5fa" } },
            { "scope": "entity.name.type", "settings": { "foreground": "#2dd4bf" } },
            { "scope": "variable", "settings": { "foreground": "#e5e7eb" } },
            { "scope": "punctuation", "settings": { "foreground": "#94a3b8" } },
        ],
    }"##;

    #[test]
    fn imports_jsonc_theme_into_dark_and_light_pair() {
        let dir = tempfile::tempdir().unwrap();
        let imported =
            import_vscode_theme_into(dir.path(), "harbor.jsonc", THEME_FIXTURE.as_bytes()).unwrap();
        assert_eq!(imported.variant, "dark");
        assert_eq!(imported.name, "Fixture Harbor");
        assert_eq!(imported.id, imported.dark_id);
        assert_eq!(imported.dark_id, "user-fixture-harbor-dark");
        assert_eq!(imported.light_id, "user-fixture-harbor-light");
        let loaded = load_user_themes_from(dir.path());
        assert_eq!(loaded.len(), 2);
        let dark = loaded
            .iter()
            .find(|theme| theme.id == imported.dark_id)
            .unwrap();
        assert_eq!(dark.variant, "dark");
        assert_eq!(dark.name, "Fixture Harbor");
        let palette = build_palette(dark);
        assert!(palette.dark);
        assert_eq!(palette.bg, Color32::from_rgb(0x10, 0x14, 0x18));
        assert_eq!(palette.fg, Color32::from_rgb(0xd8, 0xde, 0xe9));
        assert_eq!(palette.primary, Color32::from_rgb(0x25, 0x63, 0xeb));
        let light = loaded
            .iter()
            .find(|theme| theme.id == imported.light_id)
            .unwrap();
        assert_eq!(light.variant, "light");
        assert!(light.name.contains("derived light"));
        let derived_palette = build_palette(light);
        assert!(!derived_palette.dark);
        let raw: serde_json::Value = serde_json::from_str(
            &std::fs::read_to_string(dir.path().join("user-fixture-harbor-light.json")).unwrap(),
        )
        .unwrap();
        assert_eq!(raw["colors"]["syntax"]["base"]["keyword"], "#c084fc");
        assert_eq!(
            raw["colors"]["syntax"]["highlights"]["diffAdded"],
            "#22c55e"
        );
    }

    #[test]
    fn infers_variant_from_background_when_type_is_missing() {
        let dir = tempfile::tempdir().unwrap();
        let source = r##"{
            "name": "Paper",
            "colors": { "editor.background": "#fafafa", "editor.foreground": "#1f2328" }
        }"##;
        let imported =
            import_vscode_theme_into(dir.path(), "paper.json", source.as_bytes()).unwrap();
        assert_eq!(imported.variant, "light");
        assert_eq!(imported.id, imported.light_id);
        let loaded = load_user_themes_from(dir.path());
        let light = loaded
            .iter()
            .find(|theme| theme.id == imported.light_id)
            .unwrap();
        let palette = build_palette(light);
        assert!(!palette.dark);
        assert_eq!(palette.bg, Color32::from_rgb(0xfa, 0xfa, 0xfa));
    }

    #[test]
    fn rejects_invalid_theme_files_with_readable_errors() {
        let dir = tempfile::tempdir().unwrap();
        let cases: Vec<(&str, Vec<u8>, &str)> = vec![
            ("empty.json", Vec::new(), "empty"),
            ("bad-utf8.json", vec![0xff, 0xfe], "UTF-8"),
            ("bad-json.json", b"{ not json".to_vec(), "valid JSON"),
            ("array.json", b"[]".to_vec(), "JSON object"),
            (
                "no-colors.json",
                br##"{"name":"x"}"##.to_vec(),
                "colors object",
            ),
            (
                "no-bg.json",
                br##"{"colors":{"editor.foreground":"#fff"}}"##.to_vec(),
                "editor.background",
            ),
            (
                "no-fg.json",
                br##"{"colors":{"editor.background":"#000"}}"##.to_vec(),
                "editor.foreground",
            ),
            (
                "bad-hex.json",
                br##"{"colors":{"editor.background":"nope","editor.foreground":"#fff"}}"##.to_vec(),
                "editor.background",
            ),
            (
                "bad-type.json",
                br##"{"type":"solarized","colors":{"editor.background":"#000","editor.foreground":"#fff"}}"##.to_vec(),
                "type",
            ),
            (
                "open-comment.json",
                b"/* never closed".to_vec(),
                "unterminated comment",
            ),
            (
                "open-string.json",
                b"{\"name\":\"x".to_vec(),
                "unterminated string",
            ),
        ];
        for (file, bytes, expected) in cases {
            let error = import_vscode_theme_into(dir.path(), file, &bytes)
                .expect_err(&format!("{file} should be rejected"));
            assert!(
                error.to_lowercase().contains(&expected.to_lowercase()),
                "{file}: expected {expected:?} in {error:?}"
            );
        }
        assert!(load_user_themes_from(dir.path()).is_empty());
        let huge = vec![b' '; MAX_IMPORTED_THEME_BYTES + 1];
        let error = import_vscode_theme_into(dir.path(), "huge.json", &huge).unwrap_err();
        assert!(error.contains("larger than"));
    }

    #[test]
    fn jsonc_stripper_keeps_comment_markers_inside_strings() {
        let cleaned = strip_jsonc(
            r#"{
                "url": "https://example.com/a//b", // trailing comment
                /* block
                   comment */
                "list": [1, 2, 3,],
            }"#,
        )
        .unwrap();
        let value: serde_json::Value = serde_json::from_str(&cleaned).unwrap();
        assert_eq!(value["url"], "https://example.com/a//b");
        assert_eq!(value["list"], serde_json::json!([1, 2, 3]));
    }

    #[test]
    fn theme_slug_handles_unicode_and_empty_names() {
        assert_eq!(slugify("Nord Polar Night!"), "nord-polar-night");
        assert_eq!(slugify("   "), "theme");
        assert_eq!(slugify("日本語"), "theme");
        assert!(slugify(&"a".repeat(100)).len() <= 40);
    }
}

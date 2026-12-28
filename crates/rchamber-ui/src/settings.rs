use std::time::Duration;

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, EventFilter, Id, Key, Layout, Margin, Modifiers,
    Pos2, Rect, RichText, ScrollArea, Sense, Stroke, Ui, UiBuilder, Vec2,
};
use rchamber_api::models::{Agent, Command, Model, Provider, Skill};
use rchamber_app::format::compact_number;
use rchamber_app::{
    Action, Connection, ConnectionDraft, ConnectionKind, SavedConnection, ToastKind,
};

use crate::app::ConnectionDialogState;
use crate::diagnostics;

use crate::app::RustChamber;
use crate::icons::{self, Icon};
use crate::logo;
use crate::motion;
use crate::theme::{self, Palette};
use crate::theme_store::{
    self, CODE_FONTS, CODE_SIZE_MAX, CODE_SIZE_MIN, DEFAULT_CODE_SIZE, DEFAULT_TERMINAL_SIZE,
    SPACING_SCALE_MAX, SPACING_SCALE_MIN, TERMINAL_SIZE_MAX, TERMINAL_SIZE_MIN, UI_FONTS,
    UI_SCALE_MAX, UI_SCALE_MIN, UI_WEIGHTS,
};
use crate::widgets;

const NAV_WIDTH: f32 = 248.0;
const NAV_PAD: f32 = 12.0;
const NAV_ROW_HEIGHT: f32 = 34.0;
const NAV_ROW_GAP: f32 = 2.0;
const NAV_GROUP_HEIGHT: f32 = 19.0;
const NAV_GROUP_TOP: f32 = 20.0;
const NAV_GROUP_BOTTOM: f32 = 2.0;
const SEARCH_BAND_HEIGHT: f32 = 32.0;

const CONTENT_MAX_WIDTH: f32 = 840.0;
const CONTENT_WIDE: f32 = 768.0;
const CONTENT_PAD_X: f32 = 48.0;
const CONTENT_PAD_X_NARROW: f32 = 24.0;
const CONTENT_PAD_Y: f32 = 32.0;
const CONTENT_PAD_Y_NARROW: f32 = 24.0;
const PAGE_HEADER_GAP: f32 = 32.0;
const SECTION_GAP: f32 = 20.0;
const SECTION_PAD_Y: f32 = 32.0;
const FIELD_ROW_GAP: f32 = 32.0;
const FIELD_LABEL_WIDTH: f32 = 224.0;
const FIELD_ROW_STACK_BELOW: f32 = 576.0;
const CONTROL_MAX_WIDTH: f32 = 384.0;
const CARD_PADDING: f32 = 16.0;
const CARD_GAP: f32 = 12.0;
const CARD_MIN_HEIGHT: f32 = 132.0;
const CARD_GAP_SETTINGS: f32 = 16.0;
const CONNECTION_CARD_HEIGHT: f32 = 68.0;
const CONNECTION_DIALOG_WIDTH: f32 = 440.0;
const CARD_COLUMNS_WIDE: f32 = 768.0;
const CARD_COLUMNS_MEDIUM: f32 = 576.0;
const LIST_ROW_HEIGHT: f32 = 34.0;
const LIST_ROW_TALL_HEIGHT: f32 = 46.0;
const KEYCAP_HEIGHT: f32 = 22.0;
const KEYCAP_MIN_WIDTH: f32 = 22.0;
const KEYCAP_PAD_X: f32 = 7.0;
const KEYCAP_GAP: f32 = 5.0;
const KEYCAP_FONT: f32 = 13.0;
const SHORTCUT_ROW_HEIGHT: f32 = 44.0;

const APPEARANCE_TITLE_GAP: f32 = 14.0;
const APPEARANCE_ROW_HEIGHT: f32 = 40.0;
const APPEARANCE_GUTTER: f32 = 32.0;
const APPEARANCE_TWO_COLUMN_MIN: f32 = 432.0;
const APPEARANCE_CONTROL_HEIGHT: f32 = 36.0;
const APPEARANCE_FIELD_GAP: f32 = 16.0;
const THEME_SEARCH_HINT: &str = "Search themes…";

const WINDOW_WIDTH_RATIO: f32 = 0.9;
const WINDOW_HEIGHT_RATIO: f32 = 0.85;
const WINDOW_MAX_WIDTH: f32 = 980.0;
const WINDOW_MAX_HEIGHT: f32 = 900.0;
const WINDOW_MIN_WIDTH: f32 = 320.0;
const WINDOW_MIN_HEIGHT: f32 = 300.0;
const WINDOW_EDGE_GAP: f32 = 24.0;
const MODAL_SCALE_FROM: f32 = 0.98;

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
enum Section {
    #[default]
    General,
    Appearance,
    Shortcuts,
    About,
    Projects,
    Extensions,
    Providers,
    Agents,
    Commands,
    Skills,
    Compute,
    Accessibility,
    Trust,
    Desktop,
    Transfer,
    Editor,
    Git,
    Integrations,
    Voice,
}

impl Section {
    fn icon(self) -> Icon {
        match self {
            Section::General => Icon::Settings,
            Section::Appearance => Icon::Sun,
            Section::Shortcuts => Icon::Command,
            Section::About => Icon::Info,
            Section::Projects => Icon::Folder,
            Section::Extensions => Icon::Puzzle,
            Section::Providers => Icon::Spark,
            Section::Agents => Icon::Bot,
            Section::Commands => Icon::Terminal,
            Section::Skills => Icon::File,
            Section::Compute => Icon::Spark,
            Section::Accessibility => Icon::Eye,
            Section::Trust => Icon::ShieldCheck,
            Section::Desktop => Icon::MessageSquare,
            Section::Transfer => Icon::FolderInput,
            Section::Editor => Icon::Pencil,
            Section::Git => Icon::Branch,
            Section::Integrations => Icon::Link,
            Section::Voice => Icon::Mic,
        }
    }
}

fn nav_title(section: Section) -> &'static str {
    match section {
        Section::General => "General & OpenCode Server",
        Section::Appearance => "Appearance & Theme Engine",
        Section::Compute => "Usage & Stats",
        Section::Shortcuts => "Shortcuts & Keymap",
        Section::Extensions => "Extensions (Lua 5.4)",
        Section::About => "Privacy & Audit Log",
        Section::Accessibility => "Accessibility",
        Section::Trust => "Trust & Privacy",
        Section::Desktop => "Desktop Integration",
        Section::Transfer => "Import & Export",
        Section::Editor => "Editor",
        Section::Git => "Git & GitHub",
        Section::Integrations => "Integrations (Remote MCP)",
        Section::Voice => "Voice & Speech",
        _ => "",
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Group {
    General,
    Workspace,
    OpenCode,
}

impl Group {
    const ALL: [Group; 3] = [Group::General, Group::Workspace, Group::OpenCode];

    fn label(self) -> &'static str {
        match self {
            Group::General => "RustChamber",
            Group::Workspace => "Workspace",
            Group::OpenCode => "OpenCode",
        }
    }
}

pub struct Page {
    section: Section,
    pub label: &'static str,
    pub description: &'static str,
    group: Group,
    keywords: &'static [&'static str],
}

pub static PAGES: [Page; 19] = [
    Page {
        section: Section::General,
        label: "General",
        description: "Managed OpenCode server, saved endpoints, and SSH connections.",
        group: Group::General,
        keywords: &[
            "general",
            "connection",
            "connections",
            "endpoint",
            "password",
            "server",
            "ssh",
            "remote",
            "host",
            "tunnel",
            "binary",
            "cli",
            "reconnect",
            "settings file",
        ],
    },
    Page {
        section: Section::Appearance,
        label: "Appearance",
        description: "Theme, type, spacing, and motion.",
        group: Group::General,
        keywords: &[
            "theme", "font", "spacing", "density", "radius", "terminal", "code", "dark", "light",
            "system", "scale", "motion", "accent", "color",
        ],
    },
    Page {
        section: Section::Shortcuts,
        label: "Shortcuts",
        description: "Keys used across the app.",
        group: Group::General,
        keywords: &["keyboard", "hotkeys", "shortcuts", "bindings", "keys"],
    },
    Page {
        section: Section::About,
        label: "About",
        description: "Version, links, build details, and diagnostics.",
        group: Group::General,
        keywords: &[
            "about",
            "version",
            "release",
            "changelog",
            "build",
            "diagnostics",
            "copy diagnostics",
            "logs",
            "log",
            "troubleshooting",
            "support",
        ],
    },
    Page {
        section: Section::Projects,
        label: "Projects",
        description: "Folders open in this window.",
        group: Group::Workspace,
        keywords: &[
            "project",
            "projects",
            "repo",
            "repository",
            "directory",
            "folder",
        ],
    },
    Page {
        section: Section::Extensions,
        label: "Extensions",
        description: "Native extensions: panels, status, commands and permissions.",
        group: Group::Workspace,
        keywords: &[
            "extension",
            "extensions",
            "plugin",
            "plugins",
            "lua",
            "permissions",
            "capabilities",
            "install",
        ],
    },
    Page {
        section: Section::Providers,
        label: "Providers",
        description: "Model providers OpenCode can use. Open one to browse its models.",
        group: Group::OpenCode,
        keywords: &[
            "provider",
            "providers",
            "models",
            "model",
            "api key",
            "openai",
            "anthropic",
            "ollama",
            "credentials",
        ],
    },
    Page {
        section: Section::Agents,
        label: "Agents",
        description: "Agents exposed by the connected server.",
        group: Group::OpenCode,
        keywords: &[
            "agent",
            "agents",
            "prompts",
            "tools",
            "permissions",
            "subagent",
        ],
    },
    Page {
        section: Section::Commands,
        label: "Commands",
        description: "Slash commands exposed by the connected server.",
        group: Group::OpenCode,
        keywords: &["command", "commands", "slash", "macros", "automation"],
    },
    Page {
        section: Section::Skills,
        label: "Skills",
        description: "Skills reported by the connected server.",
        group: Group::OpenCode,
        keywords: &["skill", "skills", "instructions", "tools"],
    },
    Page {
        section: Section::Compute,
        label: "Usage & Stats",
        description: "Local usage roll-ups, efficiency metrics, CSV export, cost warnings, and opt-in provider quotas.",
        group: Group::General,
        keywords: &[
            "compute",
            "quota",
            "quotas",
            "usage",
            "stats",
            "statistics",
            "tokens",
            "cost",
            "spend",
            "csv",
            "export",
            "billing",
            "estimate",
            "thresholds",
            "local",
        ],
    },
    Page {
        section: Section::Accessibility,
        label: "Accessibility",
        description: "High contrast, reduced motion, focus visibility and screen-reader support.",
        group: Group::General,
        keywords: &[
            "accessibility",
            "a11y",
            "contrast",
            "high contrast",
            "screen reader",
            "voiceover",
            "narrator",
            "orca",
            "reduced motion",
            "focus",
            "keyboard navigation",
        ],
    },
    Page {
        section: Section::Trust,
        label: "Trust & Privacy",
        description: "Keychain secrets, encrypted local state, per-project capabilities and the audit log.",
        group: Group::General,
        keywords: &[
            "trust",
            "privacy",
            "security",
            "keychain",
            "keyring",
            "secret service",
            "credential",
            "password",
            "encrypt",
            "vault",
            "audit",
            "capability",
            "capabilities",
            "permissions",
            "log",
        ],
    },
    Page {
        section: Section::Desktop,
        label: "Desktop Integration",
        description: "Tray status, global summon hotkey, desktop notifications, CLI and URL entry.",
        group: Group::General,
        keywords: &[
            "desktop",
            "tray",
            "menu bar",
            "status",
            "notification",
            "notifications",
            "notify",
            "templates",
            "template",
            "events",
            "test notification",
            "hotkey",
            "shortcut",
            "global",
            "summon",
            "quake",
            "drop-down",
            "dropdown",
            "quick chat",
            "quickchat",
            "always on top",
            "cli",
            "url",
            "rchamber://",
            "deep link",
        ],
    },
    Page {
        section: Section::Transfer,
        label: "Import & Export",
        description: "Bring projects, themes, prompts and settings from another workspace, or export a portable bundle.",
        group: Group::Workspace,
        keywords: &[
            "import",
            "export",
            "transfer",
            "migrate",
            "migration",
            "workspace",
            "opencode",
            "openchamber",
            "backup",
            "restore",
            "projects",
            "themes",
            "prompts",
            "settings",
        ],
    },
    Page {
        section: Section::Editor,
        label: "Editor",
        description: "Tree-sitter highlighting, diagnostics, go-to-definition, format on save, file tree actions, and the local search index.",
        group: Group::Workspace,
        keywords: &[
            "editor",
            "tree-sitter",
            "syntax",
            "highlight",
            "diagnostics",
            "definition",
            "go to definition",
            "format",
            "format on save",
            "formatter",
            "rustfmt",
            "prettier",
            "search",
            "find in files",
            "content search",
            "file tree",
            "markdown",
            "outline",
            "search index",
            "index",
            "reindex",
            "rebuild",
        ],
    },
    Page {
        section: Section::Git,
        label: "Git & GitHub",
        description: "Identity profiles, commit signing, gitmoji, helper model and GitHub tokens.",
        group: Group::Workspace,
        keywords: &[
            "git",
            "github",
            "identity",
            "identities",
            "profile",
            "name",
            "email",
            "signing",
            "gpgsign",
            "commit",
            "gitmoji",
            "emoji",
            "housekeeping",
            "helper",
            "model",
            "token",
            "pat",
            "credential",
            "credential helper",
            "pull request",
            "pr",
            "remote",
        ],
    },
    Page {
        section: Section::Integrations,
        label: "Integrations",
        description: "Curated remote MCP servers and consented installs into the local OpenCode config.",
        group: Group::OpenCode,
        keywords: &[
            "integrations",
            "integration",
            "mcp",
            "model context protocol",
            "remote",
            "servers",
            "connectors",
            "github",
            "linear",
            "notion",
            "sentry",
            "stripe",
            "figma",
            "atlassian",
            "oauth",
            "token",
            "install",
            "uninstall",
            "opencode config",
        ],
    },
    Page {
        section: Section::Voice,
        label: "Voice & Speech",
        description: "Opt-in dictation (speech to text) and read-aloud (text to speech) endpoints, API keys and voices.",
        group: Group::General,
        keywords: &[
            "voice",
            "speech",
            "dictation",
            "dictate",
            "microphone",
            "mic",
            "transcribe",
            "transcription",
            "whisper",
            "speech to text",
            "stt",
            "read aloud",
            "text to speech",
            "tts",
            "speak",
            "audio",
            "keychain",
        ],
    },
];

pub fn open_page(ctx: &egui::Context, index: usize) {
    if let Some(page) = PAGES.get(index) {
        set(ctx, Id::unique("settings.section"), page.section);
    }
}

pub fn open_server(ctx: &egui::Context) {
    set(ctx, Id::unique("settings.section"), Section::General);
}

pub fn open_extensions(ctx: &egui::Context) {
    set(ctx, Id::unique("settings.section"), Section::Extensions);
}

pub fn open_providers(ctx: &egui::Context) {
    set(ctx, Id::unique("settings.section"), Section::Providers);
}

pub fn open_integrations(ctx: &egui::Context) {
    set(ctx, Id::unique("settings.section"), Section::Integrations);
}

fn current_section(ctx: &egui::Context) -> Section {
    let section: Section = get(ctx, Id::unique("settings.section"));
    if PAGES.iter().any(|page| page.section == section) {
        section
    } else {
        Section::default()
    }
}

fn nav_rank(section: Section) -> u8 {
    match section {
        Section::General => 0,
        Section::Appearance => 1,
        Section::Compute => 2,
        Section::Shortcuts => 3,
        Section::About => 4,
        Section::Projects => 5,
        Section::Extensions => 6,
        Section::Providers => 7,
        Section::Agents => 8,
        Section::Commands => 9,
        Section::Skills => 10,
        Section::Accessibility => 11,
        Section::Trust => 12,
        Section::Desktop => 13,
        Section::Transfer => 5,
        Section::Editor => 7,
        Section::Git => 8,
        Section::Integrations => 11,
        Section::Voice => 14,
    }
}

fn nav_pages(group: Group) -> Vec<&'static Page> {
    let mut pages: Vec<&'static Page> = PAGES.iter().filter(|page| page.group == group).collect();
    pages.sort_by_key(|page| nav_rank(page.section));
    pages
}

fn nav_chip(section: Section, extensions: usize) -> Option<String> {
    match section {
        Section::Compute => Some("Local".into()),
        Section::Extensions if extensions > 0 => Some(extensions.to_string()),
        _ => None,
    }
}

pub(crate) fn matches(page: &Page, needle: &str) -> bool {
    if needle.is_empty() {
        return true;
    }
    let mut haystack = String::new();
    haystack.push_str(page.label);
    haystack.push(' ');
    haystack.push_str(page.description);
    haystack.push(' ');
    for keyword in page.keywords {
        haystack.push_str(keyword);
        haystack.push(' ');
    }
    let words: Vec<String> = haystack
        .to_lowercase()
        .split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .map(str::to_string)
        .collect();
    needle
        .split_whitespace()
        .all(|token| words.iter().any(|word| word.starts_with(token)))
}

fn search_results(needle: &str) -> Vec<&'static Page> {
    let needle = needle.trim().to_lowercase();
    PAGES.iter().filter(|page| matches(page, &needle)).collect()
}

fn search_result_section(results: &[&Page], index: usize) -> Option<Section> {
    results.get(index).map(|page| page.section)
}

fn get<T: Clone + Send + Sync + Default + 'static>(ctx: &egui::Context, id: Id) -> T {
    ctx.data(|data| data.get_temp::<T>(id)).unwrap_or_default()
}

fn set<T: Clone + Send + Sync + 'static>(ctx: &egui::Context, id: Id, value: T) {
    ctx.data_mut(|data| data.insert_temp(id, value));
}

fn overlay_id() -> Id {
    Id::unique("settings/overlay")
}

#[derive(Clone, Default)]
struct Overlay {
    open: bool,
    opened_at: f64,
    closed_at: Option<f64>,
    prev_focus: Option<Id>,
    search: String,
    search_index: usize,
}

pub fn reset(ctx: &egui::Context) {
    if ctx
        .data(|data| data.get_temp::<Overlay>(overlay_id()))
        .is_some()
    {
        ctx.data_mut(|data| data.remove_temp::<Overlay>(overlay_id()));
    }
}

fn ensure_open(ctx: &egui::Context, now: f64) -> Overlay {
    let overlay: Overlay = ctx
        .data(|data| data.get_temp::<Overlay>(overlay_id()))
        .unwrap_or_default();
    if overlay.open {
        overlay
    } else {
        Overlay {
            open: true,
            opened_at: now,
            closed_at: None,
            prev_focus: ctx.memory(|memory| memory.focused()),
            search: String::new(),
            search_index: 0,
        }
    }
}

fn presence(now: f64, opened_at: f64, closed_at: Option<f64>, duration: f32) -> f32 {
    let duration = (duration as f64).max(0.001);
    let (from, elapsed) = match closed_at {
        Some(closed) => (1.0, now - closed),
        None => (0.0, now - opened_at),
    };
    let progress = (elapsed / duration).clamp(0.0, 1.0) as f32;
    let eased = motion::Easing::EaseOut.apply(progress);
    (from + (1.0 - 2.0 * from) * eased).clamp(0.0, 1.0)
}

fn compact(ctx: &egui::Context) -> bool {
    get(ctx, Id::unique("settings.density.compact"))
}

pub fn show(ctx: &egui::Context, app: &mut RustChamber) {
    let now = ctx.input(|input| input.time);
    let mut overlay = ensure_open(ctx, now);

    if overlay.opened_at == now {
        set(
            ctx,
            Id::unique("settings.density.compact"),
            app.settings.compact_density,
        );
        set(
            ctx,
            Id::unique("settings.reduce_motion"),
            app.settings.reduce_motion,
        );
        set(
            ctx,
            Id::unique("settings.providers.selected"),
            String::new(),
        );
        set(
            ctx,
            Id::unique(("settings.search", "provider.models")),
            String::new(),
        );
    }

    let closing = overlay.closed_at.is_some();
    let duration = motion::duration_for(ctx, motion::FAST);
    let t = presence(now, overlay.opened_at, overlay.closed_at, duration);
    if t < 1.0 {
        ctx.request_repaint_after(Duration::from_millis(16));
    }

    let search_id = Id::unique("settings/search");
    if !closing
        && !overlay.search.is_empty()
        && ctx.memory(|memory| memory.has_focus(search_id))
        && ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape))
    {
        overlay.search.clear();
        overlay.search_index = 0;
    }

    let needle = overlay.search.trim().to_lowercase();
    let results: Vec<&Page> = search_results(&needle);
    if results.is_empty() {
        overlay.search_index = 0;
    } else {
        overlay.search_index = overlay.search_index.min(results.len() - 1);
    }

    let mut open_result: Option<Section> = None;
    if !closing && !needle.is_empty() && ctx.memory(|memory| memory.has_focus(search_id)) {
        let down = ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::ArrowDown));
        let up = ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::ArrowUp));
        if down && !results.is_empty() {
            overlay.search_index = (overlay.search_index + 1) % results.len();
        }
        if up && !results.is_empty() {
            overlay.search_index = (overlay.search_index + results.len() - 1) % results.len();
        }
        if !results.is_empty()
            && ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Enter))
        {
            open_result = search_result_section(&results, overlay.search_index);
        }
    }

    let mut p = app.palette.clone();
    if let Some(accent) = app.settings.accent.as_deref().and_then(parse_hex) {
        p.primary = accent;
    }
    let mut section = current_section(ctx);
    let extensions = app.model.extensions.installed.len();
    let mut next_section: Option<Section> = None;
    let mut close = false;

    let screen = ctx.content_rect();
    let max_width = (screen.width() - WINDOW_EDGE_GAP * 2.0).max(200.0);
    let max_height = (screen.height() - WINDOW_EDGE_GAP * 2.0).max(200.0);
    let width = (screen.width() * WINDOW_WIDTH_RATIO)
        .clamp(WINDOW_MIN_WIDTH.min(max_width), WINDOW_MAX_WIDTH)
        .min(max_width);
    let height = (screen.height() * WINDOW_HEIGHT_RATIO)
        .clamp(WINDOW_MIN_HEIGHT.min(max_height), WINDOW_MAX_HEIGHT)
        .min(max_height);

    let scrim = p.fade(p.scrim(), t);
    egui::Area::new(Id::unique("settings/backdrop"))
        .order(egui::Order::Foreground)
        .fixed_pos(screen.min)
        .interactable(false)
        .show(ctx, |ui| {
            ui.painter().rect_filled(screen, 0.0, scrim);
        });

    let shadow = egui::epaint::Shadow {
        offset: [0, 32],
        blur: 72,
        spread: 0,
        color: p.shadow,
    };

    let modal = egui::Modal::new(Id::unique("settings"))
        .frame(egui::Frame::NONE)
        .backdrop_color(Color32::TRANSPARENT)
        .show(ctx, |ui| {
            ui.set_opacity(if overlay.opened_at == now {
                0.0
            } else if closing {
                t
            } else {
                1.0
            });
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            let (window, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
            paint_card(ui, window, &p, &shadow);

            let body = window;
            let nav_rect =
                Rect::from_min_max(body.min, Pos2::new(body.left() + NAV_WIDTH, body.bottom()));
            let content_rect =
                Rect::from_min_max(Pos2::new(nav_rect.right(), body.top()), body.max);
            let corner = theme::radius::XL.saturating_sub(1);
            ui.painter().rect_filled(
                nav_rect,
                CornerRadius {
                    nw: corner,
                    sw: corner,
                    ne: 0,
                    se: 0,
                },
                p.bg_soft,
            );
            ui.painter().vline(
                nav_rect.right(),
                nav_rect.top()..=nav_rect.bottom(),
                Stroke::new(theme::BORDER, p.border),
            );

            let field = Rect::from_min_size(
                Pos2::new(nav_rect.left() + NAV_PAD, nav_rect.top() + 12.0),
                Vec2::new(NAV_WIDTH - NAV_PAD * 2.0, SEARCH_BAND_HEIGHT),
            );
            let mut field_ui = ui.new_child(
                UiBuilder::new()
                    .max_rect(field)
                    .layout(Layout::top_down(Align::Min)),
            );
            if overlay.opened_at == now {
                ctx.memory_mut(|memory| memory.request_focus(search_id));
            }
            nav_search(&mut field_ui, &p, &mut overlay.search, search_id, field);

            let list_rect = Rect::from_min_max(
                Pos2::new(nav_rect.left() + NAV_PAD, field.bottom() + 16.0),
                Pos2::new(nav_rect.right() - NAV_PAD, nav_rect.bottom() - NAV_PAD),
            );
            let mut nav_ui = ui.new_child(
                UiBuilder::new()
                    .max_rect(list_rect)
                    .layout(Layout::top_down(Align::Min)),
            );
            nav_ui.set_clip_rect(list_rect);
            ScrollArea::vertical()
                .id_salt("settings/nav")
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysHidden)
                .auto_shrink([false, false])
                .show(&mut nav_ui, |ui| {
                    ui.set_width(list_rect.width());
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    if needle.is_empty() {
                        for group in Group::ALL {
                            let pages = nav_pages(group);
                            if pages.is_empty() {
                                continue;
                            }
                            nav_group_heading(ui, &p, group.label());
                            for page in pages {
                                let chip = nav_chip(page.section, extensions);
                                if nav_row(ui, &p, page, page.section == section, chip.as_deref())
                                    .clicked()
                                {
                                    next_section = Some(page.section);
                                }
                                ui.add_space(NAV_ROW_GAP);
                            }
                        }
                    } else if results.is_empty() {
                        ui.add_space(24.0);
                        let (rect, _) = ui.allocate_exact_size(
                            Vec2::new(ui.available_width(), theme::LINE_META),
                            Sense::hover(),
                        );
                        ui.painter().text(
                            rect.center(),
                            Align2::CENTER_CENTER,
                            "No matching settings",
                            theme::font(theme::TEXT_META),
                            p.fg_muted,
                        );
                        ui.add_space(24.0);
                    } else {
                        for group in Group::ALL {
                            let group_results: Vec<(usize, &Page)> = results
                                .iter()
                                .enumerate()
                                .filter(|(_, page)| page.group == group)
                                .map(|(index, page)| (index, *page))
                                .collect();
                            if group_results.is_empty() {
                                continue;
                            }
                            let mut group_results = group_results;
                            group_results.sort_by_key(|(_, page)| nav_rank(page.section));
                            nav_group_heading(ui, &p, group.label());
                            for (index, page) in group_results {
                                let active = index == overlay.search_index;
                                if search_row(ui, &p, page, active).clicked() {
                                    open_result = Some(page.section);
                                }
                                ui.add_space(NAV_ROW_GAP);
                            }
                        }
                    }
                    ui.add_space(8.0);
                });

            let mut content_ui = ui.new_child(
                UiBuilder::new()
                    .max_rect(content_rect)
                    .layout(Layout::top_down(Align::Min)),
            );
            content_ui.set_clip_rect(content_rect);
            ScrollArea::vertical()
                .id_salt(("settings/content", section as u8))
                .max_height(content_rect.height())
                .auto_shrink([false, false])
                .show(&mut content_ui, |ui| {
                    ui.set_width(content_rect.width());
                    page_column(ui, |ui| match section {
                        Section::General => general(ui, app, &p),
                        Section::Appearance => appearance(ui, app, &p),
                        Section::Shortcuts => shortcuts(ui, app, &p),
                        Section::About => about(ui, app, &p),
                        Section::Projects => projects(ui, app, &p),
                        Section::Extensions => crate::settings_extensions::show(ui, app, &p),
                        Section::Providers => providers(ui, app, &p),
                        Section::Agents => agents(ui, app, &p),
                        Section::Commands => commands(ui, app, &p),
                        Section::Skills => skills(ui, app, &p),
                        Section::Compute => crate::settings_usage::show(ui, app, &p),
                        Section::Accessibility => crate::settings_accessibility::show(ui, app, &p),
                        Section::Trust => crate::settings_trust::show(ui, app, &p),
                        Section::Desktop => crate::settings_desktop::show(ui, app, &p),
                        Section::Transfer => crate::settings_transfer::show(ui, app, &p),
                        Section::Editor => crate::settings_editor::show(ui, app, &p),
                        Section::Git => crate::settings_git::show(ui, app, &p),
                        Section::Integrations => crate::settings_integrations::show(ui, app, &p),
                        Section::Voice => crate::settings_voice::show(ui, app, &p),
                    });
                });

            let close_rect = Rect::from_min_size(
                Pos2::new(window.right() - 2.0 - 28.0, window.top() + 2.0),
                Vec2::splat(28.0),
            );
            let mut close_ui = ui.new_child(
                UiBuilder::new()
                    .max_rect(close_rect)
                    .layout(Layout::top_down(Align::Min)),
            );
            if widgets::icon_button_hit(&mut close_ui, Icon::Close, 14.0, 28.0, p.fg_muted)
                .on_hover_text("Close settings")
                .clicked()
            {
                close = true;
            }
        });

    let layer = modal.response.layer_id;
    let scale = MODAL_SCALE_FROM + (1.0 - MODAL_SCALE_FROM) * t;
    if t < 0.999 {
        let center = modal.response.rect.center().to_vec2();
        ctx.set_transform_layer(
            layer,
            egui::emath::TSTransform::new(center * (1.0 - scale), scale),
        );
    } else {
        ctx.set_transform_layer(layer, egui::emath::TSTransform::IDENTITY);
    }
    if !closing && modal.should_close() {
        close = true;
    }
    if let Some(section) = open_result
        && !closing
    {
        next_section = Some(section);
    }
    if let Some(next) = next_section
        && !closing
    {
        section = next;
        set(ctx, Id::unique("settings.section"), section);
        if section != Section::Providers {
            set(
                ctx,
                Id::unique("settings.providers.selected"),
                String::new(),
            );
            set(
                ctx,
                Id::unique(("settings.search", "provider.models")),
                String::new(),
            );
        }
    }
    if close && !closing {
        overlay.closed_at = Some(now);
        ctx.request_repaint();
    }
    if closing && t <= 0.0001 {
        ctx.set_transform_layer(layer, egui::emath::TSTransform::IDENTITY);
        if !app.ui.palette_open
            && let Some(previous) = overlay.prev_focus
        {
            ctx.memory_mut(|memory| memory.request_focus(previous));
        }
        app.ui.show_settings = false;
    }
    if app.ui.show_settings {
        ctx.data_mut(|data| data.insert_temp(overlay_id(), overlay));
    } else {
        reset(ctx);
    }
}

fn paint_card(ui: &Ui, rect: Rect, p: &Palette, shadow: &egui::epaint::Shadow) {
    let corner = CornerRadius::same(theme::radius::XL);
    ui.painter()
        .add(egui::Shape::Rect(shadow.as_shape(rect, corner)));
    ui.painter().rect_filled(rect, corner, p.bg);
    ui.painter().rect_stroke(
        rect,
        corner,
        Stroke::new(theme::HAIRLINE, p.elevation_ring),
        egui::StrokeKind::Inside,
    );
}

fn nav_search(ui: &mut Ui, p: &Palette, query: &mut String, id: Id, rect: Rect) {
    let focused = ui.memory(|memory| memory.has_focus(id));
    let response = ui.interact(rect, id.with("band"), Sense::click());
    let corner = CornerRadius::same(theme::radius::MD);
    ui.painter().rect_filled(rect, corner, p.alpha(p.card, 178));
    let (width, color) = if focused {
        (theme::BORDER, p.alpha(p.fg, 66))
    } else {
        (theme::HAIRLINE, p.alpha(p.fg, 41))
    };
    ui.painter().rect_stroke(
        rect,
        corner,
        Stroke::new(width, color),
        egui::StrokeKind::Inside,
    );
    icons::paint(
        ui,
        Icon::Search,
        Rect::from_center_size(
            Pos2::new(rect.left() + 16.0, rect.center().y),
            Vec2::splat(16.0),
        ),
        p.fg_muted,
    );
    let text_right = if query.is_empty() {
        rect.right() - 8.0
    } else {
        rect.right() - 30.0
    };
    let text_rect = Rect::from_min_max(
        Pos2::new(rect.left() + 34.0, rect.top() + 4.0),
        Pos2::new(text_right, rect.bottom() - 4.0),
    );
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(text_rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    let edit = egui::TextEdit::singleline(query)
        .id(id)
        .frame(egui::Frame::NONE)
        .margin(Margin::ZERO)
        .align(egui::Align2::LEFT_CENTER)
        .text_color(p.fg)
        .font(theme::font(theme::TEXT_UI_LABEL))
        .desired_width(f32::INFINITY);
    let edit_response = child.add(edit);
    crate::widgets::name(&edit_response, "Search settings");
    if response.clicked() {
        edit_response.request_focus();
    }
    if !query.is_empty() {
        let clear = Rect::from_center_size(
            Pos2::new(rect.right() - 18.0, rect.center().y),
            Vec2::splat(20.0),
        );
        let clear_response = ui.interact(clear, id.with("clear"), Sense::click());
        clear_response
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, "Clear search"));
        icons::paint(
            ui,
            Icon::Close,
            Rect::from_center_size(clear.center(), Vec2::splat(14.0)),
            if clear_response.hovered() {
                p.fg
            } else {
                p.fg_muted
            },
        );
        if clear_response.clicked() {
            query.clear();
        }
    }
    if query.is_empty() && !focused {
        ui.painter().text(
            Pos2::new(rect.left() + 34.0, rect.center().y),
            Align2::LEFT_CENTER,
            "Search settings",
            theme::font(theme::TEXT_UI_LABEL),
            p.fg_muted,
        );
    }
    ui.ctx().memory_mut(|memory| {
        memory.set_focus_lock_filter(
            id,
            EventFilter {
                // Keep Tab free so keyboard users can leave the search field for the
                // settings rows below.
                tab: false,
                horizontal_arrows: false,
                vertical_arrows: false,
                escape: false,
            },
        )
    });
}

fn nav_group_heading(ui: &mut Ui, p: &Palette, label: &str) {
    ui.add_space(NAV_GROUP_TOP);
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), NAV_GROUP_HEIGHT),
        Sense::hover(),
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, label));
    ui.painter().text(
        Pos2::new(rect.left() + 8.0, rect.center().y),
        Align2::LEFT_CENTER,
        label.to_uppercase(),
        theme::font_semibold(11.0),
        p.fg_muted,
    );
    ui.add_space(NAV_GROUP_BOTTOM);
}

#[derive(Clone, Default)]
struct NavKeyboard {
    pass: u64,
    handled_pass: u64,
    ids: Vec<Id>,
    previous: Vec<Id>,
}

fn nav_row_keyboard(ui: &Ui, response: &egui::Response) {
    let ctx = ui.ctx();
    let pass = ctx.cumulative_pass_nr();
    let key = Id::unique("settings.nav.keyboard");
    let mut state: NavKeyboard = ctx.data(|data| data.get_temp(key)).unwrap_or_default();
    if state.pass != pass {
        state.previous = std::mem::take(&mut state.ids);
        state.pass = pass;
    }
    state.ids.push(response.id);
    if state.handled_pass != pass
        && state.previous.contains(&response.id)
        && response.has_focus()
        && let Some(index) = state.previous.iter().position(|id| *id == response.id)
    {
        let len = state.previous.len();
        let (down, up, home, end) = ctx.input_mut(|input| {
            (
                input.consume_key(Modifiers::NONE, Key::ArrowDown),
                input.consume_key(Modifiers::NONE, Key::ArrowUp),
                input.consume_key(Modifiers::NONE, Key::Home),
                input.consume_key(Modifiers::NONE, Key::End),
            )
        });
        let target = if down {
            Some((index + 1) % len)
        } else if up {
            Some((index + len - 1) % len)
        } else if home {
            Some(0)
        } else if end {
            Some(len - 1)
        } else {
            None
        };
        if let Some(target) = target {
            state.handled_pass = pass;
            let target_id = state.previous[target];
            ctx.memory_mut(|memory| memory.request_focus(target_id));
        }
    }
    if response.gained_focus() {
        response.scroll_to_me(Some(Align::Center));
    }
    ctx.data_mut(|data| data.insert_temp(key, state));
}

fn nav_row(
    ui: &mut Ui,
    p: &Palette,
    page: &Page,
    active: bool,
    chip: Option<&str>,
) -> egui::Response {
    let title = nav_title(page.section);
    let title = if title.is_empty() { page.label } else { title };
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), NAV_ROW_HEIGHT),
        Sense::click(),
    );
    crate::widgets::pointer(ui, &response);
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, active, title));
    if ui.ctx().has_accesskit_node(response.id) {
        ui.ctx().accesskit_node_builder(response.id, |node| {
            node.set_selected(active);
        });
    }
    nav_row_keyboard(ui, &response);
    let pressed = response.is_pointer_button_down_on();
    let fill = if active {
        p.selection
    } else if pressed {
        p.active
    } else if response.hovered() {
        p.hover
    } else {
        Color32::TRANSPARENT
    };
    if fill.a() > 0 {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme::radius::MD), fill);
    }
    icons::paint(
        ui,
        page.section.icon(),
        Rect::from_center_size(
            Pos2::new(rect.left() + 16.0, rect.center().y),
            Vec2::splat(16.0),
        ),
        if active { p.fg } else { p.fg_muted },
    );
    let chip_width = chip
        .map(|label| {
            ui.painter()
                .layout_no_wrap(
                    label.to_string(),
                    theme::font_mono(theme::TEXT_TAG),
                    p.fg_muted,
                )
                .size()
                .x
                + 14.0
        })
        .unwrap_or(0.0);
    let label_rect = Rect::from_min_max(
        Pos2::new(rect.left() + 32.0, rect.top()),
        Pos2::new(rect.right() - 8.0 - chip_width, rect.bottom()),
    );
    ui.painter().with_clip_rect(label_rect).text(
        Pos2::new(rect.left() + 32.0, rect.center().y),
        Align2::LEFT_CENTER,
        title,
        theme::font(theme::TEXT_UI_LABEL),
        p.fg,
    );
    if let Some(label) = chip {
        let galley = ui.painter().layout_no_wrap(
            label.to_string(),
            theme::font_mono(theme::TEXT_TAG),
            p.fg_muted,
        );
        let chip_rect = Rect::from_min_size(
            Pos2::new(
                rect.right() - 8.0 - galley.size().x - 12.0,
                rect.center().y - theme::TAG_HEIGHT * 0.5,
            ),
            Vec2::new(galley.size().x + 12.0, theme::TAG_HEIGHT),
        );
        ui.painter()
            .rect_filled(chip_rect, CornerRadius::same(theme::radius::XS), p.tag_bg);
        ui.painter().galley(
            Pos2::new(
                chip_rect.left() + 6.0,
                chip_rect.center().y - galley.size().y * 0.5,
            ),
            galley,
            p.fg_muted,
        );
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.shrink(1.0),
            CornerRadius::same(theme::radius::MD),
            Stroke::new(2.0, p.focus_ring),
            egui::StrokeKind::Inside,
        );
    }
    response
}

fn search_row(ui: &mut Ui, p: &Palette, page: &Page, active: bool) -> egui::Response {
    let width = ui.available_width();
    let text_width = (width - 16.0).max(0.0);
    let has_description = !page.description.is_empty();
    let description_font = theme::font(theme::TEXT_MICRO);
    let description_line = theme::row_height(ui, &description_font);
    let description = ui.painter().layout(
        page.description.to_string(),
        description_font,
        p.fg_muted,
        text_width,
    );
    let description_height = if has_description {
        description.size().y.min(description_line * 2.0)
    } else {
        0.0
    };
    let height = 12.0 + theme::LINE_LABEL + description_height;
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, height), Sense::click());
    crate::widgets::pointer(ui, &response);
    response
        .widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, active, page.label));
    if ui.ctx().has_accesskit_node(response.id) {
        ui.ctx().accesskit_node_builder(response.id, |node| {
            node.set_selected(active);
        });
    }
    let fill = if active {
        p.selection
    } else if response.hovered() {
        p.hover
    } else {
        Color32::TRANSPARENT
    };
    if fill.a() > 0 {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme::radius::MD), fill);
    }
    let text_left = rect.left() + 8.0;
    let text_right = rect.right() - 8.0;
    ui.painter().text(
        Pos2::new(text_left, rect.top() + 6.0 + theme::LINE_LABEL / 2.0),
        Align2::LEFT_CENTER,
        page.label,
        theme::font(theme::TEXT_UI_LABEL),
        p.fg,
    );
    if has_description {
        let clip = Rect::from_min_max(
            Pos2::new(text_left, rect.top() + 6.0 + theme::LINE_LABEL),
            Pos2::new(
                text_right,
                rect.top() + 6.0 + theme::LINE_LABEL + description_height,
            ),
        );
        ui.painter().with_clip_rect(clip).galley(
            Pos2::new(text_left, clip.top()),
            description,
            p.fg_muted,
        );
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.shrink(1.0),
            CornerRadius::same(theme::radius::MD),
            Stroke::new(2.0, p.focus_ring),
            egui::StrokeKind::Inside,
        );
    }
    response
}

fn section_pad(ui: &Ui) -> f32 {
    if compact(ui.ctx()) {
        SECTION_PAD_Y * 0.75
    } else {
        SECTION_PAD_Y
    }
}

pub(crate) fn page_column(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    let available = ui.available_width();
    let box_width = available.min(CONTENT_MAX_WIDTH);
    let wide = box_width >= CONTENT_WIDE;
    let pad_x = if wide {
        CONTENT_PAD_X
    } else {
        CONTENT_PAD_X_NARROW
    };
    let pad_y = if wide {
        CONTENT_PAD_Y
    } else {
        CONTENT_PAD_Y_NARROW
    };
    let inner = (box_width - pad_x * 2.0).max(0.0);
    let offset = ((available - box_width) / 2.0).max(0.0);
    set(ui.ctx(), Id::unique("settings.page.pad"), pad_x);
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        ui.add_space(offset + pad_x);
        ui.allocate_ui_with_layout(Vec2::new(inner, 0.0), Layout::top_down(Align::Min), |ui| {
            ui.set_width(inner);
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            ui.add_space(pad_y);
            add(ui);
            ui.add_space(pad_y);
        });
    });
}

fn pane_width(ui: &Ui) -> f32 {
    ui.available_width() + 2.0 * get::<f32>(ui.ctx(), Id::unique("settings.page.pad"))
}

fn description_text(ui: &mut Ui, p: &Palette, text: &str, font: egui::FontId) {
    let width = ui.available_width().max(1.0);
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = width;
    job.append(
        text,
        0.0,
        egui::TextFormat {
            font_id: font,
            color: p.fg_muted,
            line_height: Some(theme::TEXT_META * 1.5),
            ..Default::default()
        },
    );
    let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
    let (rect, _) = ui.allocate_exact_size(galley.size(), Sense::hover());
    ui.painter().galley(rect.min, galley, p.fg_muted);
}

pub(crate) fn page_header(ui: &mut Ui, p: &Palette, title: &str, description: &str) {
    ui.label(
        RichText::new(title)
            .font(theme::font_semibold(theme::TEXT_PAGE_TITLE))
            .color(p.fg),
    );
    if !description.is_empty() {
        ui.add_space(4.0);
        description_text(ui, p, description, theme::font(theme::TEXT_META));
    }
    ui.add_space(PAGE_HEADER_GAP);
}

fn section<R>(
    ui: &mut Ui,
    p: &Palette,
    title: &str,
    description: &str,
    suffix: Option<&str>,
    divider: bool,
    add: impl FnOnce(&mut Ui) -> R,
) -> R {
    let pad = section_pad(ui);
    if divider {
        let rect = ui.available_rect_before_wrap();
        ui.painter().hline(
            rect.left()..=rect.right(),
            rect.top(),
            Stroke::new(theme::BORDER, p.edge_color()),
        );
        ui.add_space(pad);
    }
    if !title.is_empty() || !description.is_empty() {
        if !title.is_empty() {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.label(
                    RichText::new(title)
                        .font(theme::font_semibold(theme::TEXT_UI_LABEL))
                        .color(p.fg),
                );
                if let Some(suffix) = suffix {
                    ui.label(
                        RichText::new(suffix)
                            .font(theme::font(theme::TEXT_MICRO))
                            .color(p.fg_muted),
                    );
                }
            });
        }
        if !description.is_empty() {
            ui.add_space(4.0);
            description_text(ui, p, description, theme::font(theme::TEXT_META));
        }
        ui.add_space(SECTION_GAP);
    }
    let inner = add(ui);
    ui.add_space(pad);
    inner
}

fn field_row(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    description: Option<&str>,
    add: impl FnOnce(&mut Ui),
) {
    ui.add_space(4.0);
    if pane_width(ui) >= FIELD_ROW_STACK_BELOW {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            ui.allocate_ui_with_layout(
                Vec2::new(FIELD_LABEL_WIDTH, 0.0),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.set_width(FIELD_LABEL_WIDTH);
                    ui.spacing_mut().item_spacing = Vec2::new(0.0, 2.0);
                    ui.add(
                        egui::Label::new(
                            RichText::new(label)
                                .font(theme::font(theme::TEXT_UI_LABEL))
                                .color(p.fg),
                        )
                        .truncate(),
                    );
                    if let Some(description) = description {
                        ui.add(
                            egui::Label::new(
                                RichText::new(description)
                                    .font(theme::font(theme::TEXT_META))
                                    .color(p.fg_muted),
                            )
                            .wrap(),
                        );
                    }
                },
            );
            ui.add_space(FIELD_ROW_GAP);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                add(ui);
            });
        });
    } else {
        ui.label(
            RichText::new(label)
                .font(theme::font(theme::TEXT_UI_LABEL))
                .color(p.fg),
        );
        if let Some(description) = description {
            ui.add_space(2.0);
            ui.add(
                egui::Label::new(
                    RichText::new(description)
                        .font(theme::font(theme::TEXT_META))
                        .color(p.fg_muted),
                )
                .wrap(),
            );
        }
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            add(ui);
        });
    }
    ui.add_space(4.0);
}

fn draw_minus(ui: &Ui, center: Pos2, color: Color32) {
    ui.painter().hline(
        (center.x - 4.0)..=(center.x + 4.0),
        center.y,
        Stroke::new(theme::BORDER, color),
    );
}

fn draw_plus(ui: &Ui, center: Pos2, color: Color32) {
    ui.painter().hline(
        (center.x - 4.0)..=(center.x + 4.0),
        center.y,
        Stroke::new(theme::BORDER, color),
    );
    ui.painter().vline(
        center.x,
        (center.y - 4.0)..=(center.y + 4.0),
        Stroke::new(theme::BORDER, color),
    );
}

fn stepper_sized(
    ui: &mut Ui,
    p: &Palette,
    value: f32,
    min: f32,
    max: f32,
    step: f32,
    width: f32,
) -> Option<f32> {
    let width = width.max(96.0);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 36.0), Sense::hover());
    let id = response.id;
    let corner = CornerRadius::same(theme::radius::MD);
    ui.painter().rect_filled(rect, corner, p.alpha(p.card, 178));
    ui.painter().rect_stroke(
        rect,
        corner,
        Stroke::new(theme::HAIRLINE, p.alpha(p.fg, 41)),
        egui::StrokeKind::Inside,
    );
    let minus = Rect::from_min_size(rect.min, Vec2::new(30.0, rect.height()));
    let plus = Rect::from_min_size(
        Pos2::new(rect.right() - 30.0, rect.top()),
        Vec2::new(30.0, rect.height()),
    );
    let minus_response = ui.interact(minus, id.with("minus"), Sense::click());
    let plus_response = ui.interact(plus, id.with("plus"), Sense::click());
    let mut next = None;
    if minus_response.clicked() && value > min + 0.0001 {
        next = Some((value - step).max(min));
    }
    if plus_response.clicked() && value < max - 0.0001 {
        next = Some((value + step).min(max));
    }
    let enabled = p.fg;
    draw_minus(
        ui,
        minus.center(),
        if value > min + 0.0001 {
            enabled
        } else {
            p.disabled
        },
    );
    draw_plus(
        ui,
        plus.center(),
        if value < max - 0.0001 {
            enabled
        } else {
            p.disabled
        },
    );
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        format!("{value:.0}"),
        theme::font_mono(theme::TEXT_META),
        p.fg,
    );
    if minus_response.hovered() || plus_response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    next
}

fn unit_stepper(
    ui: &mut Ui,
    p: &Palette,
    value: f32,
    min: f32,
    max: f32,
    step: f32,
    unit: &str,
    reset: f32,
) -> Option<f32> {
    let unit_width = ui
        .painter()
        .layout_no_wrap(unit.to_string(), theme::font(theme::TEXT_META), p.fg_muted)
        .size()
        .x;
    let available = ui.available_width();
    let width = (available - unit_width - 28.0 - 16.0).clamp(96.0, 180.0);
    let mut next = stepper_sized(ui, p, value, min, max, step, width);
    ui.add_space(8.0);
    let (unit_rect, _) =
        ui.allocate_exact_size(Vec2::new(unit_width.max(8.0), 18.0), Sense::hover());
    ui.painter().text(
        unit_rect.center(),
        Align2::CENTER_CENTER,
        unit,
        theme::font(theme::TEXT_META),
        p.fg_muted,
    );
    ui.add_space(8.0);
    let at_reset = (value - reset).abs() < 0.0001;
    let reset_response = widgets::icon_button_hit(
        ui,
        Icon::Refresh,
        13.0,
        28.0,
        if at_reset { p.disabled } else { p.fg_muted },
    )
    .on_hover_text("Reset");
    if !at_reset && reset_response.clicked() {
        next = Some(reset);
    }
    next
}

fn percent_stepper(
    ui: &mut Ui,
    p: &Palette,
    value: f32,
    min: f32,
    max: f32,
    step: f32,
    reset: f32,
) -> Option<f32> {
    unit_stepper(ui, p, value, min, max, step, "%", reset)
}

fn matches_query(needle: &str, fields: &[&str]) -> bool {
    needle.is_empty()
        || fields
            .iter()
            .any(|field| field.to_lowercase().contains(needle))
}

fn search_state(ui: &mut Ui, key: &str, hint: &str, p: &Palette) -> String {
    let data_id = Id::unique(("settings.search", key));
    let field_id = Id::unique(("settings.search.field", key));
    let mut query: String = get(ui.ctx(), data_id);
    let width = ui.available_width().min(CONTROL_MAX_WIDTH);
    ui.allocate_ui_with_layout(
        Vec2::new(width, 0.0),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.set_width(width);
            widgets::search_field(ui, &mut query, hint, p, field_id);
        },
    );
    set(ui.ctx(), data_id, query.clone());
    query
}

fn muted(ui: &mut Ui, p: &Palette, text: &str) {
    ui.add(
        egui::Label::new(
            RichText::new(text)
                .font(theme::font(theme::TEXT_META))
                .color(p.fg_muted),
        )
        .wrap(),
    );
}

fn fit_text(ui: &Ui, text: &str, font: &egui::FontId, width: f32) -> String {
    let measured =
        ui.painter()
            .layout_no_wrap(text.to_string(), font.clone(), Color32::PLACEHOLDER);
    if measured.size().x <= width {
        return text.to_string();
    }
    let mut chars: Vec<char> = text.chars().collect();
    while !chars.is_empty() {
        chars.pop();
        let mut candidate: String = chars.iter().collect();
        candidate.push('…');
        let measured =
            ui.painter()
                .layout_no_wrap(candidate.clone(), font.clone(), Color32::PLACEHOLDER);
        if measured.size().x <= width {
            return candidate;
        }
    }
    String::new()
}

fn paint_badge(ui: &Ui, p: &Palette, left: f32, center_y: f32, text: &str) -> f32 {
    let galley =
        ui.painter()
            .layout_no_wrap(text.to_string(), theme::font(theme::TEXT_MICRO), p.fg_muted);
    let size = Vec2::new(galley.size().x + 8.0, 15.0);
    let rect = Rect::from_min_size(Pos2::new(left, center_y - size.y / 2.0), size);
    ui.painter().rect_filled(
        rect,
        CornerRadius::same(theme::radius::XS),
        p.alpha(p.fg, 10),
    );
    ui.painter().galley(
        Pos2::new(
            rect.center().x - galley.size().x / 2.0,
            rect.center().y - galley.size().y / 2.0,
        ),
        galley,
        p.fg_muted,
    );
    rect.right()
}

fn list_row(
    ui: &mut Ui,
    p: &Palette,
    title: &str,
    badge: Option<&str>,
    description: Option<&str>,
    selected: bool,
) -> egui::Response {
    let has_description = description.is_some();
    let height = if has_description {
        LIST_ROW_TALL_HEIGHT
    } else {
        LIST_ROW_HEIGHT
    };
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), height), Sense::click());
    crate::widgets::pointer(ui, &response);
    if selected {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme::radius::MD), p.selection);
    } else if response.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme::radius::MD), p.hover);
    }
    let left = rect.left() + 8.0;
    let right = rect.right() - 8.0;
    let title_y = if has_description {
        rect.top() + 13.0
    } else {
        rect.center().y
    };
    let font = theme::font(theme::TEXT_UI_LABEL);
    let badge_width = badge
        .map(|label| {
            ui.painter()
                .layout_no_wrap(
                    label.to_string(),
                    theme::font(theme::TEXT_MICRO),
                    p.fg_muted,
                )
                .size()
                .x
                + 14.0
        })
        .unwrap_or(0.0);
    let title = fit_text(ui, title, &font, (right - left - badge_width).max(0.0));
    let galley = ui.painter().layout_no_wrap(title, font, p.fg);
    let clip = Rect::from_min_max(
        Pos2::new(left, title_y - 10.0),
        Pos2::new(right, title_y + 10.0),
    );
    let title_width = galley.size().x;
    ui.painter().with_clip_rect(clip).galley(
        Pos2::new(left, title_y - galley.size().y / 2.0),
        galley,
        p.fg,
    );
    if let Some(badge) = badge {
        paint_badge(ui, p, left + title_width + 6.0, title_y, badge);
    }
    if let Some(description) = description {
        let description = fit_text(
            ui,
            description,
            &theme::font(theme::TEXT_MICRO),
            (right - left).max(0.0),
        );
        let clip = Rect::from_min_max(
            Pos2::new(left, rect.top() + 24.0),
            Pos2::new(right, rect.bottom() - 2.0),
        );
        ui.painter().with_clip_rect(clip).text(
            Pos2::new(left, rect.top() + 33.0),
            Align2::LEFT_CENTER,
            description,
            theme::font(theme::TEXT_MICRO),
            p.fg_muted,
        );
    }
    response
}

fn total_row(ui: &mut Ui, p: &Palette, label: &str) {
    ui.label(
        RichText::new(label)
            .font(theme::font(theme::TEXT_META))
            .color(p.fg_muted),
    );
}

fn provider_name(provider: &Provider) -> &str {
    if provider.name.trim().is_empty() {
        &provider.id
    } else {
        &provider.name
    }
}

fn provider_initial(provider: &Provider) -> String {
    provider_name(provider)
        .chars()
        .find(|character| character.is_alphanumeric())
        .map(|character| character.to_uppercase().to_string())
        .unwrap_or_default()
}

fn parse_hex(text: &str) -> Option<Color32> {
    let trimmed = text.trim();
    let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if hex.len() == 6 {
        let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
        return Some(Color32::from_rgb(r, g, b));
    }
    None
}

fn appearance_options(list: &[(&str, &str)]) -> Vec<(String, String)> {
    list.iter()
        .map(|(id, label)| ((*id).to_string(), (*label).to_string()))
        .collect()
}

fn appearance_section(
    ui: &mut Ui,
    p: &Palette,
    title: &str,
    divider: bool,
    add: impl FnOnce(&mut Ui),
) {
    if divider {
        ui.add_space(CARD_GAP_SETTINGS);
    }
    egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(theme::HAIRLINE, p.border))
        .corner_radius(theme::radius::XL)
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            ui.label(
                RichText::new(title)
                    .font(theme::font_semibold(theme::TEXT_UI_LABEL))
                    .color(p.fg),
            );
            ui.add_space(APPEARANCE_TITLE_GAP);
            add(ui);
        });
    ui.add_space(CARD_GAP_SETTINGS);
}

fn appearance_columns(ui: &mut Ui, left: impl FnOnce(&mut Ui), right: impl FnOnce(&mut Ui)) {
    let width = ui.available_width();
    if width >= APPEARANCE_TWO_COLUMN_MIN {
        let column = ((width - APPEARANCE_GUTTER) / 2.0).max(0.0);
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = APPEARANCE_GUTTER;
            ui.allocate_ui_with_layout(
                Vec2::new(column, 0.0),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.set_width(column);
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    left(ui);
                },
            );
            ui.allocate_ui_with_layout(
                Vec2::new(column, 0.0),
                Layout::top_down(Align::Min),
                |ui| {
                    ui.set_width(column);
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    right(ui);
                },
            );
        });
    } else {
        left(ui);
        ui.add_space(12.0);
        right(ui);
    }
}

fn appearance_field(ui: &mut Ui, p: &Palette, label: &str, add: impl FnOnce(&mut Ui)) {
    ui.add(
        egui::Label::new(
            RichText::new(label)
                .font(theme::font(theme::TEXT_UI_LABEL))
                .color(p.fg),
        )
        .truncate(),
    );
    ui.add_space(6.0);
    let width = ui.available_width();
    ui.allocate_ui_with_layout(
        Vec2::new(width, APPEARANCE_CONTROL_HEIGHT),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.set_width(width);
            add(ui);
        },
    );
    ui.add_space(APPEARANCE_FIELD_GAP);
}

fn appearance_inline_row(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    control_width: f32,
    add: impl FnOnce(&mut Ui),
) {
    let width = ui.available_width();
    ui.allocate_ui_with_layout(
        Vec2::new(width, APPEARANCE_ROW_HEIGHT),
        Layout::left_to_right(Align::Center),
        |ui| {
            ui.set_min_height(APPEARANCE_ROW_HEIGHT);
            ui.add(
                egui::Label::new(
                    RichText::new(label)
                        .font(theme::font(theme::TEXT_UI_LABEL))
                        .color(p.fg),
                )
                .truncate(),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let control = control_width.min(ui.available_width().max(0.0));
                ui.allocate_ui_with_layout(
                    Vec2::new(control, APPEARANCE_ROW_HEIGHT),
                    Layout::left_to_right(Align::Center),
                    |ui| {
                        ui.set_width(control);
                        add(ui);
                    },
                );
            });
        },
    );
}

fn appearance_select(
    ui: &mut Ui,
    selected: &mut String,
    options: &[(String, String)],
    placeholder: &str,
    searchable: bool,
    p: &Palette,
) -> bool {
    if searchable {
        widgets::searchable_select(ui, selected, options, placeholder, THEME_SEARCH_HINT, p)
    } else {
        widgets::select(ui, selected, options, placeholder, p)
    }
}

fn commit_appearance(app: &mut RustChamber, ctx: &egui::Context) {
    app.apply_theme(ctx);
    app.settings.save();
}

fn import_theme_from_file(app: &mut RustChamber, ctx: &egui::Context) -> Result<(), String> {
    let Some(path) = rfd::FileDialog::new()
        .add_filter("Color theme", &["json", "jsonc"])
        .pick_file()
    else {
        return Ok(());
    };
    let mut file = std::fs::File::open(&path)
        .map_err(|error| format!("Could not open {}: {error}", path.display()))?;
    let mut bytes = Vec::new();
    use std::io::Read as _;
    file.by_ref()
        .take((theme_store::MAX_IMPORTED_THEME_BYTES + 1) as u64)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Could not read {}: {error}", path.display()))?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("theme.json");
    let imported = theme_store::import_vscode_theme(file_name, &bytes)?;
    app.settings.appearance.dark_theme = imported.dark_id.clone();
    app.settings.appearance.light_theme = imported.light_id.clone();
    app.ui.theme_import_error = None;
    app.ui.theme_import_notice = Some(format!(
        "Imported \"{}\" and selected its dark and light themes.",
        imported.name
    ));
    commit_appearance(app, ctx);
    Ok(())
}

fn brightness_control(ui: &mut Ui, value: &mut f32, p: &Palette) -> egui::Response {
    let width = ui.available_width();
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(width, widgets::SLIDER_HEIGHT), Sense::hover());
    let center_y = rect.center().y;
    icons::paint(
        ui,
        Icon::Sun,
        Rect::from_center_size(Pos2::new(rect.left() + 8.0, center_y), Vec2::splat(16.0)),
        if *value >= 0.5 { p.fg } else { p.fg_muted },
    );
    let percent_width = 42.0;
    let moon_center = Pos2::new(rect.right() - percent_width - 14.0, center_y);
    icons::paint(
        ui,
        Icon::Moon,
        Rect::from_center_size(moon_center, Vec2::splat(16.0)),
        if *value < 0.5 { p.fg } else { p.fg_muted },
    );
    let slider_rect = Rect::from_min_max(
        Pos2::new(rect.left() + 24.0, rect.top()),
        Pos2::new(moon_center.x - 18.0, rect.bottom()),
    );
    let mut slider_ui = ui.new_child(
        UiBuilder::new()
            .max_rect(slider_rect)
            .layout(Layout::left_to_right(Align::Center)),
    );
    let response = widgets::slider(&mut slider_ui, value, 0.0, 1.0, p);
    ui.painter().text(
        Pos2::new(rect.right(), center_y),
        Align2::RIGHT_CENTER,
        format!("{:.0}%", *value * 100.0),
        theme::font_mono(theme::TEXT_META),
        p.fg,
    );
    response
}

fn appearance(ui: &mut Ui, app: &mut RustChamber, p: &Palette) {
    page_header(ui, p, "Appearance", "Theme, type, spacing, and motion.");

    let mut mode = match app.settings.theme {
        theme::ThemeMode::Light => 0usize,
        theme::ThemeMode::Dark => 1,
        theme::ThemeMode::System => 2,
    };
    let accent = app
        .settings
        .accent
        .as_deref()
        .and_then(parse_hex)
        .unwrap_or(p.primary);
    appearance_section(ui, p, "Color scheme", false, |ui| {
        appearance_inline_row(ui, p, "Theme mode", 236.0, |ui| {
            if widgets::segmented(ui, &["Light", "Dark", "System"], &mut mode, p) {
                app.settings.theme = match mode {
                    0 => theme::ThemeMode::Light,
                    1 => theme::ThemeMode::Dark,
                    _ => theme::ThemeMode::System,
                };
                commit_appearance(app, ui.ctx());
            }
        });
        ui.add_space(6.0);
        let hex = format!("#{:02x}{:02x}{:02x}", accent.r(), accent.g(), accent.b());
        appearance_inline_row(ui, p, "Brand accent", 152.0, |ui| {
            let (swatch, _) = ui.allocate_exact_size(Vec2::splat(18.0), Sense::hover());
            ui.painter().circle_filled(swatch.center(), 9.0, accent);
            ui.painter()
                .circle_stroke(swatch.center(), 9.0, Stroke::new(theme::BORDER, p.fg));
            ui.add_space(2.0);
            widgets::tag_chip(ui, &hex, p);
        });
        ui.add_space(6.0);
        muted(
            ui,
            p,
            "Light and dark palettes share the same semantic tokens and enforce a 4.5:1 contrast floor.",
        );
    });

    let light_options = theme_store::theme_options(false);
    let dark_options = theme_store::theme_options(true);
    let mut light_theme = app.settings.appearance.light_theme.clone();
    let mut dark_theme = app.settings.appearance.dark_theme.clone();
    appearance_section(ui, p, "Themes", false, |ui| {
        appearance_columns(
            ui,
            |ui| {
                appearance_field(ui, p, "Light theme", |ui| {
                    appearance_select(
                        ui,
                        &mut light_theme,
                        &light_options,
                        "Select theme",
                        true,
                        p,
                    );
                });
            },
            |ui| {
                appearance_field(ui, p, "Dark theme", |ui| {
                    appearance_select(ui, &mut dark_theme, &dark_options, "Select theme", true, p);
                });
            },
        );
        let mut theme_changed = false;
        if light_theme != app.settings.appearance.light_theme {
            app.settings.appearance.light_theme = light_theme;
            theme_changed = true;
        }
        if dark_theme != app.settings.appearance.dark_theme {
            app.settings.appearance.dark_theme = dark_theme;
            theme_changed = true;
        }
        if theme_changed {
            commit_appearance(app, ui.ctx());
        }
        ui.add_space(10.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 10.0;
            if widgets::button_ex(
                ui,
                "Import theme…",
                Some(Icon::Download),
                widgets::ButtonVariant::Outline,
                widgets::ButtonSize::Sm,
                true,
                p,
            )
            .clicked()
                && let Err(error) = import_theme_from_file(app, ui.ctx())
            {
                app.ui.theme_import_error = Some(error);
                app.ui.theme_import_notice = None;
            }
            ui.label(
                RichText::new(
                    "VS Code-style .json/.jsonc color theme; saved as a light/dark pair.",
                )
                .font(theme::font(theme::TEXT_MICRO))
                .color(p.fg_faint),
            );
        });
        if let Some(error) = &app.ui.theme_import_error {
            ui.add_space(6.0);
            ui.label(
                RichText::new(error)
                    .font(theme::font(theme::TEXT_META))
                    .color(p.error_text),
            );
        }
        if let Some(notice) = &app.ui.theme_import_notice {
            ui.add_space(6.0);
            ui.label(
                RichText::new(notice)
                    .font(theme::font(theme::TEXT_META))
                    .color(p.success_text),
            );
        }
    });

    appearance_section(ui, p, "Brightness", true, |ui| {
        let mut brightness = app.settings.appearance.brightness;
        let response = brightness_control(ui, &mut brightness, p);
        if response.changed() {
            app.settings.appearance.brightness = brightness;
            app.apply_theme(ui.ctx());
        }
        if response.drag_stopped() || response.clicked() {
            app.settings.appearance.brightness = brightness;
            app.settings.save();
        }
        ui.add_space(4.0);
        muted(ui, p, "0 = dark theme, 100 = light theme");
    });

    let languages = appearance_options(&[("en", "English"), ("pt-BR", "Português (Brasil)")]);
    let time_formats =
        appearance_options(&[("auto", "Auto"), ("12h", "12-hour"), ("24h", "24-hour")]);
    let week_starts =
        appearance_options(&[("auto", "Auto"), ("sunday", "Sunday"), ("monday", "Monday")]);
    let mut language = app.settings.appearance.language.clone();
    let mut time_format = app.settings.appearance.time_format.clone();
    let mut week_start = app.settings.appearance.week_start.clone();
    appearance_section(ui, p, "Localization", true, |ui| {
        appearance_columns(
            ui,
            |ui| {
                appearance_field(ui, p, "Language", |ui| {
                    appearance_select(ui, &mut language, &languages, "English", false, p);
                });
            },
            |ui| {
                appearance_field(ui, p, "Time format", |ui| {
                    appearance_select(ui, &mut time_format, &time_formats, "Auto", false, p);
                });
                appearance_field(ui, p, "Week starts on", |ui| {
                    appearance_select(ui, &mut week_start, &week_starts, "Auto", false, p);
                });
            },
        );
        let mut changed = false;
        if language != app.settings.appearance.language {
            app.settings.appearance.language = language;
            changed = true;
        }
        if time_format != app.settings.appearance.time_format {
            app.settings.appearance.time_format = time_format;
            changed = true;
        }
        if week_start != app.settings.appearance.week_start {
            app.settings.appearance.week_start = week_start;
            changed = true;
        }
        if changed {
            app.settings.save();
        }
    });

    let ui_fonts = appearance_options(&UI_FONTS);
    let code_fonts = appearance_options(&CODE_FONTS);
    let weight_labels: Vec<&str> = UI_WEIGHTS.iter().map(|(_, label)| *label).collect();
    let appearance_settings = &app.settings.appearance;
    let mut ui_font = appearance_settings.ui_font.clone();
    let mut code_font = appearance_settings.code_font.clone();
    let mut ui_scale = appearance_settings.ui_scale;
    let mut code_size = appearance_settings.code_size;
    let mut terminal_size = appearance_settings.terminal_size;
    let mut chat_scale = appearance_settings.chat_scale;
    let mut spacing_scale = appearance_settings.spacing_scale;
    let mut weight = UI_WEIGHTS
        .iter()
        .position(|(id, _)| *id == appearance_settings.weight())
        .unwrap_or(0);
    let mut animated = appearance_settings.animated;
    appearance_section(ui, p, "Density and typography", true, |ui| {
        let mut density = if app.settings.compact_density {
            1usize
        } else {
            0
        };
        appearance_inline_row(ui, p, "UI density", 236.0, |ui| {
            if widgets::segmented(ui, &["Default", "Compact"], &mut density, p) {
                app.settings.compact_density = density == 1;
                set(
                    ui.ctx(),
                    Id::unique("settings.density.compact"),
                    app.settings.compact_density,
                );
                app.settings.save();
            }
        });
        ui.add_space(6.0);
        let mut reduced_motion = app.settings.reduce_motion;
        appearance_inline_row(ui, p, "Reduced motion", 20.0, |ui| {
            if widgets::checkbox(ui, &mut reduced_motion, p).clicked() {
                app.settings.reduce_motion = reduced_motion;
                animated = !reduced_motion;
                motion::set_reduced_motion(reduced_motion);
                app.settings.save();
            }
        });
        ui.add_space(6.0);
        muted(
            ui,
            p,
            "Compact density uses 28px list rows; reduced motion stops transitions.",
        );
        ui.add_space(16.0);
        appearance_columns(
            ui,
            |ui| {
                appearance_field(ui, p, "Interface font", |ui| {
                    appearance_select(ui, &mut ui_font, &ui_fonts, "Inter", false, p);
                });
                appearance_field(ui, p, "Interface base size", |ui| {
                    let percent = ui_scale * 100.0;
                    if let Some(next) = percent_stepper(
                        ui,
                        p,
                        percent,
                        UI_SCALE_MIN * 100.0,
                        UI_SCALE_MAX * 100.0,
                        5.0,
                        100.0,
                    ) {
                        ui_scale = next / 100.0;
                    }
                });
                appearance_field(ui, p, "Terminal base size", |ui| {
                    if let Some(next) = unit_stepper(
                        ui,
                        p,
                        terminal_size,
                        TERMINAL_SIZE_MIN,
                        TERMINAL_SIZE_MAX,
                        1.0,
                        "px",
                        DEFAULT_TERMINAL_SIZE,
                    ) {
                        terminal_size = next;
                    }
                });
                appearance_field(ui, p, "Chat text size", |ui| {
                    let percent = chat_scale * 100.0;
                    if let Some(next) = percent_stepper(
                        ui,
                        p,
                        percent,
                        crate::theme_store::CHAT_SCALE_MIN * 100.0,
                        crate::theme_store::CHAT_SCALE_MAX * 100.0,
                        5.0,
                        100.0,
                    ) {
                        chat_scale = next / 100.0;
                    }
                });
                appearance_field(ui, p, "Spacing density", |ui| {
                    let percent = spacing_scale * 100.0;
                    if let Some(next) = percent_stepper(
                        ui,
                        p,
                        percent,
                        SPACING_SCALE_MIN * 100.0,
                        SPACING_SCALE_MAX * 100.0,
                        5.0,
                        100.0,
                    ) {
                        spacing_scale = next / 100.0;
                    }
                });
            },
            |ui| {
                appearance_field(ui, p, "Code font", |ui| {
                    appearance_select(ui, &mut code_font, &code_fonts, "JetBrains Mono", false, p);
                });
                appearance_field(ui, p, "UI font weight", |ui| {
                    let width = ui.available_width();
                    widgets::segmented_fixed(
                        ui,
                        &weight_labels,
                        &mut weight,
                        widgets::SEGMENT_HEIGHT,
                        width,
                        p,
                    );
                });
                appearance_field(ui, p, "Editor base size", |ui| {
                    if let Some(next) = unit_stepper(
                        ui,
                        p,
                        code_size,
                        CODE_SIZE_MIN,
                        CODE_SIZE_MAX,
                        1.0,
                        "px",
                        DEFAULT_CODE_SIZE,
                    ) {
                        code_size = next;
                    }
                });
            },
        );
        ui.add_space(6.0);
        muted(
            ui,
            p,
            "Interface scale and spacing apply across the app; code sizes follow code and terminals.",
        );
        ui.add_space(10.0);
        appearance_inline_row(ui, p, "Animated activity indicators", 14.0, |ui| {
            widgets::checkbox(ui, &mut animated, p);
        });
        ui.add_space(4.0);
        muted(
            ui,
            p,
            "Show moving activity markers while a response is streaming.",
        );
    });

    let mut changed = false;
    if ui_font != app.settings.appearance.ui_font {
        app.settings.appearance.ui_font = ui_font;
        changed = true;
    }
    if code_font != app.settings.appearance.code_font {
        app.settings.appearance.code_font = code_font;
        changed = true;
    }
    if (ui_scale - app.settings.appearance.ui_scale).abs() > 0.0001 {
        app.settings.appearance.ui_scale = ui_scale;
        app.settings.ui_scale = ui_scale;
        changed = true;
    }
    let weight_id = UI_WEIGHTS[weight.min(UI_WEIGHTS.len() - 1)].0;
    if weight_id != app.settings.appearance.ui_weight {
        app.settings.appearance.ui_weight = weight_id.to_string();
        changed = true;
    }
    if (code_size - app.settings.appearance.code_size).abs() > 0.0001 {
        app.settings.appearance.code_size = code_size;
        changed = true;
    }
    if (terminal_size - app.settings.appearance.terminal_size).abs() > 0.0001 {
        app.settings.appearance.terminal_size = terminal_size;
        changed = true;
    }
    if (chat_scale - app.settings.appearance.chat_scale).abs() > 0.0001 {
        app.settings.appearance.chat_scale = chat_scale;
        changed = true;
    }
    if (spacing_scale - app.settings.appearance.spacing_scale).abs() > 0.0001 {
        app.settings.appearance.spacing_scale = spacing_scale;
        changed = true;
    }
    if animated != app.settings.appearance.animated {
        app.settings.appearance.animated = animated;
        app.settings.reduce_motion = !animated;
        motion::set_reduced_motion(!animated);
        changed = true;
    }
    if changed {
        commit_appearance(app, ui.ctx());
    }
}

fn provider_cards(
    ui: &mut Ui,
    app: &RustChamber,
    providers: &[&Provider],
    p: &Palette,
) -> (Option<String>, Option<String>) {
    let width = ui.available_width();
    let pane = pane_width(ui);
    let columns = if pane >= CARD_COLUMNS_WIDE {
        3
    } else if pane >= CARD_COLUMNS_MEDIUM {
        2
    } else {
        1
    };
    let card_width = ((width - CARD_GAP * (columns - 1) as f32) / columns as f32).max(0.0);
    let mut opened = None;
    let mut hidden = None;
    for chunk in providers.chunks(columns) {
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = CARD_GAP;
            for provider in chunk {
                let models = app
                    .model
                    .models
                    .iter()
                    .filter(|model| model.provider_id == provider.id)
                    .count();
                let response = provider_card(ui, provider, models, card_width, p);
                if response.clicked() {
                    opened = Some(provider.id.clone());
                }
                let id = provider.id.clone();
                response.context_menu(|ui| {
                    ui.set_min_width(196.0);
                    if widgets::menu_item(ui, "Remove from RustChamber", Some(Icon::Trash), None, p)
                        .clicked()
                    {
                        hidden = Some(id.clone());
                        ui.close();
                    }
                });
            }
        });
        ui.add_space(CARD_GAP);
    }
    (opened, hidden)
}

fn provider_card(
    ui: &mut Ui,
    provider: &Provider,
    models: usize,
    width: f32,
    p: &Palette,
) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(width, CARD_MIN_HEIGHT), Sense::click());
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    ui.painter().rect_filled(
        rect,
        CornerRadius::same(theme::radius::XL),
        if response.hovered() {
            p.tile_hover()
        } else {
            p.tile_tone()
        },
    );
    let icon_rect = Rect::from_min_size(
        Pos2::new(rect.left() + CARD_PADDING, rect.top() + CARD_PADDING),
        Vec2::splat(40.0),
    );
    ui.painter()
        .rect_filled(icon_rect, CornerRadius::same(10), p.tile_inset());
    if let Some(icon) = icons::provider_icon(&provider.id) {
        icons::paint(
            ui,
            icon,
            Rect::from_center_size(icon_rect.center(), Vec2::splat(22.0)),
            p.fg_muted,
        );
    } else {
        let initial = provider_initial(provider);
        ui.painter().text(
            icon_rect.center(),
            Align2::CENTER_CENTER,
            initial,
            theme::font_semibold(16.0),
            p.fg_muted,
        );
    }
    let title_rect = Rect::from_min_max(
        Pos2::new(rect.left() + CARD_PADDING, rect.top() + CARD_PADDING + 52.0),
        Pos2::new(
            rect.right() - CARD_PADDING,
            rect.top() + CARD_PADDING + 72.0,
        ),
    );
    let card_title = fit_text(
        ui,
        provider_name(provider),
        &theme::font_semibold(theme::TEXT_UI_HEADER),
        title_rect.width(),
    );
    ui.painter().with_clip_rect(title_rect).text(
        title_rect.left_center(),
        Align2::LEFT_CENTER,
        card_title,
        theme::font_semibold(theme::TEXT_UI_HEADER),
        p.fg,
    );
    let icon_left = rect.left() + CARD_PADDING;
    let footer_y = rect.bottom() - CARD_PADDING - 7.0;
    icons::paint(
        ui,
        Icon::Layers,
        Rect::from_center_size(Pos2::new(icon_left + 7.0, footer_y), Vec2::splat(14.0)),
        p.fg_muted,
    );
    ui.painter().text(
        Pos2::new(icon_left + 18.0, footer_y),
        Align2::LEFT_CENTER,
        models.to_string(),
        theme::font_mono(theme::TEXT_MICRO),
        p.fg_muted,
    );
    if response.hovered() {
        icons::paint(
            ui,
            Icon::ChevronRight,
            Rect::from_center_size(
                Pos2::new(rect.right() - CARD_PADDING - 8.0, footer_y),
                Vec2::splat(16.0),
            ),
            p.alpha(p.fg, 178),
        );
    }
    if models == 0 {
        let galley = ui.painter().layout_no_wrap(
            "No models".to_string(),
            theme::font_medium(10.0),
            p.warning_text,
        );
        let size = Vec2::new(galley.size().x + 12.0, 16.0);
        let pill = Rect::from_min_size(
            Pos2::new(
                rect.right() - CARD_PADDING - size.x,
                rect.top() + CARD_PADDING,
            ),
            size,
        );
        ui.painter().rect_filled(
            pill,
            CornerRadius::same(theme::radius::PILL),
            p.tint(p.warning_text, 0.15),
        );
        ui.painter().galley(
            Pos2::new(pill.left() + 6.0, pill.center().y - galley.size().y / 2.0),
            galley,
            p.warning_text,
        );
    }
    response
}

fn providers(ui: &mut Ui, app: &mut RustChamber, p: &Palette) {
    let hidden = app.settings.hidden_providers.clone();
    let mut rows = app.model.providers.clone();
    if rows.is_empty() {
        for model in &app.model.models {
            if !rows.iter().any(|provider| provider.id == model.provider_id) {
                rows.push(Provider {
                    id: model.provider_id.clone(),
                    name: model.provider_id.clone(),
                    activation: None,
                    package: None,
                    integration_id: None,
                });
            }
        }
    }
    rows.retain(|provider| {
        !hidden
            .iter()
            .any(|id| id.eq_ignore_ascii_case(&provider.id))
    });
    rows.sort_by(|a, b| {
        provider_name(a)
            .to_lowercase()
            .cmp(&provider_name(b).to_lowercase())
    });
    let selection_id = Id::unique("settings.providers.selected");
    let mut selected: String = get(ui.ctx(), selection_id);
    if !selected.is_empty() && !rows.iter().any(|provider| provider.id == selected) {
        selected.clear();
        set(ui.ctx(), selection_id, selected.clone());
    }
    if !selected.is_empty() {
        if let Some(provider) = rows.iter().find(|provider| provider.id == selected) {
            match provider_detail(ui, app, provider, p) {
                ProviderAction::Back => {
                    selected.clear();
                    set(ui.ctx(), selection_id, selected.clone());
                    set(
                        ui.ctx(),
                        Id::unique(("settings.search", "provider.models")),
                        String::new(),
                    );
                }
                ProviderAction::Hide => {
                    hide_provider(app, &provider.id);
                    selected.clear();
                    set(ui.ctx(), selection_id, selected.clone());
                    set(
                        ui.ctx(),
                        Id::unique(("settings.search", "provider.models")),
                        String::new(),
                    );
                }
                ProviderAction::None => {}
            }
            return;
        }
        selected.clear();
        set(ui.ctx(), selection_id, selected.clone());
    }
    page_header(
        ui,
        p,
        "Providers",
        "Model providers OpenCode can use. Open one to browse its models, or right-click to remove it from RustChamber.",
    );
    show_housekeeping_model(ui, app, p);
    if rows.is_empty() {
        muted(ui, p, "No providers reported yet.");
        show_hidden_providers(ui, app, p);
        return;
    }
    let query = search_state(ui, "providers", "Search providers", p);
    let needle = query.trim().to_lowercase();
    let filtered: Vec<&Provider> = rows
        .iter()
        .filter(|provider| matches_query(&needle, &[provider_name(provider), &provider.id]))
        .collect();
    if filtered.is_empty() {
        ui.add_space(16.0);
        muted(ui, p, &format!("No providers match “{}”.", query.trim()));
        show_hidden_providers(ui, app, p);
        return;
    }
    ui.add_space(16.0);
    let (opened, hide) = provider_cards(ui, app, &filtered, p);
    if let Some(id) = hide {
        hide_provider(app, &id);
        set(ui.ctx(), selection_id, String::new());
        set(
            ui.ctx(),
            Id::unique(("settings.search", "provider.models")),
            String::new(),
        );
    }
    if let Some(opened) = opened {
        set(ui.ctx(), selection_id, opened);
        set(
            ui.ctx(),
            Id::unique(("settings.search", "provider.models")),
            String::new(),
        );
    }
    show_hidden_providers(ui, app, p);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProviderAction {
    None,
    Back,
    Hide,
}

fn hide_provider(app: &mut RustChamber, id: &str) {
    if !app
        .settings
        .hidden_providers
        .iter()
        .any(|hidden| hidden.eq_ignore_ascii_case(id))
    {
        app.settings.hidden_providers.push(id.to_string());
        app.settings.save();
    }
}

/// Picks the small model used for housekeeping calls such as walkthrough
/// generation when no model is picked explicitly.
fn show_housekeeping_model(ui: &mut Ui, app: &mut RustChamber, p: &Palette) {
    let options = rchamber_app::walkthrough::enabled_model_options(
        &app.model.models,
        &app.settings.hidden_providers,
    );
    ui.add_space(12.0);
    widgets::section_label(ui, "Housekeeping model", p);
    ui.add_space(4.0);
    muted(
        ui,
        p,
        "Used for walkthroughs when no model is picked there. Falls back to the active session model, then the first enabled model.",
    );
    ui.add_space(6.0);
    let current = app
        .settings
        .housekeeping_model
        .as_ref()
        .map(|model| model.key())
        .unwrap_or_default();
    let mut selected = current.clone();
    let mut rows: Vec<(String, String)> = vec![(
        String::new(),
        "Automatic (active session model)".to_string(),
    )];
    for (reference, label) in &options {
        rows.push((reference.key(), label.clone()));
    }
    // A stored model that is no longer enabled stays visible so the user can
    // see why it is being skipped instead of the picker silently resetting.
    if !selected.is_empty() && !rows.iter().any(|(key, _)| key == &selected) {
        rows.push((selected.clone(), format!("{selected} (unavailable)")));
    }
    if widgets::select(
        ui,
        &mut selected,
        &rows,
        "Automatic (active session model)",
        p,
    ) && selected != current
    {
        app.settings.housekeeping_model = options
            .iter()
            .find(|(reference, _)| reference.key() == selected)
            .map(|(reference, _)| reference.clone());
        app.settings.save();
    }
    ui.add_space(8.0);
}

fn show_hidden_providers(ui: &mut Ui, app: &mut RustChamber, p: &Palette) {
    let count = app.settings.hidden_providers.len();
    if count == 0 {
        return;
    }
    ui.add_space(12.0);
    let label = if count == 1 {
        "Show 1 hidden provider".to_string()
    } else {
        format!("Show {count} hidden providers")
    };
    if widgets::link_button(ui, &label, None, p).clicked() {
        app.settings.hidden_providers.clear();
        app.settings.save();
    }
}

fn provider_detail(
    ui: &mut Ui,
    app: &RustChamber,
    provider: &Provider,
    p: &Palette,
) -> ProviderAction {
    let mut back = false;
    let mut hide = false;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        if widgets::icon_button_hit(ui, Icon::ChevronLeft, 14.0, 28.0, p.fg_muted)
            .on_hover_text("All providers")
            .clicked()
        {
            back = true;
        }
        let (mark_rect, _) = ui.allocate_exact_size(Vec2::splat(20.0), Sense::hover());
        if let Some(icon) = icons::provider_icon(&provider.id) {
            icons::paint(
                ui,
                icon,
                Rect::from_center_size(mark_rect.center(), Vec2::splat(16.0)),
                p.fg_muted,
            );
        } else {
            ui.painter().text(
                mark_rect.center(),
                Align2::CENTER_CENTER,
                provider_initial(provider),
                theme::font_semibold(12.0),
                p.fg_muted,
            );
        }
        ui.label(
            RichText::new(provider_name(provider))
                .font(theme::font_semibold(theme::TEXT_PAGE_TITLE))
                .color(p.fg_muted),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if widgets::ghost_button(ui, "Remove from RustChamber", Some(Icon::Trash), p).clicked()
            {
                hide = true;
            }
        });
    });
    ui.add_space(4.0);
    description_text(ui, p, &provider.id, theme::font_mono(theme::TEXT_META));
    ui.add_space(PAGE_HEADER_GAP);
    let models: Vec<&Model> = app
        .model
        .models
        .iter()
        .filter(|model| model.provider_id == provider.id)
        .collect();
    section(ui, p, "Details", "", None, false, |ui| {
        value_row(ui, p, "Provider ID", &provider.id);
        if let Some(activation) = &provider.activation {
            value_row(ui, p, "Activation", activation);
        }
        if let Some(package) = &provider.package {
            value_row(ui, p, "Package", package);
        }
        if let Some(integration) = &provider.integration_id {
            value_row(ui, p, "Integration", integration);
        }
        value_row(ui, p, "Models", &models.len().to_string());
    });
    let suffix = format!("({})", models.len());
    section(ui, p, "Models", "", Some(&suffix), true, |ui| {
        if models.is_empty() {
            muted(ui, p, "OpenCode lists no models for this provider.");
            return;
        }
        let query = search_state(ui, "provider.models", "Filter models", p);
        ui.add_space(8.0);
        let needle = query.trim().to_lowercase();
        let filtered: Vec<&&Model> = models
            .iter()
            .filter(|model| {
                matches_query(
                    &needle,
                    &[
                        model.display_name(),
                        &model.id,
                        &model.model_id,
                        model.status.as_deref().unwrap_or(""),
                    ],
                )
            })
            .collect();
        if filtered.is_empty() {
            muted(ui, p, "No models match this filter.");
            return;
        }
        for (index, model) in filtered.iter().enumerate() {
            if index > 0 {
                let rect = ui.available_rect_before_wrap();
                ui.painter().hline(
                    rect.left()..=rect.right(),
                    rect.top(),
                    Stroke::new(theme::HAIRLINE, p.edge_muted()),
                );
            }
            model_row(ui, model, p);
        }
    });
    if hide {
        ProviderAction::Hide
    } else if back {
        ProviderAction::Back
    } else {
        ProviderAction::None
    }
}

fn model_row(ui: &mut Ui, model: &Model, p: &Palette) {
    let (rect, _) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), LIST_ROW_HEIGHT),
        Sense::hover(),
    );
    let clip = Rect::from_min_max(rect.min, Pos2::new(rect.right() - 200.0, rect.bottom()));
    let name = fit_text(
        ui,
        model.display_name(),
        &theme::font_medium(theme::TEXT_META),
        clip.width(),
    );
    ui.painter().with_clip_rect(clip).text(
        Pos2::new(rect.left(), rect.center().y),
        Align2::LEFT_CENTER,
        name,
        theme::font_medium(theme::TEXT_META),
        p.fg,
    );
    let mut summary: Vec<String> = Vec::new();
    if let Some(limit) = &model.limit {
        if limit.context > 0 {
            summary.push(format!("{} context", compact_number(limit.context as f64)));
        }
        if limit.output > 0 {
            summary.push(format!("{} output", compact_number(limit.output as f64)));
        }
    }
    if summary.is_empty() {
        return;
    }
    let text = summary.join(" · ");
    let galley = ui
        .painter()
        .layout_no_wrap(text, theme::font(theme::TEXT_MICRO), p.fg_muted);
    let size = Vec2::new(galley.size().x + 12.0, 18.0);
    let chip = Rect::from_min_size(
        Pos2::new(rect.right() - size.x, rect.center().y - size.y / 2.0),
        size,
    );
    ui.painter().rect_filled(
        chip,
        CornerRadius::same(theme::radius::XS),
        p.alpha(p.fg, 10),
    );
    ui.painter().galley(
        Pos2::new(chip.left() + 6.0, chip.center().y - galley.size().y / 2.0),
        galley,
        p.fg_muted,
    );
}

fn agents(ui: &mut Ui, app: &RustChamber, p: &Palette) {
    page_header(ui, p, "Agents", "Agents exposed by the connected server.");
    total_row(ui, p, &format!("Total {}", app.model.agents.len()));
    ui.add_space(12.0);
    let query = search_state(ui, "agents", "Search", p);
    ui.add_space(8.0);
    if app.model.agents.is_empty() {
        muted(ui, p, "No agents configured");
        return;
    }
    let needle = query.trim().to_lowercase();
    let filtered: Vec<&Agent> = app
        .model
        .agents
        .iter()
        .filter(|agent| {
            matches_query(
                &needle,
                &[
                    &agent.id,
                    &agent.name,
                    agent.description.as_deref().unwrap_or(""),
                    &agent.mode,
                ],
            )
        })
        .collect();
    if filtered.is_empty() {
        muted(ui, p, &format!("Nothing matches “{}”.", query.trim()));
        return;
    }
    for agent in filtered {
        let mode = if agent.mode.trim().is_empty() {
            "default"
        } else {
            agent.mode.as_str()
        };
        list_row(
            ui,
            p,
            if agent.name.trim().is_empty() {
                &agent.id
            } else {
                &agent.name
            },
            Some(mode),
            agent.description.as_deref(),
            false,
        );
        ui.add_space(2.0);
    }
}

fn skill_badge(skill: &Skill) -> &'static str {
    let path = skill.path.as_deref().unwrap_or("");
    if path.contains(".claude") || path.contains("claude") {
        "claude"
    } else if path.contains(".agents") || path.contains("/agents/") {
        "agents"
    } else {
        "opencode"
    }
}

fn skills(ui: &mut Ui, app: &RustChamber, p: &Palette) {
    page_header(ui, p, "Skills", "Skills reported by the connected server.");
    total_row(ui, p, &format!("Total {}", app.model.skills.len()));
    ui.add_space(12.0);
    let query = search_state(ui, "skills", "Search", p);
    ui.add_space(8.0);
    if app.model.skills.is_empty() {
        muted(ui, p, "No skills configured");
        return;
    }
    let needle = query.trim().to_lowercase();
    let filtered: Vec<&Skill> = app
        .model
        .skills
        .iter()
        .filter(|skill| {
            matches_query(
                &needle,
                &[
                    &skill.id,
                    &skill.name,
                    skill.description.as_deref().unwrap_or(""),
                    skill.path.as_deref().unwrap_or(""),
                ],
            )
        })
        .collect();
    if filtered.is_empty() {
        muted(ui, p, &format!("Nothing matches “{}”.", query.trim()));
        return;
    }
    for skill in filtered {
        list_row(
            ui,
            p,
            if skill.name.trim().is_empty() {
                &skill.id
            } else {
                &skill.name
            },
            Some(skill_badge(skill)),
            skill.description.as_deref(),
            false,
        );
        ui.add_space(2.0);
    }
}

fn commands(ui: &mut Ui, app: &RustChamber, p: &Palette) {
    page_header(
        ui,
        p,
        "Commands",
        "Slash commands exposed by the connected server.",
    );
    total_row(ui, p, &format!("Total {}", app.model.commands.len()));
    ui.add_space(12.0);
    let query = search_state(ui, "commands", "Search", p);
    ui.add_space(8.0);
    if app.model.commands.is_empty() {
        muted(ui, p, "No commands configured");
        return;
    }
    let needle = query.trim().to_lowercase();
    let filtered: Vec<&Command> = app
        .model
        .commands
        .iter()
        .filter(|command| {
            matches_query(
                &needle,
                &[
                    &command.name,
                    command.description.as_deref().unwrap_or(""),
                    command.source.as_deref().unwrap_or(""),
                ],
            )
        })
        .collect();
    if filtered.is_empty() {
        muted(ui, p, &format!("Nothing matches “{}”.", query.trim()));
        return;
    }
    for command in filtered {
        list_row(
            ui,
            p,
            &format!("/{}", command.name),
            command.source.as_deref(),
            command.description.as_deref(),
            false,
        );
        ui.add_space(2.0);
    }
}

fn same_path(a: &str, b: &str) -> bool {
    trim_trailing_separators(a) == trim_trailing_separators(b)
}

fn trim_trailing_separators(path: &str) -> &str {
    let separators: &[char] = if cfg!(windows) { &['/', '\\'] } else { &['/'] };
    let trimmed = path.trim_end_matches(separators);
    if trimmed.is_empty() { path } else { trimmed }
}

fn home_relative(path: &std::path::Path) -> String {
    let Some(home) = directories::BaseDirs::new().map(|base| base.home_dir().to_path_buf()) else {
        return path.display().to_string();
    };
    crate::add_project::home_shorthand(path, &home, cfg!(windows))
        .unwrap_or_else(|| path.display().to_string())
}

fn projects(ui: &mut Ui, app: &mut RustChamber, p: &Palette) {
    page_header(ui, p, "Projects", "Folders open in this window.");
    let path = app.workspace_directory();
    let mut change = false;
    section(ui, p, "Folder", "", None, false, |ui| {
        field_row(ui, p, "Path", Some(&path), |ui| {
            if widgets::outline_button(ui, "Change folder…", Some(Icon::Folder), p).clicked() {
                change = true;
            }
        });
    });
    if change && let Some(folder) = rfd::FileDialog::new().pick_folder() {
        app.set_workspace(folder.to_string_lossy().to_string());
    }
    let projects = app.model.projects.clone();
    let mut switch: Option<String> = None;
    section(
        ui,
        p,
        "Projects",
        &format!("Total {}", projects.len()),
        None,
        true,
        |ui| {
            if projects.is_empty() {
                muted(ui, p, "No projects yet.");
                return;
            }
            for project in &projects {
                let active = same_path(&project.canonical, &path);
                let badge = if active { Some("active") } else { None };
                let response = list_row(
                    ui,
                    p,
                    &project.display_name(),
                    badge,
                    Some(&project.canonical),
                    active,
                );
                if response.hovered() && !active {
                    ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                }
                if response.clicked() && !active {
                    switch = Some(project.canonical.clone());
                }
                ui.add_space(2.0);
            }
        },
    );
    if let Some(directory) = switch {
        app.set_workspace(directory);
    }

    // Worktrees and parallel-run housekeeping settings.
    let mut root_text = app.settings.worktree_root.clone().unwrap_or_default();
    let mut root_changed = false;
    section(ui, p, "Worktrees", "Local Git only", None, false, |ui| {
        if !crate::worktrees::is_local(app) {
            muted(
                ui,
                p,
                "Worktrees are only available for local repositories on this computer. Remote and SSH workspaces cannot create worktrees.",
            );
            return;
        }
        field_row(
            ui,
            p,
            "Worktree root",
            Some(
                "Where new worktrees are created. Leave empty for the sibling <repo>-worktrees folder.",
            ),
            |ui| {
                if widgets::text_field(
                    ui,
                    &mut root_text,
                    "Default: sibling <repo>-worktrees folder",
                    p,
                    Id::unique("settings-worktree-root"),
                )
                .changed()
                {
                    root_changed = true;
                }
            },
        );
    });
    if root_changed {
        let trimmed = root_text.trim();
        app.settings.worktree_root = if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        };
        app.settings.save();
    }

    // Per-project setup and teardown commands.
    if crate::worktrees::is_local(app) {
        let mut save_project: Option<String> = None;
        let project_ids: Vec<(String, String)> = app
            .model
            .workspace_projects()
            .into_iter()
            .map(|project| (project.id.clone(), project.display_name().to_string()))
            .collect();
        let mut reset_project: Option<String> = None;
        section(
            ui,
            p,
            "Worktree setup & teardown commands",
            "One command per line",
            None,
            true,
            |ui| {
                if project_ids.is_empty() {
                    muted(ui, p, "No projects yet.");
                    return;
                }
                for (id, name) in &project_ids {
                    let stored = app.model.workspace_store.project_commands(id);
                    let entry = app
                        .ui
                        .worktrees
                        .settings_commands
                        .entry(id.clone())
                        .or_insert_with(|| {
                            (
                                rchamber_app::worktree::command_lines_text(&stored.setup),
                                rchamber_app::worktree::command_lines_text(&stored.teardown),
                            )
                        });
                    ui.label(
                        RichText::new(name)
                            .font(theme::font_semibold(theme::TEXT_UI_LABEL))
                            .color(p.fg),
                    );
                    muted(
                        ui,
                        p,
                        "Setup runs in a visible terminal tab when a worktree is created; teardown runs after it is archived. Secret-looking flags are redacted in the audit log.",
                    );
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            muted(ui, p, "Setup");
                            widgets::textarea_ex(
                                ui,
                                &mut entry.0,
                                "e.g. npm install",
                                true,
                                p,
                                Id::unique(("settings-worktree-setup", id.as_str())),
                            );
                        });
                        ui.vertical(|ui| {
                            muted(ui, p, "Teardown");
                            widgets::textarea_ex(
                                ui,
                                &mut entry.1,
                                "e.g. docker compose down",
                                true,
                                p,
                                Id::unique(("settings-worktree-teardown", id.as_str())),
                            );
                        });
                    });
                    ui.horizontal(|ui| {
                        if widgets::primary_button(ui, "Save commands", None, p).clicked() {
                            save_project = Some(id.clone());
                        }
                        if widgets::ghost_button(ui, "Reset", None, p).clicked() {
                            reset_project = Some(id.clone());
                        }
                    });
                    ui.add_space(8.0);
                }
            },
        );
        if let Some(id) = save_project
            && let Some((setup, teardown)) = app.ui.worktrees.settings_commands.get(&id).cloned()
        {
            app.model.workspace_store.set_project_commands(
                &id,
                rchamber_app::ProjectCommands {
                    setup: rchamber_app::worktree::parse_command_lines(&setup),
                    teardown: rchamber_app::worktree::parse_command_lines(&teardown),
                },
            );
            app.model.workspace_store.save();
            app.model
                .toast(ToastKind::Success, "Worktree commands saved");
        }
        if let Some(id) = reset_project {
            let stored = app.model.workspace_store.project_commands(&id);
            app.ui.worktrees.settings_commands.insert(
                id,
                (
                    rchamber_app::worktree::command_lines_text(&stored.setup),
                    rchamber_app::worktree::command_lines_text(&stored.teardown),
                ),
            );
        }
    }
}

fn value_row(ui: &mut Ui, p: &Palette, label: &str, value: &str) {
    field_row(ui, p, label, None, |ui| {
        ui.add(
            egui::Label::new(
                RichText::new(value)
                    .font(theme::font_mono(theme::TEXT_META))
                    .color(p.fg_muted),
            )
            .truncate(),
        );
    });
}

const QUICK_LINKS: [(Section, &str, &str, Icon); 4] = [
    (
        Section::Providers,
        "Models & providers",
        "Browse providers and the models the connected server exposes.",
        Icon::Spark,
    ),
    (
        Section::Editor,
        "Editor & search",
        "Formatting, file tree actions, and the local message index.",
        Icon::Pencil,
    ),
    (
        Section::Appearance,
        "Appearance",
        "Theme, type, spacing, and motion.",
        Icon::Sun,
    ),
    (
        Section::Desktop,
        "Desktop & notifications",
        "Tray, summon shortcut, notification events and templates.",
        Icon::MessageSquare,
    ),
];

fn quick_link_card(
    ui: &mut Ui,
    p: &Palette,
    width: f32,
    title: &str,
    detail: &str,
    icon: Icon,
) -> bool {
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 76.0), Sense::click());
    crate::widgets::pointer(ui, &response);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, title));
    let hovered = response.hovered() || response.has_focus();
    let fill = if hovered { p.hover } else { p.card };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(theme::radius::XL), fill);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(theme::radius::XL),
        Stroke::new(
            theme::HAIRLINE,
            if hovered { p.border_hover } else { p.border },
        ),
        egui::StrokeKind::Inside,
    );
    let icon_rect = Rect::from_center_size(
        Pos2::new(rect.left() + 28.0, rect.top() + 28.0),
        Vec2::splat(30.0),
    );
    ui.painter()
        .rect_filled(icon_rect, CornerRadius::same(theme::radius::MD), p.bg_soft);
    icons::paint(
        ui,
        icon,
        icon_rect.shrink(8.0),
        if hovered { p.fg } else { p.fg_muted },
    );
    let text_left = rect.left() + 52.0;
    let text_width = (rect.right() - 12.0 - text_left).max(40.0);
    let title_galley = ui.painter().layout(
        title.to_string(),
        theme::font_semibold(theme::TEXT_UI_LABEL),
        p.fg,
        text_width,
    );
    let title_height = title_galley.size().y;
    ui.painter()
        .galley(Pos2::new(text_left, rect.top() + 12.0), title_galley, p.fg);
    let detail_galley = ui.painter().layout(
        detail.to_string(),
        theme::font(theme::TEXT_META),
        p.fg_muted,
        text_width,
    );
    let detail_painter = ui.painter().with_clip_rect(Rect::from_min_max(
        Pos2::new(text_left, rect.top() + 12.0 + title_height + 3.0),
        Pos2::new(rect.right() - 8.0, rect.bottom() - 6.0),
    ));
    detail_painter.galley(
        Pos2::new(text_left, rect.top() + 12.0 + title_height + 3.0),
        detail_galley,
        p.fg_muted,
    );
    if response.has_focus() {
        widgets::focus_ring(ui, rect.shrink(1.0), theme::radius::XL, p);
    }
    response.clicked()
        || (response.has_focus() && ui.input(|input| input.key_pressed(egui::Key::Enter)))
}

fn quick_links(ui: &mut Ui, p: &Palette) {
    let width = ui.available_width();
    let columns = if width >= 520.0 { 2 } else { 1 };
    ui.label(
        RichText::new("Quick links")
            .font(theme::font_semibold(theme::TEXT_UI_LABEL))
            .color(p.fg),
    );
    ui.add_space(8.0);
    for row in QUICK_LINKS.chunks(columns) {
        let card_width = ((width - CARD_GAP * (row.len().saturating_sub(1)) as f32)
            / row.len() as f32)
            .max(120.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = CARD_GAP;
            for (section, title, detail, icon) in row {
                if quick_link_card(ui, p, card_width, title, detail, *icon) {
                    set(ui.ctx(), Id::unique("settings.section"), *section);
                    ui.ctx().request_repaint();
                }
            }
        });
        ui.add_space(CARD_GAP);
    }
    ui.add_space(12.0);
}

fn general(ui: &mut Ui, app: &mut RustChamber, p: &Palette) {
    let mut dialog: Option<ConnectionKind> = None;
    let policy_network = app.policy.network_allowed();
    let policy_ssh = app.policy.ssh_allowed();
    ui.horizontal_top(|ui| {
        ui.vertical(|ui| {
            ui.label(
                RichText::new("General & OpenCode Server")
                    .font(theme::font_semibold(theme::TEXT_PAGE_TITLE))
                    .color(p.fg),
            );
            ui.add_space(4.0);
            description_text(
                ui,
                p,
                "Managed OpenCode server, saved endpoints, and remote SSH hosts.",
                theme::font(theme::TEXT_META),
            );
            if app.policy.is_present() {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    let badge = match &app.policy.organization {
                        Some(organization) if app.policy.is_valid() => {
                            format!("Managed by {organization}")
                        }
                        _ => "Managed policy active".to_string(),
                    };
                    widgets::tag_chip(ui, &badge, p);
                });
            }
        });
        ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
            if let Some(kind) = add_server_button(ui, p, policy_network, policy_ssh) {
                dialog = Some(kind);
            }
        });
    });
    ui.add_space(PAGE_HEADER_GAP);
    if !policy_network || !policy_ssh {
        muted(
            ui,
            p,
            if !policy_network {
                "Managed policy disables remote endpoint and SSH connections. Saved servers are kept read-only so you can remove them."
            } else {
                "Managed policy disables SSH connections. Saved SSH servers are kept read-only so you can remove them."
            },
        );
        ui.add_space(8.0);
    }

    quick_links(ui, p);

    let active = app.model.connections.active_id().map(str::to_string);
    let mut action: Option<ServerAction> = None;
    if let Some(next) = connection_card(ui, p, None, active.is_none(), &app.model.connection, None)
    {
        action = Some(next);
    }
    ui.add_space(CARD_GAP);
    let disconnected = Connection::Disconnected;
    for connection in app.model.connections.connections() {
        let is_active = active.as_deref() == Some(connection.id.as_str());
        let state = if is_active {
            &app.model.connection
        } else {
            &disconnected
        };
        let blocked = connection_policy_block(&app.policy, connection);
        if let Some(next) = connection_card(ui, p, Some(connection), is_active, state, blocked) {
            action = Some(next);
        }
        ui.add_space(CARD_GAP);
    }
    if app.model.connections.connections().is_empty() {
        ui.add_space(4.0);
        muted(
            ui,
            p,
            "No saved servers yet. Add an endpoint or an SSH host to connect remotely.",
        );
    }
    ui.add_space(12.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        if widgets::ghost_button(ui, "Restart", Some(Icon::Refresh), p).clicked() {
            app.backend.send(Action::Reconnect);
        }
    });

    match action {
        Some(ServerAction::Connect(id)) => {
            let blocked = id
                .as_deref()
                .and_then(|id| app.model.connections.find(id))
                .and_then(|connection| connection_policy_block(&app.policy, connection));
            if let Some(reason) = blocked {
                app.model
                    .toast(ToastKind::Error, format!("Connection blocked: {reason}."));
            } else {
                app.connect_server(id);
            }
        }
        Some(ServerAction::Edit(id)) => {
            let blocked = app
                .model
                .connections
                .find(&id)
                .and_then(|connection| connection_policy_block(&app.policy, connection));
            if let Some(reason) = blocked {
                app.model
                    .toast(ToastKind::Error, format!("Connection is locked: {reason}."));
            } else if let Some(connection) = app.model.connections.find(&id).cloned() {
                app.open_connection_dialog(ConnectionDialogState::edit(&connection));
            }
        }
        Some(ServerAction::Remove(id)) => {
            app.ui.confirm_remove_connection = Some(id);
        }
        None => {}
    }
    if let Some(kind) = dialog
        && let Some(reason) = connection_kind_policy_block(&app.policy, kind)
    {
        app.model
            .toast(ToastKind::Error, format!("Connections blocked: {reason}."));
    } else if let Some(kind) = dialog {
        app.open_connection_dialog(ConnectionDialogState::add(kind));
    }
}

fn connection_policy_block(
    policy: &rchamber_trust::Policy,
    connection: &SavedConnection,
) -> Option<&'static str> {
    connection_kind_policy_block(policy, connection.kind)
}

fn connection_kind_policy_block(
    policy: &rchamber_trust::Policy,
    kind: ConnectionKind,
) -> Option<&'static str> {
    match kind {
        ConnectionKind::Endpoint if !policy.network_allowed() => {
            Some("managed policy disables remote endpoint connections")
        }
        ConnectionKind::Ssh if !policy.network_allowed() => {
            Some("managed policy disables remote SSH connections")
        }
        ConnectionKind::Ssh if !policy.ssh_allowed() => {
            Some("managed policy disables SSH connections")
        }
        _ => None,
    }
}

fn connection_state<'a>(connection: &'a Connection, p: &Palette) -> (&'a str, Color32) {
    match connection {
        Connection::Ready => ("Connected", p.green),
        Connection::Connecting => ("Starting", p.primary),
        Connection::Reconnecting(_) => ("Reconnecting", p.coral),
        Connection::Failed(_) => ("Offline", p.red),
        Connection::Disconnected => ("Disconnected", p.fg_muted),
    }
}

#[derive(Clone, Debug)]
enum ServerAction {
    Connect(Option<String>),
    Edit(String),
    Remove(String),
}

fn add_server_button(
    ui: &mut Ui,
    p: &Palette,
    allow_endpoint: bool,
    allow_ssh: bool,
) -> Option<ConnectionKind> {
    let mut chosen = None;
    ui.horizontal(|ui| {
        let add = widgets::button_ex(
            ui,
            "Add server",
            Some(Icon::Plus),
            widgets::ButtonVariant::Primary,
            widgets::ButtonSize::App,
            allow_endpoint,
            p,
        );
        let add = if allow_endpoint {
            add
        } else {
            add.on_hover_text("Managed policy disables remote server connections.")
        };
        let menu_id = Id::unique("settings/server/add-menu");
        let mut open: bool = ui
            .ctx()
            .data(|data| data.get_temp::<bool>(menu_id))
            .unwrap_or(false);
        if add.clicked() && allow_endpoint {
            open = !open;
        }
        let mut items = Vec::new();
        if allow_endpoint {
            crate::app::menu_popup(ui.ctx(), &add, menu_id, &mut open, p, 4.0, |ui, _| {
                ui.set_width(210.0);
                ui.spacing_mut().item_spacing.y = 4.0;
                items.push(widgets::button(
                    ui,
                    "Add server",
                    Some(Icon::Link),
                    widgets::ButtonVariant::Ghost,
                    widgets::ButtonSize::Sm,
                    p,
                ));
                if items[0].clicked() {
                    chosen = Some(ConnectionKind::Endpoint);
                }
                if allow_ssh {
                    items.push(widgets::button(
                        ui,
                        "Add SSH server",
                        Some(Icon::Terminal),
                        widgets::ButtonVariant::Ghost,
                        widgets::ButtonSize::Sm,
                        p,
                    ));
                    if items[1].clicked() {
                        chosen = Some(ConnectionKind::Ssh);
                    }
                } else {
                    let ssh = widgets::button_ex(
                        ui,
                        "Add SSH server (disabled by policy)",
                        Some(Icon::Terminal),
                        widgets::ButtonVariant::Ghost,
                        widgets::ButtonSize::Sm,
                        false,
                        p,
                    );
                    items.push(ssh);
                }
            });
        }
        crate::app::menu_nav_focus(ui.ctx(), menu_id, open, &items);
        if chosen.is_some() {
            open = false;
        }
        ui.ctx().data_mut(|data| {
            data.insert_temp(menu_id, open);
        });
    });
    chosen
}

fn connection_card(
    ui: &mut Ui,
    p: &Palette,
    connection: Option<&SavedConnection>,
    active: bool,
    state: &Connection,
    blocked: Option<&'static str>,
) -> Option<ServerAction> {
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), CONNECTION_CARD_HEIGHT),
        Sense::click(),
    );
    crate::widgets::pointer(ui, &response);
    let fill = if active {
        p.selection
    } else if response.hovered() {
        p.hover
    } else {
        p.card
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(theme::radius::MD), fill);
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(theme::radius::MD),
        Stroke::new(theme::HAIRLINE, p.edge_muted()),
        egui::StrokeKind::Inside,
    );

    let name = connection
        .map(|connection| connection.display_name())
        .unwrap_or_else(|| "Managed local server".into());
    let summary = connection
        .map(|connection| connection.summary())
        .unwrap_or_else(|| "Supervised by RustChamber on 127.0.0.1".into());
    let text_width = (rect.width() - 150.0).max(40.0);
    let name = fit_text(
        ui,
        &name,
        &theme::font_medium(theme::TEXT_UI_LABEL),
        text_width,
    );
    let summary = fit_text(
        ui,
        &summary,
        &theme::font_mono(theme::TEXT_MICRO),
        text_width,
    );
    let (status, status_color) = if blocked.is_some() {
        ("Locked", p.warning_text)
    } else if active {
        connection_state(state, p)
    } else {
        ("Inactive", p.fg_muted)
    };
    ui.painter().circle_filled(
        Pos2::new(rect.left() + 18.0, rect.center().y),
        3.5,
        status_color,
    );
    ui.painter().text(
        Pos2::new(rect.left() + 32.0, rect.top() + 24.0),
        Align2::LEFT_CENTER,
        name,
        theme::font_medium(theme::TEXT_UI_LABEL),
        p.fg,
    );
    ui.painter().text(
        Pos2::new(rect.left() + 32.0, rect.top() + 46.0),
        Align2::LEFT_CENTER,
        summary,
        theme::font_mono(theme::TEXT_MICRO),
        p.fg_muted,
    );
    let status_right = rect.right() - 52.0;
    ui.painter().text(
        Pos2::new(status_right, rect.center().y),
        Align2::RIGHT_CENTER,
        status,
        theme::font(theme::TEXT_MICRO),
        status_color,
    );

    let more_rect = Rect::from_center_size(
        Pos2::new(rect.right() - 24.0, rect.center().y),
        Vec2::splat(28.0),
    );
    let more = ui.interact(more_rect, response.id.with("more"), Sense::click());
    icons::paint(
        ui,
        Icon::More,
        Rect::from_center_size(more_rect.center(), Vec2::splat(16.0)),
        if more.hovered() { p.fg } else { p.fg_muted },
    );
    let menu_id = connection
        .map(|connection| format!("settings/server/menu/{}", connection.id))
        .unwrap_or_else(|| "settings/server/menu/managed".into());
    let menu_id = Id::unique(&menu_id);
    let mut open = ui
        .ctx()
        .data(|data| data.get_temp::<bool>(menu_id))
        .unwrap_or(false);
    if more.clicked() {
        open = !open;
    }
    let mut action = None;
    let mut items = Vec::new();
    crate::app::menu_popup(ui.ctx(), &more, menu_id, &mut open, p, 4.0, |ui, _| {
        ui.set_width(180.0);
        ui.spacing_mut().item_spacing.y = 4.0;
        items.push(widgets::button(
            ui,
            "Connect",
            Some(Icon::Link),
            widgets::ButtonVariant::Ghost,
            widgets::ButtonSize::Sm,
            p,
        ));
        if items[0].clicked() {
            action = Some(ServerAction::Connect(
                connection.map(|connection| connection.id.clone()),
            ));
        }
        if let Some(connection) = connection {
            items.push(widgets::button(
                ui,
                "Edit",
                Some(Icon::Pencil),
                widgets::ButtonVariant::Ghost,
                widgets::ButtonSize::Sm,
                p,
            ));
            if items[1].clicked() {
                action = Some(ServerAction::Edit(connection.id.clone()));
            }
            items.push(widgets::button(
                ui,
                "Remove",
                Some(Icon::Trash),
                widgets::ButtonVariant::Destructive,
                widgets::ButtonSize::Sm,
                p,
            ));
            if items[2].clicked() {
                action = Some(ServerAction::Remove(connection.id.clone()));
            }
        }
    });
    crate::app::menu_nav_focus(ui.ctx(), menu_id, open, &items);
    if action.is_some() {
        open = false;
    }
    if action.is_none() && response.clicked() && !more.hovered() {
        action = Some(ServerAction::Connect(
            connection.map(|connection| connection.id.clone()),
        ));
    }
    ui.ctx().data_mut(|data| {
        data.insert_temp(menu_id, open);
    });
    action
}

fn dialogs_connection_field(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    hint: &str,
    value: &mut String,
    password: bool,
    id: Id,
) {
    ui.label(
        RichText::new(label)
            .font(theme::font(theme::TEXT_UI_LABEL))
            .color(p.fg),
    );
    ui.add_space(6.0);
    if password {
        widgets::password_field(ui, value, hint, p, id);
    } else {
        widgets::text_field(ui, value, hint, p, id);
    }
}

pub fn connection_dialogs(ctx: &egui::Context, app: &mut RustChamber) {
    remove_connection_dialog(ctx, app);
    connection_dialog(ctx, app);
}

fn connection_dialog(ctx: &egui::Context, app: &mut RustChamber) {
    let Some(mut state) = app.ui.connection_dialog.clone() else {
        return;
    };
    let p = app.palette.clone();
    let editing = state.id.is_some();
    let original_connection = state
        .id
        .as_deref()
        .and_then(|id| app.model.connections.find(id))
        .cloned();
    let original_inline_password = original_connection
        .as_ref()
        .and_then(|connection| connection.password.clone())
        .filter(|password| !password.is_empty());
    let original_endpoint = original_connection.as_ref().map(|connection| {
        if connection.is_ssh() {
            connection.ssh.clone()
        } else {
            connection.endpoint.clone()
        }
    });
    let stored_in_keychain = editing && original_inline_password.is_none();
    let title = if editing {
        "Edit server"
    } else if state.kind == ConnectionKind::Ssh {
        "Add SSH server"
    } else {
        "Add server"
    };
    let dialog_width = CONNECTION_DIALOG_WIDTH.min((ctx.content_rect().width() - 48.0).max(260.0));
    let mut save = false;
    let mut cancel = false;
    let modal = egui::Modal::new(Id::unique("connection-dialog"))
        .frame(theme::dialog_frame(&p))
        .backdrop_color(p.scrim())
        .show(ctx, |ui| {
            ui.set_width(dialog_width);
            ui.spacing_mut().item_spacing.y = 8.0;
            widgets::dialog_header(ui, |ui| {
                widgets::dialog_title(ui, title, &p);
                widgets::dialog_description(
                    ui,
                    if state.kind == ConnectionKind::Ssh {
                        "Enter a host, user@host, or a full ssh command. The first connect trusts a new host key with accept-new."
                    } else {
                        "Point RustChamber at an OpenCode server that is already running."
                    },
                    &p,
                );
            });
            ui.add_space(12.0);
            if state.kind == ConnectionKind::Endpoint {
                dialogs_connection_field(
                    ui,
                    &p,
                    "Endpoint URL",
                    "https://example.com",
                    &mut state.value,
                    false,
                    Id::unique("connection-dialog/endpoint"),
                );
                ui.add_space(6.0);
                let target_unchanged = crate::add_project::connection_target_unchanged(
                    original_endpoint.as_deref(),
                    &state.value,
                );
                if editing
                    && !target_unchanged
                    && original_inline_password
                        .as_deref()
                        .is_some_and(|original| state.password == original)
                {
                    state.password.clear();
                }
                dialogs_connection_field(
                    ui,
                    &p,
                    "Password (optional)",
                    crate::add_project::connection_password_hint(
                        editing,
                        stored_in_keychain && target_unchanged,
                    ),
                    &mut state.password,
                    true,
                    Id::unique("connection-dialog/password"),
                );
                ui.add_space(6.0);
            } else {
                dialogs_connection_field(
                    ui,
                    &p,
                    "Host or SSH command",
                    "user@example.com",
                    &mut state.value,
                    false,
                    Id::unique("connection-dialog/ssh"),
                );
                ui.add_space(6.0);
                dialogs_connection_field(
                    ui,
                    &p,
                    "Remote folder (optional)",
                    ".",
                    &mut state.remote_directory,
                    false,
                    Id::unique("connection-dialog/remote-directory"),
                );
                ui.add_space(6.0);
            }
            dialogs_connection_field(
                ui,
                &p,
                "Server name (optional)",
                "Production",
                &mut state.name,
                false,
                Id::unique("connection-dialog/name"),
            );
            let validation = connection_validation(&state);
            if !state.value.trim().is_empty()
                && let Err(error) = &validation
            {
                ui.add_space(6.0);
                ui.label(
                    RichText::new(error)
                        .font(theme::font(theme::TEXT_META))
                        .color(p.error_text),
                );
            }
            ui.add_space(20.0);
            widgets::dialog_footer(ui, |ui| {
                if widgets::button_ex(
                    ui,
                    if editing { "Save changes" } else { "Add server" },
                    Some(Icon::Check),
                    widgets::ButtonVariant::Primary,
                    widgets::ButtonSize::App,
                    validation.is_ok(),
                    &p,
                )
                .clicked()
                {
                    save = true;
                }
                if widgets::ghost_button(ui, "Cancel", None, &p).clicked() {
                    cancel = true;
                }
            });
        });
    if cancel || modal.should_close() {
        app.ui.connection_dialog = None;
        return;
    }
    if save {
        let draft = ConnectionDraft {
            id: state.id.clone(),
            name: state.name,
            kind: state.kind,
            value: state.value,
            remote_directory: state.remote_directory,
            password: (state.kind == ConnectionKind::Endpoint)
                .then_some(state.password)
                .filter(|password| !password.trim().is_empty()),
        };
        app.save_connection(draft);
        app.ui.connection_dialog = None;
        return;
    }
    app.ui.connection_dialog = Some(state);
}

fn connection_validation(state: &ConnectionDialogState) -> Result<(), String> {
    let value = state.value.trim();
    if value.is_empty() {
        return Err(if state.kind == ConnectionKind::Ssh {
            "Enter a host or an SSH command.".into()
        } else {
            "Enter an endpoint URL such as https://example.com.".into()
        });
    }
    match state.kind {
        ConnectionKind::Endpoint => rchamber_api::ClientConfig::new(value)
            .map(|_| ())
            .map_err(|error| format!("Check the endpoint URL: {error}.")),
        ConnectionKind::Ssh => rchamber_api::parse_target(value)
            .map(|_| ())
            .map_err(|error| error.to_string()),
    }
}

fn remove_connection_dialog(ctx: &egui::Context, app: &mut RustChamber) {
    let Some(id) = app.ui.confirm_remove_connection.clone() else {
        return;
    };
    let p = app.palette.clone();
    let name = app
        .model
        .connections
        .find(&id)
        .map(|connection| connection.display_name().to_string())
        .unwrap_or_else(|| "this server".into());
    let dialog_width = 380.0_f32.min((ctx.content_rect().width() - 48.0).max(260.0));
    let mut remove = false;
    let mut cancel = false;
    let modal = egui::Modal::new(Id::unique("connection-remove-dialog"))
        .frame(theme::dialog_frame(&p))
        .backdrop_color(p.scrim())
        .show(ctx, |ui| {
            ui.set_width(dialog_width);
            ui.spacing_mut().item_spacing.y = 8.0;
            widgets::dialog_header(ui, |ui| {
                widgets::dialog_title(ui, "Remove server?", &p);
                widgets::dialog_description(
                    ui,
                    &format!(
                        "Delete the saved connection for {name}? RustChamber stops using it and any tunnel or remote process it started."
                    ),
                    &p,
                );
            });
            ui.add_space(20.0);
            widgets::dialog_footer(ui, |ui| {
                if widgets::destructive_button(ui, "Remove", Some(Icon::Trash), &p).clicked() {
                    remove = true;
                }
                if widgets::ghost_button(ui, "Cancel", None, &p).clicked() {
                    cancel = true;
                }
            });
        });
    if cancel || modal.should_close() {
        app.ui.confirm_remove_connection = None;
        return;
    }
    if remove {
        app.delete_connection(&id);
        app.ui.confirm_remove_connection = None;
    }
}

use crate::keybindings::{
    Binding, BindingSource, Capture, Capturer, Command as KeyCommand, Conflict, Keymap, Scope,
};

#[cfg(test)]
fn shortcut(parts: &[&str], key: &str) -> Vec<String> {
    let mut keys = Vec::with_capacity(parts.len() + 1);
    if cfg!(target_os = "macos") {
        for part in parts {
            let glyph = match *part {
                "mod" => "⌘",
                "alt" => "⌥",
                "shift" => "⇧",
                "ctrl" => "⌃",
                _ => "",
            };
            if !glyph.is_empty() {
                keys.push(glyph.to_string());
            }
        }
    } else {
        for part in parts {
            let name = match *part {
                "mod" | "ctrl" => "Ctrl",
                "alt" => "Alt",
                "shift" => "Shift",
                _ => "",
            };
            if !name.is_empty() {
                keys.push(name.to_string());
            }
        }
    }
    keys.push(key.to_string());
    keys
}

fn keycap_width(ui: &Ui, p: &Palette, key: &str) -> f32 {
    let galley = ui
        .painter()
        .layout_no_wrap(key.to_string(), theme::font_mono(KEYCAP_FONT), p.fg);
    (galley.size().x + KEYCAP_PAD_X * 2.0).max(KEYCAP_MIN_WIDTH)
}

const CHORD_SEPARATOR: &str = "·";
const CHORD_SEPARATOR_GAP: f32 = 14.0;

#[derive(Clone, Debug, PartialEq, Eq)]
enum ShortcutAction {
    Save {
        scope: Scope,
        command: KeyCommand,
        binding: Binding,
    },
    Reset {
        scope: Scope,
        command: KeyCommand,
    },
    ResetScope {
        scope: Scope,
    },
}

#[derive(Clone, Debug)]
struct ShortcutRow {
    command: KeyCommand,
    label: &'static str,
    chords: Vec<Vec<String>>,
    source_label: &'static str,
    overridden: bool,
    conflicts: Vec<Conflict>,
}

#[derive(Clone, Debug)]
struct ShortcutsViewState {
    scope: Scope,
    query: String,
    capturing: Option<(Scope, KeyCommand)>,
    capturer: Capturer,
}

impl Default for ShortcutsViewState {
    fn default() -> Self {
        Self {
            scope: Scope::Global,
            query: String::new(),
            capturing: None,
            capturer: Capturer::default(),
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
struct RowResponse {
    clicked: bool,
    reset_clicked: bool,
}

fn shortcut_override_present(
    settings: &crate::persist::Settings,
    scope: Scope,
    command: KeyCommand,
) -> bool {
    if scope == Scope::Global {
        return settings.keybindings.contains_key(command.id());
    }
    command.scope() == scope
        && settings
            .key_surfaces
            .get(scope.id())
            .is_some_and(|map| map.contains_key(command.id()))
}

fn shortcut_source_label(scope: Scope, source: BindingSource) -> &'static str {
    match source {
        BindingSource::Scope => "Scope override",
        BindingSource::Global if scope == Scope::Global => "Custom",
        BindingSource::Global => "Global override",
        BindingSource::Default => "Default",
    }
}

fn conflict_text(conflicts: &[Conflict]) -> Option<String> {
    if conflicts.is_empty() {
        return None;
    }
    let labels: Vec<String> = conflicts
        .iter()
        .map(|conflict| {
            if conflict.inherited {
                format!(
                    "{} ({})",
                    conflict.label,
                    conflict.command.scope().label().to_lowercase()
                )
            } else {
                conflict.label.to_string()
            }
        })
        .collect();
    Some(format!("Conflicts with {}", labels.join(", ")))
}

fn build_shortcut_rows(
    keymap: &Keymap,
    settings: &crate::persist::Settings,
    scope: Scope,
    query: &str,
) -> Vec<ShortcutRow> {
    let needle = query.trim().to_lowercase();
    let mut rows = Vec::new();
    for command in crate::keybindings::commands_in_scope(scope) {
        let resolved = keymap.resolve_in(command, scope);
        let source_label = shortcut_source_label(scope, resolved.source);
        let label_text = resolved.binding.label();
        let haystack = format!(
            "{} {} {} {} {}",
            command.label(),
            command.id(),
            label_text,
            source_label,
            scope.label()
        )
        .to_lowercase();
        if !needle.is_empty() && !haystack.contains(&needle) {
            continue;
        }
        let chords = resolved
            .binding
            .chords
            .iter()
            .map(|chord| crate::keybindings::chord_caps(*chord))
            .collect();
        rows.push(ShortcutRow {
            command,
            label: command.label(),
            chords,
            source_label,
            overridden: shortcut_override_present(settings, scope, command),
            conflicts: keymap.conflicts_for(command, scope),
        });
    }
    rows
}

fn apply_shortcut_action(settings: &mut crate::persist::Settings, action: ShortcutAction) {
    match action {
        ShortcutAction::Save {
            scope,
            command,
            binding,
        } => {
            if scope == Scope::Global {
                settings
                    .keybindings
                    .insert(command.id().to_string(), binding.text());
            } else if command.scope() == scope {
                settings
                    .key_surfaces
                    .entry(scope.id().to_string())
                    .or_default()
                    .insert(command.id().to_string(), binding.text());
            }
        }
        ShortcutAction::Reset { scope, command } => {
            if scope == Scope::Global {
                settings.keybindings.remove(command.id());
            } else if command.scope() == scope
                && let Some(map) = settings.key_surfaces.get_mut(scope.id())
            {
                map.remove(command.id());
                if map.is_empty() {
                    settings.key_surfaces.remove(scope.id());
                }
            }
        }
        ShortcutAction::ResetScope { scope } => {
            if scope == Scope::Global {
                settings.keybindings.clear();
            } else {
                settings.key_surfaces.remove(scope.id());
            }
        }
    }
}

fn chords_width(ui: &Ui, p: &Palette, chords: &[Vec<String>]) -> f32 {
    let separator = ui.painter().layout_no_wrap(
        CHORD_SEPARATOR.to_string(),
        theme::font(theme::TEXT_MICRO),
        Color32::PLACEHOLDER,
    );
    let separator_width = separator.size().x.max(CHORD_SEPARATOR_GAP);
    let mut total = 0.0;
    for (index, keys) in chords.iter().enumerate() {
        if index > 0 {
            total += separator_width;
        }
        let widths: Vec<f32> = keys.iter().map(|key| keycap_width(ui, p, key)).collect();
        total += widths.iter().sum::<f32>() + KEYCAP_GAP * keys.len().saturating_sub(1) as f32;
    }
    total
}

fn paint_keycaps_right(ui: &Ui, p: &Palette, rect: Rect, chords: &[Vec<String>]) -> f32 {
    let font = theme::font_mono(KEYCAP_FONT);
    let separator = ui.painter().layout_no_wrap(
        CHORD_SEPARATOR.to_string(),
        theme::font(theme::TEXT_MICRO),
        Color32::PLACEHOLDER,
    );
    let separator_width = separator.size().x.max(CHORD_SEPARATOR_GAP);
    let total = chords_width(ui, p, chords);
    let mut left = rect.right() - total;
    let corner = CornerRadius::same(theme::radius::SM);
    let fill = p.alpha(p.fg, if p.dark { 10 } else { 6 });
    let border = Stroke::new(theme::HAIRLINE, p.edge_muted());
    for (index, keys) in chords.iter().enumerate() {
        if index > 0 {
            ui.painter().galley(
                Pos2::new(
                    left + (separator_width - separator.size().x) / 2.0,
                    rect.center().y - separator.size().y / 2.0,
                ),
                separator.clone(),
                p.fg_faint,
            );
            left += separator_width;
        }
        for (key_index, key) in keys.iter().enumerate() {
            let width = keycap_width(ui, p, key);
            let cap = Rect::from_min_size(
                Pos2::new(left, rect.center().y - KEYCAP_HEIGHT / 2.0),
                Vec2::new(width, KEYCAP_HEIGHT),
            );
            ui.painter().rect_filled(cap, corner, fill);
            ui.painter()
                .rect_stroke(cap, corner, border, egui::StrokeKind::Inside);
            ui.painter()
                .text(cap.center(), Align2::CENTER_CENTER, key, font.clone(), p.fg);
            left += width;
            if key_index + 1 < keys.len() {
                left += KEYCAP_GAP;
            }
        }
    }
    total
}

fn paint_clipped_text(
    ui: &Ui,
    pos: Pos2,
    text: &str,
    font: egui::FontId,
    color: Color32,
    max_width: f32,
) {
    let galley = ui
        .painter()
        .layout_no_wrap(text.to_string(), font, Color32::PLACEHOLDER);
    let clip = Rect::from_min_size(pos, Vec2::new(max_width.max(1.0), galley.size().y.max(1.0)));
    ui.painter().with_clip_rect(clip).galley(pos, galley, color);
}

fn shortcut_row(
    ui: &mut Ui,
    p: &Palette,
    row: &ShortcutRow,
    reset_enabled: bool,
    warning: Option<&str>,
) -> RowResponse {
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), SHORTCUT_ROW_HEIGHT),
        Sense::click(),
    );
    crate::widgets::pointer(ui, &response);
    if response.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme::radius::SM), p.hover);
    }
    let keys_width = chords_width(ui, p, &row.chords);
    let caps_left = rect.right() - keys_width;
    ui.painter().text(
        Pos2::new(rect.left() + 2.0, rect.top() + 7.0),
        Align2::LEFT_TOP,
        row.label,
        theme::font(theme::TEXT_UI_LABEL),
        p.fg,
    );
    let reset_galley = ui.painter().layout_no_wrap(
        "Reset".to_string(),
        theme::font(theme::TEXT_MICRO),
        Color32::PLACEHOLDER,
    );
    let reset_width = reset_galley.size().x + 12.0;
    let reset_rect = Rect::from_center_size(
        Pos2::new(caps_left - 10.0 - reset_width / 2.0, rect.center().y),
        Vec2::new(reset_width, 22.0),
    );
    let reset_response = ui.interact(
        reset_rect,
        ui.scope_id().with(("shortcut-reset", row.command.id())),
        if reset_enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    if reset_enabled {
        crate::widgets::pointer(ui, &reset_response);
    }
    let reset_color = if !reset_enabled {
        p.disabled
    } else if reset_response.hovered() {
        p.fg
    } else {
        p.fg_muted
    };
    ui.painter().galley(
        Pos2::new(
            reset_rect.center().x - reset_galley.size().x / 2.0,
            reset_rect.center().y - reset_galley.size().y / 2.0,
        ),
        reset_galley,
        reset_color,
    );
    let mut subline = row.source_label.to_string();
    if let Some(warning) = warning {
        subline.push_str(" · ");
        subline.push_str(warning);
    }
    let subline_width = (rect.width() - keys_width - reset_width - 28.0).max(80.0);
    paint_clipped_text(
        ui,
        Pos2::new(rect.left() + 2.0, rect.top() + 26.0),
        &subline,
        theme::font(theme::TEXT_MICRO),
        if warning.is_some() {
            p.warning_text
        } else {
            p.fg_faint
        },
        subline_width,
    );
    paint_keycaps_right(ui, p, rect, &row.chords);
    let reset_clicked = reset_enabled && reset_response.clicked();
    let clicked = response.clicked() && !reset_clicked;
    RowResponse {
        clicked,
        reset_clicked,
    }
}

fn capture_row(ui: &mut Ui, p: &Palette, label: &str, preview: &[Vec<String>]) {
    let (rect, _) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), SHORTCUT_ROW_HEIGHT),
        Sense::hover(),
    );
    ui.painter()
        .rect_filled(rect, CornerRadius::same(theme::radius::SM), p.active);
    ui.painter().text(
        Pos2::new(rect.left() + 2.0, rect.top() + 7.0),
        Align2::LEFT_TOP,
        label,
        theme::font(theme::TEXT_UI_LABEL),
        p.fg,
    );
    paint_clipped_text(
        ui,
        Pos2::new(rect.left() + 2.0, rect.top() + 26.0),
        "Space adds a chord · Enter finishes · Backspace pops · Esc cancels",
        theme::font(theme::TEXT_MICRO),
        p.primary,
        (rect.width() - 8.0).max(80.0),
    );
    if preview.is_empty() {
        ui.painter().text(
            Pos2::new(rect.right() - 2.0, rect.center().y),
            Align2::RIGHT_CENTER,
            "Press keys…",
            theme::font(theme::TEXT_META),
            p.primary,
        );
    } else {
        paint_keycaps_right(ui, p, rect, preview);
    }
}

fn shortcuts_view(
    ui: &mut Ui,
    p: &Palette,
    view: &mut ShortcutsViewState,
    rows: &[ShortcutRow],
) -> Vec<ShortcutAction> {
    let mut actions = Vec::new();
    page_header(
        ui,
        p,
        "Shortcuts",
        "Click a shortcut, then press up to three chords. Space separates chords, Enter finishes, Backspace pops or clears, Escape cancels, and a short pause saves the sequence.",
    );
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
        for scope in Scope::ALL {
            if widgets::chip(ui, scope.label(), None, view.scope == scope, p).clicked()
                && view.scope != scope
            {
                view.scope = scope;
                view.capturing = None;
                view.capturer.reset();
            }
        }
    });
    ui.add_space(10.0);
    ui.add(
        egui::TextEdit::singleline(&mut view.query)
            .hint_text("Search shortcuts…")
            .font(theme::font(theme::TEXT_UI_LABEL))
            .desired_width(f32::INFINITY)
            .margin(Margin::symmetric(9, 7)),
    );
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new("Surface overrides win over global overrides, then defaults. Saved in settings.json.")
                .font(theme::font(theme::TEXT_META))
                .color(p.fg_faint),
        );
        if widgets::ghost_button(
            ui,
            &format!("Reset {}", view.scope.label()),
            Some(Icon::Refresh),
            p,
        )
        .clicked()
        {
            actions.push(ShortcutAction::ResetScope { scope: view.scope });
            view.capturing = None;
            view.capturer.reset();
        }
    });
    ui.add_space(10.0);
    if rows.is_empty() {
        ui.add_space(8.0);
        let text = if view.query.trim().is_empty() {
            "No commands in this scope yet."
        } else {
            "No shortcut matches."
        };
        ui.label(
            RichText::new(text)
                .font(theme::font(theme::TEXT_META))
                .color(p.fg_faint),
        );
        return actions;
    }
    for row in rows {
        let capturing = view.capturing == Some((view.scope, row.command));
        if capturing {
            let preview: Vec<Vec<String>> = view
                .capturer
                .chords()
                .iter()
                .map(|chord| crate::keybindings::chord_caps(*chord))
                .collect();
            capture_row(ui, p, row.label, &preview);
        } else {
            let warning = conflict_text(&row.conflicts);
            let response = shortcut_row(ui, p, row, row.overridden, warning.as_deref());
            if response.reset_clicked {
                actions.push(ShortcutAction::Reset {
                    scope: view.scope,
                    command: row.command,
                });
            } else if response.clicked {
                view.capturing = Some((view.scope, row.command));
                view.capturer.reset();
            }
        }
        ui.add_space(2.0);
    }
    actions
}

fn shortcuts(ui: &mut Ui, app: &mut RustChamber, p: &Palette) {
    let ctx = ui.ctx().clone();
    let now = ctx.input(|input| input.time);
    let view_id = Id::unique("settings.shortcuts.view");
    let mut view: ShortcutsViewState = get(&ctx, view_id);
    let mut actions = Vec::new();
    let mut changed = false;
    if let Some((scope, command)) = view.capturing {
        if scope != view.scope {
            view.capturing = None;
            view.capturer.reset();
        } else {
            match crate::keybindings::capture(&ctx, &mut view.capturer, now) {
                Some(Capture::Binding(binding)) => {
                    actions.push(ShortcutAction::Save {
                        scope,
                        command,
                        binding,
                    });
                    view.capturing = None;
                    view.capturer.reset();
                    changed = true;
                }
                Some(Capture::Clear) => {
                    actions.push(ShortcutAction::Reset { scope, command });
                    view.capturing = None;
                    view.capturer.reset();
                    changed = true;
                }
                Some(Capture::Cancel) => {
                    view.capturing = None;
                    view.capturer.reset();
                }
                None => {}
            }
        }
    }
    if view.capturing.is_some()
        && let Some(remaining) = view.capturer.remaining(now)
    {
        ctx.request_repaint_after(remaining.max(Duration::from_millis(16)));
    }
    let keymap = Keymap::from_settings(&app.settings.keybindings, &app.settings.key_surfaces);
    let rows = build_shortcut_rows(&keymap, &app.settings, view.scope, &view.query);
    actions.extend(shortcuts_view(ui, p, &mut view, &rows));
    for action in actions {
        apply_shortcut_action(&mut app.settings, action);
        changed = true;
    }
    if changed {
        app.settings.save();
    }
    set(&ctx, view_id, view);

    ui.add_space(16.0);
    let memory_count = app.settings.favorite_models.len()
        + app.settings.recent_models.len()
        + app.settings.effort_by_model.len();
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(format!(
                "Model picker memory: {memory_count} saved favourite, recent, and effort entries."
            ))
            .font(theme::font(theme::TEXT_META))
            .color(p.fg_muted),
        );
        let response = crate::widgets::button_ex(
            ui,
            "Reset model picker",
            Some(Icon::Refresh),
            crate::widgets::ButtonVariant::Ghost,
            crate::widgets::ButtonSize::App,
            memory_count > 0,
            p,
        );
        if response.clicked() {
            app.settings.reset_model_picker();
            app.settings.save();
            app.model.toast(
                rchamber_app::ToastKind::Success,
                "Model picker memory reset",
            );
        }
    });
}

#[cfg(test)]
mod shortcut_tests {
    use super::*;

    fn input() -> egui::RawInput {
        egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(960.0, 720.0))),
            ..Default::default()
        }
    }

    fn test_context() -> egui::Context {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        ctx
    }

    fn shape_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<String> {
        fn walk(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
            match shape {
                egui::epaint::Shape::Text(text) => out.push(text.galley.text().to_string()),
                egui::epaint::Shape::Vec(shapes) => {
                    for shape in shapes {
                        walk(shape, out);
                    }
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        for clipped in shapes {
            walk(&clipped.shape, &mut out);
        }
        out
    }

    #[test]
    fn build_shortcut_rows_groups_commands_by_scope() {
        let settings = crate::persist::Settings::default();
        let keymap = Keymap::from_settings(&settings.keybindings, &settings.key_surfaces);
        let global = build_shortcut_rows(&keymap, &settings, Scope::Global, "");
        assert!(
            global
                .iter()
                .any(|row| row.command == KeyCommand::NewSession)
        );
        assert!(
            global
                .iter()
                .all(|row| row.command.scope() == Scope::Global)
        );
        assert!(global.iter().all(|row| !row.overridden));
        let session = build_shortcut_rows(&keymap, &settings, Scope::Session, "");
        assert!(
            session
                .iter()
                .any(|row| row.command == KeyCommand::PreviousSession)
        );
        assert!(
            !session
                .iter()
                .any(|row| row.command == KeyCommand::NewSession)
        );
        let filtered = build_shortcut_rows(&keymap, &settings, Scope::Session, "previous session");
        assert_eq!(filtered.len(), 1);
        assert_eq!(filtered[0].command, KeyCommand::PreviousSession);
        let empty = build_shortcut_rows(&keymap, &settings, Scope::Extension, "");
        assert!(empty.is_empty());
    }

    #[test]
    fn apply_shortcut_action_writes_and_resets_scoped_overrides() {
        let mut settings = crate::persist::Settings::default();
        let binding = Binding::parse("Mod+K Mod+T").unwrap();
        apply_shortcut_action(
            &mut settings,
            ShortcutAction::Save {
                scope: Scope::Session,
                command: KeyCommand::Search,
                binding: binding.clone(),
            },
        );
        assert_eq!(
            settings.key_surfaces["session"]["search"],
            binding.text(),
            "two-chord scope override saved"
        );
        let keymap = Keymap::from_settings(&settings.keybindings, &settings.key_surfaces);
        assert_eq!(
            keymap.binding_in(KeyCommand::Search, Scope::Session),
            binding
        );

        apply_shortcut_action(
            &mut settings,
            ShortcutAction::Save {
                scope: Scope::Global,
                command: KeyCommand::NewSession,
                binding: Binding::parse("Mod+Alt+N").unwrap(),
            },
        );
        assert_eq!(settings.keybindings["new-session"], "Mod+Alt+N");

        // Out-of-scope commands never land in key_surfaces.
        apply_shortcut_action(
            &mut settings,
            ShortcutAction::Save {
                scope: Scope::Files,
                command: KeyCommand::NewSession,
                binding: Binding::parse("Mod+Q").unwrap(),
            },
        );
        assert!(!settings.key_surfaces.contains_key("files"));

        apply_shortcut_action(
            &mut settings,
            ShortcutAction::Reset {
                scope: Scope::Session,
                command: KeyCommand::Search,
            },
        );
        assert!(!settings.key_surfaces.contains_key("session"));
        apply_shortcut_action(
            &mut settings,
            ShortcutAction::ResetScope {
                scope: Scope::Global,
            },
        );
        assert!(settings.keybindings.is_empty());
    }

    #[test]
    fn shortcut_row_renders_chords_separator_and_inherited_conflict_warning() {
        let mut settings = crate::persist::Settings::default();
        settings
            .keybindings
            .insert("previous-session".into(), "Mod+K".into());
        let keymap = Keymap::from_settings(&settings.keybindings, &settings.key_surfaces);
        let rows = build_shortcut_rows(&keymap, &settings, Scope::Global, "palette");
        assert_eq!(rows.len(), 1);
        let row = &rows[0];
        assert_eq!(row.command, KeyCommand::Palette);
        assert_eq!(row.source_label, "Default");
        assert!(
            row.conflicts
                .iter()
                .any(|conflict| conflict.command == KeyCommand::PreviousSession
                    && conflict.inherited)
        );
        let warning = conflict_text(&row.conflicts).unwrap();
        assert!(warning.contains("Previous session"));

        let ctx = test_context();
        let p = Palette::dark();
        let output = ctx.run_ui(input(), |ui| {
            let response = shortcut_row(ui, &p, row, false, Some(&warning));
            assert!(!response.reset_clicked);
        });
        let texts = shape_texts(&output.shapes);
        output.drop_without_applying_deltas();
        assert!(
            texts
                .iter()
                .any(|text| text.contains("Open command palette"))
        );
        assert!(
            texts
                .iter()
                .any(|text| text.contains("Conflicts with Previous session"))
        );
        assert!(texts.iter().any(|text| text.contains("Default")));
        assert!(texts.iter().any(|text| text == "Reset"));
        let expected_mod =
            crate::keybindings::chord_caps(Binding::parse("Mod+K").unwrap().chords[0])[0].clone();
        assert!(texts.iter().any(|text| text == &expected_mod));
    }

    #[test]
    fn shortcut_row_renders_two_chords_with_separator() {
        let settings = crate::persist::Settings::default();
        let keymap = Keymap::from_settings(&settings.keybindings, &settings.key_surfaces);
        let mut rows = build_shortcut_rows(&keymap, &settings, Scope::Global, "new session");
        assert_eq!(rows.len(), 1);
        rows[0].chords = Binding::parse("Mod+K Mod+T")
            .unwrap()
            .chords
            .iter()
            .map(|chord| crate::keybindings::chord_caps(*chord))
            .collect();
        rows[0].source_label = "Custom";
        let ctx = test_context();
        let p = Palette::dark();
        let output = ctx.run_ui(input(), |ui| {
            shortcut_row(ui, &p, &rows[0], true, None);
        });
        let texts = shape_texts(&output.shapes);
        output.drop_without_applying_deltas();
        assert!(texts.iter().any(|text| text == CHORD_SEPARATOR));
        assert!(texts.iter().any(|text| text == "Custom"));
    }

    #[test]
    fn shortcuts_view_renders_scope_selector_and_capture_preview() {
        let settings = crate::persist::Settings::default();
        let keymap = Keymap::from_settings(&settings.keybindings, &settings.key_surfaces);
        let rows = build_shortcut_rows(&keymap, &settings, Scope::Session, "");
        let mut view = ShortcutsViewState {
            scope: Scope::Session,
            capturing: Some((Scope::Session, KeyCommand::Search)),
            ..Default::default()
        };
        view.capturer.on_key(
            crate::keybindings::KeyEvent::new(egui::Key::K, egui::Modifiers::COMMAND),
            0.0,
        );
        view.capturer.on_key(
            crate::keybindings::KeyEvent::new(egui::Key::Space, egui::Modifiers::NONE),
            0.1,
        );
        assert_eq!(view.capturer.chords().len(), 1);

        let ctx = test_context();
        let p = Palette::dark();
        let output = ctx.run_ui(input(), |ui| {
            let actions = shortcuts_view(ui, &p, &mut view, &rows);
            assert!(actions.is_empty());
        });
        let texts = shape_texts(&output.shapes);
        output.drop_without_applying_deltas();
        for scope in Scope::ALL {
            assert!(
                texts.iter().any(|text| text == scope.label()),
                "scope chip {}",
                scope.label()
            );
        }
        assert!(texts.iter().any(|text| text == "Shortcuts"));
        assert!(texts.iter().any(|text| text.contains("Space adds a chord")));
        assert!(texts.iter().any(|text| text.contains("Reset Session")));
        assert!(texts.iter().any(|text| text.contains("Search sessions")));
        let expected_mod = crate::keybindings::chord_caps(view.capturer.chords()[0])[0].clone();
        assert!(texts.iter().any(|text| text == &expected_mod));
        assert!(texts.iter().any(|text| text == "K"));
    }

    #[test]
    fn shortcuts_view_renders_empty_capture_prompt_and_empty_scope() {
        let settings = crate::persist::Settings::default();
        let keymap = Keymap::from_settings(&settings.keybindings, &settings.key_surfaces);
        let rows = build_shortcut_rows(&keymap, &settings, Scope::Session, "");
        let mut view = ShortcutsViewState {
            scope: Scope::Session,
            capturing: Some((Scope::Session, KeyCommand::Search)),
            ..Default::default()
        };
        let ctx = test_context();
        let p = Palette::dark();
        let output = ctx.run_ui(input(), |ui| {
            shortcuts_view(ui, &p, &mut view, &rows);
        });
        let texts = shape_texts(&output.shapes);
        output.drop_without_applying_deltas();
        assert!(texts.iter().any(|text| text == "Press keys…"));

        let empty_rows = build_shortcut_rows(&keymap, &settings, Scope::Extension, "");
        let mut empty_view = ShortcutsViewState {
            scope: Scope::Extension,
            ..Default::default()
        };
        let output = ctx.run_ui(input(), |ui| {
            shortcuts_view(ui, &p, &mut empty_view, &empty_rows);
        });
        let texts = shape_texts(&output.shapes);
        output.drop_without_applying_deltas();
        assert!(
            texts
                .iter()
                .any(|text| text.contains("No commands in this scope yet."))
        );
    }
}

fn text_link(ui: &mut Ui, p: &Palette, label: &str, url: &str, icon: Icon) {
    let font = theme::font(theme::TEXT_META);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), font, p.fg_muted);
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(galley.size().x + 22.0, 20.0), Sense::click());
    crate::widgets::pointer(ui, &response);
    let color = if response.hovered() { p.fg } else { p.fg_muted };
    icons::paint(
        ui,
        icon,
        Rect::from_center_size(
            Pos2::new(rect.left() + 7.0, rect.center().y),
            Vec2::splat(14.0),
        ),
        color,
    );
    ui.painter().galley(
        Pos2::new(rect.left() + 16.0, rect.center().y - galley.size().y / 2.0),
        galley,
        color,
    );
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if response.clicked() {
        let _ = open::that(url);
    }
}

fn about(ui: &mut Ui, app: &mut RustChamber, p: &Palette) {
    page_header(ui, p, "About", "Version, links, and build details.");
    if app.policy.is_present() {
        policy_section(ui, p, &app.policy);
    }
    section(ui, p, "", "", None, false, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 16.0;
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(48.0), Sense::hover());
            let corner = CornerRadius::same(theme::radius::XL);
            ui.painter().rect_filled(rect, corner, p.bg_soft);
            ui.painter().rect_stroke(
                rect,
                corner,
                Stroke::new(theme::BORDER, p.edge_color()),
                egui::StrokeKind::Inside,
            );
            logo::paint(ui.painter(), rect.shrink(10.0), p.primary);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(16.0, 4.0);
                ui.label(
                    RichText::new("RustChamber")
                        .font(theme::font_semibold(theme::TEXT_UI_HEADER))
                        .color(p.fg),
                );
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 16.0;
                    text_link(
                        ui,
                        p,
                        "Source",
                        env!("CARGO_PKG_REPOSITORY"),
                        Icon::ArrowUpRight,
                    );
                    text_link(
                        ui,
                        p,
                        "OpenCode docs",
                        "https://opencode.ai/docs",
                        Icon::ArrowUpRight,
                    );
                });
                ui.add_space(6.0);
                if widgets::button(
                    ui,
                    "Take the tour",
                    Some(Icon::Spark),
                    widgets::ButtonVariant::Outline,
                    widgets::ButtonSize::Sm,
                    p,
                )
                .clicked()
                {
                    app.ui.show_settings = false;
                    crate::tour::open(app, true);
                }
            });
        });
    });
    let opencode = app
        .model
        .server
        .as_ref()
        .map(|server| server.version.clone())
        .unwrap_or_else(|| "Unknown".into());
    section(ui, p, "Privacy and audit", "", None, true, |ui| {
        value_row(ui, p, "Telemetry", "Off");
        value_row(ui, p, "Requests", "Direct to your providers");
        let data = crate::persist::path()
            .and_then(|path| path.parent().map(home_relative))
            .unwrap_or_else(|| "unavailable".into());
        value_row(ui, p, "Local data", &data);
        ui.add_space(8.0);
        muted(
            ui,
            p,
            "Nothing leaves this machine except the requests your configured providers receive.",
        );
    });
    section(ui, p, "", "", None, true, |ui| {
        value_row(ui, p, "Version", crate::update::app_version());
        value_row(ui, p, "OpenCode version", &opencode);
        value_row(ui, p, "UI toolkit", "egui 0.37");
        value_row(
            ui,
            p,
            "Platform",
            &format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
        );
        let settings_path = crate::persist::path()
            .map(|path| home_relative(&path))
            .unwrap_or_else(|| "unavailable".into());
        value_row(ui, p, "Settings file", &settings_path);
        ui.add_space(12.0);
        if app.updates.is_flatpak() {
            let id = app
                .updates
                .flatpak_id()
                .unwrap_or_else(|| "dev.rustchamber.RustChamber".into());
            ui.label(
                RichText::new(format!(
                    "Updates are managed by Flathub. Run `flatpak update {id}` or use your software center."
                ))
                .font(theme::font(theme::TEXT_META))
                .color(p.fg_muted),
            );
        } else {
            ui.horizontal(|ui| {
                if widgets::button(
                    ui,
                    "Check for updates",
                    Some(Icon::Refresh),
                    widgets::ButtonVariant::Outline,
                    widgets::ButtonSize::Sm,
                    p,
                )
                .clicked()
                {
                    app.check_for_updates();
                }
                if let Some(info) = app.updates.available() {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new(format!("Version {} is available", info.version))
                            .font(theme::font(theme::TEXT_META))
                            .color(p.blue),
                    );
                } else if app.updates.snapshot().phase == rchamber_update::Phase::Checking {
                    ui.add_space(8.0);
                    widgets::spinner(ui, 13.0, p.fg_muted);
                    ui.label(
                        RichText::new("Checking…")
                            .font(theme::font(theme::TEXT_META))
                            .color(p.fg_muted),
                    );
                } else if app.updates.snapshot().phase == rchamber_update::Phase::Idle
                    && app.updates.snapshot().error.is_none()
                {
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("Up to date")
                            .font(theme::font(theme::TEXT_META))
                            .color(p.fg_muted),
                    );
                }
            });
        }
        if let Some(error) = app.updates.snapshot().error.clone() {
            ui.add_space(6.0);
            ui.label(
                RichText::new(error.lines().next().unwrap_or(&error))
                    .font(theme::font(theme::TEXT_META))
                    .color(p.error_text),
            );
        }
    });
    section(ui, p, "Diagnostics", "", None, true, |ui| {
        muted(
            ui,
            p,
            "Copies app, OS, and server versions, the connection kind with a redacted URL, the config folder, the search index summary, and the last 40 log lines. Passwords, tokens, and URL credentials are redacted. Works offline and while disconnected.",
        );
        ui.add_space(10.0);
        if widgets::button(
            ui,
            "Copy diagnostics",
            Some(Icon::Copy),
            widgets::ButtonVariant::Outline,
            widgets::ButtonSize::Sm,
            p,
        )
        .clicked()
        {
            let input = diagnostics_input(app);
            let text = diagnostics::build_diagnostics(&input);
            ui.ctx().copy_text(text);
            app.model
                .toast(ToastKind::Success, "Diagnostics copied to the clipboard.");
        }
    });
}

fn policy_section(ui: &mut Ui, p: &Palette, policy: &rchamber_trust::Policy) {
    section(ui, p, "Managed policy", "", None, true, |ui| {
        ui.horizontal(|ui| {
            let badge = match &policy.organization {
                Some(organization) if policy.is_valid() => format!("Managed by {organization}"),
                _ if policy.is_valid() => "Managed policy active".into(),
                _ => "Managed policy invalid (fail-closed)".into(),
            };
            widgets::tag_chip(ui, &badge, p);
        });
        ui.add_space(8.0);
        if let Some(source) = &policy.source {
            value_row(ui, p, "Policy file", &source.display().to_string());
        }
        if let Some(error) = &policy.error {
            ui.add_space(6.0);
            ui.label(
                RichText::new(error)
                    .font(theme::font(theme::TEXT_META))
                    .color(p.error_text),
            );
            return;
        }
        if let Some(allow) = policy.allow_network {
            value_row(
                ui,
                p,
                "Network connections",
                if allow { "Allowed" } else { "Blocked" },
            );
        }
        if let Some(allow) = policy.allow_ssh {
            value_row(
                ui,
                p,
                "SSH connections",
                if allow { "Allowed" } else { "Blocked" },
            );
        }
        if let Some(allow) = policy.allow_local_extensions {
            value_row(
                ui,
                p,
                "Folder/archive extensions",
                if allow { "Allowed" } else { "Blocked" },
            );
        }
        if let Some(list) = &policy.allowed_extensions {
            let text = if list.is_empty() {
                "No extensions allowed".to_string()
            } else {
                list.join(", ")
            };
            value_row(ui, p, "Allowed extensions", &text);
        }
        if let Some(binary) = &policy.opencode_binary {
            value_row(ui, p, "Pinned OpenCode binary", binary);
        }
        ui.add_space(8.0);
        muted(
            ui,
            p,
            "This read-only policy file locks the matching controls. Invalid or unreadable policy files fail closed for network, SSH and extensions.",
        );
    });
}

fn diagnostics_input(app: &RustChamber) -> diagnostics::DiagnosticsInput {
    let (connection_kind, connection_target) =
        if let Some(connection) = app.model.connections.active_connection() {
            let kind = match connection.kind {
                ConnectionKind::Endpoint => "Saved HTTP endpoint",
                ConnectionKind::Ssh => "Saved SSH host",
            };
            let target = match connection.kind {
                ConnectionKind::Endpoint => Some(connection.endpoint.clone()),
                ConnectionKind::Ssh => Some(connection.ssh.clone()),
            };
            (format!("{kind} ({})", connection.display_name()), target)
        } else if let Some(connection) = app
            .model
            .boot
            .outcome
            .as_ref()
            .and_then(|outcome| outcome.connection.as_ref())
        {
            let kind = match connection.kind {
                ConnectionKind::Endpoint => "Saved HTTP endpoint",
                ConnectionKind::Ssh => "Saved SSH host",
            };
            let target = connection
                .endpoint
                .clone()
                .or_else(|| connection.ssh.clone());
            (format!("{kind} ({})", connection.name), target)
        } else {
            ("Managed local server".to_string(), None)
        };
    let connection_state = match &app.model.connection {
        Connection::Ready => "Ready".to_string(),
        Connection::Connecting => "Connecting".to_string(),
        Connection::Reconnecting(reason) => format!("Reconnecting: {reason}"),
        Connection::Failed(reason) => format!("Failed: {reason}"),
        Connection::Disconnected => "Disconnected".to_string(),
    };
    let status = &app.model.search_status;
    let size_label = if status.size_bytes < 1024 {
        format!("{} B", status.size_bytes)
    } else if status.size_bytes < 1024 * 1024 {
        format!("{:.1} KB", status.size_bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", status.size_bytes as f64 / (1024.0 * 1024.0))
    };
    let mut index_summary = format!(
        "{} sessions, {} messages, {}",
        status.sessions, status.messages, size_label
    );
    if status.indexing {
        index_summary.push_str(&format!(" (indexing {}/{})", status.done, status.total));
    }
    diagnostics::DiagnosticsInput {
        app_version: crate::update::app_version().to_string(),
        os: format!("{} {}", std::env::consts::OS, std::env::consts::ARCH),
        server_version: app
            .model
            .server
            .as_ref()
            .map(|server| server.version.clone()),
        connection_kind,
        connection_target,
        connection_state,
        config_dir: crate::os_integration::config_dir()
            .map(|dir| dir.to_string_lossy().to_string()),
        index_summary: Some(index_summary),
        log_lines: diagnostics::recent_log_lines(),
    }
}

#[cfg(test)]
mod tests {
    use super::{Group, NAV_WIDTH, PAGES, Section, nav_pages, nav_rank, nav_title, shortcut};

    #[test]
    fn settings_sidebar_uses_the_mock_width() {
        assert_eq!(NAV_WIDTH, 248.0);
    }

    #[test]
    fn compute_lands_after_appearance_without_shifting_extensions() {
        assert_eq!(PAGES.len(), 19);
        assert_eq!(PAGES[5].section, Section::Extensions);
        assert!(PAGES.iter().any(|page| page.section == Section::Compute));
        assert!(
            PAGES
                .iter()
                .any(|page| page.section == Section::Integrations)
        );
        assert!(PAGES.iter().any(|page| page.section == Section::Voice));
        let order: Vec<Section> = nav_pages(Group::General)
            .iter()
            .map(|page| page.section)
            .collect();
        assert_eq!(order[0], Section::General);
        assert_eq!(order[1], Section::Appearance);
        assert_eq!(order[2], Section::Compute);
        assert!(nav_rank(Section::Compute) < nav_rank(Section::Shortcuts));
        let page = PAGES
            .iter()
            .find(|page| page.section == Section::Compute)
            .expect("usage page");
        assert_eq!(page.label, "Usage & Stats");
        assert!(super::matches(page, "tokens"));
        assert!(super::matches(page, "quota"));
        assert!(super::matches(page, "stats"));
    }

    #[test]
    fn nav_titles_follow_the_mock_copy() {
        assert_eq!(nav_title(Section::General), "General & OpenCode Server");
        assert_eq!(nav_title(Section::Appearance), "Appearance & Theme Engine");
        assert_eq!(nav_title(Section::Compute), "Usage & Stats");
        assert_eq!(nav_title(Section::Shortcuts), "Shortcuts & Keymap");
        assert_eq!(nav_title(Section::Extensions), "Extensions (Lua 5.4)");
    }

    #[test]
    fn filtered_settings_search_opens_the_matching_section() {
        for (query, expected) in [
            ("accessibility", Section::Accessibility),
            ("editor", Section::Editor),
            ("import", Section::Transfer),
            ("mcp", Section::Integrations),
            ("integrations", Section::Integrations),
            ("voice", Section::Voice),
            ("read aloud", Section::Voice),
            ("quake", Section::Desktop),
        ] {
            let results = super::search_results(query);
            assert!(!results.is_empty(), "{query} returned no pages");
            assert!(
                results.iter().all(|page| super::matches(page, query)),
                "{query} returned a non-matching page"
            );
            let index = results
                .iter()
                .position(|page| page.section == expected)
                .unwrap_or_else(|| panic!("{query} did not match {expected:?}"));
            assert_eq!(
                super::search_result_section(&results, index),
                Some(expected),
                "{query} activated the wrong section"
            );
        }
    }

    #[test]
    fn shortcut_puts_each_modifier_in_its_own_cap() {
        let keys = shortcut(&["mod", "shift"], "M");
        assert_eq!(keys.len(), 3);
        assert_eq!(keys[2], "M");
        assert_ne!(keys[0], keys[1]);
    }

    #[test]
    fn overlay_survives_idle_gap_and_resets_when_closed() {
        let ctx = eframe::egui::Context::default();
        let mut first = super::ensure_open(&ctx, 1.0);
        assert!(first.open);
        assert_eq!(first.opened_at, 1.0);
        first.search = "theme".into();
        ctx.data_mut(|data| data.insert_temp(super::overlay_id(), first));

        // Reading Settings while idle (or on a slow frame) must not reset state.
        let after_idle = super::ensure_open(&ctx, 5.0);
        assert!(after_idle.open);
        assert_eq!(after_idle.opened_at, 1.0);
        assert_eq!(after_idle.search, "theme");

        super::reset(&ctx);
        let reopened = super::ensure_open(&ctx, 6.0);
        assert!(reopened.open);
        assert_eq!(reopened.opened_at, 6.0);
        assert!(reopened.search.is_empty());
    }

    #[test]
    fn same_path_ignores_trailing_separators() {
        assert!(super::same_path("/work/project", "/work/project/"));
        assert!(super::same_path("/work/project/", "/work/project"));
        assert!(!super::same_path("/work/project", "/work/other"));
        assert!(!super::same_path("/", ""));
        #[cfg(windows)]
        assert!(super::same_path(r"C:\work\project", r"C:\work\project\"));
    }

    #[test]
    fn home_relative_shows_home_and_nested_folders() {
        let Some(home) = directories::BaseDirs::new().map(|base| base.home_dir().to_path_buf())
        else {
            return;
        };
        assert_eq!(super::home_relative(&home), "~");
        assert_eq!(
            super::home_relative(&home.join("Documents").join("RustChamber")),
            "~/Documents/RustChamber"
        );
    }
}

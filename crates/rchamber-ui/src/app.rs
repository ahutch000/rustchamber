use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, Id, Layout, Margin, RichText, Sense, Stroke, Ui,
    Vec2,
};
use rchamber_api::models::ModelRef;
use rchamber_app::{
    Action, AppModel, Backend, BackendEvent, ConnectionDraft, ConnectionKind, LaunchConfig,
    SavedConnection, ToastKind,
};

use crate::changes;
use crate::chat;
use crate::context_panel;
use crate::home;
use crate::icons::{self, Icon};
use crate::markdown::Markdown;
use crate::motion::{self, Easing as Curve, Motion};
use crate::palette;
use crate::persist::Settings;
use crate::rail;
use crate::settings;
use crate::sidebar;
use crate::surfaces::{self, PanelZone, Surface, TabDrag};
use crate::theme::{self, Palette, ThemeMode};
use crate::theme_store;
use crate::widgets;

#[path = "header.rs"]
pub mod header;

const SIDEBAR_MIN: f32 = 248.0;
const SIDEBAR_MAX: f32 = 420.0;
const RAIL_WIDTH: f32 = 44.0;
pub(crate) const ZONE_MIN: f32 = 320.0;
const CHAT_MIN: f32 = 320.0;
const BOTTOM_MIN: f32 = 160.0;
const BOTTOM_CHAT_MIN: f32 = 200.0;
const ZONE_HANDLE: f32 = 8.0;
const BOTTOM_HANDLE: f32 = 8.0;
const DROP_TARGET_HEIGHT: f32 = 88.0;
const RESIZE_HANDLE: f32 = 3.0;
const TOAST_WIDTH: f32 = 356.0;
const TOAST_INSET: f32 = 24.0;
const TOAST_PAD_X: i8 = 14;
const TOAST_PAD_Y: i8 = 12;
const TOAST_EXIT_SECONDS: f32 = 0.110;
const SHELL_MS: f32 = crate::motion::COLUMN;
const HOVER_MS: f32 = crate::motion::HOVER;

pub const CHATS_TARGET: &str = "chats";

pub(crate) fn ease_shell(t: f32) -> f32 {
    crate::motion::ease_standard(t)
}

pub(crate) fn motion_time(ctx: &egui::Context, seconds: f32) -> f32 {
    crate::motion::duration_for(ctx, seconds)
}

fn resize_duration(dragging: bool, pointer_down: bool, time: f32) -> f32 {
    if dragging || pointer_down { 0.0 } else { time }
}

pub(crate) fn hover_amount(ctx: &egui::Context, id: Id, hovered: bool) -> f32 {
    let time = motion_time(ctx, HOVER_MS);
    if time == 0.0 {
        return if hovered { 1.0 } else { 0.0 };
    }
    ctx.animate_bool_with_time(id, hovered, time)
}

pub(crate) fn menu_popup(
    ctx: &egui::Context,
    anchor: &egui::Response,
    id: Id,
    open: &mut bool,
    p: &Palette,
    gap: f32,
    add_contents: impl FnOnce(&mut Ui, f32),
) -> Option<egui::Response> {
    let Some(t) = motion::popup(ctx, id.with("popup"), *open) else {
        menu_nav_clear(ctx, id);
        *open = false;
        return None;
    };
    let mut held = true;
    let shown = egui::Popup::from_response(anchor)
        .id(id)
        .open_bool(&mut held)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .frame(theme::popover_frame_t(p, t.opacity))
        .gap(gap)
        .show(|ui| {
            ui.set_opacity(t.opacity);
            add_contents(ui, t.opacity);
        });
    if let Some(inner) = &shown {
        let rect = inner.response.rect;
        let pivot = egui::pos2(rect.center().x, rect.top());
        let transform =
            egui::emath::TSTransform::new(pivot.to_vec2() * (1.0 - t.scale) + t.offset, t.scale);
        ctx.transform_layer_shapes_after_rounding(inner.response.layer_id, transform);
    }
    if !held {
        *open = false;
    }
    shown.map(|inner| inner.response)
}

#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct MenuNav {
    pub index: Option<usize>,
    pub moved: bool,
}

pub(crate) fn menu_nav(
    ctx: &egui::Context,
    id: Id,
    open: bool,
    len: usize,
    text_field: bool,
) -> MenuNav {
    let index_id = id.with("nav-index");
    if !open || len == 0 {
        ctx.data_mut(|data| data.remove::<usize>(index_id));
        return MenuNav::default();
    }
    if ctx.text_edit_focused() && !text_field {
        return MenuNav {
            index: ctx.data(|data| data.get_temp::<usize>(index_id)),
            moved: false,
        };
    }
    let plain = ctx.input(|input| !input.modifiers.any());
    let (down, up, home, end) = ctx.input(|input| {
        (
            plain && input.key_pressed(egui::Key::ArrowDown),
            plain && input.key_pressed(egui::Key::ArrowUp),
            plain && input.key_pressed(egui::Key::Home),
            plain && input.key_pressed(egui::Key::End),
        )
    });
    let mut index = ctx.data(|data| data.get_temp::<usize>(index_id));
    let mut moved = false;
    if down {
        index = Some(index.map_or(0, |value| (value + 1) % len));
        moved = true;
    } else if up {
        index = Some(index.map_or(len - 1, |value| (value + len - 1) % len));
        moved = true;
    } else if home {
        index = Some(0);
        moved = true;
    } else if end {
        index = Some(len - 1);
        moved = true;
    }
    if moved {
        ctx.memory_mut(|memory| memory.move_focus(egui::FocusDirection::None));
    }
    let index = index.map(|value| value.min(len - 1));
    if let Some(value) = index {
        ctx.data_mut(|data| data.insert_temp(index_id, value));
    }
    MenuNav { index, moved }
}

pub(crate) fn menu_nav_reset(ctx: &egui::Context, id: Id) {
    ctx.data_mut(|data| {
        data.remove::<usize>(id.with("nav-index"));
        data.remove::<String>(id.with("nav-query"));
    });
}

pub(crate) fn menu_nav_focus(ctx: &egui::Context, id: Id, open: bool, items: &[egui::Response]) {
    let ids: Vec<Id> = items.iter().map(|item| item.id).collect();
    ctx.data_mut(|data| data.insert_temp(id.with("nav-items"), ids.clone()));
    let nav = menu_nav(ctx, id, open, ids.len(), false);
    let Some(index) = nav.index else {
        return;
    };
    if nav.moved {
        let target = ids[index];
        if ctx.memory(|memory| memory.focused()) != Some(target) {
            ctx.memory_mut(|memory| memory.request_focus(target));
        }
        return;
    }
    if ctx.input(|input| input.pointer.delta() != egui::Vec2::ZERO)
        && let Some(focused) = ctx.memory(|memory| memory.focused())
        && ids.contains(&focused)
    {
        ctx.memory_mut(|memory| memory.surrender_focus(focused));
        ctx.data_mut(|data| data.remove::<usize>(id.with("nav-index")));
    }
}

fn menu_nav_clear(ctx: &egui::Context, id: Id) {
    let focused = ctx.memory(|memory| memory.focused());
    let ids = ctx.data(|data| data.get_temp::<Vec<Id>>(id.with("nav-items")));
    if let (Some(focused), Some(ids)) = (focused, ids)
        && ids.contains(&focused)
    {
        ctx.memory_mut(|memory| memory.surrender_focus(focused));
    }
    ctx.data_mut(|data| {
        data.remove::<Vec<Id>>(id.with("nav-items"));
        data.remove::<usize>(id.with("nav-index"));
    });
}

pub(crate) fn edge(p: &Palette) -> Color32 {
    p.border
}

fn toast_ring_sweep(age: f32, lifetime: f32) -> f32 {
    if lifetime <= 0.0 {
        return 0.0;
    }
    (1.0 - (age / lifetime).clamp(0.0, 1.0)) * std::f32::consts::TAU
}

fn fade(color: Color32, factor: f32) -> Color32 {
    let [r, g, b, a] = color.to_srgba_unmultiplied();
    Color32::from_rgba_unmultiplied(r, g, b, (a as f32 * factor.clamp(0.0, 1.0)) as u8)
}

#[derive(Clone, Copy)]
struct ShellLayout {
    sidebar: f32,
    rail: f32,
    zone: f32,
    chat: f32,
}

fn zone_ceiling(available: f32) -> f32 {
    (available - CHAT_MIN).max(ZONE_MIN)
}

fn bottom_ceiling(body_height: f32) -> f32 {
    (body_height - BOTTOM_CHAT_MIN).max(BOTTOM_MIN)
}

fn solve_layout(
    width: f32,
    sidebar_open: bool,
    has_workspace: bool,
    zone_open: bool,
    sidebar_width: f32,
    zone_width: f32,
) -> ShellLayout {
    let rail = if has_workspace { RAIL_WIDTH } else { 0.0 };
    let row = (width - rail).max(0.0);
    let zone_max = (row - CHAT_MIN).max(0.0);
    let zone = if zone_open {
        zone_width.min(zone_max).max(0.0)
    } else {
        0.0
    };
    let full = sidebar_width.clamp(SIDEBAR_MIN, SIDEBAR_MAX);
    let sidebar = if sidebar_open && row - zone - full >= CHAT_MIN {
        full
    } else {
        0.0
    };
    let chat = (row - zone - sidebar).max(0.0);
    ShellLayout {
        sidebar,
        rail,
        zone,
        chat,
    }
}

fn expanded_layout(width: f32, rail: f32, sidebar_open: bool, sidebar_width: f32) -> (f32, f32) {
    let row = (width - rail).max(0.0);
    let mut sidebar = if sidebar_open {
        sidebar_width.clamp(SIDEBAR_MIN, SIDEBAR_MAX)
    } else {
        0.0
    };
    if sidebar > 0.0 && row - sidebar < ZONE_MIN {
        sidebar = 0.0;
    }
    (sidebar, (row - sidebar).max(0.0))
}

fn expanded_bottom_height(body_height: f32) -> f32 {
    body_height.max(0.0)
}

#[cfg(test)]
fn zone_card_fill(p: &Palette) -> Color32 {
    if p.dark {
        p.bg_soft
    } else {
        p.mix(p.bg_soft, p.bg, 0.5)
    }
}

fn connect_link_save_allowed(status: &rchamber_api::ProbeStatus) -> bool {
    matches!(
        status,
        rchamber_api::ProbeStatus::Ok { .. }
            | rchamber_api::ProbeStatus::UpdateRecommended { .. }
            | rchamber_api::ProbeStatus::Auth
    )
}

fn connect_link_probe_message(status: &rchamber_api::ProbeStatus, has_token: bool) -> String {
    match status {
        rchamber_api::ProbeStatus::Ok { latency_ms } => {
            format!("Server answered as a compatible OpenCode server in {latency_ms} ms.")
        }
        rchamber_api::ProbeStatus::UpdateRecommended { version } => format!(
            "Server answered with OpenCode {version}; RustChamber targets OpenCode 2.0 and recommends updating."
        ),
        rchamber_api::ProbeStatus::Auth => {
            if has_token {
                "The server still asks for authentication; the token in this link may be wrong or expired.".into()
            } else {
                "The server asks for a password or token, but this link does not include one. You can save it and add credentials when editing the connection.".into()
            }
        }
        rchamber_api::ProbeStatus::Incompatible { version } => format!(
            "The server reports OpenCode {version}, which this app cannot use. Saving is disabled."
        ),
        rchamber_api::ProbeStatus::WrongService => {
            "Something answered, but it is not an OpenCode server. Saving is disabled.".into()
        }
        rchamber_api::ProbeStatus::Unreachable { reason } => format!(
            "Could not reach the server: {reason}. Saving is disabled; check the address and try again."
        ),
    }
}

fn connect_link_field(ui: &mut egui::Ui, p: &Palette, label: &str, value: &str) {
    ui.horizontal(|ui| {
        ui.add_sized(
            [104.0, 18.0],
            egui::Label::new(
                RichText::new(label)
                    .font(theme::font_medium(11.5))
                    .color(p.fg_muted),
            ),
        );
        ui.add(
            egui::Label::new(
                RichText::new(value)
                    .font(theme::font_mono(11.5))
                    .color(p.fg),
            )
            .wrap(),
        );
    });
}

/// A pending `rchamber://connect` confirmation. The link's token, if any, is
/// kept only in memory for the probe/save flow and is never displayed.
#[derive(Clone)]
pub struct PendingConnectLink {
    pub link: rchamber_ext::ConnectLink,
    pub probe_request: u64,
}

#[derive(Clone)]
pub struct ConnectionDialogState {
    pub id: Option<String>,
    pub kind: ConnectionKind,
    pub name: String,
    pub value: String,
    pub remote_directory: String,
    pub password: String,
}

impl ConnectionDialogState {
    pub fn add(kind: ConnectionKind) -> Self {
        Self {
            id: None,
            kind,
            name: String::new(),
            value: String::new(),
            remote_directory: String::new(),
            password: String::new(),
        }
    }

    pub fn edit(connection: &SavedConnection) -> Self {
        Self {
            id: Some(connection.id.clone()),
            kind: connection.kind,
            name: connection.name.clone(),
            value: if connection.is_ssh() {
                connection.ssh.clone()
            } else {
                connection.endpoint.clone()
            },
            remote_directory: connection.remote_directory.clone(),
            password: connection.password.clone().unwrap_or_default(),
        }
    }
}

#[derive(Default)]
pub struct UiState {
    pub show_settings: bool,
    pub show_changes: bool,
    pub surface: Surface,
    pub zone: PanelZone,
    pub context_open: bool,
    pub expanded: bool,
    pub zone_width: f32,
    pub sidebar_collapsed: bool,
    pub sidebar_folded_by_zone: bool,
    pub sidebar_exposure: f32,
    pub sidebar_dragging: bool,
    pub zone_dragging: bool,
    pub bottom_dragging: bool,
    pub bottom_open: bool,
    pub bottom_height: f32,
    pub bottom_exposure: f32,
    pub palette_open: bool,
    pub palette_query: String,
    pub palette_index: usize,
    pub model_menu: bool,
    pub agent_menu: bool,
    pub header_menu: bool,
    pub session_menu: Option<String>,
    pub rename: Option<(String, String)>,
    pub model_query: String,
    pub expanded_model: Option<String>,
    pub home_model: Option<ModelRef>,
    /// Explicit model picked in the walkthrough view; falls back to settings
    /// and the active session when unset.
    pub walkthrough_model: Option<ModelRef>,
    pub home_agent: Option<String>,
    pub home_draft: String,
    pub home_project: Option<String>,
    pub home_project_menu: bool,
    pub home_project_query: String,
    pub home_allow_all: bool,
    pub home_session: bool,
    pub focus_home_composer: bool,
    pub connection_dialog: Option<ConnectionDialogState>,
    pub confirm_remove_connection: Option<String>,
    pub search_open: bool,
    pub session_search: String,
    pub sidebar_menu: bool,
    pub more_menu: bool,
    pub attach_menu: bool,
    pub focus_search: bool,
    pub show_all_projects: HashSet<String>,
    pub in_progress_show_all: bool,
    pub chats_show_all: bool,
    pub timeline_show_all: bool,
    pub search_show_all: bool,
    pub project_menu: Option<String>,
    pub select_mode: bool,
    pub selected_sessions: HashSet<String>,
    pub archive_open: bool,
    pub customize_sections: bool,
    pub confirm_delete: Option<String>,
    pub confirm_delete_bulk: Vec<String>,
    pub confirm_archive_all: Option<String>,
    pub confirm_close_project: Option<String>,
    pub project_rename: Option<(String, String)>,
    pub new_folder: Option<String>,
    pub new_folder_name: String,
    pub folder_rename: Option<(String, String)>,
    pub confirm_delete_folder: Option<String>,
    pub folder_menu: Option<String>,
    pub move_to_folder: Option<String>,
    pub move_folder_name: String,
    pub show_all_folders: HashSet<String>,
    pub add_project: crate::add_project::State,
    pub extension_panel: Option<String>,
    pub extension_widths: HashMap<String, f32>,
    pub extension_user_widths: HashSet<String>,
    pub pending_extension_install: Option<rchamber_ext::InstallLink>,
    pub pending_connect_link: Option<crate::app::PendingConnectLink>,
    pub connect_probe_request: u64,
    pub theme_import_error: Option<String>,
    pub theme_import_notice: Option<String>,
    pub extension_path: String,
    pub extension_approval: Option<String>,
    pub extension_remove: Option<String>,
    pub extension_logs: HashSet<String>,
    pub extension_store_query: String,
    pub extension_store_requested: bool,
    pub first_run: crate::first_run::State,
    pub tour: crate::tour::State,
    /// Cross-session triage overview and its cleanup confirmation.
    pub overview_open: bool,
    pub overview_selected: HashSet<String>,
    pub overview_confirm: Option<crate::overview::CleanupConfirm>,
    /// Index into the cross-session pending-ask dock.
    pub pending_dock_index: usize,
    /// Message timeline dialog state (open flag and selected row index).
    pub timeline_open: bool,
    pub timeline_index: usize,
    /// Message id the transcript should scroll to on the next frame.
    pub timeline_target: Option<String>,
    /// Export dialog: session being exported and the reasoning toggle.
    pub export_dialog: Option<String>,
    pub export_include_reasoning: bool,
    /// Pinned list dialogs: new list for a session, rename, and open menu.
    pub new_pinned_list: Option<String>,
    pub new_pinned_list_name: String,
    pub pinned_list_rename: Option<(String, String)>,
    pub pinned_list_menu: Option<String>,
    /// Revert confirmation in the timeline dialog.
    pub revert_confirm: Option<crate::chat::RevertConfirm>,
    /// Worktree dialog, archive confirmation and command editor state.
    pub worktrees: crate::worktrees::WorktreeUi,
    /// Parallel run launch/overview/fusion state.
    pub runs: crate::runs::RunsUi,
    /// Scheduled tasks list/editor and loop approval state.
    pub schedule: crate::schedule::ScheduleUi,
    /// Session goal dialog state.
    pub goals: crate::goals::GoalUi,
    /// Integrations page filter, consent sheet and trust prompt state.
    pub integrations: crate::settings_integrations::IntegrationsUi,
    /// Temporarily show the terminal panel in a worktree directory (setup or
    /// teardown commands). Cleared when the panel closes or the session changes.
    pub terminal_cwd_override: Option<String>,
    /// Sessions that already showed their one-time running cost notice.
    pub cost_notice_seen: HashSet<String>,
}

impl UiState {
    pub fn zone_width_for(&self, surface: Surface) -> f32 {
        if surface == Surface::Extension
            && let Some(id) = self.extension_panel.as_ref()
            && let Some(width) = self.extension_widths.get(id)
        {
            return *width;
        }
        self.zone_width
    }
}

pub struct RustChamber {
    pub model: AppModel,
    pub backend: Backend,
    pub updates: crate::update::UpdateCenter,
    pub settings: Settings,
    pub palette: Palette,
    pub ui: UiState,
    /// Local lead-lite store (lead briefs, child mapping, declined suggestions).
    pub leads: rchamber_app::LeadStore,
    pub md: Markdown,
    system_theme: crate::system_theme::SystemTheme,
    system_dark: bool,
    legacy_theme: ThemeMode,
    legacy_scale: f32,
    started: std::time::Instant,
    frames: u64,
    screenshot_taken: bool,
    last_draft_save: f64,
    auto_open: bool,
    extension_theme: String,
    extension_locale: String,
    last_active_project: Option<String>,
    last_viewer_selection: Option<String>,
    pub os: crate::os_integration::State,
    pub policy: rchamber_trust::Policy,
    pub voice: crate::voice::VoiceRuntime,
    pub quick_chat: crate::quick_chat::State,
}

/// Returns the action to send when the viewer selection JSON published by the
/// files panel differs from the snapshot the backend already holds. Invalid
/// JSON is treated as no selection so stale text never reaches extensions.
pub(crate) fn viewer_selection_action(
    last: &mut Option<String>,
    current: Option<String>,
) -> Option<Action> {
    if *last == current {
        return None;
    }
    *last = current.clone();
    let value = current.and_then(|json| serde_json::from_str::<serde_json::Value>(&json).ok());
    Some(Action::SetViewerSelection(value))
}

impl RustChamber {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        crate::perf::startup_begin();
        egui_extras::install_image_loaders(&cc.egui_ctx);
        theme::install_fonts(&cc.egui_ctx);
        let mut settings = Settings::load();
        crate::perf::startup_checkpoint("settings_loaded");
        let policy = rchamber_trust::Policy::load();
        for line in policy.override_summary() {
            if policy.error.is_some() {
                tracing::warn!(target: "rchamber_ui::policy", "{line}");
            } else {
                tracing::info!(target: "rchamber_ui::policy", "{line}");
            }
        }
        if let Some(pinned) = &policy.opencode_binary {
            settings.opencode_binary = Some(pinned.clone());
        }
        let system_dark = matches!(cc.egui_ctx.system_theme(), Some(egui::Theme::Dark));
        let migrated = settings.theme_migrated;
        settings.resolve_theme_migration(system_dark);
        if migrated {
            settings.appearance.ui_scale = settings.ui_scale;
        }
        if let Ok(theme) = std::env::var("RCHAMBER_THEME") {
            match theme.as_str() {
                "dark" => {
                    settings.theme = ThemeMode::Dark;
                    settings.appearance.brightness = 0.0;
                }
                "light" => {
                    settings.theme = ThemeMode::Light;
                    settings.appearance.brightness = 1.0;
                }
                _ => {
                    settings.theme = ThemeMode::System;
                    settings.appearance.brightness = if system_dark { 0.0 } else { 1.0 };
                }
            }
        }
        settings.appearance.normalize();
        let legacy_theme = settings.theme;
        let legacy_scale = settings.ui_scale;
        let mut palette = theme_store::palette_for(&settings.appearance);
        if let Some(accent) = settings.accent.as_deref().and_then(theme::accent_color) {
            palette = palette.with_accent(accent);
        }
        palette = crate::a11y::adjust_palette(palette, settings.high_contrast);
        theme::apply(&cc.egui_ctx, &palette);
        theme::apply_density(&cc.egui_ctx, settings.compact_density);
        theme::apply_typography(&cc.egui_ctx, &settings.appearance);
        crate::a11y::prepare(
            &cc.egui_ctx,
            settings.high_contrast,
            settings.reduce_motion || !settings.appearance.animated,
        );

        rchamber_app::vault::set_enabled(settings.vault_enabled);
        let mut model = AppModel::default();
        crate::perf::startup_checkpoint("model_ready");
        model.drafts = crate::persist::load_drafts();
        if model
            .connections
            .migrate_legacy(settings.endpoint.as_deref(), settings.password.as_deref())
        {
            settings.endpoint = None;
            settings.password = None;
            settings.save();
        }
        // A leftover legacy settings password (e.g. connections.json already
        // existed) is attached to the active/sole endpoint connection without a
        // saved password, never written to a dead keychain account.
        if let Some(legacy_password) = settings
            .password
            .clone()
            .filter(|password| !password.trim().is_empty())
        {
            let mut secrets = rchamber_app::ConnectionSecrets::load();
            let outcome = rchamber_app::adopt_legacy_settings_password(
                &mut model.connections,
                &mut secrets,
                rchamber_app::vault::keychain_store(),
                &legacy_password,
            );
            match outcome {
                rchamber_app::LegacySettingsSecretOutcome::Attached { placement, .. } => {
                    let saved_connections = model.connections.save();
                    let saved_secrets = secrets.save();
                    if saved_connections && saved_secrets {
                        if let rchamber_app::connections::SecretPlacement::InlinePlaintext {
                            reason,
                        } = placement
                        {
                            model.toast(
                                ToastKind::Warning,
                                format!(
                                    "Legacy server password kept in plaintext because {reason}."
                                ),
                            );
                        }
                        settings.password = None;
                        settings.save();
                    } else {
                        model.toast(
                            ToastKind::Warning,
                            "Could not save the legacy server password into a saved connection.",
                        );
                    }
                }
                rchamber_app::LegacySettingsSecretOutcome::Stale { reason } => {
                    tracing::warn!(%reason, "dropping stale legacy settings password");
                    settings.password = None;
                    settings.save();
                }
                rchamber_app::LegacySettingsSecretOutcome::None => {}
            }
        }
        for notice in rchamber_app::vault::take_notices() {
            model.toast(ToastKind::Warning, notice);
        }
        let workspace = std::env::var("RCHAMBER_WORKSPACE")
            .ok()
            .filter(|value| !value.is_empty())
            .or_else(crate::os_integration::launch_workspace)
            .or_else(|| settings.workspace.clone())
            .or_else(|| {
                std::env::current_dir()
                    .ok()
                    .map(|p| p.to_string_lossy().to_string())
            });
        model.workspace = workspace.clone();
        let mut ui = UiState {
            bottom_height: settings.bottom_height.max(BOTTOM_MIN),
            zone_width: settings.zone_width.max(ZONE_MIN),
            sidebar_exposure: 1.0,
            bottom_exposure: 0.0,
            ..UiState::default()
        };
        if std::env::var("RCHAMBER_ZONE").is_ok_and(|value| value == "open") {
            ui.context_open = true;
        }
        if std::env::var("RCHAMBER_ZONE").is_ok_and(|value| value == "bottom") {
            ui.context_open = true;
            ui.zone = PanelZone::Bottom;
        }
        if let Ok(surface) = std::env::var("RCHAMBER_SURFACE") {
            ui.surface = match surface.as_str() {
                "files" => Surface::Files,
                "git" => Surface::Git,
                "changes" => Surface::Changes,
                "terminal" => Surface::Terminal,
                "context" => Surface::Context,
                "extension" => Surface::Extension,
                _ => Surface::Session,
            };
            if let Ok(panel) = std::env::var("RCHAMBER_EXTENSION_PANEL") {
                ui.extension_panel = Some(panel);
            }
            ui.context_open = true;
        }
        if std::env::var("RCHAMBER_OPEN_PALETTE").is_ok() {
            ui.palette_open = true;
        }
        if std::env::var("RCHAMBER_OPEN_SETTINGS").is_ok() {
            ui.show_settings = true;
            if let Some(page) = std::env::var("RCHAMBER_SETTINGS_PAGE")
                .ok()
                .and_then(|value| value.parse::<usize>().ok())
            {
                settings::open_page(&cc.egui_ctx, page);
            }
        }
        let initial_target = model
            .workspace_store
            .active_project_id
            .clone()
            .filter(|id| model.project_by_id(id).is_some())
            .or_else(|| {
                model
                    .workspace_projects()
                    .first()
                    .map(|project| project.id.clone())
            })
            .unwrap_or_else(|| CHATS_TARGET.to_string());
        ui.home_draft = model
            .workspace_store
            .new_session_drafts
            .get(&initial_target)
            .cloned()
            .unwrap_or_default();
        ui.home_project = Some(initial_target);
        ui.home_allow_all = false;
        if let Ok(draft) = std::env::var("RCHAMBER_DRAFT") {
            ui.home_draft = draft;
            model.composer_focus = true;
        }
        if std::env::var("RCHAMBER_FOCUS_COMPOSER").is_ok() {
            cc.egui_ctx
                .data_mut(|data| data.insert_temp(Id::unique("focus-composer-once"), true));
        }
        if std::env::var("RCHAMBER_OPEN_SEARCH").is_ok() {
            ui.search_open = true;
            ui.focus_search = true;
        }
        if std::env::var("RCHAMBER_OPEN_SCHEDULED").is_ok() {
            ui.schedule.dialog_open = true;
        }
        if let Ok(panel) = std::env::var("RCHAMBER_OPEN_ADD_PROJECT") {
            let projects = model
                .workspace_projects()
                .into_iter()
                .cloned()
                .collect::<Vec<_>>();
            ui.add_project.begin(workspace.as_deref(), &projects);
            ui.add_project.tab = match panel.as_str() {
                "clone" => crate::add_project::Tab::Clone,
                "projects" => crate::add_project::Tab::Projects,
                "opencode" => crate::add_project::Tab::Server(model.active_server_key()),
                _ => crate::add_project::Tab::Home,
            };
            if ui.add_project.tab == crate::add_project::Tab::Clone {
                ui.add_project.focus_clone = true;
            }
        }
        let ctx = cc.egui_ctx.clone();
        let wake = Arc::new(move || ctx.request_repaint()) as rchamber_app::Wake;
        let initial_workspace = workspace.clone();
        let (endpoint, password, ssh, ssh_directory) = {
            let keychain = rchamber_app::vault::keychain_store();
            let connection_secrets = rchamber_app::ConnectionSecrets::load();
            let blocked = model
                .connections
                .active_connection()
                .filter(|connection| match connection.kind {
                    rchamber_app::ConnectionKind::Endpoint => !policy.network_allowed(),
                    rchamber_app::ConnectionKind::Ssh => !policy.ssh_allowed(),
                })
                .map(|connection| connection.display_name());
            if let Some(name) = blocked {
                model.toast(
                    ToastKind::Warning,
                    format!(
                        "{name} is blocked by managed policy. Starting with the managed local server instead."
                    ),
                );
                (None, None, None, None)
            } else {
                match model.connections.active_connection() {
                    Some(connection) if connection.is_ssh() => (
                        None,
                        None,
                        Some(connection.ssh.clone()),
                        Some(if connection.remote_directory.trim().is_empty() {
                            ".".to_string()
                        } else {
                            connection.remote_directory.clone()
                        }),
                    ),
                    Some(connection) => (
                        Some(connection.endpoint.clone()),
                        rchamber_app::resolve_connection_password(
                            connection,
                            &connection_secrets,
                            keychain,
                        ),
                        None,
                        None,
                    ),
                    None => (None, None, None, None),
                }
            }
        };
        let config = LaunchConfig {
            workspace,
            endpoint,
            password,
            ssh,
            ssh_directory,
            opencode_binary: settings.opencode_binary.clone(),
            audit_enabled: settings.audit_enabled,
            housekeeping_model: settings.housekeeping_model.clone(),
            worktree_root: settings.worktree_root.clone(),
        };
        let backend = Backend::spawn(config, Arc::clone(&wake));
        crate::perf::startup_checkpoint("backend_spawned");
        backend.send(Action::SetTrackedProjects(model.tracked_projects()));
        let initial_project_id = initial_workspace
            .as_deref()
            .and_then(|directory| model.workspace_store.project_for_directory(directory))
            .map(|project| project.id.clone());
        backend.send(Action::SetActiveProjectContext {
            id: initial_project_id,
            directory: initial_workspace.clone(),
        });
        backend.send(Action::SetAuditEnabled(settings.audit_enabled));
        let theme_wake = Arc::clone(&wake);
        let system_theme = crate::system_theme::SystemTheme::spawn(move || theme_wake());
        let updates = crate::update::UpdateCenter::new(crate::update::app_version(), wake);
        let mut os = crate::os_integration::State::default();
        crate::os_integration::init(&cc.egui_ctx, &mut os, &settings);

        let mut this = Self {
            model,
            backend,
            updates,
            settings,
            palette,
            ui,
            leads: rchamber_app::LeadStore::load(),
            md: Markdown::default(),
            system_theme,
            system_dark,
            legacy_theme,
            legacy_scale,
            started: std::time::Instant::now(),
            frames: 0,
            screenshot_taken: false,
            last_draft_save: 0.0,
            auto_open: false,
            extension_theme: String::new(),
            extension_locale: String::new(),
            last_active_project: initial_workspace,
            last_viewer_selection: None,
            os,
            policy,
            voice: crate::voice::VoiceRuntime::default(),
            quick_chat: crate::quick_chat::State::default(),
        };
        if let Some(error) = this.policy.error.clone() {
            this.model.toast(ToastKind::Warning, error);
        }
        // Network Git operations that were still running when the app last
        // stopped are marked outcome_unknown so the Git panel can show the
        // banner. Nothing is retried automatically.
        match rchamber_git::JournalStore::open_default() {
            Ok(store) => {
                if let Err(error) = store.mark_interrupted_running() {
                    tracing::warn!(%error, "could not recover the Git operation journal");
                }
            }
            Err(error) => {
                tracing::debug!(%error, "Git operation journal unavailable at startup");
            }
        }
        crate::perf::startup_end();
        this
    }

    fn poll_events(&mut self, ctx: &egui::Context) {
        while let Ok(event) = self.backend.events.try_recv() {
            let connection_failed = matches!(
                &event,
                BackendEvent::Connection(rchamber_app::Connection::Failed(_))
            );
            crate::worktrees::on_event(ctx, self, &event);
            crate::runs::on_event(self, &event);
            self.model.apply(event);
            if connection_failed {
                self.ui.show_changes = false;
            }
        }
        self.updates.poll();
        if self.updates.take_open_request() {
            self.ui.show_settings = false;
            self.updates.open();
        }
        if self.model.workspace != self.last_active_project {
            self.last_active_project = self.model.workspace.clone();
            crate::surfaces::viewers::clear_current_selection(ctx);
            let discarded = crate::surfaces::files::reset_for_workspace(ctx);
            if discarded > 0 {
                self.model.toast(
                    ToastKind::Warning,
                    format!(
                        "Discarded unsaved edits in {discarded} {} after switching projects.",
                        if discarded == 1 { "file" } else { "files" }
                    ),
                );
            }
            let project_id = self
                .last_active_project
                .as_deref()
                .and_then(|directory| self.model.workspace_store.project_for_directory(directory))
                .map(|project| project.id.clone());
            self.backend.send(Action::SetActiveProjectContext {
                id: project_id,
                directory: self.last_active_project.clone(),
            });
        }
        for notice in rchamber_app::vault::take_notices() {
            self.model.toast(ToastKind::Warning, notice);
        }
    }

    fn sync_viewer_selection(&mut self, ctx: &egui::Context) {
        let current = crate::surfaces::viewers::current_selection_json(ctx);
        if let Some(action) = viewer_selection_action(&mut self.last_viewer_selection, current) {
            self.backend.send(action);
        }
    }

    pub fn apply_theme(&mut self, ctx: &egui::Context) {
        if self.settings.theme != self.legacy_theme {
            self.legacy_theme = self.settings.theme;
            self.settings.appearance.brightness = match self.settings.theme {
                ThemeMode::Dark => 0.0,
                ThemeMode::Light => 1.0,
                ThemeMode::System => {
                    if self.system_dark {
                        0.0
                    } else {
                        1.0
                    }
                }
            };
        }
        if (self.settings.ui_scale - self.legacy_scale).abs() > 0.0001 {
            self.legacy_scale = self.settings.ui_scale;
            self.settings.appearance.ui_scale = self.settings.ui_scale;
        }
        self.settings.appearance.normalize();
        let mut palette = theme_store::palette_for(&self.settings.appearance);
        if let Some(accent) = self
            .settings
            .accent
            .as_deref()
            .and_then(theme::accent_color)
        {
            palette = palette.with_accent(accent);
        }
        palette = crate::a11y::adjust_palette(palette, self.settings.high_contrast);
        self.palette = palette;
        theme::apply(ctx, &self.palette);
        theme::apply_density(ctx, self.settings.compact_density);
        theme::apply_typography(ctx, &self.settings.appearance);
        crate::a11y::prepare(
            ctx,
            self.settings.high_contrast,
            self.settings.reduce_motion || !self.settings.appearance.animated,
        );
    }

    pub fn open_session(&mut self, id: String) {
        let already_active = self.model.active_id() == Some(id.as_str());
        if already_active {
            return;
        }
        self.save_home_draft();
        self.ui.home_session = false;
        self.ui.terminal_cwd_override = None;
        let idle = self
            .model
            .sessions
            .iter()
            .find(|session| session.id == id)
            .and_then(|session| session.time.idle);
        if let Some(session) = self
            .model
            .sessions
            .iter()
            .find(|session| session.id == id)
            .cloned()
        {
            self.model.save_draft();
            let draft = self.model.drafts.get(&id).cloned().unwrap_or_default();
            let mut chat = rchamber_app::Chat::new(session);
            chat.draft = draft;
            self.model.active = Some(chat);
            self.ui.show_changes = false;
        }
        self.backend.send(Action::SelectSession(id.clone()));
        if let Some(idle) = idle {
            self.model.mark_viewed_local(&id, idle);
            self.backend.send(Action::MarkSessionViewed(id));
        }
    }

    pub fn set_session_pinned(&mut self, id: &str, pinned: bool) {
        self.model.set_pinned_local(id, pinned);
        self.backend.send(Action::SetSessionPinned {
            id: id.to_string(),
            pinned,
        });
    }

    pub fn begin_new_session(&mut self, project: Option<String>) {
        self.model.save_draft();
        self.save_home_draft();
        let target = project
            .or_else(|| {
                self.model.active.as_ref().and_then(|chat| {
                    self.model
                        .project_for_session(&chat.session)
                        .map(|project| project.id.clone())
                })
            })
            .or_else(|| {
                self.model
                    .workspace_store
                    .active_project_id
                    .clone()
                    .filter(|id| self.model.project_by_id(id).is_some())
            })
            .or_else(|| self.ui.home_project.clone())
            .or_else(|| {
                self.model
                    .workspace_projects()
                    .first()
                    .map(|project| project.id.clone())
            })
            .unwrap_or_else(|| CHATS_TARGET.to_string());
        self.model.clear_active();
        self.ui.terminal_cwd_override = None;
        self.ui.home_session = true;
        self.ui.home_project = Some(target);
        self.ui.home_draft = self
            .ui
            .home_project
            .as_ref()
            .and_then(|target| self.model.workspace_store.new_session_drafts.get(target))
            .cloned()
            .unwrap_or_default();
        self.ui.home_project_menu = false;
        self.ui.home_project_query.clear();
        self.ui.surface = Surface::Session;
        self.ui.show_changes = false;
        self.ui.header_menu = false;
        self.ui.session_menu = None;
        self.model.composer_focus = true;
        self.ui.focus_home_composer = true;
    }

    pub fn save_home_draft(&mut self) {
        let Some(target) = self.ui.home_project.clone() else {
            return;
        };
        let current = self
            .model
            .workspace_store
            .new_session_drafts
            .get(&target)
            .cloned()
            .unwrap_or_default();
        if self.ui.home_draft == current {
            return;
        }
        if self.ui.home_draft.trim().is_empty() {
            self.model
                .workspace_store
                .new_session_drafts
                .remove(&target);
        } else {
            self.model
                .workspace_store
                .new_session_drafts
                .insert(target, self.ui.home_draft.clone());
        }
        self.model.workspace_store.save();
    }

    pub fn switch_home_target(&mut self, target: String) {
        if self.ui.home_project.as_deref() == Some(target.as_str()) {
            return;
        }
        self.save_home_draft();
        self.ui.home_draft = self
            .model
            .workspace_store
            .new_session_drafts
            .get(&target)
            .cloned()
            .unwrap_or_default();
        self.ui.home_project = Some(target);
        self.ui.home_project_menu = false;
        self.ui.home_project_query.clear();
        self.ui.focus_home_composer = true;
    }

    pub fn home_target_directory(&self) -> String {
        if let Some(target) = self.ui.home_project.as_deref() {
            if target == CHATS_TARGET {
                if let Some(chats) = rchamber_app::WorkspaceStore::chats_directory() {
                    return chats.to_string_lossy().to_string();
                }
            } else if let Some(project) = self.model.project_by_id(target) {
                return project.canonical.clone();
            }
        }
        self.workspace_directory()
    }

    pub fn sync_tracked_projects(&self) {
        self.backend
            .send(Action::SetTrackedProjects(self.model.tracked_projects()));
    }

    pub fn select_project(&mut self, id: &str) {
        let Some(project) = self.model.project_by_id(id).cloned() else {
            return;
        };
        let current = self.workspace_directory();
        self.model.workspace_store.mark_active_project(id);
        self.model.workspace_store.save();
        self.model.workspace = Some(project.canonical.clone());
        self.settings.workspace = Some(project.canonical.clone());
        self.settings.save();
        if current != project.canonical {
            self.backend
                .send(Action::SetWorkspace(project.canonical.clone()));
        }
        self.backend.send(Action::SetActiveProjectContext {
            id: Some(project.id.clone()),
            directory: Some(project.canonical),
        });
        self.ui.show_settings = false;
    }

    pub fn set_workspace(&mut self, directory: String) {
        self.ui.terminal_cwd_override = None;
        let id = self.model.add_project(&directory, None);
        self.sync_tracked_projects();
        self.select_project(&id);
        self.ui.show_settings = false;
    }

    pub(crate) fn extension_locale(&self) -> &str {
        &self.extension_locale
    }

    pub fn workspace_directory(&self) -> String {
        self.model
            .active
            .as_ref()
            .and_then(|chat| chat.session.directory().map(str::to_string))
            .or_else(|| self.model.workspace.clone())
            .or_else(|| {
                std::env::current_dir()
                    .ok()
                    .map(|p| p.to_string_lossy().to_string())
            })
            .unwrap_or_else(|| ".".into())
    }

    /// Seconds since startup; used by UI timers such as the onboarding ticker.
    pub fn elapsed_seconds(&self) -> f64 {
        self.started.elapsed().as_secs_f64()
    }

    pub fn open_settings(&mut self) {
        self.ui.show_settings = true;
    }

    /// Re-apply the vault toggle: persist settings, then immediately rewrite
    /// workspace and drafts so the new mode takes effect without waiting for
    /// the next edit.
    pub fn apply_vault_setting(&mut self) {
        rchamber_app::vault::set_enabled(self.settings.vault_enabled);
        self.settings.save();
        self.model.workspace_store.save();
        crate::persist::save_drafts(&self.model.drafts);
        for notice in rchamber_app::vault::take_notices() {
            self.model.toast(ToastKind::Warning, notice);
        }
    }

    pub fn open_add_project(&mut self) {
        let directory = self
            .model
            .workspace_store
            .active_project_id
            .as_ref()
            .and_then(|id| self.model.project_by_id(id))
            .map(|project| project.canonical.clone())
            .or_else(|| self.model.workspace.clone())
            .or_else(|| {
                self.model
                    .active
                    .as_ref()
                    .and_then(|chat| chat.session.directory().map(str::to_string))
            });
        let projects = self
            .model
            .workspace_projects()
            .into_iter()
            .cloned()
            .collect::<Vec<_>>();
        self.ui.add_project.begin(directory.as_deref(), &projects);
    }

    pub fn check_for_updates(&mut self) {
        if self.updates.available().is_some() {
            self.ui.show_settings = false;
            self.updates.open();
        } else {
            self.updates.check();
            self.model.toast(ToastKind::Info, "Checking for updates…");
        }
    }

    pub fn open_connection_dialog(&mut self, state: ConnectionDialogState) {
        self.ui.connection_dialog = Some(state);
    }

    pub fn save_connection(&mut self, draft: ConnectionDraft) {
        self.backend.send(Action::SaveConnection { draft });
    }

    pub fn delete_connection(&mut self, id: &str) {
        let was_active = self.model.connections.active_id() == Some(id);
        self.model.connections.remove(id);
        self.backend
            .send(Action::DeleteConnection { id: id.to_string() });
        if was_active {
            self.backend.send(Action::ConnectServer { id: None });
        }
        self.model
            .toast(ToastKind::Info, "Server connection removed.");
    }

    pub fn connect_server(&mut self, id: Option<String>) {
        let label = id
            .as_ref()
            .and_then(|id| self.model.connections.find(id))
            .map(|connection| connection.display_name().to_string())
            .unwrap_or_else(|| "the managed local server".into());
        self.model
            .connections
            .set_active(id.clone(), rchamber_app::now_ms());
        self.backend.send(Action::ConnectServer { id });
        self.model
            .toast(ToastKind::Info, format!("Connecting to {label}…"));
    }

    fn toggle_sidebar(&mut self) {
        self.ui.sidebar_collapsed = !self.ui.sidebar_collapsed;
        self.ui.sidebar_folded_by_zone = false;
    }

    pub fn begin_new_extension(&mut self) {
        if let Some(chat) = &mut self.model.active {
            chat.draft = "/new-extension ".into();
        } else {
            self.ui.home_draft = "/new-extension ".into();
        }
        self.model.composer_focus = true;
    }

    fn handle_deep_links(&mut self, ctx: &egui::Context) {
        let mut links = Vec::new();
        if let Some(link) =
            ctx.data_mut(|data| data.remove_temp::<String>(Id::unique("rchamber-deep-link")))
        {
            links.push(link);
        }
        links.extend(crate::os_integration::drain_links());
        for link in links {
            if let Some(install) = rchamber_ext::parse_install_link(&link) {
                self.ui.pending_extension_install = Some(install);
                continue;
            }
            if let Some(id) = rchamber_ext::parse_session_link(&link) {
                self.open_session(id);
                continue;
            }
            match rchamber_ext::parse_connect_link(&link) {
                Ok(connect) => {
                    if !self.policy.network_allowed() {
                        self.model.toast(
                            ToastKind::Warning,
                            "Server links are disabled by managed policy (allow_network is false).",
                        );
                        continue;
                    }
                    self.ui.connect_probe_request =
                        self.ui.connect_probe_request.wrapping_add(1).max(1);
                    let request_id = self.ui.connect_probe_request;
                    let draft = rchamber_app::ConnectionDraft {
                        id: None,
                        name: connect.label.clone().unwrap_or_default(),
                        kind: rchamber_app::ConnectionKind::Endpoint,
                        value: connect.url.clone(),
                        remote_directory: String::new(),
                        password: connect.token.clone(),
                    };
                    self.ui.pending_connect_link = Some(PendingConnectLink {
                        link: connect,
                        probe_request: request_id,
                    });
                    self.backend
                        .send(Action::ProbeConnection { draft, request_id });
                    continue;
                }
                Err(error) if link.to_ascii_lowercase().starts_with("rchamber://connect") => {
                    self.model.toast(
                        ToastKind::Warning,
                        format!("Could not open server link: {error}"),
                    );
                    continue;
                }
                Err(_) => {}
            }
            self.model
                .toast(ToastKind::Warning, "Unknown link received.");
        }
    }

    fn connect_link_dialog(&mut self, ctx: &egui::Context) {
        let Some(pending) = self.ui.pending_connect_link.clone() else {
            return;
        };
        let p = self.palette.clone();
        let status = self
            .model
            .boot
            .probe
            .as_ref()
            .filter(|probe| probe.request_id == pending.probe_request)
            .and_then(|probe| probe.result.clone());
        let can_confirm = status.as_ref().is_some_and(connect_link_save_allowed);
        let mut close = false;
        let mut confirm = false;
        let link = &pending.link;
        let id = Id::unique("connect-link-modal");
        let outcome = crate::overlay::Modal::new(id, "Connect to a server?")
            .width(520.0)
            .show(ctx, |ui| {
                ui.label(
                    RichText::new("Connect to a server?")
                        .font(theme::font_semibold(16.0))
                        .color(p.fg),
                );
                ui.label(
                    RichText::new(
                        "This link asks RustChamber to save a server connection. Nothing connects until you choose it later.",
                    )
                    .font(theme::font(theme::TEXT_META))
                    .color(p.fg_muted),
                );
                ui.add_space(4.0);
                egui::Frame::new()
                    .fill(p.card)
                    .stroke(Stroke::new(theme::HAIRLINE, p.border))
                    .corner_radius(CornerRadius::same(theme::radius::MD))
                    .inner_margin(Margin::symmetric(12, 10))
                    .show(ui, |ui| {
                        ui.set_width((ui.available_width() - 24.0).max(160.0));
                        ui.spacing_mut().item_spacing.y = 6.0;
                        connect_link_field(ui, &p, "Origin", &link.origin());
                        connect_link_field(ui, &p, "Server URL", &link.url);
                        connect_link_field(ui, &p, "Name", &link.display_name());
                        connect_link_field(
                            ui,
                            &p,
                            "Authentication",
                            if link.has_token() {
                                "Token included in the link (hidden; stored in the OS keychain when possible)"
                            } else {
                                "No token or password in this link"
                            },
                        );
                    });
                ui.add_space(6.0);
                let (probe_text, probe_color) = match &status {
                    None => (
                        "Checking the server before saving…".to_string(),
                        p.fg_muted,
                    ),
                    Some(status) => (
                        connect_link_probe_message(status, link.has_token()),
                        if connect_link_save_allowed(status) {
                            p.success_text
                        } else {
                            p.warning_text
                        },
                    ),
                };
                ui.label(
                    RichText::new(probe_text)
                        .font(theme::font(theme::TEXT_UI_LABEL))
                        .color(probe_color),
                );
                ui.label(
                    RichText::new(
                        "Only https URLs and http URLs on loopback or private networks are accepted. Credential headers in links are refused.",
                    )
                    .font(theme::font(theme::TEXT_MICRO))
                    .color(p.fg_faint),
                );
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if widgets::button_ex(
                        ui,
                        "Save server",
                        Some(Icon::Check),
                        widgets::ButtonVariant::Primary,
                        widgets::ButtonSize::App,
                        can_confirm,
                        &p,
                    )
                    .clicked()
                    {
                        confirm = true;
                    }
                    if widgets::ghost_button(ui, "Cancel", None, &p).clicked() {
                        close = true;
                    }
                });
            });
        if outcome.result.cancel_reason().is_some() || close {
            close = true;
        }
        if confirm && can_confirm {
            let existing = self
                .model
                .connections
                .connections()
                .iter()
                .find(|connection| {
                    connection.kind == rchamber_app::ConnectionKind::Endpoint
                        && connection.endpoint.trim().trim_end_matches('/')
                            == link.url.trim().trim_end_matches('/')
                })
                .cloned();
            let draft = rchamber_app::ConnectionDraft {
                id: existing.as_ref().map(|connection| connection.id.clone()),
                name: link
                    .label
                    .clone()
                    .or_else(|| existing.as_ref().map(|connection| connection.name.clone()))
                    .unwrap_or_default(),
                kind: rchamber_app::ConnectionKind::Endpoint,
                value: link.url.clone(),
                remote_directory: String::new(),
                password: link.token.clone().or_else(|| {
                    existing
                        .as_ref()
                        .and_then(|connection| connection.password.clone())
                }),
            };
            self.backend.send(Action::SaveConnection { draft });
            close = true;
        }
        if close {
            self.ui.pending_connect_link = None;
            crate::overlay::forget(ctx, id);
        }
    }

    fn consume_extension_events(&mut self, ctx: &egui::Context) {
        if let Some(id) = self.model.pending_open_session.take() {
            self.open_session(id);
        }
        if let Some(url) = self.model.pending_open_url.take() {
            ctx.open_url(egui::OpenUrl::new_tab(url));
        }
        if let Some(text) = self.model.pending_clipboard.take() {
            ctx.copy_text(text);
        }
        if let Some(id) = self.model.pending_extension_approval.take() {
            self.ui.show_settings = true;
            crate::settings::open_extensions(ctx);
            self.ui.extension_approval = Some(id);
        }
        if let Some(id) = self.model.pending_extension_panel.take() {
            self.ui.surface = crate::surfaces::Surface::Extension;
            self.ui.extension_panel = Some(id);
            self.ui.context_open = true;
        }
        let queued =
            ctx.data_mut(|data| data.remove_temp::<String>(Id::unique("rchamber-compose")));
        if let Some(text) = queued.or_else(|| self.model.pending_compose.take()) {
            if let Some(chat) = &mut self.model.active {
                if !chat.draft.is_empty() {
                    chat.draft.push('\n');
                }
                chat.draft.push_str(&text);
            } else {
                if !self.ui.home_draft.is_empty() {
                    self.ui.home_draft.push('\n');
                }
                self.ui.home_draft.push_str(&text);
            }
            self.model.composer_focus = true;
        }
    }

    fn extension_install_dialog(&mut self, ctx: &egui::Context) {
        let Some(install) = self.ui.pending_extension_install.clone() else {
            return;
        };
        let p = self.palette.clone();
        let mut close = false;
        let mut confirm = false;
        let frame = egui::Frame::new()
            .fill(p.bg)
            .corner_radius(theme::radius::XL)
            .inner_margin(Margin::same(20));
        let modal = egui::Modal::new(Id::unique("extension-install-modal"))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(460.0);
                ui.label(
                    RichText::new("Add this extension?")
                        .font(theme::font_semibold(15.0))
                        .color(p.fg),
                );
                ui.add_space(8.0);
                let source = install.source();
                ui.label(
                    RichText::new(source)
                        .font(theme::font_mono(12.0))
                        .color(p.fg_muted),
                );
                ui.add_space(10.0);
                let explanation = match &install {
                    rchamber_ext::InstallLink::Path(_) => {
                        "RustChamber will read this folder and run its Lua in a sandbox. Nothing is copied. You will review the permissions before it turns on."
                    }
                    rchamber_ext::InstallLink::Url(_) => {
                        "RustChamber will download the archive, validate it and ask you to review its permissions. Only https links are accepted."
                    }
                };
                ui.label(
                    RichText::new(explanation)
                        .font(theme::font(theme::TEXT_UI_LABEL))
                        .color(p.fg_muted),
                );
                ui.add_space(14.0);
                ui.horizontal(|ui| {
                    if widgets::primary_button(ui, "Add extension", Some(Icon::Download), &p).clicked() {
                        confirm = true;
                    }
                    if widgets::ghost_button(ui, "Cancel", None, &p).clicked() {
                        close = true;
                    }
                });
            });
        if modal.should_close() {
            close = true;
        }
        if confirm {
            match &install {
                rchamber_ext::InstallLink::Path(path) => {
                    self.backend.send(Action::InstallExtension {
                        path: path.to_string_lossy().to_string(),
                    });
                }
                rchamber_ext::InstallLink::Url(url) => {
                    self.backend
                        .send(Action::InstallExtensionUrl { url: url.clone() });
                }
            }
            self.ui.show_settings = true;
            settings::open_extensions(ctx);
            close = true;
        }
        if close {
            self.ui.pending_extension_install = None;
        }
    }

    /// Modal prompt for one per-project capability request. Closing the modal
    /// with Escape counts as "Not now" (deny).
    /// Modal prompt for one per-project capability request. Closing the modal
    /// with Escape counts as "Not now" (deny).
    fn capability_dialog(&mut self, ctx: &egui::Context) {
        enum Choice {
            Project,
            Global,
            Deny,
        }
        let Some(prompt) = self.model.capability_prompts.first().cloned() else {
            return;
        };
        let p = self.palette.clone();
        let name = self
            .model
            .extensions
            .installed
            .iter()
            .find(|extension| extension.manifest.id == prompt.extension_id)
            .map(|extension| extension.manifest.name.clone())
            .unwrap_or_else(|| prompt.extension_id.clone());
        let label = rchamber_ext::capability_label(&prompt.capability);
        let has_project = !prompt.project.trim().is_empty();
        let mut choice: Option<Choice> = None;
        let frame = egui::Frame::new()
            .fill(p.bg)
            .corner_radius(theme::radius::XL)
            .inner_margin(Margin::same(20));
        let modal = egui::Modal::new(Id::unique("capability-prompt"))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(460.0);
                ui.label(
                    RichText::new(format!("Allow {name} to use a capability?"))
                        .font(theme::font_semibold(15.0))
                        .color(p.fg),
                );
                ui.add_space(8.0);
                ui.label(
                    RichText::new(format!("{label} ({})", prompt.capability))
                        .font(theme::font(theme::TEXT_UI_LABEL))
                        .color(p.fg),
                );
                ui.add_space(6.0);
                if has_project {
                    ui.label(
                        RichText::new(format!("Project: {}", prompt.project))
                            .font(theme::font_mono(theme::TEXT_TAG))
                            .color(p.fg_muted),
                    );
                } else {
                    ui.label(
                        RichText::new("No project is open, so only \"Allow everywhere\" applies.")
                            .font(theme::font(theme::TEXT_META))
                            .color(p.fg_muted),
                    );
                }
                ui.add_space(6.0);
                ui.label(
                    RichText::new(
                        "The call that needed this capability was blocked until you decide. \"Not now\" keeps it blocked in this project.",
                    )
                    .font(theme::font(theme::TEXT_META))
                    .color(p.fg_muted),
                );
                ui.add_space(12.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    let project_clicked = ui
                        .add_enabled_ui(has_project, |ui| {
                            widgets::primary_button(
                                ui,
                                "Allow for this project",
                                Some(Icon::ShieldCheck),
                                &p,
                            )
                        })
                        .inner
                        .clicked();
                    if project_clicked {
                        choice = Some(Choice::Project);
                    }
                    if widgets::secondary_button(ui, "Allow everywhere", Some(Icon::Shield), &p)
                        .clicked()
                    {
                        choice = Some(Choice::Global);
                    }
                    if widgets::ghost_button(ui, "Not now", None, &p).clicked() {
                        choice = Some(Choice::Deny);
                    }
                });
            });
        if modal.should_close() && choice.is_none() {
            choice = Some(Choice::Deny);
        }
        let Some(choice) = choice else {
            return;
        };
        let project_scope = if prompt.project_id.trim().is_empty() {
            prompt.project.clone()
        } else {
            prompt.project_id.clone()
        };
        match choice {
            Choice::Project => self.backend.send(Action::ApproveExtensionCapability {
                extension_id: prompt.extension_id.clone(),
                capability: prompt.capability.clone(),
                project: project_scope.clone(),
                global: false,
            }),
            Choice::Global => self.backend.send(Action::ApproveExtensionCapability {
                extension_id: prompt.extension_id.clone(),
                capability: prompt.capability.clone(),
                project: prompt.project.clone(),
                global: true,
            }),
            Choice::Deny => self.backend.send(Action::DenyExtensionCapability {
                extension_id: prompt.extension_id.clone(),
                capability: prompt.capability.clone(),
                project: project_scope,
            }),
        }
        self.model
            .capability_prompts
            .retain(|queued| queued != &prompt);
    }

    fn overlay_open(&self) -> bool {
        self.ui.palette_open
            || self.ui.show_settings
            || self.updates.is_open()
            || self.ui.rename.is_some()
            || self.ui.connection_dialog.is_some()
            || self.ui.confirm_remove_connection.is_some()
            || self.ui.confirm_delete.is_some()
            || !self.ui.confirm_delete_bulk.is_empty()
            || self.ui.confirm_archive_all.is_some()
            || self.ui.confirm_close_project.is_some()
            || self.ui.project_rename.is_some()
            || self.ui.new_folder.is_some()
            || self.ui.folder_rename.is_some()
            || self.ui.confirm_delete_folder.is_some()
            || self.ui.move_to_folder.is_some()
            || self.ui.add_project.open
            || self.ui.pending_extension_install.is_some()
            || self.ui.extension_approval.is_some()
            || self.ui.extension_remove.is_some()
            || !self.model.capability_prompts.is_empty()
            || self.ui.first_run.open
            || self.ui.tour.open
            || self.ui.overview_open
            || self.ui.overview_confirm.is_some()
            || self.ui.timeline_open
            || self.ui.revert_confirm.is_some()
            || self.ui.export_dialog.is_some()
            || self.ui.new_pinned_list.is_some()
            || self.ui.pinned_list_rename.is_some()
            || self.ui.worktrees.dialog.is_some()
            || self.ui.worktrees.dirty_confirm.is_some()
            || self.ui.runs.overview_open
            || self.ui.runs.launch.is_some()
            || self.ui.runs.fuse.is_some()
            || self.ui.schedule.dialog_open
            || self.ui.schedule.editor.is_some()
            || self.ui.goals.dialog.is_some()
    }

    fn open_palette(&mut self, prefix: Option<&str>) {
        self.ui.palette_open = true;
        self.ui.palette_query = prefix.unwrap_or_default().to_string();
        self.ui.palette_index = 0;
    }

    pub(crate) fn run_command(
        &mut self,
        ctx: &egui::Context,
        command: crate::keybindings::Command,
    ) {
        use crate::keybindings::Command;
        match command {
            Command::NewSession => self.begin_new_session(None),
            Command::Palette | Command::QuickOpen => self.open_palette(None),
            Command::QuickFiles => self.open_palette(Some("# ")),
            Command::QuickBranches => self.open_palette(Some(": ")),
            Command::QuickActions => self.open_palette(Some("> ")),
            Command::Settings => self.open_settings(),
            Command::ToggleSidebar => {
                self.toggle_sidebar();
                if self.ui.sidebar_collapsed {
                    self.ui.search_open = false;
                    self.ui.session_search.clear();
                    self.model.search.clear();
                }
            }
            Command::Terminal => {
                if self.ui.surface == Surface::Terminal && self.ui.context_open {
                    self.ui.context_open = false;
                } else {
                    self.ui.surface = Surface::Terminal;
                    self.ui.context_open = true;
                }
            }
            Command::Search => {
                self.ui.sidebar_collapsed = false;
                self.ui.search_open = true;
                self.ui.focus_search = true;
            }
            Command::ModelMenu => self.ui.model_menu = true,
            Command::PreviousSession => self.cycle_session(-1),
            Command::NextSession => self.cycle_session(1),
            Command::SurfaceSession => self.ui.surface = Surface::Session,
            Command::SurfaceFiles => {
                self.ui.surface = Surface::Files;
                self.ui.context_open = true;
            }
            Command::SurfaceGit => {
                self.ui.surface = Surface::Git;
                self.ui.context_open = true;
            }
            Command::SurfaceTerminal => {
                self.ui.surface = Surface::Terminal;
                self.ui.context_open = true;
            }
            Command::SurfaceChanges => {
                self.ui.surface = Surface::Changes;
                self.ui.context_open = true;
            }
            Command::PermissionApprove | Command::PermissionDeny => {
                let decision = if matches!(command, Command::PermissionApprove) {
                    "once"
                } else {
                    "reject"
                };
                let asks = self.model.pending_asks();
                let target = if asks.is_empty() {
                    self.model
                        .active
                        .as_ref()
                        .and_then(|chat| chat.pending.first())
                        .map(|request| (request.session_id.clone(), request.id.clone()))
                } else {
                    let index = rchamber_app::state::clamp_dock_index(
                        self.ui.pending_dock_index,
                        asks.len(),
                    );
                    Some((
                        asks[index].session_id.clone(),
                        asks[index].request_id.clone(),
                    ))
                };
                if let Some((session_id, request_id)) = target {
                    self.backend.send(Action::ReplyPermission {
                        session_id,
                        request_id,
                        decision: decision.to_string(),
                        message: None,
                    });
                }
            }
            Command::PendingNext | Command::PendingPrevious => {
                let len = self.model.pending_asks().len();
                let delta = if matches!(command, Command::PendingNext) {
                    1
                } else {
                    -1
                };
                self.ui.pending_dock_index =
                    rchamber_app::state::step_dock_index(self.ui.pending_dock_index, len, delta);
            }
            Command::CycleModelForward => crate::composer::cycle_model(self, false),
            Command::CycleModelBackward => crate::composer::cycle_model(self, true),
            Command::Timeline => {
                if self.model.active.is_some() {
                    self.ui.timeline_open = true;
                    self.ui.timeline_index = 0;
                }
            }
            Command::Overview => {
                self.ui.overview_open = true;
                self.ui.overview_selected.clear();
            }
            Command::ReplayTour => {
                self.ui.show_settings = false;
                crate::tour::open(self, true);
            }
            Command::QuickChat => crate::quick_chat::toggle(ctx, self),
            Command::Dictation => {
                let key = self
                    .model
                    .active_id()
                    .map(str::to_string)
                    .unwrap_or_else(|| crate::voice::HOME_COMPOSER_KEY.to_string());
                crate::voice::toggle_dictation(self, ctx, &key);
            }
            Command::StopSpeaking => {
                if self.voice.is_speaking() {
                    crate::voice::stop_speaking(self, ctx);
                } else {
                    self.model.toast(
                        rchamber_app::ToastKind::Info,
                        "Nothing is being read aloud.",
                    );
                }
            }
        }
    }

    fn keyboard(&mut self, ctx: &egui::Context) {
        if !ctx.input(|input| input.focused) {
            self.ui.header_menu = false;
            self.ui.session_menu = None;
            self.ui.project_menu = None;
            self.ui.sidebar_menu = false;
            self.ui.more_menu = false;
            self.ui.model_menu = false;
            self.ui.agent_menu = false;
            self.ui.attach_menu = false;
        }
        let scope = crate::keybindings::scope_for_surface(self.ui.surface);
        let keymap = crate::keybindings::Keymap::from_settings(
            &self.settings.keybindings,
            &self.settings.key_surfaces,
        )
        .with_scope(scope);
        let focus = crate::keybindings::Focus {
            text: ctx.text_edit_focused(),
            terminal: self.ui.surface == Surface::Terminal && surfaces::terminal::has_focus(ctx),
            overlay: self.overlay_open(),
        };
        let now = ctx.input(|input| input.time);
        let state_id = Id::unique("keybindings.state");
        let mut state = ctx
            .data(|data| data.get_temp::<crate::keybindings::KeyState>(state_id))
            .unwrap_or_default();
        let mut commands: Vec<crate::keybindings::Command> = Vec::new();
        if let Some(command) = state.poll_timeout(&keymap, scope, focus, now) {
            commands.push(command);
        }
        if focus.overlay {
            state.reset();
        } else {
            let events = ctx.input(|input| input.events.clone());
            let mut consumed: Vec<usize> = Vec::new();
            for (index, event) in events.iter().enumerate() {
                let egui::Event::Key {
                    key,
                    pressed: true,
                    repeat,
                    modifiers,
                    ..
                } = event
                else {
                    continue;
                };
                let key_event = crate::keybindings::KeyEvent {
                    key: *key,
                    modifiers: *modifiers,
                    repeat: *repeat,
                };
                match state.on_key(&keymap, scope, focus, key_event, now) {
                    crate::keybindings::KeyOutcome::Ignored => {}
                    crate::keybindings::KeyOutcome::Pending
                    | crate::keybindings::KeyOutcome::Consumed => consumed.push(index),
                    crate::keybindings::KeyOutcome::Run(command) => {
                        consumed.push(index);
                        commands.push(command);
                        break;
                    }
                }
            }
            if !consumed.is_empty() {
                ctx.input_mut(|input| {
                    for index in consumed.into_iter().rev() {
                        if index < input.events.len() {
                            input.events.remove(index);
                        }
                    }
                });
            }
            self.project_number_shortcut(ctx);
        }
        if state.is_pending()
            && let Some(remaining) = state.remaining(now)
        {
            ctx.request_repaint_after(remaining);
        }
        ctx.data_mut(|data| data.insert_temp(state_id, state));
        for command in commands {
            self.run_command(ctx, command);
        }
        if ctx.input(|input| input.key_pressed(egui::Key::Escape))
            && !self.ui.palette_open
            && !self.ui.show_settings
            && !self.ui.first_run.open
            && !self.ui.tour.open
            && !focus.terminal
        {
            let dismissed = self.ui.show_changes
                || self.ui.header_menu
                || self.ui.session_menu.is_some()
                || self.ui.project_menu.is_some()
                || self.ui.sidebar_menu
                || self.ui.more_menu
                || self.ui.model_menu
                || self.ui.agent_menu
                || self.ui.attach_menu
                || self.ui.archive_open
                || self.ui.customize_sections
                || self.ui.select_mode
                || self.ui.confirm_delete.is_some()
                || !self.ui.confirm_delete_bulk.is_empty()
                || self.ui.confirm_archive_all.is_some()
                || self.ui.confirm_close_project.is_some()
                || self.ui.project_rename.is_some()
                || self.ui.add_project.open;
            self.ui.show_changes = false;
            self.ui.header_menu = false;
            self.ui.session_menu = None;
            self.ui.project_menu = None;
            self.ui.sidebar_menu = false;
            self.ui.more_menu = false;
            self.ui.model_menu = false;
            self.ui.agent_menu = false;
            self.ui.attach_menu = false;
            self.ui.archive_open = false;
            self.ui.customize_sections = false;
            self.ui.select_mode = false;
            self.ui.selected_sessions.clear();
            self.ui.confirm_delete = None;
            self.ui.confirm_delete_bulk.clear();
            self.ui.confirm_archive_all = None;
            self.ui.confirm_close_project = None;
            self.ui.project_rename = None;
            self.ui.add_project.open = false;
            if !dismissed {
                self.ui.expanded = false;
            }
        }
    }

    fn project_number_shortcut(&mut self, ctx: &egui::Context) {
        if ctx.text_edit_focused()
            || self.overlay_open()
            || (self.ui.surface == Surface::Terminal && surfaces::terminal::has_focus(ctx))
        {
            return;
        }
        const DIGITS: [egui::Key; 9] = [
            egui::Key::Num1,
            egui::Key::Num2,
            egui::Key::Num3,
            egui::Key::Num4,
            egui::Key::Num5,
            egui::Key::Num6,
            egui::Key::Num7,
            egui::Key::Num8,
            egui::Key::Num9,
        ];
        let slot = ctx.input_mut(|input| {
            let position = input.events.iter().position(|event| {
                matches!(
                    event,
                    egui::Event::Key {
                        key,
                        pressed: true,
                        repeat: false,
                        modifiers,
                        ..
                    } if modifiers.command
                        && !modifiers.shift
                        && !modifiers.alt
                        && DIGITS.contains(key)
                )
            })?;
            let egui::Event::Key { key, .. } = input.events.remove(position) else {
                return None;
            };
            DIGITS.iter().position(|candidate| *candidate == key)
        });
        let Some(slot) = slot else {
            return;
        };
        let id = self
            .model
            .workspace_projects()
            .get(slot)
            .map(|project| project.id.clone());
        if let Some(id) = id {
            self.select_project(&id);
        }
    }

    pub(crate) fn cycle_session(&mut self, delta: i32) {
        let sessions: Vec<String> = self
            .model
            .sorted_sessions()
            .into_iter()
            .map(|session| session.id.clone())
            .collect();
        if sessions.is_empty() {
            return;
        }
        let current = self
            .model
            .active_id()
            .and_then(|id| sessions.iter().position(|candidate| candidate == id))
            .unwrap_or(0) as i32;
        let next = (current + delta).rem_euclid(sessions.len() as i32) as usize;
        self.open_session(sessions[next].clone());
    }

    fn rename_dialog(&mut self, ctx: &egui::Context) {
        let Some((id, mut title)) = self.ui.rename.take() else {
            return;
        };
        let p = self.palette.clone();
        let mut save = false;
        let mut cancel = false;
        let frame = egui::Frame::new()
            .fill(p.bg)
            .corner_radius(theme::radius::XL)
            .inner_margin(Margin::same(20));
        let modal = egui::Modal::new(Id::unique("rename-modal"))
            .frame(frame)
            .show(ctx, |ui| {
                ui.set_width(380.0);
                ui.label(
                    RichText::new("Rename session")
                        .font(theme::font_semibold(15.0))
                        .color(p.fg),
                );
                ui.add_space(8.0);
                let field_id = Id::unique("rename-field");
                let response = ui.add(
                    egui::TextEdit::singleline(&mut title)
                        .id(field_id)
                        .font(theme::font(13.0))
                        .desired_width(f32::INFINITY)
                        .margin(Margin::symmetric(8, 7)),
                );
                if !response.has_focus() {
                    response.request_focus();
                }
                if ui.input(|input| input.key_pressed(egui::Key::Enter)) {
                    save = true;
                }
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if widgets::primary_button(ui, "Save", Some(Icon::Check), &p).clicked() {
                        save = true;
                    }
                    if widgets::ghost_button(ui, "Cancel", None, &p).clicked() {
                        cancel = true;
                    }
                });
            });
        if modal.backdrop_response.clicked() || cancel {
            return;
        }
        if save && !title.trim().is_empty() {
            self.backend.send(Action::RenameSession {
                id,
                title: title.trim().to_string(),
            });
        } else {
            self.ui.rename = Some((id, title));
        }
    }

    fn toasts(&mut self, ctx: &egui::Context, rail: f32) {
        let exits_id = Id::unique("toast-exits");
        let pause_id = Id::unique("toast-pause");
        if self.model.toasts.is_empty() {
            ctx.data_mut(|data| {
                data.remove_temp::<HashMap<u64, f64>>(exits_id);
                data.remove_temp::<f64>(pause_id);
            });
            self.model.toasts_paused = false;
            return;
        }
        let p = self.palette.clone();
        let now = rchamber_app::now_ms();
        let lifetime = (rchamber_app::state::TOAST_LIFETIME_MS / 1000.0) as f32;
        let mut exits = ctx
            .data(|data| data.get_temp::<HashMap<u64, f64>>(exits_id))
            .unwrap_or_default();
        exits.retain(|id, _| self.model.toasts.iter().any(|toast| toast.id == *id));
        let exit_time = motion_time(ctx, TOAST_EXIT_SECONDS);
        let mut leave: Vec<u64> = Vec::new();
        let mut remove: Vec<u64> = Vec::new();
        let mut cards: Vec<egui::Rect> = Vec::new();
        let mut hovered = false;
        let toast_area = egui::Area::new(Id::unique("toasts"))
            .order(egui::Order::Foreground)
            .anchor(
                Align2::RIGHT_BOTTOM,
                Vec2::new(-(TOAST_INSET + rail), -TOAST_INSET),
            )
            .show(ctx, |ui| {
                for toast in self.model.toasts.iter() {
                    let icon = match toast.kind {
                        ToastKind::Info => Icon::Info,
                        ToastKind::Success => Icon::Check,
                        ToastKind::Warning => Icon::Warning,
                        ToastKind::Error => Icon::Warning,
                    };
                    let age = ((now - toast.created) / 1000.0) as f32;
                    let eased = ease_shell((age / 0.18).clamp(0.0, 1.0));
                    let exiting = exits.get(&toast.id).copied();
                    if exiting.is_none() && age >= lifetime {
                        leave.push(toast.id);
                    }
                    let opacity = match exiting {
                        Some(started) => {
                            let progress = (((now - started) / 1000.0) as f32
                                / exit_time.max(0.001))
                            .clamp(0.0, 1.0);
                            if progress >= 1.0 {
                                remove.push(toast.id);
                            }
                            1.0 - ease_shell(progress)
                        }
                        None => eased,
                    };
                    ui.add_space(2.0 + eased * 6.0);
                    ui.scope(|ui| {
                        ui.set_opacity(opacity);
                        let card = egui::Frame::new()
                            .fill(p.popover)
                            .corner_radius(theme::radius::XL)
                            .inner_margin(Margin {
                                left: TOAST_PAD_X,
                                right: TOAST_PAD_X,
                                top: TOAST_PAD_Y,
                                bottom: TOAST_PAD_Y,
                            })
                            .shadow(egui::epaint::Shadow {
                                offset: [0, 8],
                                blur: 22,
                                spread: 0,
                                color: p.shadow,
                            })
                            .show(ui, |ui| {
                                ui.set_width(TOAST_WIDTH - (TOAST_PAD_X as f32) * 2.0);
                                ui.horizontal_top(|ui| {
                                    ui.spacing_mut().item_spacing.x = 8.0;
                                    let (rect, _) =
                                        ui.allocate_exact_size(Vec2::splat(20.0), Sense::hover());
                                    icons::paint(ui, icon, rect, p.fg_muted);
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&toast.message)
                                                .font(theme::font_medium(13.5))
                                                .color(p.fg),
                                        )
                                        .wrap()
                                        .selectable(false),
                                    );
                                });
                            });
                        let rect = card.response.rect;
                        cards.push(rect);
                        let close_rect = egui::Rect::from_center_size(
                            egui::Pos2::new(rect.left() + 4.0, rect.top() + 4.0),
                            Vec2::splat(20.0),
                        );
                        let close = ui.interact(
                            close_rect,
                            Id::unique(("toast-close", toast.id)),
                            Sense::click(),
                        );
                        let disc = if p.dark { p.card } else { p.bg };
                        ui.painter().circle_filled(close_rect.center(), 9.0, disc);
                        ui.painter().circle_stroke(
                            close_rect.center(),
                            9.0,
                            Stroke::new(theme::HAIRLINE, p.raised_edge()),
                        );
                        if !motion::reduced_motion(ui.ctx()) {
                            let sweep = toast_ring_sweep(age, lifetime);
                            if sweep > 0.0 {
                                let center = close_rect.center();
                                let radius = 8.0;
                                let start = -std::f32::consts::FRAC_PI_2;
                                let steps = 40;
                                let points: Vec<egui::Pos2> = (0..=steps)
                                    .map(|index| {
                                        let angle = start + sweep * index as f32 / steps as f32;
                                        egui::Pos2::new(
                                            center.x + radius * angle.cos(),
                                            center.y + radius * angle.sin(),
                                        )
                                    })
                                    .collect();
                                ui.painter().add(egui::Shape::line(
                                    points,
                                    Stroke::new(1.25, p.scale_alpha(p.fg_muted, 0.55)),
                                ));
                            }
                        }
                        icons::paint(
                            ui,
                            Icon::Close,
                            egui::Rect::from_center_size(close_rect.center(), Vec2::splat(9.0)),
                            if close.hovered() { p.fg } else { p.fg_muted },
                        );
                        if close.clicked() {
                            leave.push(toast.id);
                        }
                    });
                }
                let stack = cards
                    .iter()
                    .copied()
                    .reduce(|left, right| left.union(right));
                hovered = stack.is_some_and(|rect| ui.rect_contains_pointer(rect));
            });
        ctx.move_to_top(toast_area.response.layer_id);
        for id in leave {
            if exit_time > 0.0 {
                exits.entry(id).or_insert(now);
            } else {
                remove.push(id);
            }
        }
        if !remove.is_empty() {
            self.model
                .toasts
                .retain(|toast| !remove.contains(&toast.id));
        }
        let paused = hovered && !self.model.toasts.is_empty();
        let held_since = ctx.data(|data| data.get_temp::<f64>(pause_id));
        match (paused, held_since) {
            (true, None) => {
                ctx.data_mut(|data| data.insert_temp(pause_id, now));
            }
            (false, Some(started)) => {
                let held = (now - started).max(0.0);
                if held > 0.0 {
                    for toast in &mut self.model.toasts {
                        toast.created += held;
                    }
                }
                ctx.data_mut(|data| data.remove_temp::<f64>(pause_id));
            }
            _ => {}
        }
        self.model.toasts_paused = paused;
        let exiting = !exits.is_empty();
        ctx.data_mut(|data| data.insert_temp(exits_id, exits));
        if exiting {
            ctx.request_repaint();
        } else if self.model.toasts_paused {
            ctx.request_repaint_after(Duration::from_millis(100));
        } else {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
    }
}

fn panel_drop_overlay(ctx: &egui::Context, p: &Palette, drag: &TabDrag, target: egui::Rect) {
    let pointer = ctx.input(|input| input.pointer.interact_pos());
    let hovered = pointer.is_some_and(|pos| target.contains(pos));
    let p = p.clone();
    egui::Area::new(Id::unique("panel-drop-overlay"))
        .order(egui::Order::Foreground)
        .fixed_pos(egui::Pos2::ZERO)
        .interactable(false)
        .show(ctx, |ui| {
            let screen = ui.ctx().content_rect();
            ui.painter().rect_filled(screen, 0.0, p.scrim());
            let t = motion::hover_fade(ui, Id::unique("panel-drop-hover"), hovered);
            let radius = CornerRadius::same(theme::radius::PANEL);
            ui.painter().rect_filled(target, radius, p.alpha(p.bg, 236));
            ui.painter().rect_stroke(
                target,
                radius,
                Stroke::new(theme::BORDER, p.mix(p.border, p.primary, t)),
                egui::StrokeKind::Inside,
            );
            ui.painter().text(
                target.center(),
                Align2::CENTER_CENTER,
                PanelZone::Bottom.move_label(),
                theme::font_medium(13.5),
                if hovered { p.fg } else { p.fg_muted },
            );
            let Some(pos) = pointer else {
                return;
            };
            let galley = ui
                .painter()
                .layout_no_wrap(drag.label.clone(), theme::font(12.5), p.fg);
            let size = Vec2::new(galley.size().x + 16.0, 22.0);
            let origin = egui::Pos2::new(
                (pos.x + 14.0)
                    .min(screen.right() - size.x - 4.0)
                    .max(screen.left() + 4.0),
                (pos.y + 14.0)
                    .min(screen.bottom() - size.y - 4.0)
                    .max(screen.top() + 4.0),
            );
            let chip = egui::Rect::from_min_size(origin, size);
            ui.painter()
                .rect_filled(chip, CornerRadius::same(theme::radius::MD), p.popover);
            ui.painter().rect_stroke(
                chip,
                CornerRadius::same(theme::radius::MD),
                Stroke::new(theme::HAIRLINE, p.border),
                egui::StrokeKind::Inside,
            );
            ui.painter().galley(
                egui::Pos2::new(chip.left() + 8.0, chip.center().y - galley.size().y * 0.5),
                galley,
                p.fg,
            );
        });
}

impl eframe::App for RustChamber {
    fn clear_color(&self, _visuals: &egui::Visuals) -> [f32; 4] {
        self.palette.bg.to_normalized_gamma_f32()
    }

    fn on_exit(&mut self) {
        crate::voice::shutdown(self);
        crate::os_integration::shutdown(self);
        self.model.save_draft();
        self.save_home_draft();
        self.model.workspace_store.save();
        crate::persist::save_drafts(&self.model.drafts);
        self.backend.send(Action::Shutdown);
        std::thread::sleep(Duration::from_millis(120));
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // eframe 0.37 calls `logic` before every `ui` pass and on its own while
        // the window is hidden or minimized. Polling events here first keeps
        // the model current before the notification policy and tray snapshot
        // run, and lets alerts and notification actions keep working while
        // RustChamber sits minimized or hidden in the tray.
        self.poll_events(ctx);
        crate::os_integration::logic(ctx, self);
        crate::voice::logic(ctx, self);
    }

    fn ui(&mut self, root: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = root.ctx().clone();
        let perf_frame = std::time::Instant::now();
        self.handle_deep_links(&ctx);
        self.consume_extension_events(&ctx);
        crate::blocks::set_host(&ctx, crate::blocks::BlockHost::none());
        if let Some(workspace) = self.model.workspace.clone() {
            ctx.data_mut(|data| data.insert_temp(Id::unique("shell-cwd"), workspace));
        }
        self.model.tick();

        if (self.settings.ui_scale - self.legacy_scale).abs() > 0.0001 {
            self.legacy_scale = self.settings.ui_scale;
            self.settings.appearance.ui_scale = self.settings.ui_scale;
            self.apply_theme(&ctx);
            self.settings.save();
        }

        if !self.auto_open
            && self.model.active.is_none()
            && let Ok(id) = std::env::var("RCHAMBER_OPEN_SESSION")
            && !id.is_empty()
            && self.model.sessions.iter().any(|session| session.id == id)
            && !self.model.models.is_empty()
        {
            self.auto_open = true;
            self.open_session(id);
        }

        let system_dark = self
            .system_theme
            .dark()
            .unwrap_or_else(|| matches!(ctx.system_theme(), Some(egui::Theme::Dark)));
        if system_dark != self.system_dark {
            self.system_dark = system_dark;
            if self.settings.theme == ThemeMode::System {
                let previous = if system_dark { 1.0 } else { 0.0 };
                if (self.settings.appearance.brightness - previous).abs() < 0.001 {
                    self.settings.appearance.brightness = if system_dark { 0.0 } else { 1.0 };
                    self.apply_theme(&ctx);
                }
            }
        }

        let extension_theme = if self.settings.appearance.is_dark() {
            "dark"
        } else {
            "light"
        };
        if self.extension_theme != extension_theme
            || self.extension_locale != self.settings.appearance.language
        {
            self.extension_theme = extension_theme.to_string();
            self.extension_locale = self.settings.appearance.language.clone();
            self.backend.send(Action::SetExtensionAppearance {
                theme: self.extension_theme.clone(),
                locale: self.extension_locale.clone(),
            });
        }
        crate::first_run::frame(self, &ctx);
        crate::tour::frame(self, &ctx);
        let helper_key = format!(
            "{:?}|{:?}",
            self.settings.housekeeping_model, self.settings.worktree_root
        );
        let helper_id = Id::unique("helper-settings-sent");
        let last_helper = ctx.data(|data| data.get_temp::<String>(helper_id));
        if last_helper.as_deref() != Some(helper_key.as_str()) {
            ctx.data_mut(|data| data.insert_temp(helper_id, helper_key));
            self.backend.send(Action::SetHelperSettings {
                housekeeping_model: self.settings.housekeeping_model.clone(),
                worktree_root: self.settings.worktree_root.clone(),
            });
        }
        self.keyboard(&ctx);
        if !self.ui.context_open {
            self.ui.expanded = false;
        }

        let busy = self.model.active.as_ref().map(|c| c.busy).unwrap_or(false);
        if busy || matches!(self.model.connection, rchamber_app::Connection::Connecting) {
            ctx.request_repaint_after(Duration::from_millis(90));
        }

        let has_workspace = self
            .model
            .workspace
            .as_deref()
            .is_some_and(|value| !value.trim().is_empty())
            || self
                .model
                .active
                .as_ref()
                .and_then(|chat| chat.session.directory())
                .is_some();
        let width = root.available_width();
        let sidebar_full = self.settings.sidebar_width.clamp(SIDEBAR_MIN, SIDEBAR_MAX);
        let mut sidebar_wanted = !self.ui.sidebar_collapsed;
        let expanded = self.ui.expanded && self.ui.context_open;
        let right_zone = self.ui.context_open && self.ui.zone == PanelZone::Right && !expanded;
        let bottom_zone = self.ui.context_open && self.ui.zone == PanelZone::Bottom && !expanded;
        let zone_width = self.ui.zone_width_for(self.ui.surface);
        let mut target = solve_layout(
            width,
            sidebar_wanted,
            has_workspace,
            right_zone,
            sidebar_full,
            zone_width,
        );
        if right_zone && sidebar_wanted && target.sidebar == 0.0 {
            self.ui.sidebar_collapsed = true;
            self.ui.sidebar_folded_by_zone = true;
            target = solve_layout(
                width,
                false,
                has_workspace,
                right_zone,
                sidebar_full,
                zone_width,
            );
        } else if !right_zone && self.ui.sidebar_folded_by_zone {
            self.ui.sidebar_collapsed = false;
            self.ui.sidebar_folded_by_zone = false;
            target = solve_layout(
                width,
                true,
                has_workspace,
                right_zone,
                sidebar_full,
                zone_width,
            );
        }
        sidebar_wanted = !self.ui.sidebar_collapsed;
        let expanded_right = expanded && self.ui.zone == PanelZone::Right;
        let expanded_bottom = expanded && self.ui.zone == PanelZone::Bottom;
        if expanded_right {
            let (sidebar, zone) = expanded_layout(width, target.rail, sidebar_wanted, sidebar_full);
            target.sidebar = sidebar;
            target.zone = zone;
        }
        let body_height = (ctx.content_rect().height() - header::HEADER_HEIGHT).max(0.0);

        let time = motion_time(&ctx, SHELL_MS);
        let pointer_down = ctx.input(|input| input.pointer.primary_down());
        let sidebar_duration = resize_duration(self.ui.sidebar_dragging, pointer_down, time);
        let sidebar = Motion::new("shell/sidebar-width")
            .with_duration(sidebar_duration)
            .with_easing(Curve::Standard)
            .value(&ctx, target.sidebar);
        let zone_duration = resize_duration(self.ui.zone_dragging, pointer_down, time);
        let zone = Motion::new("shell/zone-width")
            .with_duration(zone_duration)
            .with_easing(Curve::Standard)
            .value(&ctx, target.zone);
        let bottom_target = if expanded_bottom {
            expanded_bottom_height(body_height)
        } else if bottom_zone {
            self.ui
                .bottom_height
                .clamp(BOTTOM_MIN, bottom_ceiling(body_height))
        } else {
            0.0
        };
        let bottom_duration = resize_duration(self.ui.bottom_dragging, pointer_down, time);
        let bottom = Motion::new("shell/bottom-height")
            .with_duration(bottom_duration)
            .with_easing(Curve::Standard)
            .value(&ctx, bottom_target);
        let sidebar_exposure = motion::Animated::new("shell/sidebar-exposure")
            .with_duration(time)
            .with_easing(Curve::EaseOut)
            .bool(&ctx, target.sidebar > 0.0);
        let zone_exposure = motion::Animated::new("shell/zone-exposure")
            .with_duration(time)
            .with_easing(Curve::EaseOut)
            .bool(&ctx, target.zone > 0.0);
        let bottom_exposure = motion::Animated::new("shell/bottom-exposure")
            .with_duration(time)
            .with_easing(Curve::EaseOut)
            .bool(&ctx, bottom_zone || expanded_bottom);
        self.ui.sidebar_exposure = sidebar_exposure;
        self.ui.bottom_open = bottom_zone || expanded_bottom;
        self.ui.bottom_exposure = bottom_exposure;

        let layout = ShellLayout {
            sidebar,
            rail: target.rail,
            zone,
            chat: (width - sidebar - target.rail - zone).max(0.0),
        };
        if self.frames < 2 && std::env::var("RCHAMBER_LAYOUT_LOG").is_ok() {
            eprintln!(
                "layout sidebar={} rail={} zone={} chat={}",
                layout.sidebar, layout.rail, layout.zone, layout.chat
            );
        }

        let p = self.palette.clone();

        if layout.sidebar > 0.01 {
            egui::Panel::left("sidebar")
                .resizable(false)
                .exact_size(layout.sidebar)
                .show_separator_line(false)
                .frame(egui::Frame::new().fill(p.bg_soft))
                .show(root, |ui| {
                    ui.set_opacity(sidebar_exposure);
                    let full = egui::Rect::from_min_size(
                        ui.max_rect().min,
                        Vec2::new(sidebar_full, ui.max_rect().height()),
                    );
                    let mut child = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(full)
                            .layout(Layout::top_down(Align::Min)),
                    );
                    sidebar::show(&mut child, self);
                });
        }

        egui::Panel::top("shell-header")
            .exact_size(header::HEADER_HEIGHT)
            .show_separator_line(false)
            .frame(egui::Frame::new().fill(p.bg).inner_margin(Margin {
                left: 16,
                right: 12,
                top: 0,
                bottom: 0,
            }))
            .show(root, |ui| {
                header::show(ui, self);
            });

        if layout.rail > 0.0 {
            egui::Panel::right("activity-rail")
                .resizable(false)
                .exact_size(layout.rail)
                .show_separator_line(false)
                .frame(egui::Frame::new().fill(p.bg_soft))
                .show(root, |ui| {
                    rail::show(ui, self);
                });
        }

        let mut git_shown = false;

        if layout.zone > 0.01 {
            egui::Panel::right("context-panel")
                .resizable(false)
                .exact_size(layout.zone)
                .show_separator_line(false)
                .frame(egui::Frame::new().fill(p.bg))
                .show(root, |ui| {
                    let card = ui.max_rect();
                    let divider = ui.painter().clone();
                    ui.set_opacity(zone_exposure);
                    if self.ui.zone == PanelZone::Right {
                        surfaces::set_panel_zone(ui.ctx(), PanelZone::Right);
                        match self.ui.surface {
                            Surface::Session => context_panel::show(ui, self),
                            Surface::Context => crate::context_dialog::show_panel(ui, self),
                            Surface::Changes => changes::show(ui, self),
                            Surface::Git => {
                                git_shown = true;
                                surfaces::git::show(ui, self);
                            }
                            Surface::Files => surfaces::files::show(ui, self),
                            Surface::Terminal => surfaces::terminal::show(ui, self),
                            Surface::Extension => crate::extension_panel::show(ui, self),
                        }
                    }
                    divider.vline(
                        card.left() + theme::BORDER,
                        card.y_range(),
                        Stroke::new(theme::BORDER, fade(p.border, zone_exposure)),
                    );
                });
        }

        egui::CentralPanel::default()
            .frame(egui::Frame::new().fill(p.bg))
            .show(root, |ui| {
                if bottom > 1.0 {
                    egui::Panel::bottom("zone-bottom")
                        .resizable(false)
                        .exact_size(bottom)
                        .show_separator_line(false)
                        .frame(egui::Frame::new().fill(p.bg))
                        .show(ui, |ui| {
                            let card = ui.max_rect();
                            ui.painter().hline(
                                card.x_range(),
                                card.top() + theme::BORDER,
                                Stroke::new(theme::BORDER, fade(p.border, bottom_exposure)),
                            );
                            ui.set_opacity(bottom_exposure);
                            if self.ui.zone == PanelZone::Bottom {
                                surfaces::set_panel_zone(ui.ctx(), PanelZone::Bottom);
                                match self.ui.surface {
                                    Surface::Session => context_panel::show(ui, self),
                                    Surface::Context => crate::context_dialog::show_panel(ui, self),
                                    Surface::Changes => changes::show(ui, self),
                                    Surface::Git => {
                                        git_shown = true;
                                        surfaces::git::show(ui, self);
                                    }
                                    Surface::Files => surfaces::files::show(ui, self),
                                    Surface::Terminal => surfaces::terminal::show(ui, self),
                                    Surface::Extension => crate::extension_panel::show(ui, self),
                                }
                            }
                        });
                }
                let remaining = ui.available_rect_before_wrap();
                if remaining.height() > 1.0 && !expanded {
                    let mut body = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(remaining)
                            .layout(Layout::top_down(Align::Min)),
                    );
                    if self.model.active.is_some() {
                        chat::show(&mut body, self);
                    } else {
                        home::show(&mut body, self);
                    }
                }
            });

        if !git_shown {
            surfaces::git::mark_hidden(&ctx);
        }

        if layout.sidebar > 0.5 && sidebar_exposure > 0.99 {
            let handle = egui::Rect::from_min_max(
                egui::pos2(sidebar - RESIZE_HANDLE * 0.5, 0.0),
                egui::pos2(sidebar + RESIZE_HANDLE * 0.5, ctx.content_rect().bottom()),
            );
            let response = egui::Area::new(Id::unique("shell/sidebar-resize"))
                .order(egui::Order::Middle)
                .fixed_pos(handle.min)
                .show(&ctx, |ui| {
                    let (rect, response) = ui.allocate_exact_size(handle.size(), Sense::drag());
                    if response.hovered() || response.dragged() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                        ui.painter().rect_filled(
                            rect,
                            0.0,
                            if response.dragged() {
                                p.border_hover
                            } else {
                                fade(p.border_hover, 0.8)
                            },
                        );
                    }
                    response
                })
                .inner;
            if response.dragged() {
                self.settings.sidebar_width = (self.settings.sidebar_width
                    + response.drag_delta().x)
                    .clamp(SIDEBAR_MIN, SIDEBAR_MAX);
            }
            self.ui.sidebar_dragging = response.dragged();
            if response.drag_stopped() {
                self.settings.save();
            }
        } else {
            self.ui.sidebar_dragging = false;
        }

        if layout.zone > 0.5 && zone_exposure > 0.99 && !expanded {
            let zone_left = ctx.content_rect().right() - layout.rail - layout.zone;
            let border = zone_left + theme::BORDER * 0.5;
            let handle = egui::Rect::from_min_max(
                egui::pos2(border - ZONE_HANDLE * 0.5, header::HEADER_HEIGHT),
                egui::pos2(
                    border + ZONE_HANDLE * 0.5,
                    ctx.content_rect().bottom() - 8.0,
                ),
            );
            let response = egui::Area::new(Id::unique("shell/zone-resize"))
                .order(egui::Order::Middle)
                .fixed_pos(handle.min)
                .show(&ctx, |ui| {
                    let (_, response) = ui.allocate_exact_size(handle.size(), Sense::drag());
                    if response.hovered() || response.dragged() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                    }
                    response
                })
                .inner;
            if response.dragged() {
                let ceiling = zone_ceiling(width - layout.rail);
                let current = self.ui.zone_width_for(self.ui.surface);
                let next = (current - response.drag_delta().x).clamp(ZONE_MIN, ceiling);
                if self.ui.surface == Surface::Extension
                    && let Some(id) = self.ui.extension_panel.clone()
                {
                    self.ui.extension_widths.insert(id.clone(), next);
                    self.ui.extension_user_widths.insert(id);
                } else {
                    self.ui.zone_width = next;
                }
            }
            self.ui.zone_dragging = response.dragged();
            if response.drag_stopped() && self.ui.surface != Surface::Extension {
                self.settings.zone_width = self.ui.zone_width;
                self.settings.save();
            }
        } else {
            self.ui.zone_dragging = false;
        }

        if bottom_exposure > 0.99 && !expanded {
            let border = ctx.content_rect().bottom() - bottom + theme::BORDER * 0.5;
            let handle = egui::Rect::from_min_max(
                egui::pos2(layout.sidebar, border - BOTTOM_HANDLE * 0.5),
                egui::pos2(
                    ctx.content_rect().right() - layout.rail,
                    border + BOTTOM_HANDLE * 0.5,
                ),
            );
            let response = egui::Area::new(Id::unique("shell/bottom-resize"))
                .order(egui::Order::Middle)
                .fixed_pos(handle.min)
                .show(&ctx, |ui| {
                    let (_, response) = ui.allocate_exact_size(handle.size(), Sense::drag());
                    if response.hovered() || response.dragged() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
                    }
                    response
                })
                .inner;
            if response.dragged() {
                let ceiling = bottom_ceiling(body_height);
                self.ui.bottom_height =
                    (self.ui.bottom_height - response.drag_delta().y).clamp(BOTTOM_MIN, ceiling);
            }
            self.ui.bottom_dragging = response.dragged();
            if response.drag_stopped() {
                self.settings.bottom_height = self.ui.bottom_height;
                self.settings.save();
            }
        } else {
            self.ui.bottom_dragging = false;
        }

        if let Some(zone) = surfaces::take_zone_request(&ctx) {
            self.ui.zone = zone;
            self.ui.context_open = true;
        }
        if surfaces::take_close_request(&ctx) {
            self.ui.context_open = false;
            self.ui.expanded = false;
        }

        if let Some(drag) = surfaces::tab_drag(&ctx) {
            let content = ctx.content_rect();
            let left = layout.sidebar + 12.0;
            let right = (content.right() - layout.rail - layout.zone - 12.0).max(left + 24.0);
            let target = egui::Rect::from_min_max(
                egui::pos2(left, content.bottom() - DROP_TARGET_HEIGHT - 12.0),
                egui::pos2(right, content.bottom() - 12.0),
            );
            let show_target = self.ui.zone == PanelZone::Right && !self.ui.expanded;
            if show_target && drag.outside && (drag.active || drag.released.is_some()) {
                panel_drop_overlay(&ctx, &p, &drag, target);
            }
            if let Some(pos) = drag.released {
                if show_target && target.contains(pos) {
                    self.ui.zone = PanelZone::Bottom;
                    self.ui.context_open = true;
                }
                surfaces::clear_tab_drag(&ctx);
            } else if !ctx.input(|input| input.pointer.any_down()) {
                surfaces::clear_tab_drag(&ctx);
            }
        }

        crate::chrome::titlebar_controls(&ctx, self, &p);

        self.extension_install_dialog(&ctx);
        self.connect_link_dialog(&ctx);
        self.capability_dialog(&ctx);
        crate::first_run::show(&ctx, self);
        crate::tour::show(&ctx, self);
        crate::overview::show(&ctx, self);
        crate::worktrees::show(&ctx, self);
        crate::runs::show(&ctx, self);
        crate::schedule::show(&ctx, self);
        crate::goals::show(&ctx, self);
        crate::export::dialog(&ctx, self);
        if self.ui.show_settings {
            settings::show(&ctx, self);
        } else {
            settings::reset(&ctx);
        }
        if self.ui.palette_open {
            palette::show(&ctx, self);
        } else {
            palette::reset(&ctx);
        }
        crate::update::show(&ctx, self);
        surfaces::git::show_dirty_switch_modal(&ctx, self);
        self.rename_dialog(&ctx);
        crate::add_project::show(&ctx, self);
        settings::connection_dialogs(&ctx, self);
        crate::settings_integrations::show_project_trust_prompt(&ctx, self);
        self.toasts(&ctx, layout.rail);
        crate::voice::overlay(&ctx, self, &p);
        crate::quick_chat::show(&ctx, self);
        self.sync_viewer_selection(&ctx);

        self.frames += 1;
        if !self.screenshot_taken
            && let Ok(path) = std::env::var("RCHAMBER_SCREENSHOT")
        {
            if self.frames >= 45 && self.started.elapsed() > Duration::from_millis(15000) {
                self.screenshot_taken = true;
                let _ = std::fs::remove_file(&path);
                let repaint = ctx.clone();
                ctx.request_screenshot(move |image| {
                    let [width, height] = image.size;
                    let mut rgba = Vec::with_capacity(width * height * 4);
                    for pixel in &image.pixels {
                        rgba.extend_from_slice(&[pixel.r(), pixel.g(), pixel.b(), pixel.a()]);
                    }
                    if let Some(buffer) =
                        image::RgbaImage::from_raw(width as u32, height as u32, rgba)
                    {
                        let _ = buffer.save(&path);
                    }
                    repaint.send_viewport_cmd(egui::ViewportCommand::Close);
                });
                ctx.request_repaint();
            } else {
                ctx.request_repaint();
            }
        }

        if self.model.drafts_changed_at > self.last_draft_save + 500.0 {
            let now = rchamber_app::now_ms();
            self.last_draft_save = now;
            self.model.drafts_changed_at = now;
            crate::persist::save_drafts(&self.model.drafts);
        }

        crate::chrome::place_traffic_lights(frame, &ctx);
        crate::perf::on_frame(&ctx, self, perf_frame.elapsed(), self.frames);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan(width: f32, sidebar_open: bool, zone_open: bool) -> (f32, f32, f32, f32) {
        let layout = solve_layout(width, sidebar_open, true, zone_open, 280.0, 640.0);
        (layout.sidebar, layout.rail, layout.zone, layout.chat)
    }

    #[test]
    fn viewer_selection_actions_fire_only_when_the_snapshot_changes() {
        let mut last = None;
        // Nothing selected on either side: no action.
        assert!(viewer_selection_action(&mut last, None).is_none());
        assert_eq!(last, None);

        let json = r#"{"kind":"table","source":"sqlite","rowStart":2,"rowEnd":3,"text":"SQLite"}"#;
        let action =
            viewer_selection_action(&mut last, Some(json.to_string())).expect("first selection");
        match action {
            Action::SetViewerSelection(Some(value)) => {
                assert_eq!(value["kind"], "table");
                assert_eq!(value["rowStart"], 2);
                assert_eq!(value["text"], "SQLite");
            }
            other => panic!("expected a viewer selection action, got {other:?}"),
        }
        assert_eq!(last.as_deref(), Some(json));
        // Identical snapshot again: nothing is sent.
        assert!(viewer_selection_action(&mut last, Some(json.to_string())).is_none());
        // A different snapshot is sent.
        let next = r#"{"kind":"passages","source":"docx","blocks":[],"text":"> Source"}"#;
        assert!(matches!(
            viewer_selection_action(&mut last, Some(next.to_string())),
            Some(Action::SetViewerSelection(Some(_)))
        ));
        assert_eq!(last.as_deref(), Some(next));
        // Cleared selection sends None once.
        assert!(matches!(
            viewer_selection_action(&mut last, None),
            Some(Action::SetViewerSelection(None))
        ));
        assert_eq!(last, None);
        assert!(viewer_selection_action(&mut last, None).is_none());
    }

    #[test]
    fn viewer_selection_actions_treat_corrupt_json_as_cleared() {
        let mut last = Some("previous".to_string());
        let action = viewer_selection_action(&mut last, Some("{not json".to_string()));
        assert!(matches!(action, Some(Action::SetViewerSelection(None))));
        assert_eq!(last.as_deref(), Some("{not json"));
        assert!(viewer_selection_action(&mut last, Some("{not json".to_string())).is_none());
    }

    #[test]
    fn zone_closed_uses_full_residual() {
        assert_eq!(plan(1440.0, true, false), (280.0, 44.0, 0.0, 1116.0));
    }

    #[test]
    fn zone_folds_sidebar_before_displacing() {
        assert_eq!(plan(900.0, true, true), (0.0, 44.0, 536.0, 320.0));
        assert_eq!(plan(1024.0, true, true), (0.0, 44.0, 640.0, 340.0));
        assert_eq!(plan(1320.0, true, true), (280.0, 44.0, 640.0, 356.0));
    }

    #[test]
    fn zone_clamps_to_the_row_and_keeps_the_chat_minimum() {
        assert_eq!(plan(600.0, true, true), (0.0, 44.0, 236.0, 320.0));
        assert_eq!(plan(400.0, true, true), (0.0, 44.0, 36.0, 320.0));
    }

    #[test]
    fn extension_surface_keeps_its_own_width() {
        let mut ui = UiState {
            zone_width: 400.0,
            ..UiState::default()
        };
        ui.extension_panel = Some("deploys".into());
        assert_eq!(ui.zone_width_for(Surface::Session), 400.0);
        assert_eq!(ui.zone_width_for(Surface::Extension), 400.0);
        ui.extension_widths.insert("deploys".into(), 560.0);
        assert_eq!(ui.zone_width_for(Surface::Extension), 560.0);
        ui.extension_panel = Some("other".into());
        assert_eq!(ui.zone_width_for(Surface::Extension), 400.0);
    }

    #[test]
    fn reference_easing_hits_endpoints() {
        assert!(ease_shell(0.0).abs() < 1e-4);
        assert!((ease_shell(1.0) - 1.0).abs() < 1e-4);
        assert!(ease_shell(0.5) > 0.4);
        assert!(ease_shell(0.5) < 0.8);
    }

    #[test]
    fn toast_width_matches_reference() {
        assert_eq!(TOAST_WIDTH, 356.0);
        assert_eq!(TOAST_INSET, 24.0);
        assert_eq!(TOAST_PAD_X, 14);
        assert_eq!(TOAST_PAD_Y, 12);
    }

    #[test]
    fn zone_card_uses_the_muted_surface() {
        let dark = Palette::dark();
        assert_eq!(zone_card_fill(&dark), dark.bg_soft);
        let light = Palette::light();
        assert_eq!(
            zone_card_fill(&light),
            light.mix(light.bg_soft, light.bg, 0.5)
        );
    }

    #[test]
    fn panel_size_bounds_match_the_reference() {
        assert_eq!(ZONE_MIN, 320.0);
        assert_eq!(CHAT_MIN, 320.0);
        assert_eq!(BOTTOM_MIN, 160.0);
        assert_eq!(BOTTOM_CHAT_MIN, 200.0);
        assert_eq!(zone_ceiling(1600.0), 1280.0);
        assert_eq!(zone_ceiling(500.0), 320.0);
        assert_eq!(bottom_ceiling(900.0), 700.0);
        assert_eq!(bottom_ceiling(300.0), 160.0);
    }

    #[test]
    fn resize_motion_is_immediate_while_dragging() {
        assert_eq!(resize_duration(false, false, 0.18), 0.18);
        assert_eq!(resize_duration(true, false, 0.18), 0.0);
        assert_eq!(resize_duration(false, true, 0.18), 0.0);
    }

    #[test]
    fn zone_width_is_not_capped_below_the_chat_minimum() {
        let layout = solve_layout(2000.0, false, true, true, 280.0, 1000.0);
        assert_eq!(layout.zone, 1000.0);
        assert_eq!(layout.chat, 956.0);
        let layout = solve_layout(2600.0, false, true, true, 280.0, 1400.0);
        assert_eq!(layout.zone, 1400.0);
        assert_eq!(layout.chat, 1156.0);
    }

    #[test]
    fn expanded_zone_fills_the_row_right_of_the_sidebar() {
        assert_eq!(expanded_layout(1440.0, 44.0, true, 280.0), (280.0, 1116.0));
        assert_eq!(expanded_layout(1440.0, 44.0, false, 280.0), (0.0, 1396.0));
        assert_eq!(expanded_layout(900.0, 44.0, true, 280.0), (280.0, 576.0));
        assert_eq!(expanded_layout(600.0, 44.0, true, 280.0), (0.0, 556.0));
        assert_eq!(expanded_layout(300.0, 44.0, true, 280.0), (0.0, 256.0));
    }

    #[test]
    fn expanded_bottom_takes_the_whole_chat_column() {
        assert_eq!(expanded_bottom_height(900.0), 900.0);
        assert!(expanded_bottom_height(900.0) > bottom_ceiling(900.0));
        assert_eq!(expanded_bottom_height(0.0), 0.0);
    }

    #[test]
    fn toast_lifetime_is_one_value_for_every_kind() {
        assert_eq!(rchamber_app::state::TOAST_LIFETIME_MS, 4_000.0);
        for kind in [
            ToastKind::Info,
            ToastKind::Success,
            ToastKind::Warning,
            ToastKind::Error,
        ] {
            let mut model = AppModel::default();
            model.toast(kind, "message");
            model.toasts[0].created = rchamber_app::now_ms() - 3_900.0;
            model.expire_toasts();
            assert_eq!(model.toasts.len(), 1);
            model.toasts[0].created = rchamber_app::now_ms() - 4_200.0;
            model.expire_toasts();
            assert!(model.toasts.is_empty());
        }
    }

    #[test]
    fn toast_ring_runs_down_over_the_toast_lifetime() {
        let lifetime = (rchamber_app::state::TOAST_LIFETIME_MS / 1000.0) as f32;
        let full = std::f32::consts::TAU;
        assert!((toast_ring_sweep(0.0, lifetime) - full).abs() < 1e-4);
        assert!((toast_ring_sweep(lifetime * 0.5, lifetime) - full * 0.5).abs() < 1e-4);
        assert_eq!(toast_ring_sweep(lifetime, lifetime), 0.0);
        assert_eq!(toast_ring_sweep(lifetime + 1.0, lifetime), 0.0);
        assert_eq!(toast_ring_sweep(1.0, 0.0), 0.0);
    }

    #[test]
    fn toast_expiry_holds_while_paused() {
        let mut model = AppModel::default();
        model.toast(ToastKind::Error, "message");
        model.toasts[0].created = rchamber_app::now_ms() - 10_000.0;
        model.toasts_paused = true;
        model.expire_toasts();
        assert_eq!(model.toasts.len(), 1);
        model.toasts_paused = false;
        model.expire_toasts();
        assert!(model.toasts.is_empty());
    }

    #[test]
    fn panel_geometry_persists_in_settings() {
        let settings = Settings {
            zone_width: 512.0,
            bottom_height: 260.0,
            ..Settings::default()
        };
        let text = serde_json::to_string(&settings).unwrap();
        let back: Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(back.zone_width, 512.0);
        assert_eq!(back.bottom_height, 260.0);
        let defaults: Settings = serde_json::from_str("{}").unwrap();
        assert_eq!(defaults.zone_width, 340.0);
        assert_eq!(defaults.bottom_height, 210.0);
    }
}

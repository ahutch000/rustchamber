//! Settings → Integrations: curated remote MCP catalog, read-only OpenCode
//! config scan, the consent sheet for install/uninstall/backup restore, and
//! the project config trust prompt / review modal.
//!
//! Nothing here writes OpenCode config directly: the page only previews an
//! edit and asks the backend to apply it after the user confirms.

use std::path::{Path, PathBuf};

use eframe::egui::{
    self, Align, Color32, CornerRadius, Id, Layout, Margin, RichText, ScrollArea, Stroke, Ui, Vec2,
};
use rchamber_app::integrations::{self, Integration, IntegrationAuth};
use rchamber_app::opencode_config::{
    self, ConfigEditPlan, ConfigFileScan, ConfigScope, DiffKind, LocalScan, McpSummary,
};
use rchamber_app::{Action, ActiveProjectConfigTrust};
use rchamber_trust::{ProjectConfigStatus, short_hash};

use crate::app::RustChamber;
use crate::icons::{self, Icon};
use crate::overlay;
use crate::settings::{page_column, page_header};
use crate::theme::{self, Palette};
use crate::widgets;

const DIFF_MAX_HEIGHT: f32 = 260.0;
const CONSENT_WIDTH: f32 = 660.0;
const TRUST_WIDTH: f32 = 560.0;

/// What the consent sheet will apply if confirmed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConsentKind {
    Install { entry_id: String },
    Uninstall { id: String },
    Restore { backup: String },
}

/// Open consent sheet: what to edit and which config file scope.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConsentState {
    pub kind: ConsentKind,
    pub scope: ConfigScope,
}

/// Inline notice shown after a result arrives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Notice {
    pub text: String,
    pub error: bool,
}

/// Page and prompt state stored on [`crate::app::UiState`].
#[derive(Default)]
pub struct IntegrationsUi {
    pub query: String,
    pub category: Option<String>,
    pub scan: Option<LocalScan>,
    scan_key: Option<String>,
    scan_seq: u64,
    pub consent: Option<ConsentState>,
    pub notice: Option<Notice>,
    last_result_seq: u64,
    pub trust_review: bool,
    pub next_request: u64,
    /// Hash of the active project config the user dismissed the prompt for in
    /// this session.
    pub prompt_dismissed_hash: Option<String>,
}

impl IntegrationsUi {
    pub fn request_id(&mut self) -> u64 {
        self.next_request = self.next_request.wrapping_add(1).max(1);
        self.next_request
    }
}

/// Settings → Integrations page.
pub fn show(ui: &mut Ui, app: &mut RustChamber, p: &Palette) {
    let ctx = ui.ctx().clone();
    let mut state = std::mem::take(&mut app.ui.integrations);
    apply_result(&mut state, app);
    let local = crate::worktrees::is_local(app);
    let project_dir = app
        .model
        .workspace
        .clone()
        .filter(|dir| !dir.trim().is_empty());
    let first_open_local = local && state.scan.is_none();
    refresh_scan(&mut state, app, local, project_dir.as_deref());
    if first_open_local {
        app.backend.send(Action::RefreshProjectTrust);
    }

    page_column(ui, |ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        page_header(
            ui,
            p,
            "Integrations",
            "Browse curated remote MCP servers and manage the local OpenCode config they connect to. Installs always show the exact file, key and diff before anything is written.",
        );
        ui.add_space(theme::SPACE_4);
        if let Some(notice) = &state.notice {
            notice_banner(ui, p, notice);
            ui.add_space(12.0);
        }
        if !local {
            remote_notice(ui, app, p);
            ui.add_space(16.0);
        } else {
            config_status_card(ui, app, &mut state, p, project_dir.as_deref());
            ui.add_space(16.0);
        }
        catalog_section(ui, app, &mut state, p, local, project_dir.as_deref());
        ui.add_space(20.0);
        source_note(ui, p);
    });

    if state.trust_review {
        trust_modal(&ctx, app, &mut state, p, false);
    } else {
        consent_modal(&ctx, app, &mut state, p, local, project_dir.as_deref());
    }
    app.ui.integrations = state;
}

/// App-level prompt shown when the active local project's OpenCode config adds
/// MCP servers or plugins that the user has not trusted at this exact hash.
pub fn show_project_trust_prompt(ctx: &egui::Context, app: &mut RustChamber) {
    if !crate::worktrees::is_local(app) {
        return;
    }
    let Some(active) = app.model.project_trust.active.clone() else {
        return;
    };
    if !active.status.needs_prompt() {
        return;
    }
    let hash = active.status.fingerprint().hash.clone();
    if app.ui.integrations.prompt_dismissed_hash.as_deref() == Some(hash.as_str()) {
        return;
    }
    let p = app.palette.clone();
    let mut state = std::mem::take(&mut app.ui.integrations);
    // Reuse the trust modal renderer; it returns an action when the user
    // chooses Trust, Keep blocked, or dismisses.
    let choice = render_trust_modal(ctx, &active, &p, true);
    match choice {
        TrustChoice::Trust(trusted) => {
            let request_id = state.request_id();
            app.backend.send(Action::SetProjectConfigTrust {
                directory: active.directory.clone(),
                trusted,
                request_id,
            });
        }
        TrustChoice::Dismiss => {
            state.prompt_dismissed_hash = Some(hash);
        }
        TrustChoice::Open => {}
    }
    app.ui.integrations = state;
}

fn apply_result(state: &mut IntegrationsUi, app: &RustChamber) {
    let Some(result) = app.model.mcp_result.clone() else {
        return;
    };
    if result.seq <= state.last_result_seq {
        return;
    }
    state.last_result_seq = result.seq;
    state.notice = Some(match &result.result {
        Ok(view) => {
            let verb = match (result.operation.as_str(), view.operation.as_str()) {
                ("install", "Replace") => "Replaced",
                ("install", _) => "Installed",
                ("uninstall", _) => "Removed",
                ("restore", _) => "Restored backup for",
                _ => "Updated",
            };
            let backup = view
                .backup
                .as_ref()
                .map(|path| format!(" Backup: {path}."))
                .unwrap_or_default();
            if result.operation == "restore" {
                Notice {
                    text: format!(
                        "Restored backup for {}. File: {}.{backup}",
                        result.label, view.path
                    ),
                    error: false,
                }
            } else {
                Notice {
                    text: format!(
                        "{verb} \"{}\" in {}. File: {}. Key: {}.{backup}",
                        result.label,
                        result.scope.label().to_lowercase(),
                        view.path,
                        view.key,
                    ),
                    error: false,
                }
            }
        }
        Err(message) => Notice {
            text: format!("Could not update \"{}\": {message}", result.label),
            error: true,
        },
    });
}

fn refresh_scan(
    state: &mut IntegrationsUi,
    app: &RustChamber,
    local: bool,
    project_dir: Option<&str>,
) {
    let key = format!("{local}:{}", project_dir.unwrap_or(""));
    let stale = state.scan_key.as_deref() != Some(key.as_str())
        || state.scan_seq != app.model.mcp_result_seq
        || (local && state.scan.is_none());
    if !stale {
        return;
    }
    state.scan_key = Some(key);
    state.scan_seq = app.model.mcp_result_seq;
    state.scan = if local {
        Some(opencode_config::scan_local(project_dir.map(Path::new)))
    } else {
        None
    };
}

fn card_frame(p: &Palette) -> egui::Frame {
    egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(theme::HAIRLINE, p.border))
        .corner_radius(CornerRadius::same(theme::radius::LG))
        .inner_margin(Margin::same(16))
}

fn muted_wrapped(ui: &mut Ui, p: &Palette, text: &str) {
    ui.add(
        egui::Label::new(
            RichText::new(text)
                .font(theme::font(theme::TEXT_META))
                .color(p.fg_muted),
        )
        .wrap(),
    );
}

fn notice_banner(ui: &mut Ui, p: &Palette, notice: &Notice) {
    let (fg, bg, border, icon) = if notice.error {
        (p.error_text, p.error_soft, p.error_border, Icon::Warning)
    } else {
        (
            p.success_text,
            p.success_soft,
            p.success_border,
            Icon::CircleCheck,
        )
    };
    egui::Frame::new()
        .fill(bg)
        .stroke(Stroke::new(theme::HAIRLINE, border))
        .corner_radius(CornerRadius::same(theme::radius::MD))
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                icons::icon(ui, icon, 14.0, fg);
                ui.add(
                    egui::Label::new(
                        RichText::new(&notice.text)
                            .font(theme::font(theme::TEXT_UI_LABEL))
                            .color(fg),
                    )
                    .wrap(),
                );
            });
        });
}

fn remote_notice(ui: &mut Ui, app: &RustChamber, p: &Palette) {
    let name = app
        .model
        .connections
        .active_connection()
        .map(|connection| connection.display_name())
        .unwrap_or_else(|| "a remote server".into());
    egui::Frame::new()
        .fill(p.info_soft)
        .stroke(Stroke::new(theme::HAIRLINE, p.info_border))
        .corner_radius(CornerRadius::same(theme::radius::LG))
        .inner_margin(Margin::same(14))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                icons::icon(ui, Icon::Info, 16.0, p.info_text);
                ui.label(
                    RichText::new("Read-only on this connection")
                        .font(theme::font_semibold(theme::TEXT_UI_LABEL))
                        .color(p.fg),
                );
            });
            muted_wrapped(
                ui,
                p,
                &format!(
                    "Connected to {name}. RustChamber manages the local OpenCode config only: it never reads or edits config files on remote or SSH servers, and installing or removing servers is disabled here. You can still browse the bundled catalog and open each provider's documentation."
                ),
            );
        });
}

fn status_pill(ui: &mut Ui, label: &str, fg: Color32, bg: Color32, icon: Option<Icon>) {
    widgets::pill(ui, label, fg, bg, icon);
}

fn config_status_card(
    ui: &mut Ui,
    app: &mut RustChamber,
    state: &mut IntegrationsUi,
    p: &Palette,
    project_dir: Option<&str>,
) {
    card_frame(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            icons::icon(ui, Icon::File, 16.0, p.fg_muted);
            ui.label(
                RichText::new("Local OpenCode config")
                    .font(theme::font_semibold(theme::TEXT_UI_HEADER))
                    .color(p.fg),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::ghost_button(ui, "Refresh", Some(Icon::Refresh), p).clicked() {
                    state.scan = None;
                    state.scan_key = None;
                    app.backend.send(Action::RefreshProjectTrust);
                    ui.ctx().request_repaint();
                }
            });
        });
        let Some(scan) = state.scan.clone() else {
            muted_wrapped(ui, p, "Scanning the local OpenCode config…");
            return;
        };
        if let Some(error) = &scan.error {
            muted_wrapped(ui, p, error);
        }
        config_file_row(ui, p, "Global", scan.global.as_ref());
        match project_dir {
            Some(dir) => {
                config_file_row(ui, p, "Project", scan.project.as_ref());
                muted_wrapped(
                    ui,
                    p,
                    &format!("Active project folder: {dir}"),
                );
                project_trust_row(ui, app, state, p);
            }
            None => {
                muted_wrapped(
                    ui,
                    p,
                    "No local project is open, so only the global config is scanned. Open a project to detect and manage project-level MCP servers.",
                );
            }
        }
        server_mcp_row(ui, app, p);
        backups_row(ui, state, p, &scan, project_dir.is_some());
    });
}

fn config_file_row(ui: &mut Ui, p: &Palette, label: &str, scan: Option<&ConfigFileScan>) {
    let Some(scan) = scan else {
        return;
    };
    egui::Frame::new()
        .fill(p.bg_soft)
        .corner_radius(CornerRadius::same(theme::radius::MD))
        .inner_margin(Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 4.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.label(
                    RichText::new(format!("{label} config"))
                        .font(theme::font_medium(theme::TEXT_UI_LABEL))
                        .color(p.fg),
                );
                if let Some(error) = &scan.error {
                    status_pill(
                        ui,
                        "Cannot parse",
                        p.error_text,
                        p.error_soft,
                        Some(Icon::Warning),
                    );
                    let _ = error;
                } else if scan.exists {
                    status_pill(
                        ui,
                        "Found",
                        p.success_text,
                        p.success_soft,
                        Some(Icon::CircleCheck),
                    );
                } else {
                    status_pill(
                        ui,
                        "Not created yet",
                        p.fg_muted,
                        p.tag_bg,
                        Some(Icon::Circle),
                    );
                }
                if scan.exists && scan.error.is_none() {
                    let mcp = scan.mcp.len();
                    let plugins = scan.plugins.len();
                    ui.label(
                        RichText::new(format!("{mcp} MCP · {plugins} plugin"))
                            .font(theme::font(theme::TEXT_META))
                            .color(p.fg_faint),
                    );
                }
            });
            ui.add(
                egui::Label::new(
                    RichText::new(scan.path.to_string_lossy())
                        .font(theme::font_mono(theme::TEXT_TAG))
                        .color(p.fg_muted),
                )
                .wrap(),
            );
            if let Some(error) = &scan.error {
                muted_wrapped(ui, p, error);
            }
        });
}

fn project_trust_row(ui: &mut Ui, app: &mut RustChamber, state: &mut IntegrationsUi, p: &Palette) {
    let active = app.model.project_trust.active.clone();
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.label(
            RichText::new("Project config trust")
                .font(theme::font_medium(theme::TEXT_UI_LABEL))
                .color(p.fg),
        );
        match &active {
            Some(active) => {
                let (label, fg, bg, icon) = trust_tone(&active.status, p);
                status_pill(ui, label, fg, bg, Some(icon));
                if let Some(error) = &active.parse_error {
                    status_pill(
                        ui,
                        "Cannot parse",
                        p.error_text,
                        p.error_soft,
                        Some(Icon::Warning),
                    );
                    let _ = error;
                }
                if widgets::ghost_button(ui, "Review trust", Some(Icon::Shield), p).clicked() {
                    state.trust_review = true;
                }
            }
            None => {
                status_pill(ui, "Not loaded", p.fg_muted, p.tag_bg, Some(Icon::Circle));
            }
        }
    });
    if let Some(active) = &active {
        let fingerprint = active.status.fingerprint();
        muted_wrapped(
            ui,
            p,
            &format!(
                "Fingerprint {} · File: {}",
                short_hash(&fingerprint.hash),
                active.path
            ),
        );
        if let Some(error) = &active.parse_error {
            muted_wrapped(ui, p, &format!("Config cannot be parsed yet: {error}"));
        } else if let Some(reason) = active.status.write_block_reason() {
            muted_wrapped(
                ui,
                p,
                &format!("Project-config writes are blocked: {reason}"),
            );
        } else {
            muted_wrapped(
                ui,
                p,
                "This project config is trusted at this exact fingerprint, so installing into the project config is allowed. If the file changes, you will be asked again.",
            );
        }
    }
}

fn trust_tone(status: &ProjectConfigStatus, p: &Palette) -> (&'static str, Color32, Color32, Icon) {
    match status {
        ProjectConfigStatus::Trusted(_) => {
            ("Trusted", p.success_text, p.success_soft, Icon::ShieldCheck)
        }
        ProjectConfigStatus::Blocked(_) => ("Blocked", p.error_text, p.error_soft, Icon::Shield),
        ProjectConfigStatus::Changed { .. } => (
            "Changed — review",
            p.warning_text,
            p.warning_soft,
            Icon::Warning,
        ),
        ProjectConfigStatus::Untrusted(_) => ("Not reviewed", p.fg_muted, p.tag_bg, Icon::Circle),
    }
}

fn server_mcp_row(ui: &mut Ui, app: &RustChamber, p: &Palette) {
    let servers = &app.model.mcp;
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.label(
            RichText::new("Reported by OpenCode")
                .font(theme::font_medium(theme::TEXT_UI_LABEL))
                .color(p.fg),
        );
        if servers.is_empty() {
            status_pill(
                ui,
                "None reported yet",
                p.fg_muted,
                p.tag_bg,
                Some(Icon::Circle),
            );
        } else {
            let connected = servers
                .iter()
                .filter(|server| server.is_connected())
                .count();
            status_pill(
                ui,
                &format!("{} · {connected} connected", servers.len()),
                p.info_text,
                p.info_soft,
                Some(Icon::Server),
            );
        }
    });
    if !servers.is_empty() {
        let names: Vec<String> = servers
            .iter()
            .map(|server| {
                let state = if server.is_connected() {
                    "connected"
                } else {
                    "not connected"
                };
                format!("{} ({state})", server.name)
            })
            .collect();
        muted_wrapped(ui, p, &names.join(" · "));
    } else {
        muted_wrapped(
            ui,
            p,
            "OpenCode reports its MCP server list after it starts; saved config entries are detected from the files above.",
        );
    }
}

fn backups_row(
    ui: &mut Ui,
    state: &mut IntegrationsUi,
    p: &Palette,
    scan: &LocalScan,
    has_project: bool,
) {
    let mut backups: Vec<(ConfigScope, PathBuf)> = Vec::new();
    if let Some(file) = scan.global.as_ref().map(|file| &file.path) {
        for backup in opencode_config::list_backups(file) {
            backups.push((ConfigScope::Global, backup));
        }
    }
    if has_project && let Some(file) = scan.project.as_ref().map(|file| &file.path) {
        for backup in opencode_config::list_backups(file) {
            backups.push((ConfigScope::Project, backup));
        }
    }
    ui.label(
        RichText::new("Backups")
            .font(theme::font_medium(theme::TEXT_UI_LABEL))
            .color(p.fg),
    );
    if backups.is_empty() {
        muted_wrapped(
            ui,
            p,
            "No backups yet. RustChamber writes a timestamped .rchamber-backup-*.bak copy beside the config file before every edit.",
        );
        return;
    }
    for (scope, backup) in backups.iter().take(8) {
        let scope = *scope;
        let name = backup
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            status_pill(ui, scope.label(), p.fg_muted, p.tag_bg, Some(Icon::Circle));
            ui.add(
                egui::Label::new(
                    RichText::new(&name)
                        .font(theme::font_mono(theme::TEXT_TAG))
                        .color(p.fg_muted),
                )
                .truncate(),
            );
            if widgets::ghost_button(ui, "Restore…", Some(Icon::Restart), p).clicked() {
                state.consent = Some(ConsentState {
                    kind: ConsentKind::Restore {
                        backup: name.clone(),
                    },
                    scope,
                });
            }
        });
    }
    if backups.len() > 8 {
        muted_wrapped(ui, p, "Showing the 8 most recent backups per config file.");
    }
}

fn catalog_section(
    ui: &mut Ui,
    app: &mut RustChamber,
    state: &mut IntegrationsUi,
    p: &Palette,
    local: bool,
    project_dir: Option<&str>,
) {
    let catalog = integrations::catalog();
    let header = ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        icons::icon(ui, Icon::Link, 16.0, p.fg_muted);
        ui.label(
            RichText::new("Remote MCP catalog")
                .font(theme::font_semibold(theme::TEXT_UI_HEADER))
                .color(p.fg),
        );
    });
    header
        .response
        .on_hover_text("Bundled catalog — no network refresh");
    muted_wrapped(
        ui,
        p,
        &format!(
            "{} curated public remote servers · snapshot {} · bundled, never fetched over the network. Endpoints belong to their providers; open Docs before connecting.",
            catalog.entries.len(),
            if catalog.snapshot.is_empty() {
                "bundled"
            } else {
                &catalog.snapshot
            }
        ),
    );
    ui.add_space(10.0);
    let search_id = Id::unique("settings.integrations.search");
    widgets::search_field(ui, &mut state.query, "Search integrations…", p, search_id);
    ui.add_space(8.0);
    let categories = integrations::categories(&catalog.entries);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
        if widgets::chip(ui, "All", None, state.category.is_none(), p).clicked() {
            state.category = None;
        }
        for category in &categories {
            let selected = state.category.as_deref() == Some(category.as_str());
            if widgets::chip(ui, category, None, selected, p).clicked() {
                state.category = if selected {
                    None
                } else {
                    Some(category.clone())
                };
            }
        }
    });
    ui.add_space(12.0);

    let filtered =
        integrations::filter_entries(&catalog.entries, &state.query, state.category.as_deref());
    if filtered.is_empty() {
        egui::Frame::new()
            .fill(p.card)
            .stroke(Stroke::new(theme::HAIRLINE, p.border))
            .corner_radius(CornerRadius::same(theme::radius::LG))
            .inner_margin(Margin::same(20))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
                ui.label(
                    RichText::new("No integrations match these filters")
                        .font(theme::font_semibold(theme::TEXT_UI_LABEL))
                        .color(p.fg),
                );
                muted_wrapped(
                    ui,
                    p,
                    &format!(
                        "Nothing in the bundled catalog matches \"{}\". Try a different name, tag or category.",
                        state.query.trim()
                    ),
                );
                if widgets::ghost_button(ui, "Clear filters", Some(Icon::Close), p).clicked() {
                    state.query.clear();
                    state.category = None;
                }
            });
        return;
    }

    let scan = state.scan.clone().unwrap_or_default();
    for entry in filtered {
        entry_card(ui, app, state, p, entry, local, project_dir, &scan);
        ui.add_space(10.0);
    }
    other_servers(ui, p, &catalog.entries, &scan, local);
}

fn auth_pill(ui: &mut Ui, auth: IntegrationAuth, p: &Palette) {
    match auth {
        IntegrationAuth::Oauth => widgets::pill(
            ui,
            auth.label(),
            p.info_text,
            p.info_soft,
            Some(Icon::Shield),
        ),
        IntegrationAuth::Token => widgets::pill(
            ui,
            auth.label(),
            p.warning_text,
            p.warning_soft,
            Some(Icon::ShieldUser),
        ),
        IntegrationAuth::None => {
            widgets::pill(ui, auth.label(), p.fg_muted, p.tag_bg, Some(Icon::Circle))
        }
    };
}

fn entry_card(
    ui: &mut Ui,
    app: &mut RustChamber,
    state: &mut IntegrationsUi,
    p: &Palette,
    entry: &Integration,
    local: bool,
    project_dir: Option<&str>,
    scan: &LocalScan,
) {
    let installed_global = scan
        .global
        .as_ref()
        .is_some_and(|file| file.has_mcp(&entry.id));
    let installed_project = scan
        .project
        .as_ref()
        .is_some_and(|file| file.has_mcp(&entry.id));
    let active_on_server = app.model.mcp.iter().any(|server| server.name == entry.id);
    let mut open_docs = false;

    card_frame(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            icons::icon(ui, Icon::Link, 16.0, p.fg_muted);
            ui.label(
                RichText::new(&entry.name)
                    .font(theme::font_semibold(15.0))
                    .color(p.fg),
            );
            auth_pill(ui, entry.auth, p);
            ui.label(
                RichText::new(&entry.category)
                    .font(theme::font(theme::TEXT_META))
                    .color(p.fg_faint),
            );
            if installed_global {
                widgets::pill(
                    ui,
                    "In global config",
                    p.primary_text,
                    p.accent_soft,
                    Some(Icon::Check),
                );
            }
            if installed_project {
                widgets::pill(
                    ui,
                    "In this project",
                    p.primary_text,
                    p.accent_soft,
                    Some(Icon::Check),
                );
            }
            if active_on_server {
                widgets::pill(
                    ui,
                    "Active on server",
                    p.success_text,
                    p.success_soft,
                    Some(Icon::CircleCheck),
                );
            }
        });
        muted_wrapped(ui, p, &entry.description);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            ui.add(
                egui::Label::new(
                    RichText::new(&entry.url)
                        .font(theme::font_mono(theme::TEXT_TAG))
                        .color(p.fg_muted),
                )
                .truncate(),
            );
            if widgets::link_button(ui, "Docs", Some(Icon::ArrowUpRight), p).clicked() {
                open_docs = true;
            }
        });
        if !entry.tags.is_empty() {
            ui.label(
                RichText::new(entry.tags.join(" · "))
                    .font(theme::font(theme::TEXT_TAG))
                    .color(p.fg_faint),
            );
        }
        match entry.auth {
            IntegrationAuth::Token => {
                let env = entry.token_env.as_deref().unwrap_or("TOKEN");
                muted_wrapped(
                    ui,
                    p,
                    &format!(
                        "Token auth: the config stores only {{env:{env}}}. No token value is saved by RustChamber."
                    ),
                );
            }
            IntegrationAuth::Oauth => {
                muted_wrapped(
                    ui,
                    p,
                    "OAuth sign-in is handled by OpenCode's own login flow after the server entry is saved.",
                );
            }
            IntegrationAuth::None => {}
        }
        ui.add_space(4.0);
        if !local {
            muted_wrapped(
                ui,
                p,
                "Installing and removing is available only when the managed local server is active.",
            );
            return;
        }
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let label = if installed_global {
                "Install / replace…"
            } else {
                "Install…"
            };
            if widgets::primary_button(ui, label, Some(Icon::Download), p).clicked() {
                state.consent = Some(ConsentState {
                    kind: ConsentKind::Install {
                        entry_id: entry.id.clone(),
                    },
                    scope: ConfigScope::Global,
                });
            }
            if installed_global
                && widgets::ghost_button(ui, "Remove from global", Some(Icon::Trash), p).clicked()
            {
                state.consent = Some(ConsentState {
                    kind: ConsentKind::Uninstall { id: entry.id.clone() },
                    scope: ConfigScope::Global,
                });
            }
            if installed_project
                && widgets::ghost_button(ui, "Remove from project", Some(Icon::Trash), p).clicked()
            {
                state.consent = Some(ConsentState {
                    kind: ConsentKind::Uninstall { id: entry.id.clone() },
                    scope: ConfigScope::Project,
                });
            }
            if installed_project && project_dir.is_none() {
                muted_wrapped(ui, p, "Project config detected without an active project folder.");
            }
        });
    });
    if open_docs {
        ui.ctx()
            .open_url(egui::OpenUrl::new_tab(entry.docs.clone()));
    }
}

fn other_servers(ui: &mut Ui, p: &Palette, entries: &[Integration], scan: &LocalScan, local: bool) {
    let known: std::collections::HashSet<&str> =
        entries.iter().map(|entry| entry.id.as_str()).collect();
    let mut others: Vec<(ConfigScope, McpSummary)> = Vec::new();
    if local {
        if let Some(file) = &scan.global {
            for mcp in &file.mcp {
                if !known.contains(mcp.id.as_str()) {
                    others.push((ConfigScope::Global, mcp.clone()));
                }
            }
        }
        if let Some(file) = &scan.project {
            for mcp in &file.mcp {
                if !known.contains(mcp.id.as_str()) {
                    others.push((ConfigScope::Project, mcp.clone()));
                }
            }
        }
    }
    if others.is_empty() {
        return;
    }
    ui.add_space(6.0);
    ui.label(
        RichText::new("Other MCP servers in your config")
            .font(theme::font_semibold(theme::TEXT_UI_LABEL))
            .color(p.fg),
    );
    muted_wrapped(
        ui,
        p,
        "These entries are not in the bundled catalog. They are shown read-only; edit the config file or remove them with your own tooling.",
    );
    card_frame(p).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
        for (scope, mcp) in others.iter().take(12) {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                status_pill(ui, scope.label(), p.fg_muted, p.tag_bg, Some(Icon::Circle));
                ui.label(
                    RichText::new(&mcp.id)
                        .font(theme::font_mono(theme::TEXT_META))
                        .color(p.fg),
                );
                status_pill(ui, mcp.kind_label(), p.fg_muted, p.tag_bg, None);
                status_pill(
                    ui,
                    if mcp.enabled { "Enabled" } else { "Disabled" },
                    if mcp.enabled {
                        p.success_text
                    } else {
                        p.fg_muted
                    },
                    if mcp.enabled {
                        p.success_soft
                    } else {
                        p.tag_bg
                    },
                    Some(if mcp.enabled {
                        Icon::Check
                    } else {
                        Icon::Close
                    }),
                );
                if let Some(url) = &mcp.url {
                    ui.add(
                        egui::Label::new(
                            RichText::new(url)
                                .font(theme::font_mono(theme::TEXT_TAG))
                                .color(p.fg_faint),
                        )
                        .truncate(),
                    );
                }
            });
        }
    });
}

fn source_note(ui: &mut Ui, p: &Palette) {
    let catalog = integrations::catalog();
    ui.add(
        egui::Label::new(
            RichText::new(format!(
                "Catalog source: {} Licence: {}",
                catalog.source, catalog.license_note
            ))
            .font(theme::font(theme::TEXT_TAG))
            .color(p.fg_faint),
        )
        .wrap(),
    );
}

fn canonical_dir(dir: &str) -> String {
    std::fs::canonicalize(dir)
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|_| dir.trim().to_string())
}

/// Visible reason why a write into a project config is blocked, if any.
fn project_block_reason(app: &RustChamber, project_dir: &str) -> Option<String> {
    let key = canonical_dir(project_dir);
    match &app.model.project_trust.active {
        Some(active) if active.directory == key => {
            if let Some(error) = &active.parse_error {
                return Some(format!(
                    "This project's OpenCode config cannot be parsed ({error}). Fix it before writing to it."
                ));
            }
            active.status.write_block_reason()
        }
        _ => Some(
            "This project's OpenCode config trust status is not available yet. Refresh and try again."
                .into(),
        ),
    }
}

fn consent_modal(
    ctx: &egui::Context,
    app: &mut RustChamber,
    state: &mut IntegrationsUi,
    p: &Palette,
    local: bool,
    project_dir: Option<&str>,
) {
    let Some(consent) = state.consent.clone() else {
        return;
    };
    let catalog = integrations::catalog();
    let project_path = project_dir.map(PathBuf::from);
    // Resolve title, key, preview, and hints for the selected operation.
    let (title, action_label, key, entry, plan, target) = match &consent.kind {
        ConsentKind::Install { entry_id } => {
            let Some(entry) = catalog.entries.iter().find(|entry| &entry.id == entry_id) else {
                state.consent = None;
                return;
            };
            let plan =
                opencode_config::preview_install(consent.scope, project_path.as_deref(), entry)
                    .map_err(|error| error.to_string());
            let target = opencode_config::target_path(consent.scope, project_path.as_deref())
                .map_err(|error| error.to_string());
            (
                format!("Install {}?", entry.name),
                "Install".to_string(),
                format!("mcp.{}", entry.id),
                Some(entry),
                Some(plan),
                target,
            )
        }
        ConsentKind::Uninstall { id } => {
            let entry = catalog.entries.iter().find(|entry| &entry.id == id);
            let label = entry
                .map(|entry| entry.name.clone())
                .unwrap_or_else(|| id.clone());
            let plan =
                opencode_config::preview_uninstall(consent.scope, project_path.as_deref(), id)
                    .map_err(|error| error.to_string());
            let target = opencode_config::target_path(consent.scope, project_path.as_deref())
                .map_err(|error| error.to_string());
            (
                format!("Remove {label} from OpenCode?"),
                format!("Remove mcp.{id}"),
                format!("mcp.{id}"),
                entry,
                Some(plan),
                target,
            )
        }
        ConsentKind::Restore { backup } => {
            let target = opencode_config::target_path(consent.scope, project_path.as_deref())
                .map_err(|error| error.to_string());
            (
                "Restore OpenCode config backup?".to_string(),
                "Restore backup".to_string(),
                backup.clone(),
                None,
                None,
                target,
            )
        }
    };

    let mut block_reason: Option<String> = None;
    if !local {
        block_reason = Some(
            "Integrations are read-only while connected to a remote or SSH server. RustChamber only writes the local OpenCode config."
                .into(),
        );
    } else if consent.scope == ConfigScope::Project {
        match project_dir {
            None => {
                block_reason = Some(
                    "No local project is open, so the project config cannot be written.".into(),
                );
            }
            Some(dir) => block_reason = project_block_reason(app, dir),
        }
    }

    let can_use_project = local && project_dir.is_some();
    let id = Id::unique("integrations/consent");
    let focus_key = id.with("focus-initialized");
    let first_frame = ctx.data(|data| data.get_temp::<bool>(focus_key).is_none());
    let mut close = false;
    let mut confirm = false;
    let mut change_scope: Option<ConfigScope> = None;
    let mut open_trust_review = false;
    let mut initial_focus_set = false;

    let outcome = overlay::Modal::new(id, &title)
        .width(CONSENT_WIDTH)
        .backdrop(false)
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
            match &consent.kind {
                ConsentKind::Install { .. } => {
                    muted_wrapped(
                        ui,
                        p,
                        "RustChamber will add one remote MCP server entry to the OpenCode config below. Review the exact file, key and diff before confirming.",
                    );
                }
                ConsentKind::Uninstall { .. } => {
                    muted_wrapped(
                        ui,
                        p,
                        "RustChamber will remove exactly the key listed below. The removed content is redacted in this preview, and a backup of the current file is written first.",
                    );
                }
                ConsentKind::Restore { .. } => {
                    muted_wrapped(
                        ui,
                        p,
                        "RustChamber will replace the config file with the exact bytes of this backup. The current file is backed up first, so the restore can be undone.",
                    );
                }
            }

            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.label(
                    RichText::new("Target")
                        .font(theme::font_medium(theme::TEXT_UI_LABEL))
                        .color(p.fg),
                );
                if widgets::chip(
                    ui,
                    "Global config",
                    None,
                    consent.scope == ConfigScope::Global,
                    p,
                )
                .clicked()
                {
                    change_scope = Some(ConfigScope::Global);
                }
                let project_chip = ui
                    .add_enabled_ui(can_use_project, |ui| {
                        widgets::chip(
                            ui,
                            "This project",
                            None,
                            consent.scope == ConfigScope::Project,
                            p,
                        )
                    })
                    .inner;
                if project_chip.clicked() {
                    change_scope = Some(ConfigScope::Project);
                }
                if !can_use_project {
                    ui.label(
                        RichText::new("Project config needs an open local project")
                            .font(theme::font(theme::TEXT_META))
                            .color(p.fg_faint),
                    );
                }
            });

            let target_text = match &target {
                Ok(path) => path.to_string_lossy().into_owned(),
                Err(error) => format!("Unavailable: {error}"),
            };
            summary_row(ui, p, "File", &target_text);
            summary_row(ui, p, "Key", &key);
            if let Some(entry) = entry {
                summary_row(ui, p, "Server URL", &entry.url);
                summary_row(
                    ui,
                    p,
                    "Auth",
                    &format!("{} · {}", entry.auth.label(), entry.auth.key()),
                );
            }

            if let Some(reason) = &block_reason {
                warning_box(ui, p, true, reason);
                if consent.scope == ConfigScope::Project
                    && can_use_project
                    && widgets::secondary_button(
                        ui,
                        "Review project config trust",
                        Some(Icon::Shield),
                        p,
                    )
                    .clicked()
                {
                    open_trust_review = true;
                }
            }

            if let Some(plan) = &plan {
                match plan {
                    Ok(plan) => {
                        if let Some(notice) = &plan.normalized_notice {
                            warning_box(ui, p, false, notice);
                        }
                        if plan.existed_before {
                            muted_wrapped(
                                ui,
                                p,
                                "A timestamped backup (.rchamber-backup-*.bak) is created beside the file before it is rewritten atomically.",
                            );
                        } else {
                            muted_wrapped(
                                ui,
                                p,
                                "The config file does not exist yet, so it will be created with only this entry. No backup is needed.",
                            );
                        }
                        ui.label(
                            RichText::new(format!(
                                "Diff — {} · key {}",
                                plan.operation.label(),
                                plan.key
                            ))
                            .font(theme::font_medium(theme::TEXT_UI_LABEL))
                            .color(p.fg),
                        );
                        diff_view(ui, p, plan);
                        if plan.operation == opencode_config::EditOperation::Uninstall {
                            muted_wrapped(
                                ui,
                                p,
                                &format!(
                                    "Removing keys: {}. Sensitive values in the preview are masked.",
                                    plan.keys.join(", ")
                                ),
                            );
                        }
                    }
                    Err(error) => {
                        warning_box(ui, p, true, &format!("Cannot prepare this change: {error}"));
                    }
                }
            }
            if let ConsentKind::Restore { backup } = &consent.kind {
                muted_wrapped(
                    ui,
                    p,
                    &format!("Backup file: {backup}. The current file is backed up before it is replaced."),
                );
            }

            if let Some(entry) = entry {
                let hint = entry.post_install_hint();
                if consent.kind_is_install() {
                    info_box(ui, p, &hint);
                }
            }

            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                let confirm_enabled = block_reason.is_none() && plan.as_ref().is_none_or(|plan| plan.is_ok());
                let destructive = matches!(consent.kind, ConsentKind::Uninstall { .. });
                let response = if destructive {
                    ui.add_enabled_ui(confirm_enabled, |ui| {
                        widgets::destructive_button(ui, &action_label, Some(Icon::Trash), p)
                    })
                    .inner
                } else {
                    ui.add_enabled_ui(confirm_enabled, |ui| {
                        widgets::primary_button(ui, &action_label, Some(Icon::ShieldCheck), p)
                    })
                    .inner
                };
                if response.clicked() && confirm_enabled {
                    confirm = true;
                }
                let cancel = widgets::ghost_button(ui, "Cancel", None, p);
                if first_frame && !initial_focus_set {
                    cancel.request_focus();
                    initial_focus_set = true;
                }
                if cancel.clicked() {
                    close = true;
                }
            });
        });

    if outcome.result.is_open() {
        ctx.data_mut(|data| data.insert_temp(focus_key, true));
    } else {
        ctx.data_mut(|data| data.remove_temp::<bool>(focus_key));
    }

    if let Some(scope) = change_scope {
        state.consent = Some(ConsentState {
            kind: consent.kind.clone(),
            scope,
        });
        return;
    }
    if open_trust_review {
        state.trust_review = true;
        return;
    }
    if close || outcome.result.cancel_reason().is_some() {
        state.consent = None;
        overlay::restore_focus(ctx, id);
        ctx.data_mut(|data| data.remove_temp::<bool>(focus_key));
        return;
    }
    if confirm {
        let request_id = state.request_id();
        match &consent.kind {
            ConsentKind::Install { entry_id } => {
                app.backend.send(Action::InstallMcpServer {
                    request_id,
                    scope: consent.scope,
                    entry_id: entry_id.clone(),
                });
            }
            ConsentKind::Uninstall { id } => {
                app.backend.send(Action::UninstallMcpServer {
                    request_id,
                    scope: consent.scope,
                    id: id.clone(),
                });
            }
            ConsentKind::Restore { backup } => {
                app.backend.send(Action::RestoreMcpConfigBackup {
                    request_id,
                    scope: consent.scope,
                    backup: backup.clone(),
                });
            }
        }
        state.consent = None;
        overlay::restore_focus(ctx, id);
        ctx.data_mut(|data| data.remove_temp::<bool>(focus_key));
    }
}

trait ConsentKindExt {
    fn kind_is_install(&self) -> bool;
}

impl ConsentKindExt for ConsentState {
    fn kind_is_install(&self) -> bool {
        matches!(self.kind, ConsentKind::Install { .. })
    }
}

fn summary_row(ui: &mut Ui, p: &Palette, label: &str, value: &str) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.add_sized(
            [96.0, 18.0],
            egui::Label::new(
                RichText::new(label)
                    .font(theme::font_medium(theme::TEXT_META))
                    .color(p.fg_muted),
            ),
        );
        ui.add(
            egui::Label::new(
                RichText::new(value)
                    .font(theme::font_mono(theme::TEXT_META))
                    .color(p.fg),
            )
            .wrap(),
        );
    });
}

fn warning_box(ui: &mut Ui, p: &Palette, error: bool, text: &str) {
    let (fg, bg, border, icon) = if error {
        (p.error_text, p.error_soft, p.error_border, Icon::Warning)
    } else {
        (p.warning_text, p.warning_soft, p.warning_border, Icon::Info)
    };
    egui::Frame::new()
        .fill(bg)
        .stroke(Stroke::new(theme::HAIRLINE, border))
        .corner_radius(CornerRadius::same(theme::radius::MD))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                icons::icon(ui, icon, 14.0, fg);
                ui.add(
                    egui::Label::new(
                        RichText::new(text)
                            .font(theme::font(theme::TEXT_META))
                            .color(fg),
                    )
                    .wrap(),
                );
            });
        });
}

fn info_box(ui: &mut Ui, p: &Palette, text: &str) {
    egui::Frame::new()
        .fill(p.info_soft)
        .stroke(Stroke::new(theme::HAIRLINE, p.info_border))
        .corner_radius(CornerRadius::same(theme::radius::MD))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                icons::icon(ui, Icon::Info, 14.0, p.info_text);
                ui.add(
                    egui::Label::new(
                        RichText::new(text)
                            .font(theme::font(theme::TEXT_META))
                            .color(p.info_text),
                    )
                    .wrap(),
                );
            });
        });
}

fn diff_view(ui: &mut Ui, p: &Palette, plan: &ConfigEditPlan) {
    egui::Frame::new()
        .fill(p.code_bg)
        .stroke(Stroke::new(theme::HAIRLINE, p.border_soft))
        .corner_radius(CornerRadius::same(theme::radius::MD))
        .inner_margin(Margin::same(8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ScrollArea::both()
                .id_salt("integrations.consent.diff")
                .max_height(DIFF_MAX_HEIGHT)
                .show(ui, |ui| {
                    for line in &plan.diff {
                        let (fg, bg) = match line.kind {
                            DiffKind::Same => (p.fg_muted, Color32::TRANSPARENT),
                            DiffKind::Added => (p.diff_added, p.diff_added_bg),
                            DiffKind::Removed => (p.diff_removed, p.diff_removed_bg),
                        };
                        let text = format!("{} {}", line.marker(), line.text);
                        if bg.a() > 0 {
                            let font = theme::font_mono(theme::TEXT_CODE);
                            let galley = ui.painter().layout_no_wrap(text, font, fg);
                            let (rect, _) = ui.allocate_exact_size(
                                Vec2::new(
                                    galley.size().x.max(ui.available_width()),
                                    galley.size().y,
                                ),
                                egui::Sense::hover(),
                            );
                            ui.painter().rect_filled(rect, 0.0, bg);
                            ui.painter().galley(rect.min, galley, fg);
                        } else {
                            ui.label(
                                RichText::new(text)
                                    .font(theme::font_mono(theme::TEXT_CODE))
                                    .color(fg),
                            );
                        }
                    }
                });
        });
}

enum TrustChoice {
    Open,
    Trust(bool),
    Dismiss,
}

/// Render the project config trust modal. When `prompt` is true it is the
/// app-level re-prompt (dismissible for the session); otherwise it is the
/// explicit review opened from the Integrations consent sheet / status card.
fn render_trust_modal(
    ctx: &egui::Context,
    active: &ActiveProjectConfigTrust,
    p: &Palette,
    prompt: bool,
) -> TrustChoice {
    let id = if prompt {
        Id::unique("integrations/project-trust-prompt")
    } else {
        Id::unique("integrations/project-trust-review")
    };
    let focus_key = id.with("focus-initialized");
    let first_frame = ctx.data(|data| data.get_temp::<bool>(focus_key).is_none());
    let title = if prompt {
        "This project's OpenCode config needs review"
    } else {
        "Project OpenCode config trust"
    };
    let mut choice: Option<TrustChoice> = None;
    let mut focus_set = false;
    let fingerprint = active.status.fingerprint();
    let can_decide = active.parse_error.is_none();

    let outcome = overlay::Modal::new(id, title)
        .width(TRUST_WIDTH)
        .backdrop(false)
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
            let lead = match &active.status {
                ProjectConfigStatus::Untrusted(_) => {
                    "This repository's OpenCode config declares MCP servers or plugins that would run with the agent in this project. Review what it adds before deciding.".to_string()
                }
                ProjectConfigStatus::Changed { previous, previous_hash, .. } => format!(
                    "This repository's OpenCode config changed since you {} it (previous fingerprint {}). Review the new snapshot before deciding again.",
                    match previous {
                        rchamber_trust::TrustDecision::Trusted => "trusted",
                        rchamber_trust::TrustDecision::Blocked => "blocked",
                    },
                    short_hash(previous_hash)
                ),
                ProjectConfigStatus::Trusted(_) => {
                    "This project config matches a snapshot you trusted. Revoke the decision in Settings → Trust to remove it.".to_string()
                }
                ProjectConfigStatus::Blocked(_) => {
                    "This project config matches a snapshot you blocked. Installs into the project config stay blocked until you trust it.".to_string()
                }
            };
            muted_wrapped(ui, p, &lead);

            summary_row(ui, p, "Project", &active.directory);
            summary_row(ui, p, "File", &active.path);
            summary_row(
                ui,
                p,
                "Status",
                &format!(
                    "{} · fingerprint {}",
                    active.status.label(),
                    short_hash(&fingerprint.hash)
                ),
            );
            if let Some(error) = &active.parse_error {
                warning_box(
                    ui,
                    p,
                    true,
                    &format!("The config cannot be parsed, so it cannot be trusted yet: {error}"),
                );
            }
            vector_list(ui, p, "MCP servers", &fingerprint.mcp_servers);
            vector_list(ui, p, "Plugins", &fingerprint.plugins);
            if !fingerprint.has_vectors() && active.parse_error.is_none() {
                muted_wrapped(
                    ui,
                    p,
                    "This config currently adds no MCP servers or plugins. Trusting records this exact file fingerprint so installing into the project config is allowed; any later change asks again.",
                );
            }
            let mut warning = "Trusting lets OpenCode load these entries in this project and lets RustChamber write to this config file. Any change to the file changes its fingerprint and asks again.".to_string();
            if !prompt {
                warning.push_str(" Writing is never automatic: every install still shows a consent sheet.");
            }
            info_box(ui, p, &warning);

            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                if can_decide {
                    let trust = ui.add_enabled_ui(true, |ui| {
                        widgets::primary_button(ui, "Trust this config", Some(Icon::ShieldCheck), p)
                    }).inner;
                    if trust.clicked() {
                        choice = Some(TrustChoice::Trust(true));
                    }
                    if widgets::secondary_button(ui, "Keep blocked", Some(Icon::Shield), p).clicked() {
                        choice = Some(TrustChoice::Trust(false));
                    }
                }
                let close_label = if prompt { "Not now" } else { "Cancel" };
                let close = widgets::ghost_button(ui, close_label, None, p);
                if first_frame && !focus_set {
                    close.request_focus();
                    focus_set = true;
                }
                if close.clicked() {
                    choice = Some(TrustChoice::Dismiss);
                }
            });
        });

    if outcome.result.cancel_reason().is_some() {
        overlay::restore_focus(ctx, id);
        ctx.data_mut(|data| data.remove_temp::<bool>(focus_key));
        return TrustChoice::Dismiss;
    }
    if let Some(choice) = choice {
        overlay::restore_focus(ctx, id);
        ctx.data_mut(|data| data.remove_temp::<bool>(focus_key));
        return choice;
    }
    ctx.data_mut(|data| data.insert_temp(focus_key, true));
    TrustChoice::Open
}

fn vector_list(ui: &mut Ui, p: &Palette, label: &str, items: &[String]) {
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.label(
            RichText::new(format!("{label}:"))
                .font(theme::font_medium(theme::TEXT_META))
                .color(p.fg_muted),
        );
        if items.is_empty() {
            ui.label(
                RichText::new("none")
                    .font(theme::font(theme::TEXT_META))
                    .color(p.fg_faint),
            );
        } else {
            for item in items {
                widgets::pill(ui, item, p.fg, p.tag_bg, None);
            }
        }
    });
}

fn trust_modal(
    ctx: &egui::Context,
    app: &mut RustChamber,
    state: &mut IntegrationsUi,
    p: &Palette,
    prompt: bool,
) {
    let Some(active) = app.model.project_trust.active.clone() else {
        state.trust_review = false;
        return;
    };
    match render_trust_modal(ctx, &active, p, prompt) {
        TrustChoice::Trust(trusted) => {
            let request_id = state.request_id();
            app.backend.send(Action::SetProjectConfigTrust {
                directory: active.directory.clone(),
                trusted,
                request_id,
            });
            state.trust_review = false;
        }
        TrustChoice::Dismiss => {
            state.trust_review = false;
        }
        TrustChoice::Open => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rchamber_trust::{ProjectConfigFingerprint, ProjectConfigStatus, TrustDecision};

    fn status(hash: &str, decision: Option<TrustDecision>) -> ProjectConfigStatus {
        let fp = ProjectConfigFingerprint {
            path: "/work/repo/.opencode/opencode.json".into(),
            hash: hash.into(),
            mcp_servers: vec!["github".into()],
            plugins: Vec::new(),
        };
        match decision {
            None => ProjectConfigStatus::Untrusted(fp),
            Some(TrustDecision::Trusted) => ProjectConfigStatus::Trusted(fp),
            Some(TrustDecision::Blocked) => ProjectConfigStatus::Blocked(fp),
        }
    }

    #[test]
    fn catalog_entries_are_searchable_with_category_chips() {
        let entries = &integrations::catalog().entries;
        let filtered = integrations::filter_entries(entries, "linear", Some("Project management"));
        assert!(filtered.iter().any(|entry| entry.id == "linear"));
        let categories = integrations::categories(entries);
        assert!(categories.len() >= 8);
    }

    #[test]
    fn trust_status_prompt_and_write_gate_copy_is_honest() {
        let untrusted = status("abc", None);
        assert!(untrusted.needs_prompt());
        let trusted = status("abc", Some(TrustDecision::Trusted));
        assert!(trusted.allows_write());
        assert!(!trusted.needs_prompt());
        let blocked = status("abc", Some(TrustDecision::Blocked));
        assert!(!blocked.allows_write());
        assert!(!blocked.needs_prompt());
        assert!(!status("abc", None).allows_write());
    }

    #[test]
    fn request_ids_are_unique_and_nonzero() {
        let mut state = IntegrationsUi::default();
        let first = state.request_id();
        let second = state.request_id();
        assert!(first >= 1);
        assert!(second > first);
    }
}

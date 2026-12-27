//! Settings › Import & Export.
//!
//! Scanning and parsing run on a worker thread; the page polls the result each
//! frame. Planning is a pure merge over the current state, and applying writes
//! atomically through [`crate::transfer::apply_plan`] on the UI thread before
//! reloading the appearance and tracked projects.

use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use eframe::egui::{self, Align, Id, Layout, RichText, Ui, Vec2};
use rchamber_app::ToastKind;

use crate::app::RustChamber;
use crate::icons::Icon;
use crate::settings::page_header;
use crate::theme::{self, Palette};
use crate::transfer::{
    self, ApplyOutcome, CurrentState, ExportOptions, ExportOutcome, ImportOptions, ImportPlan,
    LoadedSource, SourceKind,
};
use crate::widgets::{self, ButtonSize, ButtonVariant};

const STATE_ID: &str = "settings.transfer.state";

#[derive(Clone)]
struct SharedState(Arc<Mutex<UiState>>);

impl Default for SharedState {
    fn default() -> Self {
        Self(Arc::new(Mutex::new(UiState::default())))
    }
}

enum LoadMessage {
    Done(Result<LoadedSource, String>),
}

/// Fingerprint of the target state a cached plan was computed from. The plan
/// carries a merged snapshot of settings/workspace/connections, so the cache is
/// only valid while the live target state matches this key.
#[derive(Clone)]
struct PlanCache {
    options: ImportOptions,
    fingerprint: u64,
    existing_snippets: HashSet<String>,
}

#[derive(Default)]
struct UiState {
    options: ImportOptions,
    loading: bool,
    receiver: Option<Receiver<LoadMessage>>,
    pending_path: Option<PathBuf>,
    source: Option<LoadedSource>,
    plan: Option<ImportPlan>,
    plan_cache: Option<PlanCache>,
    load_error: Option<String>,
    apply_error: Option<String>,
    outcome: Option<ApplyOutcome>,
    export_options: ExportOptions,
    export_error: Option<String>,
    export_outcome: Option<ExportOutcome>,
    discovered: Vec<transfer::DiscoveredSource>,
    discovery_started: bool,
}

fn shared_state(ui: &Ui) -> SharedState {
    let ctx = ui.ctx();
    let id = Id::unique(STATE_ID);
    if let Some(existing) = ctx.data(|data| data.get_temp::<SharedState>(id)) {
        return existing;
    }
    let fresh = SharedState::default();
    ctx.data_mut(|data| data.insert_temp(id, fresh.clone()));
    fresh
}

fn start_discovery(ctx: &egui::Context, shared: &SharedState, state: &mut UiState) {
    if state.discovery_started {
        return;
    }
    state.discovery_started = true;
    let shared = shared.clone();
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let found = transfer::discover_sources();
        {
            let mut guard = shared.0.lock().unwrap_or_else(|error| error.into_inner());
            guard.discovered = found;
        }
        ctx.request_repaint();
    });
}

fn start_load(ctx: &egui::Context, state: &mut UiState, path: PathBuf) {
    let (sender, receiver) = mpsc::channel();
    state.receiver = Some(receiver);
    state.loading = true;
    state.pending_path = Some(path.clone());
    state.source = None;
    state.plan = None;
    state.plan_cache = None;
    state.load_error = None;
    state.apply_error = None;
    let ctx = ctx.clone();
    std::thread::spawn(move || {
        let result = transfer::load_source(&path);
        let _ = sender.send(LoadMessage::Done(result));
        ctx.request_repaint();
    });
}

fn poll_load(ctx: &egui::Context, state: &mut UiState) {
    let Some(receiver) = state.receiver.as_ref() else {
        state.loading = false;
        return;
    };
    let message = match receiver.try_recv() {
        Ok(message) => Some(Ok(message)),
        Err(TryRecvError::Empty) => {
            ctx.request_repaint_after(Duration::from_millis(80));
            return;
        }
        Err(TryRecvError::Disconnected) => Some(Err(
            "The import scan stopped unexpectedly. Try again.".to_string(),
        )),
    };
    state.receiver = None;
    state.loading = false;
    match message {
        Some(Ok(LoadMessage::Done(Ok(source)))) => {
            state.source = Some(source);
            state.plan = None;
            state.plan_cache = None;
            state.load_error = None;
            state.apply_error = None;
        }
        Some(Ok(LoadMessage::Done(Err(error)))) => {
            state.source = None;
            state.plan = None;
            state.plan_cache = None;
            state.load_error = Some(error);
        }
        Some(Err(error)) => {
            state.source = None;
            state.plan = None;
            state.plan_cache = None;
            state.load_error = Some(error);
        }
        None => {}
    }
}

fn current_state(app: &RustChamber, existing_snippets: HashSet<String>) -> CurrentState {
    CurrentState {
        settings: app.settings.clone(),
        workspace: app.model.workspace_store.clone(),
        connections: app.model.connections.clone(),
        drafts: app.model.drafts.clone(),
        existing_snippets,
    }
}

fn state_fingerprint(current: &CurrentState) -> u64 {
    let mut snippets: Vec<&String> = current.existing_snippets.iter().collect();
    snippets.sort();
    let snapshot = serde_json::json!({
        "settings": serde_json::to_value(&current.settings).unwrap_or(serde_json::Value::Null),
        "workspace": serde_json::to_value(&current.workspace).unwrap_or(serde_json::Value::Null),
        "connections": serde_json::to_value(&current.connections).unwrap_or(serde_json::Value::Null),
        "drafts": serde_json::to_value(&current.drafts).unwrap_or(serde_json::Value::Null),
        "existing_snippets": snippets,
    });
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    snapshot.to_string().hash(&mut hasher);
    hasher.finish()
}

fn plan_cache_is_current(
    cache: Option<&PlanCache>,
    options: &ImportOptions,
    current: &CurrentState,
) -> bool {
    cache.is_some_and(|cache| {
        cache.options == *options && cache.fingerprint == state_fingerprint(current)
    })
}

fn rebuild_plan(
    source: &LoadedSource,
    options: &ImportOptions,
    current: &CurrentState,
) -> (ImportPlan, PlanCache) {
    let plan = transfer::plan(source, current, options);
    let cache = PlanCache {
        options: options.clone(),
        fingerprint: state_fingerprint(current),
        existing_snippets: current.existing_snippets.clone(),
    };
    (plan, cache)
}

fn ensure_plan(state: &mut UiState, app: &RustChamber) {
    if state.source.is_none() {
        return;
    }
    // Reuse the cached snippet-name snapshot for the cheap freshness check so
    // no filesystem I/O runs on idle frames.
    let cached_snippets = state
        .plan_cache
        .as_ref()
        .map(|cache| cache.existing_snippets.clone())
        .unwrap_or_default();
    let candidate = current_state(app, cached_snippets);
    if state.plan.is_some()
        && plan_cache_is_current(state.plan_cache.as_ref(), &state.options, &candidate)
    {
        return;
    }
    let existing_snippets = transfer::default_targets()
        .map(|targets| transfer::existing_snippet_names(&targets.snippets_dir))
        .unwrap_or_default();
    let current = current_state(app, existing_snippets);
    let Some(source) = state.source.as_ref() else {
        return;
    };
    let (plan, cache) = rebuild_plan(source, &state.options, &current);
    state.plan = Some(plan);
    state.plan_cache = Some(cache);
}

pub fn show(ui: &mut Ui, app: &mut RustChamber, p: &Palette) {
    page_header(
        ui,
        p,
        "Import & Export",
        "Bring projects, themes, prompts and settings from another workspace, or export a portable bundle. Nothing is written until you preview and apply an import.",
    );

    let shared = shared_state(ui);
    let ctx = ui.ctx().clone();
    let mut state = shared.0.lock().unwrap_or_else(|error| error.into_inner());
    start_discovery(&ctx, &shared, &mut state);
    poll_load(&ctx, &mut state);

    render_import_section(ui, app, p, &mut state, &ctx);
    ui.add_space(theme::SPACE_6);
    render_export_section(ui, app, p, &mut state);
    if state.outcome.is_some() {
        ui.add_space(theme::SPACE_6);
        render_last_import(ui, p, &state.outcome);
    }
}

fn card(ui: &mut Ui, p: &Palette, add: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .fill(p.card)
        .stroke(egui::Stroke::new(theme::HAIRLINE, p.border))
        .corner_radius(theme::radius::XL)
        .inner_margin(egui::Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            add(ui);
        });
}

fn heading(ui: &mut Ui, p: &Palette, title: &str, description: &str) {
    ui.label(
        RichText::new(title)
            .font(theme::font_semibold(theme::TEXT_UI_HEADER))
            .color(p.fg),
    );
    if !description.is_empty() {
        ui.add_space(2.0);
        ui.add(
            egui::Label::new(
                RichText::new(description)
                    .font(theme::font(theme::TEXT_MICRO))
                    .color(p.fg_muted),
            )
            .wrap(),
        );
    }
}

fn muted(ui: &mut Ui, p: &Palette, text: &str) {
    ui.add(
        egui::Label::new(
            RichText::new(text)
                .font(theme::font(theme::TEXT_MICRO))
                .color(p.fg_muted),
        )
        .wrap(),
    );
}

fn error_box(ui: &mut Ui, p: &Palette, text: &str) {
    egui::Frame::new()
        .fill(p.error_soft)
        .stroke(egui::Stroke::new(theme::HAIRLINE, p.error_border))
        .corner_radius(theme::radius::MD)
        .inner_margin(egui::Margin::same(10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 8.0;
                ui.label(
                    RichText::new("!")
                        .font(theme::font_semibold(theme::TEXT_UI_LABEL))
                        .color(p.error_text),
                );
                ui.add(
                    egui::Label::new(
                        RichText::new(text)
                            .font(theme::font(theme::TEXT_META))
                            .color(p.error_text),
                    )
                    .wrap(),
                );
            });
        });
}

fn option_row(ui: &mut Ui, p: &Palette, label: &str, description: &str, value: &mut bool) -> bool {
    let width = ui.available_width();
    let text_width = (width - 44.0).max(80.0);
    let mut changed = false;
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 0.0;
        ui.allocate_ui_with_layout(
            Vec2::new(text_width, 0.0),
            Layout::top_down(Align::Min),
            |ui| {
                ui.set_width(text_width);
                ui.spacing_mut().item_spacing = Vec2::new(0.0, 2.0);
                ui.label(
                    RichText::new(label)
                        .font(theme::font(theme::TEXT_UI_LABEL))
                        .color(p.fg),
                );
                if !description.is_empty() {
                    ui.add(
                        egui::Label::new(
                            RichText::new(description)
                                .font(theme::font(theme::TEXT_MICRO))
                                .color(p.fg_muted),
                        )
                        .wrap(),
                    );
                }
            },
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if widgets::checkbox(ui, value, p).changed() {
                changed = true;
            }
        });
    });
    changed
}

fn render_import_section(
    ui: &mut Ui,
    app: &mut RustChamber,
    p: &Palette,
    state: &mut UiState,
    ctx: &egui::Context,
) {
    let mut chosen_folder: Option<PathBuf> = None;
    let mut apply_clicked = false;
    let mut clear_source = false;

    card(ui, p, |ui| {
        heading(
            ui,
            p,
            "Import from another workspace",
            "Sources: a RustChamber export bundle, an existing RustChamber config folder, an OpenCode config folder, or OpenChamber data (best effort). Scanning runs in the background and never modifies the source.",
        );
        ui.add_space(theme::SPACE_3);

        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = theme::SPACE_2;
            if widgets::button(
                ui,
                "Import from folder…",
                Some(Icon::FolderInput),
                ButtonVariant::Primary,
                ButtonSize::App,
                p,
            )
            .clicked()
                && let Some(folder) = rfd::FileDialog::new()
                    .set_title("Choose a workspace, export bundle, OpenCode or OpenChamber folder")
                    .pick_folder()
            {
                chosen_folder = Some(folder);
            }
            if state.loading {
                widgets::busy_label(ui, "Scanning folder…", p);
            }
        });

        if !state.loading && !state.discovered.is_empty() {
            ui.add_space(theme::SPACE_3);
            ui.label(
                RichText::new("Found on this computer")
                    .font(theme::font(theme::TEXT_MICRO))
                    .color(p.fg_faint),
            );
            ui.add_space(4.0);
            let discovered = state.discovered.clone();
            for found in discovered {
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = 6.0;
                    widgets::pill(ui, short_kind(found.kind), p.fg_muted, p.tag_bg, None);
                    widgets::truncated(
                        ui,
                        &found.path.display().to_string(),
                        theme::font(theme::TEXT_MICRO),
                        p.fg_muted,
                        260.0,
                    );
                    if widgets::ghost_button(ui, "Use", None, p).clicked() {
                        chosen_folder = Some(found.path.clone());
                    }
                });
                ui.add_space(2.0);
            }
        }

        if let Some(error) = &state.load_error {
            ui.add_space(theme::SPACE_3);
            error_box(ui, p, error);
        }

        if let Some(source) = &state.source {
            ui.add_space(theme::SPACE_3);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                widgets::pill(ui, source.kind.label(), p.primary_text, p.accent_soft, None);
                widgets::truncated(
                    ui,
                    &source.folder.display().to_string(),
                    theme::font(theme::TEXT_MICRO),
                    p.fg_muted,
                    300.0,
                );
                if source.kind != SourceKind::Unknown
                    && widgets::ghost_button(ui, "Clear", None, p).clicked()
                {
                    clear_source = true;
                }
            });
        }

        if state.source.is_some() {
            ui.add_space(theme::SPACE_4);
            ui.label(
                RichText::new("Options")
                    .font(theme::font_semibold(theme::TEXT_UI_LABEL))
                    .color(p.fg),
            );
            ui.add_space(theme::SPACE_2);
            option_row(
                ui,
                p,
                "Replace appearance with the source",
                "Applies the source theme, accent, fonts, density and localization as one group. Off keeps your current appearance.",
                &mut state.options.replace_appearance,
            );
            ui.add_space(theme::SPACE_2);
            option_row(
                ui,
                p,
                "Include drafts",
                "New-session drafts and unsent chat drafts. Off by default so imported text is never a surprise.",
                &mut state.options.include_drafts,
            );
            ui.add_space(theme::SPACE_2);
            option_row(
                ui,
                p,
                "Copy prompt snippets",
                "Copies markdown snippets into your OpenCode snippets folder. Existing files are never overwritten and opencode.json is never written.",
                &mut state.options.copy_snippets,
            );
            ui.add_space(theme::SPACE_2);
            option_row(
                ui,
                p,
                "Keep projects whose folder is missing",
                "Off skips projects whose local folder does not exist on this machine. Remote projects on imported connections are kept.",
                &mut state.options.keep_missing_paths,
            );
        }
    });

    if let Some(folder) = chosen_folder {
        start_load(ctx, state, folder);
        return;
    }
    if clear_source {
        state.source = None;
        state.plan = None;
        state.plan_cache = None;
        state.load_error = None;
        state.apply_error = None;
        return;
    }
    if state.loading || state.source.is_none() {
        return;
    }

    ensure_plan(state, app);

    ui.add_space(theme::SPACE_4);
    card(ui, p, |ui| {
        heading(
            ui,
            p,
            "Preview",
            "Additions and replacements are written only when you apply. Skips keep your local data untouched.",
        );
        ui.add_space(theme::SPACE_3);
        if let Some(plan) = state.plan.as_ref() {
            render_plan(ui, p, plan);
            if plan.has_changes() {
                ui.add_space(theme::SPACE_4);
                if widgets::button(
                    ui,
                    "Apply import",
                    Some(Icon::Check),
                    ButtonVariant::Primary,
                    ButtonSize::App,
                    p,
                )
                .clicked()
                {
                    apply_clicked = true;
                }
                ui.add_space(6.0);
                muted(
                    ui,
                    p,
                    "Your settings, workspace and connections are backed up first. Connections never include passwords and never connect automatically.",
                );
            } else {
                ui.add_space(theme::SPACE_3);
                muted(
                    ui,
                    p,
                    "Nothing new to import — your workspace already matches this source, or the only differences are switched off above.",
                );
            }
        } else {
            muted(ui, p, "Nothing can be imported from this folder.");
        }
        if let Some(error) = &state.apply_error {
            ui.add_space(theme::SPACE_3);
            error_box(ui, p, error);
        }
    });

    if apply_clicked {
        apply_current_plan(app, ctx, state);
    }
}

fn apply_current_plan(app: &mut RustChamber, ctx: &egui::Context, state: &mut UiState) {
    let Some(source) = state.source.clone() else {
        return;
    };
    let Some(targets) = transfer::default_targets() else {
        state.apply_error = Some("Could not locate your RustChamber config folder.".into());
        return;
    };
    // Never write the cached preview snapshot: the target state (settings,
    // projects, connections, drafts or snippets) may have changed since the
    // preview was built, including while Settings was closed. Re-plan against
    // the live state immediately before applying.
    let existing_snippets = transfer::existing_snippet_names(&targets.snippets_dir);
    let current = current_state(app, existing_snippets);
    let (plan, cache) = rebuild_plan(&source, &state.options, &current);
    state.plan = Some(plan.clone());
    state.plan_cache = Some(cache);
    match transfer::apply_plan(
        &plan,
        &targets,
        &mut app.settings,
        &mut app.model.workspace_store,
        &mut app.model.connections,
        &mut app.model.drafts,
    ) {
        Ok(outcome) => {
            app.apply_theme(ctx);
            app.sync_tracked_projects();
            let changed = outcome.report.changed;
            let message = outcome.message.clone();
            state.outcome = Some(outcome);
            state.source = None;
            state.plan = None;
            state.plan_cache = None;
            state.load_error = None;
            state.apply_error = None;
            app.model.toast(
                if changed {
                    ToastKind::Success
                } else {
                    ToastKind::Info
                },
                message,
            );
        }
        Err(error) => {
            state.apply_error = Some(error.clone());
            app.model.toast(ToastKind::Error, error);
        }
    }
}

fn short_kind(kind: SourceKind) -> &'static str {
    match kind {
        SourceKind::Bundle => "Export",
        SourceKind::RustChamberConfig => "RustChamber",
        SourceKind::OpenCode => "OpenCode",
        SourceKind::OpenChamber => "OpenChamber",
        SourceKind::Unknown => "Unknown",
    }
}

fn render_plan(ui: &mut Ui, p: &Palette, plan: &ImportPlan) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        widgets::pill(
            ui,
            &format!("{} add", plan.additions()),
            p.green,
            p.success_soft,
            None,
        );
        widgets::pill(
            ui,
            &format!("{} replace", plan.replacements()),
            p.primary_text,
            p.accent_soft,
            None,
        );
        widgets::pill(
            ui,
            &format!("{} skip", plan.skips()),
            p.fg_muted,
            p.tag_bg,
            None,
        );
    });

    if plan.items.is_empty() {
        ui.add_space(theme::SPACE_3);
        muted(ui, p, "This source has nothing that can be imported.");
    }

    let mut current_group = "";
    for item in &plan.items {
        if item.group != current_group {
            current_group = item.group;
            ui.add_space(theme::SPACE_3);
            widgets::section_label(ui, current_group, p);
            ui.add_space(4.0);
        }
        let (fg, bg) = match &item.action {
            transfer::PlanAction::Add => (p.green, p.success_soft),
            transfer::PlanAction::Replace => (p.primary_text, p.accent_soft),
            transfer::PlanAction::Skip(_) => (p.fg_muted, p.tag_bg),
        };
        let label_color = if matches!(item.action, transfer::PlanAction::Skip(_)) {
            p.fg_muted
        } else {
            p.fg
        };
        ui.horizontal_top(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            widgets::pill(ui, item.action.badge(), fg, bg, None);
            ui.vertical(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(0.0, 1.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(&item.label)
                            .font(theme::font(theme::TEXT_META))
                            .color(label_color),
                    )
                    .wrap(),
                );
                if let Some(reason) = item.action.reason() {
                    ui.add(
                        egui::Label::new(
                            RichText::new(reason)
                                .font(theme::font(theme::TEXT_MICRO))
                                .color(p.fg_faint),
                        )
                        .wrap(),
                    );
                }
            });
        });
        ui.add_space(4.0);
    }

    if !plan.warnings.is_empty() {
        ui.add_space(theme::SPACE_2);
        widgets::section_label(ui, "Notes", p);
        ui.add_space(4.0);
        for warning in &plan.warnings {
            ui.add(
                egui::Label::new(
                    RichText::new(format!("• {warning}"))
                        .font(theme::font(theme::TEXT_MICRO))
                        .color(p.fg_muted),
                )
                .wrap(),
            );
            ui.add_space(2.0);
        }
    }
}

fn render_export_section(ui: &mut Ui, app: &mut RustChamber, p: &Palette, state: &mut UiState) {
    let mut export_clicked = false;
    card(ui, p, |ui| {
        heading(
            ui,
            p,
            "Export workspace",
            "Writes a portable RustChamber export folder that this page can import on another machine. Passwords, legacy server settings, the workspace path, and extensions are never written.",
        );
        ui.add_space(theme::SPACE_3);
        option_row(
            ui,
            p,
            "Include prompt snippets",
            "Adds your global OpenCode markdown snippets under snippets/ in the bundle.",
            &mut state.export_options.include_snippets,
        );
        ui.add_space(theme::SPACE_2);
        option_row(
            ui,
            p,
            "Include drafts",
            "Adds new-session drafts (workspace.json) and unsent chat drafts (drafts.json). Off by default so bundles contain no draft text unless you opt in.",
            &mut state.export_options.include_drafts,
        );
        ui.add_space(theme::SPACE_3);
        if widgets::button(
            ui,
            "Export workspace…",
            Some(Icon::Upload),
            ButtonVariant::Secondary,
            ButtonSize::App,
            p,
        )
        .clicked()
        {
            export_clicked = true;
        }
        if let Some(error) = &state.export_error {
            ui.add_space(theme::SPACE_3);
            error_box(ui, p, error);
        }
    });

    if export_clicked {
        export_now(app, state);
    }

    if let Some(outcome) = &state.export_outcome {
        ui.add_space(theme::SPACE_3);
        card(ui, p, |ui| {
            render_export_outcome(ui, p, outcome);
        });
    }
}

fn export_now(app: &RustChamber, state: &mut UiState) {
    let Some(destination) = rfd::FileDialog::new()
        .set_title("Choose where to save the RustChamber export folder")
        .pick_folder()
    else {
        return;
    };
    let snippets = if state.export_options.include_snippets {
        transfer::global_snippets_for_export()
    } else {
        Vec::new()
    };
    let drafts = app.model.drafts.clone();
    let request = transfer::ExportRequest {
        settings: &app.settings,
        workspace: &app.model.workspace_store,
        connections: &app.model.connections,
        drafts: &drafts,
        snippets: &snippets,
    };
    match transfer::export_bundle(&destination, &request, &state.export_options) {
        Ok(outcome) => {
            state.export_error = None;
            state.export_outcome = Some(outcome);
        }
        Err(error) => {
            state.export_error = Some(error);
            state.export_outcome = None;
        }
    }
}

fn render_export_outcome(ui: &mut Ui, p: &Palette, outcome: &ExportOutcome) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        widgets::pill(ui, "Exported", p.green, p.success_soft, Some(Icon::Check));
        widgets::truncated(
            ui,
            &outcome.dir.display().to_string(),
            theme::font(theme::TEXT_MICRO),
            p.fg_muted,
            320.0,
        );
    });
    ui.add_space(6.0);
    let report = &outcome.report;
    muted(
        ui,
        p,
        &format!(
            "{} project(s), {} folder(s), {} connection(s), {} snippet(s), {} draft(s). {} password(s) stripped; nothing secret is in the bundle.",
            report.projects,
            report.folders,
            report.connections,
            report.snippets,
            report.drafts,
            report.passwords_removed
        ),
    );
    ui.add_space(theme::SPACE_2);
    if widgets::outline_button(ui, "Open folder", Some(Icon::FolderOpen), p).clicked() {
        let _ = widgets::reveal_in_finder(&outcome.dir);
    }
    for warning in &outcome.warnings {
        ui.add_space(4.0);
        muted(ui, p, &format!("• {warning}"));
    }
}

fn render_last_import(ui: &mut Ui, p: &Palette, outcome: &Option<ApplyOutcome>) {
    let Some(outcome) = outcome else {
        return;
    };
    card(ui, p, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            let success = outcome.report.changed;
            widgets::pill(
                ui,
                if success {
                    "Last import"
                } else {
                    "Last import (no changes)"
                },
                if success { p.green } else { p.fg_muted },
                if success { p.success_soft } else { p.tag_bg },
                if success {
                    Some(Icon::CircleCheck)
                } else {
                    None
                },
            );
        });
        ui.add_space(6.0);
        ui.add(
            egui::Label::new(
                RichText::new(&outcome.message)
                    .font(theme::font(theme::TEXT_META))
                    .color(p.fg),
            )
            .wrap(),
        );
        ui.add_space(4.0);
        muted(
            ui,
            p,
            &format!(
                "{} added, {} replaced, {} skipped.",
                outcome.report.added, outcome.report.replaced, outcome.report.skipped
            ),
        );
        if let Some(backup) = &outcome.backup_dir {
            ui.add_space(theme::SPACE_3);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.label(
                    RichText::new("Backup")
                        .font(theme::font(theme::TEXT_MICRO))
                        .color(p.fg_faint),
                );
                widgets::truncated(
                    ui,
                    &backup.display().to_string(),
                    theme::font(theme::TEXT_MICRO),
                    p.fg_muted,
                    280.0,
                );
            });
            ui.add_space(theme::SPACE_2);
            if widgets::outline_button(ui, "Open backup folder", Some(Icon::FolderOpen), p)
                .clicked()
            {
                let _ = widgets::reveal_in_finder(backup);
            }
        }
        if !outcome.report.warnings.is_empty() {
            ui.add_space(theme::SPACE_3);
            widgets::section_label(ui, "Notes", p);
            ui.add_space(4.0);
            for warning in &outcome.report.warnings {
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("• {warning}"))
                            .font(theme::font(theme::TEXT_MICRO))
                            .color(p.fg_muted),
                    )
                    .wrap(),
                );
                ui.add_space(2.0);
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::{HashMap, HashSet};

    use crate::transfer::{ExportOptions, ExportRequest, ImportOptions};

    fn palette() -> Palette {
        Palette::dark()
    }

    fn run_frame(ui_state: &mut UiState, ctx: &egui::Context) {
        let p = palette();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.set_width(720.0);
            render_plan(ui, &p, ui_state.plan.as_ref().unwrap());
            if let Some(outcome) = &ui_state.outcome {
                render_last_import(ui, &p, &Some(outcome.clone()));
            }
            if let Some(outcome) = &ui_state.export_outcome {
                render_export_outcome(ui, &p, outcome);
            }
        });
        output.textures_delta.clear();
        assert!(
            !output.shapes.is_empty(),
            "the import preview and result sections should paint shapes"
        );
    }

    #[test]
    fn preview_and_result_sections_render_without_panicking() {
        let workspace = tempfile::tempdir().unwrap();
        let project_dir = workspace.path().join("demo");
        std::fs::create_dir_all(&project_dir).unwrap();
        let mut store = rchamber_app::WorkspaceStore::default();
        store.add_local_project(&project_dir.to_string_lossy(), Some("Demo"));
        let mut settings = crate::persist::Settings::default();
        settings.appearance.dark_theme = "nord-dark".into();
        let connections = rchamber_app::ConnectionsStore::default();
        let drafts = HashMap::new();
        let request = ExportRequest {
            settings: &settings,
            workspace: &store,
            connections: &connections,
            drafts: &drafts,
            snippets: &[],
        };
        let export = transfer::export_bundle(
            workspace.path(),
            &request,
            &ExportOptions {
                include_drafts: false,
                include_snippets: false,
            },
        )
        .unwrap();
        let source = transfer::load_source(&export.dir).unwrap();
        let current = CurrentState {
            settings: crate::persist::Settings::default(),
            workspace: rchamber_app::WorkspaceStore::default(),
            connections: connections.clone(),
            drafts: HashMap::new(),
            existing_snippets: HashSet::new(),
        };
        let plan = transfer::plan(&source, &current, &ImportOptions::default());
        assert!(plan.has_changes());
        let mut state = UiState {
            plan: Some(plan),
            export_outcome: Some(export.clone()),
            ..UiState::default()
        };
        let ctx = egui::Context::default();
        run_frame(&mut state, &ctx);

        let targets = transfer::ApplyTargets {
            config_root: workspace.path().join("config"),
            snippets_dir: workspace.path().join("snippets"),
        };
        let mut current_settings = current.settings.clone();
        let mut current_workspace = current.workspace.clone();
        let mut current_connections = current.connections.clone();
        let mut current_drafts = HashMap::new();
        let outcome = transfer::apply_plan(
            state.plan.as_ref().unwrap(),
            &targets,
            &mut current_settings,
            &mut current_workspace,
            &mut current_connections,
            &mut current_drafts,
        )
        .unwrap();
        state.outcome = Some(outcome);
        let ctx = egui::Context::default();
        run_frame(&mut state, &ctx);
    }

    #[test]
    fn changing_current_state_invalidates_the_cached_plan_and_apply_replans() {
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path();
        let demo_dir = root.join("demo");
        let local_only_dir = root.join("local-only");
        std::fs::create_dir_all(&demo_dir).unwrap();
        std::fs::create_dir_all(&local_only_dir).unwrap();

        let mut source_workspace = rchamber_app::WorkspaceStore::default();
        source_workspace.add_local_project(&demo_dir.to_string_lossy(), Some("Demo"));
        let source_settings = crate::persist::Settings {
            sidebar_width: 300.0,
            ..Default::default()
        };
        let source_dir = root.join("source");
        std::fs::create_dir_all(&source_dir).unwrap();
        std::fs::write(
            source_dir.join("workspace.json"),
            serde_json::to_string_pretty(&source_workspace).unwrap(),
        )
        .unwrap();
        std::fs::write(
            source_dir.join("settings.json"),
            serde_json::to_string_pretty(&source_settings).unwrap(),
        )
        .unwrap();
        let source = transfer::load_source(&source_dir).unwrap();

        let options = ImportOptions::default();
        let current_a = CurrentState::default();
        let (plan_a, cache_a) = rebuild_plan(&source, &options, &current_a);
        assert!(plan_a.has_changes());
        assert!(plan_cache_is_current(Some(&cache_a), &options, &current_a));
        assert!(!plan_cache_is_current(None, &options, &current_a));

        // Simulate the target state changing after the preview was built: the
        // user added projects and changed a size while Settings was closed.
        // `SharedState` survives closing/reopening Settings, so the cached
        // `plan.merge` snapshot is now stale.
        let mut current_b = current_a.clone();
        current_b
            .workspace
            .add_local_project(&demo_dir.to_string_lossy(), Some("Demo"));
        current_b
            .workspace
            .add_local_project(&local_only_dir.to_string_lossy(), Some("LocalOnly"));
        current_b.settings.sidebar_width = 280.0;
        assert!(
            !plan_cache_is_current(Some(&cache_a), &options, &current_b),
            "state fingerprint must invalidate the cached plan"
        );
        let mut changed_options = options.clone();
        changed_options.replace_appearance = true;
        assert!(
            !plan_cache_is_current(Some(&cache_a), &changed_options, &current_a),
            "option changes must invalidate the cached plan"
        );

        // Apply-time replanning against the live state keeps LocalOnly and only
        // applies the remaining difference (the sidebar width).
        let (plan_b, cache_b) = rebuild_plan(&source, &options, &current_b);
        assert!(plan_cache_is_current(Some(&cache_b), &options, &current_b));
        assert!(!plan_cache_is_current(Some(&cache_b), &options, &current_a));
        assert!(plan_b.has_changes());
        assert!(plan_b.items.iter().any(|item| {
            item.label.contains("Demo")
                && matches!(&item.action, transfer::PlanAction::Skip(reason) if reason.contains("Already"))
        }));
        assert!(
            plan_b
                .items
                .iter()
                .any(|item| item.label.contains("Sidebar width")
                    && item.action == transfer::PlanAction::Replace)
        );
        assert!(
            !plan_b
                .items
                .iter()
                .any(|item| item.label.contains("LocalOnly")),
            "a source plan must not touch a project created after the preview"
        );

        let targets = transfer::ApplyTargets {
            config_root: root.join("target"),
            snippets_dir: root.join("snippets"),
        };
        let mut settings = current_b.settings.clone();
        let mut workspace = current_b.workspace.clone();
        let mut connections = current_b.connections.clone();
        let mut drafts = current_b.drafts.clone();
        let outcome = transfer::apply_plan(
            &plan_b,
            &targets,
            &mut settings,
            &mut workspace,
            &mut connections,
            &mut drafts,
        )
        .unwrap();
        assert!(outcome.report.changed);
        assert_eq!(settings.sidebar_width, 300.0);
        assert_eq!(workspace.projects.len(), 2);
        assert!(
            workspace
                .projects
                .iter()
                .any(|project| project.name == "LocalOnly"),
            "the fresh plan must not overwrite projects added after the preview"
        );
        assert!(
            workspace
                .projects
                .iter()
                .any(|project| project.name == "Demo")
        );
    }
}

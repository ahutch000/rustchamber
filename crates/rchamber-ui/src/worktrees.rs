//! Worktrees: create/move dialog, Git-panel section, archive/restore flow and
//! per-project setup/teardown command lists.

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use eframe::egui::{self, Context, RichText, Ui};
use rchamber_api::models::Session;
use rchamber_app::workspace::{ArchivedWorktree, ProjectCommands, WorktreeRecord, paths_match};
use rchamber_app::{Action, BackendEvent, ProjectEntry, ToastKind};
use rchamber_git::WorktreeCheckout;
use rchamber_term::TerminalOptions;

use crate::app::RustChamber;
use crate::icons::Icon;
use crate::surfaces::{self, Surface};
use crate::theme::{self, Palette};
use crate::widgets;

static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);

pub fn next_request_id() -> u64 {
    NEXT_REQUEST.fetch_add(1, Ordering::SeqCst)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WorktreeDialogMode {
    Create,
    MoveSession(String),
    NewSession,
}

#[derive(Clone, Debug)]
pub struct WorktreeDialog {
    pub project_id: String,
    pub repo: String,
    pub mode: WorktreeDialogMode,
    pub name: String,
    pub branch: String,
    pub existing_branch: bool,
    pub base: String,
    pub root: String,
    pub branches: Vec<String>,
    pub checkouts: Vec<WorktreeCheckout>,
    pub listing_request: Option<u64>,
    pub request_id: Option<u64>,
    pub error: Option<String>,
    pub busy: bool,
    pub attempted: bool,
}

impl WorktreeDialog {
    pub fn title(&self) -> &'static str {
        match self.mode {
            WorktreeDialogMode::Create => "New worktree",
            WorktreeDialogMode::MoveSession(_) => "Move session to a new worktree",
            WorktreeDialogMode::NewSession => "Start a session in a new worktree",
        }
    }

    pub fn confirm_label(&self) -> &'static str {
        match self.mode {
            WorktreeDialogMode::Create => "Create worktree",
            WorktreeDialogMode::MoveSession(_) => "Create and move session",
            WorktreeDialogMode::NewSession => "Create and start session",
        }
    }
}

#[derive(Clone, Debug)]
pub struct DirtyConfirm {
    pub record_id: String,
    pub project_id: String,
    pub repo: String,
    pub path: String,
    pub name: String,
    pub message: String,
}

#[derive(Clone, Debug)]
pub struct CommandsEditor {
    pub project_id: String,
    pub setup: String,
    pub teardown: String,
}

#[derive(Clone, Debug)]
pub struct ArchiveRequest {
    pub record_id: String,
    pub project_id: String,
    pub repo: String,
    pub path: String,
    pub force: bool,
    pub head_sha: Option<String>,
}

#[derive(Clone, Debug)]
pub struct ListingCache {
    pub repo: String,
    pub checkouts: Vec<WorktreeCheckout>,
    pub branches: Vec<String>,
    pub current_branch: Option<String>,
    pub head_sha: Option<String>,
}

#[derive(Default)]
pub struct WorktreeUi {
    pub dialog: Option<WorktreeDialog>,
    pub dirty_confirm: Option<DirtyConfirm>,
    pub commands_editor: Option<CommandsEditor>,
    pub listing: Option<ListingCache>,
    pub listing_for: Option<String>,
    pub listing_request: Option<u64>,
    /// Settings page editors keyed by project id: `(setup_text, teardown_text)`.
    pub settings_commands: HashMap<String, (String, String)>,
    /// Saved HEAD shas captured when a dirty-archive confirmation opens.
    dirty_head: HashMap<String, Option<String>>,
    archive_requests: HashMap<u64, ArchiveRequest>,
    restore_requests: HashMap<u64, ArchivedWorktree>,
    pub archive_errors: HashMap<String, String>,
    pub restore_errors: HashMap<String, String>,
}

impl WorktreeUi {
    /// Drops the cached checkout listing so the Git panel asks again.
    pub fn reset_listing(&mut self) {
        self.listing = None;
        self.listing_for = None;
        self.listing_request = None;
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandPhase {
    Setup,
    Teardown,
}

impl CommandPhase {
    pub fn label(self) -> &'static str {
        match self {
            CommandPhase::Setup => "setup",
            CommandPhase::Teardown => "teardown",
        }
    }

    fn title(self) -> &'static str {
        match self {
            CommandPhase::Setup => "Setup commands",
            CommandPhase::Teardown => "Teardown commands",
        }
    }
}

/// True when this window talks to the managed local OpenCode server and no
/// remote/SSH connection is active. Worktree features are local-only.
pub fn is_local(app: &RustChamber) -> bool {
    app.model.connections.active_connection().is_none()
        && app.model.connections.active_id().is_none()
}

fn is_local_project(app: &RustChamber, project: &ProjectEntry) -> bool {
    is_local(app) && project.server.is_none()
}

fn active_project(app: &RustChamber) -> Option<ProjectEntry> {
    if let Some(chat) = &app.model.active
        && let Some(project) = app.model.project_for_session(&chat.session)
    {
        return Some(project.clone());
    }
    let directory = app.model.workspace.as_deref()?;
    if let Some(project) = app.model.workspace_store.project_for_directory(directory) {
        return Some(project.clone());
    }
    app.model
        .workspace_store
        .projects
        .iter()
        .find(|project| {
            paths_match(&project.canonical, directory)
                || app
                    .model
                    .workspace_store
                    .worktrees_for_project(&project.id)
                    .iter()
                    .any(|worktree| paths_match(&worktree.path, directory))
        })
        .cloned()
}

pub fn project_for_session(app: &RustChamber, session: &Session) -> Option<ProjectEntry> {
    app.model
        .project_for_session(session)
        .cloned()
        .filter(|project| is_local_project(app, project))
}

pub fn session_is_busy(app: &RustChamber, session_id: &str) -> bool {
    if let Some(chat) = &app.model.active
        && chat.session.id == session_id
        && (chat.busy || !chat.pending.is_empty())
    {
        return true;
    }
    app.model
        .sessions
        .iter()
        .find(|session| session.id == session_id)
        .is_some_and(|session| session.is_busy())
}

fn reserve_request() -> u64 {
    next_request_id()
}

fn is_dirty_error(message: &str) -> bool {
    message.contains("uncommitted change")
}

fn root_for(app: &RustChamber, repo: &str) -> String {
    app.settings
        .worktree_root
        .clone()
        .map(|root| root.trim().to_string())
        .filter(|root| !root.is_empty())
        .unwrap_or_else(|| {
            rchamber_git::default_root(Path::new(repo))
                .to_string_lossy()
                .to_string()
        })
}

fn registered_names(app: &RustChamber, repo: &str) -> Vec<String> {
    app.model
        .workspace_store
        .worktrees
        .iter()
        .filter(|record| paths_match(&record.repo, repo))
        .map(|record| record.name.clone())
        .collect()
}

fn open_dialog(app: &mut RustChamber, project: ProjectEntry, mode: WorktreeDialogMode) {
    let repo = project.canonical.clone();
    let root = root_for(app, &repo);
    let request_id = reserve_request();
    app.backend.send(Action::WorktreeList {
        repo: repo.clone(),
        request_id,
    });
    app.ui.worktrees.dialog = Some(WorktreeDialog {
        project_id: project.id,
        repo,
        mode,
        name: String::new(),
        branch: String::new(),
        existing_branch: false,
        base: String::new(),
        root,
        branches: Vec::new(),
        checkouts: Vec::new(),
        listing_request: Some(request_id),
        request_id: None,
        error: None,
        busy: false,
        attempted: false,
    });
}

/// Opens the "New worktree" dialog for the active local project.
pub fn open_create(app: &mut RustChamber) {
    if !is_local(app) {
        app.model.toast(
            ToastKind::Info,
            "Worktrees are only available for local repositories on this computer.",
        );
        return;
    }
    let Some(project) = active_project(app).filter(|project| is_local_project(app, project)) else {
        app.model.toast(
            ToastKind::Info,
            "Open a local Git project before creating a worktree.",
        );
        return;
    };
    open_dialog(app, project, WorktreeDialogMode::Create);
}

/// Opens the worktree dialog to move an idle session into a new worktree.
pub fn open_for_session(app: &mut RustChamber, session_id: &str) {
    if !is_local(app) {
        app.model.toast(
            ToastKind::Info,
            "Worktrees are only available for local repositories on this computer.",
        );
        return;
    }
    let Some(session) = app
        .model
        .sessions
        .iter()
        .find(|session| session.id == session_id)
        .cloned()
    else {
        return;
    };
    if session_is_busy(app, &session.id) {
        app.model.toast(
            ToastKind::Warning,
            "Wait for this session to finish before moving it to a worktree.",
        );
        return;
    }
    let Some(project) = project_for_session(app, &session) else {
        app.model.toast(
            ToastKind::Info,
            "This session is not in a local Git project, so it cannot move to a worktree.",
        );
        return;
    };
    open_dialog(
        app,
        project,
        WorktreeDialogMode::MoveSession(session.id.clone()),
    );
}

/// Opens the worktree dialog to create a worktree and start a new session there.
pub fn open_for_new_session(app: &mut RustChamber) {
    if !is_local(app) {
        app.model.toast(
            ToastKind::Info,
            "Worktrees are only available for local repositories on this computer.",
        );
        return;
    }
    let Some(project) = active_project(app).filter(|project| is_local_project(app, project)) else {
        app.model.toast(
            ToastKind::Info,
            "Open a local Git project before creating a worktree.",
        );
        return;
    };
    open_dialog(app, project, WorktreeDialogMode::NewSession);
}

fn runs_in(app: &RustChamber, path: &str) -> Option<String> {
    if let Some(chat) = &app.model.active
        && (chat.busy || !chat.pending.is_empty())
        && chat
            .session
            .directory()
            .is_some_and(|directory| paths_match(directory, path))
    {
        return Some(chat.session.title().to_string());
    }
    app.model
        .sessions
        .iter()
        .find(|session| {
            session.time.archived.is_none()
                && session.is_busy()
                && session
                    .directory()
                    .is_some_and(|directory| paths_match(directory, path))
        })
        .map(|session| session.title().to_string())
}

fn request_archive(app: &mut RustChamber, request: ArchiveRequest) {
    let request_id = reserve_request();
    app.ui
        .worktrees
        .archive_requests
        .insert(request_id, request.clone());
    app.backend.send(Action::WorktreeArchive {
        repo: request.repo,
        path: request.path,
        force: request.force,
        request_id,
    });
}

/// Requests archiving a registered worktree. Refuses while a session in that
/// worktree is running; dirty worktrees go through an explicit confirmation.
pub fn archive_record(app: &mut RustChamber, record: &WorktreeRecord) {
    if let Some(title) = runs_in(app, &record.path) {
        let message =
            format!("\"{title}\" is still running in this worktree. Stop it before archiving.");
        app.model.toast(ToastKind::Warning, message.clone());
        app.ui
            .worktrees
            .archive_errors
            .insert(record.id.clone(), message);
        return;
    }
    app.ui.worktrees.archive_errors.remove(&record.id);
    let head_sha = rchamber_git::head_sha(Path::new(&record.path)).ok();
    request_archive(
        app,
        ArchiveRequest {
            record_id: record.id.clone(),
            project_id: record.project_id.clone(),
            repo: record.repo.clone(),
            path: record.path.clone(),
            force: false,
            head_sha,
        },
    );
}

pub fn archive_archived(app: &mut RustChamber, archived: &ArchivedWorktree, force: bool) {
    if let Some(title) = runs_in(app, &archived.path) {
        app.model.toast(
            ToastKind::Warning,
            format!("\"{title}\" is still running in this worktree."),
        );
        return;
    }
    request_archive(
        app,
        ArchiveRequest {
            record_id: archived.id.clone(),
            project_id: archived.project_id.clone(),
            repo: archived.repo.clone(),
            path: archived.path.clone(),
            force,
            head_sha: archived.head_sha.clone(),
        },
    );
}

pub fn request_restore(app: &mut RustChamber, archived: &ArchivedWorktree) {
    let request_id = reserve_request();
    app.ui
        .worktrees
        .restore_requests
        .insert(request_id, archived.clone());
    app.ui.worktrees.restore_errors.remove(&archived.id);
    app.backend.send(Action::WorktreeRestore {
        repo: archived.repo.clone(),
        path: archived.path.clone(),
        branch: archived.branch.clone(),
        head_sha: archived.head_sha.clone(),
        request_id,
    });
}

/// Starts a new session directly inside `directory` (a worktree).
pub fn begin_session_in_directory(app: &mut RustChamber, directory: &str) {
    app.model.save_draft();
    app.model.clear_active();
    app.ui.session_menu = None;
    app.ui.header_menu = false;
    app.ui.terminal_cwd_override = Some(directory.to_string());
    app.backend.send(Action::CreateSession {
        directory: directory.to_string(),
        prompt: None,
        files: Vec::new(),
        model: None,
        agent: None,
        allow_all: false,
    });
    app.model
        .toast(ToastKind::Info, "Starting a session in the worktree…");
}

/// Runs a project's setup/teardown command list in a visible terminal tab
/// and sends one redacted audit record per command.
pub fn run_project_commands(
    ctx: &Context,
    app: &mut RustChamber,
    cwd: &str,
    project_id: &str,
    phase: CommandPhase,
) {
    let commands = app.model.workspace_store.project_commands(project_id);
    let list = match phase {
        CommandPhase::Setup => commands.setup,
        CommandPhase::Teardown => commands.teardown,
    };
    if list.is_empty() || !Path::new(cwd).is_dir() {
        return;
    }
    let options = TerminalOptions {
        shell: app.settings.terminal_shell.clone(),
        login: app.settings.terminal_login_shell,
    };
    if !crate::surfaces::terminal::queue_commands(ctx, cwd, phase.title(), &list, options) {
        return;
    }
    app.ui.terminal_cwd_override = Some(cwd.to_string());
    app.ui.surface = Surface::Terminal;
    app.ui.context_open = true;
    for command in &list {
        app.backend.send(Action::WorktreeCommandAudit {
            project: project_id.to_string(),
            worktree: cwd.to_string(),
            phase: phase.label().to_string(),
            command: command.clone(),
            outcome: "sent to terminal".into(),
        });
    }
}

/// Handles worktree backend events. Returns true when the event belonged to
/// the worktree flow.
pub fn on_event(ctx: &Context, app: &mut RustChamber, event: &BackendEvent) -> bool {
    match event {
        BackendEvent::WorktreesLoaded {
            repo,
            request_id,
            result,
        } => {
            let mut handled = false;
            if app.ui.worktrees.listing_request == Some(*request_id) {
                app.ui.worktrees.listing_request = None;
                handled = true;
                match result {
                    Ok(listing) => {
                        app.ui.worktrees.listing = Some(ListingCache {
                            repo: listing.root.clone(),
                            checkouts: listing.checkouts.clone(),
                            branches: listing.branches.clone(),
                            current_branch: listing.current_branch.clone(),
                            head_sha: listing.head_sha.clone(),
                        });
                        app.ui.worktrees.listing_for = Some(repo.clone());
                    }
                    Err(error) => {
                        app.ui.worktrees.listing_for = None;
                        app.model.toast(ToastKind::Warning, error.clone());
                    }
                }
            }
            if let Some(dialog) = app.ui.worktrees.dialog.as_mut()
                && dialog.listing_request == Some(*request_id)
            {
                dialog.listing_request = None;
                handled = true;
                match result {
                    Ok(listing) => {
                        dialog.branches = listing.branches.clone();
                        dialog.checkouts = listing.checkouts.clone();
                    }
                    Err(error) => dialog.error = Some(error.clone()),
                }
            }
            handled
        }
        BackendEvent::WorktreeCreated {
            request_id,
            repo,
            result,
        } => {
            let Some(dialog) = app.ui.worktrees.dialog.as_ref() else {
                return false;
            };
            if dialog.request_id != Some(*request_id) {
                return false;
            }
            let dialog = app.ui.worktrees.dialog.take().expect("dialog present");
            match result {
                Ok(info) => {
                    let record = WorktreeRecord {
                        id: String::new(),
                        project_id: dialog.project_id.clone(),
                        repo: repo.clone(),
                        name: dialog.name.trim().to_string(),
                        path: info.path.clone(),
                        branch: info.branch.clone(),
                        base: if dialog.existing_branch {
                            None
                        } else {
                            Some(dialog.base.trim().to_string()).filter(|base| !base.is_empty())
                        },
                        created_branch: !dialog.existing_branch,
                        created_at: rchamber_app::now_ms(),
                    };
                    app.model.workspace_store.register_worktree(record);
                    app.model.workspace_store.save();
                    app.ui.worktrees.reset_listing();
                    if !dialog.root.trim().is_empty()
                        && app.settings.worktree_root.as_deref() != Some(dialog.root.trim())
                        && dialog.root.trim()
                            != rchamber_git::default_root(Path::new(&dialog.repo)).to_string_lossy()
                    {
                        app.settings.worktree_root = Some(dialog.root.trim().to_string());
                        app.settings.save();
                    }
                    app.model.toast(
                        ToastKind::Success,
                        format!("Worktree created at {}", info.path),
                    );
                    match dialog.mode {
                        WorktreeDialogMode::MoveSession(session_id) => {
                            if session_is_busy(app, &session_id) {
                                app.model.toast(
                                    ToastKind::Warning,
                                    "Worktree created, but the session is busy and was not moved.",
                                );
                            } else {
                                app.backend.send(Action::MoveSession {
                                    id: session_id,
                                    directory: info.path.clone(),
                                });
                                app.model.toast(
                                    ToastKind::Info,
                                    format!("Moving session to {}", dialog.name.trim()),
                                );
                            }
                        }
                        WorktreeDialogMode::NewSession => {
                            begin_session_in_directory(app, &info.path);
                        }
                        WorktreeDialogMode::Create => {}
                    }
                    run_project_commands(
                        ctx,
                        app,
                        &info.path,
                        &dialog.project_id,
                        CommandPhase::Setup,
                    );
                }
                Err(error) => {
                    let mut dialog = dialog;
                    dialog.error = Some(error.clone());
                    dialog.busy = false;
                    dialog.request_id = None;
                    app.ui.worktrees.dialog = Some(dialog);
                }
            }
            true
        }
        BackendEvent::WorktreeArchived {
            request_id, result, ..
        } => {
            let Some(request) = app.ui.worktrees.archive_requests.remove(request_id) else {
                return false;
            };
            match result {
                Ok(info) => {
                    app.ui.worktrees.archive_errors.remove(&request.record_id);
                    let session_ids: Vec<String> = app
                        .model
                        .sessions
                        .iter()
                        .filter(|session| {
                            session
                                .directory()
                                .is_some_and(|directory| paths_match(directory, &request.path))
                        })
                        .map(|session| session.id.clone())
                        .collect();
                    let head = info.head_sha.clone().or(request.head_sha.clone());
                    let archived = app.model.workspace_store.archive_worktree(
                        &request.record_id,
                        head,
                        session_ids,
                        rchamber_app::now_ms(),
                        info.dirty_count > 0 && request.force,
                    );
                    if archived.is_none() {
                        // The record was already archived; refresh its fields by
                        // path so the Archive list stays accurate.
                        if let Some(existing) = app
                            .model
                            .workspace_store
                            .archived_worktrees
                            .iter_mut()
                            .find(|entry| paths_match(&entry.path, &request.path))
                        {
                            existing.head_sha = info.head_sha.clone().or(existing.head_sha.clone());
                            existing.discarded_changes |= info.dirty_count > 0 && request.force;
                        }
                    }
                    app.model.workspace_store.save();
                    app.ui.worktrees.reset_listing();
                    app.ui.worktrees.dirty_confirm = None;
                    app.model.toast(
                        ToastKind::Success,
                        "Worktree archived. Restore it from the Git panel.",
                    );
                    run_project_commands(
                        ctx,
                        app,
                        &request.repo,
                        &request.project_id,
                        CommandPhase::Teardown,
                    );
                }
                Err(error) => {
                    if is_dirty_error(error) && !request.force {
                        let name = request
                            .path
                            .rsplit(['/', '\\'])
                            .next()
                            .unwrap_or("")
                            .to_string();
                        let head_sha = rchamber_git::head_sha(Path::new(&request.path)).ok();
                        app.ui
                            .worktrees
                            .dirty_head
                            .insert(request.path.clone(), head_sha);
                        app.ui.worktrees.dirty_confirm = Some(DirtyConfirm {
                            record_id: request.record_id,
                            project_id: request.project_id,
                            repo: request.repo,
                            path: request.path,
                            name,
                            message: error.clone(),
                        });
                    } else {
                        app.model.toast(ToastKind::Error, error.clone());
                        app.ui
                            .worktrees
                            .archive_errors
                            .insert(request.record_id, error.clone());
                    }
                }
            }
            true
        }
        BackendEvent::WorktreeRestored {
            request_id, result, ..
        } => {
            let Some(archived) = app.ui.worktrees.restore_requests.remove(request_id) else {
                return false;
            };
            match result {
                Ok(info) => {
                    app.ui.worktrees.restore_errors.remove(&archived.id);
                    app.model
                        .workspace_store
                        .take_archived_worktree(&archived.id);
                    app.model.workspace_store.register_worktree(WorktreeRecord {
                        id: String::new(),
                        project_id: archived.project_id.clone(),
                        repo: archived.repo.clone(),
                        name: archived.name.clone(),
                        path: info.path.clone(),
                        branch: info.branch.clone(),
                        base: None,
                        created_branch: true,
                        created_at: rchamber_app::now_ms(),
                    });
                    app.model.workspace_store.save();
                    app.ui.worktrees.reset_listing();
                    app.model.toast(
                        ToastKind::Success,
                        format!("Worktree restored at {}", info.path),
                    );
                }
                Err(error) => {
                    app.model.toast(ToastKind::Error, error.clone());
                    app.ui
                        .worktrees
                        .restore_errors
                        .insert(archived.id, error.clone());
                }
            }
            true
        }
        _ => false,
    }
}

fn ensure_listing(app: &mut RustChamber, repo: &str) {
    if !is_local(app) || app.ui.worktrees.listing_request.is_some() {
        return;
    }
    let root = repo.trim_end_matches(['/', '\\']).to_string();
    if app.ui.worktrees.listing_for.as_deref() == Some(root.as_str())
        && app.ui.worktrees.listing.is_some()
    {
        return;
    }
    let request_id = reserve_request();
    app.ui.worktrees.listing_request = Some(request_id);
    app.ui.worktrees.listing_for = Some(root.clone());
    app.backend.send(Action::WorktreeList {
        repo: root,
        request_id,
    });
}

fn section_header(ui: &mut Ui, p: &Palette, title: &str, buttons: impl FnOnce(&mut Ui)) {
    ui.horizontal_wrapped(|ui| {
        ui.add_space(16.0);
        widgets::section_label(ui, title, p);
        ui.add_space(4.0);
        buttons(ui);
    });
}

fn truncated_line(
    ui: &mut Ui,
    text: String,
    font: egui::FontId,
    color: egui::Color32,
    indent: f32,
) {
    let width = (ui.available_width() - indent).max(40.0);
    ui.horizontal(|ui| {
        ui.add_space(indent);
        let galley = surfaces::truncated_galley(ui, text, font, color, width);
        let (rect, _) = ui.allocate_exact_size(galley.size(), egui::Sense::hover());
        ui.painter().galley(rect.min, galley, color);
    });
}

fn right_actions(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    ui.allocate_ui_with_layout(
        egui::vec2(ui.available_width(), 26.0),
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| {
            ui.add_space(16.0);
            add(ui);
        },
    );
}

/// Renders the Worktrees section inside the Git panel.
pub fn panel_section(ui: &mut Ui, app: &mut RustChamber, repo: &str) {
    if !is_local(app) {
        return;
    }
    if repo.is_empty() {
        return;
    }
    let discovered_text = repo.to_string();
    let root_text = app
        .model
        .workspace_store
        .worktree_for_path(&discovered_text)
        .map(|record| record.repo.clone())
        .unwrap_or(discovered_text);
    let p = app.palette.clone();
    let project_id = app
        .model
        .workspace_store
        .project_for_directory(&root_text)
        .map(|project| project.id.clone())
        .unwrap_or_else(|| format!("dir:{root_text}"));
    ensure_listing(app, &root_text);
    let records: Vec<WorktreeRecord> = app
        .model
        .workspace_store
        .worktrees
        .iter()
        .filter(|record| paths_match(&record.repo, &root_text))
        .cloned()
        .collect();
    let archived: Vec<ArchivedWorktree> = app
        .model
        .workspace_store
        .archived_worktrees
        .iter()
        .filter(|record| paths_match(&record.repo, &root_text))
        .cloned()
        .collect();
    let listing = app
        .ui
        .worktrees
        .listing
        .clone()
        .filter(|listing| paths_match(&listing.repo, &root_text));
    let mut open_dialog = false;
    let mut open_new_session = false;
    let mut archive_id: Option<String> = None;
    let mut restore_id: Option<String> = None;
    let mut forget_id: Option<String> = None;
    let mut edit_commands = false;
    let mut save_commands = false;
    let mut cancel_commands = false;
    let mut register_checkout: Option<WorktreeCheckout> = None;

    ui.add_space(16.0);
    surfaces_hline(ui, &p);
    ui.add_space(8.0);
    section_header(ui, &p, "Worktrees", |ui| {
        if widgets::button_ex(
            ui,
            "New worktree",
            Some(Icon::Plus),
            widgets::ButtonVariant::Neutral,
            widgets::ButtonSize::Xs,
            true,
            &p,
        )
        .clicked()
        {
            open_dialog = true;
        }
        if widgets::button_ex(
            ui,
            "New session here",
            Some(Icon::MessageSquare),
            widgets::ButtonVariant::Ghost,
            widgets::ButtonSize::Xs,
            true,
            &p,
        )
        .clicked()
        {
            open_new_session = true;
        }
    });
    ui.add_space(4.0);
    truncated_line(
        ui,
        format!("Root: {}", root_for(app, &root_text)),
        theme::font_mono(theme::TEXT_MICRO),
        p.fg_muted,
        12.0,
    );

    if records.is_empty() && archived.is_empty() {
        ui.horizontal_wrapped(|ui| {
            ui.add_space(16.0);
            ui.label(
                RichText::new("No worktrees yet.")
                    .font(theme::font(theme::TEXT_META))
                    .color(p.fg_muted),
            );
        });
    }

    for record in &records {
        let checkout = listing.as_ref().and_then(|listing| {
            listing
                .checkouts
                .iter()
                .find(|checkout| paths_match(&checkout.path, &record.path))
        });
        let exists = Path::new(&record.path).is_dir();
        let mut row_action = None;
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.add_space(16.0);
            crate::icons::paint(
                ui,
                Icon::Branch,
                egui::Rect::from_center_size(
                    ui.cursor().min + egui::vec2(7.0, 9.0),
                    egui::Vec2::splat(14.0),
                ),
                p.fg_muted,
            );
            ui.add_space(18.0);
            let text_width = (ui.available_width() - 6.0).max(60.0);
            ui.allocate_ui_with_layout(
                egui::vec2(text_width, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(text_width);
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!("{} · {}", record.name, record.branch))
                                .font(theme::font_medium(theme::TEXT_UI_LABEL))
                                .color(p.fg),
                        )
                        .truncate(),
                    );
                    let status = if !exists {
                        "folder missing".to_string()
                    } else if let Some(checkout) = checkout {
                        if let Some(head) = checkout.head.as_deref() {
                            let short: String = head.chars().take(7).collect();
                            match checkout.branch.as_deref() {
                                Some(branch) => format!("on {branch} · {short}"),
                                None => format!("detached at {short}"),
                            }
                        } else {
                            "checked out".to_string()
                        }
                    } else {
                        "Registered".to_string()
                    };
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!("{status} · {}", record.path))
                                .font(theme::font_mono(theme::TEXT_MICRO))
                                .color(p.fg_muted),
                        )
                        .truncate(),
                    );
                    if let Some(error) = app.ui.worktrees.archive_errors.get(&record.id) {
                        ui.add(
                            egui::Label::new(
                                RichText::new(error)
                                    .font(theme::font(theme::TEXT_MICRO))
                                    .color(p.error_text),
                            )
                            .wrap(),
                        );
                    }
                },
            );
        });
        right_actions(ui, |ui| {
            if widgets::button_ex(
                ui,
                "Archive",
                Some(Icon::Archive),
                widgets::ButtonVariant::Ghost,
                widgets::ButtonSize::Xs,
                exists,
                &p,
            )
            .on_hover_text("Remove the folder and keep branch + sessions in the archive")
            .clicked()
            {
                row_action = Some("archive");
            }
            if widgets::button_ex(
                ui,
                "Session",
                Some(Icon::MessageSquare),
                widgets::ButtonVariant::Ghost,
                widgets::ButtonSize::Xs,
                exists,
                &p,
            )
            .on_hover_text("Start a new session in this worktree")
            .clicked()
            {
                row_action = Some("session");
            }
        });
        if row_action == Some("archive") {
            archive_id = Some(record.id.clone());
        }
        if row_action == Some("session") {
            begin_session_in_directory(app, &record.path);
        }
    }
    if let Some(id) = archive_id
        && let Some(record) = records.iter().find(|record| record.id == id)
    {
        archive_record(app, record);
    }

    if !archived.is_empty() {
        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            ui.add_space(16.0);
            widgets::section_label(ui, "Archived worktrees", &p);
        });
        for entry in &archived {
            let mut row_action = None;
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.add_space(16.0);
                let text_width = (ui.available_width() - 6.0).max(60.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(text_width, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(text_width);
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!("{} · {}", entry.name, entry.branch))
                                    .font(theme::font_medium(theme::TEXT_UI_LABEL))
                                    .color(p.fg),
                            )
                            .truncate(),
                        );
                        let head = entry
                            .head_sha
                            .as_deref()
                            .map(|sha| format!(" · {}", sha.chars().take(7).collect::<String>()))
                            .unwrap_or_default();
                        let sessions = if entry.session_ids.is_empty() {
                            String::new()
                        } else {
                            format!(" · {} session(s)", entry.session_ids.len())
                        };
                        let discarded = if entry.discarded_changes {
                            " · uncommitted changes discarded with confirmation"
                        } else {
                            ""
                        };
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!("{}{head}{sessions}{discarded}", entry.path))
                                    .font(theme::font_mono(theme::TEXT_MICRO))
                                    .color(p.fg_muted),
                            )
                            .truncate(),
                        );
                        if let Some(error) = app.ui.worktrees.restore_errors.get(&entry.id) {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(error)
                                        .font(theme::font(theme::TEXT_MICRO))
                                        .color(p.error_text),
                                )
                                .wrap(),
                            );
                        }
                    },
                );
            });
            right_actions(ui, |ui| {
                if widgets::button_ex(
                    ui,
                    "Forget",
                    Some(Icon::Trash),
                    widgets::ButtonVariant::Ghost,
                    widgets::ButtonSize::Xs,
                    true,
                    &p,
                )
                .on_hover_text("Remove the archive record; the branch is kept")
                .clicked()
                {
                    row_action = Some("forget");
                }
                if widgets::button_ex(
                    ui,
                    "Restore",
                    Some(Icon::Refresh),
                    widgets::ButtonVariant::Neutral,
                    widgets::ButtonSize::Xs,
                    true,
                    &p,
                )
                .clicked()
                {
                    row_action = Some("restore");
                }
            });
            if row_action == Some("forget") {
                forget_id = Some(entry.id.clone());
            }
            if row_action == Some("restore") {
                restore_id = Some(entry.id.clone());
            }
        }
    }
    if let Some(id) = restore_id
        && let Some(entry) = archived.iter().find(|entry| entry.id == id)
    {
        request_restore(app, entry);
    }
    if let Some(id) = forget_id {
        app.model.workspace_store.drop_archived_worktree(&id);
        app.model.workspace_store.save();
        app.ui.worktrees.restore_errors.remove(&id);
    }

    // Unregistered checkouts found on disk (for example created elsewhere).
    if let Some(listing) = listing.as_ref() {
        let unregistered: Vec<&WorktreeCheckout> = listing
            .checkouts
            .iter()
            .filter(|checkout| {
                !checkout.is_main
                    && !records
                        .iter()
                        .any(|record| paths_match(&record.path, &checkout.path))
            })
            .collect();
        if !unregistered.is_empty() {
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.add_space(16.0);
                widgets::section_label(ui, "Other checkouts", &p);
            });
            for checkout in unregistered {
                ui.add_space(4.0);
                truncated_line(
                    ui,
                    format!(
                        "{} · {}",
                        checkout.branch.as_deref().unwrap_or("detached"),
                        checkout.path
                    ),
                    theme::font_mono(theme::TEXT_MICRO),
                    p.fg_muted,
                    12.0,
                );
                right_actions(ui, |ui| {
                    if widgets::button_ex(
                        ui,
                        "Add to project",
                        None,
                        widgets::ButtonVariant::Ghost,
                        widgets::ButtonSize::Xs,
                        true,
                        &p,
                    )
                    .clicked()
                    {
                        register_checkout = Some(checkout.clone());
                    }
                });
            }
        }
    }
    if let Some(checkout) = register_checkout {
        let name = Path::new(&checkout.path)
            .file_name()
            .map(|name| name.to_string_lossy().to_string())
            .unwrap_or_else(|| "worktree".into());
        app.model.workspace_store.register_worktree(WorktreeRecord {
            id: String::new(),
            project_id: project_id.clone(),
            repo: root_text.clone(),
            name,
            path: checkout.path.clone(),
            branch: checkout.branch.unwrap_or_else(|| "detached".into()),
            base: None,
            created_branch: false,
            created_at: rchamber_app::now_ms(),
        });
        app.model.workspace_store.save();
    }

    // Per-project setup / teardown commands.
    ui.add_space(14.0);
    surfaces_hline(ui, &p);
    ui.add_space(8.0);
    let editing = app
        .ui
        .worktrees
        .commands_editor
        .as_ref()
        .is_some_and(|editor| editor.project_id == project_id);
    section_header(ui, &p, "Setup & teardown commands", |ui| {
        if widgets::button_ex(
            ui,
            if editing { "Close editor" } else { "Edit" },
            Some(Icon::Pencil),
            widgets::ButtonVariant::Ghost,
            widgets::ButtonSize::Xs,
            true,
            &p,
        )
        .clicked()
        {
            edit_commands = true;
        }
    });
    if edit_commands {
        if editing {
            app.ui.worktrees.commands_editor = None;
        } else {
            let commands = app.model.workspace_store.project_commands(&project_id);
            app.ui.worktrees.commands_editor = Some(CommandsEditor {
                project_id: project_id.clone(),
                setup: rchamber_app::worktree::command_lines_text(&commands.setup),
                teardown: rchamber_app::worktree::command_lines_text(&commands.teardown),
            });
        }
    }
    let editing = app
        .ui
        .worktrees
        .commands_editor
        .as_ref()
        .is_some_and(|editor| editor.project_id == project_id);
    if editing {
        if let Some(editor) = app.ui.worktrees.commands_editor.as_mut() {
            ui.horizontal(|ui| {
                ui.add_space(16.0);
                let field_width = (ui.available_width() - 12.0).max(120.0);
                ui.allocate_ui_with_layout(
                    egui::vec2(field_width, 0.0),
                    egui::Layout::top_down(egui::Align::Min),
                    |ui| {
                        ui.set_width(field_width);
                        ui.add(
                            egui::Label::new(
                                RichText::new(
                                    "Setup commands (one per line) — run when a worktree is created",
                                )
                                .font(theme::font(theme::TEXT_MICRO))
                                .color(p.fg_muted),
                            )
                            .wrap(),
                        );
                        widgets::textarea_ex(
                            ui,
                            &mut editor.setup,
                            "e.g. npm install",
                            true,
                            &p,
                            egui::Id::unique("worktree-setup-commands"),
                        );
                        ui.add(
                            egui::Label::new(
                                RichText::new(
                                    "Teardown commands (one per line) — run after a worktree is archived",
                                )
                                .font(theme::font(theme::TEXT_MICRO))
                                .color(p.fg_muted),
                            )
                            .wrap(),
                        );
                        widgets::textarea_ex(
                            ui,
                            &mut editor.teardown,
                            "e.g. docker compose down",
                            true,
                            &p,
                            egui::Id::unique("worktree-teardown-commands"),
                        );
                        ui.horizontal_wrapped(|ui| {
                            if widgets::primary_button(ui, "Save commands", None, &p).clicked() {
                                save_commands = true;
                            }
                            if widgets::ghost_button(ui, "Cancel", None, &p).clicked() {
                                cancel_commands = true;
                            }
                        });
                    },
                );
            });
        }
        ui.add_space(6.0);
    } else {
        let commands = app.model.workspace_store.project_commands(&project_id);
        let summary = if commands.is_empty() {
            "No setup or teardown commands configured for this project.".to_string()
        } else {
            format!(
                "{} setup · {} teardown command(s). Run in a visible terminal tab; flags are redacted in the audit log.",
                commands.setup.len(),
                commands.teardown.len()
            )
        };
        ui.horizontal(|ui| {
            ui.add_space(16.0);
            let width = (ui.available_width() - 4.0).max(80.0);
            ui.allocate_ui_with_layout(
                egui::vec2(width, 0.0),
                egui::Layout::top_down(egui::Align::Min),
                |ui| {
                    ui.set_width(width);
                    ui.add(
                        egui::Label::new(
                            RichText::new(summary)
                                .font(theme::font(theme::TEXT_META))
                                .color(p.fg_muted),
                        )
                        .wrap(),
                    );
                },
            );
        });
    }
    if save_commands && let Some(editor) = app.ui.worktrees.commands_editor.take() {
        app.model.workspace_store.set_project_commands(
            &editor.project_id,
            ProjectCommands {
                setup: rchamber_app::worktree::parse_command_lines(&editor.setup),
                teardown: rchamber_app::worktree::parse_command_lines(&editor.teardown),
            },
        );
        app.model.workspace_store.save();
        app.model
            .toast(ToastKind::Success, "Worktree commands saved");
    }
    if cancel_commands {
        app.ui.worktrees.commands_editor = None;
    }
    if open_dialog {
        open_create(app);
    }
    if open_new_session {
        open_for_new_session(app);
    }
}

fn surfaces_hline(ui: &mut Ui, p: &Palette) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(egui::vec2(width, 1.0), egui::Sense::hover());
    ui.painter().hline(
        rect.x_range(),
        rect.center().y,
        egui::Stroke::new(theme::HAIRLINE, p.border_soft),
    );
}

/// Renders the worktree dialog and dirty-archive confirmation modal.
pub fn show(ctx: &Context, app: &mut RustChamber) {
    if app.ui.worktrees.dirty_confirm.is_some() {
        dirty_confirm_modal(ctx, app);
    }
    if app.ui.worktrees.dialog.is_some() {
        dialog_modal(ctx, app);
    }
}

fn dialog_modal(ctx: &Context, app: &mut RustChamber) {
    let Some(mut dialog) = app.ui.worktrees.dialog.take() else {
        return;
    };
    let p = app.palette.clone();
    let id = egui::Id::unique("worktree-dialog");
    let title = dialog.title();
    let mut submit = false;
    let mut close = false;
    let mut error: Option<String> = None;
    let outcome = crate::overlay::Modal::new(id, title)
        .width(540.0)
        .escape(!dialog.busy)
        .show(ctx, |ui| {
            ui.label(
                RichText::new(title)
                    .font(theme::font_semibold(15.0))
                    .color(p.fg),
            );
            ui.label(
                RichText::new(format!("Repository: {}", dialog.repo))
                    .font(theme::font_mono(theme::TEXT_MICRO))
                    .color(p.fg_muted),
            );
            if let WorktreeDialogMode::MoveSession(session_id) = &dialog.mode {
                let busy = session_is_busy(app, session_id);
                let source = app
                    .model
                    .sessions
                    .iter()
                    .find(|session| &session.id == session_id)
                    .and_then(|session| session.directory().map(str::to_string))
                    .unwrap_or_else(|| dialog.repo.clone());
                if busy {
                    error = Some(
                        "The session is running. Wait for it to finish before moving it.".into(),
                    );
                }
                ui.label(
                    RichText::new(format!(
                        "The session will move to the new worktree. Its current folder ({source}) must have no uncommitted changes."
                    ))
                    .font(theme::font(theme::TEXT_META))
                    .color(p.fg_muted),
                );
            }
            ui.add_space(4.0);
            ui.label(
                RichText::new("Folder name")
                    .font(theme::font_medium(theme::TEXT_META))
                    .color(p.fg_muted),
            );
            let name_response = widgets::text_field(
                ui,
                &mut dialog.name,
                "e.g. feature-auth",
                &p,
                egui::Id::unique("worktree-name-field"),
            );
            if name_response.changed()
                && !dialog.attempted
                && dialog.branch.trim().is_empty()
            {
                let suggestion: String = dialog
                    .name
                    .trim()
                    .chars()
                    .map(|ch| if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '/') { ch } else { '-' })
                    .collect();
                if !suggestion.is_empty() {
                    dialog.branch = format!("wt/{suggestion}");
                }
            }
            if dialog.name.trim().is_empty() {
                ui.label(
                    RichText::new(format!(
                        "Folder: under {}",
                        dialog.root.trim()
                    ))
                    .font(theme::font_mono(theme::TEXT_MICRO))
                    .color(p.fg_muted),
                );
            } else {
                let preview = rchamber_git::worktree_path(
                    Path::new(&dialog.repo),
                    Some(Path::new(dialog.root.trim())),
                    dialog.name.trim(),
                );
                ui.label(
                    RichText::new(format!("Folder: {}", preview.display()))
                        .font(theme::font_mono(theme::TEXT_MICRO))
                        .color(p.fg_muted),
                );
            }
            ui.label(
                RichText::new("Worktree root")
                    .font(theme::font_medium(theme::TEXT_META))
                    .color(p.fg_muted),
            );
            widgets::text_field(
                ui,
                &mut dialog.root,
                "Default: sibling <repo>-worktrees folder",
                &p,
                egui::Id::unique("worktree-root-field"),
            );
            ui.add_space(4.0);
            let mut mode_index = usize::from(dialog.existing_branch);
            let switched = widgets::segmented(
                ui,
                &["Create a new branch", "Use an existing branch"],
                &mut mode_index,
                &p,
            );
            if switched {
                dialog.existing_branch = mode_index == 1;
                dialog.error = None;
                if dialog.existing_branch {
                    if !dialog.branches.iter().any(|branch| branch == &dialog.branch) {
                        dialog.branch.clear();
                    }
                } else if dialog.branch.starts_with("wt/")
                    || !dialog.branches.iter().any(|branch| branch == &dialog.branch)
                {
                    dialog.branch.clear();
                }
            }
            if dialog.existing_branch {
                ui.label(
                    RichText::new("Branch to check out")
                        .font(theme::font_medium(theme::TEXT_META))
                        .color(p.fg_muted),
                );
                if dialog.branches.is_empty() {
                    ui.label(
                        RichText::new("No local branches were reported yet.")
                            .font(theme::font(theme::TEXT_META))
                            .color(p.fg_muted),
                    );
                } else {
                    let options: Vec<(String, String)> = dialog
                        .branches
                        .iter()
                        .filter(|branch| {
                            !dialog.checkouts.iter().any(|checkout| {
                                checkout.branch.as_deref() == Some(branch.as_str())
                            })
                        })
                        .map(|branch| (branch.clone(), branch.clone()))
                        .collect();
                    if options.is_empty() {
                        ui.label(
                            RichText::new("Every local branch is already checked out in a worktree.")
                                .font(theme::font(theme::TEXT_META))
                                .color(p.warning_text),
                        );
                    }
                    widgets::select(
                        ui,
                        &mut dialog.branch,
                        &options,
                        "Pick a branch",
                        &p,
                    );
                }
            } else {
                ui.label(
                    RichText::new("New branch name")
                        .font(theme::font_medium(theme::TEXT_META))
                        .color(p.fg_muted),
                );
                widgets::text_field(
                    ui,
                    &mut dialog.branch,
                    "e.g. wt/feature-auth",
                    &p,
                    egui::Id::unique("worktree-branch-field"),
                );
                ui.label(
                    RichText::new("Base branch")
                        .font(theme::font_medium(theme::TEXT_META))
                        .color(p.fg_muted),
                );
                let mut options: Vec<(String, String)> = vec![(
                    String::new(),
                    format!(
                        "Current HEAD{}",
                        dialog
                            .checkouts
                            .first()
                            .and_then(|checkout| checkout.branch.as_deref())
                            .map(|branch| format!(" ({branch})"))
                            .unwrap_or_default()
                    ),
                )];
                for branch in &dialog.branches {
                    options.push((branch.clone(), branch.clone()));
                }
                let mut base_value = dialog.base.clone();
                if !base_value.is_empty()
                    && !dialog.branches.iter().any(|branch| branch == &base_value)
                {
                    options.push((base_value.clone(), base_value.clone()));
                }
                if dialog.listing_request.is_none() {
                    if widgets::select(ui, &mut base_value, &options, "Current HEAD", &p) {
                        dialog.base = base_value;
                    }
                } else {
                    ui.label(
                        RichText::new("Loading branches…")
                            .font(theme::font(theme::TEXT_META))
                            .color(p.fg_muted),
                    );
                }
            }
            if let Some(message) = dialog.error.clone().or(error.clone()) {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(message)
                        .font(theme::font_medium(theme::TEXT_META))
                        .color(p.error_text),
                );
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let enabled = !dialog.busy;
                if widgets::primary_button(
                    ui,
                    if dialog.busy {
                        "Creating…"
                    } else {
                        dialog.confirm_label()
                    },
                    Some(Icon::Branch),
                    &p,
                )
                .clicked()
                    && enabled
                {
                    submit = true;
                }
                if widgets::ghost_button(ui, "Cancel", None, &p).clicked() && !dialog.busy {
                    close = true;
                }
            });
        });

    if outcome.result.cancel_reason().is_some() && !dialog.busy {
        close = true;
    }
    if close {
        app.ui.worktrees.dialog = None;
        return;
    }
    if submit {
        dialog.attempted = true;
        dialog.error = None;
        let name = dialog.name.trim().to_string();
        let branch = dialog.branch.trim().to_string();
        let base = if dialog.existing_branch {
            String::new()
        } else {
            dialog.base.trim().to_string()
        };
        if let Err(message) = rchamber_git::validate_worktree_name(&name) {
            dialog.error = Some(message);
        } else if branch.is_empty() {
            dialog.error = Some(if dialog.existing_branch {
                "Pick a branch to check out.".into()
            } else {
                "Enter a branch name for the new branch.".into()
            });
        } else if !dialog.existing_branch
            && let Err(message) =
                rchamber_git::validate_branch_name(Path::new(&dialog.repo), &branch)
        {
            dialog.error = Some(message);
        } else if !dialog.existing_branch
            && base.is_empty()
            && dialog.branches.is_empty()
            && dialog.listing_request.is_some()
        {
            dialog.error = Some("Still loading branches. Try again in a moment.".into());
        } else {
            let registered = registered_names(app, &dialog.repo);
            if registered
                .iter()
                .any(|existing| existing.eq_ignore_ascii_case(&name))
            {
                dialog.error = Some(format!(
                    "A worktree named \"{name}\" is already registered for this repository."
                ));
            } else {
                let request_id = reserve_request();
                let root = if dialog.root.trim().is_empty() {
                    None
                } else {
                    Some(dialog.root.trim().to_string())
                };
                let move_from = match &dialog.mode {
                    WorktreeDialogMode::MoveSession(session_id) => app
                        .model
                        .sessions
                        .iter()
                        .find(|session| &session.id == session_id)
                        .and_then(|session| session.directory().map(str::to_string))
                        .or_else(|| Some(dialog.repo.clone())),
                    _ => None,
                };
                if let WorktreeDialogMode::MoveSession(session_id) = &dialog.mode {
                    if session_is_busy(app, session_id) {
                        dialog.error = Some(
                            "The session is running. Wait for it to finish before moving it."
                                .into(),
                        );
                    } else {
                        dialog.busy = true;
                        dialog.request_id = Some(request_id);
                        app.backend.send(Action::WorktreeCreate {
                            repo: dialog.repo.clone(),
                            name,
                            root,
                            branch,
                            existing_branch: dialog.existing_branch,
                            base: if dialog.existing_branch || base.is_empty() {
                                None
                            } else {
                                Some(base)
                            },
                            move_from,
                            request_id,
                        });
                    }
                } else {
                    dialog.busy = true;
                    dialog.request_id = Some(request_id);
                    app.backend.send(Action::WorktreeCreate {
                        repo: dialog.repo.clone(),
                        name,
                        root,
                        branch,
                        existing_branch: dialog.existing_branch,
                        base: if dialog.existing_branch || base.is_empty() {
                            None
                        } else {
                            Some(base)
                        },
                        move_from,
                        request_id,
                    });
                }
            }
        }
    }
    if app.ui.worktrees.dialog.is_none() {
        app.ui.worktrees.dialog = Some(dialog);
    }
}

fn dirty_confirm_modal(ctx: &Context, app: &mut RustChamber) {
    let Some(confirm) = app.ui.worktrees.dirty_confirm.clone() else {
        return;
    };
    let p = app.palette.clone();
    let id = egui::Id::unique("worktree-dirty-confirm");
    let mut remove = false;
    let mut cancel = false;
    let outcome = crate::overlay::Modal::new(id, "Remove worktree with uncommitted changes?")
        .width(480.0)
        .show(ctx, |ui| {
            ui.label(
                RichText::new("Remove worktree with uncommitted changes?")
                    .font(theme::font_semibold(15.0))
                    .color(p.fg),
            );
            ui.label(
                RichText::new(&confirm.message)
                    .font(theme::font_medium(theme::TEXT_UI_LABEL))
                    .color(p.warning_text),
            );
            ui.label(
                RichText::new(format!(
                    "Removing the worktree at {} with --force discards those uncommitted changes. The branch and archived session ids are kept.",
                    confirm.path
                ))
                .font(theme::font(theme::TEXT_META))
                .color(p.fg_muted),
            );
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if widgets::destructive_button(ui, "Remove anyway", Some(Icon::Trash), &p).clicked()
                {
                    remove = true;
                }
                if widgets::ghost_button(ui, "Cancel", None, &p).clicked() {
                    cancel = true;
                }
            });
        });
    if outcome.result.cancel_reason().is_some() {
        cancel = true;
    }
    if cancel {
        app.ui.worktrees.dirty_confirm = None;
        return;
    }
    if remove {
        app.ui.worktrees.dirty_confirm = None;
        let head_sha = app.ui.worktrees.dirty_head.remove(&confirm.path).flatten();
        request_archive(
            app,
            ArchiveRequest {
                record_id: confirm.record_id,
                project_id: confirm.project_id,
                repo: confirm.repo,
                path: confirm.path,
                force: true,
                head_sha,
            },
        );
    }
}

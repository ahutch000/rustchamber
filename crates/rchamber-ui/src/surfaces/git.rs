use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use eframe::egui::widgets::text_edit::TextEditState;
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, Id, Key, Layout, Margin, Rect, RichText,
    ScrollArea, Sense, Ui, Vec2,
};
use rchamber_api::models::ModelRef;
use rchamber_app::ToastKind;
use rchamber_app::format::{DiffLine, diff_line_style, relative_time, shorten_path};
use rchamber_git::journal::{JournalEntry, JournalStatus, JournalStore};
use rchamber_git::state::{CONFLICT_CONTEXT_LIMIT, OperationState, RepoOperation};
use rchamber_git::switch::{
    DirtySwitchPrompt, SwitchChoice, SwitchOutcome, SwitchPlan, apply_switch, plan_switch,
};
use rchamber_git::{
    Commit, FileDiff, FileStatus, GitError, IdentityProfile, LocalIdentity, MutationOutcome,
    Remote, ResetMode, StashEntry, Status,
};

use crate::app::RustChamber;
use crate::icons::{self, Icon};
use crate::surfaces::{self, PanelTab};
use crate::theme::{self, Palette};
use crate::widgets;

const FILE_ROW_HEIGHT: f32 = 32.0;
const COMMIT_ROW_HEIGHT: f32 = 52.0;
const PATCH_MAX_HEIGHT: f32 = 320.0;
const LOG_PAGE: usize = 20;
/// Opening the panel again only re-runs git reads when the cached snapshot is
/// older than this; the refresh button and every mutation still refresh at once.
const REOPEN_REFRESH_SECS: f64 = 3.0;
/// Uniform horizontal padding for every block inside the Git panel.
const GIT_PAD_X: f32 = 16.0;
/// Vertical space between blocks and between section headers and content.
const GIT_SECTION_GAP: f32 = 14.0;
const GIT_ROW_GAP: f32 = 8.0;

/// Runs `add` inside a column inset by [`GIT_PAD_X`] on both sides so no block
/// touches the panel edges. Uses a frame margin so the parent layout keeps its
/// natural vertical flow and height.
fn inset(ui: &mut Ui, add: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .inner_margin(Margin {
            left: GIT_PAD_X as i8,
            right: GIT_PAD_X as i8,
            top: 0,
            bottom: 0,
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum UpdateMode {
    Merge,
    Rebase,
}

impl UpdateMode {
    fn label(&self) -> &'static str {
        match self {
            Self::Merge => "merge",
            Self::Rebase => "rebase",
        }
    }
}

#[derive(Clone, Debug, Default)]
enum Dialog {
    #[default]
    None,
    Sync {
        error: Option<String>,
        dirty_files: Option<usize>,
    },
    Publish {
        remote: String,
        branch: String,
        set_upstream: bool,
        planned_remotes: Vec<String>,
        error: Option<String>,
    },
    StashPush {
        message: String,
        include_untracked: bool,
        error: Option<String>,
    },
    UpdateBranch {
        source: String,
        mode: UpdateMode,
        restore_stash: bool,
        error: Option<String>,
    },
    Revert {
        hash: String,
        subject: String,
        error: Option<String>,
    },
    CherryPick {
        hash: String,
        subject: String,
        error: Option<String>,
    },
    Reset {
        hash: String,
        subject: String,
        mode: ResetMode,
        typed: String,
        error: Option<String>,
    },
    BranchAt {
        hash: String,
        name: String,
        error: Option<String>,
    },
    DropStash {
        index: usize,
        message: String,
    },
    AbortOperation {
        operation: RepoOperation,
        error: Option<String>,
    },
    CreatePr {
        title: String,
        body: String,
        base: String,
        draft: bool,
        push_first: bool,
        unpushed: u32,
        error: Option<String>,
        request_id: Option<u64>,
    },
}

#[derive(Clone, Debug)]
enum DialogOutcome {
    None,
    Close,
    SyncNow,
    OpenStashForSync,
    CommitFirst,
    Publish {
        remote: String,
        branch: String,
        set_upstream: bool,
        planned_remotes: Vec<String>,
    },
    StashPush {
        message: String,
        include_untracked: bool,
    },
    UpdateBranch {
        source: String,
        mode: UpdateMode,
        restore_stash: bool,
    },
    Revert {
        hash: String,
    },
    CherryPick {
        hash: String,
    },
    Reset {
        hash: String,
        mode: ResetMode,
    },
    BranchAt {
        hash: String,
        name: String,
    },
    DropStash {
        index: usize,
    },
    Abort {
        operation: RepoOperation,
    },
    CreatePr {
        title: String,
        body: String,
        base: String,
        draft: bool,
        push_first: bool,
    },
}

#[derive(Clone, Default)]
struct GitState {
    start: String,
    root: Option<PathBuf>,
    loaded: bool,
    spin_until: f64,
    last_refresh: f64,
    pending_seq: u64,
    has_snapshot: bool,
    loading: bool,
    status: Status,
    branches: Vec<String>,
    commits: Vec<Commit>,
    diff: Vec<FileDiff>,
    selected: Option<(String, bool)>,
    message: String,
    new_branch: String,
    creating_branch: bool,
    confirm: Option<(String, bool)>,
    expanded_commit: Option<String>,
    error: Option<String>,
    log_limit: usize,
    branch_menu: bool,
    dialog: Dialog,
    stashes: Vec<StashEntry>,
    stashes_open: bool,
    operation: OperationState,
    conflict_selected: Option<String>,
    conflict_preview: String,
    journal_unresolved: Vec<JournalEntry>,
    journal_error: Option<String>,
    journal_notice: Option<String>,
    remotes: Vec<Remote>,
    credential_helper: bool,
    local_identity: Option<LocalIdentity>,
    draft_request: Option<u64>,
    draft_request_seq: u64,
    draft_previous: String,
    draft_model: String,
    draft_pending: bool,
    draft_highlights: Vec<String>,
    draft_notice: Option<String>,
    gitmoji_open: bool,
    gitmoji_search: String,
    gitmoji_index: usize,
    message_cursor: usize,
    pr_request: u64,
    pr_loading: bool,
}

#[derive(Default)]
struct Actions {
    refresh: bool,
    fetch: bool,
    push: bool,
    pull: bool,
    init: bool,
    commit: bool,
    commit_sync: bool,
    stage: Option<String>,
    unstage: Option<String>,
    stage_all: Vec<String>,
    unstage_all: Vec<String>,
    discard: Option<(String, bool)>,
    checkout: Option<String>,
    create_branch: Option<String>,
    open: Option<(String, bool)>,
    check_journal: bool,
    conflict_continue: bool,
    attach_conflicts: bool,
    stash_apply: Option<usize>,
    stash_pop: Option<usize>,
    draft_start: bool,
    draft_cancel: bool,
    pr_refresh: bool,
    identity_apply: bool,
    credential_toggle: bool,
    open_dialog: Option<Dialog>,
}

impl Actions {
    fn any(&self) -> bool {
        self.refresh
            || self.fetch
            || self.push
            || self.pull
            || self.init
            || self.commit
            || self.commit_sync
            || self.stage.is_some()
            || self.unstage.is_some()
            || !self.stage_all.is_empty()
            || !self.unstage_all.is_empty()
            || self.discard.is_some()
            || self.checkout.is_some()
            || self.create_branch.is_some()
            || self.open.is_some()
            || self.check_journal
            || self.conflict_continue
            || self.attach_conflicts
            || self.stash_apply.is_some()
            || self.stash_pop.is_some()
            || self.draft_start
            || self.draft_cancel
            || self.pr_refresh
            || self.identity_apply
            || self.credential_toggle
            || self.open_dialog.is_some()
    }
}

#[derive(Default)]
struct RowResult {
    open: bool,
    toggle_stage: bool,
    discard: bool,
}

fn visible_id() -> Id {
    Id::unique("rchamber-git-surface/visible")
}

fn refresh_flag_id() -> Id {
    Id::unique("rchamber-git-surface/refresh-requested")
}

pub fn request_refresh(ctx: &egui::Context) {
    ctx.data_mut(|data| data.insert_temp(refresh_flag_id(), true));
    ctx.request_repaint();
}

pub fn mark_hidden(ctx: &egui::Context) {
    if ctx
        .data(|data| data.get_temp::<bool>(visible_id()))
        .unwrap_or(false)
    {
        ctx.data_mut(|data| data.insert_temp(visible_id(), false));
    }
}

fn mark_visible_and_check_reopened(ctx: &egui::Context, loaded: bool) -> bool {
    let was_visible = ctx
        .data(|data| data.get_temp::<bool>(visible_id()))
        .unwrap_or(false);
    if !was_visible {
        ctx.data_mut(|data| data.insert_temp(visible_id(), true));
    }
    loaded && !was_visible
}

fn repo_key(root: &Path) -> String {
    std::fs::canonicalize(root)
        .unwrap_or_else(|_| root.to_path_buf())
        .to_string_lossy()
        .to_string()
}

fn short_hash(hash: &str) -> String {
    hash.chars().take(8).collect()
}

fn valid_branch_name(name: &str) -> bool {
    let name = name.trim();
    if name.is_empty()
        || name.starts_with('-')
        || name.starts_with('/')
        || name.ends_with('/')
        || name.ends_with('.')
        || name.ends_with(".lock")
        || name.contains("..")
        || name.contains("@{")
        || name.contains("//")
    {
        return false;
    }
    !name.chars().any(|character| {
        character.is_control()
            || character.is_whitespace()
            || matches!(character, '~' | '^' | ':' | '?' | '*' | '[' | '\\')
    })
}

fn split_upstream(upstream: &str, remotes: &[Remote]) -> Option<(String, String)> {
    for remote in remotes {
        if let Some(rest) = upstream.strip_prefix(&format!("{}/", remote.name)) {
            return Some((remote.name.clone(), rest.to_string()));
        }
    }
    upstream
        .split_once('/')
        .map(|(remote, branch)| (remote.to_string(), branch.to_string()))
}

fn identity_drifted(local: &LocalIdentity, profile: &IdentityProfile) -> bool {
    let name_matches = local.name.as_deref().map(str::trim) == Some(profile.name.trim());
    let email_matches = local.email.as_deref().map(str::trim) == Some(profile.email.trim());
    let signing_matches = local.gpgsign.unwrap_or(false) == profile.sign_commits;
    let key_matches = if profile.sign_commits {
        local.signing_key.as_deref().map(str::trim) == profile.signing_key_trimmed()
    } else {
        true
    };
    !(name_matches && email_matches && signing_matches && key_matches)
}

fn assignment_key(root: &Path) -> String {
    repo_key(root)
}

fn git_remote_for(remotes: &[Remote]) -> Option<(String, rchamber_app::github::GitHubRepo)> {
    let chosen = remotes
        .iter()
        .find(|remote| {
            remote.name == "origin"
                && rchamber_app::github::parse_github_remote(&remote.url).is_some()
        })
        .or_else(|| {
            remotes
                .iter()
                .find(|remote| rchamber_app::github::parse_github_remote(&remote.url).is_some())
        })?;
    Some((
        chosen.name.clone(),
        rchamber_app::github::parse_github_remote(&chosen.url)?,
    ))
}

fn begin_journal(
    root: &Path,
    op: &str,
    remote: Option<&str>,
    refspecs: &str,
) -> Result<(JournalStore, i64), String> {
    let store = JournalStore::open_default()
        .map_err(|error| format!("Could not open the Git operation journal: {error}"))?;
    let id = store
        .begin(&repo_key(root), remote, refspecs, op)
        .map_err(|error| format!("Could not record the operation in the Git journal: {error}"))?;
    Ok((store, id))
}

fn journaled_call<F>(
    root: &Path,
    op: &str,
    remote: Option<&str>,
    refspecs: &str,
    run: F,
) -> Result<(), String>
where
    F: FnOnce() -> Result<(), GitError>,
{
    let (store, id) = begin_journal(root, op, remote, refspecs)?;
    let result = run();
    match &result {
        Ok(()) => {
            let _ = store.finish(id, JournalStatus::Ok, None);
        }
        Err(error) => {
            let _ = store.finish(id, JournalStatus::Failed, Some(&error.to_string()));
        }
    }
    result.map_err(|error| error.to_string())
}

pub fn show(ui: &mut Ui, app: &mut RustChamber) {
    let p = app.palette.clone();
    let id = Id::unique("rchamber-git-surface");
    let now = ui.input(|input| input.time);
    let mut state = ui
        .data(|data| data.get_temp::<GitState>(id))
        .unwrap_or_default();
    let start = app.workspace_directory();
    take_snapshot(ui.ctx(), &mut state);
    let reopened = mark_visible_and_check_reopened(ui.ctx(), state.loaded);

    let forced_refresh = ui
        .ctx()
        .data_mut(|data| data.remove_temp::<bool>(refresh_flag_id()))
        .unwrap_or(false);
    if !state.loaded || state.start != start {
        load(ui.ctx(), &mut state, &start, now);
    } else if forced_refresh
        || (reopened
            && (state.last_refresh <= 0.0 || now - state.last_refresh > REOPEN_REFRESH_SECS))
    {
        spawn_refresh(ui.ctx(), &mut state, now);
    }

    sync_draft_event(&mut state, app);
    sync_pr_create_event(&mut state, app);

    let spinning = state.loading || now < state.spin_until;
    let mut actions = Actions::default();
    let mut close = false;
    let mut toggle_expanded = false;
    let expanded = app.ui.expanded;
    let tabs = [PanelTab::new("Git", Icon::Branch).active(true)];
    surfaces::panel_header(
        ui,
        &p,
        &tabs,
        |ui| {
            if state.root.is_some() {
                branch_controls(ui, &p, &mut state, &mut actions, spinning);
            }
        },
        |ui| {
            if surfaces::close_button(ui, &p).clicked() {
                close = true;
            }
            if surfaces::expand_button(ui, &p, expanded).clicked() {
                toggle_expanded = true;
            }
        },
    );
    if close {
        app.ui.context_open = false;
    }
    if toggle_expanded {
        app.ui.expanded = !app.ui.expanded;
    }
    if spinning {
        ui.ctx()
            .request_repaint_after(std::time::Duration::from_millis(50));
    }
    let ssh_connection = app
        .model
        .connections
        .active_connection()
        .is_some_and(|connection| connection.is_ssh());
    if ssh_connection {
        ui.add_space(24.0);
        ui.vertical_centered(|ui| {
            icons::icon(ui, Icon::Server, 26.0, p.fg_muted);
            ui.add_space(10.0);
            ui.label(
                RichText::new("Git operations are local-only")
                    .font(theme::font_semibold(14.0))
                    .color(p.fg),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new("This window is connected to an SSH server. Switch to a local connection to use the Git panel.")
                    .font(theme::font(12.5))
                    .color(p.fg_muted),
            );
        });
        ui.data_mut(|data| data.insert_temp(id, state));
        return;
    }
    if state.root.is_some() && !state.has_snapshot {
        ui.add_space(28.0);
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.add(egui::Spinner::new().size(14.0));
            ui.label(
                RichText::new("Loading repository…")
                    .font(theme::font(12.5))
                    .color(p.fg_muted),
            );
            if !state.loading && widgets::ghost_button(ui, "Try again", None, &p).clicked() {
                actions.refresh = true;
            }
        });
        let acted = actions.any();
        apply(ui.ctx(), &mut state, app, actions, now);
        if acted {
            ui.ctx().request_repaint();
        }
        ui.data_mut(|data| data.insert_temp(id, state));
        return;
    }
    if state.root.is_some() {
        state_row(ui, &p, &state);
        if state.operation.in_progress() || state.operation.has_conflicts() {
            conflict_banner(ui, &p, &mut state, &mut actions, app);
        }
        journal_banner(ui, &p, &mut state, &mut actions, app);
        repo_toolbar(ui, &p, &mut state, &mut actions, app);
        if app.model.connections.active_connection().is_none() || !ssh_connection {
            identity_row(ui, &p, &mut state, &mut actions, app);
        }
        if state.creating_branch {
            branch_input_row(ui, &p, &mut state, &mut actions);
        }
    }

    let scroll_salt = format!("git-scroll-{}", state.start);
    ScrollArea::vertical()
        .id_salt(scroll_salt)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            if state.root.is_none() {
                empty_state(ui, &p, &state, &mut actions);
                return;
            }
            if let Some(error) = state.error.clone() {
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.add_space(12.0);
                    ui.vertical(|ui| {
                        ui.set_width((ui.available_width() - 12.0).max(80.0));
                        if surfaces::error_banner(ui, &p, &error, "Retry") {
                            actions.refresh = true;
                        }
                    });
                });
            }
            if state.operation.in_progress() || state.operation.has_conflicts() {
                conflict_section(ui, &p, &mut state, &mut actions, app);
            }
            changes(ui, &p, &mut state, &mut actions);
            commit_box(ui, &p, &mut state, &mut actions, app);
            stashes_section(ui, &p, &mut state, &mut actions, app);
            if let Some(root) = state.root.as_ref() {
                let root = root.to_string_lossy().to_string();
                crate::worktrees::panel_section(ui, app, &root);
            }
            history(ui, &p, &mut state, &mut actions);
            pull_request_card(ui, &p, &mut state, &mut actions, app);
            ui.add_space(16.0);
        });

    show_dialog(ui.ctx(), &p, &mut state, app, &mut actions, now);

    let acted = actions.any();
    apply(ui.ctx(), &mut state, app, actions, now);
    if acted {
        ui.ctx().request_repaint();
    }
    ui.data_mut(|data| data.insert_temp(id, state));
}

#[derive(Default)]
struct GitSnapshot {
    root: Option<PathBuf>,
    error: Option<String>,
    status: Status,
    branches: Vec<String>,
    commits: Vec<Commit>,
    remotes: Vec<Remote>,
    stashes: Vec<StashEntry>,
    operation: OperationState,
    local_identity: Option<LocalIdentity>,
    credential_helper: bool,
    journal_unresolved: Vec<JournalEntry>,
    journal_error: Option<String>,
    conflict_selected: Option<String>,
    conflict_preview: String,
    diff: Vec<FileDiff>,
    selected: Option<(String, bool)>,
}

struct GitSnapshotResult {
    seq: u64,
    snapshot: GitSnapshot,
}

type GitSnapshotSlot = Arc<Mutex<Option<GitSnapshotResult>>>;

fn snapshot_slot(ctx: &egui::Context) -> GitSnapshotSlot {
    let slot_id = Id::unique("rchamber-git-surface/snapshot-slot");
    if let Some(slot) = ctx.data(|data| data.get_temp::<GitSnapshotSlot>(slot_id)) {
        return slot;
    }
    let slot: GitSnapshotSlot = Arc::new(Mutex::new(None));
    ctx.data_mut(|data| data.insert_temp(slot_id, slot.clone()));
    slot
}

/// All blocking git and journal reads for one snapshot. Runs on a worker
/// thread, never on the UI thread.
fn compute_snapshot(
    root: PathBuf,
    selected: Option<(String, bool)>,
    log_limit: usize,
    previous_conflict: Option<String>,
) -> GitSnapshot {
    let mut snapshot = GitSnapshot {
        root: Some(root.clone()),
        ..GitSnapshot::default()
    };
    match rchamber_git::status(&root) {
        Ok(status) => {
            snapshot.status = status;
            snapshot.error = None;
        }
        Err(error) => snapshot.error = Some(error.to_string()),
    }
    snapshot.branches = rchamber_git::branches(&root).unwrap_or_default();
    snapshot.commits = rchamber_git::log(&root, log_limit.max(LOG_PAGE)).unwrap_or_default();
    snapshot.remotes = rchamber_git::remotes(&root).unwrap_or_default();
    snapshot.stashes = rchamber_git::stash::list(&root).unwrap_or_default();
    snapshot.operation = rchamber_git::state::detect(&root).unwrap_or_default();
    snapshot.local_identity = rchamber_git::identity::read_local(&root).ok();
    snapshot.credential_helper = rchamber_git::credential_helper_enabled(&root).unwrap_or(false);
    let mut conflict_selected =
        previous_conflict.filter(|path| snapshot.operation.conflicted.contains(path));
    if conflict_selected.is_none() {
        conflict_selected = snapshot.operation.conflicted.first().cloned();
    }
    if let Some(path) = conflict_selected.as_deref() {
        snapshot.conflict_preview =
            rchamber_git::state::conflict_patch(&root, path, 16 * 1024).unwrap_or_default();
    }
    snapshot.conflict_selected = conflict_selected;
    let key = repo_key(&root);
    match JournalStore::open_default() {
        Ok(store) => {
            snapshot.journal_unresolved = store.unresolved_for(&key).unwrap_or_default();
            snapshot.journal_error = None;
        }
        Err(error) => snapshot.journal_error = Some(error),
    }
    if let Some((path, staged)) = selected {
        let present = snapshot.status.files.iter().any(|file| {
            file.path == path
                && if staged {
                    file.staged
                } else {
                    file.has_worktree_changes()
                }
        });
        if present {
            snapshot.diff = rchamber_git::diff(&root, Some(&path), staged, 3).unwrap_or_default();
            snapshot.selected = Some((path, staged));
        }
    }
    snapshot
}

fn apply_snapshot(state: &mut GitState, snapshot: GitSnapshot) {
    state.root = snapshot.root;
    state.error = snapshot.error;
    state.status = snapshot.status;
    state.branches = snapshot.branches;
    state.commits = snapshot.commits;
    state.remotes = snapshot.remotes;
    state.stashes = snapshot.stashes;
    state.operation = snapshot.operation;
    state.local_identity = snapshot.local_identity;
    state.credential_helper = snapshot.credential_helper;
    state.journal_unresolved = snapshot.journal_unresolved;
    state.journal_error = snapshot.journal_error;
    state.conflict_selected = snapshot.conflict_selected;
    state.conflict_preview = snapshot.conflict_preview;
    state.diff = snapshot.diff;
    state.selected = snapshot.selected;
    state.has_snapshot = true;
    state.loading = false;
}

/// Starts a background snapshot read and returns immediately so opening or
/// refreshing the panel never blocks the UI thread.
fn spawn_refresh(ctx: &egui::Context, state: &mut GitState, now: f64) {
    state.spin_until = now + 0.6;
    state.last_refresh = now;
    state.loading = true;
    state.pending_seq = state.pending_seq.wrapping_add(1);
    let seq = state.pending_seq;
    let Some(root) = state.root.clone() else {
        state.loading = false;
        return;
    };
    let slot = snapshot_slot(ctx);
    let selected = state.selected.clone();
    let log_limit = state.log_limit.max(LOG_PAGE);
    let conflict_selected = state.conflict_selected.clone();
    let repaint = ctx.clone();
    let spawned = std::thread::Builder::new()
        .name("rchamber-git-snapshot".into())
        .spawn(move || {
            let snapshot = compute_snapshot(root, selected, log_limit, conflict_selected);
            if let Ok(mut guard) = slot.lock() {
                *guard = Some(GitSnapshotResult { seq, snapshot });
            }
            repaint.request_repaint();
        });
    if spawned.is_err() {
        state.loading = false;
        state.spin_until = 0.0;
    }
}

fn take_snapshot(ctx: &egui::Context, state: &mut GitState) {
    let slot = snapshot_slot(ctx);
    let result = slot.lock().ok().and_then(|mut guard| guard.take());
    if let Some(result) = result
        && result.seq == state.pending_seq
    {
        apply_snapshot(state, result.snapshot);
    }
}

fn load(ctx: &egui::Context, state: &mut GitState, start: &str, now: f64) {
    state.start = start.to_string();
    state.loaded = true;
    state.has_snapshot = false;
    state.loading = false;
    state.last_refresh = 0.0;
    state.error = None;
    state.status = Status::default();
    state.branches.clear();
    state.commits.clear();
    state.diff.clear();
    state.selected = None;
    state.confirm = None;
    state.expanded_commit = None;
    state.log_limit = LOG_PAGE;
    state.dialog = Dialog::None;
    state.stashes.clear();
    state.stashes_open = false;
    state.operation = OperationState::default();
    state.conflict_selected = None;
    state.conflict_preview.clear();
    state.journal_unresolved.clear();
    state.journal_error = None;
    state.journal_notice = None;
    state.credential_helper = false;
    state.local_identity = None;
    state.draft_request = None;
    state.draft_pending = false;
    state.draft_highlights.clear();
    state.draft_notice = None;
    state.draft_previous.clear();
    state.gitmoji_open = false;
    state.gitmoji_search.clear();
    state.gitmoji_index = 0;
    state.message_cursor = 0;
    state.pr_loading = false;
    state.root = rchamber_git::discover(Path::new(start));
    if state.root.is_some() {
        spawn_refresh(ctx, state, now);
    }
}

fn sync_draft_event(state: &mut GitState, app: &mut RustChamber) {
    if !state.draft_pending {
        return;
    }
    let Some(request_id) = state.draft_request else {
        return;
    };
    if app.model.commit_draft.request_id != request_id
        || app.model.commit_draft.workspace != state.start
    {
        return;
    }
    let Some(result) = app.model.commit_draft.result.clone() else {
        return;
    };
    match result {
        Ok(draft) => {
            state.message = draft.to_message();
            state.draft_highlights = draft.highlights;
            let truncated = app.model.commit_draft.truncated;
            state.draft_notice = Some(if truncated {
                format!(
                    "Draft from {}. The staged diff was larger than 32 KiB and was truncated before sending; only the visible part was described.",
                    state.draft_model
                )
            } else {
                format!(
                    "Draft from {} — use the highlight chips to add bullets.",
                    state.draft_model
                )
            });
        }
        Err(error) => {
            state.message = state.draft_previous.clone();
            state.draft_notice = None;
            app.model.toast(
                ToastKind::Error,
                format!("Could not draft a commit message: {error}"),
            );
        }
    }
    state.draft_pending = false;
    state.draft_request = None;
}

fn sync_pr_create_event(state: &mut GitState, app: &mut RustChamber) {
    let Dialog::CreatePr {
        request_id: Some(request_id),
        ..
    } = &state.dialog
    else {
        return;
    };
    let request_id = *request_id;
    let Some((result_id, result)) = app.model.github.create_result.clone() else {
        return;
    };
    if result_id != request_id {
        return;
    }
    match result {
        Ok(_) => {
            state.dialog = Dialog::None;
            state.pr_loading = false;
        }
        Err(error) => {
            if let Dialog::CreatePr {
                error: slot,
                request_id: slot_id,
                ..
            } = &mut state.dialog
            {
                *slot = Some(error);
                *slot_id = None;
            }
        }
    }
}

fn branch_controls(
    ui: &mut Ui,
    p: &Palette,
    state: &mut GitState,
    actions: &mut Actions,
    _spinning: bool,
) {
    let current = state.status.branch.clone();
    let upstream = state.status.upstream.clone();
    let can_pull = upstream.is_some();
    let can_push = upstream.is_some() && !state.commits.is_empty();
    let mut names = state.branches.clone();
    if let Some(current) = current.as_ref()
        && !names.iter().any(|name| name == current)
    {
        names.push(current.clone());
        names.sort();
    }
    let label = current.clone().unwrap_or_else(|| "detached".to_string());

    let available = ui.available_width();
    let compact = available < 280.0;
    let controls = if compact {
        2.0 * 28.0 + 2.0 * 4.0
    } else {
        3.0 * 28.0 + 2.0 * 22.0 + 5.0 * 4.0
    };
    let label_width = ui
        .painter()
        .layout_no_wrap(label.clone(), theme::font(13.0), p.fg)
        .size()
        .x;
    let width = (label_width + 58.0)
        .clamp(72.0, 168.0)
        .min((available - controls).max(72.0));
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 28.0), Sense::click());
    let hover = crate::motion::hover_fade(ui, response.id.with("hover"), response.hovered());
    if hover > 0.001 {
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(theme::radius::MD),
            p.hover.gamma_multiply(hover),
        );
    }
    icons::paint(
        ui,
        Icon::Branch,
        Rect::from_center_size(
            egui::Pos2::new(rect.left() + 12.0, rect.center().y),
            Vec2::splat(14.0),
        ),
        p.fg_muted,
    );
    let galley = surfaces::truncated_galley(
        ui,
        label,
        theme::font(13.0),
        p.fg,
        (rect.width() - 58.0).max(20.0),
    );
    ui.painter().galley(
        egui::Pos2::new(rect.left() + 24.0, rect.center().y - galley.size().y * 0.5),
        galley,
        p.fg,
    );
    if upstream.is_some() {
        let ahead = state.status.ahead;
        let behind = state.status.behind;
        if ahead > 0 || behind > 0 {
            ui.painter().text(
                egui::Pos2::new(rect.right() - 30.0, rect.center().y),
                Align2::RIGHT_CENTER,
                format!("{behind}↓ {ahead}↑"),
                theme::font(11.0),
                p.fg_muted,
            );
        }
    }
    icons::paint(
        ui,
        Icon::ChevronDown,
        Rect::from_center_size(
            egui::Pos2::new(rect.right() - 11.0, rect.center().y),
            Vec2::splat(12.0),
        ),
        p.fg_muted,
    );
    let mut branch_menu = state.branch_menu;
    let mut close_menu = false;
    egui::Popup::from_response(&response)
        .id(Id::unique("git-branch-menu"))
        .open_bool(&mut branch_menu)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .frame(crate::theme::popover_frame(p))
        .gap(4.0)
        .show(|ui| {
            ui.set_width(220.0);
            ui.spacing_mut().item_spacing.y = 2.0;
            widgets::section_label(ui, "Branches", p);
            ui.add_space(2.0);
            for name in &names {
                let selected = current.as_deref() == Some(name.as_str());
                let response = widgets::menu_item(ui, name, Some(Icon::Branch), None, p);
                if response.clicked() && !selected {
                    actions.checkout = Some(name.clone());
                    close_menu = true;
                }
                if selected {
                    icons::paint(
                        ui,
                        Icon::Check,
                        Rect::from_center_size(
                            egui::Pos2::new(response.rect.right() - 14.0, response.rect.center().y),
                            Vec2::splat(12.0),
                        ),
                        p.primary,
                    );
                }
            }
            if names.is_empty() {
                ui.label(
                    RichText::new("No branches")
                        .font(theme::font(12.5))
                        .color(p.fg_muted),
                );
            }
            ui.add_space(4.0);
            surfaces::hairline(ui, p);
            ui.add_space(2.0);
            if widgets::menu_item(ui, "Sync with upstream…", Some(Icon::Refresh), None, p).clicked()
            {
                actions.open_dialog = Some(open_sync_dialog(state));
                close_menu = true;
            }
            if widgets::menu_item(ui, "Publish branch…", Some(Icon::Upload), None, p).clicked() {
                actions.open_dialog = Some(open_publish_dialog(state));
                close_menu = true;
            }
            if widgets::menu_item(ui, "Update branch from…", Some(Icon::ArrowDown), None, p)
                .clicked()
            {
                actions.open_dialog = Some(Dialog::UpdateBranch {
                    source: state
                        .branches
                        .iter()
                        .find(|branch| Some(branch.as_str()) != current.as_deref())
                        .cloned()
                        .unwrap_or_default(),
                    mode: UpdateMode::Merge,
                    restore_stash: true,
                    error: None,
                });
                close_menu = true;
            }
            if widgets::menu_item(
                ui,
                "Create pull request…",
                Some(Icon::GitPullRequest),
                None,
                p,
            )
            .clicked()
            {
                actions.open_dialog = Some(open_create_pr_dialog(state));
                close_menu = true;
            }
        });
    state.branch_menu = branch_menu && !close_menu;

    if !compact && surfaces::mini_icon_button(ui, p, Icon::Plus, "New branch").clicked() {
        state.creating_branch = !state.creating_branch;
        if !state.creating_branch {
            state.new_branch.clear();
        }
    }
    if !compact && surfaces::mini_icon_button(ui, p, Icon::Refresh, "Fetch all remotes").clicked() {
        actions.fetch = true;
    }
    if surfaces::panel_action(ui, p, Icon::ArrowDown, can_pull, "Pull from upstream").clicked() {
        actions.pull = true;
    }
    if surfaces::panel_action(ui, p, Icon::ArrowUp, can_push, "Push to upstream").clicked() {
        actions.push = true;
    }
}

fn open_sync_dialog(state: &GitState) -> Dialog {
    let dirty_files = (!state.status.is_clean()).then_some(state.status.files.len());
    Dialog::Sync {
        error: None,
        dirty_files,
    }
}

fn open_publish_dialog(state: &GitState) -> Dialog {
    let planned_remotes = state
        .remotes
        .iter()
        .map(|remote| remote.name.clone())
        .collect();
    let remote = state
        .remotes
        .iter()
        .find(|remote| remote.name == "origin")
        .or_else(|| state.remotes.first())
        .map(|remote| remote.name.clone())
        .unwrap_or_default();
    let branch = state.status.branch.clone().unwrap_or_default();
    Dialog::Publish {
        remote,
        branch,
        set_upstream: true,
        planned_remotes,
        error: None,
    }
}

fn open_create_pr_dialog(state: &GitState) -> Dialog {
    let base = if state.branches.iter().any(|branch| branch == "main") {
        "main".to_string()
    } else if state.branches.iter().any(|branch| branch == "master") {
        "master".to_string()
    } else {
        state
            .status
            .upstream
            .as_deref()
            .and_then(|upstream| split_upstream(upstream, &state.remotes))
            .map(|(_, branch)| branch)
            .unwrap_or_default()
    };
    let unpushed = if state.status.upstream.is_some() {
        state.status.ahead
    } else {
        state.commits.len() as u32
    };
    Dialog::CreatePr {
        title: String::new(),
        body: String::new(),
        base,
        draft: false,
        push_first: unpushed > 0,
        unpushed,
        error: None,
        request_id: None,
    }
}

fn state_row(ui: &mut Ui, p: &Palette, state: &GitState) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 46.0), Sense::hover());
    let repo = state
        .root
        .as_ref()
        .and_then(|root| root.file_name())
        .map(|name| name.to_string_lossy().to_string())
        .unwrap_or_else(|| "repository".to_string());
    icons::paint(
        ui,
        Icon::Folder,
        Rect::from_center_size(
            egui::Pos2::new(rect.left() + GIT_PAD_X + 7.0, rect.center().y),
            Vec2::splat(14.0),
        ),
        p.fg_muted,
    );
    let metrics_font = theme::font(12.5);
    let additions: u32 = state.status.files.iter().map(|file| file.additions).sum();
    let deletions: u32 = status_deletions(state);
    let added = format!("+{additions}");
    let removed = format!("−{deletions}");
    let removed_width = ui
        .painter()
        .layout_no_wrap(removed.clone(), metrics_font.clone(), p.red)
        .size()
        .x;
    let metrics_width = removed_width
        + ui.painter()
            .layout_no_wrap(added.clone(), metrics_font.clone(), p.green)
            .size()
            .x
        + 10.0;
    ui.painter().text(
        egui::Pos2::new(rect.right() - GIT_PAD_X, rect.center().y),
        Align2::RIGHT_CENTER,
        removed,
        metrics_font.clone(),
        p.red,
    );
    ui.painter().text(
        egui::Pos2::new(
            rect.right() - GIT_PAD_X - removed_width - 10.0,
            rect.center().y,
        ),
        Align2::RIGHT_CENTER,
        added,
        metrics_font,
        p.green,
    );
    let name_left = rect.left() + GIT_PAD_X + 22.0;
    let text_right = rect.right() - GIT_PAD_X - metrics_width - 10.0;
    let max_name = ((text_right - name_left).max(40.0) * 0.42).clamp(30.0, 160.0);
    let repo_galley = surfaces::truncated_galley(ui, repo, theme::font(12.5), p.fg_muted, max_name);
    let repo_width = repo_galley.size().x;
    ui.painter().galley(
        egui::Pos2::new(name_left, rect.center().y - repo_galley.size().y * 0.5),
        repo_galley,
        p.fg_muted,
    );
    if let Some(upstream) = state.status.upstream.as_deref() {
        let ahead = state.status.ahead;
        let behind = state.status.behind;
        let label = if ahead > 0 || behind > 0 {
            format!("{upstream} · {behind}↓ {ahead}↑")
        } else {
            format!("{upstream} · synced")
        };
        let upstream_left = name_left + repo_width + 12.0;
        let max_upstream = (text_right - upstream_left).max(40.0);
        let galley =
            surfaces::truncated_galley(ui, label, theme::font(12.0), p.fg_muted, max_upstream);
        ui.painter().galley(
            egui::Pos2::new(upstream_left, rect.center().y - galley.size().y * 0.5),
            galley,
            p.fg_muted,
        );
    }
    surfaces::hairline(ui, p);
}

fn status_deletions(state: &GitState) -> u32 {
    state.status.files.iter().map(|file| file.deletions).sum()
}

fn journal_banner(
    ui: &mut Ui,
    p: &Palette,
    state: &mut GitState,
    actions: &mut Actions,
    app: &RustChamber,
) {
    let _ = app;
    if state.journal_unresolved.is_empty() && state.journal_error.is_none() {
        if let Some(notice) = state.journal_notice.as_deref() {
            ui.horizontal(|ui| {
                ui.add_space(12.0);
                ui.label(
                    RichText::new(notice)
                        .font(theme::font(12.0))
                        .color(p.fg_muted),
                );
            });
        }
        return;
    }
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        ui.vertical(|ui| {
            ui.set_width((ui.available_width() - 12.0).max(120.0));
            egui::Frame::new()
                .fill(p.status_bg(p.warning_text))
                .corner_radius(theme::radius::MD)
                .inner_margin(Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    if let Some(error) = state.journal_error.as_deref() {
                        ui.label(
                            RichText::new(format!("Git journal unavailable: {error}"))
                                .font(theme::font(12.0))
                                .color(p.status_text(p.warning_text)),
                        );
                        return;
                    }
                    ui.horizontal(|ui| {
                        icons::icon(ui, Icon::Warning, 13.0, p.status_text(p.warning_text));
                        ui.label(
                            RichText::new("A previous network operation has an unknown outcome")
                                .font(theme::font_medium(12.5))
                                .color(p.status_text(p.warning_text)),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if widgets::button(
                                ui,
                                "Check again",
                                Some(Icon::Refresh),
                                widgets::ButtonVariant::Outline,
                                widgets::ButtonSize::Xs,
                                p,
                            )
                            .clicked()
                            {
                                actions.check_journal = true;
                            }
                        });
                    });
                    for entry in state.journal_unresolved.iter().take(3) {
                        let remote = entry.remote.as_deref().unwrap_or("no remote");
                        let when = relative_time(entry.started_at as f64);
                        ui.label(
                            RichText::new(format!(
                                "{} {} · {} · {} — outcome unknown{}",
                                entry.op,
                                remote,
                                if entry.refspecs.is_empty() { "—" } else { entry.refspecs.as_str() },
                                when,
                                entry
                                    .detail
                                    .as_deref()
                                    .map(|detail| format!(" ({detail})"))
                                    .unwrap_or_default()
                            ))
                            .font(theme::font(11.5))
                            .color(p.status_text(p.warning_text)),
                        );
                    }
                    ui.label(
                        RichText::new("RustChamber will not retry automatically. Check again only reads the remote state.")
                            .font(theme::font(11.5))
                            .color(p.fg_muted),
                    );
                    if let Some(notice) = state.journal_notice.as_deref() {
                        ui.label(
                            RichText::new(notice)
                                .font(theme::font(11.5))
                                .color(p.fg_muted),
                        );
                    }
                });
        });
    });
    ui.add_space(4.0);
}

fn conflict_banner(
    ui: &mut Ui,
    p: &Palette,
    state: &mut GitState,
    actions: &mut Actions,
    app: &RustChamber,
) {
    let _ = app;
    let Some(title) = state.operation.banner() else {
        return;
    };
    let can_continue = rchamber_git::state::can_continue(&state.operation);
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        ui.vertical(|ui| {
            ui.set_width((ui.available_width() - 12.0).max(120.0));
            let tone = if state.operation.has_conflicts() {
                p.red
            } else {
                p.green
            };
            egui::Frame::new()
                .fill(p.status_bg(tone))
                .corner_radius(theme::radius::MD)
                .inner_margin(Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        icons::icon(ui, Icon::Warning, 13.0, p.status_text(tone));
                        ui.label(
                            RichText::new(title)
                                .font(theme::font_medium(12.5))
                                .color(p.status_text(tone)),
                        );
                    });
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        let continue_button = widgets::button_ex(
                            ui,
                            "Continue",
                            Some(Icon::Check),
                            widgets::ButtonVariant::Primary,
                            widgets::ButtonSize::Xs,
                            can_continue,
                            p,
                        );
                        let continue_button = if can_continue {
                            continue_button.on_hover_text("Continue the operation")
                        } else {
                            continue_button.on_hover_text("Resolve and stage every conflicted file first")
                        };
                        if continue_button.clicked() && can_continue {
                            actions.conflict_continue = true;
                        }
                        if let Some(operation) = state.operation.operation
                            && widgets::button(
                                ui,
                                "Abort",
                                Some(Icon::Close),
                                widgets::ButtonVariant::Outline,
                                widgets::ButtonSize::Xs,
                                p,
                            )
                            .clicked()
                        {
                            actions.open_dialog = Some(Dialog::AbortOperation {
                                operation,
                                error: None,
                            });
                        }
                        if widgets::button(
                            ui,
                            "Resolve with AI",
                            Some(Icon::Spark),
                            widgets::ButtonVariant::Outline,
                            widgets::ButtonSize::Xs,
                            p,
                        )
                        .on_hover_text("Attach conflicted paths and conflict hunks to the composer (never sent automatically)")
                        .clicked()
                        {
                            actions.attach_conflicts = true;
                        }
                    });
                });
        });
    });
    ui.add_space(4.0);
}

fn conflict_section(
    ui: &mut Ui,
    p: &Palette,
    state: &mut GitState,
    actions: &mut Actions,
    app: &RustChamber,
) {
    let _ = actions;
    let _ = app;
    let Some(title) = state.operation.banner() else {
        return;
    };
    ui.add_space(10.0);
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        surfaces::section_label(ui, "Conflicts", p);
        ui.label(
            RichText::new(title)
                .font(theme::font(12.0))
                .color(p.fg_muted),
        );
    });
    ui.add_space(4.0);
    if state.operation.conflicted.is_empty() {
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.label(
                RichText::new("All conflicts are resolved and staged. Continue when ready.")
                    .font(theme::font(12.0))
                    .color(p.green),
            );
        });
        ui.add_space(6.0);
        return;
    }
    let conflicts = state.operation.conflicted.clone();
    for path in &conflicts {
        let selected = state.conflict_selected.as_deref() == Some(path.as_str());
        let (rect, response) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 28.0), Sense::click());
        if selected {
            ui.painter()
                .rect_filled(rect, 0.0, theme::scale_alpha(p.selection, 0.5));
        } else if response.hovered() {
            ui.painter().rect_filled(rect, 0.0, p.hover);
        }
        icons::paint(
            ui,
            Icon::Warning,
            Rect::from_center_size(
                egui::Pos2::new(rect.left() + 22.0, rect.center().y),
                Vec2::splat(12.0),
            ),
            p.red,
        );
        let galley = surfaces::truncated_galley(
            ui,
            path.clone(),
            theme::font_mono(12.0),
            p.fg,
            (rect.width() - 40.0).max(40.0),
        );
        ui.painter().galley(
            egui::Pos2::new(rect.left() + 34.0, rect.center().y - galley.size().y * 0.5),
            galley,
            p.fg,
        );
        if response.clicked() && !selected {
            state.conflict_selected = Some(path.clone());
            if let Some(root) = state.root.as_deref() {
                state.conflict_preview =
                    rchamber_git::state::conflict_patch(root, path, 16 * 1024).unwrap_or_default();
            }
        }
    }
    if !state.conflict_preview.trim().is_empty() {
        ui.horizontal(|ui| {
            ui.add_space(20.0);
            ui.vertical(|ui| {
                ui.set_width((ui.available_width() - 24.0).max(120.0));
                patch_view(
                    ui,
                    p,
                    &[FileDiff {
                        file: state.conflict_selected.clone().unwrap_or_default(),
                        patch: state.conflict_preview.clone(),
                        ..FileDiff::default()
                    }],
                );
            });
        });
    }
    ui.add_space(4.0);
    surfaces::hairline(ui, p);
}

fn repo_toolbar(
    ui: &mut Ui,
    p: &Palette,
    state: &mut GitState,
    actions: &mut Actions,
    app: &RustChamber,
) {
    let _ = app;
    ui.add_space(GIT_ROW_GAP);
    inset(ui, |ui| {
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
        ui.horizontal_wrapped(|ui| {
            let busy = state.operation.in_progress();
            if widgets::button_ex(
                ui,
                "Sync",
                Some(Icon::Refresh),
                widgets::ButtonVariant::Outline,
                widgets::ButtonSize::Xs,
                !busy,
                p,
            )
            .on_hover_text("Fetch, pull with rebase, then push (clean tree only)")
            .clicked()
                && !busy
            {
                actions.open_dialog = Some(open_sync_dialog(state));
            }
            if widgets::button_ex(
                ui,
                "Publish…",
                Some(Icon::Upload),
                widgets::ButtonVariant::Outline,
                widgets::ButtonSize::Xs,
                !busy && state.status.branch.is_some() && !state.remotes.is_empty(),
                p,
            )
            .on_hover_text("Push this branch to a chosen remote")
            .clicked()
                && !busy
            {
                actions.open_dialog = Some(open_publish_dialog(state));
            }
            if widgets::button(
                ui,
                "Update branch…",
                Some(Icon::ArrowDown),
                widgets::ButtonVariant::Outline,
                widgets::ButtonSize::Xs,
                p,
            )
            .on_hover_text("Merge or rebase another branch into this one, with auto-stash")
            .clicked()
            {
                actions.open_dialog = Some(Dialog::UpdateBranch {
                    source: state
                        .branches
                        .iter()
                        .find(|branch| Some(branch.as_str()) != state.status.branch.as_deref())
                        .cloned()
                        .unwrap_or_default(),
                    mode: UpdateMode::Merge,
                    restore_stash: true,
                    error: None,
                });
            }
            if widgets::button(
                ui,
                "Stash…",
                Some(Icon::Layers),
                widgets::ButtonVariant::Outline,
                widgets::ButtonSize::Xs,
                p,
            )
            .clicked()
            {
                actions.open_dialog = Some(Dialog::StashPush {
                    message: String::new(),
                    include_untracked: true,
                    error: None,
                });
            }
            if widgets::button(
                ui,
                "Create pull request…",
                Some(Icon::GitPullRequest),
                widgets::ButtonVariant::Outline,
                widgets::ButtonSize::Xs,
                p,
            )
            .clicked()
            {
                actions.open_dialog = Some(open_create_pr_dialog(state));
            }
        });
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
            let helper_label = if state.credential_helper {
            "Credential helper: enabled for this repo"
        } else {
            "Credential helper: off"
        };
        ui.label(
            RichText::new(helper_label)
                .font(theme::font(11.5))
                .color(p.fg_muted),
        );
        let button_label = if state.credential_helper {
            "Disable"
        } else {
            "Enable for this repo"
        };
        if widgets::ghost_button(ui, button_label, None, p)
            .on_hover_text("Writes credential.helper to this repository's local config only; global git config is never changed")
            .clicked()
        {
            actions.credential_toggle = true;
        }
        });
    });
    ui.add_space(GIT_SECTION_GAP);
    surfaces::hairline(ui, p);
}

fn identity_row(
    ui: &mut Ui,
    p: &Palette,
    state: &mut GitState,
    actions: &mut Actions,
    app: &mut RustChamber,
) {
    let Some(root) = state.root.clone() else {
        return;
    };
    let key = assignment_key(&root);
    let assigned_id = app
        .model
        .workspace_store
        .git_identity_for(&key)
        .map(str::to_string);
    let assigned = assigned_id.as_deref().and_then(|id| {
        app.settings
            .git_identities
            .iter()
            .find(|profile| profile.id == id)
            .cloned()
    });
    let drifted = assigned.as_ref().is_some_and(|profile| {
        state
            .local_identity
            .as_ref()
            .is_some_and(|local| identity_drifted(local, profile))
    });
    ui.add_space(GIT_ROW_GAP);
    inset(ui, |ui| {
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 6.0);
        ui.horizontal_wrapped(|ui| {
            icons::icon(ui, Icon::ShieldUser, 13.0, p.fg_muted);
        let label = match (&assigned, &state.local_identity) {
            (Some(profile), _) => format!("Identity: {} <{}>", profile.name, profile.email),
            (None, Some(local)) => match (local.name.as_deref(), local.email.as_deref()) {
                (Some(name), Some(email)) => format!("Local identity: {name} <{email}>"),
                (Some(name), None) => format!("Local identity: {name}"),
                _ => "No identity assigned to this repo".to_string(),
            },
            (None, None) => "No identity assigned to this repo".to_string(),
        };
        ui.label(
            RichText::new(label)
                .font(theme::font(12.0))
                .color(p.fg_muted),
        );
        if drifted {
            widgets::pill(ui, "changed outside", p.warning_text, p.warning_soft, Some(Icon::Warning));
        } else if assigned.is_some() {
            widgets::pill(ui, "applied", p.success_text, p.success_soft, Some(Icon::Check));
        }
        if let Some(profile) = assigned.as_ref()
            && widgets::button(
                ui,
                if drifted { "Re-apply" } else { "Apply to this repo" },
                Some(Icon::Check),
                widgets::ButtonVariant::Outline,
                widgets::ButtonSize::Xs,
                p,
            )
            .on_hover_text("Writes user.name, user.email and optional signing settings with git config --local")
            .clicked()
        {
            match rchamber_git::identity::apply_local(&root, profile) {
                Ok(()) => {
                    app.model.toast(
                        ToastKind::Success,
                        format!("Applied {} to this repository's local Git config", profile.name),
                    );
                    actions.refresh = true;
                }
                Err(error) => app
                    .model
                    .toast(ToastKind::Error, format!("Git identity: {error}")),
            }
        }
        let menu_label = if assigned.is_some() {
            "Change identity"
        } else {
            "Assign identity"
        };
        let profiles = app.settings.git_identities.clone();
        let menu_response = ui.add_enabled(
            !profiles.is_empty(),
            egui::Button::new(
                RichText::new(menu_label)
                    .font(theme::font(12.0))
                    .color(p.fg),
            )
            .frame(false),
        );
        if profiles.is_empty() {
            if widgets::ghost_button(ui, "Add profiles in Settings → Git", None, p).clicked() {
                crate::settings::open_page(ui.ctx(), 16);
                app.open_settings();
            }
        } else {
            let mut open = false;
            let mut selected: Option<Option<String>> = None;
            egui::Popup::from_response(&menu_response)
                .id(Id::unique("git-identity-menu"))
                .open_bool(&mut open)
                .close_behavior(egui::PopupCloseBehavior::CloseOnClick)
                .frame(crate::theme::popover_frame(p))
                .gap(4.0)
                .show(|ui| {
                    ui.set_width(220.0);
                    for profile in &profiles {
                        let is_current = assigned.as_ref().is_some_and(|item| item.id == profile.id);
                        let response = widgets::menu_item(
                            ui,
                            &format!("{} <{}>", profile.name, profile.email),
                            Some(Icon::ShieldUser),
                            None,
                            p,
                        );
                        if response.clicked() && !is_current {
                            selected = Some(Some(profile.id.clone()));
                        }
                        if is_current {
                            icons::paint(
                                ui,
                                Icon::Check,
                                Rect::from_center_size(
                                    egui::Pos2::new(
                                        response.rect.right() - 14.0,
                                        response.rect.center().y,
                                    ),
                                    Vec2::splat(12.0),
                                ),
                                p.primary,
                            );
                        }
                    }
                    if assigned.is_some()
                        && widgets::menu_item(ui, "Clear assignment", None, None, p).clicked()
                    {
                        selected = Some(None);
                    }
                });
            if let Some(selected) = selected {
                let id = selected.as_deref();
                app.model.workspace_store.set_git_identity(&key, id);
                app.model.workspace_store.save();
                let name = selected
                    .as_deref()
                    .and_then(|id| profiles.iter().find(|profile| profile.id == id))
                    .map(|profile| profile.name.clone())
                    .unwrap_or_else(|| "none".into());
                app.model
                    .toast(ToastKind::Info, format!("Assigned identity {name} to this repo"));
                actions.refresh = true;
            }
        }
        });
    });
    ui.add_space(GIT_ROW_GAP);
    surfaces::hairline(ui, p);
}

fn branch_input_row(ui: &mut Ui, p: &Palette, state: &mut GitState, actions: &mut Actions) {
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        let start = ui.cursor().min;
        let field_width = (ui.available_width() - 160.0).max(100.0);
        let mut field_ui = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(Rect::from_min_size(start, Vec2::new(field_width, 28.0)))
                .layout(Layout::left_to_right(Align::Center)),
        );
        let response = field_ui.add(
            egui::TextEdit::singleline(&mut state.new_branch)
                .id(Id::unique("git-new-branch"))
                .hint_text(
                    RichText::new("new-branch-name")
                        .font(theme::font(13.0))
                        .color(p.fg_muted),
                )
                .text_color(p.fg)
                .font(theme::font(13.0))
                .desired_width(f32::INFINITY)
                .margin(Margin::symmetric(8, 5)),
        );
        if !response.has_focus() {
            response.request_focus();
        }
        let submit = response.has_focus() && ui.input(|input| input.key_pressed(Key::Enter));
        ui.add_space(field_width + 6.0);
        ui.add_space(6.0);
        let enabled = !state.new_branch.trim().is_empty();
        if widgets::button(
            ui,
            "Create",
            Some(Icon::Plus),
            widgets::ButtonVariant::Outline,
            widgets::ButtonSize::Sm,
            p,
        )
        .clicked()
            && enabled
            || submit && enabled
        {
            actions.create_branch = Some(state.new_branch.clone());
        }
        if widgets::ghost_button(ui, "Cancel", None, p).clicked() {
            state.creating_branch = false;
            state.new_branch.clear();
        }
    });
    ui.add_space(4.0);
}

fn changes(ui: &mut Ui, p: &Palette, state: &mut GitState, actions: &mut Actions) {
    ui.add_space(GIT_SECTION_GAP);
    inset(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            surfaces::section_label(ui, "Changes", p);
            ui.label(
                RichText::new(state.status.files.len().to_string())
                    .font(theme::font(12.5))
                    .color(p.fg_muted),
            );
        });
    });
    ui.add_space(GIT_ROW_GAP);

    let staged: Vec<FileStatus> = state.status.staged().cloned().collect();
    let unstaged: Vec<FileStatus> = state.status.unstaged().cloned().collect();

    if staged.is_empty() && unstaged.is_empty() {
        inset(ui, |ui| {
            egui::Frame::new()
                .fill(p.status_bg(p.green))
                .corner_radius(theme::radius::XL)
                .inner_margin(Margin::symmetric(14, 12))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        icons::icon(ui, Icon::Check, 14.0, p.status_text(p.green));
                        ui.label(
                            RichText::new("Working tree clean")
                                .font(theme::font(13.0))
                                .color(p.status_text(p.green)),
                        );
                    });
                });
        });
        return;
    }

    if !staged.is_empty() {
        group(ui, p, "Staged", staged.len(), false, true, actions, &staged);
        for file in &staged {
            file_entry(ui, p, state, actions, file, true);
        }
    }
    if !unstaged.is_empty() {
        if !staged.is_empty() {
            ui.add_space(4.0);
            surfaces::hairline(ui, p);
        }
        group(
            ui,
            p,
            "Unstaged",
            unstaged.len(),
            true,
            false,
            actions,
            &unstaged,
        );
        for file in &unstaged {
            file_entry(ui, p, state, actions, file, false);
        }
    }
}

fn group(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    count: usize,
    can_stage: bool,
    can_unstage: bool,
    actions: &mut Actions,
    files: &[FileStatus],
) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 32.0), Sense::hover());
    let paths: Vec<String> = files.iter().map(|file| file.path.clone()).collect();
    let bulk = Rect::from_center_size(
        egui::Pos2::new(rect.left() + 22.0, rect.center().y),
        Vec2::splat(20.0),
    );
    let bulk_response = ui.interact(bulk, Id::unique(("git-bulk", label)), Sense::click());
    let bulk_clicked = bulk_response.clicked();
    if bulk_response.hovered() {
        ui.painter()
            .rect_filled(bulk, CornerRadius::same(theme::radius::XS), p.hover);
    }
    ui.painter().text(
        bulk.center(),
        Align2::CENTER_CENTER,
        if can_stage { "+" } else { "−" },
        theme::font_semibold(13.0),
        if bulk_response.hovered() {
            p.fg
        } else {
            p.fg_muted
        },
    );
    let _ = bulk_response.on_hover_text(if can_stage {
        "Stage all"
    } else {
        "Unstage all"
    });
    if bulk_clicked {
        if can_stage {
            actions.stage_all = paths;
        } else if can_unstage {
            actions.unstage_all = paths;
        }
    }
    ui.painter().text(
        egui::Pos2::new(rect.left() + 40.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        theme::font_semibold(14.0),
        p.fg,
    );
    let label_width = ui
        .painter()
        .layout_no_wrap(label.to_string(), theme::font_semibold(14.0), p.fg)
        .size()
        .x;
    let count_left = rect.left() + 40.0 + label_width + 8.0;
    let count_width = ui
        .painter()
        .layout_no_wrap(count.to_string(), theme::font(12.5), p.fg_muted)
        .size()
        .x;
    ui.painter().text(
        egui::Pos2::new(count_left, rect.center().y),
        Align2::LEFT_CENTER,
        count.to_string(),
        theme::font(12.5),
        p.fg_muted,
    );
    icons::paint(
        ui,
        Icon::ChevronDown,
        Rect::from_center_size(
            egui::Pos2::new(count_left + count_width + 10.0, rect.center().y),
            Vec2::splat(12.0),
        ),
        p.fg_muted,
    );
}

fn file_entry(
    ui: &mut Ui,
    p: &Palette,
    state: &mut GitState,
    actions: &mut Actions,
    file: &FileStatus,
    staged: bool,
) {
    let selected = state
        .selected
        .as_ref()
        .is_some_and(|(path, value)| path == &file.path && *value == staged);
    let result = file_row(ui, p, file, staged, selected);
    if result.open {
        actions.open = Some((file.path.clone(), staged));
    }
    if result.toggle_stage {
        if staged {
            actions.unstage = Some(file.path.clone());
        } else {
            actions.stage = Some(file.path.clone());
        }
    }
    if result.discard {
        state.confirm = Some((file.path.clone(), staged));
    }
    if state
        .confirm
        .as_ref()
        .is_some_and(|(path, value)| path == &file.path && *value == staged)
    {
        confirm_row(ui, p, &file.path, staged, state, actions);
    }
    if selected {
        if state.diff.is_empty() {
            ui.horizontal(|ui| {
                ui.add_space(24.0);
                ui.label(
                    RichText::new("No diff available (untracked or binary file)")
                        .font(theme::font(12.0))
                        .color(p.fg_muted),
                );
            });
            ui.add_space(4.0);
        } else {
            ui.horizontal(|ui| {
                ui.add_space(20.0);
                ui.vertical(|ui| {
                    ui.set_width((ui.available_width() - 24.0).max(120.0));
                    patch_view(ui, p, &state.diff);
                });
            });
            ui.add_space(6.0);
        }
    }
}

fn file_row(
    ui: &mut Ui,
    p: &Palette,
    file: &FileStatus,
    staged: bool,
    selected: bool,
) -> RowResult {
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), FILE_ROW_HEIGHT),
        Sense::click(),
    );
    let hover = crate::motion::hover_fade(ui, response.id.with("hover"), response.hovered());
    if selected {
        ui.painter()
            .rect_filled(rect, 0.0, theme::scale_alpha(p.selection, 0.5));
    } else if hover > 0.001 {
        ui.painter()
            .rect_filled(rect, 0.0, theme::scale_alpha(p.hover, 0.5 * hover));
    }

    let letter = file.letter(staged);
    let color = status_color(p, letter);
    ui.painter().text(
        egui::Pos2::new(rect.left() + 22.0, rect.center().y),
        Align2::CENTER_CENTER,
        letter.to_uppercase(),
        theme::font_semibold(12.0),
        color,
    );
    let name = file
        .path
        .rsplit_once('/')
        .map(|(_, name)| name)
        .unwrap_or(&file.path);
    let dir = file
        .path
        .rsplit_once('/')
        .map(|(dir, _)| format!("{dir}/"))
        .unwrap_or_default();
    let (icon, tint) = file_visual(&file.path, p);
    icons::paint(
        ui,
        icon,
        Rect::from_center_size(
            egui::Pos2::new(rect.left() + 42.0, rect.center().y),
            Vec2::splat(14.0),
        ),
        tint,
    );
    let text_left = rect.left() + 54.0;
    let end_lane = 92.0;
    let dir_galley = surfaces::truncated_galley(
        ui,
        dir,
        theme::font(13.0),
        p.fg_muted,
        ((rect.right() - text_left - end_lane) * 0.52).max(16.0),
    );
    let dir_width = dir_galley.size().x;
    ui.painter().galley(
        egui::Pos2::new(text_left, rect.center().y - dir_galley.size().y * 0.5),
        dir_galley,
        p.fg_muted,
    );
    let name_galley = surfaces::truncated_galley(
        ui,
        name.to_string(),
        theme::font(13.0),
        p.fg,
        (rect.right() - text_left - end_lane - dir_width).max(20.0),
    );
    ui.painter().galley(
        egui::Pos2::new(
            text_left + dir_width,
            rect.center().y - name_galley.size().y * 0.5,
        ),
        name_galley,
        p.fg,
    );

    let actions_lane = Rect::from_min_max(
        egui::Pos2::new(rect.right() - end_lane, rect.top()),
        egui::Pos2::new(rect.right(), rect.bottom()),
    );
    let actions_visible = hover > 0.5;
    if !actions_visible {
        let added = format!("+{}", file.additions);
        let removed = format!("−{}", file.deletions);
        ui.painter().text(
            egui::Pos2::new(rect.right() - 12.0, rect.center().y),
            Align2::RIGHT_CENTER,
            &removed,
            theme::font(12.0),
            p.red,
        );
        let removed_width = ui
            .painter()
            .layout_no_wrap(removed, theme::font(12.0), p.red)
            .size()
            .x;
        ui.painter().text(
            egui::Pos2::new(rect.right() - 14.0 - removed_width, rect.center().y),
            Align2::RIGHT_CENTER,
            &added,
            theme::font(12.0),
            p.green,
        );
    }

    let mut result = RowResult::default();
    if actions_visible {
        ui.painter()
            .rect_filled(actions_lane, 0.0, p.over(p.bg, p.wash(p.fg, 10)));
        let stage_rect = Rect::from_center_size(
            egui::Pos2::new(rect.right() - 46.0, rect.center().y),
            Vec2::splat(20.0),
        );
        let stage_response = ui.interact(
            stage_rect,
            Id::unique(("git-stage", file.path.as_str(), staged)),
            Sense::click(),
        );
        if stage_response.hovered() {
            ui.painter()
                .rect_filled(stage_rect, CornerRadius::same(theme::radius::XS), p.hover);
            ui.ctx().set_cursor_icon(egui::CursorIcon::Default);
        }
        ui.painter().text(
            stage_rect.center(),
            Align2::CENTER_CENTER,
            if staged { "−" } else { "+" },
            theme::font_semibold(13.0),
            if stage_response.hovered() {
                p.fg
            } else {
                p.fg_muted
            },
        );
        let stage_response = stage_response.on_hover_text(if staged { "Unstage" } else { "Stage" });

        let discard_rect = Rect::from_center_size(
            egui::Pos2::new(rect.right() - 20.0, rect.center().y),
            Vec2::splat(20.0),
        );
        let discard_response = ui.interact(
            discard_rect,
            Id::unique(("git-discard", file.path.as_str(), staged)),
            Sense::click(),
        );
        if discard_response.hovered() {
            ui.painter().rect_filled(
                discard_rect,
                CornerRadius::same(theme::radius::XS),
                p.status_bg(p.red),
            );
            ui.ctx().set_cursor_icon(egui::CursorIcon::Default);
        }
        icons::paint(
            ui,
            Icon::Trash,
            Rect::from_center_size(discard_rect.center(), Vec2::splat(12.0)),
            if discard_response.hovered() {
                p.red
            } else {
                p.fg_muted
            },
        );
        let discard_response = discard_response.on_hover_text("Discard changes");

        if stage_response.clicked() {
            result.toggle_stage = true;
        }
        if discard_response.clicked() {
            result.discard = true;
        }
        if result.toggle_stage || result.discard {
            return result;
        }
    }

    if response.clicked() {
        result.open = true;
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Default);
    }
    let _ = response.on_hover_text(file.path.clone());
    result
}

fn confirm_row(
    ui: &mut Ui,
    p: &Palette,
    path: &str,
    staged: bool,
    state: &mut GitState,
    actions: &mut Actions,
) {
    ui.horizontal(|ui| {
        ui.add_space(24.0);
        let width = (ui.available_width() - 32.0).max(120.0);
        egui::Frame::new()
            .fill(p.status_bg(p.red))
            .corner_radius(theme::radius::MD)
            .inner_margin(Margin::symmetric(10, 8))
            .show(ui, |ui| {
                ui.set_width(width);
                ui.horizontal(|ui| {
                    icons::icon(ui, Icon::Warning, 13.0, p.status_text(p.red));
                    ui.label(
                        RichText::new(format!("Discard changes to {}?", shorten_path(path, 32)))
                            .font(theme::font(12.5))
                            .color(p.status_text(p.red)),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::ghost_button(ui, "Cancel", None, p).clicked() {
                            state.confirm = None;
                        }
                        if widgets::button(
                            ui,
                            "Discard",
                            Some(Icon::Trash),
                            widgets::ButtonVariant::Destructive,
                            widgets::ButtonSize::Sm,
                            p,
                        )
                        .clicked()
                        {
                            actions.discard = Some((path.to_string(), staged));
                            state.confirm = None;
                        }
                    });
                });
            });
    });
    ui.add_space(2.0);
}

fn resolve_commit_model(app: &RustChamber) -> Option<rchamber_app::ResolvedModel> {
    let active = app
        .model
        .active
        .as_ref()
        .and_then(|chat| chat.model.clone());
    let first_enabled = app
        .model
        .models
        .iter()
        .find(|model| model.enabled)
        .map(|model| ModelRef {
            id: model.id.clone(),
            provider_id: model.provider_id.clone(),
            variant: model.variants.last().map(|variant| variant.id.clone()),
        });
    rchamber_app::resolve_helper_model(
        None,
        app.settings.housekeeping_model.clone(),
        active,
        first_enabled,
    )
}

fn append_highlight(message: &mut String, highlight: &str) {
    let bullet = format!("- {highlight}");
    if message.lines().any(|line| line.trim() == bullet) {
        return;
    }
    if !message.trim().is_empty() {
        if !message.ends_with('\n') {
            message.push('\n');
        }
        if !message.ends_with("\n\n") {
            message.push('\n');
        }
    }
    message.push_str(&bullet);
    message.push('\n');
}

fn commit_box(
    ui: &mut Ui,
    p: &Palette,
    state: &mut GitState,
    actions: &mut Actions,
    app: &mut RustChamber,
) {
    let staged = state.status.staged_count();
    let has_staged = staged > 0;
    ui.add_space(GIT_SECTION_GAP);
    inset(ui, |ui| {
        ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
        ui.horizontal(|ui| {
            surfaces::section_label(ui, "Commit", p);
            if has_staged {
                ui.label(
                    RichText::new(format!("{staged} staged"))
                        .font(theme::font(12.5))
                        .color(p.fg_muted),
                );
            } else {
                ui.label(
                    RichText::new("Stage files to enable commit.")
                        .font(theme::font(12.5))
                        .color(p.fg_muted),
                );
            }
        });
        ui.add_space(6.0);
        let message_id = Id::unique("git-commit-message");
        let edit = ui.add(
            egui::TextEdit::multiline(&mut state.message)
                .id(message_id)
                .desired_rows(3)
                .desired_width(f32::INFINITY)
                .hint_text(
                    RichText::new("Commit message")
                        .font(theme::font(13.0))
                        .color(p.fg_muted),
                )
                .text_color(p.fg)
                .font(theme::font(13.0))
                .margin(Margin::symmetric(10, 8)),
        );
        if let Some(text_state) = TextEditState::load(ui.ctx(), message_id)
            && let Some(range) = text_state.cursor.char_range()
        {
            state.message_cursor = range.primary.index.0;
        }
        let submit = edit.has_focus()
            && ui.input(|input| input.key_pressed(Key::Enter) && !input.modifiers.shift);
        if submit && has_staged && !state.message.trim().is_empty() && !state.draft_pending {
            actions.commit = true;
        }
        ui.add_space(8.0);
        let model = resolve_commit_model(app);
        let model_label = model
            .as_ref()
            .map(|resolved| format!("{} ({})", resolved.model.key(), resolved.source.label()));

        ui.horizontal_wrapped(|ui| {
            let draft_enabled = has_staged && !state.draft_pending;
            if widgets::button_ex(
                ui,
                if state.draft_pending {
                    "Drafting…"
                } else {
                    "Draft with AI"
                },
                Some(Icon::Spark),
                widgets::ButtonVariant::Outline,
                widgets::ButtonSize::Sm,
                draft_enabled,
                p,
            )
            .on_hover_text(match model_label.as_deref() {
                Some(label) => format!("Draft a commit message from the staged diff using {label}"),
                None => {
                    "No model available — builds a simple message from the staged file names".into()
                }
            })
            .clicked()
                && draft_enabled
            {
                actions.draft_start = true;
            }
            if state.draft_pending && widgets::ghost_button(ui, "Cancel", None, p).clicked() {
                actions.draft_cancel = true;
            }
            if app.settings.gitmoji_enabled && !state.draft_pending {
                let response = widgets::button(
                    ui,
                    "Gitmoji",
                    None,
                    widgets::ButtonVariant::Ghost,
                    widgets::ButtonSize::Sm,
                    p,
                )
                .on_hover_text("Insert a gitmoji at the cursor");
                if response.clicked() {
                    state.gitmoji_open = !state.gitmoji_open;
                    state.gitmoji_search.clear();
                    state.gitmoji_index = 0;
                }
                let mut open = state.gitmoji_open;
                let mut chosen: Option<usize> = None;
                let mut close_popup = false;
                egui::Popup::from_response(&response)
                    .id(Id::unique("gitmoji-popup"))
                    .open_bool(&mut open)
                    .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
                    .frame(crate::theme::popover_frame(p))
                    .gap(4.0)
                    .show(|ui| {
                        ui.set_width(280.0);
                        let search_response = ui.add(
                            egui::TextEdit::singleline(&mut state.gitmoji_search)
                                .id(Id::unique("gitmoji-search"))
                                .hint_text(
                                    RichText::new("Search gitmoji…")
                                        .font(theme::font(12.0))
                                        .color(p.fg_muted),
                                )
                                .text_color(p.fg)
                                .font(theme::font(12.5))
                                .desired_width(f32::INFINITY)
                                .margin(Margin::symmetric(8, 5)),
                        );
                        if !search_response.has_focus() {
                            search_response.request_focus();
                        }
                        let results = crate::gitmoji::search(&state.gitmoji_search);
                        if results.is_empty() {
                            ui.label(
                                RichText::new("No gitmoji found")
                                    .font(theme::font(12.0))
                                    .color(p.fg_muted),
                            );
                            return;
                        }
                        if state.gitmoji_index >= results.len() {
                            state.gitmoji_index = 0;
                        }
                        if ui.input(|input| input.key_pressed(Key::ArrowDown)) {
                            state.gitmoji_index = (state.gitmoji_index + 1) % results.len();
                        }
                        if ui.input(|input| input.key_pressed(Key::ArrowUp)) {
                            state.gitmoji_index =
                                (state.gitmoji_index + results.len() - 1) % results.len();
                        }
                        if ui.input(|input| input.key_pressed(Key::Enter)) {
                            chosen = Some(state.gitmoji_index);
                        }
                        if ui.input(|input| input.key_pressed(Key::Escape)) {
                            close_popup = true;
                        }
                        ScrollArea::vertical()
                            .id_salt("gitmoji-results")
                            .max_height(220.0)
                            .show(ui, |ui| {
                                for (index, entry) in results.iter().enumerate() {
                                    let selected = index == state.gitmoji_index;
                                    let response = widgets::menu_item(
                                        ui,
                                        &format!("{}  {}", entry.emoji, entry.name),
                                        None,
                                        None,
                                        p,
                                    );
                                    if selected {
                                        ui.painter().rect_filled(
                                            response.rect,
                                            CornerRadius::same(theme::radius::MD),
                                            p.hover,
                                        );
                                    }
                                    if response.clicked() {
                                        chosen = Some(index);
                                    }
                                }
                            });
                    });
                state.gitmoji_open = open && chosen.is_none() && !close_popup;
                if let Some(index) = chosen {
                    let results = crate::gitmoji::search(&state.gitmoji_search);
                    if let Some(entry) = results.get(index) {
                        state.message_cursor = crate::gitmoji::insert_gitmoji(
                            &mut state.message,
                            state.message_cursor,
                            entry,
                        );
                        state.gitmoji_open = false;
                    }
                }
            }
        });
        ui.add_space(2.0);
        let enabled = has_staged && !state.message.trim().is_empty() && !state.draft_pending;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
            if widgets::button_ex(
                ui,
                "Commit",
                Some(Icon::Check),
                widgets::ButtonVariant::Outline,
                widgets::ButtonSize::Sm,
                enabled,
                p,
            )
            .clicked()
                && enabled
            {
                actions.commit = true;
            }
            if widgets::button_ex(
                ui,
                "Commit & sync",
                Some(Icon::ArrowUp),
                widgets::ButtonVariant::Primary,
                widgets::ButtonSize::Sm,
                enabled,
                p,
            )
            .on_hover_text("Commit, then push to the upstream branch")
            .clicked()
                && enabled
            {
                actions.commit_sync = true;
            }
        });
        if let Some(label) = model_label.as_deref() {
            ui.add_space(4.0);
            ui.label(
            RichText::new(format!(
                "Draft sends only the staged diff to {label} in one temporary request; your provider may charge for it. Nothing runs unless you click Draft with AI."
            ))
            .font(theme::font(11.0))
            .color(p.fg_muted),
        );
        } else if has_staged {
            ui.add_space(4.0);
            ui.label(
            RichText::new(
                "No model is available, so Draft with AI falls back to a simple message built from the staged file names. Add a helper model in Settings → Git.",
            )
            .font(theme::font(11.0))
            .color(p.fg_muted),
        );
        }
        if state.draft_pending {
            ui.add_space(4.0);
            ui.label(
                RichText::new(format!("Drafting with {}…", state.draft_model))
                    .font(theme::font(11.5))
                    .color(p.info_text),
            );
        }
        if !state.draft_highlights.is_empty() && !state.draft_pending {
            ui.add_space(4.0);
            let highlights = state.draft_highlights.clone();
            let mut clicked: Option<String> = None;
            ui.horizontal_wrapped(|ui| {
                widgets::section_label(ui, "Highlights", p);
                for highlight in &highlights {
                    let label = format!("+ {highlight}");
                    if widgets::chip(ui, &label, None, false, p)
                        .on_hover_text("Insert as a bullet at the end of the message")
                        .clicked()
                    {
                        clicked = Some(highlight.clone());
                    }
                }
            });
            if let Some(highlight) = clicked {
                append_highlight(&mut state.message, &highlight);
            }
        }
        if let Some(notice) = state.draft_notice.as_deref() {
            ui.add_space(4.0);
            ui.label(
                RichText::new(notice)
                    .font(theme::font(11.5))
                    .color(p.fg_muted),
            );
        }
        ui.add_space(4.0);
    });
}

fn generated_message(state: &GitState) -> String {
    let staged: Vec<&FileStatus> = state.status.staged().collect();
    let mut names: Vec<&str> = staged
        .iter()
        .map(|file| {
            file.path
                .rsplit_once('/')
                .map(|(_, name)| name)
                .unwrap_or(&file.path)
        })
        .collect();
    names.truncate(4);
    if names.is_empty() {
        return String::new();
    }
    format!("Update {}", names.join(", "))
}

fn stashes_section(
    ui: &mut Ui,
    p: &Palette,
    state: &mut GitState,
    actions: &mut Actions,
    app: &RustChamber,
) {
    let _ = app;
    ui.add_space(GIT_SECTION_GAP);
    inset(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            let open = state.stashes_open;
            let arrow = if open {
                Icon::ChevronDown
            } else {
                Icon::ChevronRight
            };
            let response = ui
                .add(
                    egui::Button::new(
                        RichText::new(format!("{}  Stashes", arrow_glyph(arrow)))
                            .font(theme::font_medium(12.5))
                            .color(p.fg),
                    )
                    .frame(false),
                )
                .on_hover_text("Show or hide stashes");
            if response.clicked() {
                state.stashes_open = !state.stashes_open;
            }
            ui.label(
                RichText::new(state.stashes.len().to_string())
                    .font(theme::font(12.5))
                    .color(p.fg_muted),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::ghost_button(ui, "Stash changes…", Some(Icon::Plus), p).clicked() {
                    actions.open_dialog = Some(Dialog::StashPush {
                        message: String::new(),
                        include_untracked: true,
                        error: None,
                    });
                }
            });
        });
    });
    if !state.stashes_open {
        return;
    }
    ui.add_space(4.0);
    if state.stashes.is_empty() {
        ui.horizontal(|ui| {
            ui.add_space(16.0);
            ui.label(
                RichText::new("No stashes")
                    .font(theme::font(12.0))
                    .color(p.fg_muted),
            );
        });
        return;
    }
    let stashes = state.stashes.clone();
    for entry in &stashes {
        ui.horizontal(|ui| {
            ui.add_space(16.0);
            ui.vertical(|ui| {
                ui.set_width((ui.available_width() - 40.0).max(120.0));
                ui.label(
                    RichText::new(format!("{} · {}", entry.selector, entry.message))
                        .font(theme::font(12.5))
                        .color(p.fg),
                );
                let mut meta = format!(
                    "{} file{}",
                    entry.file_count,
                    if entry.file_count == 1 { "" } else { "s" }
                );
                if !entry.branch.is_empty() {
                    meta.push_str(&format!(" · {}", entry.branch));
                }
                ui.label(
                    RichText::new(meta)
                        .font(theme::font(11.5))
                        .color(p.fg_muted),
                );
                ui.horizontal(|ui| {
                    if widgets::button(
                        ui,
                        "Apply",
                        None,
                        widgets::ButtonVariant::Outline,
                        widgets::ButtonSize::Xs,
                        p,
                    )
                    .clicked()
                    {
                        actions.stash_apply = Some(entry.index);
                    }
                    if widgets::button(
                        ui,
                        "Pop",
                        None,
                        widgets::ButtonVariant::Outline,
                        widgets::ButtonSize::Xs,
                        p,
                    )
                    .clicked()
                    {
                        actions.stash_pop = Some(entry.index);
                    }
                    if widgets::button(
                        ui,
                        "Drop",
                        Some(Icon::Trash),
                        widgets::ButtonVariant::Ghost,
                        widgets::ButtonSize::Xs,
                        p,
                    )
                    .clicked()
                    {
                        actions.open_dialog = Some(Dialog::DropStash {
                            index: entry.index,
                            message: entry.message.clone(),
                        });
                    }
                });
            });
        });
        ui.add_space(2.0);
        surfaces::divider(ui, p);
    }
}

fn arrow_glyph(icon: Icon) -> &'static str {
    match icon {
        Icon::ChevronDown => "▾",
        _ => "▸",
    }
}

fn history(ui: &mut Ui, p: &Palette, state: &mut GitState, actions: &mut Actions) {
    ui.add_space(GIT_SECTION_GAP);
    inset(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            surfaces::section_label(ui, "History", p);
            ui.label(
                RichText::new(format!("{} commits", state.commits.len()))
                    .font(theme::font(12.5))
                    .color(p.fg_muted),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if state.commits.len() >= state.log_limit
                    && widgets::ghost_button(ui, "Load more", None, p).clicked()
                {
                    state.log_limit += LOG_PAGE;
                    actions.refresh = true;
                }
            });
        });
    });
    ui.add_space(6.0);
    if state.commits.is_empty() {
        surfaces::inline_empty(ui, p, "No commits yet");
        return;
    }
    let commits = state.commits.clone();
    for commit in &commits {
        let expanded = state.expanded_commit.as_deref() == Some(commit.hash.as_str());
        let clicked = commit_row(ui, p, commit, expanded);
        if clicked {
            state.expanded_commit = if expanded {
                None
            } else {
                Some(commit.hash.clone())
            };
        }
        if state.expanded_commit.as_deref() == Some(commit.hash.as_str()) {
            commit_detail(ui, p, state, commit);
        }
        surfaces::divider(ui, p);
    }
}

fn commit_row(ui: &mut Ui, p: &Palette, commit: &Commit, expanded: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), COMMIT_ROW_HEIGHT),
        Sense::click(),
    );
    let hover = crate::motion::hover_fade(ui, response.id.with("hover"), response.hovered());
    if expanded {
        ui.painter()
            .rect_filled(rect, 0.0, theme::scale_alpha(p.selection, 0.5));
    } else if hover > 0.001 {
        ui.painter()
            .rect_filled(rect, 0.0, theme::scale_alpha(p.hover, 0.55 * hover));
    }
    ui.painter().circle_filled(
        egui::Pos2::new(rect.left() + 14.0, rect.center().y),
        3.5,
        p.green,
    );
    let short = short_hash(&commit.hash);
    let subject_color = if response.hovered() || expanded {
        p.fg
    } else {
        p.body
    };
    let subject = surfaces::truncated_galley(
        ui,
        commit.subject.clone(),
        theme::font_medium(13.5),
        subject_color,
        (rect.right() - rect.left() - 44.0).max(40.0),
    );
    ui.painter().galley(
        egui::Pos2::new(rect.left() + 26.0, rect.top() + 9.0),
        subject,
        subject_color,
    );
    let date = relative_time((commit.time as f64) * 1000.0);
    let meta = if date.is_empty() {
        format!("{} · {}", commit.author, short)
    } else {
        format!("{} · {} · {}", commit.author, date, short)
    };
    let meta = surfaces::truncated_galley(
        ui,
        meta,
        theme::font(12.5),
        p.fg_muted,
        (rect.right() - rect.left() - 44.0).max(40.0),
    );
    ui.painter().galley(
        egui::Pos2::new(rect.left() + 26.0, rect.top() + 28.0),
        meta,
        p.fg_muted,
    );
    let mut copy_clicked = false;
    if hover > 0.5 {
        let copy = Rect::from_center_size(
            egui::Pos2::new(rect.right() - 18.0, rect.center().y),
            Vec2::splat(22.0),
        );
        let copy_response = ui.interact(
            copy,
            Id::unique(("git-copy-sha", commit.hash.as_str())),
            Sense::click(),
        );
        if copy_response.hovered() {
            ui.painter()
                .rect_filled(copy, CornerRadius::same(theme::radius::XS), p.hover);
        }
        icons::paint(
            ui,
            Icon::Copy,
            Rect::from_center_size(copy.center(), Vec2::splat(12.0)),
            if copy_response.hovered() {
                p.fg
            } else {
                p.fg_muted
            },
        );
        if copy_response.on_hover_text("Copy SHA").clicked() {
            copy_clicked = true;
            ui.ctx().copy_text(commit.hash.clone());
        }
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Default);
    }
    response.clicked() && !copy_clicked
}

fn commit_detail(ui: &mut Ui, p: &Palette, state: &mut GitState, commit: &Commit) {
    let busy = state.operation.in_progress() || state.operation.has_conflicts();
    let branch = state
        .status
        .branch
        .clone()
        .unwrap_or_else(|| "detached HEAD".to_string());
    ui.horizontal(|ui| {
        ui.add_space(26.0);
        ui.vertical(|ui| {
            ui.set_width((ui.available_width() - 38.0).max(120.0));
            egui::Frame::new()
                .fill(p.code_bg)
                .corner_radius(theme::radius::MD)
                .inner_margin(Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.label(
                        RichText::new(&commit.subject)
                            .font(theme::font_medium(13.0))
                            .color(p.fg),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!("{} · {}", commit.author, commit_time(commit.time)))
                            .font(theme::font(12.0))
                            .color(p.fg_muted),
                    );
                    ui.add_space(2.0);
                    ui.label(
                        RichText::new(&commit.hash)
                            .font(theme::font_mono(12.0))
                            .color(p.fg_muted),
                    );
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        if widgets::button(
                            ui,
                            "Copy SHA",
                            Some(Icon::Copy),
                            widgets::ButtonVariant::Ghost,
                            widgets::ButtonSize::Xs,
                            p,
                        )
                        .clicked()
                        {
                            ui.ctx().copy_text(commit.hash.clone());
                        }
                        let branch_clicked = widgets::button_ex(
                            ui,
                            "Branch here…",
                            Some(Icon::Branch),
                            widgets::ButtonVariant::Outline,
                            widgets::ButtonSize::Xs,
                            !busy,
                            p,
                        )
                        .on_hover_text(if busy {
                            "Finish or abort the current operation first"
                        } else {
                            "Create a branch at this commit and switch to it"
                        })
                        .clicked();
                        if branch_clicked && !busy {
                            state.dialog = Dialog::BranchAt {
                                hash: commit.hash.clone(),
                                name: String::new(),
                                error: None,
                            };
                        }
                        let revert_clicked = widgets::button_ex(
                            ui,
                            "Revert",
                            Some(Icon::Restart),
                            widgets::ButtonVariant::Outline,
                            widgets::ButtonSize::Xs,
                            !busy,
                            p,
                        )
                        .on_hover_text(if busy {
                            "Finish or abort the current operation first"
                        } else {
                            "Create a commit that undoes this commit"
                        })
                        .clicked();
                        if revert_clicked && !busy {
                            state.dialog = Dialog::Revert {
                                hash: commit.hash.clone(),
                                subject: commit.subject.clone(),
                                error: None,
                            };
                        }
                        let cherry_clicked = widgets::button_ex(
                            ui,
                            "Cherry-pick",
                            Some(Icon::Layers),
                            widgets::ButtonVariant::Outline,
                            widgets::ButtonSize::Xs,
                            !busy,
                            p,
                        )
                        .on_hover_text(if busy {
                            "Finish or abort the current operation first"
                        } else {
                            "Apply this commit onto the current branch"
                        })
                        .clicked();
                        if cherry_clicked && !busy {
                            state.dialog = Dialog::CherryPick {
                                hash: commit.hash.clone(),
                                subject: commit.subject.clone(),
                                error: None,
                            };
                        }
                        let reset_clicked = widgets::button_ex(
                            ui,
                            "Reset…",
                            Some(Icon::Warning),
                            widgets::ButtonVariant::Outline,
                            widgets::ButtonSize::Xs,
                            !busy,
                            p,
                        )
                        .on_hover_text(if busy {
                            "Finish or abort the current operation first"
                        } else {
                            "Move the current branch to this commit"
                        })
                        .clicked();
                        if reset_clicked && !busy {
                            state.dialog = Dialog::Reset {
                                hash: commit.hash.clone(),
                                subject: commit.subject.clone(),
                                mode: ResetMode::Mixed,
                                typed: String::new(),
                                error: None,
                            };
                        }
                    });
                    if busy {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(format!(
                                "History actions are disabled while a Git operation is in progress on {branch}."
                            ))
                            .font(theme::font(11.5))
                            .color(p.fg_muted),
                        );
                    }
                });
        });
    });
    ui.add_space(6.0);
}

fn pull_request_card(
    ui: &mut Ui,
    p: &Palette,
    state: &mut GitState,
    actions: &mut Actions,
    app: &mut RustChamber,
) {
    ui.add_space(GIT_SECTION_GAP);
    inset(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 8.0;
            surfaces::section_label(ui, "Pull request", p);
            let remote = git_remote_for(&state.remotes);
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let can_refresh = remote.is_some()
                    && state.status.branch.is_some()
                    && !state.pr_loading
                    && !state.operation.in_progress();
                if widgets::button_ex(
                    ui,
                    "Refresh",
                    Some(Icon::Refresh),
                    widgets::ButtonVariant::Ghost,
                    widgets::ButtonSize::Xs,
                    can_refresh,
                    p,
                )
                .on_hover_text(if remote.is_none() {
                    "Pull request status needs a GitHub remote"
                } else {
                    "Look up the pull request for the current branch"
                })
                .clicked()
                    && can_refresh
                {
                    actions.pr_refresh = true;
                }
            });
        });
    });
    ui.add_space(GIT_ROW_GAP);
    let Some((_, repo)) = git_remote_for(&state.remotes) else {
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.vertical(|ui| {
                ui.set_width((ui.available_width() - 12.0).max(120.0));
                let origin = state
                    .remotes
                    .iter()
                    .find(|remote| remote.name == "origin")
                    .map(|remote| remote.url.clone());
                let text = match origin {
                    Some(url) => format!(
                        "Pull requests are only available for GitHub remotes. Origin is {url}."
                    ),
                    None => "Pull requests are only available for GitHub remotes. Add a GitHub remote to use this card.".to_string(),
                };
                ui.label(
                    RichText::new(text)
                        .font(theme::font(12.0))
                        .color(p.fg_muted),
                );
            });
        });
        ui.add_space(6.0);
        return;
    };
    let github = app.model.github.clone();
    let branch_now = canvas_branch(&state.status);
    let matches_branch = github.workspace == state.start && github.branch == branch_now;
    let github_pull = if matches_branch {
        github.pull.as_ref()
    } else {
        None
    };
    let github_error = if matches_branch {
        github.error.as_deref()
    } else {
        None
    };
    let github_loaded = matches_branch && github.loaded;
    let checked_ms = if matches_branch {
        github.checked_at_ms
    } else {
        None
    };
    let loading = state.pr_loading && github.applied_request < state.pr_request;
    if !loading {
        state.pr_loading = false;
    }
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        ui.vertical(|ui| {
            ui.set_width((ui.available_width() - 12.0).max(120.0));
            egui::Frame::new()
                .fill(p.card)
                .stroke(egui::Stroke::new(theme::HAIRLINE, p.border))
                .corner_radius(theme::radius::MD)
                .inner_margin(Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(repo.full_name())
                                .font(theme::font_medium(12.0))
                                .color(p.fg_muted),
                        );
                        if !canvas_branch(&state.status).is_empty() {
                            ui.label(
                                RichText::new(canvas_branch(&state.status))
                                    .font(theme::font(11.5))
                                    .color(p.fg_muted),
                            );
                        }
                    });
                    ui.add_space(4.0);
                    if loading {
                        ui.label(
                            RichText::new("Checking GitHub…")
                                .font(theme::font(12.0))
                                .color(p.info_text),
                        );
                        return;
                    }
                    let last_checked = checked_ms
                        .map(|timestamp| relative_time(timestamp as f64))
                        .unwrap_or_else(|| "never".into());
                    if let Some(error) = github_error {
                        ui.horizontal(|ui| {
                            icons::icon(ui, Icon::Warning, 12.0, p.warning_text);
                            ui.label(
                                RichText::new(format!("Status: Unknown — {error}"))
                                    .font(theme::font(12.0))
                                    .color(p.warning_text),
                            );
                        });
                        ui.label(
                            RichText::new(format!("Last checked: {last_checked}"))
                                .font(theme::font(11.0))
                                .color(p.fg_muted),
                        );
                    }
                    match github_pull {
                        Some(pull) => {
                            if github_error.is_some() {
                                ui.add_space(4.0);
                                ui.label(
                                    RichText::new(format!("Last known PR #{} (may be out of date)", pull.number))
                                        .font(theme::font(11.0))
                                        .color(p.fg_muted),
                                );
                            }
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new(format!(
                                        "#{} {}",
                                        pull.number, pull.title
                                    ))
                                    .font(theme::font_medium(12.5))
                                    .color(p.fg),
                                );
                            });
                            ui.add_space(4.0);
                            ui.horizontal_wrapped(|ui| {
                                widgets::pill(
                                    ui,
                                    pull.state_label(),
                                    p.info_text,
                                    p.info_soft,
                                    None,
                                );
                                widgets::pill(
                                    ui,
                                    pull.mergeable_label(),
                                    if pull.mergeable == Some(false) {
                                        p.red
                                    } else {
                                        p.fg_muted
                                    },
                                    if pull.mergeable == Some(false) {
                                        p.status_bg(p.red)
                                    } else {
                                        p.bg_soft
                                    },
                                    None,
                                );
                                widgets::pill(
                                    ui,
                                    &pull.checks.label(),
                                    if pull.checks.failed > 0 {
                                        p.red
                                    } else {
                                        p.fg_muted
                                    },
                                    if pull.checks.failed > 0 {
                                        p.status_bg(p.red)
                                    } else {
                                        p.bg_soft
                                    },
                                    if pull.checks.failed > 0 {
                                        Some(Icon::Warning)
                                    } else {
                                        None
                                    },
                                );
                            });
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(format!(
                                    "{} → {} · last checked {last_checked}",
                                    pull.head_ref, pull.base_ref
                                ))
                                .font(theme::font(11.0))
                                .color(p.fg_muted),
                            );
                            ui.add_space(6.0);
                            ui.horizontal_wrapped(|ui| {
                                if widgets::button(
                                    ui,
                                    "Open on GitHub",
                                    Some(Icon::ArrowUpRight),
                                    widgets::ButtonVariant::Outline,
                                    widgets::ButtonSize::Xs,
                                    p,
                                )
                                .clicked()
                                    && !pull.url.is_empty()
                                {
                                    let _ = open::that(&pull.url);
                                }
                                let failed = rchamber_app::build_failed_checks_context(pull);
                                let attach_failed = widgets::button_ex(
                                    ui,
                                    "Attach failed checks",
                                    Some(Icon::Paperclip),
                                    widgets::ButtonVariant::Outline,
                                    widgets::ButtonSize::Xs,
                                    failed.is_some(),
                                    p,
                                )
                                .on_hover_text(if failed.is_some() {
                                    "Attach a bounded summary of failed checks to the composer"
                                } else {
                                    "No failed checks to attach"
                                });
                                if attach_failed.clicked()
                                    && let Some(context) = failed
                                {
                                    app.model.attach_context(
                                        &context.text,
                                        &context.name,
                                        &context.description,
                                    );
                                }
                                let comments = rchamber_app::build_review_comments_context(pull);
                                let attach_comments = widgets::button_ex(
                                    ui,
                                    "Attach review comments",
                                    Some(Icon::Paperclip),
                                    widgets::ButtonVariant::Outline,
                                    widgets::ButtonSize::Xs,
                                    comments.is_some(),
                                    p,
                                )
                                .on_hover_text(if comments.is_some() {
                                    "Attach bounded review comments to the composer"
                                } else {
                                    "No review comments to attach"
                                });
                                if attach_comments.clicked()
                                    && let Some(context) = comments
                                {
                                    app.model.attach_context(
                                        &context.text,
                                        &context.name,
                                        &context.description,
                                    );
                                }
                            });
                        }
                        None => {
                            let text = if github_loaded && github_error.is_none() {
                                format!(
                                    "No pull request found for {} yet. Last checked {last_checked}.",
                                    branch_now
                                )
                            } else {
                                "Pull request status has not been checked yet.".to_string()
                            };
                            ui.label(
                                RichText::new(text)
                                    .font(theme::font(12.0))
                                    .color(p.fg_muted),
                            );
                        }
                    }
                    if github_pull.is_none() && github_error.is_none() {
                        ui.add_space(6.0);
                        if widgets::button(
                            ui,
                            "Create pull request…",
                            Some(Icon::GitPullRequest),
                            widgets::ButtonVariant::Outline,
                            widgets::ButtonSize::Xs,
                            p,
                        )
                        .clicked()
                        {
                            actions.open_dialog = Some(open_create_pr_dialog(state));
                        }
                    }
                });
        });
    });
    ui.add_space(6.0);
}

fn canvas_branch(status: &Status) -> String {
    status.branch.clone().unwrap_or_else(|| "detached".into())
}

fn show_dialog(
    ctx: &egui::Context,
    p: &Palette,
    state: &mut GitState,
    app: &mut RustChamber,
    actions: &mut Actions,
    now: f64,
) {
    if matches!(state.dialog, Dialog::None) {
        return;
    }
    let Some(root) = state.root.clone() else {
        state.dialog = Dialog::None;
        return;
    };
    let dialog = std::mem::take(&mut state.dialog);
    let current_branch = state
        .status
        .branch
        .clone()
        .unwrap_or_else(|| "detached HEAD".to_string());
    let branches = state.branches.clone();
    let remotes = state.remotes.clone();
    let status = state.status.clone();
    let mut outcome = DialogOutcome::None;

    match dialog {
        Dialog::None => {}
        Dialog::Sync { error, dirty_files } => {
            let upstream = status.upstream.clone();
            let ahead = status.ahead;
            let behind = status.behind;
            let modal = overlay_modal(ctx, "git-dialog-sync", "Sync with upstream", |ui| {
                if let Some(count) = dirty_files {
                    ui.label(
                        RichText::new(format!(
                            "Sync needs a clean working tree. {count} file{} have uncommitted changes on {current_branch}.",
                            if count == 1 { "" } else { "s" }
                        ))
                        .font(theme::font(13.0))
                        .color(p.fg),
                    );
                    ui.add_space(4.0);
                    muted(
                        ui,
                        p,
                        "Commit your changes and run Sync again, or stash them first and restore them afterwards.",
                    );
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if widgets::ghost_button(ui, "Cancel", None, p).clicked() {
                            outcome = DialogOutcome::Close;
                        }
                        if widgets::ghost_button(ui, "Commit first", None, p).clicked() {
                            outcome = DialogOutcome::CommitFirst;
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if widgets::button(
                                ui,
                                "Stash changes…",
                                Some(Icon::Layers),
                                widgets::ButtonVariant::Primary,
                                widgets::ButtonSize::Sm,
                                p,
                            )
                            .clicked()
                            {
                                outcome = DialogOutcome::OpenStashForSync;
                            }
                        });
                    });
                    return;
                }
                match upstream.as_deref() {
                    Some(upstream) => {
                        ui.label(
                            RichText::new(format!(
                                "{current_branch} tracks {upstream} · {behind}↓ {ahead}↑"
                            ))
                            .font(theme::font(13.0))
                            .color(p.fg),
                        );
                        ui.add_space(4.0);
                        muted(
                            ui,
                            p,
                            "Sync fetches from the remote, pulls with rebase, then pushes. Conflicts pause the sequence and open the conflict workbench.",
                        );
                    }
                    None => {
                        ui.label(
                            RichText::new("No upstream branch is configured.")
                                .font(theme::font(13.0))
                                .color(p.warning_text),
                        );
                        ui.add_space(4.0);
                        muted(ui, p, "Use Publish… to pick a remote and branch.");
                    }
                }
                if let Some(error) = error.as_deref() {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(error)
                            .font(theme::font(12.0))
                            .color(p.error_text),
                    );
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if widgets::ghost_button(ui, "Cancel", None, p).clicked() {
                        outcome = DialogOutcome::Close;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let enabled = upstream.is_some();
                        if widgets::button_ex(
                            ui,
                            "Sync now",
                            Some(Icon::Refresh),
                            widgets::ButtonVariant::Primary,
                            widgets::ButtonSize::Sm,
                            enabled,
                            p,
                        )
                        .clicked()
                            && enabled
                        {
                            outcome = DialogOutcome::SyncNow;
                        }
                    });
                });
            });
            if modal.result.cancel_reason().is_some() {
                state.dialog = Dialog::None;
                return;
            }
        }
        Dialog::Publish {
            mut remote,
            mut branch,
            mut set_upstream,
            planned_remotes,
            error,
        } => {
            let names: Vec<String> = remotes.iter().map(|remote| remote.name.clone()).collect();
            let modal = overlay_modal(ctx, "git-dialog-publish", "Publish branch", |ui| {
                ui.label(
                    RichText::new("Choose a remote and branch to push.")
                        .font(theme::font(13.0))
                        .color(p.fg),
                );
                ui.add_space(6.0);
                widgets::section_label(ui, "Remote", p);
                ui.horizontal_wrapped(|ui| {
                    for name in &names {
                        if widgets::chip(ui, name, None, remote == *name, p).clicked() {
                            remote = name.clone();
                        }
                    }
                });
                if names.is_empty() {
                    ui.label(
                        RichText::new("No remotes configured.")
                            .font(theme::font(12.0))
                            .color(p.warning_text),
                    );
                }
                ui.add_space(6.0);
                widgets::section_label(ui, "Branch", p);
                widgets::text_field(
                    ui,
                    &mut branch,
                    "branch-name",
                    p,
                    Id::unique("publish-branch"),
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    widgets::checkbox(ui, &mut set_upstream, p);
                    ui.label(RichText::new("Set this branch's upstream").color(p.fg));
                });
                if let Some(error) = error.as_deref() {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(error)
                            .font(theme::font(12.0))
                            .color(p.error_text),
                    );
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if widgets::ghost_button(ui, "Cancel", None, p).clicked() {
                        outcome = DialogOutcome::Close;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let enabled = !remote.is_empty() && !branch.trim().is_empty();
                        if widgets::button_ex(
                            ui,
                            "Publish",
                            Some(Icon::Upload),
                            widgets::ButtonVariant::Primary,
                            widgets::ButtonSize::Sm,
                            enabled,
                            p,
                        )
                        .clicked()
                            && enabled
                        {
                            outcome = DialogOutcome::Publish {
                                remote: remote.clone(),
                                branch: branch.trim().to_string(),
                                set_upstream,
                                planned_remotes: planned_remotes.clone(),
                            };
                        }
                    });
                });
            });
            if modal.result.cancel_reason().is_some() {
                state.dialog = Dialog::None;
                return;
            }
        }
        Dialog::StashPush {
            mut message,
            mut include_untracked,
            error,
        } => {
            let modal = overlay_modal(ctx, "git-dialog-stash-push", "Stash changes", |ui| {
                ui.label(
                    RichText::new("Save uncommitted changes to a new stash.")
                        .font(theme::font(13.0))
                        .color(p.fg),
                );
                ui.add_space(6.0);
                widgets::section_label(ui, "Message", p);
                widgets::text_field(
                    ui,
                    &mut message,
                    "Optional stash message",
                    p,
                    Id::unique("stash-message"),
                );
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    widgets::checkbox(ui, &mut include_untracked, p);
                    ui.label(RichText::new("Include untracked files").color(p.fg));
                });
                if let Some(error) = error.as_deref() {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(error)
                            .font(theme::font(12.0))
                            .color(p.error_text),
                    );
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if widgets::ghost_button(ui, "Cancel", None, p).clicked() {
                        outcome = DialogOutcome::Close;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::button(
                            ui,
                            "Save stash",
                            Some(Icon::Layers),
                            widgets::ButtonVariant::Primary,
                            widgets::ButtonSize::Sm,
                            p,
                        )
                        .clicked()
                        {
                            outcome = DialogOutcome::StashPush {
                                message: message.clone(),
                                include_untracked,
                            };
                        }
                    });
                });
            });
            if modal.result.cancel_reason().is_some() {
                state.dialog = Dialog::None;
                return;
            }
        }
        Dialog::UpdateBranch {
            mut source,
            mut mode,
            mut restore_stash,
            error,
        } => {
            let options: Vec<String> = branches
                .iter()
                .filter(|branch| Some(branch.as_str()) != status.branch.as_deref())
                .cloned()
                .collect();
            let dirty = !status.is_clean();
            let modal = overlay_modal(
                ctx,
                "git-dialog-update-branch",
                "Update branch from…",
                |ui| {
                    ui.label(
                        RichText::new(format!("Update {current_branch} from another branch."))
                            .font(theme::font(13.0))
                            .color(p.fg),
                    );
                    ui.add_space(6.0);
                    widgets::section_label(ui, "Source branch", p);
                    ui.horizontal_wrapped(|ui| {
                        for name in &options {
                            if widgets::chip(ui, name, None, source == *name, p).clicked() {
                                source = name.clone();
                            }
                        }
                    });
                    if options.is_empty() {
                        ui.label(
                            RichText::new("No other local branches.")
                                .font(theme::font(12.0))
                                .color(p.fg_muted),
                        );
                    }
                    ui.add_space(6.0);
                    widgets::section_label(ui, "Mode", p);
                    ui.horizontal(|ui| {
                        if widgets::chip(ui, "Merge", None, mode == UpdateMode::Merge, p).clicked()
                        {
                            mode = UpdateMode::Merge;
                        }
                        if widgets::chip(ui, "Rebase", None, mode == UpdateMode::Rebase, p)
                            .clicked()
                        {
                            mode = UpdateMode::Rebase;
                        }
                    });
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        widgets::checkbox(ui, &mut restore_stash, p);
                        ui.label(RichText::new("Restore stashed changes after").color(p.fg));
                    });
                    if dirty {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(format!(
                                "{} uncommitted file{} will be stashed automatically first.",
                                status.files.len(),
                                if status.files.len() == 1 { "" } else { "s" }
                            ))
                            .font(theme::font(11.5))
                            .color(p.warning_text),
                        );
                    }
                    if let Some(error) = error.as_deref() {
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new(error)
                                .font(theme::font(12.0))
                                .color(p.error_text),
                        );
                    }
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if widgets::ghost_button(ui, "Cancel", None, p).clicked() {
                            outcome = DialogOutcome::Close;
                        }
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            let enabled = !source.trim().is_empty();
                            if widgets::button_ex(
                                ui,
                                &format!(
                                    "{} from {}",
                                    if mode == UpdateMode::Merge {
                                        "Merge"
                                    } else {
                                        "Rebase"
                                    },
                                    source
                                ),
                                Some(Icon::ArrowDown),
                                widgets::ButtonVariant::Primary,
                                widgets::ButtonSize::Sm,
                                enabled,
                                p,
                            )
                            .clicked()
                                && enabled
                            {
                                outcome = DialogOutcome::UpdateBranch {
                                    source: source.clone(),
                                    mode: mode.clone(),
                                    restore_stash,
                                };
                            }
                        });
                    });
                },
            );
            if modal.result.cancel_reason().is_some() {
                state.dialog = Dialog::None;
                return;
            }
        }
        Dialog::Revert {
            hash,
            subject,
            error,
        } => {
            let modal = overlay_modal(ctx, "git-dialog-revert", "Revert commit", |ui| {
                ui.label(
                    RichText::new(format!(
                        "Revert {} “{}” on {current_branch}?",
                        short_hash(&hash),
                        subject
                    ))
                    .font(theme::font(13.0))
                    .color(p.fg),
                );
                ui.add_space(4.0);
                muted(
                    ui,
                    p,
                    "This creates a new commit that undoes the selected commit. Conflicts open the conflict workbench.",
                );
                if let Some(error) = error.as_deref() {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(error)
                            .font(theme::font(12.0))
                            .color(p.error_text),
                    );
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if widgets::ghost_button(ui, "Cancel", None, p).clicked() {
                        outcome = DialogOutcome::Close;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::button(
                            ui,
                            "Revert",
                            Some(Icon::Restart),
                            widgets::ButtonVariant::Primary,
                            widgets::ButtonSize::Sm,
                            p,
                        )
                        .clicked()
                        {
                            outcome = DialogOutcome::Revert { hash: hash.clone() };
                        }
                    });
                });
            });
            if modal.result.cancel_reason().is_some() {
                state.dialog = Dialog::None;
                return;
            }
        }
        Dialog::CherryPick {
            hash,
            subject,
            error,
        } => {
            let modal = overlay_modal(ctx, "git-dialog-cherry-pick", "Cherry-pick commit", |ui| {
                ui.label(
                    RichText::new(format!(
                        "Cherry-pick {} “{}” into {current_branch}?",
                        short_hash(&hash),
                        subject
                    ))
                    .font(theme::font(13.0))
                    .color(p.fg),
                );
                if let Some(error) = error.as_deref() {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(error)
                            .font(theme::font(12.0))
                            .color(p.error_text),
                    );
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if widgets::ghost_button(ui, "Cancel", None, p).clicked() {
                        outcome = DialogOutcome::Close;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::button(
                            ui,
                            "Cherry-pick",
                            Some(Icon::Layers),
                            widgets::ButtonVariant::Primary,
                            widgets::ButtonSize::Sm,
                            p,
                        )
                        .clicked()
                        {
                            outcome = DialogOutcome::CherryPick { hash: hash.clone() };
                        }
                    });
                });
            });
            if modal.result.cancel_reason().is_some() {
                state.dialog = Dialog::None;
                return;
            }
        }
        Dialog::Reset {
            hash,
            subject,
            mut mode,
            mut typed,
            error,
        } => {
            let short = short_hash(&hash);
            let modal = overlay_modal(ctx, "git-dialog-reset", "Reset branch", |ui| {
                ui.label(
                    RichText::new(format!(
                        "Move {current_branch} to {} “{}”?",
                        short_hash(&hash),
                        subject
                    ))
                    .font(theme::font(13.0))
                    .color(p.fg),
                );
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    for (option, label) in [
                        (ResetMode::Soft, "Soft"),
                        (ResetMode::Mixed, "Mixed"),
                        (ResetMode::Hard, "Hard"),
                    ] {
                        if widgets::chip(ui, label, None, mode == option, p).clicked() {
                            mode = option;
                        }
                    }
                });
                ui.add_space(4.0);
                muted(
                    ui,
                    p,
                    match mode {
                        ResetMode::Soft => "Soft keeps all changes staged.",
                        ResetMode::Mixed => {
                            "Mixed unstages changes but keeps them in the working tree."
                        }
                        ResetMode::Hard => {
                            "Hard discards all staged and uncommitted changes. This cannot be undone."
                        }
                    },
                );
                ui.add_space(6.0);
                widgets::section_label(ui, &format!("Type {short} to confirm"), p);
                widgets::text_field(ui, &mut typed, &short, p, Id::unique("reset-typed"));
                if let Some(error) = error.as_deref() {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(error)
                            .font(theme::font(12.0))
                            .color(p.error_text),
                    );
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if widgets::ghost_button(ui, "Cancel", None, p).clicked() {
                        outcome = DialogOutcome::Close;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let confirmed = typed.trim() == short || typed.trim() == hash;
                        let variant = if mode == ResetMode::Hard {
                            widgets::ButtonVariant::Destructive
                        } else {
                            widgets::ButtonVariant::Primary
                        };
                        if widgets::button_ex(
                            ui,
                            &format!("Reset ({})", mode.as_str()),
                            Some(Icon::Warning),
                            variant,
                            widgets::ButtonSize::Sm,
                            confirmed,
                            p,
                        )
                        .clicked()
                            && confirmed
                        {
                            outcome = DialogOutcome::Reset {
                                hash: hash.clone(),
                                mode,
                            };
                        }
                    });
                });
            });
            if modal.result.cancel_reason().is_some() {
                state.dialog = Dialog::None;
                return;
            }
        }
        Dialog::BranchAt {
            hash,
            mut name,
            error,
        } => {
            let modal = overlay_modal(ctx, "git-dialog-branch-at", "Branch at commit", |ui| {
                ui.label(
                    RichText::new(format!(
                        "Create a branch at {} and switch to it.",
                        short_hash(&hash)
                    ))
                    .font(theme::font(13.0))
                    .color(p.fg),
                );
                ui.add_space(6.0);
                widgets::section_label(ui, "New branch name", p);
                widgets::text_field(
                    ui,
                    &mut name,
                    "feature/name",
                    p,
                    Id::unique("branch-at-name"),
                );
                if let Some(error) = error.as_deref() {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(error)
                            .font(theme::font(12.0))
                            .color(p.error_text),
                    );
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if widgets::ghost_button(ui, "Cancel", None, p).clicked() {
                        outcome = DialogOutcome::Close;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let enabled = !name.trim().is_empty();
                        if widgets::button_ex(
                            ui,
                            "Create and switch",
                            Some(Icon::Branch),
                            widgets::ButtonVariant::Primary,
                            widgets::ButtonSize::Sm,
                            enabled,
                            p,
                        )
                        .clicked()
                            && enabled
                        {
                            outcome = DialogOutcome::BranchAt {
                                hash: hash.clone(),
                                name: name.trim().to_string(),
                            };
                        }
                    });
                });
            });
            if modal.result.cancel_reason().is_some() {
                state.dialog = Dialog::None;
                return;
            }
        }
        Dialog::DropStash { index, message } => {
            let modal = overlay_modal(ctx, "git-dialog-drop-stash", "Drop stash", |ui| {
                ui.label(
                    RichText::new(format!("Drop stash “{message}”?"))
                        .font(theme::font(13.0))
                        .color(p.fg),
                );
                ui.add_space(4.0);
                muted(
                    ui,
                    p,
                    "This permanently removes the stash. It cannot be undone.",
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if widgets::ghost_button(ui, "Cancel", None, p).clicked() {
                        outcome = DialogOutcome::Close;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::button(
                            ui,
                            "Drop stash",
                            Some(Icon::Trash),
                            widgets::ButtonVariant::Destructive,
                            widgets::ButtonSize::Sm,
                            p,
                        )
                        .clicked()
                        {
                            outcome = DialogOutcome::DropStash { index };
                        }
                    });
                });
            });
            if modal.result.cancel_reason().is_some() {
                state.dialog = Dialog::None;
                return;
            }
        }
        Dialog::AbortOperation { operation, error } => {
            let modal = overlay_modal(ctx, "git-dialog-abort", "Abort operation", |ui| {
                ui.label(
                    RichText::new(format!(
                        "Abort the {} on {current_branch}?",
                        operation.label()
                    ))
                    .font(theme::font(13.0))
                    .color(p.fg),
                );
                ui.add_space(4.0);
                muted(
                    ui,
                    p,
                    "Changes made during the operation may be lost, and the branch returns to where it started.",
                );
                if let Some(error) = error.as_deref() {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(error)
                            .font(theme::font(12.0))
                            .color(p.error_text),
                    );
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if widgets::ghost_button(ui, "Cancel", None, p).clicked() {
                        outcome = DialogOutcome::Close;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::button(
                            ui,
                            "Abort",
                            Some(Icon::Close),
                            widgets::ButtonVariant::Destructive,
                            widgets::ButtonSize::Sm,
                            p,
                        )
                        .clicked()
                        {
                            outcome = DialogOutcome::Abort { operation };
                        }
                    });
                });
            });
            if modal.result.cancel_reason().is_some() {
                state.dialog = Dialog::None;
                return;
            }
        }
        Dialog::CreatePr {
            mut title,
            mut body,
            mut base,
            mut draft,
            mut push_first,
            unpushed,
            error,
            request_id,
        } => {
            let pending = request_id.is_some();
            let branch = status.branch.clone().unwrap_or_default();
            let repo_for_header = git_remote_for(&remotes)
                .map(|(_, repo)| repo.full_name())
                .unwrap_or_default();
            let root_for_commits = root.clone();
            let base_options = branches.clone();
            let mut fill_note: Option<String> = None;
            let modal = overlay_modal(ctx, "git-dialog-create-pr", "Create pull request", |ui| {
                ui.label(
                    RichText::new(format!(
                        "Open a pull request from {branch} in {repo_for_header}."
                    ))
                    .font(theme::font(13.0))
                    .color(p.fg),
                );
                ui.add_space(6.0);
                widgets::section_label(ui, "Title", p);
                widgets::text_field(
                    ui,
                    &mut title,
                    "Pull request title",
                    p,
                    Id::unique("pr-title"),
                );
                ui.add_space(6.0);
                widgets::section_label(ui, "Base branch", p);
                ui.horizontal_wrapped(|ui| {
                    for name in &base_options {
                        if widgets::chip(ui, name, None, base == *name, p).clicked() {
                            base = name.clone();
                        }
                    }
                });
                widgets::text_field(ui, &mut base, "main", p, Id::unique("pr-base"));
                ui.add_space(6.0);
                widgets::section_label(ui, "Description", p);
                ui.add(
                    egui::TextEdit::multiline(&mut body)
                        .id(Id::unique("pr-body"))
                        .desired_rows(4)
                        .desired_width(f32::INFINITY)
                        .hint_text(
                            RichText::new("Optional description")
                                .font(theme::font(12.5))
                                .color(p.fg_muted),
                        )
                        .text_color(p.fg)
                        .font(theme::font(12.5))
                        .margin(Margin::symmetric(8, 6)),
                );
                if widgets::ghost_button(ui, "Describe from commits", Some(Icon::Spark), p)
                    .clicked()
                {
                    match rchamber_git::commit_subjects_between(
                        &root_for_commits,
                        base.trim(),
                        "HEAD",
                        20,
                    ) {
                        Ok(subjects) if !subjects.is_empty() => {
                            if title.trim().is_empty() {
                                title = subjects[0].clone();
                            }
                            let bullets = subjects
                                .iter()
                                .map(|subject| format!("- {subject}"))
                                .collect::<Vec<_>>()
                                .join("\n");
                            if body.trim().is_empty() {
                                body = bullets;
                            } else {
                                body.push_str("\n\n");
                                body.push_str(&bullets);
                            }
                        }
                        Ok(_) => {
                            fill_note = Some("No commits between the base branch and HEAD.".into())
                        }
                        Err(error) => fill_note = Some(format!("Could not read commits: {error}")),
                    }
                }
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    widgets::checkbox(ui, &mut draft, p);
                    ui.label(RichText::new("Create as draft").color(p.fg));
                });
                if unpushed > 0 {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(format!(
                            "Warning: {unpushed} commit{} on {branch} are not pushed yet.",
                            if unpushed == 1 { " is" } else { "s are" }
                        ))
                        .font(theme::font(12.0))
                        .color(p.warning_text),
                    );
                    ui.horizontal(|ui| {
                        widgets::checkbox(ui, &mut push_first, p);
                        ui.label(
                            RichText::new("Push the branch first (recorded in the Git journal)")
                                .color(p.fg),
                        );
                    });
                }
                if let Some(note) = fill_note.as_deref() {
                    ui.add_space(4.0);
                    muted(ui, p, note);
                }
                if let Some(error) = error.as_deref() {
                    ui.add_space(6.0);
                    ui.label(
                        RichText::new(error)
                            .font(theme::font(12.0))
                            .color(p.error_text),
                    );
                }
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if !pending && widgets::ghost_button(ui, "Cancel", None, p).clicked() {
                        outcome = DialogOutcome::Close;
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if pending {
                            ui.label(
                                RichText::new("Creating pull request…")
                                    .font(theme::font(12.0))
                                    .color(p.info_text),
                            );
                        } else {
                            let enabled = !title.trim().is_empty()
                                && !base.trim().is_empty()
                                && !branch.is_empty()
                                && branch != base.trim();
                            if widgets::button_ex(
                                ui,
                                "Create pull request",
                                Some(Icon::GitPullRequest),
                                widgets::ButtonVariant::Primary,
                                widgets::ButtonSize::Sm,
                                enabled,
                                p,
                            )
                            .clicked()
                                && enabled
                            {
                                outcome = DialogOutcome::CreatePr {
                                    title: title.clone(),
                                    body: body.clone(),
                                    base: base.trim().to_string(),
                                    draft,
                                    push_first,
                                };
                            }
                        }
                    });
                });
            });
            if modal.result.cancel_reason().is_some() {
                state.dialog = Dialog::None;
                return;
            }
        }
    }

    match outcome {
        DialogOutcome::None => {
            if matches!(state.dialog, Dialog::None) {
                state.dialog = Dialog::None;
            }
        }
        DialogOutcome::Close => state.dialog = Dialog::None,
        DialogOutcome::SyncNow => {
            state.dialog = Dialog::None;
            run_sync(ctx, state, app, now);
        }
        DialogOutcome::OpenStashForSync => {
            state.dialog = Dialog::StashPush {
                message: "WIP before sync".into(),
                include_untracked: true,
                error: None,
            };
        }
        DialogOutcome::CommitFirst => {
            state.dialog = Dialog::None;
            app.model.toast(
                ToastKind::Info,
                "Stage and commit your changes, then run Sync again.",
            );
        }
        DialogOutcome::Publish {
            remote,
            branch,
            set_upstream,
            planned_remotes,
        } => {
            let current_remotes: Vec<String> = rchamber_git::remotes(&root)
                .map(|list| list.into_iter().map(|remote| remote.name).collect())
                .unwrap_or_default();
            let mut stale = current_remotes.clone();
            let mut planned = planned_remotes.clone();
            stale.sort();
            planned.sort();
            if stale != planned {
                state.dialog = Dialog::Publish {
                    remote,
                    branch,
                    set_upstream,
                    planned_remotes: current_remotes,
                    error: Some(
                        "The remote list changed since this dialog opened. Review the plan and confirm again."
                            .into(),
                    ),
                };
                return;
            }
            if !current_remotes.iter().any(|name| name == &remote) {
                state.dialog = Dialog::Publish {
                    remote,
                    branch,
                    set_upstream,
                    planned_remotes: current_remotes,
                    error: Some("That remote no longer exists. Pick another remote.".into()),
                };
                return;
            }
            let branch_exists = branches.iter().any(|name| name == &branch)
                || status.branch.as_deref() == Some(branch.as_str());
            if !branch_exists || !valid_branch_name(&branch) {
                state.dialog = Dialog::Publish {
                    remote,
                    branch,
                    set_upstream,
                    planned_remotes: current_remotes,
                    error: Some(
                        "That local branch does not exist. Check the name and try again.".into(),
                    ),
                };
                return;
            }
            match journaled_call(&root, "push", Some(&remote), &branch, || {
                rchamber_git::push_remote_branch(&root, &remote, &branch, set_upstream)
            }) {
                Ok(()) => {
                    state.dialog = Dialog::None;
                    spawn_refresh(ctx, state, now);
                    app.model.toast(
                        ToastKind::Success,
                        format!("Published {branch} to {remote}"),
                    );
                }
                Err(error) => {
                    state.dialog = Dialog::Publish {
                        remote,
                        branch,
                        set_upstream,
                        planned_remotes: current_remotes,
                        error: Some(error),
                    };
                }
            }
        }
        DialogOutcome::StashPush {
            message,
            include_untracked,
        } => match rchamber_git::stash::push(&root, &message, include_untracked) {
            Ok(true) => {
                state.dialog = Dialog::None;
                spawn_refresh(ctx, state, now);
                app.model
                    .toast(ToastKind::Success, "Saved changes to stashes");
            }
            Ok(false) => {
                state.dialog = Dialog::None;
                app.model
                    .toast(ToastKind::Info, "No local changes to stash");
            }
            Err(error) => {
                state.dialog = Dialog::StashPush {
                    message,
                    include_untracked,
                    error: Some(error.to_string()),
                };
            }
        },
        DialogOutcome::UpdateBranch {
            source,
            mode,
            restore_stash,
        } => {
            state.dialog = Dialog::None;
            run_update_branch(ctx, state, app, source, mode, restore_stash, now);
        }
        DialogOutcome::Revert { hash } => {
            state.dialog = Dialog::None;
            run_history_mutation(ctx, state, app, &root, "revert", &hash, false, now);
        }
        DialogOutcome::CherryPick { hash } => {
            state.dialog = Dialog::None;
            run_history_mutation(ctx, state, app, &root, "cherry-pick", &hash, true, now);
        }
        DialogOutcome::Reset { hash, mode } => {
            state.dialog = Dialog::None;
            if state.operation.in_progress() || state.operation.has_conflicts() {
                app.model.toast(
                    ToastKind::Warning,
                    "Finish or abort the current operation before resetting.",
                );
                return;
            }
            match rchamber_git::reset_to(&root, &hash, mode) {
                Ok(()) => {
                    spawn_refresh(ctx, state, now);
                    app.model.toast(
                        ToastKind::Success,
                        format!(
                            "Reset {} to {} ({})",
                            current_branch,
                            short_hash(&hash),
                            mode.as_str()
                        ),
                    );
                }
                Err(error) => app.model.toast(ToastKind::Error, format!("Git: {error}")),
            }
        }
        DialogOutcome::BranchAt { hash, name } => {
            if !valid_branch_name(&name) {
                state.dialog = Dialog::BranchAt {
                    hash,
                    name,
                    error: Some("That branch name is not valid.".into()),
                };
                return;
            }
            if branches.iter().any(|branch| branch == &name) {
                state.dialog = Dialog::BranchAt {
                    hash,
                    name,
                    error: Some("A branch with that name already exists.".into()),
                };
                return;
            }
            match request_switch(ctx, &root, &name, Some(&hash)) {
                Ok(SwitchResult::Switched) => {
                    state.dialog = Dialog::None;
                    spawn_refresh(ctx, state, now);
                    app.model.toast(
                        ToastKind::Success,
                        format!("Created branch {name} at {}", short_hash(&hash)),
                    );
                }
                Ok(SwitchResult::NeedsPrompt) => {
                    state.dialog = Dialog::None;
                }
                Err(error) => {
                    state.dialog = Dialog::BranchAt {
                        hash,
                        name,
                        error: Some(error),
                    };
                }
            }
        }
        DialogOutcome::DropStash { index } => match rchamber_git::stash::drop(&root, index) {
            Ok(()) => {
                state.dialog = Dialog::None;
                spawn_refresh(ctx, state, now);
                app.model.toast(ToastKind::Success, "Dropped stash");
            }
            Err(error) => {
                state.dialog = Dialog::None;
                app.model.toast(ToastKind::Error, format!("Git: {error}"));
                spawn_refresh(ctx, state, now);
            }
        },
        DialogOutcome::Abort { operation } => {
            match rchamber_git::state::abort_operation(&root, operation) {
                Ok(()) => {
                    state.dialog = Dialog::None;
                    spawn_refresh(ctx, state, now);
                    app.model.toast(
                        ToastKind::Info,
                        format!("Aborted the {}", operation.label()),
                    );
                }
                Err(error) => {
                    state.dialog = Dialog::AbortOperation {
                        operation,
                        error: Some(error.to_string()),
                    };
                }
            }
        }
        DialogOutcome::CreatePr {
            title,
            body,
            base,
            draft,
            push_first,
        } => {
            let branch = status.branch.clone().unwrap_or_default();
            if branch.is_empty() {
                state.dialog = Dialog::CreatePr {
                    title,
                    body,
                    base,
                    draft,
                    push_first,
                    unpushed: 0,
                    error: Some("Check out a branch before creating a pull request.".into()),
                    request_id: None,
                };
                return;
            }
            if branch == base {
                state.dialog = Dialog::CreatePr {
                    title,
                    body,
                    base,
                    draft,
                    push_first,
                    unpushed: 0,
                    error: Some("The source and base branches are the same.".into()),
                    request_id: None,
                };
                return;
            }
            let unpushed = if status.upstream.is_some() {
                status.ahead
            } else {
                state.commits.len() as u32
            };
            let request_id = app
                .model
                .github
                .applied_request
                .max(state.pr_request)
                .saturating_add(1);
            state.pr_request = request_id;
            app.model.github.create_result = None;
            app.backend.send(rchamber_app::Action::GitHubCreatePr {
                workspace: state.start.clone(),
                request_id,
                branch,
                title: title.clone(),
                body: body.clone(),
                base: base.clone(),
                draft,
                push_first,
            });
            state.dialog = Dialog::CreatePr {
                title,
                body,
                base,
                draft,
                push_first,
                unpushed,
                error: None,
                request_id: Some(request_id),
            };
            let _ = actions;
        }
    }
    let _ = app;
}

fn overlay_modal<R>(
    ctx: &egui::Context,
    id: &str,
    title: &str,
    body: impl FnOnce(&mut Ui) -> R,
) -> crate::overlay::ModalOutcome<R> {
    crate::overlay::Modal::new(Id::unique(id), title)
        .width(480.0)
        .show(ctx, body)
}

fn muted(ui: &mut Ui, p: &Palette, text: &str) {
    ui.add(
        egui::Label::new(
            RichText::new(text)
                .font(theme::font(12.0))
                .color(p.fg_muted),
        )
        .wrap(),
    );
}

fn run_sync(ctx: &egui::Context, state: &mut GitState, app: &mut RustChamber, now: f64) {
    let Some(root) = state.root.clone() else {
        return;
    };
    let status = match rchamber_git::status(&root) {
        Ok(status) => status,
        Err(error) => {
            state.dialog = Dialog::Sync {
                error: Some(error.to_string()),
                dirty_files: None,
            };
            return;
        }
    };
    if !status.is_clean() {
        state.dialog = Dialog::Sync {
            error: None,
            dirty_files: Some(status.files.len()),
        };
        return;
    }
    let Some(upstream) = status.upstream.clone() else {
        state.dialog = Dialog::Sync {
            error: Some(
                "No upstream branch is configured. Use Publish… to pick a remote and branch."
                    .into(),
            ),
            dirty_files: None,
        };
        return;
    };
    let remotes = rchamber_git::remotes(&root).unwrap_or_default();
    let Some((remote, branch)) = split_upstream(&upstream, &remotes) else {
        state.dialog = Dialog::Sync {
            error: Some(format!(
                "Could not split upstream {upstream} into a remote and branch."
            )),
            dirty_files: None,
        };
        return;
    };
    if let Err(error) = journaled_call(&root, "fetch", Some(&remote), &branch, || {
        rchamber_git::fetch_remote(&root, Some(&remote))
    }) {
        state.dialog = Dialog::Sync {
            error: Some(error),
            dirty_files: None,
        };
        spawn_refresh(ctx, state, now);
        return;
    }
    let (store, id) = match begin_journal(&root, "pull", Some(&remote), &branch) {
        Ok(value) => value,
        Err(error) => {
            state.dialog = Dialog::Sync {
                error: Some(error),
                dirty_files: None,
            };
            return;
        }
    };
    match rchamber_git::pull_rebase(&root, &remote, &branch) {
        Ok(MutationOutcome::Completed) => {
            let _ = store.finish(id, JournalStatus::Ok, None);
        }
        Ok(MutationOutcome::Conflict) => {
            let _ = store.finish(id, JournalStatus::Ok, Some("Stopped with conflicts"));
            state.dialog = Dialog::None;
            spawn_refresh(ctx, state, now);
            app.model.toast(
                ToastKind::Warning,
                "Pull stopped with conflicts — resolve them below.",
            );
            return;
        }
        Err(error) => {
            let _ = store.finish(id, JournalStatus::Failed, Some(&error.to_string()));
            state.dialog = Dialog::Sync {
                error: Some(error.to_string()),
                dirty_files: None,
            };
            spawn_refresh(ctx, state, now);
            return;
        }
    }
    if let Err(error) = journaled_call(&root, "push", Some(&remote), &branch, || {
        rchamber_git::push_remote_branch(&root, &remote, &branch, false)
    }) {
        state.dialog = Dialog::Sync {
            error: Some(error),
            dirty_files: None,
        };
        spawn_refresh(ctx, state, now);
        return;
    }
    state.dialog = Dialog::None;
    spawn_refresh(ctx, state, now);
    app.model.toast(ToastKind::Success, "Synced with upstream");
}

fn run_update_branch(
    ctx: &egui::Context,
    state: &mut GitState,
    app: &mut RustChamber,
    source: String,
    mode: UpdateMode,
    restore_stash: bool,
    now: f64,
) {
    let Some(root) = state.root.clone() else {
        return;
    };
    let reopen = |state: &mut GitState, error: String| {
        state.dialog = Dialog::UpdateBranch {
            source: source.clone(),
            mode: mode.clone(),
            restore_stash,
            error: Some(error),
        };
    };
    let status = match rchamber_git::status(&root) {
        Ok(status) => status,
        Err(error) => {
            reopen(state, error.to_string());
            return;
        }
    };
    if state.operation.in_progress() {
        reopen(state, "Finish or abort the current operation first.".into());
        return;
    }
    let source = source.trim().to_string();
    if source.is_empty() {
        reopen(state, "Choose a source branch.".into());
        return;
    }
    if status.branch.as_deref() == Some(source.as_str()) {
        reopen(
            state,
            "Choose a branch other than the current branch.".into(),
        );
        return;
    }
    let dirty = !status.is_clean();
    let mut stashed = false;
    if dirty {
        match rchamber_git::stash::push(
            &root,
            &format!("RustChamber: auto-stash before updating from {source}"),
            true,
        ) {
            Ok(created) => stashed = created,
            Err(error) => {
                reopen(state, format!("Could not stash changes: {error}"));
                return;
            }
        }
    }
    let op_name = mode.label();
    let (store, id) = match begin_journal(&root, op_name, None, &source) {
        Ok(value) => value,
        Err(error) => {
            if stashed {
                let _ = rchamber_git::stash::pop(&root, 0);
            }
            reopen(state, error);
            return;
        }
    };
    let outcome = match mode {
        UpdateMode::Merge => rchamber_git::merge_branch(&root, &source),
        UpdateMode::Rebase => rchamber_git::rebase_onto(&root, &source),
    };
    match outcome {
        Ok(MutationOutcome::Completed) => {
            let _ = store.finish(id, JournalStatus::Ok, None);
        }
        Ok(MutationOutcome::Conflict) => {
            let _ = store.finish(id, JournalStatus::Ok, Some("Stopped with conflicts"));
            state.dialog = Dialog::None;
            spawn_refresh(ctx, state, now);
            app.model.toast(
                ToastKind::Warning,
                format!(
                    "{} stopped with conflicts — resolve them below.",
                    capitalize(op_name)
                ),
            );
            return;
        }
        Err(error) => {
            let _ = store.finish(id, JournalStatus::Failed, Some(&error.to_string()));
            if stashed {
                let _ = rchamber_git::stash::pop(&root, 0);
            }
            reopen(state, error.to_string());
            spawn_refresh(ctx, state, now);
            return;
        }
    }
    state.dialog = Dialog::None;
    spawn_refresh(ctx, state, now);
    if stashed && restore_stash {
        match rchamber_git::stash::pop(&root, 0) {
            Ok(()) => {
                spawn_refresh(ctx, state, now);
                app.model.toast(
                    ToastKind::Success,
                    "Updated branch and restored stashed changes",
                );
            }
            Err(error) => {
                spawn_refresh(ctx, state, now);
                if state.operation.has_conflicts() {
                    app.model.toast(
                        ToastKind::Warning,
                        "Updated branch; restoring stashed changes stopped with conflicts — resolve them below.",
                    );
                } else {
                    app.model.toast(
                        ToastKind::Warning,
                        format!(
                            "Updated branch, but restoring the stash failed: {error}. Your changes are still in Stashes."
                        ),
                    );
                }
            }
        }
    } else if stashed {
        app.model.toast(
            ToastKind::Success,
            "Updated branch; stashed changes kept in Stashes",
        );
    } else {
        app.model.toast(ToastKind::Success, "Updated branch");
    }
}

fn capitalize(value: &str) -> String {
    let mut chars = value.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn run_history_mutation(
    ctx: &egui::Context,
    state: &mut GitState,
    app: &mut RustChamber,
    root: &Path,
    op: &str,
    hash: &str,
    cherry_pick: bool,
    now: f64,
) {
    if state.operation.in_progress() || state.operation.has_conflicts() {
        app.model.toast(
            ToastKind::Warning,
            "Finish or abort the current operation first.",
        );
        return;
    }
    let (store, id) = match begin_journal(root, op, None, hash) {
        Ok(value) => value,
        Err(error) => {
            app.model.toast(ToastKind::Error, error);
            return;
        }
    };
    let outcome = if cherry_pick {
        rchamber_git::cherry_pick_commit(root, hash)
    } else {
        rchamber_git::revert_commit(root, hash)
    };
    match outcome {
        Ok(MutationOutcome::Completed) => {
            let _ = store.finish(id, JournalStatus::Ok, None);
            spawn_refresh(ctx, state, now);
            app.model.toast(
                ToastKind::Success,
                if cherry_pick {
                    format!("Cherry-picked {}", short_hash(hash))
                } else {
                    format!("Reverted {}", short_hash(hash))
                },
            );
        }
        Ok(MutationOutcome::Conflict) => {
            let _ = store.finish(id, JournalStatus::Ok, Some("Stopped with conflicts"));
            spawn_refresh(ctx, state, now);
            app.model.toast(
                ToastKind::Warning,
                format!(
                    "{} stopped with conflicts — resolve them below.",
                    if cherry_pick { "Cherry-pick" } else { "Revert" }
                ),
            );
        }
        Err(error) => {
            let _ = store.finish(id, JournalStatus::Failed, Some(&error.to_string()));
            spawn_refresh(ctx, state, now);
            app.model.toast(ToastKind::Error, format!("Git: {error}"));
        }
    }
}

fn apply(
    ctx: &egui::Context,
    state: &mut GitState,
    app: &mut RustChamber,
    mut actions: Actions,
    now: f64,
) {
    if actions.refresh {
        spawn_refresh(ctx, state, now);
    }
    if let Some(dialog) = actions.open_dialog.take() {
        state.dialog = dialog;
    }
    if actions.init {
        let start = state.start.clone();
        match rchamber_git::init(Path::new(&start)) {
            Ok(()) => {
                app.model
                    .toast(ToastKind::Success, "Initialized git repository");
                load(ctx, state, &start, now);
            }
            Err(error) => {
                app.model.toast(ToastKind::Error, format!("Git: {error}"));
            }
        }
        return;
    }

    let Some(root) = state.root.clone() else {
        return;
    };

    if actions.draft_start {
        open_draft(state, app);
    }
    if actions.draft_cancel && state.draft_pending {
        state.message = state.draft_previous.clone();
        state.draft_pending = false;
        state.draft_request = None;
        state.draft_notice = None;
        app.model.toast(
            ToastKind::Info,
            "Cancelled drafting the commit message; previous text restored",
        );
    }

    if actions.pr_refresh {
        let branch = state.status.branch.clone().unwrap_or_default();
        if branch.is_empty() {
            app.model.toast(
                ToastKind::Warning,
                "Check out a branch to refresh its pull request.",
            );
        } else {
            let request_id = app
                .model
                .github
                .applied_request
                .max(state.pr_request)
                .saturating_add(1);
            state.pr_request = request_id;
            state.pr_loading = true;
            app.model.github.loading = true;
            app.model.github.error = None;
            app.backend.send(rchamber_app::Action::GitHubRefreshPr {
                workspace: state.start.clone(),
                request_id,
                branch,
            });
        }
    }

    if actions.identity_apply {
        let key = assignment_key(&root);
        let profile = app
            .model
            .workspace_store
            .git_identity_for(&key)
            .and_then(|id| {
                app.settings
                    .git_identities
                    .iter()
                    .find(|profile| profile.id == id)
                    .cloned()
            });
        match profile {
            Some(profile) => match rchamber_git::identity::apply_local(&root, &profile) {
                Ok(()) => {
                    app.model.toast(
                        ToastKind::Success,
                        format!(
                            "Applied {} to this repository's local Git config",
                            profile.name
                        ),
                    );
                    spawn_refresh(ctx, state, now);
                }
                Err(error) => app
                    .model
                    .toast(ToastKind::Error, format!("Git identity: {error}")),
            },
            None => app.model.toast(
                ToastKind::Warning,
                "Assign an identity profile to this repo first.",
            ),
        }
    }

    if actions.credential_toggle {
        if state.credential_helper {
            match rchamber_git::clear_local_config(&root, "credential.helper") {
                Ok(()) => {
                    app.model.toast(
                        ToastKind::Info,
                        "Disabled the credential helper for this repository",
                    );
                    spawn_refresh(ctx, state, now);
                }
                Err(error) => app.model.toast(ToastKind::Error, format!("Git: {error}")),
            }
        } else {
            let command = match std::env::current_exe() {
                Ok(path) => format!(
                    "!\"{}\" credential-helper",
                    path.to_string_lossy().replace('\\', "/")
                ),
                Err(_) => "!rchamber credential-helper".to_string(),
            };
            match rchamber_git::set_local_config(&root, "credential.helper", &command) {
                Ok(()) => {
                    app.model.toast(
                        ToastKind::Success,
                        "Enabled the credential helper for this repository (local config only)",
                    );
                    spawn_refresh(ctx, state, now);
                }
                Err(error) => app.model.toast(ToastKind::Error, format!("Git: {error}")),
            }
        }
    }

    if actions.check_journal {
        let key = repo_key(&root);
        match JournalStore::open_default() {
            Ok(store) => match store.unresolved_for(&key) {
                Ok(entries) => {
                    let mut message = None;
                    for entry in entries {
                        let remote = entry.remote.clone();
                        match rchamber_git::ls_remote(&root, remote.as_deref()) {
                            Ok(branches) => {
                                let detail = match rchamber_git::status(&root) {
                                    Ok(status) => format!(
                                        "Remote reachable ({branches} branches); local branch {} ahead {} behind {}. No operation was retried.",
                                        status.branch.unwrap_or_else(|| "detached".into()),
                                        status.ahead,
                                        status.behind
                                    ),
                                    Err(_) => format!(
                                        "Remote reachable ({branches} branches). No operation was retried."
                                    ),
                                };
                                let _ = store.reconcile(entry.id, &detail);
                                message = Some(
                                    "Checked the remote state. Nothing was retried.".to_string(),
                                );
                            }
                            Err(error) => {
                                let detail = format!("Remote check failed: {error}");
                                let _ = store.update_detail(entry.id, &detail);
                                message = Some(detail);
                            }
                        }
                    }
                    state.journal_notice = message;
                    spawn_refresh(ctx, state, now);
                }
                Err(error) => {
                    state.journal_error = Some(error);
                }
            },
            Err(error) => state.journal_error = Some(error),
        }
    }

    if actions.conflict_continue {
        let Some(operation) = state.operation.operation else {
            app.model
                .toast(ToastKind::Warning, "There is no Git operation to continue.");
            return;
        };
        match rchamber_git::state::continue_operation(&root, operation) {
            Ok(()) => {
                spawn_refresh(ctx, state, now);
                app.model.toast(
                    ToastKind::Success,
                    format!("Continued the {}", operation.label()),
                );
            }
            Err(error) => {
                app.model.toast(ToastKind::Error, format!("Git: {error}"));
                spawn_refresh(ctx, state, now);
            }
        }
    }

    if actions.attach_conflicts {
        match rchamber_git::state::conflict_report(&root, CONFLICT_CONTEXT_LIMIT) {
            Ok(report) if !report.files.is_empty() => {
                let description = match report.operation {
                    Some(operation) => format!(
                        "Git conflicts · {} · {} file(s)",
                        operation.label(),
                        report.files.len()
                    ),
                    None => format!("Git conflicts · {} file(s)", report.files.len()),
                };
                app.model
                    .attach_context(&report.text, "conflicts.txt", &description);
            }
            Ok(_) => app
                .model
                .toast(ToastKind::Info, "There are no conflicted files to attach."),
            Err(error) => app.model.toast(
                ToastKind::Error,
                format!("Could not collect conflicts: {error}"),
            ),
        }
    }

    if let Some(index) = actions.stash_apply {
        match rchamber_git::stash::apply(&root, index) {
            Ok(()) => {
                spawn_refresh(ctx, state, now);
                if state.operation.has_conflicts() {
                    app.model.toast(
                        ToastKind::Warning,
                        "Stash applied with conflicts — resolve them below.",
                    );
                } else {
                    app.model.toast(ToastKind::Success, "Applied stash");
                }
            }
            Err(error) => {
                spawn_refresh(ctx, state, now);
                if state.operation.has_conflicts() {
                    app.model.toast(
                        ToastKind::Warning,
                        "Stash applied with conflicts — resolve them below.",
                    );
                } else {
                    app.model.toast(ToastKind::Error, format!("Git: {error}"));
                }
            }
        }
    }
    if let Some(index) = actions.stash_pop {
        match rchamber_git::stash::pop(&root, index) {
            Ok(()) => {
                spawn_refresh(ctx, state, now);
                if state.operation.has_conflicts() {
                    app.model.toast(
                        ToastKind::Warning,
                        "Stash pop stopped with conflicts — resolve them below.",
                    );
                } else {
                    app.model.toast(ToastKind::Success, "Popped stash");
                }
            }
            Err(error) => {
                spawn_refresh(ctx, state, now);
                if state.operation.has_conflicts() {
                    app.model.toast(
                        ToastKind::Warning,
                        "Stash pop stopped with conflicts — resolve them below.",
                    );
                } else {
                    app.model.toast(ToastKind::Error, format!("Git: {error}"));
                }
            }
        }
    }

    if let Some((path, staged)) = actions.open.as_ref() {
        if state.selected.as_ref() == Some(&(path.clone(), *staged)) {
            state.selected = None;
            state.diff.clear();
        } else {
            match rchamber_git::diff(&root, Some(path), *staged, 3) {
                Ok(files) => {
                    state.selected = Some((path.clone(), *staged));
                    state.diff = files;
                }
                Err(error) => {
                    app.model.toast(ToastKind::Error, format!("Git: {error}"));
                }
            }
        }
    }

    for path in &actions.stage_all {
        if let Err(error) = rchamber_git::stage(&root, path) {
            app.model.toast(ToastKind::Error, format!("Git: {error}"));
            break;
        }
    }
    for path in &actions.unstage_all {
        if let Err(error) = rchamber_git::unstage(&root, path) {
            app.model.toast(ToastKind::Error, format!("Git: {error}"));
            break;
        }
    }

    if weights_changed(&actions) {
        spawn_refresh(ctx, state, now);
    }

    if let Some(path) = actions.stage.as_ref() {
        report(
            ctx,
            state,
            app,
            rchamber_git::stage(&root, path),
            "Staged file",
            now,
        );
    }
    if let Some(path) = actions.unstage.as_ref() {
        report(
            ctx,
            state,
            app,
            rchamber_git::unstage(&root, path),
            "Unstaged file",
            now,
        );
    }
    if let Some((path, staged)) = actions.discard.as_ref() {
        report(
            ctx,
            state,
            app,
            rchamber_git::discard(&root, path, *staged),
            "Discarded changes",
            now,
        );
    }
    if let Some(branch) = actions.checkout.as_ref() {
        match request_switch(ctx, &root, branch, None) {
            Ok(SwitchResult::Switched) => {
                spawn_refresh(ctx, state, now);
                app.model
                    .toast(ToastKind::Success, format!("Checked out {branch}"));
            }
            Ok(SwitchResult::NeedsPrompt) => {}
            Err(error) => app.model.toast(ToastKind::Error, format!("Git: {error}")),
        }
    }
    if let Some(name) = actions.create_branch.as_ref() {
        match rchamber_git::create_branch(&root, name) {
            Ok(()) => {
                state.new_branch.clear();
                state.creating_branch = false;
                let status = rchamber_git::status(&root).unwrap_or_default();
                match crate::surfaces::git::request_switch(ctx, &root, name, None) {
                    Ok(_) if status.is_clean() => app
                        .model
                        .toast(ToastKind::Success, format!("Created branch {name}")),
                    Ok(_) => {}
                    Err(error) => app.model.toast(ToastKind::Error, format!("Git: {error}")),
                }
                spawn_refresh(ctx, state, now);
            }
            Err(error) => app.model.toast(ToastKind::Error, format!("Git: {error}")),
        }
    }
    if actions.fetch {
        let upstream_remote = state
            .status
            .upstream
            .as_deref()
            .and_then(|upstream| split_upstream(upstream, &state.remotes))
            .map(|(remote, _)| remote)
            .or_else(|| state.remotes.first().map(|remote| remote.name.clone()));
        let result = journaled_call(
            &root,
            "fetch",
            upstream_remote.as_deref(),
            "--all --prune",
            || rchamber_git::fetch(&root),
        );
        match result {
            Ok(()) => {
                spawn_refresh(ctx, state, now);
                app.model.toast(ToastKind::Success, "Fetched from remote");
            }
            Err(error) => {
                spawn_refresh(ctx, state, now);
                app.model.toast(ToastKind::Error, format!("Git: {error}"));
            }
        }
    }
    if actions.pull {
        let upstream = state.status.upstream.clone();
        let parts = upstream
            .as_deref()
            .and_then(|upstream| split_upstream(upstream, &state.remotes));
        let result = match parts {
            Some((remote, branch)) => {
                let (store, id) = match begin_journal(&root, "pull", Some(&remote), &branch) {
                    Ok(value) => value,
                    Err(error) => {
                        app.model.toast(ToastKind::Error, error);
                        return;
                    }
                };
                match rchamber_git::pull(repo_path(&root)) {
                    Ok(()) => {
                        let _ = store.finish(id, JournalStatus::Ok, None);
                        Ok(())
                    }
                    Err(error) => {
                        let _ = store.finish(id, JournalStatus::Failed, Some(&error.to_string()));
                        Err(error.to_string())
                    }
                }
            }
            None => Err("No upstream branch is configured.".to_string()),
        };
        match result {
            Ok(()) => {
                spawn_refresh(ctx, state, now);
                app.model.toast(ToastKind::Success, "Pulled from upstream");
            }
            Err(error) => {
                spawn_refresh(ctx, state, now);
                if state.operation.has_conflicts() || state.operation.in_progress() {
                    app.model.toast(
                        ToastKind::Warning,
                        "Pull stopped with conflicts — resolve them below.",
                    );
                } else {
                    app.model.toast(ToastKind::Error, format!("Git: {error}"));
                }
            }
        }
    }
    if actions.push {
        let upstream = state.status.upstream.clone();
        let parts = upstream
            .as_deref()
            .and_then(|upstream| split_upstream(upstream, &state.remotes));
        let result = match parts {
            Some((remote, branch)) => journaled_call(&root, "push", Some(&remote), &branch, || {
                rchamber_git::push_remote_branch(&root, &remote, &branch, false)
            }),
            None => journaled_call(&root, "push", None, "", || rchamber_git::push(&root)),
        };
        match result {
            Ok(()) => {
                spawn_refresh(ctx, state, now);
                app.model.toast(ToastKind::Success, "Pushed to upstream");
            }
            Err(error) => {
                spawn_refresh(ctx, state, now);
                app.model.toast(ToastKind::Error, format!("Git: {error}"));
            }
        }
    }
    if actions.commit || actions.commit_sync {
        let message = state.message.trim().to_string();
        match rchamber_git::commit(&root, &message) {
            Ok(()) => {
                state.message.clear();
                state.selected = None;
                state.diff.clear();
                state.draft_highlights.clear();
                state.draft_notice = None;
                app.model.toast(ToastKind::Success, "Committed changes");
                spawn_refresh(ctx, state, now);
                if actions.commit_sync {
                    let upstream = state.status.upstream.clone();
                    let parts = upstream
                        .as_deref()
                        .and_then(|upstream| split_upstream(upstream, &state.remotes));
                    let result = match parts {
                        Some((remote, branch)) => {
                            journaled_call(&root, "push", Some(&remote), &branch, || {
                                rchamber_git::push_remote_branch(&root, &remote, &branch, false)
                            })
                        }
                        None => {
                            journaled_call(&root, "push", None, "", || rchamber_git::push(&root))
                        }
                    };
                    match result {
                        Ok(()) => {
                            spawn_refresh(ctx, state, now);
                            app.model.toast(ToastKind::Success, "Pushed to upstream");
                        }
                        Err(error) => {
                            spawn_refresh(ctx, state, now);
                            app.model.toast(ToastKind::Error, format!("Git: {error}"));
                        }
                    }
                }
            }
            Err(error) => app.model.toast(ToastKind::Error, format!("Git: {error}")),
        }
    }
}

fn repo_path(root: &Path) -> &Path {
    root
}

fn open_draft(state: &mut GitState, app: &mut RustChamber) {
    if state.status.staged_count() == 0 {
        app.model.toast(
            ToastKind::Warning,
            "Stage files before drafting a commit message.",
        );
        return;
    }
    match resolve_commit_model(app) {
        Some(resolved) => {
            let request_id = state
                .draft_request_seq
                .max(app.model.commit_draft.request_id)
                .saturating_add(1);
            state.draft_request_seq = request_id;
            state.draft_request = Some(request_id);
            state.draft_previous = state.message.clone();
            state.draft_model = format!("{} ({})", resolved.model.key(), resolved.source.label());
            state.draft_pending = true;
            state.draft_notice = None;
            state.draft_highlights.clear();
            app.model.commit_draft.request_id = request_id;
            app.model.commit_draft.workspace = state.start.clone();
            app.model.commit_draft.pending = true;
            app.model.commit_draft.result = None;
            app.backend.send(rchamber_app::Action::DraftCommitMessage {
                workspace: state.start.clone(),
                request_id,
                model: Some(resolved.model),
            });
        }
        None => {
            state.message = generated_message(state);
            state.draft_highlights.clear();
            state.draft_pending = false;
            state.draft_request = None;
            state.draft_model.clear();
            state.draft_notice = Some(
                "No model is available, so a simple message was built from the staged files. Pick a helper model in Settings → Git to draft with AI."
                    .into(),
            );
        }
    }
}

fn weights_changed(actions: &Actions) -> bool {
    !actions.stage_all.is_empty() || !actions.unstage_all.is_empty()
}

fn report(
    ctx: &egui::Context,
    state: &mut GitState,
    app: &mut RustChamber,
    result: Result<(), GitError>,
    success: &str,
    now: f64,
) {
    match result {
        Ok(()) => app.model.toast(ToastKind::Success, success),
        Err(error) => app.model.toast(ToastKind::Error, format!("Git: {error}")),
    }
    spawn_refresh(ctx, state, now);
}

fn status_color(p: &Palette, letter: char) -> Color32 {
    match letter {
        'A' => p.green,
        'M' => p.diff_modified,
        'D' => p.red,
        'R' | 'C' => p.blue,
        'U' => p.green,
        'T' => p.info_text,
        _ => p.fg_muted,
    }
}

fn file_visual(path: &str, p: &Palette) -> (Icon, Color32) {
    let extension = path
        .rsplit_once('.')
        .map(|(_, value)| value.to_ascii_lowercase())
        .unwrap_or_default();
    let icon = match extension.as_str() {
        "sh" | "bash" | "zsh" => Icon::Terminal,
        _ => Icon::File,
    };
    (icon, p.fg_muted)
}

fn commit_time(seconds: i64) -> String {
    use chrono::TimeZone;
    chrono::Local
        .timestamp_opt(seconds, 0)
        .single()
        .map(|time| time.format("%b %-d, %Y %H:%M").to_string())
        .unwrap_or_default()
}

fn patch_view(ui: &mut Ui, p: &Palette, files: &[FileDiff]) {
    let added_bg = p.over(p.bg, p.wash(p.green, 37));
    let removed_bg = p.over(p.bg, p.wash(p.red, 37));
    let hunk_bg = p.over(p.bg, p.wash(p.blue, 32));
    ScrollArea::both()
        .id_salt("git-patch")
        .max_height(PATCH_MAX_HEIGHT)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            let mut total = 0usize;
            for file in files {
                for line in file.patch.lines() {
                    if total >= 800 {
                        ui.label(
                            RichText::new("Diff truncated — open the file for the rest.")
                                .font(theme::font(12.0))
                                .color(p.fg_muted),
                        );
                        return;
                    }
                    total += 1;
                    let font = theme::font_mono(11.5);
                    let galley =
                        ui.painter()
                            .layout_no_wrap(line.to_string(), font.clone(), p.body);
                    let (rect, _) = ui.allocate_exact_size(
                        Vec2::new(
                            galley.size().x.max(10.0),
                            20.0_f32.max(galley.size().y + 3.0),
                        ),
                        Sense::hover(),
                    );
                    let (color, background) = match diff_line_style(line) {
                        DiffLine::Added => (p.green, Some(added_bg)),
                        DiffLine::Removed => (p.red, Some(removed_bg)),
                        DiffLine::Hunk => (p.blue, Some(hunk_bg)),
                        DiffLine::Meta => (p.fg_muted, None),
                        DiffLine::Context => (p.body, None),
                    };
                    if let Some(background) = background {
                        ui.painter().rect_filled(
                            rect.expand2(Vec2::new(8.0, 0.0)),
                            0.0,
                            background,
                        );
                    }
                    ui.painter().galley(rect.min, galley, color);
                }
            }
        });
}

fn empty_state(ui: &mut Ui, p: &Palette, state: &GitState, actions: &mut Actions) {
    ui.add_space(24.0);
    ui.vertical_centered(|ui| {
        icons::icon(ui, Icon::Branch, 28.0, p.fg_muted);
        ui.add_space(12.0);
        ui.label(
            RichText::new("Not a git repository")
                .font(theme::font_semibold(14.0))
                .color(p.fg),
        );
        ui.add_space(4.0);
        ui.label(
            RichText::new(shorten_path(&state.start, 52))
                .font(theme::font_mono(12.0))
                .color(p.fg_muted),
        );
        ui.add_space(6.0);
        ui.label(
            RichText::new("Track changes, stage files and commit without leaving RustChamber.")
                .font(theme::font(12.5))
                .color(p.fg_muted),
        );
        ui.add_space(14.0);
        if widgets::primary_button(ui, "Initialize repository", Some(Icon::Plus), p).clicked() {
            actions.init = true;
        }
    });
}

#[derive(Clone, Debug, Default)]
struct DirtySwitchState {
    root: PathBuf,
    target: String,
    start_point: Option<String>,
    prompt: DirtySwitchPrompt,
    message: String,
    error: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitchResult {
    Switched,
    NeedsPrompt,
}

fn dirty_switch_id() -> Id {
    Id::unique("rchamber-git-dirty-switch-state")
}

/// Starts a branch switch. Clean trees switch immediately; dirty trees open
/// the shared dirty-switch modal instead of touching the working tree.
pub fn request_switch(
    ctx: &egui::Context,
    root: &Path,
    target: &str,
    start_point: Option<&str>,
) -> Result<SwitchResult, String> {
    let status = rchamber_git::status(root).map_err(|error| error.to_string())?;
    match plan_switch(&status, target, start_point) {
        SwitchPlan::Clean => {
            match start_point {
                Some(_) => rchamber_git::checkout_new_branch_at(root, target, start_point),
                None => rchamber_git::checkout(root, target),
            }
            .map_err(|error| error.to_string())?;
            crate::palette::invalidate_branch_cache(ctx);
            request_refresh(ctx);
            Ok(SwitchResult::Switched)
        }
        SwitchPlan::Prompt(prompt) => {
            ctx.data_mut(|data| {
                data.insert_temp(
                    dirty_switch_id(),
                    DirtySwitchState {
                        root: root.to_path_buf(),
                        target: target.to_string(),
                        start_point: start_point.map(str::to_string),
                        prompt,
                        message: format!("WIP: switch to {target}"),
                        error: None,
                    },
                )
            });
            ctx.request_repaint();
            Ok(SwitchResult::NeedsPrompt)
        }
    }
}

/// Renders the shared dirty-switch modal (used by the Git panel, the palette
/// `:` checkout and branch-at-commit).
pub fn show_dirty_switch_modal(ctx: &egui::Context, app: &mut RustChamber) {
    let Some(mut state) = ctx.data(|data| data.get_temp::<DirtySwitchState>(dirty_switch_id()))
    else {
        return;
    };
    let p = app.palette.clone();
    let modal_id = Id::unique("rchamber-git-dirty-switch-modal");
    let mut choice: Option<SwitchChoice> = None;
    let mut cancel = false;
    let modal = crate::overlay::Modal::new(modal_id, "Uncommitted changes")
        .width(480.0)
        .show(ctx, |ui| {
            let current = state
                .prompt
                .current_branch
                .clone()
                .unwrap_or_else(|| "detached HEAD".into());
            ui.label(
                RichText::new(format!(
                    "Switching to {} would leave {} changed file{} on {}.",
                    state.target,
                    state.prompt.file_count,
                    if state.prompt.file_count == 1 {
                        ""
                    } else {
                        "s"
                    },
                    current
                ))
                .font(theme::font(13.0))
                .color(p.fg),
            );
            if let Some(start) = state.start_point.as_deref() {
                ui.add_space(4.0);
                muted(
                    ui,
                    &p,
                    &format!("A new branch will be created at {}.", short_hash(start)),
                );
            }
            ui.add_space(4.0);
            muted(
                ui,
                &p,
                "Choose what to do with your uncommitted changes. Nothing is discarded.",
            );
            ui.add_space(8.0);
            widgets::section_label(ui, "Commit message / stash message", &p);
            widgets::text_field(
                ui,
                &mut state.message,
                "Message",
                &p,
                Id::unique("dirty-switch-message"),
            );
            if let Some(error) = state.error.as_deref() {
                ui.add_space(6.0);
                ui.label(
                    RichText::new(error)
                        .font(theme::font(12.0))
                        .color(p.error_text),
                );
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                if widgets::ghost_button(ui, "Cancel", None, &p).clicked() {
                    cancel = true;
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::button(
                        ui,
                        "Commit and switch",
                        Some(Icon::Check),
                        widgets::ButtonVariant::Primary,
                        widgets::ButtonSize::Sm,
                        &p,
                    )
                    .clicked()
                    {
                        choice = Some(SwitchChoice::CommitAndSwitch);
                    }
                    if widgets::button(
                        ui,
                        "Stash and switch",
                        Some(Icon::Layers),
                        widgets::ButtonVariant::Outline,
                        widgets::ButtonSize::Sm,
                        &p,
                    )
                    .clicked()
                    {
                        choice = Some(SwitchChoice::StashAndSwitch);
                    }
                });
            });
        });
    if cancel || (choice.is_none() && modal.result.cancel_reason().is_some()) {
        ctx.data_mut(|data| data.remove_temp::<DirtySwitchState>(dirty_switch_id()));
        crate::overlay::restore_focus(ctx, modal_id);
        return;
    }
    let Some(choice) = choice else {
        ctx.data_mut(|data| data.insert_temp(dirty_switch_id(), state));
        return;
    };
    match apply_switch(&state.root, &state.prompt, choice, &state.message) {
        Ok(outcome) => {
            ctx.data_mut(|data| data.remove_temp::<DirtySwitchState>(dirty_switch_id()));
            crate::overlay::restore_focus(ctx, modal_id);
            crate::palette::invalidate_branch_cache(ctx);
            request_refresh(ctx);
            let message = switch_success_message(&state.target, outcome);
            app.model.toast(ToastKind::Success, message);
        }
        Err(error) => {
            state.error = Some(error.to_string());
            ctx.data_mut(|data| data.insert_temp(dirty_switch_id(), state));
            ctx.request_repaint();
        }
    }
}

fn switch_success_message(target: &str, outcome: SwitchOutcome) -> String {
    if outcome.committed {
        format!("Committed changes and switched to {target}")
    } else if outcome.stashed {
        format!("Stashed changes and switched to {target}")
    } else {
        format!("Switched to {target}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn visibility_stays_open_across_idle_and_marks_reopened_after_hide() {
        let ctx = egui::Context::default();

        // First open before load completes is not a reopen.
        assert!(!mark_visible_and_check_reopened(&ctx, false));
        // Staying visible (even after a long idle gap) does not trigger a reopen refresh.
        assert!(!mark_visible_and_check_reopened(&ctx, true));

        // Hiding and showing again marks the loaded surface as reopened once.
        mark_hidden(&ctx);
        assert!(mark_visible_and_check_reopened(&ctx, true));
        assert!(!mark_visible_and_check_reopened(&ctx, true));
    }

    #[test]
    fn branch_names_reject_unsafe_values() {
        assert!(valid_branch_name("feature/git-panel"));
        assert!(!valid_branch_name(""));
        assert!(!valid_branch_name("-flag"));
        assert!(!valid_branch_name("has space"));
        assert!(!valid_branch_name("a..b"));
        assert!(!valid_branch_name("bad~name"));
    }

    #[test]
    fn highlight_bullets_append_once() {
        let mut message = "Add journal".to_string();
        append_highlight(&mut message, "Records intents first");
        assert_eq!(message, "Add journal\n\n- Records intents first\n");
        append_highlight(&mut message, "Records intents first");
        assert_eq!(message, "Add journal\n\n- Records intents first\n");
        append_highlight(&mut message, "Second point");
        assert!(message.contains("- Second point"));
    }

    #[test]
    fn upstream_splitting_prefers_known_remotes() {
        let remotes = vec![Remote {
            name: "my/fork".into(),
            url: "https://github.com/o/r.git".into(),
        }];
        assert_eq!(
            split_upstream("my/fork/main", &remotes),
            Some(("my/fork".to_string(), "main".to_string()))
        );
        assert_eq!(
            split_upstream("origin/main", &[]),
            Some(("origin".to_string(), "main".to_string()))
        );
    }
}

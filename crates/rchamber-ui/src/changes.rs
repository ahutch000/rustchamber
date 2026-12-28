use std::collections::{BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use eframe::egui::text::{LayoutJob, TextFormat};
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, Id, Key, Layout, Margin, Modifiers, Pos2, Rect,
    RichText, ScrollArea, Sense, Stroke, Ui, UiBuilder, Vec2,
};
use rchamber_api::models::{FileDiff, Message, Part};
use rchamber_app::{Action, GitBlob, GitFileOp};
use rchamber_git::{
    FilePatch, HunkLineKind, NativeFileDiff, parse_file_patch, select_hunk_patch,
    select_lines_patch,
};

use crate::app::RustChamber;
use crate::diff_comments::{
    self, CommentDraft, CommentSide, CommentStore, DiffComment, format_comment, format_comments,
    snippet_matches,
};
use crate::diff_media::{self, NotebookDiffRow};
use crate::diff_syntax::{self, SyntaxKind, SyntaxSpan, TokenizerState};
use crate::icons::{self, Icon};
use crate::surfaces;
use crate::theme::{self, Palette};
use crate::widgets;
use crate::xlsx_diff;

const GATE_LINES: usize = 500;
const PAGE_LINES: usize = 400;
const FILE_HEADER_HEIGHT: f32 = 36.0;
const ROW_HEIGHT: f32 = 22.0;
const HUNK_HEIGHT: f32 = 24.0;
const META_HEIGHT: f32 = 18.0;
const TOOLBAR_HEIGHT: f32 = 36.0;
const TOOLBAR_WIDE: f32 = 900.0;
const TOOLBAR_TIGHT: f32 = 600.0;
const DIFF_FONT: f32 = 12.0;
const NUM_WIDTH: f32 = 38.0;
const SIGN_WIDTH: f32 = 22.0;
const CODE_PAD: f32 = 10.0;
const PATCH_MAX_HEIGHT: f32 = 360.0;
const MAX_PATCH_COLUMNS: usize = 4000;
const INDENT: f32 = 12.0;
const SELECT_WIDTH: f32 = 22.0;
const COMMENT_WIDTH: f32 = 20.0;
const COMMENT_GAP: f32 = 6.0;
const EDITOR_HEIGHT: f32 = 168.0;
const SECTION_HEADER_HEIGHT: f32 = 28.0;
const AUTO_REFRESH_MS: f64 = 2_000.0;
const ERROR_RETRY_MS: f64 = 5_000.0;
const NOTEBOOK_TEXT_LIMIT: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy, PartialEq, Eq)]
enum DiffMode {
    Unified,
    Split,
}

impl DiffMode {
    fn index(self) -> u8 {
        match self {
            DiffMode::Unified => 0,
            DiffMode::Split => 1,
        }
    }

    fn from_index(value: u8) -> Self {
        if value == 1 {
            DiffMode::Split
        } else {
            DiffMode::Unified
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Scope {
    Changed,
    Turn,
    Branch,
}

impl Scope {
    fn index(self) -> u8 {
        match self {
            Scope::Changed => 0,
            Scope::Turn => 1,
            Scope::Branch => 2,
        }
    }

    fn from_index(value: u8) -> Self {
        match value {
            1 => Scope::Turn,
            2 => Scope::Branch,
            _ => Scope::Changed,
        }
    }

    fn is_branch(self) -> bool {
        matches!(self, Scope::Branch)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Side {
    Unstaged,
    Staged,
}

impl Side {
    fn index(self) -> u8 {
        match self {
            Side::Unstaged => 0,
            Side::Staged => 1,
        }
    }

    fn reverse(self) -> bool {
        matches!(self, Side::Staged)
    }
}

#[derive(Clone, Copy)]
enum Entry<'a> {
    Native {
        side: Side,
        diff: &'a NativeFileDiff,
    },
    Server {
        diff: &'a FileDiff,
    },
    /// Committed change on the current branch against a base revision. Branch
    /// diffs are read-only: nothing can be staged or discarded from them.
    Branch {
        diff: &'a NativeFileDiff,
    },
}

impl<'a> Entry<'a> {
    fn path(&self) -> &'a str {
        match self {
            Entry::Native { diff, .. } | Entry::Branch { diff } => &diff.file,
            Entry::Server { diff } => &diff.file,
        }
    }

    fn patch(&self) -> &'a str {
        match self {
            Entry::Native { diff, .. } | Entry::Branch { diff } => &diff.patch,
            Entry::Server { diff } => &diff.patch,
        }
    }

    fn additions(&self) -> u32 {
        match self {
            Entry::Native { diff, .. } | Entry::Branch { diff } => diff.additions,
            Entry::Server { diff } => diff.additions,
        }
    }

    fn deletions(&self) -> u32 {
        match self {
            Entry::Native { diff, .. } | Entry::Branch { diff } => diff.deletions,
            Entry::Server { diff } => diff.deletions,
        }
    }

    fn status(&self) -> &str {
        match self {
            Entry::Native { diff, .. } | Entry::Branch { diff } => &diff.status,
            Entry::Server { diff } => diff.status.as_deref().unwrap_or("modified"),
        }
    }

    fn old_path(&self) -> Option<&str> {
        match self {
            Entry::Native { diff, .. } | Entry::Branch { diff } => diff.old_path.as_deref(),
            Entry::Server { .. } => None,
        }
    }

    fn native_side(&self) -> Option<Side> {
        match self {
            Entry::Native { side, .. } => Some(*side),
            Entry::Server { .. } | Entry::Branch { .. } => None,
        }
    }

    /// Native diff entry for the rich media views, with `None` side for
    /// read-only branch entries.
    fn native_diff(&self) -> Option<(Option<Side>, &'a NativeFileDiff)> {
        match self {
            Entry::Native { side, diff } => Some((Some(*side), diff)),
            Entry::Branch { diff } => Some((None, diff)),
            Entry::Server { .. } => None,
        }
    }

    fn more(&self) -> bool {
        match self {
            Entry::Native { .. } | Entry::Branch { .. } => false,
            Entry::Server { diff } => diff.more.unwrap_or(false),
        }
    }

    fn key(&self, workspace: &str, scope: Scope, session: Option<&str>) -> String {
        match self {
            Entry::Native { side, diff } => {
                format!("n|{workspace}|{}|{}", side.index(), diff.file)
            }
            Entry::Branch { diff } => format!("b|{workspace}|{}", diff.file),
            Entry::Server { diff } => format!(
                "s|{}|{}|{}",
                session.unwrap_or("session"),
                scope.index(),
                diff.file
            ),
        }
    }

    fn is_branch(&self) -> bool {
        matches!(self, Entry::Branch { .. })
    }

    fn binary(&self) -> bool {
        match self {
            Entry::Native { diff, .. } | Entry::Branch { diff } => {
                diff.binary || diff_media::patch_is_binary(&diff.patch)
            }
            Entry::Server { diff } => diff_media::patch_is_binary(&diff.patch),
        }
    }
}

#[derive(Default)]
struct Pending {
    blobs: Vec<String>,
    compose: Vec<String>,
    apply: Option<PendingApply>,
    files: Option<(GitFileOp, Vec<String>)>,
    refresh_git: bool,
    refresh_server: bool,
    /// `Some(None)` reloads the auto-detected base, `Some(Some(base))` loads
    /// that base explicitly.
    branch_request: Option<Option<String>>,
}

enum PendingApply {
    Hunk {
        file: String,
        patch: String,
        reverse: bool,
    },
    Lines {
        file: String,
        patch: String,
        reverse: bool,
    },
}

impl Pending {
    fn queue_blob(&mut self, spec: &str) {
        if !self.blobs.iter().any(|existing| existing == spec) {
            self.blobs.push(spec.to_string());
        }
    }

    fn queue_file(&mut self, path: &str, operation: GitFileOp) {
        match &mut self.files {
            Some((existing, paths)) if *existing == operation => {
                if !paths.iter().any(|existing| existing == path) {
                    paths.push(path.to_string());
                }
            }
            Some(_) => {}
            None => self.files = Some((operation, vec![path.to_string()])),
        }
    }
}

// --- find in changes (pure matcher) -----------------------------------------

/// One search hit anchored to a logical diff line. `hunk`/`line` match the
/// coordinates carried by rendered `Cell`s, so split and unified modes both
/// highlight without duplicating context rows.
#[derive(Clone, Debug, PartialEq, Eq)]
struct FindMatch {
    path: String,
    hunk: usize,
    line: usize,
    start: usize,
    end: usize,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct FindReport {
    matches: Vec<FindMatch>,
    binary_skipped: usize,
    files_searched: usize,
}

/// A file offered to the find matcher.
struct FindFile<'a> {
    path: &'a str,
    patch: &'a str,
    binary: bool,
}

fn find_in_changes(query: &str, files: &[FindFile<'_>]) -> FindReport {
    let needle: Vec<char> = query
        .trim()
        .chars()
        .map(|ch| ch.to_ascii_lowercase())
        .collect();
    let mut report = FindReport::default();
    if needle.is_empty() {
        return report;
    }
    for file in files {
        if file.binary || diff_media::patch_is_binary(file.patch) {
            report.binary_skipped += 1;
            continue;
        }
        let Some(parsed) = parse_rows_patch(file.patch) else {
            continue;
        };
        if parsed.hunks.is_empty() {
            continue;
        }
        report.files_searched += 1;
        for (hunk_index, hunk) in parsed.hunks.iter().enumerate() {
            for (line_index, line) in hunk.lines.iter().enumerate() {
                if !matches!(
                    line.kind,
                    HunkLineKind::Context | HunkLineKind::Added | HunkLineKind::Removed
                ) {
                    continue;
                }
                let display = expand_tabs(line.text.strip_suffix('\r').unwrap_or(&line.text));
                let haystack: Vec<char> =
                    display.chars().map(|ch| ch.to_ascii_lowercase()).collect();
                if haystack.len() < needle.len() {
                    continue;
                }
                let mut start = 0usize;
                while start + needle.len() <= haystack.len() {
                    if haystack[start..start + needle.len()] == needle[..] {
                        report.matches.push(FindMatch {
                            path: file.path.to_string(),
                            hunk: hunk_index,
                            line: line_index,
                            start,
                            end: start + needle.len(),
                        });
                        start += needle.len().max(1);
                    } else {
                        start += 1;
                    }
                }
            }
        }
    }
    report
}

/// Highlight spans for one rendered cell: `(start, end, is_active)` in char
/// indices into the expanded cell text.
fn cell_find_spans(
    report: &FindReport,
    active: Option<usize>,
    path: &str,
    hunk: usize,
    line: usize,
) -> Vec<(usize, usize, bool)> {
    let mut spans = Vec::new();
    for (index, found) in report.matches.iter().enumerate() {
        if found.path == path && found.hunk == hunk && found.line == line {
            spans.push((found.start, found.end, active == Some(index)));
        }
    }
    spans
}

/// Find bar state persisted per workspace/scope while the panel is open.
#[derive(Clone, Default)]
struct FindState {
    query: String,
    active: usize,
    /// Last active match scrolled into view, so navigation scrolls once.
    scrolled: Option<(String, usize, usize, usize)>,
}

/// Borrowed view of the find state plus results for rendering.
struct FindView<'a> {
    report: &'a FindReport,
    active: Option<usize>,
    active_match: Option<&'a FindMatch>,
    /// The active match when it still needs to be scrolled into view.
    scroll_match: Option<&'a FindMatch>,
}

impl<'a> FindView<'a> {
    fn spans(&self, path: &str, hunk: usize, line: usize) -> Vec<(usize, usize, bool)> {
        cell_find_spans(self.report, self.active, path, hunk, line)
    }
}

// --- reviewed files ---------------------------------------------------------

/// Scope fingerprint used in the persisted reviewed-files key. The same key
/// shape is shared with future walkthrough progress.
fn scope_fingerprint(scope: Scope, session: Option<&str>, branch: Option<&str>) -> String {
    match scope {
        Scope::Changed => "changed".to_string(),
        Scope::Turn => format!("turn:{}", session.unwrap_or("none")),
        Scope::Branch => format!("branch:{}", branch.unwrap_or("auto")),
    }
}

pub struct ReviewedState {
    pub(crate) key: String,
    pub(crate) set: BTreeSet<String>,
    pub(crate) changed: bool,
}

impl ReviewedState {
    fn load(store: &rchamber_app::WorkspaceStore, key: String) -> Self {
        let set = store.reviewed_paths(&key).iter().cloned().collect();
        Self {
            key,
            set,
            changed: false,
        }
    }

    pub(crate) fn contains(&self, path: &str) -> bool {
        self.set.contains(path)
    }

    pub(crate) fn toggle(&mut self, path: &str) {
        if !self.set.remove(path) {
            self.set.insert(path.to_string());
        }
        self.changed = true;
    }

    fn apply(&mut self, store: &mut rchamber_app::WorkspaceStore) {
        if self.changed {
            store.replace_reviewed(&self.key, self.set.iter().cloned());
            self.changed = false;
        }
    }
}

fn visible_entries<'a>(
    entries: &[Entry<'a>],
    unreviewed_only: bool,
    reviewed: &ReviewedState,
) -> Vec<Entry<'a>> {
    entries
        .iter()
        .copied()
        .filter(|entry| !unreviewed_only || !reviewed.contains(entry.path()))
        .collect()
}

pub fn show(ui: &mut Ui, app: &mut RustChamber) {
    let p = app.palette.clone();
    let workspace = app.workspace_directory();
    app.model.git_sync_workspace(&workspace);
    let now_ms = rchamber_app::now_ms();

    // Poll the worktree only while the Changes surface is visible. The request
    // runs off the UI thread and the backend answers with a stamped snapshot.
    let should_refresh = {
        let git = &app.model.git;
        if git.applying || git.loading {
            false
        } else if !git.loaded {
            true
        } else if git.error.is_some() {
            now_ms - git.refreshed_at > ERROR_RETRY_MS
        } else {
            now_ms - git.refreshed_at > AUTO_REFRESH_MS
        }
    };
    if should_refresh && let Some(request_id) = app.model.git_request_refresh(&workspace) {
        app.backend.send(Action::GitRefresh {
            workspace: workspace.clone(),
            request_id,
        });
    }

    let session_id = app.model.active_id().map(str::to_string);
    let mode_id = Id::unique(("changes-mode", session_id.clone()));
    let mut mode = DiffMode::from_index(ui.memory(|m| m.data.get_temp::<u8>(mode_id).unwrap_or(0)));
    let spin_id = Id::unique(("changes-spin", session_id.clone()));
    let now_ui = ui.input(|input| input.time);
    let server_spinning = ui
        .memory(|m| m.data.get_temp::<f64>(spin_id))
        .is_some_and(|until| now_ui < until);
    let scope_id = Id::unique(("changes-scope", session_id.clone()));
    let mut scope = Scope::from_index(ui.memory(|m| {
        m.data
            .get_temp::<u8>(scope_id)
            .unwrap_or(Scope::Changed.index())
    }));

    let native_ready = app.model.git.root.is_some();
    let git_loading = app.model.git.loading;
    let git_loaded = app.model.git.loaded;
    let git_error = app.model.git.error.clone();
    let git_truncated = app.model.git.truncated;
    let applying = app.model.git.applying;
    let revision = app.model.git.revision;
    let staged_paths: HashSet<String> = app
        .model
        .git
        .status
        .as_ref()
        .map(|status| status.staged().map(|file| file.path.clone()).collect())
        .unwrap_or_default();

    // Read-only branch comparison state (metadata cloned; files taken below).
    let branch_upstream = app.model.git.branch.upstream.clone();
    let branch_base = app.model.git.branch.base.clone();
    let branch_label = app.model.git.branch.label.clone();
    let branch_branches = app.model.git.branch.branches.clone();
    let branch_loaded = app.model.git.branch.loaded;
    let branch_loading = app.model.git.branch.loading;
    let branch_error = app.model.git.branch.error.clone();
    let branch_truncated = app.model.git.branch.truncated;
    let effective_branch_label = branch_label.clone().or_else(|| branch_upstream.clone());
    let unreviewed_id = Id::unique(("changes-unreviewed-only", workspace.clone()));
    let unreviewed_only_initial = ui
        .memory(|m| m.data.get_temp::<bool>(unreviewed_id))
        .unwrap_or(false);
    let mut unreviewed_only = unreviewed_only_initial;

    // Reviewed files are persisted per workspace and scope fingerprint.
    let reviewed_key = rchamber_app::workspace::reviewed_key(
        &workspace,
        &scope_fingerprint(
            scope,
            session_id.as_deref(),
            effective_branch_label.as_deref(),
        ),
    );
    let mut reviewed = ReviewedState::load(&app.model.workspace_store, reviewed_key);

    // Jump target set by the walkthrough view; consumed by the diff view.
    let jump_id = Id::unique((
        "changes-jump",
        workspace.clone(),
        session_id.clone(),
        scope.index(),
    ));
    let jump_target = ui.memory(|m| m.data.get_temp::<crate::walkthrough::JumpRequest>(jump_id));
    if jump_target.is_some() {
        unreviewed_only = false;
    }

    // Find in changes state survives per workspace/session/scope while open.
    let find_id = Id::unique((
        "changes-find",
        workspace.clone(),
        session_id.clone(),
        scope.index(),
    ));
    let mut find_state = ui
        .memory(|m| m.data.get_temp::<FindState>(find_id))
        .unwrap_or_default();
    let find_field_id = Id::unique((
        "changes-find-field",
        workspace.clone(),
        session_id.clone(),
        scope.index(),
    ));
    let focus_find = ui.input_mut(|input| {
        input.consume_key(Modifiers::COMMAND, Key::F) || input.consume_key(Modifiers::CTRL, Key::F)
    });

    let view_id = Id::unique(("changes-view-mode", session_id.clone(), workspace.clone()));
    let mut wal_view = ui.memory(|m| m.data.get_temp::<u8>(view_id)).unwrap_or(0) == 1;
    let mut close = false;
    let mut toggle_expanded = false;
    let tabs = [
        surfaces::PanelTab::new("Changes", Icon::Diff).active(!wal_view),
        surfaces::PanelTab::new("Walkthrough", Icon::Spark).active(wal_view),
    ];
    let header = surfaces::panel_header(
        ui,
        &p,
        &tabs,
        |_| {},
        |ui| {
            if surfaces::close_button(ui, &p).clicked() {
                close = true;
            }
            if surfaces::expand_button(ui, &p, app.ui.expanded).clicked() {
                toggle_expanded = true;
            }
        },
    );
    if let Some(selected) = header.select {
        let next = selected == 1;
        if next != wal_view {
            wal_view = next;
            ui.memory_mut(|m| {
                m.data.insert_temp(view_id, if next { 1u8 } else { 0u8 });
            });
        }
    }
    if close {
        app.ui.show_changes = false;
        app.ui.context_open = false;
    }
    if toggle_expanded {
        app.ui.expanded = !app.ui.expanded;
    }

    let use_native = scope == Scope::Changed && native_ready;
    let branch_scope = scope.is_branch();
    let server_needed = !use_native && !branch_scope;

    // The turn count is needed by the scope menu even while the native view is
    // active, so compute it from the active chat before taking its diff.
    let turn_paths = app
        .model
        .active
        .as_ref()
        .map(last_turn_paths)
        .unwrap_or_default();
    let turn_count = app
        .model
        .active
        .as_ref()
        .map(|chat| {
            chat.diff
                .iter()
                .filter(|file| turn_paths.iter().any(|path| path_matches(path, &file.file)))
                .count()
        })
        .unwrap_or(0);
    let server_loading = app.model.active.as_ref().is_some_and(|chat| chat.loading);
    let server_files = if server_needed {
        app.model
            .active
            .as_mut()
            .map(|chat| std::mem::take(&mut chat.diff))
            .unwrap_or_default()
    } else {
        Vec::new()
    };
    let branch_files = if branch_scope && native_ready {
        std::mem::take(&mut app.model.git.branch.files)
    } else {
        Vec::new()
    };
    let unstaged = std::mem::take(&mut app.model.git.unstaged);
    let staged = std::mem::take(&mut app.model.git.staged);

    let mut comments = diff_comments::load_store(ui.ctx(), &workspace);
    let mut draft = diff_comments::load_draft(ui.ctx(), &workspace);
    let mut pending = Pending::default();
    let mut next_scope: Option<Scope> = None;
    let mut next_mode: Option<DiffMode> = None;
    let mut scope_loaded = false;
    let mut present_paths: HashSet<String> = HashSet::new();
    let mut branch_picked: Option<String> = None;
    let branch_auto_load =
        branch_scope && native_ready && !branch_loaded && !branch_loading && branch_error.is_none();

    {
        let mut staged_entries: Vec<Entry> = Vec::new();
        let mut unstaged_entries: Vec<Entry> = Vec::new();
        let mut server_entries: Vec<Entry> = Vec::new();
        let mut branch_entries: Vec<Entry> = Vec::new();
        if use_native {
            for diff in &staged {
                staged_entries.push(Entry::Native {
                    side: Side::Staged,
                    diff,
                });
            }
            for diff in &unstaged {
                unstaged_entries.push(Entry::Native {
                    side: Side::Unstaged,
                    diff,
                });
            }
            scope_loaded = git_loaded;
        } else if branch_scope {
            if native_ready {
                for diff in &branch_files {
                    branch_entries.push(Entry::Branch { diff });
                }
                scope_loaded = branch_loaded && !branch_loading && branch_base.is_some();
            }
        } else {
            for file in &server_files {
                if scope == Scope::Changed
                    || turn_paths.iter().any(|path| path_matches(path, &file.file))
                {
                    server_entries.push(Entry::Server { diff: file });
                }
            }
            scope_loaded = !server_loading;
        }
        let all_entries: Vec<Entry> = staged_entries
            .iter()
            .chain(unstaged_entries.iter())
            .chain(branch_entries.iter())
            .chain(server_entries.iter())
            .copied()
            .collect();
        let total_entries = all_entries.len();
        let mut additions = 0u32;
        let mut deletions = 0u32;
        for entry in &all_entries {
            additions += entry.additions();
            deletions += entry.deletions();
            present_paths.insert(entry.path().to_string());
        }
        let file_count = present_paths.len();
        let reviewed_count = present_paths
            .iter()
            .filter(|path| reviewed.contains(path))
            .count();

        let mut stage_targets: Vec<String> = Vec::new();
        let mut unstage_targets: Vec<String> = Vec::new();
        let mut discard_targets: Vec<String> = Vec::new();
        for entry in &unstaged_entries {
            stage_targets.push(entry.path().to_string());
            discard_targets.push(entry.path().to_string());
        }
        for entry in &staged_entries {
            unstage_targets.push(entry.path().to_string());
            if let Some(old) = entry.old_path() {
                unstage_targets.push(old.to_string());
            }
        }
        for entry in &server_entries {
            if native_ready {
                if path_is_staged(&staged_paths, entry.path()) {
                    unstage_targets.push(entry.path().to_string());
                } else {
                    stage_targets.push(entry.path().to_string());
                }
            }
        }
        dedup_paths(&mut stage_targets);
        dedup_paths(&mut unstage_targets);
        dedup_paths(&mut discard_targets);

        let toolbar = workbench_toolbar(
            ui,
            &p,
            &ToolbarInputs {
                scope,
                native: use_native,
                files: total_entries,
                turn: turn_count,
                branch_files: branch_entries.len(),
                branch_label: effective_branch_label.as_deref(),
                additions,
                deletions,
                mode,
                can_stage: !stage_targets.is_empty(),
                can_unstage: !unstage_targets.is_empty(),
                can_discard: !discard_targets.is_empty(),
                applying,
                comments: comments.count(),
            },
        );
        if let Some(next) = toolbar.scope
            && next != scope
        {
            next_scope = Some(next);
            scope = next;
        }
        if let Some(next) = toolbar.mode
            && next != mode
        {
            next_mode = Some(next);
            mode = next;
        }
        if toolbar.stage_all && !applying {
            for path in &stage_targets {
                pending.queue_file(path, GitFileOp::Stage);
            }
        } else if toolbar.unstage_all && !applying {
            for path in &unstage_targets {
                pending.queue_file(path, GitFileOp::Unstage);
            }
        } else if toolbar.discard_all && !applying {
            for path in &discard_targets {
                pending.queue_file(path, GitFileOp::Discard);
            }
        }
        if toolbar.attach_comments && comments.count() > 0 {
            pending.compose.push(format_comments(&comments.sorted()));
        }

        let loading = (use_native && !git_loaded && git_loading)
            || (branch_scope && native_ready && !branch_loaded && branch_loading)
            || (server_needed
                && total_entries == 0
                && app.model.active.as_ref().is_some_and(|chat| chat.loading));

        if branch_auto_load {
            pending.branch_request = Some(None);
        }

        if wal_view {
            let source_files: Vec<rchamber_app::walkthrough::SourceFile> = all_entries
                .iter()
                .map(|entry| rchamber_app::walkthrough::SourceFile {
                    path: entry.path().to_string(),
                    patch: entry.patch().to_string(),
                    binary: entry.binary(),
                })
                .collect();
            let index_id = Id::unique((
                "changes-walkthrough-index",
                workspace.clone(),
                session_id.clone(),
                scope.index(),
            ));
            let (content_hash, current_index) =
                cached_walkthrough_index(ui.ctx(), index_id, &source_files);
            let mut present_paths_sorted: Vec<String> = present_paths.iter().cloned().collect();
            present_paths_sorted.sort();
            let source = walkthrough_source_for(
                scope,
                use_native,
                branch_base.as_deref(),
                effective_branch_label.as_deref(),
                session_id.as_deref(),
                &present_paths_sorted,
            );
            let language = walkthrough_language(app.extension_locale());
            let model_choice = rchamber_app::walkthrough::resolve_model(
                app.ui.walkthrough_model.as_ref(),
                app.settings.housekeeping_model.as_ref(),
                app.model
                    .active
                    .as_ref()
                    .and_then(|chat| chat.model.as_ref()),
                &app.model.models,
                &app.settings.hidden_providers,
            );
            let model_options = rchamber_app::walkthrough::enabled_model_options(
                &app.model.models,
                &app.settings.hidden_providers,
            );
            let lookup_key = match (&model_choice, &source) {
                (Ok(model), Some(source)) => Some(format!(
                    "{}\n{}\n{}\n{}",
                    source.target(),
                    model.reference.key(),
                    language,
                    content_hash
                )),
                _ => None,
            };
            if let (Ok(model), Some(source)) = (&model_choice, &source) {
                let target = source.target();
                if let Some(entry) = &app.model.walkthrough.entry
                    && (entry.target != target
                        || entry.model != model.reference.key()
                        || entry.language != language)
                {
                    app.model.walkthrough.entry = None;
                    app.model.walkthrough.error = None;
                    app.model.walkthrough.lookup_key = None;
                }
            }
            if let (Ok(model), Some(source), Some(key)) = (&model_choice, &source, &lookup_key) {
                let generating = app.model.walkthrough.phase
                    == rchamber_app::state::WalkthroughPhase::Generating;
                if !generating && app.model.walkthrough.lookup_key.as_deref() != Some(key.as_str())
                {
                    let request_id = app.model.walkthrough.begin_lookup(&workspace, key.clone());
                    app.backend.send(Action::WalkthroughLookup {
                        workspace: workspace.clone(),
                        request_id,
                        target: source.target(),
                        model: model.reference.clone(),
                        language: language.clone(),
                        content_hash: content_hash.clone(),
                    });
                }
            }
            let outcome = {
                let reviewed_key = reviewed.key.clone();
                let mut input = crate::walkthrough::WalkthroughInput {
                    workspace: &workspace,
                    session_id: session_id.as_deref(),
                    reviewed_key: &reviewed_key,
                    reviewed: &mut reviewed,
                    present_paths: &present_paths_sorted,
                    current: &current_index,
                    source_ready: source.is_some(),
                    model: model_choice.clone(),
                    model_options: &model_options,
                    entry: app.model.walkthrough.entry.as_ref(),
                    phase: app.model.walkthrough.phase,
                    error: app.model.walkthrough.error.as_ref(),
                    entries: total_entries,
                };
                crate::walkthrough::show(ui, &p, &mut input)
            };
            if let Some(picked) = outcome.pick_model {
                app.ui.walkthrough_model = Some(picked);
            }
            if outcome.cancel
                && let Some(request_id) = app.model.walkthrough.cancel()
            {
                app.backend.send(Action::WalkthroughCancel { request_id });
            }
            if outcome.generate
                && let (Ok(model), Some(source), Some(key)) =
                    (model_choice, source.clone(), lookup_key)
            {
                let request_id = app.model.walkthrough.begin_generate(&workspace, key);
                app.backend.send(Action::WalkthroughGenerate {
                    workspace: workspace.clone(),
                    request_id,
                    source,
                    model: model.reference,
                    language,
                });
            }
            if outcome.export
                && let Some(entry) = app.model.walkthrough.entry.clone()
            {
                let stale =
                    rchamber_app::walkthrough::staleness(&entry.walkthrough, &current_index);
                crate::walkthrough::export_markdown(app, &entry, Some(&stale));
            }
            if let Some(jump) = outcome.jump {
                ui.memory_mut(|m| {
                    m.data.insert_temp(jump_id, jump);
                    m.data.insert_temp(view_id, 0u8);
                });
            }
        } else if total_entries == 0 {
            ScrollArea::vertical()
                .id_salt((
                    "changes-empty-scroll",
                    session_id.clone(),
                    workspace.clone(),
                    scope.index(),
                ))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if branch_scope
                        && native_ready
                        && branch_loaded
                        && !branch_loading
                        && let Some(base) = branch_base_row(
                            ui,
                            &p,
                            branch_label.as_deref(),
                            &branch_branches,
                            branch_upstream.as_deref(),
                        )
                    {
                        branch_picked = Some(base);
                    }
                    if let Some(message) = &git_error
                        && (native_ready || scope == Scope::Changed)
                        && !branch_scope
                    {
                        ui.add_space(10.0);
                        error_banner(ui, &p, message, &mut pending, !applying);
                    }
                    if let Some(message) = branch_error.as_ref().filter(|_| branch_scope) {
                        ui.add_space(10.0);
                        branch_error_banner(
                            ui,
                            &p,
                            message,
                            &mut pending,
                            branch_label.clone().or_else(|| branch_base.clone()),
                        );
                    }
                    if let Some(message) = connection_failure(app) {
                        ui.add_space(10.0);
                        ui.horizontal(|ui| {
                            ui.add_space(12.0);
                            ui.vertical(|ui| {
                                ui.set_width((ui.available_width() - 12.0).max(80.0));
                                if surfaces::error_banner(ui, &p, &message, "Retry")
                                    && let Some(id) = &session_id
                                {
                                    app.backend.send(Action::LoadDiff(id.clone()));
                                }
                            });
                        });
                    }
                    if git_truncated && !branch_scope {
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            ui.add_space(12.0);
                            ui.vertical(|ui| {
                                ui.set_width((ui.available_width() - 12.0).max(80.0));
                                ui.label(
                                    RichText::new(
                                        "Diff output was truncated because it is very large.",
                                    )
                                    .font(theme::font(11.5))
                                    .color(p.warning_text),
                                );
                            });
                        });
                    }
                    if branch_truncated && branch_scope {
                        ui.add_space(8.0);
                        ui.horizontal(|ui| {
                            ui.add_space(12.0);
                            ui.label(
                                RichText::new(
                                    "Branch diff output was truncated because it is very large.",
                                )
                                .font(theme::font(11.5))
                                .color(p.warning_text),
                            );
                        });
                    }
                    if loading || (branch_auto_load && branch_scope) {
                        surfaces::loading_state(
                            ui,
                            &p,
                            if branch_scope {
                                "Loading branch changes…"
                            } else {
                                "Loading changes…"
                            },
                        );
                    } else if branch_scope && !native_ready {
                        surfaces::empty_state(
                            ui,
                            &p,
                            Icon::Branch,
                            "Branch comparison is unavailable",
                            "Comparing branches needs a local Git repository on this machine. Remote and SSH workspaces cannot inspect branches here.",
                        );
                    } else if branch_scope && branch_base.is_none() && branch_error.is_none() {
                        if branch_branches.is_empty() && branch_upstream.is_none() {
                            surfaces::empty_state(
                                ui,
                                &p,
                                Icon::Branch,
                                "No base branch",
                                "This repository has no local branches or upstream to compare with.",
                            );
                        } else {
                            surfaces::empty_state(
                                ui,
                                &p,
                                Icon::Branch,
                                "Choose a base branch",
                                "No upstream is configured for this branch. Pick a base above to compare HEAD against it.",
                            );
                        }
                    } else if branch_scope && branch_error.is_none() {
                        let label = effective_branch_label.as_deref().unwrap_or("the base");
                        surfaces::empty_state(
                            ui,
                            &p,
                            Icon::CheckCheck,
                            &format!("No changes against {label}"),
                            "HEAD matches the base branch since it diverged. Uncommitted work is shown in the Working tree scope.",
                        );
                    } else if use_native && git_truncated {
                        surfaces::empty_state(
                            ui,
                            &p,
                            Icon::Diff,
                            "Diff is too large to display",
                            "The output exceeded the diff size limit. Review the file in the Git panel.",
                        );
                    } else if use_native && native_ready && git_loaded && git_error.is_none() {
                        clean_state(ui, &p);
                    } else if branch_scope && branch_error.is_some() {
                        // The error banner above carries the message and Retry.
                    } else {
                        empty_state(ui, &p, scope);
                    }
                });
        } else {
            let all_paths: Vec<String> = all_entries
                .iter()
                .map(|entry| entry.path().to_string())
                .collect();
            let all_path_refs: Vec<&str> = all_paths.iter().map(String::as_str).collect();
            let mut expanding = expanded_dirs_for(ui, &session_id, &workspace, &all_path_refs);
            if let Some(jump) = &jump_target {
                let parts: Vec<&str> = jump.path.split('/').collect();
                if parts.len() > 1 {
                    let mut prefix = String::new();
                    for part in &parts[..parts.len() - 1] {
                        if !prefix.is_empty() {
                            prefix.push('/');
                        }
                        prefix.push_str(part);
                        expanding.insert(prefix.clone());
                    }
                    let expanded_id =
                        Id::unique(("changes-expanded", session_id.clone(), workspace.clone()));
                    ui.memory_mut(|m| m.data.insert_temp(expanded_id, expanding.clone()));
                }
            }
            let spinning = (use_native && (git_loading || applying))
                || (branch_scope && branch_loading)
                || server_spinning;
            let (tree, reload, next_unreviewed) = diff_tree_mode(
                ui,
                &p,
                &session_id,
                &workspace,
                TreeModeInputs {
                    spinning,
                    reviewed: reviewed_count,
                    files: file_count,
                    unreviewed_only,
                },
            );
            unreviewed_only = next_unreviewed;
            if let Some(next) = branch_base_row(
                ui,
                &p,
                branch_label.as_deref(),
                &branch_branches,
                branch_upstream.as_deref(),
            ) {
                branch_picked = Some(next);
            }
            if let Some(base) = branch_picked.take() {
                pending.branch_request = Some(Some(base));
            }
            if reload {
                if branch_scope {
                    pending.branch_request =
                        match branch_label.clone().or_else(|| branch_base.clone()) {
                            Some(base) => Some(Some(base)),
                            None => Some(None),
                        };
                } else if use_native {
                    pending.refresh_git = true;
                } else {
                    pending.refresh_server = true;
                    if native_ready {
                        pending.refresh_git = true;
                    }
                }
                if server_spinning || (!use_native && !native_ready) && session_id.is_some() {
                    ui.memory_mut(|m| m.data.insert_temp(spin_id, now_ui + 0.7));
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_millis(120));
                }
                if git_loading || applying || branch_loading {
                    ui.ctx()
                        .request_repaint_after(std::time::Duration::from_millis(80));
                }
            }

            // Find across every added, removed and context line of the
            // rendered scope; binary files are reported as skipped. Reviewed
            // files hidden by the filter are not searched.
            let staged_visible = visible_entries(&staged_entries, unreviewed_only, &reviewed);
            let unstaged_visible = visible_entries(&unstaged_entries, unreviewed_only, &reviewed);
            let branch_visible = visible_entries(&branch_entries, unreviewed_only, &reviewed);
            let server_visible = visible_entries(&server_entries, unreviewed_only, &reviewed);
            let visible_total = staged_visible.len()
                + unstaged_visible.len()
                + branch_visible.len()
                + server_visible.len();
            let find_files: Vec<FindFile> = staged_visible
                .iter()
                .chain(unstaged_visible.iter())
                .chain(branch_visible.iter())
                .chain(server_visible.iter())
                .map(|entry| FindFile {
                    path: entry.path(),
                    patch: entry.patch(),
                    binary: entry.native_diff().is_some_and(|(_, diff)| diff.binary),
                })
                .collect();
            let find_cache_id = Id::unique((
                "changes-find-report",
                workspace.clone(),
                session_id.clone(),
                scope.index(),
            ));
            let report_query = find_state.query.clone();
            let mut find_report =
                cached_find_report(ui.ctx(), find_cache_id, &find_files, &find_state.query);
            if find_report.matches.is_empty() {
                find_state.active = 0;
            } else {
                find_state.active = find_state.active.min(find_report.matches.len() - 1);
            }
            let bar = find_bar(
                ui,
                &p,
                FindBarInputs {
                    state: &mut find_state,
                    matches: find_report.matches.len(),
                    binary_skipped: find_report.binary_skipped,
                    focus: focus_find,
                    field_id: find_field_id,
                },
            );
            if find_state.query != report_query {
                find_report =
                    cached_find_report(ui.ctx(), find_cache_id, &find_files, &find_state.query);
                find_state.active = 0;
                find_state.scrolled = None;
            }
            if let Some(direction) = bar.navigate {
                let count = find_report.matches.len();
                if count > 0 {
                    let current = find_state.active.min(count - 1) as i64;
                    let next = (current + i64::from(direction)).rem_euclid(count as i64) as usize;
                    find_state.active = next;
                    find_state.scrolled = None;
                }
            }
            if bar.clear {
                find_state.query.clear();
                find_state.active = 0;
                find_state.scrolled = None;
                find_report = FindReport::default();
            }
            let active_match = find_report.matches.get(find_state.active);
            let scroll_match = active_match.filter(|found| {
                let key = (
                    found.path.clone(),
                    found.hunk,
                    found.line,
                    find_state.active,
                );
                if find_state.scrolled.as_ref() == Some(&key) {
                    false
                } else {
                    find_state.scrolled = Some(key);
                    true
                }
            });
            let find_view = FindView {
                report: &find_report,
                active: (!find_report.matches.is_empty()).then_some(find_state.active),
                active_match,
                scroll_match,
            };
            let mut diff = DiffCtx {
                session: session_id.as_deref(),
                scope,
                mode,
                workspace: &workspace,
                revision,
                applying,
                native_ready,
                staged_paths: &staged_paths,
                blobs: &app.model.git.blobs,
                pending: &mut pending,
                comments: &mut comments,
                draft: &mut draft,
                now_ms,
                branch_base: branch_base.as_deref(),
                branch_label: effective_branch_label.as_deref(),
                find: &find_view,
                reviewed: &mut reviewed,
                jump: jump_target.as_ref(),
            };
            ScrollArea::vertical()
                .id_salt((
                    "changes-scroll",
                    session_id.clone(),
                    workspace.clone(),
                    scope.index(),
                ))
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    if let Some(message) = &git_error
                        && (native_ready || scope == Scope::Changed)
                        && !branch_scope
                    {
                        ui.add_space(8.0);
                        error_banner(ui, &p, message, diff.pending, !diff.applying);
                    }
                    if let Some(message) = branch_error.as_ref().filter(|_| branch_scope) {
                        ui.add_space(8.0);
                        branch_error_banner(
                            ui,
                            &p,
                            message,
                            diff.pending,
                            branch_label.clone().or_else(|| branch_base.clone()),
                        );
                    }
                    if git_truncated && !branch_scope {
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.add_space(12.0);
                            ui.label(
                                RichText::new(
                                    "Diff output was truncated because it is very large.",
                                )
                                .font(theme::font(11.5))
                                .color(p.warning_text),
                            );
                        });
                    }
                    if branch_truncated && branch_scope {
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.add_space(12.0);
                            ui.label(
                                RichText::new(
                                    "Branch diff output was truncated because it is very large.",
                                )
                                .font(theme::font(11.5))
                                .color(p.warning_text),
                            );
                        });
                    }
                    if branch_scope && branch_base.is_none() && branch_error.is_none() {
                        surfaces::empty_state(
                            ui,
                            &p,
                            Icon::Branch,
                            "Choose a base branch",
                            "Pick a base branch above to compare HEAD against it.",
                        );
                    } else if visible_total == 0 {
                        if all_reviewed_note(ui, &p, file_count) {
                            unreviewed_only = false;
                        }
                    } else if use_native {
                        let single = visible_total == 1;
                        if !staged_visible.is_empty() {
                            section_header(ui, &p, "Staged changes", staged_visible.len());
                            render_entries(
                                ui,
                                &p,
                                &staged_visible,
                                &expanding,
                                tree,
                                single,
                                &mut diff,
                            );
                        }
                        if !unstaged_visible.is_empty() {
                            section_header(ui, &p, "Changes", unstaged_visible.len());
                            render_entries(
                                ui,
                                &p,
                                &unstaged_visible,
                                &expanding,
                                tree,
                                single,
                                &mut diff,
                            );
                        }
                    } else if branch_scope {
                        render_entries(
                            ui,
                            &p,
                            &branch_visible,
                            &expanding,
                            tree,
                            visible_total == 1,
                            &mut diff,
                        );
                    } else if !server_visible.is_empty() {
                        render_entries(
                            ui,
                            &p,
                            &server_visible,
                            &expanding,
                            tree,
                            visible_total == 1,
                            &mut diff,
                        );
                    }
                    ui.add_space(16.0);
                });
        }
    }
    if let Some(base) = branch_picked.take() {
        pending.branch_request = Some(Some(base));
    }

    // A pending jump is consumed on the frame the diff view renders it.
    if !wal_view && let Some(jump) = &jump_target {
        ui.memory_mut(|m| {
            m.data
                .remove_temp::<crate::walkthrough::JumpRequest>(jump_id);
        });
        if !present_paths.contains(&jump.path) {
            app.model.toast(
                rchamber_app::ToastKind::Info,
                "That hunk is no longer in the current changes.",
            );
        }
    }

    // Restore state taken out for rendering.
    app.model.git.unstaged = unstaged;
    app.model.git.staged = staged;
    app.model.git.branch.files = branch_files;
    if server_needed && let Some(chat) = app.model.active.as_mut() {
        chat.diff = server_files;
    }
    diff_comments::save_store(ui.ctx(), &workspace, &comments);
    diff_comments::save_draft(ui.ctx(), &workspace, &draft);
    if let Some(next) = next_scope {
        ui.memory_mut(|m| m.data.insert_temp(scope_id, next.index()));
    }
    if let Some(next) = next_mode {
        ui.memory_mut(|m| m.data.insert_temp(mode_id, next.index()));
    }
    ui.memory_mut(|m| {
        m.data.insert_temp(find_id, find_state);
        m.data.insert_temp(unreviewed_id, unreviewed_only);
    });

    // Persist reviewed progress and prune paths that left the scope.
    let reviewed_dirty = reviewed.changed;
    reviewed.apply(&mut app.model.workspace_store);
    let mut workspace_dirty = reviewed_dirty;
    let paused_for_load = server_needed
        && (app.model.active.is_none()
            || app.model.active.as_ref().is_some_and(|chat| chat.loading));
    let can_prune = scope_loaded
        && !paused_for_load
        && (use_native || branch_scope || !present_paths.is_empty());
    if can_prune
        && app
            .model
            .workspace_store
            .retain_reviewed(&reviewed.key, &present_paths)
    {
        workspace_dirty = true;
    }
    if workspace_dirty {
        app.model.workspace_store.save();
    }

    // Dispatch queued work through the backend actor.
    if pending.refresh_git
        && let Some(request_id) = app.model.git_request_refresh(&workspace)
    {
        app.backend.send(Action::GitRefresh {
            workspace: workspace.clone(),
            request_id,
        });
    }
    if pending.refresh_server
        && let Some(id) = &session_id
    {
        app.backend.send(Action::LoadDiff(id.clone()));
    }
    if let Some(base) = pending.branch_request {
        let request_id = app.model.git_request_branch(&workspace, base.as_deref());
        app.backend.send(Action::GitBranchDiff {
            workspace: workspace.clone(),
            request_id,
            base,
        });
    }
    if let Some(apply) = pending.apply {
        let request_id = app.model.git_request_apply(&workspace);
        match apply {
            PendingApply::Hunk {
                file,
                patch,
                reverse,
            } => {
                app.backend.send(Action::GitApplyHunk {
                    workspace: workspace.clone(),
                    request_id,
                    file,
                    patch,
                    reverse,
                });
            }
            PendingApply::Lines {
                file,
                patch,
                reverse,
            } => {
                app.backend.send(Action::GitApplyLines {
                    workspace: workspace.clone(),
                    request_id,
                    file,
                    patch,
                    reverse,
                });
            }
        }
    } else if let Some((operation, paths)) = pending.files
        && !paths.is_empty()
    {
        let request_id = app.model.git_request_apply(&workspace);
        app.backend.send(Action::GitFileAction {
            workspace: workspace.clone(),
            request_id,
            paths,
            operation,
        });
    }
    for spec in pending.blobs {
        if let Some(request_id) = app.model.git_request_blob(&workspace, &spec) {
            app.backend.send(Action::GitBlob {
                workspace: workspace.clone(),
                request_id,
                spec,
            });
        }
    }
    for text in pending.compose {
        app.model.queue_compose(&text);
    }
}
/// Caches the hunk index and content hash for the walkthrough view so a
/// re-render without diff changes skips re-hashing and re-parsing every patch.
fn cached_walkthrough_index(
    ctx: &egui::Context,
    id: Id,
    files: &[rchamber_app::walkthrough::SourceFile],
) -> (String, Arc<rchamber_app::walkthrough::HunkIndex>) {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    files.len().hash(&mut hasher);
    for file in files {
        file.path.hash(&mut hasher);
        file.binary.hash(&mut hasher);
        file.patch.hash(&mut hasher);
    }
    let signature = hasher.finish();
    if let Some((stored_signature, hash, index)) = ctx
        .data(|data| data.get_temp::<(u64, String, Arc<rchamber_app::walkthrough::HunkIndex>)>(id))
        && stored_signature == signature
    {
        return (hash, index);
    }
    let hash = rchamber_app::walkthrough::content_hash(files);
    let index = Arc::new(rchamber_app::walkthrough::index_files(files));
    ctx.data_mut(|data| {
        data.insert_temp(id, (signature, hash.clone(), index.clone()));
    });
    (hash, index)
}

/// Maps the Changes scope to the backend walkthrough scope.
fn walkthrough_source_for(
    scope: Scope,
    use_native: bool,
    branch_base: Option<&str>,
    branch_label: Option<&str>,
    session_id: Option<&str>,
    present_paths: &[String],
) -> Option<rchamber_app::walkthrough::WalkthroughSource> {
    use rchamber_app::walkthrough::WalkthroughSource;
    match scope {
        Scope::Changed if use_native => Some(WalkthroughSource::WorkingTree),
        Scope::Changed => session_id.map(|id| WalkthroughSource::Session {
            session_id: id.to_string(),
            paths: Vec::new(),
        }),
        Scope::Turn => session_id.map(|id| WalkthroughSource::Session {
            session_id: id.to_string(),
            paths: present_paths.to_vec(),
        }),
        Scope::Branch => branch_base
            .or(branch_label)
            .map(|base| WalkthroughSource::Branch {
                base: base.to_string(),
            }),
    }
}

fn walkthrough_language(locale: &str) -> String {
    let primary = locale
        .trim()
        .split(['-', '_'])
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    if primary.is_empty() {
        "en".to_string()
    } else {
        primary
    }
}

fn connection_failure(app: &RustChamber) -> Option<String> {
    match &app.model.connection {
        rchamber_app::Connection::Failed(reason) => Some(reason.clone()),
        _ => None,
    }
}

fn dedup_paths(paths: &mut Vec<String>) {
    let mut seen = HashSet::new();
    paths.retain(|path| seen.insert(path.clone()));
}

fn queue_retry(enabled: bool, clicked: bool, pending: &mut Pending) {
    if enabled && clicked {
        pending.refresh_git = true;
    }
}

fn error_banner(ui: &mut Ui, p: &Palette, message: &str, pending: &mut Pending, enabled: bool) {
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        ui.vertical(|ui| {
            ui.set_width((ui.available_width() - 12.0).max(80.0));
            let clicked = surfaces::error_banner(ui, p, message, "Retry");
            queue_retry(enabled, clicked, pending);
        });
    });
}

struct ToolbarInputs<'a> {
    scope: Scope,
    native: bool,
    files: usize,
    turn: usize,
    branch_files: usize,
    branch_label: Option<&'a str>,
    additions: u32,
    deletions: u32,
    mode: DiffMode,
    can_stage: bool,
    can_unstage: bool,
    can_discard: bool,
    applying: bool,
    comments: usize,
}

#[derive(Default)]
struct ToolbarResult {
    scope: Option<Scope>,
    mode: Option<DiffMode>,
    stage_all: bool,
    unstage_all: bool,
    discard_all: bool,
    attach_comments: bool,
}

fn workbench_toolbar(ui: &mut Ui, p: &Palette, input: &ToolbarInputs) -> ToolbarResult {
    let width = ui.available_width();
    let narrow = width < TOOLBAR_WIDE;
    let tight = width < TOOLBAR_TIGHT;
    let height = if narrow {
        TOOLBAR_HEIGHT * 2.0
    } else {
        TOOLBAR_HEIGHT
    };
    let (band, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    ui.painter().hline(
        band.x_range(),
        band.bottom() - theme::HAIRLINE * 0.5,
        Stroke::new(theme::HAIRLINE, p.border),
    );

    let mut result = ToolbarResult::default();
    let can_act = !input.applying;
    if (input.can_stage || input.can_unstage)
        && can_act
        && ui.ui_contains_pointer()
        && ui.input_mut(|i| {
            i.consume_key(Modifiers::COMMAND, Key::S) || i.consume_key(Modifiers::CTRL, Key::S)
        })
    {
        if input.can_stage {
            result.stage_all = true;
        } else {
            result.unstage_all = true;
        }
    }
    let arm_id = Id::unique("changes-discard-all");
    let armed = ui
        .memory(|m| m.data.get_temp::<f64>(arm_id))
        .is_some_and(|stamp| ui.input(|i| i.time - stamp < 3.0));

    let mut index = input.mode.index() as usize;
    if narrow {
        let row = Rect::from_min_size(band.min, Vec2::new(width, TOOLBAR_HEIGHT));
        let mut row_ui = ui.new_child(
            UiBuilder::new()
                .max_rect(row.shrink2(Vec2::new(8.0, 4.0)))
                .layout(Layout::left_to_right(Align::Center)),
        );
        if let Some(next) = scope_selector(
            &mut row_ui,
            p,
            input.scope,
            input.files,
            input.turn,
            input.branch_files,
            input.branch_label,
            input.native,
            true,
        ) {
            result.scope = Some(next);
        }
        row_ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            stats_label(ui, p, input.additions, input.deletions);
        });

        let row = Rect::from_min_size(
            Pos2::new(band.left(), band.top() + TOOLBAR_HEIGHT),
            Vec2::new(width, TOOLBAR_HEIGHT),
        );
        let mut row_ui = ui.new_child(
            UiBuilder::new()
                .max_rect(row.shrink2(Vec2::new(8.0, 4.0)))
                .layout(Layout::right_to_left(Align::Center)),
        );
        row_ui.spacing_mut().item_spacing.x = 6.0;
        if widgets::segmented_ex(&mut row_ui, &["Unified", "Split"], &mut index, 26.0, p) {
            result.mode = Some(DiffMode::from_index(index as u8));
        }
        action_buttons(&mut row_ui, p, input, &mut result, armed, arm_id, tight);
    } else {
        let row = band.shrink2(Vec2::new(8.0, 4.0));
        let mut row_ui = ui.new_child(
            UiBuilder::new()
                .max_rect(row)
                .layout(Layout::left_to_right(Align::Center)),
        );
        if let Some(next) = scope_selector(
            &mut row_ui,
            p,
            input.scope,
            input.files,
            input.turn,
            input.branch_files,
            input.branch_label,
            input.native,
            false,
        ) {
            result.scope = Some(next);
        }
        row_ui.spacing_mut().item_spacing.x = 8.0;
        row_ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            action_buttons(ui, p, input, &mut result, armed, arm_id, false);
            stats_label(ui, p, input.additions, input.deletions);
            if widgets::segmented_ex(ui, &["Unified", "Split"], &mut index, 26.0, p) {
                result.mode = Some(DiffMode::from_index(index as u8));
            }
        });
    }
    if result.discard_all {
        ui.memory_mut(|m| m.data.remove_temp::<f64>(arm_id));
    }
    result
}

fn action_buttons(
    ui: &mut Ui,
    p: &Palette,
    input: &ToolbarInputs,
    result: &mut ToolbarResult,
    armed: bool,
    arm_id: Id,
    tight: bool,
) {
    let can_act = !input.applying;
    if input.comments > 0 {
        let label = if tight {
            String::new()
        } else {
            format!("Comments ({})", input.comments)
        };
        let response = widgets::button_ex(
            ui,
            &label,
            Some(Icon::MessageSquare),
            widgets::ButtonVariant::Outline,
            widgets::ButtonSize::App,
            can_act,
            p,
        );
        let response = if tight {
            response.on_hover_text(format!(
                "Attach all {} review comments to chat",
                input.comments
            ))
        } else {
            response.on_hover_text("Attach all review comments to chat")
        };
        if response.clicked() {
            result.attach_comments = true;
        }
    }
    if input.can_discard {
        let label = if armed {
            "Confirm"
        } else if tight {
            ""
        } else {
            "Discard all"
        };
        let discard = widgets::button_ex(
            ui,
            label,
            Some(Icon::Trash),
            widgets::ButtonVariant::Outline,
            widgets::ButtonSize::App,
            can_act,
            p,
        );
        let discard = if armed {
            discard.on_hover_text("Click again to discard all unstaged changes")
        } else {
            discard.on_hover_text("Discard all unstaged changes")
        };
        if discard.clicked() && can_act {
            if armed {
                result.discard_all = true;
            } else {
                ui.memory_mut(|m| {
                    m.data.insert_temp(arm_id, ui.input(|i| i.time));
                });
            }
        }
    }
    if input.can_unstage {
        let label = if tight { "" } else { "Unstage all" };
        let unstage = widgets::button_ex(
            ui,
            label,
            Some(Icon::Check),
            widgets::ButtonVariant::Outline,
            widgets::ButtonSize::App,
            can_act,
            p,
        );
        let unstage = if tight {
            unstage.on_hover_text("Unstage all staged changes")
        } else {
            unstage
        };
        if unstage.clicked() {
            result.unstage_all = true;
        }
    }
    if input.can_stage {
        let label = if tight { "" } else { "Stage all (⌘S)" };
        let stage = widgets::button_ex(
            ui,
            label,
            Some(Icon::CheckCheck),
            widgets::ButtonVariant::Primary,
            widgets::ButtonSize::App,
            can_act,
            p,
        );
        let stage = if tight {
            stage.on_hover_text("Stage all changes (⌘S)")
        } else {
            stage
        };
        if stage.clicked() {
            result.stage_all = true;
        }
    }
}

fn stats_label(ui: &mut Ui, p: &Palette, additions: u32, deletions: u32) {
    let font = theme::font_mono(11.5);
    let added = ui
        .painter()
        .layout_no_wrap(format!("+{additions}"), font.clone(), p.green);
    let removed = ui
        .painter()
        .layout_no_wrap(format!("−{deletions}"), font, p.red);
    let width = added.size().x + 8.0 + removed.size().x;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 18.0), Sense::hover());
    ui.painter().galley(
        Pos2::new(rect.left(), rect.center().y - added.size().y * 0.5),
        added,
        p.green,
    );
    ui.painter().galley(
        Pos2::new(
            rect.left() + width - removed.size().x,
            rect.center().y - removed.size().y * 0.5,
        ),
        removed,
        p.red,
    );
}

struct DiffCtx<'a> {
    session: Option<&'a str>,
    scope: Scope,
    mode: DiffMode,
    workspace: &'a str,
    revision: u64,
    applying: bool,
    native_ready: bool,
    staged_paths: &'a HashSet<String>,
    blobs: &'a HashMap<String, GitBlob>,
    pending: &'a mut Pending,
    comments: &'a mut CommentStore,
    draft: &'a mut CommentDraft,
    now_ms: f64,
    /// Base revision of the loaded branch comparison (`None` outside it).
    branch_base: Option<&'a str>,
    /// Human label for the branch base ("origin/main" or picked branch).
    branch_label: Option<&'a str>,
    find: &'a FindView<'a>,
    reviewed: &'a mut ReviewedState,
    jump: Option<&'a crate::walkthrough::JumpRequest>,
}

struct TreeModeInputs {
    spinning: bool,
    reviewed: usize,
    files: usize,
    unreviewed_only: bool,
}

fn diff_tree_mode(
    ui: &mut Ui,
    p: &Palette,
    session: &Option<String>,
    workspace: &str,
    input: TreeModeInputs,
) -> (bool, bool, bool) {
    let id = Id::unique(("changes-tree-mode", session.clone(), workspace));
    if ui.memory(|m| m.data.get_temp::<bool>(id)).is_none() {
        ui.memory_mut(|m| m.data.insert_temp(id, true));
    }
    let mut tree = ui.memory(|m| m.data.get_temp::<bool>(id)).unwrap_or(true);
    let mut unreviewed = input.unreviewed_only;
    let mut changed = false;
    let mut reload = false;
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        ui.spacing_mut().item_spacing.x = 2.0;
        if view_toggle(ui, p, Icon::Layers, tree, "Tree view") {
            tree = true;
            changed = true;
        }
        if view_toggle(ui, p, Icon::Menu, !tree, "Flat view") {
            tree = false;
            changed = true;
        }
        ui.label(
            RichText::new(if tree { "Tree" } else { "Flat" })
                .font(theme::font(12.0))
                .color(p.fg_muted),
        );
        if input.files > 0 {
            ui.add_space(4.0);
            let progress = format!("{}/{} reviewed", input.reviewed, input.files);
            widgets::pill(ui, &progress, p.fg_muted, p.tag_bg, Some(Icon::CheckCheck));
            ui.add_space(2.0);
            if widgets::chip(ui, "Unreviewed only", Some(Icon::EyeOff), unreviewed, p)
                .on_hover_text("Hide files marked as reviewed")
                .clicked()
            {
                unreviewed = !unreviewed;
            }
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.add_space(6.0);
            if input.spinning {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(22.0), Sense::hover());
                widgets::paint_spinner(ui, rect.center(), 14.0, p.primary);
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(40));
            } else if surfaces::mini_icon_button(ui, p, Icon::Refresh, "Refresh changes").clicked()
            {
                reload = true;
            }
        });
        if changed {
            ui.memory_mut(|m| m.data.insert_temp(id, tree));
        }
    });
    surfaces::hairline(ui, p);
    (tree, reload, unreviewed)
}

struct FindBarInputs<'a> {
    state: &'a mut FindState,
    matches: usize,
    binary_skipped: usize,
    focus: bool,
    field_id: Id,
}

#[derive(Default)]
struct FindBarOutcome {
    /// `+1` for next, `-1` for previous.
    navigate: Option<i32>,
    clear: bool,
}

fn find_bar(ui: &mut Ui, p: &Palette, input: FindBarInputs<'_>) -> FindBarOutcome {
    let matches = input.matches;
    let binary_skipped = input.binary_skipped;
    let focus = input.focus;
    let field_id = input.field_id;
    let state = input.state;
    let mut outcome = FindBarOutcome::default();
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        ui.spacing_mut().item_spacing.x = 6.0;
        let reserved = if binary_skipped > 0 { 290.0 } else { 176.0 };
        let field_width = (ui.available_width() - reserved).max(88.0);
        let response = ui
            .allocate_ui_with_layout(
                Vec2::new(field_width, 28.0),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.set_width(field_width);
                    let response = widgets::text_field_ex(
                        ui,
                        &mut state.query,
                        "Find in changes",
                        false,
                        true,
                        p,
                        field_id,
                    );
                    widgets::name(&response, "Find in changes");
                    response
                },
            )
            .inner;
        if focus {
            response.request_focus();
        }
        let was_focused = response.has_focus() || response.lost_focus();
        if was_focused {
            let shift_enter = ui.input_mut(|i| i.consume_key(Modifiers::SHIFT, Key::Enter));
            let enter = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Enter));
            if enter || shift_enter {
                outcome.navigate = Some(if shift_enter { -1 } else { 1 });
            }
        }
        if ui.input(|i| i.key_pressed(Key::Escape)) && (was_focused || !state.query.is_empty()) {
            state.query.clear();
            outcome.clear = true;
            response.surrender_focus();
        }
        let query_active = !state.query.trim().is_empty();
        if !query_active {
            return;
        }
        let counter = if matches == 0 {
            "0/0".to_string()
        } else {
            format!("{}/{}", state.active.min(matches - 1) + 1, matches)
        };
        ui.label(
            RichText::new(counter)
                .font(theme::font_mono(11.5))
                .color(if matches == 0 { p.warning_text } else { p.fg }),
        );
        if matches == 0 {
            ui.label(
                RichText::new("No matches")
                    .font(theme::font(11.5))
                    .color(p.warning_text),
            );
        }
        if surfaces::mini_icon_button(ui, p, Icon::ChevronUp, "Previous match (Shift+Enter)")
            .clicked()
        {
            outcome.navigate = Some(-1);
        }
        if surfaces::mini_icon_button(ui, p, Icon::ChevronDown, "Next match (Enter)").clicked() {
            outcome.navigate = Some(1);
        }
        if surfaces::mini_icon_button(ui, p, Icon::Close, "Clear search (Esc)").clicked() {
            state.query.clear();
            outcome.clear = true;
        }
        if binary_skipped > 0 {
            ui.label(
                RichText::new(format!("{binary_skipped} binary skipped"))
                    .font(theme::font(11.0))
                    .color(p.warning_text),
            );
        }
    });
    surfaces::hairline(ui, p);
    outcome
}

/// Caches the pure matcher output per workspace context by hashing the query
/// and every file patch, so typing or repainting does not re-parse unchanged
/// diffs.
fn cached_find_report(
    ctx: &egui::Context,
    id: Id,
    files: &[FindFile<'_>],
    query: &str,
) -> FindReport {
    if query.trim().is_empty() {
        return FindReport::default();
    }
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    query.hash(&mut hasher);
    files.len().hash(&mut hasher);
    for file in files {
        file.path.hash(&mut hasher);
        file.binary.hash(&mut hasher);
        file.patch.hash(&mut hasher);
    }
    let hash = hasher.finish();
    if let Some((stored_hash, report)) = ctx.data(|data| data.get_temp::<(u64, FindReport)>(id))
        && stored_hash == hash
    {
        return report;
    }
    let report = find_in_changes(query, files);
    ctx.data_mut(|data| data.insert_temp(id, (hash, report.clone())));
    report
}

fn branch_base_row(
    ui: &mut Ui,
    p: &Palette,
    label: Option<&str>,
    branches: &[String],
    upstream: Option<&str>,
) -> Option<String> {
    let mut picked = None;
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(
            RichText::new("Base branch")
                .font(theme::font_medium(12.0))
                .color(p.fg_muted),
        );
        let mut options: Vec<(String, String)> = Vec::new();
        if let Some(upstream) = upstream {
            options.push((upstream.to_string(), format!("{upstream} (upstream)")));
        }
        for branch in branches {
            if options.iter().any(|(value, _)| value == branch) {
                continue;
            }
            options.push((branch.clone(), branch.clone()));
        }
        if let Some(label) = label
            && !label.is_empty()
            && !options.iter().any(|(value, _)| value == label)
        {
            options.insert(0, (label.to_string(), label.to_string()));
        }
        if options.is_empty() {
            ui.label(
                RichText::new("No local branches to compare with")
                    .font(theme::font(12.0))
                    .color(p.fg_muted),
            );
            return;
        }
        let mut selected = label.map(str::to_string).unwrap_or_default();
        let width = (ui.available_width() - 24.0).clamp(130.0, 360.0);
        ui.allocate_ui_with_layout(
            Vec2::new(width, 26.0),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.set_width(width);
                if widgets::select(ui, &mut selected, &options, "Choose a base branch", p) {
                    picked = Some(selected.clone());
                }
            },
        );
        ui.label(
            RichText::new("Read-only · committed changes since diverging")
                .font(theme::font(11.0))
                .color(p.fg_faint),
        );
    });
    surfaces::hairline(ui, p);
    picked
}

fn branch_error_banner(
    ui: &mut Ui,
    p: &Palette,
    message: &str,
    pending: &mut Pending,
    base: Option<String>,
) {
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        ui.vertical(|ui| {
            ui.set_width((ui.available_width() - 12.0).max(80.0));
            if surfaces::error_banner(ui, p, message, "Retry") {
                pending.branch_request = Some(base.map(Some).unwrap_or(None));
            }
        });
    });
}

fn all_reviewed_note(ui: &mut Ui, p: &Palette, files: usize) -> bool {
    let mut show = false;
    ui.vertical_centered(|ui| {
        ui.add_space(24.0);
        ui.label(
            RichText::new(format!("All {files} files reviewed"))
                .font(theme::font_semibold(13.0))
                .color(p.fg),
        );
        ui.add_space(4.0);
        ui.label(
            RichText::new("Turn off \"Unreviewed only\" to see them again.")
                .font(theme::font(12.0))
                .color(p.fg_muted),
        );
        ui.add_space(8.0);
        if widgets::outline_button(ui, "Show reviewed files", Some(Icon::Eye), p).clicked() {
            show = true;
        }
        ui.add_space(16.0);
    });
    show
}

fn view_toggle(ui: &mut Ui, p: &Palette, icon: Icon, active: bool, tip: &str) -> bool {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(24.0), Sense::click());
    if active {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme::radius::SM), p.selection);
    } else if response.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme::radius::SM), p.hover);
    }
    icons::paint(
        ui,
        icon,
        Rect::from_center_size(rect.center(), Vec2::splat(13.0)),
        if active { p.fg } else { p.fg_muted },
    );
    response.on_hover_text(tip).clicked()
}

fn expanded_dirs_for(
    ui: &mut Ui,
    session: &Option<String>,
    workspace: &str,
    paths: &[&str],
) -> HashSet<String> {
    let id = Id::unique(("changes-expanded", session.clone(), workspace));
    let initialized = Id::unique(("changes-expanded-init", session.clone(), workspace));
    let mut expanded = ui
        .memory(|m| m.data.get_temp::<HashSet<String>>(id))
        .unwrap_or_default();
    if !ui
        .memory(|m| m.data.get_temp::<bool>(initialized))
        .unwrap_or(false)
    {
        for path in paths {
            if let Some((head, _)) = path.split_once('/') {
                expanded.insert(head.to_string());
            }
        }
        ui.memory_mut(|m| m.data.insert_temp(initialized, true));
    }
    ui.memory_mut(|m| m.data.insert_temp(id, expanded.clone()));
    expanded
}

fn section_header(ui: &mut Ui, p: &Palette, title: &str, count: usize) {
    ui.add_space(4.0);
    let (rect, _) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), SECTION_HEADER_HEIGHT),
        Sense::hover(),
    );
    ui.painter().text(
        Pos2::new(rect.left() + 14.0, rect.center().y),
        Align2::LEFT_CENTER,
        title.to_uppercase(),
        theme::font_semibold(10.5),
        p.fg_muted,
    );
    ui.painter().text(
        Pos2::new(rect.right() - 12.0, rect.center().y),
        Align2::RIGHT_CENTER,
        count.to_string(),
        theme::font_mono(11.0),
        p.fg_faint,
    );
}

fn render_entries(
    ui: &mut Ui,
    p: &Palette,
    entries: &[Entry],
    expanded: &HashSet<String>,
    tree: bool,
    single: bool,
    diff: &mut DiffCtx,
) {
    if tree {
        let mut nodes: Vec<DirNode> = Vec::new();
        let mut top_files: Vec<usize> = Vec::new();
        for (index, entry) in entries.iter().enumerate() {
            if entry.path().contains('/') {
                insert_path(&mut nodes, "", entry.path(), index);
            } else {
                top_files.push(index);
            }
        }
        sort_nodes(&mut nodes);
        let mut toggles: Vec<(String, bool)> = Vec::new();
        ui.add_space(2.0);
        walk_entries(ui, p, &nodes, entries, expanded, diff, single, &mut toggles);
        for index in top_files {
            if let Some(entry) = entries.get(index) {
                file_block(ui, p, entry, 0, true, single, diff);
            }
        }
        if !toggles.is_empty() {
            let id = Id::unique(("changes-expanded", diff.session, diff.workspace));
            let mut next = expanded.clone();
            for (path, open) in toggles {
                if open {
                    next.insert(path);
                } else {
                    next.remove(&path);
                }
            }
            ui.memory_mut(|m| m.data.insert_temp(id, next));
        }
    } else {
        ui.add_space(2.0);
        for entry in entries {
            file_block(ui, p, entry, 0, false, single, diff);
        }
    }
}

struct DirNode {
    name: String,
    path: String,
    files: Vec<usize>,
    children: Vec<DirNode>,
}

fn insert_path(nodes: &mut Vec<DirNode>, prefix: &str, path: &str, index: usize) {
    let trimmed = path.trim_start_matches('/');
    let (head, rest) = match trimmed.split_once('/') {
        Some((head, rest)) => (head, Some(rest)),
        None => (trimmed, None),
    };
    let full = if prefix.is_empty() {
        head.to_string()
    } else {
        format!("{prefix}/{head}")
    };
    let position = nodes.iter().position(|node| node.name == head);
    let position = match position {
        Some(position) => position,
        None => {
            nodes.push(DirNode {
                name: head.to_string(),
                path: full.clone(),
                files: Vec::new(),
                children: Vec::new(),
            });
            nodes.len() - 1
        }
    };
    match rest {
        Some(rest) if !rest.is_empty() => {
            insert_path(&mut nodes[position].children, &full, rest, index)
        }
        _ => nodes[position].files.push(index),
    }
}

fn sort_nodes(nodes: &mut [DirNode]) {
    nodes.sort_by(|a, b| {
        (
            a.children.is_empty() && !a.files.is_empty(),
            a.name.to_lowercase(),
        )
            .cmp(&(
                b.children.is_empty() && !b.files.is_empty(),
                b.name.to_lowercase(),
            ))
    });
    for node in nodes {
        sort_nodes(&mut node.children);
    }
}

fn walk_entries(
    ui: &mut Ui,
    p: &Palette,
    nodes: &[DirNode],
    entries: &[Entry],
    expanded: &HashSet<String>,
    diff: &mut DiffCtx,
    single: bool,
    toggles: &mut Vec<(String, bool)>,
) {
    for node in nodes {
        let depth = node.path.matches('/').count();
        let open = expanded.contains(&node.path);
        let row = dir_row(ui, p, &node.name, depth, open, node.count());
        if row.clicked() {
            toggles.push((node.path.clone(), !open));
        }
        if open {
            walk_entries(
                ui,
                p,
                &node.children,
                entries,
                expanded,
                diff,
                single,
                toggles,
            );
            for index in &node.files {
                if let Some(entry) = entries.get(*index) {
                    file_block(ui, p, entry, depth + 1, true, single, diff);
                }
            }
        }
    }
}

impl DirNode {
    fn count(&self) -> usize {
        self.files.len() + self.children.iter().map(DirNode::count).sum::<usize>()
    }
}

fn dir_row(
    ui: &mut Ui,
    p: &Palette,
    label: &str,
    depth: usize,
    open: bool,
    count: usize,
) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), 32.0), Sense::click());
    if !ui.is_rect_visible(rect) {
        return response;
    }
    indent_guides(ui, rect, depth, p);
    let hover = crate::motion::hover_fade(ui, response.id.with("hover"), response.hovered());
    if hover > 0.001 {
        ui.painter().rect_filled(
            rect.shrink2(Vec2::new(6.0, 0.0)),
            CornerRadius::same(theme::radius::MD),
            p.hover.gamma_multiply(hover),
        );
    }
    let x = rect.left() + 8.0 + depth as f32 * INDENT;
    icons::paint(
        ui,
        if open {
            Icon::ChevronDown
        } else {
            Icon::ChevronRight
        },
        Rect::from_center_size(Pos2::new(x + 7.0, rect.center().y), Vec2::splat(12.0)),
        p.fg_muted,
    );
    let galley = surfaces::truncated_galley(
        ui,
        label.to_string(),
        theme::font(13.0),
        p.fg,
        (rect.right() - x - 70.0).max(20.0),
    );
    ui.painter().galley(
        Pos2::new(x + 20.0, rect.center().y - galley.size().y * 0.5),
        galley,
        p.fg,
    );
    ui.painter().text(
        Pos2::new(rect.right() - 8.0, rect.center().y),
        Align2::RIGHT_CENTER,
        count.to_string(),
        theme::font(12.0),
        p.fg_muted,
    );
    response
}

fn indent_guides(ui: &Ui, rect: Rect, depth: usize, p: &Palette) {
    for level in 0..depth {
        let x = rect.left() + 8.0 + level as f32 * INDENT + 7.0;
        ui.painter().vline(
            x,
            egui::Rangef::new(rect.top() + 2.0, rect.bottom() - 2.0),
            Stroke::new(0.5, surfaces::edge_muted(p)),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn scope_selector(
    ui: &mut Ui,
    p: &Palette,
    scope: Scope,
    files: usize,
    turn: usize,
    branch_files: usize,
    branch_label: Option<&str>,
    native: bool,
    compact: bool,
) -> Option<Scope> {
    let changed_label = if native {
        "Working tree"
    } else {
        "All session changes"
    };
    let branch_name = branch_label.unwrap_or("base");
    let text = match (scope, compact) {
        (Scope::Changed, false) if native => format!("Working tree · {files}"),
        (Scope::Changed, false) => format!("All session changes ({files} files)"),
        (Scope::Turn, false) => format!("Last turn ({turn} files)"),
        (Scope::Branch, false) if branch_label.is_some() => {
            format!("Branch vs {branch_name} ({branch_files} files)")
        }
        (Scope::Branch, false) => format!("Branch comparison ({branch_files} files)"),
        (Scope::Changed, true) if native => format!("Worktree · {files}"),
        (Scope::Changed, true) => format!("All changes · {files}"),
        (Scope::Turn, true) => format!("Last turn · {turn}"),
        (Scope::Branch, true) if branch_label.is_some() => {
            format!("vs {branch_name} · {branch_files}")
        }
        (Scope::Branch, true) => format!("Branch · {branch_files}"),
    };
    let font = theme::font_medium(12.5);
    let galley = ui.painter().layout_no_wrap(text, font, p.fg);
    let width = (galley.size().x + 16.0 + 16.0 + 8.0).min(ui.available_width());
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, 26.0), Sense::click());
    let hover = crate::motion::hover_fade(ui, response.id.with("hover"), response.hovered());
    if hover > 0.001 {
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(theme::radius::MD),
            p.hover.gamma_multiply(hover),
        );
    }
    ui.painter().galley(
        Pos2::new(rect.left() + 6.0, rect.center().y - galley.size().y * 0.5),
        galley,
        p.fg,
    );
    icons::paint(
        ui,
        Icon::ChevronDown,
        Rect::from_center_size(
            Pos2::new(rect.right() - 13.0, rect.center().y),
            Vec2::splat(13.0),
        ),
        p.fg_muted,
    );
    let menu_id = Id::unique(("changes-scope-menu", compact));
    let mut open = ui
        .memory(|m| m.data.get_temp::<bool>(menu_id))
        .unwrap_or(false);
    let mut chosen = None;
    let mut close_menu = false;
    egui::Popup::from_response(&response)
        .id(menu_id)
        .open_bool(&mut open)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .frame(theme::popover_frame(p))
        .gap(4.0)
        .show(|ui| {
            ui.set_width(230.0);
            let branch_row = if branch_label.is_some() {
                format!("Branch vs {branch_name}")
            } else {
                "Branch comparison".to_string()
            };
            for (candidate, label, count) in [
                (Scope::Changed, changed_label.to_string(), files),
                (Scope::Turn, "Last turn".to_string(), turn),
                (Scope::Branch, branch_row, branch_files),
            ] {
                let row = widgets::menu_item(ui, &label, None, None, p);
                let count_galley =
                    ui.painter()
                        .layout_no_wrap(count.to_string(), theme::font(12.5), p.fg_muted);
                ui.painter().galley(
                    Pos2::new(
                        row.rect.right() - 8.0 - count_galley.size().x,
                        row.rect.center().y - count_galley.size().y * 0.5,
                    ),
                    count_galley,
                    p.fg_muted,
                );
                if candidate == scope {
                    icons::paint(
                        ui,
                        Icon::Check,
                        Rect::from_center_size(
                            Pos2::new(row.rect.right() - 26.0, row.rect.center().y),
                            Vec2::splat(12.0),
                        ),
                        p.primary,
                    );
                }
                if row.clicked() && candidate != scope {
                    chosen = Some(candidate);
                    close_menu = true;
                }
            }
        });
    ui.memory_mut(|m| m.data.insert_temp(menu_id, open && !close_menu));
    chosen
}

fn empty_state(ui: &mut Ui, p: &Palette, scope: Scope) {
    let (title, hint) = match scope {
        Scope::Changed => (
            "No changes yet",
            "Edits made by the agent will show up here.",
        ),
        Scope::Turn => (
            "No changes in this turn",
            "Switch to Changed to see the whole session.",
        ),
        Scope::Branch => (
            "No branch changes",
            "Commits on this branch are compared against a base branch.",
        ),
    };
    surfaces::empty_state(ui, p, Icon::Diff, title, hint);
}

fn clean_state(ui: &mut Ui, p: &Palette) {
    surfaces::empty_state(
        ui,
        p,
        Icon::CheckCheck,
        "Working tree clean",
        "Staged and unstaged edits will appear here.",
    );
}

// --- file blocks -----------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn file_block(
    ui: &mut Ui,
    p: &Palette,
    entry: &Entry,
    depth: usize,
    tree: bool,
    single: bool,
    diff: &mut DiffCtx,
) {
    let path = entry.path();
    let key = entry.key(diff.workspace, diff.scope, diff.session);
    let open_id = Id::unique(("diff-open", diff.workspace, key.clone()));
    let jump_here = diff.jump.is_some_and(|jump| jump.path == path);
    let mut open = ui
        .memory(|m| m.data.get_temp::<bool>(open_id))
        .unwrap_or(single || jump_here);
    if (diff
        .find
        .active_match
        .is_some_and(|found| found.path == path)
        || jump_here)
        && !open
    {
        open = true;
        ui.memory_mut(|m| m.data.insert_temp(open_id, true));
    }
    let name = if tree {
        file_name(path)
    } else {
        path.to_string()
    };
    let staged = match entry {
        Entry::Native { side, .. } => *side == Side::Staged,
        Entry::Server { .. } => path_is_staged(diff.staged_paths, path),
        Entry::Branch { .. } => false,
    };
    let can_toggle = match entry {
        Entry::Native { .. } => true,
        Entry::Server { .. } => diff.native_ready,
        Entry::Branch { .. } => false,
    };
    let can_discard = matches!(
        entry,
        Entry::Native {
            side: Side::Unstaged,
            ..
        }
    );
    let can_act = !diff.applying;
    let (rect, response) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), FILE_HEADER_HEIGHT),
        Sense::click(),
    );
    let mut header_clicked_control = false;
    if ui.is_rect_visible(rect) {
        indent_guides(ui, rect, depth, p);
        let x = rect.left() + 8.0 + depth as f32 * INDENT;
        if open {
            ui.painter().rect_filled(
                rect,
                CornerRadius::same(theme::radius::MD),
                p.scale_alpha(p.selection, 0.35),
            );
        } else if response.hovered() {
            ui.painter()
                .rect_filled(rect, CornerRadius::same(theme::radius::MD), p.hover);
        }
        icons::paint(
            ui,
            if open {
                Icon::ChevronDown
            } else {
                Icon::ChevronRight
            },
            Rect::from_center_size(Pos2::new(x + 9.0, rect.center().y), Vec2::splat(13.0)),
            p.fg_muted,
        );
        let status = entry.status();
        let (letter, color) = status_mark(status, p);
        surfaces::status_letter(
            ui,
            Rect::from_center_size(Pos2::new(x + 29.0, rect.center().y), Vec2::new(16.0, 16.0)),
            p,
            letter,
            color,
        );
        let (icon, tint) = file_visual(path, p);
        icons::paint(
            ui,
            icon,
            Rect::from_center_size(Pos2::new(x + 46.0, rect.center().y), Vec2::splat(14.0)),
            tint,
        );

        let mut action_x = rect.right() - 14.0;
        let review_rect =
            Rect::from_center_size(Pos2::new(action_x, rect.center().y), Vec2::splat(20.0));
        let reviewed_now = diff.reviewed.contains(path);
        {
            let review = ui.interact(
                review_rect,
                Id::unique(("diff-reviewed", key.clone())),
                Sense::click(),
            );
            if review.hovered() {
                ui.painter().rect_filled(
                    review_rect,
                    CornerRadius::same(theme::radius::XS),
                    p.hover,
                );
            }
            icons::paint(
                ui,
                if reviewed_now {
                    Icon::CircleCheck
                } else {
                    Icon::Circle
                },
                Rect::from_center_size(review_rect.center(), Vec2::splat(13.0)),
                if reviewed_now {
                    p.success_text
                } else if review.hovered() {
                    p.fg
                } else {
                    p.fg_muted
                },
            );
            let tip = if reviewed_now {
                "Reviewed · click to mark unreviewed"
            } else {
                "Mark as reviewed"
            };
            let review = review.on_hover_text(tip);
            if review.clicked() || review.is_pointer_button_down_on() {
                header_clicked_control = true;
            }
            if review.clicked() {
                diff.reviewed.toggle(path);
            }
        }
        action_x -= 22.0;
        let copy_rect =
            Rect::from_center_size(Pos2::new(action_x, rect.center().y), Vec2::splat(20.0));
        let mut discard_rect = None;
        if can_discard {
            action_x -= 22.0;
            discard_rect = Some(Rect::from_center_size(
                Pos2::new(action_x, rect.center().y),
                Vec2::splat(20.0),
            ));
        }
        let mut stage_rect = None;
        if can_toggle {
            action_x -= 22.0;
            stage_rect = Some(Rect::from_center_size(
                Pos2::new(action_x, rect.center().y),
                Vec2::splat(20.0),
            ));
        }
        let stats_right = action_x - 10.0 - 8.0;

        let text_left = x + 58.0;
        let text_right = stats_right - 84.0 - 6.0;
        let (path_color, name_color) = match path.rsplit_once('/') {
            Some(_) if tree => (p.fg_muted, p.fg),
            _ => (p.fg, p.fg),
        };
        let dir_label = if tree {
            String::new()
        } else {
            path.rsplit_once('/')
                .map(|(dir, _)| format!("{dir}/"))
                .unwrap_or_default()
        };
        let available_text = (text_right - text_left).max(24.0);
        let dir_galley = surfaces::truncated_galley(
            ui,
            dir_label,
            theme::font(13.0),
            path_color,
            (available_text * 0.52).max(8.0),
        );
        ui.painter().galley(
            Pos2::new(text_left, rect.center().y - dir_galley.size().y * 0.5),
            dir_galley.clone(),
            path_color,
        );
        let name_width = (available_text - dir_galley.size().x).max(24.0);
        let name_galley =
            surfaces::truncated_galley(ui, name.clone(), theme::font(13.0), name_color, name_width);
        ui.painter().galley(
            Pos2::new(
                text_left + dir_galley.size().x,
                rect.center().y - name_galley.size().y * 0.5,
            ),
            name_galley,
            name_color,
        );

        let added = format!("+{}", entry.additions());
        let removed = format!("−{}", entry.deletions());
        let removed_galley =
            ui.painter()
                .layout_no_wrap(removed.clone(), theme::font_mono(11.5), p.red);
        let added_galley =
            ui.painter()
                .layout_no_wrap(added.clone(), theme::font_mono(11.5), p.green);
        ui.painter().galley(
            Pos2::new(
                stats_right - removed_galley.size().x,
                rect.center().y - removed_galley.size().y * 0.5,
            ),
            removed_galley.clone(),
            p.red,
        );
        ui.painter().galley(
            Pos2::new(
                stats_right - removed_galley.size().x - 4.0 - added_galley.size().x,
                rect.center().y - added_galley.size().y * 0.5,
            ),
            added_galley,
            p.green,
        );

        if let Some(stage_rect) = stage_rect {
            let stage = ui.interact(
                stage_rect,
                Id::unique(("diff-stage", key.clone())),
                Sense::click(),
            );
            if stage.hovered() && can_act {
                ui.painter().rect_filled(
                    stage_rect,
                    CornerRadius::same(theme::radius::XS),
                    p.hover,
                );
            }
            let tint = if !can_act {
                p.disabled
            } else if staged {
                p.success_text
            } else if stage.hovered() {
                p.fg
            } else {
                p.fg_muted
            };
            icons::paint(
                ui,
                if staged {
                    Icon::CheckCheck
                } else {
                    Icon::Check
                },
                Rect::from_center_size(stage_rect.center(), Vec2::splat(12.0)),
                tint,
            );
            let tip = if !can_act {
                "Applying a Git change…"
            } else if staged {
                "Unstage file"
            } else {
                "Stage file"
            };
            let stage = stage.on_hover_text(tip);
            if stage.clicked() || stage.is_pointer_button_down_on() {
                header_clicked_control = true;
            }
            if stage.clicked() && can_act {
                if staged {
                    if let Some(old) = entry.old_path() {
                        diff.pending.queue_file(old, GitFileOp::Unstage);
                    }
                    diff.pending.queue_file(path, GitFileOp::Unstage);
                } else {
                    diff.pending.queue_file(path, GitFileOp::Stage);
                }
            }
        }
        if let Some(discard_rect) = discard_rect {
            let arm_id = Id::unique(("diff-discard", key.clone()));
            let armed = ui
                .memory(|m| m.data.get_temp::<f64>(arm_id))
                .is_some_and(|stamp| ui.input(|i| i.time - stamp < 3.0));
            let discard = ui.interact(
                discard_rect,
                Id::unique(("diff-discard-hit", key.clone())),
                Sense::click(),
            );
            if discard.hovered() && can_act {
                ui.painter().rect_filled(
                    discard_rect,
                    CornerRadius::same(theme::radius::XS),
                    p.hover,
                );
            }
            icons::paint(
                ui,
                Icon::Trash,
                Rect::from_center_size(discard_rect.center(), Vec2::splat(12.0)),
                if !can_act {
                    p.disabled
                } else if armed {
                    p.red
                } else {
                    p.fg_muted
                },
            );
            let tip = if !can_act {
                "Applying a Git change…"
            } else if armed {
                "Click again to discard"
            } else {
                "Discard file"
            };
            let discard = discard.on_hover_text(tip);
            if discard.clicked() || discard.is_pointer_button_down_on() {
                header_clicked_control = true;
            }
            if discard.clicked() && can_act {
                if armed {
                    ui.memory_mut(|m| m.data.remove_temp::<f64>(arm_id));
                    diff.pending.queue_file(path, GitFileOp::Discard);
                } else {
                    ui.memory_mut(|m| {
                        m.data.insert_temp(arm_id, ui.input(|i| i.time));
                    });
                }
            }
        }
        let copy = ui.interact(
            copy_rect,
            Id::unique(("diff-copy", key.clone())),
            Sense::click(),
        );
        if copy.hovered() {
            ui.painter()
                .rect_filled(copy_rect, CornerRadius::same(theme::radius::XS), p.hover);
        }
        icons::paint(
            ui,
            Icon::Copy,
            Rect::from_center_size(copy_rect.center(), Vec2::splat(12.0)),
            if copy.hovered() { p.fg } else { p.fg_muted },
        );
        let copy = copy.on_hover_text("Copy path");
        if copy.clicked() || copy.is_pointer_button_down_on() {
            header_clicked_control = true;
        }
        if copy.clicked() {
            ui.ctx().copy_text(path.to_string());
        }
    }
    let tooltip = match entry.old_path() {
        Some(old) => format!("{old} → {path}"),
        None => path.to_string(),
    };
    let tooltip = if entry.is_branch() {
        format!(
            "{tooltip}\nBranch vs {} (read-only)",
            diff.branch_label.unwrap_or("base")
        )
    } else {
        tooltip
    };
    let response = response.on_hover_text(tooltip);
    if response.clicked() && !header_clicked_control {
        open = !open;
        ui.memory_mut(|m| m.data.insert_temp(open_id, open));
    }
    if !open {
        return;
    }

    let additions = entry.additions();
    let deletions = entry.deletions();
    if let Some((side, native)) = entry.native_diff() {
        if native.submodule {
            submodule_diff_view(ui, p, native, depth);
            ui.add_space(2.0);
            return;
        }
        if xlsx_diff::is_workbook_path(path)
            && workbook_diff_section(ui, p, diff, native, side, &key, depth)
        {
            ui.add_space(2.0);
            return;
        }
    }
    if let Some((side, native)) = entry.native_diff()
        && (native.binary || diff_media::patch_is_binary(&native.patch))
    {
        if diff_media::is_image_path(path) {
            image_diff_view(ui, p, diff, path, native, side, depth);
        } else {
            binary_diff_view(ui, p, diff, path, native, side, depth);
        }
        ui.add_space(2.0);
        return;
    }

    let mut show_raw_patch = true;
    if let Some((side, native)) = entry.native_diff()
        && diff_media::is_notebook_path(path)
    {
        show_raw_patch = notebook_section(ui, p, diff, native, side, &key, depth);
    }

    if show_raw_patch {
        if additions + deletions > GATE_LINES as u32 {
            let gate_id = Id::unique(("diff-gate", key.clone()));
            let force = ui
                .memory(|m| m.data.get_temp::<bool>(gate_id))
                .unwrap_or(false)
                || jump_here
                || diff
                    .find
                    .active_match
                    .is_some_and(|found| found.path == path);
            if !force {
                ui.add_space(4.0);
                if gate(ui, p, additions + deletions) {
                    ui.memory_mut(|m| m.data.insert_temp(gate_id, true));
                }
                return;
            }
        }
        let parsed = parsed_patch_cached(ui.ctx(), &key, entry.patch());
        let native_side = entry.native_side();
        let allow_select =
            native_side.is_some() && parsed.as_ref().is_some_and(|file| file.line_stageable());
        let empty_native_patch = matches!(entry, Entry::Native { .. } | Entry::Branch { .. })
            && parsed.as_ref().is_some_and(|file| file.hunks.is_empty())
            && additions + deletions == 0;
        if empty_native_patch {
            let note = if entry.is_branch() {
                "No textual changes to display."
            } else {
                match entry.status() {
                    "added" => "Empty new file. Stage it from the file header.",
                    "deleted" => "Empty deleted file. Stage or unstage it from the file header.",
                    "renamed" => "Renamed file. Stage or unstage it from the file header.",
                    "copied" => "Copied file. Stage or unstage it from the file header.",
                    "mode" => "File mode change. Stage or unstage it from the file header.",
                    _ => "No textual changes to display.",
                }
            };
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.add_space(12.0 + depth as f32 * INDENT);
                ui.label(
                    RichText::new(note)
                        .font(theme::font(12.0))
                        .color(p.fg_muted),
                );
            });
        } else {
            let limit_id = Id::unique(("diff-limit", key.clone()));
            let mut limit = ui
                .memory(|m| m.data.get_temp::<usize>(limit_id))
                .unwrap_or(PAGE_LINES);
            let total = patch_total(ui.ctx(), &key, entry.patch());
            if jump_here {
                limit = limit.max(total);
            }
            patch_view(
                ui,
                p,
                diff,
                &key,
                path,
                entry.patch(),
                parsed.as_deref(),
                native_side,
                limit,
                allow_select,
            );
            if allow_select && let Some(side) = native_side {
                selection_bar(ui, p, diff, path, side, parsed.as_deref(), depth);
            }
            if total > limit {
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    ui.add_space(12.0 + depth as f32 * INDENT);
                    let remaining = total - limit;
                    if widgets::ghost_button(ui, &format!("Show {remaining} more lines"), None, p)
                        .clicked()
                    {
                        limit += PAGE_LINES;
                        ui.memory_mut(|m| m.data.insert_temp(limit_id, limit));
                    }
                });
            } else if entry.more() {
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    ui.add_space(12.0 + depth as f32 * INDENT);
                    ui.label(
                        RichText::new("Diff truncated by the server.")
                            .font(theme::font(12.0))
                            .color(p.fg_muted),
                    );
                });
            }
        }
    }

    let comment_count = diff.comments.count_for_file(path);
    if comment_count > 0 {
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            ui.add_space(12.0 + depth as f32 * INDENT);
            let label = if comment_count == 1 {
                "Attach comment to chat".to_string()
            } else {
                format!("Attach {comment_count} comments to chat")
            };
            if widgets::button_ex(
                ui,
                &label,
                Some(Icon::MessageSquare),
                widgets::ButtonVariant::Ghost,
                widgets::ButtonSize::Xs,
                true,
                p,
            )
            .clicked()
            {
                let comments = diff.comments.for_file(path);
                diff.pending.compose.push(format_comments(&comments));
            }
        });
    }
    ui.add_space(2.0);
}

fn gate(ui: &mut Ui, p: &Palette, lines: u32) -> bool {
    let mut render = false;
    ui.vertical_centered(|ui| {
        ui.add_space(16.0);
        ui.label(
            RichText::new(format!("Large diff ({lines} changed lines)"))
                .font(theme::font_semibold(13.5))
                .color(p.fg),
        );
        ui.add_space(4.0);
        ui.label(
            RichText::new("Rendering a diff this size costs a frame budget every scroll.")
                .font(theme::font(12.5))
                .color(p.fg_muted),
        );
        ui.add_space(6.0);
        if ui
            .add(
                egui::Label::new(
                    RichText::new("Render anyway")
                        .font(theme::font(13.5))
                        .color(p.primary),
                )
                .sense(Sense::click()),
            )
            .clicked()
        {
            render = true;
        }
        ui.add_space(16.0);
    });
    render
}

// --- media views -----------------------------------------------------------

fn blob_specs(
    diff: &DiffCtx,
    side: Option<Side>,
    native: &NativeFileDiff,
) -> (Option<String>, Option<String>) {
    let old_path = native.old_path.as_deref().unwrap_or(&native.file);
    match side {
        Some(Side::Unstaged) => (
            (!native.new_file).then(|| format!(":{old_path}")),
            (!native.deleted_file).then(|| format!("WORKTREE:{}", native.file)),
        ),
        Some(Side::Staged) => (
            (!native.new_file).then(|| format!("HEAD:{old_path}")),
            (!native.deleted_file).then(|| format!(":{}", native.file)),
        ),
        None => {
            let base = diff.branch_base.unwrap_or("HEAD");
            (
                (!native.new_file).then(|| format!("{base}:{old_path}")),
                (!native.deleted_file).then(|| format!("HEAD:{}", native.file)),
            )
        }
    }
}

fn ensure_blob(diff: &mut DiffCtx, spec: &str) {
    if !diff.blobs.contains_key(spec) {
        diff.pending.queue_blob(spec);
    }
}

fn blob_size_label(diff: &DiffCtx, spec: Option<&str>) -> String {
    let Some(spec) = spec else {
        return "none".into();
    };
    match diff.blobs.get(spec) {
        Some(GitBlob::Ready(bytes)) => diff_media::human_size(bytes.len()),
        Some(GitBlob::Failed(_)) => "unavailable".into(),
        _ => "loading…".into(),
    }
}

fn blob_bytes<'a>(diff: &'a DiffCtx, spec: Option<&str>) -> Option<&'a [u8]> {
    match diff.blobs.get(spec?)? {
        GitBlob::Ready(bytes) => Some(bytes.as_slice()),
        _ => None,
    }
}

fn blob_failure<'a>(diff: &'a DiffCtx, spec: Option<&str>) -> Option<&'a str> {
    match diff.blobs.get(spec?)? {
        GitBlob::Failed(message) => Some(message.as_str()),
        _ => None,
    }
}

#[allow(clippy::too_many_arguments)]
fn image_panel(
    ui: &mut Ui,
    p: &Palette,
    diff: &DiffCtx,
    title: &str,
    spec: Option<&str>,
    max_width: f32,
    max_height: f32,
    placeholder: &str,
) {
    ui.label(
        RichText::new(format!("{title} · {}", blob_size_label(diff, spec)))
            .font(theme::font_semibold(11.5))
            .color(p.fg_muted),
    );
    ui.add_space(4.0);
    let Some(spec) = spec else {
        let (rect, _) =
            ui.allocate_exact_size(Vec2::new(max_width.min(260.0), 92.0), Sense::hover());
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme::radius::MD), p.card);
        ui.painter().rect_stroke(
            rect,
            CornerRadius::same(theme::radius::MD),
            Stroke::new(theme::HAIRLINE, p.border),
            egui::StrokeKind::Inside,
        );
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            placeholder,
            theme::font(12.5),
            p.fg_muted,
        );
        return;
    };
    match diff.blobs.get(spec) {
        Some(GitBlob::Ready(bytes)) => {
            match diff_media::image_texture(ui.ctx(), diff.revision, spec, bytes) {
                Ok(texture) => {
                    let size = diff_media::preview_size(&texture, max_width, max_height);
                    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
                    ui.painter().rect_filled(
                        rect.expand(1.0),
                        CornerRadius::same(theme::radius::MD),
                        p.border,
                    );
                    ui.painter().image(
                        texture.id(),
                        rect,
                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                        Color32::WHITE,
                    );
                    ui.add_space(2.0);
                    let dimensions = texture.size();
                    ui.label(
                        RichText::new(format!("{}×{} px", dimensions[0], dimensions[1]))
                            .font(theme::font_mono(10.5))
                            .color(p.fg_faint),
                    );
                }
                Err(message) => {
                    ui.label(
                        RichText::new(format!("Preview unavailable: {message}"))
                            .font(theme::font(12.0))
                            .color(p.warning_text),
                    );
                }
            }
        }
        Some(GitBlob::Failed(message)) => {
            ui.label(
                RichText::new(format!("Preview unavailable: {message}"))
                    .font(theme::font(12.0))
                    .color(p.warning_text),
            );
        }
        _ => {
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
                widgets::paint_spinner(ui, rect.center(), 12.0, p.primary);
                ui.label(
                    RichText::new("Loading preview…")
                        .font(theme::font(12.0))
                        .color(p.fg_muted),
                );
            });
        }
    }
}

fn image_diff_view(
    ui: &mut Ui,
    p: &Palette,
    diff: &mut DiffCtx,
    path: &str,
    native: &NativeFileDiff,
    side: Option<Side>,
    depth: usize,
) {
    let (before, after) = blob_specs(diff, side, native);
    for spec in [&before, &after].into_iter().flatten() {
        ensure_blob(diff, spec);
    }
    ui.add_space(4.0);
    let before_placeholder = if native.new_file {
        "New file · nothing before"
    } else {
        "No preview"
    };
    let after_placeholder = if native.deleted_file {
        "Deleted file · nothing after"
    } else {
        "No preview"
    };
    let before_ref = before.as_deref();
    let after_ref = after.as_deref();
    let diff_ref: &DiffCtx = diff;
    ui.horizontal(|ui| {
        ui.add_space(12.0 + depth as f32 * INDENT);
        ui.vertical(|ui| {
            let available = ui.available_width() - 12.0;
            ui.label(
                RichText::new(format!(
                    "Image · {} · {} · {} before → {} after",
                    file_name(path),
                    native.status,
                    blob_size_label(diff_ref, before_ref),
                    blob_size_label(diff_ref, after_ref)
                ))
                .font(theme::font(11.5))
                .color(p.fg_muted),
            );
            ui.add_space(6.0);
            if available >= 500.0 {
                let column = ((available - 12.0) * 0.5).max(150.0);
                ui.horizontal_top(|ui| {
                    ui.vertical(|ui| {
                        ui.set_width(column);
                        image_panel(
                            ui,
                            p,
                            diff_ref,
                            "Before",
                            before_ref,
                            column,
                            260.0,
                            before_placeholder,
                        );
                    });
                    ui.add_space(12.0);
                    ui.vertical(|ui| {
                        ui.set_width(column);
                        image_panel(
                            ui,
                            p,
                            diff_ref,
                            "After",
                            after_ref,
                            column,
                            260.0,
                            after_placeholder,
                        );
                    });
                });
            } else {
                ui.vertical(|ui| {
                    ui.set_width(available.max(120.0));
                    image_panel(
                        ui,
                        p,
                        diff_ref,
                        "Before",
                        before_ref,
                        available.max(120.0),
                        220.0,
                        before_placeholder,
                    );
                    ui.add_space(10.0);
                    image_panel(
                        ui,
                        p,
                        diff_ref,
                        "After",
                        after_ref,
                        available.max(120.0),
                        220.0,
                        after_placeholder,
                    );
                });
            }
        });
    });
    ui.add_space(6.0);
}

fn binary_diff_view(
    ui: &mut Ui,
    p: &Palette,
    diff: &mut DiffCtx,
    path: &str,
    native: &NativeFileDiff,
    side: Option<Side>,
    depth: usize,
) {
    let (before, after) = blob_specs(diff, side, native);
    for spec in [&before, &after].into_iter().flatten() {
        ensure_blob(diff, spec);
    }
    let before_ref = before.as_deref();
    let after_ref = after.as_deref();
    let diff_ref: &DiffCtx = diff;
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.add_space(12.0 + depth as f32 * INDENT);
        ui.vertical(|ui| {
            ui.set_width((ui.available_width() - 4.0).max(180.0));
            egui::Frame::new()
                .fill(p.card)
                .corner_radius(CornerRadius::same(theme::radius::MD))
                .inner_margin(Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    ui.set_width((ui.available_width() - 24.0).max(180.0));
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Binary file")
                                .font(theme::font_semibold(13.0))
                                .color(p.fg),
                        );
                        let (letter, color) = status_mark(&native.status, p);
                        ui.label(
                            RichText::new(format!("{letter} · {}", native.status))
                                .font(theme::font_medium(11.5))
                                .color(color),
                        );
                    });
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(format!(
                            "{} · {} before → {} after",
                            file_name(path),
                            blob_size_label(diff_ref, before_ref),
                            blob_size_label(diff_ref, after_ref)
                        ))
                        .font(theme::font_mono(11.5))
                        .color(p.fg_muted),
                    );
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(
                            "Line-by-line staging is unavailable for binary files. Stage or unstage the whole file from the file header.",
                        )
                        .font(theme::font(12.0))
                        .color(p.fg_muted),
                    );
                    let failures = [
                        before_ref.and_then(|spec| blob_failure(diff_ref, Some(spec))),
                        after_ref.and_then(|spec| blob_failure(diff_ref, Some(spec))),
                    ];
                    for failure in failures.into_iter().flatten() {
                        ui.label(
                            RichText::new(format!("Preview unavailable: {failure}"))
                                .font(theme::font(12.0))
                                .color(p.warning_text),
                        );
                    }
                    ui.add_space(8.0);
                    if let Some(bytes) = blob_bytes(diff_ref, after_ref)
                        .or_else(|| blob_bytes(diff_ref, before_ref))
                    {
                        ui.label(
                            RichText::new("Hex preview · first 128 bytes")
                                .font(theme::font_semibold(10.5))
                                .color(p.fg_faint),
                        );
                        ui.add_space(4.0);
                        egui::Frame::new()
                            .fill(p.code_bg)
                            .corner_radius(CornerRadius::same(theme::radius::SM))
                            .inner_margin(Margin::symmetric(8, 6))
                            .show(ui, |ui| {
                                ui.set_width((ui.available_width() - 16.0).max(120.0));
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(diff_media::format_hex_preview(bytes))
                                            .font(theme::font_mono(11.0))
                                            .color(p.body),
                                    )
                                    .wrap(),
                                );
                            });
                    } else if failures.into_iter().all(|failure| failure.is_none()) {
                        ui.label(
                            RichText::new("Loading binary preview…")
                                .font(theme::font(12.0))
                                .color(p.fg_muted),
                        );
                    }
                });
        });
    });
    ui.add_space(6.0);
}

#[allow(clippy::too_many_arguments)]
fn notebook_section(
    ui: &mut Ui,
    p: &Palette,
    diff: &mut DiffCtx,
    native: &NativeFileDiff,
    side: Option<Side>,
    key: &str,
    depth: usize,
) -> bool {
    let (before, after) = blob_specs(diff, side, native);
    for spec in [&before, &after].into_iter().flatten() {
        ensure_blob(diff, spec);
    }
    let raw_id = Id::unique(("diff-notebook-raw", key, diff.workspace));
    let mut show_raw = ui
        .memory(|m| m.data.get_temp::<bool>(raw_id))
        .unwrap_or(false);
    let before_ref = before.as_deref();
    let after_ref = after.as_deref();
    let diff_ref: &DiffCtx = diff;

    let mut parsed: Option<Result<Vec<NotebookDiffRow>, String>> = None;
    let mut failure: Option<String> = None;
    let mut loading = false;
    let old_state = read_blob_text(diff_ref, before_ref);
    let new_state = read_blob_text(diff_ref, after_ref);
    match (old_state, new_state) {
        (BlobText::Failed(message), _) | (_, BlobText::Failed(message)) => {
            failure = Some(message.to_string());
        }
        (BlobText::Ready(old), BlobText::Ready(new)) => {
            parsed = Some(diff_media::notebook_diff(old, new));
        }
        _ => loading = true,
    }

    if let Some(result) = parsed {
        match result {
            Ok(rows) => {
                diff_media::notebook_diff_view(ui, p, &rows);
                ui.horizontal(|ui| {
                    indent_depth(ui, depth);
                    let label = if show_raw {
                        "Hide raw JSON diff"
                    } else {
                        "Show raw JSON diff"
                    };
                    if widgets::button_ex(
                        ui,
                        label,
                        Some(Icon::Diff),
                        widgets::ButtonVariant::Ghost,
                        widgets::ButtonSize::Xs,
                        true,
                        p,
                    )
                    .clicked()
                    {
                        show_raw = !show_raw;
                        ui.memory_mut(|m| m.data.insert_temp(raw_id, show_raw));
                    }
                });
                ui.add_space(4.0);
                return show_raw;
            }
            Err(message) => {
                ui.add_space(2.0);
                ui.horizontal(|ui| {
                    indent_depth(ui, depth);
                    ui.label(
                        RichText::new(format!(
                            "Notebook preview unavailable ({message}). Showing the raw diff instead."
                        ))
                        .font(theme::font(12.0))
                        .color(p.warning_text),
                    );
                });
                ui.add_space(2.0);
                return true;
            }
        }
    }
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        indent_depth(ui, depth);
        if let Some(message) = failure {
            ui.label(
                RichText::new(format!(
                    "Notebook preview unavailable ({message}). Showing the raw diff instead."
                ))
                .font(theme::font(12.0))
                .color(p.warning_text),
            );
        } else if loading {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
            widgets::paint_spinner(ui, rect.center(), 12.0, p.primary);
            ui.label(
                RichText::new("Loading notebook cells…")
                    .font(theme::font(12.0))
                    .color(p.fg_muted),
            );
        }
    });
    ui.add_space(2.0);
    true
}

enum BlobBytes<'a> {
    Ready(Option<&'a [u8]>),
    Loading,
    Failed(&'a str),
}

fn read_blob_bytes<'a>(diff: &'a DiffCtx, spec: Option<&str>) -> BlobBytes<'a> {
    let Some(spec) = spec else {
        return BlobBytes::Ready(None);
    };
    match diff.blobs.get(spec) {
        Some(GitBlob::Ready(bytes)) => BlobBytes::Ready(Some(bytes.as_slice())),
        Some(GitBlob::Failed(message)) => BlobBytes::Failed(message.as_str()),
        _ => BlobBytes::Loading,
    }
}

#[allow(clippy::too_many_arguments)]
fn workbook_diff_section(
    ui: &mut Ui,
    p: &Palette,
    diff: &mut DiffCtx,
    native: &NativeFileDiff,
    side: Option<Side>,
    key: &str,
    depth: usize,
) -> bool {
    let (before, after) = blob_specs(diff, side, native);
    for spec in [&before, &after].into_iter().flatten() {
        ensure_blob(diff, spec);
    }
    let raw_id = Id::unique(("diff-workbook-raw", key, diff.workspace));
    let mut show_raw = ui
        .memory(|m| m.data.get_temp::<bool>(raw_id))
        .unwrap_or(false);
    let before_ref = before.as_deref();
    let after_ref = after.as_deref();
    let diff_ref: &DiffCtx = diff;
    let old_state = read_blob_bytes(diff_ref, before_ref);
    let new_state = read_blob_bytes(diff_ref, after_ref);
    let failure = match (&old_state, &new_state) {
        (BlobBytes::Failed(message), _) | (_, BlobBytes::Failed(message)) => Some(*message),
        _ => None,
    };
    if let Some(message) = failure {
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            indent_depth(ui, depth);
            ui.label(
                RichText::new(format!(
                    "Workbook preview unavailable ({message}). Showing the raw diff instead."
                ))
                .font(theme::font(12.0))
                .color(p.warning_text),
            );
        });
        ui.add_space(2.0);
        return false;
    }
    let (BlobBytes::Ready(old), BlobBytes::Ready(new)) = (&old_state, &new_state) else {
        ui.add_space(2.0);
        ui.horizontal(|ui| {
            indent_depth(ui, depth);
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(16.0), Sense::hover());
            widgets::paint_spinner(ui, rect.center(), 12.0, p.primary);
            ui.label(
                RichText::new("Loading workbook cells…")
                    .font(theme::font(12.0))
                    .color(p.fg_muted),
            );
        });
        ui.add_space(2.0);
        return true;
    };
    match xlsx_diff::diff_workbooks(*old, *new) {
        Ok(workbook) => {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                indent_depth(ui, depth);
                ui.vertical(|ui| {
                    ui.set_width((ui.available_width() - 4.0).max(160.0));
                    xlsx_diff::workbook_diff_view(ui, p, &workbook);
                });
            });
            ui.horizontal(|ui| {
                indent_depth(ui, depth);
                let label = if show_raw {
                    "Hide raw diff"
                } else {
                    "Show raw diff"
                };
                if widgets::button_ex(
                    ui,
                    label,
                    Some(Icon::Diff),
                    widgets::ButtonVariant::Ghost,
                    widgets::ButtonSize::Xs,
                    true,
                    p,
                )
                .clicked()
                {
                    show_raw = !show_raw;
                    ui.memory_mut(|m| m.data.insert_temp(raw_id, show_raw));
                }
            });
            ui.add_space(4.0);
            show_raw
        }
        Err(message) => {
            ui.add_space(2.0);
            ui.horizontal(|ui| {
                indent_depth(ui, depth);
                ui.label(
                    RichText::new(format!(
                        "Workbook preview unavailable ({message}). Showing the raw diff instead."
                    ))
                    .font(theme::font(12.0))
                    .color(p.warning_text),
                );
            });
            ui.add_space(2.0);
            false
        }
    }
}

fn submodule_diff_view(ui: &mut Ui, p: &Palette, native: &NativeFileDiff, depth: usize) {
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        indent_depth(ui, depth);
        ui.vertical(|ui| {
            ui.set_width((ui.available_width() - 4.0).max(180.0));
            egui::Frame::new()
                .fill(p.card)
                .stroke(Stroke::new(theme::HAIRLINE, p.border))
                .corner_radius(CornerRadius::same(theme::radius::MD))
                .inner_margin(Margin::symmetric(12, 10))
                .show(ui, |ui| {
                    ui.set_width((ui.available_width() - 24.0).max(160.0));
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Submodule pointer")
                                .font(theme::font_semibold(13.0))
                                .color(p.fg),
                        );
                        let (label, color) = match (
                            native
                                .submodule_pointer
                                .as_ref()
                                .and_then(|pointer| pointer.old_sha.as_ref()),
                            native
                                .submodule_pointer
                                .as_ref()
                                .and_then(|pointer| pointer.new_sha.as_ref()),
                        ) {
                            (None, Some(_)) => ("Added", p.green),
                            (Some(_), None) => ("Removed", p.red),
                            _ => ("Changed", p.coral),
                        };
                        ui.label(
                            RichText::new(format!("{label} · {}", native.status))
                                .font(theme::font_medium(11.5))
                                .color(color),
                        );
                    });
                    ui.add_space(4.0);
                    let pointer = native.submodule_pointer.as_ref();
                    let old_sha = pointer.and_then(|pointer| pointer.old_sha.clone());
                    let new_sha = pointer.and_then(|pointer| pointer.new_sha.clone());
                    let old_label = match &old_sha {
                        Some(sha) => format!(
                            "before {} {}",
                            rchamber_git::short_sha(sha),
                            native.old_path.as_deref().unwrap_or(&native.file)
                        ),
                        None => "before (none)".to_string(),
                    };
                    let new_label = match &new_sha {
                        Some(sha) => format!("after {} {}", rchamber_git::short_sha(sha), native.file),
                        None => "after (none)".to_string(),
                    };
                    ui.label(
                        RichText::new(format!("{old_label} → {new_label}"))
                            .font(theme::font_mono(11.5))
                            .color(p.fg),
                    );
                    let describe = |sha: &Option<String>, subject: Option<&str>| match sha {
                        Some(sha) => match subject {
                            Some(subject) if !subject.is_empty() => {
                                format!("{} — {subject}", rchamber_git::short_sha(sha))
                            }
                            _ => format!(
                                "{} — commit subject unavailable locally",
                                rchamber_git::short_sha(sha)
                            ),
                        },
                        None => "no commit".to_string(),
                    };
                    ui.add_space(4.0);
                    if old_sha.is_some() || new_sha.is_some() {
                        ui.label(
                            RichText::new(format!(
                                "From: {}",
                                describe(
                                    &old_sha,
                                    pointer.and_then(|pointer| pointer.old_subject.as_deref())
                                )
                            ))
                            .font(theme::font(12.0))
                            .color(p.fg_muted),
                        );
                        ui.label(
                            RichText::new(format!(
                                "To: {}",
                                describe(
                                    &new_sha,
                                    pointer.and_then(|pointer| pointer.new_subject.as_deref())
                                )
                            ))
                            .font(theme::font(12.0))
                            .color(p.fg_muted),
                        );
                    } else {
                        ui.label(
                            RichText::new("Submodule commit ids are not available in this diff.")
                                .font(theme::font(12.0))
                                .color(p.fg_muted),
                        );
                    }
                    if pointer.is_some_and(|pointer| pointer.dirty) {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(
                                "The checked-out submodule also has uncommitted changes (dirty).",
                            )
                            .font(theme::font(11.5))
                            .color(p.warning_text),
                        );
                    }
                    let missing_subject = pointer.is_some_and(|pointer| {
                        (pointer.old_sha.is_some()
                            && pointer
                                .old_subject
                                .as_deref()
                                .is_none_or(str::is_empty))
                            || (pointer.new_sha.is_some()
                                && pointer
                                    .new_subject
                                    .as_deref()
                                    .is_none_or(str::is_empty))
                    });
                    if missing_subject {
                        ui.add_space(4.0);
                        ui.label(
                            RichText::new(
                                "Commit subjects are read from local git history only. A commit that has not been fetched or a submodule that is not initialized stays as a short SHA; remote and SSH workspaces do not fetch submodule history.",
                            )
                            .font(theme::font(11.5))
                            .color(p.fg_faint),
                        );
                    }
                    ui.add_space(4.0);
                    ui.label(
                        RichText::new(
                            "Submodule pointer changes are staged or unstaged as a whole file from the header; line-by-line staging is unavailable.",
                        )
                        .font(theme::font(11.5))
                        .color(p.fg_faint),
                    );
                });
        });
    });
}

fn indent_depth(ui: &mut Ui, depth: usize) {
    ui.add_space(12.0 + depth as f32 * INDENT);
}

enum BlobText<'a> {
    Ready(Option<&'a str>),
    Loading,
    Failed(&'a str),
}

fn read_blob_text<'a>(diff: &'a DiffCtx, spec: Option<&str>) -> BlobText<'a> {
    let Some(spec) = spec else {
        return BlobText::Ready(None);
    };
    match diff.blobs.get(spec) {
        Some(GitBlob::Ready(bytes)) => {
            if bytes.len() > NOTEBOOK_TEXT_LIMIT {
                return BlobText::Failed("the notebook is too large to preview");
            }
            match std::str::from_utf8(bytes) {
                Ok(text) => BlobText::Ready(Some(text)),
                Err(_) => BlobText::Failed("the file is not UTF-8 text"),
            }
        }
        Some(GitBlob::Failed(message)) => BlobText::Failed(message.as_str()),
        _ => BlobText::Loading,
    }
}

// --- line selection & comments ---------------------------------------------

#[derive(Clone, Default)]
struct LineSelection {
    revision: u64,
    selected: BTreeSet<(usize, usize)>,
    anchor: Option<(usize, usize)>,
}

fn selection_id(workspace: &str, side: Side, path: &str) -> Id {
    Id::unique(("diff-line-selection", workspace, side.index(), path))
}

fn load_selection(
    ctx: &egui::Context,
    workspace: &str,
    side: Side,
    path: &str,
    revision: u64,
) -> LineSelection {
    let id = selection_id(workspace, side, path);
    let mut selection = ctx
        .data(|data| data.get_temp::<LineSelection>(id))
        .unwrap_or_default();
    if selection.revision != revision {
        selection = LineSelection {
            revision,
            ..LineSelection::default()
        };
    }
    selection
}

fn save_selection(
    ctx: &egui::Context,
    workspace: &str,
    side: Side,
    path: &str,
    selection: &LineSelection,
) {
    let id = selection_id(workspace, side, path);
    ctx.data_mut(|data| data.insert_temp(id, selection.clone()));
}

fn clear_selection(ctx: &egui::Context, workspace: &str, side: Side, path: &str, revision: u64) {
    save_selection(
        ctx,
        workspace,
        side,
        path,
        &LineSelection {
            revision,
            ..LineSelection::default()
        },
    );
}

fn selection_bar(
    ui: &mut Ui,
    p: &Palette,
    diff: &mut DiffCtx,
    path: &str,
    side: Side,
    parsed: Option<&FilePatch>,
    depth: usize,
) {
    let Some(file) = parsed else {
        return;
    };
    let selection = load_selection(ui.ctx(), diff.workspace, side, path, diff.revision);
    let valid = selection
        .selected
        .iter()
        .filter(|(hunk, line)| {
            file.hunks
                .get(*hunk)
                .and_then(|hunk| hunk.lines.get(*line))
                .is_some_and(|line| {
                    matches!(line.kind, HunkLineKind::Added | HunkLineKind::Removed)
                })
        })
        .count();
    if valid == 0 {
        return;
    }
    ui.add_space(2.0);
    ui.horizontal(|ui| {
        ui.add_space(12.0 + depth as f32 * INDENT);
        ui.label(
            RichText::new(format!(
                "{valid} {} selected",
                if valid == 1 { "line" } else { "lines" }
            ))
            .font(theme::font(12.0))
            .color(p.fg_muted),
        );
        ui.add_space(4.0);
        let reverse = side == Side::Staged;
        let label = if reverse {
            "Unstage selected lines"
        } else {
            "Stage selected lines"
        };
        if widgets::button_ex(
            ui,
            label,
            Some(if reverse {
                Icon::CheckCheck
            } else {
                Icon::Check
            }),
            widgets::ButtonVariant::Primary,
            widgets::ButtonSize::Xs,
            !diff.applying,
            p,
        )
        .clicked()
            && !diff.applying
            && let Some(patch) = select_lines_patch(file, &selection.selected, reverse)
        {
            diff.pending.apply = Some(PendingApply::Lines {
                file: path.to_string(),
                patch,
                reverse,
            });
            clear_selection(ui.ctx(), diff.workspace, side, path, diff.revision);
        }
        if widgets::button_ex(
            ui,
            "Clear",
            None,
            widgets::ButtonVariant::Ghost,
            widgets::ButtonSize::Xs,
            !diff.applying,
            p,
        )
        .clicked()
        {
            clear_selection(ui.ctx(), diff.workspace, side, path, diff.revision);
        }
    });
}

#[derive(Default)]
struct GutterHit {
    toggle: bool,
    shift: bool,
    comment: bool,
}

#[allow(clippy::too_many_arguments)]
fn cell_gutters(
    ui: &mut Ui,
    p: &Palette,
    row_rect: Rect,
    origin: f32,
    allow_select: bool,
    cell: &Cell,
    key: &str,
    select_enabled: bool,
    selected: bool,
    has_comments: bool,
    half: u8,
) -> GutterHit {
    let mut hit = GutterHit::default();
    if allow_select && matches!(cell.kind, LineKind::Added | LineKind::Removed) {
        let select_rect = Rect::from_center_size(
            Pos2::new(origin + SELECT_WIDTH * 0.5, row_rect.center().y),
            Vec2::splat(18.0),
        );
        let response = ui.interact(
            select_rect,
            Id::unique(("diff-select", key, cell.hunk, cell.line, half)),
            Sense::click(),
        );
        let hovered = response.hovered() && select_enabled;
        if hovered {
            ui.painter().rect_filled(
                select_rect.shrink(1.0),
                CornerRadius::same(theme::radius::XS),
                p.hover,
            );
        }
        let box_rect = Rect::from_center_size(select_rect.center(), Vec2::splat(12.0));
        if selected {
            ui.painter().rect_filled(
                box_rect,
                CornerRadius::same(3),
                if select_enabled {
                    p.primary
                } else {
                    p.disabled
                },
            );
            icons::paint(
                ui,
                Icon::Check,
                Rect::from_center_size(box_rect.center(), Vec2::splat(10.0)),
                p.on_primary,
            );
        } else {
            ui.painter().rect_stroke(
                box_rect,
                CornerRadius::same(3),
                Stroke::new(
                    theme::HAIRLINE,
                    if hovered { p.fg_muted } else { p.border_hover },
                ),
                egui::StrokeKind::Inside,
            );
        }
        let response = response.on_hover_text(if cell.kind == LineKind::Added {
            "Select added line"
        } else {
            "Select removed line"
        });
        if response.clicked() && select_enabled {
            hit.toggle = true;
            hit.shift = ui.input(|i| i.modifiers.shift);
        }
    }
    let comment_x = origin + if allow_select { SELECT_WIDTH } else { 0.0 } + COMMENT_WIDTH * 0.5;
    let comment_rect =
        Rect::from_center_size(Pos2::new(comment_x, row_rect.center().y), Vec2::splat(18.0));
    let comment = ui.interact(
        comment_rect,
        Id::unique(("diff-comment-add", key, cell.hunk, cell.line, half)),
        Sense::click(),
    );
    if comment.hovered() {
        ui.painter().rect_filled(
            comment_rect.shrink(1.0),
            CornerRadius::same(theme::radius::XS),
            p.hover,
        );
    }
    let tint = if has_comments {
        p.primary_text
    } else if comment.hovered() {
        p.fg
    } else {
        p.fg_faint
    };
    icons::paint(
        ui,
        Icon::Plus,
        Rect::from_center_size(comment_rect.center(), Vec2::splat(11.0)),
        tint,
    );
    let comment = comment.on_hover_text("Add a review comment");
    if comment.clicked() {
        hit.comment = true;
    }
    hit
}

fn comment_anchor(cell: &Cell) -> Option<(CommentSide, u32)> {
    match cell.kind {
        LineKind::Removed => cell.old.map(|line| (CommentSide::Old, line)),
        LineKind::Added => cell.new.map(|line| (CommentSide::New, line)),
        LineKind::Context => cell
            .new
            .map(|line| (CommentSide::New, line))
            .or_else(|| cell.old.map(|line| (CommentSide::Old, line))),
    }
}

fn handle_cell_hit(
    selection: &mut LineSelection,
    selection_changed: &mut bool,
    diff: &mut DiffCtx,
    path: &str,
    cell: &Cell,
    hit: GutterHit,
    select_enabled: bool,
) {
    if hit.toggle && select_enabled && matches!(cell.kind, LineKind::Added | LineKind::Removed) {
        let key = (cell.hunk, cell.line);
        if hit.shift
            && let Some(anchor) = selection.anchor
            && anchor.0 == cell.hunk
        {
            let (low, high) = if anchor.1 <= cell.line {
                (anchor.1, cell.line)
            } else {
                (cell.line, anchor.1)
            };
            for line in low..=high {
                selection.selected.insert((cell.hunk, line));
            }
        } else if !selection.selected.remove(&key) {
            selection.selected.insert(key);
        }
        selection.anchor = Some(key);
        *selection_changed = true;
    }
    if hit.comment
        && let Some((side, line)) = comment_anchor(cell)
    {
        diff.draft.open_new(path, side, line, &cell.text);
    }
}

fn comment_card_height(ui: &Ui, p: &Palette, comment: &DiffComment, width: f32) -> f32 {
    let inner = (width - 20.0).max(80.0);
    let body = ui
        .painter()
        .layout(comment.text.clone(), theme::font(12.5), p.body, inner)
        .size()
        .y;
    96.0 + body
}

enum CommentAction {
    None,
    Attach,
    Edit,
    Delete,
}

fn comment_card(
    ui: &mut Ui,
    p: &Palette,
    comment: &DiffComment,
    width: f32,
    stale: bool,
) -> CommentAction {
    let mut action = CommentAction::None;
    egui::Frame::new()
        .fill(p.card)
        .corner_radius(CornerRadius::same(theme::radius::MD))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width((width - 20.0).max(80.0));
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 4.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!(
                        "{}:{} · {}",
                        comment.file,
                        comment.line,
                        comment.side.label()
                    ))
                    .font(theme::font_mono(11.0))
                    .color(p.fg_muted),
                );
                if stale {
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new("line changed")
                                .font(theme::font(11.0))
                                .color(p.coral),
                        );
                    });
                }
            });
            ui.add(
                egui::Label::new(
                    RichText::new(format!("> {}", comment.snippet.replace('\n', " ")))
                        .font(theme::font_mono(11.0))
                        .color(p.fg_faint),
                )
                .truncate(),
            );
            ui.add(
                egui::Label::new(
                    RichText::new(&comment.text)
                        .font(theme::font(12.5))
                        .color(p.body),
                )
                .wrap(),
            );
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                if widgets::button_ex(
                    ui,
                    "Attach",
                    None,
                    widgets::ButtonVariant::Ghost,
                    widgets::ButtonSize::Xs,
                    true,
                    p,
                )
                .clicked()
                {
                    action = CommentAction::Attach;
                }
                if widgets::button_ex(
                    ui,
                    "Edit",
                    None,
                    widgets::ButtonVariant::Ghost,
                    widgets::ButtonSize::Xs,
                    true,
                    p,
                )
                .clicked()
                {
                    action = CommentAction::Edit;
                }
                if widgets::button_ex(
                    ui,
                    "Delete",
                    Some(Icon::Trash),
                    widgets::ButtonVariant::Ghost,
                    widgets::ButtonSize::Xs,
                    true,
                    p,
                )
                .clicked()
                {
                    action = CommentAction::Delete;
                }
            });
        });
    action
}

fn comment_editor(ui: &mut Ui, p: &Palette, diff: &mut DiffCtx, path: &str, width: f32) {
    if !diff.draft.open {
        return;
    }
    let editor_id = Id::unique(("diff-comment-editor", diff.workspace));
    let save_key = ui.input_mut(|i| {
        i.consume_key(Modifiers::COMMAND, Key::Enter) || i.consume_key(Modifiers::CTRL, Key::Enter)
    });
    let cancel_key = ui.input_mut(|i| i.consume_key(Modifiers::NONE, Key::Escape));
    let mut save = save_key;
    let mut cancel = cancel_key;
    let editing_id = diff.draft.editing_id;
    let side = diff.draft.side;
    let line = diff.draft.line;
    egui::Frame::new()
        .fill(p.card)
        .corner_radius(CornerRadius::same(theme::radius::MD))
        .inner_margin(Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width((width - 20.0).max(80.0));
            ui.spacing_mut().item_spacing = Vec2::new(8.0, 4.0);
            ui.label(
                RichText::new(format!("Comment on {path}:{line} ({})", side.label()))
                    .font(theme::font(11.5))
                    .color(p.fg_muted),
            );
            ui.add(
                egui::Label::new(
                    RichText::new(format!("> {}", diff.draft.snippet.replace('\n', " ")))
                        .font(theme::font_mono(11.0))
                        .color(p.fg_faint),
                )
                .truncate(),
            );
            let response = ui.add(
                egui::TextEdit::multiline(&mut diff.draft.text)
                    .id(editor_id)
                    .desired_width(f32::INFINITY)
                    .desired_rows(3)
                    .hint_text("Leave a review comment…"),
            );
            if diff.draft.focus {
                response.request_focus();
                diff.draft.focus = false;
            }
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 4.0;
                let label = if editing_id.is_some() {
                    "Save comment"
                } else {
                    "Add comment"
                };
                if widgets::button_ex(
                    ui,
                    label,
                    Some(Icon::Check),
                    widgets::ButtonVariant::Primary,
                    widgets::ButtonSize::Xs,
                    !diff.draft.text.trim().is_empty(),
                    p,
                )
                .clicked()
                {
                    save = true;
                }
                if widgets::button_ex(
                    ui,
                    "Cancel",
                    None,
                    widgets::ButtonVariant::Ghost,
                    widgets::ButtonSize::Xs,
                    true,
                    p,
                )
                .clicked()
                {
                    cancel = true;
                }
            });
        });
    if cancel && !save {
        diff.draft.close();
        return;
    }
    if save && !diff.draft.text.trim().is_empty() {
        match editing_id {
            Some(id) => diff.comments.update(id, &diff.draft.text),
            None => {
                let text = diff.draft.text.clone();
                diff.comments
                    .add(path, side, line, &diff.draft.snippet, &text, diff.now_ms);
            }
        }
        diff.draft.close();
    }
}

#[allow(clippy::too_many_arguments)]
fn render_comment_block(
    ui: &mut Ui,
    p: &Palette,
    rect: Rect,
    width: f32,
    diff: &mut DiffCtx,
    path: &str,
    comments: &[DiffComment],
    indices: &[usize],
    editor: bool,
    current: &HashMap<u64, String>,
    stale_all: bool,
) {
    if indices.is_empty() && !editor {
        return;
    }
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::top_down(Align::Min)),
    );
    child.set_width(width);
    child.spacing_mut().item_spacing = Vec2::new(0.0, COMMENT_GAP);
    let mut attach: Vec<String> = Vec::new();
    let mut edit: Option<DiffComment> = None;
    let mut delete: Vec<u64> = Vec::new();
    for &index in indices {
        let Some(comment) = comments.get(index) else {
            continue;
        };
        let stale =
            stale_all || !snippet_matches(comment, current.get(&comment.id).map(String::as_str));
        match comment_card(&mut child, p, comment, width, stale) {
            CommentAction::None => {}
            CommentAction::Attach => attach.push(format_comment(comment)),
            CommentAction::Edit => edit = Some(comment.clone()),
            CommentAction::Delete => delete.push(comment.id),
        }
    }
    if editor {
        comment_editor(&mut child, p, diff, path, width);
    }
    for text in attach {
        diff.pending.compose.push(text);
    }
    for id in delete {
        diff.comments.remove(id);
        if diff.draft.editing_id == Some(id) {
            diff.draft.close();
        }
    }
    if let Some(comment) = edit {
        diff.draft.open_existing(&comment);
    }
}

// --- patch rendering -------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum LineKind {
    Context,
    Added,
    Removed,
}

impl Cell {
    fn anchors(&self) -> Vec<(CommentSide, u32)> {
        let mut anchors = Vec::new();
        match self.kind {
            LineKind::Removed => {
                if let Some(line) = self.old {
                    anchors.push((CommentSide::Old, line));
                }
            }
            LineKind::Added => {
                if let Some(line) = self.new {
                    anchors.push((CommentSide::New, line));
                }
            }
            LineKind::Context => {
                if let Some(line) = self.old {
                    anchors.push((CommentSide::Old, line));
                }
                if let Some(line) = self.new {
                    anchors.push((CommentSide::New, line));
                }
            }
        }
        anchors
    }
}

#[derive(Clone)]
struct Cell {
    old: Option<u32>,
    new: Option<u32>,
    sign: char,
    text: String,
    kind: LineKind,
    emph: Option<(usize, usize)>,
    spans: Vec<SyntaxSpan>,
    hunk: usize,
    line: usize,
}

#[derive(Clone)]
enum RowKind {
    Meta(String),
    Hunk {
        index: usize,
        text: String,
        raw: String,
    },
    Line(Cell),
    Split {
        left: Option<Cell>,
        right: Option<Cell>,
    },
}

#[derive(Clone)]
struct PatchRow {
    kind: RowKind,
    top: f32,
    height: f32,
}

struct PatchLayout {
    rows: Vec<PatchRow>,
    columns: usize,
}

#[cfg(test)]
fn hunk_starts(header: &str) -> (u32, u32) {
    let mut parts = header.split_whitespace();
    parts.next();
    let old = parts
        .next()
        .and_then(|part| part.trim_start_matches('-').split(',').next())
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(1);
    let new = parts
        .next()
        .and_then(|part| part.trim_start_matches('+').split(',').next())
        .and_then(|value| value.parse::<u32>().ok())
        .unwrap_or(1);
    (old.max(1), new.max(1))
}

fn expand_tabs(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut column = 0usize;
    for ch in text.chars() {
        if ch == '\t' {
            let spaces = 4 - column % 4;
            for _ in 0..spaces {
                out.push(' ');
            }
            column += spaces;
        } else {
            out.push(ch);
            column += 1;
        }
    }
    out
}

fn trim_span(chars: &[char], start: usize, end: usize) -> Option<(usize, usize)> {
    let mut start = start;
    let mut end = end;
    while start < end && chars[start].is_whitespace() {
        start += 1;
    }
    while end > start && chars[end - 1].is_whitespace() {
        end -= 1;
    }
    (start < end).then_some((start, end))
}

type Span = (usize, usize);

fn intraline(removed: &str, added: &str) -> (Option<Span>, Option<Span>) {
    let removed: Vec<char> = removed.chars().collect();
    let added: Vec<char> = added.chars().collect();
    let mut prefix = 0;
    while prefix < removed.len() && prefix < added.len() && removed[prefix] == added[prefix] {
        prefix += 1;
    }
    let mut suffix = 0;
    while suffix < removed.len().saturating_sub(prefix)
        && suffix < added.len().saturating_sub(prefix)
        && removed[removed.len() - 1 - suffix] == added[added.len() - 1 - suffix]
    {
        suffix += 1;
    }
    let left = trim_span(&removed, prefix, removed.len() - suffix);
    let right = trim_span(&added, prefix, added.len() - suffix);
    (left, right)
}

fn flush_pairs(
    rows: &mut Vec<(RowKind, f32)>,
    removals: &mut Vec<Cell>,
    additions: &mut Vec<Cell>,
    mode: DiffMode,
) {
    let count = removals.len().max(additions.len());
    if count == 0 {
        return;
    }
    let mut pairs: Vec<(Option<Cell>, Option<Cell>)> = Vec::with_capacity(count);
    for index in 0..count {
        let mut left = removals.get(index).cloned();
        let mut right = additions.get(index).cloned();
        if let (Some(removed), Some(added)) = (left.as_mut(), right.as_mut()) {
            let (left_span, right_span) = intraline(&removed.text, &added.text);
            removed.emph = left_span;
            added.emph = right_span;
        }
        pairs.push((left, right));
    }
    if mode == DiffMode::Split {
        for (left, right) in pairs {
            rows.push((RowKind::Split { left, right }, ROW_HEIGHT));
        }
    } else {
        for (left, _) in &pairs {
            if let Some(cell) = left {
                rows.push((RowKind::Line(cell.clone()), ROW_HEIGHT));
            }
        }
        for (_, right) in &pairs {
            if let Some(cell) = right {
                rows.push((RowKind::Line(cell.clone()), ROW_HEIGHT));
            }
        }
    }
    removals.clear();
    additions.clear();
}

fn parse_rows_patch(patch: &str) -> Option<FilePatch> {
    if patch.lines().any(|line| line.starts_with("diff --git ")) {
        parse_file_patch(patch)
    } else {
        let wrapped = format!("diff --git a/file b/file\n--- a/file\n+++ b/file\n{patch}");
        parse_file_patch(&wrapped)
    }
}

#[cfg(test)]
fn build_rows(patch: &str, limit: usize, mode: DiffMode) -> Vec<PatchRow> {
    build_rows_for("", patch, limit, mode)
}

fn build_rows_for(path: &str, patch: &str, limit: usize, mode: DiffMode) -> Vec<PatchRow> {
    let Some(file) = parse_rows_patch(patch) else {
        return Vec::new();
    };
    let language = diff_syntax::language_for_path(path);
    let mut rows: Vec<(RowKind, f32)> = Vec::new();
    let mut used = 0usize;
    'hunks: for (hunk_index, hunk) in file.hunks.iter().enumerate() {
        if used >= limit {
            break;
        }
        let mut old_spans: Vec<Vec<SyntaxSpan>> = vec![Vec::new(); hunk.lines.len()];
        let mut new_spans: Vec<Vec<SyntaxSpan>> = vec![Vec::new(); hunk.lines.len()];
        let mut old_state = TokenizerState::default();
        let mut new_state = TokenizerState::default();
        for (line_index, line) in hunk.lines.iter().enumerate() {
            let display = expand_tabs(line.text.strip_suffix('\r').unwrap_or(&line.text));
            match line.kind {
                HunkLineKind::Context => {
                    old_spans[line_index] =
                        diff_syntax::tokenize_line(&display, language, &mut old_state);
                    new_spans[line_index] =
                        diff_syntax::tokenize_line(&display, language, &mut new_state);
                }
                HunkLineKind::Removed => {
                    old_spans[line_index] =
                        diff_syntax::tokenize_line(&display, language, &mut old_state);
                }
                HunkLineKind::Added => {
                    new_spans[line_index] =
                        diff_syntax::tokenize_line(&display, language, &mut new_state);
                }
                _ => {}
            }
        }
        let raw = hunk.raw.strip_suffix('\n').unwrap_or(&hunk.raw).to_string();
        rows.push((
            RowKind::Hunk {
                index: hunk_index,
                text: hunk.header.clone(),
                raw,
            },
            HUNK_HEIGHT,
        ));
        used += 1;
        let (mut old_line, mut new_line) = (hunk.old_start, hunk.new_start);
        let mut removals: Vec<Cell> = Vec::new();
        let mut additions: Vec<Cell> = Vec::new();
        for (line_index, line) in hunk.lines.iter().enumerate() {
            if used >= limit {
                break;
            }
            let display = expand_tabs(line.text.strip_suffix('\r').unwrap_or(&line.text));
            match line.kind {
                HunkLineKind::Context => {
                    flush_pairs(&mut rows, &mut removals, &mut additions, mode);
                    let old_cell = Cell {
                        old: Some(old_line),
                        new: Some(new_line),
                        sign: ' ',
                        text: display.clone(),
                        kind: LineKind::Context,
                        emph: None,
                        spans: old_spans[line_index].clone(),
                        hunk: hunk_index,
                        line: line_index,
                    };
                    let new_cell = Cell {
                        spans: new_spans[line_index].clone(),
                        ..old_cell.clone()
                    };
                    match mode {
                        DiffMode::Split => {
                            let left = Cell {
                                new: None,
                                spans: old_spans[line_index].clone(),
                                ..old_cell
                            };
                            let right = Cell {
                                old: None,
                                ..new_cell
                            };
                            rows.push((
                                RowKind::Split {
                                    left: Some(left),
                                    right: Some(right),
                                },
                                ROW_HEIGHT,
                            ));
                        }
                        DiffMode::Unified => {
                            rows.push((RowKind::Line(new_cell), ROW_HEIGHT));
                        }
                    }
                    used += 1;
                    old_line += 1;
                    new_line += 1;
                }
                HunkLineKind::Added => {
                    additions.push(Cell {
                        old: None,
                        new: Some(new_line),
                        sign: '+',
                        text: display,
                        kind: LineKind::Added,
                        emph: None,
                        spans: new_spans[line_index].clone(),
                        hunk: hunk_index,
                        line: line_index,
                    });
                    new_line += 1;
                    used += 1;
                }
                HunkLineKind::Removed => {
                    removals.push(Cell {
                        old: Some(old_line),
                        new: None,
                        sign: '-',
                        text: display,
                        kind: LineKind::Removed,
                        emph: None,
                        spans: old_spans[line_index].clone(),
                        hunk: hunk_index,
                        line: line_index,
                    });
                    old_line += 1;
                    used += 1;
                }
                HunkLineKind::NoNewline | HunkLineKind::Other => {
                    flush_pairs(&mut rows, &mut removals, &mut additions, mode);
                    rows.push((
                        RowKind::Meta(
                            line.text
                                .strip_suffix('\r')
                                .unwrap_or(&line.text)
                                .to_string(),
                        ),
                        META_HEIGHT,
                    ));
                    used += 1;
                }
            }
        }
        flush_pairs(&mut rows, &mut removals, &mut additions, mode);
        if used >= limit {
            break 'hunks;
        }
    }
    let mut top = 0.0;
    rows.into_iter()
        .map(|(kind, height)| {
            let row = PatchRow { kind, top, height };
            top += height;
            row
        })
        .collect()
}

fn patch_hash(patch: &str) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    patch.hash(&mut hasher);
    hasher.finish()
}

fn build_layout(path: &str, patch: &str, limit: usize, mode: DiffMode) -> PatchLayout {
    let rows = build_rows_for(path, patch, limit, mode);
    let mut columns = 1usize;
    let mut consider = |cell: &Cell| {
        columns = columns.max(cell.text.chars().count().min(MAX_PATCH_COLUMNS));
    };
    for row in &rows {
        match &row.kind {
            RowKind::Line(cell) => consider(cell),
            RowKind::Split { left, right } => {
                if let Some(cell) = left {
                    consider(cell);
                }
                if let Some(cell) = right {
                    consider(cell);
                }
            }
            _ => {}
        }
    }
    PatchLayout { rows, columns }
}

#[derive(Default, Clone)]
struct PatchCache {
    hash: u64,
    entries: HashMap<(usize, u8), Arc<PatchLayout>>,
}

fn patch_layout(
    ctx: &egui::Context,
    key: &str,
    path: &str,
    patch: &str,
    limit: usize,
    mode: DiffMode,
) -> Arc<PatchLayout> {
    let hash = patch_hash(patch);
    let id = Id::unique(("patch-cache", key));
    let slot = (limit, mode.index());
    let mut cache = ctx
        .data(|data| data.get_temp::<PatchCache>(id))
        .unwrap_or_default();
    if cache.hash != hash {
        // Keep only the current patch per file so repeated edits do not grow
        // caches without bound.
        cache = PatchCache {
            hash,
            entries: HashMap::new(),
        };
    }
    if let Some(layout) = cache.entries.get(&slot) {
        return layout.clone();
    }
    let layout = Arc::new(build_layout(path, patch, limit, mode));
    cache.entries.insert(slot, layout.clone());
    ctx.data_mut(|data| data.insert_temp(id, cache));
    layout
}

fn parsed_patch_cached(ctx: &egui::Context, key: &str, patch: &str) -> Option<Arc<FilePatch>> {
    let hash = patch_hash(patch);
    let id = Id::unique(("native-file-patch", key));
    if let Some((stored_hash, parsed)) = ctx.data(|data| data.get_temp::<(u64, Arc<FilePatch>)>(id))
        && stored_hash == hash
    {
        return Some(parsed);
    }
    let parsed = Arc::new(parse_file_patch(patch)?);
    ctx.data_mut(|data| data.insert_temp(id, (hash, parsed.clone())));
    Some(parsed)
}

fn line_color(kind: LineKind, p: &Palette) -> Color32 {
    match kind {
        LineKind::Added => p.diff_added,
        LineKind::Removed => p.diff_removed,
        LineKind::Context => p.body,
    }
}

fn line_background(kind: LineKind, p: &Palette) -> Option<Color32> {
    match kind {
        LineKind::Added => Some(p.over(p.code_bg, p.diff_added_bg)),
        LineKind::Removed => Some(p.over(p.code_bg, p.diff_removed_bg)),
        LineKind::Context => None,
    }
}

fn emph_color(kind: LineKind, p: &Palette) -> Color32 {
    match kind {
        LineKind::Added => p.over(p.code_bg, p.diff_added_emph),
        LineKind::Removed => p.over(p.code_bg, p.diff_removed_emph),
        LineKind::Context => Color32::TRANSPARENT,
    }
}

#[allow(clippy::too_many_arguments)]
fn paint_cell(
    painter: &egui::Painter,
    p: &Palette,
    origin: f32,
    width: f32,
    row: Rect,
    cell: &Cell,
    font: &egui::FontId,
    num_font: &egui::FontId,
    char_width: f32,
    columns: usize,
    allow_select: bool,
    find_spans: &[(usize, usize, bool)],
) {
    let clip = Rect::from_min_size(Pos2::new(origin, row.top()), Vec2::new(width, row.height()));
    if let Some(background) = line_background(cell.kind, p) {
        painter.rect_filled(clip, CornerRadius::ZERO, background);
    }
    let center_y = row.center().y;
    let gutter = COMMENT_WIDTH + if allow_select { SELECT_WIDTH } else { 0.0 };
    let numbers_x = origin + gutter;
    let numbers = if columns >= 2 {
        [cell.old, cell.new]
    } else {
        [cell.old.or(cell.new), None]
    };
    for (index, number) in numbers.iter().enumerate() {
        if let Some(number) = number {
            painter.text(
                Pos2::new(numbers_x + NUM_WIDTH * (index + 1) as f32 - 8.0, center_y),
                Align2::RIGHT_CENTER,
                number.to_string(),
                num_font.clone(),
                p.fg_muted,
            );
        }
    }
    let sign_x = numbers_x + NUM_WIDTH * columns as f32;
    painter.text(
        Pos2::new(sign_x + SIGN_WIDTH * 0.5, center_y),
        Align2::CENTER_CENTER,
        cell.sign.to_string(),
        font.clone(),
        line_color(cell.kind, p),
    );
    let code_x = sign_x + SIGN_WIDTH + CODE_PAD;
    let count = cell.text.chars().count();
    if let Some((start, end)) = cell.emph
        && end > start
    {
        let start = start.min(count);
        let end = end.min(count);
        if end > start {
            let highlight = Rect::from_min_max(
                Pos2::new(code_x + start as f32 * char_width, row.top() + 3.0),
                Pos2::new(code_x + end as f32 * char_width, row.bottom() - 3.0),
            );
            painter.rect_filled(highlight, CornerRadius::same(2), emph_color(cell.kind, p));
        }
    }
    for (start, end, active) in find_spans {
        let start = (*start).min(count);
        let end = (*end).min(count);
        if end <= start {
            continue;
        }
        let highlight = Rect::from_min_max(
            Pos2::new(code_x + start as f32 * char_width, row.top() + 1.0),
            Pos2::new(code_x + end as f32 * char_width, row.bottom() - 1.0),
        );
        let color = if *active { p.primary } else { p.selection };
        painter.rect_filled(highlight, CornerRadius::same(2), color);
    }
    if cell.text.is_empty() {
        return;
    }
    let base_color = line_color(cell.kind, p);
    let mut job = LayoutJob::default();
    job.wrap.max_width = f32::INFINITY;
    let fallback = [SyntaxSpan {
        start: 0,
        end: cell.text.len(),
        kind: SyntaxKind::Plain,
    }];
    let spans = if cell.spans.is_empty() {
        &fallback[..]
    } else {
        cell.spans.as_slice()
    };
    for span in spans {
        let start = span.start.min(cell.text.len());
        let end = span.end.min(cell.text.len());
        if end <= start {
            continue;
        }
        let Some(text) = cell.text.get(start..end) else {
            continue;
        };
        let color = if span.kind == SyntaxKind::Plain {
            base_color
        } else {
            diff_syntax::syntax_color(span.kind, p)
        };
        job.append(
            text,
            0.0,
            TextFormat {
                font_id: font.clone(),
                color,
                ..Default::default()
            },
        );
    }
    let galley = painter.layout_job(job);
    painter.with_clip_rect(clip).galley(
        Pos2::new(code_x, center_y - galley.size().y * 0.5),
        galley,
        base_color,
    );
}

#[allow(clippy::too_many_arguments)]
fn patch_view(
    ui: &mut Ui,
    p: &Palette,
    diff: &mut DiffCtx,
    key: &str,
    path: &str,
    patch: &str,
    parsed: Option<&FilePatch>,
    side: Option<Side>,
    limit: usize,
    allow_select: bool,
) {
    let font = theme::font_mono(DIFF_FONT);
    let num_font = theme::font_mono(11.0);
    let char_width = (ui
        .painter()
        .layout_no_wrap("0000000000".to_string(), font.clone(), p.fg)
        .size()
        .x
        / 10.0)
        .max(1.0);
    let layout = patch_layout(ui.ctx(), key, path, patch, limit, diff.mode);
    let rows = &layout.rows;
    let find = diff.find;
    let columns = layout.columns.max(1);
    let gutter = COMMENT_WIDTH + if allow_select { SELECT_WIDTH } else { 0.0 };
    let needed = match diff.mode {
        DiffMode::Unified => {
            gutter + NUM_WIDTH * 2.0 + SIGN_WIDTH + CODE_PAD * 2.0 + columns as f32 * char_width
        }
        DiffMode::Split => {
            (gutter + NUM_WIDTH + SIGN_WIDTH + CODE_PAD * 2.0 + columns as f32 * char_width) * 2.0
                + 1.0
        }
    };
    let base_height = rows
        .last()
        .map(|row| row.top + row.height)
        .unwrap_or(ROW_HEIGHT)
        + 4.0;
    if rows.is_empty() {
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            ui.label(
                RichText::new("No preview is available for this patch.")
                    .font(theme::font(12.0))
                    .color(p.fg_muted),
            );
        });
        return;
    }
    let file_comments = diff.comments.for_file(path);
    let mut selection = side
        .filter(|_| allow_select)
        .map(|side| load_selection(ui.ctx(), diff.workspace, side, path, diff.revision))
        .unwrap_or_default();
    let mut selection_changed = false;
    ScrollArea::both()
        .id_salt((
            "patch",
            key,
            diff.mode.index(),
            if allow_select { 1u8 } else { 0u8 },
        ))
        .max_height(PATCH_MAX_HEIGHT)
        .auto_shrink([false, false])
        .show_viewport(ui, |ui, viewport| {
            let width = needed.max(ui.available_width());
            let comment_width = (viewport.width() - 56.0).clamp(220.0, 560.0);

            let mut row_comments: Vec<Vec<usize>> = vec![Vec::new(); rows.len()];
            let mut row_snippets: HashMap<u64, String> = HashMap::new();
            let mut row_editor: Vec<bool> = vec![false; rows.len()];
            let mut matched: HashSet<usize> = HashSet::new();
            for (row_index, row) in rows.iter().enumerate() {
                let mut anchors: Vec<(CommentSide, u32)> = Vec::new();
                match &row.kind {
                    RowKind::Line(cell) => anchors.extend(cell.anchors()),
                    RowKind::Split { left, right } => {
                        if let Some(cell) = left {
                            anchors.extend(cell.anchors());
                        }
                        if let Some(cell) = right {
                            anchors.extend(cell.anchors());
                        }
                    }
                    _ => {}
                }
                if anchors.is_empty() {
                    continue;
                }
                for (comment_index, comment) in file_comments.iter().enumerate() {
                    if anchors
                        .iter()
                        .any(|(s, l)| *s == comment.side && *l == comment.line)
                    {
                        if !row_comments[row_index].contains(&comment_index) {
                            row_comments[row_index].push(comment_index);
                        }
                        matched.insert(comment_index);
                        let snippet = match &row.kind {
                            RowKind::Line(cell) => Some(cell.text.clone()),
                            RowKind::Split { left, right } => {
                                let check = |cell: &Option<Cell>| -> Option<String> {
                                    cell.as_ref()
                                        .filter(|cell| {
                                            cell.anchors().iter().any(|(s, l)| {
                                                *s == comment.side && *l == comment.line
                                            })
                                        })
                                        .map(|cell| cell.text.clone())
                                };
                                check(left).or_else(|| check(right))
                            }
                            _ => None,
                        };
                        if let Some(snippet) = snippet {
                            row_snippets.insert(comment.id, snippet);
                        }
                    }
                }
                if diff.draft.open
                    && diff.draft.file == path
                    && anchors
                        .iter()
                        .any(|(s, l)| *s == diff.draft.side && *l == diff.draft.line)
                {
                    row_editor[row_index] = true;
                }
            }
            let bottom_comments: Vec<usize> = (0..file_comments.len())
                .filter(|index| !matched.contains(index))
                .collect();
            let bottom_editor = diff.draft.open
                && diff.draft.file == path
                && !row_editor.iter().any(|value| *value);

            let mut slot_heights: Vec<f32> = vec![0.0; rows.len()];
            for (row_index, height) in slot_heights.iter_mut().enumerate() {
                let mut value = 0.0;
                if !row_comments[row_index].is_empty() || row_editor[row_index] {
                    for &comment_index in &row_comments[row_index] {
                        value += comment_card_height(
                            ui,
                            p,
                            &file_comments[comment_index],
                            comment_width,
                        ) + COMMENT_GAP;
                    }
                    if row_editor[row_index] {
                        value += EDITOR_HEIGHT + COMMENT_GAP;
                    }
                }
                *height = value;
            }
            let mut bottom_height = 0.0;
            if !bottom_comments.is_empty() || bottom_editor {
                bottom_height = 24.0;
                for &comment_index in &bottom_comments {
                    bottom_height +=
                        comment_card_height(ui, p, &file_comments[comment_index], comment_width)
                            + COMMENT_GAP;
                }
                if bottom_editor {
                    bottom_height += EDITOR_HEIGHT + COMMENT_GAP;
                }
            }
            let total_extra: f32 = slot_heights.iter().sum();
            let content_height = base_height + total_extra + bottom_height;
            let (rect, _) =
                ui.allocate_exact_size(Vec2::new(width, content_height), Sense::hover());
            if let Some(target) = find.scroll_match.filter(|found| found.path == path)
                && let Some(row) = rows.iter().find(|row| match &row.kind {
                    RowKind::Line(cell) => cell.hunk == target.hunk && cell.line == target.line,
                    RowKind::Split { left, right } => [left.as_ref(), right.as_ref()]
                        .into_iter()
                        .flatten()
                        .any(|cell| cell.hunk == target.hunk && cell.line == target.line),
                    _ => false,
                })
            {
                let target_rect = Rect::from_min_size(
                    Pos2::new(rect.left(), rect.top() + row.top),
                    Vec2::new(rect.width().max(40.0), row.height),
                );
                ui.scroll_to_rect(
                    target_rect.expand2(Vec2::new(0.0, 80.0)),
                    Some(Align::Center),
                );
            }
            if let Some(jump) = diff.jump.filter(|jump| jump.path == path) {
                let row = match jump.hunk_index {
                    Some(hunk) => rows
                        .iter()
                        .find(|row| match &row.kind {
                            RowKind::Hunk { index, .. } => *index == hunk,
                            RowKind::Line(cell) => cell.hunk == hunk,
                            RowKind::Split { left, right } => [left.as_ref(), right.as_ref()]
                                .into_iter()
                                .flatten()
                                .any(|cell| cell.hunk == hunk),
                            RowKind::Meta(_) => false,
                        })
                        .or_else(|| {
                            rows.iter()
                                .find(|row| matches!(row.kind, RowKind::Hunk { .. }))
                        }),
                    None => rows.first(),
                };
                if let Some(row) = row {
                    let target_rect = Rect::from_min_size(
                        Pos2::new(rect.left(), rect.top() + row.top),
                        Vec2::new(rect.width().max(40.0), row.height),
                    );
                    ui.scroll_to_rect(
                        target_rect.expand2(Vec2::new(0.0, 120.0)),
                        Some(Align::Center),
                    );
                }
            }
            let painter = ui.painter().clone();
            painter.rect_filled(rect, CornerRadius::ZERO, p.code_bg);

            let mut offset = 0.0f32;
            for (row_index, row) in rows.iter().enumerate() {
                let top = rect.top() + row.top + offset;
                let slot_extra = slot_heights[row_index];
                if top + row.height < viewport.min.y {
                    offset += slot_extra;
                    continue;
                }
                if top > viewport.max.y {
                    break;
                }
                let row_rect =
                    Rect::from_min_size(Pos2::new(rect.left(), top), Vec2::new(width, row.height));
                match &row.kind {
                    RowKind::Meta(text) => {
                        painter.text(
                            Pos2::new(rect.left() + gutter + 8.0, row_rect.center().y),
                            Align2::LEFT_CENTER,
                            text,
                            theme::font_mono(11.0),
                            p.fg_faint,
                        );
                    }
                    RowKind::Hunk { index, text, raw } => {
                        painter.rect_filled(row_rect, CornerRadius::ZERO, p.card);
                        painter.hline(
                            row_rect.x_range(),
                            row_rect.top() + theme::HAIRLINE * 0.5,
                            Stroke::new(theme::HAIRLINE, p.border),
                        );
                        painter.hline(
                            row_rect.x_range(),
                            row_rect.bottom() - theme::HAIRLINE * 0.5,
                            Stroke::new(theme::HAIRLINE, p.border),
                        );
                        let show_stage = allow_select
                            && side.is_some()
                            && parsed.is_some_and(|file| file.line_stageable());
                        let reverse = side.is_some_and(Side::reverse);
                        let attach_label = "Attach hunk";
                        let attach_galley = painter.layout_no_wrap(
                            attach_label.to_string(),
                            theme::font(11.5),
                            p.primary_text,
                        );
                        let stage_label = if reverse {
                            "Unstage hunk"
                        } else {
                            "Stage hunk"
                        };
                        let stage_galley = painter.layout_no_wrap(
                            stage_label.to_string(),
                            theme::font(11.5),
                            p.primary_text,
                        );
                        let attach_right = rect.right() - 12.0;
                        let attach_left = attach_right - attach_galley.size().x;
                        let stage_left = attach_left - 16.0 - stage_galley.size().x;
                        let action_left = if show_stage { stage_left } else { attach_left };
                        let text_right = action_left - 12.0;
                        painter
                            .with_clip_rect(Rect::from_min_max(
                                row_rect.min,
                                Pos2::new(text_right.max(row_rect.left() + 10.0), row_rect.max.y),
                            ))
                            .text(
                                Pos2::new(rect.left() + gutter + 8.0, row_rect.center().y),
                                Align2::LEFT_CENTER,
                                text,
                                theme::font_mono(11.5),
                                p.fg_muted,
                            );
                        // Attach button
                        let attach_rect = Rect::from_min_max(
                            Pos2::new(attach_left, row_rect.top()),
                            Pos2::new(attach_right, row_rect.bottom()),
                        );
                        let attach = ui.interact(
                            attach_rect,
                            Id::unique(("attach", key, index)),
                            Sense::click(),
                        );
                        let attach_color = if attach.hovered() {
                            p.fg
                        } else {
                            p.primary_text
                        };
                        painter.galley(
                            Pos2::new(
                                attach_rect.left(),
                                row_rect.center().y - attach_galley.size().y * 0.5,
                            ),
                            attach_galley,
                            attach_color,
                        );
                        let attach = attach.on_hover_text("Attach this hunk to the chat draft");
                        if attach.clicked() {
                            let body = escape_attach_body(raw);
                            diff.pending
                                .compose
                                .push(format!("{path}\n```diff\n{body}\n```"));
                        }
                        if show_stage {
                            let stage_rect = Rect::from_min_max(
                                Pos2::new(stage_left, row_rect.top()),
                                Pos2::new(stage_left + stage_galley.size().x, row_rect.bottom()),
                            );
                            let stage_enabled = !diff.applying;
                            let stage = ui.interact(
                                stage_rect,
                                Id::unique(("stage-hunk", key, index)),
                                Sense::click(),
                            );
                            if stage.hovered() && stage_enabled {
                                painter.rect_filled(
                                    stage_rect,
                                    CornerRadius::same(theme::radius::XS),
                                    p.hover,
                                );
                            }
                            let stage_color = if !stage_enabled {
                                p.disabled
                            } else if stage.hovered() {
                                p.fg
                            } else {
                                p.primary_text
                            };
                            painter.galley(
                                Pos2::new(
                                    stage_rect.left(),
                                    row_rect.center().y - stage_galley.size().y * 0.5,
                                ),
                                stage_galley,
                                stage_color,
                            );
                            let tip = if !stage_enabled {
                                "Applying a Git change…"
                            } else if reverse {
                                "Unstage this hunk"
                            } else {
                                "Stage this hunk"
                            };
                            let stage = stage.on_hover_text(tip);
                            if stage.clicked()
                                && stage_enabled
                                && let (Some(file), Some(disabled_side)) = (parsed, side)
                                && let Some(synthesized) =
                                    select_hunk_patch(file, *index, disabled_side.reverse())
                            {
                                diff.pending.apply = Some(PendingApply::Hunk {
                                    file: path.to_string(),
                                    patch: synthesized,
                                    reverse: disabled_side.reverse(),
                                });
                            }
                        }
                    }
                    RowKind::Line(cell) => {
                        let selected =
                            allow_select && selection.selected.contains(&(cell.hunk, cell.line));
                        let find_spans = find.spans(path, cell.hunk, cell.line);
                        paint_cell(
                            &painter,
                            p,
                            rect.left(),
                            width,
                            row_rect,
                            cell,
                            &font,
                            &num_font,
                            char_width,
                            2,
                            allow_select,
                            &find_spans,
                        );
                        let hit = cell_gutters(
                            ui,
                            p,
                            row_rect,
                            rect.left(),
                            allow_select,
                            cell,
                            key,
                            allow_select && !diff.applying,
                            selected,
                            !row_comments[row_index].is_empty(),
                            0,
                        );
                        handle_cell_hit(
                            &mut selection,
                            &mut selection_changed,
                            diff,
                            path,
                            cell,
                            hit,
                            allow_select && !diff.applying,
                        );
                    }
                    RowKind::Split { left, right } => {
                        let half = ((width - 1.0) * 0.5).max(80.0);
                        if let Some(cell) = left {
                            let selected = allow_select
                                && selection.selected.contains(&(cell.hunk, cell.line));
                            let find_spans = find.spans(path, cell.hunk, cell.line);
                            paint_cell(
                                &painter,
                                p,
                                rect.left(),
                                half,
                                row_rect,
                                cell,
                                &font,
                                &num_font,
                                char_width,
                                1,
                                allow_select,
                                &find_spans,
                            );
                            let hit = cell_gutters(
                                ui,
                                p,
                                row_rect,
                                rect.left(),
                                allow_select,
                                cell,
                                key,
                                allow_select && !diff.applying,
                                selected,
                                !row_comments[row_index].is_empty(),
                                0,
                            );
                            handle_cell_hit(
                                &mut selection,
                                &mut selection_changed,
                                diff,
                                path,
                                cell,
                                hit,
                                allow_select && !diff.applying,
                            );
                        }
                        if let Some(cell) = right {
                            let right_origin = rect.left() + half + 1.0;
                            let selected = allow_select
                                && selection.selected.contains(&(cell.hunk, cell.line));
                            let find_spans = find.spans(path, cell.hunk, cell.line);
                            paint_cell(
                                &painter,
                                p,
                                right_origin,
                                half,
                                row_rect,
                                cell,
                                &font,
                                &num_font,
                                char_width,
                                1,
                                allow_select,
                                &find_spans,
                            );
                            let hit = cell_gutters(
                                ui,
                                p,
                                row_rect,
                                right_origin,
                                allow_select,
                                cell,
                                key,
                                allow_select && !diff.applying,
                                selected,
                                !row_comments[row_index].is_empty(),
                                1,
                            );
                            handle_cell_hit(
                                &mut selection,
                                &mut selection_changed,
                                diff,
                                path,
                                cell,
                                hit,
                                allow_select && !diff.applying,
                            );
                        }
                        painter.vline(
                            rect.left() + half,
                            row_rect.y_range(),
                            Stroke::new(theme::HAIRLINE, p.border),
                        );
                    }
                }
                if slot_extra > 0.0 && row_rect.bottom() >= viewport.min.y && top <= viewport.max.y
                {
                    let slot_rect = Rect::from_min_size(
                        Pos2::new(rect.left() + 24.0, top + row.height),
                        Vec2::new(comment_width + 8.0, slot_extra),
                    );
                    render_comment_block(
                        ui,
                        p,
                        slot_rect,
                        comment_width,
                        diff,
                        path,
                        &file_comments,
                        &row_comments[row_index],
                        row_editor[row_index],
                        &row_snippets,
                        false,
                    );
                }
                offset += slot_extra;
            }
            if bottom_height > 0.0 {
                let bottom_top = rect.top() + base_height + total_extra;
                if bottom_top <= viewport.max.y {
                    let bottom_rect = Rect::from_min_size(
                        Pos2::new(rect.left() + 24.0, bottom_top),
                        Vec2::new(comment_width + 8.0, bottom_height),
                    );
                    let mut child = ui.new_child(
                        UiBuilder::new()
                            .max_rect(bottom_rect)
                            .layout(Layout::top_down(Align::Min)),
                    );
                    child.set_width(comment_width);
                    child.spacing_mut().item_spacing = Vec2::new(0.0, COMMENT_GAP);
                    if !bottom_comments.is_empty() {
                        child.label(
                            RichText::new("Outdated comments on this file")
                                .font(theme::font_medium(11.5))
                                .color(p.fg_muted),
                        );
                    }
                    let mut attach: Vec<String> = Vec::new();
                    let mut edit: Option<DiffComment> = None;
                    let mut delete: Vec<u64> = Vec::new();
                    for &comment_index in &bottom_comments {
                        let Some(comment) = file_comments.get(comment_index) else {
                            continue;
                        };
                        let action = comment_card(&mut child, p, comment, comment_width, true);
                        match action {
                            CommentAction::None => {}
                            CommentAction::Attach => attach.push(format_comment(comment)),
                            CommentAction::Edit => edit = Some(comment.clone()),
                            CommentAction::Delete => delete.push(comment.id),
                        }
                    }
                    if bottom_editor {
                        comment_editor(&mut child, p, diff, path, comment_width);
                    }
                    for text in attach {
                        diff.pending.compose.push(text);
                    }
                    for id in delete {
                        diff.comments.remove(id);
                        if diff.draft.editing_id == Some(id) {
                            diff.draft.close();
                        }
                    }
                    if let Some(comment) = edit {
                        diff.draft.open_existing(&comment);
                    }
                }
            }
        });
    if selection_changed && let Some(side) = side {
        save_selection(ui.ctx(), diff.workspace, side, path, &selection);
    }
}

fn escape_attach_body(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut run = 0usize;
    for ch in raw.chars() {
        if ch == '`' {
            run += 1;
            out.push(ch);
            if run % 2 == 0 {
                out.push('\u{200b}');
            }
        } else {
            run = 0;
            out.push(ch);
        }
    }
    out
}

fn patch_total(ctx: &egui::Context, key: &str, patch: &str) -> usize {
    let id = Id::unique(("patch-total", key, patch_hash(patch)));
    if let Some(total) = ctx.memory(|m| m.data.get_temp::<usize>(id)) {
        return total;
    }
    let total = patch.split('\n').count();
    ctx.memory_mut(|m| m.data.insert_temp(id, total));
    total
}

fn status_mark(status: &str, p: &Palette) -> (&'static str, Color32) {
    match status.to_ascii_lowercase().as_str() {
        "added" | "untracked" => ("A", p.green),
        "deleted" | "removed" => ("D", p.red),
        "renamed" => ("R", p.blue),
        "copied" => ("C", p.blue),
        "conflicted" | "conflict" => ("!", p.coral),
        "mode" => ("M", p.coral),
        "modified" | "changed" => ("M", p.diff_modified),
        _ => ("M", p.diff_modified),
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

fn file_name(path: &str) -> String {
    path.rsplit_once('/')
        .map(|(_, name)| name.to_string())
        .unwrap_or_else(|| path.to_string())
}

fn last_turn_paths(chat: &rchamber_app::Chat) -> Vec<String> {
    let mut paths = Vec::new();
    for message in chat.messages.iter().rev() {
        match message {
            Message::User(_) => break,
            Message::Assistant(assistant) => {
                for part in &assistant.content {
                    let Part::Tool(tool) = part else {
                        continue;
                    };
                    let Some(input) = tool.state.input() else {
                        continue;
                    };
                    for key in ["filePath", "path", "file"] {
                        let Some(value) = input.get(key).and_then(|value| value.as_str()) else {
                            continue;
                        };
                        if !paths.iter().any(|path| path == value) {
                            paths.push(value.to_string());
                        }
                    }
                }
            }
            _ => {}
        }
    }
    paths
}

fn path_is_staged(staged: &HashSet<String>, path: &str) -> bool {
    staged.contains(path)
        || staged
            .iter()
            .any(|candidate| path_matches(candidate, path) || path_matches(path, candidate))
}

fn path_matches(candidate: &str, file: &str) -> bool {
    !candidate.is_empty()
        && (candidate == file
            || candidate.trim_start_matches("./") == file
            || file.ends_with(candidate)
            || candidate.ends_with(file))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn patch() -> &'static str {
        "@@ -1,1 +1,1 @@ impl Palette {\n-    let a = 1;\n+    let a = 2;\n     tail();\n"
    }

    fn full_patch() -> &'static str {
        "diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1,3 +1,3 @@\n fn main() {\n-    let a = 1;\n+    let a = 2;\n }\n"
    }

    #[test]
    fn hunk_headers_expose_both_line_starts() {
        assert_eq!(hunk_starts("@@ -118,6 +118,14 @@"), (118, 118));
        assert_eq!(hunk_starts("@@ -4 +9 @@"), (4, 9));
        assert_eq!(hunk_starts("@@ malformed @@"), (1, 1));
    }

    #[test]
    fn unified_rows_keep_one_number_column_per_side() {
        let rows = build_rows(patch(), 100, DiffMode::Unified);
        assert_eq!(rows.len(), 4);
        match &rows[1].kind {
            RowKind::Line(cell) => {
                assert_eq!(cell.old, Some(1));
                assert_eq!(cell.new, None);
                assert_eq!(cell.sign, '-');
            }
            _ => panic!("expected a removed line"),
        }
        match &rows[2].kind {
            RowKind::Line(cell) => {
                assert_eq!(cell.old, None);
                assert_eq!(cell.new, Some(1));
                assert_eq!(cell.sign, '+');
            }
            _ => panic!("expected an added line"),
        }
        match &rows[3].kind {
            RowKind::Line(cell) => {
                assert_eq!(cell.old, Some(2));
                assert_eq!(cell.new, Some(2));
                assert_eq!(cell.sign, ' ');
            }
            _ => panic!("expected a context line"),
        }
    }

    #[test]
    fn split_rows_pair_changes_side_by_side() {
        let rows = build_rows(patch(), 100, DiffMode::Split);
        assert_eq!(rows.len(), 3);
        match &rows[1].kind {
            RowKind::Split { left, right } => {
                let left = left.as_ref().unwrap();
                let right = right.as_ref().unwrap();
                assert_eq!(left.old, Some(1));
                assert_eq!(right.new, Some(1));
                assert!(left.emph.is_some() && right.emph.is_some());
            }
            _ => panic!("expected a split change row"),
        }
        match &rows[2].kind {
            RowKind::Split { left, right } => {
                assert_eq!(left.as_ref().unwrap().old, Some(2));
                assert_eq!(right.as_ref().unwrap().new, Some(2));
                assert_eq!(left.as_ref().unwrap().new, None);
                assert_eq!(right.as_ref().unwrap().old, None);
            }
            _ => panic!("expected a split context row"),
        }
    }

    #[test]
    fn intraline_marks_only_the_changed_token() {
        let (removed, added) = intraline("let a = 1;", "let a = 2;");
        let removed_chars: Vec<char> = "let a = 1;".chars().collect();
        let added_chars: Vec<char> = "let a = 2;".chars().collect();
        let (start, end) = removed.expect("removed span");
        assert_eq!(removed_chars[start..end].iter().collect::<String>(), "1");
        let (start, end) = added.expect("added span");
        assert_eq!(added_chars[start..end].iter().collect::<String>(), "2");
    }

    #[test]
    fn rows_carry_syntax_spans_cached_with_the_layout() {
        let rows = build_rows_for("src/lib.rs", full_patch(), 100, DiffMode::Unified);
        assert_eq!(rows.len(), 5);
        match &rows[1].kind {
            RowKind::Line(cell) => {
                assert!(cell.spans.iter().any(|span| {
                    span.kind == SyntaxKind::Keyword && &cell.text[span.start..span.end] == "fn"
                }));
                assert_eq!(cell.hunk, 0);
                assert_eq!(cell.line, 0);
            }
            _ => panic!("expected context line"),
        }
        match &rows[2].kind {
            RowKind::Line(cell) => {
                assert!(cell.spans.iter().any(|span| {
                    span.kind == SyntaxKind::Number && &cell.text[span.start..span.end] == "1"
                }));
                assert_eq!(cell.line, 1);
            }
            _ => panic!("expected removed line"),
        }
        let ctx = egui::Context::default();
        let first = patch_layout(
            &ctx,
            "key",
            "src/lib.rs",
            full_patch(),
            100,
            DiffMode::Unified,
        );
        let second = patch_layout(
            &ctx,
            "key",
            "src/lib.rs",
            full_patch(),
            100,
            DiffMode::Unified,
        );
        assert!(Arc::ptr_eq(&first, &second));
    }

    #[test]
    fn row_numbers_advance_per_side_and_meta_lines_keep_markers() {
        let patch = "diff --git a/f.txt b/f.txt\n--- a/f.txt\n+++ b/f.txt\n@@ -1,2 +1,2 @@\n keep\n-old\n\\ No newline at end of file\n+new\n";
        let rows = build_rows_for("f.txt", patch, 100, DiffMode::Unified);
        let kinds: Vec<&str> = rows
            .iter()
            .map(|row| match &row.kind {
                RowKind::Hunk { .. } => "hunk",
                RowKind::Meta(_) => "meta",
                RowKind::Line(cell) => match cell.kind {
                    LineKind::Context => "ctx",
                    LineKind::Added => "add",
                    LineKind::Removed => "del",
                },
                RowKind::Split { .. } => "split",
            })
            .collect();
        assert_eq!(kinds, vec!["hunk", "ctx", "del", "meta", "add"]);
        match &rows[3].kind {
            RowKind::Meta(text) => assert!(text.contains("No newline at end of file")),
            _ => panic!("expected meta row"),
        }
    }

    #[test]
    fn comment_anchors_follow_cell_side() {
        let patch = full_patch();
        let rows = build_rows_for("src/lib.rs", patch, 100, DiffMode::Unified);
        let anchors: Vec<Vec<(CommentSide, u32)>> = rows
            .iter()
            .filter_map(|row| match &row.kind {
                RowKind::Line(cell) => Some(cell.anchors()),
                _ => None,
            })
            .collect();
        // Context row 1 has old 1/new 1; removed old 2; added new 2; context old 3/new 3.
        assert!(anchors[0].contains(&(CommentSide::Old, 1)));
        assert!(anchors[0].contains(&(CommentSide::New, 1)));
        assert!(anchors[1].contains(&(CommentSide::Old, 2)));
        assert!(anchors[2].contains(&(CommentSide::New, 2)));
        let split = build_rows_for("src/lib.rs", patch, 100, DiffMode::Split);
        match &split[1].kind {
            RowKind::Split { left, right } => {
                assert_eq!(
                    comment_anchor(left.as_ref().unwrap()),
                    Some((CommentSide::Old, 1))
                );
                assert_eq!(
                    comment_anchor(right.as_ref().unwrap()),
                    Some((CommentSide::New, 1))
                );
            }
            _ => panic!("expected split context row"),
        }
    }

    #[test]
    fn attach_body_cannot_close_the_diff_fence() {
        for raw in ["+```", "+````", "+`````", "+``````rust", "+x ``` y ``` z"] {
            let escaped = escape_attach_body(raw);
            assert!(!escaped.contains("```"), "escaped: {escaped:?}");
            assert_eq!(escaped.replace('\u{200b}', ""), raw);
        }
        assert_eq!(escape_attach_body("+`let x = 1;`"), "+`let x = 1;`");
        assert_eq!(escape_attach_body("+``pair``"), "+``\u{200b}pair``\u{200b}");
    }

    #[test]
    fn retry_is_ignored_while_an_apply_is_in_flight() {
        let mut pending = Pending::default();
        queue_retry(false, true, &mut pending);
        assert!(!pending.refresh_git);
        queue_retry(true, false, &mut pending);
        assert!(!pending.refresh_git);
        queue_retry(true, true, &mut pending);
        assert!(pending.refresh_git);
    }

    #[test]
    fn diff_workbench_renders_at_panel_and_wide_widths() {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let p = Palette::dark();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(900.0, 700.0))),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            for width in [320.0f32, 720.0] {
                for mode in [DiffMode::Unified, DiffMode::Split] {
                    let key = format!("render-{width}-{}", mode.index());
                    ui.allocate_ui_with_layout(
                        Vec2::new(width, 420.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_width(width);
                            render_patch_for_test(ui, &p, &key, "src/lib.rs", patch(), 100, mode);
                        },
                    );
                }
            }
        });
        output.textures_delta.clear();
    }

    fn render_patch_for_test(
        ui: &mut Ui,
        p: &Palette,
        key: &str,
        path: &str,
        patch: &str,
        limit: usize,
        mode: DiffMode,
    ) {
        let mut comments = CommentStore::default();
        let mut draft = CommentDraft::default();
        let mut pending = Pending::default();
        let staged = HashSet::new();
        let blobs = HashMap::new();
        let empty_report = FindReport::default();
        let find_view = FindView {
            report: &empty_report,
            active: None,
            active_match: None,
            scroll_match: None,
        };
        let mut reviewed =
            ReviewedState::load(&rchamber_app::WorkspaceStore::default(), String::new());
        let mut diff = DiffCtx {
            session: Some("test"),
            scope: Scope::Changed,
            mode,
            workspace: "/repo",
            revision: 1,
            applying: false,
            native_ready: false,
            staged_paths: &staged,
            blobs: &blobs,
            pending: &mut pending,
            comments: &mut comments,
            draft: &mut draft,
            now_ms: 0.0,
            branch_base: None,
            branch_label: None,
            find: &find_view,
            reviewed: &mut reviewed,
            jump: None,
        };
        patch_view(ui, p, &mut diff, key, path, patch, None, None, limit, false);
    }

    #[test]
    fn walkthrough_scope_and_language_helpers_cover_every_scope() {
        use rchamber_app::walkthrough::WalkthroughSource;

        assert_eq!(walkthrough_language(""), "en");
        assert_eq!(walkthrough_language("en-US"), "en");
        assert_eq!(walkthrough_language("ro_RO"), "ro");

        let files = vec!["src/a.rs".to_string()];
        assert_eq!(
            walkthrough_source_for(Scope::Changed, true, None, None, Some("ses"), &files),
            Some(WalkthroughSource::WorkingTree)
        );
        assert_eq!(
            walkthrough_source_for(Scope::Changed, false, None, None, Some("ses"), &files),
            Some(WalkthroughSource::Session {
                session_id: "ses".into(),
                paths: Vec::new(),
            })
        );
        assert_eq!(
            walkthrough_source_for(Scope::Turn, false, None, None, Some("ses"), &files),
            Some(WalkthroughSource::Session {
                session_id: "ses".into(),
                paths: files.clone(),
            })
        );
        assert_eq!(
            walkthrough_source_for(
                Scope::Branch,
                false,
                Some("main"),
                Some("origin/main"),
                None,
                &files
            ),
            Some(WalkthroughSource::Branch {
                base: "main".into()
            })
        );
        assert_eq!(
            walkthrough_source_for(Scope::Branch, false, None, None, None, &files),
            None
        );
        assert_eq!(
            walkthrough_source_for(Scope::Turn, false, None, None, None, &files),
            None
        );
    }

    #[test]
    fn empty_changes_keep_the_surface_visible_in_right_and_bottom_zones() {
        for (width, height) in [(420.0, 760.0), (480.0, 210.0), (480.0, 160.0)] {
            let ctx = egui::Context::default();
            crate::theme::install_fonts(&ctx);
            let p = Palette::dark();
            let screen = Rect::from_min_size(Pos2::ZERO, Vec2::new(width, height));
            let input = egui::RawInput {
                screen_rect: Some(screen),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                egui::Frame::new().fill(p.bg).show(ui, |ui| {
                    ui.set_min_size(Vec2::new(width, height));
                    surfaces::panel_header(
                        ui,
                        &p,
                        &[surfaces::PanelTab::new("Changes", Icon::Diff).active(true)],
                        |_| {},
                        |ui| {
                            let _ = surfaces::close_button(ui, &p);
                            let _ = surfaces::expand_button(ui, &p, false);
                        },
                    );
                    let _ = workbench_toolbar(
                        ui,
                        &p,
                        &ToolbarInputs {
                            scope: Scope::Changed,
                            native: false,
                            files: 0,
                            turn: 0,
                            branch_files: 0,
                            branch_label: None,
                            additions: 0,
                            deletions: 0,
                            mode: DiffMode::Unified,
                            can_stage: false,
                            can_unstage: false,
                            can_discard: false,
                            applying: false,
                            comments: 0,
                        },
                    );
                    ScrollArea::vertical()
                        .id_salt("changes-empty-test-scroll")
                        .auto_shrink([false, false])
                        .show(ui, |ui| empty_state(ui, &p, Scope::Changed));
                });
            });
            output.textures_delta.clear();

            let mut shapes = Vec::new();
            for clipped in &output.shapes {
                flatten(&clipped.shape, &mut shapes);
            }
            let panel = shapes
                .iter()
                .find_map(|shape| match shape {
                    egui::Shape::Rect(rect) if rect.fill == p.bg => Some(rect.rect),
                    _ => None,
                })
                .expect("panel background");
            assert!(panel.width() >= width - 1.0);
            assert!(panel.height() >= height - 1.0);
            assert!(
                !shapes.iter().any(|shape| matches!(
                    shape,
                    egui::Shape::Rect(rect) if rect.fill == p.bg_soft
                )),
                "toolbar should not paint a dark band over the panel background"
            );

            let title = shapes
                .iter()
                .find_map(|shape| match shape {
                    egui::Shape::Text(text) if text.galley.job.text == "No changes yet" => {
                        Some(text)
                    }
                    _ => None,
                })
                .expect("empty state title");
            let title_bottom = title.pos.y + title.galley.size().y;
            assert!(
                title.pos.y > panel.top() + TOOLBAR_HEIGHT,
                "title below toolbar"
            );
            assert!(
                title_bottom <= panel.bottom() + 0.5,
                "title clipped in {width}x{height}: bottom {title_bottom} > {}",
                panel.bottom()
            );
            if height >= 210.0 {
                let hint = shapes
                    .iter()
                    .find_map(|shape| match shape {
                        egui::Shape::Text(text)
                            if text.galley.job.text
                                == "Edits made by the agent will show up here." =>
                        {
                            Some(text)
                        }
                        _ => None,
                    })
                    .expect("empty state hint");
                let hint_bottom = hint.pos.y + hint.galley.size().y;
                assert!(
                    hint_bottom <= panel.bottom() + 0.5,
                    "hint clipped in {width}x{height}: bottom {hint_bottom} > {}",
                    panel.bottom()
                );
            }
        }
    }

    #[test]
    fn comment_editor_and_card_render_in_a_panel_width() {
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let p = Palette::dark();
        let input = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(360.0, 600.0))),
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            let mut comments = CommentStore::default();
            comments.add(
                "src/lib.rs",
                CommentSide::New,
                2,
                "let a = 2;",
                "Rename this variable so the intent is clearer.",
                0.0,
            );
            let file_comments = comments.for_file("src/lib.rs");
            let mut draft = CommentDraft::default();
            draft.open_new("src/lib.rs", CommentSide::Old, 2, "let a = 1;");
            let mut pending = Pending::default();
            let staged = HashSet::new();
            let blobs = HashMap::new();
            let empty_report = FindReport::default();
            let find_view = FindView {
                report: &empty_report,
                active: None,
                active_match: None,
                scroll_match: None,
            };
            let mut reviewed =
                ReviewedState::load(&rchamber_app::WorkspaceStore::default(), String::new());
            let mut diff = DiffCtx {
                session: Some("test"),
                scope: Scope::Changed,
                mode: DiffMode::Unified,
                workspace: "/repo",
                revision: 1,
                applying: false,
                native_ready: false,
                staged_paths: &staged,
                blobs: &blobs,
                pending: &mut pending,
                comments: &mut comments,
                draft: &mut draft,
                now_ms: 0.0,
                branch_base: None,
                branch_label: None,
                find: &find_view,
                reviewed: &mut reviewed,
                jump: None,
            };
            let rect = Rect::from_min_size(Pos2::ZERO, Vec2::new(360.0, 500.0));
            render_comment_block(
                ui,
                &p,
                rect,
                300.0,
                &mut diff,
                "src/lib.rs",
                &file_comments,
                &[0],
                true,
                &HashMap::new(),
                false,
            );
        });
        output.textures_delta.clear();
    }

    fn native_entry(
        path: &str,
        patch: &str,
        binary: bool,
        additions: u32,
        deletions: u32,
    ) -> NativeFileDiff {
        NativeFileDiff {
            file: path.into(),
            old_path: None,
            patch: patch.into(),
            additions,
            deletions,
            status: "modified".into(),
            binary,
            new_file: false,
            deleted_file: false,
            renamed: false,
            copied: false,
            mode_change: false,
            submodule: false,
            submodule_pointer: None,
            line_stageable: !binary,
        }
    }

    fn test_png(width: u32, height: u32, rgba: [u8; 4]) -> Vec<u8> {
        let image = image::RgbaImage::from_pixel(width, height, image::Rgba(rgba));
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgba8(image)
            .write_to(std::io::Cursor::new(&mut bytes), image::ImageFormat::Png)
            .expect("encode png");
        bytes
    }

    #[test]
    fn file_blocks_render_native_text_image_binary_and_notebook_diffs() {
        use rchamber_app::GitBlob;

        let p = Palette::dark();
        let text = native_entry("src/lib.rs", full_patch(), false, 1, 1);
        let image = native_entry(
            "logo.png",
            "diff --git a/logo.png b/logo.png\nindex 1111111..2222222 100644\nBinary files a/logo.png and b/logo.png differ\n",
            true,
            0,
            0,
        );
        let binary = native_entry(
            "data.bin",
            "diff --git a/data.bin b/data.bin\nindex 1111111..2222222 100644\nBinary files a/data.bin and b/data.bin differ\n",
            true,
            0,
            0,
        );
        let notebook = native_entry(
            "analysis.ipynb",
            "diff --git a/analysis.ipynb b/analysis.ipynb\n--- a/analysis.ipynb\n+++ b/analysis.ipynb\n@@ -1 +1 @@\n-old\n+new\n",
            false,
            1,
            1,
        );
        let mut blobs = HashMap::new();
        blobs.insert(
            ":logo.png".to_string(),
            GitBlob::Ready(test_png(2, 2, [255, 0, 0, 255])),
        );
        blobs.insert(
            "WORKTREE:logo.png".to_string(),
            GitBlob::Ready(test_png(4, 2, [0, 255, 0, 255])),
        );
        blobs.insert(
            ":data.bin".to_string(),
            GitBlob::Ready(vec![0, 1, 2, 3, 0xff]),
        );
        blobs.insert(
            "WORKTREE:data.bin".to_string(),
            GitBlob::Ready(vec![0, 9, 8, 7, 6, 5]),
        );
        let old_notebook = r#"{"cells":[{"cell_type":"markdown","source":"Intro"},{"cell_type":"code","source":"x = 1","outputs":[]}]}"#;
        let new_notebook = r#"{"cells":[{"cell_type":"markdown","source":"Intro"},{"cell_type":"code","source":"x = 2","outputs":[{"text":"2"}]}]}"#;
        blobs.insert(
            ":analysis.ipynb".to_string(),
            GitBlob::Ready(old_notebook.as_bytes().to_vec()),
        );
        blobs.insert(
            "WORKTREE:analysis.ipynb".to_string(),
            GitBlob::Ready(new_notebook.as_bytes().to_vec()),
        );

        for width in [360.0f32, 720.0] {
            let ctx = egui::Context::default();
            crate::theme::install_fonts(&ctx);
            let input = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 1400.0))),
                ..Default::default()
            };
            let mut output = ctx.run_ui(input, |ui| {
                ui.set_width(width);
                let mut comments = CommentStore::default();
                comments.add(
                    "src/lib.rs",
                    CommentSide::Old,
                    2,
                    "    let a = 1;",
                    "This line is replaced below.",
                    0.0,
                );
                let mut draft = CommentDraft::default();
                let mut pending = Pending::default();
                let staged = HashSet::new();
                let entries = [
                    ("src/lib.rs", &text),
                    ("logo.png", &image),
                    ("data.bin", &binary),
                    ("analysis.ipynb", &notebook),
                ];
                let empty_report = FindReport::default();
                let find_view = FindView {
                    report: &empty_report,
                    active: None,
                    active_match: None,
                    scroll_match: None,
                };
                for (_, diff) in entries {
                    let entry = Entry::Native {
                        side: Side::Unstaged,
                        diff,
                    };
                    let mut reviewed = ReviewedState::load(
                        &rchamber_app::WorkspaceStore::default(),
                        String::new(),
                    );
                    let mut diff_ctx = DiffCtx {
                        session: Some("test"),
                        scope: Scope::Changed,
                        mode: DiffMode::Unified,
                        workspace: "/repo",
                        revision: 1,
                        applying: false,
                        native_ready: true,
                        staged_paths: &staged,
                        blobs: &blobs,
                        pending: &mut pending,
                        comments: &mut comments,
                        draft: &mut draft,
                        now_ms: 0.0,
                        branch_base: None,
                        branch_label: None,
                        find: &find_view,
                        reviewed: &mut reviewed,
                        jump: None,
                    };
                    file_block(ui, &p, &entry, 0, false, true, &mut diff_ctx);
                }
            });
            output.textures_delta.clear();
            let mut shapes = Vec::new();
            for clipped in &output.shapes {
                flatten(&clipped.shape, &mut shapes);
            }
            let texts: Vec<String> = shapes
                .iter()
                .filter_map(|shape| match shape {
                    egui::Shape::Text(text) => Some(text.galley.job.text.clone()),
                    _ => None,
                })
                .collect();
            for expected in [
                "Stage hunk",
                "Image · logo.png",
                "Binary file",
                "Hex preview · first 128 bytes",
                "Notebook · 1 changed cell",
                "Modified",
            ] {
                assert!(
                    texts.iter().any(|text| text.contains(expected)),
                    "missing {expected:?} at width {width}; texts: {texts:?}"
                );
            }
        }
    }

    fn flatten(shape: &egui::Shape, out: &mut Vec<egui::Shape>) {
        match shape {
            egui::Shape::Vec(items) => {
                for item in items {
                    flatten(item, out);
                }
            }
            other => out.push(other.clone()),
        }
    }

    #[test]
    fn find_in_changes_searches_added_removed_and_context_lines_across_files() {
        let first = "\
diff --git a/src/lib.rs b/src/lib.rs
--- a/src/lib.rs
+++ b/src/lib.rs
@@ -10,3 +10,4 @@ fn main() {
 context beta line
-let beta = old();
+let value = new_beta();
+beta += 1;
";
        let second = "\
diff --git a/README.md b/README.md
--- a/README.md
+++ b/README.md
@@ -1,2 +1,2 @@
-Beta docs
+Beta guide with beta twice
 unchanged
";
        let files = [
            FindFile {
                path: "src/lib.rs",
                patch: first,
                binary: false,
            },
            FindFile {
                path: "assets/logo.png",
                patch: "diff --git a/logo.png b/logo.png\nBinary files a/logo.png and b/logo.png differ\n",
                binary: true,
            },
            FindFile {
                path: "README.md",
                patch: second,
                binary: false,
            },
        ];
        let report = find_in_changes("BETA", &files);
        assert_eq!(report.binary_skipped, 1);
        assert_eq!(report.files_searched, 2);
        let located: Vec<(String, usize, usize, usize, usize)> = report
            .matches
            .iter()
            .map(|found| {
                (
                    found.path.clone(),
                    found.hunk,
                    found.line,
                    found.start,
                    found.end,
                )
            })
            .collect();
        // src/lib.rs: context line 0, removed line 1, two added lines.
        // README.md: removed line 0, two hits on added line 1.
        assert_eq!(
            located,
            vec![
                ("src/lib.rs".to_string(), 0, 0, 8, 12),
                ("src/lib.rs".to_string(), 0, 1, 4, 8),
                ("src/lib.rs".to_string(), 0, 2, 16, 20),
                ("src/lib.rs".to_string(), 0, 3, 0, 4),
                ("README.md".to_string(), 0, 0, 0, 4),
                ("README.md".to_string(), 0, 1, 0, 4),
                ("README.md".to_string(), 0, 1, 16, 20),
            ]
        );
        let spans = cell_find_spans(&report, Some(2), "src/lib.rs", 0, 2);
        assert_eq!(spans, vec![(16, 20, true)]);
        let spans = cell_find_spans(&report, Some(2), "README.md", 0, 1);
        assert_eq!(spans, vec![(0, 4, false), (16, 20, false)]);
        assert!(find_in_changes("   ", &files).matches.is_empty());
        let none = find_in_changes("nowhere", &files);
        assert!(none.matches.is_empty());
        assert_eq!(none.binary_skipped, 1);
    }

    #[test]
    fn find_reports_binary_patches_by_content_marker() {
        let binary_patch = "diff --git a/data.bin b/data.bin\nindex 1111111..2222222 100644\nBinary files a/data.bin and b/data.bin differ\n";
        let files = [FindFile {
            path: "data.bin",
            patch: binary_patch,
            binary: false,
        }];
        let report = find_in_changes("anything", &files);
        assert!(report.matches.is_empty());
        assert_eq!(report.binary_skipped, 1);
        assert_eq!(report.files_searched, 0);
    }

    #[test]
    fn reviewed_progress_is_keyed_by_workspace_and_scope() {
        let mut store = rchamber_app::WorkspaceStore::default();
        let key = rchamber_app::workspace::reviewed_key(
            "/repo",
            &scope_fingerprint(Scope::Changed, Some("ses_1"), None),
        );
        let turn = rchamber_app::workspace::reviewed_key(
            "/repo",
            &scope_fingerprint(Scope::Turn, Some("ses_1"), None),
        );
        let branch = rchamber_app::workspace::reviewed_key(
            "/repo",
            &scope_fingerprint(Scope::Branch, Some("ses_1"), Some("origin/main")),
        );
        let other_branch = rchamber_app::workspace::reviewed_key(
            "/repo",
            &scope_fingerprint(Scope::Branch, Some("ses_1"), Some("main")),
        );
        assert_ne!(key, turn);
        assert_ne!(turn, branch);
        assert_ne!(branch, other_branch);

        let mut reviewed = ReviewedState::load(&store, key.clone());
        assert!(!reviewed.contains("src/lib.rs"));
        reviewed.toggle("src/lib.rs");
        reviewed.toggle("README.md");
        assert!(reviewed.changed);
        reviewed.apply(&mut store);
        assert!(!reviewed.changed);
        assert!(store.is_reviewed(&key, "src/lib.rs"));
        assert!(!store.is_reviewed(&turn, "src/lib.rs"));
        assert!(!store.is_reviewed(&branch, "src/lib.rs"));

        let mut other = ReviewedState::load(&store, turn.clone());
        assert!(!other.contains("src/lib.rs"));
        other.toggle("src/lib.rs");
        assert!(other.contains("src/lib.rs"));
        let mut restored = ReviewedState::load(&store, key.clone());
        restored.toggle("src/lib.rs");
        assert!(!restored.contains("src/lib.rs"));
        assert!(restored.contains("README.md"));
        restored.apply(&mut store);
        assert!(!store.is_reviewed(&key, "src/lib.rs"));
        assert!(store.is_reviewed(&key, "README.md"));

        // Empty scope keys stay absent after pruning every path.
        let present = HashSet::new();
        store.replace_reviewed(&key, ["README.md".to_string()]);
        assert!(store.retain_reviewed(&key, &present));
        assert!(!store.reviewed_files.contains_key(&key));
    }

    #[test]
    fn branch_entries_are_read_only_and_resolve_blobs_against_the_base() {
        let native = native_entry(
            "logo.png",
            "diff --git a/logo.png b/logo.png\nindex 1111111..2222222 100644\nBinary files a/logo.png and b/logo.png differ\n",
            true,
            0,
            0,
        );
        let entry = Entry::Branch { diff: &native };
        assert!(entry.is_branch());
        assert!(
            entry.native_side().is_none(),
            "branch lines cannot be staged"
        );
        assert_eq!(
            entry.key("/repo", Scope::Branch, Some("ses_1")),
            "b|/repo|logo.png"
        );
        let empty_report = FindReport::default();
        let find_view = FindView {
            report: &empty_report,
            active: None,
            active_match: None,
            scroll_match: None,
        };
        let mut reviewed =
            ReviewedState::load(&rchamber_app::WorkspaceStore::default(), String::new());
        let mut comments = CommentStore::default();
        let mut draft = CommentDraft::default();
        let mut pending = Pending::default();
        let staged = HashSet::new();
        let blobs = HashMap::new();
        let diff = DiffCtx {
            session: Some("ses_1"),
            scope: Scope::Branch,
            mode: DiffMode::Unified,
            workspace: "/repo",
            revision: 1,
            applying: false,
            native_ready: true,
            staged_paths: &staged,
            blobs: &blobs,
            pending: &mut pending,
            comments: &mut comments,
            draft: &mut draft,
            now_ms: 0.0,
            branch_base: Some("origin/main"),
            branch_label: Some("origin/main"),
            find: &find_view,
            reviewed: &mut reviewed,
            jump: None,
        };
        let (before, after) = blob_specs(&diff, None, &native);
        assert_eq!(before.as_deref(), Some("origin/main:logo.png"));
        assert_eq!(after.as_deref(), Some("HEAD:logo.png"));
        let (before, after) = blob_specs(&diff, Some(Side::Unstaged), &native);
        assert_eq!(before.as_deref(), Some(":logo.png"));
        assert_eq!(after.as_deref(), Some("WORKTREE:logo.png"));
    }

    #[test]
    fn references_to_the_mock_metrics_hold() {
        assert_eq!(TOOLBAR_HEIGHT, 36.0);
        assert_eq!(HUNK_HEIGHT, 24.0);
        assert_eq!(ROW_HEIGHT, 22.0);
        assert_eq!(DIFF_FONT, 12.0);
        assert_eq!(NUM_WIDTH, 38.0);
        assert_eq!(SIGN_WIDTH, 22.0);
    }
}

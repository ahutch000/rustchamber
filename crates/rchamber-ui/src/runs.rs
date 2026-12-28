//! Parallel runs: launch dialog, run-group reducer, overview cards with
//! "Keep this", per-run worktree cleanup and explicit fusion.

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use eframe::egui::{self, Context, RichText, ScrollArea, Ui};
use rchamber_api::models::{Message, ModelRef, Session, text_from_parts};
use rchamber_app::action::MultiRunTarget;
use rchamber_app::multirun::{
    FusedAnswer, MAX_ANSWER_CHARS, SHARED_FOLDER_WARNING, cost_note, excerpt, fused_title,
    meta_from_session, worktree_slug,
};
use rchamber_app::workspace::paths_match;
use rchamber_app::{Action, BackendEvent, ExecutionState, LiveEvent, ToastKind};

use crate::app::RustChamber;
use crate::icons::Icon;
use crate::theme::{self, Palette};
use crate::widgets;

static NEXT_ID: AtomicU64 = AtomicU64::new(1);

fn next_id() -> u64 {
    NEXT_ID.fetch_add(1, Ordering::SeqCst)
}

#[derive(Clone, Debug)]
pub struct ModelOption {
    pub key: String,
    pub model: ModelRef,
    pub label: String,
    pub provider: String,
}

// ---------------------------------------------------------------------------
// Pure reducer state
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum RunStatus {
    #[default]
    Launching,
    Running,
    Done,
    Failed(String),
    Interrupted,
    Archived,
}

impl RunStatus {
    pub fn label(&self) -> String {
        match self {
            RunStatus::Launching => "Starting".into(),
            RunStatus::Running => "Running".into(),
            RunStatus::Done => "Done".into(),
            RunStatus::Failed(_) => "Failed".into(),
            RunStatus::Interrupted => "Stopped".into(),
            RunStatus::Archived => "Archived".into(),
        }
    }

    pub fn is_finished(&self) -> bool {
        matches!(
            self,
            RunStatus::Done | RunStatus::Failed(_) | RunStatus::Interrupted | RunStatus::Archived
        )
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunCard {
    pub session_id: String,
    /// Model key (`provider/id`) recorded in metadata.
    pub model: String,
    pub model_label: String,
    pub index: usize,
    pub total: usize,
    pub variant: usize,
    /// `"run"` or `"fused"`.
    pub role: String,
    pub directory: String,
    pub worktree: Option<String>,
    pub status: RunStatus,
    pub reply_excerpt: String,
    /// Final assistant answer (no reasoning or tool output); used for fusion.
    pub final_answer: String,
    pub answer_error: Option<String>,
    pub changed_files: usize,
    pub archived: bool,
    pub kept: bool,
    pub error: Option<String>,
    pub title: String,
    pub cost_note: Option<String>,
    pub sources: Vec<String>,
    pub judge: Option<String>,
}

impl RunCard {
    pub fn is_fused(&self) -> bool {
        self.role == "fused"
    }

    pub fn has_session(&self) -> bool {
        !self.session_id.trim().is_empty()
    }

    pub fn worktree_name(&self) -> Option<String> {
        self.worktree.as_deref().and_then(|path| {
            Path::new(path)
                .file_name()
                .map(|name| name.to_string_lossy().to_string())
        })
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CleanupOutcome {
    Pending,
    Removed,
    Kept(String),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CleanupEntry {
    pub name: String,
    pub path: String,
    pub outcome: CleanupOutcome,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CleanupReport {
    pub group_id: String,
    pub entries: Vec<CleanupEntry>,
}

impl CleanupReport {
    pub fn kept_reasons(&self) -> Vec<(String, String)> {
        self.entries
            .iter()
            .filter_map(|entry| match &entry.outcome {
                CleanupOutcome::Kept(reason) => Some((entry.name.clone(), reason.clone())),
                _ => None,
            })
            .collect()
    }

    pub fn removed(&self) -> Vec<String> {
        self.entries
            .iter()
            .filter(|entry| entry.outcome == CleanupOutcome::Removed)
            .map(|entry| entry.name.clone())
            .collect()
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunGroup {
    pub id: String,
    pub title: String,
    pub total: usize,
    pub launched: usize,
    pub launch_done: bool,
    pub cancelled: bool,
    pub errors: Vec<String>,
    pub runs: Vec<RunCard>,
    pub keep_session: Option<String>,
    pub cleanup: Option<CleanupReport>,
    pub fuse_pending: bool,
    pub fuse_request_id: Option<u64>,
    pub fuse_cancel_sent: bool,
    pub fuse_cancelled: bool,
    pub fuse_error: Option<String>,
    pub fuse_judge: Option<String>,
}

impl RunGroup {
    pub fn total_count(&self) -> usize {
        self.total.max(self.runs.len()).max(1)
    }

    pub fn done_count(&self) -> usize {
        self.runs
            .iter()
            .filter(|card| card.archived || card.status.is_finished())
            .count()
    }

    pub fn progress_label(&self) -> String {
        format!("{}/{}", self.done_count(), self.total_count())
    }

    pub fn candidate_runs(&self) -> Vec<&RunCard> {
        self.runs
            .iter()
            .filter(|card| !card.is_fused() && card.has_session())
            .collect()
    }

    pub fn fused_cards(&self) -> Vec<&RunCard> {
        self.runs.iter().filter(|card| card.is_fused()).collect()
    }

    pub fn has_active_sessions(&self) -> bool {
        self.runs
            .iter()
            .any(|card| !card.archived && card.has_session())
    }

    fn card_mut(&mut self, session_id: &str) -> Option<&mut RunCard> {
        self.runs
            .iter_mut()
            .find(|card| card.session_id == session_id)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunsState {
    pub groups: Vec<RunGroup>,
}

impl RunsState {
    pub fn group(&self, id: &str) -> Option<&RunGroup> {
        self.groups.iter().find(|group| group.id == id)
    }

    pub fn group_mut(&mut self, id: &str) -> Option<&mut RunGroup> {
        self.groups.iter_mut().find(|group| group.id == id)
    }

    pub fn group_or_insert(&mut self, id: &str, title: &str) -> &mut RunGroup {
        if let Some(index) = self.groups.iter().position(|group| group.id == id) {
            let group = &mut self.groups[index];
            if group.title.is_empty() && !title.trim().is_empty() {
                group.title = title.trim().to_string();
            }
            return group;
        }
        self.groups.push(RunGroup {
            id: id.to_string(),
            title: title.trim().to_string(),
            ..RunGroup::default()
        });
        self.groups.last_mut().expect("group pushed")
    }

    pub fn active_groups(&self) -> Vec<&RunGroup> {
        self.groups
            .iter()
            .rev()
            .filter(|group| group.has_active_sessions() || !group.launch_done)
            .collect()
    }

    pub fn total_active_sessions(&self) -> usize {
        self.active_groups()
            .iter()
            .map(|group| {
                group
                    .runs
                    .iter()
                    .filter(|card| !card.archived && card.has_session())
                    .count()
            })
            .sum()
    }

    /// Adds placeholder cards for a launch that was just submitted.
    pub fn begin_launch(
        &mut self,
        group_id: &str,
        title: &str,
        total: usize,
        models: &[(String, String)],
    ) {
        let group = self.group_or_insert(group_id, title);
        group.total = total;
        group.launch_done = false;
        group.cancelled = false;
        group.errors.clear();
        if total > 0 {
            group.runs.retain(|card| !card.session_id.is_empty());
        }
        for index in 0..total {
            let (model, model_label) = models
                .get(index)
                .cloned()
                .unwrap_or_else(|| (String::new(), String::new()));
            group.runs.push(RunCard {
                session_id: String::new(),
                model,
                model_label,
                index,
                total,
                role: "run".into(),
                status: RunStatus::Launching,
                title: title.trim().to_string(),
                ..RunCard::default()
            });
        }
    }

    pub fn upsert_session(&mut self, session: &Session) {
        let meta = meta_from_session(session);
        let archived = session.time.archived.is_some();
        if let Some(meta) = meta {
            let title = meta.title.clone().unwrap_or_default();
            let group = self.group_or_insert(&meta.group, &title);
            if group.title.is_empty() && !title.trim().is_empty() {
                group.title = title.trim().to_string();
            }
            if meta.total > group.total {
                group.total = meta.total;
            }
            let fused = meta.is_fused();
            let existing_index = group
                .runs
                .iter()
                .position(|card| card.session_id == session.id)
                .or_else(|| {
                    if !fused && !session.id.is_empty() {
                        group.runs.iter().position(|card| {
                            card.session_id.is_empty()
                                && card.role == "run"
                                && card.index == meta.index
                        })
                    } else {
                        None
                    }
                });
            let card = match existing_index {
                Some(index) => &mut group.runs[index],
                None => {
                    group.runs.push(RunCard {
                        session_id: session.id.clone(),
                        model: meta.model.clone(),
                        index: meta.index,
                        total: meta.total,
                        variant: meta.variant,
                        role: if fused { "fused".into() } else { "run".into() },
                        title: title.clone(),
                        ..RunCard::default()
                    });
                    group.runs.last_mut().expect("card pushed")
                }
            };
            card.session_id = session.id.clone();
            if !meta.model.trim().is_empty() {
                card.model = meta.model.clone();
            } else if let Some(model) = &session.model {
                card.model = model.key();
            }
            if card.model_label.is_empty() && !card.model.is_empty() {
                card.model_label = card.model.clone();
            }
            card.index = meta.index;
            card.total = meta.total.max(card.total);
            card.variant = meta.variant;
            card.role = if fused { "fused".into() } else { "run".into() };
            if let Some(worktree) = meta.worktree.clone() {
                card.worktree = Some(worktree);
            }
            if card.directory.trim().is_empty() {
                if let Some(directory) = session.directory() {
                    card.directory = directory.to_string();
                } else if let Some(worktree) = &card.worktree {
                    card.directory = worktree.clone();
                }
            }
            if !meta.title.clone().unwrap_or_default().trim().is_empty() {
                card.title = meta.title.clone().unwrap_or_default();
            }
            if !session.title().trim().is_empty() && card.reply_excerpt.is_empty() {
                // Use the session title only until an answer arrives.
            }
            card.sources = meta.sources.clone();
            card.judge = meta.judge.clone();
            card.cost_note = meta.cost_note.clone();
            if let Some(merged) = meta.merged.clone() {
                card.reply_excerpt = excerpt(&merged, 240);
                card.final_answer = cap_answer(&merged);
            }
            card.archived = archived;
            if archived {
                card.status = RunStatus::Archived;
                card.kept = false;
            } else if card.status == RunStatus::Archived {
                card.status = RunStatus::Done;
            } else if card.status == RunStatus::Launching && session.is_busy() {
                card.status = RunStatus::Running;
            } else if card.status == RunStatus::Launching && fused {
                card.status = RunStatus::Done;
            }
            return;
        }
        // A session without run metadata may still match a card (for example
        // after metadata was cleared); keep the archived flag in sync.
        for group in &mut self.groups {
            if let Some(card) = group.card_mut(&session.id) {
                card.archived = archived;
                if archived {
                    card.status = RunStatus::Archived;
                } else if card.status == RunStatus::Archived {
                    card.status = RunStatus::Done;
                }
            }
        }
    }
}

fn cap_answer(text: &str) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= MAX_ANSWER_CHARS {
        return trimmed.to_string();
    }
    let mut out: String = trimmed.chars().take(MAX_ANSWER_CHARS).collect();
    out.push_str("\n… [truncated]");
    out
}

fn assistant_answer(message: &Message) -> Option<(String, bool)> {
    match message {
        Message::Assistant(assistant) => {
            let text = text_from_parts(&assistant.content);
            let finished = assistant.time.completed.is_some()
                || assistant.finish.is_some()
                || assistant.error.is_some();
            if text.trim().is_empty() {
                None
            } else {
                Some((text, finished))
            }
        }
        _ => None,
    }
}

/// Pure reducer over backend events. Returns true when run state changed.
pub fn apply_event(state: &mut RunsState, event: &BackendEvent) -> bool {
    match event {
        BackendEvent::SessionUpsert(session) | BackendEvent::SessionMetadataUpdated(session) => {
            if meta_from_session(session).is_some()
                || state
                    .groups
                    .iter()
                    .any(|group| group.runs.iter().any(|card| card.session_id == session.id))
            {
                state.upsert_session(session);
                true
            } else {
                false
            }
        }
        BackendEvent::Sessions(sessions) => {
            let mut changed = false;
            for session in sessions {
                if meta_from_session(session).is_some()
                    || state
                        .groups
                        .iter()
                        .any(|group| group.runs.iter().any(|card| card.session_id == session.id))
                {
                    state.upsert_session(session);
                    changed = true;
                }
            }
            changed
        }
        BackendEvent::Live(LiveEvent::Execution {
            session_id,
            state: execution,
            error,
        }) => {
            let mut changed = false;
            for group in &mut state.groups {
                if let Some(card) = group.card_mut(session_id) {
                    changed = true;
                    match execution {
                        ExecutionState::Started => {
                            if !card.archived {
                                card.status = RunStatus::Running;
                            }
                        }
                        ExecutionState::Succeeded => {
                            if !card.archived {
                                card.status = RunStatus::Done;
                            }
                        }
                        ExecutionState::Failed => {
                            let message = error
                                .as_ref()
                                .map(|error| {
                                    if error.message.trim().is_empty() {
                                        format!("Run failed ({})", error.kind)
                                    } else {
                                        error.message.clone()
                                    }
                                })
                                .unwrap_or_else(|| "Run failed".into());
                            card.status = RunStatus::Failed(message.clone());
                            card.error = Some(message);
                        }
                        ExecutionState::Interrupted => {
                            card.status = RunStatus::Interrupted;
                        }
                    }
                }
            }
            changed
        }
        BackendEvent::Messages {
            session_id,
            messages,
        } => {
            let answer = messages.iter().rev().find_map(assistant_answer);
            let mut changed = false;
            for group in &mut state.groups {
                if let Some(card) = group.card_mut(session_id) {
                    changed = true;
                    if let Some((text, finished)) = answer.clone() {
                        if card.final_answer.is_empty() || !card.is_fused() {
                            card.final_answer = cap_answer(&text);
                            card.reply_excerpt = excerpt(&text, 240);
                        }
                        if finished
                            && !card.archived
                            && !matches!(card.status, RunStatus::Failed(_) | RunStatus::Interrupted)
                        {
                            card.status = RunStatus::Done;
                        }
                    }
                }
            }
            changed
        }
        BackendEvent::SessionAnswerLoaded {
            session_id,
            text,
            error,
        } => {
            let mut changed = false;
            for group in &mut state.groups {
                if let Some(card) = group.card_mut(session_id) {
                    changed = true;
                    if let Some(text) = text {
                        card.final_answer = cap_answer(text);
                        card.reply_excerpt = excerpt(text, 240);
                        card.answer_error = None;
                    } else if let Some(error) = error {
                        card.answer_error = Some(error.clone());
                    }
                }
            }
            changed
        }
        BackendEvent::Diff { session_id, files } => {
            let mut changed = false;
            for group in &mut state.groups {
                if let Some(card) = group.card_mut(session_id) {
                    card.changed_files = files.len();
                    changed = true;
                }
            }
            changed
        }
        BackendEvent::MultiRunLaunchDone {
            group_id,
            cancelled,
            launched,
            total,
            sessions,
            errors,
        } => {
            let group = state.group_or_insert(group_id, "");
            group.launch_done = true;
            group.cancelled = *cancelled;
            group.launched = *launched;
            group.total = (*total).max(group.total);
            group.errors = errors.clone();
            let known: HashSet<&str> = sessions.iter().map(String::as_str).collect();
            for card in &mut group.runs {
                if card.session_id.is_empty() {
                    let message = if *cancelled {
                        "Cancelled before launch"
                    } else {
                        "Could not start this run"
                    };
                    card.status = RunStatus::Failed(message.into());
                    card.error = Some(message.into());
                } else if !known.contains(card.session_id.as_str())
                    && card.role == "run"
                    && !card.archived
                {
                    card.status = RunStatus::Failed("Did not finish launching".into());
                }
            }
            true
        }
        BackendEvent::RunsFuseStarted {
            request_id,
            group_id,
            judge,
        } => {
            let group = state.group_or_insert(group_id, "");
            group.fuse_pending = true;
            group.fuse_request_id = Some(*request_id);
            group.fuse_cancel_sent = false;
            group.fuse_cancelled = false;
            group.fuse_error = None;
            group.fuse_judge = Some(judge.clone());
            true
        }
        BackendEvent::RunsFused {
            group_id,
            cancelled,
            session,
            error,
            judge,
            cost_note,
            ..
        } => {
            let group = state.group_or_insert(group_id, "");
            group.fuse_pending = false;
            group.fuse_request_id = None;
            group.fuse_cancel_sent = false;
            group.fuse_judge = Some(judge.clone());
            if *cancelled {
                group.fuse_cancelled = true;
                group.fuse_error = None;
            } else if let Some(error) = error {
                group.fuse_cancelled = false;
                group.fuse_error = Some(error.clone());
            } else {
                group.fuse_cancelled = false;
                group.fuse_error = None;
            }
            if let Some(session) = session {
                state.upsert_session(session);
                if let Some(group) = state.group_mut(group_id)
                    && let Some(card) = group.card_mut(&session.id)
                {
                    if card.cost_note.is_none() {
                        card.cost_note = Some(cost_note.clone());
                    }
                    if card.judge.is_none() {
                        card.judge = Some(judge.clone());
                    }
                }
            }
            true
        }
        BackendEvent::SessionRemoved(id)
        | BackendEvent::Live(LiveEvent::SessionDeleted { session_id: id }) => {
            let mut changed = false;
            for group in &mut state.groups {
                if let Some(card) = group.card_mut(id) {
                    card.archived = true;
                    card.status = RunStatus::Archived;
                    changed = true;
                }
            }
            changed
        }
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// UI state and dialogs
// ---------------------------------------------------------------------------

pub struct LaunchDialog {
    pub models: Vec<ModelOption>,
    pub selected: BTreeSet<String>,
    pub prompt: String,
    pub title: String,
    pub show_variants: bool,
    pub variants: BTreeMap<String, String>,
    pub shared_directory: String,
    pub per_run_worktree: bool,
    pub base_branch: String,
    pub branches: Vec<String>,
    pub current_branch: Option<String>,
    pub repo: Option<String>,
    pub project_id: Option<String>,
    pub listing_request: Option<u64>,
    pub listing_loaded: bool,
    pub error: Option<String>,
    pub busy: bool,
    pub cancelling: bool,
    pub group_id: Option<String>,
    pub agent: Option<String>,
}

pub struct FuseDialog {
    pub group_id: String,
    pub group_title: String,
    pub selected: Vec<String>,
    pub judge: Option<ModelRef>,
    pub judge_key: String,
    pub models: Vec<ModelOption>,
    pub directory: String,
    pub answers: Vec<FusedAnswer>,
    pub error: Option<String>,
}

struct PendingCleanup {
    group_id: String,
    session_id: String,
    path: String,
}

#[derive(Default)]
pub struct RunsUi {
    pub state: RunsState,
    pub overview_open: bool,
    pub launch: Option<LaunchDialog>,
    pub fuse: Option<FuseDialog>,
    pub selected: HashSet<String>,
    requested_answers: HashSet<String>,
    pending_cleanups: HashMap<u64, PendingCleanup>,
}

fn model_options(app: &RustChamber) -> Vec<ModelOption> {
    let any_enabled = app.model.models.iter().any(|model| model.enabled);
    let mut seen = HashSet::new();
    let mut options = Vec::new();
    for model in &app.model.models {
        if any_enabled && !model.enabled {
            continue;
        }
        let key = format!("{}/{}", model.provider_id, model.id);
        if !seen.insert(key.clone()) {
            continue;
        }
        options.push(ModelOption {
            key,
            model: ModelRef {
                id: model.id.clone(),
                provider_id: model.provider_id.clone(),
                variant: None,
            },
            label: model.display_name().to_string(),
            provider: model.provider_id.clone(),
        });
    }
    options
}

fn local_project_for_directory(app: &RustChamber, directory: &str) -> Option<(String, String)> {
    if !crate::worktrees::is_local(app) {
        return None;
    }
    if let Some(record) = app.model.workspace_store.worktree_for_path(directory)
        && let Some(project) = app.model.project_by_id(&record.project_id)
        && project.server.is_none()
    {
        return Some((project.id.clone(), project.canonical.clone()));
    }
    let project = app
        .model
        .workspace_store
        .project_for_directory(directory)
        .or_else(|| {
            app.model
                .workspace_store
                .worktrees
                .iter()
                .find(|record| paths_match(&record.path, directory))
                .and_then(|record| app.model.project_by_id(&record.project_id))
        })?;
    if project.server.is_some() {
        return None;
    }
    Some((project.id.clone(), project.canonical.clone()))
}

pub fn open_launch(app: &mut RustChamber) {
    let models = model_options(app);
    let directory = app.workspace_directory();
    let project = local_project_for_directory(app, &directory);
    let mut selected = BTreeSet::new();
    if let Some(current) = crate::composer::current_model(app) {
        let key = current.key();
        if models.iter().any(|model| model.key == key) {
            selected.insert(key);
        }
    }
    let draft = app
        .model
        .active
        .as_ref()
        .map(|chat| chat.draft.clone())
        .unwrap_or_else(|| app.ui.home_draft.clone());
    let mut listing_request = None;
    if let Some((_, repo)) = &project {
        let request_id = crate::worktrees::next_request_id();
        listing_request = Some(request_id);
        app.backend.send(Action::WorktreeList {
            repo: repo.clone(),
            request_id,
        });
    }
    let title = draft
        .lines()
        .next()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| excerpt(line, 48))
        .unwrap_or_else(|| "Parallel run".into());
    app.ui.runs.launch = Some(LaunchDialog {
        models,
        selected,
        prompt: draft,
        title,
        show_variants: false,
        variants: BTreeMap::new(),
        shared_directory: directory,
        per_run_worktree: false,
        base_branch: String::new(),
        branches: Vec::new(),
        current_branch: None,
        repo: project.as_ref().map(|(_, repo)| repo.clone()),
        project_id: project.map(|(id, _)| id),
        listing_request,
        listing_loaded: false,
        error: None,
        busy: false,
        cancelling: false,
        group_id: None,
        agent: crate::composer::current_agent(app),
    });
}

pub fn open_overview(app: &mut RustChamber) {
    app.ui.runs.overview_open = true;
    app.ui.runs.requested_answers.clear();
}

fn open_fuse_dialog(app: &mut RustChamber, group_id: &str) {
    let Some(group) = app.ui.runs.state.group(group_id).cloned() else {
        return;
    };
    let selected: Vec<String> = group
        .runs
        .iter()
        .filter(|card| {
            !card.is_fused()
                && card.has_session()
                && !card.archived
                && app.ui.runs.selected.contains(&card.session_id)
        })
        .map(|card| card.session_id.clone())
        .collect();
    if selected.len() < 2 {
        app.model
            .toast(ToastKind::Info, "Select at least two runs to fuse.");
        return;
    }
    let answer_for = |session_id: &str| -> Option<FusedAnswer> {
        let card = group
            .runs
            .iter()
            .find(|card| card.session_id == session_id)?;
        if card.final_answer.trim().is_empty() {
            return None;
        }
        Some(FusedAnswer {
            session_id: card.session_id.clone(),
            model: card.model.clone(),
            text: card.final_answer.clone(),
        })
    };
    let mut answers = Vec::new();
    for session_id in &selected {
        let Some(answer) = answer_for(session_id) else {
            app.model.toast(
                ToastKind::Warning,
                "Wait for the selected runs to finish before fusing their answers.",
            );
            return;
        };
        answers.push(answer);
    }
    // Shared directory: use the common directory when all selected runs share
    // one; otherwise fall back to the project repository root.
    let directories: HashSet<String> = group
        .runs
        .iter()
        .filter(|card| selected.contains(&card.session_id))
        .map(|card| card.directory.clone())
        .collect();
    let directory = if directories.len() == 1 {
        directories.into_iter().next().unwrap_or_default()
    } else {
        app.model
            .sessions
            .iter()
            .find(|session| selected.first() == Some(&session.id))
            .and_then(|session| app.model.project_for_session(session))
            .map(|project| project.canonical.clone())
            .or_else(|| app.model.workspace.clone())
            .unwrap_or_else(|| app.workspace_directory())
    };
    let models = model_options(app);
    let intended = app.settings.housekeeping_model.clone();
    let judge = intended.filter(|reference| {
        !reference.id.trim().is_empty() && !reference.provider_id.trim().is_empty()
    });
    let judge_key = judge.as_ref().map(ModelRef::key).unwrap_or_default();
    app.ui.runs.fuse = Some(FuseDialog {
        group_id: group_id.to_string(),
        group_title: if group.title.trim().is_empty() {
            "Parallel run".into()
        } else {
            group.title.clone()
        },
        selected,
        judge,
        judge_key,
        models,
        directory,
        answers,
        error: None,
    });
}

fn keep_run(app: &mut RustChamber, group_id: &str, session_id: &str) {
    let Some(group) = app.ui.runs.state.group(group_id).cloned() else {
        return;
    };
    let siblings: Vec<&RunCard> = group
        .runs
        .iter()
        .filter(|card| {
            !card.is_fused()
                && card.has_session()
                && card.session_id != session_id
                && !card.archived
        })
        .collect();
    let archive_ids: Vec<String> = siblings
        .iter()
        .map(|card| card.session_id.clone())
        .collect();
    if let Some(group) = app.ui.runs.state.group_mut(group_id) {
        group.keep_session = Some(session_id.to_string());
        for card in &mut group.runs {
            if card.session_id == session_id {
                card.kept = true;
            }
        }
    }
    if !archive_ids.is_empty() {
        app.backend.send(Action::ArchiveSessions {
            ids: archive_ids,
            archived: true,
        });
    }
    // Clean up losing worktrees: skip open or running sessions, and let the
    // backend skip dirty checkouts (never force-remove).
    let mut entries = Vec::new();
    for card in siblings {
        let Some(path) = card.worktree.clone() else {
            continue;
        };
        let name = card
            .worktree_name()
            .unwrap_or_else(|| excerpt(&card.model, 32));
        let active_here = app.model.active.as_ref().is_some_and(|chat| {
            chat.session
                .directory()
                .is_some_and(|directory| paths_match(directory, &path))
        });
        let running_here = app.model.sessions.iter().any(|session| {
            session.time.archived.is_none()
                && session.is_busy()
                && session
                    .directory()
                    .is_some_and(|directory| paths_match(directory, &path))
        });
        if active_here {
            entries.push(CleanupEntry {
                name,
                path,
                outcome: CleanupOutcome::Kept("session is open".into()),
            });
            continue;
        }
        if running_here {
            entries.push(CleanupEntry {
                name,
                path,
                outcome: CleanupOutcome::Kept("session still running".into()),
            });
            continue;
        }
        let Some(record) = app.model.workspace_store.worktree_for_path(&path).cloned() else {
            entries.push(CleanupEntry {
                name,
                path,
                outcome: CleanupOutcome::Kept("not managed by RustChamber".into()),
            });
            continue;
        };
        let request_id = crate::worktrees::next_request_id();
        app.ui.runs.pending_cleanups.insert(
            request_id,
            PendingCleanup {
                group_id: group_id.to_string(),
                session_id: card.session_id.clone(),
                path: record.path.clone(),
            },
        );
        app.backend.send(Action::WorktreeArchive {
            repo: record.repo,
            path: record.path.clone(),
            force: false,
            request_id,
        });
        entries.push(CleanupEntry {
            name,
            path,
            outcome: CleanupOutcome::Pending,
        });
    }
    if !entries.is_empty()
        && let Some(group) = app.ui.runs.state.group_mut(group_id)
    {
        group.cleanup = Some(CleanupReport {
            group_id: group_id.to_string(),
            entries,
        });
    }
}

/// Handles backend events for run groups and worktree cleanup. Returns true
/// when the event belonged to the run flow.
pub fn on_event(app: &mut RustChamber, event: &BackendEvent) -> bool {
    let changed = apply_event(&mut app.ui.runs.state, event);
    match event {
        BackendEvent::WorktreesLoaded {
            request_id, result, ..
        } => {
            if let Some(launch) = app.ui.runs.launch.as_mut()
                && launch.listing_request == Some(*request_id)
            {
                launch.listing_request = None;
                launch.listing_loaded = true;
                match result {
                    Ok(listing) => {
                        launch.branches = listing.branches.clone();
                        launch.current_branch = listing.current_branch.clone();
                        if launch.base_branch.trim().is_empty() {
                            launch.base_branch = listing
                                .current_branch
                                .clone()
                                .filter(|branch| !branch.is_empty())
                                .unwrap_or_else(|| {
                                    listing.branches.first().cloned().unwrap_or_default()
                                });
                        }
                    }
                    Err(error) => {
                        launch.error = Some(format!(
                            "Could not list branches ({error}). Worktree runs will start from HEAD."
                        ));
                    }
                }
                return true;
            }
            false
        }
        BackendEvent::MultiRunLaunchDone {
            group_id,
            cancelled,
            launched,
            total,
            errors,
            ..
        } => {
            let ours = app
                .ui
                .runs
                .launch
                .as_ref()
                .and_then(|launch| launch.group_id.as_deref())
                == Some(group_id.as_str());
            if ours {
                app.ui.runs.launch = None;
                app.ui.runs.overview_open = true;
            }
            if *cancelled {
                app.model.toast(
                    ToastKind::Info,
                    format!("Launch cancelled after {launched} of {total} runs."),
                );
            } else if errors.is_empty() {
                app.model.toast(
                    ToastKind::Success,
                    format!("Started {launched} of {total} runs."),
                );
            } else {
                app.model.toast(
                    ToastKind::Warning,
                    format!(
                        "{launched} of {total} runs started; {} had problems.",
                        errors.len()
                    ),
                );
            }
            ours || changed
        }
        BackendEvent::RunsFused {
            group_id,
            cancelled,
            session,
            error,
            ..
        } => {
            if *cancelled {
                app.model.toast(
                    ToastKind::Info,
                    "Fusion cancelled. No merged session was created.",
                );
                return true;
            }
            if let Some(error) = error {
                app.model
                    .toast(ToastKind::Error, format!("Fusion failed: {error}"));
                return true;
            }
            if let Some(session) = session {
                if let Some(group) = app.ui.runs.state.group(group_id) {
                    for card in &group.runs {
                        if card.archived {
                            app.ui.runs.selected.remove(&card.session_id);
                        }
                    }
                }
                app.model
                    .toast(ToastKind::Success, format!("{} created.", session.title()));
            }
            true
        }
        BackendEvent::WorktreeArchived {
            request_id, result, ..
        } => {
            let Some(pending) = app.ui.runs.pending_cleanups.remove(request_id) else {
                return changed;
            };
            let outcome = match result {
                Ok(info) => {
                    if let Some(record) = app
                        .model
                        .workspace_store
                        .worktree_for_path(&pending.path)
                        .cloned()
                    {
                        app.model.workspace_store.archive_worktree(
                            &record.id,
                            info.head_sha.clone().or(record_head(&record.path)),
                            vec![pending.session_id.clone()],
                            rchamber_app::now_ms(),
                            false,
                        );
                        app.model.workspace_store.save();
                    }
                    app.ui.worktrees.reset_listing();
                    CleanupOutcome::Removed
                }
                Err(error) => {
                    let reason = if error.contains("uncommitted change") {
                        "has uncommitted changes".to_string()
                    } else if error.contains("locked") {
                        "worktree is locked".to_string()
                    } else {
                        error.clone()
                    };
                    CleanupOutcome::Kept(reason)
                }
            };
            if let Some(group) = app.ui.runs.state.group_mut(&pending.group_id)
                && let Some(report) = group.cleanup.as_mut()
                && let Some(entry) = report
                    .entries
                    .iter_mut()
                    .find(|entry| paths_match(&entry.path, &pending.path))
            {
                entry.outcome = outcome;
            }
            true
        }
        BackendEvent::SessionAnswerLoaded { session_id, .. } => {
            let _ = session_id;
            changed
        }
        _ => changed,
    }
}

fn record_head(path: &str) -> Option<String> {
    rchamber_git::head_sha(Path::new(path)).ok()
}

// ---------------------------------------------------------------------------
// Rendering
// ---------------------------------------------------------------------------

fn model_label(app: &RustChamber, card: &RunCard) -> String {
    if !card.model_label.is_empty() && card.model_label != card.model {
        return card.model_label.clone();
    }
    if let Some(model) = card.model.split_once('/').and_then(|(provider, id)| {
        app.model
            .models
            .iter()
            .find(|model| model.provider_id == provider && model.id == id)
    }) {
        return format!("{} · {}", model.display_name(), model.provider_id);
    }
    if card.model.is_empty() {
        "Unknown model".into()
    } else {
        card.model.clone()
    }
}

fn status_colors(p: &Palette, card: &RunCard) -> (String, Icon, eframe::egui::Color32) {
    if card.kept {
        return ("Kept".into(), Icon::Check, p.green);
    }
    if card.archived {
        return ("Archived".into(), Icon::Archive, p.fg_muted);
    }
    match &card.status {
        RunStatus::Launching => ("Starting".into(), Icon::Clock, p.fg_muted),
        RunStatus::Running => ("Running".into(), Icon::Refresh, p.primary),
        RunStatus::Done => ("Done".into(), Icon::Check, p.green),
        RunStatus::Failed(_) => ("Failed".into(), Icon::Close, p.red),
        RunStatus::Interrupted => ("Stopped".into(), Icon::Stop, p.fg_muted),
        RunStatus::Archived => ("Archived".into(), Icon::Archive, p.fg_muted),
    }
}

pub fn show(ctx: &Context, app: &mut RustChamber) {
    if app.ui.runs.overview_open {
        request_missing_answers(app);
        overview_modal(ctx, app);
    }
    if app.ui.runs.launch.is_some() {
        launch_modal(ctx, app);
    }
    if app.ui.runs.fuse.is_some() {
        fuse_modal(ctx, app);
    }
}

fn request_missing_answers(app: &mut RustChamber) {
    let mut requests = Vec::new();
    for group in &app.ui.runs.state.groups {
        for card in &group.runs {
            if card.is_fused() || !card.has_session() {
                continue;
            }
            if card.final_answer.is_empty()
                && card.answer_error.is_none()
                && !app.ui.runs.requested_answers.contains(&card.session_id)
            {
                requests.push(card.session_id.clone());
            }
        }
    }
    for session_id in requests {
        app.ui.runs.requested_answers.insert(session_id.clone());
        app.backend.send(Action::LoadSessionAnswer { session_id });
    }
}

fn overview_modal(ctx: &Context, app: &mut RustChamber) {
    let p = app.palette.clone();
    let id = egui::Id::unique("runs-overview-modal");
    let groups: Vec<RunGroup> = app.ui.runs.state.groups.iter().rev().cloned().collect();
    let mut close = false;
    let mut intent: Option<OverviewIntent> = None;
    let outcome = crate::overlay::Modal::new(id, "Parallel runs")
        .width(780.0)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new("Parallel runs")
                            .font(theme::font_semibold(17.0))
                            .color(p.fg),
                    );
                    ui.label(
                        RichText::new("Run groups launched together. Keep one run, open a chat, or fuse final answers explicitly.")
                            .font(theme::font(theme::TEXT_META))
                            .color(p.fg_muted),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    if widgets::ghost_button(ui, "Close", Some(Icon::Close), &p).clicked() {
                        close = true;
                    }
                });
            });
            ui.add_space(4.0);
            if groups.is_empty() {
                ui.add_space(12.0);
                ui.label(
                    RichText::new("No parallel runs yet.")
                        .font(theme::font_medium(15.0))
                        .color(p.fg),
                );
                ui.label(
                    RichText::new("Use \"Run on several models\" in the composer to start a run group.")
                        .font(theme::font(theme::TEXT_META))
                        .color(p.fg_muted),
                );
                return;
            }
            ScrollArea::vertical()
                .id_salt("runs-overview-scroll")
                .max_height(520.0)
                .show(ui, |ui| {
                    for group in &groups {
                        if let Some(next) = render_group(ui, app, &p, group) {
                            intent = Some(next);
                        }
                    }
                });
        });
    if outcome.result.cancel_reason().is_some() {
        close = true;
    }
    if let Some(intent) = intent {
        match intent {
            OverviewIntent::OpenChat(session_id) => {
                close = true;
                app.open_session(session_id);
            }
            OverviewIntent::Keep(group_id, session_id) => {
                keep_run(app, &group_id, &session_id);
            }
            OverviewIntent::Archive(session_id) => {
                app.backend.send(Action::ArchiveSessions {
                    ids: vec![session_id],
                    archived: true,
                });
            }
            OverviewIntent::ToggleSelect(session_id, selected) => {
                if selected {
                    app.ui.runs.selected.insert(session_id);
                } else {
                    app.ui.runs.selected.remove(&session_id);
                }
            }
            OverviewIntent::OpenFuse(group_id) => {
                crate::overlay::restore_focus(ctx, id);
                open_fuse_dialog(app, &group_id);
            }
            OverviewIntent::CancelFuse(request_id) => {
                app.backend.send(Action::CancelFuse { request_id });
                for group in &mut app.ui.runs.state.groups {
                    if group.fuse_request_id == Some(request_id) {
                        group.fuse_cancel_sent = true;
                    }
                }
            }
        }
    }
    if close {
        app.ui.runs.overview_open = false;
        app.ui.runs.requested_answers.clear();
        crate::overlay::restore_focus(ctx, id);
    }
}

enum OverviewIntent {
    OpenChat(String),
    Keep(String, String),
    Archive(String),
    ToggleSelect(String, bool),
    OpenFuse(String),
    CancelFuse(u64),
}

fn render_group(
    ui: &mut Ui,
    app: &RustChamber,
    p: &Palette,
    group: &RunGroup,
) -> Option<OverviewIntent> {
    let mut intent = None;
    let title = if group.title.trim().is_empty() {
        "Parallel run"
    } else {
        group.title.trim()
    };
    ui.add_space(8.0);
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(title)
                .font(theme::font_semibold(15.0))
                .color(p.fg),
        );
        widgets::pill(
            ui,
            &group.progress_label(),
            p.fg_muted,
            p.tag_bg,
            Some(Icon::Layers),
        );
        if !group.launch_done {
            widgets::pill(ui, "Launching", p.primary, p.tag_bg, Some(Icon::Refresh));
        }
        if group.cancelled {
            widgets::pill(ui, "Cancelled", p.warning_text, p.tag_bg, Some(Icon::Stop));
        }
        if let Some(keep) = &group.keep_session {
            let kept_model = group
                .runs
                .iter()
                .find(|card| &card.session_id == keep)
                .map(|card| model_label(app, card))
                .unwrap_or_default();
            widgets::pill(
                ui,
                &format!("Kept {}", excerpt(&kept_model, 28)),
                p.green,
                p.tag_bg,
                Some(Icon::Check),
            );
        }
    });
    if !group.errors.is_empty() {
        for error in &group.errors {
            ui.label(
                RichText::new(error)
                    .font(theme::font(theme::TEXT_MICRO))
                    .color(p.warning_text),
            );
        }
    }
    ui.add_space(4.0);
    for card in &group.runs {
        ui.push_id(
            (
                "run-card",
                group.id.as_str(),
                card.session_id.as_str(),
                card.index,
            ),
            |ui| {
                let frame = egui::Frame::new()
                    .fill(p.bg_soft)
                    .stroke(egui::Stroke::new(theme::HAIRLINE, p.border))
                    .corner_radius(theme::radius::MD)
                    .inner_margin(egui::Margin::same(10));
                frame.show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        if !card.is_fused() && card.has_session() && !card.archived {
                            let mut checked = app.ui.runs.selected.contains(&card.session_id);
                            if widgets::checkbox_ex(ui, &mut checked, false, true, p).changed() {
                                intent = Some(OverviewIntent::ToggleSelect(
                                    card.session_id.clone(),
                                    checked,
                                ));
                            }
                        }
                        ui.label(
                            RichText::new(model_label(app, card))
                                .font(theme::font_medium(theme::TEXT_UI_LABEL))
                                .color(p.fg),
                        );
                        if card.is_fused() {
                            widgets::pill(ui, "LLM-merged", p.primary, p.tag_bg, Some(Icon::Spark));
                        }
                        if card.variant > 0 {
                            widgets::pill(
                                ui,
                                &format!("Variant {}", card.variant),
                                p.fg_muted,
                                p.tag_bg,
                                None,
                            );
                        }
                        let (label, icon, color) = status_colors(p, card);
                        widgets::pill(ui, &label, color, p.tag_bg, Some(icon));
                        if let Some(worktree) = card.worktree_name() {
                            widgets::pill(ui, &worktree, p.fg_muted, p.tag_bg, Some(Icon::Branch));
                        }
                    });
                    ui.add_space(4.0);
                    if card.is_fused() {
                        if let Some(judge) = &card.judge {
                            ui.label(
                                RichText::new(format!("Judge model: {judge}"))
                                    .font(theme::font_mono(theme::TEXT_MICRO))
                                    .color(p.fg_muted),
                            );
                        }
                        if let Some(note) = &card.cost_note {
                            ui.label(
                                RichText::new(note)
                                    .font(theme::font(theme::TEXT_MICRO))
                                    .color(p.fg_muted),
                            );
                        }
                        if !card.sources.is_empty() {
                            ui.label(
                                RichText::new(format!("Merged from {} runs", card.sources.len()))
                                    .font(theme::font(theme::TEXT_MICRO))
                                    .color(p.fg_muted),
                            );
                        }
                    }
                    let excerpt_text = if !card.reply_excerpt.is_empty() {
                        card.reply_excerpt.clone()
                    } else if let Some(error) = &card.error {
                        error.clone()
                    } else if card.status == RunStatus::Running {
                        "Working…".into()
                    } else if card.status == RunStatus::Launching {
                        "Starting session…".into()
                    } else {
                        "No reply yet.".into()
                    };
                    ui.label(
                        RichText::new(excerpt_text)
                            .font(theme::font(theme::TEXT_META))
                            .color(if card.reply_excerpt.is_empty() && card.error.is_some() {
                                p.error_text
                            } else {
                                p.fg_muted
                            }),
                    );
                    if let Some(error) = &card.answer_error {
                        ui.label(
                            RichText::new(format!("Answer preview unavailable: {error}"))
                                .font(theme::font(theme::TEXT_MICRO))
                                .color(p.warning_text),
                        );
                    }
                    ui.add_space(4.0);
                    ui.horizontal(|ui| {
                        if !card.is_fused() {
                            ui.label(
                                RichText::new(format!(
                                    "{} changed {}",
                                    card.changed_files,
                                    if card.changed_files == 1 {
                                        "file"
                                    } else {
                                        "files"
                                    }
                                ))
                                .font(theme::font_mono(theme::TEXT_MICRO))
                                .color(p.fg_muted),
                            );
                        }
                        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                            let can_open = card.has_session();
                            if widgets::button_ex(
                                ui,
                                "Open chat",
                                Some(Icon::MessageSquare),
                                widgets::ButtonVariant::Ghost,
                                widgets::ButtonSize::Xs,
                                can_open,
                                p,
                            )
                            .clicked()
                            {
                                intent = Some(OverviewIntent::OpenChat(card.session_id.clone()));
                            }
                            let archive_enabled = card.has_session() && !card.archived;
                            if widgets::button_ex(
                                ui,
                                "Archive run",
                                Some(Icon::Archive),
                                widgets::ButtonVariant::Ghost,
                                widgets::ButtonSize::Xs,
                                archive_enabled,
                                p,
                            )
                            .clicked()
                            {
                                intent = Some(OverviewIntent::Archive(card.session_id.clone()));
                            }
                            if !card.is_fused() && card.has_session() {
                                let already_kept = group.keep_session.is_some();
                                let keep_enabled = !card.archived && !already_kept;
                                let response = widgets::button_ex(
                                    ui,
                                    if card.kept { "Kept" } else { "Keep this" },
                                    Some(Icon::Check),
                                    if card.kept {
                                        widgets::ButtonVariant::Primary
                                    } else {
                                        widgets::ButtonVariant::Neutral
                                    },
                                    widgets::ButtonSize::Xs,
                                    keep_enabled,
                                    p,
                                );
                                let response = if already_kept && !card.kept {
                                    response.on_hover_text("Another run in this group was kept")
                                } else {
                                    response
                                };
                                if response.clicked() {
                                    intent = Some(OverviewIntent::Keep(
                                        group.id.clone(),
                                        card.session_id.clone(),
                                    ));
                                }
                            }
                        });
                    });
                });
            },
        );
        ui.add_space(4.0);
    }
    // Group footer: fusion controls and cleanup report.
    let selected: Vec<&RunCard> = group
        .runs
        .iter()
        .filter(|card| {
            !card.is_fused()
                && card.has_session()
                && !card.archived
                && app.ui.runs.selected.contains(&card.session_id)
        })
        .collect();
    let selected_ready = selected.len() >= 2
        && selected
            .iter()
            .all(|card| !card.final_answer.trim().is_empty());
    ui.horizontal_wrapped(|ui| {
        if group.candidate_runs().len() >= 2 {
            if group.fuse_pending {
                ui.label(
                    RichText::new(format!(
                        "Fusing {} selected runs with {}…",
                        selected.len().max(1),
                        group.fuse_judge.as_deref().unwrap_or("the judge model")
                    ))
                    .font(theme::font(theme::TEXT_META))
                    .color(p.fg_muted),
                );
                if let Some(request_id) = group.fuse_request_id
                    && widgets::button_ex(
                        ui,
                        if group.fuse_cancel_sent {
                            "Cancelling…"
                        } else {
                            "Cancel fusion"
                        },
                        Some(Icon::Close),
                        widgets::ButtonVariant::Ghost,
                        widgets::ButtonSize::Xs,
                        !group.fuse_cancel_sent,
                        p,
                    )
                    .clicked()
                {
                    intent = Some(OverviewIntent::CancelFuse(request_id));
                }
            } else {
                let response = widgets::button_ex(
                    ui,
                    &format!("Fuse selected ({})…", selected.len()),
                    Some(Icon::Spark),
                    widgets::ButtonVariant::Neutral,
                    widgets::ButtonSize::Xs,
                    selected_ready,
                    p,
                );
                let response = if selected.len() < 2 {
                    response.on_hover_text("Select two or more finished runs")
                } else if !selected_ready {
                    response.on_hover_text(
                        "Wait for the selected runs to finish and load their answers",
                    )
                } else {
                    response
                        .on_hover_text("Explicitly merge the final answers with one judge request")
                };
                if response.clicked() {
                    intent = Some(OverviewIntent::OpenFuse(group.id.clone()));
                }
            }
        }
    });
    if group.fuse_cancelled {
        ui.label(
            RichText::new("Fusion was cancelled. No merged session was created.")
                .font(theme::font(theme::TEXT_MICRO))
                .color(p.fg_muted),
        );
    }
    if let Some(error) = &group.fuse_error {
        ui.label(
            RichText::new(format!("Fusion failed: {error}"))
                .font(theme::font_medium(theme::TEXT_META))
                .color(p.error_text),
        );
    }
    if let Some(report) = &group.cleanup {
        ui.add_space(2.0);
        ui.label(
            RichText::new("Worktree cleanup report")
                .font(theme::font_medium(theme::TEXT_META))
                .color(p.fg),
        );
        for entry in &report.entries {
            let (text, color) = match &entry.outcome {
                CleanupOutcome::Pending => {
                    (format!("Removing worktree {}…", entry.name), p.fg_muted)
                }
                CleanupOutcome::Removed => (format!("Removed worktree {}", entry.name), p.fg_muted),
                CleanupOutcome::Kept(reason) => (
                    format!("Kept worktree {} — {reason}", entry.name),
                    p.warning_text,
                ),
            };
            ui.label(
                RichText::new(text)
                    .font(theme::font(theme::TEXT_MICRO))
                    .color(color),
            );
        }
    }
    ui.add_space(10.0);
    let (rect, _) =
        ui.allocate_exact_size(egui::vec2(ui.available_width(), 1.0), egui::Sense::hover());
    ui.painter().hline(
        rect.x_range(),
        rect.center().y,
        egui::Stroke::new(theme::HAIRLINE, p.border_soft),
    );
    intent
}

fn launch_modal(ctx: &Context, app: &mut RustChamber) {
    let Some(mut dialog) = app.ui.runs.launch.take() else {
        return;
    };
    let p = app.palette.clone();
    let id = egui::Id::unique("runs-launch-modal");
    let mut launch = false;
    let mut cancel_launch = false;
    let mut close = false;
    let outcome = crate::overlay::Modal::new(id, "Run on several models")
        .width(640.0)
        .escape(!dialog.busy)
        .show(ctx, |ui| {
            ui.label(
                RichText::new("Run on several models")
                    .font(theme::font_semibold(16.0))
                    .color(p.fg),
            );
            ui.label(
                RichText::new("Creates one session per selected model and sends the prompt to each.")
                    .font(theme::font(theme::TEXT_META))
                    .color(p.fg_muted),
            );
            ui.add_space(4.0);
            if dialog.busy {
                let launched = dialog
                    .group_id
                    .as_deref()
                    .and_then(|group_id| app.ui.runs.state.group(group_id))
                    .map(|group| group.runs.iter().filter(|card| card.has_session()).count())
                    .unwrap_or(0);
                ui.label(
                    RichText::new(format!(
                        "Starting runs… {launched}/{} sessions created. {}",
                        dialog.selected.len(),
                        if dialog.cancelling {
                            "Stopping after the current run."
                        } else {
                            "Cancel stops the remaining runs cleanly."
                        }
                    ))
                    .font(theme::font_medium(theme::TEXT_UI_LABEL))
                    .color(p.fg),
                );
                if dialog.listing_request.is_some() {
                    ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
                }
                if !dialog.cancelling
                    && widgets::destructive_button(ui, "Cancel launch", Some(Icon::Stop), &p)
                        .clicked()
                {
                    cancel_launch = true;
                }
                return;
            }
            ui.label(
                RichText::new("Prompt")
                    .font(theme::font_medium(theme::TEXT_META))
                    .color(p.fg_muted),
            );
            widgets::textarea_ex(
                ui,
                &mut dialog.prompt,
                "What should every run do?",
                true,
                &p,
                egui::Id::unique("multirun-prompt"),
            );
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Group title")
                        .font(theme::font_medium(theme::TEXT_META))
                        .color(p.fg_muted),
                );
                widgets::text_field(
                    ui,
                    &mut dialog.title,
                    "Parallel run",
                    &p,
                    egui::Id::unique("multirun-title"),
                );
            });
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new(format!("Models ({})", dialog.selected.len()))
                        .font(theme::font_medium(theme::TEXT_META))
                        .color(p.fg_muted),
                );
                if dialog.models.is_empty() {
                    ui.label(
                        RichText::new("No models are available from the connected server yet.")
                            .font(theme::font(theme::TEXT_META))
                            .color(p.warning_text),
                    );
                }
            });
            ScrollArea::vertical()
                .id_salt("multirun-models")
                .max_height(170.0)
                .show(ui, |ui| {
                    for model in &dialog.models {
                        ui.horizontal(|ui| {
                            let was = dialog.selected.contains(&model.key);
                            let mut checked = was;
                            let response = widgets::checkbox_ex(ui, &mut checked, false, true, &p);
                            let label = ui.selectable_label(
                                checked,
                                RichText::new(format!("{}  ·  {}", model.label, model.key))
                                    .font(theme::font(theme::TEXT_UI_LABEL))
                                    .color(p.fg),
                            );
                            let now = if response.changed() {
                                checked
                            } else if label.clicked() {
                                !was
                            } else {
                                was
                            };
                            if now != was {
                                if now {
                                    dialog.selected.insert(model.key.clone());
                                } else {
                                    dialog.selected.remove(&model.key);
                                }
                            }
                        });
                    }
                });
            let mut show_variants = dialog.show_variants;
            if widgets::checkbox_ex(ui, &mut show_variants, false, !dialog.selected.is_empty(), &p)
                .changed()
            {
                dialog.show_variants = show_variants;
            }
            ui.label(
                RichText::new("Use different prompts per model (optional)")
                    .font(theme::font(theme::TEXT_META))
                    .color(p.fg_muted),
            );
            if dialog.show_variants {
                for key in &dialog.selected {
                    let label = dialog
                        .models
                        .iter()
                        .find(|model| &model.key == key)
                        .map(|model| model.label.clone())
                        .unwrap_or_else(|| key.clone());
                    ui.label(
                        RichText::new(format!("Variant for {label}"))
                            .font(theme::font(theme::TEXT_MICRO))
                            .color(p.fg_muted),
                    );
                    let entry = dialog.variants.entry(key.clone()).or_default();
                    widgets::text_field(
                        ui,
                        entry,
                        "Leave blank to use the shared prompt",
                        &p,
                        egui::Id::unique(("multirun-variant", key.as_str())),
                    );
                }
            }
            ui.add_space(4.0);
            ui.label(
                RichText::new("Shared directory")
                    .font(theme::font_medium(theme::TEXT_META))
                    .color(p.fg_muted),
            );
            widgets::text_field(
                ui,
                &mut dialog.shared_directory,
                "Folder all runs work in",
                &p,
                egui::Id::unique("multirun-directory"),
            );
            if dialog.repo.is_some() {
                let mut per_run = dialog.per_run_worktree;
                if widgets::checkbox_ex(ui, &mut per_run, false, true, &p).changed() {
                    dialog.per_run_worktree = per_run;
                }
                ui.label(
                    RichText::new("Give each run its own worktree")
                        .font(theme::font(theme::TEXT_UI_LABEL))
                        .color(p.fg),
                );
                if dialog.per_run_worktree {
                    ui.label(
                        RichText::new(
                            "Each run gets its own branch and worktree, so runs cannot overwrite each other. \"Keep this\" later removes losing worktrees when they are clean and not open.",
                        )
                        .font(theme::font(theme::TEXT_MICRO))
                        .color(p.fg_muted),
                    );
                    if !dialog.listing_loaded {
                        ui.label(
                            RichText::new("Loading branches…")
                                .font(theme::font(theme::TEXT_MICRO))
                                .color(p.fg_muted),
                        );
                        ui.ctx().request_repaint_after(std::time::Duration::from_millis(50));
                    } else if dialog.branches.is_empty() {
                        ui.label(
                            RichText::new("No local branches found; runs start from HEAD.")
                                .font(theme::font(theme::TEXT_MICRO))
                                .color(p.fg_muted),
                        );
                    } else {
                        ui.label(
                            RichText::new("Base branch")
                                .font(theme::font(theme::TEXT_META))
                                .color(p.fg_muted),
                        );
                        let options: Vec<(String, String)> = dialog
                            .branches
                            .iter()
                            .map(|branch| (branch.clone(), branch.clone()))
                            .collect();
                        let mut value = dialog.base_branch.clone();
                        if widgets::select(ui, &mut value, &options, "Base branch", &p) {
                            dialog.base_branch = value;
                        }
                    }
                } else {
                    ui.label(
                        RichText::new(SHARED_FOLDER_WARNING)
                            .font(theme::font_medium(theme::TEXT_META))
                            .color(p.warning_text),
                    );
                }
            } else {
                ui.label(
                    RichText::new(format!(
                        "{SHARED_FOLDER_WARNING} Each run can get its own worktree only in local Git repositories."
                    ))
                    .font(theme::font_medium(theme::TEXT_META))
                    .color(p.warning_text),
                );
            }
            if let Some(error) = dialog.error.clone() {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(error)
                        .font(theme::font_medium(theme::TEXT_META))
                        .color(p.error_text),
                );
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let count = dialog.selected.len();
                let can_launch = count >= 2 && !dialog.prompt.trim().is_empty();
                let response = widgets::primary_button(
                    ui,
                    &format!("Run on {count} models"),
                    Some(Icon::Layers),
                    &p,
                );
                let response = if !can_launch {
                    response.on_hover_text(if dialog.prompt.trim().is_empty() {
                        "Enter a prompt first"
                    } else {
                        "Select at least two models"
                    })
                } else {
                    response
                };
                if response.clicked() && can_launch {
                    launch = true;
                }
                if widgets::ghost_button(ui, "Cancel", None, &p).clicked() {
                    close = true;
                }
            });
        });
    if outcome.result.cancel_reason().is_some() && !dialog.busy {
        close = true;
    }
    if cancel_launch && let Some(group_id) = dialog.group_id.clone() {
        app.backend.send(Action::CancelMultiRun {
            group_id: group_id.clone(),
        });
        dialog.cancelling = true;
        if let Some(group) = app.ui.runs.state.group_mut(&group_id) {
            group.cancelled = true;
        }
    }
    if launch {
        let prompt = dialog.prompt.trim().to_string();
        let workers = dialog.selected.len();
        if prompt.is_empty() || workers < 2 {
            dialog.error = Some("Enter a prompt and select at least two models.".into());
        } else {
            let group_id = format!("multi-{}-{}", rchamber_app::now_ms() as u64, next_id());
            let title = if dialog.title.trim().is_empty() {
                "Parallel run".to_string()
            } else {
                dialog.title.trim().to_string()
            };
            let mut runs = Vec::new();
            let mut model_meta = Vec::new();
            for (index, key) in dialog.selected.iter().enumerate() {
                let Some(option) = dialog.models.iter().find(|model| &model.key == key) else {
                    continue;
                };
                let variant_text = dialog
                    .variants
                    .get(key)
                    .map(|text| text.trim())
                    .filter(|text| !text.is_empty());
                let run_prompt = match variant_text {
                    Some(text) => {
                        if text.contains("{prompt}") {
                            text.replace("{prompt}", &prompt)
                        } else {
                            format!("{text}\n\n{prompt}")
                        }
                    }
                    None => prompt.clone(),
                };
                let slug = if dialog.per_run_worktree && dialog.repo.is_some() {
                    Some(worktree_slug(&group_id, index, workers))
                } else {
                    None
                };
                runs.push(MultiRunTarget {
                    model: option.model.clone(),
                    model_key: option.key.clone(),
                    prompt: run_prompt,
                    variant: if variant_text.is_some() { 1 } else { 0 },
                    agent: dialog.agent.clone(),
                    worktree_name: slug.clone(),
                    worktree_branch: slug.map(|slug| format!("wt/{slug}")),
                });
                model_meta.push((option.key.clone(), option.label.clone()));
            }
            if runs.len() < 2 {
                dialog.error = Some("Select at least two available models.".into());
            } else {
                app.ui
                    .runs
                    .state
                    .begin_launch(&group_id, &title, runs.len(), &model_meta);
                dialog.busy = true;
                dialog.cancelling = false;
                dialog.error = None;
                dialog.group_id = Some(group_id.clone());
                app.backend.send(Action::LaunchMultiRun {
                    group_id,
                    group_title: title,
                    shared_directory: dialog.shared_directory.trim().to_string(),
                    worktree_mode: dialog.per_run_worktree && dialog.repo.is_some(),
                    repo: dialog.repo.clone().unwrap_or_default(),
                    worktree_root: app
                        .settings
                        .worktree_root
                        .clone()
                        .filter(|root| !root.trim().is_empty()),
                    base: if dialog.base_branch.trim().is_empty() {
                        None
                    } else {
                        Some(dialog.base_branch.trim().to_string())
                    },
                    runs,
                });
            }
        }
    }
    if close && !dialog.busy {
        app.ui.runs.launch = None;
        return;
    }
    if app.ui.runs.launch.is_none() {
        app.ui.runs.launch = Some(dialog);
    }
}

fn fuse_modal(ctx: &Context, app: &mut RustChamber) {
    let Some(mut dialog) = app.ui.runs.fuse.take() else {
        return;
    };
    let p = app.palette.clone();
    let id = egui::Id::unique("runs-fuse-modal");
    let mut confirm = false;
    let mut close = false;
    let outcome = crate::overlay::Modal::new(id, "Fuse selected runs")
        .width(560.0)
        .show(ctx, |ui| {
            ui.label(
                RichText::new("Fuse selected runs")
                    .font(theme::font_semibold(16.0))
                    .color(p.fg),
            );
            ui.label(
                RichText::new(format!(
                    "Explicitly merge the final answers of {} runs into one new session labelled \"{}\". Nothing runs automatically; one judge request is sent when you confirm.",
                    dialog.selected.len(),
                    fused_title(&dialog.group_title)
                ))
                .font(theme::font(theme::TEXT_META))
                .color(p.fg_muted),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new("Judge model")
                    .font(theme::font_medium(theme::TEXT_META))
                    .color(p.fg_muted),
            );
            let mut options: Vec<(String, String)> = dialog
                .models
                .iter()
                .map(|model| (model.key.clone(), format!("{} · {}", model.label, model.key)))
                .collect();
            if !dialog.judge_key.is_empty()
                && !options.iter().any(|(key, _)| key == &dialog.judge_key)
            {
                options.push((dialog.judge_key.clone(), dialog.judge_key.clone()));
            }
            let mut key = dialog.judge_key.clone();
            let changed = widgets::select(ui, &mut key, &options, "Pick a judge model", &p);
            if changed || (key != dialog.judge_key && !key.is_empty()) {
                dialog.judge_key = key.clone();
                dialog.judge = dialog
                    .models
                    .iter()
                    .find(|model| model.key == key)
                    .map(|model| model.model.clone())
                    .or_else(|| {
                        key.split_once('/').map(|(provider, id)| ModelRef {
                            id: id.to_string(),
                            provider_id: provider.to_string(),
                            variant: None,
                        })
                    });
            }
            if dialog.judge.is_some() {
                ui.label(
                    RichText::new(cost_note(&dialog.judge_key))
                        .font(theme::font(theme::TEXT_MICRO))
                        .color(p.fg_muted),
                );
            } else if app.settings.housekeeping_model.is_none() {
                ui.label(
                    RichText::new("No housekeeping model is configured; pick a judge model explicitly.")
                        .font(theme::font(theme::TEXT_MICRO))
                        .color(p.fg_muted),
                );
            }
            ui.label(
                RichText::new(format!("Output session folder: {}", dialog.directory))
                    .font(theme::font_mono(theme::TEXT_MICRO))
                    .color(p.fg_muted),
            );
            ui.label(
                RichText::new("The judge receives only the final answers of the selected runs — no tool output, reasoning steps or transcripts.")
                    .font(theme::font(theme::TEXT_MICRO))
                    .color(p.fg_muted),
            );
            if let Some(error) = dialog.error.clone() {
                ui.label(
                    RichText::new(error)
                        .font(theme::font_medium(theme::TEXT_META))
                        .color(p.error_text),
                );
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let enabled = dialog.judge.is_some() && dialog.selected.len() >= 2;
                let response = widgets::primary_button(ui, "Fuse runs", Some(Icon::Spark), &p);
                let response = if !enabled {
                    response.on_hover_text("Pick a judge model first")
                } else {
                    response
                };
                if response.clicked() && enabled {
                    confirm = true;
                }
                if widgets::ghost_button(ui, "Cancel", None, &p).clicked() {
                    close = true;
                }
            });
        });
    if outcome.result.cancel_reason().is_some() {
        close = true;
    }
    if confirm {
        if let Some(judge) = dialog.judge.clone() {
            let request_id = next_id();
            if let Some(group) = app.ui.runs.state.group_mut(&dialog.group_id) {
                group.fuse_pending = true;
                group.fuse_request_id = Some(request_id);
                group.fuse_cancel_sent = false;
                group.fuse_cancelled = false;
                group.fuse_error = None;
                group.fuse_judge = Some(dialog.judge_key.clone());
            }
            app.backend.send(Action::FuseRuns {
                request_id,
                group_id: dialog.group_id.clone(),
                group_title: dialog.group_title.clone(),
                judge,
                directory: dialog.directory.clone(),
                answers: dialog.answers.clone(),
            });
            close = true;
        } else {
            dialog.error = Some("Pick a judge model before fusing.".into());
        }
    }
    if close {
        app.ui.runs.fuse = None;
        return;
    }
    if app.ui.runs.fuse.is_none() {
        app.ui.runs.fuse = Some(dialog);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rchamber_api::models::{AssistantMessage, MessageTime, Part, TextPart};
    use rchamber_app::action::BackendEvent;
    use rchamber_app::multirun::{MultiRunMeta, with_meta};
    use serde_json::json;

    fn session(id: &str, meta: &MultiRunMeta, archived: bool) -> Session {
        let mut value = json!({
            "id": id,
            "projectID": "p1",
            "title": format!("run {id}"),
            "time": { "created": 1.0, "updated": 2.0, "archived": if archived { Some(3.0) } else { None } },
            "location": { "directory": "/repo" }
        });
        let metadata = with_meta(None, meta);
        value["metadata"] = metadata;
        serde_json::from_value(value).expect("session fixture")
    }

    fn run_meta(group: &str, index: usize, total: usize) -> MultiRunMeta {
        MultiRunMeta {
            group: group.into(),
            role: "run".into(),
            index,
            total,
            model: format!("provider/model-{index}"),
            ..MultiRunMeta::default()
        }
    }

    fn assistant(text: &str, completed: bool) -> Message {
        Message::Assistant(Box::new(AssistantMessage {
            id: "m1".into(),
            time: MessageTime {
                created: 1.0,
                completed: completed.then_some(2.0),
                ..MessageTime::default()
            },
            agent: None,
            model: None,
            content: vec![Part::Text(TextPart {
                text: text.into(),
                native: None,
            })],
            snapshot: None,
            finish: completed.then(|| "stop".to_string()),
            raw_finish: None,
            cost: 0.0,
            tokens: None,
            error: None,
            retry: None,
        }))
    }

    #[test]
    fn reducer_tracks_launch_progress_replies_and_changed_files() {
        let mut state = RunsState::default();
        state.begin_launch(
            "g1",
            "Compare",
            2,
            &[
                ("provider/a".into(), "Model A".into()),
                ("provider/b".into(), "Model B".into()),
            ],
        );
        assert_eq!(state.group("g1").unwrap().progress_label(), "0/2");

        let first = session("s1", &run_meta("g1", 0, 2), false);
        let second = session("s2", &run_meta("g1", 1, 2), false);
        assert!(apply_event(
            &mut state,
            &BackendEvent::SessionUpsert(Box::new(first))
        ));
        assert!(apply_event(
            &mut state,
            &BackendEvent::SessionUpsert(Box::new(second))
        ));
        {
            let group = state.group("g1").unwrap();
            assert_eq!(group.candidate_runs().len(), 2);
            assert!(!group.launch_done);
        }
        assert!(apply_event(
            &mut state,
            &BackendEvent::MultiRunLaunchDone {
                group_id: "g1".into(),
                cancelled: false,
                launched: 2,
                total: 2,
                sessions: vec!["s1".into(), "s2".into()],
                errors: vec![],
            }
        ));
        assert!(state.group("g1").unwrap().launch_done);

        apply_event(
            &mut state,
            &BackendEvent::Live(LiveEvent::Execution {
                session_id: "s1".into(),
                state: ExecutionState::Started,
                error: None,
            }),
        );
        assert_eq!(
            state.group("g1").unwrap().runs[0].status,
            RunStatus::Running
        );
        apply_event(
            &mut state,
            &BackendEvent::Messages {
                session_id: "s1".into(),
                messages: vec![assistant("Use a HashMap for lookups.", true)],
            },
        );
        apply_event(
            &mut state,
            &BackendEvent::Diff {
                session_id: "s1".into(),
                files: vec![
                    rchamber_api::models::FileDiff {
                        file: "a.rs".into(),
                        patch: String::new(),
                        additions: 1,
                        deletions: 0,
                        status: None,
                        more: None,
                    },
                    rchamber_api::models::FileDiff {
                        file: "b.rs".into(),
                        patch: String::new(),
                        additions: 2,
                        deletions: 0,
                        status: None,
                        more: None,
                    },
                ],
            },
        );
        let group = state.group("g1").unwrap();
        let card = &group.runs[0];
        assert_eq!(card.status, RunStatus::Done);
        assert_eq!(card.changed_files, 2);
        assert!(card.reply_excerpt.contains("HashMap"));
        assert_eq!(card.final_answer, "Use a HashMap for lookups.");
        assert_eq!(group.progress_label(), "1/2");
    }

    #[test]
    fn reducer_handles_cancelled_launch_and_failed_runs() {
        let mut state = RunsState::default();
        state.begin_launch("g2", "Partial", 3, &[]);
        apply_event(
            &mut state,
            &BackendEvent::Live(LiveEvent::Execution {
                session_id: "s1".into(),
                state: ExecutionState::Failed,
                error: Some(rchamber_api::models::StructuredError {
                    kind: "provider".into(),
                    message: "rate limited".into(),
                    status: None,
                    retry_after_ms: None,
                }),
            }),
        );
        apply_event(
            &mut state,
            &BackendEvent::MultiRunLaunchDone {
                group_id: "g2".into(),
                cancelled: true,
                launched: 1,
                total: 3,
                sessions: vec!["s1".into()],
                errors: vec!["Run 2: cancelled".into()],
            },
        );
        let group = state.group("g2").unwrap();
        assert!(group.cancelled);
        assert_eq!(group.errors, vec!["Run 2: cancelled"]);
        assert!(group.runs.iter().all(|card| {
            card.error
                .as_deref()
                .map(|error| !error.is_empty())
                .unwrap_or(false)
        }));
    }

    #[test]
    fn keep_this_archives_siblings_restorable_and_cleanup_report_lists_kept() {
        let mut state = RunsState::default();
        let mut first = run_meta("g3", 0, 2);
        first.worktree = Some("/repo-worktrees/a".into());
        let mut second = run_meta("g3", 1, 2);
        second.worktree = Some("/repo-worktrees/b".into());
        let s1 = session("s1", &first, false);
        let s2 = session("s2", &second, false);
        apply_event(&mut state, &BackendEvent::SessionUpsert(Box::new(s1)));
        apply_event(&mut state, &BackendEvent::SessionUpsert(Box::new(s2)));
        let archived_s2 = session("s2", &second, true);
        apply_event(
            &mut state,
            &BackendEvent::Sessions(vec![session("s1", &first, false), archived_s2.clone()]),
        );
        let group = state.group("g3").unwrap();
        let card1 = group.runs.iter().find(|c| c.session_id == "s1").unwrap();
        let card2 = group.runs.iter().find(|c| c.session_id == "s2").unwrap();
        assert!(!card1.archived);
        assert!(card2.archived);
        // Archived siblings stay in the group and remain restorable sessions.
        assert_eq!(card2.status, RunStatus::Archived);
        // Simulate unarchive (restore).
        apply_event(
            &mut state,
            &BackendEvent::Sessions(vec![
                session("s1", &first, false),
                session("s2", &second, false),
            ]),
        );
        assert!(
            !state
                .group("g3")
                .unwrap()
                .runs
                .iter()
                .find(|c| c.session_id == "s2")
                .unwrap()
                .archived
        );

        let mut report = CleanupReport {
            group_id: "g3".into(),
            entries: vec![
                CleanupEntry {
                    name: "a".into(),
                    path: "/repo-worktrees/a".into(),
                    outcome: CleanupOutcome::Removed,
                },
                CleanupEntry {
                    name: "b".into(),
                    path: "/repo-worktrees/b".into(),
                    outcome: CleanupOutcome::Kept("has uncommitted changes".into()),
                },
            ],
        };
        assert_eq!(report.removed(), vec!["a"]);
        let kept = report.kept_reasons();
        assert_eq!(kept.len(), 1);
        assert!(kept[0].1.contains("uncommitted"));
        report.entries.push(CleanupEntry {
            name: "c".into(),
            path: "/x".into(),
            outcome: CleanupOutcome::Pending,
        });
        assert_eq!(report.kept_reasons().len(), 1);
    }

    #[test]
    fn explicit_fusion_adds_a_labelled_merged_card() {
        let mut state = RunsState::default();
        for index in 0..2 {
            apply_event(
                &mut state,
                &BackendEvent::SessionUpsert(Box::new(session(
                    &format!("s{index}"),
                    &run_meta("g4", index, 2),
                    false,
                ))),
            );
        }
        apply_event(
            &mut state,
            &BackendEvent::RunsFuseStarted {
                request_id: 9,
                group_id: "g4".into(),
                judge: "provider/judge".into(),
            },
        );
        {
            let group = state.group("g4").unwrap();
            assert!(group.fuse_pending);
            assert_eq!(group.fuse_request_id, Some(9));
        }
        // Cancel is safe: no session and no error, pending clears.
        apply_event(
            &mut state,
            &BackendEvent::RunsFused {
                request_id: 9,
                group_id: "g4".into(),
                cancelled: true,
                session: None,
                error: None,
                judge: "provider/judge".into(),
                cost_note: "note".into(),
            },
        );
        {
            let group = state.group("g4").unwrap();
            assert!(!group.fuse_pending);
            assert!(group.fuse_cancelled);
            assert!(group.fused_cards().is_empty());
        }
        let meta = MultiRunMeta {
            group: "g4".into(),
            role: "fused".into(),
            total: 2,
            model: "provider/judge".into(),
            sources: vec!["s0".into(), "s1".into()],
            judge: Some("provider/judge".into()),
            cost_note: Some("Fusion sends one extra request".into()),
            merged: Some("Merged final answer.".into()),
            ..MultiRunMeta::default()
        };
        apply_event(
            &mut state,
            &BackendEvent::RunsFused {
                request_id: 10,
                group_id: "g4".into(),
                cancelled: false,
                session: Some(Box::new(session("fused", &meta, false))),
                error: None,
                judge: "provider/judge".into(),
                cost_note: "Fusion sends one extra request".into(),
            },
        );
        let group = state.group("g4").unwrap();
        let fused = group.fused_cards();
        assert_eq!(fused.len(), 1);
        assert_eq!(fused[0].session_id, "fused");
        assert_eq!(fused[0].reply_excerpt, "Merged final answer.");
        assert_eq!(fused[0].sources.len(), 2);
        assert!(
            fused[0]
                .cost_note
                .as_deref()
                .unwrap()
                .contains("extra request")
        );
        assert_eq!(group.candidate_runs().len(), 2);
    }

    #[test]
    fn answer_loading_and_fused_title_helpers() {
        let mut state = RunsState::default();
        apply_event(
            &mut state,
            &BackendEvent::SessionUpsert(Box::new(session("s1", &run_meta("g5", 0, 2), false))),
        );
        apply_event(
            &mut state,
            &BackendEvent::SessionAnswerLoaded {
                session_id: "s1".into(),
                text: Some("Final answer text".into()),
                error: None,
            },
        );
        let card = &state.group("g5").unwrap().runs[0];
        assert_eq!(card.final_answer, "Final answer text");
        assert_eq!(card.reply_excerpt, "Final answer text");
        assert!(fused_title("Compare").contains("LLM-merged"));
        let prompt = rchamber_app::multirun::fuse_prompt(&[FusedAnswer {
            session_id: "s1".into(),
            model: "provider/a".into(),
            text: card.final_answer.clone(),
        }]);
        assert!(prompt.contains("Final answer text"));
    }
}

//! Cross-session triage overview: groups sessions into Needs you, Running,
//! and Looks done, and offers guarded bulk cleanup with a loss preview.

use std::collections::HashSet;
use std::path::Path;

use eframe::egui::{self, Context, RichText};
use rchamber_api::models::{Outcome, Session};
use rchamber_app::{Action, ToastKind};

use crate::app::RustChamber;
use crate::icons::{self, Icon};
use crate::theme;

pub const NOTHING_NEEDS_YOU: &str = "Nothing needs you.";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bucket {
    NeedsYou,
    Running,
    LooksDone,
}

impl Bucket {
    pub fn title(self) -> &'static str {
        match self {
            Bucket::NeedsYou => "Needs you",
            Bucket::Running => "Running",
            Bucket::LooksDone => "Looks done",
        }
    }
}

/// Facts beyond the session payload used to classify a session. `classify`
/// consumes only the session plus these signals so the rules stay pure and
/// unit-testable without a model or server.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionSignals {
    pub pending_permission: bool,
    pub pending_question: bool,
    pub running: bool,
    pub queued: bool,
    /// Tracked as in progress ("Track in progress" / work flag).
    pub in_progress: bool,
    /// Idle with no failure and no pending work.
    pub clean: bool,
}

pub fn classify(session: &Session, signals: &SessionSignals) -> Bucket {
    if signals.pending_permission || signals.pending_question {
        return Bucket::NeedsYou;
    }
    if signals.running || signals.queued || session.is_busy() {
        return Bucket::Running;
    }
    if signals.in_progress || signals.clean {
        return Bucket::LooksDone;
    }
    Bucket::LooksDone
}

/// Builds the signals for a session from the current model and classifies it.
pub fn bucket_for(app: &RustChamber, session: &Session) -> Bucket {
    let pending_permission = app
        .model
        .pending_permissions
        .values()
        .any(|permission| permission.session_id == session.id);
    let active = app
        .model
        .active
        .as_ref()
        .filter(|chat| chat.session.id == session.id);
    let active_busy = active.is_some_and(|chat| chat.busy);
    let queued = active.is_some_and(|chat| !chat.inbox.is_empty());
    let busy = session.is_busy() || active_busy;
    let signals = SessionSignals {
        pending_permission,
        pending_question: false,
        running: busy && !queued,
        queued,
        in_progress: app.model.is_work(session),
        clean: !busy && !queued && matches!(session.outcome, None | Some(Outcome::Succeeded)),
    };
    classify(session, &signals)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CleanupAction {
    Archive,
    Delete,
}

impl CleanupAction {
    pub fn verb(self) -> &'static str {
        match self {
            CleanupAction::Archive => "Archive",
            CleanupAction::Delete => "Delete",
        }
    }

    pub fn past_tense(self) -> &'static str {
        match self {
            CleanupAction::Archive => "Archived",
            CleanupAction::Delete => "Deleted",
        }
    }
}

/// A root session plus its sub-sessions (children found through `parent_id`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CleanupTree {
    pub roots: Vec<String>,
    pub descendants: Vec<String>,
}

impl CleanupTree {
    pub fn all_ids(&self) -> Vec<String> {
        let mut ids = self.roots.clone();
        ids.extend(self.descendants.iter().cloned());
        ids
    }

    /// Total sessions removed by archiving or deleting, including sub-sessions.
    pub fn total_count(&self) -> usize {
        self.roots.len() + self.descendants.len()
    }
}

/// Expands selected roots to include every descendant session (children and
/// grandchildren). Unknown ids are ignored.
pub fn collect_tree(roots: &[String], all: &[Session]) -> CleanupTree {
    let known: HashSet<&str> = all.iter().map(|session| session.id.as_str()).collect();
    let mut selected: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for root in roots {
        if known.contains(root.as_str()) && seen.insert(root.clone()) {
            selected.push(root.clone());
        }
    }
    let mut descendants: Vec<String> = Vec::new();
    let mut frontier: Vec<String> = selected.clone();
    while let Some(parent) = frontier.pop() {
        for session in all {
            if session.parent_id.as_deref() == Some(parent.as_str())
                && seen.insert(session.id.clone())
            {
                descendants.push(session.id.clone());
                frontier.push(session.id.clone());
            }
        }
    }
    descendants.sort();
    CleanupTree {
        roots: selected,
        descendants,
    }
}

/// Loss preview shown before a bulk archive/delete.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CleanupPreview {
    pub tree: CleanupTree,
    pub session_count: usize,
    pub sub_session_count: usize,
    /// Sessions that are still running; cleanup is refused while non-empty.
    pub running: Vec<String>,
    /// Uncommitted or untracked files across the selected project folders.
    pub uncommitted_files: Vec<String>,
    /// Commits ahead of upstream across the selected project folders.
    pub unpushed_commits: u32,
    /// Whether git status was available for at least one selected folder.
    pub git_known: bool,
}

impl CleanupPreview {
    pub fn blocked(&self) -> bool {
        !self.running.is_empty()
    }
}

/// Pure preview builder: takes the selected roots, all known sessions, and
/// git statuses gathered for the selected project folders.
pub fn build_cleanup_preview(
    roots: &[Session],
    all: &[Session],
    statuses: &[(String, rchamber_git::Status)],
) -> CleanupPreview {
    let root_ids: Vec<String> = roots.iter().map(|session| session.id.clone()).collect();
    let tree = collect_tree(&root_ids, all);
    let ids: HashSet<String> = tree.all_ids().into_iter().collect();
    let mut running: Vec<String> = all
        .iter()
        .filter(|session| ids.contains(&session.id) && session.is_busy())
        .map(|session| session.title().to_string())
        .collect();
    running.sort();
    let mut files: Vec<String> = Vec::new();
    let mut ahead = 0u32;
    let mut git_known = false;
    for (_, status) in statuses {
        git_known = true;
        ahead = ahead.saturating_add(status.ahead);
        for file in &status.files {
            if !file.path.trim().is_empty() && !files.contains(&file.path) {
                files.push(file.path.clone());
            }
        }
    }
    files.sort();
    CleanupPreview {
        session_count: tree.total_count(),
        sub_session_count: tree.descendants.len(),
        tree,
        running,
        uncommitted_files: files,
        unpushed_commits: ahead,
        git_known,
    }
}

/// Reads git status for each unique repository containing a selected session.
pub fn collect_git_risk(roots: &[Session]) -> Vec<(String, rchamber_git::Status)> {
    let mut seen: HashSet<std::path::PathBuf> = HashSet::new();
    let mut statuses = Vec::new();
    for session in roots {
        let Some(directory) = session.directory() else {
            continue;
        };
        let Some(repo) = rchamber_git::discover(Path::new(directory)) else {
            continue;
        };
        if !seen.insert(repo.clone()) {
            continue;
        }
        if let Ok(status) = rchamber_git::status(&repo) {
            statuses.push((repo.to_string_lossy().into_owned(), status));
        }
    }
    statuses
}

/// Builds a preview for the selected root sessions using live git status.
pub fn preview_for(roots: &[Session], all: &[Session]) -> CleanupPreview {
    let statuses = collect_git_risk(roots);
    build_cleanup_preview(roots, all, &statuses)
}

#[derive(Clone, Debug)]
pub struct CleanupConfirm {
    pub action: CleanupAction,
    pub preview: CleanupPreview,
}

pub fn show(ctx: &Context, app: &mut RustChamber) {
    if app.ui.overview_open {
        overview_modal(ctx, app);
    }
    if app.ui.overview_confirm.is_some() {
        confirm_modal(ctx, app);
    }
}

fn overview_modal(ctx: &Context, app: &mut RustChamber) {
    let p = app.palette.clone();
    let id = egui::Id::unique("overview-modal");
    let mut close = false;
    let mut open_session: Option<String> = None;
    let mut mark_done: Option<String> = None;
    let mut start_cleanup: Option<CleanupAction> = None;
    let sessions: Vec<Session> = app
        .model
        .sorted_sessions()
        .into_iter()
        .filter(|session| session.parent_id.is_none() && session.time.archived.is_none())
        .cloned()
        .collect();
    let mut buckets: [(Bucket, Vec<Session>); 3] = [
        (Bucket::NeedsYou, Vec::new()),
        (Bucket::Running, Vec::new()),
        (Bucket::LooksDone, Vec::new()),
    ];
    for session in &sessions {
        let bucket = bucket_for(app, session);
        let slot = match bucket {
            Bucket::NeedsYou => &mut buckets[0].1,
            Bucket::Running => &mut buckets[1].1,
            Bucket::LooksDone => &mut buckets[2].1,
        };
        slot.push(session.clone());
    }
    let needs_count = buckets[0].1.len();
    let selected_ids: Vec<String> = app
        .ui
        .overview_selected
        .iter()
        .filter(|id| buckets[2].1.iter().any(|session| session.id == **id))
        .cloned()
        .collect();

    let outcome = crate::overlay::Modal::new(id, "Overview")
        .width(720.0)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new("Overview")
                            .font(theme::font_semibold(17.0))
                            .color(p.fg),
                    );
                    ui.label(
                        RichText::new("Sessions that need you, are running, or look done.")
                            .font(theme::font(theme::TEXT_META))
                            .color(p.fg_muted),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    if crate::widgets::ghost_button(ui, "Close", Some(Icon::Close), &p).clicked() {
                        close = true;
                    }
                });
            });
            ui.add_space(4.0);
            if needs_count == 0 {
                ui.label(
                    RichText::new(NOTHING_NEEDS_YOU)
                        .font(theme::font_medium(theme::TEXT_UI_LABEL))
                        .color(p.fg_muted),
                );
            }
            if sessions.is_empty() {
                ui.add_space(16.0);
                ui.vertical_centered(|ui| {
                    ui.label(
                        RichText::new(NOTHING_NEEDS_YOU)
                            .font(theme::font_medium(15.0))
                            .color(p.fg),
                    );
                    ui.label(
                        RichText::new(
                            "When a session needs a decision or looks finished, it will show up here.",
                        )
                        .font(theme::font(theme::TEXT_META))
                        .color(p.fg_muted),
                    );
                });
                ui.add_space(16.0);
                return;
            }
            ui.add_space(6.0);
            egui::ScrollArea::vertical()
                .id_salt("overview-scroll")
                .max_height(440.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    for (bucket, items) in &buckets {
                        if *bucket == Bucket::NeedsYou && items.is_empty() {
                            continue;
                        }
                        ui.add_space(4.0);
                        ui.horizontal(|ui| {
                            let (icon, tint) = match bucket {
                                Bucket::NeedsYou => (Icon::Shield, p.warning_text),
                                Bucket::Running => (Icon::CircleDot, p.primary),
                                Bucket::LooksDone => (Icon::CheckCheck, p.fg_muted),
                            };
                            let (rect, _) =
                                ui.allocate_exact_size(egui::Vec2::splat(14.0), egui::Sense::hover());
                            icons::paint(ui, icon, rect, tint);
                            ui.label(
                                RichText::new(format!("{} ({})", bucket.title(), items.len()))
                                    .font(theme::font_semibold(theme::TEXT_UI_LABEL))
                                    .color(p.fg),
                            );
                        });
                        ui.add_space(2.0);
                        if items.is_empty() {
                            ui.label(
                                RichText::new(match bucket {
                                    Bucket::Running => "Nothing is running.",
                                    Bucket::LooksDone => "No finished sessions to review.",
                                    Bucket::NeedsYou => NOTHING_NEEDS_YOU,
                                })
                                .font(theme::font(theme::TEXT_META))
                                .color(p.fg_muted),
                            );
                        }
                        for session in items {
                            let subtitle = match bucket {
                                Bucket::NeedsYou => "Waiting for your decision".to_string(),
                                Bucket::Running => "Working now".to_string(),
                                Bucket::LooksDone => "Idle and ready to review".to_string(),
                            };
                            ui.horizontal(|ui| {
                                if *bucket == Bucket::LooksDone {
                                    let mut checked =
                                        app.ui.overview_selected.contains(&session.id);
                                    let response = crate::widgets::checkbox(ui, &mut checked, &p);
                                    if response.clicked() {
                                        if checked {
                                            app.ui.overview_selected.insert(session.id.clone());
                                        } else {
                                            app.ui.overview_selected.remove(&session.id);
                                        }
                                    }
                                }
                                ui.vertical(|ui| {
                                    ui.label(
                                        RichText::new(session.title())
                                            .font(theme::font_medium(theme::TEXT_UI_LABEL))
                                            .color(p.fg),
                                    );
                                    ui.label(
                                        RichText::new(subtitle)
                                            .font(theme::font(theme::TEXT_MICRO))
                                            .color(p.fg_muted),
                                    );
                                });
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Center),
                                    |ui| {
                                        if *bucket == Bucket::LooksDone
                                            && crate::widgets::outline_button(
                                                ui,
                                                "Mark done",
                                                Some(Icon::Check),
                                                &p,
                                            )
                                            .clicked()
                                        {
                                            mark_done = Some(session.id.clone());
                                        }
                                        if crate::widgets::primary_button(
                                            ui,
                                            "Open",
                                            Some(Icon::ArrowUpRight),
                                            &p,
                                        )
                                        .clicked()
                                        {
                                            open_session = Some(session.id.clone());
                                        }
                                    },
                                );
                            });
                            crate::widgets::hline(ui, &p, 0.0);
                        }
                        ui.add_space(4.0);
                    }
                });
            if !selected_ids.is_empty() {
                ui.add_space(4.0);
                crate::widgets::hline(ui, &p, 0.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(format!(
                            "{} selected ({})",
                            selected_ids.len(),
                            selected_ids.len()
                        ))
                        .font(theme::font(theme::TEXT_META))
                        .color(p.fg_muted),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if crate::widgets::destructive_button(
                            ui,
                            "Delete…",
                            Some(Icon::Trash),
                            &p,
                        )
                        .clicked()
                        {
                            start_cleanup = Some(CleanupAction::Delete);
                        }
                        if crate::widgets::outline_button(
                            ui,
                            "Archive…",
                            Some(Icon::Archive),
                            &p,
                        )
                        .clicked()
                        {
                            start_cleanup = Some(CleanupAction::Archive);
                        }
                    });
                });
            }
        });
    if outcome.result.cancel_reason().is_some() || close {
        app.ui.overview_open = false;
        app.ui.overview_selected.clear();
        crate::overlay::forget(ctx, id);
    }
    if let Some(session_id) = open_session {
        app.ui.overview_open = false;
        crate::overlay::forget(ctx, id);
        app.open_session(session_id);
    }
    if let Some(session_id) = mark_done {
        app.model.set_work_local(&session_id, false);
        app.ui.overview_selected.remove(&session_id);
        app.backend.send(Action::SetSessionWork {
            id: session_id,
            work: false,
        });
    }
    if let Some(action) = start_cleanup {
        let roots: Vec<Session> = sessions
            .iter()
            .filter(|session| app.ui.overview_selected.contains(&session.id))
            .cloned()
            .collect();
        let preview = preview_for(&roots, &app.model.sessions);
        app.ui.overview_confirm = Some(CleanupConfirm { action, preview });
    }
}

fn confirm_modal(ctx: &Context, app: &mut RustChamber) {
    let Some(confirm) = app.ui.overview_confirm.clone() else {
        return;
    };
    let p = app.palette.clone();
    let id = egui::Id::unique("overview-cleanup-confirm");
    let preview = &confirm.preview;
    let action = confirm.action;
    let mut confirm_click = false;
    let mut cancel = false;
    let title = match action {
        CleanupAction::Archive => "Archive sessions?",
        CleanupAction::Delete => "Delete sessions permanently?",
    };
    let outcome = crate::overlay::Modal::new(id, title)
        .width(520.0)
        .show(ctx, |ui| {
            ui.label(
                RichText::new(title)
                    .font(theme::font_semibold(15.0))
                    .color(p.fg),
            );
            ui.add_space(4.0);
            let count_line = if preview.sub_session_count > 0 {
                format!(
                    "This will {} {} sessions, including {} sub-sessions.",
                    action.verb().to_lowercase(),
                    preview.session_count,
                    preview.sub_session_count
                )
            } else {
                format!(
                    "This will {} {} session{}.",
                    action.verb().to_lowercase(),
                    preview.session_count,
                    if preview.session_count == 1 { "" } else { "s" }
                )
            };
            ui.label(
                RichText::new(count_line)
                    .font(theme::font(theme::TEXT_UI_LABEL))
                    .color(p.fg),
            );
            if preview.blocked() {
                ui.add_space(4.0);
                ui.label(
                    RichText::new(format!(
                        "Cannot continue: {} still running. Wait for it to finish or stop it first.",
                        preview.running.join(", ")
                    ))
                    .font(theme::font_medium(theme::TEXT_UI_LABEL))
                    .color(p.warning_text),
                );
            }
            ui.add_space(6.0);
            ui.label(
                RichText::new("What you could lose")
                    .font(theme::font_semibold(theme::TEXT_UI_LABEL))
                    .color(p.fg),
            );
            if preview.git_known {
                if preview.uncommitted_files.is_empty() {
                    ui.label(
                        RichText::new("No uncommitted files detected.")
                            .font(theme::font(theme::TEXT_META))
                            .color(p.fg_muted),
                    );
                } else {
                    ui.label(
                        RichText::new(format!(
                            "Uncommitted files ({})",
                            preview.uncommitted_files.len()
                        ))
                        .font(theme::font_medium(theme::TEXT_META))
                        .color(p.warning_text),
                    );
                    for file in preview.uncommitted_files.iter().take(8) {
                        ui.label(
                            RichText::new(format!("  {file}"))
                                .font(theme::font_mono(theme::TEXT_MICRO))
                                .color(p.fg_muted),
                        );
                    }
                    if preview.uncommitted_files.len() > 8 {
                        ui.label(
                            RichText::new(format!(
                                "  +{} more",
                                preview.uncommitted_files.len() - 8
                            ))
                            .font(theme::font(theme::TEXT_MICRO))
                            .color(p.fg_muted),
                        );
                    }
                }
                if preview.unpushed_commits > 0 {
                    ui.label(
                        RichText::new(format!(
                            "Unpushed commits: {}",
                            preview.unpushed_commits
                        ))
                        .font(theme::font_medium(theme::TEXT_META))
                        .color(p.warning_text),
                    );
                } else {
                    ui.label(
                        RichText::new("No unpushed commits detected.")
                            .font(theme::font(theme::TEXT_META))
                            .color(p.fg_muted),
                    );
                }
            } else {
                ui.label(
                    RichText::new(
                        "Git changes could not be checked for the selected folders.",
                    )
                    .font(theme::font(theme::TEXT_META))
                    .color(p.fg_muted),
                );
            }
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                let blocked = preview.blocked();
                match action {
                    CleanupAction::Archive => {
                        let response = crate::widgets::button_ex(
                            ui,
                            "Archive",
                            Some(Icon::Archive),
                            crate::widgets::ButtonVariant::Primary,
                            crate::widgets::ButtonSize::App,
                            !blocked,
                            &p,
                        );
                        if response.clicked() {
                            confirm_click = true;
                        }
                    }
                    CleanupAction::Delete => {
                        let response = crate::widgets::button_ex(
                            ui,
                            "Delete permanently",
                            Some(Icon::Trash),
                            crate::widgets::ButtonVariant::Destructive,
                            crate::widgets::ButtonSize::App,
                            !blocked,
                            &p,
                        );
                        if response.clicked() {
                            confirm_click = true;
                        }
                    }
                }
                if crate::widgets::ghost_button(ui, "Cancel", None, &p).clicked() {
                    cancel = true;
                }
            });
        });
    if outcome.result.cancel_reason().is_some() || cancel {
        app.ui.overview_confirm = None;
        crate::overlay::forget(ctx, id);
        return;
    }
    if confirm_click && !preview.blocked() {
        let ids = preview.tree.all_ids();
        let count = ids.len();
        match action {
            CleanupAction::Archive => {
                app.backend.send(Action::ArchiveSessions {
                    ids,
                    archived: true,
                });
                app.model.toast(
                    ToastKind::Success,
                    format!(
                        "Archived {count} session{}",
                        if count == 1 { "" } else { "s" }
                    ),
                );
            }
            CleanupAction::Delete => {
                app.backend.send(Action::DeleteSessions(ids));
                app.model.toast(
                    ToastKind::Success,
                    format!(
                        "Deleted {count} session{}",
                        if count == 1 { "" } else { "s" }
                    ),
                );
            }
        }
        app.ui.overview_confirm = None;
        app.ui.overview_selected.clear();
        crate::overlay::forget(ctx, id);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rchamber_api::models::{LocationRef, SessionTime};

    fn session(id: &str, parent: Option<&str>, busy: bool, directory: &str) -> Session {
        Session {
            id: id.into(),
            parent_id: parent.map(str::to_string),
            project_id: "p1".into(),
            slug: None,
            agent: None,
            model: None,
            cost: 0.0,
            tokens: Default::default(),
            outcome: None,
            permissions: None,
            time: SessionTime {
                created: 0.0,
                updated: 10.0,
                busy: busy.then_some(20.0),
                idle: (!busy).then_some(10.0),
                viewed: None,
                archived: None,
            },
            title: Some(id.into()),
            subpath: None,
            metadata: None,
            revert: None,
            location: Some(LocationRef {
                directory: directory.into(),
            }),
            fork: None,
        }
    }

    fn file(path: &str) -> rchamber_git::FileStatus {
        rchamber_git::FileStatus {
            path: path.into(),
            index: '.',
            worktree: 'M',
            staged: false,
            additions: 0,
            deletions: 0,
        }
    }

    #[test]
    fn pending_permission_or_question_lands_in_needs_you() {
        let idle = session("ses_1", None, false, "/repo");
        let permission = SessionSignals {
            pending_permission: true,
            ..Default::default()
        };
        assert_eq!(classify(&idle, &permission), Bucket::NeedsYou);
        let question = SessionSignals {
            pending_question: true,
            running: true,
            ..Default::default()
        };
        assert_eq!(
            classify(&idle, &question),
            Bucket::NeedsYou,
            "a pending question takes precedence over running"
        );
    }

    #[test]
    fn running_and_queued_land_in_running() {
        let idle = session("ses_1", None, false, "/repo");
        let running = SessionSignals {
            running: true,
            ..Default::default()
        };
        assert_eq!(classify(&idle, &running), Bucket::Running);
        let queued = SessionSignals {
            queued: true,
            ..Default::default()
        };
        assert_eq!(classify(&idle, &queued), Bucket::Running);
        let busy_session = session("ses_2", None, true, "/repo");
        assert_eq!(
            classify(&busy_session, &SessionSignals::default()),
            Bucket::Running
        );
    }

    #[test]
    fn idle_in_progress_or_clean_lands_in_looks_done() {
        let idle = session("ses_1", None, false, "/repo");
        let in_progress = SessionSignals {
            in_progress: true,
            ..Default::default()
        };
        assert_eq!(classify(&idle, &in_progress), Bucket::LooksDone);
        let clean = SessionSignals {
            clean: true,
            ..Default::default()
        };
        assert_eq!(classify(&idle, &clean), Bucket::LooksDone);
    }

    #[test]
    fn cleanup_preview_counts_sub_sessions_and_lists_git_loss() {
        let all = vec![
            session("root", None, false, "/repo"),
            session("child", Some("root"), false, "/repo"),
            session("grandchild", Some("child"), false, "/repo"),
            session("other", None, false, "/repo"),
        ];
        let roots = vec![all[0].clone()];
        let status = rchamber_git::Status {
            branch: Some("main".into()),
            upstream: Some("origin/main".into()),
            ahead: 2,
            behind: 0,
            files: vec![file("src/main.rs"), file("notes.txt")],
        };
        let preview = build_cleanup_preview(&roots, &all, &[("repo".into(), status)]);
        assert_eq!(preview.session_count, 3);
        assert_eq!(preview.sub_session_count, 2);
        assert_eq!(preview.tree.roots, vec!["root"]);
        assert_eq!(preview.tree.descendants, vec!["child", "grandchild"]);
        assert!(!preview.blocked());
        assert!(preview.git_known);
        assert_eq!(preview.uncommitted_files, vec!["notes.txt", "src/main.rs"]);
        assert_eq!(preview.unpushed_commits, 2);
    }

    #[test]
    fn cleanup_preview_refuses_while_a_session_or_sub_session_is_running() {
        let all = vec![
            session("root", None, false, "/repo"),
            session("child", Some("root"), true, "/repo"),
        ];
        let roots = vec![all[0].clone()];
        let preview = build_cleanup_preview(&roots, &all, &[]);
        assert!(preview.blocked());
        assert_eq!(preview.running, vec!["child"]);
        assert!(!preview.git_known);
        assert!(preview.uncommitted_files.is_empty());
        assert_eq!(preview.unpushed_commits, 0);
    }
}

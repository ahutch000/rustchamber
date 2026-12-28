//! Scheduled tasks: list dialog, editor dialog and loop-file approval.
//!
//! Tasks run only while RustChamber is open; the backend owns the timer,
//! lease, store and execution. This module is a thin keyboard-accessible view
//! over the backend actions and the pure helpers in
//! `rchamber_app::scheduled`.

use std::sync::atomic::{AtomicU64, Ordering};

use eframe::egui::{self, Context, RichText, ScrollArea, Ui};
use rchamber_api::models::ModelRef;
use rchamber_app::scheduled::{
    self, LoopFile, Schedule, ScheduledRun, ScheduledTask, TaskMode, TaskRunStatus,
};
use rchamber_app::{Action, ToastKind};

use crate::app::RustChamber;
use crate::icons::{self, Icon};
use crate::theme::{self, Palette};
use crate::widgets;

static EDITOR_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Default)]
pub struct ScheduleUi {
    pub dialog_open: bool,
    pub editor: Option<TaskEditor>,
    pub confirm_delete: Option<String>,
    /// Loop files discovered for `loops_for`.
    pub loops: Vec<LoopFile>,
    pub loops_for: Option<String>,
    pub loops_refreshed_at: u128,
}

#[derive(Clone, Debug)]
pub struct TaskEditor {
    pub key: u64,
    pub id: String,
    pub name: String,
    pub project: String,
    pub schedule_kind: usize,
    pub times: String,
    pub weekdays: [bool; 7],
    pub date: String,
    pub time: String,
    pub cron: String,
    pub timezone: String,
    pub prompt: String,
    pub mode_existing: bool,
    pub target: String,
    pub target_query: String,
    pub model_key: String,
    pub agent: String,
    pub enabled: bool,
    pub run_as_goal: bool,
    pub token_budget: String,
    pub worktree: bool,
    pub worktree_base: String,
    pub check_command: String,
    pub skip_unchanged: bool,
    pub source: Option<String>,
    pub loop_sha256: Option<String>,
    pub existing: Option<ScheduledTask>,
    preview_key: Option<String>,
    preview: Vec<String>,
}

fn parse_times(text: &str) -> Vec<String> {
    text.split(|ch: char| ch == ',' || ch.is_whitespace())
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_string)
        .collect()
}

impl TaskEditor {
    fn new(project: String) -> Self {
        Self {
            key: EDITOR_SEQ.fetch_add(1, Ordering::Relaxed),
            id: String::new(),
            name: String::new(),
            project,
            schedule_kind: 0,
            times: "09:00".into(),
            weekdays: [true, false, false, false, false, false, false],
            date: String::new(),
            time: "09:00".into(),
            cron: "0 9 * * *".into(),
            timezone: "local".into(),
            prompt: String::new(),
            mode_existing: false,
            target: String::new(),
            target_query: String::new(),
            model_key: String::new(),
            agent: String::new(),
            enabled: true,
            run_as_goal: false,
            token_budget: String::new(),
            worktree: false,
            worktree_base: String::new(),
            check_command: String::new(),
            skip_unchanged: false,
            source: None,
            loop_sha256: None,
            existing: None,
            preview_key: None,
            preview: Vec::new(),
        }
    }

    fn from_task(task: &ScheduledTask, fallback_project: String) -> Self {
        let mut editor = Self::new(
            task.project
                .clone()
                .filter(|value| !value.trim().is_empty())
                .unwrap_or(fallback_project),
        );
        editor.id = task.id.clone();
        editor.name = task.name.clone();
        editor.timezone = task.timezone.clone();
        editor.prompt = task.prompt.clone();
        match &task.schedule {
            Schedule::Daily { times } => {
                editor.schedule_kind = 0;
                editor.times = times.join(", ");
            }
            Schedule::Weekly { weekdays, times } => {
                editor.schedule_kind = 1;
                editor.times = times.join(", ");
                let mut flags = [false; 7];
                for day in weekdays {
                    if let Some(slot) = flags.get_mut(*day as usize) {
                        *slot = true;
                    }
                }
                editor.weekdays = flags;
            }
            Schedule::Once { date, time } => {
                editor.schedule_kind = 2;
                editor.date = date.clone();
                editor.time = time.clone();
            }
            Schedule::Cron { expression } => {
                editor.schedule_kind = 3;
                editor.cron = expression.clone();
            }
        }
        if let TaskMode::Existing { target } = &task.mode {
            editor.mode_existing = true;
            editor.target = target.clone();
        }
        editor.model_key = task.model.as_ref().map(ModelRef::key).unwrap_or_default();
        editor.agent = task.agent.clone().unwrap_or_default();
        editor.enabled = task.enabled;
        editor.run_as_goal = task.run_as_goal;
        editor.token_budget = task
            .token_budget
            .map(|budget| budget.to_string())
            .unwrap_or_default();
        editor.worktree = task.worktree;
        editor.worktree_base = task.worktree_base.clone().unwrap_or_default();
        editor.check_command = task.check_command.clone().unwrap_or_default();
        editor.skip_unchanged = task.skip_unchanged;
        editor.source = task.source.clone();
        editor.loop_sha256 = task.loop_sha256.clone();
        editor.existing = Some(task.clone());
        editor
    }

    fn from_loop(file: &LoopFile, project: String) -> Self {
        let mut task = ScheduledTask {
            id: String::new(),
            project: Some(project.clone()),
            ..ScheduledTask::default()
        };
        scheduled::sync_task_from_loop(&mut task, file);
        let mut editor = Self::from_task(&task, project);
        // A new task from a loop has no runtime state yet.
        editor.existing = None;
        editor.id = String::new();
        editor
    }

    pub fn schedule(&self) -> Schedule {
        match self.schedule_kind {
            0 => Schedule::Daily {
                times: parse_times(&self.times),
            },
            1 => Schedule::Weekly {
                weekdays: self
                    .weekdays
                    .iter()
                    .enumerate()
                    .filter_map(|(day, on)| on.then_some(day as u8))
                    .collect(),
                times: parse_times(&self.times),
            },
            2 => Schedule::Once {
                date: self.date.trim().to_string(),
                time: self.time.trim().to_string(),
            },
            _ => Schedule::Cron {
                expression: self.cron.trim().to_string(),
            },
        }
    }

    pub fn to_task(&self) -> ScheduledTask {
        let mut task = self.existing.clone().unwrap_or_default();
        task.id = self.id.clone();
        task.name = self.name.trim().to_string();
        task.project = Some(self.project.trim().to_string()).filter(|value| !value.is_empty());
        task.schedule = self.schedule();
        task.timezone = self.timezone.trim().to_string();
        task.prompt = self.prompt.clone();
        task.mode = if self.mode_existing {
            TaskMode::Existing {
                target: self.target.clone(),
            }
        } else {
            TaskMode::New
        };
        task.model = None;
        task.agent = Some(self.agent.trim().to_string()).filter(|value| !value.is_empty());
        task.enabled = self.enabled;
        task.run_as_goal = self.run_as_goal;
        task.token_budget = self
            .token_budget
            .trim()
            .parse::<u64>()
            .ok()
            .filter(|budget| *budget > 0);
        task.worktree = self.worktree;
        task.worktree_base =
            Some(self.worktree_base.trim().to_string()).filter(|value| !value.is_empty());
        task.check_command =
            Some(self.check_command.trim().to_string()).filter(|value| !value.is_empty());
        task.skip_unchanged = self.skip_unchanged;
        task.source = self.source.clone();
        task.loop_sha256 = self.loop_sha256.clone();
        task
    }

    fn errors(&self, app: &RustChamber) -> Vec<String> {
        let mut errors = Vec::new();
        if !self.token_budget.trim().is_empty() && self.token_budget.trim().parse::<u64>().is_err()
        {
            errors.push("Token budget must be a whole number.".to_string());
        }
        let task = self.to_task();
        errors.extend(scheduled::validate_task(&task));
        if let Some(source) = self.source.as_deref() {
            let current = scheduled::loop_sha256(source);
            match current {
                Some(sha) if self.loop_sha256.as_deref() == Some(sha.as_str()) => {
                    if !app
                        .model
                        .scheduled
                        .loops
                        .iter()
                        .any(|approval| approval.path == source && approval.sha256 == sha)
                    {
                        errors.push("Approve the loop file before saving this task.".to_string());
                    }
                }
                _ => errors.push(
                    "The loop file changed on disk. Review and approve the current file."
                        .to_string(),
                ),
            }
        }
        errors
    }

    fn selected_model(&self, app: &RustChamber) -> Option<ModelRef> {
        if self.model_key.trim().is_empty() {
            return None;
        }
        model_options(app)
            .into_iter()
            .find(|(key, _)| *key == self.model_key)
            .map(|(_, model)| model)
    }

    fn refresh_preview(&mut self, app: &RustChamber) {
        let mut task = self.to_task();
        if let Some(model) = self.selected_model(app) {
            task.model = Some(model);
        }
        let key = format!(
            "{:?}|{}|{}",
            task.schedule, task.timezone, self.schedule_kind
        );
        if self.preview_key.as_deref() == Some(key.as_str()) {
            return;
        }
        let now = rchamber_app::now_ms() as i64;
        let runs = scheduled::next_runs(&task, now, 5);
        self.preview = runs.into_iter().map(scheduled::format_run_time).collect();
        self.preview_key = Some(key);
    }
}

fn model_options(app: &RustChamber) -> Vec<(String, ModelRef)> {
    rchamber_app::walkthrough::enabled_model_options(
        &app.model.models,
        &app.settings.hidden_providers,
    )
    .into_iter()
    .map(|(reference, _label)| {
        let key = reference.key();
        (key, reference)
    })
    .collect()
}

fn model_select_options(app: &RustChamber) -> Vec<(String, String)> {
    let mut options = vec![(String::new(), "Session default".to_string())];
    for (reference, label) in rchamber_app::walkthrough::enabled_model_options(
        &app.model.models,
        &app.settings.hidden_providers,
    ) {
        options.push((reference.key(), label));
    }
    options
}

fn refresh_loops(app: &mut RustChamber) {
    let directory = app.workspace_directory();
    let now = rchamber_app::now_ms() as u128;
    app.ui.schedule.loops = scheduled::discover_loops(Some(directory.as_str()));
    app.ui.schedule.loops_for = Some(directory);
    app.ui.schedule.loops_refreshed_at = now;
}

pub fn open_list(app: &mut RustChamber) {
    refresh_loops(app);
    app.ui.schedule.confirm_delete = None;
    app.ui.schedule.dialog_open = true;
}

pub fn open_new(app: &mut RustChamber) {
    refresh_loops(app);
    app.ui.schedule.dialog_open = true;
    let mut editor = TaskEditor::new(app.workspace_directory());
    if let Some(project) = app.model.workspace.clone() {
        editor.project = project;
    }
    app.ui.schedule.editor = Some(editor);
}

pub fn open_edit(app: &mut RustChamber, id: &str) {
    refresh_loops(app);
    let Some(task) = app.model.scheduled.tasks.iter().find(|task| task.id == id) else {
        app.model
            .toast(ToastKind::Warning, "That scheduled task no longer exists.");
        return;
    };
    let fallback = app.workspace_directory();
    app.ui.schedule.dialog_open = true;
    app.ui.schedule.editor = Some(TaskEditor::from_task(task, fallback));
}

fn open_loop_task(app: &mut RustChamber, path: &str) {
    refresh_loops(app);
    let Some(file) = app
        .ui
        .schedule
        .loops
        .iter()
        .find(|file| file.path == path)
        .cloned()
    else {
        app.model
            .toast(ToastKind::Warning, "That loop file is gone.");
        return;
    };
    let existing = app
        .model
        .scheduled
        .tasks
        .iter()
        .find(|task| task.source.as_deref() == Some(path))
        .cloned();
    let project = app.workspace_directory();
    let mut editor = match existing {
        Some(task) => TaskEditor::from_task(&task, project.clone()),
        None => TaskEditor::from_loop(&file, project.clone()),
    };
    // Always sync read-only loop fields from the current file on disk.
    let mut synced = editor.to_task();
    scheduled::sync_task_from_loop(&mut synced, &file);
    editor.name = synced.name.clone();
    editor.prompt = synced.prompt.clone();
    editor.check_command = synced.check_command.clone().unwrap_or_default();
    editor.skip_unchanged = synced.skip_unchanged;
    editor.loop_sha256 = Some(file.sha256.clone());
    editor.timezone = synced.timezone.clone();
    if file.schedule.is_some()
        && let Ok(schedule) =
            scheduled::parse_schedule_text(file.schedule.as_deref().unwrap_or("daily 09:00"))
    {
        let temp = TaskEditor::from_task(
            &ScheduledTask {
                schedule,
                ..ScheduledTask::default()
            },
            project,
        );
        editor.schedule_kind = temp.schedule_kind;
        editor.times = temp.times;
        editor.weekdays = temp.weekdays;
        editor.date = temp.date;
        editor.time = temp.time;
        editor.cron = temp.cron;
    }
    app.ui.schedule.dialog_open = true;
    app.ui.schedule.editor = Some(editor);
}

fn status_chip(p: &Palette, status: TaskRunStatus) -> (String, Icon, egui::Color32) {
    match status {
        TaskRunStatus::Idle => ("Idle".into(), Icon::Circle, p.fg_muted),
        TaskRunStatus::Running => ("Running".into(), Icon::Refresh, p.primary),
        TaskRunStatus::Queued => ("Queued".into(), Icon::Clock, p.primary),
        TaskRunStatus::Success => ("Success".into(), Icon::Check, p.green),
        TaskRunStatus::Error => ("Error".into(), Icon::Warning, p.red),
        TaskRunStatus::Skipped => ("Skipped".into(), Icon::Info, p.fg_muted),
        TaskRunStatus::Cancelled => ("Cancelled".into(), Icon::Close, p.fg_muted),
    }
}

pub fn show(ctx: &Context, app: &mut RustChamber) {
    if app.ui.schedule.dialog_open && app.ui.schedule.editor.is_none() {
        list_modal(ctx, app);
    }
    if app.ui.schedule.editor.is_some() {
        editor_modal(ctx, app);
    }
}

/// Compact sidebar entry shown above session groups. Keyboard reachable and
/// always visible once at least one task exists, so scheduled work is never
/// hidden behind an icon-only affordance.
pub fn sidebar_entry(ui: &mut Ui, app: &mut RustChamber, p: &Palette) {
    let tasks = &app.model.scheduled.tasks;
    if tasks.is_empty() {
        return;
    }
    let enabled = tasks.iter().filter(|task| task.enabled).count();
    let now = rchamber_app::now_ms() as i64;
    let next = tasks
        .iter()
        .filter(|task| task.enabled)
        .filter_map(|task| scheduled::next_run_after(task, now))
        .min();
    let label = match next {
        Some(next) => {
            let full = scheduled::format_run_time(next);
            let short = full.get(5..).unwrap_or(&full);
            format!("{enabled} scheduled · next {short}")
        }
        None => format!("{enabled} scheduled · no upcoming run"),
    };
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.add_space(12.0);
        ui.label(
            RichText::new("SCHEDULED")
                .font(theme::font_semibold(theme::TEXT_MICRO))
                .color(p.fg_faint),
        );
    });
    ui.add_space(2.0);
    let width = ui.available_width() - 16.0;
    let (rect, response) =
        ui.allocate_exact_size(egui::vec2(width.max(80.0), 30.0), egui::Sense::click());
    widgets::pointer(ui, &response);
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::accesskit::Role::Button,
            true,
            format!("Scheduled tasks. {label}. Open the scheduled tasks dialog."),
        )
    });
    if response.hovered() || response.has_focus() {
        ui.painter()
            .rect_filled(rect, egui::CornerRadius::same(theme::radius::SM), p.hover);
    }
    icons::paint(
        ui,
        Icon::CalendarClock,
        egui::Rect::from_center_size(
            egui::Pos2::new(rect.left() + 14.0, rect.center().y),
            egui::Vec2::splat(14.0),
        ),
        p.fg_muted,
    );
    let short: String = label.chars().take(38).collect();
    ui.painter().text(
        egui::Pos2::new(rect.left() + 28.0, rect.center().y),
        egui::Align2::LEFT_CENTER,
        short,
        theme::font(theme::TEXT_UI_LABEL),
        p.fg,
    );
    if response.clicked() {
        open_list(app);
    }
    ui.add_space(4.0);
}

fn list_modal(ctx: &Context, app: &mut RustChamber) {
    let workspace = app.workspace_directory();
    if app.ui.schedule.loops_for.as_deref() != Some(workspace.as_str()) {
        refresh_loops(app);
    }
    let p = app.palette.clone();
    let id = egui::Id::unique("scheduled-tasks-modal");
    let tasks = app.model.scheduled.tasks.clone();
    let runs = app.model.scheduled.runs.clone();
    let loops = app.ui.schedule.loops.clone();
    let leader = app.model.scheduled.leader;
    let loaded = app.model.scheduled.loaded;
    let mut close = false;
    let mut new_task = false;
    let mut edit: Option<String> = None;
    let mut delete: Option<String> = None;
    let mut confirm_delete: Option<String> = None;
    let mut toggle: Option<(String, bool)> = None;
    let mut run_now: Option<String> = None;
    let mut cancel_queued: Option<String> = None;
    let mut open_session: Option<String> = None;
    let mut approve: Option<(String, String)> = None;
    let mut open_loop: Option<String> = None;
    let mut refresh = false;

    let outcome = crate::overlay::Modal::new(id, "Scheduled tasks")
        .width(760.0)
        .initial_focus(Some(egui::Id::unique("scheduled-new-task")))
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(
                        RichText::new("Scheduled tasks")
                            .font(theme::font_semibold(17.0))
                            .color(p.fg),
                    );
                    ui.label(
                        RichText::new(
                            "Saved prompts sent to a new or existing session on a schedule.",
                        )
                        .font(theme::font(theme::TEXT_META))
                        .color(p.fg_muted),
                    );
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
                    if widgets::ghost_button(ui, "Close", Some(Icon::Close), &p).clicked() {
                        close = true;
                    }
                    if widgets::ghost_button(ui, "Refresh loops", Some(Icon::Refresh), &p)
                        .on_hover_text("Read .agents/loops again from disk")
                        .clicked()
                    {
                        refresh = true;
                    }
                    if widgets::primary_button(ui, "New task", Some(Icon::Plus), &p).clicked() {
                        new_task = true;
                    }
                });
            });
            ui.add_space(2.0);
            egui::Frame::new()
                .fill(p.tag_bg)
                .corner_radius(theme::radius::MD)
                .inner_margin(egui::Margin::symmetric(10, 8))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        icons::paint(
                            ui,
                            Icon::Info,
                            egui::Rect::from_center_size(
                                ui.cursor().left_center() + egui::vec2(7.0, 0.0),
                                egui::Vec2::splat(13.0),
                            ),
                            p.fg_muted,
                        );
                        ui.add_space(18.0);
                        ui.label(
                            RichText::new(
                                "Tasks run only while RustChamber is open. Missed runs are marked skipped.",
                            )
                            .font(theme::font(theme::TEXT_META))
                            .color(p.fg_muted),
                        );
                    });
                    if loaded && !leader {
                        ui.label(
                            RichText::new(
                                "Another RustChamber window is running scheduled tasks. This window shows their state.",
                            )
                            .font(theme::font(theme::TEXT_META))
                            .color(p.warning_text),
                        );
                    }
                });
            ui.add_space(4.0);

            if tasks.is_empty() {
                ui.add_space(10.0);
                ui.label(
                    RichText::new("No scheduled tasks yet")
                        .font(theme::font_medium(15.0))
                        .color(p.fg),
                );
                ui.label(
                    RichText::new(
                        "Create a task to send a prompt on a schedule. Tasks run only while RustChamber is open; nothing runs in the background after you close the app.",
                    )
                    .font(theme::font(theme::TEXT_META))
                    .color(p.fg_muted),
                );
                ui.add_space(8.0);
                if widgets::primary_button(ui, "New task", Some(Icon::Plus), &p).clicked() {
                    new_task = true;
                }
            } else {
                ScrollArea::vertical()
                    .id_salt("scheduled-list-scroll")
                    .max_height(360.0)
                    .show(ui, |ui| {
                        for task in &tasks {
                            task_row(
                                ui,
                                app,
                                &p,
                                task,
                                &runs,
                                &mut edit,
                                &mut delete,
                                &mut confirm_delete,
                                &mut toggle,
                                &mut run_now,
                                &mut cancel_queued,
                                &mut open_session,
                                app.ui.schedule.confirm_delete.as_deref(),
                            );
                        }
                    });
            }

            ui.add_space(8.0);
            widgets::hline(ui, &p, 0.0);
            ui.add_space(6.0);
            ui.label(
                RichText::new("Loop files")
                    .font(theme::font_semibold(theme::TEXT_UI_LABEL))
                    .color(p.fg),
            );
            ui.label(
                RichText::new(
                    "Read-only Markdown prompts in .agents/loops (project) and ~/.agents/loops (global). A file is identified by its SHA-256; editing it requires approval again. Only the explicit check command is ever run.",
                )
                .font(theme::font(theme::TEXT_META))
                .color(p.fg_muted),
            );
            ui.add_space(4.0);
            if loops.is_empty() {
                ui.label(
                    RichText::new("No loop files found.")
                        .font(theme::font(theme::TEXT_META))
                        .color(p.fg_faint),
                );
            } else {
                ScrollArea::vertical()
                    .id_salt("scheduled-loops-scroll")
                    .max_height(180.0)
                    .show(ui, |ui| {
                        for file in &loops {
                            let approved = app.model.scheduled.loops.iter().any(|approval| {
                                approval.path == file.path && approval.sha256 == file.sha256
                            });
                            let has_task = app
                                .model
                                .scheduled
                                .tasks
                                .iter()
                                .any(|task| task.source.as_deref() == Some(file.path.as_str()));
                            egui::Frame::new()
                                .fill(p.card)
                                .stroke(egui::Stroke::new(theme::HAIRLINE, p.border))
                                .corner_radius(theme::radius::MD)
                                .inner_margin(egui::Margin::symmetric(10, 8))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.horizontal(|ui| {
                                        ui.label(
                                            RichText::new(&file.name)
                                                .font(theme::font_medium(theme::TEXT_UI_LABEL))
                                                .color(p.fg),
                                        );
                                        widgets::pill(
                                            ui,
                                            file.scope.label(),
                                            p.fg_muted,
                                            p.tag_bg,
                                            Some(Icon::Folder),
                                        );
                                        if approved {
                                            widgets::pill(
                                                ui,
                                                "Approved",
                                                p.green,
                                                p.tag_bg,
                                                Some(Icon::ShieldCheck),
                                            );
                                        } else {
                                            widgets::pill(
                                                ui,
                                                "Needs approval",
                                                p.warning_text,
                                                p.tag_bg,
                                                Some(Icon::Shield),
                                            );
                                        }
                                        ui.with_layout(
                                            egui::Layout::right_to_left(egui::Align::Center),
                                            |ui| {
                                                if widgets::button_ex(
                                                    ui,
                                                    if has_task { "Edit task" } else { "Create task" },
                                                    Some(Icon::Pencil),
                                                    widgets::ButtonVariant::Neutral,
                                                    widgets::ButtonSize::Xs,
                                                    true,
                                                    &p,
                                                )
                                                .clicked()
                                                {
                                                    open_loop = Some(file.path.clone());
                                                }
                                                if !approved
                                                    && widgets::button_ex(
                                                        ui,
                                                        "Approve",
                                                        Some(Icon::ShieldCheck),
                                                        widgets::ButtonVariant::Primary,
                                                        widgets::ButtonSize::Xs,
                                                        true,
                                                        &p,
                                                    )
                                                    .clicked()
                                                {
                                                    approve = Some((
                                                        file.path.clone(),
                                                        file.sha256.clone(),
                                                    ));
                                                }
                                            },
                                        );
                                    });
                                    let detail = format!(
                                        "{} · {} · check: {}",
                                        file.path,
                                        file.schedule.as_deref().unwrap_or("no schedule"),
                                        file.check.as_deref().unwrap_or("none")
                                    );
                                    ui.label(
                                        RichText::new(detail)
                                            .font(theme::font_mono(theme::TEXT_MICRO))
                                            .color(p.fg_muted),
                                    );
                                });
                            ui.add_space(4.0);
                        }
                    });
            }
        });
    if outcome.result.cancel_reason().is_some() {
        close = true;
    }
    if refresh {
        refresh_loops(app);
    }
    if let Some((path, sha)) = approve {
        app.backend.send(Action::ApproveLoop { path, sha256: sha });
    }
    if let Some(path) = open_loop {
        open_loop_task(app, &path);
    }
    if let Some((id, enabled)) = toggle {
        app.backend
            .send(Action::SetScheduledTaskEnabled { id, enabled });
    }
    if let Some(id) = run_now {
        app.backend.send(Action::RunScheduledTaskNow { id });
    }
    if let Some(id) = cancel_queued {
        app.backend.send(Action::CancelScheduledTaskQueued { id });
    }
    if confirm_delete.is_some() {
        app.ui.schedule.confirm_delete = confirm_delete;
    }
    if let Some(id) = delete {
        app.ui.schedule.confirm_delete = None;
        app.backend.send(Action::DeleteScheduledTask { id });
    }
    if let Some(session_id) = open_session {
        close = true;
        app.open_session(session_id);
    }
    if let Some(id) = edit {
        open_edit(app, &id);
    }
    if new_task {
        open_new(app);
    }
    if close {
        app.ui.schedule.dialog_open = false;
        app.ui.schedule.confirm_delete = None;
        crate::overlay::restore_focus(ctx, id);
    }
}

#[allow(clippy::too_many_arguments)]
fn task_row(
    ui: &mut Ui,
    app: &RustChamber,
    p: &Palette,
    task: &ScheduledTask,
    runs: &[ScheduledRun],
    edit: &mut Option<String>,
    delete: &mut Option<String>,
    confirm_delete: &mut Option<String>,
    toggle: &mut Option<(String, bool)>,
    run_now: &mut Option<String>,
    cancel_queued: &mut Option<String>,
    open_session: &mut Option<String>,
    confirming: Option<&str>,
) {
    let now = rchamber_app::now_ms() as i64;
    let next = if task.enabled && task.last_status != Some(TaskRunStatus::Running) {
        scheduled::next_run_after(task, now)
    } else {
        None
    };
    let last_run = runs
        .iter()
        .rev()
        .find(|run| run.task_id == task.id)
        .cloned();
    egui::Frame::new()
        .fill(p.card)
        .stroke(egui::Stroke::new(theme::HAIRLINE, p.border))
        .corner_radius(theme::radius::MD)
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let mut enabled = task.enabled;
                if widgets::checkbox_ex(ui, &mut enabled, false, true, p).changed() {
                    *toggle = Some((task.id.clone(), enabled));
                }
                ui.vertical(|ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(task.title())
                                .font(theme::font_semibold(theme::TEXT_UI_LABEL))
                                .color(if task.enabled { p.fg } else { p.fg_muted }),
                        );
                        if let Some(status) = task.last_status {
                            let (label, icon, color) = status_chip(p, status);
                            widgets::pill(ui, &label, color, p.tag_bg, Some(icon));
                        } else {
                            let (label, icon, color) = status_chip(p, TaskRunStatus::Idle);
                            widgets::pill(ui, &label, color, p.tag_bg, Some(icon));
                        }
                        if task.run_as_goal {
                            widgets::pill(ui, "Goal", p.primary, p.tag_bg, Some(Icon::Spark));
                        }
                        if task.worktree {
                            widgets::pill(
                                ui,
                                "Own worktree",
                                p.fg_muted,
                                p.tag_bg,
                                Some(Icon::Branch),
                            );
                        }
                        if task.source.is_some() {
                            widgets::pill(ui, "Loop", p.fg_muted, p.tag_bg, Some(Icon::File));
                        }
                    });
                    let mode = match &task.mode {
                        TaskMode::New => "New session".to_string(),
                        TaskMode::Existing { target } => {
                            let label = app.model.session_title(target).unwrap_or(target);
                            format!("Existing session · {label}")
                        }
                    };
                    ui.label(
                        RichText::new(format!(
                            "{} · {} · {}",
                            scheduled::schedule_summary(task),
                            task.timezone,
                            mode
                        ))
                        .font(theme::font(theme::TEXT_META))
                        .color(p.fg_muted),
                    );
                    let next_label = match next {
                        Some(next) if task.enabled => {
                            format!("Next: {}", scheduled::format_run_time(next))
                        }
                        _ if !task.enabled => "Paused".to_string(),
                        _ => "No upcoming run".to_string(),
                    };
                    let last_label = match &last_run {
                        Some(run) => format!(
                            "Last: {} · {}",
                            scheduled::format_run_time(run.started_at),
                            match run.trigger {
                                scheduled::RunTrigger::Manual => "run now",
                                scheduled::RunTrigger::Scheduled => "scheduled",
                            }
                        ),
                        None => "Last: never".to_string(),
                    };
                    ui.label(
                        RichText::new(format!("{next_label} · {last_label}"))
                            .font(theme::font(theme::TEXT_MICRO))
                            .color(p.fg_muted),
                    );
                    if let Some(message) = task
                        .last_message
                        .as_deref()
                        .or(task.last_error.as_deref())
                        .filter(|value| !value.trim().is_empty())
                    {
                        ui.label(
                            RichText::new(message)
                                .font(theme::font(theme::TEXT_MICRO))
                                .color(if task.last_status == Some(TaskRunStatus::Error) {
                                    p.red
                                } else {
                                    p.fg_muted
                                }),
                        );
                    }
                });
            });
            ui.add_space(4.0);
            ui.horizontal_wrapped(|ui| {
                let running = task.last_status == Some(TaskRunStatus::Running);
                if widgets::button_ex(
                    ui,
                    "Run now",
                    Some(Icon::Send),
                    widgets::ButtonVariant::Neutral,
                    widgets::ButtonSize::Xs,
                    !running,
                    p,
                )
                .clicked()
                {
                    *run_now = Some(task.id.clone());
                }
                if task.is_queued()
                    && widgets::button_ex(
                        ui,
                        "Remove from queue",
                        Some(Icon::Close),
                        widgets::ButtonVariant::Neutral,
                        widgets::ButtonSize::Xs,
                        true,
                        p,
                    )
                    .clicked()
                {
                    *cancel_queued = Some(task.id.clone());
                }
                if widgets::button_ex(
                    ui,
                    "Edit",
                    Some(Icon::Pencil),
                    widgets::ButtonVariant::Ghost,
                    widgets::ButtonSize::Xs,
                    true,
                    p,
                )
                .clicked()
                {
                    *edit = Some(task.id.clone());
                }
                if let Some(session_id) = task.last_session.clone()
                    && widgets::button_ex(
                        ui,
                        "Open last session",
                        Some(Icon::MessageSquare),
                        widgets::ButtonVariant::Ghost,
                        widgets::ButtonSize::Xs,
                        true,
                        p,
                    )
                    .clicked()
                {
                    *open_session = Some(session_id);
                }
                if confirming == Some(task.id.as_str()) {
                    if widgets::button_ex(
                        ui,
                        "Confirm delete",
                        Some(Icon::Trash),
                        widgets::ButtonVariant::Destructive,
                        widgets::ButtonSize::Xs,
                        true,
                        p,
                    )
                    .clicked()
                    {
                        *delete = Some(task.id.clone());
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
                        *confirm_delete = Some(String::new());
                    }
                } else if widgets::button_ex(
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
                    *confirm_delete = Some(task.id.clone());
                }
            });
        });
    ui.add_space(6.0);
}

fn weekday_labels() -> [&'static str; 7] {
    ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"]
}

fn editor_modal(ctx: &Context, app: &mut RustChamber) {
    let p = app.palette.clone();
    let Some(mut editor) = app.ui.schedule.editor.take() else {
        return;
    };
    let id = egui::Id::unique("scheduled-task-editor");
    editor.refresh_preview(app);
    let errors = editor.errors(app);
    let mut save = false;
    let mut cancel = false;
    let mut approve_loop: Option<(String, String)> = None;
    let mut close = false;

    let outcome = crate::overlay::Modal::new(
        id,
        if editor.id.is_empty() {
            "New scheduled task"
        } else {
            "Edit scheduled task"
        },
    )
    .width(680.0)
    .show(ctx, |ui| {
        ScrollArea::vertical()
            .id_salt("scheduled-editor-scroll")
            .max_height(520.0)
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new(if editor.id.is_empty() {
                            "New scheduled task"
                        } else {
                            "Edit scheduled task"
                        })
                        .font(theme::font_semibold(16.0))
                        .color(p.fg),
                    );
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if widgets::ghost_button(ui, "Close", Some(Icon::Close), &p).clicked() {
                            cancel = true;
                        }
                    });
                });
                let from_loop = editor.source.is_some();
                if let Some(source) = editor.source.clone() {
                    let approved = app.model.scheduled.loops.iter().any(|approval| {
                        approval.path == source
                            && Some(approval.sha256.as_str())
                                == editor.loop_sha256.as_deref()
                    });
                    let current = scheduled::loop_sha256(&source);
                    let changed = current
                        .as_deref()
                        .is_some_and(|sha| editor.loop_sha256.as_deref() != Some(sha));
                    egui::Frame::new()
                        .fill(p.tag_bg)
                        .corner_radius(theme::radius::MD)
                        .inner_margin(egui::Margin::symmetric(10, 8))
                        .show(ui, |ui| {
                            ui.label(
                                RichText::new(format!("Loop file (read-only): {source}"))
                                    .font(theme::font_medium(theme::TEXT_META))
                                    .color(p.fg),
                            );
                            let (label, icon, color) = if approved && !changed {
                                ("Approved".to_string(), Icon::ShieldCheck, p.green)
                            } else {
                                ("Needs approval".to_string(), Icon::Shield, p.warning_text)
                            };
                            ui.horizontal(|ui| {
                                widgets::pill(ui, &label, color, p.card, Some(icon));
                                if changed {
                                    ui.label(
                                        RichText::new("The file changed on disk.")
                                            .font(theme::font(theme::TEXT_META))
                                            .color(p.warning_text),
                                    );
                                    if let Some(sha) = current.clone()
                                        && widgets::button_ex(
                                            ui,
                                            "Reload and approve",
                                            Some(Icon::Refresh),
                                            widgets::ButtonVariant::Neutral,
                                            widgets::ButtonSize::Xs,
                                            true,
                                            &p,
                                        )
                                        .clicked()
                                    {
                                        approve_loop = Some((source.clone(), sha));
                                    }
                                } else if !approved
                                    && let Some(sha) = current.clone()
                                    && widgets::button_ex(
                                        ui,
                                        "Approve",
                                        Some(Icon::ShieldCheck),
                                        widgets::ButtonVariant::Primary,
                                        widgets::ButtonSize::Xs,
                                        true,
                                        &p,
                                    )
                                    .clicked()
                                {
                                    approve_loop = Some((source.clone(), sha));
                                }
                            });
                        });
                }

                if from_loop {
                    // Loop fields are read-only here; edit the file itself.
                    field_label(ui, &p, "Name");
                    read_only(ui, &p, &editor.name);
                    field_label(ui, &p, "Schedule");
                    read_only(
                        ui,
                        &p,
                        &format!(
                            "{} · {}",
                            scheduled::schedule_summary(&editor.to_task()),
                            editor.timezone
                        ),
                    );
                    field_label(ui, &p, "Prompt");
                    read_only(ui, &p, &editor.prompt);
                    field_label(ui, &p, "Run only if (check command)");
                    read_only(
                        ui,
                        &p,
                        if editor.check_command.trim().is_empty() {
                            "None"
                        } else {
                            editor.check_command.as_str()
                        },
                    );
                } else {
                    field_label(ui, &p, "Name");
                    widgets::text_field(
                        ui,
                        &mut editor.name,
                        "Nightly test sweep",
                        &p,
                        egui::Id::unique(("scheduled-editor-name", editor.key)),
                    );
                    field_label(ui, &p, "Project folder");
                    widgets::text_field(
                        ui,
                        &mut editor.project,
                        "Working folder for new sessions and checks",
                        &p,
                        egui::Id::unique(("scheduled-editor-project", editor.key)),
                    );
                }

                field_label(ui, &p, "Session mode");
                ui.horizontal(|ui| {
                    let mut new_session = !editor.mode_existing;
                    let mut existing = editor.mode_existing;
                    if ui.radio_value(&mut new_session, true, "New session").clicked() {
                        editor.mode_existing = false;
                    }
                    if ui.radio_value(&mut existing, true, "Existing session").clicked() {
                        editor.mode_existing = true;
                    }
                });
                if editor.mode_existing {
                    ui.label(
                        RichText::new(
                            "Waits in the message queue until the target session is idle. Cancelling the task removes it from the queue if it is still waiting.",
                        )
                        .font(theme::font(theme::TEXT_META))
                        .color(p.fg_muted),
                    );
                    widgets::text_field(
                        ui,
                        &mut editor.target_query,
                        "Search sessions by title",
                        &p,
                        egui::Id::unique(("scheduled-target-search", editor.key)),
                    );
                    let query = editor.target_query.trim().to_lowercase();
                    let sessions: Vec<(String, String, bool)> = app
                        .model
                        .sorted_sessions()
                        .into_iter()
                        .filter(|session| session.time.archived.is_none())
                        .filter(|session| {
                            query.is_empty()
                                || session.title().to_lowercase().contains(&query)
                                || session.id.to_lowercase().contains(&query)
                        })
                        .take(30)
                        .map(|session| {
                            (
                                session.id.clone(),
                                session.title().to_string(),
                                session.time.busy.is_some(),
                            )
                        })
                        .collect();
                    ScrollArea::vertical()
                        .id_salt(("scheduled-target-list", editor.key))
                        .max_height(120.0)
                        .show(ui, |ui| {
                            if sessions.is_empty() {
                                ui.label(
                                    RichText::new("No matching sessions.")
                                        .font(theme::font(theme::TEXT_META))
                                        .color(p.fg_faint),
                                );
                            }
                            for (session_id, title, busy) in sessions {
                                let selected = editor.target == session_id;
                                let label = if busy {
                                    format!("{title} · busy (will queue)")
                                } else {
                                    title
                                };
                                if ui
                                    .selectable_label(
                                        selected,
                                        RichText::new(label)
                                            .font(theme::font(theme::TEXT_UI_LABEL))
                                            .color(if selected { p.primary } else { p.fg }),
                                    )
                                    .on_hover_text(&session_id)
                                    .clicked()
                                {
                                    editor.target = session_id.clone();
                                }
                            }
                        });
                    if editor.target.is_empty() {
                        ui.label(
                            RichText::new("Pick a target session.")
                                .font(theme::font(theme::TEXT_META))
                                .color(p.warning_text),
                        );
                    } else {
                        ui.label(
                            RichText::new(format!(
                                "Target: {}",
                                app.model.session_title(&editor.target).unwrap_or(&editor.target)
                            ))
                            .font(theme::font(theme::TEXT_MICRO))
                            .color(p.fg_muted),
                        );
                    }
                }

                if !from_loop {
                    field_label(ui, &p, "Schedule");
                    ui.horizontal(|ui| {
                        for (index, label) in ["Daily", "Weekly", "Once", "Cron"].iter().enumerate() {
                            if widgets::chip(ui, label, None, editor.schedule_kind == index, &p)
                                .clicked()
                            {
                                editor.schedule_kind = index;
                            }
                        }
                    });
                    match editor.schedule_kind {
                        0 => {
                            widgets::text_field(
                                ui,
                                &mut editor.times,
                                "Times (HH:MM, comma separated)",
                                &p,
                                egui::Id::unique(("scheduled-times", editor.key)),
                            );
                        }
                        1 => {
                            ui.horizontal_wrapped(|ui| {
                                for (day, label) in weekday_labels().iter().enumerate() {
                                    let mut on = editor.weekdays[day];
                                    if widgets::checkbox_ex(ui, &mut on, false, true, &p).changed() {
                                        editor.weekdays[day] = on;
                                    }
                                    if ui
                                        .selectable_label(
                                            editor.weekdays[day],
                                            RichText::new(*label)
                                                .font(theme::font(theme::TEXT_META))
                                                .color(if editor.weekdays[day] {
                                                    p.primary
                                                } else {
                                                    p.fg_muted
                                                }),
                                        )
                                        .clicked()
                                    {
                                        editor.weekdays[day] = !editor.weekdays[day];
                                    }
                                }
                            });
                            widgets::text_field(
                                ui,
                                &mut editor.times,
                                "Times (HH:MM, comma separated)",
                                &p,
                                egui::Id::unique(("scheduled-weekly-times", editor.key)),
                            );
                        }
                        2 => {
                            ui.horizontal(|ui| {
                                widgets::text_field(
                                    ui,
                                    &mut editor.date,
                                    "Date (YYYY-MM-DD)",
                                    &p,
                                    egui::Id::unique(("scheduled-date", editor.key)),
                                );
                                widgets::text_field(
                                    ui,
                                    &mut editor.time,
                                    "Time (HH:MM)",
                                    &p,
                                    egui::Id::unique(("scheduled-time", editor.key)),
                                );
                            });
                        }
                        _ => {
                            widgets::text_field(
                                ui,
                                &mut editor.cron,
                                "Cron: minute hour day-of-month month day-of-week",
                                &p,
                                egui::Id::unique(("scheduled-cron", editor.key)),
                            );
                            ui.label(
                                RichText::new(
                                    "Five fields. Supports *, lists, ranges and steps, for example */15 9-17 * * mon-fri.",
                                )
                                .font(theme::font(theme::TEXT_META))
                                .color(p.fg_muted),
                            );
                        }
                    }
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new("Timezone")
                                .font(theme::font(theme::TEXT_META))
                                .color(p.fg_muted),
                        );
                        widgets::text_field(
                            ui,
                            &mut editor.timezone,
                            "local, UTC or UTC+HH:MM",
                            &p,
                            egui::Id::unique(("scheduled-tz", editor.key)),
                        );
                    });
                    let tz_label = scheduled::TimeZoneSpec::parse(&editor.timezone)
                        .map(|tz| tz.label())
                        .unwrap_or_else(|_| "Invalid timezone".to_string());
                    ui.label(
                        RichText::new(format!("Runs in: {tz_label}"))
                            .font(theme::font(theme::TEXT_MICRO))
                            .color(p.fg_muted),
                    );
                }
                let preview_label = if editor.preview.is_empty() {
                    "Next runs: none (check the schedule)".to_string()
                } else {
                    format!("Next runs: {}", editor.preview.join("  ·  "))
                };
                ui.label(
                    RichText::new(preview_label)
                        .font(theme::font(theme::TEXT_MICRO))
                        .color(p.fg_muted),
                );

                if !from_loop {
                    field_label(ui, &p, "Prompt");
                    widgets::textarea_ex(
                        ui,
                        &mut editor.prompt,
                        "What should the agent do?",
                        true,
                        &p,
                        egui::Id::unique(("scheduled-prompt", editor.key)),
                    );
                }

                field_label(ui, &p, "Model and agent");
                ui.horizontal(|ui| {
                    let options = model_select_options(app);
                    let label = options
                        .iter()
                        .find(|(key, _)| *key == editor.model_key)
                        .map(|(_, label)| label.clone())
                        .unwrap_or_else(|| "Session default".into());
                    widgets::select(ui, &mut editor.model_key, &options, &label, &p);
                });
                widgets::text_field(
                    ui,
                    &mut editor.agent,
                    "Agent (optional, blank uses the default agent)",
                    &p,
                    egui::Id::unique(("scheduled-agent", editor.key)),
                );

                field_label(ui, &p, "Goal");
                let mut run_as_goal = editor.run_as_goal;
                if widgets::checkbox_ex(ui, &mut run_as_goal, false, true, &p).changed() {
                    editor.run_as_goal = run_as_goal;
                }
                ui.label(
                    RichText::new("Run as goal: after the prompt is sent, an evaluator checks progress after each turn.")
                        .font(theme::font(theme::TEXT_META))
                        .color(p.fg_muted),
                );
                if editor.run_as_goal {
                    widgets::text_field(
                        ui,
                        &mut editor.token_budget,
                        "Token budget (default 100000)",
                        &p,
                        egui::Id::unique(("scheduled-budget", editor.key)),
                    );
                }

                field_label(ui, &p, "Worktree and check");
                let mut worktree = editor.worktree;
                if widgets::checkbox_ex(ui, &mut worktree, false, !editor.mode_existing, &p)
                    .changed()
                {
                    editor.worktree = worktree;
                }
                ui.label(
                    RichText::new("Run each run in a fresh worktree (new-session mode only)")
                        .font(theme::font(theme::TEXT_UI_LABEL))
                        .color(p.fg),
                );
                if editor.worktree {
                    widgets::text_field(
                        ui,
                        &mut editor.worktree_base,
                        "Base branch or commit (optional, blank uses HEAD)",
                        &p,
                        egui::Id::unique(("scheduled-worktree-base", editor.key)),
                    );
                }
                if from_loop {
                    let mut skip = editor.skip_unchanged;
                    if widgets::checkbox_ex(ui, &mut skip, false, true, &p).changed() {
                        editor.skip_unchanged = skip;
                    }
                    ui.label(
                        RichText::new("Skip when the check output has not changed since the last run")
                            .font(theme::font(theme::TEXT_META))
                            .color(p.fg_muted),
                    );
                } else {
                    widgets::text_field(
                        ui,
                        &mut editor.check_command,
                        "Run only if: check command (optional)",
                        &p,
                        egui::Id::unique(("scheduled-check", editor.key)),
                    );
                    let mut skip = editor.skip_unchanged;
                    if widgets::checkbox_ex(ui, &mut skip, false, true, &p).changed() {
                        editor.skip_unchanged = skip;
                    }
                    ui.label(
                        RichText::new(
                            "Only this explicit command is ever executed. Exit 1 or empty output skips the run; otherwise its output is appended to the prompt. Skip unchanged output skips when that output matches the last run.",
                        )
                        .font(theme::font(theme::TEXT_META))
                        .color(p.fg_muted),
                    );
                }

                let mut enabled = editor.enabled;
                if widgets::checkbox_ex(ui, &mut enabled, false, true, &p).changed() {
                    editor.enabled = enabled;
                }
                ui.label(
                    RichText::new("Enabled")
                        .font(theme::font(theme::TEXT_UI_LABEL))
                        .color(p.fg),
                );

                if !errors.is_empty() {
                    ui.add_space(4.0);
                    for error in &errors {
                        ui.horizontal(|ui| {
                            icons::paint(
                                ui,
                                Icon::Warning,
                                egui::Rect::from_center_size(
                                    ui.cursor().left_center() + egui::vec2(6.0, 0.0),
                                    egui::Vec2::splat(12.0),
                                ),
                                p.warning_text,
                            );
                            ui.add_space(16.0);
                            ui.label(
                                RichText::new(error)
                                    .font(theme::font(theme::TEXT_META))
                                    .color(p.warning_text),
                            );
                        });
                    }
                }
            });
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            let can_save = errors.is_empty();
            if widgets::button_ex(
                ui,
                "Save task",
                Some(Icon::Check),
                widgets::ButtonVariant::Primary,
                widgets::ButtonSize::Sm,
                can_save,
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
    if outcome.result.cancel_reason().is_some() {
        close = true;
    }
    if let Some((path, sha)) = approve_loop {
        app.backend.send(Action::ApproveLoop {
            path: path.clone(),
            sha256: sha.clone(),
        });
        if let Some(file) = scheduled::read_loop_file(&path)
            && file.sha256 == sha
        {
            let mut synced = editor.to_task();
            scheduled::sync_task_from_loop(&mut synced, &file);
            editor.name = synced.name.clone();
            editor.prompt = synced.prompt.clone();
            editor.check_command = synced.check_command.clone().unwrap_or_default();
            editor.skip_unchanged = synced.skip_unchanged;
            editor.timezone = synced.timezone.clone();
            editor.loop_sha256 = Some(file.sha256.clone());
            if let Some(text) = file.schedule.as_deref()
                && let Ok(schedule) = scheduled::parse_schedule_text(text)
            {
                let temp = TaskEditor::from_task(
                    &ScheduledTask {
                        schedule,
                        ..ScheduledTask::default()
                    },
                    editor.project.clone(),
                );
                editor.schedule_kind = temp.schedule_kind;
                editor.times = temp.times;
                editor.weekdays = temp.weekdays;
                editor.date = temp.date;
                editor.time = temp.time;
                editor.cron = temp.cron;
            }
        } else {
            editor.loop_sha256 = Some(sha);
        }
        editor.preview_key = None;
    }
    if save && errors.is_empty() {
        let mut task = editor.to_task();
        if let Some(model) = editor.selected_model(app) {
            task.model = Some(model);
        }
        app.backend.send(Action::SaveScheduledTask {
            task: Box::new(task),
        });
        app.ui.schedule.editor = None;
        crate::overlay::restore_focus(ctx, id);
        return;
    }
    if cancel || close {
        app.ui.schedule.editor = None;
        crate::overlay::restore_focus(ctx, id);
        return;
    }
    editor.refresh_preview(app);
    app.ui.schedule.editor = Some(editor);
}

fn field_label(ui: &mut Ui, p: &Palette, text: &str) {
    ui.add_space(4.0);
    ui.label(
        RichText::new(text)
            .font(theme::font_medium(theme::TEXT_META))
            .color(p.fg_muted),
    );
}

fn read_only(ui: &mut Ui, p: &Palette, text: &str) {
    egui::Frame::new()
        .fill(p.field_fill())
        .stroke(egui::Stroke::new(theme::HAIRLINE, p.border))
        .corner_radius(theme::radius::MD)
        .inner_margin(egui::Margin::symmetric(10, 7))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(
                RichText::new(text)
                    .font(theme::font(theme::TEXT_UI_LABEL))
                    .color(if text.trim().is_empty() {
                        p.fg_faint
                    } else {
                        p.fg
                    }),
            );
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times_parse_handles_spaces_and_commas() {
        assert_eq!(parse_times("09:00, 17:30"), vec!["09:00", "17:30"]);
        assert_eq!(parse_times("  09:00   17:30 "), vec!["09:00", "17:30"]);
        assert!(parse_times("  ").is_empty());
    }

    #[test]
    fn editor_round_trips_a_task() {
        let mut editor = TaskEditor::new("/repo".into());
        editor.name = "Nightly".into();
        editor.prompt = "Run tests".into();
        editor.schedule_kind = 1;
        editor.weekdays = [true, false, true, false, true, false, false];
        editor.times = "09:00, 17:00".into();
        editor.timezone = "UTC".into();
        editor.run_as_goal = true;
        editor.token_budget = "5000".into();
        editor.check_command = "cargo test -q".into();
        editor.skip_unchanged = true;
        editor.worktree = true;
        let task = editor.to_task();
        assert_eq!(
            task.schedule,
            Schedule::Weekly {
                weekdays: vec![0, 2, 4],
                times: vec!["09:00".into(), "17:00".into()]
            }
        );
        assert_eq!(task.token_budget, Some(5000));
        assert_eq!(task.check_command.as_deref(), Some("cargo test -q"));
        assert!(task.skip_unchanged);
        assert!(task.worktree);
        let back = TaskEditor::from_task(&task, "/repo".into());
        assert_eq!(back.name, "Nightly");
        assert_eq!(back.times, "09:00, 17:00");
        assert_eq!(back.weekdays, editor.weekdays);
        assert_eq!(back.schedule_kind, 1);
        assert_eq!(back.token_budget, "5000");
    }
}

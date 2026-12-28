//! Session goal dialog and composer status strip.
//!
//! All state lives in the backend (`goals.json`); this module renders the
//! "Set session goal" dialog, the strip above the composer with
//! Pause / Resume / Mark complete / Remove, and the billing note that names
//! the evaluator model before a goal is armed.

use std::sync::atomic::{AtomicU64, Ordering};

use eframe::egui::{self, Context, RichText, Ui};
use rchamber_api::models::ModelRef;
use rchamber_app::goals::{self, GoalCommand, GoalStatus};
use rchamber_app::{Action, ToastKind};

use crate::app::RustChamber;
use crate::icons::{self, Icon};
use crate::theme::{self, Palette};
use crate::widgets;

static DIALOG_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Default)]
pub struct GoalUi {
    pub dialog: Option<GoalDialog>,
}

#[derive(Clone, Debug)]
pub struct GoalDialog {
    pub key: u64,
    pub session_id: String,
    pub objective: String,
    pub budget: String,
    pub eval_model_key: String,
    pub arm_with_next: bool,
    pub has_queued: bool,
    pub replacing: bool,
    pub error: Option<String>,
}

impl GoalDialog {
    pub fn for_session(app: &RustChamber, session_id: String) -> Self {
        let existing = app.model.goals.get(&session_id).cloned();
        let has_queued = app
            .model
            .active
            .as_ref()
            .is_some_and(|chat| chat.session.id == session_id && !chat.inbox.is_empty());
        Self {
            key: DIALOG_SEQ.fetch_add(1, Ordering::Relaxed),
            session_id,
            objective: existing
                .as_ref()
                .map(|goal| goal.objective.clone())
                .unwrap_or_default(),
            budget: existing
                .as_ref()
                .map(|goal| goal.token_budget.to_string())
                .unwrap_or_else(|| goals::DEFAULT_TOKEN_BUDGET.to_string()),
            eval_model_key: existing
                .as_ref()
                .and_then(|goal| goal.eval_model.as_ref().map(ModelRef::key))
                .unwrap_or_default(),
            arm_with_next: existing
                .as_ref()
                .is_some_and(|goal| goal.arm_with_next_message)
                && has_queued,
            has_queued,
            replacing: existing.is_some(),
            error: None,
        }
    }

    fn eval_model(&self, app: &RustChamber) -> Option<ModelRef> {
        if self.eval_model_key.trim().is_empty() {
            return None;
        }
        rchamber_app::walkthrough::enabled_model_options(
            &app.model.models,
            &app.settings.hidden_providers,
        )
        .into_iter()
        .find(|(reference, _)| reference.key() == self.eval_model_key)
        .map(|(reference, _)| reference)
    }
}

fn evaluator_options(app: &RustChamber) -> Vec<(String, String)> {
    let mut options = vec![(
        String::new(),
        "Automatic (housekeeping model, then session model)".to_string(),
    )];
    for (reference, label) in rchamber_app::walkthrough::enabled_model_options(
        &app.model.models,
        &app.settings.hidden_providers,
    ) {
        options.push((reference.key(), label));
    }
    options
}

/// Resolves the evaluator model the same way the backend does.
pub fn resolved_evaluator(app: &RustChamber, explicit: Option<&ModelRef>) -> String {
    let active = app
        .model
        .active
        .as_ref()
        .and_then(|chat| chat.session.model.as_ref());
    match rchamber_app::walkthrough::resolve_model(
        explicit,
        app.settings.housekeeping_model.as_ref(),
        active,
        &app.model.models,
        &app.settings.hidden_providers,
    ) {
        Ok(model) => model.name,
        Err(_) => "no enabled model".to_string(),
    }
}

pub fn open_dialog(app: &mut RustChamber) {
    let Some(session_id) = app.model.active_id().map(str::to_string) else {
        app.model
            .toast(ToastKind::Info, "Open a session to set a goal for it.");
        return;
    };
    app.ui.goals.dialog = Some(GoalDialog::for_session(app, session_id));
}

pub fn show(ctx: &Context, app: &mut RustChamber) {
    let Some(mut dialog) = app.ui.goals.dialog.take() else {
        return;
    };
    let p = app.palette.clone();
    let id = egui::Id::unique("session-goal-dialog");
    let explicit = dialog.eval_model(app);
    let evaluator = resolved_evaluator(app, explicit.as_ref());
    let note = goals::cost_note(&evaluator);
    let mut save = false;
    let mut cancel = false;
    let outcome = crate::overlay::Modal::new(id, "Set session goal")
        .width(560.0)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Set session goal")
                        .font(theme::font_semibold(16.0))
                        .color(p.fg),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::ghost_button(ui, "Close", Some(Icon::Close), &p).clicked() {
                        cancel = true;
                    }
                });
            });
            ui.label(
                RichText::new(
                    "Arm a goal for this session. The goal starts with the next message and, after each turn, the evaluator decides whether it is done, should continue, or needs you.",
                )
                .font(theme::font(theme::TEXT_META))
                .color(p.fg_muted),
            );
            if dialog.replacing {
                ui.label(
                    RichText::new("This session already has a goal. Saving replaces it.")
                        .font(theme::font(theme::TEXT_META))
                        .color(p.warning_text),
                );
            }
            ui.add_space(4.0);
            ui.label(
                RichText::new("Objective")
                    .font(theme::font_medium(theme::TEXT_META))
                    .color(p.fg_muted),
            );
            widgets::textarea_ex(
                ui,
                &mut dialog.objective,
                "What should the session achieve? Be specific and verifiable.",
                true,
                &p,
                egui::Id::unique(("goal-objective", dialog.key)),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new("Token budget")
                    .font(theme::font_medium(theme::TEXT_META))
                    .color(p.fg_muted),
            );
            widgets::text_field(
                ui,
                &mut dialog.budget,
                "Token budget (default 100000)",
                &p,
                egui::Id::unique(("goal-budget", dialog.key)),
            );
            ui.add_space(4.0);
            ui.label(
                RichText::new("Evaluator model")
                    .font(theme::font_medium(theme::TEXT_META))
                    .color(p.fg_muted),
            );
            let options = evaluator_options(app);
            let selected_label = options
                .iter()
                .find(|(key, _)| *key == dialog.eval_model_key)
                .map(|(_, label)| label.clone())
                .unwrap_or_else(|| "Automatic".into());
            widgets::select(
                ui,
                &mut dialog.eval_model_key,
                &options,
                &selected_label,
                &p,
            );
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
                            RichText::new(&note)
                                .font(theme::font(theme::TEXT_META))
                                .color(p.fg_muted),
                        );
                    });
                });
            ui.add_space(4.0);
            let mut arm = dialog.arm_with_next;
            let response = widgets::checkbox_ex(ui, &mut arm, false, dialog.has_queued, &p);
            if response.changed() {
                dialog.arm_with_next = arm;
            }
            if !dialog.has_queued {
                dialog.arm_with_next = false;
            }
            ui.label(
                RichText::new(if dialog.has_queued {
                    "Start when the next queued message is sent"
                } else {
                    "Queue a message first to arm a goal with it"
                })
                .font(theme::font(theme::TEXT_UI_LABEL))
                .color(if dialog.has_queued { p.fg } else { p.fg_faint }),
            );
            if let Some(error) = &dialog.error {
                ui.label(
                    RichText::new(error)
                        .font(theme::font(theme::TEXT_META))
                        .color(p.warning_text),
                );
            }
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                if widgets::primary_button(
                    ui,
                    if dialog.replacing { "Replace goal" } else { "Arm goal" },
                    Some(Icon::Spark),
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
        cancel = true;
    }
    if save {
        let objective = dialog.objective.trim().to_string();
        let budget = if dialog.budget.trim().is_empty() {
            Ok(None)
        } else {
            dialog
                .budget
                .trim()
                .parse::<u64>()
                .ok()
                .filter(|value| *value > 0)
                .map(Some)
                .ok_or(())
        };
        match budget {
            Err(()) => {
                dialog.error =
                    Some("Token budget must be a whole number greater than zero.".into());
                app.ui.goals.dialog = Some(dialog);
            }
            Ok(token_budget) => {
                if objective.is_empty() {
                    dialog.error = Some("Write what the goal should achieve.".into());
                    app.ui.goals.dialog = Some(dialog);
                } else {
                    app.backend.send(Action::SetGoal {
                        session_id: dialog.session_id.clone(),
                        objective,
                        token_budget,
                        eval_model: explicit,
                        arm_with_next_message: dialog.arm_with_next,
                    });
                    crate::overlay::restore_focus(ctx, id);
                }
            }
        }
        return;
    }
    if cancel {
        crate::overlay::restore_focus(ctx, id);
        return;
    }
    app.ui.goals.dialog = Some(dialog);
}

/// Status strip drawn above the composer for the active session's goal.
pub fn strip(
    ui: &mut Ui,
    app: &mut RustChamber,
    session_id: Option<&str>,
    home: bool,
    p: &Palette,
    actions: &mut Vec<Action>,
) {
    if home {
        return;
    }
    let Some(session_id) = session_id else {
        return;
    };
    let Some(goal) = app.model.goals.get(session_id).cloned() else {
        return;
    };
    let status = goal.status;
    let status_color = match status {
        GoalStatus::Armed => p.fg_muted,
        GoalStatus::Active => p.primary,
        GoalStatus::Evaluating => p.primary,
        GoalStatus::Paused => p.warning_text,
        GoalStatus::Blocked => p.warning_text,
        GoalStatus::BudgetReached => p.coral,
        GoalStatus::Complete => p.green,
    };
    let status_icon = match status {
        GoalStatus::Armed => Icon::CircleDot,
        GoalStatus::Active => Icon::Spark,
        GoalStatus::Evaluating => Icon::Refresh,
        GoalStatus::Paused => Icon::Stop,
        GoalStatus::Blocked => Icon::Shield,
        GoalStatus::BudgetReached => Icon::Warning,
        GoalStatus::Complete => Icon::Check,
    };
    egui::Frame::new()
        .fill(p.card)
        .stroke(egui::Stroke::new(theme::HAIRLINE, p.border))
        .corner_radius(theme::radius::LG)
        .inner_margin(egui::Margin::symmetric(12, 8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                icons::paint(
                    ui,
                    Icon::Spark,
                    egui::Rect::from_center_size(
                        ui.cursor().left_center() + egui::vec2(6.0, 0.0),
                        egui::Vec2::splat(13.0),
                    ),
                    p.fg_muted,
                );
                ui.add_space(16.0);
                ui.label(
                    RichText::new("Goal")
                        .font(theme::font_semibold(theme::TEXT_UI_LABEL))
                        .color(p.fg),
                );
                widgets::pill(
                    ui,
                    status.label(),
                    status_color,
                    p.tag_bg,
                    Some(status_icon),
                );
                let summary = format!("{} · {}", goal.budget_label(), goal.turns_label());
                ui.label(
                    RichText::new(summary)
                        .font(theme::font(theme::TEXT_MICRO))
                        .color(p.fg_muted),
                );
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::button_ex(
                        ui,
                        "Remove",
                        Some(Icon::Trash),
                        widgets::ButtonVariant::Ghost,
                        widgets::ButtonSize::Xs,
                        true,
                        p,
                    )
                    .clicked()
                    {
                        actions.push(Action::GoalCommand {
                            session_id: session_id.to_string(),
                            command: GoalCommand::Remove,
                        });
                    }
                    if status != GoalStatus::Complete
                        && widgets::button_ex(
                            ui,
                            "Mark complete",
                            Some(Icon::Check),
                            widgets::ButtonVariant::Ghost,
                            widgets::ButtonSize::Xs,
                            true,
                            p,
                        )
                        .clicked()
                    {
                        actions.push(Action::GoalCommand {
                            session_id: session_id.to_string(),
                            command: GoalCommand::MarkComplete,
                        });
                    }
                    if matches!(status, GoalStatus::Paused | GoalStatus::Blocked)
                        && widgets::button_ex(
                            ui,
                            "Resume",
                            Some(Icon::Refresh),
                            widgets::ButtonVariant::Neutral,
                            widgets::ButtonSize::Xs,
                            true,
                            p,
                        )
                        .clicked()
                    {
                        actions.push(Action::GoalCommand {
                            session_id: session_id.to_string(),
                            command: GoalCommand::Resume,
                        });
                    }
                    if status.is_live()
                        && widgets::button_ex(
                            ui,
                            "Pause",
                            Some(Icon::Stop),
                            widgets::ButtonVariant::Neutral,
                            widgets::ButtonSize::Xs,
                            true,
                            p,
                        )
                        .clicked()
                    {
                        actions.push(Action::GoalCommand {
                            session_id: session_id.to_string(),
                            command: GoalCommand::Pause,
                        });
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
                        app.ui.goals.dialog =
                            Some(GoalDialog::for_session(app, session_id.to_string()));
                    }
                });
            });
            ui.horizontal(|ui| {
                let objective: String = goal.objective.chars().take(140).collect();
                let objective = if goal.objective.chars().count() > 140 {
                    format!("{objective}…")
                } else {
                    objective
                };
                ui.label(
                    RichText::new(objective)
                        .font(theme::font(theme::TEXT_META))
                        .color(p.fg),
                )
                .on_hover_text(&goal.objective);
            });
            match status {
                GoalStatus::Armed => {
                    let hint = if goal.arm_with_next_message {
                        "Starts when the next queued message is sent."
                    } else {
                        "Starts with the next message you send."
                    };
                    ui.label(
                        RichText::new(hint)
                            .font(theme::font(theme::TEXT_MICRO))
                            .color(p.fg_muted),
                    );
                }
                GoalStatus::Evaluating => {
                    let evaluator = resolved_evaluator(app, goal.eval_model.as_ref());
                    ui.horizontal(|ui| {
                        widgets::spinner(ui, 11.0, p.primary);
                        ui.label(
                            RichText::new(format!("Checking progress with {evaluator}…"))
                                .font(theme::font(theme::TEXT_MICRO))
                                .color(p.fg_muted),
                        );
                    });
                }
                _ => {}
            }
            if let Some(reason) = goal
                .reason
                .as_deref()
                .map(str::trim)
                .filter(|reason| !reason.is_empty())
            {
                ui.horizontal(|ui| {
                    icons::paint(
                        ui,
                        if status == GoalStatus::Complete {
                            Icon::Check
                        } else {
                            Icon::Info
                        },
                        egui::Rect::from_center_size(
                            ui.cursor().left_center() + egui::vec2(6.0, 0.0),
                            egui::Vec2::splat(12.0),
                        ),
                        status_color,
                    );
                    ui.add_space(15.0);
                    ui.label(
                        RichText::new(reason)
                            .font(theme::font(theme::TEXT_META))
                            .color(if status == GoalStatus::Complete {
                                p.green
                            } else if status == GoalStatus::Blocked {
                                p.warning_text
                            } else {
                                p.fg_muted
                            }),
                    );
                });
            }
        });
    ui.add_space(6.0);
}

#[cfg(test)]
mod tests {
    #[test]
    fn dialog_prefill_uses_existing_goal_and_budget() {
        let goal = rchamber_app::goals::Goal::armed("Ship it", Some(2_500), None, 1);
        assert_eq!(goal.budget_label(), "0/2500 tokens");
        assert_eq!(goal.turns_label(), "0 continuations");
        let mut goal = goal;
        goal.turns = 1;
        assert_eq!(goal.turns_label(), "1 continuation");
        // Budget parse logic mirrors the dialog.
        let parse = |text: &str| -> Option<Option<u64>> {
            if text.trim().is_empty() {
                Some(None)
            } else {
                text.trim()
                    .parse::<u64>()
                    .ok()
                    .filter(|value| *value > 0)
                    .map(Some)
            }
        };
        assert_eq!(parse(""), Some(None));
        assert_eq!(parse("500"), Some(Some(500)));
        assert_eq!(parse("0"), None);
        assert_eq!(parse("abc"), None);
    }
}

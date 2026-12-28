//! Lead-lite strip above the chat transcript and the one-time running cost
//! notice.
//!
//! The strip is a floating card anchored to the top of the chat column. It
//! holds the lead brief editor, the locally computed digest (Needs you / Active
//! tasks / Suggestions) and Accept / Decline buttons that send a normal,
//! visible user message to the lead. Nothing is injected into the model's
//! context: the brief only reaches the lead when the user clicks "Send brief"
//! (or types it), and every digest reply is an ordinary user message.

use eframe::egui::{self, Align, Align2, Layout, Margin, RichText, Stroke, Ui, Vec2};
use rchamber_api::models::{Message, Session};
use rchamber_app::usage::{CostLevel, classify_cost};
use rchamber_app::{
    Action, ChildSignal, DigestInput, LeadBrief, MAX_BRIEF_CHARS, ToastKind, build_digest, now_ms,
};

use crate::app::RustChamber;
use crate::icons::Icon;
use crate::theme::{self, Palette};
use crate::widgets;

#[derive(Clone)]
struct LeadUi {
    expanded: bool,
    loaded: bool,
    stamp: i64,
    objective: String,
    notes: String,
    error: Option<String>,
}

impl Default for LeadUi {
    fn default() -> Self {
        Self {
            expanded: true,
            loaded: false,
            stamp: 0,
            objective: String::new(),
            notes: String::new(),
            error: None,
        }
    }
}

fn session_running(app: &RustChamber, session: &Session) -> bool {
    if let Some(chat) = app
        .model
        .active
        .as_ref()
        .filter(|chat| chat.session.id == session.id)
    {
        return chat.busy;
    }
    match (session.time.busy, session.time.idle) {
        (Some(busy), Some(idle)) => busy > idle,
        (Some(_), None) => true,
        _ => false,
    }
}

fn session_has_permission(app: &RustChamber, session_id: &str) -> bool {
    app.model
        .pending_permissions
        .values()
        .any(|permission| permission.session_id == session_id)
}

/// Reported cost of a session (sum of assistant message costs when loaded).
pub(crate) fn session_cost(app: &RustChamber, session_id: &str) -> f64 {
    if let Some(chat) = app
        .model
        .active
        .as_ref()
        .filter(|chat| chat.session.id == session_id)
        && !chat.messages.is_empty()
    {
        return chat
            .messages
            .iter()
            .filter_map(|message| match message {
                Message::Assistant(assistant) => Some(assistant.cost),
                _ => None,
            })
            .sum();
    }
    app.model
        .sessions
        .iter()
        .find(|session| session.id == session_id)
        .map(|session| session.cost)
        .unwrap_or(0.0)
}

fn cost_colors(p: &Palette, level: CostLevel) -> (egui::Color32, egui::Color32) {
    match level {
        CostLevel::Normal => (p.fg_muted, p.tag_bg),
        CostLevel::Yellow => (p.warning_text, p.warning_soft),
        CostLevel::Red => (p.error_text, p.error_soft),
    }
}

/// Draws the lead strip and/or the one-time cost notice at the top of the chat
/// column for the given session.
pub fn overlay(
    ctx: &egui::Context,
    app: &mut RustChamber,
    session_id: &str,
    p: &Palette,
    area_rect: egui::Rect,
) {
    let lead = app.leads.lead(session_id).cloned();
    let chat_busy = app
        .model
        .active
        .as_ref()
        .filter(|chat| chat.session.id == session_id)
        .is_some_and(|chat| chat.busy);
    let cost = session_cost(app, session_id);
    let level = classify_cost(
        cost,
        app.settings.cost_warn_yellow,
        app.settings.cost_warn_red,
    );
    let show_notice =
        chat_busy && level != CostLevel::Normal && !app.ui.cost_notice_seen.contains(session_id);
    if lead.is_none() && !show_notice {
        return;
    }
    let width = (area_rect.width() - 32.0).clamp(300.0, 720.0);
    let position = egui::pos2(area_rect.center().x, area_rect.top() + 10.0);
    let mut dismiss_notice = false;
    let mut open_session: Option<String> = None;

    egui::Area::new(egui::Id::unique(("lead-strip", session_id)))
        .order(egui::Order::Foreground)
        .pivot(Align2::CENTER_TOP)
        .fixed_pos(position)
        .show(ctx, |ui| {
            ui.set_max_width(width);
            ui.set_min_width(width.min(380.0));
            ui.spacing_mut().item_spacing.y = 0.0;
            if let Some(lead) = &lead {
                lead_card(ui, app, p, session_id, lead, &mut open_session);
                if show_notice {
                    ui.add_space(6.0);
                }
            }
            if show_notice {
                let (notice_fg, notice_bg) = cost_colors(p, level);
                egui::Frame::new()
                    .fill(notice_bg)
                    .stroke(Stroke::new(theme::HAIRLINE, p.warning_border))
                    .corner_radius(theme::radius::LG)
                    .inner_margin(Margin::symmetric(12, 8))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let (rect, _) =
                                ui.allocate_exact_size(Vec2::splat(14.0), egui::Sense::hover());
                            crate::icons::paint(ui, Icon::Warning, rect, notice_fg);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!(
                                        "Session cost {} - {}",
                                        rchamber_app::format::money(cost),
                                        level.label()
                                    ))
                                    .font(theme::font_medium(theme::TEXT_UI_LABEL))
                                    .color(notice_fg),
                                )
                                .wrap(),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if widgets::ghost_button(ui, "Got it", Some(Icon::Check), p)
                                    .clicked()
                                {
                                    dismiss_notice = true;
                                }
                            });
                        });
                        ui.add_space(2.0);
                        ui.add(
                            egui::Label::new(
                                RichText::new(
                                    "Amounts are what OpenCode reports, which a subscription may not bill. This notice shows once per session while it runs.",
                                )
                                .font(theme::font(theme::TEXT_MICRO))
                                .color(p.fg_muted),
                            )
                            .wrap(),
                        );
                    });
            }
        });

    if show_notice {
        app.ui.cost_notice_seen.insert(session_id.to_string());
    }
    let _ = dismiss_notice;
    if let Some(id) = open_session {
        app.backend.send(Action::SelectSession(id));
    }
}

fn lead_card(
    ui: &mut Ui,
    app: &mut RustChamber,
    p: &Palette,
    session_id: &str,
    lead: &rchamber_app::Lead,
    open_session: &mut Option<String>,
) {
    let state_id = egui::Id::unique(("lead-strip-ui", session_id));
    let mut state = ui
        .data(|data| data.get_temp::<LeadUi>(state_id))
        .unwrap_or_default();
    if !state.loaded || state.stamp != lead.brief.updated_at {
        state.loaded = true;
        state.stamp = lead.brief.updated_at;
        state.objective = lead.brief.objective.clone();
        state.notes = lead.brief.notes.clone();
        state.error = None;
    }
    let now = now_ms();

    egui::Frame::new()
        .fill(p.popover)
        .stroke(Stroke::new(theme::HAIRLINE, p.border))
        .corner_radius(theme::radius::XL)
        .inner_margin(Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing.y = 0.0;

            // Header.
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                let (rect, _) =
                    ui.allocate_exact_size(Vec2::splat(15.0), egui::Sense::hover());
                crate::icons::paint(ui, Icon::Bot, rect, p.primary);
                ui.label(
                    RichText::new("Lead")
                        .font(theme::font_semibold(theme::TEXT_UI_LABEL))
                        .color(p.fg),
                );
                if lead.active {
                    widgets::pill(ui, "Leading", p.success_text, p.success_soft, Some(Icon::Check));
                } else {
                    widgets::pill(ui, "Stopped", p.fg_muted, p.tag_bg, Some(Icon::Circle));
                }
                if !lead.active {
                    ui.label(
                        RichText::new("Brief kept")
                            .font(theme::font(theme::TEXT_MICRO))
                            .color(p.fg_faint),
                    );
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 4.0;
                    if widgets::ghost_button(
                        ui,
                        if state.expanded { "Hide" } else { "Show" },
                        Some(if state.expanded { Icon::ChevronUp } else { Icon::ChevronDown }),
                        p,
                    )
                    .clicked()
                    {
                        state.expanded = !state.expanded;
                    }
                    if lead.active {
                        if widgets::ghost_button(ui, "Stop leading", Some(Icon::Circle), p)
                            .on_hover_text("Keeps the brief and child sessions; suggestions stop")
                            .clicked()
                        {
                            app.leads.stop_leading(session_id, now as i64);
                            app.leads.save();
                            app.model
                                .toast(ToastKind::Info, "Stopped leading. The brief and child sessions are kept.");
                        }
                    } else if widgets::outline_button(ui, "Resume leading", Some(Icon::Bot), p)
                        .clicked()
                    {
                        app.leads.resume_leading(session_id, now as i64);
                        app.leads.save();
                        app.model.toast(ToastKind::Success, "Leading resumed.");
                    }
                });
            });

            if !state.expanded {
                return;
            }
            ui.add_space(8.0);

            // Brief editor.
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Brief")
                        .font(theme::font_semibold(theme::TEXT_UI_LABEL))
                        .color(p.fg),
                );
                let chars =
                    state.objective.chars().count() + state.notes.chars().count();
                let over = chars > MAX_BRIEF_CHARS;
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.label(
                        RichText::new(format!("{chars} of {MAX_BRIEF_CHARS} characters"))
                            .font(theme::font_mono(theme::TEXT_MICRO))
                            .color(if over { p.error_text } else { p.fg_faint }),
                    );
                });
            });
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(
                    RichText::new("Objective")
                        .font(theme::font(theme::TEXT_MICRO))
                        .color(p.fg_muted),
                ),
            );
            widgets::text_field(
                ui,
                &mut state.objective,
                "What should this lead take on?",
                p,
                egui::Id::unique(("lead-objective", session_id)),
            );
            ui.add_space(6.0);
            ui.add(
                egui::Label::new(
                    RichText::new("Notes")
                        .font(theme::font(theme::TEXT_MICRO))
                        .color(p.fg_muted),
                ),
            );
            ui.add(
                egui::TextEdit::multiline(&mut state.notes)
                    .id(egui::Id::unique(("lead-notes", session_id)))
                    .hint_text(
                        RichText::new("Decisions, constraints, links…")
                            .font(theme::font(theme::TEXT_UI_LABEL))
                            .color(p.fg_muted),
                    )
                    .text_color(p.fg)
                    .font(theme::font(theme::TEXT_UI_LABEL))
                    .desired_rows(2)
                    .desired_width(f32::INFINITY)
                    .margin(Margin::symmetric(8, 6)),
            );
            ui.add_space(8.0);
            let dirty = state.objective.trim_end() != lead.brief.objective.trim_end()
                || state.notes.trim_end() != lead.brief.notes.trim_end();
            let over = state.objective.chars().count() + state.notes.chars().count()
                > MAX_BRIEF_CHARS;
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                if widgets::button_ex(
                    ui,
                    "Save brief",
                    Some(Icon::Check),
                    widgets::ButtonVariant::Primary,
                    widgets::ButtonSize::Sm,
                    dirty && !over,
                    p,
                )
                .clicked()
                {
                    match app
                        .leads
                        .set_brief(session_id, &state.objective, &state.notes, now as i64)
                    {
                        Ok(()) => {
                            app.leads.save();
                            state.stamp = app
                                .leads
                                .lead(session_id)
                                .map(|lead| lead.brief.updated_at)
                                .unwrap_or(state.stamp);
                            state.error = None;
                            app.model.toast(ToastKind::Success, "Lead brief saved.");
                        }
                        Err(error) => state.error = Some(error),
                    }
                }
                let brief = LeadBrief {
                    objective: state.objective.clone(),
                    notes: state.notes.clone(),
                    updated_at: 0,
                };
                let can_send = lead.active && !brief.is_empty() && !dirty && !over;
                let send = widgets::button_ex(
                    ui,
                    "Send brief to lead",
                    Some(Icon::Send),
                    widgets::ButtonVariant::Outline,
                    widgets::ButtonSize::Sm,
                    can_send,
                    p,
                );
                let send = if can_send {
                    send.on_hover_text(
                        "Sends the brief as a normal, visible user message to this session (uses its model). There is no hidden prompt injection.",
                    )
                } else if dirty {
                    send.on_hover_text("Save the brief first")
                } else {
                    send.on_hover_text("Write a brief and make sure leading is active")
                };
                if send.clicked() {
                    let busy = app
                        .model
                        .active
                        .as_ref()
                        .filter(|chat| chat.session.id == session_id)
                        .is_some_and(|chat| chat.busy);
                    app.backend.send(Action::Send {
                        session_id: session_id.to_string(),
                        text: brief.to_message(),
                        files: Vec::new(),
                        delivery: if busy { "queue".into() } else { "steer".into() },
                    });
                    app.model
                        .toast(ToastKind::Info, "Brief sent to the lead as a visible message.");
                }
                if let Some(error) = &state.error {
                    ui.add(
                        egui::Label::new(
                            RichText::new(error)
                                .font(theme::font(theme::TEXT_MICRO))
                                .color(p.error_text),
                        )
                        .wrap(),
                    );
                }
            });
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(
                    RichText::new(
                        "The brief is local to RustChamber and is not injected into the model's context; sending it posts a normal message.",
                    )
                    .font(theme::font(theme::TEXT_MICRO))
                    .color(p.fg_faint),
                )
                .wrap(),
            );

            ui.add_space(10.0);
            let divider_width = ui.available_width();
            let (line, _) =
                ui.allocate_exact_size(Vec2::new(divider_width, 1.0), egui::Sense::hover());
            ui.painter().hline(
                line.left()..=line.right(),
                line.center().y,
                Stroke::new(theme::HAIRLINE, p.border_soft),
            );
            ui.add_space(10.0);

            // Digest computed from local signals only.
            let children = app.leads.children_sessions(session_id, &app.model.sessions);
            let child_signals: Vec<ChildSignal> = children
                .iter()
                .map(|child| ChildSignal {
                    id: child.id.clone(),
                    title: child.title().to_string(),
                    busy: session_running(app, child),
                    needs_input: session_has_permission(app, &child.id),
                    unread: app.model.is_unread(child)
                        || app.model.workspace_store.is_marked_unread(&child.id),
                    updated_at: child.time.updated,
                })
                .collect();
            let lead_session = app
                .model
                .sessions
                .iter()
                .find(|session| session.id == session_id);
            let lead_busy = lead_session.is_some_and(|session| session_running(app, session));
            let lead_title = lead_session
                .map(|session| session.title().to_string())
                .unwrap_or_default();
            let input = DigestInput {
                lead_id: session_id.to_string(),
                lead_title,
                lead_busy,
                lead_needs_input: session_has_permission(app, session_id),
                children: child_signals,
                now,
            };
            let digest = build_digest(lead, &input);
            let mut accept_prompt: Option<String> = None;
            let mut decline_id: Option<String> = None;

            if !digest.needs_you.is_empty() {
                digest_heading(ui, p, "Needs you", digest.needs_you.len(), p.error_text);
                for item in &digest.needs_you {
                    digest_row(ui, p, &item.title, &item.detail, item.session_id.as_deref(), open_session);
                }
                ui.add_space(6.0);
            }
            if !digest.active.is_empty() || !digest.completed.is_empty() {
                digest_heading(
                    ui,
                    p,
                    "Active tasks",
                    digest.active.len() + digest.completed.len(),
                    p.primary,
                );
                for item in &digest.active {
                    digest_row(ui, p, &item.title, &item.detail, item.session_id.as_deref(), open_session);
                }
                for item in &digest.completed {
                    digest_row(ui, p, &item.title, &item.detail, item.session_id.as_deref(), open_session);
                }
                ui.add_space(6.0);
            }
            if !digest.needs_you.is_empty()
                || !digest.active.is_empty()
                || !digest.completed.is_empty()
                || !digest.suggestions.is_empty()
            {
                // fallthrough
            } else if lead.active {
                ui.add(
                    egui::Label::new(
                        RichText::new(
                            "Nothing needs you right now. Hand a session to this lead from its menu to track it here.",
                        )
                        .font(theme::font(theme::TEXT_MICRO))
                        .color(p.fg_muted),
                    )
                    .wrap(),
                );
                ui.add_space(6.0);
            }
            if !digest.suggestions.is_empty() {
                digest_heading(
                    ui,
                    p,
                    "Suggestions",
                    digest.suggestions.len(),
                    p.warning_text,
                );
                for item in &digest.suggestions {
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&item.title)
                                        .font(theme::font(theme::TEXT_UI_LABEL))
                                        .color(p.fg),
                                )
                                .wrap(),
                            );
                            if item.recommended {
                                ui.label(
                                    RichText::new("Recommended · sends a visible message to the lead")
                                        .font(theme::font(theme::TEXT_MICRO))
                                        .color(p.success_text),
                                );
                            } else {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&item.detail)
                                            .font(theme::font(theme::TEXT_MICRO))
                                            .color(p.fg_faint),
                                    )
                                    .wrap(),
                                );
                            }
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            ui.spacing_mut().item_spacing.x = 4.0;
                            if widgets::button(
                                ui,
                                "Decline",
                                None,
                                widgets::ButtonVariant::Ghost,
                                widgets::ButtonSize::Xs,
                                p,
                            )
                            .clicked()
                            {
                                decline_id = Some(item.id.clone());
                            }
                            if widgets::button(
                                ui,
                                "Accept",
                                Some(Icon::Send),
                                widgets::ButtonVariant::Outline,
                                widgets::ButtonSize::Xs,
                                p,
                            )
                            .on_hover_text(
                                item.prompt
                                    .as_deref()
                                    .unwrap_or("Sends a visible message to the lead"),
                            )
                            .clicked()
                            {
                                accept_prompt = item.prompt.clone();
                            }
                        });
                    });
                    ui.add_space(4.0);
                }
            }
            if !lead.active {
                ui.add(
                    egui::Label::new(
                        RichText::new(
                            "Leading is stopped. Suggestions are paused; the brief and child sessions are kept. Resume leading to continue.",
                        )
                        .font(theme::font(theme::TEXT_MICRO))
                        .color(p.fg_muted),
                    )
                    .wrap(),
                );
                ui.add_space(4.0);
            }
            ui.add(
                egui::Label::new(
                    RichText::new(format!(
                        "Digest computed locally from app state; no model call. · {}",
                        if children.is_empty() {
                            "No child sessions".to_string()
                        } else {
                            format!(
                                "{}: {}",
                                rchamber_app::format::plural(children.len(), "child session", "child sessions"),
                                children
                                    .iter()
                                    .map(|child| format!(
                                        "{} ({})",
                                        child.title(),
                                        if session_running(app, child) {
                                            "working"
                                        } else if session_has_permission(app, &child.id) {
                                            "needs you"
                                        } else {
                                            "idle"
                                        }
                                    ))
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            )
                        }
                    ))
                    .font(theme::font(theme::TEXT_MICRO))
                    .color(p.fg_faint),
                )
                .wrap(),
            );

            if let Some(prompt) = accept_prompt {
                let busy = app
                    .model
                    .active
                    .as_ref()
                    .filter(|chat| chat.session.id == session_id)
                    .is_some_and(|chat| chat.busy);
                app.backend.send(Action::Send {
                    session_id: session_id.to_string(),
                    text: prompt,
                    files: Vec::new(),
                    delivery: if busy { "queue".into() } else { "steer".into() },
                });
                app.model
                    .toast(ToastKind::Info, "Reply sent to the lead as a visible message.");
            }
            if let Some(id) = decline_id
                && app.leads.decline_suggestion(session_id, &id)
            {
                app.leads.save();
                app.model.toast(
                    ToastKind::Info,
                    "Suggestion declined. It stays out of the digest.",
                );
            }
        });

    ui.data_mut(|data| data.insert_temp(state_id, state));
}

fn digest_heading(ui: &mut Ui, p: &Palette, label: &str, count: usize, color: egui::Color32) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(
            RichText::new(label)
                .font(theme::font_semibold(theme::TEXT_MICRO))
                .color(p.fg_muted),
        );
        ui.label(
            RichText::new(format!("{count}"))
                .font(theme::font_mono(theme::TEXT_MICRO))
                .color(color),
        );
    });
    ui.add_space(2.0);
}

fn digest_row(
    ui: &mut Ui,
    p: &Palette,
    title: &str,
    detail: &str,
    session_id: Option<&str>,
    open_session: &mut Option<String>,
) {
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.add(
                egui::Label::new(
                    RichText::new(title)
                        .font(theme::font(theme::TEXT_UI_LABEL))
                        .color(p.fg),
                )
                .truncate(),
            );
            ui.add(
                egui::Label::new(
                    RichText::new(detail)
                        .font(theme::font(theme::TEXT_MICRO))
                        .color(p.fg_muted),
                )
                .truncate(),
            );
        });
        if let Some(id) = session_id {
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if widgets::ghost_button(ui, "Open", Some(Icon::ArrowUpRight), p)
                    .on_hover_text("Open this session")
                    .clicked()
                {
                    *open_session = Some(id.to_string());
                }
            });
        }
    });
    ui.add_space(2.0);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cost_colors_use_icon_plus_label_tokens_for_every_level() {
        let p = crate::theme::Palette::dark();
        assert_eq!(cost_colors(&p, CostLevel::Normal).0, p.fg_muted);
        assert_eq!(cost_colors(&p, CostLevel::Yellow).0, p.warning_text);
        assert_eq!(cost_colors(&p, CostLevel::Red).0, p.error_text);
        // Every warning level has a non-empty text label (never colour only).
        assert!(!CostLevel::Yellow.label().is_empty());
        assert!(!CostLevel::Red.label().is_empty());
        assert!(CostLevel::Normal.label().is_empty());
    }
}

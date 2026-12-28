//! Quick Chat: a compact, always-on-top viewport tied to the main app loop.
//!
//! The viewport is an immediate eframe viewport, so it shares the main
//! [`RustChamber`] state (`AppModel`, drafts, composer actions, theme) and
//! needs no second backend or window process. It shows the tail of the active
//! session, a working composer that sends to that session, a session switcher,
//! a pin toggle, "Open in main window", and closes back to the main window.
//!
//! Platform notes: on Wayland the compositor may ignore the requested window
//! position and always-on-top level, and the viewport only repaints while the
//! main window is able to run a pass. On Windows and macOS the behaviour
//! follows the window manager's always-on-top support.

use eframe::egui::{
    self, Align, CornerRadius, Id, Key, Layout, Margin, Modifiers, RichText, ScrollArea, Sense,
    Stroke, Ui, Vec2, ViewportBuilder, ViewportClass, ViewportCommand, ViewportId, WindowLevel,
};
use rchamber_api::models::{Message, Part, Session};
use rchamber_app::Action;

use crate::app::RustChamber;
use crate::icons::Icon;
use crate::theme::{self, Palette};
use crate::widgets;

pub const DEFAULT_WIDTH: f32 = 420.0;
pub const DEFAULT_HEIGHT: f32 = 620.0;
pub const MIN_WIDTH: f32 = 340.0;
pub const MIN_HEIGHT: f32 = 420.0;
const HEADER_HEIGHT: f32 = 44.0;
const TAIL_LIMIT: usize = 40;
const SWITCHER_LIMIT: usize = 40;

/// Runtime state of the Quick Chat viewport. Not persisted: the viewport opens
/// only when the user asks for it, so normal startup is unaffected.
#[derive(Clone, Debug, Default)]
pub struct State {
    pub open: bool,
    pub session_menu: bool,
    focus_composer: bool,
    last_pin: Option<bool>,
}

/// Stable id of the Quick Chat viewport.
pub fn viewport_id() -> ViewportId {
    ViewportId::from_hash_of("rchamber-quick-chat")
}

fn window_level(pinned: bool) -> WindowLevel {
    if pinned {
        WindowLevel::AlwaysOnTop
    } else {
        WindowLevel::Normal
    }
}

/// Open the Quick Chat viewport, or focus it when it is already open.
pub fn open(ctx: &egui::Context, app: &mut RustChamber) {
    if app.quick_chat.open {
        ctx.send_viewport_cmd_to(viewport_id(), ViewportCommand::Focus);
        ctx.request_repaint();
        return;
    }
    app.quick_chat.open = true;
    app.quick_chat.session_menu = false;
    app.quick_chat.focus_composer = true;
    app.quick_chat.last_pin = None;
    ctx.request_repaint();
}

/// Hide the viewport and return to the main window.
pub fn close_to_main(ctx: &egui::Context, app: &mut RustChamber) {
    app.quick_chat.open = false;
    app.quick_chat.session_menu = false;
    app.quick_chat.last_pin = None;
    let root = ViewportId::ROOT;
    ctx.send_viewport_cmd_to(root, ViewportCommand::Visible(true));
    ctx.send_viewport_cmd_to(root, ViewportCommand::Minimized(false));
    ctx.send_viewport_cmd_to(root, ViewportCommand::Focus);
    ctx.request_repaint();
    ctx.request_repaint_after(std::time::Duration::from_millis(120));
}

/// Palette/keybinding/hotkey entry: open Quick Chat or return to the main window.
pub fn toggle(ctx: &egui::Context, app: &mut RustChamber) {
    if app.quick_chat.open {
        close_to_main(ctx, app);
    } else {
        open(ctx, app);
    }
}

fn builder(app: &RustChamber) -> ViewportBuilder {
    ViewportBuilder::default()
        .with_title("RustChamber Quick Chat")
        .with_app_id("dev.rustchamber.RustChamber.QuickChat")
        .with_icon(crate::app_icon::app_icon())
        .with_inner_size([DEFAULT_WIDTH, DEFAULT_HEIGHT])
        .with_min_inner_size([MIN_WIDTH, MIN_HEIGHT])
        .with_resizable(true)
        .with_window_level(window_level(app.settings.quick_chat_pinned))
}

/// Draw the viewport for this pass when it is open. Called once per frame
/// from `eframe::App::ui` on the main window.
pub fn show(ctx: &egui::Context, app: &mut RustChamber) {
    if !app.quick_chat.open {
        return;
    }
    let pinned = app.settings.quick_chat_pinned;
    let viewport_builder = builder(app);
    let viewport = viewport_id();
    let mut close = false;
    ctx.show_viewport_immediate(viewport, viewport_builder, |ui, class| {
        // Apply pin changes to the live window; the builder only sets the
        // level when the viewport is created.
        if app.quick_chat.last_pin != Some(pinned) {
            ui.ctx()
                .send_viewport_cmd(ViewportCommand::WindowLevel(window_level(pinned)));
            app.quick_chat.last_pin = Some(pinned);
        }
        if ui.ctx().input(|input| input.viewport().close_requested()) {
            close = true;
        }
        view(ui, app, class, &mut close);
    });
    if close {
        close_to_main(ctx, app);
    }
}

fn shorten(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    if trimmed.chars().count() <= max_chars {
        return trimmed.to_string();
    }
    let mut shortened: String = trimmed.chars().take(max_chars.saturating_sub(1)).collect();
    shortened.push('…');
    shortened
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FeedRole {
    User,
    Assistant,
}

/// One compact feed row extracted from the session transcript.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FeedEntry {
    pub id: String,
    pub role: FeedRole,
    pub text: String,
}

fn assistant_text(message: &rchamber_api::models::AssistantMessage) -> String {
    let mut text = String::new();
    for part in &message.content {
        let Part::Text(part) = part else {
            continue;
        };
        let part = part.text.trim();
        if part.is_empty() {
            continue;
        }
        if !text.is_empty() {
            text.push_str("\n\n");
        }
        text.push_str(part);
    }
    text
}

/// Last `limit` user/assistant messages that carry text, in transcript order.
/// Tool calls, reasoning, shell and system notices are skipped in this compact
/// feed; the main transcript shows them in full.
pub fn feed_entries(messages: &[Message], limit: usize) -> Vec<FeedEntry> {
    if limit == 0 {
        return Vec::new();
    }
    let mut entries: Vec<FeedEntry> = Vec::new();
    for message in messages {
        let entry = match message {
            Message::User(user) => {
                let text = user.text.trim();
                (!text.is_empty()).then(|| FeedEntry {
                    id: user.id.clone(),
                    role: FeedRole::User,
                    text: text.to_string(),
                })
            }
            Message::Assistant(assistant) => {
                let text = assistant_text(assistant);
                (!text.is_empty()).then(|| FeedEntry {
                    id: assistant.id.clone(),
                    role: FeedRole::Assistant,
                    text,
                })
            }
            _ => None,
        };
        if let Some(entry) = entry {
            entries.push(entry);
        }
    }
    if entries.len() > limit {
        entries.drain(..entries.len() - limit);
    }
    entries
}

/// Sessions offered by the Quick Chat switcher: archived sessions are hidden
/// and the most recently updated session comes first.
pub fn switcher_sessions(sessions: &[Session]) -> Vec<&Session> {
    let mut list: Vec<&Session> = sessions
        .iter()
        .filter(|session| session.time.archived.is_none())
        .collect();
    list.sort_by(|left, right| right.time.updated.total_cmp(&left.time.updated));
    list.truncate(SWITCHER_LIMIT);
    list
}

fn view(ui: &mut Ui, app: &mut RustChamber, _class: ViewportClass, close: &mut bool) {
    let p = app.palette.clone();
    let pinned = app.settings.quick_chat_pinned;

    egui::Panel::top("quick-chat-header")
        .exact_size(HEADER_HEIGHT)
        .show_separator_line(false)
        .frame(
            egui::Frame::new().fill(p.bg_soft).inner_margin(Margin {
                left: 12,
                right: 8,
                top: 0,
                bottom: 0,
            }),
        )
        .show(ui, |ui| {
            ui.horizontal_centered(|ui| {
                ui.spacing_mut().item_spacing.x = theme::SPACE_1;
                let title = app
                    .model
                    .active
                    .as_ref()
                    .map(|chat| chat.title().to_string())
                    .unwrap_or_else(|| "No session".to_string());
                let switcher = widgets::ghost_button(
                    ui,
                    &format!("{}  ▾", shorten(&title, 18)),
                    Some(Icon::MessageSquare),
                    &p,
                )
                .on_hover_text("Switch session");
                if switcher.clicked() {
                    app.quick_chat.session_menu = !app.quick_chat.session_menu;
                }
                session_menu(ui.ctx(), app, &switcher, &p);

                let busy = app.model.active.as_ref().is_some_and(|chat| chat.busy);
                if busy {
                    widgets::pill(ui, "Working", p.info_text, p.info_soft, Some(Icon::CircleDot));
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = 2.0;
                    if widgets::icon_button_hit(ui, Icon::Close, 14.0, 28.0, p.fg_muted)
                        .on_hover_text("Close Quick Chat and return to the main window")
                        .clicked()
                    {
                        *close = true;
                    }
                    if widgets::icon_button_hit(ui, Icon::ArrowUpRight, 14.0, 28.0, p.fg_muted)
                        .on_hover_text("Open in main window")
                        .clicked()
                    {
                        *close = true;
                    }
                    let pin_color = if pinned { p.primary } else { p.fg_muted };
                    if widgets::icon_button_hit(ui, Icon::Pin, 14.0, 28.0, pin_color)
                        .on_hover_text(if pinned {
                            "Always on top is on. Click to stop keeping Quick Chat above other windows."
                        } else {
                            "Always on top is off. Click to keep Quick Chat above other windows."
                        })
                        .clicked()
                    {
                        app.settings.quick_chat_pinned = !pinned;
                        app.settings.save();
                        ui.ctx().request_repaint();
                    }
                });
            });
        });

    egui::Panel::bottom("quick-chat-composer")
        .resizable(false)
        .show_separator_line(false)
        .frame(egui::Frame::new().fill(p.bg).inner_margin(Margin {
            left: 12,
            right: 12,
            top: 8,
            bottom: 12,
        }))
        .show(ui, |ui| {
            composer(ui, app, &p);
        });

    egui::CentralPanel::default()
        .frame(egui::Frame::new().fill(p.bg))
        .show(ui, |ui| {
            let connection = app.model.connection.clone();
            if !matches!(connection, rchamber_app::Connection::Ready) {
                ui.add_space(6.0);
                ui.horizontal(|ui| {
                    ui.spacing_mut().item_spacing.x = theme::SPACE_2;
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                    crate::icons::paint(
                        ui,
                        Icon::Warning,
                        egui::Rect::from_center_size(rect.center(), Vec2::splat(14.0)),
                        p.warning_text,
                    );
                    ui.label(
                        RichText::new("Not connected. Open the main window to reconnect.")
                            .font(theme::font(theme::TEXT_META))
                            .color(p.warning_text),
                    );
                });
            }
            feed(ui, app, &p, close);
        });
}

fn session_menu(ctx: &egui::Context, app: &mut RustChamber, anchor: &egui::Response, p: &Palette) {
    let popup_id = Id::unique("quick-chat/session-menu");
    let mut open = app.quick_chat.session_menu;
    let entries: Vec<(String, String, bool)> = switcher_sessions(&app.model.sessions)
        .into_iter()
        .map(|session| {
            (
                session.id.clone(),
                session.title().to_string(),
                session.is_busy(),
            )
        })
        .collect();
    let active = app.model.active_id().map(str::to_string);
    let mut chosen: Option<String> = None;
    let shown = egui::Popup::from_response(anchor)
        .id(popup_id)
        .open_bool(&mut open)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .frame(theme::popover_frame(p))
        .gap(4.0)
        .show(|ui| {
            ui.set_width(300.0);
            ui.set_max_height(360.0);
            if entries.is_empty() {
                ui.label(
                    RichText::new("No sessions yet. Start one in the main window.")
                        .font(theme::font(theme::TEXT_META))
                        .color(p.fg_muted),
                );
                return;
            }
            ScrollArea::vertical()
                .id_salt("quick-chat/session-list")
                .max_height(340.0)
                .show(ui, |ui| {
                    for (id, title, busy) in &entries {
                        let label = if *busy {
                            format!("{}  · Working", shorten(title, 30))
                        } else {
                            shorten(title, 34)
                        };
                        let selected = active.as_deref() == Some(id.as_str());
                        let item = widgets::menu_item_ex(
                            ui,
                            &label,
                            Some(Icon::MessageSquare),
                            None,
                            selected,
                            true,
                            p,
                        );
                        if item.clicked() {
                            chosen = Some(id.clone());
                        }
                    }
                });
        });
    if let Some(id) = chosen {
        if active.as_deref() != Some(id.as_str()) {
            app.open_session(id);
        }
        app.quick_chat.focus_composer = true;
        open = false;
    }
    app.quick_chat.session_menu = open && shown.is_some();
    if app.quick_chat.session_menu {
        // Keep the popup alive across passes until dismissed.
        ctx.request_repaint();
    }
}

fn feed(ui: &mut Ui, app: &mut RustChamber, p: &Palette, close: &mut bool) {
    let Some(chat) = app.model.active.as_ref() else {
        let mut pick = false;
        let mut open_main = false;
        ui.with_layout(Layout::top_down(Align::Center), |ui| {
            ui.add_space(48.0);
            ui.label(
                RichText::new("No session open")
                    .font(theme::font_semibold(theme::TEXT_UI_HEADER))
                    .color(p.fg),
            );
            ui.add_space(theme::SPACE_1);
            ui.label(
                RichText::new("Pick a session to see its latest messages here and keep chatting.")
                    .font(theme::font(theme::TEXT_META))
                    .color(p.fg_muted),
            );
            ui.add_space(theme::SPACE_3);
            if widgets::secondary_button(ui, "Switch session", Some(Icon::MessageSquare), p)
                .clicked()
            {
                pick = true;
            }
            if widgets::ghost_button(ui, "Open in main window", Some(Icon::ArrowUpRight), p)
                .clicked()
            {
                open_main = true;
            }
        });
        if pick {
            app.quick_chat.session_menu = true;
            ui.ctx().request_repaint();
        }
        if open_main {
            *close = true;
        }
        return;
    };
    let entries = feed_entries(&chat.messages, TAIL_LIMIT);
    let loading = chat.loading;
    let busy = chat.busy;
    let waiting = chat.awaiting_permission;
    let error = chat.error.clone();
    let show_empty_state = entries.is_empty() && chat.messages.is_empty();

    ScrollArea::vertical()
        .id_salt("quick-chat/feed")
        .auto_shrink([false, false])
        .stick_to_bottom(true)
        .show(ui, |ui| {
            let width = ui.available_width();
            ui.set_width(width);
            egui::Frame::new()
                .inner_margin(Margin::symmetric(14, 12))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.spacing_mut().item_spacing.y = 10.0;
                    if show_empty_state {
                        if loading {
                            ui.horizontal(|ui| {
                                ui.spinner();
                                ui.label(
                                    RichText::new("Loading messages…")
                                        .font(theme::font(theme::TEXT_META))
                                        .color(p.fg_muted),
                                );
                            });
                        } else {
                            ui.label(
                                RichText::new(
                                    "No messages yet. Type below to start the conversation.",
                                )
                                .font(theme::font(theme::TEXT_META))
                                .color(p.fg_muted),
                            );
                        }
                    }
                    for entry in &entries {
                        let id = Id::unique(("quick-chat-message", entry.id.as_str()));
                        match entry.role {
                            FeedRole::User => {
                                let available = ui.available_width();
                                ui.allocate_ui_with_layout(
                                    Vec2::new(available, 0.0),
                                    Layout::top_down(Align::Max),
                                    |ui| {
                                        ui.set_max_width(available * 0.86);
                                        egui::Frame::new()
                                            .fill(p.bg_soft)
                                            .stroke(Stroke::new(theme::HAIRLINE, p.border_soft))
                                            .corner_radius(CornerRadius::same(theme::radius::LG))
                                            .inner_margin(Margin::symmetric(10, 7))
                                            .show(ui, |ui| {
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(&entry.text)
                                                            .font(theme::font(theme::TEXT_MARKDOWN))
                                                            .color(p.fg),
                                                    )
                                                    .wrap(),
                                                );
                                            });
                                    },
                                );
                            }
                            FeedRole::Assistant => {
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = theme::SPACE_1;
                                    let (rect, _) =
                                        ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
                                    crate::icons::paint(
                                        ui,
                                        Icon::Spark,
                                        egui::Rect::from_center_size(
                                            rect.center(),
                                            Vec2::splat(12.0),
                                        ),
                                        p.fg_muted,
                                    );
                                    ui.label(
                                        RichText::new("Agent")
                                            .font(theme::font_medium(theme::TEXT_TAG))
                                            .color(p.fg_muted),
                                    );
                                });
                                ui.scope(|ui| {
                                    app.md.show_at(ui, id, &entry.text, p);
                                });
                            }
                        }
                    }
                    if waiting {
                        widgets::pill(
                            ui,
                            "Waiting for permission — open the main window to respond",
                            p.warning_text,
                            p.warning_soft,
                            Some(Icon::Shield),
                        );
                    }
                    if let Some(error) = error.as_deref() {
                        ui.add(
                            egui::Label::new(
                                RichText::new(error)
                                    .font(theme::font(theme::TEXT_META))
                                    .color(p.error_text),
                            )
                            .wrap(),
                        );
                    }
                    if busy {
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = theme::SPACE_2;
                            ui.spinner();
                            ui.label(
                                RichText::new("Working…")
                                    .font(theme::font(theme::TEXT_META))
                                    .color(p.fg_muted),
                            );
                        });
                    }
                });
        });
}

fn composer(ui: &mut Ui, app: &mut RustChamber, p: &Palette) {
    let Some(chat) = app.model.active.as_mut() else {
        ui.label(
            RichText::new("Open or start a session in the main window to send messages here.")
                .font(theme::font(theme::TEXT_META))
                .color(p.fg_muted),
        );
        return;
    };
    let session_id = chat.session.id.clone();
    let busy = chat.busy;
    let editor_id = Id::unique("quick-chat/editor");
    if app.quick_chat.focus_composer {
        app.quick_chat.focus_composer = false;
        ui.ctx()
            .memory_mut(|memory| memory.request_focus(editor_id));
    }
    let mut pending: Option<Action> = None;
    let mut send = false;

    egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(theme::HAIRLINE, p.border))
        .corner_radius(CornerRadius::same(theme::radius::LG))
        .inner_margin(Margin::same(8))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            let focused = ui.memory(|memory| memory.has_focus(editor_id));
            if focused {
                let shift = ui.input(|input| input.modifiers.shift);
                let mut submit = false;
                if !shift {
                    submit |= ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Enter));
                }
                submit |= ui.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::Enter));
                if submit {
                    send = true;
                }
            }
            ScrollArea::vertical()
                .id_salt("quick-chat/editor-scroll")
                .max_height(120.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.add(
                        egui::TextEdit::multiline(&mut chat.draft)
                            .id(editor_id)
                            .frame(egui::Frame::NONE)
                            .desired_rows(1)
                            .desired_width(f32::INFINITY)
                            .hint_text(
                                RichText::new("Message the agent…")
                                    .font(theme::font(theme::TEXT_MARKDOWN))
                                    .color(p.fg_muted),
                            )
                            .text_color(p.fg)
                            .font(theme::font(theme::TEXT_MARKDOWN)),
                    );
                });
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = theme::SPACE_2;
                ui.label(
                    RichText::new("Enter sends · Shift+Enter adds a line")
                        .font(theme::font(theme::TEXT_TAG))
                        .color(p.fg_faint),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing.x = theme::SPACE_2;
                    let can_send = !chat.draft.trim().is_empty();
                    ui.add_enabled_ui(can_send, |ui| {
                        let label = if busy && can_send { "Queue" } else { "Send" };
                        if widgets::primary_button(ui, label, Some(Icon::Send), p).clicked() {
                            send = true;
                        }
                    });
                    if busy
                        && widgets::ghost_button(ui, "Stop", Some(Icon::Stop), p)
                            .on_hover_text("Stop the running turn for this session")
                            .clicked()
                    {
                        pending = Some(Action::Interrupt(session_id.clone()));
                    }
                });
            });
        });

    if send {
        let text = chat.draft.trim().to_string();
        if !text.is_empty() {
            pending = Some(Action::Send {
                session_id: session_id.clone(),
                text,
                files: Vec::new(),
                delivery: if busy { "queue" } else { "steer" }.into(),
            });
            chat.draft.clear();
            ui.ctx()
                .memory_mut(|memory| memory.request_focus(editor_id));
        }
    }
    if let Some(action) = pending {
        app.backend.send(action);
        ui.ctx().request_repaint();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn transcript() -> Vec<Message> {
        serde_json::from_value(serde_json::json!([
            {
                "type": "user",
                "id": "u1",
                "text": "  First question  ",
                "time": { "created": 1.0 }
            },
            {
                "type": "assistant",
                "id": "a1",
                "content": [
                    { "type": "reasoning", "text": "hidden reasoning" },
                    { "type": "text", "text": "First **answer**" },
                    { "type": "tool", "id": "t1", "name": "bash", "executed": true, "state": { "status": "completed" } },
                    { "type": "text", "text": "Second paragraph" }
                ],
                "time": { "created": 2.0 }
            },
            {
                "type": "user",
                "id": "u2",
                "text": "   ",
                "time": { "created": 3.0 }
            },
            {
                "type": "system",
                "id": "s1",
                "text": "system notice",
                "time": { "created": 4.0 }
            },
            {
                "type": "assistant",
                "id": "a2",
                "content": [ { "type": "tool", "id": "t2", "name": "read", "executed": true, "state": { "status": "completed" } } ],
                "time": { "created": 5.0 }
            },
            {
                "type": "assistant",
                "id": "a3",
                "content": [ { "type": "text", "text": "Final answer" } ],
                "time": { "created": 6.0 }
            }
        ]))
        .expect("fixture transcript parses")
    }

    fn session(id: &str, title: &str, updated: f64, archived: bool) -> Session {
        let archived = archived.then_some(8.0);
        serde_json::from_value(serde_json::json!({
            "id": id,
            "projectID": "proj",
            "title": title,
            "time": { "created": 1.0, "updated": updated, "archived": archived }
        }))
        .expect("session fixture parses")
    }

    #[test]
    fn quick_chat_feed_keeps_text_messages_and_skips_tools_and_notices() {
        let entries = feed_entries(&transcript(), 10);
        let ids: Vec<&str> = entries.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(ids, vec!["u1", "a1", "a3"]);
        assert_eq!(entries[0].role, FeedRole::User);
        assert_eq!(entries[0].text, "First question");
        assert_eq!(entries[1].role, FeedRole::Assistant);
        assert_eq!(entries[1].text, "First **answer**\n\nSecond paragraph");
        assert!(!entries[1].text.contains("hidden reasoning"));
        assert_eq!(entries[2].text, "Final answer");
    }

    #[test]
    fn quick_chat_feed_returns_only_the_tail() {
        let entries = feed_entries(&transcript(), 2);
        let ids: Vec<&str> = entries.iter().map(|entry| entry.id.as_str()).collect();
        assert_eq!(ids, vec!["a1", "a3"]);
        assert!(feed_entries(&transcript(), 0).is_empty());
        assert!(feed_entries(&[], 5).is_empty());
    }

    #[test]
    fn quick_chat_switcher_sorts_recent_first_and_hides_archived() {
        let sessions = vec![
            session("old", "Old work", 10.0, false),
            session("hidden", "Archived work", 99.0, true),
            session("new", "New work", 30.0, false),
            session("mid", "Middle work", 20.0, false),
        ];
        let listed: Vec<&str> = switcher_sessions(&sessions)
            .into_iter()
            .map(|session| session.id.as_str())
            .collect();
        assert_eq!(listed, vec!["new", "mid", "old"]);
    }

    #[test]
    fn quick_chat_state_starts_closed_and_pin_starts_unset() {
        let state = State::default();
        assert!(!state.open);
        assert!(!state.session_menu);
        assert_eq!(state.last_pin, None);
    }

    #[test]
    fn quick_chat_viewport_and_titles_are_named() {
        let id = viewport_id();
        assert_eq!(id, ViewportId::from_hash_of("rchamber-quick-chat"));
        assert_eq!(shorten("A short title", 24), "A short title");
        let shortened = shorten(
            "A very long session title that will not fit in the header",
            24,
        );
        assert_eq!(shortened.chars().count(), 24);
        assert!(shortened.ends_with('…'));
    }
}

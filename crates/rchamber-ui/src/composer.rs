use std::sync::Arc;

use eframe::egui::text::{CCursor, CCursorRange, LayoutJob, TextFormat};
use eframe::egui::widgets::text_edit::TextEditState;
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Id, Key, Layout, Margin, Modifiers, Pos2,
    Rect, Response, RichText, ScrollArea, Sense, Stroke, StrokeKind, TextEdit, Ui, Vec2,
};
use rchamber_api::PromptFile;
use rchamber_api::models::{Agent, Model, ModelRef};
use rchamber_app::Action;
use rchamber_app::attachments::{self, AttachmentItem};

use crate::app::{RustChamber, menu_nav, menu_nav_focus, menu_nav_reset, menu_popup};
use crate::icons::{self, Icon};
use crate::motion;
use crate::theme::{self, Palette};
use crate::widgets;

const COLUMN_WIDTH: f32 = 760.0;
const COLUMN_PAD_MIN: f32 = 12.0;
const COLUMN_PAD_MAX: f32 = 16.0;
const BOX_RADIUS: u8 = 10;
pub(crate) const FORM_PAD_BOTTOM: f32 = 16.0;

const EDITOR_MIN_HEIGHT: f32 = 40.0;
const EDITOR_PAD_X: f32 = 12.0;
const EDITOR_PAD_TOP: f32 = 9.0;
const EDITOR_PAD_BOTTOM: f32 = 9.0;
const EDITOR_LINE_HEIGHT: f32 = 22.0;
const EDITOR_MAX_LINES: f32 = 8.0;
const EDITOR_MAX_HEIGHT: f32 =
    EDITOR_MAX_LINES * EDITOR_LINE_HEIGHT + EDITOR_PAD_TOP + EDITOR_PAD_BOTTOM;
const EDITOR_FONT: f32 = 14.0;

const FOOTER_PAD_X: f32 = 8.0;
const FOOTER_PAD_END: f32 = 8.0;
const FOOTER_PAD_Y: f32 = 5.0;
/// Square hit target for icon buttons in the composer footer.
const FOOTER_BUTTON: f32 = 30.0;
/// Diameter of the round send / stop button.
const FOOTER_SEND: f32 = 30.0;
const FOOTER_ICON: f32 = 16.0;
const FOOTER_SEND_GLYPH: f32 = 16.0;
const FOOTER_STOP_GLYPH: f32 = 13.0;
/// Gap between adjacent icons in the left cluster.
const FOOTER_GAP: f32 = 4.0;
/// Gap between controls in the right cluster (model, effort, agent, trailing icons).
const FOOTER_ITEM_GAP: f32 = 6.0;
/// Minimum space between the left icon cluster and the model controls.
const FOOTER_GROUP_GAP: f32 = 10.0;
const FOOTER_HEIGHT: f32 = FOOTER_BUTTON + FOOTER_PAD_Y * 2.0;
/// Content width from which the optional Layers / Goal icons are shown.
const FOOTER_OPTIONAL_MIN: f32 = 520.0;
/// Content width from which model, effort, and agent show their text labels.
const FOOTER_LABELS_MIN: f32 = 432.0;
/// Content width from which the icon-only effort and agent pickers stay visible.
const FOOTER_PICKERS_MIN: f32 = 300.0;
const LABEL_MAX_WIDTH: f32 = 900.0;
const FLIP_LABEL_CAP: f32 = 96.0;
const THINK_LABEL_CAP: f32 = 96.0;
/// Reserved width for the agent control when it shows a label. It includes a
/// small cushion so the icon-only fallback (one `FOOTER_BUTTON`) never exceeds
/// the reserved width when the label cap drops below the text threshold.
const AGENT_CHROME: f32 = 30.0;
const MODEL_CHROME: f32 = 36.0;
/// Reserved width for the effort control; same cushion as `AGENT_CHROME`.
const EFFORT_CHROME: f32 = 30.0;
const MODEL_LABEL_MIN: f32 = 48.0;

const MODEL_ROW: f32 = 31.0;
const MODEL_ROW_PAD: f32 = 6.0;
const MODEL_ROW_STAR: f32 = 18.0;
const MODEL_ROW_CHECK: f32 = 16.0;
const MODEL_ROW_SLOT_GAP: f32 = 4.0;
const MODEL_ROW_TRAILING: f32 = MODEL_ROW_PAD
    + MODEL_ROW_STAR
    + MODEL_ROW_SLOT_GAP
    + MODEL_ROW_CHECK
    + MODEL_ROW_SLOT_GAP
    + 6.0;

const QUEUE_ROW: f32 = 26.0;
const QUEUE_LIST_MAX: f32 = 160.0;
const QUEUE_ROW_INSET_START: f32 = 12.0;
const QUEUE_ROW_INSET_END: f32 = 8.0;

const ATTACHMENT_HEIGHT: f32 = 22.0;
const ATTACHMENT_NAME_MAX: f32 = 200.0;
const ATTACHMENT_ICON: f32 = 12.0;
const ATTACHMENT_REMOVE: f32 = 18.0;
const ATTACHMENT_GAP: f32 = 6.0;
const ATTACHMENT_ROW_TOP: f32 = 8.0;

const DOCK_GAP: f32 = 12.0;

const POPUP_GAP: f32 = 8.0;
const POPUP_EDGE: f32 = 8.0;
const POPUP_INSET: f32 = 8.0;
const POPUP_MIN_HEIGHT: f32 = 180.0;
const POPUP_MAX_HEIGHT: f32 = 420.0;
const POPUP_TEXT_INSET: f32 = 12.0;
const POPUP_ROW: f32 = 30.0;
const POPUP_LIMIT: usize = 20;

const FLIP_SECONDS: f32 = 0.180;
const QUEUE_EXPAND_SECONDS: f32 = 0.120;
const PICKER_ENTER_SECONDS: f32 = 0.090;
const GLASS_ENTER_SECONDS: f32 = 0.140;

const LARGE_PASTE_CHARS: usize = 2000;
const LARGE_PASTE_LINES: usize = 25;

#[derive(Clone, Copy, Debug, PartialEq)]
struct CaretAnchor {
    trigger: Rect,
}

#[derive(Clone, Copy, Debug)]
struct PopupPlacement {
    left: f32,
    bottom: f32,
    width: f32,
    max_height: f32,
}

#[derive(Clone, Debug)]
struct PickerItem {
    value: String,
    label: String,
    detail: String,
    icon: Icon,
    section: &'static str,
}

#[derive(Clone, Debug)]
struct Picker {
    kind: char,
    start_byte: usize,
    end_byte: usize,
    query: String,
    items: Vec<PickerItem>,
    width: f32,
}

impl Picker {
    fn index_id(&self) -> Id {
        Id::unique(("composer-picker-index", self.kind, self.start_byte))
    }
}

pub fn floating(
    ui: &mut Ui,
    app: &mut RustChamber,
    session_id: Option<String>,
    home: bool,
    bounds: Rect,
) {
    if bounds.width() < 40.0 || bounds.height() < 40.0 {
        return;
    }
    let ctx = ui.ctx().clone();
    let key = session_id.clone().unwrap_or_else(|| "home".into());
    let width = composer_width(bounds.width());
    let metrics_id = Id::unique(("composer-metrics", key.as_str(), home));
    let stored = ctx.memory(|memory| memory.data.get_temp::<(f32, f32)>(metrics_id));
    let editor = predicted_editor_height(ui, app, width, home);
    let queue = queue_strip_height(app, &ctx, &key, home);
    let attachment_row = app
        .model
        .attachment_items_for(session_id.as_deref().unwrap_or("home"))
        .is_empty();
    let dock = if !app.model.pending_permissions.is_empty() {
        ctx.memory(|memory| {
            memory
                .data
                .get_temp::<f32>(Id::unique(("composer-dock", key.as_str())))
        })
        .unwrap_or(88.0)
            + DOCK_GAP
    } else {
        0.0
    };
    let predicted = match stored {
        Some((total, _)) => total,
        None => {
            let attachment_row = if attachment_row {
                0.0
            } else {
                ATTACHMENT_HEIGHT + ATTACHMENT_ROW_TOP
            };
            (queue + attachment_row + editor + FOOTER_HEIGHT + dock).max(96.0)
        }
    };
    let mut position = Pos2::new(
        bounds.center().x - width / 2.0,
        (bounds.bottom() - FORM_PAD_BOTTOM - predicted).max(bounds.top() + 8.0),
    );

    let flip_id = Id::unique("composer-flip");
    let last_id = Id::unique("composer-placement");
    let now = ctx.input(|input| input.time);
    let previous = ctx.memory(|memory| memory.data.get_temp::<(String, Pos2)>(last_id));
    let mut flip = ctx
        .memory(|memory| memory.data.get_temp::<(f64, Vec2)>(flip_id))
        .unwrap_or((0.0, Vec2::ZERO));
    if let Some((previous_key, previous_pos)) = previous {
        let enters = previous_key != key && previous_key == "home" && !home;
        if enters && !motion::reduced_motion(&ctx) {
            flip = (now, previous_pos - position);
        }
    }
    let progress = if flip.0 > 0.0 {
        (((now - flip.0) as f32) / FLIP_SECONDS).clamp(0.0, 1.0)
    } else {
        1.0
    };
    if progress < 1.0 {
        let eased = motion::cubic_bezier(0.22, 1.0, 0.36, 1.0, progress);
        position += flip.1 * (1.0 - eased);
        ctx.request_repaint();
    }

    ctx.memory_mut(|memory| {
        memory
            .data
            .insert_temp(Id::unique(("composer-bounds", key.as_str(), home)), bounds);
    });
    let area = egui::Area::new(Id::unique(("composer-area", key.as_str(), home)))
        .order(egui::Order::Middle)
        .fixed_pos(position)
        .constrain(false)
        .show(&ctx, |ui| {
            ui.set_width(width);
            show(ui, app, session_id.clone(), home)
        });
    ctx.memory_mut(|memory| {
        memory.data.insert_temp(flip_id, flip);
        memory.data.insert_temp(
            last_id,
            (
                key.clone(),
                Pos2::new(
                    bounds.center().x - width / 2.0,
                    (bounds.bottom() - FORM_PAD_BOTTOM - predicted).max(bounds.top() + 8.0),
                ),
            ),
        );
    });
    let editor_height = area.inner;
    let total = area.response.rect.height();
    let changed = stored
        .map(|(stored_total, stored_editor)| {
            (stored_total - total).abs() > 0.5 || (stored_editor - editor_height).abs() > 0.5
        })
        .unwrap_or(true);
    ctx.memory_mut(|memory| {
        memory.data.insert_temp(metrics_id, (total, editor_height));
    });
    if changed || progress < 1.0 {
        ctx.request_repaint();
    }
}

pub fn reserved_height(ctx: &egui::Context, key: &str, home: bool) -> f32 {
    let id = Id::unique(("composer-metrics", key, home));
    ctx.memory(|memory| memory.data.get_temp::<(f32, f32)>(id))
        .map(|(total, _)| total)
        .unwrap_or(96.0)
}

fn composer_width(bounds_width: f32) -> f32 {
    let pad = if bounds_width >= 1024.0 {
        (bounds_width * 0.03).clamp(16.0, 24.0)
    } else {
        (bounds_width * 0.025).clamp(COLUMN_PAD_MIN, COLUMN_PAD_MAX)
    };
    (bounds_width - pad * 2.0).clamp(240.0, COLUMN_WIDTH)
}

fn queue_strip_height(app: &RustChamber, ctx: &egui::Context, key: &str, home: bool) -> f32 {
    if home {
        return 0.0;
    }
    let count = app
        .model
        .active
        .as_ref()
        .map(|chat| chat.inbox.len())
        .unwrap_or(0);
    if count == 0 {
        return 0.0;
    }
    if count == 1 {
        return QUEUE_ROW;
    }
    let expanded = ctx.memory(|memory| {
        memory
            .data
            .get_temp::<bool>(Id::unique(("queue-expanded", key)))
            .unwrap_or(true)
    });
    if !expanded {
        return QUEUE_ROW;
    }
    let rows = ((count - 1) as f32 * QUEUE_ROW).min(QUEUE_LIST_MAX);
    QUEUE_ROW + rows
}

fn predicted_editor_height(ui: &Ui, app: &RustChamber, width: f32, home: bool) -> f32 {
    let draft = if home {
        app.ui.home_draft.as_str()
    } else {
        app.model
            .active
            .as_ref()
            .map(|chat| chat.draft.as_str())
            .unwrap_or("")
    };
    let wrap = (width - EDITOR_PAD_X * 2.0 - 2.0).max(80.0);
    let galley = ui.fonts_mut(|fonts| {
        fonts.layout_job(editor_job(draft, &app.palette, wrap, EDITOR_LINE_HEIGHT))
    });
    galley
        .size()
        .y
        .max(EDITOR_LINE_HEIGHT)
        .clamp(EDITOR_MIN_HEIGHT, EDITOR_MAX_HEIGHT)
}

fn editor_job(text: &str, p: &Palette, wrap_width: f32, line_height: f32) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = wrap_width;
    job.keep_trailing_whitespace = true;
    let plain = TextFormat {
        font_id: theme::font(EDITOR_FONT),
        color: p.fg,
        line_height: Some(line_height),
        ..Default::default()
    };
    let mut cursor = 0;
    for span in token_spans(text) {
        if span.start_byte > cursor {
            job.append(&text[cursor..span.start_byte], 0.0, plain.clone());
        }
        job.append(
            &text[span.start_byte..span.end_byte],
            0.0,
            TextFormat {
                font_id: theme::font(EDITOR_FONT),
                color: p.blue,
                line_height: Some(line_height),
                ..Default::default()
            },
        );
        cursor = span.end_byte;
    }
    if cursor < text.len() {
        job.append(&text[cursor..], 0.0, plain);
    }
    job
}

#[derive(Clone, Copy)]
struct TokenSpan {
    start_byte: usize,
    end_byte: usize,
    start_char: usize,
    end_char: usize,
}

fn token_spans(text: &str) -> Vec<TokenSpan> {
    let chars: Vec<(usize, char)> = text.char_indices().collect();
    let mut spans = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        let (byte, trigger) = chars[index];
        if !matches!(trigger, '@' | '$' | '/' | '#') {
            index += 1;
            continue;
        }
        let boundary = index == 0 || chars[index - 1].1.is_whitespace();
        if !boundary {
            index += 1;
            continue;
        }
        let mut end = index + 1;
        while end < chars.len() && !chars[end].1.is_whitespace() {
            end += 1;
        }
        while end > index + 1 {
            let last = chars[end - 1].1;
            if matches!(
                last,
                ',' | '.' | ';' | ':' | '!' | '?' | ')' | ']' | '}' | '\'' | '"'
            ) {
                end -= 1;
            } else {
                break;
            }
        }
        if end > index + 1 {
            let end_byte = chars.get(end).map(|(byte, _)| *byte).unwrap_or(text.len());
            spans.push(TokenSpan {
                start_byte: byte,
                end_byte,
                start_char: index,
                end_char: end,
            });
        }
        index = end.max(index + 1);
    }
    let ends_with_whitespace = text
        .chars()
        .last()
        .map(|ch| ch.is_whitespace())
        .unwrap_or(true);
    if !ends_with_whitespace
        && let Some(last) = spans.last()
        && last.end_byte == text.len()
    {
        spans.pop();
    }
    spans
}

fn is_composing(ui: &Ui) -> bool {
    ui.input(|input| {
        input.events.iter().any(|event| {
            matches!(
                event,
                egui::Event::Ime(egui::ImeEvent::Preedit { text, .. }) if !text.is_empty()
            )
        })
    })
}

fn prepare_atomic_deletion(ui: &Ui, id: Id, text: &str) {
    if !ui.memory(|memory| memory.has_focus(id)) {
        return;
    }
    if is_composing(ui) {
        return;
    }
    let (backspace, delete, blocked) = ui.input(|input| {
        (
            input.key_pressed(Key::Backspace),
            input.key_pressed(Key::Delete),
            input.modifiers.any(),
        )
    });
    if (!backspace && !delete) || blocked {
        return;
    }
    let Some(mut state) = TextEditState::load(ui.ctx(), id) else {
        return;
    };
    let Some(range) = state.cursor.char_range() else {
        return;
    };
    if !range.is_empty() {
        return;
    }
    let cursor = range.primary.index.0;
    let hit = token_spans(text).into_iter().find(|span| {
        let inside = cursor > span.start_char && cursor < span.end_char;
        if backspace {
            cursor == span.end_char || inside
        } else {
            cursor == span.start_char || inside
        }
    });
    if let Some(span) = hit {
        state.cursor.set_char_range(Some(CCursorRange::two(
            CCursor::new(span.start_char),
            CCursor::new(span.end_char),
        )));
        state.store(ui.ctx(), id);
    }
}

fn paint_chips(
    ui: &mut Ui,
    output: &egui::widgets::text_edit::TextEditOutput,
    text: &str,
    text_id: Id,
    clip: Rect,
) {
    let spans = token_spans(text);
    if spans.is_empty() {
        return;
    }
    let mut chips: Vec<(TokenSpan, Rect)> = Vec::new();
    let mut row_start = 0;
    for placed in &output.galley.rows {
        let count = placed.row.glyphs.len();
        let row_end = row_start + count;
        for span in &spans {
            let start = span.start_char.max(row_start);
            let end = span.end_char.min(row_end);
            if start >= end {
                continue;
            }
            let first = &placed.row.glyphs[start - row_start];
            let last = &placed.row.glyphs[end - 1 - row_start];
            let first_rect = first.logical_rect();
            let last_rect = last.logical_rect();
            let height = (EDITOR_FONT * 1.3).min(placed.rect().height());
            let center_y = output.galley_pos.y + placed.rect().center().y;
            let rect = Rect::from_min_max(
                Pos2::new(
                    output.galley_pos.x + placed.pos.x + first_rect.left() - 5.0,
                    center_y - height / 2.0,
                ),
                Pos2::new(
                    output.galley_pos.x + placed.pos.x + last_rect.right() + 5.0,
                    center_y + height / 2.0,
                ),
            );
            if rect.intersects(clip) {
                chips.push((*span, rect));
            }
        }
        row_start = row_end + usize::from(placed.ends_with_newline);
    }
    if chips.is_empty() {
        return;
    }
    let mut clicked = None;
    for (span, rect) in &chips {
        let response = ui.interact(
            *rect,
            Id::unique(("composer-chip", text_id, span.start_byte)),
            Sense::click(),
        );
        if response.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if response.clicked() {
            clicked = Some(*span);
        }
    }
    if let Some(span) = clicked {
        if let Some(mut state) = TextEditState::load(ui.ctx(), text_id) {
            state.cursor.set_char_range(Some(CCursorRange::two(
                CCursor::new(span.start_char),
                CCursor::new(span.end_char),
            )));
            state.store(ui.ctx(), text_id);
        }
        ui.memory_mut(|memory| memory.request_focus(text_id));
    }
}

fn should_submit_enter(
    modifiers: Modifiers,
    expanded: bool,
    configured: bool,
    enter_to_send: bool,
) -> bool {
    let modifier_enter = modifiers.command || modifiers.ctrl || modifiers.mac_cmd;
    if expanded {
        return modifier_enter;
    }
    if !configured {
        return !modifiers.shift && (!modifiers.alt || modifier_enter);
    }
    let sends_with_enter = enter_to_send && !modifiers.shift && !modifiers.alt;
    modifier_enter || sends_with_enter
}

fn insert_text_at_caret(ctx: &egui::Context, id: Id, buffer: &mut String, text: &str) {
    let count = buffer.chars().count();
    let Some(mut state) = TextEditState::load(ctx, id) else {
        buffer.push_str(text);
        return;
    };
    let range = state
        .cursor
        .char_range()
        .unwrap_or_else(|| CCursorRange::one(CCursor::new(count)));
    let start = range.primary.index.0.min(count);
    let end = range.secondary.index.0.min(count);
    let (from, to) = (start.min(end), start.max(end));
    let chars: Vec<char> = buffer.chars().collect();
    let head: String = chars[..from].iter().collect();
    let tail: String = chars[to..].iter().collect();
    let caret = from + text.chars().count();
    *buffer = format!("{head}{text}{tail}");
    state
        .cursor
        .set_char_range(Some(CCursorRange::one(CCursor::new(caret))));
    state.store(ctx, id);
}

fn selection_text(ctx: &egui::Context, id: Id, buffer: &str) -> Option<String> {
    let state = TextEditState::load(ctx, id)?;
    let range = state.cursor.char_range()?;
    if range.is_empty() {
        return None;
    }
    let chars: Vec<char> = buffer.chars().collect();
    let start = range.primary.index.0.min(chars.len());
    let end = range.secondary.index.0.min(chars.len());
    let (from, to) = (start.min(end), start.max(end));
    Some(chars[from..to].iter().collect())
}

fn looks_like_url(text: &str) -> bool {
    let trimmed = text.trim();
    (trimmed.starts_with("http://") || trimmed.starts_with("https://"))
        && !trimmed
            .split_whitespace()
            .nth(1)
            .is_some_and(|rest| !rest.is_empty())
}

fn is_large_plain_text_paste(text: &str) -> bool {
    if text.trim().is_empty() {
        return false;
    }
    if text.chars().count() >= LARGE_PASTE_CHARS {
        return true;
    }
    text.chars().filter(|ch| *ch == '\n').count() + 1 >= LARGE_PASTE_LINES
}

pub fn show(ui: &mut Ui, app: &mut RustChamber, session_id: Option<String>, home: bool) -> f32 {
    let p = app.palette.clone();
    let key = session_id.clone().unwrap_or_else(|| "home".into());
    let mut draft = if home {
        std::mem::take(&mut app.ui.home_draft)
    } else {
        app.model
            .active
            .as_mut()
            .map(|chat| std::mem::take(&mut chat.draft))
            .unwrap_or_default()
    };
    if let Ok(value) = std::env::var("RCHAMBER_DEBUG_DRAFT") {
        draft = match value.as_str() {
            "at" => "@".into(),
            "slash" => "/".into(),
            "dollar" => "$".into(),
            "hash" => "#".into(),
            _ => draft,
        };
    }
    // A finished dictation lands in the editable draft; it is never sent here.
    let dictation_arrived = app.voice.take_transcript(&key).is_some_and(|transcript| {
        draft = rchamber_app::voice::append_transcript(&draft, &transcript);
        true
    });
    let pending: Vec<rchamber_app::PendingPermission> =
        app.model.pending_asks().into_iter().cloned().collect();
    let pending_index =
        rchamber_app::state::clamp_dock_index(app.ui.pending_dock_index, pending.len());
    app.ui.pending_dock_index = pending_index;
    let busy = app
        .model
        .active
        .as_ref()
        .map(|chat| chat.busy)
        .unwrap_or(false);
    let inbox = app
        .model
        .active
        .as_ref()
        .map(|chat| chat.inbox.clone())
        .unwrap_or_default();
    let mut actions: Vec<Action> = Vec::new();
    let mut send = false;
    let mut send_now = false;
    let text_id = Id::unique(("composer-text", &session_id));
    let shell_id = Id::unique(("composer-shell-mode", &key));
    let mut shell_mode = ui.memory(|memory| {
        memory
            .data
            .get_temp::<bool>(shell_id)
            .unwrap_or(false)
    });
    if !shell_mode && draft == "!" {
        draft.clear();
        shell_mode = true;
        set_cursor_to_end(ui.ctx(), text_id, &draft);
    }
    let attachments = app.model.attachment_items_for(&key).to_vec();
    let has_attachments = !attachments.is_empty();
    let mut remove_attachment: Option<usize> = None;

    let focused = ui.memory(|memory| memory.has_focus(text_id));
    let composing = is_composing(ui);
    if shell_mode && focused && !composing {
        let exit = ui.input_mut(|input| {
            input.consume_key(Modifiers::NONE, Key::Escape)
                || (draft.is_empty() && input.consume_key(Modifiers::NONE, Key::Backspace))
        });
        if exit {
            shell_mode = false;
        }
    }

    let box_rect_id = Id::unique(("composer-box-rect", &key));
    let previous_box = ui.memory(|memory| memory.data.get_temp::<Rect>(box_rect_id));
    if let Some(rect) = previous_box {
        let catch = ui.interact(
            rect,
            Id::unique(("composer-box-focus", &key)),
            Sense::click(),
        );
        if catch.clicked() {
            set_cursor_to_end(ui.ctx(), text_id, &draft);
        }
    }

    let paste_offer_id = Id::unique(("composer-paste-offer", &key));
    let mut paste_offer = ui.memory(|memory| memory.data.get_temp::<(u64, String)>(paste_offer_id));

    let mut picker = if shell_mode {
        None
    } else {
        composer_picker(ui.ctx(), app, &draft, text_id)
    };
    if !shell_mode && focused && !composing && picker.is_none() && paste_offer.is_none() {
        let shift = ui.input(|input| input.modifiers.shift);
        let tab = ui.input_mut(|input| {
            input.consume_key(Modifiers::NONE, Key::Tab)
                || input.consume_key(Modifiers::SHIFT, Key::Tab)
        });
        if tab {
            cycle_agent(app, home, shift, &mut actions);
            ui.memory_mut(|memory| memory.request_focus(text_id));
        }
    }
    if let Some(offer) = paste_offer.clone() {
        if focused && !composing {
            let escape = ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape));
            let enter = ui.input_mut(|input| {
                input.consume_key(Modifiers::NONE, Key::Enter)
                    || input.consume_key(Modifiers::COMMAND, Key::Enter)
            });
            if escape || enter {
                if enter {
                    attach_pasted_text(app, &key, &offer.1, ui.ctx(), text_id, &mut draft);
                } else {
                    paste_offer = None;
                }
                ui.memory_mut(|memory| memory.data.remove_temp::<(u64, String)>(paste_offer_id));
            }
        }
    } else if focused
        && !composing
        && let Some(selected) = intercept_paste(ui, text_id, &draft)
    {
        match selected {
            PasteIntercept::Url { selection, url } => {
                let link = format!("[{selection}]({url})");
                insert_text_at_caret(ui.ctx(), text_id, &mut draft, &link);
            }
            PasteIntercept::Large(text) => {
                let offer = (ui.input(|input| input.time) as u64, text);
                ui.memory_mut(|memory| memory.data.insert_temp(paste_offer_id, offer.clone()));
                paste_offer = Some(offer);
            }
            PasteIntercept::Image(image) => {
                attach_pasted_image(app, &key, &image, ui.ctx());
            }
        }
    }

    if let Some(ask) = pending.get(pending_index)
        && !composing
        && picker.is_none()
    {
        let request = ask.request();
        let (once, reject) = ui.input_mut(|input| {
            (
                input.consume_key(Modifiers::ALT, Key::Enter),
                input.consume_key(Modifiers::ALT, Key::Backspace),
            )
        });
        let empty = draft.trim().is_empty();
        let (plain, escape) = if empty && focused {
            ui.input_mut(|input| {
                (
                    input.consume_key(Modifiers::NONE, Key::Enter),
                    input.consume_key(Modifiers::NONE, Key::Escape),
                )
            })
        } else {
            (false, false)
        };
        let decision = if once || plain {
            Some("once")
        } else if reject || escape {
            Some("reject")
        } else {
            None
        };
        if let Some(decision) = decision {
            actions.push(Action::ReplyPermission {
                session_id: request.session_id.clone(),
                request_id: request.id.clone(),
                decision: decision.into(),
                message: None,
            });
        }
    }

    if picker.is_none() && paste_offer.is_none() && focused && !composing {
        let modifiers = ui.input(|input| input.modifiers);
        if ui.input(|input| input.key_pressed(Key::Enter)) {
            let submit = should_submit_enter(modifiers, false, false, false);
            ui.input_mut(|input| input.consume_key(modifiers, Key::Enter));
            if submit {
                send = true;
                send_now = modifiers.command || modifiers.ctrl || modifiers.mac_cmd;
            } else {
                insert_text_at_caret(ui.ctx(), text_id, &mut draft, "\n");
            }
        }
    }

    if let Some(picker) = picker.as_mut() {
        picker_keyboard(ui, picker, focused && !composing, &mut draft, text_id);
    }
    if picker
        .as_ref()
        .is_some_and(|picker| picker.items.is_empty())
        && is_usage_command(app, &draft)
    {
        // Enter accepted the local /usage item; run it now instead of requiring a second Enter.
        send = true;
    }
    if picker
        .as_ref()
        .is_some_and(|picker| picker.items.is_empty())
    {
        picker = None;
    }

    let dock = if pending.get(pending_index).is_some() {
        let height = permission_dock(ui, app, &p, &pending, pending_index, &mut actions);
        ui.add_space(DOCK_GAP);
        height
    } else {
        0.0
    };
    ui.memory_mut(|memory| {
        memory
            .data
            .insert_temp(Id::unique(("composer-dock", &key)), dock)
    });

    crate::goals::strip(ui, app, session_id.as_deref(), home, &p, &mut actions);

    let mut caret_anchor: Option<CaretAnchor> = None;
    let mut editor_height = 0.0;
    let frame = egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(
            theme::BORDER,
            if focused { p.accent_border } else { p.border },
        ))
        .corner_radius(BOX_RADIUS)
        .inner_margin(Margin::ZERO);

    let box_response = frame.show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        if !home && !inbox.is_empty() {
            queued_messages_strip(
                ui,
                app,
                &p,
                &inbox,
                session_id.as_deref(),
                &mut draft,
                text_id,
                &mut actions,
            );
        }

        if !attachments.is_empty() {
            egui::Frame::new()
                .inner_margin(Margin {
                    left: 12,
                    right: 12,
                    top: ATTACHMENT_ROW_TOP as i8,
                    bottom: 0,
                })
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing = Vec2::new(ATTACHMENT_GAP, ATTACHMENT_GAP);
                        for (index, item) in attachments.iter().enumerate() {
                            file_chip(ui, &p, item, index, &mut remove_attachment);
                        }
                    });
                });
        }

        prepare_atomic_deletion(ui, text_id, &draft);
        let palette = p.clone();
        let mut layouter = move |ui: &Ui, buffer: &dyn egui::TextBuffer, wrap_width: f32| {
            ui.fonts_mut(|fonts| {
                fonts.layout_job(editor_job(
                    buffer.as_str(),
                    &palette,
                    wrap_width,
                    EDITOR_LINE_HEIGHT,
                ))
            })
        };
        let hint = placeholder_text(ui, home, busy, shell_mode);
        if ui
            .ctx()
            .data_mut(|data| data.remove_temp::<bool>(Id::unique("focus-composer-once")))
            .unwrap_or(false)
        {
            ui.ctx().memory_mut(|memory| memory.request_focus(text_id));
        }
        if ui.input(|input| input.modifiers.shift && input.key_pressed(Key::Enter))
            && let Some(state) = TextEditState::load(ui.ctx(), text_id)
        {
            let caret = state
                .cursor
                .char_range()
                .map(|range| range.primary.index.0)
                .unwrap_or_else(|| draft.chars().count());
            let byte = char_to_byte(&draft, caret);
            let line_start = draft[..byte]
                .rfind('\n')
                .map(|index| index + 1)
                .unwrap_or(0);
            let line = &draft[line_start..byte];
            let indent_len = line.len() - line.trim_start().len();
            let trimmed = line.trim_start();
            if let Some((number, _)) = trimmed.split_once(". ")
                && !number.is_empty()
                && number.chars().all(|ch| ch.is_ascii_digit())
                && let Ok(number) = number.parse::<u32>()
            {
                ui.input_mut(|input| {
                    input.consume_key(Modifiers::SHIFT, Key::Enter);
                });
                let indent = &line[..indent_len];
                let insert = format!("\n{indent}{}. ", number + 1);
                draft.insert_str(byte, &insert);
                if let Some(mut state) = TextEditState::load(ui.ctx(), text_id) {
                    state
                        .cursor
                        .set_char_range(Some(CCursorRange::one(CCursor::new(
                            caret + insert.chars().count(),
                        ))));
                    state.store(ui.ctx(), text_id);
                }
                ui.ctx().memory_mut(|memory| memory.request_focus(text_id));
            }
        }
        let scroll = ScrollArea::vertical()
            .id_salt(("composer-editor", &session_id))
            .max_height(EDITOR_MAX_HEIGHT)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                ui.spacing_mut().item_spacing = Vec2::ZERO;
                let editor_width = ui.available_width().max(40.0);
                ui.set_width(editor_width);
                let output = TextEdit::multiline(&mut draft)
                    .id(text_id)
                    .event_filter(egui::EventFilter {
                        tab: true,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        ..Default::default()
                    })
                    .frame(egui::Frame::NONE.inner_margin(Margin {
                        left: EDITOR_PAD_X as i8,
                        right: EDITOR_PAD_X as i8,
                        top: EDITOR_PAD_TOP as i8,
                        bottom: EDITOR_PAD_BOTTOM as i8,
                    }))
                    .min_size(Vec2::new(0.0, EDITOR_MIN_HEIGHT))
                    .desired_rows(1)
                    .desired_width(editor_width)
                    .hint_text(
                        RichText::new(hint)
                            .font(theme::font(EDITOR_FONT))
                            .color(p.fg_muted),
                    )
                    .text_color(p.fg)
                    .font(theme::font(EDITOR_FONT))
                    .layouter(&mut layouter)
                    .show(ui);
                caret_follow(ui, &output, focused, text_id, &draft);
                output
            });
        editor_height = scroll.inner_rect.height();
        let output = scroll.inner;
        let click_below_text = ui.input(|input| {
            input
                .pointer
                .primary_clicked()
                .then(|| input.pointer.interact_pos())
                .flatten()
        });
        if click_lands_below_text(
            output.response.rect,
            output.galley_pos.y + output.galley.size().y,
            click_below_text,
        ) {
            set_cursor_to_end(ui.ctx(), text_id, &draft);
        }
        if !shell_mode {
            paint_chips(ui, &output, &draft, text_id, scroll.inner_rect);
        }
        caret_anchor = caret_anchor_of(&output, &draft, text_id);
        if let Some(anchor) = caret_anchor {
            ui.memory_mut(|memory| {
                memory
                    .data
                    .insert_temp(Id::unique(("composer-caret", &key)), anchor)
            });
        } else {
            ui.memory_mut(|memory| {
                memory.data.insert_temp(
                    Id::unique(("composer-caret", &key)),
                    Option::<CaretAnchor>::None,
                )
            });
        }

        dictation_status_row(ui, app, &p, &key);
        composer_footer(
            ui,
            app,
            &p,
            text_id,
            home,
            busy,
            &mut draft,
            has_attachments,
            &key,
            &mut actions,
            &mut send,
            &mut shell_mode,
            shell_id,
        );
        if dictation_arrived {
            ui.ctx().memory_mut(|memory| memory.request_focus(text_id));
        }
    });
    let composer_rect = box_response.response.rect;
    ui.memory_mut(|memory| memory.data.insert_temp(box_rect_id, composer_rect));
    if focused {
        ui.painter().rect_stroke(
            composer_rect.expand(1.0),
            CornerRadius::same(BOX_RADIUS + 1),
            Stroke::new(theme::HAIRLINE, p.focus_ring),
            StrokeKind::Outside,
        );
    }

    let dragging_files = ui.input(|input| !input.raw.hovered_files.is_empty());
    if dragging_files {
        ui.painter().rect_stroke(
            composer_rect.expand(2.0),
            CornerRadius::same(BOX_RADIUS),
            Stroke::new(2.0, p.primary),
            StrokeKind::Middle,
        );
        ui.painter().rect_filled(
            composer_rect,
            CornerRadius::same(BOX_RADIUS),
            p.over(p.card, p.alpha(p.bg, 230)),
        );
        let label = if ui.input(|input| {
            input
                .raw
                .hovered_files
                .iter()
                .any(|file| file.path.is_some())
        }) {
            "Drop files here to attach"
        } else {
            "Drop to insert as mention"
        };
        ui.painter().text(
            composer_rect.center(),
            Align2::CENTER_CENTER,
            label,
            theme::font(12.5),
            p.fg_muted,
        );
        ui.ctx().set_cursor_icon(egui::CursorIcon::Copy);
    }

    let dropped: Vec<std::path::PathBuf> = ui.input(|input| {
        input
            .raw
            .dropped_files
            .iter()
            .map(|file| file.path().to_path_buf())
            .collect()
    });
    if !dropped.is_empty() {
        let (items, errors) = attachments::prepare_paths(&dropped, app.model.workspace.as_deref());
        for item in items {
            app.model.add_attachment(&key, item);
        }
        for error in errors {
            app.model.toast(rchamber_app::ToastKind::Warning, error);
        }
    }

    if let Some(index) = remove_attachment {
        app.model.remove_attachment(&key, index);
    }

    if shell_mode {
        if send && !draft.trim().is_empty() {
            if let Some(id) = &session_id {
                actions.push(Action::RunShell {
                    session_id: id.clone(),
                    command: draft.trim().to_string(),
                });
                draft.clear();
                app.model.clear_attachments(&key);
                shell_mode = false;
            } else {
                app.model.toast(
                    rchamber_app::ToastKind::Warning,
                    "Open a session to run a shell command",
                );
            }
        }
    } else if send && (!draft.trim().is_empty() || app.model.has_attachments(&key)) {
        let raw = draft.clone();
        let mut handled = false;
        if is_usage_command(app, &raw) {
            if session_id.is_some() {
                open_usage(app);
            } else {
                app.model.toast(
                    rchamber_app::ToastKind::Warning,
                    "Open a session to view usage",
                );
            }
            draft.clear();
            handled = true;
        } else if let Some((id, name, args)) = extension_command(app, &raw) {
            app.backend
                .send(Action::ExtensionCommand { id, name, args });
            draft.clear();
            if home {
                app.ui.home_draft.clear();
            } else if let Some(chat) = &mut app.model.active {
                chat.draft.clear();
            }
            handled = true;
        }
        if !handled {
            let (text, guide) = expand_extension_command(&raw);
            let mut files = app.model.attachments_for(&key);
            if let Some(guide) = guide {
                files.push(guide);
            }
            let delivery = if busy && !send_now { "queue" } else { "steer" };
            if home {
                let model = current_model(app);
                let agent = current_agent(app);
                let directory = app.home_target_directory();
                if let Some(target) = app.ui.home_project.clone()
                    && target != crate::app::CHATS_TARGET
                {
                    app.model.workspace_store.mark_active_project(&target);
                }
                if let Some(target) = app.ui.home_project.clone() {
                    app.model.workspace_store.new_session_drafts.remove(&target);
                }
                app.model.workspace_store.save();
                actions.push(Action::CreateSession {
                    directory,
                    prompt: Some(text),
                    files,
                    model,
                    agent,
                    allow_all: app.ui.home_allow_all,
                });
                draft.clear();
            } else if let Some(id) = &session_id {
                if let Some(session) = app.model.sessions.iter().find(|session| &session.id == id)
                    && !app.model.is_work(session)
                {
                    app.model.set_work_local(id, true);
                    actions.push(Action::SetSessionWork {
                        id: id.clone(),
                        work: true,
                    });
                }
                actions.push(Action::Send {
                    session_id: id.clone(),
                    text,
                    files,
                    delivery: delivery.into(),
                });
                ui.memory_mut(|memory| {
                    memory
                        .data
                        .insert_temp(Id::unique(("chat-pin", id.as_str())), true)
                });
                draft.clear();
            }
            app.model.clear_attachments(&key);
        }
    }
    ui.memory_mut(|memory| {
        memory.data.insert_temp(shell_id, shell_mode);
    });

    if home {
        app.ui.home_draft = draft.clone();
    } else if let Some(chat) = &mut app.model.active {
        chat.draft = draft.clone();
    }

    if let Some(picker) = picker.as_ref() {
        let anchor = ui
            .memory(|memory| {
                memory
                    .data
                    .get_temp::<CaretAnchor>(Id::unique(("composer-caret", &key)))
            })
            .or(caret_anchor);
        let area = ui
            .memory(|memory| {
                memory
                    .data
                    .get_temp::<Rect>(Id::unique(("composer-bounds", &key)))
            })
            .unwrap_or_else(|| ui.ctx().content_rect());
        let mut accepted: Option<String> = None;
        if let Some(anchor) = anchor {
            accepted =
                composer_autocomplete_popup(ui.ctx(), &p, picker, anchor, composer_rect, area);
        }
        if let Some(value) = accepted {
            if let Some(caret) = apply_picker_choice(&mut draft, picker, &value)
                && let Some(mut state) = TextEditState::load(ui.ctx(), text_id)
            {
                state
                    .cursor
                    .set_char_range(Some(CCursorRange::one(CCursor::new(caret))));
                state.store(ui.ctx(), text_id);
            }
            ui.ctx().memory_mut(|memory| memory.request_focus(text_id));
            ui.memory_mut(|memory| memory.data.remove_temp::<usize>(picker.index_id()));
            if picker.kind == '/' && value == "usage" && is_usage_command(app, &draft) {
                if session_id.is_some() {
                    open_usage(app);
                } else {
                    app.model.toast(
                        rchamber_app::ToastKind::Warning,
                        "Open a session to view usage",
                    );
                }
                draft.clear();
            }
        }
        if home {
            app.ui.home_draft = draft.clone();
        } else if let Some(chat) = &mut app.model.active {
            chat.draft = draft.clone();
        }
    } else {
        ui.memory_mut(|memory| {
            memory
                .data
                .insert_temp(Id::unique("composer-picker-open"), false)
        });
    }

    if let Some(offer) = paste_offer {
        let mut resolved: Option<bool> = None;
        let area = egui::Area::new(Id::unique(("composer-paste-choice", &key)))
            .order(egui::Order::Foreground)
            .fixed_pos(Pos2::new(
                composer_rect.left() + 12.0,
                composer_rect.top() - 8.0,
            ))
            .pivot(egui::Align2::LEFT_BOTTOM)
            .show(ui.ctx(), |ui| {
                resolved = large_text_paste_choice(ui, &p);
            });
        ui.ctx().move_to_top(area.response.layer_id);
        match resolved {
            Some(true) => {
                attach_pasted_text(app, &key, &offer.1, ui.ctx(), text_id, &mut draft);
                ui.memory_mut(|memory| memory.data.remove_temp::<(u64, String)>(paste_offer_id));
                ui.memory_mut(|memory| memory.request_focus(text_id));
            }
            Some(false) => {
                insert_text_at_caret(ui.ctx(), text_id, &mut draft, &offer.1);
                ui.memory_mut(|memory| memory.data.remove_temp::<(u64, String)>(paste_offer_id));
                ui.memory_mut(|memory| memory.request_focus(text_id));
            }
            None => {}
        }
    }

    if home {
        app.ui.home_draft = draft.clone();
    } else if let Some(chat) = &mut app.model.active {
        chat.draft = draft.clone();
    }

    if home && app.ui.focus_home_composer {
        ui.memory_mut(|memory| memory.request_focus(text_id));
        app.ui.focus_home_composer = false;
    }
    let first_focus = Id::unique(("composer-first-focus", &key));
    let seen = ui.memory(|memory| memory.data.get_temp::<bool>(first_focus).unwrap_or(false));
    if !seen && !app.ui.model_menu && !app.ui.agent_menu {
        ui.memory_mut(|memory| {
            memory.request_focus(text_id);
            memory.data.insert_temp(first_focus, true);
        });
    }

    for action in actions {
        app.backend.send(action);
    }
    app.model.save_draft();
    editor_height
}

#[derive(Clone, Copy, Debug, Default)]
struct PasteEvents {
    text: bool,
    image: bool,
    command: bool,
}

impl PasteEvents {
    fn wants_image(self) -> bool {
        !self.text && (self.image || self.command)
    }
}

fn paste_events(events: &[egui::Event]) -> PasteEvents {
    let mut found = PasteEvents::default();
    for event in events {
        match event {
            egui::Event::Paste(text) if !text.is_empty() => found.text = true,
            egui::Event::PasteImage(_) => found.image = true,
            egui::Event::Key {
                key,
                pressed: true,
                modifiers,
                ..
            } if (*key == Key::Paste
                || (*key == Key::V && (modifiers.command || modifiers.ctrl))) =>
            {
                found.command = true;
            }
            _ => {}
        }
    }
    found
}

enum PasteIntercept {
    Url { selection: String, url: String },
    Large(String),
    Image(image::RgbaImage),
}

fn intercept_paste(ui: &Ui, text_id: Id, draft: &str) -> Option<PasteIntercept> {
    let pasted = ui.input(|input| {
        input.events.iter().find_map(|event| match event {
            egui::Event::Paste(text) if !text.is_empty() => Some(text.clone()),
            _ => None,
        })
    });
    if let Some(pasted) = pasted {
        if looks_like_url(&pasted)
            && let Some(selection) = selection_text(ui.ctx(), text_id, draft)
        {
            let trimmed = selection.trim();
            if !trimmed.is_empty() && !selection.contains('\n') {
                ui.input_mut(|input| {
                    input
                        .events
                        .retain(|event| !matches!(event, egui::Event::Paste(_)))
                });
                return Some(PasteIntercept::Url {
                    selection,
                    url: pasted.trim().to_string(),
                });
            }
        }
        if is_large_plain_text_paste(&pasted) {
            ui.input_mut(|input| {
                input
                    .events
                    .retain(|event| !matches!(event, egui::Event::Paste(_)))
            });
            return Some(PasteIntercept::Large(pasted));
        }
        return None;
    }
    pasted_image(ui).map(PasteIntercept::Image)
}

fn pasted_image(ui: &Ui) -> Option<image::RgbaImage> {
    let (events, native) = ui.input(|input| {
        let native = input.events.iter().find_map(|event| match event {
            egui::Event::PasteImage(image) => Some(image.clone()),
            _ => None,
        });
        (paste_events(&input.events), native)
    });
    if !events.wants_image() {
        return None;
    }
    ui.input_mut(|input| {
        input
            .events
            .retain(|event| !matches!(event, egui::Event::PasteImage(_)))
    });
    let clipboard = arboard::Clipboard::new()
        .ok()
        .and_then(|mut clipboard| clipboard.get_image().ok())
        .and_then(|image| {
            image::RgbaImage::from_raw(
                image.width as u32,
                image.height as u32,
                image.bytes.into_owned(),
            )
        });
    clipboard.or_else(|| {
        native.and_then(|image| {
            let bytes = image
                .pixels
                .iter()
                .flat_map(|pixel| pixel.to_srgba_unmultiplied())
                .collect();
            image::RgbaImage::from_raw(image.size[0] as u32, image.size[1] as u32, bytes)
        })
    })
}

fn save_pasted_image(ctx: &egui::Context, image: &image::RgbaImage) -> Option<std::path::PathBuf> {
    let index = ctx.memory_mut(|memory| {
        let id = Id::unique("composer-pasted-image");
        let next = memory.data.get_temp::<usize>(id).unwrap_or(0) + 1;
        memory.data.insert_temp(id, next);
        next
    });
    let path = std::env::temp_dir().join(format!("rchamber-pasted-image-{index}.png"));
    image.save(&path).ok()?;
    Some(path)
}

fn attach_pasted_image(
    app: &mut RustChamber,
    key: &str,
    image: &image::RgbaImage,
    ctx: &egui::Context,
) {
    let Some(path) = save_pasted_image(ctx, image) else {
        app.model.toast(
            rchamber_app::ToastKind::Warning,
            "Could not save the pasted image",
        );
        return;
    };
    match attachments::prepare_path(&path, app.model.workspace.as_deref()) {
        Ok(items) => {
            for item in items {
                app.model.add_attachment(key, item);
            }
        }
        Err(error) => app.model.toast(rchamber_app::ToastKind::Warning, error),
    }
}

fn attach_pasted_text(
    app: &mut RustChamber,
    key: &str,
    text: &str,
    ctx: &egui::Context,
    text_id: Id,
    draft: &mut String,
) {
    let index = ctx.memory_mut(|memory| {
        let id = Id::unique("composer-pasted-context");
        let next = memory.data.get_temp::<usize>(id).unwrap_or(0) + 1;
        memory.data.insert_temp(id, next);
        next
    });
    let name = format!("pasted-context-{index}.txt");
    let path = std::env::temp_dir().join(format!("rchamber-{name}"));
    if std::fs::write(&path, text).is_ok() {
        match attachments::prepare_path(&path, app.model.workspace.as_deref()) {
            Ok(items) => {
                for item in items {
                    app.model.add_attachment(key, item);
                }
                insert_text_at_caret(ctx, text_id, draft, &format!("[{name}] "));
                app.model
                    .toast(rchamber_app::ToastKind::Info, format!("Attached {name}"));
            }
            Err(error) => {
                app.model.toast(rchamber_app::ToastKind::Warning, error);
                insert_text_at_caret(ctx, text_id, draft, text);
            }
        }
    } else {
        insert_text_at_caret(ctx, text_id, draft, text);
    }
}

fn large_text_paste_choice(ui: &mut Ui, p: &Palette) -> Option<bool> {
    let frame = egui::Frame::new()
        .fill(p.popover)
        .corner_radius(theme::radius::PILL)
        .inner_margin(Margin::same(4))
        .shadow(glass_shadow(p));
    let mut resolved = None;
    frame.show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            if paste_choice_button(ui, "Attach as file", p) {
                resolved = Some(true);
            }
            let (rect, _) = ui.allocate_exact_size(Vec2::new(9.0, 20.0), Sense::hover());
            ui.painter().rect_filled(
                Rect::from_center_size(rect.center(), Vec2::new(1.0, 20.0)),
                CornerRadius::ZERO,
                p.border,
            );
            if paste_choice_button(ui, "Keep in message", p) {
                resolved = Some(false);
            }
        });
    });
    resolved
}

fn paste_choice_button(ui: &mut Ui, label: &str, p: &Palette) -> bool {
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), theme::font_medium(13.0), p.fg);
    let size = Vec2::new(galley.size().x + 28.0, 28.0);
    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
    if response.hovered() {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme::radius::PILL), p.hover);
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    ui.painter().galley(
        Pos2::new(rect.left() + 14.0, rect.center().y - galley.size().y / 2.0),
        galley,
        p.fg,
    );
    response.clicked()
}

/// Long and short placeholder copy for the editor. The long variant teaches
/// the `@`, `$`, and `/` triggers; the short one is used when it does not fit.
fn placeholder_copy(busy: bool) -> (&'static str, &'static str) {
    if busy {
        (
            "Agent is running — press Enter to queue next message…",
            "Queue next message…",
        )
    } else {
        (
            "Plan, build, or ask. @ to mention, $ for skills, / for commands",
            "Plan, build, or ask…",
        )
    }
}

fn placeholder_text(ui: &Ui, home: bool, busy: bool, shell_mode: bool) -> String {
    let _ = home;
    let (long, short) = if shell_mode {
        ("Enter shell command…", "Shell command…")
    } else {
        placeholder_copy(busy)
    };
    let room = ui.available_width() - EDITOR_PAD_X * 2.0;
    let fits = ui.fonts_mut(|fonts| {
        fonts
            .layout_no_wrap(
                long.to_string(),
                theme::font(EDITOR_FONT),
                Color32::PLACEHOLDER,
            )
            .size()
            .x
            <= room
    });
    if fits {
        long.to_string()
    } else {
        short.to_string()
    }
}

fn caret_follow(
    ui: &Ui,
    output: &egui::widgets::text_edit::TextEditOutput,
    focused: bool,
    _text_id: Id,
    _draft: &str,
) {
    if !focused {
        return;
    }
    let Some(range) = output.cursor_range else {
        return;
    };
    let caret = output
        .galley
        .pos_from_cursor(range.primary)
        .translate(output.galley_pos.to_vec2());
    let clip = output.text_clip_rect;
    if caret.top() < clip.top() + 1.0 || caret.bottom() > clip.bottom() - 1.0 {
        ui.scroll_to_rect(caret, Some(Align::BOTTOM));
    }
}

fn click_lands_below_text(rect: Rect, text_bottom: f32, pos: Option<Pos2>) -> bool {
    pos.is_some_and(|pos| rect.contains(pos) && pos.y > text_bottom)
}

fn caret_anchor_of(
    output: &egui::widgets::text_edit::TextEditOutput,
    draft: &str,
    text_id: Id,
) -> Option<CaretAnchor> {
    let ctx = &output.response.ctx;
    let state = TextEditState::load(ctx, text_id)?;
    let range = state.cursor.char_range()?;
    let caret = output
        .galley
        .pos_from_cursor(range.primary)
        .translate(output.galley_pos.to_vec2());
    let caret_index = range.primary.index.0;
    let trigger_index =
        trigger(draft, caret_index).map(|(_, byte, _, _)| draft[..byte].chars().count());
    let trigger = match trigger_index {
        Some(index) => {
            let start = output
                .galley
                .pos_from_cursor(CCursor::new(index))
                .translate(output.galley_pos.to_vec2());
            Rect::from_min_max(
                Pos2::new(start.left(), caret.top()),
                Pos2::new(start.left() + 1.0, caret.bottom()),
            )
        }
        None => caret,
    };
    Some(CaretAnchor { trigger })
}

fn cycle_agent(app: &mut RustChamber, home: bool, backwards: bool, actions: &mut Vec<Action>) {
    let agents: Vec<String> = app
        .model
        .primary_agents()
        .into_iter()
        .map(|agent| agent.id.clone())
        .collect();
    if agents.is_empty() {
        return;
    }
    let current = current_agent(app);
    let index = current
        .as_ref()
        .and_then(|id| agents.iter().position(|agent| agent == id))
        .unwrap_or(0);
    let next = if backwards {
        (index + agents.len() - 1) % agents.len()
    } else {
        (index + 1) % agents.len()
    };
    let id = agents[next].clone();
    if home {
        app.ui.home_agent = Some(id);
    } else if let Some(session) = app.model.active_id().map(str::to_string) {
        actions.push(Action::SwitchAgent {
            session_id: session,
            agent: id,
        });
    }
}

fn glass_shadow(p: &Palette) -> egui::epaint::Shadow {
    egui::epaint::Shadow {
        offset: [0, 8],
        blur: 16,
        spread: 0,
        color: p.shadow,
    }
}

fn popover_frame(p: &Palette) -> egui::Frame {
    theme::popover_frame(p)
}

#[derive(Clone, Copy, Debug, PartialEq)]
struct FooterCaps {
    agent: f32,
    effort: f32,
    model: f32,
}

fn footer_caps(available: f32, agent_text: f32, effort_text: Option<f32>) -> FooterCaps {
    let mut agent = agent_text.clamp(0.0, FLIP_LABEL_CAP - AGENT_CHROME);
    let mut effort = effort_text
        .map(|width| width.clamp(0.0, THINK_LABEL_CAP - EFFORT_CHROME))
        .unwrap_or(0.0);
    let effort_chrome = if effort_text.is_some() {
        EFFORT_CHROME
    } else {
        0.0
    };
    let fixed = FOOTER_SEND + FOOTER_ITEM_GAP * 3.0 + AGENT_CHROME + MODEL_CHROME + effort_chrome;
    let mut room = available - fixed - agent - effort;
    if room < MODEL_LABEL_MIN {
        let need = MODEL_LABEL_MIN - room;
        let taken = need.min(effort);
        effort -= taken;
        agent -= (need - taken).min(agent).max(0.0);
        room = available - fixed - agent - effort;
    }
    FooterCaps {
        agent,
        effort,
        model: room.clamp(0.0, LABEL_MAX_WIDTH),
    }
}

/// Which optional footer controls fit at a given content width. `content` is
/// the inner width of the footer row (composer width minus horizontal padding).
/// `room` for `footer_caps` is derived by subtracting the left cluster, the
/// trailing icon buttons, and the gap between the clusters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FooterPlan {
    /// Subtle icon button opening the multi-model launcher.
    layers: bool,
    /// Subtle icon button opening the session goal dialog (chat sessions only).
    goal: bool,
    /// Model, effort, and agent show their text labels.
    labels: bool,
    /// Effort and agent pickers are shown (as icons when `labels` is false).
    pickers: bool,
}

fn footer_plan(content: f32, home: bool) -> FooterPlan {
    let optional = content >= FOOTER_OPTIONAL_MIN;
    FooterPlan {
        layers: optional,
        goal: optional && !home,
        labels: content >= FOOTER_LABELS_MIN,
        pickers: content >= FOOTER_PICKERS_MIN,
    }
}

fn footer_left_width(plan: FooterPlan) -> f32 {
    let count = 2 + usize::from(plan.layers) + usize::from(plan.goal);
    count as f32 * FOOTER_BUTTON + (count - 1) as f32 * FOOTER_GAP
}

fn footer_trailing_width(dictation: bool, follow_up: bool) -> f32 {
    let mic = if dictation {
        FOOTER_BUTTON + FOOTER_ITEM_GAP
    } else {
        0.0
    };
    let queue = if follow_up {
        FOOTER_BUTTON + FOOTER_ITEM_GAP
    } else {
        0.0
    };
    mic + queue
}

fn text_width(ui: &Ui, text: &str, font: FontId) -> f32 {
    ui.fonts_mut(|fonts| {
        fonts
            .layout_no_wrap(text.to_string(), font, Color32::PLACEHOLDER)
            .size()
            .x
    })
}

fn agent_label(app: &RustChamber) -> String {
    current_agent(app)
        .and_then(|id| app.model.agents.iter().find(|entry| entry.id == id))
        .map(|entry| entry.name.clone())
        .unwrap_or_else(|| "Build".into())
}

fn effort_label(app: &RustChamber) -> Option<String> {
    let reference = current_model(app)?;
    let entry = app.model.model_for(&reference)?;
    if entry.variants.is_empty() {
        return None;
    }
    Some(display_effort(reference.variant.as_deref()))
}

/// The shield stays neutral in both permission modes; only a waiting approval
/// tints it with the warning colour (and adds the pending dot).
fn permission_ink(p: &Palette, pending: bool, hovered: bool) -> Color32 {
    if pending {
        p.warning_text
    } else if hovered {
        p.fg
    } else {
        p.fg_muted
    }
}

/// Icon button for the tool-permission mode. Neutral unless an approval is
/// waiting, in which case the icon turns amber and a dot marks the pending ask.
fn permission_icon(ui: &mut Ui, p: &Palette, allow_all: bool, pending: bool) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(FOOTER_BUTTON), Sense::click());
    let label = if allow_all {
        "Allow all in session"
    } else {
        "Ask before tools"
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    crate::widgets::pointer(ui, &response);
    let corner = CornerRadius::same(theme::radius::SM);
    if response.hovered() {
        ui.painter().rect_filled(rect, corner, p.hover);
    }
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            corner,
            Stroke::new(2.0, p.focus_ring),
            StrokeKind::Outside,
        );
    }
    let ink = permission_ink(p, pending, response.hovered());
    icons::paint(
        ui,
        if allow_all {
            Icon::ShieldCheck
        } else {
            Icon::ShieldUser
        },
        Rect::from_center_size(rect.center(), Vec2::splat(FOOTER_ICON)),
        ink,
    );
    if pending {
        ui.painter().circle_filled(
            Pos2::new(rect.right() - 7.5, rect.top() + 7.5),
            2.5,
            p.coral,
        );
    }
    response
}

fn permission_control(
    ui: &mut Ui,
    app: &mut RustChamber,
    p: &Palette,
    home: bool,
    allow_all: bool,
    pending: bool,
    actions: &mut Vec<Action>,
) {
    let shield = permission_icon(ui, p, allow_all, pending);
    let tip = if allow_all {
        "Allow all in session — tools run immediately in this workspace. Click to ask before every tool."
    } else {
        "Ask before tools — shell commands, edits outside the workspace, and network calls need approval. Click to allow all in this session."
    };
    if widgets::tooltip(shield, tip).clicked() {
        let next = !allow_all;
        if home {
            app.ui.home_allow_all = next;
        } else if let Some(chat) = &app.model.active {
            actions.push(Action::SetSessionPermissions {
                id: chat.session.id.clone(),
                allow_all: next,
            });
        }
        app.model.toast(
            if next {
                rchamber_app::ToastKind::Warning
            } else {
                rchamber_app::ToastKind::Info
            },
            if next {
                "Permissions: allow all for this session"
            } else {
                "Permissions: ask always"
            },
        );
    }
}

/// One slim row inside the composer: icon-only actions on the left, model,
/// effort, and agent pickers plus trailing icons and the round send/stop
/// button on the right. Text chips and the separator line are intentionally gone.
fn composer_footer(
    ui: &mut Ui,
    app: &mut RustChamber,
    p: &Palette,
    text_id: Id,
    home: bool,
    busy: bool,
    draft: &mut String,
    has_attachments: bool,
    key: &str,
    actions: &mut Vec<Action>,
    send: &mut bool,
    shell_mode: &mut bool,
    shell_id: Id,
) {
    let can_send = !draft.trim().is_empty() || has_attachments;
    let dictation = app.settings.voice.dictation_enabled;
    let follow_up = busy && can_send;
    let pending = app
        .model
        .active
        .as_ref()
        .map(|chat| chat.pending.len())
        .unwrap_or(0);
    let allow_all = if home {
        app.ui.home_allow_all
    } else {
        app.model
            .active
            .as_ref()
            .is_some_and(|chat| chat.session.allows_all())
    };
    egui::Frame::new()
        .inner_margin(Margin {
            left: FOOTER_PAD_X as i8,
            right: FOOTER_PAD_END as i8,
            top: FOOTER_PAD_Y as i8,
            bottom: FOOTER_PAD_Y as i8,
        })
        .show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing = Vec2::new(FOOTER_GAP, 0.0);
                let content = ui.available_width();
                let plan = footer_plan(content, home);
                let left_width = footer_left_width(plan);
                let trailing = footer_trailing_width(dictation, follow_up);
                let caps = if plan.labels {
                    let room = (content - left_width - FOOTER_GROUP_GAP - trailing).max(0.0);
                    footer_caps(
                        room,
                        text_width(ui, &agent_label(app), theme::font_mono(11.5)),
                        effort_label(app)
                            .map(|label| text_width(ui, &label, theme::font_mono(11.5))),
                    )
                } else {
                    FooterCaps {
                        agent: 0.0,
                        effort: 0.0,
                        model: 0.0,
                    }
                };

                composer_attachment_controls(ui, app, p, key, text_id, draft, shell_mode, shell_id);
                permission_control(ui, app, p, home, allow_all, pending > 0, actions);
                if plan.layers {
                    let response = widgets::icon_button_hit(
                        ui,
                        Icon::Layers,
                        FOOTER_ICON,
                        FOOTER_BUTTON,
                        p.fg_muted,
                    );
                    widgets::name(&response, "Run on several models");
                    if widgets::tooltip(response, "Run on several models").clicked() {
                        crate::runs::open_launch(app);
                    }
                }
                if plan.goal {
                    let response = widgets::icon_button_hit(
                        ui,
                        Icon::Spark,
                        FOOTER_ICON,
                        FOOTER_BUTTON,
                        p.fg_muted,
                    );
                    widgets::name(&response, "Set session goal");
                    if widgets::tooltip(response, "Set session goal").clicked() {
                        crate::goals::open_dialog(app);
                    }
                }

                // The last left icon already advanced the cursor by `FOOTER_GAP`;
                // add the rest so the cluster gap is exactly `FOOTER_GROUP_GAP`.
                ui.add_space(FOOTER_GROUP_GAP - FOOTER_GAP);
                ui.spacing_mut().item_spacing = Vec2::new(FOOTER_ITEM_GAP, 0.0);
                model_control(ui, app, p, home, actions, caps.model, text_id);
                thinking_control(ui, app, p, home, actions, caps.effort, text_id);
                if plan.pickers {
                    agent_control(ui, app, p, home, actions, caps.agent);
                }

                let mut choice = ActionChoice::None;
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(FOOTER_ITEM_GAP, 0.0);
                    let primary = if busy {
                        footer_circle_button(ui, p, CircleAction::Stop)
                    } else {
                        footer_circle_button_with(ui, p, CircleAction::Send, can_send)
                    };
                    let primary_tip = if busy {
                        "Stop the agent"
                    } else {
                        "Send (Enter)"
                    };
                    if widgets::tooltip(primary, primary_tip).clicked() {
                        choice = if busy {
                            ActionChoice::Stop
                        } else if can_send {
                            ActionChoice::Send
                        } else {
                            ActionChoice::None
                        };
                    }
                    if follow_up {
                        let queue = footer_circle_button(ui, p, CircleAction::Queue);
                        if widgets::tooltip(queue, "Queue follow-up message (Enter)").clicked() {
                            choice = ActionChoice::Send;
                        }
                    }
                    if dictation {
                        dictation_controls(ui, app, p, key);
                    }
                });
                match choice {
                    ActionChoice::Send => *send = true,
                    ActionChoice::Stop => {
                        if let Some(id) = app.model.active_id().map(str::to_string) {
                            actions.push(Action::Interrupt(id));
                        }
                    }
                    ActionChoice::None => {}
                }
            });
        });
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum ActionChoice {
    None,
    Send,
    Stop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CircleAction {
    Send,
    Queue,
    Stop,
}

/// Round action button at the right edge of the footer: primary arrow when
/// idle, soft error square while the agent is busy, and an adjacent primary
/// arrow to queue a follow-up when the draft has content while busy.
fn footer_circle_button(ui: &mut Ui, p: &Palette, action: CircleAction) -> Response {
    footer_circle_button_with(ui, p, action, true)
}

fn footer_circle_button_with(
    ui: &mut Ui,
    p: &Palette,
    action: CircleAction,
    enabled: bool,
) -> Response {
    let enabled = enabled || action == CircleAction::Stop;
    let (rect, response) = ui.allocate_exact_size(
        Vec2::splat(FOOTER_SEND),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let label = match action {
        CircleAction::Send => "Send",
        CircleAction::Queue => "Queue follow-up",
        CircleAction::Stop => "Stop",
    };
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    if enabled {
        crate::widgets::pointer(ui, &response);
    }
    let radius = CornerRadius::same((FOOTER_SEND * 0.5).round() as u8);
    let (glyph, glyph_size) = match action {
        CircleAction::Send | CircleAction::Queue => (Icon::ArrowUp, FOOTER_SEND_GLYPH),
        CircleAction::Stop => (Icon::Stop, FOOTER_STOP_GLYPH),
    };
    let ink = match action {
        CircleAction::Send if !enabled => p.disabled,
        CircleAction::Send | CircleAction::Queue => p.on_primary,
        CircleAction::Stop => p.error_text,
    };
    let fill = match action {
        CircleAction::Send if !enabled => p.alpha(p.primary, if p.dark { 56 } else { 44 }),
        CircleAction::Send | CircleAction::Queue => {
            if response.hovered() {
                p.primary_hover
            } else {
                p.primary
            }
        }
        CircleAction::Stop => p.error_soft,
    };
    ui.painter().rect_filled(rect, radius, fill);
    if action == CircleAction::Stop {
        ui.painter().rect_stroke(
            rect,
            radius,
            Stroke::new(theme::BORDER, p.error_border),
            StrokeKind::Inside,
        );
    }
    icons::paint(
        ui,
        glyph,
        Rect::from_center_size(rect.center(), Vec2::splat(glyph_size)),
        ink,
    );
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect.expand(1.0),
            CornerRadius::same((FOOTER_SEND * 0.5).round() as u8 + 1),
            Stroke::new(2.0, p.focus_ring),
            StrokeKind::Outside,
        );
    }
    response
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FooterIconTone {
    /// Neutral icon that brightens on hover.
    Muted,
    /// Error-coloured icon with a neutral hover surface.
    Error,
    /// Error-coloured icon on a persistent soft error surface (recording).
    ErrorSoft,
    /// Non-interactive, faint icon (transcribing).
    Disabled,
}

fn tone_colors(p: &Palette, tone: FooterIconTone, hovered: bool) -> (Color32, Color32) {
    match tone {
        FooterIconTone::Muted => (
            if hovered { p.fg } else { p.fg_muted },
            if hovered {
                p.hover
            } else {
                Color32::TRANSPARENT
            },
        ),
        FooterIconTone::Error => (
            p.error_text,
            if hovered {
                p.hover
            } else {
                Color32::TRANSPARENT
            },
        ),
        FooterIconTone::ErrorSoft => (p.error_text, p.error_soft),
        FooterIconTone::Disabled => (p.fg_faint, Color32::TRANSPARENT),
    }
}

/// Icon-only footer control with a 30px hit surface, AccessKit button name,
/// hover surface, error tint for recording, and a focus ring.
fn footer_icon_action(
    ui: &mut Ui,
    p: &Palette,
    icon: Icon,
    label: &str,
    tone: FooterIconTone,
) -> Response {
    let enabled = tone != FooterIconTone::Disabled;
    let (rect, response) = ui.allocate_exact_size(
        Vec2::splat(FOOTER_BUTTON),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, enabled, label));
    if enabled {
        crate::widgets::pointer(ui, &response);
    }
    let corner = CornerRadius::same(theme::radius::SM);
    let (ink, fill) = tone_colors(p, tone, response.hovered() && enabled);
    if fill.a() > 0 {
        ui.painter().rect_filled(rect, corner, fill);
    }
    if tone == FooterIconTone::ErrorSoft && enabled {
        ui.painter().rect_stroke(
            rect,
            corner,
            Stroke::new(theme::BORDER, p.error_border),
            StrokeKind::Inside,
        );
    }
    icons::paint(
        ui,
        icon,
        Rect::from_center_size(rect.center(), Vec2::splat(FOOTER_ICON)),
        ink,
    );
    if response.has_focus() {
        ui.painter().rect_stroke(
            rect,
            corner,
            Stroke::new(2.0, p.focus_ring),
            StrokeKind::Outside,
        );
    }
    response
}

/// Icon button next to the send button for voice dictation. Hidden until
/// dictation is enabled in Settings → Voice. Its tooltip and accessible name
/// always say what a click will do.
fn dictation_controls(ui: &mut Ui, app: &mut RustChamber, p: &Palette, key: &str) {
    if !app.settings.voice.dictation_enabled {
        return;
    }
    let view = app.voice.dictation_view(key);
    let (label, icon, tone, enabled, hover) = match &view {
        crate::voice::DictationView::Idle => {
            if crate::voice_capture::capture_supported() {
                (
                    "Dictate",
                    Icon::Mic,
                    FooterIconTone::Muted,
                    true,
                    "Dictate: start recording, then click Stop to transcribe into this draft. Nothing is sent automatically.",
                )
            } else {
                (
                    "Dictate",
                    Icon::Mic,
                    FooterIconTone::Muted,
                    true,
                    "Microphone capture is unavailable in this build. Click to choose an audio file to transcribe.",
                )
            }
        }
        crate::voice::DictationView::Recording { .. } => (
            "Stop dictation",
            Icon::Stop,
            FooterIconTone::ErrorSoft,
            true,
            "Stop recording and transcribe. The transcript is inserted into this draft for editing.",
        ),
        crate::voice::DictationView::Transcribing => (
            "Transcribing",
            Icon::Clock,
            FooterIconTone::Disabled,
            false,
            "Waiting for the speech-to-text service.",
        ),
        crate::voice::DictationView::Error(_) => (
            "Retry dictation",
            Icon::Warning,
            FooterIconTone::Error,
            true,
            "The last dictation attempt failed. See the message above the footer, then try again.",
        ),
    };
    let response = footer_icon_action(ui, p, icon, label, tone);
    if enabled && response.clicked() {
        crate::voice::toggle_dictation(app, ui.ctx(), key);
    }
    widgets::tooltip(response, hover);
}

/// Status row above the composer footer while dictation is recording,
/// transcribing, or showing an actionable error.
fn dictation_status_row(ui: &mut Ui, app: &mut RustChamber, p: &Palette, key: &str) {
    if !app.settings.voice.dictation_enabled {
        return;
    }
    match app.voice.dictation_view(key) {
        crate::voice::DictationView::Idle => {}
        crate::voice::DictationView::Recording { elapsed } => {
            egui::Frame::new()
                .inner_margin(Margin {
                    left: 12,
                    right: 12,
                    top: 2,
                    bottom: 4,
                })
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        icons::paint(
                            ui,
                            Icon::Circle,
                            Rect::from_min_size(ui.cursor().min, Vec2::splat(9.0)),
                            p.error_text,
                        );
                        ui.label(
                            RichText::new(format!(
                                "Recording… {}s — click Stop to transcribe. The transcript goes into this draft and is never sent automatically.",
                                elapsed.as_secs()
                            ))
                            .font(theme::font(theme::TEXT_META))
                            .color(p.error_text),
                        );
                    });
                });
        }
        crate::voice::DictationView::Transcribing => {
            egui::Frame::new()
                .inner_margin(Margin {
                    left: 12,
                    right: 12,
                    top: 2,
                    bottom: 4,
                })
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        ui.spinner();
                        ui.label(
                            RichText::new("Transcribing audio…")
                                .font(theme::font(theme::TEXT_META))
                                .color(p.info_text),
                        );
                    });
                });
        }
        crate::voice::DictationView::Error(message) => {
            egui::Frame::new()
                .inner_margin(Margin {
                    left: 12,
                    right: 12,
                    top: 2,
                    bottom: 4,
                })
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.spacing_mut().item_spacing.x = 6.0;
                        icons::paint(
                            ui,
                            Icon::Warning,
                            Rect::from_min_size(ui.cursor().min, Vec2::splat(12.0)),
                            p.error_text,
                        );
                        ui.add(
                            egui::Label::new(
                                RichText::new(&message)
                                    .font(theme::font(theme::TEXT_META))
                                    .color(p.error_text),
                            )
                            .wrap(),
                        );
                        if widgets::ghost_button(ui, "Dismiss", None, p).clicked() {
                            app.voice.dismiss_dictation_error();
                        }
                    });
                });
        }
    }
}

fn composer_attachment_controls(
    ui: &mut Ui,
    app: &mut RustChamber,
    p: &Palette,
    key: &str,
    text_id: Id,
    draft: &mut String,
    shell_mode: &mut bool,
    shell_id: Id,
) {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(28.0), Sense::click());
    crate::widgets::pointer(ui, &response);
    let mut open = app.ui.attach_menu;
    let highlighted = response.hovered() || open;
    if highlighted {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme::radius::SM), p.hover);
    }
    icons::paint(
        ui,
        Icon::Plus,
        Rect::from_center_size(rect.center(), Vec2::splat(18.0)),
        if highlighted { p.fg } else { p.fg_muted },
    );
    let response = response.on_hover_text("Add");
    let id = Id::unique(("attach-menu", key.to_string()));
    let mut items: Vec<Response> = Vec::new();
    let mut close_menu = false;
    menu_popup(ui.ctx(), &response, id, &mut open, p, 0.0, |ui, _| {
        ui.set_width(210.0);
        let attach = widgets::menu_item(ui, "Images & files", Some(Icon::Paperclip), None, p);
        if attach.clicked() {
            close_menu = true;
            if let Some(paths) = rfd::FileDialog::new().pick_files() {
                let (prepared, errors) =
                    attachments::prepare_paths(&paths, app.model.workspace.as_deref());
                for item in prepared {
                    app.model.add_attachment(key, item);
                }
                for error in errors {
                    app.model.toast(rchamber_app::ToastKind::Warning, error);
                }
            }
        }
        items.push(attach);
        let commands = widgets::menu_item(ui, "Commands", Some(Icon::Command), Some("/"), p);
        if commands.clicked() {
            close_menu = true;
            insert_text_at_caret(ui.ctx(), text_id, draft, "/");
            ui.memory_mut(|memory| memory.request_focus(text_id));
        }
        items.push(commands);
        let context = widgets::menu_item(ui, "Context", Some(Icon::File), Some("@"), p);
        if context.clicked() {
            close_menu = true;
            insert_text_at_caret(ui.ctx(), text_id, draft, "@");
            ui.memory_mut(|memory| memory.request_focus(text_id));
        }
        items.push(context);
        let shell = widgets::menu_item(ui, "Shell command", Some(Icon::Terminal), Some("!"), p);
        if shell.clicked() {
            close_menu = true;
            draft.clear();
            *shell_mode = true;
            ui.memory_mut(|memory| {
                memory.data.insert_temp(shell_id, true);
                memory.request_focus(text_id);
            });
        }
        items.push(shell);
    });
    menu_nav_focus(ui.ctx(), id, open, &items);
    if close_menu {
        app.ui.attach_menu = false;
    } else if response.clicked() {
        app.ui.attach_menu = !app.ui.attach_menu;
    } else if !open {
        app.ui.attach_menu = false;
    }
    widgets::tooltip(response, "Attach files");
}

fn model_control(
    ui: &mut Ui,
    app: &mut RustChamber,
    p: &Palette,
    home: bool,
    actions: &mut Vec<Action>,
    max_width: f32,
    text_id: Id,
) {
    let model = current_model(app);
    let was_open = app.ui.model_menu;
    if std::env::var_os("RCHAMBER_DEBUG_MODEL").is_some() {
        app.ui.model_menu = true;
        if std::env::var_os("RCHAMBER_DEBUG_FILTER").is_some() {
            app.ui.model_query = "deepseek".into();
        }
    }
    let model_entry = model
        .as_ref()
        .and_then(|reference| app.model.model_for(reference));
    let name_label = model_entry
        .map(|entry| entry.display_name().to_string())
        .or_else(|| model.as_ref().map(|reference| reference.id.clone()))
        .unwrap_or_else(|| "Select model".into());
    let provider_id = model
        .as_ref()
        .map(|reference| reference.provider_id.as_str());
    let display_label = match effort_label(app) {
        Some(effort) => format!("{name_label}/{effort}"),
        None => name_label.clone(),
    };
    let name_response = model_button(ui, &display_label, provider_id, p, max_width)
        .on_hover_text(display_label.clone());
    let id = Id::unique("model-picker");
    let mut open = app.ui.model_menu;
    menu_popup(
        ui.ctx(),
        &name_response,
        id,
        &mut open,
        p,
        POPUP_GAP,
        |ui, _| {
            ui.set_width(380.0);
            ui.add_space(6.0);
            widgets::search_field(
                ui,
                &mut app.ui.model_query,
                "Search models",
                p,
                Id::unique("model-search"),
            );
            ui.add_space(6.0);
            ScrollArea::vertical()
                .max_height(400.0)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    let provider_labels: Vec<(String, String)> = app
                        .model
                        .providers
                        .iter()
                        .map(|provider| (provider.id.clone(), provider.name.clone()))
                        .collect();
                    let models: Vec<Model> =
                        app.model.enabled_models().into_iter().cloned().collect();
                    let rows = picker_rows(
                        &models,
                        &app.settings.favorite_models,
                        &app.settings.recent_models,
                        &app.ui.model_query,
                        &provider_labels,
                    );
                    let previous = ui
                        .ctx()
                        .data(|data| data.get_temp::<String>(id.with("nav-query")));
                    if previous.as_deref() != Some(app.ui.model_query.as_str()) {
                        menu_nav_reset(ui.ctx(), id);
                        ui.ctx().data_mut(|data| {
                            data.insert_temp(id.with("nav-query"), app.ui.model_query.clone())
                        });
                    }
                    let nav = menu_nav(ui.ctx(), id, app.ui.model_menu, rows.len(), true);
                    for (row, (header, candidate)) in rows.iter().enumerate() {
                        if let Some(name) = header {
                            ui.add_space(4.0);
                            menu_section(ui, name, p);
                        }
                        let row_rect = Rect::from_min_size(
                            ui.cursor().min,
                            Vec2::new(ui.available_width(), MODEL_ROW),
                        );
                        if nav.index == Some(row) {
                            ui.painter().rect_filled(
                                row_rect,
                                CornerRadius::same(theme::radius::LG),
                                p.hover,
                            );
                        }
                        model_row(
                            ui,
                            app,
                            p,
                            candidate,
                            &model,
                            home,
                            actions,
                            nav.index == Some(row),
                        );
                        if nav.index == Some(row) && nav.moved {
                            ui.scroll_to_rect(row_rect, Some(Align::Center));
                        }
                    }
                    if let Some(index) = nav.index
                        && ui.input(|input| input.key_pressed(egui::Key::Enter))
                        && let Some((_, candidate)) = rows.get(index)
                    {
                        activate_model(app, candidate, home, actions);
                    }
                    if nav.index.is_some()
                        && ui.ctx().input(|input| input.pointer.delta() != Vec2::ZERO)
                    {
                        ui.ctx()
                            .data_mut(|data| data.remove::<usize>(id.with("nav-index")));
                    }
                    if rows.is_empty() {
                        ui.add_space(12.0);
                        ui.vertical_centered(|ui| {
                            ui.label(
                                RichText::new("No matching models")
                                    .font(theme::font(12.0))
                                    .color(p.fg_faint),
                            );
                        });
                        ui.add_space(12.0);
                    }
                });
            let has_variants = current_model(app)
                .and_then(|reference| {
                    app.model
                        .model_for(&reference)
                        .map(|entry| !entry.variants.is_empty())
                })
                .unwrap_or(false);
            if has_variants {
                ui.add_space(4.0);
                widgets::hline(ui, p, 10.0);
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.spacing_mut().item_spacing = Vec2::new(6.0, 6.0);
                    ui.add_space(8.0);
                    ui.label(
                        RichText::new("Effort")
                            .font(theme::font_medium(theme::TEXT_META))
                            .color(p.fg_muted),
                    );
                    ui.add_space(2.0);
                    model_effort_chips(ui, app, p, home, actions);
                });
                ui.add_space(6.0);
            }
        },
    );
    if name_response.clicked() {
        app.ui.model_menu = !app.ui.model_menu;
    } else if !open {
        app.ui.model_menu = false;
    }
    let focus_id = Id::unique("model-search-focus");
    if app.ui.model_menu {
        let focused_once = ui
            .memory(|memory| memory.data.get_temp::<bool>(focus_id))
            .unwrap_or(false);
        if !focused_once {
            ui.ctx()
                .memory_mut(|memory| memory.request_focus(Id::unique("model-search")));
            ui.memory_mut(|memory| memory.data.insert_temp(focus_id, true));
        }
    } else {
        ui.memory_mut(|memory| memory.data.remove_temp::<bool>(focus_id));
    }
    if was_open && !app.ui.model_menu {
        ui.ctx().memory_mut(|memory| memory.request_focus(text_id));
    }
}

fn model_effort_chips(
    ui: &mut Ui,
    app: &mut RustChamber,
    p: &Palette,
    home: bool,
    actions: &mut Vec<Action>,
) {
    let Some(reference) = current_model(app) else {
        return;
    };
    let variants: Vec<String> = app
        .model
        .model_for(&reference)
        .map(|entry| entry.variants.iter().map(|variant| variant.id.clone()).collect())
        .unwrap_or_default();
    if variants.is_empty() {
        return;
    }
    let current = reference.variant.clone();
    let is_default = current
        .as_deref()
        .is_none_or(|value| value.is_empty() || value == "default");
    let mut chosen: Option<Option<String>> = None;
    if widgets::chip(ui, "Default", None, is_default, p).clicked() {
        chosen = Some(None);
    }
    for variant in &variants {
        let selected = current.as_deref() == Some(variant.as_str());
        let label = display_effort(Some(variant));
        if widgets::chip(ui, &label, None, selected, p).clicked() {
            chosen = Some(Some(variant.clone()));
        }
    }
    if let Some(variant) = chosen {
        select_model(app, ModelRef { variant, ..reference }, home, actions);
    }
}

fn agent_control(
    ui: &mut Ui,
    app: &mut RustChamber,
    p: &Palette,
    home: bool,
    actions: &mut Vec<Action>,
    max_width: f32,
) {
    let agent = current_agent(app);
    let agent_label = agent_label(app);
    if std::env::var_os("RCHAMBER_DEBUG_AGENT").is_some() {
        app.ui.agent_menu = true;
    }
    let response = icon_label_button(
        ui,
        Icon::Bot,
        &agent_label,
        p.green,
        p.fg_muted,
        p,
        max_width,
    );
    let id = Id::unique("agent-picker");
    let mut open = app.ui.agent_menu;
    let mut items: Vec<Response> = Vec::new();
    menu_popup(ui.ctx(), &response, id, &mut open, p, POPUP_GAP, |ui, _| {
        ui.set_width(280.0);
        menu_section(ui, "Agents", p);
        ui.add_space(2.0);
        let agents: Vec<Agent> = app.model.primary_agents().into_iter().cloned().collect();
        for entry in &agents {
            let selected = agent.as_deref() == Some(entry.id.as_str());
            let (rect, response) =
                ui.allocate_exact_size(Vec2::new(ui.available_width(), 28.0), Sense::click());
            if response.hovered() || response.has_focus() || selected {
                ui.painter().rect_filled(
                    rect,
                    CornerRadius::same(theme::radius::LG),
                    if selected { p.selection } else { p.hover },
                );
            }
            ui.painter().circle_filled(
                Pos2::new(rect.left() + 10.0, rect.center().y),
                2.0,
                p.primary,
            );
            ui.painter().text(
                Pos2::new(rect.left() + 20.0, rect.center().y),
                Align2::LEFT_CENTER,
                shorten(&entry.name, 30),
                theme::font(13.5),
                p.fg,
            );
            if selected {
                icons::paint(
                    ui,
                    Icon::Check,
                    Rect::from_center_size(
                        Pos2::new(rect.right() - 14.0, rect.center().y),
                        Vec2::splat(14.0),
                    ),
                    p.primary,
                );
            }
            if response.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if let Some(description) = entry.description.as_deref() {
                widgets::tooltip(response.clone(), description.to_string());
            }
            if response.clicked() {
                if home {
                    app.ui.home_agent = Some(entry.id.clone());
                } else if let Some(chat) = &app.model.active {
                    actions.push(Action::SwitchAgent {
                        session_id: chat.session.id.clone(),
                        agent: entry.id.clone(),
                    });
                }
                app.ui.agent_menu = false;
            }
            items.push(response);
        }
    });
    menu_nav_focus(ui.ctx(), id, open, &items);
    if response.clicked() {
        app.ui.agent_menu = !app.ui.agent_menu;
    } else if !open {
        app.ui.agent_menu = false;
    }
}

fn model_button(
    ui: &mut Ui,
    label: &str,
    provider: Option<&str>,
    p: &Palette,
    max_width: f32,
) -> Response {
    let cap = max_width.clamp(0.0, LABEL_MAX_WIDTH);
    let show_label = cap >= 12.0;
    let galley = row_galley(ui, label, theme::font_mono(11.5), p.fg_muted, cap.max(1.0));
    let lead = if provider.is_some() { 22.0 } else { 0.0 };
    let width = if show_label {
        galley.size().x + lead + 4.0 + 10.0
    } else {
        FOOTER_BUTTON
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, FOOTER_BUTTON), Sense::click());
    if let Some(id) = provider {
        paint_provider_badge(
            ui,
            Pos2::new(
                if show_label {
                    rect.left() + 9.0
                } else {
                    rect.center().x
                },
                rect.center().y,
            ),
            id,
            crate::chat::provider_color(id, p),
            p,
        );
    }
    if show_label {
        let color = if response.hovered() { p.fg } else { p.fg_muted };
        ui.painter().with_clip_rect(rect).galley(
            Pos2::new(
                rect.left() + lead + 2.0,
                rect.center().y - galley.size().y / 2.0,
            ),
            galley,
            color,
        );
    }
    if response.hovered() {
        icons::paint(
            ui,
            Icon::ChevronDown,
            Rect::from_center_size(
                Pos2::new(rect.right() - 4.0, rect.center().y),
                Vec2::splat(9.0),
            ),
            p.fg_muted,
        );
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}

fn paint_provider_badge(ui: &Ui, center: Pos2, provider: &str, tint: Color32, p: &Palette) {
    let rect = Rect::from_center_size(center, Vec2::splat(14.0));
    if let Some(icon) = icons::provider_icon(provider) {
        icons::paint(ui, icon, rect, tint);
        return;
    }
    ui.painter().rect_filled(
        rect,
        CornerRadius::same(4),
        p.alpha(tint, if p.dark { 44 } else { 34 }),
    );
    let initial = provider
        .chars()
        .next()
        .map(|value| value.to_ascii_uppercase())
        .unwrap_or('?');
    ui.painter().text(
        rect.center(),
        Align2::CENTER_CENTER,
        initial,
        theme::font_semibold(9.0),
        tint,
    );
}

fn icon_label_button(
    ui: &mut Ui,
    icon: Icon,
    label: &str,
    icon_color: Color32,
    text_color: Color32,
    p: &Palette,
    max_width: f32,
) -> Response {
    let cap = max_width.clamp(0.0, LABEL_MAX_WIDTH);
    let show_label = cap >= 12.0;
    let galley = row_galley(ui, label, theme::font_mono(11.5), text_color, cap.max(1.0));
    let width = if show_label {
        galley.size().x + 24.0
    } else {
        FOOTER_BUTTON
    };
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, FOOTER_BUTTON), Sense::click());
    let icon_center = if show_label {
        Pos2::new(rect.left() + 8.0, rect.center().y)
    } else {
        rect.center()
    };
    icons::paint(
        ui,
        icon,
        Rect::from_center_size(icon_center, Vec2::splat(14.0)),
        icon_color,
    );
    if show_label {
        ui.painter().with_clip_rect(rect).galley(
            Pos2::new(rect.left() + 22.0, rect.center().y - galley.size().y / 2.0),
            galley,
            if response.hovered() { p.fg } else { text_color },
        );
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response
}

fn display_effort(variant: Option<&str>) -> String {
    match variant
        .map(str::trim)
        .filter(|value| !value.is_empty() && *value != "default")
    {
        None => "Default".to_string(),
        Some(value) => {
            let mut chars = value.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => "Default".to_string(),
            }
        }
    }
}

fn thinking_control(
    ui: &mut Ui,
    app: &mut RustChamber,
    p: &Palette,
    home: bool,
    actions: &mut Vec<Action>,
    max_width: f32,
    text_id: Id,
) {
    let model = current_model(app);
    let Some(entry) = model
        .as_ref()
        .and_then(|reference| app.model.model_for(reference))
    else {
        return;
    };
    let variants: Vec<String> = entry
        .variants
        .iter()
        .map(|variant| variant.id.clone())
        .collect();
    if variants.is_empty() {
        return;
    }
    let current = model
        .as_ref()
        .and_then(|reference| reference.variant.clone());
    let active = current
        .as_deref()
        .is_some_and(|value| !value.is_empty() && value != "default");
    let tint = if active { p.primary_text } else { p.fg_muted };
    let trigger = icon_label_button(
        ui,
        Icon::Brain,
        &display_effort(current.as_deref()),
        tint,
        tint,
        p,
        max_width,
    );
    thinking_menu(
        ui,
        app,
        p,
        &trigger,
        &variants,
        current.as_deref(),
        home,
        actions,
        text_id,
    );
}

fn favorite_key(provider: &str, id: &str) -> String {
    format!("{provider}/{id}")
}

pub(crate) fn remembered_variant(
    settings: &crate::persist::Settings,
    key: &str,
    model: &Model,
) -> Option<String> {
    let stored = settings.effort_by_model.get(key)?.trim();
    if stored.is_empty() || stored == "default" {
        return None;
    }
    model
        .variants
        .iter()
        .any(|variant| variant.id == stored)
        .then(|| stored.to_string())
}

fn record_recent(settings: &mut crate::persist::Settings, key: &str) {
    settings.recent_models.retain(|entry| entry != key);
    settings.recent_models.insert(0, key.to_string());
    settings.recent_models.truncate(8);
}

fn record_effort(settings: &mut crate::persist::Settings, key: &str, variant: Option<&str>) {
    match variant
        .map(str::trim)
        .filter(|value| !value.is_empty() && *value != "default")
    {
        Some(variant) => {
            settings
                .effort_by_model
                .insert(key.to_string(), variant.to_string());
        }
        None => {
            settings.effort_by_model.remove(key);
        }
    }
}

fn push_named_section(
    title: &str,
    keys: &[String],
    filtered: &[&Model],
    used: &mut std::collections::HashSet<String>,
    rows: &mut Vec<(Option<String>, Model)>,
) {
    let mut section: Vec<Model> = Vec::new();
    for key in keys {
        if used.contains(key) {
            continue;
        }
        if let Some(model) = filtered
            .iter()
            .find(|model| favorite_key(&model.provider_id, &model.id) == *key)
        {
            used.insert(key.clone());
            section.push((*model).clone());
        }
    }
    for (index, model) in section.into_iter().enumerate() {
        rows.push(((index == 0).then(|| title.to_string()), model));
    }
}

/// Orders the model picker rows into Favorites, Recent, then per-provider
/// sections. Models appear at most once; empty sections are omitted.
pub fn picker_rows(
    models: &[Model],
    favorites: &[String],
    recent: &[String],
    query: &str,
    provider_labels: &[(String, String)],
) -> Vec<(Option<String>, Model)> {
    let query = query.trim().to_lowercase();
    let filtered: Vec<&Model> = models
        .iter()
        .filter(|model| {
            query.is_empty()
                || model.display_name().to_lowercase().contains(&query)
                || model.provider_id.to_lowercase().contains(&query)
                || model
                    .family
                    .as_deref()
                    .map(|family| family.to_lowercase().contains(&query))
                    .unwrap_or(false)
        })
        .collect();
    let mut used: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut rows: Vec<(Option<String>, Model)> = Vec::new();
    push_named_section("Favorites", favorites, &filtered, &mut used, &mut rows);
    push_named_section("Recent", recent, &filtered, &mut used, &mut rows);
    let mut last_provider: Option<&str> = None;
    for model in filtered {
        let key = favorite_key(&model.provider_id, &model.id);
        if !used.insert(key) {
            continue;
        }
        let header = if last_provider != Some(model.provider_id.as_str()) {
            last_provider = Some(model.provider_id.as_str());
            Some(
                provider_labels
                    .iter()
                    .find(|(id, _)| id == &model.provider_id)
                    .map(|(_, name)| name.clone())
                    .unwrap_or_else(|| model.provider_id.clone()),
            )
        } else {
            None
        };
        rows.push((header, model.clone()));
    }
    rows
}

/// Cycle order: favourites first, then recent, then every other enabled model.
pub fn cycle_order(models: &[Model], favorites: &[String], recent: &[String]) -> Vec<String> {
    let available: std::collections::HashSet<String> = models
        .iter()
        .map(|model| favorite_key(&model.provider_id, &model.id))
        .collect();
    let mut order: Vec<String> = Vec::new();
    for key in favorites.iter().chain(recent.iter()) {
        if available.contains(key) && !order.contains(key) {
            order.push(key.clone());
        }
    }
    for model in models {
        let key = favorite_key(&model.provider_id, &model.id);
        if !order.contains(&key) {
            order.push(key);
        }
    }
    order
}

pub fn step_cycle(order: &[String], current: Option<&str>, backwards: bool) -> Option<String> {
    if order.is_empty() {
        return None;
    }
    let index = current.and_then(|current| order.iter().position(|key| key == current));
    let next = match (index, backwards) {
        (Some(index), false) => (index + 1) % order.len(),
        (Some(index), true) => (index + order.len() - 1) % order.len(),
        (None, false) => 0,
        (None, true) => order.len() - 1,
    };
    Some(order[next].clone())
}

/// Switches to the next/previous model in the cycle order, preserving the
/// remembered thinking effort for the target model.
pub(crate) fn cycle_model(app: &mut RustChamber, backwards: bool) {
    let models: Vec<Model> = app.model.enabled_models().into_iter().cloned().collect();
    let order = cycle_order(
        &models,
        &app.settings.favorite_models,
        &app.settings.recent_models,
    );
    let current =
        current_model(app).map(|reference| favorite_key(&reference.provider_id, &reference.id));
    let Some(target) = step_cycle(&order, current.as_deref(), backwards) else {
        app.model
            .toast(rchamber_app::ToastKind::Info, "No enabled models to cycle");
        return;
    };
    let Some(model) = models
        .iter()
        .find(|model| favorite_key(&model.provider_id, &model.id) == target)
    else {
        return;
    };
    let variant = remembered_variant(&app.settings, &target, model);
    let reference = ModelRef {
        id: model.id.clone(),
        provider_id: model.provider_id.clone(),
        variant,
    };
    let home = app.model.active.is_none();
    let mut actions = Vec::new();
    select_model(app, reference, home, &mut actions);
    for action in actions {
        app.backend.send(action);
    }
}

fn paint_star(ui: &Ui, center: Pos2, radius: f32, fill: Option<Color32>, outline: Color32) {
    let inner = radius * 0.46;
    let mut points = Vec::with_capacity(10);
    for step in 0..10 {
        let angle = -std::f32::consts::FRAC_PI_2 + step as f32 * std::f32::consts::PI / 5.0;
        let arm = if step % 2 == 0 { radius } else { inner };
        points.push(center + Vec2::angled(angle) * arm);
    }
    let painter = ui.painter();
    if let Some(fill) = fill {
        for index in 0..10 {
            painter.add(egui::Shape::convex_polygon(
                vec![center, points[index], points[(index + 1) % 10]],
                fill,
                Stroke::NONE,
            ));
        }
    } else {
        let mut outline_points = points.clone();
        outline_points.push(points[0]);
        painter.add(egui::Shape::line(outline_points, Stroke::new(1.0, outline)));
    }
}

fn model_row(
    ui: &mut Ui,
    app: &mut RustChamber,
    p: &Palette,
    candidate: &Model,
    selected: &Option<ModelRef>,
    home: bool,
    actions: &mut Vec<Action>,
    highlighted: bool,
) {
    let is_selected = selected.as_ref().is_some_and(|model| {
        model.id == candidate.id && model.provider_id == candidate.provider_id
    });
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), MODEL_ROW), Sense::click());
    let highlighted = highlighted || response.hovered() || response.has_focus();
    if highlighted || is_selected {
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(theme::radius::LG),
            if is_selected { p.selection } else { p.hover },
        );
    }
    paint_provider_badge(
        ui,
        Pos2::new(rect.left() + 15.0, rect.center().y),
        &candidate.provider_id,
        crate::chat::provider_color(&candidate.provider_id, p),
        p,
    );
    let name = shorten(candidate.display_name(), 34);
    let name_galley = row_galley(
        ui,
        &name,
        theme::font_medium(12.5),
        p.fg,
        rect.width() * 0.55,
    );
    ui.painter().with_clip_rect(rect).galley(
        Pos2::new(
            rect.left() + 27.0,
            rect.center().y - name_galley.size().y / 2.0,
        ),
        name_galley.clone(),
        p.fg,
    );
    if (highlighted || is_selected) && !candidate.variants.is_empty() {
        let key = favorite_key(&candidate.provider_id, &candidate.id);
        let effort = if is_selected {
            display_effort(selected.as_ref().and_then(|model| model.variant.as_deref()))
        } else {
            display_effort(remembered_variant(&app.settings, &key, candidate).as_deref())
        };
        let thinking = format!("Thinking: {effort}");
        let thinking_galley = row_galley(
            ui,
            &thinking,
            theme::font(theme::TEXT_MICRO),
            p.fg_muted,
            (rect.right()
                - MODEL_ROW_TRAILING
                - (rect.left() + 27.0 + name_galley.size().x + 8.0)
                - 8.0)
                .max(20.0),
        );
        ui.painter().with_clip_rect(rect).galley(
            Pos2::new(
                rect.left() + 27.0 + name_galley.size().x + 8.0,
                rect.center().y - thinking_galley.size().y / 2.0,
            ),
            thinking_galley,
            p.fg_muted,
        );
    }
    let details = candidate
        .context_limit()
        .map(|limit| format!("{} ctx", rchamber_app::format::compact_number(limit as f64)))
        .unwrap_or_default();
    if !details.is_empty() {
        ui.painter().text(
            Pos2::new(rect.right() - MODEL_ROW_TRAILING, rect.center().y),
            Align2::RIGHT_CENTER,
            details,
            theme::font_mono(11.0),
            p.fg_muted,
        );
    }
    if is_selected {
        icons::paint(
            ui,
            Icon::Check,
            Rect::from_center_size(
                Pos2::new(
                    rect.right()
                        - MODEL_ROW_PAD
                        - MODEL_ROW_STAR
                        - MODEL_ROW_SLOT_GAP
                        - MODEL_ROW_CHECK / 2.0,
                    rect.center().y,
                ),
                Vec2::splat(14.0),
            ),
            p.primary,
        );
    }
    let key = favorite_key(&candidate.provider_id, &candidate.id);
    let favorite = app
        .settings
        .favorite_models
        .iter()
        .any(|entry| entry == &key);
    let star_rect = Rect::from_center_size(
        Pos2::new(
            rect.right() - MODEL_ROW_PAD - MODEL_ROW_STAR / 2.0,
            rect.center().y,
        ),
        Vec2::splat(MODEL_ROW_STAR),
    );
    let star = ui
        .interact(
            star_rect,
            Id::unique(("model-favorite", key.as_str())),
            Sense::click(),
        )
        .on_hover_text(if favorite {
            "Remove from favorites"
        } else {
            "Add to favorites"
        });
    if favorite || highlighted || is_selected || star.hovered() {
        paint_star(
            ui,
            star_rect.center(),
            6.5,
            favorite.then_some(p.primary),
            if favorite { p.primary } else { p.fg_muted },
        );
    }
    if star.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if star.clicked() {
        if let Some(index) = app
            .settings
            .favorite_models
            .iter()
            .position(|entry| entry == &key)
        {
            app.settings.favorite_models.remove(index);
        } else {
            app.settings.favorite_models.push(key);
        }
        app.settings.save();
        return;
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if !response.clicked() {
        return;
    }
    activate_model(app, candidate, home, actions);
}

fn activate_model(app: &mut RustChamber, candidate: &Model, home: bool, actions: &mut Vec<Action>) {
    let key = favorite_key(&candidate.provider_id, &candidate.id);
    let variant = remembered_variant(&app.settings, &key, candidate);
    let reference = ModelRef {
        id: candidate.id.clone(),
        provider_id: candidate.provider_id.clone(),
        variant,
    };
    select_model(app, reference, home, actions);
    app.ui.model_menu = false;
}

fn select_model(app: &mut RustChamber, reference: ModelRef, home: bool, actions: &mut Vec<Action>) {
    let key = favorite_key(&reference.provider_id, &reference.id);
    record_recent(&mut app.settings, &key);
    app.settings.save();
    if home {
        app.ui.home_model = Some(reference);
    } else if let Some(chat) = &app.model.active {
        actions.push(Action::SwitchModel {
            session_id: chat.session.id.clone(),
            model: reference,
        });
    }
}

fn thinking_menu_width(ui: &Ui, variants: &[String]) -> f32 {
    let widest = std::iter::once("Default".to_string())
        .chain(variants.iter().map(|variant| display_effort(Some(variant))))
        .map(|label| {
            ui.painter()
                .layout_no_wrap(
                    label,
                    theme::font(theme::TEXT_UI_LABEL),
                    Color32::PLACEHOLDER,
                )
                .size()
                .x
        })
        .fold(0.0f32, f32::max);
    (widest + 56.0).max(128.0)
}

fn thinking_menu(
    ui: &mut Ui,
    app: &mut RustChamber,
    p: &Palette,
    trigger: &Response,
    variants: &[String],
    current: Option<&str>,
    home: bool,
    actions: &mut Vec<Action>,
    text_id: Id,
) {
    let id = Id::unique("variant-menu");
    if std::env::var_os("RCHAMBER_DEBUG_THINK").is_some() {
        ui.memory_mut(|memory| memory.data.insert_temp(id, true));
    }
    let mut open = ui
        .memory(|memory| memory.data.get_temp::<bool>(id))
        .unwrap_or(false);
    let had_open = open;
    let is_default = current.is_none_or(|value| value.is_empty() || value == "default");
    let mut items: Vec<Response> = Vec::new();
    if open {
        let mut held = true;
        let mut close = false;
        let width = thinking_menu_width(ui, variants);
        egui::Popup::from_response(trigger)
            .id(id)
            .open_bool(&mut held)
            .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
            .align(egui::RectAlign::TOP_END)
            .align_alternatives(&[])
            .gap(POPUP_GAP)
            .frame(popover_frame(p))
            .show(|ui| {
                ui.set_width(width);
                ui.spacing_mut().item_spacing.y = 2.0;
                menu_section(ui, "Thinking", p);
                let default_item =
                    widgets::menu_item_ex(ui, "Default", None, None, is_default, true, p);
                if default_item.clicked() {
                    if let Some(reference) = current_model(app) {
                        let key = favorite_key(&reference.provider_id, &reference.id);
                        record_effort(&mut app.settings, &key, None);
                        select_model(
                            app,
                            ModelRef {
                                variant: None,
                                ..reference
                            },
                            home,
                            actions,
                        );
                    }
                    close = true;
                }
                items.push(default_item);
                ui.add_space(2.0);
                widgets::hline(ui, p, 4.0);
                ui.add_space(2.0);
                for variant in variants {
                    let selected = current == Some(variant.as_str());
                    let label = display_effort(Some(variant));
                    let item = widgets::menu_item_ex(ui, &label, None, None, selected, true, p);
                    if item.clicked() {
                        if let Some(reference) = current_model(app) {
                            let key = favorite_key(&reference.provider_id, &reference.id);
                            record_effort(&mut app.settings, &key, Some(variant));
                            select_model(
                                app,
                                ModelRef {
                                    variant: Some(variant.clone()),
                                    ..reference
                                },
                                home,
                                actions,
                            );
                        }
                        close = true;
                    }
                    items.push(item);
                }
            });
        if !held {
            open = false;
        }
        if close {
            open = false;
        }
    }
    menu_nav_focus(ui.ctx(), id, open, &items);
    if trigger.clicked() {
        open = !open;
    }
    if !open {
        clear_variant_nav(ui.ctx(), id);
        if had_open {
            ui.ctx().memory_mut(|memory| memory.request_focus(text_id));
        }
    }
    ui.memory_mut(|memory| memory.data.insert_temp(id, open));
}

fn clear_variant_nav(ctx: &egui::Context, id: Id) {
    let focused = ctx.memory(|memory| memory.focused());
    let ids = ctx.data(|data| data.get_temp::<Vec<Id>>(id.with("nav-items")));
    if let (Some(focused), Some(ids)) = (focused, ids)
        && ids.contains(&focused)
    {
        ctx.memory_mut(|memory| memory.surrender_focus(focused));
    }
    ctx.data_mut(|data| {
        data.remove::<Vec<Id>>(id.with("nav-items"));
        data.remove::<usize>(id.with("nav-index"));
    });
}

fn menu_section(ui: &mut Ui, text: &str, p: &Palette) {
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        ui.add_space(8.0);
        widgets::section_label(ui, text, p);
    });
    ui.add_space(2.0);
}

struct QueueEntry<'a> {
    id: String,
    item: &'a serde_json::Value,
    text: String,
    file_count: usize,
    delivery: String,
    agent: Option<String>,
    scheduled: bool,
}

fn queue_entry(item: &serde_json::Value) -> Option<QueueEntry<'_>> {
    let payload = item
        .get("payload")
        .or_else(|| item.get("item").and_then(|item| item.get("payload")));
    let id = item
        .get("id")
        .or_else(|| item.get("inboxID"))
        .or_else(|| item.get("item").and_then(|item| item.get("id")))
        .and_then(|value| value.as_str())?
        .to_string();
    let text = payload
        .and_then(|payload| payload.get("text"))
        .or_else(|| item.get("text"))
        .and_then(|value| value.as_str())
        .unwrap_or_default()
        .to_string();
    let file_count = payload
        .and_then(|payload| payload.get("files"))
        .and_then(|value| value.as_array())
        .map(Vec::len)
        .unwrap_or(0);
    let delivery = item
        .get("delivery")
        .and_then(|value| value.as_str())
        .unwrap_or("queue")
        .to_string();
    let agent = payload
        .and_then(|payload| payload.get("agent"))
        .and_then(|value| value.as_str())
        .map(str::to_string);
    let scheduled = item
        .get("scheduledTask")
        .or_else(|| payload.and_then(|payload| payload.get("scheduledTask")))
        .is_some_and(|value| !value.is_null());
    Some(QueueEntry {
        id,
        item,
        text,
        file_count,
        delivery,
        agent,
        scheduled,
    })
}

fn queued_messages_strip(
    ui: &mut Ui,
    app: &mut RustChamber,
    p: &Palette,
    items: &[serde_json::Value],
    session_id: Option<&str>,
    draft: &mut String,
    text_id: Id,
    actions: &mut Vec<Action>,
) {
    let entries: Vec<QueueEntry> = items.iter().filter_map(queue_entry).collect();
    if entries.is_empty() {
        return;
    }
    let key = session_id.unwrap_or("home").to_string();
    let width = ui.available_width();
    let count = entries.len();
    let strip_top = ui.cursor().min.y;
    if count == 1 {
        ui.painter().rect_filled(
            Rect::from_min_size(
                Pos2::new(ui.max_rect().left(), strip_top),
                Vec2::new(width, QUEUE_ROW),
            ),
            CornerRadius::ZERO,
            p.subtle,
        );
    }
    let mut expanded = true;
    let mut can_collapse = false;
    if count > 1 {
        let expanded_id = Id::unique(("queue-expanded", &key));
        expanded = ui
            .memory(|memory| memory.data.get_temp::<bool>(expanded_id))
            .unwrap_or(true);
        can_collapse = true;
        let header_rect = Rect::from_min_size(ui.cursor().min, Vec2::new(width, QUEUE_ROW));
        let mut header = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(header_rect)
                .layout(Layout::left_to_right(Align::Center)),
        );
        header.spacing_mut().item_spacing = Vec2::ZERO;
        let response = header.interact(
            header_rect,
            Id::unique(("queue-header", &key)),
            Sense::click(),
        );
        if response.hovered() {
            header
                .painter()
                .rect_filled(header_rect, CornerRadius::ZERO, p.hover);
        }
        icons::paint(
            &header,
            Icon::Clock,
            Rect::from_center_size(
                Pos2::new(
                    header_rect.left() + QUEUE_ROW_INSET_START + 7.0,
                    header_rect.center().y,
                ),
                Vec2::splat(14.0),
            ),
            p.fg_muted,
        );
        let label = format!("Queued messages {count}");
        let galley = header
            .painter()
            .layout_no_wrap(label, theme::font(14.0), p.fg_muted);
        header.painter().with_clip_rect(header_rect).galley(
            Pos2::new(
                header_rect.left() + QUEUE_ROW_INSET_START + 22.0,
                header_rect.center().y - galley.size().y / 2.0,
            ),
            galley,
            if response.hovered() { p.fg } else { p.fg_muted },
        );
        icons::paint(
            &header,
            if expanded {
                Icon::ArrowUp
            } else {
                Icon::ArrowDown
            },
            Rect::from_center_size(
                Pos2::new(
                    header_rect.right() - QUEUE_ROW_INSET_START - 8.0,
                    header_rect.center().y,
                ),
                Vec2::splat(16.0),
            ),
            p.fg_muted,
        );
        if response.hovered() {
            header.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if response.clicked() {
            expanded = !expanded;
            header.memory_mut(|memory| memory.data.insert_temp(expanded_id, expanded));
        }
        ui.advance_cursor_after_rect(header_rect);
    }

    let anim = if can_collapse {
        motion::animate_bool_with_time(
            ui.ctx(),
            Id::unique(("queue-anim", &key)),
            expanded,
            QUEUE_EXPAND_SECONDS,
        )
    } else {
        1.0
    };
    let first = if can_collapse { 1 } else { 0 };
    let content = ((count - first) as f32 * QUEUE_ROW).min(QUEUE_LIST_MAX);
    let shown = (content * anim).max(0.0);
    if shown > 0.5 {
        let start = ui.cursor().min;
        let list_rect = Rect::from_min_size(start, Vec2::new(width, shown));
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(list_rect)
                .layout(Layout::top_down(Align::Min)),
        );
        child.set_clip_rect(list_rect);
        child.spacing_mut().item_spacing = Vec2::ZERO;
        ScrollArea::vertical()
            .id_salt(("composer-queue", &key))
            .max_height(QUEUE_LIST_MAX)
            .auto_shrink([false, false])
            .show(&mut child, |ui| {
                for index in first..entries.len() {
                    let row_rect = Rect::from_min_size(
                        ui.cursor().min,
                        Vec2::new(ui.available_width(), QUEUE_ROW),
                    );
                    let mut row = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(row_rect)
                            .layout(Layout::left_to_right(Align::Center)),
                    );
                    row.spacing_mut().item_spacing = Vec2::ZERO;
                    paint_queue_row(
                        &mut row, app, p, &entries, index, session_id, draft, text_id, actions,
                    );
                    ui.advance_cursor_after_rect(row_rect);
                }
            });
        ui.advance_cursor_after_rect(Rect::from_min_size(start, Vec2::new(width, shown)));
    }
    let strip_bottom = strip_top + QUEUE_ROW + shown;
    ui.painter().hline(
        ui.max_rect().x_range(),
        strip_bottom - 0.25,
        Stroke::new(theme::HAIRLINE, p.border_soft),
    );
}

fn queue_dragging(ctx: &egui::Context, drag_id: Id, entries: usize, index: usize) -> bool {
    let Some(from) = ctx.memory(|memory| memory.data.get_temp::<usize>(drag_id)) else {
        return false;
    };
    if entries <= 1 || from >= entries {
        ctx.memory_mut(|memory| {
            memory.data.remove_temp::<usize>(drag_id);
            memory
                .data
                .remove_temp::<f32>(Id::unique("queue-drag-start"));
        });
        return false;
    }
    from == index
}

fn paint_queue_row(
    ui: &mut Ui,
    app: &mut RustChamber,
    p: &Palette,
    entries: &[QueueEntry],
    index: usize,
    session_id: Option<&str>,
    draft: &mut String,
    text_id: Id,
    actions: &mut Vec<Action>,
) {
    let Some(entry) = entries.get(index) else {
        return;
    };
    let full = ui.max_rect();
    let rect = Rect::from_min_size(full.min, Vec2::new(full.width(), QUEUE_ROW));
    let drag_id = Id::unique(("queue-drag", session_id.unwrap_or("home")));
    let single = entries.len() == 1;
    let dragging = queue_dragging(ui.ctx(), drag_id, entries.len(), index);
    let offset = if dragging {
        let start_y = ui
            .memory(|memory| memory.data.get_temp::<f32>(Id::unique("queue-drag-start")))
            .unwrap_or(rect.center().y);
        let current = ui
            .ctx()
            .input(|input| input.pointer.interact_pos().map(|pos| pos.y))
            .unwrap_or(start_y);
        Vec2::new(0.0, current - start_y)
    } else {
        Vec2::ZERO
    };
    let lifted = dragging;
    let row = rect.translate(offset);

    let grip = Rect::from_center_size(
        Pos2::new(row.left() + QUEUE_ROW_INSET_START + 7.0, row.center().y),
        Vec2::splat(14.0),
    );
    if single {
        icons::paint(ui, Icon::Clock, grip, p.fg_muted);
    } else {
        icons::paint(
            ui,
            Icon::Menu,
            grip,
            if ui.rect_contains_pointer(grip) {
                p.fg
            } else {
                p.fg_muted
            },
        );
        let drag = ui.interact(grip, Id::unique(("queue-grip", &entry.id)), Sense::drag());
        if drag.hovered() || drag.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        }
        if drag.drag_started() {
            let start_y = ui
                .ctx()
                .input(|input| input.pointer.interact_pos().map(|pos| pos.y))
                .unwrap_or(row.center().y);
            ui.memory_mut(|memory| memory.data.insert_temp(drag_id, index));
            ui.memory_mut(|memory| {
                memory
                    .data
                    .insert_temp(Id::unique("queue-drag-start"), start_y)
            });
        }
        if drag.drag_stopped() {
            let from = ui.memory(|memory| memory.data.get_temp::<usize>(drag_id));
            let start_y = ui
                .memory(|memory| memory.data.get_temp::<f32>(Id::unique("queue-drag-start")))
                .unwrap_or(row.center().y);
            let current = ui
                .ctx()
                .input(|input| input.pointer.interact_pos().map(|pos| pos.y))
                .unwrap_or(start_y);
            if let Some(from) = from {
                let delta = current - start_y;
                let moved = (delta / QUEUE_ROW).round() as i32;
                let target = (from as i32 + moved).clamp(0, entries.len() as i32 - 1) as usize;
                if target != from
                    && let Some(session) = session_id
                {
                    let mut ids = entries
                        .iter()
                        .map(|entry| entry.id.clone())
                        .collect::<Vec<_>>();
                    let item = ids.remove(from);
                    ids.insert(target, item);
                    actions.push(Action::ReorderInbox {
                        session_id: session.to_string(),
                        inbox_ids: ids,
                    });
                }
                ui.memory_mut(|memory| memory.data.remove_temp::<usize>(drag_id));
                ui.memory_mut(|memory| {
                    memory
                        .data
                        .remove_temp::<f32>(Id::unique("queue-drag-start"))
                });
            }
        }
    }

    let text_left = row.left() + QUEUE_ROW_INSET_START + 22.0;
    let right = row.right() - QUEUE_ROW_INSET_END;
    let mut buttons: Vec<(&str, Icon, Color32)> = Vec::new();
    if !entry.scheduled {
        if single {
            buttons.push(("Send now", Icon::Send, p.primary_text));
        } else {
            buttons.push(("Send", Icon::Send, p.fg_muted));
        }
        buttons.push(("Edit", Icon::Pencil, p.fg_muted));
    }
    let remove = Icon::Close;
    let mut reserved = FOOTER_BUTTON + FOOTER_GAP;
    for (label, icon, _) in &buttons {
        reserved += xs_button_width(ui, label, Some(*icon)) + FOOTER_GAP;
    }
    let text_right = (row.right() - QUEUE_ROW_INSET_END - reserved).max(text_left);

    let mut suffix = String::new();
    if entry.file_count > 0 {
        suffix.push_str(&format!(
            "  +{} file{}",
            entry.file_count,
            if entry.file_count == 1 { "" } else { "s" }
        ));
    }
    if entry.delivery == "steer" {
        suffix.push_str("  · steer");
    }
    let first_line = entry
        .text
        .lines()
        .next()
        .unwrap_or_default()
        .trim()
        .to_string();
    let label = if first_line.is_empty() {
        "Empty message".to_string()
    } else if single {
        format!("1 message queued: \u{201c}{first_line}\u{201d}{suffix}")
    } else {
        format!("{first_line}{suffix}")
    };
    let agent = entry
        .agent
        .clone()
        .filter(|agent| current_agent(app).as_deref() != Some(agent.as_str()));
    let mut badge_width = 0.0;
    if let Some(agent) = &agent {
        let galley =
            ui.painter()
                .layout_no_wrap(agent.clone(), theme::font_medium(13.5), p.primary);
        badge_width = (galley.size().x + 20.0).min((text_right - text_left) * 0.4);
        let badge = Rect::from_min_size(
            Pos2::new(text_right - badge_width, row.center().y - 9.0),
            Vec2::new(badge_width, 18.0),
        );
        icons::paint(
            ui,
            Icon::Bot,
            Rect::from_center_size(
                Pos2::new(badge.left() + 7.0, row.center().y),
                Vec2::splat(14.0),
            ),
            p.primary,
        );
        ui.painter().with_clip_rect(badge).text(
            Pos2::new(badge.left() + 18.0, row.center().y),
            Align2::LEFT_CENTER,
            agent,
            theme::font_medium(13.5),
            p.primary,
        );
    }

    if text_right > text_left {
        let galley = row_galley(
            ui,
            &label,
            theme::font(14.0),
            if lifted { p.alpha(p.fg, 153) } else { p.fg },
            (text_right - text_left - badge_width).max(1.0),
        );
        ui.painter()
            .with_clip_rect(Rect::from_min_max(
                Pos2::new(text_left, row.top()),
                Pos2::new(text_right, row.bottom()),
            ))
            .galley(
                Pos2::new(text_left, row.center().y - galley.size().y / 2.0),
                galley,
                if lifted { p.alpha(p.fg, 153) } else { p.fg },
            );
    }

    let mut x = right;
    let remove_width = FOOTER_BUTTON;
    x -= remove_width;
    if queue_icon_button(
        ui,
        Id::unique(("queue-cancel", &entry.id)),
        remove,
        Rect::from_center_size(
            Pos2::new(x + remove_width / 2.0, row.center().y),
            Vec2::splat(16.0),
        ),
        p,
        lifted,
    ) && !lifted
        && let Some(session) = session_id
    {
        actions.push(Action::CancelInbox {
            session_id: session.to_string(),
            inbox_id: entry.id.clone(),
        });
    }
    for (label, icon, tint) in buttons.iter() {
        let width = xs_button_width(ui, label, Some(*icon));
        x -= FOOTER_GAP;
        let button_rect = Rect::from_min_size(
            Pos2::new(x - width, row.center().y - 12.0),
            Vec2::new(width, 24.0),
        );
        if queue_label_button(ui, &entry.id, label, *icon, *tint, button_rect, p, lifted) && !lifted
        {
            match *label {
                "Send" | "Send now" => {
                    if let Some(session) = session_id {
                        actions.push(Action::SetInboxDelivery {
                            session_id: session.to_string(),
                            inbox_id: entry.id.clone(),
                            delivery: "steer".into(),
                        });
                    }
                }
                _ => {
                    if !entry.text.trim().is_empty() {
                        draft.clear();
                        draft.push_str(&entry.text);
                    }
                    let files = entry
                        .item
                        .get("payload")
                        .or_else(|| entry.item.get("item").and_then(|item| item.get("payload")))
                        .and_then(|payload| payload.get("files"))
                        .cloned()
                        .and_then(|value| serde_json::from_value::<Vec<PromptFile>>(value).ok())
                        .unwrap_or_default();
                    let restored = files
                        .into_iter()
                        .map(|file| AttachmentItem {
                            file,
                            source_document_id: None,
                            size: 0,
                        })
                        .collect::<Vec<_>>();
                    app.model
                        .restore_attachments(&key_for(session_id), restored);
                    if let Some(session) = session_id {
                        actions.push(Action::CancelInbox {
                            session_id: session.to_string(),
                            inbox_id: entry.id.clone(),
                        });
                    }
                    set_cursor_to_end(ui.ctx(), text_id, draft);
                }
            }
        }
        x -= width;
    }
}

fn xs_button_width(ui: &Ui, label: &str, icon: Option<Icon>) -> f32 {
    let galley = ui.painter().layout_no_wrap(
        label.to_string(),
        theme::font(theme::TEXT_MICRO),
        Color32::PLACEHOLDER,
    );
    let icon_space = icon.map(|_| 18.0).unwrap_or(0.0);
    (galley.size().x + icon_space + 16.0).max(24.0)
}

fn queue_label_button(
    ui: &mut Ui,
    key: &str,
    label: &str,
    icon: Icon,
    tint: Color32,
    rect: Rect,
    p: &Palette,
    lifted: bool,
) -> bool {
    let response = ui.interact(
        rect,
        Id::unique((key, "queue-button", label)),
        Sense::click(),
    );
    if response.hovered() && !lifted {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme::radius::SM), p.hover);
    }
    let color = if lifted {
        p.alpha(tint, 153)
    } else if response.hovered() {
        p.fg
    } else {
        tint
    };
    icons::paint(
        ui,
        icon,
        Rect::from_center_size(
            Pos2::new(rect.left() + 8.0 + 6.0, rect.center().y),
            Vec2::splat(12.0),
        ),
        color,
    );
    ui.painter().text(
        Pos2::new(rect.left() + 8.0 + 18.0, rect.center().y),
        Align2::LEFT_CENTER,
        label,
        theme::font(theme::TEXT_MICRO),
        color,
    );
    if response.hovered() && !lifted {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    response.clicked()
}

fn queue_icon_button(
    ui: &mut Ui,
    id: Id,
    icon: Icon,
    rect: Rect,
    p: &Palette,
    lifted: bool,
) -> bool {
    let response = ui.interact(rect, id, Sense::click());
    if response.hovered() && !lifted {
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme::radius::SM), p.hover);
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    icons::paint(
        ui,
        icon,
        rect,
        if lifted {
            p.alpha(p.fg_muted, 153)
        } else if response.hovered() {
            p.fg
        } else {
            p.fg_muted
        },
    );
    response.clicked()
}

fn key_for(session_id: Option<&str>) -> String {
    session_id.unwrap_or("home").to_string()
}

fn file_chip(
    ui: &mut Ui,
    p: &Palette,
    item: &AttachmentItem,
    index: usize,
    remove: &mut Option<usize>,
) {
    let name = item
        .file
        .name
        .as_deref()
        .unwrap_or("attachment")
        .to_string();
    let size = if item.size > 0 {
        format_size(item.size)
    } else {
        String::new()
    };
    let name_galley = row_galley(
        ui,
        &name,
        theme::font_mono(theme::TEXT_MICRO),
        p.fg,
        ATTACHMENT_NAME_MAX,
    );
    let size_galley = if size.is_empty() {
        None
    } else {
        Some(ui.painter().layout_no_wrap(
            size.clone(),
            theme::font_mono(theme::TEXT_TAG),
            p.fg_muted,
        ))
    };
    let width = 8.0
        + ATTACHMENT_ICON
        + 5.0
        + name_galley.size().x
        + size_galley
            .as_ref()
            .map(|galley| 6.0 + galley.size().x)
            .unwrap_or(0.0)
        + 4.0
        + ATTACHMENT_REMOVE;
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(width, ATTACHMENT_HEIGHT), Sense::hover());
    let stroke = if response.hovered() {
        p.border_hover
    } else {
        p.border
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(theme::radius::XS), p.raised_fill());
    ui.painter().rect_stroke(
        rect,
        CornerRadius::same(theme::radius::XS),
        Stroke::new(theme::BORDER, stroke),
        StrokeKind::Inside,
    );
    icons::paint(
        ui,
        attachment_icon(&item.file),
        Rect::from_center_size(
            Pos2::new(rect.left() + 8.0 + ATTACHMENT_ICON / 2.0, rect.center().y),
            Vec2::splat(ATTACHMENT_ICON),
        ),
        p.fg_muted,
    );
    let mut x = rect.left() + 8.0 + ATTACHMENT_ICON + 5.0;
    ui.painter().with_clip_rect(rect).galley(
        Pos2::new(x, rect.center().y - name_galley.size().y / 2.0),
        name_galley.clone(),
        p.fg,
    );
    x += name_galley.size().x + 6.0;
    if let Some(galley) = size_galley {
        ui.painter().with_clip_rect(rect).galley(
            Pos2::new(x, rect.center().y - galley.size().y / 2.0),
            galley,
            p.fg_muted,
        );
    }
    let close = Rect::from_center_size(
        Pos2::new(
            rect.right() - 4.0 - ATTACHMENT_REMOVE / 2.0,
            rect.center().y,
        ),
        Vec2::splat(ATTACHMENT_REMOVE),
    );
    let close_response = ui.interact(
        close,
        Id::unique(("attachment-remove", index, &name)),
        Sense::click(),
    );
    if close_response.hovered() {
        ui.painter()
            .rect_filled(close, CornerRadius::same(theme::radius::MD), p.hover);
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    icons::paint(
        ui,
        Icon::Close,
        Rect::from_center_size(close.center(), Vec2::splat(10.0)),
        p.fg_muted,
    );
    if close_response.clicked() {
        *remove = Some(index);
    }
    if response.hovered() {
        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
    }
    if let Some(description) = item
        .file
        .description
        .as_deref()
        .map(str::trim)
        .filter(|description| !description.is_empty())
    {
        let _ = response.on_hover_text(description);
    }
}

fn attachment_icon(file: &PromptFile) -> Icon {
    if file.mime.starts_with("image/")
        || file.mime.contains("pdf")
        || file.mime.starts_with("text/")
    {
        Icon::File
    } else {
        Icon::Paperclip
    }
}

fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    let value = bytes as f64;
    if value >= MB {
        format!("{:.1} MB", value / MB)
    } else if value >= KB {
        format!("{:.0} KB", value / KB)
    } else {
        format!("{bytes} B")
    }
}

fn permission_dock(
    ui: &mut Ui,
    app: &mut RustChamber,
    p: &Palette,
    asks: &[rchamber_app::PendingPermission],
    index: usize,
    actions: &mut Vec<Action>,
) -> f32 {
    let Some(ask) = asks.get(index) else {
        return 0.0;
    };
    let request = ask.request().clone();
    let session_id = ask.session_id.clone();
    let session_title = app
        .model
        .session_title(&session_id)
        .unwrap_or("Untitled session")
        .to_string();
    let total = asks.len();
    let mut open_owner = false;
    let response = composer_floating_panel(
        ui,
        p,
        Id::unique(("composer-dock-motion", ask.request_id.as_str())),
        |ui| {
            ui.horizontal(|ui| {
                ui.add_space(12.0);
                let (icon, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                icons::paint(ui, Icon::Shield, icon, p.warning_text);
                ui.label(
                    RichText::new(format!(
                        "Request {} of {} · {}",
                        index + 1,
                        total,
                        shorten(&session_title, 42)
                    ))
                    .font(theme::font_semibold(theme::TEXT_META))
                    .color(p.fg_muted),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if crate::widgets::ghost_button(ui, "Open session", Some(Icon::ArrowUpRight), p)
                        .clicked()
                    {
                        open_owner = true;
                    }
                });
            });
            crate::chat::approval_card(ui, p, &request, index, total, actions);
        },
    );
    if open_owner {
        app.open_session(session_id);
    }
    response.response.rect.height()
}

fn composer_floating_panel(
    ui: &mut Ui,
    p: &Palette,
    motion_id: Id,
    add: impl FnOnce(&mut Ui),
) -> egui::InnerResponse<()> {
    let enter = motion::animate_bool_with_time(ui.ctx(), motion_id, true, GLASS_ENTER_SECONDS);
    let offset = 3.0 * (1.0 - enter);

    ui.scope(|ui| {
        ui.add_space(offset);
        let frame = egui::Frame::new()
            .fill(p.over(p.popover, Color32::TRANSPARENT))
            .corner_radius(theme::radius::XL)
            .inner_margin(Margin::ZERO)
            .shadow(glass_shadow(p));
        frame.show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui);
        });
    })
}

fn trigger(draft: &str, caret: usize) -> Option<(char, usize, String, usize)> {
    let chars: Vec<(usize, char)> = draft.char_indices().collect();
    let limit = caret.min(chars.len());
    let mut found = None;
    for index in (0..limit).rev() {
        let ch = chars[index].1;
        if matches!(ch, '@' | '$' | '/' | '#') {
            let boundary = index == 0 || chars[index - 1].1.is_whitespace();
            if boundary {
                found = Some(index);
            }
            break;
        }
        if ch.is_whitespace() {
            break;
        }
    }
    let index = found?;
    let kind = chars[index].1;
    if kind == '/' && index != 0 {
        return None;
    }
    let byte = chars[index].0;
    let end = chars
        .get(limit)
        .map(|(byte, _)| *byte)
        .unwrap_or(draft.len());
    let query = draft[byte + kind.len_utf8()..end].to_lowercase();
    if query.contains(char::is_whitespace) {
        return None;
    }
    if kind == '$' && query.chars().next().is_some_and(|ch| ch.is_ascii_digit()) {
        return None;
    }
    Some((kind, byte, query, end))
}

fn apply_picker_choice(draft: &mut String, picker: &Picker, value: &str) -> Option<usize> {
    let start = picker.start_byte.min(draft.len());
    let end = picker.end_byte.min(draft.len());
    if start > end || !draft.is_char_boundary(start) || !draft.is_char_boundary(end) {
        return None;
    }
    let inserted = format!("{}{value} ", picker.kind);
    let prefix = draft[..start].chars().count();
    draft.replace_range(start..end, &inserted);
    Some(prefix + inserted.chars().count())
}

fn char_to_byte(text: &str, index: usize) -> usize {
    text.char_indices()
        .nth(index)
        .map(|(byte, _)| byte)
        .unwrap_or(text.len())
}

fn expand_extension_command(text: &str) -> (String, Option<rchamber_api::PromptFile>) {
    let trimmed = text.trim_start();
    let Some(rest) = trimmed.strip_prefix("/new-extension") else {
        return (text.to_string(), None);
    };
    if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
        return (text.to_string(), None);
    }
    let materialized = rchamber_ext::materialize_authoring_skill().ok();
    let guide = materialized.as_ref().and_then(|path| {
        rchamber_api::PromptFile::from_path(
            path,
            Some("RustChamber extension guide".into()),
            "text/markdown",
            Some("Read this before writing the extension.".into()),
        )
    });
    let fallback = materialized
        .as_ref()
        .map(|path| {
            format!(
                " If the attachment is unavailable, read {} and follow it.",
                path.display()
            )
        })
        .unwrap_or_default();
    let attachment = if guide.is_some() {
        " Follow the attached guide."
    } else {
        ""
    };
    (
        format!(
            "Build the RustChamber extension described below. Keep it minimal and finish quickly: one panel or one status section, no test harness, no repository exploration, and at most one `rchamber ext check`.{attachment}{fallback}\n\n{}",
            rest.trim()
        ),
        guide,
    )
}

fn is_usage_command(app: &RustChamber, text: &str) -> bool {
    text.trim() == "/usage"
        && !app
            .model
            .commands
            .iter()
            .any(|command| command.name == "usage")
}

fn open_usage(app: &mut RustChamber) {
    if !app.ui.context_open {
        app.ui.zone = crate::surfaces::PanelZone::Right;
    }
    app.ui.surface = crate::surfaces::Surface::Context;
    app.ui.context_open = true;
    let load = app.model.active.as_mut().and_then(|chat| {
        if chat.context_usage_loading {
            None
        } else {
            chat.context_usage_loading = true;
            Some(chat.session.id.clone())
        }
    });
    if let Some(session_id) = load {
        app.backend.send(Action::LoadContextUsage(session_id));
    }
}

fn extension_command(app: &RustChamber, text: &str) -> Option<(String, String, String)> {
    let trimmed = text.trim_start();
    let rest = trimmed.strip_prefix('/')?;
    let (name, args) = match rest.find(char::is_whitespace) {
        Some(index) => (&rest[..index], rest[index..].trim()),
        None => (rest, ""),
    };
    if name == "new-extension"
        || name == "usage"
        || app
            .model
            .commands
            .iter()
            .any(|command| command.name == name)
    {
        return None;
    }
    let extension = app.model.extensions.installed.iter().find(|extension| {
        extension.is_active()
            && extension
                .manifest
                .contributes
                .commands
                .iter()
                .any(|command| command.name == name)
    })?;
    Some((
        extension.manifest.id.clone(),
        name.to_string(),
        args.to_string(),
    ))
}

fn composer_picker(
    ctx: &egui::Context,
    app: &RustChamber,
    draft: &str,
    text_id: Id,
) -> Option<Picker> {
    let caret = TextEditState::load(ctx, text_id)
        .and_then(|state| state.cursor.char_range())
        .map(|range| range.primary.index.0)
        .unwrap_or_else(|| draft.chars().count());
    let (kind, start, query, end) = trigger(draft, caret)?;
    let dismissed = ctx.memory(|memory| {
        memory
            .data
            .get_temp::<(usize, String)>(Id::unique("composer-picker-dismissed"))
    });
    if let Some((dismissed_start, dismissed_query)) = dismissed
        && dismissed_start == start
        && dismissed_query == query
    {
        return None;
    }
    let mut items: Vec<PickerItem> = Vec::new();
    let mut width = 420.0;
    match kind {
        '@' => {
            width = 560.0;
            if !query.is_empty() {
                let last = ctx.memory(|memory| {
                    memory
                        .data
                        .get_temp::<(String, f64)>(Id::unique("mention-query"))
                });
                let now = ctx.input(|input| input.time);
                if last
                    .as_ref()
                    .map(|(previous, at)| previous != &query || now - at > 0.25)
                    .unwrap_or(true)
                {
                    app.backend.send(Action::SearchFiles(query.clone()));
                    ctx.memory_mut(|memory| {
                        memory
                            .data
                            .insert_temp(Id::unique("mention-query"), (query.clone(), now))
                    });
                }
            }
            let last = ctx.memory(|memory| {
                memory
                    .data
                    .get_temp::<(String, f64)>(Id::unique("ext-mention-query"))
            });
            let now = ctx.input(|input| input.time);
            if last
                .as_ref()
                .map(|(previous, at)| previous != &query || now - at > 0.25)
                .unwrap_or(true)
            {
                app.backend.send(Action::ExtensionMentions {
                    query: query.clone(),
                });
                ctx.memory_mut(|memory| {
                    memory
                        .data
                        .insert_temp(Id::unique("ext-mention-query"), (query.clone(), now))
                });
            }
            for row in &app.model.extensions.mentions {
                if items.len() >= POPUP_LIMIT {
                    break;
                }
                if !query.is_empty()
                    && !row.label.to_lowercase().contains(&query)
                    && !row.detail.to_lowercase().contains(&query)
                {
                    continue;
                }
                items.push(PickerItem {
                    value: row.text.clone(),
                    label: row.label.clone(),
                    detail: if row.detail.is_empty() {
                        row.extension_name.clone()
                    } else {
                        format!("{} · {}", row.extension_name, row.detail)
                    },
                    icon: Icon::Puzzle,
                    section: "Extensions",
                });
            }
            for agent in app.model.primary_agents() {
                if !query.is_empty()
                    && !agent.name.to_lowercase().contains(&query)
                    && !agent.id.to_lowercase().contains(&query)
                {
                    continue;
                }
                items.push(PickerItem {
                    value: agent.id.clone(),
                    label: agent.name.clone(),
                    detail: "agent".into(),
                    icon: Icon::Bot,
                    section: "Agents",
                });
            }
            for entry in &app.model.files.search {
                if items.len() >= POPUP_LIMIT {
                    break;
                }
                let suffix = if entry.kind == "directory" && !entry.path.ends_with('/') {
                    "/"
                } else {
                    ""
                };
                let value = format!("{}{suffix}", entry.path);
                items.push(PickerItem {
                    value: value.clone(),
                    label: value,
                    detail: if entry.kind == "directory" {
                        "folder".into()
                    } else {
                        String::new()
                    },
                    icon: if entry.kind == "directory" {
                        Icon::Folder
                    } else {
                        Icon::File
                    },
                    section: "Files",
                });
            }
            if !query.is_empty() {
                for session in &app.model.sessions {
                    if items.len() >= POPUP_LIMIT {
                        break;
                    }
                    let title = session.title();
                    if !title.to_lowercase().contains(&query) {
                        continue;
                    }
                    if Some(session.id.as_str()) == app.model.active_id() {
                        continue;
                    }
                    items.push(PickerItem {
                        value: session.id.clone(),
                        label: title.to_string(),
                        detail: "session".into(),
                        icon: Icon::Layers,
                        section: "Sessions",
                    });
                }
            }
        }
        '$' => {
            for skill in &app.model.skills {
                if items.len() >= POPUP_LIMIT {
                    break;
                }
                if !query.is_empty()
                    && !skill.name.to_lowercase().contains(&query)
                    && !skill.id.to_lowercase().contains(&query)
                {
                    continue;
                }
                items.push(PickerItem {
                    value: skill.id.clone(),
                    label: skill.name.clone(),
                    detail: skill.description.clone().unwrap_or_default(),
                    icon: Icon::Spark,
                    section: "Skills",
                });
            }
        }
        '#' => {
            for snippet in &app.model.snippets {
                if items.len() >= POPUP_LIMIT {
                    break;
                }
                if !query.is_empty()
                    && !snippet.name.to_lowercase().contains(&query)
                    && !snippet
                        .aliases
                        .iter()
                        .any(|alias| alias.to_lowercase().contains(&query))
                {
                    continue;
                }
                items.push(PickerItem {
                    value: snippet.name.clone(),
                    label: snippet.name.clone(),
                    detail: snippet.description.clone().unwrap_or_default(),
                    icon: Icon::Copy,
                    section: "Snippets",
                });
            }
        }
        _ => {
            let new_extension = "new-extension";
            if query.is_empty() || new_extension.contains(&query) {
                items.push(PickerItem {
                    value: new_extension.into(),
                    label: "/new-extension".into(),
                    detail: "Build a RustChamber extension with the agent".into(),
                    icon: Icon::Puzzle,
                    section: "RustChamber",
                });
            }
            if !app
                .model
                .commands
                .iter()
                .any(|command| command.name == "usage")
                && (query.is_empty() || "usage".contains(query.to_lowercase().as_str()))
            {
                items.push(PickerItem {
                    value: "usage".into(),
                    label: "/usage".into(),
                    detail: "Open context usage for this session".into(),
                    icon: Icon::Circle,
                    section: "RustChamber",
                });
            }
            for extension in app
                .model
                .extensions
                .installed
                .iter()
                .filter(|extension| extension.is_active())
            {
                for command in &extension.manifest.contributes.commands {
                    if items.len() >= POPUP_LIMIT {
                        break;
                    }
                    if !query.is_empty() && !command.name.to_lowercase().contains(&query) {
                        continue;
                    }
                    if command.name == "new-extension"
                        || command.name == "usage"
                        || app
                            .model
                            .commands
                            .iter()
                            .any(|builtin| builtin.name == command.name)
                    {
                        continue;
                    }
                    items.push(PickerItem {
                        value: command.name.clone(),
                        label: format!("/{}", command.name),
                        detail: command
                            .description
                            .clone()
                            .unwrap_or_else(|| extension.manifest.name.clone()),
                        icon: Icon::Puzzle,
                        section: "Extensions",
                    });
                }
            }
            for command in &app.model.commands {
                if items.len() >= POPUP_LIMIT {
                    break;
                }
                if !query.is_empty() && !command.name.to_lowercase().contains(&query) {
                    continue;
                }
                items.push(PickerItem {
                    value: command.name.clone(),
                    label: format!("/{}", command.name),
                    detail: command.description.clone().unwrap_or_default(),
                    icon: Icon::Command,
                    section: "Commands",
                });
            }
        }
    }
    if items.is_empty() {
        return None;
    }
    items.sort_by_key(|item| {
        let prefix = !item.label.to_lowercase().starts_with(&query);
        (prefix, item.label.to_lowercase())
    });
    items.truncate(POPUP_LIMIT);
    Some(Picker {
        kind,
        start_byte: start,
        end_byte: end,
        query,
        items,
        width,
    })
}

fn picker_keyboard(
    ui: &mut Ui,
    picker: &mut Picker,
    focused: bool,
    draft: &mut String,
    text_id: Id,
) {
    if !focused {
        return;
    }
    let index_id = picker.index_id();
    let mut index = ui
        .memory(|memory| memory.data.get_temp::<usize>(index_id))
        .unwrap_or(0);
    let mut accept = false;
    let mut dismiss = false;
    let count = picker.items.len();
    if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::ArrowDown)) {
        index = (index + 1) % count;
    }
    if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::ArrowUp)) {
        index = (index + count - 1) % count;
    }
    if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Escape)) {
        dismiss = true;
    }
    let tab = ui.input_mut(|input| {
        input.consume_key(Modifiers::NONE, Key::Tab)
            || input.consume_key(Modifiers::SHIFT, Key::Tab)
    });
    if tab {
        index = (index + 1) % count;
    }
    if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Enter)) {
        accept = true;
    }
    if dismiss {
        ui.memory_mut(|memory| {
            memory.data.insert_temp(
                Id::unique("composer-picker-dismissed"),
                (picker.start_byte, picker.query.clone()),
            );
            memory.data.remove_temp::<usize>(index_id);
        });
        return;
    }
    ui.memory_mut(|memory| memory.data.insert_temp(index_id, index));
    if accept {
        if let Some(item) = picker.items.get(index) {
            if let Some(caret) = apply_picker_choice(draft, picker, &item.value)
                && let Some(mut state) = TextEditState::load(ui.ctx(), text_id)
            {
                state
                    .cursor
                    .set_char_range(Some(CCursorRange::one(CCursor::new(caret))));
                state.store(ui.ctx(), text_id);
            }
            ui.memory_mut(|memory| {
                memory.data.remove_temp::<usize>(index_id);
            });
            ui.ctx().memory_mut(|memory| memory.request_focus(text_id));
        }
        picker.items.clear();
    }
}

fn place_caret_popup(
    anchor: CaretAnchor,
    composer: Rect,
    area_top: f32,
    width: f32,
) -> PopupPlacement {
    let fitted = width.max(0.0).min(composer.width());
    let start = anchor.trigger.left() - POPUP_TEXT_INSET;
    let left = start.max(composer.left()).min(composer.right() - fitted);
    let bottom = composer.top() - POPUP_GAP;
    let available = (bottom - area_top - POPUP_EDGE).max(0.0);
    PopupPlacement {
        left,
        bottom,
        width: fitted,
        max_height: available
            .min(POPUP_MAX_HEIGHT)
            .max(POPUP_MIN_HEIGHT.min(available)),
    }
}

fn composer_autocomplete_popup(
    ctx: &egui::Context,
    p: &Palette,
    picker: &Picker,
    anchor: CaretAnchor,
    composer_rect: Rect,
    area: Rect,
) -> Option<String> {
    if picker.items.is_empty() {
        return None;
    }
    let t = motion::animate_bool_with_time(
        ctx,
        Id::unique("composer-picker-motion"),
        true,
        PICKER_ENTER_SECONDS,
    );
    let placement = place_caret_popup(anchor, composer_rect, area.top(), picker.width);
    let bottom = placement.bottom + (1.0 - t) * 3.0;
    let index = ctx
        .memory(|memory| memory.data.get_temp::<usize>(picker.index_id()))
        .unwrap_or(0);
    let last_index_id = Id::unique((
        "composer-picker-last-index",
        picker.kind,
        picker.start_byte,
        picker.query.as_str(),
    ));
    let previous_index = ctx.memory(|memory| memory.data.get_temp::<usize>(last_index_id));
    let open_id = Id::unique("composer-picker-open");
    let was_open = ctx.memory(|memory| memory.data.get_temp::<bool>(open_id).unwrap_or(false));
    let reveal = !was_open || previous_index != Some(index);
    ctx.memory_mut(|memory| {
        memory.data.insert_temp(open_id, true);
        memory.data.insert_temp(last_index_id, index);
    });
    let mut chosen = None;
    let area_response = egui::Area::new(Id::unique("composer-autocomplete"))
        .order(egui::Order::Foreground)
        .fixed_pos(Pos2::new(placement.left, bottom))
        .pivot(egui::Align2::LEFT_BOTTOM)
        .constrain(false)
        .show(ctx, |ui| {
            let frame = popover_frame(p).inner_margin(Margin::same(POPUP_INSET as i8));
            frame.show(ui, |ui| {
                ui.set_width((placement.width - POPUP_INSET * 2.0).max(0.0));
                ScrollArea::vertical()
                    .id_salt("composer-picker-scroll")
                    .max_height((placement.max_height - POPUP_INSET * 2.0).max(POPUP_ROW))
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        let mut section = "";
                        for (row, item) in picker.items.iter().enumerate() {
                            if item.section != section {
                                section = item.section;
                                ui.add_space(4.0);
                                ui.horizontal(|ui| {
                                    ui.add_space(8.0);
                                    ui.label(
                                        RichText::new(section)
                                            .font(theme::font_medium(11.0))
                                            .color(p.fg_muted),
                                    );
                                });
                                ui.add_space(2.0);
                            }
                            let (rect, response) = ui.allocate_exact_size(
                                Vec2::new(ui.available_width(), POPUP_ROW),
                                Sense::click(),
                            );
                            if reveal && row == index {
                                ui.scroll_to_rect(rect, Some(Align::Center));
                            }
                            if response.hovered() || row == index {
                                ui.painter().rect_filled(
                                    rect,
                                    CornerRadius::same(theme::radius::LG),
                                    if row == index { p.selection } else { p.hover },
                                );
                            }
                            icons::paint(
                                ui,
                                item.icon,
                                Rect::from_center_size(
                                    Pos2::new(rect.left() + 18.0, rect.center().y),
                                    Vec2::splat(14.0),
                                ),
                                p.fg_muted,
                            );
                            let detail = if item.detail.is_empty() {
                                None
                            } else {
                                Some(row_galley(
                                    ui,
                                    &item.detail,
                                    theme::font(12.0),
                                    p.fg_muted,
                                    (rect.width() * 0.42).max(40.0),
                                ))
                            };
                            let detail_width = detail
                                .as_ref()
                                .map(|galley| galley.size().x + 8.0)
                                .unwrap_or(0.0);
                            let label = row_galley(
                                ui,
                                &item.label,
                                theme::font(13.5),
                                p.fg,
                                (rect.width() - 40.0 - detail_width).max(40.0),
                            );
                            ui.painter().with_clip_rect(rect).galley(
                                Pos2::new(
                                    rect.left() + 32.0,
                                    rect.center().y - label.size().y / 2.0,
                                ),
                                label,
                                p.fg,
                            );
                            if let Some(detail) = detail {
                                ui.painter().with_clip_rect(rect).galley(
                                    Pos2::new(
                                        rect.right() - 8.0 - detail.size().x,
                                        rect.center().y - detail.size().y / 2.0,
                                    ),
                                    detail,
                                    p.fg_muted,
                                );
                            }
                            if response.hovered() {
                                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                            }
                            if response.clicked() {
                                chosen = Some(item.value.clone());
                            }
                        }
                        ui.add_space(POPUP_INSET);
                    });
            });
        });
    ctx.move_to_top(area_response.response.layer_id);
    chosen
}

fn row_galley(ui: &Ui, text: &str, font: FontId, color: Color32, width: f32) -> Arc<egui::Galley> {
    let mut job = LayoutJob::single_section(
        text.to_string(),
        TextFormat {
            font_id: font,
            color,
            ..Default::default()
        },
    );
    job.wrap.max_width = width.max(1.0);
    job.wrap.max_rows = 1;
    job.wrap.break_anywhere = true;
    job.wrap.overflow_character = Some('…');
    ui.fonts_mut(|fonts| fonts.layout_job(job))
}

fn set_cursor_to_end(ctx: &egui::Context, text_id: Id, draft: &str) {
    let end = draft.chars().count();
    if let Some(mut state) = TextEditState::load(ctx, text_id) {
        state
            .cursor
            .set_char_range(Some(CCursorRange::one(CCursor::new(end))));
        state.store(ctx, text_id);
    }
    ctx.memory_mut(|memory| memory.request_focus(text_id));
}

pub fn current_model(app: &RustChamber) -> Option<ModelRef> {
    app.model
        .active
        .as_ref()
        .and_then(|chat| chat.model.clone())
        .or_else(|| app.ui.home_model.clone())
        .or_else(|| app.model.default_model())
}

pub fn current_agent(app: &RustChamber) -> Option<String> {
    app.model
        .active
        .as_ref()
        .and_then(|chat| chat.agent.clone())
        .or_else(|| app.ui.home_agent.clone())
        .or_else(|| {
            app.model
                .primary_agents()
                .first()
                .map(|agent| agent.id.clone())
        })
}

fn shorten(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut out: String = text.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn modifiers(shift: bool, ctrl: bool, alt: bool, command: bool) -> Modifiers {
        Modifiers {
            alt,
            ctrl,
            shift,
            mac_cmd: false,
            command,
        }
    }

    #[test]
    fn enter_matrix_matches_the_reference() {
        let plain = modifiers(false, false, false, false);
        let shift = modifiers(true, false, false, false);
        let ctrl = modifiers(false, true, false, true);
        let alt = modifiers(false, false, true, false);

        assert!(should_submit_enter(plain, false, false, false));
        assert!(!should_submit_enter(shift, false, false, false));
        assert!(should_submit_enter(ctrl, false, false, false));
        assert!(!should_submit_enter(alt, false, false, false));

        assert!(should_submit_enter(plain, false, true, true));
        assert!(!should_submit_enter(shift, false, true, true));
        assert!(should_submit_enter(ctrl, false, true, true));
        assert!(!should_submit_enter(alt, false, true, true));

        assert!(!should_submit_enter(plain, false, true, false));
        assert!(should_submit_enter(ctrl, false, true, false));

        assert!(!should_submit_enter(plain, true, false, false));
        assert!(should_submit_enter(ctrl, true, false, false));
    }

    #[test]
    fn footer_caps_never_overlap_at_narrow_widths() {
        for available in [160.0f32, 220.0, 300.0, 390.0, 470.0, 630.0, 900.0] {
            for agent in [24.0f32, 57.0, 96.0] {
                for effort in [None, Some(26.0f32), Some(96.0)] {
                    let caps = footer_caps(available, agent, effort);
                    let effort_chrome = if effort.is_some() { EFFORT_CHROME } else { 0.0 };
                    let total = FOOTER_SEND
                        + FOOTER_ITEM_GAP * 3.0
                        + caps.agent
                        + AGENT_CHROME
                        + caps.model
                        + MODEL_CHROME
                        + caps.effort
                        + effort_chrome;
                    assert!(
                        total <= available + 0.01,
                        "available {available} agent {agent} effort {effort:?} total {total}"
                    );
                    assert!(caps.model >= 0.0);
                }
            }
        }
    }

    #[test]
    fn footer_caps_truncate_the_model_before_the_effort() {
        let wide = footer_caps(630.0, 33.0, Some(26.0));
        // Fork raises LABEL_MAX_WIDTH to 900 so long model names are not
        // truncated; at this width the model gets all remaining room.
        assert!(wide.model >= 400.0 && wide.model <= LABEL_MAX_WIDTH);
        assert_eq!(wide.agent, 33.0);
        assert_eq!(wide.effort, 26.0);

        let narrow = footer_caps(470.0, 96.0, Some(96.0));
        assert!(narrow.model >= MODEL_LABEL_MIN - 0.01);
        assert!(narrow.effort < 96.0);
        assert_eq!(narrow.agent, FLIP_LABEL_CAP - AGENT_CHROME);

        let tiny = footer_caps(220.0, 96.0, Some(96.0));
        assert_eq!(tiny.model, MODEL_LABEL_MIN);
        assert!(tiny.agent < FLIP_LABEL_CAP - AGENT_CHROME);
        assert_eq!(tiny.effort, 0.0);
    }

    #[test]
    fn footer_plan_drops_optional_and_text_controls_as_width_tightens() {
        let wide_chat = footer_plan(747.0, false);
        assert!(wide_chat.layers && wide_chat.goal && wide_chat.labels && wide_chat.pickers);

        let wide_home = footer_plan(747.0, true);
        assert!(wide_home.layers && !wide_home.goal && wide_home.labels && wide_home.pickers);

        let optional_edge = footer_plan(FOOTER_OPTIONAL_MIN, false);
        assert!(optional_edge.layers && optional_edge.goal && optional_edge.labels);
        let below_optional = footer_plan(FOOTER_OPTIONAL_MIN - 0.5, false);
        assert!(!below_optional.layers && !below_optional.goal && below_optional.labels);

        let labels_edge = footer_plan(FOOTER_LABELS_MIN, false);
        assert!(labels_edge.labels && labels_edge.pickers);
        let below_labels = footer_plan(FOOTER_LABELS_MIN - 0.5, false);
        assert!(!below_labels.labels && below_labels.pickers);

        let below_pickers = footer_plan(FOOTER_PICKERS_MIN - 0.5, false);
        assert!(!below_pickers.labels && !below_pickers.pickers);
    }

    #[test]
    fn footer_row_fits_from_tiny_to_wide_composers() {
        for window in [
            250.0f32, 320.0, 360.0, 400.0, 440.0, 480.0, 520.0, 560.0, 600.0, 720.0, 900.0,
        ] {
            let content = composer_width(window) - FOOTER_PAD_X - FOOTER_PAD_END;
            for home in [true, false] {
                for dictation in [false, true] {
                    for follow_up in [false, true] {
                        for (agent, effort) in
                            [(24.0f32, None), (57.0, Some(26.0)), (96.0, Some(96.0))]
                        {
                            let plan = footer_plan(content, home);
                            let left = footer_left_width(plan);
                            let trailing = footer_trailing_width(dictation, follow_up);
                            let room = content - left - FOOTER_GROUP_GAP - trailing;
                            let ltr = if plan.labels {
                                let caps = footer_caps(room.max(0.0), agent, effort);
                                assert!(
                                    caps.model >= MODEL_LABEL_MIN - 0.01,
                                    "window {window} home {home} model cap {}",
                                    caps.model
                                );
                                let effort_part = if effort.is_some() {
                                    FOOTER_ITEM_GAP + EFFORT_CHROME + caps.effort
                                } else {
                                    0.0
                                };
                                MODEL_CHROME
                                    + caps.model
                                    + effort_part
                                    + FOOTER_ITEM_GAP
                                    + AGENT_CHROME
                                    + caps.agent
                            } else {
                                let mut width = FOOTER_BUTTON;
                                if plan.pickers {
                                    if effort.is_some() {
                                        width += FOOTER_ITEM_GAP + FOOTER_BUTTON;
                                    }
                                    width += FOOTER_ITEM_GAP + FOOTER_BUTTON;
                                }
                                width
                            };
                            let total = left
                                + FOOTER_GROUP_GAP
                                + ltr
                                + FOOTER_ITEM_GAP
                                + FOOTER_SEND
                                + trailing;
                            assert!(
                                total <= content + 0.01,
                                "window {window} content {content} home {home} dictation {dictation} follow_up {follow_up} agent {agent} effort {effort:?} plan {plan:?} total {total}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn permission_shield_is_only_amber_while_pending() {
        let p = Palette::dark();
        assert_eq!(permission_ink(&p, false, false), p.fg_muted);
        assert_eq!(permission_ink(&p, false, true), p.fg);
        assert_eq!(permission_ink(&p, true, false), p.warning_text);
        assert_eq!(permission_ink(&p, true, true), p.warning_text);
    }

    #[test]
    fn footer_icon_controls_expose_accessible_buttons() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            ui.set_width(600.0);
            let p = Palette::dark();
            let attach = widgets::icon_button_hit(
                ui,
                Icon::Paperclip,
                FOOTER_ICON,
                FOOTER_BUTTON,
                p.fg_muted,
            );
            widgets::name(&attach, "Attach files");
            let layers =
                widgets::icon_button_hit(ui, Icon::Layers, FOOTER_ICON, FOOTER_BUTTON, p.fg_muted);
            widgets::name(&layers, "Run on several models");
            permission_icon(ui, &p, false, false);
            permission_icon(ui, &p, true, true);
            footer_circle_button(ui, &p, CircleAction::Send);
            footer_circle_button(ui, &p, CircleAction::Queue);
            footer_circle_button(ui, &p, CircleAction::Stop);
            footer_icon_action(ui, &p, Icon::Mic, "Dictate", FooterIconTone::Muted);
            footer_icon_action(
                ui,
                &p,
                Icon::Stop,
                "Stop dictation",
                FooterIconTone::ErrorSoft,
            );
        });
        let update = output
            .platform_output
            .accesskit_update
            .as_ref()
            .expect("accesskit tree update");
        for label in [
            "Attach files",
            "Run on several models",
            "Ask before tools",
            "Allow all in session",
            "Send",
            "Queue follow-up",
            "Stop",
            "Dictate",
            "Stop dictation",
        ] {
            assert!(
                update
                    .nodes
                    .iter()
                    .any(|(_, node)| node.role() == egui::Role::Button
                        && node.label() == Some(label)),
                "missing accessible button {label:?}"
            );
        }
        output.textures_delta.clear();
    }

    #[test]
    fn effort_labels_are_capitalized_and_default_is_untinted() {
        assert_eq!(display_effort(None), "Default");
        assert_eq!(display_effort(Some("")), "Default");
        assert_eq!(display_effort(Some("default")), "Default");
        assert_eq!(display_effort(Some("low")), "Low");
        assert_eq!(display_effort(Some("high")), "High");
        assert_eq!(display_effort(Some("max")), "Max");
        assert_eq!(display_effort(Some("xhigh")), "Xhigh");
    }

    #[test]
    fn model_row_slots_leave_room_for_the_thinking_suffix() {
        let row = Rect::from_min_size(Pos2::new(100.0, 200.0), Vec2::new(380.0, MODEL_ROW));
        let thinking_left = row.left() + 27.0 + 120.0 + 8.0;
        let thinking_right = row.right() - MODEL_ROW_TRAILING - 8.0;
        assert!(thinking_right - thinking_left > 40.0);
        let ctx_right = row.right() - MODEL_ROW_TRAILING;
        let check_right =
            row.right() - MODEL_ROW_PAD - MODEL_ROW_STAR - MODEL_ROW_SLOT_GAP - MODEL_ROW_CHECK;
        let star_left = row.right() - MODEL_ROW_PAD - MODEL_ROW_STAR;
        assert!(thinking_right < ctx_right);
        assert!(ctx_right < check_right);
        assert!(check_right <= star_left);
        assert_eq!(favorite_key("anthropic", "claude"), "anthropic/claude");
    }

    #[test]
    fn clicking_below_the_last_line_goes_to_the_end() {
        let editor = Rect::from_min_size(Pos2::new(100.0, 200.0), Vec2::new(400.0, 64.0));
        let text_bottom = 236.0;
        assert!(click_lands_below_text(
            editor,
            text_bottom,
            Some(Pos2::new(120.0, 250.0))
        ));
        assert!(!click_lands_below_text(
            editor,
            text_bottom,
            Some(Pos2::new(120.0, 220.0))
        ));
        assert!(!click_lands_below_text(
            editor,
            text_bottom,
            Some(Pos2::new(120.0, 300.0))
        ));
        assert!(!click_lands_below_text(editor, text_bottom, None));
    }

    #[test]
    fn model_label_elides_when_the_footer_is_tight() {
        egui::__run_test_ui(|ui| {
            let galley = row_galley(
                ui,
                "DeepSeek V4.1 Flash",
                theme::font_medium(12.5),
                Color32::PLACEHOLDER,
                72.0,
            );
            assert_eq!(galley.rows.len(), 1);
            assert!(galley.size().x <= 73.0, "width {}", galley.size().x);
            assert!(galley.elided);
        });
    }

    #[test]
    fn image_paste_needs_an_empty_text_clipboard_and_a_paste_command() {
        let picture = std::sync::Arc::new(egui::ColorImage::filled([1, 1], Color32::RED));
        let paste_image = egui::Event::PasteImage(picture);
        let key = |modifiers| egui::Event::Key {
            key: Key::V,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers,
        };

        assert!(paste_events(std::slice::from_ref(&paste_image)).wants_image());
        assert!(paste_events(&[key(Modifiers::COMMAND)]).wants_image());
        assert!(paste_events(&[egui::Event::Paste("text".into())]).text);
        assert!(
            !paste_events(&[egui::Event::Paste("text".into()), paste_image.clone()]).wants_image()
        );
        assert!(!paste_events(&[key(Modifiers::NONE)]).wants_image());
        assert!(!paste_events(&[]).wants_image());
    }

    #[test]
    fn pasted_images_save_as_png_attachments() {
        use rchamber_api::PromptFileSource;

        let ctx = egui::Context::default();
        let image = image::RgbaImage::from_pixel(3, 2, image::Rgba([180, 40, 60, 255]));
        let path = save_pasted_image(&ctx, &image).expect("png file");
        assert_eq!(
            path.extension().and_then(|value| value.to_str()),
            Some("png")
        );
        let bytes = std::fs::read(&path).unwrap();
        assert!(bytes.starts_with(&[0x89, b'P', b'N', b'G']));
        let items = attachments::prepare_path(&path, None).unwrap();
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].file.mime, "image/png");
        assert!(matches!(items[0].file.source, PromptFileSource::Inline));
        assert!(items[0].size > 0);
        let _ = std::fs::remove_file(path);
    }

    #[test]
    fn picker_sits_above_the_composer_and_never_overlaps_it() {
        let anchor = CaretAnchor {
            trigger: Rect::from_min_size(Pos2::new(200.0, 600.0), Vec2::new(1.0, 20.0)),
        };
        let composer = Rect::from_min_size(Pos2::new(100.0, 500.0), Vec2::new(800.0, 160.0));
        let placement = place_caret_popup(anchor, composer, 0.0, 560.0);
        assert_eq!(placement.left, 188.0);
        assert_eq!(placement.bottom, composer.top() - POPUP_GAP);
        assert_eq!(placement.width, 560.0);
        assert_eq!(placement.max_height, POPUP_MAX_HEIGHT);

        let tall = Rect::from_min_size(Pos2::new(100.0, 320.0), Vec2::new(800.0, 160.0));
        let placement = place_caret_popup(anchor, tall, 0.0, 560.0);
        assert!(placement.max_height < POPUP_MAX_HEIGHT);
        assert!(placement.max_height >= POPUP_MIN_HEIGHT);
        assert!(placement.bottom - placement.max_height >= 0.0);

        let tight = Rect::from_min_size(Pos2::new(100.0, 100.0), Vec2::new(800.0, 160.0));
        let placement = place_caret_popup(anchor, tight, 0.0, 560.0);
        assert_eq!(placement.max_height, tight.top() - POPUP_GAP - POPUP_EDGE);
        assert!(placement.bottom - placement.max_height >= 0.0);

        let clamped = place_caret_popup(anchor, tight, 0.0, 1600.0);
        assert_eq!(clamped.width, composer.width());
        assert_eq!(clamped.left, composer.left());
    }

    fn test_picker(count: usize) -> Picker {
        Picker {
            kind: '@',
            start_byte: 0,
            end_byte: 1,
            query: String::new(),
            items: (0..count)
                .map(|index| PickerItem {
                    value: format!("item-{index}"),
                    label: format!("Item {index}"),
                    detail: String::new(),
                    icon: Icon::Bot,
                    section: "Agents",
                })
                .collect(),
            width: 560.0,
        }
    }

    fn popup_area_rect(picker: &Picker) -> Rect {
        let ctx = egui::Context::default();
        let palette = Palette::dark();
        let composer = Rect::from_min_size(Pos2::new(200.0, 600.0), Vec2::new(720.0, 160.0));
        let anchor = CaretAnchor {
            trigger: Rect::from_min_size(Pos2::new(300.0, 700.0), Vec2::new(1.0, 20.0)),
        };
        let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(1440.0, 900.0));
        for _ in 0..3 {
            ctx.run_pass(egui::RawInput::default(), |ctx| {
                composer_autocomplete_popup(ctx, &palette, picker, anchor, composer, area);
            })
            .drop_without_applying_deltas();
        }
        let rect = ctx
            .memory(|memory| memory.area_rect(Id::unique("composer-autocomplete")))
            .expect("popup area");
        assert!((rect.bottom() - (composer.top() - POPUP_GAP)).abs() <= 3.0);
        assert!(rect.top() >= area.top());
        assert!(rect.width() <= composer.width());
        rect
    }

    #[test]
    fn a_single_item_popup_stays_compact() {
        let ctx = egui::Context::default();
        let context = ctx.clone();
        let mut output = ctx.run_ui(egui::RawInput::default(), |_ui| {
            let picker = test_picker(1);
            let anchor = CaretAnchor {
                trigger: Rect::from_min_size(Pos2::new(100.0, 500.0), Vec2::new(2.0, 20.0)),
            };
            let composer = Rect::from_min_size(Pos2::new(80.0, 540.0), Vec2::new(600.0, 100.0));
            let area = Rect::from_min_size(Pos2::ZERO, Vec2::new(1200.0, 800.0));
            let _ = composer_autocomplete_popup(
                &context,
                &Palette::dark(),
                &picker,
                anchor,
                composer,
                area,
            );
            let rect = context
                .memory(|memory| memory.area_rect(Id::unique("composer-autocomplete")))
                .expect("popup area");
            assert!(rect.height() < POPUP_MIN_HEIGHT, "height {}", rect.height());
        });
        output.textures_delta.clear();
    }

    #[test]
    fn popup_area_is_anchored_above_the_composer() {
        let rect = popup_area_rect(&test_picker(1));
        assert!(rect.height() < POPUP_MIN_HEIGHT);
    }

    #[test]
    fn popup_area_grows_up_to_its_cap() {
        let rect = popup_area_rect(&test_picker(20));
        assert!(
            rect.height() <= POPUP_MAX_HEIGHT + 1.0,
            "height {}",
            rect.height()
        );
        assert!(
            rect.height() >= POPUP_MIN_HEIGHT,
            "height {}",
            rect.height()
        );
    }

    #[test]
    fn large_text_paste_thresholds() {
        assert!(!is_large_plain_text_paste("hello"));
        assert!(!is_large_plain_text_paste(&" ".repeat(4000)));
        assert!(is_large_plain_text_paste(&"a".repeat(LARGE_PASTE_CHARS)));
        assert!(is_large_plain_text_paste(
            &std::iter::repeat_n("line", LARGE_PASTE_LINES)
                .collect::<Vec<_>>()
                .join("\n")
        ));
    }

    #[test]
    fn box_takes_the_full_760_column() {
        assert_eq!(composer_width(1400.0), 760.0);
        assert_eq!(composer_width(768.0), 736.0);
        assert!(composer_width(600.0) < 600.0);
        assert_eq!(EDITOR_PAD_TOP, 9.0);
        assert_eq!(EDITOR_PAD_BOTTOM, 9.0);
        assert_eq!(EDITOR_LINE_HEIGHT, 22.0);
        assert_eq!(BOX_RADIUS, 10);
    }

    #[test]
    fn queue_label_elides_inside_its_reserved_width() {
        egui::__run_test_ui(|ui| {
            let galley = row_galley(
                ui,
                &"a very long queued message ".repeat(20),
                theme::font(14.0),
                ui.visuals().text_color(),
                240.0,
            );
            assert_eq!(galley.rows.len(), 1);
            assert!(galley.size().x <= 241.0, "width {}", galley.size().x);
            assert!(galley.elided);
            assert!(xs_button_width(ui, "Edit", Some(Icon::Pencil)) >= 50.0);
            assert_eq!(xs_button_width(ui, "", None), 24.0);
        });
    }

    #[test]
    fn queue_dragging_clears_stale_state_for_a_single_row() {
        let ctx = egui::Context::default();
        let drag_id = Id::unique("queue-drag-test");
        let start_id = Id::unique("queue-drag-start");
        ctx.memory_mut(|memory| {
            memory.data.insert_temp(drag_id, 0usize);
            memory.data.insert_temp(start_id, 10.0_f32);
        });
        assert!(!queue_dragging(&ctx, drag_id, 1, 0));
        assert_eq!(
            ctx.memory(|memory| memory.data.get_temp::<usize>(drag_id)),
            None
        );
        assert_eq!(
            ctx.memory(|memory| memory.data.get_temp::<f32>(start_id)),
            None
        );

        ctx.memory_mut(|memory| memory.data.insert_temp(drag_id, 0usize));
        assert!(queue_dragging(&ctx, drag_id, 2, 0));
        assert!(!queue_dragging(&ctx, drag_id, 2, 1));

        ctx.memory_mut(|memory| memory.data.insert_temp(drag_id, 3usize));
        assert!(!queue_dragging(&ctx, drag_id, 2, 0));
        assert_eq!(
            ctx.memory(|memory| memory.data.get_temp::<usize>(drag_id)),
            None
        );
    }

    #[test]
    fn attachment_and_queue_metrics_match_the_reference() {
        assert_eq!(ATTACHMENT_HEIGHT, 22.0);
        assert_eq!(ATTACHMENT_NAME_MAX, 200.0);
        assert_eq!(QUEUE_ROW, 26.0);
        assert_eq!(EDITOR_MIN_HEIGHT, 40.0);
        assert_eq!(FOOTER_BUTTON, 30.0);
        assert_eq!(FOOTER_SEND, 30.0);
        assert_eq!(FOOTER_ICON, 16.0);
        assert_eq!(FOOTER_HEIGHT, 40.0);
    }

    #[test]
    fn placeholder_copy_teaches_mentions_skills_and_commands() {
        let (long, short) = placeholder_copy(false);
        assert_eq!(
            long,
            "Plan, build, or ask. @ to mention, $ for skills, / for commands"
        );
        assert!(long.contains('@') && long.contains('$') && long.contains('/'));
        assert!(short.ends_with('…'));
        assert!(short.chars().count() < long.chars().count());

        let (busy_long, busy_short) = placeholder_copy(true);
        assert!(busy_long.contains("queue"));
        assert!(busy_short.starts_with("Queue"));
    }

    #[test]
    fn placeholder_switches_to_the_short_copy_when_narrow() {
        egui::__run_test_ui(|ui| {
            let (long, short) = placeholder_copy(false);
            ui.scope(|ui| {
                ui.set_width(720.0);
                assert_eq!(placeholder_text(ui, true, false, false), long);
                assert_eq!(placeholder_text(ui, false, false, false), long);
            });
            ui.scope(|ui| {
                ui.set_width(210.0);
                assert_eq!(placeholder_text(ui, true, false, false), short);
                assert_eq!(placeholder_text(ui, false, true, false), placeholder_copy(true).1);
            });
        });
    }

    #[test]
    fn tokens_are_neutral_chips_at_word_boundaries() {
        let spans = token_spans("look @src/main.rs and $5");
        assert_eq!(spans.len(), 1);
        assert_eq!(spans[0].start_byte, 5);
        assert_eq!(
            &"look @src/main.rs and $5"[spans[0].start_byte..spans[0].end_byte],
            "@src/main.rs"
        );
        let spans = token_spans("/usr/bin ");
        assert_eq!(spans.len(), 1);
        assert_eq!(token_spans("/usr/bin").len(), 0);
    }

    #[test]
    fn new_extension_expands_into_a_short_prompt_and_a_guide() {
        let (text, guide) = expand_extension_command("/new-extension a deploy board");
        assert!(text.contains("a deploy board"));
        assert!(text.contains("attached guide"));
        assert!(text.chars().count() < 400);
        let guide = guide.unwrap();
        assert!(guide.uri.starts_with("file://"));
        assert!(guide.uri.contains("SKILL.md"));
        assert_eq!(guide.mime, "text/markdown");
        assert_eq!(
            expand_extension_command("/new-extensionish").0,
            "/new-extensionish"
        );
        assert_eq!(expand_extension_command("hello").0, "hello");
    }

    fn test_model(provider: &str, id: &str, name: &str) -> Model {
        Model {
            id: id.into(),
            model_id: id.into(),
            provider_id: provider.into(),
            name: name.into(),
            family: None,
            kind: None,
            variants: vec![
                rchamber_api::models::ModelVariant {
                    id: "low".into(),
                    settings: Default::default(),
                },
                rchamber_api::models::ModelVariant {
                    id: "high".into(),
                    settings: Default::default(),
                },
            ],
            cost: Vec::new(),
            status: None,
            enabled: true,
            limit: None,
            time: None,
            capabilities: None,
        }
    }

    #[test]
    fn model_picker_orders_favorites_then_recent_then_providers() {
        let models = vec![
            test_model("anthropic", "a1", "Alpha"),
            test_model("anthropic", "a2", "Beta"),
            test_model("openai", "o1", "Gamma"),
        ];
        let labels = vec![
            ("anthropic".to_string(), "Anthropic".to_string()),
            ("openai".to_string(), "OpenAI".to_string()),
        ];
        let rows = picker_rows(
            &models,
            &["openai/o1".to_string()],
            &["anthropic/a2".to_string(), "openai/o1".to_string()],
            "",
            &labels,
        );
        let headers: Vec<&str> = rows
            .iter()
            .filter_map(|(header, _)| header.as_deref())
            .collect();
        assert_eq!(headers, vec!["Favorites", "Recent", "Anthropic"]);
        let ids: Vec<&str> = rows.iter().map(|(_, model)| model.id.as_str()).collect();
        assert_eq!(ids, vec!["o1", "a2", "a1"]);
        assert_eq!(rows[0].0.as_deref(), Some("Favorites"));
        assert_eq!(rows[1].0.as_deref(), Some("Recent"));
        assert_eq!(rows[2].0.as_deref(), Some("Anthropic"));
    }

    #[test]
    fn model_picker_query_filters_and_skips_empty_sections() {
        let models = vec![
            test_model("anthropic", "a1", "Alpha"),
            test_model("openai", "o1", "Gamma"),
        ];
        let rows = picker_rows(
            &models,
            &["anthropic/a1".to_string()],
            &[],
            "gam",
            &[("openai".to_string(), "OpenAI".to_string())],
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].0.as_deref(), Some("OpenAI"));
        assert_eq!(rows[0].1.id, "o1");
    }

    #[test]
    fn model_cycle_wraps_favorites_then_recent_then_the_rest() {
        let models = vec![
            test_model("anthropic", "a1", "Alpha"),
            test_model("openai", "o1", "Gamma"),
            test_model("google", "g1", "Delta"),
        ];
        let order = cycle_order(
            &models,
            &["google/g1".to_string()],
            &["openai/o1".to_string()],
        );
        assert_eq!(order, vec!["google/g1", "openai/o1", "anthropic/a1"]);
        assert_eq!(
            step_cycle(&order, Some("google/g1"), false).as_deref(),
            Some("openai/o1")
        );
        assert_eq!(
            step_cycle(&order, Some("google/g1"), true).as_deref(),
            Some("anthropic/a1"),
            "backwards wraps from the first entry"
        );
        assert_eq!(
            step_cycle(&order, Some("missing"), false).as_deref(),
            Some("google/g1")
        );
        assert_eq!(
            step_cycle(&order, Some("anthropic/a1"), false).as_deref(),
            Some("google/g1")
        );
        assert_eq!(step_cycle(&[], None, false), None);
    }

    #[test]
    fn effort_memory_roundtrips_per_model_and_ignores_defaults() {
        let mut settings = crate::persist::Settings::default();
        let model = test_model("anthropic", "a1", "Alpha");
        let key = favorite_key("anthropic", "a1");
        assert_eq!(remembered_variant(&settings, &key, &model), None);
        record_effort(&mut settings, &key, Some("high"));
        assert_eq!(
            remembered_variant(&settings, &key, &model).as_deref(),
            Some("high")
        );
        record_effort(&mut settings, &key, Some("default"));
        assert_eq!(remembered_variant(&settings, &key, &model), None);
        settings
            .effort_by_model
            .insert(key.clone(), "unknown".into());
        assert_eq!(
            remembered_variant(&settings, &key, &model),
            None,
            "variants the model does not offer are ignored"
        );
    }

    #[test]
    fn recent_models_move_to_front_deduplicated_and_capped() {
        let mut settings = crate::persist::Settings::default();
        for index in 0..10 {
            record_recent(&mut settings, &format!("p/m{index}"));
        }
        assert_eq!(settings.recent_models.len(), 8);
        assert_eq!(settings.recent_models[0], "p/m9");
        record_recent(&mut settings, "p/m3");
        assert_eq!(settings.recent_models[0], "p/m3");
        assert_eq!(
            settings
                .recent_models
                .iter()
                .filter(|key| *key == "p/m3")
                .count(),
            1
        );
    }

    #[test]
    fn model_picker_settings_default_when_missing_from_json() {
        let settings: crate::persist::Settings = serde_json::from_str("{}").unwrap();
        assert!(settings.favorite_models.is_empty());
        assert!(settings.recent_models.is_empty());
        assert!(settings.effort_by_model.is_empty());
        let mut settings = crate::persist::Settings::default();
        settings.favorite_models.push("a/b".into());
        settings.recent_models.push("a/b".into());
        settings.effort_by_model.insert("a/b".into(), "high".into());
        let text = serde_json::to_string(&settings).unwrap();
        let restored: crate::persist::Settings = serde_json::from_str(&text).unwrap();
        assert_eq!(restored.favorite_models, vec!["a/b"]);
        assert_eq!(restored.recent_models, vec!["a/b"]);
        assert_eq!(
            restored.effort_by_model.get("a/b").map(String::as_str),
            Some("high")
        );
    }
}

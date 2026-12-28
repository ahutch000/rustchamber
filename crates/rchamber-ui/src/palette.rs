use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, EventFilter, Id, Key, Layout, Margin, Modifiers,
    Pos2, Rect, RichText, ScrollArea, Sense, Stroke, StrokeKind, Ui, UiBuilder, Vec2,
};
use rchamber_api::models::FileEntry;
use rchamber_app::format::relative_time;
use rchamber_app::{Action, Connection, ContentHit, SearchHit, SearchScope, ToastKind};

use crate::app::RustChamber;
use crate::icons::{self, Icon};
use crate::keybindings::{self, Keymap, Scope};
use crate::motion;
use crate::settings;
use crate::surfaces::Surface;
use crate::theme::{self, Palette};

const PANEL_MAX_WIDTH: f32 = 580.0;
const PANEL_MIN_WIDTH: f32 = 200.0;
const PANEL_EDGE_GAP: f32 = 16.0;
const TOP_OFFSET: f32 = 72.0;
const TOP_RATIO_MIN: f32 = 0.25;
const INPUT_HEIGHT: f32 = 42.0;
const CLOSE_CHIP: &str = "ESC to close";
const ROW_FONT: f32 = 13.5;
const KEYCAP_FONT: f32 = 11.0;
const LIST_MAX_HEIGHT: f32 = 400.0;
const LIST_HEIGHT_RATIO: f32 = 0.6;
const ITEM_HEIGHT: f32 = 32.0;
const ITEM_RADIUS: u8 = 9;
const ITEM_PAD_X: f32 = 8.0;
const GROUP_PAD_X: f32 = 8.0;
const GROUP_PAD_Y: f32 = 4.0;
const GROUP_HEADING_HEIGHT: f32 = 28.0;
const FOOTER_HEIGHT: f32 = 29.0;
const EMPTY_HEIGHT: f32 = 66.0;
const MOTION_SECONDS: f32 = motion::FAST;
const SCALE_FROM: f32 = 0.98;
const SESSION_LIMIT: usize = 5;
const RESULT_LIMIT: usize = 7;
const PREFIX_LIMIT: usize = 32;
const FILE_SEARCH_MIN_CHARS: usize = 2;
const FILE_SEARCH_DEBOUNCE_SECONDS: f64 = 0.25;
const MESSAGE_SEARCH_MIN_CHARS: usize = 3;
const MESSAGE_SEARCH_DEBOUNCE_SECONDS: f64 = 0.22;
const CONTENT_SEARCH_MIN_CHARS: usize = 2;
const CONTENT_SEARCH_DEBOUNCE_SECONDS: f64 = 0.3;
const MESSAGE_RESULT_LIMIT: usize = 10;
const CONTROL_ROW_HEIGHT: f32 = 36.0;
const BRANCH_CACHE_SECONDS: f64 = 2.0;
const HINT: &str = "Search…  > actions  @ sessions  # files  ? messages  : branches  / settings";

static PALETTE_REQUEST_SEQ: AtomicU64 = AtomicU64::new(1);

fn next_request_id() -> u64 {
    PALETTE_REQUEST_SEQ.fetch_add(1, Ordering::Relaxed)
}

#[derive(Clone, Debug)]
enum PaletteCommand {
    Key(keybindings::Command),
    SettingsPage(usize),
    ToggleTheme,
    OpenFolder,
    Reconnect,
    MarkAllRead,
    Home,
    OpenSession(String),
    OpenProject(String),
    OpenFile(String),
    OpenMessage {
        session_id: String,
        message_id: String,
    },
    OpenFileAt {
        path: String,
        line: usize,
    },
    CheckoutBranch {
        root: PathBuf,
        branch: String,
    },
    NewWorktree,
    MoveSessionToWorktree,
    RunOnSeveralModels,
    OpenRunOverview,
    OpenScheduledTasks,
    NewScheduledTask,
    SetSessionGoal,
    OpenQuickChat,
    ToggleDropDown,
    TranscribeAudioFile,
    ReadLastAnswer,
    StopSpeaking,
}

#[derive(Clone, Debug)]
struct Entry {
    label: String,
    detail: String,
    icon: Icon,
    shortcut: Option<String>,
    command: PaletteCommand,
}

#[derive(Clone, Debug)]
struct Group {
    title: &'static str,
    score: u32,
    items: Vec<Entry>,
}

/// Prefix modes for the unified palette:
/// `>` commands and actions, `@` sessions and projects, `#` files,
/// `?` messages, `:` local git branches, `/` settings pages. No prefix
/// searches everything.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    All,
    Actions,
    Sessions,
    Files,
    Messages,
    Branches,
    Settings,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    Commands,
    Sessions,
    Projects,
    Files,
    Messages,
    Branches,
    Settings,
}

impl Mode {
    fn allows(self, source: Source) -> bool {
        match self {
            Mode::All => true,
            Mode::Actions => source == Source::Commands,
            Mode::Sessions => matches!(source, Source::Sessions | Source::Projects),
            Mode::Files => source == Source::Files,
            Mode::Messages => source == Source::Messages,
            Mode::Branches => source == Source::Branches,
            Mode::Settings => source == Source::Settings,
        }
    }

    fn is_prefixed(self) -> bool {
        self != Mode::All
    }
}

fn parse_query(query: &str) -> (Mode, String) {
    let trimmed = query.trim_start();
    let mut chars = trimmed.chars();
    let mode = match chars.next() {
        Some('>') => Mode::Actions,
        Some('@') => Mode::Sessions,
        Some('#') => Mode::Files,
        Some('?') => Mode::Messages,
        Some(':') => Mode::Branches,
        Some('/') => Mode::Settings,
        _ => return (Mode::All, trimmed.trim().to_lowercase()),
    };
    (mode, chars.as_str().trim().to_lowercase())
}

/// Scope selector for message search.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum MessageScopeMode {
    #[default]
    TitlesAndMessages,
    TitlesOnly,
    MyMessages,
    AgentReplies,
    Reasoning,
}

impl MessageScopeMode {
    const ALL: [MessageScopeMode; 5] = [
        MessageScopeMode::TitlesAndMessages,
        MessageScopeMode::TitlesOnly,
        MessageScopeMode::MyMessages,
        MessageScopeMode::AgentReplies,
        MessageScopeMode::Reasoning,
    ];

    fn label(self) -> &'static str {
        match self {
            MessageScopeMode::TitlesAndMessages => "Titles + messages",
            MessageScopeMode::TitlesOnly => "Titles only",
            MessageScopeMode::MyMessages => "My messages",
            MessageScopeMode::AgentReplies => "Agent replies",
            MessageScopeMode::Reasoning => "Reasoning",
        }
    }

    fn short_label(self) -> &'static str {
        match self {
            MessageScopeMode::TitlesAndMessages => "Titles + messages",
            MessageScopeMode::TitlesOnly => "Titles only",
            MessageScopeMode::MyMessages => "My messages",
            MessageScopeMode::AgentReplies => "Agent replies",
            MessageScopeMode::Reasoning => "Reasoning",
        }
    }

    fn store_scope(self) -> Option<SearchScope> {
        match self {
            MessageScopeMode::TitlesAndMessages => Some(SearchScope::All),
            MessageScopeMode::TitlesOnly => None,
            MessageScopeMode::MyMessages => Some(SearchScope::MyMessages),
            MessageScopeMode::AgentReplies => Some(SearchScope::AgentReplies),
            MessageScopeMode::Reasoning => Some(SearchScope::Reasoning),
        }
    }

    fn includes_titles(self) -> bool {
        matches!(
            self,
            MessageScopeMode::TitlesAndMessages | MessageScopeMode::TitlesOnly
        )
    }

    fn includes_messages(self) -> bool {
        self.store_scope().is_some()
    }

    fn next(self, delta: i32) -> Self {
        let index = Self::ALL
            .iter()
            .position(|scope| *scope == self)
            .unwrap_or(0);
        let len = Self::ALL.len() as i32;
        Self::ALL[((index as i32 + delta).rem_euclid(len)) as usize]
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum FilesMode {
    #[default]
    Names,
    Contents,
}

/// What the secondary control row under the palette input shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Controls {
    Messages {
        scope: MessageScopeMode,
    },
    Files {
        mode: FilesMode,
        hidden: bool,
        ignored: bool,
        local: bool,
    },
}

enum DriveState {
    Idle,
    Waiting,
    Streaming,
    Ready,
}

struct PaletteModel {
    groups: Vec<Group>,
    controls: Option<Controls>,
    empty_text: Option<String>,
}

fn message_scope_mode(ctx: &egui::Context) -> MessageScopeMode {
    ctx.data(|data| data.get_temp::<MessageScopeMode>(Id::unique("palette/message-scope")))
        .unwrap_or_default()
}

fn set_message_scope_mode(ctx: &egui::Context, scope: MessageScopeMode) {
    ctx.data_mut(|data| {
        data.insert_temp(Id::unique("palette/message-scope"), scope);
    });
}

fn files_mode(ctx: &egui::Context) -> FilesMode {
    ctx.data(|data| data.get_temp::<FilesMode>(Id::unique("palette/files-mode")))
        .unwrap_or_default()
}

fn set_files_mode(ctx: &egui::Context, mode: FilesMode) {
    ctx.data_mut(|data| {
        data.insert_temp(Id::unique("palette/files-mode"), mode);
    });
}

fn files_toggle(ctx: &egui::Context, key: &str) -> bool {
    ctx.data(|data| data.get_temp::<bool>(Id::unique(("palette/files-toggle", key))))
        .unwrap_or(false)
}

fn set_files_toggle(ctx: &egui::Context, key: &str, value: bool) {
    ctx.data_mut(|data| {
        data.insert_temp(Id::unique(("palette/files-toggle", key)), value);
    });
}

#[derive(Clone)]
struct State {
    open: bool,
    opened_at: f64,
    closed_at: Option<f64>,
    focus_taken: bool,
    prev_focus: Option<Id>,
    query: String,
}

impl Default for State {
    fn default() -> Self {
        Self {
            open: false,
            opened_at: 0.0,
            closed_at: None,
            focus_taken: false,
            prev_focus: None,
            query: String::new(),
        }
    }
}

pub fn reset(ctx: &egui::Context) {
    if ctx
        .data(|data| data.get_temp::<State>(state_id()))
        .is_some()
    {
        ctx.data_mut(|data| data.remove_temp::<State>(state_id()));
    }
    if ctx
        .data(|data| data.get_temp::<FileSearchDebounce>(file_search_id()))
        .is_some()
    {
        ctx.data_mut(|data| data.remove_temp::<FileSearchDebounce>(file_search_id()));
    }
}

fn ensure_open(ctx: &egui::Context, now: f64) -> (State, bool) {
    let state = ctx
        .data(|data| data.get_temp::<State>(state_id()))
        .unwrap_or_default();
    if state.open {
        (state, false)
    } else {
        (
            State {
                open: true,
                opened_at: now,
                closed_at: None,
                focus_taken: false,
                prev_focus: ctx.memory(|memory| memory.focused()),
                query: String::new(),
            },
            true,
        )
    }
}

pub fn show(ctx: &egui::Context, app: &mut RustChamber) {
    let now = ctx.input(|input| input.time);
    let (mut state, fresh) = ensure_open(ctx, now);
    if fresh {
        app.ui.palette_index = 0;
    }

    let closing = state.closed_at.is_some();
    let duration = motion::duration_for(ctx, MOTION_SECONDS);
    let t = presence(now, state.opened_at, state.closed_at, duration);
    if t < 1.0 {
        ctx.request_repaint_after(Duration::from_millis(16));
    }

    let mut reset_scroll = false;
    if state.query != app.ui.palette_query {
        state.query = app.ui.palette_query.clone();
        app.ui.palette_index = 0;
        reset_scroll = true;
    }

    let p = app.palette.clone();
    let screen = ctx.content_rect();
    let width = (screen.width() - PANEL_EDGE_GAP * 2.0)
        .clamp(PANEL_MIN_WIDTH.min(screen.width()), PANEL_MAX_WIDTH)
        .min(screen.width());
    let top = top_offset(screen.height());

    let query = app.ui.palette_query.clone();
    if !closing {
        let (mode, needle) = parse_query(&query);
        let messages_active = mode == Mode::Messages
            || (mode == Mode::All && needle.chars().count() >= MESSAGE_SEARCH_MIN_CHARS);
        if messages_active {
            let right = ctx.input_mut(|input| input.consume_key(Modifiers::ALT, Key::ArrowRight));
            let left = ctx.input_mut(|input| input.consume_key(Modifiers::ALT, Key::ArrowLeft));
            if right || left {
                let current = message_scope_mode(ctx);
                set_message_scope_mode(ctx, current.next(if right { 1 } else { -1 }));
                app.ui.palette_index = 0;
            }
        }
    }
    let model = palette_model(app, ctx, now, &query);
    let groups = &model.groups;
    let total: usize = groups.iter().map(|group| group.items.len()).sum();
    let list_content: f32 = groups
        .iter()
        .map(|group| GROUP_HEADING_HEIGHT + group.items.len() as f32 * ITEM_HEIGHT)
        .sum::<f32>()
        + GROUP_PAD_Y * 2.0
        + 8.0;
    let list_height = list_content.clamp(
        ITEM_HEIGHT * 3.0,
        (screen.height() * LIST_HEIGHT_RATIO).min(LIST_MAX_HEIGHT),
    );
    let controls_height = if model.controls.is_some() {
        CONTROL_ROW_HEIGHT
    } else {
        0.0
    };
    let height = INPUT_HEIGHT + controls_height + list_height + FOOTER_HEIGHT;

    if total == 0 {
        app.ui.palette_index = 0;
    } else if app.ui.palette_index >= total {
        app.ui.palette_index = total - 1;
    }

    let mut moved = false;
    let mut run: Option<PaletteCommand> = None;
    let mut close_requested = false;

    if !closing {
        let down = ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::ArrowDown));
        let up = ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::ArrowUp));
        let home = ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::Home));
        let end = ctx.input_mut(|input| input.consume_key(Modifiers::NONE, Key::End));
        let next = ctx.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::N))
            || ctx.input_mut(|input| input.consume_key(Modifiers::CTRL, Key::N));
        let previous = ctx.input_mut(|input| input.consume_key(Modifiers::COMMAND, Key::P))
            || ctx.input_mut(|input| input.consume_key(Modifiers::CTRL, Key::P));
        let enter = ctx.input(|input| input.key_pressed(Key::Enter));
        if down || next {
            app.ui.palette_index = wrap(app.ui.palette_index, 1, total);
            moved = true;
        }
        if up || previous {
            app.ui.palette_index = wrap(app.ui.palette_index, -1, total);
            moved = true;
        }
        if home && total > 0 {
            app.ui.palette_index = 0;
            moved = true;
        }
        if end && total > 0 {
            app.ui.palette_index = total - 1;
            moved = true;
        }
        if enter && let Some(entry) = entry_at(groups, app.ui.palette_index) {
            run = Some(entry.command.clone());
        }
    }

    let shadow = egui::epaint::Shadow {
        offset: [0, 18],
        blur: 48,
        spread: 0,
        color: p.shadow,
    };
    let backdrop = p.scrim();
    if backdrop.a() > 0 {
        egui::Area::new(Id::unique("palette/backdrop"))
            .order(egui::Order::Middle)
            .fixed_pos(screen.min)
            .interactable(false)
            .show(ctx, |ui| {
                ui.painter().rect_filled(screen, 0.0, backdrop);
            });
    }
    let reveal = moved || reset_scroll || state.opened_at == now;

    let modal = egui::Modal::new(Id::unique("palette"))
        .area(
            egui::Modal::default_area(Id::unique("palette"))
                .anchor(Align2::CENTER_TOP, Vec2::new(0.0, top)),
        )
        .frame(egui::Frame::NONE)
        .backdrop_color(Color32::TRANSPARENT)
        .show(ctx, |ui| {
            ui.set_opacity(if closing { t } else { 1.0 });
            let (card, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
            paint_card(ui, card, &p, &shadow);

            let mut body = ui.new_child(
                UiBuilder::new()
                    .max_rect(card)
                    .layout(Layout::top_down(Align::Min)),
            );
            body.spacing_mut().item_spacing = Vec2::ZERO;
            body.set_width(width);

            let field_id = Id::unique("palette/query");
            let (header, header_response) =
                body.allocate_exact_size(Vec2::new(width, INPUT_HEIGHT), Sense::click());
            body.painter().text(
                Pos2::new(header.left() + 16.0, header.center().y),
                Align2::LEFT_CENTER,
                "›",
                theme::font(16.0),
                p.primary,
            );
            if !state.focus_taken {
                ctx.memory_mut(|memory| memory.request_focus(field_id));
                state.focus_taken = true;
            }
            let reserved = close_chip(&body, &p, header);
            let text_rect = Rect::from_min_max(
                Pos2::new(header.left() + 32.0, header.top() + 4.0),
                Pos2::new(header.right() - reserved, header.bottom() - 4.0),
            );
            let mut field = body.new_child(
                UiBuilder::new()
                    .max_rect(text_rect)
                    .layout(Layout::left_to_right(Align::Center)),
            );
            let edit = egui::TextEdit::singleline(&mut app.ui.palette_query)
                .id(field_id)
                .frame(egui::Frame::NONE)
                .margin(Margin::ZERO)
                .hint_text(
                    RichText::new(HINT)
                        .font(theme::font(13.0))
                        .color(p.fg_muted),
                )
                .text_color(p.fg)
                .font(theme::font(14.0))
                .desired_width(f32::INFINITY);
            let edit_response = field.add(edit);
            if header_response.clicked() {
                edit_response.request_focus();
            }
            ctx.memory_mut(|memory| {
                memory.set_focus_lock_filter(
                    field_id,
                    EventFilter {
                        tab: false,
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        escape: false,
                    },
                )
            });
            painter_hline(
                &body,
                header.bottom(),
                header.left(),
                header.right(),
                p.border,
            );
            if let Some(controls) = model.controls {
                controls_row(&mut body, ctx, &p, width, controls);
            }

            let list_width = body.available_width();
            ScrollArea::vertical()
                .id_salt("palette/list")
                .max_height(list_height)
                .min_scrolled_height(list_height)
                .auto_shrink([false, false])
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded)
                .show(&mut body, |ui| {
                    ui.set_width(list_width);
                    ui.spacing_mut().item_spacing = Vec2::ZERO;
                    if groups.is_empty() {
                        empty_state(
                            ui,
                            &p,
                            model.empty_text.as_deref().unwrap_or("No results found."),
                        );
                    } else {
                        ui.add_space(GROUP_PAD_Y);
                        let mut index = 0;
                        for group in groups {
                            group_heading(ui, &p, group.title);
                            for entry in &group.items {
                                let selected = index == app.ui.palette_index;
                                let response = entry_row(ui, &p, entry, selected);
                                if selected && reveal {
                                    ui.scroll_to_rect_animation(
                                        response.rect,
                                        None,
                                        egui::style::ScrollAnimation::none(),
                                    );
                                }
                                if !closing
                                    && response.hovered()
                                    && ctx.input(|input| input.pointer.delta() != Vec2::ZERO)
                                    && !selected
                                {
                                    app.ui.palette_index = index;
                                }
                                if !closing && response.clicked() {
                                    run = Some(entry.command.clone());
                                }
                                index += 1;
                            }
                        }
                        ui.add_space(GROUP_PAD_Y);
                    }
                });

            let cursor = body.cursor();
            painter_hline(&body, cursor.top(), cursor.left(), cursor.right(), p.border);
            body.add_space(theme::HAIRLINE);
            body.allocate_ui_with_layout(
                Vec2::new(width, FOOTER_HEIGHT),
                Layout::left_to_right(Align::Center),
                |ui| {
                    ui.add_space(12.0);
                    footer_hint(ui, &p, "↑↓", "to navigate");
                    ui.add_space(16.0);
                    footer_hint(ui, &p, "↵", "to open");
                    ui.add_space(16.0);
                    footer_hint(ui, &p, "esc", "to close");
                },
            );
        });

    let layer = modal.response.layer_id;
    let scale = SCALE_FROM + (1.0 - SCALE_FROM) * t;
    if t < 0.999 && !motion::reduced_motion(ctx) {
        let center = modal.response.rect.center().to_vec2();
        ctx.set_transform_layer(
            layer,
            egui::emath::TSTransform::new(center * (1.0 - scale), scale),
        );
    } else {
        ctx.set_transform_layer(layer, egui::emath::TSTransform::IDENTITY);
    }

    if !closing && modal.should_close() {
        close_requested = true;
    }
    if let Some(command) = run {
        execute(app, command, ctx);
        close_requested = true;
    }
    if close_requested && !closing {
        state.closed_at = Some(now);
        ctx.request_repaint();
    }
    if closing && t <= 0.0001 {
        if !app.ui.show_settings
            && let Some(previous) = state.prev_focus
        {
            ctx.memory_mut(|memory| memory.request_focus(previous));
        }
        app.ui.palette_open = false;
    }
    if app.ui.palette_open {
        ctx.data_mut(|data| data.insert_temp(state_id(), state));
    } else {
        reset(ctx);
    }
}

fn state_id() -> Id {
    Id::unique("palette/state")
}

fn top_offset(screen_height: f32) -> f32 {
    (screen_height * TOP_RATIO_MIN).clamp(PANEL_EDGE_GAP, TOP_OFFSET)
}

fn paint_card(ui: &Ui, rect: Rect, p: &Palette, shadow: &egui::epaint::Shadow) {
    let corner = CornerRadius::same(theme::radius::XL);
    ui.painter()
        .add(egui::Shape::Rect(shadow.as_shape(rect, corner)));
    ui.painter().rect_filled(rect, corner, p.card);
    ui.painter().rect_stroke(
        rect,
        corner,
        Stroke::new(theme::BORDER, p.border_hover),
        StrokeKind::Inside,
    );
}

fn presence(now: f64, opened_at: f64, closed_at: Option<f64>, duration: f32) -> f32 {
    let duration = (duration as f64).max(0.001);
    let (from, elapsed) = match closed_at {
        Some(closed) => (1.0, now - closed),
        None => (0.0, now - opened_at),
    };
    let progress = (elapsed / duration).clamp(0.0, 1.0) as f32;
    let eased = motion::Easing::EaseOut.apply(progress);
    (from + (1.0 - 2.0 * from) * eased).clamp(0.0, 1.0)
}

fn wrap(index: usize, delta: i32, total: usize) -> usize {
    if total == 0 {
        0
    } else {
        (index as i32 + delta).rem_euclid(total as i32) as usize
    }
}

fn entry_at(groups: &[Group], index: usize) -> Option<&Entry> {
    let mut remaining = index;
    for group in groups {
        if remaining < group.items.len() {
            return group.items.get(remaining);
        }
        remaining -= group.items.len();
    }
    None
}

fn painter_hline(ui: &Ui, y: f32, left: f32, right: f32, color: Color32) {
    ui.painter()
        .hline(left..=right, y, Stroke::new(theme::BORDER, color));
}

fn close_chip(ui: &Ui, p: &Palette, header: Rect) -> f32 {
    let galley = ui.painter().layout_no_wrap(
        CLOSE_CHIP.to_string(),
        theme::font_mono(KEYCAP_FONT),
        p.fg_muted,
    );
    let width = galley.size().x + 12.0;
    let rect = Rect::from_min_size(
        Pos2::new(
            header.right() - 12.0 - width,
            header.center().y - theme::TAG_HEIGHT * 0.5,
        ),
        Vec2::new(width, theme::TAG_HEIGHT),
    );
    ui.painter()
        .rect_filled(rect, CornerRadius::same(theme::radius::XS), p.tag_bg);
    ui.painter().galley(
        Pos2::new(rect.left() + 6.0, rect.center().y - galley.size().y * 0.5),
        galley,
        p.fg_muted,
    );
    width + 12.0
}

fn footer_hint(ui: &mut Ui, p: &Palette, keys: &str, label: &str) {
    let key = ui.painter().layout_no_wrap(
        keys.to_string(),
        theme::font(theme::TEXT_MICRO),
        Color32::PLACEHOLDER,
    );
    let text = ui.painter().layout_no_wrap(
        label.to_string(),
        theme::font(theme::TEXT_MICRO),
        Color32::PLACEHOLDER,
    );
    let width = key.size().x + 4.0 + text.size().x;
    let (rect, _) = ui.allocate_exact_size(
        Vec2::new(width, text.size().y.max(key.size().y)),
        Sense::hover(),
    );
    let y = rect.center().y - key.size().y / 2.0;
    ui.painter()
        .galley(Pos2::new(rect.left(), y), key, p.fg_muted);
    ui.painter().galley(
        Pos2::new(rect.left() + rect.width() - text.size().x, y),
        text,
        p.fg_muted,
    );
}

fn group_heading(ui: &mut Ui, p: &Palette, title: &str) {
    let (rect, _) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), GROUP_HEADING_HEIGHT),
        Sense::hover(),
    );
    ui.painter().text(
        Pos2::new(rect.left() + GROUP_PAD_X + ITEM_PAD_X, rect.top() + 8.0),
        Align2::LEFT_TOP,
        title,
        theme::font_medium(11.0),
        p.fg_muted,
    );
}

fn empty_state(ui: &mut Ui, p: &Palette, text: &str) {
    let (rect, _) = ui.allocate_exact_size(
        Vec2::new(ui.available_width(), EMPTY_HEIGHT),
        Sense::hover(),
    );
    let galley = ui.painter().layout(
        text.to_string(),
        theme::font(theme::TEXT_UI_LABEL),
        p.fg,
        (rect.width() - 24.0).max(60.0),
    );
    ui.painter().galley(
        Pos2::new(
            rect.center().x - galley.size().x * 0.5,
            rect.center().y - galley.size().y * 0.5,
        ),
        galley,
        p.fg,
    );
}

fn controls_row(ui: &mut Ui, ctx: &egui::Context, p: &Palette, width: f32, controls: Controls) {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, CONTROL_ROW_HEIGHT), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, p.bg_soft);
    let mut row = ui.new_child(
        UiBuilder::new()
            .max_rect(Rect::from_min_max(
                Pos2::new(rect.left() + 12.0, rect.top()),
                Pos2::new(rect.right() - 12.0, rect.bottom()),
            ))
            .layout(Layout::left_to_right(Align::Center)),
    );
    row.spacing_mut().item_spacing.x = 6.0;
    match controls {
        Controls::Messages { scope } => {
            row.label(
                RichText::new("Scope")
                    .font(theme::font(theme::TEXT_MICRO))
                    .color(p.fg_muted),
            );
            for option in MessageScopeMode::ALL {
                let response = crate::widgets::chip_ex(
                    &mut row,
                    option.short_label(),
                    None,
                    option == scope,
                    true,
                    p,
                )
                .on_hover_text(option.label());
                if response.clicked() && option != scope {
                    set_message_scope_mode(ctx, option);
                    ctx.request_repaint();
                }
            }
        }
        Controls::Files {
            mode,
            hidden,
            ignored,
            local,
        } => {
            row.label(
                RichText::new("Search")
                    .font(theme::font(theme::TEXT_MICRO))
                    .color(p.fg_muted),
            );
            for option in [FilesMode::Names, FilesMode::Contents] {
                let label = match option {
                    FilesMode::Names => "Names",
                    FilesMode::Contents => "Contents",
                };
                let response =
                    crate::widgets::chip_ex(&mut row, label, None, option == mode, true, p);
                if response.clicked() && option != mode {
                    set_files_mode(ctx, option);
                    ctx.request_repaint();
                }
            }
            if mode == FilesMode::Contents {
                let response = crate::widgets::chip_ex(&mut row, "Hidden", None, hidden, true, p)
                    .on_hover_text("Include dotfiles and dot-folders");
                if response.clicked() {
                    set_files_toggle(ctx, "hidden", !hidden);
                    ctx.request_repaint();
                }
                let response = crate::widgets::chip_ex(&mut row, "Ignored", None, ignored, true, p)
                    .on_hover_text("Include files matched by .gitignore");
                if response.clicked() {
                    set_files_toggle(ctx, "ignored", !ignored);
                    ctx.request_repaint();
                }
                if !local {
                    row.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new("Content search is local-only.")
                                .font(theme::font(theme::TEXT_MICRO))
                                .color(p.warning_text),
                        );
                    });
                }
            }
        }
    }
    painter_hline(ui, rect.bottom(), rect.left(), rect.right(), p.border_soft);
}

fn entry_row(ui: &mut Ui, p: &Palette, entry: &Entry, selected: bool) -> egui::Response {
    let (rect, response) =
        ui.allocate_exact_size(Vec2::new(ui.available_width(), ITEM_HEIGHT), Sense::click());
    crate::widgets::pointer(ui, &response);
    let row = Rect::from_min_max(
        Pos2::new(rect.left() + GROUP_PAD_X, rect.top()),
        Pos2::new(rect.right() - GROUP_PAD_X, rect.bottom()),
    );
    let pressed = response.is_pointer_button_down_on();
    let fill = if selected || pressed {
        p.active
    } else if response.hovered() {
        p.hover
    } else {
        Color32::TRANSPARENT
    };
    if fill.a() > 0 {
        ui.painter()
            .rect_filled(row, CornerRadius::same(ITEM_RADIUS), fill);
    }
    if selected {
        ui.painter().rect_filled(
            Rect::from_min_size(
                Pos2::new(row.left(), row.top() + 4.0),
                Vec2::new(2.0, row.height() - 8.0),
            ),
            CornerRadius::same(1),
            p.primary,
        );
    }
    let left = row.left() + ITEM_PAD_X + 2.0;
    let right = row.right() - ITEM_PAD_X;
    icons::paint(
        ui,
        entry.icon,
        Rect::from_center_size(Pos2::new(left + 8.0, row.center().y), Vec2::splat(16.0)),
        if selected { p.fg } else { p.fg_faint },
    );
    let text_left = left + 24.0;
    let shortcut = entry.shortcut.as_ref().map(|text| {
        ui.painter().layout_no_wrap(
            text.clone(),
            theme::font_mono(KEYCAP_FONT),
            Color32::PLACEHOLDER,
        )
    });
    let shortcut_left = shortcut
        .as_ref()
        .map(|galley| right - galley.size().x - 6.0)
        .unwrap_or(right);
    let label = ui.painter().layout_no_wrap(
        entry.label.clone(),
        theme::font(ROW_FONT),
        Color32::PLACEHOLDER,
    );
    let label_clip_right = (text_left + label.size().x)
        .min((shortcut_left - 8.0).max(text_left))
        .max(text_left);
    let label_painter = ui.painter().with_clip_rect(Rect::from_min_max(
        Pos2::new(text_left, row.top()),
        Pos2::new(label_clip_right, row.bottom()),
    ));
    let label_color = if selected { p.fg } else { p.fg_muted };
    label_painter.galley(
        Pos2::new(text_left, row.center().y - label.size().y / 2.0),
        label.clone(),
        label_color,
    );
    if !entry.detail.is_empty() {
        let galley = ui.painter().layout_no_wrap(
            entry.detail.clone(),
            theme::font(ROW_FONT),
            Color32::PLACEHOLDER,
        );
        let detail_right = shortcut_left - 8.0;
        let detail_left = detail_right - galley.size().x;
        let clip_left = (text_left + label.size().x + 8.0)
            .max(detail_left)
            .min(detail_right);
        let painter = ui.painter().with_clip_rect(Rect::from_min_max(
            Pos2::new(clip_left, row.top()),
            Pos2::new(detail_right, row.bottom()),
        ));
        painter.galley(
            Pos2::new(detail_left, row.center().y - galley.size().y / 2.0),
            galley,
            p.fg_faint,
        );
    }
    if let Some(galley) = shortcut {
        let cap = Rect::from_min_size(
            Pos2::new(
                shortcut_left - 6.0,
                row.center().y - theme::TAG_HEIGHT * 0.5,
            ),
            Vec2::new(galley.size().x + 12.0, theme::TAG_HEIGHT),
        );
        ui.painter()
            .rect_filled(cap, CornerRadius::same(theme::radius::XS), p.tag_bg);
        ui.painter().galley(
            Pos2::new(shortcut_left, row.center().y - galley.size().y / 2.0),
            galley,
            p.fg_muted,
        );
    }
    response
}

fn is_secondary(entry: &Entry) -> bool {
    matches!(
        entry.label.as_str(),
        "Home" | "Reconnect" | "Mark all as read"
    )
}

fn match_score(text: &str, needle: &str) -> Option<u32> {
    if needle.is_empty() {
        return Some(0);
    }
    let lower = text.to_lowercase();
    if lower.starts_with(needle) {
        return Some(3);
    }
    let words: Vec<&str> = lower
        .split(|character: char| !character.is_alphanumeric())
        .filter(|word| !word.is_empty())
        .collect();
    if needle
        .split_whitespace()
        .all(|token| words.iter().any(|word| word.starts_with(token)))
    {
        return Some(2);
    }
    needle
        .split_whitespace()
        .all(|token| lower.contains(token))
        .then_some(1)
}

fn active_keymap(app: &RustChamber) -> Keymap {
    let scope = Scope::from_surface(app.ui.surface);
    Keymap::from_settings(&app.settings.keybindings, &app.settings.key_surfaces).with_scope(scope)
}

/// Content search only works on absolute local folders and never over SSH.
fn content_search_local(app: &RustChamber) -> bool {
    if app
        .model
        .connections
        .active_connection()
        .is_some_and(|connection| connection.is_ssh())
    {
        return false;
    }
    Path::new(&app.workspace_directory()).is_absolute()
}

/// True when the palette query should search messages (explicit `?` mode or
/// three or more typed characters in the default mode).
fn message_search_active(mode: Mode, needle: &str) -> bool {
    mode == Mode::Messages
        || (mode == Mode::All && needle.chars().count() >= MESSAGE_SEARCH_MIN_CHARS)
}

fn palette_model(app: &RustChamber, ctx: &egui::Context, now: f64, query: &str) -> PaletteModel {
    let (mode, needle) = parse_query(query);
    let has_query = !needle.is_empty();
    let limit = if mode.is_prefixed() {
        PREFIX_LIMIT
    } else {
        RESULT_LIMIT
    };
    let keymap = active_keymap(app);
    let mut groups: Vec<Group> = Vec::new();
    let mut controls = None;
    let mut empty_text: Option<String> = None;

    let scope = message_scope_mode(ctx);
    let messages_active = message_search_active(mode, &needle);
    if messages_active {
        controls = Some(Controls::Messages { scope });
    }
    if mode == Mode::Files {
        controls = Some(Controls::Files {
            mode: files_mode(ctx),
            hidden: files_toggle(ctx, "hidden"),
            ignored: files_toggle(ctx, "ignored"),
            local: content_search_local(app),
        });
    }

    if mode.allows(Source::Commands) {
        let include_secondary = has_query || mode.is_prefixed();
        groups.push(command_entries(
            app,
            &keymap,
            &needle,
            has_query,
            limit,
            include_secondary,
        ));
    }
    if mode.allows(Source::Settings) && (has_query || mode.is_prefixed()) {
        groups.push(settings_group(&needle, has_query, limit));
    }
    // In default mode a message scope other than "Titles + messages"/"Titles
    // only" hides title matches so the list reflects the chosen scope.
    let titles_allowed = !(messages_active && mode == Mode::All && !scope.includes_titles());
    if mode.allows(Source::Sessions) && titles_allowed {
        let session_limit = if !has_query && !mode.is_prefixed() {
            SESSION_LIMIT
        } else {
            limit
        };
        groups.push(session_entries(app, &needle, has_query, session_limit));
    }
    if mode.allows(Source::Projects) && (has_query || mode.is_prefixed()) {
        groups.push(project_entries(app, &needle, has_query, limit));
    }
    if mode.allows(Source::Files) && (has_query || mode.is_prefixed()) {
        let use_contents = mode == Mode::Files && files_mode(ctx) == FilesMode::Contents;
        let (group, hint) = file_entries(
            app,
            ctx,
            now,
            &needle,
            has_query,
            limit,
            use_contents,
            files_toggle(ctx, "hidden"),
            files_toggle(ctx, "ignored"),
        );
        if let Some(hint) = hint {
            empty_text = Some(hint);
        }
        groups.push(group);
    }
    if mode.allows(Source::Messages) && messages_active {
        if !scope.includes_messages() {
            if has_query && !scope.includes_titles() {
                empty_text = Some("No matches".into());
            }
        } else if !has_query {
            empty_text = Some("Type to search messages".into());
        } else {
            match drive_message_search(app, ctx, &needle, now, scope, mode == Mode::Messages) {
                DriveState::Waiting => {
                    let status = &app.model.search_status;
                    empty_text = Some(if status.indexing && status.total > 0 {
                        format!("Indexing {}/{}", status.done, status.total)
                    } else {
                        "Searching…".into()
                    });
                }
                DriveState::Ready => {
                    let entries = message_entries_from_hits(
                        &app.model.message_search.hits,
                        MESSAGE_RESULT_LIMIT,
                    );
                    if entries.is_empty() {
                        empty_text = Some("No matches".into());
                    } else {
                        groups.push(Group {
                            title: "Messages",
                            score: 2,
                            items: entries,
                        });
                    }
                }
                _ => {}
            }
        }
    }
    if mode.allows(Source::Branches) && (has_query || mode.is_prefixed()) {
        groups.push(branch_entries(app, ctx, now, &needle, has_query, limit));
    }

    groups.retain(|group| !group.items.is_empty());
    if has_query {
        groups.sort_by_key(|group| std::cmp::Reverse(group.score));
    } else {
        groups.sort_by_key(|group| match group.title {
            "Sessions" => 0,
            "Commands" => 1,
            _ => 2,
        });
    }
    PaletteModel {
        groups,
        controls,
        empty_text,
    }
}

fn settings_group(needle: &str, has_query: bool, limit: usize) -> Group {
    let mut items = Vec::new();
    let mut score = 0;
    for (index, page) in settings::PAGES.iter().enumerate() {
        if has_query {
            if !settings::matches(page, needle) {
                continue;
            }
            let haystack = format!("{} {}", page.label, page.description);
            score = score.max(match_score(&haystack, needle).unwrap_or(1));
        }
        items.push(Entry {
            label: page.label.to_string(),
            detail: page.description.to_string(),
            icon: Icon::Settings,
            shortcut: None,
            command: PaletteCommand::SettingsPage(index),
        });
        if items.len() >= limit {
            break;
        }
    }
    Group {
        title: "Settings",
        score,
        items,
    }
}

fn message_role_prefix(hit: &SearchHit) -> (&'static str, Icon) {
    if hit.role == "user" {
        ("You", Icon::MessageSquare)
    } else if hit.matched_reasoning {
        ("Reasoning", Icon::Eye)
    } else if hit.role == "assistant" {
        ("Agent", Icon::Bot)
    } else {
        ("Message", Icon::MessageSquare)
    }
}

/// Turns message hits into palette rows: role prefix + session title (with an
/// archived tag) + snippet.
fn message_entries_from_hits(hits: &[SearchHit], limit: usize) -> Vec<Entry> {
    hits.iter()
        .take(limit)
        .map(|hit| {
            let (role, icon) = message_role_prefix(hit);
            let mut detail = if hit.session_title.trim().is_empty() {
                "Untitled session".to_string()
            } else {
                hit.session_title.clone()
            };
            if hit.archived {
                detail.push_str(" · Archived");
            }
            Entry {
                label: format!("{role} · {}", hit.snippet),
                detail,
                icon,
                shortcut: None,
                command: PaletteCommand::OpenMessage {
                    session_id: hit.session_id.clone(),
                    message_id: hit.message_id.clone(),
                },
            }
        })
        .collect()
}

#[derive(Clone, Debug, Default)]
struct SearchDebounce {
    query: String,
    key: String,
    changed_at: f64,
    sent: String,
    request_id: u64,
}

fn drive_message_search(
    app: &RustChamber,
    ctx: &egui::Context,
    needle: &str,
    now: f64,
    scope: MessageScopeMode,
    explicit: bool,
) -> DriveState {
    let id = Id::unique("palette/message-search");
    let Some(store_scope) = scope.store_scope() else {
        return DriveState::Idle;
    };
    let min_chars = if explicit {
        1
    } else {
        MESSAGE_SEARCH_MIN_CHARS
    };
    if needle.chars().count() < min_chars {
        return DriveState::Idle;
    }
    let mut state = ctx
        .data(|data| data.get_temp::<SearchDebounce>(id))
        .unwrap_or_default();
    let key = format!("{store_scope:?}");
    if state.query != needle || state.key != key {
        state.query = needle.to_string();
        state.key = key.clone();
        state.changed_at = now;
    }
    let wanted = format!("{key}|{needle}");
    let needs_send = state.sent != wanted;
    if needs_send {
        if now - state.changed_at >= MESSAGE_SEARCH_DEBOUNCE_SECONDS {
            state.request_id = next_request_id();
            app.backend.send(Action::SearchMessages {
                query: needle.to_string(),
                scope: store_scope,
                request_id: state.request_id,
            });
            state.sent = wanted;
            ctx.data_mut(|data| data.insert_temp(id, state.clone()));
            return DriveState::Waiting;
        }
        let wait = (MESSAGE_SEARCH_DEBOUNCE_SECONDS - (now - state.changed_at)).max(0.016);
        ctx.data_mut(|data| data.insert_temp(id, state));
        ctx.request_repaint_after(Duration::from_secs_f64(wait));
        return DriveState::Waiting;
    }
    let current = &app.model.message_search;
    let ready = current.loaded && current.request_id == state.request_id && current.query == needle;
    ctx.data_mut(|data| data.insert_temp(id, state));
    if ready {
        DriveState::Ready
    } else {
        DriveState::Waiting
    }
}

fn drive_content_search(
    app: &RustChamber,
    ctx: &egui::Context,
    needle: &str,
    now: f64,
    hidden: bool,
    ignored: bool,
) -> DriveState {
    if needle.chars().count() < CONTENT_SEARCH_MIN_CHARS {
        return DriveState::Idle;
    }
    let root = app.workspace_directory();
    let id = Id::unique("palette/content-search");
    let mut state = ctx
        .data(|data| data.get_temp::<SearchDebounce>(id))
        .unwrap_or_default();
    let key = format!("{root}|{hidden}|{ignored}");
    if state.query != needle || state.key != key {
        state.query = needle.to_string();
        state.key = key.clone();
        state.changed_at = now;
    }
    let wanted = format!("{key}|{needle}");
    let needs_send = state.sent != wanted;
    if needs_send {
        if now - state.changed_at >= CONTENT_SEARCH_DEBOUNCE_SECONDS {
            state.request_id = next_request_id();
            app.backend.send(Action::SearchFileContents {
                root,
                query: needle.to_string(),
                include_hidden: hidden,
                include_ignored: ignored,
                request_id: state.request_id,
            });
            state.sent = wanted;
            ctx.data_mut(|data| data.insert_temp(id, state));
            return DriveState::Waiting;
        }
        let wait = (CONTENT_SEARCH_DEBOUNCE_SECONDS - (now - state.changed_at)).max(0.016);
        ctx.data_mut(|data| data.insert_temp(id, state));
        ctx.request_repaint_after(Duration::from_secs_f64(wait));
        return DriveState::Waiting;
    }
    let current = &app.model.files.content_search;
    let matching = current.request_id == state.request_id && current.query == needle;
    ctx.data_mut(|data| data.insert_temp(id, state));
    if !matching {
        DriveState::Waiting
    } else if current.done {
        DriveState::Ready
    } else if !current.hits.is_empty() {
        DriveState::Streaming
    } else {
        DriveState::Waiting
    }
}

/// Builds palette rows for content-search hits: `relative/path:line` with the
/// matching line as detail.
fn content_entries_from_hits(hits: &[ContentHit], root: &str, limit: usize) -> Vec<Entry> {
    hits.iter()
        .take(limit)
        .map(|hit| Entry {
            label: format!("{}:{}", display_file_path(root, &hit.path), hit.line),
            detail: hit.preview.clone(),
            icon: Icon::Search,
            shortcut: None,
            command: PaletteCommand::OpenFileAt {
                path: hit.path.clone(),
                line: hit.line,
            },
        })
        .collect()
}

fn is_palette_navigation(command: keybindings::Command) -> bool {
    matches!(
        command,
        keybindings::Command::Palette
            | keybindings::Command::QuickOpen
            | keybindings::Command::QuickFiles
            | keybindings::Command::QuickBranches
            | keybindings::Command::QuickActions
    )
}

fn key_command_icon(command: keybindings::Command) -> Icon {
    use keybindings::Command;
    match command {
        Command::NewSession => Icon::Plus,
        Command::Settings => Icon::Settings,
        Command::ToggleSidebar => Icon::Sidebar,
        Command::Terminal | Command::SurfaceTerminal => Icon::Terminal,
        Command::Search => Icon::Search,
        Command::ModelMenu => Icon::Spark,
        Command::PreviousSession | Command::NextSession => Icon::Clock,
        Command::QuickFiles | Command::SurfaceFiles => Icon::File,
        Command::QuickBranches | Command::SurfaceGit => Icon::Branch,
        Command::SurfaceSession => Icon::Layers,
        Command::SurfaceChanges => Icon::Diff,
        Command::PermissionApprove => Icon::Check,
        Command::PermissionDeny => Icon::Close,
        Command::PendingNext | Command::PendingPrevious => Icon::Shield,
        Command::CycleModelForward | Command::CycleModelBackward => Icon::Spark,
        Command::Timeline => Icon::Clock,
        Command::Overview => Icon::Layers,
        Command::ReplayTour => Icon::Spark,
        Command::QuickChat => Icon::MessageSquare,
        Command::Dictation => Icon::Mic,
        Command::StopSpeaking => Icon::Volume,
        Command::Palette | Command::QuickOpen | Command::QuickActions => Icon::Command,
    }
}

fn key_command_detail(command: keybindings::Command) -> &'static str {
    use keybindings::Command;
    match command {
        Command::NewSession => "start a fresh agent session",
        Command::Palette => "open the unified command palette",
        Command::Settings => "appearance, workspace, server",
        Command::ToggleSidebar => "show or hide the session list",
        Command::Terminal => "toggle the terminal panel",
        Command::Search => "filter sessions in the sidebar",
        Command::ModelMenu => "choose the active model",
        Command::PreviousSession => "switch to the previous session",
        Command::NextSession => "switch to the next session",
        Command::QuickOpen => "jump to sessions, files, branches and actions",
        Command::QuickFiles => "open a workspace file",
        Command::QuickBranches => "switch local git branches",
        Command::QuickActions => "run an action",
        Command::SurfaceSession => "switch to the session surface",
        Command::SurfaceFiles => "show the files panel",
        Command::SurfaceGit => "show the git panel",
        Command::SurfaceTerminal => "show the terminal panel",
        Command::SurfaceChanges => "show the changes panel",
        Command::PermissionApprove => "allow the pending permission once",
        Command::PermissionDeny => "reject the pending permission",
        Command::PendingNext => "move to the next pending request across sessions",
        Command::PendingPrevious => "move to the previous pending request",
        Command::CycleModelForward => "switch to the next favourite model",
        Command::CycleModelBackward => "switch to the previous favourite model",
        Command::Timeline => "jump to a message in this conversation",
        Command::Overview => "sessions that need you, are running, or look done",
        Command::ReplayTour => "walk through the tour again",
        Command::QuickChat => "open the compact always-on-top chat window",
        Command::Dictation => "start or stop dictation in the message composer",
        Command::StopSpeaking => "stop reading the current answer aloud",
    }
}

fn key_command_catalog(keymap: &Keymap) -> Vec<Entry> {
    keybindings::Command::ALL
        .into_iter()
        .filter(|command| !is_palette_navigation(*command))
        .map(|command| Entry {
            label: command.label().to_string(),
            detail: key_command_detail(command).to_string(),
            icon: key_command_icon(command),
            shortcut: keymap.shortcut_label(command),
            command: PaletteCommand::Key(command),
        })
        .collect()
}

fn rank_entries(
    entries: Vec<Entry>,
    needle: &str,
    has_query: bool,
    limit: usize,
) -> (u32, Vec<Entry>) {
    let mut score = 0;
    let items = entries
        .into_iter()
        .filter(|entry| {
            if !has_query {
                return true;
            }
            let haystack = format!(
                "{} {} {}",
                entry.label,
                entry.detail,
                entry.shortcut.as_deref().unwrap_or_default()
            );
            match match_score(&haystack, needle) {
                Some(value) => {
                    score = score.max(value);
                    true
                }
                None => false,
            }
        })
        .take(limit)
        .collect();
    (score, items)
}

fn action_entries(
    keymap: &Keymap,
    needle: &str,
    has_query: bool,
    limit: usize,
    reconnect_detail: &str,
    include_secondary: bool,
) -> (u32, Vec<Entry>) {
    let mut entries = key_command_catalog(keymap);
    entries.push(Entry {
        label: "Toggle theme".into(),
        detail: "dark and light".into(),
        icon: Icon::Sun,
        shortcut: None,
        command: PaletteCommand::ToggleTheme,
    });
    entries.push(Entry {
        label: "Open folder…".into(),
        detail: "switch workspace".into(),
        icon: Icon::Folder,
        shortcut: None,
        command: PaletteCommand::OpenFolder,
    });
    entries.push(Entry {
        label: "Reconnect".into(),
        detail: reconnect_detail.to_string(),
        icon: Icon::Refresh,
        shortcut: None,
        command: PaletteCommand::Reconnect,
    });
    entries.push(Entry {
        label: "Mark all as read".into(),
        detail: "clear unread sessions".into(),
        icon: Icon::CheckCheck,
        shortcut: None,
        command: PaletteCommand::MarkAllRead,
    });
    if include_secondary {
        entries.push(Entry {
            label: "Home".into(),
            detail: "return to the overview".into(),
            icon: Icon::Layers,
            shortcut: None,
            command: PaletteCommand::Home,
        });
    } else {
        entries.retain(|entry| !is_secondary(entry));
    }
    entries.push(Entry {
        label: "New worktree…".into(),
        detail: "create a Git worktree in a local repository".into(),
        icon: Icon::Branch,
        shortcut: None,
        command: PaletteCommand::NewWorktree,
    });
    entries.push(Entry {
        label: "Move session to worktree…".into(),
        detail: "move the open idle session into a new worktree".into(),
        icon: Icon::Branch,
        shortcut: None,
        command: PaletteCommand::MoveSessionToWorktree,
    });
    entries.push(Entry {
        label: "Run on several models…".into(),
        detail: "start a parallel run group on several models".into(),
        icon: Icon::Layers,
        shortcut: None,
        command: PaletteCommand::RunOnSeveralModels,
    });
    entries.push(Entry {
        label: "Open run overview".into(),
        detail: "parallel runs: keep one, archive, fuse final answers".into(),
        icon: Icon::Layers,
        shortcut: None,
        command: PaletteCommand::OpenRunOverview,
    });
    entries.push(Entry {
        label: "Scheduled tasks…".into(),
        detail: "tasks that run while RustChamber is open".into(),
        icon: Icon::CalendarClock,
        shortcut: None,
        command: PaletteCommand::OpenScheduledTasks,
    });
    entries.push(Entry {
        label: "New scheduled task…".into(),
        detail: "send a saved prompt on a schedule to a new or existing session".into(),
        icon: Icon::CalendarClock,
        shortcut: None,
        command: PaletteCommand::NewScheduledTask,
    });
    entries.push(Entry {
        label: "Set session goal…".into(),
        detail: "arm a goal with a token budget and evaluator for this session".into(),
        icon: Icon::Spark,
        shortcut: None,
        command: PaletteCommand::SetSessionGoal,
    });
    entries.push(Entry {
        label: "Open Quick Chat".into(),
        detail: "compact always-on-top window for the active session".into(),
        icon: Icon::MessageSquare,
        shortcut: None,
        command: PaletteCommand::OpenQuickChat,
    });
    entries.push(Entry {
        label: "Toggle drop-down window".into(),
        detail: "drop the main window from the top of the display (Quake style)".into(),
        icon: Icon::ArrowDown,
        shortcut: None,
        command: PaletteCommand::ToggleDropDown,
    });
    entries.push(Entry {
        label: "Transcribe audio file…".into(),
        detail: "speech to text into the composer draft".into(),
        icon: Icon::Mic,
        shortcut: None,
        command: PaletteCommand::TranscribeAudioFile,
    });
    entries.push(Entry {
        label: "Read last answer aloud".into(),
        detail: "speak the newest assistant answer in the active session".into(),
        icon: Icon::Volume,
        shortcut: None,
        command: PaletteCommand::ReadLastAnswer,
    });
    entries.push(Entry {
        label: "Stop reading aloud".into(),
        detail: "stop the current read-aloud voice".into(),
        icon: Icon::Volume,
        shortcut: None,
        command: PaletteCommand::StopSpeaking,
    });
    rank_entries(entries, needle, has_query, limit)
}

fn command_entries(
    app: &RustChamber,
    keymap: &Keymap,
    needle: &str,
    has_query: bool,
    limit: usize,
    include_secondary: bool,
) -> Group {
    let reconnect_detail = match app.model.connection {
        Connection::Failed(_) => "retry the OpenCode connection",
        _ => "restart the connection",
    };
    let (score, items) = action_entries(
        keymap,
        needle,
        has_query,
        limit,
        reconnect_detail,
        include_secondary,
    );
    Group {
        title: "Commands",
        score,
        items,
    }
}

fn session_entries(app: &RustChamber, needle: &str, has_query: bool, limit: usize) -> Group {
    let mut score = 0;
    let items = app
        .model
        .sorted_sessions()
        .into_iter()
        .filter(|session| {
            if !has_query {
                return true;
            }
            match match_score(session.title(), needle) {
                Some(value) => {
                    score = score.max(value);
                    true
                }
                None => false,
            }
        })
        .take(limit)
        .map(|session| Entry {
            label: session.title().to_string(),
            detail: relative_time(session.time.updated),
            icon: Icon::Clock,
            shortcut: None,
            command: PaletteCommand::OpenSession(session.id.clone()),
        })
        .collect();
    Group {
        title: "Sessions",
        score,
        items,
    }
}

fn project_entries(app: &RustChamber, needle: &str, has_query: bool, limit: usize) -> Group {
    let mut score = 0;
    let server = app.model.connection_label(&app.model.active_server_key());
    let items = app
        .model
        .projects
        .iter()
        .filter(|project| {
            if !has_query {
                return true;
            }
            let haystack = format!("{} {}", project.canonical, project.display_name());
            match match_score(&haystack, needle) {
                Some(value) => {
                    score = score.max(value);
                    true
                }
                None => false,
            }
        })
        .take(limit)
        .map(|project| Entry {
            label: project.display_name(),
            detail: match &server {
                Some(server) => format!("{server} · {}", project.canonical),
                None => project.canonical.clone(),
            },
            icon: Icon::Folder,
            shortcut: None,
            command: PaletteCommand::OpenProject(project.canonical.clone()),
        })
        .collect();
    Group {
        title: "Projects",
        score,
        items,
    }
}

fn is_directory(entry: &FileEntry) -> bool {
    entry.kind == "directory" || entry.kind == "dir"
}

fn display_file_path(root: &str, path: &str) -> String {
    if !root.is_empty()
        && let Some(rest) = path.strip_prefix(root)
    {
        let trimmed = rest.trim_start_matches(['/', '\\']);
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    path.to_string()
}

#[derive(Clone, Debug, Default)]
struct FileSearchDebounce {
    query: String,
    changed_at: f64,
    sent: String,
}

fn file_search_id() -> Id {
    Id::unique("palette/file-search")
}

/// Send `Action::SearchFiles` once the query has settled. Returns true when the
/// backend results currently in `model.files.search` were requested for `needle`.
fn drive_file_search(app: &RustChamber, ctx: &egui::Context, needle: &str, now: f64) -> bool {
    let id = file_search_id();
    let mut state = ctx
        .data(|data| data.get_temp::<FileSearchDebounce>(id))
        .unwrap_or_default();
    if needle.chars().count() < FILE_SEARCH_MIN_CHARS {
        if !state.sent.is_empty() || !state.query.is_empty() {
            state.query.clear();
            state.sent.clear();
            ctx.data_mut(|data| data.insert_temp(id, state));
        }
        return false;
    }
    if state.query != needle {
        state.query = needle.to_string();
        state.changed_at = now;
    }
    let needs_send = state.sent != needle;
    let sent_for_query = !needs_send;
    if needs_send && now - state.changed_at >= FILE_SEARCH_DEBOUNCE_SECONDS {
        app.backend.send(Action::SearchFiles(needle.to_string()));
        state.sent = needle.to_string();
        ctx.data_mut(|data| data.insert_temp(id, state));
        return true;
    }
    let wait = (FILE_SEARCH_DEBOUNCE_SECONDS - (now - state.changed_at)).max(0.016);
    ctx.data_mut(|data| data.insert_temp(id, state));
    if needs_send {
        ctx.request_repaint_after(Duration::from_secs_f64(wait));
    }
    sent_for_query
}

#[allow(clippy::too_many_arguments)]
fn file_entries(
    app: &RustChamber,
    ctx: &egui::Context,
    now: f64,
    needle: &str,
    has_query: bool,
    limit: usize,
    contents: bool,
    hidden: bool,
    ignored: bool,
) -> (Group, Option<String>) {
    let root = app.workspace_directory();
    if contents {
        if !content_search_local(app) {
            return (
                Group {
                    title: "Contents",
                    score: 0,
                    items: Vec::new(),
                },
                Some(
                    "Content search is local-only. Switch to Names to search files in remote workspaces."
                        .into(),
                ),
            );
        }
        if needle.chars().count() < CONTENT_SEARCH_MIN_CHARS {
            return (
                Group {
                    title: "Contents",
                    score: 0,
                    items: Vec::new(),
                },
                Some("Type at least 2 characters to search file contents".into()),
            );
        }
        let state = drive_content_search(app, ctx, needle, now, hidden, ignored);
        let current = &app.model.files.content_search;
        let entries = content_entries_from_hits(&current.hits, &root, limit);
        let hint = match state {
            DriveState::Waiting => Some("Searching…".to_string()),
            DriveState::Ready if entries.is_empty() => Some(
                current
                    .error
                    .clone()
                    .unwrap_or_else(|| "No matches".to_string()),
            ),
            _ => None,
        };
        return (
            Group {
                title: "Contents",
                score: if entries.is_empty() { 0 } else { 3 },
                items: entries,
            },
            hint,
        );
    }
    let sent_for_query = drive_file_search(app, ctx, needle, now);
    let mut paths: Vec<String> = Vec::new();
    for entry in &app.model.files.search {
        if is_directory(entry) {
            continue;
        }
        if !sent_for_query && has_query && match_score(&entry.path, needle).is_none() {
            continue;
        }
        if !paths.contains(&entry.path) {
            paths.push(entry.path.clone());
        }
        if paths.len() >= limit {
            break;
        }
    }
    if paths.len() < limit {
        let mut tree: Vec<String> = Vec::new();
        for entries in app.model.files.tree.values() {
            for entry in entries {
                if !is_directory(entry) && !tree.contains(&entry.path) {
                    tree.push(entry.path.clone());
                }
            }
        }
        tree.sort();
        for path in tree {
            if paths.contains(&path) {
                continue;
            }
            if has_query && match_score(&path, needle).is_none() {
                continue;
            }
            paths.push(path);
            if paths.len() >= limit {
                break;
            }
        }
    }
    let mut score = 0;
    let items: Vec<Entry> = paths
        .into_iter()
        .map(|path| {
            if has_query && let Some(value) = match_score(&path, needle) {
                score = score.max(value.max(1));
            }
            let label = display_file_path(&root, &path);
            Entry {
                label,
                detail: "file".into(),
                icon: Icon::File,
                shortcut: None,
                command: PaletteCommand::OpenFile(path),
            }
        })
        .collect();
    (
        Group {
            title: "Files",
            score,
            items,
        },
        None,
    )
}

#[derive(Clone, Debug, Default)]
struct BranchCache {
    root: PathBuf,
    current: Option<String>,
    branches: Vec<String>,
    fetched_at: f64,
}

fn local_repo(app: &RustChamber) -> Option<PathBuf> {
    if app
        .model
        .connections
        .active_connection()
        .is_some_and(|connection| connection.is_ssh())
    {
        return None;
    }
    let workspace = app.workspace_directory();
    rchamber_git::discover(Path::new(&workspace))
}

fn cached_branches(ctx: &egui::Context, root: &Path, now: f64) -> BranchCache {
    let id = Id::unique("palette/branch-cache");
    if let Some(cache) = ctx.data(|data| data.get_temp::<BranchCache>(id))
        && cache.root == root
        && now - cache.fetched_at < BRANCH_CACHE_SECONDS
    {
        return cache;
    }
    let branches = rchamber_git::branches(root).unwrap_or_default();
    let current = rchamber_git::status(root)
        .ok()
        .and_then(|status| status.branch);
    let cache = BranchCache {
        root: root.to_path_buf(),
        current,
        branches,
        fetched_at: now,
    };
    ctx.data_mut(|data| data.insert_temp(id, cache.clone()));
    cache
}

fn branch_entries(
    app: &RustChamber,
    ctx: &egui::Context,
    now: f64,
    needle: &str,
    has_query: bool,
    limit: usize,
) -> Group {
    let Some(root) = local_repo(app) else {
        return Group {
            title: "Branches",
            score: 0,
            items: Vec::new(),
        };
    };
    let cache = cached_branches(ctx, &root, now);
    let mut score = 0;
    let items = cache
        .branches
        .iter()
        .filter(|branch| {
            if !has_query {
                return true;
            }
            match match_score(branch, needle) {
                Some(value) => {
                    score = score.max(value);
                    true
                }
                None => false,
            }
        })
        .take(limit)
        .map(|branch| {
            let current = cache.current.as_deref() == Some(branch.as_str());
            Entry {
                label: branch.clone(),
                detail: if current {
                    "current branch".into()
                } else {
                    "checkout branch".into()
                },
                icon: Icon::Branch,
                shortcut: None,
                command: PaletteCommand::CheckoutBranch {
                    root: root.clone(),
                    branch: branch.clone(),
                },
            }
        })
        .collect();
    Group {
        title: "Branches",
        score,
        items,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CheckoutBlock {
    Empty,
    InvalidName,
    UnknownBranch,
    AlreadyCurrent,
    Dirty,
}

impl CheckoutBlock {
    fn message(self) -> &'static str {
        match self {
            CheckoutBlock::Empty => "Branch name is empty.",
            CheckoutBlock::InvalidName => "That branch name is not valid.",
            CheckoutBlock::UnknownBranch => "That branch does not exist locally.",
            CheckoutBlock::AlreadyCurrent => "Already on that branch.",
            CheckoutBlock::Dirty => "Commit or stash your changes before switching branches.",
        }
    }
}

fn valid_branch_target(name: &str) -> bool {
    if name.starts_with('-')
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

/// Pure pre-flight validation before a local branch checkout.
fn validate_checkout(
    status: &rchamber_git::Status,
    known: &[String],
    target: &str,
) -> Result<(), CheckoutBlock> {
    let target = target.trim();
    if target.is_empty() {
        return Err(CheckoutBlock::Empty);
    }
    if !valid_branch_target(target) {
        return Err(CheckoutBlock::InvalidName);
    }
    if status.branch.as_deref() == Some(target) {
        return Err(CheckoutBlock::AlreadyCurrent);
    }
    if !known.is_empty() && !known.iter().any(|branch| branch == target) {
        return Err(CheckoutBlock::UnknownBranch);
    }
    if !status.is_clean() {
        return Err(CheckoutBlock::Dirty);
    }
    Ok(())
}

pub(crate) fn invalidate_branch_cache(ctx: &egui::Context) {
    ctx.data_mut(|data| data.remove_temp::<BranchCache>(Id::unique("palette/branch-cache")));
}

fn checkout_branch(app: &mut RustChamber, ctx: &egui::Context, root: &Path, branch: &str) {
    let status = match rchamber_git::status(root) {
        Ok(status) => status,
        Err(error) => {
            app.model.toast(ToastKind::Error, format!("Git: {error}"));
            ctx.request_repaint();
            return;
        }
    };
    let known = rchamber_git::branches(root).unwrap_or_default();
    match validate_checkout(&status, &known, branch) {
        Ok(()) => match crate::surfaces::git::request_switch(ctx, root, branch, None) {
            Ok(crate::surfaces::git::SwitchResult::Switched) => {
                invalidate_branch_cache(ctx);
                app.model
                    .toast(ToastKind::Success, format!("Checked out {branch}"));
            }
            Ok(crate::surfaces::git::SwitchResult::NeedsPrompt) => {}
            Err(error) => app.model.toast(ToastKind::Error, format!("Git: {error}")),
        },
        Err(CheckoutBlock::AlreadyCurrent) => app
            .model
            .toast(ToastKind::Info, format!("Already on branch {branch}")),
        Err(CheckoutBlock::Dirty) => {
            // The dirty-switch modal offers Commit and switch / Stash and
            // switch / Cancel instead of silently refusing.
            if let Err(error) = crate::surfaces::git::request_switch(ctx, root, branch, None) {
                app.model.toast(ToastKind::Error, format!("Git: {error}"));
            }
        }
        Err(block) => app.model.toast(ToastKind::Error, block.message()),
    }
    ctx.request_repaint();
}

fn open_file(app: &mut RustChamber, path: &str) {
    app.ui.context_open = true;
    app.ui.surface = Surface::Files;
    let files = &mut app.model.files;
    if !files.open_tabs.iter().any(|tab| tab == path) {
        files.open_tabs.push(path.to_string());
    }
    files.active_tab = Some(path.to_string());
    app.backend.send(Action::LoadFile(path.to_string()));
}

fn execute(app: &mut RustChamber, command: PaletteCommand, ctx: &egui::Context) {
    match command {
        PaletteCommand::Key(command) => app.run_command(ctx, command),
        PaletteCommand::SettingsPage(index) => {
            settings::open_page(ctx, index);
            app.open_settings();
        }
        PaletteCommand::ToggleTheme => {
            app.settings.theme = if app.palette.dark {
                theme::ThemeMode::Light
            } else {
                theme::ThemeMode::Dark
            };
            app.apply_theme(ctx);
            app.settings.save();
        }
        PaletteCommand::OpenFolder => {
            if let Some(folder) = rfd::FileDialog::new().pick_folder() {
                app.set_workspace(folder.to_string_lossy().to_string());
            }
        }
        PaletteCommand::Reconnect => app.backend.send(Action::Reconnect),
        PaletteCommand::MarkAllRead => crate::sidebar::mark_all_read(app),
        PaletteCommand::Home => app.model.clear_active(),
        PaletteCommand::OpenSession(id) => app.open_session(id),
        PaletteCommand::OpenProject(directory) => app.set_workspace(directory),
        PaletteCommand::OpenFile(path) => open_file(app, &path),
        PaletteCommand::OpenMessage {
            session_id,
            message_id,
        } => {
            app.open_session(session_id.clone());
            crate::chat::request_scroll_to_message(ctx, &session_id, &message_id);
        }
        PaletteCommand::OpenFileAt { path, line } => {
            open_file(app, &path);
            crate::surfaces::files::request_goto_line(ctx, &path, line.saturating_sub(1));
        }
        PaletteCommand::CheckoutBranch { root, branch } => {
            checkout_branch(app, ctx, &root, &branch)
        }
        PaletteCommand::NewWorktree => crate::worktrees::open_create(app),
        PaletteCommand::MoveSessionToWorktree => {
            if let Some(id) = app.model.active_id().map(str::to_string) {
                crate::worktrees::open_for_session(app, &id);
            } else {
                app.model.toast(
                    rchamber_app::ToastKind::Info,
                    "Open an idle session first, then move it to a worktree.",
                );
            }
        }
        PaletteCommand::RunOnSeveralModels => crate::runs::open_launch(app),
        PaletteCommand::OpenRunOverview => crate::runs::open_overview(app),
        PaletteCommand::OpenScheduledTasks => crate::schedule::open_list(app),
        PaletteCommand::NewScheduledTask => crate::schedule::open_new(app),
        PaletteCommand::SetSessionGoal => crate::goals::open_dialog(app),
        PaletteCommand::OpenQuickChat => crate::quick_chat::toggle(ctx, app),
        PaletteCommand::ToggleDropDown => crate::os_integration::toggle_dropdown(ctx, app),
        PaletteCommand::TranscribeAudioFile => crate::voice::transcribe_file_dialog(app, ctx, None),
        PaletteCommand::ReadLastAnswer => {
            let latest = app
                .model
                .active
                .as_ref()
                .and_then(|chat| crate::chat::last_assistant_text(&chat.messages));
            match latest {
                Some((id, text)) => crate::voice::start_speak(app, ctx, &text, Some(&id)),
                None => app.model.toast(
                    ToastKind::Info,
                    "No assistant answer to read aloud yet. Open a session with an answer first.",
                ),
            }
        }
        PaletteCommand::StopSpeaking => {
            if app.voice.is_speaking() {
                crate::voice::stop_speaking(app, ctx);
            } else {
                app.model
                    .toast(ToastKind::Info, "Nothing is being read aloud.");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keybindings::Binding;

    fn entry(label: &str, detail: &str) -> Entry {
        Entry {
            label: label.into(),
            detail: detail.into(),
            icon: Icon::Command,
            shortcut: None,
            command: PaletteCommand::Home,
        }
    }

    #[test]
    fn replay_tour_is_searchable_in_the_palette() {
        let keymap = Keymap::default();
        let entries = key_command_catalog(&keymap);
        assert!(
            entries.iter().any(|entry| entry.label == "Replay tour"),
            "palette actions should include replay tour"
        );
        assert_eq!(
            keybindings::Command::from_id("replay-tour"),
            Some(keybindings::Command::ReplayTour)
        );
        assert!(
            keymap
                .binding(keybindings::Command::ReplayTour)
                .chords
                .is_empty()
        );
    }

    #[test]
    fn palette_exposes_replay_command_details() {
        assert_eq!(
            key_command_icon(keybindings::Command::ReplayTour),
            Icon::Spark
        );
        assert_eq!(
            key_command_detail(keybindings::Command::ReplayTour),
            "walk through the tour again"
        );
    }

    #[test]
    fn palette_starts_at_the_designed_offset() {
        assert_eq!(top_offset(900.0), TOP_OFFSET);
        assert_eq!(top_offset(1440.0), TOP_OFFSET);
        assert_eq!(top_offset(200.0), 50.0);
        assert_eq!(top_offset(0.0), PANEL_EDGE_GAP);
    }

    #[test]
    fn palette_matches_the_mock_metrics() {
        assert_eq!(INPUT_HEIGHT, 42.0);
        assert_eq!(ITEM_HEIGHT, 32.0);
        assert_eq!(PANEL_MAX_WIDTH, 580.0);
        assert_eq!(CLOSE_CHIP, "ESC to close");
        const { assert!(ROW_FONT > theme::TEXT_META) };
    }

    #[test]
    fn palette_state_survives_idle_gap_and_resets_when_closed() {
        let ctx = egui::Context::default();
        let (mut first, fresh) = ensure_open(&ctx, 1.0);
        assert!(fresh);
        assert_eq!(first.opened_at, 1.0);
        first.focus_taken = true;
        first.query = "git".into();
        ctx.data_mut(|data| data.insert_temp(state_id(), first));

        let (after_idle, fresh_after_idle) = ensure_open(&ctx, 5.0);
        assert!(!fresh_after_idle);
        assert_eq!(after_idle.opened_at, 1.0);
        assert!(after_idle.focus_taken);
        assert_eq!(after_idle.query, "git");

        reset(&ctx);
        let (reopened, fresh_reopen) = ensure_open(&ctx, 6.0);
        assert!(fresh_reopen);
        assert_eq!(reopened.opened_at, 6.0);
        assert!(!reopened.focus_taken);
        assert!(reopened.query.is_empty());
    }

    #[test]
    fn prefix_modes_parse_and_restrict_sources() {
        assert_eq!(parse_query("> new"), (Mode::Actions, "new".into()));
        assert_eq!(parse_query("  @fix"), (Mode::Sessions, "fix".into()));
        assert_eq!(parse_query("#palette"), (Mode::Files, "palette".into()));
        assert_eq!(parse_query(":main"), (Mode::Branches, "main".into()));
        assert_eq!(parse_query("/theme"), (Mode::Settings, "theme".into()));
        assert_eq!(parse_query("Hello"), (Mode::All, "hello".into()));
        assert_eq!(parse_query("   "), (Mode::All, "".into()));
        assert_eq!(parse_query(">"), (Mode::Actions, "".into()));

        assert!(Mode::Actions.allows(Source::Commands));
        assert!(!Mode::Actions.allows(Source::Files));
        assert!(Mode::Sessions.allows(Source::Sessions));
        assert!(Mode::Sessions.allows(Source::Projects));
        assert!(!Mode::Sessions.allows(Source::Commands));
        assert!(Mode::Files.allows(Source::Files));
        assert!(!Mode::Files.allows(Source::Settings));
        assert!(Mode::Messages.allows(Source::Messages));
        assert!(!Mode::Messages.allows(Source::Sessions));
        assert!(Mode::Branches.allows(Source::Branches));
        assert!(!Mode::Branches.allows(Source::Files));
        assert!(Mode::Settings.allows(Source::Settings));
        assert!(!Mode::Settings.allows(Source::Commands));
        for source in [
            Source::Commands,
            Source::Sessions,
            Source::Projects,
            Source::Files,
            Source::Messages,
            Source::Branches,
            Source::Settings,
        ] {
            assert!(Mode::All.allows(source));
        }
    }

    #[test]
    fn question_mark_mode_searches_messages_and_default_mode_needs_three_chars() {
        assert_eq!(parse_query("?deploy"), (Mode::Messages, "deploy".into()));
        assert_eq!(parse_query("  ?fix"), (Mode::Messages, "fix".into()));
        assert!(!message_search_active(Mode::All, "ab"));
        assert!(message_search_active(Mode::All, "abc"));
        assert!(message_search_active(Mode::Messages, "a"));
        assert!(!message_search_active(Mode::Sessions, "abc"));
        assert!(!message_search_active(Mode::Files, "abc"));
    }

    #[test]
    fn message_scopes_map_to_store_filters_and_role_prefixes() {
        assert_eq!(
            MessageScopeMode::TitlesAndMessages.store_scope(),
            Some(SearchScope::All)
        );
        assert_eq!(MessageScopeMode::TitlesOnly.store_scope(), None);
        assert_eq!(
            MessageScopeMode::MyMessages.store_scope(),
            Some(SearchScope::MyMessages)
        );
        assert_eq!(
            MessageScopeMode::AgentReplies.store_scope(),
            Some(SearchScope::AgentReplies)
        );
        assert_eq!(
            MessageScopeMode::Reasoning.store_scope(),
            Some(SearchScope::Reasoning)
        );
        assert!(MessageScopeMode::TitlesOnly.includes_titles());
        assert!(!MessageScopeMode::TitlesOnly.includes_messages());
        assert!(!MessageScopeMode::AgentReplies.includes_titles());
        assert_eq!(
            MessageScopeMode::TitlesAndMessages.next(1),
            MessageScopeMode::TitlesOnly
        );
        assert_eq!(
            MessageScopeMode::TitlesAndMessages.next(-1),
            MessageScopeMode::Reasoning
        );

        let hit = |role: &str, reasoning: bool, archived: bool| SearchHit {
            message_id: "msg_1".into(),
            session_id: "ses_a".into(),
            session_title: "Deploy pipeline".into(),
            project: "/work".into(),
            role: role.into(),
            created_at: 1,
            snippet: "run the deploy script".into(),
            archived,
            matched_reasoning: reasoning,
        };
        let entries = message_entries_from_hits(
            &[
                hit("user", false, false),
                hit("assistant", false, false),
                hit("assistant", true, true),
            ],
            10,
        );
        assert_eq!(entries.len(), 3);
        assert_eq!(entries[0].label, "You · run the deploy script");
        assert_eq!(entries[0].detail, "Deploy pipeline");
        assert_eq!(entries[1].label, "Agent · run the deploy script");
        assert_eq!(entries[1].detail, "Deploy pipeline");
        assert_eq!(entries[2].label, "Reasoning · run the deploy script");
        assert_eq!(entries[2].detail, "Deploy pipeline · Archived");
        assert!(matches!(
            &entries[2].command,
            PaletteCommand::OpenMessage { session_id, message_id }
                if session_id == "ses_a" && message_id == "msg_1"
        ));
        assert_eq!(
            message_entries_from_hits(&[hit("user", false, false)], 0).len(),
            0
        );
    }

    #[test]
    fn content_hits_become_file_line_rows() {
        let hits = vec![ContentHit {
            path: "/work/project/src/main.rs".into(),
            line: 12,
            column: 4,
            preview: "let needle = 1;".into(),
        }];
        let entries = content_entries_from_hits(&hits, "/work/project", 10);
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].label, "src/main.rs:12");
        assert_eq!(entries[0].detail, "let needle = 1;");
        assert!(matches!(
            &entries[0].command,
            PaletteCommand::OpenFileAt { path, line }
                if path == "/work/project/src/main.rs" && *line == 12
        ));
    }

    #[test]
    fn settings_palette_matches_page_descriptions_and_keywords() {
        let group = settings_group("diagnostics", true, 16);
        assert!(group.items.iter().any(|entry| entry.label == "About"));
        let group = settings_group("notifications", true, 16);
        assert!(
            group
                .items
                .iter()
                .any(|entry| entry.label == "Desktop Integration")
        );
        let group = settings_group("content search", true, 16);
        assert!(group.items.iter().any(|entry| entry.label == "Editor"));
        let group = settings_group("keychain", true, 16);
        assert!(
            group
                .items
                .iter()
                .any(|entry| entry.label == "Trust & Privacy")
        );
    }

    #[test]
    fn rank_entries_filters_scores_and_limits() {
        let entries = vec![
            entry("Open settings", "preferences"),
            entry("Open folder", "workspace"),
            entry("New session", "start a fresh agent session"),
        ];
        let (score, items) = rank_entries(entries.clone(), "open", true, 1);
        assert_eq!(score, 3);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].label, "Open settings");

        let (score, items) = rank_entries(entries.clone(), "folder", true, 7);
        assert_eq!(score, 2);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].label, "Open folder");

        let (score, items) = rank_entries(entries.clone(), "", false, 2);
        assert_eq!(score, 0);
        assert_eq!(items.len(), 2);

        let (_, items) = rank_entries(entries, "zzz", true, 7);
        assert!(items.is_empty());
    }

    #[test]
    fn action_entries_use_keymap_resolved_shortcuts() {
        let default_map = Keymap::default();
        let default_label = default_map
            .binding(keybindings::Command::NewSession)
            .label();
        let (_, items) = action_entries(&default_map, "", false, 30, "restart", true);
        let new_session = items
            .iter()
            .find(|entry| entry.label == "New session")
            .unwrap();
        assert_eq!(
            new_session.shortcut.as_deref(),
            Some(default_label.as_str())
        );

        let overrides = std::collections::BTreeMap::from([(
            "new-session".to_string(),
            "Mod+Alt+N".to_string(),
        )]);
        let custom = Keymap::from_settings(&overrides, &std::collections::BTreeMap::new());
        let expected = Binding::parse("Mod+Alt+N").unwrap().label();
        let (_, items) = action_entries(&custom, "new session", true, 30, "restart", true);
        let new_session = items
            .iter()
            .find(|entry| entry.label == "New session")
            .unwrap();
        assert_eq!(new_session.shortcut.as_deref(), Some(expected.as_str()));
        assert_ne!(
            new_session.shortcut.as_deref(),
            Some(default_label.as_str())
        );
    }

    #[test]
    fn action_entries_include_extras_only_when_requested() {
        let keymap = Keymap::default();
        let (_, items) = action_entries(&keymap, "", false, 30, "restart", false);
        assert!(!items.iter().any(|entry| entry.label == "Home"));
        assert!(!items.iter().any(|entry| entry.label == "Reconnect"));

        let (_, items) = action_entries(&keymap, "", true, 30, "restart", true);
        assert!(items.iter().any(|entry| entry.label == "Home"));
        assert!(items.iter().any(|entry| entry.label == "Reconnect"));
        assert!(items.iter().any(|entry| entry.label == "Toggle theme"));
        assert!(!items.iter().any(|entry| matches!(
            &entry.command,
            PaletteCommand::Key(command) if is_palette_navigation(*command)
        )));
    }

    #[test]
    fn file_paths_display_relative_to_the_workspace() {
        assert_eq!(
            display_file_path("/work/project", "/work/project/src/main.rs"),
            "src/main.rs"
        );
        assert_eq!(
            display_file_path("C:\\work", "C:\\work\\src\\lib.rs"),
            "src\\lib.rs"
        );
        assert_eq!(
            display_file_path("/work/project", "other/file.rs"),
            "other/file.rs"
        );
    }

    #[test]
    fn branch_checkout_validation_refuses_dirty_unknown_invalid_and_current() {
        let clean = rchamber_git::Status {
            branch: Some("main".into()),
            ..Default::default()
        };
        let known = vec!["main".to_string(), "feature/x".to_string()];

        assert_eq!(validate_checkout(&clean, &known, "feature/x"), Ok(()));
        assert_eq!(validate_checkout(&clean, &known, " feature/x "), Ok(()));
        assert_eq!(
            validate_checkout(&clean, &known, "main"),
            Err(CheckoutBlock::AlreadyCurrent)
        );
        assert_eq!(
            validate_checkout(&clean, &known, "missing"),
            Err(CheckoutBlock::UnknownBranch)
        );
        assert_eq!(
            validate_checkout(&clean, &known, ""),
            Err(CheckoutBlock::Empty)
        );
        assert_eq!(
            validate_checkout(&clean, &known, "-b"),
            Err(CheckoutBlock::InvalidName)
        );
        assert_eq!(
            validate_checkout(&clean, &known, "bad branch"),
            Err(CheckoutBlock::InvalidName)
        );
        assert_eq!(
            validate_checkout(&clean, &known, "a..b"),
            Err(CheckoutBlock::InvalidName)
        );
        assert_eq!(
            validate_checkout(&clean, &known, "bad~1"),
            Err(CheckoutBlock::InvalidName)
        );

        let mut dirty = clean.clone();
        dirty.files.push(rchamber_git::FileStatus {
            path: "src/main.rs".into(),
            ..Default::default()
        });
        assert_eq!(
            validate_checkout(&dirty, &known, "feature/x"),
            Err(CheckoutBlock::Dirty)
        );
        assert_eq!(
            validate_checkout(&dirty, &known, "main"),
            Err(CheckoutBlock::AlreadyCurrent)
        );
        assert_eq!(
            CheckoutBlock::Dirty.message(),
            "Commit or stash your changes before switching branches."
        );
    }
}

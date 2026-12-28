//! Product tour: six RustChamber slides (Welcome, models, sessions, review,
//! machines, first project) rendered in a large editorial modal with a
//! frosted backdrop and painted previews built from theme tokens, icons and
//! the logo mark.

use std::sync::Arc;

use eframe::egui::epaint::{Galley, Shadow};
use eframe::egui::text::{LayoutJob, TextFormat};
use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontFamily, FontId, Id, Layout, Pos2, Rect, Sense,
    Stroke, StrokeKind, Ui, UiBuilder, Vec2,
};
use rchamber_app::{AppModel, Connection};

use crate::app::RustChamber;
use crate::icons::{self, Icon};
use crate::logo;
use crate::motion;
use crate::overlay;
use crate::persist::{Settings, TOUR_VERSION};
use crate::theme::{self, Palette};
use crate::widgets;

pub const TOUR_MODAL_ID: &str = "tour/modal";
pub const TOUR_BACKDROP_KEY: &str = "tour";

/// Footer height of the large layout.
const FOOTER_H: f32 = 72.0;
/// Footer height of the compact layout.
const FOOTER_H_COMPACT: f32 = 64.0;
/// Corner radius of the tour card.
const CARD_RADIUS: u8 = 22;
/// Corner radius of the preview card.
const PREVIEW_RADIUS: f32 = 18.0;
/// Horizontal safe margin used when a preview is cropped into a banner so the
/// scene never paints into the rounded corners of the card.
const PREVIEW_BAND_INSET: f32 = 18.0;
/// Preview reference canvas (all scene coordinates are in this space).
const PREVIEW_REF_W: f32 = 440.0;
const PREVIEW_REF_H: f32 = 400.0;
/// Minimum card size for the two-column editorial layout.
const WIDE_MIN_W: f32 = 760.0;
const WIDE_MIN_H: f32 = 520.0;
/// Compact preview height.
const COMPACT_PREVIEW_H: f32 = 140.0;

fn modal_id() -> Id {
    Id::unique(TOUR_MODAL_ID)
}

fn primary_id() -> Id {
    Id::unique("tour/primary")
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TourCaps {
    pub has_models: bool,
    pub has_free_models: bool,
    pub has_saved_servers: bool,
}

impl TourCaps {
    pub fn from_model(model: &AppModel) -> Self {
        let has_models = !model.models.is_empty() || !model.providers.is_empty();
        let has_free_models = model.models.iter().any(|model| {
            model.provider_id.eq_ignore_ascii_case("opencode")
                || model.provider_id.eq_ignore_ascii_case("zen")
                || model
                    .cost
                    .iter()
                    .any(|cost| cost.input == 0.0 && cost.output == 0.0)
        });
        let has_saved_servers = !model.connections.connections().is_empty();
        Self {
            has_models,
            has_free_models,
            has_saved_servers,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlideKind {
    Welcome,
    Models,
    Sessions,
    Review,
    Machines,
    Project,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Slide {
    pub kind: SlideKind,
    pub title: &'static str,
    pub body: Vec<String>,
}

pub const SLIDE_TITLES: [&str; 6] = [
    "Welcome to RustChamber",
    "Choose your models",
    "Sessions, queue and context",
    "Review before you commit",
    "Work across machines",
    "Open your first project",
];

pub const BODY_WELCOME: &str =
    "Work with **one agent** or give a **team** of agents a goal. You choose the models they use.";
pub const BODY_MODELS_FREE: &str =
    "**OpenCode Zen** includes free open-weight models with usage limits.";
pub const BODY_MODELS_PROVIDERS: &str =
    "Connect a subscription or API key from one of **300+ providers**.";
pub const BODY_SESSIONS_1: &str = "In a **session**, ask an agent to change your project. Keep typing while it works: your message waits in the queue in order.";
pub const BODY_SESSIONS_2: &str = "The **Context** panel shows tokens, cost and what changed.";
pub const BODY_REVIEW: &str = "**Changes** stages or discards whole files, hunks or single lines. **Git** commits, syncs and browses history. **Files** edits with highlighting and native viewers.";
pub const BODY_MACHINES: &str = "Save **servers** and **SSH machines** in Settings → General. Each project remembers the server it lives on.";
pub const BODY_MACHINES_EMPTY: &str = "No saved servers yet — add one anytime";
pub const BODY_PROJECT: &str = "Choose an **existing project** or **clone** a repository. Then tell your agent what you want to change.";

pub fn slides(caps: &TourCaps) -> Vec<Slide> {
    let mut slides = Vec::with_capacity(6);
    slides.push(Slide {
        kind: SlideKind::Welcome,
        title: SLIDE_TITLES[0],
        body: vec![BODY_WELCOME.to_string()],
    });
    if caps.has_models {
        let mut body = Vec::new();
        if caps.has_free_models {
            body.push(BODY_MODELS_FREE.to_string());
        }
        body.push(BODY_MODELS_PROVIDERS.to_string());
        slides.push(Slide {
            kind: SlideKind::Models,
            title: SLIDE_TITLES[1],
            body,
        });
    }
    slides.push(Slide {
        kind: SlideKind::Sessions,
        title: SLIDE_TITLES[2],
        body: vec![BODY_SESSIONS_1.to_string(), BODY_SESSIONS_2.to_string()],
    });
    slides.push(Slide {
        kind: SlideKind::Review,
        title: SLIDE_TITLES[3],
        body: vec![BODY_REVIEW.to_string()],
    });
    let mut machines = vec![BODY_MACHINES.to_string()];
    if !caps.has_saved_servers {
        machines.push(BODY_MACHINES_EMPTY.to_string());
    }
    slides.push(Slide {
        kind: SlideKind::Machines,
        title: SLIDE_TITLES[4],
        body: machines,
    });
    slides.push(Slide {
        kind: SlideKind::Project,
        title: SLIDE_TITLES[5],
        body: vec![BODY_PROJECT.to_string()],
    });
    slides
}

/// One formatted run produced by the bold/placeholder parser.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Span {
    pub text: String,
    pub bold: bool,
}

/// Replaces `{name}` placeholders and splits `**bold**` runs into spans.
pub fn parse_rich(input: &str, placeholders: &[(&str, &str)]) -> Vec<Span> {
    let mut substituted = input.to_string();
    for (key, value) in placeholders {
        substituted = substituted.replace(&format!("{{{key}}}"), value);
    }
    let mut spans = Vec::new();
    let mut rest = substituted.as_str();
    while let Some(start) = rest.find("**") {
        let before = &rest[..start];
        if !before.is_empty() {
            spans.push(Span {
                text: before.to_string(),
                bold: false,
            });
        }
        let after = &rest[start + 2..];
        if let Some(end) = after.find("**") {
            let bold = &after[..end];
            if !bold.is_empty() {
                spans.push(Span {
                    text: bold.to_string(),
                    bold: true,
                });
            }
            rest = &after[end + 2..];
        } else {
            if !after.is_empty() {
                spans.push(Span {
                    text: after.to_string(),
                    bold: false,
                });
            }
            rest = "";
        }
    }
    if !rest.is_empty() {
        spans.push(Span {
            text: rest.to_string(),
            bold: false,
        });
    }
    spans
}

/// Plain text of one rich paragraph, with the `**` markers removed.
pub fn plain_rich(input: &str) -> String {
    parse_rich(input, &[])
        .into_iter()
        .map(|span| span.text)
        .collect()
}

pub fn step_label(index: usize, total: usize) -> String {
    format!(
        "Step {} of {}",
        index.min(total.saturating_sub(1)) + 1,
        total
    )
}

pub fn clamp_slide(index: usize, total: usize) -> usize {
    index.min(total.saturating_sub(1))
}

pub fn next_index(index: usize, total: usize) -> usize {
    if total == 0 {
        0
    } else {
        (index + 1).min(total - 1)
    }
}

pub fn prev_index(index: usize) -> usize {
    index.saturating_sub(1)
}

pub fn continue_label(last: bool) -> &'static str {
    if last { "Add project" } else { "Continue" }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TourLayout {
    Wide,
    Compact,
}

/// Card size for a given screen: at most 960x600, at least 420 tall when the
/// window allows it, and never larger than the window minus a small margin.
pub fn card_size(screen: Vec2) -> Vec2 {
    let width = (screen.x - 48.0).min(960.0);
    let height = (screen.y - 72.0).clamp(420.0, 600.0);
    let width = width.min((screen.x - 16.0).max(1.0)).max(1.0);
    let height = height.min((screen.y - 16.0).max(1.0)).max(1.0);
    Vec2::new(width, height)
}

/// Two-column editorial layout on normal windows, single column otherwise.
pub fn tour_layout(card: Vec2) -> TourLayout {
    if card.x >= WIDE_MIN_W && card.y >= WIDE_MIN_H {
        TourLayout::Wide
    } else {
        TourLayout::Compact
    }
}

/// Top reference row of a cropped preview band.
pub fn band_ref_top(rect: Vec2, focal: f32) -> f32 {
    let scale = (rect.x / PREVIEW_REF_W).max(0.01);
    let visible_h = rect.y / scale;
    (focal - visible_h * 0.5).clamp(0.0, (PREVIEW_REF_H - visible_h).max(0.0))
}

/// Auto-show gating for the tour: once after onboarding completes, with no
/// projects, while the connection is Ready and Settings is closed.
pub fn should_show(
    settings: &Settings,
    has_projects: bool,
    ready: bool,
    show_settings: bool,
    workspace_override: bool,
) -> bool {
    settings.onboarding_done
        && settings.tour_seen_version != Some(TOUR_VERSION)
        && !has_projects
        && ready
        && !show_settings
        && !workspace_override
}

#[derive(Clone, Debug, Default)]
pub struct State {
    pub open: bool,
    pub index: usize,
    pub replay: bool,
    pub initialized: bool,
    pub entered_at: f64,
    pub slide_changed_at: f64,
    pub pending_focus: bool,
}

pub fn mark_seen(app: &mut RustChamber) {
    if app.settings.tour_seen_version != Some(TOUR_VERSION) {
        app.settings.tour_seen_version = Some(TOUR_VERSION);
        app.settings.save();
    }
}

/// Optional developer hook: `RCHAMBER_TOUR_SLIDE=1..6` pins the tour on that
/// slide (used for visual checks).
fn dev_slide_override() -> Option<usize> {
    let raw = std::env::var("RCHAMBER_TOUR_SLIDE").ok()?;
    let slide = raw.trim().parse::<usize>().ok()?;
    (1..=6).contains(&slide).then_some(slide - 1)
}

fn dev_force_compact() -> bool {
    std::env::var("RCHAMBER_TOUR_LAYOUT").is_ok_and(|value| value.eq_ignore_ascii_case("compact"))
}

pub fn open(app: &mut RustChamber, replay: bool) {
    app.ui.show_settings = false;
    let now = app.elapsed_seconds();
    let state = &mut app.ui.tour;
    state.open = true;
    state.index = dev_slide_override().unwrap_or(0);
    state.replay = replay;
    state.entered_at = now;
    state.slide_changed_at = now;
    state.pending_focus = true;
}

pub fn close(app: &mut RustChamber, ctx: &egui::Context, seen: bool) {
    if seen {
        mark_seen(app);
    }
    app.ui.tour.open = false;
    app.ui.tour.replay = false;
    crate::backdrop::clear(ctx, TOUR_BACKDROP_KEY);
    overlay::restore_focus(ctx, modal_id());
}

pub fn skip(app: &mut RustChamber, ctx: &egui::Context) {
    close(app, ctx, true);
}

/// Syncs automatic gating and closes the tour when the first project appears.
pub fn frame(app: &mut RustChamber, ctx: &egui::Context) {
    app.ui.tour.initialized = true;
    let has_projects = !app.model.workspace_projects().is_empty();
    if app.ui.tour.open {
        if close_for_project(app.ui.tour.replay, has_projects) {
            close(app, ctx, true);
        }
        return;
    }
    let ready = matches!(app.model.connection, Connection::Ready);
    if should_show(
        &app.settings,
        has_projects,
        ready,
        app.ui.show_settings,
        crate::first_run::workspace_override(),
    ) {
        open(app, false);
    }
}

/// The first project appearing closes an automatic tour and marks it seen;
/// an explicit replay ignores the project count.
pub fn close_for_project(replay: bool, has_projects: bool) -> bool {
    !replay && has_projects
}

struct PreviewData {
    models: Vec<(String, String)>,
    servers: Vec<(String, bool)>,
}

fn preview_data(model: &AppModel) -> PreviewData {
    let models = model
        .models
        .iter()
        .take(4)
        .map(|model| (model.display_name().to_string(), model.provider_id.clone()))
        .collect::<Vec<_>>();
    let servers = model
        .connections
        .connections()
        .iter()
        .take(2)
        .map(|connection| (connection.display_name(), connection.is_ssh()))
        .collect::<Vec<_>>();
    PreviewData { models, servers }
}

enum TourAction {
    Skip,
    Finish,
    AddProvider,
    Advance,
}

pub fn show(ctx: &egui::Context, app: &mut RustChamber) {
    if !app.ui.tour.open {
        return;
    }
    let p = app.palette.clone();
    let caps = TourCaps::from_model(&app.model);
    let slide_list = slides(&caps);
    let total = slide_list.len();
    if total == 0 {
        close(app, ctx, true);
        return;
    }
    // Capture the blurred backdrop before drawing the card; while the capture
    // is pending this returns early with an input-blocking layer.
    let backdrop = match crate::backdrop::prepare(ctx, TOUR_BACKDROP_KEY, &p) {
        crate::backdrop::Backdrop::Pending => return,
        ready => ready,
    };
    let mut state = std::mem::take(&mut app.ui.tour);
    if let Some(index) = dev_slide_override() {
        state.index = index;
    }
    state.index = clamp_slide(state.index, total);
    let now = app.elapsed_seconds();
    let duration = motion::duration_for(ctx, motion::NORMAL);
    let anim = if duration <= f32::EPSILON {
        1.0
    } else {
        (((now - state.slide_changed_at) as f32) / duration).clamp(0.0, 1.0)
    };
    if anim < 1.0 {
        ctx.request_repaint_after(std::time::Duration::from_millis(16));
    }

    // Arrow keys change slides while the tour is open.
    if !app.ui.show_settings && !app.ui.palette_open && !app.ui.add_project.open {
        let (left, right) = ctx.input_mut(|input| {
            (
                input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowLeft),
                input.consume_key(egui::Modifiers::NONE, egui::Key::ArrowRight),
            )
        });
        if left && state.index > 0 {
            state.index = prev_index(state.index);
            state.slide_changed_at = now;
        } else if right && state.index + 1 < total {
            state.index = next_index(state.index, total);
            state.slide_changed_at = now;
        }
    }
    let slide = slide_list[state.index].clone();
    let data = preview_data(&app.model);
    let mut pending: Option<TourAction> = None;
    let screen = ctx.content_rect();
    let size = card_size(screen.size());
    let frame = egui::Frame::new()
        .fill(p.bg)
        .stroke(Stroke::new(theme::HAIRLINE, p.edge_muted()))
        .corner_radius(CornerRadius::same(CARD_RADIUS))
        .inner_margin(0.0)
        .shadow(p.modal_shadow());
    let modal = overlay::Modal::new(modal_id(), "Product tour")
        .width(size.x)
        .frame(frame)
        .escape(true)
        .backdrop(false)
        .backdrop_color(crate::backdrop::scrim_for(&p, backdrop))
        .initial_focus(Some(primary_id()))
        .show(ctx, |ui| {
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            ui.set_min_size(size);
            let origin = ui.cursor().min;
            let card = Rect::from_min_size(origin, size);
            let compact = dev_force_compact()
                || tour_layout(size) == TourLayout::Compact
                || wide_text_overflows(ui, &slide, card, &p);
            let fade = anim;
            let rise = if anim >= 1.0 {
                0.0
            } else {
                (1.0 - motion::Easing::EaseOut.apply(anim)) * 6.0
            };
            // Skip (top-right); stays in place while the main content animates.
            let skip_w = 64.0;
            let skip_h = 32.0;
            let skip_margin_x = if compact { 18.0 } else { 22.0 };
            let skip_margin_y = if compact { 10.0 } else { 14.0 };
            let skip_rect = Rect::from_min_size(
                Pos2::new(
                    card.right() - skip_margin_x - skip_w,
                    card.top() + skip_margin_y,
                ),
                Vec2::new(skip_w, skip_h),
            );
            if tour_text_button(ui, skip_rect, "Skip", &p) {
                pending = Some(TourAction::Skip);
            }
            if compact {
                paint_main_compact(
                    ui,
                    card,
                    &slide,
                    &data,
                    &p,
                    fade,
                    rise,
                    state.index,
                    &mut pending,
                );
            } else {
                paint_main_wide(
                    ui,
                    card,
                    &slide,
                    &data,
                    &p,
                    fade,
                    rise,
                    state.index,
                    &mut pending,
                );
            }
            paint_footer(
                ui,
                card,
                &slide_list,
                state.index,
                &p,
                compact,
                &mut pending,
                &mut state,
                now,
            );
        });

    app.ui.tour = state;
    if !modal.result.is_open() {
        skip(app, ctx);
        return;
    }
    if let Some(action) = pending {
        match action {
            TourAction::Skip => skip(app, ctx),
            TourAction::Finish => {
                close(app, ctx, true);
                app.open_add_project();
            }
            TourAction::Advance => {
                let caps = TourCaps::from_model(&app.model);
                let total = slides(&caps).len().max(1);
                app.ui.tour.index = next_index(app.ui.tour.index, total);
                app.ui.tour.slide_changed_at = app.elapsed_seconds();
            }
            TourAction::AddProvider => {
                close(app, ctx, true);
                crate::settings::open_providers(ctx);
                app.open_settings();
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Main content (text column + preview)
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct TextSpec {
    title_line: f32,
    body_size: f32,
    body_line: f32,
    title_gap: f32,
    para_gap: f32,
    button_gap: f32,
}

const WIDE_TEXT: TextSpec = TextSpec {
    title_line: 1.08,
    body_size: 16.5,
    body_line: 25.0,
    title_gap: 20.0,
    para_gap: 14.0,
    button_gap: 20.0,
};

const COMPACT_TEXT: TextSpec = TextSpec {
    title_line: 1.08,
    body_size: 14.5,
    body_line: 21.0,
    title_gap: 10.0,
    para_gap: 9.0,
    button_gap: 12.0,
};

const BUTTON_H: f32 = 32.0;

struct TextBlock {
    title: Arc<Galley>,
    paragraphs: Vec<Arc<Galley>>,
    height: f32,
}

fn plain_body(slide: &Slide) -> String {
    slide
        .body
        .iter()
        .map(|paragraph| plain_rich(paragraph))
        .collect::<Vec<_>>()
        .join(" ")
}

fn rich_job(spans: &[Span], size: f32, line: f32, max_width: f32, p: &Palette) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = max_width.max(60.0);
    for span in spans {
        let (font, color) = if span.bold {
            (theme::font_semibold(size), p.fg)
        } else {
            (theme::font_medium(size), p.fg_muted)
        };
        job.append(
            &span.text,
            0.0,
            TextFormat {
                font_id: font,
                color,
                line_height: Some(line),
                ..Default::default()
            },
        );
    }
    job
}

fn title_job(text: &str, size: f32, line: f32, max_width: f32, color: Color32) -> LayoutJob {
    let mut job = LayoutJob::default();
    job.wrap.max_width = max_width.max(60.0);
    job.append(
        text,
        0.0,
        TextFormat {
            font_id: theme::font_semibold(size),
            color,
            line_height: Some(line),
            ..Default::default()
        },
    );
    job
}

fn measure_block(
    ui: &Ui,
    slide: &Slide,
    title_size: f32,
    spec: &TextSpec,
    col_w: f32,
    p: &Palette,
    with_button: bool,
) -> TextBlock {
    let title = ui.fonts_mut(|fonts| {
        fonts.layout_job(title_job(
            slide.title,
            title_size,
            title_size * spec.title_line,
            col_w,
            p.fg,
        ))
    });
    let mut paragraphs = Vec::with_capacity(slide.body.len());
    let mut body_h = 0.0_f32;
    for (i, paragraph) in slide.body.iter().enumerate() {
        let spans = parse_rich(paragraph, &[]);
        let job = rich_job(&spans, spec.body_size, spec.body_line, col_w, p);
        let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
        body_h += galley.size().y;
        if i + 1 < slide.body.len() {
            body_h += spec.para_gap;
        }
        paragraphs.push(galley);
    }
    let button_h = if with_button {
        spec.button_gap + BUTTON_H
    } else {
        0.0
    };
    let height = title.size().y + spec.title_gap + body_h + button_h;
    TextBlock {
        title,
        paragraphs,
        height,
    }
}

fn paint_block(
    ui: &mut Ui,
    x: f32,
    y: f32,
    col_w: f32,
    block: &TextBlock,
    spec: &TextSpec,
    p: &Palette,
    with_button: bool,
    pending: &mut Option<TourAction>,
) {
    let painter = ui.painter().clone();
    let mut cy = y;
    painter.galley(Pos2::new(x, cy), block.title.clone(), p.fg);
    cy += block.title.size().y + spec.title_gap;
    for (i, galley) in block.paragraphs.iter().enumerate() {
        painter.galley(Pos2::new(x, cy), galley.clone(), p.fg_muted);
        cy += galley.size().y;
        if i + 1 < block.paragraphs.len() {
            cy += spec.para_gap;
        }
    }
    if with_button {
        cy += spec.button_gap;
        let rect = Rect::from_min_size(Pos2::new(x, cy), Vec2::new(col_w, BUTTON_H));
        let response = ui
            .scope_builder(
                UiBuilder::new()
                    .max_rect(rect)
                    .layout(Layout::left_to_right(Align::Center)),
                |ui| {
                    widgets::button(
                        ui,
                        "Add provider",
                        Some(Icon::Plus),
                        widgets::ButtonVariant::Outline,
                        widgets::ButtonSize::Md,
                        p,
                    )
                },
            )
            .inner;
        if response.clicked() {
            *pending = Some(TourAction::AddProvider);
        }
    }
}

fn wide_metrics(card: Rect) -> (f32, f32, f32, f32, f32, TextSpec) {
    let title_size = if card.width() < 880.0 { 34.0 } else { 40.0 };
    let main_h = card.height() - FOOTER_H;
    let preview_w = (card.width() * 0.46).min(420.0);
    let preview_h = (main_h - 48.0).clamp(220.0, 380.0);
    let preview_x = card.right() - 36.0 - preview_w;
    let col_x = card.left() + 56.0;
    let col_w = (preview_x - 44.0 - col_x)
        .min(card.width() * 0.42)
        .max(200.0);
    (title_size, col_x, col_w, preview_w, preview_h, WIDE_TEXT)
}

fn wide_text_overflows(ui: &Ui, slide: &Slide, card: Rect, p: &Palette) -> bool {
    let (title_size, _col_x, col_w, _pw, _ph, spec) = wide_metrics(card);
    let block = measure_block(
        ui,
        slide,
        title_size,
        &spec,
        col_w,
        p,
        slide.kind == SlideKind::Models,
    );
    let main_h = card.height() - FOOTER_H;
    block.height > main_h - 32.0
}

fn paint_main_wide(
    ui: &mut Ui,
    card: Rect,
    slide: &Slide,
    data: &PreviewData,
    p: &Palette,
    fade: f32,
    rise: f32,
    index: usize,
    pending: &mut Option<TourAction>,
) {
    let (title_size, col_x, col_w, preview_w, preview_h, spec) = wide_metrics(card);
    let main_h = card.height() - FOOTER_H;
    let with_button = slide.kind == SlideKind::Models;
    let block = measure_block(ui, slide, title_size, &spec, col_w, p, with_button);
    let preview_x = card.right() - 36.0 - preview_w;
    let preview_rect = Rect::from_min_size(
        Pos2::new(
            preview_x,
            card.top() + (main_h - preview_h) * 0.5 - 3.0 + rise,
        ),
        Vec2::new(preview_w, preview_h),
    );
    let main = Rect::from_min_size(card.min, Vec2::new(card.width(), main_h));
    let text_y = card.top() + (main_h - block.height) * 0.5 + rise;
    let title_rect = Rect::from_min_size(
        Pos2::new(col_x, text_y),
        Vec2::new(col_w, block.title.size().y),
    );
    let body_top = text_y + block.title.size().y + spec.title_gap;
    let body_h = block.height
        - block.title.size().y
        - spec.title_gap
        - if with_button {
            spec.button_gap + BUTTON_H
        } else {
            0.0
        };
    let body_rect = Rect::from_min_size(
        Pos2::new(col_x, body_top),
        Vec2::new(col_w, body_h.max(0.0)),
    );
    ui.scope_builder(UiBuilder::new().max_rect(main), |ui| {
        ui.set_clip_rect(ui.clip_rect().intersect(main));
        ui.set_opacity(fade);
        paint_preview(ui, preview_rect, slide, p, data, PreviewMode::Full);
        paint_block(
            ui,
            col_x,
            text_y,
            col_w,
            &block,
            &spec,
            p,
            with_button,
            pending,
        );
        paint_text_a11y(ui, index, slide, title_rect, body_rect);
    });
}

fn paint_main_compact(
    ui: &mut Ui,
    card: Rect,
    slide: &Slide,
    data: &PreviewData,
    p: &Palette,
    fade: f32,
    rise: f32,
    index: usize,
    pending: &mut Option<TourAction>,
) {
    let main_h = card.height() - FOOTER_H_COMPACT;
    let pad_x = 24.0;
    let col_x = card.left() + pad_x;
    let col_w = (card.width() - pad_x * 2.0).max(120.0);
    let title_size = 28.0;
    let spec = COMPACT_TEXT;
    let with_button = slide.kind == SlideKind::Models;
    let block = measure_block(ui, slide, title_size, &spec, col_w, p, with_button);
    let top = card.top() + 44.0;
    let bottom = card.top() + main_h - 8.0;
    let avail = (bottom - top).max(0.0);
    let preview_gap = 12.0;
    let with_preview = COMPACT_PREVIEW_H + preview_gap + block.height <= avail + 1.0;
    let preview_total = if with_preview {
        COMPACT_PREVIEW_H + preview_gap
    } else {
        0.0
    };
    let total = preview_total + block.height;
    let start_y = if total <= avail {
        top + (avail - total) * 0.5
    } else {
        top
    };
    let text_y = start_y + preview_total + rise;
    let title_rect = Rect::from_min_size(
        Pos2::new(col_x, text_y),
        Vec2::new(col_w, block.title.size().y),
    );
    let body_top = text_y + block.title.size().y + spec.title_gap;
    let body_h = block.height
        - block.title.size().y
        - spec.title_gap
        - if with_button {
            spec.button_gap + BUTTON_H
        } else {
            0.0
        };
    let body_rect = Rect::from_min_size(
        Pos2::new(col_x, body_top),
        Vec2::new(col_w, body_h.max(0.0)),
    );
    let main = Rect::from_min_size(card.min, Vec2::new(card.width(), main_h));
    ui.scope_builder(UiBuilder::new().max_rect(main), |ui| {
        // Child UIs inherit the parent clip rect; restrict painting to the
        // main area so content never draws over the footer.
        ui.set_clip_rect(ui.clip_rect().intersect(main));
        ui.set_opacity(fade);
        if with_preview {
            let preview_rect = Rect::from_min_size(
                Pos2::new(col_x, start_y + rise),
                Vec2::new(col_w, COMPACT_PREVIEW_H),
            );
            paint_preview(ui, preview_rect, slide, p, data, PreviewMode::Band);
        }
        paint_block(
            ui,
            col_x,
            text_y,
            col_w,
            &block,
            &spec,
            p,
            with_button,
            pending,
        );
        paint_text_a11y(ui, index, slide, title_rect, body_rect);
    });
}

fn paint_text_a11y(ui: &Ui, index: usize, slide: &Slide, title_rect: Rect, body_rect: Rect) {
    let title = ui.interact(
        title_rect,
        Id::unique(("tour/title", index)),
        Sense::hover(),
    );
    let title_text = slide.title.to_string();
    title.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Heading, true, title_text.clone()));
    let body = ui.interact(body_rect, Id::unique(("tour/body", index)), Sense::hover());
    let plain = plain_body(slide);
    body.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, plain.clone()));
}

// ---------------------------------------------------------------------------
// Footer controls
// ---------------------------------------------------------------------------

fn tour_text_button(ui: &mut Ui, rect: Rect, label: &str, p: &Palette) -> bool {
    let id = Id::unique(("tour/text-button", label));
    let response = ui.interact(rect, id, Sense::click());
    widgets::pointer(ui, &response);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label.to_string()));
    let hover_t = motion::hover_fade(ui, id.with("hover"), response.hovered());
    let focus_t = motion::hover_fade(ui, id.with("focus"), response.has_focus());
    let t = hover_t.max(focus_t);
    if t > 0.01 {
        ui.painter().rect_filled(
            rect,
            CornerRadius::same(theme::radius::MD),
            p.fade(p.hover, t),
        );
    }
    let color = p.mix(p.fg_muted, p.fg, t);
    let galley = ui
        .painter()
        .layout_no_wrap(label.to_string(), theme::font_medium(13.5), color);
    let pos = rect.center() - galley.size() * 0.5;
    ui.painter().galley(pos, galley, color);
    if response.has_focus() {
        widgets::focus_ring(ui, rect.shrink(2.0), theme::radius::MD, p);
    }
    response.clicked()
}

fn tour_circle_button(ui: &mut Ui, rect: Rect, icon: Icon, label: &str, p: &Palette) -> bool {
    let id = Id::unique(("tour/circle-button", label));
    let response = ui.interact(rect, id, Sense::click());
    widgets::pointer(ui, &response);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label.to_string()));
    let hover_t = motion::hover_fade(ui, id.with("hover"), response.hovered());
    let focus_t = motion::hover_fade(ui, id.with("focus"), response.has_focus());
    let t = hover_t.max(focus_t);
    let radius = (rect.width() * 0.5).round().clamp(0.0, 255.0) as u8;
    let corner = CornerRadius::same(radius);
    if t > 0.01 {
        ui.painter().rect_filled(rect, corner, p.fade(p.hover, t));
    }
    let border = p.mix(p.edge_color(), p.edge_strong(), t);
    ui.painter().rect_stroke(
        rect,
        corner,
        Stroke::new(theme::HAIRLINE, border),
        StrokeKind::Inside,
    );
    let color = p.mix(p.fg_muted, p.fg, t);
    icons::paint(
        ui,
        icon,
        Rect::from_center_size(rect.center(), Vec2::splat(16.0)),
        color,
    );
    if response.has_focus() {
        widgets::focus_ring(ui, rect, radius, p);
    }
    let response = response.on_hover_text(label);
    response.clicked()
}

fn tour_primary_button(
    ui: &mut Ui,
    rect: Rect,
    label: &str,
    icon: Icon,
    p: &Palette,
) -> egui::Response {
    let response = ui.interact(rect, primary_id(), Sense::click());
    widgets::pointer(ui, &response);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label.to_string()));
    let hover_t = motion::hover_fade(ui, response.id.with("hover"), response.hovered());
    let press_t = motion::hover_fade(
        ui,
        response.id.with("press"),
        response.is_pointer_button_down_on(),
    );
    let focus_t = motion::hover_fade(ui, response.id.with("focus"), response.has_focus());
    let fill = if press_t > 0.5 {
        p.primary_active
    } else {
        p.mix(p.primary, p.primary_hover, hover_t.max(focus_t * 0.5))
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(theme::radius::XL), fill);
    if focus_t > 0.01 {
        widgets::focus_ring(ui, rect, theme::radius::XL, p);
    }
    let galley =
        ui.painter()
            .layout_no_wrap(label.to_string(), theme::font_semibold(14.0), p.on_primary);
    let gap = 9.0;
    let icon_size = 16.0;
    let total = galley.size().x + gap + icon_size;
    let start_x = rect.center().x - total * 0.5;
    let pos = Pos2::new(start_x, rect.center().y - galley.size().y * 0.5);
    ui.painter().galley(pos, galley.clone(), p.on_primary);
    icons::paint(
        ui,
        icon,
        Rect::from_center_size(
            Pos2::new(
                start_x + galley.size().x + gap + icon_size * 0.5,
                rect.center().y,
            ),
            Vec2::splat(icon_size),
        ),
        p.on_primary,
    );
    response
}

fn tour_primary_width(ui: &Ui, label: &str, p: &Palette) -> f32 {
    let galley =
        ui.painter()
            .layout_no_wrap(label.to_string(), theme::font_semibold(14.0), p.on_primary);
    galley.size().x + 9.0 + 16.0 + 20.0 * 2.0
}

fn paint_footer(
    ui: &mut Ui,
    card: Rect,
    slide_list: &[Slide],
    index: usize,
    p: &Palette,
    compact: bool,
    pending: &mut Option<TourAction>,
    state: &mut State,
    now: f64,
) {
    let footer_h = if compact { FOOTER_H_COMPACT } else { FOOTER_H };
    let footer = Rect::from_min_size(
        Pos2::new(card.left(), card.bottom() - footer_h),
        Vec2::new(card.width(), footer_h),
    );
    let cy = footer.center().y;
    ui.painter().hline(
        card.left()..=card.right(),
        footer.top() + 0.5,
        Stroke::new(theme::HAIRLINE, p.edge_muted()),
    );

    // Back (circular outline), hidden on the first slide.
    if index > 0 {
        let d = 36.0;
        let left = card.left() + if compact { 20.0 } else { 28.0 };
        let circle = Rect::from_min_size(Pos2::new(left, cy - d * 0.5), Vec2::splat(d));
        if tour_circle_button(ui, circle, Icon::ChevronLeft, "Back", p) {
            state.index = prev_index(index);
            state.slide_changed_at = now;
        }
    }

    // Progress dots, centered.
    let total = slide_list.len();
    let slot_w = 28.0;
    let slot_gap = 2.0;
    let dots_w = total as f32 * slot_w + total.saturating_sub(1) as f32 * slot_gap;
    let mut x = card.center().x - dots_w * 0.5;
    for (i, slide) in slide_list.iter().enumerate() {
        let current = i == index;
        let slot = Rect::from_min_size(Pos2::new(x, cy - 14.0), Vec2::new(slot_w, 28.0));
        let id = Id::unique(("tour/dot", i));
        let response = ui.interact(slot, id, Sense::click());
        widgets::pointer(ui, &response);
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::Role::Button, true, current, slide.title)
        });
        let hovered = motion::hover_fade(ui, id.with("hover"), response.hovered());
        let (w, h) = if current { (28.0, 3.5) } else { (10.0, 3.5) };
        let color = if current {
            p.primary
        } else if response.has_focus() {
            p.fg_muted
        } else {
            p.mix(p.fade(p.fg, 0.20), p.fade(p.fg, 0.55), hovered)
        };
        let bar = Rect::from_center_size(slot.center(), Vec2::new(w, h));
        ui.painter().rect_filled(bar, CornerRadius::same(2), color);
        if response.has_focus() {
            widgets::focus_ring(
                ui,
                Rect::from_center_size(slot.center(), Vec2::new(20.0, 20.0)),
                theme::radius::SM,
                p,
            );
        }
        if response.clicked() {
            state.index = i;
            state.slide_changed_at = now;
        }
        x += slot_w + slot_gap;
    }

    // Primary action, right aligned.
    let last = index + 1 >= total;
    let label = continue_label(last);
    let icon = if last {
        Icon::FolderPlus
    } else {
        Icon::ChevronRight
    };
    let btn_h = if compact { 38.0 } else { 40.0 };
    let btn_w = tour_primary_width(ui, label, p);
    let right = card.right() - if compact { 20.0 } else { 28.0 };
    let btn_rect = Rect::from_min_size(
        Pos2::new(right - btn_w, cy - btn_h * 0.5),
        Vec2::new(btn_w, btn_h),
    );
    let response = tour_primary_button(ui, btn_rect, label, icon, p);
    if state.pending_focus {
        response.request_focus();
        state.pending_focus = false;
    }
    if response.clicked() {
        *pending = Some(if last {
            TourAction::Finish
        } else {
            TourAction::Advance
        });
    }

    // AccessKit-only step status (kept off-screen visually).
    let step = step_label(index, total);
    let step_response = ui.interact(
        Rect::from_min_size(
            Pos2::new(card.center().x, footer.bottom() - 1.0),
            Vec2::ZERO,
        ),
        Id::unique("tour/step-status"),
        Sense::hover(),
    );
    step_response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Status, true, step.clone()));
}

// ---------------------------------------------------------------------------
// Preview scenes
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PreviewMode {
    /// Whole 440x400 reference canvas fitted into the card.
    Full,
    /// Horizontal band of the canvas that fills a wide, short card.
    Band,
}

struct View {
    ox: f32,
    oy: f32,
    scale: f32,
    ref_top: f32,
}

impl View {
    fn new(rect: Rect, mode: PreviewMode, focal: f32) -> Self {
        match mode {
            PreviewMode::Full => {
                let scale = (rect.width() / PREVIEW_REF_W)
                    .min(rect.height() / PREVIEW_REF_H)
                    .max(0.01);
                let ox = rect.center().x - PREVIEW_REF_W * 0.5 * scale;
                let oy = rect.center().y - PREVIEW_REF_H * 0.5 * scale;
                Self {
                    ox,
                    oy,
                    scale,
                    ref_top: 0.0,
                }
            }
            PreviewMode::Band => {
                let inner = rect.shrink2(Vec2::new(PREVIEW_BAND_INSET, 0.0));
                let scale = (inner.width() / PREVIEW_REF_W).max(0.01);
                let visible_h = inner.height() / scale;
                if visible_h >= PREVIEW_REF_H {
                    let oy = inner.center().y - PREVIEW_REF_H * 0.5 * scale;
                    Self {
                        ox: inner.left(),
                        oy,
                        scale,
                        ref_top: 0.0,
                    }
                } else {
                    let top = band_ref_top(inner.size(), focal);
                    Self {
                        ox: inner.left(),
                        oy: inner.top(),
                        scale,
                        ref_top: top,
                    }
                }
            }
        }
    }

    fn x(&self, x: f32) -> f32 {
        self.ox + x * self.scale
    }

    fn y(&self, y: f32) -> f32 {
        self.oy + (y - self.ref_top) * self.scale
    }

    fn p(&self, x: f32, y: f32) -> Pos2 {
        Pos2::new(self.x(x), self.y(y))
    }

    fn r(&self, x: f32, y: f32, w: f32, h: f32) -> Rect {
        Rect::from_min_size(self.p(x, y), Vec2::new(w * self.scale, h * self.scale))
    }

    fn len(&self, value: f32) -> f32 {
        value * self.scale
    }

    fn font_size(&self, size: f32) -> f32 {
        (size * self.scale).max(1.0)
    }
}

fn rad(v: &View, radius: f32) -> CornerRadius {
    CornerRadius::same((radius * v.scale).round().clamp(0.0, 255.0) as u8)
}

fn hairline(p: &Palette) -> Color32 {
    p.fade(p.fg, 0.12)
}

fn hairline_soft(p: &Palette) -> Color32 {
    p.fade(p.fg, 0.07)
}

fn vf(v: &View, size: f32) -> FontId {
    theme::font(v.font_size(size))
}

fn vfm(v: &View, size: f32) -> FontId {
    theme::font_medium(v.font_size(size))
}

fn vfs(v: &View, size: f32) -> FontId {
    theme::font_semibold(v.font_size(size))
}

fn vfmono(v: &View, size: f32) -> FontId {
    FontId::new(v.font_size(size), FontFamily::Monospace)
}

fn vicon(ui: &Ui, v: &View, glyph: Icon, cx: f32, cy: f32, size: f32, color: Color32) {
    icons::paint(
        ui,
        glyph,
        Rect::from_center_size(v.p(cx, cy), Vec2::splat(v.len(size))),
        color,
    );
}

fn vtext(
    painter: &egui::Painter,
    v: &View,
    x: f32,
    y: f32,
    align: Align2,
    text: &str,
    font: FontId,
    color: Color32,
) {
    painter.text(v.p(x, y), align, text, font, color);
}

fn cap_first(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

fn provider_color(provider: &str, p: &Palette) -> Color32 {
    let colors = [p.primary, p.blue, p.purple, p.green, p.coral, p.red];
    let sum: usize = provider.bytes().map(|byte| byte as usize).sum();
    colors[sum % colors.len()]
}

fn badge_initial(name: &str) -> String {
    name.chars()
        .find(|ch| ch.is_ascii_alphanumeric())
        .map(|ch| ch.to_ascii_uppercase().to_string())
        .unwrap_or_else(|| "M".to_string())
}

fn model_rows(data: &PreviewData) -> Vec<(String, String)> {
    const FALLBACK: [(&str, &str); 4] = [
        ("fast-model", "provider"),
        ("reasoning-model", "provider"),
        ("vision-model", "provider"),
        ("local-model", "local"),
    ];
    let mut rows: Vec<(String, String)> = data.models.iter().take(4).cloned().collect();
    if rows.is_empty() {
        rows.push(("opencode/zen".to_string(), "opencode".to_string()));
    }
    for (name, provider) in FALLBACK {
        if rows.len() >= 4 {
            break;
        }
        if rows.iter().any(|(existing, _)| existing == name) {
            continue;
        }
        rows.push((name.to_string(), provider.to_string()));
    }
    rows
}

fn paint_preview(
    ui: &mut Ui,
    rect: Rect,
    slide: &Slide,
    p: &Palette,
    data: &PreviewData,
    mode: PreviewMode,
) {
    let response = ui.interact(
        rect,
        Id::unique(("tour/preview", slide.title)),
        Sense::hover(),
    );
    let name = format!("Preview: {}", slide.title);
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, name.clone()));
    let painter = ui.painter().clone();
    let corner = CornerRadius::same(PREVIEW_RADIUS.round() as u8);
    let shadow = Shadow {
        offset: [0, 18],
        blur: 40,
        spread: 0,
        color: p.fade(p.shadow, 0.55),
    };
    painter.add(shadow.as_shape(rect, corner));
    painter.rect_filled(rect, corner, p.bg_soft);
    let focal = match slide.kind {
        SlideKind::Welcome => 196.0,
        SlideKind::Models => 100.0,
        SlideKind::Sessions => 196.0,
        SlideKind::Review => 168.0,
        SlideKind::Machines => 234.0,
        SlideKind::Project => 180.0,
    };
    let view = View::new(rect, mode, focal);
    ui.scope_builder(
        UiBuilder::new()
            .max_rect(rect)
            .layout(Layout::top_down(Align::Min)),
        |ui| {
            // Scenes (and cropped compact bands) must stay inside the card.
            ui.set_clip_rect(ui.clip_rect().intersect(rect));
            match slide.kind {
                SlideKind::Welcome => scene_welcome(ui, &view, p, data),
                SlideKind::Models => scene_models(ui, &view, p, data),
                SlideKind::Sessions => scene_sessions(ui, &view, p, data),
                SlideKind::Review => scene_review(ui, &view, p, data),
                SlideKind::Machines => scene_machines(ui, &view, p, data),
                SlideKind::Project => scene_project(ui, &view, p, data),
            }
        },
    );
    // Restore the rounded outline on top of the clipped scene.
    painter.rect_stroke(
        rect,
        corner,
        Stroke::new(theme::HAIRLINE, hairline(p)),
        StrokeKind::Inside,
    );
}

fn scene_welcome(ui: &mut Ui, v: &View, p: &Palette, _data: &PreviewData) {
    let painter = ui.painter().clone();
    let (cx, cy) = (220.0, 196.0);
    for (radius, alpha) in [
        (196.0, 0.035),
        (162.0, 0.05),
        (128.0, 0.065),
        (98.0, 0.085),
        (70.0, 0.11),
    ] {
        painter.circle_filled(v.p(cx, cy), v.len(radius), p.fade(p.primary, alpha));
    }
    for (radius, alpha, width) in [(154.0, 0.20, 1.2), (118.0, 0.34, 1.4), (84.0, 0.55, 1.6)] {
        painter.circle_stroke(
            v.p(cx, cy),
            v.len(radius),
            Stroke::new(v.len(width), p.fade(p.primary_text, alpha)),
        );
    }
    // Dotted orbit.
    for step in 0..56 {
        let angle = step as f32 / 56.0 * std::f32::consts::TAU;
        let (px, py) = (cx + 168.0 * angle.cos(), cy + 168.0 * angle.sin());
        let major = step % 7 == 0;
        painter.circle_filled(
            v.p(px, py),
            v.len(if major { 2.3 } else { 1.15 }),
            if major {
                p.fade(p.primary_text, 0.85)
            } else {
                p.fade(p.fg, 0.24)
            },
        );
    }
    // Two sweeping arcs around the logo.
    let arcs = [
        (
            -168.0_f32,
            -78.0_f32,
            136.0_f32,
            p.fade(p.primary_text, 0.6),
        ),
        (12.0, 102.0, 136.0, p.fade(p.mix(p.blue, p.fg, 0.25), 0.55)),
    ];
    for (start, end, radius, color) in arcs {
        let mut points = Vec::with_capacity(33);
        for i in 0..=32 {
            let t = i as f32 / 32.0;
            let angle = (start + (end - start) * t).to_radians();
            points.push(v.p(cx + radius * angle.cos(), cy + radius * angle.sin()));
        }
        painter.add(egui::Shape::line(points, Stroke::new(v.len(1.8), color)));
    }
    // Orbiting bodies.
    let bodies = [
        (-38.0_f32, 118.0_f32, 4.0_f32, p.primary_text),
        (142.0, 154.0, 3.0, p.fg_muted),
        (206.0, 118.0, 2.6, p.primary_text),
        (62.0, 168.0, 2.6, p.fade(p.fg, 0.55)),
        (248.0, 168.0, 2.2, p.fade(p.fg, 0.45)),
    ];
    for (angle, radius, size, color) in bodies {
        let angle = angle.to_radians();
        painter.circle_filled(
            v.p(cx + radius * angle.cos(), cy + radius * angle.sin()),
            v.len(size),
            color,
        );
    }
    // Spark accents.
    vicon(
        ui,
        v,
        Icon::Spark,
        330.0,
        96.0,
        20.0,
        p.fade(p.primary_text, 0.95),
    );
    vicon(
        ui,
        v,
        Icon::Spark,
        106.0,
        286.0,
        14.0,
        p.fade(p.primary_text, 0.6),
    );
    vicon(
        ui,
        v,
        Icon::Spark,
        340.0,
        286.0,
        12.0,
        p.fade(p.fg_muted, 0.75),
    );
    for (x, y, s, color) in [
        (92.0, 118.0, 5.0, p.fade(p.fg, 0.32)),
        (356.0, 210.0, 4.0, p.fade(p.primary_text, 0.55)),
        (274.0, 330.0, 4.5, p.fade(p.fg, 0.30)),
    ] {
        let center = v.p(x, y);
        let half = v.len(s);
        let stroke = Stroke::new(v.len(1.2), color);
        painter.line_segment(
            [center - Vec2::new(half, 0.0), center + Vec2::new(half, 0.0)],
            stroke,
        );
        painter.line_segment(
            [center - Vec2::new(0.0, half), center + Vec2::new(0.0, half)],
            stroke,
        );
    }
    // Calm disc + large logo mark.
    painter.circle_filled(v.p(cx, cy), v.len(60.0), p.fade(p.bg, 0.82));
    painter.circle_stroke(
        v.p(cx, cy),
        v.len(60.0),
        Stroke::new(v.len(1.0), p.fade(p.primary_text, 0.4)),
    );
    logo::paint(
        &painter,
        Rect::from_center_size(v.p(cx, cy), Vec2::splat(v.len(88.0))),
        p.primary,
    );
}

fn scene_models(ui: &mut Ui, v: &View, p: &Palette, data: &PreviewData) {
    let painter = ui.painter().clone();
    let panel = v.r(22.0, 20.0, 396.0, 358.0);
    let shadow = Shadow {
        offset: [0, 14],
        blur: 30,
        spread: 0,
        color: p.fade(p.shadow, 0.7),
    };
    painter.add(shadow.as_shape(panel, rad(v, 18.0)));
    painter.rect_filled(panel, rad(v, 18.0), p.card);
    painter.rect_stroke(
        panel,
        rad(v, 18.0),
        Stroke::new(v.len(1.0), hairline(p)),
        StrokeKind::Inside,
    );

    // Search field.
    let search = v.r(38.0, 40.0, 232.0, 34.0);
    painter.rect_filled(search, rad(v, 9.0), p.bg);
    painter.rect_stroke(
        search,
        rad(v, 9.0),
        Stroke::new(v.len(1.0), hairline_soft(p)),
        StrokeKind::Inside,
    );
    vicon(ui, v, Icon::Search, 56.0, 57.0, 14.0, p.fg_faint);
    vtext(
        &painter,
        v,
        72.0,
        57.0,
        Align2::LEFT_CENTER,
        "Search models",
        vf(v, 12.5),
        p.fg_faint,
    );

    // Add provider button.
    let add = v.r(276.0, 40.0, 128.0, 34.0);
    painter.rect_filled(add, rad(v, 9.0), p.tag_bg);
    painter.rect_stroke(
        add,
        rad(v, 9.0),
        Stroke::new(v.len(1.0), hairline(p)),
        StrokeKind::Inside,
    );
    vicon(ui, v, Icon::Plus, 290.0, 57.0, 12.0, p.fg_muted);
    vtext(
        &painter,
        v,
        301.0,
        57.0,
        Align2::LEFT_CENTER,
        "Add new provider",
        vfm(v, 11.5),
        p.fg,
    );

    let rows = model_rows(data);
    let selected = &rows[0];
    let selected_color = provider_color(&selected.1, p);
    vtext(
        &painter,
        v,
        40.0,
        92.0,
        Align2::LEFT_CENTER,
        "Favorites",
        vfs(v, 11.5),
        p.fg_faint,
    );

    // Selected row.
    let row = v.r(32.0, 104.0, 376.0, 50.0);
    painter.rect_filled(row, rad(v, 11.0), p.accent_soft);
    painter.rect_stroke(
        row,
        rad(v, 11.0),
        Stroke::new(v.len(1.0), p.accent_border),
        StrokeKind::Inside,
    );
    let badge = v.r(44.0, 115.0, 28.0, 28.0);
    painter.rect_filled(badge, rad(v, 8.0), selected_color);
    vtext(
        &painter,
        v,
        badge.center().x,
        badge.center().y,
        Align2::CENTER_CENTER,
        &badge_initial(&selected.1),
        vfs(v, 13.5),
        p.bg,
    );
    vtext(
        &painter,
        v,
        82.0,
        122.0,
        Align2::LEFT_CENTER,
        &truncate_text(&selected.0, v.len(260.0), v.font_size(13.5)),
        vfm(v, 13.5),
        p.fg,
    );
    vtext(
        &painter,
        v,
        82.0,
        139.0,
        Align2::LEFT_CENTER,
        &cap_first(&selected.1),
        vf(v, 11.0),
        p.fg_faint,
    );
    vicon(ui, v, Icon::Check, 386.0, 129.0, 15.0, p.primary_text);

    // Recent rows.
    vtext(
        &painter,
        v,
        40.0,
        176.0,
        Align2::LEFT_CENTER,
        "Recent",
        vfs(v, 11.5),
        p.fg_faint,
    );
    for (i, (name, provider)) in rows.iter().skip(1).take(3).enumerate() {
        let y = 186.0 + i as f32 * 50.0;
        let row = v.r(32.0, y, 376.0, 44.0);
        painter.rect_filled(row, rad(v, 10.0), p.bg_soft);
        painter.rect_stroke(
            row,
            rad(v, 10.0),
            Stroke::new(v.len(1.0), hairline_soft(p)),
            StrokeKind::Inside,
        );
        let badge = v.r(44.0, y + 10.0, 24.0, 24.0);
        let color = provider_color(provider, p);
        painter.rect_filled(badge, rad(v, 7.0), p.mix(color, p.card, 0.2));
        vtext(
            &painter,
            v,
            badge.center().x,
            badge.center().y,
            Align2::CENTER_CENTER,
            &badge_initial(provider),
            vfs(v, 12.0),
            p.bg,
        );
        vtext(
            &painter,
            v,
            78.0,
            y + 15.0,
            Align2::LEFT_CENTER,
            &truncate_text(name, v.len(270.0), v.font_size(12.5)),
            vfm(v, 12.5),
            p.fg,
        );
        vtext(
            &painter,
            v,
            78.0,
            y + 30.0,
            Align2::LEFT_CENTER,
            &cap_first(provider),
            vf(v, 11.0),
            p.fg_faint,
        );
    }
    vtext(
        &painter,
        v,
        220.0,
        354.0,
        Align2::CENTER_CENTER,
        "↑↓ navigate   ← → thinking",
        vfm(v, 11.5),
        p.fg_faint,
    );
}

fn scene_sessions(ui: &mut Ui, v: &View, p: &Palette, _data: &PreviewData) {
    let painter = ui.painter().clone();
    vicon(ui, v, Icon::Bot, 34.0, 40.0, 16.0, p.fg_muted);
    vtext(
        &painter,
        v,
        52.0,
        40.0,
        Align2::LEFT_CENTER,
        "Make uploads reliable",
        vfs(v, 14.0),
        p.fg,
    );
    vtext(
        &painter,
        v,
        414.0,
        40.0,
        Align2::RIGHT_CENTER,
        "acme/web",
        vfm(v, 11.5),
        p.fg_faint,
    );
    painter.hline(
        v.x(24.0)..=v.x(416.0),
        v.y(62.0),
        Stroke::new(v.len(1.0), hairline_soft(p)),
    );

    // User bubble, right aligned.
    let bubble_w = 274.0;
    let bubble_text = "Make uploads reliable, even on a bad connection or after a restart.";
    let galley = painter.layout(
        bubble_text.to_string(),
        vfm(v, 12.5),
        p.fg,
        v.len(bubble_w - 24.0),
    );
    let text_h = galley.size().y / v.scale;
    let bubble_top = 78.0;
    let bubble = v.r(416.0 - bubble_w, bubble_top, bubble_w, text_h + 22.0);
    let bubble_radius = CornerRadius {
        nw: (14.0 * v.scale).round() as u8,
        ne: (14.0 * v.scale).round() as u8,
        sw: (14.0 * v.scale).round() as u8,
        se: (5.0 * v.scale).round() as u8,
    };
    painter.rect_filled(bubble, bubble_radius, p.user_bg);
    painter.rect_stroke(
        bubble,
        bubble_radius,
        Stroke::new(v.len(1.0), p.fade(p.primary, 0.22)),
        StrokeKind::Inside,
    );
    painter.galley(
        v.p(416.0 - bubble_w + 12.0, bubble_top + 11.0),
        galley,
        p.fg,
    );

    // Assistant summary card.
    let card_x = 20.0;
    let card_w = 352.0;
    let card_pad = 14.0;
    let mut y = bubble_top + text_h + 22.0 + 12.0;
    let summary = "Uploads resume from the last confirmed chunk, retry with backoff, and survive a reload or a dropped connection.";
    let body = painter.layout(
        summary.to_string(),
        vf(v, 12.5),
        p.fg_muted,
        v.len(card_w - card_pad * 2.0),
    );
    let body_h = body.size().y / v.scale;
    let header_h = 18.0;
    let card_h = card_pad + header_h + 8.0 + body_h + card_pad;
    let card = v.r(card_x, y, card_w, card_h);
    let shadow = Shadow {
        offset: [0, 8],
        blur: 22,
        spread: 0,
        color: p.fade(p.shadow, 0.45),
    };
    painter.add(shadow.as_shape(card, rad(v, 14.0)));
    painter.rect_filled(card, rad(v, 14.0), p.card);
    painter.rect_stroke(
        card,
        rad(v, 14.0),
        Stroke::new(v.len(1.0), hairline(p)),
        StrokeKind::Inside,
    );
    let head_y = y + card_pad + header_h * 0.5;
    logo::paint(
        &painter,
        Rect::from_center_size(
            v.p(card_x + card_pad + 7.0, head_y),
            Vec2::splat(v.len(14.0)),
        ),
        p.primary,
    );
    let head = painter.layout_no_wrap("Summary".to_string(), vfm(v, 12.5), p.fg);
    let head_x = card_x + card_pad + 20.0;
    let head_w = head.size().x / v.scale;
    let head_h = head.size().y / v.scale;
    let head_galley = head;
    let head_pos = v.p(head_x, head_y - head_h * 0.5);
    painter.galley(head_pos, head_galley, p.fg);
    vtext(
        &painter,
        v,
        head_x + head_w + 6.0,
        head_y,
        Align2::LEFT_CENTER,
        "· just now",
        vf(v, 11.5),
        p.fg_faint,
    );
    painter.galley(
        v.p(card_x + card_pad, y + card_pad + header_h + 8.0),
        body,
        p.fg_muted,
    );
    y += card_h;

    // "Now" checklist.
    let now_y = y + 20.0;
    vtext(
        &painter,
        v,
        24.0,
        now_y,
        Align2::LEFT_CENTER,
        "Now",
        vfs(v, 12.0),
        p.fg_faint,
    );
    let rows = [
        (
            "Resume interrupted uploads",
            "Retry queue · 2 pending",
            false,
        ),
        ("Add a reconnect test", "Tests · 1 check", true),
    ];
    let mut row_y = now_y + 16.0;
    for (title, subtitle, active) in rows {
        let row = v.r(20.0, row_y, 396.0, 44.0);
        painter.rect_filled(row, rad(v, 11.0), p.card);
        painter.rect_stroke(
            row,
            rad(v, 11.0),
            Stroke::new(v.len(1.0), hairline(p)),
            StrokeKind::Inside,
        );
        let cy = row_y + 22.0;
        vicon(
            ui,
            v,
            if active {
                Icon::CircleDot
            } else {
                Icon::Circle
            },
            40.0,
            cy,
            17.0,
            if active { p.primary_text } else { p.fg_faint },
        );
        vtext(
            &painter,
            v,
            62.0,
            cy - 8.0,
            Align2::LEFT_CENTER,
            title,
            vfm(v, 12.5),
            p.fg,
        );
        vtext(
            &painter,
            v,
            62.0,
            cy + 9.0,
            Align2::LEFT_CENTER,
            subtitle,
            vf(v, 11.0),
            p.fg_faint,
        );
        vicon(ui, v, Icon::ChevronRight, 398.0, cy, 14.0, p.fg_faint);
        row_y += 44.0 + 8.0;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum DiffKind {
    Context,
    Added,
    Removed,
}

/// Eight diff rows of syntax-coloured bars (width in reference px, token id).
const DIFF_ROWS: [&[(f32, u8)]; 8] = [
    &[(46.0, 4), (30.0, 1), (64.0, 3), (14.0, 4)],
    &[(36.0, 1), (58.0, 3), (44.0, 5), (26.0, 4), (78.0, 2)],
    &[(24.0, 4), (74.0, 0), (52.0, 3), (86.0, 1), (18.0, 4)],
    &[(40.0, 5), (68.0, 3), (22.0, 4), (92.0, 1)],
    &[(58.0, 3), (82.0, 1), (36.0, 4), (66.0, 2)],
    &[(30.0, 4), (62.0, 3), (84.0, 0), (20.0, 4)],
    &[(42.0, 0), (78.0, 1), (48.0, 5), (64.0, 3)],
    &[(34.0, 4), (88.0, 2), (54.0, 1), (30.0, 4), (56.0, 3)],
];

fn diff_token_color(token: u8, p: &Palette) -> Color32 {
    match token {
        0 => p.mix(p.purple, p.fg, 0.28),
        1 => p.mix(p.blue, p.fg, 0.24),
        2 => p.mix(p.green, p.fg, 0.24),
        3 => p.fade(p.fg, 0.55),
        4 => p.fade(p.fg_muted, 0.75),
        _ => p.mix(p.primary_text, p.fg, 0.24),
    }
}

fn scene_review(ui: &mut Ui, v: &View, p: &Palette, _data: &PreviewData) {
    let painter = ui.painter().clone();
    let panel = v.r(14.0, 14.0, 412.0, 372.0);
    let shadow = Shadow {
        offset: [0, 14],
        blur: 30,
        spread: 0,
        color: p.fade(p.shadow, 0.55),
    };
    painter.add(shadow.as_shape(panel, rad(v, 16.0)));
    painter.rect_filled(panel, rad(v, 16.0), p.bg);
    painter.rect_stroke(
        panel,
        rad(v, 16.0),
        Stroke::new(v.len(1.0), hairline(p)),
        StrokeKind::Inside,
    );

    // Slim icon rail.
    let rail = v.r(26.0, 26.0, 38.0, 348.0);
    painter.rect_filled(rail, rad(v, 12.0), p.card);
    painter.rect_stroke(
        rail,
        rad(v, 12.0),
        Stroke::new(v.len(1.0), hairline_soft(p)),
        StrokeKind::Inside,
    );
    for (i, glyph) in [Icon::Diff, Icon::Branch, Icon::File, Icon::Terminal]
        .into_iter()
        .enumerate()
    {
        let cy = 46.0 + i as f32 * 36.0;
        let active = i == 0;
        if active {
            let pill = v.r(31.0, cy - 14.0, 28.0, 28.0);
            painter.rect_filled(pill, rad(v, 8.0), p.accent_soft);
        }
        vicon(
            ui,
            v,
            glyph,
            45.0,
            cy,
            16.0,
            if active { p.primary_text } else { p.fg_muted },
        );
    }

    // File header.
    vtext(
        &painter,
        v,
        76.0,
        40.0,
        Align2::LEFT_CENTER,
        "src/upload/retry.rs",
        vfmono(v, 12.5),
        p.fg,
    );
    let mut chip_right = 412.0;
    let chips = [
        ("Reviewed 2/3", p.tag_bg, p.fg_muted),
        ("−6", p.diff_removed_bg, p.diff_removed),
        ("+24", p.diff_added_bg, p.diff_added),
    ];
    for (text, bg, fg) in chips {
        let galley = painter.layout_no_wrap(text.to_string(), vfm(v, 11.0), fg);
        let w = galley.size().x / v.scale + 16.0;
        let chip = v.r(chip_right - w, 29.0, w, 22.0);
        painter.rect_filled(chip, rad(v, 7.0), bg);
        let pos = Pos2::new(
            chip.center().x - galley.size().x * 0.5,
            chip.center().y - galley.size().y * 0.5,
        );
        painter.galley(pos, galley, fg);
        chip_right -= w + 6.0;
    }

    // Diff card.
    let card = v.r(72.0, 68.0, 340.0, 268.0);
    painter.rect_filled(card, rad(v, 12.0), p.card);
    painter.rect_stroke(
        card,
        rad(v, 12.0),
        Stroke::new(v.len(1.0), hairline(p)),
        StrokeKind::Inside,
    );
    vtext(
        &painter,
        v,
        84.0,
        86.0,
        Align2::LEFT_CENTER,
        "@@ -41,8 +41,10 @@",
        vfmono(v, 11.0),
        p.fg_faint,
    );
    let kinds = [
        DiffKind::Context,
        DiffKind::Added,
        DiffKind::Added,
        DiffKind::Context,
        DiffKind::Removed,
        DiffKind::Context,
        DiffKind::Added,
        DiffKind::Added,
    ];
    let lines = [41_u32, 42, 43, 44, 44, 45, 46, 47];
    for (i, (kind, segments)) in kinds.into_iter().zip(DIFF_ROWS).enumerate() {
        let y = 100.0 + i as f32 * 28.0;
        let row = v.r(80.0, y, 324.0, 24.0);
        let (bg, sign, sign_color) = match kind {
            DiffKind::Added => (Some(p.diff_added_bg), "+", p.diff_added),
            DiffKind::Removed => (Some(p.diff_removed_bg), "−", p.diff_removed),
            DiffKind::Context => (None, " ", p.fg_faint),
        };
        if let Some(bg) = bg {
            painter.rect_filled(row, rad(v, 5.0), bg);
        }
        let cy = y + 12.0;
        vtext(
            &painter,
            v,
            102.0,
            cy,
            Align2::RIGHT_CENTER,
            &lines[i].to_string(),
            vfmono(v, 10.5),
            p.fg_faint,
        );
        if kind != DiffKind::Context {
            vtext(
                &painter,
                v,
                112.0,
                cy,
                Align2::CENTER_CENTER,
                sign,
                vfmono(v, 11.5),
                sign_color,
            );
        }
        let mut bx = 124.0;
        for (width, token) in segments {
            let bar_w = width * 0.86;
            if bx + bar_w > 394.0 {
                let clipped = (394.0 - bx).max(10.0);
                painter.rect_filled(
                    v.r(bx, cy - 2.5, clipped, 5.0),
                    rad(v, 2.5),
                    diff_token_color(*token, p),
                );
                break;
            }
            painter.rect_filled(
                v.r(bx, cy - 2.5, bar_w, 5.0),
                rad(v, 2.5),
                diff_token_color(*token, p),
            );
            bx += bar_w + 6.0;
        }
    }

    // Footer status.
    vicon(ui, v, Icon::CircleCheck, 86.0, 358.0, 14.0, p.success_text);
    vtext(
        &painter,
        v,
        102.0,
        358.0,
        Align2::LEFT_CENTER,
        "2 of 3 files reviewed",
        vfm(v, 11.5),
        p.fg_faint,
    );
}

fn dashed_rect_outline(
    painter: &egui::Painter,
    rect: Rect,
    corner: f32,
    color: Color32,
    width: f32,
    dash: f32,
    gap: f32,
) {
    let dash_line = |from: Pos2, to: Pos2| {
        let delta = to - from;
        let length = delta.length();
        if length <= f32::EPSILON {
            return;
        }
        let dir = delta / length;
        let mut offset = 0.0;
        while offset < length {
            let end = (offset + dash).min(length);
            painter.line_segment(
                [from + dir * offset, from + dir * end],
                Stroke::new(width, color),
            );
            offset += dash + gap;
        }
    };
    let top = rect.top() + width * 0.5;
    let bottom = rect.bottom() - width * 0.5;
    let left = rect.left() + width * 0.5;
    let right = rect.right() - width * 0.5;
    dash_line(
        Pos2::new(left + corner, top),
        Pos2::new(right - corner, top),
    );
    dash_line(
        Pos2::new(left + corner, bottom),
        Pos2::new(right - corner, bottom),
    );
    dash_line(
        Pos2::new(left, top + corner),
        Pos2::new(left, bottom - corner),
    );
    dash_line(
        Pos2::new(right, top + corner),
        Pos2::new(right, bottom - corner),
    );
}

fn scene_machines(ui: &mut Ui, v: &View, p: &Palette, data: &PreviewData) {
    let painter = ui.painter().clone();
    vtext(
        &painter,
        v,
        26.0,
        44.0,
        Align2::LEFT_CENTER,
        "Connections",
        vfs(v, 15.0),
        p.fg,
    );
    vtext(
        &painter,
        v,
        414.0,
        45.0,
        Align2::RIGHT_CENTER,
        "Settings → General",
        vfm(v, 11.5),
        p.fg_faint,
    );
    painter.hline(
        v.x(24.0)..=v.x(416.0),
        v.y(68.0),
        Stroke::new(v.len(1.0), hairline_soft(p)),
    );

    let mut servers: Vec<(String, bool)> = data.servers.iter().take(2).cloned().collect();
    servers.truncate(2);
    let has_servers = !servers.is_empty();
    let rows = 1 + if has_servers { servers.len() } else { 1 };
    let row_h = 64.0;
    let gap = 12.0;
    let total = rows as f32 * row_h + (rows.saturating_sub(1)) as f32 * gap;
    let mut y = 84.0 + ((300.0 - total) * 0.32).max(0.0);

    // Local row.
    let draw_row = |painter: &egui::Painter,
                    y: f32,
                    glyph: Icon,
                    tile_fill: Color32,
                    tile_fg: Color32,
                    name: &str,
                    subtitle: &str,
                    chip: &str,
                    dot: bool| {
        let row = v.r(24.0, y, 392.0, row_h);
        painter.rect_filled(row, rad(v, 14.0), p.card);
        painter.rect_stroke(
            row,
            rad(v, 14.0),
            Stroke::new(v.len(1.0), hairline(p)),
            StrokeKind::Inside,
        );
        let cy = y + row_h * 0.5;
        let tile = v.r(38.0, y + 14.0, 36.0, 36.0);
        painter.rect_filled(tile, rad(v, 10.0), tile_fill);
        icons::paint(
            ui,
            glyph,
            Rect::from_center_size(tile.center(), Vec2::splat(v.len(18.0))),
            tile_fg,
        );
        let chip_galley = painter.layout_no_wrap(chip.to_string(), vfmono(v, 10.5), p.fg_muted);
        let chip_w = chip_galley.size().x / v.scale + 18.0;
        let chip_rect = v.r(24.0 + 392.0 - 14.0 - chip_w, cy - 11.0, chip_w, 22.0);
        painter.rect_filled(chip_rect, rad(v, 6.0), p.tag_bg);
        painter.rect_stroke(
            chip_rect,
            rad(v, 6.0),
            Stroke::new(v.len(1.0), hairline_soft(p)),
            StrokeKind::Inside,
        );
        let chip_pos = Pos2::new(
            chip_rect.center().x - chip_galley.size().x * 0.5,
            chip_rect.center().y - chip_galley.size().y * 0.5,
        );
        painter.galley(chip_pos, chip_galley, p.fg_muted);
        let mut text_right = 24.0 + 392.0 - 14.0 - chip_w - 12.0;
        if dot {
            let dot_center = v.p(text_right - 4.0, cy);
            painter.circle_filled(dot_center, v.len(7.0), p.fade(p.success_text, 0.18));
            painter.circle_filled(dot_center, v.len(3.2), p.success_text);
            text_right -= 16.0;
        }
        let name_max = text_right - 86.0;
        vtext(
            painter,
            v,
            86.0,
            cy - 9.0,
            Align2::LEFT_CENTER,
            &truncate_text(name, v.len(name_max), v.font_size(13.5)),
            vfm(v, 13.5),
            p.fg,
        );
        vtext(
            painter,
            v,
            86.0,
            cy + 9.0,
            Align2::LEFT_CENTER,
            subtitle,
            vf(v, 11.0),
            p.fg_faint,
        );
    };

    draw_row(
        &painter,
        y,
        Icon::Home,
        p.accent_soft,
        p.primary_text,
        "Local",
        "This computer",
        "Local",
        false,
    );
    y += row_h + gap;

    if has_servers {
        for (name, ssh) in &servers {
            draw_row(
                &painter,
                y,
                Icon::Server,
                p.tag_bg,
                p.fg_muted,
                name,
                if *ssh { "SSH machine" } else { "Saved server" },
                if *ssh { "SSH" } else { "Server" },
                true,
            );
            y += row_h + gap;
        }
    } else {
        // Dashed "Add a server…" row.
        let row = v.r(24.0, y, 392.0, row_h);
        painter.rect_filled(row, rad(v, 14.0), p.fade(p.fg, 0.02));
        dashed_rect_outline(
            &painter,
            row,
            v.len(12.0),
            p.fade(p.border_hover, 0.8),
            v.len(1.2),
            v.len(6.0),
            v.len(5.0),
        );
        let cy = y + row_h * 0.5;
        vicon(ui, v, Icon::Plus, 44.0, cy, 17.0, p.fg_muted);
        vtext(
            &painter,
            v,
            64.0,
            cy,
            Align2::LEFT_CENTER,
            "Add a server…",
            vfm(v, 13.0),
            p.fg_muted,
        );
    }
}

fn scene_project(ui: &mut Ui, v: &View, p: &Palette, data: &PreviewData) {
    let painter = ui.painter().clone();
    // Small logo above the heading.
    painter.circle_filled(v.p(220.0, 62.0), v.len(22.0), p.fade(p.primary, 0.10));
    logo::paint(
        &painter,
        Rect::from_center_size(v.p(220.0, 62.0), Vec2::splat(v.len(26.0))),
        p.primary,
    );
    vtext(
        &painter,
        v,
        220.0,
        104.0,
        Align2::CENTER_CENTER,
        "What are we working on?",
        vfs(v, 18.0),
        p.fg,
    );

    // Composer card.
    let card = v.r(34.0, 128.0, 372.0, 100.0);
    let shadow = Shadow {
        offset: [0, 10],
        blur: 26,
        spread: 0,
        color: p.fade(p.shadow, 0.55),
    };
    painter.add(shadow.as_shape(card, rad(v, 18.0)));
    painter.rect_filled(card, rad(v, 18.0), p.card);
    painter.rect_stroke(
        card,
        rad(v, 18.0),
        Stroke::new(v.len(1.0), hairline(p)),
        StrokeKind::Inside,
    );
    let placeholder = "Plan, build, or ask. @ to mention, $ for skills, / for commands";
    let galley = painter.layout(
        placeholder.to_string(),
        vf(v, 12.5),
        p.fg_faint,
        v.len(372.0 - 40.0),
    );
    painter.galley(v.p(54.0, 142.0), galley, p.fg_faint);

    // Composer footer: small circle buttons left, model/agent + mic + send right.
    let fy = 204.0;
    for (cx, glyph) in [(65.0, Icon::Plus), (93.0, Icon::Paperclip)] {
        let circle_rect = Rect::from_center_size(v.p(cx, fy), Vec2::splat(v.len(22.0)));
        painter.rect_filled(circle_rect, rad(v, 11.0), p.bg_soft);
        painter.rect_stroke(
            circle_rect,
            rad(v, 11.0),
            Stroke::new(v.len(1.0), hairline(p)),
            StrokeKind::Inside,
        );
        vicon(ui, v, glyph, cx, fy, 11.0, p.fg_muted);
    }
    let send_center = v.p(372.0, fy);
    painter.circle_filled(send_center, v.len(14.0), p.primary);
    vicon(ui, v, Icon::ArrowUp, 372.0, fy, 14.0, p.on_primary);
    vicon(ui, v, Icon::Mic, 338.0, fy, 15.0, p.fg_muted);
    vtext(
        &painter,
        v,
        322.0,
        fy,
        Align2::RIGHT_CENTER,
        "Build",
        vfm(v, 11.5),
        p.fg_muted,
    );
    let model_name = data
        .models
        .first()
        .map(|(name, _)| name.as_str())
        .unwrap_or("Default model");
    vtext(
        &painter,
        v,
        288.0,
        fy,
        Align2::RIGHT_CENTER,
        &truncate_text(model_name, v.len(96.0), v.font_size(11.5)),
        vfm(v, 11.5),
        p.fg_muted,
    );

    // Starter chips (2x2).
    let chips = [
        (Icon::Search, "Explore the codebase", p.primary_text),
        (Icon::CircleDot, "Debug an issue", p.mix(p.blue, p.fg, 0.15)),
        (Icon::Diff, "Review my changes", p.mix(p.green, p.fg, 0.12)),
        (
            Icon::Layers,
            "Start feature planning",
            p.mix(p.purple, p.fg, 0.15),
        ),
    ];
    let chip_w = 181.0;
    let chip_h = 40.0;
    for (i, (glyph, label, tint)) in chips.into_iter().enumerate() {
        let col = i % 2;
        let row = i / 2;
        let x = 34.0 + col as f32 * (chip_w + 10.0);
        let y = 244.0 + row as f32 * (chip_h + 8.0);
        let rect = v.r(x, y, chip_w, chip_h);
        painter.rect_filled(rect, rad(v, 12.0), p.card);
        painter.rect_stroke(
            rect,
            rad(v, 12.0),
            Stroke::new(v.len(1.0), hairline_soft(p)),
            StrokeKind::Inside,
        );
        vicon(ui, v, glyph, x + 22.0, y + chip_h * 0.5, 15.0, tint);
        vtext(
            &painter,
            v,
            x + 40.0,
            y + chip_h * 0.5,
            Align2::LEFT_CENTER,
            label,
            vfm(v, 12.0),
            p.fg,
        );
    }
}

fn truncate_text(text: &str, max_width: f32, size: f32) -> String {
    if max_width <= 12.0 {
        return String::new();
    }
    if (text.chars().count() as f32) * size * 0.55 <= max_width {
        return text.to_string();
    }
    let max_chars = (max_width / (size * 0.55)).floor().max(1.0) as usize;
    let mut out: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    out.push('…');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parser_handles_bold_and_placeholders() {
        let spans = parse_rich("Hello **bold** and {name}.", &[("name", "world")]);
        assert_eq!(
            spans,
            vec![
                Span {
                    text: "Hello ".into(),
                    bold: false
                },
                Span {
                    text: "bold".into(),
                    bold: true
                },
                Span {
                    text: " and world.".into(),
                    bold: false
                },
            ]
        );
        let model = parse_rich(
            "RustChamber targets 2.x on OpenCode {version}.",
            &[("version", "2.1.0")],
        );
        assert_eq!(model.len(), 1);
        assert_eq!(model[0].text, "RustChamber targets 2.x on OpenCode 2.1.0.");
        assert_eq!(plain_rich("Hello **bold** world"), "Hello bold world");
    }

    #[test]
    fn capability_flags_hide_models_and_adapt_machines() {
        let empty = slides(&TourCaps::default());
        assert_eq!(empty.len(), 5);
        assert!(empty.iter().all(|slide| slide.kind != SlideKind::Models));
        assert!(
            empty
                .iter()
                .find(|slide| slide.kind == SlideKind::Machines)
                .unwrap()
                .body
                .iter()
                .any(|line| line == BODY_MACHINES_EMPTY)
        );

        let full = slides(&TourCaps {
            has_models: true,
            has_free_models: true,
            has_saved_servers: true,
        });
        assert_eq!(full.len(), 6);
        let models = full
            .iter()
            .find(|slide| slide.kind == SlideKind::Models)
            .unwrap();
        assert!(models.body.iter().any(|line| line == BODY_MODELS_FREE));
        assert!(models.body.iter().any(|line| line == BODY_MODELS_PROVIDERS));
        let machines = full
            .iter()
            .find(|slide| slide.kind == SlideKind::Machines)
            .unwrap();
        assert!(!machines.body.iter().any(|line| line == BODY_MACHINES_EMPTY));

        let paid = slides(&TourCaps {
            has_models: true,
            has_free_models: false,
            has_saved_servers: false,
        });
        let models = paid
            .iter()
            .find(|slide| slide.kind == SlideKind::Models)
            .unwrap();
        assert!(!models.body.iter().any(|line| line == BODY_MODELS_FREE));
        assert_eq!(paid.len(), 6);
    }

    #[test]
    fn slide_order_titles_and_bodies_match_the_spec() {
        let all = slides(&TourCaps {
            has_models: true,
            has_free_models: true,
            has_saved_servers: true,
        });
        let titles: Vec<&str> = all.iter().map(|slide| slide.title).collect();
        assert_eq!(titles, SLIDE_TITLES.to_vec());
        assert_eq!(all[0].body, vec![BODY_WELCOME.to_string()]);
        assert_eq!(
            all[2].body,
            vec![BODY_SESSIONS_1.to_string(), BODY_SESSIONS_2.to_string()]
        );
        assert_eq!(all[3].body, vec![BODY_REVIEW.to_string()]);
        assert_eq!(all[5].body, vec![BODY_PROJECT.to_string()]);
    }

    #[test]
    fn navigation_helpers_clamp_and_label() {
        assert_eq!(clamp_slide(10, 6), 5);
        assert_eq!(next_index(0, 6), 1);
        assert_eq!(next_index(5, 6), 5);
        assert_eq!(prev_index(0), 0);
        assert_eq!(prev_index(3), 2);
        assert_eq!(step_label(0, 6), "Step 1 of 6");
        assert_eq!(step_label(5, 6), "Step 6 of 6");
        assert_eq!(continue_label(false), "Continue");
        assert_eq!(continue_label(true), "Add project");
        assert!(close_for_project(false, true));
        assert!(!close_for_project(false, false));
        assert!(!close_for_project(true, true));
    }

    #[test]
    fn tour_gate_requires_done_ready_and_unseen() {
        let mut settings = Settings::default();
        assert!(!should_show(&settings, false, true, false, false));
        settings.onboarding_done = true;
        assert!(should_show(&settings, false, true, false, false));
        assert!(!should_show(&settings, true, true, false, false));
        assert!(!should_show(&settings, false, false, false, false));
        assert!(!should_show(&settings, false, true, true, false));
        assert!(!should_show(&settings, false, true, false, true));
        settings.tour_seen_version = Some(TOUR_VERSION);
        assert!(!should_show(&settings, false, true, false, false));
        // A newer tour version becomes eligible again.
        settings.tour_seen_version = Some(TOUR_VERSION - 1);
        assert!(should_show(&settings, false, true, false, false));
    }

    #[test]
    fn card_size_and_layout_cover_normal_and_small_windows() {
        let desktop = card_size(Vec2::new(1280.0, 800.0));
        assert_eq!(desktop, Vec2::new(960.0, 600.0));
        assert_eq!(tour_layout(desktop), TourLayout::Wide);

        let compact = card_size(Vec2::new(640.0, 520.0));
        assert_eq!(compact, Vec2::new(592.0, 448.0));
        assert_eq!(tour_layout(compact), TourLayout::Compact);

        let short = card_size(Vec2::new(1280.0, 480.0));
        assert_eq!(short.x, 960.0);
        assert!(short.y >= 420.0);
        assert!(short.y <= 480.0 - 16.0 + 0.01);

        let tiny = card_size(Vec2::new(360.0, 300.0));
        assert!(tiny.x <= 360.0 - 16.0 + 0.01);
        assert!(tiny.y <= 300.0 - 16.0 + 0.01);
        assert!(tiny.x > 0.0 && tiny.y > 0.0);
        assert_eq!(tour_layout(tiny), TourLayout::Compact);
    }

    #[test]
    fn preview_band_is_clamped_to_the_reference_canvas() {
        let rect = Vec2::new(440.0, 115.0);
        assert!((band_ref_top(rect, 200.0) - 142.5).abs() < 0.01);
        assert_eq!(band_ref_top(rect, 10.0), 0.0);
        assert_eq!(band_ref_top(rect, 900.0), 285.0);
    }

    #[test]
    fn model_rows_use_catalog_names_and_fall_back() {
        let empty = PreviewData {
            models: Vec::new(),
            servers: Vec::new(),
        };
        let rows = model_rows(&empty);
        assert_eq!(rows.len(), 4);
        assert_eq!(
            rows[0],
            ("opencode/zen".to_string(), "opencode".to_string())
        );

        let partial = PreviewData {
            models: vec![("my-model".into(), "my-provider".into())],
            servers: Vec::new(),
        };
        let rows = model_rows(&partial);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].0, "my-model");
        assert_eq!(rows[0].1, "my-provider");
        assert!(rows.iter().skip(1).all(|(name, _)| name != "my-model"));

        let full = PreviewData {
            models: (0..5).map(|i| (format!("m{i}"), format!("p{i}"))).collect(),
            servers: Vec::new(),
        };
        let rows = model_rows(&full);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[3].0, "m3");
    }

    #[test]
    fn badge_helpers_are_stable() {
        assert_eq!(badge_initial("opencode"), "O");
        assert_eq!(badge_initial("  anthropic"), "A");
        assert_eq!(badge_initial(""), "M");
        assert_eq!(cap_first("provider"), "Provider");
        assert_eq!(cap_first(""), "");
        let p = Palette::dark();
        assert_eq!(
            provider_color("opencode", &p),
            provider_color("opencode", &p)
        );
    }
}

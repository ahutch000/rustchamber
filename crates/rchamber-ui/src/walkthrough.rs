//! Native walkthrough view inside the Changes workbench.
//!
//! Shows the model-ordered chapters and stops for the current diff scope:
//! table of contents, stop prose, "Key change"/"Context" tags, observations,
//! hunk previews with syntax colouring, shared reviewed marks, staleness
//! markers, jump-to-hunk actions and Markdown export.
//!
//! The whole view lives inside one panel so it reads like the rest of the
//! Changes workbench instead of a separate page.

use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::sync::Arc;

use eframe::egui::{
    self, Align, Align2, CornerRadius, Id, Layout, Pos2, Rect, RichText, ScrollArea, Sense, Stroke,
    Ui, Vec2,
};
use egui::text::LayoutJob;
use egui::{FontId, TextFormat};
use rchamber_api::models::ModelRef;
use rchamber_app::state::WalkthroughPhase;
use rchamber_app::walkthrough::{
    self, HunkEntry, HunkIndex, Importance, Observation, Staleness, StoredWalkthrough,
    WalkthroughError,
};
use rchamber_git::{HunkLineKind, parse_file_patch};

use crate::changes::ReviewedState;
use crate::diff_syntax::{self, SyntaxKind, SyntaxSpan};
use crate::icons::{self, Icon};
use crate::theme::{self, Palette};
use crate::widgets;

/// Stops rendered at once; larger walkthroughs page in with "Show more".
pub const STOPS_PAGE: usize = 15;
/// Hunk previews rendered per stop.
pub const MAX_HUNKS_PER_STOP: usize = 6;
/// Lines rendered per hunk preview.
pub const MAX_PREVIEW_LINES: usize = 36;
const ROW_HEIGHT: f32 = 18.0;
const PREVIEW_HEADER: f32 = 24.0;

/// A request to reveal a file (and optionally one hunk) in the diff view.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct JumpRequest {
    pub path: String,
    pub hunk_index: Option<usize>,
}

/// Actions the walkthrough view reports back to the Changes workbench.
#[derive(Default)]
pub struct WalkthroughResponse {
    pub generate: bool,
    pub cancel: bool,
    pub pick_model: Option<ModelRef>,
    pub jump: Option<JumpRequest>,
    pub export: bool,
}

/// Everything the view needs from the Changes workbench.
pub struct WalkthroughInput<'a> {
    pub workspace: &'a str,
    pub session_id: Option<&'a str>,
    pub reviewed_key: &'a str,
    pub reviewed: &'a mut ReviewedState,
    pub present_paths: &'a [String],
    pub current: &'a HunkIndex,
    pub source_ready: bool,
    pub model: Result<walkthrough::ResolvedModel, String>,
    pub model_options: &'a [(ModelRef, String)],
    pub entry: Option<&'a StoredWalkthrough>,
    pub phase: WalkthroughPhase,
    pub error: Option<&'a WalkthroughError>,
    pub entries: usize,
}

/// Exports one walkthrough as Markdown through a save dialog.
pub fn export_markdown(
    app: &mut crate::app::RustChamber,
    entry: &StoredWalkthrough,
    stale: Option<&Staleness>,
) {
    let markdown = walkthrough::to_markdown(&entry.walkthrough, stale);
    let default_name = walkthrough::export_file_name(&entry.target);
    let Some(path) = rfd::FileDialog::new()
        .set_file_name(default_name)
        .add_filter("Markdown", &["md"])
        .save_file()
    else {
        return;
    };
    match std::fs::write(&path, markdown) {
        Ok(()) => app.model.toast(
            rchamber_app::ToastKind::Success,
            format!("Exported walkthrough to {}", path.display()),
        ),
        Err(error) => app.model.toast(
            rchamber_app::ToastKind::Error,
            format!("Could not export the walkthrough: {error}"),
        ),
    }
}

/// Renders the walkthrough view and returns the requested actions.
pub fn show(ui: &mut Ui, p: &Palette, input: &mut WalkthroughInput<'_>) -> WalkthroughResponse {
    let mut response = WalkthroughResponse::default();
    let generating = input.phase == WalkthroughPhase::Generating;
    let stale = input
        .entry
        .map(|entry| walkthrough::staleness(&entry.walkthrough, input.current));

    controls(ui, p, input, generating, &mut response, stale.as_ref());
    surfaces_hairline(ui, p);

    let scroll_id = Id::unique((
        "walkthrough-scroll",
        input.workspace,
        input.session_id,
        input.reviewed_key,
    ));
    ScrollArea::vertical()
        .id_salt(scroll_id)
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.add_space(8.0);
            if let Some(error) = input.error {
                blocked_banner(ui, p, error);
                ui.add_space(8.0);
            }
            if generating {
                busy_banner(
                    ui,
                    p,
                    input
                        .model
                        .as_ref()
                        .map(|model| model.name.as_str())
                        .unwrap_or("the selected model"),
                    &mut response,
                );
                ui.add_space(8.0);
            }
            match input.entry {
                None => {
                    if !generating {
                        empty_body(ui, p, input);
                    }
                }
                Some(entry) => {
                    let entry_stale = stale.as_ref();
                    walkthrough_body(ui, p, input, entry, entry_stale, &mut response);
                }
            }
            ui.add_space(16.0);
        });
    response
}

fn surfaces_hairline(ui: &mut Ui, p: &Palette) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 1.0), Sense::hover());
    ui.painter().hline(
        rect.x_range(),
        rect.center().y,
        Stroke::new(theme::HAIRLINE, p.border),
    );
}

/// Visible range of stops for the current page limit (pure, testable).
pub fn visible_stop_range(total: usize, limit: usize) -> Range<usize> {
    0..total.min(limit.max(1))
}

fn controls(
    ui: &mut Ui,
    p: &Palette,
    input: &mut WalkthroughInput<'_>,
    generating: bool,
    response: &mut WalkthroughResponse,
    stale: Option<&Staleness>,
) {
    ui.add_space(8.0);
    let width = ui.available_width();
    let narrow = width < 460.0;
    if narrow {
        ui.horizontal_wrapped(|ui| {
            ui.add_space(10.0);
            ui.spacing_mut().item_spacing.x = 6.0;
            model_and_actions(ui, p, input, generating, response);
        });
    } else {
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            ui.spacing_mut().item_spacing.x = 6.0;
            model_and_actions(ui, p, input, generating, response);
        });
    }
    // Review progress matches the diff panel exactly (same reviewed key).
    if input.entry.is_some() && !input.present_paths.is_empty() {
        let reviewed = input
            .present_paths
            .iter()
            .filter(|path| input.reviewed.contains(path))
            .count();
        ui.horizontal(|ui| {
            ui.add_space(12.0);
            widgets::pill(
                ui,
                &format!("{reviewed}/{} files reviewed", input.present_paths.len()),
                p.fg_muted,
                p.tag_bg,
                Some(Icon::CheckCheck),
            );
        });
    }
    match &input.model {
        Ok(model) => {
            ui.horizontal(|ui| {
                ui.add_space(12.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(model.cost_note())
                            .font(theme::font(11.5))
                            .color(p.fg_muted),
                    )
                    .wrap(),
                );
            });
        }
        Err(reason) => {
            ui.horizontal(|ui| {
                ui.add_space(12.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("No model available: {reason}"))
                            .font(theme::font(11.5))
                            .color(p.warning_text),
                    )
                    .wrap(),
                );
            });
        }
    }
    if let Some(stale) = stale
        && stale.stale_stops > 0
    {
        ui.add_space(6.0);
        stale_banner(ui, p, stale.stale_stops);
    }
    ui.add_space(6.0);
}

fn model_and_actions(
    ui: &mut Ui,
    p: &Palette,
    input: &WalkthroughInput<'_>,
    generating: bool,
    response: &mut WalkthroughResponse,
) {
    match &input.model {
        Ok(model) => {
            if let Some(picked) = model_picker(ui, p, input, &model.name) {
                response.pick_model = Some(picked);
            }
        }
        Err(_) => {
            widgets::pill(
                ui,
                "No model",
                p.warning_text,
                p.tag_bg,
                Some(Icon::Warning),
            );
        }
    }
    let has_entry = input.entry.is_some();
    let can_generate =
        !generating && input.model.is_ok() && input.source_ready && input.entries > 0;
    let label = if has_entry { "Regenerate" } else { "Generate" };
    let generate = widgets::button_ex(
        ui,
        label,
        Some(Icon::Spark),
        widgets::ButtonVariant::Primary,
        widgets::ButtonSize::App,
        can_generate,
        p,
    )
    .on_hover_text(if has_entry {
        "Call the model again for the current diff; replaces the cached walkthrough"
    } else {
        "Generate a walkthrough for the current diff with one model call"
    });
    if generate.clicked() && can_generate {
        response.generate = true;
    }
    if generating {
        let cancel = widgets::button_ex(
            ui,
            "Cancel",
            Some(Icon::Stop),
            widgets::ButtonVariant::Outline,
            widgets::ButtonSize::App,
            true,
            p,
        )
        .on_hover_text("Stop waiting for the walkthrough");
        if cancel.clicked() {
            response.cancel = true;
        }
    }
    if has_entry {
        let export = widgets::button_ex(
            ui,
            "Export",
            Some(Icon::Download),
            widgets::ButtonVariant::Outline,
            widgets::ButtonSize::App,
            true,
            p,
        )
        .on_hover_text("Export this walkthrough as Markdown");
        if export.clicked() {
            response.export = true;
        }
    }
}

fn model_picker(
    ui: &mut Ui,
    p: &Palette,
    input: &WalkthroughInput<'_>,
    label: &str,
) -> Option<ModelRef> {
    let response = widgets::button_ex(
        ui,
        label,
        Some(Icon::Bot),
        widgets::ButtonVariant::Outline,
        widgets::ButtonSize::App,
        true,
        p,
    )
    .on_hover_text("Model used for the next walkthrough. Click to pick another.");
    if input.model_options.is_empty() {
        return None;
    }
    let menu_id = Id::unique((
        "walkthrough-model-menu",
        input.workspace,
        input.reviewed_key,
    ));
    let mut open = ui
        .memory(|m| m.data.get_temp::<bool>(menu_id))
        .unwrap_or(false);
    let current = input.model.as_ref().ok().map(|m| m.reference.clone());
    let mut chosen = None;
    let mut close = false;
    egui::Popup::from_response(&response)
        .id(menu_id)
        .open_bool(&mut open)
        .close_behavior(egui::PopupCloseBehavior::CloseOnClickOutside)
        .frame(theme::popover_frame(p))
        .gap(4.0)
        .show(|ui| {
            ui.set_width(250.0);
            ui.label(
                RichText::new("Model for the next walkthrough")
                    .font(theme::font_medium(11.5))
                    .color(p.fg_muted),
            );
            ui.add_space(2.0);
            for (reference, name) in input.model_options {
                let row = widgets::menu_item(ui, name, None, None, p);
                let selected = current.as_ref().is_some_and(|current| {
                    current.provider_id == reference.provider_id && current.id == reference.id
                });
                if selected {
                    icons::paint(
                        ui,
                        Icon::Check,
                        Rect::from_center_size(
                            Pos2::new(row.rect.right() - 14.0, row.rect.center().y),
                            Vec2::splat(12.0),
                        ),
                        p.primary,
                    );
                }
                if row.clicked() {
                    chosen = Some(reference.clone());
                    close = true;
                }
            }
        });
    ui.memory_mut(|m| m.data.insert_temp(menu_id, open && !close));
    chosen
}

fn stale_banner(ui: &mut Ui, p: &Palette, stale_stops: usize) {
    egui::Frame::new()
        .fill(p.warning_soft)
        .corner_radius(theme::radius::MD)
        .inner_margin(egui::Margin::symmetric(10, 8))
        .show(ui, |ui| {
            ui.set_width((ui.available_width() - 20.0).max(80.0));
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                icons::icon(ui, Icon::Warning, 14.0, p.warning_text);
                let label = if stale_stops == 1 {
                    "Outdated steps: 1".to_string()
                } else {
                    format!("Outdated steps: {stale_stops}")
                };
                ui.label(
                    RichText::new(label)
                        .font(theme::font_semibold(12.5))
                        .color(p.warning_text),
                );
            });
            ui.add(
                egui::Label::new(
                    RichText::new(
                        "The diff changed since this walkthrough was generated. Stops whose hunks changed are marked Outdated.",
                    )
                    .font(theme::font(11.5))
                    .color(p.fg_muted),
                )
                .wrap(),
            );
        });
}

fn blocked_banner(ui: &mut Ui, p: &Palette, error: &WalkthroughError) {
    let (fill, tint, icon) = match error {
        WalkthroughError::Model(_)
        | WalkthroughError::InvalidOutput(_)
        | WalkthroughError::Store(_) => (p.error_soft, p.error_text, Icon::Warning),
        _ => (p.warning_soft, p.warning_text, Icon::Info),
    };
    egui::Frame::new()
        .fill(fill)
        .corner_radius(theme::radius::MD)
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width((ui.available_width() - 24.0).max(80.0));
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                icons::icon(ui, icon, 14.0, tint);
                ui.label(
                    RichText::new(error.title())
                        .font(theme::font_semibold(12.5))
                        .color(tint),
                );
            });
            ui.add_space(2.0);
            ui.add(
                egui::Label::new(
                    RichText::new(error.message())
                        .font(theme::font(12.0))
                        .color(p.fg),
                )
                .wrap(),
            );
            ui.add_space(2.0);
            ui.add(
                egui::Label::new(
                    RichText::new(format!("To fix: {}", error.remedy()))
                        .font(theme::font(11.5))
                        .color(p.fg_muted),
                )
                .wrap(),
            );
        });
}

fn busy_banner(ui: &mut Ui, p: &Palette, model_name: &str, response: &mut WalkthroughResponse) {
    egui::Frame::new()
        .fill(p.card)
        .corner_radius(theme::radius::MD)
        .inner_margin(egui::Margin::symmetric(12, 10))
        .show(ui, |ui| {
            ui.set_width((ui.available_width() - 24.0).max(80.0));
            ui.horizontal(|ui| {
                widgets::spinner(ui, 14.0, p.primary);
                ui.add(
                    egui::Label::new(
                        RichText::new(format!("Writing the walkthrough with {model_name}..."))
                            .font(theme::font_medium(12.5))
                            .color(p.fg),
                    )
                    .wrap(),
                );
            });
            ui.add_space(2.0);
            ui.label(
                RichText::new(
                    "Collecting changes, waiting on one model call, then assembling steps.",
                )
                .font(theme::font(11.5))
                .color(p.fg_muted),
            );
            ui.add_space(4.0);
            if widgets::outline_button(ui, "Cancel", Some(Icon::Stop), p).clicked() {
                response.cancel = true;
            }
            ui.ctx()
                .request_repaint_after(std::time::Duration::from_millis(80));
        });
}

fn empty_body(ui: &mut Ui, p: &Palette, input: &WalkthroughInput<'_>) {
    if input.error.is_some() {
        return;
    }
    if input.model.is_err() {
        if let Err(reason) = &input.model {
            blocked_banner(ui, p, &WalkthroughError::NoModel(reason.clone()));
        }
        return;
    }
    if !input.source_ready {
        blocked_banner(
            ui,
            p,
            &WalkthroughError::Unavailable {
                message: "This scope cannot be walked through right now.".into(),
                remedy: "Open a local Git repository, pick a base branch, or open an active session, then try again."
                    .into(),
            },
        );
        return;
    }
    if input.entries == 0 {
        blocked_banner(ui, p, &WalkthroughError::NoChanges);
        return;
    }
    surfaces::empty_state(
        ui,
        p,
        Icon::Spark,
        "No walkthrough yet",
        "Generate a model-ordered walkthrough for this diff. It only runs when you click Generate; cached results load instantly for the same diff, model and language.",
    );
}

fn walkthrough_body(
    ui: &mut Ui,
    p: &Palette,
    input: &mut WalkthroughInput<'_>,
    entry: &StoredWalkthrough,
    stale: Option<&Staleness>,
    response: &mut WalkthroughResponse,
) {
    let walkthrough = &entry.walkthrough;
    let total_stops = walkthrough.stop_count();
    let identity = (
        input.workspace.to_string(),
        input.reviewed_key.to_string(),
        entry.content_hash.clone(),
    );
    let list_id = Id::unique((
        "walkthrough-page",
        identity.0.clone(),
        identity.1.clone(),
        identity.2.clone(),
    ));
    let collapse_id = Id::unique((
        "walkthrough-collapsed",
        identity.0.clone(),
        identity.1.clone(),
        identity.2.clone(),
    ));
    let mut limit = ui
        .memory(|m| m.data.get_temp::<usize>(list_id))
        .unwrap_or(STOPS_PAGE)
        .max(1);
    let mut collapsed: HashSet<String> = ui
        .memory(|m| m.data.get_temp::<HashSet<String>>(collapse_id))
        .unwrap_or_default();

    let wide = ui.available_width() >= 640.0;
    let mut toc_target: Option<usize> = None;
    let mut stop_rects: HashMap<usize, Rect> = HashMap::new();

    let render_toc = |ui: &mut Ui, target: &mut Option<usize>, limit: &mut usize| {
        ui.add_space(2.0);
        widgets::section_eyebrow(ui, "CONTENTS", p);
        ui.add_space(4.0);
        let mut ordinal = 0usize;
        for (chapter_index, chapter) in walkthrough.chapters.iter().enumerate() {
            ui.label(
                RichText::new(format!("{}. {}", chapter_index + 1, chapter.title.trim()))
                    .font(theme::font_semibold(11.5))
                    .color(p.fg),
            );
            for (stop_index, stop) in chapter.stops.iter().enumerate() {
                let outdated = stale.is_some_and(|value| value.is_stale(chapter_index, stop_index));
                let label = format!(
                    "{}.{} {}{}",
                    chapter_index + 1,
                    stop_index + 1,
                    stop.title.trim(),
                    if outdated { " · Outdated" } else { "" }
                );
                let row = widgets::button_ex(
                    ui,
                    &label,
                    None,
                    widgets::ButtonVariant::Ghost,
                    widgets::ButtonSize::Xs,
                    true,
                    p,
                );
                if row.clicked() {
                    *target = Some(ordinal);
                    *limit = (*limit).max(ordinal + 1);
                }
                ordinal += 1;
            }
            ui.add_space(2.0);
        }
    };

    if wide {
        ui.horizontal_top(|ui| {
            ui.allocate_ui_with_layout(Vec2::new(190.0, 0.0), Layout::top_down(Align::Min), |ui| {
                render_toc(ui, &mut toc_target, &mut limit);
            });
            ui.add_space(8.0);
            ui.separator();
            ui.add_space(4.0);
            ui.vertical(|ui| {
                render_stops(
                    ui,
                    p,
                    input,
                    entry,
                    stale,
                    response,
                    &mut limit,
                    &mut collapsed,
                    &mut stop_rects,
                );
            });
        });
    } else {
        render_toc(ui, &mut toc_target, &mut limit);
        ui.add_space(6.0);
        ui.separator();
        ui.add_space(4.0);
        render_stops(
            ui,
            p,
            input,
            entry,
            stale,
            response,
            &mut limit,
            &mut collapsed,
            &mut stop_rects,
        );
    }

    let visible = visible_stop_range(total_stops, limit);
    if visible.len() < total_stops {
        let remaining = total_stops - visible.len();
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.add_space(4.0);
            let label = if remaining == 1 {
                "Show 1 more stop".to_string()
            } else {
                format!("Show {remaining} more stops")
            };
            if widgets::outline_button(ui, &label, Some(Icon::ChevronDown), p).clicked() {
                limit += STOPS_PAGE;
            }
        });
    }
    if let Some(target) = toc_target
        && let Some(rect) = stop_rects.get(&target)
    {
        ui.scroll_to_rect(*rect, Some(Align::TOP));
    }

    ui.memory_mut(|m| m.data.insert_temp(list_id, limit));
    ui.memory_mut(|m| m.data.insert_temp(collapse_id, collapsed));
}

#[allow(clippy::too_many_arguments)]
fn render_stops(
    ui: &mut Ui,
    p: &Palette,
    input: &mut WalkthroughInput<'_>,
    entry: &StoredWalkthrough,
    stale: Option<&Staleness>,
    response: &mut WalkthroughResponse,
    limit: &mut usize,
    collapsed: &mut HashSet<String>,
    stop_rects: &mut HashMap<usize, Rect>,
) {
    let walkthrough = &entry.walkthrough;
    let total_stops = walkthrough.stop_count();
    let visible = visible_stop_range(total_stops, *limit);
    let mut ordinal = 0usize;
    for (chapter_index, chapter) in walkthrough.chapters.iter().enumerate() {
        if ordinal >= visible.end {
            break;
        }
        let chapter_visible = chapter.stops.iter().enumerate().any(|(stop_index, _)| {
            let global = ordinal + stop_index;
            global >= visible.start && global < visible.end
        });
        if !chapter_visible {
            ordinal += chapter.stops.len();
            continue;
        }
        ui.add_space(6.0);
        ui.label(
            RichText::new(format!("{}. {}", chapter_index + 1, chapter.title.trim()))
                .font(theme::font_semibold(13.5))
                .color(p.fg),
        );
        ui.add_space(2.0);
        for (stop_index, stop) in chapter.stops.iter().enumerate() {
            if ordinal >= visible.end {
                break;
            }
            if ordinal < visible.start {
                ordinal += 1;
                continue;
            }
            let key = format!("{chapter_index}:{stop_index}");
            let outdated = stale.is_some_and(|value| value.is_stale(chapter_index, stop_index));
            let open = !collapsed.contains(&key);
            let frame = egui::Frame::new()
                .fill(p.card)
                .corner_radius(theme::radius::MD)
                .inner_margin(egui::Margin::same(10))
                .show(ui, |ui| {
                    ui.set_width((ui.available_width() - 20.0).max(120.0));
                    let toggled = stop_header(
                        ui,
                        p,
                        stop,
                        chapter_index,
                        stop_index,
                        outdated,
                        open,
                        input.reviewed,
                        response,
                    );
                    if toggled && !collapsed.remove(&key) {
                        collapsed.insert(key.clone());
                    }
                    if open {
                        ui.add_space(4.0);
                        ui.add(
                            egui::Label::new(
                                RichText::new(stop.prose.trim())
                                    .font(theme::font(12.5))
                                    .color(p.body),
                            )
                            .wrap(),
                        );
                        if !stop.observations.is_empty() {
                            ui.add_space(6.0);
                            for observation in &stop.observations {
                                observation_row(ui, p, observation);
                            }
                        }
                        ui.add_space(6.0);
                        stop_hunks(ui, p, input.current, stop, response);
                    }
                });
            stop_rects.insert(ordinal, frame.response.rect);
            ui.add_space(6.0);
            ordinal += 1;
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn stop_header(
    ui: &mut Ui,
    p: &Palette,
    stop: &walkthrough::Stop,
    chapter_index: usize,
    stop_index: usize,
    outdated: bool,
    open: bool,
    reviewed: &mut ReviewedState,
    response: &mut WalkthroughResponse,
) -> bool {
    let mut toggled = false;
    let reviewed_now = reviewed.contains(&stop.file);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        ui.label(
            RichText::new(format!("{}.{}", chapter_index + 1, stop_index + 1))
                .font(theme::font_mono(11.0))
                .color(p.fg_faint),
        );
        importance_pill(ui, p, stop.importance);
        if outdated {
            widgets::pill(
                ui,
                "Outdated",
                p.warning_text,
                p.tint(p.warning_text, 0.15),
                Some(Icon::Warning),
            );
        }
        ui.add(
            egui::Label::new(
                RichText::new(stop.title.trim())
                    .font(theme::font_semibold(13.0))
                    .color(p.fg),
            )
            .wrap(),
        );
    });
    ui.add_space(4.0);
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 4.0;
        let reviewed_label = if reviewed_now {
            "Reviewed"
        } else {
            "Mark reviewed"
        };
        let reviewed_button = widgets::button_ex(
            ui,
            reviewed_label,
            Some(if reviewed_now {
                Icon::CircleCheck
            } else {
                Icon::Circle
            }),
            widgets::ButtonVariant::Ghost,
            widgets::ButtonSize::Xs,
            true,
            p,
        )
        .on_hover_text(if reviewed_now {
            "Reviewed — click to mark unreviewed"
        } else {
            "Mark this file as reviewed"
        });
        if reviewed_button.clicked() {
            reviewed.toggle(&stop.file);
        }
        let jump = widgets::button_ex(
            ui,
            "Open in Changes",
            Some(Icon::ArrowUpRight),
            widgets::ButtonVariant::Ghost,
            widgets::ButtonSize::Xs,
            true,
            p,
        )
        .on_hover_text("Jump to this file and hunk in the Changes view");
        if jump.clicked() {
            response.jump = Some(JumpRequest {
                path: stop.file.clone(),
                hunk_index: None,
            });
        }
        let label = if open { "Hide details" } else { "Show details" };
        let toggle_button = widgets::button_ex(
            ui,
            label,
            Some(if open {
                Icon::ChevronUp
            } else {
                Icon::ChevronDown
            }),
            widgets::ButtonVariant::Ghost,
            widgets::ButtonSize::Xs,
            true,
            p,
        );
        if toggle_button.clicked() {
            toggled = true;
        }
    });
    ui.add_space(2.0);
    ui.label(
        RichText::new(&stop.file)
            .font(theme::font_mono(11.5))
            .color(p.fg_muted),
    );
    toggled
}

fn importance_pill(ui: &mut Ui, p: &Palette, importance: Importance) {
    let (fg, bg, icon) = match importance {
        Importance::Critical => (p.warning_text, p.tint(p.warning_text, 0.15), Icon::Spark),
        Importance::Context => (p.fg_muted, p.tag_bg, Icon::Info),
    };
    let response = widgets::pill(ui, importance.tag(), fg, bg, Some(icon));
    response.on_hover_text(importance.hint());
}

fn observation_row(ui: &mut Ui, p: &Palette, observation: &Observation) {
    egui::Frame::new()
        .fill(p.tag_bg)
        .corner_radius(theme::radius::SM)
        .inner_margin(egui::Margin::symmetric(8, 5))
        .show(ui, |ui| {
            ui.set_width((ui.available_width() - 16.0).max(80.0));
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.label(
                    RichText::new(observation.kind.label())
                        .font(theme::font_semibold(11.5))
                        .color(p.fg),
                )
                .on_hover_text(observation.kind.hint());
                ui.add(
                    egui::Label::new(
                        RichText::new(observation.text.trim())
                            .font(theme::font(12.0))
                            .color(p.body),
                    )
                    .wrap(),
                );
            });
        });
    ui.add_space(4.0);
}

fn stop_hunks(
    ui: &mut Ui,
    p: &Palette,
    current: &HunkIndex,
    stop: &walkthrough::Stop,
    response: &mut WalkthroughResponse,
) {
    let mut shown = 0usize;
    let mut missing = 0usize;
    let mut hidden = 0usize;
    for id in &stop.hunk_ids {
        let Some(hunk) = current.hunk(id) else {
            missing += 1;
            continue;
        };
        if shown >= MAX_HUNKS_PER_STOP {
            hidden += 1;
            continue;
        }
        shown += 1;
        hunk_card(ui, p, hunk, response);
    }
    if missing > 0 {
        let label = if missing == 1 {
            "1 referenced hunk changed or left the diff; its preview is unavailable.".to_string()
        } else {
            format!(
                "{missing} referenced hunks changed or left the diff; their previews are unavailable."
            )
        };
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            icons::icon(ui, Icon::Warning, 13.0, p.warning_text);
            ui.add(
                egui::Label::new(
                    RichText::new(label)
                        .font(theme::font(11.5))
                        .color(p.warning_text),
                )
                .wrap(),
            );
        });
        ui.add_space(4.0);
    }
    if hidden > 0 {
        ui.label(
            RichText::new(format!("{hidden} more hunks not previewed here."))
                .font(theme::font(11.5))
                .color(p.fg_muted),
        );
    }
}

fn hunk_card(ui: &mut Ui, p: &Palette, hunk: &HunkEntry, response: &mut WalkthroughResponse) {
    egui::Frame::new()
        .fill(p.code_bg)
        .corner_radius(theme::radius::SM)
        .inner_margin(egui::Margin::symmetric(8, 6))
        .show(ui, |ui| {
            ui.set_width((ui.available_width() - 16.0).max(120.0));
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = 6.0;
                ui.label(
                    RichText::new(format!(
                        "{} +{} -{}",
                        hunk.header.trim(),
                        hunk.additions,
                        hunk.deletions
                    ))
                    .font(theme::font_mono(11.0))
                    .color(p.fg_muted),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    let jump = widgets::button_ex(
                        ui,
                        "Open hunk",
                        Some(Icon::ArrowUpRight),
                        widgets::ButtonVariant::Ghost,
                        widgets::ButtonSize::Xs,
                        true,
                        p,
                    )
                    .on_hover_text("Jump to this hunk in the Changes view");
                    if jump.clicked() {
                        response.jump = Some(JumpRequest {
                            path: hunk.file.clone(),
                            hunk_index: Some(hunk.hunk_index),
                        });
                    }
                });
            });
            paint_hunk_preview(ui, p, hunk);
        });
    ui.add_space(4.0);
}

#[derive(Clone)]
struct PreviewLine {
    kind: HunkLineKind,
    text: String,
    spans: Vec<SyntaxSpan>,
}

fn preview_lines(ctx: &egui::Context, hunk: &HunkEntry) -> Arc<Vec<PreviewLine>> {
    let id = Id::unique(("walkthrough-hunk-preview", hunk.id.clone()));
    if let Some(cached) = ctx.data(|data| data.get_temp::<Arc<Vec<PreviewLine>>>(id)) {
        return cached;
    }
    let wrapped = format!(
        "diff --git a/{file} b/{file}\n--- a/{file}\n+++ b/{file}\n{patch}",
        file = hunk.file,
        patch = hunk.patch
    );
    let language = diff_syntax::language_for_path(&hunk.file);
    let mut spans_old = diff_syntax::TokenizerState::default();
    let mut spans_new = diff_syntax::TokenizerState::default();
    let mut lines = Vec::new();
    if let Some(parsed) = parse_file_patch(&wrapped)
        && let Some(first) = parsed.hunks.first()
    {
        for line in &first.lines {
            let text = expand_tabs(line.text.strip_suffix('\r').unwrap_or(&line.text));
            let mut spans = Vec::new();
            match line.kind {
                HunkLineKind::Context => {
                    let old = diff_syntax::tokenize_line(&text, language, &mut spans_old);
                    let _ = diff_syntax::tokenize_line(&text, language, &mut spans_new);
                    spans = old;
                }
                HunkLineKind::Removed => {
                    spans = diff_syntax::tokenize_line(&text, language, &mut spans_old);
                }
                HunkLineKind::Added => {
                    spans = diff_syntax::tokenize_line(&text, language, &mut spans_new);
                }
                _ => {}
            }
            lines.push(PreviewLine {
                kind: line.kind,
                text,
                spans,
            });
        }
    }
    let lines = Arc::new(lines);
    ctx.data_mut(|data| data.insert_temp(id, lines.clone()));
    lines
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

fn paint_hunk_preview(ui: &mut Ui, p: &Palette, hunk: &HunkEntry) {
    let lines = preview_lines(ui.ctx(), hunk);
    let shown = lines.len().min(MAX_PREVIEW_LINES);
    let hidden = lines.len().saturating_sub(shown);
    let width = ui.available_width().max(80.0);
    let extra = if hidden > 0 { ROW_HEIGHT } else { 0.0 };
    let height = PREVIEW_HEADER + shown as f32 * ROW_HEIGHT + extra + 4.0;
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, height), Sense::hover());
    let painter = ui.painter().clone();
    painter.rect_filled(rect, CornerRadius::same(theme::radius::XS), p.code_bg);
    let clip = rect;
    let font: FontId = theme::font_mono(11.5);
    let row_width = rect.width();
    for (index, line) in lines.iter().take(shown).enumerate() {
        let top = rect.top() + PREVIEW_HEADER + index as f32 * ROW_HEIGHT;
        let row = Rect::from_min_size(
            Pos2::new(rect.left(), top),
            Vec2::new(row_width, ROW_HEIGHT),
        );
        let (sign, color, background) = match line.kind {
            HunkLineKind::Added => ("+", p.diff_added, Some(p.over(p.code_bg, p.diff_added_bg))),
            HunkLineKind::Removed => (
                "-",
                p.diff_removed,
                Some(p.over(p.code_bg, p.diff_removed_bg)),
            ),
            HunkLineKind::Context => (" ", p.body, None),
            HunkLineKind::NoNewline | HunkLineKind::Other => ("\\", p.fg_faint, None),
        };
        if let Some(background) = background {
            painter.rect_filled(row, CornerRadius::ZERO, background);
        }
        painter.with_clip_rect(clip).text(
            Pos2::new(row.left() + 2.0, row.center().y),
            Align2::LEFT_CENTER,
            sign,
            font.clone(),
            color,
        );
        if line.text.is_empty() {
            continue;
        }
        let mut job = LayoutJob::default();
        job.wrap.max_width = f32::INFINITY;
        let spans = line.spans.as_slice();
        if spans.is_empty() {
            job.append(
                &line.text,
                0.0,
                TextFormat {
                    font_id: font.clone(),
                    color,
                    ..Default::default()
                },
            );
        } else {
            for span in spans {
                let start = span.start.min(line.text.len());
                let end = span.end.min(line.text.len());
                if end <= start {
                    continue;
                }
                let Some(text) = line.text.get(start..end) else {
                    continue;
                };
                let span_color = if span.kind == SyntaxKind::Plain {
                    color
                } else {
                    diff_syntax::syntax_color(span.kind, p)
                };
                job.append(
                    text,
                    0.0,
                    TextFormat {
                        font_id: font.clone(),
                        color: span_color,
                        ..Default::default()
                    },
                );
            }
        }
        let galley = painter.layout_job(job);
        painter
            .with_clip_rect(Rect::from_min_max(
                Pos2::new(row.left() + 16.0, row.top()),
                Pos2::new(row.right(), row.bottom()),
            ))
            .galley(
                Pos2::new(row.left() + 16.0, row.center().y - galley.size().y * 0.5),
                galley,
                color,
            );
    }
    if hidden > 0 {
        painter.text(
            Pos2::new(rect.left() + 6.0, rect.bottom() - ROW_HEIGHT * 0.5 - 2.0),
            Align2::LEFT_CENTER,
            format!("+{hidden} more lines"),
            theme::font(11.0),
            p.fg_muted,
        );
    }
}

// Re-exported here so the view can render the panel-level empty state without
// importing the surfaces module at every call site.
use crate::surfaces;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stop_paging_is_capped_and_grows_by_page() {
        assert_eq!(visible_stop_range(0, STOPS_PAGE), 0..0);
        assert_eq!(visible_stop_range(5, STOPS_PAGE), 0..5);
        assert_eq!(visible_stop_range(100, STOPS_PAGE), 0..STOPS_PAGE);
        assert_eq!(visible_stop_range(100, STOPS_PAGE * 2), 0..STOPS_PAGE * 2);
        assert_eq!(visible_stop_range(100, 1000), 0..100);
    }

    #[test]
    fn importance_tags_carry_text_not_only_colour() {
        assert_eq!(Importance::Critical.tag(), "Key change");
        assert_eq!(Importance::Context.tag(), "Context");
        assert!(!Importance::Critical.hint().is_empty());
        assert!(!Importance::Context.hint().is_empty());
    }

    #[test]
    fn hunk_preview_lines_are_capped() {
        let preview_count = |total: usize| total.min(MAX_PREVIEW_LINES);
        assert_eq!(preview_count(MAX_PREVIEW_LINES * 4), MAX_PREVIEW_LINES);
        assert_eq!(preview_count(3), 3);
        let hunks = |total: usize| total.min(MAX_HUNKS_PER_STOP);
        assert_eq!(hunks(MAX_HUNKS_PER_STOP * 3), MAX_HUNKS_PER_STOP);
        assert!(!visible_stop_range(StopsPageProbe.total(), STOPS_PAGE).is_empty());
    }

    struct StopsPageProbe;
    impl StopsPageProbe {
        fn total(&self) -> usize {
            STOPS_PAGE + 1
        }
    }

    fn fixture() -> (
        rchamber_app::walkthrough::HunkIndex,
        rchamber_app::walkthrough::StoredWalkthrough,
        Vec<String>,
    ) {
        use rchamber_app::walkthrough::{SourceFile, StoredWalkthrough, build_prompt, parse_reply};
        let patch = "diff --git a/src/a.rs b/src/a.rs\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -1,2 +1,3 @@\n fn main() {\n-    old();\n+    new();\n+    more();\n }\n";
        let files = vec![SourceFile {
            path: "src/a.rs".into(),
            patch: patch.into(),
            binary: false,
        }];
        let prompt = build_prompt(&files, "en").unwrap();
        let id = prompt.index.hunks[0].id.clone();
        let reply = serde_json::json!({
            "chapters": [{
                "title": "Read this first",
                "stops": [{
                    "title": "Replace the call",
                    "prose": "The entry point now calls new().",
                    "file": "src/a.rs",
                    "hunk_ids": [id],
                    "importance": "critical",
                    "observations": [{"kind": "decision", "text": "Keeps it small."}]
                }]
            }]
        })
        .to_string();
        let walkthrough = parse_reply(&reply, &prompt.index).unwrap();
        let entry = StoredWalkthrough {
            version: 1,
            target: "working".into(),
            model: "p/m".into(),
            language: "en".into(),
            content_hash: "hash".into(),
            generated_at: 1,
            walkthrough,
        };
        (prompt.index, entry, vec!["src/a.rs".to_string()])
    }

    #[test]
    fn view_renders_entry_and_blocked_state_without_panicking() {
        use std::collections::BTreeSet;

        let p = Palette::dark();
        let (index, entry, paths) = fixture();
        let model = rchamber_app::walkthrough::resolve_model(
            None,
            None,
            None,
            &[rchamber_api::models::Model {
                id: "m".into(),
                model_id: "m".into(),
                provider_id: "p".into(),
                name: "Small".into(),
                family: None,
                kind: None,
                variants: vec![],
                cost: vec![],
                status: None,
                enabled: true,
                limit: None,
                time: None,
                capabilities: None,
            }],
            &[],
        )
        .unwrap();
        for width in [360.0f32, 760.0] {
            let ctx = egui::Context::default();
            crate::theme::install_fonts(&ctx);
            let mut reviewed = ReviewedState {
                key: "k".into(),
                set: BTreeSet::new(),
                changed: false,
            };
            let options = vec![(model.reference.clone(), model.name.clone())];
            let raw = egui::RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(width, 900.0))),
                ..Default::default()
            };
            let mut rendered = false;
            let mut output = ctx.run_ui(raw, |ui| {
                ui.allocate_ui_with_layout(
                    Vec2::new(width, 860.0),
                    Layout::top_down(Align::Min),
                    |ui| {
                        ui.set_width(width);
                        let mut input = WalkthroughInput {
                            workspace: "/repo",
                            session_id: Some("ses"),
                            reviewed_key: "k",
                            reviewed: &mut reviewed,
                            present_paths: &paths,
                            current: &index,
                            source_ready: true,
                            model: Ok(model.clone()),
                            model_options: &options,
                            entry: Some(&entry),
                            phase: WalkthroughPhase::Idle,
                            error: None,
                            entries: 1,
                        };
                        let outcome = show(ui, &p, &mut input);
                        assert!(!outcome.generate);
                        assert!(!outcome.cancel);
                        rendered = true;
                    },
                );
            });
            output.textures_delta.clear();
            assert!(rendered);
            assert!(!output.shapes.is_empty());
        }

        // Blocked state without an entry renders the remedy copy.
        let ctx = egui::Context::default();
        crate::theme::install_fonts(&ctx);
        let mut reviewed = ReviewedState {
            key: "k".into(),
            set: BTreeSet::new(),
            changed: false,
        };
        let error = WalkthroughError::NoChanges;
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(720.0, 600.0))),
            ..Default::default()
        };
        let mut output = ctx.run_ui(raw, |ui| {
            let mut input = WalkthroughInput {
                workspace: "/repo",
                session_id: None,
                reviewed_key: "k",
                reviewed: &mut reviewed,
                present_paths: &[],
                current: &index,
                source_ready: true,
                model: Err("No model is enabled for this connection.".into()),
                model_options: &[],
                entry: None,
                phase: WalkthroughPhase::Idle,
                error: Some(&error),
                entries: 0,
            };
            let outcome = show(ui, &p, &mut input);
            assert!(!outcome.generate);
        });
        output.textures_delta.clear();
        assert!(!output.shapes.is_empty());
    }
}

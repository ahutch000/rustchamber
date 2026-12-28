//! Settings -> Usage & Stats: the real usage roll-up page (cards, daily bars,
//! model breakdown, efficiency metrics, CSV export), session cost warning
//! thresholds, and opt-in provider quota cards.
//!
//! All numbers come from `usage.sqlite` via `rchamber_app::usage` (loaded by
//! the backend worker; no SQLite access on the UI thread). Quota endpoints are
//! only contacted for providers switched on here.

use eframe::egui::{self, Align, Id, Layout, Margin, Rect, RichText, Sense, Stroke, Ui, Vec2};
use rchamber_app::format::{compact_number, money, relative_time};
use rchamber_app::quota::{Pace, QuotaProvider, QuotaStatus, QuotaWindow};
use rchamber_app::usage::{
    UsageRange, UsageSummary, classify_cost, summarize, today_local, validate_cost_thresholds,
};
use rchamber_app::{Action, CostLevel};

use crate::app::RustChamber;
use crate::icons::Icon;
use crate::settings::{page_column, page_header};
use crate::theme::{self, Palette};
use crate::widgets;

const CHART_HEIGHT: f32 = 128.0;
const BAR_HEIGHT: f32 = 6.0;
const CARD_GAP: f32 = 12.0;

#[derive(Clone)]
struct UsageUi {
    requested_usage: bool,
    requested_quota: bool,
    quota_refresh_started: bool,
    thresholds_init: bool,
    range: UsageRange,
    yellow: String,
    red: String,
    threshold_error: Option<String>,
    reset_confirm: bool,
}

impl Default for UsageUi {
    fn default() -> Self {
        Self {
            requested_usage: false,
            requested_quota: false,
            quota_refresh_started: false,
            thresholds_init: false,
            range: UsageRange::Days30,
            yellow: String::new(),
            red: String::new(),
            threshold_error: None,
            reset_confirm: false,
        }
    }
}

fn card(ui: &mut Ui, p: &Palette, title: &str, add: impl FnOnce(&mut Ui)) {
    card_with_subtitle(ui, p, title, "", add);
}

fn card_with_subtitle(
    ui: &mut Ui,
    p: &Palette,
    title: &str,
    subtitle: &str,
    add: impl FnOnce(&mut Ui),
) {
    egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(theme::HAIRLINE, p.border))
        .corner_radius(theme::radius::XL)
        .inner_margin(Margin::same(16))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            ui.label(
                RichText::new(title)
                    .font(theme::font_semibold(theme::TEXT_UI_HEADER))
                    .color(p.fg),
            );
            if !subtitle.is_empty() {
                ui.add_space(2.0);
                muted(ui, p, subtitle);
            }
            ui.add_space(theme::SPACE_3);
            add(ui);
        });
    ui.add_space(CARD_GAP);
}

fn muted(ui: &mut Ui, p: &Palette, text: &str) {
    ui.add(
        egui::Label::new(
            RichText::new(text)
                .font(theme::font(theme::TEXT_MICRO))
                .color(p.fg_muted),
        )
        .wrap(),
    );
}

fn faint(ui: &mut Ui, p: &Palette, text: &str) {
    ui.add(
        egui::Label::new(
            RichText::new(text)
                .font(theme::font(theme::TEXT_MICRO))
                .color(p.fg_faint),
        )
        .wrap(),
    );
}

fn divider(ui: &mut Ui, p: &Palette) {
    let width = ui.available_width();
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 1.0), Sense::hover());
    ui.painter().hline(
        rect.left()..=rect.right(),
        rect.center().y,
        Stroke::new(theme::HAIRLINE, p.border_soft),
    );
}

/// Small bar track used by quota windows.
fn paint_bar(ui: &mut Ui, p: &Palette, fraction: f32, color: egui::Color32) {
    let width = ui.available_width();
    let (track, _) = ui.allocate_exact_size(Vec2::new(width, BAR_HEIGHT), Sense::hover());
    ui.painter()
        .rect_filled(track, egui::CornerRadius::same(3), p.border);
    let lowered = fraction.clamp(0.0, 1.0);
    if lowered > 0.0 {
        let fill =
            Rect::from_min_size(track.min, Vec2::new((width * lowered).max(3.0), BAR_HEIGHT));
        ui.painter()
            .rect_filled(fill, egui::CornerRadius::same(3), color);
    }
}

/// Native painted daily bar chart (steps per day) with hover details.
fn daily_bars(ui: &mut Ui, p: &Palette, summary: &UsageSummary) {
    let width = ui.available_width().max(120.0);
    let (rect, response) = ui.allocate_exact_size(Vec2::new(width, CHART_HEIGHT), Sense::hover());
    let painter = ui.painter_at(rect);
    let count = summary.daily.len();
    let max_steps = summary
        .daily
        .iter()
        .map(|day| day.steps)
        .max()
        .unwrap_or(0)
        .max(1);
    let gap = match count {
        0..=14 => 4.0,
        15..=45 => 2.0,
        _ => 1.0,
    };
    let total_gap = gap * (count.saturating_sub(1)) as f32;
    let slot = ((width - total_gap) / count.max(1) as f32).max(1.0);
    // Baseline.
    painter.hline(
        rect.x_range(),
        rect.bottom() - 0.5,
        Stroke::new(theme::HAIRLINE, p.border_soft),
    );
    for (index, day) in summary.daily.iter().enumerate() {
        let x = rect.left() + index as f32 * (slot + gap);
        if day.steps <= 0 {
            let base = Rect::from_min_max(
                egui::pos2(x, rect.bottom() - 1.5),
                egui::pos2((x + slot).min(rect.right()), rect.bottom()),
            );
            painter.rect_filled(base, egui::CornerRadius::ZERO, p.alpha(p.border, 110));
            continue;
        }
        let ratio = (day.steps as f32 / max_steps as f32).clamp(0.0, 1.0);
        let height = (ratio * (CHART_HEIGHT - 6.0)).max(3.0);
        let bar = Rect::from_min_max(
            egui::pos2(x, rect.bottom() - 1.5 - height),
            egui::pos2((x + slot).min(rect.right()), rect.bottom() - 1.5),
        );
        let best = day.steps == max_steps;
        let color = if best {
            p.primary
        } else {
            p.alpha(p.primary, 170)
        };
        painter.rect_filled(bar, egui::CornerRadius::same(1), color);
    }
    let peak = summary
        .daily
        .iter()
        .max_by_key(|day| day.steps)
        .filter(|day| day.steps > 0);
    let chart_text = match peak {
        Some(day) => format!(
            "Daily activity chart: {} days, peak {} with {} steps and {}",
            count,
            day.day,
            day.steps,
            money(day.cost)
        ),
        None => "Daily activity chart: no activity in this range".to_string(),
    };
    widgets::name(&response, &chart_text);
    let hovered = response.hover_pos().and_then(|pos| {
        if count == 0 || !rect.contains(pos) {
            return None;
        }
        let index = (((pos.x - rect.left()) / (slot + gap)).floor() as usize).min(count - 1);
        summary.daily.get(index)
    });
    let response = if let Some(day) = hovered {
        response.on_hover_text(format!(
            "{}\n{} · {} tokens · {}",
            day.day,
            rchamber_app::format::plural(day.steps.max(0) as usize, "step", "steps"),
            compact_number(day.tokens as f64),
            money(day.cost)
        ))
    } else {
        response
    };
    let _ = response;
    if let Some(peak) = peak {
        ui.add_space(6.0);
        faint(
            ui,
            p,
            &format!(
                "Peak day {}: {} across {} active {}",
                peak.day,
                rchamber_app::format::plural(peak.steps.max(0) as usize, "step", "steps"),
                summary.active_days,
                if summary.active_days == 1 {
                    "day"
                } else {
                    "days"
                }
            ),
        );
    }
}

fn metric_card(ui: &mut Ui, p: &Palette, label: &str, value: &str, detail: &str, width: f32) {
    egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(theme::HAIRLINE, p.border))
        .corner_radius(theme::radius::LG)
        .inner_margin(Margin::symmetric(14, 12))
        .show(ui, |ui| {
            ui.set_width((width - 28.0).max(60.0));
            ui.spacing_mut().item_spacing.y = 2.0;
            ui.label(
                RichText::new(label)
                    .font(theme::font_mono(theme::TEXT_MICRO))
                    .color(p.fg_muted),
            );
            ui.label(
                RichText::new(value)
                    .font(theme::font_semibold(theme::TEXT_PAGE_TITLE * 0.8))
                    .color(p.fg),
            );
            if !detail.is_empty() {
                ui.add(
                    egui::Label::new(
                        RichText::new(detail)
                            .font(theme::font(theme::TEXT_MICRO))
                            .color(p.fg_faint),
                    )
                    .wrap(),
                );
            }
        });
}

fn metric_cards(ui: &mut Ui, p: &Palette, summary: &UsageSummary) {
    let width = ui.available_width();
    let columns = if width >= 660.0 { 4 } else { 2 };
    let card_width = ((width - CARD_GAP * (columns - 1) as f32) / columns as f32).max(0.0);
    let cards: Vec<(&str, String, String)> = vec![
        (
            "Sessions",
            compact_number(summary.sessions as f64),
            format!(
                "{} · {} active {}",
                rchamber_app::format::plural(
                    summary.sessions.max(0) as usize,
                    "session",
                    "sessions"
                ),
                summary.active_days,
                if summary.active_days == 1 {
                    "day"
                } else {
                    "days"
                }
            ),
        ),
        (
            "Prompts",
            compact_number(summary.prompts as f64),
            rchamber_app::format::plural(summary.steps.max(0) as usize, "step", "steps"),
        ),
        (
            "Tokens",
            compact_number(summary.tokens() as f64),
            format!(
                "In {} · Out {} · Cache {}",
                compact_number((summary.input + summary.cache_write) as f64),
                compact_number((summary.output + summary.reasoning) as f64),
                compact_number((summary.cache_read) as f64)
            ),
        ),
        (
            "Cost",
            money(summary.cost),
            "Estimated at API prices".to_string(),
        ),
    ];
    for chunk in cards.chunks(columns) {
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = CARD_GAP;
            for (label, value, detail) in chunk {
                metric_card(ui, p, label, value, detail, card_width);
            }
        });
        ui.add_space(CARD_GAP);
    }
}

fn efficiency_rows(ui: &mut Ui, p: &Palette, summary: &UsageSummary) {
    let rows: [(&str, Option<String>, &str); 4] = [
        (
            "Cache hit rate",
            summary
                .cache_hit_percent()
                .map(|value| format!("{value:.1}%")),
            "Cache reads as a share of input, cache reads and cache writes.",
        ),
        (
            "Cost per session",
            summary.cost_per_session().map(money),
            "Reported cost divided by sessions.",
        ),
        (
            "Tokens per session",
            summary.tokens_per_session().map(compact_number),
            "All tokens (input, output, reasoning, cache) per session.",
        ),
        (
            "Cost per 1M tokens",
            summary
                .cost_per_million_tokens()
                .map(|value| format!("${value:.2}")),
            "Reported cost divided by all tokens, times one million.",
        ),
    ];
    for (label, value, hint) in rows {
        ui.horizontal(|ui| {
            ui.label(
                RichText::new(label)
                    .font(theme::font(theme::TEXT_UI_LABEL))
                    .color(p.fg),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(value.unwrap_or_else(|| "Not enough data".into()))
                        .font(theme::font_mono(theme::TEXT_UI_LABEL))
                        .color(if summary.is_empty() { p.fg_muted } else { p.fg }),
                );
            });
        });
        faint(ui, p, hint);
        ui.add_space(8.0);
    }
}

fn model_breakdown(ui: &mut Ui, p: &Palette, summary: &UsageSummary) {
    if summary.models.is_empty() {
        muted(ui, p, "No model usage recorded in this range.");
        return;
    }
    let header = |ui: &mut Ui, p: &Palette, name: &str, steps: &str, tokens: &str, cost: &str| {
        ui.horizontal(|ui| {
            ui.add_space(0.0);
            ui.add(
                egui::Label::new(
                    RichText::new(name)
                        .font(theme::font_mono(theme::TEXT_MICRO))
                        .color(p.fg_muted),
                )
                .truncate(),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 16.0;
                ui.label(
                    RichText::new(cost)
                        .font(theme::font_mono(theme::TEXT_MICRO))
                        .color(p.fg_muted),
                );
                ui.label(
                    RichText::new(tokens)
                        .font(theme::font_mono(theme::TEXT_MICRO))
                        .color(p.fg_muted),
                );
                ui.label(
                    RichText::new(steps)
                        .font(theme::font_mono(theme::TEXT_MICRO))
                        .color(p.fg_muted),
                );
            });
        });
    };
    // Use a fixed-width name column so numbers line up to the right.
    let width = ui.available_width();
    let _ = width;
    for (index, model) in summary.models.iter().enumerate() {
        if index == 0 {
            header(ui, p, "Model", "Steps", "Tokens", "Cost");
            ui.add_space(4.0);
            divider(ui, p);
            ui.add_space(6.0);
        }
        ui.horizontal(|ui| {
            let name = model.key();
            ui.add(
                egui::Label::new(
                    RichText::new(&name)
                        .font(theme::font_medium(theme::TEXT_UI_LABEL))
                        .color(p.fg),
                )
                .truncate(),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.spacing_mut().item_spacing.x = 16.0;
                ui.label(
                    RichText::new(money(model.cost))
                        .font(theme::font_mono(theme::TEXT_UI_LABEL))
                        .color(p.fg),
                );
                ui.label(
                    RichText::new(compact_number(model.tokens() as f64))
                        .font(theme::font_mono(theme::TEXT_UI_LABEL))
                        .color(p.fg_muted),
                );
                ui.label(
                    RichText::new(compact_number(model.steps as f64))
                        .font(theme::font_mono(theme::TEXT_UI_LABEL))
                        .color(p.fg_muted),
                );
            });
        });
        faint(
            ui,
            p,
            &format!(
                "In {} · Out {} · Reasoning {} · Cache read {} · Cache write {}",
                compact_number(model.input as f64),
                compact_number(model.output as f64),
                compact_number(model.reasoning as f64),
                compact_number(model.cache_read as f64),
                compact_number(model.cache_write as f64),
            ),
        );
        ui.add_space(8.0);
        if index + 1 < summary.models.len() {
            divider(ui, p);
            ui.add_space(8.0);
        }
    }
}

fn export_csv(app: &mut RustChamber, summary: &UsageSummary, range: UsageRange) {
    if summary.is_empty() {
        return;
    }
    let today = today_local();
    let csv = rchamber_app::export_csv(&app.model.usage.rows, range, today);
    let name = format!("rustchamber-usage-{}.csv", range.label().to_lowercase());
    let Some(path) = rfd::FileDialog::new()
        .add_filter("CSV", &["csv"])
        .set_file_name(&name)
        .save_file()
    else {
        return;
    };
    match std::fs::write(&path, csv) {
        Ok(()) => app.model.toast(
            rchamber_app::ToastKind::Success,
            format!("Usage exported to {}", path.display()),
        ),
        Err(error) => app.model.toast(
            rchamber_app::ToastKind::Error,
            format!("Could not export usage: {error}"),
        ),
    }
}

fn parse_amount(text: &str) -> Result<Option<f64>, String> {
    let trimmed = text.trim().trim_start_matches('$').trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let value: f64 = trimmed
        .parse()
        .map_err(|_| "Enter a dollar amount such as 2.50.".to_string())?;
    if !value.is_finite() || value < 0.0 {
        return Err("Thresholds cannot be negative.".into());
    }
    Ok(Some(value))
}

fn thresholds_card(ui: &mut Ui, app: &mut RustChamber, p: &Palette, state: &mut UsageUi) {
    let enabled = app.settings.cost_warn_yellow.is_some() || app.settings.cost_warn_red.is_some();
    let mut on = enabled;
    card_with_subtitle(
        ui,
        p,
        "Session cost warnings",
        "Warn when a session gets expensive: the session cost turns yellow, then red once it passes both thresholds. Amounts are what OpenCode reports, which a subscription may not bill.",
        |ui| {
            ui.horizontal(|ui| {
                ui.label(
                    RichText::new("Warn when a session gets expensive")
                        .font(theme::font(theme::TEXT_UI_LABEL))
                        .color(p.fg),
                );
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if widgets::switch(ui, &mut on, p).changed() {
                        if on {
                            let yellow = "2".to_string();
                            let red = "10".to_string();
                            app.settings.cost_warn_yellow = Some(2.0);
                            app.settings.cost_warn_red = Some(10.0);
                            state.yellow = yellow;
                            state.red = red;
                            state.threshold_error = None;
                        } else {
                            app.settings.cost_warn_yellow = None;
                            app.settings.cost_warn_red = None;
                            state.yellow.clear();
                            state.red.clear();
                            state.threshold_error = None;
                        }
                        app.settings.save();
                    }
                });
            });
            if enabled {
                ui.add_space(12.0);
                let mut changed = false;
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Yellow at ($)")
                            .font(theme::font(theme::TEXT_UI_LABEL))
                            .color(p.fg),
                    );
                    ui.add_space(8.0);
                    let invalid = state.threshold_error.is_some();
                    changed |= widgets::text_field_ex(
                        ui,
                        &mut state.yellow,
                        "e.g. 2",
                        invalid,
                        true,
                        p,
                        Id::unique("settings.usage.cost_yellow"),
                    )
                    .changed();
                });
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Red at ($)")
                            .font(theme::font(theme::TEXT_UI_LABEL))
                            .color(p.fg),
                    );
                    ui.add_space(8.0);
                    let invalid = state.threshold_error.is_some();
                    changed |= widgets::text_field_ex(
                        ui,
                        &mut state.red,
                        "e.g. 10",
                        invalid,
                        true,
                        p,
                        Id::unique("settings.usage.cost_red"),
                    )
                    .changed();
                });
                if changed {
                    apply_threshold_text(app, state);
                }
                if let Some(error) = &state.threshold_error {
                    ui.add_space(6.0);
                    ui.horizontal(|ui| {
                        crate::icons::paint(
                            ui,
                            Icon::Warning,
                            Rect::from_center_size(
                                ui.cursor().min + Vec2::splat(7.0),
                                Vec2::splat(13.0),
                            ),
                            p.error_text,
                        );
                        ui.add_space(18.0);
                        ui.add(
                            egui::Label::new(
                                RichText::new(error)
                                    .font(theme::font(theme::TEXT_META))
                                    .color(p.error_text),
                            )
                            .wrap(),
                        );
                    });
                }
                ui.add_space(8.0);
                faint(
                    ui,
                    p,
                    "A one-time notice appears while a session runs after it crosses the yellow threshold. Yellow must be lower than red; invalid values are not saved.",
                );
            }
        },
    );
}

fn apply_threshold_text(app: &mut RustChamber, state: &mut UsageUi) {
    let yellow = parse_amount(&state.yellow);
    let red = parse_amount(&state.red);
    let result = match (yellow, red) {
        (Err(error), _) | (_, Err(error)) => Err(error),
        (Ok(yellow), Ok(red)) => validate_cost_thresholds(yellow, red).map(|_| (yellow, red)),
    };
    match result {
        Ok((yellow, red)) => {
            state.threshold_error = None;
            if app.settings.cost_warn_yellow != yellow || app.settings.cost_warn_red != red {
                app.settings.cost_warn_yellow = yellow;
                app.settings.cost_warn_red = red;
                app.settings.save();
            }
        }
        Err(error) => {
            state.threshold_error = Some(error);
        }
    }
}

fn enabled_providers(app: &RustChamber) -> Vec<QuotaProvider> {
    QuotaProvider::ALL
        .into_iter()
        .filter(|provider| {
            app.settings
                .quota_providers
                .iter()
                .any(|id| id == provider.id())
        })
        .collect()
}

fn quota_fraction_color(p: &Palette, fraction: f32) -> egui::Color32 {
    if fraction >= 0.9 {
        p.red
    } else if fraction >= 0.7 {
        p.warning_text
    } else {
        p.primary
    }
}

fn quota_status_line(ui: &mut Ui, _p: &Palette, icon: Icon, label: &str, color: egui::Color32) {
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 6.0;
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
        crate::icons::paint(ui, icon, rect, color);
        ui.label(
            RichText::new(label)
                .font(theme::font_medium(theme::TEXT_UI_LABEL))
                .color(color),
        );
    });
}

fn quota_window_rows(ui: &mut Ui, p: &Palette, window: &QuotaWindow, now_ms: i64, absolute: bool) {
    let percent = window.percent_used();
    let fraction = window.fraction().unwrap_or(0.0) as f32;
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(&window.label)
                .font(theme::font_medium(theme::TEXT_UI_LABEL))
                .color(p.fg),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            let value_text = match (window.used, window.limit) {
                (Some(used), Some(limit)) => match window.unit {
                    rchamber_app::QuotaUnit::Percent => {
                        format!("{:.1}% used", percent.unwrap_or(0.0))
                    }
                    unit => format!(
                        "{} of {} used{}",
                        compact_decimal(used),
                        compact_decimal(limit),
                        unit.suffix()
                    ),
                },
                _ => "Unknown".into(),
            };
            ui.label(
                RichText::new(value_text)
                    .font(theme::font_mono(theme::TEXT_META))
                    .color(p.fg),
            );
            if let Some(remaining) = window.remaining() {
                ui.label(
                    RichText::new(match window.unit {
                        rchamber_app::QuotaUnit::Percent => {
                            format!("{:.1}% left", 100.0 - percent.unwrap_or(0.0))
                        }
                        unit => format!("{} left{}", compact_decimal(remaining), unit.suffix()),
                    })
                    .font(theme::font_mono(theme::TEXT_MICRO))
                    .color(p.fg_muted),
                );
            }
        });
    });
    ui.add_space(6.0);
    if window.used.is_some() && window.limit.is_some() {
        paint_bar(ui, p, fraction, quota_fraction_color(p, fraction));
    } else {
        paint_bar(ui, p, 0.0, p.primary);
    }
    ui.add_space(6.0);
    let reset = rchamber_app::quota::reset_label(window, now_ms, absolute);
    let pace = rchamber_app::quota::pace_for_window(window, now_ms);
    match (pace, reset) {
        (Some(pace), Some(reset)) => {
            let pace_text = format!("Pace: {}", pace.label());
            let color = match pace {
                Pace::OnTrack => p.success_text,
                Pace::SlightlyFast => p.warning_text,
                Pace::TooFast | Pace::UsedUp => p.error_text,
            };
            quota_status_line(ui, p, Icon::Clock, &format!("{reset} · {pace_text}"), color);
        }
        (Some(pace), None) => {
            let color = match pace {
                Pace::OnTrack => p.success_text,
                Pace::SlightlyFast => p.warning_text,
                Pace::TooFast | Pace::UsedUp => p.error_text,
            };
            quota_status_line(
                ui,
                p,
                Icon::Clock,
                &format!("Pace: {}", pace.label()),
                color,
            );
        }
        (None, Some(reset)) => {
            quota_status_line(ui, p, Icon::Clock, &reset, p.fg_muted);
        }
        (None, None) => {}
    }
}

fn compact_decimal(value: f64) -> String {
    if (value - value.round()).abs() < 0.05 {
        format!("{}", value.round() as i64)
    } else {
        format!("{value:.1}")
    }
}

fn quota_card(
    ui: &mut Ui,
    app: &mut RustChamber,
    p: &Palette,
    state: &mut UsageUi,
    provider: QuotaProvider,
) {
    let mut enabled = app
        .settings
        .quota_providers
        .iter()
        .any(|id| id == provider.id());
    let snapshot = app.model.quota.snapshot(provider).cloned();
    let now_ms = rchamber_app::now_ms() as i64;
    let absolute = app.settings.quota_reset_absolute;
    let mut toggled = false;
    card_with_subtitle(ui, p, provider.label(), provider_hint(provider), |ui| {
        ui.horizontal(|ui| {
            let (icon, label, color): (Icon, String, egui::Color32) = if !enabled {
                (Icon::Circle, "Off (no network)".to_string(), p.fg_muted)
            } else {
                match &snapshot {
                    None => (Icon::Clock, "Not fetched yet".to_string(), p.fg_muted),
                    Some(cached) => match &cached.status {
                        QuotaStatus::Unknown { .. } => {
                            (Icon::Warning, "Unknown".to_string(), p.warning_text)
                        }
                        QuotaStatus::NoWindows => (
                            Icon::Info,
                            "No quota windows reported".to_string(),
                            p.fg_muted,
                        ),
                        QuotaStatus::Windows { windows } => {
                            (Icon::ChartBar, windows_label(windows.len()), p.success_text)
                        }
                    },
                }
            };
            quota_status_line(ui, p, icon, &label, color);
            if let Some(cached) = &snapshot {
                ui.label(
                    RichText::new(format!(
                        "Updated {}",
                        relative_time(cached.fetched_at_ms as f64)
                    ))
                    .font(theme::font(theme::TEXT_MICRO))
                    .color(p.fg_faint),
                );
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let mut on = enabled;
                if widgets::switch(ui, &mut on, p).changed() {
                    enabled = on;
                    toggled = true;
                }
            });
        });
        if toggled {
            if enabled {
                if !app
                    .settings
                    .quota_providers
                    .iter()
                    .any(|id| id == provider.id())
                {
                    app.settings.quota_providers.push(provider.id().to_string());
                }
            } else {
                app.settings
                    .quota_providers
                    .retain(|id| id != provider.id());
            }
            app.settings.save();
            if enabled {
                let ids = enabled_providers(app)
                    .into_iter()
                    .map(|item| item.id().to_string())
                    .collect();
                app.backend.send(Action::QuotaRefresh { providers: ids });
            }
        }
        if !enabled {
            ui.add_space(6.0);
            faint(
                ui,
                p,
                "Off: this provider's endpoint is not contacted. Switch on to look up quota windows.",
            );
            return;
        }
        let Some(cached) = snapshot else {
            ui.add_space(6.0);
            muted(ui, p, "Fetching the last-known values…");
            return;
        };
        ui.add_space(8.0);
        divider(ui, p);
        ui.add_space(8.0);
        match &cached.status {
            QuotaStatus::Unknown { detail } => {
                ui.horizontal(|ui| {
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                    crate::icons::paint(ui, Icon::Warning, rect, p.warning_text);
                    ui.add(
                        egui::Label::new(
                            RichText::new(detail)
                                .font(theme::font(theme::TEXT_META))
                                .color(p.fg_muted),
                        )
                        .wrap(),
                    );
                });
                ui.add_space(4.0);
                faint(
                    ui,
                    p,
                    "Quota values are unknown right now. No prompts were sent.",
                );
            }
            QuotaStatus::NoWindows => {
                muted(
                    ui,
                    p,
                    "The provider answered but reported no quota windows for this account. Nothing else is shown.",
                );
            }
            QuotaStatus::Windows { windows } => {
                if windows.is_empty() {
                    muted(ui, p, "No quota windows reported.");
                }
                for (index, window) in windows.iter().enumerate() {
                    if index > 0 {
                        ui.add_space(8.0);
                        divider(ui, p);
                        ui.add_space(8.0);
                    }
                    quota_window_rows(ui, p, window, now_ms, absolute);
                }
                if !cached.is_fresh(now_ms) {
                    ui.add_space(8.0);
                    faint(ui, p, "Last known values from the cache.");
                }
            }
        }
    });
    let _ = state;
}

fn windows_label(count: usize) -> String {
    if count == 1 {
        "1 window".into()
    } else {
        format!("{count} windows")
    }
}

fn provider_hint(provider: QuotaProvider) -> &'static str {
    match provider {
        QuotaProvider::Claude => {
            "Unofficial usage endpoint. Reads the local Claude Code sign-in; the token never leaves this request and is never logged."
        }
        QuotaProvider::Codex => {
            "Unofficial usage endpoint. Reads the local Codex CLI sign-in; the token never leaves this request and is never logged."
        }
        QuotaProvider::Copilot => {
            "Unofficial usage endpoint. Uses GH_TOKEN, GITHUB_TOKEN or a saved GitHub token; the token is never logged."
        }
    }
}

pub fn show(ui: &mut Ui, app: &mut RustChamber, p: &Palette) {
    let state_id = Id::unique("rchamber.settings.usage.ui");
    let mut state = ui
        .data(|data| data.get_temp::<UsageUi>(state_id))
        .unwrap_or_default();
    if !state.thresholds_init {
        state.thresholds_init = true;
        state.yellow = app
            .settings
            .cost_warn_yellow
            .map(|value| format!("{value}"))
            .unwrap_or_default();
        state.red = app
            .settings
            .cost_warn_red
            .map(|value| format!("{value}"))
            .unwrap_or_default();
    }
    if !state.requested_usage {
        state.requested_usage = true;
        app.backend.send(Action::UsageLoad);
    }
    if !state.requested_quota {
        state.requested_quota = true;
        app.backend.send(Action::QuotaLoad);
    }
    let enabled = enabled_providers(app);
    if !state.quota_refresh_started && app.model.quota.loaded {
        state.quota_refresh_started = true;
        let now_ms = rchamber_app::now_ms() as i64;
        let stale = enabled.iter().any(|provider| {
            app.model
                .quota
                .snapshot(*provider)
                .is_none_or(|cached| !cached.is_fresh(now_ms))
        });
        if stale {
            let ids = enabled
                .iter()
                .map(|provider| provider.id().to_string())
                .collect();
            app.backend.send(Action::QuotaRefresh { providers: ids });
        }
    }

    let today = today_local();
    let summary = summarize(&app.model.usage.rows, state.range, today);
    let builds = app.model.usage.rows.len();
    let projects = app.model.usage.projects;

    page_column(ui, |ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        page_header(
            ui,
            p,
            "Usage & Stats",
            "Local usage rolled up from assistant message metadata. Numbers are kept on this machine, survive session deletion, and are never uploaded or included in exports.",
        );

        // Range chips + actions.
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing.x = 6.0;
            ui.spacing_mut().item_spacing.y = 6.0;
            for range in UsageRange::ALL {
                let selected = state.range == range;
                if widgets::chip(ui, range.label(), None, selected, p).clicked() {
                    state.range = range;
                }
            }
            ui.add_space(8.0);
            if widgets::button(
                ui,
                "Sync now",
                Some(Icon::Refresh),
                widgets::ButtonVariant::Outline,
                widgets::ButtonSize::Sm,
                p,
            )
            .on_hover_text("Re-read sessions from the connected server into the local roll-up")
            .clicked()
            {
                app.backend.send(Action::UsageSyncNow);
            }
            let can_export = !summary.is_empty();
            let response = widgets::button_ex(
                ui,
                "Export CSV",
                Some(Icon::Download),
                widgets::ButtonVariant::Outline,
                widgets::ButtonSize::Sm,
                can_export,
                p,
            );
            let response = if can_export {
                response
            } else {
                response.on_hover_text("Nothing to export in this range")
            };
            if response.clicked() {
                export_csv(app, &summary, state.range);
            }
        });
        ui.add_space(14.0);

        if let Some(error) = &app.model.usage.error {
            card(ui, p, "Usage store unavailable", |ui| {
                ui.horizontal(|ui| {
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                    crate::icons::paint(ui, Icon::Warning, rect, p.warning_text);
                    ui.add(
                        egui::Label::new(
                            RichText::new(error)
                                .font(theme::font(theme::TEXT_META))
                                .color(p.warning_text),
                        )
                        .wrap(),
                    );
                });
                ui.add_space(6.0);
                muted(
                    ui,
                    p,
                    "The local usage store could not be read. Syncs will rebuild it when possible.",
                );
            });
        }

        if !app.model.usage.loaded && app.model.usage.error.is_none() {
            card(ui, p, "Loading usage…", |ui| {
                muted(ui, p, "Reading the local usage roll-up.");
            });
        } else if summary.is_empty() {
            card(ui, p, "No usage recorded yet", |ui| {
                muted(
                    ui,
                    p,
                    "Usage is rolled up locally from assistant messages after sessions run. Start a session, or choose Sync now to re-read existing sessions from the connected server.",
                );
                ui.add_space(8.0);
                faint(
                    ui,
                    p,
                    "Fresh installs start empty. Nothing is estimated or filled in.",
                );
            });
        } else {
            metric_cards(ui, p, &summary);

            card_with_subtitle(
                ui,
                p,
                "Daily activity",
                "Steps per day in the selected range. Hover a bar for steps, tokens and cost.",
                |ui| {
                    daily_bars(ui, p, &summary);
                },
            );

            let wide = ui.available_width() >= 620.0;
            if wide {
                let column = ((ui.available_width() - CARD_GAP) / 2.0).max(0.0);
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = CARD_GAP;
                    ui.allocate_ui_with_layout(
                        Vec2::new(column, 0.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_width(column);
                            ui.spacing_mut().item_spacing = Vec2::ZERO;
                            card_with_subtitle(
                                ui,
                                p,
                                "Efficiency",
                                "Computed from the totals in this range.",
                                |ui| efficiency_rows(ui, p, &summary),
                            );
                        },
                    );
                    ui.allocate_ui_with_layout(
                        Vec2::new(column, 0.0),
                        Layout::top_down(Align::Min),
                        |ui| {
                            ui.set_width(column);
                            ui.spacing_mut().item_spacing = Vec2::ZERO;
                            card_with_subtitle(
                                ui,
                                p,
                                "Model breakdown",
                                "Sorted by reported cost, then tokens.",
                                |ui| model_breakdown(ui, p, &summary),
                            );
                        },
                    );
                });
                ui.add_space(CARD_GAP);
            } else {
                card_with_subtitle(
                    ui,
                    p,
                    "Efficiency",
                    "Computed from the totals in this range.",
                    |ui| efficiency_rows(ui, p, &summary),
                );
                card_with_subtitle(
                    ui,
                    p,
                    "Model breakdown",
                    "Sorted by reported cost, then tokens.",
                    |ui| model_breakdown(ui, p, &summary),
                );
            }

            card_with_subtitle(ui, p, "How these numbers are counted", "", |ui| {
                muted(
                    ui,
                    p,
                    "Cost is estimated at API prices unless the provider reports billed cost. Amounts are what OpenCode reports; a subscription may not bill them.",
                );
                ui.add_space(6.0);
                faint(
                    ui,
                    p,
                    &format!(
                        "Local roll-up: {} across {} · {}. Day keys use this computer's time zone. Kept on this machine, deleted sessions included.",
                        rchamber_app::format::plural(builds, "row", "rows"),
                        rchamber_app::format::plural(projects, "project", "projects"),
                        "day keys in local time"
                    ),
                );
            });
        }

        thresholds_card(ui, app, p, &mut state);

        // Quota cards.
        let mut refresh = false;
        card_with_subtitle(
            ui,
            p,
            "Provider quotas (opt-in)",
            "Unofficial provider endpoints; they may change or stop working. Nothing is contacted until a provider is switched on. Values are cached locally as last-known, so cards keep working offline. No prompts are sent.",
            |ui| {
                let mut absolute = app.settings.quota_reset_absolute;
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("Show absolute reset times")
                            .font(theme::font(theme::TEXT_UI_LABEL))
                            .color(p.fg),
                    );
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if widgets::switch(ui, &mut absolute, p).changed() {
                            app.settings.quota_reset_absolute = absolute;
                            app.settings.save();
                        }
                    });
                });
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    let can_refresh = !enabled.is_empty();
                    let response = widgets::button_ex(
                        ui,
                        "Refresh quotas",
                        Some(Icon::Refresh),
                        widgets::ButtonVariant::Outline,
                        widgets::ButtonSize::Sm,
                        can_refresh,
                        p,
                    );
                    let response = if can_refresh {
                        response.on_hover_text("Contacts only the providers switched on below")
                    } else {
                        response.on_hover_text("Switch on a provider to enable refresh")
                    };
                    if response.clicked() {
                        refresh = true;
                    }
                    faint(
                        ui,
                        p,
                        &if can_refresh {
                            format!(
                                "Contacts {} now; cached values stay when offline.",
                                enabled
                                    .iter()
                                    .map(|provider| provider.label())
                                    .collect::<Vec<_>>()
                                    .join(", ")
                            )
                        } else {
                            "All providers are off, so no network request is made.".into()
                        },
                    );
                });
            },
        );
        for provider in QuotaProvider::ALL {
            quota_card(ui, app, p, &mut state, provider);
        }
        if refresh {
            let ids = enabled
                .iter()
                .map(|provider| provider.id().to_string())
                .collect();
            app.backend.send(Action::QuotaRefresh { providers: ids });
        }

        // Local data controls.
        card_with_subtitle(
            ui,
            p,
            "Local usage data",
            "usage.sqlite lives in the RustChamber config folder, is written with private permissions, is never sealed by the vault and is never included in exports.",
            |ui| {
                if state.reset_confirm {
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::Label::new(
                                RichText::new("Clear the whole roll-up? Deleted sessions cannot be recovered.")
                                    .font(theme::font(theme::TEXT_META))
                                    .color(p.warning_text),
                            )
                            .wrap(),
                        );
                    });
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if widgets::destructive_button(
                            ui,
                            "Reset usage history",
                            Some(Icon::Trash),
                            p,
                        )
                        .clicked()
                        {
                            state.reset_confirm = false;
                            app.backend.send(Action::UsageReset);
                            app.model.toast(
                                rchamber_app::ToastKind::Info,
                                "Usage history cleared; re-syncing sessions from the server.",
                            );
                        }
                        if widgets::outline_button(ui, "Cancel", None, p).clicked() {
                            state.reset_confirm = false;
                        }
                    });
                } else if widgets::outline_button(ui, "Reset usage history…", Some(Icon::Trash), p)
                    .clicked()
                {
                    state.reset_confirm = true;
                }
                ui.add_space(8.0);
                faint(
                    ui,
                    p,
                    "Rebuild: deleting usage.sqlite or resetting here clears the roll-up; RustChamber then re-syncs sessions that still exist on the connected server.",
                );
            },
        );

        if app.settings.cost_warn_yellow.is_some() {
            let level = classify_cost(
                summary.cost,
                app.settings.cost_warn_yellow,
                app.settings.cost_warn_red,
            );
            if level != CostLevel::Normal {
                let color = if level == CostLevel::Red {
                    p.error_text
                } else {
                    p.warning_text
                };
                ui.horizontal(|ui| {
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(14.0), Sense::hover());
                    crate::icons::paint(ui, Icon::Warning, rect, color);
                    ui.label(
                        RichText::new(format!(
                            "Total cost in this range: {} ({})",
                            money(summary.cost),
                            level.label()
                        ))
                        .font(theme::font_medium(theme::TEXT_UI_LABEL))
                        .color(color),
                    );
                });
            }
        }
    });

    ui.data_mut(|data| data.insert_temp(state_id, state));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_amount_accepts_dollar_prefix_and_rejects_garbage() {
        assert_eq!(parse_amount("2"), Ok(Some(2.0)));
        assert_eq!(parse_amount(" $2.50 "), Ok(Some(2.5)));
        assert_eq!(parse_amount(""), Ok(None));
        assert!(parse_amount("abc").is_err());
        assert!(parse_amount("-3").is_err());
        assert!(parse_amount("NaN").is_err());
    }

    #[test]
    fn quota_bar_colour_thresholds() {
        let palette = crate::theme::Palette::dark();
        assert_eq!(quota_fraction_color(&palette, 0.2), palette.primary);
        assert_eq!(quota_fraction_color(&palette, 0.75), palette.warning_text);
        assert_eq!(quota_fraction_color(&palette, 0.95), palette.red);
    }

    #[test]
    fn quota_status_labels_are_explicit() {
        assert_eq!(windows_label(1), "1 window");
        assert_eq!(windows_label(3), "3 windows");
        let none = QuotaStatus::NoWindows;
        assert_eq!(none.label(), "No quota windows reported");
        let unknown = QuotaStatus::Unknown { detail: "x".into() };
        assert_eq!(unknown.label(), "Unknown");
    }

    #[test]
    fn compact_decimal_trims_whole_numbers() {
        assert_eq!(compact_decimal(300.0), "300");
        assert_eq!(compact_decimal(12.5), "12.5");
        assert_eq!(compact_decimal(99.96), "100");
    }
}

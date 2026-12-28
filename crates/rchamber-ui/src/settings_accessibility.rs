use eframe::egui::{self, Align, Layout, RichText, Stroke, Ui, Vec2};

use crate::app::RustChamber;
use crate::motion;
use crate::settings::{page_column, page_header};
use crate::theme::{self, Palette};
use crate::widgets;

const CARD_GAP: f32 = 16.0;
const ROW_GAP: f32 = 14.0;
const SECTION_GAP: f32 = 8.0;
const CONTRAST_GOOD: f32 = 7.0;
const CONTRAST_AA: f32 = 4.5;
const CONTRAST_UI: f32 = 3.0;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct DisplayState {
    high_contrast: bool,
    reduced_motion: bool,
}

pub fn show(ui: &mut Ui, app: &mut RustChamber, p: &Palette) {
    let p = p.clone();
    page_column(ui, |ui| {
        ui.spacing_mut().item_spacing = Vec2::ZERO;
        page_header(
            ui,
            &p,
            "Accessibility",
            "Screen-reader support, contrast, motion, and keyboard access.",
        );

        let mut state = DisplayState {
            high_contrast: app.settings.high_contrast,
            reduced_motion: app.settings.reduce_motion || !app.settings.appearance.animated,
        };
        let mut changed = false;
        card(ui, &p, "Display and motion", |ui| {
            changed = display_controls(ui, &p, &mut state);
            ui.add_space(SECTION_GAP);
            note(
                ui,
                &p,
                "Environment overrides: RCHAMBER_HIGH_CONTRAST=1 enables high contrast and RCHAMBER_REDUCED_MOTION=1 stops transitions and activity animation for the whole run.",
            );
        });
        if changed {
            app.settings.high_contrast = state.high_contrast;
            app.settings.reduce_motion = state.reduced_motion;
            app.settings.appearance.animated = !state.reduced_motion;
            motion::set_reduced_motion(state.reduced_motion);
            app.apply_theme(ui.ctx());
            app.settings.save();
        }

        let active_palette = app.palette.clone();
        card(ui, &p, "Current contrast", |ui| {
            note(
                ui,
                &p,
                if active_palette.high_contrast {
                    "High contrast is strengthening text, borders, focus rings, and surface fills."
                } else {
                    "Standard palette. Body text targets 4.5:1; turn on high contrast for 7:1+ targets."
                },
            );
            ui.add_space(SECTION_GAP);
            for (label, ratio) in contrast_summary(&active_palette) {
                let floor = if label == "Borders" || label == "Focus ring" {
                    CONTRAST_UI
                } else {
                    CONTRAST_AA
                };
                let strong =
                    ratio >= CONTRAST_GOOD || (floor == CONTRAST_UI && ratio >= CONTRAST_UI);
                contrast_row(ui, &p, label, ratio, strong);
            }
        });

        card(ui, &p, "Screen readers", |ui| {
            paragraph(
                ui,
                &p,
                "RustChamber publishes its interface through AccessKit whenever a screen reader is active. Controls expose their role, accessible name, and state instead of relying on painted pixels.",
            );
            ui.add_space(SECTION_GAP);
            for (platform, reader) in [
                ("Windows", "Narrator, NVDA, or JAWS through UI Automation."),
                ("macOS", "VoiceOver through the AppKit accessibility tree."),
                ("Linux", "Orca through AT-SPI."),
            ] {
                detail_row(ui, &p, platform, reader);
            }
            ui.add_space(SECTION_GAP);
            paragraph(
                ui,
                &p,
                "Named controls include push buttons, icon-only buttons, tabs, toggles, radio segments, sliders, combo boxes, text fields, menu items, settings navigation rows, rail items, and onboarding tiles. The first-run sheet and product tour are modal dialogs: each exposes its dialog role and title, keeps focus inside the sheet while open, and restores focus to the control that opened it when it closes.",
            );
        });

        card(ui, &p, "Keyboard paths", |ui| {
            let command = |key: &str| widgets::shortcut_label(key);
            for (label, detail) in [
                ("Command palette", command("K")),
                ("Settings", command(",")),
                ("New session", command("N")),
                ("Toggle sidebar", command("B")),
                ("Toggle terminal", command("J")),
                ("Focus and activate", "Tab / Shift+Tab moves focus; Enter or Space activates the focused control.".into()),
                ("Menus and settings navigation", "Up/Down and Home/End move between items; Enter activates; Escape closes overlays.".into()),
                ("First-run sheet", "Tab / Shift+Tab stays inside; Left/Right moves between the Welcome tiles; Enter or Space activates a tile or button; Esc skips on Welcome, goes back on Local or Remote, and finishes on Ready.".into()),
                ("Product tour", "Left/Right changes slides; the dots are named buttons with the current slide marked; Enter on Continue advances or adds a project on the last slide; Esc skips the tour.".into()),
                ("Composer", "Type / for commands, @ for files, $ for skills, and # for snippets.".into()),
            ] {
                detail_row(ui, &p, label, &detail);
            }
            ui.add_space(SECTION_GAP);
            paragraph(
                ui,
                &p,
                "Global shortcuts can be reviewed and rebound in Settings → Shortcuts. Tab order follows the visual reading order of each surface.",
            );
        });

        card(ui, &p, "Known limitations", |ui| {
            for limitation in [
                "The terminal is a custom canvas: keyboard input and selection work, but individual cells are not exposed as text to screen readers.",
                "The git commit graph and diff canvases are painted visuals; surrounding controls, summaries, and file lists carry the accessible labels.",
                "Extension panels and agent UI blocks expose basic roles for buttons, labels, and inputs; custom extension visuals may miss labels or contrast targets.",
                "Streaming chat and background status updates are not announced as live regions; move focus to the message or status list to review them.",
                "First-run checklist rows, probe result banners, and the Ready status are named Status or Alert nodes whose text updates with backend state. egui 0.37 has no live-region announcement, so a screen reader announces the new text when focus moves to the row; a manual Narrator or VoiceOver pass is required for full confirmation.",
                "Painted product-tour previews are labelled images as a whole; their individual mock rows are decorative rather than separate accessible controls.",
                "Custom brand accents, syntax themes, and terminal ANSI colors can fall below target contrast even with high contrast enabled.",
                "Some older custom-painted controls outside settings and onboarding have not been audited yet and may be announced by role only.",
            ] {
                bullet(ui, &p, limitation);
            }
        });
    });
}

fn display_controls(ui: &mut Ui, p: &Palette, state: &mut DisplayState) -> bool {
    let mut changed = false;
    toggle_row(
        ui,
        p,
        "High contrast",
        "Raises text and border contrast to WCAG AAA levels, makes focus rings opaque, and flattens translucent fills.",
        |ui| {
            let response = widgets::checkbox(ui, &mut state.high_contrast, p);
            widgets::name(&response, "High contrast");
            if response.clicked() {
                changed = true;
            }
        },
    );
    ui.add_space(ROW_GAP);
    toggle_row(
        ui,
        p,
        "Reduced motion",
        "Stops transitions, popup scaling, spinners, scrolling animations, and blinking activity markers.",
        |ui| {
            let response = widgets::checkbox(ui, &mut state.reduced_motion, p);
            widgets::name(&response, "Reduced motion");
            if response.clicked() {
                changed = true;
            }
        },
    );
    changed
}

fn card(ui: &mut Ui, p: &Palette, title: &str, add: impl FnOnce(&mut Ui)) {
    egui::Frame::new()
        .fill(p.card)
        .stroke(Stroke::new(theme::HAIRLINE, p.border))
        .corner_radius(theme::radius::XL)
        .inner_margin(theme::SPACE_4)
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.spacing_mut().item_spacing = Vec2::ZERO;
            ui.label(
                RichText::new(title)
                    .font(theme::font_semibold(theme::TEXT_UI_LABEL))
                    .color(p.fg),
            );
            ui.add_space(12.0);
            add(ui);
        });
    ui.add_space(CARD_GAP);
}

fn toggle_row(ui: &mut Ui, p: &Palette, title: &str, description: &str, add: impl FnOnce(&mut Ui)) {
    let available = ui.available_width();
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        let control_width = 44.0;
        let text_width = (available - control_width - 12.0).max(120.0);
        ui.allocate_ui_with_layout(
            Vec2::new(text_width, 0.0),
            Layout::top_down(Align::Min),
            |ui| {
                ui.set_width(text_width);
                ui.spacing_mut().item_spacing = Vec2::new(0.0, 2.0);
                ui.label(
                    RichText::new(title)
                        .font(theme::font_medium(theme::TEXT_UI_LABEL))
                        .color(p.fg),
                );
                ui.add(
                    egui::Label::new(
                        RichText::new(description)
                            .font(theme::font(theme::TEXT_META))
                            .color(p.fg_muted),
                    )
                    .wrap(),
                );
            },
        );
        ui.with_layout(Layout::right_to_left(Align::Min), |ui| {
            add(ui);
        });
    });
}

fn contrast_row(ui: &mut Ui, p: &Palette, label: &str, ratio: f32, strong: bool) {
    let width = ui.available_width();
    let (rect, _) =
        ui.allocate_exact_size(Vec2::new(width, theme::LINE_LABEL), egui::Sense::hover());
    ui.painter().text(
        egui::Pos2::new(rect.left(), rect.center().y),
        egui::Align2::LEFT_CENTER,
        label,
        theme::font(theme::TEXT_UI_LABEL),
        p.fg,
    );
    let verdict = if strong { "strong" } else { "standard" };
    ui.painter().text(
        egui::Pos2::new(rect.right(), rect.center().y),
        egui::Align2::RIGHT_CENTER,
        format!("{ratio:.1}:1 ({verdict})"),
        theme::font_mono(theme::TEXT_META),
        if strong { p.success_text } else { p.fg_muted },
    );
}

fn detail_row(ui: &mut Ui, p: &Palette, label: &str, detail: &str) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 12.0;
        let width = (ui.available_width() - 112.0 - 12.0).max(120.0);
        ui.allocate_ui_with_layout(
            Vec2::new(112.0_f32.min(ui.available_width()), 0.0),
            Layout::top_down(Align::Min),
            |ui| {
                ui.label(
                    RichText::new(label)
                        .font(theme::font_medium(theme::TEXT_META))
                        .color(p.fg),
                );
            },
        );
        ui.allocate_ui_with_layout(Vec2::new(width, 0.0), Layout::top_down(Align::Min), |ui| {
            ui.set_width(width);
            ui.add(
                egui::Label::new(
                    RichText::new(detail)
                        .font(theme::font(theme::TEXT_META))
                        .color(p.fg_muted),
                )
                .wrap(),
            );
        });
    });
    ui.add_space(6.0);
}

fn note(ui: &mut Ui, p: &Palette, text: &str) {
    ui.add(
        egui::Label::new(
            RichText::new(text)
                .font(theme::font(theme::TEXT_META))
                .color(p.fg_muted),
        )
        .wrap(),
    );
}

fn paragraph(ui: &mut Ui, p: &Palette, text: &str) {
    ui.add(
        egui::Label::new(
            RichText::new(text)
                .font(theme::font(theme::TEXT_UI_LABEL))
                .color(p.fg_muted),
        )
        .wrap(),
    );
}

fn bullet(ui: &mut Ui, p: &Palette, text: &str) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing.x = 8.0;
        ui.label(
            RichText::new("•")
                .font(theme::font(theme::TEXT_META))
                .color(p.fg_muted),
        );
        let width = ui.available_width().max(120.0);
        ui.allocate_ui_with_layout(Vec2::new(width, 0.0), Layout::top_down(Align::Min), |ui| {
            ui.set_width(width);
            ui.add(
                egui::Label::new(
                    RichText::new(text)
                        .font(theme::font(theme::TEXT_META))
                        .color(p.fg_muted),
                )
                .wrap(),
            );
        });
    });
    ui.add_space(6.0);
}

fn contrast_summary(p: &Palette) -> [(&'static str, f32); 4] {
    [
        ("Body text", theme::contrast_ratio(p.bg.blend(p.body), p.bg)),
        (
            "Muted text",
            theme::contrast_ratio(p.bg.blend(p.fg_muted), p.bg),
        ),
        ("Borders", theme::contrast_ratio(p.bg.blend(p.border), p.bg)),
        (
            "Focus ring",
            theme::contrast_ratio(p.bg.blend(p.focus_ring), p.bg),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::a11y;

    #[test]
    fn high_contrast_improves_the_contrast_summary() {
        for base in [Palette::dark(), Palette::light()] {
            let strong = a11y::adjust_palette(base.clone(), true);
            let standard = contrast_summary(&base);
            let upgraded = contrast_summary(&strong);
            for (index, (label, standard_ratio)) in standard.iter().enumerate() {
                let (_, upgraded_ratio) = upgraded[index];
                assert!(
                    upgraded_ratio > *standard_ratio,
                    "{label} did not improve: {standard_ratio:.2} -> {upgraded_ratio:.2}"
                );
                let floor = if *label == "Borders" || *label == "Focus ring" {
                    CONTRAST_UI
                } else {
                    CONTRAST_AA
                };
                assert!(upgraded_ratio >= floor, "{label} is {upgraded_ratio:.2}:1");
            }
            assert!(upgraded[0].1 >= CONTRAST_GOOD);
            assert!(upgraded[1].1 >= CONTRAST_AA);
            assert!(upgraded[2].1 >= CONTRAST_UI);
            assert!(upgraded[3].1 >= CONTRAST_UI);
        }
    }

    #[test]
    fn display_controls_use_named_checkboxes() {
        let ctx = egui::Context::default();
        ctx.enable_accesskit();
        let p = Palette::dark();
        let mut state = DisplayState::default();
        let mut changed = false;
        let mut output = ctx.run_ui(egui::RawInput::default(), |ui| {
            changed = display_controls(ui, &p, &mut state);
        });
        output.textures_delta.clear();
        assert!(!changed);
        let update = output
            .platform_output
            .accesskit_update
            .as_ref()
            .expect("accesskit tree");
        let labels: Vec<&str> = update
            .nodes
            .iter()
            .filter(|(_, node)| node.role() == egui::Role::CheckBox)
            .filter_map(|(_, node)| node.label())
            .collect();
        assert!(labels.contains(&"High contrast"));
        assert!(labels.contains(&"Reduced motion"));
    }
}

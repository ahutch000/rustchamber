use std::sync::OnceLock;

use eframe::egui::{self, Id};

use crate::theme::Palette;

const HIGH_CONTRAST_KEY: &str = "a11y.high_contrast";
const REDUCED_MOTION_KEY: &str = "a11y.reduced_motion";

fn env_flag(keys: &[&str]) -> bool {
    keys.iter()
        .filter_map(|key| std::env::var(key).ok())
        .any(|value| {
            matches!(
                value.trim().to_ascii_lowercase().as_str(),
                "1" | "true" | "yes" | "on"
            )
        })
}

/// Whether `RCHAMBER_HIGH_CONTRAST` enables high contrast for this run.
pub fn high_contrast_env() -> bool {
    static ENV: OnceLock<bool> = OnceLock::new();
    *ENV.get_or_init(|| env_flag(&["RCHAMBER_HIGH_CONTRAST"]))
}

/// Whether `RCHAMBER_REDUCED_MOTION` (or the legacy spelling) requests reduced motion.
pub fn reduced_motion_env() -> bool {
    static ENV: OnceLock<bool> = OnceLock::new();
    *ENV.get_or_init(|| env_flag(&["RCHAMBER_REDUCED_MOTION", "RCHAMBER_REDUCE_MOTION"]))
}

pub fn high_contrast_enabled(setting: bool) -> bool {
    setting || high_contrast_env()
}

pub fn reduced_motion_enabled(setting: bool) -> bool {
    setting || reduced_motion_env()
}

/// Applies accessibility adjustments (such as the high-contrast palette) after
/// the normal theme palette is resolved.
pub fn adjust_palette(palette: Palette, high_contrast: bool) -> Palette {
    if high_contrast_enabled(high_contrast) {
        palette.high_contrast()
    } else {
        palette
    }
}

/// Whether the active palette is the high-contrast variant.
pub fn high_contrast_active(ctx: &egui::Context) -> bool {
    ctx.data(|data| data.get_temp::<bool>(Id::unique(HIGH_CONTRAST_KEY)))
        .unwrap_or(false)
}

/// Whether reduced motion is active for this context.
pub fn reduced_motion_active(ctx: &egui::Context) -> bool {
    ctx.data(|data| data.get_temp::<bool>(Id::unique(REDUCED_MOTION_KEY)))
        .unwrap_or(false)
}

/// Applies global accessibility settings (focus rings, AccessKit, motion).
pub fn prepare(ctx: &egui::Context, high_contrast: bool, reduce_motion: bool) {
    let high_contrast = high_contrast_enabled(high_contrast);
    let reduce_motion = reduced_motion_enabled(reduce_motion);
    let was_reduced = reduced_motion_active(ctx);

    ctx.data_mut(|data| {
        data.insert_temp(Id::unique(HIGH_CONTRAST_KEY), high_contrast);
        data.insert_temp(Id::unique(REDUCED_MOTION_KEY), reduce_motion);
        data.insert_temp(Id::unique("settings.reduce_motion"), reduce_motion);
    });

    let mut style = (*ctx.global_style()).clone();
    if reduce_motion {
        // Gate egui's own widget animations and programmatic scroll animations.
        style.animation_time = 0.0;
        style.scroll_animation = egui::style::ScrollAnimation::none();
    } else if was_reduced {
        // Restore what we zeroed earlier; theme::apply_typography normally does this too.
        if style.animation_time <= f32::EPSILON {
            style.animation_time = crate::motion::FAST;
        }
        if style.scroll_animation.duration.max <= f32::EPSILON {
            style.scroll_animation = egui::style::ScrollAnimation::default();
        }
    }
    ctx.set_global_style(style);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::motion;
    use crate::theme::{self, Palette};

    #[test]
    fn normal_palette_is_left_untouched() {
        let base = Palette::dark();
        let adjusted = adjust_palette(base.clone(), false);
        assert_eq!(adjusted.bg, base.bg);
        assert_eq!(adjusted.fg, base.fg);
        assert_eq!(adjusted.border, base.border);
        assert_eq!(adjusted.focus_ring, base.focus_ring);
    }

    #[test]
    fn high_contrast_palette_is_opaque_and_readable() {
        for base in [Palette::dark(), Palette::light()] {
            let palette = adjust_palette(base.clone(), true);
            assert!(palette.high_contrast);
            for (name, color) in [
                ("fg", palette.fg),
                ("body", palette.body),
                ("fg_muted", palette.fg_muted),
                ("fg_faint", palette.fg_faint),
                ("disabled", palette.disabled),
                ("border", palette.border),
                ("border_soft", palette.border_soft),
                ("focus_ring", palette.focus_ring),
                ("hover", palette.hover),
                ("active", palette.active),
                ("selection", palette.selection),
                ("tag_bg", palette.tag_bg),
                ("accent_soft", palette.accent_soft),
                ("edge_muted", palette.edge_muted()),
                ("edge_color", palette.edge_color()),
                ("field_edge", palette.field_edge()),
            ] {
                assert_eq!(color.a(), 255, "{name} must be opaque");
            }
            assert!(
                theme::contrast_ratio(palette.fg, palette.bg) >= 13.5,
                "fg {:.2}",
                theme::contrast_ratio(palette.fg, palette.bg)
            );
            assert!(theme::contrast_ratio(palette.body, palette.bg) >= 13.5);
            assert!(theme::contrast_ratio(palette.fg_muted, palette.bg) >= 7.5);
            assert!(theme::contrast_ratio(palette.fg_faint, palette.bg) >= 5.5);
            assert!(theme::contrast_ratio(palette.disabled, palette.bg) >= 3.9);
            assert!(theme::contrast_ratio(palette.border, palette.bg) >= 3.1);
            assert!(theme::contrast_ratio(palette.focus_ring, palette.bg) >= 6.5);
            assert!(
                theme::contrast_ratio(palette.fg, palette.bg)
                    > theme::contrast_ratio(base.fg, base.bg)
            );
            assert!(
                theme::contrast_ratio(palette.body, palette.bg)
                    > theme::contrast_ratio(base.body, base.bg)
            );
            assert!(
                theme::contrast_ratio(palette.fg_muted, palette.bg)
                    > theme::contrast_ratio(base.fg_muted, base.bg)
            );
            assert!(
                theme::contrast_ratio(palette.fg_faint, palette.bg)
                    > theme::contrast_ratio(base.fg_faint, base.bg)
            );
            assert!(
                theme::contrast_ratio(palette.border, palette.bg)
                    > theme::contrast_ratio(base.border, palette.bg)
            );
            assert!(
                theme::contrast_ratio(palette.focus_ring, palette.bg)
                    > theme::contrast_ratio(base.focus_ring, base.bg)
            );
        }
    }

    #[test]
    fn every_theme_meets_high_contrast_floors() {
        use crate::theme_store;
        for dark in [true, false] {
            for (id, _) in theme_store::theme_options(dark) {
                let normal = theme_store::theme_palette(&id, dark).expect("theme palette");
                let strong = adjust_palette(normal.clone(), true);
                let ratio = |ink: egui::Color32| theme::contrast_ratio(ink, strong.bg);
                let fg_ratio = ratio(strong.fg);
                let body_ratio = ratio(strong.body);
                assert!(fg_ratio >= 7.0, "{id}: fg is {fg_ratio:.2}:1");
                assert!(body_ratio >= 7.0, "{id}: body is {body_ratio:.2}:1");
                assert!(
                    fg_ratio >= theme::contrast_ratio(normal.fg, normal.bg),
                    "{id}: fg did not strengthen"
                );
                assert!(
                    body_ratio >= theme::contrast_ratio(normal.body, normal.bg),
                    "{id}: body did not strengthen"
                );
                assert!(ratio(strong.fg_muted) >= 4.5, "{id}: muted");
                assert!(ratio(strong.fg_faint) >= 4.5, "{id}: faint");
                assert!(ratio(strong.disabled) >= 3.0, "{id}: disabled");
                assert!(ratio(strong.border) >= 3.0, "{id}: border");
                for (name, ink) in [
                    ("primary_text", strong.primary_text),
                    ("error_text", strong.error_text),
                    ("status_error_text", strong.status_error_text),
                    ("status_warning_text", strong.status_warning_text),
                    ("status_success_text", strong.status_success_text),
                    ("status_info_text", strong.status_info_text),
                    ("markdown_link", strong.markdown_link),
                    ("diff_added", strong.diff_added),
                    ("diff_removed", strong.diff_removed),
                    ("diff_modified", strong.diff_modified),
                ] {
                    let value = ratio(ink);
                    assert!(value >= 4.5, "{id}: {name} is {value:.2}:1");
                }
                assert!(
                    theme::contrast_ratio(strong.selection_fg, strong.selection) >= 4.5,
                    "{id}: selection_fg"
                );
                assert!(
                    theme::contrast_ratio(strong.on_primary, strong.primary) >= 4.5,
                    "{id}: on_primary"
                );
                for (name, token) in [
                    ("fg", strong.fg),
                    ("body", strong.body),
                    ("fg_muted", strong.fg_muted),
                    ("fg_faint", strong.fg_faint),
                    ("disabled", strong.disabled),
                    ("border", strong.border),
                    ("border_soft", strong.border_soft),
                    ("focus_ring", strong.focus_ring),
                    ("hover", strong.hover),
                    ("active", strong.active),
                    ("selection", strong.selection),
                    ("tag_bg", strong.tag_bg),
                    ("accent_soft", strong.accent_soft),
                ] {
                    assert_eq!(token.a(), 255, "{id}: {name} must be opaque");
                }
                assert!(strong.edge_muted().a() == 255, "{id}: edge_muted");
                assert!(strong.edge_color().a() == 255, "{id}: edge_color");
                assert!(strong.field_edge().a() == 255, "{id}: field_edge");
                assert!(
                    theme::contrast_ratio(strong.focus_ring, strong.bg) >= 3.0,
                    "{id}: focus ring"
                );
            }
        }
    }

    #[test]
    fn prepare_zeroes_animation_and_snaps_motion_when_reduced() {
        let ctx = egui::Context::default();
        prepare(&ctx, false, true);
        assert!(reduced_motion_active(&ctx));
        let style = ctx.global_style();
        assert_eq!(style.animation_time, 0.0);
        assert_eq!(style.scroll_animation, egui::style::ScrollAnimation::none());
        assert!(motion::reduced_motion(&ctx));

        let value = motion::Motion::new("a11y-reduced-test")
            .with_duration(motion::FAST)
            .value(&ctx, 0.5);
        assert_eq!(value, 0.5);
        assert_eq!(motion::duration_for(&ctx, motion::FAST), 0.0);
        let popup = motion::popup(&ctx, Id::unique("a11y-popup"), true).expect("open popup");
        assert_eq!(popup.offset.y, 0.0);
        assert_eq!(popup.scale, 1.0);

        prepare(&ctx, false, false);
        assert!(!reduced_motion_active(&ctx));
        assert!(ctx.global_style().animation_time > 0.0);
        assert_eq!(
            ctx.global_style().scroll_animation,
            egui::style::ScrollAnimation::default()
        );
    }

    #[test]
    fn prepare_records_high_contrast_state() {
        let ctx = egui::Context::default();
        prepare(&ctx, true, false);
        assert!(high_contrast_active(&ctx));
        assert!(!reduced_motion_active(&ctx));
    }
}

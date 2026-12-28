//! Reusable modal dialog primitive with a scrim, AccessKit dialog name,
//! initial focus, Escape/backdrop dismissal, motion-gated entry and focus
//! restoration. Callers supply the dialog body; overlay state lives in egui's
//! temporary data keyed by the dialog id.

use eframe::egui::{self, Context, Frame, Id, Ui};

use crate::motion;
use crate::theme;

pub const ENTRY_SCALE_FROM: f32 = 0.98;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DismissReason {
    Escape,
    Backdrop,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ModalResult {
    Open,
    Dismissed(DismissReason),
}

impl ModalResult {
    pub fn is_open(self) -> bool {
        matches!(self, Self::Open)
    }

    pub fn cancel_reason(self) -> Option<DismissReason> {
        match self {
            Self::Dismissed(reason) => Some(reason),
            Self::Open => None,
        }
    }
}

pub struct ModalOutcome<R> {
    pub inner: R,
    pub result: ModalResult,
}

/// Persistent per-modal state kept in egui temp data.
#[derive(Clone, Debug, PartialEq)]
pub struct ModalState {
    pub prev_focus: Option<Id>,
    pub opened_at: f64,
    pub initial_focus: Option<Id>,
    pub focus_requested: bool,
}

impl Default for ModalState {
    fn default() -> Self {
        Self {
            prev_focus: None,
            opened_at: 0.0,
            initial_focus: None,
            focus_requested: false,
        }
    }
}

impl ModalState {
    pub fn open(now: f64, prev_focus: Option<Id>, initial_focus: Option<Id>) -> Self {
        Self {
            prev_focus,
            opened_at: now,
            initial_focus,
            focus_requested: false,
        }
    }
}

/// Pure transition from pointer/keyboard input to a modal result.
pub fn interaction_result(
    escape_allowed: bool,
    backdrop_allowed: bool,
    escape_pressed: bool,
    backdrop_clicked: bool,
) -> ModalResult {
    if escape_allowed && escape_pressed {
        ModalResult::Dismissed(DismissReason::Escape)
    } else if backdrop_allowed && backdrop_clicked {
        ModalResult::Dismissed(DismissReason::Backdrop)
    } else {
        ModalResult::Open
    }
}

/// Entry animation progress in `0..=1`; reduced motion snaps to 1.
pub fn entry_progress(elapsed: f64, duration: f32) -> f32 {
    if duration <= f32::EPSILON {
        return 1.0;
    }
    ((elapsed as f32) / duration).clamp(0.0, 1.0)
}

pub fn entry_scale(progress: f32) -> f32 {
    ENTRY_SCALE_FROM + (1.0 - ENTRY_SCALE_FROM) * progress.clamp(0.0, 1.0)
}

fn state_id(id: Id) -> Id {
    id.with("overlay-state")
}

pub struct Modal<'a> {
    id: Id,
    title: &'a str,
    width: Option<f32>,
    frame: Option<Frame>,
    initial_focus: Option<Id>,
    backdrop_color: Option<egui::Color32>,
    escape: bool,
    backdrop: bool,
}

impl<'a> Modal<'a> {
    pub fn new(id: Id, title: &'a str) -> Self {
        Self {
            id,
            title,
            width: None,
            frame: None,
            initial_focus: None,
            backdrop_color: None,
            escape: true,
            backdrop: false,
        }
    }

    pub fn width(mut self, width: f32) -> Self {
        self.width = Some(width);
        self
    }

    /// Replaces the default dialog frame (fill, corner radius, padding, shadow).
    pub fn frame(mut self, frame: Frame) -> Self {
        self.frame = Some(frame);
        self
    }

    pub fn initial_focus(mut self, focus: Option<Id>) -> Self {
        self.initial_focus = focus;
        self
    }

    pub fn escape(mut self, allowed: bool) -> Self {
        self.escape = allowed;
        self
    }

    pub fn backdrop(mut self, allowed: bool) -> Self {
        self.backdrop = allowed;
        self
    }

    /// Replaces the default scrim colour (`p.scrim()`).
    pub fn backdrop_color(mut self, color: egui::Color32) -> Self {
        self.backdrop_color = Some(color);
        self
    }

    pub fn show<R>(self, ctx: &Context, body: impl FnOnce(&mut Ui) -> R) -> ModalOutcome<R> {
        let now = ctx.input(|input| input.time);
        let existing = ctx.data(|data| data.get_temp::<ModalState>(state_id(self.id)));
        let mut state = existing.clone().unwrap_or_else(|| {
            ModalState::open(
                now,
                ctx.memory(|memory| memory.focused()),
                self.initial_focus,
            )
        });
        if !state.focus_requested {
            if let Some(focus) = state.initial_focus {
                ctx.memory_mut(|memory| memory.request_focus(focus));
            }
            state.focus_requested = true;
        }
        let duration = motion::duration_for(ctx, motion::NORMAL);
        let progress = entry_progress(now - state.opened_at, duration);
        if progress < 1.0 {
            ctx.request_repaint_after(std::time::Duration::from_millis(16));
        }

        let p = crate::theme::current_palette(ctx);
        let screen = ctx.content_rect();
        let width = self
            .width
            .unwrap_or(560.0)
            .min((screen.width() - 32.0).max(220.0));
        let frame = self.frame.unwrap_or_else(|| theme::dialog_frame(&p));
        let mut modal = egui::Modal::new(self.id)
            .frame(frame)
            .backdrop_color(self.backdrop_color.unwrap_or_else(|| p.scrim()));
        modal.area = modal.area.accessible_name(self.title);
        let response = modal.show(ctx, |ui| {
            ui.set_width(width);
            ui.set_opacity(progress);
            ui.spacing_mut().item_spacing.y = 8.0;
            body(ui)
        });

        let layer = response.response.layer_id;
        if progress < 1.0 {
            let scale = entry_scale(progress);
            let center = response.response.rect.center().to_vec2();
            ctx.set_transform_layer(
                layer,
                egui::emath::TSTransform::new(center * (1.0 - scale), scale),
            );
        } else {
            ctx.set_transform_layer(layer, egui::emath::TSTransform::IDENTITY);
        }

        let escape_pressed = self.escape
            && response.is_top_modal
            && !response.any_popup_open
            && ctx.input_mut(|input| input.consume_key(egui::Modifiers::NONE, egui::Key::Escape));
        let result = interaction_result(
            self.escape,
            self.backdrop,
            escape_pressed,
            response.backdrop_response.clicked(),
        );
        if result.is_open() {
            ctx.data_mut(|data| data.insert_temp(state_id(self.id), state));
        } else {
            ctx.data_mut(|data| data.remove_temp::<ModalState>(state_id(self.id)));
            if let Some(previous) = state.prev_focus {
                ctx.memory_mut(|memory| memory.request_focus(previous));
            }
        }
        ModalOutcome {
            inner: response.inner,
            result,
        }
    }
}

/// Opens a centered modal with default options: Escape dismisses it with
/// [`DismissReason::Escape`], the backdrop does not, and the dialog exposes its
/// title to AccessKit.
pub fn modal<R>(
    ctx: &Context,
    id: Id,
    title: &str,
    body: impl FnOnce(&mut Ui) -> R,
) -> ModalOutcome<R> {
    Modal::new(id, title).show(ctx, body)
}

/// Restores focus captured when a modal opened and forgets its state. Call
/// this after closing a modal explicitly through a body control.
pub fn restore_focus(ctx: &Context, id: Id) {
    if let Some(state) = ctx.data_mut(|data| data.remove_temp::<ModalState>(state_id(id)))
        && let Some(previous) = state.prev_focus
    {
        ctx.memory_mut(|memory| memory.request_focus(previous));
    }
}

pub fn forget(ctx: &Context, id: Id) {
    ctx.data_mut(|data| {
        data.remove_temp::<ModalState>(state_id(id));
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_and_backdrop_map_to_cancel_reasons() {
        assert_eq!(
            interaction_result(true, false, true, false),
            ModalResult::Dismissed(DismissReason::Escape)
        );
        assert_eq!(
            interaction_result(false, true, true, true),
            ModalResult::Dismissed(DismissReason::Backdrop)
        );
        assert_eq!(
            interaction_result(true, false, false, true),
            ModalResult::Open
        );
        assert_eq!(
            interaction_result(false, false, true, true),
            ModalResult::Open
        );
        assert_eq!(
            ModalResult::Dismissed(DismissReason::Escape).cancel_reason(),
            Some(DismissReason::Escape)
        );
        assert_eq!(ModalResult::Open.cancel_reason(), None);
    }

    #[test]
    fn entry_motion_snaps_when_duration_is_zero() {
        assert_eq!(entry_progress(0.0, 0.0), 1.0);
        assert_eq!(entry_progress(0.0, 0.25), 0.0);
        assert_eq!(entry_progress(0.125, 0.25), 0.5);
        assert_eq!(entry_progress(1.0, 0.25), 1.0);
        assert_eq!(entry_scale(1.0), 1.0);
        assert!((entry_scale(0.0) - ENTRY_SCALE_FROM).abs() < f32::EPSILON);
    }

    #[test]
    fn modal_state_captures_previous_and_initial_focus_once() {
        let previous = Id::unique("previous");
        let initial = Id::unique("initial");
        let mut state = ModalState::open(2.0, Some(previous), Some(initial));
        assert_eq!(state.prev_focus, Some(previous));
        assert_eq!(state.initial_focus, Some(initial));
        assert_eq!(state.opened_at, 2.0);
        assert!(!state.focus_requested);
        state.focus_requested = true;
        assert!(state.focus_requested);
    }
}

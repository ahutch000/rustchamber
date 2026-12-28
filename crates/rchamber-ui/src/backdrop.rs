//! Frosted backdrop for large modals (onboarding and the product tour).
//!
//! egui has no backdrop blur, so we capture the already-rendered application
//! frame with a viewport screenshot (the modal is not drawn on the capture
//! pass), downsample and box-blur it off the paint path, and paint the result
//! full-screen under the modal on later frames. The modal's own translucent
//! backdrop dims the blurred image. If the screenshot never arrives the
//! caller simply falls back to the normal scrim.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use eframe::egui::{
    self, Color32, ColorImage, Context, Id, Order, Pos2, Rect, Sense, TextureHandle,
    TextureOptions, Ui,
};

use crate::theme::Palette;

/// Long side of the downscaled intermediate image, in pixels.
pub const TARGET_LONG_SIDE: usize = 200;
/// Box-blur radius in downscaled pixels.
pub const BLUR_RADIUS: usize = 5;
/// Number of separable box-blur passes.
pub const BLUR_PASSES: usize = 2;
/// Maximum capture attempts before falling back to the plain scrim.
pub const MAX_ATTEMPTS: u32 = 3;
/// Minimum delay between capture attempts.
pub const RETRY_DELAY: f64 = 0.45;
/// How long a pending screenshot may stay unanswered before it counts as lost.
pub const PENDING_TIMEOUT: f64 = 0.75;
/// While the window is being resized, keep the old blur briefly and only
/// recapture once the new size has been stable for this long.
pub const RESIZE_SETTLE: f64 = 0.18;

static NEXT_REQUEST: AtomicU64 = AtomicU64::new(1);
static COMPLETED: Mutex<Option<Completed>> = Mutex::new(None);

struct Completed {
    request_id: u64,
    key: String,
    logical: (i32, i32),
    image: BlurImage,
}

fn completed() -> MutexGuard<'static, Option<Completed>> {
    COMPLETED
        .lock()
        .unwrap_or_else(|poison| poison.into_inner())
}

/// An RGBA image (premultiplied, like [`Color32`]) used by the blur helpers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BlurImage {
    pub width: usize,
    pub height: usize,
    pub pixels: Vec<Color32>,
}

/// Box-averages `src` down so its long side is at most `target_long`.
/// Returns a 1x1 transparent image for degenerate input.
pub fn downsample(src: &[Color32], width: usize, height: usize, target_long: usize) -> BlurImage {
    if width == 0 || height == 0 || src.len() != width * height {
        return BlurImage {
            width: 1,
            height: 1,
            pixels: vec![Color32::TRANSPARENT],
        };
    }
    let long = width.max(height);
    let target = target_long.max(1);
    let (dw, dh) = if long <= target {
        (width, height)
    } else {
        let scale = target as f32 / long as f32;
        (
            ((width as f32 * scale).round() as usize).max(1),
            ((height as f32 * scale).round() as usize).max(1),
        )
    };
    let mut out = Vec::with_capacity(dw * dh);
    for dy in 0..dh {
        let y0 = dy * height / dh;
        let y1 = ((dy + 1) * height).div_ceil(dh).clamp(y0 + 1, height);
        for dx in 0..dw {
            let x0 = dx * width / dw;
            let x1 = ((dx + 1) * width).div_ceil(dw).clamp(x0 + 1, width);
            let mut sum = [0u32; 4];
            let mut count = 0u32;
            for y in y0..y1 {
                let row = &src[y * width + x0..y * width + x1];
                for pixel in row {
                    let channels = pixel.to_array();
                    for (acc, value) in sum.iter_mut().zip(channels) {
                        *acc += u32::from(value);
                    }
                    count += 1;
                }
            }
            let count = count.max(1);
            let avg = |acc: u32| ((acc + count / 2) / count).min(255) as u8;
            out.push(Color32::from_rgba_premultiplied(
                avg(sum[0]),
                avg(sum[1]),
                avg(sum[2]),
                avg(sum[3]),
            ));
        }
    }
    BlurImage {
        width: dw,
        height: dh,
        pixels: out,
    }
}

fn blur_axis(
    src: &[Color32],
    width: usize,
    height: usize,
    radius: usize,
    horizontal: bool,
) -> Vec<Color32> {
    let mut out = vec![Color32::TRANSPARENT; width * height];
    let window = (radius * 2 + 1) as u32;
    let (lines, len) = if horizontal {
        (height, width)
    } else {
        (width, height)
    };
    let index = |line: usize, pos: usize| -> usize {
        if horizontal {
            line * width + pos
        } else {
            pos * width + line
        }
    };
    for line in 0..lines {
        let mut sum = [0u32; 4];
        for offset in 0..=(radius * 2) {
            let pos = offset.saturating_sub(radius).min(len - 1);
            let channels = src[index(line, pos)].to_array();
            for (acc, value) in sum.iter_mut().zip(channels) {
                *acc += u32::from(value);
            }
        }
        for pos in 0..len {
            let avg = |acc: u32| ((acc + window / 2) / window).min(255) as u8;
            out[index(line, pos)] = Color32::from_rgba_premultiplied(
                avg(sum[0]),
                avg(sum[1]),
                avg(sum[2]),
                avg(sum[3]),
            );
            if pos + 1 < len {
                let drop = pos.saturating_sub(radius);
                let add = (pos + radius + 1).min(len - 1);
                let drop_px = src[index(line, drop)].to_array();
                let add_px = src[index(line, add)].to_array();
                for channel in 0..4 {
                    sum[channel] =
                        sum[channel] + u32::from(add_px[channel]) - u32::from(drop_px[channel]);
                }
            }
        }
    }
    out
}

/// One separable box-blur pass (horizontal then vertical) with clamped edges.
pub fn box_blur(image: &BlurImage, radius: usize) -> BlurImage {
    if radius == 0
        || image.width == 0
        || image.height == 0
        || image.pixels.len() != image.width * image.height
    {
        return image.clone();
    }
    let temp = blur_axis(&image.pixels, image.width, image.height, radius, true);
    let pixels = blur_axis(&temp, image.width, image.height, radius, false);
    BlurImage {
        width: image.width,
        height: image.height,
        pixels,
    }
}

/// Full frosted pipeline: downsample, then `passes` box-blur passes.
pub fn frosted(
    src: &[Color32],
    width: usize,
    height: usize,
    target_long: usize,
    radius: usize,
    passes: usize,
) -> BlurImage {
    let mut image = downsample(src, width, height, target_long);
    for _ in 0..passes {
        image = box_blur(&image, radius);
    }
    image
}

/// True when every pixel has the same channels (a blank or failed capture).
pub fn is_uniform(pixels: &[Color32]) -> bool {
    let Some(first) = pixels.first() else {
        return true;
    };
    pixels.iter().all(|pixel| pixel == first)
}

fn build_capture(
    request_id: u64,
    key: &str,
    logical: (i32, i32),
    image: &ColorImage,
) -> Option<Completed> {
    let [width, height] = image.size;
    if width == 0 || height == 0 || image.pixels.len() != width * height {
        return None;
    }
    if is_uniform(&image.pixels) {
        // A blank frame (typically captured before the window is shown).
        return None;
    }
    let blurred = frosted(
        &image.pixels,
        width,
        height,
        TARGET_LONG_SIDE,
        BLUR_RADIUS,
        BLUR_PASSES,
    );
    Some(Completed {
        request_id,
        key: key.to_string(),
        logical,
        image: blurred,
    })
}

#[derive(Clone)]
struct Cache {
    logical: (i32, i32),
    texture: TextureHandle,
}

#[derive(Clone, Copy)]
struct Pending {
    request_id: u64,
    requested_at: f64,
}

#[derive(Clone, Default)]
struct BackdropState {
    first_pass: u64,
    cache: Option<Cache>,
    pending: Option<Pending>,
    attempts: u32,
    next_attempt_at: f64,
    mismatch_since: Option<f64>,
}

fn state_id(key: &str) -> Id {
    Id::unique(("rchamber/backdrop/state", key))
}

fn layer_id(key: &str) -> egui::LayerId {
    egui::LayerId::new(Order::Middle, Id::unique(("rchamber/backdrop/layer", key)))
}

/// Result of [`prepare`] for the current frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backdrop {
    /// The blurred texture was painted under the modal this frame.
    Blurred,
    /// No blur: the modal should use its plain scrim.
    Plain,
    /// A capture is in progress; the caller must return early this frame.
    Pending,
}

/// Modal backdrop colour to use with a given backdrop state. When the blurred
/// texture is behind the modal the scrim is scaled back so the frost stays
/// visible; otherwise the regular opaque-enough scrim is used.
pub fn scrim_for(p: &Palette, backdrop: Backdrop) -> Color32 {
    match backdrop {
        Backdrop::Blurred => p.fade(p.scrim(), if p.dark { 0.52 } else { 0.85 }),
        _ => p.scrim(),
    }
}

/// Dark themes sit on near-black surfaces, so an unmodified blur of the app
/// disappears once the scrim is layered on top. Lift the blurred texture so
/// its shapes stay readable as soft frosted light behind the modal.
pub fn gain_for_palette(pixels: Vec<Color32>, dark: bool) -> Vec<Color32> {
    if !dark {
        return pixels;
    }
    let gain = 2.6_f32;
    pixels
        .into_iter()
        .map(|pixel| {
            let [r, g, b, a] = pixel.to_array();
            let lift = |channel: u8| ((channel as f32 * gain).round().min(255.0) as u8).min(a);
            Color32::from_rgba_premultiplied(lift(r), lift(g), lift(b), a)
        })
        .collect()
}

/// Tint layered over the blurred frame; the modal's own scrim adds the rest.
fn tint(p: &Palette) -> Color32 {
    if p.dark {
        Color32::from_black_alpha(0)
    } else {
        Color32::from_rgba_unmultiplied(22, 20, 18, 64)
    }
}

fn paint_blurred(ctx: &Context, key: &str, screen: Rect, texture: egui::TextureId, p: &Palette) {
    let painter = ctx.layer_painter(layer_id(key));
    painter.image(
        texture,
        screen,
        Rect::from_min_max(Pos2::new(0.0, 0.0), Pos2::new(1.0, 1.0)),
        Color32::WHITE,
    );
    painter.rect_filled(screen, 0.0, tint(p));
}

/// Full-screen, invisible, input-blocking layer shown while the capture is
/// pending. It draws nothing so a screenshot of the capture frame only
/// contains the application itself.
fn paint_blocker(ctx: &Context, key: &str, screen: Rect) {
    egui::Area::new(Id::unique(("rchamber/backdrop/blocker", key)))
        .order(Order::Foreground)
        .fixed_pos(screen.min)
        .show(ctx, |ui: &mut Ui| {
            let (rect, _) = ui.allocate_exact_size(screen.size(), Sense::click_and_drag());
            let _ = rect;
        });
}

/// Call once per frame before showing the modal.
///
/// Returns [`Backdrop::Pending`] while a capture is being taken; the caller
/// must return early for that frame so the modal stays off-screen. Otherwise
/// the modal may be drawn, using [`scrim_for`] as its backdrop colour.
pub fn prepare(ctx: &Context, key: &str, p: &Palette) -> Backdrop {
    if p.high_contrast {
        clear(ctx, key);
        return Backdrop::Plain;
    }
    let pass = ctx.cumulative_pass_nr();
    let now = ctx.input(|input| input.time);
    let screen = ctx.content_rect();
    let logical = (
        (screen.width().round() as i32).max(1),
        (screen.height().round() as i32).max(1),
    );
    let id = state_id(key);
    let mut state = match ctx.data_mut(|data| data.get_temp::<BackdropState>(id)) {
        Some(state) => state,
        None => BackdropState {
            first_pass: pass,
            ..Default::default()
        },
    };
    let save = |ctx: &Context, state: &BackdropState| {
        ctx.data_mut(|data| data.insert_temp(id, state.clone()));
    };

    // Pick up a completed capture for the request we are waiting on.
    if let Some(pending) = state.pending {
        let taken = {
            let mut slot = completed();
            match slot.as_ref() {
                Some(done) if done.request_id == pending.request_id => slot.take(),
                Some(done) if done.request_id < pending.request_id => {
                    // Stale result from an abandoned request.
                    *slot = None;
                    None
                }
                _ => None,
            }
        };
        if let Some(done) = taken {
            state.pending = None;
            if done.logical == logical && done.key == key {
                let pixels = gain_for_palette(done.image.pixels, p.dark);
                let image = ColorImage::new([done.image.width, done.image.height], pixels);
                let texture = ctx.load_texture(
                    format!("rchamber-blur-{key}-{}", done.request_id),
                    image,
                    TextureOptions::LINEAR,
                );
                state.cache = Some(Cache { logical, texture });
                state.attempts = 0;
                state.mismatch_since = None;
            }
        } else if now - pending.requested_at > PENDING_TIMEOUT {
            state.pending = None;
            state.next_attempt_at = now + RETRY_DELAY;
        }
    }

    // Use the cached texture while the window size still matches. On a size
    // change keep the old blur briefly (debounced) so dragging the window does
    // not make the modal flicker, then recapture.
    if let Some(cache) = state.cache.as_ref() {
        if cache.logical == logical {
            state.mismatch_since = None;
            save(ctx, &state);
            paint_blurred(ctx, key, screen, cache.texture.id(), p);
            return Backdrop::Blurred;
        }
        let since = *state.mismatch_since.get_or_insert(now);
        if now - since < RESIZE_SETTLE && state.pending.is_none() {
            save(ctx, &state);
            paint_blurred(ctx, key, screen, cache.texture.id(), p);
            ctx.request_repaint_after(Duration::from_millis(32));
            return Backdrop::Blurred;
        }
        state.cache = None;
        state.mismatch_since = None;
        state.pending = None;
        state.attempts = 0;
        state.next_attempt_at = 0.0;
    }

    if state.attempts >= MAX_ATTEMPTS {
        // The screenshot never produced a usable frame: fall back to the
        // modal's plain scrim.
        save(ctx, &state);
        return Backdrop::Plain;
    }

    if state.pending.is_some() {
        save(ctx, &state);
        paint_blocker(ctx, key, screen);
        ctx.request_repaint_after(Duration::from_millis(16));
        return Backdrop::Pending;
    }

    // Wait one frame after the modal first appears so a modal that was open
    // earlier in the same frame (e.g. onboarding handing over to the tour) is
    // not part of the captured image.
    let can_request = pass > state.first_pass && now >= state.next_attempt_at;
    if can_request {
        let request_id = NEXT_REQUEST.fetch_add(1, Ordering::Relaxed);
        let ctx_cb = ctx.clone();
        let key_cb = key.to_string();
        ctx.request_screenshot(move |image| {
            if let Some(capture) = build_capture(request_id, &key_cb, logical, &image) {
                let mut slot = completed();
                let replace = slot
                    .as_ref()
                    .is_none_or(|existing| existing.request_id < capture.request_id);
                if replace {
                    *slot = Some(capture);
                }
            }
            ctx_cb.request_repaint();
        });
        state.pending = Some(Pending {
            request_id,
            requested_at: now,
        });
        state.attempts += 1;
        save(ctx, &state);
        paint_blocker(ctx, key, screen);
        ctx.request_repaint_after(Duration::from_millis(16));
        return Backdrop::Pending;
    }

    save(ctx, &state);
    paint_blocker(ctx, key, screen);
    ctx.request_repaint_after(Duration::from_millis(16));
    Backdrop::Pending
}

/// Drops the cached texture, pending capture and any completed result for
/// `key`. Call when the modal closes so the next open recaptures a fresh
/// background.
pub fn clear(ctx: &Context, key: &str) {
    ctx.data_mut(|data| {
        let _ = data.remove_temp::<BackdropState>(state_id(key));
    });
    let mut slot = completed();
    if slot.as_ref().is_some_and(|done| done.key == key) {
        *slot = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downsample_produces_nonzero_dimensions() {
        let src = vec![Color32::from_rgb(10, 20, 30); 1280 * 800];
        let small = downsample(&src, 1280, 800, TARGET_LONG_SIDE);
        assert_eq!(small.width, 200);
        assert_eq!(small.height, 125);
        assert_eq!(small.pixels.len(), small.width * small.height);

        let tiny = downsample(&[Color32::from_rgb(1, 2, 3)], 1, 1, TARGET_LONG_SIDE);
        assert_eq!((tiny.width, tiny.height), (1, 1));
        assert_eq!(tiny.pixels, vec![Color32::from_rgb(1, 2, 3)]);

        let tall = vec![Color32::WHITE; 300 * 900];
        let small_tall = downsample(&tall, 300, 900, TARGET_LONG_SIDE);
        assert_eq!(small_tall.width, 67);
        assert_eq!(small_tall.height, 200);

        let empty = downsample(&[], 0, 0, TARGET_LONG_SIDE);
        assert_eq!((empty.width, empty.height), (1, 1));
    }

    #[test]
    fn uniform_image_stays_uniform_through_blur() {
        for target in [TARGET_LONG_SIDE, 64, 512] {
            let src = vec![Color32::from_rgb(37, 84, 121); 640 * 360];
            let blurred = frosted(&src, 640, 360, target, BLUR_RADIUS, BLUR_PASSES);
            assert!(blurred.width > 0 && blurred.height > 0);
            assert_eq!(blurred.pixels.len(), blurred.width * blurred.height);
            assert!(
                blurred
                    .pixels
                    .iter()
                    .all(|pixel| *pixel == Color32::from_rgb(37, 84, 121)),
                "uniform images must blur to the same colour (target {target})"
            );
        }
    }

    #[test]
    fn blur_spreads_a_single_bright_pixel() {
        let (w, h) = (64, 64);
        let mut src = vec![Color32::from_rgb(10, 10, 10); w * h];
        src[32 * w + 32] = Color32::from_rgb(250, 250, 250);
        let blurred = box_blur(&box_blur(&downsample(&src, w, h, w), 4), 4);
        assert_eq!((blurred.width, blurred.height), (w, h));
        let center = blurred.pixels[32 * w + 32];
        let neighbor = blurred.pixels[32 * w + 33];
        let corner = blurred.pixels[0];
        assert!(center.r() > 10 && center.r() < 250);
        assert!(neighbor.r() > 10);
        assert_eq!(corner, Color32::from_rgb(10, 10, 10));
        assert!(center.r() >= neighbor.r());
    }

    #[test]
    fn zero_radius_blur_is_identity() {
        let src = vec![
            Color32::from_rgb(1, 2, 3),
            Color32::from_rgb(4, 5, 6),
            Color32::from_rgb(7, 8, 9),
            Color32::from_rgb(10, 11, 12),
        ];
        let image = BlurImage {
            width: 2,
            height: 2,
            pixels: src.clone(),
        };
        let same = box_blur(&image, 0);
        assert_eq!(same.pixels, src);
    }

    #[test]
    fn uniform_detection() {
        assert!(is_uniform(&[]));
        assert!(is_uniform(&[Color32::BLACK; 4]));
        assert!(!is_uniform(&[
            Color32::BLACK,
            Color32::BLACK,
            Color32::WHITE,
            Color32::BLACK
        ]));
    }

    #[test]
    fn dark_gain_lifts_midtones_and_clamps() {
        let source = vec![
            Color32::from_rgb(20, 40, 100),
            Color32::from_rgb(200, 200, 200),
        ];
        let lifted = gain_for_palette(source.clone(), true);
        assert!(lifted[0].r() > 40);
        assert!(lifted[0].g() > 80);
        assert_eq!(lifted[1], Color32::from_rgb(255, 255, 255));
        // Light themes keep the captured pixels as-is.
        assert_eq!(gain_for_palette(source.clone(), false), source);
    }
}

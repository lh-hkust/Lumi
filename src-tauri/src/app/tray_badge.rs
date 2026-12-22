//! The tray badge (T 4.2 / FR-SH-01-A2, feedback-and-progress §2).
//!
//! The badge is the tray icon's mark of **unseen new archives**: every run
//! that archived new works adds them to a count ([`TrayBadge`]), the icon
//! carries a mark while the count is non-zero, and the count clears when
//! the user looks at the main window (a window focus). It is the passive
//! half of "系统通知 + 托盘角标": it updates on the run's facts alone — the
//! notification switch and 免打扰 do not touch it, because a mark on an
//! icon does not interrupt anyone.
//!
//! A run that archived nothing new leaves the badge as it is (全部跳过
//! 不打扰). The mark itself is painted into the icon's pixels
//! ([`paint_badge`]) and named in the tooltip — the two surfaces every
//! desktop tray offers.
//!
//! The marks render (T 4.7's second mark; U16-A1's third)
//!
//! The tray icon's appearance is **one composition**: since T 4.7 the icon
//! can carry two marks at once — this badge (unseen archives, an opaque
//! blue disc in the bottom-right corner) and the load-shrink episode's
//! amber mark (a sustained-high-CPU episode, bottom-left —
//! `app::load_shrink`'s state). U16-A1 adds the third: the engine
//! pause's slate mark (top-left, `app::tray`'s toggle sets it through
//! the engine's own paused state). All three paint over the same base
//! icon, so no feature may render on its own: a solo repaint would wipe
//! the others' pixels. [`repaint`] is the single entry — it reads every
//! mark's current state and composes pixels and tooltip together (the
//! marks occupy disjoint corners, so they can never overwrite each
//! other). The pause mark reads the **engine** directly (the gate's own
//! paused bit — the mark can never drift from the gate), so the
//! badge's callers never set it.
//!
//! ASSUMPTION (T 4.2): the badge ignores the notification switch and
//! 免打扰. The spec pairs it with the system notification but gates only
//! that one on "新增 ≥1 条才通知"; a mark on an icon interrupts no one, so
//! a user who turned notifications off still sees what was archived.

use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::Arc;

use tauri::{AppHandle, Manager, Runtime};

use crate::app::load_shrink::{MarkState, ShrinkMark};
use crate::app::locale::{document, text_from, DEFAULT_LANGUAGE};
use crate::app::notification::texts;
use crate::app::tray;
use crate::core::acquisition::RunFinished;
use crate::core::acquisition::WorkEngine;

/// Unseen new archives since the user last looked at the main window.
/// Interior mutability over an atomic: the count changes from async tasks
/// and from the window-event router.
#[derive(Debug, Default)]
pub(crate) struct TrayBadge {
    unseen: AtomicI64,
}

/// The unseen count after a finished run added its new entries. A run that
/// archived nothing adds nothing; the count never overflows.
pub(crate) fn badge_after(unseen: i64, new_entries: i64) -> i64 {
    unseen.saturating_add(new_entries.max(0))
}

/// The badge color painted onto the icon: an opaque dot with a light ring,
/// readable on light and dark icon backgrounds alike.
const BADGE_RGB: [u8; 3] = [37, 99, 235];
const RING_RGB: [u8; 3] = [255, 255, 255];

/// The load-shrink mark's color (T 4.7): amber, distinct from the badge's
/// blue at a glance and readable on light and dark icon backgrounds alike
/// (the same light ring under it).
const SHRINK_RGB: [u8; 3] = [217, 119, 6];

/// The pause mark's color (U16-A1): slate — distinct from the badge's
/// blue and the shrink mark's amber at a glance, and deliberately not a
/// warning color: a pause is the user's own action, an inactive state
/// rather than an alarm. Readable on light and dark icon backgrounds
/// alike (the same light ring under it).
const PAUSE_RGB: [u8; 3] = [71, 85, 105];

/// Which corner of the icon a mark's disc sits in. The three marks
/// occupy disjoint corners so the composition can never overwrite the
/// others' pixels.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MarkCorner {
    /// The unseen-archives badge.
    BottomRight,
    /// The load-shrink episode's mark (T 4.7).
    BottomLeft,
    /// The engine pause's mark (U16-A1).
    TopLeft,
}

impl MarkCorner {
    /// The disc's center coordinates for an icon of `edge` pixels (the
    /// disc hugs its corner with the same inset on both axes).
    fn center(self, edge: u32, radius: f64) -> (f64, f64) {
        let near = radius + 1.0;
        let far = f64::from(edge) - radius - 1.0;
        match self {
            MarkCorner::BottomRight => (far, far),
            MarkCorner::BottomLeft => (near, far),
            MarkCorner::TopLeft => (near, near),
        }
    }
}

/// A mark's radius for an icon of edge `edge` pixels: about a fifth of
/// the icon, never smaller than three pixels.
fn badge_radius(edge: u32) -> f64 {
    (f64::from(edge.max(1)) * 0.2).max(3.0)
}

/// Paints one mark's disc onto an icon's RGBA pixels (row-major): a
/// filled disc in the given corner over a light ring, anti-aliased at
/// both edges. Every pixel outside the disc keeps its original color; a
/// disc pixel becomes opaque mark color, blended with what was
/// underneath by its coverage.
fn paint_disc(rgba: &[u8], width: u32, height: u32, corner: MarkCorner, rgb: [u8; 3]) -> Vec<u8> {
    let mut out = rgba.to_vec();
    if width == 0 || height == 0 || rgba.len() != (width * height * 4) as usize {
        return out;
    }
    let edge = width.min(height);
    let radius = badge_radius(edge);
    let (center_x, center_y) = corner.center(edge, radius);
    // The bounding box that can still contain part of the disc.
    let reach = radius + 1.5;
    let first_x = (center_x - reach).max(0.0).floor() as u32;
    let first_y = (center_y - reach).max(0.0).floor() as u32;
    let last_x = (center_x + reach).min(f64::from(width - 1)).ceil() as u32;
    let last_y = (center_y + reach).min(f64::from(height - 1)).ceil() as u32;

    for y in first_y..=last_y {
        for x in first_x..=last_x {
            // Pixel centers are half a pixel in.
            let distance = ((f64::from(x) + 0.5 - center_x).powi(2)
                + (f64::from(y) + 0.5 - center_y).powi(2))
            .sqrt();
            let ring = radius;
            let fill = ring - (f64::from(edge) * 0.06).max(1.0);
            // Coverage of the ring disc, then of the fill disc inside it.
            let ring_coverage = coverage(ring + 0.5 - distance);
            let fill_coverage = coverage(fill + 0.5 - distance);
            if ring_coverage <= 0.0 {
                continue;
            }
            let index = ((y * width + x) * 4) as usize;
            let mut pixel = blend(&out[index..index + 4], RING_RGB, ring_coverage);
            pixel = blend(&pixel, rgb, fill_coverage);
            out[index..index + 4].copy_from_slice(&pixel);
        }
    }
    out
}

/// Paints the unseen-archives badge (an opaque blue disc in the
/// bottom-right corner — [`MarkCorner::BottomRight`]).
pub(crate) fn paint_badge(rgba: &[u8], width: u32, height: u32) -> Vec<u8> {
    paint_disc(rgba, width, height, MarkCorner::BottomRight, BADGE_RGB)
}

/// Paints the load-shrink episode's mark (T 4.7: an opaque amber disc
/// in the bottom-left corner, the state FR-SC-08's 对用户透明 names in
/// the tray without interrupting anyone).
pub(crate) fn paint_shrink_mark(rgba: &[u8], width: u32, height: u32) -> Vec<u8> {
    paint_disc(rgba, width, height, MarkCorner::BottomLeft, SHRINK_RGB)
}

/// Paints the engine pause's mark (U16-A1: an opaque slate disc in the
/// top-left corner — the pause's icon face; the menu label and the
/// tooltip part carry the words, the tray is the only status surface
/// by v1 design).
pub(crate) fn paint_pause_mark(rgba: &[u8], width: u32, height: u32) -> Vec<u8> {
    paint_disc(rgba, width, height, MarkCorner::TopLeft, PAUSE_RGB)
}

/// The fraction of a pixel covered by an edge at signed distance `d`
/// (positive inside): a one-pixel linear ramp.
fn coverage(distance: f64) -> f64 {
    distance.clamp(0.0, 1.0)
}

/// Overlays `color` on an RGBA pixel with the given coverage; the result is
/// as opaque as the combined coverage.
fn blend(pixel: &[u8], color: [u8; 3], coverage: f64) -> [u8; 4] {
    let alpha = coverage.min(1.0);
    let mut out = [0_u8; 4];
    for channel in 0..3 {
        let under = f64::from(pixel[channel]);
        out[channel] = (under + (f64::from(color[channel]) - under) * alpha).round() as u8;
    }
    let under_alpha = f64::from(pixel[3]) / 255.0;
    out[3] = ((alpha + (1.0 - alpha) * under_alpha) * 255.0).round() as u8;
    out
}

/// The tooltip for a marks state: the app title alone, or the title with
/// each present mark's text named after it (" — "-joined, in a fixed
/// order — the badge first, the shrink state second, the pause third).
pub(crate) fn tooltip_for(app_title: &str, parts: &[&str]) -> String {
    if parts.is_empty() {
        app_title.to_owned()
    } else {
        format!("{app_title} — {}", parts.join(" — "))
    }
}

/// The load-shrink mark's tooltip text from a locale document — the
/// copy is exact per episode state (the review's wording fix): the
/// shrunken gate names the slowdown (`tray.load_shrunk`), an episode
/// that found the gate already at the floor names the minimum
/// (`tray.load_shrunk_floor`) instead of claiming a slowdown that did
/// not happen. Both keys live in the frontend's locale files — the same
/// source of copy the menu and the badge text read; the i18n gate
/// keeps both languages in step.
fn shrink_text(document: &serde_json::Value, state: MarkState) -> Result<String, String> {
    let key = match state {
        MarkState::Shrunk => "tray.load_shrunk",
        MarkState::AtFloor => "tray.load_shrunk_floor",
        MarkState::Off => "tray.load_shrunk",
    };
    text_from(document, key)
}

/// The pause mark's tooltip text from a locale document (`tray.paused`
/// — the same locale source every other mark's copy reads; a missing
/// key degrades to the pixels only, never a blank tooltip part).
fn pause_text(document: &serde_json::Value) -> Result<String, String> {
    text_from(document, "tray.paused")
}

/// Adds a finished run's new entries to the badge and repaints the tray. A
/// run that archived nothing new leaves the badge untouched.
pub(crate) async fn record_finished<R: Runtime>(app: &AppHandle<R>, event: &RunFinished) {
    let Some(badge) = app.try_state::<TrayBadge>() else {
        return;
    };
    let added = event.stats.succeeded;
    if added <= 0 {
        return;
    }
    // `fetch_update` answers with the count before the update; the
    // composed repaint reads the count it produced (plus every other
    // mark's current state — see [`repaint`]).
    badge
        .unseen
        .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |current| {
            Some(badge_after(current, added))
        })
        .ok();
    repaint(app).await;
}

/// The unseen count the badge holds; `None` without a managed badge.
#[cfg(test)]
pub(crate) fn unseen_of<R: Runtime>(app: &AppHandle<R>) -> Option<i64> {
    app.try_state::<TrayBadge>()
        .map(|badge| badge.unseen.load(Ordering::SeqCst))
}

/// Clears the badge (the user looked at the main window) and repaints the
/// tray — a no-op when there was nothing to clear.
pub(crate) async fn clear<R: Runtime>(app: &AppHandle<R>) {
    let Some(badge) = app.try_state::<TrayBadge>() else {
        return;
    };
    if badge.unseen.swap(0, Ordering::SeqCst) == 0 {
        return;
    }
    // The composed repaint (the cleared count plus every other mark's
    // current state — see [`repaint`]).
    repaint(app).await;
}

/// Applies a marks state to the tray: the tooltip names each present
/// mark, the icon carries it while there is one. Both steps degrade
/// with a trace record — a mark must never take the app down.
///
/// Deprecated shape kept internal since T 4.7: the composition entry is
/// [`repaint`], which reads every mark's state (the badge count, the
/// load-shrink episode, the engine pause) — a render from one mark's
/// state alone would wipe the others' pixels. [`record_finished`] and
/// [`clear`] go through [`repaint`]; this private render is the shared
/// tail.
async fn render<R: Runtime>(app: &AppHandle<R>, unseen: i64, mark: MarkState, paused: bool) {
    let Some(tray_icon) = app.tray_by_id(tray::TRAY_ID) else {
        tracing::debug!(
            unseen,
            shrunk = mark != MarkState::Off,
            paused,
            "no tray icon to mark (degraded mode)"
        );
        return;
    };
    let language = match tray::read_language(app).await {
        Ok(language) => language,
        Err(error) => {
            tracing::warn!(
                error,
                "the marks language could not be read; the marks keep the default"
            );
            DEFAULT_LANGUAGE
        }
    };
    let document = document(language);
    let title = text_from(&document, "app.title").unwrap_or_else(|_| "LumiCatch".to_owned());
    let mut parts: Vec<String> = Vec::new();
    if unseen > 0 {
        let badge = texts::tray_badge_text(unseen, Some(language)).unwrap_or_else(|error| {
            tracing::warn!(
                error,
                "the badge text is missing; the tooltip names the count only"
            );
            unseen.to_string()
        });
        parts.push(badge);
    }
    if mark != MarkState::Off {
        // A missing key degrades to the mark's pixels only (the icon
        // still shows the episode; the tooltip just does not name it).
        match shrink_text(&document, mark) {
            Ok(text) => parts.push(text),
            Err(error) => tracing::warn!(
                error,
                "the load-shrink text is missing; the tooltip keeps the other parts"
            ),
        }
    }
    if paused {
        // A missing key degrades to the mark's pixels only (the same
        // tolerance every mark's text takes).
        match pause_text(&document) {
            Ok(text) => parts.push(text),
            Err(error) => tracing::warn!(
                error,
                "the pause text is missing; the tooltip keeps the other parts"
            ),
        }
    }
    let tooltip = tooltip_for(
        &title,
        &parts.iter().map(String::as_str).collect::<Vec<_>>(),
    );
    if let Err(error) = tray_icon.set_tooltip(Some(tooltip)) {
        tracing::warn!(error = %error, "the tray tooltip could not carry the marks");
    }

    match app.default_window_icon() {
        Some(icon) => {
            let mut rgba = icon.rgba().to_vec();
            let (width, height) = (icon.width(), icon.height());
            if paused {
                rgba = paint_pause_mark(&rgba, width, height);
            }
            if mark != MarkState::Off {
                rgba = paint_shrink_mark(&rgba, width, height);
            }
            if unseen > 0 {
                rgba = paint_badge(&rgba, width, height);
            }
            let painted = if paused || mark != MarkState::Off || unseen > 0 {
                tauri::image::Image::new_owned(rgba, width, height)
            } else {
                icon.clone()
            };
            if let Err(error) = tray_icon.set_icon(Some(painted)) {
                tracing::warn!(error = %error, "the tray icon could not carry the marks");
            }
        }
        None => tracing::debug!("no bundled icon; the marks live in the tooltip only"),
    }
}

/// The one tray-marks composition (since T 4.7): repaints the tray from
/// **every** mark's current state — the badge's unseen count, the
/// load-shrink episode's mark, and the engine pause's mark (U16-A1,
/// read from the gate itself so the mark can never drift from it). The
/// badge's own mutations ([`record_finished`], [`clear`]), the
/// load-shrink monitor's transitions, and the pause toggle
/// (`app::tray`) all go through here, so no single mark's repaint can
/// wipe another's pixels or tooltip part.
pub(crate) async fn repaint<R: Runtime>(app: &AppHandle<R>) {
    let unseen = app
        .try_state::<TrayBadge>()
        .map(|badge| badge.unseen.load(Ordering::SeqCst))
        .unwrap_or(0);
    let mark = app
        .try_state::<ShrinkMark>()
        .map(|mark| mark.state())
        .unwrap_or(MarkState::Off);
    let paused = app
        .try_state::<Arc<WorkEngine>>()
        .is_some_and(|engine| engine.is_paused());
    render(app, unseen, mark, paused).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::acquisition::task::{RunState, RunStats};

    /// The count grows with each run's new entries, ignores runs that
    /// archived nothing, and saturates instead of overflowing.
    #[test]
    fn the_badge_count_grows_with_new_entries_and_saturates() {
        assert_eq!(badge_after(0, 5), 5);
        assert_eq!(badge_after(5, 2), 7);
        assert_eq!(badge_after(7, 0), 7);
        assert_eq!(badge_after(7, -3), 7);
        assert_eq!(badge_after(i64::MAX - 1, 10), i64::MAX);
    }

    /// A 32×32 icon: the disc sits in the bottom-right corner, its center
    /// is opaque badge color, the ring around it is light, and the rest of
    /// the icon is untouched.
    #[test]
    fn the_badge_is_an_opaque_disc_in_the_bottom_right_corner() {
        let (width, height) = (32_u32, 32_u32);
        let icon = vec![10_u8; (width * height * 4) as usize];
        let painted = paint_badge(&icon, width, height);
        assert_eq!(painted.len(), icon.len());

        let radius = badge_radius(width);
        let center = f64::from(width) - radius - 1.0;
        let pixel = |x: u32, y: u32, buffer: &[u8]| {
            let index = ((y * width + x) * 4) as usize;
            [
                buffer[index],
                buffer[index + 1],
                buffer[index + 2],
                buffer[index + 3],
            ]
        };
        let at = |offset: f64| (center + offset).floor() as u32;

        // The disc's center: opaque badge color.
        let cx = at(0.0);
        let cy = at(0.0);
        let center_pixel = pixel(cx, cy, &painted);
        assert_eq!(&center_pixel[..3], &BADGE_RGB);
        assert_eq!(center_pixel[3], 255);

        // The ring just outside the fill: light, opaque.
        let ring_pixel = pixel(at(radius * 0.85), cy, &painted);
        assert!(
            ring_pixel[..3].iter().all(|channel| *channel >= 200),
            "{ring_pixel:?}"
        );
        assert_eq!(ring_pixel[3], 255);

        // Far from the disc, on the opposite side: exactly the original.
        for (x, y) in [(0, 0), (8, 8), (31, 0), (0, 31)] {
            assert_eq!(pixel(x, y, &painted), [10, 10, 10, 10], "pixel {x},{y}");
        }
        // Just outside the disc's reach: exactly the original.
        assert_eq!(pixel(at(-radius - 3.0), cy, &painted), [10, 10, 10, 10]);
    }

    /// The badge is opaque even where the icon underneath is transparent,
    /// and the input buffer is never mutated.
    #[test]
    fn the_badge_covers_transparent_pixels_without_mutating_the_input() {
        let icon = vec![0_u8; 16 * 16 * 4];
        let painted = paint_badge(&icon, 16, 16);
        assert!(icon.iter().all(|byte| *byte == 0));
        assert!(painted.iter().any(|byte| *byte != 0));
        let opaque = painted
            .as_chunks::<4>()
            .0
            .iter()
            .filter(|pixel| pixel[3] == 255)
            .count();
        assert!(opaque > 10, "{opaque} opaque pixels in the badge");
    }

    /// A malformed buffer (wrong length or empty image) comes back
    /// unchanged rather than panicking.
    #[test]
    fn a_malformed_buffer_is_returned_unchanged() {
        assert_eq!(paint_badge(&[1, 2, 3], 8, 8), vec![1, 2, 3]);
        assert!(paint_badge(&[], 0, 0).is_empty());
    }

    /// The shrink mark (T 4.7) is an opaque amber disc in the
    /// **bottom-left** corner — the same disc style the badge paints,
    /// the disjoint corner so the two marks never overwrite each other.
    #[test]
    fn the_shrink_mark_is_an_opaque_amber_disc_in_the_bottom_left_corner() {
        let (width, height) = (32_u32, 32_u32);
        let icon = vec![10_u8; (width * height * 4) as usize];
        let painted = paint_shrink_mark(&icon, width, height);
        assert_eq!(painted.len(), icon.len());

        let radius = badge_radius(width);
        // The disc's center: hugging the left edge and the bottom edge.
        let (cx, cy) = (radius + 1.0, f64::from(height) - radius - 1.0);
        let pixel = |x: u32, y: u32, buffer: &[u8]| {
            let index = ((y * width + x) * 4) as usize;
            [
                buffer[index],
                buffer[index + 1],
                buffer[index + 2],
                buffer[index + 3],
            ]
        };
        let at = |offset: f64| (cx + offset).floor() as u32;

        // The disc's center: opaque shrink color.
        let center_pixel = pixel(at(0.0), cy.floor() as u32, &painted);
        assert_eq!(&center_pixel[..3], &SHRINK_RGB);
        assert_eq!(center_pixel[3], 255);

        // The ring just outside the fill: light, opaque.
        let ring_pixel = pixel(at(radius * 0.85), cy.floor() as u32, &painted);
        assert!(
            ring_pixel[..3].iter().all(|channel| *channel >= 200),
            "{ring_pixel:?}"
        );
        assert_eq!(ring_pixel[3], 255);

        // The bottom-right corner the badge owns: exactly the
        // original (the marks are disjoint).
        let badge_center = f64::from(width) - radius - 1.0;
        let badge_x = badge_center.floor() as u32;
        assert_eq!(
            pixel(badge_x, badge_x, &painted),
            [10, 10, 10, 10],
            "the shrink mark never touches the badge's corner"
        );
        // The far corner: untouched.
        assert_eq!(pixel(31, 0, &painted), [10, 10, 10, 10]);
    }

    /// The two marks compose: painting the shrink mark and then the
    /// badge over the same base leaves both discs intact in their own
    /// corners — the order [`render`] paints in (and either order
    /// agrees, the corners being disjoint).
    #[test]
    fn the_marks_compose_without_overwriting_each_other() {
        let (width, height) = (32_u32, 32_u32);
        let icon = vec![10_u8; (width * height * 4) as usize];
        let both = paint_badge(&paint_shrink_mark(&icon, width, height), width, height);

        let pixel = |x: u32, y: u32| {
            let index = ((y * width + x) * 4) as usize;
            [both[index], both[index + 1], both[index + 2]]
        };
        let radius = badge_radius(width);

        // The badge's disc (bottom-right): opaque badge color.
        let badge_center = (f64::from(width) - radius - 1.0).floor() as u32;
        assert_eq!(pixel(badge_center, badge_center), BADGE_RGB);
        // The shrink mark's disc (bottom-left): opaque shrink color.
        let shrink_x = (radius + 1.0).floor() as u32;
        let shrink_y = (f64::from(height) - radius - 1.0).floor() as u32;
        assert_eq!(pixel(shrink_x, shrink_y), SHRINK_RGB);
        // The reverse order composes the same two discs.
        let reversed = paint_shrink_mark(&paint_badge(&icon, width, height), width, height);
        assert_eq!(both, reversed, "the disjoint corners are order-free");
    }

    /// The pause mark (U16-A1) is an opaque slate disc in the
    /// **top-left** corner — the third disjoint corner, the same disc
    /// style the other two marks paint, never touching their corners.
    #[test]
    fn the_pause_mark_is_an_opaque_slate_disc_in_the_top_left_corner() {
        let (width, height) = (32_u32, 32_u32);
        let icon = vec![10_u8; (width * height * 4) as usize];
        let painted = paint_pause_mark(&icon, width, height);
        assert_eq!(painted.len(), icon.len());

        let radius = badge_radius(width);
        let (cx, cy) = (radius + 1.0, radius + 1.0);
        let pixel = |x: u32, y: u32, buffer: &[u8]| {
            let index = ((y * width + x) * 4) as usize;
            [
                buffer[index],
                buffer[index + 1],
                buffer[index + 2],
                buffer[index + 3],
            ]
        };

        // The disc's center: hugging the top-left corner, opaque pause
        // color.
        let center_pixel = pixel(cx.floor() as u32, cy.floor() as u32, &painted);
        assert_eq!(&center_pixel[..3], &PAUSE_RGB);
        assert_eq!(center_pixel[3], 255);

        // The other two marks' corners: exactly the original (the
        // three marks are disjoint).
        let shrink_x = (radius + 1.0).floor() as u32;
        let shrink_y = (f64::from(height) - radius - 1.0).floor() as u32;
        assert_eq!(
            pixel(shrink_x, shrink_y, &painted),
            [10, 10, 10, 10],
            "the pause mark never touches the shrink mark's corner"
        );
        let badge_center = (f64::from(width) - radius - 1.0).floor() as u32;
        assert_eq!(
            pixel(badge_center, badge_center, &painted),
            [10, 10, 10, 10],
            "the pause mark never touches the badge's corner"
        );
        // The far corner (bottom-right diagonal): untouched.
        assert_eq!(pixel(31, 31, &painted), [10, 10, 10, 10]);
    }

    /// The three marks compose (U16-A1's third): pause + shrink + badge
    /// over the same base leave all three discs intact in their own
    /// corners — the order [`render`] paints in, and any order agrees
    /// (the corners are disjoint).
    #[test]
    fn the_three_marks_compose_without_overwriting_each_other() {
        let (width, height) = (32_u32, 32_u32);
        let icon = vec![10_u8; (width * height * 4) as usize];
        let all = paint_badge(
            &paint_shrink_mark(&paint_pause_mark(&icon, width, height), width, height),
            width,
            height,
        );

        let pixel = |x: u32, y: u32| {
            let index = ((y * width + x) * 4) as usize;
            [all[index], all[index + 1], all[index + 2]]
        };
        let radius = badge_radius(width);
        assert_eq!(
            pixel((radius + 1.0) as u32, (radius + 1.0) as u32),
            PAUSE_RGB
        );
        let shrink_y = (f64::from(height) - radius - 1.0).floor() as u32;
        assert_eq!(pixel((radius + 1.0) as u32, shrink_y), SHRINK_RGB);
        let badge_center = (f64::from(width) - radius - 1.0).floor() as u32;
        assert_eq!(pixel(badge_center, badge_center), BADGE_RGB);
    }

    /// The tooltip names each present mark's part in order — the pause
    /// third (U16-A1), after the badge and the shrink state.
    #[test]
    fn the_tooltip_names_each_present_mark() {
        assert_eq!(tooltip_for("LumiCatch", &[]), "LumiCatch");
        assert_eq!(
            tooltip_for("LumiCatch", &["3 条新归档"]),
            "LumiCatch — 3 条新归档"
        );
        assert_eq!(
            tooltip_for("LumiCatch", &["3 条新归档", "高负载，下载已减速"]),
            "LumiCatch — 3 条新归档 — 高负载，下载已减速"
        );
        assert_eq!(
            tooltip_for("LumiCatch", &["已暂停全部下载"]),
            "LumiCatch — 已暂停全部下载"
        );
        assert_eq!(
            tooltip_for(
                "LumiCatch",
                &["3 条新归档", "高负载，下载已减速", "已暂停全部下载"]
            ),
            "LumiCatch — 3 条新归档 — 高负载，下载已减速 — 已暂停全部下载",
            "all three marks can coexist (暂停+收缩+未读 is a real state)"
        );
    }

    /// Both embedded locale documents carry the pause mark's tooltip
    /// key (`tray.paused`) — the compile-time-adjacent pin that keeps
    /// the pause render's degrade path the never-taken one.
    #[test]
    fn both_languages_carry_the_pause_mark_text() {
        for language in ["zh-CN", "en-US"] {
            let document = document(language);
            let text = pause_text(&document).unwrap_or_else(|error| panic!("{language}: {error}"));
            assert!(!text.is_empty(), "{language}: empty pause text");
        }
    }

    /// Both embedded locale documents carry the shrink mark's tooltip
    /// key (`tray.load_shrunk`) — the compile-time-adjacent pin that
    /// keeps the render's degrade path the never-taken one.
    #[test]
    fn both_languages_carry_the_shrink_mark_text() {
        for language in ["zh-CN", "en-US"] {
            let document = document(language);
            // Every episode state's copy exists and is non-empty: the
            // slowdown copy (`tray.load_shrunk`, an episode that moved
            // the gate) and the floor copy (`tray.load_shrunk_floor`,
            // an episode that found the gate already at 1 — nothing
            // further yielded; the tooltip must not claim a slowdown
            // that did not happen).
            for state in [MarkState::Shrunk, MarkState::AtFloor] {
                let text = shrink_text(&document, state)
                    .unwrap_or_else(|error| panic!("{language}: {error}"));
                assert!(!text.is_empty(), "{language}: empty shrink text");
            }
            // The two states' copies are distinct (the floor state
            // must not silently reuse the slowdown's copy).
            let shrunk = shrink_text(&document, MarkState::Shrunk).expect("shrunk copy");
            let floor = shrink_text(&document, MarkState::AtFloor).expect("floor copy");
            assert_ne!(shrunk, floor, "{language}: the states share a copy");
        }
    }

    /// A finished run with the given archived/skipped counts.
    fn finished(succeeded: i64, skipped: i64) -> RunFinished {
        RunFinished {
            run_id: 1,
            task_id: 1,
            state: RunState::Succeeded,
            failure_code: None,
            stats: RunStats {
                total_items: succeeded + skipped,
                succeeded,
                skipped,
                failed: 0,
                rejected: 0,
                retries: 0,
            },
        }
    }

    /// FR-SH-01-A2: each finished run's new entries add to the badge — the
    /// second run leaves the accumulated count, not the one before it — a
    /// run with nothing new leaves it alone, and a window focus clears it.
    #[test]
    fn the_badge_accumulates_new_entries_across_runs_and_clears_on_focus() {
        let app = tauri::test::mock_app();
        app.manage(TrayBadge::default());

        tauri::async_runtime::block_on(record_finished(app.handle(), &finished(3, 4)));
        assert_eq!(unseen_of(app.handle()), Some(3));
        tauri::async_runtime::block_on(record_finished(app.handle(), &finished(2, 0)));
        assert_eq!(
            unseen_of(app.handle()),
            Some(5),
            "the count accumulates across runs"
        );
        // Nothing new: the badge is untouched (全部跳过不打扰).
        tauri::async_runtime::block_on(record_finished(app.handle(), &finished(0, 9)));
        assert_eq!(unseen_of(app.handle()), Some(5));

        tauri::async_runtime::block_on(clear(app.handle()));
        assert_eq!(unseen_of(app.handle()), Some(0));
        tauri::async_runtime::block_on(clear(app.handle()));
        assert_eq!(
            unseen_of(app.handle()),
            Some(0),
            "clearing an empty badge is a no-op"
        );
    }

    /// Without a managed badge, recording and clearing are quiet no-ops.
    #[test]
    fn without_a_badge_recording_is_a_noop() {
        let app = tauri::test::mock_app();
        tauri::async_runtime::block_on(record_finished(app.handle(), &finished(3, 0)));
        tauri::async_runtime::block_on(clear(app.handle()));
        assert_eq!(unseen_of(app.handle()), None);
    }
}

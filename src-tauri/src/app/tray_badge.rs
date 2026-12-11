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
//! ASSUMPTION (T 4.2): the badge ignores the notification switch and
//! 免打扰. The spec pairs it with the system notification but gates only
//! that one on "新增 ≥1 条才通知"; a mark on an icon interrupts no one, so
//! a user who turned notifications off still sees what was archived.

use std::sync::atomic::{AtomicI64, Ordering};

use tauri::{AppHandle, Manager, Runtime};

use crate::app::notification::texts;
use crate::app::tray;
use crate::core::acquisition::RunFinished;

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

/// The badge's radius for an icon of edge `edge` pixels: about a fifth of
/// the icon, never smaller than three pixels.
fn badge_radius(edge: u32) -> f64 {
    (f64::from(edge.max(1)) * 0.2).max(3.0)
}

/// Paints the badge onto an icon's RGBA pixels (row-major): a filled disc
/// in the bottom-right corner over a light ring, anti-aliased at both
/// edges. Every pixel outside the disc keeps its original color; a disc
/// pixel becomes opaque badge color, blended with what was underneath by
/// its coverage.
pub(crate) fn paint_badge(rgba: &[u8], width: u32, height: u32) -> Vec<u8> {
    let mut out = rgba.to_vec();
    if width == 0 || height == 0 || rgba.len() != (width * height * 4) as usize {
        return out;
    }
    let edge = width.min(height);
    let radius = badge_radius(edge);
    let center = f64::from(edge) - radius - 1.0;
    // The bounding box that can still contain part of the disc.
    let reach = radius + 1.5;
    let first_x = (center - reach).max(0.0).floor() as u32;
    let first_y = (center - reach).max(0.0).floor() as u32;
    let last_x = (center + reach).min(f64::from(width - 1)).ceil() as u32;
    let last_y = (center + reach).min(f64::from(height - 1)).ceil() as u32;

    for y in first_y..=last_y {
        for x in first_x..=last_x {
            // Pixel centers are half a pixel in.
            let distance = ((f64::from(x) + 0.5 - center).powi(2)
                + (f64::from(y) + 0.5 - center).powi(2))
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
            pixel = blend(&pixel, BADGE_RGB, fill_coverage);
            out[index..index + 4].copy_from_slice(&pixel);
        }
    }
    out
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

/// The tooltip for a badge state: the app title alone, or the title with
/// the unseen count named after it.
pub(crate) fn tooltip_for(app_title: &str, unseen: i64, badge_text: &str) -> String {
    if unseen > 0 {
        format!("{app_title} — {badge_text}")
    } else {
        app_title.to_owned()
    }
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
    // `fetch_update` answers with the count before the update.
    let previous = badge
        .unseen
        .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |current| {
            Some(badge_after(current, added))
        })
        .unwrap_or_else(|current| current);
    render(app, badge_after(previous, added)).await;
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
    render(app, 0).await;
}

/// Applies a badge state to the tray: the tooltip names the count, the icon
/// carries the mark while there is one. Both steps degrade with a trace
/// record — the badge must never take the app down.
async fn render<R: Runtime>(app: &AppHandle<R>, unseen: i64) {
    let Some(tray_icon) = app.tray_by_id(tray::TRAY_ID) else {
        tracing::debug!(unseen, "no tray icon to badge (degraded mode)");
        return;
    };
    let language = match tray::read_language(app).await {
        Ok(language) => language,
        Err(error) => {
            tracing::warn!(
                error,
                "the badge language could not be read; the badge keeps the default"
            );
            tray::DEFAULT_LANGUAGE
        }
    };
    let document = tray::document(language);
    let title = tray::text_from(&document, "app.title").unwrap_or_else(|_| "LumiCatch".to_owned());
    let tooltip = if unseen > 0 {
        let badge = texts::tray_badge_text(unseen, Some(language)).unwrap_or_else(|error| {
            tracing::warn!(
                error,
                "the badge text is missing; the tooltip names the count only"
            );
            unseen.to_string()
        });
        tooltip_for(&title, unseen, &badge)
    } else {
        tooltip_for(&title, 0, "")
    };
    if let Err(error) = tray_icon.set_tooltip(Some(tooltip)) {
        tracing::warn!(error = %error, "the tray tooltip could not carry the badge");
    }

    match app.default_window_icon() {
        Some(icon) => {
            let painted = if unseen > 0 {
                tauri::image::Image::new_owned(
                    paint_badge(icon.rgba(), icon.width(), icon.height()),
                    icon.width(),
                    icon.height(),
                )
            } else {
                icon.clone()
            };
            if let Err(error) = tray_icon.set_icon(Some(painted)) {
                tracing::warn!(error = %error, "the tray icon could not carry the badge");
            }
        }
        None => tracing::debug!("no bundled icon; the badge lives in the tooltip only"),
    }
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
            .chunks_exact(4)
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

    /// The tooltip names the count only while something is unseen.
    #[test]
    fn the_tooltip_names_the_count_while_something_is_unseen() {
        assert_eq!(tooltip_for("LumiCatch", 0, "3 条新归档"), "LumiCatch");
        assert_eq!(
            tooltip_for("LumiCatch", 3, "3 条新归档"),
            "LumiCatch — 3 条新归档"
        );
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

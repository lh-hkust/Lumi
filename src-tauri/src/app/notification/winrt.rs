//! The Windows send path (T 4.2b / FR-SH-12-H1): the
//! tauri-winrt-notification toast — the probe-verified click-callback
//! channel.
//!
//! The plugin's desktop channel (the non-Windows path, `SystemSink`)
//! sends and reports nothing back — T 4.2's finding — so Windows posts
//! its toasts directly: [`WinRtToastSink`] bakes an `on_activated`
//! callback into every toast, and the callback routes the click through
//! [`dispatch::perform_click`] — raise the main window (FR-SH-12-H2) and
//! route to the notification's own destination when it names one
//! (FR-SH-12-H1: the task center, or the accounts page).
//!
//! Probe evidence (`phases/evidence/m4/t4-2b-h1/`): four rounds against
//! the installed 1.0.0 app's real AUMID — ACTIVATED truly fires in the
//! posting process on a body click (round 4, `action == None`), DISMISSED
//! fires with the reason (round 2), and the callback subscription
//! survives the toast's own drop after `show()` (both rounds; the
//! static-analysis doubt that `ToastNotification`'s destructor kills the
//! subscription was disproved by measurement). The probe ran 0.7.3; the
//! tree compiles 0.8.1 (already the Windows leg of the replaced plugin
//! path), whose `on_activated`/`show` the integration evidence under
//! `.../t4-2b-h1/integration/` re-verifies on the integrated build.
//!
//! The AUMID is the app's own identifier (`tauri.conf.json` →
//! `app.config().identifier`, com.lumicatch.app) — the identity the
//! installer registers. A toast appears only where that AUMID is
//! registered: an installed machine shows it, and a dev checkout on
//! such a machine attributes the toast to LumiCatch while the click
//! routes to the *running dev process* (the probe's round-4 finding:
//! the in-process handler owns the activation), while a dev machine
//! without an installed LumiCatch shows no toast at all (the probe's
//! round-1 finding for an unregistered AUMID).

use super::dispatch::NotificationSink;
use super::questions::NotificationRequest;

/// The Windows channel: a tauri-winrt-notification toast under the
/// app's own AUMID, carrying its click back in-process.
///
/// A plain toast at standard priority — never a break-through (alarm,
/// reminder, critical): the system's own do-not-disturb governs it (the
/// same caliber as the non-Windows `SystemSink`).
pub(crate) struct WinRtToastSink(pub(crate) tauri::AppHandle<tauri::Wry>);

impl NotificationSink for WinRtToastSink {
    fn show(&self, notification: &NotificationRequest) -> Result<(), String> {
        // The destination this toast's click routes to. The click
        // callback is baked per-toast at show time, so the notification's
        // own answer rides the closure.
        let destination = super::dispatch::activation_destination(notification);
        let app = self.0.clone();
        tauri_winrt_notification::Toast::new(&self.0.config().identifier)
            .title(&notification.text().title)
            .text1(&notification.text().body)
            .on_activated(move |action| {
                // `action == None` is the toast body (our toasts carry no
                // buttons): perform_click wakes the app and routes to the
                // destination the notification named.
                super::dispatch::perform_click(&app, action.as_deref(), destination);
                Ok(())
            })
            // The toast value drops here — probe rounds 2 and 4 proved the
            // activation subscription survives it.
            .show()
            .map_err(|error| error.to_string())
    }
}

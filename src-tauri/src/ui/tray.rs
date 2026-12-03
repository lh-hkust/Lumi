//! IPC command for the tray menu language switch (T 0.4 / FR-SH-08).
//!
//! The frontend's `setLanguage` persists `ui.language` and then calls
//! [`refresh_tray_menu`], which rebuilds the Rust-side tray menu in the
//! new language. The command is a thin forwarder: the language read
//! (blocking pool, like every settings read) and the menu rebuild live
//! in `crate::app::tray`.

/// Rebuilds the tray menu from the persisted `ui.language` setting.
///
/// A no-op success in the Linux no-tray degraded mode; see
/// [`crate::app::tray::refresh_menu`] for the behavior details.
#[tauri::command]
pub async fn refresh_tray_menu<R: tauri::Runtime>(app: tauri::AppHandle<R>) -> Result<(), String> {
    crate::app::tray::refresh_menu(&app).await
}

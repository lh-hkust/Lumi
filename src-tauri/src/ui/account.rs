//! IPC commands for the account login surface (T 1.9 / FR-AC-01).
//!
//! Thin forwarding only: [`open_login_window`] opens the independent
//! WebView login window and runs the J4 flow (detect → seal → store →
//! close, or abort); [`list_accounts`] reads the account rows for the
//! accounts page. State transitions reach the page as
//! `account_state_changed` events — never modals.
//!
//! The heavy work stays behind the account context: the command layer
//! only wires the managed [`AccountService`] into the login flow and
//! maps failures onto a stable code (J4's failure surface is small —
//! window creation and storage — and the page renders its own inline
//! copy for it, outside the platform `errors.*` vocabulary which stays
//! one-to-one with the pipeline's codes).

use std::sync::Arc;

use serde::Serialize;
use tauri::{Manager, Runtime};

use crate::account::{AccountRecord, AccountService, LoginError};

/// The account command error: a stable page-facing code plus the
/// log-side message (the accounts page renders its own copy for
/// `account_window_failed`; the code namespace is the account page's,
/// not the platform `errors.*` vocabulary).
#[derive(Debug, Serialize)]
pub struct AccountCommandError {
    /// The stable code: `account_window_failed`.
    pub code: &'static str,
    /// Log-side technical detail; user-facing copy comes from the code.
    pub message: String,
}

impl From<LoginError> for AccountCommandError {
    fn from(error: LoginError) -> Self {
        Self {
            code: "account_window_failed",
            message: error.to_string(),
        }
    }
}

impl AccountCommandError {
    /// The account surface's degraded-startup error (the vault or the
    /// store could not start — see `app::init_account_state`).
    fn unavailable() -> Self {
        Self {
            code: "account_window_failed",
            message: "the account service did not start (vault or store unavailable)".to_owned(),
        }
    }
}

/// Opens the independent WebView login window (J4 step 1): the douyin
/// login page in its own window — never inside the main window — with
/// the login flow (cookie polling → seal → store → close) running
/// alongside it. The command returns once the window is up; outcomes
/// arrive as `account_state_changed` events.
#[tauri::command]
pub fn open_login_window<R: Runtime>(app: tauri::AppHandle<R>) -> Result<(), AccountCommandError> {
    let service = app.state::<Option<Arc<AccountService>>>().inner().clone();
    let Some(service) = service else {
        return Err(AccountCommandError::unavailable());
    };
    crate::account::login::start_login_window(
        &app,
        Arc::clone(&service.store),
        Arc::clone(&service.cipher),
    )
    .map_err(AccountCommandError::from)
}

/// Every account row, newest first — the accounts page's list (M1:
/// the single-douyin account the flow can land).
#[tauri::command]
pub fn list_accounts<R: Runtime>(app: tauri::AppHandle<R>) -> Vec<AccountRecord> {
    let Some(service) = app.state::<Option<Arc<AccountService>>>().inner().clone() else {
        return Vec::new();
    };
    match service.store.list() {
        Ok(records) => records,
        Err(error) => {
            tracing::error!("listing accounts failed: {error}");
            Vec::new()
        }
    }
}

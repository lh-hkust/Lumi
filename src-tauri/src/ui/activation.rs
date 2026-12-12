//! IPC commands for activation (T 4.6 / FR-SH-09) and the gate the
//! work-creating commands consult.
//!
//! The command layer is where the Shell turns a user operation into a
//! command (context map: "把用户操作转成命令"), so it is where the
//! activation check belongs: the business contexts never hear of
//! activation, and `app::activation` stays independent of them. The
//! forwarding is Shell-internal, the same shape as the existing
//! `ui::logging` → `app::logging` and `ui::tray` → `app::tray` pairs.
//!
//! ## What the gate covers (FR-SH-09's matrix)
//!
//! The gate judges the target of the work an operation creates, never
//! the entry it came from:
//!
//! * [`ActivationCapability::Listing`] — a listing target: an author's
//!   posts / likes / collections, my likes / collections, a following
//!   expansion;
//! * [`ActivationCapability::Scheduled`] — any scheduled trigger:
//!   creating or enabling a schedule.
//!
//! Everything else is the standard edition and never calls the gate:
//! collecting a single-work link (with its preview and the retry of a
//! single-work task's failed item), browsing, organizing and opening the
//! downloaded library, importing a manifest, accounts, logs, settings,
//! disabling a schedule and editing its trigger. Each gated command
//! calls [`require_capability`] first and answers the stable code that
//! matches the state — never activated, expired, or an unreadable device
//! identifier each read differently (ACT-04, ACT-06).
//!
//! File I/O (`activate_with_code`) runs on the async runtime through
//! `tokio::fs` inside the service — never on the main thread.

use std::sync::Arc;

use serde::Serialize;
use tauri::{Manager, Runtime};

use crate::app::activation::state::{
    GATE_EXPIRED_CODE, GATE_FINGERPRINT_UNAVAILABLE_CODE, GATE_REQUIRED_CODE,
};
use crate::app::activation::{ActivationScope, ActivationService, ActivationStatus};
use crate::app::scheduler_lifecycle;

/// The stable code of the never-activated gate refusal.
pub const ACTIVATION_REQUIRED_CODE: &str = GATE_REQUIRED_CODE;

/// The development-only gate bypass's environment variable
/// (`LUMICATCH_DEV_ACTIVATION_BYPASS=1`), read in debug builds only.
#[cfg(debug_assertions)]
const DEVELOPMENT_BYPASS_ENV: &str = "LUMICATCH_DEV_ACTIVATION_BYPASS";

/// What a gated command creates — the two capabilities activation
/// unlocks (FR-SH-09's gating matrix). Both need an in-force activation
/// today; the parameter keeps every call site saying which kind of work
/// it creates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActivationCapability {
    /// A listing target: an author's posts / likes / collections, my
    /// likes / collections, a following expansion.
    Listing,
    /// A scheduled trigger: creating or enabling a schedule.
    Scheduled,
}

/// Whether the development bypass is asked for. Pure: the value is a
/// parameter so the test never touches the process environment.
///
/// Debug-only, like its only compiled caller ([`development_bypass`]'s
/// debug arm) — ungated it compiled into release builds as dead code
/// (the same debug-only-symbol asymmetry the update lane's release
/// build failed on).
#[cfg(debug_assertions)]
fn bypass_requested(value: Option<&str>) -> bool {
    value.is_some_and(|value| value.trim() == "1")
}

/// The development bypass — debug builds only. Dev lanes that drive a
/// real batch or scheduled collect for their screenshots have no
/// activation record; setting the variable lets such a run start that
/// work without a code. It does not exist in release builds: the
/// variable's name is not compiled into them.
#[cfg(debug_assertions)]
fn development_bypass() -> bool {
    bypass_requested(std::env::var(DEVELOPMENT_BYPASS_ENV).ok().as_deref())
}

#[cfg(not(debug_assertions))]
fn development_bypass() -> bool {
    false
}

/// The gate's refusal, shaped like the other serializable command
/// errors; converts into each command family's error type so a gated
/// command needs one line (`require_capability(&app, …)?`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ActivationRequired {
    /// The stable code — the `errors.<code>` locale key's suffix.
    pub code: &'static str,
    /// The log-side reason.
    pub message: &'static str,
}

impl ActivationRequired {
    /// The refusal for one stable gate code.
    pub fn for_code(code: &'static str) -> Self {
        let message = match code {
            GATE_EXPIRED_CODE => "the activation has expired; this feature needs a new activation code",
            GATE_FINGERPRINT_UNAVAILABLE_CODE => {
                "this device's identifier could not be read; listing and scheduled collecting are unavailable"
            }
            _ => "this feature needs activation; enter an activation code in Settings",
        };
        Self { code, message }
    }
}

impl From<ActivationRequired> for crate::ui::acquisition::CommandError {
    fn from(refusal: ActivationRequired) -> Self {
        Self {
            code: refusal.code.to_owned(),
            message: refusal.message.to_owned(),
        }
    }
}

impl From<ActivationRequired> for String {
    fn from(refusal: ActivationRequired) -> Self {
        // The stable code leads, so a string-error consumer can still
        // recognize the refusal.
        format!("{}: {}", refusal.code, refusal.message)
    }
}

/// The activation gate for one capability: `Ok` when this device is
/// activated, the [`ActivationRequired`] refusal matching the state
/// otherwise.
///
/// An app that manages no [`ActivationService`] passes: the app wiring
/// manages the service unconditionally (a startup that cannot read the
/// device or the data directory still manages it, in its degraded
/// state), so an app without it is a test harness that did not opt into
/// the gate, not a user's session.
pub fn require_capability<R: Runtime>(
    app: &tauri::AppHandle<R>,
    _capability: ActivationCapability,
) -> Result<(), ActivationRequired> {
    if development_bypass() {
        return Ok(());
    }
    match app.try_state::<Arc<ActivationService>>() {
        Some(service) => match service.gate_refusal_code() {
            Some(code) => Err(ActivationRequired::for_code(code)),
            None => Ok(()),
        },
        None => Ok(()),
    }
}

/// The activation snapshot the settings page renders: the state, this
/// device's code, the scopes, and when the current code was activated
/// and lapses. `null` only when no activation service is managed (not a
/// user state).
#[tauri::command]
pub fn get_activation_status<R: Runtime>(app: tauri::AppHandle<R>) -> Option<ActivationStatus> {
    app.try_state::<Arc<ActivationService>>()
        .map(|service| service.status())
}

/// The error shape of [`activate_with_code`]: the stable
/// `errors.<code>` suffix, a log-side message, and — for the refusals
/// whose copy names it — the code's own edition. Each refusal keeps its
/// own code (ACT-01): malformed, forged, another device's, the wrong
/// edition, a development-signed one on a stable build, and an expired
/// one each render their own sentence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ActivationCommandError {
    /// The stable error code — the `errors.<code>` locale key's suffix.
    pub code: String,
    /// Log-side technical detail; user-facing copy comes from the code.
    pub message: String,
    /// The refused code's scope, when the refusal is about the edition.
    #[serde(rename = "codeScope")]
    pub code_scope: Option<ActivationScope>,
}

/// Verifies one activation code for this device on this build and
/// persists it (FR-SH-09-A1). Entirely offline: the signature, the
/// device binding, the scope and the expiry are checked against data
/// already on this machine. On success the scheduler starts (unless one
/// is already running) and the UI hears that the state changed (ACT-04).
#[tauri::command]
pub async fn activate_with_code<R: Runtime>(
    app: tauri::AppHandle<R>,
    code: String,
) -> Result<ActivationStatus, ActivationCommandError> {
    let Some(service) = app.try_state::<Arc<ActivationService>>() else {
        return Err(ActivationCommandError {
            code: "activation_unavailable".to_owned(),
            message: "no activation service is managed by this app".to_owned(),
            code_scope: None,
        });
    };
    let status = service
        .activate(&code)
        .await
        .map_err(|error| ActivationCommandError {
            code: error.code().to_owned(),
            message: error.to_string(),
            code_scope: error.code_scope(),
        })?;
    // ACT-04: the scheduler runs while activation is in force. The
    // start is idempotent and spawns its tasks on this runtime — an
    // async command needs no `block_on` here.
    scheduler_lifecycle::ensure_started(&app).await;
    scheduler_lifecycle::announce(&app, &status);
    Ok(status)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(all(test, debug_assertions))]
    #[test]
    fn the_development_bypass_needs_an_explicit_one() {
        assert!(bypass_requested(Some("1")));
        assert!(bypass_requested(Some(" 1 ")));
        for other in [None, Some(""), Some("0"), Some("true"), Some("yes")] {
            assert!(!bypass_requested(other), "{other:?}");
        }
    }

    #[test]
    fn every_gate_code_carries_its_own_reason() {
        for code in [
            GATE_REQUIRED_CODE,
            GATE_EXPIRED_CODE,
            GATE_FINGERPRINT_UNAVAILABLE_CODE,
        ] {
            let refusal = ActivationRequired::for_code(code);
            assert_eq!(refusal.code, code);
            assert!(!refusal.message.is_empty());
        }
        // The unreadable-identifier reason never points at activation:
        // in that state the activation entry has no path to offer.
        let refusal = ActivationRequired::for_code(GATE_FINGERPRINT_UNAVAILABLE_CODE);
        assert!(!refusal.message.contains("activation code"));
        let refusal = ActivationRequired::for_code(GATE_REQUIRED_CODE);
        assert!(refusal.message.contains("activation code"));
    }
}

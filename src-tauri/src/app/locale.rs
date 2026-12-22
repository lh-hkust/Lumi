//! The frontend's locale documents, read Rust-side (T 0.4 / T 4.2 / T 6.2).
//!
//! Notifications and the tray menu are worded in Rust, so their copy
//! comes the same place the UI's does: `src/locales/{zh-CN,en-US}.json`,
//! embedded at compile time with [`include_str!`]. One source of copy for
//! the UI, the tray and the notifications — `scripts/check-i18n.sh`
//! keeps both languages whole by key parity, and the tray and
//! notification test suites pin the keys they read.
//!
//! These helpers grew up inside `app::tray` (the first Rust-side reader
//! of the documents). T 6.2 (FR-MD-02) moved them here, unchanged, when
//! the tray became desktop-only: the notification copy renders on mobile
//! too, and it must not depend on a module that does not compile there.
//! The tray keeps reading them through a `use super::locale` — a code
//! motion, not a behavior change (the embedded bytes and the resolved
//! values are byte-identical).

// T 6.3 (FR-MD-03, F-4 narrowing): the desktop-only callers named below
// leave the tray menu's locale document reader: the tray is a desktop-only surface (T 6.2's cfg gate); the notification texts' own reader stays live on every shell.
// Desktop keeps dead-code a hard warning (its callers are compiled);
// only the mobile build waives it here, at the helper's own home.
#![cfg_attr(not(desktop), allow(dead_code))]

/// Default UI language: zh-CN, the locale README's default and fallback.
pub(crate) const DEFAULT_LANGUAGE: &str = "zh-CN";

/// Embedded locale documents — the SAME files the frontend bundles, so
/// tray copy and UI copy can never drift apart. Path anchor: moving
/// `src/locales/` without updating these include paths fails the build.
/// Shared with `super::notification`, whose copy is also read Rust-side.
pub(crate) const ZH_CN_LOCALE_JSON: &str = include_str!("../../../src/locales/zh-CN.json");
pub(crate) const EN_US_LOCALE_JSON: &str = include_str!("../../../src/locales/en-US.json");

/// The embedded locale document for a resolved language.
pub(crate) fn locale_document(language: &str) -> &'static str {
    match language {
        "en-US" => EN_US_LOCALE_JSON,
        _ => ZH_CN_LOCALE_JSON,
    }
}

/// Parses the embedded locale document for a resolved language.
pub(crate) fn document(language: &'static str) -> serde_json::Value {
    serde_json::from_str(locale_document(language))
        .expect("the embedded locale documents parse; the tray tests pin both")
}

/// Reads one dotted key ("tray.quit") as a string from a locale document.
pub(crate) fn text_from(document: &serde_json::Value, dotted_key: &str) -> Result<String, String> {
    dotted_key
        .split('.')
        .try_fold(document, |node, segment| node.get(segment))
        .and_then(|node| node.as_str())
        .map(str::to_owned)
        .ok_or_else(|| format!("locale key `{dotted_key}` is missing or not a string"))
}

/// Maps a stored `ui.language` value onto a supported locale.
///
/// Unknown values degrade to zh-CN with a `warn!` — degraded behavior is
/// logged, never silent — and a never-set key simply means the default.
pub(crate) fn resolve_language(stored: Option<&str>) -> &'static str {
    match stored {
        Some("zh-CN") => "zh-CN",
        Some("en-US") => "en-US",
        Some(unknown) => {
            tracing::warn!(
                value = unknown,
                "unknown ui.language value; the tray menu falls back to zh-CN"
            );
            DEFAULT_LANGUAGE
        }
        None => DEFAULT_LANGUAGE,
    }
}

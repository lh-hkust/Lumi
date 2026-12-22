//! The notification copy — the frontend's locale files, read Rust-side
//! (T 4.2 / FR-SH-12, FR-SH-08).
//!
//! Notifications are sent from Rust, so their copy comes the same way the
//! tray menu's does: `src/locales/{zh-CN,en-US}.json`, embedded at compile
//! time by [`crate::app::tray`], read for the persisted `ui.language`. One
//! source of copy for the UI, the tray and the notifications — the i18n
//! gate's key-parity check keeps both languages whole, and the tests here
//! pin every `notifications.*` key.
//!
//! Placeholders use the frontend's i18next spelling (`{{name}}`). The
//! variables are deliberately not named `count`: i18next treats that name
//! as its plural option, and these keys have no plural forms.

// T 6.3 (FR-MD-03, F-4 narrowing): the desktop-only callers named below
// leave tray_badge_text: the tray badge is a desktop surface (T 6.2's cfg gate); the mobile unread story is the frontend's task surfaces (FR-MD-03's 应用内未读 ruling).
// Desktop keeps dead-code a hard warning (its callers are compiled);
// only the mobile build waives it here, at the helper's own home.
#![cfg_attr(not(desktop), allow(dead_code))]

use serde_json::Value;

// T 6.2: the shared locale readers moved from the (now desktop-only)
// tray module to `app::locale` — the notification copy renders on
// mobile too.
use crate::app::locale::{locale_document, resolve_language, text_from};

use super::policy::NoticeKind;
use super::questions::NotificationText;

/// Fills `{{name}}` placeholders with their values.
fn interpolate(template: &str, values: &[(&str, &str)]) -> String {
    values
        .iter()
        .fold(template.to_owned(), |text, (name, value)| {
            text.replace(&format!("{{{{{name}}}}}"), value)
        })
}

/// Parses the embedded locale document for a stored `ui.language` value.
fn document_for(language: Option<&str>) -> Result<Value, String> {
    serde_json::from_str(locale_document(resolve_language(language)))
        .map_err(|error| format!("the embedded locale document did not parse: {error}"))
}

/// The failure reason in one sentence: the `errors.<code>` copy the task
/// center already shows for the code. An unknown or missing code degrades to
/// the generic reason — never a bare code in a notification.
fn reason_text(document: &Value, code: Option<&str>) -> Result<String, String> {
    let known = code
        .filter(|code| !code.is_empty())
        .and_then(|code| text_from(document, &format!("errors.{code}")).ok());
    match known {
        Some(text) => Ok(text),
        None => text_from(document, "notifications.unknown_reason"),
    }
}

/// Renders one notification's copy for the given UI language.
///
/// `language` is the stored `ui.language` value (an unrecognized value falls
/// back to zh-CN, like the tray). Errors only when an embedded document
/// misses a key — impossible while the tests pin both documents; the
/// dispatcher logs and skips a notification it cannot word.
pub(crate) fn render(
    kind: &NoticeKind,
    language: Option<&str>,
) -> Result<NotificationText, String> {
    render_from(&document_for(language)?, kind)
}

/// Renders one notification's copy from a parsed locale document.
fn render_from(document: &Value, kind: &NoticeKind) -> Result<NotificationText, String> {
    let text = |key: &str| text_from(document, key);
    let count = |value: i64| value.max(0).to_string();
    match kind {
        NoticeKind::Completed { created } => Ok(NotificationText::new(
            text("notifications.run_completed.title")?,
            interpolate(
                &text("notifications.run_completed.body")?,
                &[("entries", &count(*created))],
            ),
        )),
        NoticeKind::Partial {
            created,
            uncompleted,
        } => Ok(NotificationText::new(
            text("notifications.run_partial.title")?,
            interpolate(
                &text("notifications.run_partial.body")?,
                &[
                    ("entries", &count(*created)),
                    ("uncompleted", &count(*uncompleted)),
                ],
            ),
        )),
        NoticeKind::Failed {
            uncompleted,
            reason,
        } => {
            let reason = reason_text(document, reason.as_deref())?;
            let body = if *uncompleted > 0 {
                interpolate(
                    &text("notifications.run_failed.body_items")?,
                    &[("uncompleted", &count(*uncompleted)), ("reason", &reason)],
                )
            } else {
                interpolate(
                    &text("notifications.run_failed.body")?,
                    &[("reason", &reason)],
                )
            };
            Ok(NotificationText::new(
                text("notifications.run_failed.title")?,
                body,
            ))
        }
    }
}

/// The sign-in-expired notification's copy (FR-SH-12-A2, FB-06).
pub(crate) fn session_expired(language: Option<&str>) -> Result<NotificationText, String> {
    let document = document_for(language)?;
    Ok(NotificationText::new(
        text_from(&document, "notifications.session_expired.title")?,
        text_from(&document, "notifications.session_expired.body")?,
    ))
}

/// The clipboard-unrecognized notification's copy (T 4.1, the tray
/// "paste & collect" lane): the clipboard held a link-shaped text the
/// parse refused, so the click collected nothing.
pub(crate) fn clipboard_unrecognized(language: Option<&str>) -> Result<NotificationText, String> {
    let document = document_for(language)?;
    Ok(NotificationText::new(
        text_from(&document, "notifications.clipboard_unrecognized.title")?,
        text_from(&document, "notifications.clipboard_unrecognized.body")?,
    ))
}

/// The tray badge's tooltip text for `entries` unseen new entries.
pub(crate) fn tray_badge_text(entries: i64, language: Option<&str>) -> Result<String, String> {
    let document = document_for(language)?;
    let template = text_from(&document, "notifications.tray_badge")?;
    Ok(interpolate(
        &template,
        &[("entries", &entries.max(0).to_string())],
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn locale(language: &str) -> Value {
        serde_json::from_str(locale_document(language)).expect("the embedded document parses")
    }

    /// FR-SH-12-A1: the completion copy carries the statistics — the number
    /// of newly archived works — in both languages.
    #[test]
    fn the_completion_copy_carries_the_statistics() {
        let zh = render(&NoticeKind::Completed { created: 5 }, Some("zh-CN")).expect("zh");
        assert_eq!(zh.title, "收藏完成");
        assert_eq!(zh.body, "新增 5 条已归档");
        let en = render(&NoticeKind::Completed { created: 5 }, Some("en-US")).expect("en");
        assert_eq!(en.title, "Collecting finished");
        assert_eq!(en.body, "5 new works archived");
    }

    /// The partial copy carries both counts; the failure copy carries the
    /// count and the reason, or the reason alone for a run-level block.
    #[test]
    fn partial_and_failure_copy_carry_counts_and_reason() {
        let partial = render(
            &NoticeKind::Partial {
                created: 6,
                uncompleted: 2,
            },
            Some("zh-CN"),
        )
        .expect("zh");
        assert_eq!(partial.title, "收藏部分完成");
        assert_eq!(partial.body, "新增 6 条已归档，2 条未完成");

        let failed = render(
            &NoticeKind::Failed {
                uncompleted: 4,
                reason: Some("network".to_owned()),
            },
            Some("zh-CN"),
        )
        .expect("zh");
        assert_eq!(failed.title, "收藏失败");
        let network = text_from(&locale("zh-CN"), "errors.network").expect("errors.network");
        assert_eq!(failed.body, format!("4 个作品未完成：{network}"));

        let blocked = render(
            &NoticeKind::Failed {
                uncompleted: 0,
                reason: Some("login_expired".to_owned()),
            },
            Some("en-US"),
        )
        .expect("en");
        let expired =
            text_from(&locale("en-US"), "errors.login_expired").expect("errors.login_expired");
        assert_eq!(blocked.body, expired);
        assert_eq!(blocked.title, "Collecting failed");
    }

    /// An unknown or missing failure code reads as the generic reason, never
    /// as a bare code (hostile data: a code the locale does not know).
    #[test]
    fn an_unknown_code_reads_as_the_generic_reason() {
        for reason in [None, Some(""), Some("not_a_code")] {
            let text = render(
                &NoticeKind::Failed {
                    uncompleted: 2,
                    reason: reason.map(str::to_owned),
                },
                Some("zh-CN"),
            )
            .expect("zh");
            assert_eq!(text.body, "2 个作品未完成：原因未知", "{reason:?}");
        }
    }

    /// Unknown or unset languages fall back to zh-CN — the same degradation
    /// the tray menu uses.
    #[test]
    fn unknown_languages_fall_back_to_zh_cn() {
        let kind = NoticeKind::Completed { created: 1 };
        let fallback = render(&kind, Some("fr-FR")).expect("fallback");
        assert_eq!(fallback, render(&kind, Some("zh-CN")).expect("zh"));
        assert_eq!(fallback, render(&kind, None).expect("default"));
        assert_eq!(
            tray_badge_text(2, Some("fr-FR")).expect("badge"),
            tray_badge_text(2, Some("zh-CN")).expect("badge")
        );
    }

    /// The tray badge text names the count in both languages.
    #[test]
    fn the_tray_badge_text_names_the_count() {
        assert_eq!(tray_badge_text(3, Some("zh-CN")).expect("zh"), "3 条新归档");
        assert_eq!(
            tray_badge_text(3, Some("en-US")).expect("en"),
            "3 new archived"
        );
    }

    /// The clipboard-unrecognized copy (T 4.1) says what was not collected
    /// and why, in both languages — the tray lane's one notification.
    #[test]
    fn the_clipboard_unrecognized_copy_names_the_refusal() {
        let zh = clipboard_unrecognized(Some("zh-CN")).expect("zh");
        assert_eq!(zh.title, "未能收藏剪贴板内容");
        assert_eq!(zh.body, "剪贴板里不是支持的链接，本次没有创建收藏。");
        let en = clipboard_unrecognized(Some("en-US")).expect("en");
        assert_eq!(en.title, "Clipboard content was not collected");
        assert_eq!(
            en.body,
            "The clipboard did not hold a supported link, so nothing was collected."
        );
        // The fallback language degrades like every other notification copy.
        assert_eq!(
            clipboard_unrecognized(Some("fr-FR")).expect("fallback"),
            clipboard_unrecognized(Some("zh-CN")).expect("zh")
        );
    }

    /// A document that misses a notification key is a loud error, never a
    /// bare key shown to the user.
    #[test]
    fn a_missing_notification_key_is_an_error() {
        let document = serde_json::json!({ "errors": { "network": "x" } });
        let error = render_from(&document, &NoticeKind::Completed { created: 1 })
            .expect_err("keys are missing");
        assert!(
            error.contains("notifications.run_completed.title"),
            "error names the key: {error}"
        );
    }

    /// Both languages carry the same placeholders for every notification
    /// key — a variable present in one language only would render literally.
    #[test]
    fn both_languages_fill_the_same_placeholders() {
        let zh = placeholders_of(&locale("zh-CN"));
        let en = placeholders_of(&locale("en-US"));
        assert_eq!(zh, en);
        // The pinned shape: every templated key names its variables.
        assert!(zh.contains(&(
            "notifications.run_completed.body".to_owned(),
            vec!["entries".to_owned()]
        )));
        assert!(zh.contains(&(
            "notifications.run_failed.body_items".to_owned(),
            vec!["uncompleted".to_owned(), "reason".to_owned()]
        )));
    }

    /// Every `notifications.*` leaf with its placeholder names, in document order.
    fn placeholders_of(document: &Value) -> Vec<(String, Vec<String>)> {
        fn walk(value: &Value, prefix: &str, out: &mut Vec<(String, Vec<String>)>) {
            match value {
                Value::Object(map) => {
                    for (key, child) in map {
                        walk(child, &format!("{prefix}.{key}"), out);
                    }
                }
                Value::String(text) => {
                    let mut names = Vec::new();
                    let mut rest = text.as_str();
                    while let Some(start) = rest.find("{{") {
                        let Some(end) = rest[start..].find("}}") else {
                            break;
                        };
                        names.push(rest[start + 2..start + end].trim().to_owned());
                        rest = &rest[start + end + 2..];
                    }
                    out.push((prefix.to_owned(), names));
                }
                _ => {}
            }
        }
        let mut out = Vec::new();
        walk(&document["notifications"], "notifications", &mut out);
        out
    }
}

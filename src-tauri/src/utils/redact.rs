//! Sensitive-value redaction — the single choke point for log output
//! (FR-SH-10 / INV-ACC-01).
//!
//! A credential that reaches a log file, the dev console, or `crash.log`
//! is a defect, not a mistake to fix at one call site. Every sink
//! therefore writes through [`RedactingMakeWriter`], which runs each
//! complete line through [`redact`] before the bytes reach the inner
//! writer — call sites never redact by hand (phase-0 constraint: "redact
//! is a filter layer; scattered manual redaction is forbidden").
//!
//! Coverage (logging-standards.md 脱敏表):
//!
//! * key-value shapes — `cookie=…`, `"msToken": …`, `sessionid: …` — key
//!   names match case-insensitively with `-`/`_`/space/camel spellings of
//!   the same name folded together (`API-Key`, `api_key`, `apiKey`);
//! * URL query parameters — `…?token=abc&item_id=7` — the value of a
//!   sensitive parameter name is replaced up to the next `&` or end;
//! * cookie *lists* — a `Cookie`/`Set-Cookie`/`Authorization` value is
//!   consumed whole (quoted span, or the rest of the line), because such
//!   values are chains of credentials, not one field.
//!
//! Beyond the spec table the filter also drops the obvious credential
//! neighbors (`password`, `secret`, `bearer`, `oauth_token`): a false
//! positive costs one log line's detail, a false negative leaks
//! (AGENTS.md red line), so it errs on redacting.
//!
//! Limits, on purpose: a bare secret with no recognizable key (a raw
//! cookie fragment inside a message) cannot be detected by name — the
//! rule remains "don't log raw credentials in the first place"; the
//! filter is the safety net, not the permission. Pagination-style
//! suffixed keys such as `page_token` are deliberately left visible.

use std::borrow::Cow;
use std::io::{self, Write};
use std::sync::{Arc, Mutex, OnceLock};

use regex::{Captures, Regex};
use tracing_subscriber::fmt::MakeWriter;

/// Replacement text for every redacted value (logging-standards.md).
pub const REDACTED: &str = "[REDACTED]";

/// Keys whose value is a chain of credentials: the value is consumed to
/// the end of the (quoted span or) line, because stopping at `;` or
/// whitespace would leak the remaining fields of the same header.
const GREEDY_KEY_VALUE: &str = concat!(
    r#"(?i)(?P<q1>["']?)\b(?P<key>cookies?|set[-_ ]?cookies?|authorization)\b(?P<q2>["']?)"#,
    r#"(?P<lead>[ \t]*)(?P<sep>[:=])(?P<ws>[ \t]*)(?P<val>"[^"\n]*"|'[^'\n]*'|[^\n]*)"#,
);

/// Keys whose value is one secret: the value stops at the usual field
/// and URL delimiters (`,` `;` `&` whitespace `]` `}` quotes) so the rest
/// of the line survives. Also covers URL query parameters — `?token=abc`
/// is the same `key=value` shape with `&` as terminator.
///
/// The literal `\[REDACTED\]` alternative makes the pass idempotent for
/// these keys: an already-redacted value matches as a unit instead of
/// stopping at its inner `]`, so re-running the filter cannot grow the
/// placeholder (greedy keys are already stable — their value runs to
/// the end of the line).
const SENSITIVE_KEY_VALUE: &str = concat!(
    r#"(?i)(?P<q1>["']?)\b(?P<key>"#,
    "access[-_ ]?tokens?|refresh[-_ ]?tokens?|oauth[-_ ]?tokens?|ms[-_ ]?tokens?|",
    "session[-_ ]?ids?|api[-_ ]?keys?|ui[-_ ]?fid|passwords?|passwd|pwd|secrets?|",
    r"tokens?|auth|bearer)",
    r#"(?P<q2>["']?)(?P<lead>[ \t]*)(?P<sep>[:=])(?P<ws>[ \t]*)(?P<val>"[^"\n]*"|'[^'\n]*'|\[REDACTED\]|[^,;&\s\]}'"]+)"#,
);

fn greedy_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(GREEDY_KEY_VALUE).expect("the greedy redaction pattern must compile")
    })
}

fn sensitive_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(SENSITIVE_KEY_VALUE).expect("the sensitive-key pattern must compile")
    })
}

/// Redacts every sensitive field in `input`, returning the sanitized
/// text. Lines with nothing sensitive-shaped come back borrowed
/// (zero-copy fast path).
///
/// The pass is idempotent: `[REDACTED]` output redacts to itself, so a
/// line that accidentally passes through twice is stable.
pub fn redact(input: &str) -> Cow<'_, str> {
    let greedy = greedy_regex();
    let sensitive = sensitive_regex();
    if !greedy.is_match(input) && !sensitive.is_match(input) {
        return Cow::Borrowed(input);
    }
    // Greedy keys first: a cookie header must be consumed whole before
    // the key-matching pass sees the (already replaced) line.
    let after_cookies = greedy.replace_all(input, redact_replacement);
    let after_keys = sensitive.replace_all(&after_cookies, redact_replacement);
    Cow::Owned(after_keys.into_owned())
}

/// Rebuilds one match with the value replaced by [`REDACTED`], keeping
/// the original key spelling, any quotes around key and value, and the
/// original whitespace on both sides of the separator, so the sanitized
/// line stays close to its original shape (`Cookie: [REDACTED]`, not
/// `Cookie:[REDACTED]`).
fn redact_replacement(caps: &Captures<'_>) -> String {
    format!(
        "{}{}{}{}{}{}{}",
        &caps["q1"],
        &caps["key"],
        &caps["q2"],
        &caps["lead"],
        &caps["sep"],
        &caps["ws"],
        redacted_value(&caps["val"]),
    )
}

/// `[REDACTED]` wrapped in the original value's quotes, if it had any.
fn redacted_value(original: &str) -> String {
    match original.as_bytes().first() {
        Some(b'"') => format!("\"{REDACTED}\""),
        Some(b'\'') => format!("'{REDACTED}'"),
        _ => REDACTED.to_owned(),
    }
}

/// A [`MakeWriter`] that redacts every complete line before it reaches
/// the shared inner writer `W`.
///
/// `tracing-subscriber` formats one event through several `write` calls,
/// so the writer buffers chunks until a line is complete (`\n`), redacts
/// it, and only then forwards. The buffer and the inner writer live in
/// the [`RedactingMakeWriter`] and are shared by every per-event writer
/// it hands out.
pub struct RedactingMakeWriter<W> {
    inner: Arc<Mutex<W>>,
    pending: Arc<Mutex<Vec<u8>>>,
}

impl<W> RedactingMakeWriter<W>
where
    W: Write + Send + 'static,
{
    /// Wraps one shared sink (a file appender, `io::stderr`, …). All
    /// writers produced from it serialize through the same inner handle
    /// and share one partial-line buffer.
    pub fn new(inner: W) -> Self {
        Self {
            inner: Arc::new(Mutex::new(inner)),
            pending: Arc::new(Mutex::new(Vec::new())),
        }
    }
}

impl<'a, W> MakeWriter<'a> for RedactingMakeWriter<W>
where
    W: Write + Send + 'static,
{
    type Writer = RedactingWriter<W>;

    fn make_writer(&'a self) -> Self::Writer {
        RedactingWriter {
            inner: Arc::clone(&self.inner),
            pending: Arc::clone(&self.pending),
        }
    }
}

/// Per-event writer handle produced by [`RedactingMakeWriter`].
///
/// Shares the inner sink and the partial-line buffer with its parent;
/// only the arc clones are per-event.
pub struct RedactingWriter<W> {
    inner: Arc<Mutex<W>>,
    pending: Arc<Mutex<Vec<u8>>>,
}

impl<W> Write for RedactingWriter<W>
where
    W: Write,
{
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut pending = self.pending.lock().map_err(|_| lock_poisoned())?;
        let mut inner = self.inner.lock().map_err(|_| lock_poisoned())?;
        pending.extend_from_slice(buf);
        drain_complete_lines(&mut pending, &mut *inner)?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        let mut pending = self.pending.lock().map_err(|_| lock_poisoned())?;
        let mut inner = self.inner.lock().map_err(|_| lock_poisoned())?;
        drain_complete_lines(&mut pending, &mut *inner)?;
        if !pending.is_empty() {
            // A tail without its newline (rare): redact and forward as-is.
            let tail = String::from_utf8_lossy(&pending);
            let redacted = redact(&tail);
            inner.write_all(redacted.as_bytes())?;
            pending.clear();
        }
        inner.flush()
    }
}

fn lock_poisoned() -> io::Error {
    io::Error::other("a redact writer lock was poisoned by a panicking writer")
}

/// Moves every complete (newline-terminated) line from `pending` through
/// [`redact`] into `inner`.
///
/// Splitting on `\n` cannot cut a UTF-8 character in half (continuation
/// bytes are never `0x0A`), so each line decodes losslessly.
fn drain_complete_lines(pending: &mut Vec<u8>, inner: &mut dyn Write) -> io::Result<()> {
    while let Some(newline) = pending.iter().position(|&byte| byte == b'\n') {
        let line: Vec<u8> = pending.drain(..=newline).collect();
        let decoded = String::from_utf8_lossy(&line);
        let redacted = redact(&decoded);
        inner.write_all(redacted.as_bytes())?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A sink the tests can read back through a shared handle.
    #[derive(Clone)]
    struct SharedBuffer(Arc<Mutex<Vec<u8>>>);

    impl SharedBuffer {
        fn new() -> Self {
            Self(Arc::new(Mutex::new(Vec::new())))
        }

        fn contents(&self) -> String {
            let bytes = self.0.lock().expect("test sink").clone();
            String::from_utf8(bytes).expect("sink holds valid UTF-8")
        }
    }

    impl Write for SharedBuffer {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.lock().expect("test sink").extend_from_slice(buf);
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn redacted(input: &str) -> String {
        redact(input).into_owned()
    }

    #[test]
    fn redacts_plain_key_value_pairs() {
        for (input, secret) in [
            ("cookie=abc123", "abc123"),
            ("msToken=xyz", "xyz"),
            ("MSTOKEN=xyz", "xyz"),
            ("sessionid=deadbeef", "deadbeef"),
            ("session_id=deadbeef", "deadbeef"),
            ("UIFID: 4021934", "4021934"),
            ("ui_fid=4021934", "4021934"),
            ("api_key = \"sk-12345\"", "sk-12345"),
            ("API-Key: sk-12345", "sk-12345"),
            ("apiKey=sk-12345", "sk-12345"),
            ("token=short lived", "short"), // value stops at whitespace
            ("auth=whatever", "whatever"),
            ("password=hunter2", "hunter2"),
        ] {
            let output = redacted(input);
            assert!(
                output.contains(REDACTED),
                "`{input}` should be redacted, got `{output}`"
            );
            assert!(
                !output.contains(secret),
                "`{input}` leaked `{secret}` as `{output}`"
            );
        }
    }

    #[test]
    fn redacts_json_shapes_and_keeps_quotes() {
        assert_eq!(
            redacted(r#"download failed with "msToken": "SECRET" in the response"#),
            r#"download failed with "msToken": "[REDACTED]" in the response"#
        );
    }

    #[test]
    fn redacts_cookie_headers_whole() {
        // A cookie value is a chain of credentials: everything after the
        // separator goes, not just the first field.
        assert_eq!(
            redacted("Cookie: sid=a; tt_webid=9; msToken=b"),
            "Cookie: [REDACTED]"
        );
        assert_eq!(
            redacted("set-cookie: msToken=xyz; Path=/; Max-Age=3600"),
            "set-cookie: [REDACTED]"
        );
        // Quoted cookie values stop at the closing quote, so trailing
        // fields on the same line survive.
        assert_eq!(
            redacted(r#"cookies="sid=1; msToken=2" item_id=7"#),
            r#"cookies="[REDACTED]" item_id=7"#
        );
        // Authorization carries a bearer credential: whole value.
        assert_eq!(
            redacted("Authorization: Bearer eyJhbGciOi.example"),
            "Authorization: [REDACTED]"
        );
    }

    #[test]
    fn redacts_url_query_parameters_only() {
        assert_eq!(
            redacted("url=https://example.com/aweme?token=SECRET&item_id=42"),
            "url=https://example.com/aweme?token=[REDACTED]&item_id=42"
        );
        assert_eq!(
            redacted("https://x.com/p?sessionid=abc123&msToken=XYZ&fid=9"),
            "https://x.com/p?sessionid=[REDACTED]&msToken=[REDACTED]&fid=9"
        );
        // A URL embedded in a quoted field value keeps its closing quote.
        assert_eq!(
            redacted(r#"next="https://x.com/p?token=abc&item_id=7""#),
            r#"next="https://x.com/p?token=[REDACTED]&item_id=7""#
        );
    }

    #[test]
    fn leaves_non_sensitive_lines_borrowed_and_untouched() {
        for clean in [
            "task=download item_id=42 status=done",
            "GET https://example.com/aweme?item_id=42&sec_uid=MS4",
            "retention policy kept 30 days of history",
        ] {
            assert!(matches!(redact(clean), Cow::Borrowed(_)));
            assert_eq!(redact(clean), clean);
        }
    }

    #[test]
    fn prefix_keys_are_deliberately_left_visible() {
        // Documented conservatism: `page_token` / `xtoken` do not match
        // the `token` key (no word boundary), only the exact names do.
        assert_eq!(redacted("page_token=7"), "page_token=7");
        assert_eq!(redacted("xtoken=7"), "xtoken=7");
        // A hyphenated header like X-Token still matches the `token` key.
        assert_eq!(redacted("X-Token: abc"), "X-Token: [REDACTED]");
    }

    #[test]
    fn redaction_is_idempotent() {
        let once = redacted("cookie=abc; token=def url=https://x/p?sessionid=zzz");
        let twice = redact(&once).into_owned();
        assert_eq!(once, twice);
        // The non-greedy pass must also be stable: an already-redacted
        // value matches as a unit instead of stopping at its inner `]`.
        let once = redacted("X-Token: abc");
        let twice = redact(&once).into_owned();
        assert_eq!(once, twice);
    }

    #[test]
    fn writer_redacts_lines_split_across_write_calls() {
        let sink = SharedBuffer::new();
        let make = RedactingMakeWriter::new(sink.clone());
        let mut writer = make.make_writer();
        // Chunks split mid-token and mid-line: buffering must assemble
        // the line before redacting.
        writer.write_all(b"login attempt coo").unwrap();
        writer.write_all(b"kie=sid=1; tt_web").unwrap();
        writer.write_all(b"id=9\nnext task=download to").unwrap();
        writer.write_all(b"ken=SECRET\n").unwrap();
        writer.flush().unwrap();
        assert_eq!(
            sink.contents(),
            "login attempt cookie=[REDACTED]\nnext task=download token=[REDACTED]\n"
        );
    }

    #[test]
    fn writer_flushes_a_partial_tail_redacted() {
        let sink = SharedBuffer::new();
        let make = RedactingMakeWriter::new(sink.clone());
        let mut writer = make.make_writer();
        writer
            .write_all(b"tail without newline token=SECRET")
            .unwrap();
        writer.flush().unwrap();
        assert_eq!(sink.contents(), "tail without newline token=[REDACTED]");
    }

    #[test]
    fn writer_redacts_split_multibyte_lines() {
        let line = String::from("任务 cookie=秘密\n");
        let sink = SharedBuffer::new();
        let make = RedactingMakeWriter::new(sink.clone());
        let mut writer = make.make_writer();
        // Split inside the multi-byte value: the newline boundary must
        // still decode the assembled line losslessly.
        let bytes = line.as_bytes();
        writer.write_all(&bytes[..15]).unwrap();
        writer.write_all(&bytes[15..]).unwrap();
        writer.flush().unwrap();
        assert_eq!(sink.contents(), "任务 cookie=[REDACTED]\n");
    }
}

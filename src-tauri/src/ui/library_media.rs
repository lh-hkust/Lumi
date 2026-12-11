//! The library media URI scheme (T U.17b / FR-LB-12-A1): the one lane
//! through which the detail panel's `<video>` reads a library file.
//!
//! # What it is
//!
//! A custom URI scheme, [`LIBRARY_MEDIA_SCHEME`], served inside this
//! process. The renderer asks for a file by its **library-root-relative**
//! path (the path the entry's file list carries); the handler resolves it
//! against the live library root, reads the requested byte window, and
//! answers it as `video/*` — honouring HTTP `Range`, which is what lets
//! the media element drag its playhead (FR-LB-12-A1: 进度可拖动).
//!
//! # Why a scheme of our own, not the asset protocol
//!
//! The asset protocol's authorization is a *static* scope in
//! `tauri.conf.json`, while the library root is a setting the user can
//! move: a static scope goes stale on the move, or has to be widened to
//! cover every root there could be. This handler resolves against
//! whatever root the store holds now and reuses the one path boundary
//! every other file-facing command already enforces
//! ([`LibraryStore::open_file_guard`]). No security configuration
//! changes: the CSP stays as configured and no protocol is enabled in
//! `tauri.conf.json`.
//!
//! # The boundary — every rule below is pinned in `tests/ipc_library_media.rs`
//!
//! * **Only the `main` webview is served.** The login window and the
//!   bridge window load remote pages, which are untrusted; a request
//!   arriving from any other webview is refused before its path is even
//!   looked at. The label is not a header a page can forge: the runtime
//!   hands the handler the label of the webview whose request it is.
//! * **Only a root-relative path, through the guard.** Absolute paths,
//!   drive prefixes, any `..` component, a `:` and a NUL byte are refused
//!   outright; what survives is canonicalized against the canonical
//!   library root, so a junction or symlink pointing out of the library
//!   is refused too (INV-LIB-02, the thumbnail lane's rule).
//! * **Only video containers — judged by the file actually opened.** The
//!   request's extension is checked once before the guard (a cheap
//!   refusal) and the **canonical target's** extension again after it.
//!   On Windows several spellings resolve to one file — an alternate
//!   data stream `notes.txt:clip.mp4`, a NUL byte that truncates the
//!   path, a trailing dot or space — so it is the file on disk that must
//!   be a video container, never the request string.
//! * **Bounded work.** One response carries at most
//!   [`RESPONSE_WINDOW_BYTES`]; a request without `Range` gets a file
//!   whole only up to [`WHOLE_FILE_MAX_BYTES`]; and at most
//!   [`MAX_IN_FLIGHT_REQUESTS`] requests are read at once — anything
//!   beyond is refused without reading, nothing waits in a queue.
//! * **No CORS headers.** The page can *embed* the media (a no-CORS
//!   media load); page script cannot `fetch` its bytes, and no other
//!   origin is granted anything.
//!
//! The disk work runs on the blocking pool — never on the webview's UI
//! thread the request arrives on (AGENTS.md: file I/O off the UI) —
//! behind the worker guard the logging standard requires: a panic is
//! logged and answered with an empty internal error, never left pending.

use std::borrow::Cow;
use std::ffi::OsStr;
use std::fs;
use std::io::{self, Read, Seek, SeekFrom};
use std::panic::{catch_unwind, AssertUnwindSafe};
use std::path::{Component, Path};
use std::sync::Arc;

use tauri::http::header::HeaderName;
use tauri::http::{header, Method, Request, Response, StatusCode};
use tauri::{Manager, Runtime};
use tokio::sync::Semaphore;

use crate::app::single_instance::MAIN_WINDOW_LABEL;
use crate::storage::library::{LibraryError, LibraryStore};

/// The scheme's name. On Windows the renderer addresses it as
/// `http://library-media.localhost/<percent-encoded path>`.
pub const LIBRARY_MEDIA_SCHEME: &str = "library-media";

/// The most bytes one response body carries — one `Range` window. Small
/// enough that a seek never waits on a large read, large enough that
/// playback needs only about one request per second at Blu-ray rates.
pub const RESPONSE_WINDOW_BYTES: u64 = 1024 * 1024;

/// The largest file a request **without** `Range` receives whole. Media
/// elements always ask with `Range` (that is how they learn the length),
/// so this only bounds a plain `GET`; above it the answer is a readable
/// refusal rather than a whole video in memory.
pub const WHOLE_FILE_MAX_BYTES: u64 = 8 * 1024 * 1024;

/// The most scheme requests whose files are being read at once, across
/// every webview. A playing video keeps two or three range requests in
/// flight — one filling the buffer ahead of the playhead, a second or
/// third while the user seeks — so four leaves one slot of headroom
/// without letting a page fan out into dozens of concurrent reads. It
/// also bounds the lane's transient memory: every in-flight response is
/// at most [`RESPONSE_WINDOW_BYTES`], or [`WHOLE_FILE_MAX_BYTES`] for a
/// plain `GET`, so the worst case is four whole small files.
pub const MAX_IN_FLIGHT_REQUESTS: usize = 4;

static ADMISSION: Semaphore = Semaphore::const_new(MAX_IN_FLIGHT_REQUESTS);

/// One response header: the standard name plus its value.
type Header = (&'static HeaderName, String);

/// Every response this lane answers.
type Answer = Cow<'static, [u8]>;

/// Registers the scheme on the app builder. The request arrives on the
/// webview's UI thread; the file work moves to the blocking pool and the
/// responder hands the answer back from there.
pub fn register<R: Runtime>(builder: tauri::Builder<R>) -> tauri::Builder<R> {
    builder.register_asynchronous_uri_scheme_protocol(
        LIBRARY_MEDIA_SCHEME,
        |context, request, responder| {
            let app = context.app_handle().clone();
            let webview_label = context.webview_label().to_owned();
            tauri::async_runtime::spawn_blocking(move || {
                let response = guarded("library media request", || {
                    let library = app.try_state::<Arc<LibraryStore>>();
                    serve_admitted(
                        &ADMISSION,
                        &request,
                        library.as_deref().map(Arc::as_ref),
                        &webview_label,
                    )
                });
                responder.respond(response);
            });
        },
    )
}

/// The admitted entry every scheme request goes through: one of the
/// [`MAX_IN_FLIGHT_REQUESTS`] in-flight permits, then the managed store,
/// then [`serve`]. A request that finds no free permit is refused at once
/// without touching the disk — a burst of requests never piles up as
/// queued reads. The permit lives until the answer is built, so a
/// request that is answered releases it and a panic drops it.
pub fn serve_admitted(
    admission: &Semaphore,
    request: &Request<Vec<u8>>,
    library: Option<&LibraryStore>,
    webview_label: &str,
) -> Response<Answer> {
    let Ok(_permit) = admission.try_acquire() else {
        tracing::warn!("library media refused: the in-flight limit is reached");
        return plain(StatusCode::SERVICE_UNAVAILABLE);
    };
    match library {
        Some(library) => serve(request, library, webview_label),
        None => plain(StatusCode::SERVICE_UNAVAILABLE),
    }
}

/// Runs one blocking-pool job behind the worker guard the logging
/// standard asks for (`docs/explanation/logging-standards.md`): a panic
/// inside the job is logged and answered with an empty internal error,
/// instead of leaving the webview's request pending with no answer.
pub fn guarded<F>(task: &'static str, job: F) -> Response<Answer>
where
    F: FnOnce() -> Response<Answer>,
{
    match catch_unwind(AssertUnwindSafe(job)) {
        Ok(response) => response,
        Err(_) => {
            tracing::error!(task, "worker panic, answered with an internal error");
            plain(StatusCode::INTERNAL_SERVER_ERROR)
        }
    }
}

/// What one `Range` header asks for, resolved against the file's length.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RangeRequest {
    /// Serve the whole file: no header, or one that is not a single
    /// usable byte range (malformed, or several ranges at once).
    Whole,
    /// Serve the inclusive byte span: within the file, within the
    /// requested bounds, and within one response window.
    Span { start: u64, end: u64 },
    /// The range starts at or beyond the end of the file.
    Unsatisfiable,
}

/// Answers one admitted request. Deterministic in its arguments and the
/// disk — the same request against the same library answers the same
/// bytes — which is what lets the boundary rules be unit-tested without
/// a WebView. The rules run in the order the module docs list them.
pub fn serve(
    request: &Request<Vec<u8>>,
    library: &LibraryStore,
    webview_label: &str,
) -> Response<Answer> {
    if webview_label != MAIN_WINDOW_LABEL {
        tracing::warn!(
            webview_label = %webview_label,
            "library media refused: only the main window reads library files"
        );
        return plain(StatusCode::FORBIDDEN);
    }
    if !matches!(*request.method(), Method::GET | Method::HEAD) {
        return with_headers(
            StatusCode::METHOD_NOT_ALLOWED,
            vec![(&header::ALLOW, "GET, HEAD".to_owned())],
            Vec::new(),
        );
    }

    // Every refusal below answers the same empty 404: a caller outside
    // the boundary learns nothing about what exists where. The log
    // names the reason, never a resolved absolute path.
    let refuse = |reason: &str| {
        tracing::warn!(path = %request.uri().path(), reason, "library media refused");
        plain(StatusCode::NOT_FOUND)
    };
    let Some(relative) = relative_path_of(request.uri().path()) else {
        return refuse("not a plain relative path");
    };
    // The request's own extension: the cheap refusal, before the disk.
    if video_mime_of(Path::new(&relative).extension()).is_none() {
        return refuse("not a video container");
    }
    let guard = match library.open_file_guard(&relative) {
        Ok(guard) => guard,
        Err(error) => return refuse(refusal_reason(&error)),
    };
    // The opened file's extension — the name the disk answers to, which
    // the request string only names indirectly (see the module docs).
    let Some(mime) = video_mime_of(guard.extension()) else {
        return refuse("the file the path resolves to is not a video container");
    };
    let metadata = match guard.metadata() {
        Ok(metadata) => metadata,
        Err(error) => return refuse(refusal_reason(&error)),
    };
    if !metadata.is_file() {
        return refuse("not a file");
    }
    let mut file = match guard.open() {
        Ok(file) => file,
        Err(error) => return refuse(refusal_reason(&error)),
    };
    let length = metadata.len();

    let mut headers: Vec<Header> = Vec::with_capacity(5);
    headers.push((&header::CONTENT_TYPE, mime.to_owned()));
    headers.push((&header::ACCEPT_RANGES, "bytes".to_owned()));
    headers.push((&header::CACHE_CONTROL, "no-store".to_owned()));
    if *request.method() == Method::HEAD {
        headers.push((&header::CONTENT_LENGTH, length.to_string()));
        return with_headers(StatusCode::OK, headers, Vec::new());
    }

    let range = request
        .headers()
        .get(&header::RANGE)
        .and_then(|value| value.to_str().ok())
        .map(|value| parse_range(value, length));
    match range {
        Some(RangeRequest::Span { start, end }) => {
            let body = match read_window(&mut file, start, end + 1 - start) {
                Ok(body) => body,
                Err(error) => return unreadable(&relative, error),
            };
            // The status and the range headers come from [`span_answer`]:
            // the bytes that were actually read, never the window that
            // was planned.
            let sent = body.len() as u64;
            let (status, answer) = span_answer(start, sent, length);
            if sent == 0 {
                return with_headers(status, answer, Vec::new());
            }
            headers.extend(answer);
            with_headers(status, headers, body)
        }
        Some(RangeRequest::Unsatisfiable) => with_headers(
            StatusCode::RANGE_NOT_SATISFIABLE,
            vec![
                (&header::CONTENT_RANGE, format!("bytes */{length}")),
                (&header::ACCEPT_RANGES, "bytes".to_owned()),
            ],
            Vec::new(),
        ),
        None | Some(RangeRequest::Whole) => {
            if length > WHOLE_FILE_MAX_BYTES {
                tracing::debug!(
                    path = %relative,
                    length,
                    "library media refused: no Range on a file over the whole-file limit"
                );
                return with_headers(
                    StatusCode::PAYLOAD_TOO_LARGE,
                    vec![(&header::ACCEPT_RANGES, "bytes".to_owned())],
                    Vec::new(),
                );
            }
            let body = match read_window(&mut file, 0, length) {
                Ok(body) => body,
                Err(error) => return unreadable(&relative, error),
            };
            headers.push((&header::CONTENT_LENGTH, body.len().to_string()));
            with_headers(StatusCode::OK, headers, body)
        }
    }
}

/// The request path as a plain library-relative path: the URI's leading
/// `/` dropped, percent-escapes decoded, UTF-8 — or `None` when the
/// result is empty, is not valid UTF-8, or carries an absolute-path
/// prefix, a `..` component, a `:` or a NUL byte. The component check
/// runs through [`Path`]'s own parser, so it sees the same separators
/// and drive prefixes the platform's filesystem does.
fn relative_path_of(uri_path: &str) -> Option<String> {
    let encoded = uri_path.strip_prefix('/')?;
    let relative = String::from_utf8(percent_decode(encoded.as_bytes())?).ok()?;
    if relative.is_empty() {
        return None;
    }
    // A library-relative path never legitimately carries either: the
    // naming engine replaces `:` (with the rest of its illegal set) and
    // every control character in each path component, on every platform.
    // Both mean something to the platform's path layer — a drive letter,
    // an alternate data stream, a truncated path — so they are refused
    // before it ever sees them.
    if relative.contains(':') || relative.contains('\0') {
        return None;
    }
    let mut components = Path::new(&relative).components();
    let forbidden = |component: Component<'_>| {
        matches!(
            component,
            Component::RootDir | Component::Prefix(_) | Component::ParentDir
        )
    };
    if forbidden(components.next()?) || components.any(forbidden) {
        return None;
    }
    Some(relative)
}

/// Decodes `%XX` escapes; `None` on a truncated or non-hexadecimal one.
fn percent_decode(input: &[u8]) -> Option<Vec<u8>> {
    let mut decoded = Vec::with_capacity(input.len());
    let mut index = 0;
    while let Some(&byte) = input.get(index) {
        if byte != b'%' {
            decoded.push(byte);
            index += 1;
            continue;
        }
        let high = hex_digit(*input.get(index + 1)?)?;
        let low = hex_digit(*input.get(index + 2)?)?;
        decoded.push(high << 4 | low);
        index += 3;
    }
    Some(decoded)
}

/// One hexadecimal digit's value.
fn hex_digit(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// The video MIME type of a file name's extension, when it is a video
/// container this lane serves; `None` for everything else. Case is not
/// significant: the extension is compared lowercased.
fn video_mime_of(extension: Option<&OsStr>) -> Option<&'static str> {
    let extension = extension?.to_str()?.to_ascii_lowercase();
    match extension.as_str() {
        "mp4" | "m4v" | "mov" => Some("video/mp4"),
        "webm" => Some("video/webm"),
        _ => None,
    }
}

/// Resolves one `Range` header against a file of `length` bytes, using
/// the response window the lane serves in.
fn parse_range(value: &str, length: u64) -> RangeRequest {
    resolve_range(value, length, RESPONSE_WINDOW_BYTES)
}

/// [`parse_range`] with the window given: only the single-range `bytes=`
/// forms are honoured — `a-b`, `a-` and the suffix `-n`. A bounded range
/// serves exactly the bytes it asked for (clamped to the file and to one
/// window); an open-ended one runs to the end of the file or of the
/// window, whichever comes first. Anything else (another unit, a
/// malformed or multi-range value) reads as "no range": the caller
/// serves the whole file, as the Range rules let a server do when it
/// does not understand the header.
fn resolve_range(value: &str, length: u64, window: u64) -> RangeRequest {
    let Some(spec) = value.trim().strip_prefix("bytes=") else {
        return RangeRequest::Whole;
    };
    if spec.contains(',') {
        return RangeRequest::Whole;
    }
    let (first, last) = spec.split_once('-').unwrap_or((spec, ""));
    // The last byte this response may carry when it starts at `start`.
    let window_end = |start: u64| {
        start
            .saturating_add(window.saturating_sub(1))
            .min(length.saturating_sub(1))
    };
    if first.is_empty() {
        // The suffix form `-n`: at most the last n bytes.
        let Ok(suffix) = last.parse::<u64>() else {
            return RangeRequest::Whole;
        };
        if suffix == 0 || length == 0 {
            return RangeRequest::Unsatisfiable;
        }
        let start = length.saturating_sub(suffix);
        return RangeRequest::Span {
            start,
            end: window_end(start),
        };
    }
    let Ok(start) = first.parse::<u64>() else {
        return RangeRequest::Whole;
    };
    if start >= length {
        return RangeRequest::Unsatisfiable;
    }
    let end = if last.is_empty() {
        window_end(start)
    } else {
        let Ok(last) = last.parse::<u64>() else {
            return RangeRequest::Whole;
        };
        // A last byte before the first is a malformed range.
        if last < start {
            return RangeRequest::Whole;
        }
        // The requested bound, cut back to the file and to the window.
        last.min(window_end(start))
    };
    RangeRequest::Span { start, end }
}

/// Reads `count` bytes starting at `offset`.
fn read_window(file: &mut fs::File, offset: u64, count: u64) -> io::Result<Vec<u8>> {
    file.seek(SeekFrom::Start(offset))?;
    let capacity = usize::try_from(count).unwrap_or(usize::MAX);
    let mut body = Vec::with_capacity(capacity);
    file.take(count).read_to_end(&mut body)?;
    Ok(body)
}

/// The status and range headers a span read answers with, from what the
/// read actually returned: `start` is where the window read, `sent` is
/// how many bytes came back, and `length` is the size the file's
/// metadata reported.
///
/// The headers describe the bytes that were actually read, never the
/// window that was planned: a file that shrank while it was read must
/// not be reported as longer than the body that goes with it. A read
/// that returned nothing means the span starts at or beyond the file's
/// end as the file is now, and is answered as unsatisfiable instead —
/// carrying the file's length and none of the answer's own headers.
fn span_answer(start: u64, sent: u64, length: u64) -> (StatusCode, Vec<Header>) {
    if sent == 0 {
        return (
            StatusCode::RANGE_NOT_SATISFIABLE,
            vec![
                (&header::CONTENT_RANGE, format!("bytes */{length}")),
                (&header::ACCEPT_RANGES, "bytes".to_owned()),
            ],
        );
    }
    (
        StatusCode::PARTIAL_CONTENT,
        vec![
            (
                &header::CONTENT_RANGE,
                format!("bytes {start}-{}/{length}", start + sent - 1),
            ),
            (&header::CONTENT_LENGTH, sent.to_string()),
        ],
    )
}

/// The refusal's category for the log — never the resolved absolute
/// path, only what kind of refusal it was.
fn refusal_reason(error: &LibraryError) -> &'static str {
    match error {
        LibraryError::FileOutsideRoot { .. } => "outside the library root",
        LibraryError::FileMissing { .. } => "missing on disk",
        _ => "unreadable",
    }
}

/// The answer when a file the guard admitted cannot actually be read.
fn unreadable(relative: &str, error: io::Error) -> Response<Answer> {
    tracing::warn!(path = %relative, reason = %error, "library media refused: the read failed");
    plain(StatusCode::INTERNAL_SERVER_ERROR)
}

/// A response with the given headers; a header the library refuses to
/// represent degrades to an empty internal error rather than a panic.
fn with_headers(status: StatusCode, headers: Vec<Header>, body: Vec<u8>) -> Response<Answer> {
    let mut builder = Response::builder().status(status);
    for (name, value) in headers {
        builder = builder.header(name, value);
    }
    builder
        .body(body.into())
        .unwrap_or_else(|_| plain(StatusCode::INTERNAL_SERVER_ERROR))
}

/// An empty-bodied response with no headers.
fn plain(status: StatusCode) -> Response<Answer> {
    Response::builder()
        .status(status)
        .body(Vec::new().into())
        .expect("a response with no headers always builds")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A 10-byte file answered in 4-byte windows: a bounded range serves
    /// what it asked for and no more.
    #[test]
    fn a_bounded_range_serves_exactly_the_bytes_it_asked_for() {
        let resolve = |value: &str| resolve_range(value, 10, 4);
        assert_eq!(
            resolve("bytes=2-3"),
            RangeRequest::Span { start: 2, end: 3 }
        );
        assert_eq!(
            resolve("bytes=6-7"),
            RangeRequest::Span { start: 6, end: 7 }
        );
        assert_eq!(
            resolve("bytes=0-0"),
            RangeRequest::Span { start: 0, end: 0 }
        );
    }

    /// A 10-byte file answered in 4-byte windows: every supported form.
    #[test]
    fn a_single_byte_range_is_clamped_to_the_file_and_the_window() {
        let resolve = |value: &str| resolve_range(value, 10, 4);
        assert_eq!(
            resolve("bytes=0-3"),
            RangeRequest::Span { start: 0, end: 3 }
        );
        assert_eq!(resolve("bytes=4-"), RangeRequest::Span { start: 4, end: 7 });
        assert_eq!(resolve("bytes=8-"), RangeRequest::Span { start: 8, end: 9 });
        assert_eq!(resolve("bytes=0-"), RangeRequest::Span { start: 0, end: 3 });
        assert_eq!(resolve("bytes=-3"), RangeRequest::Span { start: 7, end: 9 });
        // A suffix longer than the file is the whole file, in one window.
        assert_eq!(
            resolve("bytes=-99"),
            RangeRequest::Span { start: 0, end: 3 }
        );
        // A bounded range is cut back to the file and to the window.
        assert_eq!(
            resolve("bytes=6-99"),
            RangeRequest::Span { start: 6, end: 9 }
        );
        assert_eq!(
            resolve("bytes=2-99"),
            RangeRequest::Span { start: 2, end: 5 }
        );
    }

    #[test]
    fn a_range_past_the_end_is_unsatisfiable() {
        assert_eq!(
            resolve_range("bytes=10-", 10, 4),
            RangeRequest::Unsatisfiable
        );
        assert_eq!(
            resolve_range("bytes=99-100", 10, 4),
            RangeRequest::Unsatisfiable
        );
        assert_eq!(
            resolve_range("bytes=-0", 10, 4),
            RangeRequest::Unsatisfiable
        );
        // Any range on an empty file.
        assert_eq!(resolve_range("bytes=0-", 0, 4), RangeRequest::Unsatisfiable);
    }

    #[test]
    fn a_range_the_lane_does_not_understand_reads_as_no_range() {
        for value in [
            "bytes=0-1,5-6",
            "bytes=abc",
            "items=0-3",
            "bytes=5-2",
            "bytes=%",
            "bytes=-",
            "",
        ] {
            assert_eq!(
                resolve_range(value, 10, 4),
                RangeRequest::Whole,
                "{value:?}"
            );
        }
    }

    /// A span read that read nothing: the answer is the unsatisfiable
    /// one, carrying the file's length and none of the answer's own
    /// headers.
    #[test]
    fn a_span_read_of_nothing_is_answered_unsatisfiably() {
        let (status, headers) = span_answer(4, 0, 10);
        assert_eq!(status, StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(
            headers,
            vec![
                (&header::CONTENT_RANGE, "bytes */10".to_owned()),
                (&header::ACCEPT_RANGES, "bytes".to_owned()),
            ]
        );
    }

    /// A span read of exactly one byte: the span is that byte alone,
    /// and the length header counts it.
    #[test]
    fn a_span_read_of_one_byte_answers_that_byte_alone() {
        let (status, headers) = span_answer(7, 1, 10);
        assert_eq!(status, StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            headers,
            vec![
                (&header::CONTENT_RANGE, "bytes 7-7/10".to_owned()),
                (&header::CONTENT_LENGTH, "1".to_owned()),
            ]
        );
    }

    /// A span read that got everything it asked for — and one that got
    /// less, from a file that shrank mid-read: the headers count the
    /// bytes that were actually read, never the window that was
    /// planned.
    #[test]
    fn a_span_answer_counts_the_bytes_actually_read() {
        // The whole span came back: bytes 2 through 7 of a 10-byte file.
        let (status, headers) = span_answer(2, 6, 10);
        assert_eq!(status, StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            headers,
            vec![
                (&header::CONTENT_RANGE, "bytes 2-7/10".to_owned()),
                (&header::CONTENT_LENGTH, "6".to_owned()),
            ]
        );
        // A file that shrank mid-read: only 3 of the span's bytes were
        // still there, and the headers say 3 — not the span's width.
        let (status, headers) = span_answer(2, 3, 10);
        assert_eq!(status, StatusCode::PARTIAL_CONTENT);
        assert_eq!(
            headers,
            vec![
                (&header::CONTENT_RANGE, "bytes 2-4/10".to_owned()),
                (&header::CONTENT_LENGTH, "3".to_owned()),
            ]
        );
    }

    #[test]
    fn the_request_path_is_decoded_then_checked_for_escapes() {
        assert_eq!(
            relative_path_of("/douyin/a_1/post/w0/w0.mp4").as_deref(),
            Some("douyin/a_1/post/w0/w0.mp4")
        );
        // The renderer escapes every byte but the unreserved ones, so an
        // author directory with non-ASCII characters arrives fully
        // escaped and must come back as the stored path.
        let stored = "douyin/a_1/阿澈/w0.mp4";
        let escaped: String = stored
            .bytes()
            .map(|byte| {
                if byte.is_ascii_alphanumeric() || byte == b'_' || byte == b'.' {
                    (byte as char).to_string()
                } else {
                    format!("%{byte:02X}")
                }
            })
            .collect();
        assert_eq!(
            relative_path_of(&format!("/{escaped}")).as_deref(),
            Some(stored)
        );
        for path in [
            "/../outside.mp4",
            "/a/../../outside.mp4",
            "/a%2F..%2F..%2Foutside.mp4",
            "/C:/Windows/outside.mp4",
            "//etc/outside.mp4",
            "/",
            "/%FF%FE.mp4",
            "/a%2.mp4",
        ] {
            assert_eq!(relative_path_of(path), None, "{path:?}");
        }
    }

    /// A library-relative path never carries a `:` or a NUL byte, and
    /// both have a meaning to the platform's path layer.
    #[test]
    fn the_request_path_refuses_a_colon_and_a_nul_byte() {
        for path in [
            "/douyin/a/post/notes.txt:clip.mp4",
            "/douyin/a/post/notes.txt%3Aclip.mp4",
            "/C%3A%2Foutside.mp4",
            "/douyin/a/post/notes.txt%00.mp4",
            "/douyin/a/post%00/w0.mp4",
        ] {
            assert_eq!(relative_path_of(path), None, "{path:?}");
        }
    }

    #[test]
    fn only_video_containers_are_served() {
        let mime = |name: &str| video_mime_of(Path::new(name).extension());
        assert_eq!(mime("a/b/w.mp4"), Some("video/mp4"));
        assert_eq!(mime("a/b/w.MOV"), Some("video/mp4"));
        assert_eq!(mime("a/b.wEbM/clip.WebM"), Some("video/webm"));
        assert_eq!(mime("a/b/w.webm"), Some("video/webm"));
        for name in [
            "a/b/w.jpg",
            "a/b/w_data.json",
            "a/b/manifest.jsonl",
            "a/b/w_music.mp3",
            "a/b/w",
            "a/b/w.mp4.",
            "a/b/w.mp4 ",
        ] {
            assert_eq!(mime(name), None, "{name:?}");
        }
    }

    /// The worker guard: a panicking job is answered, not left pending.
    #[test]
    fn a_panicking_worker_is_answered_with_an_internal_error() {
        let response = guarded("test job", || -> Response<Answer> {
            panic!("a job that panics")
        });
        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert!(response.body().is_empty());
    }

    /// A job that finishes is answered with its own answer.
    #[test]
    fn a_finishing_worker_is_answered_with_its_answer() {
        let response = guarded("test job", || plain(StatusCode::IM_A_TEAPOT));
        assert_eq!(response.status(), StatusCode::IM_A_TEAPOT);
    }
}
